//! SNIA Solid State Storage Performance Test Specification (PTS) 2.0.2, sections 4 and 7 to 10: the IOPS,
//! Throughput, Latency and Write Saturation tests exactly as the standard writes them. The spec text this follows
//! (pseudo code 7.2, 8.2, 9.2, 10.2; steady state 2.1.24; basic flow figure 4-1):
//!
//! - Every test: Purge, then (except WSAT) Workload Independent Pre-conditioning (WIPC) of 2x user capacity with
//!   SEQ writes over the whole ActiveRange, then the test loop. Random data pattern. Between the two, `bench::runner`
//!   runs the quiet check (the CPU and disk gate: it samples the machine for a few seconds and adds no fixed pause; a
//!   failure is a warning named in the deviations, never a refusal). WIPC has no time limit: it runs until 2x user
//!   capacity is written.
//!   PTS-E: write cache disabled (WCD), ActiveRange 100%. PTS-C: write cache enabled (WCE), ActiveRange 75%.
//! - A Round is the whole matrix at 1 minute per cell, in the spec's loop order. Up to 25 Rounds; the
//!   Measurement Window is the last five. Steady state: range <= 20% and best-fit slope excursion <= 10% of the
//!   window mean, for every tracking variable.
//! - IOPS: R/W mix 100/0, 95/5, 65/35, 50/50, 35/65, 5/95, 0/100 (outer) by block size 1024K, 128K, 64K, 32K, 16K,
//!   8K, 4K, 0.5K (inner), random. Tracking: 0/100 4K, 65/35 64K, 100/0 1024K IOPS. QD/TC operator choice,
//!   recommended PTS-E QD32 TC4, PTS-C QD16 TC2, the same for WIPC and test.
//! - Throughput: a separate test per block size (128K, 1024K), each with its own purge and a WIPC at that block
//!   size. TC 1, QD operator choice (recommended 32). Round: SEQ 100/0 then 0/100, 1 minute each; tracking MB/s.
//!   Sequential access continues across steps over the whole ActiveRange.
//! - Latency: QD 1, TC 1 (WIPC too). R/W 100/0, 65/35, 0/100 (outer) by 8K, 4K, 0.5K (inner), random; tracking
//!   0/100 4K average latency. Then 20 minutes of RND 4K writes for average, five nines and maximum response time.
//! - WSAT: purge, then RND 4K writes (QD/TC as IOPS) until 4x user capacity is written or 6 hours pass, recording
//!   every minute.
//!
//! This module only plans and judges; `bench::run` executes each cell on the configured target and states every
//! departure from the standard in `PtsReport::deviations` (a run is labelled PTS 2.0.2 only when that list is
//! empty).

use crate::bench::{SizeLine, SizeMixRecord, TestResult, TestSpec};
use crate::stats::window_stats;
use serde::{Deserialize, Serialize};

pub const STANDARD: &str = "SNIA SSS PTS 2.0.2";
pub const KIB: u64 = 1024;
pub const MEASUREMENT_WINDOW: usize = 5;
pub const MAX_ROUNDS: u32 = 25;
pub const CELL_SECS: u64 = 60;
pub const LAT_CONFIDENCE_SECS: u64 = 20 * 60;
pub const WSAT_HOURS: u64 = 6;
pub const WSAT_CAPACITY_MULTIPLE: u64 = 4;
pub const WIPC_CAPACITY_MULTIPLE: u64 = 2;
/// Steady-state limits of 2.1.24 over the measurement window: range and best-fit slope excursion, percent of the mean.
pub const STEADY_RANGE_PCT: f64 = 20.0;
pub const STEADY_SLOPE_PCT: f64 = 10.0;

pub const IOPS_RW: [u32; 7] = [100, 95, 65, 50, 35, 5, 0];
pub const IOPS_BS: [u64; 8] = [1024 * KIB, 128 * KIB, 64 * KIB, 32 * KIB, 16 * KIB, 8 * KIB, 4 * KIB, 512];
pub const IOPS_TRACK: [(u32, u64); 3] = [(0, 4 * KIB), (65, 64 * KIB), (100, 1024 * KIB)];
pub const LAT_RW: [u32; 3] = [100, 65, 0];
pub const LAT_BS: [u64; 3] = [8 * KIB, 4 * KIB, 512];
pub const LAT_TRACK: (u32, u64) = (0, 4 * KIB);
/// The engine's fine response-time histogram (v3, `bench/mod.rs` PER_OCTAVE): buckets per octave, bucket count, and the
/// top of the last bucket in microseconds (2^24 us, 16.8 s). A bucket past the top is not counted anywhere.
const FINE_PER_OCTAVE: f64 = 64.0;
const FINE_BINS: usize = 1536;
const FINE_TOP_US: f64 = 16_777_216.0;

#[derive(Deserialize, Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PtsTest {
    Iops,
    #[serde(rename = "throughput_128k")]
    Throughput128k,
    #[serde(rename = "throughput_1024k")]
    Throughput1024k,
    Latency,
    Wsat,
    /// Clause 11: idle waits, write-burst cycles and a return to baseline, per wait state.
    HostIdleRecovery,
    /// Clause 12: three time-bounded sustained segments with 1-minute logging.
    CrossStimulusRecovery,
    /// Clause 13: the composite block-size workload (executed by `execute_cbw`).
    CompositeBlockSize,
    /// Clause 14, "DIRTH / TC-QD sweep" (executed by `execute_dirth`).
    Dirth,
}

/// CBW's Table 13-1 block sizes below 4 KiB (0.5, 1, 1.5, 2, 2.5, 3, 3.5 KiB) are whole 512-byte sectors only, and DIRTH's
/// access block size (14.2 step 2.2) must be a whole number of sectors. A drive whose logical sector is `logical_sector`
/// bytes cannot address the others, so the test refuses before any drive work. None = it can run.
pub fn cbw_sector_refusal(plan: &PtsPlan, logical_sector: u64) -> Option<String> {
    if logical_sector <= 512 {
        return None;
    }
    match plan.test {
        PtsTest::CompositeBlockSize => Some(format!(
            "Refused: Composite Block Size Workload (SNIA PTS 2.0.2 clause 13.2 2.1.3) needs the 0.5, 1, 1.5, 2, 2.5, 3 and 3.5 KiB sizes of Table 13-1, which a {logical_sector}-byte logical sector cannot address. Set LBA format 0 (512-byte sectors) for the purge, or use a drive that runs 512-byte sectors."
        )),
        PtsTest::Dirth => {
            let bs = dirth_access(plan).0;
            (!bs.is_multiple_of(logical_sector)).then(|| {
                format!("Refused: DIRTH / TC-QD sweep (SNIA PTS 2.0.2 clause 14.2 step 2.2) runs its access pattern at {}, which a {logical_sector}-byte logical sector cannot address. Choose a block size that is a multiple of {logical_sector} bytes, or use a drive that runs 512-byte sectors.", bs_label(bs))
            })
        }
        _ => None,
    }
}

/// The same refusal for the sector size a purge is about to format to. `target_bytes` is the data size Identify Namespace lists
/// for the requested LBA format (`purge::lba_format_target`, carried in the purge plan), never an assumption about what the
/// format number means. None = no format change is planned: the drive's current sector is checked by `cbw_sector_refusal`.
/// Called before the purge is sent, so a target that is not 512 B refuses the run with nothing changed on the drive.
pub fn cbw_target_sector_refusal(plan: &PtsPlan, target_bytes: Option<u32>) -> Option<String> {
    target_bytes.and_then(|b| cbw_sector_refusal(plan, u64::from(b)))
}

/// DIRTH's access pattern (14.2 step 2.2): (block size in bytes, read %). The defaults are the note-7 Mixed/OLTP workload,
/// RND 8 KiB RW65, which the operator may change.
pub fn dirth_access(plan: &PtsPlan) -> (u64, u32) {
    (plan.access_bs.unwrap_or(8 * KIB), plan.access_read_pct.unwrap_or(65))
}

/// DIRTH refuses an access pattern the standard cannot run before any step: a zero block size, or a read percentage over
/// 100. None = the pattern is usable.
pub fn dirth_access_refusal(plan: &PtsPlan) -> Option<String> {
    let (bs, read) = dirth_access(plan);
    if bs == 0 {
        return Some("Refused: DIRTH / TC-QD sweep (SNIA PTS 2.0.2 clause 14.2 step 2.2) needs one block size; the plan sets 0.".into());
    }
    (read > 100).then(|| format!("Refused: DIRTH / TC-QD sweep (SNIA PTS 2.0.2 clause 14.2 step 2.2): the read mix is a percentage; the plan sets {read}%."))
}

#[allow(dead_code)] // no caller in the tree yet
fn test_title(test: PtsTest) -> &'static str {
    match test {
        PtsTest::HostIdleRecovery => "Host Idle Recovery",
        PtsTest::CrossStimulusRecovery => "Cross Stimulus Recovery",
        PtsTest::CompositeBlockSize => "Composite Block Size Workload",
        PtsTest::Dirth => "DIRTH / TC-QD sweep",
        _ => "PTS test",
    }
}

/// Schedule of a planned cell beyond its TestSpec. Each field is used only by the test named in its comment; the rest
/// stay zero or empty.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Phase {
    /// HIR: seconds of 4 KiB writes at the start of each cycle (5 s).
    pub write_secs: u64,
    /// HIR: idle seconds after each write burst (the wait state's idle, 5/10/15/25/50 s).
    pub idle_secs: u64,
    /// HIR: write-burst-then-idle cycles per wait state (360).
    pub cycles: u32,
    /// HIR: continuous 4 KiB writes that return the drive to baseline after the cycles (1800 s).
    pub baseline_secs: u64,
    /// XSR: 1-minute logging interval inside a sustained segment (60 s).
    pub log_secs: u64,
    /// CBW: block-size mix as (block size in bytes, percent of I/O), Table 13-1 (`CBW_MIX`); see `cbw_rows`.
    pub mix: Vec<(u64, u32)>,
    /// CBW: access-range skew as (percent of accesses, percent of LBAs), Table 13-2.
    pub skew: Vec<(u32, u32)>,
}

#[derive(Deserialize, Serialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum PtsClass {
    /// PTS-E: write cache disabled, ActiveRange 100%.
    #[default]
    Enterprise,
    /// PTS-C: write cache enabled, ActiveRange 75%.
    Client,
}

#[derive(Deserialize, Serialize, Clone, Debug, PartialEq)]
pub struct PtsPlan {
    #[serde(default)]
    pub report_fields: std::collections::BTreeMap<String, String>,
    /// Refuse known departures before the purge. Report runtime departures separately.
    #[serde(default)]
    pub strict: bool,
    pub test: PtsTest,
    #[serde(default)]
    pub class: PtsClass,
    /// OIO/Thread where the spec leaves it to the operator (IOPS, WSAT, Throughput). None = the recommended value.
    #[serde(default)]
    pub qd: Option<u32>,
    /// Thread count where the spec leaves it to the operator (IOPS, WSAT). None = the recommended value.
    #[serde(default)]
    pub threads: Option<u32>,
    /// Figure 4-1 step 4b(i): keep running past Round 25 until steady state. Default: stop at Round 25 (4b(ii)).
    #[serde(default)]
    pub continue_past_max: bool,
    /// Seconds per cell. The standard says 60; anything else is listed as a deviation. Only for tests and dry runs.
    #[serde(default)]
    pub cell_secs: Option<u64>,
    /// Small-range quick runs: test only the first N GiB of the drive, and pre-condition (WIPC) 2x that range, so
    /// every LBA the test reads holds written data. A departure from the standard's ActiveRange (listed).
    #[serde(default)]
    pub active_range_gib: Option<u64>,
    /// Format the drive to this LBA format during the purge (the tested E18 offers 0 = 512 B and 1 = 4096 B), so block sizes below
    /// its current LBA size can run. None = keep the drive's format. Only the Format purge route can do it.
    #[serde(default)]
    pub lba_format: Option<u8>,
    /// Optional time cap the user sets on the WIPC (seconds). None = no cap, as the standard has. A cap is listed as a
    /// departure: a WIPC stopped early is not a 2x user capacity pre-conditioning.
    #[serde(default)]
    pub wipc_cap_secs: Option<u64>,
    /// WSAT time bound in whole hours. None = the standard's 6 hours (clause 10.2 step 2.2), which is only the default of this
    /// setting: any other value is a departure from the standard, named in the report.
    #[serde(default)]
    pub wsat_max_hours: Option<u64>,
    /// DIRTH (14.2 step 2.2): the one block size of the access pattern, in bytes. None = 8 KiB (the note-7 Mixed/OLTP workload).
    #[serde(default)]
    pub access_bs: Option<u64>,
    /// DIRTH (14.2 step 2.2): the access pattern's read percentage. None = 65 (RND 8 KiB RW65, the note-7 Mixed/OLTP workload).
    #[serde(default)]
    pub access_read_pct: Option<u32>,
}

impl PtsPlan {
    pub fn cell_secs(&self) -> u64 {
        self.cell_secs.unwrap_or(CELL_SECS).max(1)
    }
    pub fn active_range_pct(&self) -> u64 {
        // CBW (13.2 3.2) and DIRTH (14.3 2.2) run the ActiveRange at 100% for every drive class.
        if matches!(self.test, PtsTest::CompositeBlockSize | PtsTest::Dirth) {
            return 100;
        }
        match self.class {
            PtsClass::Enterprise => 100,
            PtsClass::Client => 75,
        }
    }
    /// (OIO/Thread, Thread Count) for the whole test, WIPC included (3.6: the same for all steps).
    pub fn qd_tc(&self) -> (u32, u32) {
        let (rq, rt) = match self.class {
            PtsClass::Enterprise => (32, 4),
            PtsClass::Client => (16, 2),
        };
        match self.test {
            PtsTest::Iops | PtsTest::Wsat => (self.qd.unwrap_or(rq).max(1), self.threads.unwrap_or(rt).max(1)),
            PtsTest::Throughput128k | PtsTest::Throughput1024k => (self.qd.unwrap_or(32).max(1), 1),
            PtsTest::Latency => (1, 1),
            // HIR: the recommended QD/TC of 11.2 2.2 to 2.3 (E T4 Q32, C T2 Q16), overridable like IOPS.
            PtsTest::HostIdleRecovery => match self.class {
                PtsClass::Enterprise => (self.qd.unwrap_or(32).max(1), self.threads.unwrap_or(4).max(1)),
                PtsClass::Client => (self.qd.unwrap_or(16).max(1), self.threads.unwrap_or(2).max(1)),
            },
            // XSR: T1 Q32 for the SEQ groups (12.2 2.1.2 to 2.1.3).
            PtsTest::CrossStimulusRecovery => (self.qd.unwrap_or(32).max(1), 1),
            // CBW and DIRTH: the WIPC and pre-write QD/TC; the sweep sets its own QD and TC per cell.
            PtsTest::CompositeBlockSize | PtsTest::Dirth => (self.qd.unwrap_or(32).max(1), self.threads.unwrap_or(32).max(1)),
        }
    }
    pub fn metric(&self) -> Metric {
        match self.test {
            PtsTest::Iops | PtsTest::Wsat | PtsTest::HostIdleRecovery | PtsTest::CompositeBlockSize | PtsTest::Dirth => Metric::Iops,
            PtsTest::Throughput128k | PtsTest::Throughput1024k | PtsTest::CrossStimulusRecovery => Metric::MBps,
            PtsTest::Latency => Metric::AvgLatencyUs,
        }
    }
    pub fn title(&self) -> &'static str {
        match self.test {
            PtsTest::Iops => "IOPS",
            PtsTest::Throughput128k => "Throughput 128KiB",
            PtsTest::Throughput1024k => "Throughput 1024KiB",
            PtsTest::Latency => "Latency",
            PtsTest::Wsat => "Write Saturation",
            PtsTest::HostIdleRecovery => "Host Idle Recovery",
            PtsTest::CrossStimulusRecovery => "Cross Stimulus Recovery",
            PtsTest::CompositeBlockSize => "Composite Block Size Workload",
            PtsTest::Dirth => "DIRTH / TC-QD sweep",
        }
    }
}

#[derive(Deserialize, Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Metric {
    Iops,
    #[serde(rename = "mb_s")]
    MBps,
    AvgLatencyUs,
}

impl Metric {
    pub fn of(self, r: &TestResult) -> f64 {
        match self {
            Metric::Iops => r.iops,
            Metric::MBps => r.mbps,
            Metric::AvgLatencyUs => r.lat_avg_us,
        }
    }
}

fn bs_label(bs: u64) -> String {
    if bs.is_multiple_of(1024 * KIB) && bs >= 1024 * KIB && bs != 1024 * KIB {
        format!("{}MiB", bs / (1024 * KIB))
    } else if bs.is_multiple_of(KIB) {
        format!("{}KiB", bs / KIB)
    } else {
        format!("{}KiB", bs as f64 / KIB as f64)
    }
}

fn rw_label(read_pct: u32) -> String {
    format!("{}/{}", read_pct, 100 - read_pct.min(100))
}

fn spec(name: String, seq: bool, bs: u64, read_pct: u32, qd: u32, threads: u32, range_mb: Option<u64>) -> TestSpec {
    TestSpec { name, bs, qd, threads, seq, read_pct, range_mb, ..Default::default() }
}

/// ActiveRange in MB of the target (None = the whole target, ActiveRange 100%).
pub fn active_range_mb(plan: &PtsPlan, target_bytes: u64) -> Option<u64> {
    let pct = (plan.active_range_pct() < 100).then(|| (target_bytes / (1024 * 1024)) * plan.active_range_pct() / 100);
    match plan.active_range_gib {
        Some(g) => Some(pct.unwrap_or(target_bytes / (1024 * 1024)).min(g * 1024)),
        None => pct,
    }
}

/// Bytes WIPC must write: 2x user capacity, or 2x the small range when one is set.
pub fn wipc_target_bytes(plan: &PtsPlan, user_capacity: u64, target_bytes: u64) -> u64 {
    match plan.active_range_gib {
        Some(_) => active_range_mb(plan, target_bytes).unwrap_or(0).saturating_mul(1024 * 1024).saturating_mul(WIPC_CAPACITY_MULTIPLE),
        None => user_capacity.saturating_mul(WIPC_CAPACITY_MULTIPLE),
    }
}

/// Workload Independent Pre-conditioning: 2x user capacity, SEQ writes at 128KiB (1024KiB for the 1024KiB
/// Throughput test), over the whole ActiveRange, at the test's QD/TC. None for WSAT (purge only).
pub fn wipc(plan: &PtsPlan, user_capacity: u64, target_bytes: u64) -> Option<TestSpec> {
    let bs = match plan.test {
        // WSAT starts from the purged drive (10.2); HIR and XSR have no SEQ WIPC (11.2 3, 12.2 step 1).
        PtsTest::Wsat | PtsTest::HostIdleRecovery | PtsTest::CrossStimulusRecovery => return None,
        PtsTest::Throughput1024k => 1024 * KIB,
        _ => 128 * KIB,
    };
    let (qd, tc) = plan.qd_tc();
    let what = if plan.active_range_gib.is_some() { "2x the small ActiveRange" } else { "2x user capacity" };
    let mut s = spec(format!("PTS WIPC: {what}, {} SEQ write", bs_label(bs)), true, bs, 0, qd, tc, active_range_mb(plan, target_bytes));
    s.min_bytes = Some(wipc_target_bytes(plan, user_capacity, target_bytes));
    s.secs = Some(1);
    // No time limit (Figure 4-1 has none): 2x user capacity is written whatever it takes, so `cap` stays None. Only a cap the
    // user sets (`wipc_cap_secs`) limits it, and a cap of 0 is no cap (as the engine reads 0). A set cap is listed in
    // `validate_pts_plan` as a departure.
    s.cap = plan.wipc_cap_secs.filter(|secs| *secs > 0);
    s.pre = true;
    Some(s)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    pub spec: TestSpec,
    pub read_pct: u32,
    pub bs: u64,
    pub tracked: bool,
    /// Schedule of a test with its own row builder (HIR, XSR, CBW, DIRTH). Default for the other tests.
    pub phase: Phase,
}

/// One Round, in the spec's loop order. Cells the target cannot address (0.5KiB on a drive whose logical sector is
/// larger) are returned in the second list so the report can show them as not run, never silently dropped.
pub fn round_cells(plan: &PtsPlan, logical_sector: u64, target_bytes: u64) -> (Vec<Cell>, Vec<String>) {
    let (qd, tc) = plan.qd_tc();
    let ar = active_range_mb(plan, target_bytes);
    let secs = plan.cell_secs();
    let mut cells = Vec::new();
    let mut skipped = Vec::new();
    let mut push = |seq: bool, rw: u32, bs: u64, tracked: bool| {
        let name = format!("PTS {} {} {} R/W {}", plan.title(), if seq { "SEQ" } else { "RND" }, bs_label(bs), rw_label(rw));
        if logical_sector > 0 && !bs.is_multiple_of(logical_sector) {
            skipped.push(format!("{name}: not run: {} below the drive's {logical_sector}-byte LBA", bs_label(bs)));
            return;
        }
        let mut s = spec(name, seq, bs, rw, qd, tc, ar);
        s.secs = Some(secs);
        cells.push(Cell { spec: s, read_pct: rw, bs, tracked, phase: Phase::default() });
    };
    match plan.test {
        PtsTest::Iops => {
            for rw in IOPS_RW {
                for bs in IOPS_BS {
                    push(false, rw, bs, IOPS_TRACK.contains(&(rw, bs)));
                }
            }
        }
        PtsTest::Throughput128k | PtsTest::Throughput1024k => {
            let bs = if plan.test == PtsTest::Throughput128k { 128 * KIB } else { 1024 * KIB };
            for rw in [100, 0] {
                push(true, rw, bs, true);
            }
        }
        PtsTest::Latency => {
            for rw in LAT_RW {
                for bs in LAT_BS {
                    push(false, rw, bs, (rw, bs) == LAT_TRACK);
                }
            }
        }
        PtsTest::Wsat => push(false, 0, 4 * KIB, true),
        // These tests build their rows in their own builders (hir_rows, xsr_rows, cbw_rows, dirth_rows).
        PtsTest::HostIdleRecovery | PtsTest::CrossStimulusRecovery | PtsTest::CompositeBlockSize | PtsTest::Dirth => {}
    }
    (cells, skipped)
}

/// Host Idle Recovery wait states, in the order the standard lists them (11.2 4 to 8): name and idle seconds per cycle.
pub const HIR_WAIT_STATES: [(&str, u64); 5] = [("WS1", 5), ("WS2", 10), ("WS3", 15), ("WS5", 25), ("WS10", 50)];
pub const HIR_CYCLES: u32 = 360;
pub const HIR_WRITE_SECS: u64 = 5;
pub const HIR_BASELINE_SECS: u64 = 1800;
/// Composite Block Size access-range skew (Table 13-2 as the map states it): (% of accesses, % of LBAs).
pub const CBW_SKEW: [(u32, u32); 3] = [(50, 5), (30, 15), (20, 80)];
/// The 49-cell TC x QD sweep of 13.2 and 14.3 (7 values each for TC and QD). Order: TC outer, QD inner (see report).
pub const SWEEP_VALUES: [u32; 7] = [32, 16, 8, 6, 4, 2, 1];

/// HIR pre-conditioning step (11.2 3): RND 4 KiB 100% write, 1-minute samples; the caller runs it until steady state.
/// Returned in the WIPC slot of `validate_pts_plan`, since HIR has no SEQ WIPC.
pub fn hir_precondition(plan: &PtsPlan, target_bytes: u64) -> TestSpec {
    let (qd, tc) = plan.qd_tc();
    let mut s = spec("PTS HIR pre-conditioning: RND 4KiB R/W 0/100, 1-minute samples".into(), false, 4 * KIB, 0, qd, tc, active_range_mb(plan, target_bytes));
    s.secs = Some(CELL_SECS);
    s.pre = true;
    s
}

/// Host Idle Recovery rows: one cell per wait state. Each runs HIR_CYCLES of (5 s of 4 KiB random writes, then idle),
/// then 1800 s of continuous 4 KiB random writes (11.2 4 to 8). Its duration is the sum of those parts.
pub fn hir_rows(plan: &PtsPlan, target_bytes: u64) -> Vec<Cell> {
    let (qd, tc) = plan.qd_tc();
    let ar = active_range_mb(plan, target_bytes);
    HIR_WAIT_STATES
        .iter()
        .map(|&(name, idle)| {
            let phase = Phase { write_secs: HIR_WRITE_SECS, idle_secs: idle, cycles: HIR_CYCLES, baseline_secs: HIR_BASELINE_SECS, ..Phase::default() };
            let mut s = spec(format!("PTS {} RND 4KiB R/W 0/100, {name} idle {idle} s", plan.title()), false, 4 * KIB, 0, qd, tc, ar);
            s.secs = Some(hir_wait_state_secs(&phase));
            Cell { spec: s, read_pct: 0, bs: 4 * KIB, tracked: true, phase }
        })
        .collect()
}

/// Seconds one HIR wait state takes: cycles x (write + idle) + the baseline writes.
pub fn hir_wait_state_secs(p: &Phase) -> u64 {
    u64::from(p.cycles) * (p.write_secs + p.idle_secs) + p.baseline_secs
}

/// Cross Stimulus Recovery rows (12.2 2 to 4): three sustained 100% write segments with 1-minute logging. The `secs`
/// of each is its minimum (8 h, 6 h, 8 h). No steady-state tracking.
/// Cross Stimulus Recovery segments (12.2 2 to 4): name, sequential, block size, minimum seconds.
pub const XSR_SEGMENTS: [(&str, bool, u64, u64); 3] = [
    ("Group 1 SEQ 1024KiB W", true, 1024 * KIB, 8 * 3600),
    ("Group 2 RND 8KiB W", false, 8 * KIB, 6 * 3600),
    ("Group 3 SEQ 1024KiB W", true, 1024 * KIB, 8 * 3600),
];

pub fn xsr_rows(plan: &PtsPlan, target_bytes: u64) -> Vec<Cell> {
    let (qd, tc) = plan.qd_tc();
    let ar = active_range_mb(plan, target_bytes);
    XSR_SEGMENTS
        .iter()
        .map(|&(name, seq, bs, min_secs)| {
            let mut s = spec(format!("PTS {} {name}", plan.title()), seq, bs, 0, qd, tc, ar);
            s.secs = Some(min_secs);
            Cell { spec: s, read_pct: 0, bs, tracked: false, phase: Phase { log_secs: CELL_SECS, ..Phase::default() } }
        })
        .collect()
}

/// Table 13-1 (13.2 2.1.3): the CBW block-size access probabilities, (block size in bytes, percent of I/O). Sums to 100.
pub const CBW_MIX: [(u64, u32); 12] = [
    (512, 4),
    (1024, 1),
    (1536, 1),
    (2048, 1),
    (2560, 1),
    (3072, 1),
    (3584, 1),
    (4096, 67),
    (8192, 10),
    (16384, 7),
    (32768, 3),
    (65536, 3),
];
/// The largest CBW size: the row's block size, as the engine's size mix requires (`size_mix_refusal`).
pub const CBW_MAX_BS: u64 = 64 * KIB;

/// CBW schedule (13.2 3 to 7): the pre-conditioning tracking gap (3.2.2.2), the between-round pre-write floor, cap and
/// capacity share (4.2.1), the 60-minute 0/100 pre-writes (7.2.1) and the 10-minute histogram capture (7.3). The real
/// values are `CBW_SPEC`; tests pass scaled ones. The cell length is the plan's (1 minute).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CbwTiming {
    pub pc_gap_secs: u64,
    pub prewrite_min_secs: u64,
    pub prewrite_max_secs: u64,
    pub prewrite_capacity_pct: u64,
    pub mid_prewrite_secs: u64,
    pub capture_secs: u64,
}

pub const CBW_SPEC: CbwTiming = CbwTiming {
    pc_gap_secs: 30 * 60,
    prewrite_min_secs: 5 * 60,
    prewrite_max_secs: 30 * 60,
    prewrite_capacity_pct: 10,
    mid_prewrite_secs: 60 * 60,
    capture_secs: 10 * 60,
};

/// DIRTH schedule (14.3): the same values as CBW's, by the standard's text: 30-minute samples in pre-conditioning (2.2.2),
/// the 5 to 30 minute or 10% inter-round pre-write (3.2.1), the 60-minute 0/100 pre-writes (6.2.1, 7.2.1, 8.2.1) and the
/// 10-minute histogram capture (6.3, 7.3, 8.3). The type is shared with CBW.
pub const DIRTH_SPEC: CbwTiming = CBW_SPEC;

/// One CBW cell (13.2 2.1): the composite access pattern at `read_pct` for `secs` at TC x QD. The row's block size is the
/// largest size of the mix; the sizes come from `CBW_MIX` as a size mix, and the offsets follow Table 13-2 (`dist` "cbw").
#[allow(clippy::too_many_arguments)] // each argument is a separate input; a parameter struct would be a design change
fn cbw_spec(plan: &PtsPlan, target_bytes: u64, name: String, read_pct: u32, tc: u32, qd: u32, secs: u64, logical_sector: u64) -> TestSpec {
    let mut s = spec(name, false, CBW_MAX_BS, read_pct, qd, tc, active_range_mb(plan, target_bytes));
    s.size_mix = Some(CBW_MIX.iter().map(|&(bs, pct)| SizeLine { bs, pct }).collect());
    s.dist = Some("cbw".into());
    s.logical_sector = logical_sector;
    s.secs = Some(secs);
    s
}

/// Composite Block Size rows (13.2): the 49-cell TC x QD sweep in `sweep_order`, each cell 1 minute of the composite
/// workload: 40% read, 60% write (2.1.2), the block-size mix (2.1.3, `mix`), and the Table 13-2 access skew. The tracking
/// cell is TC32 QD32 (4.3.3). `logical_sector` is the drive's sector, which the CBW offsets align to.
pub fn cbw_rows(plan: &PtsPlan, target_bytes: u64, mix: &[(u64, u32)], logical_sector: u64) -> Vec<Cell> {
    sweep_rows(plan, target_bytes, 40, CBW_MAX_BS, Some((mix, logical_sector)))
}

/// DIRTH / TC-QD sweep rows (14.3 3.1 to 3.3): the same 49-cell sweep at one access pattern the operator chooses (14.2
/// step 2.2: one block size, one R/W mix, random; `dirth_access`). Tracking cell TC32 QD32.
pub fn dirth_rows(plan: &PtsPlan, target_bytes: u64, bs: u64, read_pct: u32) -> Vec<Cell> {
    sweep_rows(plan, target_bytes, read_pct, bs, None)
}

/// The sweep order of CBW (13.2 4.3.1) and DIRTH (14.3 3.3.1): every (TC, QD) pair of `SWEEP_VALUES`, in decreasing TOIO
/// (TC x QD), equal TOIO with the higher TC first. The first pair is 32x32 (TOIO 1024), the last 1x1.
pub fn sweep_order() -> Vec<(u32, u32)> {
    let mut v: Vec<(u32, u32)> = SWEEP_VALUES.iter().flat_map(|&tc| SWEEP_VALUES.iter().map(move |&qd| (tc, qd))).collect();
    v.sort_by(|a, b| (b.0 * b.1).cmp(&(a.0 * a.1)).then(b.0.cmp(&a.0)));
    v
}

fn sweep_rows(plan: &PtsPlan, target_bytes: u64, read_pct: u32, bs: u64, mix: Option<(&[(u64, u32)], u64)>) -> Vec<Cell> {
    sweep_order()
        .into_iter()
        .map(|(tc, qd)| {
            let name = format!("PTS {} RND TC{tc} QD{qd} R/W {}", plan.title(), rw_label(read_pct));
            let (s, phase) = match mix {
                Some((m, sector)) => (
                    cbw_spec(plan, target_bytes, name, read_pct, tc, qd, plan.cell_secs(), sector),
                    Phase { mix: m.to_vec(), skew: CBW_SKEW.to_vec(), ..Phase::default() },
                ),
                None => {
                    let mut s = spec(name, false, bs, read_pct, qd, tc, active_range_mb(plan, target_bytes));
                    s.secs = Some(plan.cell_secs());
                    (s, Phase::default())
                }
            };
            let cell_bs = s.bs;
            Cell { spec: s, read_pct, bs: cell_bs, tracked: tc == 32 && qd == 32, phase }
        })
        .collect()
}

/// Latency step 3.3 (QD1 TC1) and WSAT step 2.4 (the test's QD/TC): RND 4KiB writes for 20 minutes, recording
/// average, five nines and maximum response time and IOPS.
pub fn latency_confidence(plan: &PtsPlan, target_bytes: u64) -> TestSpec {
    let (qd, tc) = plan.qd_tc();
    let mut s = spec(format!("PTS {} RND 4KiB R/W 0/100, 20 minutes (response time confidence)", plan.title()), false, 4 * KIB, 0, qd, tc, active_range_mb(plan, target_bytes));
    s.secs = Some(if plan.cell_secs.is_some() { plan.cell_secs() } else { LAT_CONFIDENCE_SECS });
    s
}

/// One logged point of a time series: the test clock when the step ended, and the step's numbers.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
pub struct TimeSample {
    #[serde(default)]
    pub sys_cpu_pct: Option<f64>,
    pub elapsed_s: u64,
    pub iops: f64,
    /// Bytes per second (the name says MB/s; kept for saved-run compatibility).
    pub mb_s: f64,
    pub avg_latency_us: f64,
    pub max_latency_us: f64,
}

/// A named series of logged points (HIR wait states and return to baseline; XSR segments).
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
pub struct Series {
    pub name: String,
    pub samples: Vec<TimeSample>,
}

/// One row of the XSR table (12.3.2.3): the peak response times and bandwidth of one segment.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
pub struct XsrSegment {
    pub name: String,
    pub minutes: u32,
    pub peak_avg_latency_us: f64,
    pub peak_max_latency_us: f64,
    /// Bytes per second (the name says MB/s; kept for saved-run compatibility).
    pub peak_mb_s: f64,
}

/// HIR schedule (11.2 4 to 8): the wait states in order (name, idle seconds per cycle), cycles per state, the write burst
/// length, and the return-to-baseline length. The real values are `HIR_SPEC`; tests pass scaled ones.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HirTiming {
    pub states: &'static [(&'static str, u64)],
    pub cycles: u32,
    pub write_secs: u64,
    pub baseline_secs: u64,
}

pub const HIR_SPEC: HirTiming = HirTiming { states: &HIR_WAIT_STATES, cycles: HIR_CYCLES, write_secs: HIR_WRITE_SECS, baseline_secs: HIR_BASELINE_SECS };
/// HIR pre-conditioning tracking rounds (11.2 3.2): the first 1-minute IOPS, then one every 30 minutes.
pub const HIR_ROUND_GAP_MIN: u32 = 30;

/// XSR schedule (12.2 2 to 4): the segments (name, sequential, block size, minimum seconds) and the logging interval.
/// The real values are `XSR_SPEC`; tests pass scaled ones.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct XsrTiming {
    pub segments: &'static [(&'static str, bool, u64, u64)],
    pub log_secs: u64,
}

pub const XSR_SPEC: XsrTiming = XsrTiming { segments: &XSR_SEGMENTS, log_secs: CELL_SECS };

/// WSAT schedule (10.2 2.2, 10.3.2): a 1-minute test, then `gap_secs` of stimulus, repeated. The stimulus stops at 4x user
/// capacity, at `max_secs`, or when the five 1-minute rounds 30 minutes apart meet 2.1.24, whichever comes first.
/// The real values are `WSAT_SPEC`; tests pass scaled ones.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WsatTiming {
    pub gap_secs: u64,
    pub max_secs: u64,
    pub cap_multiple: u64,
}

pub const WSAT_SPEC: WsatTiming = WsatTiming { gap_secs: WSAT_ROUND_GAP_MIN * 60, max_secs: WSAT_HOURS * 3600, cap_multiple: WSAT_CAPACITY_MULTIPLE };

/// The WSAT timing of a plan: the standard's (`WSAT_SPEC`) with the user's time bound (`wsat_max_hours`) when one is set.
pub fn wsat_timing(plan: &PtsPlan) -> WsatTiming {
    WsatTiming { max_secs: plan.wsat_max_hours.unwrap_or(WSAT_HOURS).saturating_mul(3600), ..WSAT_SPEC }
}
/// WSAT: one 1-minute test per round, rounds 30 minutes apart (10.3.2).
pub const WSAT_ROUND_GAP_MIN: u64 = 30;

/// WSAT steps (10.2 2.2 and 10.3.2). Every stimulus minute and every measured 1-minute round is logged in `wsat_minutes`
/// and counts toward the bytes written and the six hours. The five-round window is the tracking variable's (2.1.24).
fn run_wsat(plan: &PtsPlan, timing: &WsatTiming, user_capacity: u64, c: &Cell, rep: &mut PtsReport, run: &mut impl FnMut(Step) -> Result<TestResult, String>) -> Result<(), String> {
    let cell = plan.cell_secs();
    let limit = user_capacity.saturating_mul(timing.cap_multiple);
    let mut track = Tracked { name: "WSAT 1-minute IOPS, rounds 30 minutes apart (10.3.2)".into(), read_pct: c.read_pct, bs: c.bs, ..Default::default() };
    let (mut clock, mut minute, mut round) = (0u64, 0u32, 0u32);
    let mut steady = false;
    loop {
        if rep.wsat_bytes_written >= limit || clock >= timing.max_secs {
            break;
        }
        minute += 1;
        let r = run(Step::WsatMinute { minute, spec: &c.spec })?;
        clock += cell;
        rep.wsat_bytes_written += r.bytes_w;
        rep.wsat_minutes.push(r.iops);
        rep.wsat_minute_bytes.push(rep.wsat_bytes_written);
        round += 1;
        rep.rounds.push(vec![value(c, &r)]);
        track.rounds.push(r.iops);
        if judge(std::slice::from_mut(&mut track)) {
            steady = true;
            rep.steady_round = Some(round);
            if round as usize >= MEASUREMENT_WINDOW {
                rep.measurement_window = Some((round - MEASUREMENT_WINDOW as u32 + 1, round));
            }
            break;
        }
        let gap_end = clock + timing.gap_secs;
        while clock < gap_end && clock < timing.max_secs && rep.wsat_bytes_written < limit {
            minute += 1;
            let r = run(Step::WsatMinute { minute, spec: &c.spec })?;
            clock += cell;
            rep.wsat_bytes_written += r.bytes_w;
            rep.wsat_minutes.push(r.iops);
            rep.wsat_minute_bytes.push(rep.wsat_bytes_written);
        }
    }
    rep.wsat_stop = Some(if steady {
        format!("steady state: five 1-minute rounds {WSAT_ROUND_GAP_MIN} minutes apart meet 2.1.24, at round {round} (10.3.2)")
    } else if rep.wsat_bytes_written >= limit {
        format!("{}x user capacity written", timing.cap_multiple)
    } else if timing.max_secs == WSAT_HOURS * 3600 {
        format!("{WSAT_HOURS} hours")
    } else {
        format!("{} hours (the user's bound; the PTS standard sets {WSAT_HOURS} hours)", timing.max_secs / 3600)
    });
    rep.tracked = vec![track];
    Ok(())
}

fn check_cpu_samples(rep: &mut PtsReport, clause: &str) {
    let missing = rep.series.iter().filter(|s| !s.name.contains("histogram capture"))
        .flat_map(|s| &s.samples).filter(|p| p.sys_cpu_pct.is_none()).count()
        + rep.rounds.iter().flatten().filter(|c| c.sys_cpu_pct.is_none()).count();
    if missing > 0 {
        rep.deviations.push(format!("{clause}: SYS_CPU missing for {missing} minute(s) or sweep cells"));
    }
}

fn sample(clock: u64, r: &TestResult) -> TimeSample {
    TimeSample { sys_cpu_pct: mean_cpu(&r.sys_cpu_pct), elapsed_s: clock, iops: r.iops, mb_s: r.mbps, avg_latency_us: r.lat_avg_us, max_latency_us: r.max_us }
}

fn push_sample(series: &mut Vec<Series>, name: &str, s: TimeSample) {
    match series.iter_mut().find(|x| x.name == name) {
        Some(x) => x.samples.push(s),
        None => series.push(Series { name: name.into(), samples: vec![s] }),
    }
}

/// A 4 KiB random 100% write burst of `secs` seconds at the test's QD/TC over the ActiveRange (HIR 11.2 4.1 and 4.2).
fn hir_burst(plan: &PtsPlan, target_bytes: u64, secs: u64) -> TestSpec {
    let (qd, tc) = plan.qd_tc();
    let mut s = spec("PTS HIR RND 4KiB R/W 0/100 write burst".into(), false, 4 * KIB, 0, qd, tc, active_range_mb(plan, target_bytes));
    s.secs = Some(secs);
    s
}

/// Host Idle Recovery steps (11.2), in the standard's order: pre-conditioning until steady state (or stop at Round 25),
/// then per wait state `cycles` of (write burst, logged; idle), then `baseline_secs` of 4 KiB writes in bursts of
/// `write_secs` (Access C). Every step's length is added to `clock`, the test clock the series are stamped with.
fn run_hir(plan: &PtsPlan, timing: &HirTiming, target_bytes: u64, rep: &mut PtsReport, run: &mut impl FnMut(Step) -> Result<TestResult, String>) -> Result<(), String> {
    let mut clock = 0u64;
    let pre = hir_precondition(plan, target_bytes);
    let mut track = Tracked { name: "HIR pre-conditioning IOPS (1-minute samples 30 minutes apart)".into(), read_pct: 0, bs: 4 * KIB, ..Default::default() };
    let mut minute = 0u32;
    loop {
        minute += 1;
        let r = run(Step::Timed { label: format!("HIR pre-conditioning minute {minute}"), spec: &pre })?;
        clock += CELL_SECS;
        push_sample(&mut rep.series, "HIR pre-conditioning", sample(clock, &r));
        if (minute - 1).is_multiple_of(HIR_ROUND_GAP_MIN) {
            track.rounds.push(r.iops);
            let round = track.rounds.len() as u32;
            if judge(std::slice::from_mut(&mut track)) {
                rep.steady_round = Some(round);
                if round as usize >= MEASUREMENT_WINDOW {
                    rep.measurement_window = Some((round - MEASUREMENT_WINDOW as u32 + 1, round));
                }
                break;
            }
            if round >= MAX_ROUNDS {
                rep.deviations.push(format!("HIR pre-conditioning: steady state not reached by Round {round}; the test stops here and no wait state runs (11.2 3.2)"));
                rep.tracked.push(track);
                return Ok(());
            }
        }
    }
    rep.tracked.push(track);
    let burst = hir_burst(plan, target_bytes, timing.write_secs);
    let baseline_bursts = timing.baseline_secs / timing.write_secs.max(1);
    for &(name, idle) in timing.states {
        let bursts_name = format!("{name} write bursts");
        let base_name = format!("{name} return to baseline");
        for c in 1..=timing.cycles {
            let r = run(Step::Timed { label: format!("{name} cycle {c}/{}: {} s write burst", timing.cycles, timing.write_secs), spec: &burst })?;
            clock += timing.write_secs;
            push_sample(&mut rep.series, &bursts_name, sample(clock, &r));
            if idle > 0 {
                run(Step::Idle { label: format!("{name} cycle {c}/{}: {idle} s idle, no host I/O", timing.cycles), secs: idle })?;
                clock += idle;
            }
        }
        for b in 1..=baseline_bursts {
            let r = run(Step::Timed { label: format!("{name} return to baseline {b}/{baseline_bursts}: {} s write burst", timing.write_secs), spec: &burst })?;
            clock += timing.write_secs;
            push_sample(&mut rep.series, &base_name, sample(clock, &r));
        }
    }
    Ok(())
}

/// Cross Stimulus Recovery steps (12.2): three sustained 100% write segments, each run in 1-minute logged cells until its
/// minimum time has passed (the first whole minute at or after it). Sequential position carries across minutes and
/// segments. Then the XSR table (peak ART, MRT, BW per segment) and the BW recovery time: from the end of segment two to
/// the minute of segment three's peak bandwidth.
fn run_xsr(plan: &PtsPlan, timing: &XsrTiming, target_bytes: u64, rep: &mut PtsReport, run: &mut impl FnMut(Step) -> Result<TestResult, String>) -> Result<(), String> {
    let (qd, tc) = plan.qd_tc();
    let ar = active_range_mb(plan, target_bytes);
    let mut clock = 0u64;
    let mut seq_slot: Option<u64> = None;
    let mut seg_end: Vec<u64> = Vec::new();
    let mut peaks: Vec<(f64, u64)> = Vec::new();
    for &(name, seq, bs, min_secs) in timing.segments {
        let mut cell = spec(format!("PTS XSR {name}"), seq, bs, 0, qd, tc, ar);
        cell.secs = Some(timing.log_secs);
        let mut seg = XsrSegment { name: name.into(), ..Default::default() };
        let (mut seg_secs, mut minute) = (0u64, 0u32);
        let mut peak = (f64::MIN, clock);
        while seg_secs < min_secs {
            minute += 1;
            if seq {
                cell.seq_start = seq_slot;
            }
            let r = run(Step::Timed { label: format!("XSR {name}, minute {minute}"), spec: &cell })?;
            if seq {
                seq_slot = r.seq_end;
            }
            clock += timing.log_secs;
            seg_secs += timing.log_secs;
            let s = sample(clock, &r);
            seg.minutes += 1;
            seg.peak_avg_latency_us = seg.peak_avg_latency_us.max(s.avg_latency_us);
            seg.peak_max_latency_us = seg.peak_max_latency_us.max(s.max_latency_us);
            seg.peak_mb_s = seg.peak_mb_s.max(s.mb_s);
            if s.mb_s > peak.0 {
                peak = (s.mb_s, clock);
            }
            push_sample(&mut rep.series, name, s);
        }
        seg_end.push(clock);
        peaks.push(peak);
        rep.xsr_segments.push(seg);
    }
    if let (Some(&end2), Some(&(_, at3))) = (seg_end.get(1), peaks.get(2)) {
        rep.bw_recovery_secs = Some(at3.saturating_sub(end2));
    }
    Ok(())
}

/// Runs the two timed tests (11.2 and 12.2) and returns the finished report. They have no matrix and no WIPC: the
/// caller has purged the drive, and the schedule is the steps above.
fn execute_timed(plan: &PtsPlan, user_capacity: u64, target_bytes: u64, mut rep: PtsReport, mut run: impl FnMut(Step) -> Result<TestResult, String>) -> Result<PtsReport, String> {
    match plan.test {
        PtsTest::HostIdleRecovery => {
            rep.deviations.extend(validate_pts_plan(plan, &hir_rows(plan, target_bytes), Some(&hir_precondition(plan, target_bytes)), user_capacity, target_bytes));
            run_hir(plan, &HIR_SPEC, target_bytes, &mut rep, &mut run)?;
        }
        _ => {
            rep.deviations.extend(validate_pts_plan(plan, &xsr_rows(plan, target_bytes), None, user_capacity, target_bytes));
            run_xsr(plan, &XSR_SPEC, target_bytes, &mut rep, &mut run)?;
        }
    }
    rep.compliant = rep.deviations.is_empty();
    Ok(rep)
}

/// Steps a HIR schedule takes at most: pre-conditioning to Round 25 (one per minute), then per state the bursts, the idle
/// steps and the baseline bursts.
fn hir_max_steps(t: &HirTiming) -> usize {
    let pre = ((MAX_ROUNDS - 1) * HIR_ROUND_GAP_MIN + 1) as usize;
    let per_state = |idle: u64| t.cycles as usize * if idle > 0 { 2 } else { 1 } + (t.baseline_secs / t.write_secs.max(1)) as usize;
    pre + t.states.iter().map(|&(_, idle)| per_state(idle)).sum::<usize>()
}

/// Minutes an XSR schedule takes at most: each segment runs whole logged cells until its minimum is passed.
fn xsr_steps(t: &XsrTiming) -> usize {
    let log = t.log_secs.max(1);
    t.segments.iter().map(|s| s.3.div_ceil(log) as usize).sum()
}

#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
pub struct WindowOut {
    pub first_round: u32,
    pub last_round: u32,
    pub mean: f64,
    pub range_pct: f64,
    pub slope_pct: f64,
    pub steady: bool,
    /// Pearson correlation coefficient of round against value over the window (7.3.4, 8.3.5, 9.3.4). None for a flat
    /// window, where it is undefined.
    #[serde(default)]
    pub correlation: Option<f64>,
}

#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
pub struct Tracked {
    pub name: String,
    pub read_pct: u32,
    pub bs: u64,
    /// One value per Round (IOPS, MB/s or average latency in microseconds).
    pub rounds: Vec<f64>,
    pub window: Option<WindowOut>,
}

#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
pub struct CellValue {
    pub name: String,
    pub read_pct: u32,
    pub bs: u64,
    pub iops: f64,
    /// Bytes per second (the name says MB/s; kept for saved-run compatibility).
    pub mb_s: f64,
    pub avg_latency_us: f64,
    pub max_latency_us: f64,
    pub p99999_latency_us: f64,
    /// CBW: the realized operations of each size line of the mix in the measured minute (the per-point counts of 13.2 2.1.3).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub size_mix: Vec<SizeMixRecord>,
    /// Mean system CPU busy share (%) over the minute, from the run's 100 ms samples (4.2.2, 4.3.2). None = not measured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sys_cpu_pct: Option<f64>,
}

/// One pre-write (13.2 4.2, 7.2.1, 8.2.1, 9.2.1): how long it ran, how many bytes it wrote and why it stopped.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
pub struct PtsPrewrite {
    pub label: String,
    pub minutes: u32,
    pub secs: u64,
    pub bytes_written: u64,
    pub stop: String,
}

/// One bin of a PTS response-time histogram: the bin covers [lo_us, hi_us) microseconds and holds `count` I/Os.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
pub struct PtsHistBin {
    pub lo_us: f64,
    pub hi_us: f64,
    pub count: u64,
}

/// A named response-time histogram of one measured point (for example "MaxIOPS 4KiB"), from the engine's fine latency
/// histogram of that point. Bins are in order of time; the empty bins between the populated ones are kept.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
pub struct PtsHistogram {
    pub name: String,
    pub bins: Vec<PtsHistBin>,
}

/// One point of a CBW / DIRTH IOPS v total outstanding I/O curve (plots 13-18, 14-x). `tc` x `qd` = `toio`.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
pub struct PtsOioPoint {
    /// Thread count (TC) of the point.
    pub tc: u32,
    /// Queue depth (QD) per thread.
    pub qd: u32,
    /// Total outstanding I/Os of the point (TC x QD).
    pub toio: u32,
    pub iops: f64,
    /// Average response time in microseconds.
    pub art_us: f64,
}

/// A MaxIOPS, MidIOPS or MinIOPS marker on the OIO curve. `name` is one of those three strings; `toio` is the point's
/// total outstanding I/Os and `iops` its IOPS.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
pub struct PtsIopsMarker {
    pub name: String,
    pub toio: u32,
    pub iops: f64,
}

#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
pub struct PtsReport {
    #[serde(default)]
    pub report_fields: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub strict: bool,
    #[serde(default)]
    pub sweep_cache_disabled: bool,
    pub standard: String,
    pub test: String,
    pub class: String,
    pub qd: u32,
    pub threads: u32,
    pub active_range_pct: u64,
    pub user_capacity_bytes: u64,
    pub target_bytes: u64,
    pub cell_secs: u64,
    pub metric: String,
    pub wipc_bytes_written: u64,
    /// Every Round's cells (the Measurement Plot comes from the window's rounds).
    pub rounds: Vec<Vec<CellValue>>,
    pub tracked: Vec<Tracked>,
    /// Round x at which every tracking variable met 2.1.24; None if not reached.
    pub steady_round: Option<u32>,
    pub measurement_window: Option<(u32, u32)>,
    /// Cells that could not run on this target, with the reason.
    pub not_run: Vec<String>,
    /// Latency step 3.3 result.
    pub confidence: Option<CellValue>,
    pub confidence_p99999_us: Option<f64>,
    /// WSAT: IOPS of every minute, and bytes written.
    pub wsat_minutes: Vec<f64>,
    pub wsat_bytes_written: u64,
    /// WSAT: cumulative bytes written at the end of each entry of `wsat_minutes` (same length). Feeds plots 10-2 and 10-3.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wsat_minute_bytes: Vec<u64>,
    pub wsat_stop: Option<String>,
    /// Response-time histogram per measured point (the latency confidence run and, later, CBW / DIRTH points). Empty until
    /// the step that measures the point records it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pts_histograms: Vec<PtsHistogram>,
    /// CBW / DIRTH: IOPS and response time at each total outstanding I/O count (plots 13-18, 14-x). Empty until those
    /// steps record it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pts_oio_curve: Vec<PtsOioPoint>,
    /// CBW / DIRTH: the MaxIOPS, MidIOPS and MinIOPS markers on `pts_oio_curve`. Empty until those steps record them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pts_iops_markers: Vec<PtsIopsMarker>,
    /// CBW: every pre-write (between rounds, and before each histogram point), with its time, bytes and stop reason.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pts_prewrites: Vec<PtsPrewrite>,
    /// The drive's logical sector in bytes, as the run measured it (CBW's offsets and size lines align to it).
    #[serde(default)]
    pub logical_sector: u64,
    /// HIR and XSR: every logged series (the HIR pre-conditioning, each wait state's bursts and return to baseline, and
    /// each XSR segment), stamped with the test clock.
    #[serde(default)]
    pub series: Vec<Series>,
    /// XSR table (12.3.2.3): peak ART, MRT and bandwidth per segment.
    #[serde(default)]
    pub xsr_segments: Vec<XsrSegment>,
    /// XSR: seconds from the end of segment two to the peak bandwidth of segment three.
    #[serde(default)]
    pub bw_recovery_secs: Option<u64>,
    /// The Purge (spec 3.2: the method shall be reported). None = not purged (listed in deviations).
    #[serde(default)]
    pub purge: Option<crate::purge::PurgeRecord>,
    /// Volatile write cache during the test (spec 3.7: shall be reported). None = not read.
    #[serde(default)]
    pub write_cache_enabled: Option<bool>,
    /// OS file cache bypass of the run (clause 1.1: device-level block I/O): the runner forces unbuffered for every PTS
    /// run. None on reports saved before this was recorded, so an old report is never shown as a departure it did not make.
    #[serde(default)]
    pub unbuffered: Option<bool>,
    /// Write-through as the profile set it (not part of the PTS method; a Linux run with it on is a listed 3.7 departure).
    #[serde(default)]
    pub write_through: Option<bool>,
    /// NVMe SMART / Health log before the purge and after the last step.
    #[serde(default)]
    pub health_before: Option<crate::purge::HealthLog>,
    #[serde(default)]
    pub health_after: Option<crate::purge::HealthLog>,
    /// Drive temperature (C) read from the health log after every step, in step order: (step name, temperature).
    #[serde(default)]
    pub step_temps_c: Vec<(String, f64)>,
    /// Every way this run departed from the standard. Empty = a PTS 2.0.2 result.
    pub deviations: Vec<String>,
    pub compliant: bool,
}

fn value(c: &Cell, r: &TestResult) -> CellValue {
    CellValue {
        name: c.spec.name.clone(),
        read_pct: c.read_pct,
        bs: c.bs,
        iops: r.iops,
        mb_s: r.mbps,
        avg_latency_us: r.lat_avg_us,
        max_latency_us: r.max_us,
        p99999_latency_us: r.p99999_us,
        size_mix: r.size_mix.clone().unwrap_or_default(),
        sys_cpu_pct: mean_cpu(&r.sys_cpu_pct),
    }
}

/// Mean of the measured 100 ms system CPU samples; None when no sample was taken.
fn mean_cpu(samples: &[Option<f32>]) -> Option<f64> {
    let known: Vec<f64> = samples.iter().flatten().map(|&v| f64::from(v)).collect();
    (!known.is_empty()).then(|| known.iter().sum::<f64>() / known.len() as f64)
}

/// Window statistics on the last five rounds of every tracking variable; true when all meet 2.1.24.
pub fn judge(tracked: &mut [Tracked]) -> bool {
    let mut all = !tracked.is_empty();
    for t in tracked.iter_mut() {
        let n = t.rounds.len() as u32;
        t.window = window_stats(&t.rounds, MEASUREMENT_WINDOW).map(|w| WindowOut { first_round: n - MEASUREMENT_WINDOW as u32 + 1, last_round: n, mean: w.mean, range_pct: w.range_pct, slope_pct: w.slope_pct, steady: w.pts_steady, correlation: w.correlation });
        all &= t.window.as_ref().is_some_and(|w| w.steady);
    }
    all
}

/// Steps a run takes at most (for progress counts): WIPC, every round of the matrix to Round 25, the 20-minute
/// step; WSAT: every minute to 6 hours plus the 20-minute step.
pub fn expected_steps(plan: &PtsPlan, logical_sector: u64, target_bytes: u64) -> usize {
    match plan.test {
        PtsTest::HostIdleRecovery => return hir_max_steps(&HIR_SPEC),
        PtsTest::CrossStimulusRecovery => return xsr_steps(&XSR_SPEC),
        PtsTest::CompositeBlockSize => return cbw_max_steps(plan, &CBW_SPEC),
        PtsTest::Dirth => return cbw_max_steps(plan, &DIRTH_SPEC),
        _ => {}
    }
    let (cells, _) = round_cells(plan, logical_sector, target_bytes);
    match plan.test {
        PtsTest::Wsat => (wsat_timing(plan).max_secs / plan.cell_secs()) as usize + 1,
        PtsTest::Latency => 1 + cells.len() * MAX_ROUNDS as usize + 1,
        _ => 1 + cells.len() * MAX_ROUNDS as usize,
    }
}

/// Plan-time WIPC estimate for the UI: seconds to write the WIPC bytes (2x user capacity, or 2x the small range) at a
/// sequential rate the caller supplies (measured, or assumed for a preview). None for WSAT (no WIPC) or a rate that is
/// not positive. The estimate is shown, never used to stop a run.
pub fn wipc_estimate_secs(plan: &PtsPlan, user_capacity: u64, target_bytes: u64, seq_bytes_per_sec: f64) -> Option<f64> {
    (seq_bytes_per_sec > 0.0 && plan.test != PtsTest::Wsat).then(|| wipc_target_bytes(plan, user_capacity, target_bytes) as f64 / seq_bytes_per_sec)
}

/// The clause of the standard that governs a test's matrix and pre-conditioning (7.2, 8.2, 9.2, 10.2).
fn clause(test: PtsTest) -> &'static str {
    match test {
        PtsTest::Iops => "7.2",
        PtsTest::Throughput128k | PtsTest::Throughput1024k => "8.2",
        PtsTest::Latency => "9.2",
        PtsTest::Wsat => "10.2",
        PtsTest::HostIdleRecovery => "11.2",
        PtsTest::CrossStimulusRecovery => "12.2",
        PtsTest::CompositeBlockSize => "13.2",
        PtsTest::Dirth => "14.3",
    }
}

/// The matrix the standard lays out for a test, one entry per 1-minute cell of a Round, in loop order:
/// (sequential, read %, block size, tracking variable).
fn expected_matrix(test: PtsTest) -> Vec<(bool, u32, u64, bool)> {
    match test {
        PtsTest::Iops => IOPS_RW.iter().flat_map(|&rw| IOPS_BS.iter().map(move |&bs| (false, rw, bs, IOPS_TRACK.contains(&(rw, bs))))).collect(),
        PtsTest::Throughput128k => [100, 0].iter().map(|&rw| (true, rw, 128 * KIB, true)).collect(),
        PtsTest::Throughput1024k => [100, 0].iter().map(|&rw| (true, rw, 1024 * KIB, true)).collect(),
        PtsTest::Latency => LAT_RW.iter().flat_map(|&rw| LAT_BS.iter().map(move |&bs| (false, rw, bs, (rw, bs) == LAT_TRACK))).collect(),
        PtsTest::Wsat => vec![(false, 0, 4 * KIB, true)],
        // Own-builder tests: no single-test matrix; their rules are in validate_planned.
        PtsTest::HostIdleRecovery | PtsTest::CrossStimulusRecovery | PtsTest::CompositeBlockSize | PtsTest::Dirth => Vec::new(),
    }
}

fn mix_label(seq: bool, read_pct: u32, bs: u64) -> String {
    format!("{} {} {}", rw_label(read_pct), bs_label(bs), if seq { "SEQ" } else { "RND" })
}

/// Steady-state rule of 2.1.13 and 2.1.24: the measurement window length and the two excursion limits. Departures when
/// the rule in force is not the standard's five rounds, 20% range and 10% slope.
pub fn validate_steady_rule(window: usize, range_max_pct: f64, slope_max_pct: f64) -> Vec<String> {
    let mut out = Vec::new();
    if window != 5 {
        out.push(format!("2.1.13: the measurement window is five rounds (Round x-4 to x); this plan judges {window}"));
    }
    if (range_max_pct - 20.0).abs() > f64::EPSILON {
        out.push(format!("2.1.24: range must be no more than 20% of the window average; this plan allows {range_max_pct}%"));
    }
    if (slope_max_pct - 10.0).abs() > f64::EPSILON {
        out.push(format!("2.1.24: best-fit line excursion must be within 10% of the window average; this plan allows {slope_max_pct}%"));
    }
    out
}

/// Dry-run check of a PTS plan's rows, WIPC and settings against the standard. Returns one line per departure, each
/// naming its clause (`"7.2: ..."`); empty = the plan matches the standard. Pure: runs nothing.
pub fn validate_pts_plan(plan: &PtsPlan, rows: &[Cell], wipc: Option<&TestSpec>, user_capacity: u64, target_bytes: u64) -> Vec<String> {
    if matches!(plan.test, PtsTest::HostIdleRecovery | PtsTest::CrossStimulusRecovery | PtsTest::CompositeBlockSize | PtsTest::Dirth) {
        return validate_planned(plan, rows, wipc, user_capacity, target_bytes);
    }
    let c = clause(plan.test);
    let mut out = Vec::new();
    let want = expected_matrix(plan.test);
    if rows.len() != want.len() {
        out.push(format!("{c}: a round is {} cell(s) of 1 minute ({} min); this round has {} cell(s)", want.len(), want.len(), rows.len()));
    }
    let ar = active_range_mb(plan, target_bytes);
    let range_label = |r: Option<u64>| r.map_or("the whole drive (100%)".to_string(), |m| format!("{m} MiB"));
    // Cell-by-cell matrix order only when the round has the standard's count: a short round (cells the drive cannot
    // address) is named by its count and by the not-run list, not as a shifted matrix.
    let matrix_ok = rows.len() == want.len();
    let mut secs_off: Vec<(usize, String)> = Vec::new();
    let mut range_off: Vec<(usize, String)> = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        let n = i + 1;
        if let (true, Some(&(seq, rw, bs, tracked))) = (matrix_ok, want.get(i)) {
            if (row.spec.seq, row.read_pct, row.bs) != (seq, rw, bs) {
                out.push(format!("{c}: cell {n} must be {}; this plan runs {}", mix_label(seq, rw, bs), mix_label(row.spec.seq, row.read_pct, row.bs)));
            }
            if row.tracked != tracked {
                out.push(format!("{c}: cell {n} ({}) must {}be a tracking variable for steady state", mix_label(seq, rw, bs), if tracked { "" } else { "not " }));
            }
        }
        // One line per departure, not one per cell: the cell count and the first cell's value say the rest.
        if row.spec.secs != Some(CELL_SECS) {
            let got = row.spec.secs.map_or("no set time".to_string(), |s| format!("{s} s"));
            secs_off.push((n, got));
        }
        if row.spec.range_mb != ar {
            range_off.push((n, range_label(row.spec.range_mb)));
        }
        match plan.test {
            PtsTest::Throughput128k | PtsTest::Throughput1024k if row.spec.threads != 1 => {
                out.push(format!("8.1: Throughput TC is required 1; cell {n} runs TC {}", row.spec.threads));
            }
            PtsTest::Latency if (row.spec.qd, row.spec.threads) != (1, 1) => {
                out.push(format!("9.1: Latency runs QD1 TC1; cell {n} runs QD{} TC{}", row.spec.qd, row.spec.threads));
            }
            _ => {}
        }
    }
    if let Some(first) = rows.first() {
        for (i, row) in rows.iter().enumerate().skip(1) {
            if (row.spec.qd, row.spec.threads) != (first.spec.qd, first.spec.threads) {
                out.push(format!("3.6: every step runs the same QD/TC; cell {} runs QD{} TC{}, cell 1 runs QD{} TC{}", i + 1, row.spec.qd, row.spec.threads, first.spec.qd, first.spec.threads));
            }
        }
    }
    if let Some((first, got)) = secs_off.first() {
        out.push(format!("{c}: {} of {} cell(s) run a set time other than the standard's 1 minute (60 s); cell {first} runs {got}", secs_off.len(), rows.len()));
    }
    if let Some((first, covers)) = range_off.first() {
        let class = if plan.class == PtsClass::Client { "PTS-C" } else { "PTS-E" };
        out.push(format!("3.4: ActiveRange must be {}% of user capacity for {class}; {} of {} cell(s) cover a different range; cell {first} covers {covers}", plan.active_range_pct(), range_off.len(), rows.len()));
    }
    match (plan.test, wipc) {
        (PtsTest::Wsat, Some(_)) => out.push("10.2: Write Saturation has no WIPC; it starts from the purged drive".into()),
        (PtsTest::Wsat, None) => {}
        (_, None) => out.push(format!("{c} 2.2: WIPC is missing; the standard pre-conditions with 2x user capacity SEQ writes before every test")),
        (_, Some(w)) => {
            let want_bytes = wipc_target_bytes(plan, user_capacity, target_bytes);
            if w.min_bytes != Some(want_bytes) {
                let got = w.min_bytes.unwrap_or(0) as f64 / user_capacity.max(1) as f64;
                let basis = if plan.active_range_gib.is_some() { "2x the small ActiveRange (a listed departure)" } else { "2x user capacity" };
                out.push(format!("{c} 2.2: WIPC must be {basis}; this plan writes {got:.2}x"));
            }
            let bs = if plan.test == PtsTest::Throughput1024k { 1024 * KIB } else { 128 * KIB };
            if (w.seq, w.read_pct, w.bs) != (true, 0, bs) {
                out.push(format!("{c} 2.2: WIPC is SEQ {} writes; this plan's WIPC is {}", bs_label(bs), mix_label(w.seq, w.read_pct, w.bs)));
            }
            if w.range_mb != ar {
                out.push(format!("3.4: WIPC must cover the whole ActiveRange; this plan's WIPC covers {}", range_label(w.range_mb)));
            }
            if let Some(secs) = w.cap {
                out.push(format!("Figure 4-1 note: WIPC runs until 2x user capacity is written, with no time cap; this plan caps it at {secs} s"));
            }
            if let Some(first) = rows.first() {
                if (w.qd, w.threads) != (first.spec.qd, first.spec.threads) {
                    out.push(format!("3.6: WIPC and the test use the same QD/TC; WIPC runs QD{} TC{}, the test QD{} TC{}", w.qd, w.threads, first.spec.qd, first.spec.threads));
                }
            }
        }
    }
    if plan.test != PtsTest::Wsat {
        out.extend(validate_steady_rule(MEASUREMENT_WINDOW, STEADY_RANGE_PCT, STEADY_SLOPE_PCT));
    }
    if matches!(plan.test, PtsTest::Latency | PtsTest::Wsat) {
        let secs = latency_confidence(plan, target_bytes).secs;
        if secs != Some(LAT_CONFIDENCE_SECS) {
            let clause = if plan.test == PtsTest::Latency { "9.2 3.3.1" } else { "10.2 2.4" };
            out.push(format!("{clause}: the RND 4 KiB 0/100 step runs 20 minutes; this plan runs {} s", secs.unwrap_or(0)));
        }
    }
    out
}

/// The 49-cell TC x QD sweep (13.2 sweep, 14.3 3.1): cell counts, TC/QD order, tracking cell, 1-minute cells, and the
/// read mix when one is required.
fn sweep_checks(out: &mut Vec<String>, clause: &str, track_clause: &str, rows: &[Cell], read_pct: Option<u32>) {
    let want = SWEEP_VALUES.len() * SWEEP_VALUES.len();
    if rows.len() != want {
        out.push(format!("{clause}: a sweep is {want} cells (7 TC x 7 QD, 1 minute each); this plan has {} cell(s)", rows.len()));
    }
    for (i, row) in rows.iter().enumerate() {
        let n = i + 1;
        if rows.len() == want {
            let (tc, qd) = sweep_order()[i];
            if (row.spec.threads, row.spec.qd) != (tc, qd) {
                out.push(format!("{clause}: cell {n} must be TC{tc} QD{qd}; this plan runs TC{} QD{}", row.spec.threads, row.spec.qd));
            }
        }
        let is_track = row.spec.threads == 32 && row.spec.qd == 32;
        if row.tracked != is_track {
            out.push(format!("{track_clause}: the tracking cell is TC32 QD32; cell {n} is {}tracked", if row.tracked { "" } else { "not " }));
        }
        if row.spec.secs != Some(CELL_SECS) {
            out.push(format!("{clause}: a cell is 1 minute; cell {n} runs {}", row.spec.secs.map_or("no set time".to_string(), |s| format!("{s} s"))));
        }
        if let Some(rp) = read_pct {
            if row.read_pct != rp {
                out.push(format!("{clause}: the read mix is {rp}% read; cell {n} runs {}% read", row.read_pct));
            }
        }
    }
}

/// WIPC for a sweep or CBW-style test that uses SEQ WIPC (13.1 flow 2.1 for CBW; 14.2 step 2.1 for DIRTH): 2x user capacity,
/// SEQ writes at `bs`, the whole ActiveRange, no time cap.
fn check_wipc_seq(out: &mut Vec<String>, clause: &str, pre: Option<&TestSpec>, plan: &PtsPlan, user_capacity: u64, target_bytes: u64, bs: u64) {
    let ar = active_range_mb(plan, target_bytes);
    let range_label = |r: Option<u64>| r.map_or("the whole drive (100%)".to_string(), |m| format!("{m} MiB"));
    match pre {
        None => out.push(format!("{clause}: WIPC is missing; the standard pre-conditions with 2x user capacity SEQ {} writes before the test", bs_label(bs))),
        Some(w) => {
            let want_bytes = wipc_target_bytes(plan, user_capacity, target_bytes);
            if w.min_bytes != Some(want_bytes) {
                let got = w.min_bytes.unwrap_or(0) as f64 / user_capacity.max(1) as f64;
                out.push(format!("{clause}: WIPC must write 2x user capacity; this plan writes {got:.2}x"));
            }
            if (w.seq, w.read_pct, w.bs) != (true, 0, bs) {
                out.push(format!("{clause}: WIPC is SEQ {} 100% writes; this plan's WIPC is {}", bs_label(bs), mix_label(w.seq, w.read_pct, w.bs)));
            }
            if w.range_mb != ar {
                out.push(format!("3.4: WIPC must cover the whole ActiveRange; this plan's WIPC covers {}", range_label(w.range_mb)));
            }
            if let Some(secs) = w.cap {
                out.push(format!("Figure 4-1 note: WIPC runs until 2x user capacity is written, with no time cap; this plan caps it at {secs} s"));
            }
        }
    }
}

/// CBW and DIRTH pre-conditioning and between-round pre-writes are TC32 QD32 whatever the plan says. An operator QD/TC
/// is listed here so the run is not labelled compliant; only the WIPC follows it.
fn fixed_qd_tc_note(out: &mut Vec<String>, clause: &str, plan: &PtsPlan) {
    let (qd, tc) = plan.qd_tc();
    if (tc, qd) != (SWEEP_VALUES[0], SWEEP_VALUES[0]) {
        out.push(format!("{clause}: pre-conditioning and the between-round pre-write are fixed at TC32 QD32 and ignore the plan's TC{tc} QD{qd}; only the WIPC runs at TC{tc} QD{qd}"));
    }
}

/// Clauses of the four tests with their own builders (11.2, 12.2, 13.2, 14.3). `pre` is the HIR pre-conditioning step (11.2 3),
/// the WIPC of CBW and DIRTH, or None for XSR (no WIPC). Every line names the clause it breaks; empty = conforms.
fn validate_planned(plan: &PtsPlan, rows: &[Cell], pre: Option<&TestSpec>, user_capacity: u64, target_bytes: u64) -> Vec<String> {
    let mut out = Vec::new();
    let ar = active_range_mb(plan, target_bytes);
    let range_label = |r: Option<u64>| r.map_or("the whole drive (100%)".to_string(), |m| format!("{m} MiB"));
    let class = if plan.class == PtsClass::Client { "PTS-C" } else { "PTS-E" };
    let (qd, tc) = plan.qd_tc();
    let range_off: Vec<usize> = rows.iter().enumerate().filter(|(_, r)| r.spec.range_mb != ar).map(|(i, _)| i + 1).collect();
    if let Some(&first) = range_off.first() {
        out.push(format!("3.4: ActiveRange must be {}% of user capacity for {class}; {} of {} cell(s) cover a different range; cell {first} covers {}", plan.active_range_pct(), range_off.len(), rows.len(), range_label(rows[first - 1].spec.range_mb)));
    }
    match plan.test {
        PtsTest::HostIdleRecovery => {
            match pre {
                None => out.push("11.2 3: pre-conditioning is missing: RND 4 KiB 100% writes until steady state".into()),
                Some(p) if (p.seq, p.read_pct, p.bs) != (false, 0, 4 * KIB) => {
                    out.push(format!("11.2 3: pre-conditioning is RND 4 KiB 100% write, with no SEQ WIPC; this plan's is {}", mix_label(p.seq, p.read_pct, p.bs)));
                }
                Some(_) => {}
            }
            if rows.len() != HIR_WAIT_STATES.len() {
                out.push(format!("11.2 4 to 8: five wait states (WS1, WS2, WS3, WS5, WS10); this plan has {}", rows.len()));
            }
            for (i, row) in rows.iter().enumerate() {
                let n = i + 1;
                let p = &row.phase;
                if (row.spec.seq, row.read_pct, row.bs) != (false, 0, 4 * KIB) {
                    out.push(format!("11.2: wait state {n} must be RND 4 KiB 100% write; this plan runs {}", mix_label(row.spec.seq, row.read_pct, row.bs)));
                }
                if let Some(&(name, idle)) = HIR_WAIT_STATES.get(i) {
                    if p.idle_secs != idle {
                        out.push(format!("11.2 4 to 8: {name} idles {idle} s after each {HIR_WRITE_SECS} s write burst; cell {n} idles {} s", p.idle_secs));
                    }
                }
                if (p.cycles, p.write_secs, p.baseline_secs) != (HIR_CYCLES, HIR_WRITE_SECS, HIR_BASELINE_SECS) {
                    out.push(format!("11.2 4 to 8: a wait state is {HIR_CYCLES} cycles of {HIR_WRITE_SECS} s writes then idle, then {HIR_BASELINE_SECS} s of continuous writes; cell {n} runs {} cycles of {} s writes, then {} s", p.cycles, p.write_secs, p.baseline_secs));
                }
                if row.spec.secs != Some(hir_wait_state_secs(p)) {
                    out.push(format!("11.2 4 to 8: cell {n} must last its parts, {} s; it is set to {} s", hir_wait_state_secs(p), row.spec.secs.unwrap_or(0)));
                }
                if (row.spec.qd, row.spec.threads) != (qd, tc) {
                    out.push(format!("11.2 2.2 to 2.3: cell {n} must run QD{qd} TC{tc}; it runs QD{} TC{}", row.spec.qd, row.spec.threads));
                }
            }
        }
        PtsTest::CrossStimulusRecovery => {
            if pre.is_some() {
                out.push("12.2 step 1: Cross Stimulus Recovery purges and starts with no WIPC; this plan has a WIPC".into());
            }
            // (SEQ, block size, minimum seconds, label) for the three segments, 12.2 2 to 4.
            let want: [(bool, u64, u64, &str); 3] = [(true, 1024 * KIB, 8 * 3600, "Group 1 SEQ 1024KiB"), (false, 8 * KIB, 6 * 3600, "Group 2 RND 8KiB"), (true, 1024 * KIB, 8 * 3600, "Group 3 SEQ 1024KiB")];
            if rows.len() != want.len() {
                out.push(format!("12.2 2 to 4: three sustained segments (8 h SEQ 1024KiB W, 6 h RND 8KiB W, 8 h SEQ 1024KiB W); this plan has {}", rows.len()));
            }
            for (i, row) in rows.iter().enumerate() {
                let n = i + 1;
                if let Some(&(seq, bs, min, label)) = want.get(i) {
                    if (row.spec.seq, row.read_pct, row.bs) != (seq, 0, bs) {
                        out.push(format!("12.2 2 to 4: segment {n} must be {label} 100% write; this plan runs {}", mix_label(row.spec.seq, row.read_pct, row.bs)));
                    }
                    let secs = row.spec.secs.unwrap_or(0);
                    if secs < min {
                        out.push(format!("12.2 2 to 4: segment {n} runs {secs} s; its minimum is {min} s"));
                    }
                }
                if row.phase.log_secs != CELL_SECS {
                    out.push(format!("12.2 2 to 4: the segments log every minute; segment {n} logs every {} s", row.phase.log_secs));
                }
                if row.tracked {
                    out.push(format!("12.2: Cross Stimulus Recovery has no steady-state test; segment {n} is tracked"));
                }
            }
            let total: u64 = rows.iter().map(|r| r.spec.secs.unwrap_or(0)).sum();
            if total < 22 * 3600 {
                out.push(format!("12.2 2 to 4: the minimum total is 22 h; this plan's segments total {} h", total / 3600));
            }
        }
        PtsTest::CompositeBlockSize => {
            fixed_qd_tc_note(&mut out, "13.2 3.1.2, 3.1.3 and 4.2.1", plan);
            check_wipc_seq(&mut out, "13.1", pre, plan, user_capacity, target_bytes, 128 * KIB);
            sweep_checks(&mut out, "13.2 sweep", "13.2 4.3.3", rows, Some(40));
            let mix = rows.first().map(|r| r.phase.mix.clone()).unwrap_or_default();
            let total: u32 = mix.iter().map(|m| m.1).sum();
            if mix.len() != 12 || total != 100 {
                out.push(format!("13.2 2.1.3: the composite block-size mix is 12 sizes whose probabilities total 100%; this plan has {} size(s) totalling {total}%", mix.len()));
            }
            if rows.iter().any(|r| r.phase.mix != mix) {
                out.push("13.2 2.1.3: every cell of a sweep runs the same block-size mix".into());
            }
            if rows.first().is_some_and(|r| r.phase.skew != CBW_SKEW) {
                out.push("13.2 Table 13-2: access ranges are 50% of accesses in the first 5% of LBAs, 30% in the next 15%, 20% in the remaining 80%".into());
            }
        }
        PtsTest::Dirth => {
            fixed_qd_tc_note(&mut out, "14.3 2.1.3 and 3.2.1", plan);
            check_wipc_seq(&mut out, "14.2 step 2.1", pre, plan, user_capacity, target_bytes, 128 * KIB);
            sweep_checks(&mut out, "14.3 3.1 to 3.3", "14.3 3.3.3", rows, None);
            if let Some(first) = rows.first() {
                if let Some(off) = rows.iter().position(|r| r.bs != first.bs || r.read_pct != first.read_pct) {
                    out.push(format!("14.2 step 2.2: one block size and read mix for the whole sweep; cell {} differs from cell 1", off + 1));
                }
                if first.bs == 0 {
                    out.push("14.2 step 2.2: the sweep needs one block size".into());
                }
            }
            // Strict Client DIRTH performs the transition at the phase boundary.
            // Other runs retain the initial cache state.
            if plan.class == PtsClass::Client {
                if !plan.strict { out.push("14.3 3.1.1: the sweep runs with the volatile write cache disabled; PTS-C pre-conditioning enables it (14.3 2.1.1), and this run keeps it enabled, since strict mode was not selected".into()); }
            }
        }
        _ => {}
    }
    out
}

/// Dry run of a whole PTS plan on a drive of `user_capacity` bytes with `logical_sector`-byte LBAs: the matrix the
/// engine would build, the WIPC it would write, and every departure from the standard (including cells the drive cannot
/// address). Runs nothing and touches no drive.
pub fn check_plan(plan: &PtsPlan, user_capacity: u64, logical_sector: u64) -> Vec<String> {
    let mut out = wsat_bound_notes(plan);
    out.extend(check_plan_rows(plan, user_capacity, logical_sector));
    out
}

/// The WSAT time bound the user set: at least 1 hour, and any value other than the standard's 6 hours is named as a
/// departure.
pub fn wsat_bound_notes(plan: &PtsPlan) -> Vec<String> {
    match (plan.test, plan.wsat_max_hours) {
        (PtsTest::Wsat, Some(0)) => vec!["WSAT time bound must be at least 1 hour; 0 hours would stop before any write.".to_string()],
        (PtsTest::Wsat, Some(h)) if h != WSAT_HOURS => vec![format!("WSAT time bound is {h} hours; the PTS standard sets {WSAT_HOURS} hours (10.2 step 2.2), so this run departs from it.")],
        _ => Vec::new(),
    }
}

fn check_plan_rows(plan: &PtsPlan, user_capacity: u64, logical_sector: u64) -> Vec<String> {
    match plan.test {
        PtsTest::HostIdleRecovery => return validate_planned(plan, &hir_rows(plan, user_capacity), Some(&hir_precondition(plan, user_capacity)), user_capacity, user_capacity),
        PtsTest::CrossStimulusRecovery => return validate_planned(plan, &xsr_rows(plan, user_capacity), None, user_capacity, user_capacity),
        PtsTest::CompositeBlockSize => {
            let rows = cbw_rows(plan, user_capacity, &CBW_MIX, logical_sector);
            let pre = wipc(plan, user_capacity, user_capacity);
            return validate_planned(plan, &rows, pre.as_ref(), user_capacity, user_capacity);
        }
        PtsTest::Dirth => {
            let (bs, read) = dirth_access(plan);
            let rows = dirth_rows(plan, user_capacity, bs, read);
            let pre = wipc(plan, user_capacity, user_capacity);
            return validate_planned(plan, &rows, pre.as_ref(), user_capacity, user_capacity);
        }
        _ => {}
    }
    let (cells, not_run) = round_cells(plan, logical_sector, user_capacity);
    let w = wipc(plan, user_capacity, user_capacity);
    let mut out: Vec<String> = not_run.iter().map(|n| format!("{}: {n}", clause(plan.test))).collect();
    out.extend(validate_pts_plan(plan, &cells, w.as_ref(), user_capacity, user_capacity));
    out
}

/// One between-round pre-write, or one histogram point's pre-write, stops by the rule that applies to it (4.2.1): the
/// 5-minute floor, then 10% of user capacity written; the 30-minute cap ends it whatever was written. None = keep going.
fn prewrite_stop(elapsed: u64, written: u64, user_capacity: u64, t: &CbwTiming) -> Option<String> {
    if elapsed >= t.prewrite_max_secs {
        return Some(format!("{elapsed} s elapsed: the {} s cap (4.2.1)", t.prewrite_max_secs));
    }
    let want = u128::from(user_capacity) * u128::from(t.prewrite_capacity_pct);
    if elapsed >= t.prewrite_min_secs && u128::from(written) * 100 >= want {
        return Some(format!("{}% of user capacity written after the {} s floor (4.2.1)", t.prewrite_capacity_pct, t.prewrite_min_secs));
    }
    None
}

/// The between-round pre-write (4.2): `c` (40/60 at TC32 QD32) in 1-minute cells, logged to the between-round series,
/// until `prewrite_stop`. Its minutes, time and bytes go to `pts_prewrites`.
#[allow(clippy::too_many_arguments)]
fn cbw_prewrite(label: String, series: &str, c: &TestSpec, timing: &CbwTiming, user_capacity: u64, clock: &mut u64, rep: &mut PtsReport, run: &mut impl FnMut(Step) -> Result<TestResult, String>) -> Result<(), String> {
    let cell = c.secs.unwrap_or(CELL_SECS).max(1);
    let (mut elapsed, mut written, mut minute) = (0u64, 0u64, 0u32);
    let stop = loop {
        minute += 1;
        let r = run(Step::Timed { label: format!("{label}, minute {minute}"), spec: c })?;
        elapsed += cell;
        *clock += cell;
        written += r.bytes_w;
        push_sample(&mut rep.series, series, sample(*clock, &r));
        if let Some(why) = prewrite_stop(elapsed, written, user_capacity, timing) {
            break why;
        }
    };
    rep.pts_prewrites.push(PtsPrewrite { label, minutes: minute, secs: elapsed, bytes_written: written, stop });
    Ok(())
}

/// The IOPS, ART and MRT of every sweep point over the Measurement Window (the last five rounds, 2.1.13), in sweep order:
/// the Steady State data of 5.1 and the OIO curve of plot 13-18.
fn window_points(rounds: &[Vec<CellValue>]) -> Vec<PtsOioPoint> {
    let window = &rounds[rounds.len().saturating_sub(MEASUREMENT_WINDOW)..];
    sweep_order()
        .into_iter()
        .enumerate()
        .map(|(i, (tc, qd))| {
            let cells: Vec<&CellValue> = window.iter().filter_map(|row| row.get(i)).collect();
            let k = cells.len().max(1) as f64;
            PtsOioPoint {
                tc,
                qd,
                toio: tc * qd,
                iops: cells.iter().map(|c| c.iops).sum::<f64>() / k,
                art_us: cells.iter().map(|c| c.avg_latency_us).sum::<f64>() / k,
            }
        })
        .collect()
}

/// The MaxIOPS, MidIOPS and MinIOPS points (6.1 to 6.3). MaxIOPS: the highest IOPS whose ART is below 5 ms (ties to the
/// lower TOIO); if no point meets 5 ms, the lowest-ART point, listed as a departure. MinIOPS: TC1 QD1. MidIOPS: the point
/// whose IOPS is nearest halfway between MinIOPS and MaxIOPS (one point; the standard asks for at least one).
/// `clause` names the clause in the deviation line: "13.2 6.1.2" for CBW, "14.3 5.1.2" for DIRTH.
fn pick_points(points: &[PtsOioPoint], rep: &mut PtsReport, clause: &str) -> Option<(PtsOioPoint, PtsOioPoint, PtsOioPoint)> {
    let fast: Vec<&PtsOioPoint> = points.iter().filter(|p| p.art_us < 5000.0).collect();
    let max = if let Some(m) = fast.iter().copied().max_by(|a, b| a.iops.total_cmp(&b.iops).then(b.toio.cmp(&a.toio))) {
        m.clone()
    } else {
        rep.deviations.push(format!("{clause}: no operating point has an ART below 5 ms; the MaxIOPS point is the lowest-ART point"));
        points.iter().min_by(|a, b| a.art_us.total_cmp(&b.art_us))?.clone()
    };
    let min = points.iter().find(|p| p.tc == 1 && p.qd == 1)?.clone();
    let half = (max.iops + min.iops) / 2.0;
    let mid = points
        .iter()
        .filter(|p| !((p.tc, p.qd) == (max.tc, max.qd) || (p.tc, p.qd) == (min.tc, min.qd)))
        .min_by(|a, b| (a.iops - half).abs().total_cmp(&(b.iops - half).abs()))?
        .clone();
    Some((max, min, mid))
}

/// A response-time histogram from one run's fine histogram (v3, 1536 buckets of 1/64 octave: bucket i covers
/// [2^(i/64), 2^((i+1)/64)) microseconds). The empty bins between the populated ones are kept.
fn fine_histogram(name: String, r: &TestResult) -> Option<PtsHistogram> {
    let dense = r.v3.fine_hist.as_ref()?.to_dense(FINE_BINS);
    let first = dense.iter().position(|&c| c > 0)?;
    let last = dense.iter().rposition(|&c| c > 0)?;
    let bins = (first..=last)
        .map(|i| PtsHistBin { lo_us: 2f64.powf(i as f64 / FINE_PER_OCTAVE), hi_us: 2f64.powf((i + 1) as f64 / FINE_PER_OCTAVE), count: dense[i] })
        .collect();
    Some(PtsHistogram { name, bins })
}

/// One histogram point (7.2 to 9.3): 60 minutes of the access pattern at R/W 0/100 at the point's TC and QD, logged each
/// minute, then 10 minutes of the access pattern at the point's TC and QD with its histogram captured.
#[allow(clippy::too_many_arguments)]
fn cbw_point_histogram(plan: &PtsPlan, timing: &CbwTiming, point: &PtsOioPoint, name: &str, target_bytes: u64, sector: u64, clock: &mut u64, rep: &mut PtsReport, run: &mut impl FnMut(Step) -> Result<TestResult, String>) -> Result<(), String> {
    let cell = plan.cell_secs().max(1);
    let (tc, qd) = (point.tc, point.qd);
    let pre = cbw_spec(plan, target_bytes, format!("PTS CBW {name} pre-write RND R/W 0/100 TC{tc} QD{qd}"), 0, tc, qd, cell, sector);
    let (mut minutes, mut written, mut elapsed) = (0u32, 0u64, 0u64);
    while elapsed < timing.mid_prewrite_secs {
        minutes += 1;
        let r = run(Step::Timed { label: format!("CBW {name} pre-write, minute {minutes}"), spec: &pre })?;
        elapsed += cell;
        *clock += cell;
        written += r.bytes_w;
        push_sample(&mut rep.series, &format!("CBW {name} pre-write"), sample(*clock, &r));
    }
    rep.pts_prewrites.push(PtsPrewrite { label: format!("{name} pre-write (R/W 0/100, TC{tc} QD{qd})"), minutes, secs: elapsed, bytes_written: written, stop: format!("{} s (7.2.1)", timing.mid_prewrite_secs) });
    let cap = cbw_spec(plan, target_bytes, format!("PTS CBW {name} histogram capture RND TC{tc} QD{qd} R/W 40/60"), 40, tc, qd, timing.capture_secs, sector);
    let r = run(Step::Timed { label: format!("CBW {name} histogram capture, {} s", timing.capture_secs), spec: &cap })?;
    *clock += timing.capture_secs;
    push_sample(&mut rep.series, &format!("CBW {name} histogram capture"), sample(*clock, &r));
    if r.max_us > FINE_TOP_US {
        rep.deviations.push(format!("13.2 {name} histogram: the maximum response time {:.0} us is past the histogram's top ({FINE_TOP_US:.0} us); its last bin is open", r.max_us));
    }
    let label = format!("{name} TC{tc} QD{qd} (TOIO {}), MRT {:.0} us", point.toio, r.max_us);
    match fine_histogram(label, &r) {
        Some(h) => rep.pts_histograms.push(h),
        None => rep.deviations.push(format!("13.2 {name} histogram: no response-time histogram was captured for TC{tc} QD{qd}")),
    }
    Ok(())
}

/// The CBW steps after WIPC (13.2 3 to 10), in the standard's order: the workload-dependent pre-conditioning (3), the
/// demand variation rounds with a between-round pre-write before each (4) until steady state or Round 25, the points (5, 6)
/// and the three histograms (7 to 9). Every step's length is added to `clock`, the test clock the series are stamped with.
#[allow(clippy::too_many_arguments)]
fn run_cbw(plan: &PtsPlan, timing: &CbwTiming, user_capacity: u64, target_bytes: u64, sector: u64, clock: &mut u64, rep: &mut PtsReport, run: &mut impl FnMut(Step) -> Result<TestResult, String>) -> Result<(), String> {
    let cell = plan.cell_secs().max(1);
    // 13.2 3.1.2, 3.1.3 and 4.2.1 fix pre-conditioning and the between-round pre-write at TC32 QD32; an operator QD/TC
    // (`plan.qd_tc()`, which the WIPC follows) does not reach them. `validate_planned` names the override.
    let (qd, tc) = (SWEEP_VALUES[0], SWEEP_VALUES[0]);
    // 3: pre-conditioning at R/W 0/100, 1-minute samples; the first minute, then one every `pc_gap_secs` (3.2.2.2).
    let pc = cbw_spec(plan, target_bytes, "PTS CBW pre-conditioning RND R/W 0/100".into(), 0, tc, qd, cell, sector);
    let gap_minutes = (timing.pc_gap_secs / cell).max(1);
    let mut pc_track = Tracked { name: "CBW pre-conditioning overall IOPS (1-minute samples 30 minutes apart, 3.2.2)".into(), read_pct: 0, bs: CBW_MAX_BS, ..Default::default() };
    let mut minute = 0u32;
    loop {
        minute += 1;
        let r = run(Step::Timed { label: format!("CBW pre-conditioning minute {minute}"), spec: &pc })?;
        *clock += cell;
        push_sample(&mut rep.series, "CBW pre-conditioning", sample(*clock, &r));
        if ((minute - 1) as u64).is_multiple_of(gap_minutes) {
            pc_track.rounds.push(r.iops);
            let round = pc_track.rounds.len() as u32;
            if judge(std::slice::from_mut(&mut pc_track)) {
                break;
            }
            if round >= MAX_ROUNDS {
                rep.deviations.push(format!("13.2 3.2.2: pre-conditioning steady state not reached by Round {round}; the test continues with step 4"));
                break;
            }
        }
    }
    rep.tracked.push(pc_track);
    // 4: demand variation. The sweep's tracking cell is TC32 QD32, and the window is judged on its IOPS (4.3.3).
    let sweep = cbw_rows(plan, target_bytes, &CBW_MIX, sector);
    rep.tracked.push(Tracked { name: "CBW TC32 QD32 IOPS (round tracking, 4.3.3 and 2.1.24)".into(), read_pct: 40, bs: CBW_MAX_BS, ..Default::default() });
    let mut round = 0u32;
    loop {
        round += 1;
        let pw = cbw_spec(plan, target_bytes, format!("PTS CBW between-round pre-write RND R/W 40/60 TC32 QD32 (round {round})"), 40, tc, qd, cell, sector);
        cbw_prewrite(format!("CBW between-round pre-write before round {round}"), "CBW between-round pre-writes", &pw, timing, user_capacity, clock, rep, run)?;
        let mut row = Vec::with_capacity(sweep.len());
        for c in sweep.iter() {
            let r = run(Step::Cell { round, spec: &c.spec })?;
            *clock += cell;
            if c.tracked {
                rep.tracked[1].rounds.push(r.iops);
            }
            row.push(value(c, &r));
        }
        rep.rounds.push(row);
        if judge(&mut rep.tracked[1..]) {
            rep.steady_round = Some(round);
            break;
        }
        if round >= MAX_ROUNDS {
            rep.deviations.push(format!("13.2 4.3.3: steady state not reached by Round {round}; reported from the Measurement Window"));
            break;
        }
    }
    if round as usize >= MEASUREMENT_WINDOW {
        rep.measurement_window = Some((round - MEASUREMENT_WINDOW as u32 + 1, round));
    }
    // 5 and 6: the steady-state OIO curve and the three operating points.
    let points = window_points(&rep.rounds);
    let (max, min, mid) = pick_points(&points, rep, "13.2 6.1.2").ok_or("CBW: the sweep has no MaxIOPS, MinIOPS or MidIOPS point")?;
    rep.pts_iops_markers = vec![
        PtsIopsMarker { name: "MaxIOPS".into(), toio: max.toio, iops: max.iops },
        PtsIopsMarker { name: "MidIOPS".into(), toio: mid.toio, iops: mid.iops },
        PtsIopsMarker { name: "MinIOPS".into(), toio: min.toio, iops: min.iops },
    ];
    rep.pts_oio_curve = points;
    // 7 to 9: MaxIOPS, MinIOPS and MidIOPS histograms, each after its own pre-write.
    cbw_point_histogram(plan, timing, &max, "MaxIOPS", target_bytes, sector, clock, rep, run)?;
    cbw_point_histogram(plan, timing, &min, "MinIOPS", target_bytes, sector, clock, rep, run)?;
    cbw_point_histogram(plan, timing, &mid, "MidIOPS", target_bytes, sector, clock, rep, run)?;
    Ok(())
}

/// The CBW run after the purge (13.2 1 to 10): the sector is checked first, then the dry-run rows and WIPC (every departure
/// is named), then WIPC, then `run_cbw`.
fn execute_cbw(plan: &PtsPlan, user_capacity: u64, target_bytes: u64, logical_sector: u64, mut rep: PtsReport, mut run: impl FnMut(Step) -> Result<TestResult, String>) -> Result<PtsReport, String> {
    // Refused before any step: a drive whose sector cannot address Table 13-1's 0.5 to 3.5 KiB sizes never reaches the I/O.
    if let Some(e) = cbw_sector_refusal(plan, logical_sector) {
        return Err(e);
    }
    let rows = cbw_rows(plan, target_bytes, &CBW_MIX, logical_sector);
    let pre = wipc(plan, user_capacity, target_bytes);
    rep.deviations.extend(validate_pts_plan(plan, &rows, pre.as_ref(), user_capacity, target_bytes));
    // Check the actual SYS_CPU capture after running the timed phases.
    if let Some(w) = pre {
        let r = run(Step::Wipc(&w))?;
        rep.wipc_bytes_written = r.bytes_w;
        let want = wipc_target_bytes(plan, user_capacity, target_bytes);
        if r.bytes_w < want {
            rep.deviations.push(format!("WIPC wrote {} bytes, short of 2x user capacity ({want} bytes)", r.bytes_w));
        }
    }
    let mut clock = 0u64;
    run_cbw(plan, &CBW_SPEC, user_capacity, target_bytes, logical_sector, &mut clock, &mut rep, &mut run)?;
    check_cpu_samples(&mut rep, "13.2");
    rep.compliant = rep.deviations.is_empty();
    Ok(rep)
}

/// Steps a CBW or DIRTH run takes at most: pre-conditioning to Round 25 (one per minute), then per round the pre-write (at
/// most its cap) and the 49 sweep cells, then the three histograms (pre-write minutes and the capture).
fn cbw_max_steps(plan: &PtsPlan, t: &CbwTiming) -> usize {
    let cell = plan.cell_secs().max(1);
    let pc = ((MAX_ROUNDS - 1) as u64 * (t.pc_gap_secs / cell).max(1) + 1) as usize;
    let per_round = (t.prewrite_max_secs / cell) as usize + sweep_order().len();
    let hist = 3 * ((t.mid_prewrite_secs / cell) as usize + 1);
    1 + pc + MAX_ROUNDS as usize * per_round + hist
}

/// One DIRTH histogram point (14.3 6.2 to 8.3): 60 minutes of R/W 0/100 at the access block size, logged every minute, then
/// 10 minutes of the access pattern (R/W RW1) with its response-time histogram captured. The standard does not name the TC
/// and QD of these two steps; both follow the point (an open question in the report).
#[allow(clippy::too_many_arguments)]
fn dirth_point_histogram(plan: &PtsPlan, timing: &CbwTiming, point: &PtsOioPoint, name: &str, target_bytes: u64, clock: &mut u64, rep: &mut PtsReport, run: &mut impl FnMut(Step) -> Result<TestResult, String>) -> Result<(), String> {
    let cell = plan.cell_secs().max(1);
    let (bs, read) = dirth_access(plan);
    let (tc, qd) = (point.tc, point.qd);
    let ar = active_range_mb(plan, target_bytes);
    let mut pre = spec(format!("PTS DIRTH {name} pre-write RND R/W 0/100 TC{tc} QD{qd}"), false, bs, 0, qd, tc, ar);
    pre.secs = Some(cell);
    let (mut minutes, mut written, mut elapsed) = (0u32, 0u64, 0u64);
    while elapsed < timing.mid_prewrite_secs {
        minutes += 1;
        let r = run(Step::Timed { label: format!("DIRTH {name} pre-write, minute {minutes}"), spec: &pre })?;
        elapsed += cell;
        *clock += cell;
        written += r.bytes_w;
        push_sample(&mut rep.series, &format!("DIRTH {name} pre-write"), sample(*clock, &r));
    }
    rep.pts_prewrites.push(PtsPrewrite { label: format!("{name} pre-write (R/W 0/100, TC{tc} QD{qd})"), minutes, secs: elapsed, bytes_written: written, stop: format!("{} s (14.3 {name} pre-write)", timing.mid_prewrite_secs) });
    let mut cap = spec(format!("PTS DIRTH {name} histogram capture RND TC{tc} QD{qd} R/W {}", rw_label(read)), false, bs, read, qd, tc, ar);
    cap.secs = Some(timing.capture_secs);
    let r = run(Step::Timed { label: format!("DIRTH {name} histogram capture, {} s", timing.capture_secs), spec: &cap })?;
    *clock += timing.capture_secs;
    push_sample(&mut rep.series, &format!("DIRTH {name} histogram capture"), sample(*clock, &r));
    if r.max_us > FINE_TOP_US {
        rep.deviations.push(format!("14.3 {name} histogram: the maximum response time {:.0} us is past the histogram's top ({FINE_TOP_US:.0} us); its last bin is open", r.max_us));
    }
    let label = format!("{name} TC{tc} QD{qd} (TOIO {}), MRT {:.0} us", point.toio, r.max_us);
    match fine_histogram(label, &r) {
        Some(h) => rep.pts_histograms.push(h),
        None => rep.deviations.push(format!("14.3 {name} histogram: no response-time histogram was captured for TC{tc} QD{qd}")),
    }
    Ok(())
}

/// The DIRTH steps after WIPC (14.3 2 to 9), in the standard's order: the workload-dependent pre-conditioning (2), the
/// rounds of the TC x QD sweep with an inter-round pre-write before each (3) until steady state or Round 25, the MaxIOPS,
/// MinIOPS and MidIOPS points (5), and their histograms in that order (6 to 8). Each step's length is added to `clock`.
#[allow(clippy::too_many_arguments)]
fn run_dirth(plan: &PtsPlan, timing: &CbwTiming, user_capacity: u64, target_bytes: u64, clock: &mut u64, rep: &mut PtsReport, run: &mut impl FnMut(Step) -> Result<TestResult, String>) -> Result<(), String> {
    let cell = plan.cell_secs().max(1);
    let (bs, read) = dirth_access(plan);
    // 2: pre-conditioning at R/W 0/100 of the access block size at TC32 QD32 (2.1.2, 2.1.3), 1-minute samples; the first
    // minute, then one every `pc_gap_secs` (2.2.2).
    let mut pc = spec("PTS DIRTH pre-conditioning RND R/W 0/100".into(), false, bs, 0, 32, 32, active_range_mb(plan, target_bytes));
    pc.secs = Some(cell);
    let gap_minutes = (timing.pc_gap_secs / cell).max(1);
    let mut pc_track = Tracked { name: "DIRTH pre-conditioning overall IOPS (1-minute samples 30 minutes apart, 2.2.2)".into(), read_pct: 0, bs, ..Default::default() };
    let mut minute = 0u32;
    loop {
        minute += 1;
        let r = run(Step::Timed { label: format!("DIRTH pre-conditioning minute {minute}"), spec: &pc })?;
        *clock += cell;
        push_sample(&mut rep.series, "DIRTH pre-conditioning", sample(*clock, &r));
        if ((minute - 1) as u64).is_multiple_of(gap_minutes) {
            pc_track.rounds.push(r.iops);
            let round = pc_track.rounds.len() as u32;
            if judge(std::slice::from_mut(&mut pc_track)) {
                break;
            }
            if round >= MAX_ROUNDS {
                rep.deviations.push(format!("14.3 2.2.2: pre-conditioning steady state not reached by Round {round}; the test continues with step 3"));
                break;
            }
        }
    }
    rep.tracked.push(pc_track);
    if plan.strict && plan.class == PtsClass::Client {
        run(Step::DisableSweepCache)?;
        rep.sweep_cache_disabled = true;
    }
    // 3: the sweep. The tracking cell is TC32 QD32 at the access pattern (3.3.3). Each inter-round pre-write runs the access
    // pattern at TC32 QD32 (3.2.1), 1-minute samples.
    let sweep = dirth_rows(plan, target_bytes, bs, read);
    rep.tracked.push(Tracked { name: "DIRTH TC32 QD32 IOPS (round tracking, 3.3.3)".into(), read_pct: read, bs, ..Default::default() });
    let mut round = 0u32;
    loop {
        round += 1;
        let mut pw = spec(format!("PTS DIRTH between-round pre-write RND R/W {} TC32 QD32 (round {round})", rw_label(read)), false, bs, read, 32, 32, active_range_mb(plan, target_bytes));
        pw.secs = Some(cell);
        cbw_prewrite(format!("DIRTH between-round pre-write before round {round}"), "DIRTH between-round pre-writes", &pw, timing, user_capacity, clock, rep, run)?;
        let mut row = Vec::with_capacity(sweep.len());
        for c in sweep.iter() {
            let r = run(Step::Cell { round, spec: &c.spec })?;
            *clock += cell;
            if c.tracked {
                rep.tracked[1].rounds.push(r.iops);
            }
            row.push(value(c, &r));
        }
        rep.rounds.push(row);
        if judge(&mut rep.tracked[1..]) {
            rep.steady_round = Some(round);
            break;
        }
        if round >= MAX_ROUNDS {
            rep.deviations.push(format!("14.3 3.3.3: steady state not reached by Round {round}; reported from the Measurement Window"));
            break;
        }
    }
    if round as usize >= MEASUREMENT_WINDOW {
        rep.measurement_window = Some((round - MEASUREMENT_WINDOW as u32 + 1, round));
    }
    // 4 and 5: the steady-state OIO curve and the three operating points.
    let points = window_points(&rep.rounds);
    let (max, min, mid) = pick_points(&points, rep, "14.3 5.1.2").ok_or("DIRTH: the sweep has no MaxIOPS, MinIOPS or MidIOPS point")?;
    rep.pts_iops_markers = vec![
        PtsIopsMarker { name: "MaxIOPS".into(), toio: max.toio, iops: max.iops },
        PtsIopsMarker { name: "MidIOPS".into(), toio: mid.toio, iops: mid.iops },
        PtsIopsMarker { name: "MinIOPS".into(), toio: min.toio, iops: min.iops },
    ];
    rep.pts_oio_curve = points;
    // 6 to 8: the MaxIOPS, MinIOPS and MidIOPS histograms, each after its own pre-write.
    dirth_point_histogram(plan, timing, &max, "MaxIOPS", target_bytes, clock, rep, run)?;
    dirth_point_histogram(plan, timing, &min, "MinIOPS", target_bytes, clock, rep, run)?;
    dirth_point_histogram(plan, timing, &mid, "MidIOPS", target_bytes, clock, rep, run)?;
    Ok(())
}

/// The DIRTH run after the purge (14.3 1 to 9): the sector and access pattern are checked first (refused before any step),
/// then the dry-run rows and WIPC (every departure is named), then WIPC, then `run_dirth`.
fn execute_dirth(plan: &PtsPlan, user_capacity: u64, target_bytes: u64, logical_sector: u64, mut rep: PtsReport, mut run: impl FnMut(Step) -> Result<TestResult, String>) -> Result<PtsReport, String> {
    if let Some(e) = dirth_access_refusal(plan).or_else(|| cbw_sector_refusal(plan, logical_sector)) {
        return Err(e);
    }
    let (bs, read) = dirth_access(plan);
    let rows = dirth_rows(plan, target_bytes, bs, read);
    let pre = wipc(plan, user_capacity, target_bytes);
    rep.deviations.extend(validate_pts_plan(plan, &rows, pre.as_ref(), user_capacity, target_bytes));
    // Check the actual SYS_CPU capture after running the timed phases.
    if let Some(w) = pre {
        let r = run(Step::Wipc(&w))?;
        rep.wipc_bytes_written = r.bytes_w;
        let want = wipc_target_bytes(plan, user_capacity, target_bytes);
        if r.bytes_w < want {
            rep.deviations.push(format!("WIPC wrote {} bytes, short of 2x user capacity ({want} bytes)", r.bytes_w));
        }
    }
    let mut clock = 0u64;
    run_dirth(plan, &DIRTH_SPEC, user_capacity, target_bytes, &mut clock, &mut rep, &mut run)?;
    check_cpu_samples(&mut rep, "14.3");
    rep.compliant = rep.deviations.is_empty();
    Ok(rep)
}

/// What `execute` asks the engine to run.
pub enum Step<'a> {
    /// PTS-C DIRTH 14.3 3.1.1. The caller verifies the disabled state or aborts.
    DisableSweepCache,
    Wipc(&'a TestSpec),
    Cell { round: u32, spec: &'a TestSpec },
    Confidence(&'a TestSpec),
    WsatMinute { minute: u32, spec: &'a TestSpec },
    /// HIR: a timed wait with no host I/O of `secs` seconds. Returns no result (the caller ignores its TestResult).
    Idle { label: String, secs: u64 },
    /// HIR and XSR: one timed write run at `spec` (its `secs` is the run length; a burst or a 1-minute logged cell).
    Timed { label: String, spec: &'a TestSpec },
}

/// Runs a whole PTS test through `run` (one engine call per step; the engine keeps sequential position between
/// calls when `seq_start` is given). The caller has already purged (or recorded that it did not).
pub fn execute(plan: &PtsPlan, user_capacity: u64, target_bytes: u64, logical_sector: u64, mut run: impl FnMut(Step) -> Result<TestResult, String>) -> Result<PtsReport, String> {
    let (qd, tc) = plan.qd_tc();
    let mut rep = PtsReport {
        strict: plan.strict,
        report_fields: plan.report_fields.clone(),
        standard: STANDARD.into(),
        test: plan.title().into(),
        class: match plan.class { PtsClass::Enterprise => "PTS-E", PtsClass::Client => "PTS-C" }.into(),
        qd,
        threads: tc,
        active_range_pct: plan.active_range_pct(),
        user_capacity_bytes: user_capacity,
        target_bytes,
        cell_secs: plan.cell_secs(),
        metric: match plan.metric() { Metric::Iops => "IOPS", Metric::MBps => "MB/s", Metric::AvgLatencyUs => "average latency (us)" }.into(),
        logical_sector,
        ..Default::default()
    };
    // The cell length is named once, by `validate_pts_plan` below (it fires for every cell that runs another time); the
    // small ActiveRange is the plan's own departure, named here and not by the validator (its cells match the range).
    if let Some(g) = plan.active_range_gib {
        // Capacities are reported in base 10 (SNIA PTS 2.4.1): the GiB the plan sets, shown as decimal GB.
        let range_bytes = g as f64 * 1073741824.0;
        rep.deviations.push(format!("ActiveRange limited to the first {:.2} GB ({:.2}% of user capacity), WIPC 2x that range; the standard tests {}%", range_bytes / 1e9, range_bytes * 100.0 / user_capacity.max(1) as f64, plan.active_range_pct()));
    }
    if matches!(plan.test, PtsTest::HostIdleRecovery | PtsTest::CrossStimulusRecovery) {
        return execute_timed(plan, user_capacity, target_bytes, rep, run);
    }
    if plan.test == PtsTest::CompositeBlockSize {
        return execute_cbw(plan, user_capacity, target_bytes, logical_sector, rep, run);
    }
    if plan.test == PtsTest::Dirth {
        return execute_dirth(plan, user_capacity, target_bytes, logical_sector, rep, run);
    }
    let (mut cells, not_run) = round_cells(plan, logical_sector, target_bytes);
    if !not_run.is_empty() {
        rep.deviations.push(format!("{} matrix cell(s) not run: block size below the target's logical sector", not_run.len()));
    }
    rep.not_run = not_run;
    // Sequential position carried from WIPC into the test and from step to step (8.2 2.4.1.5).
    let mut seq_slot: Option<u64> = None;
    let wipc_spec = wipc(plan, user_capacity, target_bytes);
    // Every clause this plan breaks is named here (dry-run checks; see `validate_pts_plan`).
    rep.deviations.extend(validate_pts_plan(plan, &cells, wipc_spec.as_ref(), user_capacity, target_bytes));
    if let Some(w) = wipc_spec {
        let r = run(Step::Wipc(&w))?;
        rep.wipc_bytes_written = r.bytes_w;
        seq_slot = r.seq_end;
        let want = wipc_target_bytes(plan, user_capacity, target_bytes);
        if r.bytes_w < want {
            rep.deviations.push(format!("WIPC wrote {} bytes, short of 2x user capacity ({want} bytes)", r.bytes_w));
        }
    }
    if plan.test == PtsTest::Wsat {
        let Some(c) = cells.first() else {
            return Err("WSAT: its 4 KiB cell cannot run on this target (block size below the drive's LBA size), so there is nothing to measure.".into());
        };
        let timing = wsat_timing(plan);
        if let Some(h) = plan.wsat_max_hours.filter(|h| *h != WSAT_HOURS) {
            rep.deviations.push(format!("WSAT time bound is {h} hours; the PTS standard sets {WSAT_HOURS} hours (10.2 step 2.2)."));
        }
        run_wsat(plan, &timing, user_capacity, c, &mut rep, &mut run)?;
        let s = latency_confidence(plan, target_bytes);
        let r = run(Step::Confidence(&s))?;
        rep.confidence_p99999_us = Some(r.p99999_us);
        rep.confidence = Some(CellValue { name: s.name.clone(), read_pct: 0, bs: 4 * KIB, iops: r.iops, mb_s: r.mbps, avg_latency_us: r.lat_avg_us, max_latency_us: r.max_us, p99999_latency_us: r.p99999_us, size_mix: Vec::new(), sys_cpu_pct: None });
        rep.compliant = rep.deviations.is_empty();
        return Ok(rep);
    }
    rep.tracked = cells.iter().filter(|c| c.tracked).map(|c| Tracked { name: c.spec.name.clone(), read_pct: c.read_pct, bs: c.bs, ..Default::default() }).collect();
    if rep.tracked.is_empty() {
        return Err("No tracking variable can run on this target, so steady state cannot be judged.".into());
    }
    let metric = plan.metric();
    let mut round = 0u32;
    loop {
        round += 1;
        let mut row = Vec::with_capacity(cells.len());
        for c in cells.iter_mut() {
            if c.spec.seq {
                c.spec.seq_start = seq_slot;
            }
            let r = run(Step::Cell { round, spec: &c.spec })?;
            if c.spec.seq {
                seq_slot = r.seq_end;
            }
            if c.tracked {
                if let Some(t) = rep.tracked.iter_mut().find(|t| t.read_pct == c.read_pct && t.bs == c.bs) {
                    t.rounds.push(metric.of(&r));
                }
            }
            row.push(value(c, &r));
        }
        rep.rounds.push(row);
        if judge(&mut rep.tracked) {
            rep.steady_round = Some(round);
            break;
        }
        if round >= MAX_ROUNDS && !plan.continue_past_max {
            break;
        }
    }
    if round as usize >= MEASUREMENT_WINDOW {
        rep.measurement_window = Some((round - MEASUREMENT_WINDOW as u32 + 1, round));
    }
    if plan.test == PtsTest::Latency {
        let s = latency_confidence(plan, target_bytes);
        let r = run(Step::Confidence(&s))?;
        rep.confidence_p99999_us = Some(r.p99999_us);
        rep.confidence = Some(CellValue { name: s.name.clone(), read_pct: 0, bs: 4 * KIB, iops: r.iops, mb_s: r.mbps, avg_latency_us: r.lat_avg_us, max_latency_us: r.max_us, p99999_latency_us: r.p99999_us, size_mix: Vec::new(), sys_cpu_pct: None });
    }
    if rep.steady_round.is_none() {
        rep.deviations.push(format!("steady state not reached by Round {round}; reported per figure 4-1 step 4b(ii)"));
    }
    rep.compliant = rep.deviations.is_empty();
    Ok(rep)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(test: PtsTest) -> PtsPlan {
        PtsPlan { strict: false, report_fields: Default::default(), test, class: PtsClass::Enterprise, qd: None, threads: None, continue_past_max: false, cell_secs: None, active_range_gib: None, lba_format: None, wipc_cap_secs: None, wsat_max_hours: None, access_bs: None, access_read_pct: None }
    }

    #[test]
    fn iops_matrix_is_the_spec_order_with_three_trackers() {
        let (cells, skipped) = round_cells(&plan(PtsTest::Iops), 512, 1 << 40);
        assert!(skipped.is_empty());
        assert_eq!(cells.len(), 56);
        // Outer loop R/W mix, inner loop block size, both in the spec's order.
        assert_eq!((cells[0].read_pct, cells[0].bs), (100, 1024 * KIB));
        assert_eq!((cells[7].read_pct, cells[7].bs), (100, 512));
        assert_eq!((cells[8].read_pct, cells[8].bs), (95, 1024 * KIB));
        assert_eq!((cells[55].read_pct, cells[55].bs), (0, 512));
        let tracked: Vec<(u32, u64)> = cells.iter().filter(|c| c.tracked).map(|c| (c.read_pct, c.bs)).collect();
        assert_eq!(tracked, vec![(100, 1024 * KIB), (65, 64 * KIB), (0, 4 * KIB)]);
        assert!(cells.iter().all(|c| !c.spec.seq && c.spec.qd == 32 && c.spec.threads == 4 && c.spec.secs == Some(60) && c.spec.range_mb.is_none()));
    }

    #[test]
    fn half_k_cells_are_reported_not_dropped_on_4kn() {
        let (cells, skipped) = round_cells(&plan(PtsTest::Iops), 4096, 1 << 40);
        assert_eq!(cells.len(), 49);
        assert_eq!(skipped.len(), 7);
        assert!(skipped[0].contains("0.5KiB") && skipped[0].contains("4096"));
    }

    #[test]
    fn client_uses_qd16_tc2_and_75_percent_range() {
        let p = PtsPlan { class: PtsClass::Client, ..plan(PtsTest::Iops) };
        let (cells, _) = round_cells(&p, 512, 1000 * 1024 * 1024);
        assert!(cells.iter().all(|c| c.spec.qd == 16 && c.spec.threads == 2 && c.spec.range_mb == Some(750)));
        let w = wipc(&p, 1000 * 1024 * 1024, 1000 * 1024 * 1024).unwrap();
        assert_eq!((w.qd, w.threads, w.range_mb), (16, 2, Some(750)));
    }

    #[test]
    fn wipc_is_twice_user_capacity_at_the_right_block_size() {
        let cap = 500u64 << 30;
        let w = wipc(&plan(PtsTest::Iops), cap, cap).unwrap();
        assert!(w.seq && w.read_pct == 0 && w.bs == 128 * KIB && w.min_bytes == Some(2 * cap) && w.pre);
        assert_eq!((w.qd, w.threads), (32, 4));
        let w = wipc(&plan(PtsTest::Throughput1024k), cap, cap).unwrap();
        assert_eq!((w.bs, w.qd, w.threads), (1024 * KIB, 32, 1));
        let w = wipc(&plan(PtsTest::Latency), cap, cap).unwrap();
        assert_eq!((w.bs, w.qd, w.threads), (128 * KIB, 1, 1), "latency WIPC is QD1 TC1 too");
        assert!(wipc(&plan(PtsTest::Wsat), cap, cap).is_none());
    }

    #[test]
    fn throughput_and_latency_matrices() {
        let (c, _) = round_cells(&plan(PtsTest::Throughput128k), 512, 1 << 40);
        assert_eq!(c.iter().map(|c| (c.spec.seq, c.read_pct, c.bs, c.spec.threads, c.spec.qd)).collect::<Vec<_>>(), vec![(true, 100, 128 * KIB, 1, 32), (true, 0, 128 * KIB, 1, 32)]);
        let (c, _) = round_cells(&plan(PtsTest::Latency), 512, 1 << 40);
        assert_eq!(c.iter().map(|c| (c.read_pct, c.bs)).collect::<Vec<_>>(), vec![(100, 8 * KIB), (100, 4 * KIB), (100, 512), (65, 8 * KIB), (65, 4 * KIB), (65, 512), (0, 8 * KIB), (0, 4 * KIB), (0, 512)]);
        assert_eq!(c.iter().filter(|c| c.tracked).map(|c| (c.read_pct, c.bs)).collect::<Vec<_>>(), vec![(0, 4 * KIB)]);
        assert!(c.iter().all(|c| c.spec.qd == 1 && c.spec.threads == 1));
    }

    fn fake(iops: f64) -> TestResult {
        TestResult { iops, mbps: iops / 10.0, lat_avg_us: 1e6 / iops, bytes_w: 1 << 30, ..Default::default() }
    }

    #[test]
    fn rounds_run_until_every_tracker_is_steady() {
        // Decaying for six rounds, then flat: steady at the first round whose last five are inside 20% / 10%.
        let curve = |round: u32| 100_000.0 * (1.0 + 3.0 * (-(round as f64 - 1.0) / 1.0).exp());
        let mut calls = 0;
        let rep = execute(&plan(PtsTest::Iops), 1 << 30, 1 << 30, 512, |step| {
            calls += 1;
            Ok(match step {
                Step::Wipc(_) => TestResult { bytes_w: 2 << 30, ..fake(1.0) },
                Step::Cell { round, .. } => fake(curve(round)),
                _ => unreachable!(),
            })
        })
        .unwrap();
        let x = rep.steady_round.unwrap();
        assert!((5..=12).contains(&x), "steady round {x}");
        assert_eq!(calls, 1 + 56 * x as usize, "WIPC then whole rounds");
        assert_eq!(rep.rounds.len(), x as usize);
        assert_eq!(rep.measurement_window, Some((x - 4, x)));
        assert!(rep.tracked.iter().all(|t| t.rounds.len() == x as usize && t.window.as_ref().unwrap().steady));
        assert!(rep.compliant && rep.deviations.is_empty());
        assert_eq!(rep.wipc_bytes_written, 2 << 30);
    }

    #[test]
    fn cells_below_the_lba_size_are_labelled_not_run_and_still_fail_compliance() {
        let rep = execute(&plan(PtsTest::Latency), 1 << 30, 1 << 30, 4096, |step| {
            Ok(match step {
                Step::Wipc(_) => TestResult { bytes_w: 2 << 30, ..fake(1.0) },
                _ => fake(1.0),
            })
        })
        .unwrap();
        assert_eq!(rep.not_run.len(), 3, "the three 0.5 KiB cells");
        assert!(rep.not_run.iter().all(|c| c.contains("not run: 0.5KiB below the drive's 4096-byte LBA")), "{:?}", rep.not_run);
        assert!(!rep.compliant && rep.deviations.iter().any(|d| d.contains("not run")), "{:?}", rep.deviations);
    }

    #[test]
    fn unsteady_drive_stops_at_round_25_and_says_so() {
        let rep = execute(&plan(PtsTest::Throughput128k), 1 << 30, 1 << 30, 512, |step| {
            Ok(match step {
                Step::Cell { round, .. } => fake(if round % 2 == 0 { 50_000.0 } else { 100_000.0 }),
                _ => fake(1.0),
            })
        })
        .unwrap();
        assert_eq!(rep.rounds.len(), 25);
        assert_eq!(rep.steady_round, None);
        assert_eq!(rep.measurement_window, Some((21, 25)));
        assert!(!rep.compliant && rep.deviations.iter().any(|d| d.contains("Round 25")));
    }

    #[test]
    fn sequential_position_carries_across_steps() {
        let mut seen = Vec::new();
        let mut pos = 0u64;
        execute(&plan(PtsTest::Throughput128k), 1 << 30, 1 << 30, 512, |step| {
            let start = match step {
                Step::Wipc(_) => 0,
                Step::Cell { spec, .. } => {
                    seen.push(spec.seq_start);
                    spec.seq_start.unwrap()
                }
                _ => 0,
            };
            pos = start + 1000;
            Ok(TestResult { seq_end: Some(pos), ..fake(100.0) })
        })
        .unwrap();
        assert_eq!(&seen[..3], &[Some(1000), Some(2000), Some(3000)]);
    }

    #[test]
    fn latency_tracks_average_latency_then_runs_the_20_minute_step() {
        let mut conf = None;
        let rep = execute(&plan(PtsTest::Latency), 1 << 30, 1 << 30, 512, |step| {
            if let Step::Confidence(s) = &step {
                conf = Some(s.secs);
            }
            Ok(TestResult { p99999_us: 900.0, ..fake(10_000.0) })
        })
        .unwrap();
        assert_eq!(rep.steady_round, Some(5));
        assert_eq!(conf, Some(Some(1200)));
        assert_eq!(rep.confidence_p99999_us, Some(900.0));
        assert!((rep.tracked[0].rounds[0] - 100.0).abs() < 1e-9, "tracks microseconds, not IOPS");
    }

    #[test]
    fn wsat_minute_bytes_are_cumulative_and_match_the_minutes() {
        let cap = 10u64 << 30;
        let rep = execute(&plan(PtsTest::Wsat), cap, cap, 512, |step| match step {
            Step::WsatMinute { minute, .. } => Ok(fake(50_000.0 + f64::from(minute) * 1000.0)),
            Step::Confidence(_) => Ok(fake(50_000.0)),
            _ => Err("WSAT has no WIPC".into()),
        })
        .unwrap();
        assert_eq!(rep.wsat_minute_bytes.len(), rep.wsat_minutes.len(), "one cumulative count per logged minute");
        assert!(rep.wsat_minute_bytes.windows(2).all(|w| w[0] <= w[1]), "the count never decreases");
        assert_eq!(rep.wsat_minute_bytes.last().copied(), Some(rep.wsat_bytes_written));
        assert_eq!(rep.wsat_minute_bytes[0], 1 << 30, "fake() moves one GiB a minute");
    }

    #[test]
    fn pts_report_new_fields_round_trip_and_stay_absent_when_empty() {
        let full = PtsReport {
            wsat_minutes: vec![1.0, 2.0, 3.0],
            wsat_minute_bytes: vec![1 << 30, 2 << 30, 3 << 30],
            pts_histograms: vec![PtsHistogram { name: "MaxIOPS 4KiB".into(), bins: vec![PtsHistBin { lo_us: 1.0, hi_us: 2.0, count: 40 }, PtsHistBin { lo_us: 2.0, hi_us: 4.0, count: 335 }] }],
            pts_oio_curve: vec![PtsOioPoint { tc: 4, qd: 8, toio: 32, iops: 150_000.0, art_us: 213.3 }],
            pts_iops_markers: vec![PtsIopsMarker { name: "MinIOPS".into(), toio: 1, iops: 11_000.0 }],
            ..Default::default()
        };
        let v = serde_json::to_value(&full).unwrap();
        for key in ["wsat_minute_bytes", "pts_histograms", "pts_oio_curve", "pts_iops_markers"] {
            assert!(v.get(key).is_some(), "{key} is written when set");
        }
        assert_eq!(v["pts_oio_curve"][0]["toio"], 32);
        assert_eq!(serde_json::from_value::<PtsReport>(v).unwrap(), full);
        // Empty fields leave no keys, and a report saved before the fields existed reads back with them empty.
        let empty = serde_json::to_value(PtsReport::default()).unwrap();
        for key in ["wsat_minute_bytes", "pts_histograms", "pts_oio_curve", "pts_iops_markers"] {
            assert!(empty.get(key).is_none(), "{key} is skipped when empty");
        }
        assert_eq!(serde_json::from_value::<PtsReport>(empty).unwrap(), PtsReport::default());
    }

    #[test]
    fn wsat_stops_at_four_times_capacity() {
        let cap = 10u64 << 30;
        let mut conf = None;
        // IOPS rise every minute, so no five-round window is flat: the stop is the capacity, not steady state.
        let rep = execute(&plan(PtsTest::Wsat), cap, cap, 512, |step| match step {
            Step::WsatMinute { minute, .. } => Ok(fake(50_000.0 + f64::from(minute) * 1000.0)),
            Step::Confidence(s) => {
                conf = Some((s.secs, s.qd, s.threads, s.read_pct, s.bs));
                Ok(TestResult { p99999_us: 700.0, ..fake(50_000.0) })
            }
            _ => Err("WSAT has no WIPC".into()),
        })
        .unwrap();
        assert_eq!(conf, Some((Some(1200), 32, 4, 0, 4 * KIB)), "WSAT 2.4: 20 minutes at the WSAT workload");
        assert_eq!(rep.confidence_p99999_us, Some(700.0));
        assert_eq!(rep.wsat_minutes.len(), 40, "1 GiB a minute, 40 GiB = 4x capacity");
        assert_eq!(rep.wsat_stop.as_deref(), Some("4x user capacity written"));
    }

    #[test]
    fn wsat_stops_at_six_hours() {
        // Rising IOPS: never steady, so the six hours (360 one-minute cells) are the stop.
        let rep = execute(&plan(PtsTest::Wsat), 1 << 50, 1 << 50, 512, |step| match step {
            Step::WsatMinute { minute, .. } => Ok(fake(1.0 + f64::from(minute))),
            _ => Ok(fake(1.0)),
        })
        .unwrap();
        assert_eq!(rep.wsat_minutes.len(), 360);
        assert_eq!(rep.wsat_stop.as_deref(), Some("6 hours"));
        assert_eq!(rep.steady_round, None);
    }

    #[test]
    fn wsat_steady_state_uses_one_minute_rounds_thirty_minutes_apart() {
        // Flat IOPS: round 5 closes the five-round window. Each round is followed by 30 one-minute stimulus cells, so round 5
        // is minute 1 + 4 x 31 = 125 (10.3.2), and the run stops there.
        let rep = execute(&plan(PtsTest::Wsat), 1 << 50, 1 << 50, 512, |step| match step {
            Step::WsatMinute { .. } => Ok(fake(50_000.0)),
            _ => Ok(fake(1.0)),
        })
        .unwrap();
        assert_eq!(rep.wsat_minutes.len(), 125);
        assert_eq!(rep.steady_round, Some(5));
        assert_eq!(rep.measurement_window, Some((1, 5)));
        assert_eq!(rep.rounds.len(), 5, "only the five 1-minute tests are rounds; the stimulus minutes are not");
        assert!(rep.wsat_stop.as_deref().is_some_and(|s| s.starts_with("steady state")), "{:?}", rep.wsat_stop);
    }

    #[test]
    fn wsat_scaled_timing_keeps_the_round_gap() {
        // One-second cells and a 3-second gap: round n is cell 4n-3, so five rounds take 17 cells (5 rounds + 4 x 3 stimulus).
        // IOPS rise with the minute, so no window is flat and the run stops at the time cap, after the fifth round.
        let p = PtsPlan { cell_secs: Some(1), ..plan(PtsTest::Wsat) };
        let (cells, _) = round_cells(&p, 512, 1 << 50);
        let c = cells[0].clone();
        let mut rep = PtsReport::default();
        let mut minutes = Vec::new();
        let timing = WsatTiming { gap_secs: 3, max_secs: 17, cap_multiple: 4 };
        run_wsat(&p, &timing, 1 << 50, &c, &mut rep, &mut |step| match step {
            Step::WsatMinute { minute, .. } => {
                minutes.push(minute);
                Ok(fake(1000.0 * f64::from(minute)))
            }
            _ => Err("no other step".into()),
        })
        .unwrap();
        assert_eq!(rep.rounds.len(), 5, "five measured rounds");
        assert_eq!(minutes.len(), 17, "5 rounds + 4 gaps of 3 stimulus cells");
        assert_eq!(rep.steady_round, None, "rising IOPS are not steady");
        assert_eq!(rep.wsat_minutes.len(), 17, "every cell, measured or stimulus, is logged");
    }

    #[test]
    fn plan_json_matches_the_frontend_names() {
        for (name, t) in [("iops", PtsTest::Iops), ("throughput_128k", PtsTest::Throughput128k), ("throughput_1024k", PtsTest::Throughput1024k), ("latency", PtsTest::Latency), ("wsat", PtsTest::Wsat)] {
            let p: PtsPlan = serde_json::from_str(&format!(r#"{{"test":"{name}","class":"client"}}"#)).unwrap();
            assert_eq!((p.test, p.class), (t, PtsClass::Client));
        }
    }

    #[test]
    fn a_small_active_range_preconditions_twice_that_range() {
        let cap = 2000u64 << 30;
        let p = PtsPlan { active_range_gib: Some(32), ..plan(PtsTest::Latency) };
        assert_eq!(active_range_mb(&p, cap), Some(32 * 1024));
        let w = wipc(&p, cap, cap).unwrap();
        assert_eq!(w.min_bytes, Some(64 << 30), "WIPC is 2x the range, so every LBA read holds written data");
        let (cells, _) = round_cells(&p, 4096, cap);
        assert!(cells.iter().all(|c| c.spec.range_mb == Some(32 * 1024)), "every cell stays in the range");
        let pc = PtsPlan { active_range_gib: Some(32), class: PtsClass::Client, ..plan(PtsTest::Latency) };
        assert_eq!(active_range_mb(&pc, cap), Some(32 * 1024), "the smaller of 75% and the cap");
        assert_eq!(wipc(&plan(PtsTest::Latency), cap, cap).unwrap().min_bytes, Some(2 * cap));
    }

    #[test]
    fn a_short_wipc_is_a_listed_deviation() {
        let rep = execute(&plan(PtsTest::Throughput128k), 10 << 30, 10 << 30, 512, |step| match step {
            Step::Wipc(w) => {
                assert_eq!(w.cap, None, "no time cap on WIPC (Figure 4-1)");
                Ok(TestResult { bytes_w: 5 << 30, ..fake(1.0) })
            }
            _ => Ok(fake(100.0)),
        })
        .unwrap();
        assert!(rep.deviations.iter().any(|d| d.starts_with("WIPC wrote")));
    }

    #[test]
    fn wipc_has_no_time_cap_unless_the_user_sets_one() {
        let cap = 500u64 << 30;
        let w = wipc(&plan(PtsTest::Iops), cap, cap).unwrap();
        assert_eq!(w.cap, None, "the standard sets no WIPC time limit");
        let p = PtsPlan { wipc_cap_secs: Some(600), ..plan(PtsTest::Iops) };
        assert_eq!(wipc(&p, cap, cap).unwrap().cap, Some(600));
        let zero = PtsPlan { wipc_cap_secs: Some(0), ..plan(PtsTest::Iops) };
        assert_eq!(wipc(&zero, cap, cap).unwrap().cap, None, "a cap of 0 is no cap, as the engine reads 0");
        // A user cap that stops the WIPC short is a listed departure, and the validator names the cap.
        let v = check_plan(&p, cap, 512);
        assert!(v.iter().any(|d| d.starts_with("Figure 4-1 note") && d.contains("600 s")), "{v:?}");
        assert!(check_plan(&plan(PtsTest::Iops), cap, 512).iter().all(|d| !d.contains("time cap")));
    }

    #[test]
    fn wipc_estimate_is_two_capacities_over_the_rate() {
        let cap = 500u64 << 30;
        let gib = (1u64 << 30) as f64;
        // 2 x 500 GiB at 1 GiB/s = 1000 s.
        assert!((wipc_estimate_secs(&plan(PtsTest::Iops), cap, cap, gib).unwrap() - 1000.0).abs() < 1e-6);
        assert_eq!(wipc_estimate_secs(&plan(PtsTest::Iops), cap, cap, 0.0), None, "no rate, no estimate");
        assert_eq!(wipc_estimate_secs(&plan(PtsTest::Wsat), cap, cap, gib), None, "WSAT has no WIPC");
        let small = PtsPlan { active_range_gib: Some(32), ..plan(PtsTest::Iops) };
        assert!((wipc_estimate_secs(&small, cap, cap, gib).unwrap() - 64.0).abs() < 1e-6, "2 x the 32 GiB range");
    }

    #[test]
    fn expected_steps_counts_the_worst_case() {
        assert_eq!(expected_steps(&plan(PtsTest::Iops), 512, 1 << 40), 1 + 56 * 25);
        assert_eq!(expected_steps(&plan(PtsTest::Latency), 512, 1 << 40), 1 + 9 * 25 + 1);
        assert_eq!(expected_steps(&plan(PtsTest::Wsat), 512, 1 << 40), 361);
    }

    const CAP: u64 = 500 << 30;

    fn cells_of(p: &PtsPlan, sector: u64, target: u64) -> Vec<Cell> {
        round_cells(p, sector, target).0
    }

    #[test]
    fn every_standard_plan_passes_the_dry_run() {
        for test in [PtsTest::Iops, PtsTest::Throughput128k, PtsTest::Throughput1024k, PtsTest::Latency, PtsTest::Wsat] {
            for class in [PtsClass::Enterprise, PtsClass::Client] {
                let p = PtsPlan { class, ..plan(test) };
                assert_eq!(check_plan(&p, 1 << 40, 512), Vec::<String>::new(), "{test:?} {class:?}");
            }
        }
    }

    #[test]
    fn dry_run_names_cells_the_drive_cannot_address() {
        let v = check_plan(&plan(PtsTest::Iops), CAP, 4096);
        assert!(v.iter().any(|d| d.starts_with("7.2: PTS IOPS RND 0.5KiB") && d.contains("not run: 0.5KiB below the drive's 4096-byte LBA")), "{v:?}");
        assert!(v.iter().any(|d| d.contains("a round is 56 cell(s) of 1 minute (56 min); this round has 49 cell(s)")), "{v:?}");
    }

    #[test]
    fn wipc_must_be_twice_user_capacity_and_says_how_far_off() {
        let p = plan(PtsTest::Iops);
        let cells = cells_of(&p, 512, CAP);
        let mut w = wipc(&p, CAP, CAP).unwrap();
        assert!(validate_pts_plan(&p, &cells, Some(&w), CAP, CAP).is_empty());
        w.min_bytes = Some(CAP / 2);
        let v = validate_pts_plan(&p, &cells, Some(&w), CAP, CAP);
        assert!(v.contains(&"7.2 2.2: WIPC must be 2x user capacity; this plan writes 0.50x".to_string()), "{v:?}");
    }

    #[test]
    fn wipc_is_required_except_for_write_saturation() {
        let p = plan(PtsTest::Latency);
        let v = validate_pts_plan(&p, &cells_of(&p, 512, CAP), None, CAP, CAP);
        assert!(v.iter().any(|d| d.starts_with("9.2 2.2: WIPC is missing")), "{v:?}");
        let p = plan(PtsTest::Wsat);
        let w = wipc(&plan(PtsTest::Iops), CAP, CAP).unwrap();
        let v = validate_pts_plan(&p, &cells_of(&p, 512, CAP), Some(&w), CAP, CAP);
        assert!(v.contains(&"10.2: Write Saturation has no WIPC; it starts from the purged drive".to_string()), "{v:?}");
        assert!(validate_pts_plan(&p, &cells_of(&p, 512, CAP), None, CAP, CAP).is_empty());
    }

    #[test]
    fn throughput_1024k_wipc_is_sequential_1024k() {
        let p = plan(PtsTest::Throughput1024k);
        let cells = cells_of(&p, 512, CAP);
        let mut w = wipc(&p, CAP, CAP).unwrap();
        w.bs = 128 * KIB;
        let v = validate_pts_plan(&p, &cells, Some(&w), CAP, CAP);
        assert!(v.iter().any(|d| d.starts_with("8.2 2.2: WIPC is SEQ 1024KiB writes")), "{v:?}");
    }

    #[test]
    fn wipc_must_cover_the_whole_active_range() {
        let p = plan(PtsTest::Iops);
        let cells = cells_of(&p, 512, CAP);
        let mut w = wipc(&p, CAP, CAP).unwrap();
        w.range_mb = Some(5);
        let v = validate_pts_plan(&p, &cells, Some(&w), CAP, CAP);
        assert!(v.contains(&"3.4: WIPC must cover the whole ActiveRange; this plan's WIPC covers 5 MiB".to_string()), "{v:?}");
    }

    #[test]
    fn wipc_and_test_share_qd_tc() {
        let p = plan(PtsTest::Iops);
        let cells = cells_of(&p, 512, CAP);
        let mut w = wipc(&p, CAP, CAP).unwrap();
        w.qd = 8;
        let v = validate_pts_plan(&p, &cells, Some(&w), CAP, CAP);
        assert!(v.iter().any(|d| d.starts_with("3.6: WIPC and the test use the same QD/TC; WIPC runs QD8 TC4, the test QD32 TC4")), "{v:?}");
    }

    #[test]
    fn iops_rw_mix_and_block_size_are_checked_cell_by_cell() {
        let p = plan(PtsTest::Iops);
        let w = wipc(&p, CAP, CAP).unwrap();
        let mut cells = cells_of(&p, 512, CAP);
        cells[1].read_pct = 0;
        cells[1].spec.read_pct = 0;
        let v = validate_pts_plan(&p, &cells, Some(&w), CAP, CAP);
        assert!(v.contains(&"7.2: cell 2 must be 100/0 128KiB RND; this plan runs 0/100 128KiB RND".to_string()), "{v:?}");
        let mut cells = cells_of(&p, 512, CAP);
        cells[2].bs = 16 * KIB;
        cells[2].spec.bs = 16 * KIB;
        let v = validate_pts_plan(&p, &cells, Some(&w), CAP, CAP);
        assert!(v.contains(&"7.2: cell 3 must be 100/0 64KiB RND; this plan runs 100/0 16KiB RND".to_string()), "{v:?}");
    }

    #[test]
    fn tracking_variables_are_the_standards_three() {
        let p = plan(PtsTest::Iops);
        let w = wipc(&p, CAP, CAP).unwrap();
        let mut cells = cells_of(&p, 512, CAP);
        cells[0].tracked = false;
        let v = validate_pts_plan(&p, &cells, Some(&w), CAP, CAP);
        assert!(v.contains(&"7.2: cell 1 (100/0 1024KiB RND) must be a tracking variable for steady state".to_string()), "{v:?}");
    }

    #[test]
    fn round_length_is_checked() {
        let p = plan(PtsTest::Iops);
        let w = wipc(&p, CAP, CAP).unwrap();
        let cells = cells_of(&p, 512, CAP);
        let v = validate_pts_plan(&p, &cells[..55], Some(&w), CAP, CAP);
        assert!(v.contains(&"7.2: a round is 56 cell(s) of 1 minute (56 min); this round has 55 cell(s)".to_string()), "{v:?}");
        let p = plan(PtsTest::Throughput128k);
        let v = validate_pts_plan(&p, &cells_of(&p, 512, CAP), Some(&wipc(&p, CAP, CAP).unwrap()), CAP, CAP);
        assert!(v.is_empty(), "two cells, two minutes: {v:?}");
    }

    #[test]
    fn cell_time_is_one_minute() {
        let p = PtsPlan { cell_secs: Some(30), ..plan(PtsTest::Latency) };
        let v = check_plan(&p, CAP, 512);
        assert!(v.iter().any(|d| d.starts_with("9.2: ") && d.contains("1 minute (60 s); cell 1 runs 30 s")), "{v:?}");
        assert!(v.iter().any(|d| d.starts_with("9.2 3.3.1: the RND 4 KiB 0/100 step runs 20 minutes; this plan runs 30 s")), "{v:?}");
    }

    #[test]
    fn throughput_tc_is_one_and_latency_is_qd1_tc1() {
        let p = plan(PtsTest::Throughput128k);
        let mut cells = cells_of(&p, 512, CAP);
        cells[0].spec.threads = 4;
        let v = validate_pts_plan(&p, &cells, Some(&wipc(&p, CAP, CAP).unwrap()), CAP, CAP);
        assert!(v.contains(&"8.1: Throughput TC is required 1; cell 1 runs TC 4".to_string()), "{v:?}");
        let p = plan(PtsTest::Latency);
        let mut cells = cells_of(&p, 512, CAP);
        cells[0].spec.qd = 4;
        let v = validate_pts_plan(&p, &cells, Some(&wipc(&p, CAP, CAP).unwrap()), CAP, CAP);
        assert!(v.contains(&"9.1: Latency runs QD1 TC1; cell 1 runs QD4 TC1".to_string()), "{v:?}");
    }

    #[test]
    fn active_range_is_seventy_five_percent_for_client() {
        let p = PtsPlan { class: PtsClass::Client, ..plan(PtsTest::Iops) };
        let mut cells = cells_of(&p, 512, 1000 << 20);
        assert!(check_plan(&p, 1000 << 20, 512).is_empty());
        cells[0].spec.range_mb = None;
        let v = validate_pts_plan(&p, &cells, Some(&wipc(&p, 1000 << 20, 1000 << 20).unwrap()), 1000 << 20, 1000 << 20);
        let want = format!("3.4: ActiveRange must be 75% of user capacity for PTS-C; 1 of {} cell(s) cover a different range; cell 1 covers the whole drive (100%)", cells.len());
        assert!(v.contains(&want), "{v:?}");
    }

    #[test]
    fn steady_state_rule_is_five_rounds_twenty_and_ten_percent() {
        assert!(validate_steady_rule(5, STEADY_RANGE_PCT, STEADY_SLOPE_PCT).is_empty());
        let v = validate_steady_rule(4, 25.0, 15.0);
        assert_eq!(v.len(), 3, "{v:?}");
        assert!(v[0].starts_with("2.1.13: the measurement window is five rounds") && v[1].starts_with("2.1.24: range") && v[2].starts_with("2.1.24: best-fit line"));
    }

    #[test]
    fn short_cells_are_a_listed_deviation() {
        let p = PtsPlan { cell_secs: Some(2), ..plan(PtsTest::Latency) };
        let rep = execute(&p, 1 << 30, 1 << 30, 512, |_| Ok(fake(10_000.0))).unwrap();
        assert!(!rep.compliant && rep.deviations.iter().any(|d| d.contains("1 minute")));
    }

    #[test]
    fn each_departure_is_listed_once_not_once_per_cell_and_twice() {
        // the cell length was named by the report and again by the validator for every cell. A small range
        // and a short cell each appear once, and no line repeats.
        let p = PtsPlan { active_range_gib: Some(4), cell_secs: Some(2), ..plan(PtsTest::Iops) };
        let rep = execute(&p, 1 << 40, 1 << 40, 512, |_| Ok(fake(10_000.0))).unwrap();
        let count = |needle: &str| rep.deviations.iter().filter(|d| d.contains(needle)).count();
        assert_eq!(count("ActiveRange limited to the first 4.29 GB"), 1, "{:?}", rep.deviations);
        assert_eq!(count("set time other than the standard's 1 minute"), 1, "{:?}", rep.deviations);
        let mut sorted = rep.deviations.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), rep.deviations.len(), "no departure is listed twice: {:?}", rep.deviations);
    }

    /// Test fixture only, not the standard's Table 13-1: twelve sizes totalling 100%.
    fn named(v: &[String], prefix: &str) -> bool {
        v.iter().any(|d| d.starts_with(prefix))
    }

    #[test]
    fn a_wsat_time_bound_the_user_sets_is_a_departure_named_with_its_value_and_the_standard_is_not() {
        // The standard's 6 hours is the default of the setting; any other value replaces it and is reported.
        let cap = 500u64 << 30;
        let standard = check_plan(&plan(PtsTest::Wsat), cap, 512);
        assert!(!standard.iter().any(|m| m.contains("WSAT") && m.contains("hours")), "the standard 6 hours is not a departure: {standard:?}");
        let set = check_plan(&PtsPlan { wsat_max_hours: Some(2), ..plan(PtsTest::Wsat) }, cap, 512);
        assert!(set.iter().any(|m| m.contains("WSAT") && m.contains("2 hours") && m.contains("6 hours")), "{set:?}");
    }

    #[test]
    fn every_clause_runs_through_execute_and_dirth_is_not_refused_as_planned_only() {
        // DIRTH (14.3) runs through `execute` like CBW does.
        let p = plan(PtsTest::Dirth);
        let rep = execute(&p, CAP, CAP, 512, |s: Step| -> Result<TestResult, String> {
            Ok(match s {
                Step::Wipc(spec) => TestResult { bytes_w: 2 * CAP, ..cbw_result(spec) },
                Step::Timed { spec, .. } | Step::Cell { spec, .. } => cbw_result(spec),
                _ => TestResult::default(),
            })
        })
        .expect("execute(Dirth) runs");
        assert_eq!(rep.test, "DIRTH / TC-QD sweep");
        assert_eq!(rep.pts_oio_curve.len(), 49);
        assert_eq!(rep.pts_iops_markers.len(), 3);
        assert!(expected_steps(&p, 512, CAP) > 0, "the progress count is set");
        assert_eq!(plan(PtsTest::HostIdleRecovery).title(), "Host Idle Recovery");
        assert_eq!(plan(PtsTest::CrossStimulusRecovery).title(), "Cross Stimulus Recovery");
        assert_eq!(plan(PtsTest::CompositeBlockSize).title(), "Composite Block Size Workload");
        assert_eq!(plan(PtsTest::Dirth).title(), "DIRTH / TC-QD sweep");
    }

    #[test]
    fn hir_wait_states_sum_to_the_standards_totals() {
        let p = plan(PtsTest::HostIdleRecovery);
        let rows = hir_rows(&p, CAP);
        assert_eq!(rows.len(), 5);
        let secs: Vec<u64> = rows.iter().map(|r| r.spec.secs.unwrap()).collect();
        // 360 x (5 s + idle) + 1800 s per wait state: WS1 5400, WS2 7200, WS3 9000, WS5 12600, WS10 21600.
        assert_eq!(secs, vec![5400, 7200, 9000, 12600, 21600]);
        assert_eq!(secs.iter().sum::<u64>(), 55800);
        let writes: u64 = rows.iter().map(|r| 360 * r.phase.write_secs + r.phase.baseline_secs).sum();
        let idle: u64 = rows.iter().map(|r| 360 * r.phase.idle_secs).sum();
        assert_eq!((writes, idle), (18000, 37800));
        assert!(rows.iter().all(|r| !r.spec.seq && r.read_pct == 0 && r.bs == 4 * KIB && (r.spec.qd, r.spec.threads) == (32, 4)));
        let pre = hir_precondition(&p, CAP);
        assert!(!pre.seq && pre.read_pct == 0 && pre.bs == 4 * KIB);
        assert_eq!(validate_pts_plan(&p, &rows, Some(&pre), CAP, CAP), Vec::<String>::new());
    }

    #[test]
    fn hir_validator_names_each_broken_clause() {
        let p = plan(PtsTest::HostIdleRecovery);
        let rows = hir_rows(&p, CAP);
        let pre = hir_precondition(&p, CAP);
        let mut idle = rows.clone();
        idle[1].phase.idle_secs = 9;
        assert!(named(&validate_pts_plan(&p, &idle, Some(&pre), CAP, CAP), "11.2 4 to 8: WS2 idles 10 s"));
        assert!(named(&validate_pts_plan(&p, &rows, None, CAP, CAP), "11.2 3: pre-conditioning is missing"));
        let mut seq = pre.clone();
        seq.seq = true;
        assert!(named(&validate_pts_plan(&p, &rows, Some(&seq), CAP, CAP), "11.2 3: pre-conditioning is RND 4 KiB 100% write"));
        assert!(named(&validate_pts_plan(&p, &rows[..4], Some(&pre), CAP, CAP), "11.2 4 to 8: five wait states"));
        let mut qd = rows.clone();
        qd[0].spec.qd = 16;
        assert!(named(&validate_pts_plan(&p, &qd, Some(&pre), CAP, CAP), "11.2 2.2 to 2.3: cell 1 must run QD32 TC4"));
    }

    #[test]
    fn xsr_segments_and_the_22_hour_minimum() {
        let p = plan(PtsTest::CrossStimulusRecovery);
        let rows = xsr_rows(&p, CAP);
        let secs: Vec<u64> = rows.iter().map(|r| r.spec.secs.unwrap()).collect();
        assert_eq!(secs, vec![28800, 21600, 28800]);
        assert_eq!(secs.iter().sum::<u64>(), 79200);
        assert_eq!(validate_pts_plan(&p, &rows, None, CAP, CAP), Vec::<String>::new());
        let some_wipc = hir_precondition(&plan(PtsTest::HostIdleRecovery), CAP);
        assert!(named(&validate_pts_plan(&p, &rows, Some(&some_wipc), CAP, CAP), "12.2 step 1: Cross Stimulus Recovery purges and starts with no WIPC"));
        let mut short = rows.clone();
        short[1].spec.secs = Some(5 * 3600);
        assert!(named(&validate_pts_plan(&p, &short, None, CAP, CAP), "12.2 2 to 4: segment 2 runs 18000 s; its minimum is 21600 s"));
        let mut nolog = rows.clone();
        nolog[0].phase.log_secs = 0;
        assert!(named(&validate_pts_plan(&p, &nolog, None, CAP, CAP), "12.2 2 to 4: the segments log every minute; segment 1 logs every 0 s"));
        let mut rnd = rows.clone();
        rnd[1].spec.seq = true;
        assert!(named(&validate_pts_plan(&p, &rnd, None, CAP, CAP), "12.2 2 to 4: segment 2 must be Group 2 RND 8KiB 100% write"));
    }

    #[test]
    fn cbw_sweep_order_mix_and_skew_are_checked() {
        let p = plan(PtsTest::CompositeBlockSize);
        let mix = CBW_MIX.to_vec();
        let rows = cbw_rows(&p, CAP, &mix, 512);
        assert_eq!(rows.len(), 49);
        assert_eq!((rows[0].spec.threads, rows[0].spec.qd), (32, 32));
        assert_eq!((rows[1].spec.threads, rows[1].spec.qd), (32, 16));
        assert_eq!((rows[2].spec.threads, rows[2].spec.qd), (16, 32), "equal TOIO: the higher TC first");
        assert_eq!((rows[48].spec.threads, rows[48].spec.qd), (1, 1));
        assert_eq!(rows.iter().filter(|r| r.tracked).count(), 1);
        let w = wipc(&p, CAP, CAP).unwrap();
        assert_eq!(w.min_bytes, Some(2 * CAP));
        assert_eq!(validate_pts_plan(&p, &rows, Some(&w), CAP, CAP), Vec::<String>::new());
        let mut short_mix = cbw_rows(&p, CAP, &mix[..11], 512);
        assert!(named(&validate_pts_plan(&p, &short_mix, Some(&w), CAP, CAP), "13.2 2.1.3: the composite block-size mix is 12 sizes"));
        short_mix[0].phase.skew.clear();
        assert!(named(&validate_pts_plan(&p, &short_mix, Some(&w), CAP, CAP), "13.2 Table 13-2"));
        let mut order = rows.clone();
        order[1].spec.qd = 8;
        assert!(named(&validate_pts_plan(&p, &order, Some(&w), CAP, CAP), "13.2 sweep: cell 2 must be TC32 QD16; this plan runs TC32 QD8"));
        let mut track = rows.clone();
        track[0].tracked = false;
        assert!(named(&validate_pts_plan(&p, &track, Some(&w), CAP, CAP), "13.2 4.3.3: the tracking cell is TC32 QD32"));
        let mut rw = rows.clone();
        rw[3].read_pct = 50;
        assert!(named(&validate_pts_plan(&p, &rw, Some(&w), CAP, CAP), "13.2 sweep: the read mix is 40% read; cell 4 runs 50% read"));
        assert!(named(&validate_pts_plan(&p, &rows, None, CAP, CAP), "13.1: WIPC is missing"));
    }

    #[test]
    fn sweep_runs_by_decreasing_toio_with_the_higher_tc_first() {
        let order = sweep_order();
        assert_eq!(order.len(), 49);
        assert_eq!(order[0], (32, 32));
        assert_eq!(order[1..3], [(32, 16), (16, 32)]);
        assert_eq!(order[48], (1, 1));
        assert!(order.windows(2).all(|w| w[0].0 * w[0].1 >= w[1].0 * w[1].1), "TOIO never rises");
        let mut seen = order.clone();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), 49, "every TC/QD pair once");
    }

    #[test]
    fn dirth_sweep_is_one_block_size_and_counts_49_cells() {
        let p = plan(PtsTest::Dirth);
        let rows = dirth_rows(&p, CAP, 4 * KIB, 0);
        assert_eq!(rows.len(), 49);
        let w = wipc(&p, CAP, CAP).unwrap();
        assert_eq!(validate_pts_plan(&p, &rows, Some(&w), CAP, CAP), Vec::<String>::new());
        let mut bs = rows.clone();
        bs[5].bs = 8 * KIB;
        assert!(named(&validate_pts_plan(&p, &bs, Some(&w), CAP, CAP), "14.2 step 2.2: one block size and read mix for the whole sweep; cell 6 differs from cell 1"));
        assert!(named(&validate_pts_plan(&p, &rows[..48], Some(&w), CAP, CAP), "14.3 3.1 to 3.3: a sweep is 49 cells"));
        assert!(named(&validate_pts_plan(&p, &rows, None, CAP, CAP), "14.2 step 2.1: WIPC is missing"));
    }

    /// Steps the timed executors asked for, in order: (kind, length in seconds, label). `run` is a timed write run,
    /// `idle` a wait with no host I/O.
    type Log = Vec<(&'static str, u64, String)>;

    /// Fake step runner: logs every step and answers each run with `iops(call number)`, its maximum response time twice its
    /// average. No time passes; the test clock is the sum of the logged lengths.
    fn recording<'a>(log: &'a mut Log, iops: impl Fn(usize) -> f64 + 'a) -> impl FnMut(Step) -> Result<TestResult, String> + 'a {
        let mut n = 0usize;
        move |step: Step| {
            n += 1;
            match step {
                Step::Timed { label, spec } => {
                    log.push(("run", spec.secs.unwrap_or(0), label));
                    let mut r = fake(iops(n));
                    r.max_us = 2.0 * r.lat_avg_us;
                    Ok(r)
                }
                Step::Idle { label, secs } => {
                    log.push(("idle", secs, label));
                    Ok(TestResult::default())
                }
                _ => Err("a timed test asked for a matrix step".into()),
            }
        }
    }

    /// Scaled HIR schedule for the fake clock: two wait states, 4 cycles, 1 s bursts, 5 s of baseline (5 bursts).
    fn scaled_hir() -> HirTiming {
        HirTiming { states: &[("WS1", 2), ("WS2", 3)], cycles: 4, write_secs: 1, baseline_secs: 5 }
    }

    /// Scaled XSR schedule: minimums of 150 s, 120 s and 180 s, logged every 60 s, so the segments are 3, 2 and 3 minutes.
    const SCALED_XSR: [(&str, bool, u64, u64); 3] = [("A", true, 1024 * KIB, 150), ("B", false, 8 * KIB, 120), ("C", true, 1024 * KIB, 180)];

    fn scaled_xsr() -> XsrTiming {
        XsrTiming { segments: &SCALED_XSR, log_secs: 60 }
    }

    fn series<'a>(rep: &'a PtsReport, name: &str) -> &'a Series {
        rep.series.iter().find(|s| s.name == name).unwrap_or_else(|| panic!("no series {name}"))
    }

    fn elapsed(s: &Series) -> Vec<u64> {
        s.samples.iter().map(|x| x.elapsed_s).collect()
    }

    #[test]
    fn hir_idle_waits_are_no_io_steps_of_exactly_their_length() {
        let p = plan(PtsTest::HostIdleRecovery);
        let mut rep = PtsReport::default();
        let mut log = Log::new();
        run_hir(&p, &scaled_hir(), CAP, &mut rep, &mut recording(&mut log, |_| 100.0)).unwrap();
        let idles: Vec<u64> = log.iter().filter(|s| s.0 == "idle").map(|s| s.1).collect();
        assert_eq!(idles, vec![2, 2, 2, 2, 3, 3, 3, 3], "one idle per cycle, each the wait state's own length");
        assert!(log.windows(2).all(|w| !(w[0].0 == "idle" && w[1].0 == "idle")), "an idle is never two in a row");
        assert!(log.iter().filter(|s| s.0 == "idle").all(|s| s.2.contains("no host I/O")));
        // Bursts are 1 s here (the scaled write_secs); the real schedule's are 5 s and checked in execute_runs_the_real_hir.
        assert!(log.iter().filter(|s| s.2.contains("write burst")).all(|s| s.1 == 1));
    }

    #[test]
    fn hir_cycles_baseline_and_series_shape() {
        let p = plan(PtsTest::HostIdleRecovery);
        let mut rep = PtsReport::default();
        let mut log = Log::new();
        run_hir(&p, &scaled_hir(), CAP, &mut rep, &mut recording(&mut log, |_| 100.0)).unwrap();
        // Steady from Round 5: 1, 31, 61, 91, 121 are the tracking minutes.
        assert_eq!(series(&rep, "HIR pre-conditioning").samples.len(), 121);
        assert_eq!(rep.steady_round, Some(5));
        assert_eq!(rep.measurement_window, Some((1, 5)));
        assert_eq!(rep.tracked.len(), 1);
        assert_eq!(rep.tracked[0].rounds.len(), 5);
        // Per state: cycles bursts logged, then the baseline bursts (baseline_secs / write_secs = 5), all logged.
        assert_eq!(series(&rep, "WS1 write bursts").samples.len(), 4);
        assert_eq!(series(&rep, "WS1 return to baseline").samples.len(), 5);
        assert_eq!(series(&rep, "WS2 write bursts").samples.len(), 4);
        assert_eq!(series(&rep, "WS2 return to baseline").samples.len(), 5);
        assert_eq!(rep.series.len(), 5);
        let runs = log.iter().filter(|s| s.0 == "run").count();
        assert_eq!(runs, 121 + 2 * (4 + 5), "pre-conditioning minutes, then cycles and baseline bursts of both states");
        assert!(rep.deviations.is_empty(), "{:?}", rep.deviations);
    }

    #[test]
    fn hir_clock_adds_every_step_length() {
        let p = plan(PtsTest::HostIdleRecovery);
        let mut rep = PtsReport::default();
        let mut log = Log::new();
        run_hir(&p, &scaled_hir(), CAP, &mut rep, &mut recording(&mut log, |_| 100.0)).unwrap();
        // 121 one-minute pre-conditioning cells, then WS1 4 x (1 s burst + 2 s idle) + 5 s baseline, WS2 4 x (1 + 3) + 5.
        assert_eq!(elapsed(series(&rep, "HIR pre-conditioning")).last(), Some(&7260));
        // A burst is stamped at its end, before the idle that follows it: cycle 4 ends after three full cycles and its burst.
        assert_eq!(elapsed(series(&rep, "WS1 write bursts")).last(), Some(&(7260 + 3 * 3 + 1)));
        assert_eq!(elapsed(series(&rep, "WS1 return to baseline")).last(), Some(&(7260 + 17)));
        assert_eq!(elapsed(series(&rep, "WS2 return to baseline")).last(), Some(&(7260 + 17 + 21)));
        let clock: u64 = log.iter().map(|s| s.1).sum();
        assert_eq!(clock, 7260 + 17 + 21);
    }

    #[test]
    fn hir_precondition_stops_at_round_25_when_unsteady_and_runs_no_wait_state() {
        let p = plan(PtsTest::HostIdleRecovery);
        let mut rep = PtsReport::default();
        let mut log = Log::new();
        // IOPS grow 50% per call: never steady.
        run_hir(&p, &scaled_hir(), CAP, &mut rep, &mut recording(&mut log, |n| 1000.0 * 1.5f64.powi(n as i32))).unwrap();
        // Round 25 is minute 1 + 24 x 30 = 721.
        assert_eq!(log.len(), 721);
        assert!(log.iter().all(|s| s.0 == "run"), "no idle and no wait state after an unsteady pre-conditioning");
        assert_eq!(rep.steady_round, None);
        assert_eq!(rep.tracked[0].rounds.len(), 25);
        assert!(rep.deviations.iter().any(|d| d.starts_with("HIR pre-conditioning: steady state not reached by Round 25")), "{:?}", rep.deviations);
        assert_eq!(rep.series.len(), 1);
    }

    #[test]
    fn xsr_segments_end_at_the_first_whole_minute_at_or_after_their_minimum() {
        let p = plan(PtsTest::CrossStimulusRecovery);
        let mut rep = PtsReport::default();
        let mut log = Log::new();
        // Minute 8 (the third minute of segment C) is the only fast one: the bandwidth peak.
        run_xsr(&p, &scaled_xsr(), CAP, &mut rep, &mut recording(&mut log, |n| if n == 8 { 100.0 } else { 10.0 })).unwrap();
        let per = |tag: &str| log.iter().filter(|s| s.2.starts_with(&format!("XSR {tag},"))).count();
        assert_eq!((per("A"), per("B"), per("C")), (3, 2, 3), "150 s rounds up to 3 minutes; 120 s is 2; 180 s is 3");
        assert_eq!(xsr_steps(&scaled_xsr()), 8);
        assert!(log.iter().all(|s| s.0 == "run" && s.1 == 60), "every cell is one logged minute");
        assert_eq!(elapsed(series(&rep, "A")), vec![60, 120, 180]);
        assert_eq!(elapsed(series(&rep, "B")), vec![240, 300]);
        assert_eq!(elapsed(series(&rep, "C")), vec![360, 420, 480]);
    }

    #[test]
    fn xsr_table_peaks_and_bandwidth_recovery() {
        let p = plan(PtsTest::CrossStimulusRecovery);
        let mut rep = PtsReport::default();
        let mut log = Log::new();
        run_xsr(&p, &scaled_xsr(), CAP, &mut rep, &mut recording(&mut log, |n| if n == 8 { 100.0 } else { 10.0 })).unwrap();
        let minutes: Vec<u32> = rep.xsr_segments.iter().map(|s| s.minutes).collect();
        assert_eq!(minutes, vec![3, 2, 3]);
        assert_eq!(rep.xsr_segments[0].name, "A");
        assert_eq!(rep.xsr_segments[0].peak_mb_s, 1.0);
        assert_eq!(rep.xsr_segments[0].peak_avg_latency_us, 1e5);
        assert_eq!(rep.xsr_segments[2].peak_mb_s, 10.0);
        assert_eq!(rep.xsr_segments[2].peak_avg_latency_us, 1e5, "the slow minutes set the ART peak, not the fast one");
        assert_eq!(rep.xsr_segments[2].peak_max_latency_us, 2e5, "MRT peak is the largest per-minute MRT (2 x the slow minute's ART)");
        // Segment two ends at 300 s; the bandwidth peak of segment three is its third minute, at 480 s.
        assert_eq!(rep.bw_recovery_secs, Some(180));
    }

    #[test]
    fn execute_runs_the_real_hir_schedule_and_its_series() {
        let p = plan(PtsTest::HostIdleRecovery);
        let mut log = Log::new();
        let rep = execute(&p, CAP, CAP, 512, recording(&mut log, |_| 100.0)).unwrap();
        assert!(rep.deviations.is_empty(), "{:?}", rep.deviations);
        assert!(rep.compliant);
        assert_eq!(rep.steady_round, Some(5));
        let idle_secs: u64 = log.iter().filter(|s| s.0 == "idle").map(|s| s.1).sum();
        assert_eq!(log.iter().filter(|s| s.0 == "idle").count(), 5 * 360);
        assert_eq!(idle_secs, 360 * (5 + 10 + 15 + 25 + 50));
        assert_eq!(log.iter().filter(|s| s.0 == "run" && s.2.contains(" cycle ")).filter(|s| s.1 == 5).count(), 5 * 360);
        assert_eq!(log.iter().filter(|s| s.0 == "run" && s.2.contains("return to baseline")).filter(|s| s.1 == 5).count(), 5 * 360);
        assert_eq!(rep.series.len(), 11);
        assert_eq!(elapsed(series(&rep, "WS10 return to baseline")).last(), Some(&63060));
        assert!(log.len() <= expected_steps(&p, 512, CAP), "the progress total is never below the steps");
    }

    #[test]
    fn execute_runs_the_real_xsr_schedule_in_22_hours() {
        let p = plan(PtsTest::CrossStimulusRecovery);
        let mut log = Log::new();
        let rep = execute(&p, CAP, CAP, 512, recording(&mut log, |_| 100.0)).unwrap();
        assert!(rep.deviations.is_empty(), "{:?}", rep.deviations);
        assert_eq!(log.len(), 1320, "8 h + 6 h + 8 h at one minute a cell");
        assert_eq!(expected_steps(&p, 512, CAP), 1320);
        assert_eq!(rep.xsr_segments.iter().map(|s| s.minutes).collect::<Vec<_>>(), vec![480, 360, 480]);
        assert_eq!(rep.series.len(), 3);
        assert_eq!(elapsed(series(&rep, "Group 3 SEQ 1024KiB W")).last(), Some(&79200));
        // Constant IOPS: the first minute of segment three is the (first) bandwidth peak, one minute after segment two ends.
        assert_eq!(rep.bw_recovery_secs, Some(60));
    }

    #[test]
    fn cbw_needs_512_byte_sectors_for_table_13_1() {
        let p = PtsPlan { test: PtsTest::CompositeBlockSize, ..plan(PtsTest::CompositeBlockSize) };
        assert!(cbw_sector_refusal(&p, 512).is_none());
        let e = cbw_sector_refusal(&p, 4096).expect("a 4 KiB sector cannot address 0.5 to 3.5 KiB");
        assert!(e.starts_with("Refused:") && e.contains("0.5") && e.contains("4096-byte"), "{e}");
        assert!(cbw_sector_refusal(&plan(PtsTest::Iops), 4096).is_none(), "only CBW is refused for the sector");
        // The engine refuses it before any step runs, on a 4 KiB target too.
        let err = execute(&p, CAP, CAP, 4096, |_: Step| -> Result<TestResult, String> { panic!("a step ran on a 4 KiB sector target") }).unwrap_err();
        assert!(err.contains("13.2") && err.contains("4096-byte"), "{err}");
    }

    #[test]
    fn the_real_schedule_constants_are_the_standards() {
        assert_eq!((HIR_SPEC.cycles, HIR_SPEC.write_secs, HIR_SPEC.baseline_secs), (360, 5, 1800));
        assert_eq!(HIR_SPEC.states, &HIR_WAIT_STATES[..]);
        assert_eq!(XSR_SPEC.log_secs, 60);
        assert_eq!(XSR_SPEC.segments, &XSR_SEGMENTS[..]);
        assert_eq!(HIR_ROUND_GAP_MIN, 30);
    }

    /// A fake engine result for a CBW cell: IOPS 1000 x min(TOIO, 40), ART 100 x TOIO us, 1 GiB written a minute, and a
    /// fine histogram of seven I/Os.
    fn cbw_result(spec: &TestSpec) -> TestResult {
        let toio = f64::from(spec.threads * spec.qd);
        let v3 = crate::bench_schema::V3Telemetry { fine_hist: Some(crate::bench_schema::SparseHist(vec![(100, 5), (150, 2)])), ..Default::default() };
        TestResult { iops: 1000.0 * toio.min(40.0), mbps: 1.0, lat_avg_us: 100.0 * toio, max_us: 200.0 * toio, bytes_w: 1 << 30, sys_cpu_pct: vec![Some(10.0), None, Some(20.0)], v3, ..Default::default() }
    }

    #[test]
    fn cbw_mix_is_table_13_1_and_the_sweep_cells_carry_it() {
        assert_eq!(CBW_MIX.len(), 12);
        assert_eq!(CBW_MIX.iter().map(|m| m.1).sum::<u32>(), 100);
        assert_eq!(CBW_MIX[0], (512, 4));
        assert_eq!(CBW_MIX[7], (4096, 67));
        assert_eq!(CBW_MIX[11], (65536, 3));
        let rows = cbw_rows(&plan(PtsTest::CompositeBlockSize), CAP, &CBW_MIX, 512);
        let s = &rows[0].spec;
        assert_eq!((s.bs, s.read_pct, s.dist.as_deref(), s.logical_sector), (CBW_MAX_BS, 40, Some("cbw"), 512));
        let lines = s.size_mix.as_ref().expect("the sweep cells use the size mix");
        assert_eq!(lines.iter().map(|l| (l.bs, l.pct)).collect::<Vec<_>>(), CBW_MIX.to_vec());
        assert_eq!(rows[0].phase.skew, CBW_SKEW.to_vec());
    }

    #[test]
    fn prewrite_stops_at_the_later_of_the_floor_and_ten_percent_and_never_past_the_cap() {
        let t = CBW_SPEC;
        let gib = 1u64 << 30;
        assert!(prewrite_stop(240, 100 * gib, 10 * gib, &t).is_none(), "under the 5-minute floor, even past 10%");
        assert!(prewrite_stop(300, 0, 10 * gib, &t).is_none(), "at the floor but 10% not written");
        assert!(prewrite_stop(300, gib, 10 * gib, &t).unwrap().contains("10%"), "the floor and 10% of capacity together stop it");
        assert!(prewrite_stop(1200, 0, 500 * gib, &t).is_none(), "20 minutes, under the cap, 10% not written: keep going");
        assert!(prewrite_stop(1800, 0, 500 * gib, &t).unwrap().contains("cap"), "30 minutes is the cap whatever was written");
    }

    #[test]
    fn cbw_between_round_prewrites_stop_by_the_rule_on_a_small_drive() {
        // 10 GiB: 10% is 1 GiB, reached in the first minute, so the 5-minute floor is what stops each pre-write.
        let p = plan(PtsTest::CompositeBlockSize);
        let rep = execute(&p, 10 << 30, 10 << 30, 512, |s: Step| -> Result<TestResult, String> {
            Ok(match s {
                Step::Wipc(_) => TestResult { bytes_w: 20 << 30, ..cbw_result(&TestSpec::default()) },
                Step::Timed { spec, .. } | Step::Cell { spec, .. } => cbw_result(spec),
                _ => TestResult::default(),
            })
        })
        .unwrap();
        let between: Vec<&PtsPrewrite> = rep.pts_prewrites.iter().filter(|w| w.label.starts_with("CBW between-round")).collect();
        assert!(!between.is_empty());
        for w in &between {
            assert_eq!(w.secs, 300, "the floor: {w:?}");
            assert_eq!(w.minutes, 5);
            assert!(w.stop.contains("10%"), "{w:?}");
            assert!(w.bytes_written >= 1 << 30, "bytes are recorded per pre-write");
        }
        assert_eq!(rep.pts_histograms.len(), 3, "MaxIOPS, MinIOPS and MidIOPS histograms");
    }

    #[test]
    fn a_target_lba_format_that_identify_lists_as_4k_refuses_cbw_before_the_purge() {
        // Identify Namespace: 16 LBA formats at byte 128; here LBAF 0 is 4096 B (lbads 12) and LBAF 1 is 512 B (lbads 9).
        let mut ns = vec![0u8; 4096];
        ns[25] = 1;
        ns[128 + 2] = 12;
        ns[128 + 4 + 2] = 9;
        let p0 = PtsPlan { lba_format: Some(0), ..plan(PtsTest::CompositeBlockSize) };
        let bytes0 = crate::purge::lba_format_target(&ns, 0).unwrap();
        assert_eq!(bytes0, 4096, "format 0 is not 512 B on this namespace");
        let why = cbw_target_sector_refusal(&p0, Some(bytes0)).expect("LBAF 0 = 4096 B must refuse");
        assert!(why.contains("4096") && why.contains("13.2"), "{why}");
        let p1 = PtsPlan { lba_format: Some(1), ..plan(PtsTest::CompositeBlockSize) };
        let bytes1 = crate::purge::lba_format_target(&ns, 1).unwrap();
        assert!(cbw_target_sector_refusal(&p1, Some(bytes1)).is_none(), "format 1 is 512 B here");
        assert!(cbw_target_sector_refusal(&p0, None).is_none(), "no format change planned: the current-sector check applies");
        assert!(cbw_target_sector_refusal(&PtsPlan { lba_format: Some(0), ..plan(PtsTest::Iops) }, Some(4096)).is_none(), "tests that take any sector are not refused");
    }

    #[test]
    fn cbw_preconditioning_and_prewrite_stay_tc32_qd32_when_the_plan_overrides_qd_tc() {
        // 13.2 3.1.2, 3.1.3 and 4.2.1 fix pre-conditioning and the between-round pre-write at TC32 QD32; an operator QD/TC
        // must not reach them, and the run must say the plan asked for something else (it is not labelled compliant).
        let p = PtsPlan { qd: Some(8), threads: Some(2), ..plan(PtsTest::CompositeBlockSize) };
        let mut seen: Vec<(String, u32, u32)> = Vec::new();
        let rep = execute(&p, 10 << 30, 10 << 30, 512, |s: Step| -> Result<TestResult, String> {
            Ok(match s {
                Step::Wipc(_) => TestResult { bytes_w: 20 << 30, ..cbw_result(&TestSpec::default()) },
                Step::Timed { label, spec } => {
                    seen.push((label, spec.threads, spec.qd));
                    cbw_result(spec)
                }
                Step::Cell { spec, .. } => cbw_result(spec),
                _ => TestResult::default(),
            })
        })
        .unwrap();
        let fixed: Vec<_> = seen.iter().filter(|(l, _, _)| l.starts_with("CBW pre-conditioning") || l.starts_with("CBW between-round pre-write")).collect();
        assert!(!fixed.is_empty());
        assert!(fixed.iter().all(|(_, tc, qd)| (*tc, *qd) == (32, 32)), "{fixed:?}");
        assert!(rep.deviations.iter().any(|d| d.contains("3.1.2") && d.contains("TC2 QD8")), "{:?}", rep.deviations);
        assert!(!rep.compliant);
    }

    #[test]
    fn validate_planned_flags_an_operator_qd_tc_on_cbw_and_dirth_and_not_the_default() {
        for test in [PtsTest::CompositeBlockSize, PtsTest::Dirth] {
            assert!(check_plan(&plan(test), CAP, 512).is_empty(), "the default is TC32 QD32");
            let flagged = check_plan(&PtsPlan { qd: Some(16), ..plan(test) }, CAP, 512);
            assert!(flagged.iter().any(|d| d.contains("TC32 QD32") && d.contains("QD16")), "{test:?}: {flagged:?}");
            let flagged = check_plan(&PtsPlan { threads: Some(4), ..plan(test) }, CAP, 512);
            assert!(flagged.iter().any(|d| d.contains("TC32 QD32") && d.contains("TC4")), "{test:?}: {flagged:?}");
        }
    }

    #[test]
    fn cbw_between_round_prewrites_stop_at_the_thirty_minute_cap_on_a_large_drive() {
        // 500 GiB: 10% is 50 GiB, which 1 GiB a minute never reaches in 30 minutes, so the cap stops each pre-write.
        let p = plan(PtsTest::CompositeBlockSize);
        let rep = execute(&p, CAP, CAP, 512, |s: Step| -> Result<TestResult, String> {
            Ok(match s {
                Step::Wipc(_) => TestResult { bytes_w: 2 * CAP, ..cbw_result(&TestSpec::default()) },
                Step::Timed { spec, .. } | Step::Cell { spec, .. } => cbw_result(spec),
                _ => TestResult::default(),
            })
        })
        .unwrap();
        let between: Vec<&PtsPrewrite> = rep.pts_prewrites.iter().filter(|w| w.label.starts_with("CBW between-round")).collect();
        assert_eq!(between.len(), rep.rounds.len(), "one pre-write before every round");
        assert!(between.iter().all(|w| w.secs == 1800 && w.stop.contains("cap")), "{between:?}");
    }

    #[test]
    fn cbw_runs_its_steps_in_the_standards_order_and_records_the_points() {
        let p = plan(PtsTest::CompositeBlockSize);
        let mut labels: Vec<String> = Vec::new();
        let rep = execute(&p, CAP, CAP, 512, |s: Step| -> Result<TestResult, String> {
            match s {
                Step::Wipc(spec) => {
                    labels.push(spec.name.clone());
                    Ok(TestResult { bytes_w: 2 * CAP, ..cbw_result(spec) })
                }
                Step::Timed { label, spec } => {
                    labels.push(label);
                    Ok(cbw_result(spec))
                }
                Step::Cell { round, spec } => {
                    labels.push(format!("Round {round}: {}", spec.name));
                    Ok(cbw_result(spec))
                }
                _ => Err("an unexpected step kind".into()),
            }
        })
        .unwrap();
        // 3: WIPC, then the pre-conditioning minutes; 4: a pre-write, then the 49 cells, per round; 7 to 9: the histograms.
        assert!(labels[0].starts_with("PTS WIPC"), "{}", labels[0]);
        assert!(labels[1].starts_with("CBW pre-conditioning minute 1"), "{}", labels[1]);
        let first_pw = labels.iter().position(|l| l.starts_with("CBW between-round pre-write before round 1, minute 1")).unwrap();
        let first_cell = labels.iter().position(|l| l.starts_with("Round 1: ")).unwrap();
        assert!(first_pw < first_cell, "the pre-write comes before round 1's cells");
        assert_eq!(labels.iter().filter(|l| l.starts_with("Round 1: ")).count(), 49, "one minute per TC/QD cell");
        let max_hist = labels.iter().position(|l| l.starts_with("CBW MaxIOPS histogram capture")).unwrap();
        let min_hist = labels.iter().position(|l| l.starts_with("CBW MinIOPS histogram capture")).unwrap();
        let mid_hist = labels.iter().position(|l| l.starts_with("CBW MidIOPS histogram capture")).unwrap();
        assert!(labels.iter().rposition(|l| l.starts_with("Round ")).unwrap() < max_hist && max_hist < min_hist && min_hist < mid_hist);
        assert_eq!(labels.iter().filter(|l| l.starts_with("CBW MaxIOPS pre-write")).count(), 60, "7.2.1: 60 one-minute pre-writes");
        // Steady state (five constant rounds) and the window's points.
        assert_eq!(rep.steady_round, Some(5));
        assert_eq!(rep.rounds.len(), 5);
        assert!(rep.rounds.iter().all(|row| row.len() == 49));
        assert_eq!(rep.pts_oio_curve.len(), 49);
        let m: Vec<(&str, u32)> = rep.pts_iops_markers.iter().map(|x| (x.name.as_str(), x.toio)).collect();
        assert_eq!(m, vec![("MaxIOPS", 48), ("MidIOPS", 24), ("MinIOPS", 1)], "MaxIOPS: highest IOPS under 5 ms; MidIOPS nearest halfway");
        assert_eq!(rep.pts_histograms.len(), 3);
        assert!(rep.pts_histograms[0].name.starts_with("MaxIOPS") && rep.pts_histograms[0].name.contains("MRT"));
        assert_eq!(rep.pts_histograms[0].bins.iter().map(|b| b.count).sum::<u64>(), 7);
        assert_eq!(rep.rounds[0][0].sys_cpu_pct, Some(15.0), "the cell's CPU is the mean of its measured samples");
        assert!(rep.series.iter().flat_map(|s| &s.samples).all(|m| m.sys_cpu_pct == Some(15.0)));
        assert!(!rep.deviations.iter().any(|d| d.contains("SYS_CPU")));
        let mut missing = rep.clone();
        missing.series[0].samples[0].sys_cpu_pct = None;
        check_cpu_samples(&mut missing, "13.2");
        assert!(missing.deviations.iter().any(|d| d.contains("SYS_CPU missing")));
        assert_eq!(rep.logical_sector, 512);
    }

    /// What a DIRTH run asked for, per timed step: (label, read %, block size, TC, QD, seconds).
    type DirthLog = Vec<(String, u32, u64, u32, u32, u64)>;

    /// Runs a DIRTH plan on a fake engine (`cbw_result`: IOPS 1000 x min(TOIO, 40)). Returns the report and what each
    /// timed step asked for; every other step's label goes to `labels`.
    fn run_dirth_fake(p: &PtsPlan, user_capacity: u64, target_bytes: u64, labels: &mut Vec<String>, timed: &mut DirthLog) -> PtsReport {
        execute(p, user_capacity, target_bytes, 512, |s: Step| -> Result<TestResult, String> {
            match s {
                Step::Wipc(spec) => {
                    labels.push(spec.name.clone());
                    Ok(TestResult { bytes_w: 2 * user_capacity, ..cbw_result(spec) })
                }
                Step::Timed { label, spec } => {
                    timed.push((label.clone(), spec.read_pct, spec.bs, spec.threads, spec.qd, spec.secs.unwrap_or(0)));
                    labels.push(label);
                    Ok(cbw_result(spec))
                }
                Step::Cell { round, spec } => {
                    labels.push(format!("Round {round}: {}", spec.name));
                    Ok(cbw_result(spec))
                }
                _ => Err("an unexpected step kind".into()),
            }
        })
        .expect("the DIRTH run completes")
    }

    #[test]
    fn strict_client_dirth_switches_once_before_sweep() {
        let p = PtsPlan { strict: true, class: PtsClass::Client, ..plan(PtsTest::Dirth) };
        assert!(check_plan(&p, CAP, 512).is_empty());
        let mut switched = false;
        let mut conditioned = false;
        let report = execute(&p, CAP, CAP, 512, |step| match step {
            Step::Wipc(spec) => Ok(TestResult { bytes_w: 2 * CAP, ..cbw_result(spec) }),
            Step::Timed { spec, label } => {
                if label.contains("pre-conditioning") { assert!(!switched); conditioned = true; }
                else { assert!(switched); }
                Ok(cbw_result(spec))
            }
            Step::DisableSweepCache => {
                assert!(conditioned && !switched);
                switched = true;
                Ok(TestResult::default())
            }
            Step::Cell { spec, .. } => { assert!(switched); Ok(cbw_result(spec)) }
            _ => Err("unexpected step".into()),
        }).unwrap();
        assert!(report.sweep_cache_disabled && report.strict);
    }

    #[test]
    fn dirth_wipc_is_128k_sequential_at_twice_capacity_with_no_time_cap() {
        let w = wipc(&plan(PtsTest::Dirth), CAP, CAP).expect("DIRTH has a WIPC (14.2 step 2.1)");
        assert!(w.seq && w.read_pct == 0 && w.bs == 128 * KIB, "SEQ 128 KiB writes");
        assert_eq!(w.min_bytes, Some(2 * CAP), "2x user capacity");
        assert_eq!(w.cap, None, "no time limit (Figure 4-1)");
        assert!(w.pre && w.range_mb.is_none(), "the whole ActiveRange (100% for DIRTH)");
        assert!(check_plan(&plan(PtsTest::Dirth), CAP, 512).is_empty(), "the default plan conforms to 14.2 and 14.3");
    }

    #[test]
    fn dirth_sweep_cells_follow_the_plan_cell_length_and_the_access_pattern() {
        // A scaled cell length (a test-only plan) must reach every sweep cell, not the fixed 60 s.
        let p = PtsPlan { cell_secs: Some(1), access_bs: Some(16 * KIB), access_read_pct: Some(50), ..plan(PtsTest::Dirth) };
        let rows = dirth_rows(&p, CAP, 16 * KIB, 50);
        assert!(rows.iter().all(|r| r.spec.secs == Some(1)), "every cell runs the plan's cell length");
        assert_eq!(rows.iter().map(|r| (r.spec.threads, r.spec.qd)).collect::<Vec<_>>(), sweep_order(), "decreasing TOIO, higher TC first (14.3 3.3.1)");
        assert!(rows.iter().all(|r| r.spec.bs == 16 * KIB && r.read_pct == 50 && !r.spec.seq), "one block size and read mix");
    }

    #[test]
    fn dirth_preconditioning_is_the_access_pattern_at_0_100_tc32_qd32_sampled_30_minutes_apart() {
        // 14.3 2.1 to 2.2: R/W 0/100 at the access block size, TC32 QD32, one sample a minute and one 30 minutes later
        // each; steady state at round 5 with constant IOPS, so the samples are minutes 1, 31, 61, 91 and 121.
        let p = PtsPlan { access_bs: Some(16 * KIB), access_read_pct: Some(65), ..plan(PtsTest::Dirth) };
        let (mut labels, mut timed) = (Vec::new(), DirthLog::new());
        run_dirth_fake(&p, CAP, CAP, &mut labels, &mut timed);
        let pc: Vec<&(String, u32, u64, u32, u32, u64)> = timed.iter().filter(|t| t.0.starts_with("DIRTH pre-conditioning minute")).collect();
        assert_eq!(pc.len(), 121, "one sample a minute until steady state, 30 minutes apart after the first");
        assert!(pc.iter().all(|t| (t.1, t.2, t.3, t.4, t.5) == (0, 16 * KIB, 32, 32, 60)), "0/100, BS1, TC32 QD32, 60 s");
        assert!(labels.iter().any(|l| l.starts_with("PTS WIPC")), "the WIPC runs before the pre-conditioning");
    }

    #[test]
    fn dirth_interround_prewrites_run_at_the_access_pattern_and_stop_by_the_rule() {
        // 10 GiB: 10% is reached in the first minute, so the 5-minute floor stops each pre-write (14.3 3.2.1).
        let p = PtsPlan { access_read_pct: Some(65), ..plan(PtsTest::Dirth) };
        let (mut labels, mut timed) = (Vec::new(), DirthLog::new());
        let rep = run_dirth_fake(&p, 10 << 30, 10 << 30, &mut labels, &mut timed);
        let between: Vec<&(String, u32, u64, u32, u32, u64)> = timed.iter().filter(|t| t.0.starts_with("DIRTH between-round pre-write")).collect();
        assert_eq!(between.len(), 5 * 5, "five minutes before each of five rounds");
        assert!(between.iter().all(|t| (t.1, t.2, t.3, t.4) == (65, 8 * KIB, 32, 32)), "the access pattern at TC32 QD32");
        let pw: Vec<&PtsPrewrite> = rep.pts_prewrites.iter().filter(|w| w.label.starts_with("DIRTH between-round")).collect();
        assert_eq!(pw.len(), 5);
        assert!(pw.iter().all(|w| w.secs == 300 && w.minutes == 5 && w.stop.contains("10%")), "{pw:?}");
        assert_eq!(rep.series.iter().filter(|s| s.name == "DIRTH between-round pre-writes").count(), 1, "the between-round series is named for DIRTH");
    }

    #[test]
    fn dirth_histograms_follow_steps_6_to_8_in_max_min_mid_order() {
        let p = PtsPlan { access_read_pct: Some(65), ..plan(PtsTest::Dirth) };
        let (mut labels, mut timed) = (Vec::new(), DirthLog::new());
        let rep = run_dirth_fake(&p, CAP, CAP, &mut labels, &mut timed);
        let at = |name: &str| labels.iter().position(|l| l.starts_with(&format!("DIRTH {name} histogram capture"))).unwrap();
        assert!(labels.iter().rposition(|l| l.starts_with("Round ")).unwrap() < at("MaxIOPS"), "histograms come after the sweep");
        assert!(at("MaxIOPS") < at("MinIOPS") && at("MinIOPS") < at("MidIOPS"), "steps 6, 7 and 8 in order");
        for name in ["MaxIOPS", "MinIOPS", "MidIOPS"] {
            let pre: Vec<&(String, u32, u64, u32, u32, u64)> = timed.iter().filter(|t| t.0.starts_with(&format!("DIRTH {name} pre-write"))).collect();
            assert_eq!(pre.len(), 60, "{name}: 6.2.1 / 7.2.1 / 8.2.1 run 60 one-minute pre-writes");
            assert!(pre.iter().all(|t| (t.1, t.2, t.5) == (0, 8 * KIB, 60)), "{name}: R/W 0/100 at BS1, 1-minute samples");
            let cap = timed.iter().find(|t| t.0.starts_with(&format!("DIRTH {name} histogram capture"))).unwrap();
            assert_eq!((cap.1, cap.2, cap.5), (65, 8 * KIB, 600), "{name}: R/W RW1 at BS1 for 10 minutes (6.3)");
            assert_eq!((cap.3, cap.4), (pre[0].3, pre[0].4), "{name}: the pre-write and capture share the point's TC and QD");
        }
        let min_pw = timed.iter().find(|t| t.0.starts_with("DIRTH MinIOPS pre-write")).unwrap();
        assert_eq!((min_pw.3, min_pw.4), (1, 1), "7.1: MinIOPS is TC1 QD1");
        assert_eq!(rep.pts_histograms.iter().map(|h| h.name.split(' ').next().unwrap_or("")).collect::<Vec<_>>(), vec!["MaxIOPS", "MinIOPS", "MidIOPS"]);
    }

    #[test]
    fn dirth_max_min_mid_points_and_the_five_millisecond_fallback_name_clause_14() {
        let pt = |tc: u32, qd: u32, iops: f64, art_us: f64| PtsOioPoint { tc, qd, toio: tc * qd, iops, art_us };
        // MaxIOPS: the highest IOPS under 5 ms, ties to the lower TOIO. MinIOPS: TC1 QD1. MidIOPS: nearest halfway.
        let pts = vec![pt(32, 32, 9000.0, 6000.0), pt(8, 8, 8000.0, 4000.0), pt(4, 4, 5200.0, 4100.0), pt(2, 2, 3000.0, 2000.0), pt(1, 1, 1000.0, 500.0)];
        let mut rep = PtsReport::default();
        let (max, min, mid) = pick_points(&pts, &mut rep, "14.3 5.1.2").unwrap();
        assert_eq!((max.tc, max.qd), (8, 8), "9000 IOPS is over 5 ms; the highest IOPS under 5 ms is 8000");
        assert_eq!((min.tc, min.qd), (1, 1));
        assert_eq!((mid.tc, mid.qd), (4, 4), "halfway between 1000 and 8000 is 4500: 5200 is nearest");
        assert!(rep.deviations.is_empty());
        // No point is under 5 ms: MaxIOPS is the lowest-ART point (TC32 QD32 here), and the fallback is named.
        let slow = vec![pt(32, 32, 9000.0, 6000.0), pt(1, 1, 1000.0, 7000.0), pt(4, 4, 5000.0, 8000.0)];
        let mut rep = PtsReport::default();
        let (max, _, _) = pick_points(&slow, &mut rep, "14.3 5.1.2").unwrap();
        assert_eq!((max.tc, max.qd), (32, 32), "the lowest ART, 6000 us");
        assert!(rep.deviations.iter().any(|d| d.starts_with("14.3 5.1.2")), "{:?}", rep.deviations);
        assert!(rep.deviations.iter().all(|d| !d.contains("13.2")), "no CBW clause in a DIRTH deviation");
    }

    #[test]
    fn dirth_block_size_must_be_addressable_by_the_drive_sector() {
        let p = PtsPlan { access_bs: Some(512), ..plan(PtsTest::Dirth) };
        assert!(cbw_sector_refusal(&p, 512).is_none());
        assert!(cbw_sector_refusal(&p, 4096).is_some_and(|e| e.contains("14.2") && e.contains("4096-byte")));
        let ok = PtsPlan { access_bs: Some(8 * KIB), ..plan(PtsTest::Dirth) };
        assert!(cbw_sector_refusal(&ok, 4096).is_none());
        let err = execute(&p, CAP, CAP, 4096, |_: Step| -> Result<TestResult, String> { panic!("a step ran on a 4 KiB sector target") }).unwrap_err();
        assert!(err.contains("4096-byte"), "{err}");
        let zero = PtsPlan { access_bs: Some(0), ..plan(PtsTest::Dirth) };
        let err = execute(&zero, CAP, CAP, 512, |_: Step| -> Result<TestResult, String> { panic!("a step ran with a zero block size") }).unwrap_err();
        assert!(err.contains("14.2"), "{err}");
        let pct = PtsPlan { access_read_pct: Some(101), ..plan(PtsTest::Dirth) };
        assert!(execute(&pct, CAP, CAP, 512, |_: Step| -> Result<TestResult, String> { panic!("a step ran with read 101%") }).unwrap_err().contains("14.2"));
    }

    #[test]
    fn dirth_pts_c_departs_from_the_write_cache_rule_of_14_3_3_1_1() {
        // 14.3 2.1.1 sets the write cache enabled for PTS-C pre-conditioning; 3.1.1 disables it for the sweep. The engine
        // does not change the cache state mid-test, so PTS-C names the departure. PTS-E needs no line.
        let client = PtsPlan { class: PtsClass::Client, ..plan(PtsTest::Dirth) };
        assert!(check_plan(&client, CAP, 512).iter().any(|d| d.starts_with("14.3 3.1.1") && d.contains("write cache")));
        assert!(!check_plan(&plan(PtsTest::Dirth), CAP, 512).iter().any(|d| d.contains("write cache")));
    }

    #[test]
    fn dirth_expected_steps_bounds_a_whole_run() {
        let p = plan(PtsTest::Dirth);
        let (mut labels, mut timed) = (Vec::new(), DirthLog::new());
        run_dirth_fake(&p, CAP, CAP, &mut labels, &mut timed);
        // Every step, WIPC and cells included, is in `labels` (timed steps are also in `timed`).
        let steps = labels.len();
        assert!(steps <= expected_steps(&p, 512, CAP), "{steps} steps against a bound of {}", expected_steps(&p, 512, CAP));
    }

    #[test]
    fn fine_histogram_keeps_the_empty_bins_between_populated_ones() {
        let r = TestResult { v3: crate::bench_schema::V3Telemetry { fine_hist: Some(crate::bench_schema::SparseHist(vec![(0, 1), (64, 3)])), ..Default::default() }, ..Default::default() };
        let h = fine_histogram("t".into(), &r).unwrap();
        assert_eq!(h.bins.len(), 65);
        assert_eq!(h.bins[0].count, 1);
        assert_eq!(h.bins[64].count, 3);
        assert!((h.bins[64].lo_us - 2.0).abs() < 1e-9 && h.bins[64].hi_us > h.bins[64].lo_us);
        assert!(fine_histogram("none".into(), &TestResult::default()).is_none(), "no histogram, no record");
    }

    #[test]
    fn an_old_report_without_the_io_fields_reads_as_not_recorded() {
        let mut v = serde_json::to_value(PtsReport::default()).unwrap();
        let o = v.as_object_mut().unwrap();
        o.remove("unbuffered");
        o.remove("write_through");
        let r: PtsReport = serde_json::from_value(v).unwrap();
        assert_eq!((r.unbuffered, r.write_through), (None, None));
    }
}
