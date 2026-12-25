//! Engine tests: a replay runs the traced requests in order through the real worker loops, a recording
//! writes what was submitted, and every row reports busy time and average access time. These do real file I/O on a
//! test file under `scratch_dir` (G: or MAPIO_TEST_DIR on G:/R:/M:), never on a working drive.

use super::*;
use super::trace::{parse_fio_iolog, TraceDir};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

fn opts_for(tdir: &std::path::Path) -> Opts {
    Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: Some(tdir.to_path_buf()), unbuffered: true, write_through: true, pattern: "random".into(), ident: None, physical: None, raw_edge: 0, volumes_checked: false, error_log: None, existing: false, affinity: Affinity::None, affinity_start: 0, affinity_list: vec![], topology: None, per_entry_stamp: false, sync_q1: false, tuning: Tuning::default(), buffers: BufPlan::default() }
}

/// A fio v3 trace of `n` 4 KiB writes, one every `gap_ms`, at descending offsets (so order matters). Stamps are
/// microseconds, as fio 3.43 writes them.
fn trace_text(n: u64, gap_ms: u64, file_size: u64) -> String {
    let mut s = String::from("fio version 3 iolog\n0 /t.bin add\n0 /t.bin open\n");
    for i in 0..n {
        let off = file_size - 4096 * (i + 1);
        s.push_str(&format!("{} /t.bin write {} 4096\n", i * gap_ms * 1000, off));
    }
    s.push_str(&format!("{} /t.bin close\n", n * gap_ms * 1000));
    s
}

/// An untimed fio v2 trace of `n` 4 KiB writes at ascending offsets (no timestamps, so it replays back to back).
fn v2_text(n: u64) -> String {
    let mut s = String::from("fio version 2 iolog\n/t.bin add\n/t.bin open\n");
    for i in 0..n {
        s.push_str(&format!("/t.bin write {} 4096\n", i * 4096));
    }
    s.push_str("/t.bin close\n");
    s
}

/// The scratch run's trace folder (`traces` inside the test's scratch folder), created.
fn traces(dir: &std::path::Path) -> std::path::PathBuf {
    let t = dir.join("traces");
    std::fs::create_dir_all(&t).unwrap();
    t
}

/// The trace name of a file in the trace folder: its file name (trace names are relative to the folder).
fn rel(p: &std::path::Path) -> String {
    p.file_name().unwrap().to_string_lossy().into()
}

#[test]
fn a_recording_is_refused_on_an_existing_file_a_raw_disk_or_an_existing_destination() {
    let Some(dir) = scratch_dir("record-gate") else { return };
    let tdir = traces(&dir);
    let td = Some(tdir.as_path());
    let path = dir.join("mapio-record-gate.tmp");
    let dest = tdir.join("mapio-existing.iolog");
    std::fs::write(&dest, "keep me").unwrap();
    let rs = TestSpec { name: "rec".into(), bs: 4096, qd: 1, threads: 1, read_pct: 0, record_trace: Some(rel(&dest)), ..Default::default() };
    // Each refusal is decided before any I/O and names its reason.
    assert!(check_record(&rs, false, true, Some(&path), td).unwrap_err().contains("existing file"));
    assert!(check_record(&rs, true, false, Some(&path), td).unwrap_err().contains("raw disk"));
    assert!(check_record(&rs, false, false, Some(&path), td).unwrap_err().contains("already exists"));
    // A path, not a name in the trace folder: refused by name, so it never reaches the file system.
    let onto_test = TestSpec { record_trace: Some(path.to_string_lossy().into()), ..rs.clone() };
    assert!(check_record(&onto_test, false, false, Some(&path), td).unwrap_err().contains("full path"));
    // The recording is the replay trace: refused by name.
    let onto_replay = TestSpec { replay_trace: Some("in.iolog".into()), record_trace: Some("IN.iolog".into()), ..rs.clone() };
    let e = check_record(&onto_replay, false, false, Some(&path), td);
    if cfg!(windows) { assert!(e.unwrap_err().contains("replay trace it would overwrite")); } else { assert!(e.is_ok()); }
    // A recording never overwrites: the create is new, so a file that appeared since the check is kept.
    assert!(create_recording(&dest).is_err());
    assert_eq!(std::fs::read_to_string(&dest).unwrap(), "keep me");
    let fresh = TestSpec { record_trace: Some("mapio-fresh.iolog".into()), ..rs.clone() };
    assert_eq!(check_record(&fresh, false, false, Some(&path), td).unwrap(), Some(std::fs::canonicalize(&tdir).unwrap().join("mapio-fresh.iolog")));
    // No trace folder set by the host: every recording is refused.
    assert!(check_record(&fresh, false, false, Some(&path), None).unwrap_err().contains("no trace folder"));
    // More than one thread records stamps out of order (the stamp is taken before the lock), so it is refused.
    let threaded = TestSpec { threads: 2, ..fresh.clone() };
    assert!(check_record(&threaded, false, false, Some(&path), td).unwrap_err().contains("one thread"));
    // The recording names the test file in every record, unquoted, and fio's reader splits on whitespace: a test file
    // whose path has whitespace cannot be recorded. (The destination's own name is never read back as a field.)
    let spaced_test = dir.join("my test.tmp");
    assert!(check_record(&fresh, false, false, Some(&spaced_test), td).unwrap_err().contains("whitespace"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_config_cannot_set_the_trace_folder() {
    // Only the host sets the folder. A config (GUI request, CLI file, imported profile) that names one is read without it.
    let text = r#"{"drive":"G:","size_mb":64,"secs":1,"tests":[],"label":"t","trace_dir":"C:\\Windows"}"#;
    match serde_json::from_str::<BenchConfig>(text) {
        Ok(cfg) => assert!(cfg.trace_dir.is_none(), "trace_dir came from JSON: {:?}", cfg.trace_dir),
        Err(e) => assert!(e.to_string().contains("trace_dir"), "{e}"),
    }
}

/// Submit times of a recorded replay (ns on the engine clock), in order, from the recording's own stamps.
fn recorded_submits(path: &std::path::Path) -> Vec<u64> {
    parse_fio_iolog(&std::fs::read_to_string(path).unwrap()).unwrap().ops.iter().map(|o| o.t_ns).collect()
}

/// The first submit that came before its due time in a trace with one request every `gap` ns. A busy machine only makes submits
/// late, so the submits nearest to the schedule show where it starts: the third-nearest is the reference, with 5 ms slack for the
/// jitter of recorded stamps. The gap to the submit before proves nothing: after a late one the next is on time and closer to it.
fn early_submit(submits: &[u64], gap: u64) -> Option<usize> {
    let off: Vec<i64> = submits.iter().enumerate().map(|(i, t)| *t as i64 - (i as u64 * gap) as i64).collect();
    let mut near = off.clone();
    near.sort_unstable();
    off.iter().position(|d| d + 5_000_000 < near[2])
}

#[test]
fn an_early_submit_is_found_and_a_late_one_is_not() {
    const MS: u64 = 1_000_000;
    let on_time: Vec<u64> = (0..20).map(|i| 1_000 * MS + i * 100 * MS).collect();
    assert_eq!(early_submit(&on_time, 100 * MS), None);
    let mut late = on_time.clone();
    late[0] += 40 * MS;
    late[7] += 68 * MS;
    assert_eq!(early_submit(&late, 100 * MS), None, "late submits, each followed by one on time");
    for i in [0, 7, 19] {
        let mut early = late.clone();
        early[i] = on_time[i] - 10 * MS;
        assert_eq!(early_submit(&early, 100 * MS), Some(i));
    }
}

#[test]
fn replay_submits_follow_the_trace_gaps_scaled_and_capped() {
    let Some(dir) = scratch_dir("replay-pacing") else { return };
    let path = dir.join("mapio-pacing.tmp");
    let size: u64 = 8 << 20;
    let stop = Arc::new(AtomicBool::new(false));
    let traffic = Arc::new(std::sync::Mutex::new(Traffic::default()));
    let tdir = traces(&dir);
    let base = opts_for(&tdir);
    let ident = worker::prepare(&path, size, &base, 42, &stop, &traffic, &|_| {}).unwrap();
    let o = Opts { flush_timeout_s: None, ident: Some(ident), ..base };
    // 20 writes, 100 ms apart: a 1.9 s trace span.
    let tr = tdir.join("mapio-pacing.iolog");
    std::fs::write(&tr, trace_text(20, 100, size)).unwrap();
    let go = |name: &str, scale: f64, cap_ms: Option<u64>| {
        let rec = tdir.join(name);
        let rs = TestSpec { name: name.into(), bs: 4096, qd: 1, threads: 1, read_pct: 0, secs: Some(1), replay_trace: Some(rel(&tr)), replay_scale: Some(scale), replay_idle_cap_ms: cap_ms, record_trace: Some(rel(&rec)), ..Default::default() };
        run_test(&path, size, 1, &rs, &o, 42, &stop, &traffic, None, |_, _, _| {}).unwrap();
        recorded_submits(&rec)
    };
    let span = |s: &[u64]| (s[s.len() - 1] - s[0]) as f64 / 1e9;
    let full = go("full.iolog", 1.0, None);
    assert_eq!(full.len(), 20);
    assert_eq!(early_submit(&full, 100_000_000), None, "a submit came before its traced time: {full:?}");
    let s1 = span(&full);
    assert!((1.85..2.6).contains(&s1), "a 1.9 s trace replays in about 1.9 s, got {s1} s");
    // Speed 2 halves the span.
    let s2 = span(&go("fast.iolog", 2.0, None));
    assert!((0.9..1.4).contains(&s2), "speed 2 replays the 1.9 s trace in about 0.95 s, got {s2} s");
    // Idle cap 50 ms: every 100 ms gap is cut to 50 ms, so the span is about 0.95 s.
    let s3 = span(&go("capped.iolog", 1.0, Some(50)));
    assert!((0.9..1.4).contains(&s3), "an idle cap of 50 ms gives about 0.95 s, got {s3} s");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_replay_has_no_time_limit_of_its_own_only_a_cap_the_user_set() {
    // No cap: the row runs until the trace ends, however long that is; the timeline has no length limit either.
    assert_eq!(runner::replay_cap(None), None);
    // A cap the user set stops the row there, at any length (never clamped).
    assert_eq!(runner::replay_cap(Some(1)), Some(1));
    assert_eq!(runner::replay_cap(Some(0)), Some(1), "a zero cap is one second, never an instant stop");
    assert_eq!(runner::replay_cap(Some(30 * 86_400)), Some(30 * 86_400));
}

/// A replay trace many times larger than the reader's buffer runs to its end: the trace is read as the row runs, so the
/// whole of it is never in memory (the file here is about 1.4 MB against a 64 KiB buffer; the unit test in trace.rs
/// streams 50 MB through an 8 KiB buffer).
#[test]
fn a_large_replay_trace_runs_to_its_end_read_as_it_goes() {
    let Some(dir) = scratch_dir("replay-large") else { return };
    let path = dir.join("mapio-replay-large.tmp");
    let size: u64 = 8 << 20;
    let stop = Arc::new(AtomicBool::new(false));
    let traffic = Arc::new(std::sync::Mutex::new(Traffic::default()));
    let tdir = traces(&dir);
    let base = opts_for(&tdir);
    let ident = worker::prepare(&path, size, &base, 42, &stop, &traffic, &|_| {}).unwrap();
    let o = Opts { flush_timeout_s: None, ident: Some(ident), ..base };
    // 50 000 untimed 4 KiB reads (reads only: nothing but the prepared file is written).
    let n = 50_000u64;
    let tr = tdir.join("mapio-large.iolog");
    {
        use std::io::Write as _;
        let mut w = std::io::BufWriter::new(std::fs::File::create(&tr).unwrap());
        writeln!(w, "fio version 2 iolog").unwrap();
        for i in 0..n {
            writeln!(w, "/t.bin read {} 4096", (i * 7919 % 2048) * 4096).unwrap();
        }
    }
    assert!(std::fs::metadata(&tr).unwrap().len() > 16 * (64 << 10), "the trace is many read buffers long");
    let rs = TestSpec { name: "replay large".into(), bs: 4096, qd: 4, threads: 1, read_pct: 100, secs: Some(1), replay_trace: Some(rel(&tr)), ..Default::default() };
    let r = run_test(&path, size, 1, &rs, &o, 42, &stop, &traffic, None, |_, _, _| {}).unwrap();
    assert_eq!(r.ops_r, n, "every traced request is issued");
    let rep = r.replay.as_ref().unwrap();
    assert_eq!((rep.traced_ops, rep.issued_ops), (n, n));
    assert!(!r.flags.iter().any(|f| f == "replay_truncated"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A trace that is shortened after the run-start check fails the row with the reason, not a short result.
#[test]
fn a_trace_that_changes_after_its_check_fails_the_row() {
    let Some(dir) = scratch_dir("replay-changed") else { return };
    let tdir = traces(&dir);
    let tr = tdir.join("c.iolog");
    std::fs::write(&tr, "fio version 2 iolog\n/t.bin read 0 4096\n/t.bin read 4096 4096\n").unwrap();
    let rs = TestSpec { name: "changed".into(), bs: 4096, qd: 1, threads: 1, read_pct: 100, replay_trace: Some(rel(&tr)), ..Default::default() };
    let (plan, p) = runner::load_replay(&rs, false, false, 8 << 20, Some(&tdir)).unwrap();
    std::fs::write(&tr, "fio version 2 iolog\n/t.bin read 0 4096\n").unwrap();
    let f = trace::open_trace_file(&p).unwrap();
    let mut c = trace::ReplayCursor::new(Box::new(std::io::BufReader::new(f)), &plan).unwrap();
    assert!(c.take().is_some() && c.take().is_none());
    assert!(c.error.unwrap().contains("ended after 1 of 2"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_replay_stopped_by_its_cap_is_truncated_and_flagged() {
    let Some(dir) = scratch_dir("replay-cap") else { return };
    let path = dir.join("mapio-cap.tmp");
    let size: u64 = 8 << 20;
    let stop = Arc::new(AtomicBool::new(false));
    let traffic = Arc::new(std::sync::Mutex::new(Traffic::default()));
    let tdir = traces(&dir);
    let base = opts_for(&tdir);
    let ident = worker::prepare(&path, size, &base, 42, &stop, &traffic, &|_| {}).unwrap();
    let o = Opts { flush_timeout_s: None, ident: Some(ident), ..base };
    let tr = tdir.join("mapio-cap.iolog");
    std::fs::write(&tr, trace_text(20, 100, size)).unwrap();
    // The trace needs 1.9 s; the row's cap is 1 s.
    let rs = TestSpec { name: "replay capped".into(), bs: 4096, qd: 1, threads: 1, read_pct: 0, secs: Some(1), cap: Some(1), replay_trace: Some(rel(&tr)), ..Default::default() };
    let r = run_test(&path, size, 1, &rs, &o, 42, &stop, &traffic, None, |_, _, _| {}).unwrap();
    let rep = r.replay.expect("a replay row reports its counts");
    assert_eq!(rep.traced_ops, 20);
    assert!(rep.issued_ops < 20 && rep.truncated(), "stopped at the cap: {} of 20 issued", rep.issued_ops);
    assert!(r.flags.iter().any(|f| f == "replay_truncated"), "the row says it was truncated");
    assert!(r.secs < 1.5, "the row ended at its cap, {} s", r.secs);
    assert!(!r.flags.iter().any(|f| f == "series_not_saved" || f == "series_late"), "a short row keeps its 100 ms series: {:?}", r.flags);
    assert_eq!(r.series_ms, None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn replay_refuses_rate_think_distribution_and_speed_knobs_before_any_io() {
    let Some(dir) = scratch_dir("replay-knobs") else { return };
    let tdir = traces(&dir);
    let tr = tdir.join("knobs.iolog");
    std::fs::write(&tr, "fio version 3 iolog\n0 /t.bin add\n0 /t.bin write 0 4096\n1 /t.bin write 4096 4096\n").unwrap();
    let base = TestSpec { name: "knob".into(), bs: 4096, qd: 1, threads: 1, read_pct: 0, replay_trace: Some(rel(&tr)), ..Default::default() };
    let size: u64 = 8 << 20;
    let refused = |s: TestSpec| runner::load_replay(&s, false, false, size, Some(&tdir)).err().unwrap_or_default();
    assert!(refused(TestSpec { rate_iops: Some(100), ..base.clone() }).contains("rate cap"));
    assert!(refused(TestSpec { think_us: Some(10), ..base.clone() }).contains("think time"));
    assert!(refused(TestSpec { dist: Some("zipf".into()), ..base.clone() }).contains("distribution"));
    assert!(refused(TestSpec { replay_scale: Some(0.0), ..base.clone() }).contains("above 0"));
    assert!(runner::load_replay(&TestSpec { replay_scale: Some(2000.0), ..base.clone() }, false, false, size, Some(&tdir)).is_ok(), "no upper speed limit");
    assert!(runner::load_replay(&TestSpec { secs: Some(31_536_000), ..base.clone() }, false, false, size, Some(&tdir)).is_ok(), "a 365-day replay config validates");
    assert!(runner::load_replay(&base, false, false, size, Some(&tdir)).is_ok());
    // A malformed line is a refusal like the others, naming the row and the line.
    let bad = tdir.join("bad.iolog");
    std::fs::write(&bad, "fio version 2 iolog\n/t.bin frob 0 4096\n").unwrap();
    let e = runner::load_replay(&TestSpec { replay_trace: Some(rel(&bad)), ..base.clone() }, false, false, size, Some(&tdir)).unwrap_err();
    assert!(e.starts_with("Refused: knob: Line 2:"), "{e}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_bad_replay_row_refuses_the_whole_run_before_the_good_row_before_it_runs() {
    let Some(dir) = scratch_dir("replay-start") else { return };
    let tdir = traces(&dir);
    let size: u64 = 8 << 20;
    let tr = tdir.join("start.iolog");
    std::fs::write(&tr, "fio version 3 iolog\n0 /t.bin add\n0 /t.bin write 0 4096\n1 /t.bin write 4096 4096\n").unwrap();
    let good = TestSpec { name: "good first".into(), bs: 4096, qd: 4, threads: 1, read_pct: 0, ..Default::default() };
    // The bad row is second and needs two threads: a run that refused rows one at a time would run the good row first.
    let bad = TestSpec { name: "bad replay".into(), bs: 4096, qd: 1, threads: 2, read_pct: 0, replay_trace: Some(rel(&tr)), ..Default::default() };
    let e = runner::replay_refusal_at_start(&[good.clone(), bad], false, false, size, Some(&tdir)).expect("the run is refused");
    assert!(e.contains("bad replay") && e.contains("one thread"), "{e}");
    let fine = TestSpec { replay_trace: Some(rel(&tr)), ..good.clone() };
    assert_eq!(runner::replay_refusal_at_start(&[good.clone(), fine.clone()], false, false, size, Some(&tdir)), None);
    // No trace folder from the host: the replay row refuses the run.
    assert!(runner::replay_refusal_at_start(&[good.clone(), fine], false, false, size, None).unwrap().contains("no trace folder"));
    // A full path is not a trace name: refused by name before any file is looked at.
    let full = TestSpec { replay_trace: Some(tr.to_string_lossy().into()), ..good.clone() };
    assert!(runner::replay_refusal_at_start(&[good, full], false, false, size, Some(&tdir)).unwrap().contains("full path"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_replay_refuses_a_row_whose_read_share_disagrees_with_the_trace_before_any_io() {
    let Some(dir) = scratch_dir("replay-direction") else { return };
    let size: u64 = 8 << 20;
    let tdir = traces(&dir);
    let write_trace = |name: &str, body: &str| {
        let p = tdir.join(name);
        std::fs::write(&p, format!("fio version 3 iolog\n0 /t.bin add\n{body}")).unwrap();
        name.to_string()
    };
    let w = write_trace("w.iolog", "0 /t.bin write 0 4096\n1 /t.bin write 4096 4096\n");
    let r = write_trace("r.iolog", "0 /t.bin read 0 4096\n1 /t.bin read 4096 4096\n");
    let m = write_trace("m.iolog", "0 /t.bin write 0 4096\n1 /t.bin read 4096 4096\n");
    let spec = |trace: &str, read_pct: u32| TestSpec { name: "dir".into(), bs: 4096, qd: 1, threads: 1, read_pct, replay_trace: Some(trace.into()), ..Default::default() };
    // A write trace on an all-read row would open read-only and fail mid-run: refused now.
    let e = runner::load_replay(&spec(&w, 100), false, false, size, Some(&tdir)).unwrap_err();
    assert!(e.contains("read share"), "{e}");
    // A read trace on a row that writes says so: refused now.
    assert!(runner::load_replay(&spec(&r, 0), false, false, size, Some(&tdir)).unwrap_err().contains("read share"));
    // A mixed trace needs a mixed row.
    assert!(runner::load_replay(&spec(&m, 0), false, false, size, Some(&tdir)).unwrap_err().contains("read share"));
    assert!(runner::load_replay(&spec(&m, 50), false, false, size, Some(&tdir)).is_ok());
    assert!(runner::load_replay(&spec(&w, 0), false, false, size, Some(&tdir)).is_ok());
    assert!(runner::load_replay(&spec(&r, 100), false, false, size, Some(&tdir)).is_ok());
    // A write trace never replays onto an existing file, whatever the row's read share says.
    let e = runner::load_replay(&spec(&w, 0), false, true, size, Some(&tdir)).unwrap_err();
    assert!(e.contains("existing file"), "{e}");
    assert!(runner::load_replay(&spec(&r, 100), false, true, size, Some(&tdir)).is_ok(), "a read-only trace may replay onto an existing file");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_replay_row_runs_to_the_end_of_its_trace_not_to_its_seconds() {
    let Some(dir) = scratch_dir("replay-length") else { return };
    let path = dir.join("mapio-replay-length.tmp");
    let size: u64 = 8 << 20;
    let stop = Arc::new(AtomicBool::new(false));
    let traffic = Arc::new(std::sync::Mutex::new(Traffic::default()));
    let tdir = traces(&dir);
    let base = opts_for(&tdir);
    let ident = worker::prepare(&path, size, &base, 42, &stop, &traffic, &|_| {}).unwrap();
    let o = Opts { flush_timeout_s: None, ident: Some(ident), ..base };
    // 20 writes, 100 ms apart: a 1.9 s trace in a row whose seconds say 1. The trace decides the length.
    let tr = tdir.join("mapio-length.iolog");
    std::fs::write(&tr, trace_text(20, 100, size)).unwrap();
    let rs = TestSpec { name: "replay length".into(), bs: 4096, qd: 4, threads: 1, seq: false, read_pct: 0, secs: Some(1), replay_trace: Some(rel(&tr)), ..Default::default() };
    let r = run_test(&path, size, 1, &rs, &o, 42, &stop, &traffic, None, |_, _, _| {}).unwrap();
    assert_eq!(r.ops_w, 20, "every traced request is issued");
    assert!(r.secs > 1.5, "the row ends at the last completion of the trace ({} s), not at its 1 s setting", r.secs);
    let rep = r.replay.as_ref().expect("a replay row reports what it issued");
    assert_eq!((rep.traced_ops, rep.issued_ops), (20, 20));
    assert_eq!((rep.format.as_str(), rep.timed), ("fio iolog v3", true));
    assert!(!r.flags.iter().any(|f| f == "replay_untimed"), "a timed replay is not flagged");
    assert!(!rep.truncated(), "a whole trace is not truncated");
    assert!(!r.flags.iter().any(|f| f == "replay_truncated"));
    // A ramp would spend the head of the trace before measuring starts, so it is refused before any I/O.
    let ramped = TestSpec { ramp: Some(1), ..rs.clone() };
    let e = run_test(&path, size, 1, &ramped, &o, 42, &stop, &traffic, None, |_, _, _| {}).unwrap_err();
    assert!(e.contains("ramp"), "{e}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_v2_replay_measures_device_latency_not_time_since_the_run_started() {
    let Some(dir) = scratch_dir("replay-v2-latency") else { return };
    let path = dir.join("mapio-replay-v2.tmp");
    let size: u64 = 8 << 20;
    let stop = Arc::new(AtomicBool::new(false));
    let traffic = Arc::new(std::sync::Mutex::new(Traffic::default()));
    let tdir = traces(&dir);
    let base = opts_for(&tdir);
    let ident = worker::prepare(&path, size, &base, 42, &stop, &traffic, &|_| {}).unwrap();
    let o = Opts { flush_timeout_s: None, ident: Some(ident), ..base };
    let tr = tdir.join("mapio-v2.iolog");
    std::fs::write(&tr, v2_text(64)).unwrap();
    // One request at a time: each request's latency is its own device time, and the 64 of them fill the busy time.
    // A latency counted from the run start grows with each request, so its average reaches about half the busy time.
    let rs = TestSpec { name: "replay v2".into(), bs: 4096, qd: 1, threads: 1, seq: true, read_pct: 0, secs: Some(1), replay_trace: Some(rel(&tr)), ..Default::default() };
    let r = run_test(&path, size, 1, &rs, &o, 42, &stop, &traffic, None, |_, _, _| {}).unwrap();
    assert_eq!(r.ops_w, 64);
    // The result says what kind of trace ran: the format, and that it had no timestamps.
    let rep = r.replay.as_ref().expect("a replay row reports its trace");
    assert_eq!((rep.format.as_str(), rep.timed), ("fio iolog v2", false));
    assert!(r.flags.iter().any(|f| f == "replay_untimed"), "an untimed replay is flagged");
    let busy_us = r.busy_s.expect("busy time") * 1e6;
    assert!(r.lat_avg_us * 8.0 < busy_us, "average latency {} us against busy {} us: latency is counted from the run start", r.lat_avg_us, busy_us);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn replay_runs_the_trace_in_order_and_record_reads_back_what_was_submitted() {
    let Some(dir) = scratch_dir("replay-engine") else { return };
    let path = dir.join("mapio-replay.tmp");
    let size: u64 = 8 << 20;
    let stop = Arc::new(AtomicBool::new(false));
    let traffic = Arc::new(std::sync::Mutex::new(Traffic::default()));
    let tdir = traces(&dir);
    let base = opts_for(&tdir);
    let ident = worker::prepare(&path, size, &base, 42, &stop, &traffic, &|_| {}).unwrap();
    let o = Opts { flush_timeout_s: None, ident: Some(ident), ..base };

    // Replay: 64 writes, 1 ms apart, descending offsets. The run must issue exactly those 64 requests.
    let tr = tdir.join("mapio-trace.iolog");
    std::fs::write(&tr, trace_text(64, 1, size)).unwrap();
    let replayed = tdir.join("mapio-replayed.iolog");
    let rs = TestSpec { name: "replay 64".into(), bs: 4096, qd: 4, threads: 1, seq: false, read_pct: 0, secs: Some(2), replay_trace: Some(rel(&tr)), record_trace: Some(rel(&replayed)), ..Default::default() };
    let r = run_test(&path, size, 2, &rs, &o, 42, &stop, &traffic, None, |_, _, _| {}).unwrap();
    assert_eq!(r.ops_w, 64, "every traced request is issued once");
    // The replay issues the traced offsets in the traced order: record the replay and compare the offset sequences.
    let want: Vec<u64> = parse_fio_iolog(&trace_text(64, 1, size)).unwrap().ops.iter().map(|o| o.offset).collect();
    let got: Vec<u64> = parse_fio_iolog(&std::fs::read_to_string(&replayed).unwrap()).unwrap().ops.iter().map(|o| o.offset).collect();
    assert_eq!(got, want, "the replay keeps the traced order");
    assert_eq!(r.ops_r, 0);
    let busy = r.busy_s.expect("busy time is reported for a replay");
    assert!(busy > 0.0 && busy <= r.secs + 0.5, "busy {busy} s within a {} s run", r.secs);
    // Both bandwidths are bytes per second: busy time is at most the window, so busy bandwidth is at least mbps. A unit
    // slip (decimal MB/s against bytes per second) would be a factor of a million off.
    let bps = r.busy_bps.expect("busy bandwidth");
    assert!(bps >= r.mbps * (1.0 - 1e-9) && bps.is_finite(), "busy {bps} B/s against mbps {} B/s", r.mbps);
    assert!(r.avg_access_us.is_some_and(|v| v > 0.0));

    // Record: a random 32-write pass records every request it submitted; reading the file back gives those requests.
    let rec = tdir.join("mapio-recorded.iolog");
    let rc = TestSpec { name: "record 32".into(), bs: 4096, qd: 2, threads: 1, seq: false, read_pct: 0, secs: Some(1), min_ops: Some(32), cap: Some(3), record_trace: Some(rel(&rec)), ..Default::default() };
    let rr = run_test(&path, size, 1, &rc, &o, 7, &stop, &traffic, None, |_, _, _| {}).unwrap();
    let back = parse_fio_iolog(&std::fs::read_to_string(&rec).unwrap()).unwrap();
    assert!(back.ops.len() as u64 >= rr.ops_w, "recording holds every measured write ({} recorded, {} measured)", back.ops.len(), rr.ops_w);
    assert!(back.ops.iter().all(|op| op.dir == TraceDir::Write && op.len == 4096 && op.offset + op.len <= size));
    assert!(rr.busy_s.is_some() && rr.avg_access_us.is_some(), "a recording row reports busy time too");
    // No row is flagged for its timeline: it has no length limit.
    assert!(!rr.flags.iter().any(|f| f.starts_with("series_")), "{:?}", rr.flags);
    assert!(!r.flags.iter().any(|f| f.starts_with("series_")), "{:?}", r.flags);

    // A refused replay never starts: a row whose block size is not the trace's request size.
    // No recording in the refusal cases: the recording file from the run above exists, and a recording is never overwritten.
    let wrong = TestSpec { bs: 8192, record_trace: None, ..rs.clone() };
    let e = run_test(&path, size, 2, &wrong, &o, 42, &stop, &traffic, None, |_, _, _| {}).unwrap_err();
    assert!(e.contains("block size"), "{e}");
    let threaded = TestSpec { threads: 2, record_trace: None, ..rs.clone() };
    assert!(run_test(&path, size, 2, &threaded, &o, 42, &stop, &traffic, None, |_, _, _| {}).unwrap_err().contains("one thread"));

    let _ = std::fs::remove_dir_all(&dir);
}
