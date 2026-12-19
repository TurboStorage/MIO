//! Real-time ETW capture: Microsoft-Windows-Kernel-File and Kernel-Process.

use crossbeam_channel::Sender;
use ferrisetw::parser::{Parser, Pointer};
use ferrisetw::provider::{EventFilter, Provider};
use ferrisetw::trace::{stop_trace_by_name, TraceProperties, UserTrace};
use ferrisetw::{EventRecord, SchemaLocator};
use parking_lot::{Mutex, RwLock};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::handles::Scanner;
use crate::name_map::NameMap;
use crate::model::Op;
use crate::winapi::{self, DevMap};
pub use crate::capture_types::{Counters, ProcInfo, ProcMap, RawEv};

pub const SESSION_NAME: &str = "MapIO-Live";
const KERNEL_FILE: &str = "EDD08927-9CC4-4E65-B970-C2560FB5C289";
const KERNEL_PROCESS: &str = "22FB2CD6-0E7B-422B-A0C7-2FAD1FD0E716";

struct Shared {
    by_object: Mutex<NameMap>,
    by_key: Mutex<NameMap>,
    /// Name-map reads and writes that failed (the sidecar could not be written or read). Counted, never dropped silently.
    name_errors: AtomicU64,
    dev: RwLock<DevMap>,
    dev_refreshed: Mutex<Instant>,
    tx: Sender<RawEv>,
    counters: Arc<Counters>,
    own_pid: u32,
    procs: ProcMap,
    /// Reads / writes on files whose name isn't known yet, held while the open handles are checked.
    pending: Mutex<Vec<(RawEv, u64, u64, Instant)>>,
    misses: Mutex<HashSet<u64>>,
    stop: AtomicBool,
    /// NameCreate events seen (FileKey -> name), to measure what a capture-state request returns.
    names_seen: AtomicU64,
}

impl Shared {
    fn convert(&self, nt: &str) -> Option<Arc<str>> {
        // One read guard per step: parking_lot's RwLock is fair, so taking a second read on the same thread while a
        // writer waits (the refresh below, from another thread) deadlocks capture.
        {
            let d = self.dev.read();
            if !d.is_unmapped_volume(nt) {
                return d.convert(nt).map(Arc::from);
            }
        }
        // A new volume may have been mounted: refresh the map at most every 5 s.
        {
            let mut last = self.dev_refreshed.lock();
            if last.elapsed() > Duration::from_secs(5) {
                *last = Instant::now();
                let fresh = DevMap::load();
                *self.dev.write() = fresh;
            }
        }
        let d = self.dev.read();
        d.convert(nt).map(Arc::from)
    }

    fn send(&self, ev: RawEv) {
        if self.tx.try_send(ev).is_err() {
            self.counters.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn lookup(&self, fo: u64, fk: u64) -> Option<Arc<str>> {
        if let Some(p) = name_get(&self.by_object, &self.name_errors, fo) {
            if fk != 0 && name_get(&self.by_key, &self.name_errors, fk).is_none() {
                name_put(&self.by_key, &self.name_errors, fk, p.clone());
            }
            return Some(p);
        }
        if fk != 0 {
            return name_get(&self.by_key, &self.name_errors, fk);
        }
        None
    }
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn record_ms(rec: &EventRecord) -> u64 {
    // Real-time consumers get FILETIME (100 ns since 1601).
    let raw = rec.raw_timestamp();
    let ms = (raw / 10_000) as i128 - 11_644_473_600_000;
    let now = now_ms() as i128;
    if ms > now - 600_000 && ms < now + 60_000 {
        ms as u64
    } else {
        now as u64
    }
}

fn ptr(p: &Parser, name: &str) -> u64 {
    p.try_parse::<Pointer>(name).map(|v| *v as u64).unwrap_or(0)
}

pub struct Capture {
    trace: Option<UserTrace>,
    shared: Arc<Shared>,
    disk: Option<crate::disk::DiskSession>,
}

impl Capture {
    /// Disk-level stats (None if the kernel disk session couldn't start).
    pub fn disks(&self) -> Option<Arc<crate::disk::DiskAgg>> {
        self.disk.as_ref().map(|d| d.agg())
    }

    pub fn stop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        if let Some(mut d) = self.disk.take() {
            d.stop();
        }
        if let Some(t) = self.trace.take() {
            let _ = t.stop();
        }
        let _ = stop_trace_by_name(SESSION_NAME);
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Entries a file-name map holds in memory before it spills to its sidecar.
const NAME_MEM_LIMIT: usize = 1 << 20;

fn open_names(sidecar: &std::path::Path) -> Result<NameMap, String> {
    NameMap::open(sidecar, NAME_MEM_LIMIT).map_err(|e| format!("Could not open the file-name map {}: {e}", sidecar.display()))
}

fn name_get(map: &Mutex<NameMap>, errors: &AtomicU64, key: u64) -> Option<Arc<str>> {
    match map.lock().get(key) {
        Ok(p) => p,
        Err(_) => {
            errors.fetch_add(1, Ordering::Relaxed);
            None
        }
    }
}

fn name_put(map: &Mutex<NameMap>, errors: &AtomicU64, key: u64, path: Arc<str>) {
    if map.lock().insert(key, path).is_err() {
        errors.fetch_add(1, Ordering::Relaxed);
    }
}

/// Records `path` only when the key has no name yet (the first name seen wins, as the old map did).
fn name_put_if_absent(map: &Mutex<NameMap>, errors: &AtomicU64, key: u64, path: Arc<str>) {
    let mut m = map.lock();
    match m.get(key) {
        Ok(Some(_)) => {}
        Ok(None) => {
            if m.insert(key, path).is_err() {
                errors.fetch_add(1, Ordering::Relaxed);
            }
        }
        Err(_) => {
            errors.fetch_add(1, Ordering::Relaxed);
        }
    }
}

fn name_forget(map: &Mutex<NameMap>, errors: &AtomicU64, key: u64) {
    if map.lock().remove(key).is_err() {
        errors.fetch_add(1, Ordering::Relaxed);
    }
}

pub fn start(tx: Sender<RawEv>, counters: Arc<Counters>, procs: ProcMap) -> Result<Capture, String> {
    // Reclaim a session left behind by a crash.
    let _ = stop_trace_by_name(SESSION_NAME);

    // The file-name maps spill to SQLite sidecars in MapIO's data folder and are never cleared.
    let side_dir = crate::bench::profile_guard::data_dir().join("capture-names");
    std::fs::create_dir_all(&side_dir).map_err(|e| format!("Could not create {}: {e}", side_dir.display()))?;
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let shared = Arc::new(Shared {
        by_object: Mutex::new(open_names(&side_dir.join(format!("object-{stamp}.sqlite")))?),
        by_key: Mutex::new(open_names(&side_dir.join(format!("key-{stamp}.sqlite")))?),
        name_errors: AtomicU64::new(0),
        dev: RwLock::new(DevMap::load()),
        dev_refreshed: Mutex::new(Instant::now()),
        tx,
        counters,
        own_pid: std::process::id(),
        procs: procs.clone(),
        pending: Mutex::new(Vec::new()),
        misses: Mutex::new(HashSet::new()),
        stop: AtomicBool::new(false),
        names_seen: AtomicU64::new(0),
    });

    let s = shared.clone();
    let file_cb = move |rec: &EventRecord, loc: &SchemaLocator| {
        s.counters.events.fetch_add(1, Ordering::Relaxed);
        let id = rec.event_id();
        let pid = rec.process_id();
        // MapIO's own benchmark moves hundreds of thousands of requests a second; counting them would slow the test.
        if pid == std::process::id() && id != 10 && id != 11 {
            return;
        }
        let Ok(schema) = loc.event_schema(rec) else { return };
        let p = Parser::create(rec, &schema);
        match id {
            // NameCreate / NameDelete: FileKey <-> name
            10 => {
                s.names_seen.fetch_add(1, Ordering::Relaxed);
                let fk = ptr(&p, "FileKey");
                if let Ok(name) = p.try_parse::<String>("FileName") {
                    if let Some(path) = s.convert(&name) {
                        name_put(&s.by_key, &s.name_errors, fk, path);
                    }
                }
            }
            11 => {
                let fk = ptr(&p, "FileKey");
                name_forget(&s.by_key, &s.name_errors, fk);
            }
            // Create / CreateNewFile: FileObject -> name
            12 | 30 => {
                let fo = ptr(&p, "FileObject");
                if let Ok(name) = p.try_parse::<String>("FileName") {
                    if let Some(path) = s.convert(&name) {
                        name_put(&s.by_object, &s.name_errors, fo, path.clone());
                        if id == 30 && pid != s.own_pid {
                            s.send(RawEv { ts: record_ms(rec), pid, op: Op::Create, bytes: Some(0), path: Some(path), metadata: None });
                        }
                    }
                }
            }
            // Close
            14 => {
                let fo = ptr(&p, "FileObject");
                name_forget(&s.by_object, &s.name_errors, fo);
            }
            15 | 16 => {
                if pid == s.own_pid {
                    return;
                }
                let fo = ptr(&p, "FileObject");
                let fk = ptr(&p, "FileKey");
                let bytes = p.try_parse::<u32>("IOSize").unwrap_or(0);
                let path = s.lookup(fo, fk);
                let op = if id == 15 { Op::Read } else { Op::Write };
                let ev = RawEv { ts: record_ms(rec), pid, op, bytes: Some(bytes), path, metadata: None };
                if ev.path.is_some() {
                    s.send(ev);
                } else {
                    // Opened before capture started: hold it while the resolver finds the name.
                    s.misses.lock().insert(fo);
                    let mut q = s.pending.lock();
                    // The resolver releases held events within ~3 s; if the oldest is far older, it has
                    // stalled, so let everything through rather than hold it forever.
                    if q.first().map(|x| x.3.elapsed() > Duration::from_secs(12)).unwrap_or(false) {
                        let held = std::mem::take(&mut *q);
                        drop(q);
                        for (e, _, _, _) in held {
                            s.counters.unresolved.fetch_add(1, Ordering::Relaxed);
                            s.send(e);
                        }
                        q = s.pending.lock();
                    }
                    if q.len() < 200_000 {
                        q.push((ev, fo, fk, Instant::now()));
                    } else {
                        s.counters.unresolved.fetch_add(1, Ordering::Relaxed);
                        drop(q);
                        s.send(ev);
                    }
                }
            }
            26 | 27 => {
                if pid == s.own_pid {
                    return;
                }
                let path = p
                    .try_parse::<String>("FilePath")
                    .ok()
                    .and_then(|n| s.convert(&n))
                    .or_else(|| s.lookup(ptr(&p, "FileObject"), ptr(&p, "FileKey")));
                let op = if id == 26 { Op::Delete } else { Op::Rename };
                s.send(RawEv { ts: record_ms(rec), pid, op, bytes: Some(0), path, metadata: None });
            }
            _ => {}
        }
    };

    let s2 = shared.clone();
    let proc_cb = move |rec: &EventRecord, loc: &SchemaLocator| {
        if rec.event_id() != 1 {
            return;
        }
        let Ok(schema) = loc.event_schema(rec) else { return };
        let p = Parser::create(rec, &schema);
        let Ok(pid) = p.try_parse::<u32>("ProcessID") else { return };
        let image = p.try_parse::<String>("ImageName").unwrap_or_default();
        let exe = s2.convert(&image).map(|a| winapi::fs_path(&a));
        let name: Arc<str> = Arc::from(winapi::file_name(&image));
        if !name.is_empty() {
            s2.procs.lock().insert(pid, ProcInfo { name, exe });
        }
    };

    // FILENAME | FILEIO | CREATE | READ | WRITE | DELETE_PATH | RENAME_SETLINK_PATH | CREATE_NEW_FILE
    let keywords: u64 = 0x10 | 0x20 | 0x80 | 0x100 | 0x200 | 0x400 | 0x800 | 0x1000;
    let file_provider = Provider::by_guid(KERNEL_FILE)
        .any(keywords)
        .add_filter(EventFilter::ByEventIds(vec![10, 11, 12, 14, 15, 16, 26, 27, 30]))
        .add_callback(file_cb)
        .build();
    let proc_provider = Provider::by_guid(KERNEL_PROCESS)
        .any(0x10)
        .add_filter(EventFilter::ByEventIds(vec![1]))
        .add_callback(proc_cb)
        .build();

    let props = TraceProperties {
        buffer_size: 512,
        min_buffer: 64,
        max_buffer: 512,
        flush_timer: Duration::from_secs(1),
        ..Default::default()
    };

    let trace = UserTrace::new()
        .named(SESSION_NAME.to_string())
        .set_trace_properties(props)
        .enable(file_provider)
        .enable(proc_provider)
        .start_and_process()
        .map_err(|e| format!("Could not start the ETW session: {:?}", e))?;

    spawn_resolver(shared.clone());
    // Disk-level session; it also feeds kernel file names into the same maps.
    let (sl, sn) = (shared.clone(), shared.clone());
    let names = crate::disk::Names {
        lookup: Box::new(move |fo| sl.lookup(fo, 0)),
        learn: Box::new(move |key, nt| {
            if let Some(p) = sn.convert(nt) {
                name_put_if_absent(&sn.by_object, &sn.name_errors, key, p.clone());
                name_put_if_absent(&sn.by_key, &sn.name_errors, key, p);
            }
        }),
    };
    let disk = match crate::disk::start(names) {
        Ok(d) => Some(d),
        Err(e) => {
            if let Some(p) = std::env::var_os("LOCALAPPDATA").map(|d| std::path::PathBuf::from(d).join(crate::APP_ID).join("resolver.log")) {
                use std::io::Write;
                if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
                    let _ = writeln!(f, "{} disk session failed: {}", now_ms(), e);
                }
            }
            None
        }
    };
    Ok(Capture { trace: Some(trace), shared, disk })
}

/// Names files that were open before capture started, from the system handle table, and releases
/// the reads / writes held for them. Anything still nameless after a few seconds (no open handle left)
/// goes out as unresolved.
fn spawn_resolver(s: Arc<Shared>) {
    let _ = std::thread::Builder::new().name("mapio-names".into()).spawn(move || {
        let mut scanner = Scanner::new();
        let learn = |found: HashMap<u64, String>| {
            let mut add = Vec::new();
            for (fo, nt) in found {
                if let Some(p) = s.convert(&nt) {
                    add.push((fo, p));
                }
            }
            for (fo, p) in add {
                name_put_if_absent(&s.by_object, &s.name_errors, fo, p);
            }
        };
        // resolver.log in the data folder: how many already-open files got named, and how many reads /
        // writes were held, named later, or gave up (so "Unresolved" can be checked on the real PC).
        let log_path = std::env::var_os("LOCALAPPDATA").map(|d| std::path::PathBuf::from(d).join(crate::APP_ID).join("resolver.log"));
        let log = |line: String| {
            if let Some(p) = &log_path {
                use std::io::Write;
                if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
                    let _ = writeln!(f, "{} {}", now_ms(), line);
                }
            }
        };
        log("resolver started".to_string());
        let t0 = Instant::now();
        let first = scanner.scan(None);
        let n0 = first.len();
        learn(first);
        log(format!("startup scan named {} open files in {} ms", n0, t0.elapsed().as_millis()));
        // Kernel file list: names for files nobody holds a handle to (System's cache writes, metadata).
        let kernel_names = |log: &dyn Fn(String)| {
            let t = Instant::now();
            let sh = s.clone();
            let r = crate::rundown::run(move |key, nt| {
                if let Some(p) = sh.convert(nt) {
                    // The id is the FileObject on some builds and the FileKey on others: record both ways.
                    name_put_if_absent(&sh.by_object, &sh.name_errors, key, p.clone());
                    name_put_if_absent(&sh.by_key, &sh.name_errors, key, p);
                }
            });
            match r {
                Ok(rep) => log(format!("kernel file list: {} names from {} events in {} ms; {}", rep.names, rep.events, t.elapsed().as_millis(), rep.detail)),
                Err(e) => log(format!("kernel file list failed: {}", e)),
            }
        };
        kernel_names(&log);
        let mut last_kernel = Instant::now();
        let mut kernel_runs = 0u64;
        let (mut late, mut gave_up, mut last_log) = (0u64, 0u64, Instant::now());
        let mut who: HashMap<u32, u64> = HashMap::new();
        let mut last_beat = Instant::now();
        let mut last_scan = Instant::now() - Duration::from_secs(5);
        while !s.stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(250));
            if last_beat.elapsed() >= Duration::from_secs(60) {
                let ev = s.counters.events.load(Ordering::Relaxed);
                let un = s.counters.unresolved.load(Ordering::Relaxed);
                let dr = s.counters.dropped.load(Ordering::Relaxed);
                log(format!("totals since start: {} file events, {} with no volume read, {} dropped; {} held now", ev, un, dr, s.pending.lock().len()));
                last_beat = Instant::now();
            }
            if s.pending.lock().is_empty() {
                continue;
            }
            if last_scan.elapsed() >= Duration::from_millis(500) {
                let want: HashSet<u64> = std::mem::take(&mut *s.misses.lock());
                if !want.is_empty() {
                    learn(scanner.scan(Some(&want)));
                }
                last_scan = Instant::now();
                // Still nameless after a second: files with no handle (System's cache, metadata). The
                // kernel's file list goes stale as new cache objects appear, so refresh it (at most every 5 s).
                let waiting = {
                    let q = s.pending.lock();
                    q.iter().any(|x| x.3.elapsed() > Duration::from_millis(900) && s.lookup(x.1, x.2).is_none())
                };
                if waiting && last_kernel.elapsed() > Duration::from_secs(5) {
                    kernel_names(&|_: String| {});
                    kernel_runs += 1;
                    last_kernel = Instant::now();
                }
            }
            let held = std::mem::take(&mut *s.pending.lock());
            let mut keep = Vec::new();
            for (mut ev, fo, fk, at) in held {
                if let Some(p) = s.lookup(fo, fk) {
                    ev.path = Some(p);
                    late += 1;
                    s.send(ev);
                } else if at.elapsed() > Duration::from_secs(6) {
                    gave_up += 1;
                    *who.entry(ev.pid).or_insert(0) += 1;
                    s.counters.unresolved.fetch_add(1, Ordering::Relaxed);
                    s.send(ev);
                } else {
                    s.misses.lock().insert(fo);
                    keep.push((ev, fo, fk, at));
                }
            }
            if !keep.is_empty() {
                s.pending.lock().extend(keep);
            }
            if last_log.elapsed() > Duration::from_secs(60) && late + gave_up > 0 {
                let mut top: Vec<(u32, u64)> = who.drain().collect();
                top.sort_by_key(|a| std::cmp::Reverse(a.1));
                let procs = s.procs.lock();
                let names: Vec<String> = top
                    .iter()
                    .take(6)
                    .map(|(pid, n)| format!("{}({})={}", procs.get(pid).map(|p| p.name.to_string()).unwrap_or_else(|| "?".into()), pid, n))
                    .collect();
                drop(procs);
                log(format!("last minute: {} held events named late, {} left with no volume read, {} kernel list refreshes; most from {}", late, gave_up, kernel_runs, names.join(", ")));
                kernel_runs = 0;

                late = 0;
                gave_up = 0;
                last_log = Instant::now();
            }
        }
    });
}
