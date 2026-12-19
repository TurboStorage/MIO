//! The root collector's block-trace loop (CAP-04-014). While a desktop is connected and not paused, it starts the private
//! tracefs instance (`blk_trace::Session`), reads `trace_pipe` with a poll so a pause or a shutdown is noticed within
//! 200 ms, and sends one `block_hist` second to every desktop each second. When nothing is wanted it stops tracing:
//! the instance is turned off and removed, so a benchmark that pauses the collector never runs with block tracing on.

use std::io::Read;
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::blk_trace::{self, Aggregator, Session};
use crate::linux_collector::Hub;

/// Where tracefs is mounted, newest layout first; the first one with an `instances` folder is used.
const TRACEFS: &[&str] = &["/sys/kernel/tracing", "/sys/kernel/debug/tracing"];

static SHUTDOWN: AtomicBool = AtomicBool::new(false);
static FINISHED: AtomicBool = AtomicBool::new(false);

extern "C" fn on_exit_signal(_sig: libc::c_int) {
    // Only an atomic store: async-signal-safe. The block loop sees it and removes its instance.
    SHUTDOWN.store(true, SeqCst);
}

/// SIGTERM and SIGINT ask the block loop to stop, so the collector can remove its tracefs instance before it exits.
/// Installed only by the collector's traced modes (not `--source stdin`).
pub fn install_exit_handlers() {
    // SAFETY: the handler is a plain function that only stores to an atomic flag.
    unsafe {
        libc::signal(libc::SIGTERM, on_exit_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGINT, on_exit_signal as *const () as libc::sighandler_t);
    }
}

/// True once a termination signal arrived.
pub fn exit_requested() -> bool { SHUTDOWN.load(SeqCst) }

/// True once `run` has returned (its instance is removed).
pub fn finished() -> bool { FINISHED.load(SeqCst) }

fn now_sec() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) }

/// Runs until a termination signal: traces while a desktop wants tracing, stops (and removes the instance) when none does.
pub fn run(hub: Arc<Hub>) {
    let root = blk_trace::tracefs_root(TRACEFS);
    loop {
        if SHUTDOWN.load(SeqCst) { break; }
        if !hub.wanted() {
            std::thread::sleep(Duration::from_millis(500));
            continue;
        }
        let Some(root) = root.as_ref() else {
            eprintln!("mapio-collector: block trace unavailable: no tracefs instances folder under {TRACEFS:?}");
            std::thread::sleep(Duration::from_secs(30));
            continue;
        };
        match Session::start(root) {
            Ok(session) => {
                read_while_wanted(&session, &hub);
                if let Err(e) = session.stop() { eprintln!("mapio-collector: could not remove the block trace instance: {e}"); }
            }
            Err(e) => {
                eprintln!("mapio-collector: block trace not started: {e}");
                std::thread::sleep(Duration::from_secs(5));
            }
        }
    }
    FINISHED.store(true, SeqCst);
}

/// Reads the instance's trace_pipe until nothing is wanted or a shutdown is requested. The pipe is closed on return, so
/// the caller can remove the instance.
fn read_while_wanted(session: &Session, hub: &Hub) {
    let pipe = session.instance.join("trace_pipe");
    let mut file = match std::fs::File::open(&pipe) {
        Ok(f) => f,
        Err(e) => { eprintln!("mapio-collector: cannot read {}: {e}", pipe.display()); return; }
    };
    let fd = file.as_raw_fd();
    let mut agg = Aggregator::default();
    let mut carry: Vec<u8> = Vec::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut last_flush = Instant::now();
    loop {
        if SHUTDOWN.load(SeqCst) || !hub.wanted() { break; }
        let mut pfd = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
        // SAFETY: one pollfd that lives for this call, on the descriptor this function owns; 200 ms timeout.
        let ready = unsafe { libc::poll(&mut pfd, 1, 200) };
        if ready < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted { continue; }
            eprintln!("mapio-collector: block trace poll failed: {}", std::io::Error::last_os_error());
            break;
        }
        if ready > 0 && pfd.revents & libc::POLLIN != 0 {
            match file.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    carry.extend_from_slice(&buf[..n]);
                    if let Some(end) = carry.iter().rposition(|&b| b == b'\n') {
                        let text = String::from_utf8_lossy(&carry[..end]).into_owned();
                        for line in text.split('\n') {
                            if let Some(parsed) = blk_trace::parse_line(line) { agg.feed(parsed); }
                        }
                        carry.drain(..=end);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => { eprintln!("mapio-collector: block trace read failed: {e}"); break; }
            }
        }
        if last_flush.elapsed() >= Duration::from_secs(1) {
            last_flush = Instant::now();
            hub.publish_block_hist(&agg.flush(now_sec()));
        }
    }
}
