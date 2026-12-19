//! The per-100 ms timeline of one pass, with no length limit (logging is never capped, runs may go on
//! indefinitely).
//!
//! `Bins` is what the workers write: fixed segments of `seg_secs` seconds, made when first touched and dropped once the
//! main thread has drained them (and no steady round still needs them), so memory stays a few segments whatever the run
//! length. A worker takes the table lock once per published bin (never per request) and adds with atomics.
//!
//! `Drained` is what the main thread keeps from the drained bins for the result: the 100 ms series and one latency row per
//! second. Every drained bin and second also goes to the pass's series file when the host gave a folder, at full
//! resolution. While that file is being written whole, the kept series is an overview: past `KEEP_POINTS` points (about
//! 29 hours at 100 ms) or `KEEP_LAT_ROWS` latency rows (about 36 hours) neighbouring pairs are merged, so memory stays
//! bounded however long the run goes; the run itself is never limited, and the charts and the series export read the
//! file. Without a whole file (none asked, or it failed) every bin and second is kept in memory, as before.

use super::{BINS_PER_S, SEC_BUCKETS};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// Seconds per segment of the live table.
pub(super) const SEG_SECS: usize = 64;

#[cfg(test)]
thread_local! {
    /// Test builds: the segment length for this thread's passes (0 = the default).
    pub(super) static PLAN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Test builds: the most live segments this thread's passes held after a release.
    pub(super) static PEAK_SEGS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn plan() -> usize {
    #[cfg(test)]
    {
        let s = PLAN.with(|c| c.get());
        return if s == 0 { SEG_SECS } else { s };
    }
    #[allow(unreachable_code)]
    SEG_SECS
}

struct Seg {
    bytes: Vec<AtomicU64>,
    ops: Vec<AtomicU64>,
    /// The read part of `bytes` and `ops` (format 2: the read/write split of a mixed row's bins).
    bytes_r: Vec<AtomicU64>,
    ops_r: Vec<AtomicU64>,
    sec_lat: Vec<AtomicU64>,
    sec_ns: Vec<AtomicU64>,
    /// The read part of `sec_lat` and `sec_ns` (format 2: a mixed row's one-second latency split; writes are the rest).
    sec_lat_r: Vec<AtomicU64>,
    sec_ns_r: Vec<AtomicU64>,
}

impl Seg {
    fn new(secs: usize) -> Seg {
        let n = secs * BINS_PER_S as usize;
        let z = |k: usize| (0..k).map(|_| AtomicU64::new(0)).collect::<Vec<_>>();
        Seg { bytes: z(n), ops: z(n), bytes_r: z(n), ops_r: z(n), sec_lat: z(secs * SEC_BUCKETS), sec_ns: z(secs), sec_lat_r: z(secs * SEC_BUCKETS), sec_ns_r: z(secs) }
    }
}

/// Bytes, requests and per-second latency of the measured part, all workers, in live segments. Workers add to a bin
/// once, when they move past it (`WorkerAcc::flush`), not per request.
pub(super) struct Bins {
    seg_secs: usize,
    segs: Mutex<BTreeMap<usize, Arc<Seg>>>,
    /// Segments below this index were drained and dropped.
    released: AtomicUsize,
    /// One past the highest bin any worker added to.
    hi: AtomicUsize,
    /// What arrived for a segment already dropped. The horizon rule makes this impossible; it is counted, never lost.
    pub(super) late_bytes: AtomicU64,
    pub(super) late_ops: AtomicU64,
    pub(super) late_lat_ops: AtomicU64,
}

impl Bins {
    pub(super) fn new() -> Bins {
        Bins { seg_secs: plan().max(1), segs: Mutex::new(BTreeMap::new()), released: AtomicUsize::new(0), hi: AtomicUsize::new(0), late_bytes: AtomicU64::new(0), late_ops: AtomicU64::new(0), late_lat_ops: AtomicU64::new(0) }
    }
    fn seg_bins(&self) -> usize {
        self.seg_secs * BINS_PER_S as usize
    }
    fn seg(&self, k: usize, make: bool) -> Option<Arc<Seg>> {
        if k < self.released.load(Ordering::Acquire) {
            return None;
        }
        let mut t = self.segs.lock().unwrap_or_else(|e| e.into_inner());
        if k < self.released.load(Ordering::Acquire) {
            return None;
        }
        if let Some(s) = t.get(&k) {
            return Some(s.clone());
        }
        if !make {
            return None;
        }
        let s = Arc::new(Seg::new(self.seg_secs));
        t.insert(k, s.clone());
        Some(s)
    }
    #[cfg(test)]
    pub(super) fn add_bin(&self, bin: usize, bytes: u64, ops: u64) {
        self.add_bin_rw(bin, bytes, ops, 0, 0);
    }
    /// Adds one worker's bin: all its bytes and requests, and the read part of them.
    pub(super) fn add_bin_rw(&self, bin: usize, bytes: u64, ops: u64, bytes_r: u64, ops_r: u64) {
        let sb = self.seg_bins();
        match self.seg(bin / sb, true) {
            Some(s) => {
                s.bytes[bin % sb].fetch_add(bytes, Ordering::Relaxed);
                s.ops[bin % sb].fetch_add(ops, Ordering::Relaxed);
                if ops_r > 0 {
                    s.bytes_r[bin % sb].fetch_add(bytes_r, Ordering::Relaxed);
                    s.ops_r[bin % sb].fetch_add(ops_r, Ordering::Relaxed);
                }
            }
            None => {
                self.late_bytes.fetch_add(bytes, Ordering::Relaxed);
                self.late_ops.fetch_add(ops, Ordering::Relaxed);
            }
        }
        self.hi.fetch_max(bin + 1, Ordering::AcqRel);
    }
    /// Adds one worker's pending coarse latency counts (zeroed here) and latency sum to second `sec`, and the read part
    /// of them (`pend_r`, zeroed here, and `ns_r`; already counted in `pend`, so never counted late a second time).
    pub(super) fn add_sec(&self, sec: usize, pend: &mut [u64], ns: u64, pend_r: &mut [u64], ns_r: u64) {
        let ss = self.seg_secs;
        let seg = self.seg(sec / ss, true);
        for (c, v) in pend_r.iter_mut().enumerate() {
            if *v > 0 {
                if let Some(s) = &seg {
                    s.sec_lat_r[(sec % ss) * SEC_BUCKETS + c].fetch_add(*v, Ordering::Relaxed);
                }
                *v = 0;
            }
        }
        if let (Some(s), true) = (&seg, ns_r > 0) {
            s.sec_ns_r[sec % ss].fetch_add(ns_r, Ordering::Relaxed);
        }
        for (c, v) in pend.iter_mut().enumerate() {
            if *v > 0 {
                match &seg {
                    Some(s) => {
                        s.sec_lat[(sec % ss) * SEC_BUCKETS + c].fetch_add(*v, Ordering::Relaxed);
                    }
                    None => {
                        self.late_lat_ops.fetch_add(*v, Ordering::Relaxed);
                    }
                }
                *v = 0;
            }
        }
        if let Some(s) = &seg {
            s.sec_ns[sec % ss].fetch_add(ns, Ordering::Relaxed);
        }
        self.hi.fetch_max(sec * BINS_PER_S as usize + 1, Ordering::AcqRel);
    }
    /// One past the highest bin anything was added to.
    pub(super) fn len(&self) -> usize {
        self.hi.load(Ordering::Acquire)
    }
    pub(super) fn bytes_at(&self, bin: usize) -> u64 {
        let sb = self.seg_bins();
        self.seg(bin / sb, false).map_or(0, |s| s.bytes[bin % sb].load(Ordering::Relaxed))
    }
    pub(super) fn ops_at(&self, bin: usize) -> u64 {
        let sb = self.seg_bins();
        self.seg(bin / sb, false).map_or(0, |s| s.ops[bin % sb].load(Ordering::Relaxed))
    }
    /// The read bytes and requests of one bin.
    pub(super) fn read_at(&self, bin: usize) -> (u64, u64) {
        let sb = self.seg_bins();
        self.seg(bin / sb, false).map_or((0, 0), |s| (s.bytes_r[bin % sb].load(Ordering::Relaxed), s.ops_r[bin % sb].load(Ordering::Relaxed)))
    }
    /// Adds second `sec`'s coarse latency counts into `hist` and returns its latency sum, ns.
    pub(super) fn sec_into(&self, sec: usize, hist: &mut [u64]) -> u64 {
        let ss = self.seg_secs;
        let Some(s) = self.seg(sec / ss, false) else { return 0 };
        for (c, h) in hist.iter_mut().enumerate().take(SEC_BUCKETS) {
            *h += s.sec_lat[(sec % ss) * SEC_BUCKETS + c].load(Ordering::Relaxed);
        }
        s.sec_ns[sec % ss].load(Ordering::Relaxed)
    }
    /// The read part of `sec_into`: adds second `sec`'s read latency counts into `hist` and returns their sum, ns.
    pub(super) fn sec_into_r(&self, sec: usize, hist: &mut [u64]) -> u64 {
        let ss = self.seg_secs;
        let Some(s) = self.seg(sec / ss, false) else { return 0 };
        for (c, h) in hist.iter_mut().enumerate().take(SEC_BUCKETS) {
            *h += s.sec_lat_r[(sec % ss) * SEC_BUCKETS + c].load(Ordering::Relaxed);
        }
        s.sec_ns_r[sec % ss].load(Ordering::Relaxed)
    }
    /// Drops every segment that lies wholly before second `sec`. The caller passes a second no worker can still add to
    /// (below every worker's horizon) and no steady round still reads.
    pub(super) fn release_before_sec(&self, sec: usize) {
        let k = sec / self.seg_secs;
        let mut t = self.segs.lock().unwrap_or_else(|e| e.into_inner());
        if k > self.released.load(Ordering::Acquire) {
            self.released.store(k, Ordering::Release);
            t.retain(|&i, _| i >= k);
        }
    }
    #[cfg(test)]
    pub(super) fn live_segments(&self) -> usize {
        self.segs.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
    /// Test builds: bins 0..len() (bytes, then ops) and the per-second arrays covering them, flattened.
    #[cfg(test)]
    pub(super) fn bytes_vec(&self) -> Vec<u64> {
        (0..self.len()).map(|i| self.bytes_at(i)).collect()
    }
    #[cfg(test)]
    pub(super) fn ops_vec(&self) -> Vec<u64> {
        (0..self.len()).map(|i| self.ops_at(i)).collect()
    }
    #[cfg(test)]
    pub(super) fn secs_vec(&self) -> (Vec<u64>, Vec<u64>) {
        let n = self.len().div_ceil(BINS_PER_S as usize);
        let mut lat = vec![0u64; n * SEC_BUCKETS];
        let ns = (0..n).map(|s| self.sec_into(s, &mut lat[s * SEC_BUCKETS..(s + 1) * SEC_BUCKETS])).collect();
        (lat, ns)
    }
    /// Test builds: sets one bin's bytes and requests, and one second's bucket count and latency sum.
    #[cfg(test)]
    pub(super) fn set_bin(&self, bin: usize, bytes: u64, ops: u64) {
        let sb = self.seg_bins();
        let s = self.seg(bin / sb, true).expect("a live segment");
        s.bytes[bin % sb].store(bytes, Ordering::Relaxed);
        s.ops[bin % sb].store(ops, Ordering::Relaxed);
        self.hi.fetch_max(bin + 1, Ordering::AcqRel);
    }
    #[cfg(test)]
    pub(super) fn set_sec(&self, sec: usize, bucket: usize, count: u64, ns: u64) {
        let ss = self.seg_secs;
        let s = self.seg(sec / ss, true).expect("a live segment");
        s.sec_lat[(sec % ss) * SEC_BUCKETS + bucket].store(count, Ordering::Relaxed);
        s.sec_ns[sec % ss].store(ns, Ordering::Relaxed);
        self.hi.fetch_max(sec * BINS_PER_S as usize + 1, Ordering::AcqRel);
    }
}

/// One kept latency row: `span_s` whole seconds from `start_s`.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct LatRow {
    pub(super) start_s: u64,
    pub(super) span_s: u64,
    pub(super) hist: Vec<u64>,
    pub(super) ns: u64,
}

struct SeriesFile {
    name: String,
    out: std::io::BufWriter<std::fs::File>,
}

/// Pending (not yet closed) point: bytes, ops, CPU sum weighted by bins, bins, bins with a CPU value.
#[derive(Default)]
struct Pend {
    bytes: u64,
    ops: u64,
    cpu: f64,
    bins: usize,
    cpu_bins: usize,
}

pub(super) struct Drained {
    /// 100 ms bins per kept point: always 1, every bin is kept (the field stays so the record states its resolution).
    pub(super) factor: usize,
    pub(super) bytes: Vec<u64>,
    pub(super) ops: Vec<u64>,
    pub(super) cpu: Vec<Option<f32>>,
    pend: Pend,
    /// Seconds per kept latency row (1, 10, 100, ...).
    pub(super) lat_factor: u64,
    pub(super) lat: Vec<LatRow>,
    lat_pend: Option<LatRow>,
    /// Bins and seconds drained so far.
    pub(super) bins_in: usize,
    pub(super) secs_in: usize,
    file: Option<SeriesFile>,
    /// Why there is no series file (none was asked, it could not be made, or a write failed).
    pub(super) file_problem: Option<String>,
    written: Option<String>,
    /// Format 2: write each bin's read part (`bytes_r`, `ops_r`) to the file (a mixed row).
    pub(super) split_rw: bool,
    /// Every line written so far, kept in memory until it is spilled to a fallback file (`spill`), so a series whose own
    /// file was never made or failed is saved whole. Empty once the file is whole or the spill has taken it.
    mirror: Vec<u8>,
    /// Bytes at which the in-memory copy is spilled to a fallback file (256 MiB; tests lower it). Nothing is ever dropped:
    /// when no folder takes the spill, the copy keeps growing in memory.
    pub(super) spill_at: usize,
    /// The mirror size at which the next spill attempt is made (moved on after a failed attempt).
    next_spill_try: usize,
    /// The fallback file the copy went to, once it has been spilled; later lines are appended to it.
    spill: Option<Spill>,
    /// Why the last spill attempt or spill write failed.
    spill_problem: Option<String>,
    /// The folders a fallback copy may go to, in order (the run's folder, then MapIO's data folder).
    dirs: Vec<PathBuf>,
    /// The file name this pass asked for (a fallback copy takes a name built from it).
    want_name: Option<String>,
    /// Kept points and latency rows at which pairs merge while the file is whole (`KEEP_POINTS`, `KEEP_LAT_ROWS`; tests lower them).
    pub(super) keep_points: usize,
    pub(super) keep_lat_rows: usize,
}

/// The fallback file that holds a pass's series when its own file is missing or failed.
struct Spill {
    name: String,
    dir: PathBuf,
    out: std::io::BufWriter<std::fs::File>,
}

/// Bytes of in-memory series copy at which it is spilled to a fallback file (256 MiB).
pub(super) const SPILL_AT: usize = 256 << 20;

/// Kept points at which neighbouring pairs merge while the series file is whole (2^20: about 29 hours of 100 ms bins).
/// A memory bound for the in-memory overview only: the file keeps every bin and the run's length is not limited.
pub(super) const KEEP_POINTS: usize = 1 << 20;
/// Kept latency rows at which neighbouring pairs merge while the series file is whole (2^17: about 36 hours of seconds).
pub(super) const KEEP_LAT_ROWS: usize = 1 << 17;

thread_local! {
    /// Format 2: every series file opened on this thread since the last `take_opened` (the run coordinator's thread runs
    /// every pass of its run), so the run can name each one, failed and stopped rows included.
    static OPENED: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The series files opened on this thread since the last call, oldest first; the list starts empty again.
pub(super) fn take_opened() -> Vec<String> {
    OPENED.with(|o| std::mem::take(&mut *o.borrow_mut()))
}
/// The series files opened on this thread since the last `take_opened`, without clearing the list.
pub(super) fn opened_so_far() -> Vec<String> {
    OPENED.with(|o| o.borrow().clone())
}

impl Drained {
    pub(super) fn new() -> Drained {
        Drained { factor: 1, bytes: Vec::new(), ops: Vec::new(), cpu: Vec::new(), pend: Pend::default(), lat_factor: 1, lat: Vec::new(), lat_pend: None, bins_in: 0, secs_in: 0, file: None, file_problem: None, written: None, split_rw: false, mirror: Vec::new(), spill_at: SPILL_AT, next_spill_try: SPILL_AT, spill: None, spill_problem: None, dirs: Vec::new(), want_name: None, keep_points: KEEP_POINTS, keep_lat_rows: KEEP_LAT_ROWS }
    }
    /// Creates the series file `name` in `dir` (new, never overwritten). `dir` is Err with the reason when the host gave
    /// no usable folder.
    pub(super) fn open_file(&mut self, dir: Result<&Path, &str>, name: &str) {
        self.want_name = Some(name.to_string());
        let dir = match dir {
            Ok(d) => d,
            Err(why) => {
                self.file_problem = Some(why.to_string());
                return;
            }
        };
        let path = dir.join(name);
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(f) => {
                if let Err(e) = crate::history_io::sync_parent(&path) { self.file_problem = Some(e.to_string()); return; }
                self.file = Some(SeriesFile { name: name.to_string(), out: std::io::BufWriter::with_capacity(64 << 10, f) });
                self.written = Some(name.to_string());
                OPENED.with(|o| o.borrow_mut().push(name.to_string()));
            }
            Err(e) => self.file_problem = Some(format!("could not create {}: {e}", path.display())),
        }
    }
    /// The series file's name once the pass ended with it whole (None when none was made or a write failed).
    pub(super) fn file_name(&self) -> Option<&str> {
        if self.file_problem.is_some() {
            None
        } else {
            self.written.as_deref()
        }
    }
    fn write_line(&mut self, line: std::fmt::Arguments) {
        let text = line.to_string();
        self.append_copy(&text);
        if let Some(f) = self.file.as_mut() {
            if let Err(e) = f.out.write_all(text.as_bytes()).and_then(|_| f.out.write_all(b"\n")) {
                self.file_problem = Some(format!("writing {} failed: {e}", f.name));
                self.file = None;
            }
        }
    }
    /// Adds one line to the in-memory copy, or to the spill file once there is one. Past `spill_at` bytes the copy is
    /// spilled; nothing is dropped, so a copy no folder takes stays in memory.
    fn append_copy(&mut self, text: &str) {
        if let Some(s) = self.spill.as_mut() {
            match s.out.write_all(text.as_bytes()).and_then(|_| s.out.write_all(b"\n")) {
                Ok(()) => return,
                Err(e) => {
                    self.spill_problem = Some(format!("writing {} failed: {e}", s.name));
                    self.spill = None;
                }
            }
        }
        self.mirror.extend_from_slice(text.as_bytes());
        self.mirror.push(b'\n');
        if self.mirror.len() >= self.spill_at && self.mirror.len() >= self.next_spill_try {
            self.start_spill();
        }
    }
    /// Writes the in-memory copy to a new fallback file in the first folder of `dirs` that takes it, and keeps that file
    /// open for the lines still to come. A failed attempt waits for another `spill_at` bytes before it is tried again.
    fn start_spill(&mut self) {
        let base = self.want_name.clone().unwrap_or_else(|| "series.bins.jsonl".into());
        let stem = base.strip_suffix(".bins.jsonl").unwrap_or(&base).to_string();
        let name = format!("{stem}-saved.bins.jsonl");
        let mut why = Vec::new();
        for dir in self.dirs.clone() {
            let made = crate::history_io::ensure_dir(&dir).and_then(|_| {
                let f = std::fs::OpenOptions::new().write(true).create_new(true).open(dir.join(&name))?;
                let mut out = std::io::BufWriter::with_capacity(64 << 10, f);
                out.write_all(&self.mirror)?;
                out.flush()?;
                out.get_ref().sync_all()?;
                crate::history_io::sync_parent(&dir.join(&name))?;
                Ok(out)
            });
            match made {
                Ok(out) => {
                    self.spill = Some(Spill { name: name.clone(), dir, out });
                    self.mirror = Vec::new();
                    self.spill_problem = None;
                    self.next_spill_try = self.spill_at;
                    return;
                }
                Err(e) => why.push(format!("{}: {e}", dir.display())),
            }
        }
        self.spill_problem = Some(if why.is_empty() { "no fallback folder".into() } else { why.join("; ") });
        self.next_spill_try = self.mirror.len() + self.spill_at;
    }
    /// Saves the series for a pass whose own file is missing or failed: the spill file if one was made during the pass,
    /// else the in-memory copy written now to the first folder of `dirs` that takes it. Returns the file's name and
    /// folder, or why no folder took it.
    pub(super) fn save_fallback(&mut self) -> Result<(String, PathBuf), String> {
        if self.spill.is_none() {
            if self.dirs.is_empty() {
                return Err("no folder was left to save it to".into());
            }
            self.start_spill();
        }
        match self.spill.as_ref() {
            Some(s) => {
                OPENED.with(|o| o.borrow_mut().push(s.name.clone()));
                self.written = Some(s.name.clone());
                Ok((s.name.clone(), s.dir.clone()))
            }
            None => Err(self.spill_problem.clone().unwrap_or_else(|| "the copy could not be written".into())),
        }
    }
    /// Sets the folders a fallback copy may go to, in order.
    pub(super) fn set_fallback_dirs(&mut self, dirs: Vec<PathBuf>) {
        self.dirs = dirs;
    }
    #[cfg(test)]
    pub(super) fn push_bin(&mut self, bytes: u64, ops: u64, cpu: Option<f32>) {
        self.push_bin_rw(bytes, ops, (0, 0), cpu);
    }
    /// One drained bin: all its bytes and requests, the read part of them (`read`, written to the file on a mixed row:
    /// `split_rw`), and the system CPU share.
    pub(super) fn push_bin_rw(&mut self, bytes: u64, ops: u64, read: (u64, u64), cpu: Option<f32>) {
        let i = self.bins_in;
        self.bins_in += 1;
        let rw = if self.split_rw { format!(",\"bytes_r\":{},\"ops_r\":{}", read.0, read.1) } else { String::new() };
        match cpu {
            Some(c) => self.write_line(format_args!("{{\"bin\":{i},\"bytes\":{bytes},\"ops\":{ops}{rw},\"sys_cpu\":{c}}}")),
            None => self.write_line(format_args!("{{\"bin\":{i},\"bytes\":{bytes},\"ops\":{ops}{rw}}}")),
        }
        let p = &mut self.pend;
        p.bytes += bytes;
        p.ops += ops;
        if let Some(c) = cpu {
            p.cpu += c as f64;
            p.cpu_bins += 1;
        }
        p.bins += 1;
        if p.bins == self.factor {
            self.close_point();
        }
    }
    fn close_point(&mut self) {
        let p = std::mem::take(&mut self.pend);
        if p.bins == 0 {
            return;
        }
        self.bytes.push(p.bytes);
        self.ops.push(p.ops);
        self.cpu.push((p.cpu_bins > 0).then(|| ((p.cpu / p.cpu_bins as f64) * 10.0).round() as f32 / 10.0));
        if self.bytes.len() >= self.keep_points && self.file_whole() {
            self.merge_points();
        }
    }
    /// The pass's own series file is open and every line so far reached it.
    fn file_whole(&self) -> bool {
        self.file.is_some() && self.file_problem.is_none()
    }
    /// Merges neighbouring kept points in pairs (an odd last point stays as it is, partial): twice the bins per point.
    fn merge_points(&mut self) {
        let pairs = self.bytes.len() / 2;
        for i in 0..pairs {
            self.bytes[i] = self.bytes[2 * i] + self.bytes[2 * i + 1];
            self.ops[i] = self.ops[2 * i] + self.ops[2 * i + 1];
            self.cpu[i] = match (self.cpu[2 * i], self.cpu[2 * i + 1]) {
                (Some(a), Some(b)) => Some(((a + b) / 2.0 * 10.0).round() / 10.0),
                (a, b) => a.or(b),
            };
        }
        if self.bytes.len() % 2 == 1 {
            // The odd last point becomes the open point of the new width, so every closed point spans `factor` bins.
            let last = self.bytes.len() - 1;
            self.pend = Pend { bytes: self.bytes[last], ops: self.ops[last], cpu: self.cpu[last].map_or(0.0, |c| c as f64 * self.factor as f64), cpu_bins: if self.cpu[last].is_some() { self.factor } else { 0 }, bins: self.factor };
        }
        self.bytes.truncate(pairs);
        self.ops.truncate(pairs);
        self.cpu.truncate(pairs);
        self.factor *= 2;
    }
    /// Merges neighbouring latency rows in pairs (an odd last row stays open): twice the seconds per row.
    fn merge_lat_rows(&mut self) {
        let rows = std::mem::take(&mut self.lat);
        let mut it = rows.into_iter();
        while let Some(mut a) = it.next() {
            match it.next() {
                Some(b) => {
                    for (h, v) in a.hist.iter_mut().zip(&b.hist) {
                        *h += v;
                    }
                    a.ns += b.ns;
                    a.span_s += b.span_s;
                    self.lat.push(a);
                }
                None => self.lat_pend = Some(a),
            }
        }
        self.lat_factor *= 2;
    }
    /// One drained second: its coarse latency counts and latency sum (ns).
    pub(super) fn push_sec(&mut self, hist: &[u64], ns: u64) {
        self.push_sec_rw(hist, ns, None);
    }
    /// One drained second, with its read part (`read`: the read latency counts and their sum, ns) on a mixed row. The
    /// line then also carries the read part (`ops_r`, `ns_r`, `buckets_r`) and the write part (`ops_w`, `ns_w`,
    /// `buckets_w`) beside the combined `ops`, `ns` and `buckets`, which stay as they were.
    pub(super) fn push_sec_rw(&mut self, hist: &[u64], ns: u64, read: Option<(&[u64], u64)>) {
        let s = self.secs_in as u64;
        self.secs_in += 1;
        let n: u64 = hist.iter().sum();
        if n > 0 {
            fn buckets(h: impl Iterator<Item = u64>) -> String {
                h.enumerate().filter(|(_, v)| *v > 0).map(|(c, v)| format!("[{c},{v}]")).collect::<Vec<_>>().join(",")
            }
            let mut line = format!("{{\"sec\":{s},\"ops\":{n},\"ns\":{ns},\"buckets\":[{}]", buckets(hist.iter().copied()));
            if self.split_rw {
                let zeros = vec![0u64; hist.len()];
                let (hr, nsr) = read.unwrap_or((&zeros, 0));
                let nr: u64 = hr.iter().sum();
                let hw = hist.iter().enumerate().map(|(c, a)| a.saturating_sub(hr.get(c).copied().unwrap_or(0)));
                line.push_str(&format!(
                    ",\"ops_r\":{nr},\"ns_r\":{nsr},\"buckets_r\":[{}],\"ops_w\":{},\"ns_w\":{},\"buckets_w\":[{}]",
                    buckets(hr.iter().copied()),
                    n.saturating_sub(nr),
                    ns.saturating_sub(nsr),
                    buckets(hw)
                ));
            }
            line.push('}');
            self.write_line(format_args!("{line}"));
        }
        let row = self.lat_pend.get_or_insert_with(|| LatRow { start_s: s, span_s: 0, hist: vec![0; SEC_BUCKETS], ns: 0 });
        for (h, v) in row.hist.iter_mut().zip(hist) {
            *h += v;
        }
        row.ns += ns;
        row.span_s += 1;
        if row.span_s == self.lat_factor {
            if let Some(r) = self.lat_pend.take() {
                self.lat.push(r);
            }
            if self.lat.len() >= self.keep_lat_rows && self.file_whole() {
                self.merge_lat_rows();
            }
        }
    }
    /// Closes the last partial point and row and flushes the file.
    pub(super) fn finish(&mut self) {
        self.close_point();
        if let Some(r) = self.lat_pend.take() {
            self.lat.push(r);
        }
        if let Some(f) = self.file.as_mut() {
            if let Err(e) = f.out.flush().and_then(|_| f.out.get_ref().sync_all()) {
                self.file_problem = Some(format!("writing {} failed: {e}", f.name));
            }
        }
        if let Some(s) = self.spill.as_mut() {
            if let Err(e) = s.out.flush().and_then(|_| s.out.get_ref().sync_all()) {
                self.spill_problem = Some(format!("writing {} failed: {e}", s.name));
            }
        }
        // The file holds the whole series: the in-memory copy and any spill made during the pass are not needed.
        if self.file.is_some() && self.file_problem.is_none() {
            self.mirror = Vec::new();
            if let Some(s) = self.spill.take() {
                drop(s.out);
                let _ = std::fs::remove_file(s.dir.join(&s.name));
            }
        }
        self.file = None;
    }
    /// Milliseconds per kept point.
    #[cfg(test)]
    pub(super) fn point_ms(&self) -> u64 {
        self.factor as u64 * (1000 / BINS_PER_S)
    }
    /// The latency rows flattened for `PassInput` (`SEC_BUCKETS` counts per row, and each row's latency sum).
    pub(super) fn lat_flat(&self) -> (Vec<u64>, Vec<u64>) {
        let mut h = Vec::with_capacity(self.lat.len() * SEC_BUCKETS);
        let mut ns = Vec::with_capacity(self.lat.len());
        for r in &self.lat {
            h.extend_from_slice(&r.hist);
            ns.push(r.ns);
        }
        (h, ns)
    }
}

/// The folder a series goes to when its run's folder is missing or failed: `series` under MapIO's data folder (tests use
/// `MAPIO_TEST_DIR`, so a test never writes into the profile folder).
pub(super) fn fallback_series_dir() -> Option<PathBuf> {
    #[cfg(test)]
    {
        std::env::var_os("MAPIO_TEST_DIR").filter(|d| !d.is_empty()).map(|d| PathBuf::from(d).join("series-fallback"))
    }
    #[cfg(not(test))]
    {
        Some(super::profile_guard::data_dir().join("series"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_plan<T>(seg: usize, f: impl FnOnce() -> T) -> T {
        PLAN.with(|c| c.set(seg));
        let out = f();
        PLAN.with(|c| c.set(0));
        out
    }

    #[test]
    fn short_series_is_kept_bin_for_bin() {
        let mut d = Drained::new();
        for i in 0..1234u64 {
            d.push_bin(i, i / 2, Some(1.0));
        }
        d.finish();
        assert_eq!(d.factor, 1);
        assert_eq!(d.bytes, (0..1234).collect::<Vec<u64>>());
        assert_eq!(d.point_ms(), 100);
    }

    #[test]
    fn with_a_whole_file_the_kept_series_merges_pairs_and_the_file_keeps_every_bin() {
        let Some(dir) = super::super::scratch_dir("timeline_overview") else { return };
        let mut d = Drained::new();
        d.keep_points = 8;
        d.keep_lat_rows = 4;
        d.open_file(Ok(&dir), "ov.bins.jsonl");
        let mut total = 0u64;
        for i in 0..21u64 {
            d.push_bin(i, 1, Some(2.0));
            total += i;
        }
        for _ in 0..11 {
            d.push_sec(&[1; SEC_BUCKETS], 3);
        }
        d.finish();
        assert_eq!(d.factor, 4, "each time 8 points are kept they merge in pairs: 2, then 4 bins per point");
        assert_eq!(d.point_ms(), 400);
        assert_eq!(d.bytes.iter().sum::<u64>(), total, "merging keeps every byte");
        assert_eq!(d.ops.iter().sum::<u64>(), 21);
        assert_eq!(d.bytes.len(), 6, "5 whole points of 4 bins and the last bin");
        assert_eq!(d.cpu.len(), d.bytes.len());
        assert!(d.cpu.iter().all(|c| *c == Some(2.0)));
        assert_eq!((d.lat_factor, d.lat.len()), (4, 3), "two rows of 4 seconds and the last 3");
        assert_eq!(d.lat.iter().map(|r| r.span_s).sum::<u64>(), 11, "every second is in a row");
        assert_eq!(d.lat.iter().map(|r| r.ns).sum::<u64>(), 33);
        assert!(d.lat.windows(2).all(|w| w[1].start_s == w[0].start_s + w[0].span_s), "rows follow one another");
        let text = std::fs::read_to_string(dir.join("ov.bins.jsonl")).unwrap();
        assert_eq!(text.lines().filter(|l| l.starts_with("{\"bin\"")).count(), 21, "the file has every 100 ms bin");
        assert_eq!(text.lines().filter(|l| l.starts_with("{\"sec\"")).count(), 11, "and every second");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn without_a_file_nothing_merges_past_the_keep_size() {
        let mut d = Drained::new();
        d.keep_points = 8;
        d.keep_lat_rows = 4;
        for _ in 0..21 {
            d.push_bin(1, 1, None);
        }
        for _ in 0..11 {
            d.push_sec(&[1; SEC_BUCKETS], 1);
        }
        d.finish();
        assert_eq!((d.factor, d.bytes.len(), d.lat_factor, d.lat.len()), (1, 21, 1, 11), "every bin and second is kept when no file holds them");
    }

    #[test]
    fn the_old_maximum_run_is_not_coarsened() {
        // 7200 s plus a few tail bins and one more second of latency stays at full resolution.
        let mut d = Drained::new();
        for _ in 0..72_005 {
            d.push_bin(1, 1, None);
        }
        for _ in 0..7_201 {
            d.push_sec(&[1; SEC_BUCKETS], 1);
        }
        d.finish();
        assert_eq!((d.factor, d.bytes.len(), d.lat_factor, d.lat.len()), (1, 72_005, 1, 7_201));
    }

    #[test]
    fn a_long_series_keeps_every_bin_at_100_ms() {
        with_plan(0, || {
            let mut d = Drained::new();
            let mut total = 0u64;
            for i in 0..2_537u64 {
                d.push_bin(i, 1, Some((i % 7) as f32));
                total += i;
            }
            d.finish();
            assert_eq!(d.factor, 1, "no coarsening: 2537 bins are 2537 points");
            assert_eq!(d.bytes.len(), 2_537);
            assert_eq!(d.bytes.iter().sum::<u64>(), total);
            assert_eq!(d.bytes[2_536], 2_536);
            assert_eq!(d.ops.iter().sum::<u64>(), 2_537);
            assert_eq!(d.cpu.len(), d.bytes.len());
        });
    }

    #[test]
    fn latency_rows_keep_every_second() {
        with_plan(0, || {
            let mut d = Drained::new();
            for _ in 0..457 {
                let mut h = vec![0u64; SEC_BUCKETS];
                h[3] = 2;
                d.push_sec(&h, 10);
            }
            d.finish();
            assert_eq!(d.lat_factor, 1, "no coarsening: one latency row per second");
            assert_eq!(d.lat.len(), 457);
            assert!(d.lat.iter().enumerate().all(|(i, r)| r.start_s == i as u64 && r.span_s == 1), "each row is one second");
            assert_eq!(d.lat.iter().map(|r| r.hist[3]).sum::<u64>(), 914);
            assert_eq!(d.lat.iter().map(|r| r.ns).sum::<u64>(), 4_570);
        });
    }

    #[test]
    fn segments_are_made_as_reached_and_dropped_once_released() {
        with_plan(2, || {
            let b = Bins::new();
            b.add_bin(0, 10, 1);
            b.add_bin(55, 20, 2);
            assert_eq!(b.live_segments(), 2);
            assert_eq!((b.bytes_at(55), b.len()), (20, 56));
            b.release_before_sec(4);
            assert_eq!(b.live_segments(), 1);
            assert_eq!(b.bytes_at(0), 0, "a dropped segment reads as nothing");
            b.add_bin(3, 7, 1);
            let mut p = vec![0u64; SEC_BUCKETS];
            p[1] = 5;
            b.add_sec(0, &mut p, 9, &mut vec![0u64; SEC_BUCKETS], 0);
            assert_eq!(p[1], 0);
            assert_eq!((b.late_bytes.load(Ordering::Relaxed), b.late_ops.load(Ordering::Relaxed), b.late_lat_ops.load(Ordering::Relaxed)), (7, 1, 5));
        });
    }

    #[test]
    fn a_pass_with_no_file_is_saved_whole_to_the_fallback_folder() {
        let Some(dir) = super::super::scratch_dir("timeline_fallback") else { return };
        let (a, b) = (dir.join("no-folder"), dir.join("fallback"));
        with_plan(0, || {
            let mut d = Drained::new();
            // The first folder is unusable (a file stands where it should be), so the copy goes to the second.
            std::fs::write(&a, b"not a folder").unwrap();
            d.set_fallback_dirs(vec![a.clone(), b.clone()]);
            d.open_file(Err("no series folder was given"), "f.bins.jsonl");
            for i in 0..30u64 {
                d.push_bin(i, 1, None);
            }
            d.push_sec(&[1; SEC_BUCKETS], 5);
            d.finish();
            assert!(d.file_name().is_none());
            let (name, got) = d.save_fallback().expect("the second folder takes it");
            assert_eq!((name.as_str(), got.as_path()), ("f-saved.bins.jsonl", b.as_path()));
            let text = std::fs::read_to_string(b.join(&name)).unwrap();
            let bins = text.lines().filter(|l| l.starts_with("{\"bin\"")).count();
            assert_eq!(bins, 30, "every bin, from the in-memory copy");
            assert_eq!(text.lines().filter(|l| l.starts_with("{\"sec\"")).count(), 1);
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_mixed_second_carries_its_read_and_write_parts_beside_the_combined() {
        let Some(dir) = super::super::scratch_dir("timeline_sec_rw") else { return };
        let dir = dir.join(format!("sec-{}-{}", std::process::id(), super::super::runner::now_ms()));
        std::fs::create_dir_all(&dir).unwrap();
        with_plan(0, || {
            let mut d = Drained::new();
            d.split_rw = true;
            d.open_file(Ok(&dir), "s.bins.jsonl");
            let mut h = vec![0u64; SEC_BUCKETS];
            h[3] = 4;
            h[5] = 6;
            let mut hr = vec![0u64; SEC_BUCKETS];
            hr[3] = 4;
            d.push_sec_rw(&h, 1000, Some((&hr, 400)));
            d.finish();
            let text = std::fs::read_to_string(dir.join("s.bins.jsonl")).unwrap();
            let v: serde_json::Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
            assert_eq!((v["ops"].as_u64(), v["ops_r"].as_u64(), v["ops_w"].as_u64()), (Some(10), Some(4), Some(6)));
            assert_eq!((v["ns"].as_u64(), v["ns_r"].as_u64(), v["ns_w"].as_u64()), (Some(1000), Some(400), Some(600)));
            assert_eq!(v["buckets"], serde_json::json!([[3, 4], [5, 6]]));
            assert_eq!(v["buckets_r"], serde_json::json!([[3, 4]]));
            assert_eq!(v["buckets_w"], serde_json::json!([[5, 6]]));
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_series_file_has_every_bin_and_second() {
        let Some(dir) = super::super::scratch_dir("timeline_series_file") else { return };
        let dir = dir.join(format!("tl-{}-{}", std::process::id(), super::super::runner::now_ms()));
        std::fs::create_dir_all(&dir).unwrap();
        with_plan(0, || {
            let mut d = Drained::new();
            d.open_file(Ok(&dir), "x.bins.jsonl");
            for i in 0..95u64 {
                d.push_bin(i, 1, None);
            }
            d.push_sec(&[1; SEC_BUCKETS], 5);
            d.finish();
            assert_eq!(d.file_name(), Some("x.bins.jsonl"));
            let text = std::fs::read_to_string(dir.join("x.bins.jsonl")).unwrap();
            let bins: u64 = text.lines().filter(|l| l.starts_with("{\"bin\"")).map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap()["bytes"].as_u64().unwrap()).sum();
            assert_eq!(bins, (0..95).sum::<u64>());
            assert_eq!(text.lines().filter(|l| l.starts_with("{\"sec\"")).count(), 1);
            // A second pass with the same name is refused, never overwritten.
            let mut again = Drained::new();
            again.open_file(Ok(&dir), "x.bins.jsonl");
            assert!(again.file_name().is_none() && again.file_problem.is_some());
        });
        let _ = std::fs::remove_dir_all(&dir);
    }
}
