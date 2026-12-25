use super::*;

#[test]
fn category_is_written_when_set_and_absent_otherwise() {
    let set = BenchRun { category: Some("pts".into()), ..BenchRun::default() };
    let v = serde_json::to_value(&set).unwrap();
    assert_eq!(v["category"], "pts");
    assert_eq!(serde_json::from_value::<BenchRun>(v).unwrap().category.as_deref(), Some("pts"));
    assert!(serde_json::to_value(BenchRun::default()).unwrap().get("category").is_none(), "an unset category is not written");
    let cfg = BenchConfig { category: Some("consumer".into()), ..BenchConfig::default() };
    let back: BenchConfig = serde_json::from_value(serde_json::to_value(&cfg).unwrap()).unwrap();
    assert_eq!(back.category.as_deref(), Some("consumer"));
    let old: BenchConfig = serde_json::from_value(serde_json::to_value(BenchConfig::default()).unwrap()).unwrap();
    assert_eq!(old.category, None, "a config saved before categories reads as None");
}

#[test]
fn traffic_totals_include_preparation_ramp_and_all_passes() {
    let mut total = Traffic::default();
    total.add(false, 1024);
    total.add(true, 4096);
    total.add(false, 2048);
    total.add(true, 8192);
    assert_eq!((total.read, total.written), (12288, 3072));
}

fn pass(mbps: f64, r: u64, w: u64, tag: &str) -> TestResult {
    TestResult { name: tag.into(), mbps, traffic_r: r, traffic_w: w, bytes_r: r / 2, bytes_w: w / 2, ..Default::default() }
}

#[test]
fn combine_passes_keeps_best_measurement_and_sums_all_traffic() {
    let out = combine_passes(None, vec![pass(100.0, 10, 1, "a"), pass(300.0, 20, 2, "b"), pass(200.0, 40, 4, "c")]).unwrap();
    assert_eq!(out.name, "b", "fastest pass is the measurement");
    assert_eq!(out.passes, 3);
    assert_eq!(out.pass_mbps, vec![100.0, 300.0, 200.0]);
    assert_eq!((out.traffic_r, out.traffic_w), (70, 7), "traffic sums every pass, not just the best");
    assert_eq!((out.bytes_r, out.bytes_w), (10, 1), "measured bytes stay those of the best pass");
    // A tie keeps the first pass; no passes means no result.
    assert_eq!(combine_passes(None, vec![pass(5.0, 1, 0, "x"), pass(5.0, 1, 0, "y")]).unwrap().name, "x");
    assert!(combine_passes(None, vec![]).is_none());
}

fn spec(name: &str) -> TestSpec {
    TestSpec { name: name.into(), bs: 4096, qd: 1, threads: 1, seq: false, read_pct: 100, secs: Some(5), ..Default::default() }
}

fn cfg(repeat: u32, gap_ms: u64, warmup: bool, pass_gap_ms: Option<u64>) -> BenchConfig {
    BenchConfig { drive: "M:".into(), size_mb: 64, secs: 5, tests: vec![], label: "t".into(), repeat, gap_ms, unbuffered: true, write_through: true, pattern: "random".into(), warmup, pass_gap_ms, ..Default::default() }
}

#[test]
fn drive_telemetry_is_off_by_default_its_folder_never_comes_from_json_and_the_record_names_it() {
    let base = r#"{"drive":"/x","size_mb":1,"secs":1,"tests":[],"label":"t"}"#;
    assert!(!serde_json::from_str::<BenchConfig>(base).unwrap().drive_telemetry);
    let on = r#"{"drive":"/x","size_mb":1,"secs":1,"tests":[],"label":"t","drive_telemetry":true,"telemetry_dir":"C:\\evil"}"#;
    let c = serde_json::from_str::<BenchConfig>(on).unwrap();
    assert!(c.drive_telemetry);
    assert_eq!(c.telemetry_dir, None, "the series folder is set by the host only");
    let quiet = serde_json::to_value(BenchRun::default()).unwrap();
    assert!(quiet.get("drive_telemetry").is_none() && quiet.get("telemetry_files").is_none(), "a run without it adds nothing");
    let marked = serde_json::to_value(BenchRun { drive_telemetry: true, telemetry_files: vec!["1-row00-try1.jsonl".into()], ..BenchRun::default() }).unwrap();
    assert_eq!(marked.get("drive_telemetry"), Some(&serde_json::Value::Bool(true)));
    assert_eq!(marked["telemetry_files"][0], "1-row00-try1.jsonl");
    assert!(crate::bench::worth_saving(&BenchRun { status: "stopped".into(), telemetry_files: vec!["1-row00-try1.jsonl".into()], ..BenchRun::default() }), "a stopped run whose only output is a series file is kept, so the file stays named");
}

#[test]
fn a_run_with_drive_telemetry_and_no_folder_is_refused_before_any_io() {
    let mut c = cfg(1, 0, false, None);
    c.tests = vec![spec("t")];
    c.drive_telemetry = true;
    let (tx, rx) = std::sync::mpsc::channel();
    crate::bench::run(c, std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)), move |ev| {
        let _ = tx.send(ev);
    });
    let evs: Vec<BenchEvent> = rx.try_iter().collect();
    let failed = evs.iter().find_map(|e| if let BenchEvent::Failed { error, run } = e { Some((error.clone(), run.total_bytes_w + run.prepare_bytes_w)) } else { None });
    let (error, written) = failed.expect("the run fails");
    assert!(error.contains("telemetry"), "{error}");
    assert_eq!(written, 0, "nothing was written");
}

#[test]
fn tracking_during_a_run_is_off_by_default_and_marked_in_the_record() {
    let base = r#"{"drive":"/x","size_mb":1,"secs":1,"tests":[],"label":"t"}"#;
    assert!(!serde_json::from_str::<BenchConfig>(base).unwrap().tracking_active, "tracking is paused by default");
    let on = r#"{"drive":"/x","size_mb":1,"secs":1,"tests":[],"label":"t","tracking_active":true}"#;
    assert!(serde_json::from_str::<BenchConfig>(on).unwrap().tracking_active);
    let quiet = serde_json::to_value(BenchRun::default()).unwrap();
    assert!(quiet.get("tracking_active").is_none(), "a quiet run adds nothing to its record");
    let marked = serde_json::to_value(BenchRun { tracking_active: true, ..BenchRun::default() }).unwrap();
    assert_eq!(marked.get("tracking_active"), Some(&serde_json::Value::Bool(true)));
}

#[test]
fn no_retest_is_off_by_default_and_read_from_json() {
    let base = r#"{"drive":"/x","size_mb":1,"secs":1,"tests":[],"label":"t"}"#;
    assert!(!serde_json::from_str::<BenchConfig>(base).unwrap().no_retest, "retest stays on by default");
    let off = r#"{"drive":"/x","size_mb":1,"secs":1,"tests":[],"label":"t","no_retest":true}"#;
    assert!(serde_json::from_str::<BenchConfig>(off).unwrap().no_retest);
}

/// One pass with a given speed, stall figure and a recognizable series.
fn timed(mbps: f64, slowest: f64, tag: &str) -> TestResult {
    TestResult { slowest_pct: Some(slowest), series: vec![mbps; 3], start_ms: Some(10), end_ms: Some(20), ..pass(mbps, 100, 50, tag) }
}

fn plan(warmup: bool, passes: u32, pass_gap_ms: u64) -> PassPlan {
    PassPlan { warmup, passes, pass_gap_ms }
}

/// A pass runner that hands out the given passes in order and panics if asked for one more.
fn seq(v: Vec<TestResult>) -> impl FnMut() -> Result<TestResult, String> {
    let mut it = v.into_iter();
    move || Ok(it.next().expect("no further pass expected"))
}

/// The events a run reported, without the phase announcements: the tests judge the terminal outcome.
fn outcomes(events: &std::sync::Mutex<Vec<BenchEvent>>) -> Vec<BenchEvent> {
    events.lock().unwrap().iter().filter(|e| !matches!(e, BenchEvent::Phase { .. })).cloned().collect()
}

/// The record `run()` produces for `c` with an empty drive
/// The record `run()` produces for `c` with an empty drive, which is refused before any folder, file or I/O.
fn refused_record(c: BenchConfig) -> BenchRun {
    let events = Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured = events.clone();
    run(BenchConfig { drive: String::new(), ..c }, Arc::new(AtomicBool::new(false)), move |event| captured.lock().unwrap().push(event));
    let events = outcomes(&events);
    match &events[..] {
        [BenchEvent::Failed { run, .. }] => run.clone(),
        _ => panic!("expected exactly one failed run record"),
    }
}

#[test]
fn app_defaults_keep_the_old_pass_layout() {
    // New config fields absent from the app's JSON: no warm-up, the pass gap is the test gap.
    let c: BenchConfig = serde_json::from_str(r#"{"drive":"M:","size_mb":64,"secs":5,"tests":[],"label":"x","repeat":2,"gap_ms":300}"#).unwrap();
    assert!(!c.warmup);
    assert_eq!(c.pass_gap_ms, None);
    assert_eq!(pass_plan(&c, &spec("a")), PassPlan { warmup: false, passes: 2, pass_gap_ms: 300 });
}

#[test]
fn cdm_layout_is_warmup_then_back_to_back_passes() {
    let c = cfg(2, 5000, true, Some(0));
    assert_eq!(pass_plan(&c, &spec("a")), PassPlan { warmup: true, passes: 2, pass_gap_ms: 0 });
    // Single-shot tests (steady state, op/byte targets, idle delay) and conditioning passes get no warm-up.
    let mut s = spec("steady");
    s.steady = Some(5);
    assert_eq!(pass_plan(&c, &s), PassPlan { warmup: false, passes: 1, pass_gap_ms: 0 });
    let mut p = spec("pre");
    p.pre = true;
    assert!(!pass_plan(&c, &p).warmup);
}

#[test]
fn tolerated_failures_are_counted_over_the_warm_up_and_every_measured_pass() {
    // The fastest pass (pass 1, 300 MB/s) tolerated none; the warm-up and pass 2 tolerated 2 and 3. The row reports all 5,
    // keeps their texts in pass order, and flags the row (the fastest pass's own count is not the row's count).
    let fail = |n: usize, tag: u64| -> Vec<FailedRequest> { (0..n).map(|i| FailedRequest { op: "read".into(), offset: tag + i as u64, os_error: "x".into() }).collect() };
    let warm = TestResult { errors_tolerated: 2, failed_requests: fail(2, 100), ..timed(50.0, 90.0, "warm") };
    let p1 = TestResult { errors_tolerated: 0, ..timed(300.0, 95.0, "p1") };
    let p2 = TestResult { errors_tolerated: 3, failed_requests: fail(3, 200), ..timed(200.0, 95.0, "p2") };
    let r = combine_passes(Some(warm), vec![p1, p2]).unwrap();
    assert_eq!(r.errors_tolerated, 5, "warm-up plus every measured pass");
    assert_eq!(r.failed_requests.len(), 5);
    assert_eq!(r.failed_requests.iter().map(|f| f.offset).collect::<Vec<_>>(), vec![100, 101, 200, 201, 202]);
    assert!(r.flags.iter().any(|f| f == FLAG_ERRORS_TOLERATED), "{:?}", r.flags);
}

#[test]
fn the_row_keeps_the_newest_failures_of_its_passes_in_memory_and_every_count() {
    // 60 + 60 failures: the count is exact (every record is in the run's error log file), and the row's in-memory window
    // is the newest RECENT_WINDOW of them across the passes, oldest first: pass a's last 4, then all 60 of pass b.
    let fail = |n: usize, tag: u64| -> Vec<FailedRequest> { (0..n).map(|i| FailedRequest { op: "write".into(), offset: tag + i as u64, os_error: "x".into() }).collect() };
    let log = Some("bench-errors-1-2-0.jsonl".to_string());
    let a = TestResult { errors_tolerated: 60, failed_requests: fail(60, 1000), error_log_file: log.clone(), ..timed(300.0, 95.0, "a") };
    let b = TestResult { errors_tolerated: 60, failed_requests: fail(60, 2000), error_log_file: log.clone(), ..timed(200.0, 95.0, "b") };
    let r = combine_passes(None, vec![a, b]).unwrap();
    assert_eq!(r.errors_tolerated, 120, "the count stays exact");
    assert_eq!(r.failed_requests.len(), super::error_log::RECENT_WINDOW);
    let want: Vec<u64> = (1056..1060).chain(2000..2060).collect();
    assert_eq!(r.failed_requests.iter().map(|f| f.offset).collect::<Vec<_>>(), want, "the newest failures, oldest first");
    assert_eq!(r.error_log_file, log, "the row names the log that holds them all");
}

#[test]
fn warmup_is_run_and_discarded_but_its_bytes_and_series_are_kept() {
    let mut speeds = vec![timed(50.0, 90.0, "warm"), timed(200.0, 95.0, "p1"), timed(300.0, 96.0, "p2")].into_iter();
    let mut sleeps = Vec::new();
    let r = run_passes(PassPlan { warmup: true, passes: 2, pass_gap_ms: 0 }, || Ok(speeds.next().unwrap()), |ms| sleeps.push(ms), || false).unwrap();
    assert!(speeds.next().is_none(), "warm-up plus two measured passes");
    assert!(sleeps.is_empty(), "no pause between warm-up and passes when the pass gap is 0");
    assert_eq!(r.name, "p2");
    assert_eq!(r.passes, 2, "the warm-up is not a measured pass");
    assert_eq!(r.pass_mbps, vec![200.0, 300.0]);
    assert_eq!(r.warmup_mbps, Some(50.0));
    assert_eq!((r.traffic_r, r.traffic_w), (300, 150), "warm-up traffic still counts");
    assert_eq!(r.pass_detail.len(), 3);
    assert!(r.pass_detail[0].warmup && !r.pass_detail[1].warmup);
    assert_eq!(r.pass_detail[1].series, vec![200.0; 3], "every pass keeps its own series");
    assert_eq!(r.pass_detail[0].traffic_r, 100);
    assert_eq!(r.pass_slowest_pct, vec![Some(95.0), Some(96.0)]);
}

#[test]
fn pass_gap_sleeps_only_between_passes() {
    let mut sleeps = Vec::new();
    let _ = run_passes(PassPlan { warmup: false, passes: 2, pass_gap_ms: 300 }, || Ok(timed(1.0, 100.0, "x")), |ms| sleeps.push(ms), || false).unwrap();
    assert_eq!(sleeps, vec![300]);
    sleeps.clear();
    let _ = run_passes(PassPlan { warmup: true, passes: 2, pass_gap_ms: 500 }, || Ok(timed(1.0, 100.0, "x")), |ms| sleeps.push(ms), || false).unwrap();
    assert_eq!(sleeps, vec![500, 500]);
}

#[test]
fn a_single_pass_keeps_pass_detail() {
    let r = run_passes(PassPlan { warmup: false, passes: 1, pass_gap_ms: 300 }, || Ok(timed(1.0, 100.0, "x")), |_| {}, || false).unwrap();
    assert_eq!(r.pass_detail.len(), 1);
    assert!(!r.pass_detail[0].warmup);
    assert_eq!(r.pass_slowest_pct, vec![Some(100.0)]);
    assert_eq!(r.warmup_mbps, None);
}

#[test]
fn a_failed_pass_fails_the_test() {
    let mut n = 0;
    let r = run_passes(PassPlan { warmup: true, passes: 2, pass_gap_ms: 0 }, || {
        n += 1;
        if n == 2 { Err("stopped".to_string()) } else { Ok(timed(1.0, 100.0, "x")) }
    }, |_| {}, || false);
    assert_eq!(r.unwrap_err(), "stopped");
}

#[test]
fn with_a_warmup_a_stall_in_any_measured_pass_triggers_the_retest() {
    let s = spec("a");
    let stalled_first = run_passes(plan(true, 2, 0), seq(vec![timed(10.0, 95.0, "w"), timed(100.0, 30.0, "p1"), timed(300.0, 95.0, "p2")]), |_| {}, || false).unwrap();
    assert_eq!(stalled_first.slowest_pct, Some(95.0), "the best pass itself is smooth");
    assert!(needs_retest(&s, &stalled_first, true), "pass 1 stalled");
    // A stall only in the discarded warm-up does not count.
    let warm_stall = run_passes(plan(true, 2, 0), seq(vec![timed(10.0, 5.0, "w"), timed(100.0, 95.0, "p1"), timed(300.0, 95.0, "p2")]), |_| {}, || false).unwrap();
    assert!(!needs_retest(&s, &warm_stall, true));
    // Conditioning passes are never retested.
    let mut p = spec("pre");
    p.pre = true;
    assert!(!needs_retest(&p, &stalled_first, true));
}

#[test]
fn without_a_warmup_only_the_best_pass_is_checked_and_detail_is_kept() {
    let s = spec("a");
    let r = run_passes(plan(false, 2, 0), seq(vec![timed(100.0, 30.0, "p1"), timed(300.0, 95.0, "p2")]), |_| {}, || false).unwrap();
    assert!(!needs_retest(&s, &r, false), "a stall in the slower pass alone does not retest");
    assert_eq!(r.pass_detail.len(), 2, "per-pass detail is saved even without a warm-up");
    assert_eq!((r.start_ms, r.end_ms), (Some(10), Some(20)));
    let stalled_best = run_passes(plan(false, 2, 0), seq(vec![timed(100.0, 95.0, "p1"), timed(300.0, 30.0, "p2")]), |_| {}, || false).unwrap();
    assert!(needs_retest(&s, &stalled_best, false), "a stall in the best pass retests, as before");
}

#[test]
fn warmup_pass_series_keep_every_point() {
    let long = TestResult { series: (0..1500).map(|i| i as f64).collect(), ..timed(5.0, 100.0, "p") };
    let r = run_passes(plan(true, 1, 0), seq(vec![timed(1.0, 100.0, "w"), long.clone()]), |_| {}, || false).unwrap();
    let d = &r.pass_detail[1];
    assert_eq!(d.series, long.series, "every one of the 1500 bins of 100 ms is in the pass's record, none averaged away");
    assert_eq!(d.series_ms, 100, "one point per 100 ms bin");
    assert_eq!(r.pass_detail[0].series_ms, 100, "a short pass is kept at full resolution");
    assert_eq!(r.series.len(), 1500, "the result's own series is not shortened");
}

#[test]
fn a_fast_warmup_is_never_the_result() {
    let r = run_passes(plan(true, 2, 0), seq(vec![timed(900.0, 100.0, "w"), timed(200.0, 100.0, "p1"), timed(300.0, 100.0, "p2")]), |_| {}, || false).unwrap();
    assert_eq!((r.name.as_str(), r.mbps), ("p2", 300.0));
    assert_eq!(r.warmup_mbps, Some(900.0));
    assert_eq!(r.pass_mbps, vec![200.0, 300.0]);
}

#[test]
fn an_error_in_the_warmup_fails_the_try_and_names_it() {
    let mut calls = 0;
    let e = run_passes(plan(true, 2, 0), || {
        calls += 1;
        Err("t: 1 I/O request failed, so the result was discarded. First: x.".to_string())
    }, |_| {}, || false).unwrap_err();
    assert_eq!(calls, 1, "no measured pass after a failed warm-up");
    assert!(e.contains("warm-up"), "{e}");
    let mut n = 0;
    let e2 = run_passes(plan(true, 2, 0), || {
        n += 1;
        if n == 3 { Err("t: failed.".to_string()) } else { Ok(timed(1.0, 100.0, "x")) }
    }, |_| {}, || false).unwrap_err();
    assert!(e2.contains("pass 2 of 2"), "{e2}");
}

#[test]
fn a_stop_during_a_pass_gap_starts_no_further_pass() {
    let stop = AtomicBool::new(false);
    let mut calls = 0;
    let r = run_passes(plan(true, 2, 500), || {
        calls += 1;
        Ok(timed(1.0, 100.0, "x"))
    }, |_| stop.store(true, Ordering::Relaxed), || stop.load(Ordering::Relaxed));
    assert_eq!(r.unwrap_err(), "stopped", "a stop stays a bare \"stopped\" so the run reports Stopped, not Failed");
    assert_eq!(calls, 1, "only the warm-up ran; the stop in the gap after it started nothing more");
}

#[test]
fn a_stop_in_a_gap_after_a_measured_pass_keeps_the_result() {
    let stop = AtomicBool::new(false);
    let mut calls = 0;
    let result = run_passes(plan(false, 2, 500), || {
        calls += 1;
        Ok(timed(1.0, 100.0, "x"))
    }, |_| stop.store(true, Ordering::Relaxed), || stop.load(Ordering::Relaxed))
        .expect("the completed measured pass is retained");
    assert_eq!(calls, 1);
    assert!(result.flags.iter().any(|flag| flag == "stopped_partial"));
}

#[test]
fn pause_returns_soon_after_stop() {
    let stop = Arc::new(AtomicBool::new(false));
    let s2 = stop.clone();
    let t = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        s2.store(true, Ordering::Relaxed);
    });
    let t0 = Instant::now();
    pause(60_000, &stop);
    t.join().unwrap();
    assert!(t0.elapsed() < Duration::from_secs(5), "a 60 s gap ends within a slice of the stop");
    let t1 = Instant::now();
    pause(120, &AtomicBool::new(false));
    assert!(t1.elapsed() >= Duration::from_millis(120));
}

#[test]
fn a_stall_gives_exactly_two_rows_and_no_second_retest() {
    let mut tries = vec![timed(100.0, 30.0, "SEQ"), timed(120.0, 20.0, "SEQ")].into_iter();
    let mut calls = 0;
    let mut rows = Vec::new();
    try_with_retest(|| {
        calls += 1;
        Ok(tries.next().expect("at most one retest"))
    }, |r| r.slowest_pct.is_some_and(|v| v < 70.0), || false, |r| rows.push(r)).unwrap();
    assert_eq!(calls, 2, "the retest stalled too, and is not retested again");
    assert_eq!(rows.len(), 2);
    assert_eq!((rows[0].name.as_str(), rows[0].retested), ("SEQ (first try)", false));
    assert_eq!((rows[1].name.as_str(), rows[1].retested), ("SEQ", true));
}

#[test]
fn a_smooth_try_gives_one_row() {
    let mut rows = Vec::new();
    try_with_retest(seq(vec![timed(100.0, 90.0, "SEQ")]), |r| r.slowest_pct.is_some_and(|v| v < 70.0), || false, |r| rows.push(r)).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].name.as_str(), rows[0].retested), ("SEQ", false));
}

#[test]
fn a_stop_before_the_retest_skips_it() {
    let mut rows = Vec::new();
    try_with_retest(seq(vec![timed(100.0, 30.0, "SEQ")]), |r| r.slowest_pct.is_some_and(|v| v < 70.0), || true, |r| rows.push(r)).unwrap();
    assert_eq!(rows.len(), 1, "seq() panics if a second try is started");
    assert_eq!((rows[0].name.as_str(), rows[0].retested), ("SEQ", false));
}

#[test]
fn a_failed_retest_keeps_the_first_try_row() {
    let mut tries = vec![Ok(timed(100.0, 30.0, "SEQ")), Err("t: failed.".to_string())].into_iter();
    let mut rows = Vec::new();
    let r = try_with_retest(|| tries.next().unwrap(), |r| r.slowest_pct.is_some_and(|v| v < 70.0), || false, |r| rows.push(r));
    assert_eq!(r.unwrap_err(), "t: failed.");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].name, "SEQ (first try)");
}

#[test]
fn an_app_one_pass_result_saves_pass_detail_and_timings() {
    let one = run_passes(plan(false, 1, 300), seq(vec![timed(5.0, 100.0, "a")]), |_| {}, || false).unwrap();
    let v = serde_json::to_value(&one).unwrap();
    assert_eq!((v["start_ms"].as_u64(), v["end_ms"].as_u64()), (Some(10), Some(20)));
    assert!(v.get("warmup_mbps").is_none());
    assert_eq!(v["pass_detail"].as_array().map(Vec::len), Some(1));
    assert!(v.get("traffic_r").is_some() && v.get("traffic_w").is_some());
    let two = run_passes(plan(false, 2, 300), seq(vec![timed(5.0, 100.0, "a"), timed(6.0, 100.0, "a")]), |_| {}, || false).unwrap();
    let v2 = serde_json::to_value(&two).unwrap();
    assert_eq!(v2["pass_detail"].as_array().map(Vec::len), Some(2));
    assert_eq!(v2["pass_slowest_pct"].as_array().map(Vec::len), Some(2));
    let w = run_passes(plan(true, 2, 0), seq(vec![timed(1.0, 100.0, "w"), timed(5.0, 100.0, "a"), timed(6.0, 100.0, "a")]), |_| {}, || false).unwrap();
    let v3 = serde_json::to_value(&w).unwrap();
    assert_eq!((v3["start_ms"].as_u64(), v3["end_ms"].as_u64()), (Some(10), Some(20)));
    let d = v3["pass_detail"].as_array().unwrap();
    assert_eq!(d.len(), 3);
    for k in ["warmup", "start_ms", "end_ms", "traffic_r", "traffic_w"] {
        assert!(d[0].get(k).is_some(), "pass_detail needs {k}");
    }
}

#[test]
fn an_app_run_record_saves_no_pass_layout_keys() {
    let app = serde_json::to_value(refused_record(cfg(1, 300, false, None))).unwrap();
    for k in ["warmup", "gap_ms", "pass_gap_ms"] {
        assert!(app.get(k).is_none(), "{k} must not be saved at its default");
    }
    assert_eq!((app["write_through"].as_bool(), app["unbuffered"].as_bool()), (Some(true), Some(true)), "compare.ps1 reads write_through");
    let harness = serde_json::to_value(refused_record(cfg(2, 5000, true, Some(0)))).unwrap();
    assert_eq!((harness["warmup"].as_bool(), harness["gap_ms"].as_u64(), harness["pass_gap_ms"].as_u64()), (Some(true), Some(5000), Some(0)));
}

#[test]
fn total_oio_has_no_queue_depth_or_thread_clamp() {
    let s = TestSpec { name: "oio".into(), bs: 4096, qd: 10_000, threads: 1_000, ..Default::default() };
    assert_eq!(super::stats::total_oio(&s), 10_000_000, "qd and threads are used as set");
}

#[test]
fn a_queue_depth_past_the_nvme_queue_limit_is_refused_and_a_big_thread_count_is_not() {
    let c = cfg(1, 1000, false, None);
    let over = TestSpec { name: "qd over".into(), bs: 4096, qd: 65_537, threads: 1, secs: Some(1), ..Default::default() };
    let why = super::runner::row_refusal(&over, &c, false).expect("65537 is above the NVMe per-queue maximum");
    assert!(why.contains("65536"), "{why}");
    let at = TestSpec { qd: 65_536, ..over.clone() };
    assert!(super::runner::row_refusal(&at, &c, false).is_none(), "65536 is the NVMe per-queue maximum and is allowed");
    let many = TestSpec { name: "threads".into(), qd: 1, threads: 5_000, ..over };
    assert!(super::runner::row_refusal(&many, &c, false).is_none(), "the thread count has no cap");
}

#[test]
fn buffer_check_has_no_two_gib_limit_and_a_failed_allocation_is_an_error() {
    assert!(super::runner::buffer_check("big", 1 << 20, 65_536, 1_000).is_ok(), "a limit is not refused up front; a real allocation failure is reported when it is made");
    assert!(super::worker::Aligned::try_new(usize::MAX / 4).is_err(), "a heap buffer that cannot be allocated is an error, not an abort");
}

#[test]
fn a_pause_past_the_instant_range_never_panics_and_still_ends_on_stop() {
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;
    let set = AtomicBool::new(true);
    super::spec::pause(u64::MAX, &set);
    // A u64::MAX-millisecond pause is a valid setting (no ceiling). Whether its deadline fits an Instant depends on the
    // platform (on Linux and Windows it does), so the test does not assert either answer; it asserts that asking never
    // panics. Duration::MAX is past the range of an Instant on both, so there the pause has no deadline and the stop flag
    // alone ends it.
    let _ = super::spec::deadline_after(Duration::from_millis(u64::MAX));
    assert!(super::spec::deadline_after(Duration::MAX).is_none(), "no Instant holds Duration::MAX");
    let stop = Arc::new(AtomicBool::new(false));
    let s2 = stop.clone();
    let t = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(150));
        s2.store(true, Ordering::SeqCst);
    });
    let t0 = std::time::Instant::now();
    super::spec::pause(u64::MAX, &stop);
    t.join().unwrap();
    assert!(t0.elapsed() < Duration::from_secs(10), "the stop flag ends a pause with no deadline");
}

#[test]
fn repeats_above_twenty_and_year_long_gaps_are_kept_whole() {
    let c = cfg(1000, 31_536_000_000, true, Some(31_536_000_000));
    assert_eq!(gaps(&c), Gaps { between_tests: 31_536_000_000, between_passes: 31_536_000_000 });
    assert_eq!(pass_plan(&c, &spec("a")).passes, 1000);
}

#[test]
fn gaps_over_60_s_are_kept_whole_and_not_clamped() {
    let c = cfg(2, 90_000, true, Some(75_000));
    assert_eq!(gaps(&c), Gaps { between_tests: 90_000, between_passes: 75_000 });
    assert_eq!(pass_plan(&c, &spec("a")).pass_gap_ms, 75_000);
    let r = refused_record(c);
    assert_eq!((r.gap_ms, r.pass_gap_ms), (90_000, Some(75_000)));
    // No explicit pass gap: it follows the test gap and is not recorded separately.
    let r2 = refused_record(cfg(2, 90_000, false, None));
    assert_eq!((r2.gap_ms, r2.pass_gap_ms), (90_000, None));
}

#[test]
fn only_runs_with_data_or_results_are_saved() {
    let base = BenchRun { id: 1, label: "t".into(), drive: "M:".into(), when: 1, size_mb: 1, secs: 1, unbuffered: true, write_through: true, warmup: false, gap_ms: 300, pass_gap_ms: None, prepare_bytes_w: 0, total_bytes_r: 0, total_bytes_w: 0, status: "failed".into(), error: None, results: vec![], ..Default::default() };
    assert!(!worth_saving(&base), "a refused target leaves nothing to keep");
    assert!(worth_saving(&BenchRun { status: "completed".into(), ..base.clone() }));
    assert!(worth_saving(&BenchRun { status: "stopped".into(), total_bytes_w: 4096, prepare_bytes_w: 4096, ..base.clone() }), "a stop during preparation keeps its writes");
    assert!(worth_saving(&BenchRun { total_bytes_r: 1, ..base.clone() }));
    assert!(worth_saving(&BenchRun { results: vec![pass(1.0, 0, 0, "r")], ..base }));
}

#[test]
fn old_history_entries_without_traffic_still_load() {
    // A run saved before traffic accounting has none of the new fields; history stays raw JSON.
    let Some(dir) = crate::bench::scratch_dir("mapio-oldhist-test") else { return };
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("bench.json");
    // The second entry has a result as saved before the pass-layout change (no traffic, no pass keys).
    std::fs::write(&path, r#"[{"id":1,"label":"old","drive":"M:","when":1,"size_mb":1024,"secs":5,"results":[]},{"id":2,"label":"old2","drive":"M:","when":2,"size_mb":1024,"secs":5,"results":[{"name":"SEQ","bs":1048576,"qd":8,"threads":1,"seq":true,"read_pct":100,"pre":false,"passes":2,"pass_mbps":[1.0,2.0],"secs":5.0,"bytes_r":1,"bytes_w":0,"ops_r":1,"ops_w":0,"mbps":2.0,"iops":1.0,"lat_avg_us":1.0,"p50_us":1.0,"p95_us":1.0,"p99_us":1.0,"p999_us":1.0,"p9999_us":1.0,"p99999_us":1.0,"p999999_us":1.0,"max_us":1.0,"slowest_pct":100.0,"retested":false,"steady":null,"steady_at_s":0.0,"flush":false,"hist":[],"series":[]}]}]"#).unwrap();
    let h = load_history(&path);
    // Saving it back with a new run in front keeps the old entries exactly as they were.
    let mut h2 = h.clone();
    h2.insert(0, serde_json::to_value(refused_record(cfg(1, 300, false, None))).unwrap());
    save_history(&path, &h2);
    let back = load_history(&path);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(h.len(), 2);
    assert!(h[0].get("total_bytes_r").is_none() && h[0].get("status").is_none());
    assert_eq!(h[1]["results"][0]["pass_mbps"][1].as_f64(), Some(2.0));
    assert_eq!(back.len(), 3);
    assert_eq!(&back[1..], &h[..]);
}

#[test]
fn worker_traffic_is_retained_during_unwind() {
    let total = Arc::new(std::sync::Mutex::new(Traffic::default()));
    let copy = total.clone();
    let _ = std::panic::catch_unwind(move || {
        let mut worker = WorkerTraffic { local: Traffic::default(), total: copy };
        worker.local.add(true, 4096);
        worker.local.add(false, 8192);
        panic!("simulated worker failure");
    });
    let t = total.lock().unwrap();
    assert_eq!((t.read, t.written), (4096, 8192));
}

#[test]
fn invalid_target_produces_a_failed_run_record_without_io() {
    let cfg = BenchConfig { drive: String::new(), size_mb: 64, secs: 1, tests: vec![], label: "invalid".into(), repeat: 1, gap_ms: 0, unbuffered: true, write_through: false, pattern: "random".into(), warmup: true, pass_gap_ms: Some(0), ..Default::default() };
    let events = Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured = events.clone();
    run(cfg, Arc::new(AtomicBool::new(false)), move |event| captured.lock().unwrap().push(event));
    let events = outcomes(&events);
    match &events[0] {
        BenchEvent::Failed { run, .. } => {
            assert_eq!(run.status, "failed");
            assert_eq!((run.total_bytes_r, run.total_bytes_w, run.prepare_bytes_w), (0, 0, 0));
            // The record says which write policy and pass layout produced it.
            assert_eq!((run.write_through, run.warmup, run.pass_gap_ms), (false, true, Some(0)));
        }
        _ => panic!("expected a failed run record"),
    }
}


// ---- engine tuning (P1-P9, P12, OIOs): device-free tests

/// A worker output with given measured ops, latency sum and CPU share (mock; no I/O).
fn wout(ops: u64, sum_us: f64, hold_us: f64, cpu_pct: Option<f64>) -> WorkerOut {
    let mut acc = WorkerAcc::new();
    acc.or_ = ops;
    acc.br = ops * 4096;
    acc.sum_us = sum_us;
    acc.busy_us = sum_us;
    acc.hold_us = hold_us;
    acc.hist[lat_bucket(100.0)] = ops;
    WorkerOut { acc, secs: 1.0, traffic: Traffic { read: ops * 4096, written: 0, prepared: 0, ..Default::default() }, info: WorkerInfo { qd: 16, cpu_pct, ..Default::default() }, cpu_ok: cpu_pct.is_some(), leaked: false }
}

fn input<'a>(s: &'a TestSpec, workers: Vec<WorkerOut>, stamp: &'static str) -> PassInput<'a> {
    PassInput { spec: s, el: 1.0, workers, bins: vec![0; 12], lat_stamp: stamp, judge_qd: stamp != "per_entry", affinity: Affinity::None, affinity_start: 0, affinity_note: None, pattern: "random", sys_cpu: vec![], steady: None, steady_at: 0.0, start_wall: 1, end_wall: 2, split: false, sec_lat: vec![], sec_ns: vec![], point_bins: 1, sec_span: 1, sec_total: 0, late_bytes: 0, bin_ops: vec![], late_ops: 0, first_done_s: None }
}

fn q16t2() -> TestSpec {
    TestSpec { qd: 16, threads: 2, ..spec("q") }
}

/// The result's `warm_source` of a write row given as JSON fields on top of a 1 MiB QD8 write.
fn recorded_warm(change: serde_json::Value) -> Option<bool> {
    let mut row = serde_json::json!({"name": "w", "bs": 1048576, "qd": 8, "threads": 1, "seq": true, "read_pct": 0});
    row.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
    let s: TestSpec = serde_json::from_value(row).unwrap();
    build_result(input(&s, vec![wout(10, 1.0, 0.0, Some(1.0))], "batch")).warm_source
}

#[test]
fn a_result_records_warming_only_when_a_worker_of_the_row_warmed() {
    use serde_json::json;
    let linux = cfg!(target_os = "linux");
    let stream = |bs: u64, qd: u32, read_pct: u32| json!({"name": "s", "bs": bs, "qd": qd, "threads": 1, "seq": true, "read_pct": read_pct});
    assert_eq!(recorded_warm(json!({})), Some(true), "1 MiB writes warm by default on both systems");
    assert_eq!(recorded_warm(json!({"warm_source": false})), Some(false));
    assert_eq!(recorded_warm(json!({"read_pct": 100})), Some(false), "a read row has no write source");
    assert_eq!(recorded_warm(json!({"bs": 4096})), Some(linux));
    assert_eq!(recorded_warm(json!({"dedupe_pct": 90})), Some(true));
    assert_eq!(recorded_warm(json!({"dedupe_pct": 100})), Some(false), "every write sends the shared buffer");
    assert_eq!(recorded_warm(json!({"size_mix": [{"bs": 4096, "pct": 50}, {"bs": 1048576, "pct": 50}]})), Some(linux));
    // Each stream decides with its own size and depth, whatever the row itself says.
    assert_eq!(recorded_warm(json!({"streams": [stream(1 << 20, 1, 0), stream(4096, 8, 0)]})), Some(linux));
    assert_eq!(recorded_warm(json!({"streams": [stream(1 << 20, 1, 0), stream(1 << 20, 8, 100)]})), Some(false), "one request at a time, and reads");
    assert_eq!(recorded_warm(json!({"bs": 4096, "qd": 1, "streams": [stream(1 << 20, 8, 0), stream(4096, 1, 100)]})), Some(true));
}

#[test]
fn worker_accounting_matches_the_old_per_request_accounting() {
    // A mock completion stream for two workers: (worker, ms since measuring began, latency µs, read?, bytes).
    let mut stream = Vec::new();
    let mut x = Xor(12345);
    for i in 0..5000u64 {
        let w = (x.next() % 2) as usize;
        stream.push((w, i / 7, (x.next() % 5000) as f64 + 0.5, !x.next().is_multiple_of(3), 4096 * (1 + x.next() % 4)));
    }
    // Old method: every request adds to the shared bins and counters at once.
    let n = 80;
    let (mut ob, mut oo) = (vec![0u64; n], vec![0u64; n]);
    let mut ohist = vec![vec![0u64; LAT_BUCKETS]; 2];
    let mut osum = [0f64; 2];
    let mut omax = [0f64; 2];
    let mut obytes = [(0u64, 0u64, 0u64, 0u64); 2];
    for &(w, ms, lat, rd, b) in &stream {
        let bin = (ms / 100) as usize;
        ob[bin] += b;
        oo[bin] += 1;
        ohist[w][lat_bucket(lat)] += 1;
        osum[w] += lat;
        omax[w] = omax[w].max(lat);
        let t = &mut obytes[w];
        if rd { t.0 += b; t.2 += 1 } else { t.1 += b; t.3 += 1 }
    }
    // New method: worker-local accounting, bins published once per bin.
    let bins = Bins::new();
    let mut accs = [WorkerAcc::new(), WorkerAcc::new()];
    for &(w, ms, lat, rd, b) in &stream {
        accs[w].record((ms / 100) as usize, lat, None, lat, rd, b, &bins);
    }
    for a in accs.iter_mut() {
        a.flush(&bins);
    }
    let (mut nb, mut no) = (bins.bytes_vec(), bins.ops_vec());
    nb.resize(ob.len(), 0);
    no.resize(oo.len(), 0);
    assert_eq!(nb, ob);
    assert_eq!(no, oo);
    for w in 0..2 {
        assert_eq!(accs[w].hist, ohist[w]);
        assert_eq!(accs[w].sum_us, osum[w], "same additions in the same order");
        assert_eq!(accs[w].max_us, omax[w]);
        assert_eq!((accs[w].br, accs[w].bw, accs[w].or_, accs[w].ow), obytes[w]);
    }
    // The timeline has no end: a far bin is kept where it fell (no clamping into a last bin).
    let far = Bins::new();
    let mut a = WorkerAcc::new();
    a.record(5_000_000, 1.0, None, 1.0, true, 7, &far);
    a.flush(&far);
    assert_eq!((far.bytes_at(5_000_000), far.len()), (7, 5_000_001));
}

#[test]
fn achieved_queue_depth_and_host_limited_flag() {
    let s = q16t2();
    // Each worker: latency sum 15.8 s over a 1 s pass = 15.8 in flight; 31.6 of 32 requested: not host-limited.
    let r = build_result(input(&s, vec![wout(100_000, 15.8e6, 0.1e6, Some(40.0)), wout(100_000, 15.8e6, 0.1e6, Some(40.0))], "batch"));
    assert_eq!(r.total_oio, 32);
    assert!((r.qd_device.unwrap() - 31.6).abs() < 1e-9);
    assert!((r.qd_host_held.unwrap() - 0.2).abs() < 1e-9);
    assert!((r.workers[0].qd_device.unwrap() - 15.8).abs() < 1e-9);
    assert_eq!(r.workers[0].ops, 100_000);
    assert!(!r.flags.iter().any(|f| f == FLAG_HOST_LIMITED));
    // 25 of 32 (under 0.9 x 32 = 28.8): host-limited, a flag only.
    let h = build_result(input(&s, vec![wout(100_000, 12.5e6, 3e6, Some(95.0)), wout(100_000, 12.5e6, 3e6, Some(50.0))], "batch"));
    assert!(h.flags.iter().any(|f| f == FLAG_HOST_LIMITED));
    assert!(h.flags.iter().any(|f| f == FLAG_WORKER_CPU_OVER_90), "worker 0 used 95% of a CPU");
    // Per-entry stamping: not judged, said so.
    let p = build_result(input(&s, vec![wout(100_000, 12.5e6, 0.0, None), wout(100_000, 12.5e6, 0.0, Some(10.0))], "per_entry"));
    assert_eq!((p.qd_device, p.workers[0].qd_device), (None, None));
    assert!(p.flags.iter().any(|f| f == FLAG_QD_NOT_EVALUATED));
    assert!(p.flags.iter().any(|f| f == FLAG_CPU_NOT_MEASURED), "GetThreadTimes missing for worker 0");
    assert_eq!(p.lat_stamp, "per_entry");
}

#[test]
fn total_oio_is_qd_times_threads() {
    // No clamp: qd x threads is the requested count as set. A zero is read as one, as the row does.
    for (qd, th, want) in [(1u32, 1u32, 1u64), (8, 1, 8), (16, 16, 256), (32, 4, 128), (0, 0, 1), (5000, 300, 1_500_000)] {
        assert_eq!(total_oio(&TestSpec { qd, threads: th, ..spec("x") }), want, "qd {qd} threads {th}: no queue depth or thread clamp");
    }
}

#[test]
fn too_few_ios_follows_the_ui_rule() {
    const SIX: [&str; 6] = ["p99.99", "p99.999", "p99.9999", "p99.99999", "p99.999999", "p99.9999999"];
    assert_eq!(too_few_ios(50_000), SIX.to_vec());
    assert_eq!(too_few_ios(999_999), vec!["p99.999", "p99.9999", "p99.99999", "p99.999999", "p99.9999999"]);
    assert_eq!(too_few_ios(1_000_000), vec!["p99.9999", "p99.99999", "p99.999999", "p99.9999999"]);
    assert_eq!(too_few_ios(10_000_000), vec!["p99.99999", "p99.999999", "p99.9999999"]);
    // 7, 8 and 9 nines: 10^8, 10^9 and 10^10 I/Os (the boundary on each side).
    assert_eq!(too_few_ios(99_999_999), vec!["p99.99999", "p99.999999", "p99.9999999"]);
    assert_eq!(too_few_ios(100_000_000), vec!["p99.999999", "p99.9999999"]);
    assert_eq!(too_few_ios(999_999_999), vec!["p99.999999", "p99.9999999"]);
    assert_eq!(too_few_ios(1_000_000_000), vec!["p99.9999999"]);
    assert_eq!(too_few_ios(9_999_999_999), vec!["p99.9999999"]);
    assert!(too_few_ios(10_000_000_000).is_empty());
    // Same threshold as BenchRunner.tsx tail(): n >= 10 / (1 - q). For "p99.<d digits>", 1 - q is exactly 10^-(d + 2), so
    // the threshold is an exact integer; float 1 - q is off by several units at 8 and 9 nines, so it is not used there.
    for (name, need) in PCT_NEEDS {
        let expect = match name.split_once('.') {
            Some(("p99", digits)) => 10 * 10u64.pow(digits.len() as u32 + 2),
            _ => (10.0 / (1.0 - name[1..].parse::<f64>().unwrap() / 100.0)).round() as u64,
        };
        assert_eq!(need, expect, "{name}");
    }
    assert_eq!(PCT_NEEDS.len(), 10, "p50 to p99.9999999 each have a threshold");
}

#[test]
fn saved_histogram_keeps_the_old_8_per_octave_buckets() {
    let old_bucket = |us: f64| if us <= 1.0 { 0 } else { ((us.log2() * 8.0) as usize).min(24 * 8 - 1) };
    let mut fine = vec![0u64; LAT_BUCKETS];
    let mut old = vec![0u64; 24 * 8];
    let mut x = Xor(99);
    for _ in 0..20_000 {
        let us = (x.next() % 20_000_000) as f64 / 997.0;
        fine[lat_bucket(us)] += 1;
        old[old_bucket(us)] += 1;
    }
    assert_eq!(coarse_hist(&fine), old);
    assert_eq!(coarse_hist(&fine).len(), 192, "the UI draws bucket i as 2^(i/8)");
    // The fine buckets put percentiles within 1.1%, not 9%.
    let mut h = vec![0u64; LAT_BUCKETS];
    h[lat_bucket(1000.0)] = 10;
    assert!((pct(&h, 0.5) / 1000.0 - 1.0).abs() < 0.011, "{}", pct(&h, 0.5));
}

#[test]
fn series_adds_up_to_the_measured_bytes() {
    // completions stamped after the stop instant are no longer counted, so no bin past the window holds
    // drained bytes any more; the tail is only the partial last bin.
    let bins = [100u64, 200, 300, 400, 50, 0, 0];
    // 0.42 s: four whole bins in the series (unchanged format); the 20 ms partial bin is the tail, so nothing
    // spikes at the end of the chart.
    let (s, tail, last) = build_series(&bins, 0.42);
    assert_eq!((s.len(), tail, last), (4, 50, Some(20)));
    assert_eq!(s, vec![1000.0, 2000.0, 3000.0, 4000.0]);
    assert!((s.iter().sum::<f64>() * 0.1 + tail as f64 - bins.iter().sum::<u64>() as f64).abs() < 1e-6);
    // Ends on a boundary: no partial width.
    let (s2, tail2, last2) = build_series(&bins, 0.4);
    assert_eq!((s2.len(), tail2, last2), (4, 50, None));
    // In a result: whole bins only in series, the tail in its own optional keys.
    let r = build_result(PassInput { bins: bins.to_vec(), el: 0.42, ..input(&spec("p"), vec![wout(10, 1.0, 0.0, Some(1.0))], "batch") });
    assert_eq!((r.series.len(), r.series_tail_bytes, r.series_last_ms), (4, Some(50), Some(20)));
    let d = PassDetail::of(&r, false);
    assert_eq!((d.series.len(), d.series_tail_bytes, d.series_last_ms), (4, Some(50), Some(20)));
}

#[cfg(windows)]
#[test]
fn slot_keeps_the_overlapped_first() {
    // The completion port hands back a pointer to `ov`, which the worker casts to the Slot.
    assert_eq!(std::mem::offset_of!(sys::Slot, ov), 0);
}

#[test]
fn pass_spread_median_and_flag() {
    let s = spread(&[300.0, 200.0, 290.0]).unwrap();
    assert_eq!((s.median, s.min, s.max, s.apart), (290.0, 200.0, 300.0, true));
    let e = spread(&[100.0, 104.0]).unwrap();
    assert_eq!((e.median, e.apart), (102.0, false), "4% apart");
    assert!(spread(&[100.0, 106.0]).unwrap().apart, "5.7% apart");
    assert!(spread(&[1.0]).is_none());
    // Combined: mbps stays the best pass; median etc. only with two or more passes; flags of measured passes only.
    let p1 = TestResult { flags: vec![FLAG_HOST_LIMITED.into()], ..timed(200.0, 100.0, "p1") };
    let w = TestResult { flags: vec![FLAG_WORKER_CPU_OVER_90.into()], ..timed(50.0, 100.0, "w") };
    let r = run_passes(plan(true, 2, 0), seq(vec![w, p1, timed(300.0, 100.0, "p2")]), |_| {}, || false).unwrap();
    assert_eq!((r.mbps, r.median_mbps, r.min_mbps, r.max_mbps), (300.0, Some(250.0), Some(200.0), Some(300.0)));
    assert_eq!(r.flags, vec![FLAG_HOST_LIMITED.to_string(), FLAG_PASSES_APART.to_string()]);
    let one = run_passes(plan(false, 1, 0), seq(vec![timed(5.0, 100.0, "a")]), |_| {}, || false).unwrap();
    assert_eq!((one.median_mbps, one.min_mbps, one.max_mbps), (None, None, None));
}

#[test]
fn a_default_app_result_saves_workers_and_cpu_always() {
    let s = spec("RND 4K Q1 read");
    let pass = |m: f64| TestResult { mbps: m, sys_cpu_pct: vec![Some(5.0)], ..build_result(PassInput { bins: vec![4096 * 10; 50], el: 5.0, ..input(&s, vec![wout(500, 0.05e6, 0.0, Some(20.0))], "batch") }) };
    let r = run_passes(plan(false, 1, 300), seq(vec![pass(1.0)]), |_| {}, || false).unwrap();
    let v = serde_json::to_value(&r).unwrap();
    assert_eq!(v["affinity"], "none");
    for k in ["pattern", "median_mbps", "min_mbps", "max_mbps", "series_last_ms", "series_tail_bytes", "warmup_mbps", "pass_slowest_pct"] {
        assert!(v.get(k).is_none(), "{k} must not be saved for a default one-pass result");
    }
    for k in ["total_oio", "lat_stamp", "qd_device", "qd_host_held", "too_few_ios", "flags", "worker_brief", "workers", "sys_cpu_pct", "pass_detail"] {
        assert!(v.get(k).is_some(), "{k} must always be saved");
    }
    assert_eq!(v["workers"].as_array().map(Vec::len), Some(1));
    assert_eq!(v["sys_cpu_pct"].as_array().map(Vec::len), Some(1));
    assert_eq!(v["pass_detail"][0]["workers"].as_array().map(Vec::len), Some(1));
    assert_eq!(v["hist"].as_array().map(Vec::len), Some(192));
    assert_eq!(v["total_oio"].as_u64(), Some(1));
    assert_eq!(v["series"].as_array().map(Vec::len), Some(50), "whole 100 ms bins, as before");
}

#[test]
fn drive_map_rotate_is_recorded_and_old_runs_read_it_as_off() {
    // Off is not written (the default), on is written, and a run saved before the field reads as off.
    let off = serde_json::to_value(BenchRun::default()).unwrap();
    assert!(off.get("drive_map_rotate").is_none(), "rotation off is not written");
    let on = serde_json::to_value(BenchRun { drive_map_rotate: true, ..BenchRun::default() }).unwrap();
    assert_eq!(on["drive_map_rotate"].as_bool(), Some(true));
    let back: BenchRun = serde_json::from_value(on).unwrap();
    assert!(back.drive_map_rotate, "a rotated run reads back rotated");
    let old: BenchRun = serde_json::from_str(r#"{"id":1,"label":"old","drive":"M:","when":1,"size_mb":1024,"secs":5,"results":[]}"#).unwrap();
    assert!(!old.drive_map_rotate, "a run saved before the field reads as not rotated");
}

#[test]
fn old_and_new_bench_run_round_trip() {
    // Old-format run without pass_detail, workers, sys_cpu_pct, start_ms, warmup_mbps, pass_slowest_pct.
    let old_json = r#"{"id":1,"label":"old","drive":"M:","when":1,"size_mb":1024,"secs":5,"unbuffered":true,"write_through":true,"results":[{"name":"SEQ","bs":1048576,"qd":8,"threads":1,"seq":true,"read_pct":100,"pre":false,"passes":1,"pass_mbps":[100.0],"secs":5.0,"bytes_r":500,"bytes_w":0,"ops_r":1,"ops_w":0,"mbps":100.0,"iops":1.0,"lat_avg_us":1.0,"p50_us":1.0,"p95_us":1.0,"p99_us":1.0,"p999_us":1.0,"p9999_us":1.0,"p99999_us":1.0,"p999999_us":1.0,"max_us":1.0,"slowest_pct":100.0,"retested":false,"steady":null,"steady_at_s":0.0,"hist":[1,2],"series":[100.0]}]}"#;
    let old_run: BenchRun = serde_json::from_str(old_json).expect("old format deserializes");
    assert_eq!(old_run.results.len(), 1);
    assert!(old_run.results[0].pass_detail.is_empty());
    assert!(old_run.results[0].workers.is_empty());

    // New-format run with pass_detail, workers (including Cpu), and sys_cpu_pct round-trips cleanly.
    let s = spec("RND 4K Q1 read");
    let pass = TestResult {
        sys_cpu_pct: vec![Some(12.5), None],
        start_ms: Some(1000),
        end_ms: Some(6000),
        ..build_result(PassInput { bins: vec![4096 * 10; 50], el: 5.0, ..input(&s, vec![wout(500, 0.05e6, 0.0, Some(20.0))], "batch") })
    };
    let combined = run_passes(plan(false, 2, 0), seq(vec![pass.clone(), pass]), |_| {}, || false).unwrap();
    let new_run = BenchRun { id: 2, label: "new".into(), drive: "R:".into(), when: 2, size_mb: 1024, secs: 5, unbuffered: true, write_through: false, gap_ms: default_gap(), repeat: 1, pattern: "random".into(), app_version: APP_VERSION.into(), results: vec![combined], ..Default::default() };
    let json = serde_json::to_string(&new_run).unwrap();
    let back: BenchRun = serde_json::from_str(&json).expect("new format deserializes");
    assert_eq!(back.results.len(), 1);
    assert_eq!(back.results[0].pass_detail.len(), 2);
    // serde_json (without float_roundtrip) may move a float's last digit, so the format-2 latency percentiles are
    // compared within a tolerance and the rest exactly.
    let strip = |ws: &[WorkerInfo]| ws.iter().map(|w| WorkerInfo { lat: None, ..w.clone() }).collect::<Vec<_>>();
    assert_eq!(strip(&back.results[0].workers), strip(&new_run.results[0].workers));
    for (a, b) in back.results[0].workers.iter().zip(&new_run.results[0].workers) {
        let (a, b) = (a.lat.as_ref().unwrap(), b.lat.as_ref().unwrap());
        assert_eq!((a.ops, &a.hist64), (b.ops, &b.hist64));
        assert!((a.p50_us - b.p50_us).abs() < 1e-9 && (a.p999999_us - b.p999999_us).abs() < 1e-9);
    }
    assert_eq!(back.results[0].sys_cpu_pct, vec![Some(12.5), None]);
    assert_eq!((back.results[0].start_ms, back.results[0].end_ms), (Some(1000), Some(6000)));
    assert!((back.results[0].p50_us - new_run.results[0].p50_us).abs() < 1e-12);
}

#[test]
fn system_cpu_share_between_samples() {
    let a = SysTimes { idle: 1000, kernel: 1500, user: 500 };
    let b = SysTimes { idle: 1600, kernel: 2300, user: 700 };
    // 1000 units passed, 600 idle: 40% busy.
    assert!((busy_pct(a, b).unwrap() - 40.0).abs() < 1e-9);
    assert_eq!(busy_pct(a, a), None);
}

/// A /proc/stat as a Linux 5.15 kernel prints it (10 counters per line: user nice system idle iowait irq softirq steal
/// guest guest_nice, in USER_HZ ticks). Two CPUs; the other lines are not CPU lines and must not be read as one.
const PROC_STAT_A: &str = "cpu  300 20 100 1000 80 5 15 10 7 0\ncpu0 150 10 50 500 40 2 8 5 3 0\ncpu1 150 10 50 500 40 3 7 5 4 0\nintr 987654 12 0\nctxt 55555\nbtime 1700000000\n";
const PROC_STAT_B: &str = "cpu  400 20 160 1300 90 5 25 10 9 0\ncpu0 250 10 80 600 45 2 10 5 4 0\ncpu1 150 10 80 700 45 3 15 5 5 0\nintr 987999 12 0\n";

#[test]
fn proc_stat_total_line_maps_to_sys_times_the_way_the_windows_counters_do() {
    // user = user + nice; kernel (idle included, as GetSystemTimes reports it) = system + irq + softirq + idle; idle = idle + iowait.
    // Guest time is already inside user, so it is not added twice.
    let t = parse_proc_stat_times(PROC_STAT_A).expect("parses");
    assert_eq!(t.user, 320);
    assert_eq!(t.idle, 1080);
    assert_eq!(t.kernel, 100 + 5 + 15 + 1080);
}

#[test]
fn proc_stat_total_never_guesses() {
    assert_eq!(parse_proc_stat_times("cpu  1 2 3\n"), None, "fewer than four counters");
    assert_eq!(parse_proc_stat_times("cpu  1 x 3 4 5\n"), None, "a non-number must not shift the later fields");
    assert_eq!(parse_proc_stat_times("cpu0 1 2 3 4 5\nintr 9\n"), None, "a per-core line is not the total");
    assert_eq!(parse_proc_stat_times(""), None);
    assert_eq!(parse_proc_stat_times("cpu  1 2 3 4\n").map(|t| t.idle), Some(4), "old kernels with four counters still parse");
}

#[test]
fn proc_stat_per_core_lines_are_listed_by_cpu_number() {
    let c = parse_proc_stat_cores(PROC_STAT_A);
    assert_eq!(c.iter().map(|(n, _)| *n).collect::<Vec<_>>(), vec![0, 1]);
    assert_eq!(c[0].1.idle, 540);
    assert_eq!(c[1].1.user, 160);
    // A garbled core line is dropped; the others stay.
    let c = parse_proc_stat_cores("cpu  1 1 1 1\ncpu0 1 1 1 1\ncpu1 1 q 1 1\ncpu12 2 2 2 2\ncpux 1 1 1 1\n");
    assert_eq!(c.iter().map(|(n, _)| *n).collect::<Vec<_>>(), vec![0, 12]);
}

#[test]
fn per_core_busy_share_is_over_the_window_between_two_reads() {
    let a = parse_proc_stat_cores(PROC_STAT_A);
    let b = parse_proc_stat_cores(PROC_STAT_B);
    let p = busy_pct_per_core(&a, &b);
    assert_eq!(p.len(), 2);
    // cpu0: user +100, system +30, idle +100, iowait +5, irq/softirq +2: busy 132 of 237 units (idle 105).
    assert_eq!(p[0].0, 0);
    assert!((p[0].1.unwrap() - 132.0 * 100.0 / 237.0).abs() < 1e-9);
    // cpu1: user 0, system +30, softirq +8, idle +200, iowait +5: busy 38 of 243.
    assert!((p[1].1.unwrap() - 38.0 * 100.0 / 243.0).abs() < 1e-9);
    // The machine total over the same two reads agrees with the sum of its cores (same unit, same formula).
    let (ta, tb) = (parse_proc_stat_times(PROC_STAT_A).unwrap(), parse_proc_stat_times(PROC_STAT_B).unwrap());
    assert!((busy_pct(ta, tb).unwrap() - 170.0 * 100.0 / 480.0).abs() < 1e-9);
}

#[test]
fn per_core_busy_share_is_a_gap_not_zero_when_a_core_cannot_be_compared() {
    let a = parse_proc_stat_cores(PROC_STAT_A);
    // The same read twice: no time passed on any core.
    assert!(busy_pct_per_core(&a, &a).iter().all(|(_, v)| v.is_none()));
    // A core that appears only in the later read (hot-plugged) or whose counters went backwards has no value.
    let mut b = parse_proc_stat_cores(PROC_STAT_B);
    b.push((2, SysTimes { idle: 10, kernel: 10, user: 10 }));
    b[1].1.idle = 1;
    let p = busy_pct_per_core(&a, &b);
    assert_eq!(p.iter().map(|(n, _)| *n).collect::<Vec<_>>(), vec![0, 1, 2]);
    assert!(p[0].1.is_some());
    assert_eq!(p[1].1, None, "a counter that went backwards");
    assert_eq!(p[2].1, None, "no earlier read of this core");
}

#[test]
fn cpu_gate_takes_mapio_own_process_out_of_the_busy_share() {
    // 1000 units passed, 800 idle: the machine is 20% busy. MapIO itself used 150 of those 200 busy units, so the
    // other programs used 50 of 1000: 5%.
    let a = SysTimes { idle: 0, kernel: 0, user: 0 };
    let b = SysTimes { idle: 800, kernel: 1000, user: 0 };
    assert!((busy_pct(a, b).unwrap() - 20.0).abs() < 1e-9, "the whole machine");
    assert!((busy_pct_others(a, b, 0, 150).unwrap() - 5.0).abs() < 1e-9, "MapIO's own 150 units are taken out");
    // Own time can never be more than the busy share: the others' share stays at zero, never negative.
    assert_eq!(busy_pct_others(a, b, 0, 900).unwrap(), 0.0);
    // Own time that is all of a quiet machine's busy time: no other program is busy.
    assert_eq!(busy_pct_others(a, b, 10, 210).unwrap(), 0.0);
    assert_eq!(busy_pct_others(a, a, 5, 5), None, "no time passed, no sample");
}

#[test]
fn cpu_gate_median_ignores_one_spike_and_refuses_a_sustained_load() {
    // A single busy window in five is a spike: the median is the quiet level and the gate passes.
    let spike = [Some(4.0), Some(3.0), Some(60.0), Some(5.0), Some(4.0)];
    let d = QuietGateCfg::default();
    assert_eq!(quiet_cpu_verdict_with(&spike, &d).unwrap(), 4.0);
    // A sustained 15% is refused, and the reason names the median and the exclusion.
    let e = quiet_cpu_verdict_with(&[Some(15.0); 5], &d).unwrap_err();
    assert!(e.starts_with("CPU quiet gate failed") && e.contains("median 15.0% busy") && e.contains("own process excluded") && e.contains("requires <10.0%"), "{e}");
    // Two busy windows of five still leave a quiet median; the 10% limit itself refuses (requires <10%).
    assert!(quiet_cpu_verdict_with(&[Some(2.0), Some(12.0), Some(12.0), Some(3.0), Some(4.0)], &d).is_ok());
    assert!(quiet_cpu_verdict_with(&[Some(10.0); 5], &d).is_err());
    // A window in which the counters did not advance is not a pass.
    assert!(quiet_cpu_verdict_with(&[Some(1.0), None, Some(1.0), Some(1.0), Some(1.0)], &d).is_err());
    assert_eq!(crate::stats::median(&[1.0, 2.0]), Some(1.5));
    assert_eq!(crate::stats::median(&[]), None);
    assert_eq!(crate::stats::median(&[f64::NAN]), None);
}

#[test]
fn a_test_file_is_sized_exactly_as_set_with_no_app_floor_or_ceiling() {
    // The old code clamped every size to 64 MiB .. 1 TiB: a 2 TB whole-drive fill was cut to 1 TiB and a 32 MB test raised to 64 MB.
    assert_eq!(test_bytes(32), 32 << 20);
    assert_eq!(test_bytes(2_000_000), 2_000_000u64 << 20, "a 2 TB drive is not cut to 1 TiB");
    assert_eq!(test_bytes(u64::MAX), u64::MAX, "saturates instead of wrapping");
}

#[test]
fn a_created_test_file_of_zero_size_is_refused_but_an_existing_file_is_not_sized_by_it() {
    let created = BenchConfig { size_mb: 0, ..cfg(1, 0, false, None) };
    assert!(prepass_refusal(&created, false, "M:").is_some_and(|e| e.contains("size_mb")), "0 MB has no test to run");
    let existing = BenchConfig { size_mb: 0, target: Some(BenchTarget::ExistingFile { path: "x.bin".into(), contents_known_valid: true }), ..cfg(1, 0, false, None) };
    assert!(!prepass_refusal(&existing, false, "M:").is_some_and(|e| e.contains("size_mb")), "an existing file's size is its own");
}

#[test]
fn quiet_gate_thresholds_are_settings_seeded_by_the_defaults() {
    // The defaults are the old fixed limits: CPU under 10%, background disk under 10 MB/s and 200 IOPS, warn (no refusal).
    let d = QuietGateCfg::default();
    assert_eq!((d.cpu_max_pct, d.disk_max_mbps, d.disk_max_iops, d.refuse), (10.0, 10.0, 200.0, false));
    // A BenchConfig built with ..Default::default() carries the defaults, never zeros (a derived f64 default would be 0).
    assert_eq!(BenchConfig::default().quiet_gate, d);
    // Saved JSON without the block loads the defaults; a block loads what it names and the rest takes its default.
    let none: BenchConfig = serde_json::from_str(r#"{"size_mb":64,"secs":1,"tests":[],"label":"x"}"#).unwrap();
    assert_eq!(none.quiet_gate, d);
    let some: BenchConfig = serde_json::from_str(r#"{"size_mb":64,"secs":1,"tests":[],"label":"x","quiet_gate":{"refuse":true,"cpu_max_pct":25.0}}"#).unwrap();
    assert!(some.quiet_gate.refuse);
    assert_eq!((some.quiet_gate.cpu_max_pct, some.quiet_gate.disk_max_mbps, some.quiet_gate.disk_max_iops), (25.0, 10.0, 200.0));
}

#[test]
fn quiet_thresholds_move_the_pass_line_they_are_given() {
    let loud = QuietGateCfg { cpu_max_pct: 25.0, disk_max_mbps: 25.0, disk_max_iops: 1000.0, ..QuietGateCfg::default() };
    assert!(quiet_sample_ok_with(Some(20.0), &loud));
    assert!(!quiet_sample_ok_with(Some(25.0), &loud), "the limit itself fails, as before (<limit)");
    assert!(quiet_cpu_verdict_with(&[Some(15.0); 5], &loud).is_ok());
    assert!(quiet_cpu_verdict_with(&[Some(25.0); 5], &loud).is_err());
    // 5 MB in 0.3 s is 16.7 MB/s: over the default 10 MB/s, under a 25 MB/s setting.
    assert!(!quiet_disk_ok_with(5_000_000, 10, 0.3, &QuietGateCfg::default()));
    assert!(quiet_disk_ok_with(5_000_000, 10, 0.3, &loud));
    assert!(!quiet_disk_ok_with(100_000, 400, 0.3, &loud), "IOPS over the setting fail");
    assert!(!quiet_disk_ok_with(0, 0, 0.0, &loud));
}

#[test]
fn a_quiet_check_that_could_not_read_a_counter_is_not_a_pass() {
    let g = QuietGateCfg::default();
    let calm = [Some(1.0); 5];
    // CPU calm, disk counters missing: never "passed", and never "the machine was busy" either.
    let why = quiet_measured(&calm, None, &g).unwrap_err();
    assert!(why.contains("Disk quiet gate unavailable") && why.contains("not verified"), "{why}");
    assert!(matches!(quiet_outcome(Err(why.clone()), &g), Ok(QuietVerdict::Unchecked(_))));
    let strict = QuietGateCfg { refuse: true, ..QuietGateCfg::default() };
    assert_eq!(quiet_outcome(Err(why.clone()), &strict), Err(why));
    // The CPU counters missing read the same way; a busy CPU stays "not quiet" whatever the disk counters say.
    let cpu = quiet_measured(&[None; 5], Some(0.1), &g).unwrap_err();
    assert!(matches!(quiet_outcome(Err(cpu), &g), Ok(QuietVerdict::Unchecked(_))));
    let busy = quiet_measured(&[Some(60.0); 5], None, &g).unwrap_err();
    assert!(matches!(quiet_outcome(Err(busy), &g), Ok(QuietVerdict::NotQuiet(_))));
    assert!(quiet_measured(&calm, Some(0.1), &g).unwrap().starts_with("passed"));
}

#[test]
fn a_test_that_completed_no_io_has_no_iops_and_is_flagged() {
    let s = spec("none");
    let r = build_result(PassInput { bins: vec![0; 10], el: 1.0, ..input(&s, vec![wout(0, 0.0, 0.0, Some(0.0))], "batch") });
    assert_eq!(r.iops, 0.0, "no completed request is never shown as one");
    assert!(r.flags.iter().any(|f| f == "no_io_completed"), "{:?}", r.flags);
    let some = build_result(PassInput { bins: vec![4096; 10], el: 1.0, ..input(&s, vec![wout(10, 1.0, 0.0, Some(1.0))], "batch") });
    assert!(!some.flags.iter().any(|f| f == "no_io_completed"));
    // One empty pass beside a measured one: the row has a result, and its spread says the passes differ.
    let row = combine_passes(None, vec![r.clone(), some]).unwrap();
    assert!(row.ops_r + row.ops_w > 0 && !row.flags.iter().any(|f| f == "no_io_completed"), "{:?}", row.flags);
    let none = combine_passes(None, vec![r.clone(), r]).unwrap();
    assert!(none.flags.iter().any(|f| f == "no_io_completed"));
}

#[test]
fn a_failed_quiet_gate_warns_by_default_and_refuses_only_when_asked() {
    let fail = "CPU quiet gate failed (median 15.0% busy)".to_string();
    // Default: the run goes on and the non-quiet condition is the verdict's reason, for the run record.
    assert_eq!(quiet_outcome(Err(fail.clone()), &QuietGateCfg::default()), Ok(QuietVerdict::NotQuiet(fail.clone())));
    // Opt-in refusal: the same failure refuses before any test.
    let strict = QuietGateCfg { refuse: true, ..QuietGateCfg::default() };
    assert_eq!(quiet_outcome(Err(fail.clone()), &strict), Err(fail.clone()));
    // A passed gate is quiet under either setting.
    assert_eq!(quiet_outcome(Ok("passed".into()), &strict), Ok(QuietVerdict::Quiet("passed".into())));
    // The user's stop is never a verdict, warn or not.
    assert_eq!(quiet_outcome(Err("stopped".into()), &QuietGateCfg::default()), Err("stopped".into()));
}

#[test]
fn a_quiet_gate_refusal_is_a_refused_status_with_a_refusal_exit_code() {
    let status = quiet_refusal_status("CPU quiet gate failed (median 15.0% busy)");
    assert!(status.starts_with("refused: CPU quiet gate failed"), "{status}");
    assert_eq!(cli_exit_code(&status, false), 3, "a refused run exits non-zero");
    assert_eq!(cli_exit_code("completed", false), 0);
    assert_eq!(cli_exit_code("failed", false), 1);
    assert_eq!(cli_exit_code("stopped", false), 1);
    assert_eq!(cli_exit_code("completed", true), 1, "a disk left offline is never 0");
}

#[test]
fn placement_counts_migrations_and_distinct_cpus() {
    let mut p = Placement::default();
    for n in [3u8, 3, 5, 3, 3, 7] {
        p.seen(Cpu { group: 0, number: n });
    }
    assert_eq!(p.migrations, 3);
    assert_eq!(p.last, Some(Cpu { group: 0, number: 7 }));
    assert_eq!(p.cpus.iter().map(|c| c.number).collect::<Vec<_>>(), vec![3, 5, 7]);
    assert_eq!(serde_json::to_value(Cpu { group: 1, number: 9 }).unwrap(), serde_json::json!("1:9"));
}

/// One RelationProcessorCore record (fixture) with the given group masks.
#[cfg(windows)]
fn core_record(groups: &[(u64, u16)]) -> Vec<u8> {
    let size = SLPI_PROCESSOR + PR_GROUP_MASK + groups.len() * GA_SIZE;
    let mut b = vec![0u8; size];
    b[SLPI_RELATIONSHIP..4].copy_from_slice(&RELATION_PROCESSOR_CORE.to_le_bytes());
    b[SLPI_SIZE..8].copy_from_slice(&(size as u32).to_le_bytes());
    b[SLPI_PROCESSOR + PR_GROUP_COUNT..SLPI_PROCESSOR + PR_GROUP_COUNT + 2].copy_from_slice(&(groups.len() as u16).to_le_bytes());
    for (i, (mask, group)) in groups.iter().enumerate() {
        let ga = SLPI_PROCESSOR + PR_GROUP_MASK + i * GA_SIZE;
        b[ga..ga + GA_GROUP].copy_from_slice(&mask.to_le_bytes()[..GA_GROUP]);
        b[ga + GA_GROUP..ga + GA_GROUP + 2].copy_from_slice(&group.to_le_bytes());
    }
    b
}

#[cfg(windows)]
#[test]
fn topology_record_layout() {
    // winnt.h (SDK 10.0.26100.0) through the windows crate's metadata-generated types.
    use std::mem::{offset_of, size_of};
    use windows::Win32::System::SystemInformation::{GROUP_AFFINITY, PROCESSOR_RELATIONSHIP, SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX};
    assert_eq!(offset_of!(SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX, Relationship), SLPI_RELATIONSHIP);
    assert_eq!(offset_of!(SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX, Size), SLPI_SIZE);
    assert_eq!(offset_of!(SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX, Anonymous), SLPI_PROCESSOR);
    assert_eq!(offset_of!(PROCESSOR_RELATIONSHIP, GroupCount), PR_GROUP_COUNT);
    assert_eq!(offset_of!(PROCESSOR_RELATIONSHIP, GroupMask), PR_GROUP_MASK);
    assert_eq!(size_of::<GROUP_AFFINITY>(), GA_SIZE);
    assert_eq!(offset_of!(GROUP_AFFINITY, Group), GA_GROUP);
    #[cfg(target_pointer_width = "64")]
    assert_eq!((size_of::<GROUP_AFFINITY>(), offset_of!(GROUP_AFFINITY, Group)), (16, 8));
    #[cfg(target_pointer_width = "32")]
    assert_eq!((size_of::<GROUP_AFFINITY>(), offset_of!(GROUP_AFFINITY, Group)), (12, 4));
}

#[cfg(windows)]
#[test]
fn processor_layout_parsing_is_bounds_checked() {
    // Two SMT cores in group 0 (CPUs 0+1, 2+3), one record of another kind (skipped), one core in group 1.
    let mut buf = core_record(&[(0b0011, 0)]);
    let mut other = vec![0u8; 16];
    other[0..4].copy_from_slice(&2u32.to_le_bytes());
    other[4..8].copy_from_slice(&16u32.to_le_bytes());
    buf.extend(&other);
    buf.extend(core_record(&[(0b1100, 0)]));
    buf.extend(core_record(&[(0b0001, 1)]));
    let t = parse_cores(&buf).unwrap();
    let c = |g: u16, n: u8| Cpu { group: g, number: n };
    assert_eq!(t.cores, vec![vec![c(0, 0), c(0, 1)], vec![c(0, 2), c(0, 3)], vec![c(1, 0)]]);
    // Hostile input: cut short, a size past the end, a zero size, a group count that does not fit.
    assert!(parse_cores(&buf[..buf.len() - 3]).is_err());
    let mut long = core_record(&[(1, 0)]);
    long[SLPI_SIZE..8].copy_from_slice(&999u32.to_le_bytes());
    assert!(parse_cores(&long).is_err());
    let mut zero = core_record(&[(1, 0)]);
    zero[SLPI_SIZE..8].copy_from_slice(&0u32.to_le_bytes());
    assert!(parse_cores(&zero).is_err());
    let mut many = core_record(&[(1, 0)]);
    many[SLPI_PROCESSOR + PR_GROUP_COUNT] = 9;
    assert!(parse_cores(&many).is_err());
    assert_eq!(parse_cores(&[]).unwrap(), Topology::default());
}

#[test]
fn affinity_plans() {
    let c = |n: u8| Cpu { group: 0, number: n };
    let t = Topology { l3: vec![], cores: vec![vec![c(0), c(1)], vec![c(2), c(3)], vec![c(4), c(5)]], ..Default::default() };
    let rr = affinity_plan(Affinity::RoundRobin, 8, &t, 0).unwrap();
    assert_eq!(rr.iter().map(|p| p.unwrap().number).collect::<Vec<_>>(), vec![0, 1, 2, 3, 4, 5, 0, 1], "worker i on CPU i mod n");
    let sp = affinity_plan(Affinity::SpreadCores, 5, &t, 0).unwrap();
    assert_eq!(sp.iter().map(|p| p.unwrap().number).collect::<Vec<_>>(), vec![0, 2, 4, 1, 3], "one per core first");
    assert_eq!(affinity_plan(Affinity::None, 3, &t, 0).unwrap(), vec![None, None, None]);
    assert!(affinity_plan(Affinity::RoundRobin, 2, &Topology::default(), 0).is_err());
    // Two groups: group 0 first.
    let g = Topology { l3: vec![], cores: vec![vec![Cpu { group: 1, number: 0 }], vec![c(0)]], ..Default::default() };
    assert_eq!(affinity_plan(Affinity::RoundRobin, 2, &g, 0).unwrap(), vec![Some(c(0)), Some(Cpu { group: 1, number: 0 })]);
}

#[cfg(windows)]
#[test]
fn pinning_a_spawned_thread_puts_it_on_that_cpu() {
    // Only a thread spawned here is pinned; the test runner's threads are left alone. No I/O.
    let t = parse_cores(&sys::core_records().unwrap()).unwrap();
    let plan = affinity_plan(Affinity::RoundRobin, 2, &t, 0).unwrap();
    let target = plan[1].unwrap();
    let seen = std::thread::spawn(move || {
        sys::pin_current_thread(target).unwrap();
        std::thread::yield_now();
        (sys::current_cpu(sys::current_group()), sys::thread_times().is_some())
    })
    .join()
    .unwrap();
    assert_eq!(seen.0, target);
    assert!(seen.1, "GetThreadTimes works");
    assert!(sys::system_times().is_some());
    assert!(sys::pin_current_thread(Cpu { group: 0, number: 200 }).is_err(), "outside any mask: refused, nothing pinned");
}

#[cfg(unix)]
#[test]
fn linux_pinning_a_spawned_thread_sets_a_one_cpu_kernel_mask() {
    // The kernel's own mask is read back (sched_getaffinity), not MapIO's record of what it asked for. Only a thread
    // spawned here is pinned; the test runner's threads are left alone. No I/O.
    let t = read_topology().unwrap();
    let plan = affinity_plan(Affinity::RoundRobin, 2, &t, 0).unwrap();
    let target = plan[1].unwrap();
    let mask: Vec<usize> = std::thread::spawn(move || {
        sys::pin_current_thread(target).unwrap();
        // SAFETY: cpu_set_t is plain data; sched_getaffinity writes at most size_of::<cpu_set_t>() bytes into it.
        let mut set: libc::cpu_set_t = unsafe { std::mem::zeroed() };
        let rc = unsafe { libc::sched_getaffinity(0, std::mem::size_of::<libc::cpu_set_t>(), &mut set) };
        assert_eq!(rc, 0, "sched_getaffinity failed");
        (0..libc::CPU_SETSIZE as usize).filter(|&i| unsafe { libc::CPU_ISSET(i, &set) }).collect()
    })
    .join()
    .unwrap();
    assert_eq!(mask, vec![linux_cpu_id(target) as usize], "the kernel mask is exactly the planned CPU");
}

#[cfg(unix)]
#[test]
fn linux_open_hint_is_random_access_only_in_mapio_mode() {
    // Windows sets FILE_FLAG_RANDOM_ACCESS in MapIO's mode and nothing in DiskSpd's (-S without -fr). Linux maps the
    // same switch to posix_fadvise(POSIX_FADV_RANDOM), so the open path applies what this returns.
    assert_eq!(sys::random_access_advice(true), Some(libc::POSIX_FADV_RANDOM));
    assert_eq!(sys::random_access_advice(false), None, "DiskSpd's mode sends no hint");
}

#[test]
fn cycles_switch_is_refused_where_the_os_has_no_thread_cycle_counter() {
    // Where the platform has no thread cycle counter (not Windows, not x86_64 Linux), `cycles` would record nothing: refused with the reason, not run.
    let on = Tuning { cycles: true, ..Tuning::default() };
    assert!(spec::cycles_refusal(&on, false).is_some_and(|m| m.contains("QueryThreadCycleTime")), "refused with its reason");
    assert!(spec::cycles_refusal(&on, true).is_none(), "accepted where the counter exists");
    assert!(spec::cycles_refusal(&Tuning::default(), false).is_none(), "off by default: nothing to refuse");
}

#[test]
fn the_engine_setting_defaults_to_the_file_engine_and_reads_passthrough() {
    let old: Tuning = serde_json::from_str(r#"{"loop_mode":"batch"}"#).unwrap();
    assert_eq!(old.engine, Engine::Native, "a record saved before the setting runs the file engine");
    let pt: Tuning = serde_json::from_str(r#"{"engine":"passthrough"}"#).unwrap();
    assert_eq!(pt.engine, Engine::Passthrough);
    assert_eq!(serde_json::to_value(pt).unwrap()["engine"], "passthrough", "the run record keeps the setting");
    assert!(spec::is_default_tuning(&Tuning::default()));
    assert!(!spec::is_default_tuning(&pt), "a passthrough run saves its tuning");
}

#[test]
fn passthrough_is_refused_before_any_io_on_anything_but_a_raw_uncached_target() {
    let pt = Tuning { engine: Engine::Passthrough, ..Tuning::default() };
    let d = Tuning::default();
    assert!(spec::passthrough_run_refusal(&d, false, true, false).is_none(), "the file engine is not judged here");
    assert!(spec::passthrough_run_refusal(&pt, false, false, true).is_some_and(|m| m.contains("raw")), "a test file is refused");
    assert!(spec::passthrough_run_refusal(&pt, true, true, true).is_some_and(|m| m.contains("SPRandom")), "preconditioning is refused");
    assert!(spec::passthrough_run_refusal(&pt, true, false, false).is_some_and(|m| m.contains("cache")), "a cached run is refused");
    assert!(spec::passthrough_run_refusal(&pt, true, false, true).is_none(), "a raw, uncached run is accepted");
}

/// The run refuses a passthrough config before the raw device is looked up (disk 4,000,000 does not exist, so a lookup
/// would fail with a different reason) and moves no bytes.
#[test]
fn a_run_refuses_passthrough_before_the_device_is_looked_up() {
    let events = Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured = events.clone();
    let pt = Tuning { engine: Engine::Passthrough, ..Tuning::default() };
    let config = BenchConfig { target: Some(BenchTarget::Physical { disk_number: 4_000_000, serial: "none".into() }), sprandom: true, tuning: pt, ..cfg(1, 0, false, None) };
    run(config, Arc::new(AtomicBool::new(false)), move |event| captured.lock().unwrap().push(event));
    let events = outcomes(&events);
    assert!(matches!(&events[..], [BenchEvent::Failed { error, run }] if error.contains("SPRandom") && run.total_bytes_w == 0 && run.total_bytes_r == 0), "{events:?}");
    let events2 = Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured2 = events2.clone();
    let row = TestSpec { name: "w".into(), bs: 4096, qd: 4, threads: 1, read_pct: 0, flush: true, ..TestSpec::default() };
    let config = BenchConfig { target: Some(BenchTarget::Physical { disk_number: 4_000_000, serial: "none".into() }), tests: vec![row], write_through: false, tuning: pt, ..cfg(1, 0, false, None) };
    run(config, Arc::new(AtomicBool::new(false)), move |event| captured2.lock().unwrap().push(event));
    let events2 = outcomes(&events2);
    assert!(matches!(&events2[..], [BenchEvent::Failed { error, .. }] if error.contains("flush")), "a row refusal also comes first: {events2:?}");
}

#[test]
fn passthrough_rows_refuse_the_blocking_path_flushes_and_write_through_writes() {
    let pt = Tuning { engine: Engine::Passthrough, ..Tuning::default() };
    let rd = TestSpec { name: "r".into(), bs: 4096, qd: 4, threads: 1, read_pct: 100, ..TestSpec::default() };
    let wr = TestSpec { read_pct: 0, ..rd.clone() };
    assert!(spec::passthrough_row_refusal(&pt, &rd, false, true).is_none(), "a read row ignores write-through");
    assert!(spec::passthrough_row_refusal(&pt, &wr, false, false).is_none(), "a write row without write-through runs");
    assert!(spec::passthrough_row_refusal(&pt, &wr, false, true).is_some_and(|m| m.contains("write-through")), "no FUA is sent, so write-through is refused");
    let q1 = TestSpec { qd: 1, ..rd.clone() };
    assert!(spec::passthrough_row_refusal(&pt, &q1, true, false).is_some_and(|m| m.contains("blocking")), "sync Q1 does not use the engine");
    assert!(spec::passthrough_row_refusal(&pt, &q1, false, false).is_none(), "QD1 on the completion loop runs");
    let fl = TestSpec { flush: true, ..wr.clone() };
    assert!(spec::passthrough_row_refusal(&pt, &fl, false, false).is_some_and(|m| m.contains("flush")));
    let fs = TestSpec { fsync_every: Some(4), ..wr.clone() };
    assert!(spec::passthrough_row_refusal(&pt, &fs, false, false).is_some_and(|m| m.contains("flush")));
    assert!(spec::passthrough_row_refusal(&Tuning::default(), &fl, true, true).is_none(), "the file engine is not judged here");
}

#[test]
fn cycles_run_is_refused_when_the_counter_cannot_be_read_before_the_workers_start() {
    // The platform can have a counter and still fail to read it (a failed TSC calibration, or the thread CPU clock). That
    // must refuse the run up front with a reason, not let it finish with cycles switched on and no cycle counts.
    assert!(spec::cycles_probe(|| Some(1_000_000)).is_ok(), "a readable counter is accepted");
    assert!(spec::cycles_probe(|| None).is_err_and(|m| m.contains("cycle counter")), "an unreadable counter is refused with its reason");
}

#[test]
fn sync_path_only_for_one_request_with_the_option() {
    assert!(use_sync(true, 1));
    assert!(!use_sync(true, 2));
    assert!(!use_sync(false, 1));
}

#[test]
fn sync_open_has_the_same_identity_check() {
    let Some(base) = crate::bench::scratch_dir("mapio-sync-test") else { return };
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir(&base).unwrap();
    let file = base.join("mapio-bench.tmp");
    let result = std::panic::catch_unwind(|| {
        let (f, id) = sys::create_new(&file, false, false).unwrap();
        sys::write_at(&f, &[9u8; 4096], 0).unwrap();
        drop(f);
        let s = sys::open_sync(&file, true, false, false, id).expect("same file opens");
        let mut buf = vec![0u8; 4096];
        assert_eq!(sys::read_at(&s, &mut buf, 0).unwrap(), 4096);
        assert!(buf.iter().all(|b| *b == 9));
        drop(s);
        // Linux reuses a freed inode number at once; keep the old inode alive so the replacement is a different file.
        #[cfg(unix)]
        let _keep_old_inode = std::fs::File::open(&file).unwrap();
        std::fs::remove_file(&file).unwrap();
        std::fs::write(&file, [1u8; 4096]).unwrap();
        assert!(sys::open_sync(&file, false, false, false, id).is_err(), "replaced file refused");
    });
    let _ = std::fs::remove_dir_all(&base);
    assert!(result.is_ok());
}

#[test]
fn unique_pattern_tags_every_4k_unit() {
    let mut a = vec![0xAAu8; 3 * 4096];
    let mut b = a.clone();
    tag_block(&mut a, 3, 10, 8192);
    tag_block(&mut b, 3, 11, 8192);
    assert_ne!(a[..16], b[..16], "another write, another tag");
    let units: std::collections::HashSet<Vec<u8>> = a.chunks(4096).chain(b.chunks(4096)).map(|c| c.to_vec()).collect();
    assert_eq!(units.len(), 6, "no two 4 KiB units alike");
    assert_eq!(u64::from_le_bytes(a[4096 + 8..4096 + 16].try_into().unwrap()), 8192 + 4096, "unit offset in the tag");
    let mut small = vec![0u8; 512];
    tag_block(&mut small, 0, 1, 0);
    assert_eq!(small[0], 1);
    assert!(check_pattern("cdm_z").is_ok() && check_pattern("unique").is_ok() && check_pattern("random").is_ok());
    assert!(check_pattern("Random").is_err() && check_pattern("").is_err());
}

#[test]
fn unknown_pattern_or_missing_layout_is_refused_before_io() {
    let bad = refused_record(BenchConfig { pattern: "dedupe".into(), ..cfg(1, 300, false, None) });
    assert_eq!(bad.status, "failed");
    let ok_cfg: BenchConfig = serde_json::from_str(r#"{"drive":"M:","size_mb":64,"secs":5,"tests":[],"label":"x"}"#).unwrap();
    assert_eq!((ok_cfg.affinity, ok_cfg.per_entry_stamp, ok_cfg.sync_q1, ok_cfg.seed), (Affinity::Auto, false, false, None), "app JSON without the new keys keeps the defaults (affinity auto)");
    assert!(serde_json::from_str::<BenchConfig>(r#"{"drive":"M:","size_mb":64,"secs":5,"tests":[],"label":"x","affinity":"all"}"#).is_err(), "an unknown affinity is refused");
    let rr: BenchConfig = serde_json::from_str(r#"{"drive":"M:","size_mb":64,"secs":5,"tests":[],"label":"x","affinity":"round_robin"}"#).unwrap();
    assert_eq!(rr.affinity, Affinity::RoundRobin);
}

#[test]
fn offsets_by_multiply_high_and_reproducible_seeds() {
    assert_eq!(below(0, 10), 0);
    assert_eq!(below(u64::MAX, 10), 9);
    let mut counts = [0u32; 7];
    let mut x = Xor(7);
    for _ in 0..70_000 {
        let v = below(x.next(), 7);
        assert!(v < 7);
        counts[v as usize] += 1;
    }
    assert!(counts.iter().all(|c| (9_500..10_500).contains(c)), "{counts:?}");
    assert_eq!(mix_seed(5, 1, 2), mix_seed(5, 1, 2));
    assert_ne!(mix_seed(5, 1, 2), mix_seed(5, 1, 3), "every pass its own offsets");
    assert_ne!(mix_seed(5, 1, 2), mix_seed(5, 2, 2));
    assert_ne!(mix_seed(0, 0, 0), 0);
}

#[test]
fn littles_law_counts_only_the_measured_window() {
    // Measured window 1 s .. 2 s (ns after base).
    let (w0, w1) = (1_000_000_000u64, 2_000_000_000u64);
    assert_eq!(overlap_us(1_500_000_000, 1_600_000_000, w0, w1), 100_000.0);
    assert_eq!(overlap_us(900_000_000, 1_100_000_000, w0, w1), 100_000.0, "straddles the start: only its overlap");
    assert_eq!(overlap_us(1_900_000_000, 5_000_000_000, w0, w1), 100_000.0, "stalls across the stop: only its overlap");
    assert_eq!(overlap_us(2_100_000_000, 2_200_000_000, w0, w1), 0.0, "drained after the stop");
    assert_eq!(overlap_us(1_000, 2_000, w0, u64::MAX), 0.0);
    // One request in flight all the time, the last one stalled from 1.9 s to 5 s: exactly 1 outstanding.
    let bins = Bins::new();
    let mut a = WorkerAcc::new();
    for k in 0..9u64 {
        let st = w0 + k * 100_000_000;
        a.record(k as usize, 100_000.0, None, overlap_us(st, st + 100_000_000, w0, w1), true, 4096, &bins);
    }
    a.record(50, 3_100_000.0, None, overlap_us(1_900_000_000, 5_000_000_000, w0, w1), true, 4096, &bins);
    assert!((a.busy_us / 1e6 / 1.0 - 1.0).abs() < 1e-9);
    assert!(a.sum_us / 1e6 > 3.9, "the plain latency sum would claim about 4 outstanding");
}

#[test]
fn a_starved_worker_is_flagged_and_the_flag_survives_folding() {
    let s = q16t2();
    // Total 28.9 of 32 (not host-limited), but worker 1 holds 13.0 of its 16.
    let r = build_result(input(&s, vec![wout(100_000, 15.9e6, 0.0, Some(40.0)), wout(100_000, 13.0e6, 0.0, Some(40.04))], "batch"));
    assert!(r.flags.iter().any(|f| f == FLAG_WORKER_HOST_LIMITED));
    assert!(!r.flags.iter().any(|f| f == FLAG_HOST_LIMITED));
    // Full worker list is always kept alongside worker_brief and the flag.
    let c = run_passes(plan(false, 1, 0), seq(vec![r]), |_| {}, || false).unwrap();
    assert_eq!(c.workers.len(), 2);
    assert!(c.flags.iter().any(|f| f == FLAG_WORKER_HOST_LIMITED));
    assert_eq!(c.worker_brief, vec![WorkerBrief { pinned: None, cpu_pct: Some(40.0), qd_device: Some(15.9) }, WorkerBrief { pinned: None, cpu_pct: Some(40.0), qd_device: Some(13.0) }]);
    let v = serde_json::to_value(&c).unwrap();
    assert_eq!(v["workers"].as_array().map(Vec::len), Some(2));
    assert_eq!(v["worker_brief"][1], serde_json::json!({"cpu_pct": 40.0, "qd_device": 13.0}));
}

#[test]
fn series_partial_width_only_while_bins_last() {
    let (s, tail, last) = build_series(&[10, 20, 30], 0.55);
    assert_eq!((s.len(), tail, last), (3, 0, None), "the bins ran out before the time: no partial width");
    let (s2, tail2, last2) = build_series(&[10, 20, 30], 0.25);
    assert_eq!((s2.len(), tail2, last2), (2, 30, Some(50)));
}

#[test]
fn short_windows_do_not_claim_a_perfect_stall_score() {
    let s = spec("short window");
    let r = build_result(PassInput { bins: vec![0; 30], el: 3.0, ..input(&s, vec![wout(100, 0.01e6, 0.0, Some(5.0))], "batch") });
    assert_eq!(r.slowest_pct, None);
    assert!(serde_json::to_value(&r).unwrap()["slowest_pct"].is_null());
    assert!(!needs_retest(&s, &r, true));
    let d = QuietGateCfg::default();
    assert!(!quiet_sample_ok_with(None, &d)); assert!(!quiet_sample_ok_with(Some(10.0), &d));
    assert!(!quiet_sample_ok_with(Some(f64::NAN), &d)); assert!(quiet_sample_ok_with(Some(9.0), &d));
    assert!(quiet_disk_ok_with(0, 0, 0.3, &d));
    assert!(quiet_disk_ok_with(1_000_000, 10, 0.3, &d));
    assert!(!quiet_disk_ok_with(5_000_000, 10, 0.3, &d), ">= 10 MB/s background disk I/O fails quiet gate");
    assert!(!quiet_disk_ok_with(100_000, 100, 0.3, &d), ">= 200 IOPS background disk I/O fails quiet gate");
    assert!(!quiet_disk_ok_with(0, 0, 0.0, &d));
}

#[cfg(windows)]
#[test]
#[ignore = "writes only to an explicitly verified R: or M: RAM disk; never a real disk"]
fn ram_disk_window_accounting() {
    let root = bench_env("MAPIO_BENCH_RAM_ROOT").expect("verified RAM root required");
    assert!(matches!(root.as_str(), "R:" | "M:"));
    let dir = sys::test_dir(&root, &format!("{}-{}", std::process::id(), now_ms()));
    sys::create_private_dir(&dir).unwrap();
    let path = dir.join("mapio-bench.tmp");
    let mut folder = TestFolder { dir: dir.clone(), file: path.clone(), guard: Some(sys::DirGuard::open(&dir).unwrap()) };
    let stop = Arc::new(AtomicBool::new(false));
    let traffic = Arc::new(std::sync::Mutex::new(Traffic::default()));
    let mut opts = Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, unbuffered: true, write_through: true, pattern: "random".into(), ident: None, physical: None, raw_edge: 0, volumes_checked: false, error_log: None, existing: false, affinity: Affinity::None, affinity_start: 0, affinity_list: vec![], topology: None, per_entry_stamp: false, sync_q1: false, tuning: Tuning::default(), buffers: BufPlan::default() };
    let size = 64 << 20;
    opts.ident = Some(prepare(&path, size, &opts, 42, &stop, &traffic, &|_| {}).unwrap());
    for (lookaside, sync) in [(false, false), (true, false), (false, true)] {
        opts.tuning.loop_mode = if lookaside { LoopMode::Lookaside } else { LoopMode::default() };
        opts.sync_q1 = sync;
        let s = TestSpec { name: "slow deep write accounting".into(), bs: 1 << 20, qd: if sync { 1 } else { 32 }, threads: 1, seq: true, read_pct: 0, secs: Some(1), think_us: Some(5000), ..Default::default() };
        let r = run_test(&path, size, 1, &s, &opts, 42, &stop, &traffic, None, |_,_,_| {}).unwrap();
        assert!(r.bytes_w > 0);
        assert!((r.bytes_w as f64 - r.mbps * r.secs).abs() <= s.bs as f64);
        assert!(r.traffic_w >= r.bytes_w);
        assert_eq!(r.ops_w * s.bs, r.bytes_w);
        assert_eq!(r.hist.iter().sum::<u64>(), r.ops_w);
        assert!(r.submit_lat_avg_us.is_some() && !r.submit_hist.is_empty());
        println!("RAM_ACCOUNTING engine={:?} bytes={} mbps_times_secs={} secs={} traffic={} slowest={:?}", r.engine, r.bytes_w, r.mbps * r.secs, r.secs, r.traffic_w, r.slowest_pct);
    }
    // F-6: QD4 paced at 100 IOPS (10 ms interval) must reap completions without sleeping in the reaper.
    opts.tuning.loop_mode = LoopMode::default();
    opts.sync_q1 = false;
    let paced = TestSpec { name: "qd4 paced no sleep inflation".into(), bs: 4096, qd: 4, threads: 1, seq: false, read_pct: 100, secs: Some(1), rate_iops: Some(100), ..Default::default() };
    let rp = run_test(&path, size, 1, &paced, &opts, 42, &stop, &traffic, None, |_,_,_| {}).unwrap();
    assert!(rp.submit_lat_avg_us.is_some_and(|v| v < 5_000.0), "QD4 paced submit latency must not include 10 ms pacing sleep, got {:?}", rp.submit_lat_avg_us);
    folder.cleanup();
    assert!(!dir.exists());
}

/// Runs the real worker loops (async, sync_q1, cdm_z, unique, round_robin, flush) for 1 s each on a 64 MiB file in
/// the temp folder (TEMP, set to the configured temporary folder), the same place the guard tests use.
/// Not a drive benchmark: a regular file, removed at the end.
#[test]
fn engine_loops_on_a_temp_file() {
    let Some(dir) = crate::bench::scratch_dir("mapio-engine-test") else { return };
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    let file = dir.join("mapio-bench.tmp");
    let mut folder = TestFolder { dir: dir.clone(), file: file.clone(), guard: Some(sys::DirGuard::open(&dir).unwrap()) };
    let size = 64u64 << 20;
    let stop = Arc::new(AtomicBool::new(false));
    let traffic = Arc::new(std::sync::Mutex::new(Traffic::default()));
    let topo = read_topology().ok().map(Arc::new);
    let base = Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, unbuffered: true, write_through: false, pattern: "unique".into(), ident: None, physical: None, raw_edge: 0, volumes_checked: false, error_log: None, existing: false, affinity: Affinity::None, affinity_start: 0, affinity_list: Vec::new(), topology: topo, per_entry_stamp: false, sync_q1: false, tuning: Tuning::default(), buffers: BufPlan::default() };
    if crate::bench::trim_prealloc::prealloc_refusal(&Tuning { prealloc: true, ..Tuning::default() }).is_some() {
        eprintln!("NOTE: SeManageVolumePrivilege is not held here; the preallocation fill check is covered by trim_prealloc tests");
    } else {
        // Tuning "prealloc": the file is allocated first, then filled; same length, every byte written.
        let pre = dir.join("mapio-bench-pre.tmp");
        let small = 8u64 << 20;
        prepare(&pre, small, &Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, tuning: Tuning { prealloc: true, ..Tuning::default() }, ..base.clone() }, 42, &stop, &traffic, &|_| {}).unwrap();
        assert_eq!(std::fs::metadata(&pre).unwrap().len(), small);
        let data = std::fs::read(&pre).unwrap();
        assert_eq!(data.chunks(4096).collect::<std::collections::HashSet<_>>().len(), data.len() / 4096, "prealloc keeps the unique fill");
        let f = std::fs::File::open(&pre).unwrap();
        #[cfg(windows)]
        assert!(sys::extent_count(&f).is_some_and(|n| n >= 1), "an 8 MiB file has clusters of its own");
        drop(f);
        std::fs::remove_file(&pre).unwrap();
    }
    let id = prepare(&file, size, &base, 42, &stop, &traffic, &|_| {}).unwrap();
    {
        // The "unique" fill: no two 4 KiB units alike.
        let data = std::fs::read(&file).unwrap();
        let units: std::collections::HashSet<&[u8]> = data.chunks(4096).collect();
        assert_eq!(units.len(), data.len() / 4096);
    }
    let base = Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, ident: Some(id), pattern: "random".into(), ..base };
    let t = |name: &str, qd: u32, threads: u32, read_pct: u32| TestSpec { qd, threads, read_pct, secs: Some(1), ..spec(name) };
    let cases: Vec<(TestSpec, Opts, &str)> = vec![
        (t("async mixed Q4 T2", 4, 2, 50), base.clone(), "batch"),
        (t("sync_q1 mixed", 1, 1, 50), Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, sync_q1: true, ..base.clone() }, "sync"),
        (t("cdm_z write Q4", 4, 1, 0), Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, pattern: "cdm_z".into(), ..base.clone() }, "batch"),
        (t("unique write Q4", 4, 1, 0), Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, pattern: "unique".into(), ..base.clone() }, "batch"),
        (t("round_robin read Q2 T2", 2, 2, 100), Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, affinity: Affinity::RoundRobin, ..base.clone() }, "batch"),
        (TestSpec { flush: true, ..t("flush write Q1", 1, 1, 0) }, base.clone(), "per_entry"),
        // Experiment switches (`Tuning`), one each.
        (t("lookaside mixed Q4 T2", 4, 2, 50), Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, tuning: Tuning { loop_mode: LoopMode::Lookaside, cycles: true, ..Tuning::default() }, ..base.clone() }, "batch"),
        (t("lookaside write Q16", 16, 1, 0), Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, tuning: Tuning { loop_mode: LoopMode::Lookaside, ..Tuning::default() }, ..base.clone() }, "batch"),
        (t("lean mixed Q4 T2", 4, 2, 50), Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, tuning: Tuning { stats: Stats::Lean, ..Tuning::default() }, ..base.clone() }, "none"),
        (t("lean sync_q1 read", 1, 1, 100), Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, sync_q1: true, tuning: Tuning { stats: Stats::Lean, ..Tuning::default() }, ..base.clone() }, "none"),
        (t("batch clock read Q4", 4, 1, 100), Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, tuning: Tuning { clock: Clock::Batch, ..Tuning::default() }, ..base.clone() }, "turnaround"),
        (t("lookaside batch clock write Q4", 4, 1, 0), Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, tuning: Tuning { loop_mode: LoopMode::Lookaside, clock: Clock::Batch, ..Tuning::default() }, ..base.clone() }, "turnaround"),
        (t("above_normal read Q2", 2, 1, 100), Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, tuning: Tuning { priority: Priority::AboveNormal, ..Tuning::default() }, ..base.clone() }, "batch"),
        (t("diskspd open write Q4", 4, 1, 0), Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, tuning: Tuning { open: OpenMode::Diskspd, ..Tuning::default() }, ..base.clone() }, "batch"),
        (t("diskspd open read Q4", 4, 1, 100), Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, tuning: Tuning { open: OpenMode::Diskspd, ..Tuning::default() }, ..base.clone() }, "batch"),
        (t("diskspd open sync_q1 write", 1, 1, 0), Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, sync_q1: true, tuning: Tuning { open: OpenMode::Diskspd, ..Tuning::default() }, ..base.clone() }, "sync"),
        // Buffer placement: mapped buffers (node binding, separation) carry the same I/O as the heap buffers.
        (t("mapped node 0 read Q4", 4, 1, 100), Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, buffers: BufPlan { node: Some(0), ..Default::default() }, ..base.clone() }, "batch"),
        (t("mapped separated mixed Q4 T2", 4, 2, 50), Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, buffers: BufPlan { separate: true, ..Default::default() }, ..base.clone() }, "batch"),
    ];
    // The io knobs (build list items 4 to 7), one row each, on every system: a submit batch with reap min and max, spin
    // polling, and the registered engine of the system (IoRing on Windows, io_uring on Linux). The batch hold runs in
    // the batch loop and must finish without deadlock; each row must complete its requests.
    let mut cases = cases;
    cases.push((t("submit batch 4 reap 2-8 write Q8", 8, 1, 0), Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, tuning: Tuning { submit_batch: 4, reap_min: 2, reap_max: 8, ..Tuning::default() }, ..base.clone() }, "batch"));
    cases.push((t("spin read Q4", 4, 1, 100), Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, tuning: Tuning { poll: PollMode::Spin, ..Tuning::default() }, ..base.clone() }, "batch"));
    #[cfg(windows)]
    cases.push((t("ioring registered read Q4", 4, 1, 100), Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, tuning: Tuning { engine: Engine::Ioring, registered: true, ..Tuning::default() }, ..base.clone() }, "batch"));
    #[cfg(unix)]
    cases.push((t("io_uring registered mixed Q4", 4, 1, 50), Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, tuning: Tuning { registered: true, ..Tuning::default() }, ..base.clone() }, "batch"));
    // Raising a Linux thread's priority needs CAP_SYS_NICE; without it the run is refused (tested in `leftovers`), so
    // that row only runs where the OS will grant it.
    // The DiskSpd open mode is refused on Linux (`validate_controls`), so its rows only run on Windows.
    let cases: Vec<_> = cases.into_iter().filter(|(_, o, _)| cfg!(windows) || o.tuning.open != OpenMode::Diskspd).collect();
    let cases: Vec<_> = cases.into_iter().filter(|(_, o, _)| o.tuning.priority == Priority::Normal || cfg!(windows) || std::thread::spawn(|| sys::set_thread_priority(1).is_ok()).join().unwrap_or(false)).collect();
    for (sp, o, stamp) in &cases {
        let r = run_test(&file, size, 1, sp, o, seed(), &stop, &traffic, None, |_, _, _| {}).unwrap_or_else(|e| panic!("{}: {e}", sp.name));
        let n = &sp.name;
        assert!(r.ops_r + r.ops_w > 0, "{n}: no requests");
        assert_eq!(r.lat_stamp, *stamp, "{n}");
        assert_eq!(r.buffer_placement.is_some(), !o.buffers.is_default(), "{n}: the applied placement is recorded when one was set");
        assert_eq!(r.buffer_placement.as_deref(), buffers::placement_text(o.buffers).as_deref(), "{n}");
        assert_eq!(r.total_oio, (sp.qd * sp.threads) as u64);
        match r.qd_device {
            Some(d) => assert!(d > 0.0 && d <= r.total_oio as f64 * 1.05, "{n}: outstanding {d} of {}", r.total_oio),
            None => assert!(matches!(*stamp, "per_entry" | "none" | "turnaround"), "{n}: only flush/per-entry, lean and turnaround tests go unjudged"),
        }
        if *stamp == "none" {
            assert!(r.lat_avg_us == 0.0 && r.max_us == 0.0, "{n}: a lean pass records no latency");
        }
        for w in &r.workers {
            assert_eq!(w.cycles.is_some(), sys::thread_cycles_available() && o.tuning.cycles, "{n}: cycles only with the switch");
        }
        let bytes = (r.bytes_r + r.bytes_w) as f64;
        let rebuilt = r.series.iter().sum::<f64>() * 0.1 + r.series_tail_bytes.unwrap_or(0) as f64;
        assert!((rebuilt - bytes).abs() <= bytes * 1e-9 + 1e-6, "{n}: series {rebuilt} vs bytes {bytes}");
        assert_eq!(r.workers.len(), sp.threads as usize);
        if o.affinity == Affinity::RoundRobin {
            for w in &r.workers {
                assert_eq!(w.cpus, vec![w.pinned.expect("pinned")], "{n}: a pinned worker stays on its CPU");
            }
            assert_eq!(r.affinity.as_deref(), Some("round_robin"));
        }
        if o.pattern != "random" {
            assert_eq!(r.pattern.as_deref(), Some(o.pattern.as_str()));
        }
    }
    folder.cleanup();
    assert!(!dir.exists(), "nothing left behind");
}

#[test]
fn affinity_start_moves_the_first_pinned_cpu() {
    let c = |n: u8| Cpu { group: 0, number: n };
    let t = Topology { l3: vec![], cores: vec![vec![c(0), c(1)], vec![c(2), c(3)], vec![c(4), c(5)]], ..Default::default() };
    let nums = |p: Vec<Option<Cpu>>| p.iter().map(|x| x.unwrap().number).collect::<Vec<_>>();
    assert_eq!(nums(affinity_plan(Affinity::RoundRobin, 1, &t, 2).unwrap()), vec![2], "one sequential worker on CPU 2, not 0");
    assert_eq!(nums(affinity_plan(Affinity::RoundRobin, 3, &t, 2).unwrap()), vec![2, 3, 4]);
    assert_eq!(nums(affinity_plan(Affinity::RoundRobin, 3, &t, 5).unwrap()), vec![5, 0, 1], "wraps");
    assert_eq!(nums(affinity_plan(Affinity::RoundRobin, 8, &t, 0).unwrap()), vec![0, 1, 2, 3, 4, 5, 0, 1], "start 0 = the old plan");
    // spread_cores order is 0, 2, 4, 1, 3, 5: start at CPU 4's place.
    assert_eq!(nums(affinity_plan(Affinity::SpreadCores, 4, &t, 4).unwrap()), vec![4, 1, 3, 5]);
    assert!(affinity_plan(Affinity::RoundRobin, 1, &t, 6).is_err(), "group 0 has no CPU 6: refused");
    assert_eq!(affinity_plan(Affinity::None, 2, &t, 99).unwrap(), vec![None, None], "ignored without pinning");
    // Two groups: the start is a CPU of group 0; the plan still wraps through group 1.
    let g = Topology { l3: vec![], cores: vec![vec![c(0)], vec![c(1)], vec![Cpu { group: 1, number: 0 }]], ..Default::default() };
    assert_eq!(affinity_plan(Affinity::RoundRobin, 3, &g, 1).unwrap(), vec![Some(c(1)), Some(Cpu { group: 1, number: 0 }), Some(c(0))]);
    assert!(affinity_plan(Affinity::RoundRobin, 1, &g, 2).is_err());
    // Recorded in the result when pinned.
    let sp = spec("p");
    let r = build_result(PassInput { affinity: Affinity::RoundRobin, affinity_start: 2, ..input(&sp, vec![wout(10, 1.0, 0.0, Some(1.0))], "batch") });
    assert_eq!((r.affinity.as_deref(), r.affinity_start), (Some("round_robin"), Some(2)));
    let u = build_result(input(&sp, vec![wout(10, 1.0, 0.0, Some(1.0))], "batch"));
    assert_eq!(u.affinity_start, None);
    let cfg: BenchConfig = serde_json::from_str(r#"{"drive":"M:","size_mb":64,"secs":5,"tests":[],"label":"x"}"#).unwrap();
    assert_eq!(cfg.affinity_start, 0, "app JSON without the key keeps 0");
}

// ---- A7: startup sweep and protected run folder (temp folders only)

#[test]
fn bench_dir_names_match_exactly() {
    assert_eq!(bench_dir_pid("mapio-bench-1234-1795379098710"), Some(1234));
    for bad in ["mapio-bench-", "mapio-bench-12", "mapio-bench-12-", "mapio-bench--5", "mapio-bench-1a-2", "mapio-bench-1-2x", "mapio-bench-1-2-3", "Mapio-bench-1-2", "xmapio-bench-1-2", "mapio-benchmarks", "mapio-bench-99999999999-1"] {
        assert_eq!(bench_dir_pid(bad), None, "{bad}");
    }
}

/// A directory junction `link` -> `target`, made with cmd's mklink /J (no window; junctions need no admin).
#[cfg(windows)]
fn junction(link: &Path, target: &Path) -> bool {
    use std::os::windows::process::CommandExt;
    std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(link).arg(target).creation_flags(0x0800_0000).output().map(|o| o.status.success()).unwrap_or(false)
}

#[cfg(windows)]
#[test]
fn startup_sweep_removes_only_stale_folders_of_ours() {
    let Some(base) = crate::bench::scratch_dir("mapio-sweep-test") else { return };
    let _ = std::fs::remove_dir_all(&base);
    let root = base.join("root");
    let elsewhere = base.join("elsewhere");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::write(elsewhere.join("mapio-bench.tmp"), b"must survive").unwrap();
    let mk = |name: &str, files: &[&str]| {
        let d = root.join(name);
        std::fs::create_dir(&d).unwrap();
        for f in files {
            std::fs::write(d.join(f), b"x").unwrap();
        }
        d
    };
    let stale = mk("mapio-bench-4000000001-1795379098710", &["mapio-bench.tmp"]);
    let empty = mk("mapio-bench-4000000002-1", &[]);
    let foreign = mk("mapio-bench-4000000003-2", &["mapio-bench.tmp", "notes.txt"]);
    let live = mk("mapio-bench-4000000004-3", &["mapio-bench.tmp"]);
    let other = mk("mapio-bench-old", &["mapio-bench.tmp"]);
    let link = root.join("mapio-bench-4000000005-4");
    assert!(junction(&link, &elsewhere), "could not make the test junction");
    let running = |pid: u32| pid == 4_000_000_004;
    let result = std::panic::catch_unwind(|| {
        let out = sweep_root(&root, &running);
        assert!(out.contains(&Swept::Removed(stale.clone())), "{out:?}");
        assert!(out.contains(&Swept::Removed(empty.clone())), "{out:?}");
        assert!(!stale.exists() && !empty.exists());
        assert!(foreign.join("notes.txt").exists(), "a folder with anything else in it is left alone");
        assert!(live.join("mapio-bench.tmp").exists(), "a running pid's folder is left alone");
        assert!(other.join("mapio-bench.tmp").exists(), "a non-matching name is left alone");
        assert!(link.exists(), "the junction is left alone");
        assert_eq!(std::fs::read(elsewhere.join("mapio-bench.tmp")).unwrap(), b"must survive", "never followed");
        assert!(out.iter().all(|s| !matches!(s, Swept::Removed(p) if p == &link || p == &foreign || p == &live || p == &other)));
    });
    // Remove the junction itself first (rmdir on a junction removes only the link), then the rest.
    let _ = std::fs::remove_dir(&link);
    let _ = std::fs::remove_dir_all(&base);
    assert!(result.is_ok());
    assert!(!base.exists());
}

#[cfg(windows)]
#[test]
fn run_folder_gets_a_protected_dacl() {
    let Some(base) = crate::bench::scratch_dir("mapio-dacl-test") else { return };
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir(&base).unwrap();
    let dir = base.join("mapio-bench-1-2");
    let result = std::panic::catch_unwind(|| {
        sys::create_private_dir(&dir).expect("created");
        let (protected, folder) = sys::dacl_masks(&dir).expect("read");
        assert!(protected, "nothing inherited from the parent");
        // The exact ACE set on disk: masks in order, then the SIDs.
        let grants = sys::run_folder_grants(crate::admin_dir::is_elevated());
        let masks: Vec<u32> = folder.iter().map(|(_, m)| *m).collect();
        assert_eq!(masks, grants.iter().map(|(_, m)| *m).collect::<Vec<u32>>(), "the run folder ACEs are {grants:?}");
        let folder_sids: Vec<Vec<u8>> = folder.iter().map(|(s, _)| s.clone()).collect();
        // S-1-5-32-544 (Administrators) and S-1-5-18 (SYSTEM) as raw SIDs, always first.
        assert_eq!(folder_sids[0], vec![1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 32, 2, 0, 0]);
        assert_eq!(folder_sids[1], vec![1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0]);
        assert!(sys::create_private_dir(&dir).is_err(), "an existing name is never reused");
        // This process can still create, write and open its test file inside (any user ACE is inherited).
        let file = dir.join("mapio-bench.tmp");
        let (f, id) = sys::create_new(&file, false, false).expect("test file created");
        sys::write_at(&f, &[3u8; 4096], 0).unwrap();
        drop(f);
        let (_, file_sids) = sys::dacl_info(&file).expect("read");
        assert_eq!(file_sids, folder_sids, "the test file got exactly the folder's entries, none from the drive root");
        drop(sys::open_async(&file, true, false, false, id).expect("reopened"));
        std::fs::remove_file(&file).unwrap();
    });
    let _ = std::fs::remove_dir_all(&base);
    assert!(result.is_ok());
    assert!(!base.exists());
}

/// The elevated run-folder ACE set: Administrators and SYSTEM full control; the interactive user read and execute only.
/// A de-elevated Explorer can list and traverse the folder (the "open folder" path), but nothing writes, deletes or
/// changes permissions. Masks are the winnt.h values: FILE_LIST_DIRECTORY 0x1, FILE_TRAVERSE 0x20,
/// FILE_READ_ATTRIBUTES 0x80, SYNCHRONIZE 0x100000; write-side rights are listed below.
#[cfg(windows)]
#[test]
fn elevated_run_folder_is_admin_full_and_user_read_execute_only() {
    const FILE_ALL: u32 = 0x001F_01FF;
    const FILE_LIST_DIRECTORY: u32 = 0x1;
    const FILE_TRAVERSE: u32 = 0x20;
    const FILE_READ_ATTRIBUTES: u32 = 0x80;
    const SYNCHRONIZE: u32 = 0x0010_0000;
    const WRITE_SIDE: [(u32, &str); 8] = [
        (0x2, "FILE_WRITE_DATA / FILE_ADD_FILE"),
        (0x4, "FILE_APPEND_DATA / FILE_ADD_SUBDIRECTORY"),
        (0x10, "FILE_WRITE_EA"),
        (0x40, "FILE_DELETE_CHILD"),
        (0x100, "FILE_WRITE_ATTRIBUTES"),
        (0x0001_0000, "DELETE"),
        (0x0004_0000, "WRITE_DAC"),
        (0x0008_0000, "WRITE_OWNER"),
    ];
    let g = sys::run_folder_grants(true);
    assert_eq!(g.iter().map(|(n, _)| *n).collect::<Vec<_>>(), ["Administrators", "SYSTEM", "this user"]);
    assert_eq!(g[0].1, FILE_ALL, "Administrators: full control");
    assert_eq!(g[1].1, FILE_ALL, "SYSTEM: full control");
    let user = g[2].1;
    assert_eq!(user, 0x0012_00A9, "this user: FILE_GENERIC_READ | FILE_GENERIC_EXECUTE and nothing else");
    for need in [FILE_LIST_DIRECTORY, FILE_TRAVERSE, FILE_READ_ATTRIBUTES, SYNCHRONIZE] {
        assert_eq!(user & need, need, "Explorer's open-folder path needs {need:#x}");
    }
    for (bit, name) in WRITE_SIDE {
        assert_eq!(user & bit, 0, "the user must not hold {name}");
    }
    // Unelevated: this user keeps full control so the process's own tests and helpers can write.
    assert_eq!(sys::run_folder_grants(false)[2].1, FILE_ALL);
}

/// Fake topologies: `cores` 2-way SMT cores numbered from 0, split into L3 domains of `per_l3` logical CPUs.
fn fake_topology(cores: u8, per_l3: u8) -> Topology {
    let c = |n: u8| Cpu { group: 0, number: n };
    let all: Vec<Cpu> = (0..cores * 2).map(c).collect();
    Topology { cores: all.chunks(2).map(|x| x.to_vec()).collect(), l3: all.chunks(per_l3 as usize).map(|x| x.to_vec()).collect(), ..Default::default() }
}

#[test]
fn a_numa_node_with_an_affinity_list_is_refused_before_any_file_is_prepared() {
    let c = |n: u8| Cpu { group: 0, number: n };
    let numa = std::collections::BTreeMap::from([(0u16, (0..8).map(c).collect::<Vec<_>>())]);
    let t = Topology { numa, cores: (0..4).map(|i| vec![c(2 * i), c(2 * i + 1)]).collect(), ..Default::default() };
    let mut o = Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, unbuffered: true, write_through: false, pattern: "random".into(), ident: None, physical: None, raw_edge: 0, volumes_checked: false, error_log: None, existing: false, affinity: Affinity::RoundRobin, affinity_start: 0, affinity_list: vec![1, 2], topology: Some(Arc::new(t)), per_entry_stamp: false, sync_q1: false, tuning: Tuning::default(), buffers: BufPlan { node: Some(0), ..Default::default() } };
    let err = check_pinning(&[spec("r")], &o).unwrap_err();
    assert!(err.contains("numa and affinity_list"), "{err}");
    o.buffers = BufPlan::default();
    assert!(check_pinning(&[spec("r")], &o).is_ok(), "without a node the list is fine");
}

#[test]
fn a_node_with_fewer_processors_than_pinned_workers_is_refused_before_any_file_is_prepared() {
    let c = |n: u8| Cpu { group: 0, number: n };
    let numa = std::collections::BTreeMap::from([(0u16, (0..4).map(c).collect::<Vec<_>>())]);
    let t = Topology { numa, cores: (0..2).map(|i| vec![c(2 * i), c(2 * i + 1)]).collect(), ..Default::default() };
    let mut o = Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, unbuffered: true, write_through: false, pattern: "random".into(), ident: None, physical: None, raw_edge: 0, volumes_checked: false, error_log: None, existing: false, affinity: Affinity::RoundRobin, affinity_start: 0, affinity_list: vec![], topology: Some(Arc::new(t)), per_entry_stamp: false, sync_q1: false, tuning: Tuning::default(), buffers: BufPlan { node: Some(0), ..Default::default() } };
    let eight = TestSpec { threads: 8, ..spec("r") };
    let err = check_pinning(std::slice::from_ref(&eight), &o).unwrap_err();
    assert!(err.contains("node:0") && err.contains("4 logical processors") && err.contains("8 pinned workers"), "{err}");
    let four = TestSpec { threads: 4, ..spec("r") };
    assert!(check_pinning(&[four], &o).is_ok(), "one worker per processor of the node is fine");
    o.affinity = Affinity::None;
    assert!(check_pinning(&[eight], &o).is_ok(), "unpinned workers do not share processors");
}

#[test]
fn auto_affinity_pins_a_row_into_one_l3_domain_when_it_fits_and_leaves_a_larger_row_to_the_os() {
    // Two L3 domains (CCDs) of 4 logical CPUs; workers can share a file across domains.
    let c = |n: u8| Cpu { group: 0, number: n };
    let t = Topology { cores: (0..4).map(|i| vec![c(i), c(i + 4)]).collect(), l3: vec![vec![c(0), c(1), c(4), c(5)], vec![c(2), c(3), c(6), c(7)]], ..Default::default() };
    let o = Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, unbuffered: true, write_through: false, pattern: "random".into(), ident: None, physical: None, raw_edge: 0, volumes_checked: false, error_log: None, existing: false, affinity: Affinity::Auto, affinity_start: 0, affinity_list: vec![], topology: Some(Arc::new(t)), per_entry_stamp: false, sync_q1: false, tuning: Tuning::default(), buffers: BufPlan::default() };
    let four = pins_for(&TestSpec { threads: 4, ..spec("r") }, &o).unwrap();
    assert!(four.iter().all(|p| p.is_some_and(|x| [c(0), c(1), c(4), c(5)].contains(&x))), "{four:?}");
    assert_eq!(pins_for(&TestSpec { threads: 1, ..spec("r") }, &o).unwrap(), vec![None], "one worker is not pinned");
    assert_eq!(row_affinity(&o, 4), (Affinity::Auto, Some("auto: workers kept in one L3 cache domain, one per physical core first")));
    assert_eq!(row_affinity(&o, 5).0, Affinity::None, "recorded as none, with the auto note");
    let on_node = Opts { buffers: BufPlan { node: Some(0), ..Default::default() }, ..o.clone() };
    assert_eq!(row_affinity(&on_node, 4), (Affinity::None, Some("auto: not pinned (a NUMA node is set)")));
    let five = pins_for(&TestSpec { threads: 5, ..spec("r") }, &o).unwrap();
    assert_eq!(five, vec![None; 5], "5 workers do not fit one domain: not pinned");
    let no_layout = Opts { topology: None, ..o.clone() };
    assert_eq!(pins_for(&TestSpec { threads: 2, ..spec("r") }, &no_layout).unwrap(), vec![None; 2], "auto without a layout is not an error");
    assert_eq!(BenchConfig::default().affinity, Affinity::Auto, "auto is the default");
}

#[test]
fn a_threads_sweep_is_checked_for_pinning_on_every_planned_row_before_any_file_is_prepared() {
    let c = |n: u8| Cpu { group: 0, number: n };
    let numa = std::collections::BTreeMap::from([(0u16, (0..4).map(c).collect::<Vec<_>>())]);
    let t = Topology { numa, cores: (0..2).map(|i| vec![c(2 * i), c(2 * i + 1)]).collect(), ..Default::default() };
    let o = Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, unbuffered: true, write_through: false, pattern: "random".into(), ident: None, physical: None, raw_edge: 0, volumes_checked: false, error_log: None, existing: false, affinity: Affinity::RoundRobin, affinity_start: 0, affinity_list: vec![], topology: Some(Arc::new(t)), per_entry_stamp: false, sync_q1: false, tuning: Tuning::default(), buffers: BufPlan { node: Some(0), ..Default::default() } };
    // The base row fits the node (2 workers on 4 processors); the sweep's last step (8 workers) does not.
    let mut c2 = cfg(1, 0, false, None);
    c2.tests = vec![TestSpec { threads: 2, ..spec("r") }];
    c2.sweep = Some(SweepPlan::List { axis: SweepAxis::Threads, values: vec![2, 4, 8] });
    let rows = pre_run_rows(&c2);
    assert_eq!(rows.iter().map(|r| r.threads).max(), Some(8), "the planned rows are included");
    assert!(check_pinning(&c2.tests, &o).is_ok(), "the base row alone passes");
    let err = check_pinning(&rows, &o).unwrap_err();
    assert!(err.contains("8 pinned workers"), "{err}");
    c2.sweep = None;
    assert_eq!(pre_run_rows(&c2).len(), 1, "without a sweep the rows are the test rows");
}

#[test]
fn l3_local_plans_stay_inside_one_cache_domain() {
    let nums = |p: Vec<Option<Cpu>>| p.iter().map(|x| x.unwrap().number).collect::<Vec<_>>();
    // One L3 of 16 CPUs: 16 workers from CPU 0 take 0..15.
    let one = fake_topology(8, 16);
    assert_eq!(nums(affinity_plan(Affinity::L3Local, 16, &one, 0).unwrap()), (0..16).collect::<Vec<u8>>());
    assert!(!l3_oversubscribed(Affinity::L3Local, 16, &one, 0));
    // Two L3s of 16 (a 7950X: CCD0 = 0..15, CCD1 = 16..31): start 16 stays in CCD1; start 20 wraps inside it.
    let two = fake_topology(16, 16);
    assert_eq!(nums(affinity_plan(Affinity::L3Local, 16, &two, 16).unwrap()), (16..32).collect::<Vec<u8>>());
    assert_eq!(nums(affinity_plan(Affinity::L3Local, 16, &two, 20).unwrap()), (20..32).chain(16..20).collect::<Vec<u8>>(), "wraps inside the domain, never into CCD0");
    assert_eq!(nums(affinity_plan(Affinity::L3Local, 4, &two, 0).unwrap()), vec![0, 1, 2, 3]);
    // round_robin from 0 with 32 workers would cross into the other; l3_local never does.
    assert!(nums(affinity_plan(Affinity::L3Local, 32, &two, 0).unwrap()).iter().all(|&n| n < 16));
    // An L3 smaller than the worker count: wrap and flag.
    let small = fake_topology(4, 4);
    assert_eq!(nums(affinity_plan(Affinity::L3Local, 6, &small, 4).unwrap()), vec![4, 5, 6, 7, 4, 5]);
    assert!(l3_oversubscribed(Affinity::L3Local, 6, &small, 4));
    assert!(!l3_oversubscribed(Affinity::RoundRobin, 6, &small, 4), "only l3_local is flagged");
    // Unknown layout or a start CPU in no domain: refused.
    let no_l3 = Topology { l3: vec![], ..fake_topology(4, 4) };
    assert!(affinity_plan(Affinity::L3Local, 2, &no_l3, 0).is_err());
    assert!(affinity_plan(Affinity::L3Local, 2, &small, 40).is_err());
    assert_eq!(serde_json::to_value(Affinity::L3Local).unwrap(), serde_json::json!("l3_local"));
}

#[cfg(windows)]
#[test]
fn cache_records_parse_and_match_the_layout() {
    use std::mem::offset_of;
    use windows::Win32::System::SystemInformation::CACHE_RELATIONSHIP;
    assert_eq!(offset_of!(CACHE_RELATIONSHIP, Level), CR_LEVEL);
    assert_eq!(offset_of!(CACHE_RELATIONSHIP, GroupCount), CR_GROUP_COUNT);
    assert_eq!(offset_of!(CACHE_RELATIONSHIP, Anonymous), CR_GROUP_MASK);
    // Fixture: an L2 record (skipped), two L3 records (CPUs 0-3 and 4-7), one with GroupCount 0 (older Windows).
    let rec = |level: u8, mask: u64, gc: u16| {
        let size = SLPI_PROCESSOR + CR_GROUP_MASK + GA_SIZE;
        let mut b = vec![0u8; size];
        b[0..4].copy_from_slice(&RELATION_CACHE.to_le_bytes());
        b[4..8].copy_from_slice(&(size as u32).to_le_bytes());
        b[SLPI_PROCESSOR + CR_LEVEL] = level;
        b[SLPI_PROCESSOR + CR_GROUP_COUNT..SLPI_PROCESSOR + CR_GROUP_COUNT + 2].copy_from_slice(&gc.to_le_bytes());
        let ga = SLPI_PROCESSOR + CR_GROUP_MASK;
        b[ga..ga + GA_GROUP].copy_from_slice(&mask.to_le_bytes()[..GA_GROUP]);
        b
    };
    let mut buf = rec(2, 0b11, 1);
    buf.extend(rec(3, 0xF0, 0));
    buf.extend(rec(3, 0x0F, 1));
    let l3 = parse_l3(&buf).unwrap();
    assert_eq!(l3.iter().map(|d| d.iter().map(|c| c.number).collect::<Vec<_>>()).collect::<Vec<_>>(), vec![vec![0, 1, 2, 3], vec![4, 5, 6, 7]]);
    assert!(parse_l3(&buf[..buf.len() - 1]).is_err());
    // This machine: every logical CPU is in exactly one L3 domain.
    let t = read_topology().unwrap();
    let cpus: usize = t.cores.iter().map(Vec::len).sum();
    let in_l3: usize = t.l3.iter().map(Vec::len).sum();
    assert_eq!(cpus, in_l3, "{} L3 domains", t.l3.len());
}

#[cfg(windows)]
#[test]
fn security_struct_layout() {
    // winnt.h / minwinbase.h (SDK 10.0.26100.0) through the windows crate's types.
    use std::mem::{offset_of, size_of};
    use windows::Win32::Security::{ACCESS_ALLOWED_ACE, ACL, SECURITY_ATTRIBUTES};
    assert_eq!(size_of::<ACL>(), 8);
    assert_eq!(size_of::<ACCESS_ALLOWED_ACE>(), 12);
    assert_eq!(offset_of!(ACCESS_ALLOWED_ACE, SidStart), 8, "the ACL size formula subtracts this 4-byte field");
    #[cfg(target_pointer_width = "64")]
    assert_eq!(size_of::<SECURITY_ATTRIBUTES>(), 24);
    #[cfg(target_pointer_width = "32")]
    assert_eq!(size_of::<SECURITY_ATTRIBUTES>(), 12);
}

// ---- A8: measurement context and run comparison

#[test]
#[cfg(windows)]
fn collector_target_of_a_folder_is_its_drive_letter_root() {
    // The manifest collector finds the disk by its drive letter: a folder on G: is read as G:, never as the folder.
    assert_eq!(super::runner::collector_target("G:\\mapio-tests"), "G:");
    assert_eq!(super::runner::collector_target("G:\\mapio-tests\\cli"), "G:");
    assert_eq!(super::runner::collector_target("\\\\server\\share\\x"), "\\\\server\\share\\x", "UNC paths have no letter and pass as they are");
}

#[test]
#[cfg(not(windows))]
fn collector_target_on_linux_is_the_folder_itself() {
    assert_eq!(super::runner::collector_target("/dev/shm/mapio-tests"), "/dev/shm/mapio-tests");
}

#[cfg(windows)]
#[test]
fn drive_record_hashes_the_serial_and_marks_gaps() {
    use crate::disk_identity::DriveIdent;
    let r = drive_record(Some(DriveIdent { model: "MapIO Test SSD".into(), revision: "TEST1.0".into(), serial: " FIXTURE-RAW-SERIAL-01. ".into(), bus: "NVMe".into() }));
    assert_eq!((r.model.as_str(), r.revision.as_str(), r.bus.as_str()), ("MapIO Test SSD", "TEST1.0", "NVMe"));
    assert_eq!(r.serial_hash.len(), 12);
    assert!(r.serial_hash.bytes().all(|c| c.is_ascii_hexdigit()));
    assert_ne!(r.serial_hash, drive_record(Some(DriveIdent { serial: "0000_0000_0000_0003.".into(), ..Default::default() })).serial_hash, "another unit, another hash");
    assert_eq!(r.serial_hash, drive_record(Some(DriveIdent { serial: "FIXTURE-RAW-SERIAL-01.".into(), ..Default::default() })).serial_hash, "spaces around the serial do not matter");
    let none = drive_record(None);
    assert_eq!((none.model.as_str(), none.revision.as_str(), none.bus.as_str(), none.serial_hash.as_str()), ("unavailable", "unavailable", "unavailable", "unavailable"), "a RAM disk is on no physical disk");
}

#[cfg(windows)]
#[test]
fn os_build_reads_the_real_version() {
    let v = sys::os_build().expect("RtlGetVersion works");
    let parts: Vec<u32> = v.split('.').map(|p| p.parse().unwrap()).collect();
    assert_eq!(parts.len(), 4, "major.minor.build.UBR: {v}");
    assert!(parts[0] >= 10 && parts[2] > 10_000, "{v}");
    assert_eq!(std::mem::size_of::<windows::Win32::System::SystemInformation::OSVERSIONINFOW>(), 276, "5 DWORDs + WCHAR[128] (winnt.h)");
}

#[test]
fn run_record_carries_the_measurement_context() {
    let r = refused_record(cfg(1, 300, false, None));
    let v = serde_json::to_value(&r).unwrap();
    assert_eq!(v["app_version"].as_str(), Some(APP_VERSION));
    assert!(v["os_build"].as_str().is_some());
    for k in ["drive_model", "drive_revision", "drive_bus", "drive_serial_hash"] {
        assert!(v.get(k).is_none(), "{k}: refused before the drive was looked at");
    }
    assert_eq!(v["affinity"], "auto", "the default placement is recorded by name");
    assert!(v["seed"].is_u64());
    for k in ["repeat", "pattern", "affinity_start", "sync_q1", "per_entry_stamp"] {
        assert!(v.get(k).is_none(), "{k} is skipped at its default");
    }
    let pinned = serde_json::to_value(refused_record(BenchConfig { repeat: 2, affinity: Affinity::RoundRobin, affinity_start: 2, sync_q1: true, pattern: "cdm_z".into(), ..cfg(1, 300, true, Some(0)) })).unwrap();
    assert_eq!((pinned["repeat"].as_u64(), pinned["affinity"].as_str(), pinned["affinity_start"].as_u64(), pinned["sync_q1"].as_bool(), pinned["pattern"].as_str()), (Some(2), Some("round_robin"), Some(2), Some(true), Some("cdm_z")));
}

#[test]
fn compare_runs_flags_settings_drive_and_version_differences() {
    use serde_json::json;
    let base = json!({"drive":"G:","size_mb":1024,"secs":5,"unbuffered":true,"write_through":false,"app_version":"0.1.0","os_build":"10.0.26300","drive_model":"MapIO Test SSD","drive_revision":"A1","drive_bus":"NVMe","drive_serial_hash":"0123456789ab","results":[]});
    assert!(compare_runs(&base, &base).iter().all(|d| d.field.starts_with("manifest.")));
    let mut other = base.clone();
    other["write_through"] = json!(true);
    other["drive_revision"] = json!("A2");
    other["drive_serial_hash"] = json!("ffffffffffff");
    other["app_version"] = json!("0.2.0");
    other["repeat"] = json!(3);
    other["io_engine"] = json!("fio-io_uring");
    let d = compare_runs(&base, &other);
    let names: Vec<(&str, &str)> = d.iter().filter(|x| !x.field.starts_with("manifest.")).map(|x| (x.field.as_str(), x.kind)).collect();
    assert_eq!(names, vec![("write_through", "setting"), ("repeat", "setting"), ("io_engine", "setting"), ("drive_revision", "drive"), ("drive_serial_hash", "drive"), ("app_version", "app")]);
    assert_eq!(d[1].a, json!(1), "absent in a current record = the default");
    // A default written out equals the same default left out.
    let mut explicit = base.clone();
    explicit["gap_ms"] = json!(300);
    explicit["pattern"] = json!("random");
    assert!(compare_runs(&base, &explicit).iter().all(|d| d.field.starts_with("manifest.")));
    // pass_gap_ms left out follows gap_ms.
    let mut gap = base.clone();
    gap["gap_ms"] = json!(1000);
    let mut gap2 = gap.clone();
    gap2["pass_gap_ms"] = json!(1000);
    assert!(compare_runs(&gap, &gap2).iter().all(|d| d.field.starts_with("manifest.")));
}

#[test]
fn compare_runs_warns_when_both_legacy_runs_lack_manifest() {
    let run = serde_json::json!({"app_version": "0.1.0"});
    let diffs = compare_runs(&run, &run);
    assert!(diffs.iter().any(|d| d.field == "manifest.engine" && d.a.is_null() && d.b.is_null()));
}

#[test]
fn compare_runs_method_is_recorded_and_old_runs_read_as_not_recorded() {
    use serde_json::{json, Value};
    // Mirrors compare_runs_reads_old_records_as_not_recorded: the method id is a compared setting; absent = null.
    let cdm = serde_json::to_value(BenchRun { drive: "G:".into(), app_version: APP_VERSION.into(), method: "cdm-8.0.4".into(), ..Default::default() }).unwrap();
    let native = serde_json::to_value(BenchRun { drive: "G:".into(), app_version: APP_VERSION.into(), ..Default::default() }).unwrap();
    assert_eq!(cdm.get("method"), Some(&json!("cdm-8.0.4")));
    assert!(native.get("method").is_none(), "an empty method is left out of the record");
    let get = |d: &[crate::bench::RunDiff], f: &str| d.iter().find(|x| x.field == f).map(|x| (x.a.clone(), x.b.clone()));
    assert!(get(&compare_runs(&cdm, &cdm), "method").is_none(), "the same method on both sides is not flagged");
    assert_eq!(get(&compare_runs(&native, &cdm), "method"), Some((Value::Null, json!("cdm-8.0.4"))), "native against a CDM-method run is flagged");
    let old = json!({"id": 1, "label": "old", "drive": "G:", "when": 1, "results": []});
    assert_eq!(get(&compare_runs(&old, &cdm), "method"), Some((Value::Null, json!("cdm-8.0.4"))), "a run saved before the field reads as not recorded");
}

#[cfg(unix)]
#[test]
fn linux_disk_quiet_sample_selects_only_the_target_device() {
    let fixture = "8 0 sda 10 0 20 0 30 0 40 0\n8 1 sda1 2 0 3 0 4 0 5 0\n8 16 sdb 100 0 200 0 300 0 400 0\n";
    assert_eq!(sys::diskstats_for_device(fixture, 8, 1), Some((8 * 512, 6)));
    assert_eq!(sys::diskstats_for_device(fixture, 8, 2), None);
    assert_eq!(sys::diskstats_for_device("8 1 sda1 bad 0 3 0 4 0 5 0", 8, 1), None);
}

#[test]
fn quiet_disk_delta_rejects_counter_resets() {
    assert_eq!(quiet_disk_delta((100, 10), (120, 12)), Some((20, 2)));
    assert_eq!(quiet_disk_delta((100, 10), (99, 12)), None);
    assert_eq!(quiet_disk_delta((100, 10), (120, 9)), None);
}

#[test]
fn stopped_benchmark_remains_active_until_worker_exits() {
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    assert!(!benchmark_worker_active(&stop));
    let worker = stop.clone();
    assert!(benchmark_worker_active(&stop));
    stop.store(true, Ordering::Relaxed);
    assert!(benchmark_worker_active(&stop), "requesting stop does not mean cleanup finished");
    drop(worker);
    assert!(!benchmark_worker_active(&stop));
}

#[test]
fn explicit_file_target_cannot_disagree_with_selected_path() {
    assert!(file_target_matches("/mnt/Data", "/mnt/Data/"));
    assert!(!file_target_matches("/mnt/Data", "/mnt/data"));
    assert!(!file_target_matches("/mnt/Data", "/mnt/Other"));
    assert!(file_target_matches("C:", "c:\\"));
    let events = Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured = events.clone();
    let config = BenchConfig { drive: "/nonexistent-mapio-a".into(), target: Some(BenchTarget::File { drive: "/nonexistent-mapio-b".into() }), ..cfg(1, 0, false, None) };
    run(config, Arc::new(AtomicBool::new(false)), move |event| captured.lock().unwrap().push(event));
    let events = outcomes(&events);
    assert!(matches!(&events[..], [BenchEvent::Failed { error, run }] if error.contains("do not match") && run.total_bytes_w == 0 && run.total_bytes_r == 0));
}

#[test]
fn combined_passes_record_variability_and_honest_median_interval() {
    let result = combine_passes(None, vec![timed(90.0, 100.0, "a"), timed(100.0, 100.0, "b"), timed(95.0, 100.0, "c")]).unwrap();
    assert_eq!(result.median_mbps, Some(95.0));
    assert!((result.pass_cv.unwrap() - (5.0 / 95.0)).abs() < 1e-12);
    assert_eq!(result.median_ci_low, None, "three passes cannot establish a 95% distribution-free interval");
    let six = combine_passes(None, (1..=6).map(|i| timed(i as f64, 100.0, "x")).collect()).unwrap();
    assert_eq!((six.median_ci_low, six.median_ci_high), (Some(1.0), Some(6.0)));
    assert!(six.median_ci_confidence.unwrap() >= 0.95);
}

#[test]
fn median_headline_keeps_peak_and_does_not_invent_a_latency_distribution() {
    let mut result = combine_passes(None, vec![timed(90.0, 100.0, "a"), timed(100.0, 100.0, "b"), timed(95.0, 100.0, "c")]).unwrap();
    result.iops = 1000.0;
    result.lat_avg_us = 42.0;
    apply_headline_policy(&mut result, HeadlinePolicy::Median);
    assert_eq!(result.mbps, 95.0);
    assert_eq!(result.iops, 950.0);
    assert_eq!(result.max_mbps, Some(100.0));
    assert_eq!(result.lat_avg_us, 42.0, "latency still describes the retained fastest pass");
    assert_eq!(result.headline_policy, HeadlinePolicy::Median);
    let saved = serde_json::to_value(&result).unwrap();
    assert_eq!(saved["headline_policy"], "median");
    let legacy: TestResult = serde_json::from_str("{}").unwrap();
    assert_eq!(legacy.headline_policy, HeadlinePolicy::Peak);
    let differences = compare_runs(&serde_json::json!({}), &serde_json::json!({"headline_policy":"median"}));
    assert!(differences.iter().any(|d| d.field == "headline_policy" && d.a == "peak" && d.b == "median"));
}

#[test]
fn compare_runs_reports_manifest_engine_and_environment_differences() {
    use serde_json::json;
    let a = json!({"app_version":"0.1.0", "manifest": {
        "engine":{"value":"io_uring","reason":null},
        "fs_type":{"value":"ext4","reason":null},
        "power_plan":{"value":null,"reason":"unavailable"}
    }});
    let b = json!({"app_version":"0.1.0", "manifest": {
        "engine":{"value":"pread_fallback","reason":null},
        "fs_type":{"value":"NTFS","reason":null},
        "power_plan":{"value":"balanced","reason":null}
    }});
    let d = compare_runs(&a, &b);
    assert!(d.iter().any(|x| x.field == "manifest.engine" && x.a == "io_uring" && x.b == "pread_fallback"));
    assert!(d.iter().any(|x| x.field == "manifest.fs_type" && x.a == "ext4" && x.b == "NTFS"));
    assert!(d.iter().any(|x| x.field == "manifest.power_plan" && x.a.is_null() && x.b == "balanced"));
    let same = compare_runs(&a, &a);
    assert!(same.iter().any(|x| x.field == "manifest.power_plan" && x.a.is_null() && x.b.is_null()));
}

#[test]
fn compare_runs_reads_old_records_as_not_recorded() {
    use serde_json::{json, Value};
    // Saved before the context fields: no app_version, no write_through, no gap.
    let old = json!({"id":1,"label":"old","drive":"M:","when":1,"size_mb":1024,"secs":5,"results":[]});
    let new = serde_json::to_value(BenchRun { drive: "M:".into(), size_mb: 1024, secs: 5, unbuffered: true, write_through: true, gap_ms: 300, repeat: 1, app_version: APP_VERSION.into(), os_build: Some("10.0.1".into()), ..Default::default() }).unwrap();
    let d = compare_runs(&old, &new);
    let get = |f: &str| d.iter().find(|x| x.field == f).cloned();
    assert_eq!(get("write_through").map(|x| (x.a, x.b)), Some((Value::Null, json!(true))), "not recorded vs recorded is flagged");
    assert_eq!(get("app_version").map(|x| x.a), Some(Value::Null));
    assert!(get("gap_ms").is_some(), "an old run's gap is unknown");
    assert!(get("drive_model").is_none(), "recorded in neither: not flagged");
    assert!(get("size_mb").is_none() && get("drive").is_none());
    // Two old records still disclose that their manifests were not recorded.
    let old2 = json!({"drive":"G:","size_mb":1024,"secs":5});
    let old_diffs = compare_runs(&old, &old2);
    assert!(old_diffs.iter().any(|x| x.field == "drive"));
    assert!(old_diffs.iter().any(|x| x.field == "manifest.engine" && x.a.is_null() && x.b.is_null()));
    // Saved by 268ccc7..fe600a5: write_through present, no app_version; warmup/gap/pass gap were skipped at their
    // defaults then, so they read as the defaults, not as "not recorded".
    let era = json!({"drive":"M:","size_mb":1024,"secs":5,"unbuffered":true,"write_through":true,"status":"completed","results":[]});
    let d2 = compare_runs(&era, &new);
    for f in ["warmup", "gap_ms", "pass_gap_ms", "unbuffered", "write_through"] {
        assert!(d2.iter().all(|x| x.field != f), "{f} must not be flagged: {d2:?}");
    }
    assert!(d2.iter().any(|x| x.field == "repeat" && x.a.is_null()), "repeat was not saved by those versions");
}

#[cfg(windows)]
#[test]
fn pid_running_tells_live_from_exited() {
    use std::os::windows::process::CommandExt;
    assert!(sys::pid_running(std::process::id()), "this process");
    // A child that has exited: false while its handle is still held (exit code is not STILL_ACTIVE) ...
    let mut child = std::process::Command::new("cmd").args(["/c", "exit", "0"]).creation_flags(0x0800_0000).spawn().unwrap();
    let pid = child.id();
    child.wait().unwrap();
    assert!(!sys::pid_running(pid), "exited, handle held");
    // ... and false once no handle keeps the process object (OpenProcess then fails with invalid parameter).
    drop(child);
    assert!(!sys::pid_running(pid), "exited, no handle left");
}

#[test]
fn test_file_guards() {
    let Some(base) = crate::bench::scratch_dir("mapio-guard-test") else { return };
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir(&base).unwrap();
    let file = base.join("mapio-bench.tmp");
    let result = std::panic::catch_unwind(|| {
        let guard = sys::DirGuard::open(&base).expect("a real folder is accepted");
        // While MapIO holds the folder on Windows, nobody can rename it (the step before swapping it for a junction).
        #[cfg(windows)]
        assert!(std::fs::rename(&base, base.with_extension("moved")).is_err());
        let (f, id) = sys::create_new(&file, false, false).expect("create");
        sys::write_at(&f, &[7u8; 4096], 0).unwrap();
        drop(f);
        assert!(sys::create_new(&file, false, false).is_err(), "an existing name is never reused");
        let p = sys::open_async(&file, false, false, false, id).expect("same file opens");
        drop(p);
        // A second name (hard link) or a different file is refused.
        #[cfg(windows)]
        {
            let link = base.join("other-name");
            std::fs::hard_link(&file, &link).unwrap();
            assert!(sys::open_async(&file, false, false, false, id).is_err(), "hard-linked file refused");
            std::fs::remove_file(&link).unwrap();
        }
        // Linux reuses a freed inode number at once; keep the old inode alive so the replacement is a different file.
        #[cfg(unix)]
        let _keep_old_inode = std::fs::File::open(&file).unwrap();
        std::fs::remove_file(&file).unwrap();
        std::fs::write(&file, [1u8; 4096]).unwrap();
        assert!(sys::open_async(&file, false, false, false, id).is_err(), "replaced file refused");
        drop(guard);
    });
    let _ = std::fs::remove_dir_all(&base);
    let _ = std::fs::remove_dir_all(base.with_extension("moved"));
    assert!(result.is_ok());
    assert!(!base.exists());
}

#[cfg(windows)]
#[test]
fn f2_guard_detects_external_open() {
    let Some(base) = crate::bench::scratch_dir("mapio-f2-guard") else { return };
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let file = base.join("mapio-bench.tmp");
    let (f, id) = sys::create_new(&file, false, false).expect("create");
    // While create_new holds share_mode(0), an outside cached reader is refused.
    assert!(std::fs::OpenOptions::new().read(true).open(&file).is_err(), "create_new blocks outside open");
    sys::write_at(&f, &[5u8; 4096], 0).unwrap();
    drop(f);
    assert!(sys::probe_exclusive(&file, id).expect("probe clean"));
    // Hold an outside cached handle open (as x-mifile-cached or a scanner would): probe_exclusive must detect it.
    use std::os::windows::fs::OpenOptionsExt;
    let outside = std::fs::OpenOptions::new().read(true).share_mode(0x1 | 0x2).open(&file).expect("outside open");
    assert!(!sys::probe_exclusive(&file, id).expect("probe with outside handle"));
    drop(outside);
    assert!(sys::probe_exclusive(&file, id).expect("probe after outside closed"));
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn sprandom_and_knobs_match_fio_math() {
    // WAF = 0.5 / op + 0.7; validity_dist is monotonically decreasing after reverse? Wait: fio reverses
    // validity_distribution so region 0 has lowest validity (highest invalidation) and region N-1 has ~1.0.
    let waf = SprandomState::compute_waf(0.15);
    assert!((waf - (0.5 / 0.15 + 0.7)).abs() < 1e-12);
    let gc_v = SprandomState::compute_gc_validity(waf);
    assert!((gc_v - (1.0 - 1.0 / waf)).abs() < 1e-12);
    let dist = SprandomState::compute_validity_dist(100, 0.15);
    assert_eq!(dist.len(), 100);
    assert!(dist[0] <= dist[99]);
    assert!((dist[99] - 1.0).abs() < 1e-9);

    let mut spr = SprandomState::new(1024 * 1024, 4096, 0.15, 10, 0, 42).expect("spr init");
    let mut count = 0usize;
    while let Some(off) = spr.next_offset() {
        assert_eq!(off % 4096, 0);
        assert!(off < 1024 * 1024);
        count += 1;
        if count > 5000 {
            break;
        }
    }
    assert!(count > 256, "sprandom writes across physical capacity including invalidations");

    // active_range + NoRepeatMap + pick_dist + apply_compress_pct
    let (base, step, slots) = active_range(64 << 20, 4096, Some(8), Some(16), Some(8192));
    assert_eq!(base, 8 << 20);
    assert_eq!(step, 8192);
    assert_eq!(slots, (16 << 20) / 8192);

    let mut nr = NoRepeatMap::new(100, 123);
    let mut seen = std::collections::HashSet::new();
    for _ in 0..100 {
        assert!(seen.insert(nr.next()), "NoRepeatMap must visit every slot once before repeating");
    }
    assert_eq!(seen.len(), 100);

    let mut rng = Xor(99);
    for d in ["uniform", "zipf:1.2", "pareto:0.9", "normal:0.2"] {
        let s = pick_dist(&mut rng, 1000, Some(d));
        assert!(s < 1000, "pick_dist {d} out of range");
    }
    let mut buf = [0xFFu8; 100];
    apply_compress_pct(&mut buf, 60);
    assert_eq!(buf[TAG_BYTES..TAG_BYTES + 60].iter().filter(|&&b| b == 0).count(), 60);
    assert_eq!(buf[..TAG_BYTES].iter().filter(|&&b| b == 0xFF).count(), TAG_BYTES, "the tag bytes are never zeroed");
    assert_eq!(buf[TAG_BYTES + 60..].iter().filter(|&&b| b == 0xFF).count(), 100 - TAG_BYTES - 60);
}

#[test]
fn raw_gate_refuses_boot_or_missing_serial_or_formatted_writes() {
    let boot = sys::PhysicalGateInfo { disk_number: 0, model: "OS SSD".into(), serial: "SER0".into(), size: 1 << 40, sector_size: 512, logical_sector_size: 512, physical_sector_size: 4096, is_boot_system_paging: true, has_formatted_volume: true };
    assert!(check_raw_gate(&boot, false, "SER0", None).is_err(), "boot disk refused even for read");
    assert!(check_raw_gate(&boot, true, "SER0", Some("SER0")).is_err(), "boot disk refused for write");

    let formatted = sys::PhysicalGateInfo { disk_number: 1, model: "Data SSD".into(), serial: "SER1".into(), size: 1 << 40, sector_size: 512, logical_sector_size: 512, physical_sector_size: 4096, is_boot_system_paging: false, has_formatted_volume: true };
    // Windows allows reads of a non-boot formatted disk; Linux refuses them (a mounted, holder-backed or partitioned
    // disk is refused on every path), because an in-use disk must not be opened raw.
    #[cfg(windows)]
    assert!(check_raw_gate(&formatted, false, "SER1", None).is_ok(), "non-boot formatted disk allowed for read");
    #[cfg(unix)]
    assert!(check_raw_gate(&formatted, false, "SER1", None).is_err(), "Linux refuses raw reads of a formatted or mounted disk");
    assert!(check_raw_gate(&formatted, true, "SER1", Some("ERASE")).is_err(), "formatted disk refused for raw write");

    let raw_e18 = sys::PhysicalGateInfo { disk_number: 1, model: "MapIO Test SSD".into(), serial: "FIXTURE-RAW-SERIAL-01".into(), size: 2 << 40, sector_size: 512, logical_sector_size: 512, physical_sector_size: 4096, is_boot_system_paging: false, has_formatted_volume: false };
    assert!(check_raw_gate(&raw_e18, true, "FIXTURE-RAW-SERIAL-01", None).is_err(), "missing ERASE confirmation refused");
    assert!(check_raw_gate(&raw_e18, true, "FIXTURE-RAW-SERIAL-01", Some("WRONG")).is_err(), "wrong ERASE confirmation refused");
    #[cfg(windows)]
    assert!(check_raw_gate(&raw_e18, true, "FIXTURE-RAW-SERIAL-01", Some("ERASE")).is_ok(), "matching serial allowed on RAW non-boot disk");
    #[cfg(unix)]
    assert!(check_raw_gate(&raw_e18, true, "FIXTURE-RAW-SERIAL-01", Some("ERASE")).is_ok(), "Linux: a clean, matching, idle disk with the ERASE confirmation passes the write gate");
}

#[cfg(windows)]
#[test]
fn raw_gate_refusals_are_typed_and_only_the_serial_is_waived() {
    let mk = |boot: bool, formatted: bool, serial: &str| sys::PhysicalGateInfo { disk_number: 2, model: "M".into(), serial: serial.into(), size: 1 << 40, sector_size: 512, logical_sector_size: 512, physical_sector_size: 4096, is_boot_system_paging: boot, has_formatted_volume: formatted };
    let raw = mk(false, false, "S1");
    assert!(matches!(check_raw_gate_typed(&raw, true, "S1", None), Err(RawGateError::NeedsSerial(_))), "no ERASE confirmation is the waivable kind");
    assert!(recheck_raw_gate(&raw, true, "S1").is_ok(), "the run-time re-check waives only that");
    // A message that happens to contain the old match text must not be waived: only the type counts.
    let boot = mk(true, false, "S1");
    assert!(matches!(check_raw_gate_typed(&boot, true, "S1", None), Err(RawGateError::Refused(_))));
    assert!(recheck_raw_gate(&boot, true, "S1").is_err(), "boot disk is never waived");
    assert!(recheck_raw_gate(&mk(false, true, "S1"), true, "S1").is_err(), "a volume that appeared since run start is refused");
    assert!(recheck_raw_gate(&mk(false, false, "OTHER"), true, "S1").is_err(), "serial mismatch is refused");
    assert!(recheck_raw_gate(&mk(false, false, "S1"), false, "S1").is_ok(), "read-only passes");
}

#[test]
fn raw_range_reserves_edges_for_all_offsets() {
    assert!(raw_layout_has_partitions(&[0, 0, 0, 0, 1, 0, 0, 0]).unwrap(), "MBR partition must be refused");
    assert!(raw_layout_has_partitions(&[1, 0, 0, 0, 1, 0, 0, 0]).unwrap(), "GPT partition must be refused");
    assert!(!raw_layout_has_partitions(&[2, 0, 0, 0, 0, 0, 0, 0]).unwrap(), "RAW empty disk allowed");
    assert!(raw_layout_has_partitions(&[0; 7]).is_err());

    assert_eq!(parse_alignment_descriptor(&[28, 28, 0, 0, 512, 512, 0], 28).unwrap(), (512, 512));
    assert_eq!(parse_alignment_descriptor(&[28, 28, 0, 0, 512, 4096, 0], 28).unwrap(), (512, 4096));
    assert_eq!(parse_alignment_descriptor(&[28, 28, 0, 0, 4096, 4096, 0], 28).unwrap(), (4096, 4096));
    assert!(parse_alignment_descriptor(&[28, 28, 0, 0, 512, 4096, 512], 28).is_err(), "non-zero sector alignment offset refused");
    assert!(parse_alignment_descriptor(&[28, 28, 0, 0, 0, 4096, 0], 28).is_err(), "zero logical sector refused");
    assert!(parse_alignment_descriptor(&[28, 28, 0, 0, 512, 4096, 0], 24).is_err(), "truncated descriptor refused");

    let disk_size = 128 << 20;
    let size = raw_usable_size(disk_size, disk_size, 4096, RAW_EDGE_RESERVE).unwrap();
    assert_eq!(size, disk_size - 2 * RAW_EDGE_RESERVE);
    for (offset, range, align) in [(None, None, None), (Some(7), Some(19), Some(4096)), (Some(u64::MAX), None, None)] {
        let (base, step, count) = active_range(size, 4096, offset, range, align);
        let first = RAW_EDGE_RESERVE + base;
        let end = first + (count - 1) * step + 4096;
        assert!(first >= RAW_EDGE_RESERVE);
        assert!(end <= disk_size - RAW_EDGE_RESERVE);
    }
    assert!(raw_usable_size(2 * RAW_EDGE_RESERVE, disk_size, 4096, RAW_EDGE_RESERVE).is_err());
    assert!(raw_usable_size(disk_size, disk_size, 3000, RAW_EDGE_RESERVE).is_err());

    // Bounded raw SPRandom: even with overprovisioning, every emitted offset stays inside [RAW_EDGE_RESERVE, disk_size - RAW_EDGE_RESERVE).
    let mut spr = SprandomState::new(size, 4096, 0.15, 100, 0, 42).unwrap();
    assert!(spr.physical_size > size);
    let mut count = 0usize;
    while let Some(off) = spr.next_offset() {
        let abs = RAW_EDGE_RESERVE + off;
        assert!(abs >= RAW_EDGE_RESERVE && abs + 4096 <= disk_size - RAW_EDGE_RESERVE);
        count += 1;
        if count > 50_000 { break; }
    }
    assert!(count > 0);
}

#[test]
fn block_size_rules() {
    let gib = 1u64 << 30;
    assert!(check_block_size("t", 4096, gib).is_ok());
    assert!(check_block_size("t", 512, gib).is_ok());
    assert!(check_block_size("t", 1 << 20, gib).is_ok());
    assert!(check_block_size("t", 0, gib).is_err());
    assert!(check_block_size("t", 1000, gib).is_err());
    // No block-size ceiling: 512 MiB is accepted (its buffer is allocated when made, and a failure is reported then).
    assert!(check_block_size("t", 512 << 20, gib).is_ok(), "no 256 MiB block limit");
    assert!(check_block_size("t", 1 << 20, 4096).is_err(), "a block larger than the test file is refused");
}

#[test]
fn drive_and_path_rules() {
    assert!(sys::check_drive("").is_err());
    #[cfg(windows)]
    {
        assert!(sys::check_drive("C:\\Windows").is_err());
        assert!(sys::check_drive("C:\\Windows\\System32").is_err());
        assert!(sys::check_drive("\\\\server\\share").is_err());
        assert!(sys::check_drive("1:").is_err());
        assert!(sys::check_drive("C:").is_ok(), "the system drive is a local fixed drive");
        assert!(sys::test_dir("M:", "7-9").to_string_lossy().eq_ignore_ascii_case(r"M:\mapio-bench-7-9"));
    }
    #[cfg(unix)]
    {
        assert!(sys::check_drive("/tmp").is_ok());
        assert!(sys::check_drive(".").is_err());
        assert_eq!(sys::test_dir("/tmp", "7-9"), std::path::PathBuf::from("/tmp/mapio-bench-7-9"));
        assert_eq!(sys::test_dir("/", "7-9"), std::path::PathBuf::from("/mapio-bench-7-9"));
    }
}

#[cfg(windows)]
#[test]
fn completion_outcome() {
    let mut buf = [0u8; 4096];
    let mut s = sys::Slot::new(buf.as_mut_ptr(), 4096);
    s.ov.Internal = 0;
    s.ov.InternalHigh = 4096;
    assert!(sys::outcome(&s).is_ok());
    s.ov.InternalHigh = 512;
    assert!(sys::outcome(&s).unwrap_err().contains("short"));
    s.ov.Internal = 0xC000_0011; // STATUS_END_OF_FILE
    s.ov.InternalHigh = 0;
    assert!(sys::outcome(&s).unwrap_err().contains("C0000011"));
    s.ov.Internal = 0xC000_0185; // STATUS_IO_DEVICE_ERROR
    s.ov.InternalHigh = 4096;
    assert!(sys::outcome(&s).is_err());
}

#[test]
fn tuning_is_off_by_default_and_saved_only_when_on() {
    let t = Tuning::default();
    assert_eq!((t.loop_mode, t.stats, t.clock, t.priority, t.open, t.prealloc, t.cycles), (LoopMode::Batch, Stats::Full, Clock::Submit, Priority::Normal, OpenMode::Mapio, false, false));
    // App JSON without the key gets the defaults; a partial object fills the rest with defaults.
    let c: BenchConfig = serde_json::from_str(r#"{"drive":"M:","size_mb":64,"secs":5,"tests":[],"label":"t"}"#).unwrap();
    assert_eq!(c.tuning, Tuning::default());
    let p: BenchConfig = serde_json::from_str(r#"{"drive":"M:","size_mb":64,"secs":5,"tests":[],"label":"t","tuning":{"loop_mode":"lookaside"}}"#).unwrap();
    assert_eq!(p.tuning, Tuning { loop_mode: LoopMode::Lookaside, ..Tuning::default() });
    // A run record carries `tuning` only when a switch is on.
    assert!(serde_json::to_value(refused_record(cfg(1, 300, false, None))).unwrap().get("tuning").is_none());
    let on = Tuning { loop_mode: LoopMode::Lookaside, stats: Stats::Lean, clock: Clock::Batch, priority: Priority::AboveNormal, open: OpenMode::Diskspd, prealloc: true, cycles: true, ..Tuning::default() };
    let v = serde_json::to_value(refused_record(BenchConfig { tuning: on, ..cfg(1, 300, false, None) })).unwrap();
    assert_eq!(v["tuning"], serde_json::json!({"loop_mode": "lookaside", "stats": "lean", "clock": "batch", "priority": "above_normal", "open": "diskspd", "prealloc": true, "cycles": true}));
    assert_eq!((Priority::Normal.level(), Priority::AboveNormal.level(), Priority::Highest.level()), (None, Some(1), Some(2)), "THREAD_PRIORITY_ABOVE_NORMAL 1, HIGHEST 2");
}

#[test]
fn latency_definition_and_judging_follow_the_switches() {
    let d = Tuning::default();
    // At the defaults: exactly the old rule (sync, then per-entry or flush, else batch; per-entry and flush unjudged).
    assert_eq!(lat_stamp_of(false, false, false, &d), "batch");
    assert_eq!(lat_stamp_of(true, false, false, &d), "sync");
    assert_eq!(lat_stamp_of(false, true, false, &d), "per_entry");
    assert_eq!(lat_stamp_of(false, false, true, &d), "per_entry");
    assert_eq!(lat_stamp_of(true, false, true, &d), "sync");
    let lean = Tuning { stats: Stats::Lean, ..d };
    let turn = Tuning { clock: Clock::Batch, ..d };
    assert_eq!(lat_stamp_of(false, false, false, &lean), "none");
    assert_eq!(lat_stamp_of(true, false, false, &lean), "none");
    assert_eq!(lat_stamp_of(false, false, false, &turn), "turnaround");
    assert_eq!(lat_stamp_of(true, false, false, &turn), "sync", "the blocking path has no batch stamp to borrow");
    assert_eq!(lat_stamp_of(false, false, false, &Tuning { loop_mode: LoopMode::Lookaside, ..d }), "batch", "lookaside keeps the batch stamp");
    for (stamp, judged) in [("batch", true), ("sync", true), ("per_entry", false), ("none", false), ("turnaround", false)] {
        assert_eq!(qd_judged(stamp, false, false), judged, "{stamp}");
    }
    assert!(!qd_judged("batch", true, false) && !qd_judged("sync", false, true), "split-bytes and flush tests stay unjudged");
}

#[test]
fn diskspd_open_flags() {
    const R: u32 = 0x8000_0000;
    const W: u32 = 0x4000_0000;
    const RA: u32 = 0x0080;
    assert_eq!(open_access(OpenMode::Mapio, 100), R);
    assert_eq!(open_access(OpenMode::Mapio, 0), R | W, "MapIO's own handles always have read access");
    assert_eq!(open_access(OpenMode::Mapio, 70), R | W);
    assert_eq!(open_access(OpenMode::Diskspd, 100), R);
    assert_eq!(open_access(OpenMode::Diskspd, 0), W | RA, "write-only, plus attribute reads for the identity check");
    assert_eq!(open_access(OpenMode::Diskspd, 70), R | W);
    assert!(open_random_hint(OpenMode::Mapio) && !open_random_hint(OpenMode::Diskspd), "CDM passes no -fr");
}

#[test]
fn lookaside_waits_only_when_nothing_can_be_submitted() {
    assert_eq!(lookaside_wait_ms(3, true), 0, "requests ready: look without waiting");
    assert_eq!(lookaside_wait_ms(0, true), 100, "every request in flight: block");
    assert_eq!(lookaside_wait_ms(3, false), 100, "stopping: nothing more is submitted, block for the rest");
}

#[test]
fn lean_counting_gives_the_same_throughput_as_full_accounting() {
    let (bins_a, bins_b) = (Bins::new(), Bins::new());
    let (mut a, mut b) = (WorkerAcc::new(), WorkerAcc::new());
    for i in 0..1000u64 {
        let bin = (i / 300) as usize;
        let rd = i % 3 != 0;
        a.record(bin, 20.0 + (i % 7) as f64, None, 20.0, rd, 4096, &bins_a);
        b.count(bin, rd, 4096, &bins_b);
    }
    a.flush(&bins_a);
    b.flush(&bins_b);
    assert_eq!((a.br, a.bw, a.or_, a.ow), (b.br, b.bw, b.or_, b.ow));
    let get = |x: &Bins| (x.bytes_vec(), x.ops_vec());
    assert_eq!(get(&bins_a), get(&bins_b), "same bins, so the same MB/s and series");
    assert!(b.hist.iter().all(|&v| v == 0) && b.sum_us == 0.0 && b.busy_us == 0.0 && b.max_us == 0.0, "lean records no latency");
}

#[test]
fn intended_latency_records_stall_and_submit_histogram() {
    let bins = Bins::new();
    let mut acc = WorkerAcc::new();
    // 100 paced requests at 10 ms intervals (100 IOPS): 99 complete in 100 us, 1 stalls for 50 ms.
    let t0 = Instant::now();
    let mut pacer = Pacer::new(t0, Some(100), None, 4096, 1, None);
    let mut clock_ms = 0u64;
    for i in 0..100u64 {
        let due = pacer.peek_due(None).unwrap();
        let due_ms = due.saturating_duration_since(t0).as_millis() as u64;
        let submit_ms = clock_ms.max(due_ms);
        pacer.commit(t0 + Duration::from_millis(submit_ms), t0);
        let service_us = if i == 50 { 50_000.0 } else { 100.0 };
        let done_us = (submit_ms as f64) * 1000.0 + service_us;
        clock_ms = (done_us / 1000.0).ceil() as u64;
        let intended_us = (done_us - (due_ms as f64) * 1000.0).max(service_us);
        acc.record(0, intended_us, Some(service_us), service_us, true, 4096, &bins);
    }
    let s = spec("paced_stall");
    let w = WorkerOut { acc, secs: 1.0, traffic: Traffic::default(), info: WorkerInfo::default(), cpu_ok: true, leaked: false };
    let r = build_result(PassInput { bins: vec![100; 10], ..input(&s, vec![w], "batch") });
    assert!(r.max_us >= 50_000.0, "intended-time max must reflect the 50 ms stall, got {}", r.max_us);
    assert!(r.submit_p99_us.unwrap() < 10_000.0, "submit-time p99 stays near normal service time, got {:?}", r.submit_p99_us);
    assert!(!r.submit_hist.is_empty());

    // Think-time is None on initial fill and applies after completion.
    let p2 = Pacer::new(t0, None, None, 4096, 1, Some(5000));
    assert!(p2.peek_due(None).is_none());
    assert!(p2.next_think_ready(t0).is_some());
}

#[test]
fn worker_info_saves_cycles_only_when_measured() {
    assert!(serde_json::to_value(WorkerInfo::default()).unwrap().get("cycles").is_none());
    assert_eq!(serde_json::to_value(WorkerInfo { cycles: Some(42), ..Default::default() }).unwrap()["cycles"].as_u64(), Some(42));
    assert!(serde_json::to_value(WorkerInfo::default()).unwrap().get("last_io_completion_s").is_none());
    assert_eq!(serde_json::to_value(WorkerInfo { last_io_completion_s: Some(12.5), ..Default::default() }).unwrap()["last_io_completion_s"].as_f64(), Some(12.5));
}

#[test]
fn raw_disk_results_carry_the_exclusive_is_lock_state_note() {
    let mut flags = Vec::new();
    push_target_flags(&mut flags, true, true, true);
    assert_eq!(flags, vec![FLAG_EXCLUSIVE_IS_LOCK_STATE.to_string()], "a raw write run checked for volumes: marked, not called cached");
    // A raw read run did not check for volumes on Windows, so it must not claim it did.
    let mut read_run = Vec::new();
    push_target_flags(&mut read_run, true, true, false);
    assert!(!read_run.contains(&FLAG_EXCLUSIVE_IS_LOCK_STATE.to_string()), "a read run never says volumes were checked");
    #[cfg(windows)]
    assert_eq!(read_run, vec![FLAG_RAW_READ_VOLUMES_UNCHECKED.to_string()], "Windows read-only runs say volumes were not checked");
    // The volume check belongs to the run: a read test inside a run that also writes was checked, so it must not say
    // otherwise (the old per-test rule flagged it).
    let mut mixed_read = Vec::new();
    push_target_flags(&mut mixed_read, true, true, true);
    assert_eq!(mixed_read, vec![FLAG_EXCLUSIVE_IS_LOCK_STATE.to_string()], "a read row of a checked run carries the lock-state note and no unchecked note");
    let mut file_run = Vec::new();
    push_target_flags(&mut file_run, true, false, false);
    assert!(file_run.is_empty(), "a clean file run carries neither flag");
    let mut cached = Vec::new();
    push_target_flags(&mut cached, false, false, false);
    assert_eq!(cached, vec![FLAG_CACHED_OPEN_SUSPECTED.to_string()]);
}

#[test]
fn a_hold_ends_in_the_right_flags_and_only_a_failed_restore_is_an_error() {
    let rows = || vec![pass(1.0, 0, 0, "w"), pass(1.0, 0, 0, "r")];
    let has = |r: &[TestResult], f: &str| r.iter().all(|x| x.flags.iter().any(|y| y == f));
    let none = |r: &[TestResult], f: &str| r.iter().all(|x| !x.flags.iter().any(|y| y == f));
    let mut r = rows();
    assert_eq!(apply_hold_end(&mut r, &HoldEnd::NotHeld), None);
    assert!(none(&r, FLAG_RAW_TARGET_HELD_OFFLINE) && none(&r, FLAG_RAW_TARGET_HOLD_LOST) && none(&r, FLAG_DISK_LEFT_OFFLINE), "no hold, no claim");
    assert_eq!(apply_hold_end(&mut r, &HoldEnd::Restored), None);
    assert!(has(&r, FLAG_RAW_TARGET_HELD_OFFLINE));
    let mut lost = rows();
    assert_eq!(apply_hold_end(&mut lost, &HoldEnd::Lost), None, "a lost hold is a note, not an error");
    assert!(has(&lost, FLAG_RAW_TARGET_HOLD_LOST) && none(&lost, FLAG_RAW_TARGET_HELD_OFFLINE), "it must not claim a hold it did not have");
    let mut gone = rows();
    assert_eq!(apply_hold_end(&mut gone, &HoldEnd::Gone), None, "an unplugged disk is a note too");
    assert!(has(&gone, FLAG_RAW_TARGET_HOLD_LOST) && none(&gone, FLAG_RAW_TARGET_HELD_OFFLINE));
    let mut moved = rows();
    let msg = apply_hold_end(&mut moved, &HoldEnd::Moved).expect("a moved disk is a run error: the CLI prints it");
    assert!(msg.contains("Disk Management") && msg.contains("may still be offline"), "{msg}");
    assert!(has(&moved, FLAG_RAW_TARGET_HOLD_MOVED) && none(&moved, FLAG_RAW_TARGET_HELD_OFFLINE) && none(&moved, FLAG_RAW_TARGET_HOLD_LOST));
    let mut bad = rows();
    assert_eq!(apply_hold_end(&mut bad, &HoldEnd::RestoreFailed("still offline".into())).as_deref(), Some("still offline"));
    assert!(has(&bad, FLAG_DISK_LEFT_OFFLINE) && none(&bad, FLAG_RAW_TARGET_HELD_OFFLINE));
    let mut again = bad.clone();
    apply_hold_end(&mut again, &HoldEnd::RestoreFailed("x".into()));
    assert_eq!(again[0].flags.iter().filter(|f| *f == FLAG_DISK_LEFT_OFFLINE).count(), 1, "no duplicate flag");
    // The error text the UI and the CLI show.
    assert_eq!(combine_run_error(None, None), None);
    assert_eq!(combine_run_error(Some("boom"), None).as_deref(), Some("boom"));
    assert_eq!(combine_run_error(None, Some("still offline")).as_deref(), Some("still offline"));
    assert_eq!(combine_run_error(Some("boom"), Some("still offline")).as_deref(), Some("boom still offline"));
}

#[test]
fn a_run_that_left_the_disk_offline_is_worth_saving_even_with_no_rows() {
    let base = BenchRun { status: "failed".into(), ..Default::default() };
    assert!(!worth_saving(&base));
    assert!(worth_saving(&BenchRun { disk_left_offline: true, ..base }), "the user must be able to find out which disk is offline");
}

#[test]
fn the_new_flags_have_labels_and_the_old_label_keeps_its_old_claim() {
    // The labels live in the UI file; this only checks they exist and that old runs are not described as offline.
    let ts = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../src/benchValidity.ts")).unwrap();
    for f in [FLAG_RAW_TARGET_HELD_OFFLINE, FLAG_RAW_TARGET_HOLD_LOST, FLAG_RAW_TARGET_HOLD_MOVED, FLAG_DISK_LEFT_OFFLINE, FLAG_DISK_LEFT_OFFLINE_FORMAT, FLAG_RAW_TARGET_HOLD_MOVED_FORMAT, FLAG_RAW_TARGET_HOLD_LOST_FORMAT, FLAG_RAW_TARGET_HOLD_LOST_SANITIZE, FLAG_RAW_TARGET_HOLD_MOVED_SANITIZE, FLAG_DISK_LEFT_OFFLINE_SANITIZE, FLAG_PASSTHROUGH_NOT_OVERLAPPED, FLAG_PASSTHROUGH_WINDOWS_SERIALIZED, FLAG_CACHE_CLIFF_REACHED, FLAG_NOT_RECOVERED, FLAG_WRITE_BYTE_CAP, FLAG_FLOOR_NOT_REACHED] {
        assert!(ts.contains(&format!("{f}:")), "benchValidity.ts has a label for {f}");
    }
    let old = ts.lines().find(|l| l.trim_start().starts_with("exclusive_is_lock_state:")).unwrap();
    assert!(old.contains("nothing was held open") && !old.contains("offline"), "{old}");
}

#[test]
fn compress_target_holds_after_the_write_tag() {
    // The write tag lives in the first 16 bytes of each 4 KiB unit; the zeroed share must still be the requested one.
    let len = 16 * 4096;
    for pct in [0u32, 25, 60, 90, 100] {
        let mut buf = vec![0x5Au8; len];
        apply_compress_pct(&mut buf, pct);
        tag_block(&mut buf, 5, 9, 0);
        let mut zeros = 0usize;
        for unit in buf.chunks(4096) {
            let want = ((4096 * pct as usize + 50) / 100).min(4096 - 16);
            let z = unit[16..].iter().filter(|&&b| b == 0).count();
            assert_eq!(z, want, "pct {pct}: zeroed bytes after the tag");
            zeros += z;
        }
        let share = 100.0 * zeros as f64 / len as f64;
        assert!((share - pct as f64).abs() <= 0.5 || pct > 99, "pct {pct}: measured {share:.2}% zeros of the buffer");
    }
}


#[test]
fn a_stop_after_a_measured_pass_keeps_the_passes_measured_and_flags_them() {
    // the owner, 2026-12-01: never throw results away. Pass 1 of 3 finished, then Stop: the row keeps pass 1, flagged partial.
    let stop = AtomicBool::new(false);
    let mut calls = 0;
    let r = run_passes(plan(false, 3, 0), || {
        calls += 1;
        stop.store(true, Ordering::Relaxed);
        Ok(timed(1.0, 100.0, "x"))
    }, |_| {}, || stop.load(Ordering::Relaxed)).expect("the measured pass is kept");
    assert_eq!(calls, 1, "no pass starts after the stop");
    assert!(r.flags.iter().any(|f| f == "stopped_partial"), "{:?}", r.flags);
}

#[test]
fn a_stop_mid_row_keeps_the_measured_window_flagged_partial() {
    // the owner, 2026-12-01: never throw results away. A 30 s row stopped after about a second returns what it measured.
    let dir = crate::bench::test_root().join(format!("mapio-stop-keep-{}-{}", std::process::id(), now_ms()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("mapio-bench.tmp");
    let stop = Arc::new(AtomicBool::new(false));
    let traffic = Arc::new(std::sync::Mutex::new(Traffic::default()));
    let mut opts = Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, unbuffered: false, write_through: false, pattern: "random".into(), ident: None, physical: None, raw_edge: 0, volumes_checked: false, error_log: None, existing: false, affinity: Affinity::None, affinity_start: 0, affinity_list: vec![], topology: None, per_entry_stamp: false, sync_q1: false, tuning: Tuning::default(), buffers: BufPlan::default() };
    let size = 8 << 20;
    opts.ident = Some(prepare(&path, size, &opts, 42, &stop, &traffic, &|_| {}).unwrap());
    let s = TestSpec { name: "stopped read".into(), bs: 4096, qd: 4, threads: 1, seq: false, read_pct: 100, secs: Some(30), ..Default::default() };
    let s2 = stop.clone();
    let t = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(1200));
        s2.store(true, Ordering::Relaxed);
    });
    let r = run_test(&path, size, 1, &s, &opts, 42, &stop, &traffic, None, |_, _, _| {});
    t.join().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let r = r.expect("a stopped row is kept, not discarded");
    assert!(r.flags.iter().any(|f| f == "stopped_partial"), "{:?}", r.flags);
    assert!(r.secs < 10.0 && r.ops_r > 0, "the window ends at the stop: {} s, {} reads", r.secs, r.ops_r);
}
