//! Disk-level I/O: what actually reaches each physical disk.
//!
//! A private kernel trace (MapIO-Kernel) delivers every disk request twice: when it is issued
//! (DiskIo ReadInit / WriteInit / FlushInit) and when it completes (Read / Write / Flush, with the disk
//! number, size, offset, file object and the device's own response time). From that, per physical disk:
//! IOPS, MB/s, exact queue depth (issued but not yet completed), latency percentiles, request sizes,
//! sequential share, and which programs and files hit the disk. The same session carries the kernel's
//! file-name events, which keep the file-level resolver's name maps fresh, and thread starts, which say
//! which program issued each request.
//!
//! Disk identity (model, bus, size, drive letters) comes from storage IOCTLs, busy % from the
//! PhysicalDisk performance counters, and NVMe health from the drive's SMART log page.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ferrisetw::parser::{Parser, Pointer};
use ferrisetw::provider::kernel_providers::{KernelProvider, DISK_FILE_IO_PROVIDER, DISK_IO_PROVIDER, FILE_IO_PROVIDER, THREAD_PROVIDER};
use ferrisetw::provider::Provider;
use ferrisetw::trace::{stop_trace_by_name, KernelTrace};
use ferrisetw::{EventRecord, SchemaLocator};
use parking_lot::Mutex;
use serde::Serialize;

pub const SESSION_NAME: &str = "MapIO-Kernel";
const HISTORY: usize = 120;
pub use crate::disk_types::{DiskSec, LAT_BUCKETS, SIZE_BUCKETS};
/// FILETIME ticks (100 ns) per second.
const TICKS: u64 = 10_000_000;
/// Seconds from 1601 (FILETIME, the event clock) to 1970 (Unix time, what the UI and history use).
pub const EPOCH_1601: u64 = 11_644_473_600;

// ---------------------------------------------------------------- per-disk accumulation

#[derive(Default, Clone)]
struct Acc {
    r_ops: u64,
    w_ops: u64,
    f_ops: u64,
    r_bytes: u64,
    w_bytes: u64,
    lat_r: Vec<u64>,
    lat_w: Vec<u64>,
    lat_r_sum: f64,
    lat_w_sum: f64,
    size: Vec<u64>,
    seq: u64,
    /// Queue depth integral over the second (requests x 100 ns) and its peak.
    qd_area: f64,
    qd_peak: i64,
    /// In-flight windows (start, end) clipped to this second, for the peak and busy time.
    spans: Vec<(u64, u64)>,
    /// Time with at least one request in flight (100 ns units).
    busy_ticks: u64,
    procs: HashMap<u32, (u64, u64)>,
    files: HashMap<u64, (u64, u64)>,
}

impl Acc {
    fn new() -> Acc {
        Acc { lat_r: vec![0; LAT_BUCKETS], lat_w: vec![0; LAT_BUCKETS], size: vec![0; SIZE_BUCKETS], ..Default::default() }
    }
    fn add(&mut self, o: &Acc) {
        self.r_ops += o.r_ops;
        self.w_ops += o.w_ops;
        self.f_ops += o.f_ops;
        self.r_bytes += o.r_bytes;
        self.w_bytes += o.w_bytes;
        self.lat_r_sum += o.lat_r_sum;
        self.lat_w_sum += o.lat_w_sum;
        self.seq += o.seq;
        for i in 0..LAT_BUCKETS {
            self.lat_r[i] += o.lat_r[i];
            self.lat_w[i] += o.lat_w[i];
        }
        for i in 0..SIZE_BUCKETS {
            self.size[i] += o.size[i];
        }
        for (k, v) in &o.procs {
            let e = self.procs.entry(*k).or_insert((0, 0));
            e.0 += v.0;
            e.1 += v.1;
        }
        for (k, v) in &o.files {
            let e = self.files.entry(*k).or_insert((0, 0));
            e.0 += v.0;
            e.1 += v.1;
        }
    }
}

pub use crate::disk_buckets::{lat_bucket, percentile, size_bucket};

/// Live state of one disk. Each completion carries the device's response time, so the request's
/// in-flight window [end - response, end] is known exactly; queue depth over a second is the sum of
/// those windows (average) and their largest overlap (peak). Seconds stay open one extra second so
/// requests that started in one second and finished in the next are counted in both.
struct DiskLive {
    last_end: u64,
    open: BTreeMap<u64, Acc>,
    secs: VecDeque<(u64, Acc)>,
}

impl DiskLive {
    fn new() -> DiskLive {
        DiskLive { last_end: u64::MAX, open: BTreeMap::new(), secs: VecDeque::new() }
    }
}

/// Total time covered by at least one window.
pub fn covered(spans: &[(u64, u64)]) -> u64 {
    let mut v: Vec<(u64, u64)> = spans.iter().copied().filter(|(a, b)| b > a).collect();
    v.sort();
    let (mut total, mut cur) = (0u64, None::<(u64, u64)>);
    for (a, b) in v {
        match cur {
            Some((ca, cb)) if a <= cb => cur = Some((ca, cb.max(b))),
            Some((ca, cb)) => {
                total += cb - ca;
                cur = Some((a, b));
            }
            None => cur = Some((a, b)),
        }
    }
    if let Some((a, b)) = cur {
        total += b - a;
    }
    total
}

/// Largest number of overlapping windows.
pub fn max_overlap(spans: &[(u64, u64)]) -> i64 {
    let mut ev: Vec<(u64, i64)> = Vec::with_capacity(spans.len() * 2);
    for &(a, b) in spans {
        if b > a {
            ev.push((a, 1));
            ev.push((b, -1));
        }
    }
    ev.sort_by(|x, y| x.0.cmp(&y.0).then(x.1.cmp(&y.1))); // ends before starts at the same instant
    let (mut cur, mut best) = (0i64, 0i64);
    for (_, d) in ev {
        cur += d;
        best = best.max(cur);
    }
    best
}

fn summarize(t: u64, a: &Acc, secs: f64) -> DiskSec {
    let ops = (a.r_ops + a.w_ops) as f64;
    DiskSec {
        t,
        r_iops: a.r_ops as f64 / secs,
        w_iops: a.w_ops as f64 / secs,
        r_bps: a.r_bytes as f64 / secs,
        w_bps: a.w_bytes as f64 / secs,
        qd_avg: a.qd_area / (TICKS as f64 * secs),
        qd_peak: a.qd_peak as f64,
        r_p50: percentile(&a.lat_r, 0.50),
        r_p99: percentile(&a.lat_r, 0.99),
        w_p50: percentile(&a.lat_w, 0.50),
        w_p99: percentile(&a.lat_w, 0.99),
        r_avg: if a.r_ops > 0 { a.lat_r_sum / a.r_ops as f64 } else { 0.0 },
        w_avg: if a.w_ops > 0 { a.lat_w_sum / a.w_ops as f64 } else { 0.0 },
        size_avg: if ops > 0.0 { (a.r_bytes + a.w_bytes) as f64 / ops } else { 0.0 },
        seq_pct: if ops > 0.0 { a.seq as f64 * 100.0 / ops } else { 0.0 },
        busy: (a.busy_ticks as f64 * 100.0 / (TICKS as f64 * secs)).min(100.0),
    }
}

#[derive(Serialize, Clone, Debug)]
pub struct Health {
    pub temp_c: f64,
    pub used_pct: f64,
    pub read_bytes: f64,
    pub written_bytes: f64,
    pub power_on_hours: f64,
    pub spare_pct: f64,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct DiskId {
    pub n: u32,
    pub model: String,
    pub serial: String,
    /// Firmware revision (STORAGE_DEVICE_DESCRIPTOR ProductRevisionOffset); empty if the device reports none.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub fw: String,
    pub bus: String,
    pub link: String,
    pub protocol: String,
    pub size: u64,
    pub letters: Vec<String>,
    /// USB bridge `(VID, PID)` from PnP parent when `bus == "USB"`, used to gate vendor SCSI CDBs.
    #[serde(skip)]
    pub usb_vid_pid: Option<(u16, u16)>,
    /// The storage driver that serves the disk and the route its own pages are read through.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub driver: Option<crate::drive_query::DriverInfo>,
}

/// Everything about one disk for the UI, once a second.
#[derive(Serialize, Clone)]
pub struct DiskFrame {
    #[serde(flatten)]
    pub id: DiskId,
    pub now: DiskSec,
    pub qd_now: f64,
    pub pdh_qd: f64,
    pub busy: f64,
    pub split_iops: f64,
    pub hist: Vec<DiskSec>,
    /// Last 10 s: latency histograms (µs buckets), size histogram, percentiles.
    pub lat_r: Vec<u64>,
    pub lat_w: Vec<u64>,
    pub sizes: Vec<u64>,
    pub r_p95: f64,
    pub w_p95: f64,
    pub top_procs: Vec<(String, u64, u64)>,
    pub top_files: Vec<(String, u64, u64)>,
    pub health: Option<Health>,
}

// ---------------------------------------------------------------- the aggregator

struct Inner {
    disks: HashMap<u32, DiskLive>,
    /// Seconds closed since the last `take_closed` (for the history database).
    closed: Vec<(u32, DiskSec, Acc)>,
    tids: HashMap<u32, u32>,
    cur_sec: u64,
    hist: HashMap<u32, VecDeque<DiskSec>>,
}

pub struct Names {
    pub lookup: Box<dyn Fn(u64) -> Option<Arc<str>> + Send + Sync>,
    #[allow(clippy::type_complexity)] // the nested type is the stored shape; an alias would only move it
    pub learn: Box<dyn Fn(u64, &str) + Send + Sync>,
}

pub struct DiskAgg {
    inner: Mutex<Inner>,
    ids: Mutex<Vec<DiskId>>,
    pdh: Mutex<HashMap<u32, (f64, f64, f64)>>,
    health: Mutex<HashMap<u32, Health>>,
    proc_names: Mutex<HashMap<u32, String>>,
    names: Names,
    pub events: AtomicU64,
    /// Completions that arrived after their second was closed, so they are not in any second's counts (D7).
    late: AtomicU64,
    stop: AtomicBool,
    /// Some drive's own health log gave no temperature, so Windows' reliability counters are asked too.
    /// The disks whose temperature only Windows' own counters may give.
    ask_windows: Mutex<Vec<u32>>,
    qpc_freq: f64,
}

fn now_ticks() -> u64 {
    // FILETIME: 100 ns since 1601.
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as u64 / 100).unwrap_or(0) + 116_444_736_000_000_000
}

impl DiskAgg {
    pub fn new(names: Names) -> Arc<DiskAgg> {
        let mut f = 0i64;
        unsafe {
            let _ = windows::Win32::System::Performance::QueryPerformanceFrequency(&mut f);
        }
        Arc::new(DiskAgg {
            inner: Mutex::new(Inner { disks: HashMap::new(), closed: Vec::new(), tids: HashMap::new(), cur_sec: 0, hist: HashMap::new() }),
            ids: Mutex::new(Vec::new()),
            pdh: Mutex::new(HashMap::new()),
            health: Mutex::new(HashMap::new()),
            proc_names: Mutex::new(HashMap::new()),
            names,
            events: AtomicU64::new(0),
            late: AtomicU64::new(0),
            stop: AtomicBool::new(false),
            ask_windows: Mutex::new(Vec::new()),
            qpc_freq: if f > 0 { f as f64 } else { 10_000_000.0 },
        })
    }

    /// Close every second before `sec - 1` (event time): one second of grace for requests that span
    /// a second boundary.
    fn roll(inner: &mut Inner, sec: u64) {
        if inner.cur_sec == 0 {
            inner.cur_sec = sec.saturating_sub(1);
            return;
        }
        while inner.cur_sec + 1 < sec {
            let t = inner.cur_sec;
            for (n, d) in inner.disks.iter_mut() {
                let mut done = d.open.remove(&t).unwrap_or_else(Acc::new);
                done.qd_peak = max_overlap(&done.spans);
                done.busy_ticks = covered(&done.spans);
                done.spans = Vec::new();
                let s = summarize(t.saturating_sub(EPOCH_1601), &done, 1.0);
                let h = inner.hist.entry(*n).or_default();
                h.push_back(s.clone());
                while h.len() > HISTORY {
                    h.pop_front();
                }
                if inner.closed.len() < 4000 {
                    inner.closed.push((*n, s.clone(), done.clone()));
                }
                d.secs.push_back((t, done));
                while d.secs.len() > 10 {
                    d.secs.pop_front();
                }
                // Anything older than the closed second can't be filled any more.
                d.open.retain(|k, _| *k > t);
            }
            inner.cur_sec += 1;
        }
    }

    /// `kind`: 0 read, 1 write, 2 flush. `lat_us` is the device's response time for the request.
    #[allow(clippy::too_many_arguments)]
    pub fn complete(&self, disk: u32, ts: u64, kind: u8, bytes: u64, offset: u64, lat_us: f64, fo: u64, tid: u32, pid_hint: u32) {
        let mut g = self.inner.lock();
        let inner = &mut *g;
        Self::roll(inner, ts / TICKS);
        let cur = inner.cur_sec;
        let pid = inner.tids.get(&tid).copied().unwrap_or(pid_hint);
        let d = inner.disks.entry(disk).or_insert_with(DiskLive::new);
        // In-flight window, clipped into every still-open second it touches.
        let start = ts.saturating_sub((lat_us * 10.0) as u64);
        let (s0, s1) = ((start / TICKS).max(cur), ts / TICKS);
        let mut sec = s0;
        while sec <= s1 && s1 >= cur {
            let (lo, hi) = (start.max(sec * TICKS), ts.min((sec + 1) * TICKS));
            if hi > lo {
                #[allow(clippy::unwrap_or_default)] // Acc::new sizes the histogram vectors; Default would leave them empty
                let a = d.open.entry(sec).or_insert_with(Acc::new);
                a.qd_area += (hi - lo) as f64;
                a.spans.push((lo, hi));
            }
            sec += 1;
        }
        if ts / TICKS < cur {
            self.late.fetch_add(1, Ordering::Relaxed);
            return; // later than the grace second: too late to count
        }
        #[allow(clippy::unwrap_or_default)] // Acc::new sizes the histogram vectors; Default would leave them empty
        let a = d.open.entry(ts / TICKS).or_insert_with(Acc::new);
        match kind {
            0 => {
                a.r_ops += 1;
                a.r_bytes += bytes;
                a.lat_r[lat_bucket(lat_us)] += 1;
                a.lat_r_sum += lat_us;
            }
            1 => {
                a.w_ops += 1;
                a.w_bytes += bytes;
                a.lat_w[lat_bucket(lat_us)] += 1;
                a.lat_w_sum += lat_us;
            }
            _ => {
                a.f_ops += 1;
                return;
            }
        }
        a.size[size_bucket(bytes)] += 1;
        if offset == d.last_end {
            a.seq += 1;
        }
        d.last_end = offset.saturating_add(bytes);
        let p = a.procs.entry(pid).or_insert((0, 0));
        p.0 += 1;
        p.1 += bytes;
        if fo != 0 {
            let f = a.files.entry(fo).or_insert((0, 0));
            f.0 += 1;
            f.1 += bytes;
        }
    }

    pub fn thread(&self, tid: u32, pid: u32) {
        let mut g = self.inner.lock();
        if g.tids.len() > 500_000 {
            g.tids.clear();
        }
        g.tids.insert(tid, pid);
    }

    /// Close seconds by the wall clock too, so an idle disk still reports zeros.
    pub fn tick(&self) {
        let mut g = self.inner.lock();
        // Real-time ETW delivers with up to ~1 s delay; stay 2 s behind the clock.
        let sec = now_ticks() / TICKS;
        if g.cur_sec != 0 && sec > g.cur_sec + 3 {
            Self::roll(&mut g, sec - 2);
        }
    }

    fn proc_name(&self, pid: u32) -> String {
        if pid == 4 {
            return "System".into();
        }
        if pid == 0 {
            return "Idle / kernel".into();
        }
        let mut m = self.proc_names.lock();
        if let Some(n) = m.get(&pid) {
            return n.clone();
        }
        let n = crate::winapi::process_image(pid).map(|p| crate::winapi::file_name(&p).to_string()).unwrap_or_else(|| format!("pid {pid}"));
        if m.len() > 5000 {
            m.clear();
        }
        m.insert(pid, n.clone());
        n
    }

    /// Seconds closed since the last call, ready for the history database (idle seconds skipped).
    pub fn take_closed(&self) -> Vec<crate::history::DiskRow> {
        let closed = std::mem::take(&mut self.inner.lock().closed);
        closed
            .into_iter()
            .filter(|(_, s, _)| s.r_iops + s.w_iops > 0.0)
            .map(|(disk, s, a)| {
                let mut top: Vec<(String, u64, u64)> = a.procs.iter().map(|(p, v)| (self.proc_name(*p), v.0, v.1)).collect();
                top.sort_by_key(|x| std::cmp::Reverse(x.2));
                top.truncate(5);
                crate::history::DiskRow { disk, s, lat_r: a.lat_r, lat_w: a.lat_w, sizes: a.size, top }
            })
            .collect()
    }

    /// Completions dropped because they arrived after their second closed (since the session started).
    pub fn late_drops(&self) -> u64 {
        self.late.load(Ordering::Relaxed)
    }

    pub fn ids(&self) -> Vec<DiskId> {
        self.ids.lock().clone()
    }

    pub fn frames(&self) -> Vec<DiskFrame> {
        let ids = self.ids.lock().clone();
        let pdh = self.pdh.lock().clone();
        let health = self.health.lock().clone();
        let (per, hist) = {
            let g = self.inner.lock();
            let mut per: HashMap<u32, (Acc, f64)> = HashMap::new();
            for (n, d) in &g.disks {
                let mut a = Acc::new();
                for (_, s) in &d.secs {
                    a.add(s);
                }
                per.insert(*n, (a, 0.0));
            }
            (per, g.hist.clone())
        };
        let mut disk_nums: Vec<u32> = ids.iter().map(|i| i.n).collect();
        for n in per.keys() {
            if !disk_nums.contains(n) {
                disk_nums.push(*n);
            }
        }
        disk_nums.sort();
        disk_nums
            .into_iter()
            .map(|n| {
                let id = ids.iter().find(|i| i.n == n).cloned().unwrap_or(DiskId { n, model: format!("Disk {n}"), ..Default::default() });
                let (acc, _) = per.get(&n).cloned().unwrap_or((Acc::new(), 0.0));
                let (pdh_qd, _idle, split) = pdh.get(&n).copied().unwrap_or((0.0, 100.0, 0.0));
                let h: Vec<DiskSec> = hist.get(&n).map(|v| v.iter().cloned().collect()).unwrap_or_default();
                let now = h.last().cloned().unwrap_or_default();
                // Measured from the kernel's per-request windows: depth over the last full second, and
                // the share of it the disk had work in flight. (PhysicalDisk counters read 0 here.)
                let qd_now = now.qd_avg;
                let busy = now.busy;
                let mut procs: Vec<(String, u64, u64)> = acc.procs.iter().map(|(p, v)| (self.proc_name(*p), v.0, v.1)).collect();
                procs.sort_by_key(|a| std::cmp::Reverse(a.2));
                // Same program under several pids: merge by name.
                let mut merged: Vec<(String, u64, u64)> = Vec::new();
                for (name, o, b) in procs {
                    if let Some(m) = merged.iter_mut().find(|m| m.0 == name) {
                        m.1 += o;
                        m.2 += b;
                    } else {
                        merged.push((name, o, b));
                    }
                }
                merged.truncate(6);
                let mut files: Vec<(u64, u64, u64)> = acc.files.iter().map(|(f, v)| (*f, v.0, v.1)).collect();
                files.sort_by_key(|a| std::cmp::Reverse(a.2));
                let top_files = files
                    .into_iter()
                    .take(6)
                    .map(|(fo, o, b)| ((self.names.lookup)(fo).map(|p| p.to_string()).unwrap_or_else(|| "(file system metadata)".into()), o, b))
                    .collect();
                DiskFrame {
                    now,
                    qd_now,
                    pdh_qd,
                    busy,
                    split_iops: split,
                    hist: h,
                    r_p95: percentile(&acc.lat_r, 0.95),
                    w_p95: percentile(&acc.lat_w, 0.95),
                    lat_r: acc.lat_r.clone(),
                    lat_w: acc.lat_w.clone(),
                    sizes: acc.size.clone(),
                    top_procs: merged,
                    top_files,
                    health: health.get(&n).cloned(),
                    id,
                }
            })
            .collect()
    }
}

/// The Disks view as it was at `t` (seconds): the 120 s before it, histograms and top programs from
/// its last 10 s. Disk names come from `ids`.
pub fn frames_at(rows: Vec<crate::history::DiskRow>, ids: &[DiskId], t: u64) -> Vec<DiskFrame> {
    let mut by: std::collections::BTreeMap<u32, Vec<crate::history::DiskRow>> = std::collections::BTreeMap::new();
    for r in rows {
        by.entry(r.disk).or_default().push(r);
    }
    let mut nums: Vec<u32> = ids.iter().map(|i| i.n).collect();
    for n in by.keys() {
        if !nums.contains(n) {
            nums.push(*n);
        }
    }
    nums.sort();
    nums.into_iter()
        .map(|n| {
            let rs = by.remove(&n).unwrap_or_default();
            // Fill idle seconds with zeros so the charts keep their time scale.
            let start = t.saturating_sub(HISTORY as u64 - 1);
            let mut hist: Vec<DiskSec> = (start..=t).map(|sec| DiskSec { t: sec, ..Default::default() }).collect();
            for r in &rs {
                if r.s.t >= start && r.s.t <= t {
                    hist[(r.s.t - start) as usize] = r.s.clone();
                }
            }
            let (mut lat_r, mut lat_w, mut sizes) = (vec![0u64; LAT_BUCKETS], vec![0u64; LAT_BUCKETS], vec![0u64; SIZE_BUCKETS]);
            #[allow(clippy::needless_range_loop)] // the index walks several slices in step; an iterator would hide that
            let mut top: Vec<(String, u64, u64)> = Vec::new();
            for r in rs.iter().filter(|r| r.s.t + 10 > t) {
                for i in 0..LAT_BUCKETS {
                    lat_r[i] += r.lat_r.get(i).copied().unwrap_or(0);
                    lat_w[i] += r.lat_w.get(i).copied().unwrap_or(0);
                }
                #[allow(clippy::needless_range_loop)] // the index walks several arrays in step; an iterator would hide that
                for i in 0..SIZE_BUCKETS {
                    sizes[i] += r.sizes.get(i).copied().unwrap_or(0);
                }
                for (name, o, b) in &r.top {
                    if let Some(m) = top.iter_mut().find(|m| &m.0 == name) {
                        m.1 += o;
                        m.2 += b;
                    } else {
                        top.push((name.clone(), *o, *b));
                    }
                }
            }
            top.sort_by_key(|a| std::cmp::Reverse(a.2));
            top.truncate(6);
            let now = hist.last().cloned().unwrap_or_default();
            DiskFrame {
                id: ids.iter().find(|i| i.n == n).cloned().unwrap_or(DiskId { n, model: format!("Disk {n}"), ..Default::default() }),
                qd_now: now.qd_avg,
                pdh_qd: 0.0,
                busy: now.busy,
                split_iops: 0.0,
                r_p95: percentile(&lat_r, 0.95),
                w_p95: percentile(&lat_w, 0.95),
                now,
                hist,
                lat_r,
                lat_w,
                sizes,
                top_procs: top,
                top_files: Vec::new(),
                health: None,
            }
        })
        .collect()
}

// ---------------------------------------------------------------- the kernel session

pub struct DiskSession {
    trace: Option<KernelTrace>,
    agg: Arc<DiskAgg>,
}

impl DiskSession {
    pub fn agg(&self) -> Arc<DiskAgg> {
        self.agg.clone()
    }
    pub fn stop(&mut self) {
        self.agg.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.trace.take() {
            let _ = t.stop();
        }
        let _ = stop_trace_by_name(SESSION_NAME);
    }
}

impl Drop for DiskSession {
    fn drop(&mut self) {
        self.stop();
    }
}

fn ptr(p: &Parser, name: &str) -> u64 {
    p.try_parse::<Pointer>(name).map(|v| *v as u64).unwrap_or(0)
}

pub fn start(names: Names) -> Result<DiskSession, String> {
    let _ = stop_trace_by_name(SESSION_NAME);
    let agg = DiskAgg::new(names);

    // Disk request completions: Read 10, Write 11, Flush 14.
    let a = agg.clone();
    let disk_cb = move |rec: &EventRecord, loc: &SchemaLocator| {
        let op = rec.opcode();
        if op != 10 && op != 11 && op != 14 {
            return;
        }
        a.events.fetch_add(1, Ordering::Relaxed);
        let Ok(schema) = loc.event_schema(rec) else { return };
        let p = Parser::create(rec, &schema);
        let ts = rec.raw_timestamp() as u64;
        let tid = p.try_parse::<u32>("IssuingThreadId").unwrap_or(0);
        let disk = p.try_parse::<u32>("DiskNumber").unwrap_or(0);
        let kind = match op {
            10 => 0,
            11 => 1,
            _ => 2,
        };
        let bytes = p.try_parse::<u32>("TransferSize").unwrap_or(0) as u64;
        let offset = p.try_parse::<i64>("ByteOffset").unwrap_or(0) as u64;
        let fo = ptr(&p, "FileObject");
        let resp = p.try_parse::<u64>("HighResResponseTime").unwrap_or(0) as f64;
        let lat_us = resp * 1_000_000.0 / a.qpc_freq;
        a.complete(disk, ts, kind, bytes, offset, lat_us, fo, tid, rec.process_id());
    };

    // Thread start / rundown: thread -> process, to credit each request to its program.
    let a2 = agg.clone();
    let thread_cb = move |rec: &EventRecord, loc: &SchemaLocator| {
        let op = rec.opcode();
        if op != 1 && op != 3 {
            return;
        }
        let Ok(schema) = loc.event_schema(rec) else { return };
        let p = Parser::create(rec, &schema);
        if let (Ok(tid), Ok(pid)) = (p.try_parse::<u32>("TThreadId"), p.try_parse::<u32>("ProcessId")) {
            a2.thread(tid, pid);
        }
    };

    // Kernel file names (Name 0, FileCreate 32, FileRundown 36): keep the resolver's maps fresh.
    let a3 = agg.clone();
    let name_cb = move |rec: &EventRecord, loc: &SchemaLocator| {
        let op = rec.opcode();
        if op != 0 && op != 32 && op != 36 {
            return;
        }
        let Ok(schema) = loc.event_schema(rec) else { return };
        let p = Parser::create(rec, &schema);
        let fo = ptr(&p, "FileObject");
        if fo == 0 {
            return;
        }
        if let Ok(name) = p.try_parse::<String>("FileName") {
            if !name.is_empty() {
                (a3.names.learn)(fo, &name);
            }
        }
    };

    // Name events arrive under the FileIo GUID but are switched on by the DISK_FILE_IO flag; a
    // provider with that pairing gets them without every file read and write (the FILE_IO flag).
    static FILE_NAMES: std::sync::OnceLock<KernelProvider> = std::sync::OnceLock::new();
    let file_names = FILE_NAMES.get_or_init(|| KernelProvider::new(FILE_IO_PROVIDER.guid, DISK_FILE_IO_PROVIDER.flags));

    let disk = Provider::kernel(&DISK_IO_PROVIDER).add_callback(disk_cb).build();
    let threads = Provider::kernel(&THREAD_PROVIDER).add_callback(thread_cb).build();
    let names_p = Provider::kernel(file_names).add_callback(name_cb).build();
    let trace = KernelTrace::new()
        .named(SESSION_NAME.to_string())
        .enable(disk)
        .enable(threads)
        .enable(names_p)
        .start_and_process()
        .map_err(|e| format!("disk session: {:?}", e))?;

    // Populate drive identity + link speeds immediately via Win32 IOCTLs + SetupAPI/CfgMgr32 (<10 ms)
    // so the UI gets all drives, link speeds, and temps on Frame 1 with zero startup PowerShell.
    // Only the listing is read here. The drivers can wait on a USB adapter's own answer, so they are read on a thread of
    // their own, at once and then every half minute.
    *agg.ids.lock() = identify_fast();
    {
        let a_ids = agg.clone();
        let _ = std::thread::Builder::new().name("mapio-disk-ids".into()).spawn(move || {
            while !a_ids.stop.load(Ordering::Relaxed) {
                let found = identify();
                *a_ids.ids.lock() = found;
                for _ in 0..30 {
                    if a_ids.stop.load(Ordering::Relaxed) {
                        return;
                    }
                    std::thread::sleep(Duration::from_secs(1));
                }
            }
        });
    }
    #[allow(clippy::type_complexity)] // the nested type is the stored shape; an alias would only move it
    let wmi_cache: Arc<Mutex<HashMap<u32, (f64, f64, f64)>>> = Arc::new(Mutex::new(HashMap::new()));

    {
        let a_wmi = agg.clone();
        let wc = wmi_cache.clone();
        let _ = std::thread::Builder::new().name("mapio-disk-wmi".into()).spawn(move || {
            while !a_wmi.stop.load(Ordering::Relaxed) {
                // Only for a drive whose own health log gave no temperature: this starts a PowerShell each time.
                let wanted = a_wmi.ask_windows.lock().clone();
                if wanted.is_empty() || crate::quiet::active() {
                    std::thread::sleep(Duration::from_secs(1));
                    continue;
                }
                let ids = a_wmi.ids.lock().clone();
                let plan = counter_plan(&wanted, &ids, &left_alone);
                let mut temps = plan.others.as_ref().map(|skip| query_storage_reliability_temps(skip)).unwrap_or_default();
                // A USB disk is asked on its own, so that one that does not answer is known and left alone.
                for n in plan.usb {
                    if a_wmi.stop.load(Ordering::Relaxed) || crate::quiet::active() {
                        break;
                    }
                    if let Some(answer) = crate::drive_query::adapter_outside(n, USB_COUNTER_LIMIT, || query_usb_reliability(n)) {
                        temps.extend(answer);
                    }
                }
                if !temps.is_empty() {
                    *wc.lock() = temps;
                }
                for _ in 0..60 {
                    if a_wmi.stop.load(Ordering::Relaxed) {
                        return;
                    }
                    std::thread::sleep(Duration::from_secs(1));
                }
            }
        });
    }

    // Health has a thread of its own: a question to a drive can wait, and the live figures must not wait with it.
    let a5 = agg.clone();
    let wc5 = wmi_cache.clone();
    let _ = std::thread::Builder::new().name("mapio-disk-health".into()).spawn(move || {
        let (a4, wc4) = (a5, wc5);
        let mut last_health = Instant::now() - Duration::from_secs(60);
        while !a4.stop.load(Ordering::Relaxed) {
            let hidden = crate::background::active() && !crate::background::recording();
            if last_health.elapsed() > Duration::from_secs(15) && (!hidden || last_health.elapsed() > Duration::from_secs(55)) {
                let ids = a4.ids.lock().clone();
                let mut hm = HashMap::new();
                let mut missing_temp: Vec<u32> = Vec::new();
                let earlier = a4.health.lock().clone();
                for id in &ids {
                    let busy = || id.bus == "USB" && crate::drive_query::adapter_busy(id.n);
                    let was_busy = busy();
                    let new = disk_health(id);
                    let held = new.is_none() && (was_busy || busy());
                    let health = kept_reading(new, held, earlier.get(&id.n));
                    if !held && asks_windows(health.as_ref(), left_alone(id)) {
                        missing_temp.push(id.n);
                    }
                    if let Some(h) = health {
                        hm.insert(id.n, h);
                    }
                }
                *a4.ask_windows.lock() = missing_temp.clone();
                if !missing_temp.is_empty() {
                    let wmi = wc4.lock().clone();
                    for n in missing_temp {
                        if let Some((temp_c, wear, poh)) = wmi.get(&n).copied() {
                            hm.entry(n)
                                .and_modify(|h| {
                                    if h.temp_c <= 0.0 && temp_c > 0.0 {
                                        h.temp_c = temp_c;
                                    }
                                    if h.used_pct <= 0.0 && wear > 0.0 {
                                        h.used_pct = wear;
                                    }
                                    if h.power_on_hours <= 0.0 && poh > 0.0 {
                                        h.power_on_hours = poh;
                                    }
                                })
                                .or_insert(Health {
                                    temp_c,
                                    used_pct: wear,
                                    read_bytes: 0.0,
                                    written_bytes: 0.0,
                                    power_on_hours: poh,
                                    spare_pct: 0.0,
                                });
                        }
                    }
                }
                *a4.health.lock() = hm;
                last_health = Instant::now();
            }
            std::thread::sleep(Duration::from_millis(1000));
        }
    });

    // Identity log and counters on their own thread (no question to a drive).
    let a4 = agg.clone();
    let _ = std::thread::Builder::new().name("mapio-disk-info".into()).spawn(move || {
        let mut pdh = Pdh::open();
        let mut last_log = Instant::now();
        let log_path = std::env::var_os("LOCALAPPDATA").map(|_| crate::bench::profile_guard::data_dir().join("disk.log"));
        let ids0 = a4.ids.lock().clone();
        let qf = a4.qpc_freq;
        let write_log = move |line: String| {
            if let Some(p) = &log_path {
                use std::io::Write;
                if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
                    let _ = writeln!(f, "{} {}", SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0), line);
                }
            }
        };
        write_log(format!("disk session started; qpc {} Hz; disks: {}", qf, ids0.iter().map(|d| format!("{} {} {} {:?}", d.n, d.bus, d.model, d.letters)).collect::<Vec<_>>().join(" | ")));
        while !a4.stop.load(Ordering::Relaxed) {
            let hidden = crate::background::active() && !crate::background::recording();
            a4.tick();
            if last_log.elapsed() >= Duration::from_secs(60) {
                last_log = Instant::now();
                let mut parts = Vec::new();
                for f in a4.frames() {
                    let peak_qd = f.hist.iter().map(|h| h.qd_peak).fold(0.0, f64::max);
                    let iops = f.hist.iter().map(|h| h.r_iops + h.w_iops).fold(0.0, f64::max);
                    let p99 = f.hist.iter().map(|h| h.r_p99.max(h.w_p99)).fold(0.0, f64::max);
                    let avg_qd = if f.hist.is_empty() { 0.0 } else { f.hist.iter().map(|h| h.qd_avg).sum::<f64>() / f.hist.len() as f64 };
                    parts.push(format!(
                        "disk {} {:?}: peak IOPS {:.0}, QD avg {:.2} peak {:.0} (PDH now {:.0}), worst p99 {:.0} us, busy {:.0}%, temp {:?}",
                        f.id.n, f.id.letters, iops, avg_qd, peak_qd, f.pdh_qd, p99, f.busy, f.health.as_ref().map(|h| h.temp_c.round())
                    ));
                }
                write_log(format!("{} disk events; {}", a4.events.load(Ordering::Relaxed), parts.join(" | ")));
            }
            if let Some(p) = pdh.as_mut().filter(|_| !hidden) {
                *a4.pdh.lock() = p.sample();
            }
            std::thread::sleep(Duration::from_millis(1000));
        }
    });

    Ok(DiskSession { trace: Some(trace), agg })
}

// ---------------------------------------------------------------- disk identity (IOCTLs)
// The identity IOCTLs live in disk_identity.rs (no gui crates needed).
use crate::disk_identity::*;
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::IO::DeviceIoControl;

pub fn identify_fast() -> Vec<DiskId> {
    let mut out = Vec::new();
    for n in 0..32u32 {
        let Some(h) = open_dev(&format!("\\\\.\\PhysicalDrive{n}"), 0) else { continue };
        let mut id = DiskId { n, ..Default::default() };
        // STORAGE_PROPERTY_QUERY { StorageDeviceProperty = 0, PropertyStandardQuery = 0 }
        let q = [0u8; 12];
        let mut buf = vec![0u8; 4096];
        if ioctl(h, IOCTL_STORAGE_QUERY_PROPERTY, &q, &mut buf).is_some() {
            // STORAGE_DEVICE_DESCRIPTOR (winioctl.h, SDK 10.0.26100): VendorIdOffset @12, ProductIdOffset @16,
            // ProductRevisionOffset @20, SerialNumberOffset @24, BusType @28
            let vendor = cstr_at(&buf, rd_u32(&buf, 12) as usize);
            let product = cstr_at(&buf, rd_u32(&buf, 16) as usize);
            id.model = [vendor, product].iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join(" ");
            // Some drivers put "NVMe" in front as if it were the maker.
            id.model = drive_routes::pages::plain_model(&id.model, None).to_string();
            id.serial = cstr_at(&buf, rd_u32(&buf, 24) as usize);
            id.fw = cstr_at(&buf, rd_u32(&buf, 20) as usize);
            id.bus = bus_name(rd_u32(&buf, 28)).to_string();
        }
        let mut len = [0u8; 8];
        if let Some(hr) = open_dev(&format!("\\\\.\\PhysicalDrive{n}"), GENERIC_READ) {
            if ioctl(hr, IOCTL_DISK_GET_LENGTH_INFO, &[], &mut len).is_some() {
                id.size = u64::from_le_bytes(len);
            }
            unsafe {
                let _ = CloseHandle(hr);
            }
        }
        unsafe {
            let _ = CloseHandle(h);
        }
        if id.model.is_empty() {
            id.model = format!("Disk {n}");
        }
        if !id.bus.is_empty() {
            id.protocol = id.bus.clone();
        }
        out.push(id);
    }
    // Drive letters -> disks.
    for letter in b'A'..=b'Z' {
        let l = format!("{}:", letter as char);
        let Some(h) = open_dev(&format!("\\\\.\\{l}"), 0) else { continue };
        let mut buf = vec![0u8; 1024];
        let mut got = ioctl(h, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, &[], &mut buf).is_some();
        // A volume on more disks than the first buffer holds is asked again with a buffer for every extent it reports.
        let need = 8usize.saturating_add((rd_u32(&buf, 0) as usize).saturating_mul(24));
        if got && need > buf.len() {
            buf = vec![0u8; need];
            got = ioctl(h, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, &[], &mut buf).is_some();
        }
        if got {
            // VOLUME_DISK_EXTENTS { NumberOfDiskExtents u32, pad, DISK_EXTENT[] { DiskNumber u32, pad, StartingOffset i64, ExtentLength i64 } }
            let count = rd_u32(&buf, 0) as usize;
            for i in 0..count {
                if 8 + i * 24 + 4 > buf.len() {
                    break;
                }
                let dn = rd_u32(&buf, 8 + i * 24);
                if let Some(d) = out.iter_mut().find(|d| d.n == dn) {
                    if !d.letters.contains(&l) {
                        d.letters.push(l.clone());
                    }
                }
            }
        }
        unsafe {
            let _ = CloseHandle(h);
        }
    }
    out
}

#[allow(clippy::type_complexity)] // the nested type is the stored shape; an alias would only move it
fn apply_links(out: &mut [DiskId], links: &HashMap<u32, (String, String, Option<(u16, u16)>)>) {
    for d in out {
        if let Some((link, proto, usb_vid_pid)) = links.get(&d.n) {
            d.link = link.clone();
            d.protocol = proto.clone();
            d.usb_vid_pid = *usb_vid_pid;
        }
        if d.protocol.is_empty() && !d.bus.is_empty() {
            d.protocol = d.bus.clone();
        }
    }
}

pub fn identify() -> Vec<DiskId> {
    let mut out = identify_fast();
    let links = query_disk_links();
    apply_links(&mut out, &links);
    crate::drive_query::keep_drivers(&out.iter().map(|d| d.n).collect::<Vec<_>>());
    for disk in &mut out {
        // Only a USB disk can be another one under the same listing: it is asked how it is plugged in.
        let plugged = if disk.bus == "USB" { crate::drive_query::plugged_of(disk.n) } else { String::new() };
        let seen = crate::drive_query::listing_key(&disk.model, &disk.serial, &disk.bus, disk.size, &plugged);
        let Some(driver) = crate::drive_query::driver_of(disk.n, &seen) else { continue };
        (disk.link, disk.protocol) = crate::drive_query::labels_behind_driver(&disk.bus, &driver, &disk.link, &disk.protocol);
        disk.driver = Some(driver);
    }
    out
}

/// Query a Windows USB hub for the negotiated link speed on `port` (1-based) using
/// `IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX` and `..._EX_V2`.
fn query_usb_hub_speed(hub_instance_id: &str, port: u32, ctx: &str) -> Option<String> {
    if hub_instance_id.is_empty() || port == 0 {
        return None;
    }
    const IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX: u32 = 0x0022_0448;
    const IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX_V2: u32 = 0x0022_045C;
    let path = format!(
        "\\\\?\\{}#{{f18a0e88-c30c-11d0-8815-00a0c906bed8}}",
        hub_instance_id.replace('\\', "#")
    );
    let h = open_dev(&path, GENERIC_WRITE).or_else(|| open_dev(&path, 0))?;

    // 1. V2 query: USB_NODE_CONNECTION_INFORMATION_EX_V2 (16 bytes)
    let mut v2_in = [0u8; 16];
    v2_in[0..4].copy_from_slice(&port.to_le_bytes());
    v2_in[4..8].copy_from_slice(&16u32.to_le_bytes());
    v2_in[8..12].copy_from_slice(&0x07u32.to_le_bytes());
    let mut v2_out = v2_in;
    let ok_v2 = ioctl(h, IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX_V2, &v2_in, &mut v2_out)
        .filter(|&n| n >= 16)
        .is_some();

    // 2. EX query: USB_NODE_CONNECTION_INFORMATION_EX (Speed byte at offset 23)
    let mut ex_in = [0u8; 64];
    ex_in[0..4].copy_from_slice(&port.to_le_bytes());
    let mut ex_out = ex_in;
    let ok_ex = ioctl(h, IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX, &ex_in, &mut ex_out)
        .filter(|&n| n >= 24)
        .is_some();
    unsafe { let _ = CloseHandle(h); }

    let flags = if ok_v2 { rd_u32(&v2_out, 12) } else { 0 };
    let ss_cap = (flags & 1) != 0;
    let ss_op = (flags & 2) != 0;
    let ssp_cap = (flags & 4) != 0;
    let ssp_op = (flags & 8) != 0;

    if ssp_op {
        if ctx.contains("20g") || ctx.contains("2x2") {
            return Some("USB 20 Gbps".into());
        }
        return Some("USB 10 Gbps".into());
    }
    if ss_op || (ok_ex && ex_out[23] == 3) {
        return Some(if ssp_cap {
            "USB 5 Gbps (max 10 Gbps)".into()
        } else {
            "USB 5 Gbps".into()
        });
    }
    if ok_ex {
        let base = match ex_out[23] {
            2 => "USB 480 Mbps",
            1 => "USB 12 Mbps",
            0 => "USB 1.5 Mbps",
            _ => return None,
        };
        if ssp_cap {
            return Some(format!("{base} (max 10 Gbps)"));
        }
        if ss_cap {
            return Some(format!("{base} (max 5 Gbps)"));
        }
        return Some(base.into());
    }
    None
}

/// Fast native Win32 PnP query (SetupAPI + CfgMgr32, <5 ms, zero PowerShell) for PCIe link speed/width,
/// USB/Thunderbolt speed, and transport protocol per disk.
#[allow(clippy::type_complexity)] // the nested type is the stored shape; an alias would only move it
fn query_disk_links() -> HashMap<u32, (String, String, Option<(u16, u16)>)> {
    use windows::Win32::Devices::DeviceAndDriverInstallation::{
        CM_Get_DevNode_PropertyW, CM_Get_Device_IDW, CM_Get_Parent, CR_SUCCESS, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT,
        SP_DEVICE_INTERFACE_DATA, SP_DEVINFO_DATA, SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces,
        SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
    };
    use windows::Win32::Devices::Properties::{
        DEVPKEY_Device_Address, DEVPKEY_Device_DeviceDesc, DEVPKEY_Device_FriendlyName, DEVPKEY_Device_Service,
        DEVPROPKEY, DEVPROPTYPE,
    };

    const PCI_FMTID: windows::core::GUID = windows::core::GUID::from_u128(0x3ab22e31_8264_4b4e_9af5_a8d2d8e33e62);
    // Numbers from pciprop.h. 7 and 8 are the payload sizes, not the link.
    const DEVPKEY_PCI_MAX_LINK_SPEED: DEVPROPKEY = DEVPROPKEY { fmtid: PCI_FMTID, pid: 11 };
    const DEVPKEY_PCI_MAX_LINK_WIDTH: DEVPROPKEY = DEVPROPKEY { fmtid: PCI_FMTID, pid: 12 };
    const DEVPKEY_PCI_CURRENT_LINK_SPEED: DEVPROPKEY = DEVPROPKEY { fmtid: PCI_FMTID, pid: 9 };
    const DEVPKEY_PCI_CURRENT_LINK_WIDTH: DEVPROPKEY = DEVPROPKEY { fmtid: PCI_FMTID, pid: 10 };

    const GUID_DEVINTERFACE_DISK: windows::core::GUID = windows::core::GUID::from_u128(0x53f56307_b6bf_11d0_94f2_00a0c91efb8b);
    const IOCTL_STORAGE_GET_DEVICE_NUMBER: u32 = 0x002D_1080;

    fn prop_u32(dev_inst: u32, key: &DEVPROPKEY) -> Option<u32> {
        let mut ptype = DEVPROPTYPE(0);
        let mut val = [0u8; 8];
        let mut len = val.len() as u32;
        let rc = unsafe { CM_Get_DevNode_PropertyW(dev_inst, key, &mut ptype, Some(val.as_mut_ptr()), &mut len, 0) };
        if rc == CR_SUCCESS && len >= 4 {
            Some(u32::from_le_bytes([val[0], val[1], val[2], val[3]]))
        } else {
            None
        }
    }

    fn prop_str(dev_inst: u32, key: &DEVPROPKEY) -> String {
        let mut ptype = DEVPROPTYPE(0);
        let mut len = 0u32;
        let _ = unsafe { CM_Get_DevNode_PropertyW(dev_inst, key, &mut ptype, None, &mut len, 0) };
        if !(2..=4096).contains(&len) {
            return String::new();
        }
        let mut buf = vec![0u8; len as usize];
        let rc = unsafe { CM_Get_DevNode_PropertyW(dev_inst, key, &mut ptype, Some(buf.as_mut_ptr()), &mut len, 0) };
        if rc != CR_SUCCESS {
            return String::new();
        }
        let words: Vec<u16> = buf[..len as usize]
            .as_chunks::<2>().0.iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&w| w != 0)
            .collect();
        String::from_utf16_lossy(&words)
    }

    fn dev_id(dev_inst: u32) -> String {
        let mut buf = [0u16; 512];
        if unsafe { CM_Get_Device_IDW(dev_inst, &mut buf, 0) } != CR_SUCCESS {
            return String::new();
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end])
    }

    let mut map = HashMap::new();
    let Ok(h_dev) = (unsafe { SetupDiGetClassDevsW(Some(&GUID_DEVINTERFACE_DISK), None, None, DIGCF_PRESENT | DIGCF_DEVICEINTERFACE) }) else {
        return map;
    };

    let mut idx = 0u32;
    loop {
        let mut if_data = SP_DEVICE_INTERFACE_DATA {
            cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
            ..Default::default()
        };
        if unsafe { SetupDiEnumDeviceInterfaces(h_dev, None, &GUID_DEVINTERFACE_DISK, idx, &mut if_data) }.is_err() {
            break;
        }
        idx += 1;

        let mut needed = 0u32;
        let _ = unsafe { SetupDiGetDeviceInterfaceDetailW(h_dev, &if_data, None, 0, Some(&mut needed), None) };
        if !(8..=8192).contains(&needed) {
            continue;
        }
        let mut detail_buf = vec![0u8; needed as usize];
        // On 64-bit Windows SP_DEVICE_INTERFACE_DETAIL_DATA_W.cbSize is 8 bytes (DWORD + WCHAR[1] aligned).
        detail_buf[0..4].copy_from_slice(&(if cfg!(target_pointer_width = "64") { 8u32 } else { 6u32 }).to_le_bytes());
        let mut dev_info = SP_DEVINFO_DATA {
            cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
            ..Default::default()
        };
        if unsafe {
            SetupDiGetDeviceInterfaceDetailW(
                h_dev,
                &if_data,
                Some(detail_buf.as_mut_ptr() as *mut _),
                needed,
                None,
                Some(&mut dev_info),
            )
        }
        .is_err()
        {
            continue;
        }

        let path_w: Vec<u16> = detail_buf[4..needed as usize]
            .as_chunks::<2>().0.iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&w| w != 0)
            .collect();
        let path = String::from_utf16_lossy(&path_w);
        let Some(h) = open_dev(&path, 0) else { continue };
        let mut num_buf = [0u8; 12];
        let disk_num = ioctl(h, IOCTL_STORAGE_GET_DEVICE_NUMBER, &[], &mut num_buf).map(|_| rd_u32(&num_buf, 4));
        unsafe {
            let _ = CloseHandle(h);
        }
        let Some(n) = disk_num else { continue };

        // Ancestor chain from the disk up: index 0 = disk, 1 = parent, and so on, read through MAX_WALK_DEPTH.
        let mut chain = vec![dev_info.DevInst];
        while chain.len() <= crate::probe::usb_bridge::MAX_WALK_DEPTH {
            let mut up = 0u32;
            let cur = chain[chain.len() - 1];
            if unsafe { CM_Get_Parent(&mut up, cur, 0) } != CR_SUCCESS || up == 0 {
                break;
            }
            chain.push(up);
        }
        let Some(&parent) = chain.get(1) else { continue };
        let has_gp = chain.len() > 2;
        let gp = chain.get(2).copied().unwrap_or(0);
        let has_ggp = chain.len() > 3;
        let ggp = chain.get(3).copied().unwrap_or(0);

        let svc = prop_str(parent, &DEVPKEY_Device_Service).trim().to_string();
        let svc_l = svc.to_ascii_lowercase();
        let gp_id = if has_gp { dev_id(gp) } else { String::new() };
        let port = prop_u32(parent, &DEVPKEY_Device_Address).unwrap_or(0);
        let pname = format!("{} {}", prop_str(parent, &DEVPKEY_Device_FriendlyName), prop_str(parent, &DEVPKEY_Device_DeviceDesc));
        let gpname = format!(
            "{} {} {}",
            if has_gp { prop_str(gp, &DEVPKEY_Device_FriendlyName) } else { String::new() },
            if has_gp { prop_str(gp, &DEVPKEY_Device_DeviceDesc) } else { String::new() },
            if has_ggp { prop_str(ggp, &DEVPKEY_Device_FriendlyName) } else { String::new() }
        );
        let ctx = format!("{pname} {gpname}").to_ascii_lowercase();

        let cur_s = prop_u32(parent, &DEVPKEY_PCI_CURRENT_LINK_SPEED).unwrap_or(0) as u64;
        let cur_w = prop_u32(parent, &DEVPKEY_PCI_CURRENT_LINK_WIDTH).unwrap_or(0) as u64;
        let max_s = prop_u32(parent, &DEVPKEY_PCI_MAX_LINK_SPEED).unwrap_or(0) as u64;
        let max_w = prop_u32(parent, &DEVPKEY_PCI_MAX_LINK_WIDTH).unwrap_or(0) as u64;

        let is_tb = ctx.contains("thunderbolt") || ctx.contains("usb4") || svc_l.contains("nhi");
        let link = if cur_s > 0 && cur_w > 0 {
            let cur = format!("PCIe {cur_s}.0 ×{cur_w}");
            if max_s > 0 && max_w > 0 && (cur_s < max_s || cur_w < max_w) {
                format!("{cur} (max {max_s}.0 ×{max_w})")
            } else if is_tb {
                format!("Thunderbolt / {cur}")
            } else {
                cur
            }
        } else if is_tb {
            if ctx.contains("usb4") { "USB4 (40 Gbps)".into() } else { "Thunderbolt".into() }
        } else if svc_l == "uaspstor" || svc_l == "usbstor" || ctx.contains("usb") {
            if let Some(usb_spd) = query_usb_hub_speed(&gp_id, port, &ctx) {
                usb_spd
            } else if ctx.contains("20g") || ctx.contains("3.2 gen 2x2") {
                "USB 20 Gbps".into()
            } else if ctx.contains("10g") || ctx.contains("3.2") || ctx.contains("3.1") {
                "USB 10 Gbps".into()
            } else if ctx.contains("3.0") || ctx.contains("superspeed") || ctx.contains("xhci") {
                "USB 5 Gbps".into()
            } else {
                "USB".into()
            }
        } else if svc_l == "storahci" || svc_l.starts_with("iastor") || svc_l.contains("sata") {
            "SATA".into()
        } else if svc_l == "vhdmp" {
            "Virtual Disk".into()
        } else {
            String::new()
        };

        let proto = if svc_l == "stornvme" || svc_l == "nvmedisk" || svc_l.contains("nvme") {
            format!("NVMe ({svc})")
        } else if svc_l == "storahci" {
            "AHCI (storahci)".into()
        } else if svc_l.starts_with("iastor") {
            format!("AHCI/RAID ({svc})")
        } else if svc_l == "uaspstor" {
            "USB UASP".into()
        } else if svc_l == "usbstor" {
            "USB Mass Storage".into()
        } else if svc_l == "vhdmp" {
            "VHDX / Virtual".into()
        } else if !svc.is_empty() {
            svc
        } else {
            String::new()
        };
        // First USB-NVMe bridge in the probe table on the walk (disk outward, through MAX_WALK_DEPTH).
        let id_strings: Vec<String> = chain.iter().map(|&d| dev_id(d)).collect();
        let id_refs: Vec<&str> = id_strings.iter().map(String::as_str).collect();
        let usb_vid_pid = crate::probe::usb_bridge::find_bridge_in_ancestors(&id_refs).map(|(_, vid, pid)| (vid, pid));
        map.insert(n, (link, proto, usb_vid_pid));
    }

    unsafe {
        let _ = SetupDiDestroyDeviceInfoList(h_dev);
    }
    map
}

/// Universal Windows storage temperature IOCTL (`StorageDeviceTemperatureProperty` = 52).
/// Works across NVMe, SATA, SAS, and USB UASP enclosures when supported by the controller/bridge.
pub fn disk_temp_ioctl(n: u32) -> Option<f64> {
    let h = open_dev(&format!("\\\\.\\PhysicalDrive{n}"), GENERIC_READ | GENERIC_WRITE)
        .or_else(|| open_dev(&format!("\\\\.\\PhysicalDrive{n}"), GENERIC_READ))
        .or_else(|| open_dev(&format!("\\\\.\\PhysicalDrive{n}"), 0))?;
    let mut q = [0u8; 12];
    q[0..4].copy_from_slice(&52u32.to_le_bytes()); // StorageDeviceTemperatureProperty
    let mut out = [0u8; 512];
    let got = ioctl(h, IOCTL_STORAGE_QUERY_PROPERTY, &q, &mut out);
    unsafe {
        let _ = CloseHandle(h);
    }
    let len = got?;
    parse_temp_descriptor(&out[..len.min(out.len())])
}

/// First plausible temperature (°C) in a STORAGE_TEMPERATURE_DATA_DESCRIPTOR (winioctl.h):
///  0: Version (u32), 4: Size (u32), 8: CriticalTemperature (i16), 10: WarningTemperature (i16),
/// 12: InfoCount (u16), 14: Reserved0 [u8; 2], 16: Reserved1 [u32; 2], 24+: STORAGE_TEMPERATURE_INFO[InfoCount]
/// STORAGE_TEMPERATURE_INFO (16 bytes): 0: Index (u16), 2: Temperature (i16, °C), 4: OverThreshold, 6: UnderThreshold, ...
fn parse_temp_descriptor(out: &[u8]) -> Option<f64> {
    const FIRST_INFO: usize = 24;
    const INFO_SIZE: usize = 16;
    if out.len() < FIRST_INFO + INFO_SIZE {
        return None;
    }
    let count = u16::from_le_bytes([out[12], out[13]]) as usize;
    for i in 0..count.min(8) {
        let off = FIRST_INFO + i * INFO_SIZE;
        if off + 4 > out.len() {
            break;
        }
        let temp = i16::from_le_bytes([out[off + 2], out[off + 3]]) as f64;
        if temp > 0.0 && temp < 150.0 {
            return Some(temp);
        }
    }
    None
}

/// The PowerShell that reads Windows' reliability counters of the disks `which` lets through.
fn reliability_script(which: &str) -> String {
    let script = r#"
$ErrorActionPreference='SilentlyContinue'
$res = @()
Get-PhysicalDisk | Where-Object { WHICH } | ForEach-Object {
  $r = $_ | Get-StorageReliabilityCounter
  if ($r -and ($r.Temperature -gt 0 -or $r.Wear -gt 0 -or $r.PowerOnHours -gt 0)) {
    $res += [PSCustomObject]@{ n=[int]$_.DeviceId; t=[double]($r.Temperature); w=[double]($r.Wear); p=[double]($r.PowerOnHours) }
  }
}
$res | ConvertTo-Json -Compress
"#;
    script.replace("WHICH", which)
}

/// Every disk that is not behind USB and not numbered in `skip`.
fn others_filter(skip: &[u32]) -> String {
    let skip = skip.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
    format!("$_.BusType -ne 'USB' -and @({skip}) -notcontains [int]$_.DeviceId")
}

/// One disk by its number.
fn one_filter(n: u32) -> String {
    format!("[int]$_.DeviceId -eq {n}")
}

/// How long one USB disk's counters may take, the start of PowerShell included.
const USB_COUNTER_LIMIT: Duration = Duration::from_secs(30);

/// Which disks Windows' counters are asked about.
#[derive(Debug, PartialEq)]
struct CounterPlan {
    /// The disks behind no USB adapter, asked together: those to skip. None when none of them needs it.
    others: Option<Vec<u32>>,
    /// The USB disks that need it, each asked on its own.
    usb: Vec<u32>,
}

fn counter_plan(wanted: &[u32], ids: &[DiskId], silent: &dyn Fn(&DiskId) -> bool) -> CounterPlan {
    let needed: Vec<&DiskId> = ids.iter().filter(|d| wanted.contains(&d.n) && !silent(d)).collect();
    let usb = needed.iter().filter(|d| d.bus == "USB").map(|d| d.n).collect();
    let others = needed.iter().any(|d| d.bus != "USB").then(|| ids.iter().filter(|d| d.bus == "USB").map(|d| d.n).collect());
    CounterPlan { others, usb }
}

/// Windows' reliability counters for drives whose IOCTL temperature failed (e.g. SATA and RAID).
fn query_storage_reliability_temps(skip: &[u32]) -> HashMap<u32, (f64, f64, f64)> {
    reliability_counters(&others_filter(skip), std::time::Duration::from_secs(30))
}

/// The same for one USB disk.
fn query_usb_reliability(n: u32) -> HashMap<u32, (f64, f64, f64)> {
    reliability_counters(&one_filter(n), USB_COUNTER_LIMIT)
}

fn reliability_counters(which: &str, limit: std::time::Duration) -> HashMap<u32, (f64, f64, f64)> {
    let script = reliability_script(which);
    let out = crate::winapi::output_within(crate::winapi::powershell().args(["-NoProfile", "-NonInteractive", "-Command", &script]), limit);
    let Some(out) = out else { return HashMap::new() };
    let text = String::from_utf8_lossy(&out.stdout);
    let Ok(val) = serde_json::from_str::<serde_json::Value>(text.trim()) else { return HashMap::new() };
    let items: Vec<&serde_json::Value> = match &val {
        serde_json::Value::Array(a) => a.iter().collect(),
        serde_json::Value::Object(_) => vec![&val],
        _ => Vec::new(),
    };
    let mut map = HashMap::new();
    for it in items {
        let Some(n) = it.get("n").and_then(|v| v.as_u64()).map(|v| v as u32) else { continue };
        let t = it.get("t").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let w = it.get("w").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let p = it.get("p").and_then(|v| v.as_f64()).unwrap_or(0.0);
        if t > 0.0 || w > 0.0 || p > 0.0 {
            map.insert(n, (t, w, p));
        }
    }
    map
}

/// The order of the health questions to one disk. `silent` says whether its USB adapter is to be left alone; it is asked
/// again before every further question, because any answer can have been the slow one.
fn ask_health(silent: &dyn Fn() -> bool, nvme: impl FnOnce() -> Option<Health>, temperature: &dyn Fn() -> Option<f64>, sata: impl FnOnce() -> Option<(f64, f64)>) -> Option<Health> {
    if silent() {
        return None;
    }
    if let Some(mut h) = nvme() {
        if h.temp_c <= 0.0 && !silent() {
            if let Some(t) = temperature() {
                h.temp_c = t;
            }
        }
        return Some(h);
    }
    if silent() {
        return None;
    }
    let (temp_c, power_on_hours) = temperature().map(|t| (t, 0.0)).or_else(|| if silent() { None } else { sata() })?;
    Some(Health { temp_c, used_pct: 0.0, read_bytes: 0.0, written_bytes: 0.0, power_on_hours, spare_pct: 0.0 })
}

/// Whether Windows' own reliability counters are asked about a disk: one that gave no temperature, and never one whose
/// adapter is left alone.
fn asks_windows(health: Option<&Health>, silent: bool) -> bool {
    !silent && health.is_none_or(|h| h.temp_c <= 0.0)
}

/// The reading to show for a disk: the new one, or the earlier one while its adapter is busy with another question.
fn kept_reading(new: Option<Health>, busy: bool, earlier: Option<&Health>) -> Option<Health> {
    new.or_else(|| earlier.filter(|_| busy).cloned())
}

/// Whether the disk's USB adapter was slow or silent.
fn left_alone(id: &DiskId) -> bool {
    id.bus == "USB" && crate::drive_query::adapter_silent(id.n)
}

/// Combined health & temperature probe for any physical drive (NVMe SMART, USB-NVMe SCSI pass-through, or temperature IOCTL).
pub fn disk_health(id: &DiskId) -> Option<Health> {
    let usb = id.bus == "USB";
    ask_health(
        &|| left_alone(id),
        || {
            // Behind a RAID or VMD driver Windows may give the disk another bus name.
            if matches!(id.bus.as_str(), "NVMe" | "RAID" | "SCSI") {
                crate::drive_query::learn_route(id.n);
                nvme_health(id.n)
            } else if usb {
                usb_nvme_health(id.n)
            } else {
                None
            }
        },
        // Windows' temperature query can reach the adapter too, so for a USB disk it is timed like every other question.
        &|| if usb { crate::drive_query::adapter_paced(id.n, || disk_temp_ioctl(id.n)) } else { disk_temp_ioctl(id.n) },
        || matches!(id.bus.as_str(), "SATA" | "ATA" | "RAID" | "USB").then(|| crate::drive_query::sata_health(id.n)).flatten(),
    )
}

/// The six health-strip fields of a SMART / Health log page (02h). The decode is `probe::smart_log::parse_smart_log`
/// (NVMe Base 2.x log page 02h: composite temperature bytes 1-2 in Kelvin, available spare byte 3, percentage used byte 5,
/// data units read/written bytes 32-63 in 1000 x 512-byte units, power on hours bytes 128-143).
fn parse_nvme_smart_log(d: &[u8]) -> Option<Health> {
    let s = crate::probe::smart_log::parse_smart_log(d)?;
    let temp_c = if s.composite_temp_k > 0 { s.composite_temp_k as f64 - 273.15 } else { 0.0 };
    if temp_c < -50.0 || temp_c > 150.0 {
        return None;
    }
    let bytes = |units: u128| crate::probe::smart_log::data_units_to_bytes(units) as f64;
    Some(Health {
        temp_c,
        spare_pct: s.available_spare as f64,
        used_pct: s.percentage_used as f64,
        read_bytes: bytes(s.data_units_read),
        written_bytes: bytes(s.data_units_written),
        power_on_hours: s.power_on_hours as f64,
    })
}

fn scsi_pass_through_in(h: HANDLE, cdb: &[u8; 16], data: &mut [u8]) -> bool {
    const IOCTL_SCSI_PASS_THROUGH_DIRECT: u32 = 0x0004_D014;
    const SCSI_IOCTL_DATA_IN: u8 = 1;
    #[repr(C)]
    struct ScsiPassThroughDirect {
        length: u16,
        scsi_status: u8,
        path_id: u8,
        target_id: u8,
        lun: u8,
        cdb_length: u8,
        sense_info_length: u8,
        data_in: u8,
        data_transfer_length: u32,
        time_out_value: u32,
        data_buffer: *mut std::ffi::c_void,
        sense_info_offset: u32,
        cdb: [u8; 16],
    }
    #[repr(C)]
    struct SptdBuf {
        spt: ScsiPassThroughDirect,
        sense: [u8; 32],
    }
    let spt_len = std::mem::size_of::<ScsiPassThroughDirect>();
    let mut buf = SptdBuf {
        spt: ScsiPassThroughDirect {
            length: spt_len as u16,
            scsi_status: 0,
            path_id: 0,
            target_id: 0,
            lun: 0,
            cdb_length: 16,
            sense_info_length: 32,
            data_in: SCSI_IOCTL_DATA_IN,
            data_transfer_length: data.len() as u32,
            time_out_value: 5,
            data_buffer: data.as_mut_ptr() as *mut std::ffi::c_void,
            sense_info_offset: spt_len as u32,
            cdb: *cdb,
        },
        sense: [0u8; 32],
    };
    let mut returned = 0u32;
    let total = std::mem::size_of::<SptdBuf>() as u32;
    let ok = unsafe {
        DeviceIoControl(
            h,
            IOCTL_SCSI_PASS_THROUGH_DIRECT,
            Some(&buf as *const _ as *const _),
            total,
            Some(&mut buf as *mut _ as *mut _),
            total,
            Some(&mut returned),
            None,
        )
    }
    .is_ok();
    // A short answer is no answer: what did not come would read as zeros.
    ok && buf.spt.scsi_status == 0 && buf.spt.data_transfer_length as usize >= data.len()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UsbNvmeBridge {
    Realtek,
    Asmedia,
}

impl UsbNvmeBridge {
    /// Whether the vendor CDB was confirmed on real hardware here. Only the Realtek RTL9210 was.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn verified_on_hardware(self) -> bool {
        matches!(self, UsbNvmeBridge::Realtek)
    }
}

/// Protocol kind for a VID:PID from the probe table (`probe::usb_bridge`). JMicron rows map to None: no vendor
/// passthrough is implemented for them. Unlisted IDs (card readers, SATA bridges, hubs) map to None too.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn usb_nvme_bridge_for_vid_pid(vid: u16, pid: u16) -> Option<UsbNvmeBridge> {
    use crate::probe::usb_bridge::BridgeKind;
    match crate::probe::usb_bridge::lookup(vid, pid)?.kind {
        BridgeKind::Realtek => Some(UsbNvmeBridge::Realtek),
        BridgeKind::Asmedia => Some(UsbNvmeBridge::Asmedia),
        BridgeKind::JMicron => None,
    }
}

/// Extracts `(VID, PID)` from a Windows USB PnP instance ID (e.g. `USB\VID_0BDA&PID_9210\...`).
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn parse_usb_vid_pid(pnp_id: &str) -> Option<(u16, u16)> {
    let upper = pnp_id.to_ascii_uppercase();
    if !upper.starts_with("USB\\") {
        return None;
    }
    let parse_hex4 = |tag: &str| -> Option<u16> {
        let idx = upper.find(tag)? + tag.len();
        let hex = upper.get(idx..idx + 4)?;
        if hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            u16::from_str_radix(hex, 16).ok()
        } else {
            None
        }
    };
    Some((parse_hex4("VID_")?, parse_hex4("PID_")?))
}

pub(crate) fn usb_nvme_cdb_for_bridge(bridge: UsbNvmeBridge, data_len: u16) -> [u8; 16] {
    let mut cdb = [0u8; 16];
    match bridge {
        UsbNvmeBridge::Realtek => {
            // Realtek RTL9210 (0xE4): size LE at [1..3], NVMe opcode 0x02 at [3], log page 0x02 at [4].
            // Source: the same pass-through smartctl sends with -d sntrealtek (smartmontools).
            cdb[0] = 0xE4;
            cdb[1..3].copy_from_slice(&data_len.to_le_bytes());
            cdb[3] = 0x02;
            cdb[4] = 0x02;
        }
        UsbNvmeBridge::Asmedia => {
            // ASMedia ASM2362 (0xE6): NVMe opcode 0x02 at [1], log page 0x02 at [3], cdw10_hi (127 dwords) at [6..8].
            cdb[0] = 0xE6;
            cdb[1] = 0x02;
            cdb[3] = 0x02;
            cdb[6] = 0x00;
            cdb[7] = 0x7F;
        }
    }
    cdb
}

/// The bridge a vendor CDB may be sent to, decided by `probe::usb_bridge::bridge_to_use`: a row not verified on
/// hardware (everything but the RTL9210) is refused unless `allow_unverified` is set; JMicron is always refused.
/// The other bridges are read through `drive_query`, which checks the drive's own page first and marks the route
/// experimental.
pub(crate) fn usb_nvme_bridge_to_use(vid: u16, pid: u16, allow_unverified: bool) -> Option<UsbNvmeBridge> {
    use crate::probe::usb_bridge::BridgeKind;
    match crate::probe::usb_bridge::bridge_to_use(vid, pid, allow_unverified)? {
        BridgeKind::Realtek => Some(UsbNvmeBridge::Realtek),
        BridgeKind::Asmedia => Some(UsbNvmeBridge::Asmedia),
        BridgeKind::JMicron => None,
    }
}

/// The health log sent by hand to the adapter that is on the disk now: its own USB number picks the command, and it goes
/// out only when the handle still leads to that adapter. `adapter` is None for a disk without a listed one.
fn adapter_health<H>(
    adapter: Option<(u16, u16)>,
    routed: impl FnOnce() -> Option<Health>,
    open: impl FnOnce() -> Option<H>,
    still_there: impl FnOnce() -> bool,
    send: impl FnOnce(H, UsbNvmeBridge) -> Option<Health>,
) -> Option<Health> {
    let (vid, pid) = adapter?;
    crate::probe::usb_bridge::lookup(vid, pid)?;
    let Some(bridge) = usb_nvme_bridge_to_use(vid, pid, false) else { return routed() };
    let handle = open()?;
    if !still_there() {
        return None;
    }
    send(handle, bridge)
}

/// NVMe SMART / health log (log page 2) tunneled over the Realtek RTL9210 USB-NVMe bridge (the only hardware-verified one).
fn usb_nvme_health(n: u32) -> Option<Health> {
    let drive = crate::drive_query::open(n).ok()?;
    adapter_health(
        drive.driver.usb,
        || {
            let (_, page) = crate::drive_query::read(n, drive_routes::Command::Log { id: 2, length: 512 }).ok()?;
            parse_nvme_smart_log(&page)
        },
        || open_dev(&format!("\\\\.\\PhysicalDrive{n}"), GENERIC_READ | GENERIC_WRITE).map(OwnedDevice),
        || drive.still_there(),
        |handle, bridge| {
            let mut data = [0u8; 512];
            let cdb = usb_nvme_cdb_for_bridge(bridge, data.len() as u16);
            // The same rule as for the other adapter reads: its turn, and nothing more to a slow or silent adapter.
            drive_routes::bridge::paced(&drive.driver, || scsi_pass_through_in(handle.0, &cdb, &mut data).then_some(()).ok_or(drive_routes::Failure::Refused)).ok()?;
            parse_nvme_smart_log(&data)
        },
    )
}

/// A device handle, closed when dropped.
struct OwnedDevice(HANDLE);
impl Drop for OwnedDevice {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful open and is closed only here.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// NVMe SMART / health log (log page 2) through the storage protocol pass-through query.
pub fn nvme_health(n: u32) -> Option<Health> {
    let page = nvme_log02_raw(n)?;
    parse_nvme_smart_log(&page)
}

/// The raw log page 02h of `PhysicalDrive<n>` (storage protocol query, read-only handle), or None when the drive does
/// not answer (not NVMe, no access, link gone). The caller's parser decides what it means.
pub fn nvme_log02_raw(n: u32) -> Option<Vec<u8>> {
    nvme_protocol_query(n, 2, 2, 512, 192, 0)
}

/// The raw Identify Controller data (4096 bytes; CTRATT is bytes 99:96).
pub fn nvme_identify_raw(n: u32) -> Option<Vec<u8>> {
    nvme_protocol_query(n, 1, 1, 4096, 100, 0)
}

/// Any NVMe log page by id (Get Log Page, read-only); `lsi` is the Log Specific Identifier (an Endurance Group id for 09h).
pub fn nvme_log_raw(n: u32, log_id: u32, lsi: u32, len: usize, min_len: usize) -> Option<Vec<u8>> {
    nvme_protocol_query(n, 2, log_id, len, min_len, lsi)
}

/// The NVMe Identify Controller data (serial number, model, firmware revision), used to confirm that the probed device identity is stable.
pub fn nvme_identify_controller(n: u32) -> Option<(String, String, String)> {
    let d = nvme_protocol_query(n, 1, 1, 4096, 72, 0)?;
    let t = |a: usize, b: usize| String::from_utf8_lossy(&d[a..b]).trim_matches(|c: char| c == ' ' || c == '\0').to_string();
    let sn = t(4, 24);
    (!sn.is_empty()).then(|| (sn, t(24, 64), t(64, 72)))
}

/// One storage-protocol query on `PhysicalDrive<n>` (NVMe): `data_type` 1 = Identify, 2 = log page; `value` is the CNS or
/// the log page id. The handle is opened with no access rights, then read-only, never for write.
fn nvme_protocol_query(n: u32, data_type: u32, value: u32, len: usize, min_len: usize, lsi: u32) -> Option<Vec<u8>> {
    use drive_routes::Command;
    let routed = |command| crate::drive_query::read(n, command).ok().map(|(_, page)| page).filter(|page| page.len() >= min_len);
    // Intel's RST driver answers Windows' Identify query with the namespace page, so that page always takes the checked route.
    if data_type == 1 && value == 1 {
        return routed(Command::IdentifyController);
    }
    windows_query(n, data_type, value, len, min_len, lsi).or_else(|| match u8::try_from(value) {
        Ok(id) if data_type == 2 && lsi == 0 && len <= 4096 && len.is_multiple_of(4) => routed(Command::Log { id, length: len }),
        _ => None,
    })
}

/// Windows' own query for the disk, sent as it is.
fn windows_query(n: u32, data_type: u32, value: u32, len: usize, min_len: usize, lsi: u32) -> Option<Vec<u8>> {
    let path = format!("\\\\.\\PhysicalDrive{n}");
    let h = open_dev(&path, 0).or_else(|| open_dev(&path, GENERIC_READ))?;
    // STORAGE_PROPERTY_QUERY header (PropertyId = StorageDeviceProtocolSpecificProperty 50, QueryType 0),
    // then STORAGE_PROTOCOL_SPECIFIC_DATA (40 bytes), then the data.
    let spd = 40usize;
    let mut q = vec![0u8; 8 + spd + len];
    q[0..4].copy_from_slice(&50u32.to_le_bytes());
    let w = |q: &mut Vec<u8>, at: usize, v: u32| q[8 + at..8 + at + 4].copy_from_slice(&v.to_le_bytes());
    w(&mut q, 0, 3); // ProtocolTypeNvme
    w(&mut q, 4, data_type);
    w(&mut q, 8, value);
    w(&mut q, 12, 0);
    w(&mut q, 16, spd as u32); // ProtocolDataOffset
    w(&mut q, 20, len as u32); // ProtocolDataLength
    // ProtocolDataRequestSubValue3 (offset 32) carries the Log Specific Identifier of a Get Log Page request.
    w(&mut q, 32, lsi);
    // ProtocolDataRequestSubValue4 (offset 36) bit 0 RetainAsynEvent: a log read clears no asynchronous event.
    if data_type == 2 {
        w(&mut q, 36, 1);
    }
    let mut out = vec![0u8; q.len()];
    let got = crate::drive_query::usb_paced(n, || ioctl(h, IOCTL_STORAGE_QUERY_PROPERTY, &q, &mut out));
    unsafe {
        let _ = CloseHandle(h);
    }
    got?;
    // STORAGE_PROTOCOL_DATA_DESCRIPTOR { Version, Size, STORAGE_PROTOCOL_SPECIFIC_DATA }
    let off = rd_u32(&out, 8 + 16) as usize;
    let dlen = rd_u32(&out, 8 + 20) as usize;
    let base = 8 + off;
    if dlen < min_len || base + min_len > out.len() {
        return None;
    }
    Some(out[base..(base + dlen).min(out.len())].to_vec())
}

// ---------------------------------------------------------------- PhysicalDisk counters (PDH)

use windows::Win32::System::Performance::{PdhAddEnglishCounterW, PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhOpenQueryW, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE};

struct Pdh {
    q: isize,
    qd: isize,
    idle: isize,
    split: isize,
}

impl Pdh {
    fn open() -> Option<Pdh> {
        unsafe {
            let mut q = 0isize;
            if PdhOpenQueryW(PCWSTR::null(), 0, &mut q) != 0 {
                return None;
            }
            let add = |path: &str| {
                let mut c = 0isize;
                let s = HSTRING::from(path);
                if PdhAddEnglishCounterW(q, &s, 0, &mut c) == 0 {
                    Some(c)
                } else {
                    None
                }
            };
            let qd = add("\\PhysicalDisk(*)\\Current Disk Queue Length")?;
            let idle = add("\\PhysicalDisk(*)\\% Idle Time")?;
            let split = add("\\PhysicalDisk(*)\\Split IO/Sec")?;
            let _ = PdhCollectQueryData(q);
            Some(Pdh { q, qd, idle, split })
        }
    }

    fn parse_items(buf: &[u64], reported_size: u32, count: u32) -> HashMap<u32, f64> {
        let mut out = HashMap::new();
        for (name, val) in crate::sysmon::parse_pdh_counter_array(buf, reported_size, count) {
            // Instances look like "0 C:" or "1 D: E:"; "_Total" is skipped.
            if let Some(n) = name.split_whitespace().next().and_then(|s| s.parse::<u32>().ok()) {
                out.insert(n, val);
            }
        }
        out
    }

    fn read(c: isize) -> HashMap<u32, f64> {
        unsafe {
            let mut size = 0u32;
            let mut count = 0u32;
            let _ = PdhGetFormattedCounterArrayW(c, PDH_FMT_DOUBLE, &mut size, &mut count, None);
            let Some(words) = crate::sysmon::pdh_alloc_words(size) else {
                return HashMap::new();
            };
            let mut buf = vec![0u64; words];
            let mut cap = (buf.len() * 8) as u32;
            let items = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
            if PdhGetFormattedCounterArrayW(c, PDH_FMT_DOUBLE, &mut cap, &mut count, Some(items)) != 0 {
                return HashMap::new();
            }
            Self::parse_items(&buf, cap, count)
        }
    }

    fn sample(&mut self) -> HashMap<u32, (f64, f64, f64)> {
        unsafe {
            let _ = PdhCollectQueryData(self.q);
        }
        let qd = Self::read(self.qd);
        let idle = Self::read(self.idle);
        let split = Self::read(self.split);
        let mut out = HashMap::new();
        for (n, v) in &qd {
            out.insert(*n, (*v, idle.get(n).copied().unwrap_or(100.0), split.get(n).copied().unwrap_or(0.0)));
        }
        out
    }
}

unsafe impl Send for Pdh {}

// ---------------------------------------------------------------- tests

#[cfg(test)]
mod temp_tests {
    use super::parse_temp_descriptor;

    /// A descriptor laid out as winioctl.h defines it: header 24 bytes, then 16-byte STORAGE_TEMPERATURE_INFO entries.
    fn descriptor(temps: &[i16]) -> Vec<u8> {
        let mut b = vec![0u8; 24 + temps.len() * 16];
        let size = (b.len() as u32).to_le_bytes();
        b[0..4].copy_from_slice(&size);
        b[4..8].copy_from_slice(&size);
        b[8..10].copy_from_slice(&85i16.to_le_bytes()); // critical
        b[10..12].copy_from_slice(&70i16.to_le_bytes()); // warning
        b[12..14].copy_from_slice(&(temps.len() as u16).to_le_bytes());
        for (i, t) in temps.iter().enumerate() {
            let off = 24 + i * 16;
            b[off..off + 2].copy_from_slice(&(i as u16).to_le_bytes());
            b[off + 2..off + 4].copy_from_slice(&t.to_le_bytes());
            b[off + 4] = 1; // OverThreshold: true, so a wrong offset would read garbage
        }
        b
    }

    #[test]
    fn reads_temperature_at_offset_24() {
        assert_eq!(parse_temp_descriptor(&descriptor(&[41])), Some(41.0));
        assert_eq!(parse_temp_descriptor(&descriptor(&[0, 37])), Some(37.0), "skips an empty first sensor");
        assert_eq!(parse_temp_descriptor(&descriptor(&[])), None);
        assert_eq!(parse_temp_descriptor(&descriptor(&[-5])), None);
        assert_eq!(parse_temp_descriptor(&[0u8; 20]), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agg() -> Arc<DiskAgg> {
        DiskAgg::new(Names { lookup: Box::new(|_| None), learn: Box::new(|_, _| {}) })
    }
    const S: u64 = 13_000_000_000 * TICKS; // some second, in FILETIME ticks

    /// A STORAGE_DEVICE_DESCRIPTOR as a device returns it (offsets per winioctl.h), strings after the fixed part.
    fn descriptor(vendor: &str, product: &str, rev: &str, serial: &str, bus: u32) -> Vec<u8> {
        let mut b = vec![0u8; 40];
        let put = |s: &str, at: usize, b: &mut Vec<u8>| {
            if s.is_empty() {
                return;
            }
            let off = b.len() as u32;
            b.extend_from_slice(s.as_bytes());
            b.push(0);
            b[at..at + 4].copy_from_slice(&off.to_le_bytes());
        };
        put(vendor, 12, &mut b);
        put(product, 16, &mut b);
        put(rev, 20, &mut b);
        put(serial, 24, &mut b);
        b[28..32].copy_from_slice(&bus.to_le_bytes());
        b
    }

    #[test]
    fn late_completions_are_counted() {
        let a = agg();
        a.complete(1, S + 5 * TICKS, 0, 4096, 0, 50.0, 0, 1, 1);
        assert_eq!(a.late_drops(), 0);
        // A completion for a second that has already closed is dropped from the counts, and now counted.
        a.complete(1, S, 0, 4096, 0, 50.0, 0, 1, 1);
        a.complete(1, S + TICKS, 1, 4096, 0, 50.0, 0, 1, 1);
        assert_eq!(a.late_drops(), 2);
        a.complete(1, S + 5 * TICKS, 0, 4096, 0, 50.0, 0, 1, 1);
        assert_eq!(a.late_drops(), 2, "on-time completions do not count");
    }

    #[test]
    fn device_descriptor_parsing_is_bounds_checked() {
        let b = descriptor("", "MapIO Test SSD", "TEST1.0", "FIXTURE-RAW-SERIAL-01.", 17);
        let id = parse_device_descriptor(&b, b.len());
        assert_eq!(id, DriveIdent { model: "MapIO Test SSD".into(), revision: "TEST1.0".into(), serial: "FIXTURE-RAW-SERIAL-01.".into(), bus: "NVMe".into() });
        // Strings past what the IOCTL returned read as empty; a short answer has no bus.
        let cut = parse_device_descriptor(&b, 40 + "MapIO Test SSD".len() + 1); // up to and including the product string's NUL
        assert_eq!((cut.model.as_str(), cut.revision.as_str(), cut.bus.as_str()), ("MapIO Test SSD", "", "NVMe"));
        assert_eq!(parse_device_descriptor(&b, 20), DriveIdent::default());
        // Hostile offsets.
        let mut bad = b.clone();
        bad[20..24].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(parse_device_descriptor(&bad, bad.len()).revision, "");
    }

    #[test]
    fn volume_extents_give_one_disk_or_none() {
        let mut b = vec![0u8; 32];
        b[0..4].copy_from_slice(&1u32.to_le_bytes());
        b[8..12].copy_from_slice(&3u32.to_le_bytes());
        assert_eq!(single_extent_disk(&b, 32), Some(3));
        assert_eq!(single_extent_disk(&b, 31), None, "short answer");
        b[0..4].copy_from_slice(&2u32.to_le_bytes());
        assert_eq!(single_extent_disk(&b, 32), None, "a spanned volume");
        b[0..4].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(single_extent_disk(&b, 32), None);
        assert_eq!(identity_for_letter("not a drive"), None);
    }

    #[test]
    fn queue_depth_from_response_windows() {
        let a = agg();
        // 4 requests all started at S; they finish at 250, 500, 750, 1000 ms: in flight 4,3,2,1 for a
        // quarter second each, so the average depth over the second is 2.5 and the peak 4.
        for i in 0..4u64 {
            let end = S + (i + 1) * TICKS / 4;
            let lat_us = ((end - S) / 10) as f64;
            a.complete(0, end.min(S + TICKS - 1), 0, 4096, i * 4096, lat_us, 0, 1, 0);
        }
        a.complete(0, S + 2 * TICKS + 1, 0, 4096, 1 << 40, 10.0, 0, 1, 0); // closes second S (grace 1 s)
        let h = a.inner.lock().hist.get(&0).cloned().unwrap();
        let s = h.iter().find(|x| x.t == S / TICKS - EPOCH_1601).unwrap().clone();
        assert!((s.qd_avg - 2.5).abs() < 0.01, "avg {}", s.qd_avg);
        assert_eq!(s.qd_peak, 4.0);
        assert_eq!(s.r_iops, 4.0);
        assert_eq!(s.seq_pct, 75.0, "3 of 4 continue the previous request");
        assert!((s.busy - 100.0).abs() < 0.01, "busy the whole second: {}", s.busy);
    }

    #[test]
    fn busy_is_union_of_windows() {
        assert_eq!(covered(&[(0, 10), (5, 15), (20, 30)]), 25);
        assert_eq!(covered(&[]), 0);
    }

    #[test]
    fn request_spanning_a_second_counts_in_both() {
        let a = agg();
        // One request from S+0.5 s to S+1.5 s: depth 0.5 in each second.
        a.complete(0, S + TICKS + TICKS / 2, 1, 512, 0, 1_000_000.0, 0, 1, 0);
        a.complete(0, S + 3 * TICKS + 1, 1, 512, 0, 1.0, 0, 1, 0);
        let h = a.inner.lock().hist.get(&0).cloned().unwrap();
        let first = h.iter().find(|x| x.t == S / TICKS - EPOCH_1601).unwrap();
        let second = h.iter().find(|x| x.t == S / TICKS - EPOCH_1601 + 1).unwrap();
        assert!((first.qd_avg - 0.5).abs() < 0.01, "first {}", first.qd_avg);
        assert!((second.qd_avg - 0.5).abs() < 0.01, "second {}", second.qd_avg);
        assert_eq!(second.w_iops, 1.0, "counted once, in the second it completed");
    }

    #[test]
    fn overlap_peak() {
        assert_eq!(max_overlap(&[(0, 10), (5, 15), (10, 20)]), 2, "an end and a start at the same instant don't overlap");
        assert_eq!(max_overlap(&[(0, 10), (1, 9), (2, 8)]), 3);
        assert_eq!(max_overlap(&[]), 0);
    }

    #[test]
    fn percentiles_from_histogram() {
        let mut h = vec![0u64; LAT_BUCKETS];
        // 90 requests around 100 µs (bucket 6: 64..128), 10 around 5 ms (bucket 12: 4096..8192).
        h[lat_bucket(100.0)] += 90;
        h[lat_bucket(5000.0)] += 10;
        let p50 = percentile(&h, 0.5);
        let p99 = percentile(&h, 0.99);
        assert!((64.0..128.0).contains(&p50), "p50 {p50}");
        assert!((4096.0..8192.0).contains(&p99), "p99 {p99}");
    }

    #[test]
    fn history_round_trip_rebuilds_the_view() {
        let db = crate::bench::test_root().join(format!("mapio-disk-test-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&db);
        let mut c = crate::history::open(&db).unwrap();
        let mk = |t: u64, iops: f64| crate::history::DiskRow {
            disk: 2,
            s: DiskSec { t, r_iops: iops, qd_avg: 16.0, qd_peak: 32.0, r_p99: 400.0, busy: 100.0, ..Default::default() },
            lat_r: { let mut v = vec![0; LAT_BUCKETS]; v[7] = iops as u64; v },
            lat_w: vec![0; LAT_BUCKETS],
            sizes: { let mut v = vec![0; SIZE_BUCKETS]; v[3] = iops as u64; v },
            top: vec![("fio.exe".into(), iops as u64, iops as u64 * 4096)],
        };
        let rows: Vec<_> = (1000..1030).map(|t| mk(t, 120_000.0)).collect();
        crate::history::write_disk_pub(&mut c, &rows).unwrap();
        let back = crate::history::disk_rows(&db, 900, 1029).unwrap();
        assert_eq!(back.len(), 30);
        let ids = vec![DiskId { n: 2, model: "Test".into(), letters: vec!["F:".into()], ..Default::default() }];
        let f = frames_at(back, &ids, 1029);
        assert_eq!(f.len(), 1);
        let d = &f[0];
        assert_eq!(d.hist.len(), HISTORY, "full 120 s window, idle seconds as zeros");
        assert_eq!(d.now.r_iops, 120_000.0);
        assert_eq!(d.qd_now, 16.0);
        assert_eq!(d.top_procs[0].0, "fio.exe");
        assert_eq!(d.top_procs[0].1, 1_200_000, "last 10 s summed");
        assert_eq!(d.sizes[3], 1_200_000);
        let _ = std::fs::remove_file(&db);
    }

    #[test]
    fn size_buckets() {
        assert_eq!(size_bucket(512), 0);
        assert_eq!(size_bucket(4096), 3);
        assert_eq!(size_bucket(128 * 1024), 8);
        assert_eq!(size_bucket(1 << 30), SIZE_BUCKETS - 1);
    }

    #[test]
    fn pdh_disk_parser_bounds_mock_buffers() {
        let (buf, size, count) = crate::sysmon::tests::mock_pdh_buffer(&[
            ("0 C:", 1.5),
            ("2 E: F:", 88.0),
            ("_Total", 89.5),
        ]);
        let parsed = Pdh::parse_items(&buf, size, count);
        assert_eq!(parsed.get(&0), Some(&1.5));
        assert_eq!(parsed.get(&2), Some(&88.0));
        assert_eq!(parsed.len(), 2);

        // Oversized count vs buffer must fail closed.
        assert!(Pdh::parse_items(&buf, size, count + 5).is_empty());
        assert!(Pdh::parse_items(&buf, size, u32::MAX).is_empty());
    }

    #[test]
    fn unverified_bridge_is_never_sent_a_vendor_cdb_by_default() {
        assert_eq!(usb_nvme_bridge_to_use(0x0BDA, 0x9210, false), Some(UsbNvmeBridge::Realtek));
        assert_eq!(usb_nvme_bridge_to_use(0x174C, 0x2362, false), None, "ASM2362 is off by default");
        assert_eq!(usb_nvme_bridge_to_use(0x174C, 0x2362, true), Some(UsbNvmeBridge::Asmedia), "only an explicit opt-in enables it");
        assert_eq!(usb_nvme_bridge_to_use(0x0000, 0x0000, true), None);
    }

    #[test]
    fn usb_nvme_bridge_allowlist_and_pnp_parser() {
        // Only the Realtek RTL9210 was verified on hardware; ASM2362 is allowlisted from
        // public documentation and must not be described as verified.
        assert!(UsbNvmeBridge::Realtek.verified_on_hardware());
        assert!(!UsbNvmeBridge::Asmedia.verified_on_hardware());
        assert_eq!(usb_nvme_bridge_for_vid_pid(0x0BDA, 0x9210), Some(UsbNvmeBridge::Realtek));
        assert_eq!(usb_nvme_bridge_for_vid_pid(0x174C, 0x2362), Some(UsbNvmeBridge::Asmedia));

        // Unverified PIDs under Realtek / ASMedia (e.g. card readers, SATA bridges, hubs) must be refused.
        assert_eq!(usb_nvme_bridge_for_vid_pid(0x0BDA, 0x0129), None);
        assert_eq!(usb_nvme_bridge_for_vid_pid(0x0BDA, 0x0000), None);
        assert_eq!(usb_nvme_bridge_for_vid_pid(0x174C, 0x1153), None);
        assert_eq!(usb_nvme_bridge_for_vid_pid(0x174C, 0x55AA), None);

        // Other USB vendors (JMicron, Kingston, SanDisk, unknown) must be refused.
        assert_eq!(usb_nvme_bridge_for_vid_pid(0x152D, 0x0583), None);
        assert_eq!(usb_nvme_bridge_for_vid_pid(0x0951, 0x1666), None);
        assert_eq!(usb_nvme_bridge_for_vid_pid(0x0000, 0x0000), None);

        // PnP device ID parsing (USBSTOR/UASP parent IDs, case-insensitive).
        assert_eq!(
            parse_usb_vid_pid(r"USB\VID_0BDA&PID_9210\0123456789AB"),
            Some((0x0BDA, 0x9210))
        );
        assert_eq!(
            parse_usb_vid_pid(r"usb\vid_174c&pid_2362&mi_00\6&1a2b3c&0&0000"),
            Some((0x174C, 0x2362))
        );
        // Non-USB or malformed PnP IDs must not match.
        assert_eq!(parse_usb_vid_pid(r"PCI\VEN_174C&DEV_2362\1234"), None);
        assert_eq!(parse_usb_vid_pid(r"USB\ROOT_HUB30\4&1234&0"), None);
        assert_eq!(parse_usb_vid_pid(r"USB\VID_ZZZZ&PID_9210\0"), None);
        assert_eq!(parse_usb_vid_pid(""), None);

        // Each allowlisted bridge builds only its own vendor CDB opcode.
        assert_eq!(usb_nvme_cdb_for_bridge(UsbNvmeBridge::Realtek, 512)[0], 0xE4);
        assert_eq!(usb_nvme_cdb_for_bridge(UsbNvmeBridge::Asmedia, 512)[0], 0xE6);
    }
}

#[cfg(test)]
mod health_poll {
    use super::*;
    use std::cell::Cell;

    fn health(temp_c: f64) -> Health {
        Health { temp_c, used_pct: 0.0, read_bytes: 0.0, written_bytes: 0.0, power_on_hours: 0.0, spare_pct: 0.0 }
    }

    #[test]
    fn a_busy_adapter_keeps_the_earlier_reading() {
        let earlier = health(33.0);
        assert_eq!(kept_reading(None, true, Some(&earlier)).map(|h| h.temp_c), Some(33.0));
        assert!(kept_reading(None, false, Some(&earlier)).is_none());
        assert_eq!(kept_reading(Some(health(40.0)), true, Some(&earlier)).map(|h| h.temp_c), Some(40.0));
    }

    #[test]
    fn a_usb_disk_is_asked_for_its_counters_on_its_own_and_only_when_it_needs_it() {
        let disk = |n: u32, bus: &str| DiskId { n, bus: bus.into(), ..Default::default() };
        let ids = [disk(0, "NVMe"), disk(1, "USB"), disk(2, "SATA"), disk(3, "USB"), disk(4, "USB")];
        let plan = |wanted: &[u32]| counter_plan(wanted, &ids, &|d| d.n == 4);
        assert_eq!(plan(&[1, 4]), CounterPlan { others: None, usb: vec![1] });
        assert_eq!(plan(&[2, 3]), CounterPlan { others: Some(vec![1, 3, 4]), usb: vec![3] });
        assert!(reliability_script(&others_filter(&[1, 3])).contains("$_.BusType -ne 'USB' -and @(1,3) -notcontains"));
        assert!(reliability_script(&one_filter(3)).contains("Where-Object { [int]$_.DeviceId -eq 3 }"));
    }

    #[test]
    fn the_adapter_on_the_disk_now_picks_the_command_and_is_checked_after_opening() {
        let asked = std::cell::RefCell::new(Vec::new());
        let note = |what: &'static str| asked.borrow_mut().push(what);
        let run = |adapter, there: bool| {
            asked.borrow_mut().clear();
            adapter_health(adapter, || { note("routed"); None }, || { note("open"); Some(()) }, || { note("check"); there }, |(), _| { note("send"); Some(health(30.0)) }).map(|h| h.temp_c)
        };
        assert_eq!((run(Some((0x0BDA, 0x9210)), true), asked.borrow().clone()), (Some(30.0), vec!["open", "check", "send"]));
        assert_eq!((run(Some((0x0BDA, 0x9210)), false), asked.borrow().clone()), (None, vec!["open", "check"]));
        // Another chip in its place never gets the Realtek command.
        assert_eq!((run(Some((0x174C, 0x2362)), true), asked.borrow().clone()), (None, vec!["routed"]));
        assert_eq!((run(Some((0x1234, 0x5678)), true), asked.borrow().clone()), (None, vec![]));
        assert_eq!((run(None, true), asked.borrow().clone()), (None, vec![]));
    }

    #[test]
    fn after_a_slow_or_silent_answer_nothing_more_is_asked() {
        let silent = Cell::new(false);
        // The first question goes unanswered.
        let got = ask_health(&|| silent.get(), || { silent.set(true); None }, &|| panic!("temperature asked"), || panic!("SATA asked"));
        assert!(got.is_none() && !asks_windows(got.as_ref(), silent.get()));
        // It is answered, late and without a temperature.
        silent.set(false);
        let got = ask_health(&|| silent.get(), || { silent.set(true); Some(health(0.0)) }, &|| panic!("temperature asked"), || panic!("SATA asked"));
        assert_eq!(got.as_ref().map(|h| h.temp_c), Some(0.0));
        assert!(!asks_windows(got.as_ref(), silent.get()));
        // The temperature question is the slow one.
        silent.set(false);
        let got = ask_health(&|| silent.get(), || None, &|| { silent.set(true); None }, || panic!("SATA asked"));
        assert!(got.is_none() && !asks_windows(got.as_ref(), silent.get()));
        // An adapter that is already left alone gets no question at all.
        assert!(ask_health(&|| true, || panic!("asked"), &|| panic!("asked"), || panic!("asked")).is_none());
    }

    #[test]
    fn a_disk_that_answers_is_asked_in_turn_and_windows_fills_a_missing_temperature() {
        let got = ask_health(&|| false, || None, &|| None, || Some((31.0, 5.0)));
        assert_eq!(got.map(|h| (h.temp_c, h.power_on_hours)), Some((31.0, 5.0)));
        assert!(asks_windows(None, false) && asks_windows(Some(&health(0.0)), false) && !asks_windows(Some(&health(40.0)), false));
        assert!(reliability_script(&others_filter(&[3, 5])).contains("@(3,5) -notcontains"));
        assert!(reliability_script(&others_filter(&[])).contains("@() -notcontains"));
    }
}
