//! Time limits for the child processes MapIO starts. Plain std, so the GUI and the CLI binaries share one copy.
//! `output_within` and `status_within` never wait past their limit: the child is ended and the caller gets `None`.
//! The source scan at the bottom keeps every PowerShell start in the app behind one of these helpers.

use std::path::Path;
use std::process::{Command, ExitStatus, Output, Stdio};
use std::time::{Duration, Instant};

/// Runs `cmd` and returns its output, or `None` if it could not start or ran past `limit` (it is then ended).
/// The output is read on its own thread and never waited on past the limit: a program the helper started (fsutil,
/// powercfg ...) can keep the pipe open after the helper itself has exited or been ended.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn output_within(cmd: &mut Command, limit: Duration) -> Option<Output> {
    use std::io::Read;
    let mut child = cmd.stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let mut out = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut v = Vec::new();
        let _ = out.read_to_end(&mut v);
        let _ = tx.send(v);
    });
    let t0 = Instant::now();
    let status = wait_or_end(&mut child, t0, limit)?;
    let left = limit.saturating_sub(t0.elapsed()).max(Duration::from_secs(1));
    let stdout = rx.recv_timeout(left).ok()?;
    Some(Output { status, stdout, stderr: Vec::new() })
}

/// Runs `cmd` with its own output and returns its exit status, or `None` if it could not start or ran past `limit`
/// (it is then ended). For callers that do not read the output.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn status_within(cmd: &mut Command, limit: Duration) -> Option<ExitStatus> {
    let mut child = cmd.spawn().ok()?;
    wait_or_end(&mut child, Instant::now(), limit)
}

#[cfg_attr(not(windows), allow(dead_code))]
fn wait_or_end(child: &mut std::process::Child, t0: Instant, limit: Duration) -> Option<ExitStatus> {
    loop {
        match child.try_wait() {
            Ok(Some(s)) => return Some(s),
            Ok(None) if t0.elapsed() < limit => std::thread::sleep(Duration::from_millis(25)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// Windows PowerShell 5.1 at `<system_dir>\WindowsPowerShell\v1.0\powershell.exe`, with PSModulePath reset to that
/// folder's own modules and no console window. `system_dir` is the caller's GetSystemDirectoryW result, never a
/// variable a caller can set. Every start must go through `output_within` or `status_within` (see the scan below).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn powershell_at(system_dir: &Path) -> Command {
    let mut c = Command::new(system_dir.join(r"WindowsPowerShell\v1.0\powershell.exe"));
    c.env("PSModulePath", system_dir.join(r"WindowsPowerShell\v1.0\Modules"));
    c.stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    c
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::time::{Duration, Instant};

    #[cfg(windows)]
    fn sleeper() -> Command {
        let mut c = Command::new("cmd");
        c.args(["/C", "ping -n 30 127.0.0.1 >NUL"]);
        c
    }
    #[cfg(not(windows))]
    fn sleeper() -> Command {
        let mut c = Command::new("sleep");
        c.arg("30");
        c
    }
    #[cfg(windows)]
    fn quick_ok() -> Command {
        let mut c = Command::new("cmd");
        c.args(["/C", "echo hi"]);
        c
    }
    #[cfg(not(windows))]
    fn quick_ok() -> Command {
        let mut c = Command::new("echo");
        c.arg("hi");
        c
    }

    #[test]
    fn output_within_returns_a_child_that_finishes_in_time() {
        let out = super::output_within(&mut quick_ok(), Duration::from_secs(20)).expect("finished in time");
        assert!(out.status.success());
        assert!(String::from_utf8_lossy(&out.stdout).contains("hi"));
    }

    #[test]
    fn output_within_ends_a_child_that_runs_past_the_limit() {
        let t0 = Instant::now();
        assert!(super::output_within(&mut sleeper(), Duration::from_millis(300)).is_none());
        assert!(t0.elapsed() < Duration::from_secs(20), "the child was ended, not waited for");
    }

    #[test]
    fn status_within_reports_the_exit_or_gives_up() {
        assert!(super::status_within(&mut quick_ok(), Duration::from_secs(20)).is_some_and(|s| s.success()));
        let t0 = Instant::now();
        assert!(super::status_within(&mut sleeper(), Duration::from_millis(300)).is_none());
        assert!(t0.elapsed() < Duration::from_secs(20), "the child was ended, not waited for");
    }

    fn collect_rs(dir: &Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                collect_rs(&p, out);
            } else if p.extension().is_some_and(|x| x == "rs") {
                out.push(p);
            }
        }
    }

    /// Every PowerShell start in the app goes through `winapi::powershell()` or `powershell_at()` and one of the two
    /// helpers above. Production code only: a file's lines from its first `#[cfg(test)]` on are not checked. The
    /// literal `powershell.exe` lives only in the two defining modules.
    #[test]
    fn every_powershell_start_has_a_time_limit() {
        let mut files = Vec::new();
        collect_rs(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut files);
        assert!(files.len() > 50, "the scan found {} files", files.len());
        let mut bad = Vec::new();
        for f in files {
            let name = f.file_name().unwrap().to_string_lossy().to_string();
            if name == "winapi.rs" || name == "proc_limit.rs" {
                continue;
            }
            let text = std::fs::read_to_string(&f).unwrap();
            let lines: Vec<&str> = text.lines().take_while(|l| l.trim() != "#[cfg(test)]").collect();
            for (i, line) in lines.iter().enumerate() {
                let lower = line.to_ascii_lowercase();
                let here = format!("{name}:{}", i + 1);
                if lower.contains("powershell.exe") {
                    bad.push(format!("{here} names powershell.exe directly"));
                }
                if lower.contains("powershell()") || lower.contains("powershell_at(") {
                    let window = lines[i.saturating_sub(2)..=i].join(" ");
                    if !window.contains("output_within(") && !window.contains("status_within(") {
                        bad.push(format!("{here} starts PowerShell without a time limit"));
                    }
                }
            }
        }
        assert!(bad.is_empty(), "PowerShell starts without a limit:\n{}", bad.join("\n"));
    }
}
