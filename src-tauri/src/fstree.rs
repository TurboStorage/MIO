//! On-demand filesystem directory listing and parallel folder-size scanner for the File Tree view.

use serde::Serialize;
#[cfg(windows)]
use std::os::windows::fs::MetadataExt;
use std::path::Path;
use std::time::UNIX_EPOCH;

#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

fn is_link(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    { meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 }
    #[cfg(unix)]
    { meta.file_type().is_symlink() }
}

#[derive(Serialize, Clone)]
pub struct FsEntry {
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub total: u64, // for drive roots: total capacity; 0 otherwise
    pub virtual_mount: bool,
    pub modified_ms: u64,
    pub rb: u64,
    pub wb: u64,
    pub ops: u64,
    pub hr: f64,
    pub hw: f64,
}

#[derive(Serialize, Clone)]
pub struct DirSize {
    pub path: String,
    pub size: u64,
    pub files: u64,
    pub folders: u64,
}

fn dir_arg(path: &str) -> String {
    if path.len() == 2 && path.as_bytes()[1] == b':' {
        format!("{path}\\")
    } else {
        path.to_string()
    }
}

/// Lists immediate children of `path` (or all drives when `path` is empty). Fast (< 5 ms).
pub fn list_dir(path: &str) -> Result<Vec<FsEntry>, String> {
    if path.trim().is_empty() {
        #[cfg(unix)]
        {
            let mut out = Vec::new();
            for mount in crate::paths::mount_roots()? {
                if !Path::new(&mount).is_dir() { continue; }
                let name = std::ffi::CString::new(mount.as_str()).map_err(|_| "Invalid mount path".to_string())?;
                let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
                // SAFETY: `name` is NUL-terminated and `stats` points to a valid output buffer.
                if unsafe { libc::statvfs(name.as_ptr(), stats.as_mut_ptr()) } != 0 {
                    let err = std::io::Error::last_os_error();
                    // Enumeration only. Omit an inaccessible or vanished entry
                    // instead of inventing a capacity or dropping every other volume.
                    if matches!(err.kind(), std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::NotFound) {
                        continue;
                    }
                    return Err(format!("Cannot read capacity of {mount}: {err}"));
                }
                // SAFETY: successful statvfs initialized the output buffer.
                let stats = unsafe { stats.assume_init() };
                #[allow(clippy::unnecessary_cast)] // statvfs fields are c_ulong / fsblkcnt_t, which differ by target; the casts stay
                let total = (stats.f_blocks as u64).saturating_mul(stats.f_frsize as u64);
                #[allow(clippy::unnecessary_cast)] // same as above
                let free = (stats.f_bavail as u64).saturating_mul(stats.f_frsize as u64);
                out.push(FsEntry { path: mount.clone(), name: mount, is_dir: true, size: total.saturating_sub(free), total, virtual_mount: false, modified_ms: 0, rb: 0, wb: 0, ops: 0, hr: 0.0, hw: 0.0 });
            }
            return Ok(out);
        }
        #[cfg(windows)]
        {
        let mut out = Vec::new();
        for d in crate::winapi::drives() {
            let used = if d.virtual_mount { 0 } else { d.total.saturating_sub(d.free) };
            let total = if d.virtual_mount { 0 } else { d.total };
            let name = if d.label.is_empty() { d.d.clone() } else { format!("{} ({})", d.d, d.label) };
            out.push(FsEntry { path: d.d, name, is_dir: true, size: used, total, virtual_mount: d.virtual_mount, modified_ms: 0, rb: 0, wb: 0, ops: 0, hr: 0.0, hw: 0.0 });
        }
        return Ok(out);
        }
    }
    let root = dir_arg(path);
    let rd = std::fs::read_dir(&root).map_err(|e| format!("Cannot read {path}: {e}"))?;
    let mut out = Vec::new();
    for entry in rd.flatten() {
        #[cfg(windows)]
        let name = entry.file_name().to_string_lossy().into_owned();
        #[cfg(unix)]
        let name = entry.file_name().into_string().map_err(|_| format!("Cannot list {path}: a filename is not valid UTF-8"))?;
        #[cfg(windows)]
        let full = format!("{}\\{}", path.trim_end_matches('\\'), name);
        #[cfg(unix)]
        let full = entry.path().to_string_lossy().into_owned();
        #[cfg(windows)]
        let metadata = entry.metadata();
        #[cfg(unix)]
        let metadata = std::fs::symlink_metadata(entry.path());
        let Ok(meta) = metadata else {
            out.push(FsEntry { path: full, name, is_dir: false, size: 0, total: 0, virtual_mount: false, modified_ms: 0, rb: 0, wb: 0, ops: 0, hr: 0.0, hw: 0.0 });
            continue;
        };
        #[cfg(unix)]
        if is_link(&meta) { continue; }
        let is_dir = meta.is_dir();
        let size = if is_dir { 0 } else { meta.len() };
        let modified_ms = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        out.push(FsEntry { path: full, name, is_dir, size, total: 0, virtual_mount: false, modified_ms, rb: 0, wb: 0, ops: 0, hr: 0.0, hw: 0.0 });
    }
    Ok(out)
}

fn walk_size(dir: &Path) -> (u64, u64, u64) {
    let mut bytes = 0u64;
    let mut files = 0u64;
    let mut folders = 0u64;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&cur) else { continue };
        for e in rd.flatten() {
            let Ok(meta) = std::fs::symlink_metadata(e.path()) else { continue };
            if is_link(&meta) {
                continue; // skip junctions/symlinks so we never double-count or loop
            }
            if meta.is_dir() {
                folders += 1;
                stack.push(e.path());
            } else {
                files += 1;
                bytes += meta.len();
            }
        }
    }
    (bytes, files, folders)
}

/// Computes recursive on-disk size and file/folder counts for every immediate subfolder of `path`.
pub fn scan_dir_sizes(path: &str) -> Result<Vec<DirSize>, String> {
    let root = dir_arg(path);
    let rd = std::fs::read_dir(&root).map_err(|e| format!("Cannot scan {path}: {e}"))?;
    let mut subdirs = Vec::new();
    for e in rd.flatten() {
        let Ok(meta) = std::fs::symlink_metadata(e.path()) else { continue };
        if is_link(&meta) {
            continue;
        }
        if meta.is_dir() {
            #[cfg(windows)]
            let name = e.file_name().to_string_lossy().into_owned();
            #[cfg(windows)]
            let full = format!("{}\\{}", path.trim_end_matches('\\'), name);
            #[cfg(unix)]
            let full = e.path().into_os_string().into_string().map_err(|_| format!("Cannot scan {path}: a folder name is not valid UTF-8"))?;
            subdirs.push((full, e.path()));
        }
    }
    // Parallel scan across up to 8 worker threads.
    let workers = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(1, 8);
    let idx = std::sync::atomic::AtomicUsize::new(0);
    let out = parking_lot::Mutex::new(Vec::with_capacity(subdirs.len()));
    std::thread::scope(|s| {
        for _ in 0..workers.min(subdirs.len().max(1)) {
            s.spawn(|| loop {
                let i = idx.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if i >= subdirs.len() {
                    break;
                }
                let (ref full, ref p) = subdirs[i];
                let (size, files, folders) = walk_size(p);
                out.lock().push(DirSize { path: full.clone(), size, files, folders });
            });
        }
    });
    Ok(out.into_inner())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn unix_listing_and_scan_keep_paths_and_skip_symlinks() {
        let root = crate::bench::test_root().join(format!("mapio-fstree-{}", std::process::id()));
        std::fs::create_dir_all(root.join("folder")).unwrap();
        std::fs::write(root.join("folder").join("file"), b"abc").unwrap();
        symlink(root.join("folder"), root.join("link")).unwrap();
        let listed = list_dir(root.to_str().unwrap()).unwrap();
        assert!(listed.iter().any(|e| e.path == root.join("folder").to_string_lossy()));
        assert!(!listed.iter().any(|e| e.name == "link"));
        let sizes = scan_dir_sizes(root.to_str().unwrap()).unwrap();
        assert_eq!(sizes.len(), 1);
        assert_eq!(sizes[0].path, root.join("folder").to_string_lossy());
        assert_eq!((sizes[0].size, sizes[0].files), (3, 1));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn unix_listing_refuses_names_that_cannot_round_trip_as_text() {
        use std::os::unix::ffi::OsStringExt;
        let root = crate::bench::test_root().join(format!("mapio-fstree-bytes-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let name = std::ffi::OsString::from_vec(vec![b'f', 0xff]);
        std::fs::write(root.join(name), b"x").unwrap();
        assert!(list_dir(root.to_str().unwrap()).is_err());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn unix_root_listing_reports_real_mount_roots() {
        let roots = list_dir("").expect("mount inventory should be readable");
        assert!(roots.iter().any(|entry| entry.path == "/" && entry.is_dir && entry.total > 0));
        assert!(!roots.iter().any(|entry| entry.path == "/proc"));
    }
}
