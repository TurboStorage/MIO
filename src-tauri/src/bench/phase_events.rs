//! Run-wide phase events. The runner already emits real per-row and per-pass events at each transition; this tracker
//! turns them into `BenchEvent::Phase` whenever the run's phase changes, so the live UI and Cell see quiet, preparation,
//! preconditioning, warmup, measurement, retest and cleanup as they happen. Nothing here is inferred from timing.
use std::sync::Mutex;

use super::result::{BenchEvent, BenchPhase};

#[derive(Default)]
pub(crate) struct PhaseTracker {
    current: Option<BenchPhase>,
    finished_rows: Vec<usize>,
}

impl PhaseTracker {
    /// The phases that begin because of `event`, in order. An explicit `Phase` event only moves the tracker.
    pub(crate) fn observe(&mut self, event: &BenchEvent) -> Vec<BenchPhase> {
        let next = match event {
            BenchEvent::Phase { phase } => {
                self.current = Some(*phase);
                return Vec::new();
            }
            BenchEvent::Prepare { .. } => BenchPhase::Prepare,
            BenchEvent::RowPhase { phase, .. } => match phase.as_str() {
                "precondition" => BenchPhase::Precondition,
                "trim" => BenchPhase::Prepare,
                "warmup" => BenchPhase::Warmup,
                "measure" => BenchPhase::Measurement,
                _ => return Vec::new(),
            },
            // A pass of a row that already has its result is the automatic retest of that row.
            BenchEvent::Pass { index, warmup, .. } => {
                if self.finished_rows.contains(index) {
                    BenchPhase::Retest
                } else if *warmup {
                    BenchPhase::Warmup
                } else {
                    BenchPhase::Measurement
                }
            }
            BenchEvent::Result { index, .. } => {
                self.finished_rows.push(*index);
                return Vec::new();
            }
            BenchEvent::Done { .. } | BenchEvent::Failed { .. } | BenchEvent::Stopped { .. } => BenchPhase::Cleanup,
            _ => return Vec::new(),
        };
        if self.current == Some(next) {
            return Vec::new();
        }
        self.current = Some(next);
        vec![next]
    }
}

/// Wraps a run's event sink so each phase change is sent just before the event that causes it.
pub(crate) fn with_phases(emit: impl Fn(BenchEvent) + Send + Sync + 'static) -> impl Fn(BenchEvent) + Send + Sync + 'static {
    let tracker = Mutex::new(PhaseTracker::default());
    move |event| {
        let phases = tracker.lock().map(|mut t| t.observe(&event)).unwrap_or_default();
        for phase in phases {
            emit(BenchEvent::Phase { phase });
        }
        emit(event);
    }
}

#[cfg(test)]
mod phase_event_tests {
    use super::*;
    use crate::bench::{BenchRun, TestResult};

    fn pass(index: usize, warmup: bool) -> BenchEvent {
        BenchEvent::Pass { index, pass: 1, passes: 1, warmup, secs: 1 }
    }
    fn row_phase(index: usize, phase: &str) -> BenchEvent {
        BenchEvent::RowPhase { index, phase: phase.into() }
    }
    fn result(index: usize) -> BenchEvent {
        BenchEvent::Result { index, result: TestResult::default() }
    }

    #[test]
    fn phases_follow_the_real_sequence_and_are_sent_once_per_change() {
        let mut t = PhaseTracker::default();
        assert_eq!(t.observe(&BenchEvent::Prepare { pct: 100.0 }), vec![BenchPhase::Prepare]);
        assert_eq!(t.observe(&row_phase(0, "precondition")), vec![BenchPhase::Precondition]);
        assert_eq!(t.observe(&row_phase(0, "trim")), vec![BenchPhase::Prepare]);
        assert_eq!(t.observe(&pass(0, true)), vec![BenchPhase::Warmup]);
        assert_eq!(t.observe(&pass(0, false)), vec![BenchPhase::Measurement]);
        assert_eq!(t.observe(&row_phase(0, "measure")), Vec::new(), "the same phase is not announced twice");
    }

    #[test]
    fn a_retest_of_a_finished_row_is_announced_again() {
        let mut t = PhaseTracker::default();
        assert_eq!(t.observe(&pass(0, false)), vec![BenchPhase::Measurement]);
        assert!(t.observe(&result(0)).is_empty());
        assert_eq!(t.observe(&pass(0, false)), vec![BenchPhase::Retest]);
        assert!(t.observe(&result(0)).is_empty());
        assert_eq!(t.observe(&BenchEvent::Done { run: BenchRun::default() }), vec![BenchPhase::Cleanup]);
    }

    #[test]
    fn an_explicit_phase_event_moves_the_tracker_without_repeating_itself() {
        let mut t = PhaseTracker::default();
        assert!(t.observe(&BenchEvent::Phase { phase: BenchPhase::Quiet }).is_empty());
        assert_eq!(t.observe(&BenchEvent::Prepare { pct: 0.0 }), vec![BenchPhase::Prepare]);
        assert!(t.observe(&BenchEvent::Phase { phase: BenchPhase::Prepare }).is_empty());
        assert!(t.observe(&BenchEvent::Prepare { pct: 50.0 }).is_empty());
    }

    #[test]
    fn terminal_events_end_in_cleanup_before_they_are_sent() {
        let sent = Mutex::new(Vec::new());
        let sink = std::sync::Arc::new(sent);
        let out = sink.clone();
        let emit = with_phases(move |event| {
            let label = match event {
                BenchEvent::Phase { phase } => format!("{phase:?}"),
                BenchEvent::Pass { .. } => "pass".to_string(),
                BenchEvent::Stopped { .. } => "stopped".to_string(),
                _ => "other".to_string(),
            };
            out.lock().unwrap().push(label);
        });
        emit(pass(0, false));
        emit(BenchEvent::Stopped { run: BenchRun::default() });
        let labels = sink.lock().unwrap().clone();
        assert_eq!(labels, vec!["Measurement", "pass", "Cleanup", "stopped"]);
    }
}
