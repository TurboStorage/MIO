//! Safe storage for the bench history file. The old code returned an empty list on any read or parse
//! failure and rewrote the file in place, so one failure plus the next save lost every saved run.
//! Text level only (no serde here): the caller parses; this module decides what is safe to overwrite.
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq)]
pub enum Read {
    /// File absent: a fresh history, safe to create.
    Missing,
    /// File text read.
    Text(String),
    /// File exists but could not be read: do not save over it.
    Unreadable(String),
}

pub fn read_text(path: &Path) -> Read {
    match std::fs::read_to_string(path) {
        Ok(s) => Read::Text(s),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Read::Missing,
        Err(e) => Read::Unreadable(e.to_string()),
    }
}

fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "history".into());
    let mut p = path.to_path_buf();
    p.set_file_name(format!("{name}{suffix}"));
    p
}

/// Writes `text` to an exclusively created sibling, flushes it to disk, then renames over `path`. The old file is
/// intact until the rename; a crash leaves either the old or the new file, never a truncated one.
pub fn save_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    save_atomic_bytes(path, text.as_bytes())
}

/// Binary counterpart of `save_atomic`.
pub fn save_atomic_bytes(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    save_atomic_with(path, |f| f.write_all(bytes))
}

pub fn save_atomic_with(path: &Path, write: impl FnOnce(&mut std::fs::File) -> std::io::Result<()>) -> std::io::Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut created = None;
    for _ in 0..128 {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let candidate = sibling(path, &format!(".tmp-{}-{id}", std::process::id()));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        { use std::os::unix::fs::OpenOptionsExt; options.mode(0o600); }
        match options.open(&candidate) {
            Ok(file) => { created = Some((candidate, file)); break; }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    let (tmp, mut f) = created.ok_or_else(|| std::io::Error::new(std::io::ErrorKind::AlreadyExists, "no free temporary history filename"))?;
    if let Err(e) = write(&mut f).and_then(|_| f.sync_all()) {
        drop(f);
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    drop(f);
    if let Err(e) = replace_file(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    sync_parent(path)
}

#[cfg(windows)]
fn replace_file(from: &Path, to: &Path) -> std::io::Result<()> {
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH};
    // SAFETY: both NUL-terminated paths remain live for the synchronous move.
    unsafe { MoveFileExW(&HSTRING::from(from.as_os_str()), &HSTRING::from(to.as_os_str()), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH) }
        .map_err(std::io::Error::other)
}

#[cfg(unix)]
fn replace_file(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::rename(from, to)
}

/// Serialize readers that repair files with writers that replace them. The lock
/// survives replacement because the sidecar has a stable inode.
pub(crate) fn transaction_lock(path: &Path) -> std::io::Result<std::fs::File> {
    let guard = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false)
        .open(sibling(path, ".lock"))?;
    guard.try_lock().map_err(std::io::Error::from)?;
    Ok(guard)
}

/// Persist the directory entry after create, rename or unlink. Windows does not
/// support fsync on a directory opened through std::fs.
pub(crate) fn sync_parent(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        std::fs::File::open(dir)?.sync_all()?;
    }
    #[cfg(windows)]
    let _ = path;
    Ok(())
}

pub(crate) fn ensure_dir(dir: &Path) -> std::io::Result<()> {
    if dir.as_os_str().is_empty() || dir.is_dir() { return Ok(()); }
    if let Some(p) = dir.parent() { ensure_dir(p)?; }
    match std::fs::create_dir(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && dir.is_dir() => {}
        other => other?,
    }
    sync_parent(dir)
}

/// A failed append must never become the prefix of the next complete line.
/// The writer holds the file lock across tail repair, append and rollback.
pub(crate) fn append_line(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::{Read, Seek, SeekFrom, Write};
    let mut f = std::fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(path)?;
    f.lock()?;
    let mut start = f.metadata()?.len();
    let mut buf = [0; 4096];
    while start > 0 {
        let n = start.min(buf.len() as u64) as usize;
        start -= n as u64;
        f.seek(SeekFrom::Start(start))?;
        f.read_exact(&mut buf[..n])?;
        if let Some(pos) = buf[..n].iter().rposition(|b| *b == b'\n') {
            start += pos as u64 + 1;
            break;
        }
    }
    if f.metadata()?.len() != start { f.set_len(start)?; f.sync_all()?; }
    f.seek(SeekFrom::Start(start))?;
    if let Err(e) = f.write_all(bytes).and_then(|_| f.sync_all()).and_then(|_| sync_parent(path)) {
        f.set_len(start)?;
        f.sync_all()?;
        return Err(e);
    }
    Ok(())
}

/// Moves an unparsable history file aside as `<name>.corrupt-<stamp>` so the next save cannot destroy it.
/// Returns the new path.
pub fn set_aside_corrupt(path: &Path, stamp: u64) -> std::io::Result<PathBuf> {
    let aside = sibling(path, &format!(".corrupt-{stamp}"));
    if aside.try_exists()? {
        return Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "quarantine file already exists"));
    }
    std::fs::rename(path, &aside)?;
    sync_parent(&aside)?;
    Ok(aside)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn dir(tag: &str) -> PathBuf {
        let d = crate::bench::test_root().join(format!("mapio-histio-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }
    #[test]
    fn missing_text_and_atomic_replace() {
        let d = dir("a");
        let p = d.join("bench.json");
        assert_eq!(read_text(&p), Read::Missing);
        save_atomic(&p, "[1]").unwrap();
        assert_eq!(read_text(&p), Read::Text("[1]".into()));
        save_atomic(&p, "[1,2]").unwrap();
        assert_eq!(read_text(&p), Read::Text("[1,2]".into()));
        assert!(!d.join("bench.json.tmp").exists(), "no temp file left behind");
        let _ = std::fs::remove_dir_all(&d);
    }
    #[test]
    fn stale_old_temp_name_does_not_block_a_new_save() {
        let d = dir("b");
        let p = d.join("bench.json");
        save_atomic(&p, "[old]").unwrap();
        // A stale directory at the old fixed temp name must not block a new save.
        std::fs::create_dir(d.join("bench.json.tmp")).unwrap();
        assert!(save_atomic(&p, "[new]").is_ok());
        assert_eq!(read_text(&p), Read::Text("[new]".into()));
        let _ = std::fs::remove_dir_all(&d);
    }
    #[cfg(unix)]
    #[test]
    fn planted_temp_symlink_does_not_modify_its_target() {
        let d = dir("link");
        let p = d.join("bench.json");
        let victim = d.join("victim");
        std::fs::write(&victim, "keep").unwrap();
        std::os::unix::fs::symlink(&victim, d.join("bench.json.tmp")).unwrap();
        assert!(save_atomic(&p, "new").is_ok());
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep");
        let _ = std::fs::remove_dir_all(&d);
    }
    #[test]
    fn corrupt_file_is_kept_aside_not_overwritten() {
        let d = dir("c");
        let p = d.join("bench.json");
        std::fs::write(&p, "[{\"id\":1},").unwrap(); // truncated
        let aside = set_aside_corrupt(&p, 7).unwrap();
        assert!(!p.exists());
        assert_eq!(std::fs::read_to_string(&aside).unwrap(), "[{\"id\":1},");
        assert!(aside.file_name().unwrap().to_string_lossy().ends_with(".corrupt-7"));
        save_atomic(&p, "[]").unwrap();
        assert!(aside.exists(), "the corrupt copy survives the next save");
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[cfg(test)]
#[test]
fn partial_line_cannot_poison_the_next_append() {
    let p = crate::bench::test_root().join(format!("append-{}", std::process::id()));
    std::fs::write(&p, b"saved\nunfinished").unwrap();
    append_line(&p, b"new\n").unwrap();
    assert_eq!(std::fs::read(&p).unwrap(), b"saved\nnew\n");
    std::fs::remove_file(p).unwrap();
}

#[cfg(test)]
#[test]
fn failed_export_leaves_previous_contents_unchanged() {
    use std::io::Write;
    let p = crate::bench::test_root().join(format!("export-{}", std::process::id()));
    std::fs::write(&p, b"previous").unwrap();
    let error = save_atomic_with(&p, |f| {
        f.write_all(b"short")?;
        Err(std::io::Error::from(std::io::ErrorKind::StorageFull))
    });
    assert!(error.is_err());
    assert_eq!(std::fs::read(&p).unwrap(), b"previous");
    std::fs::remove_file(p).unwrap();
}
