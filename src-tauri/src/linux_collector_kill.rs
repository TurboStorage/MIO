//! Ending another user's process through the root collector. The desktop asks over its own connection; the collector,
//! which runs as root, checks the request and signals the process through a pidfd.
//!
//! Gates, in order (the first that fails refuses, and nothing is signaled):
//! 1. an owner uid is set on the collector (`--owner-uid`); without one every request is refused;
//! 2. the request came from a peer whose kernel-reported uid (SO_PEERCRED) is the owner uid;
//! 3. the pid is not 0, 1, above i32::MAX, or the collector itself;
//! 4. a pidfd is opened for the pid (the pidfd pins the process from here on, so a reused pid cannot be reached);
//! 5. the start time read now equals the one the desktop sent (PID reuse since the list was made is a refusal);
//! 6. the process is not a kernel thread, not the requesting MapIO process or one of its descendants, not the
//!    requesting process's launching shell, and its name matches the request and is not a protected name (comm or exe).
//!
//! Then SIGTERM, a wait of `EXIT_WAIT_MS`, and SIGKILL through the same pidfd if it is still alive.

use crate::linux_collector_protocol::{read_kill_reply, write_kill_request, KillReply, KillRequest};
use crate::linux_procinfo::{descends_from, exe_name, in_system_slice, is_kernel_thread, is_protected, parent_pid, real_uid, signal, start_time, wait_exit, EXIT_WAIT_MS};
use std::io;
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

pub const REFUSED_NO_OWNER: &str = "The collector has no owner set (it was not started with --owner-uid), so it ends no process for any user.";
pub const REFUSED_PEER: &str = "This desktop is not the user the collector is set up for, so the collector ends nothing for it.";
pub const REFUSED_PROTECTED: &str = "This process is protected.";
pub const REFUSED_NO_PEER: &str = "Cannot read the requesting MapIO process; nothing was signaled.";
pub const REFUSED_NO_START: &str = "Cannot read the process start time; nothing was signaled.";
pub const REFUSED_CHANGED: &str = "The process changed since the list was made; nothing was signaled.";
pub const REFUSED_NAME: &str = "The process name changed; nothing was signaled.";
pub const REFUSED_KERNEL: &str = "Kernel threads cannot be ended here.";
pub const REFUSED_NO_EXE: &str = "This process is protected or has no executable.";
pub const REFUSED_AFTER_TERM: &str = "The process changed; SIGTERM was sent and nothing more was signaled.";
/// How long a collector gets to answer the capability probe. An older collector never answers, so this bounds the wait.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(1);
pub const REFUSED_ROOT: &str = "Processes owned by root cannot be ended here.";
pub const REFUSED_SYSTEM: &str = "Processes of system accounts cannot be ended here.";
pub const REFUSED_SERVICE: &str = "Systemd service processes cannot be ended here.";
pub const REFUSED_NO_UID: &str = "Cannot read the process owner; nothing was signaled.";
pub const REFUSED_NO_CGROUP: &str = "Cannot read the process cgroup; nothing was signaled.";
pub const REFUSED_SHARED_CONNECTION: &str = "A kill request must have its own connection.";
pub const REFUSED_OWNER_LAPSED: &str = "The collector's owner no longer has that account name or is no longer in an admin group, so it ends nothing.";

/// Who sent the request, as the kernel reports it on the socket (SO_PEERCRED).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Peer { pub pid: u32, pub uid: u32 }

enum Stop { Refused(&'static str), Failed(i32) }

impl From<&'static str> for Stop { fn from(r: &'static str) -> Self { Stop::Refused(r) } }

fn errno_of(e: &io::Error) -> i32 { e.raw_os_error().unwrap_or(libc::EIO) }

/// Decide and, when every gate passes, end the process. `proc_root` is /proc in the collector and a fixture in tests.
/// `own_pid` is the collector's pid, which is never a target.
pub fn handle(req: &KillRequest, peer: Peer, owner_uid: Option<u32>, uid_min: u32, own_pid: u32, proc_root: &Path) -> KillReply {
    match handle_inner(req, peer, owner_uid, uid_min, own_pid, proc_root) {
        Ok(()) => KillReply::Ended,
        Err(Stop::Refused(r)) => KillReply::Refused(r.into()),
        Err(Stop::Failed(e)) => KillReply::Failed(e),
    }
}

fn handle_inner(req: &KillRequest, peer: Peer, owner_uid: Option<u32>, uid_min: u32, own_pid: u32, proc_root: &Path) -> Result<(), Stop> {
    let owner = owner_uid.ok_or(REFUSED_NO_OWNER)?;
    if peer.uid != owner { return Err(Stop::Refused(REFUSED_PEER)); }
    let pid = req.pid;
    if pid == 0 || pid == 1 || pid > i32::MAX as u32 || pid == own_pid || pid == peer.pid {
        return Err(Stop::Refused(REFUSED_PROTECTED));
    }
    // The requesting MapIO process and its launching shell: both are read before the target is opened.
    let peer_stat = std::fs::read_to_string(proc_root.join(peer.pid.to_string()).join("stat")).map_err(|_| REFUSED_NO_PEER)?;
    let peer_ppid = parent_pid(&peer_stat).ok_or(REFUSED_NO_PEER)?;
    if pid == peer_ppid { return Err(Stop::Refused(REFUSED_PROTECTED)); }

    // SAFETY: pidfd_open takes a positive pid and zero flags; the result is checked before ownership is taken.
    let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as libc::pid_t, 0u32) };
    if raw < 0 { return Err(Stop::Failed(errno_of(&io::Error::last_os_error()))); }
    // SAFETY: a successful pidfd_open returns a newly owned descriptor.
    let fd = unsafe { OwnedFd::from_raw_fd(raw as i32) };

    let proc_dir = proc_root.join(pid.to_string());
    let stat = std::fs::read_to_string(proc_dir.join("stat")).map_err(|_| REFUSED_NO_START)?;
    let now = start_time(&stat).ok_or(REFUSED_NO_START)?;
    if now != req.start_time { return Err(Stop::Refused(REFUSED_CHANGED)); }
    let status = std::fs::read_to_string(proc_dir.join("status")).unwrap_or_default();
    if is_kernel_thread(&status, &stat) { return Err(Stop::Refused(REFUSED_KERNEL)); }
    // The target's owner: never root, never a system account (below UID_MIN), never a systemd service (system.slice).
    let target_uid = real_uid(&status).ok_or(REFUSED_NO_UID)?;
    if target_uid == 0 { return Err(Stop::Refused(REFUSED_ROOT)); }
    if target_uid < uid_min { return Err(Stop::Refused(REFUSED_SYSTEM)); }
    let cgroup = std::fs::read_to_string(proc_dir.join("cgroup")).map_err(|_| REFUSED_NO_CGROUP)?;
    if in_system_slice(&cgroup) { return Err(Stop::Refused(REFUSED_SERVICE)); }
    if descends_from(proc_root, pid, peer.pid) { return Err(Stop::Refused(REFUSED_PROTECTED)); }

    let comm = std::fs::read_to_string(proc_dir.join("comm")).map_err(|_| REFUSED_NAME)?;
    if comm.trim_end_matches('\n') != req.name { return Err(Stop::Refused(REFUSED_NAME)); }
    let exe = exe_name(&proc_dir);
    if exe.is_empty() { return Err(Stop::Refused(REFUSED_NO_EXE)); }
    if is_protected(comm.trim_end_matches('\n')) || is_protected(&exe) { return Err(Stop::Refused(REFUSED_PROTECTED)); }

    signal(&fd, libc::SIGTERM).map_err(|e| Stop::Failed(errno_of(&e)))?;
    if wait_exit_or_fail(&fd)? { return Ok(()); }
    // Still alive after SIGTERM: look again at the executable before SIGKILL, as the desktop path does. The pidfd still
    // names this process, so SIGKILL cannot reach a reused pid.
    if exe_name(&proc_dir) != exe || is_protected(&exe_name(&proc_dir)) { return Err(Stop::Refused(REFUSED_AFTER_TERM)); }
    signal(&fd, libc::SIGKILL).map_err(|e| Stop::Failed(errno_of(&e)))?;
    if wait_exit_or_fail(&fd)? { Ok(()) } else { Err(Stop::Failed(libc::ETIMEDOUT)) }
}

fn wait_exit_or_fail(fd: &OwnedFd) -> Result<bool, Stop> {
    wait_exit(fd, EXIT_WAIT_MS).map_err(|e| Stop::Failed(errno_of(&e)))
}

/// The desktop user the collector serves: the uid and the account name the drop-in recorded for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Owner { pub uid: u32, pub name: String }

/// Checks the owner again; the collector passes `recheck_owner`, tests pass a fixture.
pub type OwnerCheck = fn(u32, &str) -> Result<(), String>;

/// `verify_owner` with the system's name service and group lookups.
pub fn recheck_owner(uid: u32, name: &str) -> Result<(), String> { verify_owner(uid, name, account_name, in_admin_group) }

/// `handle`, after checking the owner again. The startup check alone would keep trusting a uid that was renamed,
/// removed or taken out of the admin groups while the collector kept running, so every request repeats it.
pub fn handle_owned(req: &KillRequest, peer: Peer, owner: Option<&Owner>, check: OwnerCheck, uid_min: u32, own_pid: u32, proc_root: &Path) -> KillReply {
    let Some(owner) = owner else { return KillReply::Refused(REFUSED_NO_OWNER.into()) };
    // The peer gate first, so a stranger never triggers a name-service lookup.
    if peer.uid != owner.uid { return KillReply::Refused(REFUSED_PEER.into()); }
    if let Err(why) = check(owner.uid, &owner.name) {
        eprintln!("mapio-collector: refused a kill: owner {} (uid {}): {why}", owner.name, owner.uid);
        return KillReply::Refused(REFUSED_OWNER_LAPSED.into());
    }
    handle(req, peer, Some(owner.uid), uid_min, own_pid, proc_root)
}

/// Groups whose members may own the drop-in: sudo's and the desktop installer's admin groups.
pub const ADMIN_GROUPS: [&str; 3] = ["sudo", "wheel", "admin"];
/// UID_MIN when /etc/login.defs does not give one.
pub const DEFAULT_UID_MIN: u32 = 1000;

/// Startup check of the owner the drop-in names: the uid still maps to that name, and that user is in an admin group.
/// Both lookups are passed in, so the rule is tested with fixtures. An error names the reason; the collector logs it.
pub fn verify_owner(uid: u32, name: &str, name_of_uid: impl Fn(u32) -> Option<String>, in_admin: impl Fn(u32) -> bool) -> Result<(), String> {
    if uid == 0 { return Err("the owner is root".into()); }
    match name_of_uid(uid) {
        None => return Err(format!("uid {uid} has no account")),
        Some(now) if now != name => return Err(format!("uid {uid} is now {now}, not {name}")),
        Some(_) => {}
    }
    if !in_admin(uid) { return Err(format!("{name} is not in an admin group ({})", ADMIN_GROUPS.join(", "))); }
    Ok(())
}

/// The account name of a uid, through the system's name service.
pub fn account_name(uid: u32) -> Option<String> {
    // SAFETY: an all-zero passwd is a valid out-parameter for getpwuid_r, which fills it and points into `buf`.
    let mut pw: libc::passwd = unsafe { std::mem::zeroed() };
    let mut buf = vec![0u8; 16 * 1024];
    let mut found: *mut libc::passwd = std::ptr::null_mut();
    // SAFETY: pw, buf and found are valid for the lengths given; the name is copied out while buf is alive.
    let rc = unsafe { libc::getpwuid_r(uid, &mut pw, buf.as_mut_ptr().cast(), buf.len(), &mut found) };
    if rc != 0 || found.is_null() { return None; }
    // SAFETY: a found passwd entry has a NUL-terminated name inside buf.
    let name = unsafe { std::ffi::CStr::from_ptr(pw.pw_name) }.to_str().ok()?.to_string();
    Some(name)
}

/// Whether `uid` belongs to one of ADMIN_GROUPS.
pub fn in_admin_group(uid: u32) -> bool {
    ADMIN_GROUPS.iter().any(|g| crate::linux_collector::lookup_gid(g).is_some_and(|gid| crate::linux_collector::peer_in_group(uid, gid)))
}

/// UID_MIN from /etc/login.defs, falling back to DEFAULT_UID_MIN.
pub fn read_uid_min() -> u32 {
    std::fs::read_to_string("/etc/login.defs").ok().and_then(|t| crate::linux_procinfo::uid_min_from_login_defs(&t)).unwrap_or(DEFAULT_UID_MIN)
}

/// What the desktop learned from asking the collector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Via {
    /// No collector socket, or nothing answered on it: the desktop falls back to its own path.
    NotRunning,
    /// The socket exists but this user cannot use it, or the server is not the expected root: nothing was sent.
    Unreachable(String),
    Reply(KillReply),
}

/// Send one kill request on a new connection. `expected_server_uid` must be the uid of the socket's peer (root in
/// production) or nothing is sent. Bounded by `timeout` for the whole exchange.
pub fn request_kill(path: &Path, req: &KillRequest, expected_server_uid: libc::uid_t, timeout: Duration) -> Via {
    match std::fs::symlink_metadata(path) {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Via::NotRunning,
        Err(e) => return Via::Unreachable(format!("cannot look for the collector socket: {e}")),
    }
    let mut stream = match UnixStream::connect(path) {
        Ok(s) => s,
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => return Via::Unreachable(crate::linux_pause::NOT_IN_GROUP.into()),
        Err(_) => return Via::NotRunning,
    };
    match crate::linux_pause::peer_uid(&stream) {
        Ok(uid) if uid == expected_server_uid => {}
        Ok(_) => return Via::Unreachable("collector socket peer has the wrong uid".into()),
        Err(e) => return Via::Unreachable(e.to_string()),
    }
    if let Err(e) = stream.set_read_timeout(Some(timeout)).and_then(|_| stream.set_write_timeout(Some(timeout))) {
        return Via::Unreachable(format!("cannot time the collector request: {e}"));
    }
    // Capability probe first. A collector that does not answer it is older than this desktop: no kill request is sent.
    if let Err(e) = stream.set_read_timeout(Some(PROBE_TIMEOUT)) { return Via::Unreachable(format!("cannot time the collector probe: {e}")); }
    if let Err(e) = io::Write::write_all(&mut stream, &crate::linux_collector_protocol::probe_bytes()) { return Via::Unreachable(format!("cannot send the collector probe: {e}")); }
    match crate::linux_collector_protocol::read_probe_reply(&mut stream) {
        Ok(v) if v == crate::linux_collector_protocol::VERSION => {}
        Ok(v) => return Via::Unreachable(format!("collector protocol {v} does not match this desktop: upgrade MapIO and the collector together")),
        Err(_) => return Via::Unreachable("the collector did not answer the capability probe, so it is older than this desktop; no kill request was sent".into()),
    }
    if let Err(e) = stream.set_read_timeout(Some(timeout)) { return Via::Unreachable(format!("cannot time the collector request: {e}")); }
    if let Err(e) = write_kill_request(&mut stream, req) { return Via::Unreachable(format!("cannot send the kill request: {e}")); }
    match read_kill_reply(&mut stream) {
        Ok(reply) => Via::Reply(reply),
        Err(e) => Via::Unreachable(format!("the collector did not answer the kill request: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux_collector_protocol::{read_kill_request_body, write_kill_reply, CMD_KILL, MAX_KILL_NAME_BYTES};
    use std::process::{Child, Command};

    fn test_dir(tag: &str) -> std::path::PathBuf {
        let dir = crate::bench::test_root().join(format!("mapio-xkill-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn own_uid() -> u32 { unsafe { libc::geteuid() } }

    fn stat_line(pid: u32, comm: &str, ppid: u32, start: u64) -> String {
        format!("{pid} ({comm}) S {ppid} {pid} {pid} 0 -1 4194560 100 0 0 0 0 0 0 0 20 0 1 0 {start} 9 0")
    }

    /// A fixture /proc entry for `pid` with a user-space status and the given stat and comm.
    fn put_proc(root: &Path, pid: u32, comm: &str, ppid: u32, start: u64) {
        let dir = root.join(pid.to_string());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("stat"), stat_line(pid, comm, ppid, start)).unwrap();
        std::fs::write(dir.join("status"), format!("Name:\tx\nState:\tS (sleeping)\nUid:\t{0}\t{0}\t{0}\t{0}\nVmSize:\t 100 kB\n", own_uid())).unwrap();
        std::fs::write(dir.join("comm"), format!("{comm}\n")).unwrap();
        std::fs::write(dir.join("cgroup"), "0::/user.slice/user-1000.slice/session-2.scope\n").unwrap();
        // exe is a link to a file of that name, as the kernel reports it for a real process
        let _ = std::fs::remove_file(dir.join("exe"));
        std::os::unix::fs::symlink(format!("/usr/bin/{comm}"), dir.join("exe")).unwrap();
    }

    fn spawn_sleep() -> Child { Command::new("sleep").arg("30").spawn().unwrap() }

    /// The real start time of a live child, read from the real /proc.
    fn real_start(pid: u32) -> u64 {
        start_time(&std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap()).unwrap()
    }

    fn request(pid: u32, start_time: u64, name: &str) -> KillRequest {
        KillRequest { pid, start_time, name: name.into() }
    }

    fn peer_for(child: &Child) -> Peer { Peer { pid: child.id(), uid: own_uid() } }

    #[test]
    fn a_kill_request_round_trips_and_rejects_bad_frames() {
        let req = request(4242, 99, "sleep");
        let mut wire = Vec::new();
        write_kill_request(&mut wire, &req).unwrap();
        assert_eq!(wire[0], CMD_KILL);
        assert_eq!(read_kill_request_body(&wire[1..]).unwrap(), req);
        let long = request(1, 1, &"x".repeat(MAX_KILL_NAME_BYTES + 1));
        assert!(write_kill_request(Vec::new(), &long).is_err(), "a name past the bound is not sent");
        assert!(read_kill_request_body(&wire[1..wire.len() - 1]).is_err(), "a truncated name is refused");
        let mut bad = wire.clone();
        bad[13] = 200; // the length byte (after K, pid and start time) declares a name past the bound
        assert!(read_kill_request_body(&bad[1..]).is_err());
        let mut utf = wire.clone();
        *utf.last_mut().unwrap() = 0xff;
        assert!(read_kill_request_body(&utf[1..]).is_err(), "a name that is not UTF-8 is refused");
    }

    #[test]
    fn replies_round_trip_and_a_foreign_frame_is_refused() {
        for reply in [KillReply::Ended, KillReply::Refused("nope".into()), KillReply::Failed(libc::ESRCH)] {
            let mut wire = Vec::new();
            write_kill_reply(&mut wire, &reply).unwrap();
            assert_eq!(read_kill_reply(&wire[..]).unwrap(), reply);
        }
        // a status frame is not a kill reply
        let mut status = Vec::new();
        crate::linux_collector_protocol::write_status(&mut status, &Default::default()).unwrap();
        assert!(read_kill_reply(&status[..]).is_err());
    }

    #[test]
    fn with_no_owner_set_every_request_is_refused() {
        let root = test_dir("no-owner");
        put_proc(&root, 500, "app", 1, 5);
        let r = handle(&request(9999, 1, "x"), Peer { pid: 500, uid: own_uid() }, None, 1, 4000, &root);
        assert_eq!(r, KillReply::Refused(REFUSED_NO_OWNER.into()));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_peer_that_is_not_the_owner_is_refused_before_anything_is_read() {
        let root = test_dir("peer");
        let r = handle(&request(9999, 1, "x"), Peer { pid: 500, uid: 4321 }, Some(own_uid()), 1, 4000, &root);
        assert_eq!(r, KillReply::Refused(REFUSED_PEER.into()));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn pid_zero_one_out_of_range_and_the_collector_itself_are_refused() {
        let root = test_dir("pids");
        put_proc(&root, 500, "app", 1, 5);
        let peer = Peer { pid: 500, uid: own_uid() };
        for pid in [0u32, 1, i32::MAX as u32 + 1, u32::MAX, 4000] {
            let r = handle(&request(pid, 1, "x"), peer, Some(own_uid()), 1, 4000, &root);
            assert_eq!(r, KillReply::Refused(REFUSED_PROTECTED.into()), "pid {pid}");
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn the_requesting_app_and_its_launching_shell_are_refused() {
        let root = test_dir("app-shell");
        put_proc(&root, 500, "mapio", 300, 5); // the app, launched by shell 300
        put_proc(&root, 300, "bash", 1, 3);
        let peer = Peer { pid: 500, uid: own_uid() };
        let owner = Some(own_uid());
        // pid 500 is the app itself and 300 its launching shell: both refused before any pidfd is opened
        assert_eq!(handle(&request(500, 5, "mapio"), peer, owner, 1, 4000, &root), KillReply::Refused(REFUSED_PROTECTED.into()));
        assert_eq!(handle(&request(300, 3, "bash"), peer, owner, 1, 4000, &root), KillReply::Refused(REFUSED_PROTECTED.into()));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn the_requesting_apps_descendants_are_refused() {
        // a child of the app (pid 800, parent 500) with a real, live pid so the pidfd opens
        let mut child = spawn_sleep();
        let root = test_dir("desc");
        put_proc(&root, 500, "mapio", 1, 5);
        put_proc(&root, child.id(), "sleep", 500, real_start(child.id()));
        let peer = Peer { pid: 500, uid: own_uid() };
        let r = handle(&request(child.id(), real_start(child.id()), "sleep"), peer, Some(own_uid()), 1, 4000, &root);
        assert_eq!(r, KillReply::Refused(REFUSED_PROTECTED.into()));
        assert!(child.try_wait().unwrap().is_none(), "nothing was signaled");
        child.kill().unwrap();
        child.wait().unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_reused_pid_is_refused_by_its_start_time() {
        let mut child = spawn_sleep();
        let pid = child.id();
        let real = real_start(pid);
        let mut peer = spawn_sleep();
        let r = handle(&request(pid, real + 1, "sleep"), peer_for(&peer), Some(own_uid()), 1, 4000, Path::new("/proc"));
        assert_eq!(r, KillReply::Refused(REFUSED_CHANGED.into()));
        assert!(child.try_wait().unwrap().is_none(), "a mismatched start time signals nothing");
        child.kill().unwrap();
        child.wait().unwrap();
        peer.kill().unwrap();
        peer.wait().unwrap();
    }

    #[test]
    fn an_unreadable_start_time_is_refused() {
        let mut child = spawn_sleep();
        let pid = child.id();
        let root = test_dir("nostart");
        put_proc(&root, 500, "mapio", 1, 5);
        // the target's stat is not in the fixture root: the start time cannot be read, so nothing is signaled
        let r = handle(&request(pid, 1, "sleep"), Peer { pid: 500, uid: own_uid() }, Some(own_uid()), 1, 4000, &root);
        assert_eq!(r, KillReply::Refused(REFUSED_NO_START.into()));
        assert!(child.try_wait().unwrap().is_none());
        child.kill().unwrap();
        child.wait().unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn kernel_threads_are_refused() {
        let mut child = spawn_sleep();
        let pid = child.id();
        let root = test_dir("kthread");
        put_proc(&root, 500, "mapio", 1, 5);
        let dir = root.join(pid.to_string());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("stat"), format!("{pid} (kworker) I 2 0 0 0 -1 2101248 0 0 0 0 0 0 0 0 20 0 1 0 {} 0 0", real_start(pid))).unwrap();
        std::fs::write(dir.join("status"), "Name:\tkworker\nState:\tI (idle)\n").unwrap();
        std::fs::write(dir.join("comm"), "kworker\n").unwrap();
        let r = handle(&request(pid, real_start(pid), "kworker"), Peer { pid: 500, uid: own_uid() }, Some(own_uid()), 1, 4000, &root);
        assert_eq!(r, KillReply::Refused(REFUSED_KERNEL.into()));
        assert!(child.try_wait().unwrap().is_none());
        child.kill().unwrap();
        child.wait().unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_renamed_or_protected_process_is_refused() {
        let mut child = spawn_sleep();
        let pid = child.id();
        let start = real_start(pid);
        let root = test_dir("names");
        put_proc(&root, 500, "mapio", 1, 5);
        let peer = Peer { pid: 500, uid: own_uid() };
        // the request names something else than the comm the collector reads now
        put_proc(&root, pid, "sleep", 1, start);
        let r = handle(&request(pid, start, "other"), peer, Some(own_uid()), 1, 4000, &root);
        assert_eq!(r, KillReply::Refused(REFUSED_NAME.into()));
        // a protected comm is refused even when the request names it
        put_proc(&root, pid, "sshd", 1, start);
        let r = handle(&request(pid, start, "sshd"), peer, Some(own_uid()), 1, 4000, &root);
        assert_eq!(r, KillReply::Refused(REFUSED_PROTECTED.into()));
        assert!(child.try_wait().unwrap().is_none(), "nothing was signaled");
        child.kill().unwrap();
        child.wait().unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_dead_pid_reports_the_errno_of_the_failed_call() {
        let root = test_dir("dead");
        put_proc(&root, 500, "mapio", 1, 5);
        // within i32::MAX, not a live process: pidfd_open fails with ESRCH and that errno is the reply
        let r = handle(&request(2_147_483_000, 1, "x"), Peer { pid: 500, uid: own_uid() }, Some(own_uid()), 1, 4000, &root);
        assert_eq!(r, KillReply::Failed(libc::ESRCH));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_matching_child_is_ended_with_sigterm() {
        let mut target = spawn_sleep();
        let mut peer = spawn_sleep(); // stands in for the requesting app; not an ancestor of the target
        let pid = target.id();
        let start = real_start(pid);
        let r = handle(&request(pid, start, "sleep"), peer_for(&peer), Some(own_uid()), 1, 4000, Path::new("/proc"));
        assert_eq!(r, KillReply::Ended);
        let status = target.wait().unwrap();
        assert!(!status.success(), "ended by a signal");
        peer.kill().unwrap();
        peer.wait().unwrap();
    }

    #[test]
    fn a_child_that_ignores_sigterm_is_killed() {
        let dir = test_dir("kill");
        let fake = dir.join("term-ignore");
        std::fs::copy("/bin/sh", &fake).unwrap();
        // Another test thread may fork while the copy's write descriptor is still open in that child (before its exec
        // closes it), which makes exec fail with ETXTBSY for a moment: retry briefly.
        let mut tries = 0;
        let mut target = loop {
            match Command::new(&fake).args(["-c", "trap '' TERM; sleep 30"]).spawn() {
                Err(e) if e.raw_os_error() == Some(libc::ETXTBSY) && tries < 100 => { tries += 1; std::thread::sleep(Duration::from_millis(10)); }
                r => break r.unwrap(),
            }
        };
        let pid = target.id();
        for _ in 0..300 {
            let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
            let mask = status.lines().find_map(|l| l.strip_prefix("SigIgn:")).and_then(|v| u64::from_str_radix(v.trim(), 16).ok());
            if mask.is_some_and(|m| m & 0x4000 != 0) { break; }
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut peer = spawn_sleep();
        let r = handle(&request(pid, real_start(pid), "term-ignore"), peer_for(&peer), Some(own_uid()), 1, 4000, Path::new("/proc"));
        assert_eq!(r, KillReply::Ended, "SIGKILL ends a process that ignores SIGTERM");
        assert!(!target.wait().unwrap().success());
        peer.kill().unwrap();
        peer.wait().unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_collector_answers_on_the_kill_connection_and_refuses_without_an_owner() {
        use crate::linux_collector::{accept_loop_owned, bind_private_socket, Hub};
        use std::sync::Arc;
        let dir = test_dir("wire");
        let none = dir.join("none.sock");
        let owned = dir.join("owned.sock");
        let lapsed = dir.join("lapsed.sock");
        let me = Owner { uid: own_uid(), name: "me".into() };
        let ok: OwnerCheck = |_, _| Ok(());
        let gone: OwnerCheck = |_, _| Err("removed from the admin groups".into());
        for (sock, owner, check) in [(&none, None, ok), (&owned, Some(me.clone()), ok), (&lapsed, Some(me), gone)] {
            let listener = bind_private_socket(sock, 0o600, None).unwrap();
            let hub = Arc::new(Hub::default());
            std::thread::spawn(move || accept_loop_owned(listener, hub, None, owner, check, 1));
        }
        let got = request_kill(&none, &request(1, 1, "init"), own_uid(), Duration::from_secs(5));
        assert_eq!(got, Via::Reply(KillReply::Refused(REFUSED_NO_OWNER.into())), "no owner: every request is refused");
        let got = request_kill(&owned, &request(1, 1, "init"), own_uid(), Duration::from_secs(5));
        assert_eq!(got, Via::Reply(KillReply::Refused(REFUSED_PROTECTED.into())), "with an owner, pid 1 is still protected");
        let got = request_kill(&lapsed, &request(1, 1, "init"), own_uid(), Duration::from_secs(5));
        assert_eq!(got, Via::Reply(KillReply::Refused(REFUSED_OWNER_LAPSED.into())), "the owner is checked on every request");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The byte dispatch of the collector before the kill command existed: P takes eight more bytes and pauses, R
    /// resumes, and any other byte is ignored. Returns the actions it takes, for the probe test.
    fn old_collector_actions(bytes: &[u8]) -> Vec<&'static str> {
        let mut actions = Vec::new();
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'P' => { if i + 9 > bytes.len() { break; } actions.push("pause"); i += 9; }
                b'R' => { actions.push("resume"); i += 1; }
                _ => i += 1,
            }
        }
        actions
    }

    #[test]
    fn an_older_collector_takes_no_action_on_the_probe() {
        let probe = crate::linux_collector_protocol::probe_bytes();
        assert!(old_collector_actions(&probe).is_empty(), "the probe must never pause or resume an older collector");
        assert!(!probe.contains(&b'P') && !probe.contains(&b'R'));
    }

    #[test]
    fn the_client_probes_before_it_sends_a_kill_request() {
        use crate::linux_collector::bind_private_socket;
        use std::io::Read;
        let dir = test_dir("client");
        let sock = dir.join("fake.sock");
        let listener = bind_private_socket(&sock, 0o600, None).unwrap();
        let server = std::thread::spawn(move || {
            let (mut c, _) = listener.accept().unwrap();
            let mut probe = [0u8; 2];
            c.read_exact(&mut probe).unwrap();
            assert_eq!(probe, crate::linux_collector_protocol::probe_bytes());
            crate::linux_collector_protocol::write_probe_reply(&mut c).unwrap();
            let mut tag = [0u8; 1];
            c.read_exact(&mut tag).unwrap();
            assert_eq!(tag[0], CMD_KILL);
            let got = read_kill_request_body(&mut c).unwrap();
            write_kill_reply(&mut c, &KillReply::Failed(libc::EPERM)).unwrap();
            got
        });
        let got = request_kill(&sock, &request(42, 7, "sleep"), own_uid(), Duration::from_secs(5));
        assert_eq!(got, Via::Reply(KillReply::Failed(libc::EPERM)));
        assert_eq!(server.join().unwrap(), request(42, 7, "sleep"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_collector_that_does_not_answer_the_probe_gets_no_kill_request() {
        use crate::linux_collector::bind_private_socket;
        use std::io::Read;
        let dir = test_dir("old");
        let sock = dir.join("old.sock");
        let listener = bind_private_socket(&sock, 0o600, None).unwrap();
        let server = std::thread::spawn(move || {
            // an older collector: it reads the probe bytes as ignored commands and says nothing back
            let (mut c, _) = listener.accept().unwrap();
            c.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let mut seen = Vec::new();
            let _ = c.read_to_end(&mut seen);
            seen
        });
        let got = request_kill(&sock, &request(42, 7, "sleep"), own_uid(), Duration::from_secs(5));
        assert!(matches!(&got, Via::Unreachable(m) if m.contains("did not answer the capability probe")), "{got:?}");
        let seen = server.join().unwrap();
        assert_eq!(seen, crate::linux_collector_protocol::probe_bytes().to_vec(), "only the probe was sent, no K");
        assert!(old_collector_actions(&seen).is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_missing_socket_and_a_wrong_server_uid_send_nothing() {
        use crate::linux_collector::bind_private_socket;
        let dir = test_dir("absent");
        assert_eq!(request_kill(&dir.join("absent.sock"), &request(42, 7, "sleep"), own_uid(), Duration::from_secs(1)), Via::NotRunning);
        let listener = bind_private_socket(&dir.join("other.sock"), 0o600, None).unwrap();
        let wrong = request_kill(&dir.join("other.sock"), &request(42, 7, "sleep"), own_uid().wrapping_add(1), Duration::from_secs(1));
        assert!(matches!(&wrong, Via::Unreachable(m) if m.contains("wrong uid")), "{wrong:?}");
        drop(listener);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn root_owned_and_system_account_targets_are_refused_before_anything_is_signaled() {
        let mut child = spawn_sleep();
        let pid = child.id();
        let start = real_start(pid);
        let root = test_dir("uid");
        put_proc(&root, 500, "mapio", 1, 5);
        put_proc(&root, pid, "sleep", 1, start);
        let status = root.join(pid.to_string()).join("status");
        let peer = Peer { pid: 500, uid: own_uid() };
        std::fs::write(&status, "Name:\tsleep\nUid:\t0\t0\t0\t0\nVmSize:\t 100 kB\n").unwrap();
        assert_eq!(handle(&request(pid, start, "sleep"), peer, Some(own_uid()), 1000, 4000, &root), KillReply::Refused(REFUSED_ROOT.into()));
        std::fs::write(&status, "Name:\tsleep\nUid:\t500\t500\t500\t500\nVmSize:\t 100 kB\n").unwrap();
        assert_eq!(handle(&request(pid, start, "sleep"), peer, Some(own_uid()), 1000, 4000, &root), KillReply::Refused(REFUSED_SYSTEM.into()));
        // a uid at UID_MIN passes this gate: the wrong name then stops it before any signal
        std::fs::write(&status, "Name:\tsleep\nUid:\t1000\t1000\t1000\t1000\nVmSize:\t 100 kB\n").unwrap();
        assert_eq!(handle(&request(pid, start, "other"), peer, Some(own_uid()), 1000, 4000, &root), KillReply::Refused(REFUSED_NAME.into()));
        assert!(child.try_wait().unwrap().is_none(), "nothing was signaled");
        child.kill().unwrap();
        child.wait().unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_systemd_service_process_is_refused_and_an_unreadable_cgroup_too() {
        let mut child = spawn_sleep();
        let pid = child.id();
        let start = real_start(pid);
        let root = test_dir("svc");
        put_proc(&root, 500, "mapio", 1, 5);
        put_proc(&root, pid, "sleep", 1, start);
        let cgroup = root.join(pid.to_string()).join("cgroup");
        std::fs::write(&cgroup, "0::/system.slice/cups.service\n").unwrap();
        let peer = Peer { pid: 500, uid: own_uid() };
        assert_eq!(handle(&request(pid, start, "sleep"), peer, Some(own_uid()), 1, 4000, &root), KillReply::Refused(REFUSED_SERVICE.into()));
        std::fs::remove_file(&cgroup).unwrap();
        assert_eq!(handle(&request(pid, start, "sleep"), peer, Some(own_uid()), 1, 4000, &root), KillReply::Refused(REFUSED_NO_CGROUP.into()));
        assert!(child.try_wait().unwrap().is_none(), "nothing was signaled");
        child.kill().unwrap();
        child.wait().unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn every_request_checks_the_owner_again_after_the_peer_gate() {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        let root = test_dir("recheck");
        let owner = Owner { uid: own_uid(), name: "me".into() };
        let lapsed: OwnerCheck = |_, _| { CALLS.fetch_add(1, SeqCst); Err("uid is now someone else".into()) };
        let stranger = Peer { pid: 500, uid: own_uid().wrapping_add(1) };
        assert_eq!(handle_owned(&request(9999, 1, "x"), stranger, Some(&owner), lapsed, 1, 4000, &root), KillReply::Refused(REFUSED_PEER.into()));
        assert_eq!(CALLS.load(SeqCst), 0, "a stranger never reaches the name-service lookup");
        let peer = Peer { pid: 500, uid: own_uid() };
        assert_eq!(handle_owned(&request(9999, 1, "x"), peer, Some(&owner), lapsed, 1, 4000, &root), KillReply::Refused(REFUSED_OWNER_LAPSED.into()));
        assert_eq!(CALLS.load(SeqCst), 1);
        assert_eq!(handle_owned(&request(9999, 1, "x"), peer, None, lapsed, 1, 4000, &root), KillReply::Refused(REFUSED_NO_OWNER.into()));
        let ok: OwnerCheck = |_, _| Ok(());
        assert_eq!(handle_owned(&request(1, 1, "init"), peer, Some(&owner), ok, 1, 4000, &root), KillReply::Refused(REFUSED_PROTECTED.into()), "a valid owner goes on to the usual gates");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn the_owner_is_checked_at_startup_against_its_name_and_an_admin_group() {
        let names = |uid: u32| if uid == 1000 { Some("user".to_string()) } else { None };
        assert!(verify_owner(1000, "user", names, |_| true).is_ok());
        assert!(verify_owner(0, "root", names, |_| true).unwrap_err().contains("root"));
        assert!(verify_owner(1000, "other", names, |_| true).unwrap_err().contains("is now user, not other"), "the name changed");
        assert!(verify_owner(1001, "user", names, |_| true).unwrap_err().contains("has no account"));
        assert!(verify_owner(1000, "user", names, |_| false).unwrap_err().contains("admin group"));
        assert_eq!(ADMIN_GROUPS, ["sudo", "wheel", "admin"]);
        assert_eq!(account_name(0).as_deref(), Some("root"));
    }
}
