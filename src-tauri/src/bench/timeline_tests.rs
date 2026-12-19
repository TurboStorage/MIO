//! Uncap pass B: a real row on a scratch file with a tiny injected segment (1 s), so a few seconds cross many segment
//! boundaries; the kept series keeps every point (no coarsening). The series file must hold every measured byte and
//! request, the live table must stay a few segments, and the steady rounds (read from the live segments) must equal
//! what the file says each round moved: a segment dropped too early would read as an empty round.
use super::runner::run_test;
use super::worker::Opts;
use super::*;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

const MIB: u64 = 1 << 20;

struct Lines {
    bin_bytes: Vec<u64>,
    bin_ops: Vec<u64>,
    sec_ops: u64,
    /// Format 2: read bytes and requests per bin (mixed rows), and any kept-series coarsening mark (none is written now).
    bin_bytes_r: Vec<u64>,
    bin_ops_r: Vec<u64>,
    coarsen_marks: usize,
}

fn read_series(path: &std::path::Path) -> Lines {
    let text = std::fs::read_to_string(path).unwrap();
    let mut l = Lines { bin_bytes: Vec::new(), bin_ops: Vec::new(), sec_ops: 0, bin_bytes_r: Vec::new(), bin_ops_r: Vec::new(), coarsen_marks: 0 };
    for line in text.lines() {
        let v: serde_json::Value = serde_json::from_str(line).unwrap();
        if let Some(i) = v.get("bin").and_then(|b| b.as_u64()) {
            assert_eq!(i as usize, l.bin_bytes.len(), "bins are written in order, none missing");
            l.bin_bytes.push(v["bytes"].as_u64().unwrap());
            l.bin_ops.push(v["ops"].as_u64().unwrap());
            if let (Some(b), Some(o)) = (v.get("bytes_r").and_then(|x| x.as_u64()), v.get("ops_r").and_then(|x| x.as_u64())) {
                l.bin_bytes_r.push(b);
                l.bin_ops_r.push(o);
            }
        } else if v.get("sec").is_some() {
            l.sec_ops += v["ops"].as_u64().unwrap();
        } else if v.get("kept_point_ms").is_some() {
            l.coarsen_marks += 1;
        }
    }
    l
}

fn run_row(tag: &str, spec: TestSpec, series: bool) -> Option<(TestResult, Option<Lines>, usize)> {
    let root = super::scratch_dir(tag)?;
    let dir = root.join(format!("mapio-tl-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("scratch.bin");
    let sdir = dir.join("series");
    std::fs::create_dir_all(&sdir).unwrap();
    let mut o = Opts { flush_timeout_s: None, series_dir: if series { Ok(sdir.clone()) } else { Err("no series folder was given".into()) }, trace_dir: None, unbuffered: false, write_through: false, pattern: "random".into(), ident: None, physical: None, raw_edge: 0, volumes_checked: false, error_log: None, existing: false, affinity: Affinity::None, affinity_start: 0, affinity_list: vec![], topology: None, per_entry_stamp: false, sync_q1: false, tuning: Tuning::default(), buffers: BufPlan::default() };
    let stop = Arc::new(AtomicBool::new(false));
    let traffic = Arc::new(std::sync::Mutex::new(Traffic::default()));
    // 1 s segments.
    super::timeline::PLAN.with(|c| c.set(1));
    super::timeline::PEAK_SEGS.with(|c| c.set(0));
    let r = super::worker::prepare(&file, 8 * MIB, &o, 7, &stop, &traffic, &|_| {}).and_then(|id| {
        o.ident = Some(id);
        run_test(&file, 8 * MIB, 1, &spec, &o, 7, &stop, &traffic, None, |_, _, _| {})
    });
    super::timeline::PLAN.with(|c| c.set(0));
    let peak = super::timeline::PEAK_SEGS.with(|c| c.get());
    let r = r.expect("the row runs");
    let in_dir = r.series_file_dir.as_ref().map(std::path::PathBuf::from).unwrap_or(sdir.clone());
    let lines = r.series_file.as_ref().map(|n| read_series(&in_dir.join(n)));
    let _ = std::fs::remove_dir_all(&dir);
    Some((r, lines, peak))
}

#[test]
fn a_long_row_on_small_segments_keeps_every_byte_in_its_series_file() {
    let spec = TestSpec { name: "tl plain".into(), bs: 4096, qd: 4, threads: 2, read_pct: 70, secs: Some(5), ..Default::default() };
    let Some((r, lines, peak)) = run_row("tl_plain", spec, true) else { return };
    let l = lines.expect("a series file was written");
    assert_eq!(l.bin_bytes.iter().sum::<u64>(), r.bytes_r + r.bytes_w, "file bins hold every measured byte");
    assert_eq!(l.bin_ops.iter().sum::<u64>(), r.ops_r + r.ops_w, "and every measured request");
    assert_eq!(l.sec_ops, r.ops_r + r.ops_w, "file seconds hold every measured latency");
    assert_eq!(r.lat_per_s.iter().map(|s| s.ops).sum::<u64>(), r.ops_r + r.ops_w, "kept latency rows too");
    assert!(l.bin_bytes.len() >= 50, "5 s is 50 bins at full resolution in the file, got {}", l.bin_bytes.len());
    // The kept series keeps every 100 ms bin: its bytes add up with the tail.
    assert_eq!(r.series_ms, None, "100 ms points (None = the 100 ms base), none coarsened");
    let kept: f64 = r.series.iter().sum::<f64>() * 0.1 + r.series_tail_bytes.unwrap_or(0) as f64;
    assert!((kept - (r.bytes_r + r.bytes_w) as f64).abs() < 1.0, "kept series x 0.1 s + tail = measured bytes ({kept})");
    assert!(r.lat_per_s.iter().all(|s| s.span_s.is_none()), "one latency row per second (None = the 1 s base), none coarsened");
    assert!(peak <= 3, "the live table stays a few 1 s segments, peak {peak}");
    assert!(!r.flags.iter().any(|f| f == "series_late" || f == "series_not_saved"), "{:?}", r.flags);
    // Format 2 on a real mixed row.
    assert_eq!(l.bin_bytes_r.len(), l.bin_bytes.len(), "every bin of a mixed row carries its read part");
    assert_eq!(l.bin_bytes_r.iter().sum::<u64>(), r.bytes_r, "file read bytes = measured read bytes");
    assert_eq!(l.bin_ops_r.iter().sum::<u64>(), r.ops_r, "file read requests = measured read requests");
    assert_eq!(l.coarsen_marks, 0, "no coarsening mark: the kept series is not coarsened");
    assert_eq!(r.series_file_bins, Some(l.bin_bytes.len() as u64));
    assert_eq!(r.series_ops.len(), r.series.len());
    assert_eq!(r.series_ops.iter().sum::<u64>() + r.series_tail_ops.unwrap_or(0), r.ops_r + r.ops_w, "kept ops + tail = measured ops");
    let (hr, hw) = (&r.hist_r, &r.hist_w);
    assert_eq!(hr.len(), 192);
    assert!(hr.iter().zip(hw).zip(&r.hist).all(|((a, b), c)| a + b == *c), "hist_r + hist_w = hist");
    assert_eq!(r.lat_r.as_ref().map(|d| d.ops), Some(r.ops_r));
    assert_eq!(r.lat_w.as_ref().map(|d| d.ops), Some(r.ops_w));
    assert_eq!(r.workers.len(), 2);
    assert_eq!(r.workers.iter().map(|w| w.bytes_r + w.bytes_w).sum::<u64>(), r.bytes_r + r.bytes_w);
    assert!(r.workers.iter().all(|w| w.lat.as_ref().is_some_and(|d| d.ops == w.ops) && w.mbps.is_some()));
    assert!(super::timeline::opened_so_far().contains(r.series_file.as_ref().unwrap()), "the run's list names the file");
}

#[test]
fn steady_rounds_read_from_live_segments_match_the_series_file() {
    let spec = TestSpec { name: "tl steady".into(), bs: 4096, qd: 4, threads: 1, read_pct: 100, secs: Some(5), steady: Some(1), cap: Some(5), ..Default::default() };
    let Some((r, lines, peak)) = run_row("tl_steady", spec, true) else { return };
    let l = lines.expect("a series file was written");
    let rounds = r.steady_rounds.clone().expect("steady rounds");
    assert!(rounds.len() >= 4, "about five 1 s rounds, got {}", rounds.len());
    for (k, avg) in rounds.iter().enumerate() {
        let from_file: u64 = l.bin_bytes[k * 10..(k + 1) * 10].iter().sum();
        assert_eq!(*avg, from_file as f64, "round {k}: the live segments read what the file holds");
        assert!(*avg > 0.0, "round {k} read an empty (dropped) segment");
    }
    assert!(peak <= 3, "steady rounds keep only the round in progress, peak {peak}");
    assert!(!r.flags.iter().any(|f| f == "series_late"), "{:?}", r.flags);
}

#[test]
fn a_row_with_no_series_folder_saves_its_series_to_the_fallback_folder() {
    let spec = TestSpec { name: "tl nofile".into(), bs: 4096, qd: 2, threads: 1, read_pct: 100, secs: Some(3), ..Default::default() };
    let Some((r, lines, _)) = run_row("tl_nofile", spec, false) else { return };
    let Some(fallback) = super::timeline::fallback_series_dir() else {
        // No fallback folder in this environment (no MAPIO_TEST_DIR): the reason is named instead.
        assert!(lines.is_none() && r.series_file.is_none());
        assert!(r.flags.iter().any(|f| f == "series_not_saved"), "{:?}", r.flags);
        assert!(r.series_not_saved.as_deref().unwrap_or("").starts_with("no series folder was given"));
        return;
    };
    let l = lines.expect("the fallback copy is read back");
    let dir = r.series_file_dir.clone().expect("saved outside the run's folder");
    assert_eq!(std::path::Path::new(&dir), fallback.as_path());
    assert!(!r.flags.iter().any(|f| f == "series_not_saved"), "{:?}", r.flags);
    assert_eq!(l.bin_bytes.iter().sum::<u64>(), r.bytes_r + r.bytes_w, "the fallback copy holds every measured byte");
    assert_eq!(l.coarsen_marks, 0, "and no coarsening mark");
    assert!(super::timeline::opened_so_far().contains(r.series_file.as_ref().unwrap()), "the run's list names the copy");
    let _ = std::fs::remove_file(fallback.join(r.series_file.as_ref().unwrap()));
}

#[test]
fn a_row_with_no_run_time_records_until_stop_and_keeps_the_result() {
    let Some(root) = super::scratch_dir("tl_until_stop") else { return };
    let dir = root.join(format!("mapio-tl-stop-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("scratch.bin");
    let mut o = Opts { flush_timeout_s: None, series_dir: Ok(dir.clone()), trace_dir: None, unbuffered: false, write_through: false, pattern: "random".into(), ident: None, physical: None, raw_edge: 0, volumes_checked: false, error_log: None, existing: false, affinity: Affinity::None, affinity_start: 0, affinity_list: vec![], topology: None, per_entry_stamp: false, sync_q1: false, tuning: Tuning::default(), buffers: BufPlan::default() };
    let stop = Arc::new(AtomicBool::new(false));
    let traffic = Arc::new(std::sync::Mutex::new(Traffic::default()));
    let id = super::worker::prepare(&file, 8 * MIB, &o, 7, &stop, &traffic, &|_| {}).unwrap();
    o.ident = Some(id);
    let spec = TestSpec { name: "until stop".into(), bs: 4096, qd: 2, threads: 1, read_pct: 100, secs: Some(0), ..Default::default() };
    let s2 = stop.clone();
    let stopper = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(2500));
        s2.store(true, std::sync::atomic::Ordering::Relaxed);
    });
    let r = run_test(&file, 8 * MIB, 1, &spec, &o, 7, &stop, &traffic, None, |_, _, _| {}).expect("a stop keeps what was measured");
    stopper.join().unwrap();
    assert!(r.secs > 2.0, "a secs: 0 row runs until Stop, not an instant stop ({} s)", r.secs);
    assert!(r.flags.iter().any(|f| f == "stopped_partial"), "{:?}", r.flags);
    assert!(r.ops_r > 0 && r.series_file.is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_zero_steady_round_is_refused_before_any_io() {
    let spec = TestSpec { name: "steady zero".into(), bs: 4096, qd: 1, threads: 1, read_pct: 100, secs: Some(1), steady: Some(0), ..Default::default() };
    let Some(root) = super::scratch_dir("tl_steady0") else { return };
    let dir = root.join(format!("mapio-tl-s0-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let o = Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, unbuffered: false, write_through: false, pattern: "random".into(), ident: None, physical: None, raw_edge: 0, volumes_checked: false, error_log: None, existing: false, affinity: Affinity::None, affinity_start: 0, affinity_list: vec![], topology: None, per_entry_stamp: false, sync_q1: false, tuning: Tuning::default(), buffers: BufPlan::default() };
    let stop = Arc::new(AtomicBool::new(false));
    let traffic = Arc::new(std::sync::Mutex::new(Traffic::default()));
    let e = run_test(&dir.join("never.bin"), 8 * MIB, 1, &spec, &o, 7, &stop, &traffic, None, |_, _, _| {}).unwrap_err();
    assert!(e.contains("at least 1 s"), "{e}");
    assert!(!dir.join("never.bin").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_copy_past_its_spill_limit_keeps_every_line_in_the_fallback_file() {
    let Some(root) = super::scratch_dir("timeline_spill") else { return };
    let dir = root.join(format!("spill-{}-{}", std::process::id(), super::runner::now_ms()));
    std::fs::create_dir_all(&dir).unwrap();
    // The run's folder is unusable (a file stands where it should be), so the spill goes to the second folder.
    let run_dir = dir.join("run");
    std::fs::write(&run_dir, b"not a folder").unwrap();
    let fb = dir.join("fallback");
    let mut d = super::timeline::Drained::new();
    d.spill_at = 300;
    d.set_fallback_dirs(vec![run_dir, fb.clone()]);
    d.open_file(Err("no series folder was given"), "sp.bins.jsonl");
    for i in 0..100u64 {
        d.push_bin(i, 1, None);
    }
    d.push_sec(&[1; SEC_BUCKETS], 5);
    d.finish();
    let (name, got) = d.save_fallback().expect("the spill was made");
    assert_eq!(got, fb, "the spill went past the unusable folder");
    let text = std::fs::read_to_string(fb.join(&name)).unwrap();
    let bins: Vec<u64> = text.lines().filter(|l| l.starts_with("{\"bin\"")).map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap()["bin"].as_u64().unwrap()).collect();
    assert_eq!(bins, (0..100).collect::<Vec<u64>>(), "every line, in order, after the spill started");
    assert_eq!(text.lines().filter(|l| l.starts_with("{\"sec\"")).count(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}
