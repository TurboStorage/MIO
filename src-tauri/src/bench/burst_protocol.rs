//! Burst protocol . Pure functions only: no I/O,
//! no globals, no clock.
//!
//! A burst row runs a ramp (2 s minimum; for MapIO's own methods it then runs until the rate settles, up to 10 s; engine parity
//! methods keep a fixed 2 s ramp). The ramp is measured but not counted. The measured window then runs exactly the seconds the
//! row names (5 s minimum), the same time on every run. An I/O count or byte floor (`min_ops`, `min_bytes`) is the user's: when
//! the row names one it runs until the floor is met, and nothing here shortens it. Nothing in this module refuses or shortens a
//! run for predicted bytes, time, I/O count, test-file size or drive serial.
//!
//! What the protocol does do: it watches a write row's rate live (`CliffWatch`) and ends the row when the fast cache gives out
//! (flag `cache_cliff_reached`); after a cliff the run idles before its next write row, and a write row that then ramps to a
//! rate far below the earlier one is flagged `not_recovered` and runs its minimum window only. A drive map run also gets a
//! recovery idle after every `recovery_after_write_secs` of planned write time. `max_bytes` is only a runaway backstop derived
//! from the row's own ramp (`backstop_bytes`).
//!
//! Every number is a field of `BurstSettings` (`BenchConfig::burst_settings`); the `DEFAULT_*` constants only seed it. The engine
//! reads the fields, never the constants.

use super::TestSpec;
use serde::{Deserialize, Serialize};

/// Default shortest ramp (seconds), whatever the settle point says.
pub const DEFAULT_MIN_RAMP_SECS: u64 = 2;
/// Default longest ramp (seconds): a ramp that has not settled by here is cut and the row says so (`RampEnd::Cap`).
pub const DEFAULT_MAX_RAMP_SECS: u64 = 10;
/// Default bins in one settle window. A bin is 100 ms (`BINS_PER_S`), so a window is 1 s: long enough to average out the
/// per-bin noise of a random workload (a 4 KiB QD1 bin holds a few hundred requests), short enough to catch a cliff.
/// The rule compares two back-to-back windows, so it needs twice this many bins: exactly the 2 s minimum ramp.
pub const DEFAULT_SETTLE_BINS: usize = 10;
/// Default for how far the last window's mean rate may sit from the window before it and still count as flat: 10%. Tighter
/// fails on ordinary run-to-run noise at low queue depth; looser accepts a drive still climbing out of its warm-up.
pub const DEFAULT_SETTLE_TREND_TOL: f64 = 0.10;
/// Default for how far any single bin of the last window may sit from that window's mean: 30%. A stall or a burst inside the
/// window is not a settled rate even when the two window means happen to agree.
pub const DEFAULT_SETTLE_BIN_TOL: f64 = 0.30;
/// Default shortest measured window (seconds), and the window a row gets when it names none and the run names none.
pub const DEFAULT_MIN_WINDOW_SECS: u64 = 5;
/// Default cliff share: the rate stays under this share of the row's best 1 s rate.
pub const DEFAULT_CLIFF_SHARE: f64 = 0.70;
/// Default cliff confirm span in milliseconds: the low rate must hold this long.
pub const DEFAULT_CLIFF_CONFIRM_MS: u64 = 2000;
/// Default smoothing (bins of 100 ms) applied to the rate before it is compared with the cliff share, so one noisy bin cannot
/// reset the hold and a stall shorter than the hold cannot make a cliff.
pub const DEFAULT_CLIFF_SMOOTH_BINS: usize = 3;
/// Default share under which a write row's settled ramp, after a recovery idle, counts as not recovered.
pub const DEFAULT_NOT_RECOVERED_SHARE: f64 = DEFAULT_CLIFF_SHARE;
/// Default planned write time (seconds) after which a drive map run inserts a recovery idle.
pub const DEFAULT_RECOVERY_AFTER_WRITE_SECS: u64 = 60;
/// Default idle (seconds) that opens a drive map recovery gap, before its TRIM.
pub const DEFAULT_RECOVERY_IDLE_S: u64 = 30;
/// Default idle before the next write row after a cliff (milliseconds): 120 s.
pub const DEFAULT_CLIFF_RECOVERY_GAP_MS: u64 = 120_000;
/// Default runaway backstop: 0, off. A time-only row ends on its clock, a cliff or Stop, never on bytes, unless the user sets a
/// factor (at least 1) here.
pub const DEFAULT_BACKSTOP_FACTOR: f64 = 0.0;
/// Default host stall line: a 100 ms bin whose system CPU is above this percent is a host stall, not a drive reading. It is
/// skipped by the cliff detector (it neither confirms nor resets the hold). 90%, the same line as the `worker_cpu_over_90` flag.
pub const DEFAULT_HOST_STALL_CPU_PCT: f64 = 90.0;

/// The burst protocol's numbers. Serde defaults per field, so a saved config without one loads with its default.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BurstSettings {
    /// Shortest ramp, seconds (a row naming a shorter one is refused).
    pub min_ramp_secs: u64,
    /// Settle cap: the longest a settling ramp runs, seconds.
    pub max_ramp_secs: u64,
    /// Bins (100 ms each) in one settle window.
    pub settle_bins: usize,
    /// Settle rule: how far the last window's mean may sit from the one before (fraction).
    pub settle_trend_tol: f64,
    /// Settle rule: how far any bin of the last window may sit from its mean (fraction).
    pub settle_bin_tol: f64,
    /// Shortest measured window, seconds; also the window a row gets when it and the run name none.
    pub min_window_secs: u64,
    /// Cliff: the rate under this share of the row's best 1 s rate, or of its settled rate once the ramp settles (fraction).
    pub cliff_share: f64,
    /// Cliff: how long the low rate must hold, milliseconds (rounded down to 100 ms bins, at least one).
    pub cliff_confirm_ms: u64,
    /// Cliff: bins the rate is smoothed over before the comparison.
    pub cliff_smooth_bins: usize,
    /// A write row whose settled ramp after a recovery idle is under this share of the earlier settled rate is `not_recovered`.
    pub not_recovered_share: f64,
    /// Drive map: planned write seconds after which a recovery idle is inserted.
    pub recovery_after_write_secs: u64,
    /// Drive map: the idle that opens a recovery gap, seconds.
    pub recovery_idle_s: u64,
    /// Idle before the next write row after a cliff, milliseconds.
    pub cliff_recovery_gap_ms: u64,
    /// Optional runaway backstop, off at 0: this multiple of the ramp's settled write rate times the row's window ends a
    /// time-only write row.
    pub backstop_factor: f64,
    /// Host stall line, percent of system CPU: a bin above it is skipped by the cliff detector, not read as a drive drop.
    pub host_stall_cpu_pct: f64,
}

impl Default for BurstSettings {
    fn default() -> Self {
        Self {
            min_ramp_secs: DEFAULT_MIN_RAMP_SECS,
            max_ramp_secs: DEFAULT_MAX_RAMP_SECS,
            settle_bins: DEFAULT_SETTLE_BINS,
            settle_trend_tol: DEFAULT_SETTLE_TREND_TOL,
            settle_bin_tol: DEFAULT_SETTLE_BIN_TOL,
            min_window_secs: DEFAULT_MIN_WINDOW_SECS,
            cliff_share: DEFAULT_CLIFF_SHARE,
            cliff_confirm_ms: DEFAULT_CLIFF_CONFIRM_MS,
            cliff_smooth_bins: DEFAULT_CLIFF_SMOOTH_BINS,
            not_recovered_share: DEFAULT_NOT_RECOVERED_SHARE,
            recovery_after_write_secs: DEFAULT_RECOVERY_AFTER_WRITE_SECS,
            recovery_idle_s: DEFAULT_RECOVERY_IDLE_S,
            cliff_recovery_gap_ms: DEFAULT_CLIFF_RECOVERY_GAP_MS,
            backstop_factor: DEFAULT_BACKSTOP_FACTOR,
            host_stall_cpu_pct: DEFAULT_HOST_STALL_CPU_PCT,
        }
    }
}

impl BurstSettings {
    /// Bins the cliff must hold for (at least one).
    pub fn confirm_bins(&self) -> usize {
        ((self.cliff_confirm_ms / (1000 / super::BINS_PER_S)) as usize).max(1)
    }

    /// Refuses a setting the engine cannot work with (a share outside 0 to 1, a settle window under 2 bins, a max ramp under the
    /// min, a backstop factor other than 0 (off) or at least 1, a zero window). These check the user's numbers; they never limit the drive.
    pub fn validate(&self) -> Result<(), String> {
        let frac = |name: &str, v: f64| if v.is_finite() && v > 0.0 && v < 1.0 { Ok(()) } else { Err(format!("Refused: burst settings: {name} is {v}; it must be above 0 and below 1.")) };
        frac("cliff_share", self.cliff_share)?;
        frac("not_recovered_share", self.not_recovered_share)?;
        frac("settle_trend_tol", self.settle_trend_tol)?;
        frac("settle_bin_tol", self.settle_bin_tol)?;
        if self.settle_bins < 2 {
            return Err(format!("Refused: burst settings: settle_bins is {}; it must be at least 2.", self.settle_bins));
        }
        if self.cliff_smooth_bins < 1 {
            return Err("Refused: burst settings: cliff_smooth_bins must be at least 1.".into());
        }
        if self.min_ramp_secs < 1 || self.max_ramp_secs < self.min_ramp_secs {
            return Err(format!("Refused: burst settings: min_ramp_secs {} and max_ramp_secs {} must satisfy 1 <= min <= max.", self.min_ramp_secs, self.max_ramp_secs));
        }
        if self.min_window_secs < 1 {
            return Err("Refused: burst settings: min_window_secs must be at least 1.".into());
        }
        if !(self.host_stall_cpu_pct.is_finite() && self.host_stall_cpu_pct > 0.0 && self.host_stall_cpu_pct <= 100.0) {
            return Err(format!("Refused: burst settings: host_stall_cpu_pct is {}; it must be above 0 and at most 100.", self.host_stall_cpu_pct));
        }
        if !(self.backstop_factor.is_finite() && (self.backstop_factor == 0.0 || self.backstop_factor >= 1.0)) {
            return Err(format!("Refused: burst settings: backstop_factor is {}; it must be 0 (off) or at least 1.", self.backstop_factor));
        }
        Ok(())
    }
}

/// The checks a burst row must pass before it can run: a named ramp of at least `min_ramp_secs` (an unnamed ramp gets the
/// minimum from `apply_to_test`) and a window of at least `min_window_secs`. No size, span, byte or time ceiling. An I/O or byte floor is not required; when the row names
/// `min_ops` or `min_bytes` it is honored by the run. `default_secs` is the run's seconds per test, used when the row names
/// none. Returns the refusal text, or None when the row may run.
pub fn check_row_floors(t: &TestSpec, default_secs: u64, _size_mb: u64, s: &BurstSettings) -> Option<String> {
    if let Some(ramp) = t.ramp.filter(|r| *r < s.min_ramp_secs) {
        return Some(format!("Refused: {}: burst protocol: ramp {ramp} s is below the {} s minimum.", t.name, s.min_ramp_secs));
    }
    let secs = t.secs.unwrap_or(default_secs);
    if secs < s.min_window_secs {
        return Some(format!("Refused: {}: burst protocol: window {secs} s is below the {} s minimum (0, run until Stop, is refused too).", t.name, s.min_window_secs));
    }
    None
}

/// Whether a per-bin rate series (bytes per second of each 100 ms bin of the ramp, oldest first) has settled: the last
/// `settle_bins` bins have a mean within `settle_trend_tol` of the `settle_bins` before them, and every one of the last bins is
/// within `settle_bin_tol` of its own mean. Fewer than two windows of bins, a zero rate or a non-finite value is never settled.
/// Pure; the minimum ramp is the caller's.
pub fn ramp_settled(rates: &[f64], s: &BurstSettings) -> bool {
    let n = s.settle_bins;
    if n < 2 || rates.len() < 2 * n {
        return false;
    }
    let last = &rates[rates.len() - n..];
    let prev = &rates[rates.len() - 2 * n..rates.len() - n];
    if last.iter().chain(prev.iter()).any(|v| !v.is_finite() || *v < 0.0) {
        return false;
    }
    let (m_last, m_prev) = (last.iter().sum::<f64>() / n as f64, prev.iter().sum::<f64>() / n as f64);
    if m_last <= 0.0 || m_prev <= 0.0 {
        return false;
    }
    if (m_last - m_prev).abs() / m_prev > s.settle_trend_tol {
        return false;
    }
    last.iter().all(|v| (v - m_last).abs() / m_last <= s.settle_bin_tol)
}

/// Drops the planner's keys (`ramp_cap_secs`, `burst_plan`, `burst_settings`, `recovery_ref_bps`) from rows of a run that is not
/// under the burst protocol: they are written by the planner and the runner only, and a profile must not be able to give a
/// plain run a settle cap or a plan it never made. Pure.
pub fn clear_planner_keys(rows: &mut [TestSpec]) {
    for t in rows {
        t.ramp_cap_secs = None;
        t.burst_plan = None;
        t.burst_settings = None;
        t.recovery_ref_bps = None;
    }
}

/// The mean rate of the last `settle_bins` bins of a ramp: the rate the ramp settled at (or, for a ramp cut at its cap, ended
/// at). None for fewer bins or a non-finite value. Pure.
pub fn settled_rate(rates: &[f64], s: &BurstSettings) -> Option<f64> {
    let n = s.settle_bins.max(1);
    if rates.len() < n {
        return None;
    }
    let last = &rates[rates.len() - n..];
    if last.iter().any(|v| !v.is_finite() || *v < 0.0) {
        return None;
    }
    Some(last.iter().sum::<f64>() / n as f64).filter(|m| *m > 0.0)
}

/// True when a ramp that settled at `settled` is under `not_recovered_share` of the earlier settled rate `earlier` of the same
/// row shape. A missing or non-positive earlier rate is never "not recovered". Pure.
pub fn is_not_recovered(settled: f64, earlier: Option<f64>, s: &BurstSettings) -> bool {
    earlier.is_some_and(|e| e.is_finite() && e > 0.0 && settled < s.not_recovered_share * e)
}

/// The runaway backstop of a time-only write row, in bytes: `backstop_factor x` the ramp's settled write rate x the row's own
/// window seconds. Off by default (factor 0). It only ends a row whose rate ran far past its ramp; it never refuses a row. None
/// when off or without a usable rate. Pure.
pub fn backstop_bytes(settled_bytes_per_sec: f64, window_secs: u64, s: &BurstSettings) -> Option<u64> {
    if s.backstop_factor <= 0.0 || !settled_bytes_per_sec.is_finite() || settled_bytes_per_sec <= 0.0 || window_secs == 0 {
        return None;
    }
    Some((s.backstop_factor * settled_bytes_per_sec * window_secs as f64).ceil() as u64)
}

/// Seconds one pass of a row writes at most as the plan sees it: the ramp (up to its settle cap) plus the window. The drive map
/// schedules its recovery idles from this. Pure.
pub fn row_write_secs(t: &TestSpec) -> u64 {
    let ramp = t.ramp_cap_secs.unwrap_or(0).max(t.ramp.unwrap_or(0));
    ramp + t.secs.unwrap_or(0)
}

/// A cache cliff found by `CliffWatch`.
#[derive(Clone, Debug, PartialEq)]
pub struct Cliff {
    /// The first bin (100 ms, counted from the start of the row's ramp) of the low rate.
    pub at_bin: usize,
    /// Bytes the row had moved before that bin: the fast cache as this row saw it.
    pub bytes_before: u64,
    /// The mean rate over the confirm span (bytes per second): the rate after the cache.
    pub post_bytes_per_sec: f64,
    /// The best 1 s rate before the span (bytes per second) the share was taken of.
    pub reference_bytes_per_sec: f64,
}

/// Watches a write row's per-bin rate (bytes per second of each 100 ms bin, ramp then window, oldest first) and finds the
/// fast-cache cliff live. The reference is the best 1 s mean seen before the confirm span (a running peak, because the ramp has
/// not settled yet when a row that starts near the cache edge goes over it) until the ramp settles; then it is the settled
/// rate (`anchor`), so a start-up burst above the settled rate (the E18 at Q1 write: 580 MB/s for 0.6 s, then 366) does not
/// lift the threshold. A cliff is `confirm_bins` bins in a row, each
/// smoothed over `cliff_smooth_bins`, under `cliff_share` of that reference. The hold is `profile::burst_drop`, the one "first
/// run of N under a threshold" in the crate; `changepoint::first_sustained_drop` (the profile's G2 rule: a 10 s median baseline
/// and 10 s under 60%) needs 20 s of series, longer than a burst row, so only its run shape is shared. A row cannot fire before
/// it has `settle_bins + confirm_bins` bins (2 s at the defaults). Pure, no clock.
#[derive(Clone, Debug)]
pub struct CliffWatch {
    s: BurstSettings,
    /// Every bin pushed (raw), and prefix[i] = sum of rates[..i]. Used for the bytes before a cliff.
    rates: Vec<f64>,
    prefix: Vec<f64>,
    /// The bins the detector reads: every bin not skipped as a host stall. `kept_at[k]` is the raw index of kept bin k.
    kept: Vec<f64>,
    kept_at: Vec<usize>,
    /// kept_prefix[i] = sum of kept[..i].
    kept_prefix: Vec<f64>,
    /// Bins skipped because the host was stalled (system CPU over `host_stall_cpu_pct`) while they were pushed.
    host_stall: usize,
    /// Best 1 s mean over kept windows ending before the confirm span, and how many windows were looked at.
    best: f64,
    windows_seen: usize,
    /// Set once the ramp settled: the reference is then this rate and the running peak stops.
    anchored: bool,
    fired: bool,
}

impl CliffWatch {
    pub fn new(s: &BurstSettings) -> Self {
        Self {
            s: s.clone(),
            rates: Vec::new(),
            prefix: vec![0.0],
            kept: Vec::new(),
            kept_at: Vec::new(),
            kept_prefix: vec![0.0],
            host_stall: 0,
            best: 0.0,
            windows_seen: 0,
            anchored: false,
            fired: false,
        }
    }

    /// Bins pushed so far (skipped host-stall bins included).
    pub fn len(&self) -> usize {
        self.rates.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rates.is_empty()
    }

    /// The ramp settled at `rate` (bytes per second): from now on the reference is that rate, not the running peak. A
    /// non-finite or non-positive rate is ignored (the running peak stays).
    pub fn anchor(&mut self, rate: f64) {
        if rate.is_finite() && rate > 0.0 {
            self.best = rate;
            self.anchored = true;
        }
    }

    /// Bins skipped as a host stall so far: the host, not the drive, held the rate down there.
    pub fn host_stall_bins(&self) -> usize {
        self.host_stall
    }

    /// Adds the next bin's rate, with no host reading (the bin is always kept). Returns the cliff the first time one is
    /// confirmed, then None.
    pub fn push(&mut self, rate: f64) -> Option<Cliff> {
        self.push_host(rate, None)
    }

    /// Adds the next bin's rate and the system CPU percent of that bin (None when not measured). A bin whose CPU is above
    /// `host_stall_cpu_pct` is a host stall: it is counted and skipped, so it neither confirms nor resets the hold. An unknown
    /// CPU is never a stall. A non-finite or negative rate is read as 0 (a drive stall), never skipped.
    pub fn push_host(&mut self, rate: f64, host_cpu_pct: Option<f32>) -> Option<Cliff> {
        let r = if rate.is_finite() && rate > 0.0 { rate } else { 0.0 };
        self.rates.push(r);
        let last = *self.prefix.last().unwrap_or(&0.0);
        self.prefix.push(last + r);
        if self.fired {
            return None;
        }
        if host_cpu_pct.is_some_and(|c| c.is_finite() && f64::from(c) > self.s.host_stall_cpu_pct) {
            self.host_stall += 1;
            return None;
        }
        self.kept.push(r);
        self.kept_at.push(self.rates.len() - 1);
        let last_kept = *self.kept_prefix.last().unwrap_or(&0.0);
        self.kept_prefix.push(last_kept + r);
        let kp = &self.kept_prefix;
        let n = self.kept.len();
        let hold = self.s.confirm_bins();
        let win = self.s.settle_bins.max(1);
        let smooth_n = self.s.cliff_smooth_bins.max(1);
        if n < win + hold || n < smooth_n - 1 + hold {
            return None;
        }
        // Reference windows end at kept bins 0..=n-hold-1; window j covers kept bins j+1-win..=j.
        while self.windows_seen + win <= n - hold {
            let j = self.windows_seen + win - 1;
            let mean = (kp[j + 1] - kp[j + 1 - win]) / win as f64;
            if !self.anchored && mean > self.best {
                self.best = mean;
            }
            self.windows_seen += 1;
        }
        if self.best <= 0.0 {
            return None;
        }
        let threshold = self.s.cliff_share * self.best;
        let smooth = |i: usize| (kp[i + 1] - kp[i + 1 - smooth_n]) / smooth_n as f64;
        let span: Vec<f64> = (n - hold..n).map(smooth).collect();
        super::profile::burst_drop(&span, threshold, hold)?;
        // The span started where the smoothed rate went low; the raw low rate began a bin or two before it (walked back
        // over raw bins, skipped host-stall bins included).
        let mut at = self.kept_at[n - hold];
        while at > 0 && self.rates[at - 1] < threshold {
            at -= 1;
        }
        self.fired = true;
        Some(Cliff {
            at_bin: at,
            bytes_before: (self.prefix[at] / super::BINS_PER_S as f64).round() as u64,
            post_bytes_per_sec: (kp[n] - kp[n - hold]) / hold as f64,
            reference_bytes_per_sec: self.best,
        })
    }
}

/// Why a ramp ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RampEnd {
    /// The ramp does not settle (its minimum and cap are equal): it ran its length.
    Fixed,
    /// The rate settled (`ramp_settled`) after at least the minimum.
    Settled,
    /// The rate had not settled by the cap and the ramp was cut there.
    Cap,
    /// A write row's rate fell off a cliff during the ramp (`CliffWatch`): the ramp ended early, even before its minimum.
    /// Decided by the runner, never by the tracker.
    Cliff,
}

impl RampEnd {
    /// The word saved on the row (`BurstActual::ramp_end`).
    pub fn as_str(self) -> &'static str {
        match self {
            RampEnd::Fixed => "fixed",
            RampEnd::Settled => "settled",
            RampEnd::Cap => "cap",
            RampEnd::Cliff => "cliff",
        }
    }
}

/// Decides when a ramp ends from the bytes the workers have completed so far. The caller polls it with the elapsed time
/// and the cumulative byte count (any poll interval); it bins the count into 100 ms bins by interpolating between polls,
/// so a poll that lands mid-bin does not skew a bin. No clock and no I/O: the runner owns both.
#[derive(Clone, Debug)]
pub struct RampTracker {
    s: BurstSettings,
    min_ms: u64,
    cap_ms: u64,
    prev_ms: u64,
    prev_bytes: u64,
    /// Cumulative bytes at the end of the last completed bin.
    bin_end_bytes: u64,
    rates: Vec<f64>,
}

impl RampTracker {
    /// A ramp of at least `min_secs` that ends once the rate settles, or at `cap_secs`. `cap_secs <= min_secs` is a fixed
    /// ramp of `min_secs`.
    pub fn new(min_secs: u64, cap_secs: u64, s: &BurstSettings) -> Self {
        Self { s: s.clone(), min_ms: min_secs * 1000, cap_ms: cap_secs.max(min_secs) * 1000, prev_ms: 0, prev_bytes: 0, bin_end_bytes: 0, rates: Vec::new() }
    }

    /// The bytes-per-second series so far, one value per completed 100 ms bin.
    pub fn rates(&self) -> &[f64] {
        &self.rates
    }

    /// Records the cumulative bytes completed at `elapsed` since the ramp began. Returns why the ramp ends now, or None to
    /// keep ramping.
    pub fn observe(&mut self, elapsed: std::time::Duration, cum_bytes: u64) -> Option<RampEnd> {
        let bin_ms = 1000 / super::BINS_PER_S;
        let now_ms = elapsed.as_millis().min(u64::MAX as u128) as u64;
        let cum = cum_bytes.max(self.prev_bytes);
        if now_ms > self.prev_ms {
            let span = (now_ms - self.prev_ms) as f64;
            loop {
                let edge = (self.rates.len() as u64 + 1) * bin_ms;
                if edge > now_ms {
                    break;
                }
                let at_edge = self.prev_bytes as f64 + (cum - self.prev_bytes) as f64 * ((edge - self.prev_ms) as f64 / span);
                let at_edge = (at_edge.round() as u64).max(self.bin_end_bytes);
                self.rates.push((at_edge - self.bin_end_bytes) as f64 / (bin_ms as f64 / 1000.0));
                self.bin_end_bytes = at_edge;
            }
            self.prev_ms = now_ms;
            self.prev_bytes = cum;
        }
        if now_ms < self.min_ms {
            return None;
        }
        if self.cap_ms <= self.min_ms {
            return Some(RampEnd::Fixed);
        }
        if ramp_settled(&self.rates, &self.s) {
            return Some(RampEnd::Settled);
        }
        (now_ms >= self.cap_ms).then_some(RampEnd::Cap)
    }
}

/// How a measured window ended, the word saved on the row (`BurstActual::window_end`): a stop wins; then a cache cliff; then a
/// floor the row named that the window did not reach (it ended on a stop or a cliff), which is the worse fact; then the
/// runaway backstop; else every floor was met (a time-only row has none, so it ends `floors_met` at its window).
pub fn window_end_label(floor_missed: bool, byte_capped: bool, cliff: bool, aborted: bool) -> &'static str {
    if aborted {
        "stopped"
    } else if cliff {
        "cache_cliff"
    } else if floor_missed {
        "floor_not_reached"
    } else if byte_capped {
        "write_byte_cap"
    } else {
        "floors_met"
    }
}

/// The plan of a row as it will run, for the saved run: the row's final ramp, window and floors (after `apply_to_test`), the
/// run's passes and gap, and the planner's notes. The calibration and write-budget fields stay in the record as 0 so runs saved
/// before the change load unchanged; there is no calibration burst and no write budget any more.
pub fn planned_record(t: &TestSpec, passes: u32, gap_ms: u64, notes: Vec<String>) -> super::result::BurstPlanned {
    let ramp = t.ramp.unwrap_or(0);
    super::result::BurstPlanned {
        ramp_min_secs: ramp,
        ramp_cap_secs: t.ramp_cap_secs.unwrap_or(ramp).max(ramp),
        window_secs: t.secs.unwrap_or(0),
        min_ops: t.min_ops.unwrap_or(0),
        min_bytes: t.min_bytes.unwrap_or(0),
        write_bytes_per_pass: 0,
        write_byte_cap: t.max_bytes,
        write_budget_bytes: 0,
        write_secs_per_pass: if t.read_pct < 100 { row_write_secs(t) } else { 0 },
        passes,
        gap_ms,
        calibration_ops_per_sec: 0.0,
        calibration_bytes_per_sec: 0.0,
        notes,
    }
}

/// Writes the protocol onto a TestSpec: the ramp (an unnamed one gets `min_ramp_secs`; the settle cap only when `settle`) and the
/// window (`default_secs` when the row names none). A longer ramp or window the row already names is kept, and so are the
/// `min_ops` and `min_bytes` it names; none is added. Clears `cap` (it could end the window early) and `split_bytes` (a
/// split-bytes row ends at its byte total). The settings travel on the row (`burst_settings`) so the run reads them.
pub fn apply_to_test(t: &mut TestSpec, settle: bool, default_secs: u64, s: &BurstSettings) {
    t.ramp = Some(t.ramp.unwrap_or(0).max(s.min_ramp_secs));
    // `settle` (MapIO's own methods): the ramp is a minimum that runs until the rate settles, up to `max_ramp_secs` (or the
    // row's own longer ramp, which then stays a fixed ramp). Not `settle` (an engine parity method that copies another tool's
    // fixed ramp): the cap equals the ramp, so the ramp is fixed.
    t.ramp_cap_secs = Some(if settle { s.max_ramp_secs.max(t.ramp.unwrap_or(0)) } else { t.ramp.unwrap_or(0) });
    t.secs = Some(t.secs.unwrap_or(default_secs).max(s.min_window_secs));
    t.cap = None;
    t.split_bytes = false;
    t.burst_settings = Some(s.clone());
}

/// Volume fill (percent used at the start of the run) at or above which a cliff is named `near_full`: with little free space a
/// drive's dynamic fast cache is small and its writes wait on garbage collection. A naming line only; it limits nothing.
pub const NEAR_FULL_FILL_PCT: f64 = 85.0;
/// A later cliff that came after less than this share of the row bytes of the run's first cliff of the same row shape (block
/// size, queue depth, threads, sequential or random) is named `cache_not_refilled`: the drive had not finished moving its fast
/// cache out to its native NAND (folding, garbage collection) when the row began.
pub const NOT_REFILLED_SHARE: f64 = 0.5;

fn gb(b: u64) -> String {
    format!("{:.2} GB", b as f64 / 1e9)
}

/// Names the cause of every cache cliff in a run from the run's own readings, in run order, and writes it on the cliff record
/// (`BurstCliff::cause`, `cause_evidence`, `heat_checked`). The rules, first match wins:
/// - `heat`: the row is flagged `throttled` (its thermal counters grew, or it reached the warning temperature).
/// - `cache_not_refilled`: an earlier row of the same shape (block size, queue depth, threads, sequential or random; the key
///   the not-recovered check uses) reached the run's first cliff of that shape, and this one came after less than
///   `NOT_REFILLED_SHARE` of that row's bytes (the fast cache had not emptied into the native NAND). Rows of other shapes are
///   never compared: a 4 KiB random row and a 1 MiB sequential row see different cache sizes.
/// - `near_full`: the volume was at least `NEAR_FULL_FILL_PCT` used at the start (a small fast cache, writes waiting on
///   garbage collection).
/// - `fast_cache_full`: none of those; the fast (SLC) write cache filled and the rate after the cliff is the drive's direct
///   write rate to its native NAND (TLC or QLC).
///   A row whose throttle counters were not read (`throttle_unchecked`) keeps its cause, with `heat_checked` false and a sentence
///   saying heat was not ruled out. These are inferences from host readings, never vendor facts. Pure.
pub fn name_cliff_causes(rows: &mut [super::TestResult]) {
    use crate::drive_thermal::{FLAG_THROTTLED, FLAG_THROTTLE_UNCHECKED};
    let mut first_cliff: std::collections::HashMap<(u64, u32, u32, bool), u64> = std::collections::HashMap::new();
    for r in rows.iter_mut() {
        let shape = (r.bs, r.qd, r.threads, r.seq);
        let throttled = r.flags.iter().any(|f| f == FLAG_THROTTLED);
        let unchecked = r.flags.iter().any(|f| f == FLAG_THROTTLE_UNCHECKED);
        let fill = r.burst_run_state.as_ref().and_then(|s| s.fill_pct);
        let idle = r.burst_row_state.as_ref().and_then(|s| s.idle_secs_before_row);
        let temps = (r.temp_c_start, r.temp_c_end);
        let Some(c) = r.burst_run.as_mut().and_then(|b| b.actual.cache_cliff.as_mut()) else { continue };
        let mut ev = Vec::new();
        let cause = if throttled {
            ev.push("The drive's thermal counters grew or it reached its warning temperature during the row (flag throttled).".to_string());
            "heat"
        } else if let Some(first) = first_cliff.get(&shape).copied().filter(|f| (c.row_bytes as f64) < NOT_REFILLED_SHARE * *f as f64) {
            ev.push(format!("This cliff came after {} in the row; the run's first cliff of this row shape came after {}.", gb(c.row_bytes), gb(first)));
            ev.push(match idle {
                Some(s) => format!("{s:.1} s of idle before the row was not enough for the drive to empty its fast cache."),
                None => "The idle before the row was not recorded.".to_string(),
            });
            "cache_not_refilled"
        } else if let Some(f) = fill.filter(|f| *f >= NEAR_FULL_FILL_PCT) {
            ev.push(format!("The volume was {f:.1}% used at the start: little free space for the fast cache, and writes wait on garbage collection."));
            "near_full"
        } else {
            ev.push(format!("The fast write cache filled after {} in the row ({} in the run); the rate after it is the drive's direct write rate to its native NAND.", gb(c.row_bytes), gb(c.run_bytes)));
            "fast_cache_full"
        };
        if c.reference_bytes_per_sec > 0.0 {
            ev.push(format!("The rate fell from {:.0} MB/s to {:.0} MB/s ({:.0}% of it).", c.reference_bytes_per_sec / 1e6, c.post_cliff_bytes_per_sec / 1e6, 100.0 * c.post_cliff_bytes_per_sec / c.reference_bytes_per_sec));
        }
        if let (Some(a), Some(b)) = temps {
            ev.push(format!("Drive temperature {a:.0} C at the row's start, {b:.0} C at its end."));
        }
        if unchecked && !throttled {
            ev.push("Heat was not ruled out: the drive's throttle counters or thresholds were not read at both ends of the row.".to_string());
        }
        c.cause = cause.to_string();
        c.cause_evidence = ev;
        c.heat_checked = Some(!unchecked);
        first_cliff.entry(shape).or_insert(c.row_bytes);
    }
}

#[cfg(test)]
mod tests {

    fn cliff_row(row_bytes: u64, flags: &[&str], fill: Option<f64>) -> super::super::TestResult {
        use super::super::result::{BurstActual, BurstCliff, BurstRecord, BurstRunState};
        super::super::TestResult {
            flags: flags.iter().map(|f| f.to_string()).collect(),
            burst_run_state: Some(BurstRunState { fill_pct: fill, ..Default::default() }),
            burst_run: Some(BurstRecord { actual: BurstActual { cache_cliff: Some(BurstCliff { row_bytes, run_bytes: row_bytes, post_cliff_bytes_per_sec: 1.5e9, reference_bytes_per_sec: 6e9, share: 0.7, ..Default::default() }), ..Default::default() }, ..Default::default() }),
            ..Default::default()
        }
    }

    #[test]
    fn a_cliff_cause_is_named_from_the_runs_own_readings() {
        let cause = |r: &super::super::TestResult| r.burst_run.as_ref().unwrap().actual.cache_cliff.as_ref().unwrap().cause.clone();
        let mut rows = vec![
            cliff_row(40_000_000_000, &[], Some(20.0)),
            cliff_row(10_000_000_000, &[], Some(20.0)),
            cliff_row(30_000_000_000, &["throttled"], Some(20.0)),
            cliff_row(35_000_000_000, &[], Some(90.0)),
            cliff_row(38_000_000_000, &["throttle_unchecked"], None),
            super::super::TestResult::default(),
        ];
        name_cliff_causes(&mut rows);
        assert_eq!(cause(&rows[0]), "fast_cache_full", "the first cliff, cool and not full");
        assert_eq!(cause(&rows[1]), "cache_not_refilled", "a quarter of the first cliff's bytes");
        assert_eq!(cause(&rows[2]), "heat", "throttled wins over every other reading");
        assert_eq!(cause(&rows[3]), "near_full");
        assert_eq!(cause(&rows[4]), "fast_cache_full");
        let c4 = rows[4].burst_run.as_ref().unwrap().actual.cache_cliff.as_ref().unwrap();
        assert_eq!(c4.heat_checked, Some(false));
        assert!(c4.cause_evidence.iter().any(|e| e.contains("not ruled out")), "{:?}", c4.cause_evidence);
        assert!(rows[5].burst_run.is_none(), "a row with no cliff is left alone");
        // Two shapes: a 1 MiB sequential cliff after 40 GB never makes a 4 KiB random cliff after 10 GB read as not refilled.
        let mut seq = cliff_row(40_000_000_000, &[], Some(20.0));
        (seq.bs, seq.qd, seq.threads, seq.seq) = (1 << 20, 8, 1, true);
        let mut rnd = cliff_row(10_000_000_000, &[], Some(20.0));
        (rnd.bs, rnd.qd, rnd.threads, rnd.seq) = (4096, 32, 16, false);
        let mut rnd2 = rnd.clone();
        rnd2.burst_run.as_mut().unwrap().actual.cache_cliff.as_mut().unwrap().row_bytes = 4_000_000_000;
        let mut mixed = vec![seq, rnd, rnd2];
        name_cliff_causes(&mut mixed);
        assert_eq!(cause(&mixed[1]), "fast_cache_full", "another shape's cliff is not the reference");
        assert_eq!(cause(&mixed[2]), "cache_not_refilled", "the same shape's first cliff is");
        let json = serde_json::to_string(rows[0].burst_run.as_ref().unwrap()).unwrap();
        assert!(json.contains("\"cause\":\"fast_cache_full\""), "{json}");
    }
    use super::*;

    const GIB: u64 = 1024 * 1024 * 1024;
    const KIB4: u64 = 4096;
    const MIB1: u64 = 1024 * 1024;

    fn s() -> BurstSettings {
        BurstSettings::default()
    }

    // ---- Settings ----

    #[test]
    fn the_defaults_seed_every_field_and_old_configs_load() {
        let d = s();
        assert_eq!((d.min_ramp_secs, d.max_ramp_secs, d.settle_bins, d.min_window_secs), (2, 10, 10, 5));
        assert_eq!((d.settle_trend_tol, d.settle_bin_tol, d.cliff_share, d.backstop_factor), (0.10, 0.30, 0.70, 0.0));
        assert_eq!((d.cliff_confirm_ms, d.cliff_smooth_bins, d.recovery_after_write_secs, d.recovery_idle_s, d.cliff_recovery_gap_ms), (2000, 3, 60, 30, 120_000));
        // An empty object and a partial one load; the missing fields take their defaults.
        let empty: BurstSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(empty, d);
        let partial: BurstSettings = serde_json::from_str(r#"{"cliff_share":0.5,"min_window_secs":8}"#).unwrap();
        assert_eq!((partial.cliff_share, partial.min_window_secs, partial.min_ramp_secs), (0.5, 8, 2));
        // A config saved before the settings existed has no key at all.
        let cfg: crate::bench::BenchConfig = serde_json::from_str("{}").unwrap_or_default();
        assert_eq!(cfg.burst_settings, d);
    }

    #[test]
    fn the_engine_reads_the_fields_not_the_defaults() {
        // A longer minimum window and ramp change what a row is refused for and what the plan writes.
        let custom = BurstSettings { min_ramp_secs: 3, min_window_secs: 8, ..s() };
        let row = TestSpec { name: "r".into(), bs: KIB4, read_pct: 100, ramp: Some(2), secs: Some(5), ..Default::default() };
        assert!(check_row_floors(&row, 5, 64, &s()).is_none());
        assert!(check_row_floors(&row, 5, 64, &custom).unwrap().contains("ramp 2 s is below the 3 s minimum"));
        let mut unnamed = TestSpec { name: "u".into(), bs: KIB4, read_pct: 0, ..Default::default() };
        apply_to_test(&mut unnamed, true, 5, &custom);
        assert_eq!((unnamed.ramp, unnamed.ramp_cap_secs, unnamed.secs), (Some(3), Some(10), Some(8)));
        assert_eq!(unnamed.burst_settings, Some(custom));
    }

    #[test]
    fn nonsense_settings_are_refused_with_the_field_named() {
        assert!(s().validate().is_ok());
        for (bad, field) in [
            (BurstSettings { cliff_share: 1.0, ..s() }, "cliff_share"),
            (BurstSettings { cliff_share: f64::NAN, ..s() }, "cliff_share"),
            (BurstSettings { not_recovered_share: 0.0, ..s() }, "not_recovered_share"),
            (BurstSettings { settle_bins: 1, ..s() }, "settle_bins"),
            (BurstSettings { cliff_smooth_bins: 0, ..s() }, "cliff_smooth_bins"),
            (BurstSettings { max_ramp_secs: 1, ..s() }, "max_ramp_secs"),
            (BurstSettings { min_window_secs: 0, ..s() }, "min_window_secs"),
            (BurstSettings { backstop_factor: 0.5, ..s() }, "backstop_factor"),
        ] {
            let e = bad.validate().expect_err(field);
            assert!(e.contains(field) && e.starts_with("Refused: burst settings"), "{e}");
        }
    }

    #[test]
    fn the_confirm_span_is_whole_100_ms_bins_and_at_least_one() {
        assert_eq!(s().confirm_bins(), 20);
        assert_eq!(BurstSettings { cliff_confirm_ms: 350, ..s() }.confirm_bins(), 3);
        assert_eq!(BurstSettings { cliff_confirm_ms: 0, ..s() }.confirm_bins(), 1);
    }

    // ---- Row checks: time-based, no I/O floor required ----

    #[test]
    fn a_row_needs_no_io_or_byte_floor_and_a_user_floor_is_honored_not_required() {
        let t = TestSpec { name: "r".into(), bs: KIB4, read_pct: 100, ramp: Some(2), secs: Some(5), ..Default::default() };
        assert!(check_row_floors(&t, 5, 256, &s()).is_none(), "a 4 KiB row with no min_ops runs");
        let big = TestSpec { bs: MIB1, ..t.clone() };
        assert!(check_row_floors(&big, 5, 256, &s()).is_none(), "a 1 MiB row with no min_bytes runs");
        let mut floored = TestSpec { min_ops: Some(2_000_000), min_bytes: Some(8 * GIB), ..t };
        apply_to_test(&mut floored, true, 5, &s());
        assert_eq!((floored.min_ops, floored.min_bytes), (Some(2_000_000), Some(8 * GIB)), "named floors stay, none is added");
    }

    #[test]
    fn the_ramp_and_window_minimums_and_the_read_span_remain() {
        let good = TestSpec { name: "r".into(), bs: KIB4, read_pct: 100, ramp: Some(2), secs: Some(5), ..Default::default() };
        assert!(check_row_floors(&TestSpec { ramp: Some(1), ..good.clone() }, 10, 256, &s()).unwrap().contains("ramp 1 s is below the 2 s minimum"));
        assert!(check_row_floors(&TestSpec { ramp: Some(0), ..good.clone() }, 10, 256, &s()).is_some(), "a ramp named 0 is refused");
        assert!(check_row_floors(&TestSpec { ramp: None, ..good.clone() }, 10, 256, &s()).is_none(), "an unnamed ramp takes the minimum");
        assert!(check_row_floors(&TestSpec { secs: Some(4), ..good.clone() }, 10, 256, &s()).unwrap().contains("window 4 s is below the 5 s minimum"));
        assert!(check_row_floors(&TestSpec { secs: Some(0), ..good.clone() }, 10, 256, &s()).unwrap().contains("run until Stop"));
        let unnamed = TestSpec { secs: None, ..good.clone() };
        assert!(check_row_floors(&unnamed, 5, 256, &s()).is_none(), "the run's 5 s applies");
        assert!(check_row_floors(&unnamed, 4, 256, &s()).is_some(), "the run's 4 s is refused");
        // No span ceiling: a read row over a whole 2 TB file runs.
        assert!(check_row_floors(&good, 5, 2_000_000, &s()).is_none(), "a read row is never refused for its span");
    }

    #[test]
    fn apply_to_test_keeps_a_longer_ramp_and_window_and_clears_cap_and_split_bytes() {
        let mut t = TestSpec { name: "w".into(), read_pct: 0, ramp: Some(8), secs: Some(90), cap: Some(60), split_bytes: true, ..Default::default() };
        apply_to_test(&mut t, true, 5, &s());
        assert_eq!((t.ramp, t.secs, t.cap, t.split_bytes), (Some(8), Some(90), None, false));
        assert_eq!(t.ramp_cap_secs, Some(10), "the settle cap");
        let mut long = TestSpec { bs: KIB4, ramp: Some(20), ..Default::default() };
        apply_to_test(&mut long, true, 5, &s());
        assert_eq!((long.ramp, long.ramp_cap_secs), (Some(20), Some(20)), "a longer ramp is kept as a fixed ramp");
        let mut parity = TestSpec { bs: KIB4, ramp: Some(2), ..Default::default() };
        apply_to_test(&mut parity, false, 5, &s());
        assert_eq!((parity.ramp, parity.ramp_cap_secs), (Some(2), Some(2)), "a parity row keeps a fixed ramp");
        assert_eq!(parity.secs, Some(5), "an unnamed window is the run's");
    }

    #[test]
    fn a_run_outside_the_burst_protocol_loses_the_planner_keys_a_profile_carried() {
        let mut rows = vec![
            TestSpec { name: "a".into(), ramp: Some(2), ramp_cap_secs: Some(60), burst_plan: Some(Default::default()), burst_settings: Some(s()), recovery_ref_bps: Some(1.0), max_bytes: Some(5), ..Default::default() },
            TestSpec { name: "b".into(), ..Default::default() },
        ];
        clear_planner_keys(&mut rows);
        assert!(rows.iter().all(|t| t.ramp_cap_secs.is_none() && t.burst_plan.is_none() && t.burst_settings.is_none() && t.recovery_ref_bps.is_none()));
        assert_eq!((rows[0].ramp, rows[0].max_bytes), (Some(2), Some(5)), "nothing else is touched");
    }

    // ---- Settle-driven ramp ----

    fn flat(n: usize, rate: f64) -> Vec<f64> {
        vec![rate; n]
    }

    #[test]
    fn a_flat_series_is_settled_only_once_it_holds_two_windows() {
        assert!(!ramp_settled(&flat(19, 1.0e9), &s()));
        assert!(ramp_settled(&flat(20, 1.0e9), &s()));
        assert!(!ramp_settled(&[], &s()));
    }

    #[test]
    fn a_climbing_series_is_not_settled_and_a_flat_tail_after_the_climb_is() {
        let climb: Vec<f64> = (0..20).map(|i| 1.0e8 + i as f64 * 5.0e7).collect();
        assert!(!ramp_settled(&climb, &s()));
        let mut then_flat = climb;
        then_flat.extend(flat(20, 1.0e9));
        assert!(ramp_settled(&then_flat, &s()));
    }

    #[test]
    fn a_zero_or_non_finite_series_is_never_settled() {
        assert!(!ramp_settled(&flat(40, 0.0), &s()));
        let mut nan = flat(40, 1.0e9);
        nan[35] = f64::NAN;
        assert!(!ramp_settled(&nan, &s()));
        let mut inf = flat(40, 1.0e9);
        inf[25] = f64::INFINITY;
        assert!(!ramp_settled(&inf, &s()));
    }

    #[test]
    fn a_stall_in_the_last_window_or_a_step_is_not_settled_and_ordinary_noise_is() {
        let mut stall = flat(20, 1.0e9);
        stall[16] = 1.0e8;
        for v in stall.iter_mut().take(10) {
            *v = 9.1e8;
        }
        assert!(!ramp_settled(&stall, &s()));
        let noisy: Vec<f64> = (0..30).map(|i| 1.0e9 * if i % 2 == 0 { 1.1 } else { 0.9 }).collect();
        assert!(ramp_settled(&noisy, &s()));
        let mut step = flat(20, 1.0e9);
        for v in step.iter_mut().skip(10) {
            *v = 1.3e9;
        }
        assert!(!ramp_settled(&step, &s()));
    }

    #[test]
    fn the_settle_tolerances_are_the_settings() {
        let mut step = flat(20, 1.0e9);
        for v in step.iter_mut().skip(10) {
            *v = 1.3e9;
        }
        let loose = BurstSettings { settle_trend_tol: 0.35, settle_bin_tol: 0.5, ..s() };
        assert!(ramp_settled(&step, &loose));
        let tiny_window = BurstSettings { settle_bins: 4, ..s() };
        assert!(ramp_settled(&flat(8, 1.0e9), &tiny_window), "a 4-bin window needs 8 bins");
        assert!(!ramp_settled(&flat(7, 1.0e9), &tiny_window));
    }

    fn drive(tracker: &mut RampTracker, rate_at: impl Fn(f64) -> f64) -> (RampEnd, f64) {
        let mut cum = 0.0f64;
        let mut ms = 0u64;
        loop {
            ms += 50;
            cum += rate_at(ms as f64 / 1000.0) * 0.05;
            if let Some(end) = tracker.observe(std::time::Duration::from_millis(ms), cum as u64) {
                return (end, ms as f64 / 1000.0);
            }
            assert!(ms < 60_000, "the tracker never ended");
        }
    }

    #[test]
    fn a_rate_that_is_steady_from_the_start_still_ramps_the_minimum() {
        let mut t = RampTracker::new(2, 10, &s());
        let (end, at) = drive(&mut t, |_| 2.0e9);
        assert_eq!(end, RampEnd::Settled);
        assert!((2.0..2.1).contains(&at), "ended at {at} s");
    }

    #[test]
    fn a_ramp_that_climbs_for_4_seconds_ends_after_the_climb_but_before_the_cap() {
        let mut t = RampTracker::new(2, 10, &s());
        let (end, at) = drive(&mut t, |x| if x < 4.0 { 5.0e8 * x } else { 2.0e9 });
        assert_eq!(end, RampEnd::Settled);
        assert!(at > 5.0 && at < 7.0, "ended at {at} s");
    }

    #[test]
    fn a_rate_that_never_settles_ends_at_the_cap_a_fixed_ramp_at_its_length_and_the_cap_is_the_setting() {
        let mut t = RampTracker::new(2, 10, &s());
        let (end, at) = drive(&mut t, |x| 1.0e8 * 1.3f64.powf(x));
        assert_eq!(end, RampEnd::Cap);
        assert!((10.0..10.1).contains(&at), "ended at {at} s");
        let mut fixed = RampTracker::new(3, 3, &s());
        let (end, at) = drive(&mut fixed, |x| 1.0e8 * 1.3f64.powf(x));
        assert_eq!(end, RampEnd::Fixed);
        assert!((3.0..3.1).contains(&at), "ended at {at} s");
        let short_cap = BurstSettings { max_ramp_secs: 4, ..s() };
        let mut t4 = RampTracker::new(2, short_cap.max_ramp_secs, &short_cap);
        let (end, at) = drive(&mut t4, |x| 1.0e8 * 1.3f64.powf(x));
        assert_eq!(end, RampEnd::Cap);
        assert!((4.0..4.1).contains(&at), "ended at {at} s");
    }

    #[test]
    fn the_tracker_bins_by_interpolating_between_polls() {
        let mut t = RampTracker::new(2, 10, &s());
        assert_eq!(t.observe(std::time::Duration::from_millis(130), 1_300_000), None);
        assert_eq!(t.rates().len(), 1);
        assert!((t.rates()[0] - 1.0e7).abs() < 1.0, "bin 0 is {}", t.rates()[0]);
    }

    #[test]
    fn ramp_end_and_window_end_names_are_stable() {
        assert_eq!(RampEnd::Fixed.as_str(), "fixed");
        assert_eq!(RampEnd::Settled.as_str(), "settled");
        assert_eq!(RampEnd::Cap.as_str(), "cap");
        assert_eq!(RampEnd::Cliff.as_str(), "cliff");
        assert_eq!(window_end_label(false, false, false, false), "floors_met");
        assert_eq!(window_end_label(true, false, false, false), "floor_not_reached");
        assert_eq!(window_end_label(false, true, false, false), "write_byte_cap");
        assert_eq!(window_end_label(true, true, false, false), "floor_not_reached");
        assert_eq!(window_end_label(true, false, true, false), "cache_cliff", "a cliff names the end even with a floor unmet");
        assert_eq!(window_end_label(true, true, true, true), "stopped");
    }

    // ---- Cliff detector with historical per-second series ----

    /// (run, mbps, bytes_cum) of the per-second series in `cliff_series_fixture.csv`.
    fn real(run: &str) -> Vec<(f64, f64)> {
        include_str!("cliff_series_fixture.csv")
            .lines()
            .filter(|l| !l.starts_with('#') && !l.starts_with("run,"))
            .filter_map(|l| {
                let p: Vec<&str> = l.split(',').collect();
                (p.len() == 4 && p[0] == run).then(|| (p[2].parse::<f64>().unwrap() * 1.0e6, p[3].parse::<f64>().unwrap()))
            })
            .collect()
    }

    /// Feeds a per-second series as 100 ms bins (every second is ten equal bins) until the watch fires. Returns the cliff and
    /// the second it fired in.
    fn fire(series: &[(f64, f64)], settings: &BurstSettings) -> Option<(Cliff, usize)> {
        let mut w = CliffWatch::new(settings);
        for (sec, (rate, _)) in series.iter().enumerate() {
            for _ in 0..10 {
                if let Some(c) = w.push(*rate) {
                    return Some((c, sec));
                }
            }
        }
        None
    }

    #[test]
    fn the_fixture_is_the_real_series() {
        for (run, n) in [("a", 60), ("b", 60), ("c", 20)] {
            assert_eq!(real(run).len(), n, "run {run}");
        }
        let a = real("a");
        assert!(a[0].0 > 6.0e9 && a[40].0 < 4.1e9, "6.9 GB/s in cache, 3.7 to 3.9 GB/s after");
    }

    #[test]
    fn the_detector_fires_at_the_real_cache_end_of_both_runs() {
        for (run, cache_gb) in [("a", 226.2), ("b", 225.6)] {
            let series = real(run);
            let (c, at_sec) = fire(&series, &s()).unwrap_or_else(|| panic!("run {run}: no cliff"));
            let gb = c.bytes_before as f64 / 1.0e9;
            assert!((gb - cache_gb).abs() < 0.03 * cache_gb, "run {run}: cliff at {gb} GB, the real drop is at {cache_gb} GB");
            assert!((33..=36).contains(&at_sec), "run {run}: fired in second {at_sec}, 2 s after the drop at second 33");
            assert!((3.5e9..4.1e9).contains(&c.post_bytes_per_sec), "post-cliff rate {}", c.post_bytes_per_sec);
            assert!(c.reference_bytes_per_sec > 6.5e9);
        }
    }

    #[test]
    fn the_real_in_cache_seconds_and_the_first_second_never_fire() {
        for run in ["a", "b"] {
            let series = real(run);
            assert!(fire(&series[..32], &s()).is_none(), "run {run}: the 32 s of in-cache writes");
        }
    }

    #[test]
    fn a_share_of_50_percent_misses_the_real_drop_in_both_runs() {
        // The evidence for the default: the E18's post-cache rate is 53 to 57% of its in-cache rate, so a 50% share does not fire
        // in these 60 s (27 s after the cache ended). On the full runs it first fired at 394 GB and 401 GB, about 170 GB late.
        let half = BurstSettings { cliff_share: 0.5, ..s() };
        for run in ["a", "b"] {
            assert!(fire(&real(run), &half).is_none(), "run {run}");
        }
        let sixty = BurstSettings { cliff_share: 0.6, ..s() };
        assert!(fire(&real("a"), &sixty).is_some(), "60% fires, with thin margin to the 57% post-cache level");
    }

    #[test]
    fn the_worst_real_pre_cliff_second_stays_far_above_the_share() {
        for run in ["a", "b"] {
            let s32 = &real(run)[..32];
            let best = s32.iter().map(|p| p.0).fold(0.0, f64::max);
            let worst = s32.iter().map(|p| p.0).fold(f64::MAX, f64::min);
            assert!(worst / best > 0.9 && worst > 0.9 * best, "run {run}: worst second is {:.2} of the best", worst / best);
        }
    }

    fn bins(parts: &[(usize, f64)]) -> Vec<f64> {
        parts.iter().flat_map(|(n, r)| std::iter::repeat_n(*r, *n)).collect()
    }

    fn first_cliff(rates: &[f64], settings: &BurstSettings) -> Option<Cliff> {
        let mut w = CliffWatch::new(settings);
        rates.iter().find_map(|r| w.push(*r))
    }

    #[test]
    fn a_dip_that_recovers_does_not_fire_even_one_almost_as_long_as_the_hold() {
        // 3 s at 7 GB/s, a 1.9 s dip to 1 GB/s, then 3 s at 7 GB/s: the hold is 2 s of smoothed bins, so a dip under it recovers.
        let dip = bins(&[(30, 7.0e9), (19, 1.0e9), (30, 7.0e9)]);
        assert!(first_cliff(&dip, &s()).is_none());
        let stall = bins(&[(30, 7.0e9), (5, 0.0), (30, 7.0e9)]);
        assert!(first_cliff(&stall, &s()).is_none(), "a half-second stall to zero");
        // The same dip held for 2.5 s is a cliff.
        let held = bins(&[(30, 7.0e9), (25, 1.0e9), (30, 7.0e9)]);
        let c = first_cliff(&held, &s()).expect("2.5 s low");
        assert_eq!(c.at_bin, 30);
        assert_eq!(c.bytes_before, 21_000_000_000);
    }

    /// Example 4 KiB QD1 write ramp and window, in MB/s, with brief rate drops.
    const E18_Q1W_R1: [f64; 42] = [
        466.0, 552.0, 564.0, 566.0, 579.0, 582.0, 429.0, 375.0, 343.0, 341.0, 253.0, 349.0, 374.0, 364.0, 376.0, 378.0, 380.0, 386.0, 379.0,
        365.0, 282.0, 345.0, 385.0, 388.0, 382.0, 377.0, 370.0, 381.0, 367.0, 370.0, 292.0, 290.0, 329.0, 245.0, 245.0, 292.0, 206.0,
        210.0, 170.0, 164.0, 163.0, 324.0,
    ];
    /// The same drive and row, run e5 r4: a 1.2 s housekeeping drop (window bins 34 to 41).
    const E18_Q1W_R4_WINDOW: [f64; 50] = [
        383.0, 370.0, 374.0, 373.0, 361.0, 245.0, 323.0, 374.0, 385.0, 383.0, 367.0, 374.0, 337.0, 384.0, 368.0, 275.0, 350.0, 367.0, 380.0,
        383.0, 370.0, 366.0, 372.0, 380.0, 378.0, 270.0, 316.0, 365.0, 347.0, 379.0, 367.0, 376.0, 371.0, 340.0, 214.0, 164.0, 195.0,
        138.0, 127.0, 150.0, 164.0, 282.0, 376.0, 382.0, 362.0, 267.0, 325.0, 365.0, 381.0, 382.0,
    ];

    #[test]
    fn the_e18_q1_write_housekeeping_drops_are_not_a_cliff() {
        let mb = |v: &[f64]| v.iter().map(|x| x * 1.0e6).collect::<Vec<f64>>();
        // As the runner feeds it: the ramp bins, the anchor at the settled rate, then the window bins (r1's, then r4's after).
        let mut w = CliffWatch::new(&s());
        let (ramp, window) = E18_Q1W_R1.split_at(24);
        assert!(mb(ramp).iter().all(|r| w.push(*r).is_none()));
        w.anchor(366.354071e6);
        let mut rest = mb(window);
        rest.extend(mb(&E18_Q1W_R4_WINDOW));
        assert!(rest.iter().all(|r| w.push(*r).is_none()), "a drop under 2 s is the drive's housekeeping, not its cache end");
        // The old 1 s span with the start-up peak as reference fired on r1 (the false stop this replaces).
        let old = BurstSettings { cliff_confirm_ms: 1000, ..s() };
        assert!(first_cliff(&mb(&E18_Q1W_R1), &old).is_some());
    }

    #[test]
    fn the_anchor_replaces_the_start_up_peak_and_ignores_a_bad_rate() {
        // 0.6 s at 2x the settled rate, then settled (anchored at 1 s, before any span can confirm): a later 80% level is no
        // cliff; unanchored it is.
        let series = bins(&[(6, 2.0e9), (24, 1.0e9), (40, 0.8e9)]);
        let mut a = CliffWatch::new(&s());
        let mut fired = false;
        for (i, r) in series.iter().enumerate() {
            if i == 10 {
                a.anchor(f64::NAN);
                a.anchor(1.0e9);
            }
            fired |= a.push(*r).is_some();
        }
        assert!(!fired, "80% of the settled rate is over the 70% share");
        assert!(first_cliff(&series, &s()).is_some(), "the running peak (1.6 GB/s 1 s mean) puts 0.8 GB/s under 70%");
    }

    #[test]
    fn noise_around_a_flat_rate_never_fires_and_noise_around_a_low_level_still_does() {
        // +-25% per 100 ms bin, deterministic.
        let noisy = |level: f64, n: usize, seed: &mut u64| -> Vec<f64> {
            (0..n)
                .map(|_| {
                    *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                    level * (0.75 + 0.5 * ((*seed >> 33) as f64 / (1u64 << 31) as f64))
                })
                .collect()
        };
        let mut seed = 7u64;
        let flat_noisy = noisy(1.0e9, 600, &mut seed);
        assert!(first_cliff(&flat_noisy, &s()).is_none(), "1 min of noisy flat rate");
        let mut series = noisy(1.0e9, 50, &mut seed);
        series.extend(noisy(0.5e9, 50, &mut seed));
        let c = first_cliff(&series, &s()).expect("a noisy halving is a cliff");
        assert!((48..=56).contains(&c.at_bin), "{}", c.at_bin);
    }

    #[test]
    fn the_share_and_the_hold_are_the_settings() {
        // 64% of the earlier rate for 2.5 s.
        let series = bins(&[(30, 7.0e9), (25, 4.5e9), (30, 7.0e9)]);
        assert!(first_cliff(&series, &s()).is_some(), "under the 70% default");
        assert!(first_cliff(&series, &BurstSettings { cliff_share: 0.5, ..s() }).is_none(), "not under 50%");
        assert!(first_cliff(&series, &BurstSettings { cliff_confirm_ms: 3000, ..s() }).is_none(), "not held for 3 s");
        assert!(first_cliff(&series, &BurstSettings { cliff_confirm_ms: 500, ..s() }).is_some());
    }

    #[test]
    fn a_cliff_cannot_fire_before_three_seconds_and_a_zero_or_bad_rate_is_a_stall() {
        let early = bins(&[(10, 7.0e9), (20, 1.0e9)]);
        assert!(first_cliff(&early, &s()).is_none(), "30 bins: the reference window and the span are all there is");
        let mut w = CliffWatch::new(&s());
        assert!(w.is_empty());
        for _ in 0..30 {
            assert!(w.push(7.0e9).is_none());
        }
        let mut fired = None;
        for _ in 0..20 {
            if let Some(c) = w.push(f64::NAN) {
                fired = Some(c);
                break;
            }
        }
        assert!(fired.is_some(), "NaN reads as a stall");
        assert!(w.push(0.0).is_none(), "once fired it stays quiet");
        assert!(w.len() > 30);
        assert!(first_cliff(&bins(&[(40, 0.0)]), &s()).is_none(), "a row that never wrote has no reference");
    }

    /// Feeds (rate, host cpu) bins to a fresh watch; returns the first cliff.
    fn first_cliff_host(parts: &[(usize, f64, Option<f32>)], settings: &BurstSettings) -> Option<Cliff> {
        let mut w = CliffWatch::new(settings);
        parts.iter().flat_map(|(n, r, c)| std::iter::repeat_n((*r, *c), *n)).find_map(|(r, c)| w.push_host(r, c))
    }

    #[test]
    fn a_drop_with_the_host_quiet_is_a_cliff() {
        // Host CPU 10% in every bin: the same drop as `a_dip_that_recovers...`'s held case fires.
        let parts = [(30, 7.0e9, Some(10.0)), (25, 1.0e9, Some(10.0)), (30, 7.0e9, Some(10.0))];
        let c = first_cliff_host(&parts, &s()).expect("a quiet-host drop is a cliff");
        assert_eq!(c.at_bin, 30);
        assert_eq!(c.bytes_before, 21_000_000_000);
    }

    #[test]
    fn the_same_drop_in_host_stalled_bins_is_not_a_cliff() {
        // The low bins ran with the host at 99% CPU: skipped, so the hold is never confirmed.
        let parts = [(30, 7.0e9, Some(10.0)), (25, 1.0e9, Some(99.0)), (30, 7.0e9, Some(10.0))];
        assert!(first_cliff_host(&parts, &s()).is_none(), "a host stall is not a drive drop");
        let mut w = CliffWatch::new(&s());
        for (n, r, c) in parts {
            for _ in 0..n {
                w.push_host(r, c);
            }
        }
        assert_eq!(w.host_stall_bins(), 25, "the 25 stalled bins are counted, not read");
    }

    #[test]
    fn a_stalled_bin_neither_confirms_nor_resets_the_hold() {
        // 1.5 s of low rate, then 0.5 s of stalled bins (skipped, not a reset), then 1 s more low: the hold is 2 s of kept bins.
        let parts = [(30, 7.0e9, Some(10.0)), (15, 1.0e9, Some(10.0)), (5, 1.0e9, Some(99.0)), (10, 1.0e9, Some(10.0))];
        assert!(first_cliff_host(&parts, &s()).is_some(), "the stalled bins do not break the low run");
    }

    #[test]
    fn unknown_host_cpu_is_never_a_stall() {
        let parts = [(30, 7.0e9, None), (25, 1.0e9, None), (30, 7.0e9, None)];
        assert!(first_cliff_host(&parts, &s()).is_some(), "no CPU reading keeps the old behaviour");
    }

    #[test]
    fn the_real_e18_drop_fires_in_the_same_second_with_the_host_quiet() {
        for run in ["a", "b"] {
            let series = real(run);
            let (base, base_sec) = fire(&series, &s()).expect("cliff");
            let mut w = CliffWatch::new(&s());
            let mut quiet = None;
            'outer: for (sec, (rate, _)) in series.iter().enumerate() {
                for _ in 0..10 {
                    if let Some(c) = w.push_host(*rate, Some(12.0)) {
                        quiet = Some((c, sec));
                        break 'outer;
                    }
                }
            }
            let (c, sec) = quiet.expect("cliff with host CPU 12%");
            assert_eq!((sec, c.bytes_before), (base_sec, base.bytes_before), "run {run}");
            assert_eq!(w.host_stall_bins(), 0);
        }
    }

    #[test]
    fn the_host_stall_line_is_a_setting_and_is_validated() {
        assert_eq!(s().host_stall_cpu_pct, 90.0);
        assert!(BurstSettings { host_stall_cpu_pct: 0.0, ..s() }.validate().unwrap_err().contains("host_stall_cpu_pct"));
        assert!(BurstSettings { host_stall_cpu_pct: 100.5, ..s() }.validate().is_err());
        assert!(BurstSettings { host_stall_cpu_pct: 100.0, ..s() }.validate().is_ok());
    }

    #[test]
    fn the_settled_rate_the_not_recovered_check_and_the_backstop() {
        let r = [flat(5, 1.0), flat(10, 4.0e9)].concat();
        assert_eq!(settled_rate(&r, &s()), Some(4.0e9));
        assert_eq!(settled_rate(&flat(9, 1.0e9), &s()), None);
        assert_eq!(settled_rate(&flat(20, 0.0), &s()), None);
        assert!(is_not_recovered(3.0e9, Some(6.9e9), &s()), "43% of the earlier rate");
        assert!(!is_not_recovered(6.5e9, Some(6.9e9), &s()));
        assert!(!is_not_recovered(1.0, None, &s()), "no earlier rate, nothing to compare");
        assert!(is_not_recovered(4.0, Some(10.0), &BurstSettings { not_recovered_share: 0.5, ..s() }));
        assert!(!is_not_recovered(6.0, Some(10.0), &BurstSettings { not_recovered_share: 0.5, ..s() }));
        // Off by default; set to 1.5: 1.5 x 4 GB/s x 10 s = 60 GB; no rate, no backstop.
        assert_eq!(backstop_bytes(4.0e9, 10, &s()), None, "off by default");
        assert_eq!(backstop_bytes(4.0e9, 10, &BurstSettings { backstop_factor: 1.5, ..s() }), Some(60_000_000_000));
        assert_eq!(backstop_bytes(4.0e9, 10, &BurstSettings { backstop_factor: 2.0, ..s() }), Some(80_000_000_000));
        assert_eq!(backstop_bytes(0.0, 10, &s()), None);
        assert_eq!(backstop_bytes(f64::NAN, 10, &s()), None);
    }

    #[test]
    fn a_rows_write_seconds_are_its_ramp_cap_plus_its_window() {
        let w = TestSpec { read_pct: 0, ramp: Some(2), ramp_cap_secs: Some(10), secs: Some(5), ..Default::default() };
        assert_eq!(row_write_secs(&w), 15);
        let fixed = TestSpec { ramp_cap_secs: Some(2), ..w.clone() };
        assert_eq!(row_write_secs(&fixed), 7);
        assert_eq!(row_write_secs(&TestSpec { ramp_cap_secs: None, ..w }), 7);
    }

    // ---- The record ----

    fn sample_record() -> super::super::result::BurstRecord {
        use super::super::result::{BurstActual, BurstCliff, BurstRecord};
        let t = TestSpec { bs: KIB4, ramp: Some(2), ramp_cap_secs: Some(10), secs: Some(5), read_pct: 0, ..Default::default() };
        BurstRecord {
            planned: planned_record(&t, 2, 5_000, vec!["n".into()]),
            actual: BurstActual {
                ramp_secs: 3.2,
                ramp_end: RampEnd::Settled.as_str().into(),
                ramp_ops: 600_000,
                ramp_bytes: 2_457_600_000,
                ramp_series_bytes_per_s: vec![1.0e9, 1.1e9],
                window_secs: 5.01,
                ops: 1_250_000,
                bytes: 5_120_000_000,
                window_end: "cache_cliff".into(),
                cache_cliff: Some(BurstCliff { at_secs: 4.1, row_bytes: 12_000_000_000, run_bytes: 20_000_000_000, post_cliff_bytes_per_sec: 3.8e9, reference_bytes_per_sec: 6.9e9, share: 0.7, ..Default::default() }),
                not_recovered: false,
                settled_bytes_per_sec: Some(6.9e9),
                backstop_bytes: Some(103_500_000_000),
                host_stall_bins: 0,
            },
        }
    }

    #[test]
    fn the_planned_record_states_the_row_as_it_will_run() {
        let t = TestSpec { bs: KIB4, ramp: Some(2), ramp_cap_secs: Some(10), secs: Some(5), min_ops: Some(1_000_000), read_pct: 0, ..Default::default() };
        let p = planned_record(&t, 2, 5_000, vec!["note".into()]);
        assert_eq!((p.ramp_min_secs, p.ramp_cap_secs, p.window_secs, p.min_ops, p.min_bytes), (2, 10, 5, 1_000_000, 0));
        assert_eq!((p.write_secs_per_pass, p.passes, p.gap_ms), (15, 2, 5_000));
        assert_eq!((p.write_bytes_per_pass, p.write_budget_bytes, p.calibration_ops_per_sec), (0, 0, 0.0), "no byte budget or calibration any more");
        assert_eq!(p.notes, vec!["note".to_string()]);
        let r = TestSpec { read_pct: 100, ramp: Some(2), ramp_cap_secs: Some(10), secs: Some(5), ..Default::default() };
        assert_eq!(planned_record(&r, 1, 0, vec![]).write_secs_per_pass, 0);
        let plain = TestSpec { ramp: Some(2), secs: Some(5), ..Default::default() };
        assert_eq!(planned_record(&plain, 1, 0, vec![]).ramp_cap_secs, 2, "no settle cap: a fixed ramp");
    }

    #[test]
    fn a_run_saved_before_the_burst_record_still_loads_without_one() {
        use super::super::result::{BurstActual, BurstPlanned, TestResult};
        let old: TestResult = serde_json::from_value(serde_json::json!({"name":"o","bs":4096,"qd":1,"threads":1,"seq":false,"read_pct":100,"pre":false,"passes":1,"pass_mbps":[1.0],"secs":1.0,"bytes_r":0,"bytes_w":0,"ops_r":0,"ops_w":0,"mbps":1.0,"iops":1.0,"lat_avg_us":1.0,"p50_us":1.0,"p95_us":1.0,"p99_us":1.0,"p999_us":1.0,"p9999_us":1.0,"p99999_us":1.0,"p999999_us":1.0,"max_us":1.0,"slowest_pct":null,"retested":false,"steady":null,"steady_at_s":0.0,"hist":[],"series":[]})).unwrap();
        assert!(old.burst_run.is_none());
        assert!(serde_json::to_value(&old).unwrap().get("burst_run").is_none());
        // A burst row saved by the previous build (budget and calibration fields, no cliff fields) loads with the new ones empty.
        let prev: BurstActual = serde_json::from_str(r#"{"ramp_secs":2.0,"ramp_end":"byte_cap","ramp_ops":1,"ramp_bytes":2,"ramp_series_bytes_per_s":[],"window_secs":5.0,"ops":3,"bytes":4,"window_end":"write_byte_cap"}"#).unwrap();
        assert_eq!((prev.ramp_end.as_str(), prev.cache_cliff.clone(), prev.not_recovered), ("byte_cap", None, false));
        let planned: BurstPlanned = serde_json::from_str(r#"{"ramp_min_secs":2,"write_budget_bytes":113100000000,"calibration_ops_per_sec":19000.0}"#).unwrap();
        assert_eq!((planned.write_budget_bytes, planned.write_secs_per_pass), (113_100_000_000, 0));
    }

    #[test]
    fn the_burst_record_round_trips_on_a_row_and_on_a_pass() {
        use super::super::result::{PassDetail, TestResult};
        let rec = sample_record();
        let row = TestResult { name: "w".into(), burst_run: Some(rec.clone()), ..Default::default() };
        let json = serde_json::to_string(&row).unwrap();
        assert!(json.contains("\"window_end\":\"cache_cliff\"") && json.contains("post_cliff_bytes_per_sec"), "{json}");
        let back: TestResult = serde_json::from_str(&json).unwrap();
        assert_eq!(back.burst_run, Some(rec.clone()));
        let pass = PassDetail::of(&row, false);
        assert_eq!(pass.burst_actual, Some(rec.actual.clone()));
        let pb: PassDetail = serde_json::from_str(&serde_json::to_string(&pass).unwrap()).unwrap();
        assert_eq!(pb.burst_actual, Some(rec.actual));
        let old: PassDetail = serde_json::from_str("{}").unwrap();
        assert!(old.burst_actual.is_none());
    }

    #[test]
    fn the_test_spec_echo_carries_the_plan_and_loads_without_it() {
        let rec = sample_record();
        let t = TestSpec { name: "w".into(), bs: KIB4, ramp_cap_secs: Some(10), burst_plan: Some(rec.planned.clone()), ..Default::default() };
        let back: TestSpec = serde_json::from_str(&serde_json::to_string(&t).unwrap()).unwrap();
        assert_eq!(back.burst_plan, Some(rec.planned));
        assert_eq!(back.ramp_cap_secs, Some(10));
        let plain: TestSpec = serde_json::from_str(r#"{"name":"x","bs":4096,"qd":1,"seq":false,"read_pct":100}"#).unwrap();
        assert_eq!((plain.ramp_cap_secs, plain.burst_plan.clone(), plain.burst_settings.clone(), plain.recovery_ref_bps), (None, None, None, None));
        assert!(serde_json::to_value(&plain).unwrap().get("burst_plan").is_none());
    }
}
