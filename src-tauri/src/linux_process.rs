//! Same-user Linux process control, using pidfds to avoid PID-reuse races.
//!
//! Refusals, in order: root, PID 0 and 1, the app itself, the app's own descendants (its WebKit helpers), the launching
//! shell, kernel threads, processes of other users, protected names (comm and executable), and a process whose name
//! changed. SIGTERM comes first; if the process is still alive after the wait, SIGKILL follows through the same pidfd.

use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use crate::linux_collector_kill::{request_kill, Via};
use crate::linux_collector_protocol::{KillReply, KillRequest};
use crate::linux_pause::COLLECTOR_SOCKET;
use crate::linux_procinfo::{descends_from, exe_name, is_kernel_thread, is_protected, signal, start_time, wait_exit, EXIT_WAIT_MS};
use std::time::Duration;

const OWN_USER_ONLY: &str = "Only processes owned by the current user can be ended here.";
/// The collector waits up to two EXIT_WAIT_MS periods (SIGTERM, then SIGKILL); this allows for both and the round trip.
const COLLECTOR_REPLY_TIMEOUT: Duration = Duration::from_secs(6);

pub fn end_process(pid: u32, expected_name: &str) -> Result<(), String> {
    end_process_for_app(pid, expected_name, std::process::id(), Path::new("/proc"))
}

/// `app_pid` is the MapIO process whose descendants are protected; `proc_root` is /proc in the app and a fixture in tests.
pub fn end_process_for_app(pid: u32, expected_name: &str, app_pid: u32, proc_root: &Path) -> Result<(), String> {
    // SAFETY: these calls take no pointers and only retrieve the caller's credentials and parent ID.
    let uid = unsafe { libc::geteuid() };
    let parent = unsafe { libc::getppid() } as u32;
    if uid == 0 || pid <= 1 || pid == app_pid || pid == parent || pid > i32::MAX as u32 {
        return Err("This process is protected.".into());
    }
    if descends_from(proc_root, pid, app_pid) {
        return Err("This process is protected.".into());
    }
    // SAFETY: pidfd_open takes a positive process ID and zero flags; its result is checked before ownership is taken.
    let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as libc::pid_t, 0u32) };
    if raw < 0 { return Err(format!("Cannot open process: {}", std::io::Error::last_os_error())); }
    // SAFETY: a successful pidfd_open returns a newly owned file descriptor.
    let fd = unsafe { OwnedFd::from_raw_fd(raw as i32) };
    let proc_dir = proc_root.join(pid.to_string());
    let status = std::fs::read_to_string(proc_dir.join("status")).map_err(|e| format!("Cannot inspect process: {e}"))?;
    let stat = std::fs::read_to_string(proc_dir.join("stat")).map_err(|e| format!("Cannot inspect process: {e}"))?;
    if is_kernel_thread(&status, &stat) {
        return Err("Kernel threads cannot be ended here.".into());
    }
    let owner = std::fs::metadata(&proc_dir).map_err(|e| format!("Cannot inspect process owner: {e}"))?.uid();
    if owner != uid { return end_via_collector(pid, expected_name, &proc_dir); }
    let name = std::fs::read_to_string(proc_dir.join("comm")).map_err(|e| format!("Cannot inspect process name: {e}"))?;
    let name = name.trim_end_matches('\n').to_string();
    if name != expected_name { return Err("The process name changed; nothing was signaled.".into()); }
    // comm is 15 characters and any process can rewrite its own, so the protected list is checked against the
    // executable's file name as well.
    let exe = exe_name(&proc_dir);
    if exe.is_empty() { return Err("This process is protected or has no executable.".into()); }
    if is_protected(&name) || is_protected(&exe) {
        return Err("This process is protected or has no executable.".into());
    }
    // The exec race: look again immediately before signaling (the pidfd already rules out pid reuse).
    let again = std::fs::read_to_string(proc_dir.join("comm")).map_err(|e| format!("Cannot inspect process name: {e}"))?;
    if again.trim_end_matches('\n') != name || exe_name(&proc_dir) != exe { return Err("The process changed; nothing was signaled.".into()); }

    signal(&fd, libc::SIGTERM).map_err(|e| format!("Cannot signal process: {e}"))?;
    if wait_exit(&fd, EXIT_WAIT_MS).map_err(|e| format!("Cannot confirm process exit: {e}"))? { return Ok(()); }
    // SIGTERM was ignored or handled. The pidfd still names this process, so SIGKILL cannot reach a reused PID; the
    // executable is checked again first in case the process exec'd something else in the meantime.
    if exe_name(&proc_dir) != exe || is_protected(&exe_name(&proc_dir)) {
        return Err("The process changed; SIGTERM was sent and nothing more was signaled.".into());
    }
    signal(&fd, libc::SIGKILL).map_err(|e| format!("Cannot signal process: {e}"))?;
    if wait_exit(&fd, EXIT_WAIT_MS).map_err(|e| format!("Cannot confirm process exit: {e}"))? { Ok(()) }
    else { Err("SIGKILL was sent, but the process has not exited.".into()) }
}

/// A process of another user: only the root collector may end it, and only when it runs with an owner set for this
/// desktop user. No running collector gives the same-user refusal.
fn end_via_collector(pid: u32, expected_name: &str, proc_dir: &Path) -> Result<(), String> {
    let stat = std::fs::read_to_string(proc_dir.join("stat")).map_err(|e| format!("Cannot inspect process: {e}"))?;
    let start_time = start_time(&stat).ok_or("Cannot read the process start time; nothing was signaled.")?;
    let req = KillRequest { pid, start_time, name: expected_name.to_string() };
    match request_kill(Path::new(COLLECTOR_SOCKET), &req, 0, COLLECTOR_REPLY_TIMEOUT) {
        Via::NotRunning => Err(OWN_USER_ONLY.into()),
        Via::Unreachable(m) => Err(format!("The collector could not end this process: {m}")),
        Via::Reply(KillReply::Ended) => Ok(()),
        Via::Reply(KillReply::Refused(reason)) => Err(reason),
        Via::Reply(KillReply::Failed(errno)) => Err(format!("Cannot end the process through the collector: {}", std::io::Error::from_raw_os_error(errno))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux_procinfo::parent_pid;
    use crate::linux_procinfo::stat_flags;

    const USER_STATUS: &str = "Name:\tsleep\nState:\tS (sleeping)\nPPid:\t4321\nUid:\t1000\t1000\t1000\t1000\nVmSize:\t    9460 kB\nVmRSS:\t    2652 kB\n";
    const USER_STAT: &str = "1234 (sleep) S 4321 1234 1234 0 -1 4194560 100 0 0 0 0 0 0 0 20 0 1 0 1 9 0";
    const KTHREAD_STATUS: &str = "Name:\tkworker/0:1\nState:\tI (idle)\nPPid:\t2\nUid:\t0\t0\t0\t0\n";
    const KTHREAD_STAT: &str = "2 (kworker/0:1) I 2 0 0 0 -1 2101248 0 0 0 0 0 0 0 0 20 0 1 0 1 0 0";

    /// Spawns a copied shell as the fixture. Parallel tests can fork while a freshly written copy is still open for
    /// writing, which fails with ETXTBSY (os error 26) for a moment; that case retries, and any other error fails the test.
    fn spawn_fixture(path: &std::path::Path, args: &[&str]) -> std::process::Child {
        for _ in 0..200 {
            match std::process::Command::new(path).args(args).spawn() {
                Ok(child) => return child,
                Err(e) if e.raw_os_error() == Some(26) => std::thread::sleep(std::time::Duration::from_millis(10)),
                Err(e) => panic!("fixture did not start: {e}"),
            }
        }
        panic!("fixture stayed busy (ETXTBSY) for 2 s");
    }

    #[test]
    fn stat_fields_survive_a_command_name_with_parentheses() {
        assert_eq!(parent_pid("1234 (a) b) S 99 1234 1234 0 -1 4194560"), Some(99));
        assert_eq!(parent_pid("1234 (weird name) S 7 1 1"), Some(7));
        assert_eq!(parent_pid("not a stat line"), None);
        assert_eq!(stat_flags(KTHREAD_STAT), Some(2101248));
    }

    #[test]
    fn kernel_threads_are_recognised_from_status_and_stat_fixtures() {
        assert!(is_kernel_thread(KTHREAD_STATUS, KTHREAD_STAT), "no VmSize line and PF_KTHREAD set");
        assert!(is_kernel_thread("Name:\tkthreadd\n", "2 (kthreadd) S 0 0 0 0 -1 0"), "no address space at all");
        assert!(!is_kernel_thread(USER_STATUS, USER_STAT), "a user process with an address space is not a kernel thread");
    }

    #[test]
    fn descendants_are_found_through_a_fixture_proc_tree() {
        let root = crate::bench::test_root().join(format!("mapio-proc-tree-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (pid, ppid) in [(500u32, 400u32), (400, 300), (300, 1), (9000, 77), (77, 1)] {
            std::fs::create_dir_all(root.join(pid.to_string())).unwrap();
            std::fs::write(root.join(pid.to_string()).join("stat"), format!("{pid} (p) S {ppid} 1 1 0 -1 0")).unwrap();
        }
        assert!(descends_from(&root, 500, 300), "500 -> 400 -> 300");
        assert!(descends_from(&root, 300, 300), "a process is its own ancestor");
        assert!(!descends_from(&root, 9000, 300), "9000 sits under another parent");
        assert!(descends_from(&root, 8888, 300), "a process that cannot be read is treated as a descendant");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn refuses_self_init_and_a_mismatched_name() {
        assert!(end_process(1, "systemd").is_err());
        assert!(end_process(std::process::id(), "mapio").is_err());
        let mut child = std::process::Command::new("sleep").arg("20").spawn().unwrap();
        let result = end_process(child.id(), "not-the-child-name");
        assert!(result.is_err());
        assert!(child.try_wait().unwrap().is_none());
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn refuses_a_child_of_the_app_and_leaves_it_running() {
        // the test process stands in for the app: its child is a descendant and must not be signaled
        let mut child = std::process::Command::new("sleep").arg("20").spawn().unwrap();
        let result = end_process(child.id(), "sleep");
        assert!(result.is_err(), "a descendant of the app is refused: {result:?}");
        assert!(child.try_wait().unwrap().is_none());
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn terminates_only_the_matching_fixture_child() {
        let mut child = std::process::Command::new("sleep").arg("20").spawn().unwrap();
        // app_pid is a pid that is not on this process's chain, so the child is an ordinary target
        assert!(end_process_for_app(child.id(), "sleep", u32::MAX, Path::new("/proc")).is_ok());
        assert!(!child.wait().unwrap().success());
    }

    #[test]
    fn escalates_to_sigkill_when_sigterm_is_ignored() {
        let dir = crate::bench::test_root().join(format!("mapio-proc-kill-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("term-ignore");
        std::fs::copy("/bin/sh", &fake).unwrap();
        // the shell ignores SIGTERM (SigIgn bit 14 = signal 15); wait until the mask shows it before signaling
        let mut child = spawn_fixture(&fake, &["-c", "trap '' TERM; sleep 30"]);
        let pid = child.id();
        let mut ignored = false;
        for _ in 0..300 {
            let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
            let mask = status.lines().find_map(|l| l.strip_prefix("SigIgn:")).and_then(|v| u64::from_str_radix(v.trim(), 16).ok());
            if mask.is_some_and(|m| m & 0x4000 != 0) { ignored = true; break; }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(ignored, "the fixture never ignored SIGTERM");
        let result = end_process_for_app(pid, "term-ignore", u32::MAX, Path::new("/proc"));
        assert!(result.is_ok(), "SIGKILL should end it: {result:?}");
        let status = child.wait().unwrap();
        assert!(!status.success(), "killed by a signal, not a clean exit");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn protected_executables_are_refused_even_when_comm_was_rewritten() {
        let dir = crate::bench::test_root().join(format!("mapio-proc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("sshd");
        std::fs::copy("/bin/sh", &fake).unwrap();
        // a shell whose executable is named sshd renames its own comm, the way prctl(PR_SET_NAME) would
        let mut child = spawn_fixture(&fake, &["-c", "echo innocent > /proc/$$/comm; sleep 20"]);
        let pid = child.id();
        for _ in 0..300 {
            if std::fs::read_to_string(format!("/proc/{pid}/comm")).map(|c| c.trim() == "innocent").unwrap_or(false) { break; }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(std::fs::read_to_string(format!("/proc/{pid}/comm")).unwrap().trim(), "innocent");
        let result = end_process_for_app(pid, "innocent", u32::MAX, Path::new("/proc"));
        assert!(result.is_err(), "the executable is sshd: {result:?}");
        assert!(child.try_wait().unwrap().is_none(), "nothing was signaled");
        child.kill().unwrap();
        child.wait().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
