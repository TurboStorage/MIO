//! A first-in, first-out file of encoded frames. A bounded in-memory queue that is full spills its next frame here
//! instead of dropping it, and the writer drains the file in order.
//! Frames are stored as a big-endian u32 length and the bytes. Pure file I/O, so it tests on any platform.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// Reads the spill volume's `(total bytes, free bytes)`; None when it cannot be read.
pub(crate) type SpaceProbe = fn(&Path) -> Option<(u64, u64)>;

/// The least free space a spill may leave on its volume: the larger of 1 GiB and 2% of the volume (the same safety margin as
/// the fullness filler). The spill has no size limit of its own; it only never fills the volume.
pub(crate) fn free_margin(total: u64) -> u64 {
    (1u64 << 30).max(total / 50)
}

pub(crate) struct Spill {
    file: File,
    path: PathBuf,
    write_at: u64,
    read_at: u64,
    pending: u64,
    spilled_total: u64,
    guard: Option<SpaceProbe>,
}

impl Spill {
    /// Creates (or truncates) the spill file at `path`.
    pub(crate) fn create(path: &Path) -> io::Result<Self> {
        let mut opts = OpenOptions::new();
        opts.read(true).write(true).create(true).truncate(true);
        // The Linux collector runs as root and spills other users' file paths: the file is owner-only and a symlink at
        // the path is refused, never followed. A file already there is set to owner-only before anything is written.
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let file = opts.open(path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        Ok(Spill { file, path: path.to_path_buf(), write_at: 0, read_at: 0, pending: 0, spilled_total: 0, guard: None })
    }

    /// Refuses a frame that would leave the spill volume under its free-space margin (`free_margin`). The caller then counts
    /// the frame as dropped: a privileged collector must never fill the disk it runs from.
    pub(crate) fn with_free_guard(mut self, probe: SpaceProbe) -> Self {
        self.guard = Some(probe);
        self
    }

    /// Appends one frame.
    pub(crate) fn push(&mut self, frame: &[u8]) -> io::Result<()> {
        let len = u32::try_from(frame.len()).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "a spilled frame is over 4 GiB"))?;
        if let Some((total, free)) = self.guard.and_then(|probe| probe(&self.path)) {
            if free.saturating_sub(4 + frame.len() as u64) < free_margin(total) {
                return Err(io::Error::other("the spill volume is at its free-space margin; the frame is not spilled"));
            }
        }
        self.file.seek(SeekFrom::Start(self.write_at))?;
        self.file.write_all(&len.to_be_bytes())?;
        self.file.write_all(frame)?;
        self.write_at += 4 + frame.len() as u64;
        self.pending += 1;
        self.spilled_total += 1;
        Ok(())
    }

    /// Takes the oldest frame; None when the file holds none. A length that runs past the end is an error, never a panic.
    pub(crate) fn pop(&mut self) -> io::Result<Option<Vec<u8>>> {
        if self.pending == 0 {
            return Ok(None);
        }
        self.file.seek(SeekFrom::Start(self.read_at))?;
        let mut head = [0u8; 4];
        self.file.read_exact(&mut head)?;
        let len = u32::from_be_bytes(head) as u64;
        let end = self.read_at + 4 + len;
        if end > self.write_at {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "a spilled frame runs past the end of the spill file"));
        }
        let mut buf = vec![0u8; len as usize];
        self.file.read_exact(&mut buf)?;
        self.read_at = end;
        self.pending -= 1;
        if self.pending == 0 {
            // Every frame is read back: start the file again rather than let it grow for the whole capture.
            self.file.set_len(0)?;
            self.write_at = 0;
            self.read_at = 0;
        }
        Ok(Some(buf))
    }

    pub(crate) fn pending(&self) -> u64 {
        self.pending
    }

    /// Frames ever pushed (a count for the report; it does not drop when frames are read back).
    pub(crate) fn spilled_total(&self) -> u64 {
        self.spilled_total
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Empties the file (after a desktop has gone, or a spill could not be read back).
    pub(crate) fn clear(&mut self) -> io::Result<()> {
        self.file.set_len(0)?;
        self.write_at = 0;
        self.read_at = 0;
        self.pending = 0;
        Ok(())
    }
}

impl Drop for Spill {
    /// A spill file is only ever a queue for one desktop: it goes with the desktop.
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(tag: &str) -> Option<PathBuf> {
        let dir = crate::bench::scratch_dir(tag)?.join("spill");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Some(dir.join(format!("{tag}.spill")))
    }

    #[test]
    fn frames_come_back_in_the_order_they_went_in_and_none_is_lost() {
        let Some(p) = file("spill_order") else { return };
        let mut s = Spill::create(&p).unwrap();
        s.push(b"one").unwrap();
        s.push(b"").unwrap();
        s.push(&[7u8; 70_000]).unwrap();
        assert_eq!((s.pending(), s.spilled_total()), (3, 3));
        assert_eq!(s.pop().unwrap().as_deref(), Some(&b"one"[..]));
        assert_eq!(s.pop().unwrap().as_deref(), Some(&b""[..]), "an empty frame is a frame");
        assert_eq!(s.pop().unwrap().map(|v| v.len()), Some(70_000));
        assert_eq!(s.pop().unwrap(), None);
        assert_eq!((s.pending(), s.spilled_total()), (0, 3));
    }

    #[test]
    fn a_push_after_a_full_drain_reuses_the_file() {
        let Some(p) = file("spill_reuse") else { return };
        let mut s = Spill::create(&p).unwrap();
        s.push(b"a").unwrap();
        assert!(s.pop().unwrap().is_some());
        s.push(b"b").unwrap();
        assert_eq!(s.pop().unwrap().as_deref(), Some(&b"b"[..]));
        assert_eq!(std::fs::metadata(&p).unwrap().len(), 0, "a drained spill starts again at the top");
    }

    #[test]
    fn a_length_that_runs_past_the_end_of_the_file_is_an_error_not_a_panic() {
        let Some(p) = file("spill_corrupt") else { return };
        // The recorded layout says one frame of 9 bytes is pending, but the file holds only 2 bytes of it.
        std::fs::write(&p, [0u8, 0, 0, 9, 1, 2]).unwrap();
        let mut s = Spill { file: OpenOptions::new().read(true).write(true).open(&p).unwrap(), path: p.clone(), write_at: 6, read_at: 0, pending: 1, spilled_total: 1, guard: None };
        assert!(s.pop().is_err(), "a frame past the end of the file is refused, not read as garbage");
    }
}

#[cfg(test)]
mod free_guard_tests {
    use super::*;

    fn full(_: &Path) -> Option<(u64, u64)> { Some((100 << 30, 1 << 30)) }
    fn roomy(_: &Path) -> Option<(u64, u64)> { Some((100 << 30, 50 << 30)) }

    #[test]
    fn a_spill_never_fills_its_volume_and_has_no_size_limit_of_its_own() {
        let dir = std::env::temp_dir().join(format!("mapio-spill-guard-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = Spill::create(&dir.join("a.spill")).unwrap().with_free_guard(full);
        assert!(s.push(b"x").is_err(), "1 GiB free on 100 GiB is under the 2 GiB margin");
        let mut r = Spill::create(&dir.join("b.spill")).unwrap().with_free_guard(roomy);
        assert!(r.push(b"x").is_ok());
        assert_eq!(free_margin(10 << 30), 1 << 30);
        assert_eq!(free_margin(1000 << 30), 20 << 30);
        drop((s, r));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
