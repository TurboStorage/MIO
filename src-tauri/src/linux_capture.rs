//! Collector message ingestion. This does not start or impersonate a collector.

use crate::{capture_types::{Counters, EventMetadata, RawEv}, linux_collector_protocol};
use std::{io, os::unix::net::UnixStream, path::Path, sync::{atomic::Ordering::Relaxed, Arc}};

fn verify_peer(stream: &UnixStream, expected_uid: libc::uid_t) -> io::Result<()> {
    if peer_uid(stream)? != expected_uid { return Err(io::Error::new(io::ErrorKind::PermissionDenied, "collector socket peer has the wrong uid")); }
    Ok(())
}

#[cfg(any(windows, test))]
fn verify_collector(stream: &UnixStream, expected_uid: libc::uid_t) -> io::Result<()> {
    verify_peer(stream, expected_uid)?;
    // The collector sends the handshake only after its probes attached and its own read and write were seen, which can
    // take most of its 20 s attach limit.
    stream.set_read_timeout(Some(std::time::Duration::from_secs(25)))?;
    let result = linux_collector_protocol::read_handshake(stream);
    stream.set_read_timeout(None)?;
    result
}

pub use crate::linux_pause::{pause_collector, request_resume, PauseOutcome, COLLECTOR_SOCKET};
use crate::linux_pause::peer_uid;

/// Connect and wait for the handshake, which the collector sends only once its probes are attached (an attach failure
/// comes back as an error carrying the collector's reason).
#[cfg(any(windows, test))]
pub fn connect_collector_at(path: &Path, expected_uid: libc::uid_t) -> io::Result<UnixStream> {
    connect_cancelable(path, expected_uid, &|| false, std::time::Duration::from_secs(25))
}

/// Like `connect_collector_at`, but gives up with `Interrupted` as soon as `cancel` is true (a benchmark is starting and
/// must not wait for a collector that is still attaching). The connection asks for tracing with `R` before waiting.
pub fn connect_cancelable(path: &Path, expected_uid: libc::uid_t, cancel: &dyn Fn() -> bool, limit: std::time::Duration) -> io::Result<UnixStream> {
    let mut stream = UnixStream::connect(path)?;
    verify_peer(&stream, expected_uid)?;
    linux_collector_protocol::write_resume(&mut stream)?;
    let start = std::time::Instant::now();
    while !collector_readable(&stream, 200) {
        if cancel() { return Err(io::Error::new(io::ErrorKind::Interrupted, "paused while waiting for the collector")); }
        if start.elapsed() >= limit { return Err(io::Error::new(io::ErrorKind::TimedOut, "the collector did not finish attaching")); }
    }
    stream.set_read_timeout(Some(std::time::Duration::from_secs(3)))?;
    let result = linux_collector_protocol::read_handshake(&stream);
    stream.set_read_timeout(None)?;
    result?;
    Ok(stream)
}

pub fn collector_readable(stream: &UnixStream, ms: i32) -> bool {
    use std::os::unix::io::AsRawFd;
    let mut p = libc::pollfd { fd: stream.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    // SAFETY: one valid pollfd on the stack, count 1.
    unsafe { libc::poll(&mut p, 1, ms) > 0 }
}

/// What the connection loop needs from the app: whether a benchmark pauses capture, whether an acknowledgement is
/// owed, where to report it, and how to show the capture state.
pub struct LinkHooks<'a> {
    pub paused: &'a dyn Fn() -> bool,
    pub ack_pending: &'a dyn Fn() -> bool,
    pub settle: &'a dyn Fn(&PauseOutcome),
    /// (capturing, unavailable): `unavailable` is true when a connection was lost while capture was wanted.
    pub status: &'a dyn Fn(bool, bool),
}

/// The desktop's connection to the collector. It survives a benchmark: the collector is told to pause and to confirm
/// it stopped tracing, instead of being hung up on, so the benchmark gate has a real acknowledgement.
pub struct Link { conn: Option<UnixStream>, was_paused: bool, path: std::path::PathBuf, uid: libc::uid_t }

impl Link {
    pub fn new(path: &Path, expected_uid: libc::uid_t) -> Self { Link { conn: None, was_paused: false, path: path.to_path_buf(), uid: expected_uid } }

    /// One pass of the connection loop; returns how long the caller should sleep before the next pass.
    pub fn step(&mut self, h: &LinkHooks, tx: &crossbeam_channel::Sender<RawEv>, counters: &Counters, pause_timeout: std::time::Duration) -> std::time::Duration {
        use std::time::Duration;
        if (h.paused)() {
            self.was_paused = true;
            if (h.ack_pending)() {
                let outcome = pause_collector(&mut self.conn, &self.path, self.uid, pause_timeout);
                (h.status)(false, false);
                (h.settle)(&outcome);
            } else if let Some(stream) = self.conn.as_mut() {
                // Read what the collector says while paused: a `resumed_by_other` notice must not wait until the run ends.
                while collector_readable(stream, 0) {
                    if ingest_one(&mut *stream, tx, counters).is_err() {
                        // The collector confirmed it was stopped, then the link broke: it may have traced since.
                        self.conn = None;
                        crate::quiet::note_link_lost();
                        break;
                    }
                }
            }
            return Duration::from_millis(100);
        }
        if self.was_paused {
            self.was_paused = false;
            if let Some(stream) = self.conn.as_mut() { if request_resume(stream).is_err() { self.conn = None; } }
        }
        if self.conn.is_none() {
            match connect_cancelable(&self.path, self.uid, h.paused, Duration::from_secs(25)) {
                Ok(stream) => { counters.collector_base_set.store(false, Relaxed); self.conn = Some(stream) }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => return Duration::ZERO,
                Err(_) => {
                    (h.status)(false, true);
                    return Duration::from_secs(2);
                }
            }
        }
        (h.status)(true, false);
        let stream = self.conn.as_mut().unwrap();
        // Wait for data with a short poll so a starting benchmark can pause the connection.
        loop {
            if (h.paused)() { return Duration::ZERO; }
            if !collector_readable(stream, 300) { continue; }
            if ingest_one(&mut *stream, tx, counters).is_err() { break; }
        }
        self.conn = None;
        (h.status)(false, !(h.paused)());
        Duration::from_secs(2)
    }
}

pub fn ingest_one(reader: impl io::Read, tx: &crossbeam_channel::Sender<RawEv>, counters: &Counters) -> io::Result<()> {
    use linux_collector_protocol::Message;
    let event = match linux_collector_protocol::read_message(reader)? {
        Message::Event(e) => e,
        // A resumed stream restarts with the handshake magic; status frames carry the collector's loss counters.
        Message::Handshake => return Ok(()),
        // Block-trace counts for the Disks view: kept in the 10-second window, never an event.
        Message::BlockHist(frame) => { crate::blk_trace::ingest(frame); return Ok(()); }
        Message::Status(s) => {
            if s.state == "resumed_by_other" { crate::quiet::note_tracing_resumed_by_other(s.detail.as_deref().unwrap_or("no detail")); }
            // Lifetime totals from the collector; report this connection's share.
            // Ring overflow (`lost_events`, the kernel dropped events before the collector read them) and a desktop too slow
            // to take its events (`dropped_events`) are different problems with different fixes: they are not summed.
            let (lost, dropped, filtered) = (s.lost_events, s.dropped_events, s.filtered);
            if !counters.collector_base_set.swap(true, Relaxed) {
                counters.collector_base[0].store(lost, Relaxed);
                counters.collector_base[1].store(filtered, Relaxed);
                counters.collector_base[2].store(dropped, Relaxed);
            }
            counters.collector_lost.store(lost.saturating_sub(counters.collector_base[0].load(Relaxed)), Relaxed);
            counters.collector_filtered.store(filtered.saturating_sub(counters.collector_base[1].load(Relaxed)), Relaxed);
            counters.collector_dropped.store(dropped.saturating_sub(counters.collector_base[2].load(Relaxed)), Relaxed);
            return Ok(());
        }
    };
    counters.events.fetch_add(1, Relaxed);
    if event.path.is_none() { counters.unresolved.fetch_add(1, Relaxed); }
    let raw = RawEv {
        ts: event.time_ms,
        pid: event.pid,
        op: event.category.operation(),
        // `None` (fanotify: no byte count) stays unknown all the way to the engine and the history.
        bytes: event.bytes,
        path: event.path.map(Arc::from),
        metadata: Some(EventMetadata { category: event.category, source: event.source }),
    };
    match tx.try_send(raw) {
        Ok(()) => Ok(()),
        Err(crossbeam_channel::TrySendError::Full(_)) => { counters.dropped.fetch_add(1, Relaxed); Ok(()) }
        Err(crossbeam_channel::TrySendError::Disconnected(_)) => Err(io::Error::new(io::ErrorKind::BrokenPipe, "activity engine stopped")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux_pause::request_stopped;
    use crate::linux_collector_protocol::{write_event, Event, EventCategory, EventSource, Operation};
    use std::time::Duration;
    use std::sync::atomic::Ordering::Relaxed;

    #[test]
    fn converts_events_and_counts_backpressure_without_blocking() {
        let event = Event { pid: 12, time_ms: 34, operation: Operation::Write, category: EventCategory::ScalarWrite, source: EventSource::Bpftrace, bytes: Some(56), path: Some("/tmp/file".into()) };
        let mut wire = Vec::new();
        write_event(&mut wire, &event).unwrap();
        let counters = crate::capture_types::Counters::default();
        let (tx, rx) = crossbeam_channel::bounded(1);
        ingest_one(&mut wire.as_slice(), &tx, &counters).unwrap();
        ingest_one(&mut wire.as_slice(), &tx, &counters).unwrap();
        let item = rx.recv().unwrap();
        assert_eq!((item.pid, item.ts, item.bytes, item.op), (12, 34, Some(56), crate::model::Op::Write));
        assert_eq!(item.path.as_deref(), Some("/tmp/file"));
        assert_eq!(item.metadata, Some(EventMetadata { category: EventCategory::ScalarWrite, source: EventSource::Bpftrace }));
        assert_eq!(counters.events.load(Relaxed), 2);
        assert_eq!(counters.dropped.load(Relaxed), 1);
    }

    #[test]
    fn status_and_resume_handshake_frames_update_counters_without_events() {
        use crate::linux_collector_protocol::{write_handshake, write_status, Status};
        let counters = crate::capture_types::Counters::default();
        let (tx, rx) = crossbeam_channel::bounded(4);
        let mut wire = Vec::new();
        write_handshake(&mut wire).unwrap();
        write_status(&mut wire, &Status { state: "attached".into(), dropped_events: 4, lost_events: 3, filtered: 11, ..Default::default() }).unwrap();
        let mut r = wire.as_slice();
        ingest_one(&mut r, &tx, &counters).unwrap();
        ingest_one(&mut r, &tx, &counters).unwrap();
        assert!(rx.try_recv().is_err());
        // the first status of a connection is the baseline: only later loss counts
        assert_eq!(counters.collector_lost.load(Relaxed), 0);
        write_status(&mut Vec::new(), &Status::default()).unwrap();
        let mut wire = Vec::new();
        write_status(&mut wire, &Status { state: "attached".into(), dropped_events: 5, lost_events: 6, filtered: 20, ..Default::default() }).unwrap();
        ingest_one(&mut wire.as_slice(), &tx, &counters).unwrap();
        assert_eq!(counters.collector_lost.load(Relaxed), 3, "ring overflow only: 6 - 3");
        assert_eq!(counters.collector_dropped.load(Relaxed), 1, "slow-desktop drops are kept apart: 5 - 4");
        assert_eq!(counters.collector_filtered.load(Relaxed), 9, "filtering is reported apart from loss");
        assert_eq!(counters.events.load(Relaxed), 0);
    }

    #[test]
    fn malformed_messages_never_reach_the_engine() {
        let counters = crate::capture_types::Counters::default();
        let (tx, rx) = crossbeam_channel::bounded(1);
        assert!(ingest_one(&mut &[0, 0, 0, 1, 0][..], &tx, &counters).is_err());
        assert!(rx.try_recv().is_err());
        assert_eq!(counters.events.load(Relaxed), 0);
    }

    #[test]
    fn socket_peer_identity_comes_from_the_kernel() {
        let (a, _b) = std::os::unix::net::UnixStream::pair().unwrap();
        assert_eq!(peer_uid(&a).unwrap(), unsafe { libc::geteuid() });
    }

    #[test]
    fn socket_handshake_rejects_wrong_peer_and_invalid_protocol() {
        use std::io::Write;
        let (client, mut server) = std::os::unix::net::UnixStream::pair().unwrap();
        let uid = unsafe { libc::geteuid() };
        assert!(verify_collector(&client, uid.wrapping_add(1)).is_err());
        server.write_all(b"NOPE").unwrap();
        assert!(verify_collector(&client, uid).is_err());
        server.write_all(b"MIO5").unwrap();
        assert!(verify_collector(&client, uid).is_ok());
    }

    /// A real hub, accept loop, socket and trace loop around a fake tracer, in a temp dir.
    struct Live { dir: std::path::PathBuf, sock: std::path::PathBuf, hub: Arc<crate::linux_collector::Hub>, stop: Arc<std::sync::atomic::AtomicBool> }
    impl Live {
        fn start(name: &str, tracer_body: &str) -> Live {
            use crate::linux_collector::*;
            let dir = crate::bench::test_root().join(format!("mapio-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("proc/77/fd")).unwrap();
            let data = dir.join("f.dat");
            std::fs::write(&data, b"x").unwrap();
            std::os::unix::fs::symlink(&data, dir.join("proc/77/fd/9")).unwrap();
            let script = dir.join("fake.sh");
            std::fs::write(&script, format!("#!/bin/sh\n{tracer_body}\n")).unwrap();
            let sock = dir.join("collector.sock");
            let listener = bind_private_socket(&sock, 0o600, None).unwrap();
            let hub = Arc::new(Hub::default());
            let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
            { let hub = hub.clone(); std::thread::spawn(move || accept_loop(listener, hub)); }
            let cfg = TraceCfg { program: "/bin/sh".into(), args: vec![script.to_str().unwrap().into()], poll: Duration::from_millis(20),
                idle_stop: Duration::from_millis(100), ready_timeout: Duration::from_millis(600), backoff_max: Duration::from_millis(100), canary_dir: Some(dir.clone()) };
            { let (hub, stop, proc_root) = (hub.clone(), stop.clone(), dir.join("proc")); std::thread::spawn(move || trace_forever(&cfg, &hub, &proc_root, 1, &stop)); }
            Live { dir, sock, hub, stop }
        }
    }
    impl Drop for Live { fn drop(&mut self) { self.stop.store(true, Relaxed); let _ = std::fs::remove_dir_all(&self.dir); } }

    const TRACER: &str = "echo READY\nwhile :; do echo 'R 1 3 1'; echo 'W 1 3 1'; echo 'R 77 9 100'; sleep 0.02; done";
    fn uid() -> libc::uid_t { unsafe { libc::geteuid() } }
    fn wait_for(what: &str, mut f: impl FnMut() -> bool) {
        let t = std::time::Instant::now();
        while !f() { assert!(t.elapsed() < Duration::from_secs(5), "timed out waiting for {what}"); std::thread::sleep(Duration::from_millis(10)); }
    }

    #[test]
    fn quiet_pause_on_a_live_stream_is_acknowledged_only_after_tracing_stopped_and_resume_restores_events() {
        use crate::linux_collector::Tracing;
        let live = Live::start("quiet-live", TRACER);
        let mut stream = connect_collector_at(&live.sock, uid()).unwrap();
        let counters = crate::capture_types::Counters::default();
        let (tx, rx) = crossbeam_channel::bounded(1024);
        wait_for("first event", || { ingest_one(&mut stream, &tx, &counters).unwrap(); rx.try_recv().is_ok() });
        assert_eq!(live.hub.state(), Tracing::Attached);
        let mut conn = Some(stream);
        let out = pause_collector(&mut conn, &live.sock, uid(), Duration::from_secs(5));
        assert_eq!(out, PauseOutcome::Stopped);
        assert_eq!(live.hub.state(), Tracing::Idle, "the ack must not precede the tracer exit");
        // resume on the same connection: no new handshake is required, events flow again
        request_resume(conn.as_mut().unwrap()).unwrap();
        let mut stream = conn.take().unwrap();
        while rx.try_recv().is_ok() {}
        wait_for("events after resume", || { ingest_one(&mut stream, &tx, &counters).unwrap(); rx.try_recv().is_ok() });
    }

    #[test]
    fn quiet_pause_without_a_stream_connects_just_to_pause_and_still_needs_the_ack() {
        let live = Live::start("quiet-fresh", TRACER);
        let mut conn = None;
        assert_eq!(pause_collector(&mut conn, &live.sock, uid(), Duration::from_secs(5)), PauseOutcome::Stopped);
        assert!(conn.is_some());
        // the collector holds no tracer for a paused-only desktop
        wait_for("idle", || live.hub.state() == crate::linux_collector::Tracing::Idle);
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(live.hub.state(), crate::linux_collector::Tracing::Idle);
    }

    #[test]
    fn quiet_pause_outcomes_when_no_collector_is_expected_or_it_is_unreachable() {
        let dir = crate::bench::test_root().join(format!("mapio-quiet-gone-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("c.sock");
        let t = Duration::from_millis(300);
        // no socket at all: nothing is expected
        assert_eq!(pause_collector(&mut None, &sock, uid(), t), PauseOutcome::NotExpected);
        // a socket file nobody listens on (crashed collector): unreachable, so the run must be refused
        drop(crate::linux_collector::bind_private_socket(&sock, 0o600, None).unwrap());
        assert!(matches!(pause_collector(&mut None, &sock, uid(), t), PauseOutcome::Unreachable(_)));
        // a listener that accepts but never acknowledges
        let _ = std::fs::remove_file(&sock);
        let listener = crate::linux_collector::bind_private_socket(&sock, 0o600, None).unwrap();
        let hold = std::thread::spawn(move || { let c = listener.accept().unwrap(); std::thread::sleep(Duration::from_millis(800)); drop(c); });
        assert!(matches!(pause_collector(&mut None, &sock, uid(), t), PauseOutcome::Unreachable(m) if m.contains("did not confirm")));
        // a peer with the wrong uid is not trusted
        assert!(matches!(pause_collector(&mut None, &sock, uid().wrapping_add(1), t), PauseOutcome::Unreachable(m) if m.contains("wrong uid")));
        hold.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn link_pauses_for_a_benchmark_acknowledges_and_resumes_capture() {
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        let live = Live::start("link", TRACER);
        let (paused, pending) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let outcome: Arc<std::sync::Mutex<Option<PauseOutcome>>> = Arc::default();
        let capturing = Arc::new(AtomicBool::new(false));
        let counters = Arc::new(crate::capture_types::Counters::default());
        let (tx, rx) = crossbeam_channel::bounded(4096);
        let done = Arc::new(AtomicBool::new(false));
        let worker = {
            let (paused, pending, outcome, capturing, counters, done, sock) = (paused.clone(), pending.clone(), outcome.clone(), capturing.clone(), counters.clone(), done.clone(), live.sock.clone());
            std::thread::spawn(move || {
                let mut link = Link::new(&sock, uid());
                let (p, a) = ({ let paused = paused.clone(); move || paused.load(SeqCst) }, { let pending = pending.clone(); move || pending.load(SeqCst) });
                let settle = { let (outcome, pending) = (outcome.clone(), pending.clone()); move |o: &PauseOutcome| { *outcome.lock().unwrap() = Some(o.clone()); pending.store(false, SeqCst); } };
                let status = { let capturing = capturing.clone(); move |c: bool, _bad: bool| capturing.store(c, SeqCst) };
                let hooks = LinkHooks { paused: &p, ack_pending: &a, settle: &settle, status: &status };
                while !done.load(SeqCst) { let wait = link.step(&hooks, &tx, &counters, Duration::from_secs(5)); std::thread::sleep(wait); }
            })
        };
        wait_for("capture", || capturing.load(SeqCst) && rx.try_recv().is_ok());
        pending.store(true, SeqCst);
        paused.store(true, SeqCst);
        wait_for("ack", || outcome.lock().unwrap().is_some());
        assert_eq!(*outcome.lock().unwrap(), Some(PauseOutcome::Stopped));
        assert_eq!(live.hub.state(), crate::linux_collector::Tracing::Idle);
        assert!(!capturing.load(SeqCst));
        paused.store(false, SeqCst);
        while rx.try_recv().is_ok() {}
        wait_for("events after the benchmark", || rx.try_recv().is_ok());
        assert!(capturing.load(SeqCst));
        paused.store(true, SeqCst); // ends the blocking read loop; no ack is pending
        done.store(true, SeqCst);
        worker.join().unwrap();
    }

    #[test]
    fn attach_failure_reaches_the_connecting_desktop_with_the_reason() {
        let live = Live::start("attach-fail", "echo 'ERROR: bpftrace needs CAP_BPF' >&2\nexit 1");
        let err = connect_collector_at(&live.sock, uid()).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::ConnectionRefused);
        assert!(err.to_string().contains("CAP_BPF"), "{err}");
    }

    #[test]
    fn stale_or_foreign_stopped_frames_never_count_as_the_acknowledgement() {
        use crate::linux_collector_protocol::{write_status, Status};
        use std::io::Read;
        let (mut client, mut server) = UnixStream::pair().unwrap();
        let t = std::thread::spawn(move || {
            let mut cmd = [0u8; 9];
            server.read_exact(&mut cmd).unwrap();
            let nonce = u64::from_be_bytes(cmd[1..].try_into().unwrap());
            // an older acknowledgement, one without a nonce, then the real one
            write_status(&mut server, &Status { state: "stopped".into(), nonce: Some(nonce.wrapping_add(1)), ..Default::default() }).unwrap();
            write_status(&mut server, &Status { state: "stopped".into(), nonce: None, ..Default::default() }).unwrap();
            std::thread::sleep(Duration::from_millis(100));
            write_status(&mut server, &Status { state: "stopped".into(), nonce: Some(nonce), ..Default::default() }).unwrap();
        });
        let started = std::time::Instant::now();
        request_stopped(&mut client, Duration::from_secs(5)).unwrap();
        assert!(started.elapsed() >= Duration::from_millis(90), "the stale frames were skipped, not accepted");
        t.join().unwrap();
        // only stale frames: the request times out
        let (mut client, mut server) = UnixStream::pair().unwrap();
        let t = std::thread::spawn(move || {
            let mut cmd = [0u8; 9];
            server.read_exact(&mut cmd).unwrap();
            write_status(&mut server, &Status { state: "stopped".into(), nonce: Some(1), ..Default::default() }).unwrap();
            std::thread::sleep(Duration::from_millis(400));
        });
        assert!(request_stopped(&mut client, Duration::from_millis(250)).is_err());
        t.join().unwrap();
    }

    #[test]
    fn a_socket_the_user_cannot_reach_is_permission_denied_not_no_collector() {
        if uid() == 0 { return; } // root can open anything
        use std::os::unix::fs::PermissionsExt;
        let dir = crate::bench::test_root().join(format!("mapio-perm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let inner = dir.join("run");
        std::fs::create_dir_all(&inner).unwrap();
        let sock = inner.join("collector.sock");
        let _listener = crate::linux_collector::bind_private_socket(&sock, 0o660, None).unwrap();
        std::fs::set_permissions(&inner, std::fs::Permissions::from_mode(0o000)).unwrap();
        let out = pause_collector(&mut None, &sock, uid(), Duration::from_millis(200));
        std::fs::set_permissions(&inner, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(matches!(&out, PauseOutcome::PermissionDenied(m) if m.contains("mapio group")), "{out:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn waiting_for_the_handshake_ends_when_a_benchmark_wants_the_connection() {
        let dir = crate::bench::test_root().join(format!("mapio-cancel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("c.sock");
        let listener = crate::linux_collector::bind_private_socket(&sock, 0o600, None).unwrap();
        let hold = std::thread::spawn(move || { let c = listener.accept().unwrap(); std::thread::sleep(Duration::from_secs(2)); drop(c); });
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let started = std::time::Instant::now();
        let r = std::thread::scope(|s| {
            s.spawn(|| { std::thread::sleep(Duration::from_millis(300)); cancel.store(true, Relaxed); });
            connect_cancelable(&sock, uid(), &|| cancel.load(Relaxed), Duration::from_secs(25))
        });
        assert_eq!(r.unwrap_err().kind(), io::ErrorKind::Interrupted);
        assert!(started.elapsed() < Duration::from_secs(2));
        hold.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
