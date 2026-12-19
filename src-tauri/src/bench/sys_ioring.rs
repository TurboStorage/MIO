//! Windows IoRing (build list items 4 and 5): a second completion engine beside IOCP, on the functions Windows 11 (build
//! 22000 and later) exports. The entry points are resolved at run time, so an older Windows refuses the engine with a
//! reason instead of failing to load MapIO. Submission never blocks (SubmitIoRing with no wait); a wait blocks on the
//! ring's completion event, so no timeout result has to be recognised. Completions are taken with PopIoRingCompletion.
//!
//! Ownership rules, as in `sys_windows::Port`: a request's buffer and handle stay alive until its completion is taken; a
//! ring that cannot prove that (a hard error, or a drain that times out) leaves its buffers to the leak flag of the owner.

use std::ffi::c_void;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use windows::core::{w, HRESULT};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::{
    FILE_FLUSH_MODE, FILE_WRITE_FLAGS, FILE_WRITE_FLAGS_NONE, HIORING, IORING_BUFFER_INFO, IORING_BUFFER_REF, IORING_BUFFER_REF_0, IORING_CAPABILITIES, IORING_CREATE_ADVISORY_FLAGS_NONE,
    IORING_CREATE_FLAGS, IORING_CREATE_REQUIRED_FLAGS_NONE, IORING_CQE, IORING_HANDLE_REF, IORING_HANDLE_REF_0, IORING_OP_CODE, IORING_OP_FLUSH, IORING_OP_READ, IORING_OP_REGISTER_BUFFERS,
    IORING_OP_REGISTER_FILES, IORING_OP_WRITE, IORING_REF_RAW, IORING_REF_REGISTERED, IORING_REGISTERED_BUFFER, IORING_SQE_FLAGS, IORING_VERSION, IOSQE_FLAGS_NONE,
};
use windows::Win32::System::IO::OVERLAPPED;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

use super::io_knobs::{ioring_refusal, IoRingProbe};

/// Completion user data of the registration operations: never a slot address (slots are heap pointers, never 1).
const REG_TAG: usize = 1;
/// Completion user data of a flush operation.
const FLUSH_TAG: usize = 2;
/// True for the user data of a control operation (registration or flush), which is never a slot address.
fn is_control_tag(u: usize) -> bool {
    u == REG_TAG || u == FLUSH_TAG
}

/// HRESULT the ring returns when an operation succeeded (S_OK).
const S_OK: i32 = 0;
/// ERROR_INVALID_PARAMETER: a buffer that is not in the registration.
pub const ERROR_INVALID_PARAMETER: u32 = 87;

type CreateFn = unsafe extern "system" fn(IORING_VERSION, IORING_CREATE_FLAGS, u32, u32, *mut HIORING) -> HRESULT;
type QueryFn = unsafe extern "system" fn(*mut IORING_CAPABILITIES) -> HRESULT;
type CloseFn = unsafe extern "system" fn(HIORING) -> HRESULT;
type SubmitFn = unsafe extern "system" fn(HIORING, u32, u32, *mut u32) -> HRESULT;
type PopFn = unsafe extern "system" fn(HIORING, *mut IORING_CQE) -> HRESULT;
type ReadFn = unsafe extern "system" fn(HIORING, IORING_HANDLE_REF, IORING_BUFFER_REF, u32, u64, usize, IORING_SQE_FLAGS) -> HRESULT;
type WriteFn = unsafe extern "system" fn(HIORING, IORING_HANDLE_REF, IORING_BUFFER_REF, u32, u64, FILE_WRITE_FLAGS, usize, IORING_SQE_FLAGS) -> HRESULT;
type FlushFn = unsafe extern "system" fn(HIORING, IORING_HANDLE_REF, FILE_FLUSH_MODE, usize, IORING_SQE_FLAGS) -> HRESULT;
type RegBuffersFn = unsafe extern "system" fn(HIORING, u32, *const IORING_BUFFER_INFO, usize) -> HRESULT;
type RegFilesFn = unsafe extern "system" fn(HIORING, u32, *const HANDLE, usize) -> HRESULT;
type OpSupportedFn = unsafe extern "system" fn(HIORING, IORING_OP_CODE) -> windows::Win32::Foundation::BOOL;
type CompletionEventFn = unsafe extern "system" fn(HIORING, HANDLE) -> HRESULT;

/// The resolved IoRing entry points.
pub struct Api {
    create: CreateFn,
    query: QueryFn,
    close: CloseFn,
    submit: SubmitFn,
    pop: PopFn,
    read: ReadFn,
    write: WriteFn,
    flush: FlushFn,
    reg_buffers: RegBuffersFn,
    reg_files: RegFilesFn,
    op_supported: OpSupportedFn,
    completion_event: CompletionEventFn,
}

/// Looks one function up in the modules that export IoRing. None when no module has it (an older Windows).
unsafe fn symbol(name: &str) -> Option<unsafe extern "system" fn() -> isize> {
    let cname = std::ffi::CString::new(name).ok()?;
    for module in [w!("api-ms-win-core-ioring-l1-1-0.dll"), w!("kernel32.dll")] {
        if let Ok(h) = LoadLibraryW(module) {
            if let Some(p) = GetProcAddress(h, windows::core::PCSTR(cname.as_ptr() as *const u8)) {
                return Some(p);
            }
        }
    }
    None
}

fn api() -> Result<&'static Api, String> {
    static API: OnceLock<Result<Api, String>> = OnceLock::new();
    API.get_or_init(|| unsafe {
        // Every symbol is looked up first; the table of function pointers is built only when all of them are there,
        // so no null function pointer ever exists.
        const NAMES: [&str; 12] = [
            "CreateIoRing",
            "QueryIoRingCapabilities",
            "CloseIoRing",
            "SubmitIoRing",
            "PopIoRingCompletion",
            "BuildIoRingReadFile",
            "BuildIoRingWriteFile",
            "BuildIoRingFlushFile",
            "BuildIoRingRegisterBuffers",
            "BuildIoRingRegisterFileHandles",
            "IsIoRingOpSupported",
            "SetIoRingCompletionEvent",
        ];
        let found: Vec<Option<unsafe extern "system" fn() -> isize>> = NAMES.iter().map(|n| symbol(n)).collect();
        let missing: Vec<&str> = NAMES.iter().zip(&found).filter(|(_, p)| p.is_none()).map(|(n, _)| *n).collect();
        if !missing.is_empty() {
            return Err(format!("this Windows has no IoRing (missing {})", missing.join(", ")));
        }
        let f = |i: usize| found[i].expect("checked above");
        Ok(Api {
            create: std::mem::transmute::<unsafe extern "system" fn() -> isize, unsafe extern "system" fn(windows::Win32::Storage::FileSystem::IORING_VERSION, windows::Win32::Storage::FileSystem::IORING_CREATE_FLAGS, u32, u32, *mut windows::Win32::Storage::FileSystem::HIORING) -> windows::core::HRESULT>(f(0)),
            query: std::mem::transmute::<unsafe extern "system" fn() -> isize, unsafe extern "system" fn(*mut windows::Win32::Storage::FileSystem::IORING_CAPABILITIES) -> windows::core::HRESULT>(f(1)),
            close: std::mem::transmute::<unsafe extern "system" fn() -> isize, unsafe extern "system" fn(windows::Win32::Storage::FileSystem::HIORING) -> windows::core::HRESULT>(f(2)),
            submit: std::mem::transmute::<unsafe extern "system" fn() -> isize, unsafe extern "system" fn(windows::Win32::Storage::FileSystem::HIORING, u32, u32, *mut u32) -> windows::core::HRESULT>(f(3)),
            pop: std::mem::transmute::<unsafe extern "system" fn() -> isize, unsafe extern "system" fn(windows::Win32::Storage::FileSystem::HIORING, *mut windows::Win32::Storage::FileSystem::IORING_CQE) -> windows::core::HRESULT>(f(4)),
            read: std::mem::transmute::<unsafe extern "system" fn() -> isize, unsafe extern "system" fn(windows::Win32::Storage::FileSystem::HIORING, windows::Win32::Storage::FileSystem::IORING_HANDLE_REF, windows::Win32::Storage::FileSystem::IORING_BUFFER_REF, u32, u64, usize, windows::Win32::Storage::FileSystem::IORING_SQE_FLAGS) -> windows::core::HRESULT>(f(5)),
            write: std::mem::transmute::<unsafe extern "system" fn() -> isize, unsafe extern "system" fn(windows::Win32::Storage::FileSystem::HIORING, windows::Win32::Storage::FileSystem::IORING_HANDLE_REF, windows::Win32::Storage::FileSystem::IORING_BUFFER_REF, u32, u64, windows::Win32::Storage::FileSystem::FILE_WRITE_FLAGS, usize, windows::Win32::Storage::FileSystem::IORING_SQE_FLAGS) -> windows::core::HRESULT>(f(6)),
            flush: std::mem::transmute::<unsafe extern "system" fn() -> isize, unsafe extern "system" fn(windows::Win32::Storage::FileSystem::HIORING, windows::Win32::Storage::FileSystem::IORING_HANDLE_REF, windows::Win32::Storage::FileSystem::FILE_FLUSH_MODE, usize, windows::Win32::Storage::FileSystem::IORING_SQE_FLAGS) -> windows::core::HRESULT>(f(7)),
            reg_buffers: std::mem::transmute::<unsafe extern "system" fn() -> isize, unsafe extern "system" fn(windows::Win32::Storage::FileSystem::HIORING, u32, *const windows::Win32::Storage::FileSystem::IORING_BUFFER_INFO, usize) -> windows::core::HRESULT>(f(8)),
            reg_files: std::mem::transmute::<unsafe extern "system" fn() -> isize, unsafe extern "system" fn(windows::Win32::Storage::FileSystem::HIORING, u32, *const windows::Win32::Foundation::HANDLE, usize) -> windows::core::HRESULT>(f(9)),
            op_supported: std::mem::transmute::<unsafe extern "system" fn() -> isize, unsafe extern "system" fn(windows::Win32::Storage::FileSystem::HIORING, windows::Win32::Storage::FileSystem::IORING_OP_CODE) -> windows::Win32::Foundation::BOOL>(f(10)),
            completion_event: std::mem::transmute::<unsafe extern "system" fn() -> isize, unsafe extern "system" fn(windows::Win32::Storage::FileSystem::HIORING, windows::Win32::Foundation::HANDLE) -> windows::core::HRESULT>(f(11)),
        })
    })
    .as_ref()
    .map_err(|e| e.clone())
}

/// What the running Windows says about IoRing (QueryIoRingCapabilities): the symbols exist, and the limits.
pub fn probe() -> IoRingProbe {
    let Ok(api) = api() else {
        return IoRingProbe { symbols: false, max_sq: 0, max_cq: 0, completion_event: false };
    };
    let mut caps: IORING_CAPABILITIES = unsafe { std::mem::zeroed() };
    let ok = unsafe { (api.query)(&mut caps) }.is_ok();
    IoRingProbe {
        symbols: ok,
        max_sq: caps.MaxSubmissionQueueSize,
        max_cq: caps.MaxCompletionQueueSize,
        completion_event: caps.FeatureFlags.0 & 2 != 0, // IORING_FEATURE_SET_COMPLETION_EVENT
    }
}

/// One ring: a submission queue the worker fills, and the completions it takes back.
pub struct Ring {
    h: HIORING,
    api: &'static Api,
    event: HANDLE,
    /// User data of the requests built and not yet submitted.
    queued: Vec<usize>,
    /// User data of the requests submitted whose completion has not been taken.
    inflight: Vec<usize>,
    /// Registered buffers (address, length); the registration index is the position.
    reg: Vec<(usize, u32)>,
    /// The file handle is registered at index 0.
    file_reg: bool,
    /// A submit or a register failed: nothing more is submitted, and the in-flight requests may still own their buffers.
    sticky: Option<HRESULT>,
    /// Set when the ring closed without proof that every request completed.
    leaked: bool,
    /// Completions a flush wait popped before the flush's own: delivered by the next reap, in order.
    held: std::collections::VecDeque<(usize, i32, usize)>,
    /// The registration's buffer array, kept until the ring closes: the kernel may read it after the registration call.
    reg_keep: Vec<IORING_BUFFER_INFO>,
    /// The registration's file-handle array, kept with the same lifetime as `reg_keep`.
    file_keep: Vec<HANDLE>,
}

impl Ring {
    /// Creates a ring that can hold `qd` requests in flight. Refused, with the reason, when this Windows cannot.
    pub fn create(qd: u32) -> Result<Ring, String> {
        let api = api()?;
        let p = probe();
        if let Some(why) = ioring_refusal(&p, qd) {
            return Err(why);
        }
        let sq = (qd + 1).next_power_of_two();
        let cq = (sq * 2).min(p.max_cq.max(sq));
        let flags = IORING_CREATE_FLAGS { Required: IORING_CREATE_REQUIRED_FLAGS_NONE, Advisory: IORING_CREATE_ADVISORY_FLAGS_NONE };
        let mut caps: IORING_CAPABILITIES = unsafe { std::mem::zeroed() };
        unsafe { (api.query)(&mut caps) }.ok().map_err(|e| format!("QueryIoRingCapabilities failed: {e}"))?;
        let mut h = HIORING::default();
        unsafe { (api.create)(caps.MaxVersion, flags, sq, cq, &mut h) }.ok().map_err(|e| format!("CreateIoRing refused a queue of {sq}: {e}"))?;
        let ops = [IORING_OP_READ, IORING_OP_WRITE, IORING_OP_FLUSH, IORING_OP_REGISTER_BUFFERS, IORING_OP_REGISTER_FILES];
        if !ops.into_iter().all(|op| unsafe { (api.op_supported)(h, op) }.as_bool()) {
            unsafe {
                let _ = (api.close)(h);
            }
            return Err("this IoRing lacks read, write, flush or register operations, so the engine is refused".into());
        }
        let event = unsafe { CreateEventW(None, false, false, None) }.map_err(|e| format!("could not create the IoRing completion event: {e}"))?;
        if let Err(e) = unsafe { (api.completion_event)(h, event) }.ok() {
            unsafe {
                let _ = CloseHandle(event);
                let _ = (api.close)(h);
            }
            return Err(format!("SetIoRingCompletionEvent refused the event: {e}"));
        }
        Ok(Ring { h, api, event, queued: Vec::new(), inflight: Vec::new(), reg: Vec::new(), file_reg: false, sticky: None, leaked: false, held: Default::default(), reg_keep: Vec::new(), file_keep: Vec::new() })
    }

    /// Registers the request buffers (`regions`: address and length, one per buffer) and optionally the file, so later
    /// requests name them by index. Each registration completes as an operation; it is checked here, before any I/O.
    pub fn register(&mut self, regions: &[(usize, u32)], file: Option<HANDLE>) -> Result<(), String> {
        if !regions.is_empty() {
            let info: Vec<IORING_BUFFER_INFO> = regions.iter().map(|&(a, l)| IORING_BUFFER_INFO { Address: a as *mut c_void, Length: l }).collect();
            // The docs do not say whether the kernel copies the array at build time, so the ring owns it until it closes.
            self.reg_keep = info;
            let count = self.reg_keep.len() as u32;
            unsafe { (self.api.reg_buffers)(self.h, count, self.reg_keep.as_ptr(), REG_TAG) }.ok().map_err(|e| format!("IoRing refused the buffer registration: {e}"))?;
            self.queued.push(REG_TAG);
            self.submit_queued().map_err(|e| format!("IoRing did not accept the buffer registration: {e}"))?;
            self.wait_registration()?;
            self.reg = regions.to_vec();
        }
        if let Some(f) = file {
            self.file_keep = vec![f];
            unsafe { (self.api.reg_files)(self.h, 1, self.file_keep.as_ptr(), REG_TAG) }.ok().map_err(|e| format!("IoRing refused the file registration: {e}"))?;
            self.queued.push(REG_TAG);
            self.submit_queued().map_err(|e| format!("IoRing did not accept the file registration: {e}"))?;
            self.wait_registration()?;
            self.file_reg = true;
        }
        Ok(())
    }

    fn wait_registration(&mut self) -> Result<(), String> {
        self.wait_registration_within(Duration::from_secs(30))
    }

    fn wait_registration_within(&mut self, budget: Duration) -> Result<(), String> {
        let deadline = Instant::now() + budget;
        loop {
            let mut cqe = IORING_CQE::default();
            let hr = unsafe { (self.api.pop)(self.h, &mut cqe) };
            if hr.0 == S_OK {
                if cqe.UserData == REG_TAG {
                    if let Some(p) = self.inflight.iter().position(|&x| x == REG_TAG) {
                        self.inflight.swap_remove(p);
                    }
                    return if cqe.ResultCode.0 == S_OK { Ok(()) } else { Err(format!("IoRing failed a registration: 0x{:08X}", cqe.ResultCode.0 as u32)) };
                }
                continue;
            }
            if Instant::now() >= deadline {
                self.abandon(REG_TAG, ERROR_INVALID_PARAMETER);
                return Err("IoRing did not complete a registration within 30 seconds".into());
            }
            self.wait_event(100);
        }
    }

    /// Builds one read or write (`buf`, `len` bytes at `off`) with `user` as its completion data. Refused if the buffer
    /// is outside the registration (when there is one).
    pub fn build(&mut self, buf: *mut u8, len: u32, off: u64, read: bool, user: usize, file: HANDLE) -> Result<(), u32> {
        if let Some(hr) = self.sticky {
            return Err(hr.0 as u32);
        }
        let fref = if self.file_reg {
            IORING_HANDLE_REF { Kind: IORING_REF_REGISTERED, Handle: IORING_HANDLE_REF_0 { Index: 0 } }
        } else {
            IORING_HANDLE_REF { Kind: IORING_REF_RAW, Handle: IORING_HANDLE_REF_0 { Handle: file } }
        };
        let bref = if self.reg.is_empty() {
            IORING_BUFFER_REF { Kind: IORING_REF_RAW, Buffer: IORING_BUFFER_REF_0 { Address: buf as *mut c_void } }
        } else {
            let (index, offset) = self.locate(buf as usize, len).ok_or(ERROR_INVALID_PARAMETER)?;
            IORING_BUFFER_REF { Kind: IORING_REF_REGISTERED, Buffer: IORING_BUFFER_REF_0 { IndexAndOffset: IORING_REGISTERED_BUFFER { BufferIndex: index, Offset: offset } } }
        };
        let hr = unsafe {
            if read {
                (self.api.read)(self.h, fref, bref, len, off, user, IOSQE_FLAGS_NONE)
            } else {
                (self.api.write)(self.h, fref, bref, len, off, FILE_WRITE_FLAGS_NONE, user, IOSQE_FLAGS_NONE)
            }
        };
        if hr.is_err() {
            return Err(hr.0 as u32);
        }
        self.queued.push(user);
        Ok(())
    }

    /// Queues a flush of the file (FILE_FLUSH_MODE_COMMIT is the default flush), completing with FLUSH_TAG.
    pub fn build_flush(&mut self, file: HANDLE) -> Result<(), u32> {
        let fref = if self.file_reg {
            IORING_HANDLE_REF { Kind: IORING_REF_REGISTERED, Handle: IORING_HANDLE_REF_0 { Index: 0 } }
        } else {
            IORING_HANDLE_REF { Kind: IORING_REF_RAW, Handle: IORING_HANDLE_REF_0 { Handle: file } }
        };
        let hr = unsafe { (self.api.flush)(self.h, fref, FILE_FLUSH_MODE(0), FLUSH_TAG, IOSQE_FLAGS_NONE) };
        if hr.is_err() {
            return Err(hr.0 as u32);
        }
        self.queued.push(FLUSH_TAG);
        Ok(())
    }

    fn locate(&self, addr: usize, len: u32) -> Option<(u32, u32)> {
        self.reg.iter().enumerate().find_map(|(i, &(a, l))| {
            let end = a.checked_add(l as usize)?;
            (addr >= a && addr.checked_add(len as usize)? <= end).then(|| (i as u32, (addr - a) as u32))
        })
    }

    /// Hands every queued request to the kernel. Never blocks. A failure is sticky: nothing more is submitted.
    pub fn submit_queued(&mut self) -> Result<(), String> {
        if let Some(hr) = self.sticky {
            return Err(format!("IoRing failed earlier: 0x{:08X}", hr.0 as u32));
        }
        if self.queued.is_empty() {
            return Ok(());
        }
        let mut n = 0u32;
        let hr = unsafe { (self.api.submit)(self.h, 0, 0, &mut n) };
        if hr.is_err() {
            self.sticky = Some(hr);
            return Err(format!("SubmitIoRing failed: 0x{:08X}", hr.0 as u32));
        }
        self.inflight.append(&mut self.queued);
        Ok(())
    }

    /// Blocks until a completion is posted or `ms` pass.
    fn wait_event(&self, ms: u32) {
        unsafe {
            let _ = WaitForSingleObject(self.event, ms);
        }
    }

    /// Takes up to `max` completions that are ready now: (user data, result code, information). Completions a flush
    /// wait saw first come out before new ones. A delivered request leaves the in-flight list.
    pub fn reap(&mut self, out: &mut Vec<(usize, i32, usize)>, max: usize) {
        while out.len() < max {
            let Some(c) = self.held.pop_front().or_else(|| {
                let mut cqe = IORING_CQE::default();
                (unsafe { (self.api.pop)(self.h, &mut cqe) }.0 == S_OK).then_some((cqe.UserData, cqe.ResultCode.0, cqe.Information))
            }) else {
                break;
            };
            if let Some(p) = self.inflight.iter().position(|&x| x == c.0) {
                self.inflight.swap_remove(p);
            }
            // A registration or flush completion is never a slot: a late one (after its wait timed out) is dropped here.
            if is_control_tag(c.0) {
                continue;
            }
            out.push(c);
        }
    }

    /// The hard error that stopped the ring, if one did.
    pub fn failed(&self) -> Option<HRESULT> {
        self.sticky
    }

    /// Requests submitted and not yet completed (what a drain must wait for).
    pub fn in_flight(&self) -> usize {
        self.inflight.len() + self.queued.len()
    }

    /// Gives up on a control operation (a flush or registration) whose wait ran out: it is no longer in flight, the ring
    /// is sticky so nothing more is submitted, and it is leaked because the kernel may still use its handle or buffers.
    fn abandon(&mut self, tag: usize, code: u32) {
        self.inflight.retain(|&x| x != tag);
        self.queued.retain(|&x| x != tag);
        self.sticky.get_or_insert(HRESULT::from_win32(code));
        self.leaked = true;
    }

    /// Forgets the in-flight requests after a hard error, failing each one with `code`, and marks the ring leaked: the
    /// kernel may still own their buffers. Returns the user data so the port can fail those slots.
    pub fn fail_inflight(&mut self, hr: HRESULT) -> Vec<usize> {
        self.sticky.get_or_insert(hr);
        self.leaked = true;
        let mut all: Vec<usize> = std::mem::take(&mut self.queued);
        all.append(&mut self.inflight);
        all.retain(|&u| !is_control_tag(u));
        all
    }

    /// Submits what is queued and waits up to `ms` for completions (the event), taking up to `max` of them into `out`.
    pub fn wait_into(&mut self, out: &mut Vec<(usize, i32, usize)>, max: usize, min: u32, ms: u32) {
        let start = Instant::now();
        let _ = self.submit_queued();
        loop {
            self.reap(out, max);
            let got = out.len() as u32;
            if got >= min || out.len() >= max || ms == 0 || self.inflight.is_empty() || start.elapsed() >= Duration::from_millis(ms as u64) {
                break;
            }
            let left = ms.saturating_sub(start.elapsed().as_millis() as u32).max(1);
            self.wait_event(left.min(100));
        }
    }

    /// Waits up to `budget` for every in-flight request to complete. True when none is left and the ring is closed cleanly.
    pub fn drain(&mut self, budget: Duration) -> bool {
        if self.leaked {
            return false;
        }
        let _ = self.submit_queued();
        let deadline = Instant::now() + budget;
        let mut sink = Vec::new();
        while !self.inflight.is_empty() {
            sink.clear();
            self.reap(&mut sink, 4096);
            for &(u, _, _) in &sink {
                if let Some(p) = self.inflight.iter().position(|&x| x == u) {
                    self.inflight.swap_remove(p);
                }
            }
            if self.inflight.is_empty() {
                break;
            }
            if Instant::now() >= deadline {
                self.leaked = true;
                return false;
            }
            self.wait_event(50);
        }
        true
    }

    /// Flush completion check: the result code of the FLUSH_TAG operation, waiting up to 30 seconds.
    pub fn wait_flush(&mut self) -> Result<(), u32> {
        self.wait_flush_within(Duration::from_secs(30))
    }

    fn wait_flush_within(&mut self, budget: Duration) -> Result<(), u32> {
        let deadline = Instant::now() + budget;
        let _ = self.submit_queued();
        loop {
            let mut cqe = IORING_CQE::default();
            if unsafe { (self.api.pop)(self.h, &mut cqe) }.0 == S_OK {
                if cqe.UserData == FLUSH_TAG {
                    if let Some(p) = self.inflight.iter().position(|&x| x == FLUSH_TAG) {
                        self.inflight.swap_remove(p);
                    }
                    return if cqe.ResultCode.0 == S_OK { Ok(()) } else { Err(cqe.ResultCode.0 as u32) };
                }
                // A request completion seen first: kept for the next reap, still in flight until it is delivered.
                self.held.push_back((cqe.UserData, cqe.ResultCode.0, cqe.Information));
                continue;
            }
            if Instant::now() >= deadline {
                // The flush is still with the kernel and is no longer waited for: it leaves the in-flight list, the ring
                // turns sticky (nothing more is submitted, the in-flight requests fail) and leaked (the kernel may still
                // use the file). A late flush completion is dropped by reap.
                self.abandon(FLUSH_TAG, ERROR_INVALID_PARAMETER);
                return Err(ERROR_INVALID_PARAMETER);
            }
            self.wait_event(100);
        }
    }

    /// The overlapped-shaped record a completion writes into its slot (`outcome` reads these two fields).
    pub fn record(ov: *mut OVERLAPPED, result: i32, info: usize) {
        unsafe {
            (*ov).Internal = result as u32 as usize;
            (*ov).InternalHigh = info;
        }
    }
}

impl Drop for Ring {
    fn drop(&mut self) {
        // A ring with requests still in flight may still own memory: it is left open (the port marks the owner leaked).
        if self.leaked || !self.inflight.is_empty() || !self.queued.is_empty() {
            // The kernel may still read the registration arrays: they are forgotten with the ring, never freed here.
            std::mem::forget(std::mem::take(&mut self.reg_keep));
            std::mem::forget(std::mem::take(&mut self.file_keep));
            return;
        }
        unsafe {
            let _ = (self.api.close)(self.h);
            let _ = CloseHandle(self.event);
        }
    }
}

#[cfg(test)]
mod tests {
    //! Bookkeeping tests on a ring whose entry points are fakes: the completion queue is a list the test fills, so a late
    //! completion for a control tag (a flush or registration that timed out) can be replayed deterministically.
    use super::*;
    use std::cell::RefCell;
    use std::collections::VecDeque;

    thread_local! {
        static CQ: RefCell<VecDeque<IORING_CQE>> = const { RefCell::new(VecDeque::new()) };
    }

    fn post(user: usize, code: i32, info: usize) {
        CQ.with(|q| q.borrow_mut().push_back(IORING_CQE { UserData: user, ResultCode: HRESULT(code), Information: info }));
    }

    unsafe extern "system" fn fake_pop(_h: HIORING, out: *mut IORING_CQE) -> HRESULT {
        match CQ.with(|q| q.borrow_mut().pop_front()) {
            Some(c) => {
                *out = c;
                HRESULT(S_OK)
            }
            None => HRESULT(1),
        }
    }

    /// Never called by these tests: the entry points the bookkeeping does not use.
    unsafe extern "system" fn unused() {
        panic!("the bookkeeping tests never call this entry point");
    }

    unsafe extern "system" fn fake_submit(_h: HIORING, _min: u32, _max: u32, n: *mut u32) -> HRESULT {
        *n = 0;
        HRESULT(S_OK)
    }

    unsafe extern "system" fn fake_reg_buffers(_h: HIORING, _count: u32, _info: *const IORING_BUFFER_INFO, _user: usize) -> HRESULT {
        HRESULT(S_OK)
    }

    unsafe extern "system" fn fake_reg_files(_h: HIORING, _count: u32, _files: *const HANDLE, _user: usize) -> HRESULT {
        HRESULT(S_OK)
    }

    unsafe extern "system" fn fake_close(_h: HIORING) -> HRESULT {
        HRESULT(S_OK)
    }

    fn fake_api() -> &'static Api {
        let u: unsafe extern "system" fn() = unused;
        unsafe {
            Box::leak(Box::new(Api {
                create: std::mem::transmute::<unsafe extern "system" fn(), unsafe extern "system" fn(windows::Win32::Storage::FileSystem::IORING_VERSION, windows::Win32::Storage::FileSystem::IORING_CREATE_FLAGS, u32, u32, *mut windows::Win32::Storage::FileSystem::HIORING) -> windows::core::HRESULT>(u),
                query: std::mem::transmute::<unsafe extern "system" fn(), unsafe extern "system" fn(*mut windows::Win32::Storage::FileSystem::IORING_CAPABILITIES) -> windows::core::HRESULT>(u),
                close: fake_close,
                submit: fake_submit,
                pop: fake_pop,
                read: std::mem::transmute::<unsafe extern "system" fn(), unsafe extern "system" fn(windows::Win32::Storage::FileSystem::HIORING, windows::Win32::Storage::FileSystem::IORING_HANDLE_REF, windows::Win32::Storage::FileSystem::IORING_BUFFER_REF, u32, u64, usize, windows::Win32::Storage::FileSystem::IORING_SQE_FLAGS) -> windows::core::HRESULT>(u),
                write: std::mem::transmute::<unsafe extern "system" fn(), unsafe extern "system" fn(windows::Win32::Storage::FileSystem::HIORING, windows::Win32::Storage::FileSystem::IORING_HANDLE_REF, windows::Win32::Storage::FileSystem::IORING_BUFFER_REF, u32, u64, windows::Win32::Storage::FileSystem::FILE_WRITE_FLAGS, usize, windows::Win32::Storage::FileSystem::IORING_SQE_FLAGS) -> windows::core::HRESULT>(u),
                flush: std::mem::transmute::<unsafe extern "system" fn(), unsafe extern "system" fn(windows::Win32::Storage::FileSystem::HIORING, windows::Win32::Storage::FileSystem::IORING_HANDLE_REF, windows::Win32::Storage::FileSystem::FILE_FLUSH_MODE, usize, windows::Win32::Storage::FileSystem::IORING_SQE_FLAGS) -> windows::core::HRESULT>(u),
                reg_buffers: fake_reg_buffers,
                reg_files: fake_reg_files,
                op_supported: std::mem::transmute::<unsafe extern "system" fn(), unsafe extern "system" fn(windows::Win32::Storage::FileSystem::HIORING, windows::Win32::Storage::FileSystem::IORING_OP_CODE) -> windows::Win32::Foundation::BOOL>(u),
                completion_event: std::mem::transmute::<unsafe extern "system" fn(), unsafe extern "system" fn(windows::Win32::Storage::FileSystem::HIORING, windows::Win32::Foundation::HANDLE) -> windows::core::HRESULT>(u),
            }))
        }
    }

    fn ring_with(api: &'static Api) -> Ring {
        CQ.with(|q| q.borrow_mut().clear());
        Ring { h: HIORING::default(), api, event: HANDLE::default(), queued: Vec::new(), inflight: Vec::new(), reg: Vec::new(), file_reg: false, sticky: None, leaked: false, held: Default::default(), reg_keep: Vec::new(), file_keep: Vec::new() }
    }

    #[test]
    fn a_flush_that_times_out_is_never_delivered_as_a_slot() {
        let mut ring = ring_with(fake_api());
        ring.inflight = vec![FLUSH_TAG, 0x1000];
        assert!(ring.wait_flush_within(Duration::ZERO).is_err());
        assert!(!ring.inflight.contains(&FLUSH_TAG), "the timed-out flush is no longer waited for");
        assert!(ring.failed().is_some(), "the ring is sticky: nothing more is submitted and the in-flight requests fail");
        assert!(ring.leaked, "the kernel may still use the file and the buffers");
        // The late flush completion, then a request completion, arrive after the timeout.
        post(FLUSH_TAG, S_OK, 0);
        post(0x1000, S_OK, 8);
        let mut out = Vec::new();
        ring.reap(&mut out, 8);
        assert_eq!(out, vec![(0x1000, S_OK, 8)], "only the request is delivered; the flush tag is never a slot address");
        assert!(ring.inflight.is_empty());
    }

    #[test]
    fn a_registration_that_times_out_is_never_delivered_as_a_slot() {
        let mut ring = ring_with(fake_api());
        ring.inflight = vec![REG_TAG];
        assert!(ring.wait_registration_within(Duration::ZERO).is_err());
        assert!(!ring.inflight.contains(&REG_TAG));
        assert!(ring.leaked);
        post(REG_TAG, S_OK, 0);
        let mut out = Vec::new();
        ring.reap(&mut out, 8);
        assert!(out.is_empty(), "a late registration completion is dropped, never delivered as a slot");
    }

    #[test]
    fn the_registration_arrays_are_owned_by_the_ring() {
        let mut ring = ring_with(fake_api());
        post(REG_TAG, S_OK, 0);
        ring.register(&[(0x1000, 4096)], None).expect("the fake registration completes");
        assert_eq!(ring.reg_keep.len(), 1, "the buffer info array is kept until the ring closes, not freed when register returns");
        assert_eq!(ring.reg_keep[0].Address as usize, 0x1000);
        assert_eq!(ring.reg_keep[0].Length, 4096);
    }

    #[test]
    fn a_failed_ring_hands_back_only_slot_addresses() {
        let mut ring = ring_with(fake_api());
        ring.queued = vec![REG_TAG];
        ring.inflight = vec![FLUSH_TAG, 0x2000];
        let all = ring.fail_inflight(HRESULT(-1));
        assert_eq!(all, vec![0x2000], "control tags are never recorded into a slot");
    }
}

