//! Platform-specific volume identification. Unknown mounts are never guessed.

#[derive(Default)]
#[cfg(any(test, target_os = "linux"))]
struct Mounts(Vec<(String, bool)>);

#[cfg(any(test, target_os = "linux"))]
impl Mounts {
    #[cfg(any(test, target_os = "linux"))]
    fn find<'a>(&'a self, path: &str) -> Option<&'a str> {
        if !path.starts_with('/') { return None; }
        let mut best: Option<(&str, bool)> = None;
        let mut ambiguous = false;
        for (mount, usable) in &self.0 {
            let matches = mount == "/" || path == mount || path.strip_prefix(mount).is_some_and(|rest| rest.starts_with('/'));
            if !matches { continue; }
            match best {
                None => { best = Some((mount, *usable)); ambiguous = false; }
                Some((previous, _)) if mount.len() > previous.len() => { best = Some((mount, *usable)); ambiguous = false; }
                Some((previous, _)) if mount.len() == previous.len() => ambiguous = true,
                _ => {}
            }
        }
        match best { Some((m, true)) if !ambiguous => Some(m), _ => None }
    }
}

#[cfg(any(test, target_os = "linux"))]
fn decode_mount(field: &str) -> Option<String> {
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            let octal = bytes.get(i + 1..i + 4)?;
            if !octal.iter().all(|b| (b'0'..=b'7').contains(b)) { return None; }
            let value = (u16::from(octal[0] - b'0') << 6) | (u16::from(octal[1] - b'0') << 3) | u16::from(octal[2] - b'0');
            out.push(u8::try_from(value).ok()?);
            i += 4;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(any(test, target_os = "linux"))]
fn parse_mountinfo(data: &str) -> Mounts {
    let mut mounts = Vec::new();
    for line in data.lines() {
        let Some((before, after)) = line.split_once(" - ") else { return Mounts::default() };
        let Some(field) = before.split_whitespace().nth(4) else { return Mounts::default() };
        let Some(path) = decode_mount(field) else { return Mounts::default() };
        let Some(fs) = after.split_whitespace().next() else { return Mounts::default() };
        if !path.starts_with('/') { return Mounts::default(); }
        // Keep the document portal in the mount tree so children never inherit
        // a parent volume. Its FUSE view is not a storage target and can deny statvfs.
        let pseudo = matches!(fs, "fuse.portal" | "proc" | "sysfs" | "tmpfs" | "devtmpfs" | "devpts" | "cgroup" | "cgroup2" | "debugfs" | "tracefs" | "securityfs" | "pstore" | "bpf" | "nsfs" | "fusectl" | "configfs" | "mqueue" | "hugetlbfs");
        mounts.push((path, !pseudo));
    }
    Mounts(mounts)
}

#[cfg(unix)]
pub(crate) fn mount_roots() -> Result<Vec<String>, String> {
    let data = std::fs::read_to_string("/proc/self/mountinfo").map_err(|e| format!("Cannot read mount inventory: {e}"))?;
    let mounts = parse_mountinfo(&data);
    if mounts.0.is_empty() { return Err("Mount inventory is empty or malformed".into()); }
    let mut roots = Vec::new();
    for (mount, usable) in &mounts.0 {
        if *usable && mounts.find(mount) == Some(mount.as_str()) && !roots.contains(mount) {
            roots.push(mount.clone());
        }
    }
    Ok(roots)
}

/// Resolve a volume without turning an unknown Linux mount into a guessed drive.
pub(crate) fn volume_key(path: &str) -> Option<String> {
    if !path.starts_with('/') { return Some(path.split('\\').next().unwrap_or("").to_string()); }
    #[cfg(unix)]
    {
        use std::sync::{Mutex, OnceLock};
        use std::time::{Duration, Instant};
        static CACHE: OnceLock<Mutex<Option<(Instant, Mounts)>>> = OnceLock::new();
        let mut cache = CACHE.get_or_init(|| Mutex::new(None)).lock().ok()?;
        if cache.as_ref().is_none_or(|(at, _)| at.elapsed() >= Duration::from_secs(1)) {
            let mounts = std::fs::read_to_string("/proc/self/mountinfo").ok().map(|s| parse_mountinfo(&s)).unwrap_or_default();
            *cache = Some((Instant::now(), mounts));
        }
        cache.as_ref()?.1.find(path).map(str::to_string)
    }
    #[cfg(not(unix))]
    { None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portal_is_not_a_drive_or_a_fallback_to_its_parent() {
        let mounts = parse_mountinfo("1 0 8:1 / / rw - ext4 /dev/root rw\n\
2 1 0:46 / /run/user/1000/doc rw - fuse.portal portal rw\n\
3 1 7:0 / /mnt/fixture rw - ext4 /dev/loop0 rw\n");
        assert_eq!(mounts.find("/run/user/1000/doc"), None);
        assert_eq!(mounts.find("/run/user/1000/doc/grant/file"), None);
        assert_eq!(mounts.find("/run/user/1000/documents"), Some("/"));
        assert_eq!(mounts.find("/mnt/fixture/file"), Some("/mnt/fixture"));
    }

    #[test]
    fn mount_inventory_uses_longest_case_sensitive_boundary_and_decodes_escapes() {
        let data = "1 0 8:1 / / rw - ext4 /dev/root rw\n\
2 1 8:2 / /mnt/Data rw - ext4 /dev/data rw\n\
3 2 8:3 / /mnt/Data/sub\\040dir rw - ext4 /dev/sub rw\n\
4 1 0:5 / /proc rw - proc proc rw\n";
        let mounts = parse_mountinfo(data);
        assert_eq!(mounts.find("/mnt/Data/sub dir/file"), Some("/mnt/Data/sub dir"));
        assert_eq!(mounts.find("/mnt/Data/another"), Some("/mnt/Data"));
        assert_eq!(mounts.find("/mnt/Database/file"), Some("/"));
        assert_eq!(mounts.find("/mnt/data/file"), Some("/"));
        assert_eq!(mounts.find("/proc/self/status"), None);
        assert_eq!(mounts.find("relative"), None);
    }

    #[test]
    fn unknown_or_ambiguous_mounts_do_not_invent_a_volume() {
        let empty = parse_mountinfo("not a mount\n");
        assert_eq!(empty.find("/file"), None);
        let stacked = parse_mountinfo("1 0 8:1 / / rw - ext4 root rw\n2 1 8:2 / /x rw - ext4 a rw\n3 1 8:3 / /x rw - ext4 b rw\n");
        assert_eq!(stacked.find("/x/file"), None);
    }
}
