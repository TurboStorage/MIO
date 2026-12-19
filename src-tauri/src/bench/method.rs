//! Reviewer methods: MapIO's own engine copying another tool's method (its test list, timing, pinning, write data
//! and statistic), so a run can be read against that tool's own numbers. Every method says what it copies and what
//! it changes. A method run is MapIO's engine, not the tool's binary.
//!
//! The method id is stored on the run (`BenchConfig::method`, `BenchRun::method`) and compared like the other settings.

use super::{Affinity, BenchConfig, Clock, HeadlinePolicy, TestSpec, Tuning};

/// Native: MapIO's engine copies the method. External: the method is run by the other tool's own program.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub enum MethodKind {
    Native,
    External,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct MethodInfo {
    pub id: &'static str,
    pub tool: &'static str,
    pub tool_version: &'static str,
    pub title: &'static str,
    /// What the method copies from the tool.
    pub copies: &'static str,
    /// How this mode differs from the tool. Never empty.
    pub differs: &'static str,
    /// The statistic the tool reports, and the label it is shown under.
    pub statistic: &'static str,
    pub kind: MethodKind,
    /// The headline a run of this method reports: the same value the method's config carries (see `headline_policy` on
    /// `method_config`). The UI words its headline from this, never from a fixed "median".
    pub headline_policy: HeadlinePolicy,
    /// The one file span the method accepts, in MiB, when the tool fixes it (ATTO's 256 MiB file, AS SSD's 1 GB). None
    /// = any span. The editor sends this size when the method is chosen, so the method can be picked from a default profile.
    pub file_mb: Option<u64>,
}

const CDM_ID: &str = "cdm-9.0.3";
const CDM_PROFILES: [&str; 2] = ["default", "nvme"];
/// Measured seconds per test, and the uncounted prep pass (CDM's MeasureTime=5 and its 5 s "Preparing" pass).
const CDM_MEASURE_S: u64 = 5;
/// Pause between tests, ms (CDM's IntervalTime; the 5 s value is the one this method is set to, not read from the ini).
const CDM_GAP_MS: u64 = 5000;

/// Every reviewer method, in display order. Ids are unique.
pub fn methods() -> Vec<MethodInfo> {
    let mut all = vec![MethodInfo {
        id: CDM_ID,
        tool: "CrystalDiskMark",
        tool_version: "9.0.3",
        title: "CrystalDiskMark 9.0.3 method (MapIO engine)",
        copies: "CrystalDiskMark 9.0.3's test list for its default and NVMe profiles, each row measured as a read and then as a write; \
its 5 s measured window per test; its uncounted 5 s prep pass before the measured passes; its pause between tests; its \
no-caching open (no write-through); its round-robin pinning (DiskSpd -ag); blocking I/O at one request per thread \
(DiskSpd -o1); its random source block for writes (DiskSpd -Z<block size>); its 1 GiB file span.",
        differs: "MapIO's own method reports the median with its spread. CDM reports the best of its measured passes, so this mode's \
headline is the best run, labelled \"CrystalDiskMark best run\", and the median is shown beside it. MapIO's burst rule (ramp of at \
least 2 s, window of at least 5 s and at least 1M I/Os) is NOT applied inside this mode: the windows are CDM's 5 s. CDM's second \
number, the lowest latency across its passes, is not reported. The NVMe profile's random test is Q32 T16 per the CDM 9.0.3 \
source; the cdm_match harness runs the same Q32 T16. This is MapIO's engine copying the method, not CDM's own binary: CDM's score is the \
exit code of a patched DiskSpd and its latency comes from shared memory, so these are not CDM's numbers. Burst only: no \
whole-drive fill; the file span (default 1 GiB) is the only data written before the tests. Three measured passes per test \
(repeat 3): CDM 9.0.3's default TestCount index 2 means 3 passes (passes = index + 1, DiskMarkDlg.cpp at commit 0ceaa7aee). \
The headline is the best of the 3 passes, as CDM reports it; the median of the same 3 passes is stored beside it.",
        statistic: "CrystalDiskMark best run: the highest MB/s over the 3 measured passes, not the median.",
        kind: MethodKind::Native,
        headline_policy: HeadlinePolicy::Peak,
        file_mb: None,
    }, MethodInfo {
        id: ATTO_ID,
        tool: "ATTO Disk Benchmark",
        tool_version: "4.01.0f1",
        title: "ATTO Disk Benchmark 4.01.0f1 method (MapIO engine)",
        copies: "ATTO's I/O size sweep from 512 B to 8 MiB, doubling (15 sizes), each size written then read (the reference ATTOQD1.bmk); \
its 256 MiB test file; QD1; Direct I/O on (unbuffered); Bypass Write Cache off (no write-through); about 4 s per size and \
direction, time-based over the small file; sequential I/O; Verify and Run Continuously off.",
        differs: "MapIO's engine, not ATTO's binary. Gaps: (1) ATTO's clock is _ftime64 in 1/100 s with a Windows tick of about \
15.6 ms, and each phase starts on a tick; MapIO uses its submit clock with no tick alignment. (2) Direct I/O needs whole \
logical sectors: on a volume with 4,096-byte sectors the 512 B, 1 KiB and 2 KiB sizes cannot run unbuffered, so MapIO skips them \
and lists each with its reason in the run (skipped rows); on a 512-byte-sector volume all 15 sizes run. (3) ATTO stops once at least 4 s have passed, checking the clock every 1,000 I/Os and at each pass end; MapIO runs a \
fixed 4 s window, and the 5 s floor of MapIO's burst rule is not applied in this mode. (4) ATTO's QD1 is overlapped I/O with \
one request outstanding; MapIO's QD1 uses its default loop, not the blocking path. (5) ATTO reports MB/s and IO/s in binary \
units (1 MB = 2^20 bytes); MapIO's display is decimal, so its MB/s figure is 4.86% higher than ATTO's for the same bytes. \
(6) The qd4 profile is NOT built: the research file has no QD4 settings for ATTO. (7) ATTO's data pattern is not in the \
research file; MapIO writes random data. (8) Burst only: the reads and writes stay inside the 256 MiB file; no whole-drive \
fill. One pass per test (repeat 1).",
        statistic: "ATTO's own figure: bytes divided by elapsed time per size and direction, in binary MB/s and IO/s. MapIO shows \
the median of its passes (one pass here), in decimal MB/s.",
        kind: MethodKind::Native,
        headline_policy: HeadlinePolicy::Median,
        file_mb: Some(ATTO_FILE_MB),
    }, MethodInfo {
        id: AS_SSD_ID,
        tool: "AS SSD Benchmark",
        tool_version: "2.0.7316",
        title: "AS SSD 2.0.7316 method (MapIO engine)",
        copies: "AS SSD's Seq 1 MiB, 4K and 4K-64Thrd rows, each measured as a read and as a write; synchronous unbuffered I/O \
(no OS cache, one request at a time at QD1); 64 threads for the 4K-64Thrd row; random write data; the 1 s pause between \
tests; the 1 GB test size.",
        differs: "MapIO's engine, not AS SSD's binary. Gaps: (1) Acc.time (4 KiB random reads over the WHOLE disk) is NOT copied: \
it reads the whole disk, which burst-only testing does not do, so it is omitted. The reads here stay inside the small test \
file. (2) 4K-64Thrd: 64 threads share one file span here, not one file per thread, and the figure is wall-clock over the \
window, not the average of AS SSD's 64 per-thread timers (that average overstates throughput when threads finish unevenly). \
(3) AS SSD sizes its 4K work by fixed counts (262,144 writes per GB at QD1; 4,096 per GB per thread); MapIO runs each test for \
a fixed 5 s window instead. (4) Seq 1 MiB: AS SSD writes the whole file once in 16 MiB chunks; here each write is a 5 s window \
at 1 MiB. (5) AS SSD's uncounted seq read pass and its repeat-to-5 s averaging are NOT copied: warmup is a run-level pass, \
not one row. (6) The 5% QPC drift abort and AS SSD's score weights are NOT copied. (7) The 1 GB test size is taken as 1024 MiB \
(the unit is UNVERIFIED). (8) The 1 s pause between tests is copied as gap_ms 1000. (9) MapIO's statistic is the median of \
its passes (one pass here), not AS SSD's average. One pass per test (repeat 1).",
        statistic: "AS SSD's figures are a mix: the seq read averages its passes, the 4K writes are single timed runs, and the \
4K-64Thrd figure averages per-thread timers. MapIO shows the median of its passes (one pass here), in decimal MB/s, and not \
AS SSD's score.",
        kind: MethodKind::Native,
        headline_policy: HeadlinePolicy::Median,
        file_mb: Some(AS_SSD_SIZE_MB),
    }, MethodInfo {
        id: ANVIL_ID,
        tool: "Anvil's Storage Utilities",
        tool_version: "1.1.0",
        title: "Anvil's Storage Utilities 1.1.0 method (MapIO engine)",
        copies: "Anvil's test list: reads Seq 4MB, 4K QD1, 4K QD4, 4K QD16, 32K and 128K; writes Seq 4MB, 4K QD1, 4K QD4 and 4K QD16; \
time-based runs (12 s reads, 10 s writes); the compressibility profile (incompressible, 100%, by default; 0-fill).",
        differs: "MapIO's engine, not Anvil's binary. Gaps: (1) Anvil's read time is 12.5 s; MapIO's times are whole seconds, so \
reads run 12 s (the 0.5 s is NOT copied). Writes are 10 s, as Anvil. (2) Anvil's 640 MB write cap is NOT enforced: a write \
runs for 10 s whatever it moves, so a fast drive can write more than 640 MB. The cap is recorded here as text only; no engine \
field exists for it. (3) Anvil's single run is MapIO's repeat 1, and MapIO shows the median of its passes (one pass here). \
(4) Compressibility: only 0-fill (zero data) and incompressible (100%, random data) are built. The 8%, 25%, 46% and 67% \
indexes are NOT built: Anvil's index-to-percent mapping was not traced. (5) The 32K and 128K read rows have no queue depth or \
access pattern in the research file; MapIO runs them as sequential QD1 (UNVERIFIED). (6) The 4K PHY variants, mixed I/O, TRIM \
and the endurance mode are NOT built. (7) Anvil's buffering is not in the research file; MapIO runs unbuffered (UNVERIFIED for \
Anvil). (8) The sizes read as MiB (4 MB is taken as 4 MiB; the unit is UNVERIFIED). (9) The test file is the caller's span, \
not Anvil's Bench_1GB file.",
        statistic: "Anvil reports a single run per test. MapIO shows the median of its passes (one pass here), in decimal MB/s and IO/s.",
        kind: MethodKind::Native,
        headline_policy: HeadlinePolicy::Median,
        file_mb: None,
    }];
    all.extend(engine_infos());
    all.push(drive_map_info());
    all
}

pub const ATTO_ID: &str = "atto-4.01";

/// A run that keeps going when some of its sizes cannot run on this volume: rows whose block size is not a whole number of
/// logical sectors (unbuffered I/O) are dropped before the run and named, instead of refusing the whole run. Set by the config's
/// own switch, or by the ATTO method (profiles saved before the switch existed); never for a run with a sweep plan, whose
/// planned rows are checked as before.
pub fn skips_sub_sector_rows(cfg: &BenchConfig) -> bool {
    cfg.sweep.is_none() && (cfg.skip_sub_sector_rows || cfg.method.as_deref() == Some(ATTO_ID))
}

/// Splits rows into the ones that fit `sector` and a reason for each one that does not. No sector read keeps every row.
pub fn sector_fit_rows(rows: Vec<TestSpec>, sector: Option<u64>) -> (Vec<TestSpec>, Vec<String>) {
    let Some(sector) = sector.filter(|s| *s > 0) else { return (rows, Vec::new()) };
    let mut skipped = Vec::new();
    let kept = rows
        .into_iter()
        .filter(|t| {
            let fits = t.is_phase_step() || t.bs % sector == 0;
            if !fits {
                skipped.push(format!("{}: block size {} bytes is smaller than or not a multiple of the volume's {sector}-byte logical sector, which unbuffered I/O needs; not run", t.name, t.bs));
            }
            fits
        })
        .collect();
    (kept, skipped)
}
/// ATTO's test file , in MiB.
const ATTO_FILE_MB: u64 = 256;
/// ATTO's time per size per direction, seconds (the 1,000-I/O clock check is not copied).
const ATTO_SECS: u64 = 4;
const ATTO_PROFILES: [&str; 1] = ["qd1"];

const AS_SSD_ID: &str = "as-ssd-2.0.7316";
/// AS SSD's 1 GB test size, in MiB (the GB-to-MiB unit is UNVERIFIED; 1 GB is taken as 1024 MiB).
const AS_SSD_SIZE_MB: u64 = 1024;
/// Measured seconds per test (MapIO's time-based window; AS SSD uses fixed counts for its 4K tests).
const AS_SSD_SECS: u64 = 5;
/// The 1 s pause between AS SSD tests.
const AS_SSD_GAP_MS: u64 = 1000;
const AS_SSD_PROFILES: [&str; 1] = ["1gb"];

const ANVIL_ID: &str = "anvil-1.1.0";
/// Anvil's read time is 12.5 s; whole seconds only, so 12 s.
const ANVIL_READ_S: u64 = 12;
/// Anvil's write time, seconds. The 640 MB write cap is NOT enforced.
const ANVIL_WRITE_S: u64 = 10;
#[cfg(test)]
const ANVIL_PROFILES: [&str; 2] = ["incompressible", "0-fill"];

// Native engine methods: MapIO's engine copying one storage engine's measurement rules as far as MapIO's own options
// allow. Every row runs as a read and then a write, over a small file, under the burst rule (ramp 2 s, window 5 s, by time, no
// I/O floor) so that the engines are compared on equal terms. Clock: the Submit clock for every method.
const FIO_ID: &str = "fio-3.43";
const DISKSPD_ID: &str = "diskspd-2.3";
const IOMETER_ID: &str = "iometer-1.1";
const ELBENCHO_ID: &str = "elbencho-3.x";
const VDBENCH_ID: &str = "vdbench-5.04";
const SPDK_ID: &str = "spdk-perf";

/// One engine method: its id and the label its runs carry.
struct EngineMethod {
    id: &'static str,
    label: &'static str,
}

const ENGINE_METHODS: [EngineMethod; 6] = [
    EngineMethod { id: FIO_ID, label: "fio 3.43 MB/s (MapIO engine)" },
    EngineMethod { id: DISKSPD_ID, label: "DiskSpd 2.3 MB/s (MapIO engine)" },
    EngineMethod { id: IOMETER_ID, label: "Iometer 1.1.0 MB/s (MapIO engine)" },
    EngineMethod { id: ELBENCHO_ID, label: "elbencho v3.4-3 MB/s (MapIO engine)" },
    EngineMethod { id: VDBENCH_ID, label: "vdbench 5.04.07 MB/s (MapIO engine)" },
    EngineMethod { id: SPDK_ID, label: "SPDK nvme perf v26.09 MB/s (MapIO engine)" },
];

/// True for a method that copies another tool's measurement rules (the six native engine parity methods). Their ramp is the
/// fixed 2 s the burst rule names; the settle-driven ramp is only for MapIO's own methods (the drive map, runs with no method).
pub fn is_parity_method(id: Option<&str>) -> bool {
    id.is_some_and(|m| ENGINE_METHODS.iter().any(|e| e.id == m))
}

/// The engine methods' profiles. Each profile is one row, measured as a read test and then a write test.
const ENGINE_PROFILES: [&str; 3] = ["rnd4k-q32", "seq1m-q8", "rnd4k-q1"];
/// The burst rule: a fixed ramp of 2 s and a window of 5 s, by time (no I/O or byte floor), seeded from the burst settings'
/// defaults; the run's own settings can raise them.
const ENGINE_RAMP_S: u64 = super::burst_protocol::DEFAULT_MIN_RAMP_SECS;
const ENGINE_SECS: u64 = super::burst_protocol::DEFAULT_MIN_WINDOW_SECS;
/// Burst methods: at least 5 repeats of each row, with 5 s idle gaps between tests and repeats.
const BURST_REPEATS: u32 = 5;
const BURST_GAP_MS: u64 = 5000;

/// Pinning for the burst methods: round_robin with 4 or more workers, none for one worker.
pub fn burst_affinity(workers: u32) -> Affinity {
    if workers >= 4 {
        Affinity::RoundRobin
    } else {
        Affinity::None
    }
}

fn engine_row(profile: &str) -> Result<Row, String> {
    let row = |name, bs, qd, seq| Row { name, bs, qd, threads: 1, seq };
    match profile {
        "rnd4k-q32" => Ok(row("RND 4KiB Q32 T1", 4096, 32, false)),
        "seq1m-q8" => Ok(row("SEQ 1MiB Q8 T1", 1 << 20, 8, true)),
        "rnd4k-q1" => Ok(row("RND 4KiB Q1 T1", 4096, 1, false)),
        other => Err(format!("Refused: the engine methods have the profiles {}; \"{other}\" is not one of them.", ENGINE_PROFILES.join(", "))),
    }
}

fn engine_config(e: &EngineMethod, drive: &str, size_mb: u64, profile: &str) -> Result<BenchConfig, String> {
    if size_mb == 0 {
        return Err("Refused: the file span must be at least 1 MiB.".into());
    }
    let r = engine_row(profile)?;
    let mut tests = Vec::new();
    for (read_pct, tag) in [(100u32, "read"), (0u32, "write")] {
        tests.push(TestSpec {
            name: format!("{} {tag}", r.name),
            bs: r.bs,
            qd: r.qd,
            threads: r.threads,
            seq: r.seq,
            read_pct,
            secs: Some(ENGINE_SECS),
            ramp: Some(ENGINE_RAMP_S),
            ..Default::default()
        });
    }
    Ok(BenchConfig {
        drive: drive.into(),
        size_mb,
        secs: ENGINE_SECS,
        tests,
        label: label_with_profile(e.label, profile),
        method: Some(e.id.into()),
        // The six native engine parity methods run under the burst protocol (ramp, window, file span).
        burst_protocol: true,
        headline_policy: HeadlinePolicy::Median,
        repeat: BURST_REPEATS,
        gap_ms: BURST_GAP_MS,
        // Every engine method runs unbuffered, with no write-through, at QD1 on the overlapped path.
        unbuffered: true,
        write_through: false,
        sync_q1: false,
        affinity: burst_affinity(r.threads),
        pattern: "random".into(),
        // The Submit clock (MapIO's default): the clock is read right before each submit.
        tuning: Tuning { clock: Clock::Submit, ..Default::default() },
        ..Default::default()
    })
}

/// The drive map : a matrix of burst rows over queue depth, read share and block size. Its
/// cells and order are in `drive_map`; the recovery gaps (by write time) are inserted when the run is planned
/// (`runner::burst_plan_rows`). Not a tool's method: MapIO's own matrix.
pub const DRIVE_MAP_ID: &str = "drive-map";
/// Repeats of the whole matrix by default: one pass. The operator sets more (`BenchConfig::drive_map_repeats`, up to
/// `drive_map::MAX_REPEATS`); each repeat is the full schedule, expanded before the recovery gaps are planned.
const DRIVE_MAP_REPEATS: u32 = 1;

fn drive_map_info() -> MethodInfo {
    MethodInfo {
        id: DRIVE_MAP_ID,
        tool: "Drive map",
        tool_version: "1",
        title: "Drive map (MapIO matrix)",
        copies: "Nothing from another tool: MapIO's own matrix of burst rows. Profile full: queue depth 1 to 512, read share 0 to 100 % in steps of 25, and 15 block sizes from 512 B to 8 MiB (750 cells: every block size, queue depth and read share, 8 MiB at queue depth 512 included). Profile coarse: queue depth 1, 4, 16, 64, 256, read share 0, 50, 100 %, and 6 block sizes from 4 KiB to 4 MiB (90 cells). Every cell is a burst row: ramp 2 s (settling up to 10 s), window 5 s, by time, with no I/O or byte floor; the numbers are the burst settings.",
        differs: "Not a copy of a tool: one thread per cell, random offsets, a small file (the file span), and MapIO's Submit clock. Read-only cells run first; an idle plus a TRIM of the test file is inserted before the next write cell once 60 s of write time (a burst setting) has gone by, and after a cache cliff a write row waits for a recovery idle. A write row ends when its fast cache gives out (flag cache_cliff_reached). Repeats are one pass by default; the operator can run the whole matrix up to 10 times, and each repeat is tagged with its index (test spec `drive_map_repeat`). With rotation on, repeat k starts each order group (read-only cells, then write cells) at offset k x group length / repeats, so a cell's position spreads across the repeats and the large-block high-QD write cell does not run last in every repeat. A cell whose block is smaller than the drive's logical sector is skipped with its reason (run record `skipped_cells`), not run.",
        statistic: "Per cell: MapIO's median and percentiles over the window, with its IO count and bytes, as for the burst rows.",
        kind: MethodKind::Native,
        headline_policy: HeadlinePolicy::Median,
        file_mb: None,
    }
}

/// The drive map's run config for a profile: the cells in run order, each a time-based burst row, and the burst protocol
/// on. The recovery gaps are applied by the run's plan.
fn drive_map_config(drive: &str, size_mb: u64, profile: &str) -> Result<BenchConfig, String> {
    if size_mb == 0 {
        return Err("Refused: the file span must be at least 1 MiB.".into());
    }
    let cells = super::drive_map::cells(profile)?;
    let tests: Vec<TestSpec> = cells.iter().map(super::drive_map::cell_test).collect();
    Ok(BenchConfig {
        drive: drive.into(),
        size_mb,
        secs: super::burst_protocol::DEFAULT_MIN_WINDOW_SECS,
        tests,
        label: format!("Drive map ({profile})"),
        method: Some(DRIVE_MAP_ID.into()),
        burst_protocol: true,
        headline_policy: HeadlinePolicy::Median,
        repeat: DRIVE_MAP_REPEATS,
        drive_map_repeats: DRIVE_MAP_REPEATS,
        drive_map_rotate: false,
        gap_ms: BURST_GAP_MS,
        unbuffered: true,
        write_through: false,
        sync_q1: false,
        affinity: burst_affinity(1),
        pattern: "random".into(),
        tuning: Tuning { clock: Clock::Submit, ..Default::default() },
        ..Default::default()
    })
}

fn engine_infos() -> Vec<MethodInfo> {
    vec![
        MethodInfo {
            id: FIO_ID,
            tool: "fio",
            tool_version: "3.43",
            title: "fio 3.43 method (MapIO engine)",
            copies: "fio 3.43's measurement rules as its source states them (stat.c, stat.h): latency is clat, from submission \
to completion; the ramp's I/Os are left out of the statistics (its stat.c rule); direct I/O on (unbuffered); one thread per \
job; the percentile is read at a bucket midpoint, as MapIO's own percentile reading is (stats.rs). The burst rule replaces \
fio's run length: ramp 2 s, window 5 s, by time with no I/O floor, over a small file.",
            differs: "Gaps (NOT copied, and why): (1) Clock: fio's clocksource is set per job (its Windows default is UNVERIFIED), \
and fio's clat starts when the engine's queue call returns; MapIO's Submit clock reads the clock just before each submit, so \
the clock source is NOT copied. (2) Latency split: fio's slat, clat and lat (slat plus clat) are not built; this mode reports \
MapIO's submit-to-completion latency only. (3) Histogram: fio 3.43's 1,856-bucket layout (64 buckets in each of 29 \
power-of-two groups), its json+ bins and its default percentile list (which has no 99.999) are NOT copied; MapIO's own \
buckets are used, so a percentile can differ from fio's by about one bucket of either layout. (4) Ramp: fio's ramp_time adds \
to wall time (HOWTO:705-716, UNVERIFIED by a run), so the wall time is MapIO's, NOT fio's. (5) Engine: fio's windowsaio code \
is NOT run; this is MapIO's I/O path copying fio's rules, not fio's binary. (6) steadystate and the batch-submit settings are \
NOT used.",
            statistic: "fio's clat percentiles (median, p99, p99.99) and IOPS and bandwidth per direction. MapIO shows the median \
of its passes (up to 5 passes here) and its own percentiles, not fio's per-run figures.",
            kind: MethodKind::Native,
            headline_policy: HeadlinePolicy::Median,
            file_mb: None,
        },
        MethodInfo {
            id: DISKSPD_ID,
            tool: "DiskSpd",
            tool_version: "2.3",
            title: "DiskSpd 2.3 method (MapIO engine)",
            copies: "DiskSpd's pinning (-ag, round-robin across cores, per the 2.0.21a help) under the burst rule: round_robin at 4 or more workers, none at one (every engine profile is one worker, so none); unbuffered I/O (-S, no \
write-through, not -Sh); the queue depth and thread count of each profile set explicitly (not DiskSpd's default of 2 \
outstanding I/Os); and its latency statistic from -L (per-I/O timing, reported as percentiles and an average). The burst \
rule replaces DiskSpd's -W warm-up and -d duration: ramp 2 s, window 5 s, by time with no I/O floor, over a small file.",
            differs: "Gaps (NOT copied, and why): (1) Clock: DiskSpd's timer is QPC per the reference, and that is UNVERIFIED for \
2.0.21a and 2.3; where its per-I/O start stamp sits is also UNVERIFIED. MapIO's Submit clock is used, so the timer is NOT \
copied. (2) Histogram: DiskSpd's <Latency> bucket edges and its percentile list are UNVERIFIED for 2.3 (the 2.0.21a help \
gives neither); MapIO's own buckets are used and NOT DiskSpd's. (3) Warm-up: DiskSpd's -W default is 5 s (2.0.21a help), \
and whether -W sits inside -d is UNVERIFIED; this mode runs MapIO's 2 s ramp, and DiskSpd's 5 s warm-up is NOT copied. (4) \
Write data: DiskSpd's -Z random source block is NOT copied; MapIO writes its own random data. (5) The stock DiskSpd 2.3 \
binary is NOT run, and CrystalDiskMark's patched copy (its -A option and its shared-memory latency) is NOT copied. (6) DiskSpd's \
-D IOPS series and its -g byte throttle are NOT built.",
            statistic: "DiskSpd's MB/s and IOPS over the -d window and its <Latency> percentiles (median, p99, p99.99) per run. MapIO \
shows the median of its passes (up to 5 passes here), not DiskSpd's per-run figures.",
            kind: MethodKind::Native,
            headline_policy: HeadlinePolicy::Median,
            file_mb: None,
        },
        MethodInfo {
            id: IOMETER_ID,
            tool: "Iometer",
            tool_version: "1.1.0",
            title: "Iometer 1.1.0 method (MapIO engine)",
            copies: "Iometer's Ramp Up Time of 2 s (the value the reference Syn 6 configs use) before anything is recorded; one worker \
per thread, with the profile's queue depth as Iometer's outstanding I/Os per worker; the transfer size and the read and \
random settings of each profile (% Read, % Random); and its statistic columns: IOps, MBps (Decimal) and Average Response \
Time. The burst rule replaces Iometer's Run Time: ramp 2 s, window 5 s, by time with no I/O floor.",
            differs: "Gaps (NOT copied, and why): (1) Clock: Iometer's timer is UNVERIFIED in the reference; MapIO's Submit clock \
is used, so the timer is NOT copied. (2) Latency definition: Iometer's Average Response Time includes buffer fill and \
queueing, not device time alone (reference), so the two averages are NOT the same quantity. (3) Histogram: Iometer's 21 \
coarse buckets (0 to 50 us up to 10 s or more) are NOT built, and Iometer has no percentile, so the median, p99 and p99.99 \
columns are OMITTED for this mode. (4) Ramp: whether Iometer's Run Time includes Ramp Up Time is UNVERIFIED; the run length \
is MapIO's, NOT Iometer's. (5) Dynamo: the Dynamo process and its automatic disk workers (one per CPU) are NOT run; MapIO's own \
threads are used. (6) Run Time 0 (run until stopped) is NOT used.",
            statistic: "Iometer's IOps and MBps (Decimal) and its Average Response Time per result row. The parity view shows IOPS, \
decimal MB/s and average response time only, because the median, p99 and p99.99 columns are OMITTED for Iometer. MapIO's \
IOPS and MB/s are medians of its passes (up to 5 passes here).",
            kind: MethodKind::Native,
            headline_policy: HeadlinePolicy::Median,
            file_mb: None,
        },
        MethodInfo {
            id: ELBENCHO_ID,
            tool: "elbencho",
            tool_version: "v3.4-3 (GitHub latest release, published 2026-12-09; read 2026-12-12)",
            title: "elbencho v3.4-3 method (MapIO engine)",
            copies: "elbencho's latency window: the start stamp is taken at submit and the end at completion on its async path, so \
the Submit clock is the same window; its end-result figure, [last] (the last thread to finish), not [first]; direct I/O \
(--direct: FILE_FLAG_NO_BUFFERING on Windows); the queue depth set explicitly, with async I/O at a queue depth of 2 or more \
(the reference: --iodepth of 2 or more turns on async); its percentile keys 50, 99, 99.9 and 99.99 (--latpercent9s 2). The \
burst rule replaces --timelimit: ramp 2 s, window 5 s, by time with no I/O floor, over a small test file.",
            differs: "Gaps (NOT copied, and why): (1) Clock: elbencho uses steady_clock, a different timer from MapIO's Submit \
clock, so the timer is NOT copied; the two start stamps are close but are separate reads. (2) Histogram: elbencho's 2,560 \
slots (7 sub-bits: 128 exact 1 us slots, then 38 octaves of 64 sub-buckets, with an open top slot) and its rule that a printed \
percentile is the upper bound of its slot are NOT copied; MapIO's own buckets and midpoint reading are used. The open top \
slot's lower-bound JSON value has no MapIO equivalent. (3) Synchronous QD1: elbencho without --iodepth uses its synchronous \
path; MapIO runs QD1 on its overlapped path (sync_q1 off) for every engine method, so elbencho's QD1 path is NOT copied. (4) \
Ramp: elbencho has no ramp (its warm-up is a separate process, and the external path refuses ramp rows); the 2 s ramp is \
MapIO's, and elbencho's warm-up is NOT copied. (5) Run length: --timelimit, --randamount and --infloop are NOT used. (6) Units: \
elbencho's MiB/s base is UNVERIFIED; MapIO shows decimal MB/s, NOT elbencho's. (7) The CSV has no percentile columns and \
elbencho's JSON percentiles are marked EXPERIMENTAL; MapIO's percentiles are its own. (8) Version: the release this text was read \
against is v3.4-3 (GitHub latest, published 2026-12-09); MapIO's recorded fixture (external_fixtures/elbencho-3.4-version.txt) is 3.4-1, so it does not describe v3.4-3; the version is recorded with each result.",
            statistic: "elbencho's [last] IOPS, MiB/s and IO latency average (CSV), and its JSON percentiles (50, 99, 99.99). MapIO \
shows the median of its passes (up to 5 passes here) and its own percentiles.",
            kind: MethodKind::Native,
            headline_policy: HeadlinePolicy::Median,
            file_mb: None,
        },
        MethodInfo {
            id: VDBENCH_ID,
            tool: "Oracle vdbench",
            tool_version: "5.04.07",
            title: "Oracle vdbench 5.04.07 method (MapIO engine)",
            copies: "vdbench's warm-up rule: I/Os in the warm-up do not count toward its averages (warmup=, per the reference), \
the same rule as MapIO's ramp, which keeps ramp I/Os out of the statistics; its iorate=max (as fast as the threads allow); \
the profile's queue depth as vdbench's threads= (outstanding I/Os per workload, per the reference); the read percent, \
transfer size and random seek of each profile (rdpct, xfersize, seekpct); file targets only, never a device. The burst rule \
replaces elapsed and warmup: ramp 2 s, window 5 s, by time with no I/O floor.",
            differs: "Gaps (NOT copied, and why): (1) Clock: vdbench's timer is UNVERIFIED in the reference; MapIO's Submit clock \
is used, so the timer is NOT copied. (2) Histogram and percentiles: vdbench's histogram bucket edges and unit are UNVERIFIED \
for raw workloads, and its summary has no median or percentile column; the histogram is NOT read, so the median, p99 and \
p99.99 columns are OMITTED for this mode. (3) Averages: vdbench's resp, resp max and resp stddev are an average, a maximum and \
a deviation; they are NOT shown as MapIO medians. (4) Warm-up accounting: whether elapsed includes warmup is UNVERIFIED (the \
reference's examples use elapsed=7 and elapsed=5); the run length here is MapIO's. (5) Buffering: vdbench's no-buffer \
behaviour for a Windows file lun is UNVERIFIED; MapIO's unbuffered setting is used, NOT vdbench's. (6) Engine: the Java \
vdbench process, its JVM start and its parmfile are NOT run. (7) Raw device luns are NOT used under the file-only rule.",
            statistic: "vdbench's per-interval averages from its flatfile: i/o rate, MB/sec and resp (average response time). MapIO \
shows the median of its passes (up to 5 passes here) for IOPS and MB/s; the median, p99 and p99.99 columns are OMITTED, because \
vdbench's summary reports none.",
            kind: MethodKind::Native,
            headline_policy: HeadlinePolicy::Median,
            file_mb: None,
        },
        MethodInfo {
            id: SPDK_ID,
            tool: "SPDK nvme perf",
            tool_version: "v26.09 (GitHub latest release, published 2026-09-25; read 2026-12-12)",
            title: "SPDK nvme perf v26.09 method (MapIO engine)",
            copies: "spdk_nvme_perf's -L summary cutoffs (1, 10, 25, 50, 75, 90, 95, 98, 99, 99.5, 99.9, 99.99, 99.999, 99.9999 and \
99.99999 percent), of which this mode labels 50, 99 and 99.99; its warm-up rule (-a resets its statistics at the end of the \
warm-up), so the ramp is excluded from the statistics, as in MapIO; its average (total time over completed I/Os); its Total \
line of IOPS and MiB/s over the measured window; the profile's queue depth set explicitly (-q). The burst rule replaces -a \
and -t: ramp 2 s, window 5 s, by time with no I/O floor, over a small test file.",
            differs: "Gaps (NOT copied, and why): (1) Clock: SPDK reads spdk_get_ticks_hz (TSC) per I/O, a different timer from \
MapIO's Submit clock, so the timer is NOT copied; where SPDK's start stamp sits in its submit path is UNVERIFIED. (2) Latency: \
-L is software latency (the per-I/O tick difference); the device-reported latency (-l) is UNVERIFIED on the E18 and NOT \
copied. (3) Histogram: SPDK's log-linear histogram (v26.09 include/spdk/histogram_data.h: granularity 7, 128 buckets per power-of-two range) and its rule \
that a printed percentile is the bucket's upper edge (perf.c check_cutoff prints the end value), not interpolated, are NOT copied; MapIO's own buckets are used, so an \
SPDK percentile can sit up to one SPDK bucket above MapIO's. (4) Path: SPDK takes the controller away from the kernel driver \
and polls it from user space; that path is NOT copied, and MapIO uses its own I/O path. (5) Units: SPDK's MiB/s uses 2^20 \
bytes; MapIO shows decimal MB/s, NOT SPDK's MiB/s. (6) Run length: -d cannot be combined with -a and is NOT used; the window \
is MapIO's. (7) Core use: SPDK's busy-poll core is NOT copied.",
            statistic: "spdk_nvme_perf's Total line (IOPS, MiB/s, average us, min us, max us) and its -L cutoff percentiles (50, 99, \
99.99 here). MapIO shows the median of its passes (up to 5 passes here) and its own percentiles.",
            kind: MethodKind::Native,
            headline_policy: HeadlinePolicy::Median,
            file_mb: None,
        },
    ]
}

/// A test row with every field set explicitly (`TestSpec::default()` leaves `threads` at 0).
fn row_test(name: String, bs: u64, qd: u32, threads: u32, seq: bool, read_pct: u32, secs: u64) -> TestSpec {
    TestSpec { name, bs, qd, threads, seq, read_pct, secs: Some(secs), ..Default::default() }
}

/// A run's label: the method's name and its profile, so every method and profile pair has its own label. The editor
/// saves a profile under its label, so two profiles of one method must never share one (they would overwrite each other).
pub fn label_with_profile(base: &str, profile: &str) -> String {
    format!("{base}, {profile}")
}

/// A block size as the tools name it: "4 KiB", "8 MiB".
fn size_label(bs: u64) -> String {
    if bs >= 1 << 20 { format!("{} MiB", bs >> 20) } else if bs >= 1 << 10 { format!("{} KiB", bs >> 10) } else { format!("{bs} B") }
}

fn atto_config(drive: &str, size_mb: u64, profile: &str) -> Result<BenchConfig, String> {
    if profile != ATTO_PROFILES[0] {
        return Err(format!("Refused: ATTO 4.01.0f1 has the profile {} here; \"{profile}\" is not built (the research file has the QD1 settings only).", ATTO_PROFILES[0]));
    }
    if size_mb != ATTO_FILE_MB {
        return Err(format!("Refused: ATTO's test file is {ATTO_FILE_MB} MiB (the reference ATTOQD1.bmk); this method was given {size_mb} MiB."));
    }
    // ATTO's sizes are 512 B to 8 MiB, doubling: 15 sizes. A size smaller than the volume's logical sector cannot run
    // unbuffered; the runner skips those rows with their reasons (`sector_fit_rows`) instead of refusing the run.
    let mut tests = Vec::new();
    for k in 0..=14u32 {
        let bs = 512u64 << k;
        // ATTO writes a size, then reads it.
        for (read_pct, tag) in [(0u32, "write"), (100u32, "read")] {
            tests.push(row_test(format!("{} {tag}", size_label(bs)), bs, 1, 1, true, read_pct, ATTO_SECS));
        }
    }
    Ok(BenchConfig {
        drive: drive.into(),
        size_mb,
        secs: ATTO_SECS,
        tests,
        label: label_with_profile("ATTO per-size MB/s (MapIO engine)", profile),
        method: Some(ATTO_ID.into()),
        burst_protocol: false,
        headline_policy: HeadlinePolicy::Median,
        repeat: 1,
        // ATTO is overlapped I/O with one request outstanding (not the blocking path), and Direct I/O on.
        unbuffered: true,
        write_through: false,
        sync_q1: false,
        skip_sub_sector_rows: true,
        pattern: "random".into(),
        ..Default::default()
    })
}

fn as_ssd_config(drive: &str, size_mb: u64, profile: &str) -> Result<BenchConfig, String> {
    if profile != AS_SSD_PROFILES[0] {
        return Err(format!("Refused: AS SSD 2.0.7316 has the test size profile {} here; \"{profile}\" is not built (3, 5 and 10 GB are not in this method).", AS_SSD_PROFILES[0]));
    }
    if size_mb != AS_SSD_SIZE_MB {
        return Err(format!("Refused: AS SSD's 1 GB test file is {AS_SSD_SIZE_MB} MiB here; this method was given {size_mb} MiB."));
    }
    // Acc.time (4 KiB random reads over the whole disk) is not in this method: burst-only testing does not read the whole disk.
    let rows: [(&str, u64, bool, u32); 3] = [("Seq 1MiB", 1 << 20, true, 1), ("4K", 4096, false, 1), ("4K-64Thrd", 4096, false, 64)];
    let mut tests = Vec::new();
    for (name, bs, seq, threads) in rows {
        for (read_pct, tag) in [(100u32, "read"), (0u32, "write")] {
            tests.push(row_test(format!("{name} {tag}"), bs, 1, threads, seq, read_pct, AS_SSD_SECS));
        }
    }
    Ok(BenchConfig {
        drive: drive.into(),
        size_mb,
        secs: AS_SSD_SECS,
        tests,
        label: label_with_profile("AS SSD MB/s (MapIO engine)", profile),
        method: Some(AS_SSD_ID.into()),
        burst_protocol: false,
        headline_policy: HeadlinePolicy::Median,
        repeat: 1,
        gap_ms: AS_SSD_GAP_MS,
        // AS SSD uses FILE_FLAG_NO_BUFFERING and synchronous I/O at queue depth 1.
        unbuffered: true,
        write_through: false,
        sync_q1: true,
        pattern: "random".into(),
        ..Default::default()
    })
}

fn anvil_config(drive: &str, size_mb: u64, profile: &str) -> Result<BenchConfig, String> {
    let pattern = match profile {
        "incompressible" => "random",
        "0-fill" => "zero",
        other => {
            return Err(format!("Refused: Anvil's compressibility \"{other}\" is not built: its index-to-percent mapping was not traced. Use \"incompressible\" (100%) or \"0-fill\"."));
        }
    };
    if size_mb == 0 {
        return Err("Refused: the file span must be at least 1 MiB.".into());
    }
    // Anvil's reads and writes, in the research file's order. Queue depth 1 for the 32K and 128K rows (UNVERIFIED).
    let reads: [(&str, u64, u32, u32, bool); 6] = [
        ("Seq 4MB", 4 << 20, 1, 1, true),
        ("4K QD1", 4096, 1, 1, false),
        ("4K QD4", 4096, 4, 1, false),
        ("4K QD16", 4096, 16, 1, false),
        ("32K", 32 << 10, 1, 1, true),
        ("128K", 128 << 10, 1, 1, true),
    ];
    let writes: [(&str, u64, u32, u32, bool); 4] = [
        ("Seq 4MB", 4 << 20, 1, 1, true),
        ("4K QD1", 4096, 1, 1, false),
        ("4K QD4", 4096, 4, 1, false),
        ("4K QD16", 4096, 16, 1, false),
    ];
    let mut tests = Vec::new();
    for (name, bs, qd, threads, seq) in reads {
        tests.push(row_test(format!("{name} read"), bs, qd, threads, seq, 100, ANVIL_READ_S));
    }
    for (name, bs, qd, threads, seq) in writes {
        tests.push(row_test(format!("{name} write"), bs, qd, threads, seq, 0, ANVIL_WRITE_S));
    }
    Ok(BenchConfig {
        drive: drive.into(),
        size_mb,
        secs: ANVIL_READ_S,
        tests,
        label: label_with_profile("Anvil MB/s (MapIO engine)", profile),
        method: Some(ANVIL_ID.into()),
        burst_protocol: false,
        headline_policy: HeadlinePolicy::Median,
        repeat: 1,
        unbuffered: true,
        write_through: false,
        pattern: pattern.into(),
        ..Default::default()
    })
}

/// One row of a CDM profile: name, block size, queue depth, threads, sequential.
struct Row {
    name: &'static str,
    bs: u64,
    qd: u32,
    threads: u32,
    seq: bool,
}

fn cdm_rows(profile: &str) -> Result<Vec<Row>, String> {
    let row = |name, bs, qd, threads, seq| Row { name, bs, qd, threads, seq };
    match profile {
        // Source: DiskMarkDlg.cpp lines 337-359, default profile (indexes 0-3).
        "default" => Ok(vec![
            row("SEQ 1MiB Q8 T1", 1 << 20, 8, 1, true),
            row("SEQ 1MiB Q1 T1", 1 << 20, 1, 1, true),
            row("RND 4KiB Q32 T1", 4096, 32, 1, false),
            row("RND 4KiB Q1 T1", 4096, 1, 1, false),
        ]),
        // Source: the NVMe profile (indexes 0-3 of the second block). Random test is Q32 T16 per the source.
        "nvme" => Ok(vec![
            row("SEQ 1MiB Q8 T1", 1 << 20, 8, 1, true),
            row("SEQ 128KiB Q32 T1", 128 << 10, 32, 1, true),
            row("RND 4KiB Q32 T16", 4096, 32, 16, false),
            row("RND 4KiB Q1 T1", 4096, 1, 1, false),
        ]),
        other => Err(format!("Refused: CrystalDiskMark 9.0.3 has the profiles {} and {}; \"{other}\" is not one of them.", CDM_PROFILES[0], CDM_PROFILES[1])),
    }
}

/// A drive map run without the burst protocol is refused before any I/O. The recovery gaps (idle + TRIM) and the cache cliff
/// stop are planned only under the burst protocol, so a drive map run with it off would write all 750 cells with neither.
/// Pure: the run entry calls it next to `burst_sweep_refusal`.
pub fn drive_map_refusal(cfg: &BenchConfig) -> Option<String> {
    if cfg.method.as_deref() != Some(DRIVE_MAP_ID) {
        return None;
    }
    if !cfg.burst_protocol {
        return Some("Refused: the drive map runs only under the burst protocol, which plans its recovery gaps and watches for the cache cliff; this run has the burst protocol off.".into());
    }
    // Absent (0) and 1 are one pass. More than the limit is refused before any I/O, not run short.
    if cfg.drive_map_repeats > super::drive_map::MAX_REPEATS {
        return Some(format!("Refused: the drive map runs at most {} repeats; this run asks for {}.", super::drive_map::MAX_REPEATS, cfg.drive_map_repeats));
    }
    None
}

/// The run config for a method: the tests, the timing, the pinning and the data pattern the method copies.
/// `size_mb` is the file span (CDM's default is 1 GiB). Unknown ids and profiles are refused.
pub fn method_config(id: &str, drive: &str, size_mb: u64, profile: &str) -> Result<BenchConfig, String> {
    match id {
        CDM_ID => cdm_config(drive, size_mb, profile),
        ATTO_ID => atto_config(drive, size_mb, profile),
        AS_SSD_ID => as_ssd_config(drive, size_mb, profile),
        ANVIL_ID => anvil_config(drive, size_mb, profile),
        DRIVE_MAP_ID => drive_map_config(drive, size_mb, profile),
        other => match ENGINE_METHODS.iter().find(|e| e.id == other) {
            Some(e) => engine_config(e, drive, size_mb, profile),
            None => {
                let known: Vec<&str> = methods().iter().map(|m| m.id).collect();
                Err(format!("Refused: unknown reviewer method \"{other}\"; known: {}.", known.join(", ")))
            }
        },
    }
}

fn cdm_config(drive: &str, size_mb: u64, profile: &str) -> Result<BenchConfig, String> {
    if size_mb == 0 {
        return Err("Refused: the file span must be at least 1 MiB.".into());
    }
    let rows = cdm_rows(profile)?;
    // CDM measures each row for read and then for write (the read column, then the write column).
    let mut tests = Vec::new();
    for (read_pct, tag) in [(100u32, "read"), (0u32, "write")] {
        for r in &rows {
            tests.push(TestSpec {
                name: format!("{} {tag}", r.name),
                bs: r.bs,
                qd: r.qd,
                threads: r.threads,
                seq: r.seq,
                read_pct,
                secs: Some(CDM_MEASURE_S),
                ..Default::default()
            });
        }
    }
    Ok(BenchConfig {
        drive: drive.into(),
        size_mb,
        secs: CDM_MEASURE_S,
        tests,
        label: label_with_profile("CrystalDiskMark best run", profile),
        method: Some(CDM_ID.into()),
        burst_protocol: false,
        headline_policy: HeadlinePolicy::Peak,
        // CDM 9.0.3's default TestCount index 2 means 3 measured passes (passes = index + 1). The prep pass is `warmup`,
        // not a counted pass; in 9.0.3 it runs for MeasureTime like every pass.
        repeat: 3,
        gap_ms: CDM_GAP_MS,
        // CDM's passes run back to back; the pause is only between tests.
        pass_gap_ms: Some(0),
        warmup: true,
        // CDM passes -S (no caching). Not -Sh, so no write-through.
        unbuffered: true,
        write_through: false,
        // CDM appends -ag to every line (round-robin pinning); blocking I/O at one request per thread (DiskSpd -o1).
        affinity: Affinity::RoundRobin,
        affinity_start: 0,
        sync_q1: true,
        // CDM writes a random source block of the test's block size (-Z<BS>K): the cdm_z pattern.
        pattern: "cdm_z".into(),
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expect(tests: &[TestSpec], rows: &[(&str, u64, u32, u32, bool)]) {
        assert_eq!(tests.len(), rows.len() * 2, "each row is measured as a read and as a write");
        for (i, (name, bs, qd, threads, seq)) in rows.iter().enumerate() {
            for (k, (tag, read_pct)) in [("read", 100u32), ("write", 0u32)].into_iter().enumerate() {
                let t = &tests[k * rows.len() + i];
                assert_eq!(t.name, format!("{name} {tag}"));
                assert_eq!((t.bs, t.qd, t.threads, t.seq, t.read_pct), (*bs, *qd, *threads, *seq, read_pct), "{}", t.name);
                assert_eq!(t.secs, Some(CDM_MEASURE_S));
            }
        }
    }

    #[test]
    fn default_profile_has_the_four_cdm_rows_read_then_write() {
        let cfg = method_config(CDM_ID, "G:", 1024, "default").unwrap();
        expect(&cfg.tests, &[
            ("SEQ 1MiB Q8 T1", 1 << 20, 8, 1, true),
            ("SEQ 1MiB Q1 T1", 1 << 20, 1, 1, true),
            ("RND 4KiB Q32 T1", 4096, 32, 1, false),
            ("RND 4KiB Q1 T1", 4096, 1, 1, false),
        ]);
    }

    #[test]
    fn nvme_profile_uses_the_source_queues_including_q32_t16() {
        let cfg = method_config(CDM_ID, "G:", 1024, "nvme").unwrap();
        expect(&cfg.tests, &[
            ("SEQ 1MiB Q8 T1", 1 << 20, 8, 1, true),
            ("SEQ 128KiB Q32 T1", 128 << 10, 32, 1, true),
            ("RND 4KiB Q32 T16", 4096, 32, 16, false),
            ("RND 4KiB Q1 T1", 4096, 1, 1, false),
        ]);
    }

    #[test]
    fn the_method_settings_are_the_copied_ones() {
        let cfg = method_config(CDM_ID, "G:", 1024, "default").unwrap();
        assert_eq!(cfg.method.as_deref(), Some(CDM_ID));
        assert_eq!(cfg.headline_policy, HeadlinePolicy::Peak);
        assert_eq!(cfg.label, "CrystalDiskMark best run, default");
        assert_eq!((cfg.drive.as_str(), cfg.size_mb, cfg.secs), ("G:", 1024, CDM_MEASURE_S));
        assert_eq!((cfg.repeat, cfg.gap_ms, cfg.pass_gap_ms, cfg.warmup), (3, CDM_GAP_MS, Some(0), true));
        assert!(cfg.unbuffered && !cfg.write_through, "CDM uses -S (no caching), not write-through");
        assert_eq!((cfg.affinity, cfg.sync_q1, cfg.pattern.as_str()), (Affinity::RoundRobin, true, "cdm_z"));
        assert!(cfg.sweep.is_none(), "burst only: no sweep");
        assert!(cfg.tests.iter().all(|t| t.min_bytes.is_none() && !t.split_bytes), "MapIO's burst rule is not applied in this mode");
    }

    #[test]
    fn unknown_method_and_profile_are_refused() {
        let e = method_config("atto-4.0", "G:", 1024, "default").unwrap_err();
        assert!(e.contains("unknown reviewer method") && e.contains(CDM_ID), "{e}");
        let e = method_config(CDM_ID, "G:", 1024, "sata").unwrap_err();
        assert!(e.contains("\"sata\" is not one of them"), "{e}");
        assert!(method_config(CDM_ID, "G:", 0, "default").is_err());
    }

    #[test]
    fn method_configs_pass_the_app_row_and_prepass_checks() {
        for profile in CDM_PROFILES {
            let cfg = method_config(CDM_ID, "G:", 1024, profile).unwrap();
            for t in &cfg.tests {
                assert!(super::super::runner::row_refusal(t, &cfg, false).is_none(), "{profile}: {}", t.name);
            }
            assert!(super::super::runner::prepass_refusal(&cfg, false, "G:").is_none(), "{profile}");
        }
    }

    #[test]
    fn method_ids_are_unique_and_every_difference_is_stated() {
        let all = methods();
        let mut ids: Vec<&str> = all.iter().map(|m| m.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), all.len(), "ids must be unique");
        for m in &all {
            assert!(!m.differs.trim().is_empty(), "{}: differs is empty", m.id);
            assert!(!m.copies.trim().is_empty() && !m.statistic.trim().is_empty(), "{}", m.id);
        }
        let cdm = all.iter().find(|m| m.id == CDM_ID).unwrap();
        assert!(cdm.differs.contains("median") && cdm.differs.contains("burst") && cdm.differs.contains("not"), "the median and burst differences must be stated");
    }
}

#[cfg(test)]
mod consumer_method_tests {
    use super::*;

    fn all_rows_pass_the_app_checks(cfg: &BenchConfig, profile: &str) {
        for t in &cfg.tests {
            assert!(super::super::runner::row_refusal(t, cfg, false).is_none(), "{profile}: {}", t.name);
        }
        assert!(super::super::runner::prepass_refusal(cfg, false, "G:").is_none(), "{profile}");
    }

    fn info(id: &str) -> MethodInfo {
        methods().into_iter().find(|m| m.id == id).unwrap()
    }

    #[test]
    fn atto_sweep_runs_512_b_to_8_mib_write_then_read_for_each_size() {
        let cfg = method_config(ATTO_ID, "G:", 256, "qd1").unwrap();
        assert_eq!(cfg.tests.len(), 30, "15 sizes, each written then read");
        for (k, pair) in cfg.tests.chunks(2).enumerate() {
            let bs = 512u64 << k;
            assert_eq!((pair[0].bs, pair[0].read_pct), (bs, 0), "{} write first", pair[0].name);
            assert_eq!((pair[1].bs, pair[1].read_pct), (bs, 100), "{} read second", pair[1].name);
            for t in pair {
                assert_eq!((t.qd, t.threads, t.seq, t.secs), (1, 1, true, Some(ATTO_SECS)), "{}", t.name);
            }
        }
        assert_eq!(cfg.tests.first().unwrap().name, "512 B write");
        assert_eq!(cfg.tests.last().unwrap().name, "8 MiB read");
        assert!(cfg.skip_sub_sector_rows && skips_sub_sector_rows(&cfg));
        let old = BenchConfig { skip_sub_sector_rows: false, ..cfg.clone() };
        assert!(skips_sub_sector_rows(&old), "an ATTO profile saved before the switch existed still skips");
    }

    #[test]
    fn atto_rows_below_the_volume_sector_are_skipped_with_reasons() {
        let cfg = method_config(ATTO_ID, "G:", 256, "qd1").unwrap();
        let (kept, skipped) = sector_fit_rows(cfg.tests.clone(), Some(512));
        assert_eq!((kept.len(), skipped.len()), (30, 0), "512-byte sectors: all 15 sizes run");
        let (kept, skipped) = sector_fit_rows(cfg.tests.clone(), Some(4096));
        assert_eq!((kept.len(), skipped.len()), (24, 6), "4Kn: 512 B, 1 KiB and 2 KiB, each direction, are skipped");
        assert_eq!(kept.first().unwrap().name, "4 KiB write");
        assert!(skipped[0].starts_with("512 B write: block size 512 bytes") && skipped[0].contains("4096-byte logical sector"), "{}", skipped[0]);
        let (kept, skipped) = sector_fit_rows(cfg.tests.clone(), None);
        assert_eq!((kept.len(), skipped.len()), (30, 0), "no sector read: nothing is dropped");
        let cdm = method_config(CDM_ID, "G:", 1024, "default").unwrap();
        assert!(!skips_sub_sector_rows(&cdm), "other methods keep refusing a row that cannot run");
        let with_sweep = BenchConfig { skip_sub_sector_rows: true, sweep: Some(super::super::sweep::SweepPlan::Fullness { levels_pct: vec![0, 50], max_fill_gib: None }), ..cdm };
        assert!(!skips_sub_sector_rows(&with_sweep), "a sweep plan keeps the refusal");
    }

    #[test]
    fn atto_timing_and_io_settings_are_the_copied_ones() {
        let cfg = method_config(ATTO_ID, "G:", 256, "qd1").unwrap();
        assert_eq!(cfg.secs, 4, "about 4 s per size per direction");
        assert!(cfg.unbuffered && !cfg.write_through && !cfg.sync_q1, "Direct I/O on, bypass write cache off, overlapped QD1");
        assert_eq!(cfg.method.as_deref(), Some(ATTO_ID));
        assert!(cfg.sweep.is_none(), "burst only: no sweep plan");
        all_rows_pass_the_app_checks(&cfg, "atto");
    }

    #[test]
    fn atto_refuses_qd4_and_a_different_file_size() {
        let e = method_config(ATTO_ID, "G:", 256, "qd4").unwrap_err();
        assert!(e.contains("\"qd4\" is not built"), "{e}");
        let e = method_config(ATTO_ID, "G:", 1024, "qd1").unwrap_err();
        assert!(e.contains("256 MiB") && e.contains("1024"), "{e}");
    }

    #[test]
    fn as_ssd_has_the_seq_4k_and_64_thread_rows_and_no_access_time() {
        let cfg = method_config(AS_SSD_ID, "G:", 1024, "1gb").unwrap();
        let names: Vec<&str> = cfg.tests.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["Seq 1MiB read", "Seq 1MiB write", "4K read", "4K write", "4K-64Thrd read", "4K-64Thrd write"]);
        let t64: Vec<&TestSpec> = cfg.tests.iter().filter(|t| t.name.starts_with("4K-64Thrd")).collect();
        assert!(t64.iter().all(|t| t.threads == 64 && t.qd == 1 && t.bs == 4096 && !t.seq), "64 threads at QD1, 4 KiB random");
        assert!(cfg.tests.iter().all(|t| !t.name.to_lowercase().contains("acc")), "access time is not copied");
        assert!(cfg.sync_q1 && cfg.unbuffered && !cfg.write_through, "synchronous unbuffered I/O");
        assert_eq!((cfg.gap_ms, cfg.repeat, cfg.secs), (AS_SSD_GAP_MS, 1, AS_SSD_SECS));
        all_rows_pass_the_app_checks(&cfg, "as-ssd");
    }

    #[test]
    fn as_ssd_refuses_other_sizes_and_size_profiles() {
        let e = method_config(AS_SSD_ID, "G:", 1024, "10gb").unwrap_err();
        assert!(e.contains("\"10gb\" is not built"), "{e}");
        assert!(method_config(AS_SSD_ID, "G:", 2048, "1gb").unwrap_err().contains("1024 MiB"));
    }

    #[test]
    fn anvil_list_and_whole_second_times_match_the_research_file() {
        let cfg = method_config(ANVIL_ID, "G:", 1024, "incompressible").unwrap();
        let reads: Vec<&TestSpec> = cfg.tests.iter().filter(|t| t.read_pct == 100).collect();
        let writes: Vec<&TestSpec> = cfg.tests.iter().filter(|t| t.read_pct == 0).collect();
        assert_eq!(reads.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["Seq 4MB read", "4K QD1 read", "4K QD4 read", "4K QD16 read", "32K read", "128K read"]);
        assert_eq!(writes.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["Seq 4MB write", "4K QD1 write", "4K QD4 write", "4K QD16 write"]);
        assert!(reads.iter().all(|t| t.secs == Some(12)), "12.5 s becomes 12 whole seconds");
        assert!(writes.iter().all(|t| t.secs == Some(10)), "writes are 10 s");
        assert_eq!(cfg.pattern, "random", "incompressible (100%) is the default");
        all_rows_pass_the_app_checks(&cfg, "anvil");
    }

    #[test]
    fn anvil_compressibility_is_only_the_two_mapped_profiles() {
        assert_eq!(method_config(ANVIL_ID, "G:", 1024, "0-fill").unwrap().pattern, "zero");
        let e = method_config(ANVIL_ID, "G:", 1024, "46").unwrap_err();
        assert!(e.contains("\"46\" is not built") && e.contains("not traced"), "{e}");
        assert!(method_config(ANVIL_ID, "G:", 0, "incompressible").is_err());
    }

    #[test]
    fn every_consumer_method_states_its_gaps() {
        let atto = info(ATTO_ID);
        assert!(atto.differs.contains("1/100 s") && atto.differs.contains("512 B") && atto.differs.contains("binary"), "{}", atto.differs);
        let asd = info(AS_SSD_ID);
        assert!(asd.differs.contains("Acc.time") && asd.differs.contains("64") && asd.differs.contains("per-thread"), "{}", asd.differs);
        let anvil = info(ANVIL_ID);
        assert!(anvil.differs.contains("12.5") && anvil.differs.contains("640 MB") && anvil.differs.contains("NOT enforced"), "{}", anvil.differs);
        for m in methods() {
            assert!(!m.differs.trim().is_empty(), "{}", m.id);
        }
    }

    #[test]
    fn every_method_refuses_an_unknown_profile() {
        for (id, bad) in [(ATTO_ID, "qd9"), (AS_SSD_ID, "sata"), (ANVIL_ID, "sata")] {
            let e = method_config(id, "G:", 1024, bad).unwrap_err();
            assert!(e.contains("Refused") && e.contains(&format!("\"{bad}\"")), "{id}: {e}");
        }
    }
}

#[cfg(test)]
mod engine_method_tests {
    use super::*;

    fn all_engine_ids() -> Vec<&'static str> {
        ENGINE_METHODS.iter().map(|e| e.id).collect()
    }

    fn info(id: &str) -> MethodInfo {
        methods().into_iter().find(|m| m.id == id).unwrap()
    }

    fn check_rows(cfg: &BenchConfig, what: &str) {
        for t in &cfg.tests {
            assert!(super::super::runner::row_refusal(t, cfg, false).is_none(), "{what}: {}", t.name);
        }
        assert!(super::super::runner::prepass_refusal(cfg, false, "G:").is_none(), "{what}");
    }

    #[test]
    fn every_engine_profile_is_a_read_then_write_burst_row() {
        for id in all_engine_ids() {
            for profile in ENGINE_PROFILES {
                let cfg = method_config(id, "G:", 256, profile).unwrap();
                assert_eq!(cfg.tests.len(), 2, "{id} {profile}: one row, read then write");
                assert_eq!((cfg.tests[0].read_pct, cfg.tests[1].read_pct), (100, 0), "{id} {profile}");
                for t in &cfg.tests {
                    // Time-based: a window and a ramp, no I/O or byte floor.
                    assert_eq!((t.secs, t.ramp, t.min_ops, t.min_bytes), (Some(ENGINE_SECS), Some(ENGINE_RAMP_S), None, None), "{id} {}", t.name);
                    assert!(t.cap.is_none() && t.steady.is_none(), "{}", t.name);
                }
                assert!(cfg.sweep.is_none(), "burst only: no sweep");
            }
        }
    }

    #[test]
    fn engine_profiles_have_the_named_shapes() {
        let cfg = method_config(FIO_ID, "G:", 256, "rnd4k-q32").unwrap();
        assert_eq!(cfg.tests.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["RND 4KiB Q32 T1 read", "RND 4KiB Q32 T1 write"]);
        assert!(cfg.tests.iter().all(|t| (t.bs, t.qd, t.threads, t.seq) == (4096, 32, 1, false)));
        let cfg = method_config(FIO_ID, "G:", 256, "seq1m-q8").unwrap();
        assert_eq!(cfg.tests.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["SEQ 1MiB Q8 T1 read", "SEQ 1MiB Q8 T1 write"]);
        assert!(cfg.tests.iter().all(|t| (t.bs, t.qd, t.threads, t.seq) == (1 << 20, 8, 1, true)));
        let cfg = method_config(FIO_ID, "G:", 256, "rnd4k-q1").unwrap();
        assert_eq!(cfg.tests.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["RND 4KiB Q1 T1 read", "RND 4KiB Q1 T1 write"]);
        assert!(cfg.tests.iter().all(|t| (t.bs, t.qd, t.threads, t.seq) == (4096, 1, 1, false)));
    }

    #[test]
    fn unknown_engine_profiles_and_a_zero_span_are_refused() {
        for id in all_engine_ids() {
            for bad in ["sata", "rnd4k-q16", ""] {
                let e = method_config(id, "G:", 256, bad).unwrap_err();
                assert!(e.contains("Refused") && e.contains(&format!("\"{bad}\"")), "{id}: {e}");
            }
            assert!(method_config(id, "G:", 0, "rnd4k-q1").unwrap_err().contains("at least 1 MiB"), "{id}");
        }
    }

    #[test]
    fn every_engine_row_passes_the_app_checks() {
        for id in all_engine_ids() {
            for profile in ENGINE_PROFILES {
                check_rows(&method_config(id, "G:", 256, profile).unwrap(), &format!("{id} {profile}"));
            }
        }
    }

    #[test]
    fn engine_ids_are_unique_native_and_every_difference_names_a_gap() {
        let all = methods();
        let mut ids: Vec<&str> = all.iter().map(|m| m.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), all.len(), "ids must be unique");
        for id in all_engine_ids() {
            let m = info(id);
            assert_eq!(m.kind, MethodKind::Native, "{id}");
            assert!(m.differs.contains("NOT copied") && m.differs.contains("Gaps"), "{id}: {}", m.differs);
            assert!(!m.copies.trim().is_empty() && !m.statistic.trim().is_empty(), "{id}");
        }
    }

    #[test]
    fn engines_without_a_percentile_omit_those_columns() {
        for id in [IOMETER_ID, VDBENCH_ID] {
            let m = info(id);
            assert!(m.differs.contains("median, p99 and p99.99 columns are OMITTED"), "{id}: {}", m.differs);
        }
    }

    #[test]
    fn only_the_six_native_engine_methods_run_the_burst_protocol() {
        for id in all_engine_ids() {
            for profile in ENGINE_PROFILES {
                assert!(method_config(id, "G:", 256, profile).unwrap().burst_protocol, "{id} {profile}: burst protocol on");
            }
        }
        let others = [
            method_config(CDM_ID, "G:", 1024, "default").unwrap(),
            method_config(ATTO_ID, "G:", 256, "qd1").unwrap(),
            method_config(AS_SSD_ID, "G:", 1024, "1gb").unwrap(),
            method_config(ANVIL_ID, "G:", 1024, "incompressible").unwrap(),
        ];
        assert!(others.iter().all(|c| !c.burst_protocol), "CDM, ATTO, AS SSD and Anvil keep the burst protocol off");
        // The flag is recorded as a compared setting on the run.
        let run = serde_json::to_value(method_config(FIO_ID, "G:", 256, "rnd4k-q1").unwrap()).unwrap();
        assert_eq!(run["burst_protocol"], true);
        let off = serde_json::to_value(method_config(CDM_ID, "G:", 1024, "default").unwrap()).unwrap();
        assert!(off.get("burst_protocol").is_none(), "false is not written");
    }

    #[test]
    fn engine_methods_use_the_submit_clock_and_each_engines_pinning() {
        for id in all_engine_ids() {
            let cfg = method_config(id, "G:", 256, "rnd4k-q1").unwrap();
            assert_eq!(cfg.method.as_deref(), Some(id));
            assert_eq!(cfg.tuning.clock, Clock::Submit, "{id}: the Submit clock is MapIO's default");
            assert!(cfg.unbuffered && !cfg.write_through && !cfg.sync_q1, "{id}: unbuffered, no write-through, overlapped QD1");
            assert_eq!(cfg.headline_policy, HeadlinePolicy::Median, "{id}");
        }
        // Every engine profile is one worker, so the burst pinning rule gives none for all of them (DiskSpd's -ag no longer
        // applies at one worker).
        for id in all_engine_ids() {
            for profile in ENGINE_PROFILES {
                assert_eq!(method_config(id, "G:", 256, profile).unwrap().affinity, Affinity::None, "{id} {profile}: one worker");
            }
        }
    }

    #[test]
    fn burst_pinning_is_round_robin_from_four_workers_and_none_for_one() {
        assert_eq!(burst_affinity(1), Affinity::None);
        assert_eq!(burst_affinity(3), Affinity::None);
        assert_eq!(burst_affinity(4), Affinity::RoundRobin);
        assert_eq!(burst_affinity(16), Affinity::RoundRobin);
    }

    #[test]
    fn burst_methods_repeat_at_least_5_times_with_5_s_gaps_and_a_2_s_ramp() {
        for id in all_engine_ids() {
            for profile in ENGINE_PROFILES {
                let cfg = method_config(id, "G:", 256, profile).unwrap();
                assert!(cfg.burst_protocol, "{id} {profile}");
                assert!(cfg.repeat >= 5, "{id} {profile}: repeat {}", cfg.repeat);
                assert_eq!(cfg.gap_ms, 5000, "{id} {profile}");
                assert!(cfg.tests.iter().all(|t| t.ramp == Some(2)), "{id} {profile}: ramp fixed at 2 s");
            }
        }
    }

    #[test]
    fn trim_and_preallocation_are_off_by_default_in_the_config_the_rows_and_every_method() {
        let d = BenchConfig::default();
        assert!(!d.drive_map_trim_opt_in && !d.tuning.prealloc, "the run's defaults send no TRIM");
        let t = TestSpec::default();
        assert!(t.trim_opt_in.is_none() && t.trim_pct.is_none() && t.trim_mix_pct.is_none() && !t.is_trim_step());
        let mut cfgs: Vec<BenchConfig> = Vec::new();
        for id in all_engine_ids() {
            for profile in ENGINE_PROFILES {
                cfgs.push(method_config(id, "G:", 256, profile).unwrap());
            }
        }
        for profile in ["full", "coarse"] {
            cfgs.push(method_config(DRIVE_MAP_ID, "G:", 256, profile).unwrap());
        }
        for cfg in cfgs {
            assert!(!cfg.drive_map_trim_opt_in && !cfg.tuning.prealloc, "{:?}", cfg.method);
            assert!(
                cfg.tests.iter().all(|t| t.trim_opt_in.is_none() && t.trim_pct.is_none() && t.trim_mix_pct.is_none() && !t.is_trim_step()),
                "{:?}: no method row asks for a TRIM or carries the opt-in",
                cfg.method
            );
        }
    }

    #[test]
    fn only_the_six_engine_methods_are_parity_methods_with_the_fixed_ramp() {
        for id in all_engine_ids() {
            assert!(is_parity_method(Some(id)), "{id}");
        }
        assert!(!is_parity_method(Some(DRIVE_MAP_ID)), "the drive map is MapIO's own method: it settles");
        assert!(!is_parity_method(None), "a run with no method is MapIO's own: it settles");
        assert!(!is_parity_method(Some("anvil")));
    }

    #[test]
    fn no_engine_profile_names_an_io_or_byte_floor() {
        for profile in ENGINE_PROFILES {
            let cfg = method_config(FIO_ID, "G:", 256, profile).unwrap();
            assert!(cfg.tests.iter().all(|t| t.min_bytes.is_none() && t.min_ops.is_none()), "{profile}");
        }
    }
}

#[cfg(test)]
mod drive_map_method_tests {
    use super::*;

    #[test]
    fn drive_map_is_listed_native_and_both_profiles_build_with_the_burst_floors() {
        let info = methods().into_iter().find(|m| m.id == DRIVE_MAP_ID).expect("listed");
        assert_eq!(info.kind, MethodKind::Native);
        let full = method_config(DRIVE_MAP_ID, "G:", 256, "full").unwrap();
        assert_eq!(full.tests.len(), 750, "10 QD x 5 read shares x 15 blocks, no cell dropped for its buffers");
        assert!(full.burst_protocol && full.repeat == 1 && full.method.as_deref() == Some(DRIVE_MAP_ID));
        let coarse = method_config(DRIVE_MAP_ID, "G:", 256, "coarse").unwrap();
        assert_eq!(coarse.tests.len(), 90);
        // Each profile's rows are checked against that profile's own config (the full cells against the full config).
        for (cfg, what) in [(&full, "full"), (&coarse, "coarse")] {
            for t in &cfg.tests {
                assert!(super::super::runner::row_refusal(t, cfg, false).is_none(), "{what}: {}", t.name);
            }
        }
        assert!(method_config(DRIVE_MAP_ID, "G:", 256, "quick").unwrap_err().contains("\"quick\""));
        assert!(method_config(DRIVE_MAP_ID, "G:", 0, "coarse").is_err(), "a zero span is refused");
    }

    #[test]
    fn drive_map_with_the_burst_protocol_off_is_refused_before_any_io() {
        // the editor used to drop burst_protocol, so a drive map ran 750 cells with no write budget or recovery.
        for profile in ["full", "coarse"] {
            let mut cfg = method_config(DRIVE_MAP_ID, "G:", 256, profile).unwrap();
            assert!(drive_map_refusal(&cfg).is_none(), "{profile} with the burst protocol on runs");
            cfg.burst_protocol = false;
            let why = drive_map_refusal(&cfg).expect("refused");
            assert!(why.contains("burst protocol") && why.contains("Refused"), "{why}");
        }
        // The refusal is for the drive map only: a burst-off method run is not this refusal's business.
        let cdm = method_config(CDM_ID, "G:", 1024, "default").unwrap();
        assert!(drive_map_refusal(&cdm).is_none());
    }

    #[test]
    fn a_drive_map_config_round_trips_its_burst_flag_through_json() {
        let cfg = method_config(DRIVE_MAP_ID, "G:", 256, "coarse").unwrap();
        let v = serde_json::to_value(&cfg).unwrap();
        assert_eq!(v["burst_protocol"], true, "the burst flag is written to the run config");
        let back: BenchConfig = serde_json::from_value(v).unwrap();
        assert!(drive_map_refusal(&back).is_none());
    }

    #[test]
    fn an_old_drive_map_profile_without_repeat_fields_loads_as_one_unrotated_pass() {
        // Profiles saved before repeats existed carry no drive_map_repeats / drive_map_rotate: they must load and run one pass.
        let cfg = method_config(DRIVE_MAP_ID, "G:", 256, "coarse").unwrap();
        let mut v = serde_json::to_value(&cfg).unwrap();
        let obj = v.as_object_mut().unwrap();
        obj.remove("drive_map_repeats");
        obj.remove("drive_map_rotate");
        let old: BenchConfig = serde_json::from_value(v).expect("an old profile loads");
        assert_eq!((old.drive_map_repeats, old.drive_map_rotate), (1, false));
        assert!(drive_map_refusal(&old).is_none());
    }

    #[test]
    fn drive_map_repeats_above_the_limit_are_refused_before_any_io() {
        let mut cfg = method_config(DRIVE_MAP_ID, "G:", 256, "coarse").unwrap();
        cfg.drive_map_repeats = super::super::drive_map::MAX_REPEATS;
        assert!(drive_map_refusal(&cfg).is_none(), "the limit itself runs");
        cfg.drive_map_repeats = super::super::drive_map::MAX_REPEATS + 1;
        let why = drive_map_refusal(&cfg).expect("refused");
        assert!(why.contains("at most 10") && why.contains("11"), "{why}");
        cfg.drive_map_repeats = 0;
        assert!(drive_map_refusal(&cfg).is_none(), "0 is one pass, not a refusal");
    }

    #[test]
    fn every_repeat_of_a_drive_map_run_goes_through_the_same_planner_checks() {
        // Three repeats of the coarse matrix: every repeat's rows are planned, tagged and checked, and the recovery gaps
        // are planned over all of them.
        let mut cfg = method_config(DRIVE_MAP_ID, "G:", 256, "coarse").unwrap();
        let one_pass = cfg.tests.len();
        cfg.drive_map_repeats = 3;
        cfg.drive_map_rotate = true;
        // The recovery TRIM needs the operator's opt-in, which code never sets: the test sets it as an operator would.
        cfg.drive_map_trim_opt_in = true;
        let mut rows = cfg.tests.clone();
        let (passes, _gap, skipped) = super::super::runner::burst_plan_rows(&mut rows, &cfg, 256 << 20, None, false).expect("three repeats plan");
        assert_eq!(passes, 1, "repeats are rows now, not passes of a row");
        assert!(skipped.is_empty());
        let cells: Vec<&TestSpec> = rows.iter().filter(|t| t.step_kind.is_none()).collect();
        assert_eq!(cells.len(), one_pass * 3, "every cell once per repeat");
        for k in 0..3u32 {
            assert_eq!(cells.iter().filter(|t| t.drive_map_repeat == Some(k)).count(), one_pass, "repeat {k}");
        }
        assert!(rows.iter().any(|t| t.step_kind.as_deref() == Some("idle")), "recovery idles are planned across the repeats");
        let mut bad = cfg.clone();
        bad.drive_map_repeats = super::super::drive_map::MAX_REPEATS + 1;
        assert!(super::super::runner::burst_plan_rows(&mut cfg.tests.clone(), &bad, 256 << 20, None, false).is_err(), "over the limit: refused by the planner too");
    }
}

#[cfg(test)]
mod label_and_text_tests {
    use super::*;

    /// Every (method, profile) pair the backend builds, with the file span each one is built at.
    fn every_method_profile() -> Vec<(&'static str, &'static str, u64)> {
        let mut out = Vec::new();
        for p in CDM_PROFILES {
            out.push((CDM_ID, p, 1024));
        }
        out.push((ATTO_ID, ATTO_PROFILES[0], ATTO_FILE_MB));
        out.push((AS_SSD_ID, AS_SSD_PROFILES[0], AS_SSD_SIZE_MB));
        for p in ANVIL_PROFILES {
            out.push((ANVIL_ID, p, 1024));
        }
        for e in ENGINE_METHODS.iter() {
            for p in ENGINE_PROFILES {
                out.push((e.id, p, 256));
            }
        }
        for p in ["full", "coarse"] {
            out.push((DRIVE_MAP_ID, p, 256));
        }
        out
    }

    fn info(id: &str) -> MethodInfo {
        methods().into_iter().find(|m| m.id == id).unwrap()
    }

    #[test]
    fn every_method_and_profile_pair_has_its_own_label() {
        // two profiles of one method shared a label, so saving one overwrote the other.
        let mut seen = std::collections::BTreeMap::new();
        for (id, profile, mb) in every_method_profile() {
            let label = method_config(id, "G:", mb, profile).unwrap().label;
            assert!(label.contains(profile), "{id} {profile}: the label names the profile: {label}");
            if let Some(prev) = seen.insert(label.clone(), format!("{id} {profile}")) {
                panic!("label \"{label}\" is shared by {prev} and {id} {profile}");
            }
        }
        assert_eq!(seen.len(), every_method_profile().len());
    }

    #[test]
    fn every_method_states_the_headline_its_config_reports() {
        // the UI words its headline from this value, so it must match what the run stores.
        for (id, profile, mb) in every_method_profile() {
            let cfg = method_config(id, "G:", mb, profile).unwrap();
            assert_eq!(cfg.headline_policy, info(id).headline_policy, "{id} {profile}");
        }
        assert_eq!(info(CDM_ID).headline_policy, HeadlinePolicy::Peak);
        assert_eq!(info(FIO_ID).headline_policy, HeadlinePolicy::Median);
    }

    #[test]
    fn cdm_says_three_passes_and_a_best_run_headline_as_its_config_does() {
        // the text said one measured pass and three passes in the same paragraph.
        let m = info(CDM_ID);
        let cfg = method_config(CDM_ID, "G:", 1024, "default").unwrap();
        assert_eq!(cfg.repeat, 3);
        assert!(m.differs.contains("Three measured passes") && m.differs.contains("best of the 3"), "{}", m.differs);
        assert!(!m.differs.contains("One measured pass") && !m.differs.contains("one measured pass"), "{}", m.differs);
    }

    #[test]
    fn engine_text_gives_the_pass_count_and_the_floor_the_rows_run() {
        // (the 1 MiB profile moves 4 GiB, not 1,000,000 I/Os) and five passes, not one.
        for e in ENGINE_METHODS.iter() {
            let m = info(e.id);
            assert!(m.statistic.contains(&format!("(up to {BURST_REPEATS} passes here)")), "{}: {}", e.id, m.statistic);
            assert!(!m.copies.contains("at least 1,000,000 I/Os") && !m.differs.contains("at least 1,000,000 I/Os"), "{}", e.id);
            assert!(m.copies.contains("by time with no I/O floor") && !m.copies.contains("4 GiB moved"), "{}: {}", e.id, m.copies);
            for profile in ENGINE_PROFILES {
                let cfg = method_config(e.id, "G:", 256, profile).unwrap();
                assert_eq!(cfg.repeat, BURST_REPEATS, "{} {profile}: the repeat the text states", e.id);
            }
        }
    }

    #[test]
    fn every_method_with_a_fixed_span_builds_at_that_span_and_refuses_another() {
        // the picker passes the method's own span, so a method with a fixed span must build at it.
        for m in methods() {
            let Some(mb) = m.file_mb else { continue };
            let profile = methods_profile_first(m.id);
            assert!(method_config(m.id, "G:", mb, profile).is_ok(), "{} builds at its {mb} MiB span", m.id);
            assert!(method_config(m.id, "G:", mb + 1, profile).is_err(), "{} refuses another span", m.id);
        }
        assert_eq!(info(ATTO_ID).file_mb, Some(256));
        assert_eq!(info(AS_SSD_ID).file_mb, Some(1024));
    }

    fn methods_profile_first(id: &str) -> &'static str {
        every_method_profile().into_iter().find(|(i, _, _)| *i == id).map(|(_, p, _)| p).unwrap()
    }
}

/// The method ids the TypeScript method-picker test reads (scripts/checks/method-ids.json). This test pins that file to
/// the backend list, so the TS test cannot drift from the Rust ids. Regenerate by writing `sorted ids` to the file.
#[cfg(test)]
mod fixture_id_tests {
    use super::*;

    const FIXTURE: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../scripts/checks/method-ids.json"));

    #[test]
    fn the_checked_in_id_list_is_the_backend_method_list() {
        let mut backend: Vec<&str> = methods().iter().map(|m| m.id).collect();
        backend.sort_unstable();
        let fixture: Vec<String> = serde_json::from_str(FIXTURE).expect("method-ids.json is a JSON array of strings");
        let fixture: Vec<&str> = fixture.iter().map(|s| s.as_str()).collect();
        let mut fixture_sorted = fixture.clone();
        fixture_sorted.sort_unstable();
        assert_eq!(fixture_sorted, backend, "scripts/checks/method-ids.json must list exactly the backend's method ids");
        assert_eq!(fixture.len(), fixture_sorted.len(), "no duplicates in the fixture");
    }
}
