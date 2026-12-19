use std::sync::{Arc, Condvar, Mutex, atomic::{AtomicBool, Ordering}};
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct Interlock { state: Mutex<State>, changed: Condvar }
#[derive(Default)]
enum State { #[default] Idle, Generation(Arc<AtomicBool>), Quiescing(Arc<AtomicBool>), Reserved, Benchmark, Fault }
pub struct BenchmarkLease(Arc<Interlock>);
impl BenchmarkLease {
    /// Keep starts and generation blocked if an owned runtime could not be reaped.
    pub fn fail_closed(&self) {
        if let Ok(mut state) = self.0.state.lock() { *state = State::Fault; }
    }
    pub fn confirm_safe(&self) {
        if let Ok(mut state) = self.0.state.lock() { if matches!(*state, State::Fault) { *state = State::Benchmark; } }
    }
}
pub struct GenerationLease { gate: Arc<Interlock>, cancel: Arc<AtomicBool>, quiescent: bool }
impl GenerationLease {
    #[cfg(test)]
    pub fn canceled(&self) -> bool { self.cancel.load(Ordering::Acquire) }
    pub fn cancel_token(&self) -> Arc<AtomicBool> { self.cancel.clone() }
    pub fn confirm_quiescent(&mut self) { self.quiescent = true; }
}
impl Interlock {
    /// Persisted external-provider uncertainty blocks every generation and
    /// benchmark path after the process restarts.
    pub fn latch_fault(&self) -> Result<(), String> {
        let mut state = self.state.lock().map_err(|_| "Assistant interlock is unavailable")?;
        match *state {
            State::Idle | State::Fault => { *state = State::Fault; Ok(()) },
            _ => Err("Cannot latch assistant safety state while work is active".into()),
        }
    }
    /// Only an explicit recovery action may release a faulted interlock.
    pub fn clear_fault(&self) -> Result<(), String> {
        let mut state = self.state.lock().map_err(|_| "Assistant interlock is unavailable")?;
        match *state {
            State::Fault => { *state = State::Idle; self.changed.notify_all(); Ok(()) },
            State::Idle => Ok(()),
            _ => Err("Cannot acknowledge provider quiescence while work is active".into()),
        }
    }
    pub fn cancel_generation(&self) -> bool {
        if let Ok(state) = self.state.lock() {
            if let State::Generation(cancel) | State::Quiescing(cancel) = &*state { cancel.store(true, Ordering::Release); return true; }
        }
        false
    }
    pub fn benchmark(self: &Arc<Self>) -> Result<BenchmarkLease, String> {
        let mut state = self.state.lock().map_err(|_| "Assistant interlock is unavailable")?;
        match &*state {
            State::Idle => {},
            State::Generation(cancel) => {
                cancel.store(true, Ordering::Release);
                *state = State::Quiescing(cancel.clone());
                let deadline = Instant::now() + Duration::from_secs(3);
                while matches!(*state, State::Quiescing(_)) {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        if let State::Quiescing(cancel) = &*state { *state = State::Generation(cancel.clone()); }
                        return Err("Assistant did not finish canceling; no benchmark started".into());
                    }
                    state = self.changed.wait_timeout(state, remaining).map_err(|_| "Assistant interlock is unavailable")?.0;
                }
                if !matches!(*state, State::Reserved) { return Err("Assistant interlock lost the benchmark reservation".into()); }
            }
            State::Fault => return Err("Assistant provider completion could not be verified; stop the provider and acknowledge quiescence before testing".into()),
            _ => return Err("A benchmark is already starting or running".into()),
        }
        *state = State::Benchmark;
        Ok(BenchmarkLease(self.clone()))
    }
    pub fn begin_generation(self: &Arc<Self>) -> Result<GenerationLease, String> {
        let mut state = self.state.lock().map_err(|_| "Assistant interlock is unavailable")?;
        if !matches!(*state, State::Idle) { return Err("Assistant or benchmark is still active".into()); }
        let cancel = Arc::new(AtomicBool::new(false));
        *state = State::Generation(cancel.clone());
        Ok(GenerationLease { gate: self.clone(), cancel, quiescent: false })
    }
}

#[cfg(test)]
mod fault_latch_tests {
    use super::*;
    #[test]
    fn fault_blocks_work_until_explicit_acknowledgment() {
        let gate = Arc::new(Interlock::default());
        gate.latch_fault().unwrap();
        assert!(gate.begin_generation().is_err());
        assert!(gate.benchmark().is_err());
        gate.clear_fault().unwrap();
        let mut generation = gate.begin_generation().unwrap();
        generation.confirm_quiescent();
        drop(generation);
        assert!(gate.benchmark().is_ok());
    }
    #[test]
    fn fault_cannot_be_cleared_while_generation_is_active() {
        let gate = Arc::new(Interlock::default());
        let generation = gate.begin_generation().unwrap();
        assert!(gate.clear_fault().is_err());
        drop(generation);
        assert!(gate.begin_generation().is_err());
    }
}
impl Drop for BenchmarkLease { fn drop(&mut self) { if let Ok(mut state) = self.0.state.lock() { if matches!(*state, State::Benchmark) { *state = State::Idle; } } } }
impl Drop for GenerationLease {
    fn drop(&mut self) {
        if let Ok(mut state) = self.gate.state.lock() {
            *state = if !self.quiescent { State::Fault } else { match &*state { State::Quiescing(_) => State::Reserved, _ => State::Idle } };
            self.gate.changed.notify_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn benchmark_lease_blocks_generation_and_other_benchmarks_until_cleanup() {
        let gate = Arc::new(Interlock::default());
        let lease = gate.benchmark().unwrap();
        assert!(gate.begin_generation().is_err());
        assert!(gate.benchmark().is_err());
        drop(lease);
        let mut generation = gate.begin_generation().unwrap();
        assert!(gate.benchmark().is_err());
        generation.confirm_quiescent();
        drop(generation);
        assert!(gate.benchmark().is_ok());
    }

    #[test]
    fn concurrent_start_and_generation_cannot_both_acquire_the_gate() {
        use std::sync::Barrier;
        let gate = Arc::new(Interlock::default());
        let start = Arc::new(Barrier::new(3));
        let observed = Arc::new(Barrier::new(3));
        let a = { let gate = gate.clone(); let start = start.clone(); let observed = observed.clone(); std::thread::spawn(move || {
            start.wait(); let lease = gate.benchmark().ok(); observed.wait(); lease.is_some()
        }) };
        let b = { let gate = gate.clone(); let start = start.clone(); let observed = observed.clone(); std::thread::spawn(move || {
            start.wait(); let mut lease = gate.begin_generation().ok(); observed.wait(); if let Some(g) = lease.as_mut() { g.confirm_quiescent(); } lease.is_some()
        }) };
        start.wait(); observed.wait();
        assert_ne!(a.join().unwrap(), b.join().unwrap());
    }

    #[test]
    fn starting_a_benchmark_cancels_generation_and_waits_for_cleanup() {
        use std::sync::mpsc;
        use std::time::Duration;
        let gate = Arc::new(Interlock::default());
        let mut generation = gate.begin_generation().unwrap();
        let (tx, rx) = mpsc::channel();
        let worker = { let gate = gate.clone(); std::thread::spawn(move || {
            let lease = gate.benchmark();
            tx.send(lease.is_ok()).unwrap();
            lease
        }) };
        for _ in 0..100 { if generation.canceled() { break; } std::thread::sleep(Duration::from_millis(5)); }
        assert!(generation.canceled(), "start must request cancellation");
        assert!(rx.try_recv().is_err(), "benchmark cannot begin before generation cleanup");
        assert!(gate.begin_generation().is_err(), "new generation cannot race with start");
        generation.confirm_quiescent(); drop(generation);
        assert!(rx.recv_timeout(Duration::from_secs(2)).unwrap());
        drop(worker.join().unwrap().unwrap());
    }

    #[test]
    fn unverified_runtime_cleanup_never_releases_benchmark_gate() {
        let gate = Arc::new(Interlock::default());
        drop(gate.begin_generation().unwrap());
        assert!(gate.benchmark().is_err());
        assert!(gate.begin_generation().is_err());
    }

    #[test]
    fn failed_unload_keeps_gate_closed_after_reservation_is_dropped() {
        let gate = Arc::new(Interlock::default());
        let lease = gate.benchmark().unwrap();
        lease.fail_closed();
        drop(lease);
        assert!(gate.benchmark().is_err());
        assert!(gate.begin_generation().is_err());
    }
}
