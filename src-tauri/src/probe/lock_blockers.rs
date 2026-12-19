//! Explains a refused volume lock or offline as a readable blocker report.
//! It only describes who holds the volume; it never closes or kills anything.

use std::collections::BTreeMap;

/// One open handle on a volume: the holding process and the path it has open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Holder {
    pub pid: u32,
    pub process: String,
    pub path: String,
}

/// Lower-case, forward slashes turned into backslashes, and the `\\?\` or `\??\` prefix dropped.
fn normalize(path: &str) -> String {
    let t = path.trim().replace('/', "\\").to_ascii_lowercase();
    for ns in ["\\\\?\\", "\\??\\"] {
        if let Some(rest) = t.strip_prefix(ns) {
            return rest.to_string();
        }
    }
    t
}

/// Normalized volume prefix that always ends in a backslash, or None when it is empty.
fn prefix_key(prefix: &str) -> Option<String> {
    let mut p = normalize(prefix);
    if p.trim_end_matches('\\').is_empty() {
        return None;
    }
    if !p.ends_with('\\') {
        p.push('\\');
    }
    Some(p)
}

/// Keeps the open handles whose path lies under one of the volume prefixes.
///
/// Matching ignores case and slash direction and the `\\?\` namespace prefix.
/// Device-form paths (`\Device\HarddiskVolumeN\...`) need a device-form prefix.
/// Entries are deduplicated by (pid, path) and sorted by process name, then pid.
pub fn holders_on_volume(open: &[(u32, String, String)], volume_prefixes: &[&str]) -> Vec<Holder> {
    let prefixes: Vec<String> = volume_prefixes.iter().filter_map(|p| prefix_key(p)).collect();
    let mut seen: BTreeMap<(u32, String), Holder> = BTreeMap::new();
    for (pid, process, path) in open {
        let key = normalize(path);
        if !prefixes.iter().any(|p| key.starts_with(p.as_str())) {
            continue;
        }
        seen.entry((*pid, key)).or_insert_with(|| Holder {
            pid: *pid,
            process: process.clone(),
            path: path.clone(),
        });
    }
    let mut out: Vec<Holder> = seen.into_values().collect();
    out.sort_by(|a, b| a.process.cmp(&b.process).then(a.pid.cmp(&b.pid)));
    out
}

/// The holders whose open path is exactly `path` (same matching as `holders_on_volume`: case, slashes, namespace prefix).
pub fn holders_at_path(holders: &[Holder], path: &str) -> Vec<Holder> {
    let want = normalize(path);
    if want.is_empty() {
        return Vec::new();
    }
    holders.iter().filter(|h| normalize(&h.path) == want).cloned().collect()
}

/// Names the Windows error codes that come up when a volume cannot be locked.
fn error_name(code: u32) -> Option<&'static str> {
    match code {
        5 => Some("ACCESS_DENIED"),
        32 => Some("SHARING_VIOLATION"),
        33 => Some("LOCK_VIOLATION"),
        _ => None,
    }
}

/// Plain-English explanation of a refused lock or offline.
///
/// Lists at most `max_lines` holders and then a "...and N more" line.
/// With no holders it says the handles may be held by a driver instead.
pub fn report(drive_label: &str, win32_error: u32, holders: &[Holder], max_lines: usize) -> String {
    let code = match error_name(win32_error) {
        Some(name) => format!("Windows error {}: {}", win32_error, name),
        None => format!("Windows error {}", win32_error),
    };
    let mut lines = vec![format!("Could not lock {} ({})", drive_label, code)];
    if holders.is_empty() {
        lines.push(
            "No open handles found; another process may hold the volume through a driver (antivirus, indexer, backup)"
                .to_string(),
        );
    } else {
        lines.push("Held open by:".to_string());
        for h in holders.iter().take(max_lines) {
            lines.push(format!("  {} (PID {}): {}", h.process, h.pid, h.path));
        }
        if holders.len() > max_lines {
            lines.push(format!("  ...and {} more", holders.len() - max_lines));
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(pid: u32, process: &str, path: &str) -> (u32, String, String) {
        (pid, process.to_string(), path.to_string())
    }

    #[test]
    fn filters_by_drive_and_device_prefixes() {
        let open = vec![
            entry(1, "a.exe", "E:\\a"),
            entry(2, "b.exe", "e:/b"),
            entry(3, "c.exe", "\\\\?\\E:\\c"),
            entry(4, "d.exe", "\\Device\\HarddiskVolume5\\d"),
            entry(5, "e.exe", "F:\\e"),
        ];
        let got = holders_on_volume(&open, &["E:\\", "\\Device\\HarddiskVolume5\\"]);
        let pids: Vec<u32> = got.iter().map(|h| h.pid).collect();
        assert_eq!(pids, vec![1, 2, 3, 4]);
    }

    #[test]
    fn matching_is_case_insensitive_and_prefix_without_slash_works() {
        let open = vec![entry(7, "x.exe", "e:\\Dir\\File")];
        assert_eq!(holders_on_volume(&open, &["E:"]).len(), 1);
    }

    #[test]
    fn device_prefix_does_not_match_longer_volume_number() {
        let open = vec![entry(9, "x.exe", "\\Device\\HarddiskVolume50\\f")];
        assert!(holders_on_volume(&open, &["\\Device\\HarddiskVolume5\\"]).is_empty());
    }

    #[test]
    fn empty_prefix_matches_nothing() {
        let open = vec![entry(1, "a.exe", "E:\\a")];
        assert!(holders_on_volume(&open, &[""]).is_empty());
    }

    #[test]
    fn dedupes_by_pid_and_path() {
        let open = vec![
            entry(1, "a.exe", "E:\\same"),
            entry(1, "a.exe", "e:/SAME"),
            entry(1, "a.exe", "E:\\other"),
            entry(2, "a.exe", "E:\\same"),
        ];
        let got = holders_on_volume(&open, &["E:\\"]);
        assert_eq!(got.len(), 3);
    }

    #[test]
    fn sorts_by_process_then_pid() {
        let open = vec![
            entry(30, "zeta.exe", "E:\\1"),
            entry(20, "beta.exe", "E:\\2"),
            entry(10, "beta.exe", "E:\\3"),
        ];
        let got = holders_on_volume(&open, &["E:\\"]);
        let order: Vec<(String, u32)> = got.iter().map(|h| (h.process.clone(), h.pid)).collect();
        assert_eq!(
            order,
            vec![
                ("beta.exe".to_string(), 10),
                ("beta.exe".to_string(), 20),
                ("zeta.exe".to_string(), 30),
            ]
        );
    }

    #[test]
    fn holders_at_path_matches_only_that_file() {
        let holders = vec![
            Holder { pid: 1, process: "a.exe".into(), path: "\\Device\\HarddiskVolume5\\Dir\\File.TMP".into() },
            Holder { pid: 2, process: "b.exe".into(), path: "\\Device\\HarddiskVolume5\\Dir\\Other.tmp".into() },
        ];
        let got = holders_at_path(&holders, "\\device\\harddiskvolume5\\dir\\file.tmp");
        assert_eq!(got.iter().map(|h| h.pid).collect::<Vec<_>>(), vec![1]);
        assert!(holders_at_path(&holders, "").is_empty());
    }

    #[test]
    fn empty_list_gives_no_holders() {
        assert!(holders_on_volume(&[], &["E:\\"]).is_empty());
    }

    #[test]
    fn report_names_known_errors_and_numbers_others() {
        let r5 = report("E:", 5, &[], 10);
        assert!(r5.starts_with("Could not lock E: (Windows error 5: ACCESS_DENIED)"));
        assert!(report("E:", 32, &[], 10).contains("(Windows error 32: SHARING_VIOLATION)"));
        assert!(report("E:", 33, &[], 10).contains("(Windows error 33: LOCK_VIOLATION)"));
        let r = report("E:", 1450, &[], 10);
        assert_eq!(r.lines().next().unwrap(), "Could not lock E: (Windows error 1450)");
    }

    #[test]
    fn report_with_no_holders_suggests_driver() {
        let r = report("G:", 5, &[], 10);
        assert_eq!(
            r.lines().nth(1).unwrap(),
            "No open handles found; another process may hold the volume through a driver (antivirus, indexer, backup)"
        );
    }

    #[test]
    fn report_lists_holders_and_truncates() {
        let holders = vec![
            Holder { pid: 1, process: "a.exe".into(), path: "E:\\1".into() },
            Holder { pid: 2, process: "b.exe".into(), path: "E:\\2".into() },
            Holder { pid: 3, process: "c.exe".into(), path: "E:\\3".into() },
        ];
        let r = report("E:", 32, &holders, 2);
        let lines: Vec<&str> = r.lines().collect();
        assert_eq!(lines[1], "Held open by:");
        assert_eq!(lines[2], "  a.exe (PID 1): E:\\1");
        assert_eq!(lines[3], "  b.exe (PID 2): E:\\2");
        assert_eq!(lines[4], "  ...and 1 more");
        assert_eq!(lines.len(), 5);
    }

    #[test]
    fn report_zero_max_lines_shows_only_count() {
        let holders = vec![Holder { pid: 1, process: "a.exe".into(), path: "E:\\1".into() }];
        let r = report("E:", 5, &holders, 0);
        assert_eq!(r.lines().collect::<Vec<_>>(), vec![
            "Could not lock E: (Windows error 5: ACCESS_DENIED)",
            "Held open by:",
            "  ...and 1 more",
        ]);
    }
}
