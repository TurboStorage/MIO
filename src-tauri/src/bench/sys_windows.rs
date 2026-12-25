use std::fs::{File, OpenOptions};
use std::os::windows::fs::{FileExt, OpenOptionsExt};
use std::path::Path;
const NO_BUFFERING: u32 = 0x2000_0000;
const WRITE_THROUGH: u32 = 0x8000_0000;
const RANDOM_ACCESS: u32 = 0x1000_0000;

/// Windows ties a file to its volume serial and file index with the handle held, so nothing is kept alive.
pub fn release_keep_alive() {}

/// Creates the test file. It must not exist yet: `create_new` also refuses a link someone placed under its name.
/// Returns the file and its identity, which every later open must match.
pub fn create_new(path: &Path, unbuffered: bool, write_through: bool) -> std::io::Result<(File, FileIdent)> {
    let mut flags = RANDOM_ACCESS;
    if unbuffered {
        flags |= NO_BUFFERING;
    }
    if write_through {
        flags |= WRITE_THROUGH;
    }
    let f = OpenOptions::new().read(true).write(true).create_new(true).share_mode(0).custom_flags(flags).open(path)?;
    use std::os::windows::io::AsRawHandle;
    let id = ident(HANDLE(f.as_raw_handle() as _))?;
    Ok((f, id))
}

/// Which file a handle is: volume serial plus file index, and how many names it has. Works on NTFS, ReFS, FAT and
/// RAM disks, whatever drive letter or mount the volume uses.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct FileIdent {
    pub volume: u32,
    pub index: u64,
}
pub fn ident(h: HANDLE) -> std::io::Result<FileIdent> {
    Ok(info(h)?.0)
}
fn info(h: HANDLE) -> std::io::Result<(FileIdent, u32, u32)> {
    use windows::Win32::Storage::FileSystem::{GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION};
    let mut i = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(h, &mut i) }.map_err(|e| std::io::Error::other(format!("could not identify the test file: {e}")))?;
    let id = FileIdent { volume: i.dwVolumeSerialNumber, index: ((i.nFileIndexHigh as u64) << 32) | i.nFileIndexLow as u64 };
    Ok((id, i.dwFileAttributes, i.nNumberOfLinks))
}
/// The handle must be the test file MapIO created, with no other name (no hard link to someone else's file).
pub fn check_ident(h: HANDLE, expected: FileIdent) -> std::io::Result<()> {
    let (got, _, links) = info(h)?;
    if got != expected || links != 1 {
        return Err(std::io::Error::other("the test file was replaced by something else while the run was going; nothing was written to it"));
    }
    Ok(())
}

/// An open handle on the run's test folder, held for the whole run. Without delete sharing, no other program can
/// rename or delete the folder (for example to swap it for a junction) while MapIO works in it.
pub struct DirGuard(HANDLE);
unsafe impl Send for DirGuard {}
impl DirGuard {
    pub(super) fn key(&self) -> std::io::Result<String> {
        ident(self.0).map(|id| format!("{id:?}"))
    }
    pub fn open(dir: &Path) -> std::io::Result<DirGuard> {
        const BACKUP_SEMANTICS: u32 = 0x0200_0000;
        const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        let name = HSTRING::from(dir.as_os_str());
        let h = unsafe { CreateFileW(&name, 0x8000_0000, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(BACKUP_SEMANTICS | OPEN_REPARSE_POINT), None) }
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        let g = DirGuard(h);
        let (_, attrs, _) = info(h)?;
        // 0x10 directory, 0x400 reparse point (junction or link).
        if attrs & 0x10 == 0 || attrs & 0x400 != 0 {
            return Err(std::io::Error::other("the test folder is a link, not a folder MapIO made"));
        }
        Ok(g)
    }
}
impl Drop for DirGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}
pub fn read_at(f: &File, buf: &mut [u8], off: u64) -> std::io::Result<usize> {
    f.seek_read(buf, off)
}
pub fn write_at(f: &File, buf: &[u8], off: u64) -> std::io::Result<usize> {
    f.seek_write(buf, off)
}
/// Linux preadv2 with RWF flags (`Engine::Preadv2`). Windows has no such call: io_knobs refuses the engine before any
/// I/O, so these refuse too rather than run the plain request under that engine's name.
fn rwf_unavailable() -> std::io::Error {
    std::io::Error::other("the preadv2/pwritev2 engine (RWF flags) is Linux only")
}
pub fn read_at_rwf(f: &File, buf: &mut [u8], off: u64, rwf: Option<i32>) -> std::io::Result<usize> {
    match rwf {
        None => read_at(f, buf, off),
        Some(_) => Err(rwf_unavailable()),
    }
}
pub fn write_at_rwf(f: &File, buf: &[u8], off: u64, rwf: Option<i32>) -> std::io::Result<usize> {
    match rwf {
        None => write_at(f, buf, off),
        Some(_) => Err(rwf_unavailable()),
    }
}
pub fn rwf_probe(_f: &File, _flags: i32) -> std::io::Result<()> {
    Err(rwf_unavailable())
}
/// Linux native AIO (`Engine::Libaio`): refused on Windows by io_knobs before any open; this is the port's stub.
pub fn open_libaio_as(_path: &Path, _access: u32, _random_hint: bool, _unbuffered: bool, _write_through: bool, _expect: FileIdent) -> std::io::Result<Port> {
    Err(std::io::Error::other("Engine = libaio is Linux only"))
}
// ---- overlapped I/O: one thread keeps `qd` requests in flight on a completion port
use windows::core::HSTRING;
use windows::Win32::Foundation::{CloseHandle, GetLastError, DuplicateHandle, DUPLICATE_SAME_ACCESS, ERROR_IO_PENDING, ERROR_NOT_ENOUGH_MEMORY, ERROR_TIMEOUT, HANDLE};
use windows::Win32::Storage::FileSystem::{CreateFileW, FlushFileBuffers, ReadFile, WriteFile, FILE_FLAGS_AND_ATTRIBUTES, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
use windows::Win32::System::IO::{CancelSynchronousIo, CreateIoCompletionPort, GetQueuedCompletionStatusEx, OVERLAPPED, OVERLAPPED_ENTRY};
use windows::Win32::System::Threading::{GetCurrentProcess, GetCurrentThread, GetCurrentThreadId};

use super::io_knobs::DEFAULT_REAP_MAX;

pub struct Port {
    pub file: HANDLE,
    pub port: HANDLE,
    /// Requests started and not yet seen to complete. A completion is posted to the port for every started request
    /// (we never set skip-on-success), so this is what `Drop` must drain before the request slots and buffers go.
    ///
    /// A plain `Cell`, not an atomic, on purpose: only the thread that owns the `Port` touches it (the worker that
    /// submits, waits and drops it; a panic unwinds and drops it on that same thread). That holds because `Port` is
    /// `Send` (moved into its worker once) and NOT `Sync` (the `Cell` makes it so; there is no `unsafe impl Sync`, no
    /// `Arc<Port>`, and no `&Port` crosses a thread): the compiler rejects any shared use, and the test
    /// `windows_port_is_send_and_not_sync` stops compiling if someone adds `Sync`. The only state shared with other
    /// threads is `leak`, an `Arc<AtomicBool>`. Keeping the counter a `Cell` keeps an atomic read-modify-write out of the
    /// per-request hot path (`submit` +1, `wait` -n).
    pending: std::cell::Cell<i64>,
    /// Set when `Drop` could not prove every request completed: whoever owns the slots and buffers must leak them.
    leak: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// How long `Drop` waits for cancelled requests (tests shorten it).
    drain_budget: std::time::Duration,
    /// The IoRing engine (`Engine::Ioring`), when this port uses it. Its completions do not come through `port`.
    ring: std::cell::RefCell<Option<super::sys_ioring::Ring>>,
    /// Set for a passthrough port: requests are SCSI READ(16)/WRITE(16) sent with
    /// IOCTL_SCSI_PASS_THROUGH_DIRECT on `file`, completing on the same port as ReadFile/WriteFile would.
    pt: Option<super::nvme_passthrough::PtTarget>,
    /// Passthrough only: how many IOCTLs went pending versus finished inside their own call (see `IssueStats`).
    pt_issue: std::cell::Cell<super::nvme_passthrough::IssueStats>,
    /// Where the submit path reads the time for its start and accept stamps: `Instant::now` in the engine, a
    /// fake clock in tests.
    now: fn() -> std::time::Instant,
    /// Whether the submit path reads the clock when the OS accepts a request (`TestSpec::disable_slat` turns it off).
    accept_stamp: std::cell::Cell<bool>,
    /// The fsync limit for `FlushFileBuffers` on this port (`set_flush_limit`); None waits without limit.
    flush_limit: std::cell::Cell<Option<std::time::Duration>>,
    /// The deadline watcher for `flush_limit`, started by the first flush that has a limit.
    flush_watch: std::cell::RefCell<Option<FlushWatch>>,
}
unsafe impl Send for Port {}
impl Port {
    fn new(file: HANDLE, port: HANDLE) -> Port {
        Port { file, port, pending: std::cell::Cell::new(0), leak: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)), drain_budget: std::time::Duration::from_secs(5), ring: std::cell::RefCell::new(None), pt: None, pt_issue: std::cell::Cell::new(Default::default()), now: std::time::Instant::now, accept_stamp: std::cell::Cell::new(true), flush_limit: std::cell::Cell::new(flush_limit_for(None)), flush_watch: std::cell::RefCell::new(None) }
    }
    /// `TestSpec::disable_slat`: false skips the accept-time clock read, so requests carry no slat/clat split.
    pub fn set_accept_stamp(&self, on: bool) {
        self.accept_stamp.set(on);
    }
    /// Passthrough port: what the submit path saw of its IOCTLs so far, and the plain reason when they did not overlap
    /// at the asked queue depth (None for a file-engine port, or when requests did overlap).
    #[allow(dead_code)] // no caller in the tree yet
    pub fn pt_overlap_verdict(&self, queue_depth: u32) -> Option<String> {
        self.pt?;
        self.pt_issue.get().verdict(queue_depth)
    }
    /// Passthrough port: the IOCTL issue counts so far (None for a file-engine port). Read by the worker when it ends.
    pub fn pt_issue_stats(&self) -> Option<super::nvme_passthrough::IssueStats> {
        self.pt?;
        Some(self.pt_issue.get())
    }
    /// The engine this port runs on, as the result records it.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn variant(&self) -> &'static str {
        if self.ring.borrow().is_some() { "ioring" } else { "iocp" }
    }
    /// The flag `Drop` sets when it could not prove completion; the owner of the slots and buffers checks it.
    pub fn leak_flag(&self) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        self.leak.clone()
    }
    fn note_completed(&self, n: usize) {
        self.pending.set(self.pending.get() - n as i64);
    }
    /// Cancels what is outstanding and takes completions until none is left or the budget runs out. True when drained.
    fn cancel_and_drain(&self) -> bool {
        if self.pending.get() <= 0 {
            return true;
        }
        // SAFETY: `file` is this port's open handle; a null overlapped cancels every request on it.
        unsafe {
            let _ = windows::Win32::System::IO::CancelIoEx(self.file, None);
        }
        let deadline = std::time::Instant::now() + self.drain_budget;
        let mut entries = [OVERLAPPED_ENTRY::default(); 64];
        while self.pending.get() > 0 {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return false;
            }
            let mut n = 0u32;
            // SAFETY: `entries` is a valid buffer of 64 entries; `port` is open.
            let ok = unsafe { GetQueuedCompletionStatusEx(self.port, &mut entries, &mut n as *mut u32, left.as_millis().clamp(1, 100) as u32, false) }.is_ok();
            if ok {
                self.note_completed(entries[..n as usize].iter().filter(|e| !e.lpOverlapped.is_null()).count());
            }
        }
        true
    }
}
impl Drop for Port {
    fn drop(&mut self) {
        if let Some(mut ring) = self.ring.get_mut().take() {
            // IoRing: drain the requests the kernel holds, then close the ring. A failed drain keeps the handles and
            // the ring open (the kernel may still write into the buffers) and tells the owner to leak them.
            if ring.drain(self.drain_budget) {
                drop(ring);
                unsafe {
                    let _ = CloseHandle(self.file);
                }
            } else {
                self.leak.store(true, std::sync::atomic::Ordering::SeqCst);
                std::mem::forget(ring);
            }
            return;
        }
        if !self.cancel_and_drain() {
            // Requests may still own their OVERLAPPED and buffers. Keep the handles open too (closing the file would
            // not stop them) and tell the owner to leak the memory.
            self.leak.store(true, std::sync::atomic::Ordering::SeqCst);
            return;
        }
        unsafe {
            let _ = CloseHandle(self.file);
            let _ = CloseHandle(self.port);
        }
    }
}

/// Checks that no external handle is currently open on `path` (e.g. antivirus, indexer, or a cached reader that
/// would create a data section and serialize non-cached writes). Returns `Ok(true)` if exclusive, `Ok(false)` if
/// another handle is open (`ERROR_SHARING_VIOLATION`), or an error if the file failed `check_ident` / open.
pub fn probe_exclusive(path: &Path, expect: FileIdent) -> std::io::Result<bool> {
    use windows::Win32::Foundation::ERROR_SHARING_VIOLATION;
    let name = HSTRING::from(path.as_os_str());
    unsafe {
        match CreateFileW(&name, 0x8000_0000 | 0x4000_0000, windows::Win32::Storage::FileSystem::FILE_SHARE_MODE(0), None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(NO_BUFFERING), None) {
            Ok(h) => {
                let res = check_ident(h, expect);
                let _ = CloseHandle(h);
                res?;
                Ok(true)
            }
            Err(e) if e.code() == ERROR_SHARING_VIOLATION.into() => Ok(false),
            Err(e) => Err(std::io::Error::other(e.to_string())),
        }
    }
}

thread_local! {
    /// Set by `ReadOnlyShare` while the workers of an existing-file run open the file.
    static SHARE_READ_ONLY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// While alive on this thread, the test-file opens of this module share the file for reading only, so no other program can
/// open it for writing while a test's workers hold it (an existing file MapIO did not create). It is held per test, from the
/// opens to the end of `run_test`: between tests, during the gaps, the file is not held. Known limit: if a worker's port
/// cannot be drained (`buffers_leaked`), its handle is kept open on purpose and keeps the file shared for reading only until
/// MapIO exits, so a writer to that file stays blocked; restart MapIO (the run's restart note already says so).
pub struct ReadOnlyShare;
impl ReadOnlyShare {
    pub fn enter() -> ReadOnlyShare {
        SHARE_READ_ONLY.with(|c| c.set(true));
        ReadOnlyShare
    }
}
impl Drop for ReadOnlyShare {
    fn drop(&mut self) {
        SHARE_READ_ONLY.with(|c| c.set(false));
    }
}
/// The share mode of a test-file open: read and write, or read only under `ReadOnlyShare`.
fn file_share() -> windows::Win32::Storage::FileSystem::FILE_SHARE_MODE {
    if SHARE_READ_ONLY.with(|c| c.get()) { FILE_SHARE_READ } else { FILE_SHARE_READ | FILE_SHARE_WRITE }
}

/// Known cost: share mode 0 briefly keeps every other program (a virus scanner, an indexer) from opening the file while this
/// probe holds it, a few microseconds; it is how another open handle is detected at all.
/// `probe_exclusive` for a file MapIO only reads and did not create: read access only (never asks for write access to a
/// file it may not own), share mode 0, so any other open handle on the file (even a reader) answers `Ok(false)`.
pub fn probe_exclusive_read_only(path: &Path, expect: FileIdent) -> std::io::Result<bool> {
    use windows::Win32::Foundation::ERROR_SHARING_VIOLATION;
    let name = HSTRING::from(path.as_os_str());
    unsafe {
        match CreateFileW(&name, 0x8000_0000, windows::Win32::Storage::FileSystem::FILE_SHARE_MODE(0), None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None) {
            Ok(h) => {
                let res = check_ident(h, expect);
                let _ = CloseHandle(h);
                res?;
                Ok(true)
            }
            Err(e) if e.code() == ERROR_SHARING_VIOLATION.into() => Ok(false),
            Err(e) => Err(std::io::Error::other(e.to_string())),
        }
    }
}

/// What `path` is, read through one handle opened without following a reparse point and with attribute access only
/// (nothing is read from the file, nothing is written, the share mode lets everyone else keep it open). `final_path` is
/// where that handle really is: a junction or mount point anywhere above the file makes it differ from the typed path.
pub fn existing_file_info(path: &Path) -> std::io::Result<super::ExistingFileInfo> {
    use super::{ExistingFileInfo as I, ExistingKind as K};
    use std::os::windows::fs::MetadataExt;
    use windows::Win32::Storage::FileSystem::{GetFileInformationByHandleEx, GetFileType, GetFinalPathNameByHandleW, FileStandardInfo, FILE_STANDARD_INFO, FILE_TYPE_DISK, FILE_SHARE_DELETE, GETFINALPATHNAMEBYHANDLE_FLAGS};
    const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    let other = |kind| I { kind, ident: None, len: 0, links: 0, sparse_or_compressed: false, final_path: None, mtime_ms: 0, valid_data_short: None, mount_hop: None };
    let lm = std::fs::symlink_metadata(path)?;
    if lm.file_attributes() & 0x400 != 0 {
        // A reparse point: a cloud placeholder (OneDrive and similar) is a file to be downloaded, not a link to follow; every
        // other tag (symbolic link, junction, mount point, dedup, WSL) is named a link. The tag decides.
        return Ok(other(if reparse_tag(path).is_some_and(super::is_cloud_reparse_tag) { K::Offline } else { K::Link }));
    }
    // A cloud placeholder (OneDrive and similar): reading it downloads it, so it is not a drive benchmark.
    if lm.file_attributes() & (0x0040_0000 | 0x0004_0000 | 0x1000) != 0 {
        return Ok(other(K::Offline));
    }
    if lm.is_dir() {
        return Ok(other(K::Directory));
    }
    let mtime_ms = lm.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as u64).unwrap_or(0);
    let name = HSTRING::from(path.as_os_str());
    // FILE_READ_ATTRIBUTES only (0x80).
    let h = unsafe { CreateFileW(&name, 0x80, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(OPEN_REPARSE_POINT), None) }.map_err(|e| std::io::Error::other(e.to_string()))?;
    let out = (|| {
        // A device name such as NUL or CON opens fine and is not a disk file.
        if unsafe { GetFileType(h) } != FILE_TYPE_DISK {
            return Ok(other(K::Device));
        }
        let (id, attrs, links) = info(h)?;
        if attrs & 0x400 != 0 {
            return Ok(other(K::Link));
        }
        if attrs & 0x10 != 0 {
            return Ok(other(K::Directory));
        }
        let mut std_info = FILE_STANDARD_INFO::default();
        unsafe { GetFileInformationByHandleEx(h, FileStandardInfo, &mut std_info as *mut _ as *mut core::ffi::c_void, std::mem::size_of::<FILE_STANDARD_INFO>() as u32) }
            .map_err(|e| std::io::Error::other(format!("could not read the file's size and allocation: {e}")))?;
        let len = std_info.EndOfFile.max(0) as u64;
        // 0x200 sparse, 0x800 compressed; allocated clusters below the length are holes or not yet allocated.
        let sparse = attrs & (0x200 | 0x800) != 0 || (std_info.AllocationSize.max(0) as u64) < len;
        let mut buf = vec![0u16; 1024];
        let mut n = unsafe { GetFinalPathNameByHandleW(h, &mut buf, GETFINALPATHNAMEBYHANDLE_FLAGS(0)) } as usize;
        if n >= buf.len() {
            buf = vec![0u16; n + 1];
            n = unsafe { GetFinalPathNameByHandleW(h, &mut buf, GETFINALPATHNAMEBYHANDLE_FLAGS(0)) } as usize;
        }
        let final_path = (n > 0 && n < buf.len()).then(|| std::path::PathBuf::from(String::from_utf16_lossy(&buf[..n])));
        Ok(I { kind: K::Regular, ident: Some(id), len, links, sparse_or_compressed: sparse, final_path, mtime_ms, valid_data_short: valid_data_short(path, len), mount_hop: volume_mount_hop(path) })
    })();
    unsafe {
        let _ = CloseHandle(h);
    }
    out
}

/// The reparse tag of `path` (FindFirstFileW puts it in `dwReserved0` for a reparse point), or None.
fn reparse_tag(path: &Path) -> Option<u32> {
    use windows::Win32::Storage::FileSystem::{FindClose, FindFirstFileW, WIN32_FIND_DATAW};
    let name = HSTRING::from(path.as_os_str());
    let mut data = WIN32_FIND_DATAW::default();
    unsafe {
        let h = FindFirstFileW(&name, &mut data).ok()?;
        let _ = FindClose(h);
    }
    (data.dwFileAttributes & 0x400 != 0).then_some(data.dwReserved0)
}

/// A volume mounted at a folder (no drive letter of its own) can pass the real-path check while the record says the drive
/// letter. `GetVolumePathNameW` names the root of the volume that holds the path: it must be `X:\\` for the typed `X:`.
fn volume_mount_hop(path: &Path) -> Option<String> {
    use windows::Win32::Storage::FileSystem::GetVolumePathNameW;
    let name = HSTRING::from(path.as_os_str());
    let mut buf = vec![0u16; 1024];
    if unsafe { GetVolumePathNameW(&name, &mut buf) }.is_err() {
        return Some("the volume that holds the file could not be identified".into());
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let root = String::from_utf16_lossy(&buf[..end]);
    let typed = path.to_string_lossy();
    let drive_root = format!("{}\\", &typed[..2]);
    (!root.eq_ignore_ascii_case(&drive_root)).then(|| format!("the file is on a volume mounted at {root}, not on {drive_root}"))
}

/// Whether the file's valid data length is shorter than its size (the tail reads zeros without touching the drive):
/// FSCTL_QUERY_FILE_REGIONS asked for the regions that hold valid data (usage 1, which NTFS answers; then usage 2, which ReFS
/// answers and NTFS refuses), summed against the length. None when
/// the volume or the call does not answer; never a guess.
fn valid_data_short(path: &Path, len: u64) -> Option<bool> {
    use windows::Win32::System::IO::DeviceIoControl;
    use windows::Win32::Storage::FileSystem::FILE_SHARE_DELETE;
    const FSCTL_QUERY_FILE_REGIONS: u32 = 0x0009_0284;
    const FILE_REGION_USAGE_VALID_CACHED_DATA: u32 = 1;
    #[repr(C)]
    struct RegionInput {
        offset: i64,
        length: i64,
        usage: u32,
        pad: u32,
    }
    if len == 0 {
        return Some(false);
    }
    let name = HSTRING::from(path.as_os_str());
    unsafe {
        let h = CreateFileW(&name, 0x8000_0000, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None).ok()?;
        let mut out = vec![0u8; 16 + 24 * 64];
        let mut returned = 0u32;
        // NTFS answers usage 1 (valid cached data) and refuses usage 2; ReFS answers usage 2 (valid non-cached data) and
        // refuses usage 1. Ask for 1, then 2, and count only the regions that carry the usage that was asked.
        let mut asked = 0u32;
        let mut ok = None;
        for usage in [FILE_REGION_USAGE_VALID_CACHED_DATA, 2u32] {
            let input = RegionInput { offset: 0, length: len as i64, usage, pad: 0 };
            returned = 0;
            let r = DeviceIoControl(h, FSCTL_QUERY_FILE_REGIONS, Some(&input as *const _ as *const core::ffi::c_void), std::mem::size_of::<RegionInput>() as u32, Some(out.as_mut_ptr() as *mut core::ffi::c_void), out.len() as u32, Some(&mut returned), None);
            if r.is_ok() {
                asked = usage;
                ok = Some(());
                break;
            }
        }
        let _ = CloseHandle(h);
        ok?;
        if (returned as usize) < 16 {
            return None;
        }
        let total_entries = u32::from_le_bytes(out[4..8].try_into().ok()?) as usize;
        let entries = u32::from_le_bytes(out[8..12].try_into().ok()?) as usize;
        if entries < total_entries || 16 + entries * 24 > returned as usize {
            return None; // more regions than the buffer holds: not answered, never guessed
        }
        let mut covered = 0u64;
        for i in 0..entries {
            let at = 16 + i * 24;
            let length = i64::from_le_bytes(out[at + 8..at + 16].try_into().ok()?).max(0) as u64;
            let usage = u32::from_le_bytes(out[at + 16..at + 20].try_into().ok()?);
            // The answer covers the whole range asked for; a region with usage 0 is a stretch with no valid data (a set_len file
            // reports one region of the full size with usage 0), so only regions with the asked usage count as written.
            if usage & asked != 0 {
                covered += length;
            }
        }
        Some(covered < len)
    }
}

/// Refuses a file another program holds open for writing (or without letting readers in). The file is opened for read with
/// `FILE_SHARE_READ` only: any existing handle with write access, or one that did not share reading, is a sharing
/// violation, which is the answer.
pub fn refuse_if_held_by_writer(path: &Path) -> Result<Option<String>, String> {
    use windows::Win32::Foundation::ERROR_SHARING_VIOLATION;
    let name = HSTRING::from(path.as_os_str());
    unsafe {
        match CreateFileW(&name, 0x8000_0000, FILE_SHARE_READ, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None) {
            Ok(h) => {
                let _ = CloseHandle(h);
                Ok(None)
            }
            Err(e) if e.code() == ERROR_SHARING_VIOLATION.into() => Err(format!("\"{}\" is open in another program that is writing to it (or not sharing it for reading). Close that program first; MapIO will not read a file while it is being written.", path.display())),
            Err(e) => Err(format!("could not open \"{}\" for reading: {e}", path.display())),
        }
    }
}

pub fn open_async(path: &Path, write: bool, unbuffered: bool, write_through: bool, expect: FileIdent) -> std::io::Result<Port> {
    let mut flags = RANDOM_ACCESS | FILE_FLAG_OVERLAPPED.0;
    if unbuffered {
        flags |= NO_BUFFERING;
    }
    if write_through {
        flags |= WRITE_THROUGH;
    }
    let access = 0x8000_0000u32 | if write { 0x4000_0000 } else { 0 }; // GENERIC_READ | GENERIC_WRITE
    let name = HSTRING::from(path.as_os_str());
    unsafe {
        let file = CreateFileW(&name, access, file_share(), None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(flags), None).map_err(|e| std::io::Error::other(e.to_string()))?;
        if let Err(e) = check_ident(file, expect) {
            let _ = CloseHandle(file);
            return Err(e);
        }
        let port = match CreateIoCompletionPort(file, None, 0, 1) {
            Ok(p) => p,
            Err(e) => {
                let _ = CloseHandle(file);
                return Err(std::io::Error::other(e.to_string()));
            }
        };
        Ok(Port::new(file, port))
    }
}

/// `open_async` with the access rights and the random-access hint chosen by the caller (`Tuning::open`); the
/// same caching flags, identity check and one completion port per handle (concurrency 1, as DiskSpd).
pub fn open_async_as(path: &Path, access: u32, random_hint: bool, unbuffered: bool, write_through: bool, expect: FileIdent) -> std::io::Result<Port> {
    let mut flags = FILE_FLAG_OVERLAPPED.0;
    if random_hint {
        flags |= RANDOM_ACCESS;
    }
    if unbuffered {
        flags |= NO_BUFFERING;
    }
    if write_through {
        flags |= WRITE_THROUGH;
    }
    let name = HSTRING::from(path.as_os_str());
    unsafe {
        let file = CreateFileW(&name, access, file_share(), None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(flags), None).map_err(|e| std::io::Error::other(e.to_string()))?;
        if let Err(e) = check_ident(file, expect) {
            let _ = CloseHandle(file);
            return Err(e);
        }
        let port = match CreateIoCompletionPort(file, None, 0, 1) {
            Ok(p) => p,
            Err(e) => {
                let _ = CloseHandle(file);
                return Err(std::io::Error::other(e.to_string()));
            }
        };
        Ok(Port::new(file, port))
    }
}

/// `open_sync` with the access rights and the random-access hint chosen by the caller (`Tuning::open`).
pub fn open_sync_as(path: &Path, access: u32, random_hint: bool, unbuffered: bool, write_through: bool, expect: FileIdent) -> std::io::Result<File> {
    let mut flags = if random_hint { RANDOM_ACCESS } else { 0 };
    if unbuffered {
        flags |= NO_BUFFERING;
    }
    if write_through {
        flags |= WRITE_THROUGH;
    }
    let f = OpenOptions::new().access_mode(access).share_mode(file_share().0).custom_flags(flags).open(path)?;
    use std::os::windows::io::AsRawHandle;
    check_ident(HANDLE(f.as_raw_handle() as _), expect)?;
    Ok(f)
}

/// Sets the calling thread's priority (a THREAD_PRIORITY_* value). kernel32 through raw-dylib, so no new
/// windows-crate feature or signature is involved.
pub fn set_thread_priority(level: i32) -> Result<(), String> {
    #[link(name = "kernel32", kind = "raw-dylib")]
    extern "system" {
        fn SetThreadPriority(thread: isize, priority: i32) -> i32;
    }
    use windows::Win32::System::Threading::GetCurrentThread;
    // SAFETY: GetCurrentThread returns the calling thread's pseudo handle; `level` is a plain value.
    let ok = unsafe { SetThreadPriority(GetCurrentThread().0 as isize, level) };
    if ok != 0 {
        Ok(())
    } else {
        Err(format!("Windows refused to set a worker's priority to {level}: {}", std::io::Error::last_os_error()))
    }
}

/// Takes the calling thread and its process out of Windows power throttling (EcoQoS): execution speed and, for the
/// process, timer resolution. Windows throttles a process whose window is hidden or minimized; the app runs that way
/// during a scripted or tray run while the console CLI does not, and QD1 runs on G: measured the app 13% below the
/// same engine run from the CLI. Best effort: an older Windows without these classes keeps its default.
pub fn full_speed_current_thread() -> bool {
    #[repr(C)]
    struct ThrottlingState { version: u32, control_mask: u32, state_mask: u32 }
    #[link(name = "kernel32", kind = "raw-dylib")]
    extern "system" {
        fn SetThreadInformation(thread: isize, class: i32, info: *const core::ffi::c_void, size: u32) -> i32;
        fn SetProcessInformation(process: isize, class: i32, info: *const core::ffi::c_void, size: u32) -> i32;
    }
    use windows::Win32::System::Threading::{GetCurrentProcess, GetCurrentThread};
    const THREAD_POWER_THROTTLING: i32 = 3; // ThreadPowerThrottling
    const PROCESS_POWER_THROTTLING: i32 = 4; // ProcessPowerThrottling
    const EXECUTION_SPEED: u32 = 0x1;
    const IGNORE_TIMER_RESOLUTION: u32 = 0x4;
    let t = ThrottlingState { version: 1, control_mask: EXECUTION_SPEED, state_mask: 0 };
    let p = ThrottlingState { version: 1, control_mask: EXECUTION_SPEED | IGNORE_TIMER_RESOLUTION, state_mask: 0 };
    let size = std::mem::size_of::<ThrottlingState>() as u32;
    // SAFETY: pseudo handles of the calling thread and process; each struct lives across its call and `size` is its size.
    unsafe {
        let a = SetThreadInformation(GetCurrentThread().0 as isize, THREAD_POWER_THROTTLING, &t as *const _ as *const _, size);
        let b = SetProcessInformation(GetCurrentProcess().0 as isize, PROCESS_POWER_THROTTLING, &p as *const _ as *const _, size);
        a != 0 && b != 0
    }
}

/// Windows has QueryThreadCycleTime, so `thread_cycles` reports here.
pub fn thread_cycles_available() -> bool {
    true
}

/// Nothing to calibrate on Windows (the counter is read directly); the probe refuses the run if the read fails now.
pub fn prepare_thread_cycles() -> Result<(), &'static str> {
    super::spec::cycles_probe(thread_cycles)
}

/// CPU cycles the calling thread has used (QueryThreadCycleTime; interrupt and DPC cycles are not charged to
/// threads); None if Windows refused.
pub fn thread_cycles() -> Option<u64> {
    #[link(name = "kernel32", kind = "raw-dylib")]
    extern "system" {
        fn QueryThreadCycleTime(thread: isize, cycles: *mut u64) -> i32;
    }
    use windows::Win32::System::Threading::GetCurrentThread;
    let mut c = 0u64;
    // SAFETY: the pseudo handle of the calling thread; `c` is a live local the call writes.
    let ok = unsafe { QueryThreadCycleTime(GetCurrentThread().0 as isize, &mut c) };
    (ok != 0).then_some(c)
}

/// What a TRIM call reported: the method, and for FSCTL_FILE_LEVEL_TRIM the number of ranges the OS processed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrimCall {
    pub method: &'static str,
    pub ranges_processed: Option<u32>,
}

/// Enables SeManageVolumePrivilege in this process's token. Err names the privilege when the account does not hold it.
pub fn enable_manage_volume_privilege() -> Result<(), String> {
    enable_named_privilege("SeManageVolumePrivilege")
}

/// Enables SeLockMemoryPrivilege (large pages) in this process's token. Err names the privilege when the account lacks it.
pub fn enable_lock_memory_privilege() -> Result<(), String> {
    enable_named_privilege("SeLockMemoryPrivilege")
}

/// Enables the named privilege in this process's token. Err names the privilege when the account does not hold it.
pub fn enable_named_privilege(privilege: &str) -> Result<(), String> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_NOT_ALL_ASSIGNED, LUID};
    use windows::Win32::Security::{AdjustTokenPrivileges, LookupPrivilegeValueW, SE_PRIVILEGE_ENABLED, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    let mut token = HANDLE::default();
    // SAFETY: the pseudo handle of this process; `token` is a live local that the call writes.
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token) }.map_err(|e| format!("could not open the process token ({e})"))?;
    let result = (|| {
        let mut luid = LUID::default();
        let name: Vec<u16> = privilege.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: `name` is a NUL-terminated UTF-16 string that lives for the call; `luid` is a live local.
        unsafe { LookupPrivilegeValueW(PCWSTR::null(), PCWSTR(name.as_ptr()), &mut luid) }.map_err(|e| format!("the privilege lookup failed ({e})"))?;
        let mut tp = TOKEN_PRIVILEGES { PrivilegeCount: 1, ..Default::default() };
        tp.Privileges[0].Luid = luid;
        tp.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
        // SAFETY: `token` is the open token from above and `tp` is a live structure of the size the call reads.
        unsafe { AdjustTokenPrivileges(token, false, Some(&tp), 0, None, None) }.map_err(|e| format!("it could not be enabled ({e})"))?;
        // SAFETY: reads the calling thread's last error code, which AdjustTokenPrivileges sets.
        if unsafe { GetLastError() } == ERROR_NOT_ALL_ASSIGNED {
            return Err("this account does not hold it".to_string());
        }
        Ok(())
    })();
    // SAFETY: `token` was opened above and is closed once.
    let _ = unsafe { CloseHandle(token) };
    result
}

/// `NUMA_NO_PREFERRED_NODE` (winbase.h): the allocation has no node preference, as VirtualAlloc.
const NO_PREFERRED_NODE: u32 = u32::MAX;

/// A worker buffer's mapping: `base` and `total` are what was reserved (released with it); `start` is the usable first byte.
pub struct MappedBuf {
    pub base: *mut u8,
    pub total: usize,
    pub start: *mut u8,
}

/// Large pages can be had: the account holds SeLockMemoryPrivilege (enabled for this process) and the OS reports a large
/// page size. Err names what is missing.
pub fn large_pages_available() -> Result<(), String> {
    enable_lock_memory_privilege().map_err(|e| format!("large pages refused: SeLockMemoryPrivilege {e}"))?;
    // SAFETY: a plain query of the OS large page size; no pointers.
    if unsafe { windows::Win32::System::Memory::GetLargePageMinimum() } == 0 {
        return Err("large pages refused: this Windows build reports no large page size".into());
    }
    Ok(())
}

/// Maps one worker buffer as `plan` says. The node is a preference (VirtualAllocExNuma nndPreferred): Windows has no
/// strict node binding for ordinary allocations, so the placement is recorded as preferred. Large pages allocate at
/// once (MEM_LARGE_PAGES needs a fresh allocation). A separated buffer reserves the span and commits its usable part on
/// the stride boundary. Errors name the call that failed.
pub fn map_buffer(plan: super::BufPlan, len: usize) -> Result<MappedBuf, String> {
    use windows::Win32::Foundation::{GetLastError, HANDLE};
    use windows::Win32::System::Memory::{VirtualAllocExNuma, VirtualFree, MEM_COMMIT, MEM_LARGE_PAGES, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE};
    use windows::Win32::System::Threading::GetCurrentProcess;
    let total = plan.mapping_len(len);
    let node = plan.node.map(u32::from).unwrap_or(NO_PREFERRED_NODE);
    let process: HANDLE = unsafe { GetCurrentProcess() };
    let fail = |what: &str| -> String {
        // SAFETY: reads the calling thread's last error code, which the call above has just set.
        let code = unsafe { GetLastError() };
        format!("{what} failed (Windows error {})", code.0)
    };
    if plan.large {
        // SAFETY: a new allocation in this process; the result is checked for null below.
        let p = unsafe { VirtualAllocExNuma(process, None, total, MEM_RESERVE | MEM_COMMIT | MEM_LARGE_PAGES, PAGE_READWRITE.0, node) };
        if p.is_null() {
            return Err(fail("large pages refused: VirtualAllocExNuma with MEM_LARGE_PAGES"));
        }
        return Ok(MappedBuf { base: p as *mut u8, total, start: p as *mut u8 });
    }
    if plan.effective_separate() {
        // SAFETY: reserves address space only; checked for null below.
        let base = unsafe { VirtualAllocExNuma(process, None, total, MEM_RESERVE, PAGE_READWRITE.0, node) };
        if base.is_null() {
            return Err(fail("VirtualAllocExNuma reserve for a separated buffer"));
        }
        let base = base as *mut u8;
        let start = base.wrapping_add(plan.start_offset(base as usize));
        let usable = super::buffers::align_up(len, super::buffers::SMALL_PAGE);
        // SAFETY: `start..start+usable` lies inside the reserved `total` bytes (see BufPlan::start_offset); commits it.
        let committed = unsafe { VirtualAllocExNuma(process, Some(start as *const std::ffi::c_void), usable, MEM_COMMIT, PAGE_READWRITE.0, node) };
        if committed.is_null() {
            let msg = fail("VirtualAllocExNuma commit for a separated buffer");
            // SAFETY: `base` is the reservation made above; released once.
            let _ = unsafe { VirtualFree(base as *mut std::ffi::c_void, 0, MEM_RELEASE) };
            return Err(msg);
        }
        return Ok(MappedBuf { base, total, start });
    }
    // SAFETY: a new allocation in this process; checked for null below.
    let p = unsafe { VirtualAllocExNuma(process, None, total, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE.0, node) };
    if p.is_null() {
        return Err(fail("VirtualAllocExNuma"));
    }
    Ok(MappedBuf { base: p as *mut u8, total, start: p as *mut u8 })
}

/// Releases a buffer mapping made by `map_buffer`.
pub fn unmap_buffer(m: &MappedBuf) {
    use windows::Win32::System::Memory::{VirtualFree, MEM_RELEASE};
    // MEM_RELEASE frees the whole reservation at `base` (size 0 by rule); `total` is kept for the record of what was mapped.
    debug_assert!(m.total > 0);
    // SAFETY: `base` is the reservation `map_buffer` made; released once, when its buffers are gone.
    let _ = unsafe { VirtualFree(m.base as *mut std::ffi::c_void, 0, MEM_RELEASE) };
}

/// The NUMA node of the drive that holds `path`, as Windows reports it (DEVPKEY_Device_Numa_Node on the disk's device, or
/// its nearest parent that has one). The volume gives the disk number (IOCTL_STORAGE_GET_DEVICE_NUMBER); the disk device
/// interface with that number gives the device instance (SetupAPI). Every step opens with no access rights: a query, no
/// I/O. None when any step fails, and `local` on a machine with more than one node is then refused with that reason.
pub fn device_numa_node(path: &Path) -> Option<i32> {
    let disk = volume_disk_number(path)?;
    let inst = disk_device_instance(disk)?;
    use windows::Win32::Devices::DeviceAndDriverInstallation::{CM_Get_DevNode_PropertyW, CM_Get_Parent, CR_SUCCESS};
    use windows::Win32::Devices::Properties::{DEVPROPTYPE, DEVPKEY_Device_Numa_Node};
    super::buffers::first_numa_on_chain(
        inst,
        |dev| {
            let mut ptype = DEVPROPTYPE(0);
            let mut val = [0u8; 4];
            let mut len = 4u32;
            // SAFETY: `val` holds 4 bytes, the size asked for; CfgMgr32 writes no more than `len`.
            let rc = unsafe { CM_Get_DevNode_PropertyW(dev, &DEVPKEY_Device_Numa_Node, &mut ptype, Some(val.as_mut_ptr()), &mut len, 0) };
            (rc == CR_SUCCESS && len == 4).then(|| u32::from_le_bytes(val))
        },
        |dev| {
            let mut parent = 0u32;
            // SAFETY: `parent` is a valid out value for the call.
            let rc = unsafe { CM_Get_Parent(&mut parent, dev, 0) };
            (rc == CR_SUCCESS && parent != 0).then_some(parent)
        },
        8,
    )
}

/// The disk number of the volume that holds `path`: the volume's root (`GetVolumePathNameW`), opened with no access
/// rights, asked for its device number.
fn volume_disk_number(path: &Path) -> Option<u32> {
    use windows::Win32::Storage::FileSystem::GetVolumePathNameW;
    let file = HSTRING::from(path.to_string_lossy().as_ref());
    let mut root = [0u16; 512];
    // SAFETY: `root` is writable for its whole length, which the call is given.
    unsafe { GetVolumePathNameW(&file, &mut root) }.ok()?;
    let end = root.iter().position(|&c| c == 0)?;
    let root = String::from_utf16_lossy(&root[..end]);
    device_number_of_open(&format!("\\\\.\\{}", root.trim_end_matches(['\\', '/'])))
}

/// The disk number an open device reports (IOCTL_STORAGE_GET_DEVICE_NUMBER), opened with no access rights.
fn device_number_of_open(name: &str) -> Option<u32> {
    use windows::Win32::System::IO::DeviceIoControl;
    use windows::Win32::System::Ioctl::IOCTL_STORAGE_GET_DEVICE_NUMBER;
    let file = HSTRING::from(name);
    // SAFETY: a new handle with no access rights; closed below on every path.
    let h = unsafe { CreateFileW(&file, 0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None) }.ok()?;
    // STORAGE_DEVICE_NUMBER: DeviceType, DeviceNumber, PartitionNumber (three u32).
    let mut out = [0u32; 3];
    let mut got = 0u32;
    // SAFETY: `out` is writable for the size given; `got` receives the bytes written.
    let r = unsafe { DeviceIoControl(h, IOCTL_STORAGE_GET_DEVICE_NUMBER, None, 0, Some(out.as_mut_ptr() as *mut std::ffi::c_void), 12, Some(&mut got), None) };
    // SAFETY: `h` was opened above and is not used again.
    unsafe {
        let _ = CloseHandle(h);
    }
    r.ok()?;
    (got >= 8).then_some(out[1])
}

/// The device instance of the disk whose device interface reports disk number `disk`: each disk interface is opened for
/// its number, the match's instance is returned. None when no disk has that number.
fn disk_device_instance(disk: u32) -> Option<u32> {
    use windows::Win32::Devices::DeviceAndDriverInstallation::{
        SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, SP_DEVICE_INTERFACE_DATA, SP_DEVINFO_DATA,
    };
    const GUID_DEVINTERFACE_DISK: windows::core::GUID = windows::core::GUID::from_u128(0x53f56307_b6bf_11d0_94f2_00a0c91efb8b);
    // SAFETY: the class GUID outlives the call; the list is destroyed below.
    let set = unsafe { SetupDiGetClassDevsW(Some(&GUID_DEVINTERFACE_DISK), None, None, DIGCF_PRESENT | DIGCF_DEVICEINTERFACE) }.ok()?;
    let mut found = None;
    for idx in 0..4096u32 {
        let mut iface = SP_DEVICE_INTERFACE_DATA { cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32, ..Default::default() };
        // SAFETY: `iface` is sized as the call requires.
        if unsafe { SetupDiEnumDeviceInterfaces(set, None, &GUID_DEVINTERFACE_DISK, idx, &mut iface) }.is_err() {
            break;
        }
        let mut needed = 0u32;
        // SAFETY: a size query: no buffer is given.
        let _ = unsafe { SetupDiGetDeviceInterfaceDetailW(set, &iface, None, 0, Some(&mut needed), None) };
        if !(8..=8192).contains(&needed) {
            continue;
        }
        let mut detail = vec![0u8; needed as usize];
        // SP_DEVICE_INTERFACE_DETAIL_DATA_W.cbSize: 8 on 64-bit Windows (DWORD plus one aligned WCHAR), 6 on 32-bit.
        detail[0..4].copy_from_slice(&(if cfg!(target_pointer_width = "64") { 8u32 } else { 6u32 }).to_le_bytes());
        let mut info = SP_DEVINFO_DATA { cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32, ..Default::default() };
        // SAFETY: `detail` holds `needed` bytes, as the call is told.
        if unsafe { SetupDiGetDeviceInterfaceDetailW(set, &iface, Some(detail.as_mut_ptr() as *mut _), needed, None, Some(&mut info)) }.is_err() {
            continue;
        }
        let path_w: Vec<u16> = detail[4..].as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&w| w != 0).collect();
        if device_number_of_open(&String::from_utf16_lossy(&path_w)) == Some(disk) {
            found = Some(info.DevInst);
            break;
        }
    }
    // SAFETY: `set` came from SetupDiGetClassDevsW above and is not used after this.
    unsafe {
        let _ = SetupDiDestroyDeviceInfoList(set);
    }
    found
}

/// Preallocation mode, Windows: the file is sized (SetEndOfFile) and its valid-data length is set to the size
/// (SetFileValidData, which needs SeManageVolumePrivilege), so the fill does not serialize at the valid-data length. The
/// fill writes every byte before anything reads the file, so the valid-data length never exposes stale data.
/// `privilege` is the result of `enable_manage_volume_privilege()` taken BEFORE the file was opened: NTFS checks the
/// privilege at open time, so an enable after `create_new` fails SetFileValidData with ERROR_PRIVILEGE_NOT_HELD even
/// when the process is elevated (the enable must come first; SetFileValidData remarks, learn.microsoft.com).
pub fn preallocate(f: &File, size: u64, privilege: Result<(), String>) -> Result<&'static str, String> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Storage::FileSystem::SetFileValidData;
    privilege.map_err(|e| format!("preallocation mode refused: SeManageVolumePrivilege: {e}"))?;
    f.set_len(size).map_err(|e| format!("Could not size the test file: {e}"))?;
    // SAFETY: the handle is the open test file that the caller owns for the call.
    unsafe { SetFileValidData(HANDLE(f.as_raw_handle() as _), size as i64) }.map_err(|e| format!("preallocation mode refused: SetFileValidData failed ({e})"))?;
    Ok("set_end_of_file+set_file_valid_data")
}

/// The valid data length of an open file: the end of the region that holds valid data, read with
/// FSCTL_QUERY_FILE_REGIONS over the whole file (usage valid cached data, then valid non-cached data, the usage a volume
/// answers). Read-only. Regions are FILE_REGION_OUTPUT / FILE_REGION_INFO from the Windows SDK winioctl.h: a 16-byte
/// header (Flags, TotalRegionEntryCount, RegionEntryCount, Reserved) then 24-byte entries (FileOffset, Length, Usage,
/// Reserved). A list that does not carry every region is an error, never a guess.
#[cfg(test)]
pub fn valid_data_length(f: &File) -> Result<u64, String> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::System::IO::DeviceIoControl;
    const FSCTL_QUERY_FILE_REGIONS: u32 = 0x0009_0284;
    const FILE_REGION_USAGE_VALID_CACHED_DATA: u32 = 0x1;
    const FILE_REGION_USAGE_VALID_NONCACHED_DATA: u32 = 0x2;
    const HEADER: usize = 16;
    const ENTRY: usize = 24;
    const MAX_ENTRIES: usize = 64;
    #[repr(C)]
    struct FileRegionInput {
        file_offset: i64,
        length: i64,
        usage: u32,
        reserved: u32,
    }
    let len = f.metadata().map_err(|e| format!("could not read the file size ({e})"))?.len();
    if len == 0 {
        return Ok(0);
    }
    let mut out = vec![0u8; HEADER + ENTRY * MAX_ENTRIES];
    let mut answer = None;
    let mut last_error = String::new();
    for usage in [FILE_REGION_USAGE_VALID_CACHED_DATA, FILE_REGION_USAGE_VALID_NONCACHED_DATA] {
        let input = FileRegionInput { file_offset: 0, length: len as i64, usage, reserved: 0 };
        let mut returned = 0u32;
        // SAFETY: the handle is the open file the caller owns; the input and output buffers are live locals (or the
        // output vector) whose sizes are the ones passed to the call.
        let r = unsafe {
            DeviceIoControl(
                HANDLE(f.as_raw_handle() as _),
                FSCTL_QUERY_FILE_REGIONS,
                Some(&input as *const FileRegionInput as *const core::ffi::c_void),
                std::mem::size_of::<FileRegionInput>() as u32,
                Some(out.as_mut_ptr() as *mut core::ffi::c_void),
                out.len() as u32,
                Some(&mut returned),
                None,
            )
        };
        match r {
            Ok(()) => {
                answer = Some((usage, returned as usize));
                break;
            }
            Err(e) => last_error = e.to_string(),
        }
    }
    let (usage, returned) = answer.ok_or_else(|| format!("FSCTL_QUERY_FILE_REGIONS refused both valid-data usages ({last_error})"))?;
    if returned < HEADER {
        return Err("FSCTL_QUERY_FILE_REGIONS returned no header".to_string());
    }
    let u32_at = |at: usize| u32::from_le_bytes([out[at], out[at + 1], out[at + 2], out[at + 3]]);
    let i64_at = |at: usize| i64::from_le_bytes([out[at], out[at + 1], out[at + 2], out[at + 3], out[at + 4], out[at + 5], out[at + 6], out[at + 7]]);
    let total = u32_at(4) as usize;
    let entries = u32_at(8) as usize;
    if entries < total || HEADER + entries * ENTRY > returned {
        return Err(format!("FSCTL_QUERY_FILE_REGIONS did not return every region ({entries} of {total})"));
    }
    let mut end = 0u64;
    for i in 0..entries {
        let at = HEADER + i * ENTRY;
        let (offset, length, region_usage) = (i64_at(at), i64_at(at + 8), u32_at(at + 16));
        // A region with usage 0 holds no valid data (a set_len file reports its full size that way).
        if region_usage & usage != 0 {
            end = end.max((offset + length).max(0) as u64);
        }
    }
    Ok(end)
}

/// The FILE_LEVEL_TRIM input for one range. `Key` is reserved and must be zero (Microsoft's FILE_LEVEL_TRIM page), so the
/// call stays inside the documented contract.
pub fn file_level_trim_input(off: u64, len: u64) -> windows::Win32::System::Ioctl::FILE_LEVEL_TRIM {
    use windows::Win32::System::Ioctl::{FILE_LEVEL_TRIM, FILE_LEVEL_TRIM_RANGE};
    FILE_LEVEL_TRIM { Key: 0, NumRanges: 1, Ranges: [FILE_LEVEL_TRIM_RANGE { Offset: off, Length: len }] }
}

/// TRIM percent, Windows: FSCTL_FILE_LEVEL_TRIM over `[off, off + len)` of the open test file. Returns the ranges the OS
/// reports processing; an OS refusal comes back as the error.
pub fn trim_range(f: &File, off: u64, len: u64) -> std::io::Result<TrimCall> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::System::IO::DeviceIoControl;
    use windows::Win32::System::Ioctl::{FILE_LEVEL_TRIM, FILE_LEVEL_TRIM_OUTPUT, FSCTL_FILE_LEVEL_TRIM};
    let mut input = file_level_trim_input(off, len);
    let mut out = FILE_LEVEL_TRIM_OUTPUT::default();
    let mut returned = 0u32;
    // SAFETY: both buffers are live for the call with the sizes given, and the handle is open for the call.
    unsafe {
        DeviceIoControl(
            HANDLE(f.as_raw_handle() as _),
            FSCTL_FILE_LEVEL_TRIM,
            Some(&mut input as *mut FILE_LEVEL_TRIM as *const core::ffi::c_void),
            std::mem::size_of::<FILE_LEVEL_TRIM>() as u32,
            Some(&mut out as *mut FILE_LEVEL_TRIM_OUTPUT as *mut core::ffi::c_void),
            std::mem::size_of::<FILE_LEVEL_TRIM_OUTPUT>() as u32,
            Some(&mut returned),
            None,
        )
    }
    .map_err(|e| std::io::Error::other(format!("{e}")))?;
    Ok(TrimCall { method: "file_level_trim", ranges_processed: Some(out.NumRangesProcessed) })
}

/// Extents (runs of clusters) of an open file, from FSCTL_GET_RETRIEVAL_POINTERS (0x90073, FILE_ANY_ACCESS);
/// None if Windows refused (a small file kept inside its MFT record has none). Read-only query.
#[cfg(test)]
pub fn extent_count(f: &File) -> Option<u32> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::System::IO::DeviceIoControl;
    const FSCTL_GET_RETRIEVAL_POINTERS: u32 = 0x0009_0073;
    // STARTING_VCN_INPUT_BUFFER: StartingVcn = 0. RETRIEVAL_POINTERS_BUFFER: ExtentCount (DWORD, padded to 8),
    // StartingVcn (8), then 16 bytes per extent (NextVcn, Lcn). Room for 65,536 extents.
    let input = [0u8; 8];
    let mut out = vec![0u64; 2 + 2 * 65_536];
    let mut ret = 0u32;
    // SAFETY: both buffers are live for the call with the lengths given; the handle is open for the call.
    unsafe {
        DeviceIoControl(
            HANDLE(f.as_raw_handle() as _),
            FSCTL_GET_RETRIEVAL_POINTERS,
            Some(input.as_ptr() as *const core::ffi::c_void),
            input.len() as u32,
            Some(out.as_mut_ptr() as *mut core::ffi::c_void),
            (out.len() * 8) as u32,
            Some(&mut ret),
            None,
        )
        .ok()?;
    }
    (ret >= 4).then_some(out[0] as u32)
}

/// One request slot. `ov` must stay first: the completion port hands back a pointer to it.
#[repr(C)]
pub struct Slot {
    pub ov: OVERLAPPED,
    pub start: std::time::Instant,
    pub is_read: bool,
    /// The buffer the next request uses (the slot's own, or a shared write source for pattern "cdm_z").
    pub buf: *mut u8,
    /// The slot's own write source (written by writes only; reads never land here).
    pub own: *mut u8,
    /// The buffer reads land in; never a write source, so a write after a read keeps its data.
    pub rbuf: *mut u8,
    pub len: u32,
    /// Byte offset of the request in flight (set by the engine before submit; verify uses it).
    pub off: u64,
    /// Write sequence of the request in flight (verify stamps it; reads carry 0).
    pub gen: u64,
    /// Intended issue time when paced or using think_us.
    pub intended_start: Option<std::time::Instant>,
    /// When Windows accepted this request (the ReadFile/WriteFile call returned pending or done). None until then.
    /// Not the same accept point as the Linux port's `issued`: Windows stamps each request at its own call, while Linux
    /// stamps once per batch after the submit enter, and holds requests in user space before it. That difference is kept
    /// on purpose and labelled.
    pub issued: Option<std::time::Instant>,
    /// Passthrough engine: this request's IOCTL buffer (SCSI_PASS_THROUGH_DIRECT plus sense). It lives in the boxed slot,
    /// so it stays valid until the completion arrives; METHOD_BUFFERED copies the answer back into it.
    pub pt: super::nvme_passthrough::SptdWithSense,
    /// The last request on this slot was a passthrough request (its outcome is read from `pt`, not from `ov`).
    pub pt_on: bool,
}
impl Slot {
    pub fn new(buf: *mut u8, len: u32) -> Box<Slot> {
        Box::new(Slot { ov: OVERLAPPED::default(), start: std::time::Instant::now(), is_read: true, buf, own: buf, rbuf: buf, len, off: 0, gen: 0, intended_start: None, issued: None, pt: super::nvme_passthrough::SptdWithSense::zeroed(), pt_on: false })
    }
}

/// Opens the test file for blocking (non-overlapped) positional I/O, with the same access, caching flags and
/// identity check as `open_async`. Used only for `sync_q1` workers (one request in flight).
pub fn open_sync(path: &Path, write: bool, unbuffered: bool, write_through: bool, expect: FileIdent) -> std::io::Result<File> {
    let mut flags = RANDOM_ACCESS;
    if unbuffered {
        flags |= NO_BUFFERING;
    }
    if write_through {
        flags |= WRITE_THROUGH;
    }
    let f = OpenOptions::new().read(true).write(write).share_mode(file_share().0).custom_flags(flags).open(path)?;
    use std::os::windows::io::AsRawHandle;
    check_ident(HANDLE(f.as_raw_handle() as _), expect)?;
    Ok(f)
}

/// Physical disk metadata and safety state for raw-device targets (`\\.\PhysicalDriveN`).
#[derive(Clone, Debug, Default)]
pub struct PhysicalGateInfo {
    pub disk_number: u32,
    pub model: String,
    pub serial: String,
    pub size: u64,
    pub sector_size: u32,
    pub logical_sector_size: u32,
    pub physical_sector_size: u32,
    pub is_boot_system_paging: bool,
    pub has_formatted_volume: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct DriveLayoutFlags {
    pub has_partitions: bool,
    pub is_system_or_boot: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct VolumeRecord {
    pub volume_guid: String,
    pub mount_paths: Vec<String>,
    pub disk_numbers: Vec<u32>,
    pub fs_name: String,
    pub has_page_or_swap_file: bool,
    pub has_boot_files: bool,
    /// The volume-to-disk extent query failed with a not-supported style error, so which disk holds it is unknown.
    pub extents_unknown: bool,
}

// GPT partition type GUIDs (Windows mixed-endian byte order) that mark system/boot/paging/reserved disks.
const fn guid_le(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> [u8; 16] {
    let a = d1.to_le_bytes();
    let b = d2.to_le_bytes();
    let c = d3.to_le_bytes();
    [a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], d4[0], d4[1], d4[2], d4[3], d4[4], d4[5], d4[6], d4[7]]
}

const SYSTEM_GPT_GUIDS: [[u8; 16]; 8] = [
    // EFI System Partition (ESP)
    guid_le(0xC12A7328, 0xF81F, 0x11D2, [0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9, 0x3B]),
    // Microsoft Reserved (MSR) is NOT here: Windows puts one on every GPT disk it initializes, data disks included, so it
    // says nothing about boot or system. The system disk is still caught by its ESP and WinRE partitions and its volumes;
    // an MSR still counts as a partition, so raw writes to such a disk stay refused.
    // Windows Recovery Environment (WinRE)
    guid_le(0xDE94BBA4, 0x06D1, 0x4D40, [0xA1, 0x6A, 0xBF, 0xD5, 0x01, 0x79, 0xD6, 0xAC]),
    // LDM Metadata (Dynamic Disk)
    guid_le(0x5808C8AA, 0x7E8F, 0x42E0, [0x85, 0xD2, 0xE1, 0xE9, 0x04, 0x34, 0xCF, 0xB3]),
    // LDM Data (Dynamic Disk)
    guid_le(0xAF9B60A0, 0x1431, 0x4F62, [0xBC, 0x68, 0x33, 0x11, 0x71, 0x4A, 0x69, 0xAD]),
    // Storage Spaces
    guid_le(0xE75CAF8F, 0xF680, 0x4CEE, [0xAF, 0xA3, 0xB0, 0x01, 0xE5, 0x6E, 0xFC, 0x2D]),
    // BIOS Boot Partition
    guid_le(0x21686148, 0x6449, 0x6E6F, [0x74, 0x4E, 0x65, 0x65, 0x64, 0x45, 0x46, 0x49]),
    // Linux Swap
    guid_le(0x0657FD6D, 0xA4AB, 0x43C4, [0x84, 0xE5, 0x09, 0x33, 0xC8, 0x4B, 0x4F, 0x4F]),
    // Linux /boot (XBOOTLDR)
    guid_le(0xBC13C2FF, 0x59E6, 0x4262, [0xA3, 0x52, 0xB2, 0x75, 0xFD, 0x6F, 0x71, 0x72]),
];

pub(crate) fn parse_volume_disk_extents(buf: &[u8]) -> Result<Vec<u32>, String> {
    if buf.len() < 8 {
        return Err("Refused: truncated VOLUME_DISK_EXTENTS response.".into());
    }
    let count = u32::from_le_bytes(buf[0..4].try_into().unwrap()) as usize;
    let needed = count
        .checked_mul(24)
        .and_then(|n| 8usize.checked_add(n))
        .ok_or_else(|| "Refused: VOLUME_DISK_EXTENTS count overflow.".to_string())?;
    if buf.len() < needed {
        return Err("Refused: truncated VOLUME_DISK_EXTENTS entries.".into());
    }
    let mut disks = Vec::with_capacity(count);
    for i in 0..count {
        let off = 8 + i * 24;
        disks.push(u32::from_le_bytes(buf[off..off + 4].try_into().unwrap()));
    }
    Ok(disks)
}

pub(crate) fn parse_drive_layout(layout: &[u8]) -> Result<DriveLayoutFlags, String> {
    if layout.len() < 8 {
        return Err("Refused: truncated disk partition layout.".into());
    }
    let style = u32::from_le_bytes(layout[0..4].try_into().unwrap());
    let count = u32::from_le_bytes(layout[4..8].try_into().unwrap()) as usize;
    if style > 2 {
        return Err(format!("Refused: unknown partition style {style}."));
    }
    if style == 2 && count == 0 {
        return Ok(DriveLayoutFlags { has_partitions: false, is_system_or_boot: false });
    }
    let needed = count
        .checked_mul(144)
        .and_then(|n| 48usize.checked_add(n))
        .ok_or_else(|| "Refused: partition layout count overflow.".to_string())?;
    if layout.len() < needed {
        return Err("Refused: truncated disk partition layout entries.".into());
    }
    // Only real entries count: Windows reports a cleared (RAW) disk as MBR with zero entries, and an empty table holds no data.
    let mut has_partitions = false;
    let mut is_system_or_boot = false;
    for i in 0..count {
        let e = &layout[48 + i * 144..48 + (i + 1) * 144];
        let pstyle = u32::from_le_bytes(e[0..4].try_into().unwrap());
        let plen = i64::from_le_bytes(e[16..24].try_into().unwrap());
        let is_service = e[29] != 0;
        if pstyle == 0 {
            let ptype = e[32];
            let boot = e[33] != 0;
            if ptype == 0 && plen <= 0 && !boot && !is_service {
                continue;
            }
            has_partitions = true;
            if boot || is_service || matches!(ptype, 0xEF | 0x27 | 0x42 | 0x82) {
                is_system_or_boot = true;
            }
        } else if pstyle == 1 {
            let pguid: [u8; 16] = e[32..48].try_into().unwrap();
            if pguid == [0u8; 16] && plen <= 0 && !is_service {
                continue;
            }
            has_partitions = true;
            if is_service || SYSTEM_GPT_GUIDS.contains(&pguid) {
                is_system_or_boot = true;
            }
        } else {
            if plen > 0 || is_service {
                has_partitions = true;
            }
            if is_service {
                is_system_or_boot = true;
            }
        }
    }
    Ok(DriveLayoutFlags { has_partitions, is_system_or_boot })
}

fn norm_path_prefix(s: &str) -> String {
    let t = s.trim();
    let t = t.strip_prefix(r"\??\").unwrap_or(t);
    t.trim_end_matches('\\').to_ascii_lowercase()
}

/// One registry paging-file entry ("path [min max]", NT-style `\??\C:\pagefile.sys` in ExistingPageFiles) to a DOS
/// path. `?:` (system-managed on any drive) cannot name a volume and yields None; the file-exists scan covers it.
pub(crate) fn normalize_paging_hint(entry: &str) -> Option<String> {
    let first = entry.split_whitespace().next()?;
    let p = first.strip_prefix(r"\??\").unwrap_or(first);
    if p.is_empty() || p.starts_with('?') {
        None
    } else {
        Some(p.to_string())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ExtentErrorKind {
    /// The driver cannot say which disk holds the volume (1, 50, 87): fail closed.
    Unknown,
    Fatal,
}

/// ERROR_NOT_READY cannot prove an empty slot, even for a removable volume.
pub(crate) fn classify_extent_error(code: u32) -> ExtentErrorKind {
    match code {
        1 | 21 | 50 | 87 => ExtentErrorKind::Unknown,
        _ => ExtentErrorKind::Fatal,
    }
}

/// How many times (one second apart) the volume list is re-read when it still names a volume on a disk whose partition table is empty.
const SETTLE_TRIES: u32 = 20;

/// True while the volume list keeps claiming a formatted volume on the disk; false as soon as a re-read no longer does.
/// The caller only asks when the disk's own layout holds no partitions, so a claim is a stale entry that Windows is about to drop.
pub(crate) fn volume_claim_after_settle(mut still_claimed: impl FnMut() -> bool, tries: u32, mut pause: impl FnMut()) -> bool {
    for i in 0..tries {
        if !still_claimed() {
            return false;
        }
        if i + 1 < tries {
            pause();
        }
    }
    true
}

pub(crate) fn evaluate_volumes_for_disk(
    disk_number: u32,
    sys_drive: &str,
    win_dir: &str,
    paging_hints: &[String],
    volumes: &[VolumeRecord],
) -> (bool, bool) {
    let sys_norm = norm_path_prefix(sys_drive);
    let win_norm = norm_path_prefix(win_dir);
    let hints_norm: Vec<String> = paging_hints.iter().map(|h| norm_path_prefix(h)).collect();
    let mut is_bsp = false;
    let mut has_fmt = false;

    for v in volumes {
        if v.extents_unknown {
            // We cannot say which disk this volume is on, so it may be this one: refuse writes, and treat a
            // volume that visibly carries a page/swap/boot file as claiming this disk's system role too.
            has_fmt = true;
            if v.has_page_or_swap_file || v.has_boot_files {
                is_bsp = true;
            }
            continue;
        }
        if !v.disk_numbers.contains(&disk_number) {
            continue;
        }
        let fs =v.fs_name.trim().to_ascii_uppercase();
        if !fs.is_empty() && fs != "RAW" {
            has_fmt = true;
        }
        if v.has_page_or_swap_file || v.has_boot_files {
            is_bsp = true;
        }
        let guid_norm = norm_path_prefix(&v.volume_guid);
        let guid_body = guid_norm.strip_prefix(r"\\?\").unwrap_or(&guid_norm);
        if hints_norm.iter().any(|h| !guid_body.is_empty() && h.contains(guid_body)) {
            is_bsp = true;
        }
        for mp in &v.mount_paths {
            let mp_norm = norm_path_prefix(mp);
            if mp_norm.is_empty() {
                continue;
            }
            if mp_norm == sys_norm || (!win_norm.is_empty() && win_norm.starts_with(&mp_norm)) {
                is_bsp = true;
            }
            if hints_norm.iter().any(|h| h == &mp_norm || h.starts_with(&format!("{mp_norm}\\"))) {
                is_bsp = true;
            }
        }
    }
    (is_bsp, has_fmt)
}

pub(crate) fn verify_physical_open_gate(
    info: &PhysicalGateInfo,
    write: bool,
    expect_serial: &str,
) -> Result<(), String> {
    if info.is_boot_system_paging {
        return Err(format!("Refused: PhysicalDrive{} ({}) is a boot, system, or paging disk.", info.disk_number, info.model));
    }
    if info.serial.trim().is_empty() || !info.serial.trim().eq_ignore_ascii_case(expect_serial.trim()) {
        return Err(format!("PhysicalDrive{} serial mismatch: expected '{}', got '{}'", info.disk_number, expect_serial, info.serial));
    }
    if info.size == 0 || info.sector_size == 0 {
        return Err(format!("Refused: PhysicalDrive{} has invalid size or sector geometry.", info.disk_number));
    }
    if write && info.has_formatted_volume {
        return Err(format!("Refused: PhysicalDrive{} ({}) has partitions or a formatted volume; raw writes require an unpartitioned RAW disk.", info.disk_number, info.model));
    }
    Ok(())
}

pub(crate) fn verify_opened_physical_identity(
    info: &PhysicalGateInfo,
    write: bool,
    expect_serial: &str,
    opened_serial: &str,
    opened_size: u64,
    opened_layout: Result<DriveLayoutFlags, String>,
) -> Result<(), String> {
    verify_physical_open_gate(info, write, expect_serial)?;
    if opened_serial.trim().is_empty()
        || !opened_serial.trim().eq_ignore_ascii_case(expect_serial.trim())
        || !opened_serial.trim().eq_ignore_ascii_case(info.serial.trim())
    {
        return Err(format!(
            "Refused: PhysicalDrive{} identity changed before open (expected '{}', got '{}').",
            info.disk_number, expect_serial, opened_serial
        ));
    }
    if opened_size != info.size {
        return Err(format!(
            "Refused: PhysicalDrive{} size changed before open ({} vs {}).",
            info.disk_number, info.size, opened_size
        ));
    }
    let flags = opened_layout?;
    if flags.is_system_or_boot {
        return Err(format!("Refused: PhysicalDrive{} reports a boot/system/paging partition on the opened handle.", info.disk_number));
    }
    if write && flags.has_partitions {
        return Err(format!("Refused: PhysicalDrive{} has partitions on the opened handle; raw writes refused.", info.disk_number));
    }
    Ok(())
}

fn paging_file_hints() -> Vec<String> {
    #[link(name = "advapi32", kind = "raw-dylib")]
    extern "system" {
        fn RegGetValueW(hkey: isize, subkey: *const u16, value: *const u16, flags: u32, ty: *mut u32, data: *mut core::ffi::c_void, cb: *mut u32) -> i32;
    }
    const HKEY_LOCAL_MACHINE: isize = 0x8000_0002u32 as i32 as isize;
    const RRF_RT_REG_MULTI_SZ: u32 = 0x20;
    let sub: Vec<u16> = "SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Memory Management\0".encode_utf16().collect();
    let mut hints = Vec::new();
    for name in ["PagingFiles\0", "ExistingPageFiles\0"] {
        let val: Vec<u16> = name.encode_utf16().collect();
        let mut cb = 0u32;
        let rc = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, sub.as_ptr(), val.as_ptr(), RRF_RT_REG_MULTI_SZ, std::ptr::null_mut(), std::ptr::null_mut(), &mut cb) };
        if rc != 0 || !(2..=65536).contains(&cb) {
            continue;
        }
        let mut buf = vec![0u16; (cb as usize).div_ceil(2)];
        let mut got = (buf.len() * 2) as u32;
        let rc2 = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, sub.as_ptr(), val.as_ptr(), RRF_RT_REG_MULTI_SZ, std::ptr::null_mut(), buf.as_mut_ptr() as *mut _, &mut got) };
        if rc2 != 0 {
            continue;
        }
        let words = (got as usize / 2).min(buf.len());
        for s in buf[..words].split(|&c| c == 0) {
            if s.is_empty() {
                continue;
            }
            if let Some(h) = normalize_paging_hint(&String::from_utf16_lossy(s)) {
                hints.push(h);
            }
        }
    }
    hints
}

fn volume_mount_paths(vol_guid: &str) -> Vec<String> {
    use windows::Win32::Storage::FileSystem::GetVolumePathNamesForVolumeNameW;
    let vol_h = HSTRING::from(vol_guid);
    let mut need = 0u32;
    let _ = unsafe { GetVolumePathNamesForVolumeNameW(&vol_h, None, &mut need) };
    if need == 0 || need > 65536 {
        return Vec::new();
    }
    let mut buf = vec![0u16; need as usize];
    if unsafe { GetVolumePathNamesForVolumeNameW(&vol_h, Some(&mut buf), &mut need) }.is_err() {
        return Vec::new();
    }
    let words = (need as usize).min(buf.len());
    buf[..words]
        .split(|&c| c == 0)
        .filter(|s| !s.is_empty())
        .map(String::from_utf16_lossy)
        .collect()
}

/// `Ok(None)` means the mapping is unknown (callers fail closed); `Ok(Some(vec![]))` means no media.
fn volume_disk_extents(vol_guid: &str) -> Result<Option<Vec<u32>>, String> {
    use windows::Win32::System::IO::DeviceIoControl;
    const IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS: u32 = 0x0056_0000;
    let vol_dev = vol_guid.trim_end_matches('\\');
    let name = HSTRING::from(vol_dev);
    let h = match unsafe { CreateFileW(&name, 0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None) } {
        Ok(h) => h,
        Err(e) => {
            let code = (e.code().0 as u32) & 0xFFFF;
            match classify_extent_error(code) {
                ExtentErrorKind::Unknown => return Ok(None),
                ExtentErrorKind::Fatal => {}
            }
            return Err(format!("Could not inspect volume {vol_dev}: {e}"));
        }
    };

    let mut cap = 512usize;
    let res = loop {
        let mut ext = vec![0u8; cap];
        let mut ret = 0u32;
        match unsafe { DeviceIoControl(h, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, None, 0, Some(ext.as_mut_ptr() as *mut _), ext.len() as u32, Some(&mut ret), None) } {
            Ok(()) => {
                break parse_volume_disk_extents(&ext[..ret as usize]).map(Some);
            }
            Err(e) => {
                let code = (e.code().0 as u32) & 0xFFFF;
                if matches!(code, 122 | 234) && cap < 64 * 1024 {
                    cap *= 2;
                    continue;
                }
                // 1 = ERROR_INVALID_FUNCTION (RAM disk), 21 = ERROR_NOT_READY (empty CD/card on removable media), 50 = ERROR_NOT_SUPPORTED, 87 = ERROR_INVALID_PARAMETER
                match classify_extent_error(code) {
                    ExtentErrorKind::Unknown => break Ok(None),
                    ExtentErrorKind::Fatal => {}
                }
                break Err(format!("IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS failed on {vol_dev}: {e}"));
            }
        }
    };
    unsafe { let _ = CloseHandle(h); }
    res
}

/// (filesystem name, mount paths, volume GUID path) of every volume with an extent on this disk.
#[cfg(feature = "gui")]
pub(crate) fn disk_volumes(disk_number: u32) -> Result<Vec<(String, Vec<String>, String)>, String> {
    Ok(enumerate_all_volumes()?
        .into_iter()
        .filter(|v| v.disk_numbers.contains(&disk_number))
        .map(|v| (v.fs_name, v.mount_paths, v.volume_guid))
        .collect())
}

/// Whether the disk's own partition table lists any partition. Unlike the volume list this cannot be confused by
/// another drive whose extents Windows cannot report.
#[cfg(feature = "gui")]
pub(crate) fn disk_partitioned(disk_number: u32) -> Result<bool, String> {
    use windows::Win32::System::IO::DeviceIoControl;
    let device = HSTRING::from(format!("\\\\.\\PhysicalDrive{disk_number}"));
    let handle = unsafe { CreateFileW(&device, 0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None) }
        .map_err(|e| format!("Could not inspect PhysicalDrive{disk_number}: {e}"))?;
    let mut layout = vec![0u8; 64 * 1024];
    let mut returned = 0u32;
    let result = unsafe { DeviceIoControl(handle, 458832, None, 0, Some(layout.as_mut_ptr().cast()), layout.len() as u32, Some(&mut returned), None) };
    unsafe { let _ = CloseHandle(handle); }
    if result.is_err() || returned < 8 {
        return Err(format!("Could not read the partition layout of PhysicalDrive{disk_number}."));
    }
    Ok(parse_drive_layout(&layout[..returned as usize])?.has_partitions)
}

/// Locks every volume of the disk once and releases it again. A volume that will not lock has open files on it
/// (a running program, VM image or database), and erasing under it would destroy them.
#[cfg(feature = "gui")]
pub(crate) fn require_volumes_idle(disk_number: u32) -> Result<(), String> {
    use windows::Win32::System::IO::DeviceIoControl;
    const FSCTL_LOCK_VOLUME: u32 = 0x0009_0018;
    let mut held = Vec::new();
    let mut result = Ok(());
    for (_, mounts, guid) in disk_volumes(disk_number)? {
        let name = mounts.first().unwrap_or(&guid).clone();
        let path = HSTRING::from(guid.trim_end_matches('\\'));
        let locked = unsafe { CreateFileW(&path, 0x8000_0000 | 0x4000_0000, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None) }
            .and_then(|handle| {
                held.push(handle);
                unsafe { DeviceIoControl(handle, FSCTL_LOCK_VOLUME, None, 0, None, 0, None, None) }
            });
        if let Err(e) = locked {
            result = Err(format!("Refused: {name} is in use ({e}). Close every program using this drive and try again."));
            break;
        }
    }
    // Closing the handle releases the lock; diskpart needs the volumes free.
    for handle in held {
        unsafe { let _ = CloseHandle(handle); }
    }
    result
}

fn enumerate_all_volumes() -> Result<Vec<VolumeRecord>, String> {
    use windows::Win32::Storage::FileSystem::{FindFirstVolumeW, FindNextVolumeW, FindVolumeClose, GetVolumeInformationW};
    struct VolFindGuard(HANDLE);
    impl Drop for VolFindGuard {
        fn drop(&mut self) {
            unsafe { let _ = FindVolumeClose(self.0); }
        }
    }

    let mut name_buf = [0u16; 512];
    let find_h = unsafe { FindFirstVolumeW(&mut name_buf) }
        .map_err(|e| format!("Refused: failed to enumerate Windows volumes: {e}"))?;
    let _guard = VolFindGuard(find_h);

    let mut out = Vec::new();
    loop {
        let end = name_buf.iter().position(|&c| c == 0).unwrap_or(name_buf.len());
        let vol_guid = String::from_utf16_lossy(&name_buf[..end]);
        let extents = volume_disk_extents(&vol_guid)?;
        let extents_unknown = extents.is_none();
        let disk_numbers = extents.unwrap_or_default();
        let mount_paths = volume_mount_paths(&vol_guid);
        let mut fs_buf = [0u16; 64];
        let fs_name = if unsafe { GetVolumeInformationW(&HSTRING::from(vol_guid.as_str()), None, None, None, None, Some(&mut fs_buf)) }.is_ok() {
            let z = fs_buf.iter().position(|&c| c == 0).unwrap_or(fs_buf.len());
            String::from_utf16_lossy(&fs_buf[..z])
        } else {
            String::new()
        };

        let vol_root = if vol_guid.ends_with('\\') { vol_guid.clone() } else { format!("{vol_guid}\\") };
        let mut has_page_or_swap = Path::new(&format!("{vol_root}pagefile.sys")).exists()
            || Path::new(&format!("{vol_root}swapfile.sys")).exists();
        for mp in &mount_paths {
            let mp_root = if mp.ends_with('\\') { mp.clone() } else { format!("{mp}\\") };
            if Path::new(&format!("{mp_root}pagefile.sys")).exists() || Path::new(&format!("{mp_root}swapfile.sys")).exists() {
                has_page_or_swap = true;
            }
        }
        let has_boot_files = Path::new(&format!("{vol_root}EFI\\Microsoft\\Boot\\BCD")).exists()
            || Path::new(&format!("{vol_root}Boot\\BCD")).exists();

        out.push(VolumeRecord {
            volume_guid: vol_guid,
            mount_paths,
            disk_numbers,
            fs_name,
            has_page_or_swap_file: has_page_or_swap,
            has_boot_files,
            extents_unknown,
        });

        name_buf.fill(0);
        if let Err(e) = unsafe { FindNextVolumeW(find_h, &mut name_buf) } {
            let code = (e.code().0 as u32) & 0xFFFF;
            if code == 18 {
                // ERROR_NO_MORE_FILES
                break;
            }
            return Err(format!("Refused: volume enumeration failed mid-scan: {e}"));
        }
    }
    Ok(out)
}

/// The volume GUID paths (`\\?\Volume{...}\`) whose extents name `disk_number`. A volume whose disk is unknown is an error
/// (callers fail closed), never skipped.
pub fn volumes_on_disk(disk_number: u32) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for v in enumerate_all_volumes()? {
        if v.extents_unknown {
            return Err(format!("the disk of volume {} is unknown", v.volume_guid));
        }
        if v.disk_numbers.contains(&disk_number) {
            out.push(v.volume_guid);
        }
    }
    Ok(out)
}

fn ioctl_on_handle(h: HANDLE, code: u32, input: &[u8], out: &mut [u8], overlapped: bool) -> Result<u32, String> {
    use windows::Win32::System::IO::{DeviceIoControl, GetOverlappedResult};
    use windows::Win32::System::Threading::CreateEventW;
    let in_ptr = if input.is_empty() { None } else { Some(input.as_ptr() as *const core::ffi::c_void) };
    let out_ptr = if out.is_empty() { None } else { Some(out.as_mut_ptr() as *mut core::ffi::c_void) };
    if !overlapped {
        let mut ret = 0u32;
        unsafe { DeviceIoControl(h, code, in_ptr, input.len() as u32, out_ptr, out.len() as u32, Some(&mut ret), None) }
            .map_err(|e| e.to_string())?;
        return Ok(ret);
    }
    let ev = unsafe { CreateEventW(None, true, false, None) }.map_err(|e| e.to_string())?;
    let mut ov = OVERLAPPED { hEvent: ev, ..Default::default() };
    let mut ret = 0u32;
    let res = unsafe { DeviceIoControl(h, code, in_ptr, input.len() as u32, out_ptr, out.len() as u32, Some(&mut ret), Some(&mut ov)) };
    let final_res = match res {
        Ok(()) => Ok(ret),
        Err(_e) if unsafe { GetLastError() } == ERROR_IO_PENDING => {
            let mut transferred = 0u32;
            unsafe { GetOverlappedResult(h, &ov, &mut transferred, true) }
                .map(|()| transferred)
                .map_err(|e2| e2.to_string())
        }
        Err(e) => Err(e.to_string()),
    };
    unsafe { let _ = CloseHandle(ev); }
    final_res
}

fn query_opened_physical_state(h: HANDLE, overlapped: bool) -> Result<(String, u64, DriveLayoutFlags), String> {
    const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
    const IOCTL_DISK_GET_LENGTH_INFO: u32 = 0x0007_405C;
    const IOCTL_DISK_GET_DRIVE_LAYOUT_EX: u32 = 0x0007_0050;

    let q = [0u32; 3];
    let q_bytes = unsafe { std::slice::from_raw_parts(q.as_ptr() as *const u8, 12) };
    let mut desc = vec![0u8; 4096];
    let got_desc = ioctl_on_handle(h, IOCTL_STORAGE_QUERY_PROPERTY, q_bytes, &mut desc, overlapped)
        .map_err(|e| format!("Could not query opened disk identity: {e}"))?;
    let ident = crate::disk_identity::parse_device_descriptor(&desc, got_desc as usize);

    let mut len_buf = [0u8; 8];
    let got_len = ioctl_on_handle(h, IOCTL_DISK_GET_LENGTH_INFO, &[], &mut len_buf, overlapped)
        .map_err(|e| format!("Could not query opened disk size: {e}"))?;
    if got_len < 8 {
        return Err("Opened disk length query returned truncated data.".into());
    }
    let size = u64::from_le_bytes(len_buf);

    let mut layout = vec![0u8; 64 * 1024];
    let got_layout = ioctl_on_handle(h, IOCTL_DISK_GET_DRIVE_LAYOUT_EX, &[], &mut layout, overlapped)
        .map_err(|e| format!("Could not query opened disk partition layout: {e}"))?;
    let flags = parse_drive_layout(&layout[..got_layout as usize])?;
    Ok((ident.serial, size, flags))
}

/// Without the gui feature the Windows drive reader is not built: a raw disk target is refused with the reason.
#[cfg(not(feature = "gui"))]
pub fn physical_info(_disk_number: u32) -> Result<PhysicalGateInfo, String> {
    Err(super::profile_guard::NO_GUI_REFUSAL.into())
}

#[cfg(feature = "gui")]
pub fn physical_info(disk_number: u32) -> Result<PhysicalGateInfo, String> {
    use windows::Win32::System::SystemInformation::{GetSystemDirectoryW, GetWindowsDirectoryW};
    use windows::Win32::System::IO::DeviceIoControl;
    let ids = crate::disk::identify();
    let d = ids.into_iter().find(|x| x.n == disk_number).ok_or_else(|| format!("PhysicalDrive{disk_number} not found"))?;
    let mut sys_buf = [0u16; 260];
    let sys_len = unsafe { GetSystemDirectoryW(Some(&mut sys_buf)) } as usize;
    let sys_drive = if sys_len >= 2 { String::from_utf16_lossy(&sys_buf[..2]).to_ascii_uppercase() } else { "C:".to_string() };
    let mut win_buf = [0u16; 260];
    let win_len = unsafe { GetWindowsDirectoryW(Some(&mut win_buf)) } as usize;
    let win_dir = if win_len > 0 && win_len < win_buf.len() { String::from_utf16_lossy(&win_buf[..win_len]) } else { r"C:\Windows".to_string() };

    let volumes = enumerate_all_volumes()?;
    let hints = paging_file_hints();
    let (mut is_bsp, mut has_fmt) = evaluate_volumes_for_disk(disk_number, &sys_drive, &win_dir, &hints, &volumes);

    // Volumes do not cover unformatted or unmounted system partitions (ESP, MSR, WinRE, LDM, swap).
    // Inspect the disk's own partition layout and fail closed on any error.
    let device = HSTRING::from(format!("\\\\.\\PhysicalDrive{disk_number}"));
    let handle = unsafe { CreateFileW(&device, 0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None) }
        .map_err(|e| format!("Could not inspect PhysicalDrive{disk_number}: {e}"))?;
    let mut layout = vec![0u8; 64 * 1024];
    let mut returned = 0u32;
    let layout_result = unsafe { DeviceIoControl(handle, 458832, None, 0, Some(layout.as_mut_ptr().cast()), layout.len() as u32, Some(&mut returned), None) };
    if layout_result.is_err() || returned < 8 {
        unsafe { let _ = CloseHandle(handle); }
        return Err(format!("Could not read the partition layout of PhysicalDrive{disk_number}."));
    }
    let flags = match parse_drive_layout(&layout[..returned as usize]) {
        Ok(f) => f,
        Err(e) => {
            unsafe { let _ = CloseHandle(handle); }
            return Err(e);
        }
    };
    // Right after a disk is cleared Windows can still list the old volume for a few seconds while the disk's own layout
    // already says "no partitions". Re-read the volumes (fail closed: unreadable or still claimed after the wait keeps the refusal).
    if has_fmt && !flags.has_partitions {
        has_fmt = volume_claim_after_settle(
            || match enumerate_all_volumes() {
                Ok(v) => evaluate_volumes_for_disk(disk_number, &sys_drive, &win_dir, &hints, &v).1,
                Err(_) => true,
            },
            SETTLE_TRIES,
            || std::thread::sleep(std::time::Duration::from_secs(1)),
        );
    }
    has_fmt |= flags.has_partitions;
    is_bsp |= flags.is_system_or_boot;

    // Cross-check the opened PhysicalDrive handle's own serial against identify().
    let mut desc = vec![0u8; 4096];
    let mut desc_ret = 0u32;
    let q_id = [0u32; 3];
    let desc_ok = unsafe {
        DeviceIoControl(handle, 0x002D_1400, Some(q_id.as_ptr().cast()), 12, Some(desc.as_mut_ptr().cast()), desc.len() as u32, Some(&mut desc_ret), None)
    };
    if desc_ok.is_err() {
        unsafe { let _ = CloseHandle(handle); }
        return Err(format!("Could not verify serial of PhysicalDrive{disk_number}."));
    }
    let handle_ident = crate::disk_identity::parse_device_descriptor(&desc, desc_ret as usize);
    if handle_ident.serial.trim().is_empty() || !handle_ident.serial.trim().eq_ignore_ascii_case(d.serial.trim()) {
        unsafe { let _ = CloseHandle(handle); }
        return Err(format!("PhysicalDrive{disk_number} serial mismatch during gate inspection."));
    }

    // STORAGE_PROPERTY_QUERY: StorageAccessAlignmentProperty, PropertyStandardQuery.
    let query = [6u32, 0u32, 0u32];
    let mut alignment = [0u32; 7];
    returned = 0;
    let alignment_result = unsafe { DeviceIoControl(handle, 2954240, Some(query.as_ptr().cast()), 12, Some(alignment.as_mut_ptr().cast()), 28, Some(&mut returned), None) };
    unsafe { let _ = CloseHandle(handle); }
    if alignment_result.is_err() {
        return Err(format!("Could not determine the sector alignment of PhysicalDrive{disk_number}."));
    }
    let (logical_sector_size, physical_sector_size) = super::parse_alignment_descriptor(&alignment[..], returned)
        .map_err(|e| format!("PhysicalDrive{disk_number}: {e}"))?;
    Ok(PhysicalGateInfo {
        disk_number,
        model: d.model,
        serial: d.serial,
        size: d.size,
        sector_size: logical_sector_size.max(physical_sector_size),
        logical_sector_size,
        physical_sector_size,
        is_boot_system_paging: is_bsp,
        has_formatted_volume: has_fmt,
    })
}

/// STORAGE_ADAPTER_DESCRIPTOR of an open disk (IOCTL_STORAGE_QUERY_PROPERTY, StorageAdapterProperty = 1,
/// PropertyStandardQuery = 0; winioctl.h, SDK 10.0.26100). A query: nothing is sent to the media.
fn adapter_facts(h: HANDLE, overlapped: bool) -> Result<super::nvme_passthrough::AdapterFacts, String> {
    const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
    let q: [u32; 3] = [1, 0, 0];
    let q_bytes: Vec<u8> = q.iter().flat_map(|v| v.to_le_bytes()).collect();
    let mut out = vec![0u8; 256];
    let got = ioctl_on_handle(h, IOCTL_STORAGE_QUERY_PROPERTY, &q_bytes, &mut out, overlapped).map_err(|e| format!("could not read the disk's adapter descriptor: {e}"))?;
    super::nvme_passthrough::parse_adapter_descriptor(&out, got as usize)
}

/// The passthrough engine's facts for a verified raw target, read before any lock or I/O: the adapter
/// descriptor of the disk, read on a handle with no access rights (no data moves, nothing reaches the media).
#[cfg(feature = "gui")]
pub fn passthrough_target(disk_number: u32, _expect_serial: &str, info: &PhysicalGateInfo, max_bs: u64) -> Result<super::nvme_passthrough::PtTarget, String> {
    let name = HSTRING::from(format!("\\\\.\\PhysicalDrive{disk_number}"));
    let h = unsafe { CreateFileW(&name, 0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None) }.map_err(|e| format!("Refused: passthrough engine: could not open PhysicalDrive{disk_number}: {e}"))?;
    let facts = adapter_facts(h, false);
    // SAFETY: `h` was opened above and is not used after this.
    unsafe {
        let _ = CloseHandle(h);
    }
    super::nvme_passthrough::windows_target_facts(&facts?, info.logical_sector_size, max_bs, super::ALIGN).map_err(|e| format!("Refused: passthrough engine: PhysicalDrive{disk_number}: {e}"))
}

/// Without the gui feature the Windows drive reader is not built: refused, as every raw target is.
#[cfg(not(feature = "gui"))]
pub fn passthrough_target(_disk_number: u32, _expect_serial: &str, _info: &PhysicalGateInfo, _max_bs: u64) -> Result<super::nvme_passthrough::PtTarget, String> {
    Err(super::profile_guard::NO_GUI_REFUSAL.into())
}

/// Opens a passthrough worker port on raw disk `disk_number`. IOCTL_SCSI_PASS_THROUGH_DIRECT needs a
/// handle with read and write access (ntddscsi.h: FILE_READ_ACCESS | FILE_WRITE_ACCESS), so the handle is always
/// read-write; the raw gate still keys on `write` (whether the row writes): a read row passes the read gate and can
/// only build READ(16) (`Dir::of(true)`), a write row passes the write gate (ERASE confirmation at run start, no partitions or
/// volumes, the disk held offline). Identity and the adapter are checked again on the opened handle.
pub fn open_physical_passthrough(disk_number: u32, write: bool, expect_serial: &str, target: &super::nvme_passthrough::PtTarget) -> std::io::Result<Port> {
    let info = physical_info(disk_number).map_err(std::io::Error::other)?;
    verify_physical_open_gate(&info, write, expect_serial).map_err(std::io::Error::other)?;
    if !super::nvme_passthrough::ioctl_needs_read_write_handle(super::nvme_passthrough::IOCTL_SCSI_PASS_THROUGH_DIRECT) {
        return Err(std::io::Error::other("unexpected IOCTL access bits"));
    }
    let name = HSTRING::from(format!("\\\\.\\PhysicalDrive{disk_number}"));
    unsafe {
        let file = CreateFileW(&name, 0xC000_0000, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAG_OVERLAPPED, None).map_err(|e| std::io::Error::other(e.to_string()))?;
        let recheck = query_opened_physical_state(file, true)
            .and_then(|(ser, sz, layout)| verify_opened_physical_identity(&info, write, expect_serial, &ser, sz, Ok(layout)))
            .and_then(|()| adapter_facts(file, true))
            .and_then(|a| super::nvme_passthrough::windows_target_facts(&a, info.logical_sector_size, u64::from(target.max_transfer), super::ALIGN))
            .and_then(|t| if t.block_bytes == target.block_bytes { Ok(()) } else { Err(format!("the logical block size changed ({} vs {})", t.block_bytes, target.block_bytes)) });
        if let Err(e) = recheck {
            let _ = CloseHandle(file);
            return Err(std::io::Error::other(e));
        }
        let port = match CreateIoCompletionPort(file, None, 0, 1) {
            Ok(p) => p,
            Err(e) => {
                let _ = CloseHandle(file);
                return Err(std::io::Error::other(e.to_string()));
            }
        };
        let mut p = Port::new(file, port);
        p.pt = Some(*target);
        Ok(p)
    }
}

// What a raw-write run holds on its target. No volume handles (the check only looks for volumes; nothing is locked or
/// dismounted), but the disk itself is held offline (`Persist = FALSE`). `finish` (or the drop) brings it back online when
/// the run ends; after a panic or with unproven workers it stays offline with its marker (see `offline.rs`). No guard when
/// the user had the disk offline already.
pub struct VolumeLocks {
    handles: Vec<HANDLE>,
    _offline: Option<super::offline::OfflineGuard>,
}
unsafe impl Send for VolumeLocks {}

/// The purge with its readback `check` on the `Ok` result, to run inside the hold. A failed check is a sent failure: `sent_fail`
/// builds that error, so the hold and the disk stay as the purge left them (offline, with its marker).
fn inside_hold_check<'a, T, E>(
    f: impl FnOnce(&super::format_hold::SendGate<'_>) -> Result<T, E> + 'a,
    sent_fail: impl FnOnce(String) -> E + 'a,
    check: impl FnOnce(&T) -> Result<(), String> + 'a,
) -> impl FnOnce(&super::format_hold::SendGate<'_>) -> Result<T, E> + 'a {
    move |gate| {
        let t = f(gate)?;
        match check(&t) {
            Ok(()) => Ok(t),
            Err(why) => Err(sent_fail(why)),
        }
    }
}

impl VolumeLocks {
    /// This run took the disk offline (false when there is no guard, or the disk was the user's own offline).
    pub fn holds_offline(&self) -> bool {
        self._offline.as_ref().is_some_and(|g| g.owns())
    }
    /// A guard holds the lock but the offline is the user's own (MapIO took nothing): a Format is never sent to such a disk.
    pub fn guard_not_owned(&self) -> bool {
        self._offline.as_ref().is_some_and(|g| !g.owns())
    }
    /// The run is over: bring the disk back online now and say whether that worked (the drop does it too, but cannot report).
    /// How the disk was when the restore began (`Was::Offline` = held to the end). With `workers_unproven` nothing is
    /// restored: the disk stays offline with its marker.
    pub fn finish(self, workers_unproven: bool) -> Result<super::offline::Was, String> {
        self.finish_with(workers_unproven.then_some(super::offline::HoldReason::Workers))
    }
    /// Run the purge with the format hold set first (see `OfflineGuard::with_format_hold`); a missing guard refuses the purge.
    /// The readback `check` runs on the purge's `Ok` result inside the hold, as on Linux. A failure there is a sent failure
    /// (`sent_fail`): the hold stays and the disk stays offline.
    #[allow(clippy::too_many_arguments)] // the hold, the purge, its three closures, the two error builders and the check; the Linux wrapper has the same shape
    pub fn with_format_hold<T, E>(&self, initial: super::offline::HoldReason, want: Option<super::offline::Want>, f: impl FnOnce(&super::format_hold::SendGate<'_>) -> Result<T, E>, sent: impl Fn(&E) -> bool, size_changed: impl Fn(&T) -> bool, fail: impl FnOnce(String) -> E, sent_fail: impl FnOnce(String) -> E, check: impl FnOnce(&T) -> Result<(), String>) -> Result<T, E> {
        let checked = inside_hold_check(f, sent_fail, check);
        // With the offline hold, the guard's in-send gate runs before the Format round (still offline, no volumes, same serial).
        match &self._offline {
            Some(g) => g.with_format_hold(initial, want, checked, sent, size_changed, fail),
            None => Err(fail(crate::purge::NO_HOLD_REFUSAL.into())),
        }
    }
    /// What tells the planned Sanitize from an older one, recorded with the hold (`OfflineGuard::plan_sanitize`).
    pub fn plan_sanitize(&self, armed: Option<crate::purge::sanitize::Armed>) {
        if let Some(g) = &self._offline {
            g.plan_sanitize(armed);
        }
    }
    /// Linux only: the namespace a hold is on. A Windows hold is a disk offline, so there is no name to bind.
    pub fn bound_namespace(&self) -> Option<String> {
        None
    }
    /// Record why the disk must not be restored (a Format may have reached it); exit and a panic report it.
    pub fn note_hold(&self, reason: Option<super::offline::HoldReason>) {
        if let Some(g) = &self._offline {
            g.note_hold(reason);
        }
    }
    /// `finish` with the reason the disk is kept offline (None restores it).
    pub fn finish_with(mut self, hold: Option<super::offline::HoldReason>) -> Result<super::offline::Was, String> {
        match self._offline.take() {
            Some(g) => g.finish_with(hold),
            None => Ok(super::offline::Was::Online),
        }
    }
}
impl Drop for VolumeLocks {
    fn drop(&mut self) {
        for h in self.handles.drain(..) {
            unsafe { let _ = CloseHandle(h); }
        }
    }
}

/// The real disks behind `offline::OfflineGuard`. Every call opens `\\.\PhysicalDriveN`, reads the serial off the
/// opened handle, refuses if it is not the one asked for, and only then does its one IOCTL: the disk number is never
/// trusted on its own.
pub(crate) struct WinDisks;

const DISK_ACCESS_RW: u32 = 0xC000_0000;

fn open_disk(n: u32, access: u32) -> Result<HANDLE, windows::core::Error> {
    let name = HSTRING::from(format!("\\\\.\\PhysicalDrive{n}"));
    unsafe { CreateFileW(&name, access, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None) }
}

fn serial_of_handle(h: HANDLE) -> Result<String, String> {
    let q = [0u8; 12]; // STORAGE_PROPERTY_QUERY: StorageDeviceProperty, PropertyStandardQuery
    let mut desc = vec![0u8; 4096];
    let got = ioctl_on_handle(h, 0x002D_1400, &q, &mut desc, false)?;
    Ok(crate::disk_identity::parse_device_descriptor(&desc, got as usize).serial)
}

fn open_disk_verified(n: u32, serial: &str) -> Result<HANDLE, String> {
    let h = open_disk(n, DISK_ACCESS_RW).map_err(|e| format!("could not open PhysicalDrive{n}: {e}"))?;
    match serial_of_handle(h) {
        Ok(s) if super::offline::norm_serial(&s) == super::offline::norm_serial(serial) => Ok(h),
        Ok(s) => {
            unsafe { let _ = CloseHandle(h); }
            Err(format!("PhysicalDrive{n} now has serial '{s}', not '{serial}'"))
        }
        Err(e) => {
            unsafe { let _ = CloseHandle(h); }
            Err(format!("could not read the serial of PhysicalDrive{n}: {e}"))
        }
    }
}

impl super::offline::DiskBackend for WinDisks {
    fn volumes_on_disk(&self, disk: u32) -> Result<Vec<String>, String> {
        // A read: the volume enumeration and its extents (no lock, no dismount).
        self::volumes_on_disk(disk)
    }
    fn find(&self, serial: &str, strict: bool) -> Result<Option<u32>, String> {
        // Asks every disk itself (offline ones answer too) instead of a list that may leave them out.
        let want = super::offline::norm_serial(serial);
        let (mut hits, mut unsure) = (Vec::new(), 0u32);
        for n in 0..128u32 {
            match open_disk(n, 0) {
                Err(e) => {
                    let code = (e.code().0 as u32) & 0xFFFF;
                    if code != 2 && code != 3 {
                        unsure += 1; // not "no such disk": it exists and could not be opened
                    }
                }
                Ok(h) => {
                    let r = serial_of_handle(h);
                    unsafe { let _ = CloseHandle(h); }
                    match r {
                        Ok(s) if super::offline::norm_serial(&s) == want => hits.push(n),
                        Ok(_) => {}
                        Err(_) => unsure += 1,
                    }
                }
            }
        }
        match (hits.len(), unsure) {
            (1, 0) => Ok(Some(hits[0])),
            (1, u) if strict => Err(format!("{u} other disk(s) could not be inspected, so PhysicalDrive{} cannot be shown to be the only disk with this serial", hits[0])),
            (1, _) => Ok(Some(hits[0])),
            (0, 0) => Ok(None),
            (0, u) => Err(format!("{u} disk(s) could not be inspected, so the disk cannot be shown to be gone")),
            (_, _) => Err(format!("more than one disk reports serial {serial}: PhysicalDrives {hits:?}")),
        }
    }

    fn is_offline(&self, disk: u32, serial: &str) -> Result<bool, String> {
        let h = open_disk_verified(disk, serial)?;
        let mut out = [0u8; 16];
        let r = ioctl_on_handle(h, super::offline::IOCTL_DISK_GET_DISK_ATTRIBUTES, &[], &mut out, false);
        unsafe { let _ = CloseHandle(h); }
        let got = r.map_err(|e| format!("could not read the attributes of PhysicalDrive{disk}: {e}"))?;
        Ok(super::offline::parse_get_attributes(&out, got as usize)? & super::offline::DISK_ATTRIBUTE_OFFLINE != 0)
    }

    fn set_offline(&self, disk: u32, serial: &str, offline: bool) -> Result<(), String> {
        let h = open_disk_verified(disk, serial)?;
        let r = ioctl_on_handle(h, super::offline::IOCTL_DISK_SET_DISK_ATTRIBUTES, &super::offline::set_attributes_input(offline), &mut [], false);
        unsafe { let _ = CloseHandle(h); }
        r.map(|_| ()).map_err(|e| format!("PhysicalDrive{disk} {} request failed: {e}", if offline { "offline" } else { "online" }))
    }
}

/// A writable raw target was required to have no volumes (the gate refuses partitions and formatted volumes), so a
/// volume found now means the disk changed after the gate: refuse, never lock-and-dismount someone's data volume.
pub(crate) fn refuse_volumes_at_lock_time(disk_number: u32, volumes: &[VolumeRecord]) -> Result<(), String> {
    for v in volumes {
        if v.extents_unknown {
            return Err(format!("Refused: volume {} could not be mapped to a disk, so PhysicalDrive{disk_number} cannot be shown free of volumes.", v.volume_guid));
        }
        if v.disk_numbers.contains(&disk_number) {
            return Err(format!("Refused: volume {} appeared on PhysicalDrive{disk_number} after the safety check; raw writes were not started and nothing was dismounted.", v.volume_guid));
        }
    }
    Ok(())
}

/// The disk number is only a label; the check is for the drive whose serial the user confirmed (nothing is locked).
pub(crate) fn check_lock_identity(info: &PhysicalGateInfo, expect_serial: &str) -> Result<(), String> {
    if info.serial.trim().is_empty() || !info.serial.trim().eq_ignore_ascii_case(expect_serial.trim()) {
        return Err(format!("Refused: PhysicalDrive{} now has serial '{}', not the confirmed '{}'.", info.disk_number, info.serial, expect_serial));
    }
    Ok(())
}

/// Step for a writable raw target, bound to the confirmed serial: proves no volume is on the disk at this moment (any
/// volume found is a refusal; nothing is dismounted), then sets the disk offline (not persistent) so none can appear
/// during the run. The returned value brings it back online when dropped. If it cannot be set offline the run is refused.
pub fn lock_raw_target_volumes(disk_number: u32, expect_serial: &str) -> Result<VolumeLocks, String> {
    let info = physical_info(disk_number)?;
    check_lock_identity(&info, expect_serial)?;
    refuse_volumes_at_lock_time(disk_number, &enumerate_all_volumes()?)?;
    use super::offline;
    let (backend, store) = offline::production().map_err(|e| format!("Refused: {e}; raw writes were not started."))?;
    let guard = offline::OfflineGuard::take_offline(&offline::global(), backend, store, expect_serial, disk_number, &info.model, &super::offline::serial_hash(&info.serial), offline::boot_now(), offline::Timing::DEFAULT)?;
    Ok(VolumeLocks { handles: Vec::new(), _offline: guard })
}


/// The CreateFile flags for a raw device open: the overlapped flag on the async path, the no-buffering and write-through
/// flags the row asks for, and FILE_FLAG_RANDOM_ACCESS when the row's mode sends the hint (MapIO mode; DiskSpd mode none).
pub(super) fn physical_open_flags(unbuffered: bool, write_through: bool, random_hint: bool, overlapped: bool) -> u32 {
    let mut flags = if overlapped { FILE_FLAG_OVERLAPPED.0 } else { 0 };
    if unbuffered {
        flags |= NO_BUFFERING;
    }
    if write_through {
        flags |= WRITE_THROUGH;
    }
    if random_hint {
        flags |= RANDOM_ACCESS;
    }
    flags
}

pub fn open_physical_async(disk_number: u32, write: bool, unbuffered: bool, write_through: bool, random_hint: bool, expect_serial: &str) -> std::io::Result<Port> {
    let info = physical_info(disk_number).map_err(std::io::Error::other)?;
    verify_physical_open_gate(&info, write, expect_serial).map_err(std::io::Error::other)?;
    let flags = physical_open_flags(unbuffered, write_through, random_hint, true);
    let access = 0x8000_0000u32 | if write { 0x4000_0000 } else { 0 };
    let name = HSTRING::from(format!("\\\\.\\PhysicalDrive{disk_number}"));
    unsafe {
        let file = CreateFileW(&name, access, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(flags), None).map_err(|e| std::io::Error::other(e.to_string()))?;
        let recheck = query_opened_physical_state(file, true).and_then(|(ser, sz, layout)| {
            verify_opened_physical_identity(&info, write, expect_serial, &ser, sz, Ok(layout))
        });
        if let Err(e) = recheck {
            let _ = CloseHandle(file);
            return Err(std::io::Error::other(e));
        }
        let port = match CreateIoCompletionPort(file, None, 0, 1) {
            Ok(p) => p,
            Err(e) => {
                let _ = CloseHandle(file);
                return Err(std::io::Error::other(e.to_string()));
            }
        };
        Ok(Port::new(file, port))
    }
}

pub fn open_physical_sync(disk_number: u32, write: bool, unbuffered: bool, write_through: bool, random_hint: bool, expect_serial: &str) -> std::io::Result<File> {
    let info = physical_info(disk_number).map_err(std::io::Error::other)?;
    verify_physical_open_gate(&info, write, expect_serial).map_err(std::io::Error::other)?;
    let flags = physical_open_flags(unbuffered, write_through, random_hint, false);
    let f = OpenOptions::new().read(true).write(write).share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0).custom_flags(flags).open(format!("\\\\.\\PhysicalDrive{disk_number}"))?;
    use std::os::windows::io::AsRawHandle;
    let h = HANDLE(f.as_raw_handle() as _);
    let recheck = query_opened_physical_state(h, false).and_then(|(ser, sz, layout)| {
        verify_opened_physical_identity(&info, write, expect_serial, &ser, sz, Ok(layout))
    });
    if let Err(e) = recheck {
        drop(f);
        return Err(std::io::Error::other(e));
    }
    Ok(f)
}

/// Kernel and user CPU time of the calling thread, in 100 ns units; None if Windows refused.
pub fn thread_times() -> Option<(u64, u64)> {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::{GetCurrentThread, GetThreadTimes};
    let (mut c, mut e, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    // SAFETY: GetCurrentThread returns a pseudo handle valid for the calling thread; all four pointers are to
    // live local FILETIMEs.
    unsafe { GetThreadTimes(GetCurrentThread(), &mut c, &mut e, &mut k, &mut u) }.ok()?;
    Some((ft(k), ft(u)))
}
fn ft(t: windows::Win32::Foundation::FILETIME) -> u64 {
    ((t.dwHighDateTime as u64) << 32) | t.dwLowDateTime as u64
}

/// System-wide idle, kernel (idle included) and user time, 100 ns units; None if Windows refused.
pub fn system_times() -> Option<super::SysTimes> {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::GetSystemTimes;
    let (mut i, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
    // SAFETY: the three pointers are to live local FILETIMEs.
    unsafe { GetSystemTimes(Some(&mut i), Some(&mut k), Some(&mut u)) }.ok()?;
    Some(super::SysTimes { idle: ft(i), kernel: ft(k), user: ft(u) })
}

/// CPU time (kernel + user, 100 ns units, every thread of this process) so far; None if Windows refused. The same unit as
/// `system_times`, so the quiet gate can take MapIO's own work out of the machine's busy share.
pub fn own_process_times() -> Option<u64> {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let (mut c, mut e, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    // SAFETY: GetCurrentProcess is a pseudo handle; the four pointers are to live local FILETIMEs.
    unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) }.ok()?;
    Some(ft(k) + ft(u))
}

/// Reads `(bytes_read + bytes_written, read_ops + write_ops)` from `IOCTL_DISK_PERFORMANCE`.
pub fn disk_io_counters(drive: &str, physical_disk: Option<u32>) -> Option<(u64, u64)> {
    use windows::Win32::System::IO::DeviceIoControl;
    const IOCTL_DISK_PERFORMANCE: u32 = 0x0007_0020;
    let path = match physical_disk {
        Some(n) => format!("\\\\.\\PhysicalDrive{n}"),
        None => format!("\\\\.\\{}", drive.trim_end_matches('\\')),
    };
    let name = HSTRING::from(path);
    let h = unsafe { CreateFileW(&name, 0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None) }.ok()?;
    let mut buf = [0u8; 88];
    let mut ret = 0u32;
    let ok = unsafe { DeviceIoControl(h, IOCTL_DISK_PERFORMANCE, None, 0, Some(buf.as_mut_ptr().cast()), buf.len() as u32, Some(&mut ret), None) }.is_ok();
    unsafe { let _ = CloseHandle(h); }
    if !ok || ret < 48 { return None; }
    let br = i64::from_le_bytes(buf[0..8].try_into().unwrap()).max(0) as u64;
    let bw = i64::from_le_bytes(buf[8..16].try_into().unwrap()).max(0) as u64;
    let ro = u32::from_le_bytes(buf[40..44].try_into().unwrap()) as u64;
    let wo = u32::from_le_bytes(buf[44..48].try_into().unwrap()) as u64;
    Some((br.saturating_add(bw), ro.saturating_add(wo)))
}

/// The logical CPU the calling thread runs on right now: its processor group and number in that group.
pub fn current_cpu(group: u16) -> super::Cpu {
    // SAFETY: no arguments, no memory; returns the number within the thread's current group.
    let n = unsafe { windows::Win32::System::Threading::GetCurrentProcessorNumber() };
    super::Cpu { group, number: n.min(255) as u8 }
}

/// The processor group the calling thread belongs to (0 if Windows refused). Limitation: read once per worker; an
/// unpinned thread that Windows moves to another group later keeps the first group in its CPU labels. Machines with
/// more than one processor group are not otherwise handled specially.
pub fn current_group() -> u16 {
    use windows::Win32::System::SystemInformation::GROUP_AFFINITY;
    use windows::Win32::System::Threading::{GetCurrentThread, GetThreadGroupAffinity};
    let mut ga = GROUP_AFFINITY::default();
    // SAFETY: pseudo handle of the calling thread; `ga` is a live local.
    if unsafe { GetThreadGroupAffinity(GetCurrentThread(), &mut ga) }.as_bool() {
        ga.Group
    } else {
        0
    }
}

/// Pins the calling thread to one logical CPU.
pub fn pin_current_thread(cpu: super::Cpu) -> Result<(), String> {
    use windows::Win32::System::SystemInformation::GROUP_AFFINITY;
    use windows::Win32::System::Threading::{GetCurrentThread, SetThreadGroupAffinity};
    if cpu.number as u32 >= usize::BITS {
        return Err(format!("CPU {cpu} is outside a processor group mask"));
    }
    let ga = GROUP_AFFINITY { Mask: 1usize << cpu.number, Group: cpu.group, Reserved: [0; 3] };
    // SAFETY: pseudo handle of the calling thread; `ga` is a live, fully initialised GROUP_AFFINITY; no
    // previous affinity is asked for.
    if unsafe { SetThreadGroupAffinity(GetCurrentThread(), &ga, None) }.as_bool() {
        Ok(())
    } else {
        Err(format!("Windows refused to pin a worker to CPU {cpu}: {}", std::io::Error::last_os_error()))
    }
}

/// The processor-core records of GetLogicalProcessorInformationEx(RelationProcessorCore), raw.
pub fn core_records() -> Result<Vec<u8>, String> {
    relation_records(windows::Win32::System::SystemInformation::RelationProcessorCore)
}

/// The cache records of GetLogicalProcessorInformationEx(RelationCache), raw.
pub fn cache_records() -> Result<Vec<u8>, String> {
    relation_records(windows::Win32::System::SystemInformation::RelationCache)
}

/// The NUMA node records of GetLogicalProcessorInformationEx, raw: RelationNumaNodeEx where the build has it (Windows 10
/// build 20348 and later), which returns a node's full affinity across processor groups; else RelationNumaNode, the
/// relation older builds answer. Either is parsed by `topology::parse_numa`.
pub fn numa_records() -> Result<Vec<u8>, String> {
    use windows::Win32::System::SystemInformation::{RelationNumaNode, RelationNumaNodeEx};
    relation_records(RelationNumaNodeEx).or_else(|_| relation_records(RelationNumaNode))
}

fn relation_records(rel: windows::Win32::System::SystemInformation::LOGICAL_PROCESSOR_RELATIONSHIP) -> Result<Vec<u8>, String> {
    use windows::Win32::System::SystemInformation::{GetLogicalProcessorInformationEx, SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX};
    let mut len = 0u32;
    // SAFETY: a null buffer with length 0 only asks for the needed size.
    let _ = unsafe { GetLogicalProcessorInformationEx(rel, None, &mut len) };
    if len == 0 || len > 16 << 20 {
        return Err(format!("the processor layout query returned {len} bytes"));
    }
    // u64 storage keeps the records 8-byte aligned, as the structures need.
    let mut store = vec![0u64; (len as usize).div_ceil(8)];
    let mut got = (store.len() * 8) as u32;
    // SAFETY: `store` holds at least `got` writable bytes, aligned for the record type.
    unsafe { GetLogicalProcessorInformationEx(rel, Some(store.as_mut_ptr() as *mut SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX), &mut got) }.map_err(|e| format!("could not read the processor layout: {e}"))?;
    let got = (got as usize).min(store.len() * 8);
    Ok(store.iter().flat_map(|w| w.to_le_bytes()).take(got).collect())
}

/// Starts one request. Returns the Windows error code if Windows refused it.
/// IoRing: queues the request on the ring (the ring submits when the worker waits). None when the port is IOCP.
fn ring_queue(p: &Port, s: &mut Slot, off: u64, read: bool, start: Option<std::time::Instant>) -> Option<Result<(), u32>> {
    let mut ring = p.ring.borrow_mut();
    let ring = ring.as_mut()?;
    s.is_read = read;
    s.start = start.unwrap_or_else(std::time::Instant::now);
    let user = s as *mut Slot as usize;
    Some(ring.build(s.buf, s.len, off, read, user, p.file))
}

pub unsafe fn submit(p: &Port, s: &mut Slot, off: u64, read: bool) -> Result<(), u32> {
    submit_at(p, s, off, read, None)
}

/// `submit` with the start time given by the caller (`Tuning::clock` "batch": the completion batch's stamp, so no
/// clock read here); None reads the clock as `submit` does.
pub unsafe fn submit_at(p: &Port, s: &mut Slot, off: u64, read: bool, start: Option<std::time::Instant>) -> Result<(), u32> {
    if let Some(r) = ring_queue(p, s, off, read, start) {
        return r;
    }
    s.ov = OVERLAPPED::default();
    s.ov.Anonymous.Anonymous.Offset = off as u32;
    s.ov.Anonymous.Anonymous.OffsetHigh = (off >> 32) as u32;
    s.is_read = read;
    s.start = start.unwrap_or_else(p.now);
    s.issued = None;
    let ov = &mut s.ov as *mut OVERLAPPED;
    let r = if let Some(t) = p.pt {
        let t0 = std::time::Instant::now();
        let r = pass_through(p, s, off, read, t, ov)?;
        // Pending (ERROR_IO_PENDING) or finished inside the call: the second kind never overlaps the next request.
        let pending = r.is_err() && GetLastError() == ERROR_IO_PENDING;
        if r.is_ok() || pending {
            let mut st = p.pt_issue.get();
            st.note(pending, t0.elapsed().as_nanos() as u64);
            p.pt_issue.set(st);
        }
        r
    } else if read {
        ReadFile(p.file, Some(std::slice::from_raw_parts_mut(s.buf, s.len as usize)), None, Some(ov))
    } else {
        WriteFile(p.file, Some(std::slice::from_raw_parts(s.buf, s.len as usize)), None, Some(ov))
    };
    match r {
        Ok(()) => {
            s.issued = p.accept_stamp.get().then(p.now);
            p.pending.set(p.pending.get() + 1);
            Ok(())
        }
        Err(_) => {
            let e = GetLastError();
            if e == ERROR_IO_PENDING {
                s.issued = p.accept_stamp.get().then(p.now);
                p.pending.set(p.pending.get() + 1);
                Ok(())
            } else {
                Err(e.0)
            }
        }
    }
}

/// Timeout of one passthrough command, seconds (SCSI_PASS_THROUGH_DIRECT.TimeOutValue).
const PT_TIMEOUT_S: u32 = 30;
/// winerror.h ERROR_INVALID_PARAMETER: a request the passthrough engine refuses before any IOCTL.
const ERROR_INVALID_PARAMETER: u32 = 87;

/// The passthrough request for this slot: SCSI READ(16) or WRITE(16) built from the typed direction only,
/// for whole logical blocks, sent with IOCTL_SCSI_PASS_THROUGH_DIRECT on the overlapped disk handle. The IOCTL buffer is
/// the slot's own `pt` (in and out: METHOD_BUFFERED copies the status and sense back at completion). Refused before any
/// IOCTL (ERROR_INVALID_PARAMETER) when the request is not whole blocks or is over the transfer limit.
///
/// # Safety
/// `s` and its buffer must stay alive until the completion is taken from the port (the worker keeps slots boxed).
unsafe fn pass_through(p: &Port, s: &mut Slot, off: u64, read: bool, t: super::nvme_passthrough::PtTarget, ov: *mut OVERLAPPED) -> Result<windows::core::Result<()>, u32> {
    use super::nvme_passthrough::{block_range_at, Dir, SptdWithSense, IOCTL_SCSI_PASS_THROUGH_DIRECT};
    s.pt_on = true;
    if s.len > t.max_transfer {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let r = block_range_at(off, s.len, t.block_bytes).map_err(|_| ERROR_INVALID_PARAMETER)?;
    s.pt = SptdWithSense::build(&r, Dir::of(read), s.buf, PT_TIMEOUT_S).map_err(|_| ERROR_INVALID_PARAMETER)?;
    let size = std::mem::size_of::<SptdWithSense>() as u32;
    let io = &mut s.pt as *mut SptdWithSense as *mut core::ffi::c_void;
    // SAFETY: `io` points at the slot's own SPTD plus sense area (`size` bytes), alive until completion; `ov` is the
    // slot's OVERLAPPED; the data buffer named inside the SPTD is the slot's buffer of `s.len` bytes.
    Ok(windows::Win32::System::IO::DeviceIoControl(p.file, IOCTL_SCSI_PASS_THROUGH_DIRECT, Some(io as *const core::ffi::c_void), size, Some(io), size, None, Some(ov)))
}

/// Windows always uses I/O completion ports: no ring to fall back from.
pub fn uring_state(_p: &Port) -> Option<bool> {
    None
}

/// The byte offset the slot's request was issued at (the error log keeps it), read back from its OVERLAPPED.
pub fn slot_offset(s: &Slot) -> u64 {
    // SAFETY: `submit` wrote both halves of the offset into this OVERLAPPED; reading them back is a plain field read.
    unsafe { (s.ov.Anonymous.Anonymous.Offset as u64) | ((s.ov.Anonymous.Anonymous.OffsetHigh as u64) << 32) }
}

/// How a finished request ended: `Ok` when it moved all `len` bytes, else the NTSTATUS (or a short count). A
/// passthrough request is judged by its own answer instead: the NTSTATUS, then the SCSI status (with the sense kept raw),
/// then the bytes the driver says it moved (`InternalHigh` is the IOCTL's output size there, not the data length).
pub fn outcome(s: &Slot) -> Result<(), String> {
    if s.pt_on {
        return super::nvme_passthrough::sptd_outcome(s.ov.Internal as u32, &s.pt, s.len);
    }
    let status = s.ov.Internal as u32;
    let got = s.ov.InternalHigh as u64;
    if (status as i32) < 0 {
        Err(format!("Windows status 0x{status:08X}"))
    } else if got != s.len as u64 {
        Err(format!("short transfer: {got} of {} bytes", s.len))
    } else {
        Ok(())
    }
}

/// Waits up to `ms` for finished requests; fills `out` with the slots that completed (at most the default reap max).
pub fn wait(p: &Port, out: &mut Vec<*mut Slot>, ms: u32) {
    let mut e = Entries::new(DEFAULT_REAP_MAX as usize);
    wait_with(p, &mut e, out, ms);
}

/// A completion buffer the worker owns for its whole run: `n` entries (the reap max, at least 1; the worker passes the
/// smaller of the reap max and its requests in flight, since more completions than that cannot come) and the fewest
/// completions a wait must return before it returns (the reap min).
pub struct Entries {
    v: Vec<OVERLAPPED_ENTRY>,
    min: u32,
}
impl Entries {
    pub fn new(n: usize) -> Entries {
        Entries { v: vec![OVERLAPPED_ENTRY::default(); n.max(1)], min: 1 }
    }
    /// The fewest completions a wait returns before it returns (clamped by the caller to the requests in flight). The
    /// buffer's length is a usize; the wait's count is a u32, so a longer buffer waits for u32::MAX at most.
    pub fn set_min(&mut self, min: u32) {
        self.min = min.clamp(1, u32::try_from(self.v.len()).unwrap_or(u32::MAX));
    }
}

/// `wait` into a caller-owned buffer (not zeroed per call). Takes at most `reap max` completions. With `reap min` above
/// one it keeps waiting, for the time left, until it has that many (GetQueuedCompletionStatusEx returns what is there,
/// not a minimum, so the minimum is built from calls). Returns early on timeout with whatever it has.
pub fn wait_with(p: &Port, e: &mut Entries, out: &mut Vec<*mut Slot>, ms: u32) {
    out.clear();
    if let Some(ring) = p.ring.borrow_mut().as_mut() {
        // IoRing: submit what is queued, then take completions with the same minimum and maximum as IOCP. A hard error
        // fails every request still in flight (so the worker's loop ends) and marks the port leaked.
        if let Some(hr) = ring.failed() {
            for u in ring.fail_inflight(hr) {
                // SAFETY: a slot address handed to the ring by `ring_queue`; the worker keeps slots alive until it ends.
                unsafe { super::sys_ioring::Ring::record(&mut (*(u as *mut Slot)).ov, hr.0, 0) };
                out.push(u as *mut Slot);
            }
            p.leak.store(true, std::sync::atomic::Ordering::SeqCst);
            return;
        }
        let mut got: Vec<(usize, i32, usize)> = Vec::with_capacity(e.v.len());
        let min = e.min.min(ring.in_flight() as u32).max(1);
        ring.wait_into(&mut got, e.v.len(), min, ms);
        for (u, res, info) in got {
            // SAFETY: as above; completion data written here is what `outcome` reads.
            unsafe { super::sys_ioring::Ring::record(&mut (*(u as *mut Slot)).ov, res, info) };
            out.push(u as *mut Slot);
        }
        return;
    }
    let start = std::time::Instant::now();
    let mut got = 0usize;
    loop {
        let left = if got == 0 { ms } else { ms.saturating_sub(start.elapsed().as_millis() as u32) };
        let mut n = 0u32;
        // SAFETY: `e.v[got..]` is a valid, writable part of the entries buffer; `port` is open.
        let ok = unsafe { GetQueuedCompletionStatusEx(p.port, &mut e.v[got..], &mut n as *mut u32, left, false) }.is_ok();
        if !ok {
            break;
        }
        got += n as usize;
        if got as u32 >= e.min || got >= e.v.len() || ms == 0 || start.elapsed().as_millis() as u32 >= ms {
            break;
        }
    }
    for x in &e.v[..got] {
        if !x.lpOverlapped.is_null() {
            out.push(x.lpOverlapped as *mut Slot);
        }
    }
    p.note_completed(out.len());
}

/// What IoRing can be built at this queue depth, probed by building a ring and dropping it. No target is opened. The
/// polled rings are Linux only, so their fields stay empty here.
pub fn engine_caps(qd: u32) -> super::io_knobs::EngineCaps {
    super::io_knobs::EngineCaps { ioring: super::sys_ioring::Ring::create(qd).err(), iopoll: None, sqpoll: None, libaio: None }
}

#[allow(dead_code)] // no caller in the tree yet
pub fn flush(p: &Port) {
    let _ = flush_result(p);
}

/// The fsync limit a setting names, the same mapping as `sys_unix::flush_limit_for`: None (unset) is the default
/// (`DEFAULT_FLUSH_TIMEOUT_S`), 0 waits without limit, any other value is that many seconds.
pub(crate) fn flush_limit_for(secs: Option<u64>) -> Option<std::time::Duration> {
    match secs {
        None => Some(std::time::Duration::from_secs(super::spec::DEFAULT_FLUSH_TIMEOUT_S)),
        Some(0) => None,
        Some(s) => Some(std::time::Duration::from_secs(s)),
    }
}

/// Takes `BenchConfig::flush_timeout_s` for a port. FlushFileBuffers has no timeout of its own, so a limit is enforced by
/// `FlushWatch` (a watcher that cancels the flushing thread's synchronous I/O at the deadline and reports ERROR_TIMEOUT).
pub fn set_flush_limit(p: &Port, secs: Option<u64>) {
    p.flush_limit.set(flush_limit_for(secs));
}

/// FlushFileBuffers with its failure reported (the error code), for the flushing loops. With a limit set, a flush still
/// running at the deadline is cancelled and reported as ERROR_TIMEOUT (1460), the Windows counterpart of the Linux
/// io_uring fsync's ETIMEDOUT.
pub fn flush_result(p: &Port) -> Result<(), u32> {
    if let Some(ring) = p.ring.borrow_mut().as_mut() {
        // IoRing: the flush is an operation on the ring, checked by its own completion.
        ring.build_flush(p.file)?;
        return ring.wait_flush();
    }
    let Some(limit) = p.flush_limit.get() else {
        return unsafe { FlushFileBuffers(p.file) }.map_err(|e| e.code().0 as u32);
    };
    let mut watch = p.flush_watch.borrow_mut();
    if watch.is_none() {
        *watch = Some(FlushWatch::start().map_err(|_| ERROR_NOT_ENOUGH_MEMORY.0)?);
    }
    match watch.as_ref() {
        Some(w) => w.flush(p.file, limit),
        None => Err(ERROR_NOT_ENOUGH_MEMORY.0),
    }
}

/// The deadline watcher for one port's FlushFileBuffers. The flush blocks the thread that calls it and has no timeout, so
/// the watcher thread cancels that thread's synchronous I/O (CancelSynchronousIo) when the deadline passes while the flush
/// is still armed. The cancelled flush fails (ERROR_OPERATION_ABORTED) and is reported as ERROR_TIMEOUT. One watcher thread
/// per port, started by its first flush with a limit and joined when the port drops.
/// A flush costs two short lock holds and nothing else: the flushing thread's handle is duplicated once (per thread),
/// and the watcher is woken only when it sleeps with no deadline or past the new one. Measured on G: before this, the
/// handle pair and two wake-ups per flush cost about 2.7% of RND4K Q1 write + flush IOPS (2,576 vs 2,647, both orders).
struct FlushWatch {
    shared: std::sync::Arc<(std::sync::Mutex<WatchState>, std::sync::Condvar)>,
    thread: Option<std::thread::JoinHandle<()>>,
    /// (thread id, duplicated real handle) of the thread that last flushed; closed when the watch drops, after the
    /// watcher thread is joined.
    flusher: std::cell::Cell<Option<(u32, isize)>>,
}

#[derive(Default)]
struct WatchState {
    /// The flush in progress, if any.
    armed: Option<Armed>,
    shutdown: bool,
    /// When the watcher's current sleep ends: None while it waits with no deadline (it then needs a wake-up to see a
    /// new flush). Set by the watcher under the lock before it waits.
    wake_at: Option<std::time::Instant>,
}

struct Armed {
    /// None when the limit is too large to add to the clock: the flush then waits without limit.
    deadline: Option<std::time::Instant>,
    /// A duplicate of the flushing thread's handle (the raw value, so the state is Send). The flusher closes it after it
    /// disarms under the lock, and the watcher only uses it under that lock.
    thread: isize,
    /// Set when the watcher cancelled this flush.
    fired: bool,
}

impl FlushWatch {
    fn start() -> std::io::Result<FlushWatch> {
        let shared = std::sync::Arc::new((std::sync::Mutex::new(WatchState::default()), std::sync::Condvar::new()));
        let for_thread = shared.clone();
        let thread = std::thread::Builder::new().name("mapio-flush-watch".into()).spawn(move || watch(&for_thread))?;
        Ok(FlushWatch { shared, thread: Some(thread), flusher: std::cell::Cell::new(None) })
    }

    /// A real handle to the calling thread, duplicated once per thread and kept until the watch drops.
    fn flusher_handle(&self) -> Result<isize, u32> {
        // SAFETY: GetCurrentThreadId takes nothing and returns this thread's id.
        let id = unsafe { GetCurrentThreadId() };
        if let Some((tid, h)) = self.flusher.get() {
            if tid == id {
                return Ok(h);
            }
            // Another thread flushes now. No flush is armed (this call runs between flushes, and the port is used by
            // one thread at a time), so the watcher holds no copy of the old handle.
            // SAFETY: `h` came from DuplicateHandle below and is closed once, here or in Drop.
            unsafe {
                let _ = CloseHandle(HANDLE(h as *mut core::ffi::c_void));
            }
            self.flusher.set(None);
        }
        // SAFETY: GetCurrentProcess and GetCurrentThread return pseudo-handles that need no close; DuplicateHandle makes a
        // real handle to this thread (DUPLICATE_SAME_ACCESS), closed above or in Drop.
        let mut dup = HANDLE::default();
        unsafe { DuplicateHandle(GetCurrentProcess(), GetCurrentThread(), GetCurrentProcess(), &mut dup, 0, false, DUPLICATE_SAME_ACCESS) }
            .map_err(|e| e.code().0 as u32)?;
        self.flusher.set(Some((id, dup.0 as isize)));
        Ok(dup.0 as isize)
    }

    /// FlushFileBuffers on `file`, cancelled at `limit`. Returns the error code of the flush, or ERROR_TIMEOUT when the
    /// watcher cancelled it.
    fn flush(&self, file: HANDLE, limit: std::time::Duration) -> Result<(), u32> {
        let thread = self.flusher_handle()?;
        let deadline = std::time::Instant::now().checked_add(limit);
        {
            let (lock, cv) = &*self.shared;
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            st.armed = Some(Armed { deadline, thread, fired: false });
            // A watcher sleeping to an earlier time wakes by itself and re-reads the new deadline; wake it only when it
            // sleeps with no deadline or past this one.
            if let Some(dl) = deadline {
                if st.wake_at.is_none_or(|w| w > dl) {
                    cv.notify_all();
                }
            }
        }
        // SAFETY: `file` is the port's open handle; FlushFileBuffers takes no buffer.
        let res = unsafe { FlushFileBuffers(file) };
        // Disarm. No wake-up: a watcher that wakes with nothing armed goes back to waiting without a deadline.
        let fired = {
            let (lock, _) = &*self.shared;
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            st.armed.take().is_some_and(|a| a.fired)
        };
        match res {
            Ok(()) => Ok(()),
            Err(_) if fired => Err(ERROR_TIMEOUT.0),
            Err(e) => Err(e.code().0 as u32),
        }
    }
}

impl Drop for FlushWatch {
    fn drop(&mut self) {
        {
            let (lock, cv) = &*self.shared;
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            st.shutdown = true;
            cv.notify_all();
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        if let Some((_, h)) = self.flusher.take() {
            // SAFETY: the duplicated handle from flusher_handle, closed once; the watcher thread has been joined.
            unsafe {
                let _ = CloseHandle(HANDLE(h as *mut core::ffi::c_void));
            }
        }
    }
}

/// The watcher loop: sleeps until the armed flush's deadline, then cancels that thread's synchronous I/O once.
fn watch(shared: &(std::sync::Mutex<WatchState>, std::sync::Condvar)) {
    let (lock, cv) = shared;
    let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if st.shutdown {
            return;
        }
        let wait = match st.armed.as_mut() {
            Some(a) if !a.fired => match a.deadline {
                Some(dl) => {
                    let now = std::time::Instant::now();
                    if now >= dl {
                        // SAFETY: `a.thread` is the flusher's duplicate handle of this thread; the flusher closes it only
                        // after it disarms, and disarming takes this lock. CancelSynchronousIo only cancels the thread's
                        // pending synchronous I/O (the FlushFileBuffers in progress).
                        unsafe {
                            let _ = CancelSynchronousIo(HANDLE(a.thread as *mut core::ffi::c_void));
                        }
                        a.fired = true;
                        None
                    } else {
                        Some(dl - now)
                    }
                }
                None => None,
            },
            _ => None,
        };
        st.wake_at = wait.and_then(|d| std::time::Instant::now().checked_add(d));
        st = match wait {
            Some(d) => cv.wait_timeout(st, d).map(|(g, _)| g).unwrap_or_else(|e| e.into_inner().0),
            None => cv.wait(st).unwrap_or_else(|e| e.into_inner()),
        };
    }
}

/// The engine this port runs on, as the result records it ("ioring" or "iocp").
#[cfg_attr(not(test), allow(dead_code))]
pub fn variant(p: &Port) -> &'static str {
    p.variant()
}

/// Registers a worker's request buffers (address, length) and its file with the ring, so requests name them by index.
/// Refused on IOCP: there is no registration there. Called before the first request.
/// The port's setup before its first request, the same call Linux takes: registrations on the ring, and no polled setup,
/// which Windows does not have (IOPOLL and SQPOLL are io_uring only; `io_knobs` refuses them here first).
pub fn configure_io(p: &Port, regions: &[(usize, u32)], poll: super::spec::PollMode, _qd: u32) -> Result<(), String> {
    match poll {
        super::spec::PollMode::Iopoll | super::spec::PollMode::Sqpoll => Err("Windows has no polled completion (IOPOLL) or kernel submit thread (SQPOLL): use spin or none".into()),
        _ if regions.is_empty() => Ok(()),
        _ => register_io(p, regions),
    }
}

pub fn register_io(p: &Port, regions: &[(usize, u32)]) -> Result<(), String> {
    match p.ring.borrow_mut().as_mut() {
        Some(ring) => ring.register(regions, Some(p.file)),
        None => Err("registered buffers need the IoRing engine: IOCP has no registration".into()),
    }
}

/// Opens the test file for IoRing (`Engine::Ioring`): the same access, caching flags and identity check as
/// `open_async_as`, but with no completion port, and the ring created for `qd` requests in flight.
pub fn open_ioring_as(path: &Path, access: u32, random_hint: bool, unbuffered: bool, write_through: bool, expect: FileIdent, qd: u32) -> std::io::Result<Port> {
    let mut flags = FILE_FLAG_OVERLAPPED.0;
    if random_hint {
        flags |= RANDOM_ACCESS;
    }
    if unbuffered {
        flags |= NO_BUFFERING;
    }
    if write_through {
        flags |= WRITE_THROUGH;
    }
    let name = HSTRING::from(path.as_os_str());
    unsafe {
        let file = CreateFileW(&name, access, file_share(), None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(flags), None).map_err(|e| std::io::Error::other(e.to_string()))?;
        if let Err(e) = check_ident(file, expect) {
            let _ = CloseHandle(file);
            return Err(e);
        }
        let ring = match super::sys_ioring::Ring::create(qd) {
            Ok(r) => r,
            Err(why) => {
                let _ = CloseHandle(file);
                return Err(std::io::Error::other(why));
            }
        };
        let port = Port::new(file, HANDLE::default());
        *port.ring.borrow_mut() = Some(ring);
        Ok(port)
    }
}
#[allow(dead_code)] // no caller in the tree yet
pub fn flush_file(f: &File) {
    let _ = f.sync_all();
}

/// Physical memory the system reports as available now (`GlobalMemoryStatusEx`, `ullAvailPhys`); None when the call fails.
pub fn available_physical_memory() -> Option<u64> {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut m = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: `m` is a live MEMORYSTATUSEX and its dwLength is set to its own size, as the API requires.
    unsafe { GlobalMemoryStatusEx(&mut m) }.ok()?;
    Some(m.ullAvailPhys)
}

/// Bytes this user may use on the volume holding `path` (`GetDiskFreeSpaceExW` takes any folder on the volume).
pub fn free_bytes_at(path: &Path) -> Option<u64> {
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let folder = HSTRING::from(path.to_string_lossy().as_ref());
    let mut free = 0u64;
    // SAFETY: `folder` and `free` are live for the call; no other output is requested.
    unsafe { GetDiskFreeSpaceExW(&folder, Some(&mut free as *mut u64), None, None).ok()? };
    Some(free)
}

/// The file has already been extended to its final size. Require physical allocation.
pub(super) fn reserve_map(file: &File, bytes: u64) -> std::io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Storage::FileSystem::{SetFileInformationByHandle, FileAllocationInfo, FILE_ALLOCATION_INFO};
    let info = FILE_ALLOCATION_INFO { AllocationSize: i64::try_from(bytes).map_err(std::io::Error::other)? };
    // SAFETY: the writable file and fixed-size allocation record live until the call returns.
    unsafe { SetFileInformationByHandle(HANDLE(file.as_raw_handle() as _), FileAllocationInfo,
        std::ptr::from_ref(&info).cast(), std::mem::size_of_val(&info) as u32) }.map_err(std::io::Error::other)
}

pub fn free_bytes(drive: &str) -> Option<u64> {
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let root = HSTRING::from(format!("{}\\", drive.trim_end_matches('\\')));
    let mut free = 0u64;
    unsafe { GetDiskFreeSpaceExW(&root, Some(&mut free as *mut u64), None, None).ok()? };
    Some(free)
}

/// The volume's `(total bytes, total free bytes)` from one `GetDiskFreeSpaceExW` call. The total-free output is not
/// quota-scoped, so it is the same basis as the Unix `f_bfree` reading (the caller's share is not used here).
pub fn volume_space(drive: &str) -> Option<(u64, u64)> {
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let root = HSTRING::from(format!("{}\\", drive.trim_end_matches('\\')));
    let mut total = 0u64;
    let mut total_free = 0u64;
    unsafe { GetDiskFreeSpaceExW(&root, None, Some(&mut total as *mut u64), Some(&mut total_free as *mut u64)).ok()? };
    Some((total, total_free))
}
/// The volume a path is on, from the path itself: `(root such as "G:\", volume GUID path "\\?\Volume{..}\")`.
/// `GetVolumePathNameW` follows mount points, so a folder that is another volume's mount point answers with that volume.
pub fn volume_of_path(path: &Path) -> Option<(String, String)> {
    use windows::Win32::Storage::FileSystem::{GetVolumeNameForVolumeMountPointW, GetVolumePathNameW};
    let p = HSTRING::from(path.as_os_str());
    let mut root = [0u16; 512];
    // SAFETY: both buffers are local and sized as passed.
    unsafe { GetVolumePathNameW(&p, &mut root) }.ok()?;
    let z = root.iter().position(|&c| c == 0)?;
    let root_s = String::from_utf16_lossy(&root[..z]);
    let mut guid = [0u16; 128];
    // SAFETY: `root_s` is a NUL-terminated string made by HSTRING.
    unsafe { GetVolumeNameForVolumeMountPointW(&HSTRING::from(root_s.as_str()), &mut guid) }.ok()?;
    let g = guid.iter().position(|&c| c == 0)?;
    Some((root_s, String::from_utf16_lossy(&guid[..g])))
}

/// The physical disks a volume (`\\?\Volume{..}\`) sits on; `Ok(None)` = not known (RAM disk and similar).
pub fn volume_disks(vol_guid: &str) -> Result<Option<Vec<u32>>, String> {
    volume_disk_extents(vol_guid)
}

/// The first volume whose disk the driver cannot name (a RAM disk or the like), if any. A drive profile refuses while one
/// exists: it cannot be shown that such a volume is not on the system disk or on the target's disk.
pub(crate) fn first_unknown_extent_volume(volumes: &[VolumeRecord]) -> Option<&VolumeRecord> {
    volumes.iter().find(|v| v.extents_unknown)
}

/// Whether the volume `vol_guid`, or any other volume on `disk_number`, holds the running system, a boot volume or a page
/// file (judged per volume GUID, not per drive letter). A volume whose disk the driver cannot name (a RAM disk) is not a
/// volume of this disk and is left out; the disk's own volumes are all known, since this volume resolved to it.
pub fn volume_is_system(vol_guid: &str, disk_number: u32) -> Result<bool, String> {
    use windows::Win32::System::SystemInformation::{GetSystemDirectoryW, GetWindowsDirectoryW};
    let mut sys_buf = [0u16; 260];
    let sys_len = unsafe { GetSystemDirectoryW(Some(&mut sys_buf)) } as usize;
    let sys_drive = if sys_len >= 2 { String::from_utf16_lossy(&sys_buf[..2]).to_ascii_uppercase() } else { "C:".to_string() };
    let mut win_buf = [0u16; 260];
    let win_len = unsafe { GetWindowsDirectoryW(Some(&mut win_buf)) } as usize;
    let win_dir = if win_len > 0 && win_len < win_buf.len() { String::from_utf16_lossy(&win_buf[..win_len]) } else { r"C:\Windows".to_string() };
    let all = enumerate_all_volumes()?;
    let hints = paging_file_hints();
    // A volume whose disk the driver cannot name (a RAM disk, a volume the extent query does not support) might be on this
    // disk or on the system disk, and cannot be shown not to be: refuse until it is dismounted.
    if let Some(v) = first_unknown_extent_volume(&all) {
        return Err(format!("Refused: volume {} ({}) has no disk the driver can name (a RAM disk or similar), so it cannot be shown that {vol_guid} and the system are not on the same disk. Dismount it and plan again.", v.volume_guid, if v.mount_paths.is_empty() { "no drive letter".to_string() } else { v.mount_paths.join(", ") }));
    }
    let volumes: Vec<VolumeRecord> = all.into_iter().filter(|v| !v.extents_unknown).collect();
    let (bsp_disk, _) = evaluate_volumes_for_disk(disk_number, &sys_drive, &win_dir, &hints, &volumes);
    let own_is_system = volumes.iter().filter(|v| v.volume_guid.eq_ignore_ascii_case(vol_guid)).any(|v| {
        let one = std::slice::from_ref(v);
        v.disk_numbers.first().is_some_and(|d| evaluate_volumes_for_disk(*d, &sys_drive, &win_dir, &hints, one).0)
    });
    Ok(bsp_disk || own_is_system)
}

/// The volume GUID path (`\\?\Volume{..}\`) of the volume an open file is on, so the run can check after creating the
/// file that it landed on the approved volume.
pub fn volume_of_handle(f: &File) -> Option<String> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Storage::FileSystem::{GetFinalPathNameByHandleW, FILE_NAME_NORMALIZED, VOLUME_NAME_GUID};
    let h = HANDLE(f.as_raw_handle() as _);
    let mut buf = vec![0u16; 1024];
    // SAFETY: `h` is the open file; the buffer length is passed.
    let n = unsafe { GetFinalPathNameByHandleW(h, &mut buf, windows::Win32::Storage::FileSystem::GETFINALPATHNAMEBYHANDLE_FLAGS(FILE_NAME_NORMALIZED.0 | VOLUME_NAME_GUID.0)) } as usize;
    if n == 0 || n >= buf.len() {
        return None;
    }
    let s = String::from_utf16_lossy(&buf[..n]);
    let end = s.find('}')? + 1;
    Some(format!("{}\\", &s[..end]))
}

/// Prefix of the per-run test folder in the drive's root (`X:\\mapio-bench-<pid>-<ms>`).
pub const DIR_PREFIX: &str = "mapio-bench-";
pub fn test_dir(drive: &str, tag: &str) -> std::path::PathBuf {
    std::path::PathBuf::from(format!("{}\\{DIR_PREFIX}{tag}", drive.trim_end_matches('\\')))
}
/// Test folders MapIO left in a drive's root (none after a clean run).
#[cfg(test)]
pub fn leftovers(drive: &str) -> Vec<std::path::PathBuf> {
    std::fs::read_dir(format!("{}\\", drive.trim_end_matches('\\')))
        .map(|rd| rd.flatten().filter(|e| e.file_name().to_string_lossy().starts_with(DIR_PREFIX)).map(|e| e.path()).collect())
        .unwrap_or_default()
}
/// A drive letter on this PC that can hold a test file: local fixed, removable or RAM disk, never a network share.
pub fn check_drive(drive: &str) -> Result<(), String> {
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::GetDriveTypeW;
    let b = drive.as_bytes();
    if b.len() != 2 || !b[0].is_ascii_alphabetic() || b[1] != b':' {
        return Err(format!("\"{drive}\" is not a drive letter such as E:."));
    }
    // 2 removable, 3 fixed, 6 RAM disk.
    match unsafe { GetDriveTypeW(&HSTRING::from(format!("{drive}\\"))) } {
        2 | 3 | 6 => Ok(()),
        4 => Err(format!("{drive} is a network drive; MapIO only tests drives in this PC.")),
        _ => Err(format!("{drive} is not a drive MapIO can test.")),
    }
}

/// Windows version as major.minor.build (RtlGetVersion, which is not subject to the compatibility shim that makes
/// GetVersionEx lie); None if it fails.
pub fn os_build() -> Option<String> {
    use windows::Win32::System::SystemInformation::OSVERSIONINFOW;
    #[link(name = "ntdll", kind = "raw-dylib")]
    extern "system" {
        fn RtlGetVersion(info: *mut OSVERSIONINFOW) -> i32;
    }
    let mut v = OSVERSIONINFOW { dwOSVersionInfoSize: std::mem::size_of::<OSVERSIONINFOW>() as u32, ..Default::default() };
    // SAFETY: `v` is a live OSVERSIONINFOW with its size field set, as RtlGetVersion requires; it writes only `v`.
    if unsafe { RtlGetVersion(&mut v) } != 0 {
        return None;
    }
    match ubr() {
        Some(u) => Some(format!("{}.{}.{}.{u}", v.dwMajorVersion, v.dwMinorVersion, v.dwBuildNumber)),
        None => Some(format!("{}.{}.{}", v.dwMajorVersion, v.dwMinorVersion, v.dwBuildNumber)),
    }
}

/// The update build revision (HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\UBR, a DWORD), read with
/// RegGetValueW (advapi32, raw-dylib, so no new windows-crate feature).
fn ubr() -> Option<u32> {
    #[link(name = "advapi32", kind = "raw-dylib")]
    extern "system" {
        fn RegGetValueW(hkey: isize, subkey: *const u16, value: *const u16, flags: u32, ty: *mut u32, data: *mut core::ffi::c_void, cb: *mut u32) -> i32;
    }
    const HKEY_LOCAL_MACHINE: isize = 0x8000_0002u32 as i32 as isize;
    const RRF_RT_REG_DWORD: u32 = 0x10;
    let sub: Vec<u16> = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\0".encode_utf16().collect();
    let val: Vec<u16> = "UBR\0".encode_utf16().collect();
    let mut data = 0u32;
    let mut cb = 4u32;
    // SAFETY: both names are NUL-terminated UTF-16 buffers alive for the call; `data` holds the 4 bytes `cb` says;
    // RRF_RT_REG_DWORD makes the call fail rather than write anything but a DWORD.
    let rc = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, sub.as_ptr(), val.as_ptr(), RRF_RT_REG_DWORD, std::ptr::null_mut(), &mut data as *mut u32 as *mut _, &mut cb) };
    (rc == 0).then_some(data)
}

/// Fixed and RAM-disk drive roots ("C:\\"), the drives the startup sweep looks at (never removable or network).
pub fn sweep_roots() -> Vec<std::path::PathBuf> {
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
    // SAFETY: no arguments; returns a bit mask of drive letters.
    let mask = unsafe { GetLogicalDrives() };
    (0..26u32)
        .filter(|i| mask & (1 << i) != 0)
        .map(|i| format!("{}:\\", (b'A' + i as u8) as char))
        // SAFETY: a valid, NUL-terminated root path. 3 = fixed, 6 = RAM disk.
        .filter(|r| matches!(unsafe { GetDriveTypeW(&HSTRING::from(r.as_str())) }, 3 | 6))
        .map(std::path::PathBuf::from)
        .collect()
}

/// Whether a process with this id is running now (a pid that cannot be opened for query is treated as running, so
/// the sweep never removes a folder it cannot prove is stale).
pub fn pid_running(pid: u32) -> bool {
    use windows::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    if pid == std::process::id() {
        return true;
    }
    // SAFETY: OpenProcess only takes values; the handle is closed below.
    match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
        Ok(h) => {
            let mut code = 0u32;
            // SAFETY: `h` is a live process handle; `code` is a local.
            let alive = unsafe { GetExitCodeProcess(h, &mut code) }.map(|_| code == 259).unwrap_or(true); // 259 = STILL_ACTIVE
            // SAFETY: closing the handle opened above.
            unsafe {
                let _ = CloseHandle(h);
            }
            alive
        }
        // ERROR_INVALID_PARAMETER (87): no such process. Anything else (access denied): assume running.
        Err(e) => e.code().0 as u32 != 0x8007_0057,
    }
}

/// The access masks a run folder's DACL grants, in ACE order. Administrators and SYSTEM get full control. When elevated
/// the interactive user gets read and execute only: enough to open the folder in a de-elevated Explorer, nothing that
/// writes, deletes or changes permissions (tamper protection, not hiding results). Unelevated, the user is full control
/// so this process's own tests and helpers can write.
pub fn run_folder_grants(elevated: bool) -> [(&'static str, u32); 3] {
    use windows::Win32::Storage::FileSystem::{FILE_ALL_ACCESS, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ};
    let user = if elevated { FILE_GENERIC_READ.0 | FILE_GENERIC_EXECUTE.0 } else { FILE_ALL_ACCESS.0 };
    [("Administrators", FILE_ALL_ACCESS.0), ("SYSTEM", FILE_ALL_ACCESS.0), ("this user", user)]
}

/// Creates the run folder with an explicit, protected DACL: full control for BUILTIN\\Administrators, SYSTEM and the
/// user this process runs as, inherited by the test file, and nothing inherited from the drive root (on data drives
/// the root grants Authenticated Users Modify). Fails if the name already exists, like `create_dir`.
pub fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    use windows::Win32::Security::{
        AddAccessAllowedAceEx, CreateWellKnownSid, GetLengthSid, GetTokenInformation, InitializeAcl, InitializeSecurityDescriptor, SetSecurityDescriptorControl, SetSecurityDescriptorDacl, TokenUser, WinBuiltinAdministratorsSid, WinLocalSystemSid, ACCESS_ALLOWED_ACE, ACL, ACL_REVISION, CONTAINER_INHERIT_ACE, OBJECT_INHERIT_ACE, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR, SECURITY_MAX_SID_SIZE, SE_DACL_PROTECTED, TOKEN_QUERY, TOKEN_USER,
    };
    use windows::Win32::Storage::FileSystem::CreateDirectoryW;
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    let err = |e: windows::core::Error| std::io::Error::other(format!("could not set up the test folder's access list: {e}"));
    // The user this process runs as (TOKEN_USER). u64 storage keeps the variable-size record aligned.
    let mut tok = HANDLE::default();
    // SAFETY: GetCurrentProcess is a pseudo handle; `tok` is a local that receives a real handle, closed below.
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok) }.map_err(err)?;
    let mut len = 0u32;
    // SAFETY: a size query (no buffer); the expected "insufficient buffer" error is ignored, `len` says the size.
    let _ = unsafe { GetTokenInformation(tok, TokenUser, None, 0, &mut len) };
    let mut tu = vec![0u64; (len as usize).div_ceil(8).max(4)];
    let cap = (tu.len() * 8) as u32;
    // SAFETY: `tu` holds `cap` writable bytes, 8-aligned (TOKEN_USER holds a pointer).
    let got = unsafe { GetTokenInformation(tok, TokenUser, Some(tu.as_mut_ptr() as *mut _), cap, &mut len) };
    // SAFETY: closing the token handle opened above.
    unsafe {
        let _ = CloseHandle(tok);
    }
    got.map_err(err)?;
    // SAFETY: GetTokenInformation(TokenUser) filled `tu` with a TOKEN_USER whose Sid points inside `tu`, which
    // outlives every use below.
    let user = unsafe { (*(tu.as_ptr() as *const TOKEN_USER)).User.Sid };
    let mut admins = [0u8; SECURITY_MAX_SID_SIZE as usize];
    let mut system = [0u8; SECURITY_MAX_SID_SIZE as usize];
    for (kind, buf) in [(WinBuiltinAdministratorsSid, &mut admins), (WinLocalSystemSid, &mut system)] {
        let mut n = SECURITY_MAX_SID_SIZE;
        // SAFETY: `buf` holds SECURITY_MAX_SID_SIZE bytes, the most any SID needs; `n` says so.
        unsafe { CreateWellKnownSid(kind, PSID::default(), PSID(buf.as_mut_ptr() as *mut _), &mut n) }.map_err(err)?;
    }
    let elevated = crate::admin_dir::is_elevated();
    let admin_psid = PSID(admins.as_mut_ptr() as *mut _);
    let system_psid = PSID(system.as_mut_ptr() as *mut _);
    let entries: Vec<(PSID, u32)> = run_folder_grants(elevated)
        .iter()
        .map(|(name, mask)| {
            let sid = match *name {
                "Administrators" => admin_psid,
                "SYSTEM" => system_psid,
                _ => user,
            };
            (sid, *mask)
        })
        .collect();
    // ACL size per the documented formula: sizeof(ACL) + per ACE sizeof(ACCESS_ALLOWED_ACE) - sizeof(SidStart) + SID.
    // SAFETY: each PSID points to a valid SID built above or returned by the token query.
    let acl_len = std::mem::size_of::<ACL>() + entries.iter().map(|(s, _)| std::mem::size_of::<ACCESS_ALLOWED_ACE>() - 4 + unsafe { GetLengthSid(*s) } as usize).sum::<usize>();
    let mut acl = vec![0u64; acl_len.div_ceil(8)];
    let pacl = acl.as_mut_ptr() as *mut ACL;
    // SAFETY: `acl` holds at least `acl_len` bytes, DWORD-aligned.
    unsafe { InitializeAcl(pacl, acl_len as u32, ACL_REVISION) }.map_err(err)?;
    for (s, mask) in entries {
        // SAFETY: `pacl` was initialised with room for every ACE above; `s` is a valid SID.
        unsafe { AddAccessAllowedAceEx(pacl, ACL_REVISION, OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE, mask, s) }.map_err(err)?;
    }
    let mut sd = SECURITY_DESCRIPTOR::default();
    let psd = PSECURITY_DESCRIPTOR(&mut sd as *mut SECURITY_DESCRIPTOR as *mut _);
    // SAFETY: `sd` is an absolute SECURITY_DESCRIPTOR on this stack frame; 1 = SECURITY_DESCRIPTOR_REVISION
    // (winnt.h). The DACL pointer stays valid until CreateDirectoryW returns.
    unsafe {
        InitializeSecurityDescriptor(psd, 1).map_err(err)?;
        SetSecurityDescriptorDacl(psd, true, Some(pacl), false).map_err(err)?;
        SetSecurityDescriptorControl(psd, SE_DACL_PROTECTED, SE_DACL_PROTECTED).map_err(err)?;
    }
    let sa = SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: psd.0, bInheritHandle: false.into() };
    // SAFETY: `sa`, `sd`, the ACL and the SIDs are alive for the call; the name is a valid HSTRING.
    unsafe { CreateDirectoryW(&HSTRING::from(dir.as_os_str()), Some(&sa)) }.map_err(|e| std::io::Error::from_raw_os_error((e.code().0 as u32 & 0xFFFF) as i32))
}

/// A file's or folder's DACL: protected (nothing inherited from its parent)?, and the SID (raw bytes) of each
/// access-allowed ACE, in order.
#[cfg(test)]
pub fn dacl_info(dir: &Path) -> Option<(bool, Vec<Vec<u8>>)> {
    let (protected, entries) = dacl_masks(dir)?;
    Some((protected, entries.into_iter().map(|(sid, _)| sid).collect()))
}

/// Like `dacl_info`, with each access-allowed ACE's access mask beside its SID (ACE order).
#[cfg(test)]
#[allow(clippy::type_complexity)] // the nested type is the stored shape; an alias would only move it
pub fn dacl_masks(dir: &Path) -> Option<(bool, Vec<(Vec<u8>, u32)>)> {
    use windows::Win32::Security::{GetAclInformation, GetFileSecurityW, GetSecurityDescriptorControl, GetSecurityDescriptorDacl, AclSizeInformation, ACL, ACL_SIZE_INFORMATION, DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, SE_DACL_PROTECTED};
    let name = HSTRING::from(dir.as_os_str());
    let mut need = 0u32;
    // SAFETY: size query with no buffer.
    let _ = unsafe { GetFileSecurityW(&name, DACL_SECURITY_INFORMATION.0, PSECURITY_DESCRIPTOR::default(), 0, &mut need) };
    let mut buf = vec![0u64; (need as usize).div_ceil(8).max(8)];
    let psd = PSECURITY_DESCRIPTOR(buf.as_mut_ptr() as *mut _);
    // SAFETY: `buf` holds at least `need` bytes, 8-aligned.
    if !unsafe { GetFileSecurityW(&name, DACL_SECURITY_INFORMATION.0, psd, (buf.len() * 8) as u32, &mut need) }.as_bool() {
        return None;
    }
    let (mut ctl, mut rev) = (0u16, 0u32);
    // SAFETY: `psd` is the self-relative descriptor just read.
    unsafe { GetSecurityDescriptorControl(psd, &mut ctl, &mut rev) }.ok()?;
    let (mut present, mut defaulted) = (windows::Win32::Foundation::BOOL(0), windows::Win32::Foundation::BOOL(0));
    let mut pacl: *mut ACL = std::ptr::null_mut();
    // SAFETY: as above; `pacl` points inside `buf`.
    unsafe { GetSecurityDescriptorDacl(psd, &mut present, &mut pacl, &mut defaulted) }.ok()?;
    if pacl.is_null() {
        return Some((ctl & SE_DACL_PROTECTED.0 != 0, Vec::new()));
    }
    let mut info = ACL_SIZE_INFORMATION::default();
    // SAFETY: `pacl` is a valid ACL inside `buf`; `info` is a local of the documented size.
    unsafe { GetAclInformation(pacl, &mut info as *mut _ as *mut _, std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32, AclSizeInformation) }.ok()?;
    let mut entries = Vec::new();
    for i in 0..info.AceCount {
        let mut ace: *mut core::ffi::c_void = std::ptr::null_mut();
        // SAFETY: `i` < AceCount of this valid ACL; GetAce returns a pointer to the ACE inside `buf`.
        unsafe { windows::Win32::Security::GetAce(pacl, i, &mut ace) }.ok()?;
        // SAFETY: an ACCESS_ALLOWED_ACE { ACE_HEADER (4), Mask (4), SidStart } (winnt.h): the mask is at byte 4 and the
        // SID starts at byte 8 and is valid; GetLengthSid gives its length inside the ACE.
        let (mask, sid) = unsafe {
            let mask = std::ptr::read_unaligned((ace as *const u8).add(4) as *const u32);
            let p = (ace as *const u8).add(8);
            let n = windows::Win32::Security::GetLengthSid(windows::Win32::Security::PSID(p as *mut _)) as usize;
            (mask, std::slice::from_raw_parts(p, n).to_vec())
        };
        entries.push((sid, mask));
    }
    Some((ctl & SE_DACL_PROTECTED.0 != 0, entries))
}

#[cfg(test)]
mod raw_gate_tests {
    use super::*;

    fn mk_extents(disks: &[u32]) -> Vec<u8> {
        let mut b = vec![0u8; 8 + disks.len() * 24];
        b[0..4].copy_from_slice(&(disks.len() as u32).to_le_bytes());
        for (i, &d) in disks.iter().enumerate() {
            let off = 8 + i * 24;
            b[off..off + 4].copy_from_slice(&d.to_le_bytes());
        }
        b
    }

    fn guid_bytes(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> [u8; 16] {
        let mut g = [0u8; 16];
        g[0..4].copy_from_slice(&d1.to_le_bytes());
        g[4..6].copy_from_slice(&d2.to_le_bytes());
        g[6..8].copy_from_slice(&d3.to_le_bytes());
        g[8..16].copy_from_slice(&d4);
        g
    }

    fn mk_mbr_layout(parts: &[(u8, bool, u64)]) -> Vec<u8> {
        let mut b = vec![0u8; 48 + parts.len() * 144];
        b[0..4].copy_from_slice(&0u32.to_le_bytes()); // MBR
        b[4..8].copy_from_slice(&(parts.len() as u32).to_le_bytes());
        for (i, &(ptype, boot, len)) in parts.iter().enumerate() {
            let off = 48 + i * 144;
            b[off..off + 4].copy_from_slice(&0u32.to_le_bytes()); // style MBR
            b[off + 16..off + 24].copy_from_slice(&(len as i64).to_le_bytes());
            b[off + 32] = ptype;
            b[off + 33] = if boot { 1 } else { 0 };
        }
        b
    }

    fn mk_gpt_layout(parts: &[([u8; 16], bool, u64)]) -> Vec<u8> {
        let mut b = vec![0u8; 48 + parts.len() * 144];
        b[0..4].copy_from_slice(&1u32.to_le_bytes()); // GPT
        b[4..8].copy_from_slice(&(parts.len() as u32).to_le_bytes());
        for (i, &(type_guid, service, len)) in parts.iter().enumerate() {
            let off = 48 + i * 144;
            b[off..off + 4].copy_from_slice(&1u32.to_le_bytes()); // style GPT
            b[off + 16..off + 24].copy_from_slice(&(len as i64).to_le_bytes());
            b[off + 29] = if service { 1 } else { 0 };
            b[off + 32..off + 48].copy_from_slice(&type_guid);
        }
        b
    }

    #[test]
    fn parses_single_and_multi_extent_volumes_and_fails_closed() {
        assert_eq!(parse_volume_disk_extents(&mk_extents(&[3])).unwrap(), vec![3]);
        assert_eq!(parse_volume_disk_extents(&mk_extents(&[1, 2, 5])).unwrap(), vec![1, 2, 5]);
        assert!(parse_volume_disk_extents(&[0u8; 7]).is_err());
        let trunc = mk_extents(&[1, 2]);
        assert!(parse_volume_disk_extents(&trunc[..trunc.len() - 1]).is_err());
        let mut overflow = vec![0u8; 32];
        overflow[0..4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(parse_volume_disk_extents(&overflow).is_err());
    }

    #[test]
    fn all_zero_table_entries_are_not_partitions_and_a_real_one_beside_them_is() {
        let none = DriveLayoutFlags { has_partitions: false, is_system_or_boot: false };
        // MBR with four all-zero entries (type 0, no length, not boot): no partitions.
        assert_eq!(parse_drive_layout(&mk_mbr_layout(&[(0, false, 0); 4])).unwrap(), none);
        // GPT with a zero-GUID, zero-length entry, and with four of them: no partitions.
        assert_eq!(parse_drive_layout(&mk_gpt_layout(&[([0u8; 16], false, 0)])).unwrap(), none);
        assert_eq!(parse_drive_layout(&mk_gpt_layout(&[([0u8; 16], false, 0); 4])).unwrap(), none);
        // Three empty entries and one data partition: the skip does not drop the real entry.
        let mixed = mk_mbr_layout(&[(0, false, 0), (0, false, 0), (0, false, 0), (0x07, false, 1 << 30)]);
        assert!(parse_drive_layout(&mixed).unwrap().has_partitions);
    }

    #[test]
    fn parses_mbr_gpt_raw_and_letterless_system_partition_guids() {
        // RAW empty
        let raw = [2u8, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(
            parse_drive_layout(&raw).unwrap(),
            DriveLayoutFlags { has_partitions: false, is_system_or_boot: false }
        );

        // A cleared disk: Windows reports MBR (or an empty GPT) with no entries. No partitions.
        assert!(!parse_drive_layout(&mk_mbr_layout(&[])).unwrap().has_partitions);
        assert!(!parse_drive_layout(&mk_gpt_layout(&[])).unwrap().has_partitions);

        // MBR non-boot data partition
        assert_eq!(
            parse_drive_layout(&mk_mbr_layout(&[(0x07, false, 1 << 30)])).unwrap(),
            DriveLayoutFlags { has_partitions: true, is_system_or_boot: false }
        );
        // MBR bootable / WinRE / EFI
        assert_eq!(
            parse_drive_layout(&mk_mbr_layout(&[(0x07, true, 1 << 30)])).unwrap(),
            DriveLayoutFlags { has_partitions: true, is_system_or_boot: true }
        );
        assert_eq!(
            parse_drive_layout(&mk_mbr_layout(&[(0x27, false, 1 << 29)])).unwrap(),
            DriveLayoutFlags { has_partitions: true, is_system_or_boot: true }
        );

        // GPT Basic Data (letterless data partition)
        let basic_data = guid_bytes(0xEBD0A0A2, 0xB9E5, 0x4433, [0x87, 0xC0, 0x68, 0xB6, 0x72, 0x69, 0x9C, 0x7]);
        // Wait: 0x07 at end: 99C7 -> [0x87, 0xC0, 0x68, 0xB6, 0xB7, 0x26, 0x99, 0xC7]
        let _ = basic_data;
        let basic_data = guid_bytes(0xEBD0A0A2, 0xB9E5, 0x4433, [0x87, 0xC0, 0x68, 0xB6, 0xB7, 0x26, 0x99, 0xC7]);
        assert_eq!(
            parse_drive_layout(&mk_gpt_layout(&[(basic_data, false, 1 << 30)])).unwrap(),
            DriveLayoutFlags { has_partitions: true, is_system_or_boot: false }
        );

        // GPT EFI System Partition, MSR, Recovery, Linux Swap
        let esp = guid_bytes(0xC12A7328, 0xF81F, 0x11D2, [0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9, 0x3B]);
        let msr = guid_bytes(0xE3C9E316, 0x0B5C, 0x4DB8, [0x81, 0x7D, 0xF9, 0x2D, 0xF0, 0x02, 0x15, 0xAE]);
        let winre = guid_bytes(0xDE94BBA4, 0x06D1, 0x4D40, [0xA1, 0x6A, 0xBF, 0xD5, 0x01, 0x79, 0xD6, 0xAC]);
        let swap = guid_bytes(0x0657FD6D, 0xA4AB, 0x43C4, [0x84, 0xE5, 0x09, 0x33, 0xC8, 0x4B, 0x4F, 0x4F]);
        for g in [esp, winre, swap] {
            assert_eq!(
                parse_drive_layout(&mk_gpt_layout(&[(g, false, 1 << 28)])).unwrap(),
                DriveLayoutFlags { has_partitions: true, is_system_or_boot: true }
            );
        }
        // A data disk Windows initialized: MSR plus basic data. A partition (raw writes refused), not a system disk.
        assert_eq!(
            parse_drive_layout(&mk_gpt_layout(&[(msr, false, 16 << 20), (basic_data, false, 1 << 30)])).unwrap(),
            DriveLayoutFlags { has_partitions: true, is_system_or_boot: false }
        );
        // The system disk keeps its flag through the ESP even with an MSR beside it.
        assert_eq!(
            parse_drive_layout(&mk_gpt_layout(&[(esp, false, 1 << 28), (msr, false, 16 << 20), (basic_data, false, 1 << 30)])).unwrap(),
            DriveLayoutFlags { has_partitions: true, is_system_or_boot: true }
        );

        // Truncated or unknown style fails closed.
        assert!(parse_drive_layout(&[0; 7]).is_err());
        assert!(parse_drive_layout(&[9, 0, 0, 0, 0, 0, 0, 0]).is_err());
        let gpt = mk_gpt_layout(&[(basic_data, false, 1 << 30)]);
        assert!(parse_drive_layout(&gpt[..gpt.len() - 4]).is_err());
    }

    #[test]
    fn evaluates_multi_extent_letterless_and_swap_volumes() {
        let vols = vec![
            // Spanned C: across disks 0 and 2
            VolumeRecord {
                volume_guid: r"\\?\Volume{1111}\".into(),
                mount_paths: vec![r"C:\".into()],
                disk_numbers: vec![0, 2],
                fs_name: "NTFS".into(),
                has_page_or_swap_file: false,
                has_boot_files: false,
                extents_unknown: false,
            },
            // Letterless formatted volume on disk 3
            VolumeRecord {
                volume_guid: r"\\?\Volume{2222}\".into(),
                mount_paths: vec![],
                disk_numbers: vec![3],
                fs_name: "NTFS".into(),
                has_page_or_swap_file: false,
                has_boot_files: false,
                extents_unknown: false,
            },
            // Swapfile volume on disk 4 (even mounted at a folder path, no drive letter)
            VolumeRecord {
                volume_guid: r"\\?\Volume{3333}\".into(),
                mount_paths: vec![r"E:\mnt\swap\".into()],
                disk_numbers: vec![4],
                fs_name: "NTFS".into(),
                has_page_or_swap_file: true,
                has_boot_files: false,
                extents_unknown: false,
            },
            // Disk 5 has pagefile hint via registry PagingFiles on volume GUID
            VolumeRecord {
                volume_guid: r"\\?\Volume{4444}\".into(),
                mount_paths: vec![r"F:\".into()],
                disk_numbers: vec![5],
                fs_name: "NTFS".into(),
                has_page_or_swap_file: false,
                has_boot_files: false,
                extents_unknown: false,
            },
        ];

        assert_eq!(evaluate_volumes_for_disk(2, "C:", r"C:\Windows", &[], &vols), (true, true));
        assert_eq!(evaluate_volumes_for_disk(3, "C:", r"C:\Windows", &[], &vols), (false, true));
        assert_eq!(evaluate_volumes_for_disk(4, "C:", r"C:\Windows", &[], &vols), (true, true));
        assert_eq!(
            evaluate_volumes_for_disk(5, "C:", r"C:\Windows", &[r"F:\pagefile.sys".into()], &vols),
            (true, true)
        );
        assert_eq!(evaluate_volumes_for_disk(6, "C:", r"C:\Windows", &[], &vols), (false, false));
    }

    #[test]
    fn nt_prefixed_page_file_hints_match_their_volume() {
        let vols = vec![VolumeRecord {
            volume_guid: r"\\?\Volume{5555}\".into(),
            mount_paths: vec![r"D:\".into()],
            disk_numbers: vec![7],
            fs_name: "NTFS".into(),
            ..Default::default()
        }];
        // ExistingPageFiles stores NT paths.
        let hints = vec![normalize_paging_hint(r"\??\D:\pagefile.sys").unwrap()];
        assert_eq!(evaluate_volumes_for_disk(7, "C:", r"C:\Windows", &hints, &vols), (true, true));
        assert_eq!(normalize_paging_hint(r"\??\D:\pagefile.sys"), Some(r"D:\pagefile.sys".to_string()));
        assert_eq!(normalize_paging_hint(r"?:\pagefile.sys"), None, "system-managed wildcard cannot name a volume");
        assert_eq!(normalize_paging_hint(r"C:\pagefile.sys 2048 4096"), Some(r"C:\pagefile.sys".to_string()));
        // An un-normalised NT hint reaching the evaluator directly must still match.
        let raw = vec![r"\??\D:\pagefile.sys".to_string()];
        assert_eq!(evaluate_volumes_for_disk(7, "C:", r"C:\Windows", &raw, &vols), (true, true));
    }

    #[test]
    fn the_readback_check_runs_inside_the_hold_and_its_failure_is_a_sent_failure() {
        use crate::bench::format_hold::SendGate;
        let gate = || Ok::<(), String>(());
        let gate_dyn: &SendGate<'_> = &gate;
        let checks = std::cell::Cell::new(0u32);
        let run = |f: Result<u32, String>, verdict: Result<(), String>| {
            checks.set(0);
            inside_hold_check(move |_: &SendGate<'_>| f, |m: String| format!("sent: {m}"), |_: &u32| {
                checks.set(checks.get() + 1);
                verdict
            })(gate_dyn)
        };
        assert_eq!(run(Ok(7), Ok(())), Ok(7));
        assert_eq!(checks.get(), 1, "the check runs on the purge's Ok result");
        assert_eq!(run(Ok(7), Err("size 512".into())), Err("sent: size 512".to_string()));
        assert_eq!(checks.get(), 1, "a failed check is reported through sent_fail");
        assert_eq!(run(Err("refused".into()), Ok(())), Err("refused".to_string()));
        assert_eq!(checks.get(), 0, "a purge that failed is not checked");
    }

    #[test]
    fn unknown_volume_extents_refuse_the_write_gate() {
        for code in [1, 21, 50, 87] {
            assert_eq!(classify_extent_error(code), ExtentErrorKind::Unknown);
        }
        assert_eq!(classify_extent_error(5), ExtentErrorKind::Fatal);
        let vols = vec![VolumeRecord { volume_guid: r"\\?\Volume{6666}\".into(), extents_unknown: true, ..Default::default() }];
        // Disk 9 is claimed by no known volume, but an unmappable volume might sit on it: no raw writes.
        let (bsp, has_fmt) = evaluate_volumes_for_disk(9, "C:", r"C:\Windows", &[], &vols);
        assert!(has_fmt, "unknown mapping must refuse writes");
        assert!(!bsp);
    }

    /// Read-only survey of this PC's volumes: which ones have no disk extents (RAM disks and the like).
    #[test]
    fn survey_of_unknown_extent_volumes_on_this_pc() {
        let all = enumerate_all_volumes().expect("enumerate volumes");
        for v in all.iter().filter(|v| v.extents_unknown) {
            eprintln!("UNKNOWN-EXTENTS volume: {} mounts {:?} fs {:?}", v.volume_guid, v.mount_paths, v.fs_name);
        }
        eprintln!("volumes: {}, unknown extents: {}", all.len(), all.iter().filter(|v| v.extents_unknown).count());
    }

    #[test]
    fn any_unknown_extent_volume_refuses_a_drive_profile() {
        let plain = VolumeRecord { volume_guid: r"\\?\Volume{6666}\".into(), mount_paths: vec![r"R:\".into()], extents_unknown: true, ..Default::default() };
        let known = VolumeRecord { volume_guid: r"\\?\Volume{7777}\".into(), disk_numbers: vec![3], ..Default::default() };
        assert!(first_unknown_extent_volume(std::slice::from_ref(&known)).is_none());
        assert_eq!(first_unknown_extent_volume(&[known, plain]).map(|v| v.volume_guid.as_str()), Some(r"\\?\Volume{6666}\"), "a RAM disk with nothing system on it blocks too");
    }

    #[test]
    fn lock_time_volume_is_a_refusal_not_a_dismount() {
        let on_disk = VolumeRecord { volume_guid: r"\\?\Volume{7777}\".into(), disk_numbers: vec![3], fs_name: "NTFS".into(), ..Default::default() };
        let other = VolumeRecord { volume_guid: r"\\?\Volume{8888}\".into(), disk_numbers: vec![1], ..Default::default() };
        let unknown = VolumeRecord { volume_guid: r"\\?\Volume{9999}\".into(), extents_unknown: true, ..Default::default() };
        assert!(refuse_volumes_at_lock_time(3, std::slice::from_ref(&other)).is_ok());
        assert!(refuse_volumes_at_lock_time(3, &[other.clone(), on_disk]).unwrap_err().starts_with("Refused"));
        assert!(refuse_volumes_at_lock_time(3, &[unknown]).is_err(), "unknown mapping fails closed");
    }

    #[test]
    fn lock_is_bound_to_the_serial_not_the_disk_number() {
        let info = PhysicalGateInfo { disk_number: 3, serial: "OTHER".into(), size: 1 << 30, sector_size: 512, ..Default::default() };
        assert!(check_lock_identity(&info, "WANTED").is_err(), "a different disk now at the same number");
        let ok = PhysicalGateInfo { serial: "wanted".into(), ..info };
        assert!(check_lock_identity(&ok, "WANTED").is_ok());
    }

    #[test]
    fn a_stale_volume_claim_on_an_empty_partition_table_clears_but_a_real_one_stays() {
        // Windows drops the old volume on the 3rd read: the claim clears and the wait stops there.
        let mut reads = 0;
        let mut pauses = 0;
        let claimed = volume_claim_after_settle(|| { reads += 1; reads < 3 }, 20, || pauses += 1);
        assert!(!claimed);
        assert_eq!((reads, pauses), (3, 2));
        // A volume that never goes away keeps the refusal after every try.
        let mut reads = 0;
        assert!(volume_claim_after_settle(|| { reads += 1; true }, 5, || {}));
        assert_eq!(reads, 5);
        // No tries means no wait and fail closed.
        assert!(volume_claim_after_settle(|| false, 0, || {}));
    }

    #[test]
    fn open_physical_gate_rechecks_and_detects_identity_shift() {
        let raw_info = PhysicalGateInfo {
            disk_number: 1,
            model: "E18".into(),
            serial: "SER_E18".into(),
            size: 2 << 40,
            sector_size: 4096,
            logical_sector_size: 512,
            physical_sector_size: 4096,
            is_boot_system_paging: false,
            has_formatted_volume: false,
        };
        let clean_layout = Ok(DriveLayoutFlags { has_partitions: false, is_system_or_boot: false });

        // Boot/system/paging refused even on read!
        let mut bsp = raw_info.clone();
        bsp.is_boot_system_paging = true;
        assert!(verify_physical_open_gate(&bsp, false, "SER_E18").is_err());
        assert!(verify_physical_open_gate(&bsp, true, "SER_E18").is_err());

        // Formatted refused on write!
        let mut fmt = raw_info.clone();
        fmt.has_formatted_volume = true;
        assert!(verify_physical_open_gate(&fmt, false, "SER_E18").is_ok());
        assert!(verify_physical_open_gate(&fmt, true, "SER_E18").is_err());

        // Identity shift between gate and open handle is caught and refused.
        assert!(verify_opened_physical_identity(&raw_info, true, "SER_E18", "OTHER", 2 << 40, clean_layout.clone()).is_err());
        assert!(verify_opened_physical_identity(&raw_info, true, "SER_E18", "SER_E18", 1 << 40, clean_layout.clone()).is_err());
        assert!(verify_opened_physical_identity(
            &raw_info,
            true,
            "SER_E18",
            "SER_E18",
            2 << 40,
            Ok(DriveLayoutFlags { has_partitions: true, is_system_or_boot: false }),
        ).is_err());
        assert!(verify_opened_physical_identity(
            &raw_info,
            false,
            "SER_E18",
            "SER_E18",
            2 << 40,
            Ok(DriveLayoutFlags { has_partitions: true, is_system_or_boot: true }),
        ).is_err());
        assert!(verify_opened_physical_identity(
            &raw_info,
            false,
            "SER_E18",
            "SER_E18",
            2 << 40,
            Err("ioctl failed".into()),
        ).is_err());

        // Matching identity on clean RAW disk passes.
        assert!(verify_opened_physical_identity(&raw_info, true, "SER_E18", "SER_E18", 2 << 40, clean_layout).is_ok());
    }
}

#[cfg(test)]
mod trim_input_tests {
    use super::*;

    /// Builds the FSCTL input without sending anything: the reserved key is zero and one range carries the span.
    #[test]
    fn the_file_level_trim_input_is_the_documented_shape_with_a_zero_key() {
        let input = file_level_trim_input(4096, 8192);
        assert_eq!(input.Key, 0, "FILE_LEVEL_TRIM.Key is reserved and must be zero");
        assert_eq!(input.NumRanges, 1);
        assert_eq!((input.Ranges[0].Offset, input.Ranges[0].Length), (4096, 8192));
    }
}

#[cfg(test)]
mod flush_watch_tests {
    use super::*;

    #[link(name = "kernel32", kind = "raw-dylib")]
    extern "system" {
        fn CreatePipe(read: *mut HANDLE, write: *mut HANDLE, sa: *const core::ffi::c_void, size: u32) -> i32;
    }

    /// An anonymous pipe: FlushFileBuffers on its write end returns at once when nothing is unread, and blocks until the
    /// reader drains it otherwise, so it stands in for a fast flush and for a hung one. No file or disk is touched.
    fn pipe() -> (HANDLE, HANDLE) {
        let (mut r, mut w) = (HANDLE::default(), HANDLE::default());
        assert!(unsafe { CreatePipe(&mut r, &mut w, std::ptr::null(), 4096) } != 0, "pipe created");
        (r, w)
    }

    /// Quick flushes arm and disarm without waking the watcher; a hung flush armed while the watcher still sleeps to an
    /// earlier deadline is still cancelled at its own limit and reported as ERROR_TIMEOUT, and the next flush is clean.
    #[test]
    fn a_hung_flush_after_quick_ones_is_cancelled_at_its_limit_and_the_next_flush_succeeds() {
        let watch = FlushWatch::start().expect("watcher starts");
        let limit = std::time::Duration::from_millis(300);
        let (quick_r, quick_w) = pipe();
        for _ in 0..50 {
            assert_eq!(watch.flush(quick_w, limit), Ok(()), "a flush with nothing unread completes");
        }
        let (hung_r, hung_w) = pipe();
        let mut wrote = 0u32;
        unsafe { WriteFile(hung_w, Some(&[7u8; 16]), Some(&mut wrote), None) }.expect("write to the pipe");
        let t0 = std::time::Instant::now();
        assert_eq!(watch.flush(hung_w, limit), Err(ERROR_TIMEOUT.0), "the unread pipe's flush is cancelled");
        let took = t0.elapsed();
        assert!(took >= std::time::Duration::from_millis(250) && took < std::time::Duration::from_secs(5), "cancelled near its limit: {took:?}");
        assert_eq!(watch.flush(quick_w, limit), Ok(()), "the next flush is not reported as cancelled");
        drop(watch);
        unsafe {
            for h in [quick_r, quick_w, hung_r, hung_w] {
                let _ = CloseHandle(h);
            }
        }
    }
}

#[cfg(test)]
mod port_drop_tests {
    use super::*;
    use windows::core::PCWSTR;

    /// A named pipe that stays open with no writer: an overlapped read on its client end stays pending until it is
    /// cancelled, so a drop with that read in flight really exercises cancel-then-drain. No file is touched.
    struct PipePair {
        server: HANDLE,
        port: Port,
    }

    fn pipe_pair(tag: &str) -> PipePair {
        #[link(name = "kernel32", kind = "raw-dylib")]
        extern "system" {
            fn CreateNamedPipeW(name: PCWSTR, open_mode: u32, pipe_mode: u32, max: u32, out_buf: u32, in_buf: u32, timeout: u32, sa: *const core::ffi::c_void) -> HANDLE;
        }
        let name = HSTRING::from(format!(r"\\.\pipe\mapio-port-test-{tag}-{}", std::process::id()));
        const PIPE_ACCESS_DUPLEX: u32 = 3;
        const FILE_FLAG_FIRST_PIPE_INSTANCE: u32 = 0x0008_0000;
        let server = unsafe { CreateNamedPipeW(PCWSTR(name.as_ptr()), PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED.0, 0, 1, 65536, 65536, 0, std::ptr::null()) };
        assert!(!server.is_invalid(), "pipe created");
        let client = unsafe { CreateFileW(&name, 0xC000_0000, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAG_OVERLAPPED, None) }.expect("client end opens");
        let iocp = unsafe { CreateIoCompletionPort(client, None, 0, 1) }.expect("port associates");
        PipePair { server, port: Port::new(client, iocp) }
    }

    const STATUS_PENDING: u32 = 0x103;
    const STATUS_CANCELLED: u32 = 0xC000_0120;

    #[test]
    fn dropping_a_port_with_a_read_in_flight_cancels_and_drains_it() {
        let PipePair { server, port } = pipe_pair("drain");
        let mut buf = vec![0u8; 4096];
        let mut slot = Slot::new(buf.as_mut_ptr(), 4096);
        unsafe { submit(&port, &mut slot, 0, true).unwrap() };
        assert_eq!(port.pending.get(), 1);
        assert_eq!(slot.ov.Internal as u32, STATUS_PENDING, "the read really is pending: nobody wrote to the pipe");
        let flag = port.leak_flag();
        drop(port); // no wait(): this is what a panic does
        assert!(!flag.load(std::sync::atomic::Ordering::Relaxed), "drained, so nothing needs leaking");
        assert_eq!(slot.ov.Internal as u32, STATUS_CANCELLED, "the kernel finished the request (cancelled) before the port went");
        unsafe {
            let _ = CloseHandle(server);
        }
    }

    #[test]
    fn completions_taken_by_wait_are_not_counted_again() {
        let PipePair { server, port } = pipe_pair("wait");
        let mut buf = vec![0u8; 4096];
        let mut slot = Slot::new(buf.as_mut_ptr(), 4096);
        unsafe { submit(&port, &mut slot, 0, true).unwrap() };
        let mut written = 0u32;
        unsafe { WriteFile(server, Some(&[7u8; 100]), Some(&mut written), None).ok() };
        let mut out = Vec::new();
        for _ in 0..50 {
            wait(&port, &mut out, 100);
            if !out.is_empty() {
                break;
            }
        }
        assert_eq!(out.len(), 1);
        assert_eq!(port.pending.get(), 0, "taken by wait, not counted again");
        assert!(port.cancel_and_drain(), "nothing outstanding drains at once");
        drop(port);
        unsafe {
            let _ = CloseHandle(server);
        }
    }

    #[test]
    fn a_port_that_cannot_drain_keeps_its_handles_and_flags_a_leak() {
        let PipePair { server, mut port } = pipe_pair("leak");
        port.pending.set(1); // a request that never completes
        port.drain_budget = std::time::Duration::from_millis(60);
        let flag = port.leak_flag();
        let (file, cport) = (port.file, port.port);
        drop(port);
        assert!(flag.load(std::sync::atomic::Ordering::Relaxed), "the owner of the buffers is told to leak them");
        let mut info = 0u32;
        assert!(unsafe { windows::Win32::Foundation::GetHandleInformation(file, &mut info) }.is_ok(), "file handle kept open");
        unsafe {
            let _ = CloseHandle(file);
            let _ = CloseHandle(cport);
            let _ = CloseHandle(server);
        }
    }
}

#[cfg(test)]
mod raw_open_flags_tests {
    use super::*;

    /// A raw device open carries the same random-access flag a file open does, when the row's mode asks for it. DiskSpd's
    /// mode (no hint) sends none, and the overlapped flag is kept on the async path only.
    #[test]
    fn a_raw_open_sets_random_access_only_for_the_mapio_mode() {
        assert_eq!(physical_open_flags(false, false, true, false) & RANDOM_ACCESS, RANDOM_ACCESS, "MapIO mode: the hint is set on a raw open");
        assert_eq!(physical_open_flags(false, false, false, false) & RANDOM_ACCESS, 0, "DiskSpd mode: no hint on a raw open");
        assert_eq!(physical_open_flags(true, true, true, true), NO_BUFFERING | WRITE_THROUGH | RANDOM_ACCESS | FILE_FLAG_OVERLAPPED.0);
        assert_eq!(physical_open_flags(false, false, false, false), 0, "a sync raw open has no overlapped flag");
    }
}

#[cfg(test)]
mod issue_stamp_tests {
    use super::*;
    use windows::core::PCWSTR;

    /// Timing contract: the accept stamp follows the ReadFile call, so a request that waits for its data
    /// shows that wait in clat, not in slat. Uses a named pipe with no writer yet (no file is touched).
    #[test]
    fn a_device_wait_after_accept_is_clat_not_slat() {
        #[link(name = "kernel32", kind = "raw-dylib")]
        extern "system" {
            fn CreateNamedPipeW(name: PCWSTR, open_mode: u32, pipe_mode: u32, max: u32, out_buf: u32, in_buf: u32, timeout: u32, sa: *const core::ffi::c_void) -> HANDLE;
        }
        let name = HSTRING::from(format!(r"\\.\pipe\mapio-issue-test-{}", std::process::id()));
        const PIPE_ACCESS_DUPLEX: u32 = 3;
        const FILE_FLAG_FIRST_PIPE_INSTANCE: u32 = 0x0008_0000;
        let server = unsafe { CreateNamedPipeW(PCWSTR(name.as_ptr()), PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED.0, 0, 1, 65536, 65536, 0, std::ptr::null()) };
        assert!(!server.is_invalid(), "pipe created");
        let client = unsafe { CreateFileW(&name, 0xC000_0000, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAG_OVERLAPPED, None) }.expect("client end opens");
        let iocp = unsafe { CreateIoCompletionPort(client, None, 0, 1) }.expect("port associates");
        let port = Port::new(client, iocp);
        let mut buf = vec![0u8; 64];
        let mut slot = Slot::new(buf.as_mut_ptr(), 64);
        unsafe { submit(&port, &mut slot, 0, true).unwrap() };
        assert!(slot.issued.expect("accepted by the ReadFile call") >= slot.start);
        std::thread::sleep(std::time::Duration::from_millis(20)); // the device has not produced data yet
        let mut written = 0u32;
        unsafe { WriteFile(server, Some(&[7u8; 64]), Some(&mut written), None).ok() };
        let mut out = Vec::new();
        for _ in 0..50 {
            wait(&port, &mut out, 100);
            if !out.is_empty() {
                break;
            }
        }
        assert_eq!(out.len(), 1);
        let done = std::time::Instant::now();
        let (slat, clat) = crate::bench::worker::split_latencies(slot.start, slot.issued, done);
        assert!(clat >= std::time::Duration::from_millis(15), "the 20 ms wait is device time: {clat:?}");
        assert!(slat < clat, "submit time {slat:?} stays below device time {clat:?}");
        unsafe {
            let _ = CloseHandle(server);
        }
    }
}

#[cfg(test)]
mod passthrough_tests {
    //! Passthrough engine on Windows: fixtures and a named pipe only. A pipe has no storage below it, so
    //! the pass-through IOCTL is refused by the pipe driver and never reaches a disk.
    use super::*;
    use crate::bench::nvme_passthrough::{PtTarget, SCSIOP_READ16, SCSIOP_WRITE16, SCSI_IOCTL_DATA_IN, SCSI_IOCTL_DATA_OUT};
    use windows::core::PCWSTR;

    const T: PtTarget = PtTarget { nsid: 0, block_bytes: 512, max_transfer: 128 << 10 };

    fn pipe_port(tag: &str) -> (HANDLE, Port) {
        #[link(name = "kernel32", kind = "raw-dylib")]
        extern "system" {
            fn CreateNamedPipeW(name: PCWSTR, open_mode: u32, pipe_mode: u32, max: u32, out_buf: u32, in_buf: u32, timeout: u32, sa: *const core::ffi::c_void) -> HANDLE;
        }
        let name = HSTRING::from(format!(r"\\.\pipe\mapio-pt-test-{tag}-{}", std::process::id()));
        const PIPE_ACCESS_DUPLEX: u32 = 3;
        const FILE_FLAG_FIRST_PIPE_INSTANCE: u32 = 0x0008_0000;
        let server = unsafe { CreateNamedPipeW(PCWSTR(name.as_ptr()), PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED.0, 0, 1, 65536, 65536, 0, std::ptr::null()) };
        assert!(!server.is_invalid(), "pipe created");
        let client = unsafe { CreateFileW(&name, 0xC000_0000, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAG_OVERLAPPED, None) }.expect("client end opens");
        let iocp = unsafe { CreateIoCompletionPort(client, None, 0, 1) }.expect("port associates");
        let mut port = Port::new(client, iocp);
        port.pt = Some(T);
        (server, port)
    }

    #[test]
    fn the_slot_keeps_its_overlapped_first() {
        assert_eq!(std::mem::offset_of!(Slot, ov), 0, "the completion port hands back the OVERLAPPED pointer as the slot");
        let mut b = [0u8; 512];
        assert!(!Slot::new(b.as_mut_ptr(), 512).pt_on, "a new slot is a file-engine slot");
    }

    /// A 100%-read row builds READ(16) with data-in at the submit site; a write row builds WRITE(16) with data-out. The
    /// pipe refuses the IOCTL synchronously, so nothing is pending and no completion is owed.
    #[test]
    fn a_read_request_builds_read16_and_a_write_request_builds_write16_at_submit() {
        let (server, port) = pipe_port("dir");
        let mut buf = vec![0u8; 8192];
        let mut slot = Slot::new(buf.as_mut_ptr(), 4096);
        let r = unsafe { submit(&port, &mut slot, 1 << 20, true) };
        assert!(r.is_err(), "the pipe driver refuses a SCSI pass-through IOCTL");
        assert_eq!(port.pending.get(), 0, "a refused IOCTL owes no completion");
        assert!(slot.pt_on);
        assert_eq!(slot.pt.sptd.cdb[0], SCSIOP_READ16);
        assert_ne!(slot.pt.sptd.cdb[0], SCSIOP_WRITE16);
        assert_eq!(slot.pt.sptd.data_in, SCSI_IOCTL_DATA_IN);
        assert_eq!(&slot.pt.sptd.cdb[2..14], &[0, 0, 0, 0, 0, 0, 0x08, 0x00, 0, 0, 0, 8], "1 MiB at 512-byte blocks is LBA 2048, 8 blocks");
        assert_eq!(slot.pt.sptd.data_buffer as usize, buf.as_ptr() as usize);
        let _ = unsafe { submit(&port, &mut slot, 0, false) };
        assert_eq!(slot.pt.sptd.cdb[0], SCSIOP_WRITE16);
        assert_eq!(slot.pt.sptd.data_in, SCSI_IOCTL_DATA_OUT);
        drop(port);
        unsafe {
            let _ = CloseHandle(server);
        }
    }

    /// Partial blocks and oversize transfers are refused before any IOCTL (ERROR_INVALID_PARAMETER).
    #[test]
    fn a_partial_block_or_oversize_request_is_refused_before_the_ioctl() {
        let (server, port) = pipe_port("refuse");
        let mut buf = vec![0u8; 256 << 10];
        let mut slot = Slot::new(buf.as_mut_ptr(), 4096);
        assert_eq!(unsafe { submit(&port, &mut slot, 100, true) }, Err(87), "offset inside a block");
        let mut big = Slot::new(buf.as_mut_ptr(), 256 << 10);
        assert_eq!(unsafe { submit(&port, &mut big, 0, true) }, Err(87), "over the 128 KiB transfer limit");
        assert_eq!(big.pt.sptd.cdb, [0u8; 16], "no command was built");
        drop(port);
        unsafe {
            let _ = CloseHandle(server);
        }
    }

    /// A passthrough completion is judged on its own answer: InternalHigh is the IOCTL's output size, not the data length.
    #[test]
    fn a_passthrough_completion_is_judged_by_its_scsi_answer_not_the_bytes_returned() {
        let mut b = vec![0u8; 4096];
        let mut s = Slot::new(b.as_mut_ptr(), 4096);
        s.pt_on = true;
        s.ov.Internal = 0;
        s.ov.InternalHigh = std::mem::size_of::<crate::bench::nvme_passthrough::ScsiPassThroughDirect>();
        s.pt.sptd.data_transfer_length = 4096;
        assert!(outcome(&s).is_ok(), "GOOD status and the whole transfer");
        s.pt.sptd.scsi_status = 0x02;
        s.pt.sptd.sense_info_length = 18;
        s.pt.sense[0] = 0x70;
        s.pt.sense[2] = 0x05;
        s.pt.sense[12] = 0x21;
        let e = outcome(&s).unwrap_err();
        assert!(e.contains("SCSI status 0x02") && e.contains("ASC 0x21"), "{e}");
        let mut f = Slot::new(b.as_mut_ptr(), 4096);
        f.ov.InternalHigh = 56;
        assert!(outcome(&f).unwrap_err().contains("short"), "the file engine still reads InternalHigh");
    }
}

#[cfg(test)]
mod injected_clock_tests {
    //! The submit path's start and accept stamps driven by an injected clock (named pipe, no file or disk).
    use super::*;
    use windows::core::PCWSTR;

    thread_local! {
        static READINGS: std::cell::RefCell<(std::collections::VecDeque<std::time::Instant>, usize)> = const { std::cell::RefCell::new((std::collections::VecDeque::new(), 0)) };
    }

    fn fake_now() -> std::time::Instant {
        READINGS.with(|r| {
            let mut r = r.borrow_mut();
            r.1 += 1;
            r.0.pop_front().expect("a clock read the test did not plan")
        })
    }

    #[test]
    fn the_start_and_accept_stamps_are_the_injected_clock_readings() {
        #[link(name = "kernel32", kind = "raw-dylib")]
        extern "system" {
            fn CreateNamedPipeW(name: PCWSTR, open_mode: u32, pipe_mode: u32, max: u32, out_buf: u32, in_buf: u32, timeout: u32, sa: *const core::ffi::c_void) -> HANDLE;
        }
        let name = HSTRING::from(format!(r"\\.\pipe\mapio-clock-test-{}", std::process::id()));
        const PIPE_ACCESS_DUPLEX: u32 = 3;
        const FILE_FLAG_FIRST_PIPE_INSTANCE: u32 = 0x0008_0000;
        let server = unsafe { CreateNamedPipeW(PCWSTR(name.as_ptr()), PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED.0, 0, 1, 65536, 65536, 0, std::ptr::null()) };
        assert!(!server.is_invalid(), "pipe created");
        let client = unsafe { CreateFileW(&name, 0xC000_0000, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAG_OVERLAPPED, None) }.expect("client end opens");
        let iocp = unsafe { CreateIoCompletionPort(client, None, 0, 1) }.expect("port associates");
        let mut port = Port::new(client, iocp);
        port.now = fake_now;
        let base = std::time::Instant::now();
        let (start, accept) = (base, base + std::time::Duration::from_millis(3));
        READINGS.with(|r| *r.borrow_mut() = (std::collections::VecDeque::from([start, accept]), 0));
        let mut buf = vec![0u8; 64];
        let mut slot = Slot::new(buf.as_mut_ptr(), 64);
        unsafe { submit(&port, &mut slot, 0, true).unwrap() };
        assert_eq!(READINGS.with(|r| r.borrow().1), 2, "one reading for the start, one for the accept");
        assert_eq!((slot.start, slot.issued), (start, Some(accept)));
        // `clock = batch`: the caller gives the start, so only the accept is read.
        READINGS.with(|r| *r.borrow_mut() = (std::collections::VecDeque::from([accept]), 0));
        let mut slot2 = Slot::new(buf.as_mut_ptr(), 64);
        let given = base + std::time::Duration::from_millis(1);
        let _ = unsafe { submit_at(&port, &mut slot2, 0, true, Some(given)) };
        assert_eq!(READINGS.with(|r| r.borrow().1), 1, "a given start reads the clock once, for the accept");
        assert_eq!(slot2.start, given);
        let (slat, clat) = crate::bench::worker::split_latencies(slot.start, slot.issued, base + std::time::Duration::from_millis(10));
        assert_eq!((slat, clat), (std::time::Duration::from_millis(3), std::time::Duration::from_millis(7)));
        // `disable_slat`: with a given start the submit reads no clock at all, and the request carries no accept stamp,
        // so it reports no slat/clat split.
        port.set_accept_stamp(false);
        READINGS.with(|r| *r.borrow_mut() = (std::collections::VecDeque::new(), 0));
        let mut slot3 = Slot::new(buf.as_mut_ptr(), 64);
        let _ = unsafe { submit_at(&port, &mut slot3, 0, true, Some(given)) };
        assert_eq!(READINGS.with(|r| r.borrow().1), 0, "disable_slat with a given start reads no clock");
        assert_eq!((slot3.start, slot3.issued), (given, None));
        drop(port);
        unsafe {
            let _ = CloseHandle(server);
        }
    }
}

/// Property-based checks (proptest) for the raw Windows layout and extent parsers: arbitrary bytes never panic, and
/// a count that the buffer cannot hold is an error, never a short read.
#[cfg(test)]
mod fuzz_props {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1000))]

        #[test]
        fn volume_disk_extents_never_panic_and_a_short_buffer_is_err(buf in proptest::collection::vec(any::<u8>(), 0..4096)) {
            let r = parse_volume_disk_extents(&buf);
            if buf.len() < 8 {
                prop_assert!(r.is_err());
            } else {
                let count = u32::from_le_bytes(buf[0..4].try_into().unwrap()) as usize;
                if buf.len() < 8 + count * 24 {
                    prop_assert!(r.is_err());
                } else {
                    prop_assert_eq!(r.unwrap().len(), count);
                }
            }
        }

        #[test]
        fn drive_layout_never_panics_on_arbitrary_bytes(buf in proptest::collection::vec(any::<u8>(), 0..4096)) {
            let _ = parse_drive_layout(&buf);
        }

        #[test]
        fn drive_layout_refuses_an_unknown_style_and_a_short_entry_list(
            style in any::<u32>(),
            count in 0u32..64,
            tail in proptest::collection::vec(any::<u8>(), 0..4096),
        ) {
            let mut buf = Vec::new();
            buf.extend_from_slice(&style.to_le_bytes());
            buf.extend_from_slice(&count.to_le_bytes());
            buf.extend_from_slice(&tail);
            let r = parse_drive_layout(&buf);
            if style > 2 {
                prop_assert!(r.is_err());
            } else if !(style == 2 && count == 0) && buf.len() < 48 + count as usize * 144 {
                prop_assert!(r.is_err());
            }
        }

        #[test]
        fn drive_layout_with_exact_entries_is_accepted(
            style in 0u32..3,
            count in 0u32..4,
            entries in proptest::collection::vec(any::<u8>(), 0..576),
        ) {
            // Exactly the declared size: the parser must accept it (no false refusal) whatever the entry bytes are.
            let mut buf = Vec::new();
            buf.extend_from_slice(&style.to_le_bytes());
            buf.extend_from_slice(&count.to_le_bytes());
            buf.resize(48 + count as usize * 144, 0);
            for (i, b) in entries.iter().take(buf.len() - 8).enumerate() {
                buf[8 + i] = *b;
            }
            prop_assert!(parse_drive_layout(&buf).is_ok());
        }
    }
}
