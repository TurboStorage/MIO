//! Linux collector: turns kernel read/write syscall traces into protocol events for the desktop.
//!
//! The privileged part is only the trace source (bpftrace, run as root). Everything else here is
//! plain std code that is tested with fixtures: line parsing, path resolution, the socket hub.
//! Only regular-file reads and writes with a resolvable absolute path are reported; sockets,
//! pipes, devices (not regular files) and /proc, /sys paths are dropped and counted.

use crate::spill::Spill;
use crate::linux_collector_protocol::{write_attach_failure, write_event, write_handshake, write_status, Event, EventCategory, EventSource, Operation, Status, CMD_KILL, CMD_PAUSE, CMD_PROBE, CMD_RESUME};
use std::{
    collections::VecDeque,
    io::{self, BufRead, Read, Write},
    os::unix::{fs::{DirBuilderExt, MetadataExt, PermissionsExt}, net::{UnixListener, UnixStream}},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::{Relaxed, SeqCst}}, Arc, Condvar, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// bpftrace program. Each line printed is `R|W pid fd bytes`; BEGIN prints `READY` once every probe is attached, which is
/// the only signal the collector accepts that tracing is live. The fd is stored plus one at entry because
/// fd 0 is valid and an absent map key reads as 0. Vectored I/O, io_uring and mmap are not traced.
/// bpftrace's own printf is a write(2); tracing it would feed back into itself and flood the buffer, so the
/// script remembers its own pid in BEGIN and never records that process.
const SCRIPT_TEMPLATE: &str = r#"
BEGIN { @self = pid; printf("READY\n"); }
tracepoint:syscalls:sys_enter_read,tracepoint:syscalls:sys_enter_pread64 /pid != @self/ { @rfd[tid] = args->fd + 1; }
tracepoint:syscalls:sys_exit_read,tracepoint:syscalls:sys_exit_pread64 /@rfd[tid] != 0 && args->ret > 0/ { printf("R %d %d %d\n", pid, @rfd[tid] - 1, args->ret); }
tracepoint:syscalls:sys_exit_read,tracepoint:syscalls:sys_exit_pread64 /@rfd[tid] != 0/ { delete(@rfd[tid]); }
tracepoint:raw_syscalls:sys_enter /pid != @self && (args->id == WRITE_NR || args->id == PWRITE64_NR)/ { @wfd[tid] = args->args[0] + 1; }
tracepoint:syscalls:sys_exit_write,tracepoint:syscalls:sys_exit_pwrite64 /@wfd[tid] != 0 && args->ret > 0/ { printf("W %d %d %d\n", pid, @wfd[tid] - 1, args->ret); }
tracepoint:syscalls:sys_exit_write,tracepoint:syscalls:sys_exit_pwrite64 /@wfd[tid] != 0/ { delete(@wfd[tid]); }
tracepoint:syscalls:sys_enter_openat /pid != @self && (args->flags & 64) != 0/ { @cpath[tid] = str(args->filename); }
tracepoint:syscalls:sys_exit_openat /@cpath[tid] != "" && args->ret >= 0/ { printf("C %d %s\n", pid, @cpath[tid]); }
tracepoint:syscalls:sys_exit_openat /@cpath[tid] != ""/ { delete(@cpath[tid]); }
tracepoint:syscalls:sys_enter_unlinkat /pid != @self/ { @dpath[tid] = str(args->pathname); }
tracepoint:syscalls:sys_exit_unlinkat /@dpath[tid] != "" && args->ret == 0/ { printf("D %d %s\n", pid, @dpath[tid]); }
tracepoint:syscalls:sys_exit_unlinkat /@dpath[tid] != ""/ { delete(@dpath[tid]); }
tracepoint:syscalls:sys_enter_renameat2 /pid != @self/ { @mpath[tid] = str(args->newname); }
tracepoint:syscalls:sys_exit_renameat2 /@mpath[tid] != "" && args->ret == 0/ { printf("M %d %s\n", pid, @mpath[tid]); }
tracepoint:syscalls:sys_exit_renameat2 /@mpath[tid] != ""/ { delete(@mpath[tid]); }
"#;

/// Syscall numbers for write and pwrite64 (the sys_enter_write tracepoint misses most writes on kernel 7.0, so the
/// write fd is taken from raw_syscalls:sys_enter, which needs the numbers).
#[cfg(target_arch = "x86_64")]
const WRITE_NRS: (&str, &str) = ("1", "18");
#[cfg(target_arch = "aarch64")]
const WRITE_NRS: (&str, &str) = ("64", "68");

/// The bpftrace program with this architecture's syscall numbers filled in.
pub fn script() -> String {
    SCRIPT_TEMPLATE.replace("WRITE_NR", WRITE_NRS.0).replace("PWRITE64_NR", WRITE_NRS.1)
}

#[derive(Debug, PartialEq, Eq)]
pub struct Sample { pub op: Operation, pub pid: u32, pub fd: i32, pub bytes: u32 }

pub fn parse_line(line: &str) -> Option<Sample> {
    let mut it = line.split_whitespace();
    let op = match it.next()? { "R" => Operation::Read, "W" => Operation::Write, _ => return None };
    let pid: u32 = it.next()?.parse().ok()?;
    let fd: i32 = it.next()?.parse().ok()?;
    let bytes: u64 = it.next()?.parse().ok()?;
    if it.next().is_some() || pid == 0 || fd < 0 || bytes == 0 { return None; }
    Some(Sample { op, pid, fd, bytes: bytes.min(u32::MAX as u64) as u32 })
}

/// Parses metadata trace lines (`C <pid> <path>`, `D <pid> <path>`, `M <pid> <path>`).
pub fn parse_metadata_line(line: &str) -> Option<(Operation, u32, String)> {
    let line = line.trim_end_matches(['\r', '\n']);
    let (tag, rest) = line.split_once(' ')?;
    let op = match tag {
        "C" => Operation::Create,
        "D" => Operation::Delete,
        "M" => Operation::Rename,
        _ => return None,
    };
    let (pid_str, path) = rest.split_once(' ')?;
    let pid: u32 = pid_str.parse().ok()?;
    if pid == 0 || !path.starts_with('/') || path.contains('\0') || path.len() > 4096 || is_noise(path) {
        return None;
    }
    Some((op, pid, path.to_string()))
}

/// bpftrace reports ring-buffer overruns as "Lost N events" (sometimes prefixed "WARNING:").
pub fn parse_lost(line: &str) -> Option<u64> {
    let rest = &line[line.find("Lost ")? + 5..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() || !rest[digits.len()..].trim_start().starts_with("events") { return None; }
    digits.parse().ok()
}

/// Paths that are not user file activity (kernel pseudo files, devices, the collector's own socket).
fn is_noise(path: &str) -> bool {
    ["/proc/", "/sys/", "/run/mapio/"].iter().any(|p| path.starts_with(p))
        || path.ends_with(" (deleted)")
}

/// Resolve `/proc/<pid>/fd/<fd>` to an absolute path, only when it is a regular file.
pub fn resolve_path(proc_root: &Path, pid: u32, fd: i32) -> Option<String> {
    let link = proc_root.join(pid.to_string()).join("fd").join(fd.to_string());
    if !std::fs::metadata(&link).ok()?.is_file() { return None; }
    let target = std::fs::read_link(&link).ok()?;
    let s = target.to_str()?;
    if !s.starts_with('/') || s.contains('\0') || s.len() > 4096 || is_noise(s) { return None; }
    Some(s.to_string())
}

/// Absolute paths the privileged helper may run as bpftrace. PATH is never searched: the helper runs as root.
pub const BPFTRACE_ALLOWLIST: [&str; 2] = ["/usr/bin/bpftrace", "/usr/sbin/bpftrace"];

/// First candidate that is a regular, executable file owned by `owner_uid` and not writable by group or others.
/// Refuses (Err) when none qualifies, so a planted or loosened binary is never run as root.
pub fn resolve_trusted_exe(candidates: &[&str], owner_uid: u32) -> Result<PathBuf, String> {
    let mut why = Vec::new();
    for c in candidates {
        match std::fs::metadata(c) {
            Err(e) => why.push(format!("{c}: {e}")),
            Ok(m) if !m.is_file() => why.push(format!("{c}: not a regular file")),
            Ok(m) if m.uid() != owner_uid => why.push(format!("{c}: owned by uid {}, expected {owner_uid}", m.uid())),
            Ok(m) if m.mode() & 0o022 != 0 => why.push(format!("{c}: writable by group or others")),
            Ok(m) if m.mode() & 0o111 == 0 => why.push(format!("{c}: not executable")),
            Ok(_) => return Ok(PathBuf::from(c)),
        }
    }
    Err(format!("no trusted executable found ({})", why.join("; ")))
}

pub fn lookup_gid(name: &str) -> Option<u32> {
    let g = std::ffi::CString::new(name).ok()?;
    // SAFETY: g is a valid NUL-terminated string; getgrnam returns null or a pointer valid until the next call.
    let gr = unsafe { libc::getgrnam(g.as_ptr()) };
    // SAFETY: gr is non-null here.
    if gr.is_null() { None } else { Some(unsafe { (*gr).gr_gid }) }
}

/// Bind a unix socket without ever exposing it with default permissions: the socket is created inside a private
/// 0700 directory next to `path`, given its final mode and group there, and only then renamed into place.
pub fn bind_private_socket(path: &Path, mode: u32, gid: Option<u32>) -> io::Result<UnixListener> {
    let parent = path.parent().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "socket path has no directory"))?;
    let tmp = parent.join(format!(".bind-{}", std::process::id()));
    if let Ok(m) = std::fs::symlink_metadata(&tmp) {
        if m.is_dir() { std::fs::remove_dir_all(&tmp)?; } else { std::fs::remove_file(&tmp)?; }
    }
    std::fs::DirBuilder::new().mode(0o700).create(&tmp)?;
    let result = (|| {
        let staged = tmp.join("s");
        let listener = UnixListener::bind(&staged)?;
        std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(mode))?;
        if let Some(gid) = gid {
            let c = std::ffi::CString::new(staged.to_str().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "non-UTF-8 socket path"))?)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "socket path contains NUL"))?;
            // SAFETY: c is a valid path string; uid u32::MAX means "unchanged".
            if unsafe { libc::chown(c.as_ptr(), u32::MAX, gid) } != 0 { return Err(io::Error::last_os_error()); }
        }
        std::fs::rename(&staged, path)?;
        Ok(listener)
    })();
    let _ = std::fs::remove_dir_all(&tmp);
    result
}

#[derive(Default)]
pub struct Stats {
    pub sent: AtomicU64,
    /// Samples deliberately not reported (sockets, pipes, vanished files, pseudo files): a filter count, not a loss.
    pub unresolved: AtomicU64,
    /// Events the tracer reported losing ("Lost N events", or the kernel ring buffer's own counter): the ring was full.
    pub lost_events: AtomicU64,
    /// Desktops removed because they were dead or too slow.
    pub dropped_clients: AtomicU64,
    /// Events one connected desktop never got: its queue was full (it reads too slowly), or its connection failed with
    /// events still queued. Counted per event and per desktop, so two slow desktops count the same event twice.
    pub dropped_events: AtomicU64,
    /// Events a full queue wrote to the spill file instead of dropping (they are sent later, in order).
    pub spilled_events: AtomicU64,
}

/// Desktops allowed at once. Further connections are refused, so a local user cannot exhaust the helper.
pub const MAX_CLIENTS: usize = 8;
/// Events one desktop may have waiting before further events are dropped (and counted) for that desktop alone.
pub const QUEUE_CAP: usize = 16384;
/// Control frames (handshake, status, acknowledgement) one desktop may leave unread before it is treated as dead.
const CONTROL_BACKLOG: usize = 256;
/// A desktop that cannot take a single frame in this long is removed. Until then it stays connected and its events are
/// dropped and counted, so a stuck desktop costs the collector one thread and a bounded queue, and no other desktop waits.
const STALL_EVICT: Duration = Duration::from_secs(30);
/// A removed desktop's writer gets this long in total to send what is queued (an attach-failure reason, an acknowledgement)
/// and then ends the connection, whether or not the peer reads.
const DRAIN_DEADLINE: Duration = Duration::from_secs(2);
/// Writer threads allowed at once: the desktops that are connected plus removed ones still draining.
const MAX_WRITERS: usize = 2 * MAX_CLIENTS;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Tracing { #[default] Idle, Starting, Attached }

/// What a desktop's writer thread sends, in order.
enum Out {
    Handshake,
    Status(Status),
    /// The attach-failure frame (carries the reason in place of the handshake).
    Failure(String, Status),
    Event(Arc<Event>),
    /// A message that was spilled to disk: its encoded frame, and whether it is an event (counted like one).
    Raw(Vec<u8>, bool),
    /// The answer to a kill request, on the connection that asked. Only a kill connection gets one.
    Kill(crate::linux_collector_protocol::KillReply),
    /// The capability reply to a probe.
    Probe,
}

struct OutState {
    items: VecDeque<Out>,
    events: usize,
    control: usize,
    closing: bool,
    dead: bool,
    deadline: Option<Instant>,
    /// Messages past the in-memory queue, in order, after everything in `items`. Never dropped: they wait here for the writer.
    spill: Spill,
    /// Events in `spill` (the failure count needs them without reading the file).
    spill_events: u64,
}

/// One desktop's queue. The hub only ever pushes (never writes to a socket), so a desktop that stops reading cannot delay
/// the hub or any other desktop; its own writer thread blocks instead. A full queue never drops a message: the next one
/// goes to this desktop's spill file, and the writer sends the spill after the queued messages, in order.
struct Outbox { state: Mutex<OutState>, cv: Condvar }

/// The frame a spilled message is stored as: one flag byte (1 = an event), then the frame the writer would send.
fn spilled_frame(m: &Out, is_event: bool) -> Option<Vec<u8>> {
    let enc = encode_batch(std::slice::from_ref(m));
    if enc.failed_at.is_some() {
        return None;
    }
    let mut bytes = Vec::with_capacity(enc.buf.len() + 1);
    bytes.push(u8::from(is_event));
    bytes.extend_from_slice(&enc.buf);
    Some(bytes)
}

/// Whether a message counts as an event (for the queue's cap, the batch count and the failure count).
fn is_event_out(m: &Out) -> bool {
    matches!(m, Out::Event(_) | Out::Raw(_, true))
}

impl Outbox {
    fn new(spill: Spill) -> Arc<Self> {
        Arc::new(Outbox {
            state: Mutex::new(OutState { items: VecDeque::new(), events: 0, control: 0, closing: false, dead: false, deadline: None, spill, spill_events: 0 }),
            cv: Condvar::new(),
        })
    }
    /// Writes one frame to the spill file. False when it could not be written; a lost event is then counted as dropped.
    fn spill_message(st: &mut OutState, frame: Option<Vec<u8>>, is_event: bool, stats: &Stats) -> bool {
        let written = match frame {
            Some(bytes) => st.spill.push(&bytes).is_ok(),
            None => false,
        };
        if written {
            if is_event {
                st.spill_events += 1;
                stats.spilled_events.fetch_add(1, Relaxed);
            }
        } else if is_event {
            stats.dropped_events.fetch_add(1, Relaxed);
        }
        written
    }
    /// Queues one event under the lock: in memory while the queue has room and nothing is spilled, else to the spill file.
    fn queue_event_locked(st: &mut OutState, event: &Arc<Event>, cap: usize, stats: &Stats) -> bool {
        if st.dead || st.closing {
            return false;
        }
        if st.spill.pending() > 0 || st.events >= cap {
            return Self::spill_message(st, spilled_frame(&Out::Event(event.clone()), true), true, stats);
        }
        st.events += 1;
        st.items.push_back(Out::Event(event.clone()));
        true
    }
    /// Queue an event. A full queue spills it (never drops it unless the disk refuses the write). False when not queued.
    fn push_event(&self, event: &Arc<Event>, cap: usize, stats: &Stats) -> bool {
        let mut st = self.state.lock().unwrap();
        let was_empty = st.items.is_empty();
        let queued = Self::queue_event_locked(&mut st, event, cap, stats);
        drop(st);
        if queued && was_empty {
            self.cv.notify_one(); // the writer sleeps only on an empty queue, and checks it under this lock first
        }
        queued
    }
    /// Queue events in order, one lock for all of them. Returns how many were queued (spilled ones count as queued).
    fn push_events(&self, events: &[Arc<Event>], cap: usize, stats: &Stats) -> usize {
        let mut st = self.state.lock().unwrap();
        let was_empty = st.items.is_empty();
        let mut queued = 0;
        for e in events {
            if Self::queue_event_locked(&mut st, e, cap, stats) {
                queued += 1;
            }
        }
        drop(st);
        if queued > 0 && was_empty {
            self.cv.notify_one();
        }
        queued
    }
    /// Queue a control frame. Never refused for being busy (an acknowledgement must not be lost), only for a desktop that
    /// has left `CONTROL_BACKLOG` of them unread, which is dead for practical purposes. While messages are spilled it goes to
    /// the spill file too, so it keeps its place behind them.
    fn push_control(&self, m: Out) -> bool {
        let mut st = self.state.lock().unwrap();
        if st.dead || st.closing {
            return false;
        }
        if st.spill.pending() > 0 {
            let written = match spilled_frame(&m, false) {
                Some(bytes) => st.spill.push(&bytes).is_ok(),
                None => false,
            };
            drop(st);
            self.cv.notify_one();
            return written;
        }
        if st.control >= CONTROL_BACKLOG {
            return false;
        }
        st.control += 1;
        st.items.push_back(m);
        drop(st);
        self.cv.notify_one();
        true
    }
    /// The connection failed: every event still queued or spilled, plus `in_flight` that was being written, never arrived.
    fn fail(&self, stats: &Stats, in_flight: u64) {
        let mut st = self.state.lock().unwrap();
        stats.dropped_events.fetch_add(st.events as u64 + st.spill_events + in_flight, Relaxed);
        st.items.clear();
        st.events = 0;
        st.control = 0;
        st.spill_events = 0;
        let _ = st.spill.clear();
        st.dead = true;
    }
    fn is_dead(&self) -> bool { self.state.lock().unwrap().dead }
    /// Stop accepting messages; the writer sends what is queued and then ends the connection.
    fn close(&self) {
        let mut st = self.state.lock().unwrap();
        if !st.closing { st.deadline = Some(Instant::now() + DRAIN_DEADLINE); }
        st.closing = true;
        drop(st);
        self.cv.notify_all();
    }
    /// Time left to drain once closed (None while the desktop is still connected).
    fn drain_left(&self) -> Option<Duration> {
        self.state.lock().unwrap().deadline.map(|d| d.saturating_duration_since(Instant::now()))
    }
    /// Takes up to `max` messages in order: queued ones first, then the spill. Blocks while there is nothing to send.
    /// `stats` is given by the writer, so a spill that cannot be read is counted as dropped.
    fn take(&self, max: usize, stats: Option<&Stats>) -> Option<Vec<Out>> {
        let max = max.max(1);
        let mut st = self.state.lock().unwrap();
        loop {
            if st.deadline.is_some_and(|d| Instant::now() >= d) {
                st.items.clear();
                st.events = 0;
                st.control = 0;
                st.spill_events = 0;
                let _ = st.spill.clear();
                return None;
            }
            if !st.items.is_empty() {
                let n = st.items.len().min(max);
                let batch: Vec<Out> = st.items.drain(..n).collect();
                for m in &batch {
                    match m {
                        Out::Event(_) => st.events -= 1,
                        Out::Raw(..) => {}
                        _ => st.control -= 1,
                    }
                }
                return Some(batch);
            }
            if st.spill.pending() > 0 {
                let mut batch = Vec::new();
                let mut broken = false;
                while batch.len() < max && st.spill.pending() > 0 {
                    match st.spill.pop() {
                        Ok(Some(bytes)) => match bytes.split_first() {
                            Some((&flag, rest)) => {
                                let is_event = flag == 1;
                                if is_event {
                                    st.spill_events -= 1;
                                }
                                batch.push(Out::Raw(rest.to_vec(), is_event));
                            }
                            None => {
                                broken = true;
                                break;
                            }
                        },
                        Ok(None) => break,
                        Err(_) => {
                            broken = true;
                            break;
                        }
                    }
                }
                if broken {
                    // A spill that cannot be read ends the desktop; what it still held is counted as dropped.
                    if let Some(s) = stats {
                        s.dropped_events.fetch_add(st.spill_events, Relaxed);
                    }
                    st.spill_events = 0;
                    let _ = st.spill.clear();
                    st.dead = true;
                }
                if batch.is_empty() {
                    return None;
                }
                return Some(batch);
            }
            if st.closing || st.dead {
                return None;
            }
            st = self.cv.wait(st).unwrap();
        }
    }
    #[allow(dead_code)] // no caller in the tree yet
    fn next(&self) -> Option<Out> {
        self.take(1, None).and_then(|v| v.into_iter().next())
    }
    /// Like `next`, but takes everything queued (up to `max` messages) in order, so the writer can send it in one go.
    fn next_batch(&self, max: usize, stats: &Stats) -> Option<Vec<Out>> {
        self.take(max, Some(stats))
    }
}

/// Writes to a desktop without ever waiting in the kernel: when the socket is full it polls for room, giving up after
/// `STALL_EVICT` without progress, or at the drain deadline once the desktop has been removed. (A plain blocking write
/// cannot be cut short from outside, which would leave a removed desktop's thread alive for the whole write timeout.)
struct Deadlined<'a> { stream: &'a UnixStream, ob: &'a Outbox }

impl Write for Deadlined<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        use std::os::fd::AsRawFd;
        let stalled_since = Instant::now();
        loop {
            // SAFETY: valid fd and a readable buffer of buf.len() bytes; MSG_DONTWAIT never blocks, MSG_NOSIGNAL avoids SIGPIPE.
            let n = unsafe { libc::send(self.stream.as_raw_fd(), buf.as_ptr().cast(), buf.len(), libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL) };
            if n >= 0 { return Ok(n as usize); }
            let e = io::Error::last_os_error();
            match e.kind() {
                io::ErrorKind::Interrupted => continue,
                io::ErrorKind::WouldBlock => {
                    // Poll in short slices so a desktop removed meanwhile is noticed within one slice.
                    if stalled_since.elapsed() >= STALL_EVICT || self.ob.drain_left().is_some_and(|left| left.is_zero()) {
                        return Err(io::Error::new(io::ErrorKind::TimedOut, "desktop did not take the frame in time"));
                    }
                    let mut p = libc::pollfd { fd: self.stream.as_raw_fd(), events: libc::POLLOUT, revents: 0 };
                    // SAFETY: one valid pollfd on the stack, count 1.
                    unsafe { libc::poll(&mut p, 1, 50) };
                }
                _ => return Err(e),
            }
        }
    }
    fn flush(&mut self) -> io::Result<()> { Ok(()) }
}

/// Messages one writer takes from its queue at a time. Each batch is encoded into one buffer and sent with as few `send`
/// calls as the socket allows, instead of two per event (length, then payload).
const BATCH_MAX: usize = 512;

/// A batch encoded back to back: exactly the bytes sending each message on its own would produce.
struct Encoded {
    buf: Vec<u8>,
    /// The end offset in `buf` of each event frame, in order.
    event_ends: Vec<usize>,
    /// Index of the first message that could not be encoded; `buf` holds the messages before it.
    failed_at: Option<usize>,
}

fn encode_batch(items: &[Out]) -> Encoded {
    let mut buf = Vec::with_capacity(items.len() * 192);
    let mut event_ends = Vec::new();
    for (i, m) in items.iter().enumerate() {
        let before = buf.len();
        let res = match m {
            Out::Handshake => write_handshake(&mut buf),
            Out::Status(s) => write_status(&mut buf, s),
            Out::Failure(detail, s) => write_attach_failure(&mut buf, detail, s),
            Out::Event(e) => send_event(&mut buf, e),
            Out::Raw(bytes, _) => {
                buf.extend_from_slice(bytes);
                Ok(())
            }
            Out::Kill(r) => crate::linux_collector_protocol::write_kill_reply(&mut buf, r),
            Out::Probe => crate::linux_collector_protocol::write_probe_reply(&mut buf),
        };
        if res.is_err() {
            buf.truncate(before);
            return Encoded { buf, event_ends, failed_at: Some(i) };
        }
        if is_event_out(m) { event_ends.push(buf.len()); }
    }
    Encoded { buf, event_ends, failed_at: None }
}

/// The writer thread of one desktop: sends queued messages in order until the queue is closed or a write fails. A failed or
/// timed-out write ends the connection (a half-written frame cannot be resumed), after counting every event whose frame did
/// not go out whole.
fn write_loop(stream: UnixStream, ob: Arc<Outbox>, stats: Arc<Stats>, _live: LiveWriter) {
    while let Some(batch) = ob.next_batch(BATCH_MAX, &stats) {
        let enc = encode_batch(&batch);
        let events = batch.iter().filter(|m| is_event_out(m)).count();
        let mut w = Deadlined { stream: &stream, ob: &ob };
        let mut off = 0;
        let mut failed = enc.failed_at.is_some();
        while off < enc.buf.len() {
            match w.write(&enc.buf[off..]) {
                Ok(n) if n > 0 => off += n,
                _ => { failed = true; break; }
            }
        }
        if failed {
            let delivered = enc.event_ends.iter().take_while(|&&end| end <= off).count();
            ob.fail(&stats, (events - delivered) as u64);
            break;
        }
    }
    let _ = stream.shutdown(std::net::Shutdown::Both);
}

/// Counts a running writer thread; the count drops when the thread ends, however it ends.
struct LiveWriter(Arc<AtomicUsize>);
impl LiveWriter {
    fn start(n: &Arc<AtomicUsize>) -> LiveWriter { n.fetch_add(1, SeqCst); LiveWriter(n.clone()) }
}
impl Drop for LiveWriter { fn drop(&mut self) { self.0.fetch_sub(1, SeqCst); } }

struct Client {
    id: u64,
    stream: UnixStream,
    out: Arc<Outbox>,
    paused: bool,
    magic_sent: bool,
    /// A pause was requested and not yet acknowledged, with the nonce to echo.
    pending: bool,
    nonce: Option<u64>,
    /// The pause was acknowledged: this desktop is owed a `resumed_by_other` notice if tracing starts again.
    acked: bool,
    /// The pause had already been acknowledged when the current tracer start began, so tracing that follows is someone
    /// else's. A pause acknowledged after the start (the tracer's own exit) is not owed a notice.
    armed: bool,
}

impl Client {
    fn send(&self, m: Out) -> bool { self.out.push_control(m) }
}

/// The reader thread keeps a clone of the stream, so dropping ours would not close the connection. An evicted desktop
/// must see EOF (and its reader thread must end), so every removal path ends the connection: the writer first sends what
/// is queued (an attach-failure reason, an acknowledgement) and then shuts the socket down.
impl Drop for Client {
    fn drop(&mut self) { self.out.close(); }
}

#[derive(Default)]
struct Inner { clients: Vec<Client>, state: Tracing, next_id: u64 }

/// Connected desktops and the tracing state. Access model: whoever can open the socket (root plus the socket's group)
/// sees file activity of every user, exactly as an administrator sees it in the Windows build. Keep the group to the
/// people who run MapIO. Tracing runs only while at least one desktop is connected and not paused.
#[derive(Default)]
pub struct Hub { inner: Mutex<Inner>, pub stats: Arc<Stats>, queue_cap: Option<usize>, writers: Arc<AtomicUsize>, spill_dir: PathBuf }

/// True when the peer has closed its end (reads 0) or the socket is broken, without consuming any data.
fn peer_gone(stream: &UnixStream) -> bool {
    use std::os::fd::AsRawFd;
    let mut byte = 0u8;
    // SAFETY: one writable byte, valid fd; MSG_DONTWAIT makes this non-blocking and MSG_PEEK consumes nothing.
    let n = unsafe { libc::recv(stream.as_raw_fd(), (&mut byte as *mut u8).cast(), 1, libc::MSG_PEEK | libc::MSG_DONTWAIT) };
    if n == 0 { return true; }
    if n < 0 { let e = io::Error::last_os_error().kind(); return !matches!(e, io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted); }
    false
}

impl Inner {
    /// Remove desktops whose connection closed or whose writer failed.
    fn prune(&mut self, stats: &Stats) {
        let before = self.clients.len();
        self.clients.retain(|c| !c.out.is_dead() && !peer_gone(&c.stream));
        stats.dropped_clients.fetch_add((before - self.clients.len()) as u64, Relaxed);
    }
    fn status(&self, stats: &Stats, state: &str) -> Status {
        Status { state: state.into(), sent: stats.sent.load(Relaxed), filtered: stats.unresolved.load(Relaxed), lost_events: stats.lost_events.load(Relaxed),
                 dropped_clients: stats.dropped_clients.load(Relaxed), dropped_events: stats.dropped_events.load(Relaxed), detail: None, nonce: None }
    }
    /// Queue a control frame for every client `f` returns one for; a desktop that cannot take it (dead, or backlog full)
    /// is removed and counted. Control frames are not events, so they never add to `dropped_events`.
    fn send_all(&mut self, stats: &Stats, mut f: impl FnMut(&mut Client) -> Option<Vec<Out>>) {
        let before = self.clients.len();
        self.clients.retain_mut(|c| match f(c) {
            Some(msgs) => !c.out.is_dead() && msgs.into_iter().all(|m| c.send(m)),
            None => !c.out.is_dead(),
        });
        stats.dropped_clients.fetch_add((before - self.clients.len()) as u64, Relaxed);
    }
    /// Tell every desktop whose pause was acknowledged that the collector is, or tried to be, tracing for someone else.
    /// `detail` says which: the attempt starting, tracing attached, or the attempt failing.
    fn notify_paused(&mut self, stats: &Stats, detail: &str) {
        let notice = Status { detail: Some(detail.into()), ..self.status(stats, "resumed_by_other") };
        self.send_all(stats, |c| if c.paused && c.armed { Some(vec![Out::Status(notice.clone())]) } else { None });
    }
    /// Answer every unanswered pause once nobody wants tracing: the tracer is off.
    fn ack_pending(&mut self, stats: &Stats) {
        if self.clients.iter().any(|c| !c.paused) { return; }
        let status = self.status(stats, "stopped");
        self.send_all(stats, |c| {
            if !(c.paused && c.pending) { return None; }
            c.pending = false;
            c.acked = true;
            Some(vec![Out::Status(Status { nonce: c.nonce, ..status.clone() })])
        });
    }
    fn greet(&mut self, stats: &Stats) {
        let status = self.status(stats, "attached");
        self.send_all(stats, |c| {
            if c.paused { return None; }
            let mut msgs = Vec::new();
            if !c.magic_sent { msgs.push(Out::Handshake); c.magic_sent = true; }
            msgs.push(Out::Status(status.clone()));
            Some(msgs)
        });
    }
}

impl Hub {
    /// A hub whose desktops each queue at most `cap` events (tests; `Hub::default()` uses `QUEUE_CAP`).
    pub fn with_queue_cap(cap: usize) -> Hub { Hub { queue_cap: Some(cap), ..Hub::default() } }
    /// The spill file for one desktop's queue: in the collector's data folder (or the folder the hub was given), named by
    /// the process and a counter, and removed when the desktop goes.
    fn new_spill(&self) -> io::Result<Spill> {
        static SPILL_SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = if self.spill_dir.as_os_str().is_empty() {
            // Test builds run unprivileged: the test folder (MAPIO_TEST_DIR) or the temp folder, never /var/lib/mapio.
            #[cfg(test)]
            let base = std::env::var_os("MAPIO_TEST_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
            #[cfg(not(test))]
            let base = crate::bench::profile_guard::data_dir();
            base.join("collector-spill")
        } else {
            self.spill_dir.clone()
        };
        std::fs::create_dir_all(&dir)?;
        // Owner-only folder: the spills hold other users' file paths, and no one else may place a file or link in it.
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        }
        let seq = SPILL_SEQ.fetch_add(1, SeqCst);
        Ok(Spill::create(&dir.join(format!("desk-{}-{seq}.spill", std::process::id())))?.with_free_guard(statvfs_space))
    }
    /// Writer threads running: connected desktops plus removed ones still sending their last frames.
    pub fn live_writers(&self) -> usize { self.writers.load(SeqCst) }
    fn cap(&self) -> usize { self.queue_cap.unwrap_or(QUEUE_CAP) }
    /// Register a desktop that wants tracing at once (tests and the stdin source).
    pub fn add(&self, stream: UnixStream) -> io::Result<u64> { self.add_with(stream, false) }
    /// Register a desktop that wants nothing until it sends `R`: a desktop that only pauses never starts the tracer.
    pub fn add_waiting(&self, stream: UnixStream) -> io::Result<u64> { self.add_with(stream, true) }

    /// Nothing is written to the desktop yet: the handshake is sent by `set_attached` once tracing is live (immediately
    /// when it already is). Dead desktops are pruned first so they never hold a slot. The desktop gets a writer thread of
    /// its own; the hub never writes to a socket itself.
    fn add_with(&self, stream: UnixStream, waiting: bool) -> io::Result<u64> {
        let writer = stream.try_clone()?;
        let mut inner = self.inner.lock().unwrap();
        if inner.clients.len() >= MAX_CLIENTS { inner.prune(&self.stats); }
        if inner.clients.len() >= MAX_CLIENTS { return Err(io::Error::other("too many desktop clients")); }
        // Removed desktops keep a writer for at most DRAIN_DEADLINE, so these threads are bounded; refuse past the bound.
        if self.writers.load(SeqCst) >= MAX_WRITERS { return Err(io::Error::other("too many desktop writers still draining")); }
        let spill = self.new_spill().map_err(|e| io::Error::other(format!("cannot open a spill file: {e}")))?;
        let out = Outbox::new(spill);
        { let (out, stats, live) = (out.clone(), self.stats.clone(), LiveWriter::start(&self.writers)); std::thread::Builder::new().name("mapio-collector-writer".into()).spawn(move || write_loop(writer, out, stats, live))?; }
        let id = inner.next_id;
        inner.next_id += 1;
        inner.clients.push(Client { id, stream, out, paused: waiting, magic_sent: false, pending: false, nonce: None, acked: false, armed: false });
        if inner.state == Tracing::Attached { inner.greet(&self.stats); }
        Ok(id)
    }
    pub fn remove(&self, id: u64) {
        let mut inner = self.inner.lock().unwrap();
        inner.clients.retain(|c| c.id != id);
        // The last desktop that wanted tracing left: with no tracer running, pending pauses are answered now.
        if inner.state == Tracing::Idle { inner.ack_pending(&self.stats); }
    }
    pub fn client_count(&self) -> usize { self.inner.lock().unwrap().clients.len() }
    pub fn state(&self) -> Tracing { self.inner.lock().unwrap().state }
    /// Some desktop is connected and has not paused tracing.
    pub fn wanted(&self) -> bool { self.inner.lock().unwrap().clients.iter().any(|c| !c.paused) }
    pub fn set_starting(&self) { self.inner.lock().unwrap().state = Tracing::Starting; }
    /// One locked step: if some desktop wants tracing, mark the tracer as starting and return true. A pause that arrives
    /// after this is not acknowledged until the tracer has really exited.
    pub fn begin_session(&self) -> bool {
        let mut inner = self.inner.lock().unwrap();
        if !inner.clients.iter().any(|c| !c.paused) { return false; }
        inner.state = Tracing::Starting;
        for c in inner.clients.iter_mut() { c.armed = c.paused && c.acked && !c.pending; }
        inner.notify_paused(&self.stats, crate::quiet::NOTICE_START_ATTEMPTED);
        true
    }

    pub fn set_paused(&self, id: u64, paused: bool) { self.pause_request(id, paused, None) }

    /// Queue the capability reply on the connection that probed.
    pub fn send_probe_reply(&self, id: u64) -> bool {
        let inner = self.inner.lock().unwrap();
        inner.clients.iter().find(|c| c.id == id).is_some_and(|c| c.send(Out::Probe))
    }

    /// Queue the kill reply on the connection that asked (its writer sends it, then the connection closes).
    pub fn send_kill_reply(&self, id: u64, reply: crate::linux_collector_protocol::KillReply) -> bool {
        let inner = self.inner.lock().unwrap();
        inner.clients.iter().find(|c| c.id == id).is_some_and(|c| c.send(Out::Kill(reply)))
    }

    /// Pause or resume tracing for one desktop. A pause while tracing is already off is acknowledged at once;
    /// otherwise the `stopped` acknowledgement (echoing `nonce`) is sent by `set_stopped` after the tracer has really
    /// exited. Each pause request is acknowledged once.
    pub fn pause_request(&self, id: u64, paused: bool, nonce: Option<u64>) {
        let mut inner = self.inner.lock().unwrap();
        let Some(c) = inner.clients.iter_mut().find(|c| c.id == id) else { return };
        c.paused = paused;
        c.pending = paused;
        c.armed = false;
        c.nonce = if paused { nonce } else { None };
        // Every request starts unanswered, so a second pause without a resume in between is not "already acknowledged".
        c.acked = false;
        if !paused && inner.state == Tracing::Attached { inner.greet(&self.stats); return; }
        // Acknowledge at once only when no tracer runs and no other desktop wants one (it would start it again).
        if paused && inner.state == Tracing::Idle && !inner.clients.iter().any(|c| !c.paused) {
            let stopped = inner.status(&self.stats, "stopped");
            let Some(c) = inner.clients.iter_mut().find(|c| c.id == id) else { return };
            c.pending = false;
            c.acked = true;
            if !c.send(Out::Status(Status { nonce: c.nonce, ..stopped })) {
                inner.clients.retain(|c| c.id != id);
                self.stats.dropped_clients.fetch_add(1, Relaxed);
            }
        }
    }
    /// Probes are attached and `READY` was seen: send each desktop the handshake (once) and an `attached` status.
    pub fn set_attached(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.state = Tracing::Attached;
        inner.greet(&self.stats);
        // Tracing is on again while some desktop is paused and was told it was off: say so.
        inner.notify_paused(&self.stats, crate::quiet::NOTICE_TRACING_ON);
    }
    /// The probes could not be attached: tell every active desktop why and disconnect it.
    pub fn set_attach_failed(&self, detail: &str) {
        let mut inner = self.inner.lock().unwrap();
        inner.state = Tracing::Idle;
        inner.notify_paused(&self.stats, crate::quiet::NOTICE_START_FAILED);
        let status = inner.status(&self.stats, "failed");
        let before = inner.clients.len();
        inner.clients.retain_mut(|c| {
            if c.paused { return true; }
            // Queued, then the connection ends once the writer has sent it (see `Drop for Client`).
            let _ = if c.magic_sent { c.send(Out::Status(Status { detail: Some(detail.chars().take(512).collect()), ..status.clone() })) }
                    else { c.send(Out::Failure(detail.to_string(), status.clone())) };
            false
        });
        self.stats.dropped_clients.fetch_add((before - inner.clients.len()) as u64, Relaxed);
        inner.ack_pending(&self.stats);
    }
    /// The tracer process has exited and been reaped: acknowledge every paused desktop.
    pub fn set_stopped(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.state = Tracing::Idle;
        // The acknowledgement means "not tracing and nobody who is not paused will start it": with another desktop
        // still active the tracer is about to come back, so a paused desktop gets no ack (its run is refused).
        // Only a pause request that has not been answered is answered, and only once.
        inner.ack_pending(&self.stats);
    }
    /// Remove desktops whose connection has closed. Run on a timer, so a dead desktop is noticed even while idle.
    pub fn prune(&self) { self.inner.lock().unwrap().prune(&self.stats); }
    /// Send the current counters to every active desktop (loss is visible to the user).
    pub fn broadcast_status(&self) {
        let mut inner = self.inner.lock().unwrap();
        if inner.state != Tracing::Attached { return; }
        let status = inner.status(&self.stats, "attached");
        inner.send_all(&self.stats, |c| if c.paused || !c.magic_sent { None } else { Some(vec![Out::Status(status.clone())]) });
    }
    /// Hand one event to every active desktop's queue. Never blocks on a desktop; a desktop whose queue is full loses this
    /// event (counted in `dropped_events`) and stays connected.
    pub fn publish(&self, event: &Event) {
        let mut inner = self.inner.lock().unwrap();
        if inner.state != Tracing::Attached { return; }
        let event = Arc::new(event.clone());
        let cap = self.cap();
        let mut delivered = false;
        let before = inner.clients.len();
        inner.clients.retain(|c| {
            if c.out.is_dead() { return false; }
            if c.paused || !c.magic_sent { return true; }
            delivered = true;
            c.out.push_event(&event, cap, &self.stats);
            true
        });
        self.stats.dropped_clients.fetch_add((before - inner.clients.len()) as u64, Relaxed);
        if delivered { self.stats.sent.fetch_add(1, Relaxed); }
    }
    /// Sends one second of block-trace counts (CAP-04-014) to every unpaused desktop, split into `block_hist` frames.
    /// Not an event: no desktop's event queue is touched, and a desktop that is paused gets nothing.
    pub fn publish_block_hist(&self, frame: &crate::blk_trace::Frame) {
        let mut wire: Vec<Vec<u8>> = Vec::new();
        for part in crate::blk_trace::split_frame(frame) {
            let mut bytes = Vec::new();
            if crate::linux_collector_protocol::write_block_hist(&mut bytes, &part).is_ok() { wire.push(bytes); }
        }
        if wire.is_empty() { return; }
        let mut inner = self.inner.lock().unwrap();
        if inner.state != Tracing::Attached { return; }
        inner.send_all(&self.stats, |c| if c.paused || !c.magic_sent { None } else { Some(wire.iter().map(|b| Out::Raw(b.clone(), false)).collect()) });
    }
    /// `publish` for many events at once: one lock, and one wakeup of each desktop's writer instead of one per event.
    /// The events reach every desktop in this order.
    pub fn publish_batch(&self, events: Vec<Event>) {
        if events.is_empty() { return; }
        let mut inner = self.inner.lock().unwrap();
        if inner.state != Tracing::Attached { return; }
        let events: Vec<Arc<Event>> = events.into_iter().map(Arc::new).collect();
        let cap = self.cap();
        let mut delivered = false;
        let before = inner.clients.len();
        inner.clients.retain(|c| {
            if c.out.is_dead() { return false; }
            if c.paused || !c.magic_sent { return true; }
            delivered = true;
            c.out.push_events(&events, cap, &self.stats);
            true
        });
        self.stats.dropped_clients.fetch_add((before - inner.clients.len()) as u64, Relaxed);
        if delivered { self.stats.sent.fetch_add(events.len() as u64, Relaxed); }
    }
}

/// Writes one event. An event the protocol cannot send as given (a path whose JSON escaping outgrows the frame, or a path
/// that fails validation) is sent again without its path, so a hostile file name can neither stall nor disconnect the
/// desktop. Validation fails before any byte is written, so the retry never follows a partial frame.
fn send_event(stream: &mut impl Write, event: &Event) -> io::Result<()> {
    match write_event(&mut *stream, event) {
        Err(e) if e.kind() == io::ErrorKind::InvalidData => write_event(stream, &Event { path: None, ..event.clone() }),
        other => other,
    }
}

/// The source `--source auto` runs, in this order: CO-RE eBPF (byte counts), trusted bpftrace (byte counts), fanotify
/// (no byte counts).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoSource { Core, Bpftrace, Fanotify }

/// Picks the first source that is available. `core` is probed already; `bpftrace` and `fanotify` are probed only when
/// reached, so a machine with CO-RE never touches the others. Returns the source and the stderr line that names it and
/// the refusals that came before it; when nothing is available the error names every refusal.
pub fn choose_auto(core: Result<(), String>, bpftrace: impl FnOnce() -> Result<(), String>, fanotify: impl FnOnce() -> Result<(), String>) -> Result<(AutoSource, String), String> {
    let mut refused = Vec::new();
    match core {
        Ok(()) => return Ok((AutoSource::Core, "mapio-collector: source core (CO-RE eBPF, byte counts)".into())),
        Err(e) => refused.push(format!("core: {e}")),
    }
    match bpftrace() {
        Ok(()) => return Ok((AutoSource::Bpftrace, format!("mapio-collector: source bpftrace (byte counts); refused {}", refused.join("; ")))),
        Err(e) => refused.push(format!("bpftrace: {e}")),
    }
    match fanotify() {
        Ok(()) => Ok((AutoSource::Fanotify, format!("mapio-collector: source fanotify (no byte counts); refused {}", refused.join("; ")))),
        Err(e) => {
            refused.push(format!("fanotify: {e}"));
            Err(format!("no collector source available ({})", refused.join("; ")))
        }
    }
}

/// Who may use the collector: root, the collector's own user, a peer whose primary group is the socket's group, or a
/// member of that group. `group_gid` is None when the group does not exist (then only root and the own user).
pub fn peer_admitted(peer_uid: u32, peer_gid: u32, own_uid: u32, group_gid: Option<u32>, peer_in_group: bool) -> bool {
    peer_uid == 0 || peer_uid == own_uid || group_gid == Some(peer_gid) || (group_gid.is_some() && peer_in_group)
}

/// Whether user `uid` is a member of group `gid`, through the system's name service (getpwuid_r, getgrouplist). Any
/// lookup failure answers false, so an unknown user is never admitted by membership.
pub fn peer_in_group(uid: libc::uid_t, gid: libc::gid_t) -> bool {
    // SAFETY: an all-zero passwd is a valid out-parameter for getpwuid_r, which fills it and points into `buf`.
    let mut pw: libc::passwd = unsafe { std::mem::zeroed() };
    let mut buf = vec![0u8; 16 * 1024];
    let mut found: *mut libc::passwd = std::ptr::null_mut();
    // SAFETY: pw, buf and found are valid for the lengths given; the name is used only while buf is alive.
    let rc = unsafe { libc::getpwuid_r(uid, &mut pw, buf.as_mut_ptr().cast(), buf.len(), &mut found) };
    if rc != 0 || found.is_null() { return false; }
    let mut groups: Vec<libc::gid_t> = vec![0; 256];
    let mut n = groups.len() as libc::c_int;
    // SAFETY: pw.pw_name is a NUL-terminated name in buf; groups has room for n entries, and n is updated on overflow.
    let mut rc = unsafe { libc::getgrouplist(pw.pw_name, pw.pw_gid, groups.as_mut_ptr(), &mut n) };
    if rc < 0 {
        groups.resize(n.max(0) as usize, 0);
        // SAFETY: as above, with room for the n entries reported by the first call.
        rc = unsafe { libc::getgrouplist(pw.pw_name, pw.pw_gid, groups.as_mut_ptr(), &mut n) };
    }
    rc >= 0 && groups[..(n.max(0) as usize).min(groups.len())].contains(&gid)
}

/// The kernel's credentials of the peer on a unix socket (SO_PEERCRED): nothing the peer sends is trusted for identity.
fn peer_cred(stream: &UnixStream) -> io::Result<libc::ucred> {
    use std::os::fd::AsRawFd;
    let mut c = std::mem::MaybeUninit::<libc::ucred>::uninit();
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: the socket is live, and c and len point to writable buffers of the declared size.
    let r = unsafe { libc::getsockopt(stream.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, c.as_mut_ptr().cast(), &mut len) };
    if r != 0 { return Err(io::Error::last_os_error()); }
    if len as usize != std::mem::size_of::<libc::ucred>() { return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid peer credentials")); }
    // SAFETY: a successful getsockopt filled the whole ucred.
    Ok(unsafe { c.assume_init() })
}

fn now_ms() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0) }

/// Feed trace lines to the hub. Samples from `own_pid` (the collector itself) are ignored.
pub fn pump(lines: impl BufRead, hub: &Hub, proc_root: &Path, own_pid: u32) {
    for line in lines.lines() {
        let Ok(line) = line else { break };
        if let Some(n) = parse_lost(&line) { hub.stats.lost_events.fetch_add(n, Relaxed); continue; }
        if let Some((op, pid, path)) = parse_metadata_line(&line) {
            if pid == own_pid || !hub.wanted() { continue; }
            let category = match op {
                Operation::Create => EventCategory::Create,
                Operation::Delete => EventCategory::Delete,
                Operation::Rename => EventCategory::Rename,
                _ => continue,
            };
            hub.publish(&Event { pid, time_ms: now_ms(), operation: op, category, source: EventSource::Bpftrace, bytes: Some(0), path: Some(path) });
            continue;
        }
        let Some(s) = parse_line(&line) else { continue };
        if s.pid == own_pid || !hub.wanted() { continue; }
        // An unresolved path is published with no path (the engine names it "Unresolved\<program>"), never dropped. It is
        // delivered, so it is not a filtered event: the GUI side counts it as unresolved (linux_capture).
        let path = resolve_path(proc_root, s.pid, s.fd);
        let category = match s.op { Operation::Read => EventCategory::ScalarRead, Operation::Write => EventCategory::ScalarWrite, _ => continue };
        hub.publish(&Event { pid: s.pid, time_ms: now_ms(), operation: s.op, category, source: EventSource::Bpftrace, bytes: Some(s.bytes), path });
    }
}

/// Accept desktops on `listener` until it errors. Each desktop gets a small reader thread for its pause/resume bytes
/// (at most `MAX_CLIENTS` exist because `Hub::add` refuses the rest).
pub fn accept_loop(listener: UnixListener, hub: Arc<Hub>) { accept_loop_with(listener, hub, None) }

/// Like `accept_loop`, admitting peers of the socket's group (`group_gid`) and its members as well (see `peer_admitted`).
/// The kernel already keeps everyone outside the socket's mode out; this checks the same thing from the peer's side.
pub fn accept_loop_with(listener: UnixListener, hub: Arc<Hub>, group_gid: Option<u32>) { accept_loop_owned(listener, hub, group_gid, None, crate::linux_collector_kill::recheck_owner, crate::linux_collector_kill::DEFAULT_UID_MIN) }

/// Like `accept_loop_with`, and answers cross-user kill requests (`K`) for the desktop user `owner`. With no owner
/// every kill request is refused; `check` re-verifies the owner on every request (see `linux_collector_kill::handle_owned`).
pub fn accept_loop_owned(listener: UnixListener, hub: Arc<Hub>, group_gid: Option<u32>, owner: Option<crate::linux_collector_kill::Owner>, check: crate::linux_collector_kill::OwnerCheck, uid_min: u32) {
    let owner = Arc::new(owner);
    // SAFETY: geteuid has no preconditions.
    let own_uid = unsafe { libc::geteuid() };
    let own_pid = std::process::id();
    loop {
        match listener.accept() {
            Ok((c, _)) => {
                // Only the kernel's credentials are read on the accept thread (a getsockopt, which does not block on the
                // name service). The membership lookup can stall for a long time on a slow LDAP/SSSD backend, so admission
                // runs on the connection's own thread and nothing is registered or sent until it passes.
                let cred = match peer_cred(&c) {
                    Ok(cred) => cred,
                    Err(e) => { eprintln!("mapio-collector: cannot identify a peer: {e}"); continue; }
                };
                let hub = hub.clone();
                let owner = owner.clone();
                // A thread that cannot start drops this connection: it was never registered, so nothing was sent to it.
                let _ = std::thread::Builder::new().name("mapio-collector-client".into()).spawn(move || {
                    // The lookup runs only when the peer is not already admitted without it (same rule as `peer_admitted`).
                    let needs_lookup = cred.uid != 0 && cred.uid != own_uid && group_gid != Some(cred.gid);
                    let in_group = needs_lookup && group_gid.is_some_and(|g| peer_in_group(cred.uid, g));
                    if !peer_admitted(cred.uid, cred.gid, own_uid, group_gid, in_group) {
                        eprintln!("mapio-collector: refused a connection from an unauthorised peer");
                        return;
                    }
                    let mut reader = match c.try_clone() {
                        Ok(r) => r,
                        Err(e) => { eprintln!("mapio-collector: dropped a desktop connection: {e}"); return; }
                    };
                    let id = match hub.add_waiting(c) {
                        Ok(id) => id,
                        Err(e) => { eprintln!("mapio-collector: dropped a desktop connection: {e}"); return; }
                    };
                    let mut b = [0u8; 1];
                    let mut paused_here = false;
                    while reader.read_exact(&mut b).is_ok() {
                        match b[0] {
                            CMD_PAUSE => {
                                paused_here = true;
                                let mut n = [0u8; 8];
                                if reader.read_exact(&mut n).is_err() { break; }
                                hub.pause_request(id, true, Some(u64::from_be_bytes(n)));
                            }
                            CMD_RESUME => { paused_here = true; hub.pause_request(id, false, None) }
                            CMD_PROBE => {
                                // The capability reply: a desktop sends K only after it (see linux_collector_protocol).
                                let mut version = [0u8; 1];
                                if reader.read_exact(&mut version).is_err() { break; }
                                hub.send_probe_reply(id);
                            }
                            CMD_KILL => {
                                // A kill connection carries one request and gets one reply. Asked after a pause or resume on
                                // the same connection, it is refused, so the reply is never mixed into that connection's frames.
                                let reply = if paused_here {
                                    crate::linux_collector_protocol::KillReply::Refused(crate::linux_collector_kill::REFUSED_SHARED_CONNECTION.into())
                                } else {
                                    match crate::linux_collector_protocol::read_kill_request_body(&mut reader) {
                                        Ok(req) => {
                                            let peer = crate::linux_collector_kill::Peer { pid: cred.pid as u32, uid: cred.uid };
                                            crate::linux_collector_kill::handle_owned(&req, peer, owner.as_ref().as_ref(), check, uid_min, own_pid, std::path::Path::new("/proc"))
                                        }
                                        Err(_) => break,
                                    }
                                };
                                // The reply is queued before the connection is removed: the writer sends it, then closes.
                                hub.send_kill_reply(id, reply);
                                break;
                            }
                            _ => {}
                        }
                    }
                    hub.remove(id);
                });
            }
            // Transient failures (EMFILE, ECONNABORTED, EINTR) must not end collection: back off and keep serving.
            Err(e) => { eprintln!("accept failed: {e}"); std::thread::sleep(Duration::from_millis(200)); }
        }
    }
}

/// Housekeeping: prune dead desktops and send loss counters, every `every`, until `stop` is set.
pub fn housekeeping(hub: Arc<Hub>, every: Duration, stop: Arc<AtomicBool>) {
    while !stop.load(Relaxed) {
        std::thread::sleep(every);
        hub.prune();
        hub.broadcast_status();
    }
}

/// How the tracer process is run and timed. Tests use short values and a fake tracer.
#[derive(Clone)]
pub struct TraceCfg {
    pub program: PathBuf,
    pub args: Vec<String>,
    /// How often wanted/idle state is checked.
    pub poll: Duration,
    /// Stop tracing after this long with no desktop connected at all (paused desktops stop it at once).
    pub idle_stop: Duration,
    /// Give up on a tracer that has not printed READY by then.
    pub ready_timeout: Duration,
    pub backoff_max: Duration,
    /// Directory for the self-test file. After `READY` the collector reads and writes a file there itself and refuses to
    /// call the probes attached until the tracer reports both its own read and its own write. `None` skips the proof.
    pub canary_dir: Option<PathBuf>,
}

impl TraceCfg {
    pub fn bpftrace(program: PathBuf, canary_dir: PathBuf) -> Self {
        TraceCfg { program, args: vec!["-q".into(), "-B".into(), "line".into(), "-e".into(), script()],
                   poll: Duration::from_millis(100), idle_stop: Duration::from_secs(2), ready_timeout: Duration::from_secs(20), backoff_max: Duration::from_secs(30), canary_dir: Some(canary_dir) }
    }
}

/// Generate a read and a write from this process and wait until the trace output shows both (pid == `own_pid`).
/// Ends early (false) when the tracer's output ends; the watchdog bounds the wait otherwise.
fn prove_attached(reader: &mut impl BufRead, dir: &Path, own_pid: u32) -> bool {
    use std::io::{Seek, SeekFrom, Write};
    let stop = Arc::new(AtomicBool::new(false));
    let path = dir.join(format!(".canary-{own_pid}"));
    let driver = {
        let (stop, path) = (stop.clone(), path.clone());
        std::thread::spawn(move || {
            while !stop.load(SeqCst) {
                if let Ok(mut f) = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&path) {
                    let _ = f.write_all(b"x");
                    let _ = f.seek(SeekFrom::Start(0));
                    let mut b = [0u8; 1];
                    let _ = f.read(&mut b);
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            let _ = std::fs::remove_file(&path);
        })
    };
    let (mut saw_read, mut saw_write) = (false, false);
    let mut line = String::new();
    while !(saw_read && saw_write) {
        line.clear();
        if !matches!(reader.read_line(&mut line), Ok(n) if n > 0) { break; }
        if let Some(sample) = parse_line(&line) {
            if sample.pid == own_pid { match sample.op { Operation::Read => saw_read = true, Operation::Write => saw_write = true, _ => {} } }
        }
    }
    stop.store(true, SeqCst);
    let _ = driver.join();
    saw_read && saw_write
}

pub enum SessionEnd { AttachFailed(String), Ended { unexpected: bool } }

fn kill(child: &Mutex<Child>) { let _ = child.lock().unwrap().kill(); }

/// Run the tracer once: wait for READY (kill it after `ready_timeout`), report attached, pump samples until it exits or
/// nobody wants tracing, reap it, and only then report stopped.
pub fn trace_once(cfg: &TraceCfg, hub: &Arc<Hub>, proc_root: &Path, own_pid: u32) -> SessionEnd {
    hub.set_starting();
    let mut cmd = Command::new(&cfg.program);
    cmd.args(&cfg.args).env_clear().env("PATH", "/usr/bin:/bin").stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => { hub.set_stopped(); return SessionEnd::AttachFailed(format!("cannot start {}: {e}", cfg.program.display())); }
    };
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let last_err = Arc::new(Mutex::new(String::new()));
    {
        let (last_err, lost_hub) = (last_err.clone(), hub.clone());
        std::thread::spawn(move || {
            for line in io::BufReader::new(stderr).lines().map_while(Result::ok) {
                let line = line.trim().to_string();
                if line.is_empty() { continue; }
                eprintln!("tracer: {line}");
                if let Some(n) = parse_lost(&line) { lost_hub.stats.lost_events.fetch_add(n, Relaxed); continue; }
                *last_err.lock().unwrap() = line;
            }
        });
    }
    // The handle is shared with the watchdog and monitor; kill and wait are serialized by the lock, and std never signals
    // a process it has already reaped, so a recycled pid cannot be hit.
    let child = Arc::new(Mutex::new(child));
    let proved = Arc::new(AtomicBool::new(false));
    let finished = Arc::new(AtomicBool::new(false));
    {
        let (child, proved, finished, limit, poll) = (child.clone(), proved.clone(), finished.clone(), cfg.ready_timeout, cfg.poll.min(Duration::from_millis(50)));
        std::thread::spawn(move || {
            let start = Instant::now();
            while !proved.load(SeqCst) && !finished.load(SeqCst) {
                if start.elapsed() >= limit { kill(&child); return; }
                std::thread::sleep(poll);
            }
        });
    }
    let mut reader = io::BufReader::new(stdout);
    let mut line = String::new();
    let mut saw_ready = false;
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) if line.trim() == "READY" => { saw_ready = true; break; }
            Ok(_) => {}
        }
    }
    // READY comes from the script's BEGIN probe, which does not prove that every other probe attached. So the collector
    // performs a read and a write itself and waits to see the tracer report both before it announces anything.
    let live = saw_ready && cfg.canary_dir.as_deref().is_none_or(|dir| prove_attached(&mut reader, dir, own_pid));
    if live { proved.store(true, SeqCst); }
    if !live {
        finished.store(true, SeqCst);
        kill(&child);
        let _ = child.lock().unwrap().wait();
        std::thread::sleep(Duration::from_millis(50)); // let the stderr reader take the last line
        let detail = last_err.lock().unwrap().clone();
        hub.set_stopped();
        let why = if saw_ready { "tracer started but did not report the collector's own read and write (a probe failed to attach)" } else { "tracer exited or timed out before attaching its probes" };
        return SessionEnd::AttachFailed(if detail.is_empty() { why.into() } else { format!("{detail} ({why})") });
    }
    hub.set_attached();
    {
        let (hub, finished, child, poll, idle_stop) = (hub.clone(), finished.clone(), child.clone(), cfg.poll, cfg.idle_stop);
        std::thread::spawn(move || {
            let mut idle = Duration::ZERO;
            while !finished.load(SeqCst) {
                std::thread::sleep(poll);
                if hub.wanted() { idle = Duration::ZERO; continue; }
                if hub.client_count() > 0 { kill(&child); return; } // everyone paused: stop now
                idle += poll;
                if idle >= idle_stop { kill(&child); return; }
            }
        });
    }
    pump(&mut reader, hub, proc_root, own_pid);
    finished.store(true, SeqCst);
    kill(&child);
    let _ = child.lock().unwrap().wait();
    let unexpected = hub.wanted();
    hub.set_stopped();
    SessionEnd::Ended { unexpected }
}

/// Starts the tracer once on a throwaway hub and reports whether it attaches (READY, then the collector's own read and
/// write both seen). Ok when it does; Err with the tracer's own reason when it does not. `--source auto` uses this before
/// it commits to bpftrace, so a trusted binary that cannot attach falls through to the next source at startup. The
/// probe stops the tracer right after the proof (no desktop is attached, so nothing is pumped to anyone).
pub fn probe_bpftrace(mut cfg: TraceCfg, proc_root: &Path, own_pid: u32) -> Result<(), String> {
    cfg.idle_stop = cfg.poll;
    let hub = Arc::new(Hub::default());
    match trace_once(&cfg, &hub, proc_root, own_pid) {
        SessionEnd::Ended { .. } => Ok(()),
        SessionEnd::AttachFailed(detail) => Err(detail),
    }
}

/// Run the tracer whenever some desktop wants it, until `shutdown`. An attach failure is reported to the desktops and
/// retried with a growing delay (so a broken tracer is not respawned in a tight loop).
pub fn trace_forever(cfg: &TraceCfg, hub: &Arc<Hub>, proc_root: &Path, own_pid: u32, shutdown: &AtomicBool) {
    let first = Duration::from_secs(1).min(cfg.backoff_max);
    let mut backoff = first;
    let sleep = |d: Duration| { let t = Instant::now(); while t.elapsed() < d && !shutdown.load(Relaxed) { std::thread::sleep(cfg.poll); } };
    while !shutdown.load(Relaxed) {
        if !hub.begin_session() { std::thread::sleep(cfg.poll); continue; }
        match trace_once(cfg, hub, proc_root, own_pid) {
            SessionEnd::AttachFailed(detail) => {
                eprintln!("cannot attach tracer: {detail}");
                hub.set_attach_failed(&detail);
                sleep(backoff);
                backoff = (backoff * 2).min(cfg.backoff_max);
            }
            SessionEnd::Ended { unexpected } => {
                backoff = first;
                if unexpected { sleep(backoff); }
            }
        }
    }
}

/// The spill volume's `(total, free)` bytes from `statvfs` (the free figure is what this process may use).
fn statvfs_space(path: &std::path::Path) -> Option<(u64, u64)> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.parent().unwrap_or(path).as_os_str().as_bytes()).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `c` is a NUL-terminated path that lives for the call, and `st` is a valid output buffer.
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    let f = st.f_frsize as u64;
    Some(((st.f_blocks as u64).saturating_mul(f), (st.f_bavail as u64).saturating_mul(f)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux_collector_protocol::{read_event, read_handshake, MAX_PATH_BYTES};
    use std::os::unix::fs::MetadataExt;

    #[test]
    fn parses_trace_lines_and_rejects_junk() {
        assert_eq!(parse_line("R 123 7 4096"), Some(Sample { op: Operation::Read, pid: 123, fd: 7, bytes: 4096 }));
        assert_eq!(parse_line("W 5 0 1"), Some(Sample { op: Operation::Write, pid: 5, fd: 0, bytes: 1 }));
        for bad in ["", "X 1 2 3", "R 0 3 4", "R 1 -1 4", "R 1 2 0", "R 1 2", "R 1 2 3 4", "R a 2 3", "Attaching 6 probes"] {
            assert_eq!(parse_line(bad), None, "{bad}");
        }
        assert_eq!(parse_metadata_line("C 123 /tmp/a b.txt"), Some((Operation::Create, 123, "/tmp/a b.txt".into())));
        assert_eq!(parse_metadata_line("D 45 /mnt/e18/old.bin"), Some((Operation::Delete, 45, "/mnt/e18/old.bin".into())));
        assert_eq!(parse_metadata_line("M 99 /mnt/e18/new.bin"), Some((Operation::Rename, 99, "/mnt/e18/new.bin".into())));
        assert_eq!(parse_metadata_line("D 0 /tmp/x"), None);
        assert_eq!(parse_metadata_line("C 12 relative/path"), None);
        assert_eq!(parse_metadata_line("D 12 /proc/1/status"), None);
    }

    #[test]
    fn resolves_regular_files_and_drops_everything_else() {
        let dir = crate::bench::test_root().join(format!("mapio-coll-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let fddir = dir.join("42").join("fd");
        std::fs::create_dir_all(&fddir).unwrap();
        let data = dir.join("data.bin");
        std::fs::write(&data, b"x").unwrap();
        std::os::unix::fs::symlink(&data, fddir.join("3")).unwrap();
        std::os::unix::fs::symlink("/dev/null", fddir.join("4")).unwrap();
        std::os::unix::fs::symlink("socket:[123]", fddir.join("5")).unwrap();
        assert_eq!(resolve_path(&dir, 42, 3), Some(data.to_str().unwrap().to_string()));
        assert_eq!(resolve_path(&dir, 42, 4), None);
        assert_eq!(resolve_path(&dir, 42, 5), None);
        assert_eq!(resolve_path(&dir, 42, 9), None);
        assert_eq!(resolve_path(&dir, 43, 3), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn noise_paths_are_filtered() {
        assert!(is_noise("/proc/1/status") && !is_noise("/dev/shm/x") && is_noise("/home/a/f (deleted)"));
        assert!(!is_noise("/home/a/f") && !is_noise("/mnt/data/dev/x"));
    }

    fn fixture_dir(name: &str) -> PathBuf {
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = crate::bench::test_root().join(format!("mapio-{name}-{}-{}", std::process::id(), N.fetch_add(1, Relaxed)));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A /proc look-alike with pid 77 holding fd 9 open on a regular file.
    fn fake_proc(dir: &Path) -> PathBuf {
        std::fs::create_dir_all(dir.join("77").join("fd")).unwrap();
        let data = dir.join("f.dat");
        std::fs::write(&data, b"x").unwrap();
        std::os::unix::fs::symlink(&data, dir.join("77").join("fd").join("9")).unwrap();
        data
    }

    /// Fake tracer run as `/bin/sh script`: prints READY (unless told otherwise) then trace lines, then waits to be killed.
    pub(crate) fn fake_tracer(dir: &Path, body: &str) -> TraceCfg {
        let script = dir.join("fake-bpftrace.sh");
        std::fs::write(&script, format!("#!/bin/sh\n{body}\n")).unwrap();
        TraceCfg { program: PathBuf::from("/bin/sh"), args: vec![script.to_str().unwrap().into()], poll: Duration::from_millis(20),
                   idle_stop: Duration::from_millis(100), ready_timeout: Duration::from_millis(600), backoff_max: Duration::from_millis(100), canary_dir: Some(dir.to_path_buf()) }
    }

    fn read_until_status(client: &mut UnixStream, state: &str) -> Status {
        client.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        loop {
            match crate::linux_collector_protocol::read_message(&mut *client).unwrap() {
                crate::linux_collector_protocol::Message::Status(s) if s.state == state => return s,
                _ => {}
            }
        }
    }

    #[test]
    fn handshake_is_withheld_until_probes_attach_then_sent_once() {
        let dir = fixture_dir("hub");
        let data = fake_proc(&dir);
        let (server, mut client) = UnixStream::pair().unwrap();
        let hub = Hub::default();
        hub.add(server).unwrap();
        client.set_nonblocking(true).unwrap();
        let mut b = [0u8; 4];
        assert_eq!(client.read(&mut b).unwrap_err().kind(), io::ErrorKind::WouldBlock, "nothing may be sent before attach");
        // events published while not attached go nowhere
        pump(io::Cursor::new("R 77 9 1\n"), &hub, &dir, 1);
        assert_eq!(hub.stats.sent.load(Relaxed), 0);
        client.set_nonblocking(false).unwrap();
        hub.set_attached();
        read_handshake(&mut client).unwrap();
        assert_eq!(read_until_status(&mut client, "attached").state, "attached");

        let trace = "Attaching 6 probes...\nR 77 9 512\nW 77 8 10\nR 999 9 5\nW 77 9 2048\n";
        pump(io::Cursor::new(trace), &hub, &dir, 1);
        let a = read_event(&mut client).unwrap();
        // The two unresolved lines (no path) are delivered with no path, in order: never dropped, never filtered.
        let u1 = read_event(&mut client).unwrap();
        let u2 = read_event(&mut client).unwrap();
        let b = read_event(&mut client).unwrap();
        assert_eq!((a.pid, a.bytes, a.operation), (77, Some(512), Operation::Read));
        assert_eq!((a.category, a.source), (EventCategory::ScalarRead, EventSource::Bpftrace));
        assert_eq!((u1.pid, u1.path.clone()), (77, None), "W 77 8 did not resolve: delivered with no path");
        assert_eq!((u2.pid, u2.path.clone()), (999, None), "R 999 vanished: delivered with no path");
        assert_eq!((b.bytes, b.operation, b.path.as_deref()), (Some(2048), Operation::Write, Some(data.to_str().unwrap())));
        assert_eq!((b.category, b.source), (EventCategory::ScalarWrite, EventSource::Bpftrace));
        assert_eq!(hub.stats.unresolved.load(Relaxed), 0, "delivered unresolved events are not counted as filtered");
        // a desktop that connects after attach is greeted at once
        let (server2, mut client2) = UnixStream::pair().unwrap();
        hub.add(server2).unwrap();
        read_handshake(&mut client2).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn attach_failure_is_reported_to_the_desktop_and_it_is_disconnected() {
        let (server, mut client) = UnixStream::pair().unwrap();
        let hub = Hub::default();
        hub.add(server).unwrap();
        hub.set_attach_failed("bpftrace: kernel too old");
        let err = read_handshake(&mut client).unwrap_err();
        assert!(err.to_string().contains("kernel too old"), "{err}");
        assert_eq!(hub.client_count(), 0);
    }

    /// Prune until no desktop is left. A closed peer is seen at once unless another test's `Command::spawn` has forked while
    /// the descriptor was open: until that child execs, it holds the peer's end open.
    fn wait_until_gone(hub: &Hub) {
        let t = Instant::now();
        while hub.client_count() != 0 {
            assert!(t.elapsed() < Duration::from_secs(5), "the dead desktop was never removed");
            hub.prune();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn dead_clients_are_pruned_on_write_error_on_timer_and_never_hold_slots() {
        let dir = fixture_dir("prune");
        fake_proc(&dir);
        let hub = Hub::default();
        hub.set_attached();
        // 1: write error inside publish
        let (s, c) = UnixStream::pair().unwrap();
        hub.add(s).unwrap();
        drop(c);
        pump(io::Cursor::new("R 77 9 1\nR 77 9 1\n"), &hub, &dir, 1);
        // the desktop's own writer finds out, so the removal follows shortly instead of happening inside publish
        let t = Instant::now();
        while hub.client_count() != 0 {
            assert!(t.elapsed() < Duration::from_secs(5), "the dead desktop was never removed");
            hub.prune();
            std::thread::sleep(Duration::from_millis(5));
        }
        // 2: timer prune with no traffic at all
        let (s, c) = UnixStream::pair().unwrap();
        hub.add(s).unwrap();
        assert_eq!(hub.client_count(), 1);
        drop(c);
        wait_until_gone(&hub);
        // 3: dead clients at the cap do not lock out a live desktop
        let mut dead = Vec::new();
        for _ in 0..MAX_CLIENTS { let (s, c) = UnixStream::pair().unwrap(); hub.add(s).unwrap(); dead.push(c); }
        dead.clear();
        let (s, _live) = UnixStream::pair().unwrap();
        // adding prunes by itself when the table is full; a child process forked by another test can hold a closed
        // peer's descriptor open for a moment, so the first attempts may still see "full"
        let t = Instant::now();
        let mut s = Some(s);
        while let Some(stream) = s.take() {
            match hub.add(stream.try_clone().unwrap()) {
                Ok(_) => break,
                Err(_) => { assert!(t.elapsed() < Duration::from_secs(5), "dead desktops hold the slots"); std::thread::sleep(Duration::from_millis(5)); s = Some(stream); }
            }
        }
        assert!(hub.client_count() >= 1 && hub.client_count() <= MAX_CLIENTS);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn housekeeping_thread_prunes_and_reports_loss_counters() {
        let hub = Arc::new(Hub::default());
        hub.set_attached();
        let (s, mut live) = UnixStream::pair().unwrap();
        hub.add(s).unwrap();
        let (s2, dead) = UnixStream::pair().unwrap();
        hub.add(s2).unwrap();
        drop(dead);
        hub.stats.unresolved.store(7, Relaxed);
        let stop = Arc::new(AtomicBool::new(false));
        let t = { let (h, st) = (hub.clone(), stop.clone()); std::thread::spawn(move || housekeeping(h, Duration::from_millis(20), st)) };
        read_handshake(&mut live).unwrap();
        let mut st = read_until_status(&mut live, "attached");
        while st.filtered != 7 { st = read_until_status(&mut live, "attached"); } // the greeting predates the counter
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(hub.client_count(), 1, "the dead desktop was pruned by the timer");
        let st = read_until_status(&mut live, "attached");
        assert_eq!(st.dropped_clients, 1);
        stop.store(true, Relaxed);
        t.join().unwrap();
    }

    #[test]
    fn client_count_is_capped() {
        let hub = Hub::default();
        let mut keep = Vec::new();
        for _ in 0..MAX_CLIENTS { let (a, b) = UnixStream::pair().unwrap(); hub.add(a).unwrap(); keep.push(b); }
        let (a, _b) = UnixStream::pair().unwrap();
        assert!(hub.add(a).is_err());
        assert_eq!(hub.client_count(), MAX_CLIENTS);
    }

    /// Attached hub with one desktop; returns the desktop's end of the connection after its handshake.
    fn attached_client(hub: &Hub) -> UnixStream {
        let (server, client) = UnixStream::pair().unwrap();
        hub.add(server).unwrap();
        hub.set_attached();
        let mut client = client;
        read_handshake(&mut client).unwrap();
        client
    }

    #[test]
    fn a_path_that_outgrows_the_frame_is_sent_without_its_path_and_the_desktop_stays() {
        // Every control byte is escaped to six bytes of JSON, so this 4096-byte path cannot fit the 16 KiB frame.
        let hub = Hub::default();
        let mut client = attached_client(&hub);
        let hostile = format!("/{}", "\u{1}".repeat(MAX_PATH_BYTES - 1));
        hub.publish(&Event { pid: 5, time_ms: 1, operation: Operation::Write, category: EventCategory::ScalarWrite, source: EventSource::Bpftrace, bytes: Some(1), path: Some(hostile) });
        hub.publish(&Event { pid: 6, time_ms: 2, operation: Operation::Write, category: EventCategory::ScalarWrite, source: EventSource::Bpftrace, bytes: Some(1), path: Some("/ok".into()) });
        assert_eq!(hub.client_count(), 1, "the desktop is kept");
        let first = read_event_skipping_status(&mut client);
        assert_eq!((first.pid, first.path), (5, None));
        assert_eq!(read_event_skipping_status(&mut client).pid, 6);
    }

    #[test]
    fn a_relative_path_that_cannot_pass_validation_is_sent_without_its_path_not_dropped_with_the_desktop() {
        let hub = Hub::default();
        let mut client = attached_client(&hub);
        hub.publish(&Event { pid: 7, time_ms: 1, operation: Operation::Read, category: EventCategory::ScalarRead, source: EventSource::LibbpfCore, bytes: Some(4), path: Some("relative/name".into()) });
        assert_eq!(hub.client_count(), 1);
        let ev = read_event_skipping_status(&mut client);
        assert_eq!((ev.pid, ev.path), (7, None));
    }

    /// A desktop connection whose kernel send buffer is tiny, so a peer that never reads blocks the writer after a frame or two.
    fn small_buffer_pair() -> (UnixStream, UnixStream) {
        use std::os::fd::AsRawFd;
        let (server, client) = UnixStream::pair().unwrap();
        let size: libc::c_int = 4096;
        // SAFETY: the fd is live and `size` is a c_int of the declared length.
        let rc = unsafe { libc::setsockopt(server.as_raw_fd(), libc::SOL_SOCKET, libc::SO_SNDBUF, (&size as *const libc::c_int).cast(), std::mem::size_of::<libc::c_int>() as libc::socklen_t) };
        assert_eq!(rc, 0);
        (server, client)
    }

    fn big_event(pid: u32) -> Event {
        Event { pid, time_ms: 1, operation: Operation::Write, category: EventCategory::ScalarWrite, source: EventSource::LibbpfCore, bytes: Some(1), path: Some(format!("/{}", "a".repeat(3000))) }
    }

    #[test]
    fn a_stalled_desktop_does_not_delay_another_by_more_than_10_ms() {
        // A desktop that never reads blocks its own writer; a second desktop must still get each event within 10 ms, and the
        // stalled one must stay connected. Scheduler noise on a busy machine can spoil one attempt, so the best of three counts.
        let mut best = Duration::MAX;
        for _ in 0..3 {
            let hub = Arc::new(Hub::default());
            hub.set_attached();
            let (stalled, _never_reads) = small_buffer_pair();
            hub.add(stalled).unwrap();
            let (fast, mut fast_peer) = UnixStream::pair().unwrap();
            hub.add(fast).unwrap();
            read_handshake(&mut fast_peer).unwrap();
            let (tx, rx) = std::sync::mpsc::channel::<(u32, Instant)>();
            std::thread::spawn(move || {
                fast_peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                while let Ok(m) = crate::linux_collector_protocol::read_message(&mut fast_peer) {
                    if let crate::linux_collector_protocol::Message::Event(e) = m { if tx.send((e.pid, Instant::now())).is_err() { break; } }
                }
            });
            let mut worst = Duration::ZERO;
            for pid in 1..=200u32 {
                let t = Instant::now();
                hub.publish(&big_event(pid));
                worst = worst.max(t.elapsed()); // the hub's own critical path
                let (got, at) = rx.recv_timeout(Duration::from_secs(5)).expect("the fast desktop gets every event");
                assert_eq!(got, pid);
                worst = worst.max(at.duration_since(t));
            }
            assert_eq!(hub.client_count(), 2, "a full queue does not evict the slow desktop");
            best = best.min(worst);
        }
        assert!(best <= Duration::from_millis(10), "worst delay {best:?}");
    }

    fn counted_event(pid: u32) -> Arc<Event> { Arc::new(Event { pid, time_ms: 1, operation: Operation::Read, category: EventCategory::ScalarRead, source: EventSource::LibbpfCore, bytes: Some(1), path: None }) }

    /// An outbox whose spill file is under the test folder (MAPIO_TEST_DIR), never the data folder.
    fn test_outbox(tag: &str) -> Arc<Outbox> {
        let dir = crate::bench::scratch_dir(tag).expect("set MAPIO_TEST_DIR to run the collector tests").join("collector-spill");
        std::fs::create_dir_all(&dir).unwrap();
        Outbox::new(Spill::create(&dir.join(format!("{tag}.spill"))).unwrap())
    }

    #[test]
    fn a_full_queue_spills_each_further_event_and_sends_all_of_them_in_order_with_none_dropped() {
        let (ob, stats) = (test_outbox("spill_order"), Stats::default());
        let results: Vec<bool> = (0..5).map(|i| ob.push_event(&counted_event(i), 2, &stats)).collect();
        assert_eq!(results, [true; 5]);
        assert_eq!(stats.dropped_events.load(Relaxed), 0, "nothing is dropped while the disk takes the spill");
        assert_eq!(stats.spilled_events.load(Relaxed), 3, "the three past the queue cap were spilled, and counted");
        // a control frame sent while events are spilled waits behind them
        assert!(ob.push_control(Out::Handshake));
        ob.close();
        let mut wire = Vec::new();
        while let Some(m) = ob.next() {
            match m {
                Out::Raw(bytes, _) => wire.extend_from_slice(&bytes),
                other => wire.extend_from_slice(&encode_batch(std::slice::from_ref(&other)).buf),
            }
        }
        let mut want = Vec::new();
        for i in 0..5 {
            want.extend_from_slice(&encode_batch(&[Out::Event(counted_event(i))]).buf);
        }
        want.extend_from_slice(&encode_batch(&[Out::Handshake]).buf);
        assert_eq!(wire, want, "every message arrives, in order, byte for byte");
    }

    #[test]
    fn a_failed_connection_counts_every_event_it_never_delivered() {
        let (ob, stats) = (test_outbox("fail"), Stats::default());
        for i in 0..5 { assert!(ob.push_event(&counted_event(i), 16, &stats)); }
        assert!(ob.push_control(Out::Handshake));
        ob.fail(&stats, 1); // five queued plus the one being written
        assert_eq!(stats.dropped_events.load(Relaxed), 6, "per event, not one per removed desktop");
        assert!(ob.is_dead());
        assert!(!ob.push_event(&counted_event(7), 16, &stats), "nothing is queued for a dead desktop");
        assert_eq!(stats.dropped_events.load(Relaxed), 6);
    }

    #[test]
    fn a_desktop_that_stops_reading_keeps_its_slot_and_each_event_it_missed_is_counted() {
        let hub = Hub::with_queue_cap(4);
        hub.set_attached();
        let (stalled, _never_reads) = small_buffer_pair();
        hub.add(stalled).unwrap();
        for pid in 1..=200u32 { hub.publish(&big_event(pid)); }
        assert_eq!(hub.client_count(), 1, "a full queue is not a reason to disconnect");
        assert_eq!(hub.stats.dropped_clients.load(Relaxed), 0);
        // Past the 4-event queue the rest spill to disk for the desktop: none is dropped while the disk takes them.
        assert_eq!(hub.stats.dropped_events.load(Relaxed), 0, "nothing dropped: the full queue spills");
        assert_eq!(hub.stats.sent.load(Relaxed), 200, "sent counts events handed to the desktops");
    }

    #[test]
    fn auto_probes_in_order_and_lists_refusals_in_that_order() {
        use std::cell::RefCell;
        let log = RefCell::new(Vec::new());
        let err = choose_auto(Err("c".into()), || { log.borrow_mut().push("bpftrace"); Err("b".into()) }, || { log.borrow_mut().push("fanotify"); Err("f".into()) }).unwrap_err();
        assert_eq!(*log.borrow(), ["bpftrace", "fanotify"], "each later source is probed once, after the earlier ones refused");
        let at = |needle: &str| err.find(needle).unwrap_or_else(|| panic!("{needle} missing in {err}"));
        assert!(at("core: c") < at("bpftrace: b") && at("bpftrace: b") < at("fanotify: f"), "{err}");
        // bpftrace attaches: its banner names the core refusal only, and fanotify is never probed
        let (src, line) = choose_auto(Err("c".into()), || Ok(()), || panic!("fanotify probed")).unwrap();
        assert_eq!(src, AutoSource::Bpftrace);
        assert!(line.contains("refused core: c") && !line.contains("fanotify"), "{line}");
        // fanotify is the last resort: both refusals are named, in order
        let (src, line) = choose_auto(Err("c".into()), || Err("b".into()), || Ok(())).unwrap();
        assert_eq!(src, AutoSource::Fanotify);
        assert!(line.find("core: c").unwrap() < line.find("bpftrace: b").unwrap(), "{line}");
    }

    #[test]
    fn removed_stalled_desktops_cannot_pile_up_writer_threads_past_the_limit() {
        let hub = Hub::with_queue_cap(4);
        hub.set_attached();
        let mut peers = Vec::new();
        let mut ids = Vec::new();
        // two rounds of MAX_CLIENTS stalled desktops, each removed at once: their writers are blocked on peers that never read
        for _ in 0..2 {
            for _ in 0..MAX_CLIENTS {
                let (srv, peer) = small_buffer_pair();
                ids.push(hub.add(srv).unwrap());
                peers.push(peer);
            }
            for pid in 1..=20u32 { hub.publish(&big_event(pid)); }
            for id in ids.drain(..) { hub.remove(id); }
        }
        assert_eq!(hub.client_count(), 0);
        let (srv, _p) = small_buffer_pair();
        assert!(hub.add(srv).is_err(), "writers of removed desktops still count: {} live", hub.live_writers());
        // they all end within the drain deadline, not after one 30 s write timeout each
        let t = Instant::now();
        while hub.live_writers() != 0 {
            assert!(t.elapsed() < DRAIN_DEADLINE + Duration::from_secs(3), "{} writers still running", hub.live_writers());
            std::thread::sleep(Duration::from_millis(20));
        }
        let (srv, _p) = small_buffer_pair();
        assert!(hub.add(srv).is_ok());
    }

    #[test]
    fn a_collector_admits_root_its_own_user_the_socket_group_and_its_members_only() {
        // (peer uid, peer primary gid, collector euid, socket group gid, peer listed in that group)
        assert!(peer_admitted(0, 0, 0, Some(990), false), "root");
        assert!(peer_admitted(1000, 990, 0, Some(990), false), "primary group is the socket group");
        assert!(peer_admitted(1000, 1000, 0, Some(990), true), "a member of the socket group");
        assert!(!peer_admitted(1000, 1000, 0, Some(990), false), "neither in the group nor a member");
        assert!(!peer_admitted(1000, 1000, 0, None, true), "no socket group: only root and the collector's own user");
        assert!(peer_admitted(1000, 1000, 1000, None, false), "the collector's own user");
    }

    #[test]
    fn peer_group_membership_comes_from_the_system_not_from_the_peer() {
        // The current process is in its own primary group, which the group list must include.
        let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
        assert!(peer_in_group(uid, gid));
        assert!(!peer_in_group(uid, u32::MAX - 1), "a group the user is not in");
    }

    #[test]
    fn auto_takes_core_first_and_does_not_probe_the_others() {
        let choice = choose_auto(Ok(()), || panic!("bpftrace probed"), || panic!("fanotify probed")).unwrap();
        assert_eq!(choice.0, AutoSource::Core);
    }

    #[test]
    fn auto_falls_back_to_bpftrace_then_fanotify_and_says_why_each_was_refused() {
        let (source, line) = choose_auto(Err("no CO-RE object".into()), || Ok(()), || panic!("fanotify probed")).unwrap();
        assert_eq!(source, AutoSource::Bpftrace);
        assert!(line.contains("bpftrace") && line.contains("no CO-RE object"), "{line}");

        let (source, line) = choose_auto(Err("no CO-RE object".into()), || Err("bpftrace not found".into()), || Ok(())).unwrap();
        assert_eq!(source, AutoSource::Fanotify);
        assert!(line.contains("fanotify") && line.contains("no CO-RE object") && line.contains("bpftrace not found"), "{line}");
        assert!(line.contains("no byte counts"), "the banner says what is lost: {line}");
    }

    #[test]
    fn auto_refuses_when_no_source_is_available_and_names_all_three() {
        let err = choose_auto(Err("core refused".into()), || Err("bpftrace refused".into()), || Err("fanotify refused".into())).unwrap_err();
        assert!(err.contains("core refused") && err.contains("bpftrace refused") && err.contains("fanotify refused"), "{err}");
    }

    #[test]
    fn own_pid_is_ignored() {
        let (server, mut client) = UnixStream::pair().unwrap();
        let hub = Hub::default();
        hub.add(server).unwrap();
        hub.set_attached();
        read_handshake(&mut client).unwrap();
        pump(io::Cursor::new("R 5 3 10\n"), &hub, Path::new("/nonexistent"), 5);
        assert_eq!(hub.stats.sent.load(Relaxed), 0);
    }

    #[test]
    fn pause_is_acknowledged_after_the_tracer_has_exited() {
        let dir = fixture_dir("pause");
        let data = fake_proc(&dir);
        let cfg = fake_tracer(&dir, "echo READY\nwhile :; do echo 'R 1 3 1'; echo 'W 1 3 1'; echo 'R 77 9 100'; sleep 0.02; done");
        let hub = Arc::new(Hub::default());
        let (server, mut client) = UnixStream::pair().unwrap();
        let id = hub.add(server).unwrap();
        let shutdown = Arc::new(AtomicBool::new(false));
        let t = { let (cfg, hub, dir, sd) = (cfg.clone(), hub.clone(), dir.clone(), shutdown.clone()); std::thread::spawn(move || trace_forever(&cfg, &hub, &dir, 1, &sd)) };
        read_handshake(&mut client).unwrap();
        assert_eq!(read_event_skipping_status(&mut client).path.as_deref(), Some(data.to_str().unwrap()));
        hub.set_paused(id, true);
        let st = read_until_status(&mut client, "stopped");
        assert_eq!(hub.state(), Tracing::Idle, "the ack is sent only once the tracer was reaped");
        assert!(st.sent > 0);
        // resume: the tracer starts again and the same desktop gets events again, without a second handshake
        hub.set_paused(id, false);
        assert_eq!(read_event_skipping_status(&mut client).pid, 77);
        shutdown.store(true, Relaxed);
        hub.remove(id);
        drop(client);
        t.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn read_event_skipping_status(client: &mut UnixStream) -> Event {
        client.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        loop {
            if let crate::linux_collector_protocol::Message::Event(e) = crate::linux_collector_protocol::read_message(&mut *client).unwrap() { return e; }
        }
    }

    #[test]
    fn tracer_that_never_prints_ready_is_killed_and_reported_not_attached() {
        let dir = fixture_dir("noready");
        let cfg = fake_tracer(&dir, "echo 'ERROR: Could not resolve symbol' >&2\nexec sleep 30");
        let hub = Arc::new(Hub::default());
        let (server, mut client) = UnixStream::pair().unwrap();
        hub.add(server).unwrap();
        let started = Instant::now();
        let end = trace_once(&cfg, &hub, &dir, 1);
        assert!(started.elapsed() < Duration::from_secs(5), "the watchdog must kill a hung tracer");
        let SessionEnd::AttachFailed(detail) = end else { panic!("must not report success") };
        assert!(detail.contains("Could not resolve symbol"), "{detail}");
        hub.set_attach_failed(&detail);
        let err = read_handshake(&mut client).unwrap_err();
        assert!(err.to_string().contains("Could not resolve symbol"), "{err}");
        // a tracer that exits at once is also a failure, and a missing binary too
        let cfg = fake_tracer(&dir, "exit 3");
        assert!(matches!(trace_once(&cfg, &hub, &dir, 1), SessionEnd::AttachFailed(_)));
        let mut missing = cfg;
        missing.program = PathBuf::from("/nonexistent/bpftrace");
        assert!(matches!(trace_once(&missing, &hub, &dir, 1), SessionEnd::AttachFailed(_)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ready_alone_does_not_prove_attach_the_collectors_own_read_and_write_must_show() {
        let dir = fixture_dir("proof");
        let hub = Arc::new(Hub::default());
        let (server, mut client) = UnixStream::pair().unwrap();
        let id = hub.add(server).unwrap();
        // BEGIN fired but a later probe failed: the tracer exits right after READY
        let cfg = fake_tracer(&dir, "echo READY\necho 'ERROR: attach failed for sys_exit_pread64' >&2\nexit 1");
        let SessionEnd::AttachFailed(why) = trace_once(&cfg, &hub, &dir, 1) else { panic!("READY alone must not count as attached") };
        assert!(why.contains("attach failed") && why.contains("did not report"), "{why}");
        assert_eq!(hub.state(), Tracing::Idle);
        client.set_nonblocking(true).unwrap();
        let mut b = [0u8; 4];
        assert_eq!(client.read(&mut b).unwrap_err().kind(), io::ErrorKind::WouldBlock, "no handshake was sent");
        // only the read probe works: the write probe is dead
        let cfg = fake_tracer(&dir, "echo READY\nwhile :; do echo 'R 1 3 1'; sleep 0.02; done");
        assert!(matches!(trace_once(&cfg, &hub, &dir, 1), SessionEnd::AttachFailed(_)));
        // no canary dir means no proof is requested (diagnostics)
        let mut cfg = fake_tracer(&dir, "echo READY\nexec sleep 30");
        cfg.canary_dir = None;
        cfg.idle_stop = Duration::from_millis(50);
        hub.remove(id);
        assert!(matches!(trace_once(&cfg, &hub, &dir, 1), SessionEnd::Ended { .. }));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn evicted_desktops_see_end_of_stream_through_the_accept_loop() {
        let dir = fixture_dir("evict");
        let sock = dir.join("c.sock");
        let listener = bind_private_socket(&sock, 0o600, None).unwrap();
        let hub = Arc::new(Hub::default());
        { let hub = hub.clone(); std::thread::spawn(move || accept_loop(listener, hub)); }
        let mut c = UnixStream::connect(&sock).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        crate::linux_collector_protocol::write_resume(&mut c).unwrap(); // a new connection wants nothing until it asks
        let t = Instant::now();
        while !hub.wanted() { assert!(t.elapsed() < Duration::from_secs(5)); std::thread::sleep(Duration::from_millis(5)); }
        hub.set_attach_failed("probes failed");
        assert!(read_handshake(&mut c).is_err(), "told why");
        let mut b = [0u8; 1];
        assert_eq!(c.read(&mut b).unwrap(), 0, "and then disconnected, even though the reader thread holds a clone");
        assert_eq!(hub.client_count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stopped_ack_is_only_given_when_no_other_desktop_would_restart_tracing() {
        use crate::linux_collector_protocol::{read_message, Message};
        let hub = Hub::default();
        let (a, mut ca) = UnixStream::pair().unwrap();
        let (b, _cb) = UnixStream::pair().unwrap();
        let ida = hub.add(a).unwrap();
        let idb = hub.add(b).unwrap();
        ca.set_nonblocking(true).unwrap();
        let mut buf = [0u8; 8];
        // idle, but desktop b is unpaused: a's pause must not be acknowledged
        hub.set_paused(ida, true);
        assert_eq!(ca.read(&mut buf).unwrap_err().kind(), io::ErrorKind::WouldBlock);
        hub.set_stopped();
        assert_eq!(ca.read(&mut buf).unwrap_err().kind(), io::ErrorKind::WouldBlock, "tracer exit with another active desktop is not an ack");
        // once b pauses too, the pause is acknowledged
        hub.set_paused(idb, true);
        hub.set_stopped();
        ca.set_nonblocking(false).unwrap();
        ca.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        assert!(matches!(read_message(&mut ca).unwrap(), Message::Status(s) if s.state == "stopped"));
        // a pause that lands after the session was started is not acknowledged until the tracer exits
        let hub = Hub::default();
        let (c, mut cc) = UnixStream::pair().unwrap();
        let idc = hub.add(c).unwrap();
        assert!(hub.begin_session());
        hub.set_paused(idc, true);
        cc.set_nonblocking(true).unwrap();
        assert_eq!(cc.read(&mut buf).unwrap_err().kind(), io::ErrorKind::WouldBlock);
        assert!(!hub.begin_session(), "everyone paused: no tracer is started");
        hub.set_stopped();
        cc.set_nonblocking(false).unwrap();
        cc.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        assert!(matches!(read_message(&mut cc).unwrap(), Message::Status(s) if s.state == "stopped"));
    }

    #[test]
    fn tracer_stops_when_the_last_desktop_leaves() {
        let dir = fixture_dir("idle");
        fake_proc(&dir);
        let cfg = fake_tracer(&dir, "echo READY\necho 'R 1 3 1'\necho 'W 1 3 1'\nexec sleep 30");
        let hub = Arc::new(Hub::default());
        let (server, client) = UnixStream::pair().unwrap();
        let id = hub.add(server).unwrap();
        let t = { let (cfg, hub, dir) = (cfg.clone(), hub.clone(), dir.clone()); std::thread::spawn(move || trace_once(&cfg, &hub, &dir, 1)) };
        let started = Instant::now();
        while hub.state() != Tracing::Attached { assert!(started.elapsed() < Duration::from_secs(5)); std::thread::sleep(Duration::from_millis(10)); }
        drop(client);
        hub.remove(id);
        assert!(matches!(t.join().unwrap(), SessionEnd::Ended { unexpected: false }));
        assert_eq!(hub.state(), Tracing::Idle);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn script_signals_readiness_from_begin() {
        let s = script();
        assert!(s.contains("BEGIN") && s.contains("printf(\"READY\\n\")"));
        assert!(!s.contains("WRITE_NR"), "syscall numbers are filled in");
    }

    #[test]
    fn private_socket_is_bound_with_final_mode_and_leaves_nothing_behind() {
        let dir = fixture_dir("bind");
        let sock = dir.join("collector.sock");
        let gid = unsafe { libc::getegid() };
        let listener = bind_private_socket(&sock, 0o660, Some(gid)).unwrap();
        let m = std::fs::metadata(&sock).unwrap();
        assert_eq!(m.mode() & 0o777, 0o660);
        assert_eq!(m.gid(), gid);
        let leftovers: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(leftovers, vec![std::ffi::OsString::from("collector.sock")], "the staging directory is removed");
        // the renamed socket still accepts
        let t = std::thread::spawn(move || listener.accept().map(|_| ()).is_ok());
        UnixStream::connect(&sock).unwrap();
        assert!(t.join().unwrap());
        // a stale staging directory from a crashed run is replaced, a failing chown is an error (no silent exposure)
        std::fs::create_dir_all(dir.join(format!(".bind-{}", std::process::id())).join("junk")).unwrap();
        let sock2 = dir.join("two.sock");
        bind_private_socket(&sock2, 0o600, None).unwrap();
        assert_eq!(std::fs::metadata(&sock2).unwrap().mode() & 0o777, 0o600);
        if unsafe { libc::geteuid() } != 0 {
            assert!(bind_private_socket(&dir.join("three.sock"), 0o660, Some(0)).is_err() || unsafe { libc::getegid() } == 0);
            assert!(!dir.join("three.sock").exists(), "a socket whose group could not be set must not be published");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bpftrace_is_resolved_only_from_trusted_absolute_paths() {
        let dir = fixture_dir("exe");
        let uid = unsafe { libc::geteuid() };
        let good = dir.join("bpftrace");
        std::fs::write(&good, b"#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&good, std::fs::Permissions::from_mode(0o755)).unwrap();
        let g = good.to_str().unwrap();
        assert_eq!(resolve_trusted_exe(&["/nonexistent/bpftrace", g], uid).unwrap(), good);
        assert!(resolve_trusted_exe(&[g], uid.wrapping_add(1)).unwrap_err().contains("owned by uid"));
        std::fs::set_permissions(&good, std::fs::Permissions::from_mode(0o775)).unwrap();
        assert!(resolve_trusted_exe(&[g], uid).unwrap_err().contains("writable"));
        std::fs::set_permissions(&good, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(resolve_trusted_exe(&[g], uid).unwrap_err().contains("not executable"));
        assert!(resolve_trusted_exe(&[dir.to_str().unwrap()], uid).unwrap_err().contains("not a regular file"));
        assert!(resolve_trusted_exe(&[], uid).is_err());
        assert!(BPFTRACE_ALLOWLIST.iter().all(|p| p.starts_with('/')));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn auto_probe_accepts_a_tracer_that_attaches_and_refuses_one_that_does_not() {
        let dir = fixture_dir("probe");
        let me = std::process::id();
        // Prints READY and keeps showing a read and a write from this pid, as a working script does.
        let good = fake_tracer(&dir, &format!("echo READY\nwhile :; do echo \"R {me} 3 1\"; echo \"W {me} 3 1\"; sleep 0.02; done"));
        probe_bpftrace(good, &dir, me).expect("a tracer that shows the collector's own read and write is accepted");
        // Exits before READY, so the probe refuses it and auto can fall through to the next source.
        let bad = fake_tracer(&dir, "echo 'kprobe refused' 1>&2\nexit 1");
        assert!(probe_bpftrace(bad, &dir, me).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- packaging: maintainer scripts, unit file and the static checker ----

    fn repo_root() -> PathBuf { Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf() }

    fn sh(args: &[&str], path: &str, cwd: &Path) -> (bool, String) {
        let out = Command::new("/bin/sh").args(args).current_dir(cwd).env("PATH", path).output().unwrap();
        (out.status.success(), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
    }

    /// Copy the packaging sources and bundle config into `dir` with the same relative layout the checker expects.
    fn copy_packaging(dir: &Path) -> PathBuf {
        let root = repo_root();
        let lin = dir.join("packaging/linux");
        std::fs::create_dir_all(&lin).unwrap();
        std::fs::create_dir_all(dir.join("src-tauri")).unwrap();
        for e in std::fs::read_dir(root.join("packaging/linux")).unwrap() {
            let e = e.unwrap();
            std::fs::copy(e.path(), lin.join(e.file_name())).unwrap();
        }
        std::fs::copy(root.join("src-tauri/tauri.linux.conf.json"), dir.join("src-tauri/tauri.linux.conf.json")).unwrap();
        // the checker also reads the CO-RE object allowlist, to keep the packaged path and the code's search path equal
        std::fs::create_dir_all(dir.join("src-tauri/src")).unwrap();
        std::fs::copy(root.join("src-tauri/src/linux_collector_core.rs"), dir.join("src-tauri/src/linux_collector_core.rs")).unwrap();
        // the checker also reads the Windows bundle config, the display-mode reader and the dev collector scripts
        std::fs::copy(root.join("src-tauri/tauri.windows.conf.json"), dir.join("src-tauri/tauri.windows.conf.json")).unwrap();
        std::fs::copy(root.join("src-tauri/src/linux_gui.rs"), dir.join("src-tauri/src/linux_gui.rs")).unwrap();
        std::fs::create_dir_all(dir.join("scripts/linux")).unwrap();
        for n in ["release.sh", "release.ps1"] { std::fs::copy(root.join("scripts").join(n), dir.join("scripts").join(n)).unwrap(); }
        for e in std::fs::read_dir(root.join("scripts/linux")).unwrap() {
            let e = e.unwrap();
            if e.path().is_file() { std::fs::copy(e.path(), dir.join("scripts/linux").join(e.file_name())).unwrap(); }
        }
        lin
    }

    fn edit(path: &Path, from: &str, to: &str) {
        let s = std::fs::read_to_string(path).unwrap();
        assert!(s.contains(from), "{} lacks {from}", path.display());
        std::fs::write(path, s.replace(from, to)).unwrap();
    }

    #[test]
    fn packaging_checker_passes_the_repo_and_rejects_each_regression() {
        let dir = fixture_dir("pkg-check");
        let lin = copy_packaging(&dir);
        let check = |lin: &Path| sh(&[lin.join("check-packaging.sh").to_str().unwrap()], "/usr/bin:/bin", &dir);
        let (ok, out) = check(&lin);
        assert!(ok, "{out}");
        // each regression the review found must be caught
        let cases: [(&str, &str, &str, &str); 7] = [
            ("../../src-tauri/tauri.linux.conf.json", "\"/usr/lib/mapio/mapio_collector.bpf.o\"", "\"/usr/lib/mapio/other.o\"", "must ship the CO-RE object"),
            ("../../src-tauri/tauri.linux.conf.json", "\"libbpf1\"", "\"libother\"", "libbpf1"),
            ("mapio-collector.service", "RuntimeDirectoryMode=0750", "RuntimeDirectoryMode=0755", "0750"),
            ("mapio-collector.service", "CapabilityBoundingSet=CAP_BPF", "#CapabilityBoundingSet=CAP_BPF", "bound capabilities"),
            ("prerm.sh", "  deconfigure)", "  deconfigure|upgrade)", "must not mention upgrade"),
            ("postinst.sh", "systemctl try-restart", "systemctl status", "restart the service on upgrade"),
            ("../../src-tauri/tauri.linux.conf.json", "/usr/bin/mapio-bench", "/usr/bin/other", "mapio-bench"),
        ];
        for (file, from, to, want) in cases {
            let d = fixture_dir("pkg-mut");
            let l = copy_packaging(&d);
            edit(&l.join(file), from, to);
            let (ok, out) = sh(&[l.join("check-packaging.sh").to_str().unwrap()], "/usr/bin:/bin", &d);
            assert!(!ok && out.contains(want), "{file}: {out}");
            let _ = std::fs::remove_dir_all(&d);
        }
        // the original defect: an unconditional disable in prerm
        let d = fixture_dir("pkg-old");
        let l = copy_packaging(&d);
        std::fs::write(l.join("prerm.sh"), "#!/bin/sh\nset -e\nsystemctl disable --now mapio-collector.service || true\n").unwrap();
        let (ok, out) = sh(&[l.join("check-packaging.sh").to_str().unwrap()], "/usr/bin:/bin", &d);
        assert!(!ok && out.contains("prerm must branch"), "{out}");
        let _ = std::fs::remove_dir_all(&d);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Run a maintainer script against a fake systemctl/getent/groupadd and return what it called.
    fn run_maintainer(script: &str, args: &[&str], systemd_present: bool) -> String {
        run_maintainer_with_state(script, args, systemd_present, &fixture_dir("pkg-state"))
    }

    /// `state` stands in for /var/lib/mapio, so a prerm and a later postinst can share it.
    fn run_maintainer_with_state(script: &str, args: &[&str], systemd_present: bool, state: &Path) -> String {
        let dir = fixture_dir("pkg-run");
        let bin = dir.join("bin");
        let rundir = dir.join("run-systemd-system");
        std::fs::create_dir_all(&bin).unwrap();
        if systemd_present { std::fs::create_dir_all(&rundir).unwrap(); }
        let log = dir.join("calls.log");
        for tool in ["systemctl", "groupadd"] {
            std::fs::write(bin.join(tool), format!("#!/bin/sh\necho \"{tool} $*\" >> '{}'\n", log.display())).unwrap();
        }
        std::fs::write(bin.join("getent"), "#!/bin/sh\nexit 1\n").unwrap();
        for t in ["systemctl", "groupadd", "getent"] { std::fs::set_permissions(bin.join(t), std::fs::Permissions::from_mode(0o755)).unwrap(); }
        let script_path = dir.join("script.sh");
        let body = std::fs::read_to_string(repo_root().join("packaging/linux").join(script)).unwrap();
        std::fs::write(&script_path, body.replace("/run/systemd/system", rundir.to_str().unwrap()).replace("/var/lib/mapio", state.to_str().unwrap())).unwrap();
        let path = format!("{}:/usr/bin:/bin", bin.display());
        let mut a = vec![script_path.to_str().unwrap()];
        a.extend_from_slice(args);
        let (ok, out) = sh(&a, &path, &dir);
        assert!(ok, "{script} {args:?}: {out}");
        let calls = std::fs::read_to_string(&log).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&dir);
        calls
    }

    #[test]
    fn prerm_disables_the_service_only_on_removal_not_on_upgrade() {
        assert_eq!(run_maintainer("prerm.sh", &["upgrade", "2.0"], true), "");
        assert_eq!(run_maintainer("prerm.sh", &["failed-upgrade", "2.0"], true), "");
        assert_eq!(run_maintainer("prerm.sh", &["remove"], true), "systemctl disable --now mapio-collector.service\n");
        assert_eq!(run_maintainer("prerm.sh", &["remove"], false), "", "no systemd, nothing to call");
    }

    #[test]
    fn postinst_enables_on_first_install_and_restarts_on_upgrade() {
        let first = run_maintainer("postinst.sh", &["configure"], true);
        assert_eq!(first, "groupadd --system mapio\nsystemctl daemon-reload\nsystemctl enable --now mapio-collector.service\n");
        let upgrade = run_maintainer("postinst.sh", &["configure", "1.0"], true);
        assert_eq!(upgrade, "groupadd --system mapio\nsystemctl daemon-reload\nsystemctl try-restart mapio-collector.service\n");
        assert!(!upgrade.contains("enable"), "an upgrade must not re-enable a service the admin disabled");
        assert_eq!(run_maintainer("postinst.sh", &["abort-upgrade", "1.0"], true), "");
    }

    #[test]
    fn a_reinstall_after_removal_enables_the_service_again_but_a_plain_upgrade_does_not() {
        let state = fixture_dir("pkg-removed");
        assert_eq!(run_maintainer_with_state("prerm.sh", &["remove"], true, &state), "systemctl disable --now mapio-collector.service\n");
        assert!(state.join("removed").exists());
        // dpkg passes the last configured version on a reinstall, so postinst looks like an upgrade
        let again = run_maintainer_with_state("postinst.sh", &["configure", "1.0"], true, &state);
        assert!(again.contains("systemctl enable --now mapio-collector.service"), "{again}");
        assert!(!state.join("removed").exists());
        let upgrade = run_maintainer_with_state("postinst.sh", &["configure", "1.1"], true, &state);
        assert!(upgrade.contains("try-restart") && !upgrade.contains("enable"), "{upgrade}");
        // an upgrade never leaves the marker behind
        assert_eq!(run_maintainer_with_state("prerm.sh", &["upgrade", "1.2"], true, &state), "");
        assert!(!state.join("removed").exists());
        let _ = std::fs::remove_dir_all(&state);
    }

    #[test]
    fn built_package_is_checked_for_control_scripts_files_and_unit() {
        if Command::new("dpkg-deb").arg("--version").output().is_err() { eprintln!("dpkg-deb not installed; skipping"); return; }
        // First 20 bytes of an ELF header for a 64-bit little-endian object: magic, class 2, data 1, version 1, then
        // e_type 1 at offset 16 and e_machine 247 (EM_BPF) at offset 18. A placeholder is not a BPF program.
        let mut bpf_header = [0u8; 20];
        bpf_header[..8].copy_from_slice(&[0x7f, b'E', b'L', b'F', 2, 1, 1, 0]);
        bpf_header[16] = 1;
        bpf_header[18] = 247;
        let describe = "Maintainer: test <t@example.invalid>\nDescription: Drive activity and benchmark\n A long text.\n";
        let build_as = |name: &str, with_bench: bool, object: Option<&[u8]>, about: &str| -> (bool, String) {
            let dir = fixture_dir(name);
            let lin = copy_packaging(&dir);
            let pkg = dir.join("pkg");
            for d in ["DEBIAN", "usr/libexec/mapio", "usr/lib/mapio", "usr/bin", "lib/systemd/system", "usr/lib/systemd/user", "usr/share/mapio/autostart", "usr/share/doc/mapio"] { std::fs::create_dir_all(pkg.join(d)).unwrap(); }
            if let Some(bytes) = object { std::fs::write(pkg.join("usr/lib/mapio/mapio_collector.bpf.o"), bytes).unwrap(); }
            std::fs::write(pkg.join("DEBIAN/control"), format!("Package: mapio\nVersion: 0.0.0\nArchitecture: all\nDepends: bpftrace, libbpf1\n{about}")).unwrap();
            for (src, dst) in [("postinst.sh", "postinst"), ("prerm.sh", "prerm"), ("postrm.sh", "postrm")] {
                std::fs::copy(lin.join(src), pkg.join("DEBIAN").join(dst)).unwrap();
                std::fs::set_permissions(pkg.join("DEBIAN").join(dst), std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            std::fs::write(pkg.join("usr/libexec/mapio/mapio-collector"), b"x").unwrap();
            if with_bench { std::fs::write(pkg.join("usr/bin/mapio-bench"), b"x").unwrap(); }
            std::fs::copy(lin.join("mapio-collector.service"), pkg.join("lib/systemd/system/mapio-collector.service")).unwrap();
            std::fs::copy(lin.join("mapio-display.service"), pkg.join("usr/lib/systemd/user/mapio-display.service")).unwrap();
            std::fs::copy(lin.join("mapio-display.desktop"), pkg.join("usr/share/mapio/autostart/mapio-display.desktop")).unwrap();
            for n in ["LICENSE", "LICENSE-LGPL-2.1.txt", "THIRD_PARTY_NOTICES.md"] { std::fs::write(pkg.join("usr/share/doc/mapio").join(n), b"x").unwrap(); }
            let deb = dir.join("t.deb");
            let out = Command::new("dpkg-deb").args(["--root-owner-group", "--build"]).arg(&pkg).arg(&deb).output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            let r = sh(&[lin.join("check-packaging.sh").to_str().unwrap(), deb.to_str().unwrap()], "/usr/bin:/bin", &dir);
            let _ = std::fs::remove_dir_all(&dir);
            r
        };
        let build = |name: &str, with_bench: bool, object: Option<&[u8]>| build_as(name, with_bench, object, describe);
        let (ok, out) = build("deb-good", true, Some(&bpf_header));
        assert!(ok, "{out}");
        let (ok, out) = build("deb-noobject", true, None);
        assert!(!ok && out.contains("package lacks usr/lib/mapio/mapio_collector.bpf.o"), "{out}");
        let (ok, out) = build("deb-placeholder", true, Some(b"not an elf file at all"));
        assert!(!ok && out.contains("is not an ELF file"), "{out}");
        let (ok, out) = build("deb-nobench", false, Some(&bpf_header));
        assert!(!ok && out.contains("package lacks usr/bin/mapio-bench"), "{out}");
        for (name, about, says) in [
            ("deb-nomail", describe.replace(" <t@example.invalid>", ""), "package must name a maintainer with an address"),
            ("deb-nolong", describe.replace("A long text.", "(none)"), "package must have a long description"),
            ("deb-nobenchtext", describe.replace("and benchmark", "only"), "package description must name the benchmark"),
        ] {
            let (ok, out) = build_as(name, true, Some(&bpf_header), &about);
            assert!(!ok && out.contains(says), "{name}: {out}");
        }
    }

    #[test]
    fn stopped_ack_echoes_the_nonce_is_sent_once_and_a_resume_is_announced_to_paused_desktops() {
        use crate::linux_collector_protocol::{read_message, Message};
        let hub = Hub::default();
        let (a, mut ca) = UnixStream::pair().unwrap();
        let ida = hub.add(a).unwrap();
        ca.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        hub.pause_request(ida, true, Some(4242));
        let Message::Status(s) = read_message(&mut ca).unwrap() else { panic!("status expected") };
        assert_eq!((s.state.as_str(), s.nonce), ("stopped", Some(4242)));
        // the tracer exiting later must not re-send the same acknowledgement
        hub.set_stopped();
        ca.set_nonblocking(true).unwrap();
        let mut b = [0u8; 4];
        assert_eq!(ca.read(&mut b).unwrap_err().kind(), io::ErrorKind::WouldBlock, "acknowledged once");
        ca.set_nonblocking(false).unwrap();
        // another desktop makes the collector trace again: the paused desktop is told, once
        let (o, mut co) = UnixStream::pair().unwrap();
        hub.add(o).unwrap();
        assert!(hub.begin_session());
        let Message::Status(s) = read_message(&mut ca).unwrap() else { panic!("status expected") };
        assert_eq!(s.detail.as_deref(), Some("tracer start attempted"));
        hub.set_attached();
        let Message::Status(s) = read_message(&mut ca).unwrap() else { panic!("status expected") };
        assert_eq!((s.state.as_str(), s.detail.as_deref()), ("resumed_by_other", Some("tracing is on")));
        read_handshake(&mut co).unwrap();
        // a failed attempt is announced too, and says so
        hub.set_stopped();
        assert!(hub.begin_session());
        let Message::Status(s) = read_message(&mut ca).unwrap() else { panic!("status expected") };
        assert_eq!(s.detail.as_deref(), Some("tracer start attempted"));
        hub.set_attach_failed("probes failed");
        let Message::Status(s) = read_message(&mut ca).unwrap() else { panic!("status expected") };
        assert_eq!((s.state.as_str(), s.detail.as_deref()), ("resumed_by_other", Some("start attempt failed; tracing is off")));
    }

    #[test]
    fn a_desktop_that_only_pauses_never_starts_the_tracer() {
        let hub = Hub::default();
        let (a, _ca) = UnixStream::pair().unwrap();
        let id = hub.add_waiting(a).unwrap();
        assert!(!hub.wanted() && !hub.begin_session(), "a new connection wants nothing yet");
        hub.pause_request(id, true, Some(1));
        assert!(!hub.begin_session());
        hub.pause_request(id, false, None);
        assert!(hub.begin_session(), "R asks for tracing");
    }

    #[test]
    fn bpftrace_lost_event_lines_are_counted_apart_from_filtered_samples() {
        assert_eq!(parse_lost("Lost 123 events"), Some(123));
        assert_eq!(parse_lost("WARNING: Lost 7 events"), Some(7));
        for no in ["R 1 2 3", "Lost events", "Lost 5 apples", "", "Attaching 6 probes..."] { assert_eq!(parse_lost(no), None, "{no}"); }
        let hub = Hub::default();
        let dir = fixture_dir("lost");
        fake_proc(&dir);
        hub.add(UnixStream::pair().unwrap().0).unwrap();
        pump(io::Cursor::new("Lost 40 events\nR 5 9 1\nR 77 9 1\n"), &hub, &dir, 1);
        assert_eq!(hub.stats.lost_events.load(Relaxed), 40);
        assert_eq!(hub.stats.unresolved.load(Relaxed), 0, "the vanished process is delivered with no path, not filtered");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_pause_that_lands_during_a_failed_start_is_answered_and_not_called_interference() {
        use crate::linux_collector_protocol::{read_message, Message};
        let hub = Hub::default();
        let (a, mut ca) = UnixStream::pair().unwrap();
        let (b, mut cb) = UnixStream::pair().unwrap();
        let ida = hub.add(a).unwrap();
        let idb = hub.add(b).unwrap();
        ca.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        cb.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        assert!(hub.begin_session());
        hub.pause_request(ida, true, Some(9)); // pending while the tracer is starting
        hub.pause_request(idb, true, Some(10));
        // the start fails: the tracer's exit answers both pauses, then the failure is reported
        hub.set_stopped();
        hub.set_attach_failed("probes failed");
        for (c, nonce) in [(&mut ca, 9), (&mut cb, 10)] {
            let Message::Status(s) = read_message(&mut *c).unwrap() else { panic!("status expected") };
            assert_eq!((s.state.as_str(), s.nonce), ("stopped", Some(nonce)));
            c.set_nonblocking(true).unwrap();
            let mut b = [0u8; 4];
            assert_eq!(c.read(&mut b).unwrap_err().kind(), io::ErrorKind::WouldBlock, "no interference notice for a desktop paused during the start");
            c.set_nonblocking(false).unwrap();
        }
    }

    #[test]
    fn pending_pauses_are_answered_when_the_start_fails_or_the_last_active_desktop_leaves() {
        use crate::linux_collector_protocol::{read_message, Message};
        // failed start, no tracer-exit ack in between
        let hub = Hub::default();
        let (a, mut ca) = UnixStream::pair().unwrap();
        let (w, _cw) = UnixStream::pair().unwrap();
        let ida = hub.add(a).unwrap();
        let idw = hub.add(w).unwrap();
        ca.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        assert!(hub.begin_session());
        hub.pause_request(ida, true, Some(5));
        hub.remove(idw); // the only desktop that wanted tracing leaves while the tracer is still starting
        ca.set_nonblocking(true).unwrap();
        let mut b = [0u8; 4];
        assert_eq!(ca.read(&mut b).unwrap_err().kind(), io::ErrorKind::WouldBlock, "still starting: not answered yet");
        ca.set_nonblocking(false).unwrap();
        hub.set_attach_failed("probes failed");
        let Message::Status(s) = read_message(&mut ca).unwrap() else { panic!("status expected") };
        assert_eq!((s.state.as_str(), s.nonce), ("stopped", Some(5)));
        // idle hub: the last active desktop leaving answers a pending pause
        let hub = Hub::default();
        let (a, mut ca) = UnixStream::pair().unwrap();
        let (w, _cw) = UnixStream::pair().unwrap();
        let ida = hub.add(a).unwrap();
        let idw = hub.add(w).unwrap();
        ca.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        hub.pause_request(ida, true, Some(6)); // idle, but desktop w still wants tracing: pending
        ca.set_nonblocking(true).unwrap();
        assert_eq!(ca.read(&mut b).unwrap_err().kind(), io::ErrorKind::WouldBlock);
        ca.set_nonblocking(false).unwrap();
        hub.remove(idw);
        let Message::Status(s) = read_message(&mut ca).unwrap() else { panic!("status expected") };
        assert_eq!((s.state.as_str(), s.nonce), ("stopped", Some(6)));
    }

    #[test]
    fn a_second_pause_without_a_resume_is_not_called_acknowledged_while_unanswered() {
        use crate::linux_collector_protocol::{read_message, Message};
        let hub = Hub::default();
        let (a, mut ca) = UnixStream::pair().unwrap();
        let ida = hub.add(a).unwrap();
        ca.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        hub.pause_request(ida, true, Some(1)); // idle and alone: answered at once
        let Message::Status(s) = read_message(&mut ca).unwrap() else { panic!("status expected") };
        assert_eq!((s.state.as_str(), s.nonce), ("stopped", Some(1)));
        let (w, _cw) = UnixStream::pair().unwrap();
        let idw = hub.add(w).unwrap(); // another desktop wants tracing
        hub.pause_request(ida, true, Some(2)); // pause again, no resume between: unanswered
        assert!(hub.begin_session());
        let hold = |c: &mut UnixStream| { c.set_nonblocking(true).unwrap(); let mut b = [0u8; 4]; let r = c.read(&mut b).unwrap_err().kind(); c.set_nonblocking(false).unwrap(); r };
        assert_eq!(hold(&mut ca), io::ErrorKind::WouldBlock, "no notice for a pause that is still unanswered");
        hub.pause_request(idw, true, Some(3));
        hub.set_stopped();
        hub.set_attach_failed("probes failed");
        let Message::Status(s) = read_message(&mut ca).unwrap() else { panic!("status expected") };
        assert_eq!((s.state.as_str(), s.nonce), ("stopped", Some(2)));
        assert_eq!(hold(&mut ca), io::ErrorKind::WouldBlock, "and no resumed_by_other after the answer");
    }

    fn status_frame(sent: u64) -> Status {
        Status { state: "attached".into(), sent, filtered: 0, lost_events: 0, dropped_clients: 0, dropped_events: 0, detail: None, nonce: None }
    }

    /// What the writer sent before batching: each message on its own, an unsendable event once more without its path.
    fn one_by_one(items: &[Out]) -> Vec<u8> {
        let mut seq = Vec::new();
        for m in items {
            match m {
                Out::Handshake => write_handshake(&mut seq).unwrap(),
                Out::Status(s) => write_status(&mut seq, s).unwrap(),
                Out::Failure(d, s) => write_attach_failure(&mut seq, d, s).unwrap(),
                Out::Event(e) => send_event(&mut seq, e).unwrap(),
                Out::Raw(bytes, _) => seq.extend_from_slice(bytes),
                Out::Kill(r) => crate::linux_collector_protocol::write_kill_reply(&mut seq, r).unwrap(),
                Out::Probe => crate::linux_collector_protocol::write_probe_reply(&mut seq).unwrap(),
            }
        }
        seq
    }

    #[test]
    fn a_batch_is_the_same_bytes_as_the_frames_sent_one_by_one() {
        let mut hostile = (*counted_event(3)).clone();
        hostile.path = Some("relative/never/leaves/the/helper".into()); // fails validation: sent again without its path
        let mut long = (*counted_event(4)).clone();
        long.path = Some(format!("/{}", "x".repeat(300)));
        let items = vec![Out::Handshake, Out::Status(status_frame(1)), Out::Event(counted_event(1)), Out::Event(Arc::new(hostile)),
                         Out::Event(Arc::new(long)), Out::Status(status_frame(2)), Out::Event(counted_event(2))];
        let enc = encode_batch(&items);
        let seq = one_by_one(&items);
        assert_eq!(enc.buf, seq);
        assert_eq!(enc.failed_at, None);
        assert_eq!(enc.event_ends.len(), 4);
        assert!(enc.event_ends.windows(2).all(|w| w[0] < w[1]) && *enc.event_ends.last().unwrap() == seq.len());
        // and every event frame in it reads back, in order, through the protocol reader
        let mut rd = &enc.buf[4..]; // past the handshake
        let mut pids = Vec::new();
        while !rd.is_empty() {
            if let crate::linux_collector_protocol::Message::Event(e) = crate::linux_collector_protocol::read_message(&mut rd).unwrap() { pids.push((e.pid, e.path.is_some())) }
        }
        assert_eq!(pids, [(1, false), (3, false), (4, true), (2, false)]);
    }

    #[test]
    fn a_message_that_cannot_be_encoded_stops_the_batch_where_it_is() {
        let too_big = Status { detail: Some("x".repeat(100_000)), ..status_frame(1) }; // "status too large"
        let one = encode_batch(&[Out::Event(counted_event(1))]);
        let enc = encode_batch(&[Out::Event(counted_event(1)), Out::Status(too_big), Out::Event(counted_event(2))]);
        assert_eq!(enc.failed_at, Some(1));
        assert_eq!(enc.buf, one.buf, "the frames before it are still sent, in order, and nothing half-written follows");
        assert_eq!(enc.event_ends, one.event_ends);
    }

    #[test]
    fn next_batch_takes_what_is_queued_in_order_up_to_the_limit() {
        let (ob, stats) = (test_outbox("misc"), Stats::default());
        for i in 1..=5 { assert!(ob.push_event(&counted_event(i), 16, &stats)); }
        assert!(ob.push_control(Out::Handshake));
        let first = ob.next_batch(4, &stats).unwrap();
        assert_eq!(first.len(), 4);
        assert!(first.iter().enumerate().all(|(i, m)| matches!(m, Out::Event(e) if e.pid == i as u32 + 1)));
        let rest = ob.next_batch(4, &stats).unwrap();
        assert!(matches!(rest[0], Out::Event(ref e) if e.pid == 5) && matches!(rest[1], Out::Handshake) && rest.len() == 2);
        // the counters follow what was taken: a full queue has room again
        for i in 0..16 { assert!(ob.push_event(&counted_event(i), 16, &stats)); }
        ob.close();
        assert_eq!(ob.next_batch(100, &stats).unwrap().len(), 16);
        assert!(ob.next_batch(100, &stats).is_none(), "closed and empty");
    }

    #[test]
    fn a_batch_of_events_is_queued_in_order_and_a_full_queue_refuses_the_rest_one_by_one() {
        let (ob, stats) = (test_outbox("batch"), Stats::default());
        let evs: Vec<Arc<Event>> = (1..=5).map(counted_event).collect();
        assert_eq!(ob.push_events(&evs, 3, &stats), 5, "the two past the cap are spilled, not refused");
        assert_eq!((stats.dropped_events.load(Relaxed), stats.spilled_events.load(Relaxed)), (0, 2));
        let got = ob.next_batch(3, &stats).unwrap();
        assert!(got.iter().enumerate().all(|(i, m)| matches!(m, Out::Event(e) if e.pid == i as u32 + 1)) && got.len() == 3);
        let rest = ob.next_batch(10, &stats).unwrap();
        assert!(rest.iter().all(|m| matches!(m, Out::Raw(_, true))) && rest.len() == 2, "the spilled two, in order, as event frames");
        ob.fail(&stats, 0);
        assert_eq!(ob.push_events(&evs, 3, &stats), 0, "nothing is queued for a dead desktop");
    }

    #[test]
    fn publish_batch_delivers_in_order_and_counts_like_publish() {
        use crate::linux_collector_protocol::{read_message, Message};
        let hub = Hub::default();
        hub.set_attached();
        let (srv, mut peer) = UnixStream::pair().unwrap();
        hub.add(srv).unwrap();
        read_handshake(&mut peer).unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        hub.publish_batch((1..=50u32).map(|p| (*counted_event(p)).clone()).collect());
        hub.publish_batch(Vec::new()); // nothing to do, nothing sent
        let mut pids = Vec::new();
        while pids.len() < 50 {
            match read_message(&mut peer).unwrap() { Message::Event(e) => pids.push(e.pid), Message::Status(_) => {}, Message::Handshake => {}, Message::BlockHist(_) => {} }
        }
        assert_eq!(pids, (1..=50).collect::<Vec<u32>>());
        assert_eq!(hub.stats.sent.load(Relaxed), 50);
        // before tracing is attached nothing is published
        let idle = Hub::default();
        idle.publish_batch(vec![(*counted_event(1)).clone()]);
        assert_eq!(idle.stats.sent.load(Relaxed), 0);
    }

    #[test]
    fn a_writer_that_went_to_sleep_between_bursts_wakes_for_the_next_one() {
        // The queue wakes the writer only when it goes from empty to non-empty; a lost wakeup would stall a burst until the next one.
        use crate::linux_collector_protocol::{read_message, Message};
        let hub = Hub::default();
        hub.set_attached();
        let (srv, mut peer) = UnixStream::pair().unwrap();
        hub.add(srv).unwrap();
        read_handshake(&mut peer).unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut got = 0u32;
        for burst in 1..=200u32 {
            std::thread::sleep(Duration::from_millis(1)); // the writer drains and sleeps
            hub.publish_batch(vec![(*counted_event(burst)).clone(), (*counted_event(burst)).clone()]);
            hub.publish(&counted_event(burst));
            while got < burst * 3 {
                if let Message::Event(e) = read_message(&mut peer).expect("the burst arrives") { assert_eq!(e.pid, burst); got += 1; }
            }
        }
    }
}
