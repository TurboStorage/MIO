//! Shared by the tests that start the built `mapio-bench`. The program is a normal build, so its run journals and logs go to
//! the data folder its environment names; here that is a folder in the build folder, never the account's own.

use std::path::PathBuf;
use std::process::Command;

pub fn data_home() -> PathBuf {
    PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("app-data")
}

pub fn bench() -> Command {
    let home = data_home();
    std::fs::create_dir_all(&home).expect("create the test data folder");
    let mut c = Command::new(env!("CARGO_BIN_EXE_mapio-bench"));
    c.env("LOCALAPPDATA", &home).env("XDG_DATA_HOME", &home);
    c
}

/// True when the disk behind drive letter `letter` has a serial listed in MAPIO_TEST_SERIALS (comma-separated). Letters move
/// between drives, so a letter alone never makes a disk a test drive. False when nothing is listed or nothing can be read.
#[allow(dead_code)] // each test file builds its own copy of this module
pub fn serial_listed(letter: char) -> bool {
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

/// The folder on a test drive a Windows test may write to: on RAM disk R: or M:, or on G: when `serial_listed`. Panics
/// for every other folder.
#[allow(dead_code)]
pub fn require_test_drive(base: &std::path::Path) {
    let letter = base.to_string_lossy().chars().next().map(|c| c.to_ascii_uppercase());
    let ok = match letter {
        Some('R' | 'M') => true,
        Some('G') => serial_listed('G'),
        _ => false,
    };
    assert!(ok, "MAPIO_TEST_DIR {} is not on a test drive (RAM disk R: or M:, or G: when MAPIO_TEST_SERIALS lists the serial of the disk behind it)", base.display());
}
