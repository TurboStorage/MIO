//! "A benchmark is running": the rest of the app must stay out of its way.
//!
//! While this is set, file-activity capture is off (the Linux helper stops tracing when the desktop pauses it; on
//! Windows the ETW session is stopped), live frames are not built or sent to the window, and the system monitor does
//! not sample or start helper processes. Everything resumes when the benchmark ends, however it ends.
//!
//! On Linux the helper's tracing must be confirmed stopped before the run measures anything: `begin_with_collector_ack`
//! marks the acknowledgement pending, the collector connection thread settles it (`set_collector_ack`), and the
//! benchmark's quiet gate waits for it (`await_collector_ack`). Other platforms never leave `NotRequired`.
//!
//! The state lives in a `Gate` so tests can use their own instance instead of flipping the process-wide flags that
//! parallel benchmark tests read.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering::{Relaxed, SeqCst}};
use std::time::{Duration, Instant};

/// The collector's notice wording for "another desktop asked it to trace", shared by the collector (which sends it) and
/// the quiet gate (which ranks it): tracing really came on beats an attempt or a failed attempt.
pub const NOTICE_TRACING_ON: &str = "tracing is on";
pub const NOTICE_START_ATTEMPTED: &str = "tracer start attempted";
pub const NOTICE_START_FAILED: &str = "start attempt failed; tracing is off";

/// What the quiet gate knows about the collector.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CollectorAck {
    /// No collector is involved in this run (other platform, or live tracking was kept on by the user's choice).
    NotRequired,
    /// Waiting for the collector to confirm it stopped tracing.
    Pending,
    /// The collector confirmed it stopped tracing.
    Stopped,
    /// No collector socket exists, so none is installed or running.
    NoSocket,
    /// A collector socket exists but did not confirm: the run must not start.
    Unreachable,
    /// The collector socket exists but this user may not open it (not in the `mapio` group): the run must not start.
    PermissionDenied,
}

/// Why the gate refused the run.
#[derive(Debug, PartialEq, Eq)]
pub enum AckFailure { Unreachable(String), PermissionDenied(String), Timeout(String), UserStop }

impl AckFailure {
    pub fn message(&self) -> String {
        match self { AckFailure::Unreachable(m) | AckFailure::PermissionDenied(m) | AckFailure::Timeout(m) => m.clone(), AckFailure::UserStop => "stopped".into() }
    }
}

/// The text recorded in the run's `collector_ack` field.
pub fn ack_record(result: &Result<CollectorAck, AckFailure>) -> String {
    match result {
        Ok(CollectorAck::Stopped) => "confirmed_stopped",
        Ok(CollectorAck::NoSocket) => "no_socket",
        Ok(_) => "not_required",
        Err(AckFailure::Unreachable(_)) => "refused",
        Err(AckFailure::PermissionDenied(_)) => "refused_permission_denied",
        Err(AckFailure::Timeout(_)) => "timeout",
        Err(AckFailure::UserStop) => "stopped_by_user",
    }.into()
}

#[derive(Default)]
pub struct Gate { active: AtomicBool, ack: AtomicU8, resumed_by_other: AtomicBool, link_lost: AtomicBool, detail: std::sync::Mutex<(u8, String)> }

fn code(a: CollectorAck) -> u8 { match a { CollectorAck::NotRequired => 0, CollectorAck::Pending => 1, CollectorAck::Stopped => 2, CollectorAck::NoSocket => 3, CollectorAck::Unreachable => 4, CollectorAck::PermissionDenied => 5 } }

impl Gate {
    pub const fn new() -> Self { Gate { active: AtomicBool::new(false), ack: AtomicU8::new(0), resumed_by_other: AtomicBool::new(false), link_lost: AtomicBool::new(false), detail: std::sync::Mutex::new((0, String::new())) } }
    pub fn active(&self) -> bool { self.active.load(Relaxed) }
    pub fn set(&self, on: bool) {
        if !on { self.ack.store(0, SeqCst); }
        self.resumed_by_other.store(false, SeqCst);
        self.link_lost.store(false, SeqCst);
        *self.detail.lock().unwrap_or_else(|e| e.into_inner()) = (0, String::new());
        self.active.store(on, Relaxed);
    }
    /// Start a quiet run that must wait for the collector's acknowledgement (Linux). The ack is marked pending before the
    /// flag is raised, so the connection thread never sees a pause without a pending ack.
    pub fn begin_with_collector_ack(&self) {
        self.ack.store(1, SeqCst);
        self.resumed_by_other.store(false, SeqCst);
        self.link_lost.store(false, SeqCst);
        *self.detail.lock().unwrap_or_else(|e| e.into_inner()) = (0, String::new());
        self.active.store(true, SeqCst);
    }
    pub fn collector_ack(&self) -> CollectorAck {
        match self.ack.load(SeqCst) { 1 => CollectorAck::Pending, 2 => CollectorAck::Stopped, 3 => CollectorAck::NoSocket, 4 => CollectorAck::Unreachable, 5 => CollectorAck::PermissionDenied, _ => CollectorAck::NotRequired }
    }
    /// Settle a pending ack. Ignored when the run already ended (the flag is down), so a late answer cannot leak into the next run.
    pub fn set_collector_ack(&self, outcome: CollectorAck) {
        if self.active.load(SeqCst) { let _ = self.ack.compare_exchange(1, code(outcome), SeqCst, SeqCst); }
    }
    /// The collector reported that another desktop started tracing again while this run was in progress.
    /// `detail` is the collector's own words: the start was attempted, tracing is on, or the attempt failed.
    pub fn note_tracing_resumed_by_other(&self, detail: &str) {
        if self.active.load(SeqCst) {
            // Tracing that really came on outranks an attempt or a failed attempt: keep the strongest word.
            let rank = if detail == NOTICE_TRACING_ON { 2 } else { 1 };
            let mut d = self.detail.lock().unwrap_or_else(|e| e.into_inner());
            if rank >= d.0 { *d = (rank, detail.to_string()); }
            self.resumed_by_other.store(true, SeqCst);
        }
    }
    pub fn tracing_resumed_by_other(&self) -> bool { self.resumed_by_other.load(SeqCst) }
    /// The connection to the collector was lost after it had confirmed it stopped: whether it traced since is unknown.
    pub fn note_link_lost(&self) { if self.active.load(SeqCst) { self.link_lost.store(true, SeqCst); } }
    pub fn link_lost(&self) -> bool { self.link_lost.load(SeqCst) }
    /// Why the collector's guarantee for this run no longer holds, if it does not.
    pub fn interference(&self) -> Option<String> {
        if self.resumed_by_other.load(SeqCst) {
            let d = self.detail.lock().unwrap_or_else(|e| e.into_inner()).1.clone();
            Some(format!("another desktop asked the collector to trace during the run ({d}); it may have traced"))
        } else if self.link_lost.load(SeqCst) { Some("collector connection lost during the run: interference unknown".into()) }
        else { None }
    }

    /// Block until the collector confirmed it stopped (or none is installed). `UserStop` when `stop` is raised.
    pub fn await_collector_ack(&self, stop: &AtomicBool, timeout: Duration) -> Result<CollectorAck, AckFailure> {
        let start = Instant::now();
        loop {
            match self.collector_ack() {
                a @ (CollectorAck::NotRequired | CollectorAck::Stopped | CollectorAck::NoSocket) => return Ok(a),
                CollectorAck::Unreachable => return Err(AckFailure::Unreachable("The MapIO collector is installed but did not confirm that it stopped tracing; no test started. If another MapIO desktop has live tracking on, pause or close it; otherwise start the collector (systemctl start mapio-collector). You can also keep live tracking on for the run (the tracking_active field in the mapio-bench config), which records the run as not checked.".into())),
                CollectorAck::PermissionDenied => return Err(AckFailure::PermissionDenied("The MapIO collector is running but this user may not open its socket, so it cannot be told to stop tracing; no test started. Add yourself to the mapio group (sudo usermod -aG mapio $USER), log out and in, or turn on live tracking for the run.".into())),
                CollectorAck::Pending => {}
            }
            if stop.load(Relaxed) { return Err(AckFailure::UserStop); }
            if start.elapsed() >= timeout { return Err(AckFailure::Timeout("The MapIO collector did not confirm that it stopped tracing in time; no test started.".into())); }
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

static GLOBAL: Gate = Gate::new();

pub fn active() -> bool { GLOBAL.active() }
pub fn set(on: bool) { GLOBAL.set(on) }
pub fn begin_with_collector_ack() { GLOBAL.begin_with_collector_ack() }
pub fn collector_ack() -> CollectorAck { GLOBAL.collector_ack() }
pub fn set_collector_ack(outcome: CollectorAck) { GLOBAL.set_collector_ack(outcome) }
pub fn note_tracing_resumed_by_other(detail: &str) { GLOBAL.note_tracing_resumed_by_other(detail) }
pub fn tracing_resumed_by_other() -> bool { GLOBAL.tracing_resumed_by_other() }
pub fn note_link_lost() { GLOBAL.note_link_lost() }
pub fn interference() -> Option<String> { GLOBAL.interference() }
pub fn await_collector_ack(stop: &AtomicBool, timeout: Duration) -> Result<CollectorAck, AckFailure> { GLOBAL.await_collector_ack(stop, timeout) }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flag_round_trips() {
        let g = Gate::new();
        g.set(true);
        assert!(g.active());
        g.set(false);
        assert!(!g.active());
    }

    #[test]
    fn ack_gate_waits_for_the_collector_and_refuses_each_failure_with_its_own_record() {
        let g = Gate::new();
        let stop = AtomicBool::new(false);
        let short = Duration::from_millis(150);
        g.set(true); // a run without a collector ack (other platform): passes
        assert_eq!(g.collector_ack(), CollectorAck::NotRequired);
        let r = g.await_collector_ack(&stop, short);
        assert_eq!(ack_record(&r), "not_required");
        g.set(false);
        g.begin_with_collector_ack();
        assert_eq!(g.collector_ack(), CollectorAck::Pending);
        let r = g.await_collector_ack(&stop, short);
        assert_eq!(ack_record(&r), "timeout", "no answer means no run");
        let settle = std::thread::scope(|sc| {
            sc.spawn(|| { std::thread::sleep(Duration::from_millis(60)); g.set_collector_ack(CollectorAck::Stopped); });
            g.await_collector_ack(&stop, Duration::from_secs(5))
        });
        assert_eq!(ack_record(&settle), "confirmed_stopped");
        for (outcome, record) in [(CollectorAck::NoSocket, "no_socket"), (CollectorAck::Unreachable, "refused"), (CollectorAck::PermissionDenied, "refused_permission_denied")] {
            g.set(false);
            g.begin_with_collector_ack();
            g.set_collector_ack(outcome);
            let r = g.await_collector_ack(&stop, short);
            assert_eq!(ack_record(&r), record);
            if let Err(f) = &r { assert!(f.message().contains("no test started")); }
        }
        let denied = g.await_collector_ack(&stop, short).unwrap_err().message();
        assert!(denied.contains("mapio group"), "{denied}");
        g.set(false);
        // a late answer after the run ended must not affect the next run
        g.set_collector_ack(CollectorAck::Stopped);
        g.begin_with_collector_ack();
        assert_eq!(g.collector_ack(), CollectorAck::Pending);
        stop.store(true, Relaxed);
        assert_eq!(g.await_collector_ack(&stop, short), Err(AckFailure::UserStop));
        g.set(false);
        assert_eq!(g.collector_ack(), CollectorAck::NotRequired);
    }

    #[test]
    fn interference_is_noted_only_during_a_run_and_cleared_between_runs() {
        let g = Gate::new();
        g.note_tracing_resumed_by_other("x");
        assert!(!g.tracing_resumed_by_other());
        g.begin_with_collector_ack();
        g.note_tracing_resumed_by_other("tracing is on");
        assert!(g.tracing_resumed_by_other());
        g.set(false);
        assert!(!g.tracing_resumed_by_other());
    }

    #[test]
    fn a_lost_link_is_interference_unknown_and_both_kinds_clear_between_runs() {
        let g = Gate::new();
        g.note_link_lost();
        assert_eq!(g.interference(), None, "nothing is noted outside a run");
        g.begin_with_collector_ack();
        g.note_link_lost();
        assert!(g.interference().unwrap().contains("interference unknown"));
        g.note_tracing_resumed_by_other("start attempt failed; tracing is off");
        let why = g.interference().unwrap();
        assert!(why.contains("another desktop") && why.contains("start attempt failed") && why.contains("may have traced"), "{why}");
        g.set(false);
        assert_eq!(g.interference(), None);
    }

    #[test]
    fn the_strongest_notice_is_kept_not_the_last() {
        let g = Gate::new();
        g.begin_with_collector_ack();
        g.note_tracing_resumed_by_other("tracing is on");
        g.note_tracing_resumed_by_other("start attempt failed; tracing is off");
        g.note_tracing_resumed_by_other("tracer start attempted");
        assert!(g.interference().unwrap().contains("tracing is on"), "{:?}", g.interference());
        g.set(false);
        g.begin_with_collector_ack();
        g.note_tracing_resumed_by_other("tracer start attempted");
        g.note_tracing_resumed_by_other("start attempt failed; tracing is off");
        assert!(g.interference().unwrap().contains("start attempt failed"), "a later failure replaces an attempt");
    }
}
