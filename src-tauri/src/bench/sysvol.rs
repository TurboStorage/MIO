//! Which volume holds the running system, and the one comparison every "never touch the system drive" refusal shares.
//!
//! The system volume comes from the OS (GetWindowsDirectoryW on Windows, the root filesystem `/` on Linux), never from the
//! `SystemDrive` environment variable: a parent process can set that variable to any letter, which would move a refusal onto
//! the wrong drive. A path is compared by the volume that holds it (mount points followed), not by its drive letter. An
//! unnamed volume on either side is "unknown", and every caller that decides a refusal treats unknown as the system volume.
use std::path::Path;

/// The folder Windows is installed in (GetWindowsDirectoryW), the running system's own answer.
#[cfg(windows)]
pub(crate) fn windows_directory() -> Option<std::path::PathBuf> {
    use windows::Win32::System::SystemInformation::GetWindowsDirectoryW;
    let mut buf = [0u16; 520];
    // SAFETY: the buffer is local and its length is what the call is given.
    let n = unsafe { GetWindowsDirectoryW(Some(&mut buf)) } as usize;
    (n > 0 && n < buf.len()).then(|| std::path::PathBuf::from(String::from_utf16_lossy(&buf[..n])))
}

/// The system drive as `X:`, from GetWindowsDirectory (never the SystemDrive environment variable, which a parent process can set).
/// Falls back to C: only when the call fails.
#[cfg(windows)]
pub(crate) fn system_drive() -> String {
    windows_directory().map(|d| d.to_string_lossy().chars().take(2).collect()).unwrap_or_else(|| "C:".into())
}
#[cfg(not(windows))]
pub(crate) fn system_drive() -> String {
    "C:".into()
}

/// The system drive letter, upper case (see `system_drive`).
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn system_drive_letter() -> char {
    system_drive().chars().next().map(|c| c.to_ascii_uppercase()).unwrap_or('C')
}

/// The volume that holds `path`: Windows, the volume GUID path of its mount root (`GetVolumePathNameW` follows mount points
/// and the file need not exist); Linux, the device number of the path (or of its nearest existing parent).
#[cfg(windows)]
pub(crate) fn volume_id_of(path: &Path) -> Option<String> {
    super::sys::volume_of_path(path).map(|(_, guid)| guid)
}
#[cfg(unix)]
pub(crate) fn volume_id_of(path: &Path) -> Option<String> {
    use std::os::unix::fs::MetadataExt as _;
    path.ancestors().find_map(|p| std::fs::metadata(p).ok()).map(|m| format!("dev:{}", m.dev()))
}

/// The volume that holds the running system (Windows: the one under the Windows folder).
#[cfg(windows)]
pub(crate) fn system_volume_id() -> Option<String> {
    windows_directory().and_then(|d| volume_id_of(&d))
}
/// Linux: the root filesystem's device (`/`), the volume the running system lives on.
#[cfg(unix)]
pub(crate) fn system_volume_id() -> Option<String> {
    volume_id_of(Path::new("/"))
}

/// Whether two volume names are the same volume. `None` when either could not be named. Pure.
pub(crate) fn same_volume(a: Option<&str>, b: Option<&str>) -> Option<bool> {
    Some(a?.eq_ignore_ascii_case(b?))
}

/// Whether `path` is on the system volume, with the volume lookup given so the rule is testable without an OS call.
/// `None` = unknown (the path's volume or the system volume could not be named). Pure.
pub(crate) fn path_on_system_volume_with(path: &Path, volume_of: &dyn Fn(&Path) -> Option<String>, system_volume: Option<&str>) -> Option<bool> {
    same_volume(volume_of(path).as_deref(), system_volume)
}

/// Whether `path` may be on the system volume: true when it is, and also when that cannot be shown either way (fail closed).
/// A refusal that must never touch the system volume uses this.
pub(crate) fn may_be_on_system_volume(path: &Path) -> bool {
    may_be_on_system_volume_with(path, &volume_id_of, system_volume_id().as_deref())
}

/// `may_be_on_system_volume` with the lookups given. Pure.
pub(crate) fn may_be_on_system_volume_with(path: &Path, volume_of: &dyn Fn(&Path) -> Option<String>, system_volume: Option<&str>) -> bool {
    path_on_system_volume_with(path, volume_of, system_volume).unwrap_or(true)
}

/// Whether a drive letter whose volume is `volume` is the system's: its letter is the system drive letter, or its volume is the
/// system volume, or either volume cannot be named (fail closed). Pure.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn drive_is_system(letter: char, volume: &str, system_letter: char, system_volume: Option<&str>) -> bool {
    letter.eq_ignore_ascii_case(&system_letter) || same_volume(Some(volume), system_volume).unwrap_or(true)
}

/// Test helper: runs `f` with the process environment variable SystemDrive set to `value` (what an inherited variable looks
/// like), then restores it. One lock for every test that does this, so two such tests never overlap.
#[cfg(test)]
pub(crate) fn with_inherited_system_drive<T>(value: &str, f: impl FnOnce() -> T) -> T {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let saved = std::env::var_os("SystemDrive");
    std::env::set_var("SystemDrive", value);
    let out = f();
    match saved {
        Some(v) => std::env::set_var("SystemDrive", v),
        None => std::env::remove_var("SystemDrive"),
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SYS: &str = r"\\?\Volume{aaaa}\";
    const OTHER: &str = r"\\?\Volume{bbbb}\";

    #[test]
    fn two_volumes_are_the_same_only_when_both_are_named_and_equal_without_case() {
        assert_eq!(same_volume(Some(SYS), Some(SYS)), Some(true));
        assert_eq!(same_volume(Some(SYS), Some(&SYS.to_uppercase())), Some(true));
        assert_eq!(same_volume(Some(SYS), Some(OTHER)), Some(false));
        assert_eq!(same_volume(None, Some(SYS)), None);
        assert_eq!(same_volume(Some(SYS), None), None);
        assert_eq!(same_volume(None, None), None);
    }

    #[test]
    fn a_path_is_on_the_system_volume_by_its_volume_not_its_letter() {
        let on_system = |_: &Path| Some(SYS.to_string());
        let on_other = |_: &Path| Some(OTHER.to_string());
        let unknown = |_: &Path| None;
        // Typed on E: but held by the system volume (a mount point): on the system volume.
        assert_eq!(path_on_system_volume_with(Path::new(r"E:\mnt\x"), &on_system, Some(SYS)), Some(true));
        // Typed on C: but held by another volume: not blamed on the letter.
        assert_eq!(path_on_system_volume_with(Path::new(r"C:\mnt\x"), &on_other, Some(SYS)), Some(false));
        assert_eq!(path_on_system_volume_with(Path::new(r"E:\x"), &unknown, Some(SYS)), None);
        assert_eq!(path_on_system_volume_with(Path::new(r"E:\x"), &on_other, None), None);
    }

    #[test]
    fn a_drive_is_the_systems_by_letter_or_by_volume_and_unknown_counts() {
        assert!(drive_is_system('C', OTHER, 'C', Some(SYS)), "the system letter");
        assert!(drive_is_system('c', OTHER, 'C', Some(SYS)), "case does not matter");
        assert!(drive_is_system('M', SYS, 'C', Some(SYS)), "a mount point onto the system volume");
        assert!(!drive_is_system('G', OTHER, 'C', Some(SYS)));
        assert!(drive_is_system('G', OTHER, 'C', None), "the system volume cannot be named: fail closed");
        // An inherited SystemDrive=Z: never reaches this rule: the letter is the OS's answer, so Z: is an ordinary drive.
        assert!(!drive_is_system('Z', OTHER, 'C', Some(SYS)));
    }

    #[test]
    fn an_unnamed_volume_may_be_the_system_volume() {
        let on_system = |_: &Path| Some(SYS.to_string());
        let on_other = |_: &Path| Some(OTHER.to_string());
        let unknown = |_: &Path| None;
        let p = Path::new(r"E:\x");
        assert!(may_be_on_system_volume_with(p, &on_system, Some(SYS)));
        assert!(!may_be_on_system_volume_with(p, &on_other, Some(SYS)));
        assert!(may_be_on_system_volume_with(p, &unknown, Some(SYS)), "the path's volume cannot be named: fail closed");
        assert!(may_be_on_system_volume_with(p, &on_other, None), "the system volume cannot be named: fail closed");
    }

    /// The system drive does not come from the environment: an inherited SystemDrive=Z: changes no answer. (Process-wide, so
    /// the variable is set and restored inside one test, and the only other reader of it, a test in `target_identity`, goes
    /// through `system_drive()` and is unaffected.)
    #[test]
    fn an_inherited_system_drive_variable_changes_nothing() {
        let before = (system_drive(), system_drive_letter(), system_volume_id());
        let (during, may) = with_inherited_system_drive("Z:", || {
            ((system_drive(), system_drive_letter(), system_volume_id()), may_be_on_system_volume(Path::new(if cfg!(windows) { r"Z:\x.tmp" } else { "/mapio-bench.tmp" })))
        });
        assert_eq!(before, during, "SystemDrive=Z: moved the system volume");
        assert_ne!(during.1, 'Z', "the inherited letter was taken as the system drive");
        #[cfg(unix)]
        assert!(may, "a file in / is on the root filesystem whatever the variable says");
        // Changing the environment variable cannot change the actual system volume.
        #[cfg(windows)]
        assert_eq!(may, system_drive_letter() == 'Z' || volume_id_of(Path::new(r"Z:\x.tmp")).is_none() || volume_id_of(Path::new(r"Z:\x.tmp")) == system_volume_id());
    }

    #[cfg(windows)]
    #[test]
    fn the_real_lookups_name_the_volume_under_the_windows_folder() {
        let win = windows_directory().expect("GetWindowsDirectory answers");
        assert!(may_be_on_system_volume(&win.join("mapio-bench.tmp")), "{}", win.display());
        assert_eq!(system_drive().len(), 2, "system_drive is `X:`");
        assert!(system_drive().ends_with(':'));
        assert_eq!(system_volume_id(), volume_id_of(&win));
    }
}
