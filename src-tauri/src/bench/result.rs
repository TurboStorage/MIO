use super::*;

/// TRIM percent for one pass: the leading share of the test file the OS was asked to deallocate, and its answer.
/// `ranges_processed` is what FSCTL_FILE_LEVEL_TRIM reported (Windows); Linux punch-hole reports none.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(default)]
pub struct TrimRecord {
    pub pct: u32,
    pub bytes_requested: u64,
    pub method: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ranges_processed: Option<u32>,
    /// The wait for a quiet drive between this TRIM and the row's first I/O.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle_wait: Option<super::idle_wait::IdleWait>,
}

/// The burst plan of one row as it was set to run (burst protocol): what the planner decided before any
/// row I/O. The ramp is a minimum that ends when the rate settles, up to `ramp_cap_secs`; a plan with equal minimum and cap
/// is a fixed ramp. Saved on the row (`TestResult::burst_run`) with what the pass actually did, and echoed on the row's
/// `TestSpec::burst_plan` so the runner can copy it. Written only by `burst_protocol::planned_record`.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct BurstPlanned {
    /// Shortest ramp, seconds (the protocol's 2 s floor, or the longer one the row names).
    pub ramp_min_secs: u64,
    /// Longest ramp, seconds.
    pub ramp_cap_secs: u64,
    /// Measured window, seconds.
    pub window_secs: u64,
    /// I/O floor of the window (0 when the block size uses the byte floor).
    pub min_ops: u64,
    /// Byte floor of the window (0 when the block size uses the I/O floor).
    pub min_bytes: u64,
    /// Legacy, always 0 now: runs saved before 2026-12-13 planned write bytes from a read calibration. Kept so they load.
    pub write_bytes_per_pass: u64,
    /// A byte cap the row was given up front (`TestSpec::max_bytes`); None normally (the runaway backstop is derived at run
    /// time from the ramp and saved in `BurstActual::backstop_bytes`).
    pub write_byte_cap: Option<u64>,
    /// Legacy, always 0 now: the old write budget in bytes. There is no write budget any more.
    pub write_budget_bytes: u64,
    /// Planned write seconds of one pass of a write row: the ramp cap plus the window (0 for a read row). What a drive map's
    /// recovery idles are scheduled from.
    pub write_secs_per_pass: u64,
    /// Passes and idle gap the run uses (a run-wide figure, written on every row).
    pub passes: u32,
    pub gap_ms: u64,
    /// Legacy, always 0 now: the old calibration burst's rates. There is no calibration burst any more.
    pub calibration_ops_per_sec: f64,
    pub calibration_bytes_per_sec: f64,
    pub notes: Vec<String>,
}

/// What one pass of a burst row actually did: the ramp (how long, why it ended, what it moved) and the measured window.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct BurstActual {
    /// Seconds the ramp ran before measuring began.
    pub ramp_secs: f64,
    /// Why the ramp ended: `settled`, `cap` (the rate had not settled by the cap), `fixed` (a ramp that does not settle), `cliff`
    /// (a write row's rate fell off a cliff during the ramp) or, in runs saved before 2026-12-13, `byte_cap`.
    pub ramp_end: String,
    /// Requests and bytes completed during the ramp. They are not counted in the window or its floors.
    pub ramp_ops: u64,
    pub ramp_bytes: u64,
    /// Bytes per second of each 100 ms ramp bin: the series the settle rule read.
    pub ramp_series_bytes_per_s: Vec<f64>,
    /// Seconds of the measured window, and the requests and bytes it counted.
    pub window_secs: f64,
    pub ops: u64,
    pub bytes: u64,
    /// How the window ended: `floors_met`, `floor_not_reached`, `cache_cliff`, `write_byte_cap` or `stopped`.
    pub window_end: String,
    /// A write row's cache cliff, when one ended the row (flag `cache_cliff_reached`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_cliff: Option<BurstCliff>,
    /// The row ramped to a rate under the not-recovered share of the earlier settled rate of its shape, after a recovery idle
    /// (flag `not_recovered`); it ran its minimum window only.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub not_recovered: bool,
    /// The rate the ramp settled at (bytes per second), when it had a full settle window of bins.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settled_bytes_per_sec: Option<f64>,
    /// The runaway backstop this time-only write row ran under (`burst_protocol::backstop_bytes`), when it had one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backstop_bytes: Option<u64>,
    /// 100 ms bins the cliff detector skipped because the host was stalled (system CPU over `host_stall_cpu_pct`) while the
    /// row ran; 0 in runs saved before 2026-12-14. Skipped bins neither confirm nor reset a cliff (flag `cliff_host_stall_skipped`).
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub host_stall_bins: u64,
}

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

/// A write row's cache cliff: where the rate fell off and what it fell to. Never stored as a model constant; it is this run's
/// reading under this run's conditions.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct BurstCliff {
    /// Seconds after the row's ramp began at which the low rate began.
    pub at_secs: f64,
    /// Bytes the row had written before the cliff (ramp and window).
    pub row_bytes: u64,
    /// Bytes the run had written when the cliff began: the test file's preparation fill, every earlier row and this row's.
    pub run_bytes: u64,
    /// The rate over the confirm span after the cliff (bytes per second): the post-cache rate.
    pub post_cliff_bytes_per_sec: f64,
    /// The row's best 1 s rate before the cliff, which the share was taken of.
    pub reference_bytes_per_sec: f64,
    /// The share of the reference the rate fell under (`BurstSettings::cliff_share`).
    pub share: f64,
    /// The cliff's cause as this run's own readings name it (`burst_protocol::name_cliff_causes`): `heat`, `cache_not_refilled`,
    /// `near_full` or `fast_cache_full`. Empty on runs saved before 2026-12-14.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cause: String,
    /// The readings behind `cause`, one plain sentence each.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cause_evidence: Vec<String>,
    /// Whether the drive's throttle counters were read at both ends of the row, so heat could be ruled out (None on old runs).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub heat_checked: Option<bool>,
}

/// The plan and the pass's actuals, saved on a burst row. Absent on rows outside the burst protocol and on runs saved
/// before it existed.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct BurstRecord {
    pub planned: BurstPlanned,
    pub actual: BurstActual,
}

/// The conditions a burst run started under (PLAN-burst-time-limits item 3), so a cache figure is never shown without them.
/// Every field is optional: None means "not read", never "zero" or "off". Built by `run_state::build_run_state` from numbers the
/// runner already read; saved on the row as `TestResult::burst_run_state`. Runs saved before it have none.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct BurstRunState {
    /// The test volume's total and free bytes at the start of the run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volume_total_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volume_free_bytes: Option<u64>,
    /// Used share of the volume at the start, percent (0 to 100).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fill_pct: Option<f64>,
    /// The whole physical disk's size, bytes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disk_bytes: Option<u64>,
    /// Whether a TRIM ran before or during the run (off by default). None = not recorded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trim_ran: Option<bool>,
    /// Drive temperature in degrees C at the start and the end of the run, where the drive reports one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temp_c_start: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temp_c_end: Option<f64>,
}

/// What the run had done to the drive before one burst write row (set only on rows the live cliff detector watched). The cliff
/// itself is in `BurstActual::cache_cliff`, the one place it is recorded. Saved on the row as `TestResult::burst_row_state`.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct BurstRowState {
    /// Bytes the run wrote before this row started, the test file's prep fill included.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bytes_written_before_row: Option<u64>,
    /// Idle seconds between the run's last write and this row's first I/O.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle_secs_before_row: Option<f64>,
}

/// One phase step of a run (`step_kind` sprandom, trim or idle), in row order. A phase step produces no result row, so this
/// record is its only evidence: what it was, its parameters and seed, the bytes it wrote, what the OS answered to a TRIM,
/// and how it ended. A TRIM answer is the OS's reply, never a claim that the blocks are trimmed.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(default)]
pub struct PhaseStepRecord {
    pub index: usize,
    pub kind: String,
    pub name: String,
    /// The parameters the step ran with, as its checks passed them (`delay_s`, `spr_op`/`spr_num_regions`/`spr_cache_mb`, `trim_pct`).
    pub params: String,
    /// SPRandom steps only: the seed of its pattern.
    pub seed: Option<u64>,
    pub start_ms: u64,
    pub end_ms: u64,
    /// Measured: the bytes the run's write counter added during this step (SPRandom writes; 0 for idle and trim steps).
    pub bytes_written: u64,
    /// TRIM steps only: "TRIM sent, OS returned X", the OS's own answer.
    pub trim_answer: Option<String>,
    /// The step's telemetry series file, when drive telemetry was on (one sampler spans the step; idle samples are not tagged).
    pub telemetry_series: Option<String>,
    /// "completed", "stopped", or "failed: <reason>".
    pub outcome: String,
}

/// One row of a run that has phase steps, in run order (`BenchRun::row_plan`).
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(default)]
pub struct PlannedRow {
    pub index: usize,
    pub name: String,
    pub step_kind: String,
}

/// One failed request of a row that tolerated errors: the direction, the byte offset, and the OS's own error text.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(default)]
pub struct FailedRequest {
    pub op: String,
    pub offset: u64,
    pub os_error: String,
}

/// One size line of a block-size mix, with the operations done at that size.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(default)]
pub struct SizeMixRecord {
    pub bs: u64,
    pub pct: u32,
    pub ops: u64,
}

/// TRIM in the mix for one row (see `TestSpec::trim_mix_pct`).
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct TrimMixRecord {
    pub share_pct: u32,
    pub ops: u64,
    pub avg_us: f64,
    pub max_us: f64,
    pub method: String,
    /// Reads in the measured window that touched a block trimmed since its last write (rows with reads only; 0 on a
    /// write-only row). They are counted in the read results too; they read a deallocated range, not written data.
    pub reads_of_trimmed: u64,
    /// The map unit in bytes (rows with reads only): a read hits when any unit it touches is trimmed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub map_unit: Option<u64>,
    /// An earlier row of the run trimmed blocks (TRIM percent or TRIM in the mix); those holes are not in this row's map,
    /// so `reads_of_trimmed` may be low.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub earlier_rows_trimmed: bool,
    /// Format 2: the trims' latency distribution, 8-per-octave buckets (as `TestResult::hist`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hist: Vec<u64>,
}

/// Windows passthrough rows: how the submit path issued the row's IOCTLs, summed over its workers. `note` is the plain
/// reason when they did not overlap at the asked queue depth (flag `passthrough_not_overlapped`).
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct PassthroughIssue {
    pub pending: u64,
    pub done_in_call: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Result format version this build writes (`BenchRun::format_version`). Runs saved before the field existed read as
/// `LEGACY_FORMAT_VERSION`. Version 2 adds the read/write latency split (`hist_r`, `hist_w`, `lat_r`,
/// `lat_w`), the full latency of every pass (`PassDetail::lat`), per-worker bytes, speed and latency, the slat/clat and
/// TRIM distributions, per-point ops (`series_ops`), every series file a run wrote (`BenchRun::series_files`,
/// `PassDetail::series_file`), the series file's bin and second counts, and more NVMe health fields per telemetry sample.
pub const RESULT_FORMAT_VERSION: u32 = 2;
/// What a run saved before `format_version` existed reads as.
pub const LEGACY_FORMAT_VERSION: u32 = 1;
fn legacy_format_version() -> u32 {
    LEGACY_FORMAT_VERSION
}

/// One latency distribution with its summary: request count, mean, max, sample stddev and percentiles (µs), and the
/// histogram it came from. `hist` is the 8-per-octave view (bucket i covers 2^(i/8) .. 2^((i+1)/8) µs, 192 buckets) and
/// `hist64` the sparse 64-per-octave one (bucket index, count); either is absent where that view is not kept (the field
/// holding the detail says which). Percentiles come from the finest histogram the engine kept for it.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct LatDetail {
    pub ops: u64,
    pub avg_us: f64,
    pub max_us: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stddev_us: Option<f64>,
    pub p50_us: f64,
    pub p95_us: f64,
    pub p99_us: f64,
    pub p999_us: f64,
    pub p9999_us: f64,
    pub p99999_us: f64,
    pub p999999_us: f64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hist: Vec<u64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hist64: Vec<(u32, u64)>,
}

/// Per-stream result for multi-stream rows (`TestSpec::streams`, 5e).
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct StreamResult {
    pub name: String,
    pub ops_r: u64,
    pub ops_w: u64,
    pub bytes_r: u64,
    pub bytes_w: u64,
    /// MB/s (decimal, bytes / 1e6 / s), written by `stats::build_stream_results`. Unlike `TestResult::mbps` this is NOT bytes per second.
    pub mbps: f64,
    pub iops: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lat: Option<LatDetail>,
}

/// QD1 latency probe sampled beside the main workload (`TestSpec::qd1_probe`, 5b).
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Qd1ProbeStats {
    pub ops: u64,
    pub mean_us: f64,
    pub p50_us: f64,
    pub p99_us: f64,
    pub p999_us: f64,
    pub max_us: f64,
}

/// What a tool reported for one run, in the units MapIO uses. Absent fields stay `None` (unknown is not zero).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct ExternalPass {
    pub tool: String,
    pub engine: String,
    pub requested_seconds: u64,
    /// Directional percentiles stay separate, even if the tool omits combined percentiles.
    pub read_pct_us: Vec<(f64, f64)>,
    pub write_pct_us: Vec<(f64, f64)>,
    pub estimated_ops: bool,
    /// fio group CPU percentages and actual depth distribution when reported.
    pub user_cpu_pct: Option<f64>,
    pub system_cpu_pct: Option<f64>,
    pub depth_pct: Vec<(String, f64)>,
    /// fio completion latency midpoint (ns), count. Missing histograms stay absent.
    pub read_clat_ns: Option<Vec<(u64, u64)>>,
    pub write_clat_ns: Option<Vec<(u64, u64)>>,
    pub version: Option<String>,
    pub secs: Option<f64>,
    pub bytes_r: Option<u64>,
    pub bytes_w: Option<u64>,
    pub ops_r: Option<u64>,
    pub ops_w: Option<u64>,
    /// Bytes per second over the measured time.
    pub bytes_per_s: Option<f64>,
    pub iops: Option<f64>,
    pub lat_avg_us: Option<f64>,
    pub lat_max_us: Option<f64>,
    /// (percentile, latency in µs) for each percentile the tool reported.
    pub pct_us: Vec<(f64, f64)>,
}

#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct TestResult {
    /// [read, write] x [10,50,100,500,1000 ms]. Counts and summed request time, not wall time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stall_totals: Option<[[(u64, f64); 5]; 2]>,
    /// Time in host encryption on measured writes. None for the plain control.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cipher_ns: Option<u64>,
    /// Schema v3 telemetry (fine histograms, split direction latency, thermals ...).
    #[serde(flatten)]
    pub v3: crate::bench_schema::V3Telemetry,
    /// Data verification of this row (`verify`): the mode, blocks checked, mismatches and the first one found.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verify: Option<super::verify::VerifyReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test_spec: Option<TestSpec>,
    /// Windows passthrough rows only (cfg windows): how their IOCTLs issued, and the verdict when they did not overlap.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub passthrough_issue: Option<PassthroughIssue>,
    pub name: String,
    /// Burst protocol rows: the plan and what the pass (the best one, on a row of several) actually did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub burst_run: Option<BurstRecord>,
    /// Burst protocol rows: the conditions the run started under (fill, disk size, TRIM, temperature); the same on every row of a run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub burst_run_state: Option<BurstRunState>,
    /// Burst protocol rows: bytes written and idle time before this row, and the cache-cliff result of a write row.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub burst_row_state: Option<BurstRowState>,
    /// Set on every row a sweep ran (`sweep.rs`): which sweep, which step, and the search outcome on its final row.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sweep: Option<SweepRecord>,
    /// The error budget the row ran under (`TestSpec::error_budget`), when one was set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_budget: Option<u64>,
    /// Failed requests the row tolerated within its budget (flag `errors_tolerated`; never a headline).
    #[serde(skip_serializing_if = "is_zero_u64")]
    pub errors_tolerated: u64,
    /// The newest failed requests of the row (`RECENT_WINDOW` at most, oldest first), with the OS's own error text: a
    /// window for the UI. Every failure is in the run's error log file (`error_log_file`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub failed_requests: Vec<FailedRequest>,
    /// The run's error log file (bare name, in the folder the results are saved in), when a request of this row failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_log_file: Option<String>,
    #[serde(skip_serializing_if = "is_peak")]
    pub headline_policy: HeadlinePolicy,
    pub bs: u64,
    pub qd: u32,
    pub threads: u32,
    pub seq: bool,
    pub read_pct: u32,
    pub pre: bool,
    pub passes: u32,
    /// Speed of every pass, bytes per second (the best one is the result).
    pub pass_mbps: Vec<f64>,
    pub secs: f64,
    pub bytes_r: u64,
    pub bytes_w: u64,
    /// Successful I/O across every pass, including ramp-up.
    pub traffic_r: u64,
    pub traffic_w: u64,
    pub ops_r: u64,
    pub ops_w: u64,
    /// Bytes per second. The name says MB/s but the value is bytes per second (divide by 1e6 for MB/s); the name is kept
    /// for saved-run compatibility, so the JSON key `mbps` must not be renamed.
    pub mbps: f64,
    pub iops: f64,
    pub lat_avg_us: f64,
    /// Busy time (item 21, PCMark definition): length of the union of in-flight intervals inside the measured window, s.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub busy_s: Option<f64>,
    /// Bytes measured divided by busy time, in BYTES PER SECOND, the same unit as `mbps` (PCMark's busy-time bandwidth).
    /// Divide by 1e6 for MB/s, as every consumer of `mbps` does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub busy_bps: Option<f64>,
    /// Average access time, µs: mean request latency of the measured requests (none for a lean row).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_access_us: Option<f64>,
    /// Replay rows only: the trace's data operations and the ones issued before the row ended. Flag
    /// `replay_truncated` is set when fewer were issued. Absent on every other row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay: Option<super::trace::ReplayReport>,
    pub p50_us: f64,
    pub p95_us: f64,
    pub p99_us: f64,
    pub p999_us: f64,
    pub p9999_us: f64,
    pub p99999_us: f64,
    pub p999999_us: f64,
    /// 7, 8 and 9 nines (DiskSpd's depth). Each needs 10 / (1 - q) I/Os (`too_few_ios`). Zero on records saved before
    /// they existed (the struct default), which the UI shows as "-", not as a latency.
    pub p9999999_us: f64,
    pub p99999999_us: f64,
    pub p999999999_us: f64,
    pub max_us: f64,
    /// Slowest whole second as a share of the average speed (100 = perfectly flat).
    pub slowest_pct: Option<f64>,
    pub retested: bool,
    /// Steady-state gate result: None = not asked, Some(true) = settled.
    pub steady: Option<bool>,
    pub steady_at_s: f64,
    /// Idle pause before this test (seconds), if set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delay_s: Option<u64>,
    /// TRIM percent applied before this pass (absent when the row has none): what the OS was asked and what it reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trim: Option<TrimRecord>,
    /// TRIM in the mix (trim_mix_pct): the share asked for, the trims done in the measured window, their latency (kept
    /// apart from read and write latency) and the OS method. Absent when the row has no trim in the mix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trim_mix: Option<TrimMixRecord>,
    /// Block-size mix (size_mix): the operations of each size line in the measured window. Absent for a single size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_mix: Option<Vec<SizeMixRecord>>,
    /// Burst length and the delay after each burst (microseconds), when the row has them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub burst: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub burst_delay_us: Option<u64>,
    /// Whether per-write FlushFileBuffers was enabled.
    #[serde(default)]
    pub flush: bool,
    /// The pace the row ran at (requests/s, MB/s per run) and its think time (us): part of the test's definition,
    /// so the comparison pairs only rows with the same pacing. Absent on records from before this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_iops: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_mbps: Option<f64>,
    /// Arrival pattern of the rate cap when it is not the fixed interval ("poisson"). Absent for fixed arrivals.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arrival: Option<String>,
    /// Pressure-test accounting for this measured pass. Arrival counts are absent on legacy results and unpaced rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pressure: Option<PressureMetrics>,
    /// Fresh-data share per write (refill_pct, percent of 8-byte words replaced before each write). Absent when the
    /// buffer is filled once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refill_pct: Option<u32>,
    /// Whether the writes of this pass warmed their source before each send (`worker::row_warms`): for a row of streams, whether at
    /// least one writing stream did. Writes that send the shared dedupe buffer are not warmed. Recorded on every pass; absent on older results.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warm_source: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub think_us: Option<u64>,
    /// QD1 latency probe sampled beside the main workload (`TestSpec::qd1_probe`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qd1_probe: Option<Qd1ProbeStats>,
    /// Per-stream results when `TestSpec::streams` is set (`5e`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_results: Option<Vec<StreamResult>>,
    /// Slowest worker finish time (seconds) for multi-writer checkpoint runs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slowest_worker_s: Option<f64>,
    /// Slowest worker throughput (bytes/s) for multi-writer checkpoint runs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slowest_worker_mbps: Option<f64>,
    /// Latency histogram: bucket i covers 2^(i/8) .. 2^((i+1)/8) µs.
    pub hist: Vec<u64>,
    /// Throughput every 100 ms, bytes per second.
    pub series: Vec<f64>,
    /// What the series looks like (fast then slower, slow then fast, alternating, erratic): see `phases`. The cause is not
    /// provable from throughput alone; the notes say "consistent with".
    pub phases: Option<crate::phases::PhaseReport>,
    /// Drive temperature (NVMe, degrees C) before and after the test, when the platform can read it.
    pub temp_c_start: Option<f64>,
    pub temp_c_end: Option<f64>,
    /// / RC-1: the drive's thermal counters, thresholds and link before the row's first pass and after its last
    /// (see `drive_thermal`); the `throttled`, `link_downtrained` and `throttle_unchecked` flags come from these.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thermal_start: Option<crate::drive_thermal::ThermalSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thermal_end: Option<crate::drive_thermal::ThermalSnapshot>,
    /// one-second drive telemetry over the row (temperature, data units, media errors, thermal transitions,
    /// OCP physical writes and write amplification); see `telemetry`. Absent in results saved before it existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub telemetry: Option<super::telemetry::Telemetry>,
    /// Wall-clock start and end of the measured part, ms since 1970 (one pass; a combined result spans all passes
    /// including the warm-up). Always saved (format 2).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_ms: Option<u64>,
    /// `slowest_pct` of every measured pass, in order. Saved only with two or more passes.
    #[serde(skip_serializing_if = "at_most_one")]
    pub pass_slowest_pct: Vec<Option<f64>>,
    /// Speed of the discarded warm-up pass, if one ran (bytes per second).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warmup_mbps: Option<f64>,
    /// Every pass of this try (warm-up first, when one ran), each with its own series and latency summary. Always
    /// saved (format 2).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pass_detail: Vec<PassDetail>,
    /// Total outstanding I/Os requested: qd x threads (always saved). The achieved figure is `qd_device`.
    pub total_oio: u64,
    /// How latency was stamped: "batch" (once per completion batch, the default), "per_entry" (the older method,
    /// `per_entry_stamp`) or "sync" (around a blocking call, `sync_q1`). Results saved before this field existed
    /// were stamped per entry.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub lat_stamp: String,
    /// Pinning mode the row ran with ("none", "round_robin", "spread_cores", "l3_local", ...); `auto` is recorded as the mode
    /// it resolved to, with the reason in `affinity_note`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub affinity: Option<String>,
    /// The CPU pinning started at (`BenchConfig::affinity_start`), when pinned.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub affinity_start: Option<u32>,
    /// Set when the layout makes the pinning mode mean something else: p_first or e_first on a CPU with one performance
    /// class is spread_cores.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub affinity_note: Option<String>,
    /// The buffer placement the run applied, when not the default: "node:0, large, separated" (the node is the one the
    /// buffers were bound or preferred on; "separated" only when the mapping applied the stride).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub buffer_placement: Option<String>,
    /// Write pattern when not the default "random" (see `BenchConfig::pattern`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    /// Outstanding I/Os as seen by MapIO (Little's law), all workers: the time requests were in flight inside the
    /// measured window, over the window's length; compare with `total_oio`. It is what the app kept in flight from its
    /// own view, not a reading of the device's queue. Absent when not judged (see `flags`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub qd_device: Option<f64>,
    /// Requests held by MapIO between a completion and its resubmit, averaged over time, all workers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub qd_host_held: Option<f64>,
    /// One entry per worker: pinning, CPUs seen, CPU time, achieved queue depth, seed. Always saved (format 2).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub workers: Vec<WorkerInfo>,
    /// Without a warm-up, the compact per-worker summary that replaces `workers`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub worker_brief: Vec<WorkerBrief>,
    /// Busy share of all CPUs of every processor group (GetSystemTimes is machine-wide; it is not split per group),
    /// MapIO included, one value per 100 ms bin of the measured part,
    /// aligned to the bins within one 50 ms poll (null where GetSystemTimes failed). Always saved (format 2).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sys_cpu_pct: Vec<Option<f32>>,
    /// With two or more measured passes: their median, slowest and fastest speed (bytes per second). `mbps` stays
    /// the fastest pass (CrystalDiskMark's rule).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub median_mbps: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_mbps: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_mbps: Option<f64>,
    /// Sample coefficient of variation of the measured pass speeds, as a fraction.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pass_cv: Option<f64>,
    /// Distribution-free median interval; absent when the sample cannot reach 95% confidence.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub median_ci_low: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub median_ci_high: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub median_ci_confidence: Option<f64>,
    /// Percentiles reported with fewer IOs than they need (n >= 10 / (1 - q): p99.99 needs 100,000, p99.999
    /// 1,000,000, p99.9999 10,000,000), by name ("p99.999"). Their values are still given but are not valid.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub too_few_ios: Vec<String>,
    /// Validity flags (shown, never a failure): see `FLAG_*`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub flags: Vec<String>,
    /// Measured bytes after the last whole 100 ms bin of `series` (the partial last bin plus completions drained
    /// after the clock stopped), and the width of that partial bin in ms. `series` itself stays whole bins, as
    /// before; series x 0.1 s + series_tail_bytes = measured bytes. Absent when zero.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub series_tail_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub series_last_ms: Option<u64>,
    /// Milliseconds per `series` point when it is not 100: while its series file is written whole, a pass past about 29 h
    /// keeps an overview (neighbouring points merged in pairs, 200 ms, 400 ms, ...) so memory stays bounded; every 100 ms
    /// bin is in `series_file`, which the charts and the series export read. Absent = 100 ms.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub series_ms: Option<u64>,
    /// The pass's full-resolution series file (`.bins.jsonl`, every 100 ms bin and every second's latency), in the
    /// run's telemetry folder, or in `series_file_dir` when it had to be saved elsewhere. Absent when none was written.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub series_file: Option<String>,
    /// The folder holding `series_file` when it is not the run's telemetry folder: no folder was given, or the file
    /// there could not be made or written, so the series (held in memory) was saved after the pass to the run's folder
    /// under a new name or to MapIO's data folder (`series`). Absent when the file is in the telemetry folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub series_file_dir: Option<String>,
    /// Why the full-resolution series could not be saved anywhere (flag `series_not_saved`): the folder, the fallback
    /// folders and the in-memory copy all failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub series_not_saved: Option<String>,
    /// Steady-state rows: the mean speed of every round of the gate (bytes per second), so the window the
    /// headline comes from can be checked. With five or more rounds `mbps` and `iops` are the mean of the last five
    /// (the steady window), not the whole-run mean; the old whole-run speed is kept in `steady_whole_mbps`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steady_rounds: Option<Vec<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steady_whole_mbps: Option<f64>,
    /// Range ((max - min) / mean) and best-fit-slope excursion of the window, percent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steady_range_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steady_slope_pct: Option<f64>,
    /// SNIA PTS 2.0.2 steady state: range <= 20% and slope <= 10%. `steady` keeps the app's stricter 2% / 1% gate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pts_steady: Option<bool>,
    /// Sequential tests: the next slot the shared cursor would have issued, for `TestSpec::seq_start` of the next step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq_end: Option<u64>,
    /// Steady-state rows (5.9): "reached" when the reported window (the last five rounds) meets PTS 2.0.2 (range <= 20%,
    /// slope <= 10%), else "not_reached" (fewer than five rounds, or the window failed). The headline is still the
    /// window's mean when five rounds exist (PTS reports the last window either way); under five it is the whole run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steady_state: Option<String>,
    /// Start and end of the reported window, seconds from the start of the measured part.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steady_window_s: Option<[f64; 2]>,
    /// MapIO's strict 2% range / 1% slope stop verdict, kept apart from the SNIA PTS verdict above.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strict_steady: Option<bool>,
    /// Why the steady-state stage ended: "strict_reached", "strict_timeout", "stopped" or "error".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steady_stop_reason: Option<String>,
    /// The effective convergence rule used by this result, including round/window thresholds and cutoff.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steady_rule: Option<String>,
    /// The G2 rule's first sustained drop in the per-second series (see `changepoint`): where it starts, the levels
    /// before and after, and the bytes moved before it (the fast cache as seen in this run, not a drive property).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_drop: Option<super::changepoint::Changepoint>,
    /// Every abrupt level change of 15% or more in the per-second series, either direction.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changepoints: Vec<super::changepoint::Changepoint>,
    /// The I/O engine that ran this test: "iocp", "lookaside", "sync", "io_uring" or "pread_fallback".
    /// "pread_fallback" also adds the `engine_fallback` flag: io_uring could not be created and requests ran blocking.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<String>,
    /// All adapter observations in execution order, including slower passes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub external_passes: Vec<ExternalPass>,
    /// Submit-to-completion latency recorded alongside intended-time latency when pacing or think_us is used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submit_lat_avg_us: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submit_p50_us: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submit_p95_us: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submit_p99_us: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submit_p999_us: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submit_max_us: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub submit_hist: Vec<u64>,
    /// fio's split of each accepted request: slat (start to kernel accept, average and max) and clat (accept to
    /// completion, average and max), µs. None when the engine does not split a request (sync rows) or none was accepted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slat_avg_us: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slat_max_us: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clat_avg_us: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clat_max_us: Option<f64>,
    /// Which measurement the latency figures (average, percentiles, histogram, max, submit-time view) and the 100 ms
    /// series describe, so a headline and its detail are never read as one statistic: "fastest_pass" (the fastest
    /// measured pass; `mbps` may be the median of passes under `headline_policy` = median) or "fastest_pass_whole_run"
    /// (a steady-state row: speed is the mean of the last five rounds, latency covers the whole measurement of the
    /// fastest pass). Empty in results saved before this field existed, which were always the fastest pass.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub latency_source: String,
    /// Build list 16: sample standard deviation of the measured latency, µs (None with fewer than two completions).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lat_stddev_us: Option<f64>,
    /// The full 64-buckets-per-octave latency histogram of this pass, sparse: (bucket index, completions). Percentiles
    /// recompute exactly from it (the `hist` above is the 8-per-octave view).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hist64: Vec<(u32, u64)>,
    /// Per-second latency of the measured part (seconds with completions only), at the 8-per-octave grid.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lat_per_s: Vec<LatSecond>,
    /// Pooled latency across the passes of a row, beside the fastest-pass figures above (None for one pass).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pooled_lat: Option<PooledLat>,
    /// Split rows (build list 18): when the first worker finished (seconds after the measured start) and the MB/s
    /// moved up to then, with every worker still busy. `mbps` is the last-done figure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_done_s: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_done_mbps: Option<f64>,
    /// The steady-state metric the verdict read ("mbps", "iops", "lat_mean" or "lat_p99"); None when not asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steady_metric: Option<String>,
    /// The judged metric's value per round (the series the verdict and the stop rule read).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steady_judged_rounds: Option<Vec<f64>>,
    /// Format 2. Mixed rows (reads and writes both measured): the 8-per-octave latency histogram of the reads and of the
    /// writes, beside the combined `hist` (hist_r + hist_w = hist). Absent on single-direction and lean rows.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hist_r: Vec<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hist_w: Vec<u64>,
    /// Format 2. Mixed rows: read and write latency (count, mean, max, stddev, p50 .. p99.9999 from the 64-per-octave
    /// histograms, which are kept sparse in `hist64`; their 8-per-octave view is `hist_r` / `hist_w`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lat_r: Option<LatDetail>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lat_w: Option<LatDetail>,
    /// Format 2. fio's slat and clat distributions of the measured requests the engine split (8-per-octave `hist`,
    /// percentiles at that grid, count, mean, max). None where `slat_avg_us` is None.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slat: Option<LatDetail>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clat: Option<LatDetail>,
    /// Format 2. Requests completed in each `series` point (a count, not a rate; the same points as `series`), and the
    /// requests after the last whole point (as `series_tail_bytes`, late arrivals included).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub series_ops: Vec<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub series_tail_ops: Option<u64>,
    /// Format 2. 100 ms bins and seconds written to `series_file`: every one of the pass, whatever `series_ms` the kept
    /// series has (logging is never capped). Absent when no file was written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub series_file_bins: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub series_file_secs: Option<u64>,
}

/// One second of a pass's latency (build list 16). `s` is the second from the start of the measured part.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct LatSecond {
    pub s: u32,
    /// Seconds this row covers when more than one (passes longer than about 2 h keep coarser rows). Absent = 1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub span_s: Option<u32>,
    pub ops: u64,
    pub mean_us: f64,
    pub p50_us: f64,
    pub p99_us: f64,
    pub p999_us: f64,
}

/// Latency pooled over the passes of one row (build list 16).
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct PooledLat {
    pub passes: u32,
    pub ops: u64,
    pub avg_us: f64,
    pub stddev_us: Option<f64>,
    pub p50_us: f64,
    pub p95_us: f64,
    pub p99_us: f64,
    pub p999_us: f64,
    pub p9999_us: f64,
}

/// `TestResult::latency_source` values.
pub(super) const LAT_SOURCE_FASTEST_PASS: &str = "fastest_pass";
pub(super) const LAT_SOURCE_STEADY: &str = "fastest_pass_whole_run";

/// Outstanding I/Os as seen by MapIO (Little's law) under 0.9 x requested, over all workers: from the app's view
/// fewer than 90% of the requested requests were in flight. A sign the host side (MapIO, Windows, the CPU) held
/// requests back, not proof that the host limited the speed.
/// Failed requests were tolerated within the row's error budget (`TestSpec::error_budget`). Never a headline.
pub(super) const FLAG_ERRORS_TOLERATED: &str = "errors_tolerated";
pub(super) const FLAG_HOST_LIMITED: &str = "host_limited";
/// As `host_limited`, for at least one worker against its own qd (an even total can hide one starved worker).
pub(super) const FLAG_WORKER_HOST_LIMITED: &str = "worker_host_limited";
/// Windows pass-through row with more than one outstanding I/O (`nvme_passthrough::passthrough_not_overlapped`): the Windows path runs
/// one I/O at a time, so the queue depth the drive saw is not the one asked for. Contaminated: no rank, no delta, no compare.
/// `passthrough_issue` holds the measured overlap counts for the same row.
pub(super) const FLAG_PASSTHROUGH_NOT_OVERLAPPED: &str = "passthrough_not_overlapped";
/// Windows passthrough run at more than one request in flight: the SCSI pass-through path serializes these commands, so the
/// IOPS and latency are a limit of that path (see `nvme_passthrough::windows_serialized_note`), not of the drive or MapIO.
#[cfg(any(windows, test))]
pub(super) const FLAG_PASSTHROUGH_WINDOWS_SERIALIZED: &str = "passthrough_windows_serialized";
/// Outstanding I/Os not judged: per-entry stamping and flush tests count host time as device time; split-bytes
/// workers stop early.
pub(super) const FLAG_QD_NOT_EVALUATED: &str = "qd_not_evaluated";
/// A worker used more than 90% of one CPU (user + kernel over its wall time): host-limited.
pub(super) const FLAG_WORKER_CPU_OVER_90: &str = "worker_cpu_over_90";
/// A worker's CPU time could not be read.
pub(super) const FLAG_CPU_NOT_MEASURED: &str = "cpu_not_measured";
/// Measured passes more than 5% apart: (fastest - slowest) / fastest > 0.05.
pub(super) const FLAG_PASSES_APART: &str = "passes_over_5pct_apart";
/// Not one request completed in the measured window: the row has no result, and its zeros are not measurements.
pub(super) const FLAG_NO_IO_COMPLETED: &str = "no_io_completed";
/// Lean accounting counts requests and bytes only: the row's latency fields are empty, not zero.
pub(super) const FLAG_LATENCY_NOT_MEASURED: &str = "latency_not_measured";
/// The operating system's cache was in the path (`BenchConfig::unbuffered` off): reads can come from RAM and writes can end there.
pub(super) const FLAG_BUFFERED_IO: &str = "buffered_io";
/// Some percentiles have too few IOs (`too_few_ios`).
pub(super) const FLAG_TOO_FEW_IOS: &str = "too_few_ios";
/// l3_local had more workers than its L3 domain has logical CPUs, so workers shared CPUs.
pub(super) const FLAG_L3_OVERSUBSCRIBED: &str = "l3_oversubscribed";
/// TRIM in the mix on a row with reads: some reads hit blocks trimmed since their last write, so they read what the OS
/// gives for a deallocated range, not written data (`TrimMixRecord::reads_of_trimmed` has the count). A note, not an error.
/// The wait after an erase or TRIM ended without a quiet drive (time limit), or nothing could be read that would show work.
pub(super) const FLAG_DRIVE_NOT_QUIET: &str = "drive_not_quiet";
pub(super) const FLAG_READS_OF_TRIMMED: &str = "reads_of_trimmed_blocks";
/// A row that counts reads of trimmed blocks ran after a row that trimmed: holes left by earlier rows are not in its map,
/// so its count may be low.
pub(super) const FLAG_EARLIER_TRIMS_UNTRACKED: &str = "earlier_trims_untracked";
/// Another process held a handle on the test file before the pass (F2: a cached open creates a data section).
pub(super) const FLAG_CACHED_OPEN_SUSPECTED: &str = "cached_open_suspected";
/// Raw physical target: "exclusive" means no volumes were found on the disk at the start and nothing is held, not that no other handle is
/// open or that nothing can mount a volume on it during the run (`raw_target_held_offline` says when the disk was held offline).
pub(super) const FLAG_EXCLUSIVE_IS_LOCK_STATE: &str = "exclusive_is_lock_state";
/// Raw disk, read-only run on Windows: volumes on the disk were not checked (reading a mounted disk is allowed), so
/// Windows or other programs may have been using the disk during the test.
#[cfg(windows)]
pub(super) const FLAG_RAW_READ_VOLUMES_UNCHECKED: &str = "raw_read_volumes_unchecked";
/// Windows held the raw target offline for the whole run (the guard was live), so no volume could be mounted on it.
pub(super) const FLAG_RAW_TARGET_HELD_OFFLINE: &str = "raw_target_held_offline";
/// The disk was not offline when the run ended (it was online again, or no longer there): it may not have been held offline
/// for the whole run.
pub(super) const FLAG_RAW_TARGET_HOLD_LOST: &str = "raw_target_hold_lost";
/// The disk with this serial was at another disk number when the run ended, so MapIO did not touch it: it may well still be
/// offline (the run error says so; `disk_left_offline` is set on the run).
pub(super) const FLAG_RAW_TARGET_HOLD_MOVED: &str = "raw_target_hold_moved";
/// The run ended but the raw target could not be brought back online (it stays offline until Disk Management / `Set-Disk
/// -IsOffline $false`, or a restart of Windows: the offline is not persistent). Not a measurement problem: a note on the run.
pub(super) const FLAG_DISK_LEFT_OFFLINE: &str = "disk_left_offline";
/// Same, after a Format that may have changed the sector size and was not verified: nobody is to set the disk online.
pub(super) const FLAG_DISK_LEFT_OFFLINE_FORMAT: &str = "disk_left_offline_format";
/// The disk was online (or gone) at the end of a run that sent a Format or Sanitize: not a claim about the hold alone; MapIO's check decides.
pub(super) const FLAG_RAW_TARGET_HOLD_LOST_FORMAT: &str = "raw_target_hold_lost_format";
/// The same three, when the command that may have reached the drive was a Sanitize.
pub(super) const FLAG_RAW_TARGET_HOLD_LOST_SANITIZE: &str = "raw_target_hold_lost_sanitize";
pub(super) const FLAG_RAW_TARGET_HOLD_MOVED_SANITIZE: &str = "raw_target_hold_moved_sanitize";
pub(super) const FLAG_DISK_LEFT_OFFLINE_SANITIZE: &str = "disk_left_offline_sanitize";
/// The disk was at another disk number at the end and a Format may have changed it: do not set it online.
pub(super) const FLAG_RAW_TARGET_HOLD_MOVED_FORMAT: &str = "raw_target_hold_moved_format";
/// Linux: a worker's I/O could not be proven finished, so the coordinator kept its O_EXCL hold on the device (leaked on
/// purpose) rather than release it under a possibly still-busy kernel. Same name as in `benchValidity.ts`.
#[cfg(unix)]
pub(super) const FLAG_RAW_TARGET_HOLD_KEPT: &str = "raw_target_hold_kept";
/// Linux: io_uring could not be created for at least one worker, so its requests ran as blocking pread/pwrite (effective
/// queue depth 1 per thread, whatever was requested). Same name as in `benchValidity.ts`.
pub(super) const FLAG_ENGINE_FALLBACK: &str = "engine_fallback";
/// A replay row ended before its trace did (stopped, failed, or at a cap the user set): `result.replay` has the counts.
pub(super) const FLAG_REPLAY_TRUNCATED: &str = "replay_truncated";
/// The user stopped the run during this row: the row holds what was measured up to the stop (fewer passes, or a
/// shorter window than asked). Kept, never discarded; read it as partial.
pub(super) const FLAG_STOPPED_PARTIAL: &str = "stopped_partial";
/// The row ended on its time cap (or its byte cap) before it reached the floors it named (min_ops, min_bytes, or the window
/// seconds when a byte cap cut it): its window is shorter or its IO count lower than the protocol asks. A burst run keeps
/// such a row as invalid (never ranked) and marks the run partial (`runner::burst_partial_rows`); elsewhere it is a note.
pub(super) const FLAG_FLOOR_NOT_REACHED: &str = "floor_not_reached";
/// A time-only write row reached its runaway backstop (`TestSpec::max_bytes`, derived from the ramp's settled rate) and ended
/// there: the drive wrote far faster than its ramp.
pub(super) const FLAG_WRITE_BYTE_CAP: &str = "write_byte_cap_reached";
/// A burst write row's rate fell below the cliff share of its best rate for the confirm span (the fast cache gave out) and the
/// row ended there; `burst_run.actual.cache_cliff` has the bytes and the post-cache rate. The row is kept, never ranked as a clean
/// window, and the run is marked partial.
pub(super) const FLAG_CACHE_CLIFF_REACHED: &str = "cache_cliff_reached";
/// The cliff detector skipped at least one bin the host stalled (system CPU over the stall line). The row's rate is still a
/// drive reading; the flag says some bins were not counted toward a cliff.
pub(super) const FLAG_CLIFF_HOST_STALL_SKIPPED: &str = "cliff_host_stall_skipped";
/// A burst write row after a recovery idle ramped to a rate far below the earlier settled rate of its shape: the cache had not
/// come back, so it ran its minimum window only.
pub(super) const FLAG_NOT_RECOVERED: &str = "not_recovered";
/// A replay of an untimed trace (fio iolog v2): its requests run back to back, with no intended times, so latency is
/// the submit-to-completion time. The format is in `result.replay.format`.
pub(super) const FLAG_REPLAY_UNTIMED: &str = "replay_untimed";
/// The pass's 100 ms series could not be saved to a file (its folder and the fallback folders all failed), so the record
/// keeps only the in-memory series (`series_ms` points): `series_not_saved` says why. Totals, latency and the headline are unaffected. (Saved results
/// from before 2026-12-01 may carry the retired `timeline_clamped` flag, which the UI still names.)
pub(super) const FLAG_SERIES_NOT_SAVED: &str = "series_not_saved";
/// Something reached the live timeline after its part was drained. The horizon rule makes this impossible; the bytes are
/// counted in `series_tail_bytes`, never lost.
pub(super) const FLAG_SERIES_LATE: &str = "series_late";
/// A worker's I/O ring or port had to be closed without a completion for every request (Linux io_uring, or a Windows port
/// whose bounded drain ran out), so that worker's I/O buffers were leaked (never freed) to stay memory-safe. The results are unaffected; restart MapIO to get the memory back.
pub(super) const FLAG_BUFFERS_LEAKED: &str = "buffers_leaked";
/// Existing-file target: MapIO did not fill the file and cannot tell whether every byte of it was ever written. A
/// pre-sized or sparse file reads zeros without touching the flash, so reads can be far too fast (cold or unfilled
/// extents). Cleared only by the caller's `contents_known_valid`.
pub(super) const FLAG_EXISTING_FILL_UNVERIFIED: &str = "existing_file_fill_unverified";
/// Existing-file target: the file is sparse, compressed, or has fewer clusters allocated than its length, so part of it is
/// not on the drive at all.
pub(super) const FLAG_EXISTING_SPARSE: &str = "existing_file_sparse_or_compressed";
/// Existing-file target, Windows: the file's valid data length is shorter than its size, so the tail reads zeros without
/// touching the drive. Set whatever the caller declared.
pub(super) const FLAG_EXISTING_VALID_DATA_SHORT: &str = "existing_file_valid_data_short";
/// Existing-file target: the valid data length (Windows) or the unwritten-extent map (Linux) could not be read, so a
/// preallocated, never-written tail cannot be ruled out; the caller's word does not remove `existing_file_fill_unverified`.
pub(super) const FLAG_EXISTING_VDL_UNKNOWN: &str = "existing_file_valid_data_unknown";
/// Existing-file target: the file's size or write time changed during the run: another program wrote to it or replaced it.
pub(super) const FLAG_EXISTING_CHANGED: &str = "existing_file_changed_during_run";
/// The run's file was rewritten by a preconditioning pass (SPRandom) before this read test: what it read is what that pass
/// wrote, not what was there.
pub(super) const FLAG_PRECONDITIONED: &str = "file_preconditioned";

/// Per-worker summary kept when the full `workers` list is not saved (no warm-up): pinning, CPU share and
/// outstanding I/Os as seen by MapIO, rounded to 0.1, so the CPU and queue-depth flags stay traceable.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct WorkerBrief {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pinned: Option<Cpu>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub qd_device: Option<f64>,
}
impl WorkerBrief {
    pub(super) fn of(w: &WorkerInfo) -> WorkerBrief {
        let r = |v: f64| (v * 10.0).round() / 10.0;
        WorkerBrief { pinned: w.pinned, cpu_pct: w.cpu_pct.map(r), qd_device: w.qd_device.map(r) }
    }
}

/// One worker thread of one pass.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct WorkerInfo {
    /// Split-bytes rows: seconds from the measured-window start through this worker's final I/O completion.
    /// This is absent for time-bounded rows and workers with no measured completion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_io_completion_s: Option<f64>,
    /// The logical CPU it was pinned to; absent = not pinned.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pinned: Option<Cpu>,
    /// The NUMA node of the CPU it was pinned to, as the layout names it; absent when not pinned or not named.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub numa_node: Option<u16>,
    /// The performance class of the CPU it was pinned to (higher = performance cores); absent when not pinned.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub perf_class: Option<u32>,
    /// Logical CPUs it was seen on (sampled once per completion batch, or per request on the blocking path), and how often the CPU changed between samples.
    pub cpus: Vec<Cpu>,
    pub migrations: u64,
    /// The logical CPU it was last seen on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_cpu: Option<Cpu>,
    /// CPU time (GetThreadTimes) over the worker's run; absent if Windows refused.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kernel_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_pct: Option<f64>,
    /// Requested requests in flight, outstanding I/Os as seen by MapIO and host-held depth (see
    /// `TestResult::qd_device`).
    pub qd: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub qd_device: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub qd_host_held: Option<f64>,
    /// Measured requests.
    pub ops: u64,
    /// Initial state of its offset generator.
    pub seed: u64,
    /// CPU cycles the worker thread used, only with the `cycles` experiment switch. Windows: QueryThreadCycleTime
    /// (interrupt and DPC cycles not included). Linux x86_64: the thread's CPU time (CLOCK_THREAD_CPUTIME_ID) converted
    /// at the invariant TSC rate, so these are reference cycles, and kernel time the kernel charges to the thread counts.
    /// The two are close but not the same counter: compare them only within one platform.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cycles: Option<u64>,
    /// Flushes this worker issued (one per flushed write, or one per `fsync_every` writes); counts the flushes of
    /// requests that completed outside the window as well.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub flushes: u64,
    /// Format 2: this worker's measured bytes and its speed over the measured window (bytes per second, the unit of
    /// `TestResult::mbps`).
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub bytes_r: u64,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub bytes_w: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mbps: Option<f64>,
    /// Format 2: this worker's latency (count, mean, max, stddev, percentiles from its 64-per-octave histogram, kept
    /// sparse in `hist64`). None on a lean row (no latency) or for a worker with no measured request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lat: Option<LatDetail>,
    /// CPU time of the worker thread in nanoseconds (CLOCK_THREAD_CPUTIME_ID / GetThreadTimes). Never the same unit as
    /// `cycles`; both may be present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_cpu_ns: Option<u64>,
}

/// One pass of a test, kept whole so a slow or stalled pass can be looked at later.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct PassDetail {
    #[serde(flatten)]
    pub v3: crate::bench_schema::V3Telemetry,
    pub warmup: bool,
    pub start_ms: u64,
    pub end_ms: u64,
    pub secs: f64,
    pub mbps: f64,
    pub iops: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pressure: Option<PressureMetrics>,
    /// Stable latency origin labels: "intended_time" or "submit_time".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_basis: Option<String>,
    /// Measured bytes (completions inside the timed window).
    pub bytes_r: u64,
    pub bytes_w: u64,
    /// Every successful request of the pass, including ramp-up and completions drained after the clock stopped.
    pub traffic_r: u64,
    pub traffic_w: u64,
    pub ops_r: u64,
    pub ops_w: u64,
    pub lat_avg_us: f64,
    pub p50_us: f64,
    pub p99_us: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p999_us: Option<f64>,
    pub p9999_us: f64,
    pub p99999_us: f64,
    pub max_us: f64,
    pub slowest_pct: Option<f64>,
    /// Throughput, bytes per second, one point per `series_ms` (each point is the average of that many ms of 100 ms
    /// bins; every point of the pass is kept, none dropped).
    pub series: Vec<f64>,
    pub series_ms: u64,
    /// As `TestResult::series_tail_bytes` / `series_last_ms`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub series_tail_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub series_last_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub qd_device: Option<f64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub workers: Vec<WorkerInfo>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sys_cpu_pct: Vec<Option<f32>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub flags: Vec<String>,
    /// 5.9 per pass: this pass's G2 drop and level changes, so a drop in a pass that is not the headline one
    /// is kept.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_drop: Option<super::changepoint::Changepoint>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub changepoints: Vec<super::changepoint::Changepoint>,
    /// Format 2: this pass's full latency (count, mean, max, stddev, every percentile, 8-per-octave `hist` and sparse
    /// `hist64`), its read/write split on mixed rows, its slat/clat and submit-time histograms, its requests per kept point
    /// (summed over the same bins as `series`), and its series file (every 100 ms bin and every second's latency).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lat: Option<LatDetail>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lat_r: Option<LatDetail>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lat_w: Option<LatDetail>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hist_r: Vec<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hist_w: Vec<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slat: Option<LatDetail>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clat: Option<LatDetail>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub submit_hist: Vec<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub series_ops: Vec<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub series_file: Option<String>,
    /// The folder of `series_file` when it is not the run's telemetry folder (see `TestResult::series_file_dir`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub series_file_dir: Option<String>,
    /// Burst protocol rows: what this pass's ramp and window did (the plan is on the row's `burst_run`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub burst_actual: Option<BurstActual>,
}

/// Accounting for a paced pass. `arrivals_scheduled` is the due-instant count in the measured window;
/// `arrivals_attempted` counts backend calls and `arrivals_issued` counts accepted calls. Arrival outcome and latency
/// fields follow that scheduled-due cohort, including completions drained after stop. `completions` and `achieved_iops`
/// remain scoped to the pass's completion-time throughput window. `unserved` includes due arrivals skipped while QD was
/// full. Latency-budget compliance uses every scheduled arrival as its denominator.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct PressureMetrics {
    pub offered_iops: u64,
    pub arrivals_scheduled: u64,
    /// Submission attempts for arrivals due inside the pass window, whether the backend accepted or refused them.
    pub arrivals_attempted: u64,
    /// Attempts accepted by the backend for arrivals in the due-time cohort. This is not a completed-I/O count.
    pub arrivals_issued: u64,
    /// Successful completions of arrivals due in this pass window, including completions drained after stop.
    pub arrival_completions: u64,
    /// Latencies for the scheduled-arrival cohort, measured from due time to completion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arrival_latency: Option<LatDetail>,
    /// Successful completions stamped inside the pass throughput window (`ops_r + ops_w`).
    pub completions: u64,
    /// Failed attempts or completions for arrivals in the due-time cohort.
    pub failures: u64,
    /// Attempts initiated after their due time, among arrivals in the due-time cohort.
    pub late: u64,
    /// Due-time cohort arrivals that had no attempt by stop.
    pub unserved: u64,
    /// Successful completions per second in the completion-time throughput window.
    pub achieved_iops: f64,
    pub latency_basis: String,
}

impl PressureMetrics {
    /// Fraction of all due arrivals that completed within a caller-selected latency budget. The denominator is always
    /// the scheduled arrival count, so failures and unserved arrivals cannot improve the score by disappearing.
    pub fn latency_budget_fraction(&self, completions_within_budget: u64) -> Option<f64> {
        (self.arrivals_scheduled > 0).then(|| completions_within_budget.min(self.arrival_completions).min(self.arrivals_scheduled) as f64 / self.arrivals_scheduled as f64)
    }
}

impl PassDetail {
    pub(super) fn of(r: &TestResult, warmup: bool) -> Self {
        // Every point is kept (no decimation): the pass's series is saved whole, one point per 100 ms bin (k = 1).
        let k = 1usize;
        let series = r.series.to_vec();
        let base_ms = r.series_ms.unwrap_or(1000 / BINS_PER_S);
        let series_ops = r.series_ops.chunks(k).map(|c| c.iter().sum()).collect();
        let lat = LatDetail::of_result(r);
        PassDetail {
            v3: Default::default(),
            warmup,
            start_ms: r.start_ms.unwrap_or(0),
            end_ms: r.end_ms.unwrap_or(0),
            secs: r.secs,
            mbps: r.mbps,
            iops: r.iops,
            pressure: r.pressure.clone(),
            latency_basis: r.pressure.as_ref().map(|p| p.latency_basis.clone()),
            bytes_r: r.bytes_r,
            bytes_w: r.bytes_w,
            traffic_r: r.traffic_r,
            traffic_w: r.traffic_w,
            ops_r: r.ops_r,
            ops_w: r.ops_w,
            lat_avg_us: r.lat_avg_us,
            p50_us: r.p50_us,
            p99_us: r.p99_us,
            p999_us: lat.as_ref().map(|lat| lat.p999_us),
            p9999_us: r.p9999_us,
            p99999_us: r.p99999_us,
            max_us: r.max_us,
            slowest_pct: r.slowest_pct,
            series,
            series_ms: k as u64 * base_ms,
            series_tail_bytes: r.series_tail_bytes,
            series_last_ms: r.series_last_ms,
            qd_device: r.qd_device,
            workers: r.workers.clone(),
            sys_cpu_pct: r.sys_cpu_pct.clone(),
            flags: r.flags.clone(),
            cache_drop: r.cache_drop.clone(),
            changepoints: r.changepoints.clone(),
            lat,
            lat_r: r.lat_r.clone(),
            lat_w: r.lat_w.clone(),
            hist_r: r.hist_r.clone(),
            hist_w: r.hist_w.clone(),
            slat: r.slat.clone(),
            clat: r.clat.clone(),
            submit_hist: r.submit_hist.clone(),
            series_ops,
            series_file: r.series_file.clone(),
            series_file_dir: r.series_file_dir.clone(),
            burst_actual: r.burst_run.as_ref().map(|b| b.actual.clone()),
        }
    }
}

impl LatDetail {
    pub(super) fn of_hist(hist: &[u64], sum_us: f64, max_us: f64) -> Option<LatDetail> {
        let ops: u64 = hist.iter().sum();
        if ops == 0 { return None; }
        Some(LatDetail {
            ops,
            avg_us: sum_us / ops as f64,
            max_us,
            stddev_us: None,
            p50_us: super::stats::pct(hist, 0.50),
            p95_us: super::stats::pct(hist, 0.95),
            p99_us: super::stats::pct(hist, 0.99),
            p999_us: super::stats::pct(hist, 0.999),
            p9999_us: super::stats::pct(hist, 0.9999),
            p99999_us: super::stats::pct(hist, 0.99999),
            p999999_us: super::stats::pct(hist, 0.999999),
            hist: super::stats::coarse_hist(hist),
            hist64: hist.iter().enumerate().filter(|(_, count)| **count > 0).map(|(i, count)| (i as u32, *count)).collect(),
        })
    }

    /// The whole-result latency of one pass's result (its `hist`, `hist64` and percentiles). None when the pass measured
    /// no latency (a lean row, or no request).
    pub(super) fn of_result(r: &TestResult) -> Option<LatDetail> {
        let ops = r.ops_r + r.ops_w;
        if ops == 0 || (r.hist.iter().all(|v| *v == 0) && r.hist64.is_empty()) {
            return None;
        }
        Some(LatDetail {
            ops,
            avg_us: r.lat_avg_us,
            max_us: r.max_us,
            stddev_us: r.lat_stddev_us,
            p50_us: r.p50_us,
            p95_us: r.p95_us,
            p99_us: r.p99_us,
            p999_us: r.p999_us,
            p9999_us: r.p9999_us,
            p99999_us: r.p99999_us,
            p999999_us: r.p999999_us,
            hist: r.hist.clone(),
            hist64: r.hist64.clone(),
        })
    }
    /// From a 64-per-octave histogram with its latency sum, max and Welford state (count, mean, m2). `keep64` keeps the
    /// sparse fine histogram; `keep8` the 8-per-octave view. None when the histogram is empty.
    pub(super) fn from_fine(fine: &[u64], sum_us: f64, max_us: f64, welford: (u64, f64, f64), keep8: bool, keep64: bool) -> Option<LatDetail> {
        let n: u64 = fine.iter().sum();
        if n == 0 {
            return None;
        }
        Some(LatDetail {
            ops: n,
            avg_us: sum_us / n as f64,
            max_us,
            stddev_us: (welford.0 >= 2).then(|| (welford.2 / (welford.0 - 1) as f64).sqrt()),
            p50_us: super::stats::pct(fine, 0.50),
            p95_us: super::stats::pct(fine, 0.95),
            p99_us: super::stats::pct(fine, 0.99),
            p999_us: super::stats::pct(fine, 0.999),
            p9999_us: super::stats::pct(fine, 0.9999),
            p99999_us: super::stats::pct(fine, 0.99999),
            p999999_us: super::stats::pct(fine, 0.999999),
            hist: if keep8 { super::stats::coarse_hist(fine) } else { Vec::new() },
            hist64: if keep64 { fine.iter().enumerate().filter(|(_, v)| **v > 0).map(|(i, v)| (i as u32, *v)).collect() } else { Vec::new() },
        })
    }
    /// From an 8-per-octave histogram (slat/clat), with the count, sum and max kept beside it. None when empty.
    pub(super) fn from_coarse(coarse: &[u64], ops: u64, sum_us: f64, max_us: f64) -> Option<LatDetail> {
        let n: u64 = coarse.iter().sum();
        if n == 0 || ops == 0 {
            return None;
        }
        let p = |q| super::stats::pct_coarse(coarse, q);
        Some(LatDetail { ops, avg_us: sum_us / ops as f64, max_us, stddev_us: None, p50_us: p(0.50), p95_us: p(0.95), p99_us: p(0.99), p999_us: p(0.999), p9999_us: p(0.9999), p99999_us: p(0.99999), p999999_us: p(0.999999), hist: coarse.to_vec(), hist64: Vec::new() })
    }
}

#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct BenchRun {
    /// 3 for runs recorded by this version, 0 for runs saved before schema v3.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub schema_version: u32,
    /// True for runs migrated from the old `bench.json` (192-bin histograms, decimated series): no fine-bin zoom.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub legacy_downsampled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smart_before: Option<crate::bench_schema::SmartSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smart_after: Option<crate::bench_schema::SmartSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_engine: Option<serde_json::Value>,
    /// The result format this record was saved in (`RESULT_FORMAT_VERSION`); records saved before the field existed read
    /// as `LEGACY_FORMAT_VERSION` (1).
    #[serde(default = "legacy_format_version")]
    pub format_version: u32,
    /// Read-only drive snapshot taken before the first pass (format 2). Errors inside it are text; absent when not taken.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe_start: Option<crate::bench::probe_record::ProbeSnapshot>,
    /// The same snapshot taken after the last pass (or when the run ended early).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe_end: Option<crate::bench::probe_record::ProbeSnapshot>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub manifest: Option<crate::manifest::Manifest>,
    pub id: u64,
    /// Crash-safe run lifecycle, independent of row validity and the legacy display `status`.
    #[serde(default)]
    pub durable_outcome: super::DurableOutcome,
    /// Append-only journal path, when durable journaling was available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub journal_file: Option<String>,
    /// Most recent durable checkpoint age when this snapshot was made, milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_durable_age_ms: Option<u64>,
    /// Journal storage error; does not alter measurement validity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_fault: Option<String>,
    /// Synthetic fixture record; never a disk measurement and kept visibly labeled in history.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub fixture_only: bool,
    pub label: String,
    /// Workload category the run was started under, copied from `BenchConfig::category`. None on runs saved before
    /// categories (the UI then falls back to the label).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    /// Ephemeral group identifiers. These are comparison hints, never authorization.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell: Option<crate::cell::RunIdentity>,
    pub headline_policy: HeadlinePolicy,
    pub drive: String,
    pub when: u64,
    pub size_mb: u64,
    pub secs: u64,
    /// The settings that shape the numbers, so a saved run says how it was measured. `unbuffered` and
    /// `write_through` are always saved (compare.ps1 reads `write_through`); the pass layout is saved only when it
    /// differs from the defaults, so an app run with the default layout gains no keys: `warmup` when on, `gap_ms`
    /// when not 300, `pass_gap_ms` when set apart from `gap_ms`. Gaps are the clamped values really used.
    pub unbuffered: bool,
    pub write_through: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub warmup: bool,
    #[serde(skip_serializing_if = "is_default_gap")]
    pub gap_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pass_gap_ms: Option<u64>,
    /// A SNIA PTS 2.0.2 run's rounds, tracking variables, steady-state verdict and every departure from the standard.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pts: Option<crate::pts::PtsReport>,
    /// More settings, saved only when not at their defaults (so `compare_runs` can tell a default from "not
    /// recorded"): measured passes per test (`repeat`, default 1), write pattern ("random"), pinning ("none") and its
    /// start CPU (0), the blocking Q1 path and per-entry stamping (off).
    #[serde(skip_serializing_if = "is_one")]
    pub repeat: u32,
    /// Selected engine registry key. `None` is the original native OS default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub io_engine: Option<String>,
    #[serde(skip_serializing_if = "is_random")]
    pub pattern: String,
    pub affinity: Affinity,
    #[serde(skip_serializing_if = "is_zero_u32")]
    pub affinity_start: u32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub affinity_list: Vec<u32>,
    /// Buffer NUMA placement as set ("local", "node:N"); absent = none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub numa: Option<String>,
    /// Large pages were asked for (the applied placement is in each result's `buffer_placement`).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub large_pages: bool,
    /// Buffer separation was asked for.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub separate_buffers: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub sync_q1: bool,
    /// Live tracking was on while this ran (the default is paused); results may be lower than a quiet run.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub tracking_active: bool,
    /// The multi-drive run this result belongs to, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<BenchGroup>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub per_entry_stamp: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub sprandom: bool,
    /// Experiment switches, saved only when one is on.
    #[serde(skip_serializing_if = "is_default_tuning")]
    pub tuning: Tuning,
    /// Measurement context: MapIO version (Cargo), Windows version (major.minor.build.UBR), and the drive's model,
    /// reported product revision (the firmware revision on NVMe; on other buses whatever the device reports), bus and
    /// serial hash (first 12 hex digits of SHA-256), each "unavailable" when not reported or when the letter is on no
    /// single physical disk (RAM disk). The drive fields are absent when the run was refused before the drive was
    /// looked at. Runs saved before these fields existed have none of them (`compare_runs`: "not recorded").
    #[serde(skip_serializing_if = "String::is_empty")]
    pub app_version: String,
    /// How split-bytes timing ends. Missing on older runs means comparisons cannot assume the same clock boundary.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub timing_basis: String,
    /// The reviewer method the run copied (`bench::method`, e.g. "cdm-8.0.4"); empty = MapIO's own method. Runs saved
    /// before this field existed have none, which `compare_runs` reads as "not recorded".
    #[serde(skip_serializing_if = "String::is_empty")]
    pub method: String,
    /// The run used the burst protocol (`BenchConfig::burst_protocol`). Written only when true; absent reads as false.
    #[serde(default, skip_serializing_if = "super::spec::is_false")]
    pub burst_protocol: bool,
    /// Cells (drive map) or rows (ATTO) skipped because their block is smaller than, or not a multiple of, the logical sector, each with its reason.
    /// Absent when none was skipped; runs saved before this field existed read as none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped_cells: Vec<String>,
    /// Drive map: the cell order rotated between repeats (`BenchConfig::drive_map_rotate`). Absent when off; runs saved before
    /// this field read as off. With the repeat index on each row (`TestSpec::drive_map_repeat`) it gives the order each repeat ran.
    #[serde(default, skip_serializing_if = "super::spec::is_false")]
    pub drive_map_rotate: bool,
    /// Burst protocol: the rows that ended below an I/O, byte or window floor they named (flag `floor_not_reached`). They are
    /// kept, invalid and never ranked, and the run goes on; any entry marks the whole run partial. Absent when none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub partial_rows: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub os_build: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drive_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drive_revision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drive_bus: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drive_serial_hash: Option<String>,
    /// Bytes written during the initial file preparation.
    pub prepare_bytes_w: u64,
    pub total_bytes_r: u64,
    pub total_bytes_w: u64,
    /// Some worker's I/O buffers were kept (never freed) because its requests could not be proven finished (a Linux ring
    /// closed without a completion for every request, or a Windows port whose bounded cancel-and-drain ran out), or a
    /// worker crashed. Results are unaffected; restart MapIO to get the memory back. Carried on every run record, including
    /// failed and stopped ones, whose own error text only names it for a failure; the UI reads this field.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub buffers_leaked: bool,
    /// The run held a raw target offline and could not bring it back online: it stays offline until the user sets it online
    /// or MapIO starts again. A run with this set is kept even with no rows, and the UI and CLI say so.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disk_left_offline: bool,
    /// With `disk_left_offline`: the disk is held after a Format that may have changed its sector size and was not verified. The UI
    /// then says do not set it online, never the Disk Management instruction.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disk_hold_format: bool,
    /// With `disk_left_offline`: the command was a Sanitize (the UI then says Sanitize, never Format).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disk_hold_sanitize: bool,
    /// An SPRandom pass rewrote the test file before the tests (the read rows carry `file_preconditioned`).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub preconditioned: bool,
    /// Settings the caller did not send to the engine, with the reasons (see `BenchConfig::not_applied`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub not_applied: Vec<String>,
    /// The run's error log: every failed request, one JSON line each (`error_log.rs`). Absent when none failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_log: Option<ErrorLogRef>,
    /// drive telemetry was on for this run (one NVMe log read per second during every row).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub drive_telemetry: bool,
    /// Every telemetry series file this run wrote, in its telemetry folder, including rows that were stopped or failed
    /// and so have no result of their own. Series files are never deleted by MapIO (logging is never capped).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub telemetry_files: Vec<String>,
    /// Phase steps of the run, in row order (`step_kind` sprandom, trim or idle). Absent when the run had no phase step.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub phase_steps: Vec<PhaseStepRecord>,
    /// Every wait for a quiet drive after an erase or a TRIM step, in order: how long, why the run went on, what was seen.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub idle_waits: Vec<super::idle_wait::IdleWait>,
    /// The run's rows in order with each row's step kind. Written only when the run has a phase step (legacy records unchanged).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub row_plan: Vec<PlannedRow>,
    /// Format 2: every 100 ms series file (`.bins.jsonl`) this run wrote, in its telemetry folder, in the order they were
    /// opened: every pass of every row, warm-up and non-headline passes, retests, and rows that were stopped or failed
    /// (their names carry the row name). Never deleted by MapIO.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub series_files: Vec<String>,
    pub status: String,
    /// Why a failed run failed; None otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub results: Vec<TestResult>,
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Traffic {
    pub(super) read: u64,
    pub(super) written: u64,
    pub(super) prepared: u64,
    /// A worker (or the preconditioning) had to leak its I/O memory, or crashed: it could not prove its requests done.
    pub(super) leaked: bool,
    /// Wall clock (ms) when a share that wrote bytes was last merged in: the end of the run's last write so far. 0 = none yet.
    pub(super) last_write_ms: u64,
}
impl Traffic {
    pub(super) fn add(&mut self, read: bool, bytes: u64) {
        if read { self.read += bytes; } else { self.written += bytes; }
    }
    pub(super) fn merge(&mut self, other: Self) {
        self.read += other.read;
        self.written += other.written;
        self.prepared += other.prepared;
        self.leaked |= other.leaked;
        if other.written > 0 || other.prepared > 0 {
            self.last_write_ms = self.last_write_ms.max(other.last_write_ms).max(super::runner::now_ms());
        }
    }
}

pub(super) struct WorkerTraffic {
    pub(super) local: Traffic,
    pub(super) total: Arc<std::sync::Mutex<Traffic>>,
}
impl Drop for WorkerTraffic {
    fn drop(&mut self) {
        let mut total = self.total.lock().unwrap_or_else(|e| e.into_inner());
        total.merge(self.local);
    }
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BenchPhase { Quiet, Prepare, Precondition, Warmup, Measurement, Retest, Cleanup }

#[derive(Serialize, Clone, Debug)]
#[serde(tag = "kind")]
#[allow(clippy::large_enum_variant)] // boxing the large variant is a design change, left for its own change
pub enum BenchEvent {
    /// Marks synthetic progress that never accesses a storage target.
    FixtureOnly,
    /// Informational benchmark phase.
    Phase { phase: BenchPhase },
    /// One pass of a row starts; the warm-up flag identifies discarded passes.
    Pass { index: usize, pass: u32, passes: u32, warmup: bool, secs: u64 },
    /// Phase within a running row, separate from run-wide benchmark phases.
    RowPhase { index: usize, phase: String },
    /// Elapsed time reported while an external benchmark process is still running; this is not measured I/O throughput.
    ExternalProgress { index: usize, elapsed_s: u64 },
    Prepare { pct: f64 },
    /// The run is about to prepare its target: a `status: "running"` snapshot, so history can keep the run from here on
    /// (a crash then leaves a `crashed` run with every test finished so far, not nothing).
    Begin { run: BenchRun },
    Idle { index: usize, total: usize, name: String, remaining_s: u64, total_s: u64 },
    Start { index: usize, total: usize, name: String },
    /// One 100 ms sample of the running test.
    Tick { index: usize, t: f64, bps: f64, iops: f64 },
    /// one second of drive telemetry of the running row (sent from the sampler thread).
    Telemetry { index: usize, sample: super::telemetry::Sample },
    Result { index: usize, result: TestResult },
    Done { run: BenchRun },
    Failed { error: String, run: BenchRun },
    Stopped { run: BenchRun },
    /// An event of one drive in a multi-drive run.
    Group { index: usize, count: usize, drive: String, event: Box<BenchEvent> },
}

/// One difference between two saved runs that can make their numbers not comparable.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct RunDiff {
    /// The saved key ("write_through", "drive_revision", ...).
    pub field: String,
    /// "setting", "drive", "app" or "os".
    pub kind: &'static str,
    /// The two values; null = not recorded in that run (saved before the field existed).
    pub a: serde_json::Value,
    pub b: serde_json::Value,
}

/// Saved keys `compare_runs` checks, with their kind.
pub(super) const TIMING_BASIS: &str = "last_completion";

pub(super) const COMPARED: [(&str, &str); 33] = [
    ("drive", "setting"), ("size_mb", "setting"), ("secs", "setting"), ("unbuffered", "setting"), ("write_through", "setting"),
    ("warmup", "setting"), ("gap_ms", "setting"), ("pass_gap_ms", "setting"), ("repeat", "setting"), ("io_engine", "setting"), ("headline_policy", "setting"), ("pattern", "setting"),
    ("affinity", "setting"), ("affinity_start", "setting"), ("affinity_list", "setting"), ("numa", "setting"), ("large_pages", "setting"), ("separate_buffers", "setting"), ("sync_q1", "setting"), ("per_entry_stamp", "setting"),
    ("tuning", "setting"), ("seed", "setting"), ("sprandom", "setting"), ("drive_telemetry", "setting"), ("timing_basis", "setting"), ("method", "setting"), ("burst_protocol", "setting"),
    ("drive_model", "drive"), ("drive_revision", "drive"), ("drive_bus", "drive"), ("drive_serial_hash", "drive"), ("app_version", "app"), ("os_build", "os"),
];

/// Flags every difference between two saved runs (raw history JSON, old or new) in the settings, the drive's
/// identity (serial hash included), the MapIO version and the Windows version. A field absent from a run saved by this
/// version means its default (absent fields are skipped at their defaults). Runs saved by 268ccc7..fe600a5 (they have
/// `write_through` but no `app_version`) already skipped `warmup`, `gap_ms` and `pass_gap_ms` at their defaults, so
/// those read as the defaults too; the fields those versions did not save at all, and every field of a run older than
/// that, read as "not recorded" (null). A field recorded in one run and not the other is flagged; one recorded in
/// neither is not.
pub fn compare_runs(a: &serde_json::Value, b: &serde_json::Value) -> Vec<RunDiff> {
    use serde_json::{json, Value};
    let resolve = |r: &Value, key: &str| -> Value {
        if let Some(v) = r.get(key) {
            return v.clone();
        }
        if key == "headline_policy" { return json!("peak"); }
        if r.get("app_version").is_none() {
            let skip_era = r.get("write_through").is_some();
            return match key {
                "warmup" if skip_era => json!(false),
                "gap_ms" if skip_era => json!(default_gap()),
                "pass_gap_ms" if skip_era => r.get("gap_ms").cloned().unwrap_or(json!(default_gap())),
                _ => Value::Null,
            };
        }
        match key {
            "warmup" | "sync_q1" | "per_entry_stamp" | "sprandom" | "burst_protocol" => json!(false),
            "gap_ms" => json!(default_gap()),
            "pass_gap_ms" => r.get("gap_ms").cloned().unwrap_or(json!(default_gap())),
            "repeat" => json!(1),
            "pattern" => json!("random"),
            "affinity" => json!("none"),
            "affinity_start" => json!(0),
            "affinity_list" => json!([]),
            "numa" => json!("none"),
            "large_pages" | "separate_buffers" => json!(false),
            "tuning" => serde_json::to_value(Tuning::default()).unwrap_or(Value::Null),
            _ => Value::Null,
        }
    };
    let mut diffs: Vec<RunDiff> = COMPARED
        .iter()
        .filter_map(|&(k, kind)| {
            let (va, vb) = (resolve(a, k), resolve(b, k));
            if va == vb {
                None
            } else {
                Some(RunDiff { field: k.to_string(), kind, a: va, b: vb })
            }
        })
        .collect();
    for (field, kind) in [
        ("target_kind", "setting"), ("target_mode", "setting"), ("contents_known_valid", "setting"), ("fs_type", "setting"), ("logical_sector", "drive"),
        ("physical_sector", "drive"), ("link_negotiated", "drive"), ("link_capable", "drive"),
        ("driver", "drive"), ("power_plan", "setting"), ("engine", "setting"), ("firmware", "drive"),
    ] {
        let value = |r: &Value| r.get("manifest").and_then(|m| m.get(field)).and_then(|v| v.get("value")).cloned().unwrap_or(Value::Null);
        let (va, vb) = (value(a), value(b));
        if va != vb || (va.is_null() && vb.is_null()) {
            diffs.push(RunDiff { field: format!("manifest.{field}"), kind, a: va, b: vb });
        }
    }
    // Existing-file runs: a different file, a different size or a changed write time is a different measurement. Reported only
    // when they differ (created-file runs leave them unknown on both sides, which is not a difference).
    // The same holds for the driver's versions and filters. The system build is compared from the run record itself.
    for (field, kind) in [("target_path_hash", "setting"), ("target_size_bytes", "setting"), ("target_mtime_ms", "setting"), ("driver_version", "drive"), ("filters", "drive")] {
        let value = |r: &Value| r.get("manifest").and_then(|m| m.get(field)).and_then(|v| v.get("value")).cloned().unwrap_or(Value::Null);
        let (va, vb) = (value(a), value(b));
        if va != vb {
            diffs.push(RunDiff { field: format!("manifest.{field}"), kind, a: va, b: vb });
        }
    }
    diffs
}

/// Whether a run record belongs in history: every completed run, and a stopped or failed one only
/// when it moved data, produced a result or wrote a drive telemetry series file (a refused target leaves nothing worth keeping).
pub fn worth_saving(run: &BenchRun) -> bool {
    run.status == "completed" || run.disk_left_offline || run.total_bytes_r > 0 || run.total_bytes_w > 0 || !run.results.is_empty() || !run.telemetry_files.is_empty()
}

#[cfg(test)]
mod steady_rule_tests {
    use super::*;

    #[test]
    fn strict_rule_is_preserved_in_the_result_record() {
        let rule = "metric=mbps; round_seconds=360; required_consecutive_rounds=5; range_pct_max=2; linear_trend_pct_max=1; cutoff_seconds=10800";
        let result = TestResult { steady_rule: Some(rule.into()), ..Default::default() };
        let encoded = serde_json::to_string(&result).unwrap();
        let decoded: TestResult = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded.steady_rule.as_deref(), Some(rule));
        let legacy: TestResult = serde_json::from_str(r#"{"name":"legacy"}"#).unwrap();
        assert_eq!(legacy.steady_rule, None, "older results load without inventing a rule");
    }
}
