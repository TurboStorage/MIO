//! Fresh data per write: the word replacement, the pattern refusal and the knob refusals.
//! Fixture-only: no file or device I/O.

use super::spec::{TestSpec, Tuning};
use super::worker::{refill_pattern_refusal, refill_words, Xor};

fn words_changed(before: &[u8], after: &[u8]) -> usize {
    before.chunks(8).zip(after.chunks(8)).filter(|(a, b)| a != b).count()
}

#[test]
fn refill_replaces_about_the_requested_share_of_words() {
    let words = 8192usize; // 64 KiB
    let zero = vec![0u8; words * 8];
    for (pct, lo, hi) in [(0u32, 0.0, 0.0), (50, 0.48, 0.52), (100, 0.999, 1.0)] {
        let mut b = zero.clone();
        let mut x = Xor(0x1234_5678_9ABC_DEF1);
        let n = refill_words(&mut x, &mut b, pct);
        let changed = words_changed(&zero, &b);
        assert_eq!(n, changed, "the count returned is the words replaced (pct {pct})");
        let share = changed as f64 / words as f64;
        assert!(share >= lo && share <= hi, "pct {pct}: share {share} outside [{lo}, {hi}]");
    }
}

#[test]
fn refill_on_two_writes_from_one_slot_gives_different_data() {
    let mut b = vec![0xA5u8; 4096];
    let mut x = Xor(99);
    refill_words(&mut x, &mut b, 100);
    let first = b.clone();
    refill_words(&mut x, &mut b, 100);
    assert!(words_changed(&first, &b) > 500, "a full refill changes nearly every word of the earlier write");
}

#[test]
fn refill_needs_a_random_or_unique_pattern() {
    assert!(refill_pattern_refusal("random", Some(10)).is_none());
    assert!(refill_pattern_refusal("unique", Some(100)).is_none());
    assert!(refill_pattern_refusal("zero", Some(10)).is_some());
    assert!(refill_pattern_refusal("repeat", Some(10)).is_some());
    assert!(refill_pattern_refusal("cdm_z", Some(10)).is_some());
    assert!(refill_pattern_refusal("zero", None).is_none(), "no refill, no refusal");
    assert!(refill_pattern_refusal("zero", Some(0)).is_none(), "a zero share is no refill");
}

#[test]
fn refill_refusals_come_before_any_io() {
    use super::runner::check_knobs;
    let row = |f: &dyn Fn(&mut TestSpec)| {
        let mut s = TestSpec { name: "row".into(), bs: 4096, qd: 1, threads: 1, read_pct: 0, refill_pct: Some(50), ..Default::default() };
        f(&mut s);
        s
    };
    let t = Tuning::default();
    // The blocking QD1 switch is on for every row below (sync_q1 = true), so only the named knob decides.
    assert!(check_knobs(&row(&|_| {}), &t, true).is_ok());
    assert!(check_knobs(&row(&|s| s.read_pct = 100), &t, true).unwrap_err().contains("all-read"));
    assert!(check_knobs(&row(&|s| s.compress_pct = Some(50)), &t, true).unwrap_err().contains("compress"));
    assert!(check_knobs(&row(&|s| s.dedupe_pct = Some(10)), &t, true).unwrap_err().contains("dedupe"));
    assert!(check_knobs(&row(&|s| s.qd = 4), &t, true).unwrap_err().contains("QD1"));
    assert!(check_knobs(&row(&|s| s.refill_pct = Some(101)), &t, true).unwrap_err().contains("above 100"));
    assert!(check_knobs(&row(&|_| {}), &t, false).unwrap_err().contains("QD1"), "the blocking switch is off");
}

#[test]
fn no_op_benchmark_knobs_are_refused_before_any_io() {
    use super::runner::check_knobs;
    let tuning = Tuning::default();
    let read_row = |f: &dyn Fn(&mut TestSpec)| {
        let mut s = TestSpec { name: "read-only".into(), bs: 4096, qd: 1, threads: 1, read_pct: 100, ..Default::default() };
        f(&mut s);
        s
    };
    assert!(check_knobs(&read_row(&|s| s.dedupe_pct = Some(50)), &tuning, true).unwrap_err().contains("dedupe does nothing"));
    assert!(check_knobs(&read_row(&|s| s.compress_pct = Some(50)), &tuning, true).unwrap_err().contains("compress does nothing"));

    let sequential = TestSpec { name: "sequential".into(), seq: true, dist: Some("zipf:1".into()), ..Default::default() };
    assert!(check_knobs(&sequential, &tuning, true).unwrap_err().contains("does nothing on a sequential row"));
    let no_repeat = TestSpec { name: "no-repeat".into(), no_repeat: true, dist: Some("zipf:1".into()), ..Default::default() };
    assert!(check_knobs(&no_repeat, &tuning, true).unwrap_err().contains("does nothing with no_repeat"));
    let unknown = TestSpec { name: "unknown".into(), dist: Some("mystery:1".into()), ..Default::default() };
    assert!(check_knobs(&unknown, &tuning, true).unwrap_err().contains("unknown distribution"));
}

/// The pattern refusal is part of the run's pre-pass, so a fixed-pattern refill row stops the run before any file is
/// prepared (the pre-pass is called before `prepare`), not on the row after the file was filled.
#[test]
fn a_refill_with_a_fixed_pattern_is_refused_in_the_run_prepass() {
    use super::runner::prepass_refusal;
    use super::spec::BenchConfig;
    let row = TestSpec { name: "refill".into(), bs: 4096, qd: 1, threads: 1, read_pct: 0, refill_pct: Some(50), secs: Some(1), ..Default::default() };
    let cfg = BenchConfig { drive: "/x".into(), size_mb: 64, secs: 1, tests: vec![row], label: "t".into(), pattern: "zero".into(), sync_q1: true, ..Default::default() };
    let why = prepass_refusal(&cfg, false, "/x").expect("the pre-pass refuses the run before prepare");
    assert!(why.contains("refill") && why.contains("zero"), "{why}");
    let ok = BenchConfig { pattern: "random".into(), ..cfg };
    assert!(prepass_refusal(&ok, false, "/x").is_none(), "the random pattern runs");
}
