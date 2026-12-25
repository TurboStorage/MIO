//! Names for files that were already open before capture started.
//!
//! Kernel-File events tag every read and write with the kernel FILE_OBJECT address, but only name
//! the file when it is opened. For files opened earlier, the system handle table still holds that
//! same FILE_OBJECT address next to the owning process and handle, so (as admin) the handle can be
//! duplicated and asked for its full path.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crossbeam_channel::{bounded, Receiver, Sender};

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, DuplicateHandle, LUID, DUPLICATE_SAME_ACCESS, HANDLE};
use windows::Win32::Security::{AdjustTokenPrivileges, LookupPrivilegeValueW, SE_PRIVILEGE_ENABLED, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY};
use windows::Win32::Storage::FileSystem::{CreateFileW, GetFileType, GetFinalPathNameByHandleW, FILE_ATTRIBUTE_NORMAL, FILE_NAME_NORMALIZED, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TYPE_DISK, GETFINALPATHNAMEBYHANDLE_FLAGS, OPEN_EXISTING, VOLUME_NAME_NT};
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW, PROCESS_DUP_HANDLE, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};

#[link(name = "ntdll")]
extern "system" {
    fn NtQueryObject(handle: HANDLE, class: u32, info: *mut c_void, len: u32, ret_len: *mut u32) -> i32;
    fn NtQuerySystemInformation(class: u32, info: *mut c_void, len: u32, ret_len: *mut u32) -> i32;
}

const SYSTEM_EXTENDED_HANDLE_INFORMATION: u32 = 64;
const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Entry {
    object: usize,
    pid: usize,
    handle: usize,
    access: u32,
    backtrace: u16,
    type_index: u16,
    attributes: u32,
    reserved: u32,
}

/// Turn on SeDebugPrivilege so handles in protected and system processes can be duplicated.
pub fn enable_debug_privilege() {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token).is_err() {
            return;
        }
        let mut luid = LUID::default();
        let name: Vec<u16> = "SeDebugPrivilege\0".encode_utf16().collect();
        if LookupPrivilegeValueW(PCWSTR::null(), PCWSTR(name.as_ptr()), &mut luid).is_ok() {
            let mut tp = TOKEN_PRIVILEGES { PrivilegeCount: 1, ..Default::default() };
            tp.Privileges[0].Luid = luid;
            tp.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
            let _ = AdjustTokenPrivileges(token, false, Some(&tp), 0, None, None);
        }
        let _ = CloseHandle(token);
    }
}

fn parse_handle_snapshot(buf: &[u8]) -> Vec<Entry> {
    let usize_sz = std::mem::size_of::<usize>();
    let head = usize_sz * 2;
    if buf.len() < head {
        return Vec::new();
    }
    let count = usize::from_ne_bytes(buf[..usize_sz].try_into().unwrap());
    let entry_sz = std::mem::size_of::<Entry>();
    let max = (buf.len() - head) / entry_sz;
    let count = count.min(max);
    // SAFETY: `(0..count)` fits inside `buf[head..]`, and `read_unaligned` handles arbitrary alignment.
    let first = unsafe { buf.as_ptr().add(head) as *const Entry };
    (0..count).map(|i| unsafe { std::ptr::read_unaligned(first.add(i)) }).collect()
}

fn snapshot() -> Vec<Entry> {
    let mut len: u32 = 1 << 22;
    loop {
        let usize_sz = std::mem::size_of::<usize>();
        let mut buf = vec![0usize; (len as usize).div_ceil(usize_sz)];
        let buf_bytes = buf.len() * usize_sz;
        let mut ret = 0u32;
        let st = unsafe { NtQuerySystemInformation(SYSTEM_EXTENDED_HANDLE_INFORMATION, buf.as_mut_ptr() as *mut c_void, buf_bytes as u32, &mut ret) };
        if st == STATUS_INFO_LENGTH_MISMATCH {
            if len >= 1 << 30 { return Vec::new(); }
            len = (ret.max(len) as u64 * 3 / 2).min(1 << 30) as u32;
            continue;
        }
        if st < 0 {
            return Vec::new();
        }
        let valid_bytes = if ret > 0 { (ret as usize).min(buf_bytes) } else { buf_bytes };
        let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, valid_bytes) };
        return parse_handle_snapshot(bytes);
    }
}

/// The object type number Windows uses for files on this boot (found from a handle of our own).
fn file_type_index() -> Option<u16> {
    let own = std::process::id() as usize;
    let exe: Vec<u16> = std::env::current_exe().ok()?.as_os_str().encode_wide_z();
    let h = unsafe { CreateFileW(PCWSTR(exe.as_ptr()), 0, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, None, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, None) }.ok()?;
    let fresh = snapshot();
    let idx = fresh.iter().find(|e| e.pid == own && e.handle == h.0 as usize).map(|e| e.type_index);
    unsafe {
        let _ = CloseHandle(h);
    }
    idx
}

trait WideZ {
    fn encode_wide_z(&self) -> Vec<u16>;
}
impl WideZ for std::ffi::OsStr {
    fn encode_wide_z(&self) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        self.encode_wide().chain(std::iter::once(0)).collect()
    }
}

/// Path of our own duplicate handle, if it is a disk file. Can block (see `Querier`).
fn query_dup(dup: HANDLE) -> Option<String> {
    unsafe {
        let out = if GetFileType(dup) == FILE_TYPE_DISK {
            let mut buf = vec![0u16; 1024];
            let n = GetFinalPathNameByHandleW(dup, &mut buf, GETFINALPATHNAMEBYHANDLE_FLAGS(FILE_NAME_NORMALIZED.0 | VOLUME_NAME_NT.0)) as usize;
            if n > 0 && n < buf.len() {
                Some(String::from_utf16_lossy(&buf[..n]))
            } else {
                None
            }
        } else {
            None
        };
        let _ = CloseHandle(dup);
        out
    }
}

/// Runs the queries on a bounded worker pool with a per-query timeout. Asking about a handle that
/// another program is blocked on (a pipe read, a folder watch) waits until that program's call
/// finishes, maybe never; a stuck worker is abandoned up to `max_workers` concurrent stuck threads
/// so neither the scan hangs nor threads leak without bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AskOutcome {
    /// The query finished (with or without a path).
    Answered,
    /// This object's query timed out: never ask about this object again.
    Stuck,
    /// All workers are busy on other stuck calls, so this object was not even asked. Not the object's fault:
    /// it must be retried on a later scan once a worker frees up.
    NoCapacity,
}

impl AskOutcome {
    fn remember_object_as_stuck(self) -> bool {
        self == AskOutcome::Stuck
    }
}

struct WorkerChan {
    tx: Sender<usize>,
    rx: Receiver<Option<String>>,
}

struct WorkerGuard(Arc<AtomicUsize>);
impl Drop for WorkerGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

struct Querier {
    worker: Option<WorkerChan>,
    active_workers: Arc<AtomicUsize>,
    max_workers: usize,
    timeout: Duration,
    query_fn: Arc<dyn Fn(usize) -> Option<String> + Send + Sync>,
    close_fn: Arc<dyn Fn(usize) + Send + Sync>,
}

impl Querier {
    fn new() -> Querier {
        Self::with_test_hooks(
            Duration::from_millis(120),
            4,
            Arc::new(|h| query_dup(HANDLE(h as *mut c_void))),
            Arc::new(|h| unsafe { let _ = CloseHandle(HANDLE(h as *mut c_void)); }),
        )
    }

    fn with_test_hooks(
        timeout: Duration,
        max_workers: usize,
        query_fn: Arc<dyn Fn(usize) -> Option<String> + Send + Sync>,
        close_fn: Arc<dyn Fn(usize) + Send + Sync>,
    ) -> Querier {
        let mut q = Querier {
            worker: None,
            active_workers: Arc::new(AtomicUsize::new(0)),
            max_workers: max_workers.max(1),
            timeout,
            query_fn,
            close_fn,
        };
        let _ = q.try_spawn_worker();
        q
    }

    fn try_spawn_worker(&mut self) -> bool {
        let mut cur = self.active_workers.load(Ordering::SeqCst);
        loop {
            if cur >= self.max_workers {
                return false;
            }
            match self.active_workers.compare_exchange(cur, cur + 1, Ordering::SeqCst, Ordering::SeqCst) {
                Ok(_) => break,
                Err(actual) => cur = actual,
            }
        }
        let guard = WorkerGuard(self.active_workers.clone());
        let (tx, wrx) = bounded::<usize>(1);
        let (wtx, rx) = bounded::<Option<String>>(1);
        let qfn = self.query_fn.clone();
        match std::thread::Builder::new().name("mapio-handle-query".into()).spawn(move || {
            let _guard = guard;
            while let Ok(h) = wrx.recv() {
                if wtx.send(qfn(h)).is_err() {
                    break;
                }
            }
        }) {
            Ok(_) => {
                self.worker = Some(WorkerChan { tx, rx });
                true
            }
            Err(_) => false,
        }
    }

    #[cfg(any(test, target_os = "linux"))]
    fn active_worker_count(&self) -> usize {
        self.active_workers.load(Ordering::SeqCst)
    }

    /// The path (None when it isn't a disk file or the query got stuck), and whether it got stuck.
    fn ask(&mut self, dup: HANDLE) -> (Option<String>, AskOutcome) {
        self.ask_raw(dup.0 as usize)
    }

    fn ask_raw(&mut self, h: usize) -> (Option<String>, AskOutcome) {
        if self.worker.is_none() && !self.try_spawn_worker() {
            (self.close_fn)(h);
            return (None, AskOutcome::NoCapacity);
        }
        let sent = self
            .worker
            .as_ref()
            .map(|w| w.tx.send(h).is_ok())
            .unwrap_or(false);
        if !sent {
            self.worker = None;
            if !self.try_spawn_worker() {
                (self.close_fn)(h);
                return (None, AskOutcome::NoCapacity);
            }
            let resent = self
                .worker
                .as_ref()
                .map(|w| w.tx.send(h).is_ok())
                .unwrap_or(false);
            if !resent {
                self.worker = None;
                (self.close_fn)(h);
                return (None, AskOutcome::Answered);
            }
        }
        let res = self.worker.as_ref().unwrap().rx.recv_timeout(self.timeout);
        match res {
            Ok(p) => (p, AskOutcome::Answered),
            Err(_) => {
                // Abandon the stuck worker channel; it will exit when its in-flight call finishes.
                self.worker = None;
                (None, AskOutcome::Stuck)
            }
        }
    }
}

// A physical drive need not have a filesystem path. Use the object manager's
// name, on a duplicate owned by the bounded worker. Never follow a returned
// pointer outside the reply, even if the reported length looks plausible.
fn disk_object_name(h: HANDLE) -> Option<String> {
    use windows::Win32::Foundation::UNICODE_STRING;
    let mut words = [0usize; 1024];
    let bytes = std::mem::size_of_val(&words);
    let mut used = 0;
    // ObjectNameInformation = 1. The aligned reply starts with UNICODE_STRING.
    let status = unsafe { NtQueryObject(h, 1, words.as_mut_ptr().cast(), bytes as u32, &mut used) };
    let used = used as usize;
    if status < 0 || used > bytes || used < std::mem::size_of::<UNICODE_STRING>() { return None; }
    let s = unsafe { &*words.as_ptr().cast::<UNICODE_STRING>() };
    let offset = (s.Buffer.0 as usize).checked_sub(words.as_ptr() as usize)?;
    let len = s.Length as usize;
    if len == 0 || len > s.MaximumLength as usize || offset < std::mem::size_of::<UNICODE_STRING>()
        || offset.checked_add(len)? > used || (offset | len) & 1 != 0 { return None; }
    let data = unsafe { std::slice::from_raw_parts(words.as_ptr().cast::<u16>().add(offset / 2), len / 2) };
    String::from_utf16(data).ok()
}

/// The disk number behind a handle that has no readable name (IOCTL_STORAGE_GET_DEVICE_NUMBER, which needs no access right). A
/// handle to a physical disk or one of its volumes always answers it; a file on a file system never does, and a file whose name
/// is gone (deleted while open, for example) is the usual reason a name cannot be read.
fn device_number(h: HANDLE) -> Option<u32> {
    use windows::Win32::Foundation::{GetLastError, ERROR_IO_PENDING};
    use windows::Win32::System::Threading::CreateEventW;
    use windows::Win32::System::IO::{DeviceIoControl, GetOverlappedResult, OVERLAPPED};
    const IOCTL_STORAGE_GET_DEVICE_NUMBER: u32 = 0x002D_1080;
    let mut out = [0u32; 3]; // STORAGE_DEVICE_NUMBER: DeviceType, DeviceNumber, PartitionNumber
    let mut got = 0u32;
    // SAFETY: `out`, `got` and `ov` live until the call has ended; the wait below never returns before that. The event's low bit
    // keeps the completion off any completion port the handle's owner has.
    unsafe {
        let event = CreateEventW(None, true, false, None).ok()?;
        let mut ov = OVERLAPPED { hEvent: HANDLE((event.0 as usize | 1) as *mut c_void), ..Default::default() };
        let r = DeviceIoControl(h, IOCTL_STORAGE_GET_DEVICE_NUMBER, None, 0, Some(out.as_mut_ptr().cast()), 12, Some(&mut got), Some(&mut ov));
        let ok = r.is_ok() || (GetLastError() == ERROR_IO_PENDING && GetOverlappedResult(h, &ov, &mut got, true).is_ok());
        let _ = CloseHandle(event);
        (ok && got >= 12).then_some(out[1])
    }
}

/// What the worker answers for a handle without a name: the disk it belongs to, or that it is not a disk.
const UNNAMED_DISK: &str = "?disk ";
const UNNAMED_FILE: &str = "?file";

fn check_disk_owner(pid: usize, name: &str, target: &str, disk: u32) -> Result<(), String> {
    if let Some(n) = name.strip_prefix(UNNAMED_DISK) {
        if n.parse() == Ok(disk) {
            return Err(format!("Refused: PID {pid} holds another raw handle to disk {disk}."));
        }
        return Ok(());
    }
    if name == UNNAMED_FILE {
        return Ok(());
    }
    if name.is_empty() {
        return Err(format!("Refused: PID {pid} holds a disk handle that could not be named."));
    }
    if name.trim_end_matches('\\').eq_ignore_ascii_case(target.trim_end_matches('\\')) {
        return Err(format!("Refused: PID {pid} holds another raw handle to {target}."));
    }
    Ok(())
}

/// Whether a process runs with administrator rights. None when its token cannot be read.
fn is_elevated(process: HANDLE) -> Option<bool> {
    use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION};
    let mut token = HANDLE::default();
    let mut e = TOKEN_ELEVATION::default();
    let mut n = 0u32;
    // SAFETY: `token`, `e` and `n` live for the calls, and the token is closed once.
    unsafe {
        OpenProcessToken(process, TOKEN_QUERY, &mut token).ok()?;
        let ok = GetTokenInformation(token, TokenElevation, Some((&mut e as *mut TOKEN_ELEVATION).cast()), std::mem::size_of::<TOKEN_ELEVATION>() as u32, &mut n).is_ok();
        let _ = CloseHandle(token);
        ok.then_some(e.TokenIsElevated != 0)
    }
}

/// FILE_READ_DATA, FILE_WRITE_DATA and FILE_APPEND_DATA: without one of them a handle can neither read nor write a disk.
const DATA_ACCESS: u32 = 0x7;
/// The most lookups that may hang (a pipe with a read waiting, for example) before the scan gives up.
const MAX_STALLED: usize = 16;

/// Positive evidence of another open is a veto. Protected processes and
/// handles that close or do not answer during enumeration cannot establish exclusivity: they are counted in the note.
/// Handles of a process without administrator rights are counted, not looked up: Windows does not let it open a
/// physical disk for reading or writing itself. A copy of the erase handle is still a veto there.
pub(crate) fn check_disk_holders(send: HANDLE, disk: u32) -> Result<String, String> {
    use windows::Win32::Storage::FileSystem::QueryDosDeviceW;

    let mut buf = [0u16; 1024];
    let n = unsafe { QueryDosDeviceW(&windows::core::HSTRING::from(format!("PhysicalDrive{disk}")), Some(&mut buf)) } as usize;
    let target = buf.get(..n).and_then(|b| b.split(|c| *c == 0).next()).filter(|s| !s.is_empty())
        .and_then(|s| String::from_utf16(s).ok()).ok_or("Refused: cannot resolve the physical disk name.")?;
    check_disk_snapshot(send, &target, disk, &snapshot())
}

fn check_disk_snapshot(send: HANDLE, target: &str, disk: u32, entries: &[Entry]) -> Result<String, String> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::sync::{Mutex, OnceLock};
    static WORKER: OnceLock<Mutex<Querier>> = OnceLock::new();
    let start = std::time::Instant::now();
    let own = std::process::id() as usize;
    let sender = entries.iter().find(|e| e.pid == own && e.handle == send.0 as usize)
        .ok_or("Refused: the erase handle is missing from the system handle snapshot.")?;
    let pool = WORKER.get_or_init(|| Mutex::new(Querier::with_test_hooks(Duration::from_millis(250), MAX_STALLED, Arc::new(|raw| {
        let h = HANDLE(raw as *mut c_void);
        // None is reserved for non-disk objects. An object without a usable
        // name is asked for its disk number instead.
        let name = (unsafe { GetFileType(h) } == FILE_TYPE_DISK)
            .then(|| disk_object_name(h).unwrap_or_else(|| device_number(h).map_or(UNNAMED_FILE.into(), |n| format!("{UNNAMED_DISK}{n}"))));
        unsafe { let _ = CloseHandle(h); }
        name
    }), Arc::new(|raw| unsafe { let _ = CloseHandle(HANDLE(raw as *mut c_void)); }))));
    let mut worker = pool.try_lock().map_err(|_| "Refused: the disk handle scanner is unavailable.")?;
    let mut processes = HashMap::new();
    let (mut missed, mut skipped, mut silent) = (0usize, 0usize, Vec::new());
    // Check the sender first. A platform where raw handles cannot be named must refuse.
    for e in std::iter::once(sender).chain(entries.iter().filter(|e| e.type_index == sender.type_index && !std::ptr::eq(*e, sender) && (e.access & DATA_ACCESS != 0 || (e.object != 0 && e.object == sender.object)))) {
        if start.elapsed() >= Duration::from_secs(5) { return Err("Refused: disk handle scan exceeded five seconds.".into()); }
        let is_sender = std::ptr::eq(e, sender);
        if !is_sender && sender.object != 0 && sender.object == e.object {
            return Err(format!("Refused: PID {} holds a duplicate of the erase handle.", e.pid));
        }
        let process = if e.pid == own {
            unsafe { GetCurrentProcess() }
        } else {
            let proc = processes.entry(e.pid).or_insert_with(|| unsafe {
                let h = OpenProcess(PROCESS_DUP_HANDLE | PROCESS_QUERY_LIMITED_INFORMATION, false, e.pid as u32).or_else(|_| OpenProcess(PROCESS_DUP_HANDLE, false, e.pid as u32)).ok()?;
                let elevated = is_elevated(h) != Some(false);
                Some((OwnedHandle::from_raw_handle(h.0), elevated))
            });
            let Some((proc, elevated)) = proc else { missed += 1; continue };
            if !*elevated { skipped += 1; continue; }
            HANDLE(proc.as_raw_handle())
        };
        let mut dup = HANDLE::default();
        if unsafe { DuplicateHandle(process, HANDLE(e.handle as *mut c_void), GetCurrentProcess(), &mut dup, 0, false, DUPLICATE_SAME_ACCESS) }.is_err() {
            if is_sender { return Err("Refused: cannot inspect the erase handle.".into()); }
            missed += 1;
            continue;
        }
        let (name, outcome) = worker.ask(dup);
        if outcome != AskOutcome::Answered {
            // No lookup thread left means the rest of the list would go unread: refuse.
            if is_sender || outcome == AskOutcome::NoCapacity || silent.len() >= MAX_STALLED { return Err(format!("Refused: handle lookup stalled for PID {}.", e.pid)); }
            silent.push(e.pid);
            continue;
        }
        if is_sender {
            if !name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(target)) {
                return Err(format!("Refused: the erase handle could not be matched to {target}."));
            }
        } else if let Some(name) = name {
            check_disk_owner(e.pid, &name, target, disk)?;
        }
    }
    silent.dedup();
    let silent = if silent.is_empty() { String::new() } else { format!(" No answer from a handle of PID {silent:?}.") };
    Ok(format!("No competing raw handle identified for {target}. {missed} handles inaccessible or closed. {skipped} handles of programs without administrator rights not checked.{silent} Exclusive access is unproven."))
}

pub struct Scanner {
    type_index: Option<u16>,
    own: usize,
    querier: Querier,
    /// Objects whose query got stuck once: never asked again.
    stuck: HashSet<u64>,
}

impl Scanner {
    pub fn new() -> Scanner {
        enable_debug_privilege();
        Scanner { type_index: file_type_index(), own: std::process::id() as usize, querier: Querier::new(), stuck: HashSet::new() }
    }

    /// Whether open files can be named at all: a file-object type in the handle table, and object addresses that are not
    /// hidden (Windows hides them without administrator rights). A scan that cannot run is an error, never an empty list.
    #[cfg(windows)]
    pub fn usable(&self) -> Result<(), String> {
        if self.type_index.is_none() {
            return Err("the file-object type is not in the handle table".into());
        }
        if snapshot().iter().all(|e| e.object == 0) {
            return Err("object addresses are hidden (MapIO is not elevated), so open files cannot be named".into());
        }
        Ok(())
    }

    /// Shared walk over the handle snapshot. Returns (owner pid, FILE_OBJECT address, NT path) for every
    /// object the querier names. Without `per_pid`, each object appears once (first holder wins), which is
    /// what `scan` needs. With `per_pid`, every other process holding a named object gets its own entry.
    fn collect_open(&mut self, want: Option<&HashSet<u64>>, per_pid: bool) -> Vec<(u32, u64, String)> {
        let mut out = Vec::new();
        let Some(ti) = self.type_index else { return out };
        let mut procs: HashMap<usize, Option<HANDLE>> = HashMap::new();
        let mut resolved: HashMap<u64, String> = HashMap::new();
        for e in snapshot() {
            if e.type_index != ti || e.pid == self.own {
                continue;
            }
            let obj = e.object as u64;
            if obj == 0 {
                continue;
            }
            if let Some(w) = want {
                if !w.contains(&obj) {
                    continue;
                }
            }
            if let Some(p) = resolved.get(&obj) {
                if per_pid {
                    out.push((e.pid as u32, obj, p.clone()));
                }
                continue;
            }
            if self.stuck.contains(&obj) {
                continue;
            }
            let ph = *procs.entry(e.pid).or_insert_with(|| unsafe { OpenProcess(PROCESS_DUP_HANDLE, false, e.pid as u32).ok() });
            let Some(ph) = ph else { continue };
            let mut dup = HANDLE::default();
            if unsafe { DuplicateHandle(ph, HANDLE(e.handle as *mut c_void), GetCurrentProcess(), &mut dup, 0, false, DUPLICATE_SAME_ACCESS) }.is_err() {
                continue;
            }
            let (p, outcome) = self.querier.ask(dup);
            if outcome.remember_object_as_stuck() {
                self.stuck.insert(obj);
            }
            if let Some(p) = p {
                resolved.insert(obj, p.clone());
                out.push((e.pid as u32, obj, p));
            }
        }
        for h in procs.into_values().flatten() {
            unsafe {
                let _ = CloseHandle(h);
            }
        }
        out
    }

    /// FILE_OBJECT address -> NT path, for every open file (`want` = None) or just the wanted objects.
    pub fn scan(&mut self, want: Option<&HashSet<u64>>) -> HashMap<u64, String> {
        self.collect_open(want, false).into_iter().map(|(_, obj, path)| (obj, path)).collect()
    }

    /// (pid, process image name, NT path) for every open file the querier names, one row per holder.
    /// Process names are looked up once per pid; an unreadable name is reported as "PID <n>".
    #[cfg(windows)]
    pub fn scan_open_files(&mut self) -> Vec<(u32, String, String)> {
        let mut names: HashMap<u32, String> = HashMap::new();
        self.collect_open(None, true)
            .into_iter()
            .map(|(pid, _obj, path)| {
                let name = names.entry(pid).or_insert_with(|| process_image_name(pid)).clone();
                (pid, name, path)
            })
            .collect()
    }
}

/// Image file name of a process (`app.exe`), or "PID <n>" when the process cannot be opened or queried.
#[cfg(windows)]
fn process_image_name(pid: u32) -> String {
    let fallback = format!("PID {pid}");
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return fallback };
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        if !ok {
            return fallback;
        }
        image_base_name(&String::from_utf16_lossy(&buf[..len as usize])).unwrap_or(fallback)
    }
}

/// The file-name part of a full image path (`C:\Apps\app.exe` gives `app.exe`).
#[cfg(windows)]
fn image_base_name(full: &str) -> Option<String> {
    full.rsplit(['\\', '/']).next().filter(|s| !s.is_empty()).map(str::to_string)
}

/// Plain-English report of which processes hold a volume open, for a refused lock or offline.
/// `volume_device_prefixes` are the device-form prefixes of the volume (`\Device\HarddiskVolumeN\`).
#[cfg(windows)]
#[allow(dead_code)] // no caller yet; wired into the volume-lock refusal path later
pub fn volume_blocker_report(label: &str, win32_error: u32, volume_device_prefixes: &[&str]) -> String {
    let mut scanner = Scanner::new();
    let open = scanner.scan_open_files();
    let holders = crate::probe::lock_blockers::holders_on_volume(&open, volume_device_prefixes);
    crate::probe::lock_blockers::report(label, win32_error, &holders, 20)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_holder_matches_only_the_whole_object_name() {
        let target = r"\Device\Harddisk1\DR1";
        let check_disk_owner = |pid, name: &str, target| check_disk_owner(pid, name, target, 1);
        assert!(check_disk_owner(7, "", target).is_err());
        assert!(check_disk_owner(7, "?disk 1", target).unwrap_err().contains("PID 7"), "an unnamed handle to this disk");
        assert!(check_disk_owner(7, "?disk 10", target).is_ok() && check_disk_owner(7, "?file", target).is_ok());
        assert!(check_disk_owner(7, r"\device\harddisk1\dr1\", target).unwrap_err().contains("PID 7"));
        assert!(check_disk_owner(7, r"\Device\Harddisk1\DR10", target).is_ok());
        assert!(check_disk_owner(7, r"\Device\HarddiskVolume1\x", target).is_ok());
    }

    #[test]
    fn a_file_never_answers_for_a_disk_and_a_disk_always_does() {
        use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
        let exe = std::env::current_exe().unwrap();
        let file = std::fs::File::open(&exe).unwrap();
        assert_eq!(device_number(HANDLE(file.as_raw_handle())), None, "a file");
        let overlapped = std::fs::OpenOptions::new().read(true).custom_flags(0x4000_0000).open(&exe).unwrap();
        assert_eq!(device_number(HANDLE(overlapped.as_raw_handle())), None, "a file opened for overlapped I/O");
        // No access right is asked for, so nothing on the disk can be read or changed through this handle.
        let disk = std::fs::OpenOptions::new().access_mode(0).share_mode(7).open(r"\\.\PhysicalDrive0").unwrap();
        assert_eq!(device_number(HANDLE(disk.as_raw_handle())), Some(0));
    }

    #[test]
    fn object_name_is_read_from_a_regular_file_fixture() {
        use std::os::windows::io::AsRawHandle;
        let path = std::env::current_exe().unwrap();
        let file = std::fs::File::open(&path).unwrap();
        let name = disk_object_name(HANDLE(file.as_raw_handle())).unwrap();
        assert!(name.ends_with(path.file_name().unwrap().to_str().unwrap()));
        let other = std::fs::File::open(path).unwrap();
        let send = HANDLE(file.as_raw_handle());
        let entry = |f: &std::fs::File| Entry {
            object: 0, pid: std::process::id() as usize, handle: f.as_raw_handle() as usize,
            access: 1, backtrace: 0, type_index: 1, attributes: 0, reserved: 0,
        };
        assert!(check_disk_snapshot(send, &name, 1, &[]).is_err());
        assert!(check_disk_snapshot(send, "wrong target", 1, &[entry(&file)]).is_err());
        assert!(check_disk_snapshot(send, &name, 1, &[entry(&file)]).is_ok());
        let err = check_disk_snapshot(send, &name, 1, &[entry(&file), entry(&other)]).unwrap_err();
        assert!(err.contains("another raw handle"), "{err}");
        let no_data = Entry { access: 0x0010_0080, ..entry(&other) };
        assert!(check_disk_snapshot(send, &name, 1, &[entry(&file), no_data]).is_ok(), "a handle that can neither read nor write");
        let same = Entry { access: 0, object: 9, ..entry(&other) };
        let err = check_disk_snapshot(send, &name, 1, &[Entry { object: 9, ..entry(&file) }, same]).unwrap_err();
        assert!(err.contains("duplicate"), "{err}");
    }

    #[test]
    fn names_files_open_in_other_processes() {
        let mut s = Scanner::new();
        assert!(s.type_index.is_some(), "file object type found");
        // Without admin + SeDebugPrivilege, Windows hides object addresses (all zero): nothing to match.
        if snapshot().iter().all(|e| e.object == 0) {
            println!("not elevated: object addresses hidden, skipping");
            return;
        }
        let found = s.scan(None);
        let sample: Vec<&String> = found.values().take(5).collect();
        println!("named {} open files, e.g. {:?}", found.len(), sample);
        assert!(found.len() > 50, "open files named: {}", found.len());
        assert!(found.values().all(|p| p.starts_with(r"\Device\")));
    }

    #[test]
    fn image_base_name_takes_the_file_part() {
        assert_eq!(image_base_name(r"C:\Program Files\App\app.exe").as_deref(), Some("app.exe"));
        assert_eq!(image_base_name("svchost.exe").as_deref(), Some("svchost.exe"));
        assert_eq!(image_base_name(r"C:\dir\"), None);
    }

    #[test]
    fn parses_unaligned_and_truncated_handle_snapshots() {
        let head = std::mem::size_of::<usize>() * 2;
        let entry_sz = std::mem::size_of::<Entry>();
        let e0 = Entry {
            object: 0x1122_3344,
            pid: 42,
            handle: 0x10,
            access: 0x12019f,
            backtrace: 1,
            type_index: 37,
            attributes: 2,
            reserved: 0,
        };
        let e1 = Entry {
            object: 0x5566_7788,
            pid: 99,
            handle: 0x20,
            access: 0x100000,
            backtrace: 0,
            type_index: 37,
            attributes: 0,
            reserved: 0,
        };

        // Place snapshot at +1 byte offset so the slice pointer is guaranteed misaligned.
        let mut backing = vec![0xAAu8; 1 + head + 2 * entry_sz];
        let s = &mut backing[1..];
        s[..std::mem::size_of::<usize>()].copy_from_slice(&5usize.to_ne_bytes()); // claimed count=5, only 2 fit
        unsafe {
            std::ptr::write_unaligned(s.as_mut_ptr().add(head) as *mut Entry, e0);
            std::ptr::write_unaligned(s.as_mut_ptr().add(head + entry_sz) as *mut Entry, e1);
        }
        let got = parse_handle_snapshot(&backing[1..]);
        assert_eq!(got, vec![e0, e1]);

        // Truncated headers (< head) return empty safely.
        assert!(parse_handle_snapshot(&[]).is_empty());
        assert!(parse_handle_snapshot(&backing[1..1 + head - 1]).is_empty());
    }

    #[test]
    fn querier_bounds_worker_threads_on_timeouts() {
        use std::sync::mpsc;
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let release_rx = Arc::new(parking_lot::Mutex::new(release_rx));
        let spawned = Arc::new(AtomicUsize::new(0));
        let closed = Arc::new(AtomicUsize::new(0));

        let spawned_cb = spawned.clone();
        let rx_cb = release_rx.clone();
        let closed_cb = closed.clone();

        let mut q = Querier::with_test_hooks(
            // Long enough for a thread to start and answer on a busy PC.
            Duration::from_millis(500),
            2,
            Arc::new(move |h| {
                if h == 999 {
                    spawned_cb.fetch_add(1, Ordering::SeqCst);
                    let _ = rx_cb.lock().recv();
                    None
                } else {
                    Some(format!("ok-{h}"))
                }
            }),
            Arc::new(move |_h| {
                closed_cb.fetch_add(1, Ordering::SeqCst);
            }),
        );

        // Normal query works.
        assert_eq!(q.ask_raw(1), (Some("ok-1".to_string()), AskOutcome::Answered));

        // Repeated stuck queries must never exceed max_workers=2 live threads. The first two time out on their
        // own object (Stuck); once both workers are busy, later objects are NoCapacity and must not be remembered
        // as stuck (they were never asked).
        let mut outcomes = Vec::new();
        for _ in 0..6 {
            let (res, outcome) = q.ask_raw(999);
            assert_eq!(res, None);
            assert_ne!(outcome, AskOutcome::Answered);
            outcomes.push(outcome);
            assert!(q.active_worker_count() <= 2, "active workers exceeded cap: {}", q.active_worker_count());
        }
        assert_eq!(outcomes[0], AskOutcome::Stuck);
        assert_eq!(outcomes[1], AskOutcome::Stuck);
        assert!(outcomes[2..].iter().all(|o| *o == AskOutcome::NoCapacity));
        assert!(!AskOutcome::NoCapacity.remember_object_as_stuck());
        assert!(AskOutcome::Stuck.remember_object_as_stuck());
        assert!(closed.load(Ordering::SeqCst) >= 4, "rejected queries must close dup handles");

        // Unblock stuck workers and allow cleanup.
        for _ in 0..4 {
            let _ = release_tx.send(());
        }
        // Wait for the released workers to finish (a fixed sleep was flaky on a loaded machine).
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while q.active_worker_count() > 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(q.ask_raw(2), (Some("ok-2".to_string()), AskOutcome::Answered));
    }
}
