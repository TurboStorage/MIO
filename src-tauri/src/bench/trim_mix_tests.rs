//! TRIM in the mix: the knob refusals (no I/O), the trimmed-block map (pure), and Linux runs on
//! a tmpfs test file (write-only, and with reads counted against the map).
//! Windows has no run-level test here on purpose: FSCTL_FILE_LEVEL_TRIM on any file reaches the real drive under it,
//! and these tests never send a TRIM to a real drive. The Windows path is built and compiled, and its live test stays
//! unrun until a RAM disk is available for it.

use super::*;

#[test]
fn trim_in_the_mix_refusals_come_before_any_io() {
    use super::runner::check_knobs;
    let row = |f: &dyn Fn(&mut TestSpec)| {
        let mut s = TestSpec { name: "mix".into(), bs: 4096, qd: 1, threads: 1, read_pct: 0, trim_mix_pct: Some(10), trim_opt_in: Some(true), ..Default::default() };
        f(&mut s);
        s
    };
    let t = Tuning::default();
    assert!(check_knobs(&row(&|_| {}), &t, true).is_ok());
    assert!(check_knobs(&row(&|s| s.trim_mix_pct = Some(101)), &t, true).unwrap_err().contains("every turn"));
    assert!(check_knobs(&row(&|s| s.trim_mix_pct = Some(100)), &t, true).unwrap_err().contains("every turn"), "100% trims every turn");
    assert!(check_knobs(&row(&|s| s.read_pct = 100), &t, true).unwrap_err().contains("all-read"), "an all-read row opens the file read-only");
    assert!(check_knobs(&row(&|s| s.read_pct = 50), &t, true).is_ok(), "a row with reads and writes may trim; reads of trimmed blocks are counted");
    assert!(check_knobs(&row(&|s| s.qd = 4), &t, true).unwrap_err().contains("QD1"));
    assert!(check_knobs(&row(&|_| {}), &t, false).unwrap_err().contains("QD1"), "the blocking switch is off");
}

/// A run that trims any block cannot claim its created file's contents are known valid.
#[test]
fn trim_marks_the_contents_unknown() {
    use super::runner::{check_knobs, trim_makes_contents_unknown};
    let t = Tuning::default();
    let writes = TestSpec { name: "w".into(), bs: 4096, qd: 1, threads: 1, read_pct: 0, trim_mix_pct: Some(10), trim_opt_in: Some(true), ..Default::default() };
    assert!(check_knobs(&writes, &t, true).is_ok());
    assert!(trim_makes_contents_unknown(std::slice::from_ref(&writes)), "a trim in the mix marks the contents unknown");
    let pct = TestSpec { name: "p".into(), read_pct: 0, trim_mix_pct: None, trim_pct: Some(10), trim_opt_in: Some(true), ..writes.clone() };
    assert!(trim_makes_contents_unknown(&[pct]), "a TRIM percent deallocates blocks too");
    assert!(!trim_makes_contents_unknown(&[TestSpec { trim_mix_pct: None, trim_pct: None, ..writes }]), "no trim, the contents stay as before");
}

/// TRIM (both kinds) needs the row's explicit opt-in, and a Windows TRIM never runs on the system drive. No I/O.
#[test]
fn trim_needs_the_explicit_opt_in_and_never_the_system_drive() {
    use super::runner::{check_knobs, trim_drive_refusal};
    let t = Tuning::default();
    let mix = TestSpec { name: "mix".into(), bs: 4096, qd: 1, threads: 1, read_pct: 0, trim_mix_pct: Some(10), ..Default::default() };
    assert!(check_knobs(&mix, &t, true).unwrap_err().contains("opt-in"), "no opt-in, no trim in the mix");
    assert!(check_knobs(&TestSpec { trim_opt_in: Some(true), ..mix.clone() }, &t, true).is_ok());
    assert!(check_knobs(&TestSpec { trim_opt_in: Some(false), ..mix.clone() }, &t, true).unwrap_err().contains("opt-in"));
    let pct = TestSpec { name: "pct".into(), bs: 4096, qd: 1, threads: 1, read_pct: 100, trim_pct: Some(10), ..Default::default() };
    assert!(check_knobs(&pct, &t, true).unwrap_err().contains("opt-in"), "no opt-in, no TRIM percent");
    assert!(check_knobs(&TestSpec { trim_opt_in: Some(true), ..pct.clone() }, &t, true).is_ok());
    assert!(trim_drive_refusal("C:", "C:").expect("the system drive").contains("system drive"));
    assert!(trim_drive_refusal("c:", "C:").is_some(), "the letter is compared without case");
    assert!(trim_drive_refusal("E:", "C:").is_none(), "another drive is allowed with the opt-in");
    assert!(trim_drive_refusal("\\\\server\\share", "C:").is_none(), "a path with no drive letter names no system drive");
}

/// A trim in the mix counts only when the OS processed its range. A success with no range processed is not a trim.
#[test]
fn a_trim_in_the_mix_counts_only_when_the_os_processed_its_range() {
    use super::worker::trim_mix_outcome;
    assert!(trim_mix_outcome(Some(1)).is_ok());
    assert!(trim_mix_outcome(None).is_ok(), "Linux reports no range count");
    let none = trim_mix_outcome(Some(0)).unwrap_err();
    assert!(none.contains("processed 0 of 1"), "{none}");
}

#[cfg(unix)]
#[test]
fn a_blocking_row_with_trim_in_the_mix_trims_a_test_file_and_keeps_its_size() {
    let dir = std::path::PathBuf::from("/dev/shm").join(format!("mapio-trimmix-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("mix.bin");
    let stop = Arc::new(AtomicBool::new(false));
    let traffic = Arc::new(std::sync::Mutex::new(Traffic::default()));
    let size = 8u64 << 20;
    let base = Opts { flush_timeout_s: None, unbuffered: false, write_through: false, pattern: "random".into(), ident: None, physical: None, raw_edge: 0, volumes_checked: false, existing: false, affinity: Affinity::None, affinity_start: 0, affinity_list: vec![], topology: None, per_entry_stamp: false, sync_q1: true, tuning: Tuning::default(), buffers: super::buffers::BufPlan::default(), error_log: None, trace_dir: None, series_dir: Err(String::new()) };
    let id = prepare(&file, size, &base, 7, &stop, &traffic, &|_| {}).unwrap();
    let o = Opts { flush_timeout_s: None, ident: Some(id), ..base };
    let spec = TestSpec { name: "mix".into(), bs: 4096, qd: 1, threads: 1, read_pct: 0, secs: Some(1), trim_mix_pct: Some(20), trim_opt_in: Some(true), ..Default::default() };
    let r = run_test(&file, size, 1, &spec, &o, 1, &stop, &traffic, None, |_, _, _| {}).unwrap_or_else(|e| panic!("a blocking row with trim in the mix must run: {e}"));
    let m = r.trim_mix.clone().expect("the row records its trim in the mix");
    assert_eq!(m.share_pct, 20);
    assert!(m.ops > 0, "some trims ran in the measured window");
    assert_eq!(m.method, "punch_hole_keep_size");
    assert!(m.avg_us >= 0.0 && m.max_us >= m.avg_us, "trim latency is reported apart and is consistent");
    assert_eq!(std::fs::metadata(&file).unwrap().len(), size, "punch-hole keeps the file size");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The paced, full-share, existing-file and raw refusals of trim in the mix (and of refill on paced rows). No I/O.
#[test]
fn trim_in_the_mix_and_refill_refuse_paced_rows_full_shares_and_existing_files() {
    use super::runner::{check_knobs, validate_controls};
    let t = Tuning::default();
    let base = TestSpec { name: "mix".into(), bs: 4096, qd: 1, threads: 1, read_pct: 0, trim_mix_pct: Some(10), trim_opt_in: Some(true), ..Default::default() };
    assert!(check_knobs(&TestSpec { rate_iops: Some(100), ..base.clone() }, &t, true).unwrap_err().contains("paced"));
    assert!(check_knobs(&TestSpec { think_us: Some(5), ..base.clone() }, &t, true).unwrap_err().contains("paced"));
    assert!(check_knobs(&TestSpec { burst: Some(4), burst_delay_us: Some(10), ..base.clone() }, &t, true).unwrap_err().contains("paced"));
    assert!(check_knobs(&TestSpec { trim_mix_pct: Some(100), ..base.clone() }, &t, true).unwrap_err().contains("every turn"));
    let refill = TestSpec { refill_pct: Some(50), rate_iops: Some(100), ..base.clone() };
    assert!(check_knobs(&refill, &t, true).unwrap_err().contains("paced"), "refill on a paced row is refused");
    let unpaced_refill = TestSpec { trim_mix_pct: None, refill_pct: Some(50), ..base.clone() };
    assert!(check_knobs(&unpaced_refill, &t, true).is_ok());
    let opts = |existing: bool| Opts { flush_timeout_s: None, series_dir: Err(String::new()), unbuffered: false, write_through: false, pattern: "random".into(), ident: None, physical: None, raw_edge: 0, volumes_checked: false, existing, affinity: Affinity::None, affinity_start: 0, affinity_list: vec![], topology: None, per_entry_stamp: false, sync_q1: true, tuning: Tuning::default(), buffers: super::buffers::BufPlan::default(), error_log: None, trace_dir: None };
    assert!(validate_controls(&base, &opts(false)).is_ok());
    assert!(validate_controls(&base, &opts(true)).unwrap_err().contains("existing file"));
}

/// The trimmed-block map: a trim marks its span, a write clears only units it covers whole, a read hits when any unit it
/// touches is marked. Pure, no I/O.
#[test]
fn the_trim_map_marks_trims_clears_whole_writes_and_finds_reads() {
    use super::trim_map::TrimMap;
    let m = TrimMap::new(1 << 20, 4096).unwrap();
    assert_eq!(m.unit(), 4096);
    assert!(!m.any(0, 1 << 20), "a new map has nothing trimmed");
    m.mark(8192, 8192); // units 2 and 3
    assert!(m.any(8192, 4096) && m.any(12288, 4096) && m.any(4096, 8192), "a read touching a trimmed unit hits");
    assert!(!m.any(0, 8192) && !m.any(16384, 4096), "reads beside the trim do not");
    m.clear(8192, 4096);
    assert!(!m.any(8192, 4096) && m.any(12288, 4096), "a write clears only what it wrote");
    // Spans across 64-bit words and the file end.
    m.mark(60 * 4096, 10 * 4096);
    assert!(m.any(63 * 4096, 4096) && m.any(64 * 4096, 4096) && m.any(69 * 4096, 4096) && !m.any(70 * 4096, 4096));
    m.clear(62 * 4096, 4 * 4096);
    assert!(m.any(60 * 4096, 2 * 4096) && !m.any(62 * 4096, 4 * 4096) && m.any(66 * 4096, 4096));
    m.mark((1 << 20) - 4096, 1 << 20); // past the end is clamped, never a panic
    assert!(m.any((1 << 20) - 4096, 4096));
    // A trim span that is not whole units (the TRIM percent pre-pass) marks every unit it touches; a write clears only
    // whole units it covers.
    let p = TrimMap::new(64 * 1024, 8192).unwrap();
    p.mark(0, 12 * 1024); // units 0 and 1 (the second only half)
    assert!(p.any(8192, 8192), "a partly trimmed unit counts as trimmed for a read");
    p.clear(4096, 8192); // covers no whole 8 KiB unit
    assert!(p.any(0, 8192) && p.any(8192, 8192));
}

/// The map marks only the part of a trim the OS deallocates: Windows reduces a file-level trim to whole 4 KiB pages
/// (Microsoft Learn, FSCTL_FILE_LEVEL_TRIM, Remarks); a Linux punch-hole zeroes the whole range. Pure.
#[test]
fn the_map_marks_only_what_the_os_deallocates() {
    use super::trim_map::os_trim_span;
    assert_eq!(os_trim_span(4096, 8192, true), Some((4096, 8192)), "whole pages stay whole");
    assert_eq!(os_trim_span(512, 4096, true), None, "[512, 4608) holds no whole page");
    assert_eq!(os_trim_span(512, 8192, true), Some((4096, 4096)), "[512, 8704) is reduced to [4096, 8192)");
    assert_eq!(os_trim_span(512, 4096, false), Some((512, 4096)), "punch-hole: the whole range reads zeros");
    assert_eq!(os_trim_span(0, 0, false), None);
}

/// The result record keeps the row's TRIM opt-in (the editor checkbox or the profile's), in its saved `test_spec`.
#[test]
fn the_result_record_keeps_the_rows_trim_opt_in() {
    let spec = TestSpec { name: "mix".into(), bs: 4096, qd: 1, threads: 1, read_pct: 50, trim_mix_pct: Some(10), trim_opt_in: Some(true), ..Default::default() };
    let r = TestResult { test_spec: Some(spec), ..Default::default() };
    let v = serde_json::to_value(&r).unwrap();
    assert_eq!(v["test_spec"]["trim_opt_in"], serde_json::json!(true));
    let back: TestResult = serde_json::from_value(v).unwrap();
    assert_eq!(back.test_spec.and_then(|s| s.trim_opt_in), Some(true));
}

/// The map's unit divides every offset step, block size and size line of the row, and a map has no size ceiling.
#[test]
fn the_trim_map_unit_follows_the_row_and_a_map_of_any_size_is_planned() {
    use super::trim_map::{map_unit, needs_map, trim_map_refusal};
    let row = TestSpec { name: "mix".into(), bs: 16384, qd: 1, threads: 1, read_pct: 50, trim_mix_pct: Some(10), trim_opt_in: Some(true), ..Default::default() };
    assert!(needs_map(&row));
    assert!(!needs_map(&TestSpec { read_pct: 0, ..row.clone() }), "a write-only row reads nothing, so it keeps no map");
    assert!(!needs_map(&TestSpec { trim_mix_pct: None, ..row.clone() }), "no trim in the mix, no map");
    assert_eq!(map_unit(&row), 16384);
    assert_eq!(map_unit(&TestSpec { align: Some(4096), ..row.clone() }), 4096, "the offset step");
    assert_eq!(map_unit(&TestSpec { align: Some(512), ..row.clone() }), 512);
    let mix = TestSpec { bs: 65536, size_mix: Some(vec![SizeLine { bs: 12288, pct: 50 }, SizeLine { bs: 65536, pct: 50 }]), ..row.clone() };
    assert_eq!(map_unit(&mix), 4096, "gcd of 12 KiB and 64 KiB");
    assert!(trim_map_refusal(&row, 1 << 30).is_none());
    let fine = TestSpec { align: Some(512), ..row.clone() };
    // A 1 TiB file in 512-byte units is a 256 MiB map: planned, with no size ceiling (the map's allocation is made at run start).
    assert!(trim_map_refusal(&fine, 1 << 40).is_none(), "no 256 MiB map ceiling");
    assert!(trim_map_refusal(&TestSpec { read_pct: 0, ..fine }, 1 << 40).is_none(), "no map, no refusal");
}

/// Only rows before this one can leave holes this row's map does not know about.
#[test]
fn earlier_trims_are_named_for_the_rows_after_them() {
    use super::trim_map::earlier_rows_trimmed;
    let plain = TestSpec { name: "p".into(), bs: 4096, qd: 1, threads: 1, read_pct: 50, ..Default::default() };
    let mix = TestSpec { trim_mix_pct: Some(10), trim_opt_in: Some(true), ..plain.clone() };
    let pct = TestSpec { trim_pct: Some(10), trim_opt_in: Some(true), ..plain.clone() };
    assert!(!earlier_rows_trimmed(&[mix.clone(), plain.clone()], 0));
    assert!(earlier_rows_trimmed(&[mix.clone(), plain.clone()], 1));
    assert!(earlier_rows_trimmed(&[pct, plain.clone()], 1));
    assert!(!earlier_rows_trimmed(&[plain.clone(), mix], 1), "the row's own trims are in its map");
}

/// A row with reads and trims in the mix runs, counts the reads that hit trimmed blocks and flags them. tmpfs only.
#[cfg(unix)]
#[test]
fn a_mixed_row_with_trim_in_the_mix_counts_reads_of_trimmed_blocks() {
    // tmpfs only: a punch-hole on a block filesystem could send a discard to the drive under it.
    let dir = std::path::PathBuf::from("/dev/shm").join(format!("mapio-trimread-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("mix.bin");
    let stop = Arc::new(AtomicBool::new(false));
    let traffic = Arc::new(std::sync::Mutex::new(Traffic::default()));
    let size = 4u64 << 20;
    let base = Opts { flush_timeout_s: None, unbuffered: false, write_through: false, pattern: "random".into(), ident: None, physical: None, raw_edge: 0, volumes_checked: false, existing: false, affinity: Affinity::None, affinity_start: 0, affinity_list: vec![], topology: None, per_entry_stamp: false, sync_q1: true, tuning: Tuning::default(), buffers: super::buffers::BufPlan::default(), error_log: None, trace_dir: None, series_dir: Err(String::new()) };
    let id = prepare(&file, size, &base, 7, &stop, &traffic, &|_| {}).unwrap();
    let o = Opts { flush_timeout_s: None, ident: Some(id), ..base };
    let spec = TestSpec { name: "mix".into(), bs: 4096, qd: 1, threads: 1, read_pct: 70, secs: Some(1), trim_mix_pct: Some(20), trim_opt_in: Some(true), ..Default::default() };
    // The row's map is handed in, as the run hands one map to every pass of a row: the trims of this pass are left in it.
    let map = Arc::new(super::trim_map::TrimMap::new(size, super::trim_map::map_unit(&spec)).unwrap());
    let r = run_test_with_map(&file, size, 1, &spec, &o, 1, &stop, &traffic, None, Some(map.clone()), |_, _, _| {}).unwrap_or_else(|e| panic!("a mixed row with trim in the mix must run: {e}"));
    assert!(map.any(0, size), "the pass marked its trims in the map it was given, so the next pass starts from them");
    let m = r.trim_mix.clone().expect("the row records its trim in the mix");
    assert!(m.ops > 0 && r.ops_r > 0 && r.ops_w > 0, "trims, reads and writes all ran");
    assert!(m.reads_of_trimmed > 0, "with 20% trims over 1024 blocks, some reads hit a trimmed block");
    assert!(m.reads_of_trimmed <= r.ops_r, "the count is a subset of the reads");
    assert!(r.flags.iter().any(|f| f == FLAG_READS_OF_TRIMMED), "the result carries the deallocated-read note: {:?}", r.flags);
    assert!(!r.flags.iter().any(|f| f == FLAG_EARLIER_TRIMS_UNTRACKED), "a single row has no earlier trims");
    // The same row without trims has no count and no note.
    let plain = TestSpec { trim_mix_pct: None, ..spec };
    let r2 = run_test(&file, size, 1, &plain, &o, 2, &stop, &traffic, None, |_, _, _| {}).unwrap();
    assert!(r2.trim_mix.is_none() && !r2.flags.iter().any(|f| f == FLAG_READS_OF_TRIMMED));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Run level (tmpfs, two passes per row): a row after a trimming row says its count may be low.
#[cfg(unix)]
#[test]
fn a_run_flags_reads_after_earlier_trims() {
    // tmpfs only: a punch-hole on a block filesystem could send a discard to the drive under it.
    let dir = std::path::PathBuf::from("/dev/shm").join(format!("mapio-trimrun-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let w = TestSpec { name: "trim writes".into(), bs: 4096, qd: 1, threads: 1, read_pct: 0, secs: Some(1), trim_mix_pct: Some(20), trim_opt_in: Some(true), ..Default::default() };
    let rw = TestSpec { name: "trim reads".into(), read_pct: 70, ..w.clone() };
    let cfg = BenchConfig { drive: dir.to_string_lossy().into_owned(), size_mb: 64, secs: 1, tests: vec![w, rw], label: "trimrun".into(), repeat: 2, gap_ms: 0, pass_gap_ms: Some(0), unbuffered: false, write_through: false, pattern: "random".into(), sync_q1: true, no_retest: true, ..Default::default() };
    let out = Arc::new(std::sync::Mutex::new(Vec::<TestResult>::new()));
    let o = out.clone();
    SKIP_QUIET_GATE.with(|c| c.set(true));
    run(cfg, Arc::new(AtomicBool::new(false)), move |ev| match ev {
        BenchEvent::Result { result, .. } => o.lock().unwrap().push(result),
        BenchEvent::Failed { error, .. } => panic!("{error}"),
        _ => {}
    });
    SKIP_QUIET_GATE.with(|c| c.set(false));
    let res = out.lock().unwrap();
    assert_eq!(res.len(), 2);
    assert!(!res[0].flags.iter().any(|f| f == FLAG_EARLIER_TRIMS_UNTRACKED || f == FLAG_READS_OF_TRIMMED), "the write-only row reads nothing");
    let m = res[1].trim_mix.clone().unwrap();
    assert!(m.reads_of_trimmed > 0, "the mixed row counted reads of trimmed blocks");
    assert!(m.earlier_rows_trimmed, "the record says earlier rows trimmed blocks this count does not know about");
    assert!(res[1].flags.iter().any(|f| f == FLAG_EARLIER_TRIMS_UNTRACKED));
    assert!(res[1].flags.iter().any(|f| f == FLAG_READS_OF_TRIMMED), "the note survives the merge of the passes into the row result");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Run level: a trim-in-the-mix refusal on any row stops the whole run in the pre-pass, before the quiet check and before
/// the test file is prepared. The refused row uses queue depth 4 (no `Io::Sync` arm, so even a broken gate could not send a
/// trim), after a plain row that would run. Proven by the run record (no target kind, no quiet gate, nothing written) and,
/// on Linux, by the scratch folder staying empty (on Windows the run folder would go to the drive root, shared with tests
/// running in parallel, so the record is the proof there).
#[test]
fn a_trim_mix_refusal_stops_the_run_before_the_test_file_is_prepared() {
    let root = crate::bench::test_root();
    let scratch = root.join(format!("mapio-trimmix-prepass-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).unwrap();
    #[cfg(windows)]
    let drive = format!("{}:", root.to_string_lossy().chars().next().unwrap().to_ascii_uppercase());
    #[cfg(not(windows))]
    let drive = scratch.to_string_lossy().into_owned();
    let plain = TestSpec { name: "plain".into(), bs: 4096, qd: 1, threads: 1, read_pct: 0, secs: Some(1), ..Default::default() };
    let refused = TestSpec { name: "mix QD4".into(), qd: 4, trim_mix_pct: Some(10), trim_opt_in: Some(true), ..plain.clone() };
    let cfg = BenchConfig { drive, size_mb: 64, secs: 1, tests: vec![plain, refused], label: "prepass".into(), repeat: 1, gap_ms: 0, unbuffered: false, write_through: false, pattern: "random".into(), sync_q1: true, no_retest: true, ..Default::default() };
    let events = Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured = events.clone();
    run(cfg, Arc::new(AtomicBool::new(false)), move |ev| captured.lock().unwrap().push(ev));
    let events = events.lock().unwrap();
    assert!(!events.iter().any(|e| matches!(e, BenchEvent::Start { .. } | BenchEvent::Result { .. })), "no row started");
    let Some(BenchEvent::Failed { run, error }) = events.last() else { panic!("expected a refused run") };
    assert!(error.contains("mix QD4") && error.contains("QD1"), "the refusal names the row and the reason: {error}");
    assert_eq!((run.prepare_bytes_w, run.total_bytes_w, run.total_bytes_r), (0, 0, 0), "nothing was filled, written or read");
    let m = run.manifest.as_ref().expect("a failed run keeps its manifest");
    assert!(matches!(&m.target_kind, crate::manifest::Field::Unknown(s) if s == "not collected"), "the run stopped before the target was set up");
    assert!(matches!(&m.quiet_gate, crate::manifest::Field::Unknown(s) if s == "not collected"), "the quiet check never started");
    #[cfg(not(windows))]
    assert_eq!(std::fs::read_dir(&scratch).unwrap().count(), 0, "no test folder or file was created");
    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn the_load_knobs_are_refused_with_verify_replay_and_recording_before_any_io() {
    // Knobs can meet on one row: each pair that cannot be measured honestly is refused.
    let base = TestSpec { name: "x".into(), bs: 8192, qd: 1, threads: 1, read_pct: 50, ..Default::default() };
    let mix = Some(vec![super::spec::SizeLine { bs: 4096, pct: 50 }, super::spec::SizeLine { bs: 8192, pct: 50 }]);
    let cfg = BenchConfig { verify: super::verify::VerifyMode::OnRead, sync_q1: true, ..Default::default() };
    for (what, row) in [
        ("trim mix", TestSpec { trim_mix_pct: Some(10), trim_opt_in: Some(true), ..base.clone() }),
        ("size mix", TestSpec { size_mix: mix.clone(), ..base.clone() }),
        ("refill", TestSpec { refill_pct: Some(10), read_pct: 0, ..base.clone() }),
    ] {
        let e = super::runner::row_refusal(&row, &cfg, false).unwrap_or_else(|| panic!("{what} with verify must be refused"));
        assert!(e.contains("verification") || e.contains("verify"), "{what}: {e}");
    }
    for (what, row) in [
        ("size mix", TestSpec { size_mix: mix.clone(), ..base.clone() }),
        ("burst", TestSpec { burst: Some(4), burst_delay_us: Some(10), ..base.clone() }),
        ("trim mix", TestSpec { trim_mix_pct: Some(10), ..base.clone() }),
        ("arrival", TestSpec { arrival: Some("poisson".into()), ..base.clone() }),
    ] {
        let r = TestSpec { replay_trace: Some("t.log".into()), ..row };
        let e = super::runner::load_replay(&r, false, false, 1 << 30, None).err().unwrap_or_else(|| panic!("{what} on a replay must be refused"));
        assert!(e.contains("replay takes its sizes"), "{what}: {e}");
    }
    for row in [TestSpec { size_mix: mix.clone(), ..base.clone() }, TestSpec { trim_mix_pct: Some(10), ..base.clone() }] {
        let r = TestSpec { record_trace: Some("rec.log".into()), ..row };
        let e = super::runner::check_record(&r, false, false, None, None).unwrap_err();
        assert!(e.contains("cannot be recorded"), "{e}");
    }
}
