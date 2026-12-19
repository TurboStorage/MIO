//! Windows process-level checks for `mapio-bench` (ep2 parity, Windows side). The Linux counterparts live in
//! `phase2_linux.rs`. Everything here runs the repo's own `mapio-bench` binary on a scratch folder under
//! `MAPIO_TEST_DIR` (G:, or a RAM disk R:/M:). No raw device is opened and no drive is queried.
//!
//! The release `mapio-bench` asks for administrator rights in its manifest, so a non-elevated test run needs the debug
//! build of the binary (`cargo test --test ep2_win`, no `--release`). The binary's CPU quiet gate refuses a run while the
//! machine is busy; the test waits and tries again (the gate's own refusal is the only retry reason).

#![cfg(windows)]

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// `MAPIO_TEST_DIR` (required to be on G:, R: or M:), else `G:\mapio-tests`. Panics rather than falling back to a
/// working drive. Each test gets its own sub-folder, because other sessions share the test drive.
fn scratch(tag: &str) -> PathBuf {
    let base = match std::env::var_os("MAPIO_TEST_DIR").filter(|d| !d.is_empty()) {
        Some(d) => PathBuf::from(d),
        None => {
            assert!(Path::new("G:\\").exists(), "G: (the test drive) is not mounted and MAPIO_TEST_DIR is not set");
            PathBuf::from("G:\\mapio-tests")
        }
    };
    let drive = base.to_string_lossy().chars().next().map(|c| c.to_ascii_uppercase());
    assert!(matches!(drive, Some('G' | 'R' | 'M')), "MAPIO_TEST_DIR {} is not on the test drive (G:, R:, M:)", base.display());
    let dir = base.join(format!("ep2-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch folder");
    dir
}

#[link(name = "kernel32", kind = "raw-dylib")]
extern "system" {
    fn GenerateConsoleCtrlEvent(event: u32, process_group_id: u32) -> i32;
}

const CTRL_BREAK_EVENT: u32 = 1;
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
/// STATUS_CONTROL_C_EXIT: what the default console handler ends a process with. A run that the handler asked to stop
/// returns through its own path and never ends with this code.
const DEFAULT_HANDLER_EXIT: i32 = 0xC000_013Au32 as i32;
/// How long to wait for a busy machine to become quiet enough for the run to start.
const QUIET_WAIT: Duration = Duration::from_secs(15 * 60);

/// The run folders of one `mapio-bench` process (`mapio-bench-<pid>-...`) in the drive's root. Other processes' folders
/// on the shared test drive are not looked at.
fn run_folders(root: &Path, pid: u32) -> Vec<String> {
    let prefix = format!("mapio-bench-{pid}-");
    std::fs::read_dir(root).map(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with(&prefix)).collect()).unwrap_or_default()
}

/// Ctrl+Break is the console event a stop by the keyboard sends to a process group. The child is started in its own
/// group (CREATE_NEW_PROCESS_GROUP), so only that group gets the event; the test process is not signalled.
#[test]
fn ctrl_break_stops_a_run_and_removes_its_folder() {
    let dir = scratch("ctrlbreak");
    // The engine takes a drive letter, so the run's folder is made in the root of the test drive (G:, R: or M:) as
    // `mapio-bench-<pid>-...`; the test looks only at its own child's folders there.
    let letter = dir.to_string_lossy().chars().next().unwrap().to_ascii_uppercase();
    let root = PathBuf::from(format!("{letter}:\\"));
    let drive = format!("{letter}:");
    let cfg_path = dir.join("cfg.json");
    let cfg = serde_json::json!({
        "drive": drive,
        "size_mb": 64,
        "secs": 30,
        "unbuffered": false,
        "write_through": false,
        "pattern": "zero",
        "label": "ctrl-break-test",
        "tests": [{
            "name": "SEQ 1M Q1",
            "bs": 1048576,
            "qd": 1,
            "threads": 1,
            "seq": true,
            "read_pct": 0,
            "secs": 30
        }]
    });
    std::fs::write(&cfg_path, cfg.to_string()).unwrap();

    // Start the run, retrying only while the CPU quiet gate refuses it, until its run folder exists.
    let quiet_deadline = Instant::now() + QUIET_WAIT;
    let (mut child, stderr_path): (Child, PathBuf) = loop {
        let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis();
        let stderr_path = dir.join(format!("stderr-{n}.txt"));
        let stderr_file = std::fs::File::create(&stderr_path).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_mapio-bench"))
            .args(["--config", cfg_path.to_str().unwrap()])
            .stdout(Stdio::null())
            .stderr(Stdio::from(stderr_file))
            .creation_flags(CREATE_NEW_PROCESS_GROUP)
            .spawn()
            .expect("spawn mapio-bench");
        let pid = child.id();
        let start_deadline = Instant::now() + Duration::from_secs(60);
        let mut refused = None;
        while run_folders(&root, pid).is_empty() {
            if let Some(status) = child.try_wait().expect("poll mapio-bench") {
                let log = std::fs::read_to_string(&stderr_path).unwrap_or_default();
                refused = Some((status, log));
                break;
            }
            assert!(Instant::now() < start_deadline, "no mapio-bench-{pid}-* folder appeared within 60 s");
            std::thread::sleep(Duration::from_millis(50));
        }
        match refused {
            None => break (child, stderr_path),
            Some((status, log)) => {
                assert!(log.contains("quiet gate"), "mapio-bench exited ({status}) before its run folder appeared:\n{log}");
                assert!(Instant::now() < quiet_deadline, "the machine stayed busy for 15 minutes; the run never started:\n{log}");
                std::thread::sleep(Duration::from_secs(10));
            }
        }
    };
    let pid = child.id();
    // Let the run get well into its first pass before the event.
    std::thread::sleep(Duration::from_millis(500));

    let sent = Instant::now();
    let ok = unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid) };
    if ok == 0 {
        let _ = child.kill();
        panic!("GenerateConsoleCtrlEvent failed: the test process has no console to send the event through");
    }

    // The run must end by itself well before its 30 s length. Allow 25 s for it to stop and clean up.
    let end_deadline = sent + Duration::from_secs(25);
    let status = loop {
        if let Some(status) = child.try_wait().expect("poll mapio-bench") {
            break status;
        }
        if Instant::now() >= end_deadline {
            let _ = child.kill();
            let _ = child.wait();
            let log = std::fs::read_to_string(&stderr_path).unwrap_or_default();
            panic!("mapio-bench did not stop within 25 s of Ctrl+Break. stderr:\n{log}");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let elapsed = sent.elapsed();
    let log = std::fs::read_to_string(&stderr_path).unwrap_or_default();

    assert_ne!(status.code(), Some(DEFAULT_HANDLER_EXIT), "the default handler killed the process instead of the run stopping; stderr:\n{log}");
    assert!(elapsed < Duration::from_secs(25), "the stop took {elapsed:?}");
    let left = run_folders(&root, pid);
    assert!(left.is_empty(), "Ctrl+Break must remove the run folder, left: {left:?}; exit {status}; stderr:\n{log}");
    let _ = std::fs::remove_dir_all(&dir);
}
