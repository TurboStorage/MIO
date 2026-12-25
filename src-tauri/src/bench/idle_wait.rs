//! The wait for a quiet drive after an erase or a TRIM, before a benchmark starts.
//!
//! A drive can report an erase done and work on: one QLC drive reported a crypto erase done after 0.3 s and drew erase power for
//! 24.6 s more, and stayed busy for about 15 minutes after a 129 GB write; another drive worked until 54.9 s after a command it
//! had reported done after 0.15 s. A power meter shows that; software sees only what the drive's interface shows. So the wait
//! looks for signs of work and starts the benchmark after a stretch without any. It never says "idle": it says what it looked at
//! and what it saw.
//!
//! What it reads, every `GAP_S` seconds:
//! - the Sanitize Status log (81h) and the Format progress in Identify Namespace: a command still running;
//! - namespace use (NUSE) moving while the host writes nothing: blocks still being released;
//! - the OCP media counter (C0h, only with the OCP GUID): flash written without host writes;
//! - the composite temperature: a rise while nothing is asked of the drive;
//! - 32 random 4 KiB reads, one at a time: reads that wait behind background work take longer.
//!
//! What it cannot see:
//! - Work that slows every read by the same small amount, or that gives way to host reads.
//! - After a whole-drive erase no block holds data. The drive answers such reads from its mapping table, not from the flash, so
//!   the reads show the controller only. The quiet stretch is then longer (`blind_quiet_s`), and the record says why.
//! - Other programs' traffic looks like the drive's own work.
//!
//! How it stays out of the way: 34 reads and a few log reads per 10 s, nothing written, and silence in between, so firmware that
//! waits for a pause before it cleans up gets one.

use super::run_status::{self, Status};
use super::telemetry::{self, LogSource};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Seconds without a sign of work before the benchmark starts, unless the user asks for more.
pub const DEFAULT_QUIET_S: u32 = 120;
/// The shortest quiet stretch a user can ask for.
pub const MIN_QUIET_S: u32 = 30;
/// The longest extra stretch taken from the drive's own erase estimate.
const BLIND_QUIET_MAX_S: u32 = 600;
/// The end of the wait whatever the drive does.
pub const LIMIT_S: u32 = 1800;
const GAP_S: f64 = 10.0;
const READS: usize = 32;
/// Reads before the measured ones: they wake the drive and are not counted.
const WAKE_READS: usize = 2;
const BLOCK: usize = 4096;
/// Flash written beyond the host's own writes between two looks that counts as work.
const MEDIA_WORK_BYTES: u128 = 32 << 20;
/// A temperature rise over the last minute that counts as work.
const TEMP_RISE_C: i32 = 2;
const TEMP_SPAN_S: f64 = 60.0;

/// How the wait ended.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// Signs of work were seen, then none for the whole quiet stretch.
    WorkEnded,
    /// No sign of work for the whole quiet stretch.
    NoneSeen,
    /// The drive still showed signs of work at the time limit.
    TimeLimit,
    /// Nothing could be read that would show work.
    #[default]
    NotMeasured,
    /// The user stopped the run.
    Stopped,
}

impl Outcome {
    /// The rows after this wait carry a warning.
    pub fn is_unproven(self) -> bool {
        matches!(self, Outcome::TimeLimit | Outcome::NotMeasured)
    }
}

/// One look at the drive.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Look {
    pub t_s: u32,
    /// Median and slowest of the 32 reads, microseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p50_us: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_us: Option<u32>,
    /// Share of the reads that returned one repeated 00h or FFh byte (blocks that hold no data), percent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub empty_pct: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temp_c: Option<i32>,
    /// The sign of work this look found.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub busy: Option<String>,
}

/// The wait as it is saved with the run.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct IdleWait {
    /// What the drive did before it.
    pub after: String,
    pub outcome: Outcome,
    pub waited_s: u32,
    /// The quiet stretch that was needed, and the time limit.
    pub quiet_s: u32,
    pub limit_s: u32,
    /// Why the run went on (or did not), in one or two sentences.
    pub reason: String,
    pub looks: Vec<Look>,
}

impl IdleWait {
    pub fn text(&self) -> String {
        format!("Wait for a quiet drive after {}: {} s. {}", self.after, self.waited_s, self.reason)
    }
}

/// What the drive's logs said at one look; None: not read.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Signals {
    pub sanitize_running: Option<bool>,
    /// Percent of a Format still to do.
    pub format_left_pct: Option<u8>,
    pub nuse: Option<u64>,
    pub media_written: Option<u128>,
    pub host_written: Option<u128>,
    pub temp_c: Option<i32>,
}

/// The latencies of one burst, and how many reads returned an empty block.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Burst {
    pub us: Vec<f64>,
    pub empty: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rules {
    pub gap_s: f64,
    pub quiet_s: f64,
    pub blind_quiet_s: f64,
    pub limit_s: f64,
}

impl Rules {
    /// `asked_s`: the user's quiet stretch, 0 for the default. `erase_left_s`: what the drive's own erase estimate leaves after the
    /// time the erase took; a drive that reports done early may still have that much to do.
    pub fn new(asked_s: u32, erase_left_s: u32) -> Self {
        if cfg!(test) {
            return Rules { gap_s: 0.002, quiet_s: 0.01, blind_quiet_s: 0.01, limit_s: 1.0 };
        }
        let quiet = if asked_s == 0 { DEFAULT_QUIET_S } else { asked_s.max(MIN_QUIET_S) };
        let blind = quiet.max(erase_left_s.min(BLIND_QUIET_MAX_S));
        Rules { gap_s: GAP_S, quiet_s: quiet.into(), blind_quiet_s: blind.into(), limit_s: LIMIT_S.max(blind * 2).into() }
    }
}

fn median(v: &[f64]) -> f64 {
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    s.get(s.len() / 2).copied().unwrap_or(0.0)
}

/// Decides, look by look. Pure: it gets the time and the readings.
pub struct Judge {
    rules: Rules,
    looks: Vec<Look>,
    /// The lowest median so far: the drive's own pace when nothing is in the way.
    floor_us: Option<f64>,
    last: Signals,
    temps: Vec<(f64, i32)>,
    quiet_from: f64,
    last_sign: Option<String>,
    any_reading: bool,
    blind: bool,
    /// Since the last sign of work: looks, looks that read anything, and looks with timed reads.
    span: (u32, u32, u32),
}

impl Judge {
    pub fn new(rules: Rules) -> Self {
        Judge { rules, looks: Vec::new(), floor_us: None, last: Signals::default(), temps: Vec::new(), quiet_from: 0.0, last_sign: None, any_reading: false, blind: true, span: (0, 0, 0) }
    }

    fn needed(&self) -> f64 {
        if self.blind { self.rules.blind_quiet_s } else { self.rules.quiet_s }
    }

    /// Seconds left at the earliest, and the quiet stretch.
    pub fn left(&self, t: f64) -> (u64, u64) {
        ((self.needed() - (t - self.quiet_from)).max(0.0).ceil() as u64, self.needed().ceil() as u64)
    }

    pub fn sign(&self) -> Option<&str> {
        self.looks.last().and_then(|l| l.busy.as_deref())
    }

    fn log_sign(&mut self, t: f64, s: &Signals) -> Option<String> {
        let wrote = match (self.last.host_written, s.host_written) {
            (Some(a), Some(b)) => b.saturating_sub(a),
            _ => 0,
        };
        let mut out = None;
        if s.sanitize_running == Some(true) {
            out = Some("the drive reports a Sanitize still running".to_string());
        } else if let Some(p) = s.format_left_pct.filter(|p| *p > 0) {
            out = Some(format!("the drive reports {p}% of an erase still to do"));
        } else if let (Some(a), Some(b)) = (self.last.media_written, s.media_written) {
            let extra = b.saturating_sub(a).saturating_sub(wrote);
            if extra > MEDIA_WORK_BYTES {
                out = Some(format!("the drive wrote {} MB to its flash that no host asked for", extra / 1_000_000));
            }
        }
        if out.is_none() && wrote == 0 {
            if let (Some(a), Some(b)) = (self.last.nuse, s.nuse) {
                if a != b {
                    out = Some("the drive is still releasing blocks (its reported use is moving)".into());
                }
            }
        }
        if let Some(c) = s.temp_c {
            self.temps.retain(|(at, _)| t - at <= TEMP_SPAN_S);
            let low = self.temps.iter().map(|x| x.1).min();
            self.temps.push((t, c));
            if out.is_none() && low.is_some_and(|l| c - l >= TEMP_RISE_C) {
                out = Some(format!("its temperature rose {} °C in a minute with nothing asked of it", c - low.unwrap_or(c)));
            }
        }
        // A counter that was not read this time keeps its last value.
        self.last = Signals {
            nuse: s.nuse.or(self.last.nuse),
            media_written: s.media_written.or(self.last.media_written),
            host_written: s.host_written.or(self.last.host_written),
            ..s.clone()
        };
        out
    }

    fn read_sign(&mut self, b: &Burst) -> Option<String> {
        let p50 = median(&b.us);
        let before = self.floor_us;
        let floor = before.map_or(p50, |f| f.min(p50));
        self.floor_us = Some(floor);
        let slow_line = (floor * 4.0).max(floor + 1000.0);
        let slow = b.us.iter().filter(|v| **v > slow_line).count();
        // One slow read in 32 is what an operating system does; two are not.
        if slow >= 2 {
            return Some(format!("{slow} of {} reads waited over {:.1} ms", b.us.len(), slow_line / 1000.0));
        }
        if p50 > floor * 1.5 && p50 > floor + 30.0 {
            return Some(format!("reads take {p50:.0} µs, against {floor:.0} µs at the drive's best"));
        }
        // Clearly faster than ever before: the looks until now were slowed by something.
        before.filter(|f| *f > p50 * 1.5 && *f > p50 + 30.0).map(|f| format!("reads were slowed until now ({f:.0} µs, now {p50:.0} µs)"))
    }

    /// Takes one look at `t` seconds; Some when the wait is over.
    pub fn look(&mut self, t: f64, burst: Option<&Burst>, s: &Signals) -> Option<(Outcome, String)> {
        let mut look = Look { t_s: t.round() as u32, temp_c: s.temp_c, ..Default::default() };
        let log = self.log_sign(t, s);
        let mut read = None;
        if let Some(b) = burst.filter(|b| !b.us.is_empty()) {
            let empty = b.empty * 100 / b.us.len();
            look.p50_us = Some(median(&b.us).round() as u32);
            look.max_us = Some(b.us.iter().copied().fold(0.0, f64::max).round() as u32);
            look.empty_pct = Some(empty as u32);
            self.blind = empty >= 50;
            read = self.read_sign(b);
        }
        let timed = look.p50_us.is_some();
        let seen = timed || s.temp_c.is_some() || s.media_written.is_some();
        self.any_reading |= seen;
        look.busy = log.or(read);
        if let Some(sign) = &look.busy {
            self.quiet_from = t;
            self.last_sign = Some(sign.clone());
            self.span = (0, 0, 0);
        } else {
            self.span = (self.span.0 + 1, self.span.1 + u32::from(seen), self.span.2 + u32::from(timed));
        }
        self.looks.push(look);
        let quiet = t - self.quiet_from;
        if quiet >= self.needed() {
            return Some(self.settled(quiet));
        }
        (t >= self.rules.limit_s).then(|| {
            let sign = self.last_sign.clone().unwrap_or_else(|| "no quiet stretch was long enough".into());
            (Outcome::TimeLimit, format!("The time limit of {:.0} min ended the wait, not a quiet drive. Last sign of work: {sign}. The benchmark started anyway, so its results can include the drive's own clean-up.", self.rules.limit_s / 60.0))
        })
    }

    fn settled(&self, quiet: f64) -> (Outcome, String) {
        if !self.any_reading {
            return (Outcome::NotMeasured, format!("Neither reads nor drive logs could be taken, so nothing would have shown work. The benchmark started after {quiet:.0} s without knowing whether the drive was quiet."));
        }
        let (looks, seen, timed) = self.span;
        if seen * 2 < looks {
            return (Outcome::NotMeasured, format!("Most readings failed: {seen} of the last {looks} looks gave any. The benchmark started after {quiet:.0} s without knowing whether the drive was quiet."));
        }
        if timed * 2 < looks {
            return (Outcome::NotMeasured, format!("No timed reads could be taken, only the drive's own logs and temperature, and those showed no work for {quiet:.0} s. The benchmark started without knowing whether the drive was quiet."));
        }
        let limits = if self.blind {
            " The reads found no stored data, so they show the controller and not the flash: work that the drive does not report could have been missed."
        } else {
            " Work that slows every read by the same small amount would not show."
        };
        match &self.last_sign {
            Some(s) => (Outcome::WorkEnded, format!("The drive was still working ({s}); the benchmark started after {quiet:.0} s without another sign of work.{limits}")),
            None => (Outcome::NoneSeen, format!("No sign of background work for {quiet:.0} s, so the benchmark started.{limits}")),
        }
    }

    pub fn finish(self, after: &str, waited_s: f64, end: (Outcome, String)) -> IdleWait {
        IdleWait { after: after.into(), outcome: end.0, waited_s: waited_s.round() as u32, quiet_s: self.needed().round() as u32, limit_s: self.rules.limit_s.round() as u32, reason: end.1, looks: self.looks }
    }
}

/// The reads and log reads of one look on a real target.
pub struct Probe {
    file: Option<File>,
    base: u64,
    size: u64,
    log: Option<Box<dyn LogSource>>,
    media: bool,
    sanitize: bool,
    buf: AlignedBlock,
    rng: u64,
}

/// One page-aligned 4 KiB block for unbuffered reads.
#[repr(align(4096))]
struct AlignedBlock([u8; BLOCK]);

impl Probe {
    /// `file`: an unbuffered read handle on the test file or the raw disk; the reads stay in `base..base + size`.
    pub fn new(file: Option<File>, base: u64, size: u64, log: Option<Box<dyn LogSource>>) -> Self {
        let rng = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64) | 1;
        let media = log.as_ref().is_some_and(|l| l.log(telemetry::LID_OCP_SMART, telemetry::LEN_OCP).is_ok_and(|d| telemetry::parse_ocp_smart(&d).is_ok()));
        // Skipped only for a drive that says it has no Sanitize: refusing the log adds an entry to its error log at every
        // look. A page that cannot be read leaves the log asked for.
        let sanitize = !log.as_ref().and_then(|l| l.controller()).is_some_and(|c| crate::purge::reports_no_sanitize(&c));
        Probe { file, base, size, log, media, sanitize, buf: AlignedBlock([0; BLOCK]), rng }
    }

    pub fn burst(&mut self) -> Option<Burst> {
        #[cfg(unix)]
        use std::os::unix::fs::FileExt;
        #[cfg(windows)]
        use std::os::windows::fs::FileExt;
        let f = self.file.as_ref()?;
        let blocks = self.size / BLOCK as u64;
        if blocks == 0 {
            return None;
        }
        let mut b = Burst::default();
        for k in 0..WAKE_READS + READS {
            self.rng ^= self.rng << 13;
            self.rng ^= self.rng >> 7;
            self.rng ^= self.rng << 17;
            let at = self.base + self.rng % blocks * BLOCK as u64;
            let t = Instant::now();
            #[cfg(unix)]
            let ok = f.read_exact_at(&mut self.buf.0, at).is_ok();
            #[cfg(windows)]
            let ok = f.seek_read(&mut self.buf.0, at).is_ok_and(|n| n == BLOCK);
            let us = t.elapsed().as_secs_f64() * 1e6;
            // A drive that refuses a read gives no timing; the logs still say what they say.
            if !ok {
                return None;
            }
            if k >= WAKE_READS {
                b.us.push(us);
                let first = self.buf.0[0];
                b.empty += usize::from(matches!(first, 0 | 0xff) && self.buf.0.iter().all(|v| *v == first));
            }
        }
        Some(b)
    }

    pub fn signals(&self) -> Signals {
        let Some(l) = &self.log else { return Signals::default() };
        let health = l.log(telemetry::LID_HEALTH, telemetry::LEN_HEALTH).ok();
        let kelvin = health.as_ref().filter(|d| d.len() >= 512).map(|d| u16::from_le_bytes([d[1], d[2]])).filter(|k| *k > 0);
        let ns = l.namespace();
        Signals {
            sanitize_running: self.sanitize.then(|| l.log(0x81, 512).ok()).flatten().and_then(|d| crate::purge::decode_sanitize_log(&d)).map(|r| r.sos == 2),
            format_left_pct: ns.as_deref().and_then(format_left),
            nuse: ns.as_deref().and_then(|n| n.get(16..24)).map(|b| u64::from_le_bytes(b.try_into().unwrap())),
            media_written: if self.media { l.log(telemetry::LID_OCP_SMART, telemetry::LEN_OCP).ok().and_then(|d| telemetry::parse_ocp_smart(&d).ok()).map(|o| o.physical_written) } else { None },
            host_written: health.as_ref().and_then(|d| telemetry::parse_health(d).ok()).map(|h| h.data_units_written * telemetry::DATA_UNIT_BYTES),
            temp_c: kelvin.map(|k| i32::from(k) - 273),
        }
    }
}

/// Format Progress Indicator (Identify Namespace byte 32): bit 7 set when supported, bits 6:0 the percent still to do.
fn format_left(ns: &[u8]) -> Option<u8> {
    ns.get(32).filter(|b| **b & 0x80 != 0).map(|b| b & 0x7f)
}

/// Waits until the judge is content, the limit passes or the user stops. Says what it is doing about once a second.
pub fn wait(after: &str, rules: Rules, mut probe: Probe, stop: &AtomicBool) -> IdleWait {
    let t0 = Instant::now();
    let mut judge = Judge::new(rules);
    loop {
        let (burst, signals) = (probe.burst(), probe.signals());
        let t = t0.elapsed().as_secs_f64();
        if let Some(end) = judge.look(t, burst.as_ref(), &signals) {
            return judge.finish(after, t, end);
        }
        let until = Instant::now() + Duration::from_secs_f64(rules.gap_s);
        let mut said = u64::MAX;
        while Instant::now() < until {
            let t = t0.elapsed().as_secs_f64();
            if stop.load(Ordering::Relaxed) {
                return judge.finish(after, t, (Outcome::Stopped, "Stopped by the user during the wait.".into()));
            }
            let left = judge.left(t);
            if left.0 != said {
                said = left.0;
                run_status::send(&Status { text: live_text(after, judge.sign()), wait: Some(left) });
            }
            std::thread::sleep(Duration::from_millis(100).min(Duration::from_secs_f64(rules.gap_s)));
        }
    }
}

pub fn live_text(after: &str, sign: Option<&str>) -> String {
    match sign {
        Some(s) => format!("Waiting for the drive to go quiet after {after}: {s}"),
        None => format!("Waiting for the drive to go quiet after {after}: no sign of work so far"),
    }
}

/// An erase or TRIM whose wait is still owed: by drive serial, for the next benchmark on that drive. Kept in a file, so closing the
/// app does not lose it.
#[derive(Clone, Serialize, Deserialize)]
struct Owed {
    /// Every spelling the drive goes by: Windows and Identify can report different serials for one drive.
    serials: Vec<String>,
    what: String,
    erase_left_s: u32,
    at_ms: u64,
}
static OWED: std::sync::Mutex<Option<Vec<Owed>>> = std::sync::Mutex::new(None);

fn owed_file() -> Option<std::path::PathBuf> {
    (!cfg!(test)).then(|| super::profile_guard::data_dir().join("quiet-wait-owed.json"))
}

/// The app can run as administrator and this folder belongs to the user: a link in it is refused, and the file is replaced as a whole.
fn save_list(p: &std::path::Path, list: &[Owed]) -> std::io::Result<()> {
    if p.ancestors().take(2).any(std::path::Path::is_symlink) {
        return Err(std::io::Error::other("the data folder or the file is a link"));
    }
    crate::history_io::save_atomic_bytes(p, &serde_json::to_vec(list)?)
}

/// Runs `f` on the list and saves it when `f` says it changed.
fn with_owed<T>(f: impl FnOnce(&mut Vec<Owed>) -> (T, bool)) -> T {
    let mut g = OWED.lock().unwrap_or_else(|e| e.into_inner());
    let list = g.get_or_insert_with(|| owed_file().and_then(|p| std::fs::read(p).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default());
    let (out, changed) = f(list);
    if let Some(p) = owed_file().filter(|_| changed) {
        let saved = p.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| save_list(&p, list));
        if let Err(e) = saved {
            eprintln!("MapIO: the open wait for a quiet drive could not be saved ({e}); it holds until MapIO is closed.");
        }
    }
    out
}

/// Records that the drive with these serials was just erased or trimmed.
pub fn owe(serials: &[&str], what: &str, erase_left_s: u32) {
    let serials: Vec<String> = serials.iter().map(|s| crate::probe::serial_guard::normalize_serial(s)).filter(|s| !s.is_empty()).collect();
    if serials.is_empty() {
        return;
    }
    with_owed(|o| {
        o.retain(|x| !x.serials.iter().any(|s| serials.contains(s)));
        o.push(Owed { serials, what: what.into(), erase_left_s, at_ms: super::offline::now_ms() });
        ((), true)
    });
}

/// Whether any drive has a wait open; a run that finds none does not ask its target for a serial.
pub fn any_owed() -> bool {
    with_owed(|o| (!o.is_empty(), false))
}

/// The wait this drive still owes: what was done, and what the drive's estimate leaves. It stays open however long ago that was: a
/// drive can be without power, or put its work off, in between.
pub fn owed_by(serial: &str) -> Option<(String, u32)> {
    let serial = crate::probe::serial_guard::normalize_serial(serial);
    let now = super::offline::now_ms();
    let left = |x: &Owed| x.erase_left_s.saturating_sub(u32::try_from(now.saturating_sub(x.at_ms) / 1000).unwrap_or(u32::MAX));
    with_owed(|o| (o.iter().find(|x| x.serials.contains(&serial)).map(|x| (x.what.clone(), left(x))), false))
}

/// The wait was done (or its run recorded why not).
pub fn settle_debt(serial: &str) {
    let serial = crate::probe::serial_guard::normalize_serial(serial);
    with_owed(|o| {
        o.retain(|x| !x.serials.contains(&serial));
        ((), true)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const RULES: Rules = Rules { gap_s: 10.0, quiet_s: 120.0, blind_quiet_s: 300.0, limit_s: 1800.0 };

    fn reads(us: f64, slow: usize, empty: usize) -> Burst {
        let mut v = vec![us; READS];
        v.iter_mut().take(slow).for_each(|x| *x = 9000.0);
        Burst { us: v, empty }
    }

    /// Looks every 10 s with what `f` gives for that second, until the judge ends.
    fn play(f: impl Fn(f64) -> (Option<Burst>, Signals)) -> IdleWait {
        let mut j = Judge::new(RULES);
        let mut t = 0.0;
        loop {
            let (b, s) = f(t);
            if let Some(end) = j.look(t, b.as_ref(), &s) {
                return j.finish("a test", t, end);
            }
            t += 10.0;
            assert!(t < 5000.0, "the wait never ended");
        }
    }

    #[test]
    fn a_quiet_drive_with_data_needs_the_quiet_stretch_only() {
        let w = play(|_| (Some(reads(80.0, 0, 0)), Signals { temp_c: Some(40), ..Default::default() }));
        assert_eq!((w.outcome, w.waited_s, w.quiet_s), (Outcome::NoneSeen, 120, 120));
        assert!(w.reason.contains("No sign of background work") && !w.reason.contains("idle"));
    }

    #[test]
    fn an_erased_drive_waits_longer_and_says_what_it_could_not_see() {
        let w = play(|_| (Some(reads(15.0, 0, READS)), Signals::default()));
        assert_eq!((w.outcome, w.waited_s), (Outcome::NoneSeen, 300));
        assert!(w.reason.contains("no stored data") && w.reason.contains("could have been missed"), "{}", w.reason);
    }

    #[test]
    fn slow_reads_hold_the_benchmark_until_they_stop() {
        let w = play(|t| (Some(reads(80.0, if t < 300.0 { 3 } else { 0 }, 0)), Signals::default()));
        assert_eq!((w.outcome, w.waited_s), (Outcome::WorkEnded, 410));
        assert!(w.looks[0].busy.as_ref().unwrap().contains("3 of 32 reads"));
    }

    #[test]
    fn one_slow_read_is_the_operating_system() {
        assert_eq!(play(|_| (Some(reads(80.0, 1, 0)), Signals::default())).outcome, Outcome::NoneSeen);
    }

    #[test]
    fn reads_that_were_slow_from_the_start_are_found_out_when_they_speed_up() {
        let w = play(|t| (Some(reads(if t < 100.0 { 200.0 } else { 80.0 }, 0, 0)), Signals::default()));
        assert_eq!((w.outcome, w.waited_s), (Outcome::WorkEnded, 220));
    }

    #[test]
    fn a_drive_that_never_goes_quiet_ends_at_the_limit_and_never_passes_as_quiet() {
        let w = play(|_| (Some(reads(80.0, 4, 0)), Signals::default()));
        assert_eq!((w.outcome, w.waited_s), (Outcome::TimeLimit, 1800));
        assert!(w.outcome.is_unproven() && w.reason.contains("not a quiet drive") && w.reason.contains("reads waited"), "{}", w.reason);
    }

    #[test]
    fn the_drives_own_reports_count_as_work() {
        let cases: [(&str, fn(f64) -> Signals); 5] = [
            ("Sanitize", |t| Signals { sanitize_running: Some(t < 50.0), ..Default::default() }),
            ("still to do", |t| Signals { format_left_pct: Some(if t < 50.0 { 40 } else { 0 }), ..Default::default() }),
            ("releasing", |t| Signals { nuse: Some(if t < 50.0 { 1000 - t as u64 } else { 500 }), ..Default::default() }),
            ("no host asked", |t| Signals { media_written: Some(t.min(40.0) as u128 * 100_000_000), host_written: Some(0), ..Default::default() }),
            ("temperature", |t| Signals { temp_c: Some(if t < 50.0 { 40 + t as i32 / 10 } else { 44 }), ..Default::default() }),
        ];
        for (word, f) in cases {
            let w = play(|t| (Some(reads(80.0, 0, 0)), f(t)));
            assert_eq!(w.outcome, Outcome::WorkEnded, "{word}: {}", w.reason);
            assert!(w.waited_s >= 150, "{word}: {}", w.waited_s);
            assert!(w.looks.iter().any(|l| l.busy.as_ref().is_some_and(|b| b.contains(word))), "{word}");
        }
    }

    #[test]
    fn host_writes_explain_media_writes_and_use() {
        let w = play(|t| (Some(reads(80.0, 0, 0)), Signals { media_written: Some(t as u128 * 100_000_000), host_written: Some(t as u128 * 100_000_000), nuse: Some(t as u64), ..Default::default() }));
        assert_eq!(w.outcome, Outcome::NoneSeen);
    }

    #[test]
    fn without_any_reading_the_result_says_so() {
        let w = play(|_| (None, Signals::default()));
        assert_eq!((w.outcome, w.waited_s), (Outcome::NotMeasured, 300));
        assert!(w.outcome.is_unproven() && w.reason.contains("without knowing"));
    }

    #[test]
    fn format_progress_needs_its_support_bit() {
        let mut ns = vec![0u8; 4096];
        assert_eq!(format_left(&ns), None);
        ns[32] = 0x80 | 25;
        assert_eq!(format_left(&ns), Some(25));
        ns[32] = 25;
        assert_eq!(format_left(&ns), None);
    }

    #[test]
    fn readings_that_stop_coming_never_pass_as_quiet() {
        let w = play(|t| (None, if t == 0.0 { Signals { temp_c: Some(40), ..Default::default() } } else { Signals::default() }));
        assert_eq!(w.outcome, Outcome::NotMeasured, "{}", w.reason);
        assert!(w.outcome.is_unproven() && w.reason.contains("Most readings failed"), "{}", w.reason);
        let logs = play(|_| (None, Signals { temp_c: Some(40), ..Default::default() }));
        assert!(logs.outcome.is_unproven() && logs.reason.contains("No timed reads") && !logs.reason.contains("no stored data"), "{}", logs.reason);
    }

    #[cfg(unix)]
    #[test]
    fn the_saved_list_is_never_written_through_a_link() {
        let dir = super::super::test_root().join(format!("mapio-owed-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (real, link) = (dir.join("real"), dir.join("owed.json"));
        std::fs::write(&real, "keep").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(save_list(&link, &[]).is_err());
        assert_eq!(std::fs::read_to_string(&real).unwrap(), "keep");
        std::fs::remove_file(&link).unwrap();
        save_list(&link, &[]).unwrap();
        assert_eq!(std::fs::read_to_string(&link).unwrap(), "[]");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A drive that counts how often its Sanitize log is asked for.
    struct Asked(Option<Vec<u8>>, std::sync::Arc<std::sync::atomic::AtomicU32>);
    impl LogSource for Asked {
        fn log(&self, lid: u8, _: usize) -> Result<Vec<u8>, String> {
            if lid == 0x81 {
                self.1.fetch_add(1, Ordering::Relaxed);
            }
            Err("not here".into())
        }
        fn controller(&self) -> Option<Vec<u8>> {
            self.0.clone()
        }
    }

    #[test]
    fn only_a_drive_that_says_it_has_no_sanitize_is_not_asked_for_that_log() {
        let page = |name: &str| std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("drive-routes/fixtures").join(name)).unwrap();
        // The drive without Sanitize is invented.
        let short = page("invented-no-sanitize-identify.bin")[..512].to_vec();
        for (ctrl, asked) in [(Some(page("invented-no-sanitize-identify.bin")), 0), (Some(page("m9p-identify.bin")), 1), (Some(vec![0; 4096]), 1), (Some(short), 1), (None, 1)] {
            let n = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
            Probe::new(None, 0, 0, Some(Box::new(Asked(ctrl, n.clone())))).signals();
            assert_eq!(n.load(Ordering::Relaxed), asked);
        }
    }

    #[test]
    fn a_stop_ends_the_wait() {
        let stop = AtomicBool::new(true);
        let w = wait("x", Rules { limit_s: 60.0, quiet_s: 30.0, blind_quiet_s: 30.0, gap_s: 5.0 }, Probe::new(None, 0, 0, None), &stop);
        assert_eq!(w.outcome, Outcome::Stopped);
    }

    #[test]
    fn the_probe_reads_a_file_and_tells_empty_blocks_from_data() {
        let Some(dir) = crate::bench::scratch_dir("idle_wait_probe") else { return };
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("probe.bin");
        for (fill, empty) in [(0u8, READS), (0x5a, 0)] {
            std::fs::write(&p, vec![fill; 1 << 20]).unwrap();
            let b = Probe::new(File::open(&p).ok(), 0, 1 << 20, None).burst().unwrap();
            assert_eq!((b.us.len(), b.empty), (READS, empty));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_owed_wait_is_found_by_serial_and_paid_once() {
        owe(&["  sn-owed_1. ", "EUI_OWED_1"], "NVMe secure erase (crypto)", 40);
        assert!(owed_by("euiowed1").is_some());
        assert!(any_owed());
        assert_eq!(owed_by("SNOWED1").map(|x| x.0), Some("NVMe secure erase (crypto)".into()));
        assert!(owed_by("OTHER").is_none());
        settle_debt("SN-OWED-1");
        assert!(owed_by("SNOWED1").is_none());
        owe(&[""], "x", 0);
        assert!(owed_by("").is_none());
    }
}
