//! Own a local server as the ordinary Linux user, never the collector or root.
use std::{os::unix::process::CommandExt, process::{Child, Command, Stdio}, time::{Duration, Instant}};
use crate::assistant_runtime::{ordinary_linux_user, scrub_environment};

fn process_group_has_live_member(group: libc::pid_t) -> Result<bool, String> {
    let processes = std::fs::read_dir("/proc").map_err(|error| format!("Cannot inspect local runtime processes: {error}"))?;
    for entry in processes {
        let entry = entry.map_err(|error| format!("Cannot inspect local runtime process list: {error}"))?;
        if entry.file_name().to_string_lossy().parse::<libc::pid_t>().is_err() { continue; }
        let stat = match std::fs::read_to_string(entry.path().join("stat")) {
            Ok(stat) => stat,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => continue,
            Err(error) => return Err(format!("Cannot inspect local runtime process: {error}")),
        };
        let Some((_, fields)) = stat.rsplit_once(") ") else { continue; };
        let mut fields = fields.split_whitespace();
        let Some(state) = fields.next() else { continue; };
        let _parent = fields.next();
        let Some(process_group) = fields.next().and_then(|value| value.parse::<libc::pid_t>().ok()) else { continue; };
        if process_group == group && !matches!(state, "Z" | "X") { return Ok(true); }
    }
    Ok(false)
}

fn wait_for_process_group_quiescence(
    group: libc::pid_t,
    timeout: Duration,
    mut has_live_member: impl FnMut(libc::pid_t) -> Result<bool, String>,
) -> Result<(), String> {
    let until = Instant::now() + timeout;
    loop {
        if !has_live_member(group)? { return Ok(()); }
        if Instant::now() >= until { return Err("Could not verify local runtime process-group termination".into()); }
        std::thread::sleep(Duration::from_millis(20));
    }
}

pub struct OwnedServer { child: Child }
impl OwnedServer {
    pub fn alive(&mut self) -> Result<bool, String> { self.child.try_wait().map(|status| status.is_none()).map_err(|e| e.to_string()) }
    pub fn shutdown(&mut self) -> Result<(), String> {
        let process_alive = self.alive()?;
        let pid = libc::pid_t::try_from(self.child.id()).map_err(|_| "Local runtime PID is out of range")?;
        // SAFETY: spawn places this owned child and its descendants in a fresh group whose PGID is its PID.
        if unsafe { libc::kill(-pid, libc::SIGKILL) } != 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() != std::io::ErrorKind::NotFound { return Err(error.to_string()); }
        }
        let until = Instant::now() + Duration::from_secs(5);
        while process_alive && self.alive()? {
            if Instant::now() >= until { return Err("Could not verify local runtime termination".into()); }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        wait_for_process_group_quiescence(pid, until.saturating_duration_since(Instant::now()), process_group_has_live_member)?;
        Ok(())
    }
}
impl Drop for OwnedServer {
    fn drop(&mut self) { let _ = self.shutdown(); }
}

/// Linux has no token branch: the child always inherits its log as stdout and stderr, so this is never an elevated launch.
pub fn elevated_launch() -> Result<bool, String> { Ok(false) }

pub fn spawn(executable: &str, args: &[String], log: Option<std::fs::File>) -> Result<OwnedServer, String> {
    // SAFETY: these calls read the current process credentials and have no side effects.
    let (real, effective) = unsafe { (libc::getuid(), libc::geteuid()) };
    if !ordinary_linux_user(real, effective) { return Err("Cell must run as the ordinary desktop user, not root or sudo".into()); }
    let mut command = Command::new(executable);
    command.args(args).stdin(Stdio::null());
    command.process_group(0);
    if let Some(file) = log {
        let stderr = file.try_clone().map_err(|e| format!("Cannot duplicate assistant log: {e}"))?;
        command.stdout(Stdio::from(file)).stderr(Stdio::from(stderr));
    } else { command.stdout(Stdio::null()).stderr(Stdio::null()); }
    for (key, _) in std::env::vars_os() { if scrub_environment(&key.to_string_lossy()) { command.env_remove(key); } }
    // SAFETY: getpid reads this process's identity.
    let expected_parent = unsafe { libc::getpid() };
    // SAFETY: the closure only invokes async-signal-safe libc calls in the forked child.
    // It checks for a parent exit racing the setup, then requests SIGKILL on parent death.
    unsafe { command.pre_exec(move || {
        if libc::getppid() != expected_parent || libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 || libc::getppid() != expected_parent {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }); }
    let child = command.spawn().map_err(|e| format!("Cannot start local Cell runtime: {e}"))?;
    Ok(OwnedServer { child })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owned_fixture_process_is_stopped_and_reaped() {
        let mut child = spawn("/bin/sleep", &["30".into()], None).expect("ordinary-user fixture launch");
        assert!(child.alive().expect("fixture process status"));
        child.shutdown().expect("fixture process cleanup");
        assert!(!child.alive().expect("fixture process was reaped"));
    }

    #[test]
    fn dropping_owned_fixture_process_stops_it() {
        let child = spawn("/bin/sleep", &["30".into()], None).expect("ordinary-user fixture launch");
        let pid = child.child.id() as libc::pid_t;
        drop(child);
        // SAFETY: signal 0 queries the child PID that was just reaped by OwnedServer::drop.
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1, "owned fixture process survived drop");
    }

    #[test]
    fn owned_server_starts_in_an_isolated_process_group() {
        let mut child = spawn("/bin/sh", &["-c".into(), "sleep 30 & wait".into()], None).expect("ordinary-user fixture launch");
        let pid = child.child.id();
        let output = Command::new("ps").args(["-o", "pgid=", "-p", &pid.to_string()]).output().expect("query fixture process group");
        assert!(output.status.success());
        let process_group: u32 = String::from_utf8(output.stdout).unwrap().trim().parse().unwrap();
        assert_eq!(process_group, pid, "owned runtime must not share the desktop process group");
        child.shutdown().expect("fixture process cleanup");
        let group = libc::pid_t::try_from(process_group).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            // SAFETY: signal 0 only queries the isolated fixture group created above.
            if unsafe { libc::kill(-group, 0) } != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) { break; }
            assert!(std::time::Instant::now() < deadline, "owned runtime descendant survived process-group shutdown");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[test]
    fn shutdown_kills_remaining_group_members_after_server_exit() {
        let mut child = spawn("/bin/bash", &["-c".into(), "for i in $(seq 1 64); do nohup sleep 30 >/dev/null 2>&1 & done; exit 0".into()], None).expect("ordinary-user fixture launch");
        let group = libc::pid_t::try_from(child.child.id()).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while child.alive().expect("fixture process status") {
            assert!(std::time::Instant::now() < deadline, "fixture server did not exit");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while !process_group_has_live_member(group).expect("inspect fixture group") {
            assert!(std::time::Instant::now() < deadline, "fixture descendant should remain after the server process exits");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        child.shutdown().expect("cleanup after parent process exit");
        assert!(!process_group_has_live_member(group).expect("inspect isolated group"), "shutdown returned while an owned runtime descendant was still alive");
    }

    #[test]
    fn shutdown_waits_until_every_live_group_member_exits() {
        let mut observations = 0;
        wait_for_process_group_quiescence(4242, Duration::from_secs(1), |_| {
            observations += 1;
            Ok(observations < 3)
        }).expect("fixture group eventually quiesces");
        assert_eq!(observations, 3, "shutdown must poll until the full group is quiet");
    }
}
