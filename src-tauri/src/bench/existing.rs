//! Existing-file target (`BenchTarget::ExistingFile`): benchmark a file MapIO did not create.
//!
//! READ-ONLY. There is no write mode. The rules, all enforced before the quiet check and before any worker opens anything:
//! - the file is never created, sized, filled, written, flushed or deleted; the run has no test folder (`TestFolder` is
//!   built empty, so no exit path can remove anything). Any test that writes, mixes, flushes, trims, preconditions or
//!   preallocates is refused with a named reason, and `run_test` refuses it again at the point of use;
//! - the path must be what the file really is: the handle's final path (`GetFinalPathNameByHandleW`; on Linux
//!   `canonicalize`) must equal the typed path. A junction, mount-point reparse, symlink or `subst` anywhere in the path
//!   makes them differ and the run is refused, so the quiet check, drive record and manifest can never describe another
//!   volume than the one the I/O hits;
//! - one regular file, one name, at least the test size, not held open by a writer at the start (Windows: opened with
//!   `FILE_SHARE_READ` only, a sharing violation refuses; Linux: a read lease, when the kernel grants leases) and, on
//!   Windows, kept shared for reading only while each test's workers hold it (not between tests), not inside a MapIO run
//!   folder (the startup sweep deletes `mapio-bench.tmp` there);
//! - reading a file on the system drive or the system volume is allowed: it is a read.
//!
//! MapIO cannot see whether every byte was ever written. `contents_known_valid` stays unknown in the manifest whatever
//! the caller says (the caller's statement is recorded apart, as `contents_declared_by_caller`), and every row carries
//! `existing_file_fill_unverified` unless the caller declared the contents valid AND the file is dense AND (Windows) its
//! valid data length equals its size. A file that is sparse, compressed, not fully allocated, or whose valid data length
//! is short keeps the warning whatever was declared. A complete valid data length means the file system treats every byte as
//! valid, not that the bytes were written with real data: a file extended with `SetFileValidData` passes it. Only the
//! caller can know that, which is why the declaration is recorded, never trusted.
use super::*;

/// What a path turned out to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)] // variants are built only on the Windows path
pub(super) enum ExistingKind {
    Regular,
    Directory,
    Link,
    /// A device node or a device name (NUL, CON, a block or character device).
    Device,
    /// A FIFO, a socket or anything else that is not a regular file.
    #[allow(dead_code)] // built only on the non-Windows probe path
    Other,
    /// A cloud placeholder or offline file (recall on open or on data access): reading it downloads it.
    Offline,
}

/// What `sys::existing_file_info` read from one handle. `ident` is set only for a regular file.
#[derive(Clone, Debug)]
pub(super) struct ExistingFileInfo {
    pub(super) kind: ExistingKind,
    pub(super) ident: Option<sys::FileIdent>,
    pub(super) len: u64,
    /// Names the file has (hard links); the engine's open check demands exactly one.
    pub(super) links: u32,
    /// Sparse or compressed attribute, a hole, or fewer clusters allocated than the length.
    pub(super) sparse_or_compressed: bool,
    /// Where the opened handle really is (Windows `GetFinalPathNameByHandleW`, Linux `canonicalize`).
    pub(super) final_path: Option<PathBuf>,
    /// Last write time, milliseconds since the Unix epoch (0 when unreadable).
    pub(super) mtime_ms: u64,
    /// Windows: `Some(true)` when the valid data length is shorter than the size (the tail reads zeros without touching
    /// the flash), `Some(false)` when it equals the size, `None` when it could not be queried (and always on Linux).
    pub(super) valid_data_short: Option<bool>,
    /// Set when the volume or mount under the file is not what the typed path says: Windows, a volume mounted at a folder
    /// (the volume root is not the typed drive's root); Linux, another device than the folder or a bind-mounted file.
    pub(super) mount_hop: Option<String>,
}

/// The caller's request for an existing file (read-only: there is no write permission to ask for).
#[derive(Clone, Debug)]
pub(super) struct ExistingTarget {
    pub(super) path: PathBuf,
    pub(super) contents_declared_valid: bool,
}

/// What validation proved about the file.
#[derive(Clone, Debug)]
pub(super) struct ExistingChecked {
    pub(super) ident: sys::FileIdent,
    pub(super) len: u64,
    pub(super) sparse_or_compressed: bool,
    pub(super) mtime_ms: u64,
    pub(super) valid_data_short: Option<bool>,
    /// Why the check for a writer holding the file could not be made (None: it was made and the file was clear).
    pub(super) writer_check_unknown: Option<String>,
    /// First 12 hex digits of the SHA-256 of the file's final path: tells two targets apart without saving the path.
    pub(super) path_hash: String,
}

/// The `drive` an existing-file run reports and gates quiet checks on: Windows `X:` (upper case), elsewhere the folder
/// that holds the file. Taken from the typed path; `validate` has already proved the opened handle is at that path.
pub(super) fn drive_of(path: &str, windows: bool) -> String {
    if windows {
        let b = path.as_bytes();
        if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
            return path[..2].to_ascii_uppercase();
        }
        return String::new();
    }
    match Path::new(path).parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_string_lossy().into_owned(),
        _ => "/".into(),
    }
}

/// Checks on the path text alone, before anything is opened. `windows` chooses the rule set, so both are testable on
/// either OS. (No system-drive rule: a read of a file on the system drive is allowed.)
pub(super) fn check_path_text(path: &str, windows: bool) -> Result<(), String> {
    let refuse = |why: &str| Err(format!("Refused: existing-file target \"{path}\" {why}"));
    if path.trim().is_empty() {
        return Err("Refused: the existing-file target has no path.".into());
    }
    if path.contains('\0') {
        return refuse("contains a NUL character.");
    }
    if windows {
        let b = path.as_bytes();
        // Only `X:\folder\file`: no UNC (`\\server\share`), no device namespace (`\\.\PhysicalDrive0`, `\\?\Volume{..}`),
        // no relative or drive-relative form, and no second colon (an alternate data stream).
        if b.len() < 4 || !b[0].is_ascii_alphabetic() || b[1] != b':' || (b[2] != b'\\' && b[2] != b'/') {
            return refuse("is not a full local path such as D:\\folder\\file.bin (network shares, device paths and relative paths are not accepted).");
        }
        if path[2..].contains(':') {
            return refuse("names an alternate data stream or contains a colon.");
        }
        if path.ends_with(['\\', '/']) {
            return refuse("ends with a separator, so it names a folder, not a file.");
        }
        if path[2..].split(['\\', '/']).any(|c| c == "..") {
            return refuse("contains a \"..\" component.");
        }
    } else {
        if !path.starts_with('/') {
            return refuse("is not an absolute path.");
        }
        if path.ends_with('/') {
            return refuse("ends with a separator, so it names a folder, not a file.");
        }
        let parts: Vec<&str> = path.split('/').filter(|c| !c.is_empty()).collect();
        if parts.contains(&"..") {
            return refuse("contains a \"..\" component.");
        }
        // /dev/shm is the RAM disk the Linux parity runs use; every other /dev entry is a device.
        let dev_other = parts.first() == Some(&"dev") && parts.get(1) != Some(&"shm");
        if dev_other || matches!(parts.first(), Some(&"proc") | Some(&"sys")) {
            return refuse("is under /dev, /proc or /sys: devices and kernel files are not benchmark targets (only /dev/shm is allowed).");
        }
    }
    Ok(())
}

/// A file inside a MapIO run folder (`mapio-bench-<pid>-<ms>`) would be removed by the startup sweep once the folder looks
/// abandoned, and the folder is MapIO's own: refused. Called on the typed path and on the handle's final path.
pub(super) fn check_not_in_run_folder(path: &Path) -> Result<(), String> {
    for c in path.components() {
        if let Some(name) = c.as_os_str().to_str() {
            if bench_dir_pid(name).is_some() {
                return Err(format!("Refused: \"{}\" is inside a MapIO run folder ({name}), which MapIO's startup sweep deletes.", path.display()));
            }
        }
    }
    Ok(())
}

/// Existing-file mode never writes. Names the first test (or global setting) that would, for the refusal text; None when
/// every test only reads. Pure, so each reason is testable.
pub(super) fn first_write_reason(tests: &[TestSpec], sprandom: bool, prealloc: bool) -> Option<String> {
    if sprandom {
        return Some("SPRandom preconditioning rewrites the whole file".into());
    }
    if prealloc {
        return Some("preallocation sizes the file".into());
    }
    for t in tests {
        // Phase steps are judged by kind, not by read share: a SPRandom step with reads set still rewrites the file, and
        // a TRIM step deallocates blocks whatever its read share says.
        let why = if t.is_sprandom() {
            "a SPRandom step rewrites the whole file".to_string()
        } else if t.is_trim_step() {
            "a TRIM step deallocates blocks of the file".to_string()
        } else if t.is_idle_step() {
            continue;
        } else if t.read_pct > 100 {
            format!("read share {}% is above 100", t.read_pct)
        } else if t.is_write_row() {
            format!("it writes ({}% reads)", t.read_pct)
        } else if t.flush || t.fsync_every.unwrap_or(0) > 0 {
            "it flushes".to_string()
        } else if t.trim_pct.unwrap_or(0) > 0 || t.trim_mix_pct.unwrap_or(0) > 0 {
            "it trims".to_string()
        } else {
            continue;
        };
        return Some(format!("test \"{}\": {why}", t.name));
    }
    None
}

/// The one refusal text for a write request on an existing file.
pub(super) fn read_only_refusal(path: &Path, why: &str) -> String {
    format!("Refused: \"{}\" is a file MapIO did not create, and existing-file runs are read-only ({why}). There is no write mode; nothing was started.", path.display())
}

/// Windows compares paths without case and with either slash; the final path may carry the `\\?\` prefix.
pub(super) fn same_path(typed: &str, final_path: &str, windows: bool) -> bool {
    if windows {
        let norm = |s: &str| s.trim_start_matches("\\\\?\\").replace('/', "\\").to_ascii_lowercase();
        norm(typed) == norm(final_path)
    } else {
        typed == final_path
    }
}

/// What the handle said, against what the run needs. Pure, so every refusal is testable without a real device.
/// `windows` selects the path comparison rule.
pub(super) fn check_info(typed: &Path, info: &ExistingFileInfo, size: u64, windows: bool) -> Result<ExistingChecked, String> {
    let p = typed.display();
    match info.kind {
        ExistingKind::Regular => {}
        ExistingKind::Directory => return Err(format!("Refused: \"{p}\" is a folder. Name one file inside it.")),
        ExistingKind::Link => return Err(format!("Refused: \"{p}\" is a link (symbolic link, junction or other reparse point). Name the real file; MapIO does not follow links.")),
        ExistingKind::Device => return Err(format!("Refused: \"{p}\" is a device, not a file. Raw disks are a separate target with their own safety gate.")),
        ExistingKind::Other => return Err(format!("Refused: \"{p}\" is not a regular file.")),
        ExistingKind::Offline => return Err(format!("Refused: \"{p}\" is a cloud-synced file, even when it is stored locally (a placeholder or offline file); reading it can download it or go through the sync provider. Use a file outside cloud sync, or make it available locally first.")),
    }
    let ident = info.ident.ok_or_else(|| format!("Refused: \"{p}\" could not be identified."))?;
    let fin = info.final_path.as_ref().ok_or_else(|| format!("Refused: the real location of \"{p}\" could not be read."))?;
    if !same_path(&typed.to_string_lossy(), &fin.to_string_lossy(), windows) {
        return Err(format!("Refused: \"{p}\" is really {}: a junction, mount point, link or substituted drive is in the path. Type the real path; the quiet check and the drive record must describe the volume the I/O hits.", fin.display()));
    }
    if let Some(hop) = &info.mount_hop {
        return Err(format!("Refused: \"{p}\": {hop}. The quiet check and the drive record would describe a different volume than the one the I/O hits; name the file by the path of the volume it is on."));
    }
    check_not_in_run_folder(fin)?;
    if info.links != 1 {
        return Err(format!("Refused: \"{p}\" has {} names (hard links); the engine's open check needs the file to have exactly one.", info.links));
    }
    if info.len < size {
        return Err(format!("Refused: \"{p}\" is {} bytes, smaller than the {} test (size_mb {}). Lower size_mb or name a larger file.", info.len, human(size), size / (1024 * 1024)));
    }
    use sha2::{Digest, Sha256};
    // Windows paths compare without case; Linux paths are case-sensitive, so two files that differ only in case hash apart.
    let hashed = if windows { fin.to_string_lossy().to_ascii_lowercase() } else { fin.to_string_lossy().into_owned() };
    let path_hash: String = Sha256::digest(hashed.as_bytes()).iter().take(6).map(|b| format!("{b:02x}")).collect();
    Ok(ExistingChecked { ident, len: info.len, sparse_or_compressed: info.sparse_or_compressed, mtime_ms: info.mtime_ms, valid_data_short: info.valid_data_short, writer_check_unknown: None, path_hash })
}

/// All checks for one run, in order: path text, run folder (typed path), read-only specs, a writer holding the file, then
/// the file itself (final path, kind, names, length).
pub(super) fn validate(t: &ExistingTarget, size: u64, tests: &[TestSpec], sprandom: bool, prealloc: bool) -> Result<ExistingChecked, String> {
    let text = t.path.to_string_lossy();
    check_path_text(&text, cfg!(windows))?;
    check_not_in_run_folder(&t.path)?;
    if let Some(why) = first_write_reason(tests, sprandom, prealloc) {
        return Err(read_only_refusal(&t.path, &why));
    }
    let info = sys::existing_file_info(&t.path).map_err(|e| format!("Refused: could not examine \"{}\": {e}", t.path.display()))?;
    let mut checked = check_info(&t.path, &info, size, cfg!(windows))?;
    checked.writer_check_unknown = sys::refuse_if_held_by_writer(&t.path).map_err(|e| format!("Refused: {e}"))?;
    Ok(checked)
}

/// Whether the rows carry `existing_file_fill_unverified`: unless the caller declared the contents valid AND the file is
/// dense AND the valid data length was read and is complete. A valid data length MapIO could not read is not "complete":
/// the caller's word alone never removes the warning (the row also says `existing_file_valid_data_unknown`).
pub(super) fn fill_unverified(declared_valid: bool, c: &ExistingChecked) -> bool {
    !declared_valid || c.sparse_or_compressed || c.valid_data_short != Some(false)
}

/// The file's identity, size and write time as they were when the run started, read again after a test: true when any of them
/// moved (the file was replaced, appended to or rewritten between the start and the end of that test), so the rows of that
/// test cannot be trusted as a read of one unchanged file. Not a lock: it notices, it does not prevent.
pub(super) fn changed_since(path: &Path, c: &ExistingChecked) -> bool {
    match sys::existing_file_info(path) {
        Ok(i) => i.kind != ExistingKind::Regular || i.ident != Some(c.ident) || i.len != c.len || i.mtime_ms != c.mtime_ms,
        Err(_) => true,
    }
}

/// Reparse tags of cloud placeholders (OneDrive files on demand and the other cloud-files providers): the tag is
/// `IO_REPARSE_TAG_CLOUD` (0x9000001A) with a provider state in bits 12-15. The older tags 0x80000021 (OneDrive) and
/// 0x80000015 (file placeholder) are not matched here: such a file is refused as a link, which is still a refusal.
#[cfg(any(windows, test))]
pub(super) fn is_cloud_reparse_tag(tag: u32) -> bool {
    tag & 0xFFFF_0FFF == 0x9000_001A
}

/// The flags an existing-file result carries.
pub(super) fn flags_for(t: &ExistingTarget, checked: &ExistingChecked) -> Vec<String> {
    let mut f = Vec::new();
    if fill_unverified(t.contents_declared_valid, checked) {
        f.push(FLAG_EXISTING_FILL_UNVERIFIED.to_string());
    }
    if checked.sparse_or_compressed {
        f.push(FLAG_EXISTING_SPARSE.to_string());
    }
    if checked.valid_data_short == Some(true) {
        f.push(FLAG_EXISTING_VALID_DATA_SHORT.to_string());
    }
    if checked.valid_data_short.is_none() {
        f.push(FLAG_EXISTING_VDL_UNKNOWN.to_string());
    }
    f
}
