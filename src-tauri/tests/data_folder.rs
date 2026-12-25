//! A started `mapio-bench` must keep its journals in the folder the tests give it. Needs no test drive: the run is refused.

mod common;

use std::collections::BTreeSet;
use std::path::Path;

fn journals(dir: &Path) -> BTreeSet<String> {
    std::fs::read_dir(dir).map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.ends_with(".jsonl")).collect()).unwrap_or_default()
}

#[test]
fn a_started_bench_keeps_its_journal_in_the_tests_folder() {
    #[cfg(unix)]
    if unsafe { libc::geteuid() } == 0 {
        eprintln!("SKIPPED: root always uses /var/lib/mapio");
        return;
    }
    let dir = common::data_home().join("com.eyesonflash.mapio").join("run-journals");
    let before = journals(&dir);
    let cfg = common::data_home().join(format!("refused-{}.json", std::process::id()));
    std::fs::create_dir_all(common::data_home()).unwrap();
    let test = serde_json::json!({"name": "r", "bs": 4096, "qd": 1, "threads": 1, "seq": false, "read_pct": 100, "secs": 1});
    std::fs::write(&cfg, serde_json::json!({"drive": "/nonexistent-mapio-journal", "size_mb": 16, "secs": 1, "label": "journal-folder", "tests": [test]}).to_string()).unwrap();
    let out = common::bench().arg("--config").arg(&cfg).output().expect("run mapio-bench");
    let _ = std::fs::remove_file(&cfg);
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "a missing drive is refused: {said}");
    let new: Vec<_> = journals(&dir).difference(&before).cloned().collect();
    assert_eq!(new.len(), 1, "one journal in {}: {new:?}; {said}", dir.display());
}

#[test]
fn every_test_starts_the_bench_through_the_shared_helper() {
    let needle = concat!("CARGO_BIN_EXE_", "mapio-bench");
    for e in std::fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests")).unwrap().flatten() {
        let p = e.path();
        if p.extension().is_some_and(|x| x == "rs") {
            assert!(!std::fs::read_to_string(&p).unwrap().contains(needle), "{} must use common::bench()", p.display());
        }
    }
}
