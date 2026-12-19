//! Names for files no program holds a handle to (the System process's cache writes, NTFS metadata,
//! registry hives, memory-mapped files).
//!
//! A short private kernel trace with file I/O enabled lists every file the kernel knows, with its name,
//! when it is stopped (FileIo "FileRundown" events). The trace is started, stopped straight away, and
//! read until Windows has delivered that list.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use ferrisetw::parser::{Parser, Pointer};
use ferrisetw::provider::kernel_providers::{DISK_FILE_IO_PROVIDER, FILE_IO_PROVIDER};
use ferrisetw::provider::Provider;
use ferrisetw::trace::{stop_trace_by_name, KernelTrace, TraceTrait};
use ferrisetw::{EventRecord, SchemaLocator};

pub const SESSION_NAME: &str = "MapIO-Names";

pub struct Report {
    pub names: u64,
    pub events: u64,
    /// Opcodes seen and how often, plus the first schema / parse problem, for the log.
    pub detail: String,
}

/// Runs one rundown. `found(file_object_or_key, nt_path)` is called for each named file.
pub fn run<F>(found: F) -> Result<Report, String>
where
    F: Fn(u64, &str) + Send + Sync + 'static,
{
    let _ = stop_trace_by_name(SESSION_NAME);
    let names = Arc::new(AtomicU64::new(0));
    let events = Arc::new(AtomicU64::new(0));
    let ops: Arc<Vec<AtomicU64>> = Arc::new((0..256).map(|_| AtomicU64::new(0)).collect());
    let problem = Arc::new(parking_lot::Mutex::new(String::new()));
    let (n2, e2, o2, pr2) = (names.clone(), events.clone(), ops.clone(), problem.clone());
    let cb = move |rec: &EventRecord, loc: &SchemaLocator| {
        e2.fetch_add(1, Ordering::Relaxed);
        let op = rec.opcode();
        o2[op as usize].fetch_add(1, Ordering::Relaxed);
        // FileIo Name (0), FileCreate (32), FileRundown (36): FileObject + FileName.
        if op != 0 && op != 32 && op != 36 {
            return;
        }
        let schema = match loc.event_schema(rec) {
            Ok(s) => s,
            Err(e) => {
                let mut p = pr2.lock();
                if p.is_empty() {
                    *p = format!("schema op {}: {:?}", op, e);
                }
                return;
            }
        };
        let p = Parser::create(rec, &schema);
        let fo = p.try_parse::<Pointer>("FileObject").map(|v| *v as u64).unwrap_or(0);
        match p.try_parse::<String>("FileName") {
            Ok(name) if fo != 0 && !name.is_empty() => {
                n2.fetch_add(1, Ordering::Relaxed);
                found(fo, &name);
            }
            other => {
                let mut pp = pr2.lock();
                if pp.is_empty() {
                    *pp = format!("parse op {}: fo={:#x} name={:?}", op, fo, other.map(|n| n.len()));
                }
            }
        }
    };
    let provider = Provider::kernel(&FILE_IO_PROVIDER).add_callback(cb).build();
    let disk_file = Provider::kernel(&DISK_FILE_IO_PROVIDER).build();
    let (trace, handle) = KernelTrace::new()
        .named(SESSION_NAME.to_string())
        .enable(provider)
        .enable(disk_file)
        .start()
        .map_err(|e| format!("start: {:?}", e))?;
    let reader = std::thread::Builder::new()
        .name("mapio-rundown".into())
        .spawn(move || {
            let _ = KernelTrace::process_from_handle(handle);
        })
        .map_err(|e| e.to_string())?;
    std::thread::sleep(Duration::from_millis(400));
    // Stop the session while still reading: the file list is written as it stops.
    let stopped = stop_trace_by_name(SESSION_NAME);
    let t0 = std::time::Instant::now();
    while !reader.is_finished() && t0.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(50));
    }
    drop(trace);
    let seen: Vec<String> = ops
        .iter()
        .enumerate()
        .filter_map(|(i, c)| {
            let n = c.load(Ordering::Relaxed);
            (n > 0).then(|| format!("op{}={}", i, n))
        })
        .collect();
    Ok(Report {
        names: names.load(Ordering::Relaxed),
        events: events.load(Ordering::Relaxed),
        detail: format!("stop={:?} reader_done={} ops[{}] {}", stopped.is_ok(), reader.is_finished(), seen.join(" "), problem.lock()),
    })
}
