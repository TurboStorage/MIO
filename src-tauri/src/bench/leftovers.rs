//! Tests for benchmark features and the existing-file target.
//! Real file I/O goes through `test_root()`, never `temp_dir()` or a working drive.
use super::*;

fn spec(name: &str) -> TestSpec {
    TestSpec { name: name.into(), bs: 4096, qd: 1, threads: 1, seq: false, read_pct: 100, secs: Some(1), ..Default::default() }
}

// ---- LL-N7: an affinity_list entry above 255 is never cast down to another CPU ----

#[test]
fn affinity_list_entries_are_mapped_not_truncated() {
    #[cfg(unix)]
    {
        assert_eq!(cpu_from_list_entry(5).unwrap(), Cpu { group: 0, number: 5 });
        // CPU 300 is group 1, number 44; `300 as u8` would have pinned CPU 44.
        assert_eq!(cpu_from_list_entry(300).unwrap(), Cpu { group: 1, number: 44 });
        assert_eq!(linux_cpu_id(cpu_from_list_entry(1023).unwrap()), 1023);
    }
    #[cfg(not(unix))]
    {
        assert_eq!(cpu_from_list_entry(63).unwrap(), Cpu { group: 0, number: 63 });
        // 64 to 255 fit a Cpu but not a worker's one-word group mask: refused here, not after the file is made.
        for n in [64u32, 100, 255, 300] {
            let e = cpu_from_list_entry(n).unwrap_err();
            assert!(e.contains(&n.to_string()) && e.contains("0-63"), "{e}: the refusal names the entry and the limit");
        }
    }
}

#[test]
fn a_run_with_an_oversize_affinity_entry_is_refused_by_name_before_any_worker_starts() {
    // Windows refuses; Linux maps it (and would then fail in sched_setaffinity on a machine without that CPU, which is the
    // OS's refusal, not a silent other CPU). Only the Windows half is a pure refusal.
    #[cfg(not(unix))]
    {
        let o = Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, unbuffered: false, write_through: false, pattern: "random".into(), ident: None, physical: None, raw_edge: 0, volumes_checked: false, error_log: None, existing: false, affinity: Affinity::None, affinity_start: 0, affinity_list: vec![1, 300], topology: None, per_entry_stamp: false, sync_q1: false, tuning: Tuning::default(), buffers: BufPlan::default() };
        let spec = TestSpec { threads: 2, ..spec("affinity") };
        let stop = Arc::new(AtomicBool::new(false));
        let traffic = Arc::new(std::sync::Mutex::new(Traffic::default()));
        let r = run_test(Path::new("unused"), 1 << 20, 1, &spec, &o, 1, &stop, &traffic, None, |_, _, _| {});
        assert!(r.unwrap_err().contains("300"));
    }
}

// ---- NE-L6e: Linux thread priority is real or refused, never a silent no-op ----

#[cfg(unix)]
#[test]
fn linux_thread_priority_is_applied_or_refused_with_a_reason() {
    use super::sys;
    assert_eq!(sys::nice_for_level(0), 0);
    assert_eq!(sys::nice_for_level(1), -5);
    assert_eq!(sys::nice_for_level(2), -10);
    // A fresh thread, so a granted change does not stay on the test thread.
    let (granted, msg, before, nice) = std::thread::spawn(|| {
        // SAFETY: getpriority/gettid take plain integers.
        let now = || unsafe { libc::getpriority(libc::PRIO_PROCESS, libc::syscall(libc::SYS_gettid) as libc::id_t) };
        let before = now();
        let r = sys::set_thread_priority(2);
        (r.is_ok(), r.err().unwrap_or_default(), before, now())
    })
    .join()
    .unwrap();
    if granted {
        assert_eq!(nice, -10, "the call said ok, so the thread really runs at nice -10 (no silent no-op)");
    } else {
        assert!(msg.contains("CAP_SYS_NICE") && msg.contains("nice -10"), "refusal names the capability and the value: {msg}");
        assert_eq!(nice, before, "a refused change leaves the thread as it was");
    }
    // Level 0 (normal) never touches the kernel.
    assert!(sys::set_thread_priority(0).is_ok());
}

#[test]
fn a_worker_thread_opts_out_of_power_throttling() {
    // Windows 11 has the thread and process throttling classes, so the opt-out is accepted; Linux has nothing to opt out of.
    assert!(std::thread::spawn(sys::full_speed_current_thread).join().unwrap());
}

#[cfg(unix)]
#[test]
fn a_refused_priority_fails_the_test_start_instead_of_running_at_normal_priority() {
    let can = std::thread::spawn(|| sys::set_thread_priority(1).is_ok()).join().unwrap();
    if can {
        eprintln!("SKIPPED a_refused_priority_fails_the_test_start: this process may raise priority (CAP_SYS_NICE)");
        return;
    }
    let dir = crate::bench::test_root().join(format!("mapio-prio-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("mapio-bench.tmp");
    let stop = Arc::new(AtomicBool::new(false));
    let traffic = Arc::new(std::sync::Mutex::new(Traffic::default()));
    let base = Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, unbuffered: false, write_through: false, pattern: "random".into(), ident: None, physical: None, raw_edge: 0, volumes_checked: false, error_log: None, existing: false, affinity: Affinity::None, affinity_start: 0, affinity_list: vec![], topology: None, per_entry_stamp: false, sync_q1: false, tuning: Tuning::default(), buffers: BufPlan::default() };
    let id = prepare(&file, 8 << 20, &base, 7, &stop, &traffic, &|_| {}).unwrap();
    let o = Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, ident: Some(id), tuning: Tuning { priority: Priority::Highest, ..Tuning::default() }, ..base };
    let spec = TestSpec { secs: Some(1), ..spec("prio") };
    let r = run_test(&file, 8 << 20, 1, &spec, &o, 1, &stop, &traffic, None, |_, _, _| {});
    let e = r.expect_err("a priority the OS refuses must fail the test");
    assert!(e.contains("CAP_SYS_NICE"), "{e}");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- A10: the Windows Port counter is a Cell, so the port must never be shared between threads ----

#[cfg(windows)]
#[test]
fn windows_port_is_send_and_not_sync() {
    fn is_send<T: Send>() {}
    is_send::<sys::Port>();
    // Compiles only while `Port` is NOT `Sync`: if `Sync` is ever added, `<T as Ambiguous<_>>` has two candidates and the
    // test stops compiling, which is the cue to turn `pending` into an atomic.
    trait Ambiguous<X> {
        fn probe() {}
    }
    impl<T: ?Sized> Ambiguous<()> for T {}
    impl<T: ?Sized + Sync> Ambiguous<u8> for T {}
    <sys::Port as Ambiguous<_>>::probe();
}

// ======================================================================================================================
// Existing-file target: READ-ONLY. Real I/O goes to `test_root()` (G: on Windows, /dev/shm
// under WSL); nothing here points at a working drive or a real device.
// ======================================================================================================================

use sha2::{Digest, Sha256};

const MIB: u64 = 1 << 20;

static MASTER_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
static MASTER_USES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
/// Tests that use the shared 64 MiB target (`with_master`). The last of them removes it. A filtered run (`cargo test
/// leftovers::x`) leaves the folder behind until the next full run replaces it.
const MASTER_TESTS: usize = if cfg!(unix) { 17 } else { 15 };

/// Every real-I/O test of this file runs one at a time (and the read-only ones share one 64 MiB file), so the extra load on
/// the test drive stays small: the paced-flush contract tests next to them measure 200 flushed writes a second and fail
/// when the drive is busy.
fn serial() -> std::sync::MutexGuard<'static, ()> {
    MASTER_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// A fresh folder under `test_root()` holding one `mb` MiB file of non-zero, non-repeating data (so a zero-filled or
/// replaced file is never mistaken for it). Returns (folder, file).
fn make_target(tag: &str, mb: u64) -> (PathBuf, PathBuf) {
    use std::io::Write;
    let dir = crate::bench::test_root().join(format!("mapio-ex-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("customer-data.bin");
    let mut f = std::fs::File::create(&file).unwrap();
    let mut x = Xor(0x1234_5678_9ABC_DEF1);
    let mut chunk = vec![0u8; 1 << 20];
    for _ in 0..mb {
        for b in chunk.chunks_mut(8) {
            let v = x.next().to_le_bytes();
            b.copy_from_slice(&v[..b.len()]);
        }
        f.write_all(&chunk).unwrap();
    }
    f.sync_all().unwrap();
    (dir, file)
}

/// Runs `f` on the shared target: a 64 MiB file that is only ever read or refused, never changed (each test also checks
/// that with a fingerprint).
fn with_master<R>(f: impl FnOnce(&Path, &Path) -> R) -> R {
    let _g = serial();
    let dir = crate::bench::test_root().join(format!("mapio-ex-master-{}", std::process::id()));
    let file = dir.join("customer-data.bin");
    if !file.exists() {
        let (d, fl) = make_target("master", 64);
        debug_assert_eq!((d, fl), (dir.clone(), file.clone()));
    }
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&dir, &file)));
    if MASTER_USES.fetch_add(1, Ordering::SeqCst) + 1 >= MASTER_TESTS {
        let _ = std::fs::remove_dir_all(&dir);
    }
    match r {
        Ok(v) => v,
        Err(p) => std::panic::resume_unwind(p),
    }
}

/// Length, SHA-256 of the contents, and the names in the file's folder: what "untouched" means.
fn fingerprint(file: &Path) -> (u64, String, Vec<String>) {
    let bytes = std::fs::read(file).unwrap();
    let mut names: Vec<String> = std::fs::read_dir(file.parent().unwrap()).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    (bytes.len() as u64, Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect(), names)
}

fn read_test(name: &str, bs: u64, qd: u32, seq: bool, read_pct: u32) -> TestSpec {
    TestSpec { name: name.into(), bs, qd, threads: 1, seq, read_pct, secs: Some(1), ..Default::default() }
}

fn existing_cfg(file: &Path, tests: Vec<TestSpec>, valid: bool) -> BenchConfig {
    BenchConfig {
        drive: String::new(), // ignored for an existing file
        target: Some(BenchTarget::ExistingFile { path: file.to_string_lossy().into_owned(), contents_known_valid: valid }),
        size_mb: 64,
        secs: 1,
        tests,
        label: "existing".into(),
        repeat: 1,
        gap_ms: 0,
        unbuffered: false,
        write_through: false,
        pattern: "random".into(),
        no_retest: true,
        ..Default::default()
    }
}

/// Runs `cfg` and returns the closing event. `on_start` is called for every Start event (a stop test sets the flag there).
fn run_to_end(cfg: BenchConfig, stop: Arc<AtomicBool>, on_start: impl Fn() + Send + Sync + 'static) -> BenchEvent {
    let last = Arc::new(std::sync::Mutex::new(None::<BenchEvent>));
    let l2 = last.clone();
    run(cfg, stop, move |ev| match ev {
        BenchEvent::Start { .. } => on_start(),
        e @ (BenchEvent::Done { .. } | BenchEvent::Failed { .. } | BenchEvent::Stopped { .. }) => *l2.lock().unwrap() = Some(e),
        _ => {}
    });
    let e = last.lock().unwrap().take();
    e.expect("a run always ends with Done, Failed or Stopped")
}

/// A run that gets past the CPU/disk quiet check by the test-only thread switch (see `SKIP_QUIET_GATE`): parallel tests make
/// the real check fail at random, and the check is not what these tests are about. The run itself is the real `run()`.
fn run_past_quiet_gate(make: impl Fn() -> BenchConfig) -> BenchEvent {
    SKIP_QUIET_GATE.with(|c| c.set(true));
    let e = run_to_end(make(), Arc::new(AtomicBool::new(false)), || {});
    SKIP_QUIET_GATE.with(|c| c.set(false));
    e
}

fn flags_of(run: &BenchRun) -> Vec<Vec<String>> {
    run.results.iter().map(|r| r.flags.clone()).collect()
}

/// A refused run: the refusal text, with the record's guarantees checked (nothing ran, the quiet check never started).
fn refused_with(cfg: BenchConfig) -> String {
    let ev = run_to_end(cfg, Arc::new(AtomicBool::new(false)), || {});
    let BenchEvent::Failed { error, run } = ev else { panic!("expected a refusal, got {ev:?}") };
    assert!(run.results.is_empty() && run.total_bytes_r == 0 && run.total_bytes_w == 0 && run.prepare_bytes_w == 0);
    assert!(matches!(run.manifest.as_ref().unwrap().quiet_gate, crate::manifest::Field::Unknown(_)), "refused before the quiet check: {error}");
    assert!(error.starts_with("Refused"), "{error}");
    error
}

#[test]
fn an_existing_file_is_read_without_being_created_filled_changed_or_deleted() {
    with_master(|dir, file| {
        let before = fingerprint(file);
        let tests = || vec![read_test("RND 4K Q2 read", 4096, 2, false, 100), read_test("SEQ 1M Q2 read", 1 << 20, 2, true, 100)];
        let ev = run_past_quiet_gate(|| existing_cfg(file, tests(), false));
        let BenchEvent::Done { run } = ev else { panic!("expected Done, got {ev:?}") };
        assert_eq!(run.results.len(), 2);
        assert!(run.results.iter().all(|r| r.ops_r > 0 && r.ops_w == 0), "it read, and wrote nothing");
        assert_eq!((run.prepare_bytes_w, run.total_bytes_w), (0, 0), "no preparation, no writes");
        assert!(run.total_bytes_r > 0);
        // Present and byte-identical, nothing else created beside it (no mapio-bench-* folder, no temp file).
        assert_eq!(fingerprint(file), before, "the file and its folder are exactly as they were");
        // The record: target mode, size, mtime, path hash, regions unknown, and the caller's word apart.
        let m = run.manifest.as_ref().expect("manifest");
        assert_eq!(m.target_mode, crate::manifest::Field::Known("existing_file".into()));
        assert!(matches!(&m.contents_known_valid, crate::manifest::Field::Unknown(why) if why.contains("cannot tell")), "{:?}", m.contents_known_valid);
        assert_eq!(m.contents_declared_by_caller, crate::manifest::Field::Known(false));
        assert_eq!(m.target_size_bytes, crate::manifest::Field::Known(64 * MIB));
        assert!(matches!(m.target_mtime_ms, crate::manifest::Field::Known(t) if t > 0));
        assert!(matches!(&m.target_path_hash, crate::manifest::Field::Known(h) if h.len() == 12));
        assert!(matches!(&m.unfilled_regions, crate::manifest::Field::Unknown(why) if why.contains("cannot see")));
        for f in flags_of(&run) {
            assert!(f.contains(&FLAG_EXISTING_FILL_UNVERIFIED.to_string()), "no prefill, so the cold/unfilled-extents warning stays: {f:?}");
        }
        assert!(!run.drive.is_empty() && run.drive != file.to_string_lossy(), "the run's drive is the drive or folder, not the file");
        // Declared valid by the caller: the warning goes (the file is dense), but the manifest still does not say "known".
        let ev = run_past_quiet_gate(|| existing_cfg(file, tests(), true));
        let BenchEvent::Done { run } = ev else { panic!("expected Done, got {ev:?}") };
        let m = run.manifest.as_ref().unwrap();
        assert_eq!(m.contents_declared_by_caller, crate::manifest::Field::Known(true));
        assert!(matches!(m.contents_known_valid, crate::manifest::Field::Unknown(_)), "the caller's word never becomes known-valid: {:?}", m.contents_known_valid);
        for f in flags_of(&run) {
            // Declared valid on a dense file: the warning goes only where the valid data length (Windows) or the unwritten-extent
            // map (Linux ext4/xfs) was actually read. Where it could not be (tmpfs), the warning stays and says why.
            let unknown = f.contains(&FLAG_EXISTING_VDL_UNKNOWN.to_string());
            assert_eq!(f.contains(&FLAG_EXISTING_FILL_UNVERIFIED.to_string()), unknown, "declared valid and dense: {f:?}");
        }
        assert_eq!(fingerprint(file), before);
        let _ = dir;
    });
}

#[test]
fn every_kind_of_write_spec_is_refused_on_an_existing_file_before_anything_starts() {
    with_master(|_dir, file| {
        let before = fingerprint(file);
        let one = |t: TestSpec| existing_cfg(file, vec![t], true);
        let cases: Vec<(&str, BenchConfig)> = vec![
            ("write-only", one(read_test("w", 4096, 1, false, 0))),
            ("mixed", one(read_test("m", 4096, 1, false, 50))),
            ("99% reads", one(read_test("m99", 4096, 1, false, 99))),
            ("flush", one(TestSpec { flush: true, ..read_test("f", 4096, 1, false, 100) })),
            ("fsync every", one(TestSpec { fsync_every: Some(4), ..read_test("fs", 4096, 1, false, 100) })),
            ("trim", one(TestSpec { trim_pct: Some(10), ..read_test("t", 4096, 1, false, 100) })),
            ("trim in the mix", one(TestSpec { trim_mix_pct: Some(10), ..read_test("t", 4096, 1, false, 100) })),
            ("read share above 100", one(read_test("over", 4096, 1, false, 101))),
            ("sprandom", BenchConfig { sprandom: true, ..one(read_test("r", 4096, 1, false, 100)) }),
            ("prealloc", BenchConfig { tuning: Tuning { prealloc: true, ..Tuning::default() }, ..one(read_test("r", 4096, 1, false, 100)) }),
        ];
        for (what, cfg) in cases {
            let e = refused_with(cfg);
            assert!(e.contains("read-only") || e.contains("above 100") || e.contains("Prealloc"), "{what}: {e}");
        }
        // The one-line check at the point of use refuses too, whatever the start-of-run checks did.
        let o = Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, unbuffered: false, write_through: false, pattern: "random".into(), ident: None, physical: None, raw_edge: 0, volumes_checked: false, error_log: None, existing: true, affinity: Affinity::None, affinity_start: 0, affinity_list: vec![], topology: None, per_entry_stamp: false, sync_q1: false, tuning: Tuning::default(), buffers: BufPlan::default() };
        let stop = Arc::new(AtomicBool::new(false));
        let traffic = Arc::new(std::sync::Mutex::new(Traffic::default()));
        let e = run_test(file, 64 * MIB, 1, &read_test("w", 4096, 1, false, 0), &o, 1, &stop, &traffic, None, |_, _, _| {}).unwrap_err();
        assert!(e.contains("read-only"), "{e}");
        assert_eq!(traffic.lock().unwrap().written, 0);
        // And a file that shrank since the run started is refused at the point of use, not read past its end.
        let tiny = file.with_file_name("shrunk.bin");
        std::fs::write(&tiny, vec![1u8; 4096]).unwrap();
        let e = run_test(&tiny, 64 * MIB, 1, &read_test("r", 4096, 1, false, 100), &o, 1, &stop, &traffic, None, |_, _, _| {}).unwrap_err();
        assert!(e.contains("shorter") && e.contains("changed"), "{e}");
        std::fs::remove_file(&tiny).unwrap();
        assert_eq!(fingerprint(file), before, "refused runs change nothing");
    });
}

#[test]
fn flush_on_an_all_read_row_is_refused_in_every_mode_and_a_read_share_above_100_too() {
    let o = Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, unbuffered: false, write_through: false, pattern: "random".into(), ident: None, physical: None, raw_edge: 0, volumes_checked: false, error_log: None, existing: false, affinity: Affinity::None, affinity_start: 0, affinity_list: vec![], topology: None, per_entry_stamp: false, sync_q1: true, tuning: Tuning::default(), buffers: BufPlan::default() };
    let e = validate_controls(&TestSpec { flush: true, ..read_test("rf", 4096, 1, false, 100) }, &o).unwrap_err();
    assert!(e.contains("all-read"), "{e}");
    let e = validate_controls(&TestSpec { fsync_every: Some(2), ..read_test("rs", 4096, 1, false, 100) }, &o).unwrap_err();
    assert!(e.contains("all-read"), "{e}");
    assert!(validate_controls(&TestSpec { flush: true, ..read_test("wf", 4096, 1, false, 0) }, &o).is_ok(), "a write row may flush");
    assert!(validate_controls(&read_test("over", 4096, 1, false, 150), &o).unwrap_err().contains("above 100"));
    // The same refusals at the top of a run, before a file is made.
    let dir = crate::bench::test_root();
    let mut cfg = existing_cfg(&dir.join("unused.bin"), vec![], false);
    cfg.target = None;
    cfg.drive = existing::drive_of(&dir.to_string_lossy(), cfg!(windows));
    cfg.tests = vec![TestSpec { flush: true, ..read_test("rf", 4096, 1, false, 100) }];
    assert!(refused_with(cfg.clone()).contains("all-read"));
    cfg.tests = vec![read_test("over", 4096, 1, false, 101)];
    assert!(refused_with(cfg).contains("above 100"));
}

#[test]
fn a_stopped_existing_file_run_leaves_the_file_where_it_is() {
    with_master(|_dir, file| {
        let before = fingerprint(file);
        let stop = Arc::new(AtomicBool::new(false));
        let s2 = stop.clone();
        SKIP_QUIET_GATE.with(|c| c.set(true));
        let e = run_to_end(existing_cfg(file, vec![read_test("RND 4K read", 4096, 2, false, 100)], false), stop.clone(), move || s2.store(true, Ordering::Relaxed));
        SKIP_QUIET_GATE.with(|c| c.set(false));
        assert!(matches!(e, BenchEvent::Stopped { .. }), "stopped on the first test, got {e:?}");
        assert_eq!(fingerprint(file), before, "a stop is not a cleanup: the file stays");
    });
}

#[test]
fn a_failed_existing_file_run_leaves_the_file_where_it_is() {
    // A real failure after the checks pass: a block size the engine refuses, so the error comes from `run_test`.
    with_master(|_dir, file| {
        let before = fingerprint(file);
        let ev = run_past_quiet_gate(|| existing_cfg(file, vec![read_test("bad block", 1000, 1, false, 100)], false));
        let BenchEvent::Failed { error, .. } = ev else { panic!("expected Failed, got {ev:?}") };
        assert!(error.contains("512-byte"), "{error}");
        assert_eq!(fingerprint(file), before);
    });
}

#[test]
fn directories_devices_links_short_missing_and_hard_linked_targets_are_refused_before_the_quiet_check() {
    with_master(|dir, file| {
        let before = fingerprint(file);
        let refused = |path: &Path| refused_with(existing_cfg(path, vec![read_test("RND 4K read", 4096, 1, false, 100)], true));
        assert!(refused(dir).contains("folder"));
        assert!(refused(&dir.join("no-such-file.bin")).contains("could not examine"));
        let small = dir.join("small.bin");
        std::fs::write(&small, vec![7u8; 1 << 20]).unwrap();
        assert!(refused(&small).contains("smaller than"));
        std::fs::remove_file(&small).unwrap();
        let alias = dir.join("alias.bin");
        std::fs::hard_link(file, &alias).unwrap();
        assert!(refused(file).contains("hard links"));
        assert!(refused(&alias).contains("hard links"));
        std::fs::remove_file(&alias).unwrap();
        #[cfg(unix)]
        {
            let link = dir.join("link.bin");
            std::os::unix::fs::symlink(file, &link).unwrap();
            assert!(refused(&link).contains("link"));
            std::fs::remove_file(&link).unwrap();
            assert!(refused(Path::new("/dev/null")).contains("/dev"));
        }
        #[cfg(windows)]
        {
            assert!(refused(Path::new("\\\\.\\PhysicalDrive0")).contains("full local path"));
            assert!(refused(Path::new("\\\\?\\GLOBALROOT\\Device\\HarddiskVolume1\\x.bin")).contains("full local path"));
        }
        assert_eq!(fingerprint(file), before);
    });
}

/// B1: a junction (Windows) or symlink (Linux) above the file used to slip past, with the quiet check, the drive record and
/// the manifest describing the typed path while the I/O went to the real one. The handle's real path must equal the typed one.
#[test]
fn a_junction_or_symlink_in_the_middle_of_the_path_is_refused_and_a_run_folder_behind_one_is_seen() {
    with_master(|dir, file| {
        let before = fingerprint(file);
        let jdir = dir.join("hop");
        let _ = std::fs::remove_dir_all(&jdir);
        #[cfg(windows)]
        {
            // mklink /J needs no privilege. The junction points at another folder under the test root.
            let st = std::process::Command::new("cmd").args(["/C", "mklink", "/J", &jdir.to_string_lossy(), &dir.to_string_lossy()]).output().unwrap();
            assert!(st.status.success(), "could not make a junction: {}", String::from_utf8_lossy(&st.stdout));
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir, &jdir).unwrap();
        let through = jdir.join("customer-data.bin");
        assert!(through.exists(), "the file is reachable through the hop");
        let e = refused_with(existing_cfg(&through, vec![read_test("RND 4K read", 4096, 1, false, 100)], true));
        assert!(e.contains("really") && (e.contains("junction") || e.contains("link")), "{e}");
        // The same file named by its real path is accepted (reads fine), so the refusal was about the hop and nothing else.
        let ev = run_past_quiet_gate(|| existing_cfg(file, vec![read_test("RND 4K read", 4096, 1, false, 100)], true));
        assert!(matches!(ev, BenchEvent::Done { .. }), "{ev:?}");
        #[cfg(windows)]
        {
            // A junction to another drive: only examined (attribute access), never opened for data. Needs a regular file at
            // the root of the other drive to name; skipped, saying so, when F: has none.
            let other_root = Path::new("F:\\");
            let file_there = std::fs::read_dir(other_root).ok().and_then(|rd| rd.flatten().map(|e| e.path()).find(|p| p.is_file()));
            match file_there {
                Some(f) => {
                    let j2 = dir.join("hop2");
                    let _ = std::fs::remove_dir_all(&j2);
                    let st = std::process::Command::new("cmd").args(["/C", "mklink", "/J", &j2.to_string_lossy(), "F:\\"]).output().unwrap();
                    assert!(st.status.success());
                    let via = j2.join(f.file_name().unwrap());
                    let e = refused_with(existing_cfg(&via, vec![read_test("RND 4K read", 4096, 1, false, 100)], true));
                    assert!(e.contains("really") && e.contains("F:"), "{e}");
                    let _ = std::fs::remove_dir(&j2);
                }
                None => eprintln!("SKIPPED the junction-to-another-drive half: no regular file at the root of F:"),
            }
        }
        #[cfg(windows)]
        let _ = std::fs::remove_dir(&jdir);
        #[cfg(unix)]
        let _ = std::fs::remove_file(&jdir);
        assert_eq!(fingerprint(file), before);
    });
}

#[test]
fn a_file_held_open_by_a_writer_is_refused() {
    let _g = serial();
    let (dir, file) = make_target("writer", 64);
    let before = fingerprint(&file);
    // An open handle with write access, held for the duration.
    let holder = std::fs::OpenOptions::new().read(true).write(true).open(&file).unwrap();
    #[cfg(windows)]
    {
        let e = refused_with(existing_cfg(&file, vec![read_test("RND 4K read", 4096, 1, false, 100)], true));
        assert!(e.contains("being written") || e.contains("writing to it"), "{e}");
    }
    #[cfg(unix)]
    {
        // A read lease is only granted to the file's owner; the owner here is this user, so the lease answers.
        let e = sys::refuse_if_held_by_writer(&file);
        match e {
            Err(m) => assert!(m.contains("open for writing"), "{m}"),
            Ok(Some(why)) => eprintln!("SKIPPED the Linux writer check: {why}"),
            Ok(None) => panic!("a writer holds the file open and the check said it was clear"),
        }
    }
    drop(holder);
    assert!(sys::refuse_if_held_by_writer(&file).is_ok(), "released: no writer");
    assert_eq!(fingerprint(&file), before);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn existing_file_path_text_rules() {
    let win = |p: &str| check_path_text(p, true);
    let unix = |p: &str| check_path_text(p, false);
    // The system drive is allowed: a read of it is a read.
    for ok in ["G:\\bench\\big.bin", "g:/bench/big.bin", "R:\\f", "C:\\Windows\\win.ini", "c:/Users/x/f.bin"] {
        assert!(win(ok).is_ok(), "{ok}");
    }
    for (bad, why) in [
        ("", "no path"),
        ("\\\\server\\share\\f.bin", "full local path"),
        ("\\\\.\\PhysicalDrive1", "full local path"),
        ("\\\\?\\Volume{1234}\\f.bin", "full local path"),
        ("G:f.bin", "full local path"),
        ("f.bin", "full local path"),
        ("G:\\f.bin:stream", "alternate data stream"),
        ("G:\\dir\\", "folder"),
        ("G:\\a\\..\\b.bin", ".."),
    ] {
        let e = win(bad).expect_err(bad);
        assert!(e.contains(why), "{bad}: {e}");
    }
    for ok in ["/mnt/test/big.bin", "/dev/shm/big.bin", "/home/me/big.bin", "/usr/share/big.bin"] {
        assert!(unix(ok).is_ok(), "{ok}");
    }
    for (bad, why) in [("rel/f.bin", "absolute"), ("/mnt/x/", "folder"), ("/mnt/../etc/passwd", ".."), ("/dev/nvme0n1", "/dev"), ("/proc/self/mem", "/proc"), ("/sys/block/sda/size", "/sys")] {
        let e = unix(bad).expect_err(bad);
        assert!(e.contains(why), "{bad}: {e}");
    }
    assert_eq!(drive_of("g:\\x\\y.bin", true), "G:");
    assert_eq!(drive_of("/mnt/test/y.bin", false), "/mnt/test");
    assert_eq!(drive_of("/y.bin", false), "/");
}

#[test]
fn reading_a_file_on_the_system_drive_or_volume_is_not_refused_by_any_check() {
    // No test reads a real system file (tests never point at C: or a real device). What is proven: no check
    // mentions the system drive or volume any more, and a path and info that describe a system-volume file pass.
    let id = sys::FileIdent { #[cfg(windows)] volume: 0xC0, #[cfg(windows)] index: 7, #[cfg(unix)] dev: 0xC0, #[cfg(unix)] ino: 7, #[cfg(unix)] btime: None, #[cfg(unix)] generation: None };
    #[cfg(windows)]
    let typed = "C:\\Users\\user\\big.bin";
    #[cfg(unix)]
    let typed = "/home/user/big.bin";
    assert!(check_path_text(typed, cfg!(windows)).is_ok());
    let info = ExistingFileInfo { kind: ExistingKind::Regular, ident: Some(id), len: 1 << 30, links: 1, sparse_or_compressed: false, final_path: Some(PathBuf::from(typed)), mtime_ms: 5, valid_data_short: Some(false), mount_hop: None };
    let c = check_info(Path::new(typed), &info, 64 * MIB, cfg!(windows)).unwrap();
    assert_eq!(c.len, 1 << 30);
    // Writes there are still refused, as everywhere.
    let e = validate(&ExistingTarget { path: PathBuf::from(typed), contents_declared_valid: true }, 64 * MIB, &[read_test("w", 4096, 1, false, 0)], false, false).unwrap_err();
    assert!(e.contains("read-only"), "{e}");
}

#[test]
fn a_target_inside_a_mapio_run_folder_is_refused_by_the_typed_and_the_real_path() {
    #[cfg(windows)]
    assert!(check_not_in_run_folder(Path::new("G:\\mapio-bench-1234-5678\\mapio-bench.tmp")).unwrap_err().contains("startup sweep"));
    #[cfg(unix)]
    assert!(check_not_in_run_folder(Path::new("/mnt/t/mapio-bench-1-2/f.bin")).unwrap_err().contains("startup sweep"));
    assert!(check_not_in_run_folder(Path::new("/mnt/t/mapio-bench-notes/f.bin")).is_ok(), "only the exact run-folder name is refused");
    assert!(check_not_in_run_folder(Path::new("/mnt/data/f.bin")).is_ok());
    // A hop into a run folder: the typed path looks innocent, the handle's real path is inside the folder.
    let id = sys::FileIdent { #[cfg(windows)] volume: 1, #[cfg(windows)] index: 2, #[cfg(unix)] dev: 1, #[cfg(unix)] ino: 2, #[cfg(unix)] btime: None, #[cfg(unix)] generation: None };
    #[cfg(windows)]
    let (typed, real) = ("G:\\data\\hop\\mapio-bench.tmp", "\\\\?\\G:\\data\\mapio-bench-1234-5678\\mapio-bench.tmp");
    #[cfg(unix)]
    let (typed, real) = ("/mnt/data/hop/mapio-bench.tmp", "/mnt/data/mapio-bench-1234-5678/mapio-bench.tmp");
    // The comparison itself catches the hop first; make the two equal to prove the run-folder rule also reads the real path.
    let info = ExistingFileInfo { kind: ExistingKind::Regular, ident: Some(id), len: 1 << 30, links: 1, sparse_or_compressed: false, final_path: Some(PathBuf::from(real)), mtime_ms: 1, valid_data_short: None, mount_hop: None };
    assert!(check_info(Path::new(typed), &info, 64 * MIB, cfg!(windows)).unwrap_err().contains("really"));
    assert!(check_info(Path::new(real), &info, 64 * MIB, cfg!(windows)).unwrap_err().contains("run folder"));
}

#[test]
fn what_the_handle_said_is_checked_against_what_the_run_needs() {
    #[cfg(windows)]
    let typed = "T:\\f.bin";
    #[cfg(unix)]
    let typed = "/mnt/t/f.bin";
    let p = Path::new(typed);
    let id = sys::FileIdent { #[cfg(windows)] volume: 1, #[cfg(windows)] index: 2, #[cfg(unix)] dev: 1, #[cfg(unix)] ino: 2, #[cfg(unix)] btime: None, #[cfg(unix)] generation: None };
    let good = ExistingFileInfo { kind: ExistingKind::Regular, ident: Some(id), len: 64 * MIB, links: 1, sparse_or_compressed: false, final_path: Some(PathBuf::from(typed)), mtime_ms: 9, valid_data_short: Some(false), mount_hop: None };
    let c = check_info(p, &good, 64 * MIB, cfg!(windows)).unwrap();
    assert_eq!((c.len, c.sparse_or_compressed, c.mtime_ms, c.path_hash.len()), (64 * MIB, false, 9, 12));
    let e = |info: ExistingFileInfo| check_info(p, &info, 64 * MIB, cfg!(windows)).unwrap_err();
    assert!(e(ExistingFileInfo { kind: ExistingKind::Directory, ..good.clone() }).contains("folder"));
    assert!(e(ExistingFileInfo { kind: ExistingKind::Link, ..good.clone() }).contains("link"));
    assert!(e(ExistingFileInfo { kind: ExistingKind::Device, ..good.clone() }).contains("device"));
    assert!(e(ExistingFileInfo { kind: ExistingKind::Other, ..good.clone() }).contains("not a regular file"));
    assert!(e(ExistingFileInfo { ident: None, ..good.clone() }).contains("could not be identified"));
    assert!(e(ExistingFileInfo { final_path: None, ..good.clone() }).contains("real location"));
    assert!(e(ExistingFileInfo { final_path: Some(PathBuf::from("/other/place/f.bin")), ..good.clone() }).contains("really"));
    assert!(e(ExistingFileInfo { links: 2, ..good.clone() }).contains("2 names"));
    assert!(e(ExistingFileInfo { len: 64 * MIB - 1, ..good.clone() }).contains("smaller than"));
    assert!(check_info(p, &ExistingFileInfo { sparse_or_compressed: true, ..good.clone() }, 64 * MIB, cfg!(windows)).unwrap().sparse_or_compressed);
    assert!(check_info(p, &ExistingFileInfo { len: 1 << 40, ..good }, 64 * MIB, cfg!(windows)).is_ok());
    // Windows compares without case, with either slash, ignoring the \\?\ prefix; Linux compares exactly.
    assert!(same_path("g:/Data/F.bin", "\\\\?\\G:\\data\\f.bin", true));
    assert!(!same_path("g:/Data/F.bin", "\\\\?\\F:\\data\\f.bin", true));
    assert!(same_path("/mnt/t/f.bin", "/mnt/t/f.bin", false));
    assert!(!same_path("/mnt/t/F.bin", "/mnt/t/f.bin", false));
}

#[test]
fn the_caller_s_word_never_clears_what_the_file_shows() {
    let t = |valid: bool| ExistingTarget { path: PathBuf::from("x"), contents_declared_valid: valid };
    let id = sys::FileIdent { #[cfg(windows)] volume: 0, #[cfg(windows)] index: 0, #[cfg(unix)] dev: 0, #[cfg(unix)] ino: 0, #[cfg(unix)] btime: None, #[cfg(unix)] generation: None };
    let c = |sparse: bool, vdl: Option<bool>| ExistingChecked { ident: id, len: 0, sparse_or_compressed: sparse, mtime_ms: 0, valid_data_short: vdl, writer_check_unknown: None, path_hash: String::new() };
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    assert_eq!(flags_for(&t(false), &c(false, Some(false))), s(&[FLAG_EXISTING_FILL_UNVERIFIED]));
    assert!(flags_for(&t(true), &c(false, Some(false))).is_empty(), "declared, dense, valid data length complete: nothing to warn about");
    assert_eq!(flags_for(&t(true), &c(false, None)), s(&[FLAG_EXISTING_FILL_UNVERIFIED, FLAG_EXISTING_VDL_UNKNOWN]), "a valid data length MapIO could not read keeps the warning: the caller's word is not evidence");
    assert_eq!(flags_for(&t(false), &c(false, None)), s(&[FLAG_EXISTING_FILL_UNVERIFIED, FLAG_EXISTING_VDL_UNKNOWN]));
    assert_eq!(flags_for(&t(true), &c(true, Some(false))), s(&[FLAG_EXISTING_FILL_UNVERIFIED, FLAG_EXISTING_SPARSE]), "sparse keeps the warning even when declared valid");
    assert_eq!(flags_for(&t(true), &c(false, Some(true))), s(&[FLAG_EXISTING_FILL_UNVERIFIED, FLAG_EXISTING_VALID_DATA_SHORT]), "a short valid data length keeps it too");
}

#[test]
fn a_sparse_file_is_detected_and_a_fully_written_one_is_not() {
    with_master(|dir, file| {
        let dense = sys::existing_file_info(file).unwrap();
        assert_eq!(dense.kind, ExistingKind::Regular);
        assert_eq!((dense.len, dense.links), (64 * MIB, 1));
        assert!(!dense.sparse_or_compressed, "a file written end to end is dense");
        assert!(dense.mtime_ms > 0);
        assert!(same_path(&file.to_string_lossy(), &dense.final_path.clone().unwrap().to_string_lossy(), cfg!(windows)), "the handle's real path is the typed one: {:?}", dense.final_path);
        // Valid data length: a fully written file reads Some(false) where the volume answers; never Some(true).
        assert_ne!(dense.valid_data_short, Some(true));
        #[cfg(unix)]
        {
            let hollow = dir.join("hollow.bin");
            std::fs::File::create(&hollow).unwrap().set_len(64 * MIB).unwrap();
            let info = sys::existing_file_info(&hollow).unwrap();
            // tmpfs and ext4 keep a set_len file as one hole; a filesystem that preallocates would answer false, so the
            // assertion only holds where it reports no blocks.
            use std::os::unix::fs::MetadataExt;
            let blocks = std::fs::metadata(&hollow).unwrap().blocks();
            if blocks == 0 {
                assert!(info.sparse_or_compressed, "an all-hole file is reported sparse");
            } else {
                eprintln!("NOTE: this filesystem allocates a set_len file ({blocks} blocks), so the hole case was not exercised");
            }
            let _ = std::fs::remove_file(&hollow);
        }
        #[cfg(windows)]
        {
            // set_len on NTFS extends the end of file without writing: the valid data length stays 0. This is the case the
            // old allocation check could not see.
            let hollow = dir.join("hollow.bin");
            std::fs::File::create(&hollow).unwrap().set_len(64 * MIB).unwrap();
            let info = sys::existing_file_info(&hollow).unwrap();
            eprintln!("NOTE: a set_len file on this volume reports valid_data_short = {:?}, sparse = {}", info.valid_data_short, info.sparse_or_compressed);
            assert_eq!(info.valid_data_short, Some(true), "a set_len file has no valid data: {info:?}");
            // And a fully written file reads as complete.
            assert_eq!(dense.valid_data_short, Some(false), "a file written end to end has all its data valid: {dense:?}");
            let _ = std::fs::remove_file(&hollow);
        }
        assert_eq!(sys::existing_file_info(dir).unwrap().kind, ExistingKind::Directory);
    });
}

#[test]
fn an_existing_file_target_parses_with_safe_defaults_and_cannot_join_a_drive_group() {
    let cfg: BenchConfig = serde_json::from_str(r#"{"size_mb":64,"secs":1,"tests":[],"label":"x","target":{"kind":"existing_file","path":"/mnt/t/f.bin"}}"#).unwrap();
    assert_eq!(cfg.drive, "", "drive may be left out");
    assert_eq!(cfg.target, Some(BenchTarget::ExistingFile { path: "/mnt/t/f.bin".into(), contents_known_valid: false }));
    assert!(crate::bench_group::validate(&cfg, &["G:".into()]).unwrap_err().contains("existing-file"));
    // There is no write permission to set: an old config that still carries one is not accepted as a way to write.
    let old: BenchConfig = serde_json::from_str(r#"{"size_mb":64,"secs":1,"tests":[{"name":"w","bs":4096,"qd":1,"seq":false,"read_pct":0}],"label":"x","target":{"kind":"existing_file","path":"/mnt/t/f.bin","allow_write_existing":true}}"#).unwrap();
    assert!(first_write_reason(&old.tests, false, false).unwrap().contains("writes"));
    // A manifest saved before the new fields still loads, and says so.
    let mut v = serde_json::to_value(crate::manifest::Manifest::empty()).unwrap();
    for k in ["target_mode", "contents_known_valid", "contents_declared_by_caller", "target_size_bytes", "target_mtime_ms", "target_path_hash", "unfilled_regions"] {
        v.as_object_mut().unwrap().remove(k);
    }
    let m: crate::manifest::Manifest = serde_json::from_value(v).unwrap();
    assert_eq!(m.target_mode, crate::manifest::Field::Unknown("not recorded".into()));
    assert_eq!(m.target_size_bytes, crate::manifest::Field::Unknown("not recorded".into()));
}

#[test]
fn an_existing_file_run_has_no_folder_to_remove_on_any_exit() {
    // The runner builds the existing-file `TestFolder` empty and without a guard, as the raw-disk branch does:
    // `cleanup` removes a file only when it holds a guard, and removing the empty path folder is a no-op.
    let _g = serial();
    let (dir, file) = make_target("folder", 1);
    let before = fingerprint(&file);
    let mut f = TestFolder { dir: PathBuf::new(), file: PathBuf::new(), guard: None };
    f.cleanup();
    drop(f);
    assert_eq!(fingerprint(&file), before);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- items 9 and 14 ----

#[test]
fn a_read_row_after_a_preconditioning_pass_says_the_file_was_rewritten_and_the_run_record_says_so() {
    let _g = serial();
    let (dir, _file) = make_target("precond", 1);
    // A created-file run (the default target) with SPRandom: the pass rewrites the 64 MiB test file the run made.
    let cfg = || BenchConfig {
        drive: existing::drive_of(&dir.to_string_lossy(), cfg!(windows)),
        size_mb: 64,
        secs: 1,
        tests: vec![read_test("RND 4K read", 4096, 2, false, 100)],
        label: "precond".into(),
        repeat: 1,
        gap_ms: 0,
        unbuffered: false,
        write_through: false,
        pattern: "random".into(),
        no_retest: true,
        sprandom: true,
        spr_num_regions: Some(4),
        spr_op: Some(0.1),
        not_applied: vec!["Fsync N=4 needs the blocking path".into()],
        ..Default::default()
    };
    #[cfg(unix)]
    let ok_target = true;
    #[cfg(windows)]
    let ok_target = true;
    assert!(ok_target);
    let ev = run_past_quiet_gate(cfg);
    let BenchEvent::Done { run } = ev else { panic!("expected Done, got {ev:?}") };
    assert!(run.preconditioned, "the run record says a preconditioning pass ran");
    assert!(run.results[0].flags.contains(&FLAG_PRECONDITIONED.to_string()), "{:?}", run.results[0].flags);
    assert_eq!(run.not_applied, vec!["Fsync N=4 needs the blocking path".to_string()], "the settings not sent are in the run record");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_oversize_affinity_entry_fails_before_the_test_file_is_made() {
    // Windows refuses an entry above 255; Linux maps it. Only the Windows half is a pure refusal, and it must come before
    // `prepare` has written 64 MiB.
    #[cfg(not(unix))]
    {
        let _g = serial();
        let dir = crate::bench::test_root().join(format!("mapio-ex-aff-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = BenchConfig { drive: existing::drive_of(&dir.to_string_lossy(), true), size_mb: 64, secs: 1, tests: vec![read_test("r", 4096, 1, false, 100)], label: "a".into(), repeat: 1, gap_ms: 0, pattern: "random".into(), affinity_list: vec![1, 300], ..Default::default() };
        let ev = run_to_end(cfg, Arc::new(AtomicBool::new(false)), || {});
        let BenchEvent::Failed { error, run } = ev else { panic!("expected a refusal, got {ev:?}") };
        assert!(error.contains("300"), "{error}");
        assert_eq!(run.prepare_bytes_w, 0, "refused before any file was prepared");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "no test folder was made");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// ---- further checks ----

#[test]
fn a_volume_or_mount_under_the_file_is_refused_and_the_message_says_which() {
    #[cfg(windows)]
    let typed = "G:\\bench\\big.bin";
    #[cfg(unix)]
    let typed = "/mnt/g/bench/big.bin";
    let id = sys::FileIdent { #[cfg(windows)] volume: 1, #[cfg(windows)] index: 2, #[cfg(unix)] dev: 1, #[cfg(unix)] ino: 2, #[cfg(unix)] btime: None, #[cfg(unix)] generation: None };
    let mut info = ExistingFileInfo { kind: ExistingKind::Regular, ident: Some(id), len: 1 << 30, links: 1, sparse_or_compressed: false, final_path: Some(PathBuf::from(typed)), mtime_ms: 1, valid_data_short: Some(false), mount_hop: None };
    assert!(check_info(Path::new(typed), &info, 64 * MIB, cfg!(windows)).is_ok());
    info.mount_hop = Some("the file is on a volume mounted at G:\\bench\\vhd\\, not on G:\\".into());
    let e = check_info(Path::new(typed), &info, 64 * MIB, cfg!(windows)).unwrap_err();
    assert!(e.contains("mounted at") && e.contains("different volume"), "{e}");
}

#[test]
fn a_real_file_on_the_typed_volume_has_no_mount_hop() {
    with_master(|_dir, file| {
        let info = sys::existing_file_info(file).unwrap();
        assert_eq!(info.mount_hop, None, "a plain file under the test root sits on the volume its path names");
    });
}

#[cfg(unix)]
#[test]
fn a_bind_mounted_file_or_a_file_on_another_device_than_its_folder_is_a_mount_hop() {
    // The check on real devices: /dev/shm is a tmpfs mounted under /dev; a file made there sits on the tmpfs while /dev is
    // devtmpfs, but the file's *folder* (/dev/shm) is the tmpfs root, so a normal file is not a hop. A hop needs the file
    // itself to be on another device than its folder, which a plain test cannot make without privileges; the logic is
    // proven on the real file (no hop) and on the pure comparison above.
    with_master(|_dir, file| {
        use std::os::unix::fs::MetadataExt;
        let m = std::fs::metadata(file).unwrap();
        let p = std::fs::metadata(file.parent().unwrap()).unwrap();
        assert_eq!(m.dev(), p.dev());
        assert_eq!(sys::existing_file_info(file).unwrap().mount_hop, None);
    });
}

#[test]
fn a_file_that_changes_during_the_run_is_noticed() {
    with_master(|_dir, file| {
        let info = sys::existing_file_info(file).unwrap();
        let c = check_info(file, &info, 64 * MIB, cfg!(windows)).unwrap();
        assert!(!changed_since(file, &c), "untouched");
    });
    // A copy that is then appended to: the size moves.
    let _g = serial();
    let (dir, f) = make_target("changed", 1);
    let probe = ExistingChecked { ident: sys::existing_file_info(&f).unwrap().ident.unwrap(), len: 1 << 20, sparse_or_compressed: false, mtime_ms: sys::existing_file_info(&f).unwrap().mtime_ms, valid_data_short: Some(false), writer_check_unknown: None, path_hash: String::new() };
    assert!(!changed_since(&f, &probe));
    use std::io::Write;
    std::fs::OpenOptions::new().append(true).open(&f).unwrap().write_all(b"x").unwrap();
    assert!(changed_since(&f, &probe), "a byte appended is seen");
    std::fs::remove_file(&f).unwrap();
    assert!(changed_since(&f, &probe), "a file that vanished counts as changed");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_writer_check_is_recorded_known_or_unknown_with_its_reason() {
    with_master(|_dir, file| {
        let before = fingerprint(file);
        let ev = run_past_quiet_gate(|| existing_cfg(file, vec![read_test("RND 4K read", 4096, 1, false, 100)], false));
        let BenchEvent::Done { run } = ev else { panic!("expected Done, got {ev:?}") };
        let m = run.manifest.as_ref().unwrap();
        match &m.writer_check {
            crate::manifest::Field::Known(t) => assert!(t.contains("no writer"), "{t}"),
            crate::manifest::Field::Unknown(why) => assert!(cfg!(unix) && !why.is_empty(), "only Unix may be unable to tell, and says why: {why}"),
        }
        #[cfg(windows)]
        assert!(m.writer_check.is_known(), "Windows always answers through the share mode");
        assert_eq!(fingerprint(file), before);
    });
}

#[test]
fn a_refused_or_failed_run_does_not_say_it_was_preconditioned() {
    with_master(|_dir, file| {
        // A refused existing-file run (SPRandom is a write) with sprandom set: the record says nothing was preconditioned.
        let cfg = BenchConfig { sprandom: true, ..existing_cfg(file, vec![read_test("r", 4096, 1, false, 100)], false) };
        let ev = run_to_end(cfg, Arc::new(AtomicBool::new(false)), || {});
        let BenchEvent::Failed { run, .. } = ev else { panic!("expected a refusal, got {ev:?}") };
        assert!(!run.preconditioned, "no pass ran, so the record must not say one did");
    });
}

#[cfg(unix)]
#[test]
fn unwritten_extents_are_seen_where_the_filesystem_answers_and_never_guessed_where_it_does_not() {
    use std::os::unix::io::AsRawFd;
    with_master(|dir, file| {
        // A fully written file: never "unwritten".
        assert_ne!(sys::existing_file_info(file).unwrap().valid_data_short, Some(true));
        // A preallocated, never-written file: fallocate makes unwritten extents on ext4/xfs/btrfs; tmpfs has no FIEMAP.
        let pre = dir.join("prealloc.bin");
        let f = std::fs::File::create(&pre).unwrap();
        let rc = unsafe { libc::fallocate(f.as_raw_fd(), 0, 0, (64 * MIB) as libc::off_t) };
        drop(f);
        if rc == 0 {
            match sys::existing_file_info(&pre).unwrap().valid_data_short {
                Some(true) => {}
                None => eprintln!("NOTE: this filesystem has no FIEMAP; the preallocated file reads as 'unknown', which keeps the warning"),
                Some(false) => panic!("a preallocated, never-written file must not look written"),
            }
        }
        let _ = std::fs::remove_file(&pre);
    });
}

#[test]
fn a_cloud_placeholder_is_a_kind_of_its_own_and_refused() {
    let info = ExistingFileInfo { kind: ExistingKind::Offline, ident: None, len: 0, links: 0, sparse_or_compressed: false, final_path: None, mtime_ms: 0, valid_data_short: None, mount_hop: None };
    let e = check_info(Path::new("X:\\f.bin"), &info, 64 * MIB, true).unwrap_err();
    assert!(e.contains("placeholder") && e.contains("download"), "{e}");
}

// ---- Cloud placeholder checks ----

#[test]
fn cloud_placeholders_are_told_from_links_by_their_reparse_tag() {
    // OneDrive files-on-demand and the other cloud-files providers: IO_REPARSE_TAG_CLOUD (0x9000001A) with a state in bits 12-15.
    for tag in [0x9000_001Au32, 0x9000_101A, 0x9000_901A, 0x9000_F01A] {
        assert!(is_cloud_reparse_tag(tag), "{tag:#x}");
    }
    // Symbolic link, junction (mount point), WSL symlink, dedup, app execution alias: links or other things, not placeholders.
    for tag in [0xA000_000Cu32, 0xA000_0003, 0xA000_001D, 0x8000_0013, 0x8000_001B, 0x9000_001B, 0] {
        assert!(!is_cloud_reparse_tag(tag), "{tag:#x}");
    }
    let info = ExistingFileInfo { kind: ExistingKind::Offline, ident: None, len: 0, links: 0, sparse_or_compressed: false, final_path: None, mtime_ms: 0, valid_data_short: None, mount_hop: None };
    assert!(check_info(Path::new("X:\\f.bin"), &info, 64 * MIB, true).unwrap_err().contains("placeholder"));
    let link = ExistingFileInfo { kind: ExistingKind::Link, ..info };
    assert!(check_info(Path::new("X:\\f.bin"), &link, 64 * MIB, true).unwrap_err().contains("link"));
}

#[test]
fn a_file_replaced_by_one_of_the_same_size_and_time_is_still_noticed() {
    let _g = serial();
    let (dir, f) = make_target("swap", 1);
    let first = sys::existing_file_info(&f).unwrap();
    let c = check_info(&f, &first, 1, cfg!(windows)).unwrap();
    assert!(!changed_since(&f, &c));
    // A different file with the same length and the same modification time, renamed over the original: only its identity differs.
    let other = dir.join("other.bin");
    std::fs::write(&other, vec![9u8; 1 << 20]).unwrap();
    let t = std::fs::metadata(&f).unwrap().modified().unwrap();
    std::fs::OpenOptions::new().write(true).open(&other).unwrap().set_modified(t).unwrap();
    std::fs::rename(&other, &f).unwrap();
    let now = sys::existing_file_info(&f).unwrap();
    assert_eq!((now.len, now.mtime_ms), (first.len, first.mtime_ms), "size and time are equal, as set up");
    assert!(changed_since(&f, &c), "the replaced file is noticed by its identity");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_affinity_list_must_name_cpus_the_machine_has() {
    let c = |n: u8| Cpu { group: 0, number: n };
    let t = Topology { l3: vec![], cores: vec![vec![c(0), c(1)], vec![c(2), c(3)]], ..Default::default() };
    assert!(check_affinity_list_present(&[0, 3], &t).is_ok());
    let e = check_affinity_list_present(&[1, 9], &t).unwrap_err();
    assert!(e.contains("CPU 9") && e.contains("not available"), "{e}");
}

#[test]
fn the_path_hash_follows_the_case_rules_of_the_os() {
    let id = sys::FileIdent { #[cfg(windows)] volume: 1, #[cfg(windows)] index: 2, #[cfg(unix)] dev: 1, #[cfg(unix)] ino: 2, #[cfg(unix)] btime: None, #[cfg(unix)] generation: None };
    let mk = |p: &str| ExistingFileInfo { kind: ExistingKind::Regular, ident: Some(id), len: 64 * MIB, links: 1, sparse_or_compressed: false, final_path: Some(PathBuf::from(p)), mtime_ms: 1, valid_data_short: Some(false), mount_hop: None };
    let h = |p: &str, win: bool| check_info(Path::new(p), &mk(p), 64 * MIB, win).unwrap().path_hash;
    assert_eq!(h("G:\\Data\\F.bin", true), h("g:\\data\\f.bin", true), "Windows paths compare without case");
    assert_ne!(h("/mnt/t/F.bin", false), h("/mnt/t/f.bin", false), "two Linux files that differ only in case are two files");
}

#[cfg(unix)]
#[test]
fn the_mount_check_refuses_when_it_cannot_be_made() {
    // The folder cannot be examined: the answer is a refusal text, never "no mount".
    let hop = sys::mount_hop(Path::new("/nonexistent-mapio-dir-xyz/f.bin"), None, 1);
    assert!(hop.as_deref().is_some_and(|m| m.contains("could not be examined")), "{hop:?}");
}

#[test]
fn a_manifest_of_a_created_file_run_says_why_no_writer_check_was_made() {
    let _g = serial();
    let dir = crate::bench::test_root().join(format!("mapio-ex-created-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = || BenchConfig { drive: existing::drive_of(&dir.to_string_lossy(), cfg!(windows)), size_mb: 64, secs: 1, tests: vec![read_test("r", 4096, 1, false, 100)], label: "c".into(), repeat: 1, gap_ms: 0, pattern: "random".into(), no_retest: true, ..Default::default() };
    let ev = run_past_quiet_gate(cfg);
    let BenchEvent::Done { run } = ev else { panic!("expected Done, got {ev:?}") };
    let m = run.manifest.as_ref().unwrap();
    assert!(matches!(&m.writer_check, crate::manifest::Field::Unknown(w) if w.contains("not an existing-file run")), "{:?}", m.writer_check);
    assert_eq!(m.target_mode, crate::manifest::Field::Known("created_file".into()));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_buffered_run_flags_every_row() {
    let _g = serial();
    let dir = crate::bench::test_root().join(format!("mapio-buffered-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = |unbuffered: bool| BenchConfig { drive: existing::drive_of(&dir.to_string_lossy(), cfg!(windows)), size_mb: 64, secs: 1, tests: vec![read_test("a", 4096, 1, false, 100), read_test("b", 4096, 1, false, 100)], label: "buffered".into(), repeat: 1, gap_ms: 0, pattern: "random".into(), no_retest: true, unbuffered, ..Default::default() };
    for (unbuffered, flagged) in [(false, true), (true, false)] {
        let ev = run_past_quiet_gate(|| cfg(unbuffered));
        let BenchEvent::Done { run } = ev else { panic!("expected Done, got {ev:?}") };
        assert_eq!(run.results.len(), 2);
        for r in &run.results {
            assert_eq!(r.flags.iter().any(|f| f == "buffered_io"), flagged, "{}: {:?}", r.name, r.flags);
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The outside engine here is a script that answers every call with a recorded fio result.
#[test]
fn a_run_on_an_outside_engine_does_each_row_once() {
    let _g = serial();
    let dir = crate::bench::test_root().join(format!("mapio-ext-rows-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let answer = dir.join("answer.json");
    std::fs::write(&answer, include_str!("external_fixtures/fio-3.43-json-plus-read.json")).unwrap();
    #[cfg(windows)]
    let (fio, engine) = (dir.join("fio.cmd"), "fio-windowsaio");
    #[cfg(windows)]
    std::fs::write(&fio, format!("@type \"{}\"\r\n", answer.display())).unwrap();
    #[cfg(unix)]
    let (fio, engine) = (dir.join("fio"), "fio-libaio");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(&fio, format!("#!/bin/sh\ncat '{}'\n", answer.display())).unwrap();
        std::fs::set_permissions(&fio, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mut cfg = BenchConfig { drive: existing::drive_of(&dir.to_string_lossy(), cfg!(windows)), size_mb: 64, secs: 1, tests: vec![read_test("first", 4096, 1, false, 100), read_test("second", 4096, 1, false, 100)], label: "outside".into(), repeat: 1, gap_ms: 0, pass_gap_ms: Some(0), pattern: "random".into(), no_retest: true, unbuffered: true, io_engine: Some(engine.into()), ..Default::default() };
    cfg.tool_paths.insert("fio".into(), fio.to_string_lossy().into_owned());
    // What the setup page sends with nearly every built-in profile.
    cfg.tuning.loop_mode = LoopMode::Lookaside;
    cfg.headline_policy = HeadlinePolicy::Median;
    // A run that repeats a row would never end: the third result stops it.
    let stop = Arc::new(AtomicBool::new(false));
    let (seen, halt) = (Arc::new(std::sync::Mutex::new(Vec::new())), stop.clone());
    let (names, last) = (seen.clone(), Arc::new(std::sync::Mutex::new(None)));
    let end = last.clone();
    SKIP_QUIET_GATE.with(|c| c.set(true));
    run(cfg, stop, move |e| {
        if let BenchEvent::Result { index, result } = &e {
            let mut n = names.lock().unwrap();
            n.push((*index, result.name.clone()));
            if n.len() > 2 { halt.store(true, Ordering::Relaxed); }
        }
        if matches!(e, BenchEvent::Done { .. } | BenchEvent::Failed { .. } | BenchEvent::Stopped { .. }) { *end.lock().unwrap() = Some(e); }
    });
    SKIP_QUIET_GATE.with(|c| c.set(false));
    assert_eq!(*seen.lock().unwrap(), vec![(0, "first".to_string()), (1, "second".to_string())], "{:?}", last.lock().unwrap());
    let closing = last.lock().unwrap().take();
    let Some(BenchEvent::Done { run }) = closing else { panic!("expected Done, got {closing:?}") };
    assert!(matches!(&run.manifest.as_ref().unwrap().seed, crate::manifest::Field::Unknown(_)), "no seed is claimed for offsets MapIO did not pick");
    assert!(run.not_applied.iter().any(|n| n.starts_with("the completion loop is not applied")), "{:?}", run.not_applied);
    for r in &run.results {
        assert_eq!(r.headline_policy, HeadlinePolicy::Median);
        assert!(r.thermal_end.is_some() || r.flags.iter().any(|f| f == "throttle_unchecked"), "{}: the row says whether throttling was judged: {:?}", r.name, r.flags);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_raw_disk_run_does_not_claim_mapio_made_a_file() {
    // The runner words the manifest field with this function, whichever target it runs.
    assert!(!writer_check_note(true).contains("made the file"), "a raw disk has no file MapIO made");
    assert!(writer_check_note(true).contains("raw disk"));
    assert!(writer_check_note(false).contains("made the file"));
}

#[test]
fn the_run_comparison_reports_a_different_existing_target_only_when_it_differs() {
    use serde_json::json;
    let run = |hash: &str, size: u64| json!({"manifest": {"target_path_hash": {"value": hash, "reason": null}, "target_size_bytes": {"value": size, "reason": null}, "target_mtime_ms": {"value": 5, "reason": null}}});
    let fields = |a: &serde_json::Value, b: &serde_json::Value| compare_runs(a, b).into_iter().map(|d| d.field).collect::<Vec<_>>();
    let same = fields(&run("aaa", 10), &run("aaa", 10));
    let target = |v: &[String]| v.iter().filter(|f| matches!(f.as_str(), "manifest.target_path_hash" | "manifest.target_size_bytes" | "manifest.target_mtime_ms")).cloned().collect::<Vec<_>>();
    assert!(target(&same).is_empty(), "{same:?}");
    let other = fields(&run("aaa", 10), &run("bbb", 12));
    assert!(other.contains(&"manifest.target_path_hash".to_string()) && other.contains(&"manifest.target_size_bytes".to_string()), "{other:?}");
    assert!(!other.contains(&"manifest.target_mtime_ms".to_string()), "equal mtimes are not a difference");
    // Created-file runs leave all three unknown on both sides: that is not a difference.
    let none = json!({"manifest": {"target_path_hash": {"value": null, "reason": "x"}}});
    assert!(target(&fields(&none, &none)).is_empty());
}

fn knob_opts(tuning: Tuning) -> Opts {
    Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, unbuffered: false, write_through: false, pattern: "random".into(), ident: None, physical: None, raw_edge: 0, volumes_checked: false, error_log: None, existing: false, affinity: Affinity::None, affinity_start: 0, affinity_list: vec![], topology: None, per_entry_stamp: false, sync_q1: true, tuning, buffers: BufPlan::default() }
}

#[test]
fn dist_is_refused_on_sequential_rows_with_no_repeat_and_on_an_unknown_kind() {
    let o = knob_opts(Tuning::default());
    let e = validate_controls(&TestSpec { dist: Some("zipf:1.2".into()), ..read_test("sd", 4096, 1, true, 0) }, &o).unwrap_err();
    assert!(e.contains("sequential"), "{e}");
    let e = validate_controls(&TestSpec { dist: Some("zipf:1.2".into()), no_repeat: true, ..read_test("nr", 4096, 1, false, 0) }, &o).unwrap_err();
    assert!(e.contains("no_repeat"), "{e}");
    let legacy: TestSpec = serde_json::from_str(r#"{"name":"old","bs":4096,"qd":1,"threads":1,"seq":false,"read_pct":100,"norandommap":true}"#).unwrap();
    assert!(legacy.no_repeat, "legacy norandommap JSON must deserialize into no_repeat");
    let e = validate_controls(&TestSpec { dist: Some("gauss:1".into()), ..read_test("bk", 4096, 1, false, 0) }, &o).unwrap_err();
    assert!(e.contains("gauss"), "{e}");
    assert!(validate_controls(&TestSpec { dist: Some("zipf:1.2".into()), ..read_test("ok", 4096, 1, false, 0) }, &o).is_ok());
    assert!(validate_controls(&TestSpec { dist: Some("uniform".into()), ..read_test("u", 4096, 1, true, 0) }, &o).is_ok(), "uniform does nothing, so it is not a refusal");
}

#[test]
fn a_dist_parameter_that_is_not_a_number_or_is_out_of_range_is_refused_not_replaced() {
    // The parameter used to be replaced by a default (1.1) or clamped into range without a word; now the run says what it accepts.
    let o = knob_opts(Tuning::default());
    let row = |d: &str| TestSpec { dist: Some(d.into()), ..read_test("d", 4096, 1, false, 0) };
    for bad in ["zipf:abc", "zipf:", "zipf", "zipf:50", "zipf:0", "pareto:0.05", "pareto:11", "normal:5", "normal:0", "normal:x", "zipf:1e0", "zipf:+1", "zipf:1.2.3", "zipf:inf", "normal:NaN"] {
        let e = validate_controls(&row(bad), &o).unwrap_err();
        assert!(e.starts_with("Refused") && e.contains(bad), "{bad}: {e}");
    }
    // Plain decimal only (digits with at most one point), the same syntax the profile export writes.
    for ok in ["zipf:1.", "zipf:.5", "zipf:1.2"] {
        assert!(validate_controls(&row(ok), &o).is_ok(), "{ok} is plain decimal and in range");
    }
    let e = validate_controls(&row("zipf:50"), &o).unwrap_err();
    assert!(e.contains("0.01") && e.contains("10"), "the refusal names the allowed range: {e}");
    for ok in ["zipf:0.01", "zipf:1.2", "zipf:10", "pareto:0.1", "pareto:10", "normal:0.01", "normal:1", " zipf:1.2 "] {
        assert!(validate_controls(&row(ok), &o).is_ok(), "{ok} is in range");
    }
}

#[test]
fn dedupe_and_compress_are_refused_on_an_all_read_row_with_a_reason() {
    let o = knob_opts(Tuning::default());
    let e = validate_controls(&TestSpec { dedupe_pct: Some(50), ..read_test("rd", 4096, 1, false, 100) }, &o).unwrap_err();
    assert!(e.contains("dedupe") && e.contains("read"), "{e}");
    let e = validate_controls(&TestSpec { compress_pct: Some(60), ..read_test("rc", 4096, 1, false, 100) }, &o).unwrap_err();
    assert!(e.contains("compress") && e.contains("read"), "{e}");
    assert!(validate_controls(&TestSpec { dedupe_pct: Some(50), ..read_test("mx", 4096, 1, false, 50) }, &o).is_ok(), "a mixed row writes, so dedupe applies");
    assert!(validate_controls(&TestSpec { compress_pct: Some(60), ..read_test("wc", 4096, 1, false, 0) }, &o).is_ok());
    assert!(validate_controls(&TestSpec { dedupe_pct: Some(0), compress_pct: Some(0), ..read_test("z", 4096, 1, false, 100) }, &o).is_ok(), "zero does nothing and is not a refusal");
}

#[test]
fn a_latency_target_is_refused_with_a_reason_and_never_only_flagged() {
    let o = knob_opts(Tuning::default());
    let e = validate_controls(&TestSpec { latency_target_us: Some(500), ..read_test("lt", 4096, 1, false, 100) }, &o).unwrap_err();
    assert!(e.contains("latency target") && e.contains("lt") && e.contains("knobs (⚙, Clear)"), "{e}");
    assert!(validate_controls(&TestSpec { latency_target_us: None, ..read_test("lt", 4096, 1, false, 100) }, &o).is_ok());
    assert!(validate_controls(&TestSpec { latency_target_us: Some(500), ..read_test("lm", 4096, 1, false, 50) }, &o).is_err(), "a mixed row is refused too");
}

#[test]
fn a_refused_knob_on_the_last_row_stops_the_run_before_any_earlier_row_does_io() {
    // The refusal is found before the first row, not when that row is reached: rows 1 and 2 read the file otherwise.
    with_master(|dir, file| {
        let before = fingerprint(file);
        let tests = || vec![
            read_test("first", 4096, 1, false, 100),
            read_test("second", 4096, 1, true, 100),
            TestSpec { dedupe_pct: Some(50), ..read_test("last", 4096, 1, false, 100) },
        ];
        // Past the quiet gate (a busy machine must not decide this test): the refusal is the only thing under test.
        let BenchEvent::Failed { error, run } = run_past_quiet_gate(|| existing_cfg(file, tests(), false)) else {
            panic!("expected a refusal");
        };
        assert!(error.contains("last") && error.contains("dedupe"), "{error}");
        assert!(run.results.is_empty() && run.total_bytes_r == 0, "no row ran: {} results, {} bytes read", run.results.len(), run.total_bytes_r);
        assert_eq!(fingerprint(file), before);
        let _ = dir;
    });
}

#[cfg(not(windows))]
#[test]
fn diskspd_open_mode_is_refused_on_linux_with_its_reason() {
    let o = knob_opts(Tuning { open: OpenMode::Diskspd, ..Tuning::default() });
    let e = validate_controls(&read_test("w", 4096, 1, false, 0), &o).unwrap_err();
    assert!(e.contains("DiskSpd") && e.contains("Linux"), "{e}");
    assert!(validate_controls(&read_test("w", 4096, 1, false, 0), &knob_opts(Tuning::default())).is_ok(), "the MapIO open mode still runs");
}

#[test]
fn a_qd_sweep_runs_each_step_as_a_validated_row_with_its_record() {
    // Item 10 end to end on the file engine: a list sweep over queue depth, read-only on the existing fixture file.
    with_master(|_dir, file| {
        let mut cfg = existing_cfg(file, vec![read_test("RND 4K read", 4096, 1, false, 100)], false);
        cfg.sweep = Some(SweepPlan::List { axis: SweepAxis::Qd, values: vec![1, 2] });
        let c2 = cfg.clone();
        let ev = run_past_quiet_gate(move || c2.clone());
        let BenchEvent::Done { run } = ev else { panic!("expected Done, got {ev:?}") };
        assert_eq!(run.results.len(), 2, "one row per step");
        assert_eq!(run.results.iter().map(|r| r.qd).collect::<Vec<u32>>(), vec![1, 2]);
        for (k, r) in run.results.iter().enumerate() {
            let rec = r.sweep.as_ref().expect("every sweep row carries its record");
            assert_eq!(rec.axis, "qd");
            assert_eq!(rec.index, k + 1);
            assert_eq!(rec.value, [1u64, 2][k]);
            assert_eq!(rec.id, run.results[0].sweep.as_ref().unwrap().id, "one id per sweep");
        }
        assert!(run.results[1].sweep.as_ref().unwrap().outcome.as_deref().unwrap().starts_with("completed 2 rows"));
    });
}

#[test]
fn a_sweep_refuses_a_bad_axis_value_or_an_extra_row_before_any_io() {
    with_master(|_dir, file| {
        let mut cfg = existing_cfg(file, vec![read_test("RND 4K read", 4096, 1, false, 100)], false);
        // Threads have no upper limit now, so 300 is not refused (and is not run here); a zero thread count is invalid input.
        cfg.sweep = Some(SweepPlan::List { axis: SweepAxis::Threads, values: vec![1, 0] });
        assert!(refused_with(cfg.clone()).contains("thread count 0"));
        cfg.sweep = Some(SweepPlan::List { axis: SweepAxis::Qd, values: vec![1] });
        cfg.tests.push(read_test("second", 4096, 1, false, 100));
        assert!(refused_with(cfg.clone()).contains("exactly one test row"));
        cfg.tests.truncate(1);
        cfg.tests[0].latency_target_us = Some(100);
        assert!(refused_with(cfg).contains("latency search"));
    });
}

// ---- Checks: failures that are not request errors stay fatal under an error budget ----

/// One write pass on a scratch file this test owns (never the fixture): MapIO's own file is prepared with the same
/// `prepare` the run uses, then the pass runs with its identity. `sync_q1` selects the blocking path.
fn scratch_file_run(tests: Vec<TestSpec>, sync_q1: bool) -> Result<TestResult, String> {
    let _g = serial();
    let spec = tests.into_iter().next().expect("one row");
    // A folder of this test's own; `prepare` creates the scratch file in it (MapIO's file, never the fixture).
    let dir = crate::bench::test_root().join(format!("mapio-ex-{}-{}", spec.name.replace(' ', "-"), std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("scratch.bin");
    let mut o = Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, unbuffered: false, write_through: false, pattern: "random".into(), ident: None, physical: None, raw_edge: 0, volumes_checked: false, error_log: None, existing: false, affinity: Affinity::None, affinity_start: 0, affinity_list: vec![], topology: None, per_entry_stamp: false, sync_q1, tuning: Tuning::default(), buffers: BufPlan::default() };
    let stop = Arc::new(AtomicBool::new(false));
    let traffic = Arc::new(std::sync::Mutex::new(Traffic::default()));
    let result = super::worker::prepare(&file, 8 * MIB, &o, 7, &stop, &traffic, &|_| {}).and_then(|id| {
        o.ident = Some(id);
        run_test(&file, 8 * MIB, 1, &spec, &o, 7, &stop, &traffic, None, |_, _, _| {})
    });
    let _ = std::fs::remove_dir_all(&dir);
    result
}

#[test]
fn a_flush_error_stays_fatal_under_an_error_budget_on_the_queued_path() {
    let spec = TestSpec { name: "flush qd4".into(), bs: 4096, qd: 4, threads: 1, read_pct: 0, flush: true, secs: Some(1), error_budget: Some(1_000_000), ..Default::default() };
    super::worker::FLUSH_FAULT_PLAN.with(|c| c.set(3));
    let r = scratch_file_run(vec![spec], false);
    super::worker::FLUSH_FAULT_PLAN.with(|c| c.set(0));
    let error = r.expect_err("a flush error is not a request error: the budget must not tolerate it");
    assert!(error.contains("Flushing the file failed"), "{error}");
    assert!(!error.contains("budget"), "{error}");
}

#[test]
fn a_flush_error_stays_fatal_under_an_error_budget_on_the_blocking_path() {
    let spec = TestSpec { name: "fsync qd1".into(), bs: 4096, qd: 1, threads: 1, read_pct: 0, fsync_every: Some(2), secs: Some(1), error_budget: Some(1_000_000), ..Default::default() };
    super::worker::FLUSH_FAULT_PLAN.with(|c| c.set(2));
    let r = scratch_file_run(vec![spec], true);
    super::worker::FLUSH_FAULT_PLAN.with(|c| c.set(0));
    let error = r.expect_err("a blocking fsync error is not a request error: the budget must not tolerate it");
    assert!(error.contains("Flushing the file failed"), "{error}");
}

#[test]
fn a_worker_crash_stays_fatal_under_an_error_budget() {
    let spec = TestSpec { name: "crash qd4".into(), bs: 4096, qd: 4, threads: 1, read_pct: 100, secs: Some(1), error_budget: Some(1_000_000), ..Default::default() };
    super::worker::PANIC_PLAN.with(|c| c.set(20));
    let r = scratch_file_run(vec![spec], false);
    super::worker::PANIC_PLAN.with(|c| c.set(0));
    let error = r.expect_err("a crashed worker cannot prove its requests done: the budget must not tolerate it");
    assert!(error.contains("crashed"), "{error}");
}

// ---- Checks: a sweep checks every row its plan can reach before the first row runs ----

/// The sweep's pre-run refusal for one base row and plan, with no I/O (the check the run makes before its first row).
fn planned_refusal(base: TestSpec, plan: SweepPlan, sync_q1: bool) -> Option<String> {
    let cfg = BenchConfig { tests: vec![base], sync_q1, ..Default::default() };
    super::runner::sweep_plan_refusal(&cfg, &plan, 64 * MIB, false)
}

#[test]
fn a_sweep_refuses_a_fsync_row_whose_later_step_needs_the_qd1_path_before_any_row() {
    // Fsync every 10 writes is only valid on the blocking QD1 path: the qd=1 step is fine, the qd=2 and qd=4 steps are not.
    let base = TestSpec { fsync_every: Some(10), ..read_test("RND 4K write", 4096, 1, false, 0) };
    let e = planned_refusal(base.clone(), SweepPlan::List { axis: SweepAxis::Qd, values: vec![1] }, true);
    assert!(e.is_none(), "the qd=1 plan alone is valid: {e:?}");
    let e = planned_refusal(base, SweepPlan::List { axis: SweepAxis::Qd, values: vec![1, 2, 4] }, true).expect("refused before any row");
    assert!(e.contains("QD1"), "{e}");
}

#[test]
fn a_sweep_refuses_a_later_block_step_past_the_file_before_any_row_and_has_no_buffer_cap() {
    // A later step is checked before the first row, against the 64 MiB test file: 128 MiB is larger than the file (a real
    // limit). The buffers have no cap: 64 MiB blocks at queue depth 64 (4 GiB) are accepted.
    let base = read_test("RND 4M read", 4 * MIB, 64, false, 100);
    let plan = SweepPlan::List { axis: SweepAxis::BlockSize, values: vec![4 * MIB, 128 * MIB] };
    let e = planned_refusal(base.clone(), plan, false).expect("refused before any row");
    assert!(e.contains("larger than"), "{e}");
    let plan = SweepPlan::List { axis: SweepAxis::BlockSize, values: vec![4 * MIB, 64 * MIB] };
    assert!(planned_refusal(base, plan, false).is_none(), "no 2 GiB buffer cap: 64 MiB x Q64 is planned");
}

#[test]
fn a_sweep_refuses_a_search_whose_depths_break_a_rule_before_any_row() {
    // The search reaches queue depths above 1, where a fsync-every row is refused; the depth-1 probe alone would pass.
    let base = TestSpec { fsync_every: Some(4), ..read_test("RND 4K write", 4096, 1, false, 0) };
    let plan = SweepPlan::LatencySearch { target_us: 500.0, percentile: 99.0, max_qd: 16 };
    let e = planned_refusal(base, plan, true).expect("refused before any row");
    assert!(e.contains("QD1"), "{e}");
}

#[test]
fn a_raw_target_waits_at_its_start_gate_before_it_holds_the_disk() {
    // A run waiting for its outside start must hold nothing: a raw target's volume locks, Linux exclusive open and
    // offline step come after the gate; a file target waits after its preparation, which it must finish first.
    assert!(super::runner::gate_precedes_hold(true), "a raw target waits before the disk is locked or taken offline");
    assert!(!super::runner::gate_precedes_hold(false), "a file target waits after its preparation");
}

/// Runs one row on the fixture with every `period`-th completed request failing (test fault switch). The switch is
/// reset before the run returns, so no other test sees it.
fn run_with_injected_faults(cfg: BenchConfig, period: u64) -> BenchEvent {
    run_with_injected_faults_logged(cfg, period).0
}

/// `run_with_injected_faults`, with the run's error log in a folder of this test's own: returns the event and every
/// line of the log file the run names (none when it names none). The folder is removed before it returns.
fn run_with_injected_faults_logged(mut cfg: BenchConfig, period: u64) -> (BenchEvent, Vec<serde_json::Value>) {
    let dir = crate::bench::test_root().join(format!("mapio-errlog-run-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    cfg.error_log_dir = Some(dir.clone());
    // The plan lives on this thread only: `run` copies it into the pass's own state, so no other test sees it.
    super::worker::FAULT_PLAN.with(|c| c.set(period));
    let ev = run_past_quiet_gate(move || cfg.clone());
    super::worker::FAULT_PLAN.with(|c| c.set(0));
    let run = match &ev {
        BenchEvent::Done { run } | BenchEvent::Failed { run, .. } | BenchEvent::Stopped { run } => Some(run),
        _ => None,
    };
    let files: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    let lines = match run.and_then(|r| r.error_log.as_ref()) {
        Some(log) => {
            assert_eq!(files, vec![log.file.clone()], "the run's one log file, named in the run");
            std::fs::read_to_string(dir.join(&log.file)).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
        }
        None => {
            assert!(files.is_empty(), "a run that names no log made none: {files:?}");
            Vec::new()
        }
    };
    let _ = std::fs::remove_dir_all(&dir);
    (ev, lines)
}

#[test]
fn an_error_budget_logs_every_failure_to_the_run_error_log_and_keeps_a_bounded_window() {
    // Every other request fails for a whole second: thousands of failures, far past the 64 the log once kept. Every one is
    // a line in the run's error log file; the row keeps the exact count and only the newest RECENT_WINDOW in memory.
    with_master(|_dir, file| {
        let row = TestSpec { error_budget: Some(1_000_000), ..read_test("budget many", 4096, 4, false, 100) };
        let (ev, lines) = run_with_injected_faults_logged(existing_cfg(file, vec![row], false), 2);
        let BenchEvent::Done { run } = ev else { panic!("tolerated failures must not fail the run: {ev:?}") };
        let r = &run.results[0];
        assert!(r.errors_tolerated > 4 * RECENT_WINDOW as u64, "the fake run fails far more requests than the window: {}", r.errors_tolerated);
        let log = run.error_log.as_ref().expect("the run names its error log");
        assert_eq!(log.records, r.errors_tolerated, "one record per failure");
        assert!(log.write_error.is_none());
        assert_eq!(lines.len() as u64, r.errors_tolerated, "every failure is in the file, none dropped");
        assert!(lines.iter().all(|l| l["row"] == "budget many" && l["op"] == "read" && l["os_error"].as_str().is_some_and(|e| e.contains("injected"))));
        assert_eq!(r.error_log_file.as_deref(), Some(log.file.as_str()), "the row names the log too");
        assert_eq!(r.failed_requests.len(), RECENT_WINDOW, "memory keeps only the window");
        let tail: Vec<u64> = lines[lines.len() - RECENT_WINDOW..].iter().map(|l| l["offset"].as_u64().unwrap()).collect();
        assert_eq!(r.failed_requests.iter().map(|f| f.offset).collect::<Vec<_>>(), tail, "the window is the newest failures");
    });
}

#[test]
fn an_error_budget_tolerates_failures_on_the_queued_path_and_flags_the_row() {
    with_master(|_dir, file| {
        let row = TestSpec { error_budget: Some(1_000_000), ..read_test("budget qd4", 4096, 4, false, 100) };
        let ev = run_with_injected_faults(existing_cfg(file, vec![row], false), 50);
        let BenchEvent::Done { run } = ev else { panic!("a tolerated failure must not fail the run: {ev:?}") };
        let r = &run.results[0];
        assert!(r.errors_tolerated > 0, "the injected failures are counted");
        assert!(r.flags.iter().any(|f| f == "errors_tolerated"), "{:?}", r.flags);
        assert_eq!(r.error_budget, Some(1_000_000));
        assert!(!r.failed_requests.is_empty() && r.failed_requests.len() <= RECENT_WINDOW);
        assert!(r.failed_requests.iter().all(|f| f.op == "read" && f.os_error.contains("injected")));
        assert!(r.failed_requests.iter().all(|f| f.offset % 4096 == 0), "each failure keeps its request offset");
    });
}

#[test]
fn an_error_budget_tolerates_failures_on_the_blocking_path() {
    with_master(|_dir, file| {
        let row = TestSpec { error_budget: Some(1_000_000), ..read_test("budget sync", 4096, 1, false, 100) };
        let mut cfg = existing_cfg(file, vec![row], false);
        cfg.tuning = Tuning::default();
        cfg.sync_q1 = true;
        let ev = run_with_injected_faults(cfg, 40);
        let BenchEvent::Done { run } = ev else { panic!("expected Done, got {ev:?}") };
        assert!(run.results[0].errors_tolerated > 0);
        assert!(run.results[0].flags.iter().any(|f| f == "errors_tolerated"));
    });
}

#[test]
fn an_error_budget_stops_the_run_when_its_count_is_passed() {
    with_master(|_dir, file| {
        let row = TestSpec { error_budget: Some(2), ..read_test("budget small", 4096, 4, false, 100) };
        let (ev, lines) = run_with_injected_faults_logged(existing_cfg(file, vec![row], false), 30);
        let BenchEvent::Failed { error, run } = ev else { panic!("past the budget the run fails: {ev:?}") };
        assert!(error.contains("error budget 2 exceeded"), "{error}");
        // A failed run has no row to carry its failures: the run itself names the log, which holds every one of them,
        // the one that broke the budget included.
        let log = run.error_log.as_ref().expect("the failed run names its error log");
        assert!(lines.len() >= 3, "the two tolerated failures and the one past the budget: {}", lines.len());
        assert_eq!(log.records, lines.len() as u64);
    });
}

#[test]
fn without_a_budget_the_first_failed_request_still_fails_the_run() {
    with_master(|_dir, file| {
        let row = read_test("plain qd4", 4096, 4, false, 100);
        let (ev, lines) = run_with_injected_faults_logged(existing_cfg(file, vec![row], false), 30);
        let BenchEvent::Failed { error, run } = ev else { panic!("expected Failed, got {ev:?}") };
        assert!(error.contains("failed") && !error.contains("budget"), "{error}");
        assert!(!lines.is_empty(), "the failure that ended the run is in its error log");
        assert_eq!(run.error_log.map(|l| l.records), Some(lines.len() as u64));
    });
}

#[test]
fn an_error_budget_is_refused_on_a_raw_device_and_has_no_ceiling() {
    let cfg = BenchConfig { error_log_dir: Some(crate::bench::test_root()), ..Default::default() };
    let t = TestSpec { error_budget: Some(3), ..read_test("raw", 4096, 1, false, 100) };
    assert!(row_refusal(&t, &cfg, true).unwrap().contains("raw device"));
    assert!(row_refusal(&t, &cfg, false).is_none());
    let big = TestSpec { error_budget: Some(u64::MAX), ..read_test("big", 4096, 1, false, 100) };
    assert!(row_refusal(&big, &cfg, false).is_none(), "logging is never capped: any budget runs, every failure goes to the log file");
}

#[test]
fn an_error_budget_is_refused_when_the_host_gave_no_error_log_folder() {
    // Tolerated failures are only written to the run's error log file, never capped in memory: with nowhere to write
    // them the row is refused before it runs.
    let t = TestSpec { error_budget: Some(3), ..read_test("no log", 4096, 1, false, 100) };
    let e = row_refusal(&t, &BenchConfig::default(), false).expect("refused without a log folder");
    assert!(e.contains("error log"), "{e}");
    let plain = read_test("no budget", 4096, 1, false, 100);
    assert!(row_refusal(&plain, &BenchConfig::default(), false).is_none(), "a row without a budget needs no folder");
}

/// A start-control name and folder for one gate test (Linux: a private folder under the test root).
fn gate_control(tag: &str) -> control::StartControl {
    let name = format!("{tag}{}", std::process::id());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let dir = crate::bench::test_root().join(format!("mapio-gate-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        control::StartControl { wait_limit_s: None, name, dir: Some(dir.to_string_lossy().into_owned()) }
    }
    #[cfg(windows)]
    {
        control::StartControl { wait_limit_s: None, name, dir: None }
    }
}

#[test]
fn a_run_past_its_start_wait_limit_fails_without_starting_and_says_so() {
    with_master(|_dir, file| {
        let ctl = control::StartControl { wait_limit_s: Some(1), ..gate_control("glimit") };
        let mut cfg = existing_cfg(file, vec![read_test("gated", 4096, 1, false, 100)], false);
        cfg.start_control = Some(ctl.clone());
        // Leave room for parallel test scheduling and cleanup; if the limit is broken, the stop still bounds this test.
        let sender = ctl.clone();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(20));
            let _ = control::fire(&sender, control::Signal::Stop);
        });
        SKIP_QUIET_GATE.with(|c| c.set(true));
        let ev = run_to_end(cfg, Arc::new(AtomicBool::new(false)), || {});
        SKIP_QUIET_GATE.with(|c| c.set(false));
        t.join().unwrap();
        let BenchEvent::Failed { run, error } = ev else { panic!("a run past its wait limit fails: {ev:?}") };
        assert!(error.contains("no start signal within 1 s"), "{error}");
        assert!(run.results.is_empty(), "no row ran");
        let m = run.manifest.as_ref().expect("the run record carries its manifest");
        let (_, control_row) = m.rows().into_iter().find(|(k, _)| *k == "start_control").unwrap();
        assert!(control_row.contains("waits up to 1 s"), "{control_row}");
    });
}

#[test]
fn a_start_wait_limit_of_zero_is_refused_before_any_io() {
    with_master(|_dir, file| {
        let ctl = control::StartControl { wait_limit_s: Some(0), ..gate_control("gzero") };
        let mut cfg = existing_cfg(file, vec![read_test("gated", 4096, 1, false, 100)], false);
        cfg.start_control = Some(ctl.clone());
        // Never hangs the suite: if the limit were not refused, this stop ends the wait (and the assertion fails).
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(5));
            let _ = control::fire(&ctl, control::Signal::Stop);
        });
        let e = refused_with(cfg);
        t.join().unwrap();
        assert!(e.contains("wait limit"), "{e}");
    });
}

#[test]
fn a_run_waiting_at_its_start_gate_stops_when_its_stop_signal_is_sent() {
    with_master(|_dir, file| {
        let ctl = gate_control("gstop");
        let mut cfg = existing_cfg(file, vec![read_test("gated", 4096, 1, false, 100)], false);
        cfg.start_control = Some(ctl.clone());
        // The sender keeps sending until the run has ended: a stop that lands before the gate is armed is discarded by
        // design, and run setup (the probe snapshot, the BitLocker read) can take longer than any fixed delay.
        let done = Arc::new(AtomicBool::new(false));
        let (sender, d2) = (ctl.clone(), done.clone());
        let t = std::thread::spawn(move || {
            while !d2.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(100));
                let _ = control::fire(&sender, control::Signal::Stop);
            }
        });
        SKIP_QUIET_GATE.with(|c| c.set(true));
        let ev = run_to_end(cfg, Arc::new(AtomicBool::new(false)), || {});
        SKIP_QUIET_GATE.with(|c| c.set(false));
        done.store(true, Ordering::Relaxed);
        t.join().unwrap();
        let BenchEvent::Stopped { run } = ev else { panic!("a stop while waiting ends the run: {ev:?}") };
        assert!(run.results.is_empty(), "no row ran before the start");
    });
}

#[test]
fn a_run_starts_when_its_start_signal_arrives_and_records_how_it_was_started() {
    with_master(|_dir, file| {
        let ctl = gate_control("gstart");
        let mut cfg = existing_cfg(file, vec![read_test("gated", 4096, 1, false, 100)], false);
        cfg.start_control = Some(ctl.clone());
        // The sender keeps sending until the run has ended, so a start that lands before the gate is armed (discarded by
        // design) cannot leave the test waiting: a later one opens the gate.
        let done = Arc::new(AtomicBool::new(false));
        let (sender, d2) = (ctl.clone(), done.clone());
        let t = std::thread::spawn(move || {
            while !d2.load(Ordering::Relaxed) {
                let _ = control::fire(&sender, control::Signal::Start);
                std::thread::sleep(Duration::from_millis(100));
            }
        });
        SKIP_QUIET_GATE.with(|c| c.set(true));
        let ev = run_to_end(cfg, Arc::new(AtomicBool::new(false)), || {});
        SKIP_QUIET_GATE.with(|c| c.set(false));
        done.store(true, Ordering::Relaxed);
        t.join().unwrap();
        let BenchEvent::Done { run } = ev else { panic!("expected Done after the start signal, got {ev:?}") };
        assert_eq!(run.results.len(), 1);
        let m = run.manifest.as_ref().expect("the run record carries its manifest");
        let (_, control_row) = m.rows().into_iter().find(|(k, _)| *k == "start_control").unwrap();
        assert!(control_row.contains(&ctl.name), "{control_row}");
        let (_, who) = m.rows().into_iter().find(|(k, _)| *k == "started_by").unwrap();
        assert!(!who.starts_with("null"), "the user is recorded: {who}");
    });
}

// ---- drive telemetry through a real run (fake log source, no drive is read) ----

/// Answers log 02h with the E18 fixture page; nothing else (00h and C0h refused, as the E18 refuses 00h).
struct FixtureDrive;
impl super::telemetry::LogSource for FixtureDrive {
    fn log(&self, lid: u8, _len: usize) -> Result<Vec<u8>, String> {
        if lid != super::telemetry::LID_HEALTH {
            return Err("Incorrect function.".into());
        }
        let hex = include_str!("../../tests/fixtures/telemetry/log02_e18.hex").trim();
        Ok((0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect())
    }
}

#[test]
fn a_run_with_drive_telemetry_saves_the_rows_series_and_names_its_file() {
    with_master(|_dir, file| {
        let tel = crate::bench::test_root().join(format!("mapio-tel-run-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tel);
        super::telemetry::TEST_SAME_VOLUME.with(|c| c.set(Some(false)));
        super::telemetry::TEST_SOURCE.with(|f| *f.borrow_mut() = Some(Box::new(|| Box::new(FixtureDrive) as Box<dyn super::telemetry::LogSource>)));
        let ev = run_past_quiet_gate(|| {
            let mut c = existing_cfg(file, vec![read_test("RND 4K Q1 read", 4096, 1, false, 100)], false);
            c.drive_telemetry = true;
            c.telemetry_dir = Some(tel.clone());
            c
        });
        super::telemetry::TEST_SOURCE.with(|f| *f.borrow_mut() = None);
        super::telemetry::TEST_SAME_VOLUME.with(|c| c.set(None));
        let BenchEvent::Done { run } = ev else { panic!("expected Done, got {ev:?}") };
        assert!(run.drive_telemetry);
        let t = run.results[0].telemetry.as_ref().expect("the row carries its telemetry");
        assert_eq!(t.status, "sampled");
        assert!(t.ocp.starts_with("unreadable: 00h: Incorrect function."), "{}", t.ocp);
        assert!(t.samples >= 2, "a one-second row and the final sample: {}", t.samples);
        let f = t.file.clone().expect("a series file");
        assert_eq!(run.telemetry_files, vec![f.clone()]);
        let text = std::fs::read_to_string(tel.join(&f)).unwrap();
        assert_eq!(text.lines().count() as u64, t.samples, "every sample is in the file");
        let _ = std::fs::remove_dir_all(&tel);
    });
}

#[test]
fn qd1_probe_and_zoned_80_20_run_on_an_existing_file() {
    with_master(|_dir, file| {
        let ev = run_past_quiet_gate(|| {
            let mut row = read_test("RND 4K Q4 zoned + probe", 4096, 4, false, 100);
            row.dist = Some("zoned:80/20".into());
            row.qd1_probe = true;
            existing_cfg(file, vec![row], false)
        });
        let BenchEvent::Done { run } = ev else { panic!("expected Done, got {ev:?}") };
        let probe = run.results[0].qd1_probe.as_ref().expect("qd1_probe stats must be recorded");
        assert!(probe.ops > 0, "probe should complete at least one QD1 read");
        assert!(probe.p99_us >= probe.p50_us && probe.max_us >= probe.p99_us);
    });
}

#[test]
fn independent_mixed_streams_report_separate_stats_and_high_qd_timing_holds() {
    let Some(dir) = crate::bench::scratch_dir("streams-5e") else { return };
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let drive = if cfg!(windows) {
        let ch = dir.to_string_lossy().chars().next().unwrap_or('R');
        format!("{ch}:")
    } else {
        dir.to_string_lossy().into_owned()
    };
    let ev = run_past_quiet_gate(|| {
        let mut row = read_test("Mixed streams 4K read + 64K write", 65536, 16, false, 50);
        row.streams = Some(vec![
            super::spec::StreamSpec { name: "reader".into(), bs: 4096, qd: 4, threads: 1, seq: false, read_pct: 100, rate_mbps: None },
            super::spec::StreamSpec { name: "writer".into(), bs: 65536, qd: 16, threads: 1, seq: true, read_pct: 0, rate_mbps: None },
        ]);
        BenchConfig {
            drive: drive.clone(),
            size_mb: 64,
            secs: 1,
            tests: vec![row],
            label: "streams".into(),
            repeat: 1,
            unbuffered: false,
            pattern: "random".into(),
            ..Default::default()
        }
    });
    let _ = std::fs::remove_dir_all(&dir);
    let BenchEvent::Done { run } = ev else { panic!("expected Done, got {ev:?}") };
    let res = &run.results[0];
    let streams = res.stream_results.as_ref().expect("stream_results present");
    assert_eq!(streams.len(), 2);
    assert_eq!(streams[0].name, "reader");
    assert!(streams[0].ops_r > 0 && streams[0].ops_w == 0, "reader stream should only read");
    assert!(streams[0].lat.is_some(), "reader stream keeps its own latency tail");
    assert_eq!(streams[1].name, "writer");
    assert!(streams[1].ops_w > 0 && streams[1].ops_r == 0, "writer stream should only write");
    assert!(streams[1].lat.is_some(), "writer stream keeps its own latency tail");
    // R3-5: high-QD combined achieved OIO stays bounded by total requested OIO (4 + 16 = 20).
    assert!(res.qd_device.unwrap_or(0.0) <= 20.05, "achieved OIO {:?} exceeded requested 20", res.qd_device);
}

#[test]
fn track_b_5f_5g_and_512_contracts_and_gates_hold() {
    // 5f: trim_space_pct / trim_io_pct fallbacks and trim_makes_contents_unknown
    let split_trim = TestSpec { trim_space_pct: Some(25), trim_io_pct: Some(10), ..read_test("trim-split", 4096, 1, false, 0) };
    assert_eq!(split_trim.effective_trim_space_pct(), Some(25));
    assert_eq!(split_trim.effective_trim_io_pct(), Some(10));
    assert!(trim_makes_contents_unknown(std::slice::from_ref(&split_trim)));
    let cfg = BenchConfig { size_mb: 64, ..Default::default() };
    // No duration ceiling on trim_and_settle_s: an hour-plus settle is accepted.
    assert!(row_refusal(&TestSpec { trim_and_settle_s: Some(3601), ..split_trim }, &cfg, true).is_none_or(|m| !m.contains("trim_and_settle_s")), "an hour-plus settle is not refused for its length");

    // 5g (5.11): blocks have no size ceiling (512 MiB is accepted in a 1 GiB file); fsync_at_close/mmap_read/file_count gates
    assert!(check_block_size("big", 128 << 20, 256 << 20).is_ok());
    assert!(check_block_size("big-512", 512 << 20, 1024 << 20).is_ok(), "no 256 MiB block limit");
    assert!(check_block_size("too-big", 2 << 20, 1 << 20).is_err(), "a block larger than the file is refused");
    assert!(row_refusal(&TestSpec { fsync_at_close: true, ..read_test("ro", 4096, 1, false, 100) }, &cfg, false).is_some_and(|m| m.contains("fsync_at_close")));
    assert!(row_refusal(&TestSpec { mmap_read: true, ..read_test("wr", 4096, 1, false, 0) }, &cfg, false).is_some_and(|m| m.contains("mmap_read")));
    // No file-count ceiling (65 files is accepted on a created file target); zero files is invalid input and is refused.
    assert!(row_refusal(&TestSpec { file_count: Some(65), ..read_test("mf", 4096, 1, false, 100) }, &cfg, false).is_none_or(|m| !m.contains("file_count")), "65 files is not refused");
    assert!(row_refusal(&TestSpec { file_count: Some(0), ..read_test("mf", 4096, 1, false, 100) }, &cfg, false).is_some_and(|m| m.contains("file_count")));

    // 5.12: gpu_direct requires Passthrough engine + raw target + explicit opt-in
    let gd = TestSpec { gpu_direct: true, ..read_test("gd", 4096, 1, false, 100) };
    assert!(super::spec::gpu_direct_refusal(&gd, super::spec::Engine::Native, true, true).is_some_and(|m| m.contains("passthrough")));
    assert!(super::spec::gpu_direct_refusal(&gd, super::spec::Engine::Passthrough, false, true).is_some_and(|m| m.contains("raw NVMe")));
    assert!(super::spec::gpu_direct_refusal(&gd, super::spec::Engine::Passthrough, true, false).is_some_and(|m| m.contains("MAPIO_GPU_DIRECT_ENABLE")));
    assert!(super::spec::gpu_direct_refusal(&gd, super::spec::Engine::Passthrough, true, true).is_none());
}

/// A run whose every row is a multi-file row never touches its own test file, so the file is created without the fill;
/// any row, step or run-wide feature that uses the file keeps the fill.
#[test]
fn the_run_file_is_filled_only_when_a_row_uses_it() {
    let mf = |n: &str| TestSpec { file_count: Some(16), ..read_test(n, 4096, 32, false, 0) };
    let all_multi = BenchConfig { size_mb: 64, tests: vec![mf("w"), mf("r")], ..Default::default() };
    assert!(run_file_unused(&all_multi), "every row has its own files: the run file is not filled");
    let one_single = BenchConfig { tests: vec![mf("w"), read_test("one", 4096, 1, false, 100)], ..all_multi.clone() };
    assert!(!run_file_unused(&one_single), "a row on the run file keeps the fill");
    let count_one = BenchConfig { tests: vec![TestSpec { file_count: Some(1), ..read_test("c1", 4096, 1, false, 100) }], ..all_multi.clone() };
    assert!(!run_file_unused(&count_one), "file_count 1 is the run file");
    assert!(!run_file_unused(&BenchConfig { sprandom: true, ..all_multi.clone() }), "SPRandom preconditions the run file");
    assert!(!run_file_unused(&BenchConfig { verify: super::verify::VerifyMode::WriteThenVerify, ..all_multi.clone() }), "verify works on the run file");
    assert!(!run_file_unused(&BenchConfig { sweep: Some(SweepPlan::List { axis: SweepAxis::Qd, values: vec![1, 2] }), ..all_multi.clone() }), "a sweep keeps the fill");
    assert!(!run_file_unused(&BenchConfig { tests: vec![], ..all_multi }), "no rows: nothing to judge, the fill stays");
}
