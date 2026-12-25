#[test]
fn the_engine_is_recorded_and_a_ring_failure_or_short_transfer_is_not_hidden() {
    // Every engine has a name; a missing ring is "pread_fallback", never "io_uring".
    assert_eq!(engine_label(true, false, Some(true)), "sync");
    assert_eq!(engine_label(true, true, None), "sync", "blocking calls win over the loop mode");
    assert_eq!(engine_label(false, true, None), "lookaside");
    assert_eq!(engine_label(false, true, Some(false)), "lookaside+pread_fallback");
    assert_eq!(engine_label(false, false, None), "iocp");
    assert_eq!(engine_label(false, false, Some(true)), "io_uring");
    assert_eq!(engine_label(false, false, Some(false)), "pread_fallback", "simulated ring failure");
    assert_eq!(FLAG_ENGINE_FALLBACK, "engine_fallback", "same name as benchValidity.ts");
    // A short or failed transfer is an error, not a full request.
    assert_eq!(transfer_outcome(4096, 4096), Ok(4096));
    assert_eq!(transfer_outcome(2048, 4096), Err(5), "short transfer");
    assert_eq!(transfer_outcome(0, 4096), Err(5), "short read at end of file");
    assert_eq!(transfer_outcome(-11, 4096), Err(11), "errno passes through");
    // Saved only when known; old records without it still load.
    let none = serde_json::to_value(TestResult::default()).unwrap();
    assert!(none.get("engine").is_none());
    let some = serde_json::to_value(TestResult { engine: Some("io_uring".into()), ..Default::default() }).unwrap();
    assert_eq!(some["engine"], "io_uring");
}

#[test]
fn sprandom_seeds_reproduce_offsets_and_payload_stream() {
    let run_seed = 42;
    let offset_seed = mix_seed(run_seed, u64::MAX, 0);
    let payload_seed = mix_seed(run_seed, u64::MAX, 1);
    assert_ne!(offset_seed, payload_seed);
    let mut a = SprandomState::new(64 << 20, 4096, 0.15, 100, 0, offset_seed).unwrap();
    let mut b = SprandomState::new(64 << 20, 4096, 0.15, 100, 0, mix_seed(run_seed, u64::MAX, 0)).unwrap();
    let mut x = Xor(payload_seed);
    let mut y = Xor(mix_seed(run_seed, u64::MAX, 1));
    for _ in 0..1000 { assert_eq!(a.next_offset(), b.next_offset()); assert_eq!(x.next(), y.next()); }
}

#[test]
fn default_random_writes_and_the_fill_have_no_identical_4k_units() {
    assert!(tags_writes("random") && tags_writes("unique"));
    assert!(!tags_writes("zero") && !tags_writes("repeat") && !tags_writes("cdm_z"), "deliberate repeats stay untagged");
    // 1000 consecutive 16 KiB write buffers from one reused slot buffer, tagged before each send as `prep` does
    // (a mixed test's read lands in the same buffer, so the payload is whatever was read: the tag still differs).
    let mut x = Xor(7);
    let mut buf = vec![0u8; 16384];
    for b in buf.chunks_mut(8) {
        let v = x.next().to_le_bytes();
        b.copy_from_slice(&v[..b.len()]);
    }
    let mut seen = std::collections::HashSet::new();
    let mut n = 0usize;
    for w in 0..1000u64 {
        tag_block(&mut buf, 3, w, (w % 64) * 16384);
        for unit in buf.chunks(4096) {
            seen.insert(unit.to_vec());
            n += 1;
        }
    }
    assert_eq!((n, seen.len()), (4000, 4000), "no identical 4 KiB unit among 1000 consecutive write buffers");
    // The prepared file (random fill, default pattern): every 4 KiB unit different, though the 4 MiB chunk repeats.
    let Some(dir) = crate::bench::scratch_dir("mapio-f7-test") else { return };
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    let file = dir.join("mapio-bench-f7.tmp");
    let o = Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, unbuffered: true, write_through: false, pattern: "random".into(), ident: None, physical: None, raw_edge: 0, volumes_checked: false, error_log: None, existing: false, affinity: Affinity::None, affinity_start: 0, affinity_list: Vec::new(), topology: None, per_entry_stamp: false, sync_q1: false, tuning: Tuning::default(), buffers: BufPlan::default() };
    let stop = AtomicBool::new(false);
    let traffic = std::sync::Mutex::new(Traffic::default());
    prepare(&file, 8 << 20, &o, 42, &stop, &traffic, &|_| {}).unwrap();
    let data = std::fs::read(&file).unwrap();
    let units: std::collections::HashSet<&[u8]> = data.chunks(4096).collect();
    assert_eq!(units.len(), data.len() / 4096, "the default fill has no two 4 KiB units alike");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_steady_row_reports_its_window_not_the_whole_run() {
    let m = 1e6;
    // Decay then flat: the whole-run mean (380) includes the fast transient; the last five rounds are 200.
    let rounds: Vec<f64> = [900.0, 700.0, 500.0, 300.0, 200.0, 200.0, 200.0, 200.0, 200.0].iter().map(|v| v * m).collect();
    let mut r = TestResult { mbps: 380.0 * m, iops: 38_000.0, steady: Some(true), ..Default::default() };
    apply_steady_window(&mut r, &rounds, 1, &rounds, "mbps");
    assert_eq!(r.mbps, 200.0 * m, "headline is the window mean");
    assert_eq!(r.steady_whole_mbps, Some(380.0 * m), "the old whole-run speed stays visible");
    assert!((r.iops - 38_000.0 * 200.0 / 380.0).abs() < 1e-6, "iops scaled by the same ratio");
    assert_eq!((r.steady_range_pct, r.steady_slope_pct, r.pts_steady), (Some(0.0), Some(0.0), Some(true)));
    assert_eq!(r.steady_rounds.as_ref().map(|v| v.len()), Some(9), "every round is saved");
    // A drifting window: 4% wobble passes PTS (20% / 10%) but not the app's own 2% / 1% gate.
    let wob: Vec<f64> = [200.0, 208.0, 196.0, 204.0, 200.0].iter().map(|v| v * m).collect();
    let mut w = TestResult { mbps: 210.0 * m, ..Default::default() };
    apply_steady_window(&mut w, &wob, 1, &wob, "mbps");
    assert_eq!(w.pts_steady, Some(true));
    assert!(!settled(&wob), "settled() keeps its stricter 2% / 1% rule");
    assert!((w.mbps - 201.6 * m).abs() < 1.0);
    // A ramp is not steady.
    let ramp: Vec<f64> = [100.0, 200.0, 300.0, 400.0, 500.0].iter().map(|v| v * m).collect();
    let mut p = TestResult { mbps: 300.0 * m, ..Default::default() };
    apply_steady_window(&mut p, &ramp, 1, &ramp, "mbps");
    assert_eq!(p.pts_steady, Some(false));
    // Fewer than five rounds: no window, headline untouched, rounds still saved.
    let mut s = TestResult { mbps: 150.0 * m, ..Default::default() };
    apply_steady_window(&mut s, &[100.0 * m, 100.0 * m, 100.0 * m], 1, &[100.0 * m, 100.0 * m, 100.0 * m], "mbps");
    assert_eq!((s.mbps, s.pts_steady, s.steady_whole_mbps), (150.0 * m, None, None));
    assert_eq!(s.steady_rounds.as_ref().map(|v| v.len()), Some(3));
}

#[test]
fn completions_after_stop_are_not_counted_in_the_window() {
    // (stamp ns after base, bytes): the stop instant is 1_000 ns.
    let stop = 1_000u64;
    let stream = [(100u64, 4096u64), (900, 4096), (1_000, 4096), (1_001, 4096), (2_500, 8192)];
    let counted: u64 = stream.iter().filter(|&&(t, _)| counts_in_window(true, t, stop)).map(|&(_, b)| b).sum();
    let all: u64 = stream.iter().map(|&(_, b)| b).sum();
    assert_eq!(counted, 3 * 4096, "stamps at or before the stop count; later ones do not");
    assert!(all > counted, "the drained completions stay in the traffic totals only");
    // MB/s over the window uses the in-window bytes, not the drained ones.
    let el = 1e-6;
    assert_eq!(counted as f64 / el, (3 * 4096) as f64 / el);
    assert!(counted as f64 / el < all as f64 / el);
    // Not measuring yet (ramp): nothing counts. Stop not yet set (MAX): everything counts.
    assert!(!counts_in_window(false, 100, stop));
    assert!(counts_in_window(true, u64::MAX - 1, u64::MAX));
}

#[test]
fn split_window_ends_at_last_completion_not_poll() {
    let base = Instant::now();
    let poll = base + Duration::from_millis(150);
    let ns130 = Duration::from_millis(130).as_nanos() as u64;
    assert_eq!(window_end(base, poll, true, 0, ns130), base + Duration::from_millis(130));
    assert_eq!(window_end(base, poll, false, 0, ns130), poll, "time-based runs keep the poll instant");
    assert_eq!(window_end(base, poll, true, 0, 0), poll, "no completion stamp: keep the poll instant");
    assert_eq!(window_end(base, poll, true, ns130 + 1, ns130), poll, "stamp before measuring started: keep the poll");
}

use super::*;

/// Real-disk smoke test: `cargo test bench_smoke -- --ignored --nocapture` (RAM disk only: set MAPIO_BENCH_DRIVE=M:).
#[test]
#[ignore = "a benchmark run on the drive in MAPIO_BENCH_DRIVE (real I/O, minutes); run by hand only"]
fn bench_smoke() {
    let t = |name: &str, bs: u64, qd: u32, seq: bool, r: u32| TestSpec { name: name.into(), bs, qd, threads: 1, seq, read_pct: r, ..Default::default() };
    let mut tail = t("tail 4K Q1 read", 4096, 1, false, 100);
    tail.min_ops = Some(50_000);
    tail.cap = Some(30);
    let drive = bench_env("MAPIO_BENCH_DRIVE").expect("set MAPIO_BENCH_DRIVE to a RAM disk letter, e.g. M:");
    let cfg = BenchConfig {
        drive: drive.clone(),
        size_mb: 1024,
        secs: 3,
        tests: vec![t("RND 4K Q32 read", 4096, 32, false, 100), t("RND 4K Q32 write", 4096, 32, false, 0), t("SEQ 128K Q8 read", 131072, 8, true, 100), t("SEQ 128K Q8 write", 131072, 8, true, 0), tail],
        label: "smoke".into(),
        repeat: 1,
        gap_ms: 300,
        unbuffered: true,
        write_through: true,
        pattern: "random".into(),
        ..Default::default()
    };
    let out = Arc::new(parking_lot::Mutex::new(Vec::<TestResult>::new()));
    let o = out.clone();
    run(cfg, Arc::new(AtomicBool::new(false)), move |ev| match ev {
        BenchEvent::Result { result, .. } => o.lock().push(result),
        BenchEvent::Failed { error, .. } => panic!("{error}"),
        _ => {}
    });
    for r in out.lock().iter() {
        println!(
            "{:<20} {:>8.1} MB/s {:>9.0} IOPS  avg {:>8.1}us p50 {:>8.1} p99 {:>8.1} p99.9 {:>8.1} p99.99 {:>8.1} p99.999 {:>8.1} max {:>9.1}  n={} slow={:?}%",
            r.name, r.mbps / 1e6, r.iops, r.lat_avg_us, r.p50_us, r.p99_us, r.p999_us, r.p9999_us, r.p99999_us, r.max_us, r.ops_r + r.ops_w, r.slowest_pct
        );
    }
    assert!(out.lock().len() >= 5);
    #[cfg(windows)]
    assert!(sys::leftovers(&drive).is_empty(), "test folder must be deleted");
}

/// Same tests as the Express preset, one after the other, to compare with other tools. M: only.
#[test]
#[ignore = "a benchmark run on the drive in MAPIO_BENCH_DRIVE with 3 s rows (real I/O); run by hand only"]
fn bench_express_like() {
    let t = |name: &str, bs: u64, qd: u32, seq: bool, r: u32| TestSpec { name: name.into(), bs, qd, threads: 1, seq, read_pct: r, secs: Some(3), ..Default::default() };
    let drive = bench_env("MAPIO_BENCH_DRIVE").expect("set MAPIO_BENCH_DRIVE");
    let m = 1 << 20;
    let cfg = BenchConfig {
        drive,
        size_mb: 1024,
        secs: 3,
        tests: vec![t("SEQ 1M Q1 read", m, 1, true, 100), t("SEQ 1M Q2 read", m, 2, true, 100), t("SEQ 1M Q4 read", m, 4, true, 100), t("SEQ 1M Q8 read", m, 8, true, 100), t("SEQ 1M Q16 read", m, 16, true, 100), t("SEQ 1M Q64 read", m, 64, true, 100), t("SEQ 1M Q8 write", m, 8, true, 0), t("SEQ 128K Q64 read", 131072, 64, true, 100), t("RND 4K Q256 read", 4096, 256, false, 100)],
        label: "x".into(),
        repeat: 1,
        gap_ms: 300,
        unbuffered: true,
        write_through: true,
        pattern: "random".into(),
        ..Default::default()
    };
    let out = Arc::new(parking_lot::Mutex::new(Vec::<TestResult>::new()));
    let o = out.clone();
    run(cfg, Arc::new(AtomicBool::new(false)), move |ev| match ev {
        BenchEvent::Result { result, .. } => o.lock().push(result),
        BenchEvent::Failed { error, .. } => panic!("{error}"),
        _ => {}
    });
    for r in out.lock().iter() {
        println!("{:<22} {:>8.2} GB/s {:>9.0} IOPS  p50 {:>8.1}us", r.name, r.mbps / 1e9, r.iops, r.p50_us);
    }
}

/// Smoke test for Tom's-suite engine features (idle delay, per-write flush, AI checkpoint slowest-worker). M: only.
#[test]
#[ignore = "a multi-row benchmark with idle and sync steps on the drive in MAPIO_BENCH_DRIVE (real I/O, slow); run by hand only"]
fn bench_toms_features() {
    let drive = bench_env("MAPIO_BENCH_DRIVE").expect("set MAPIO_BENCH_DRIVE to a RAM disk letter, e.g. M:");
    let base = |name: &str, bs: u64, qd: u32, th: u32, seq: bool, r: u32| TestSpec { name: name.into(), bs, qd, threads: th, seq, read_pct: r, secs: Some(2), cap: Some(30), ..Default::default() };
    let mut idle_burst = base("Idle 1s burst", 4096, 64, 1, false, 0);
    idle_burst.delay_s = Some(1);
    let mut db_log = base("DB 4K sync log", 4096, 1, 1, false, 0);
    db_log.flush = true;
    let mut ckpt = base("AI ckpt save 512M 8T", 1 << 20, 4, 8, true, 0);
    ckpt.min_bytes = Some(512 << 20);
    ckpt.split_bytes = true;
    let cfg = BenchConfig { drive: drive.clone(), size_mb: 512, secs: 2, tests: vec![idle_burst, db_log, ckpt], label: "toms-smoke".into(), repeat: 1, gap_ms: 100, unbuffered: true, write_through: true, pattern: "random".into(), ..Default::default() };
    let out = Arc::new(parking_lot::Mutex::new(Vec::<TestResult>::new()));
    let idle_seen = Arc::new(AtomicBool::new(false));
    let o = out.clone();
    let is = idle_seen.clone();
    run(cfg, Arc::new(AtomicBool::new(false)), move |ev| match ev {
        BenchEvent::Idle { .. } => is.store(true, Ordering::Relaxed),
        BenchEvent::Result { result, .. } => o.lock().push(result),
        BenchEvent::Failed { error, .. } => panic!("{error}"),
        _ => {}
    });
    let res = out.lock();
    assert!(idle_seen.load(Ordering::Relaxed), "expected Idle event");
    assert_eq!(res.len(), 3);
    assert_eq!(res[0].delay_s, Some(1));
    assert!(res[1].flush);
    assert!(res[2].slowest_worker_s.is_some(), "expected slowest_worker_s on checkpoint test");
    for r in res.iter() {
        println!("{:<22} {:>8.1} MB/s {:>8.0} IOPS  p50 {:>7.1}us  slowest_w={:?}", r.name, r.mbps / 1e6, r.iops, r.p50_us, r.slowest_worker_s);
    }
    #[cfg(windows)]
    assert!(sys::leftovers(&drive).is_empty(), "test folder must be deleted");
}

/// Burst protocol fixture: a small test file under `test_root()`, prepared with the same fill the runs use.
#[cfg(test)]
fn burst_fixture(tag: &str) -> (std::path::PathBuf, std::path::PathBuf, u64, Opts, Arc<AtomicBool>, Arc<std::sync::Mutex<Traffic>>) {
    let dir = super::test_root().join(format!("mapio-burst-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("test folder");
    let file = dir.join("burst.bin");
    let stop = Arc::new(AtomicBool::new(false));
    let traffic = Arc::new(std::sync::Mutex::new(Traffic::default()));
    let size = 8u64 << 20;
    let base = Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, unbuffered: false, write_through: false, pattern: "random".into(), ident: None, physical: None, raw_edge: 0, volumes_checked: false, error_log: None, existing: false, affinity: Affinity::None, affinity_start: 0, affinity_list: vec![], topology: None, per_entry_stamp: false, sync_q1: false, tuning: Tuning::default(), buffers: BufPlan::default() };
    let id = super::worker::prepare(&file, size, &base, 7, &stop, &traffic, &|_| {}).expect("test file prepared");
    (dir, file, size, Opts { flush_timeout_s: None, ident: Some(id), ..base }, stop, traffic)
}

#[test]
fn burst_ramp_io_is_in_the_traffic_total_but_not_in_the_measured_window() {
    // The ramp runs real I/O before the measured window starts. That I/O reaches the run's traffic total, but the row's
    // ops and bytes (what min_ops and the window count) hold the measured window only.
    let (dir, file, size, o, stop, traffic) = burst_fixture("ramp");
    let spec = TestSpec { name: "ramp read".into(), bs: 4096, qd: 1, threads: 1, seq: false, read_pct: 100, secs: Some(1), ramp: Some(1), min_ops: Some(1), ..Default::default() };
    let r = super::runner::run_test(&file, size, 1, &spec, &o, 1, &stop, &traffic, None, |_, _, _| {}).expect("the row runs");
    let total = {
        let t = traffic.lock().unwrap_or_else(|e| e.into_inner());
        t.read + t.written
    };
    let measured = r.bytes_r + r.bytes_w;
    assert!(measured > 0, "the measured window moved data");
    assert!(total > measured, "the 1 s ramp's I/O is in the traffic total ({total} bytes) but not in the measured bytes ({measured})");
    let _ = std::fs::remove_file(&file);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_burst_row_records_its_settle_driven_ramp_and_a_plain_row_records_nothing() {
    // File I/O on the test drive (read only, an 8 MiB file): about 8 s in all.
    let (dir, file, size, o, stop, traffic) = burst_fixture("settle");
    let planned = super::result::BurstPlanned { ramp_min_secs: 2, ramp_cap_secs: 4, window_secs: 1, min_ops: 1, passes: 1, ..Default::default() };
    let read = |name: &str, ramp: u64, cap: Option<u64>, plan: Option<super::result::BurstPlanned>| TestSpec {
        name: name.into(), bs: 4096, qd: 1, threads: 1, seq: false, read_pct: 100, secs: Some(1), ramp: Some(ramp), ramp_cap_secs: cap, min_ops: Some(1), burst_plan: plan, ..Default::default()
    };
    // Settle-driven: the ramp runs 2 s at least and ends settled or at its 4 s cap, and the record says which.
    let r = super::runner::run_test(&file, size, 1, &read("settle", 2, Some(4), Some(planned.clone())), &o, 1, &stop, &traffic, None, |_, _, _| {}).expect("the row runs");
    let b = r.burst_run.clone().expect("a row with a plan records it");
    assert_eq!(b.planned, planned);
    assert!(r.test_spec.as_ref().is_some_and(|t| t.burst_plan.is_none() && t.ramp_cap_secs == Some(4)), "the settings echo carries the cap, not the run's calibration");
    assert!(b.actual.ramp_end == "settled" || b.actual.ramp_end == "cap", "{}", b.actual.ramp_end);
    assert!((2.0..4.5).contains(&b.actual.ramp_secs), "ramp ran {} s", b.actual.ramp_secs);
    assert!(b.actual.ramp_ops > 0 && b.actual.ramp_bytes == b.actual.ramp_ops * 4096, "{:?}", b.actual);
    assert!(b.actual.ramp_series_bytes_per_s.len() >= 20, "the series the rule read has at least two windows");
    assert_eq!(b.actual.ops, r.ops_r + r.ops_w, "the window counts its own requests, not the ramp's");
    assert_eq!(b.actual.window_end, "floors_met");
    assert_eq!(PassDetail::of(&r, false).burst_actual, Some(b.actual.clone()));
    // A fixed ramp (no settle cap) ends at its length and says so.
    let f = super::runner::run_test(&file, size, 1, &read("fixed", 1, None, Some(planned)), &o, 1, &stop, &traffic, None, |_, _, _| {}).expect("the row runs");
    let fb = f.burst_run.expect("recorded");
    assert_eq!(fb.actual.ramp_end, "fixed");
    assert!((1.0..1.5).contains(&fb.actual.ramp_secs), "ramp ran {} s", fb.actual.ramp_secs);
    // A row with no plan records no burst part.
    let plain = super::runner::run_test(&file, size, 1, &read("plain", 1, None, None), &o, 1, &stop, &traffic, None, |_, _, _| {}).expect("the row runs");
    assert!(plain.burst_run.is_none());
    let _ = std::fs::remove_file(&file);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn burst_plan_makes_time_based_rows_with_no_calibration_io_and_keeps_a_floor_the_user_named() {
    let read = |name: &str| TestSpec { name: name.into(), bs: 4096, qd: 1, threads: 1, seq: false, read_pct: 100, ramp: Some(2), secs: Some(5), ..Default::default() };
    let cfg = BenchConfig { burst_protocol: true, size_mb: 8, secs: 5, repeat: 2, gap_ms: 1000, ..Default::default() };
    // A row that names too short a window is refused by the row check, before any I/O.
    let short = TestSpec { secs: Some(3), ..read("short") };
    assert!(super::runner::row_refusal(&short, &cfg, false).expect("refused").contains("window 3 s"));
    // The plan touches no file at all (there is no calibration burst), and a row with no floor needs none.
    let mut rows = vec![read("rnd read a"), TestSpec { min_ops: Some(2_000_000), ..read("rnd read b") }, TestSpec { read_pct: 0, ..read("rnd write") }];
    let (passes, gap, _) = super::runner::burst_plan_rows(&mut rows, &cfg, 8 << 20, None, false).expect("the rows plan");
    assert_eq!((passes, gap), (2, 1000), "the run's repeat and gap stand: nothing cuts passes");
    for t in &rows {
        assert_eq!(t.ramp, Some(2));
        assert_eq!(t.secs, Some(5), "{}: the window the row named", t.name);
        let bp = t.burst_plan.as_ref().expect("every planned row carries its plan");
        assert_eq!((bp.ramp_min_secs, bp.ramp_cap_secs, bp.window_secs), (2, 10, 5));
        assert_eq!((bp.write_bytes_per_pass, bp.write_budget_bytes, bp.calibration_ops_per_sec, bp.passes, bp.gap_ms), (0, 0, 0.0, 2, 1000));
        assert!(!t.split_bytes && t.cap.is_none() && t.max_bytes.is_none(), "{}: no early end, no byte cap up front", t.name);
        assert_eq!(t.burst_settings, Some(cfg.burst_settings.clone()), "the run reads the settings from the row");
    }
    assert_eq!((rows[0].min_ops, rows[1].min_ops), (None, Some(2_000_000)), "a floor is the user's: not added, not removed");
    assert_eq!((rows[0].burst_plan.as_ref().unwrap().write_secs_per_pass, rows[2].burst_plan.as_ref().unwrap().write_secs_per_pass), (0, 15));
}

#[test]
fn a_burst_row_that_hits_its_time_cap_below_the_io_floor_says_so() {
    // A row that ended on its cap with min_ops unmet carried no flag, so a short window read as a full one.
    let (dir, file, size, o, stop, traffic) = burst_fixture("floor");
    let spec = TestSpec { name: "floor".into(), bs: 4096, qd: 1, threads: 1, seq: false, read_pct: 100, ramp: Some(0), secs: Some(1), min_ops: Some(u64::MAX / 2), cap: Some(1), ..Default::default() };
    let r = super::runner::run_test(&file, size, 1, &spec, &o, 1, &stop, &traffic, None, |_, _, _| {}).expect("the row runs");
    assert!(r.flags.iter().any(|f| f == "floor_not_reached"), "{:?}", r.flags);
    // A row that reaches its floors carries no such flag.
    let ok = TestSpec { min_ops: Some(10), cap: None, ..spec.clone() };
    let r = super::runner::run_test(&file, size, 1, &ok, &o, 1, &stop, &traffic, None, |_, _, _| {}).expect("the row runs");
    assert!(!r.flags.iter().any(|f| f == "floor_not_reached"), "{:?}", r.flags);
    let _ = std::fs::remove_file(&file);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_write_row_stops_at_its_byte_cap_and_says_so() {
    // The write plan came from a read rate, so a row could write 2.6x its plan with nothing to stop it.
    let (dir, file, size, o, stop, traffic) = burst_fixture("bytecap");
    let spec = TestSpec { name: "capped".into(), bs: 4096, qd: 4, threads: 1, seq: true, read_pct: 0, ramp: Some(0), secs: Some(30), max_bytes: Some(1 << 20), ..Default::default() };
    let t0 = std::time::Instant::now();
    let r = super::runner::run_test(&file, size, 30, &spec, &o, 1, &stop, &traffic, None, |_, _, _| {}).expect("the row runs");
    assert!(t0.elapsed().as_secs() < 20, "the cap ended the 30 s window early");
    assert!(r.bytes_w >= 1 << 20, "wrote at least the cap before it was noticed: {}", r.bytes_w);
    // The cap is checked on the runner's poll, so the overshoot is (write rate x poll interval): tens of MB on a fast SSD.
    // 1 GiB still proves the early stop: 30 s of uncapped sequential writes would be far larger.
    assert!(r.bytes_w < 1 << 30, "and not far past it: {}", r.bytes_w);
    assert!(r.flags.iter().any(|f| f == "write_byte_cap_reached"), "{:?}", r.flags);
    assert!(r.flags.iter().any(|f| f == "floor_not_reached"), "the window was cut short of its 30 s: {:?}", r.flags);
    let _ = std::fs::remove_file(&file);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_burst_row_below_its_floor_is_kept_and_marks_the_run_partial_and_other_runs_do_not() {
    let missed = TestResult { name: "m".into(), flags: vec!["floor_not_reached".into()], ..Default::default() };
    let fine = TestResult { name: "f".into(), ..Default::default() };
    let rows = [fine.clone(), missed.clone(), fine.clone()];
    assert_eq!(super::runner::burst_partial_rows(true, &rows), vec!["m".to_string()], "the row is named; no run failure");
    assert!(super::runner::burst_partial_rows(true, std::slice::from_ref(&fine)).is_empty());
    let cliff = TestResult { name: "c".into(), flags: vec!["cache_cliff_reached".into()], ..Default::default() };
    let slow = TestResult { name: "n".into(), flags: vec!["not_recovered".into()], ..Default::default() };
    assert_eq!(super::runner::burst_partial_rows(true, &[fine.clone(), cliff, slow]), vec!["c".to_string(), "n".to_string()], "a cliff and a cache that did not come back are not clean windows");
    assert!(super::runner::burst_partial_rows(false, &rows).is_empty(), "outside the burst protocol the flag is a note");
    // The marker is saved with the run and runs saved before it still load.
    let run = BenchRun { partial_rows: vec!["m".into()], ..Default::default() };
    let v = serde_json::to_value(&run).unwrap();
    assert_eq!(v["partial_rows"], serde_json::json!(["m"]));
    assert!(serde_json::to_value(BenchRun::default()).unwrap().get("partial_rows").is_none());
    let back: BenchRun = serde_json::from_value(v).unwrap();
    assert_eq!(back.partial_rows, vec!["m".to_string()]);
}

#[test]
fn no_burst_row_is_refused_for_bytes_time_file_size_or_serial() {
    let write = |name: &str, secs: u64| TestSpec { name: name.into(), bs: 4096, qd: 1, threads: 1, seq: false, read_pct: 0, ramp: Some(2), secs: Some(secs), ..Default::default() };
    // A 100,000 s write window, 5 passes, on a 200 GiB file: planned as named, nothing refused or cut.
    let cfg = BenchConfig { burst_protocol: true, size_mb: 200 * 1024, secs: 5, repeat: 5, gap_ms: 1000, ..Default::default() };
    let mut rows = vec![write("w long", 100_000), TestSpec { bs: 1 << 20, ..write("w big block", 5) }];
    let (passes, gap, _) = super::runner::burst_plan_rows(&mut rows, &cfg, 200u64 << 30, None, false).expect("nothing here limits the drive");
    assert_eq!((passes, gap), (5, 1000));
    assert_eq!(rows[0].secs, Some(100_000));
    assert!(rows.iter().all(|t| t.max_bytes.is_none()), "no byte cap is set before the row runs");
    // The raw path too: a raw target is planned with no fill, size or serial refusal (the typed-serial gate at run start is the
    // only one). Verification has no size ceiling (its map is RAM or a file), so verify stays off here.
    let mut again = vec![write("w raw", 5)];
    super::runner::burst_plan_rows(&mut again, &cfg, 200u64 << 30, None, true).expect("the raw plan has no fill or size refusal");
    // With verification on, a raw target past 128 GiB is planned too: the verify map is sized at run start, never refused here.
    let raw = BenchConfig { verify: super::verify::VerifyMode::OnRead, size_mb: 200 * 1024, ..cfg.clone() };
    let mut again = vec![write("w raw verify", 5)];
    super::runner::burst_plan_rows(&mut again, &raw, 200u64 << 30, None, true).expect("raw verify plan over 128 GiB");
}

#[test]
fn a_burst_write_row_records_its_settled_rate_and_its_runaway_backstop() {
    // A small write row with the optional backstop set to 1.5: the ramp's settled rate and the backstop derived from it are recorded; the row ends at
    // its window with its floors met (or is ended by the backstop when the drive speeds up), no cliff. A busy host's stalled bins are skipped by the cliff watch (host_stall_cpu_pct), not read as a cliff.
    let (dir, file, size, o, stop, traffic) = burst_fixture("backstop");
    let planned = super::result::BurstPlanned { ramp_min_secs: 2, ramp_cap_secs: 4, window_secs: 2, passes: 1, ..Default::default() };
    // cliff_share 0.01: the live cliff watch fires only when the rate falls under 1% of its reference, which a 2 s row on a
    // real drive never does. This test checks the runaway backstop, so the cliff watch must not end the row first.
    let quiet_cliff = super::burst_protocol::BurstSettings { backstop_factor: 1.5, cliff_share: 0.01, ..Default::default() };
    let spec = TestSpec { name: "w".into(), bs: 4096, qd: 4, threads: 1, seq: true, read_pct: 0, ramp: Some(2), ramp_cap_secs: Some(4), secs: Some(2), burst_plan: Some(planned), burst_settings: Some(quiet_cliff), ..Default::default() };
    let r = super::runner::run_test(&file, size, 2, &spec, &o, 1, &stop, &traffic, None, |_, _, _| {}).expect("the row runs");
    let b = r.burst_run.clone().expect("recorded");
    let settled = b.actual.settled_bytes_per_sec.expect("the ramp had two windows of bins");
    assert!(settled > 0.0);
    assert_eq!(b.actual.backstop_bytes, Some((1.5 * settled * 2.0).ceil() as u64), "1.5 x the ramp's rate x the row's own window");
    // A real drive whose rate rises after the ramp (an SLC cache coming back) can reach 1.5 x the settled rate inside the
    // 2 s window; the backstop then ends the row early and says so. Either end is right; any other is not.
    let capped = r.flags.iter().any(|f| f == "write_byte_cap_reached");
    assert!(b.actual.window_end == "floors_met" || (capped && b.actual.window_end == "floor_not_reached"), "{} {:?}", b.actual.window_end, r.flags);
    assert!(b.actual.cache_cliff.is_none() && !b.actual.not_recovered);
    assert!(!r.flags.iter().any(|f| f == "cache_cliff_reached" || f == "not_recovered"), "{:?}", r.flags);
    let _ = std::fs::remove_file(&file);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_write_row_that_did_not_recover_runs_its_minimum_window_only_and_says_so() {
    // The row's earlier settled rate of its shape is absurdly high, so its ramp settles under the not-recovered share of it.
    let (dir, file, size, o, stop, traffic) = burst_fixture("notrec");
    let planned = super::result::BurstPlanned { ramp_min_secs: 2, ramp_cap_secs: 4, window_secs: 30, passes: 1, ..Default::default() };
    let set = super::burst_protocol::BurstSettings { min_window_secs: 2, ..Default::default() };
    let spec = TestSpec { name: "w".into(), bs: 4096, qd: 4, threads: 1, seq: true, read_pct: 0, ramp: Some(2), ramp_cap_secs: Some(4), secs: Some(30), burst_plan: Some(planned), burst_settings: Some(set), recovery_ref_bps: Some(1.0e15), ..Default::default() };
    let t0 = std::time::Instant::now();
    let r = super::runner::run_test(&file, size, 30, &spec, &o, 1, &stop, &traffic, None, |_, _, _| {}).expect("the row runs");
    assert!(t0.elapsed().as_secs() < 15, "the 30 s window was cut to the 2 s minimum: {:?}", t0.elapsed());
    assert!(r.flags.iter().any(|f| f == "not_recovered"), "{:?}", r.flags);
    assert!(r.burst_run.as_ref().unwrap().actual.not_recovered);
    let _ = std::fs::remove_file(&file);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_drive_map_cell_has_no_buffer_cap_and_the_queue_depth_maximum_is_still_refused() {
    // No buffer cap: 8 MiB at Q512 (4 GiB of buffers) is a planned cell and passes row_refusal; a real
    // allocation failure is reported when the buffers are made. The NVMe per-queue maximum (65536) is the real limit.
    let cfg = BenchConfig { burst_protocol: true, method: Some(super::method::DRIVE_MAP_ID.into()), size_mb: 64, secs: 5, ..Default::default() };
    let cell = super::drive_map::Cell { qd: 512, read_pct: 100, bs: 8 << 20 };
    let t = super::drive_map::cell_test(&cell);
    assert!(super::runner::row_refusal(&t, &cfg, false).is_none_or(|m| !m.contains("2 GiB")), "8 MiB at Q512 is not refused for its buffers");
    let over_queue = super::drive_map::cell_test(&super::drive_map::Cell { qd: 65_537, read_pct: 100, bs: 4096 });
    let e = super::runner::row_refusal(&over_queue, &cfg, false).expect("above the NVMe per-queue maximum");
    assert!(e.contains("65536"), "{e}");
}

// ---- Burst protocol: what is refused before the first row, and what is not ----

fn burst_read_row(name: &str) -> TestSpec {
    TestSpec { name: name.into(), bs: 4096, qd: 1, threads: 1, seq: false, read_pct: 100, ramp: Some(2), secs: Some(5), ..Default::default() }
}

#[test]
fn the_drive_capacity_helper_stays_for_the_state_record_and_nothing_budgets_from_it() {
    // `burst_capacity` and the disk-size helpers behind it are kept for the run state record; no plan or refusal reads them.
    assert_eq!(super::runner::burst_capacity(512 << 30, None, 0), Some(512 << 30));
    assert_eq!(super::runner::burst_capacity(0, None, 0), None, "no snapshot: unknown");
    let disk = 2_000_398_934_016u64;
    assert_eq!(super::runner::burst_capacity(0, None, disk), Some(disk), "a file target's whole physical disk");
    assert_eq!(super::runner::burst_capacity(512 << 30, None, disk), Some(512 << 30), "a raw size wins");
    let snap_with = |tnvmcap: u128| {
        // Identify Controller (CNS 01h) TNVMCAP: 16 bytes little endian at offset 280.
        let mut d = vec![0u8; 4096];
        d[280..296].copy_from_slice(&tnvmcap.to_le_bytes());
        super::probe_record::ProbeSnapshot { identify: crate::probe::identify::parse_identify_controller(&d), ..Default::default() }
    };
    assert_eq!(super::runner::burst_capacity(0, Some(&snap_with(4_000_787_030_016)), disk), Some(4_000_787_030_016), "the Identify total wins over the file's disk");
    let empty = snap_with(0);
    assert_eq!(super::runner::burst_capacity(0, Some(&empty), disk), Some(disk));
    assert_eq!(super::runner::burst_capacity(0, Some(&empty), 0), None);
}

#[test]
fn the_pre_run_refusals_that_remain_are_about_the_rows_own_numbers_and_buffers() {
    let cfg = BenchConfig { burst_protocol: true, size_mb: 8, secs: 5, repeat: 1, gap_ms: 1000, ..Default::default() };
    let size = 8u64 << 20;
    let check = |rows: &[TestSpec], size: u64| super::runner::burst_pre_run_refusal(rows, &cfg, size, false);
    // (a) a window under the minimum, listed after a good row.
    let e = check(&[burst_read_row("good"), TestSpec { secs: Some(3), ..burst_read_row("short") }], size).expect("refused");
    assert!(e.contains("window 3 s"), "{e}");
    // (b) a ramp named under the minimum.
    assert!(check(&[TestSpec { ramp: Some(1), ..burst_read_row("ramp") }], size).unwrap().contains("ramp 1 s"));
    // (c) a block with 4 GiB of buffers (8 MiB x Q512) on a file big enough for the block: no buffer cap, so it is planned.
    assert!(check(&[TestSpec { bs: 8 << 20, qd: 512, ..burst_read_row("big buffers") }], 64 << 20).is_none(), "no 2 GiB buffer cap");
    // (c2) the NVMe per-queue maximum is the one queue-depth limit, and it is still refused.
    let e = check(&[TestSpec { qd: 65_537, ..burst_read_row("qd over") }], size).expect("above the NVMe maximum");
    assert!(e.contains("65536"), "{e}");
    // (d) a block larger than the test file.
    let e = check(&[TestSpec { bs: 16 << 20, ..burst_read_row("block over file") }], size).expect("block over the file");
    assert!(e.contains("larger than"), "{e}");
    // (e) no read span limit: a read row over a 4 GiB file runs.
    let big = BenchConfig { size_mb: 4096, ..cfg.clone() };
    assert!(super::runner::burst_pre_run_refusal(&[burst_read_row("span")], &big, 4 << 30, false).is_none(), "a read row is never refused for its span");
    // (f) settings the engine cannot work with.
    let bad = BenchConfig { burst_settings: super::burst_protocol::BurstSettings { cliff_share: 2.0, ..Default::default() }, ..cfg.clone() };
    assert!(super::runner::burst_pre_run_refusal(&[burst_read_row("ok")], &bad, size, false).unwrap().contains("cliff_share"));
    // And none of these looks at bytes, time, file size or a serial: a huge file with a tiny block, a long window, a 4 GiB floor.
    let roomy = BenchConfig { size_mb: 1024, ..cfg.clone() };
    let long = TestSpec { secs: Some(100_000), min_bytes: Some(1 << 40), read_pct: 0, ..burst_read_row("long") };
    assert!(super::runner::burst_pre_run_refusal(&[long], &roomy, 1 << 30, true).is_none());
}

#[test]
fn burst_plan_runs_no_row_io_and_a_refusal_leaves_the_run_untouched() {
    // The plan has no file to touch: a refusal comes from the row checks alone.
    let cfg = BenchConfig { burst_protocol: true, size_mb: 8, secs: 5, repeat: 1, gap_ms: 1000, ..Default::default() };
    let mut rows = vec![burst_read_row("good"), TestSpec { secs: Some(3), ..burst_read_row("short") }];
    let e = super::runner::burst_plan_rows(&mut rows, &cfg, 8 << 20, None, false).expect_err("the short row is refused");
    assert!(e.contains("window 3 s"), "{e}");
    assert!(rows.iter().all(|t| t.burst_plan.is_none() && t.burst_settings.is_none()), "no row was written onto before the refusal");
}

#[test]
fn a_row_that_asks_for_directstorage_is_saved_under_the_engine_that_ran_and_marked() {
    let asked: TestSpec = serde_json::from_str(r#"{"name":"ds row","bs":4096,"qd":1,"seq":false,"read_pct":100,"engine":"dstorage"}"#).unwrap();
    assert_eq!(asked.engine.as_deref(), Some("dstorage"));
    let (dir, file, size, o, stop, traffic) = burst_fixture("asked-engine");
    let spec = TestSpec { secs: Some(1), ..asked };
    let r = super::runner::run_test(&file, size, 1, &spec, &o, 1, &stop, &traffic, None, |_, _, _| {}).expect("the row runs");
    assert!(r.engine.as_deref().is_some_and(|engine| engine != "dstorage"), "{:?}", r.engine);
    assert!(r.flags.iter().any(|flag| flag == FLAG_ENGINE_FALLBACK), "{:?}", r.flags);
    assert_eq!(r.test_spec.as_ref().and_then(|spec| spec.engine.as_deref()), Some("dstorage"), "what was asked is kept");
    let plain = TestSpec { engine: None, ..spec };
    let r = super::runner::run_test(&file, size, 1, &plain, &o, 1, &stop, &traffic, None, |_, _, _| {}).expect("the row runs");
    assert!(!r.flags.iter().any(|flag| flag == FLAG_ENGINE_FALLBACK), "{:?}", r.flags);
    drop(dir);
}

#[cfg(target_os = "linux")]
#[test]
fn a_ring_that_fails_after_the_worker_started_is_recorded_as_the_fallback() {
    let (dir, file, size, o, stop, traffic) = burst_fixture("late-ring");
    let spec = TestSpec { name: "late ring".into(), bs: 4096, qd: 4, threads: 1, read_pct: 100, secs: Some(1), ..Default::default() };
    let run = || super::runner::run_test(&file, size, 1, &spec, &o, 1, &stop, &traffic, None, |_, _, _| {}).expect("the row runs");
    assert_eq!(run().engine.as_deref(), Some("io_uring"), "this machine has a ring, so the failure below is a late one");
    super::sys::REFUSE_RING.with(|refuse| refuse.set(true));
    let r = run();
    super::sys::REFUSE_RING.with(|refuse| refuse.set(false));
    assert_eq!(r.engine.as_deref(), Some("pread_fallback"));
    assert!(r.flags.iter().any(|flag| flag == FLAG_ENGINE_FALLBACK), "{:?}", r.flags);
    // A row that also asked for DirectStorage carries the mark once.
    let both = TestSpec { engine: Some("dstorage".into()), ..spec.clone() };
    super::sys::REFUSE_RING.with(|refuse| refuse.set(true));
    let r = super::runner::run_test(&file, size, 1, &both, &o, 1, &stop, &traffic, None, |_, _, _| {}).expect("the row runs");
    super::sys::REFUSE_RING.with(|refuse| refuse.set(false));
    assert_eq!(r.flags.iter().filter(|flag| *flag == FLAG_ENGINE_FALLBACK).count(), 1, "{:?}", r.flags);
    drop(dir);
}
