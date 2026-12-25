//! TRIM percent and preallocation mode. TRIM percent deallocates the leading share of a row's test file before the pass
//! and records what the OS reported. Preallocation mode allocates the test file before the fill. Only test files are
//! touched: a raw device is never trimmed or preallocated by the benchmark.
use super::*;
use super::sysvol::{system_volume_id, volume_id_of};
use crate::bench::result::TrimRecord;

/// TRIM percent is applied in whole units of this size: the span is rounded down, so the OS never gets a partial unit.
pub(super) const TRIM_UNIT: u64 = 4096;

/// The bytes a TRIM share covers: `pct` percent of `size`, rounded down to whole 4 KiB units (never past the file).
pub(super) fn trim_span(size: u64, pct: u32) -> u64 {
    let want = (size as u128 * pct.min(100) as u128 / 100) as u64;
    want / TRIM_UNIT * TRIM_UNIT
}

/// Deallocates the leading TRIM share of the row's test file before the pass, and returns what the OS reported. A share
/// that rounds to no whole unit is recorded as not trimmed. An OS refusal fails the row with its reason.
pub(super) fn trim_share(path: &std::path::Path, size: u64, pct: u32, o: &Opts, verify_on: bool) -> Result<TrimRecord, String> {
    // A raw device is never trimmed by the benchmark. Refused here too, not only by the row checks, before any open.
    if o.physical.is_some() {
        return Err("a TRIM step applies to the test file only; a raw device is never trimmed by the benchmark".into());
    }
    // A TRIM never touches a file MapIO did not create, never runs with read-back verification, and never lands on the
    // system drive's volume. Refused before any open.
    if let Some(why) = trim_file_refusal(path, o.existing, verify_on) {
        return Err(why);
    }
    let bytes = trim_span(size, pct);
    if bytes == 0 {
        return Ok(TrimRecord { pct, bytes_requested: 0, method: "none: the share rounds to no whole 4 KiB unit".into(), ranges_processed: None, idle_wait: None });
    }
    let ident = o.ident.ok_or_else(|| "TRIM percent: the test file has no identity to open against".to_string())?;
    let f = sys::open_sync(path, true, o.unbuffered, o.write_through, ident).map_err(|e| format!("TRIM percent: could not open the test file for TRIM: {e}"))?;
    let call = sys::trim_range(&f, 0, bytes).map_err(|e| format!("TRIM of {pct}% of the test file was refused by the OS: {e}"))?;
    check_trim_processed(1, call.ranges_processed).map_err(|e| format!("TRIM of {pct}% of the test file: {e}"))?;
    Ok(TrimRecord { pct, bytes_requested: bytes, method: call.method.into(), ranges_processed: call.ranges_processed, idle_wait: None })
}

/// Why a TRIM may not touch this file, or None. An existing file (MapIO did not create it), a run with read-back
/// verification, a UNC / `\\?\` / device path, and a file on the volume that holds the running system are all refused. The system
/// volume comes from GetWindowsDirectory and the file's volume from the path itself (mount points followed), never from the
/// SystemDrive environment variable or the path's drive letter. Linux: the file's device must not be the root filesystem's.
pub(super) fn trim_file_refusal(path: &std::path::Path, existing: bool, verify_on: bool) -> Option<String> {
    trim_file_refusal_with(path, existing, verify_on, cfg!(windows), &volume_id_of, system_volume_id().as_deref())
}

/// `trim_file_refusal` with the volume lookup given, so the rules are testable without an OS call. `volume_of` names the volume
/// that holds a path (None = it could not be named) and `system_volume` the one that holds the running system.
pub(super) fn trim_file_refusal_with(path: &std::path::Path, existing: bool, verify_on: bool, windows: bool, volume_of: &dyn Fn(&std::path::Path) -> Option<String>, system_volume: Option<&str>) -> Option<String> {
    if existing {
        return Some("a TRIM never runs on an existing file (MapIO did not create it); the file is left untouched".into());
    }
    if verify_on {
        return Some("a TRIM cannot run with read-back verification; turn verification off".into());
    }
    if windows {
        if let Some(why) = trim_path_form_refusal(&path.to_string_lossy()) {
            return Some(why);
        }
    }
    trim_volume_refusal(volume_of(path).as_deref(), system_volume)
}

/// UNC (`\\server\share`), `\\?\` and `\\.\` forms are refused: the volume behind them is not the drive letter the run
/// reports, and opening a UNC path reaches over the network. Pure.
pub(super) fn trim_path_form_refusal(path: &str) -> Option<String> {
    (path.starts_with("\\\\") || path.starts_with("//")).then(|| format!("a TRIM test file must be on a local drive path such as X:\\folder; the UNC, \\\\?\\ or device path {path:?} is refused"))
}

/// The volume of the file against the system's. An unnamed volume (either side) is refused, not allowed: a TRIM that cannot be
/// shown to avoid the system volume does not run. Pure.
pub(super) fn trim_volume_refusal(file_volume: Option<&str>, system_volume: Option<&str>) -> Option<String> {
    match (file_volume, system_volume) {
        (Some(f), Some(s)) if f.eq_ignore_ascii_case(s) => Some("TRIM is refused on the system volume (TRIM sends a command to the drive under the test file); point the test at another drive".into()),
        (Some(_), Some(_)) => None,
        (None, _) => Some("TRIM is refused: the volume that holds the test file could not be identified, so it cannot be shown not to be the system volume".into()),
        (_, None) => Some("TRIM is refused: the volume that holds the running system could not be identified".into()),
    }
}

/// The OS must process every range the call named. FSCTL_FILE_LEVEL_TRIM returns NumRangesProcessed, which Microsoft says
/// to compare with NumRanges; a partial answer is a failed trim, not a trimmed row. Linux reports no count (None).
/// What the OS answered to a TRIM, as text for the run record. MapIO does not verify the deallocation, so this is the reply
/// only: never the word "trimmed".
pub(super) fn trim_os_answer(r: &TrimRecord) -> String {
    // A share that rounds to no whole unit sends no TRIM at all (trim_share returns 0 bytes, method "none: ..."): the OS
    // gave no answer to report, so say that rather than "TRIM sent, OS returned none".
    if r.bytes_requested == 0 {
        return "no TRIM sent: the share rounds to no whole 4 KiB unit (0 bytes requested)".to_string();
    }
    let ranges = r.ranges_processed.map_or_else(|| "no range count reported".to_string(), |n| format!("{n} ranges processed"));
    format!("TRIM sent, OS returned {} ({ranges}; {} bytes requested)", r.method, r.bytes_requested)
}

pub(super) fn check_trim_processed(ranges_named: u32, processed: Option<u32>) -> Result<(), String> {
    match processed {
        None => Ok(()),
        Some(p) if p == ranges_named => Ok(()),
        Some(p) => Err(format!("the OS processed {p} of {ranges_named} range(s), so the trim is partial and the row is not run")),
    }
}

/// Why preallocation mode cannot run on this machine, or None. Windows needs SeManageVolumePrivilege for SetFileValidData;
/// Linux fallocate needs no privilege. Off (the default) never needs anything.
pub(super) fn prealloc_refusal(tuning: &Tuning) -> Option<String> {
    if !tuning.prealloc {
        return None;
    }
    sys::enable_manage_volume_privilege().err().map(|e| format!("preallocation mode needs SeManageVolumePrivilege: {e}. Run MapIO elevated, or turn preallocation off"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt as _;

    fn scratch(tag: &str) -> std::path::PathBuf {
        let dir = crate::bench::test_root().join(format!("mapio-trim-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("mapio-bench.tmp")
    }

    /// Why a Windows TRIM test may not run, or None. FSCTL_FILE_LEVEL_TRIM is a TRIM command to the drive under the test
    /// file, so a Windows TRIM test runs only with the operator's opt-in (MAPIO_WINDOWS_TRIM_TEST=1) and a MAPIO_TEST_DIR
    /// on the RAM disk R: or M:. G: is never accepted for TRIM.
    pub(super) fn trim_test_refusal(root: Option<&std::path::Path>, opt_in: bool) -> Option<String> {
        if !opt_in {
            return Some("set MAPIO_WINDOWS_TRIM_TEST=1 (an explicit opt-in: the test sends a TRIM command to the drive)".into());
        }
        let Some(root) = root else {
            return Some("MAPIO_TEST_DIR must name a folder on the RAM disk R: or M:; TRIM tests never use the default G: test drive".into());
        };
        match root.to_string_lossy().chars().next().map(|c| c.to_ascii_uppercase()) {
            Some('R' | 'M') => None,
            _ => Some(format!("{} is not on the RAM disk R: or M:; TRIM tests never run on G: or any other drive", root.display())),
        }
    }

    /// The scratch folder for a TRIM test. Windows: only after `trim_test_refusal` allows it (it panics otherwise, so a
    /// TRIM test that was asked to run never passes by skipping). Elsewhere: the ordinary test root.
    fn trim_scratch(tag: &str) -> std::path::PathBuf {
        let root = if cfg!(windows) {
            let root = std::env::var_os("MAPIO_TEST_DIR").filter(|d| !d.is_empty()).map(std::path::PathBuf::from);
            let opt_in = std::env::var_os("MAPIO_WINDOWS_TRIM_TEST").is_some();
            if let Some(why) = trim_test_refusal(root.as_deref(), opt_in) {
                panic!("TRIM test refused: {why}");
            }
            root.unwrap()
        } else {
            crate::bench::test_root()
        };
        let dir = root.join(format!("mapio-trim-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("mapio-bench.tmp")
    }

    #[test]
    fn trim_tests_never_accept_the_g_test_drive() {
        let g = std::path::Path::new("G:\\mapio-tests");
        assert!(trim_test_refusal(Some(g), true).is_some_and(|w| w.contains("G:")), "G: is refused even with the opt-in");
        assert!(trim_test_refusal(None, true).is_some(), "no MAPIO_TEST_DIR is refused: the default root is G:");
        assert!(trim_test_refusal(Some(std::path::Path::new("R:\\mapio-tests")), false).is_some(), "no opt-in is refused");
        assert!(trim_test_refusal(Some(std::path::Path::new("R:\\mapio-tests")), true).is_none());
        assert!(trim_test_refusal(Some(std::path::Path::new("m:\\mapio-tests")), true).is_none(), "M: is accepted too");
        assert!(trim_test_refusal(Some(std::path::Path::new("E:\\scratch")), true).is_some());
    }

    fn base_opts() -> Opts {
        Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, unbuffered: false, write_through: false, pattern: "random".into(), ident: None, physical: None, raw_edge: 0, volumes_checked: false, error_log: None, existing: false, affinity: Affinity::None, affinity_start: 0, affinity_list: vec![], topology: None, per_entry_stamp: false, sync_q1: false, tuning: Tuning::default(), buffers: BufPlan::default() }
    }

    fn row(name: &str) -> TestSpec {
        TestSpec { name: name.into(), bs: 4096, qd: 1, threads: 1, seq: false, read_pct: 100, secs: Some(1), ..Default::default() }
    }

    // ---- TRIM percent: the span and the validation points ----

    #[test]
    fn the_trim_span_is_the_leading_share_rounded_down_to_4_kib() {
        assert_eq!(trim_span(8 << 20, 50), 4 << 20);
        assert_eq!(trim_span(8 << 20, 0), 0);
        assert_eq!(trim_span(8 << 20, 100), 8 << 20);
        assert_eq!(trim_span((1 << 20) + 100, 100), 1 << 20, "the unaligned tail is not trimmed");
        assert_eq!(trim_span(8192, 1), 0, "a share under one 4 KiB unit trims nothing");
    }

    /// The Windows answer is checked against the ranges named, without any OS call: 0 of 1 processed is a failed trim.
    #[test]
    fn a_partial_trim_answer_fails_the_row_and_a_full_one_passes() {
        assert!(check_trim_processed(1, Some(1)).is_ok());
        assert!(check_trim_processed(1, None).is_ok(), "Linux reports no range count");
        let zero = check_trim_processed(1, Some(0)).unwrap_err();
        assert!(zero.contains("processed 0 of 1"), "{zero}");
        assert!(check_trim_processed(2, Some(1)).is_err(), "a partial multi-range answer is refused too");
    }

    #[test]
    fn trim_percent_is_accepted_by_every_validation_point_up_to_100() {
        let o = base_opts();
        let ok = TestSpec { trim_pct: Some(50), trim_opt_in: Some(true), ..row("t") };
        assert!(check_knobs(&ok, &Tuning::default(), false).is_ok());
        assert!(validate_controls(&ok, &o).is_ok());
        let full = TestSpec { trim_pct: Some(100), trim_opt_in: Some(true), ..row("t") };
        assert!(validate_controls(&full, &o).is_ok());
        let bad = TestSpec { trim_pct: Some(101), ..row("t") };
        let e = check_knobs(&bad, &Tuning::default(), false).unwrap_err();
        assert!(e.contains("above 100") && e.contains("t"), "{e}");
    }

    // ---- TRIM percent: the OS call on a scratch file ----

    #[test]
    #[cfg_attr(windows, ignore = "TRIM command to the drive: run with --ignored, MAPIO_WINDOWS_TRIM_TEST=1 and MAPIO_TEST_DIR on R: or M: only")]
    fn trim_range_returns_what_the_os_reported_on_a_scratch_file() {
        let file = trim_scratch("sys");
        let (f, _id) = sys::create_new(&file, false, false).unwrap();
        sys::write_at(&f, &vec![0xABu8; 1 << 20], 0).unwrap();
        let call = sys::trim_range(&f, 0, 512 << 10).unwrap_or_else(|e| panic!("the OS refused TRIM on the scratch file: {e}"));
        assert!(!call.method.is_empty());
        #[cfg(windows)]
        assert_eq!(call.ranges_processed, Some(1), "FSCTL_FILE_LEVEL_TRIM reports one processed range");
        #[cfg(unix)]
        {
            assert_eq!(call.ranges_processed, None);
            assert_eq!(f.metadata().unwrap().len(), 1 << 20, "punch-hole with KEEP_SIZE keeps the file size");
            let mut head = vec![0xFFu8; 4096];
            std::os::unix::fs::FileExt::read_exact_at(&f, &mut head, 0).unwrap();
            assert!(head.iter().all(|&b| b == 0), "a punched range reads back as zeros");
        }
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    #[cfg_attr(windows, ignore = "TRIM command to the drive: run with --ignored, MAPIO_WINDOWS_TRIM_TEST=1 and MAPIO_TEST_DIR on R: or M: only")]
    fn a_row_with_trim_percent_trims_its_share_and_records_the_os_answer() {
        let file = trim_scratch("row");
        let stop = Arc::new(AtomicBool::new(false));
        let traffic = Arc::new(std::sync::Mutex::new(Traffic::default()));
        let size = 8u64 << 20;
        let base = base_opts();
        let id = prepare(&file, size, &base, 7, &stop, &traffic, &|_| {}).unwrap();
        let o = Opts { flush_timeout_s: None, ident: Some(id), ..base };
        let r = run_test(&file, size, 1, &TestSpec { trim_pct: Some(50), trim_opt_in: Some(true), ..row("trim50") }, &o, 1, &stop, &traffic, None, |_, _, _| {})
            .unwrap_or_else(|e| panic!("a row with TRIM percent must run: {e}"));
        let t = r.trim.clone().expect("the row records its trim");
        assert_eq!((t.pct, t.bytes_requested), (50, 4 << 20));
        assert!(!t.method.is_empty());
        #[cfg(unix)]
        {
            assert_eq!(std::fs::metadata(&file).unwrap().len(), size, "the file keeps its size");
            let mut head = vec![0xFFu8; 4096];
            let f = std::fs::File::open(&file).unwrap();
            std::os::unix::fs::FileExt::read_exact_at(&f, &mut head, 0).unwrap();
            assert!(head.iter().all(|&b| b == 0), "the trimmed share reads back as zeros");
        }
        #[cfg(windows)]
        assert_eq!(t.ranges_processed, Some(1));
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

    // ---- Preallocation mode ----

    #[test]
    fn the_preallocation_privilege_check_is_ok_on_linux_and_names_the_privilege_on_windows() {
        match prealloc_refusal(&Tuning { prealloc: true, ..Tuning::default() }) {
            None => {}
            Some(why) => {
                assert!(cfg!(windows) && why.contains("SeManageVolumePrivilege"), "{why}");
                eprintln!("NOTE: this process does not hold SeManageVolumePrivilege; preallocation is refused with: {why}");
            }
        }
        assert!(prealloc_refusal(&Tuning::default()).is_none(), "preallocation off never needs the privilege");
    }

    #[test]
    fn preallocation_mode_allocates_the_file_before_the_fill() {
        let file = scratch("prealloc");
        let stop = Arc::new(AtomicBool::new(false));
        let traffic = Arc::new(std::sync::Mutex::new(Traffic::default()));
        let size = 8u64 << 20;
        let o = Opts { flush_timeout_s: None, tuning: Tuning { prealloc: true, ..Tuning::default() }, ..base_opts() };
        match prepare(&file, size, &o, 42, &stop, &traffic, &|_| {}) {
            Ok(_) => {
                assert_eq!(std::fs::metadata(&file).unwrap().len(), size);
                #[cfg(unix)]
                assert!(std::fs::metadata(&file).unwrap().blocks() * 512 >= size, "fallocate allocates every block before the fill");
                #[cfg(windows)]
                {
                    let held = sys::enable_manage_volume_privilege().is_ok();
                    eprintln!("NOTE: SeManageVolumePrivilege held by this process: {held}");
                    assert!(held, "preallocation ran, so the privilege was held when it was checked");
                    let f = std::fs::File::open(&file).unwrap();
                    let vdl = sys::valid_data_length(&f).unwrap_or_else(|e| panic!("could not read the valid data length: {e}"));
                    assert_eq!(vdl, size, "SetFileValidData set the valid data length to the file size");
                }
            }
            Err(e) => {
                assert!(cfg!(windows) && e.contains("SeManageVolumePrivilege"), "only a missing Windows privilege may refuse preallocation: {e}");
                #[cfg(windows)]
                {
                    let held = sys::enable_manage_volume_privilege().is_ok();
                    eprintln!("NOTE: SeManageVolumePrivilege held by this process: {held}; preallocation refused: {e}");
                    assert!(!held, "the privilege is held, so preallocation must not be refused: {e}");
                }
            }
        }
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }
}
