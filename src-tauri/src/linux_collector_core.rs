//! CO-RE eBPF ring-buffer event decoder & schema validation for the Linux collector.
//! Keeps binary record decoding pure and unit-tested on both Windows and Linux.

use crate::capture_types::{EventCategory, EventSource};
use crate::linux_collector::{resolve_path, Hub};
use crate::linux_collector_protocol::{Event, Operation};
use std::ffi::{c_char, c_int, c_void, CString};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU8, Ordering::Relaxed};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const BPF_NAME_LEN: usize = 128;

/// Allowlisted locations for the precompiled CO-RE eBPF object when running as root.
pub const CORE_BPF_OBJ_ALLOWLIST: [&str; 2] = [
    "/usr/lib/mapio/mapio_collector.bpf.o",
    "/usr/local/lib/mapio/mapio_collector.bpf.o",
];

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct BpfEventRecord {
    pub pid: u32,
    pub fd: i32,
    pub bytes: u32,
    pub category: u8,
    pub _pad: [u8; 3],
    pub name: [u8; BPF_NAME_LEN],
    /// When the call happened: bpf_ktime_get_ns (CLOCK_MONOTONIC), stamped in the probe.
    pub ts_ns: u64,
    /// i_ino and s_dev (the kernel's encoding, not st_dev) of the file the descriptor named; 0, 0 when the probe could not walk to it.
    pub ino: u64,
    pub dev: u32,
    pub _pad2: u32,
}

/// The file identity a record carries, `(dev, ino)`, or `(0, 0)` for a record without one.
pub fn record_identity(raw: &[u8]) -> (u32, u64) {
    use std::mem::{offset_of, size_of};
    if raw.len() < size_of::<BpfEventRecord>() { return (0, 0); }
    let ino = u64::from_ne_bytes(raw[offset_of!(BpfEventRecord, ino)..][..8].try_into().unwrap_or([0; 8]));
    let dev = u32::from_ne_bytes(raw[offset_of!(BpfEventRecord, dev)..][..4].try_into().unwrap_or([0; 4]));
    (dev, ino)
}

/// The path each (pid, descriptor) was resolved to, kept while the descriptor still names the same file. Resolving costs a
/// `stat` and a `readlink` on /proc/PID/fd/N per event; a program reading one file thousands of times pays that once.
/// An entry is trusted only while (a) the record's own device and inode match (the descriptor was reused for another file),
/// (b) no rename or delete event has been seen (a rename keeps the inode, and a directory rename changes the path of every
/// file under it while the event names only the directory: any such event empties the cache), and (c) less than `ttl` has
/// passed (bounds what nothing reports: a rename through io_uring, or a descriptor reused for another hard link of the same
/// file). Only a successful resolution is kept, so a file closed too soon does not shadow its next open.
pub struct PathCache {
    map: std::collections::HashMap<(u32, i32), CacheEntry>,
    ttl: Duration,
    cap: usize,
}

struct CacheEntry { dev: u32, ino: u64, path: String, at: Instant }

impl PathCache {
    pub fn new(ttl: Duration, cap: usize) -> Self { Self { map: std::collections::HashMap::new(), ttl, cap } }
    #[allow(clippy::len_without_is_empty)] // len is the cache's entry count; is_empty has no caller
    pub fn len(&self) -> usize { self.map.len() }
    pub fn clear(&mut self) { self.map.clear(); }
    /// Every record goes through here before it is resolved: a rename or delete invalidates what was learnt.
    pub fn observe(&mut self, category: EventCategory) {
        if matches!(category, EventCategory::Rename | EventCategory::Delete) { self.clear(); }
    }
    pub fn lookup(&mut self, pid: u32, fd: i32, dev: u32, ino: u64, now: Instant, resolve: impl FnOnce() -> Option<String>) -> Option<String> {
        if ino == 0 { return resolve(); }
        if let Some(e) = self.map.get(&(pid, fd)) {
            if e.ino == ino && e.dev == dev && now.duration_since(e.at) < self.ttl { return Some(e.path.clone()); }
        }
        let resolved = resolve();
        match &resolved {
            Some(path) => {
                if self.map.len() >= self.cap { self.map.clear(); }
                self.map.insert((pid, fd), CacheEntry { dev, ino, path: path.clone(), at: now });
            }
            None => { self.map.remove(&(pid, fd)); }
        }
        resolved
    }
}

/// How long a resolved path is trusted without a rename or delete event, and how many descriptors are remembered.
const CACHE_TTL: Duration = Duration::from_secs(1);
const CACHE_CAP: usize = 4096;

/// Read the ring this often. The kernel's default is to wake the reader for every record whenever it is caught up, which at
/// 20 000 records a second is 20 000 wakeups the probes pay for (on the traced program's own core); the probes submit
/// without waking anyone and the reader comes by on a timer. Events reach the desktop up to this much later, each carrying
/// the time of its call. The period is also how long a descriptor has to stay open to be named: the path is read from
/// /proc after the read, so a file closed within one period is counted as filtered (scripts/linux/collector-proofs.py lifetime).
pub const CONSUME_PERIOD: Duration = Duration::from_millis(10);
/// A consume that returned this many records means more is probably waiting: read again without sleeping.
pub const BACKLOG_RECORDS: i32 = 4096;

pub fn next_wait(consumed: i32) -> Duration {
    if consumed >= BACKLOG_RECORDS { Duration::ZERO } else { CONSUME_PERIOD }
}

/// A record's wall-clock time in ms: its kernel stamp plus `mono_to_real_ns` (wall clock minus CLOCK_MONOTONIC, read at the
/// poll). A record without a usable stamp takes `fallback_ms`, the time it was read.
pub fn record_time_ms(raw: &[u8], mono_to_real_ns: i64, fallback_ms: u64) -> u64 {
    let at = std::mem::offset_of!(BpfEventRecord, ts_ns);
    let Some(b) = raw.get(at..at + 8) else { return fallback_ms };
    let ts = u64::from_ne_bytes(b.try_into().unwrap_or([0; 8]));
    if ts == 0 { return fallback_ms; }
    let ns = ts as i128 + mono_to_real_ns as i128;
    if ns <= 0 { fallback_ms } else { (ns / 1_000_000) as u64 }
}

/// Wall clock minus CLOCK_MONOTONIC, in ns, right now.
#[allow(clippy::unnecessary_cast)] // timespec fields are i64 only on 64-bit Linux; the casts keep the ns math i64 on every target
fn mono_to_real_ns() -> i64 {
    let ns = |clock| {
        let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        // SAFETY: ts is a valid timespec for the call to fill; both clocks exist on every Linux kernel.
        unsafe { libc::clock_gettime(clock, &mut ts) };
        ts.tv_sec as i64 * 1_000_000_000 + ts.tv_nsec as i64
    };
    let mono = ns(libc::CLOCK_MONOTONIC);
    ns(libc::CLOCK_REALTIME) - mono
}

pub fn decode_category(code: u8) -> Option<(EventCategory, Operation)> {
    match code {
        1 => Some((EventCategory::ScalarRead, Operation::Read)),
        2 => Some((EventCategory::ScalarWrite, Operation::Write)),
        3 => Some((EventCategory::VectoredRead, Operation::Read)),
        4 => Some((EventCategory::VectoredWrite, Operation::Write)),
        5 => Some((EventCategory::AsyncRead, Operation::Read)),
        6 => Some((EventCategory::AsyncWrite, Operation::Write)),
        7 => Some((EventCategory::MmapRead, Operation::Read)),
        8 => Some((EventCategory::MmapWrite, Operation::Write)),
        9 => Some((EventCategory::Create, Operation::Create)),
        10 => Some((EventCategory::Delete, Operation::Delete)),
        11 => Some((EventCategory::Rename, Operation::Rename)),
        _ => None,
    }
}

pub fn decode_ringbuf_sample(
    raw: &[u8],
    time_ms: u64,
    resolve_fd: impl Fn(u32, i32) -> Option<String>,
) -> Option<Event> {
    if raw.len() < std::mem::size_of::<BpfEventRecord>() {
        return None;
    }
    let pid = u32::from_ne_bytes(raw[0..4].try_into().ok()?);
    let fd = i32::from_ne_bytes(raw[4..8].try_into().ok()?);
    let bytes = u32::from_ne_bytes(raw[8..12].try_into().ok()?);
    let cat_code = raw[12];
    if pid == 0 {
        return None;
    }
    let (category, operation) = decode_category(cat_code)?;
    if category.carries_bytes() && bytes == 0 {
        return None;
    }
    let name_bytes = &raw[16..16 + BPF_NAME_LEN];
    let nul = name_bytes.iter().position(|&b| b == 0).unwrap_or(BPF_NAME_LEN);
    let inline_name = std::str::from_utf8(&name_bytes[..nul])
        .ok()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let path = if fd >= 0 {
        resolve_fd(pid, fd).or(inline_name)
    } else {
        inline_name
    };

    Some(Event {
        pid,
        time_ms,
        operation,
        category,
        source: EventSource::LibbpfCore,
        bytes: Some(if category.carries_bytes() { bytes } else { 0 }),
        path,
    })
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[repr(C)]
struct BpfObject { _opaque: [u8; 0] }
#[repr(C)]
struct BpfProgram { _opaque: [u8; 0] }
#[repr(C)]
struct BpfMap { _opaque: [u8; 0] }
#[repr(C)]
struct BpfLink { _opaque: [u8; 0] }
#[repr(C)]
struct RingBuffer { _opaque: [u8; 0] }

type RingBufferSampleFn = unsafe extern "C" fn(ctx: *mut c_void, data: *mut c_void, size: usize) -> c_int;

struct LibbpfApi {
    _handle: *mut c_void,
    open_file: unsafe extern "C" fn(*const c_char, *const c_void) -> *mut BpfObject,
    load: unsafe extern "C" fn(*mut BpfObject) -> c_int,
    close: unsafe extern "C" fn(*mut BpfObject),
    next_program: unsafe extern "C" fn(*const BpfObject, *const BpfProgram) -> *mut BpfProgram,
    program_name: unsafe extern "C" fn(*const BpfProgram) -> *const c_char,
    program_attach: unsafe extern "C" fn(*const BpfProgram) -> *mut BpfLink,
    link_destroy: unsafe extern "C" fn(*mut BpfLink) -> c_int,
    find_map_by_name: unsafe extern "C" fn(*const BpfObject, *const c_char) -> *mut BpfMap,
    map_fd: unsafe extern "C" fn(*const BpfMap) -> c_int,
    map_update_elem: unsafe extern "C" fn(c_int, *const c_void, *const c_void, u64) -> c_int,
    map_lookup_elem: unsafe extern "C" fn(c_int, *const c_void, *mut c_void) -> c_int,
    rb_new: unsafe extern "C" fn(c_int, RingBufferSampleFn, *mut c_void, *const c_void) -> *mut RingBuffer,
    rb_consume: unsafe extern "C" fn(*mut RingBuffer) -> c_int,
    rb_free: unsafe extern "C" fn(*mut RingBuffer),
}

impl LibbpfApi {
    fn load_library() -> Result<Self, String> {
        let candidates = ["libbpf.so.1", "libbpf.so"];
        let mut handle = std::ptr::null_mut();
        for name in candidates {
            let c = CString::new(name).unwrap();
            // SAFETY: c is a valid NUL-terminated library name.
            handle = unsafe { libc::dlopen(c.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
            if !handle.is_null() {
                break;
            }
        }
        if handle.is_null() {
            return Err("libbpf.so.1 not found on system".into());
        }
        unsafe fn sym<T>(h: *mut c_void, name: &str) -> Result<T, String> {
            let c = CString::new(name).unwrap();
            let ptr = libc::dlsym(h, c.as_ptr());
            if ptr.is_null() {
                return Err(format!("libbpf missing symbol {name}"));
            }
            Ok(std::mem::transmute_copy(&ptr))
        }
        unsafe {
            Ok(Self {
                _handle: handle,
                open_file: sym(handle, "bpf_object__open_file")?,
                load: sym(handle, "bpf_object__load")?,
                close: sym(handle, "bpf_object__close")?,
                next_program: sym(handle, "bpf_object__next_program")?,
                program_name: sym(handle, "bpf_program__name")?,
                program_attach: sym(handle, "bpf_program__attach")?,
                link_destroy: sym(handle, "bpf_link__destroy")?,
                find_map_by_name: sym(handle, "bpf_object__find_map_by_name")?,
                map_fd: sym(handle, "bpf_map__fd")?,
                map_update_elem: sym(handle, "bpf_map_update_elem")?,
                map_lookup_elem: sym(handle, "bpf_map_lookup_elem")?,
                rb_new: sym(handle, "ring_buffer__new")?,
                rb_consume: sym(handle, "ring_buffer__consume")?,
                rb_free: sym(handle, "ring_buffer__free")?,
            })
        }
    }
}

impl Drop for LibbpfApi {
    fn drop(&mut self) {
        if !self._handle.is_null() {
            // SAFETY: handle came from dlopen.
            unsafe { libc::dlclose(self._handle); }
        }
    }
}

/// First candidate that is a regular file owned by `owner_uid`, in a directory owned by `owner_uid`, with neither
/// writable by group or others. The helper loads the object as root, so a planted or loosened file is refused.
pub fn trusted_bpf_obj(candidates: &[&str], owner_uid: u32) -> Result<PathBuf, String> {
    let mut why = Vec::new();
    for c in candidates {
        let path = Path::new(c);
        match std::fs::metadata(path) {
            Err(e) => why.push(format!("{c}: {e}")),
            Ok(m) if !m.is_file() => why.push(format!("{c}: not a regular file")),
            Ok(m) if m.uid() != owner_uid => why.push(format!("{c}: owned by uid {}, expected {owner_uid}", m.uid())),
            Ok(m) if m.mode() & 0o022 != 0 => why.push(format!("{c}: writable by group or others")),
            Ok(_) => match path.parent().map(std::fs::metadata) {
                Some(Ok(d)) if d.uid() != owner_uid => why.push(format!("{c}: directory owned by uid {}, expected {owner_uid}", d.uid())),
                Some(Ok(d)) if d.mode() & 0o022 != 0 => why.push(format!("{c}: directory is writable by group or others")),
                Some(Ok(_)) => return Ok(path.to_path_buf()),
                _ => why.push(format!("{c}: cannot read its directory")),
            },
        }
    }
    Err(format!("no trusted CO-RE object found ({})", why.join("; ")))
}

/// The object the helper may load as root: `--bpf-obj`, or next to the executable, or the packaged locations.
pub fn resolve_core_bpf_obj(explicit: Option<&str>) -> Result<PathBuf, String> {
    if let Some(p) = explicit {
        return trusted_bpf_obj(&[p], 0);
    }
    let sibling = std::env::current_exe().ok().and_then(|exe| exe.parent().map(|d| d.join("mapio_collector.bpf.o")));
    let mut candidates: Vec<&str> = Vec::new();
    if let Some(s) = sibling.as_ref().and_then(|s| s.to_str()) {
        candidates.push(s);
    }
    candidates.extend(CORE_BPF_OBJ_ALLOWLIST);
    trusted_bpf_obj(&candidates, 0)
}

pub fn core_available(explicit_obj: Option<&str>) -> Result<PathBuf, String> {
    let obj = resolve_core_bpf_obj(explicit_obj)?;
    LibbpfApi::load_library()?;
    Ok(obj)
}

/// One line for the journal when a session ends: kernel-side counters from the `stats` map.
pub fn session_summary(lost: u64, path_events: u64, path_reads_failed: u64, skipped: u64) -> String {
    format!("CO-RE session ended: lost {lost}, path events {path_events}, path reads failed {path_reads_failed}, non-regular files skipped {skipped}")
}

/// One line for the journal: how many of the object's programs attached and which did not (with errno).
pub fn attach_report(attached: usize, failed: &[(String, i32)]) -> String {
    let mut s = format!("CO-RE attached {attached} of {} programs", attached + failed.len());
    if !failed.is_empty() {
        let list: Vec<String> = failed.iter().map(|(n, e)| format!("{n} (errno {e})")).collect();
        s.push_str(&format!("; not attached: {}", list.join(", ")));
    }
    s
}

/// `stats` map slot that holds the measurement mode (see mapio_collector.bpf.c).
pub const STATS_SLOT_MODE: u32 = 5;

/// What the consumer does with a record. Only measurement runs leave `Normal`: root writes stats[5] with bpftool
/// (scripts/linux/collector-arms.py) to find where the collector's cost lies. Nothing a desktop sends can set it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConsumerMode {
    Normal,
    /// Read the record from the ring and drop it.
    Discard,
    /// Decode it and resolve its path, but hand it to nobody.
    ResolveOnly,
}

impl ConsumerMode {
    pub fn from_slot(v: u64) -> Self {
        match v { 3 => Self::Discard, 4 => Self::ResolveOnly, _ => Self::Normal }
    }
    fn code(self) -> u8 { match self { Self::Normal => 0, Self::Discard => 1, Self::ResolveOnly => 2 } }
    fn from_code(c: u8) -> Self { match c { 1 => Self::Discard, 2 => Self::ResolveOnly, _ => Self::Normal } }
    pub fn resolves(self) -> bool { self != Self::Discard }
    pub fn publishes(self) -> bool { self == Self::Normal }
}

struct SampleCtx<'a> {
    hub: &'a Hub,
    proc_root: &'a Path,
    own_pid: u32,
    /// Some desktop wants events; set by the poll loop before each poll.
    active: AtomicBool,
    /// `ConsumerMode::code`, refreshed from stats[5] after each poll.
    mode: AtomicU8,
    /// Wall clock minus CLOCK_MONOTONIC (ns), taken before each consume: the records are dated from it.
    mono_to_real: AtomicI64,
    /// Events read in this consume, handed to the hub together (one lock, one wakeup per desktop, not one per event).
    batch: RefCell<Vec<Event>>,
    cache: RefCell<PathCache>,
}

/// Hand the hub a batch this big even in the middle of a consume, so a consume that never runs dry cannot grow it without bound.
const BATCH_FLUSH: usize = 4096;

impl SampleCtx<'_> {
    fn flush(&self) {
        let events = std::mem::take(&mut *self.batch.borrow_mut());
        self.hub.publish_batch(events);
    }
}

/// What one ring-buffer record turned into.
pub enum Sampled {
    /// Not reported: the collector's own call, or a record that fails validation. Costs no /proc lookup.
    Skip,
    /// A descriptor event whose path could not be resolved (closed, not a regular file, pseudo file). It is kept with no path,
    /// so the engine files it under "Unresolved\<program>" and the totals include it; it is never dropped.
    Unresolved(Event),
    Event(Event),
}

/// Turn one record into an event. The cheap rejections (short record, bad category, zero bytes, the collector's own pid)
/// come first, so a record that will not be reported never costs the /proc lookup that resolving its descriptor needs.
pub fn process_sample(raw: &[u8], time_ms: u64, own_pid: u32, resolve_fd: &dyn Fn(u32, i32) -> Option<String>) -> Sampled {
    let resolve = |pid: u32, fd: i32| if pid == own_pid { None } else { resolve_fd(pid, fd) };
    let Some(ev) = decode_ringbuf_sample(raw, time_ms, resolve) else { return Sampled::Skip };
    if ev.pid == own_pid { return Sampled::Skip; }
    let needs_path = !matches!(ev.category, EventCategory::AsyncRead | EventCategory::AsyncWrite | EventCategory::MmapRead | EventCategory::MmapWrite);
    if needs_path && ev.path.is_none() { Sampled::Unresolved(ev) } else { Sampled::Event(ev) }
}

unsafe extern "C" fn on_ringbuf_sample(ctx: *mut c_void, data: *mut c_void, size: usize) -> c_int {
    if ctx.is_null() || data.is_null() || size < std::mem::size_of::<BpfEventRecord>() {
        return 0;
    }
    let sc = &*(ctx as *const SampleCtx<'_>);
    // `active` is refreshed before every poll: asking the hub (a lock) once per record would cost more than the record.
    if !sc.active.load(Relaxed) {
        return 0;
    }
    let mode = ConsumerMode::from_code(sc.mode.load(Relaxed));
    if !mode.resolves() { return 0; }
    let raw = std::slice::from_raw_parts(data as *const u8, size);
    let time_ms = record_time_ms(raw, sc.mono_to_real.load(Relaxed), now_ms());
    let (dev, ino) = record_identity(raw);
    if let Some((category, _)) = raw.get(std::mem::offset_of!(BpfEventRecord, category)).and_then(|&c| decode_category(c)) {
        sc.cache.borrow_mut().observe(category);
    }
    let now = Instant::now();
    match process_sample(raw, time_ms, sc.own_pid, &|pid, fd| sc.cache.borrow_mut().lookup(pid, fd, dev, ino, now, || resolve_path(sc.proc_root, pid, fd))) {
        Sampled::Skip => {}
        // Delivered with no path: not a filtered event (the GUI side counts it as unresolved in linux_capture).
        Sampled::Unresolved(ev) => {
            if mode.publishes() {
                let full = { let mut b = sc.batch.borrow_mut(); b.push(ev); b.len() >= BATCH_FLUSH };
                if full { sc.flush(); }
            }
        }
        Sampled::Event(ev) => if mode.publishes() {
            let full = { let mut b = sc.batch.borrow_mut(); b.push(ev); b.len() >= BATCH_FLUSH };
            if full { sc.flush(); }
        },
    }
    0
}

fn run_core_session(
    api: &LibbpfApi,
    obj_path: &Path,
    hub: &Hub,
    proc_root: &Path,
    own_pid: u32,
    stop: &AtomicBool,
) -> Result<(), String> {
    let c_path = CString::new(obj_path.to_str().ok_or("invalid bpf object path")?)
        .map_err(|_| "bpf object path contains NUL")?;
    // SAFETY: c_path is a valid NUL-terminated path.
    let obj = unsafe { (api.open_file)(c_path.as_ptr(), std::ptr::null()) };
    if obj.is_null() {
        return Err(format!("bpf_object__open_file failed for {}", obj_path.display()));
    }
    let rc = unsafe { (api.load)(obj) };
    if rc != 0 {
        unsafe { (api.close)(obj); }
        return Err(format!("bpf_object__load failed with rc={rc}"));
    }

    let stats_name = CString::new("stats").unwrap();
    let events_name = CString::new("events").unwrap();
    let stats_map = unsafe { (api.find_map_by_name)(obj, stats_name.as_ptr()) };
    let events_map = unsafe { (api.find_map_by_name)(obj, events_name.as_ptr()) };
    if events_map.is_null() {
        unsafe { (api.close)(obj); }
        return Err("CO-RE object missing 'events' ringbuf map".into());
    }
    let events_fd = unsafe { (api.map_fd)(events_map) };
    let stats_fd = if stats_map.is_null() { -1 } else { unsafe { (api.map_fd)(stats_map) } };
    if stats_fd >= 0 {
        let key: u32 = 0;
        let val: u64 = own_pid as u64;
        let _ = unsafe {
            (api.map_update_elem)(
                stats_fd,
                (&key as *const u32).cast(),
                (&val as *const u64).cast(),
                0,
            )
        };
    }

    let mut links: Vec<*mut BpfLink> = Vec::new();
    let mut failed: Vec<(String, i32)> = Vec::new();
    let mut prog = unsafe { (api.next_program)(obj, std::ptr::null()) };
    while !prog.is_null() {
        let link = unsafe { (api.program_attach)(prog) };
        if !link.is_null() {
            links.push(link);
        } else {
            let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            // SAFETY: libbpf returns a NUL-terminated name owned by the program, valid while the object is open.
            let name = unsafe { std::ffi::CStr::from_ptr((api.program_name)(prog)) }.to_string_lossy().into_owned();
            failed.push((name, errno));
        }
        prog = unsafe { (api.next_program)(obj, prog) };
    }
    eprintln!("{}", attach_report(links.len(), &failed));
    if links.is_empty() {
        unsafe { (api.close)(obj); }
        return Err("failed to attach any CO-RE eBPF tracepoints".into());
    }

    let ctx = SampleCtx { hub, proc_root, own_pid, active: AtomicBool::new(true), mode: AtomicU8::new(0), mono_to_real: AtomicI64::new(0),
                          batch: RefCell::new(Vec::new()), cache: RefCell::new(PathCache::new(CACHE_TTL, CACHE_CAP)) };
    let rb = unsafe {
        (api.rb_new)(
            events_fd,
            on_ringbuf_sample,
            (&ctx as *const SampleCtx<'_>).cast_mut().cast(),
            std::ptr::null(),
        )
    };
    if rb.is_null() {
        for l in links { unsafe { (api.link_destroy)(l); } }
        unsafe { (api.close)(obj); }
        return Err("ring_buffer__new failed".into());
    }

    hub.set_attached();
    let mut last_lost: u64 = 0;
    let mut wait = CONSUME_PERIOD;
    while !stop.load(Relaxed) {
        let wanted = hub.wanted();
        ctx.active.store(wanted, Relaxed);
        if !wanted { break; }
        if !wait.is_zero() { std::thread::sleep(wait); }
        if stats_fd >= 0 {
            let mut m: u64 = 0;
            let mkey: u32 = STATS_SLOT_MODE;
            // SAFETY: stats_fd is a live array map with u32 keys and u64 values; both pointers outlive the call.
            if unsafe { (api.map_lookup_elem)(stats_fd, (&mkey as *const u32).cast(), (&mut m as *mut u64).cast()) } == 0 {
                ctx.mode.store(ConsumerMode::from_slot(m).code(), Relaxed);
            }
        }
        ctx.mono_to_real.store(mono_to_real_ns(), Relaxed);
        // SAFETY: rb is live until rb_free below; the callback only touches ctx, which outlives it, from this thread.
        let consumed = unsafe { (api.rb_consume)(rb) };
        ctx.flush();
        wait = next_wait(consumed);
        if stats_fd >= 0 {
            let key: u32 = 1;
            let mut lost: u64 = 0;
            if unsafe { (api.map_lookup_elem)(stats_fd, (&key as *const u32).cast(), (&mut lost as *mut u64).cast()) } == 0
                && lost > last_lost
            {
                hub.stats.lost_events.fetch_add(lost - last_lost, Relaxed);
                last_lost = lost;
                ctx.cache.borrow_mut().clear(); // a lost record may have been a rename
            }
        }
    }
    // records that arrived since the last period are still the session's: deliver them if anyone still wants them
    if hub.wanted() { ctx.mono_to_real.store(mono_to_real_ns(), Relaxed); unsafe { (api.rb_consume)(rb); } ctx.flush(); }

    if stats_fd >= 0 {
        let read_stat = |key: u32| -> u64 {
            let mut v: u64 = 0;
            // SAFETY: stats_fd is a live array map with u32 keys and u64 values; both pointers outlive the call.
            let rc = unsafe { (api.map_lookup_elem)(stats_fd, (&key as *const u32).cast(), (&mut v as *mut u64).cast()) };
            if rc == 0 { v } else { 0 }
        };
        eprintln!("{}", session_summary(read_stat(1), read_stat(2), read_stat(3), read_stat(4)));
    }
    unsafe {
        (api.rb_free)(rb);
        for l in links {
            (api.link_destroy)(l);
        }
        (api.close)(obj);
    }
    hub.set_stopped();
    Ok(())
}

/// Lifecycle loop for the CO-RE eBPF collector: attaches only while a desktop wants tracing,
/// detaches immediately on pause/quiet mode, and backs off cleanly on error.
pub fn trace_core_forever(
    obj_path: &Path,
    hub: &Hub,
    proc_root: &Path,
    own_pid: u32,
    stop: &AtomicBool,
) {
    let api = match LibbpfApi::load_library() {
        Ok(api) => api,
        Err(e) => {
            eprintln!("CO-RE libbpf unavailable: {e}");
            hub.set_attach_failed(&e);
            return;
        }
    };
    let mut backoff = Duration::from_secs(1);
    while !stop.load(Relaxed) {
        if !hub.begin_session() {
            std::thread::sleep(Duration::from_millis(100));
            continue;
        }
        match run_core_session(&api, obj_path, hub, proc_root, own_pid, stop) {
            Ok(()) => {
                backoff = Duration::from_secs(1);
            }
            Err(e) => {
                eprintln!("CO-RE eBPF session failed: {e}");
                hub.set_attach_failed(&e);
                std::thread::sleep(backoff);
                backoff = (backoff * 2).min(Duration::from_secs(30));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture_types::{CoverageState, ProducerCoverage};

    fn make_raw(pid: u32, fd: i32, bytes: u32, category: u8, name: &str) -> Vec<u8> {
        let mut buf = vec![0u8; std::mem::size_of::<BpfEventRecord>()];
        buf[0..4].copy_from_slice(&pid.to_ne_bytes());
        buf[4..8].copy_from_slice(&fd.to_ne_bytes());
        buf[8..12].copy_from_slice(&bytes.to_ne_bytes());
        buf[12] = category;
        let nb = name.as_bytes();
        let len = nb.len().min(BPF_NAME_LEN - 1);
        buf[16..16 + len].copy_from_slice(&nb[..len]);
        buf
    }

    /// struct mapio_bpf_event in src-tauri/ebpf/mapio_collector.bpf.c (its _Static_asserts say the same numbers).
    #[test]
    fn bpf_event_record_layout_matches_the_c_struct() {
        use std::mem::{offset_of, size_of};
        assert_eq!(size_of::<BpfEventRecord>(), 168);
        assert_eq!(offset_of!(BpfEventRecord, pid), 0);
        assert_eq!(offset_of!(BpfEventRecord, fd), 4);
        assert_eq!(offset_of!(BpfEventRecord, bytes), 8);
        assert_eq!(offset_of!(BpfEventRecord, category), 12);
        assert_eq!(offset_of!(BpfEventRecord, name), 16);
        assert_eq!(offset_of!(BpfEventRecord, ts_ns), 144);
        assert_eq!(offset_of!(BpfEventRecord, ino), 152);
        assert_eq!(offset_of!(BpfEventRecord, dev), 160);
    }

    fn with_identity(mut raw: Vec<u8>, dev: u32, ino: u64) -> Vec<u8> {
        raw[152..160].copy_from_slice(&ino.to_ne_bytes());
        raw[160..164].copy_from_slice(&dev.to_ne_bytes());
        raw
    }

    #[test]
    fn a_records_file_identity_is_read_at_its_offsets() {
        let raw = with_identity(make_raw(41, 3, 512, 1, ""), 0x0103_0004, 987_654_321);
        assert_eq!(record_identity(&raw), (0x0103_0004, 987_654_321));
        assert_eq!(record_identity(&make_raw(41, 3, 512, 1, "")), (0, 0), "a record the probe could not walk to an inode");
        assert_eq!(record_identity(&raw[..100]), (0, 0));
    }

    fn with_ts(mut raw: Vec<u8>, ts_ns: u64) -> Vec<u8> {
        raw[144..152].copy_from_slice(&ts_ns.to_ne_bytes());
        raw
    }

    /// The kernel stamps a record when the call happened (bpf_ktime_get_ns, CLOCK_MONOTONIC); the consumer reads it up to a
    /// poll later, so the event's time is the stamp moved onto the wall clock, not the moment of decoding.
    #[test]
    fn a_record_is_dated_by_its_kernel_stamp_not_by_when_it_was_read() {
        let offset = 1_700_000_000_000_000_000i64 - 5_000_000_000i64; // wall clock minus monotonic clock
        let raw = with_ts(make_raw(41, 3, 512, 1, ""), 7_250_000_000);
        assert_eq!(record_time_ms(&raw, offset, 123), 1_700_000_002_250);
        // a record without a stamp (an older object) or a short one takes the time it is read
        assert_eq!(record_time_ms(&with_ts(make_raw(41, 3, 512, 1, ""), 0), offset, 123), 123);
        assert_eq!(record_time_ms(&raw[..100], offset, 123), 123);
        // a clock offset that would put the record before 1970 is not trusted
        assert_eq!(record_time_ms(&raw, -10_000_000_000_000, 123), 123);
    }

    /// Records are read every 10 ms; a backlog is read again at once so a burst never waits for the next period.
    #[test]
    fn the_consumer_sleeps_a_period_unless_a_backlog_is_waiting() {
        assert_eq!(next_wait(0), CONSUME_PERIOD);
        assert_eq!(next_wait(BACKLOG_RECORDS - 1), CONSUME_PERIOD);
        assert_eq!(next_wait(BACKLOG_RECORDS), Duration::ZERO);
        assert_eq!(next_wait(-1), CONSUME_PERIOD, "a failed consume is not a backlog");
        assert_eq!(CONSUME_PERIOD, Duration::from_millis(10));
    }

    /// stats[5] is written only by root through bpftool (scripts/linux/collector-arms.py); anything unknown means "normal".
    #[test]
    fn consumer_mode_reads_only_the_two_userspace_values() {
        assert_eq!(ConsumerMode::from_slot(0), ConsumerMode::Normal);
        assert_eq!(ConsumerMode::from_slot(1), ConsumerMode::Normal); // BPF-side modes: the consumer is unchanged
        assert_eq!(ConsumerMode::from_slot(2), ConsumerMode::Normal);
        assert_eq!(ConsumerMode::from_slot(3), ConsumerMode::Discard);
        assert_eq!(ConsumerMode::from_slot(4), ConsumerMode::ResolveOnly);
        assert_eq!(ConsumerMode::from_slot(5), ConsumerMode::Normal);
        assert_eq!(ConsumerMode::from_slot(u64::MAX), ConsumerMode::Normal);
    }

    #[test]
    fn consumer_modes_say_what_a_record_costs() {
        assert!(ConsumerMode::Normal.resolves() && ConsumerMode::Normal.publishes());
        assert!(ConsumerMode::ResolveOnly.resolves() && !ConsumerMode::ResolveOnly.publishes());
        assert!(!ConsumerMode::Discard.resolves() && !ConsumerMode::Discard.publishes());
    }

    fn tick() -> Instant { Instant::now() }

    #[test]
    fn a_descriptor_is_resolved_once_while_it_names_the_same_file() {
        use std::cell::Cell;
        let mut cache = PathCache::new(Duration::from_secs(1), 16);
        let calls = Cell::new(0);
        let resolve = || { calls.set(calls.get() + 1); Some("/data/a.bin".to_string()) };
        let t = tick();
        for _ in 0..5 { assert_eq!(cache.lookup(41, 3, 7, 100, t, resolve).as_deref(), Some("/data/a.bin")); }
        assert_eq!(calls.get(), 1);
        // another process with the same descriptor number is another entry
        assert_eq!(cache.lookup(42, 3, 7, 100, t, resolve).as_deref(), Some("/data/a.bin"));
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn a_descriptor_number_that_now_names_another_file_is_resolved_again() {
        let mut cache = PathCache::new(Duration::from_secs(1), 16);
        let t = tick();
        assert_eq!(cache.lookup(41, 3, 7, 100, t, || Some("/data/a.bin".into())).as_deref(), Some("/data/a.bin"));
        assert_eq!(cache.lookup(41, 3, 7, 101, t, || Some("/data/b.bin".into())).as_deref(), Some("/data/b.bin"), "another inode");
        assert_eq!(cache.lookup(41, 3, 8, 101, t, || Some("/mnt/b.bin".into())).as_deref(), Some("/mnt/b.bin"), "same inode number on another device");
    }

    #[test]
    fn a_record_without_an_inode_is_never_cached_and_a_failure_is_not_remembered() {
        use std::cell::Cell;
        let mut cache = PathCache::new(Duration::from_secs(1), 16);
        let calls = Cell::new(0);
        let t = tick();
        for _ in 0..3 { cache.lookup(41, 3, 0, 0, t, || { calls.set(calls.get() + 1); Some("/data/a.bin".into()) }); }
        assert_eq!(calls.get(), 3, "no inode, nothing to check an entry against");
        assert_eq!(cache.len(), 0);
        // the file was closed when it was looked up: the next read of a reopened file must get its own chance
        assert_eq!(cache.lookup(41, 4, 7, 100, t, || None), None);
        assert_eq!(cache.lookup(41, 4, 7, 100, t, || Some("/data/a.bin".into())).as_deref(), Some("/data/a.bin"));
    }

    #[test]
    fn an_entry_is_trusted_for_the_ttl_and_no_longer() {
        use std::cell::Cell;
        let mut cache = PathCache::new(Duration::from_secs(1), 16);
        let calls = Cell::new(0);
        let resolve = || { calls.set(calls.get() + 1); Some("/data/a.bin".to_string()) };
        let t = tick();
        cache.lookup(41, 3, 7, 100, t, resolve);
        cache.lookup(41, 3, 7, 100, t + Duration::from_millis(999), resolve);
        assert_eq!(calls.get(), 1);
        cache.lookup(41, 3, 7, 100, t + Duration::from_millis(1000), resolve);
        assert_eq!(calls.get(), 2, "a rename the collector never sees (io_uring) is corrected within the ttl");
    }

    #[test]
    fn rename_and_delete_events_empty_the_cache_and_reads_do_not() {
        let mut cache = PathCache::new(Duration::from_secs(1), 16);
        let t = tick();
        cache.lookup(41, 3, 7, 100, t, || Some("/data/a.bin".into()));
        for keep in [EventCategory::ScalarRead, EventCategory::ScalarWrite, EventCategory::Create, EventCategory::MmapRead, EventCategory::AsyncRead] {
            cache.observe(keep);
            assert_eq!(cache.len(), 1, "{keep:?}");
        }
        cache.observe(EventCategory::Rename);
        assert_eq!(cache.len(), 0);
        cache.lookup(41, 3, 7, 100, t, || Some("/data/a.bin".into()));
        cache.observe(EventCategory::Delete);
        assert_eq!(cache.len(), 0);
    }

    #[test]
    fn the_cache_stays_bounded() {
        let mut cache = PathCache::new(Duration::from_secs(1), 8);
        let t = tick();
        for fd in 0..100 { cache.lookup(41, fd, 7, 100 + fd as u64, t, || Some(format!("/data/{fd}"))); assert!(cache.len() <= 8); }
        assert!(cache.len() >= 1);
    }

    /// A descriptor kept open across a rename of its file, or of the directory it lives in, keeps its inode, so the inode
    /// check alone would go on naming the old path; the rename event is what empties the cache.
    #[test]
    fn after_a_rename_the_same_open_descriptor_is_named_by_its_new_path() {
        use std::os::fd::AsRawFd;
        let dir = crate::bench::test_root().join(format!("mapio-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("d1")).unwrap();
        let a = dir.join("d1").join("a.bin");
        std::fs::write(&a, b"x").unwrap();
        let f = std::fs::File::open(&a).unwrap();
        let meta = f.metadata().unwrap();
        let (pid, fd) = (std::process::id(), f.as_raw_fd());
        let resolve = || crate::linux_collector::resolve_path(Path::new("/proc"), pid, fd);
        let mut cache = PathCache::new(Duration::from_secs(60), 16);
        let t = tick();
        let named = |cache: &mut PathCache| cache.lookup(pid, fd, 1, meta.ino(), t, resolve);
        assert_eq!(named(&mut cache).as_deref(), a.to_str());
        // renamed behind the cache's back: still the old name (this is the staleness the rename event exists to end)
        let b = dir.join("d1").join("b.bin");
        std::fs::rename(&a, &b).unwrap();
        assert_eq!(named(&mut cache).as_deref(), a.to_str());
        cache.observe(EventCategory::Rename);
        assert_eq!(named(&mut cache).as_deref(), b.to_str());
        // the directory renamed: every open path under it changes while only the directory is named by the event
        std::fs::rename(dir.join("d1"), dir.join("d2")).unwrap();
        assert_eq!(named(&mut cache).as_deref(), b.to_str());
        cache.observe(EventCategory::Rename);
        assert_eq!(named(&mut cache).as_deref(), dir.join("d2").join("b.bin").to_str());
        // deleted: the name is gone, and so is the event
        std::fs::remove_file(dir.join("d2").join("b.bin")).unwrap();
        cache.observe(EventCategory::Delete);
        assert_eq!(named(&mut cache), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn decodes_all_eleven_core_event_categories() {
        for code in 1u8..=11u8 {
            let bytes = if code <= 8 { 4096 } else { 0 };
            let raw = make_raw(4242, 3, bytes, code, "/mnt/e18/file.bin");
            let ev = decode_ringbuf_sample(&raw, 1700000000, |_, _| Some("/mnt/e18/file.bin".into()))
                .expect("valid CO-RE sample");
            assert_eq!(ev.pid, 4242);
            assert_eq!(ev.source, EventSource::LibbpfCore);
            assert_eq!(ev.path.as_deref(), Some("/mnt/e18/file.bin"));
            assert_eq!(ev.bytes, Some(bytes));
        }
    }

    #[test]
    fn a_sample_that_will_not_be_reported_never_costs_a_proc_lookup() {
        use std::cell::Cell;
        let lookups = Cell::new(0);
        let resolver = |_: u32, _: i32| { lookups.set(lookups.get() + 1); Some("/mnt/e18/file.bin".to_string()) };
        // the collector's own call, and a zero-byte read: skipped before any lookup
        assert!(matches!(process_sample(&make_raw(77, 3, 512, 1, ""), 5, 77, &resolver), Sampled::Skip));
        assert!(matches!(process_sample(&make_raw(41, 3, 0, 1, ""), 5, 77, &resolver), Sampled::Skip));
        assert!(matches!(process_sample(&make_raw(41, 3, 512, 99, ""), 5, 77, &resolver), Sampled::Skip));
        assert_eq!(lookups.get(), 0);
        // io_uring completions and page-cache inserts carry no descriptor: nothing to look up
        for cat in [5u8, 6, 7] {
            let Sampled::Event(e) = process_sample(&make_raw(41, -1, 4096, cat, ""), 5, 77, &resolver) else { panic!("an event expected") };
            assert_eq!(e.path, None);
        }
        assert_eq!(lookups.get(), 0);
        // a descriptor event is looked up exactly once
        let Sampled::Event(e) = process_sample(&make_raw(41, 3, 512, 1, ""), 5, 77, &resolver) else { panic!("an event expected") };
        assert_eq!((e.pid, e.path.as_deref()), (41, Some("/mnt/e18/file.bin")));
        assert_eq!(lookups.get(), 1);
        // a descriptor that does not resolve is kept with no path (the engine names it unresolved) and counted as unresolved
        let Sampled::Unresolved(u) = process_sample(&make_raw(41, 3, 512, 2, ""), 5, 77, &|_, _| None) else { panic!("unresolved expected") };
        assert_eq!((u.pid, u.path.as_deref()), (41, None));
        // a path-only event (create, delete, rename) needs no lookup either
        let Sampled::Event(e) = process_sample(&make_raw(41, -1, 0, 9, "/mnt/e18/new.bin"), 5, 77, &resolver) else { panic!("an event expected") };
        assert_eq!(e.path.as_deref(), Some("/mnt/e18/new.bin"));
        assert_eq!(lookups.get(), 1);
    }

    #[test]
    fn bpf_object_is_loaded_only_when_owned_by_the_expected_uid_and_not_writable_by_others() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("mapio-bpf-trust-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap(); // not the umask's choice
        let obj = dir.join("mapio_collector.bpf.o");
        std::fs::write(&obj, b"ELF").unwrap();
        let me = std::fs::metadata(&obj).unwrap().uid();
        let cands = [obj.to_str().unwrap()];
        std::fs::set_permissions(&obj, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(trusted_bpf_obj(&cands, me).unwrap(), obj);
        assert!(trusted_bpf_obj(&cands, me + 1).unwrap_err().contains("owned by uid"));
        std::fs::set_permissions(&obj, std::fs::Permissions::from_mode(0o664)).unwrap();
        assert!(trusted_bpf_obj(&cands, me).unwrap_err().contains("writable by group or others"));
        std::fs::set_permissions(&obj, std::fs::Permissions::from_mode(0o646)).unwrap();
        assert!(trusted_bpf_obj(&cands, me).is_err());
        assert!(trusted_bpf_obj(&[dir.to_str().unwrap()], me).unwrap_err().contains("not a regular file"));
        // A file in a directory that others can write to can be swapped after the check.
        std::fs::set_permissions(&obj, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(trusted_bpf_obj(&cands, me).unwrap_err().contains("directory is writable by group or others"));
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(trusted_bpf_obj(&[], me).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bpf_allowlist_has_no_world_writable_directory() {
        assert!(CORE_BPF_OBJ_ALLOWLIST.iter().all(|p| !p.starts_with("/tmp/") && !p.starts_with("/var/tmp/")));
        assert!(CORE_BPF_OBJ_ALLOWLIST.contains(&"/usr/lib/mapio/mapio_collector.bpf.o"));
    }

    #[test]
    fn attach_report_names_every_program_that_did_not_attach() {
        assert_eq!(attach_report(3, &[]), "CO-RE attached 3 of 3 programs");
        let r = attach_report(2, &[("tp_enter_openat".to_string(), 2), ("tp_enter_unlink".to_string(), 13)]);
        assert_eq!(r, "CO-RE attached 2 of 4 programs; not attached: tp_enter_openat (errno 2), tp_enter_unlink (errno 13)");
    }

    #[test]
    fn session_summary_reports_kernel_side_counters() {
        assert_eq!(
            session_summary(0, 12, 0, 7),
            "CO-RE session ended: lost 0, path events 12, path reads failed 0, non-regular files skipped 7"
        );
        assert_eq!(
            session_summary(3, 0, 40, 0),
            "CO-RE session ended: lost 3, path events 0, path reads failed 40, non-regular files skipped 0"
        );
    }

    #[test]
    fn rejects_truncated_or_unknown_category_records() {
        assert!(decode_ringbuf_sample(&[1, 2, 3], 1, |_, _| None).is_none());
        let bad = make_raw(100, 3, 4096, 99, "");
        assert!(decode_ringbuf_sample(&bad, 1, |_, _| None).is_none());
        let zero_bytes = make_raw(100, 3, 0, 3, "");
        assert!(decode_ringbuf_sample(&zero_bytes, 1, |_, _| None).is_none());
    }

    #[test]
    fn core_coverage_reports_vectored_async_mmap_and_fs_metadata() {
        let cov = ProducerCoverage::libbpf_core();
        assert_eq!(cov.source, EventSource::LibbpfCore);
        for cat in [
            EventCategory::ScalarRead,
            EventCategory::ScalarWrite,
            EventCategory::VectoredRead,
            EventCategory::VectoredWrite,
            EventCategory::AsyncRead,
            EventCategory::AsyncWrite,
            EventCategory::MmapRead,
            EventCategory::Create,
            EventCategory::Delete,
            EventCategory::Rename,
        ] {
            assert_eq!(cov.state(cat), CoverageState::Supported, "{cat:?}");
        }
        // The object never emits a write fault (CAT_MMAP_WRITE), so it must not claim to.
        assert_eq!(cov.state(EventCategory::MmapWrite), CoverageState::Unsupported);
    }
}
