//! Debug-only benchmark presentation fixtures. These emit synthetic, zero-valued progress and never open a target.
use std::sync::{atomic::{AtomicBool, Ordering}, Arc};
use crate::bench::{BenchEvent, BenchPhase, BenchRun, TestResult};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome { Complete, Fail }

fn row() -> TestResult {
    TestResult { name: "Synthetic fixture row (not a measurement)".into(), ..TestResult::default() }
}

fn run(status: &str, error: Option<&str>, results: Vec<TestResult>) -> BenchRun {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    BenchRun {
        fixture_only: true,
        id: now,
        label: "FIXTURE ONLY — synthetic progress; no storage I/O".into(),
        drive: "Fixture target (not a disk)".into(),
        when: now,
        status: status.into(),
        error: error.map(str::to_owned),
        results,
        ..BenchRun::default()
    }
}

pub(crate) fn run_job(stop: Arc<AtomicBool>, outcome: Outcome, mut emit: impl FnMut(BenchEvent)) {
    emit(BenchEvent::FixtureOnly);
    emit(BenchEvent::Phase { phase: BenchPhase::Quiet });
    emit(BenchEvent::Phase { phase: BenchPhase::Prepare });
    emit(BenchEvent::Prepare { pct: 100.0 });
    emit(BenchEvent::Phase { phase: BenchPhase::Measurement });
    emit(BenchEvent::Start { index: 0, total: 1, name: "Fixture progress (synthetic; not measured)".into() });

    for (ticks, index) in (0..8).enumerate() {
        if stop.load(Ordering::Acquire) {
            emit(BenchEvent::Phase { phase: BenchPhase::Cleanup });
            emit(BenchEvent::Stopped { run: run("fixture_only", None, if ticks > 0 { vec![row()] } else { Vec::new() }) });
            return;
        }
        emit(BenchEvent::Tick { index, t: (index + 1) as f64 * 0.3, bps: 0.0, iops: 0.0 });
        if outcome == Outcome::Fail && index == 3 {
            emit(BenchEvent::Phase { phase: BenchPhase::Cleanup });
            emit(BenchEvent::Failed { error: "Simulated fixture failure; no disk I/O occurred".into(), run: run("fixture_only", Some("Simulated failure; no disk I/O occurred"), vec![row()]) });
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
    }
    let result = row();
    emit(BenchEvent::Result { index: 0, result: result.clone() });
    emit(BenchEvent::Phase { phase: BenchPhase::Cleanup });
    emit(BenchEvent::Done { run: run("fixture_only", None, vec![result]) });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn complete_job_is_explicitly_synthetic_and_has_no_measurement_values() {
        let events = std::sync::Mutex::new(Vec::new());
        run_job(Arc::new(AtomicBool::new(false)), Outcome::Complete, |event| events.lock().unwrap().push(event));
        let events = events.into_inner().unwrap();
        assert!(matches!(events.first(), Some(BenchEvent::FixtureOnly)));
        assert!(events.iter().any(|event| matches!(event, BenchEvent::Tick { bps: 0.0, iops: 0.0, .. })));
        assert!(matches!(events.last(), Some(BenchEvent::Done { run }) if run.fixture_only && run.status == "fixture_only" && run.results[0].mbps == 0.0));
    }

    #[test]
    fn stop_preserves_partial_fixture_row_and_failure_has_terminal_event() {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_in_event = stop.clone();
        let events = std::sync::Mutex::new(Vec::new());
        run_job(stop, Outcome::Complete, |event| {
            if matches!(event, BenchEvent::Tick { index: 1, .. }) { stop_in_event.store(true, Ordering::Release); }
            events.lock().unwrap().push(event);
        });
        let events = events.into_inner().unwrap();
        assert!(matches!(events.last(), Some(BenchEvent::Stopped { run }) if run.fixture_only && run.results.len() == 1));

        let events = std::sync::Mutex::new(Vec::new());
        run_job(Arc::new(AtomicBool::new(false)), Outcome::Fail, |event| events.lock().unwrap().push(event));
        let events = events.into_inner().unwrap();
        assert!(matches!(events.last(), Some(BenchEvent::Failed { run, .. }) if run.fixture_only && run.results.len() == 1));
    }
    #[test]
    fn mock_job_holds_the_gate_at_every_event_until_its_terminal_event() {
        use crate::assistant_interlock::Interlock;
        for outcome in [Outcome::Complete, Outcome::Fail] {
            let gate = Arc::new(Interlock::default());
            let lease = gate.benchmark().unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let stop_in_event = stop.clone();
            let events = std::sync::Mutex::new(Vec::new());
            run_job(stop, outcome, |event| {
                assert!(gate.begin_generation().is_err(), "generation must be refused while the mock job is active");
                if matches!(event, BenchEvent::Tick { index: 1, .. }) { stop_in_event.store(true, Ordering::Release); }
                events.lock().unwrap().push(event);
            });
            drop(lease);
            let events = events.into_inner().unwrap();
            assert!(matches!(events.last(), Some(BenchEvent::Done { .. } | BenchEvent::Failed { .. } | BenchEvent::Stopped { .. })));
            assert!(gate.begin_generation().is_ok(), "the gate reopens only after the mock job's lease is released");
        }
    }

    #[test]
    fn stop_during_the_job_ends_in_cleanup_before_the_stopped_terminal_event() {
        let gate = Arc::new(crate::assistant_interlock::Interlock::default());
        let lease = gate.benchmark().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_in_event = stop.clone();
        let events = std::sync::Mutex::new(Vec::new());
        run_job(stop, Outcome::Complete, |event| {
            assert!(gate.begin_generation().is_err());
            if matches!(event, BenchEvent::Tick { index: 1, .. }) { stop_in_event.store(true, Ordering::Release); }
            events.lock().unwrap().push(event);
        });
        drop(lease);
        let events = events.into_inner().unwrap();
        let cleanup = events.iter().rposition(|e| matches!(e, BenchEvent::Phase { phase: BenchPhase::Cleanup })).expect("cleanup phase");
        let stopped = events.iter().rposition(|e| matches!(e, BenchEvent::Stopped { .. })).expect("stopped");
        assert!(cleanup < stopped && stopped == events.len() - 1);
    }
}
