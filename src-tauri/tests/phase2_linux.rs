//! Linux engine and raw safety integration tests. Behavioural checks of the io_uring driver, the raw gate
//! and the fd identity live next to the code (`bench/sys_unix_tests.rs`, `bin/mapio_bench.rs`), where the private
//! items can be called; this file keeps the ones that need the built binary or the public API.

fn test_root_from(
    value: Option<std::ffi::OsString>,
    tag: &str,
    pid: u32,
) -> Result<std::path::PathBuf, &'static str> {
    let value = value
        .filter(|path| !path.is_empty())
        .ok_or("MAPIO_TEST_DIR is not set; choose an explicit scratch folder such as /dev/shm/mapio-tests")?;
    Ok(std::path::PathBuf::from(value).join(format!("{tag}-{pid}")))
}

fn test_root(tag: &str) -> std::path::PathBuf {
    test_root_from(std::env::var_os("MAPIO_TEST_DIR"), tag, std::process::id())
        .expect("Linux integration tests require MAPIO_TEST_DIR; they never fall back to the system temp folder")
}

#[test]
fn phase2_test_root_requires_an_explicit_nonempty_fixture() {
    assert!(test_root_from(None, "fixture", 1).is_err());
    assert!(test_root_from(Some(std::ffi::OsString::new()), "fixture", 1).is_err());
    assert_eq!(
        test_root_from(Some(std::ffi::OsString::from("/dev/shm/mapio-tests")), "fixture", 1).unwrap(),
        std::path::PathBuf::from("/dev/shm/mapio-tests/fixture-1")
    );
}

#[test]
fn sweep_root_removes_only_the_own_pid_temp_dir() {
    // Functional check: sweeping own PID removes only our own mapio-bench-<pid>-* dir, leaving other PIDs intact.
    let base = test_root("mapio-sig-sweep");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let my_pid = std::process::id();
    let mine = base.join(format!("mapio-bench-{my_pid}-12345"));
    let other = base.join(format!("mapio-bench-{}-12345", my_pid.wrapping_add(1)));
    std::fs::create_dir_all(&mine).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(mine.join("mapio-bench.tmp"), b"temp").unwrap();
    std::fs::write(other.join("mapio-bench.tmp"), b"keep").unwrap();

    let swept = mapio_lib::bench::sweep_root(&base, &|pid| pid != my_pid);
    assert!(swept.contains(&mapio_lib::bench::Swept::Removed(mine.clone())));
    assert!(!mine.exists(), "own-PID temp dir must be cleaned up");
    assert!(other.exists(), "other-PID temp dir must be left untouched");
    let _ = std::fs::remove_dir_all(&base);
}

#[cfg(unix)]
#[test]
fn mapio_bench_cleans_up_temp_files_on_sigint() {
    let dir = test_root("mapio-cli-sigint");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let cfg_path = dir.join("cfg.json");
    let cfg = serde_json::json!({
        "drive": dir.to_string_lossy(),
        "size_mb": 64,
        "secs": 30,
        "unbuffered": false,
        "write_through": false,
        "pattern": "zero",
        "label": "sigint-test",
        "tests": [{
            "name": "SEQ 1M Q1",
            "bs": 1048576,
            "qd": 1,
            "threads": 1,
            "seq": true,
            "read_pct": 100,
            "secs": 30
        }]
    });
    std::fs::write(&cfg_path, cfg.to_string()).unwrap();

    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_mapio-bench"))
        .args(["--config", cfg_path.to_str().unwrap()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn mapio-bench");

    // Wait briefly until mapio-bench-* dir appears (or up to 3s), then send SIGINT.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while std::time::Instant::now() < deadline {
        let has_dir = std::fs::read_dir(&dir)
            .map(|rd| rd.flatten().any(|e| e.file_name().to_string_lossy().starts_with("mapio-bench-")))
            .unwrap_or(false);
        if has_dir {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let pid = child.id() as libc::pid_t;
    unsafe {
        libc::kill(pid, libc::SIGINT);
    }
    let status = child.wait().expect("wait for mapio-bench after SIGINT");
    assert!(!status.success(), "interrupted run should exit non-zero");

    let leftovers: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("mapio-bench-"))
        .map(|e| e.path())
        .collect();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(leftovers.is_empty(), "SIGINT must clean up mapio-bench-* temp folders, left: {leftovers:?}");
}
