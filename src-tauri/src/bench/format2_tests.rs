//! Result format 2 (2026-12-02, "never throw data away"): old records still load, and every field format 2 added is
//! filled and saved. Device-free: mock worker accumulators, `build_result`, `combine_passes` and the timeline only.
use super::timeline::{Bins, Drained};
use super::*;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../scripts/checks/fixtures");

fn spec(name: &str, read_pct: u32) -> TestSpec {
    TestSpec { name: name.into(), bs: 4096, qd: 4, threads: 1, read_pct, ..Default::default() }
}

fn input<'a>(s: &'a TestSpec, workers: Vec<WorkerOut>, bins: Vec<u64>, bin_ops: Vec<u64>) -> PassInput<'a> {
    PassInput { spec: s, el: 1.0, workers, bins, lat_stamp: "batch", judge_qd: true, affinity: Affinity::None, affinity_start: 0, affinity_note: None, pattern: "random", sys_cpu: vec![], steady: None, steady_at: 0.0, start_wall: 1, end_wall: 2, split: false, sec_lat: vec![], sec_ns: vec![], point_bins: 1, sec_span: 1, sec_total: 0, late_bytes: 0, bin_ops, late_ops: 0, first_done_s: None }
}

fn out(acc: WorkerAcc) -> WorkerOut {
    WorkerOut { acc, secs: 1.0, traffic: Traffic::default(), info: WorkerInfo { qd: 4, ..Default::default() }, cpu_ok: true, leaked: false }
}

/// A worker that did `n` reads at `r_us` and `n` writes at `w_us`, 4 KiB each, all in bin 0.
fn mixed_acc(n: u64, r_us: f64, w_us: f64) -> WorkerAcc {
    let bins = Bins::new();
    let mut a = WorkerAcc::new();
    for _ in 0..n {
        a.record(0, r_us, None, 0.0, true, 4096, &bins);
        a.record(0, w_us, None, 0.0, false, 4096, &bins);
    }
    a.flush(&bins);
    a
}

#[test]
fn old_result_fixtures_still_load_as_format_1() {
    let mut seen = 0;
    for name in ["sample-win-native-result.json", "sample-win-pt2-result.json", "tel-result.json", "compare/sample-linux-pt-result.json", "compare/sample-linux-tel-result.json"] {
        let path = std::path::Path::new(FIXTURES).join(name);
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        let run: BenchRun = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{name} no longer loads: {e}"));
        assert_eq!(run.format_version, LEGACY_FORMAT_VERSION, "{name}: a record without format_version is format 1");
        assert!(!run.results.is_empty(), "{name}");
        assert!(run.series_files.is_empty());
        for r in &run.results {
            assert!(r.hist_r.is_empty() && r.lat_r.is_none() && r.slat.is_none() && r.series_ops.is_empty(), "{name}: no format 2 field is invented");
            assert!(r.pass_detail.iter().all(|p| p.lat.is_none() && p.series_file.is_none()));
            assert!(r.workers.iter().all(|w| w.lat.is_none() && w.mbps.is_none()));
        }
        // And it saves back without the new keys it never had.
        let v = serde_json::to_value(&run.results[0]).unwrap();
        for k in ["hist_r", "hist_w", "lat_r", "lat_w", "slat", "clat", "series_ops", "series_file_bins"] {
            assert!(v.get(k).is_none(), "{name}: {k}");
        }
        seen += 1;
    }
    assert!(seen >= 3, "the g-native, g-pt2 and tel fixtures are in scripts/checks/fixtures");
}

#[test]
fn a_new_run_record_says_format_2_and_lists_its_series_files() {
    let run = BenchRun { format_version: RESULT_FORMAT_VERSION, series_files: vec!["a.bins.jsonl".into(), "b.bins.jsonl".into()], ..Default::default() };
    let v = serde_json::to_value(&run).unwrap();
    assert_eq!(v["format_version"], 2);
    assert_eq!(v["series_files"].as_array().map(Vec::len), Some(2));
    let back: BenchRun = serde_json::from_value(v).unwrap();
    assert_eq!(back.format_version, 2);
}

#[test]
fn a_mixed_row_keeps_read_and_write_latency_apart() {
    let s = spec("mix", 50);
    let r = build_result(input(&s, vec![out(mixed_acc(1000, 50.0, 800.0))], vec![0; 10], vec![]));
    assert_eq!((r.hist_r.len(), r.hist_w.len()), (192, 192));
    assert!(r.hist_r.iter().zip(&r.hist_w).zip(&r.hist).all(|((a, b), c)| a + b == *c));
    let (lr, lw) = (r.lat_r.clone().unwrap(), r.lat_w.clone().unwrap());
    assert_eq!((lr.ops, lw.ops), (1000, 1000));
    assert!((lr.avg_us - 50.0).abs() < 1e-6 && (lw.avg_us - 800.0).abs() < 1e-6);
    assert!(lr.p99_us < 60.0 && lw.p50_us > 700.0, "reads and writes have their own tails: {} / {}", lr.p99_us, lw.p50_us);
    assert_eq!((lr.max_us, lw.max_us), (50.0, 800.0));
    assert!(!lr.hist64.is_empty() && lr.hist.is_empty(), "fine histogram kept sparse; the 8-per-octave one is hist_r");
    // A read-only row has no split.
    let ro = spec("ro", 100);
    let bins = Bins::new();
    let mut a = WorkerAcc::new();
    a.record(0, 10.0, None, 0.0, true, 4096, &bins);
    let r1 = build_result(input(&ro, vec![out(a)], vec![0; 10], vec![]));
    assert!(r1.hist_r.is_empty() && r1.lat_r.is_none() && r1.lat_w.is_none());
}

#[test]
fn slat_clat_and_trim_keep_their_distributions() {
    let mut s = spec("trim", 100);
    s.trim_mix_pct = Some(10);
    let mut a = mixed_acc(10, 20.0, 20.0);
    for _ in 0..99 {
        a.record_split(4.0, 100.0);
    }
    a.record_split(4.0, 9000.0);
    a.record_trim(300.0, "test");
    a.record_trim(5000.0, "test");
    let r = build_result(input(&s, vec![out(a)], vec![0; 10], vec![]));
    let (sl, cl) = (r.slat.clone().unwrap(), r.clat.clone().unwrap());
    assert_eq!((sl.ops, cl.ops, sl.hist.len()), (100, 100, 192));
    assert_eq!(cl.max_us, 9000.0);
    assert!(cl.p50_us < 120.0 && cl.p999_us > 8000.0, "clat tail kept: {} / {}", cl.p50_us, cl.p999_us);
    assert_eq!(r.slat_avg_us, Some(sl.avg_us), "the old averages are unchanged");
    let tm = r.trim_mix.clone().unwrap();
    assert_eq!((tm.ops, tm.hist.iter().sum::<u64>(), tm.hist.len()), (2, 2, 192));
}

#[test]
fn each_worker_saves_its_bytes_speed_and_latency() {
    let s = TestSpec { threads: 2, ..spec("w", 50) };
    let r = build_result(input(&s, vec![out(mixed_acc(100, 50.0, 60.0)), out(mixed_acc(300, 500.0, 600.0))], vec![0; 10], vec![]));
    let (a, b) = (&r.workers[0], &r.workers[1]);
    assert_eq!((a.bytes_r, a.bytes_w, b.bytes_r), (100 * 4096, 100 * 4096, 300 * 4096));
    assert_eq!(a.mbps, Some(200.0 * 4096.0), "bytes over the 1 s window");
    let (la, lb) = (a.lat.clone().unwrap(), b.lat.clone().unwrap());
    assert_eq!((la.ops, lb.ops), (200, 600));
    assert!(la.p99_us < 70.0 && lb.p50_us > 400.0, "the slow worker is visible");
    let v = serde_json::to_value(a).unwrap();
    assert!(v["lat"]["hist64"].is_array() && v["lat"].get("hist").is_none(), "per-worker histogram kept sparse only");
}

#[test]
fn every_pass_keeps_its_full_latency_and_series_file() {
    let s = spec("p", 50);
    let pass = |n: u64, us: f64, file: &str| {
        let mut r = build_result(input(&s, vec![out(mixed_acc(n, us, us * 2.0))], vec![4096; 10], vec![7; 10]));
        r.series_file = Some(file.into());
        r
    };
    let warm = pass(100, 900.0, "warm.bins.jsonl");
    let b = super::runner::combine_passes(Some(warm), vec![pass(500, 100.0, "p1.bins.jsonl"), pass(500, 50.0, "p2.bins.jsonl")]).unwrap();
    assert_eq!(b.pass_detail.len(), 3);
    let names: Vec<_> = b.pass_detail.iter().map(|p| p.series_file.clone().unwrap()).collect();
    assert_eq!(names, ["warm.bins.jsonl", "p1.bins.jsonl", "p2.bins.jsonl"], "every pass names its file, warm-up included");
    let w = b.pass_detail[0].lat.clone().expect("the warm-up's latency is kept");
    assert_eq!((w.ops, w.hist.len()), (200, 192));
    assert!(!w.hist64.is_empty() && w.p95_us > 800.0 && w.p999_us > 0.0);
    assert!(b.pass_detail.iter().all(|p| p.lat_r.is_some() && p.hist_r.len() == 192 && p.series_ops == vec![7; 10]));
}

#[test]
fn per_point_ops_reach_the_result_with_their_tail() {
    let s = spec("ops", 100);
    let mut i = input(&s, vec![out(mixed_acc(5, 10.0, 10.0))], vec![100; 12], (1..=12).collect());
    i.el = 1.0;
    i.late_ops = 3;
    let r = build_result(i);
    assert_eq!(r.series_ops, (1..=10).collect::<Vec<u64>>(), "the same whole points as series");
    assert_eq!(r.series_tail_ops, Some(11 + 12 + 3));
}

#[test]
fn the_series_file_has_the_read_split_and_every_tick_at_full_resolution() {
    let Some(dir) = super::scratch_dir("format2_series") else { return };
    let _ = super::timeline::take_opened();
    let mut d = Drained::new();
    d.split_rw = true;
    d.open_file(Ok(&dir), "f2.bins.jsonl");
    let mut ticks = Vec::new();
    for i in 0..50u64 {
        // What the runner's tick reports for a bin: (t, bytes x 10 per s, ops x 10 per s), from the same (bytes, ops).
        ticks.push((i as f64 / 10.0, (i * 1000) as f64 * 10.0, (i * 2) as f64 * 10.0));
        d.push_bin_rw(i * 1000, i * 2, (i * 600, i), None);
    }
    d.finish();
    assert_eq!(super::timeline::take_opened(), vec!["f2.bins.jsonl".to_string()]);
    let text = std::fs::read_to_string(dir.join("f2.bins.jsonl")).unwrap();
    let mut k = 0;
    let mut marks = 0;
    for line in text.lines() {
        let v: serde_json::Value = serde_json::from_str(line).unwrap();
        if let Some(b) = v.get("bin").and_then(|x| x.as_u64()) {
            let (t, bps, iops) = ticks[k];
            assert_eq!(b as f64 / 10.0, t);
            assert_eq!(v["bytes"].as_u64().unwrap() as f64 * 10.0, bps, "every live tick is in the file");
            assert_eq!(v["ops"].as_u64().unwrap() as f64 * 10.0, iops);
            assert_eq!((v["bytes_r"].as_u64(), v["ops_r"].as_u64()), (Some(b * 600), Some(b)));
            k += 1;
        } else if v.get("kept_point_ms").is_some() {
            marks += 1;
        }
    }
    assert_eq!(k, 50, "every bin at full resolution in the file");
    assert_eq!((marks, d.factor), (0, 1), "the kept series is not coarsened: no mark, one bin per point");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn health_log_gives_the_smart_fields_format_2_adds() {
    let mut d = vec![0u8; 512];
    d[1..3].copy_from_slice(&301u16.to_le_bytes());
    d[3] = 100;
    d[4] = 10;
    d[5] = 3;
    d[96..112].copy_from_slice(&77u128.to_le_bytes());
    d[112..128].copy_from_slice(&1234u128.to_le_bytes());
    d[128..144].copy_from_slice(&5678u128.to_le_bytes());
    d[144..160].copy_from_slice(&42u128.to_le_bytes());
    d[176..192].copy_from_slice(&9u128.to_le_bytes());
    d[200..202].copy_from_slice(&310u16.to_le_bytes());
    d[214..216].copy_from_slice(&320u16.to_le_bytes());
    let h = super::telemetry::parse_health(&d).unwrap();
    assert_eq!((h.available_spare, h.available_spare_threshold, h.percentage_used), (100, 10, 3));
    assert_eq!((h.controller_busy_min, h.power_cycles, h.power_on_hours, h.unsafe_shutdowns, h.error_log_entries), (77, 1234, 5678, 42, 9));
    assert_eq!(h.temp_sensors_k, [310, 0, 0, 0, 0, 0, 0, 320]);
    // A sample carrying them round-trips through the telemetry line format; old lines without them still load.
    let s = super::telemetry::Sample { power_on_hours: Some(5678), unsafe_shutdowns: Some(42), available_spare: Some(100), temp1_c: Some(36.85), ..Default::default() };
    let back: super::telemetry::Sample = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
    assert_eq!(back, s);
    let old: super::telemetry::Sample = serde_json::from_str(r#"{"t_s":1.0,"at_ms":5,"temp_c":30.0}"#).unwrap();
    assert!(old.power_on_hours.is_none() && old.temp1_c.is_none());
}
