use super::*;

pub(super) fn one() -> u32 {
    1
}
pub(super) fn default_gap() -> u64 {
    300
}
pub(super) fn is_default_gap(v: &u64) -> bool {
    *v == default_gap()
}
pub(super) fn is_one(v: &u32) -> bool {
    *v == 1
}
pub(super) fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}
pub(super) fn is_random(v: &str) -> bool {
    v == "random" || v.is_empty()
}
pub(super) fn at_most_one<T>(v: &[T]) -> bool {
    v.len() <= 1
}
pub(super) fn yes() -> bool {
    true
}
pub(super) fn random_pattern() -> String {
    "random".into()
}

/// One independent stream inside a multi-stream row (`TestSpec::streams`, 5e).
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct StreamSpec {
    /// Decimal MB/s shared by this stream's workers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate_mbps: Option<f64>,
    pub name: String,
    pub bs: u64,
    pub qd: u32,
    pub threads: u32,
    pub seq: bool,
    pub read_pct: u32,
}

#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
pub struct TestSpec {
    pub name: String,
    pub bs: u64,       // block size, bytes (multiple of 4096)
    pub qd: u32,       // requests in flight per thread
    /// Threads (CrystalDiskMark's T). Requests in flight = qd x threads.
    #[serde(default = "one")]
    pub threads: u32,
    pub seq: bool,     // sequential or random
    pub read_pct: u32, // 0..=100
    /// Minimum seconds (default: the run's seconds per test).
    #[serde(default)]
    pub secs: Option<u64>,
    /// Warm-up seconds before measuring starts.
    #[serde(default)]
    pub ramp: Option<u64>,
    /// Keep going until this many requests were measured (tail percentiles), bounded by `cap`.
    #[serde(default)]
    pub min_ops: Option<u64>,
    /// Keep going until this many bytes moved (a fill pass), bounded by `cap`.
    #[serde(default)]
    pub min_bytes: Option<u64>,
    /// Most bytes the measured window may move: the row ends there, flagged `write_byte_cap_reached`. Set by the burst
    /// protocol on write rows (their plan comes from a read rate, so it is an estimate); no user key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<u64>,
    /// Longest the ramp may run, seconds. With it set the ramp is `ramp` seconds at least and then runs until the rate
    /// settles, never past this (the burst protocol's settle-driven ramp). Without it the ramp is exactly `ramp` seconds.
    /// Set by the burst planner; no user key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ramp_cap_secs: Option<u64>,
    /// The burst plan this row runs under, copied onto its result row (`TestResult::burst_run`). Set by the burst planner; no
    /// user key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub burst_plan: Option<super::result::BurstPlanned>,
    /// Drive map: the repeat this row belongs to, 0-based (repeat 0 is the first pass). Set by the drive map planner and
    /// copied into the run record's test spec; no user key. None for every other method.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drive_map_repeat: Option<u32>,
    /// The burst settings this row runs under (`BenchConfig::burst_settings`), copied on by the planner so the run reads the
    /// fields. Set by the planner; no user key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub burst_settings: Option<super::burst_protocol::BurstSettings>,
    /// The earlier settled write rate (bytes per second) of this row's shape, set by the runner on a write row that follows a
    /// recovery idle, so the row's ramp can be judged `not_recovered`. Set by the runner; no user key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_ref_bps: Option<f64>,
    /// Longest the test may run when it has to wait for min_ops / min_bytes / steady state.
    #[serde(default)]
    pub cap: Option<u64>,
    /// Steady-state gate: round length in seconds. Runs until five rounds agree, or `cap`.
    #[serde(default)]
    pub steady: Option<u64>,
    /// What the steady-state verdict and stop rule read (build list 17): one of `STEADY_METRICS`. None = MB/s, the
    /// rule as it was. Needs `steady`; the latency choices need latency accounting (`Stats::Full`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steady_metric: Option<String>,
    /// A conditioning pass: shown, but left out of the curves.
    #[serde(default)]
    pub pre: bool,
    /// Idle pause in seconds before this test begins (overrides `gap_ms`; 0 = start immediately).
    #[serde(default)]
    pub delay_s: Option<u64>,
    /// Call FlushFileBuffers after every write (database sync log-write pattern).
    #[serde(default)]
    pub flush: bool,
    /// Split `min_bytes` evenly across threads (AI checkpoint save/restore); finishes when the slowest worker finishes.
    #[serde(default)]
    pub split_bytes: bool,
    /// Active range start offset in MiB (default 0).
    #[serde(default)]
    pub offset_mb: Option<u64>,
    /// Active range length in MiB (default: remainder of test file).
    #[serde(default)]
    pub range_mb: Option<u64>,
    /// Offset alignment in bytes (fio `blockalign`, default = `bs`).
    #[serde(default)]
    pub align: Option<u64>,
    /// Random offset distribution: "uniform" (default), "zipf:<theta>", "pareto:<h>", "normal:<sigma>".
    #[serde(default)]
    pub dist: Option<String>,
    /// No-repeat random map (bijective permutation over active slots; legacy JSON alias `norandommap`).
    #[serde(default, alias = "norandommap")]
    pub no_repeat: bool,
    /// IOPS cap across all threads (paced from intended issue time).
    #[serde(default)]
    pub rate_iops: Option<u64>,
    /// fio's `disable_slat=1`: skip the clock read the submit path takes when the OS accepts a request, so each request
    /// costs one clock read fewer. The row then reports no slat/clat split (`slat_avg_us` and `clat_avg_us` stay None);
    /// total latency is unchanged. Off by default (the split is measured).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disable_slat: bool,
    /// Arrival pattern of the rate cap: "fixed" (default, one request per 1/rate) or "poisson" (exponential gaps with the
    /// same mean, fio rate_process=poisson). Poisson needs a rate cap; `check_knobs` refuses it without one.
    #[serde(default)]
    pub arrival: Option<String>,
    /// The engine a profile row asks for by name ("dstorage"). Rows run on MapIO's own engines; what ran is recorded on
    /// the result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<String>,
    /// Throughput cap in MB/s across all threads.
    #[serde(default)]
    pub rate_mbps: Option<f64>,
    /// Latency target in microseconds. Not a run control: any value is refused before the run (`check_knobs`).
    #[serde(default)]
    pub latency_target_us: Option<u64>,
    /// Write buffer compressibility 0..100% (fio `buffer_compress_percentage`).
    #[serde(default)]
    pub compress_pct: Option<u32>,
    /// Write buffer deduplication 0..100% (fio `dedupe_percentage`).
    #[serde(default)]
    pub dedupe_pct: Option<u32>,
    /// TRIM share 0..100%: before each pass, the leading share of the test file is deallocated (FSCTL_FILE_LEVEL_TRIM on
    /// Windows, punch-hole on Linux) and the OS answer is recorded in the result's `trim`. Test files only.
    #[serde(default)]
    pub trim_pct: Option<u32>,
    /// Think time in microseconds between I/O completions and next submit.
    #[serde(default)]
    pub think_us: Option<u64>,
    /// Call FlushFileBuffers every N writes (`flush: true` is equivalent to `Some(1)`).
    #[serde(default)]
    pub fsync_every: Option<u32>,
    /// Per-worker periodic flush, checked at successful write boundaries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flush_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flush_ms: Option<u64>,
    /// Optional row-wide budget of outstanding requests, shared dynamically.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared_qd: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cipher: Option<super::cipher_bench::Suite>,
    /// Sequential tests: the slot (block index in the active range) the first request uses, so a run of steps can
    /// continue where the last one stopped (SNIA PTS 2.0.2 8.2 2.4.1.5). None = the start of the range.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq_start: Option<u64>,
    /// PTS CBW (13.2 2.1.4, Table 13-2): the drive's logical sector in bytes. The CBW byte offsets align to it (0 = not a
    /// CBW row; the worker then aligns to 512). Set by the PTS plan only, from the drive the run measured.
    #[serde(default, skip_serializing_if = "is_zero_sector")]
    pub logical_sector: u64,
    /// Error budget: failed requests each pass of this row tolerates before that pass stops. The budget is per
    /// pass (warm-up and every measured pass each get it); the row reports the sum of the failures of all of them.
    /// Absent or 0 = fail on the first failed request (the default). A row that tolerates errors is flagged
    /// `errors_tolerated` and is never a headline. Flush and worker faults are never tolerated. Refused on a raw device
    /// (a failed write there must stop the run).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_budget: Option<u64>,
    /// Replay this I/O trace (fio iolog v2 or v3, or blkparse text) instead of the generated pattern: its offsets, directions
    /// and (v3 or blkparse) original timing. One thread, one request size equal to `bs`, test files only.
    #[serde(default)]
    pub replay_trace: Option<String>,
    /// Replay speed factor: 2.0 replays twice as fast. Default 1.0.
    #[serde(default)]
    pub replay_scale: Option<f64>,
    /// Idle compression: no gap between two replayed requests is longer than this many ms (before scaling).
    #[serde(default)]
    pub replay_idle_cap_ms: Option<u64>,
    /// Record every request this pass submits to this fio iolog v3 file (readable by fio as well).
    #[serde(default)]
    pub record_trace: Option<String>,
    /// Fresh data per write: this percent of each write buffer's 8-byte words is replaced with new random data before
    /// every write (DiskSpd -Zr, fio refill_buffers, elbencho blockvarpct). The refill runs before the due time, so it
    /// is host-held time, outside latency. Refused on paced, think-time and burst rows (there the host time would count in
    /// intended-time latency, TIMING-CONTRACT). Random or unique write patterns only; QD1 blocking path only; not with
    /// compress_pct or dedupe_pct. Absent or 0 = the buffer is filled once.
    #[serde(default)]
    pub refill_pct: Option<u32>,
    /// Whether each write touches every 64-byte line of its source just before it is sent, so the drive reads the source
    /// from the CPU cache (`worker::warms_source`). Only on tagged patterns (random, unique) with more than one request in
    /// flight and no compress share. Absent = the measured default: on for Linux io_uring;
    /// on Windows only when every request size of the row is 1 MiB or larger. Each stream of a stream row decides for itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warm_source: Option<bool>,
    /// TRIM in the mix, percent of the slots of a blocking QD1 row: on that share of turns the slot trims one block of
    /// the test file instead of sending a request. A trim takes no pacing slot, is not a read or a write, and its time
    /// is reported apart (`trim_mix` in the result). Test files only; not on raw devices or existing files; refused on
    /// paced, think-time and burst rows (host time would count in intended-time latency) and on all-read rows (opened
    /// read-only). On a row with reads and writes, reads of blocks trimmed since their last write are counted apart
    /// (`trim_mix.reads_of_trimmed`, flag `reads_of_trimmed_blocks`); they are not errors. This is a
    /// different knob from `trim_pct`, which trims a leading share of the file before each pass.
    #[serde(default)]
    pub trim_mix_pct: Option<u32>,
    /// The operator's explicit TRIM opt-in for this row (the editor's per-row checkbox, or the profile's `trim_prealloc_opt_in`). Required for `trim_pct` and
    /// `trim_mix_pct`: a TRIM sends a command to the drive under the test file, so a TRIM row without this is refused
    /// before any I/O. Absent or false = no TRIM.
    #[serde(default)]
    pub trim_opt_in: Option<bool>,
    /// Block-size mix: each request is one of these sizes, chosen by its share. The row's `bs` must be the largest size
    /// (it sizes the buffer and the offset step). Shares must add up to 100. No MB/s cap. On a blocking QD1 row, or at a
    /// higher queue depth when each size appears once (`size_mix_refusal`).
    #[serde(default)]
    pub size_mix: Option<Vec<SizeLine>>,
    /// Burst length: after every `burst` requests the next one waits `burst_delay_us` (blocking QD1 rows only).
    #[serde(default)]
    pub burst: Option<u32>,
    /// Delay after each burst, in microseconds, from the last completion of the burst (outside latency).
    #[serde(default)]
    pub burst_delay_us: Option<u64>,
    /// What this row is. None (absent in JSON) = an ordinary workload row, exactly as before. Otherwise one of
    /// `STEP_KINDS`: "workload", "sprandom" (a SPRandom precondition pass over the whole file/drive), "trim" (a TRIM of
    /// the leading `trim_pct` share, file targets only) or "idle" (a pause of `delay_s` seconds). Phase steps run in
    /// order between the measured rows; they produce no measured result. Unknown values are refused, never read as workload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step_kind: Option<String>,
    /// SPRandom step: over-provisioning ratio, 0.01..=0.99 (default 0.15). Read only when `step_kind` is "sprandom".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spr_op: Option<f64>,
    /// SPRandom step: region count, 1 to 4096 (default 100). The 4096 bound is PROVISIONAL ; the engine's validity table costs O(regions^2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spr_num_regions: Option<u32>,
    /// SPRandom step: cache size in MiB, 0 = off (default 0). Must not exceed one region's size; equal is accepted. Checked at validation by `offsets::sprandom_refusal`, and again by `SprandomState::new`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spr_cache_mb: Option<u64>,
    /// Run a lightweight QD1 random-read latency probe beside the main workload (`5b`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub qd1_probe: bool,
    /// Independent concurrent workload streams on the same target, each with its own stats (`5e`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub streams: Option<Vec<StreamSpec>>,
    /// 5f trim state split: pre-pass space trim percent (`0..=100`). Falls back to legacy `trim_pct` when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trim_space_pct: Option<u32>,
    /// 5f trim state split: inline I/O trim mix percent (`0..=99`). Falls back to legacy `trim_mix_pct` when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trim_io_pct: Option<u32>,
    /// 5f: settle pause (seconds) after pre-pass TRIM before measurement begins.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trim_and_settle_s: Option<u64>,
    /// 5g (5.11): flush/fsync the file at the close of a write pass.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fsync_at_close: bool,
    /// 5g (5.11): read-only mmap read path (file targets only).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mmap_read: bool,
    /// 5g (5.11): interval (seconds) for shifting the hot-set offset across the active range.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hot_shift_s: Option<u64>,
    /// 5g (5.11): number of test files for multi-file workloads (`1..=64`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_count: Option<u32>,
    /// 5.12: GPU-direct / GPUDirect Storage path (requires passthrough engine, raw NVMe target, and MAPIO_GPU_DIRECT_ENABLE=1).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub gpu_direct: bool,
}

/// The step kinds a row may carry in `TestSpec::step_kind` (serde names, lower case).
pub(super) const STEP_KINDS: [&str; 4] = ["workload", "sprandom", "trim", "idle"];

impl TestSpec {
    /// The row's kind as its serde name. An absent `step_kind` is "workload".
    pub(super) fn kind(&self) -> &str {
        self.step_kind.as_deref().unwrap_or("workload")
    }
    pub(super) fn is_workload(&self) -> bool {
        self.kind() == "workload"
    }
    pub(super) fn is_sprandom(&self) -> bool {
        self.kind() == "sprandom"
    }
    pub(super) fn is_trim_step(&self) -> bool {
        self.kind() == "trim"
    }
    pub(super) fn is_idle_step(&self) -> bool {
        self.kind() == "idle"
    }
    /// A phase step: runs in the main loop as a phase, never through the I/O row path (no pass, no result row).
    pub(super) fn is_phase_step(&self) -> bool {
        !self.is_workload()
    }
    /// Whether the row writes: an ordinary row with a read share below 100. A phase step never counts as a write or a
    /// read, whatever its `read_pct` (a step's read share is not read).
    pub(super) fn is_write_row(&self) -> bool {
        !self.is_phase_step() && (self.read_pct < 100 || self.streams.as_ref().is_some_and(|s| s.iter().any(|st| st.read_pct < 100)))
    }
    /// Effective pre-pass TRIM space share (`trim_space_pct`, falling back to legacy `trim_pct`).
    pub(super) fn effective_trim_space_pct(&self) -> Option<u32> {
        self.trim_space_pct.or(self.trim_pct)
    }
    /// Effective inline TRIM I/O share (`trim_io_pct`, falling back to legacy `trim_mix_pct`).
    pub(super) fn effective_trim_io_pct(&self) -> Option<u32> {
        self.trim_io_pct.or(self.trim_mix_pct)
    }
}

/// The most queue entries one NVMe I/O queue holds (NVMe 1.4 CAP.MQES is 0-based; 65536 entries is the largest a queue
/// may ask for). A row's queue depth above this is refused. Threads have no limit.
pub(super) const NVME_QUEUE_MAX_ENTRIES: u32 = 65_536;

/// The keys a phase step (idle, trim or sprandom) may set, per kind. Every other key that is set on that step is refused
/// before any I/O, because the step never reads it. A key counts as set when it is `Some`, a flag is `true`, or `bs` is
/// nonzero. The list (the step reads nothing else):
///   - idle:     `delay_s` (its duration).
///   - trim:     `trim_pct` (the leading share to TRIM).
///   - sprandom: `spr_op`, `spr_num_regions`, `spr_cache_mb`. The precondition's block size is fixed at 4 KiB (offsets.rs),
///     so `bs` is refused on it too.
///     Always allowed on every phase step, whatever its kind: `trim_opt_in` (the operator's TRIM opt-in, the profile's
///     `trim_prealloc_opt_in` copies it onto rows) and the required I/O-shape keys `qd`, `threads`, `seq`, `read_pct`, which
///     the struct needs and a step does not read (the golden idle JSON carries them). A step never reads `read_pct`, so it
///     never makes a run a write run (`TestSpec::is_write_row`).
pub(super) fn phase_step_allowed_keys(kind: &str) -> &'static [&'static str] {
    match kind {
        "idle" => &["delay_s"],
        "trim" => &["trim_pct"],
        "sprandom" => &["spr_op", "spr_num_regions", "spr_cache_mb"],
        _ => &[],
    }
}

/// Every key of a phase step that is set, from the list of `TestSpec` keys a workload row can carry. Pure.
/// The destructure below names every field of `TestSpec` and has no `..`, so adding a field to
/// the struct stops the build here until the new field is listed (as a set key) or bound to `_` (always allowed).
fn phase_step_keys_set(t: &TestSpec) -> Vec<&'static str> {
    let TestSpec {
        // Always allowed on every phase step (see `phase_step_allowed_keys`): never judged here.
        name: _, qd: _, threads: _, seq: _, read_pct: _, trim_opt_in: _, step_kind: _,
        // The engine a row asks for by name: the profile refuses it on a step row, and the run marks what it did instead.
        engine: _,
        // Built by the PTS plan only; a phase step never reads it.
        seq_start: _,
        // Built by the PTS plan only (CBW's sector), never a phase step key.
        logical_sector: _,
        // Written by the burst planner onto workload rows (settle cap and the plan echo); a phase step never reads them.
        ramp_cap_secs: _, burst_plan: _, burst_settings: _, recovery_ref_bps: _,
        // Set by the drive map planner (the repeat index of a row); a phase step never reads it.
        drive_map_repeat: _,
        // Judged: a key counts as set when it is `Some`, a flag is `true`, or `bs` is nonzero.
        bs, secs, ramp, min_ops, min_bytes, max_bytes, cap, steady, steady_metric, pre, delay_s, flush, split_bytes, offset_mb,
        range_mb, align, dist, no_repeat, rate_iops, arrival, rate_mbps, latency_target_us, compress_pct, dedupe_pct,
        trim_pct, think_us, fsync_every, flush_bytes, flush_ms, shared_qd, cipher, error_budget, replay_trace, replay_scale, replay_idle_cap_ms, record_trace,
        refill_pct, warm_source, trim_mix_pct, size_mix, burst, burst_delay_us, spr_op, spr_num_regions, spr_cache_mb, qd1_probe, streams,
        trim_space_pct, trim_io_pct, trim_and_settle_s, fsync_at_close, mmap_read, hot_shift_s, file_count, gpu_direct, disable_slat,
    } = t;
    let set: [(&'static str, bool); 56] = [
        ("cipher", cipher.is_some()),
        ("flush_bytes", flush_bytes.is_some()), ("flush_ms", flush_ms.is_some()), ("shared_qd", shared_qd.is_some()),
        ("bs", *bs != 0), ("secs", secs.is_some()), ("ramp", ramp.is_some()), ("min_ops", min_ops.is_some()),
        ("min_bytes", min_bytes.is_some()), ("max_bytes", max_bytes.is_some()), ("cap", cap.is_some()), ("steady", steady.is_some()),
        ("steady_metric", steady_metric.is_some()), ("pre", *pre), ("delay_s", delay_s.is_some()), ("flush", *flush),
        ("split_bytes", *split_bytes), ("offset_mb", offset_mb.is_some()), ("range_mb", range_mb.is_some()),
        ("align", align.is_some()), ("dist", dist.is_some()), ("no_repeat", *no_repeat),
        ("rate_iops", rate_iops.is_some()), ("arrival", arrival.is_some()), ("rate_mbps", rate_mbps.is_some()),
        ("latency_target_us", latency_target_us.is_some()), ("compress_pct", compress_pct.is_some()),
        ("dedupe_pct", dedupe_pct.is_some()), ("trim_pct", trim_pct.is_some()), ("think_us", think_us.is_some()),
        ("fsync_every", fsync_every.is_some()), ("error_budget", error_budget.is_some()),
        ("replay_trace", replay_trace.is_some()), ("replay_scale", replay_scale.is_some()),
        ("replay_idle_cap_ms", replay_idle_cap_ms.is_some()), ("record_trace", record_trace.is_some()),
        ("refill_pct", refill_pct.is_some()), ("warm_source", warm_source.is_some()), ("trim_mix_pct", trim_mix_pct.is_some()), ("size_mix", size_mix.is_some()),
        ("burst", burst.is_some()), ("burst_delay_us", burst_delay_us.is_some()), ("spr_op", spr_op.is_some()),
        ("spr_num_regions", spr_num_regions.is_some()), ("spr_cache_mb", spr_cache_mb.is_some()), ("qd1_probe", *qd1_probe), ("streams", streams.is_some()),
        ("trim_space_pct", trim_space_pct.is_some()), ("trim_io_pct", trim_io_pct.is_some()), ("trim_and_settle_s", trim_and_settle_s.is_some()),
        ("fsync_at_close", *fsync_at_close), ("mmap_read", *mmap_read), ("hot_shift_s", hot_shift_s.is_some()),
        ("file_count", file_count.is_some()), ("gpu_direct", *gpu_direct), ("disable_slat", *disable_slat),
    ];
    set.iter().filter(|(_, on)| *on).map(|(k, _)| *k).collect()
}

/// Refuses a `step_kind` MapIO does not know, the SPRandom keys (`spr_op`, `spr_num_regions`, `spr_cache_mb`) on any row
/// that is not a SPRandom step, and any key a phase step does not read (`phase_step_allowed_keys`), all before any I/O.
/// None = the row may run. A workload row (or an absent kind) is never judged here.
pub(super) fn step_kind_refusal(t: &TestSpec) -> Option<String> {
    match t.step_kind.as_deref() {
        None => {}
        Some(k) if STEP_KINDS.contains(&k) => {}
        Some(k) => return Some(format!("Refused: {}: unknown step kind \"{k}\"; use one of {}.", t.name, STEP_KINDS.join(", "))),
    }
    if t.kind() != "sprandom" && (t.spr_op.is_some() || t.spr_num_regions.is_some() || t.spr_cache_mb.is_some()) {
        return Some(format!("Refused: {}: spr_op, spr_num_regions and spr_cache_mb are only read on a sprandom step (step_kind \"sprandom\"); this {} row carries them. Remove the keys or set the step kind.", t.name, t.kind()));
    }
    if t.is_workload() { return None; }
    let allowed = phase_step_allowed_keys(t.kind());
    let extra: Vec<&'static str> = phase_step_keys_set(t).into_iter().filter(|k| !allowed.contains(k)).collect();
    if extra.is_empty() { return None; }
    Some(format!("Refused: {}: {} not read on a {} step; a {} step takes only {} (plus trim_opt_in and qd, threads, seq, read_pct). Remove the keys or set the step kind.", t.name, extra.join(", "), t.kind(), t.kind(), allowed.join(", ")))
}

fn is_zero_sector(v: &u64) -> bool {
    *v == 0
}

/// One line of a block-size mix: requests of `bs` bytes for `pct` percent of the requests.
#[derive(Deserialize, Serialize, Clone, Debug, PartialEq, Eq)]
pub struct SizeLine {
    pub bs: u64,
    pub pct: u32,
}


/// Which multi-drive run a result belongs to (see `bench_group`): the group id, this drive's place in it, all the drives,
/// and whether they ran at the same time.
#[derive(Deserialize, Serialize, Clone, Debug, PartialEq, Eq, Default)]
#[serde(default)]
pub struct BenchGroup {
    pub id: String,
    pub index: usize,
    pub drives: Vec<String>,
    pub parallel: bool,
}

#[derive(Deserialize, Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BenchTarget {
    File { drive: String },
    Physical { disk_number: u32, serial: String },
    /// A file MapIO did not create (see `existing.rs`): never created, filled, written or deleted; READ-ONLY, there is no
    /// write mode (a spec that writes is refused). `path` is a full local path; `BenchConfig::drive` is ignored.
    /// `contents_known_valid` is the caller's statement that every byte of the file was really written; MapIO records it
    /// as "declared by caller" and cannot confirm it, so the result still says `existing_file_fill_unverified` when the
    /// file is sparse, compressed or has a short valid data length.
    ExistingFile {
        path: String,
        #[serde(default)]
        contents_known_valid: bool,
    },
}

/// Old records and callers retain the historic fastest-pass behavior unless a policy is supplied.
#[derive(Deserialize, Serialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HeadlinePolicy { Median, #[default] Peak }

pub(super) fn is_peak(policy: &HeadlinePolicy) -> bool { *policy == HeadlinePolicy::Peak }

/// The quiet gate's limits. The defaults are the limits MapIO used before they were settings: the other programs' CPU
/// median under 10%, background disk I/O under 10 MB/s and 200 IOPS. A failed gate is a warning on the run (rows flagged
/// `quiet_gate_failed`, the run goes on) unless `refuse` is set. Saved JSON that omits a field gets its default.
#[derive(Deserialize, Serialize, Clone, Copy, Debug, PartialEq)]
#[serde(default)]
pub struct QuietGateCfg {
    /// Median busy % of the other programs over the CPU windows must stay below this.
    pub cpu_max_pct: f64,
    /// Background disk throughput (MB/s, decimal) must stay below this.
    pub disk_max_mbps: f64,
    /// Background disk operations per second must stay below this.
    pub disk_max_iops: f64,
    /// false (default): warn and run on. true: refuse before any test starts.
    pub refuse: bool,
}

/// Seeds `QuietGateCfg::cpu_max_pct`.
pub const DEFAULT_QUIET_CPU_MAX_PCT: f64 = 10.0;
/// Seeds `QuietGateCfg::disk_max_mbps`.
pub const DEFAULT_QUIET_DISK_MAX_MBPS: f64 = 10.0;
/// Seeds `QuietGateCfg::disk_max_iops`.
pub const DEFAULT_QUIET_DISK_MAX_IOPS: f64 = 200.0;

impl Default for QuietGateCfg {
    fn default() -> Self {
        QuietGateCfg {
            cpu_max_pct: DEFAULT_QUIET_CPU_MAX_PCT,
            disk_max_mbps: DEFAULT_QUIET_DISK_MAX_MBPS,
            disk_max_iops: DEFAULT_QUIET_DISK_MAX_IOPS,
            refuse: false,
        }
    }
}

/// The fsync time limit a run uses when `BenchConfig::flush_timeout_s` is unset (seconds).
pub const DEFAULT_FLUSH_TIMEOUT_S: u64 = 600;

#[derive(Deserialize, Serialize, Clone, Debug, Default)]
pub struct BenchConfig {
    /// The drive or folder to test ("E:", or a folder on Linux). Ignored (and may be empty) for `BenchTarget::ExistingFile`,
    /// whose drive is taken from the file's path.
    #[serde(default)]
    pub drive: String, // "E:"
    /// Identity of the assistant-reviewed file target; never authorizes a physical disk.
    #[serde(default)]
    pub expected_target_identity: Option<String>,
    /// Optional explicit target (`File` or `Physical`). When `None`, uses `File { drive }`.
    #[serde(default)]
    pub target: Option<BenchTarget>,
    /// The ERASE confirmation (exact text) required for raw physical-disk writes; the drive is still named by `target`.
    #[serde(default)]
    pub confirm_token: Option<String>,
    /// The erase a PTS run on a raw disk starts with. Never written to a saved profile: it is chosen with each confirmation.
    #[serde(default, skip_serializing)]
    pub erase: crate::purge::EraseChoice,
    /// The operator's TRIM opt-in for a drive map run's recovery gaps (idle + TRIM of the test file). Only the operator sets
    /// it; code never does. Without it a drive map run that burst-plans is refused before any I/O.
    #[serde(default)]
    pub drive_map_trim_opt_in: bool,
    /// Drive map: how many times the whole matrix runs. Absent or 1 is one pass (the default); each repeat is the full
    /// schedule, recovery gaps included, and every repeat passes the same pre-run refusals. Refused above
    /// `drive_map::MAX_REPEATS`. Each row records its repeat index (`TestSpec::drive_map_repeat`).
    #[serde(default = "one")]
    pub drive_map_repeats: u32,
    /// Drive map: rotate the cell order between repeats so position effects average out. Repeat k starts each order group
    /// (read-only cells, then write cells) at offset k mod its length. Off when absent.
    #[serde(default)]
    pub drive_map_rotate: bool,
    /// Development runs of a SNIA PTS test (`pts` set): do not wait for the CPU and disk quiet gate. The run record says
    /// the gate was skipped and the PTS report lists it as a departure (background load can disturb latency). Refused
    /// without `pts`; the CLI-only `skip_quiet_gate` waiver below stays separate and cannot be set from JSON.
    #[serde(default)]
    pub dev_skip_quiet_gate: bool,
    /// The quiet gate's thresholds and whether a failed gate refuses (default: warn). See `QuietGateCfg`.
    #[serde(default)]
    pub quiet_gate: QuietGateCfg,
    /// CLI-only waiver for the CPU/disk quiet gate on Windows read-only existing-file comparisons. Never read from JSON.
    #[serde(skip)]
    pub skip_quiet_gate: bool,
    /// CLI-only opt-in to proceed with a file-backed run after a failed quiet gate. The run is marked contaminated.
    /// Never read from JSON, and never applies to a raw physical target or an existing file.
    #[serde(skip)]
    pub acknowledge_nonquiet_file_target: bool,
    pub size_mb: u64,
    pub secs: u64, // per test
    pub tests: Vec<TestSpec>,
    pub label: String,
    /// Workload category the run is started under (consumer, prosumer, enterprise, pts or custom). Carried to the run
    /// (`BenchRun::category`). None = not set; configs saved before categories read as None.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    /// Ephemeral group identifiers. These are comparison hints, never authorization.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell: Option<crate::cell::RunIdentity>,
    /// The reviewer method this run copies (a `method::methods()` id such as "cdm-8.0.4"). None = MapIO's own burst
    /// method; old runs read as "not recorded".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    /// The burst protocol (`bench::burst_protocol`): every row runs a ramp (2 s minimum, settling up to 10 s)
    /// and then exactly its window (5 s minimum), the same time on every run; a write row is watched for the fast cache giving
    /// out and ends there. Nothing refuses or shortens a run for predicted bytes, time or I/O count. Off by default; absent in
    /// the JSON means off. The numbers are `burst_settings`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub burst_protocol: bool,
    /// The burst protocol's numbers (ramp minimum and settle cap, settle tolerances, window minimum, read span limit, cliff share
    /// and confirm span, recovery idles, backstop factor). Defaults seed every field; a saved config without them loads.
    #[serde(default)]
    pub burst_settings: super::burst_protocol::BurstSettings,
    #[serde(default)]
    pub headline_policy: HeadlinePolicy,
    /// Passes per test; the best pass is kept (CrystalDiskMark's "x2").
    #[serde(default = "one")]
    pub repeat: u32,
    /// Pause between tests, milliseconds (CrystalDiskMark's "interval").
    #[serde(default = "default_gap")]
    pub gap_ms: u64,
    /// Bypass the Windows file cache (FILE_FLAG_NO_BUFFERING).
    #[serde(default = "yes")]
    pub unbuffered: bool,
    /// Ask writes to reach the device before completing: Linux O_DSYNC (every write with FUA), Windows
    /// FILE_FLAG_WRITE_THROUGH (measured: no FUA reached an NVMe drive, so results do not change). Off when absent, so both
    /// systems measure the same thing by default.
    #[serde(default)]
    pub write_through: bool,
    /// What the written data looks like (see `PATTERNS`): "random" (default: each request slot's buffer filled with
    /// random data once and reused, as CrystalDiskMark; it is tagged per write like "unique", so a
    /// deduplicating drive cannot merge repeated units), "zero", "repeat", "unique" or "cdm_z" (one random block per
    /// worker that every write sends, as DiskSpd -Z<block size>). "unique" does not regenerate the block per write
    /// (that would cost about 100 µs of CPU per 1 MiB write): the buffer keeps its random fill, and before every
    /// write a fresh 16-byte tag (worker and write sequence; byte offset of the unit) is written at the start of
    /// every 4 KiB unit, so no two written 4 KiB units are alike (`tag_block`).
    #[serde(default = "random_pattern")]
    pub pattern: String,
    /// Worker pinning: "auto" (default: l3_local for a row that fits one of several L3 domains, else none), "none", "round_robin" (worker i on logical CPU i, groups in order, as DiskSpd -ag)
    /// or "spread_cores" (one logical CPU per physical core first, then the SMT siblings).
    #[serde(default)]
    pub affinity: Affinity,
    /// Logical CPU (number in processor group 0) that pinning starts at; worker i gets the i-th CPU from there in the
    /// mode's order, wrapping. Default 0. Ignored without pinning.
    #[serde(default)]
    pub affinity_start: u32,
    /// Stamp each completion when the worker gets to it (the older method: includes the wait behind earlier entries
    /// of the same batch) instead of once per batch. For comparison only.
    #[serde(default)]
    pub per_entry_stamp: bool,
    /// The selected engine registry key; None preserves the native OS default.
    #[serde(default)]
    pub io_engine: Option<String>,
    /// Explicit paths for external tools, keyed by the tool name (fio, diskspd, elbencho).
    #[serde(default)]
    pub tool_paths: std::collections::BTreeMap<String, String>,
    /// Workers with one request in flight use blocking I/O instead of a completion port (DiskSpd's rule).
    #[serde(default)]
    pub sync_q1: bool,
    /// Rows whose block size is not a whole number of the volume's logical sectors (unbuffered file target) are dropped before
    /// the run and named in each result's `skipped_cells`, instead of refusing the whole run (ATTO's 512 B sizes, Tom's 512 B
    /// to 2 KiB rows on a 4Kn volume). A run with a sweep plan keeps the refusal.
    #[serde(default, skip_serializing_if = "is_false")]
    pub skip_sub_sector_rows: bool,
    /// Fixed seed for the random offsets (reproducible reruns); None = a fresh seed every pass.
    #[serde(default)]
    pub seed: Option<u64>,
    /// Do not measure a stalled test a second time. By default a test whose slowest 100 ms window is under 70% of the
    /// average is run once more and both rows are kept; on a consumer SSD in burst testing the stall is the drive's write
    /// cache filling, and an immediate retest only adds 15-25 GB of writes and a worse start state.
    #[serde(default)]
    pub no_retest: bool,
    /// The folder every trace name (`replay_trace`, `record_trace`) is inside. Set by the host (the GUI: `traces` beside
    /// its data file; the CLI: `--trace-dir`), never by a config or profile: it is not read from JSON. None refuses every
    /// trace (`trace_path`).
    #[serde(skip)]
    pub trace_dir: Option<std::path::PathBuf>,
    /// The user chose to keep live file-activity tracking running during this benchmark. Off by default: tracking
    /// is paused so it cannot disturb the measurement. Recorded in the run so results made with it on are marked.
    #[serde(default)]
    pub tracking_active: bool,
    /// Set by a multi-drive run (`bench_group`); None for a single-drive run.
    #[serde(default)]
    pub group: Option<BenchGroup>,
    /// Run one discarded pass before the measured passes (CrystalDiskMark 8.0.4's "Preparing" pass). Off by default.
    #[serde(default)]
    pub warmup: bool,
    /// Pause between the passes of one test, milliseconds; None = `gap_ms` (the app's behavior). CrystalDiskMark
    /// 8.0.4 runs its passes back to back (0) and pauses only between tests.
    #[serde(default)]
    pub pass_gap_ms: Option<u64>,
    /// Run a SNIA PTS 2.0.2 test (`crate::pts`) instead of `tests`.
    #[serde(default)]
    pub pts: Option<crate::pts::PtsPlan>,
    /// Experiment switches (`Tuning`); all off by default.
    #[serde(default)]
    pub tuning: Tuning,
    /// Explicit logical CPU list for worker pinning (overrides `affinity` / `affinity_start` when non-empty).
    #[serde(default)]
    pub affinity_list: Vec<u32>,
    /// NUMA placement of the worker buffers ("none" default, "local", "node:N"). With pinning, `local` and `node:N` also
    /// limit the pinning order to that node's processors. See `NumaPlacement`.
    #[serde(default)]
    pub numa: NumaPlacement,
    /// Slot buffers on large pages (2 MiB): Windows MEM_LARGE_PAGES (needs SeLockMemoryPrivilege), Linux MAP_HUGETLB
    /// (needs reserved huge pages). Refused with a reason when the OS cannot provide them; never a silent fallback.
    #[serde(default)]
    pub large_pages: bool,
    /// Each worker's buffers start on a separate DiskSpd-style cache-line boundary (`buffers::separation_stride`), so no
    /// two buffers share the same page-table cache line group. Default off (MapIO's own allocation).
    #[serde(default)]
    pub separate_buffers: bool,
    /// Settings the caller did not send to the engine (the UI path drops fsync N off the blocking path),
    /// each with its reason; saved in the run record so a result never looks as if they had run.
    #[serde(default)]
    pub not_applied: Vec<String>,
    /// Run SanDisk SPRandom preconditioning after file creation.
    #[serde(default)]
    pub sprandom: bool,
    /// SPRandom over-provisioning ratio (default 0.15).
    #[serde(default)]
    pub spr_op: Option<f64>,
    /// SPRandom region count (default 100).
    #[serde(default)]
    pub spr_num_regions: Option<u32>,
    /// SPRandom cache size in MiB (default 0 = disabled).
    #[serde(default)]
    pub spr_cache_mb: Option<u64>,
    /// Read-back data verification (`verify::VerifyMode`): off by default. Every write carries a header; reads are checked.
    #[serde(default)]
    pub verify: super::verify::VerifyMode,
    /// The payload digest verification stamps (`verify::VerifyAlgo`): crc32c by default, or xxhash64 or sha256.
    #[serde(default)]
    pub verify_algo: super::verify::VerifyAlgo,
    /// The share, a percent from 0 to 100, of the memory available at run start that the verify map may take in RAM
    /// (`verify::DEFAULT_VERIFY_RAM_PCT` when unset). A larger map is a preallocated file under MapIO's data folder.
    #[serde(default)]
    pub verify_ram_pct: Option<u32>,
    /// How long one flush may take before the run gives up on it, in seconds: a Linux fsync fails with ETIMEDOUT, a Windows
    /// FlushFileBuffers is cancelled by its watcher and reported as ERROR_TIMEOUT (`sys_windows::flush_result`). None is the
    /// default (`DEFAULT_FLUSH_TIMEOUT_S`); 0 waits without limit.
    #[serde(default)]
    pub flush_timeout_s: Option<u64>,
    /// A sweep over the one base row (`sweep.rs`): queue depth, threads or block size steps, a rate curve, or a
    /// latency-target search. Needs exactly one test row; every step is a normal row.
    #[serde(default)]
    pub sweep: Option<SweepPlan>,
    /// Outside start and stop signals (`control.rs`): the run waits at a gate after its preparation until the start
    /// signal, and a stop signal ends it. None = the run starts at once.
    #[serde(default)]
    pub start_control: Option<control::StartControl>,
    /// The folder the run's error log goes in (`error_log.rs`): set by the host next to where it saves the results, never
    /// by the UI's JSON. Every failed request is written there. A row with an error budget is refused without it.
    #[serde(skip)]
    pub error_log_dir: Option<PathBuf>,
    /// read the drive's NVMe log 02h (and OCP log C0h when advertised) once a second during every row and save
    /// the series (`bench::telemetry`). Off by default: each read is an admin command to the drive under test.
    #[serde(default)]
    pub drive_telemetry: bool,
    /// The folder the series files go to. Set by the host (the app's data folder, or beside the CLI's `--out`), never
    /// read from a config file or the UI; checked before any I/O when `drive_telemetry` is on.
    #[serde(skip)]
    pub telemetry_dir: Option<std::path::PathBuf>,
}

/// How one try of a test is laid out: an optional discarded warm-up pass, then `passes` measured passes,
/// with `pass_gap_ms` between consecutive passes (warm-up to pass 1 included).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PassPlan {
    pub(super) warmup: bool,
    pub(super) passes: u32,
    pub(super) pass_gap_ms: u64,
}

/// The pauses a run makes: between tests, and between the passes of one test (no upper limit; the owner, 2026-12-13).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Gaps {
    pub(super) between_tests: u64,
    pub(super) between_passes: u64,
}

pub(super) fn gaps(cfg: &BenchConfig) -> Gaps {
    Gaps { between_tests: cfg.gap_ms, between_passes: cfg.pass_gap_ms.unwrap_or(cfg.gap_ms) }
}

pub(super) fn pass_plan(cfg: &BenchConfig, spec: &TestSpec) -> PassPlan {
    // Steady-state, op-count, byte-count and idle-delay tests are single shots with their own ramp rules.
    let single_shot = spec.steady.is_some() || spec.min_ops.is_some() || spec.min_bytes.is_some() || spec.delay_s.is_some();
    PassPlan {
        warmup: cfg.warmup && !single_shot && !spec.pre && !spec.split_bytes,
        passes: if single_shot { 1 } else { cfg.repeat.max(1) },
        pass_gap_ms: gaps(cfg).between_passes,
    }
}

/// Sleeps `ms`, in slices of at most 50 ms, and returns early once `stop` is set.
pub(super) fn pause(ms: u64, stop: &AtomicBool) {
    let end = deadline_after(Duration::from_millis(ms));
    while !stop.load(Ordering::Relaxed) {
        let slice = match end {
            Some(end) => {
                let left = end.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                left.min(Duration::from_millis(50))
            }
            // Past the range of an Instant (a user-set pause of centuries): no deadline, the stop flag ends it.
            None => Duration::from_millis(50),
        };
        std::thread::sleep(slice);
    }
}

/// The instant `after` from now, or None when that is past the range an `Instant` can hold. Callers treat None as "no
/// deadline": they wait for the stop flag alone, so a user-set duration never panics on overflow.
pub(super) fn deadline_after(after: Duration) -> Option<Instant> {
    Instant::now().checked_add(after)
}

/// Write patterns the engine knows (`BenchConfig::pattern`).
pub(super) const PATTERNS: [&str; 5] = ["random", "zero", "repeat", "unique", "cdm_z"];

/// Metrics a steady-state rule can judge (`TestSpec::steady_metric`), named as the result records them.
pub(super) const STEADY_METRICS: [&str; 4] = ["mbps", "iops", "lat_mean", "lat_p99"];

/// Refuses a steady-metric setting that cannot run, before any I/O: an unknown name, a metric with no steady rule to
/// judge, or a latency metric under lean accounting (which keeps no latency to judge).
pub(super) fn check_steady_metric(spec: &TestSpec, stats: Stats) -> Result<(), String> {
    let Some(m) = spec.steady_metric.as_deref() else { return Ok(()) };
    if !STEADY_METRICS.contains(&m) {
        return Err(format!("Unknown steady-state metric \"{m}\"; use one of {}.", STEADY_METRICS.join(", ")));
    }
    if spec.steady.is_none() {
        return Err(format!("{}: steady_metric \"{m}\" needs a steady-state round (steady), which this row does not ask for.", spec.name));
    }
    if m.starts_with("lat_") && stats == Stats::Lean {
        return Err(format!("{}: steady_metric \"{m}\" needs latency accounting, and lean accounting keeps no latency. Use full accounting or the mbps / iops metric.", spec.name));
    }
    Ok(())
}

pub(super) fn check_pattern(p: &str) -> Result<(), String> {
    if PATTERNS.contains(&p) {
        Ok(())
    } else {
        Err(format!("Unknown data pattern \"{p}\"; use one of {}.", PATTERNS.join(", ")))
    }
}

/// Worker pinning (`BenchConfig::affinity`).
#[derive(Deserialize, Serialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Affinity {
    /// The default: a row whose workers fit in the L3 cache domain of `affinity_start` runs as l3_local when the CPU has
    /// more than one L3 domain (a multi-CCD Ryzen); otherwise as none. On a 7950X, 16 writers to one shared file spread by
    /// the OS over both CCDs ran at 0.72M IOPS, kept on one CCD at 1.22M (the file's NTFS lock crosses the die link on
    /// every hand-off). A row of one worker, or a CPU with one L3 domain, is never pinned by auto; inside the domain the
    /// workers take one logical CPU per physical core before any SMT sibling.
    #[default]
    Auto,
    None,
    RoundRobin,
    SpreadCores,
    /// Every worker inside the one L3 cache domain that holds `affinity_start` (one CCD on a Ryzen 7950X).
    L3Local,
    /// Performance cores first: the spread_cores order of the highest performance class, then the next class down.
    /// On a CPU with one class it is exactly spread_cores (the run record says so).
    PFirst,
    /// Efficiency cores first: the spread_cores order of the lowest class first. Same rule as p_first otherwise.
    EFirst,
    /// Worker i on processor group i mod G (the next CPU of each group in turn), spanning every group. Linux has no
    /// processor groups; the same rule runs on its CPU numbering (group = CPU / 256), so it is round_robin below 256 CPUs.
    Groups,
}
impl Affinity {
    pub(super) fn name(self) -> &'static str {
        match self {
            Affinity::Auto => "auto",
            Affinity::None => "none",
            Affinity::RoundRobin => "round_robin",
            Affinity::SpreadCores => "spread_cores",
            Affinity::L3Local => "l3_local",
            Affinity::PFirst => "p_first",
            Affinity::EFirst => "e_first",
            Affinity::Groups => "groups",
        }
    }
    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn parse(s: &str) -> Option<Affinity> {
        [Affinity::Auto, Affinity::None, Affinity::RoundRobin, Affinity::SpreadCores, Affinity::L3Local, Affinity::PFirst, Affinity::EFirst, Affinity::Groups]
            .into_iter()
            .find(|a| a.name() == s)
    }
}

/// NUMA placement of the worker buffers (`BenchConfig::numa`), saved as "none", "local" or "node:N". `local` is the
/// drive's node (`buffers::local_node`); `node:N` is a named node. With pinning, the pinning order is limited to that
/// node's processors as well.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum NumaPlacement {
    #[default]
    None,
    Local,
    Node(u16),
}
impl NumaPlacement {
    pub fn name(self) -> String {
        match self {
            NumaPlacement::None => "none".into(),
            NumaPlacement::Local => "local".into(),
            NumaPlacement::Node(n) => format!("node:{n}"),
        }
    }
    pub fn parse(s: &str) -> Option<NumaPlacement> {
        match s {
            "none" => Some(NumaPlacement::None),
            "local" => Some(NumaPlacement::Local),
            _ => s.strip_prefix("node:")?.parse::<u16>().ok().map(NumaPlacement::Node),
        }
    }
}
impl Serialize for NumaPlacement {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.name())
    }
}
impl<'de> Deserialize<'de> for NumaPlacement {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        NumaPlacement::parse(&s).ok_or_else(|| serde::de::Error::custom(format!("numa must be none, local or node:N, got {s:?}")))
    }
}

/// Experiment switches for explaining a difference between MapIO and another tool on the same target (harness
/// MAPIO_BENCH_LOOP, _STATS, _CLOCK, _PRIORITY, _OPEN, _PREALLOC, _CYCLES; see `delta-plan.md` in the private audit
/// folder). All off by default: at the default the engine runs exactly as without them, and a run record saves
/// `tuning` only when one is on. The app offers them in Benchmark > Tuning.
#[derive(Deserialize, Serialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(default)]
pub struct Tuning {
    /// Completion loop: "batch" (default: resubmit every finished request, then block for completions) or
    /// "lookaside" (DiskSpd's: submit one ready request, then look for completions without waiting; block only when
    /// every request is in flight). Same latency definition (one clock read per completion batch).
    pub loop_mode: LoopMode,
    /// "full" (default) or "lean": count requests and bytes per 100 ms bin only, with no latency histogram, latency
    /// sums, host-held time or CPU placement samples. Bounds the cost of MapIO's per-request accounting; latency and
    /// queue depth are not reported (`lat_stamp` "none").
    pub stats: Stats,
    /// "submit" (default: a clock read right before every submit, as DiskSpd) or "batch": a resubmitted request takes
    /// its completion batch's stamp as its start, saving one clock read per request. Latency then is turnaround (device
    /// time plus host-held time), `lat_stamp` "turnaround", and queue depth is not judged.
    pub clock: Clock,
    /// Worker thread priority: "normal" (default; DiskSpd's workers run at normal too), "above_normal" or "highest".
    /// A diagnostic for outside load only.
    pub priority: Priority,
    /// Test-file open flags: "mapio" (default: random-access hint; read access on every handle) or "diskspd" (no
    /// hint; write-only tests open for writing plus attribute reads, as DiskSpd's -S without -fr).
    pub open: OpenMode,
    /// Preallocation mode: the test file is allocated to its full size before the fill (fallocate on Linux; on Windows
    /// SetEndOfFile plus SetFileValidData, which needs SeManageVolumePrivilege and is refused without it). Off: the
    /// logical size only. The fill still writes every byte, so the valid data length ends at the size.
    pub prealloc: bool,
    /// Record each worker's CPU cycles (QueryThreadCycleTime at its start and end) in `workers[].cycles`.
    pub cycles: bool,
    /// "native" (IOCP on Windows, io_uring on Linux; default), "ioring" (Windows IoRing: BuildIoRing* + SubmitIoRing; Linux
    /// refuses it), "passthrough" (NVMe commands to a raw NVMe device; see `Engine::Passthrough`), "libaio" (Linux native
    /// AIO, unbuffered test files; see `Engine::Libaio`) or "preadv2" (Linux blocking preadv2 with RWF flags, queue depth 1;
    /// see `Engine::Preadv2`).
    #[serde(skip_serializing_if = "is_native")]
    pub engine: Engine,
    /// Register the worker's buffers (and file) with the kernel once: io_uring fixed buffers and files on Linux,
    /// registered buffers and handles on IoRing. Refused where no registration exists (see `io_knobs`).
    #[serde(skip_serializing_if = "is_false")]
    pub registered: bool,
    /// Completion polling: "none" (default), "spin" (busy poll, both systems), "iopoll" or "sqpoll" (Linux io_uring).
    #[serde(skip_serializing_if = "is_no_poll")]
    pub poll: PollMode,
    /// Requests submitted per submit call (fio iodepth_batch_submit). 0 = as before (no batching); 1..=qd otherwise.
    #[serde(skip_serializing_if = "is_zero_u32")]
    pub submit_batch: u32,
    /// Completions a wait must return before it returns (fio iodepth_batch_complete_min; DiskSpd's wait count). 0 = 1.
    #[serde(skip_serializing_if = "is_zero_u32")]
    pub reap_min: u32,
    /// Most completions one wait takes (fio iodepth_batch_complete_max; DiskSpd -oc). 0 = 64, the old fixed cap.
    #[serde(skip_serializing_if = "is_zero_u32")]
    pub reap_max: u32,
    /// preadv2/pwritev2 RWF_HIPRI (`Engine::Preadv2` only; refused elsewhere). Recorded as requested: the result does not
    /// show that the device polled.
    #[serde(skip_serializing_if = "is_false")]
    pub rwf_hipri: bool,
    /// preadv2/pwritev2 RWF_DSYNC: each write is data-synced before its call returns (`Engine::Preadv2` only).
    #[serde(skip_serializing_if = "is_false")]
    pub rwf_dsync: bool,
    /// preadv2/pwritev2 RWF_NOWAIT: a request that would wait returns EAGAIN (`Engine::Preadv2`, unbuffered rows only).
    #[serde(skip_serializing_if = "is_false")]
    pub rwf_nowait: bool,
}

pub(super) fn is_native(e: &Engine) -> bool {
    *e == Engine::Native
}
pub(super) fn is_false(b: &bool) -> bool {
    !*b
}
pub(super) fn is_no_poll(p: &PollMode) -> bool {
    *p == PollMode::None
}

#[derive(Deserialize, Serialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Engine {
    /// IOCP on Windows, io_uring on Linux (the engine MapIO always had).
    #[default]
    #[serde(alias = "default")]
    Native,
    /// Windows IoRing (BuildIoRingReadFile/WriteFile, SubmitIoRing, PopIoRingCompletion).
    Ioring,
    /// NVMe commands straight to the driver, for a device-ceiling figure (fio `ioengine=io_uring_cmd`, `cmd_type=nvme`).
    /// Linux sends NVMe Read/Write as `IORING_OP_URING_CMD` on `/dev/ngXnY`; Windows sends SCSI READ(16)/WRITE(16) through
    /// IOCTL_SCSI_PASS_THROUGH_DIRECT, which StorNVMe translates. Raw NVMe targets only, behind the raw gates; refused with
    /// a reason before any I/O otherwise (`passthrough_run_refusal`, `passthrough_row_refusal`).
    Passthrough,
    /// Linux native AIO (`io_setup`/`io_submit`/`io_getevents`, raw syscalls). Queue path (queue depth 2 and up), O_DIRECT
    /// only, no registration or io_uring polling. Records "libaio". Refused elsewhere with a reason (`io_knobs`).
    Libaio,
    /// Linux `preadv2`/`pwritev2` with the RWF flags in `Tuning` (`rwf_hipri`, `rwf_dsync`, `rwf_nowait`). The blocking
    /// path: one request in flight per thread, so queue depth 1 only. Records "preadv2". Refused elsewhere (`io_knobs`).
    Preadv2,
}

#[derive(Deserialize, Serialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum PollMode {
    #[default]
    None,
    Spin,
    Iopoll,
    Sqpoll,
}

/// Run-level refusals for the passthrough engine, checked before any target is opened: it needs a raw device, does not
/// precondition, and cannot use the OS cache (it has none).
/// Strict opt-in gate for `TestSpec::gpu_direct` (`5.12`): requires passthrough engine, raw NVMe target, and
/// `MAPIO_GPU_DIRECT_ENABLE=1`. Refused before any device open or I/O.
pub(super) fn gpu_direct_refusal(spec: &TestSpec, engine: Engine, is_physical: bool, opt_in: bool) -> Option<String> {
    if !spec.gpu_direct {
        return None;
    }
    if engine != Engine::Passthrough {
        return Some(format!("Refused: {}: gpu_direct requires the NVMe passthrough engine.", spec.name));
    }
    if !is_physical {
        return Some(format!("Refused: {}: gpu_direct requires a raw NVMe target.", spec.name));
    }
    if !opt_in {
        return Some(format!("Refused: {}: gpu_direct is device-risky and requires explicit MAPIO_GPU_DIRECT_ENABLE=1 opt-in.", spec.name));
    }
    None
}

pub(super) fn passthrough_run_refusal(t: &Tuning, physical: bool, sprandom: bool, unbuffered: bool) -> Option<String> {
    if t.engine != Engine::Passthrough {
        return None;
    }
    if !physical {
        return Some("Refused: the passthrough engine sends NVMe commands to a raw device; choose a raw NVMe disk target, or use the default engine for a test file.".into());
    }
    if sprandom {
        return Some("Refused: SPRandom preconditioning runs on the file engine, not the passthrough engine; precondition in a separate run.".into());
    }
    if t.registered || t.poll != PollMode::None || t.submit_batch > 0 || t.reap_min > 0 || t.reap_max > 0 {
        return Some("Refused: the passthrough engine runs its own submission ring; registered buffers, completion polling and the submit or reap batch settings are for the native and IoRing engines. Clear them for a passthrough run.".into());
    }
    if !unbuffered {
        return Some("Refused: the passthrough engine has no OS cache, so a cached (buffered) run cannot be what it measures; turn unbuffered on.".into());
    }
    None
}

/// Row-level refusals for the passthrough engine: the blocking QD1 path and flushes do not go through it, and
/// write-through has no passthrough equivalent in MapIO (no FUA bit is sent), so a writing row with it on is refused.
pub(super) fn passthrough_row_refusal(t: &Tuning, sp: &TestSpec, sync_q1: bool, write_through: bool) -> Option<String> {
    if t.engine != Engine::Passthrough {
        return None;
    }
    let n = &sp.name;
    if super::use_sync(sync_q1, sp.qd.max(1) as usize) {
        return Some(format!("Refused: {n}: the blocking QD1 path (sync Q1 at queue depth 1) does not use the passthrough engine; turn sync Q1 off."));
    }
    if sp.flush || sp.fsync_every.unwrap_or(0) > 0 {
        return Some(format!("Refused: {n}: a flush or fsync is not sent by the passthrough engine; remove it from the row."));
    }
    if write_through && sp.read_pct < 100 {
        return Some(format!("Refused: {n}: write-through has no passthrough equivalent in MapIO (no FUA bit is sent), so the writes would not be what the setting asks; turn write-through off for a passthrough run."));
    }
    None
}

#[derive(Deserialize, Serialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum LoopMode {
    #[default]
    Batch,
    Lookaside,
}

#[derive(Deserialize, Serialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Stats {
    #[default]
    Full,
    Lean,
}

#[derive(Deserialize, Serialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Clock {
    #[default]
    Submit,
    Batch,
}

#[derive(Deserialize, Serialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    #[default]
    Normal,
    AboveNormal,
    Highest,
}
impl Priority {
    /// The THREAD_PRIORITY_* value to set (ABOVE_NORMAL 1, HIGHEST 2, processthreadsapi.h); None = leave it alone.
    pub(super) fn level(self) -> Option<i32> {
        match self {
            Priority::Normal => None,
            Priority::AboveNormal => Some(1),
            Priority::Highest => Some(2),
        }
    }
}

#[derive(Deserialize, Serialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum OpenMode {
    #[default]
    Mapio,
    Diskspd,
}

pub(super) fn is_default_tuning(t: &Tuning) -> bool {
    *t == Tuning::default()
}

/// Access rights of a worker's handle on the test file. "mapio": GENERIC_READ, plus GENERIC_WRITE when the test
/// writes (the engine's own choice). "diskspd": as DiskSpd's threadFunc (IORequestGenerator.cpp v2.2): GENERIC_READ
/// for a read-only test, GENERIC_WRITE for a write-only one, both for a mix; a write-only handle also gets
/// FILE_READ_ATTRIBUTES, which the identity check (GetFileInformationByHandle) needs and which does not change the
/// I/O path.
pub(super) fn open_access(mode: OpenMode, read_pct: u32) -> u32 {
    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const FILE_READ_ATTRIBUTES: u32 = 0x0080;
    let write = read_pct < 100;
    match mode {
        OpenMode::Mapio => GENERIC_READ | if write { GENERIC_WRITE } else { 0 },
        OpenMode::Diskspd if !write => GENERIC_READ,
        OpenMode::Diskspd if read_pct == 0 => GENERIC_WRITE | FILE_READ_ATTRIBUTES,
        OpenMode::Diskspd => GENERIC_READ | GENERIC_WRITE,
    }
}

/// Whether worker handles carry FILE_FLAG_RANDOM_ACCESS (MapIO always did; DiskSpd only with -fr, which CDM does
/// not pass).
pub(super) fn open_random_hint(mode: OpenMode) -> bool {
    mode == OpenMode::Mapio
}

/// `clock = batch` starts a resubmitted request at its completion batch's stamp, which is before a pace due time or a
/// think-time end, so intended latency would fall below submit latency. A row that combines them is refused.
/// `cycles` reads QueryThreadCycleTime on Windows, and on x86_64 Linux the thread's CPU time at the TSC rate (reference
/// cycles, see sys_unix::thread_cycles). Where neither exists the run is refused with this reason, instead of running
/// and saving no cycle counts.
pub(super) fn cycles_refusal(t: &Tuning, thread_cycles_available: bool) -> Option<&'static str> {
    if t.cycles && !thread_cycles_available {
        Some("Cycles needs QueryThreadCycleTime, which this platform does not provide: the run would record no cycle counts. Turn the cycles switch off.")
    } else {
        None
    }
}

/// The start-of-run probe for `cycles`: the platform has a counter, but this read must also work now (on x86_64 Linux that
/// needs the TSC calibration and the thread CPU clock). If it does not, the run is refused before any worker starts.
pub(super) fn cycles_probe(read: impl FnOnce() -> Option<u64>) -> Result<(), &'static str> {
    match read() {
        Some(_) => Ok(()),
        None => Err("Cycles could not read the cycle counter on this machine (the TSC calibration or the thread CPU clock failed): the run would record no cycle counts. Turn the cycles switch off."),
    }
}

pub(super) fn clock_batch_conflict(t: &Tuning, sp: &TestSpec) -> Option<&'static str> {
    if t.clock == Clock::Batch && (sp.rate_iops.is_some() || sp.rate_mbps.is_some() || sp.think_us.unwrap_or(0) > 0) {
        Some("Clock = batch cannot be combined with a rate cap or think time: the batch stamp precedes the due time, so intended latency would read below submit latency. Use the default clock.")
    } else {
        None
    }
}

/// The blocking QD1 path (`sync` = `use_sync`) reads neither the completion loop nor the batch clock. A row that sets
/// either one and runs there would report it with no effect, so the run is refused instead.
pub(super) fn sync_path_conflict(t: &Tuning, sync: bool) -> Option<&'static str> {
    if sync && t.loop_mode == LoopMode::Lookaside {
        Some("Loop = lookaside does nothing on the blocking QD1 path (sync_q1 at queue depth 1): that path has no completion loop to change. Use the default loop, or raise the queue depth.")
    } else if sync && t.clock == Clock::Batch {
        Some("Clock = batch does nothing on the blocking QD1 path (sync_q1 at queue depth 1): that path stamps every request itself. Use the default clock, or raise the queue depth.")
    } else {
        None
    }
}

/// A rate of 0 would mean three things (the pacer's 1 IOPS, "unpaced" in the fio export, a cap that never lets a request
/// through): it is refused. Leave the field empty for no cap.
#[allow(clippy::neg_cmp_op_on_partial_ord)] // NaN must be rejected here, and the negated comparison is what rejects it
pub(super) fn zero_rate(sp: &TestSpec) -> Option<&'static str> {
    if sp.rate_iops == Some(0) || sp.rate_mbps.is_some_and(|m| !(m > 0.0)) {
        Some("A rate cap of 0 is not a rate: leave the rate empty for no cap.")
    } else {
        None
    }
}

/// The latency definition a pass reports (`TestResult::lat_stamp`).
pub(super) fn lat_stamp_of(sync: bool, per_entry: bool, flush: bool, t: &Tuning) -> &'static str {
    if t.stats == Stats::Lean {
        "none"
    } else if sync {
        "sync"
    } else if t.clock == Clock::Batch {
        "turnaround"
    } else if per_entry || flush {
        "per_entry"
    } else {
        "batch"
    }
}

/// Whether a pass's achieved queue depth can be judged: only when latency runs from submit to the completion stamp
/// (batch or sync), and not for split-bytes or flush tests.
pub(super) fn qd_judged(lat_stamp: &str, split_bytes: bool, flush: bool) -> bool {
    matches!(lat_stamp, "batch" | "sync") && !split_bytes && !flush
}

/// The lookaside loop's wait (DiskSpd's rule): look without waiting while a request is ready to submit; otherwise
/// block, waking at least every 100 ms (MapIO's bin horizon and stop checks need the wake).
pub(super) fn lookaside_wait_ms(ready: usize, may_submit: bool) -> u32 {
    if ready > 0 && may_submit {
        0
    } else {
        100
    }
}
