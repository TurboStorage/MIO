//! Timing-contract invariants (docs/TIMING-CONTRACT.md) checked with a fake clock. Pure: no file, no device, no OS
//! clock. Runs on Windows and Linux with the same assertions, so the two OSes carry one contract proof.
//! The OS-specific accept stamps are proven beside their ports (`sys_unix_tests.rs`, `sys_windows.rs`
//! `issue_stamp_tests`); this file proves the shared arithmetic those stamps feed.

use super::worker::{counts_in_window, record_split_if_stamped, split_latencies, WorkerAcc};
use std::time::{Duration, Instant};

/// A fake clock: every instant is `base + ms`, so the expected values are written out by hand.
struct FakeClock {
    base: Instant,
}

impl FakeClock {
    fn new() -> FakeClock {
        FakeClock { base: Instant::now() }
    }
    fn at(&self, ms: u64) -> Instant {
        self.base + Duration::from_millis(ms)
    }
}

#[test]
fn a_submit_delay_moves_into_slat_and_leaves_clat_alone() {
    let c = FakeClock::new();
    // Due at 0, accepted at 7 (the submit call stalled 7 ms), completed at 19 (12 ms device time).
    let (slat, clat) = split_latencies(c.at(0), Some(c.at(7)), c.at(19));
    assert_eq!(slat, Duration::from_millis(7));
    assert_eq!(clat, Duration::from_millis(12));
    // The same device time with no submit stall: slat is zero and clat is unchanged.
    let (slat0, clat0) = split_latencies(c.at(0), Some(c.at(0)), c.at(12));
    assert_eq!(slat0, Duration::ZERO);
    assert_eq!(clat0, clat, "a submit stall must not change device time");
}

#[test]
fn slat_plus_clat_is_the_submit_view_for_every_accept_point() {
    let c = FakeClock::new();
    let (start, done) = (c.at(10), c.at(50));
    // Accept before start, at start, inside, at done and after done: the clamp keeps the sum exact.
    for issued in [c.at(0), c.at(10), c.at(23), c.at(50), c.at(90)] {
        let (slat, clat) = split_latencies(start, Some(issued), done);
        assert_eq!(slat + clat, done - start, "slat + clat must equal start..done for accept at {issued:?}");
    }
}

#[test]
fn a_request_never_accepted_is_all_submit_time() {
    let c = FakeClock::new();
    let (slat, clat) = split_latencies(c.at(0), None, c.at(9));
    assert_eq!(slat, Duration::from_millis(9));
    assert_eq!(clat, Duration::ZERO);
}

#[test]
fn completion_before_start_saturates_to_zero() {
    let c = FakeClock::new();
    let (slat, clat) = split_latencies(c.at(20), Some(c.at(20)), c.at(5));
    assert_eq!((slat, clat), (Duration::ZERO, Duration::ZERO));
}

#[test]
fn window_counts_completions_from_measure_start_through_stop_only() {
    // measuring flag down: nothing counts. Up: counts at or before stop, never after it.
    assert!(!counts_in_window(false, 500, 1_000));
    assert!(counts_in_window(true, 500, 1_000));
    assert!(counts_in_window(true, 1_000, 1_000), "a completion stamped exactly at stop counts");
    assert!(!counts_in_window(true, 1_001, 1_000), "a drained completion after stop is traffic only");
}

#[test]
fn accumulator_reports_mean_and_max_of_each_side_and_never_mixes_rows_without_a_split() {
    let mut acc = WorkerAcc::new();
    acc.record_split(1_000.0, 4_000.0);
    acc.record_split(3_000.0, 2_000.0);
    assert_eq!(acc.split_ops, 2);
    assert_eq!(acc.slat_sum_us / acc.split_ops as f64, 2_000.0);
    assert_eq!(acc.slat_max_us, 3_000.0);
    assert_eq!(acc.clat_sum_us / acc.split_ops as f64, 3_000.0);
    assert_eq!(acc.clat_max_us, 4_000.0);
    let none = WorkerAcc::new();
    assert_eq!(none.split_ops, 0, "a sync row records no split");
}

#[test]
fn a_hold_before_the_accept_stays_in_slat_for_a_whole_batch() {
    // Eight requests queued at 0, one accept batch at 5, completions at 9 and 11 (fake clock).
    let c = FakeClock::new();
    let accept = Some(c.at(5));
    for done_ms in [9u64, 11] {
        let (slat, clat) = split_latencies(c.at(0), accept, c.at(done_ms));
        assert_eq!(slat, Duration::from_millis(5), "the hold before the enter is submit time");
        assert_eq!(clat, Duration::from_millis(done_ms - 5));
    }
}

#[test]
fn a_completion_without_an_accept_stamp_adds_no_split() {
    // IoRing, the pread fallback and entries taken inside a wait carry no stamp: they must not count as clat 0.
    let c = FakeClock::new();
    let mut acc = WorkerAcc::new();
    record_split_if_stamped(&mut acc, c.at(0), None, c.at(10));
    assert_eq!(acc.split_ops, 0);
    assert_eq!((acc.slat_sum_us, acc.clat_sum_us), (0.0, 0.0));
    record_split_if_stamped(&mut acc, c.at(0), Some(c.at(4)), c.at(10));
    assert_eq!(acc.split_ops, 1);
    assert_eq!((acc.slat_sum_us, acc.clat_sum_us), (4_000.0, 6_000.0));
}
