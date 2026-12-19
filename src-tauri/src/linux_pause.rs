//! Telling the Linux collector to stop tracing before a run, and watching that it stays stopped. Not behind the GUI gate:
//! `mapio-bench` uses it too, so a command-line run is paused and recorded like a GUI run.

use crate::linux_collector_protocol::{self, Message};
use std::{io, os::unix::net::UnixStream, path::Path, sync::atomic::Ordering::Relaxed};

pub const COLLECTOR_SOCKET: &str = "/run/mapio/collector.sock";

pub fn peer_uid(stream: &UnixStream) -> io::Result<libc::uid_t> {
    use std::os::fd::AsRawFd;
    let mut credentials = std::mem::MaybeUninit::<libc::ucred>::uninit();
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: the socket is live, and credentials and len point to writable buffers of the declared size.
    let result = unsafe { libc::getsockopt(stream.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, credentials.as_mut_ptr().cast(), &mut len) };
    if result != 0 { return Err(io::Error::last_os_error()); }
    if len as usize != std::mem::size_of::<libc::ucred>() { return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid peer credentials")); }
    // SAFETY: successful getsockopt returned the full ucred structure.
    Ok(unsafe { credentials.assume_init() }.uid)
}

/// Where a quiet run stands with the collector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PauseOutcome {
    /// The collector confirmed it is not tracing.
    Stopped,
    /// No collector socket exists, so none is expected: nothing is tracing on this machine's behalf.
    NotExpected,
    /// A collector socket exists but did not acknowledge: the run must not start.
    Unreachable(String),
    /// The socket exists but this user may not open it (not in the `mapio` group): the run must not start.
    PermissionDenied(String),
}

pub const NOT_IN_GROUP: &str = "this user may not open the collector socket: add yourself to the mapio group (sudo usermod -aG mapio $USER), then log out and in";

fn next_nonce() -> u64 {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1);
    seed.wrapping_add(N.fetch_add(1, Relaxed))
}

/// Ask the collector to stop tracing for this connection and wait for its `stopped` acknowledgement. The collector
/// sends that only after the tracer process has exited. Events and the handshake that race with the request are skipped.
/// Only an acknowledgement that echoes this request's nonce counts: an older `stopped` frame still in the socket
/// buffer, or one meant for an earlier pause, is skipped.
pub fn request_stopped(stream: &mut UnixStream, timeout: std::time::Duration) -> io::Result<()> {
    use linux_collector_protocol::Message;
    let nonce = next_nonce();
    linux_collector_protocol::write_pause(&mut *stream, nonce)?;
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() { return Err(io::Error::new(io::ErrorKind::TimedOut, "collector did not acknowledge the pause")); }
        stream.set_read_timeout(Some(left))?;
        let message = linux_collector_protocol::read_message(&mut *stream);
        stream.set_read_timeout(None)?;
        match message {
            Ok(Message::Status(s)) if s.state == "stopped" && s.nonce == Some(nonce) => return Ok(()),
            Ok(_) => {}
            Err(e) => return Err(e),
        }
    }
}

pub fn request_resume(stream: &mut UnixStream) -> io::Result<()> { linux_collector_protocol::write_resume(stream) }

/// Stop the collector's tracing before a benchmark. Uses the live connection when there is one, otherwise connects
/// just to pause (peer uid still verified, no handshake needed). The connection is kept in `conn` for the resume.
pub fn pause_collector(conn: &mut Option<UnixStream>, path: &Path, expected_uid: libc::uid_t, timeout: std::time::Duration) -> PauseOutcome {
    if let Some(stream) = conn.as_mut() {
        if request_stopped(stream, timeout).is_ok() { return PauseOutcome::Stopped; }
        *conn = None; // the collector restarted or hung up: fall through to a fresh connection
    }
    // `exists()` would turn "cannot look" into "not there": a user outside the mapio group cannot even see the socket.
    match std::fs::symlink_metadata(path) {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return PauseOutcome::NotExpected,
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => return PauseOutcome::PermissionDenied(NOT_IN_GROUP.into()),
        Err(e) => return PauseOutcome::Unreachable(format!("cannot look for the collector socket: {e}")),
    }
    let mut stream = match UnixStream::connect(path) {
        Ok(s) => s,
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => return PauseOutcome::PermissionDenied(NOT_IN_GROUP.into()),
        Err(e) => return PauseOutcome::Unreachable(format!("cannot connect to the collector: {e}")),
    };
    match peer_uid(&stream) {
        Ok(uid) if uid == expected_uid => {}
        Ok(_) => return PauseOutcome::Unreachable("collector socket peer has the wrong uid".into()),
        Err(e) => return PauseOutcome::Unreachable(e.to_string()),
    }
    match request_stopped(&mut stream, timeout) {
        Ok(()) => { *conn = Some(stream); PauseOutcome::Stopped }
        Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => PauseOutcome::Unreachable("the collector did not confirm it stopped tracing in time: another MapIO desktop probably has live tracking on; pause or close it".into()),
        Err(e) => PauseOutcome::Unreachable(format!("collector did not confirm it stopped tracing: {e}")),
    }
}

/// Read a paused connection until it ends: a `resumed_by_other` notice goes to `on_resumed`, a broken connection to
/// `on_lost` (the collector confirmed it was stopped, then the link failed: whether it traced since is unknown).
pub fn watch_paused(mut stream: UnixStream, on_resumed: impl Fn(&str) + Send + 'static, on_lost: impl Fn() + Send + Sync + 'static) {
    let on_lost = std::sync::Arc::new(on_lost);
    let lost = on_lost.clone();
    let spawned = std::thread::Builder::new().name("mapio-collector-watch".into()).spawn(move || loop {
        match linux_collector_protocol::read_message(&mut stream) {
            Ok(Message::Status(s)) if s.state == "resumed_by_other" => on_resumed(s.detail.as_deref().unwrap_or("no detail")),
            Ok(_) => {}
            Err(_) => { lost(); break; }
        }
    });
    // Nobody is watching the link: whether the collector stays stopped is unknown, which is what "lost" records.
    if spawned.is_err() { on_lost(); }
}

impl From<&PauseOutcome> for crate::quiet::CollectorAck {
    fn from(outcome: &PauseOutcome) -> Self {
        match outcome {
            PauseOutcome::Stopped => Self::Stopped,
            PauseOutcome::NotExpected => Self::NoSocket,
            PauseOutcome::Unreachable(_) => Self::Unreachable,
            PauseOutcome::PermissionDenied(_) => Self::PermissionDenied,
        }
    }
}

/// One line for the terminal: what the pause found.
pub fn describe(outcome: &PauseOutcome) -> String {
    match outcome {
        PauseOutcome::Stopped => "the collector confirmed it stopped tracing".into(),
        PauseOutcome::NotExpected => "no collector socket; nothing to pause".into(),
        PauseOutcome::Unreachable(m) | PauseOutcome::PermissionDenied(m) => format!("refused: {m}"),
    }
}

/// For the command line: pause the collector before a run and settle the quiet gate's acknowledgement with the outcome,
/// so the run record says `confirmed_stopped`, `no_socket`, or refuses the run. The outcome is printed to stderr. The
/// connection stays open and watched for the whole process: it stays paused, but the collector keeps tracing for any other
/// desktop, and the run is flagged `collector_interference` if one makes it trace or the link breaks.
pub fn pause_for_cli(path: &Path, expected_uid: libc::uid_t, timeout: std::time::Duration) -> PauseOutcome {
    use crate::quiet;
    quiet::begin_with_collector_ack();
    let mut conn = None;
    let outcome = pause_collector(&mut conn, path, expected_uid, timeout);
    eprintln!("mapio-bench: collector: {}", describe(&outcome));
    quiet::set_collector_ack((&outcome).into());
    if let Some(stream) = conn { watch_paused(stream, quiet::note_tracing_resumed_by_other, quiet::note_link_lost); }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux_collector_protocol::{write_status, Status};
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn a_watched_pause_reports_resume_notices_and_a_lost_link() {
        let (client, mut server) = UnixStream::pair().unwrap();
        let (tx, rx) = mpsc::channel::<String>();
        let (txr, txl) = (std::sync::Mutex::new(tx.clone()), std::sync::Mutex::new(tx));
        watch_paused(client, move |d| { let _ = txr.lock().unwrap().send(format!("resumed:{d}")); }, move || { let _ = txl.lock().unwrap().send("lost".into()); });
        write_status(&mut server, &Status { state: "attached".into(), ..Default::default() }).unwrap();
        write_status(&mut server, &Status { state: "resumed_by_other".into(), detail: Some("tracing is on".into()), ..Default::default() }).unwrap();
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), "resumed:tracing is on", "other statuses are ignored");
        drop(server);
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), "lost");
    }

    #[test]
    fn a_timeout_names_the_other_desktop_and_outcomes_map_to_acks() {
        use crate::quiet::CollectorAck;
        use std::io::Read;
        let dir = crate::bench::test_root().join(format!("mapio-pause-timeout-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("c.sock");
        let listener = crate::linux_collector::bind_private_socket(&sock, 0o600, None).unwrap();
        let t = std::thread::spawn(move || { let mut c = listener.accept().unwrap().0; let mut b = [0u8; 9]; let _ = c.read_exact(&mut b); std::thread::sleep(Duration::from_millis(600)); });
        let out = pause_collector(&mut None, &sock, unsafe { libc::geteuid() }, Duration::from_millis(250));
        assert!(matches!(&out, PauseOutcome::Unreachable(m) if m.contains("another MapIO desktop") && m.contains("pause or close")), "{out:?}");
        assert!(describe(&out).starts_with("refused:"));
        assert_eq!(CollectorAck::from(&out), CollectorAck::Unreachable);
        assert_eq!(CollectorAck::from(&PauseOutcome::Stopped), CollectorAck::Stopped);
        assert_eq!(CollectorAck::from(&PauseOutcome::NotExpected), CollectorAck::NoSocket);
        assert_eq!(CollectorAck::from(&PauseOutcome::PermissionDenied("x".into())), CollectorAck::PermissionDenied);
        t.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
