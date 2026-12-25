//! CLI check of the run record: `mapio-bench` runs a short file test on a scratch volume and the written record carries the
//! run manifest and the drive identity. Runs on Linux and Windows, with or without the `gui` feature. File I/O only under
//! MAPIO_TEST_DIR (for example /dev/shm/<folder> or G:\mapio-tests). The test fails when MAPIO_TEST_DIR is not set: a test
//! that cannot run must not report ok. Run it with `cargo test --test cli_manifest`.

mod common;

use std::path::{Path, PathBuf};

fn scratch_folder() -> PathBuf {
    let base = std::env::var_os("MAPIO_TEST_DIR")
        .expect("MAPIO_TEST_DIR is not set: set it to a scratch folder (for example /dev/shm/<folder> or G:\\mapio-tests)");
    if cfg!(windows) {
        common::require_test_drive(Path::new(&base));
    }
    let dir = PathBuf::from(base).join(format!("cli-manifest-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create the scratch folder");
    dir
}

/// A manifest field is either a value or names the reason it has none. A blank or missing reason is a failure.
fn value_or_reason(field: &serde_json::Value, key: &str) {
    assert!(field.is_object(), "{key} must be a field object, got {field}");
    let has_value = !field["value"].is_null();
    let reason = field["reason"].as_str().unwrap_or("");
    assert!(has_value || !reason.trim().is_empty(), "{key} has neither a value nor a reason: {field}");
}

/// Runs mapio-bench once on `dir` and returns the run record.
fn run_once(dir: &Path, attempt: u32) -> serde_json::Value {
    let cfg_path = dir.join(format!("cfg-{attempt}.json"));
    let out_path = dir.join(format!("run-{attempt}.json"));
    let cfg = serde_json::json!({
        "drive": if cfg!(windows) {
            // Windows production runs take a drive letter, while this fixture stays on MAPIO_TEST_DIR's approved
            // test volume. The runner creates and removes its own test folder in that volume's root.
            format!("{}:", dir.to_string_lossy().chars().next().expect("test path has a drive letter"))
        } else {
            dir.to_string_lossy().into_owned()
        },
        "size_mb": 16,
        "secs": 1,
        "unbuffered": false,
        "write_through": false,
        "pattern": "zero",
        "label": "cli-manifest",
        "tests": [{
            "name": "SEQ 1M Q1",
            "bs": 1048576,
            "qd": 1,
            "threads": 1,
            "seq": true,
            "read_pct": 100,
            "secs": 1
        }]
    });
    std::fs::write(&cfg_path, cfg.to_string()).unwrap();
    let out = common::bench()
        .args(["--config", cfg_path.to_str().unwrap(), "--out", out_path.to_str().unwrap()])
        .output()
        .expect("spawn mapio-bench");
    assert!(out.status.success(), "mapio-bench failed: {}", String::from_utf8_lossy(&out.stderr));
    serde_json::from_str(&std::fs::read_to_string(&out_path).unwrap()).expect("the run record is JSON")
}

#[test]
fn mapio_bench_file_run_record_carries_manifest_and_drive_identity() {
    let dir = scratch_folder();
    // The quiet gate samples CPU and disk for about a third of a second and refuses a busy machine. The spawned binary is
    // a normal build (no test bypass), so a load spike stops a run there. Such a stop is retried, and each attempt's reason
    // is printed; only a run that never clears the gate fails.
    let mut run = serde_json::Value::Null;
    for attempt in 1..=3 {
        run = run_once(&dir, attempt);
        let gate = run["manifest"]["quiet_gate"]["value"].as_str().unwrap_or("").to_string();
        if run["status"] == "completed" || !gate.contains("quiet gate failed") {
            break;
        }
        eprintln!("attempt {attempt} stopped at the quiet gate, retrying: {gate}");
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
    assert_eq!(run["status"], "completed", "{run}");

    let m = &run["manifest"];
    // Drive identity: always present on the record. A gap is written as "unavailable", never blank or missing.
    let on_ram_fs = m["fs_type"]["value"] == "tmpfs";
    for key in ["drive_model", "drive_revision", "drive_bus", "drive_serial_hash"] {
        let v = run[key].as_str().unwrap_or_else(|| panic!("{key} missing from the run record: {run}"));
        assert!(!v.trim().is_empty(), "{key} is blank");
        // A RAM-backed folder has no disk behind it: the identity must say so, never invent a drive.
        if on_ram_fs {
            assert_eq!(v, "unavailable", "{key} on a tmpfs target must be unavailable: {run}");
        }
    }
    // The serial is never written out, only its hash: 12 hex digits, or "unavailable".
    let hash = run["drive_serial_hash"].as_str().unwrap();
    assert!(
        hash == "unavailable" || (hash.len() == 12 && hash.bytes().all(|b| b.is_ascii_hexdigit())),
        "drive_serial_hash must be 12 hex digits or unavailable, got {hash}"
    );

    // Manifest: schema 3, with every hardware field a value or a reason.
    assert_eq!(m["schema"], 3, "{m}");
    assert_eq!(m["target_kind"]["value"], "file");
    for key in [
        "fs_type", "engine", "seed", "quiet_gate", "collector_ack", "firmware", "driver", "link_negotiated", "link_capable",
        "power_plan", "temp_start_c", "temp_end_c", "written_start_bytes", "written_end_bytes",
        "os_block_written_start_bytes", "os_block_written_end_bytes", "target_mode", "contents_known_valid",
    ] {
        value_or_reason(&m[key], key);
    }
    assert!(m["engine"]["value"].is_string(), "the engine that ran is recorded");
    assert_eq!(m["target_mode"]["value"], "created_file");

    let _ = std::fs::remove_dir_all(&dir);
}
