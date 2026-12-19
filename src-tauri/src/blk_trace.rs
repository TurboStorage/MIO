//! Per-request block latency and request size on Linux (CAP-04-014): the kernel's block tracepoints, matched and bucketed.
//!
//! The root collector enables `block:block_rq_issue` and `block:block_rq_complete` in its own tracefs instance
//! (`instances/mapio`, never the global settings), reads `trace_pipe`, and matches each completion to its issue by
//! (device, sector). The latency is complete minus issue on the trace clock (`mono`, one clock for every CPU); the
//! size is `nr_sector * 512`. Both fill the same buckets the Windows DiskIo trace fills (`disk_buckets`). One frame
//! per second goes to the desktop, which keeps a 10-second window per disk for the Disks view.
//!
//! This module is platform-neutral (plain text and plain files) so its fixtures run on every platform; the poll loop
//! that reads the live pipe is in `linux_blk_trace`.

use std::collections::HashMap;
use std::sync::Mutex;

use crate::disk_buckets::{lat_bucket, percentile, size_bucket, LAT_BUCKETS, SIZE_BUCKETS};

/// Name of the private tracefs instance; created by the collector and removed when tracing stops.
pub const INSTANCE: &str = "mapio";
/// Seconds of history the desktop keeps and sums for the Disks view (Windows frames also cover 10 s).
pub const WINDOW_S: u64 = 10;
/// A request with no completion after this long (trace time) is counted as unmatched.
const PENDING_MAX_AGE_NS: u64 = 30_000_000_000;
/// Most requests held waiting for a completion; beyond it new issues are counted as unmatched.
const PENDING_CAP: usize = 65_536;
/// Devices per block_hist frame on the wire (keeps every frame far below the protocol's 16 KiB limit).
pub const DEVICES_PER_FRAME: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir { Read, Write }

/// One line of trace output that this module cares about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    /// An issue or a completion. `dir` is None for requests that are not read or write data (discard, flush, empty);
    /// those are skipped, not counted as unmatched.
    Request { complete: bool, major: u32, minor: u32, sector: u64, sectors: u32, dir: Option<Dir>, ts_ns: u64 },
    /// The kernel dropped events before the pipe read them (`CPU:n [LOST n EVENTS]`).
    Lost(u64),
}

/// Classifies a request by its rwbs flags (`R`, `W`, `D` discard, `F` flush, `S` sync, `A` ahead, `M` meta, `N` none).
/// A write that also flushes (`WFS`) is a write; a discard is never counted; a flush alone is skipped.
pub fn classify(rwbs: &str) -> Option<Dir> {
    if rwbs.contains('D') { return None; }
    if rwbs.contains('W') { Some(Dir::Write) } else if rwbs.contains('R') { Some(Dir::Read) } else { None }
}

/// Trace timestamp (`1234.567890`, seconds and microseconds, or nanoseconds) as nanoseconds.
fn parse_ts(token: &str) -> Option<u64> {
    let (secs, frac) = token.split_once('.').unwrap_or((token, ""));
    let secs: u64 = secs.parse().ok()?;
    if !frac.bytes().all(|b| b.is_ascii_digit()) || frac.len() > 9 { return None; }
    let mut digits = frac.to_string();
    while digits.len() < 9 { digits.push('0'); }
    let frac_ns: u64 = digits.parse().ok()?;
    secs.checked_mul(1_000_000_000)?.checked_add(frac_ns)
}

/// `CPU:3 [LOST 12 EVENTS]` gives 12.
pub fn parse_lost(line: &str) -> Option<u64> {
    let at = line.find("[LOST ")? + "[LOST ".len();
    let rest = &line[at..];
    let end = rest.find(' ')?;
    if !rest[end..].starts_with(" EVENTS") { return None; }
    rest[..end].parse().ok()
}

/// Parses one trace_pipe line. Accepts the kernel's current print format (the ioprio token after the sector, as the
/// 7.0 format files print it) and the older one without it: the sector, `+`, the count, then the comm in brackets.
pub fn parse_line(line: &str) -> Option<Line> {
    if let Some(lost) = parse_lost(line) { return Some(Line::Lost(lost)); }
    let (complete, at, anchor_len) = match (line.find(": block_rq_issue: "), line.find(": block_rq_complete: ")) {
        (Some(i), _) => (false, i, ": block_rq_issue: ".len()),
        (None, Some(i)) => (true, i, ": block_rq_complete: ".len()),
        (None, None) => return None,
    };
    let ts_ns = parse_ts(line[..at].split_whitespace().last()?)?;
    let body = &line[at + anchor_len..];
    // "259,0 WS 4096 () 1234 + 8 none,0,0 [fio]" (issue) or "259,0 WS () 1234 + 8 none,0,0 [0]" (completion).
    let (dev, after_dev) = body.split_once(' ')?;
    let (major, minor) = dev.split_once(',')?;
    let (major, minor): (u32, u32) = (major.parse().ok()?, minor.parse().ok()?);
    let (rwbs, after_rwbs) = after_dev.split_once(' ')?;
    // The bytes field (issue only) sits before the cmd in brackets; the cmd can hold spaces but not ") ".
    let open = after_rwbs.find('(')?;
    let close = after_rwbs[open..].find(") ")? + open;
    let tail = &after_rwbs[close + 2..];
    let mut tok = tail.split_whitespace();
    let sector: u64 = tok.next()?.parse().ok()?;
    if tok.next()? != "+" { return None; }
    let sectors: u32 = tok.next()?.parse().ok()?;
    let dir = if sectors == 0 { None } else { classify(rwbs) };
    Some(Line::Request { complete, major, minor, sector, sectors, dir, ts_ns })
}

/// One device's counts for one second.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DevHist {
    pub major: u32,
    pub minor: u32,
    pub lat_r: Vec<u64>,
    pub lat_w: Vec<u64>,
    pub sizes: Vec<u64>,
    pub matched: u64,
}

/// One second from the collector: every device that completed a request in it, and the collector-wide loss counts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Frame {
    pub sec: u64,
    pub lost: u64,
    pub unmatched: u64,
    pub devices: Vec<DevHist>,
}

struct Pending { ts_ns: u64, dir: Dir }

/// Matches issues to completions and fills the per-device histograms. Feed it lines in trace order; `flush` returns and
/// resets one second.
#[derive(Default)]
pub struct Aggregator {
    pending: HashMap<(u32, u32, u64), Pending>,
    devs: HashMap<(u32, u32), DevHist>,
    lost: u64,
    unmatched: u64,
    latest_ns: u64,
}

impl Aggregator {
    pub fn feed(&mut self, line: Line) {
        match line {
            Line::Lost(n) => self.lost = self.lost.saturating_add(n),
            Line::Request { dir: None, .. } => {}
            Line::Request { complete: false, major, minor, sector, dir: Some(dir), ts_ns, .. } => {
                self.latest_ns = self.latest_ns.max(ts_ns);
                let key = (major, minor, sector);
                if self.pending.contains_key(&key) || self.pending.len() >= PENDING_CAP {
                    // A reissue overwrites the earlier issue, which will never complete; a full map drops this one.
                    self.unmatched += 1;
                    if self.pending.contains_key(&key) { self.pending.insert(key, Pending { ts_ns, dir }); }
                    return;
                }
                self.pending.insert(key, Pending { ts_ns, dir });
            }
            Line::Request { complete: true, major, minor, sector, sectors, dir: Some(_), ts_ns } => {
                self.latest_ns = self.latest_ns.max(ts_ns);
                let Some(issue) = self.pending.remove(&(major, minor, sector)) else {
                    self.unmatched += 1;
                    return;
                };
                // A completion before its issue (clock or line order problem) is counted, never bucketed.
                if ts_ns < issue.ts_ns {
                    self.unmatched += 1;
                    return;
                }
                let us = (ts_ns - issue.ts_ns) as f64 / 1000.0;
                let dev = self.devs.entry((major, minor)).or_insert_with(|| DevHist { major, minor, lat_r: vec![0; LAT_BUCKETS], lat_w: vec![0; LAT_BUCKETS], sizes: vec![0; SIZE_BUCKETS], matched: 0 });
                match issue.dir {
                    Dir::Read => dev.lat_r[lat_bucket(us)] += 1,
                    Dir::Write => dev.lat_w[lat_bucket(us)] += 1,
                }
                dev.sizes[size_bucket(sectors as u64 * 512)] += 1;
                dev.matched += 1;
            }
        }
    }

    /// Ends one second: issues older than the pending age count as unmatched, the counters and histograms reset, and the
    /// devices with completions come back sorted by (major, minor).
    pub fn flush(&mut self, sec: u64) -> Frame {
        let cutoff = self.latest_ns.saturating_sub(PENDING_MAX_AGE_NS);
        let before = self.pending.len();
        self.pending.retain(|_, p| p.ts_ns >= cutoff);
        self.unmatched += (before - self.pending.len()) as u64;
        let mut devices: Vec<DevHist> = self.devs.drain().map(|(_, d)| d).filter(|d| d.matched > 0).collect();
        devices.sort_by_key(|d| (d.major, d.minor));
        let frame = Frame { sec, lost: self.lost, unmatched: self.unmatched, devices };
        self.lost = 0;
        self.unmatched = 0;
        frame
    }
}

/// Splits a frame into wire frames of at most `DEVICES_PER_FRAME` devices. The counts go on the first one only, so
/// summing them over the frames of a second gives the second's counts.
pub fn split_frame(frame: &Frame) -> Vec<Frame> {
    if frame.devices.is_empty() {
        return vec![Frame { sec: frame.sec, lost: frame.lost, unmatched: frame.unmatched, devices: Vec::new() }];
    }
    frame.devices.chunks(DEVICES_PER_FRAME).enumerate().map(|(i, chunk)| Frame {
        sec: frame.sec,
        lost: if i == 0 { frame.lost } else { 0 },
        unmatched: if i == 0 { frame.unmatched } else { 0 },
        devices: chunk.to_vec(),
    }).collect()
}

// ---------------------------------------------------------------- desktop side: the 10-second window

/// What the Disks view draws for one disk: the summed histograms of the last `WINDOW_S` seconds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Window {
    /// True when the collector has delivered a second within the window (tracing is on).
    pub active: bool,
    pub lat_r: Vec<u64>,
    pub lat_w: Vec<u64>,
    pub sizes: Vec<u64>,
    pub lost: u64,
    pub unmatched: u64,
}

static STORE: Mutex<Vec<Frame>> = Mutex::new(Vec::new());

/// Keeps a frame that the desktop received from the collector, dropping the ones older than the window.
pub fn ingest(frame: Frame) {
    let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
    let newest = frame.sec;
    store.retain(|f| f.sec + WINDOW_S > newest);
    store.push(frame);
}

/// The window ending at `now` (seconds). Frames of the same second (one per 8 devices) add up.
pub fn window(major: u32, minor: u32, now: u64) -> Window {
    let store = STORE.lock().unwrap_or_else(|e| e.into_inner());
    let fresh: Vec<&Frame> = store.iter().filter(|f| f.sec <= now && f.sec + WINDOW_S > now).collect();
    let mut out = Window { active: !fresh.is_empty(), ..Window::default() };
    if !out.active { return out; }
    out.lat_r = vec![0; LAT_BUCKETS];
    out.lat_w = vec![0; LAT_BUCKETS];
    out.sizes = vec![0; SIZE_BUCKETS];
    for f in &fresh {
        out.lost += f.lost;
        out.unmatched += f.unmatched;
        for d in f.devices.iter().filter(|d| d.major == major && d.minor == minor) {
            for i in 0..LAT_BUCKETS { out.lat_r[i] += d.lat_r[i]; out.lat_w[i] += d.lat_w[i]; }
            for i in 0..SIZE_BUCKETS { out.sizes[i] += d.sizes[i]; }
        }
    }
    out
}

/// Read percentiles (µs) of a window, for the frame's p95 fields.
pub fn p95(hist: &[u64]) -> f64 { percentile(hist, 0.95) }

/// Tracefs root: the mount that has the instances folder, /sys/kernel/tracing or the debugfs copy.
pub fn tracefs_root(candidates: &[&str]) -> Option<std::path::PathBuf> {
    candidates.iter().map(std::path::PathBuf::from).find(|p| p.join("instances").is_dir())
}

/// One private tracefs instance (`root/instances/mapio`). Every write goes inside the instance: the global tracing
/// settings and the global event enables are never touched.
pub struct Session { pub instance: std::path::PathBuf }

impl Session {
    fn events(&self) -> [std::path::PathBuf; 2] {
        let base = self.instance.join("events").join("block");
        [base.join("block_rq_issue").join("enable"), base.join("block_rq_complete").join("enable")]
    }

    /// Removes a stale instance (left by a crash), creates the instance, and starts it. Any failure stops the instance
    /// again and returns the error.
    pub fn start(root: &std::path::Path) -> std::io::Result<Session> {
        let instance = root.join("instances").join(INSTANCE);
        if instance.exists() { Session { instance: instance.clone() }.stop()?; }
        std::fs::create_dir(&instance)?;
        let session = Session { instance };
        if let Err(e) = session.configure() {
            let _ = session.stop();
            return Err(e);
        }
        Ok(session)
    }

    /// Sets the instance's clock to `mono` (one clock across CPUs, so issue and completion on different CPUs compare),
    /// clears it, enables the two block events and starts tracing. The event files must already exist: tracefs makes
    /// them when the instance is created, and a missing one is an error before anything is written.
    fn configure(&self) -> std::io::Result<()> {
        let events = self.events();
        for path in &events {
            if !path.exists() {
                return Err(std::io::Error::new(std::io::ErrorKind::NotFound, format!("{} is missing", path.display())));
            }
        }
        std::fs::write(self.instance.join("trace_clock"), "mono")?;
        std::fs::write(self.instance.join("buffer_size_kb"), "4096")?;
        std::fs::write(self.instance.join("trace"), "")?;
        for path in &events { std::fs::write(path, "1")?; }
        std::fs::write(self.instance.join("tracing_on"), "1")
    }

    /// Turns tracing and the events off in the instance and removes it. Call after the trace_pipe reader has closed.
    pub fn stop(&self) -> std::io::Result<()> {
        if !self.instance.exists() { return Ok(()); }
        let on = self.instance.join("tracing_on");
        if on.exists() { let _ = std::fs::write(on, "0"); }
        for path in self.events() { if path.exists() { let _ = std::fs::write(path, "0"); } }
        std::fs::remove_dir(&self.instance)
    }
}

// ---------------------------------------------------------------- wire encoding helpers

#[cfg(test)]
mod tests {
    use super::*;

    // Kernel 7.0 print formats, from /sys/kernel/tracing/events/block/block_rq_{issue,complete}/format.
    const ISSUE_READ: &str = "            fio-1234    [002] d..1.  1234.567890: block_rq_issue: 259,0 R 4096 () 1000 + 8 none,0,0 [fio]";
    const COMPLETE_READ: &str = "          <idle>-0       [003] d..1.  1234.568390: block_rq_complete: 259,0 R () 1000 + 8 none,0,0 [0]";
    const ISSUE_WRITE_FLUSH: &str = "  kworker/u32:2-88  [001] ....  99.000001: block_rq_issue: 8,16 WFS 0 () 2048 + 256 be,4,0 [kworker/u32:2]";
    const COMPLETE_WRITE_FLUSH: &str = "  kworker/u32:2-88  [001] ....  99.001001: block_rq_complete: 8,16 WFS () 2048 + 256 be,4,0 [0]";
    const ISSUE_DISCARD: &str = "     mkfs-99  [000] .... 5.000000: block_rq_issue: 259,1 D 0 () 4096 + 2048 none,0,0 [mkfs]";
    const ISSUE_FLUSH: &str = "   jbd2-500 [000] .... 5.000100: block_rq_issue: 259,0 N F () 0 + 0 none,0,0 [jbd2]";
    // Older kernels print no ioprio token and the cmd as the last bracket pair.
    const ISSUE_OLD: &str = "   dd-77 [004] d... 10.500000: block_rq_issue: 8,0 R 512 () 77 + 1 [dd]";
    const COMPLETE_OLD: &str = "   <idle>-0 [004] d... 10.500400: block_rq_complete: 8,0 R () 77 + 1 [0]";
    const LOST: &str = "CPU:5 [LOST 42 EVENTS]";

    #[test]
    fn parses_read_issue_and_completion_in_the_kernel_7_format() {
        assert_eq!(parse_line(ISSUE_READ), Some(Line::Request { complete: false, major: 259, minor: 0, sector: 1000, sectors: 8, dir: Some(Dir::Read), ts_ns: 1_234_567_890_000 }));
        assert_eq!(parse_line(COMPLETE_READ), Some(Line::Request { complete: true, major: 259, minor: 0, sector: 1000, sectors: 8, dir: Some(Dir::Read), ts_ns: 1_234_568_390_000 }));
    }

    #[test]
    fn write_with_flush_is_a_write_and_older_kernels_without_ioprio_parse() {
        assert!(matches!(parse_line(ISSUE_WRITE_FLUSH), Some(Line::Request { dir: Some(Dir::Write), sectors: 256, .. })));
        assert!(matches!(parse_line(COMPLETE_WRITE_FLUSH), Some(Line::Request { complete: true, dir: Some(Dir::Write), .. })));
        assert_eq!(parse_line(ISSUE_OLD), Some(Line::Request { complete: false, major: 8, minor: 0, sector: 77, sectors: 1, dir: Some(Dir::Read), ts_ns: 10_500_000_000 }));
        assert!(matches!(parse_line(COMPLETE_OLD), Some(Line::Request { complete: true, sector: 77, ts_ns: 10_500_400_000, .. })));
    }

    #[test]
    fn discards_flushes_and_empty_requests_are_skipped_and_lost_counts_are_read() {
        assert!(matches!(parse_line(ISSUE_DISCARD), Some(Line::Request { dir: None, .. })));
        assert!(matches!(parse_line(ISSUE_FLUSH), Some(Line::Request { dir: None, sectors: 0, .. })));
        assert_eq!(parse_line(LOST), Some(Line::Lost(42)));
        assert_eq!(parse_line("some other tracepoint: sched_switch: prev_comm=x"), None);
        assert_eq!(parse_line("garbage"), None);
    }

    #[test]
    fn a_comm_with_spaces_and_dashes_and_a_cmd_with_spaces_still_parse() {
        let issue = "  my task-name-7 [001] d... 1.000000: block_rq_issue: 259,2 RA 4096 (/usr/bin/some app) 555 + 8 none,0,0 [my task-name-7]";
        assert!(matches!(parse_line(issue), Some(Line::Request { sector: 555, sectors: 8, dir: Some(Dir::Read), major: 259, minor: 2, .. })));
    }

    #[test]
    fn timestamps_keep_nanoseconds_and_reject_bad_text() {
        assert_eq!(parse_ts("1.5"), Some(1_500_000_000));
        assert_eq!(parse_ts("0.000000001"), Some(1));
        assert_eq!(parse_ts("1.1234567890"), None);
        assert_eq!(parse_ts("x.1"), None);
    }

    #[test]
    fn matched_requests_fill_the_latency_and_size_buckets_of_their_direction() {
        let mut agg = Aggregator::default();
        agg.feed(parse_line(ISSUE_READ).unwrap());
        agg.feed(parse_line(COMPLETE_READ).unwrap());
        // 500 us: floor(log2 500) = 8; 4 KiB is 8 sectors: floor(log2 8) = 3.
        let frame = agg.flush(1234);
        assert_eq!(frame.devices.len(), 1);
        let d = &frame.devices[0];
        assert_eq!((d.major, d.minor, d.matched), (259, 0, 1));
        assert_eq!(d.lat_r[8], 1);
        assert_eq!(d.lat_w.iter().sum::<u64>(), 0);
        assert_eq!(d.sizes[3], 1);
        assert_eq!((frame.lost, frame.unmatched), (0, 0));
    }

    #[test]
    fn unmatched_and_lost_events_are_counted_and_discards_are_not() {
        let mut agg = Aggregator::default();
        // A completion with no issue (issued before tracing started): unmatched.
        agg.feed(parse_line(COMPLETE_READ).unwrap());
        // A discard: skipped, not unmatched.
        agg.feed(parse_line(ISSUE_DISCARD).unwrap());
        agg.feed(Line::Lost(42));
        let frame = agg.flush(1);
        assert_eq!((frame.unmatched, frame.lost), (1, 42));
        assert!(frame.devices.is_empty());
        // The counters reset with the second.
        let next = agg.flush(2);
        assert_eq!((next.unmatched, next.lost), (0, 0));
    }

    #[test]
    fn a_reissued_key_counts_the_first_issue_as_unmatched_and_a_late_issue_expires() {
        let mut agg = Aggregator::default();
        agg.feed(parse_line(ISSUE_READ).unwrap());
        agg.feed(parse_line(ISSUE_READ).unwrap());
        let frame = agg.flush(1);
        assert_eq!(frame.unmatched, 1);
        // Expiry is trace time: an issue more than 30 s behind the newest line counts as unmatched on the next flush.
        let mut agg = Aggregator::default();
        agg.feed(parse_line(ISSUE_READ).unwrap());
        agg.feed(Line::Request { complete: false, major: 9, minor: 9, sector: 1, sectors: 8, dir: Some(Dir::Write), ts_ns: 1_234_567_890_000 + 31_000_000_000 });
        let frame = agg.flush(2);
        assert_eq!(frame.unmatched, 1);
    }

    #[test]
    fn completion_before_issue_is_counted_and_never_bucketed() {
        let mut agg = Aggregator::default();
        agg.feed(parse_line(ISSUE_READ).unwrap());
        // Same key, completion stamped earlier than the issue.
        agg.feed(Line::Request { complete: true, major: 259, minor: 0, sector: 1000, sectors: 8, dir: Some(Dir::Read), ts_ns: 1_000 });
        let frame = agg.flush(1);
        assert_eq!(frame.unmatched, 1);
        assert!(frame.devices.is_empty());
    }

    #[test]
    fn split_keeps_counts_once_and_every_frame_within_the_device_limit() {
        let devices: Vec<DevHist> = (0..10).map(|i| DevHist { major: 8, minor: i, lat_r: vec![1; LAT_BUCKETS], lat_w: vec![0; LAT_BUCKETS], sizes: vec![0; SIZE_BUCKETS], matched: 1 }).collect();
        let frame = Frame { sec: 7, lost: 3, unmatched: 2, devices };
        let parts = split_frame(&frame);
        assert_eq!(parts.len(), 2);
        assert_eq!(parts.iter().map(|p| p.lost).sum::<u64>(), 3);
        assert_eq!(parts.iter().map(|p| p.unmatched).sum::<u64>(), 2);
        assert!(parts.iter().all(|p| p.devices.len() <= DEVICES_PER_FRAME));
        assert_eq!(split_frame(&Frame { sec: 1, lost: 5, unmatched: 0, devices: vec![] }).len(), 1);
    }

    #[test]
    fn window_sums_the_last_ten_seconds_for_one_disk_and_drops_older_seconds() {
        let hist = |lat_bucket_idx: usize| { let mut v = vec![0; LAT_BUCKETS]; v[lat_bucket_idx] = 1; v };
        ingest(Frame { sec: 490, lost: 0, unmatched: 0, devices: vec![DevHist { major: 259, minor: 0, lat_r: hist(3), lat_w: vec![0; LAT_BUCKETS], sizes: vec![0; SIZE_BUCKETS], matched: 1 }] });
        ingest(Frame { sec: 505, lost: 4, unmatched: 1, devices: vec![DevHist { major: 259, minor: 0, lat_r: hist(3), lat_w: vec![0; LAT_BUCKETS], sizes: vec![0; SIZE_BUCKETS], matched: 1 }] });
        let w = window(259, 0, 506);
        assert!(w.active);
        assert_eq!(w.lat_r[3], 1, "the second at 490 is outside the window ending at 506");
        assert_eq!((w.lost, w.unmatched), (4, 1));
        let other = window(8, 0, 506);
        assert_eq!(other.lat_r.iter().sum::<u64>(), 0);
        assert!(!window(259, 0, 600).active, "a stale collector gives no window");
    }

    fn fixture_instance(dir: &std::path::Path) {
        for e in ["block_rq_issue", "block_rq_complete"] {
            std::fs::create_dir_all(dir.join("events/block").join(e)).unwrap();
            std::fs::write(dir.join("events/block").join(e).join("enable"), "0").unwrap();
        }
        std::fs::write(dir.join("tracing_on"), "0").unwrap();
    }

    #[test]
    fn configure_sets_the_instance_and_leaves_the_rest_alone() {
        let root = std::env::temp_dir().join(format!("mapio-blk-cfg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let instance = root.join("instances").join(INSTANCE);
        fixture_instance(&instance);
        std::fs::write(root.join("tracing_on"), "1").unwrap();
        Session { instance: instance.clone() }.configure().unwrap();
        assert_eq!(std::fs::read_to_string(instance.join("trace_clock")).unwrap(), "mono");
        assert_eq!(std::fs::read_to_string(instance.join("tracing_on")).unwrap(), "1");
        assert_eq!(std::fs::read_to_string(instance.join("events/block/block_rq_issue/enable")).unwrap(), "1");
        assert_eq!(std::fs::read_to_string(root.join("tracing_on")).unwrap(), "1", "the global switch is not written");
        // Real tracefs removes an instance with rmdir even though it holds files; this fixture is a plain folder, so it is
        // emptied first. stop() itself is covered by a_failed_start_leaves_no_instance_and_a_stale_one_is_removed.
        std::fs::remove_dir_all(&instance).unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_failed_start_leaves_no_instance_and_a_stale_one_is_removed() {
        let root = std::env::temp_dir().join(format!("mapio-blk-stale-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        // A stale, empty instance and no event folders (tracefs not usable here): start removes the stale one, fails on
        // the missing events, and leaves nothing behind.
        std::fs::create_dir_all(root.join("instances").join(INSTANCE)).unwrap();
        assert!(Session::start(&root).is_err());
        assert!(!root.join("instances").join(INSTANCE).exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
