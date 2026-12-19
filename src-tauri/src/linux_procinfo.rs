//! Reading and signaling processes by PID, shared by the desktop's own end-process path (`linux_process`) and the root
//! collector's cross-user kill (`linux_collector_kill`). Not behind the GUI feature: the collector binary is built without it.
//!
//! Identity is the PID plus the start time (field 22 of /proc/<pid>/stat): a PID can be reused, so a stored start time
//! that no longer matches means the process is a different one.

use std::os::fd::{AsRawFd, OwnedFd};
use std::path::Path;

pub const PROTECTED: &[&str] = &["systemd", "sshd", "sshd-session", "bash", "sh", "dash", "zsh", "fish", "tmux", "dbus-daemon", "dbus-broker", "pipewire", "wireplumber", "gnome-shell", "gnome-session-binary", "plasmashell", "kwin_x11", "kwin_wayland", "Xorg", "Xwayland", "mapio"];

/// PF_KTHREAD in the kernel's task flags, which /proc/<pid>/stat reports as field 9.
const PF_KTHREAD: u64 = 0x0020_0000;
const MAX_HOPS: usize = 64;
/// How long a process gets to exit after SIGTERM (and again after SIGKILL) before the caller gives up waiting.
pub const EXIT_WAIT_MS: i32 = 2000;

/// The fields of /proc/<pid>/stat after the command name. The name sits in parentheses and may hold spaces or ')', so
/// parsing starts after the last ')'. The text after it begins with field 3 (state), so field N is index N - 3.
fn after_comm(stat: &str) -> Option<&str> { Some(&stat[stat.rfind(')')? + 1..]) }

/// Field 4 (parent PID) of a /proc/<pid>/stat line.
pub fn parent_pid(stat: &str) -> Option<u32> {
    after_comm(stat)?.split_whitespace().nth(1)?.parse().ok()
}

/// Field 9 (task flags) of a /proc/<pid>/stat line.
pub fn stat_flags(stat: &str) -> Option<u64> {
    after_comm(stat)?.split_whitespace().nth(6)?.parse().ok()
}

/// Field 22 (start time, in clock ticks since boot) of a /proc/<pid>/stat line.
pub fn start_time(stat: &str) -> Option<u64> {
    after_comm(stat)?.split_whitespace().nth(19)?.parse().ok()
}

/// The command name (field 2) of a /proc/<pid>/stat line, without its parentheses.
pub fn stat_comm(stat: &str) -> Option<&str> {
    let open = stat.find('(')?;
    let close = stat.rfind(')')?;
    (close > open).then(|| &stat[open + 1..close])
}

/// A kernel thread has no address space (its status has no VmSize line) or sets PF_KTHREAD.
pub fn is_kernel_thread(status: &str, stat: &str) -> bool {
    let has_address_space = status.lines().any(|l| l.starts_with("VmSize:"));
    !has_address_space || stat_flags(stat).is_some_and(|f| f & PF_KTHREAD != 0)
}

/// Whether `pid` is `ancestor` or sits below it in the parent chain. An unreadable or endless chain counts as a
/// descendant, so the check fails closed.
pub fn descends_from(proc_root: &Path, pid: u32, ancestor: u32) -> bool {
    let mut cur = pid;
    for _ in 0..MAX_HOPS {
        if cur == ancestor { return true; }
        if cur <= 1 { return false; }
        let Ok(stat) = std::fs::read_to_string(proc_root.join(cur.to_string()).join("stat")) else { return true };
        let Some(ppid) = parent_pid(&stat) else { return true };
        cur = ppid;
    }
    true
}

/// The executable's file name, or an empty string when it cannot be read.
pub fn exe_name(proc_dir: &Path) -> String {
    std::fs::read_link(proc_dir.join("exe"))
        .ok()
        .and_then(|p| p.file_name().and_then(|n| n.to_str()).map(|n| n.trim_end_matches(" (deleted)").to_string()))
        .unwrap_or_default()
}

pub fn is_protected(name: &str) -> bool {
    PROTECTED.iter().any(|protected| name.eq_ignore_ascii_case(protected))
}

/// Waits up to `ms` for the pidfd to report exit. Ok(true) means the process has exited.
pub fn wait_exit(fd: &OwnedFd, ms: i32) -> std::io::Result<bool> {
    let mut pollfd = libc::pollfd { fd: fd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    // SAFETY: pollfd points to one initialized descriptor and the timeout is bounded.
    let rc = unsafe { libc::poll(&mut pollfd, 1, ms) };
    if rc > 0 && pollfd.revents & libc::POLLIN != 0 { Ok(true) }
    else if rc < 0 { Err(std::io::Error::last_os_error()) }
    else { Ok(false) }
}

/// Sends `sig` through the pidfd. The pidfd names one process for its whole life, so the signal cannot reach a reused PID.
pub fn signal(fd: &OwnedFd, sig: libc::c_int) -> std::io::Result<()> {
    // SAFETY: fd is a live pidfd, sig is a standard signal, the siginfo pointer is null, and flags are zero.
    let rc = unsafe { libc::syscall(libc::SYS_pidfd_send_signal, fd.as_raw_fd(), sig, std::ptr::null::<libc::siginfo_t>(), 0u32) };
    if rc < 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) }
}

/// The real uid (first field of the Uid line) of a /proc/<pid>/status text.
pub fn real_uid(status: &str) -> Option<u32> {
    status.lines().find_map(|l| l.strip_prefix("Uid:"))?.split_whitespace().next()?.parse().ok()
}

/// Whether a /proc/<pid>/cgroup text places the process under system.slice (a systemd service, or a child of one).
/// Desktop sessions live under user.slice and are not matched.
pub fn in_system_slice(cgroup: &str) -> bool {
    cgroup.lines().any(|l| l.rsplit_once(':').is_some_and(|(_, path)| path.split('/').any(|c| c == "system.slice")))
}

/// UID_MIN from a login.defs text (the first uncommented UID_MIN line), or None when it is absent or not a number.
pub fn uid_min_from_login_defs(text: &str) -> Option<u32> {
    text.lines()
        .map(|l| l.split('#').next().unwrap_or("").trim())
        .find_map(|l| {
            let mut it = l.split_whitespace();
            (it.next()? == "UID_MIN").then(|| it.next()?.parse().ok()).flatten()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const USER_STAT: &str = "1234 (sleep) S 4321 1234 1234 0 -1 4194560 100 0 0 0 0 0 0 0 20 0 1 0 1 9 0";

    #[test]
    fn start_time_is_field_22_even_when_the_command_name_has_a_closing_paren() {
        assert_eq!(start_time(USER_STAT), Some(1), "the fixture's field 22 is the 1 after num_threads and itrealvalue");
        // a command name with ") " inside: the parser must still start after the last ')'
        let tricky = "1234 (a) b) S 4321 1234 1234 0 -1 4194560 100 0 0 0 0 0 0 0 20 0 1 0 77 9 0";
        assert_eq!(start_time(tricky), Some(77));
        assert_eq!(stat_comm(tricky), Some("a) b"));
        assert_eq!(parent_pid(tricky), Some(4321));
    }

    #[test]
    fn a_truncated_or_garbled_stat_has_no_start_time() {
        assert_eq!(start_time("1234 (sleep) S 4321 1234"), None);
        assert_eq!(start_time("1234 (sleep) S 4321 1234 1234 0 -1 4194560 100 0 0 0 0 0 0 0 20 0 1 0 x 9 0"), None);
        assert_eq!(start_time("no parens here"), None);
        assert_eq!(stat_comm("1234 sleep S"), None);
    }

    #[test]
    fn the_real_uid_is_the_first_uid_field() {
        assert_eq!(real_uid("Name:\tx\nUid:\t1000\t1000\t1000\t1000\n"), Some(1000));
        assert_eq!(real_uid("Name:\tx\nUid:\t0\t1000\t0\t0\n"), Some(0), "the real uid, not the effective one");
        assert_eq!(real_uid("Name:\tx\n"), None);
        assert_eq!(real_uid("Uid:\tnot-a-number\n"), None);
    }

    #[test]
    fn a_process_under_system_slice_is_a_service_and_a_user_session_is_not() {
        assert!(in_system_slice("0::/system.slice/ssh.service\n"));
        assert!(in_system_slice("0::/system.slice/cups.service/child\n"));
        assert!(!in_system_slice("0::/user.slice/user-1000.slice/session-2.scope\n"));
        assert!(!in_system_slice("0::/user.slice/user-1000.slice/app.slice/system.slice-like\n"));
        assert!(!in_system_slice(""), "an empty cgroup text is not a service");
    }

    #[test]
    fn uid_min_is_read_from_login_defs() {
        assert_eq!(uid_min_from_login_defs("# comment\nUID_MIN\t\t1000\nUID_MAX 60000\n"), Some(1000));
        assert_eq!(uid_min_from_login_defs("#UID_MIN 500\nUID_MIN 1001 # local\n"), Some(1001));
        assert_eq!(uid_min_from_login_defs("UID_MAX 60000\n"), None, "absent: the caller falls back to its default");
        assert_eq!(uid_min_from_login_defs("UID_MIN lots\n"), None);
    }
}
