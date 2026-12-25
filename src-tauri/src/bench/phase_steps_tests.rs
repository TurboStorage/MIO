// Unit tests for the phase steps (`TestSpec::step_kind`: sprandom, trim, idle). Pure checks only: no file, no device.
// Every refusal below is decided before any open, lock or write, so these tests never reach a device.
use super::*;
use super::offsets::{spr_memory_bytes, spr_region_bytes, spr_regions_refusal, sprandom_refusal, SprandomState};
use super::result::{BenchRun, PhaseStepRecord, PlannedRow, TrimRecord};
use super::runner::{phase_journal_refusal, phase_params, phase_step_refusal, planned_rows, prepass_refusal, raw_run_writes, raw_sprandom_refusal, row_refusal, trim_makes_contents_unknown};
use super::spec::{phase_step_allowed_keys, step_kind_refusal, STEP_KINDS};
use super::trim_map::{earlier_rows_trimmed, flags_earlier_trims};
use super::trim_prealloc::{trim_os_answer, trim_share, trim_span};
use super::verify::VerifyMode;

fn step(name: &str, kind: &str) -> TestSpec {
    TestSpec { name: name.into(), step_kind: Some(kind.into()), ..Default::default() }
}

fn file_cfg(tests: Vec<TestSpec>) -> BenchConfig {
    BenchConfig { size_mb: 64, tests, ..Default::default() }
}

fn existing_cfg(tests: Vec<TestSpec>) -> BenchConfig {
    BenchConfig {
        size_mb: 64,
        target: Some(BenchTarget::ExistingFile { path: "C:/data/existing.bin".into(), contents_known_valid: false }),
        tests,
        ..Default::default()
    }
}

fn first_write_reason_of(tests: &[TestSpec]) -> Option<String> {
    super::existing::first_write_reason(tests, false, false)
}

#[test]
fn step_helpers_name_exactly_one_kind_each() {
    let w = TestSpec { name: "w".into(), ..Default::default() };
    assert!(w.is_workload() && !w.is_phase_step());
    assert_eq!(w.kind(), "workload");
    let s = step("s", "sprandom");
    assert!(s.is_sprandom() && s.is_phase_step() && !s.is_workload() && !s.is_trim_step() && !s.is_idle_step());
    let t = step("t", "trim");
    assert!(t.is_trim_step() && t.is_phase_step() && !t.is_sprandom());
    let i = step("i", "idle");
    assert!(i.is_idle_step() && i.is_phase_step() && !i.is_trim_step());
}

#[test]
fn unknown_step_kind_is_refused_and_never_read_as_workload() {
    let bad = step("x", "sprandon");
    assert!(row_refusal(&bad, &file_cfg(vec![bad.clone()]), false).is_some_and(|m| m.contains("unknown step kind")));
    assert!(phase_step_refusal(&bad, &file_cfg(vec![]), false).is_some(), "the phase backstop refuses an unknown kind too");
    assert!(step_kind_refusal(&step("x", "workload")).is_none());
    assert!(step_kind_refusal(&TestSpec::default()).is_none(), "absent step_kind is an ordinary row");
    assert_eq!(STEP_KINDS, ["workload", "sprandom", "trim", "idle"]);
}

#[test]
fn legacy_test_spec_without_step_kind_is_a_workload_and_unchanged() {
    let old: TestSpec = serde_json::from_str(r#"{"name":"old","bs":4096,"qd":1,"threads":1,"seq":true,"read_pct":100}"#).unwrap();
    assert!(old.is_workload() && old.kind() == "workload");
    assert!(step_kind_refusal(&old).is_none());
    assert!(row_refusal(&old, &file_cfg(vec![old.clone()]), false).is_none(), "a legacy row passes the same checks as before");
    let json = serde_json::to_string(&old).unwrap();
    assert!(!json.contains("step_kind") && !json.contains("spr_"), "no new step keys on a legacy row (delay_s serializes as null, as it did before)");
    assert!(!raw_run_writes(&file_cfg(vec![old.clone()])), "a read-only legacy row is not a write run");
}

#[test]
fn step_fields_round_trip() {
    let json = r#"{"name":"pre","bs":0,"qd":1,"seq":false,"read_pct":0,"step_kind":"sprandom","spr_op":0.2,"spr_num_regions":50,"spr_cache_mb":0}"#;
    let t: TestSpec = serde_json::from_str(json).unwrap();
    assert!(t.is_sprandom());
    assert_eq!((t.spr_op, t.spr_num_regions, t.spr_cache_mb), (Some(0.2), Some(50), Some(0)));
    let back = serde_json::to_string(&t).unwrap();
    assert!(back.contains(r#""step_kind":"sprandom""#), "serde name is the lower-case kind");
}

#[test]
fn spr_keys_on_a_row_that_is_not_a_sprandom_step_are_refused() {
    let workload = TestSpec { name: "w".into(), spr_cache_mb: Some(4), ..Default::default() };
    assert!(step_kind_refusal(&workload).is_some_and(|m| m.contains("only read on a sprandom step")));
    assert!(row_refusal(&workload, &file_cfg(vec![workload.clone()]), false).is_some(), "a workload row with spr_* is refused before any I/O");
    assert!(step_kind_refusal(&TestSpec { spr_op: Some(0.2), ..step("t", "trim") }).is_some());
    assert!(step_kind_refusal(&TestSpec { spr_num_regions: Some(5), ..step("i", "idle") }).is_some());
    assert!(step_kind_refusal(&TestSpec { spr_op: Some(0.2), ..step("s", "sprandom") }).is_none());
}

#[test]
fn sprandom_cache_equal_to_one_region_is_accepted_and_one_mib_more_is_refused() {
    // 64 MiB at OP 0.5 is 96 MiB physical; 4 regions give 24 MiB each (exact, so the boundary is exact).
    let logical = 64u64 << 20;
    assert_eq!(spr_region_bytes(logical, 0.5, 4), 24 << 20);
    assert!(sprandom_refusal(logical, 0.5, 4, 24, None).is_none(), "cache equal to one region is accepted");
    assert!(sprandom_refusal(logical, 0.5, 4, 25, None).is_some_and(|m| m.contains("must not exceed one region")), "+1 MiB is refused");
    assert!(SprandomState::new(logical, 4096, 0.5, 4, 24 << 20, 1).is_ok(), "the engine agrees at equal");
    assert!(SprandomState::new(logical, 4096, 0.5, 4, (24 << 20) + 1, 1).is_err(), "the engine refuses one byte more");
}

#[test]
fn sprandom_cache_is_checked_for_a_file_step_before_any_write() {
    let s = |cache: u64| TestSpec { spr_op: Some(0.5), spr_num_regions: Some(4), spr_cache_mb: Some(cache), ..step("pre", "sprandom") };
    let cfg = file_cfg(vec![]);
    // The file step's size is cfg.size_mb (64 MiB): the same boundary as above.
    assert!(phase_step_refusal(&s(24), &cfg, false).is_none());
    assert!(phase_step_refusal(&s(25), &cfg, false).is_some_and(|m| m.contains("must not exceed one region")));
}

#[test]
fn sprandom_cache_is_checked_for_a_raw_step_from_the_disk_size_before_the_lock() {
    // A raw range of 64 MiB: the disk is that plus the two 1 MiB edge reserves.
    let s = |cache: u64| TestSpec { spr_op: Some(0.5), spr_num_regions: Some(4), spr_cache_mb: Some(cache), ..step("pre", "sprandom") };
    let disk = (64u64 + 2) << 20;
    assert!(raw_sprandom_refusal(&file_cfg(vec![s(24)]), disk, 512).is_none());
    assert!(raw_sprandom_refusal(&file_cfg(vec![s(25)]), disk, 512).is_some_and(|m| m.contains("must not exceed one region")));
}

#[test]
fn sprandom_regions_have_no_fixed_ceiling_only_the_range_units_bound_them() {
    assert!(spr_regions_refusal(1).is_none());
    assert!(spr_regions_refusal(u32::MAX).is_none(), "no fixed region ceiling");
    assert!(spr_regions_refusal(0).is_some());
    // A file step with more regions than the 64 MiB range has 4 KiB units is refused by the units check, not a ceiling.
    let huge = TestSpec { spr_num_regions: Some(u32::MAX), ..step("pre", "sprandom") };
    assert!(phase_step_refusal(&huge, &file_cfg(vec![]), false).is_some_and(|m| m.contains("4 KiB units")), "a file step with u32::MAX regions exceeds the range's units");
    // More regions than 4 KiB units of the range: 8 KiB at OP 0.15 is 2 units.
    assert!(sprandom_refusal(8192, 0.15, 4, 0, None).is_some_and(|m| m.contains("4 KiB units")));
    // 20,000 regions on 1 TiB: built in linear time, accepted.
    assert!(sprandom_refusal(1u64 << 40, 0.15, 20_000, 0, None).is_none());
    let t = std::time::Instant::now();
    assert_eq!(SprandomState::compute_validity_dist(1_000_000, 0.15).len(), 1_000_000);
    assert!(t.elapsed().as_secs() < 30, "a million regions build in linear time");
}

#[test]
fn sprandom_step_on_an_existing_file_is_refused_even_with_read_share_100() {
    let s = TestSpec { read_pct: 100, ..step("pre", "sprandom") };
    assert!(row_refusal(&s, &existing_cfg(vec![s.clone()]), false).is_some_and(|m| m.contains("existing file")));
    assert!(first_write_reason_of(std::slice::from_ref(&s)).is_some_and(|m| m.contains("SPRandom")), "read share 100 does not hide the write");
}

#[test]
fn sprandom_step_is_refused_under_verify_and_outside_the_op_range() {
    let s = step("pre", "sprandom");
    let verified = BenchConfig { size_mb: 64, verify: VerifyMode::OnRead, tests: vec![s.clone()], ..Default::default() };
    assert!(row_refusal(&s, &verified, false).is_some(), "verify refuses a SPRandom step");
    let base = file_cfg(vec![s.clone()]);
    for op in [0.0, 1.0, f64::NAN] {
        let t = TestSpec { spr_op: Some(op), ..s.clone() };
        assert!(row_refusal(&t, &base, false).is_some(), "OP {op} is refused, not clamped");
    }
    assert!(row_refusal(&TestSpec { spr_op: Some(0.15), ..s.clone() }, &base, false).is_none());
    assert!(row_refusal(&TestSpec { spr_num_regions: Some(0), ..s.clone() }, &base, false).is_some());
}

#[test]
fn sprandom_step_and_run_level_sprandom_are_refused_together() {
    let cfg = BenchConfig { size_mb: 64, sprandom: true, tests: vec![step("pre", "sprandom")], ..Default::default() };
    assert!(prepass_refusal(&cfg, false, "C:").is_some_and(|m| m.contains("both precondition")));
}

#[test]
fn sprandom_step_is_refused_on_an_external_engine() {
    let e = super::engines::for_os(super::engines::current_os())
        .find(|e| matches!(e.kind, super::engines::Kind::External { .. }))
        .expect("an external engine is registered for this OS");
    for k in ["sprandom", "trim", "idle"] {
        assert!(super::engines::check_row(e, &step("p", k), "random", false, false).is_err(), "{k} step on an external engine");
    }
    // unbuffered is set, so no other clause (buffered I/O) can decide: only the SPRandom clause may refuse this run.
    let cfg = BenchConfig { unbuffered: true, ..file_cfg(vec![step("p", "sprandom")]) };
    assert!(super::engines::check_run(e, &cfg).is_err_and(|m| m.contains("SPRandom")), "the SPRandom clause decides");
}

#[test]
fn idle_step_duration_is_delay_s_of_any_length_on_a_file_or_a_raw_target() {
    let golden: TestSpec = serde_json::from_str(r#"{"name":"gap","step_kind":"idle","delay_s":30,"bs":0,"qd":1,"seq":true,"read_pct":0}"#).unwrap();
    assert!(golden.is_idle_step());
    assert_eq!(golden.delay_s, Some(30));
    let cfg = file_cfg(vec![]);
    let mut i = step("gap", "idle");
    assert!(phase_step_refusal(&i, &cfg, false).is_some(), "no delay_s is refused");
    i.delay_s = Some(0);
    assert!(phase_step_refusal(&i, &cfg, false).is_some(), "zero seconds is refused");
    i.delay_s = Some(1);
    assert!(phase_step_refusal(&i, &cfg, false).is_none(), "one second is accepted");
    i.delay_s = Some(31_536_000);
    assert!(phase_step_refusal(&i, &cfg, false).is_none(), "a 365-day idle on a file target is accepted (no ceiling)");
    // No cap on a raw idle: the typed-serial gate is the control, and the user decides how long the disk is held.
    i.delay_s = Some(3_601);
    assert!(phase_step_refusal(&i, &cfg, true).is_none(), "an hour and one second on a raw target is accepted");
    i.delay_s = Some(31_536_000);
    assert!(phase_step_refusal(&i, &cfg, true).is_none(), "a 365-day raw idle is accepted; the gate is the control");
    let secs_only = TestSpec { delay_s: None, secs: Some(5), ..step("gap", "idle") };
    assert!(phase_step_refusal(&secs_only, &cfg, false).is_some_and(|m| m.contains("delay_s")), "secs is not the idle duration; the message names delay_s");
    assert!(step_kind_refusal(&secs_only).is_some_and(|m| m.contains("delay_s")), "the key allowlist names delay_s too");
    i.delay_s = Some(5);
    assert!(row_refusal(&i, &cfg, false).is_none(), "bs 0 is fine: the I/O row checks do not run for an idle step");
}

#[test]
fn idle_and_trim_rows_never_count_as_writes_or_reads() {
    let idle = TestSpec { read_pct: 0, delay_s: Some(5), ..step("gap", "idle") };
    assert!(first_write_reason_of(std::slice::from_ref(&idle)).is_none(), "an idle row on an existing file is not a write");
    assert!(row_refusal(&idle, &existing_cfg(vec![idle.clone()]), false).is_none());
    assert!(!raw_run_writes(&file_cfg(vec![idle.clone()])), "an idle-only raw run is not a write run");
    let trim = TestSpec { read_pct: 0, trim_pct: Some(50), trim_opt_in: Some(true), ..step("trim", "trim") };
    assert!(!raw_run_writes(&file_cfg(vec![trim.clone()])), "a trim step's read share does not make the run a write run");
    let sprandom = TestSpec { read_pct: 100, ..step("pre", "sprandom") };
    assert!(raw_run_writes(&file_cfg(vec![sprandom])), "a SPRandom step is a write whatever its read share");
    assert!(raw_run_writes(&file_cfg(vec![TestSpec { read_pct: 0, ..Default::default() }])), "a workload write row still writes");
}

#[test]
fn trim_step_follows_the_safety_gates() {
    let ok = TestSpec { trim_pct: Some(50), trim_opt_in: Some(true), ..step("trim", "trim") };
    let cfg = file_cfg(vec![ok.clone()]);
    assert!(row_refusal(&ok, &cfg, false).is_none(), "an opted-in file trim runs");
    assert!(row_refusal(&ok, &cfg, true).is_some_and(|m| m.contains("test file")), "a raw device is never trimmed");
    assert!(row_refusal(&TestSpec { trim_opt_in: None, ..ok.clone() }, &cfg, false).is_some_and(|m| m.contains("opt-in")));
    assert!(row_refusal(&TestSpec { trim_opt_in: Some(false), ..ok.clone() }, &cfg, false).is_some());
    assert!(row_refusal(&TestSpec { trim_pct: Some(0), ..ok.clone() }, &cfg, false).is_some(), "0% is not a trim");
    assert!(row_refusal(&TestSpec { trim_pct: Some(101), ..ok.clone() }, &cfg, false).is_some());
    let verified = BenchConfig { size_mb: 64, verify: VerifyMode::OnRead, tests: vec![ok.clone()], ..Default::default() };
    assert!(row_refusal(&ok, &verified, false).is_some(), "verify refuses a trim step");
    assert!(row_refusal(&ok, &existing_cfg(vec![ok.clone()]), false).is_some(), "an existing file is never trimmed");
    assert!(first_write_reason_of(std::slice::from_ref(&ok)).is_some_and(|m| m.contains("TRIM")));
}

#[test]
fn trim_share_refuses_a_physical_target_before_any_open() {
    let o = Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, unbuffered: false, write_through: false, pattern: "random".into(), ident: None, physical: Some((1, "SERIAL".into())), raw_edge: 0, volumes_checked: false, error_log: None, existing: false, affinity: Affinity::None, affinity_start: 0, affinity_list: Vec::new(), topology: None, per_entry_stamp: false, sync_q1: false, tuning: Tuning::default(), buffers: BufPlan::default() };
    let err = trim_share(std::path::Path::new("unused-test-name.bin"), 1 << 20, 50, &o, false).err().unwrap_or_default();
    assert!(err.contains("test file"), "explicit refusal, not the identity check: {err}");
}

#[test]
fn a_trim_step_marks_later_read_rows_and_the_file_contents_unknown() {
    let read = TestSpec { name: "r".into(), bs: 4096, qd: 1, read_pct: 100, ..Default::default() };
    let tests = vec![step("trim", "trim"), read.clone(), TestSpec { read_pct: 0, ..read.clone() }];
    assert!(flags_earlier_trims(&tests, 1), "a read row after a TRIM step is flagged");
    assert!(!flags_earlier_trims(&tests, 2), "a write-only row reads nothing, so it is not flagged");
    assert!(!flags_earlier_trims(&tests, 0), "the TRIM step itself is not flagged by itself");
    let before = vec![read.clone(), step("trim", "trim")];
    assert!(!flags_earlier_trims(&before, 0), "a read row before the TRIM step is not flagged");
    assert!(earlier_rows_trimmed(&tests, 1), "the existing row predicate also sees the step");
    assert!(trim_makes_contents_unknown(&tests));
}

#[test]
fn trim_answer_is_the_os_reply_and_never_says_trimmed() {
    let rec = TrimRecord { pct: 50, bytes_requested: 4096, method: "FSCTL_FILE_LEVEL_TRIM".into(), ranges_processed: Some(1), idle_wait: None };
    let text = trim_os_answer(&rec);
    assert!(text.starts_with("TRIM sent, OS returned FSCTL_FILE_LEVEL_TRIM"), "{text}");
    assert!(!text.to_lowercase().contains("trimmed"));
}

#[test]
fn a_zero_byte_trim_share_says_no_trim_was_sent() {
    // trim_share returns 0 bytes and method "none: ..." when the share rounds to no whole 4 KiB unit (offsets are not touched).
    let none = TrimRecord { pct: 1, bytes_requested: 0, method: "none: the share rounds to no whole 4 KiB unit".into(), ranges_processed: None, idle_wait: None };
    let text = trim_os_answer(&none);
    assert!(text.starts_with("no TRIM sent"), "{text}");
    assert!(!text.contains("OS returned"), "no OS answer exists for a share that sent nothing: {text}");
    assert_eq!(trim_span(4096, 1), 0, "1% of one 4 KiB unit is no whole unit, so the share is zero bytes");
}

#[test]
fn phase_steps_are_in_the_run_record_and_legacy_records_are_unchanged() {
    assert_eq!(phase_params(&TestSpec { delay_s: Some(30), ..step("gap", "idle") }), "delay_s=30");
    assert_eq!(phase_params(&TestSpec { trim_pct: Some(50), ..step("t", "trim") }), "trim_pct=50");
    let trim = PhaseStepRecord { index: 2, kind: "trim".into(), name: "t".into(), params: "trim_pct=50".into(), trim_answer: Some("TRIM sent, OS returned X".into()), outcome: "completed".into(), ..Default::default() };
    let plain = serde_json::to_value(BenchRun::default()).unwrap();
    assert!(plain.get("phase_steps").is_none() && plain.get("row_plan").is_none(), "no new keys on a run without steps");
    let with = serde_json::to_value(BenchRun { phase_steps: vec![trim.clone()], ..BenchRun::default() }).unwrap();
    assert_eq!(with["phase_steps"][0]["kind"], "trim");
    assert_eq!(with["phase_steps"][0]["index"], 2);
    let back: BenchRun = serde_json::from_value(plain).unwrap();
    assert!(back.phase_steps.is_empty(), "an old record without the field loads");
    let round: PhaseStepRecord = serde_json::from_value(serde_json::to_value(&trim).unwrap()).unwrap();
    assert_eq!(round, trim);
}

#[test]
fn raw_sprandom_region_count_is_checked_before_the_lock() {
    let disk = (64u64 + 2) << 20;
    let s = TestSpec { spr_num_regions: Some(u32::MAX), ..step("pre", "sprandom") };
    assert!(raw_sprandom_refusal(&file_cfg(vec![s]), disk, 512).is_some_and(|m| m.contains("4 KiB units")));
    let legacy = BenchConfig { size_mb: 64, sprandom: true, spr_num_regions: Some(0), ..Default::default() };
    assert!(raw_sprandom_refusal(&legacy, disk, 512).is_some());
    assert!(raw_sprandom_refusal(&file_cfg(vec![step("trim", "trim")]), disk, 512).is_none(), "no SPRandom step, nothing to check here");
}

#[test]
fn delay_s_is_refused_on_a_sprandom_or_trim_step_before_any_wait_or_lock() {
    // Refused in the prepass (row_refusal) on both targets, so a raw disk is never locked or waited on for a pause a step cannot take.
    let sp = TestSpec { delay_s: Some(5), spr_op: Some(0.2), ..step("pre", "sprandom") };
    let tr = TestSpec { delay_s: Some(5), trim_pct: Some(50), trim_opt_in: Some(true), ..step("trim", "trim") };
    for t in [sp, tr] {
        let cfg = file_cfg(vec![t.clone()]);
        assert!(row_refusal(&t, &cfg, false).is_some_and(|m| m.contains("delay_s")), "{}: file target", t.name);
        assert!(row_refusal(&t, &cfg, true).is_some_and(|m| m.contains("delay_s")), "{}: raw target", t.name);
        assert!(phase_step_refusal(&t, &cfg, true).is_some_and(|m| m.contains("delay_s")), "{}: the phase backstop names delay_s", t.name);
    }
}

#[test]
fn a_raw_workload_rows_delay_s_has_no_ceiling_before_the_lock() {
    // No hour (or other) ceiling on a workload row's pre-test pause, on a raw target or a file.
    let row = |d: u64| TestSpec { name: "w".into(), bs: 4096, qd: 1, threads: 1, seq: true, read_pct: 100, delay_s: Some(d), ..Default::default() };
    let cfg = BenchConfig { size_mb: 64, unbuffered: true, ..Default::default() };
    assert!(row_refusal(&row(3_600), &cfg, true).is_none(), "an hour before a raw workload row is accepted");
    assert!(row_refusal(&row(3_601), &cfg, true).is_none_or(|m| !m.contains("delay_s")), "an hour and a second on a raw target is not refused for its length");
    assert!(row_refusal(&row(31_536_000), &cfg, true).is_none_or(|m| !m.contains("delay_s")), "a year on a raw target is not refused for its length");
    assert!(row_refusal(&row(3_601), &cfg, false).is_none(), "a file target has no delay ceiling either");
}

#[test]
fn a_phase_step_takes_only_the_keys_of_its_kind() {
    // The allowlist (spec.rs `phase_step_allowed_keys`): idle delay_s; trim trim_pct; sprandom spr_op, spr_num_regions, spr_cache_mb.
    assert_eq!(phase_step_allowed_keys("idle"), &["delay_s"]);
    assert_eq!(phase_step_allowed_keys("trim"), &["trim_pct"]);
    assert_eq!(phase_step_allowed_keys("sprandom"), &["spr_op", "spr_num_regions", "spr_cache_mb"]);
    for (what, t) in [
        ("trim_pct", TestSpec { trim_pct: Some(50), ..step("i", "idle") }),
        ("trim_mix_pct", TestSpec { trim_mix_pct: Some(10), ..step("i", "idle") }),
        ("bs", TestSpec { bs: 4096, ..step("i", "idle") }),
        ("latency_target_us", TestSpec { latency_target_us: Some(100), ..step("i", "idle") }),
        ("ramp", TestSpec { ramp: Some(5), ..step("i", "idle") }),
        ("rate_iops", TestSpec { rate_iops: Some(100), ..step("i", "idle") }),
    ] {
        let t = TestSpec { delay_s: Some(5), ..t };
        assert!(step_kind_refusal(&t).is_some_and(|m| m.contains(what)), "idle refuses {what}");
    }
    assert!(step_kind_refusal(&TestSpec { trim_mix_pct: Some(10), ..step("t", "trim") }).is_some_and(|m| m.contains("trim_mix_pct")));
    assert!(step_kind_refusal(&TestSpec { bs: 4096, trim_pct: Some(50), ..step("t", "trim") }).is_some_and(|m| m.contains("bs")), "bs is workload-only");
    assert!(step_kind_refusal(&TestSpec { rate_iops: Some(100), trim_pct: Some(50), ..step("t", "trim") }).is_some_and(|m| m.contains("rate_iops")), "workload-only keys are refused on a trim step");
    assert!(step_kind_refusal(&TestSpec { trim_pct: Some(50), ..step("t", "trim") }).is_none(), "trim_pct is the trim step's own key");
    assert!(step_kind_refusal(&TestSpec { trim_pct: Some(50), ..step("s", "sprandom") }).is_some_and(|m| m.contains("trim_pct")));
    assert!(step_kind_refusal(&TestSpec { trim_mix_pct: Some(10), spr_op: Some(0.2), ..step("s", "sprandom") }).is_some_and(|m| m.contains("trim_mix_pct")));
    assert!(step_kind_refusal(&TestSpec { bs: 4096, spr_op: Some(0.2), ..step("s", "sprandom") }).is_some_and(|m| m.contains("bs")), "the precondition's block size is fixed at 4 KiB, so bs is not read");
    assert!(step_kind_refusal(&TestSpec { spr_op: Some(0.2), ..step("s", "sprandom") }).is_none());
    // trim_opt_in and the required shape keys are allowed on every kind.
    for kind in ["idle", "trim", "sprandom"] {
        let shaped = TestSpec { qd: 1, threads: 1, seq: true, read_pct: 0, trim_opt_in: Some(true), ..step("x", kind) };
        assert!(step_kind_refusal(&shaped).is_none(), "{kind}: opt-in and shape keys are not refused");
    }
    assert!(step_kind_refusal(&TestSpec { rate_iops: Some(100), ..Default::default() }).is_none(), "a workload row is never judged by the allowlist");
}

#[test]
fn a_read_row_after_a_trim_pct_row_is_flagged_without_a_trim_mix() {
    // The trim_pct row deallocates the leading share before its pass; the later pure-read
    // row has no trimmed-block map, so its reads of that share must carry the flag.
    let trim_row = TestSpec { name: "w".into(), bs: 4096, qd: 1, read_pct: 0, trim_pct: Some(50), trim_opt_in: Some(true), ..Default::default() };
    let read_row = TestSpec { name: "r".into(), bs: 4096, qd: 1, read_pct: 100, ..Default::default() };
    let rows = vec![trim_row.clone(), read_row.clone()];
    assert!(flags_earlier_trims(&rows, 1), "the read row after a TRIM percent row is flagged");
    assert!(!flags_earlier_trims(&rows, 0), "the first row has nothing before it");
    assert!(!flags_earlier_trims(&[trim_row, TestSpec { read_pct: 0, ..read_row.clone() }], 1), "a write-only row reads nothing, so it is not flagged");
    assert!(flags_earlier_trims(&[step("trim", "trim"), read_row.clone()], 1), "a TRIM step before a read row is flagged");
    assert!(!flags_earlier_trims(&[read_row, step("trim", "trim")], 0), "a read row before the TRIM step is not flagged");
}

#[test]
fn a_destructive_phase_step_is_refused_while_the_journal_has_a_fault() {
    // No sprandom or trim step starts without a durable journal; idle steps and rows keep their behaviour.
    let sp = TestSpec { spr_op: Some(0.2), ..step("pre", "sprandom") };
    let tr = TestSpec { trim_pct: Some(50), trim_opt_in: Some(true), ..step("trim", "trim") };
    let gap = TestSpec { delay_s: Some(5), ..step("gap", "idle") };
    let w = TestSpec { name: "w".into(), bs: 4096, qd: 1, read_pct: 100, ..Default::default() };
    for t in [&sp, &tr] {
        assert!(phase_journal_refusal(t, Some("sync run journal: disk full")).is_some_and(|m| m.contains("not durable") && m.contains("did not run")), "{} is refused on a journal fault", t.name);
        assert!(phase_journal_refusal(t, None).is_none(), "{} runs with a durable journal", t.name);
    }
    assert!(phase_journal_refusal(&gap, Some("sync run journal: disk full")).is_none(), "an idle step keeps its behaviour");
    assert!(phase_journal_refusal(&w, Some("sync run journal: disk full")).is_none(), "a workload row keeps its behaviour");
    // The run-start check (before any raw lock) scans the planned rows with the same policy.
    let rows = [w.clone(), gap.clone(), tr.clone()];
    assert!(rows.iter().find_map(|t| phase_journal_refusal(t, Some("no journal"))).is_some_and(|m| m.contains("trim")), "a planned trim step refuses the run before any lock");
    assert!(rows.iter().find_map(|t| phase_journal_refusal(t, None)).is_none(), "no journal fault, nothing refused at run start");
}

#[test]
fn planned_rows_are_empty_without_a_phase_step_and_ordered_with_one() {
    // The journal's Started record and the run record carry the same plan (legacy runs carry none).
    let w = TestSpec { name: "w".into(), ..Default::default() };
    assert!(planned_rows(std::slice::from_ref(&w)).is_empty(), "a run without a step keeps no plan");
    let plan = planned_rows(&[step("pre", "sprandom"), w]);
    assert_eq!(plan, vec![
        PlannedRow { index: 0, name: "pre".into(), step_kind: "sprandom".into() },
        PlannedRow { index: 1, name: "w".into(), step_kind: "workload".into() },
    ]);
}

#[test]
fn sprandom_memory_is_checked_against_free_memory_not_a_fixed_cap() {
    let one_tib = 1u64 << 40;
    // 1 TiB with 1 region needs about 4.8 GiB worst case: refused when 4 GiB is free, accepted when 8 GiB is free.
    assert!(sprandom_refusal(one_tib, 0.15, 1, 0, Some(4 << 30)).is_some_and(|m| m.contains("MiB free")), "does not fit the free memory");
    assert!(sprandom_refusal(one_tib, 0.15, 1, 0, Some(8 << 30)).is_none(), "fits the free memory: no fixed cap refuses it");
    assert!(sprandom_refusal(one_tib, 0.15, 1, 0, None).is_none(), "free memory unknown: not checked");
    assert!(SprandomState::new(one_tib, 4096, 0.15, 1, 0, 1).is_ok(), "the engine holds no cap of its own (memory is allocated as the pass runs)");
    assert!(spr_memory_bytes(one_tib, 4096, 1) > 4 << 30);
}

// Burst-run guards: pure checks, no file and no device.

#[test]
fn trim_file_refusal_refuses_existing_files_verify_runs_and_the_system_volume() {
    use super::trim_prealloc::trim_file_refusal_with;
    use std::path::Path;
    const SYS: &str = r"\\?\Volume{aaaa}\";
    const OTHER: &str = r"\\?\Volume{bbbb}\";
    let on_other = |_: &Path| Some(OTHER.to_string());
    let on_system = |_: &Path| Some(SYS.to_string());
    let unknown = |_: &Path| None;
    let test_file = Path::new(r"E:\mapio-tests\mapio-bench.tmp");
    assert!(trim_file_refusal_with(test_file, true, false, true, &on_other, Some(SYS)).is_some_and(|m| m.contains("existing file")), "an existing file is never trimmed");
    assert!(trim_file_refusal_with(test_file, false, true, true, &on_other, Some(SYS)).is_some_and(|m| m.contains("verification")), "verify runs are never trimmed");
    assert!(trim_file_refusal_with(test_file, false, false, true, &on_other, Some(SYS)).is_none(), "a created file on another volume is allowed");
    // The volume decides, not the drive letter: a file typed on E: that sits on the system volume (a mount point) is refused,
    // and a path typed as C: that is on another volume is not blamed on the letter.
    assert!(trim_file_refusal_with(test_file, false, false, true, &on_system, Some(SYS)).is_some_and(|m| m.contains("system volume")), "a mount point onto the system volume is refused");
    assert!(trim_file_refusal_with(Path::new(r"C:\mnt\disk2\x.tmp"), false, false, true, &on_other, Some(SYS)).is_none());
    assert!(trim_file_refusal_with(test_file, false, false, true, &on_system, Some(&SYS.to_lowercase())).is_some(), "volume names compare without case");
    // Fail closed: a volume that cannot be named is refused, on either side.
    assert!(trim_file_refusal_with(test_file, false, false, true, &unknown, Some(SYS)).is_some_and(|m| m.contains("could not be identified")));
    assert!(trim_file_refusal_with(test_file, false, false, true, &on_other, None).is_some_and(|m| m.contains("could not be identified")));
    // UNC, \\?\ and device forms are refused before any volume lookup, Windows only.
    for bad in [r"\\server\share\x.tmp", r"\\?\C:\x.tmp", r"\\?\Volume{bbbb}\x.tmp", r"\\.\PhysicalDrive1", "//server/share/x.tmp"] {
        assert!(trim_file_refusal_with(Path::new(bad), false, false, true, &on_other, Some(SYS)).is_some_and(|m| m.contains("UNC")), "{bad}");
    }
    assert!(trim_file_refusal_with(Path::new(r"\\server\share\x.tmp"), false, false, false, &on_other, Some(SYS)).is_none(), "the form rule is Windows only");
}

/// The real lookups: the Windows folder is on the system volume, so a file there is refused; the test folder (another
/// disk) is not the system volume. Reads the volume tables only.
#[cfg(windows)]
#[test]
fn trim_refuses_a_file_in_the_windows_folder_whatever_the_system_drive_variable_says() {
    use super::sysvol::{system_drive, windows_directory};
    use super::trim_prealloc::trim_file_refusal;
    let win = windows_directory().expect("GetWindowsDirectory answers");
    let file = win.join("mapio-bench.tmp");
    assert!(trim_file_refusal(&file, false, false).is_some_and(|m| m.contains("system volume")), "{}", file.display());
    assert_eq!(system_drive().len(), 2, "system_drive is `X:`");
    assert!(system_drive().ends_with(':'));
}

#[cfg(unix)]
#[test]
fn trim_refuses_a_file_on_the_root_filesystem() {
    use super::trim_prealloc::trim_file_refusal;
    assert!(trim_file_refusal(std::path::Path::new("/mapio-bench.tmp"), false, false).is_some_and(|m| m.contains("system volume")), "a file in / is on the root filesystem");
}

#[test]
fn burst_run_with_a_sweep_is_refused_and_a_plain_burst_run_is_not() {
    use super::runner::burst_sweep_refusal;
    use super::sweep::{SweepAxis, SweepPlan};
    let plan = SweepPlan::List { axis: SweepAxis::Qd, values: vec![1, 2] };
    let burst_sweep = BenchConfig { burst_protocol: true, sweep: Some(plan.clone()), ..Default::default() };
    assert!(burst_sweep_refusal(&burst_sweep).is_some_and(|m| m.contains("cannot have a sweep")), "a burst run with a sweep is refused");
    let sweep_only = BenchConfig { burst_protocol: false, sweep: Some(plan), ..Default::default() };
    assert!(burst_sweep_refusal(&sweep_only).is_none(), "a sweep without the burst protocol is unchanged");
    assert!(burst_sweep_refusal(&BenchConfig { burst_protocol: true, ..Default::default() }).is_none());
}

#[test]
fn a_run_that_is_not_a_drive_map_is_never_split_or_refused_for_its_write_time() {
    // Ten write rows of 15 planned seconds each: far over 60 s of writing. Only the drive map schedules recovery idles; any other
    // run keeps its rows in order, with nothing inserted and nothing refused.
    let w = TestSpec { name: "w".into(), bs: 4096, qd: 1, read_pct: 0, ramp: Some(2), secs: Some(5), ..Default::default() };
    let cfg = BenchConfig { burst_protocol: true, size_mb: 64, secs: 5, repeat: 3, gap_ms: 0, ..Default::default() };
    let mut rows = vec![w; 10];
    let (passes, _, _) = super::runner::burst_plan_rows(&mut rows, &cfg, 64 << 20, None, false).expect("planned");
    assert_eq!((rows.len(), passes), (10, 3));
    assert!(rows.iter().all(|t| !t.is_phase_step()));
}

#[test]
fn a_drive_map_run_gets_a_recovery_by_write_time_with_only_the_operators_opt_in() {
    let w = |n: &str, qd: u32| TestSpec { name: n.into(), bs: 4096, qd, read_pct: 0, ..Default::default() };
    // 15 planned write seconds a row (ramp cap 10 + window 5), one pass: after four rows the tally is 60 s, so a recovery goes in
    // before the fifth.
    let cfg = BenchConfig { burst_protocol: true, method: Some(super::method::DRIVE_MAP_ID.into()), size_mb: 64, secs: 5, repeat: 1, ..Default::default() };
    let mut rows: Vec<TestSpec> = (1..=5).map(|q| w("w", q)).collect();
    let mut no_opt = rows.clone();
    super::runner::burst_plan_rows(&mut no_opt, &BenchConfig { drive_map_trim_opt_in: false, ..cfg.clone() }, 64 << 20, None, false).expect_err("the recovery TRIM has no operator opt-in, so the row check refuses it before any I/O");
    let opt = BenchConfig { drive_map_trim_opt_in: true, ..cfg.clone() };
    super::runner::burst_plan_rows(&mut rows, &opt, 64 << 20, None, false).expect("planned");
    assert_eq!(rows.len(), 5 + 2, "one recovery (idle + TRIM) before the fifth write row");
    assert_eq!(rows[4].step_kind.as_deref(), Some("idle"));
    assert_eq!(rows[4].delay_s, Some(30), "the idle is the setting");
    assert_eq!(rows[5].trim_opt_in, Some(true), "the operator's opt-in is carried onto the row");
    // The time limit and the idle are settings.
    let custom = BenchConfig { burst_settings: super::burst_protocol::BurstSettings { recovery_after_write_secs: 30, recovery_idle_s: 90, ..Default::default() }, ..opt };
    let mut rows: Vec<TestSpec> = (1..=5).map(|q| w("w", q)).collect();
    super::runner::burst_plan_rows(&mut rows, &custom, 64 << 20, None, false).expect("planned");
    assert_eq!(rows.iter().filter(|t| t.step_kind.as_deref() == Some("idle")).count(), 2, "a recovery after every two rows at 30 s");
    assert!(rows.iter().filter(|t| t.step_kind.as_deref() == Some("idle")).all(|t| t.delay_s == Some(90)));
}
