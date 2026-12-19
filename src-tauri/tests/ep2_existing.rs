//! Process-level proof of the existing-file target (`mapio-bench --existing-file <path>`), both OSes. The repo's own
//! `mapio-bench` binary reads a file this test made under the test root and must leave it exactly as it was: same bytes,
//! same length, same modified time, and no `mapio-bench-*` folder beside it. Library-level checks are in
//! `bench/leftovers.rs`; this file proves the CLI path.
//!
//! Scratch files live under `MAPIO_TEST_DIR` (Windows: G:, R: or M: only; elsewhere: the folder given, else the system
//! temp folder). No raw device is opened and no drive other than the scratch folder is read. The binary's CPU quiet gate
//! refuses a run while the machine is busy; the test waits and runs again, only for that refusal.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

/// Bigger than the 64 MiB test size (`size_mb` 64), so the file is never too small for the run.
const FILE_LEN: usize = 70 << 20;
const QUIET_WAIT: Duration = Duration::from_secs(15 * 60);

fn test_base() -> PathBuf {
    match std::env::var_os("MAPIO_TEST_DIR").filter(|d| !d.is_empty()) {
        Some(d) => PathBuf::from(d),
        None => std::env::temp_dir(),
    }
}

fn scratch(tag: &str) -> PathBuf {
    let base = test_base();
    if cfg!(windows) {
        let drive = base.to_string_lossy().chars().next().map(|c| c.to_ascii_uppercase());
        assert!(matches!(drive, Some('G' | 'R' | 'M')), "MAPIO_TEST_DIR {} is not on the test drive (G:, R:, M:)", base.display());
    }
    let dir = base.join(format!("ep2-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch folder");
    dir
}

/// The folder MapIO makes run folders in when a run has a drive: the drive root of the test root (`G:\` on Windows,
/// where `test_dir` puts `mapio-bench-<pid>-<ms>` at the root). Elsewhere the test root stands in for the drive root.
fn drive_root() -> PathBuf {
    let base = test_base();
    if cfg!(windows) {
        let letter: String = base.to_string_lossy().chars().take(2).collect();
        PathBuf::from(format!("{letter}\\"))
    } else {
        base
    }
}

fn run_folders(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir).map(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with("mapio-bench-")).collect()).unwrap_or_default()
}

/// The `mapio-bench-*` names in `dir` (a drive root or the scratch folder) before a run.
fn run_folder_set(dir: &Path) -> BTreeSet<String> {
    run_folders(dir).into_iter().collect()
}

/// Run folders a run left behind: a `mapio-bench-*` name in the drive root or in the scratch folder that was not there
/// before the run. Names that were already there (another session's, or an old one) are not counted.
fn new_run_folders(root: &Path, dir: &Path, before: &(BTreeSet<String>, BTreeSet<String>)) -> Vec<String> {
    let at_root = run_folder_set(root).difference(&before.0).map(|n| format!("{}: {n}", root.display())).collect::<Vec<_>>();
    let in_dir = run_folder_set(dir).difference(&before.1).map(|n| format!("{}: {n}", dir.display())).collect::<Vec<_>>();
    at_root.into_iter().chain(in_dir).collect()
}

/// Runs `mapio-bench` with `args`, again after a CPU quiet-gate refusal (only that refusal), up to 15 minutes.
fn run_when_quiet(args: &[String]) -> Output {
    let deadline = Instant::now() + QUIET_WAIT;
    loop {
        let out = Command::new(env!("CARGO_BIN_EXE_mapio-bench")).args(args).stdout(Stdio::piped()).stderr(Stdio::piped()).output().expect("run mapio-bench");
        let err = String::from_utf8_lossy(&out.stderr);
        if out.status.success() || !err.contains("quiet gate") || Instant::now() >= deadline {
            return out;
        }
        std::thread::sleep(Duration::from_secs(10));
    }
}

fn bench_config(label: &str, read_pct: u32) -> serde_json::Value {
    serde_json::json!({
        "size_mb": 64,
        "secs": 2,
        "unbuffered": false,
        "write_through": false,
        "pattern": "zero",
        "label": label,
        "tests": [{
            "name": "SEQ 1M Q1",
            "bs": 1048576,
            "qd": 1,
            "threads": 1,
            "seq": true,
            "read_pct": read_pct,
            "secs": 2
        }]
    })
}

#[test]
fn existing_file_run_reads_the_file_and_leaves_it_untouched() {
    let dir = scratch("existing-cli");
    let root = drive_root();
    let before = (run_folder_set(&root), run_folder_set(&dir));
    let target = dir.join("existing.bin");
    let bytes: Vec<u8> = (0..FILE_LEN).map(|i| (i % 251) as u8).collect();
    std::fs::write(&target, &bytes).unwrap();
    let mtime_before = std::fs::metadata(&target).unwrap().modified().unwrap();

    let cfg_path = dir.join("cfg.json");
    std::fs::write(&cfg_path, bench_config("existing-file-cli-test", 100).to_string()).unwrap();
    let out_path = dir.join("result.json");

    let args = [
        "--config".to_string(),
        cfg_path.to_string_lossy().into_owned(),
        "--existing-file".to_string(),
        target.to_string_lossy().into_owned(),
        "--out".to_string(),
        out_path.to_string_lossy().into_owned(),
    ];
    let output = run_when_quiet(&args);
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.success(), "mapio-bench --existing-file failed: {}\n{stderr}", output.status);

    // The file: same length, same bytes, same modified time. MapIO never writes to an existing file.
    let after = std::fs::metadata(&target).unwrap();
    assert_eq!(after.len(), FILE_LEN as u64, "the file's length changed");
    assert_eq!(after.modified().unwrap(), mtime_before, "the file's modified time changed");
    assert!(std::fs::read(&target).unwrap() == bytes, "the file's bytes changed");

    // No run folder: the existing-file run creates none beside the file, nor at the drive root that a drive-based run
    // would use (the existing-file path has no drive, so no cleanup sweeps that root either).
    let left = new_run_folders(&root, &dir, &before);
    assert!(left.is_empty(), "an existing-file run left a run folder: {left:?}\n{stderr}");

    // The result says it ran against an existing file and completed.
    let json: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&out_path).expect("result file written")).expect("result is JSON");
    assert_eq!(json["status"], "completed", "run status: {}", json["status"]);
    assert!(json.to_string().contains("existing_file"), "the result does not say it was an existing-file run");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn existing_file_run_refuses_a_writing_test_before_touching_the_file() {
    let dir = scratch("existing-refuse");
    let root = drive_root();
    let before = (run_folder_set(&root), run_folder_set(&dir));
    let target = dir.join("existing.bin");
    let bytes: Vec<u8> = (0..FILE_LEN).map(|i| (i % 241) as u8).collect();
    std::fs::write(&target, &bytes).unwrap();

    let cfg_path = dir.join("cfg.json");
    std::fs::write(&cfg_path, bench_config("existing-file-refusal-test", 0).to_string()).unwrap();

    let args = [
        "--config".to_string(),
        cfg_path.to_string_lossy().into_owned(),
        "--existing-file".to_string(),
        target.to_string_lossy().into_owned(),
    ];
    let output = Command::new(env!("CARGO_BIN_EXE_mapio-bench")).args(&args).stdout(Stdio::piped()).stderr(Stdio::piped()).output().expect("run mapio-bench");
    let out = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(!output.status.success(), "a writing test on an existing file must be refused: {out}");
    assert!(out.contains("read-only"), "the refusal should name the read-only rule: {out}");
    assert!(std::fs::read(&target).unwrap() == bytes, "a refused run changed the file");
    let left = new_run_folders(&root, &dir, &before);
    assert!(left.is_empty(), "a refused run left a run folder: {left:?}");

    let _ = std::fs::remove_dir_all(&dir);
}
