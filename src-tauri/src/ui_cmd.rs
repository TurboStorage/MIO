//! Parser for `ui-cmd.txt`, the one-line command a test or an ssh session writes into the data folder. The reader deletes
//! the file after one read. Only a few forms are accepted; anything else is ignored rather than forwarded to the page.
//!
//! Accepted: `quit`, `stop` (ends a running benchmark, the same flag as the Stop button), `snap`, and `layout:<name>`
//! with a name of letters, digits, `-` or `_`. `bench:<profile>:<mount>` is not accepted here.

#![allow(dead_code)]

#[derive(Debug, PartialEq, Eq)]
pub enum UiCmd {
    Quit,
    Stop,
    /// A page command the frontend understands (`snap` or `layout:<name>`).
    Show(String),
}

pub const MAX_LEN: usize = 100;

pub fn parse(text: &str) -> Option<UiCmd> {
    let cmd = text.trim();
    if cmd.is_empty() || cmd.len() >= MAX_LEN { return None; }
    match cmd {
        "quit" => Some(UiCmd::Quit),
        "stop" => Some(UiCmd::Stop),
        "snap" => Some(UiCmd::Show(cmd.to_string())),
        _ => {
            let name = cmd.strip_prefix("layout:")?;
            let valid = !name.is_empty() && name.len() <= 40 && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_');
            valid.then(|| UiCmd::Show(cmd.to_string()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_the_documented_forms() {
        assert_eq!(parse("quit\n"), Some(UiCmd::Quit));
        assert_eq!(parse("  stop  "), Some(UiCmd::Stop));
        assert_eq!(parse("snap"), Some(UiCmd::Show("snap".into())));
        assert_eq!(parse("layout:disks"), Some(UiCmd::Show("layout:disks".into())));
        assert_eq!(parse("layout:gpu-2_b"), Some(UiCmd::Show("layout:gpu-2_b".into())));
    }

    #[test]
    fn refuses_empty_long_unknown_and_unsafe_forms() {
        assert_eq!(parse(""), None);
        assert_eq!(parse("   \n"), None);
        assert_eq!(parse("bench:fio:/mnt/x"), None, "benchmarks are not started from this file on Linux");
        assert_eq!(parse("layout:"), None);
        assert_eq!(parse("layout:../etc"), None);
        assert_eq!(parse("layout:a b"), None);
        assert_eq!(parse("layout:disks\nquit"), None);
        assert_eq!(parse(&format!("layout:{}", "x".repeat(60))), None);
        assert_eq!(parse(&"q".repeat(100)), None);
        assert_eq!(parse("QUIT"), None, "commands are case-sensitive");
    }
}
