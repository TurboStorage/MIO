//! A Windows raw-write target is set offline for the run and brought back online after.
//!
//! Why: with no volumes on the disk at the start, Windows could still mount one mid-run (a write that happens to
//! look like a partition table) and hand it a drive letter. Offline with `Persist = FALSE` stops that for the run, needs
//! no volume handles, and is not stored on the disk: a reboot or a replug clears it.
//!
//! Rules this module keeps:
//! - The disk is found by serial, never by disk number alone: set-offline pins the checked number as well, restore only
//!   touches the serial at the number it was held at. The Windows backend re-reads the serial on every handle it opens.
//! - A marker (named after the serial) is written and flushed BEFORE the disk goes offline, so a crash can never leave
//!   an offline disk nobody knows about. It is removed only after the disk is seen online again (or gone).
//! - The guard onlines only the disk it took offline, found by serial AT THE SAME DISK NUMBER; a serial found elsewhere is
//!   left alone and reported as `Moved` (its own flag and run error: it may still be offline). A restore that fails is not
//!   retried: the marker stays and an open warning is left.
//! - What this does NOT prove: at the end the disk is onlined if it is offline at the same number. If the user onlined and
//!   re-offlined it in between, adopted MapIO's offline for something else (Hyper-V pass-through), or offlined it in the
//!   few milliseconds before MapIO's own offline request, MapIO cannot tell and onlines it. The disk is checked offline
//!   when the run starts and when it ends, not watched in between; the UI and the CLI say, before a raw write, not to
//!   use the disk elsewhere during the run.
//! - Any failure to set offline, or to see it offline afterwards, rolls back and refuses the run; nothing was written.
//! - Restore runs on a normal end, error and stop (`finish`, or the guard's `Drop`) and on app exit and Ctrl+C / console close
//!   (`restore_all_after`, only for a run that has ended). A run that was killed is not restored by the next start (see below): its marker
//!   is only looked at. After a panic, or when a worker's completions are unproven, the disk is NOT brought online (workers may still
//!   be writing): it stays offline with its marker and a notice says so; Disk Management (or a restart of Windows) is the way back.
//! - A disk that was already offline before the run is left as the user had it. A marker on an offline disk is never
//!   adopted: the run is refused and the user is pointed at Disk Management.
//!
//! Recovery at start NEVER brings a disk online. A marker is a claim, not proof that the offline disk in front of us is
//! still ours (the user may have onlined it in Disk Management and offlined it again for a VM; Hyper-V pass-through; a
//! policy), and every attempt to prove it has a hole. So recovery only looks: a marker from an earlier boot (the tick
//! counter is lower now than when it was written: a reboot resets it) is deleted; a disk that is online or gone has its
//! marker cleared; a disk that is offline keeps its marker and raises an open warning ("may still be offline from a MapIO
//! raw run; if that was MapIO, set it online in Disk Management or restart Windows"). The only code that onlines a disk is
//! the guard of the run that took it offline, in the same process (`finish`, the guard's drop, exit after the run ended), with
//! the limit stated above.
//!
//! The logic runs against two small traits, so every path is tested with fakes: no real disk is touched by the tests.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

pub const IOCTL_DISK_GET_DISK_ATTRIBUTES: u32 = 0x0007_00F0;
pub const IOCTL_DISK_SET_DISK_ATTRIBUTES: u32 = 0x0007_C0F4;
pub const DISK_ATTRIBUTE_OFFLINE: u64 = 1;

/// `SET_DISK_ATTRIBUTES` (40 bytes): Version, Persist (always 0 here), 3 reserved, Attributes, AttributesMask, Owner
/// GUID (zero). Only the offline bit is in the mask, so nothing else on the disk changes.
pub fn set_attributes_input(offline: bool) -> [u8; 40] {
    let mut b = [0u8; 40];
    b[0..4].copy_from_slice(&40u32.to_le_bytes());
    b[4] = 0; // Persist = FALSE: the state is not written to the disk or the registry
    b[8..16].copy_from_slice(&(if offline { DISK_ATTRIBUTE_OFFLINE } else { 0 }).to_le_bytes());
    b[16..24].copy_from_slice(&DISK_ATTRIBUTE_OFFLINE.to_le_bytes());
    b
}

/// `GET_DISK_ATTRIBUTES` (16 bytes): Version, Reserved, Attributes. Returns the attribute bits.
pub fn parse_get_attributes(buf: &[u8], got: usize) -> Result<u64, String> {
    if got < 16 || buf.len() < 16 {
        return Err(format!("disk attributes reply was {got} bytes, expected 16"));
    }
    Ok(u64::from_le_bytes(buf[8..16].try_into().unwrap()))
}

/// The short serial hash a saved run records (`drive_serial_hash`): the trimmed serial, as the run's drive record does.
pub fn serial_hash(serial: &str) -> String {
    use sha2::{Digest, Sha256};
    let serial = serial.trim();
    if serial.is_empty() {
        return "unavailable".to_string();
    }
    Sha256::digest(serial.as_bytes()).iter().take(6).map(|b| format!("{b:02x}")).collect()
}

/// The one serial rule (`probe::serial_guard::normalize_serial`): every comparison and every marker key uses it.
pub fn norm_serial(s: &str) -> String {
    crate::probe::serial_guard::normalize_serial(s)
}

/// The key a marker was filed under before the one serial rule: the trimmed, upper-cased serial. Markers filed that way are
/// still found (and refuse the same disk) so an upgrade never loses a hold.
fn legacy_key(serial: &str) -> String {
    hex(&serial.trim().to_ascii_uppercase())
}

/// What the guard needs from the operating system. `disk` is only a label found a moment ago: every method
/// re-checks that the disk behind it still has `serial`.
pub trait DiskBackend: Send + Sync {
    /// The disk number carrying `serial` right now, offline disks included. `Ok(None)` only when every disk was
    /// inspected and none matched; if two match this is an error. With `strict`, any disk that could not be inspected is
    /// an error too (set-offline wants that; a restore must not be blocked by an unrelated flaky disk).
    fn find(&self, serial: &str, strict: bool) -> Result<Option<u32>, String>;
    fn is_offline(&self, disk: u32, serial: &str) -> Result<bool, String>;
    /// The volume GUID paths whose extents name `disk` now (a read). Unknown extents are an error, never an empty list.
    fn volumes_on_disk(&self, disk: u32) -> Result<Vec<String>, String>;
    /// Never persistent.
    fn set_offline(&self, disk: u32, serial: &str, offline: bool) -> Result<(), String>;
}

/// What a Format was asked to produce, recorded with the hold BEFORE anything is sent: the check compares the drive against this, never
/// against whatever the drive reports now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Want {
    pub lbaf: u8,
    pub bytes: u32,
    /// The drive's own (Identify) serial, so the check can tell it is looking at the same drive.
    pub ident: String,
}

/// The record kept while we hold a disk offline. The file name carries the serial, so even an unreadable file still
/// says which disk to bring back.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Marker {
    pub serial: String,
    pub model: String,
    /// Informational (who wrote it); liveness is the per-serial lock, never the pid.
    pub pid: u32,
    pub started_ms: u64,
    /// When the machine booted (ms since 1970), from the tick counter. Informational: only the tick counter is used.
    #[serde(default)]
    pub boot_ms: u64,
    /// The tick counter (ms since boot) when the marker was written: smaller now than here means a reboot since.
    #[serde(default)]
    pub tick_ms: u64,
    /// Informational only; never used to find the disk.
    pub disk_number: u32,
    /// The same short hash a saved run records (`drive_serial_hash`), so a notice can be tied to the runs on that disk.
    #[serde(default)]
    pub serial_hash: String,
    /// "format" when a Format may have changed this disk's sector size and MapIO has not verified it: a restart reports it, and
    /// nobody is told to set the disk online.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold: Option<String>,
    /// The LBA format a Format was asked for (set with the hold, before the send).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub want: Option<Want>,
    /// The Sanitize that was sent and the drive's log right before it (set with the hold, before the send).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sanitize: Option<crate::purge::sanitize::Armed>,
    /// The namespace id the hold was taken on (Linux). Recovery refuses a held namespace that is not this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nsid: Option<u32>,
    /// The kernel's boot id when the marker was written (Linux). Empty when it could not be read.
    #[serde(default)]
    pub boot_id: String,
    /// The writer's start time (`/proc/<pid>/stat` field 22) when the marker was written. 0 when unknown.
    #[serde(default)]
    pub proc_start: u64,
}

/// Held while a run holds a disk offline. Dropping it (or the process dying) releases the lock.
pub type LockHandle = Box<dyn std::any::Any + Send + Sync>;

/// This boot: the wall-clock time it started (now minus the tick counter) and the tick counter itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Boot {
    pub wall_ms: u64,
    pub tick_ms: u64,
}

/// The one boot test used: a reboot resets the tick counter, so a marker written at a higher tick than now is from an
/// earlier boot. It does not catch a reboot that the counter has already outrun; that is why recovery never trusts a marker
/// to online a disk. (A replug within one boot cannot be seen either.)
fn earlier_boot(m: &Marker, boot: Boot) -> bool {
    m.tick_ms > boot.tick_ms
}

pub trait MarkerStore: Send + Sync {
    /// The exclusive per-serial lock of a run (or of a recovery working on that disk). `Ok(None)` when another process
    /// or thread holds it. The system releases it if the holder dies, so it never goes stale.
    fn lock(&self, serial: &str) -> Result<Option<LockHandle>, String>;
    /// Durable on return (flushed), replacing any marker for the same serial.
    fn put(&self, m: &Marker) -> Result<(), String>;
    /// Records `m` only when no marker is recorded for its serial under any key. The default checks and then puts; a store
    /// that can create a name exclusively overrides it. Callers hold the serial's lock around `get` and `create`.
    fn create(&self, m: &Marker) -> Result<(), String> {
        if self.get(&m.serial)?.is_some() {
            return Err(format!("a marker is already recorded for the disk with serial {}", m.serial));
        }
        self.put(m)
    }
    fn get(&self, serial: &str) -> Result<Option<Marker>, String>;
    /// Removing a marker that is not there is not an error.
    fn remove(&self, serial: &str) -> Result<(), String>;
    /// Every marker. One whose content cannot be read comes back with `pid` 0 and the serial from its name.
    fn all(&self) -> Result<Vec<Marker>, String>;
}

fn hex(s: &str) -> String {
    s.bytes().map(|b| format!("{b:02X}")).collect()
}

fn unhex(s: &str) -> Option<String> {
    if s.is_empty() || !s.len().is_multiple_of(2) {
        return None;
    }
    let bytes: Option<Vec<u8>> = (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect();
    String::from_utf8(bytes?).ok()
}

/// Markers as files in one folder, `<hex of serial>.json`.
pub struct FileMarkers {
    dir: PathBuf,
}

fn is_link(p: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        std::fs::symlink_metadata(p).map(|m| m.file_attributes() & 0x400 != 0).unwrap_or(false)
    }
    #[cfg(not(windows))]
    {
        std::fs::symlink_metadata(p).map(|m| m.file_type().is_symlink()).unwrap_or(false)
    }
}

/// Syncs the marker folder after a removal, so the unlink survives a crash. The marker is already gone, so a failed sync is a
/// warning, not a refusal. Folders cannot be synced on Windows, so there the call does nothing.
fn sync_folder_after_unlink(dir: &Path, removed_any: bool) {
    #[cfg(unix)]
    if removed_any {
        if let Err(e) = std::fs::File::open(dir).and_then(|d| d.sync_all()) {
            eprintln!("warning: {}: could not sync the marker folder after the removal ({e}); the marker is gone", dir.display());
        }
    }
    #[cfg(not(unix))]
    let _ = (dir, removed_any);
}

impl FileMarkers {
    pub fn new(dir: PathBuf) -> Self {
        FileMarkers { dir }
    }
    /// The folder the markers and their log live in.
    pub fn dir(&self) -> &Path {
        &self.dir
    }
    fn file(&self, serial: &str) -> PathBuf {
        self.dir.join(format!("{}.json", hex(&norm_serial(serial))))
    }
    fn file_legacy(&self, serial: &str) -> PathBuf {
        self.dir.join(format!("{}.json", legacy_key(serial)))
    }
    /// The file names one serial can be found under: the current key, then the legacy key when it differs.
    fn keys(&self, serial: &str) -> Vec<PathBuf> {
        let (a, b) = (self.file(serial), self.file_legacy(serial));
        if a == b { vec![a] } else { vec![a, b] }
    }
    /// Every file that can hold this serial: the current and legacy keys, then any other `.json` marker whose own serial
    /// normalises to the same value. A marker written under another spelling of the serial is found by its serial, never missed.
    fn paths_for(&self, serial: &str) -> Result<Vec<PathBuf>, String> {
        let mut paths = self.keys(serial);
        let target = norm_serial(serial);
        let entries = match std::fs::read_dir(&self.dir) {
            Ok(rd) => rd,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(paths),
            Err(e) => return Err(format!("{}: {e}", self.dir.display())),
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|x| x.to_str()) != Some("json") || paths.contains(&path) {
                continue;
            }
            if let Ok(bytes) = std::fs::read(&path) {
                if serde_json::from_slice::<Marker>(&bytes).is_ok_and(|m| norm_serial(&m.serial) == target) {
                    paths.push(path);
                }
            }
        }
        Ok(paths)
    }
    /// The marker for `serial` and the file it was read from. Used where a later removal must name that exact file.
    pub fn locate(&self, serial: &str) -> Result<Option<(PathBuf, Marker)>, String> {
        for path in self.paths_for(serial)? {
            match std::fs::read(&path) {
                Ok(b) => {
                    let unreadable = Marker { sanitize: None, want: None, hold: Some("unknown".into()), serial: norm_serial(serial), model: String::new(), pid: 0, started_ms: 0, boot_ms: 0, tick_ms: 0, disk_number: 0, serial_hash: String::new(), nsid: None, boot_id: String::new(), proc_start: 0 };
                    // A marker whose own serial is not the one its file name says is not trusted either.
                    let m = serde_json::from_slice::<Marker>(&b).ok().filter(|m| norm_serial(&m.serial) == norm_serial(serial)).unwrap_or(unreadable);
                    return Ok(Some((path, m)));
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(format!("{}: {e}", path.display())),
            }
        }
        Ok(None)
    }
    /// Removes exactly the marker file `path`, which must be a file this store keeps in its folder. The folder is synced after the
    /// unlink. The caller holds the serial's lock and has just read this file.
    pub fn remove_at(&self, path: &Path) -> Result<(), String> {
        self.check_dir()?;
        if path.parent() != Some(self.dir.as_path()) {
            return Err(format!("{} is not a marker file of {}", path.display(), self.dir.display()));
        }
        std::fs::remove_file(path).map_err(|e| format!("{}: {e}", path.display()))?;
        sync_folder_after_unlink(&self.dir, true);
        Ok(())
    }
    /// A folder that is a link or junction could send the marker (or its removal) somewhere else: refuse it.
    fn check_dir(&self) -> Result<(), String> {
        for p in [Some(self.dir.as_path()), self.dir.parent()].into_iter().flatten() {
            if is_link(p) {
                return Err(format!("{} is a link or junction", p.display()));
            }
        }
        Ok(())
    }
}

impl MarkerStore for FileMarkers {
    fn lock(&self, serial: &str) -> Result<Option<LockHandle>, String> {
        std::fs::create_dir_all(&self.dir).map_err(|e| format!("{}: {e}", self.dir.display()))?;
        self.check_dir()?;
        let path = self.dir.join(format!("{}.lock", hex(&norm_serial(serial))));
        if is_link(&path) {
            return Err(format!("{} is a link", path.display()));
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // Share mode 0: nobody else can open the file while this handle lives; the system closes it if we die.
            match std::fs::OpenOptions::new().write(true).create(true).truncate(false).share_mode(0).open(&path) {
                Ok(f) => Ok(Some(Box::new(f))),
                Err(e) if e.raw_os_error() == Some(32) => Ok(None), // ERROR_SHARING_VIOLATION
                Err(e) => Err(format!("{}: {e}", path.display())),
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            let f = std::fs::OpenOptions::new().write(true).create(true).truncate(false).open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            // flock belongs to the open file description, so a second open in this process conflicts too.
            if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                Ok(Some(Box::new(f)))
            } else if std::io::Error::last_os_error().kind() == std::io::ErrorKind::WouldBlock {
                Ok(None)
            } else {
                Err(format!("{}: {}", path.display(), std::io::Error::last_os_error()))
            }
        }
    }
    fn put(&self, m: &Marker) -> Result<(), String> {
        use std::io::Write;
        std::fs::create_dir_all(&self.dir).map_err(|e| format!("{}: {e}", self.dir.display()))?;
        self.check_dir()?;
        let path = self.file(&m.serial);
        // A name nobody can have planted, created only if it does not exist (never opened through a link), then renamed
        // over the marker (a rename replaces a link at the target, it does not follow it).
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let tmp = self.dir.join(format!("{}.{}.{}.tmp", hex(&norm_serial(&m.serial)), std::process::id(), SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        let body = serde_json::to_vec(m).map_err(|e| e.to_string())?;
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
        f.write_all(&body).and_then(|()| f.sync_all()).map_err(|e| format!("{}: {e}", tmp.display()))?;
        drop(f);
        std::fs::rename(&tmp, &path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("{}: {e}", path.display())
        })?;
        // On Unix a rename is durable only once the folder's entry is on disk, so the folder is synced before the hold counts as
        // recorded. A failed sync is an error: nothing is sent, and the marker that is there refuses the disk (fail closed).
        #[cfg(unix)]
        std::fs::File::open(&self.dir).and_then(|d| d.sync_all()).map_err(|e| format!("{}: could not sync the marker folder after the rename: {e}", self.dir.display()))?;
        Ok(())
    }
    fn create(&self, m: &Marker) -> Result<(), String> {
        use std::io::Write;
        std::fs::create_dir_all(&self.dir).map_err(|e| format!("{}: {e}", self.dir.display()))?;
        self.check_dir()?;
        if self.get(&m.serial)?.is_some() {
            return Err(format!("a marker is already recorded for the disk with serial {}; it is not overwritten", m.serial));
        }
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let tmp = self.dir.join(format!("{}.{}.{}.tmp", hex(&norm_serial(&m.serial)), std::process::id(), SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        let body = serde_json::to_vec(m).map_err(|e| e.to_string())?;
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
        f.write_all(&body).and_then(|()| f.sync_all()).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("{}: {e}", tmp.display())
        })?;
        drop(f);
        // A hard link to a name that exists fails: the marker is never replaced.
        let path = self.file(&m.serial);
        let linked = std::fs::hard_link(&tmp, &path);
        let _ = std::fs::remove_file(&tmp);
        linked.map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                format!("a marker is already recorded for the disk with serial {}; it is not overwritten", m.serial)
            } else {
                format!("{}: {e}", path.display())
            }
        })?;
        #[cfg(unix)]
        std::fs::File::open(&self.dir).and_then(|d| d.sync_all()).map_err(|e| format!("{}: could not sync the marker folder after the create: {e}", self.dir.display()))?;
        Ok(())
    }
    fn get(&self, serial: &str) -> Result<Option<Marker>, String> {
        Ok(self.locate(serial)?.map(|(_, m)| m))
    }
    fn remove(&self, serial: &str) -> Result<(), String> {
        self.check_dir()?;
        // The `.lock` file is never deleted: unlinking a file another process holds a flock on would let a third process
        // create and lock a new file of the same name, and both would think they hold the disk. It is an empty file.
        let mut removed_any = false;
        for path in self.paths_for(serial)? {
            match std::fs::remove_file(&path) {
                Ok(()) => removed_any = true,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("{}: {e}", path.display())),
            }
        }
        // The unlink is made durable: a removed marker must not come back after a crash and refuse the disk again. The marker is
        // gone already, so a failed sync is a warning, not a refusal.
        sync_folder_after_unlink(&self.dir, removed_any);
        Ok(())
    }
    fn all(&self) -> Result<Vec<Marker>, String> {
        let rd = match std::fs::read_dir(&self.dir) {
            Ok(r) => r,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(format!("{}: {e}", self.dir.display())),
        };
        let mut out = Vec::new();
        for ent in rd.flatten() {
            let p = ent.path();
            if p.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Some(serial) = p.file_stem().and_then(|s| s.to_str()).and_then(unhex) else { continue };
            let m = std::fs::read(&p).ok().and_then(|b| serde_json::from_slice::<Marker>(&b).ok()).filter(|m| norm_serial(&m.serial) == norm_serial(&serial));
            out.push(m.unwrap_or(Marker { sanitize: None, want: None, hold: Some("unknown".into()), serial, model: String::new(), pid: 0, started_ms: 0, boot_ms: 0, tick_ms: 0, disk_number: 0, serial_hash: String::new(), nsid: None, boot_id: String::new(), proc_start: 0 }));
        }
        Ok(out)
    }
}

/// `%ProgramData%\MapIO\offline-markers`, found through the shell and writable by Administrators and SYSTEM only. The
/// markers drive what an elevated MapIO tells the user about a disk (and what it refuses to run on), so a folder a normal process of the same user
/// can write (like the app's local data folder) would let that process aim it. The app and the command-line runner share it.
///
/// With `create` false nothing is created: `Ok(None)` when the folder is not there (no run ever kept a marker).
#[cfg(windows)]
fn secure_marker_dir(create: bool) -> Result<Option<PathBuf>, String> {
    use crate::admin_dir::{ensure_admin_only_dir, is_elevated, known_program_data, verify_program_data_root};
    // Before anything is created: an unelevated process would make `ProgramData\\MapIO` owned by the user, and then no
    // later (elevated) run could use or fix it. Raw writes need Administrator anyway.
    refuse_unelevated(create, is_elevated())?;
    let pd = PathBuf::from(known_program_data()?);
    verify_program_data_root(&pd)?;
    let base = pd.join("MapIO");
    let dir = base.join("offline-markers");
    if !create {
        match std::fs::symlink_metadata(&dir) {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("{}: {e}", dir.display())), // access denied is not "no markers"
        }
    }
    ensure_admin_only_dir(&base)?;
    ensure_admin_only_dir(&dir)?;
    Ok(Some(dir))
}

/// Creating the marker folder needs an elevated process (looking at an existing one does not).
#[cfg(any(windows, test))]
fn refuse_unelevated(create: bool, elevated: bool) -> Result<(), String> {
    if create && !elevated {
        return Err("MapIO is not running as Administrator, so the offline marker folder cannot be made safely; nothing was created".into());
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub struct Timing {
    pub tries: u32,
    pub delay: Duration,
}

impl Timing {
    pub const DEFAULT: Timing = Timing { tries: 4, delay: Duration::from_millis(250) };
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// What the disk was when a restore began.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Was {
    /// Still offline: held to the end, and online now.
    Offline,
    /// Already online: something else put it online (or nothing was done).
    Online,
    /// Not present any more (unplugged); the attribute is not persistent, so nothing is left to undo.
    Gone,
    /// The disk with this serial is now at a different disk number than where this run held it offline (replugged): NOT
    /// touched, because it cannot be shown to still be this run's hold. It may still be offline.
    Moved,
}

/// Bring the disk with this serial online, however often it takes, but only at `expect_disk`, the number it was held offline
/// at: found anywhere else it is left alone (`Was::Moved`). What is returned is what the try that ended it saw: `Offline`
/// only when that very try sent the online request and saw the disk online afterwards, `Moved`/`Gone`/`Online` when a later
/// try found the disk elsewhere, missing or already online (an earlier try that saw it offline does not count).
fn bring_online(backend: &dyn DiskBackend, serial: &str, expect_disk: u32, timing: Timing) -> Result<Was, String> {
    let mut last = String::new();
    for i in 0..timing.tries.max(1) {
        if i > 0 {
            std::thread::sleep(timing.delay);
        }
        let step = (|| -> Result<Was, String> {
            let Some(n) = backend.find(serial, false)? else { return Ok(Was::Gone) };
            if n != expect_disk {
                return Ok(Was::Moved);
            }
            if !backend.is_offline(n, serial)? {
                return Ok(Was::Online);
            }
            backend.set_offline(n, serial, false)?;
            if backend.is_offline(n, serial)? {
                return Err("it still reports offline after the online request".into());
            }
            Ok(Was::Offline)
        })();
        match step {
            Ok(was) => return Ok(was),
            Err(e) => last = e,
        }
    }
    Err(last)
}

struct Shared {
    backend: Arc<dyn DiskBackend>,
    store: Arc<dyn MarkerStore>,
    serial: String,
    model: String,
    serial_hash: String,
    /// The disk number this run held it offline at (a restore never touches the serial found at another number).
    disk: u32,
    /// This guard took the disk offline and must put it back. False for a disk the user had offline already: the guard only
    /// keeps the per-serial lock for the run and restores nothing.
    owns: bool,
    timing: Timing,
    /// The outcome once the restore ran: `Ok(how the disk was when it began)` or the failure message (never retried).
    done: Mutex<Option<Result<Was, String>>>,
    /// The run that holds the disk has stopped (workers gone): only then may exit or Ctrl+C bring the disk online.
    run_over: std::sync::atomic::AtomicBool,
    /// Why this disk is kept offline instead of restored (set when a Format may have reached the drive, and at the run's end); exit and
    /// a panic report this reason, never a guess.
    hold: Mutex<Option<HoldReason>>,
    /// The LBA format the hold's Format was asked for; written to the marker with the hold.
    want: Mutex<Option<Want>>,
    sanitize: Mutex<Option<crate::purge::sanitize::Armed>>,
    /// MapIO's own check (rescan, serial, sector size) passed: the format hold no longer forbids setting the disk online.
    verified: std::sync::atomic::AtomicBool,
    /// The per-serial lock: held as long as this disk is held offline (and a marker exists).
    _lock: LockHandle,
}

impl Shared {
    /// Record (and persist in the marker) why this disk must not be restored; a restart then reports the same reason. A format
    /// hold that cannot be persisted is an error: the caller must not send the Format. A worker/panic hold keeps a format hold
    /// that is already there (the disk is both).
    fn set_hold(&self, r: Option<HoldReason>) -> Result<(), String> {
        {
            let mut h = lock(&self.hold);
            let cur = *h;
            *h = match (cur, r) {
                (Some(c), Some(HoldReason::Workers | HoldReason::Panicked)) if c.is_format() => Some(HoldReason::FormatWithWorkers),
                (Some(c), Some(HoldReason::Workers | HoldReason::Panicked)) if c.is_sanitize() => Some(HoldReason::SanitizeWithWorkers),
                (_, r) => r,
            };
        }
        let cur = *lock(&self.hold);
        let want_format = cur.is_some_and(|r| r.is_media());
        if !want_format {
            *lock(&self.want) = None;
            *lock(&self.sanitize) = None;
        }
        if !self.owns {
            return Ok(()); // the user's own offline: no marker of ours
        }
        let kind = if cur.is_some_and(|r| r.is_sanitize()) { "sanitize" } else { "format" };
        match self.store.get(&self.serial) {
            Ok(Some(mut m)) => {
                let new = if want_format { Some(kind.to_string()) } else if r.is_none() { None } else { m.hold.clone() };
                let new_want = if want_format { lock(&self.want).clone() } else if r.is_none() { None } else { m.want.clone() };
                let new_sanitize = if want_format { *lock(&self.sanitize) } else if r.is_none() { None } else { m.sanitize };
                if m.hold != new || m.want != new_want || m.sanitize != new_sanitize {
                    m.sanitize = new_sanitize;
                    m.hold = new;
                    m.want = new_want;
                    self.store.put(&m).map_err(|e| format!("the offline marker could not be updated ({e})"))?;
                }
                Ok(())
            }
            Ok(None) if !want_format => Ok(()),
            Ok(None) => Err("the offline marker for this disk is missing".into()),
            Err(e) if !want_format => {
                let _ = e;
                Ok(())
            }
            Err(e) => Err(format!("the offline marker could not be read ({e})")),
        }
    }
    /// A Format may have changed this disk and MapIO's check has not cleared it.
    fn format_hold(&self) -> bool {
        lock(&self.hold).is_some_and(|r| r.is_media())
    }
    /// The closing instruction that fits what may have happened to the drive.
    fn advice(&self) -> &'static str {
        match *lock(&self.hold) {
            Some(r) if r.is_sanitize() => sanitize_advice(),
            Some(r) if r.is_format() => online_advice(true),
            _ => online_advice(false),
        }
    }
}

/// Every guard that is live, so exit and Ctrl+C can say which disks are left offline; the restore failures nobody was around
/// to see; and the notices for the user.
pub struct Registry {
    active: Mutex<Vec<Arc<Shared>>>,
    failures: Mutex<Vec<String>>,
    /// What the user should be told (shown by the UI and the CLI), newest last.
    notices: Mutex<Vec<Notice>>,
    /// When each serial's disk was last looked at for `refresh` (a look is device IOCTLs on every disk).
    last_look: Mutex<BTreeMap<String, std::time::Instant>>,
    /// Serials being looked at right now: a look that hangs (device IOCTLs have no timeout) must not pile up threads.
    in_flight: Mutex<BTreeSet<String>>,
    /// Least time between two looks at the same serial.
    refresh_every_ms: std::sync::atomic::AtomicU64,
}

impl Registry {
    pub const fn new() -> Self {
        Registry { active: Mutex::new(Vec::new()), failures: Mutex::new(Vec::new()), notices: Mutex::new(Vec::new()), last_look: Mutex::new(BTreeMap::new()), in_flight: Mutex::new(BTreeSet::new()), refresh_every_ms: std::sync::atomic::AtomicU64::new(30_000) }
    }
    /// Guards whose run is going or whose restore has not run; a guard kept offline for a stated reason is not waited for.
    pub fn active_count(&self) -> usize {
        lock(&self.active).iter().filter(|s| lock(&s.hold).is_none()).count()
    }
    /// A run still holds this disk. A disk held after a Format whose run is over is not "running": it waits for MapIO's check.
    pub fn holds(&self, serial: &str) -> bool {
        let s = norm_serial(serial);
        lock(&self.active).iter().any(|a| a.serial == s && !(lock(&a.hold).is_some() && a.run_over.load(std::sync::atomic::Ordering::Acquire)))
    }
    /// This process holds the disk after a Format/Sanitize, its run is over, and only MapIO's check may bring it online.
    pub fn awaiting_check(&self, serial: &str) -> bool {
        let s = norm_serial(serial);
        lock(&self.active).iter().any(|a| a.serial == s && lock(&a.hold).is_some_and(|r| r.is_media()) && a.run_over.load(std::sync::atomic::Ordering::Acquire))
    }
    pub fn notices(&self) -> Vec<Notice> {
        lock(&self.notices).clone()
    }
    pub fn push_notice(&self, n: Notice) {
        lock(&self.notices).push(n);
    }
    /// The disk with this hash is back to normal: its open warnings are resolved (and dated now).
    fn resolve_notices(&self, serial: &str, serial_hash: &str) {
        for n in lock(&self.notices).iter_mut().filter(|n| !n.resolved && ((!n.serial.is_empty() && n.serial == serial) || (n.serial.is_empty() && !serial_hash.is_empty() && n.serial_hash == serial_hash))) {
            n.resolved = true;
            n.at_ms = now_ms();
        }
    }
    pub fn set_refresh_every(&self, d: Duration) {
        self.refresh_every_ms.store(d.as_millis() as u64, std::sync::atomic::Ordering::Relaxed);
    }
    /// Look at the disks with an open warning: one found online (or gone) is fine now, so its warning resolves. Looks only.
    /// Each serial once however many warnings name it, and not more often than `refresh_every` (default 30 s): a look asks every
    /// disk (device IOCTLs, no timeout), and the UI asks every few seconds.
    pub fn refresh(&self, backend: &dyn DiskBackend) {
        let every = Duration::from_millis(self.refresh_every_ms.load(std::sync::atomic::Ordering::Relaxed));
        let serials: BTreeSet<String> = lock(&self.notices).iter().filter(|n| !n.resolved && !n.serial.is_empty() && !n.format_hold).map(|n| n.serial.clone()).collect();
        for sr in serials {
            {
                let mut seen = lock(&self.last_look);
                if seen.get(&sr).is_some_and(|t| t.elapsed() < every) {
                    continue;
                }
                seen.insert(sr.clone(), std::time::Instant::now());
            }
            if !lock(&self.in_flight).insert(sr.clone()) {
                continue; // another thread is still looking at this one
            }
            struct Looking<'a>(&'a Mutex<BTreeSet<String>>, String);
            impl Drop for Looking<'_> {
                fn drop(&mut self) {
                    lock(self.0).remove(&self.1);
                }
            }
            let _looking = Looking(&self.in_flight, sr.clone());
            let state = backend.find(&sr, false).and_then(|n| match n {
                None => Ok(Was::Gone),
                Some(n) => backend.is_offline(n, &sr).map(|o| if o { Was::Offline } else { Was::Online }),
            });
            if matches!(state, Ok(Was::Online) | Ok(Was::Gone)) {
                self.resolve_notices(&sr, "");
            }
        }
    }
    /// An open warning for a disk that may still be offline (the guard's own disk after a failed or refused restore, a panic,
    /// unproven workers). Resolved later by `refresh` when the disk is seen online. It was just looked at: no look for a while.
    fn push_open_notice(&self, s: &Shared, text: &str) {
        lock(&self.last_look).insert(s.serial.clone(), std::time::Instant::now());
        self.push_notice(Notice { level: "warn", text: format!("{} {}", label_of(&s.model, &s.serial), text), serial_hash: s.serial_hash.clone(), resolved: false, at_ms: now_ms(), serial: s.serial.clone(), format_hold: s.format_hold() });
    }
    /// Restore failures since the last call (the disk is still offline; its marker is kept).
    pub fn take_failures(&self) -> Vec<String> {
        std::mem::take(&mut *lock(&self.failures))
    }
    fn add(&self, s: Arc<Shared>) {
        lock(&self.active).push(s);
    }
    fn restore_one(&self, s: &Arc<Shared>) -> Result<Was, String> {
        self.restore_with(s, true)
    }
    /// `blocking` false (exit, Ctrl+C): never wait behind a restore that is already running; say so instead, so the bounded
    /// drain stays bounded.
    fn restore_with(&self, s: &Arc<Shared>, blocking: bool) -> Result<Was, String> {
        let mut done = if blocking {
            lock(&s.done)
        } else {
            match s.done.try_lock() {
                Ok(g) => g,
                Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner(),
                Err(std::sync::TryLockError::WouldBlock) => return Err(format!("A restore of the disk with serial {} is already in progress; MapIO is not waiting for it.", s.serial)),
            }
        };
        if let Some(r) = done.clone() {
            return r;
        }
        // The one gate every restore passes: a hold is lifted only by MapIO's own check (format hold + verified), never by a caller.
        if let Some(r) = *lock(&s.hold) {
            if !(r.is_format() && s.verified.load(std::sync::atomic::Ordering::Acquire)) {
                return Err(hold_message(&s.serial, r));
            }
        }
        if !s.owns {
            // The user's own offline: nothing was taken, nothing is put back.
            *done = Some(Ok(Was::Offline));
            return Ok(Was::Offline);
        }
        match bring_online(s.backend.as_ref(), &s.serial, s.disk, s.timing) {
            Ok(Was::Moved) => {
                // Not this run's hold any more as far as MapIO can show: leave the disk exactly as it is, keep the marker, say so.
                *done = Some(Ok(Was::Moved));
                drop(done);
                let advice = if s.format_hold() { s.advice().to_string() } else { "If it is, set it online in Disk Management or restart Windows (the offline is not persistent).".to_string() };
                self.push_open_notice(s, &format!("was not brought back online: the disk with this serial is now at a different disk number than where this run held it offline, so MapIO cannot show that the offline is still its own hold. It may still be offline. {advice}"));
                lock(&self.active).retain(|a| !Arc::ptr_eq(a, s));
                Ok(Was::Moved)
            }
            Ok(Was::Gone) if s.format_hold() => {
                // The disk is not there to be checked: the marker stays so the next start (or the check) reports the unverified Format.
                *done = Some(Ok(Was::Gone));
                drop(done);
                self.push_open_notice(s, &format!("is not present, and a secure erase or Sanitize may have changed it. {}", s.advice()));
                lock(&self.active).retain(|a| !Arc::ptr_eq(a, s));
                Ok(Was::Gone)
            }
            Ok(was) => {
                if let Err(e) = s.store.remove(&s.serial) {
                    // The disk is online, so a leftover marker only makes the next start look once and delete it.
                    lock(&self.failures).push(format!("offline marker for {} not removed: {e}", s.serial));
                }
                *done = Some(Ok(was));
                drop(done);
                self.resolve_notices(&s.serial, &s.serial_hash);
                lock(&self.active).retain(|a| !Arc::ptr_eq(a, s));
                Ok(was)
            }
            Err(e) => {
                // Not retried at exit or anywhere: by then the user may have onlined it and offlined it again for something
                // else. The marker stays, the lock is released with this entry, and an open warning (resolved by looking
                // again) tells the user.
                let advice = s.advice();
                let msg = format!("The disk with serial {} is still held offline: it could not be brought back online ({e}). {advice}", s.serial);
                *done = Some(Err(msg.clone()));
                drop(done);
                self.push_open_notice(s, &format!("could not be brought back online ({e}). {advice}"));
                lock(&self.active).retain(|a| !Arc::ptr_eq(a, s));
                Err(msg)
            }
        }
    }
    /// Restore the guards whose run has stopped and whose restore has not run yet. A guard whose run is still going is NOT brought online: its workers may still be writing, and Windows could mount a volume if what
    /// they write looks like a partition table. Such a disk stays offline with its marker; the returned lines say so.
    pub fn restore_all(&self) -> Vec<String> {
        let all: Vec<_> = lock(&self.active).clone();
        let mut out = Vec::new();
        for s in all {
            if let Some(r) = *lock(&s.hold) {
                // Held for a stated reason: report that reason, never "its run had not stopped yet".
                let r = if r == HoldReason::FormatChanged { HoldReason::FormatUnverified } else { r };
                out.push(hold_message(&s.serial, r));
            } else if !s.run_over.load(std::sync::atomic::Ordering::Acquire) {
                out.push(format!("The disk with serial {} is left offline: its run had not stopped yet, so its writes may still be in flight. Set it online in Disk Management or restart Windows (the offline is not persistent).", s.serial));
            } else if let Err(e) = self.restore_with(&s, false) {
                out.push(e);
            }
        }
        out
    }
    /// A disk held offline after a sector-size change: run `verify` (rescan, serial, new sector size) and only when it passes bring the
    /// disk online. A failed check leaves it offline with its marker and returns the reason.
    pub fn bring_online_verified(&self, serial: &str, verify: impl FnOnce() -> Result<(), String>) -> Result<Was, String> {
        let want = norm_serial(serial);
        let s = lock(&self.active).iter().find(|s| s.serial == want).cloned().ok_or_else(|| format!("no held disk with serial {want}"))?;
        // Only a Format whose new size is waiting for the check (or one whose last check failed), with the run stopped and no worker
        // flag, may be brought online by the check.
        if !matches!(*lock(&s.hold), Some(HoldReason::FormatChanged | HoldReason::FormatUnverified | HoldReason::SanitizeUnverified)) {
            return Err(format!("The disk with serial {want} is not waiting for MapIO's check (its hold is not a secure erase or Sanitize with no worker flag); it stays offline."));
        }
        if !s.run_over.load(std::sync::atomic::Ordering::Acquire) {
            return Err(format!("The run holding the disk with serial {want} has not stopped; MapIO's check does not run and the disk stays offline."));
        }
        if let Err(why) = verify() {
            let e = verify_failed_message(&s.serial, &why);
            let _ = s.set_hold(Some(HoldReason::FormatUnverified));
            self.push_open_notice(&s, &e);
            return Err(e);
        }
        // The check passed. The hold stays until the disk is online (a failed restore still says: retry MapIO's check, never Disk Management).
        s.verified.store(true, std::sync::atomic::Ordering::Release);
        let r = self.restore_one(&s);
        // The hold ends only when the disk is online and its marker is gone; Moved and Gone leave it (and the marker) as they were.
        if matches!(r, Ok(Was::Offline | Was::Online)) {
            let _ = s.set_hold(None);
        }
        r
    }

    /// Give a stopping run `grace` to end and restore its own disk (the normal path), then do what `restore_all` does. A
    /// disk whose run is still going stays offline; one whose restore already failed is NOT tried again.
    pub fn restore_all_after(&self, grace: Duration) -> Vec<String> {
        let t0 = std::time::Instant::now();
        while self.active_count() > 0 && t0.elapsed() < grace {
            std::thread::sleep(Duration::from_millis(50));
        }
        self.restore_all()
    }
}

impl Default for Registry {
    fn default() -> Self {
        Self::new()
    }
}

/// Why a run leaves a disk offline instead of restoring it: each reason has its own text, so the user is never told to set a
/// disk online whose sector size changed or is unverified.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HoldReason {
    /// A worker's I/O could not be confirmed finished.
    Workers,
    /// A Format may have reached the drive and its state is not verified.
    FormatUnverified,
    /// The Format changed the sector size; the app verifies and brings the disk online itself.
    FormatChanged,
    /// The run panicked while workers may still be writing.
    Panicked,
    /// A Format may have reached the drive (not verified) and a worker's I/O could not be confirmed finished either.
    FormatWithWorkers,
    /// A Sanitize may have run (not verified).
    SanitizeUnverified,
    /// A Sanitize may have run and a worker's I/O could not be confirmed finished.
    SanitizeWithWorkers,
}

impl HoldReason {
    /// The sector size may have changed and is not verified: nobody is to set the disk online.
    pub fn is_format(self) -> bool {
        matches!(self, HoldReason::FormatUnverified | HoldReason::FormatChanged | HoldReason::FormatWithWorkers)
    }
    /// A Sanitize may have run.
    pub fn is_sanitize(self) -> bool {
        matches!(self, HoldReason::SanitizeUnverified | HoldReason::SanitizeWithWorkers)
    }
    /// The drive's content or layout may have been changed by a command MapIO sent: only MapIO's check clears it.
    pub fn is_media(self) -> bool {
        self.is_format() || self.is_sanitize()
    }
}

/// The closing instruction after a Sanitize that may have run and was not verified.
pub fn sanitize_advice() -> &'static str {
    "Do not set this disk online yourself: a Sanitize may have run and the drive's state was not verified. Run MapIO's check: the Verify and bring online button in MapIO's Drives view (or `mapio-bench format-check`) (MapIO's check is required)."
}

/// The closing instruction of an operator text: set the disk online only when no Format may have changed it unverified.
pub fn online_advice(format_hold: bool) -> &'static str {
    if format_hold {
        "Do not set this disk online yourself: a secure erase may have changed its sector size. Retry MapIO's verify-and-bring-online: the Verify and bring online button in MapIO's Drives view (or `mapio-bench format-check`) (MapIO's check is required)."
    } else {
        "Set it online in Disk Management or with `Set-Disk -IsOffline $false`, or restart Windows (the offline is not persistent)."
    }
}

pub fn hold_message(serial: &str, reason: HoldReason) -> String {
    match reason {
        HoldReason::Workers => format!("The disk with serial {serial} is left offline: a benchmark worker's I/O could not be confirmed finished, so it may still be writing. Set it online in Disk Management or restart Windows (the offline is not persistent)."),
        HoldReason::Panicked => format!("The disk with serial {serial} is left offline: the run panicked while workers may still be writing. Set it online in Disk Management or restart Windows (the offline is not persistent)."),
        HoldReason::FormatUnverified => format!("The disk with serial {serial} is left offline: a secure erase may have changed its sector size and MapIO did not verify it. Do not set this disk online until its sector size and layout have been checked."),
        HoldReason::SanitizeUnverified => format!("The disk with serial {serial} is left offline: a Sanitize may have run and MapIO did not verify the drive's state. Do not set this disk online until MapIO's check (the Verify and bring online button in MapIO's Drives view (or `mapio-bench format-check`)) has passed."),
        HoldReason::SanitizeWithWorkers => format!("The disk with serial {serial} is left offline: a Sanitize may have run and MapIO did not verify the drive's state, and a benchmark worker's I/O could not be confirmed finished, so it may still be writing. Do not set this disk online until MapIO's check (the Verify and bring online button in MapIO's Drives view (or `mapio-bench format-check`)) has passed."),
        HoldReason::FormatWithWorkers => format!("The disk with serial {serial} is left offline: a secure erase may have changed its sector size and MapIO did not verify it, and a benchmark worker's I/O could not be confirmed finished, so it may still be writing. Do not set this disk online until its sector size and layout have been checked."),
        HoldReason::FormatChanged => format!("The disk with serial {serial} is left offline: its sector size changed. MapIO checks it (rescan, serial, sector size) before bringing it back; do not set it online yourself."),
    }
}

/// The disk stays offline because MapIO's own check after a sector-size change failed: say why.
pub fn verify_failed_message(serial: &str, why: &str) -> String {
    format!("The disk with serial {serial} is left offline: its sector size changed and MapIO's check before bringing it online failed ({why}). Do not set this disk online until it has been checked.")
}

/// Holds one disk offline; dropping it brings the disk back online, except after a panic (workers may still be writing: it
/// stays offline with its marker and a notice).
pub struct OfflineGuard {
    shared: Arc<Shared>,
    reg: Arc<Registry>,
    /// `finish` already restored (and reported); the drop must not retry and report again.
    finished: bool,
}

impl OfflineGuard {
    /// Sets the disk with `serial` offline, or refuses. A disk that was already offline (the user's own choice, no marker)
    /// is not changed and never will be: the guard then only holds the per-serial lock (`owns()` is false). A marker on an
    /// offline disk is a refusal.
    #[allow(clippy::too_many_arguments)] // each argument is a separate input; a parameter struct would be a design change
    pub fn take_offline(reg: &Arc<Registry>, backend: Arc<dyn DiskBackend>, store: Arc<dyn MarkerStore>, serial: &str, disk_number: u32, model: &str, serial_hash: &str, boot: Boot, timing: Timing) -> Result<Option<OfflineGuard>, String> {
        let serial = norm_serial(serial);
        let refuse = |why: String| format!("Refused: {why}; raw writes were not started.");
        if serial.is_empty() {
            return Err(refuse("the target has no serial, so it cannot be tracked while offline".into()));
        }
        // First of all: one holder per disk. A live run in another process (or a recovery working on this disk) keeps
        // the lock, so its marker is never taken over and its disk never touched.
        let lock = store
            .lock(&serial)
            .map_err(|e| refuse(format!("could not take the offline lock ({e})")))?
            .ok_or_else(|| refuse(format!("another MapIO run or recovery (or another program with its lock file open) already holds the disk with serial {serial}")))?;
        // The disk the user confirmed, by number as checked a moment ago and by serial: both must agree, and every disk
        // must have been inspectable, or the number could be a different disk by now.
        let disk = backend
            .find(&serial, true)
            .map_err(|e| refuse(format!("could not find the disk with serial {serial} ({e})")))?
            .ok_or_else(|| refuse(format!("no disk with serial {serial} was found")))?;
        if disk != disk_number {
            return Err(refuse(format!("the disk with serial {serial} is now PhysicalDrive{disk}, not the PhysicalDrive{disk_number} that was checked")));
        }
        let was_offline = backend.is_offline(disk, &serial).map_err(|e| refuse(format!("could not read the offline state of the disk ({e})")))?;
        let existing = store.get(&serial).map_err(|e| refuse(format!("could not read the offline marker folder ({e})")))?;
        // A marker from an earlier boot says nothing: the offline state ended at that reboot. Any other marker on a disk that is
        // offline is never adopted (it may or may not be this hold): refuse and point at Disk Management. On an online disk
        // a marker protects nothing and is cleared.
        match existing {
            None => {}
            Some(m) if m.hold.is_some() => {
                // After a reboot, offline or online: the Format state is still unverified. Only MapIO's check clears it.
                return Err(refuse(format!("MapIO left a marker for this disk after a {}: state unverified; run MapIO's check (the Verify and bring online button in MapIO's Drives view (or `mapio-bench format-check`)) before any purge or raw run. {} The marker is kept", match m.hold.as_deref() { Some("sanitize") => "Sanitize", Some("format") => "secure erase", _ => "secure erase or Sanitize (the marker cannot be read)" }, if m.hold.as_deref() == Some("sanitize") { sanitize_advice() } else { online_advice(true) })));
            }
            Some(m) if earlier_boot(&m, boot) => {
                let _ = store.remove(&serial);
            }
            Some(_) if was_offline => {
                return Err(refuse("MapIO left a marker for this disk and the disk is offline now; MapIO does not guess whether that offline is still its own. If it was MapIO that took it offline, set it online in Disk Management or restart Windows (the offline is not persistent); the marker is kept".into()));
            }
            Some(_) => {
                let _ = store.remove(&serial);
            }
        }
        if was_offline {
            // The user's own offline (or one that is not MapIO's to touch): nothing to change and nothing to restore, but the
            // per-serial lock stays held for the run, so two runs cannot raw-write the same disk at once.
            let shared = Arc::new(Shared { sanitize: Mutex::new(None), want: Mutex::new(None), backend: backend.clone(), store, serial: serial.clone(), model: model.to_string(), serial_hash: serial_hash.to_string(), disk, owns: false, timing, done: Mutex::new(None), run_over: std::sync::atomic::AtomicBool::new(false), hold: Mutex::new(None), verified: std::sync::atomic::AtomicBool::new(false), _lock: lock });
            return Ok(Some(OfflineGuard { shared, reg: reg.clone(), finished: false }));
        }
        let marker = Marker { sanitize: None, want: None, hold: None, serial: serial.clone(), model: model.to_string(), pid: std::process::id(), started_ms: now_ms(), boot_ms: boot.wall_ms, tick_ms: boot.tick_ms, disk_number: disk, serial_hash: serial_hash.to_string(), nsid: None, boot_id: String::new(), proc_start: 0 };
        store.put(&marker).map_err(|e| refuse(format!("could not record the offline state first ({e}); the disk was not changed")))?;
        let shared = Arc::new(Shared { sanitize: Mutex::new(None), want: Mutex::new(None), backend: backend.clone(), store, serial: serial.clone(), model: model.to_string(), serial_hash: serial_hash.to_string(), disk, owns: true, timing, done: Mutex::new(None), run_over: std::sync::atomic::AtomicBool::new(false), hold: Mutex::new(None), verified: std::sync::atomic::AtomicBool::new(false), _lock: lock });
        if !was_offline {
            let set = backend.set_offline(disk, &serial, true);
            let now = backend.is_offline(disk, &serial);
            if set.is_err() || !matches!(now, Ok(true)) {
                let why = match (&set, &now) {
                    (Err(e), _) => format!("the offline request failed: {e}"),
                    (_, Err(e)) => format!("the offline state could not be confirmed: {e}"),
                    _ => "the disk did not report offline after the request".to_string(),
                };
                return Err(match reg.restore_one(&shared) {
                    Ok(Was::Moved) => refuse(format!("PhysicalDrive{disk} could not be set offline ({why}); the disk with this serial was then found at another disk number and was left alone, so it may be offline: check Disk Management")),
                    Ok(_) => refuse(format!("PhysicalDrive{disk} could not be set offline ({why}); it is online as before")),
                    Err(e) => {
                        // The failed restore already left an open warning; nothing is kept registered to retry later.
                        refuse(format!("PhysicalDrive{disk} could not be set offline ({why}), and bringing it back failed: {e}"))
                    }
                });
            }
        }
        reg.add(shared.clone());
        Ok(Some(OfflineGuard { shared, reg: reg.clone(), finished: false }))
    }

    /// This guard took the disk offline (false: it was offline already and the guard only holds the lock).
    pub fn owns(&self) -> bool {
        self.shared.owns
    }

    /// Bring the disk back online now (the guard's drop does the same and is a no-op afterwards). `Was::Offline`: it was
    /// still offline when this began and is online now; `Online`/`Gone`: the hold was lost before the end; `Moved`: the
    /// serial is at another disk number, so nothing was touched.
    pub fn restore(&self) -> Result<Was, String> {
        // restore_with refuses while a hold is set (a Format that may have reached the drive, an unproven worker).
        self.shared.run_over.store(true, std::sync::atomic::Ordering::Release);
        self.reg.restore_one(&self.shared)
    }

    /// A live, unresolved warning for the UI and the CLI: this disk is still offline.
    fn push_left_offline(&self, text: &str) {
        self.reg.push_open_notice(&self.shared, text);
    }

    /// The run is over: restore now and hand the outcome to the caller, who shows it (a drop can only print). A failure is
    /// final for this guard (an open warning is left; nothing is retried at exit). With `workers_unproven` (a worker's
    /// completions could not be confirmed, so it may still be writing) nothing is restored: the disk stays offline with its
    /// marker, exactly as at exit, and the error says so.
    pub fn finish(self, workers_unproven: bool) -> Result<Was, String> {
        self.finish_with(workers_unproven.then_some(HoldReason::Workers))
    }

    /// `finish` with the reason the disk is kept: None restores; a reason leaves it offline with its marker and that reason's text.
    pub fn finish_with(mut self, hold: Option<HoldReason>) -> Result<Was, String> {
        self.finished = true;
        // The run has stopped (its caller is finishing it): only now may MapIO's own check bring the disk online.
        self.shared.run_over.store(true, std::sync::atomic::Ordering::Release);
        if !self.shared.owns {
            // A disk the user had offline stays theirs; but a Format that may have changed it needs a notice: it must not be set online unchecked.
            if let Some(r) = hold.filter(|r| r.is_media()) {
                let _ = self.shared.set_hold(Some(HoldReason::FormatUnverified));
                let what = if r.is_sanitize() { "a Sanitize may have run" } else if r == HoldReason::FormatChanged { "a secure erase changed its sector size" } else { "a secure erase may have changed its sector size" };
                let workers = if matches!(r, HoldReason::FormatWithWorkers | HoldReason::SanitizeWithWorkers) { " A benchmark worker's I/O could also not be confirmed finished, so it may still be writing." } else { "" };
                let e = format!("The disk with serial {} was offline before this run, and {what}; MapIO did not bring it online and did not verify it.{workers} {}", self.shared.serial, if r.is_sanitize() { sanitize_advice() } else { online_advice(true) });
                self.push_left_offline(&e);
                return Err(e);
            }
            return Ok(Was::Offline);
        }
        if let Some(r) = hold {
            let _ = self.shared.set_hold(Some(r));
            let e = hold_message(&self.shared.serial, r);
            // FormatChanged is followed by MapIO's own check: only a failed check raises the notice (bring_online_verified).
            if r != HoldReason::FormatChanged {
                self.push_left_offline(&e);
            }
            return Err(e);
        }
        self.restore()
    }

    /// The Windows in-send gate, run right before the Format round (after the check rounds). Reads only: the held disk number
    /// must still carry the serial (`find`, strict, so an uninspectable disk refuses), the disk must still be offline
    /// (`is_offline`), and the backend's `volumes_on_disk` must list none. Any other answer refuses; the caller adds that no
    /// Format was sent.
    fn pre_send_check(&self) -> Result<(), String> {
        let (disk, serial) = (self.shared.disk, self.shared.serial.as_str());
        match self.shared.backend.find(serial, true)? {
            Some(now) if now == disk => {}
            Some(now) => return Err(format!("Refused: serial {serial} is now on disk {now}, not the held disk {disk}.")),
            None => return Err(format!("Refused: no disk carries serial {serial} any more (the held disk was {disk}).")),
        }
        if !self.shared.backend.is_offline(disk, serial)? {
            return Err(format!("Refused: disk {disk} is no longer offline."));
        }
        let vols = self.shared.backend.volumes_on_disk(disk)?;
        if !vols.is_empty() {
            return Err(format!("Refused: disk {disk} has {} volume(s) now.", vols.len()));
        }
        Ok(())
    }

    /// Run the purge with the format hold set BEFORE it can send anything, so a Ctrl+C, a panic or a crash during the Format round
    /// shows the format text. `sent`: the error says a Format may have reached the drive; `size_changed`: the drive's size changed.
    pub fn with_format_hold<T, E>(&self, initial: HoldReason, want: Option<Want>, f: impl FnOnce(&super::format_hold::SendGate<'_>) -> Result<T, E>, sent: impl Fn(&E) -> bool, size_changed: impl Fn(&T) -> bool, fail: impl FnOnce(String) -> E) -> Result<T, E> {
        // Persisted first (with the format it asked for): when the hold cannot be recorded, the Format is not sent and the run fails.
        *lock(&self.shared.want) = want;
        if let Err(e) = self.shared.set_hold(Some(initial)) {
            let _ = self.shared.set_hold(None);
            return Err(fail(format!("The hold could not be recorded before the {} ({e}); nothing was sent.", if initial.is_sanitize() { "Sanitize" } else { "secure erase" })));
        }
        let gate = || self.pre_send_check();
        let r = f(&gate); // a panic in here leaves the hold set: the guard's drop reports the format state
        match &r {
            Ok(t) if size_changed(t) => {} // stays unverified until the caller's wait confirms the new size
            Err(e) if sent(e) => {}
            _ => {
                let _ = self.shared.set_hold(None);
            }
        }
        r
    }

    /// What tells the planned Sanitize from an older one. Written to the marker with the next hold, before the send.
    pub fn plan_sanitize(&self, armed: Option<crate::purge::sanitize::Armed>) {
        *lock(&self.shared.sanitize) = armed;
    }

    /// Record why the disk must not be restored (None: clear it). Exit and a panic then report this reason.
    pub fn note_hold(&self, reason: Option<HoldReason>) {
        let _ = self.shared.set_hold(reason);
    }
}

impl Drop for OfflineGuard {
    fn drop(&mut self) {
        if self.finished || !self.shared.owns {
            return;
        }
        if std::thread::panicking() {
            // The coordinator died: its workers may still be writing, so the disk is NOT brought online. It stays offline
            // with its marker (the registry keeps the lock) and an open warning.
            let reason = lock(&self.shared.hold).unwrap_or(HoldReason::Panicked);
            let e = hold_message(&self.shared.serial, reason);
            eprintln!("MapIO: {e}");
            self.push_left_offline(&e);
            lock(&self.reg.failures).push(e);
            return;
        }
        if let Err(e) = self.restore() {
            eprintln!("MapIO: {e}");
            lock(&self.reg.failures).push(e);
        }
    }
}

/// This boot: wall-clock start (now minus the tick counter) and the counter. All zero off Windows (nothing uses it there).
#[cfg(windows)]
pub fn boot_now() -> Boot {
    let tick = unsafe { windows::Win32::System::SystemInformation::GetTickCount64() };
    Boot { wall_ms: now_ms().saturating_sub(tick), tick_ms: tick }
}
#[cfg(not(windows))]
pub fn boot_now() -> Boot {
    Boot { wall_ms: 0, tick_ms: 0 }
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// What startup recovery found for one marker. It never brings a disk online.
#[derive(Debug, PartialEq, Eq)]
pub enum Recovered {
    /// The disk is online or gone: nothing to protect, the marker was removed.
    Cleared(String),
    /// A live run holds the lock (this process or another); left alone.
    InUse(String),
    /// Written in an earlier boot (the tick counter is lower now): the marker was removed and the disk NOT touched (it may
    /// be offline now because the user or a policy put it there).
    EarlierBoot(String),
    /// The disk is offline (or could not be read): left exactly as it is, marker kept, the user is told it may still be
    /// offline from a MapIO raw run.
    StillOffline(String),
    /// The marker says a Format may have changed this disk's sector size and it was not verified: kept, never removed here, whatever
    /// the disk looks like now (earlier boot, online, gone). Only MapIO's check clears it.
    FormatUnverified(String),
    /// The lock or the marker could not be read (an empty serial: the marker folder itself).
    Failed(String, String),
}

/// Startup: every marker left by a run that did not clean up. LOOKS ONLY. Per marker: the per-serial lock says whether a run
/// is still alive (taken here for the duration, so a run cannot start on that disk meanwhile); a marker from an earlier
/// boot is deleted; a disk that is online or gone has its marker cleared; a disk that is offline is left alone with its
/// marker, whatever the marker says, and reported.
pub fn recover_stale(reg: &Registry, store: &dyn MarkerStore, backend: &dyn DiskBackend, boot: Boot) -> Vec<Recovered> {
    let markers = match store.all() {
        Ok(m) => m,
        Err(e) => return vec![Recovered::Failed(String::new(), format!("marker folder unreadable: {e}"))],
    };
    let mut out = Vec::new();
    for m in markers {
        let serial = norm_serial(&m.serial);
        if reg.holds(&serial) {
            out.push(Recovered::InUse(serial));
            continue;
        }
        let _lock = match store.lock(&serial) {
            Ok(Some(l)) => l,
            Ok(None) => {
                out.push(Recovered::InUse(serial));
                continue;
            }
            Err(e) => {
                out.push(Recovered::Failed(serial, format!("lock: {e}")));
                continue;
            }
        };
        // The list was read before the lock: look again, the marker may have been dealt with in between.
        let m = match store.get(&serial) {
            Ok(Some(m)) => m,
            Ok(None) => continue,
            Err(_) => {
                // The marker cannot be read: the state of the drive is unknown, never cleared.
                out.push(Recovered::FormatUnverified(serial));
                continue;
            }
        };
        if m.hold.is_some() {
            out.push(Recovered::FormatUnverified(serial));
            continue;
        }
        if earlier_boot(&m, boot) {
            let _ = store.remove(&serial);
            out.push(Recovered::EarlierBoot(serial));
            continue;
        }
        let state = backend.find(&serial, false).and_then(|n| match n {
            None => Ok(Was::Gone),
            Some(n) => backend.is_offline(n, &serial).map(|o| if o { Was::Offline } else { Was::Online }),
        });
        match state {
            Ok(Was::Online) | Ok(Was::Gone) => {
                let _ = store.remove(&serial);
                out.push(Recovered::Cleared(serial));
            }
            Ok(Was::Offline) | Ok(Was::Moved) | Err(_) => out.push(Recovered::StillOffline(serial)),
        }
    }
    out
}

/// MapIO's check of a disk left after a Format that may have changed its sector size: `verify(disk_number)` (rescan, Identify serial,
/// sector size) must pass; only then is the disk brought online (if MapIO's marker says it left it offline) and the marker removed. Any
/// failure leaves the disk and the marker as they are. This is the only thing that clears a format marker.
pub fn check_format_marker(reg: &Registry, store: &dyn MarkerStore, backend: &dyn DiskBackend, serial: &str, timing: Timing, verify: impl FnOnce(u32, &str, Option<Want>) -> Result<(), String>) -> Result<Was, String> {
    let serial = norm_serial(serial);
    if reg.holds(&serial) {
        return Err(format!("The disk with serial {serial} is held by a running MapIO; check it after that run ends."));
    }
    let _lock = store.lock(&serial).map_err(|e| format!("could not take the offline lock ({e})"))?.ok_or_else(|| format!("another MapIO run or recovery holds the disk with serial {serial}"))?;
    let (kind, want) = match store.get(&serial) {
        Ok(Some(m)) if m.hold.is_some() => (m.hold.clone().unwrap_or_default(), m.want.clone()),
        Ok(Some(_)) => return Err(format!("the marker for serial {serial} is not a format marker; nothing was changed")),
        Ok(None) => return Err(format!("no format marker for serial {serial}; nothing was changed")),
        Err(e) => return Err(format!("the marker for serial {serial} could not be read ({e}); nothing was changed")),
    };
    let advice = if kind == "sanitize" { sanitize_advice() } else { online_advice(true) };
    let disk = backend.find(&serial, true).map_err(|e| format!("could not find the disk with serial {serial} ({e}); the marker is kept"))?.ok_or_else(|| format!("no disk with serial {serial} is present; the marker is kept"))?;
    verify(disk, &kind, want).map_err(|why| format!("MapIO's check of the disk with serial {serial} failed ({why}); the disk and its marker are unchanged. {advice}"))?;
    let offline = backend.is_offline(disk, &serial).map_err(|e| format!("the offline state could not be read ({e}); the marker is kept"))?;
    let was = if offline {
        match bring_online(backend, &serial, disk, timing) {
            Ok(Was::Moved) => return Err(format!("the disk with serial {serial} moved to another disk number while it was brought online; it was left alone and the marker is kept. {}", advice)),
            Ok(w) => w,
            Err(e) => return Err(format!("the check passed but the disk could not be brought online ({e}); the marker is kept. {}", advice)),
        }
    } else {
        Was::Online
    };
    store.remove(&serial).map_err(|e| format!("the disk is online but its marker could not be removed ({e})"))?;
    reg.resolve_notices(&serial, "");
    Ok(was)
}

/// What Verify may say about the erase itself. Only a Sanitize leaves a log; `log_note` is that log's text (`None`: proven).
/// A Format leaves nothing on the drive that shows it ran: a matching sector size can be the old one.
pub(crate) fn proof_note(hold: Option<&str>, log_note: Option<String>) -> Option<String> {
    if hold == Some("sanitize") {
        return log_note;
    }
    Some("NOT PROVEN: nothing on the drive shows that the secure erase ran. The old data may still be on the drive.".into())
}

/// What the wait after a verified hold is called in the results; `unproven` is the text of `sanitize_after_hold`.
fn hold_wait_name(unproven: Option<&str>) -> &'static str {
    if unproven.is_some() { "an erase that is not proven" } else { "an erase" }
}

/// The text after a verified hold. An erase that is not proven leads, and nothing is called passed.
fn hold_result(serial: &str, state: &str, unproven: Option<&str>) -> String {
    let serial = norm_serial(serial);
    match unproven {
        Some(why) => format!("{why} The disk with serial {serial} is {state}; its marker was removed."),
        None => format!("The disk with serial {serial} passed MapIO's check and is {state}; its marker was removed."),
    }
}

/// Windows: the Verify and bring online button in MapIO's Drives view (or `mapio-bench format-check`): MapIO's check (rescan, Identify serial, sector size) for a disk with a format marker.
#[cfg(windows)]
pub fn run_format_check(serial: &str, identify_serial: &str, want_bytes: u32) -> Result<String, String> {
    let (backend, store) = production()?;
    let reg = global();
    let mut note = None;
    let marker = store.get(&norm_serial(serial)).ok().flatten();
    let hold = marker.as_ref().and_then(|m| m.hold.clone());
    let armed = marker.and_then(|m| m.sanitize);
    let w = check_format_marker(&reg, store.as_ref(), backend.as_ref(), serial, Timing::DEFAULT, |disk, kind, _want| {
        for l in super::runner::verify_formatted(disk, serial, identify_serial, want_bytes)? {
            eprintln!("MapIO: verify: {l}");
        }
        // After a Sanitize the Sanitize Status log (81h) decides too, against the reading before the send.
        if kind == "sanitize" {
            note = crate::purge::sanitize_after_hold(disk, armed.as_ref())?;
        }
        Ok(())
    })?;
    let note = proof_note(hold.as_deref(), note);
    super::idle_wait::owe(&[serial, identify_serial], hold_wait_name(note.as_deref()), 0);
    Ok(hold_result(serial, &format!("online ({w:?})"), note.as_deref()))
}

/// A disk MapIO left after a Format or Sanitize (or a marker it cannot read): what the app lists next to the Verify and bring online button.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MarkerInfo {
    pub serial: String,
    pub model: String,
    /// "format", "sanitize" or "unknown".
    pub kind: String,
}

/// The markers that say a Format or Sanitize may have changed a disk and nobody has verified it.
pub fn list_unverified(store: &dyn MarkerStore) -> Result<Vec<MarkerInfo>, String> {
    Ok(store.all()?.into_iter().filter_map(|m| m.hold.clone().map(|k| MarkerInfo { serial: norm_serial(&m.serial), model: m.model.clone(), kind: k })).collect())
}

/// The app button's check: like `run_format_check`, but nobody types anything. In order: Windows' serial for the disk must be the marker's (before
/// anything touches the disk, the rescan included); the drive's Identify serial must be the one recorded with the hold; the drive must report
/// the LBA format the Format asked for (the marker's, not whatever it reports now; a marker with none falls back to the current state); then
/// Windows' own view (rescan, serial, logical sector size) must agree; after a Sanitize the Sanitize Status log must show no running or failed one.
/// Only a pass brings the disk online and removes the marker. A disk this process still holds (its run over) goes through the registry.
#[allow(clippy::too_many_arguments)] // each argument is a separate input; a parameter struct would be a design change
pub fn verify_marker_auto(
    reg: &Registry,
    store: &dyn MarkerStore,
    backend: &dyn DiskBackend,
    serial: &str,
    timing: Timing,
    windows_serial: impl Fn(u32) -> Result<String, String>,
    state: impl Fn(u32) -> Result<(String, u8, u32), String>,
    verify: impl Fn(u32, &str, &str, u32) -> Result<(), String>,
    sanitize_ok: impl Fn(u32) -> Result<(), String>,
) -> Result<Was, String> {
    let n = |s: &str| crate::probe::serial_guard::normalize_serial(s).to_ascii_uppercase();
    let check = |disk: u32, kind: &str, want: Option<Want>| -> Result<(), String> {
        let ws = windows_serial(disk)?;
        if n(&ws) != n(serial) {
            return Err(format!("Windows reports serial {ws:?} for the disk at number {disk}, not {serial}; nothing was sent to it"));
        }
        let (ident, lbaf, bytes) = state(disk)?;
        let need = match &want {
            Some(w) => {
                if n(&ident) != n(&w.ident) {
                    return Err(format!("the drive's Identify serial {ident:?} is not the {:?} recorded with the secure erase", w.ident));
                }
                if lbaf != w.lbaf || bytes != w.bytes {
                    return Err(format!("the drive reports LBA format {lbaf} ({bytes}-byte sectors), not the {} ({} bytes) the secure erase asked for", w.lbaf, w.bytes));
                }
                w.bytes
            }
            None => bytes,
        };
        verify(disk, serial, &ident, need)?;
        if kind == "sanitize" {
            sanitize_ok(disk)?;
        }
        Ok(())
    };
    if reg.awaiting_check(serial) {
        let s = norm_serial(serial);
        let disk = backend.find(&s, true).map_err(|e| format!("could not find the disk with serial {s} ({e}); the marker is kept"))?.ok_or_else(|| format!("no disk with serial {s} is present; the marker is kept"))?;
        let (kind, want) = match store.get(&s) {
            Ok(Some(m)) if m.hold.is_some() => (m.hold.clone().unwrap_or_default(), m.want.clone()),
            Ok(_) => return Err(format!("no format marker for serial {s}; nothing was changed")),
            Err(e) => return Err(format!("the marker for serial {s} could not be read ({e}); nothing was changed")),
        };
        return reg.bring_online_verified(&s, || check(disk, &kind, want));
    }
    check_format_marker(reg, store, backend, serial, timing, |d, k, w| check(d, k, w))
}

/// The markers on this machine (Windows), for the Drives view.
#[cfg(windows)]
pub fn unverified_markers() -> Result<Vec<MarkerInfo>, String> {
    let (_, store) = production()?;
    list_unverified(store.as_ref())
}
#[cfg(target_os = "linux")]
pub fn unverified_markers() -> Result<Vec<MarkerInfo>, String> {
    list_unverified(&super::sys::marker_store()?)
}
#[cfg(not(any(windows, target_os = "linux")))]
pub fn unverified_markers() -> Result<Vec<MarkerInfo>, String> {
    Ok(Vec::new())
}

/// Windows: the Verify and bring online button.
#[cfg(windows)]
pub fn verify_and_bring_online(serial: &str) -> Result<String, String> {
    let (backend, store) = production()?;
    let reg = global();
    let note = std::cell::RefCell::new(None);
    let ident = std::cell::RefCell::new(String::new());
    let marker = store.get(&norm_serial(serial)).ok().flatten();
    let hold = marker.as_ref().and_then(|m| m.hold.clone());
    let armed = marker.and_then(|m| m.sanitize);
    let w = verify_marker_auto(
        &reg,
        store.as_ref(),
        backend.as_ref(),
        serial,
        Timing::DEFAULT,
        |d| super::sys::physical_info(d).map(|i| i.serial),
        |d| crate::purge::identify_state_held(d).inspect(|s| *ident.borrow_mut() = s.0.clone()),
        |d, s, i, b| super::runner::verify_formatted(d, s, i, b).map(|_| ()),
        |d| crate::purge::sanitize_after_hold(d, armed.as_ref()).map(|n| *note.borrow_mut() = n),
    )?;
    // The erase may have run: the next benchmark waits for a quiet drive, as after one that was proven.
    let note = proof_note(hold.as_deref(), note.into_inner());
    super::idle_wait::owe(&[serial, &ident.borrow()], hold_wait_name(note.as_deref()), 0);
    Ok(hold_result(serial, &format!("online ({w:?})"), note.as_deref()))
}
/// Linux: the Verify button. MapIO holds the disk with an exclusive open there, so a pass frees it.
#[cfg(target_os = "linux")]
pub fn verify_and_bring_online(serial: &str) -> Result<String, String> {
    let note = super::sys::verify_held_disk(serial)?;
    super::idle_wait::owe(&[serial], hold_wait_name(note.as_deref()), 0);
    Ok(hold_result(serial, "free again", note.as_deref()))
}
#[cfg(not(any(windows, target_os = "linux")))]
pub fn verify_and_bring_online(_serial: &str) -> Result<String, String> {
    Err("Verify is not built for this system.".into())
}

static GLOBAL: std::sync::OnceLock<Arc<Registry>> = std::sync::OnceLock::new();

/// The process-wide registry (what the run, the app's exit hook and the console handler all share).
pub fn global() -> Arc<Registry> {
    GLOBAL.get_or_init(|| Arc::new(Registry::new())).clone()
}

/// Windows only: the real backend and the marker folder under the app's data folder.
#[cfg(windows)]
#[allow(clippy::type_complexity)] // the nested type is the stored shape; an alias would only move it
pub(crate) fn production() -> Result<(Arc<dyn DiskBackend>, Arc<dyn MarkerStore>), String> {
    let dir = secure_marker_dir(true).map_err(|e| format!("the offline marker folder is not safe to use ({e})"))?.ok_or("the offline marker folder could not be made")?;
    Ok((Arc::new(super::sys::WinDisks), Arc::new(FileMarkers::new(dir))))
}

/// One thing the user should know about a disk, kept for the UI and the CLI (not only the log).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Notice {
    /// "info" (put right), "warn" (needs the user), "na" (could not check).
    pub level: &'static str,
    pub text: String,
    /// Same short hash as a saved run's `drive_serial_hash`; empty when unknown.
    pub serial_hash: String,
    /// The disk is back to normal (restored or cleared): earlier warnings about this disk no longer apply.
    pub resolved: bool,
    /// When this was raised or resolved (ms since 1970). A run saved after this was not affected by it.
    pub at_ms: u64,
    /// The disk's normalised serial, for resolving by looking at it again (empty when not about one disk). Not sent to the UI.
    #[serde(skip)]
    pub serial: String,
    /// About a disk held after a Format that may have changed its sector size: only MapIO's check resolves it, never seeing the disk online.
    #[serde(skip)]
    pub format_hold: bool,
}

/// Notices of this process (the look at start, runs that left a disk offline); the UI reads them. Each read first looks
/// again at the disks with an open warning: one found online has its warning resolved.
pub fn notices() -> Vec<Notice> {
    let reg = global();
    #[cfg(windows)]
    reg.refresh(&super::sys::WinDisks);
    reg.notices()
}

fn label_of(model: &str, serial: &str) -> String {
    let tail: String = serial.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
    if model.is_empty() {
        format!("The disk with serial ending {tail}:")
    } else {
        format!("{model} (serial ending {tail}):")
    }
}

fn label(m: Option<&Marker>, serial: &str) -> String {
    let tail: String = serial.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
    match m {
        Some(m) if !m.model.is_empty() => format!("{} (serial ending {tail})", m.model),
        _ => format!("the disk with serial ending {tail}"),
    }
}

fn describe(markers: &[Marker], r: &Recovered) -> String {
    let find = |serial: &str| markers.iter().find(|m| norm_serial(&m.serial) == serial);
    match r {
        Recovered::Cleared(s) => format!("{} is online; a leftover MapIO marker was removed.", label(find(s), s)),
        Recovered::FormatUnverified(s) => match find(s).and_then(|m| m.hold.as_deref()) {
            Some("format") => format!("{} was left by MapIO after a secure erase that may have changed its sector size: format state unverified; run MapIO's check (the Verify and bring online button in MapIO's Drives view (or `mapio-bench format-check`)). No purge or raw run is started on it until then. {} MapIO left it as it is.", label(find(s), s), online_advice(true)),
            Some("sanitize") => format!("{} was left by MapIO after a Sanitize that may have run: its state is unverified; run MapIO's check (the Verify and bring online button in MapIO's Drives view (or `mapio-bench format-check`)). No purge or raw run is started on it until then. {} MapIO left it as it is.", label(find(s), s), sanitize_advice()),
            _ => format!("{} has a MapIO marker that could not be read: format state unknown; run MapIO's check (the Verify and bring online button in MapIO's Drives view (or `mapio-bench format-check`)). No purge or raw run is started on it until then. {} MapIO left it as it is.", label(find(s), s), online_advice(true)),
        },
        Recovered::StillOffline(s) => format!("{} may still be offline from a MapIO raw run. If that was MapIO, set it online in Disk Management or restart Windows (the offline is not persistent). MapIO left it as it is.", label(find(s), s)),
        Recovered::Failed(s, e) if s.is_empty() => format!("Offline check could not run: {e}"),
        Recovered::Failed(s, e) => format!("{} could not be checked ({e}); it may still be offline from a MapIO raw run. Check Disk Management.", label(find(s), s)),
        Recovered::InUse(s) => format!("{} is held offline by a running MapIO; left alone.", label(find(s), s)),
        Recovered::EarlierBoot(s) => format!("{}: a marker from an earlier boot was removed; the disk was not touched.", label(find(s), s)),
    }
}

/// Turn what recovery found into notices. `markers` are the ones found (for model and hash; an unreadable marker still
/// has its serial from the file name, and its hash is computed from that).
pub fn recovery_notices(markers: &[Marker], out: &[Recovered]) -> Vec<Notice> {
    let find = |serial: &str| markers.iter().find(|m| norm_serial(&m.serial) == serial);
    let mk = |serial: &str, level: &'static str, resolved: bool, r: &Recovered| {
        let hash = find(serial).map(|m| m.serial_hash.clone()).filter(|h| !h.is_empty()).unwrap_or_else(|| if serial.is_empty() { String::new() } else { serial_hash(serial) });
        Notice { level, text: describe(markers, r), serial_hash: hash, resolved, at_ms: now_ms(), serial: serial.to_string(), format_hold: matches!(r, Recovered::FormatUnverified(_)) }
    };
    out.iter()
        .filter_map(|r| {
            Some(match r {
                Recovered::Cleared(s) => mk(s, "info", true, r),
                Recovered::StillOffline(s) | Recovered::FormatUnverified(s) | Recovered::Failed(s, _) => mk(s, "warn", false, r),
                Recovered::InUse(_) | Recovered::EarlierBoot(_) => return None,
            })
        })
        .collect()
}

/// An unelevated MapIO cannot read the admin-only marker folder. Tell the user so unless the folder is known to be absent
/// or empty: `stat` is the result of looking at the folder, `listing` of listing it (does it hold a marker). Access
/// denied is NOT "no markers".
#[cfg(any(windows, test))]
fn unelevated_recovery_notice(stat: Result<(), std::io::ErrorKind>, listing: Result<bool, std::io::ErrorKind>) -> Option<String> {
    use std::io::ErrorKind::NotFound;
    match (stat, listing) {
        (Err(NotFound), _) | (_, Ok(false)) => None,
        _ => Some("Cannot check whether MapIO left a disk offline: MapIO is not running as Administrator and its marker folder is admin-only. Check Disk Management for an offline disk, or start MapIO as Administrator.".to_string()),
    }
}

/// The look at start with the real disks (Windows; never brings a disk online): plain sentences for the app log and the
/// CLI, and notices for the UI. Nothing elsewhere.
pub fn startup_recovery() -> Vec<String> {
    #[cfg(windows)]
    {
        use crate::admin_dir::{is_elevated, known_program_data};
        if !is_elevated() {
            // Look without creating anything; "cannot stat" is not "does not exist".
            let dir = match known_program_data() {
                Ok(pd) => PathBuf::from(pd).join("MapIO").join("offline-markers"),
                Err(_) => return Vec::new(),
            };
            let stat = std::fs::symlink_metadata(&dir).map(|_| ()).map_err(|e| e.kind());
            let listing = std::fs::read_dir(&dir).map(|rd| rd.flatten().any(|e| e.path().extension().and_then(|x| x.to_str()) == Some("json"))).map_err(|e| e.kind());
            return match unelevated_recovery_notice(stat, listing) {
                Some(why) => {
                    // Not a warning: nothing is known to be wrong, it just cannot be checked from here.
                    global().push_notice(Notice { level: "na", text: why.clone(), serial_hash: String::new(), resolved: false, at_ms: now_ms(), serial: String::new(), format_hold: false });
                    vec![why]
                }
                None => Vec::new(),
            };
        }
        let dir = match secure_marker_dir(false) {
            Ok(Some(d)) => d,
            Ok(None) => return Vec::new(),
            Err(e) => {
                let why = format!("Offline check skipped: the marker folder is not safe to read ({e}). Check Disk Management for an offline disk.");
                global().push_notice(Notice { level: "warn", text: why.clone(), serial_hash: String::new(), resolved: false, at_ms: now_ms(), serial: String::new(), format_hold: false });
                return vec![why];
            }
        };
        let store = FileMarkers::new(dir);
        let markers = store.all().unwrap_or_default();
        let out = recover_stale(&global(), &store, &super::sys::WinDisks, boot_now());
        for n in recovery_notices(&markers, &out) {
            global().push_notice(n);
        }
        out.iter().map(|r| describe(&markers, r)).collect()
    }
    #[cfg(not(windows))]
    Vec::new()
}

/// What the command-line runner does for a console event: (ask the run to stop, put offline disks back now, handler
/// return value). 0 Ctrl+C, 1 Ctrl+Break, 2 close, 5 logoff, 6 shutdown. Ctrl+C / Break: the first stops the run
/// cleanly (it restores its own disk), a later one waits the same bounded drain and then falls through to the system. Close, logoff and shutdown always stop
/// and restore, even after a Ctrl+C, because the system ends the process right after.
pub fn console_event_plan(event: u32, seen_before: bool) -> (bool, bool, i32) {
    if event >= 2 {
        (true, true, 1)
    } else if seen_before {
        // A second Ctrl+C: wait out the same bounded drain (the run restores its own disk, or the disk is left offline with
        // its marker and the message says so), then let the system end the process.
        (true, true, 0)
    } else {
        (true, false, 1)
    }
}

/// App exit or console close: let a running test's own guard drop first, then restore what is left.
pub fn restore_on_exit(grace: Duration) -> Vec<String> {
    let reg = global();
    let mut lines = reg.restore_all_after(grace);
    lines.extend(reg.take_failures());
    lines
}

/// Restore failures nobody was around to see (a guard dropped by a panic, a marker that could not be removed).
pub fn drain_failures() -> Vec<String> {
    global().take_failures()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn a_verified_format_marker_is_never_reported_as_a_proven_erase() {
        for hold in [Some("format"), Some("unknown"), None] {
            let note = proof_note(hold, None);
            let text = hold_result("S-1", "free again", note.as_deref());
            assert!(text.starts_with("NOT PROVEN") && !text.contains("passed"), "{hold:?}: {text}");
            assert_eq!(hold_wait_name(note.as_deref()), "an erase that is not proven");
        }
        assert_eq!(proof_note(Some("sanitize"), None), None, "the drive's own log proved it");
        assert_eq!(proof_note(Some("sanitize"), Some("NOT PROVEN: x".into())).as_deref(), Some("NOT PROVEN: x"));
    }

    #[derive(Clone)]
    struct FakeDisk {
        number: u32,
        serial: &'static str,
        offline: bool,
    }

    /// A pretend machine: disks, a log of calls in order, and switches for each way the real thing can fail.
    #[derive(Default)]
    struct Fake {
        disks: Mutex<Vec<FakeDisk>>,
        log: Mutex<Vec<String>>,
        fail_offline: Mutex<bool>,
        ignore_offline: Mutex<bool>,
        online_failures_left: Mutex<u32>,
        find_fails: Mutex<bool>,
        markers: Mutex<HashMap<String, Marker>>,
        put_fails: Mutex<bool>,
        /// Some other disk cannot be inspected (a strict find refuses, a loose one does not).
        unsure: Mutex<bool>,
        /// The volume GUID paths the fake reports for the disk (`volumes_on_disk`).
        volumes: Mutex<Vec<String>>,
        /// Runs when an online request is made to fail: lets a test change the machine between two tries.
        #[allow(clippy::type_complexity)] // the nested type is the stored shape; an alias would only move it
        on_online_failure: Mutex<Option<Box<dyn Fn(&mut Vec<FakeDisk>) + Send>>>,
        /// Listed by `all()` but gone by the time `get()` is asked (someone cleaned it up in between).
        ghosts: Mutex<Vec<Marker>>,
        locked: Arc<Mutex<std::collections::HashSet<String>>>,
    }

    /// Releases the fake lock when dropped, as the system would when the holder dies.
    struct FakeLock(Arc<Mutex<std::collections::HashSet<String>>>, String);
    impl Drop for FakeLock {
        fn drop(&mut self) {
            self.0.lock().unwrap().remove(&self.1);
        }
    }

    impl Fake {
        fn with(disks: &[(u32, &'static str, bool)]) -> Arc<Fake> {
            let f = Fake::default();
            *f.disks.lock().unwrap() = disks.iter().map(|&(number, serial, offline)| FakeDisk { number, serial, offline }).collect();
            Arc::new(f)
        }
        fn offline_of(&self, serial: &str) -> Option<bool> {
            self.disks.lock().unwrap().iter().find(|d| d.serial == serial).map(|d| d.offline)
        }
        fn note(&self, s: String) {
            self.log.lock().unwrap().push(s);
        }
        fn log(&self) -> Vec<String> {
            self.log.lock().unwrap().clone()
        }
    }

    impl DiskBackend for Fake {
        fn find(&self, serial: &str, strict: bool) -> Result<Option<u32>, String> {
            if *self.find_fails.lock().unwrap() || (strict && *self.unsure.lock().unwrap()) {
                return Err("2 disks could not be inspected".into());
            }
            Ok(self.disks.lock().unwrap().iter().find(|d| d.serial == serial).map(|d| d.number))
        }
        fn volumes_on_disk(&self, _disk: u32) -> Result<Vec<String>, String> {
            Ok(self.volumes.lock().unwrap().clone())
        }
        fn is_offline(&self, disk: u32, serial: &str) -> Result<bool, String> {
            let d = self.disks.lock().unwrap();
            let x = d.iter().find(|x| x.number == disk).ok_or("no such disk")?;
            if x.serial != serial {
                return Err(format!("disk {disk} has serial {}, not {serial}", x.serial));
            }
            Ok(x.offline)
        }
        fn set_offline(&self, disk: u32, serial: &str, offline: bool) -> Result<(), String> {
            self.note(format!("set_offline({disk},{serial},{offline})"));
            if offline && *self.fail_offline.lock().unwrap() {
                return Err("access denied".into());
            }
            if !offline {
                let mut left = self.online_failures_left.lock().unwrap();
                if *left > 0 {
                    *left -= 1;
                    if let Some(h) = self.on_online_failure.lock().unwrap().as_ref() {
                        h(&mut self.disks.lock().unwrap());
                    }
                    return Err("device busy".into());
                }
            }
            let mut d = self.disks.lock().unwrap();
            let x = d.iter_mut().find(|x| x.number == disk).ok_or("no such disk")?;
            if x.serial != serial {
                return Err(format!("disk {disk} has serial {}, not {serial}", x.serial));
            }
            if offline && *self.ignore_offline.lock().unwrap() {
                return Ok(());
            }
            x.offline = offline;
            Ok(())
        }
    }

    impl MarkerStore for Fake {
        fn lock(&self, serial: &str) -> Result<Option<LockHandle>, String> {
            if !self.locked.lock().unwrap().insert(serial.to_string()) {
                return Ok(None);
            }
            Ok(Some(Box::new(FakeLock(self.locked.clone(), serial.to_string()))))
        }
        fn put(&self, m: &Marker) -> Result<(), String> {
            self.note(format!("put({})", m.serial));
            if *self.put_fails.lock().unwrap() {
                return Err("disk full".into());
            }
            self.markers.lock().unwrap().insert(m.serial.clone(), m.clone());
            Ok(())
        }
        fn get(&self, serial: &str) -> Result<Option<Marker>, String> {
            Ok(self.markers.lock().unwrap().get(serial).cloned())
        }
        fn remove(&self, serial: &str) -> Result<(), String> {
            self.note(format!("remove({serial})"));
            self.markers.lock().unwrap().remove(serial);
            Ok(())
        }
        fn all(&self) -> Result<Vec<Marker>, String> {
            let mut v: Vec<Marker> = self.markers.lock().unwrap().values().cloned().collect();
            v.extend(self.ghosts.lock().unwrap().iter().cloned());
            Ok(v)
        }
    }

    const T0: Timing = Timing { tries: 3, delay: Duration::ZERO };

    const BOOT: u64 = 50_000_000;
    const TICK: u64 = 1_000_000;

    fn b(wall: u64) -> Boot {
        Boot { wall_ms: wall, tick_ms: TICK }
    }

    fn take(reg: &Arc<Registry>, f: &Arc<Fake>, serial: &str) -> Result<Option<OfflineGuard>, String> {
        let n = f.disks.lock().unwrap().iter().find(|d| d.serial.eq_ignore_ascii_case(serial.trim())).map_or(99, |d| d.number);
        take_at(reg, f, serial, n, BOOT)
    }

    fn take_at(reg: &Arc<Registry>, f: &Arc<Fake>, serial: &str, disk: u32, boot: u64) -> Result<Option<OfflineGuard>, String> {
        // A distinct hash per disk, so one disk's success can never resolve another disk's notice.
        OfflineGuard::take_offline(reg, f.clone(), f.clone(), serial, disk, "Test SSD", &format!("hash-{}", norm_serial(serial)), b(boot), T0)
    }

    fn mk(serial: &str, boot_ms: u64) -> Marker {
        Marker { sanitize: None, want: None, hold: None, serial: serial.into(), model: String::new(), pid: 1, started_ms: 1, boot_ms, tick_ms: if boot_ms == 0 { 0 } else { TICK }, disk_number: 0, serial_hash: format!("hash-{}", norm_serial(serial)), nsid: None, boot_id: String::new(), proc_start: 0 }
    }

    #[test]
    fn the_marker_is_written_before_the_disk_goes_offline_and_the_guard_restores_it() {
        let reg = Arc::new(Registry::new());
        let f = Fake::with(&[(3, "AAA", false), (4, "BBB", false)]);
        let g = take(&reg, &f, " aaa ").unwrap().expect("a guard");
        let log = f.log();
        let put = log.iter().position(|l| l == "put(AAA)").unwrap();
        let off = log.iter().position(|l| l == "set_offline(3,AAA,true)").unwrap();
        assert!(put < off, "marker first: {log:?}");
        assert_eq!(f.offline_of("AAA"), Some(true));
        assert_eq!(f.offline_of("BBB"), Some(false), "only the target");
        assert!(reg.holds("AAA") && reg.active_count() == 1);
        drop(g);
        assert_eq!(f.offline_of("AAA"), Some(false));
        assert!(f.markers.lock().unwrap().is_empty(), "marker removed once the disk is seen online");
        assert_eq!(reg.active_count(), 0);
        assert!(reg.take_failures().is_empty());
    }

    #[test]
    fn a_marker_that_cannot_be_written_refuses_and_changes_nothing() {
        let reg = Arc::new(Registry::new());
        let f = Fake::with(&[(3, "AAA", false)]);
        *f.put_fails.lock().unwrap() = true;
        let e = take(&reg, &f, "AAA").err().unwrap();
        assert!(e.starts_with("Refused") && e.contains("raw writes were not started"), "{e}");
        assert!(!f.log().iter().any(|l| l.starts_with("set_offline")), "never went offline without a marker");
        assert_eq!(f.offline_of("AAA"), Some(false));
        assert_eq!(reg.active_count(), 0);
    }

    #[test]
    fn a_failed_offline_request_rolls_back_and_refuses() {
        let reg = Arc::new(Registry::new());
        let f = Fake::with(&[(3, "AAA", false)]);
        *f.fail_offline.lock().unwrap() = true;
        let e = take(&reg, &f, "AAA").err().unwrap();
        assert!(e.starts_with("Refused") && e.contains("online as before"), "{e}");
        assert_eq!(f.offline_of("AAA"), Some(false));
        assert!(f.markers.lock().unwrap().is_empty(), "marker removed again");
        assert_eq!(reg.active_count(), 0);
    }

    #[test]
    fn an_offline_request_the_disk_does_not_honour_refuses() {
        let reg = Arc::new(Registry::new());
        let f = Fake::with(&[(3, "AAA", false)]);
        *f.ignore_offline.lock().unwrap() = true;
        let e = take(&reg, &f, "AAA").err().unwrap();
        assert!(e.contains("did not report offline"), "{e}");
        assert_eq!(reg.active_count(), 0);
        assert!(f.markers.lock().unwrap().is_empty());
    }

    #[test]
    fn a_failed_restore_keeps_the_marker_leaves_a_warning_and_is_never_retried_at_exit() {
        let reg = Arc::new(Registry::new());
        reg.set_refresh_every(Duration::ZERO);
        let f = Fake::with(&[(3, "AAA", false)]);
        *f.online_failures_left.lock().unwrap() = 99; // every online request fails
        let g = take(&reg, &f, "AAA").unwrap().unwrap();
        assert_eq!(f.offline_of("AAA"), Some(true));
        drop(g);
        let e = reg.take_failures();
        assert_eq!(e.len(), 1, "{e:?}");
        assert!(e[0].contains("still held offline") && e[0].contains("restart Windows") && !e[0].contains("tries again when it exits"), "{e:?}");
        assert_eq!(f.offline_of("AAA"), Some(true));
        assert!(f.markers.lock().unwrap().contains_key("AAA"), "marker kept");
        assert_eq!(reg.active_count(), 0, "no retry-at-exit entry");
        let n = reg.notices();
        assert!(n.len() == 1 && n[0].level == "warn" && !n[0].resolved && n[0].serial_hash == "hash-AAA", "{n:?}");
        // The lock went with the entry: a new run on that disk is refused for the marker on an offline disk, not for a dead lock.
        let e = take(&Arc::new(Registry::new()), &f, "AAA").err().unwrap();
        assert!(e.contains("Disk Management") && !e.contains("already holds"), "{e}");
        // The user onlines it, then offlines it again for a VM: exit must not online it.
        f.disks.lock().unwrap().iter_mut().find(|d| d.serial == "AAA").unwrap().offline = false;
        f.disks.lock().unwrap().iter_mut().find(|d| d.serial == "AAA").unwrap().offline = true;
        *f.online_failures_left.lock().unwrap() = 0;
        let before = f.log().len();
        assert!(reg.restore_all_after(Duration::ZERO).is_empty(), "nothing registered, nothing to do");
        assert_eq!(f.log().len(), before, "no call went to the disk");
        assert_eq!(f.offline_of("AAA"), Some(true), "left as the user has it");
    }

    #[test]
    fn a_disk_that_was_already_offline_is_left_alone_and_its_lock_is_kept_for_the_run() {
        let reg = Arc::new(Registry::new());
        let other_process = Arc::new(Registry::new());
        let f = Fake::with(&[(3, "AAA", true)]);
        let g = take(&reg, &f, "AAA").unwrap().expect("a guard that only holds the lock");
        assert!(!g.owns());
        assert!(f.log().is_empty(), "no marker, no change: {:?}", f.log());
        assert_eq!(f.offline_of("AAA"), Some(true), "the user's own offline stays");
        let e = take(&other_process, &f, "AAA").err().expect("two runs must not raw-write the same disk at once");
        assert!(e.contains("already holds"), "{e}");
        assert_eq!(g.finish(false), Ok(Was::Offline), "nothing to restore");
        assert_eq!(f.offline_of("AAA"), Some(true), "still the user's");
        assert!(f.log().is_empty());
        assert!(take(&other_process, &f, "AAA").is_ok(), "free again after the run");
    }

    #[test]
    fn a_marker_on_an_offline_disk_is_never_adopted() {
        let reg = Arc::new(Registry::new());
        let f = Fake::with(&[(3, "AAA", true)]);
        f.markers.lock().unwrap().insert("AAA".into(), mk("AAA", BOOT));
        let e = take(&reg, &f, "AAA").err().expect("refused, not adopted");
        assert!(e.starts_with("Refused") && e.contains("Disk Management") && e.contains("restart Windows"), "{e}");
        assert!(!f.log().iter().any(|l| l.starts_with("set_offline")), "{:?}", f.log());
        assert_eq!(f.markers.lock().unwrap()["AAA"].pid, 1, "the old marker is untouched");
        assert_eq!(f.offline_of("AAA"), Some(true));
        assert_eq!(reg.active_count(), 0);
    }

    #[test]
    fn a_renumbered_disk_is_not_onlined_and_the_user_is_told() {
        let reg = Arc::new(Registry::new());
        reg.set_refresh_every(Duration::ZERO);
        let f = Fake::with(&[(3, "AAA", false), (5, "BBB", false)]);
        let g = take(&reg, &f, "AAA").unwrap().unwrap();
        // A replug: the serial is now at disk 7 (offline), and a different disk took number 3.
        *f.disks.lock().unwrap() = vec![FakeDisk { number: 3, serial: "BBB", offline: false }, FakeDisk { number: 7, serial: "AAA", offline: true }];
        assert_eq!(g.finish(false), Ok(Was::Moved), "reported as a lost hold");
        assert_eq!(f.offline_of("AAA"), Some(true), "NOT onlined: it cannot be shown to still be this run's hold");
        assert_eq!(f.offline_of("BBB"), Some(false));
        let sets: Vec<_> = f.log().into_iter().filter(|l| l.starts_with("set_offline")).collect();
        assert_eq!(sets, vec!["set_offline(3,AAA,true)"], "no online request went anywhere");
        assert!(f.markers.lock().unwrap().contains_key("AAA"), "marker kept");
        assert_eq!(reg.active_count(), 0, "released, not kept for a retry at exit");
        let n = reg.notices();
        assert!(n.len() == 1 && n[0].level == "warn" && !n[0].resolved && n[0].text.contains("may still be offline") && n[0].serial_hash == "hash-AAA", "{n:?}");
        // The user onlines it in Disk Management: the next look resolves the warning.
        f.disks.lock().unwrap().iter_mut().find(|d| d.serial == "AAA").unwrap().offline = false;
        reg.refresh(f.as_ref());
        assert!(reg.notices()[0].resolved);
    }

    #[test]
    fn a_disk_that_is_gone_at_restore_clears_its_marker() {
        let reg = Arc::new(Registry::new());
        let f = Fake::with(&[(3, "AAA", false)]);
        let g = take(&reg, &f, "AAA").unwrap().unwrap();
        f.disks.lock().unwrap().clear(); // unplugged: a non-persistent offline went with it
        drop(g);
        assert!(f.markers.lock().unwrap().is_empty());
        assert!(reg.take_failures().is_empty());
    }

    #[test]
    fn a_scan_that_cannot_be_sure_never_clears_the_marker() {
        let reg = Arc::new(Registry::new());
        let f = Fake::with(&[(3, "AAA", false)]);
        let g = take(&reg, &f, "AAA").unwrap().unwrap();
        *f.find_fails.lock().unwrap() = true;
        drop(g);
        assert!(f.markers.lock().unwrap().contains_key("AAA"), "unknown is not gone");
        assert_eq!(reg.take_failures().len(), 1);
        assert_eq!(f.offline_of("AAA"), Some(true));
    }

    #[test]
    fn a_panic_leaves_the_disk_offline_because_workers_may_still_be_writing() {
        let reg = Arc::new(Registry::new());
        let f = Fake::with(&[(3, "AAA", false)]);
        let (r2, f2) = (reg.clone(), f.clone());
        let res = std::thread::spawn(move || {
            let _g = take(&r2, &f2, "AAA").unwrap().unwrap();
            assert_eq!(f2.offline_of("AAA"), Some(true));
            panic!("the coordinator blew up");
        })
        .join();
        assert!(res.is_err());
        assert_eq!(f.offline_of("AAA"), Some(true), "not brought online under possibly running workers");
        assert!(f.markers.lock().unwrap().contains_key("AAA"), "marker kept");
        let lines = reg.take_failures();
        assert!(lines.len() == 1 && lines[0].contains("panicked") && lines[0].contains("restart Windows"), "{lines:?}");
        // Exit does not online it either (its run never ended); the user does, in Disk Management.
        assert_eq!(reg.restore_all().len(), 1);
        assert_eq!(f.offline_of("AAA"), Some(true));
        let again = Registry::new();
        assert_eq!(recover_stale(&again, f.as_ref(), f.as_ref(), b(BOOT)), vec![Recovered::InUse("AAA".into())], "this process still holds the lock; a new process would not");
        drop(reg);
    }

    #[test]
    fn workers_that_may_still_write_keep_the_disk_offline_through_finish() {
        let reg = Arc::new(Registry::new());
        let f = Fake::with(&[(3, "AAA", false)]);
        let g = take(&reg, &f, "AAA").unwrap().unwrap();
        let e = g.finish(true).unwrap_err();
        assert!(e.contains("may still be writing") && e.contains("restart Windows"), "{e}");
        assert_eq!(f.offline_of("AAA"), Some(true));
        assert!(f.markers.lock().unwrap().contains_key("AAA"));
        assert_eq!(reg.restore_all().len(), 1, "exit leaves it too: its run never proved it ended");
        assert_eq!(f.offline_of("AAA"), Some(true));
    }

    #[test]
    fn a_restore_already_running_is_not_waited_for_at_exit() {
        let reg = Arc::new(Registry::new());
        let f = Fake::with(&[(3, "AAA", false)]);
        let g = take(&reg, &f, "AAA").unwrap().unwrap();
        g.shared.run_over.store(true, std::sync::atomic::Ordering::Release);
        let held = g.shared.done.lock().unwrap(); // another thread is in the middle of restoring
        let lines = reg.restore_all();
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].contains("already in progress"), "{lines:?}");
        drop(held);
    }

    #[test]
    fn finish_hands_the_failure_to_the_caller_and_the_drop_does_not_repeat_it() {
        let reg = Arc::new(Registry::new());
        let f = Fake::with(&[(3, "AAA", false), (4, "BBB", false)]);
        let ok = take(&reg, &f, "AAA").unwrap().unwrap();
        assert!(ok.finish(false).is_ok());
        assert_eq!(f.offline_of("AAA"), Some(false));
        *f.online_failures_left.lock().unwrap() = 99;
        let bad = take(&reg, &f, "BBB").unwrap().unwrap();
        let e = bad.finish(false).unwrap_err();
        assert!(e.contains("could not be brought back online"), "{e}");
        assert!(reg.take_failures().is_empty(), "returned to the caller, not queued a second time");
        let sets = f.log().iter().filter(|l| l.starts_with("set_offline(4,BBB,false)")).count();
        assert_eq!(sets, 3, "three tries in finish, none more in the drop");
        assert_eq!(reg.active_count(), 0, "not kept for a retry at exit");
    }

    #[test]
    fn exit_leaves_a_disk_offline_while_its_run_may_still_write_and_never_retries_a_failed_restore() {
        let reg = Arc::new(Registry::new());
        let f = Fake::with(&[(3, "AAA", false), (4, "CCC", false)]);
        let running = take(&reg, &f, "AAA").unwrap().unwrap();
        *f.online_failures_left.lock().unwrap() = 99;
        let ended = take(&reg, &f, "CCC").unwrap().unwrap();
        assert!(ended.finish(false).is_err(), "the run ended but the disk would not come online");
        *f.online_failures_left.lock().unwrap() = 0;
        let lines = reg.restore_all_after(Duration::ZERO);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].contains("AAA") && lines[0].contains("left offline") && lines[0].contains("restart Windows"), "{lines:?}");
        assert_eq!(f.offline_of("AAA"), Some(true), "its workers may still be writing: not brought online");
        assert!(f.markers.lock().unwrap().contains_key("AAA"), "marker kept");
        assert_eq!(f.offline_of("CCC"), Some(true), "the failed restore is not retried at exit");
        assert!(f.markers.lock().unwrap().contains_key("CCC"));
        // Its run then ends normally: the guard puts the disk back itself.
        assert_eq!(running.finish(false), Ok(Was::Offline));
        assert_eq!(f.offline_of("AAA"), Some(false));
        assert_eq!(reg.active_count(), 0);
    }

    #[test]
    fn finish_says_whether_the_hold_was_still_in_place() {
        let reg = Arc::new(Registry::new());
        let f = Fake::with(&[(3, "AAA", false), (4, "BBB", false), (5, "CCC", false)]);
        let held = take(&reg, &f, "AAA").unwrap().unwrap();
        assert_eq!(held.finish(false), Ok(Was::Offline), "offline when the restore began");
        let lost = take(&reg, &f, "BBB").unwrap().unwrap();
        f.disks.lock().unwrap().iter_mut().find(|d| d.serial == "BBB").unwrap().offline = false; // something else onlined it mid-run
        assert_eq!(lost.finish(false), Ok(Was::Online), "already online: the hold was lost, not held to the end");
        let gone = take(&reg, &f, "CCC").unwrap().unwrap();
        f.disks.lock().unwrap().retain(|d| d.serial != "CCC"); // unplugged
        assert_eq!(gone.finish(false), Ok(Was::Gone), "not 'something else put it online'");
    }

    #[test]
    fn what_finish_reports_is_what_the_final_try_saw() {
        let run = |setup: &dyn Fn(&Arc<Fake>)| {
            let reg = Arc::new(Registry::new());
            let f = Fake::with(&[(3, "AAA", false)]);
            let g = take(&reg, &f, "AAA").unwrap().unwrap();
            *f.online_failures_left.lock().unwrap() = 1; // the first online request fails
            setup(&f);
            (g.finish(false), f)
        };
        // First try sees it offline and fails; the second does it: confirmed on the final try.
        let (r, f) = run(&|_| {});
        assert_eq!(r, Ok(Was::Offline));
        assert_eq!(f.offline_of("AAA"), Some(false));
        // First try sees it offline and fails; then it is at another number: Moved, not "Offline", and NOT onlined.
        let (r, f) = run(&|f| *f.on_online_failure.lock().unwrap() = Some(Box::new(|d| d[0].number = 7)));
        assert_eq!(r, Ok(Was::Moved));
        assert_eq!(f.offline_of("AAA"), Some(true), "left alone");
        // ... or gone.
        let (r, _) = run(&|f| *f.on_online_failure.lock().unwrap() = Some(Box::new(|d| d.clear())));
        assert_eq!(r, Ok(Was::Gone));
        // ... or someone else put it online in between: Online (the hold was lost), not "held to the end".
        let (r, _) = run(&|f| *f.on_online_failure.lock().unwrap() = Some(Box::new(|d| d[0].offline = false)));
        assert_eq!(r, Ok(Was::Online));
    }

    #[test]
    fn a_look_that_hangs_is_not_joined_by_another_look_at_the_same_serial() {
        let reg = Arc::new(Registry::new());
        reg.set_refresh_every(Duration::ZERO);
        let f = Fake::with(&[(3, "AAA", true)]);
        reg.push_notice(Notice { level: "warn", text: "w".into(), serial_hash: "h".into(), resolved: false, at_ms: 1, serial: "AAA".into(), format_hold: false });
        // The backend, while "hanging" inside find, is asked to look again (as another UI poll would): that second look must
        // not reach the disks at all.
        struct Reentrant {
            reg: Arc<Registry>,
            inner: Arc<Fake>,
            finds: Mutex<u32>,
        }
        impl DiskBackend for Reentrant {
            fn find(&self, serial: &str, strict: bool) -> Result<Option<u32>, String> {
                let n = {
                    let mut g = self.finds.lock().unwrap();
                    *g += 1;
                    *g
                };
                if n == 1 {
                    self.reg.refresh(self); // a second look while the first is still inside the device call
                }
                self.inner.find(serial, strict)
            }
            fn is_offline(&self, d: u32, s: &str) -> Result<bool, String> {
                self.inner.is_offline(d, s)
            }
            fn volumes_on_disk(&self, d: u32) -> Result<Vec<String>, String> {
                self.inner.volumes_on_disk(d)
            }
            fn set_offline(&self, d: u32, s: &str, o: bool) -> Result<(), String> {
                self.inner.set_offline(d, s, o)
            }
        }
        let b = Reentrant { reg: reg.clone(), inner: f, finds: Mutex::new(0) };
        reg.refresh(&b);
        assert_eq!(*b.finds.lock().unwrap(), 1, "the overlapping look never touched the disks");
        assert!(lock(&reg.in_flight).is_empty(), "released when the look ends");
    }

    #[test]
    fn recovery_looks_at_the_marker_again_after_taking_the_lock() {
        let reg = Registry::new();
        let f = Fake::with(&[(3, "GHOST", true)]);
        f.ghosts.lock().unwrap().push(mk("GHOST", BOOT)); // listed, but gone by the time we hold the lock
        assert!(recover_stale(&reg, f.as_ref(), f.as_ref(), b(BOOT)).is_empty());
        assert!(f.log().is_empty(), "nothing done to the disk: {:?}", f.log());
        assert_eq!(f.offline_of("GHOST"), Some(true));
    }

    /// Recovery only looks: whatever the marker says, a disk that is offline stays offline and keeps its marker.
    fn never_onlined(f: &Arc<Fake>) {
        assert!(!f.log().iter().any(|l| l.starts_with("set_offline")), "recovery must never touch a disk: {:?}", f.log());
    }

    #[test]
    fn startup_recovery_never_onlines_an_offline_disk_whatever_its_marker_says() {
        let reg = Registry::new();
        let f = Fake::with(&[(3, "THISBOOT", true), (4, "QUICK", true), (5, "STEP", true), (6, "UNREADABLE", true), (7, "VM", true)]);
        for m in [mk("THISBOOT", BOOT), Marker { tick_ms: 10_000, ..mk("QUICK", BOOT) }, mk("STEP", BOOT), Marker { serial_hash: String::new(), model: String::new(), ..mk("UNREADABLE", 0) }, mk("VM", BOOT)] {
            f.markers.lock().unwrap().insert(m.serial.clone(), m);
        }
        // Now: this boot (tick TICK), quick reboot (tick 30 s, larger than the marker's 10 s: not provably earlier), a clock
        // step of 10 minutes, an unreadable marker, and a disk the user onlined and offlined again for a VM (marker this boot).
        let now = Boot { wall_ms: BOOT + 600_000, tick_ms: TICK };
        let mut out = recover_stale(&reg, f.as_ref(), f.as_ref(), now);
        out.sort_by_key(|r| format!("{r:?}"));
        let want: Vec<Recovered> = ["QUICK", "STEP", "THISBOOT", "UNREADABLE", "VM"].iter().map(|s| Recovered::StillOffline((*s).into())).collect();
        assert_eq!(out, want);
        never_onlined(&f);
        for s in ["THISBOOT", "QUICK", "STEP", "UNREADABLE", "VM"] {
            assert_eq!(f.offline_of(s), Some(true), "{s}");
            assert!(f.markers.lock().unwrap().contains_key(s), "{s}: marker kept");
        }
        // The user is told about each, as an open warning (not only in the log), in the words "may", Disk Management, restart.
        let markers: Vec<Marker> = f.markers.lock().unwrap().values().cloned().collect();
        let notices = recovery_notices(&markers, &out);
        assert_eq!(notices.len(), 5);
        for n in &notices {
            assert!(n.level == "warn" && !n.resolved && n.text.contains("may still be offline") && n.text.contains("Disk Management") && n.text.contains("restart Windows") && !n.text.contains("was left"), "{n:?}");
            assert!(!n.serial.is_empty() && !n.serial_hash.is_empty(), "an unreadable marker still gets its serial (from the file name) and a hash: {n:?}");
        }
    }

    #[test]
    fn startup_recovery_clears_markers_of_online_or_gone_disks_and_leaves_live_runs() {
        let reg = Registry::new();
        let f = Fake::with(&[(3, "ONLINE", false), (4, "LIVE", true)]);
        for m in [mk("ONLINE", BOOT), mk("GONE", BOOT), mk("LIVE", BOOT)] {
            f.markers.lock().unwrap().insert(m.serial.clone(), m);
        }
        let _live_run = f.lock("LIVE").unwrap().expect("another process holds LIVE's lock");
        let mut out = recover_stale(&reg, f.as_ref(), f.as_ref(), b(BOOT));
        out.sort_by_key(|r| format!("{r:?}"));
        assert_eq!(out, vec![Recovered::Cleared("GONE".into()), Recovered::Cleared("ONLINE".into()), Recovered::InUse("LIVE".into())]);
        never_onlined(&f);
        assert_eq!(f.offline_of("LIVE"), Some(true), "a live run's disk is untouched");
        assert!(f.markers.lock().unwrap().keys().all(|k| k == "LIVE"), "only the live run's marker is left");
    }

    #[test]
    fn a_marker_whose_tick_went_backwards_is_an_earlier_boot_and_the_disk_is_not_touched() {
        let reg = Registry::new();
        // The disk is offline now because the user (or Windows' policy) put it there after the reboot.
        let f = Fake::with(&[(3, "OLD", true)]);
        f.markers.lock().unwrap().insert("OLD".into(), Marker { tick_ms: TICK + 5_000_000, ..mk("OLD", BOOT) });
        assert_eq!(recover_stale(&reg, f.as_ref(), f.as_ref(), b(BOOT)), vec![Recovered::EarlierBoot("OLD".into())]);
        assert!(!f.log().iter().any(|l| l.starts_with("set_offline")), "no call went to any disk: {:?}", f.log());
        assert_eq!(f.offline_of("OLD"), Some(true));
        assert!(f.markers.lock().unwrap().is_empty(), "the stale marker is gone");
    }

    #[test]
    fn a_panic_or_unproven_workers_raise_a_live_warning_and_it_resolves_when_that_disk_is_seen_online() {
        let reg = Arc::new(Registry::new());
        reg.set_refresh_every(Duration::ZERO);
        let f = Fake::with(&[(3, "AAA", false), (4, "BBB", false), (5, "CCC", false)]);
        let g = take(&reg, &f, "AAA").unwrap().unwrap();
        assert!(g.finish(true).is_err());
        let n = reg.notices();
        assert!(n.len() == 1 && n[0].level == "warn" && !n[0].resolved && n[0].serial_hash == "hash-AAA" && n[0].text.contains("still be writing") && n[0].text.contains("Test SSD"), "{n:?}");
        let (r2, f2) = (reg.clone(), f.clone());
        let _ = std::thread::spawn(move || {
            let _g = take(&r2, &f2, "BBB").unwrap().unwrap();
            panic!("boom");
        })
        .join();
        assert_eq!(reg.notices().len(), 2, "the panic raised its own warning at once");
        assert!(reg.notices().iter().all(|n| n.level == "warn" && !n.resolved));
        // Another disk's success must not resolve these: CCC runs and ends normally.
        let c = take(&reg, &f, "CCC").unwrap().unwrap();
        assert!(c.finish(false).is_ok());
        assert!(reg.notices().iter().all(|n| !n.resolved), "{:?}", reg.notices());
        // A look while both are still offline changes nothing.
        reg.refresh(f.as_ref());
        assert!(reg.notices().iter().all(|n| !n.resolved));
        // The user sets AAA online in Disk Management: the next look resolves AAA's warning only, and dates it.
        f.disks.lock().unwrap().iter_mut().find(|d| d.serial == "AAA").unwrap().offline = false;
        reg.refresh(f.as_ref());
        let n = reg.notices();
        assert!(n.iter().find(|x| x.serial_hash == "hash-AAA").unwrap().resolved && n.iter().find(|x| x.serial_hash == "hash-AAA").unwrap().at_ms > 0, "{n:?}");
        assert!(!n.iter().find(|x| x.serial_hash == "hash-BBB").unwrap().resolved, "BBB is still offline: {n:?}");
        // BBB unplugged: gone counts as fine.
        f.disks.lock().unwrap().retain(|d| d.serial != "BBB");
        reg.refresh(f.as_ref());
        assert!(reg.notices().iter().all(|n| n.resolved));
    }

    #[test]
    fn the_look_at_open_warnings_is_deduplicated_and_rate_limited() {
        let reg = Arc::new(Registry::new());
        let f = Fake::with(&[(3, "AAA", true)]);
        let mk_notice = |text: &str| Notice { level: "warn", text: text.into(), serial_hash: "h".into(), resolved: false, at_ms: 1, serial: "AAA".into(), format_hold: false };
        reg.push_notice(mk_notice("one"));
        reg.push_notice(mk_notice("two")); // two warnings, one disk
        let counting = CountingBackend { inner: f.clone(), finds: Mutex::new(0) };
        reg.refresh(&counting);
        assert_eq!(*counting.finds.lock().unwrap(), 1, "one look for the serial, not one per warning");
        reg.refresh(&counting);
        reg.refresh(&counting);
        assert_eq!(*counting.finds.lock().unwrap(), 1, "not again within the interval");
        reg.set_refresh_every(Duration::ZERO);
        reg.refresh(&counting);
        assert_eq!(*counting.finds.lock().unwrap(), 2, "allowed again once the interval is zero");
        assert!(reg.notices().iter().all(|n| !n.resolved), "still offline");
        f.disks.lock().unwrap()[0].offline = false;
        reg.refresh(&counting);
        assert!(reg.notices().iter().all(|n| n.resolved), "both resolve together");
    }

    /// A backend that counts how often the disks are searched.
    struct CountingBackend {
        inner: Arc<Fake>,
        finds: Mutex<u32>,
    }
    impl DiskBackend for CountingBackend {
        fn find(&self, serial: &str, strict: bool) -> Result<Option<u32>, String> {
            *self.finds.lock().unwrap() += 1;
            self.inner.find(serial, strict)
        }
        fn is_offline(&self, disk: u32, serial: &str) -> Result<bool, String> {
            self.inner.is_offline(disk, serial)
        }
        fn volumes_on_disk(&self, disk: u32) -> Result<Vec<String>, String> {
            self.inner.volumes_on_disk(disk)
        }
        fn set_offline(&self, disk: u32, serial: &str, offline: bool) -> Result<(), String> {
            self.inner.set_offline(disk, serial, offline)
        }
    }

    #[test]
    fn an_unelevated_start_does_not_read_access_denied_as_no_markers() {
        use std::io::ErrorKind::*;
        assert!(unelevated_recovery_notice(Err(NotFound), Err(NotFound)).is_none(), "no folder: nothing left behind");
        assert!(unelevated_recovery_notice(Ok(()), Ok(false)).is_none(), "an empty folder");
        assert!(unelevated_recovery_notice(Ok(()), Ok(true)).unwrap().contains("not running as Administrator"));
        assert!(unelevated_recovery_notice(Ok(()), Err(PermissionDenied)).is_some(), "cannot list: say so");
        assert!(unelevated_recovery_notice(Err(PermissionDenied), Err(PermissionDenied)).is_some(), "cannot even stat: say so");
    }

    #[test]
    fn take_offline_refuses_on_a_marker_on_an_offline_disk_and_clears_one_on_an_online_disk() {
        let reg = Arc::new(Registry::new());
        // Whatever the marker says (this boot, a clock step, unreadable), an offline disk with a marker is refused.
        for m in [mk("AAA", BOOT), mk("AAA", BOOT + 3_600_000), mk("AAA", 0)] {
            let f = Fake::with(&[(3, "AAA", true)]);
            f.markers.lock().unwrap().insert("AAA".into(), m);
            let e = take_at(&reg, &f, "AAA", 3, BOOT).err().expect("refused, not Ok(None)");
            assert!(e.starts_with("Refused") && e.contains("Disk Management") && !e.contains("start MapIO again"), "{e}");
            assert!(f.markers.lock().unwrap().contains_key("AAA"), "kept");
            assert_eq!(f.offline_of("AAA"), Some(true));
            assert!(!f.log().iter().any(|l| l.starts_with("set_offline")));
        }
        // Disk online: a marker protects nothing, it is cleared and the run goes on guarded.
        let f2 = Fake::with(&[(3, "BBB", false)]);
        f2.markers.lock().unwrap().insert("BBB".into(), mk("BBB", BOOT));
        let g = take_at(&reg, &f2, "BBB", 3, BOOT).unwrap().expect("guarded");
        assert_eq!(f2.offline_of("BBB"), Some(true));
        drop(g);
    }

    #[test]
    fn take_offline_ignores_an_earlier_boots_marker_on_an_offline_disk() {
        let reg = Arc::new(Registry::new());
        let f = Fake::with(&[(3, "AAA", true)]);
        f.markers.lock().unwrap().insert("AAA".into(), Marker { tick_ms: TICK + 9_000_000, ..mk("AAA", BOOT) });
        assert!(!take_at(&reg, &f, "AAA", 3, BOOT).unwrap().unwrap().owns(), "offline now and no marker of this boot: the user's own");
        assert!(f.markers.lock().unwrap().is_empty(), "the stale marker was deleted");
        assert_eq!(f.offline_of("AAA"), Some(true));
        assert!(!f.log().iter().any(|l| l.starts_with("set_offline")));
    }

    #[test]
    fn startup_recovery_never_touches_a_disk_this_process_holds() {
        let reg = Arc::new(Registry::new());
        let f = Fake::with(&[(3, "AAA", false)]);
        let _g = take(&reg, &f, "AAA").unwrap().unwrap();
        let out = recover_stale(&reg, f.as_ref(), f.as_ref(), b(BOOT));
        assert_eq!(out, vec![Recovered::InUse("AAA".into())]);
        assert_eq!(f.offline_of("AAA"), Some(true));
    }

    #[test]
    fn a_second_run_on_a_disk_a_live_run_holds_is_refused_and_touches_nothing() {
        let reg = Arc::new(Registry::new());
        let other_process = Arc::new(Registry::new());
        let f = Fake::with(&[(3, "AAA", false)]);
        let g = take(&reg, &f, "AAA").unwrap().unwrap();
        let calls = f.log().len();
        let e = take(&other_process, &f, "AAA").err().expect("refused");
        assert!(e.starts_with("Refused") && e.contains("already holds"), "{e}");
        assert_eq!(f.log().len(), calls, "no marker rewrite, no offline or online call");
        assert_eq!(f.markers.lock().unwrap()["AAA"].pid, std::process::id());
        assert_eq!(f.offline_of("AAA"), Some(true), "the first run's disk stays offline");
        drop(g);
        assert!(take(&other_process, &f, "AAA").unwrap().is_some(), "free again once the first run is done");
    }

    #[test]
    fn a_disk_number_that_moved_or_an_uninspectable_disk_refuses_before_anything_is_changed() {
        let reg = Arc::new(Registry::new());
        let f = Fake::with(&[(7, "AAA", false)]);
        let e = take_at(&reg, &f, "AAA", 3, BOOT).err().unwrap();
        assert!(e.starts_with("Refused") && e.contains("now PhysicalDrive7, not the PhysicalDrive3"), "{e}");
        *f.unsure.lock().unwrap() = true;
        let e = take_at(&reg, &f, "AAA", 7, BOOT).err().unwrap();
        assert!(e.starts_with("Refused") && e.contains("could not be inspected"), "{e}");
        assert!(f.log().is_empty(), "no marker, no offline: {:?}", f.log());
        // A restore is not held up by the same flaky disk.
        *f.unsure.lock().unwrap() = false;
        let g = take_at(&reg, &f, "AAA", 7, BOOT).unwrap().unwrap();
        *f.unsure.lock().unwrap() = true;
        drop(g);
        assert_eq!(f.offline_of("AAA"), Some(false));
    }

    #[test]
    fn the_ioctl_payloads_are_the_documented_ones_and_never_persistent() {
        assert_eq!(IOCTL_DISK_SET_DISK_ATTRIBUTES, (7 << 16) | (3 << 14) | (0x3d << 2), "CTL_CODE(DISK, 0x3d, BUFFERED, READ|WRITE)");
        assert_eq!(IOCTL_DISK_GET_DISK_ATTRIBUTES, (7 << 16) | (0x3c << 2), "CTL_CODE(DISK, 0x3c, BUFFERED, ANY)");
        for offline in [true, false] {
            let b = set_attributes_input(offline);
            assert_eq!(u32::from_le_bytes(b[0..4].try_into().unwrap()), 40, "Version is the struct size");
            assert_eq!(b[4], 0, "Persist is FALSE");
            assert_eq!(u64::from_le_bytes(b[8..16].try_into().unwrap()), u64::from(offline), "Attributes");
            assert_eq!(u64::from_le_bytes(b[16..24].try_into().unwrap()), DISK_ATTRIBUTE_OFFLINE, "the mask is the offline bit only");
            assert!(b[24..].iter().all(|&x| x == 0));
        }
        let mut reply = [0u8; 16];
        reply[8] = 3; // offline | read-only
        assert_eq!(parse_get_attributes(&reply, 16).unwrap() & DISK_ATTRIBUTE_OFFLINE, 1);
        assert!(parse_get_attributes(&reply, 8).is_err());
    }

    #[test]
    fn console_events_stop_the_run_and_close_events_always_put_the_disk_back() {
        assert_eq!(console_event_plan(0, false), (true, false, 1), "first Ctrl+C: stop cleanly, the run restores itself");
        assert_eq!(console_event_plan(1, false), (true, false, 1), "first Ctrl+Break the same");
        assert_eq!(console_event_plan(0, true), (true, true, 0), "a second Ctrl+C waits the same bounded drain, then falls through");
        for ev in [2, 5, 6] {
            assert_eq!(console_event_plan(ev, false), (true, true, 1), "event {ev}: stop and restore");
            assert_eq!(console_event_plan(ev, true), (true, true, 1), "event {ev} after a Ctrl+C still restores");
        }
    }

    #[test]
    fn an_unelevated_process_never_creates_the_marker_folder() {
        assert!(refuse_unelevated(true, false).is_err());
        assert!(refuse_unelevated(true, true).is_ok());
        assert!(refuse_unelevated(false, false).is_ok(), "looking is fine");
        // The check must come before anything under ProgramData is created or even inspected.
        let src = include_str!("offline.rs");
        let f = &src[src.find("fn secure_marker_dir").unwrap()..];
        let (check, first_use) = (f.find("refuse_unelevated(create, is_elevated())").unwrap(), f.find("known_program_data()?").unwrap());
        assert!(check < first_use);
        assert!(f.find("ensure_admin_only_dir(&base)").unwrap() > check, "the base folder is only made after the check");
    }

    #[test]
    fn markers_live_in_an_admin_only_folder_never_a_user_writable_one() {
        // Source check (the folder helpers themselves are tested in admin_dir / pawnio_ram): the production store must be
        // built from the admin-only helpers, and no user-data folder may appear.
        let src = include_str!("offline.rs");
        let prod = &src[..src.find("#[cfg(test)]\nmod tests").or_else(|| src.find("#[cfg(test)]\r\nmod tests")).unwrap()];
        assert!(prod.contains("ensure_admin_only_dir(&dir)") && prod.contains("verify_program_data_root(&pd)"));
        for bad in ["LOCALAPPDATA", "APPDATA", "temp_dir", "app_local_data_dir"] {
            assert!(!prod.contains(bad), "production code must not name {bad}");
        }
    }

    #[test]
    fn the_runner_only_offlines_for_writable_raw_targets() {
        // The call sits in the Windows raw-write check, which the runner reaches only when some test writes.
        let runner = include_str!("runner.rs");
        let i = runner.find("sys::lock_raw_target_volumes").expect("call site");
        assert!(runner[..i].rfind("if writable").is_some_and(|w| i - w < 200), "the lock call must sit directly under `if writable`");
    }

    mod files {
        use super::*;

        fn store(tag: &str) -> Option<(FileMarkers, PathBuf)> {
            let d = crate::bench::scratch_dir(tag)?;
            Some((FileMarkers::new(d.join("offline-markers")), d))
        }

        #[test]
        fn markers_round_trip_by_serial_and_the_file_name_hides_nothing_unsafe() {
            let Some((s, d)) = store("offline-markers") else { return };
            let m = Marker { sanitize: None, want: None, hold: None, serial: "WD-WX\\12/3".into(), model: "M".into(), pid: 7, started_ms: 9, boot_ms: 5, tick_ms: 1, disk_number: 2, serial_hash: String::new(), nsid: None, boot_id: String::new(), proc_start: 0 };
            s.put(&m).unwrap();
            let names: Vec<_> = std::fs::read_dir(d.join("offline-markers")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
            assert_eq!(names.len(), 1, "no temp file left behind: {names:?}");
            assert!(names[0].ends_with(".json") && names[0].chars().all(|c| c.is_ascii_hexdigit() || c == '.' || c == 'j' || c == 's' || c == 'o' || c == 'n'), "{names:?}");
            assert_eq!(s.get("wd-wx\\12/3").unwrap(), Some(m.clone()), "case-insensitive");
            assert_eq!(s.all().unwrap(), vec![m.clone()]);
            s.put(&Marker { pid: 8, ..m.clone() }).unwrap();
            assert_eq!(s.get(&m.serial).unwrap().unwrap().pid, 8, "replaced");
            s.remove(&m.serial).unwrap();
            s.remove(&m.serial).unwrap(); // second remove is fine
            assert!(s.all().unwrap().is_empty());
            let _ = std::fs::remove_dir_all(&d);
        }

        #[test]
        fn an_unreadable_marker_still_names_its_disk_and_a_stray_file_is_ignored() {
            let Some((s, d)) = store("offline-markers-bad") else { return };
            let dir = d.join("offline-markers");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(format!("{}.json", hex("SER1"))), b"{ not json").unwrap();
            std::fs::write(dir.join("readme.txt"), b"x").unwrap();
            std::fs::write(dir.join("zz.json"), b"{}").unwrap(); // name is not hex: skipped
            let all = s.all().unwrap();
            assert_eq!(all.len(), 1);
            assert_eq!((all[0].serial.as_str(), all[0].pid), ("SER1", 0));
            let _ = std::fs::remove_dir_all(&d);
        }

        #[test]
        fn the_per_serial_lock_is_exclusive_and_released_on_drop() {
            let Some((s, d)) = store("offline-markers-lock") else { return };
            let a = s.lock("SER-1").unwrap().expect("first holder");
            assert!(s.lock("ser-1").unwrap().is_none(), "same serial, any case: held");
            assert!(s.lock("SER-2").unwrap().is_some(), "another serial is free");
            drop(a);
            assert!(s.lock("SER-1").unwrap().is_some(), "released when the holder is gone");
            let _ = std::fs::remove_dir_all(&d);
        }

        /// A marker write must never write through a link someone planted in the folder (the app is elevated).
        #[cfg(unix)]
        #[test]
        fn a_planted_link_is_never_written_through() {
            let Some((s, d)) = store("offline-markers-link") else { return };
            let dir = d.join("offline-markers");
            std::fs::create_dir_all(&dir).unwrap();
            let victim = d.join("victim.txt");
            std::fs::write(&victim, b"original").unwrap();
            // Links at the old temp name and at the marker's own name.
            std::os::unix::fs::symlink(&victim, dir.join(format!("{}.tmp", hex("AAA")))).unwrap();
            std::os::unix::fs::symlink(&victim, dir.join(format!("{}.json", hex("AAA")))).unwrap();
            s.put(&Marker { sanitize: None, want: None, hold: None, serial: "AAA".into(), model: String::new(), pid: 1, started_ms: 1, boot_ms: 1, tick_ms: 1, disk_number: 1, serial_hash: String::new(), nsid: None, boot_id: String::new(), proc_start: 0 }).unwrap();
            assert_eq!(std::fs::read(&victim).unwrap(), b"original", "the victim file was not touched");
            assert!(!is_link(&dir.join(format!("{}.json", hex("AAA")))), "the marker replaced the link, it did not follow it");
            assert_eq!(s.get("AAA").unwrap().unwrap().pid, 1);
            s.remove("AAA").unwrap();
            assert!(victim.exists(), "remove took the marker, not what a link pointed at");
            let _ = std::fs::remove_dir_all(&d);
        }

        #[test]
        fn a_marker_naming_another_serial_than_its_file_is_unreadable() {
            let Some((s, d)) = store("offline-markers-mismatch") else { return };
            let dir = d.join("offline-markers");
            std::fs::create_dir_all(&dir).unwrap();
            let body = serde_json::to_vec(&Marker { sanitize: None, want: None, hold: None, serial: "OTHER".into(), model: "M".into(), pid: 1, started_ms: 1, boot_ms: 5, tick_ms: 1, disk_number: 1, serial_hash: String::new(), nsid: None, boot_id: String::new(), proc_start: 0 }).unwrap();
            std::fs::write(dir.join(format!("{}.json", hex("MINE"))), body).unwrap();
            let m = s.get("MINE").unwrap().unwrap();
            assert_eq!((m.serial.as_str(), m.boot_ms), ("MINE", 0), "the file name decides which disk; the content is not trusted");
            let _ = std::fs::remove_dir_all(&d);
        }

        #[test]
        fn a_missing_folder_has_no_markers() {
            let s = FileMarkers::new(PathBuf::from("/definitely/not/here/offline-markers"));
            assert!(s.all().unwrap().is_empty());
            assert!(s.get("X").unwrap().is_none());
        }
    }

    #[test]
    fn a_format_hold_says_do_not_set_it_online_and_the_app_brings_it_back_only_after_the_check() {
        let reg = Arc::new(Registry::new());
        let f = Fake::with(&[(3, "AAA", false)]);
        let g = take(&reg, &f, "AAA").unwrap().unwrap();
        let e = g.finish_with(Some(HoldReason::FormatChanged)).unwrap_err();
        assert!(e.contains("do not set it online yourself") && !e.contains("Disk Management") && !e.contains("worker"), "{e}");
        assert_eq!(f.offline_of("AAA"), Some(true));
        assert!(f.markers.lock().unwrap().contains_key("AAA"));
        // a failed check keeps it offline
        assert!(reg.bring_online_verified("AAA", || Err("sector size still 4096".into())).is_err());
        assert_eq!(f.offline_of("AAA"), Some(true));
        // a passing check brings it online and clears the marker
        assert!(reg.bring_online_verified("AAA", || Ok(())).is_ok());
        assert_eq!(f.offline_of("AAA"), Some(false));
        assert!(!f.markers.lock().unwrap().contains_key("AAA"));
    }

    #[test]
    fn each_hold_reason_has_its_own_text() {
        assert!(hold_message("S", HoldReason::Workers).contains("may still be writing"));
        assert!(hold_message("S", HoldReason::Panicked).contains("panicked"));
        let u = hold_message("S", HoldReason::FormatUnverified);
        assert!(u.contains("did not verify") && u.contains("Do not set this disk online") && !u.contains("will verify"), "{u}");
    }

    #[test]
    fn a_failed_check_says_why_and_exit_reports_the_real_reason_without_waiting() {
        let reg = Arc::new(Registry::new());
        let f = Fake::with(&[(3, "AAA", false)]);
        let g = take(&reg, &f, "AAA").unwrap().unwrap();
        g.note_hold(Some(HoldReason::FormatUnverified));
        assert_eq!(reg.active_count(), 0, "a held disk is not waited for");
        let _ = g.finish_with(Some(HoldReason::FormatUnverified));
        let lines = reg.restore_all();
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("did not verify") && !lines[0].contains("had not stopped yet"), "{lines:?}");
        assert_eq!(f.offline_of("AAA"), Some(true));

        let f2 = Fake::with(&[(4, "BBB", false)]);
        let g2 = take(&reg, &f2, "BBB").unwrap().unwrap();
        let _ = g2.finish_with(Some(HoldReason::FormatChanged));
        let e = reg.bring_online_verified("BBB", || Err("rescan reports 4096-byte sectors".into())).unwrap_err();
        assert!(e.contains("check") && e.contains("4096-byte") && !e.contains("will verify"), "{e}");
        assert_eq!(f2.offline_of("BBB"), Some(true));
    }

    #[test]
    fn a_format_on_a_disk_the_user_had_offline_raises_a_notice_and_never_brings_it_online() {
        let reg = Arc::new(Registry::new());
        let f = Fake::with(&[(5, "CCC", true)]);
        let g = take(&reg, &f, "CCC").unwrap().unwrap();
        assert!(!g.owns());
        let e = g.finish_with(Some(HoldReason::FormatChanged)).unwrap_err();
        assert!(e.contains("offline before this run") && e.contains("Do not set this disk online"), "{e}");
        assert_eq!(f.offline_of("CCC"), Some(true));
    }

    #[test]
    fn a_panic_after_a_format_reports_the_format_state() {
        let reg = Arc::new(Registry::new());
        let f = Fake::with(&[(6, "DDD", false)]);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let g = take(&reg, &f, "DDD").unwrap().unwrap();
            g.note_hold(Some(HoldReason::FormatUnverified));
            panic!("boom");
        }));
        assert!(r.is_err());
        let fails = reg.take_failures();
        assert!(fails.iter().any(|m| m.contains("did not verify")) && !fails.iter().any(|m| m.contains("Disk Management")), "{fails:?}");
        assert_eq!(f.offline_of("DDD"), Some(true));
    }

    #[test]
    fn a_panic_or_ctrl_c_during_the_purge_shows_the_format_text_through_the_real_hold_path() {
        let reg = Arc::new(Registry::new());
        let f = Fake::with(&[(7, "EEE", false)]);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let g = take(&reg, &f, "EEE").unwrap().unwrap();
            let _: Result<(), ()> = g.with_format_hold(HoldReason::FormatUnverified, None, |_gate| -> Result<(), ()> { assert_eq!(reg.active_count(), 0, "held while the secure erase may be sending"); panic!("boom in the secure erase step") }, |_| true, |_| false, |_| ());
        }));
        assert!(r.is_err());
        let fails = reg.take_failures();
        assert!(fails.iter().any(|m| m.contains("did not verify") && m.contains("Do not set this disk online")) && !fails.iter().any(|m| m.contains("Disk Management") || m.contains("restart Windows")), "{fails:?}");
        assert_eq!(f.offline_of("EEE"), Some(true));
        assert_eq!(f.markers.lock().unwrap().get("EEE").and_then(|m| m.hold.clone()).as_deref(), Some("format"), "the marker carries it across a restart");
    }

    #[test]
    fn the_hold_clears_when_nothing_was_sent_and_stays_when_a_format_may_have_been() {
        let reg = Arc::new(Registry::new());
        let f = Fake::with(&[(8, "FFF", false), (9, "GGG", false)]);
        let g = take(&reg, &f, "FFF").unwrap().unwrap();
        let _ = g.with_format_hold(HoldReason::FormatUnverified, None, |_gate| Err::<(), &str>("refused before sending"), |_| false, |_| false, |s| Box::leak(s.into_boxed_str()) as &str);
        assert!(g.restore().is_ok(), "no hold: a plain restore works");
        let g2 = take(&reg, &f, "GGG").unwrap().unwrap();
        let _ = g2.with_format_hold(HoldReason::FormatUnverified, None, |_gate| Err::<(), &str>("round timed out"), |_| true, |_| false, |s| Box::leak(s.into_boxed_str()) as &str);
        assert!(g2.restore().unwrap_err().contains("did not verify"), "restore() refuses while a hold is set");
        assert_eq!(f.offline_of("GGG"), Some(true));
    }

    #[test]
    fn a_restart_reports_a_format_hold_from_the_marker_without_a_set_online_instruction() {
        let f = Fake::with(&[(10, "HHH", true)]);
        f.markers.lock().unwrap().insert("HHH".into(), Marker { sanitize: None, want: None, hold: Some("format".into()), ..mk("HHH", BOOT) });
        let reg = Registry::new();
        let found = recover_stale(&reg, f.as_ref(), f.as_ref(), b(BOOT));
        let markers: Vec<Marker> = f.markers.lock().unwrap().values().cloned().collect();
        let lines: Vec<String> = found.iter().map(|r| describe(&markers, r)).collect();
        assert!(lines.iter().any(|l| l.contains("Do not set this disk online") && !l.contains("Disk Management")), "{lines:?}");
    }

    #[test]
    fn the_online_advice_branches_on_the_hold() {
        assert!(online_advice(false).contains("Disk Management"));
        assert!(online_advice(true).contains("Do not set this disk online") && !online_advice(true).contains("Disk Management"));
        assert!(HoldReason::FormatWithWorkers.is_format() && !HoldReason::Workers.is_format());
        assert!(hold_message("S", HoldReason::FormatWithWorkers).contains("may still be writing"));
    }

    fn format_marker(f: &Arc<Fake>, serial: &str) {
        f.markers.lock().unwrap().insert(serial.into(), Marker { sanitize: None, want: None, hold: Some("format".into()), ..mk(serial, BOOT) });
    }

    #[test]
    fn a_format_marker_is_never_removed_silently_and_blocks_a_new_run_until_the_check_clears_it() {
        // earlier boot, online and gone: each reports, none removes the marker, and take_offline refuses on it.
        for (serial, offline, boot) in [("EARLY", true, BOOT + 9_000_000), ("ONLN", false, BOOT), ("GONE", false, BOOT)] {
            let f = if serial == "GONE" { Fake::with(&[]) } else { Fake::with(&[(5, serial, offline)]) };
            format_marker(&f, serial);
            let reg = Arc::new(Registry::new());
            let out = recover_stale(&reg, f.as_ref(), f.as_ref(), b(boot));
            assert_eq!(out, vec![Recovered::FormatUnverified(serial.into())], "{serial}");
            assert!(f.markers.lock().unwrap().contains_key(serial), "{serial}: the marker stays");
            let markers: Vec<Marker> = f.markers.lock().unwrap().values().cloned().collect();
            let line = describe(&markers, &out[0]);
            assert!(line.contains("format state unverified") && line.contains("Do not set this disk online") && !line.contains("Disk Management"), "{line}");
            if serial != "GONE" {
                let e = take_at(&reg, &f, serial, 5, boot).err().expect("refused");
                assert!(e.contains("state unverified") && !e.contains("Disk Management"), "{e}");
                assert!(f.markers.lock().unwrap().contains_key(serial));
                assert_eq!(f.offline_of(serial), Some(offline), "the disk was not touched");
            }
        }
    }

    #[test]
    fn only_a_passed_check_clears_a_format_marker_and_brings_the_disk_online() {
        let f = Fake::with(&[(6, "CHK", true)]);
        format_marker(&f, "CHK");
        let reg = Registry::new();
        let e = check_format_marker(&reg, f.as_ref(), f.as_ref(), "CHK", T0, |_, _, _| Err("sector size still 4096".into())).unwrap_err();
        assert!(e.contains("sector size still 4096") && e.contains("Do not set this disk online") && !e.contains("Disk Management"), "{e}");
        assert!(f.markers.lock().unwrap().contains_key("CHK") && f.offline_of("CHK") == Some(true));
        assert!(check_format_marker(&reg, f.as_ref(), f.as_ref(), "NOPE", T0, |_, _, _| Ok(())).is_err());
        assert_eq!(check_format_marker(&reg, f.as_ref(), f.as_ref(), "CHK", T0, |d, k, _| { assert_eq!(d, 6); assert_eq!(k, "format"); Ok(()) }), Ok(Was::Offline));
        assert!(!f.markers.lock().unwrap().contains_key("CHK") && f.offline_of("CHK") == Some(false));
        // now a new run is allowed again
        assert!(take_at(&Arc::new(Registry::new()), &f, "CHK", 6, BOOT).is_ok());
    }

    #[test]
    fn a_moved_disk_keeps_the_format_hold_and_the_marker_and_a_restart_says_so() {
        let reg = Arc::new(Registry::new());
        let f = Fake::with(&[(7, "MOV", false)]);
        let g = take(&reg, &f, "MOV").unwrap().unwrap();
        let _ = g.with_format_hold(HoldReason::FormatUnverified, None, |_gate| Err::<(), &str>("round timed out"), |_| true, |_| false, |s| Box::leak(s.into_boxed_str()) as &str);
        // the disk is renumbered before the check's restore
        f.disks.lock().unwrap()[0].number = 12;
        g.shared.run_over.store(true, std::sync::atomic::Ordering::Release);
        let r = reg.bring_online_verified("MOV", || Ok(()));
        assert_eq!(r, Ok(Was::Moved));
        assert_eq!(f.offline_of("MOV"), Some(true), "left alone");
        assert_eq!(f.markers.lock().unwrap().get("MOV").and_then(|m| m.hold.clone()).as_deref(), Some("format"), "the marker still says format");
        drop(g); // the run is gone: its lock is released
        let reg2 = Registry::new();
        assert_eq!(recover_stale(&reg2, f.as_ref(), f.as_ref(), b(BOOT)), vec![Recovered::FormatUnverified("MOV".into())]);
        assert!(reg.notices().iter().all(|n| n.text.contains("Do not set this disk online") || !n.text.contains("Disk Management")), "{:?}", reg.notices());
    }

    /// The in-send gate's answer, read through the production `with_format_hold`: the gate runs inside the purge closure, which
    /// then stops without sending anything.
    fn in_send_answer(g: &OfflineGuard) -> Result<(), String> {
        let mut answer = None;
        let _ = g.with_format_hold(
            HoldReason::FormatUnverified,
            None,
            |gate| {
                answer = Some(gate());
                Err::<(), String>("stopped before the secure erase step".into())
            },
            |_| false,
            |_| false,
            |s| s,
        );
        answer.expect("the purge closure ran the gate")
    }

    #[test]
    fn the_windows_in_send_gate_passes_for_the_held_disk_while_it_is_offline_with_no_volume() {
        let reg = Arc::new(Registry::new());
        let f = Fake::with(&[(8, "RF", false)]);
        let g = take(&reg, &f, "RF").unwrap().unwrap();
        assert_eq!(in_send_answer(&g), Ok(()), "the held disk, offline, with no volume, may be formatted");
    }

    #[test]
    fn the_windows_in_send_gate_refuses_a_disk_that_has_a_volume_now() {
        let reg = Arc::new(Registry::new());
        let f = Fake::with(&[(8, "RF", false)]);
        let g = take(&reg, &f, "RF").unwrap().unwrap();
        *f.volumes.lock().unwrap() = vec!["\\\\?\\Volume{1111}\\".into()];
        let why = in_send_answer(&g).expect_err("a volume on the disk refuses");
        assert!(why.contains("1 volume(s)") && why.contains("disk 8"), "{why}");
    }

    #[test]
    fn the_windows_in_send_gate_refuses_a_disk_that_is_no_longer_offline() {
        let reg = Arc::new(Registry::new());
        let f = Fake::with(&[(8, "RF", false)]);
        let g = take(&reg, &f, "RF").unwrap().unwrap();
        f.disks.lock().unwrap().iter_mut().find(|d| d.serial == "RF").unwrap().offline = false;
        let why = in_send_answer(&g).expect_err("an online disk refuses");
        assert!(why.contains("no longer offline"), "{why}");
    }

    #[test]
    fn the_windows_in_send_gate_refuses_a_serial_that_now_sits_on_another_disk_number() {
        let reg = Arc::new(Registry::new());
        let f = Fake::with(&[(8, "RF", false)]);
        let g = take(&reg, &f, "RF").unwrap().unwrap();
        f.disks.lock().unwrap().iter_mut().find(|d| d.serial == "RF").unwrap().number = 9;
        let why = in_send_answer(&g).expect_err("a moved serial refuses");
        assert!(why.contains("now on disk 9") && why.contains("held disk 8"), "{why}");
    }

    #[test]
    fn the_windows_in_send_gate_refuses_when_another_disk_cannot_be_inspected() {
        let reg = Arc::new(Registry::new());
        let f = Fake::with(&[(8, "RF", false)]);
        let g = take(&reg, &f, "RF").unwrap().unwrap();
        *f.unsure.lock().unwrap() = true;
        let why = in_send_answer(&g).expect_err("an uninspectable disk makes the strict find refuse");
        assert!(why.contains("could not be inspected"), "{why}");
    }

    #[test]
    fn a_failed_restore_after_a_passed_check_still_says_retry_mapio_never_disk_management() {
        let reg = Arc::new(Registry::new());
        let f = Fake::with(&[(8, "RF", false)]);
        let g = take(&reg, &f, "RF").unwrap().unwrap();
        let _ = g.with_format_hold(HoldReason::FormatUnverified, None, |_gate| Err::<(), &str>("x"), |_| true, |_| false, |s| Box::leak(s.into_boxed_str()) as &str);
        *f.online_failures_left.lock().unwrap() = 99;
        g.shared.run_over.store(true, std::sync::atomic::Ordering::Release);
        let e = reg.bring_online_verified("RF", || Ok(())).unwrap_err();
        assert!(e.contains("verify-and-bring-online") && !e.contains("Disk Management") && !e.contains("Set-Disk"), "{e}");
        assert!(reg.notices().iter().all(|n| !n.text.contains("Disk Management")), "{:?}", reg.notices());
        assert_eq!(f.markers.lock().unwrap().get("RF").and_then(|m| m.hold.clone()).as_deref(), Some("format"));
    }

    #[test]
    fn a_marker_that_cannot_be_written_stops_the_format_before_it_is_sent() {
        let reg = Arc::new(Registry::new());
        let f = Fake::with(&[(9, "PF", false)]);
        let g = take(&reg, &f, "PF").unwrap().unwrap();
        *f.put_fails.lock().unwrap() = true;
        let mut ran = false;
        let r = g.with_format_hold(HoldReason::FormatUnverified, None, |_gate| { ran = true; Ok::<(), String>(()) }, |_| true, |_| false, |s| s);
        assert!(!ran, "the purge closure must not run");
        assert!(r.unwrap_err().contains("nothing was sent"));
    }

    #[test]
    fn restore_all_after_a_format_hold_says_the_format_text_and_leaves_the_disk_offline() {
        // The Ctrl+C / exit path.
        let reg = Arc::new(Registry::new());
        let f = Fake::with(&[(11, "CC", false)]);
        let g = take(&reg, &f, "CC").unwrap().unwrap();
        let _ = g.with_format_hold(HoldReason::FormatUnverified, None, |_gate| Err::<(), &str>("interrupted"), |_| true, |_| false, |s| Box::leak(s.into_boxed_str()) as &str);
        let out = reg.restore_all();
        assert!(out.len() == 1 && out[0].contains("did not verify") && out[0].contains("Do not set this disk online") && !out[0].contains("run had not stopped") && !out[0].contains("Disk Management"), "{out:?}");
        assert_eq!(f.offline_of("CC"), Some(true));
        assert_eq!(f.markers.lock().unwrap().get("CC").and_then(|m| m.hold.clone()).as_deref(), Some("format"));
        // a worker hold on top of the format hold keeps the format text and the marker
        g.note_hold(Some(HoldReason::Workers));
        let out = reg.restore_all();
        assert!(out[0].contains("may still be writing") && out[0].contains("Do not set this disk online"), "{out:?}");
        assert_eq!(f.markers.lock().unwrap().get("CC").and_then(|m| m.hold.clone()).as_deref(), Some("format"));
    }

    #[test]
    fn the_restore_gate_is_inside_restore_with_so_no_caller_can_bypass_it() {
        let reg = Arc::new(Registry::new());
        let f = Fake::with(&[(13, "GATE", false)]);
        let g = take(&reg, &f, "GATE").unwrap().unwrap();
        g.note_hold(Some(HoldReason::FormatUnverified));
        let s = g.shared.clone();
        assert!(reg.restore_one(&s).is_err() && reg.restore_with(&s, false).is_err());
        assert_eq!(f.offline_of("GATE"), Some(true));
    }

    #[test]
    fn the_check_needs_a_stopped_run_and_a_format_hold_without_a_worker_flag() {
        let reg = Arc::new(Registry::new());
        let f = Fake::with(&[(20, "H5A", false), (21, "H5B", false)]);
        let g = take(&reg, &f, "H5A").unwrap().unwrap();
        g.note_hold(Some(HoldReason::FormatChanged));
        // run not stopped yet
        assert!(reg.bring_online_verified("H5A", || Ok(())).unwrap_err().contains("has not stopped"));
        g.shared.run_over.store(true, std::sync::atomic::Ordering::Release);
        g.note_hold(Some(HoldReason::FormatWithWorkers));
        assert!(reg.bring_online_verified("H5A", || Ok(())).unwrap_err().contains("not waiting for MapIO's check"));
        g.note_hold(Some(HoldReason::Workers));
        assert!(reg.bring_online_verified("H5A", || Ok(())).is_err());
        let h = take(&reg, &f, "H5B").unwrap().unwrap();
        assert!(reg.bring_online_verified("H5B", || Ok(())).is_err(), "no hold at all");
        h.note_hold(Some(HoldReason::SanitizeUnverified));
        h.shared.run_over.store(true, std::sync::atomic::Ordering::Release);
        assert!(reg.bring_online_verified("H5B", || Ok(())).is_err(), "a Sanitize hold is not cleared by this path");
        assert_eq!(f.offline_of("H5A"), Some(true));
        assert_eq!(f.offline_of("H5B"), Some(true));
    }

    #[test]
    fn a_sanitize_hold_has_sanitize_wording_everywhere() {
        let reg = Arc::new(Registry::new());
        let f = Fake::with(&[(22, "SAN", false)]);
        let g = take(&reg, &f, "SAN").unwrap().unwrap();
        g.note_hold(Some(HoldReason::SanitizeUnverified));
        let out = reg.restore_all();
        assert!(out[0].contains("Sanitize") && !out[0].contains("secure erase") && !out[0].contains("Disk Management"), "{out:?}");
        assert_eq!(f.markers.lock().unwrap().get("SAN").and_then(|m| m.hold.clone()).as_deref(), Some("sanitize"));
        drop(g);
        drop(reg);
        let markers: Vec<Marker> = f.markers.lock().unwrap().values().cloned().collect();
        let found = recover_stale(&Registry::new(), f.as_ref(), f.as_ref(), b(BOOT));
        let line = describe(&markers, &found[0]);
        assert!(line.contains("Sanitize") && !line.contains("Disk Management"), "{line}");
    }

    #[test]
    fn an_unreadable_marker_is_state_unknown_and_never_removed() {
        let f = Fake::with(&[(23, "UNK", false)]);
        f.markers.lock().unwrap().insert("UNK".into(), Marker { sanitize: None, want: None, hold: Some("unknown".into()), ..mk("UNK", BOOT) });
        let out = recover_stale(&Registry::new(), f.as_ref(), f.as_ref(), b(BOOT));
        assert_eq!(out, vec![Recovered::FormatUnverified("UNK".into())]);
        assert!(f.markers.lock().unwrap().contains_key("UNK"));
        let markers: Vec<Marker> = f.markers.lock().unwrap().values().cloned().collect();
        let line = describe(&markers, &out[0]);
        assert!(line.contains("state unknown") && !line.contains("Disk Management"), "{line}");
        assert!(take_at(&Arc::new(Registry::new()), &f, "UNK", 23, BOOT).is_err());
    }

    #[test]
    fn a_disk_the_user_had_offline_is_not_owned_so_no_format_is_sent_to_it() {
        let reg = Arc::new(Registry::new());
        let f = Fake::with(&[(24, "USR", true)]);
        let g = take(&reg, &f, "USR").unwrap().unwrap();
        assert!(!g.owns(), "the runner refuses a secure erase when the guard does not own the offline");
    }

    #[test]
    fn the_reading_before_a_sanitize_is_in_the_marker_before_the_send_and_goes_when_nothing_was_sent() {
        use crate::purge::{sanitize::{Armed, SanitizeAction}, SanitizeReading};
        let armed = Armed { action: SanitizeAction::Block, before: SanitizeReading { sos: 1, scdw10: 2, ..Default::default() } };
        for sent in [true, false] {
            let f = Fake::with(&[(7, "ARM", false)]);
            let reg = Arc::new(Registry::new());
            let g = take(&reg, &f, "ARM").unwrap().unwrap();
            g.plan_sanitize(Some(armed));
            let mut seen = None;
            let _ = g.with_format_hold(HoldReason::SanitizeUnverified, None, |_gate| { seen = f.markers.lock().unwrap().get("ARM").and_then(|m| m.sanitize); Err::<(), &str>("x") }, |_| sent, |_| false, |s| Box::leak(s.into_boxed_str()) as &str);
            assert_eq!(seen, Some(armed), "recorded before the send");
            assert_eq!(f.markers.lock().unwrap().get("ARM").and_then(|m| m.sanitize), sent.then_some(armed));
        }
    }

    #[test]
    fn a_sanitize_planned_before_the_send_tags_the_hold_and_the_check_gets_the_marker_kind() {
        let reg = Arc::new(Registry::new());
        let f = Fake::with(&[(30, "PLN", false)]);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let g = take(&reg, &f, "PLN").unwrap().unwrap();
            let _: Result<(), ()> = g.with_format_hold(HoldReason::SanitizeUnverified, None, |_gate| -> Result<(), ()> { panic!("boom in the Sanitize") }, |_| true, |_| false, |_| ());
        }));
        assert!(r.is_err());
        assert_eq!(f.markers.lock().unwrap().get("PLN").and_then(|m| m.hold.clone()).as_deref(), Some("sanitize"));
        let fails = reg.take_failures();
        assert!(fails.iter().any(|m| m.contains("Sanitize")) && !fails.iter().any(|m| m.contains("secure erase")), "{fails:?}");
        drop(reg);
        let mut seen = String::new();
        let e = check_format_marker(&Registry::new(), f.as_ref(), f.as_ref(), "PLN", T0, |_, k, _| { seen = k.to_string(); Err("Sanitize Status log shows 2".into()) }).unwrap_err();
        assert_eq!(seen, "sanitize");
        assert!(e.contains("Sanitize") && !e.contains("secure erase") && !e.contains("Disk Management"), "{e}");
        assert!(f.markers.lock().unwrap().contains_key("PLN"));
        let e = take_at(&Arc::new(Registry::new()), &f, "PLN", 30, BOOT).err().unwrap();
        assert!(e.contains("Sanitize") && !e.contains("a secure erase"), "{e}");
    }

    fn want(l: u8, b: u32) -> Want {
        Want { lbaf: l, bytes: b, ident: "IDENT".into() }
    }

    #[test]
    fn the_hold_records_the_requested_format_and_clears_it_with_the_hold() {
        let reg = Arc::new(Registry::new());
        let f = Fake::with(&[(7, "WNT", false), (8, "WN2", false)]);
        let g = take(&reg, &f, "WNT").unwrap().unwrap();
        let _ = g.with_format_hold(HoldReason::FormatUnverified, Some(want(0, 512)), |_gate| Err::<(), &str>("round timed out"), |_| true, |_| false, |s| Box::leak(s.into_boxed_str()) as &str);
        let m = f.markers.lock().unwrap().get("WNT").cloned().unwrap();
        assert_eq!((m.hold.as_deref(), m.want), (Some("format"), Some(want(0, 512))), "recorded before/with the send, kept when it may have been sent");
        let g2 = take(&reg, &f, "WN2").unwrap().unwrap();
        let _ = g2.with_format_hold(HoldReason::FormatUnverified, Some(want(1, 4096)), |_gate| Err::<(), &str>("refused"), |_| false, |_| false, |s| Box::leak(s.into_boxed_str()) as &str);
        let m = f.markers.lock().unwrap().get("WN2").cloned().unwrap();
        assert_eq!((m.hold, m.want), (None, None), "nothing sent: hold and want are cleared");
    }

    fn held_after_a_failed_change(f: &Arc<Fake>, reg: &Arc<Registry>, serial: &str, w: Want) {
        let g = take(reg, f, serial).unwrap().unwrap();
        let _ = g.with_format_hold(HoldReason::FormatUnverified, Some(w), |_gate| Err::<(), &str>("wait for the new size timed out"), |_| true, |_| false, |s| Box::leak(s.into_boxed_str()) as &str);
        let _ = g.finish_with(Some(HoldReason::FormatUnverified)); // the run is over; the disk stays held with its marker
    }

    #[test]
    fn the_verify_button_works_in_the_same_process_after_a_failed_change_and_checks_the_asked_format() {
        let reg = Arc::new(Registry::new());
        let f = Fake::with(&[(40, "BTN", false)]);
        held_after_a_failed_change(&f, &reg, "BTN", want(0, 512));
        assert!(!reg.holds("BTN") && reg.awaiting_check("BTN"), "a held disk whose run is over is not a running hold");
        let ws = |_: u32| Ok("BTN".to_string());
        let calls = std::cell::RefCell::new(Vec::new());
        // the drive still reports the old format: the check fails before any rescan, and the disk and marker stay
        let e = verify_marker_auto(&reg, f.as_ref(), f.as_ref(), "BTN", T0, ws, |_| Ok(("IDENT".into(), 1, 4096)), |d, s, i, b| { calls.borrow_mut().push(format!("{d} {s} {i} {b}")); Ok(()) }, |_| Ok(())).unwrap_err();
        assert!(e.contains("not the 0") && !e.contains("Disk Management"), "{e}");
        assert!(calls.borrow().is_empty(), "no rescan against the drive's current state: {calls:?}");
        assert!(f.markers.lock().unwrap().contains_key("BTN") && f.offline_of("BTN") == Some(true));
        // the drive reports what was asked: verified against the asked size, then online and the marker gone
        let r = verify_marker_auto(&reg, f.as_ref(), f.as_ref(), "BTN", T0, ws, |_| Ok(("IDENT".into(), 0, 512)), |d, s, i, b| { calls.borrow_mut().push(format!("{d} {s} {i} {b}")); Ok(()) }, |_| Ok(()));
        assert!(r.is_ok(), "{r:?}");
        assert_eq!(calls.borrow().as_slice(), ["40 BTN IDENT 512"]);
        assert!(!f.markers.lock().unwrap().contains_key("BTN") && f.offline_of("BTN") == Some(false));
    }

    #[test]
    fn the_windows_serial_and_the_recorded_identify_serial_are_checked_before_anything_else() {
        let reg = Registry::new();
        let f = Fake::with(&[(41, "SER", true)]);
        f.markers.lock().unwrap().insert("SER".into(), Marker { hold: Some("format".into()), want: Some(want(0, 512)), ..mk("SER", BOOT) });
        let never = |_: u32, _: &str, _: &str, _: u32| -> Result<(), String> { panic!("no rescan") };
        // another disk's Windows serial: the drive state is not even read
        let e = verify_marker_auto(&reg, f.as_ref(), f.as_ref(), "SER", T0, |_| Ok("OTHER".into()), |_| panic!("state read"), never, |_| Ok(())).unwrap_err();
        assert!(e.contains("OTHER") && e.contains("nothing was sent"), "{e}");
        // the Identify serial is not the one recorded with the Format: no rescan
        let e = verify_marker_auto(&reg, f.as_ref(), f.as_ref(), "SER", T0, |_| Ok("SER".into()), |_| Ok(("ANOTHER".into(), 0, 512)), never, |_| Ok(())).unwrap_err();
        assert!(e.contains("not the") && e.contains("IDENT"), "{e}");
        assert!(f.markers.lock().unwrap().contains_key("SER") && f.offline_of("SER") == Some(true));
    }

    #[test]
    fn a_marker_from_a_restart_with_no_recorded_format_checks_the_current_state_and_a_sanitize_needs_its_status() {
        let reg = Registry::new();
        let f = Fake::with(&[(42, "OLD1", true), (43, "SAN2", true)]);
        f.markers.lock().unwrap().insert("OLD1".into(), Marker { hold: Some("format".into()), ..mk("OLD1", BOOT) });
        f.markers.lock().unwrap().insert("SAN2".into(), Marker { hold: Some("sanitize".into()), ..mk("SAN2", BOOT) });
        let l = list_unverified(f.as_ref()).unwrap();
        assert_eq!(l.len(), 2);
        let calls = std::cell::RefCell::new(Vec::new());
        let r = verify_marker_auto(&reg, f.as_ref(), f.as_ref(), "OLD1", T0, |_| Ok("OLD1".into()), |_| Ok(("ID".into(), 1, 4096)), |d, s, i, b| { calls.borrow_mut().push(format!("{d} {s} {i} {b}")); Ok(()) }, |_| panic!("no sanitize log for a format marker"));
        assert!(r.is_ok());
        assert_eq!(calls.borrow().as_slice(), ["42 OLD1 ID 4096"]);
        let e = verify_marker_auto(&reg, f.as_ref(), f.as_ref(), "SAN2", T0, |_| Ok("SAN2".into()), |_| Ok(("ID2".into(), 1, 4096)), |_, _, _, _| Ok(()), |_| Err("status 2".into())).unwrap_err();
        assert!(e.contains("status 2") && e.contains("Sanitize") && !e.contains("Disk Management"), "{e}");
        assert!(f.markers.lock().unwrap().contains_key("SAN2") && f.offline_of("SAN2") == Some(true));
        assert!(verify_marker_auto(&reg, f.as_ref(), f.as_ref(), "SAN2", T0, |_| Ok("SAN2".into()), |_| Ok(("ID2".into(), 1, 4096)), |_, _, _, _| Ok(()), |_| Ok(())).is_ok());
        // a state read that fails is a failed check
        f.markers.lock().unwrap().insert("OLD1".into(), Marker { hold: Some("format".into()), ..mk("OLD1", BOOT) });
        f.disks.lock().unwrap()[0].offline = true;
        assert!(verify_marker_auto(&reg, f.as_ref(), f.as_ref(), "OLD1", T0, |_| Ok("OLD1".into()), |_| Err("no Identify".into()), |_, _, _, _| Ok(()), |_| Ok(())).is_err());
        assert!(f.markers.lock().unwrap().contains_key("OLD1"));
    }
}

#[cfg(test)]
mod marker_spelling_tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mapio-marker-spelling-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn marker(serial: &str, pid: u32) -> Marker {
        Marker {
            sanitize: None,
            want: None,
            hold: Some("format".into()),
            serial: serial.into(),
            model: "Test".into(),
            pid,
            started_ms: 5,
            boot_ms: 0,
            tick_ms: 0,
            disk_number: 0,
            serial_hash: String::new(),
            nsid: None,
            boot_id: String::new(),
            proc_start: 0,
        }
    }

    #[test]
    fn a_marker_under_the_legacy_name_is_found_refused_and_never_replaced_for_another_spelling() {
        let d = scratch("legacy");
        let store = FileMarkers::new(d.clone());
        let legacy = d.join(format!("{}.json", legacy_key("A-1")));
        std::fs::write(&legacy, serde_json::to_vec(&marker("A-1", 42)).unwrap()).unwrap();
        let found = store.get("a_1").unwrap().expect("the marker under the legacy name is found for a_1");
        assert_eq!(found.pid, 42);
        assert!(super::super::format_hold::record_refusal(Some(&found)).is_err(), "a hold given a_1 is refused by the marker under A-1");
        assert!(store.create(&marker("a_1", 7)).is_err(), "a second marker is never created over the legacy one");
        store.remove("a_1").unwrap();
        assert!(!legacy.exists(), "remove deletes the marker under its legacy name");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn create_refuses_a_second_marker_for_the_same_serial_and_keeps_the_first() {
        let d = scratch("create");
        let store = FileMarkers::new(d.clone());
        store.create(&marker("A-1", 1)).unwrap();
        let second = store.create(&marker("a_1", 2)).unwrap_err();
        assert!(second.contains("already recorded"), "{second}");
        assert_eq!(store.get("A-1").unwrap().unwrap().pid, 1, "the first marker is kept");
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[cfg(test)]
mod marker_exact_file_tests {
    use super::*;

    fn marker(serial: &str, pid: u32) -> Marker {
        Marker {
            sanitize: None,
            want: None,
            hold: Some("format".into()),
            serial: serial.into(),
            model: "Test".into(),
            pid,
            started_ms: 5,
            boot_ms: 0,
            tick_ms: 0,
            disk_number: 0,
            serial_hash: String::new(),
            nsid: None,
            boot_id: String::new(),
            proc_start: 0,
        }
    }

    #[test]
    fn remove_at_removes_only_the_file_it_names_and_refuses_a_path_outside_the_folder() {
        let d = std::env::temp_dir().join(format!("mapio-remove-at-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let store = FileMarkers::new(d.clone());
        let current = d.join(format!("{}.json", hex(&norm_serial("A-1"))));
        let legacy = d.join(format!("{}.json", legacy_key("A-1")));
        std::fs::write(&current, serde_json::to_vec(&marker("A-1", 1)).unwrap()).unwrap();
        std::fs::write(&legacy, serde_json::to_vec(&marker("A-1", 2)).unwrap()).unwrap();
        let (path, found) = store.locate("a_1").unwrap().expect("a marker is found for another spelling of its serial");
        assert_eq!((path.as_path(), found.pid), (current.as_path(), 1), "the current name is read first");
        assert!(store.remove_at(&d.join("elsewhere.json")).is_err(), "a path outside the marker folder is refused");
        store.remove_at(&path).unwrap();
        assert!(!current.exists(), "the named file is removed");
        assert!(legacy.exists(), "the file under the other spelling is kept");
        assert_eq!(store.get("a_1").unwrap().unwrap().pid, 2, "the kept file is still the marker for the serial");
        let _ = std::fs::remove_dir_all(&d);
    }
}
