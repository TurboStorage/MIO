//! Run-context record: who started a run, from what, and the host state it started in. The
//! power plan (Windows) and the CPU frequency governor (Linux) are already read at run start by `manifest::collect`
//! into `power_plan`; this module adds the launching context next to it. MapIO never changes the power plan; it only
//! records it.
//!
//! Every value is read once at run start and is `Unknown` with its reason when the OS will not say.

use crate::manifest::{unknown, Field};

/// The user name from the environment (`USERNAME` on Windows, `USER` elsewhere). Unknown when neither is set.
pub fn started_by() -> Field<String> {
    let name = std::env::var("USERNAME").ok().or_else(|| std::env::var("USER").ok()).filter(|n| !n.trim().is_empty());
    match name {
        Some(n) => Field::Known(n),
        None => unknown("no USERNAME or USER in the environment"),
    }
}

/// The program that started this run, by file name: `mapio-bench` is the command line, anything else the app.
pub fn launched_from() -> Field<String> {
    let Ok(exe) = std::env::current_exe() else {
        return unknown("the program path could not be read");
    };
    let stem = exe.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_string();
    if stem.is_empty() {
        return unknown("the program name is not valid text");
    }
    let kind = if stem.starts_with("mapio-bench") { "command line" } else { "app" };
    Field::Known(format!("{kind} ({stem})"))
}

/// The parent process of this one, by file name and id. Unknown with its reason when the OS will not name it.
pub fn parent_process() -> Field<String> {
    match os::parent_of_current() {
        Ok((pid, name)) => Field::Known(format!("{name} (pid {pid})")),
        Err(why) => unknown(&why),
    }
}

/// The start and stop signals a run waits on (`control::StartControl`), or "not used".
pub fn start_control(ctl: Option<&crate::bench::control::StartControl>) -> Field<String> {
    match ctl {
        None => Field::Known("not used".into()),
        Some(c) => {
            let wait = match c.wait_limit_s {
                Some(s) => format!("waits up to {s} s"),
                None => "no wait limit".to_string(),
            };
            match c.dir.as_deref() {
                Some(d) if !d.is_empty() => Field::Known(format!("signals '{}' in {d} (files), {wait}", c.name)),
                _ => Field::Known(format!("signals '{}' (named events, Local session), {wait}", c.name)),
            }
        }
    }
}

/// The parent process id from a `/proc/<pid>/stat` line. The command name is in parentheses and may contain spaces or
/// parentheses, so the fields are counted from the last `)`.
pub fn parse_stat_ppid(stat: &str) -> Option<u32> {
    let after = &stat[stat.rfind(')')? + 1..];
    // After the name: state, then ppid.
    after.split_whitespace().nth(1)?.parse().ok()
}

#[cfg(unix)]
mod os {
    /// Linux: the parent's id from /proc/self/stat, and its name from /proc/<ppid>/comm.
    pub fn parent_of_current() -> Result<(u32, String), String> {
        let stat = std::fs::read_to_string("/proc/self/stat").map_err(|e| format!("/proc/self/stat cannot be read: {e}"))?;
        let ppid = super::parse_stat_ppid(&stat).ok_or("/proc/self/stat has no parent id")?;
        let name = std::fs::read_to_string(format!("/proc/{ppid}/comm")).map_err(|e| format!("the parent's name cannot be read: {e}"))?;
        Ok((ppid, name.trim().to_string()))
    }
}

#[cfg(windows)]
mod os {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};

    /// Windows: walks the process snapshot for this process's parent id and that process's executable name.
    pub fn parent_of_current() -> Result<(u32, String), String> {
        let me = std::process::id();
        // SAFETY: the snapshot handle is closed below on every path.
        let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }.map_err(|e| format!("the process list cannot be read: {e}"))?;
        let mut entry = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut parent = None;
        let mut names: Vec<(u32, u32, String)> = Vec::new();
        // SAFETY: `entry` is a valid PROCESSENTRY32W with dwSize set, as the API requires.
        let mut more = unsafe { Process32FirstW(snap, &mut entry) }.is_ok();
        while more {
            let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
            let exe = String::from_utf16_lossy(&entry.szExeFile[..len]);
            names.push((entry.th32ProcessID, entry.th32ParentProcessID, exe));
            // SAFETY: as above.
            more = unsafe { Process32NextW(snap, &mut entry) }.is_ok();
        }
        // SAFETY: the snapshot came from CreateToolhelp32Snapshot and is closed once.
        let _ = unsafe { CloseHandle(snap) };
        if let Some((_, ppid, _)) = names.iter().find(|(pid, _, _)| *pid == me) {
            parent = Some(*ppid);
        }
        let ppid = parent.ok_or("this process is not in the process list")?;
        let name = names.into_iter().find(|(pid, _, _)| *pid == ppid).map(|(_, _, n)| n).ok_or("the parent process has exited")?;
        Ok((ppid, name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stat_line_gives_its_parent_even_when_the_name_has_brackets_or_spaces() {
        assert_eq!(parse_stat_ppid("1234 (mapio bench) S 567 1234 1234 0"), Some(567));
        assert_eq!(parse_stat_ppid("1234 (a) b) R 42 0 0 0"), Some(42));
        assert_eq!(parse_stat_ppid("garbage"), None);
        assert_eq!(parse_stat_ppid("1 (x) S"), None);
    }

    #[test]
    fn the_parent_of_this_process_is_named_on_both_systems() {
        let Field::Known(p) = parent_process() else { panic!("the parent process should be readable") };
        assert!(!p.is_empty() && p.contains("pid"), "{p}");
    }

    #[test]
    fn the_run_context_names_the_user_the_program_and_the_signal_mode() {
        let Field::Known(who) = started_by() else { panic!("the user should be known in a test run") };
        assert!(!who.trim().is_empty());
        let Field::Known(from) = launched_from() else { panic!("the program should be known") };
        assert!(from.contains('('), "{from}");
        assert_eq!(start_control(None), Field::Known("not used".into()));
        let c = crate::bench::control::StartControl { wait_limit_s: None, name: "run1".into(), dir: None };
        assert!(matches!(start_control(Some(&c)), Field::Known(s) if s.contains("run1") && s.contains("no wait limit")));
        let limited = crate::bench::control::StartControl { wait_limit_s: Some(90), ..c };
        assert!(matches!(start_control(Some(&limited)), Field::Known(s) if s.contains("waits up to 90 s")), "the record says the limit it ran with");
    }
}
