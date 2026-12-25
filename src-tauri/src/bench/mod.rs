//! Native disk benchmark. Unbuffered, write-through positional I/O against a temp file on one drive.
//! Each worker thread keeps `qd` requests in flight on its own I/O completion port; `threads` workers run side by
//! side, so the test holds qd x threads requests (CrystalDiskMark's Q x T). With `sync_q1` a worker whose qd is 1
//! uses blocking I/O instead of a completion port (as DiskSpd does for one request per thread).
//!
//! Method (after the enterprise suites reviewers use, adapted to a file on a live Windows PC):
//! - every request is timed; results carry p50 to p99.9999 (with the IO count each one needs, `too_few_ios`) and a
//!   latency histogram (64 buckets per octave inside, saved at 8 per octave);
//! - latency is stamped once per completion batch (one clock read after GetQueuedCompletionStatusEx returns, as
//!   DiskSpd and fio do), so the time a finished request waits in MapIO before it is resubmitted is not counted as
//!   device time; it is recorded apart as host-held time, and the achieved device queue depth (Little's law) is
//!   compared with the requested one (`per_entry_stamp` keeps the older per-entry stamp for comparison);
//! - per worker: CPU time, the logical CPUs it ran on, optional pinning (`affinity`); system CPU per 100 ms;
//! - the per-request path touches only worker-local counters; shared bins are published once per 100 ms bin;
//! - a test can run "until" it has enough samples (tail percentiles need about a million requests),
//!   or until the write speed settles (steady state, SNIA-style window rules);
//! - random offsets use a fresh seed every test, so one test never rewrites the last test's blocks;
//! - a test whose slowest second falls under 70% of its average is run once more and both are kept (with a warm-up
//!   pass on, a stall in any measured pass counts; without one, only the best pass is checked, as before);
//! - sequential tests can be preceded by a fill pass (the data layout the drive then has is the one measured);
//! - experiment switches (`Tuning`: DiskSpd's lookaside loop, lean accounting, batch clock, worker priority, DiskSpd's
//!   open flags, preallocation, cycle counts) exist to explain differences against other tools; all off by default.
//!
//! OS specifics live in `sys` (`sys_windows.rs`: IOCP, `sys_unix.rs`: io_uring with a pread/pwrite fallback, O_DIRECT,
//! statvfs); the engine above it is shared.
//!
//! Targets: a private test file MapIO creates, fills and deletes (the default); a raw physical disk (`BenchTarget::Physical`,
//! gated); or an existing file MapIO did not make (`BenchTarget::ExistingFile`), which is never created, filled or deleted.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const BINS_PER_S: u64 = 10; // 100 ms
const BIN_NS: u64 = 1_000_000_000 / BINS_PER_S;
/// Latency buckets per octave inside the engine (1.1% wide). 24 x 64 = 1536 u64 = 12 KiB per worker (3 MiB at the
/// 256-thread limit). Saved results keep `SAVED_PER_OCTAVE` (the UI draws bucket i as 2^(i/8) µs).
const PER_OCTAVE: usize = 64;
const LAT_BUCKETS: usize = 24 * PER_OCTAVE; // 1 µs .. 16.7 s
const SAVED_PER_OCTAVE: usize = 8;
/// Coarse buckets (8 per octave, the saved grid) that the per-second latency arrays use: 192 x u64 per second in
/// `Bins`, so a second costs 1.5 KiB however many workers there are.
const SEC_BUCKETS: usize = LAT_BUCKETS / (PER_OCTAVE / SAVED_PER_OCTAVE);
const ALIGN: usize = 4096;

#[cfg(windows)]
#[path = "sys_windows.rs"]
mod sys;
#[cfg(unix)]
#[path = "sys_unix.rs"]
mod sys;
#[cfg(windows)]
mod sys_ioring;
/// The purge entry's identity gate reads the target's boot, system and page-file flags through the same query as the raw gate.
#[cfg(windows)]
pub(crate) use sys::physical_info as purge_physical_info;

/// The Linux purge checks the coordinator's hold on the namespace it is about to format. Only this function leaves `sys`.
#[cfg(target_os = "linux")]
pub(crate) use sys::require_coordinator_hold;
#[cfg(all(windows, feature = "gui"))]
pub(crate) use sys::{disk_partitioned, disk_volumes, physical_info, require_volumes_idle};
#[cfg(all(target_os = "linux", feature = "gui"))]
pub(crate) use sys::audit_for_prep;
#[cfg(all(unix, feature = "gui"))]
pub(crate) use sys::raw_disk_list;

/// What the system calls the disk with this number: PhysicalDrive3 on Windows, /dev/nvme3 on Linux.
pub fn disk_label(disk_number: u32) -> String {
    if cfg!(windows) { format!("PhysicalDrive{disk_number}") } else { format!("/dev/nvme{disk_number}") }
}

/// The app names a raw target by its disk number; a Linux run opens the namespace by name. The run checks the serial on it.
#[cfg(all(unix, feature = "gui"))]
pub(crate) fn name_raw_device(mut raw: profile::RawTargetCfg) -> Result<profile::RawTargetCfg, String> {
    if raw.device.is_none() {
        raw.device = Some(sys::physical_dev_path(raw.disk_number, &raw.serial)?.display().to_string());
    }
    Ok(raw)
}

/// Windows as major.minor.build.revision, or the Linux kernel release; None when the system does not tell.
pub fn os_build_text() -> Option<String> {
    sys::os_build()
}

/// The build number of a Windows version: the third part of "major.minor.build.revision", and of the form without a
/// revision. The revision says nothing about which Windows it is.
#[cfg(any(windows, test))]
fn windows_build(version: &str) -> Option<u32> {
    version.split('.').nth(2)?.parse().ok()
}

#[cfg(test)]
mod windows_build_tests {
    #[test]
    fn the_build_number_is_read_with_and_without_a_revision() {
        assert_eq!(super::windows_build("10.0.26300.10251"), Some(26300));
        assert_eq!(super::windows_build("10.0.26300"), Some(26300));
        assert_eq!(super::windows_build("10.0.19045.6456"), Some(19045));
        assert_eq!(super::windows_build("6.8.0-45-generic"), None);
        assert_eq!(super::windows_build(""), None);
    }
}

/// True on Windows 11 22H2+ (build >= 22621), where IoRing is supported. It picks no engine: a run uses the one its
/// profile names, or the default.
pub fn is_win11_plus() -> bool {
    #[cfg(windows)]
    {
        sys::os_build().as_deref().and_then(windows_build).is_some_and(|build| build >= 22621)
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// What the raw-target lock shows before a run: the drive's model and serial as one read-only identity query returns them.
/// No handle is opened for writing and nothing is changed.
#[derive(Clone, Debug, serde::Serialize)]
pub struct RawIdentity {
    pub disk_number: u32,
    pub model: String,
    pub serial: String,
    pub size: u64,
}

pub fn raw_identity(disk_number: u32) -> Result<RawIdentity, String> {
    let i = sys::physical_info(disk_number)?;
    Ok(RawIdentity { disk_number, model: i.model, serial: i.serial, size: i.size })
}

mod spec;
pub use self::spec::*;
mod engines;
pub mod method;
mod external;
pub(crate) use external::fio_filename;
#[cfg(feature = "gui")]
pub mod tool_installer;
mod io_knobs;
pub use self::engines::EngineStatus;
pub fn engine_status(tool_paths: &std::collections::BTreeMap<String, String>) -> Vec<EngineStatus> { engines::status_list(tool_paths) }
#[allow(unused_imports)]
pub use self::io_knobs::*;
mod sweep;
pub mod filler;
// planned_rows exists in sweep and runner; every caller names its module, so the ambiguous glob is never used
#[allow(ambiguous_glob_reexports)]
pub use self::sweep::*;
pub mod control;
pub mod run_context;
mod topology;
pub use self::topology::*;
mod buffers;
use self::buffers::*;
mod result;
pub use self::result::*;
pub(crate) mod run_journal;
pub(crate) use self::verify::crc32c as storage_crc;
pub(crate) use self::sys::available_physical_memory as storage_memory;
pub use self::run_journal::{recover_run_journals, DurableOutcome, JournalPass, JournalRecovery};
mod stats;
mod changepoint;
/// Engine overhead floor: submit and reap cost with no device I/O. The `engine-calibrate` CLI runs it.
pub mod engine_calibrate;
/// NVMe passthrough read path: command encoders, Linux uring_cmd submit, Windows refusal.
pub mod nvme_passthrough;
/// Burst protocol planning (calibration rate, ramp, window, write budget): pure functions, no I/O.
pub mod burst_protocol;
pub mod run_state;
pub mod drive_map;
#[cfg(all(windows, any(feature = "gui", feature = "dstorage")))]
pub mod pinned_dll;
use self::stats::*;
mod offsets;
pub mod cipher_bench;
use self::offsets::*;
/// I/O trace record and replay: parsers, writer, busy-time math and the replay schedule.
pub mod trace;
/// Trace folder confinement: trace names are names inside the host-set trace folder.
pub mod trace_path;
mod timeline;
#[cfg(test)]
mod timeline_tests;
mod worker;
mod verify;
#[cfg(test)]
mod arrival_tests;
#[cfg(test)]
mod refill_tests;
#[cfg(test)]
mod trim_mix_tests;
#[cfg(test)]
mod phase_steps_tests;
#[cfg(test)]
mod sizemix_tests;
#[cfg(test)]
mod profile_recovery_tests;
use self::worker::*;
mod error_log;
pub use self::error_log::{cli_error_log_dir, ErrorLogRef};
use self::error_log::*;
mod existing;
use self::existing::*;
mod trim_map;
mod runner;
mod phase_events;
pub use self::runner::*;

// Revalidate the assistant-reviewed target identity before opening or preparing its target.
pub fn validate_expected_target_identity(cfg: &BenchConfig) -> Result<(), String> {
    let Some(expected) = cfg.expected_target_identity.as_deref() else { return Ok(()); };
    let target = match cfg.target.as_ref() {
        Some(BenchTarget::File { drive }) => drive.as_str(),
        Some(BenchTarget::ExistingFile { path, .. }) => path.as_str(),
        Some(BenchTarget::Physical { .. }) => return Err("A filesystem target identity cannot authorize a physical-drive benchmark.".into()),
        None => cfg.drive.as_str(),
    };
    crate::target_identity::validate_target(target, expected)
}

#[cfg(test)]
mod expected_target_identity_tests {
    use super::*;

    #[test]
    #[allow(clippy::field_reassign_with_default)] // set field by field after Default; a literal would hide the layout being set
    fn filesystem_identity_cannot_authorize_a_physical_target() {
        let mut cfg = BenchConfig::default();
        cfg.target = Some(BenchTarget::Physical { disk_number: 7, serial: "serial-7".into() });
        cfg.expected_target_identity = Some("device:7".into());
        assert!(validate_expected_target_identity(&cfg).is_err());
    }

    #[test]
    fn identity_check_is_optional_only_when_no_reviewed_identity_was_supplied() {
        let cfg = BenchConfig::default();
        assert!(validate_expected_target_identity(&cfg).is_ok());
    }
}
pub(crate) mod system_use;
pub(crate) mod sysvol;
mod trim_prealloc;
pub mod profile;
pub mod profile_cli;
pub mod profile_guard;
pub mod profile_run;
/// Windows: the raw-write target is held offline for the run. The logic compiles everywhere so it is tested with fakes.
#[cfg_attr(not(windows), allow(dead_code))]
pub mod console_stop;
pub mod offline;
pub(crate) mod format_hold;
pub mod sector_change;
pub mod secure_erase;
pub mod idle_wait;
pub(crate) mod run_status;
pub mod telemetry;
pub mod series_read;
pub mod series_csv;
/// Read-only drive snapshot (identify, SMART, features) with every error kept as text. Not wired to any UI yet.
pub mod probe_record;
pub mod archive_report;
pub mod copy_bench;
pub mod trim_effect;
pub mod fresh_vs_used;

/// True when the disk behind drive letter `letter` has a serial listed in MAPIO_TEST_SERIALS (comma-separated). Letters move
/// between drives, so a letter alone never makes a disk a test drive. False when nothing is listed or nothing can be read.
#[cfg(test)]
pub(crate) fn serial_listed(letter: char) -> bool {
    let list = std::env::var("MAPIO_TEST_SERIALS").unwrap_or_default();
    let tidy = |s: &str| s.trim().trim_end_matches('.').to_ascii_uppercase();
    let allowed: Vec<String> = list.split(',').map(tidy).filter(|s| !s.is_empty()).collect();
    if allowed.is_empty() {
        return false;
    }
    let ask = format!("(Get-Partition -DriveLetter {letter} -ErrorAction Stop | Get-Disk).SerialNumber");
    let out = std::process::Command::new("powershell.exe").args(["-NoProfile", "-NonInteractive", "-Command", &ask]).output();
    out.is_ok_and(|o| o.status.success() && allowed.contains(&tidy(&String::from_utf8_lossy(&o.stdout))))
}

/// `test_drive_ok`, and for G: also the serial of the disk behind it. R: and M: are RAM disks.
#[cfg(test)]
pub(crate) fn test_drive_checked(base: &std::path::Path) -> bool {
    use std::sync::OnceLock;
    static G: OnceLock<bool> = OnceLock::new();
    let on_g = base.as_os_str().to_string_lossy().starts_with(['G', 'g']);
    test_drive_ok(base) && (!on_g || *G.get_or_init(|| serial_listed('G')))
}

/// Windows test-drive check for `MAPIO_TEST_DIR`: the path must be absolute on G:, R: or M:, that is a drive letter
/// G, R or M (any case), then ':', then '\' or '/'. Relative paths (`mapio-tests`, `gtests`) and every other drive fail.
/// This is a pure string check; callers apply it only on Windows.
#[cfg(test)]
pub(crate) fn test_drive_ok(base: &std::path::Path) -> bool {
    let s = base.as_os_str().to_string_lossy();
    let b = s.as_bytes();
    b.len() >= 3 && matches!(b[0].to_ascii_uppercase(), b'G' | b'R' | b'M') && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
}

#[cfg(test)]
mod test_drive_check {
    use super::test_drive_ok;
    use std::path::Path;

    #[test]
    fn a_letter_alone_never_makes_a_test_drive() {
        if std::env::var_os("MAPIO_TEST_SERIALS").is_none() {
            assert!(!super::test_drive_checked(Path::new(r"G:\mapio-tests")), "G: without a listed serial must fail");
        }
        assert!(super::test_drive_checked(Path::new(r"R:\mapio-tests")));
    }

    #[test]
    fn test_drive_accepts_only_absolute_g_r_m_paths() {
        for ok in [r"G:\mapio-tests", "g:/mapio-tests", r"R:\mapio-tests", r"m:\x", "M:/"] {
            assert!(test_drive_ok(Path::new(ok)), "{ok:?} must pass");
        }
        for bad in ["mapio-tests", "gtests", r"G:mapio-tests", r"E:\mapio-tests", r"C:\x", r"\\?\G:\x", r"\\server\share\G:", "G:", "", "/tmp/x"] {
            assert!(!test_drive_ok(Path::new(bad)), "{bad:?} must fail");
        }
    }
}

/// Folder for the tests that do real file I/O. `MAPIO_TEST_DIR` is required: it must be an absolute path on G:, R: or M:.
/// There is no default, so a plain `cargo test` never writes to G:.
/// Any other drive (C:, D:, E:, F:, ...) and any relative path is refused with a panic. If `MAPIO_TEST_DIR` is
/// not set, the test says so and the caller returns without running.
#[cfg(test)]
pub(crate) fn scratch_dir(tag: &str) -> Option<std::path::PathBuf> {
    let base = match std::env::var_os("MAPIO_TEST_DIR") {
        Some(d) if !d.is_empty() => std::path::PathBuf::from(d),
        _ => {
            eprintln!("SKIPPED {tag}: MAPIO_TEST_DIR is not set (set it to a RAM disk such as R:\\mapio-tests, or to G:)");
            return None;
        }
    };
    if cfg!(windows) && !test_drive_ok(&base) {
        panic!("MAPIO_TEST_DIR {} is not on the test drive: use G: (or a RAM disk R:/M:), never a working drive", base.display());
    }
    let dir = base.join(format!("mapio-{tag}-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    Some(dir)
}

/// Root folder for every unit test that touches the disk (the replacement for `std::env::temp_dir()` in tests).
/// Windows: the folder named by `MAPIO_TEST_DIR`, which must be an absolute path on G:, R: or M:. Unset, relative or
/// any other drive panics; there is no default drive. Elsewhere: `MAPIO_TEST_DIR`, else the system temp folder
/// (WSL and the Linux host use /dev/shm or a scratch folder).
#[cfg(test)]
pub(crate) fn test_root() -> std::path::PathBuf {
    let set = std::env::var_os("MAPIO_TEST_DIR").filter(|d| !d.is_empty()).map(std::path::PathBuf::from);
    if !cfg!(windows) {
        return set.unwrap_or_else(std::env::temp_dir);
    }
    let base = set.unwrap_or_else(|| panic!("MAPIO_TEST_DIR is not set: set it to an absolute folder on G:, R: or M:; tests never default to a drive"));
    assert!(test_drive_checked(&base), "MAPIO_TEST_DIR {} is not an absolute path on a test drive (RAM disk R: or M:, or G: when MAPIO_TEST_SERIALS lists the serial of the disk behind it)", base.display());
    let _ = std::fs::create_dir_all(&base);
    base
}

/// Behavioural tests of the engine and its pure helpers (real file I/O goes through `test_root()`/`scratch_dir()`).
#[cfg(test)]
mod io_engine_tests;
#[cfg(test)]
mod checks;

/// Tests for benchmark features and the existing-file target.
#[cfg(test)]
mod leftovers;
#[cfg(test)]
mod timing_check;

#[cfg(test)]
mod tests;

/// Result format 2: old records load, every new field is saved.
#[cfg(test)]
mod format2_tests;

/// Engine tests for item 21 (replay, record, busy time), real file I/O on the test folder.
#[cfg(test)]
mod trace_engine;

#[cfg(test)]
mod cdm_match;

/// The file after `--run-config` on the app's command line (a run to start in the app at launch).
pub fn launch_run_arg(args: &[String]) -> Option<std::path::PathBuf> {
    args.iter().position(|a| a == "--run-config").and_then(|i| args.get(i + 1)).map(std::path::PathBuf::from)
}

/// `--run-config <file.json>`: a run set up ahead of time, handed to the app's Benchmark view once. Shared by the
/// Windows and Linux GUIs.
static LAUNCH_RUN: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

/// Remember the `--run-config` file named on the command line, if any.
pub fn set_launch_run(args: &[String]) {
    *LAUNCH_RUN.lock().unwrap_or_else(|e| e.into_inner()) = launch_run_arg(args);
}

/// Seconds after start by which the window must have asked for the `--run-config` run (`take_launch_config`) before the
/// app logs that it did not. A reporting line, not a limit: the run still starts if the window asks later.
pub const LAUNCH_WATCH_SECS: u64 = 120;

/// Whether a `--run-config` run is still waiting for the window to take it.
pub fn launch_run_pending() -> bool {
    LAUNCH_RUN.lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

/// When a `--run-config` run is waiting, logs one line through `log` if the window has not taken it `LAUNCH_WATCH_SECS`
/// after start ("launch run: fail: ..."). A launch at 03:40 on 2026-12-14 never loaded its web view and logged nothing
/// for 15 minutes; a script watching ui.log now sees the failure. Windows and Linux.
pub fn watch_launch_run(log: impl Fn(&str) + Send + 'static) {
    if !launch_run_pending() {
        return;
    }
    let _ = std::thread::Builder::new().name("mapio-launch-watch".into()).spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(LAUNCH_WATCH_SECS));
        if launch_run_pending() {
            log(&format!("launch run: fail: the window had not asked for the run {LAUNCH_WATCH_SECS} s after start (its web view did not load); not started yet"));
        }
    });
}

/// The launch run's setup, once: Ok(None) when no file was given, Err when the argument or the file is bad. The file is
/// the approved test: it carries its own serial confirmation (checked by the engine's raw gate) and may set
/// `dev_skip_quiet_gate` for a PTS run; there is no typing step.
pub fn take_launch_config() -> Result<Option<serde_json::Value>, String> {
    let taken = LAUNCH_RUN.lock().unwrap_or_else(|e| e.into_inner()).take();
    let Some(path) = taken else {
        // Seen in ui.log as "launch run: none given"; the argument count tells a lost argument from none given.
        if std::env::args().any(|a| a == "--run-config") {
            return Err("--run-config was given without a file path".into());
        }
        return Ok(None);
    };
    let text = std::fs::read_to_string(&path).map_err(|e| format!("--run-config {}: {e}", path.display()))?;
    let v: serde_json::Value = serde_json::from_str(text.trim_start_matches(char::from_u32(0xfeff).unwrap_or(' '))).map_err(|e| format!("--run-config {}: {e}", path.display()))?;
    serde_json::from_value::<BenchConfig>(v.clone()).map_err(|e| format!("--run-config {}: not a run setup: {e}", path.display()))?;
    Ok(Some(v))
}

/// The Windows serial of a physical disk, for the purge preflight tool.
pub fn physical_serial(disk_number: u32) -> Result<String, String> {
    sys::physical_info(disk_number).map(|i| i.serial)
}

#[cfg(test)]
mod launch_tests {
    #[test]
    fn the_dev_quiet_gate_is_off_unless_the_setup_turns_it_on() {
        let base = r#"{"drive":"G:","size_mb":64,"secs":1,"tests":[],"label":"x"}"#;
        assert!(!serde_json::from_str::<super::BenchConfig>(base).unwrap().dev_skip_quiet_gate);
        let on = r#"{"drive":"G:","size_mb":64,"secs":1,"tests":[],"label":"x","dev_skip_quiet_gate":true}"#;
        assert!(serde_json::from_str::<super::BenchConfig>(on).unwrap().dev_skip_quiet_gate);
    }

    #[test]
    fn run_config_argument() {
        let a = |v: &[&str]| super::launch_run_arg(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(a(&["mapio.exe", "--run-config", r"C:\x\run.json"]), Some(r"C:\x\run.json".into()));
        assert_eq!(a(&["mapio.exe"]), None);
        assert_eq!(a(&["mapio.exe", "--run-config"]), None);
    }
}
