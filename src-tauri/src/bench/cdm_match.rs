use super::*;

#[test]
fn env_switches_accept_only_0_or_1() {
    assert_eq!(env_switch("X", None, true), Ok(true), "unset keeps the default");
    assert_eq!(env_switch("X", None, false), Ok(false));
    assert_eq!(env_switch("X", Some("0"), true), Ok(false));
    assert_eq!(env_switch("X", Some(" 1 "), false), Ok(true));
    assert!(env_switch("X", Some("yes"), true).is_err());
    assert!(env_switch("X", Some(""), true).is_err());
}

#[cfg(windows)]
#[test]
fn env_values_must_be_unicode() {
    use std::os::windows::ffi::OsStringExt;
    let bad = std::ffi::OsString::from_wide(&[0x4D, 0xD800]);
    assert!(env_text("MAPIO_BENCH_DRIVE", Some(bad)).is_err(), "a lone surrogate is refused, not replaced");
    assert_eq!(env_text("X", Some("M:".into())), Ok(Some("M:".to_string())));
    assert_eq!(env_text("X", None), Ok(None));
}

#[test]
fn gap_switches_are_trimmed_and_checked() {
    assert_eq!(env_ms("G", None), Ok(None));
    assert_eq!(env_ms("G", Some(" 5000 ")), Ok(Some(5000)));
    assert_eq!(env_ms("G", Some("0")), Ok(Some(0)));
    assert_eq!(env_ms("G", Some("60000")), Ok(Some(60_000)));
    assert_eq!(env_ms("G", Some("31536000000")), Ok(Some(31_536_000_000)), "a 365-day gap is held whole in u64, not clamped");
    for bad in ["", " ", "1s", "-1", "1.5", "abc"] {
        assert!(env_ms("G", Some(bad)).is_err(), "{bad:?} must be refused");
    }
}

#[test]
fn warmup_alone_means_back_to_back_passes() {
    assert_eq!(harness_pass_gap(true, None), Some(0));
    assert_eq!(harness_pass_gap(false, None), None, "no warm-up: the pass gap follows the test gap, as in the app");
    assert_eq!(harness_pass_gap(true, Some(250)), Some(250));
    assert_eq!(harness_pass_gap(false, Some(0)), Some(0));
}

#[test]
fn config_line_keeps_the_format_compare_ps1_checks() {
    // compare.ps1: "MAPIO_CONFIG drive=$drive write_through=$WriteThrough warmup=1 gap_ms=5000 pass_gap_ms=0"
    assert_eq!(config_line("G:", false, true, 5000, Some(0)), "MAPIO_CONFIG drive=G: write_through=0 warmup=1 gap_ms=5000 pass_gap_ms=0");
    assert_eq!(config_line("R:", true, true, 5000, Some(0)), "MAPIO_CONFIG drive=R: write_through=1 warmup=1 gap_ms=5000 pass_gap_ms=0");
    assert_eq!(config_line("M:", true, false, 1000, None), "MAPIO_CONFIG drive=M: write_through=1 warmup=0 gap_ms=1000 pass_gap_ms=1000");
}

#[test]
fn burst_scale_multiplies_only_the_random_totals() {
    assert_eq!(env_burst_scale(None), Ok(1));
    assert_eq!(env_burst_scale(Some(" 8 ")), Ok(8));
    assert_eq!(env_burst_scale(Some("64")), Ok(64));
    for bad in ["0", "65", "", "two", "-1", "1.5"] {
        assert!(env_burst_scale(Some(bad)).is_err(), "{bad:?}");
    }
    // Scale 1 is the old fixed totals; scale 8 gives 4 GiB at Q32 T16 and 512 MiB at Q1; sequential is never scaled.
    assert_eq!((burst_total(true, 8, 1), burst_total(false, 512, 1), burst_total(false, 1, 1)), (2 << 30, 512 << 20, 64 << 20));
    assert_eq!((burst_total(false, 512, 8), burst_total(false, 1, 8), burst_total(true, 8, 8)), (4 << 30, 512 << 20, 2 << 30));
}

#[test]
fn new_switches_are_strict() {
    assert_eq!(env_affinity(None), Ok(Affinity::None), "unset means not pinned");
    assert_eq!(env_affinity(Some(" round_robin ")), Ok(Affinity::RoundRobin));
    assert_eq!(env_affinity(Some("spread_cores")), Ok(Affinity::SpreadCores));
    for bad in ["", "rr", "Round_Robin", "1"] {
        assert!(env_affinity(Some(bad)).is_err(), "{bad:?}");
    }
    assert_eq!(env_pattern(None), Ok("random".to_string()));
    assert_eq!(env_pattern(Some("cdm_z")), Ok("cdm_z".to_string()));
    assert!(env_pattern(Some("dedupe")).is_err());
    assert_eq!(env_passes(None), Ok(2));
    assert_eq!(env_passes(Some(" 3 ")), Ok(3));
    for bad in ["0", "21", "", "two"] {
        assert!(env_passes(Some(bad)).is_err(), "{bad:?}");
    }
    assert_eq!(env_seed(None), Ok(None));
    assert_eq!(env_seed(Some("42")), Ok(Some(42)));
    assert!(env_seed(Some("-1")).is_err() && env_seed(Some("")).is_err());
}

#[test]
fn config_line_keeps_the_compare_ps1_prefix_and_adds_fields_after_it() {
    let c = |n: u8| Some(Cpu { group: 0, number: n });
    let line = format!("{}{}", config_line("G:", false, true, 5000, Some(0)), config_tail(Affinity::RoundRobin, &[c(0), c(1)], false, true, "random", 2, None));
    let want = "MAPIO_CONFIG drive=G: write_through=0 warmup=1 gap_ms=5000 pass_gap_ms=0";
    assert!(line.starts_with(&format!("{want} ")), "{line}");
    assert_eq!(&line[want.len()..], " affinity=round_robin cpus=0:0,0:1 stamp=batch sync_q1=1 pattern=random passes=2 seed=none");
    let none = config_tail(Affinity::None, &[None, None], true, false, "unique", 3, Some(7));
    assert_eq!(none, " affinity=none cpus=none stamp=per_entry sync_q1=0 pattern=unique passes=3 seed=7");
}

#[test]
fn harness_columns_show_median_and_oios() {
    let r = TestResult { total_oio: 256, qd_device: Some(255.84), median_mbps: Some(1_234_500_000.0), ..Default::default() };
    assert_eq!(oio_text(&r), "256 / 255.8");
    assert_eq!(median_text(&r), "1234.5");
    let old = TestResult { total_oio: 1, ..Default::default() };
    assert_eq!((oio_text(&old), median_text(&old)), ("1 / -".to_string(), "-".to_string()));
}

#[test]
fn l3_local_switch_and_config_fields() {
    assert_eq!(env_affinity(Some("l3_local")), Ok(Affinity::L3Local));
    assert!(env_affinity(Some("L3_local")).is_err() && env_affinity(Some("l3")).is_err());
    assert_eq!(config_tail3(Some(16), false), " l3_size=16 l3_oversubscribed=0");
    assert_eq!(config_tail3(None, false), " l3_size=none l3_oversubscribed=0");
    assert_eq!(config_tail3(Some(8), true), " l3_size=8 l3_oversubscribed=1");
    let c = |n: u8| Some(Cpu { group: 0, number: n });
    let line = format!("{}{}{}{}", config_line("G:", false, true, 5000, Some(0)), config_tail(Affinity::L3Local, &[c(16), c(17)], false, false, "random", 2, None), config_tail2(16, "all"), config_tail3(Some(16), false));
    assert_eq!(line, "MAPIO_CONFIG drive=G: write_through=0 warmup=1 gap_ms=5000 pass_gap_ms=0 affinity=l3_local cpus=0:16,0:17 stamp=batch sync_q1=0 pattern=random passes=2 seed=none affinity_start=16 only=all l3_size=16 l3_oversubscribed=0");
}

#[test]
fn test_filter_and_start_switches() {
    assert_eq!(env_only(None), Ok("all"));
    for o in ONLY {
        assert_eq!(env_only(Some(&format!(" {o} "))), Ok(o));
    }
    for bad in ["", "SEQ", "writes", "seq-read", "1"] {
        assert!(env_only(Some(bad)).is_err(), "{bad:?}");
    }
    // (seq, read_pct): SEQ read, SEQ write, RND read, RND write.
    let kinds = [(true, 100u32), (true, 0u32), (false, 100u32), (false, 0u32)];
    let kept = |only: &str| kinds.iter().map(|(s, r)| keep_test(only, *s, *r)).collect::<Vec<_>>();
    assert_eq!(kept("all"), vec![true, true, true, true]);
    assert_eq!(kept("seq"), vec![true, true, false, false]);
    assert_eq!(kept("seq_read"), vec![true, false, false, false], "only sequential reads; nothing writes after the fill");
    assert_eq!(kept("rnd"), vec![false, false, true, true]);
    assert_eq!(kept("rnd_read"), vec![false, false, true, false]);
    assert_eq!(kept("read"), vec![true, false, true, false]);
    assert!(!keep_test("read", true, 70), "a mixed test writes, so a read filter drops it");
    assert_eq!(env_start(None), Ok(0));
    assert_eq!(env_start(Some(" 4 ")), Ok(4));
    for bad in ["", "-1", "cpu4", "1.5"] {
        assert!(env_start(Some(bad)).is_err(), "{bad:?}");
    }
    assert_eq!(env_passes(Some("6")), Ok(6));
    assert_eq!(env_passes(Some("20")), Ok(20));
    assert_eq!(config_tail2(2, "seq_read"), " affinity_start=2 only=seq_read");
}

#[test]
fn harness_reports_no_implicit_reference() {
    let result = TestResult { name: "fixture row".into(), mbps: 123_000_000.0, iops: 456.0, lat_avg_us: 7.0, ..Default::default() };
    let report = harness_report(&[result]);
    assert!(report.contains(REFERENCE_NOTICE));
    assert!(report.contains("fixture row") && report.contains("123.0") && report.contains("456"));
    assert!(!report.contains("CDM MB/s") && !report.contains("ratio"));
}

fn cdm_default_tests() -> Vec<TestSpec> {
    let t = |name: &str, bs: u64, qd: u32, th: u32, seq: bool, r: u32| TestSpec { name: name.into(), bs, qd, threads: th, seq, read_pct: r, secs: Some(5), ..Default::default() };
    let mut tests = Vec::new();
    for (r, tag) in [(100u32, "read"), (0u32, "write")] {
        tests.push(t(&format!("SEQ 1MiB Q8 T1 {tag}"), 1 << 20, 8, 1, true, r));
        tests.push(t(&format!("SEQ 128KiB Q32 T1 {tag}"), 128 << 10, 32, 1, true, r));
        // The NVMe profile's random test is Q32 T16 (method.rs, CDM 9.0.3 source).
        tests.push(t(&format!("RND 4KiB Q32 T16 {tag}"), 4096, 32, 16, false, r));
        tests.push(t(&format!("RND 4KiB Q1 T1 {tag}"), 4096, 1, 1, false, r));
    }
    tests
}

/// Runs the CrystalDiskMark-style workload and reports its measured rows.
#[test]
#[ignore = "a full CrystalDiskMark-style run on MAPIO_BENCH_DRIVE: minutes of real drive I/O; run by hand only"]
fn bench_cdm_match() {
    let drive = bench_env("MAPIO_BENCH_DRIVE").expect("set MAPIO_BENCH_DRIVE");
    let mut tests = cdm_default_tests();
    // MAPIO_BENCH_WRITE_THROUGH=0|1 (default 1); CrystalDiskMark 8.0.4 itself runs without write-through.
    // MAPIO_BENCH_WARMUP=0|1 (default 0): one discarded pass before the measured ones, as CDM 8.0.4 does.
    // MAPIO_BENCH_PASS_GAP_MS: pause between passes (default: 0 with the warm-up on, as CDM 8.0.4 runs its passes
    // back to back; otherwise MAPIO_BENCH_GAP_MS, the pause between tests, as in the app).
    // MAPIO_BENCH_GAP_MS (default 1000) and MAPIO_BENCH_PASS_GAP_MS: whole ms, 0 or more; anything else is refused.
    // MAPIO_BENCH_AFFINITY=none|round_robin|spread_cores (default none; CDM's DiskSpd line pins with -ag, which is
    // round_robin). MAPIO_BENCH_SYNC_Q1=0|1 (default 0; DiskSpd uses blocking I/O at one request per thread).
    // MAPIO_BENCH_PER_ENTRY_STAMP=0|1 (default 0: one completion stamp per batch). MAPIO_BENCH_PATTERN (default
    // random; also zero, repeat, unique, cdm_z). MAPIO_BENCH_PASSES=1..20 (default 2, as CDM). MAPIO_BENCH_SEED: a
    // fixed offset seed (whole number), unset = fresh. Experiment switches (`env_tuning`, all off when unset):
    // MAPIO_BENCH_LOOP=batch|lookaside, MAPIO_BENCH_STATS=full|lean, MAPIO_BENCH_CLOCK=submit|batch,
    // MAPIO_BENCH_PRIORITY=normal|above_normal|highest, MAPIO_BENCH_OPEN=mapio|diskspd, MAPIO_BENCH_PREALLOC=0|1,
    // MAPIO_BENCH_CYCLES=0|1.
    let strict = |r: Result<bool, String>| r.unwrap_or_else(|e| panic!("{e}"));
    let write_through = strict(env_switch("MAPIO_BENCH_WRITE_THROUGH", bench_env("MAPIO_BENCH_WRITE_THROUGH").as_deref(), true));
    let warmup = strict(env_switch("MAPIO_BENCH_WARMUP", bench_env("MAPIO_BENCH_WARMUP").as_deref(), false));
    let sync_q1 = strict(env_switch("MAPIO_BENCH_SYNC_Q1", bench_env("MAPIO_BENCH_SYNC_Q1").as_deref(), false));
    let per_entry_stamp = strict(env_switch("MAPIO_BENCH_PER_ENTRY_STAMP", bench_env("MAPIO_BENCH_PER_ENTRY_STAMP").as_deref(), false));
    let explicit_pass_gap = env_ms("MAPIO_BENCH_PASS_GAP_MS", bench_env("MAPIO_BENCH_PASS_GAP_MS").as_deref()).unwrap_or_else(|e| panic!("{e}"));
    let pass_gap_ms = harness_pass_gap(warmup, explicit_pass_gap);
    let gap_ms = env_ms("MAPIO_BENCH_GAP_MS", bench_env("MAPIO_BENCH_GAP_MS").as_deref()).unwrap_or_else(|e| panic!("{e}")).unwrap_or(1000);
    let affinity = env_affinity(bench_env("MAPIO_BENCH_AFFINITY").as_deref()).unwrap_or_else(|e| panic!("{e}"));
    let pattern = env_pattern(bench_env("MAPIO_BENCH_PATTERN").as_deref()).unwrap_or_else(|e| panic!("{e}"));
    let passes = env_passes(bench_env("MAPIO_BENCH_PASSES").as_deref()).unwrap_or_else(|e| panic!("{e}"));
    let fixed_seed = env_seed(bench_env("MAPIO_BENCH_SEED").as_deref()).unwrap_or_else(|e| panic!("{e}"));
    // MAPIO_BENCH_AFFINITY_START: logical CPU in group 0 that pinning starts at (default 0).
    let affinity_start = env_start(bench_env("MAPIO_BENCH_AFFINITY_START").as_deref()).unwrap_or_else(|e| panic!("{e}"));
    // MAPIO_BENCH_ONLY=all|seq|seq_read|rnd|rnd_read|read (default all): run only those tests. The file is still
    // filled first; with a read-only filter nothing else writes.
    let only = env_only(bench_env("MAPIO_BENCH_ONLY").as_deref()).unwrap_or_else(|e| panic!("{e}"));
    tests.retain(|t| keep_test(only, t.seq, t.read_pct));
    // MAPIO_BENCH_BURST=0|1 (default 0): burst-probe by fixed byte/request amount instead of time saturation
    // (2 GiB seq, 512 MiB Q32 T16 rnd, 64 MiB Q1 rnd) to avoid SSD pSLC cache exhaustion / GC carry-over.
    let burst = strict(env_switch("MAPIO_BENCH_BURST", bench_env("MAPIO_BENCH_BURST").as_deref(), false));
    // MAPIO_BENCH_BURST_SCALE (1-64, default 1): multiplies the random tests' burst totals (see `env_burst_scale`).
    let burst_scale = env_burst_scale(bench_env("MAPIO_BENCH_BURST_SCALE").as_deref()).unwrap_or_else(|e| panic!("{e}"));
    if burst {
        for t in &mut tests {
            t.split_bytes = true;
            t.min_bytes = Some(burst_total(t.seq, t.qd * t.threads, burst_scale));
        }
    }
    // Experiment switches (delta-plan.md): MAPIO_BENCH_LOOP, _STATS, _CLOCK, _PRIORITY, _OPEN, _PREALLOC, _CYCLES.
    // Unset = off. Printed on their own MAPIO_TUNING line, so the MAPIO_CONFIG line compare.ps1 checks is unchanged.
    let tuning = env_tuning(bench_env).unwrap_or_else(|e| panic!("{e}"));
    println!("{}", tuning_line(&tuning));
    // The CPUs workers 0..15 get (the profile's most threads), from the same plan the engine uses.
    let max_threads = tests.iter().map(|t| t.threads).max().unwrap_or(1) as usize;
    let (pins, l3_size, l3_over) = if affinity == Affinity::None {
        (vec![None; max_threads], None, false)
    } else {
        let topo = read_topology().unwrap_or_else(|e| panic!("{e}"));
        let pins = affinity_plan(affinity, max_threads, &topo, affinity_start).unwrap_or_else(|e| panic!("{e}"));
        (pins, l3_domain(&topo, affinity_start).map(|d| d.len()), l3_oversubscribed(affinity, max_threads, &topo, affinity_start))
    };
    // One line the comparison script checks, so a stale binary that ignores these settings is caught. The fields
    // compare.ps1 matches come first, unchanged; the new ones follow pass_gap_ms.
    println!("{}{}{}{}", config_line(&drive, write_through, warmup, gap_ms, pass_gap_ms), config_tail(affinity, &pins, per_entry_stamp, sync_q1, &pattern, passes, fixed_seed), config_tail2(affinity_start, only), config_tail3(l3_size, l3_over));
    // Read before the run, so a refused value stops the harness before any I/O.
    let out_path = bench_env("MAPIO_BENCH_OUT");
    let cfg = BenchConfig { drive, size_mb: 1024, secs: 5, tests, label: "cdm".into(), repeat: passes, gap_ms, unbuffered: true, write_through, pattern, warmup, pass_gap_ms, affinity, affinity_start, per_entry_stamp, sync_q1, seed: fixed_seed, tuning, ..Default::default() };
    let out = Arc::new(parking_lot::Mutex::new(Vec::<TestResult>::new()));
    let done = Arc::new(parking_lot::Mutex::new(None::<BenchRun>));
    let (o, d) = (out.clone(), done.clone());
    run(cfg, Arc::new(AtomicBool::new(false)), move |ev| match ev {
        BenchEvent::Result { result, .. } => o.lock().push(result),
        BenchEvent::Done { run } => *d.lock() = Some(run),
        BenchEvent::Failed { error, .. } => panic!("{error}"),
        _ => {}
    });
    // MAPIO_BENCH_OUT: save the whole run (every result, histogram, series and traffic total) as JSON.
    if let (Some(path), Some(run)) = (out_path, done.lock().as_ref()) {
        std::fs::write(path, serde_json::to_string_pretty(run).unwrap()).unwrap();
    }
    print!("{}", harness_report(&out.lock()));
}

/// Folder and name of the cross-file experiment's MapIO-made file (`bench_xfile`).
const XFILE_DIR: &str = "mapio-xfile";
const XFILE_NAME: &str = "mapio-bench.tmp";

/// Cross-file experiment (delta-plan.md, H): separates the test file from the engine.
/// - MAPIO_BENCH_XFILE=prepare: makes MapIO's 1 GiB test file at <drive>\mapio-xfile\mapio-bench.tmp with MapIO's
///   own fill (MAPIO_BENCH_PREALLOC and MAPIO_BENCH_PATTERN apply) and leaves it there for another tool.
/// - MAPIO_BENCH_XFILE=run: runs the eight default CDM workloads (CDM layout: MAPIO_BENCH_WARMUP, MAPIO_BENCH_PASSES
///   passes back to back, MAPIO_BENCH_GAP_MS between tests; MAPIO_BENCH_ONLY, the pinning and the MAPIO_BENCH_LOOP...
///   switches apply) on an EXISTING file: that one, or DiskSpd's <drive>\cdm-bench\cdm.tmp. It is not refilled.
///   MAPIO_BENCH_FILE must name exactly one of those paths; anything else is refused before any I/O. The file must
///   be 1 GiB, a plain file with one name, in a plain folder. The script that made the file deletes it.
///   MAPIO_BENCH_OUT: the run record (as bench_cdm_match writes it).
#[cfg(windows)]
#[test]
#[ignore = "the cross-file cache run on MAPIO_BENCH_DRIVE, in two steps (prepare, then run): real drive I/O; run by hand only"]
fn bench_xfile() {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::os::windows::io::AsRawHandle;
    let drive = bench_env("MAPIO_BENCH_DRIVE").expect("set MAPIO_BENCH_DRIVE").trim().trim_end_matches('\\').to_ascii_uppercase();
    let mode = bench_env("MAPIO_BENCH_XFILE").expect("set MAPIO_BENCH_XFILE=prepare|run");
    let file = bench_env("MAPIO_BENCH_FILE").expect("set MAPIO_BENCH_FILE");
    let path = xfile_target(&drive, &file, &mode).unwrap_or_else(|e| panic!("{e}"));
    sys::check_drive(&drive).unwrap_or_else(|e| panic!("{e}"));
    let strict = |r: Result<bool, String>| r.unwrap_or_else(|e| panic!("{e}"));
    let write_through = strict(env_switch("MAPIO_BENCH_WRITE_THROUGH", bench_env("MAPIO_BENCH_WRITE_THROUGH").as_deref(), false));
    let warmup = strict(env_switch("MAPIO_BENCH_WARMUP", bench_env("MAPIO_BENCH_WARMUP").as_deref(), true));
    let sync_q1 = strict(env_switch("MAPIO_BENCH_SYNC_Q1", bench_env("MAPIO_BENCH_SYNC_Q1").as_deref(), false));
    let gap_ms = env_ms("MAPIO_BENCH_GAP_MS", bench_env("MAPIO_BENCH_GAP_MS").as_deref()).unwrap_or_else(|e| panic!("{e}")).unwrap_or(5000);
    let affinity = env_affinity(bench_env("MAPIO_BENCH_AFFINITY").as_deref()).unwrap_or_else(|e| panic!("{e}"));
    let affinity_start = env_start(bench_env("MAPIO_BENCH_AFFINITY_START").as_deref()).unwrap_or_else(|e| panic!("{e}"));
    let pattern = env_pattern(bench_env("MAPIO_BENCH_PATTERN").as_deref()).unwrap_or_else(|e| panic!("{e}"));
    let passes = env_passes(bench_env("MAPIO_BENCH_PASSES").as_deref()).unwrap_or_else(|e| panic!("{e}"));
    let only = env_only(bench_env("MAPIO_BENCH_ONLY").as_deref()).unwrap_or_else(|e| panic!("{e}"));
    let tuning = env_tuning(bench_env).unwrap_or_else(|e| panic!("{e}"));
    let out_path = bench_env("MAPIO_BENCH_OUT");
    let size = 1024u64 << 20;
    let topology = if affinity == Affinity::None { None } else { Some(Arc::new(read_topology().unwrap_or_else(|e| panic!("{e}")))) };
    let mut opts = Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, unbuffered: true, write_through, pattern: pattern.clone(), ident: None, physical: None, raw_edge: 0, volumes_checked: false, error_log: None, existing: false, affinity, affinity_start, affinity_list: Vec::new(), topology, per_entry_stamp: false, sync_q1, tuning, buffers: BufPlan::default() };
    let stop = Arc::new(AtomicBool::new(false));
    let traffic = Arc::new(std::sync::Mutex::new(Traffic::default()));
    println!("MAPIO_XFILE mode={} file={} write_through={} warmup={warmup} gap_ms={gap_ms} affinity={} affinity_start={affinity_start} sync_q1={} pattern={pattern} passes={passes} only={only}", mode.trim(), path.display(), write_through as u8, affinity.name(), sync_q1 as u8);
    println!("{}", tuning_line(&tuning));
    // Extent count of the file, read with an unbuffered read-only handle (no cache map is created).
    let extents = |p: &Path| std::fs::OpenOptions::new().read(true).custom_flags(0x2000_0000).open(p).ok().and_then(|f| sys::extent_count(&f));
    if mode.trim() == "prepare" {
        let dir = path.parent().expect("a folder");
        sys::create_private_dir(dir).unwrap_or_else(|e| panic!("could not create {} (it must not exist yet): {e}", dir.display()));
        prepare(&path, size, &opts, 42, &stop, &traffic, &|_| {}).unwrap_or_else(|e| panic!("{e}"));
        println!("MAPIO_XFILE_READY file={} bytes={size} extents={}", path.display(), extents(&path).map_or("unknown".to_string(), |n| n.to_string()));
        return;
    }
    // run: the existing file must be a plain 1 GiB file with one name, in a plain folder (no link anywhere).
    const REPARSE: u32 = 0x400;
    let dir = path.parent().expect("a folder");
    let dm = std::fs::symlink_metadata(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
    assert!(dm.is_dir() && dm.file_attributes() & REPARSE == 0, "{} is not a plain folder", dir.display());
    let fm = std::fs::symlink_metadata(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    assert!(fm.is_file() && fm.file_attributes() & REPARSE == 0, "{} is not a plain file", path.display());
    assert_eq!(fm.len(), size, "{} must be exactly 1 GiB", path.display());
    let id = {
        let f = std::fs::OpenOptions::new().read(true).custom_flags(0x2000_0000).open(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let h = windows::Win32::Foundation::HANDLE(f.as_raw_handle() as _);
        let id = sys::ident(h).unwrap_or_else(|e| panic!("{e}"));
        sys::check_ident(h, id).unwrap_or_else(|e| panic!("{} has more than one name: {e}", path.display()));
        id
    };
    opts.ident = Some(id);
    println!("MAPIO_XFILE_FILE file={} bytes={size} extents={}", path.display(), extents(&path).map_or("unknown".to_string(), |n| n.to_string()));
    let mut tests = cdm_default_tests();
    tests.retain(|t| keep_test(only, t.seq, t.read_pct));
    let plan = PassPlan { warmup, passes, pass_gap_ms: 0 };
    let mut results = Vec::new();
    for (i, spec) in tests.iter().enumerate() {
        if i > 0 {
            pause(gap_ms, &stop);
        }
        let r = run_passes(plan, || run_test(&path, size, 5, spec, &opts, seed(), &stop, &traffic, None, |_, _, _| {}), |ms| pause(ms, &stop), || false).unwrap_or_else(|e| panic!("{}: {e}", spec.name));
        println!("{:<26} best {:>9.1} MB/s  median {:>9}  {:>10.0} IOPS  {:>8.1} us  OIOs {:>14}  passes {:?} flags {:?}", r.name, r.mbps / 1e6, median_text(&r), r.iops, r.lat_avg_us, oio_text(&r), r.pass_mbps.iter().map(|x| (x / 1e6).round()).collect::<Vec<_>>(), r.flags);
        results.push(r);
    }
    let t_all = *traffic.lock().unwrap_or_else(|e| e.into_inner());
    let run = BenchRun { id: now_ms(), label: "xfile".into(), drive: drive.clone(), when: now_ms(), size_mb: 1024, secs: 5, unbuffered: true, write_through, warmup, gap_ms, pass_gap_ms: Some(0), repeat: passes, pattern, affinity, affinity_start, sync_q1, tuning, app_version: APP_VERSION.to_string(), total_bytes_r: t_all.read, total_bytes_w: t_all.written, status: "completed".into(), results, ..Default::default() };
    if let Some(p) = out_path {
        std::fs::write(p, serde_json::to_string_pretty(&run).unwrap()).unwrap();
    }
}

/// The only files `bench_xfile` accepts: MapIO's own cross-file target (both modes) and DiskSpd's CDM test file
/// (run only), on the named drive, compared without regard to case. Returns the canonical path.
fn xfile_target(drive: &str, file: &str, mode: &str) -> Result<PathBuf, String> {
    let d = drive.trim().trim_end_matches('\\').to_ascii_uppercase();
    let b = d.as_bytes();
    if b.len() != 2 || !b[0].is_ascii_alphabetic() || b[1] != b':' {
        return Err(format!("MAPIO_BENCH_DRIVE must be a drive letter such as G:, got {drive:?}"));
    }
    let mine = format!("{d}\\{XFILE_DIR}\\{XFILE_NAME}");
    let diskspd = format!("{d}\\cdm-bench\\cdm.tmp");
    let shared = format!("{d}\\iobw.tst");
    let allowed: Vec<&str> = match mode.trim() {
        "prepare" => vec![mine.as_str()],
        "run" => vec![mine.as_str(), diskspd.as_str(), shared.as_str()],
        m => return Err(format!("MAPIO_BENCH_XFILE must be prepare or run, got {m:?}")),
    };
    let f = file.trim();
    allowed.iter().find(|a| a.eq_ignore_ascii_case(f)).map(|a| PathBuf::from(*a)).ok_or_else(|| format!("MAPIO_BENCH_FILE must be {} for MAPIO_BENCH_XFILE={}, got {f:?}", allowed.join(" or "), mode.trim()))
}

/// The experiment switches (`Tuning`): MAPIO_BENCH_LOOP=batch|lookaside, MAPIO_BENCH_STATS=full|lean,
/// MAPIO_BENCH_CLOCK=submit|batch, MAPIO_BENCH_PRIORITY=normal|above_normal|highest, MAPIO_BENCH_OPEN=mapio|diskspd,
/// MAPIO_BENCH_PREALLOC=0|1, MAPIO_BENCH_CYCLES=0|1. Unset = the default (off); anything else is refused.
fn env_tuning(get: impl Fn(&str) -> Option<String>) -> Result<Tuning, String> {
    fn one_of<T: Copy>(name: &str, v: Option<String>, names: &[(&str, T)], default: T) -> Result<T, String> {
        match v.as_deref().map(str::trim) {
            None => Ok(default),
            Some(s) => names.iter().find(|n| n.0 == s).map(|n| n.1).ok_or_else(|| format!("{name} must be one of {}, got {s:?}", names.iter().map(|n| n.0).collect::<Vec<_>>().join(", "))),
        }
    }
    let d = Tuning::default();
    Ok(Tuning {
        loop_mode: one_of("MAPIO_BENCH_LOOP", get("MAPIO_BENCH_LOOP"), &[("batch", LoopMode::Batch), ("lookaside", LoopMode::Lookaside)], d.loop_mode)?,
        stats: one_of("MAPIO_BENCH_STATS", get("MAPIO_BENCH_STATS"), &[("full", Stats::Full), ("lean", Stats::Lean)], d.stats)?,
        clock: one_of("MAPIO_BENCH_CLOCK", get("MAPIO_BENCH_CLOCK"), &[("submit", Clock::Submit), ("batch", Clock::Batch)], d.clock)?,
        priority: one_of("MAPIO_BENCH_PRIORITY", get("MAPIO_BENCH_PRIORITY"), &[("normal", Priority::Normal), ("above_normal", Priority::AboveNormal), ("highest", Priority::Highest)], d.priority)?,
        open: one_of("MAPIO_BENCH_OPEN", get("MAPIO_BENCH_OPEN"), &[("mapio", OpenMode::Mapio), ("diskspd", OpenMode::Diskspd)], d.open)?,
        prealloc: env_switch("MAPIO_BENCH_PREALLOC", get("MAPIO_BENCH_PREALLOC").as_deref(), d.prealloc)?,
        cycles: env_switch("MAPIO_BENCH_CYCLES", get("MAPIO_BENCH_CYCLES").as_deref(), d.cycles)?,
        engine: one_of("MAPIO_BENCH_ENGINE", get("MAPIO_BENCH_ENGINE"), &[("native", Engine::Native), ("ioring", Engine::Ioring), ("libaio", Engine::Libaio), ("preadv2", Engine::Preadv2)], d.engine)?,
        rwf_hipri: env_switch("MAPIO_BENCH_RWF_HIPRI", get("MAPIO_BENCH_RWF_HIPRI").as_deref(), d.rwf_hipri)?,
        rwf_dsync: env_switch("MAPIO_BENCH_RWF_DSYNC", get("MAPIO_BENCH_RWF_DSYNC").as_deref(), d.rwf_dsync)?,
        rwf_nowait: env_switch("MAPIO_BENCH_RWF_NOWAIT", get("MAPIO_BENCH_RWF_NOWAIT").as_deref(), d.rwf_nowait)?,
        registered: env_switch("MAPIO_BENCH_REGISTERED", get("MAPIO_BENCH_REGISTERED").as_deref(), d.registered)?,
        poll: one_of("MAPIO_BENCH_POLL", get("MAPIO_BENCH_POLL"), &[("none", PollMode::None), ("spin", PollMode::Spin), ("iopoll", PollMode::Iopoll), ("sqpoll", PollMode::Sqpoll)], d.poll)?,
        submit_batch: count("MAPIO_BENCH_SUBMIT_BATCH", get("MAPIO_BENCH_SUBMIT_BATCH"), d.submit_batch)?,
        reap_min: count("MAPIO_BENCH_REAP_MIN", get("MAPIO_BENCH_REAP_MIN"), d.reap_min)?,
        reap_max: count("MAPIO_BENCH_REAP_MAX", get("MAPIO_BENCH_REAP_MAX"), d.reap_max)?,
    })
}

/// A whole number of requests from an environment value; unset keeps the default, anything else that is not a number is refused.
fn count(name: &str, v: Option<String>, default: u32) -> Result<u32, String> {
    match v.as_deref().map(str::trim) {
        None => Ok(default),
        Some(s) => s.parse::<u32>().map_err(|_| format!("{name} must be a whole number, got {s:?}")),
    }
}

/// The MAPIO_TUNING line (always printed by the harnesses; the experiment script checks it). Names as saved.
fn tuning_line(t: &Tuning) -> String {
    let n = |v: serde_json::Value| v.as_str().map_or_else(|| v.to_string(), str::to_string);
    format!(
        "MAPIO_TUNING loop={} stats={} clock={} priority={} open={} prealloc={} cycles={}",
        n(serde_json::to_value(t.loop_mode).unwrap()),
        n(serde_json::to_value(t.stats).unwrap()),
        n(serde_json::to_value(t.clock).unwrap()),
        n(serde_json::to_value(t.priority).unwrap()),
        n(serde_json::to_value(t.open).unwrap()),
        t.prealloc as u8,
        t.cycles as u8
    )
}

#[test]
fn tuning_switches_are_strict_and_printed() {
    let env = |pairs: &'static [(&'static str, &'static str)]| move |k: &str| pairs.iter().find(|p| p.0 == k).map(|p| p.1.to_string());
    assert_eq!(env_tuning(env(&[])), Ok(Tuning::default()), "unset means off");
    assert_eq!(tuning_line(&Tuning::default()), "MAPIO_TUNING loop=batch stats=full clock=submit priority=normal open=mapio prealloc=0 cycles=0");
    let all = env_tuning(env(&[("MAPIO_BENCH_LOOP", " lookaside "), ("MAPIO_BENCH_STATS", "lean"), ("MAPIO_BENCH_CLOCK", "batch"), ("MAPIO_BENCH_PRIORITY", "above_normal"), ("MAPIO_BENCH_OPEN", "diskspd"), ("MAPIO_BENCH_PREALLOC", "1"), ("MAPIO_BENCH_CYCLES", "1")])).unwrap();
    assert_eq!(all, Tuning { loop_mode: LoopMode::Lookaside, stats: Stats::Lean, clock: Clock::Batch, priority: Priority::AboveNormal, open: OpenMode::Diskspd, prealloc: true, cycles: true, ..Tuning::default() });
    let io = env_tuning(env(&[("MAPIO_BENCH_ENGINE", "ioring"), ("MAPIO_BENCH_REGISTERED", "1"), ("MAPIO_BENCH_POLL", "sqpoll"), ("MAPIO_BENCH_SUBMIT_BATCH", "4"), ("MAPIO_BENCH_REAP_MIN", "2"), ("MAPIO_BENCH_REAP_MAX", "32")])).unwrap();
    assert_eq!(io, Tuning { engine: Engine::Ioring, registered: true, poll: PollMode::Sqpoll, submit_batch: 4, reap_min: 2, reap_max: 32, ..Tuning::default() });
    assert!(env_tuning(env(&[("MAPIO_BENCH_REAP_MAX", "many")])).is_err());
    assert_eq!(tuning_line(&all), "MAPIO_TUNING loop=lookaside stats=lean clock=batch priority=above_normal open=diskspd prealloc=1 cycles=1");
    for (k, bad) in [("MAPIO_BENCH_LOOP", "Lookaside"), ("MAPIO_BENCH_LOOP", ""), ("MAPIO_BENCH_STATS", "off"), ("MAPIO_BENCH_CLOCK", "qpc"), ("MAPIO_BENCH_PRIORITY", "realtime"), ("MAPIO_BENCH_OPEN", "DiskSpd"), ("MAPIO_BENCH_PREALLOC", "yes"), ("MAPIO_BENCH_CYCLES", "2")] {
        let pairs: &'static [(&'static str, &'static str)] = Box::leak(vec![(k, bad)].into_boxed_slice());
        assert!(env_tuning(env(pairs)).is_err(), "{k}={bad:?} must be refused");
    }
}

#[test]
fn cross_file_targets_are_fixed() {
    let ok = |d: &str, f: &str, m: &str| xfile_target(d, f, m).map(|p| p.to_string_lossy().into_owned());
    assert_eq!(ok("G:", r"G:\mapio-xfile\mapio-bench.tmp", "prepare"), Ok(r"G:\mapio-xfile\mapio-bench.tmp".to_string()));
    assert_eq!(ok(" r:\\ ", r"r:\MAPIO-XFILE\mapio-bench.tmp", "run"), Ok(r"R:\mapio-xfile\mapio-bench.tmp".to_string()), "case-insensitive, canonical result");
    assert_eq!(ok("G:", r"G:\iobw.tst", "run"), Ok(r"G:\iobw.tst".to_string()), "shared fixture for Iometer, fio, DiskSpd and MapIO");
    assert_eq!(ok("G:", r"G:\cdm-bench\cdm.tmp", "run"), Ok(r"G:\cdm-bench\cdm.tmp".to_string()));
    assert!(xfile_target("G:", r"G:\cdm-bench\cdm.tmp", "prepare").is_err(), "MapIO never creates DiskSpd's file");
    for bad in [r"H:\cdm-bench\cdm.tmp", r"G:\cdm-bench\..\cdm-bench\cdm.tmp", r"G:/cdm-bench/cdm.tmp", r"\\?\G:\cdm-bench\cdm.tmp", r"G:\Users\x.tmp", "", r"G:\mapio-xfile"] {
        assert!(xfile_target("G:", bad, "run").is_err(), "{bad:?} must be refused");
    }
    assert!(xfile_target("G:", r"G:\cdm-bench\cdm.tmp", "write").is_err());
    assert!(xfile_target("GG:", r"GG:\cdm-bench\cdm.tmp", "run").is_err());
}

#[test]
fn cdm_profile_has_all_eight_read_write_workloads_and_block_sizes() {
    let tests = cdm_default_tests();
    assert_eq!(tests.len(), 8);
    assert_eq!(tests.iter().map(|test| (test.bs, test.qd, test.threads, test.seq, test.read_pct)).collect::<Vec<_>>(), vec![
        (1 << 20, 8, 1, true, 100), (128 << 10, 32, 1, true, 100), (4096, 32, 16, false, 100), (4096, 1, 1, false, 100),
        (1 << 20, 8, 1, true, 0), (128 << 10, 32, 1, true, 0), (4096, 32, 16, false, 0), (4096, 1, 1, false, 0),
    ]);
}

/// "median" column: the median of the measured passes (MB/s), "-" with one pass.
fn median_text(r: &TestResult) -> String {
    r.median_mbps.map_or("-".into(), |m| format!("{:.1}", m / 1e6))
}

/// "OIOs" column: requested outstanding I/Os / achieved (Little's law), e.g. "256 / 255.8".
fn oio_text(r: &TestResult) -> String {
    match r.qd_device {
        Some(d) => format!("{} / {d:.1}", r.total_oio),
        None => format!("{} / -", r.total_oio),
    }
}

/// MAPIO_CONFIG fields after `seed`: where pinning starts and the test filter.
/// MAPIO_CONFIG fields after `only`: logical CPUs in the L3 cache domain of the start CPU (none when not pinned
/// or unknown), and whether l3_local has more workers (the profile's most threads) than that domain has CPUs.
fn config_tail3(l3_size: Option<usize>, oversubscribed: bool) -> String {
    format!(" l3_size={} l3_oversubscribed={}", l3_size.map_or("none".to_string(), |n| n.to_string()), oversubscribed as u8)
}

fn config_tail2(affinity_start: u32, only: &str) -> String {
    format!(" affinity_start={affinity_start} only={only}")
}

/// MAPIO_BENCH_AFFINITY_START: unset = 0; otherwise a whole number (a logical CPU in group 0; checked against the
/// machine when the plan is made).
fn env_start(v: Option<&str>) -> Result<u32, String> {
    match v.map(str::trim) {
        None => Ok(0),
        Some(s) => s.parse::<u32>().map_err(|_| format!("MAPIO_BENCH_AFFINITY_START must be a whole number (a logical CPU in group 0), got {s:?}")),
    }
}

/// MAPIO_BENCH_BURST_SCALE: unset = 1; a whole number from 1 to 64 that multiplies the random tests' burst byte
/// totals (512 MiB Q32 T16, 64 MiB Q1) so a burst on a fast drive lasts long enough to measure. Sequential stays 2 GiB.
fn env_burst_scale(v: Option<&str>) -> Result<u64, String> {
    match v.map(str::trim) {
        None => Ok(1),
        Some(s) => s.parse::<u64>().ok().filter(|n| (1..=64).contains(n)).ok_or_else(|| format!("MAPIO_BENCH_BURST_SCALE must be a whole number from 1 to 64, got {s:?}")),
    }
}

/// Burst byte total of one test: 2 GiB sequential; random 512 MiB (more than one request in flight) or 64 MiB (Q1
/// T1), times `scale`. `compare.ps1 -BurstScale` gives fio the same total through `--io_size`.
fn burst_total(seq: bool, oio: u32, scale: u64) -> u64 {
    if seq {
        2u64 << 30
    } else {
        (if oio > 1 { 512u64 << 20 } else { 64u64 << 20 }) * scale
    }
}

/// The MAPIO_BENCH_ONLY filters.
const ONLY: [&str; 6] = ["all", "seq", "seq_read", "rnd", "rnd_read", "read"];

/// MAPIO_BENCH_ONLY: unset = all; otherwise exactly one of `ONLY`.
fn env_only(v: Option<&str>) -> Result<&'static str, String> {
    match v.map(str::trim) {
        None => Ok("all"),
        Some(s) => ONLY.iter().copied().find(|o| *o == s).ok_or_else(|| format!("MAPIO_BENCH_ONLY must be one of {}, got {s:?}", ONLY.join(", "))),
    }
}

/// Whether a test passes the filter. The "_read" filters and "read" keep only pure-read tests (read_pct 100).
fn keep_test(only: &str, seq: bool, read_pct: u32) -> bool {
    let read = read_pct >= 100;
    match only {
        "seq" => seq,
        "seq_read" => seq && read,
        "rnd" => !seq,
        "rnd_read" => !seq && read,
        "read" => read,
        _ => true,
    }
}

/// MAPIO_BENCH_AFFINITY: unset = none; otherwise exactly one of the mode names.
fn env_affinity(v: Option<&str>) -> Result<Affinity, String> {
    match v.map(str::trim) {
        None => Ok(Affinity::None),
        Some(s) => Affinity::parse(s).ok_or_else(|| format!("MAPIO_BENCH_AFFINITY must be none, round_robin, spread_cores, l3_local, p_first, e_first or groups, got {s:?}")),
    }
}

/// MAPIO_BENCH_PATTERN: unset = random; otherwise one of `PATTERNS`.
fn env_pattern(v: Option<&str>) -> Result<String, String> {
    match v.map(str::trim) {
        None => Ok("random".into()),
        Some(s) => check_pattern(s).map(|_| s.to_string()).map_err(|_| format!("MAPIO_BENCH_PATTERN must be one of {}, got {s:?}", PATTERNS.join(", "))),
    }
}

/// MAPIO_BENCH_PASSES: unset = 2 (CrystalDiskMark's); otherwise a whole number 1 to 20.
fn env_passes(v: Option<&str>) -> Result<u32, String> {
    match v.map(str::trim) {
        None => Ok(2),
        Some(s) => match s.parse::<u32>() {
            Ok(n) if (1..=20).contains(&n) => Ok(n),
            _ => Err(format!("MAPIO_BENCH_PASSES must be a whole number from 1 to 20, got {s:?}")),
        },
    }
}

/// MAPIO_BENCH_SEED: unset = a fresh seed every pass; otherwise a whole number.
fn env_seed(v: Option<&str>) -> Result<Option<u64>, String> {
    match v.map(str::trim) {
        None => Ok(None),
        Some(s) => s.parse::<u64>().map(Some).map_err(|_| format!("MAPIO_BENCH_SEED must be a whole number, got {s:?}")),
    }
}

/// The MAPIO_CONFIG fields after pass_gap_ms: pinning and the CPU of workers 0..n-1, latency stamping, the Q1
/// path, the write pattern, measured passes and the seed.
fn config_tail(affinity: Affinity, pins: &[Option<Cpu>], per_entry_stamp: bool, sync_q1: bool, pattern: &str, passes: u32, seed: Option<u64>) -> String {
    let cpus = if pins.iter().all(Option::is_none) { "none".to_string() } else { pins.iter().map(|p| p.map_or("-".to_string(), |c| c.to_string())).collect::<Vec<_>>().join(",") };
    let seed = seed.map_or("none".to_string(), |s| s.to_string());
    format!(" affinity={} cpus={cpus} stamp={} sync_q1={} pattern={pattern} passes={passes} seed={seed}", affinity.name(), if per_entry_stamp { "per_entry" } else { "batch" }, sync_q1 as u8)
}

/// Reads a 0/1 switch from the environment; unset gives `default`, anything else is refused.
fn env_switch(name: &str, value: Option<&str>, default: bool) -> Result<bool, String> {
    match value.map(str::trim) {
        None => Ok(default),
        Some("0") => Ok(false),
        Some("1") => Ok(true),
        Some(v) => Err(format!("{name} must be 0 or 1, got {v:?}")),
    }
}

/// Reads a gap in milliseconds: unset gives None; spaces are trimmed; anything but a whole number of milliseconds
/// (0 or more, held in u64) is refused, so the value printed in MAPIO_CONFIG is the value used.
fn env_ms(name: &str, value: Option<&str>) -> Result<Option<u64>, String> {
    let Some(v) = value else { return Ok(None) };
    match v.trim().parse::<u64>() {
        Ok(n) => Ok(Some(n)),
        Err(_) => Err(format!("{name} must be a whole number of milliseconds, got {v:?}")),
    }
}

/// The pass gap the harness asks for: MAPIO_BENCH_PASS_GAP_MS when set; otherwise 0 with a warm-up (CDM 8.0.4
/// runs warm-up and passes back to back), and with no warm-up None, i.e. the test gap, as in the app.
fn harness_pass_gap(warmup: bool, explicit: Option<u64>) -> Option<u64> {
    explicit.or(if warmup { Some(0) } else { None })
}

/// The line compare.ps1 checks. Keep the format; new fields go only after pass_gap_ms.
fn config_line(drive: &str, write_through: bool, warmup: bool, gap_ms: u64, pass_gap_ms: Option<u64>) -> String {
    format!("MAPIO_CONFIG drive={drive} write_through={} warmup={} gap_ms={gap_ms} pass_gap_ms={}", write_through as u8, warmup as u8, pass_gap_ms.unwrap_or(gap_ms))
}

/// The harness reports measurements only; a reference must be supplied separately for comparisons.
const REFERENCE_NOTICE: &str = "No reference supplied; results are not compared.";

/// Render measured rows without choosing a reference from the target name or drive letter.
fn harness_report(results: &[TestResult]) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    writeln!(out, "{REFERENCE_NOTICE}").unwrap();
    writeln!(out, "{:<34} {:>11} {:>11} {:>10} {:>9} {:>14}", "test", "best MB/s", "median MB/s", "MapIO IOPS", "MapIO us", "OIOs req/got").unwrap();
    for r in results {
        let passes: Vec<_> = r.pass_mbps.iter().map(|v| (v / 1e6).round()).collect();
        writeln!(out, "{:<34} {:>11.1} {:>11} {:>10.0} {:>9.1} {:>14}   passes {:?} warm-up {:?} slowest% {:?} flags {:?}", r.name, r.mbps / 1e6, median_text(r), r.iops, r.lat_avg_us, oio_text(r), passes, r.warmup_mbps.map(|w| (w / 1e6).round()), r.pass_slowest_pct.iter().map(|p| p.map(f64::round)).collect::<Vec<_>>(), r.flags).unwrap();
    }
    out
}
