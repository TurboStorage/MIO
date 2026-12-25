use std::fs::{File, OpenOptions};
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::os::unix::io::{AsRawFd, RawFd};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use super::spec::PollMode;
use crate::purge::admin;

/// What makes a test file this file and no other. `ctime` is deliberately not part of it (every benchmark write
/// changes it). `btime` (birth time, only where the file system reports it) and `generation` (`FS_IOC_GETVERSION`,
/// only where it is supported) tell an unlinked-and-recreated file from the original even when the inode number is
/// reused at once. Where either is missing (for example tmpfs), the creator's descriptor is kept open for the run
/// (`KEEP_ALIVE`) so the kernel cannot hand the inode number to a new file.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct FileIdent {
    pub dev: u64,
    pub ino: u64,
    pub btime: Option<(i64, u32)>,
    pub generation: Option<u64>,
}

/// Descriptors held open for the run's files whose identity is weaker (see `FileIdent`), keyed by `(dev, ino)`.
static KEEP_ALIVE: std::sync::Mutex<Vec<((u64, u64), File)>> = std::sync::Mutex::new(Vec::new());

/// Lets go of every kept descriptor (called when the run's test folder is cleaned up).
pub fn release_keep_alive() {
    if let Ok(mut v) = KEEP_ALIVE.lock() {
        v.clear();
    }
}

fn generation_fd(fd: RawFd) -> Option<u64> {
    // FS_IOC_GETVERSION = _IOR('v', 1, long); ENOTTY / EOPNOTSUPP / EINVAL mean the file system has none.
    const FS_IOC_GETVERSION: libc::c_ulong = 0x8008_7601;
    let mut g: libc::c_long = 0;
    let rc = unsafe { libc::ioctl(fd, FS_IOC_GETVERSION as _, &mut g as *mut libc::c_long) };
    if rc == 0 { Some(g as u64) } else { None }
}

#[cfg(target_os = "linux")]
fn ident_fd_raw(fd: RawFd) -> std::io::Result<(FileIdent, u32)> {
    let mut sx: libc::statx = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statx(fd, c"".as_ptr(), libc::AT_EMPTY_PATH, libc::STATX_BASIC_STATS | libc::STATX_BTIME, &mut sx) };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let btime = (sx.stx_mask & libc::STATX_BTIME != 0).then_some((sx.stx_btime.tv_sec, sx.stx_btime.tv_nsec));
    Ok((
        FileIdent {
            dev: libc::makedev(sx.stx_dev_major, sx.stx_dev_minor) as u64,
            ino: sx.stx_ino,
            btime,
            generation: generation_fd(fd),
        },
        sx.stx_nlink,
    ))
}

#[cfg(not(target_os = "linux"))]
fn ident_fd_raw(fd: RawFd) -> std::io::Result<(FileIdent, u32)> {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut st) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok((FileIdent { dev: st.st_dev as u64, ino: st.st_ino as u64, btime: None, generation: generation_fd(fd) }, st.st_nlink as u32))
}

pub fn ident_fd(fd: RawFd) -> std::io::Result<FileIdent> {
    let (id, nlink) = ident_fd_raw(fd)?;
    if nlink != 1 {
        return Err(std::io::Error::other("test file has more than one name"));
    }
    Ok(id)
}

fn check_ident_fd(fd: RawFd, expect: FileIdent) -> std::io::Result<()> {
    let got = ident_fd(fd)?;
    if got != expect {
        return Err(std::io::Error::other(
            "the test file was replaced or hard-linked while the run was going",
        ));
    }
    Ok(())
}

pub fn create_new(path: &Path, unbuffered: bool, write_through: bool) -> std::io::Result<(File, FileIdent)> {
    let mut flags = libc::O_NOFOLLOW;
    if unbuffered {
        flags |= libc::O_DIRECT;
    }
    if write_through {
        flags |= libc::O_DSYNC;
    }
    let f = OpenOptions::new().read(true).write(true).create_new(true).custom_flags(flags).open(path)?;
    let id = ident_fd(f.as_raw_fd())?;
    if id.btime.is_none() && id.generation.is_none() {
        if let (Ok(dup), Ok(mut v)) = (f.try_clone(), KEEP_ALIVE.lock()) {
            v.push(((id.dev, id.ino), dup));
        }
    }
    Ok((f, id))
}

/// Classifies the result of `fcntl(fd, F_SETLEASE, F_WRLCK)`:
/// - `rc == 0`: kernel confirmed no other process holds an open fd on this inode (`Ok(true)`).
/// - `EAGAIN` / `EWOULDBLOCK`: another open fd exists on this inode (`Ok(false)`).
/// - `EACCES` / `EPERM` / `EINVAL` / `EOPNOTSUPP`: filesystem or kernel cannot grant leases;
///   fail-safe to `Ok(false)` so the cached-open flag is disclosed instead of claiming exclusivity.
pub(crate) fn classify_lease_result(rc: i32, errno: i32) -> std::io::Result<bool> {
    if rc == 0 {
        return Ok(true);
    }
    match errno {
        libc::EAGAIN | libc::EACCES | libc::EPERM | libc::EINVAL | libc::EOPNOTSUPP => Ok(false),
        other => Err(std::io::Error::from_raw_os_error(other)),
    }
}

/// F2 exclusive guard on Linux: opens with `O_DIRECT | O_NOFOLLOW` (falling back to `O_NOFOLLOW`
/// only when `O_DIRECT` returns `EINVAL`, e.g. on `tmpfs`), verifies inode identity + single link,
/// and probes `fcntl(F_SETLEASE, F_WRLCK)` which detects any concurrent open file description
/// across all processes (unlike advisory `flock`).
pub fn probe_exclusive(path: &Path, expect: FileIdent) -> std::io::Result<bool> {
    let f = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECT | libc::O_NOFOLLOW)
        .open(path)
    {
        Ok(f) => f,
        Err(e) if e.raw_os_error() == Some(libc::EINVAL) => OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)?,
        Err(e) => return Err(e),
    };
    check_ident_fd(f.as_raw_fd(), expect)?;
    #[cfg(target_os = "linux")]
    {
        let rc = unsafe { libc::fcntl(f.as_raw_fd(), libc::F_SETLEASE, libc::F_WRLCK) };
        if rc == 0 {
            let _ = unsafe { libc::fcntl(f.as_raw_fd(), libc::F_SETLEASE, libc::F_UNLCK) };
            Ok(true)
        } else {
            let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(libc::EINVAL);
            classify_lease_result(rc, errno)
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = f;
        Ok(false)
    }
}

/// Windows narrows the share mode of the opens while this is alive; Unix has no sharing modes, so it does nothing.
pub struct ReadOnlyShare;
impl ReadOnlyShare {
    pub fn enter() -> ReadOnlyShare {
        ReadOnlyShare
    }
}

/// Unix has no handle-sharing modes to widen: the probe already opens read-only, so the read-only variant is the same call.
pub fn probe_exclusive_read_only(path: &Path, expect: FileIdent) -> std::io::Result<bool> {
    probe_exclusive(path, expect)
}

/// What `path` is: classified by `lstat` first (a FIFO or device is never opened), then re-read through one
/// `O_NOFOLLOW | O_NONBLOCK` read-only descriptor, so a swap between the two cannot hand back something else. Nothing is
/// read from the file. `final_path` is `canonicalize` (symlinks in the middle of the path make it differ from the typed
/// path); the identity and size come from the descriptor, so they describe the filesystem the I/O will hit.
pub fn existing_file_info(path: &Path) -> std::io::Result<super::ExistingFileInfo> {
    use super::{ExistingFileInfo as I, ExistingKind as K};
    use std::os::unix::fs::FileTypeExt;
    let other = |kind| I { kind, ident: None, len: 0, links: 0, sparse_or_compressed: false, final_path: None, mtime_ms: 0, valid_data_short: None, mount_hop: None };
    let ft = std::fs::symlink_metadata(path)?.file_type();
    if ft.is_symlink() {
        return Ok(other(K::Link));
    }
    if ft.is_dir() {
        return Ok(other(K::Directory));
    }
    if ft.is_block_device() || ft.is_char_device() {
        return Ok(other(K::Device));
    }
    if !ft.is_file() {
        return Ok(other(K::Other));
    }
    let f = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)?;
    let fd = f.as_raw_fd();
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut st) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    if st.st_mode & libc::S_IFMT != libc::S_IFREG {
        return Ok(other(K::Other));
    }
    let len = st.st_size.max(0) as u64;
    // SEEK_HOLE answers the file length when there is no hole; an error (a filesystem without it) is read as "no hole
    // found", and the allocated-blocks check below still applies.
    #[cfg(target_os = "linux")]
    let hole = {
        let at = unsafe { libc::lseek(fd, 0, libc::SEEK_HOLE) };
        at >= 0 && (at as u64) < len
    };
    #[cfg(not(target_os = "linux"))]
    let hole = false;
    let sparse = hole || (st.st_blocks.max(0) as u64) * 512 < len;
    let mtime_ms = (st.st_mtime.max(0) as u64) * 1000 + (st.st_mtime_nsec.max(0) as u64) / 1_000_000;
    let final_path = std::fs::canonicalize(path).ok();
    Ok(I { kind: K::Regular, ident: ident_fd_raw(fd).ok().map(|(id, _)| id), len, links: st.st_nlink as u32, sparse_or_compressed: sparse, mount_hop: mount_hop(path, final_path.as_deref(), st.st_dev as u64), final_path, mtime_ms, valid_data_short: unwritten_extents(fd, len) })
}

/// A mount in the path: the file lives on another device than its folder, or the file itself is a mount point (a bind-mounted
/// file over another file). A folder that is a mount point above the file is fine and is what `final_path` already names.
pub(crate) fn mount_hop(path: &Path, real: Option<&Path>, file_dev: u64) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let p = real.unwrap_or(path);
    // Fail closed: a check that cannot be made is a refusal, never a pass. (Known cost: an overlay filesystem may report a file
    // and its folder on different devices and is refused; name the file on a plain filesystem or a tmpfs.)
    if let Some(parent) = p.parent() {
        match std::fs::metadata(parent) {
            Ok(m) if m.dev() != file_dev => return Some(format!("the file is on another filesystem (device {file_dev}) than its folder {} ({}): a mount point covers it", parent.display(), m.dev())),
            Ok(_) => {}
            Err(e) => return Some(format!("the folder {} could not be examined to rule out a mount point ({e})", parent.display())),
        }
    }
    let text = p.to_string_lossy();
    match std::fs::read_to_string("/proc/self/mountinfo") {
        Ok(mi) => {
            for line in mi.lines() {
                if let Some(mp) = line.split_whitespace().nth(4) {
                    if unescape_mount_field(mp) == text {
                        return Some("the file itself is a mount point (a bind-mounted file)".into());
                    }
                }
            }
        }
        Err(e) => return Some(format!("/proc/self/mountinfo could not be read to rule out a bind-mounted file ({e})")),
    }
    None
}

/// What a TRIM call reported: the method, and the ranges the OS processed (Linux punch-hole reports none; the kernel's
/// return code is the answer).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrimCall {
    pub method: &'static str,
    pub ranges_processed: Option<u32>,
}

/// Preallocation mode needs no privilege on Linux, so there is nothing to enable.
pub fn enable_manage_volume_privilege() -> Result<(), String> {
    Ok(())
}

/// Preallocation mode, Linux: fallocate(mode 0) allocates unwritten extents for the whole file before the fill.
pub fn preallocate(f: &File, size: u64, _privilege: Result<(), String>) -> Result<&'static str, String> {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: the descriptor is the open test file that the caller owns for the call.
        let rc = unsafe { libc::fallocate(f.as_raw_fd(), 0, 0, size as libc::off_t) };
        if rc != 0 {
            return Err(format!("preallocation mode refused: fallocate failed ({})", std::io::Error::last_os_error()));
        }
        Ok("fallocate")
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (f, size);
        Err("preallocation mode needs Linux fallocate, which this system does not provide".into())
    }
}

/// TRIM percent, Linux: fallocate(PUNCH_HOLE | KEEP_SIZE) over `[off, off + len)`. The file keeps its size; the range reads
/// back as zeros. An OS refusal comes back as the error with its errno.
pub fn trim_range(f: &File, off: u64, len: u64) -> std::io::Result<TrimCall> {
    #[cfg(target_os = "linux")]
    {
        const FALLOC_FL_KEEP_SIZE: libc::c_int = 0x01;
        const FALLOC_FL_PUNCH_HOLE: libc::c_int = 0x02;
        // SAFETY: the descriptor is the open test file that the caller owns for the call.
        let rc = unsafe { libc::fallocate(f.as_raw_fd(), FALLOC_FL_PUNCH_HOLE | FALLOC_FL_KEEP_SIZE, off as libc::off_t, len as libc::off_t) };
        if rc != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(TrimCall { method: "punch_hole_keep_size", ranges_processed: None })
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (f, off, len);
        Err(std::io::Error::other("TRIM of a file needs Linux fallocate, which this system does not provide"))
    }
}

/// Linux: whether the file has unwritten (preallocated, never written) extents, from FIEMAP. `Some(true)`: it does, so part
/// of it reads zeros without touching the flash; `Some(false)`: every extent is written; `None`: the filesystem does not
/// answer (tmpfs, many network and FUSE filesystems), which is not evidence either way.
fn unwritten_extents(fd: RawFd, len: u64) -> Option<bool> {
    const FS_IOC_FIEMAP: libc::c_ulong = 0xC020_660B;
    const FIEMAP_EXTENT_LAST: u32 = 0x1;
    const FIEMAP_EXTENT_UNWRITTEN: u32 = 0x800;
    const PER_CALL: usize = 256;
    const HEADER: usize = 32;
    const EXTENT: usize = 56;
    if len == 0 {
        return Some(false);
    }
    let mut start = 0u64;
    for _ in 0..4096 {
        let mut buf = vec![0u8; HEADER + PER_CALL * EXTENT];
        buf[0..8].copy_from_slice(&start.to_ne_bytes());
        buf[8..16].copy_from_slice(&(u64::MAX - start).to_ne_bytes());
        buf[24..28].copy_from_slice(&(PER_CALL as u32).to_ne_bytes());
        if unsafe { libc::ioctl(fd, FS_IOC_FIEMAP, buf.as_mut_ptr()) } != 0 {
            return None;
        }
        let mapped = u32::from_ne_bytes(buf[20..24].try_into().ok()?) as usize;
        if mapped == 0 {
            return Some(false);
        }
        let mut last_end = start;
        for i in 0..mapped.min(PER_CALL) {
            let at = HEADER + i * EXTENT;
            let logical = u64::from_ne_bytes(buf[at..at + 8].try_into().ok()?);
            let length = u64::from_ne_bytes(buf[at + 16..at + 24].try_into().ok()?);
            let flags = u32::from_ne_bytes(buf[at + 40..at + 44].try_into().ok()?);
            // Extents wholly past the end of the file (preallocated with KEEP_SIZE) are not part of the file's data.
            if logical >= len {
                return Some(false);
            }
            if flags & FIEMAP_EXTENT_UNWRITTEN != 0 {
                return Some(true);
            }
            last_end = logical.saturating_add(length);
            if flags & FIEMAP_EXTENT_LAST != 0 {
                return Some(false);
            }
        }
        if last_end <= start {
            return None;
        }
        start = last_end;
    }
    None
}

/// Refuses a file another process holds open for writing. A read lease is granted only when no other descriptor has the
/// file open for writing; `EAGAIN`/`EBUSY` is the answer "a writer has it". When the kernel will not grant leases to this
/// user (the file is not ours, no CAP_LEASE) or the filesystem has none, MapIO cannot tell and does not refuse.
pub fn refuse_if_held_by_writer(path: &Path) -> Result<Option<String>, String> {
    #[cfg(target_os = "linux")]
    {
        let f = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path).map_err(|e| format!("could not open \"{}\" for reading: {e}", path.display()))?;
        let rc = unsafe { libc::fcntl(f.as_raw_fd(), libc::F_SETLEASE, libc::F_RDLCK) };
        if rc == 0 {
            let _ = unsafe { libc::fcntl(f.as_raw_fd(), libc::F_SETLEASE, libc::F_UNLCK) };
            return Ok(None);
        }
        let err = std::io::Error::last_os_error();
        match err.raw_os_error() {
            Some(libc::EAGAIN) | Some(libc::EBUSY) => Err(format!("\"{}\" is open for writing by another process. Close it first; MapIO will not read a file while it is being written.", path.display())),
            _ => Ok(Some(format!("the kernel would not grant a read lease ({err}), so a writer holding the file could not be ruled out"))),
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
        Ok(Some("no writer check on this OS".into()))
    }
}

pub struct DirGuard(RawFd);
unsafe impl Send for DirGuard {}
impl DirGuard {
    pub(super) fn key(&self) -> std::io::Result<String> {
        ident_fd_raw(self.0).map(|(id, _)| format!("{id:?}"))
    }
    pub fn open(dir: &Path) -> std::io::Result<Self> {
        let f = OpenOptions::new().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW).open(dir)?;
        let fd = f.as_raw_fd();
        std::mem::forget(f);
        Ok(DirGuard(fd))
    }
}
impl Drop for DirGuard {
    fn drop(&mut self) {
        unsafe { libc::close(self.0); }
    }
}

#[allow(dead_code)] // no caller in the tree yet
pub fn read_at(f: &File, buf: &mut [u8], off: u64) -> std::io::Result<usize> {
    f.read_at(buf, off)
}
pub fn write_at(f: &File, buf: &[u8], off: u64) -> std::io::Result<usize> {
    f.write_at(buf, off)
}

#[repr(C)]
pub struct Slot {
    pub start: std::time::Instant,
    pub is_read: bool,
    pub buf: *mut u8,
    pub own: *mut u8,
    /// The buffer reads land in; never a write source, so a write after a read keeps its data.
    pub rbuf: *mut u8,
    pub len: u32,
    pub off: u64,
    /// Write sequence of the request in flight (verify stamps it; reads carry 0).
    pub gen: u64,
    pub res: i32,
    pub intended_start: Option<std::time::Instant>,
    /// When the kernel accepted this request: stamped once per batch right after the submit-only `io_uring_enter` that
    /// consumed its SQE (`reconcile_sq`), before any wait enter. Linux's start is taken at queue time, so slat includes
    /// the user-space hold; Windows has no such hold. Kept on purpose (batched stamping, as fio's io_uring
    /// engine does) and labelled as a cross-OS difference in docs/TIMING-CONTRACT.md. None until accepted. Splits
    /// `start..done` into submit (slat) and device (clat) time.
    pub issued: Option<std::time::Instant>,
    /// Passthrough engine only: the NVMe completion status of a failed command, kept raw (0 = none). `res` is -EIO then.
    pub dev_status: u32,
}
impl Slot {
    pub fn new(buf: *mut u8, len: u32) -> Box<Slot> {
        Box::new(Slot { start: std::time::Instant::now(), is_read: true, buf, own: buf, rbuf: buf, len, off: 0, gen: 0, res: 0, intended_start: None, issued: None, dev_status: 0 })
    }
}

const FSYNC_USER_DATA: u64 = u64::MAX;
const CANCEL_USER_DATA: u64 = u64::MAX - 1;

/// Compute `(sq_entries, cq_entries)` for a requested queue depth. The ring holds the depth as asked (rounded up to a power
/// of two, at least 16): no cap here, so a size the kernel refuses is an error from ring setup, never a silently smaller ring.
pub fn ring_entries_for_qd(qd: usize) -> (u32, u32) {
    let sq = u32::try_from(qd.max(16).next_power_of_two()).unwrap_or(u32::MAX);
    let cq = sq.saturating_mul(2);
    (sq, cq)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RingSetupMode {
    SingleIssuerDeferTaskrun,
    SingleIssuer,
    CqSize,
    Basic,
    Fallback,
    /// IORING_SETUP_IOPOLL: completions are polled from the device (direct I/O only).
    IoPoll,
    /// IORING_SETUP_SQPOLL: a kernel thread submits the queue.
    SqPoll,
    /// Linux native AIO context (`Engine::Libaio`): no io_uring ring.
    Libaio,
}

/// Which submission interface a port runs its queue on. `Uring` is the io_uring ring (or the pread fallback when no ring
/// can be built); `Libaio` is the kernel AIO context, which never falls back to io_uring or pread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PortKind {
    Uring,
    Libaio,
}

/// What the engine needs from the kernel: timed waits (`submit_with_args`, IORING_FEAT_EXT_ARG, 5.11) and the
/// READ, WRITE and FSYNC opcodes (5.6). Anything less falls back to blocking pread/pwrite.
pub(crate) fn engine_requirements_met(ext_arg: bool, op_supported: impl Fn(u8) -> bool) -> bool {
    ext_arg
        && op_supported(io_uring::opcode::Read::CODE)
        && op_supported(io_uring::opcode::Write::CODE)
        && op_supported(io_uring::opcode::Fsync::CODE)
}

fn ring_has_required_features(ring: &io_uring::IoUring) -> bool {
    let ext_arg = ring.params().is_feature_ext_arg();
    let mut probe = io_uring::Probe::new();
    if ring.submitter().register_probe(&mut probe).is_err() {
        return false; // IORING_REGISTER_PROBE is 5.6; without it READ/WRITE are not there either
    }
    engine_requirements_met(ext_arg, |op| probe.is_supported(op))
}

/// The file engine's ring for queue depth `qd`, with the flags that took and the features it needs. The engine calibration
/// builds its ring here too, so the floor it reports is the engine's own.
pub(crate) fn build_io_uring(qd: usize) -> Option<(io_uring::IoUring, RingSetupMode)> {
    build_io_uring_poll(qd, PollMode::None)
}

/// A ring for `qd` requests with the polling setup asked for. A polled setup has no fallback: the flags that were asked
/// for are the flags built, or the build fails (the caller refuses the row with that reason). `Spin` is not a kernel
/// setup and builds the plain ring.
fn build_io_uring_poll(qd: usize, poll: PollMode) -> Option<(io_uring::IoUring, RingSetupMode)> {
    let (sq, cq) = ring_entries_for_qd(qd);
    match poll {
        PollMode::Iopoll => {
            let r = io_uring::IoUring::builder().setup_iopoll().setup_cqsize(cq).build(sq).ok()?;
            return ring_has_required_features(&r).then_some((r, RingSetupMode::IoPoll));
        }
        PollMode::Sqpoll => {
            let r = io_uring::IoUring::builder().setup_sqpoll(2000).setup_cqsize(cq).build(sq).ok()?;
            return ring_has_required_features(&r).then_some((r, RingSetupMode::SqPoll));
        }
        PollMode::None | PollMode::Spin => {}
    }
    let (r, mode) = build_io_uring_any(qd)?;
    ring_has_required_features(&r).then_some((r, mode))
}

/// The setup label the file engine gets for `qd` (test helper: the calibration must report the same one).
#[cfg(test)]
pub(crate) fn engine_ring_setup_label(qd: usize) -> Option<String> {
    build_io_uring(qd).map(|(_, mode)| format!("{mode:?}"))
}

fn build_io_uring_any(qd: usize) -> Option<(io_uring::IoUring, RingSetupMode)> {
    let (sq, cq) = ring_entries_for_qd(qd);
    if let Ok(r) = io_uring::IoUring::builder()
        .setup_single_issuer()
        .setup_defer_taskrun()
        .setup_cqsize(cq)
        .build(sq)
    {
        return Some((r, RingSetupMode::SingleIssuerDeferTaskrun));
    }
    if let Ok(r) = io_uring::IoUring::builder()
        .setup_single_issuer()
        .setup_cqsize(cq)
        .build(sq)
    {
        return Some((r, RingSetupMode::SingleIssuer));
    }
    if let Ok(r) = io_uring::IoUring::builder().setup_cqsize(cq).build(sq) {
        return Some((r, RingSetupMode::CqSize));
    }
    if let Ok(r) = io_uring::IoUring::new(sq) {
        return Some((r, RingSetupMode::Basic));
    }
    None
}

fn probe_io_uring_available() -> bool {
    build_io_uring(16).is_some()
}

pub(crate) trait UringBackend {
    fn sq_capacity(&self) -> usize;
    fn sq_space(&mut self) -> usize;
    fn sq_unsubmitted(&mut self) -> usize;
    fn push_rw(&mut self, fd: RawFd, buf: *mut u8, len: u32, off: u64, is_read: bool, user_data: u64) -> Result<(), ()>;
    /// A read or write that names the registered buffer `buf_index` and/or the registered file (index 0). The default
    /// takes only plain requests; a ring with registrations overrides it.
    #[allow(clippy::too_many_arguments)] // each argument is a separate input; a parameter struct would be a design change
    fn push_rw_fixed(&mut self, fd: RawFd, file_fixed: bool, buf: *mut u8, len: u32, off: u64, is_read: bool, buf_index: Option<u16>, user_data: u64) -> Result<(), ()> {
        if buf_index.is_none() && !file_fixed {
            self.push_rw(fd, buf, len, off, is_read, user_data)
        } else {
            Err(())
        }
    }
    fn push_fsync(&mut self, fd: RawFd, user_data: u64) -> Result<(), ()>;
    fn submit(&mut self) -> Result<usize, i32>;
    fn submit_and_wait(&mut self, min_complete: u32, ms: u32) -> Result<usize, i32>;
    fn reap_cqes(&mut self, out: &mut Vec<(u64, i32)>);
    /// Pushes an async-cancel-all entry and submits it; `Ok(true)` when the entry went into the SQ (it is then counted
    /// like any other entry until the kernel takes it).
    fn cancel_all(&mut self) -> Result<bool, i32>;
    /// Reap/process kernel task work without submitting any unsubmitted SQEs (`to_submit = 0`).
    fn enter_getevents(&mut self, min_complete: u32, ms: u32) -> Result<usize, i32>;
}

struct RealUring {
    ring: io_uring::IoUring,
    sq_cap: usize,
}

impl RealUring {
    fn new(mut ring: io_uring::IoUring) -> Self {
        let sq_cap = ring.submission().capacity();
        Self { ring, sq_cap }
    }
}

impl UringBackend for RealUring {
    fn sq_capacity(&self) -> usize {
        self.sq_cap
    }
    fn sq_space(&mut self) -> usize {
        let sq = self.ring.submission();
        sq.capacity().saturating_sub(sq.len())
    }
    fn sq_unsubmitted(&mut self) -> usize {
        let mut sq = self.ring.submission();
        sq.sync();
        sq.len()
    }
    fn push_rw(&mut self, fd: RawFd, buf: *mut u8, len: u32, off: u64, is_read: bool, user_data: u64) -> Result<(), ()> {
        let fd = io_uring::types::Fd(fd);
        let entry = if is_read {
            io_uring::opcode::Read::new(fd, buf, len).offset(off).build().user_data(user_data)
        } else {
            io_uring::opcode::Write::new(fd, buf, len).offset(off).build().user_data(user_data)
        };
        unsafe { self.ring.submission().push(&entry) }.map_err(|_| ())
    }
    fn push_rw_fixed(&mut self, fd: RawFd, file_fixed: bool, buf: *mut u8, len: u32, off: u64, is_read: bool, buf_index: Option<u16>, user_data: u64) -> Result<(), ()> {
        use io_uring::opcode::{Read, ReadFixed, Write, WriteFixed};
        use io_uring::types::{Fd, Fixed};
        // The registered file is index 0 of the file table (io_uring's fixed-file flag is set by the builder).
        let entry = match (file_fixed, buf_index, is_read) {
            (false, None, true) => Read::new(Fd(fd), buf, len).offset(off).build(),
            (false, None, false) => Write::new(Fd(fd), buf, len).offset(off).build(),
            (true, None, true) => Read::new(Fixed(0), buf, len).offset(off).build(),
            (true, None, false) => Write::new(Fixed(0), buf, len).offset(off).build(),
            (false, Some(i), true) => ReadFixed::new(Fd(fd), buf, len, i).offset(off).build(),
            (false, Some(i), false) => WriteFixed::new(Fd(fd), buf, len, i).offset(off).build(),
            (true, Some(i), true) => ReadFixed::new(Fixed(0), buf, len, i).offset(off).build(),
            (true, Some(i), false) => WriteFixed::new(Fixed(0), buf, len, i).offset(off).build(),
        }
        .user_data(user_data);
        unsafe { self.ring.submission().push(&entry) }.map_err(|_| ())
    }
    fn push_fsync(&mut self, fd: RawFd, user_data: u64) -> Result<(), ()> {
        let entry = io_uring::opcode::Fsync::new(io_uring::types::Fd(fd))
            .flags(io_uring::types::FsyncFlags::DATASYNC)
            .build()
            .user_data(user_data);
        unsafe { self.ring.submission().push(&entry) }.map_err(|_| ())
    }
    fn submit(&mut self) -> Result<usize, i32> {
        self.ring.submit().map_err(|e| e.raw_os_error().unwrap_or(libc::EIO))
    }
    fn submit_and_wait(&mut self, min_complete: u32, ms: u32) -> Result<usize, i32> {
        if min_complete == 0 {
            return self.submit();
        }
        let ts = io_uring::types::Timespec::new()
            .sec((ms / 1000) as u64)
            .nsec((ms % 1000) * 1_000_000);
        let args = io_uring::types::SubmitArgs::new().timespec(&ts);
        self.ring
            .submitter()
            .submit_with_args(min_complete as usize, &args)
            .map_err(|e| e.raw_os_error().unwrap_or(libc::EIO))
    }
    fn reap_cqes(&mut self, out: &mut Vec<(u64, i32)>) {
        let mut cq = self.ring.completion();
        cq.sync();
        for cqe in cq {
            out.push((cqe.user_data(), cqe.result()));
        }
    }
    fn cancel_all(&mut self) -> Result<bool, i32> {
        let entry = io_uring::opcode::AsyncCancel2::new(io_uring::types::CancelBuilder::any())
            .build()
            .user_data(CANCEL_USER_DATA);
        let pushed = unsafe { self.ring.submission().push(&entry) }.is_ok();
        if pushed {
            let _ = self.ring.submit();
        }
        Ok(pushed)
    }
    fn enter_getevents(&mut self, min_complete: u32, ms: u32) -> Result<usize, i32> {
        // A real wait with nothing stranded in the SQ: submit_with_args handles the timed wait cleanly.
        if min_complete > 0 && self.sq_unsubmitted() == 0 {
            return self.submit_and_wait(min_complete, ms);
        }
        // N2: a poll (min_complete == 0), or stranded SQEs in the SQ: enter with to_submit = 0 and
        // IORING_ENTER_GETEVENTS so DEFER_TASKRUN task work runs (completions only become visible to a task that
        // enters the kernel with that flag; `submit()` alone, with want == 0, does not set it). Nothing is submitted
        // and nothing blocks (min_complete is 0 here, or the stranded-SQE case that never waited).
        const IORING_ENTER_GETEVENTS: u32 = 1;
        unsafe { self.ring.submitter().enter::<libc::sigset_t>(0, 0, IORING_ENTER_GETEVENTS, None) }
            .map_err(|e| e.raw_os_error().unwrap_or(libc::EIO))
    }
}

/// The passthrough engine's ring: the same submit, wait and drain rules as `RealUring`, but each request
/// is an NVMe Read or Write (`IORING_OP_URING_CMD`) on the namespace's character device, on a ring with 128-byte SQEs
/// and 32-byte CQEs. Completions are translated to the file engine's meaning (bytes moved, or -errno), and an NVMe status
/// is kept raw on the slot (`Slot::dev_status`).
pub(crate) struct PtUring {
    ring: super::nvme_passthrough::linux::PtRing,
    sq_cap: usize,
    target: super::nvme_passthrough::PtTarget,
}

impl PtUring {
    pub(crate) fn new(mut ring: super::nvme_passthrough::linux::PtRing, target: super::nvme_passthrough::PtTarget) -> Self {
        let sq_cap = ring.submission().capacity();
        Self { ring, sq_cap, target }
    }
}

impl UringBackend for PtUring {
    fn sq_capacity(&self) -> usize {
        self.sq_cap
    }
    fn sq_space(&mut self) -> usize {
        let sq = self.ring.submission();
        sq.capacity().saturating_sub(sq.len())
    }
    fn sq_unsubmitted(&mut self) -> usize {
        let mut sq = self.ring.submission();
        sq.sync();
        sq.len()
    }
    fn push_rw(&mut self, fd: RawFd, buf: *mut u8, len: u32, off: u64, is_read: bool, user_data: u64) -> Result<(), ()> {
        use super::nvme_passthrough::{linux, request_at, Dir};
        // `submit_at` validated this request already; a failure here is a queue-full.
        let r = request_at(self.target.nsid, off, len, self.target.block_bytes).map_err(|_| ())?;
        // SAFETY: `buf` belongs to the slot behind `user_data`, which stays alive until its completion is reaped.
        unsafe { linux::queue_io(&mut self.ring, fd, &r, Dir::of(is_read), buf, linux::CMD_TIMEOUT_MS, user_data) }.map_err(|_| ())
    }
    fn push_fsync(&mut self, _fd: RawFd, _user_data: u64) -> Result<(), ()> {
        // The passthrough engine sends no flush (rows that flush are refused before the run).
        Err(())
    }
    fn submit(&mut self) -> Result<usize, i32> {
        self.ring.submit().map_err(|e| e.raw_os_error().unwrap_or(libc::EIO))
    }
    fn submit_and_wait(&mut self, min_complete: u32, ms: u32) -> Result<usize, i32> {
        if min_complete == 0 {
            return self.submit();
        }
        let ts = io_uring::types::Timespec::new().sec((ms / 1000) as u64).nsec((ms % 1000) * 1_000_000);
        let args = io_uring::types::SubmitArgs::new().timespec(&ts);
        self.ring.submitter().submit_with_args(min_complete as usize, &args).map_err(|e| e.raw_os_error().unwrap_or(libc::EIO))
    }
    fn reap_cqes(&mut self, out: &mut Vec<(u64, i32)>) {
        use super::nvme_passthrough::{uring_cmd_result, CmdResult};
        let mut cq = self.ring.completion();
        cq.sync();
        for cqe in cq {
            let (ud, res) = (cqe.user_data(), cqe.result());
            if ud == FSYNC_USER_DATA || ud == CANCEL_USER_DATA || ud == 0 {
                out.push((ud, res));
                continue;
            }
            // SAFETY: every other user_data is the address of a slot this port queued; the slot stays alive (boxed by its
            // worker) until this completion has been handed back.
            let slot = unsafe { &mut *(ud as *mut Slot) };
            let moved = match uring_cmd_result(res, slot.len) {
                CmdResult::Done(n) => n as i32,
                CmdResult::Errno(e) => -(e.min(i32::MAX as u32) as i32),
                CmdResult::NvmeStatus(s) => {
                    slot.dev_status = s;
                    -libc::EIO
                }
            };
            out.push((ud, moved));
        }
    }
    fn cancel_all(&mut self) -> Result<bool, i32> {
        let entry: io_uring::squeue::Entry128 = io_uring::opcode::AsyncCancel2::new(io_uring::types::CancelBuilder::any()).build().user_data(CANCEL_USER_DATA).into();
        // SAFETY: the cancel entry carries no buffer.
        let pushed = unsafe { self.ring.submission().push(&entry) }.is_ok();
        if pushed {
            let _ = self.ring.submit();
        }
        Ok(pushed)
    }
    fn enter_getevents(&mut self, min_complete: u32, ms: u32) -> Result<usize, i32> {
        if min_complete > 0 && self.sq_unsubmitted() == 0 {
            return self.submit_and_wait(min_complete, ms);
        }
        const IORING_ENTER_GETEVENTS: u32 = 1;
        // SAFETY: to_submit 0 and no signal mask: this only reaps.
        unsafe { self.ring.submitter().enter::<libc::sigset_t>(0, 0, IORING_ENTER_GETEVENTS, None) }.map_err(|e| e.raw_os_error().unwrap_or(libc::EIO))
    }
}

/// One Linux kernel AIO control block, `struct iocb` from <linux/aio_abi.h> (linux-libc-dev 6.8.0, 64 bytes). io_submit
/// reads it and io_getevents hands back `aio_data` in the event. Field order follows the header's endianness branch.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct Iocb {
    aio_data: u64,
    #[cfg(target_endian = "little")]
    aio_key: u32,
    #[cfg(target_endian = "little")]
    aio_rw_flags: i32,
    #[cfg(target_endian = "big")]
    aio_rw_flags: i32,
    #[cfg(target_endian = "big")]
    aio_key: u32,
    aio_lio_opcode: u16,
    aio_reqprio: i16,
    aio_fildes: u32,
    aio_buf: u64,
    aio_nbytes: u64,
    aio_offset: i64,
    aio_reserved2: u64,
    aio_flags: u32,
    aio_resfd: u32,
}

/// `struct io_event` from <linux/aio_abi.h>: what io_getevents returns (32 bytes).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct IoEvent {
    data: u64,
    obj: u64,
    res: i64,
    res2: i64,
}

/// IOCB_CMD_ values from <linux/aio_abi.h>: pread, pwrite and fdatasync (IOCB_CMD_FDSYNC = 3).
const IOCB_CMD_PREAD: u16 = 0;
const IOCB_CMD_PWRITE: u16 = 1;
const IOCB_CMD_FDSYNC: u16 = 3;

/// The engine `Engine::Libaio` runs on: Linux native AIO through the raw io_setup, io_submit, io_getevents and io_destroy
/// syscalls (libc has no wrapper, and its `aio_read` family is glibc's thread pool, not kernel AIO). It drives the same
/// `RingDriver` as the io_uring ring, so the accept stamp (taken after io_submit returns, in `reconcile_sq`), the window and
/// the drain rules are shared. Requests are O_DIRECT only (io_knobs refuses the rest), so a request is queued, never run
/// inside the submit call. Control blocks come from a fixed pool sized like the io_uring queue.
pub(crate) struct AioRing {
    ctx: libc::c_ulong,
    /// Control blocks, boxed so their addresses stay fixed while the kernel holds a pointer to one.
    iocbs: Box<[Iocb]>,
    /// Indices of control blocks not in use (queued, in flight or waiting to be reaped).
    free: Vec<usize>,
    /// Indices filled but not yet taken by io_submit, in push order (the kernel takes them in order).
    queued: std::collections::VecDeque<usize>,
    /// Pointer list for io_submit, reused between calls.
    scratch: Vec<*mut Iocb>,
    /// Buffer io_getevents writes into (as many events as the context holds).
    events: Vec<IoEvent>,
    /// Completions taken from the kernel but not yet handed to the driver.
    ready: Vec<(u64, i32)>,
}

impl AioRing {
    /// A context for `qd` requests, sized as the io_uring ring is (`ring_entries_for_qd`). A refusal carries the errno
    /// (EAGAIN: the system's aio-max-nr is used up; ENOSYS or EPERM: no kernel AIO here, such as under a seccomp filter).
    pub(crate) fn new(qd: usize) -> Result<AioRing, String> {
        let nr = ring_entries_for_qd(qd).0 as usize;
        let mut ctx: libc::c_ulong = 0;
        // SAFETY: io_setup writes the new context handle through `ctx`, a live c_ulong for the call; `nr` is a positive count.
        let r = unsafe { libc::syscall(libc::SYS_io_setup, nr as libc::c_long, &mut ctx as *mut libc::c_ulong) };
        if r != 0 {
            return Err(format!("io_setup refused a {nr}-request context ({})", std::io::Error::last_os_error()));
        }
        Ok(AioRing {
            ctx,
            iocbs: vec![Iocb::default(); nr].into_boxed_slice(),
            free: (0..nr).rev().collect(),
            queued: std::collections::VecDeque::new(),
            scratch: Vec::with_capacity(nr),
            events: vec![IoEvent::default(); nr],
            ready: Vec::new(),
        })
    }

    fn take_block(&mut self) -> Result<usize, ()> {
        self.free.pop().ok_or(())
    }

    /// io_getevents for at least `min` and at most the context size, waiting at most `ms`. Each completion returns its
    /// control block to the pool and is kept for `reap_cqes`. An event for a pointer this ring does not own is skipped:
    /// the kernel only returns the pointers that were passed to it.
    fn getevents(&mut self, min: u32, ms: u32) -> Result<usize, i32> {
        let ts = libc::timespec { tv_sec: (ms / 1000) as libc::time_t, tv_nsec: ((ms % 1000) as libc::c_long) * 1_000_000 };
        let want = min.min(self.events.len() as u32) as libc::c_long;
        // SAFETY: `events` holds `len` IoEvents and the context is asked for at most `len`; `ts` lives for the call.
        let r = unsafe { libc::syscall(libc::SYS_io_getevents, self.ctx, want, self.events.len() as libc::c_long, self.events.as_mut_ptr(), &ts as *const libc::timespec) };
        if r < 0 {
            return Err(std::io::Error::last_os_error().raw_os_error().unwrap_or(libc::EIO));
        }
        let n = r as usize;
        let base = self.iocbs.as_ptr() as usize;
        let size = std::mem::size_of::<Iocb>();
        for i in 0..n {
            let e = self.events[i];
            let obj = e.obj as usize;
            if obj < base || obj >= base + self.iocbs.len() * size || !(obj - base).is_multiple_of(size) {
                continue;
            }
            self.free.push((obj - base) / size);
            self.ready.push((e.data, e.res.clamp(i32::MIN as i64, i32::MAX as i64) as i32));
        }
        Ok(n)
    }
}

impl Drop for AioRing {
    fn drop(&mut self) {
        if self.ctx != 0 {
            // SAFETY: the context came from io_setup and is destroyed once. io_destroy waits for requests the kernel still
            // holds; the driver drains its in-flight requests before it drops the ring, so no buffer is freed under them.
            unsafe { libc::syscall(libc::SYS_io_destroy, self.ctx) };
        }
    }
}

impl UringBackend for AioRing {
    fn sq_capacity(&self) -> usize {
        self.iocbs.len()
    }
    fn sq_space(&mut self) -> usize {
        self.free.len()
    }
    fn sq_unsubmitted(&mut self) -> usize {
        self.queued.len()
    }
    fn push_rw(&mut self, fd: RawFd, buf: *mut u8, len: u32, off: u64, is_read: bool, user_data: u64) -> Result<(), ()> {
        let idx = self.take_block()?;
        self.iocbs[idx] = Iocb {
            aio_data: user_data,
            aio_lio_opcode: if is_read { IOCB_CMD_PREAD } else { IOCB_CMD_PWRITE },
            aio_fildes: fd as u32,
            aio_buf: buf as usize as u64,
            aio_nbytes: len as u64,
            aio_offset: off as i64,
            ..Iocb::default()
        };
        self.queued.push_back(idx);
        Ok(())
    }
    fn push_fsync(&mut self, fd: RawFd, user_data: u64) -> Result<(), ()> {
        let idx = self.take_block()?;
        self.iocbs[idx] = Iocb { aio_data: user_data, aio_lio_opcode: IOCB_CMD_FDSYNC, aio_fildes: fd as u32, ..Iocb::default() };
        self.queued.push_back(idx);
        Ok(())
    }
    fn submit(&mut self) -> Result<usize, i32> {
        if self.queued.is_empty() {
            return Ok(0);
        }
        self.scratch.clear();
        for &idx in self.queued.iter() {
            self.scratch.push(&mut self.iocbs[idx] as *mut Iocb);
        }
        // SAFETY: io_submit reads `scratch.len()` pointers from `scratch`; each names a control block in `iocbs`, which is
        // boxed and not moved until its completion is reaped (`getevents` returns it to the pool only then).
        let r = unsafe { libc::syscall(libc::SYS_io_submit, self.ctx, self.scratch.len() as libc::c_long, self.scratch.as_mut_ptr()) };
        if r < 0 {
            let e = std::io::Error::last_os_error().raw_os_error().unwrap_or(libc::EIO);
            // EAGAIN: the context is full; the requests stay queued and the next submit takes them.
            return if e == libc::EAGAIN { Ok(0) } else { Err(e) };
        }
        let taken = (r as usize).min(self.queued.len());
        self.queued.drain(..taken);
        Ok(taken)
    }
    fn submit_and_wait(&mut self, min_complete: u32, ms: u32) -> Result<usize, i32> {
        let n = self.submit()?;
        if min_complete > 0 {
            self.getevents(min_complete, ms)?;
        }
        Ok(n)
    }
    fn reap_cqes(&mut self, out: &mut Vec<(u64, i32)>) {
        // A non-blocking look. A failure here is not reported by this call: the next wait or submit repeats the look and
        // reports it.
        let _ = self.getevents(0, 0);
        out.append(&mut self.ready);
    }
    fn cancel_all(&mut self) -> Result<bool, i32> {
        // Kernel AIO has no cancel-everything call (io_cancel works per request). Nothing is pushed: the driver's drain
        // waits for the completions that are already in flight.
        Ok(false)
    }
    fn enter_getevents(&mut self, min_complete: u32, ms: u32) -> Result<usize, i32> {
        // To_submit is zero here, as on the io_uring path: a wait never submits queued requests (the drain relies on it).
        if min_complete > 0 && self.queued.is_empty() {
            return self.getevents(min_complete, ms);
        }
        self.getevents(0, 0)
    }
}

/// The ring a port drives: the file engine's, the passthrough engine's, or the libaio context. One `RingDriver` runs them
/// all, so the accept stamp, the drain and the leak rules are the same code.
enum PortRing {
    File(RealUring),
    Pt(PtUring),
    Aio(AioRing),
}

macro_rules! on_ring {
    ($self:ident, $r:ident => $e:expr) => {
        match $self {
            PortRing::File($r) => $e,
            PortRing::Pt($r) => $e,
            PortRing::Aio($r) => $e,
        }
    };
}

impl UringBackend for PortRing {
    fn sq_capacity(&self) -> usize {
        on_ring!(self, r => r.sq_capacity())
    }
    fn sq_space(&mut self) -> usize {
        on_ring!(self, r => r.sq_space())
    }
    fn sq_unsubmitted(&mut self) -> usize {
        on_ring!(self, r => r.sq_unsubmitted())
    }
    fn push_rw(&mut self, fd: RawFd, buf: *mut u8, len: u32, off: u64, is_read: bool, user_data: u64) -> Result<(), ()> {
        on_ring!(self, r => r.push_rw(fd, buf, len, off, is_read, user_data))
    }
    fn push_rw_fixed(&mut self, fd: RawFd, file_fixed: bool, buf: *mut u8, len: u32, off: u64, is_read: bool, buf_index: Option<u16>, user_data: u64) -> Result<(), ()> {
        on_ring!(self, r => r.push_rw_fixed(fd, file_fixed, buf, len, off, is_read, buf_index, user_data))
    }
    fn push_fsync(&mut self, fd: RawFd, user_data: u64) -> Result<(), ()> {
        on_ring!(self, r => r.push_fsync(fd, user_data))
    }
    fn submit(&mut self) -> Result<usize, i32> {
        on_ring!(self, r => r.submit())
    }
    fn submit_and_wait(&mut self, min_complete: u32, ms: u32) -> Result<usize, i32> {
        on_ring!(self, r => r.submit_and_wait(min_complete, ms))
    }
    fn reap_cqes(&mut self, out: &mut Vec<(u64, i32)>) {
        on_ring!(self, r => r.reap_cqes(out))
    }
    fn cancel_all(&mut self) -> Result<bool, i32> {
        on_ring!(self, r => r.cancel_all())
    }
    fn enter_getevents(&mut self, min_complete: u32, ms: u32) -> Result<usize, i32> {
        on_ring!(self, r => r.enter_getevents(min_complete, ms))
    }
}

struct PendingReq {
    slot: *mut Slot,
    buf: *mut u8,
    len: u32,
    off: u64,
    is_read: bool,
}

/// Where the ring's stamp site reads the time: the monotonic clock in the engine, a fake clock in tests. A
/// zero-sized type parameter, so the engine's code path is the same `Instant::now` call as before.
pub(crate) trait StampClock {
    fn now() -> std::time::Instant;
}

/// The engine's clock: `Instant::now`.
pub(crate) struct MonoClock;
impl StampClock for MonoClock {
    #[inline(always)]
    fn now() -> std::time::Instant {
        std::time::Instant::now()
    }
}

pub(crate) struct RingDriver<B: UringBackend, C: StampClock = MonoClock> {
    pub(crate) backend: Option<B>,
    pending: std::collections::VecDeque<PendingReq>,
    /// Slots whose SQE is in the SQ and not yet seen taken by the kernel, with the SQE's push number (`sq_pushed`).
    sq_unsubmitted_slots: std::collections::VecDeque<(*mut Slot, u64)>,
    /// Every SQE ever pushed to this ring, of any kind (requests, fsync, cancel). The kernel takes the SQ in push order,
    /// so the entries it has taken are the first `sq_pushed - sq_unsubmitted()`: a request is in flight once its push
    /// number is below that, whatever fsync or cancel entries sit beside it in the SQ.
    sq_pushed: u64,
    pub(crate) kernel_inflight: Vec<*mut Slot>,
    deferred_done: Vec<(*mut Slot, i32)>,
    /// Finished requests a look could not return (its buffer was full): delivered first by the next look, in order.
    /// They are already out of `kernel_inflight` and have their result, like the completions the port keeps queued.
    held_done: std::collections::VecDeque<*mut Slot>,
    pub(crate) sticky_error: Option<u32>,
    cqe_scratch: Vec<(u64, i32)>,
    /// The completions one look finds, kept between looks so a wait allocates nothing.
    fresh_scratch: Vec<*mut Slot>,
    /// Set when the ring had to be closed while the kernel might still own request buffers.
    pub(crate) leaked: bool,
    /// Shared with the worker that owns the I/O buffers: set when this ring closed without proof of completion.
    leak: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// How long a drain keeps retrying after the ring itself reports a hard (non-retryable) error.
    pub(crate) hard_error_grace: std::time::Duration,
    /// Overall limit for one io_uring fsync (retries on ETIME/EINTR included); None waits without limit.
    pub(crate) flush_limit: Option<std::time::Duration>,
    /// Registered request buffers (address, length); the registration index is the position.
    pub(crate) regs: Vec<(usize, u32)>,
    /// The file is registered at index 0 of the file table.
    pub(crate) file_fixed: bool,
    /// SQPOLL: the kernel thread consumes the queue, so a pushed request may already be in flight.
    pub(crate) sqpoll: bool,
    /// `TestSpec::disable_slat`: no accept-time clock read, so no request carries a slat/clat split.
    pub(crate) no_accept_stamp: bool,
    _clock: std::marker::PhantomData<C>,
}

impl<B: UringBackend> RingDriver<B, MonoClock> {
    #[cfg(test)]
    pub(crate) fn with_backend(backend: B) -> Self {
        Self::new(Some(backend))
    }
}

impl<B: UringBackend, C: StampClock> RingDriver<B, C> {
    /// A driver whose stamp site reads clock `C` (tests drive the accept stamp with a fake clock).
    #[cfg(test)]
    pub(crate) fn with_backend_clocked(backend: B) -> Self {
        Self::new(Some(backend))
    }

    fn new(backend: Option<B>) -> Self {
        Self {
            backend,
            pending: std::collections::VecDeque::new(),
            sq_unsubmitted_slots: std::collections::VecDeque::new(),
            sq_pushed: 0,
            kernel_inflight: Vec::new(),
            deferred_done: Vec::new(),
            held_done: std::collections::VecDeque::new(),
            sticky_error: None,
            cqe_scratch: Vec::with_capacity(64),
            fresh_scratch: Vec::with_capacity(64),
            leaked: false,
            leak: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            hard_error_grace: std::time::Duration::from_secs(5),
            flush_limit: flush_limit_for(None),
            regs: Vec::new(),
            file_fixed: false,
            sqpoll: false,
            no_accept_stamp: false,
            _clock: std::marker::PhantomData,
        }
    }

    /// The registration index of the buffer that holds `addr..addr+len`: (index, offset in that buffer).
    fn locate(&self, addr: usize, len: u32) -> Option<(u16, u32)> {
        self.regs.iter().enumerate().find_map(|(i, &(a, l))| {
            let end = a.checked_add(l as usize)?;
            (addr >= a && addr.checked_add(len as usize)? <= end).then(|| (i as u16, (addr - a) as u32))
        })
    }

    #[cfg(test)]
    pub(crate) fn kernel_inflight_len(&self) -> usize {
        self.kernel_inflight.len()
    }

    pub(crate) fn queue_rw(&mut self, s: &mut Slot, off: u64, is_read: bool) -> Result<(), u32> {
        if let Some(code) = self.sticky_error {
            return Err(code);
        }
        self.pending.push_back(PendingReq {
            slot: s as *mut Slot,
            buf: s.buf,
            len: s.len,
            off,
            is_read,
        });
        Ok(())
    }

    fn remove_inflight(&mut self, sp: *mut Slot) {
        if let Some(pos) = self.kernel_inflight.iter().position(|&p| p == sp) {
            self.kernel_inflight.swap_remove(pos);
        } else if let Some(pos) = self.sq_unsubmitted_slots.iter().position(|&(p, _)| p == sp) {
            // Completed before any reconcile saw the kernel take it: never leave it listed as queued, or a later
            // reconcile would move a reused slot into flight and the drain would wait for a completion already seen.
            self.sq_unsubmitted_slots.remove(pos);
        }
    }

    fn drain_cqe_scratch(&mut self, out: &mut Vec<*mut Slot>) {
        let mut scratch = std::mem::take(&mut self.cqe_scratch);
        for (ud, res) in scratch.drain(..) {
            if ud == FSYNC_USER_DATA || ud == CANCEL_USER_DATA || ud == 0 {
                continue;
            }
            let sp = ud as *mut Slot;
            self.remove_inflight(sp);
            unsafe { (*sp).res = res; }
            out.push(sp);
        }
        self.cqe_scratch = scratch;
    }

    fn reap_into(&mut self, out: &mut Vec<*mut Slot>) -> usize {
        let before = out.len();
        // Entries the kernel took outside a submit-only enter (a blocking wait's enter, the SQPOLL thread) move into
        // flight first, unstamped: their accept time is unknown, so they report no slat/clat split (timing contract).
        self.reconcile_sq_with(false);
        if let Some(ref mut b) = self.backend {
            self.cqe_scratch.clear();
            b.reap_cqes(&mut self.cqe_scratch);
        }
        self.drain_cqe_scratch(out);
        out.len() - before
    }

    fn reconcile_sq(&mut self) {
        // Under SQPOLL the kernel thread takes entries on its own schedule (even while they are pushed): the return of a
        // submit call is not their accept time, so they carry no stamp and report no split.
        self.reconcile_sq_with(!self.sqpoll && !self.no_accept_stamp);
    }

    /// Moves the entries the kernel has taken from the SQ into flight. `stamp`: right after a submit-only enter, the
    /// return time is their accept stamp; anywhere else (after a blocking wait, or seen later under SQPOLL) it is not.
    fn reconcile_sq_with(&mut self, stamp: bool) {
        // Entries the kernel has taken, counted over every kind of SQE: an fsync or cancel entry still in the SQ is in
        // `sq_unsubmitted()` too, so counting only request slots would leave taken requests listed as never submitted.
        let taken = match self.backend.as_mut() {
            Some(b) => self.sq_pushed.saturating_sub(b.sq_unsubmitted() as u64),
            None => return,
        };
        let consumed = self.sq_unsubmitted_slots.iter().take_while(|(_, n)| *n < taken).count();
        // One clock read for the whole batch, taken after the enter call returned: the kernel has accepted these.
        let accepted = (stamp && consumed > 0).then(C::now);
        for _ in 0..consumed {
            if let Some((sp, _)) = self.sq_unsubmitted_slots.pop_front() {
                // SAFETY: a queued slot is alive until its completion is reaped (the owner keeps it boxed).
                unsafe { (*sp).issued = accepted };
                self.kernel_inflight.push(sp);
            }
        }
    }

    /// Records one request SQE just pushed to the ring for `sp`.
    pub(crate) fn note_pushed_slot(&mut self, sp: *mut Slot) {
        self.sq_unsubmitted_slots.push_back((sp, self.sq_pushed));
        self.sq_pushed += 1;
    }

    /// Completion of every in-flight request could not be proven: whoever owns the I/O buffers must leak them.
    fn mark_leaked(&mut self) {
        self.leaked = true;
        self.leak.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Handle the buffer owner keeps: true once this ring was closed without proof that every request completed.
    pub(crate) fn leak_flag(&self) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        self.leak.clone()
    }

    fn drain_and_fail(&mut self, errno: i32, out: &mut Vec<*mut Slot>) {
        let code = errno.max(1);
        self.sticky_error.get_or_insert(code as u32);
        // Reap any already completed CQEs first.
        self.reap_into(out);
        // N6: slots whose CQE an fsync wait already consumed are done; deliver them (with their real result) and
        // take them out of kernel_inflight, or the loop below would wait for a completion that was already seen.
        for (sp, res) in std::mem::take(&mut self.deferred_done) {
            self.remove_inflight(sp);
            unsafe { (*sp).res = res; }
            out.push(sp);
        }
        // SQPOLL: the kernel thread may take queued entries at any moment, so wait (bounded) until it has taken what we
        // pushed; then those entries are in flight and the drain below waits for them like any other request.
        if self.sqpoll {
            let t0 = std::time::Instant::now();
            while !self.sq_unsubmitted_slots.is_empty() && t0.elapsed() < std::time::Duration::from_secs(1) {
                self.reconcile_sq();
                if !self.sq_unsubmitted_slots.is_empty() {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
            }
        }
        // Drain kernel-in-flight operations so kernel DMA finishes before buffers can drop.
        if !self.kernel_inflight.is_empty() {
            if self.sq_unsubmitted_slots.is_empty() {
                if let Some(ref mut b) = self.backend {
                    if let Ok(true) = b.cancel_all() {
                        self.sq_pushed += 1;
                    }
                }
            }
            // F1: never hand a slot back without its CQE. The kernel (or the device, by DMA) may still own the
            // request buffer, so keep waiting for as long as the ring itself still answers. Unsubmitted SQEs
            // stay unsubmitted (no enter call here carries to_submit > 0) and never run once the ring closes.
            let mut hard_since: Option<std::time::Instant> = None;
            while !self.kernel_inflight.is_empty() {
                let res = match self.backend.as_mut() {
                    Some(b) => b.enter_getevents(1, 10),
                    None => {
                        self.mark_leaked();
                        break;
                    }
                };
                let got = self.reap_into(out);
                if self.kernel_inflight.is_empty() {
                    break;
                }
                if got > 0 {
                    hard_since = None;
                    continue;
                }
                match res {
                    Ok(_) | Err(libc::ETIME) | Err(libc::EINTR) | Err(libc::EAGAIN) | Err(libc::EBUSY) => {
                        hard_since = None;
                        if !self.sq_unsubmitted_slots.is_empty() {
                            std::thread::sleep(std::time::Duration::from_millis(1));
                        }
                    }
                    Err(_) => {
                        // The ring can no longer be waited on. CQEs may still appear in the shared CQ, so keep
                        // reaping for a grace period; after that completion cannot be proven.
                        let t0 = *hard_since.get_or_insert_with(std::time::Instant::now);
                        if t0.elapsed() >= self.hard_error_grace {
                            self.mark_leaked();
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(1));
                    }
                }
            }
        }
        // Drop the ring before delivering error completions so unsubmitted SQEs can never execute.
        self.backend = None;
        let deferred = std::mem::take(&mut self.deferred_done);
        for (sp, res) in deferred {
            self.remove_inflight(sp);
            unsafe { (*sp).res = res; }
            out.push(sp);
        }
        for sp in self.kernel_inflight.drain(..) {
            unsafe { (*sp).res = -code; }
            out.push(sp);
        }
        while let Some((sp, _)) = self.sq_unsubmitted_slots.pop_front() {
            unsafe { (*sp).res = -code; }
            out.push(sp);
        }
        while let Some(req) = self.pending.pop_front() {
            unsafe { (*req.slot).res = -code; }
            out.push(req.slot);
        }
    }

    /// Move held completions into `out`, up to `cap` in all (`out` is not cleared here).
    fn take_held(&mut self, cap: usize, out: &mut Vec<*mut Slot>) {
        while out.len() < cap {
            match self.held_done.pop_front() {
                Some(sp) => out.push(sp),
                None => break,
            }
        }
    }

    /// One look, as GetQueuedCompletionStatusEx does with a buffer of `max_events` entries (at least 1): at most that
    /// many completions come back. Held completions go first; a finished request past the cap waits in `held_done`
    /// for the next look. With completions already in hand the look does not block (the submit still runs).
    #[allow(dead_code)] // no caller in the tree yet
    pub(crate) fn wait_with_fd(&mut self, fd: RawFd, max_events: usize, out: &mut Vec<*mut Slot>, ms: u32) {
        self.wait_with_fd_min(fd, max_events, 1, out, ms);
    }

    /// `wait_with_fd` that blocks for at least `min_complete` completions (io_uring's min_complete on the timed wait), up
    /// to the time limit; the caller clamps it to the requests in flight.
    pub(crate) fn wait_with_fd_min(&mut self, fd: RawFd, max_events: usize, min_complete: u32, out: &mut Vec<*mut Slot>, ms: u32) {
        let cap = max_events.max(1);
        out.clear();
        self.take_held(cap, out);
        let ms = if out.is_empty() { ms } else { 0 };
        let mut fresh = std::mem::take(&mut self.fresh_scratch);
        self.wait_fresh_fd(fd, &mut fresh, ms, min_complete.max(1));
        for sp in fresh.drain(..) {
            if out.len() < cap {
                out.push(sp);
            } else {
                self.held_done.push_back(sp);
            }
        }
        self.fresh_scratch = fresh;
    }

    /// The look itself: every completion it finds, unbounded (the cap is applied by `wait_with_fd`).
    fn wait_fresh_fd(&mut self, fd: RawFd, out: &mut Vec<*mut Slot>, ms: u32, min_complete: u32) {
        out.clear();
        // Deliver any completions reaped during a prior IORING_OP_FSYNC first.
        if !self.deferred_done.is_empty() {
            let deferred = std::mem::take(&mut self.deferred_done);
            for (sp, res) in deferred {
                self.remove_inflight(sp);
                unsafe { (*sp).res = res; }
                out.push(sp);
            }
        }
        if let Some(code) = self.sticky_error {
            if self.backend.is_none() || !self.pending.is_empty() || !self.kernel_inflight.is_empty() {
                self.drain_and_fail(code as i32, out);
            }
            return;
        }
        if self.backend.is_none() {
            return;
        }
        // Non-blocking lookaside poll: reap ready CQEs with zero syscalls; keep batching pending SQEs
        // until ms > 0 unless nothing is currently in flight in the kernel.
        if ms == 0 {
            self.reap_into(out);
            if out.is_empty() && !self.kernel_inflight.is_empty() {
                // DEFER_TASKRUN completions only become visible when the task enters the kernel: run the pending
                // task work now (to_submit = 0, no wait), then look again.
                if let Some(ref mut b) = self.backend {
                    let _ = b.enter_getevents(0, 0);
                }
                self.reap_into(out);
            }
            // Nothing queued: just report what was reaped. Otherwise fall through and submit the queued requests
            // on this pass instead of holding them in user space until a blocking wait.
            if self.pending.is_empty() && self.sq_unsubmitted_slots.is_empty() {
                return;
            }
        }
        // Push pending requests into SQ, flushing only when SQ fills up.
        while let Some(req) = self.pending.front() {
            let space = self.backend.as_mut().map_or(0, |b| b.sq_space());
            if space == 0 {
                let res = self.backend.as_mut().unwrap().submit();
                self.reconcile_sq();
                match res {
                    Ok(_) | Err(libc::EINTR) => {}
                    Err(libc::EBUSY) | Err(libc::EAGAIN) => {
                        let got = self.reap_into(out);
                        if got == 0 && self.backend.as_mut().map_or(0, |b| b.sq_space()) == 0 {
                            self.drain_and_fail(libc::EBUSY, out);
                            return;
                        }
                    }
                    Err(code) => {
                        self.drain_and_fail(code, out);
                        return;
                    }
                }
                continue;
            }
            let (r_buf, r_len, r_off, r_read, r_slot) = (req.buf, req.len, req.off, req.is_read, req.slot);
            let buf_index = if self.regs.is_empty() {
                None
            } else {
                match self.locate(r_buf as usize, r_len) {
                    Some((i, _)) => Some(i),
                    None => {
                        // A buffer outside the registration would be an unregistered address: refuse, never guess.
                        self.drain_and_fail(libc::EFAULT, out);
                        return;
                    }
                }
            };
            let (file_fixed, fd) = (self.file_fixed, fd);
            let push_ok = self.backend.as_mut().unwrap().push_rw_fixed(fd, file_fixed, r_buf, r_len, r_off, r_read, buf_index, r_slot as u64);
            if push_ok.is_ok() {
                let req = self.pending.pop_front().unwrap();
                self.note_pushed_slot(req.slot);
            } else {
                self.drain_and_fail(libc::ENOSPC, out);
                return;
            }
        }
        // Submit first, then wait. The submit-only enter is where the kernel accepts the queued SQEs; the accept stamp
        // follows it, so the blocking wait below is never inside slat. The wait is a
        // separate enter, which is one more syscall than a combined submit-and-wait.
        let need_submit = !self.sq_unsubmitted_slots.is_empty();
        let need_wait = ms > 0 && (need_submit || !self.kernel_inflight.is_empty());
        if need_submit {
            let res = self.backend.as_mut().unwrap().submit();
            self.reconcile_sq();
            match res {
                Ok(_) | Err(libc::EINTR) => {}
                Err(libc::EBUSY) | Err(libc::EAGAIN) => {
                    let got = self.reap_into(out);
                    if got == 0 && out.is_empty() {
                        self.drain_and_fail(libc::EBUSY, out);
                        return;
                    }
                }
                Err(code) => {
                    self.drain_and_fail(code, out);
                    return;
                }
            }
            self.reap_into(out);
        }
        // reap_min: completions already reaped count toward it; wait only for the rest, and never for more than are in flight.
        let short = (min_complete.max(1) as usize).saturating_sub(out.len()).min(self.kernel_inflight.len() + self.sq_unsubmitted_slots.len());
        if need_wait && short > 0 {
            let res = self.backend.as_mut().unwrap().submit_and_wait(short as u32, ms);
            match res {
                Ok(_) | Err(libc::ETIME) | Err(libc::EINTR) | Err(libc::EBUSY) | Err(libc::EAGAIN) => {
                    self.reap_into(out);
                }
                Err(code) => {
                    self.drain_and_fail(code, out);
                }
            }
        } else if !need_submit {
            self.reap_into(out);
        }
    }

    pub(crate) fn flush_uring(&mut self, fd: RawFd) -> Result<(), u32> {
        if let Some(code) = self.sticky_error {
            return Err(code);
        }
        let Some(ref mut b) = self.backend else {
            return Err(libc::ENOSYS as u32);
        };
        if b.sq_space() == 0 {
            let res = b.submit();
            self.reconcile_sq();
            if let Err(code) = res {
                if code != libc::EINTR {
                    self.sticky_error = Some(code.max(1) as u32);
                    return Err(code.max(1) as u32);
                }
            }
        }
        if self.backend.as_mut().unwrap().push_fsync(fd, FSYNC_USER_DATA).is_err() {
            self.sticky_error = Some(libc::ENOSPC as u32);
            return Err(libc::ENOSPC as u32);
        }
        self.sq_pushed += 1;
        // Submit-only enter first: the kernel accepts the queued writes and the fsync here, and the accept stamp follows
        // it, so the blocking wait in the loop below is never inside slat.
        let accepted = self.backend.as_mut().unwrap().submit();
        self.reconcile_sq();
        if let Err(code) = accepted {
            // EINTR and ETIME are retried by the loop below, the same as its own waits; the SQEs stay queued for that retry.
            if code != libc::EINTR && code != libc::ETIME {
                let c = code.max(1) as u32;
                self.sticky_error = Some(c);
                return Err(c);
            }
        }
        // No deadline when the limit is off, or when it is too large to add to the clock (checked, so no panic).
        let flush_deadline = self.flush_limit.and_then(|d| std::time::Instant::now().checked_add(d));
        loop {
            if flush_deadline.is_some_and(|dl| std::time::Instant::now() >= dl) {
                // The fsync has no buffer, so closing the ring later is safe; the run cannot trust the flush.
                self.sticky_error = Some(libc::ETIMEDOUT as u32);
                return Err(libc::ETIMEDOUT as u32);
            }
            let res = self.backend.as_mut().unwrap().submit_and_wait(1, 5000);
            // Entries this wait's enter took were accepted at an unknown point inside the wait: no stamp (timing contract).
            self.reconcile_sq_with(false);
            let mut fsync_done: Option<i32> = None;
            {
                let mut scratch = std::mem::take(&mut self.cqe_scratch);
                scratch.clear();
                if let Some(ref mut b) = self.backend {
                    b.reap_cqes(&mut scratch);
                }
                for (ud, r) in scratch.drain(..) {
                    if ud == FSYNC_USER_DATA {
                        fsync_done = Some(r);
                    } else if ud != CANCEL_USER_DATA && ud != 0 {
                        let sp = ud as *mut Slot;
                        self.deferred_done.push((sp, r));
                    }
                }
                self.cqe_scratch = scratch;
            }
            if let Some(r) = fsync_done {
                return if r < 0 {
                    let code = (-r).max(1) as u32;
                    self.sticky_error = Some(code);
                    Err(code)
                } else {
                    Ok(())
                };
            }
            match res {
                Ok(_) | Err(libc::ETIME) | Err(libc::EINTR) => continue,
                Err(code) => {
                    let c = code.max(1) as u32;
                    self.sticky_error = Some(c);
                    return Err(c);
                }
            }
        }
    }

    fn shutdown(&mut self) {
        if self.backend.is_some() && !self.kernel_inflight.is_empty() {
            let mut sink = Vec::new();
            self.drain_and_fail(libc::ECANCELED, &mut sink);
        }
        self.backend = None;
    }
}

/// Builds the passthrough ring for a queue depth; `None` = it could not be made. Swappable in tests.
pub(crate) type PtRingBuilder = fn(usize) -> Option<super::nvme_passthrough::linux::PtRing>;

/// A port's passthrough setup: the target it addresses and how its ring is built.
#[derive(Clone, Copy)]
pub(crate) struct PtSetup {
    pub(crate) target: super::nvme_passthrough::PtTarget,
    pub(crate) build: PtRingBuilder,
}

struct PortState {
    uring_available: bool,
    /// The submission interface this port's queue uses (see `PortKind`).
    kind: PortKind,
    mode: RingSetupMode,
    driver: RingDriver<PortRing>,
    fallback_done: Vec<*mut Slot>,
    /// The polling setup asked for (`configure_io`); every ring this port builds uses it.
    poll: PollMode,
    /// Registered request buffers and whether the file is registered; applied to every ring this port builds.
    regs: Vec<(usize, u32)>,
    file_reg: bool,
    /// Set for a passthrough port: requests become NVMe commands on `Port::file` (the `/dev/ngXnY` device). Such a port
    /// never falls back to pread/pwrite: a ring that cannot be built fails its requests.
    pt: Option<PtSetup>,
    /// Test builds: every ring this port builds fails.
    #[cfg(test)]
    refuse_ring: bool,
}

#[cfg(test)]
thread_local! {
    /// Test builds: ports opened on this thread cannot build a ring, although the probe said one can be had.
    pub(super) static REFUSE_RING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Builds a ring with the port's polling setup and registrations applied. A registration the kernel refuses fails the
/// build with its reason (the memory limit is the usual cause); the caller decides what that means.
fn make_ring(st: &PortState, fd: RawFd, qd: usize) -> Result<(RealUring, RingSetupMode), String> {
    #[cfg(test)]
    if st.refuse_ring {
        return Err("refused by the test".into());
    }
    let (ring, mode) = build_io_uring_poll(qd, st.poll).ok_or_else(|| match st.poll {
        PollMode::Iopoll => "io_uring refused a polled (IOPOLL) ring here: the kernel or this file system does not support it".to_string(),
        PollMode::Sqpoll => "io_uring refused a kernel-polled (SQPOLL) ring here: the kernel does not allow it for this user".to_string(),
        _ => "io_uring could not create its ring".to_string(),
    })?;
    let real = RealUring::new(ring);
    if !st.regs.is_empty() {
        let iov: Vec<libc::iovec> = st.regs.iter().map(|&(a, l)| libc::iovec { iov_base: a as *mut libc::c_void, iov_len: l as usize }).collect();
        // SAFETY: each iovec names a buffer the worker owns until the port is gone (the worker registers only its own
        // buffers and drops the port before them).
        unsafe { real.ring.submitter().register_buffers(&iov) }.map_err(|e| format!("io_uring refused the buffer registration ({e}); raise the locked-memory limit (ulimit -l) or turn registration off"))?;
    }
    if st.file_reg {
        real.ring.submitter().register_files(&[fd]).map_err(|e| format!("io_uring refused the file registration ({e})"))?;
    }
    Ok((real, mode))
}

pub struct Port {
    pub file: File,
    /// Same flag as the driver's (kept here so `drop` can raise it without borrowing the state).
    leak: std::sync::Arc<std::sync::atomic::AtomicBool>,
    state: std::cell::RefCell<PortState>,
    /// Passthrough port: the verified block device, held open for the port's life so the identity check stays bound.
    _gate: Option<File>,
}
unsafe impl Send for Port {}
impl Port {
    /// `TestSpec::disable_slat`: false skips the accept-time clock read, so requests carry no slat/clat split.
    pub fn set_accept_stamp(&self, on: bool) {
        self.state.borrow_mut().driver.no_accept_stamp = !on;
    }
}

impl Drop for Port {
    fn drop(&mut self) {
        // Ensure ring cancels/drains and closes before self.file is closed.
        if let Ok(mut st) = self.state.try_borrow_mut() {
            st.driver.shutdown();
        } else {
            // the ring state is borrowed, so it cannot be drained: its buffers must be treated as still in use.
            self.leak.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }
}

impl Port {
    /// The leak handle of this port's ring (N3). The worker that owns the I/O buffers checks it after the port is
    /// gone and leaks the buffers instead of freeing memory the kernel may still own.
    pub fn leak_flag(&self) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        self.leak.clone()
    }
}

/// The completion batch one wait may take (`max`) and the fewest it must wait for (`min`, io_uring's min_complete).
pub struct Entries(usize, u32);
impl Entries {
    pub fn new(n: usize) -> Entries {
        Entries(n.max(1), 1)
    }
    /// The fewest completions a wait returns before it returns (clamped by the caller to the requests in flight). The
    /// batch is a usize; the wait's count is a u32, so a batch above u32::MAX waits for u32::MAX (it can never be reached).
    pub fn set_min(&mut self, min: u32) {
        self.1 = min.clamp(1, u32::try_from(self.0).unwrap_or(u32::MAX));
    }
}

fn new_port(file: File) -> Port {
    let uring_available = probe_io_uring_available();
    let driver = RingDriver::new(None);
    Port {
        file,
        leak: driver.leak_flag(),
        state: std::cell::RefCell::new(PortState {
            uring_available,
            kind: PortKind::Uring,
            mode: if uring_available { RingSetupMode::Basic } else { RingSetupMode::Fallback },
            driver,
            fallback_done: Vec::new(),
            poll: PollMode::None,
            regs: Vec::new(),
            file_reg: false,
            pt: None,
            #[cfg(test)]
            refuse_ring: REFUSE_RING.with(std::cell::Cell::get),
        }),
        _gate: None,
    }
}

/// A passthrough port on an open character device `ng` (the gate, if any, is the verified block device kept open). The
/// ring is built on the worker thread at its first wait, as for the file engine.
pub(crate) fn new_passthrough_port(ng: File, gate: Option<File>, setup: PtSetup) -> Port {
    let driver = RingDriver::new(None);
    Port {
        file: ng,
        leak: driver.leak_flag(),
        state: std::cell::RefCell::new(PortState { uring_available: true, kind: PortKind::Uring, mode: RingSetupMode::Basic, driver, fallback_done: Vec::new(), pt: Some(setup), poll: PollMode::None, regs: Vec::new(), file_reg: false, #[cfg(test)] refuse_ring: false }),
        _gate: gate,
    }
}

/// Opens a passthrough worker port on raw disk `disk_number`: the raw gate and the namespace binding of
/// `nvme_passthrough::linux::open_passthrough`, then the port. `write` is whether the row writes.
pub fn open_physical_passthrough(disk_number: u32, write: bool, expect_serial: &str, target: &super::nvme_passthrough::PtTarget) -> std::io::Result<Port> {
    let (gate, ng) = super::nvme_passthrough::linux::open_passthrough(disk_number, expect_serial, target, write).map_err(std::io::Error::other)?;
    Ok(new_passthrough_port(ng, Some(gate), PtSetup { target: *target, build: super::nvme_passthrough::linux::build_ring }))
}

pub fn open_async(path: &Path, write: bool, unbuffered: bool, write_through: bool, expect: FileIdent) -> std::io::Result<Port> {
    open_async_as(path, if write { 0xC000_0000 } else { 0x8000_0000 }, true, unbuffered, write_through, expect)
}

/// The advice a random-access hint maps to: Windows' FILE_FLAG_RANDOM_ACCESS becomes POSIX_FADV_RANDOM. No hint (DiskSpd's
/// mode) sends no advice, so the kernel keeps its default readahead.
pub fn random_access_advice(random_hint: bool) -> Option<libc::c_int> {
    random_hint.then_some(libc::POSIX_FADV_RANDOM)
}

/// One advice call on an open file; returns the error number, or 0. The open path passes `real_fadvise`; a test passes a
/// stand-in that refuses the advice.
type Advise<'a> = &'a dyn Fn(&File, libc::c_int) -> libc::c_int;

fn real_fadvise(file: &File, advice: libc::c_int) -> libc::c_int {
    // SAFETY: the fd is open and owned by `file` for the call; offset and length 0 mean the whole file.
    unsafe { libc::posix_fadvise(file.as_raw_fd(), 0, 0, advice) }
}

/// Applies `random_access_advice` to an open file through `advise`. A kernel that refuses the advice fails the open, with its reason.
fn apply_open_hint(file: &File, random_hint: bool, advise: Advise<'_>) -> std::io::Result<()> {
    if let Some(advice) = random_access_advice(random_hint) {
        let rc = advise(file, advice);
        if rc != 0 {
            return Err(std::io::Error::from_raw_os_error(rc));
        }
    }
    Ok(())
}

pub fn open_async_as(path: &Path, access: u32, random_hint: bool, unbuffered: bool, write_through: bool, expect: FileIdent) -> std::io::Result<Port> {
    open_async_advised(path, access, random_hint, unbuffered, write_through, expect, &real_fadvise)
}

/// `open_async_as` with the advice call passed in, so a test can open with a kernel that refuses the hint.
pub fn open_async_advised(path: &Path, access: u32, random_hint: bool, unbuffered: bool, write_through: bool, expect: FileIdent, advise: Advise<'_>) -> std::io::Result<Port> {
    let mut flags = 0i32;
    if unbuffered {
        flags |= libc::O_DIRECT;
    }
    if write_through {
        flags |= libc::O_DSYNC;
    }
    let write = access & 0x4000_0000 != 0;
    let file = OpenOptions::new().read(access & 0x8000_0000 != 0).write(write).custom_flags(flags | libc::O_NOFOLLOW).open(path)?;
    check_ident_fd(file.as_raw_fd(), expect)?;
    apply_open_hint(&file, random_hint, advise)?;
    Ok(new_port(file))
}

/// Opens a worker's port for `Engine::Libaio`: the same open as `open_async_as`, with the port's queue on a kernel AIO
/// context (built by `configure_io`, with the queue depth). Only unbuffered files: io_knobs refuses the rest first, and
/// this refuses them again so the port never runs a buffered request inside its submit call.
pub fn open_libaio_as(path: &Path, access: u32, random_hint: bool, unbuffered: bool, write_through: bool, expect: FileIdent) -> std::io::Result<Port> {
    if !unbuffered {
        return Err(std::io::Error::from_raw_os_error(libc::EINVAL));
    }
    let port = open_async_as(path, access, random_hint, unbuffered, write_through, expect)?;
    {
        let mut st = port.state.borrow_mut();
        st.kind = PortKind::Libaio;
        st.uring_available = true;
        st.mode = RingSetupMode::Libaio;
    }
    Ok(port)
}

/// One preadv2 (`is_read`) or pwritev2 call on `len` bytes at `buf`, through the raw syscall (libc exports the RWF_ flags
/// but not the wrapper). The kernel checks the flags: an unknown one returns EOPNOTSUPP.
fn rwf_call(f: &File, buf: *mut u8, len: usize, off: u64, is_read: bool, flags: i32) -> std::io::Result<usize> {
    let iov = libc::iovec { iov_base: buf.cast(), iov_len: len };
    // The position is passed as the kernel's pos_l/pos_h pair: on 64-bit the whole offset is pos_l; on 32-bit it is split.
    let (lo, hi) = if std::mem::size_of::<libc::c_long>() == 8 { (off as libc::c_long, 0) } else { (off as u32 as libc::c_long, (off >> 32) as libc::c_long) };
    let nr = if is_read { libc::SYS_preadv2 } else { libc::SYS_pwritev2 };
    // SAFETY: `iov` names `len` bytes at `buf`, which the caller owns for the call; `f` is open for the call, so its fd is
    // valid; the kernel reads or writes only the iovec's bytes. A zero `len` is never dereferenced.
    loop {
        // SAFETY: the caller retains the buffer and descriptor for this synchronous request.
        let r = unsafe { libc::syscall(nr, f.as_raw_fd() as libc::c_long, &iov as *const libc::iovec, 1 as libc::c_long, lo, hi, flags as libc::c_long) };
        if r >= 0 { return Ok(r as usize); }
        let err = std::io::Error::last_os_error();
        if err.kind() != std::io::ErrorKind::Interrupted { return Err(err); }
    }
}

/// Reads `buf.len()` bytes at `off`: plain pread when `rwf` is None, preadv2 with those RWF flags when it is Some.
pub fn read_at_rwf(f: &File, buf: &mut [u8], off: u64, rwf: Option<i32>) -> std::io::Result<usize> {
    match rwf {
        None => f.read_at(buf, off),
        Some(flags) => rwf_call(f, buf.as_mut_ptr(), buf.len(), off, true, flags),
    }
}

/// Writes `buf` at `off`: plain pwrite when `rwf` is None, pwritev2 with those RWF flags when it is Some.
pub fn write_at_rwf(f: &File, buf: &[u8], off: u64, rwf: Option<i32>) -> std::io::Result<usize> {
    match rwf {
        None => f.write_at(buf, off),
        // The kernel only reads from a write's buffer; the cast gives the iovec its `*mut` type.
        Some(flags) => rwf_call(f, buf.as_ptr() as *mut u8, buf.len(), off, false, flags),
    }
}

/// Asks the kernel whether it accepts `flags` on this file, before any request is made: one 4 KiB read at offset 0 into an
/// aligned buffer (so an O_DIRECT file probes too), with the data thrown away. A read is needed: on Linux 6.8 a zero-length
/// preadv2 accepted an unknown flag, while a real read returns EOPNOTSUPP. A read-only probe, so it is safe on a file MapIO
/// did not create.
pub fn rwf_probe(f: &File, flags: i32) -> std::io::Result<()> {
    let layout = std::alloc::Layout::from_size_align(4096, 4096).map_err(std::io::Error::other)?;
    // SAFETY: the layout is non-zero; the pointer is checked before use and freed below with the same layout.
    let p = unsafe { std::alloc::alloc(layout) };
    if p.is_null() {
        return Err(std::io::Error::from(std::io::ErrorKind::OutOfMemory));
    }
    let r = rwf_call(f, p, 4096, 0, true, flags);
    // SAFETY: the read is synchronous: it returned, so the kernel no longer uses the buffer.
    unsafe { std::alloc::dealloc(p, layout) };
    r.map(|_| ())
}

pub fn open_sync(path: &Path, write: bool, unbuffered: bool, write_through: bool, expect: FileIdent) -> std::io::Result<File> {
    open_sync_as(path, if write { 0xC000_0000 } else { 0x8000_0000 }, true, unbuffered, write_through, expect)
}

pub fn open_sync_as(path: &Path, access: u32, random_hint: bool, unbuffered: bool, write_through: bool, expect: FileIdent) -> std::io::Result<File> {
    open_sync_advised(path, access, random_hint, unbuffered, write_through, expect, &real_fadvise)
}

/// `open_sync_as` with the advice call passed in, so a test can open with a kernel that refuses the hint.
pub fn open_sync_advised(path: &Path, access: u32, random_hint: bool, unbuffered: bool, write_through: bool, expect: FileIdent, advise: Advise<'_>) -> std::io::Result<File> {
    let mut flags = 0i32;
    if unbuffered {
        flags |= libc::O_DIRECT;
    }
    if write_through {
        flags |= libc::O_DSYNC;
    }
    let write = access & 0x4000_0000 != 0;
    let f = OpenOptions::new().read(access & 0x8000_0000 != 0).write(write).custom_flags(flags | libc::O_NOFOLLOW).open(path)?;
    check_ident_fd(f.as_raw_fd(), expect)?;
    apply_open_hint(&f, random_hint, advise)?;
    Ok(f)
}

pub unsafe fn submit_at(p: &Port, s: &mut Slot, off: u64, is_read: bool, stamp: Option<std::time::Instant>) -> Result<(), u32> {
    s.start = stamp.unwrap_or_else(std::time::Instant::now);
    s.issued = None;
    s.is_read = is_read;
    s.off = off;
    s.res = 0;
    s.dev_status = 0;
    let mut st = p.state.borrow_mut();
    if let Some(pt) = st.pt {
        // A passthrough request must be whole blocks of the namespace and fit one command; refused, never truncated.
        let t = pt.target;
        if super::nvme_passthrough::request_at(t.nsid, off, s.len, t.block_bytes).is_err() || s.len > t.max_transfer {
            return Err(libc::EINVAL as u32);
        }
        return st.driver.queue_rw(s, off, is_read);
    }
    if st.uring_available {
        st.driver.queue_rw(s, off, is_read)
    } else {
        if let Some(code) = st.driver.sticky_error {
            return Err(code);
        }
        let slice = std::slice::from_raw_parts_mut(s.buf, s.len as usize);
        // No ring: the pread/pwrite below blocks until the device answers. The kernel takes the request when the call
        // starts, so that is the accept stamp; the wait inside the call is device time (clat), not submit time.
        if !st.driver.no_accept_stamp {
            s.issued = Some(std::time::Instant::now());
        }
        let res = if is_read { p.file.read_at(slice, off) } else { p.file.write_at(slice, off) };
        match res {
            Ok(n) => {
                s.res = n as i32;
                st.fallback_done.push(s as *mut Slot);
                Ok(())
            }
            Err(e) => Err(e.raw_os_error().unwrap_or(libc::EIO) as u32),
        }
    }
}

pub unsafe fn submit(p: &Port, s: &mut Slot, off: u64, is_read: bool) -> Result<(), u32> {
    submit_at(p, s, off, is_read, None)
}

pub fn wait_with(p: &Port, e: &mut Entries, out: &mut Vec<*mut Slot>, ms: u32) {
    out.clear();
    let mut st = p.state.borrow_mut();
    if !st.uring_available && st.driver.backend.is_none() {
        let s = &mut *st;
        s.driver.held_done.extend(s.fallback_done.drain(..));
        s.driver.take_held(e.0.max(1), out);
        return;
    }
    // Lazily create the io_uring ring on the worker thread so SINGLE_ISSUER|DEFER_TASKRUN binds
    // to the worker and the ring depth matches the queued batch (the queue depth, of any size the user sets).
    if st.driver.backend.is_none() && st.driver.sticky_error.is_none() {
        // A zero-wait look with nothing queued builds nothing. With requests queued it must build the ring now: a spin
        // loop (poll = spin) only ever waits with zero, so a ring built only on a blocking wait would never submit them.
        if ms == 0 && st.driver.pending.is_empty() {
            return;
        }
        let qd_hint = st.driver.pending.len().max(e.0).max(1);
        if st.kind == PortKind::Libaio {
            // A libaio context never falls back to io_uring or pread: one that cannot be built fails the port's requests.
            match AioRing::new(qd_hint) {
                Ok(ring) => {
                    st.mode = RingSetupMode::Libaio;
                    st.driver.backend = Some(PortRing::Aio(ring));
                }
                Err(_) => st.driver.sticky_error = Some(libc::EAGAIN as u32),
            }
        } else if let Some(pt) = st.pt {
            // Passthrough never falls back to pread/pwrite: without its ring every queued request fails, with the reason.
            match (pt.build)(qd_hint) {
                Some(ring) => st.driver.backend = Some(PortRing::Pt(PtUring::new(ring, pt.target))),
                None => st.driver.sticky_error = Some(libc::EOPNOTSUPP as u32),
            }
        } else {
            let fd = p.file.as_raw_fd();
            match make_ring(&st, fd, qd_hint) {
                Ok((ring, mode)) => install(&mut st, ring, mode),
                // A polled or registered port never falls back to pread: the run is refused with the reason at configure,
                // and a ring that could not be rebuilt here fails its requests rather than running them unpolled.
                Err(_) if st.poll != PollMode::None || !st.regs.is_empty() => {
                    st.driver.sticky_error = Some(libc::ENOTSUP as u32);
                }
                Err(_) => {
                    st.uring_available = false;
                    st.mode = RingSetupMode::Fallback;
                    while let Some(req) = st.driver.pending.pop_front() {
                        let slice = unsafe { std::slice::from_raw_parts_mut(req.buf, req.len as usize) };
                        let res = if req.is_read { p.file.read_at(slice, req.off) } else { p.file.write_at(slice, req.off) };
                        let code = match res {
                            Ok(n) => n as i32,
                            Err(err) => -err.raw_os_error().unwrap_or(libc::EIO),
                        };
                        unsafe { (*req.slot).res = code; }
                        st.driver.held_done.push_back(req.slot);
                    }
                    st.driver.take_held(e.0.max(1), out);
                    return;
                }
            }
        }
    }
    // If the ring was lazily sized small and a larger batch arrives while idle, grow it to qd.
    if st.driver.sticky_error.is_none()
        && st.driver.kernel_inflight.is_empty()
        && st.driver.sq_unsubmitted_slots.is_empty()
    {
        // The kernel's own ring maximum: io_uring_setup refuses more entries with EINVAL (IORING_MAX_ENTRIES, 32768 in
        // include/uapi/linux/io_uring.h). Requests past it wait for room in the ring; none are dropped.
        const IORING_MAX_ENTRIES: usize = 32768;
        let need = st.driver.pending.len().min(IORING_MAX_ENTRIES);
        // A libaio context has a fixed size and is never rebuilt as an io_uring ring here: pending requests wait for room.
        let grow = st.kind == PortKind::Uring && st.driver.backend.as_ref().is_some_and(|b| need > b.sq_capacity());
        if grow {
            // A rebuilt ring keeps the port's polling setup and registrations; if it cannot be built, the old ring stays.
            if let Some(pt) = st.pt {
                // A bigger passthrough ring, or keep the one that works (never the file engine's ring).
                if let Some(ring) = (pt.build)(need) {
                    st.driver.backend = Some(PortRing::Pt(PtUring::new(ring, pt.target)));
                }
            } else if let Ok((ring, mode)) = make_ring(&st, p.file.as_raw_fd(), need) {
                install(&mut st, ring, mode);
            }
        }
    }
    st.driver.wait_with_fd_min(p.file.as_raw_fd(), e.0, e.1, out, ms);
}

/// Puts a freshly built ring into the port, with the registrations and polling setup it was built with.
fn install(st: &mut PortState, ring: RealUring, mode: RingSetupMode) {
    st.mode = mode;
    st.driver.regs = st.regs.clone();
    st.driver.file_fixed = st.file_reg;
    st.driver.sqpoll = st.poll == PollMode::Sqpoll;
    st.driver.backend = Some(PortRing::File(ring));
}

pub fn wait(p: &Port, out: &mut Vec<*mut Slot>, ms: u32) {
    let mut e = Entries::new(out.capacity().max(1));
    wait_with(p, &mut e, out, ms);
}

/// Why a request failed: the errno, and for the passthrough engine the raw NVMe completion status (0 = none). Shown as
/// the errno alone when there is no status, so file-engine messages read as before.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IoErr {
    pub errno: u32,
    pub nvme_status: u32,
}

impl std::fmt::Display for IoErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.nvme_status != 0 {
            write!(f, "{} (NVMe status 0x{:04X})", self.errno, self.nvme_status)
        } else {
            write!(f, "{}", self.errno)
        }
    }
}

/// A finished request: all `len` bytes moved, else the errno, or EIO for a short transfer (a short read
/// or write used to count as a full request and over-reported throughput).
/// The byte offset the slot's request was issued at (the error log keeps it).
pub fn slot_offset(s: &Slot) -> u64 {
    s.off
}

pub fn outcome(s: &Slot) -> Result<u32, IoErr> {
    super::transfer_outcome(s.res as i64, s.len as u64).map_err(|errno| IoErr { errno, nvme_status: s.dev_status })
}

/// Whether this port's io_uring ring is available: `Some(false)` = fallback to blocking pread/pwrite.
/// Linux has no IoRing: the engine option is refused before any open (see `io_knobs`).
pub fn open_ioring_as(_path: &Path, _access: u32, _random_hint: bool, _unbuffered: bool, _write_through: bool, _expect: FileIdent, _qd: u32) -> std::io::Result<Port> {
    Err(std::io::Error::other("the IoRing engine is Windows only"))
}

/// Sets a port's polling and registrations before its first request (build list items 5 and 6): the request buffers
/// (`regions`, address and length) and the file are registered with io_uring, and the ring uses `poll`. The ring is built
/// here, with those applied, so a refusal (no io_uring, a polled setup this kernel or file system refuses, a registration
/// over the locked-memory limit) returns now with its reason, before any request runs.
pub fn configure_io(p: &Port, regions: &[(usize, u32)], poll: PollMode, qd: u32) -> Result<(), String> {
    let mut st = p.state.borrow_mut();
    if st.kind == PortKind::Libaio {
        return configure_libaio(&mut st, regions, poll, qd);
    }
    if !st.uring_available {
        return Err("io_uring is not available on this kernel: registered buffers and polled completion need it, and the pread fallback has neither".into());
    }
    if st.driver.backend.is_some() {
        return Err("the ring was built before its setup was given (an ordering fault): nothing was run".into());
    }
    st.poll = poll;
    st.regs = regions.to_vec();
    st.file_reg = !regions.is_empty();
    let fd = p.file.as_raw_fd();
    let (mut ring, mode) = make_ring(&st, fd, qd.max(1) as usize)?;
    if poll == PollMode::Iopoll {
        probe_iopoll(&mut ring, fd)?;
    }
    install(&mut st, ring, mode);
    Ok(())
}

/// The libaio port's setup before its first request: no registration and no io_uring polling (io_knobs refuses both
/// first), then the kernel AIO context for the queue depth. A context the kernel refuses is returned with its reason; the
/// port never falls back to io_uring or pread.
fn configure_libaio(st: &mut PortState, regions: &[(usize, u32)], poll: PollMode, qd: u32) -> Result<(), String> {
    if !regions.is_empty() || matches!(poll, PollMode::Iopoll | PollMode::Sqpoll) {
        return Err("Engine = libaio takes no registered buffers and no io_uring polling: nothing was run".into());
    }
    if st.driver.backend.is_some() {
        return Err("the AIO context was built before its setup was given (an ordering fault): nothing was run".into());
    }
    let ring = AioRing::new(qd.max(1) as usize)?;
    st.mode = RingSetupMode::Libaio;
    st.driver.backend = Some(PortRing::Aio(ring));
    Ok(())
}

/// Whether the polled io_uring rings can be built at this queue depth: probed by building each ring and dropping it. No
/// target is opened. The file-system check (IOPOLL refused on a file that cannot be polled) needs a file, so it stays in
/// the port's setup (`probe_iopoll`). The libaio context is probed the same way (io_setup, then io_destroy).
pub fn engine_caps(qd: u32) -> super::io_knobs::EngineCaps {
    let q = qd.max(1) as usize;
    let probe = |poll: PollMode, what: &str| build_io_uring_poll(q, poll).map(|_| ()).ok_or_else(|| format!("io_uring could not build a {what} ring at queue depth {qd} on this kernel"));
    super::io_knobs::EngineCaps {
        ioring: None,
        iopoll: probe(PollMode::Iopoll, "polled (IOPOLL)").err(),
        sqpoll: probe(PollMode::Sqpoll, "kernel-polled (SQPOLL)").err(),
        libaio: AioRing::new(q).err(),
    }
}

/// Registers a port's buffers and file. Same as `configure_io` with no polling.
#[allow(dead_code)] // no caller in the tree yet
pub fn register_io(p: &Port, regions: &[(usize, u32)]) -> Result<(), String> {
    configure_io(p, regions, PollMode::None, regions.len().max(1) as u32)
}

/// One direct 4 KiB read of the port's file through an IOPOLL ring, before any request runs: a file system or device
/// that cannot be polled refuses here with the kernel's reason. The buffer is freed only after the read is reaped (a read
/// still in flight after a timeout keeps its buffer, which is leaked rather than freed under the kernel).
fn probe_iopoll(ring: &mut RealUring, fd: RawFd) -> Result<(), String> {
    const PROBE_USER: u64 = 2; // a value no slot address can take
    let layout = std::alloc::Layout::from_size_align(4096, 4096).map_err(|e| e.to_string())?;
    // SAFETY: the layout is non-zero; the buffer is freed below only when the read was reaped.
    let buf = unsafe { std::alloc::alloc(layout) };
    if buf.is_null() {
        return Err("could not allocate the IOPOLL probe buffer".into());
    }
    let result: Result<(), String> = (|| {
        ring.push_rw(fd, buf, 4096, 0, true, PROBE_USER).map_err(|_| "could not queue the IOPOLL probe read".to_string())?;
        ring.submit_and_wait(1, 5000).map_err(|e| format!("the IOPOLL probe read did not complete ({})", std::io::Error::from_raw_os_error(e)))?;
        let mut cq = Vec::new();
        ring.reap_cqes(&mut cq);
        match cq.iter().find(|(ud, _)| *ud == PROBE_USER) {
            Some((_, res)) if *res >= 0 => Ok(()),
            Some((_, res)) => Err(format!("this file system or device cannot be polled (the IOPOLL probe read failed: {})", std::io::Error::from_raw_os_error(-res))),
            None => Err("the IOPOLL probe read did not report a completion".into()),
        }
    })();
    if result.is_ok() {
        // SAFETY: the read was reaped (the probe returned Ok only after its completion), so the kernel no longer uses it.
        unsafe { std::alloc::dealloc(buf, layout) };
    }
    result
}

/// The engine this port runs on, as the result records it.
#[allow(dead_code)] // no caller in the tree yet
pub fn variant(p: &Port) -> &'static str {
    let st = p.state.borrow();
    if st.kind == PortKind::Libaio {
        "libaio"
    } else if st.uring_available {
        "io_uring"
    } else {
        "pread"
    }
}

pub fn uring_state(p: &Port) -> Option<bool> {
    Some(p.state.borrow().uring_available)
}

#[allow(dead_code)]
pub fn uring_setup_mode(p: &Port) -> RingSetupMode {
    p.state.borrow().mode
}

/// The fsync limit a setting names: None (the setting unset) is the default, 0 waits without limit, any other value is
/// that many seconds. Pure, so the mapping is tested without a ring.
pub(crate) fn flush_limit_for(secs: Option<u64>) -> Option<std::time::Duration> {
    match secs {
        None => Some(std::time::Duration::from_secs(super::spec::DEFAULT_FLUSH_TIMEOUT_S)),
        Some(0) => None,
        Some(s) => Some(std::time::Duration::from_secs(s)),
    }
}

/// Applies `BenchConfig::flush_timeout_s` to a port (see `flush_limit_for`). Linux only: the io_uring fsync is the one flush
/// with a deadline. Windows' FlushFileBuffers is not bounded (`sys_windows::set_flush_limit` does nothing).
pub fn set_flush_limit(p: &Port, secs: Option<u64>) {
    p.state.borrow_mut().driver.flush_limit = flush_limit_for(secs);
}

pub fn flush_result(p: &Port) -> Result<(), u32> {
    let mut st = p.state.borrow_mut();
    if let Some(code) = st.driver.sticky_error {
        return Err(code);
    }
    if st.pt.is_some() {
        // The passthrough engine sends no flush (flushing rows are refused before the run); never fsync the ng device.
        return Err(libc::EOPNOTSUPP as u32);
    }
    if st.poll == PollMode::Iopoll {
        // An IOPOLL ring takes reads and writes only, so the flush is a synchronous data sync on the file, not a ring op.
        return p.file.sync_data().map_err(|e| e.raw_os_error().unwrap_or(libc::EIO) as u32);
    }
    if st.kind == PortKind::Libaio {
        // The flush is an IOCB_CMD_FDSYNC on the context, through the driver's usual flush. Without a context (never
        // configured) it fails: a flush never builds an io_uring ring in place of the context.
        if st.driver.backend.is_none() {
            return Err(libc::EIO as u32);
        }
        return st.driver.flush_uring(p.file.as_raw_fd());
    }
    if st.uring_available {
        if st.driver.backend.is_none() {
            match make_ring(&st, p.file.as_raw_fd(), 16) {
                Ok((ring, mode)) => install(&mut st, ring, mode),
                Err(_) if st.poll != PollMode::None || !st.regs.is_empty() => {
                    st.driver.sticky_error = Some(libc::ENOTSUP as u32);
                    return Err(libc::ENOTSUP as u32);
                }
                Err(_) => {
                    st.uring_available = false;
                    st.mode = RingSetupMode::Fallback;
                }
            }
        }
        if st.driver.backend.is_some() {
            return st.driver.flush_uring(p.file.as_raw_fd());
        }
    }
    match p.file.sync_data() {
        Ok(()) => Ok(()),
        Err(e) => {
            let code = e.raw_os_error().unwrap_or(libc::EIO) as u32;
            st.driver.sticky_error = Some(code);
            Err(code)
        }
    }
}

#[allow(dead_code)] // no caller in the tree yet
pub fn flush(p: &Port) {
    let _ = flush_result(p);
}

pub fn flush_file_result(f: &File) -> std::io::Result<()> {
    f.sync_data()
}

#[allow(dead_code)] // no caller in the tree yet
pub fn flush_file(f: &File) {
    let _ = flush_file_result(f);
}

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CanonicalBlockDev {
    pub(crate) name: String,
    pub(crate) dev_path: PathBuf,
    pub(crate) major: u32,
    pub(crate) minor: u32,
    pub(crate) serial: String,
    pub(crate) model: String,
}
/// Same shape as the Windows function: the exclusive hold an erase runs under.
pub fn lock_raw_target_volumes(disk_number: u32, expect_serial: &str) -> Result<VolumeLocks, String> {
    lock_and_dismount_volumes_for(disk_number, expect_serial, true)
}

/// The related devices of a held disk must not change after the hold was taken. A purge that Formats erases the partition table,
/// so partitions the hold saw may be gone afterwards: then nothing new may appear and the whole disk must still be there.
/// Returns the refusal text when they changed, `None` when they did not.
pub(crate) fn related_drift(base: &BlockSafetyAudit, now: &BlockSafetyAudit, disk: &str) -> Option<String> {
    let changed = format!("Refused: the devices related to {disk} changed since the hold was taken.");
    if base.has_partitions && !now.has_partitions {
        let only_fewer = now.related_devnos.is_subset(&base.related_devnos) && now.related_names.is_subset(&base.related_names) && now.dm_names.is_subset(&base.dm_names);
        return (!only_fewer || !now.related_names.contains(disk)).then_some(changed);
    }
    (now.related_devnos != base.related_devnos || now.related_names != base.related_names || now.dm_names != base.dm_names).then_some(changed)
}

#[derive(Clone, Debug, Default)]
pub(crate) struct BlockSafetyAudit {
    pub(crate) related_devnos: std::collections::BTreeSet<(u32, u32)>,
    pub(crate) related_names: std::collections::BTreeSet<String>,
    pub(crate) dm_names: std::collections::BTreeSet<String>,
    pub(crate) mounted: bool,
    pub(crate) has_holders: bool,
    pub(crate) has_partitions: bool,
    pub(crate) is_boot_system_paging: bool,
    pub(crate) has_formatted_volume: bool,
    /// A mount-table or swap entry on the disk or its partitions. Partitions alone do not set it.
    pub(crate) mount_or_swap_volume: bool,
}

/// Serial equality for raw targets: both sides go through the one serial rule (`offline::norm_serial`, which is
/// `probe::serial_guard::normalize_serial`: whitespace, `_`, `-` and trailing dots dropped, ASCII upper-cased), then compare
/// whole. No prefix, no substring. A serial that normalises to nothing never matches, not even another empty one.
pub(crate) fn same_serial(a: &str, b: &str) -> bool {
    let (x, y) = (super::offline::norm_serial(a), super::offline::norm_serial(b));
    !x.is_empty() && x == y
}

fn parse_devno(raw: &str) -> Option<(u32, u32)> {
    let (maj, min) = raw.trim().split_once(':')?;
    Some((maj.parse().ok()?, min.parse().ok()?))
}

fn read_sys_trimmed(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn read_serial_for_devno(sys_root: &Path, major: u32, minor: u32) -> Option<String> {
    // Live Linux: /sys/dev/block/<maj>:<min>/device/serial
    let direct = sys_root
        .join("dev/block")
        .join(format!("{major}:{minor}"))
        .join("device/serial");
    if let Some(s) = read_sys_trimmed(&direct) {
        return Some(s);
    }
    // Portable fixture fallback: scan sys_root/block/*/dev for exact "<maj>:<min>"
    let Ok(rd) = std::fs::read_dir(sys_root.join("block")) else { return None };
    for entry in rd.flatten() {
        let p = entry.path();
        if read_sys_trimmed(&p.join("dev")).and_then(|s| parse_devno(&s)) == Some((major, minor)) {
            if let Some(s) = read_sys_trimmed(&p.join("device/serial")) {
                return Some(s);
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("ram") {
                return Some(format!("/dev/{name}"));
            }
        }
    }
    None
}

/// Whether the kernel's nvme_core module has NVMe multipath on (`Y`, or `1` on older kernels).
fn nvme_multipath_on(sys_root: &Path) -> bool {
    matches!(
        read_sys_trimmed(&sys_root.join("module/nvme_core/parameters/multipath")).as_deref(),
        Some("Y" | "y" | "1")
    )
}

/// The instance number that names controller `ctrl`'s namespaces in `/dev` (RC-18).
/// Multipath on: `nvme{S}n{M}` where S is the subsystem instance (`class/nvme-subsystem/nvme-subsysS`), not the
/// controller number. Multipath off: `nvme{ctrl}n{M}`. Controllers sharing one subsystem NQN share every namespace,
/// so the controller number cannot pick one; that is refused. With no `class/nvme` topology at all, the controller
/// number is used as before. A controller absent from the topology has no namespaces here, so this returns `None`
/// and the caller goes on to the ram fallback (which still needs a matching serial).
fn nvme_block_instance(sys_root: &Path, ctrl: u32) -> Result<Option<u32>, String> {
    let class_nvme = sys_root.join("class/nvme");
    if !class_nvme.is_dir() {
        return Ok(Some(ctrl));
    }
    let Some(nqn) = read_sys_trimmed(&class_nvme.join(format!("nvme{ctrl}")).join("subsysnqn")) else {
        return Ok(None);
    };
    let mut sharing: Vec<u32> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&class_nvme) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Some(k) = name.strip_prefix("nvme").and_then(|r| r.parse::<u32>().ok()) else { continue };
            if read_sys_trimmed(&e.path().join("subsysnqn")).as_deref() == Some(nqn.as_str()) {
                sharing.push(k);
            }
        }
    }
    sharing.sort_unstable();
    if sharing.len() > 1 {
        return Err(format!(
            "Refused: NVMe controllers {} share subsystem {nqn}; the namespace cannot be tied to one controller, so the choice is ambiguous and MapIO will not guess.",
            sharing.iter().map(|k| format!("nvme{k}")).collect::<Vec<_>>().join(", ")
        ));
    }
    if !nvme_multipath_on(sys_root) {
        return Ok(Some(ctrl));
    }
    let class_subsys = sys_root.join("class/nvme-subsystem");
    if let Ok(rd) = std::fs::read_dir(&class_subsys) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Some(s) = name.strip_prefix("nvme-subsys").and_then(|r| r.parse::<u32>().ok()) else { continue };
            if read_sys_trimmed(&e.path().join("subsysnqn")).as_deref() == Some(nqn.as_str()) {
                return Ok(Some(s));
            }
        }
    }
    Err(format!("Refused: NVMe controller {ctrl} has no nvme-subsystem entry, so its multipath block names are unknown."))
}

/// Names of controller `ctrl`'s namespaces (`nvme{ctrl}n{M}`, M all digits, so `nvme1n1` never matches `nvme10n1`)
/// that exist in both sysfs and /dev, ordered by namespace id.
fn nvme_namespaces(sys_root: &Path, dev_root: &Path, ctrl: u32) -> Vec<String> {
    let prefix = format!("nvme{ctrl}n");
    let mut found: Vec<(u64, String)> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(sys_root.join("block")) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Some(rest) = name.strip_prefix(&prefix) else { continue };
            let Ok(nsid) = rest.parse::<u64>() else { continue };
            if !rest.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            if sys_root.join("block").join(&name).join("dev").exists() && dev_root.join(&name).exists() {
                found.push((nsid, name));
            }
        }
    }
    found.sort();
    found.into_iter().map(|(_, n)| n).collect()
}

/// Resolves one canonical block device for `disk_number` under `sys_root` / `dev_root`.
/// Never silently falls back to `/dev/ramN` when a real `nvmeNn1` exists or a real serial is expected.
pub(crate) fn resolve_canonical_block_device(
    sys_root: &Path,
    dev_root: &Path,
    disk_number: u32,
    expected_serial: Option<&str>,
) -> Result<CanonicalBlockDev, String> {
    // A serial that was asked for must name something: a blank one would match "any namespace" below.
    if expected_serial.is_some_and(|s| s.trim().is_empty()) {
        return Err("Refused: a blank serial cannot identify a disk; the disk's serial is required for this open.".into());
    }
    let ram_name = format!("ram{disk_number}");
    let ram_sys = sys_root.join("block").join(&ram_name);
    let ram_dev = dev_root.join(&ram_name);

    // `disk_number` is the NVMe controller instance. Its namespaces are nvme{I}n{M} (M is the namespace id, not
    // always 1; I is the subsystem instance under multipath, RC-18), and the sysfs serial belongs to the controller,
    // so it cannot tell two namespaces apart.
    let namespaces = match nvme_block_instance(sys_root, disk_number)? {
        Some(instance) => nvme_namespaces(sys_root, dev_root, instance),
        None => Vec::new(),
    };
    let expected = expected_serial.map(str::trim).filter(|s| !s.is_empty());
    let (name, sys_dir, dev_path, is_ram) = if !namespaces.is_empty() {
        let serial_of = |n: &str| read_sys_trimmed(&sys_root.join("block").join(n).join("device/serial"));
        let matching: Vec<&String> = namespaces
            .iter()
            .filter(|n| expected.is_none_or(|exp| serial_of(n).is_some_and(|s| same_serial(&s, exp))))
            .collect();
        match matching.len() {
            0 => {
                let first = &namespaces[0];
                return Err(format!(
                    "Refused: block device {first} serial mismatch (expected '{}', got '{}').",
                    expected.unwrap_or(""),
                    serial_of(first).unwrap_or_default()
                ));
            }
            1 => {
                let n = matching[0].clone();
                (n.clone(), sys_root.join("block").join(&n), dev_root.join(&n), false)
            }
            _ => {
                return Err(format!(
                    "Refused: NVMe controller {disk_number} has {} namespaces ({}) and the serial identifies the controller, not a namespace; MapIO will not guess which one to test.",
                    matching.len(),
                    matching.iter().map(|n| n.as_str()).collect::<Vec<_>>().join(", ")
                ));
            }
        }
    } else if ram_sys.join("dev").exists() && ram_dev.exists() {
        if let Some(exp) = expected {
            let ram_expect = format!("/dev/{ram_name}");
            let ram_sys_ser = read_sys_trimmed(&ram_sys.join("device/serial"));
            let matches_ram = same_serial(exp, &ram_expect)
                || ram_sys_ser.as_deref().is_some_and(|s| same_serial(s, exp));
            if !matches_ram {
                return Err(format!(
                    "Refused: no NVMe namespace found for controller {disk_number}; will not fall back to /dev/{ram_name} for serial '{exp}'."
                ));
            }
        }
        (ram_name, ram_sys, ram_dev, true)
    } else {
        return Err(format!(
            "No canonical block device found for disk {disk_number} (checked /dev/nvme{disk_number}n* and /dev/ram{disk_number})."
        ));
    };

    canonical_from_sys_dir(name, &sys_dir, dev_path, is_ram, expected_serial)
}

/// The identity of one block device from its sysfs directory: major:minor, model and serial, the serial checked against
/// `expected_serial` when one is given. Shared by the controller resolver and the named-namespace resolver.
fn canonical_from_sys_dir(name: String, sys_dir: &Path, dev_path: PathBuf, is_ram: bool, expected_serial: Option<&str>) -> Result<CanonicalBlockDev, String> {
    let devno_raw = read_sys_trimmed(&sys_dir.join("dev"))
        .ok_or_else(|| format!("Could not read major:minor from {}/dev", sys_dir.display()))?;
    let (major, minor) = parse_devno(&devno_raw)
        .ok_or_else(|| format!("Invalid major:minor '{devno_raw}' for {name}"))?;
    let model = read_sys_trimmed(&sys_dir.join("device/model")).unwrap_or_else(|| name.clone());
    let serial = read_sys_trimmed(&sys_dir.join("device/serial")).unwrap_or_else(|| {
        if is_ram {
            format!("/dev/{name}")
        } else {
            String::new()
        }
    });
    if serial.is_empty() {
        return Err(format!("Refused: block device {name} has no sysfs serial."));
    }
    if let Some(exp) = expected_serial.map(str::trim).filter(|s| !s.is_empty()) {
        if !same_serial(&serial, exp) {
            return Err(format!(
                "Refused: block device {name} serial mismatch (expected '{exp}', got '{serial}')."
            ));
        }
    }
    Ok(CanonicalBlockDev { name, dev_path, major, minor, serial, model })
}

/// The block device a raw run names by its namespace (`nvme1n2`), under the roots. Unlike the controller resolver this
/// never refuses a controller whose namespaces share one serial: the name picks the namespace, and the serial (when given)
/// is checked against that namespace's sysfs serial. A name that is not `nvme<C>n<N>`, or is absent from sysfs or /dev, is
/// refused. `expected` `None` is the read of a namespace whose serial is not yet known (the caller then checks it).
pub(crate) fn resolve_named_namespace_with(sys_root: &Path, dev_root: &Path, name: &str, expected: Option<&str>) -> Result<CanonicalBlockDev, String> {
    super::profile::nvme_namespace_device(&format!("/dev/{name}"))
        .map_err(|_| format!("Refused: \"{name}\" is not an NVMe namespace name (nvme<C>n<N>); nothing was opened."))?;
    let sys_dir = sys_root.join("block").join(name);
    let dev_path = dev_root.join(name);
    if !sys_dir.is_dir() || !dev_path.exists() {
        return Err(format!("Refused: no block device {name} under {} (sysfs) and {} (device nodes).", sys_root.display(), dev_root.display()));
    }
    canonical_from_sys_dir(name.to_string(), &sys_dir, dev_path, false, expected)
}

/// The named namespace with its expected serial: a blank serial refuses, because a blank one matches any namespace.
pub(crate) fn resolve_named_namespace(sys_root: &Path, dev_root: &Path, name: &str, expected_serial: &str) -> Result<CanonicalBlockDev, String> {
    if expected_serial.trim().is_empty() {
        return Err("Refused: a blank serial cannot identify a disk; the disk's serial is required for this open.".into());
    }
    resolve_named_namespace_with(sys_root, dev_root, name, Some(expected_serial))
}

/// Drive preparation may erase a partitioned disk, but never one that is in use. `name` is the block device the caller
/// found by `serial`; the serial is checked again here against sysfs. Returns whether partitions are present.
pub(crate) fn audit_for_prep(name: &str, serial: &str) -> Result<bool, String> {
    if serial.trim().is_empty() {
        return Err("Refused: a blank serial cannot identify a disk.".into());
    }
    let (sys, dev_path) = (Path::new("/sys"), Path::new("/dev").join(name));
    let dev = canonical_from_sys_dir(name.to_string(), &sys.join("block").join(name), dev_path, false, Some(serial))?;
    let audit = inspect_block_safety(sys, Path::new("/proc"), Path::new("/dev"), &dev)?;
    let p = dev.dev_path.display();
    if audit.is_boot_system_paging {
        return Err(format!("Refused: {p} is the boot, system or swap disk."));
    }
    if audit.mounted || audit.mount_or_swap_volume {
        return Err(format!("Refused: {p} is mounted or holds swap. Unmount it first."));
    }
    if audit.has_holders {
        return Err(format!("Refused: {p} has holders (LVM, dm-crypt, md or another stacked device)."));
    }
    Ok(audit.has_partitions)
}

/// Canonical `/dev/<name>` path for `runner.rs` (used for `drive_temp::temp_c` instead of Windows `PhysicalDrive`).
pub fn physical_dev_path(disk_number: u32, expected_serial: &str) -> Result<PathBuf, String> {
    resolve_canonical_block_device(Path::new("/sys"), Path::new("/dev"), disk_number, Some(expected_serial))
        .map(|d| d.dev_path)
}

#[derive(Clone, Debug)]
struct MountInfoRow {
    devno: Option<(u32, u32)>,
    mount_point: String,
    source: String,
}

/// Undoes the kernel's octal escapes (`\040` space, `\011` tab, `\012` newline, `\134` backslash) on raw bytes, so
/// multi-byte UTF-8 names survive (casting each byte to a `char` would turn them into mojibake).
fn unescape_mount_field(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 3 < bytes.len() && bytes[i + 1..i + 4].iter().all(|b| (b'0'..=b'7').contains(b)) {
            let v = (bytes[i + 1] - b'0') as u32 * 64 + (bytes[i + 2] - b'0') as u32 * 8 + (bytes[i + 3] - b'0') as u32;
            if v <= 0xFF {
                out.push(v as u8);
                i += 4;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_mountinfo_rows(text: &str) -> Vec<MountInfoRow> {
    let mut rows = Vec::new();
    for line in text.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 7 {
            continue;
        }
        let Some(sep) = cols.iter().position(|&c| c == "-") else { continue };
        if sep + 2 >= cols.len() {
            continue;
        }
        rows.push(MountInfoRow {
            devno: parse_devno(cols[2]),
            mount_point: unescape_mount_field(cols[4]),
            source: unescape_mount_field(cols[sep + 2]),
        });
    }
    rows
}

fn is_system_mount_point(mp: &str) -> bool {
    mp == "/"
        || mp == "/boot"
        || mp.starts_with("/boot/")
        || mp == "/usr"
        || mp == "/var"
        || mp == "/etc"
}

fn source_matches_audit(source: &str, dev_root: &Path, audit: &BlockSafetyAudit) -> bool {
    let Some(rest) = source.strip_prefix("/dev/") else { return false };
    // Exact block device name match (e.g. "/dev/nvme0n1" or "/dev/nvme0n1p1"), never prefix substring.
    if audit.related_names.contains(rest) {
        return true;
    }
    // Device-mapper name match (e.g. "/dev/mapper/ubuntu--vg-ubuntu--lv" -> dm/name).
    if let Some(dm_name) = rest.strip_prefix("mapper/") {
        if audit.dm_names.contains(dm_name) {
            return true;
        }
    }
    // Resolve symlink under dev_root if present (e.g. /dev/mapper/... -> /dev/dm-1).
    let candidate = dev_root.join(rest);
    if let Ok(canon) = std::fs::canonicalize(&candidate) {
        if let Some(fname) = canon.file_name().and_then(|s| s.to_str()) {
            if audit.related_names.contains(fname) {
                return true;
            }
        }
        use std::os::unix::fs::MetadataExt;
        if let Ok(md) = std::fs::metadata(&canon) {
            if (md.mode() & libc::S_IFMT) == libc::S_IFBLK {
                let rdev = md.rdev();
                let devno = (libc::major(rdev), libc::minor(rdev));
                if audit.related_devnos.contains(&devno) {
                    return true;
                }
            }
        }
    }
    false
}

/// Walks partitions and recursive `holders/` in `sys_root`, then checks exact `maj:min`,
/// device names, and `dm/name` against `mountinfo` and `swaps` text.
pub(crate) fn inspect_block_safety_with_proc_text(
    sys_root: &Path,
    dev_root: &Path,
    dev: &CanonicalBlockDev,
    mountinfo: &str,
    swaps: &str,
) -> Result<BlockSafetyAudit, String> {
    let mut audit = BlockSafetyAudit::default();
    let mut visited: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut queue: std::collections::VecDeque<(String, PathBuf)> = std::collections::VecDeque::new();

    let disk_sys = sys_root.join("block").join(&dev.name);
    queue.push_back((dev.name.clone(), disk_sys.clone()));
    visited.insert(dev.name.clone());
    audit.related_devnos.insert((dev.major, dev.minor));
    audit.related_names.insert(dev.name.clone());

    // Discover direct partitions under /sys/block/<disk>/<part>/partition (no cross-disk prefix matching).
    match std::fs::read_dir(&disk_sys) {
        Ok(rd) => {
            for entry in rd.flatten() {
                let p = entry.path();
                if p.join("partition").exists() {
                    audit.has_partitions = true;
                    let part_name = entry.file_name().to_string_lossy().into_owned();
                    if visited.insert(part_name.clone()) {
                        queue.push_back((part_name, p));
                    }
                }
            }
        }
        Err(e) => return Err(format!("Could not inspect {}: {e}", disk_sys.display())),
    }

    // BFS over whole disk, its partitions, and all recursive holders (dm-crypt, LVM, mdraid, ...).
    while let Some((node_name, node_path)) = queue.pop_front() {
        audit.related_names.insert(node_name.clone());
        if let Some(devno) = read_sys_trimmed(&node_path.join("dev")).and_then(|s| parse_devno(&s)) {
            audit.related_devnos.insert(devno);
        }
        if let Some(dm_name) = read_sys_trimmed(&node_path.join("dm/name")) {
            audit.dm_names.insert(dm_name);
        }
        let holders_dir = node_path.join("holders");
        if holders_dir.exists() {
            match std::fs::read_dir(&holders_dir) {
                Ok(rd) => {
                    for h in rd.flatten() {
                        audit.has_holders = true;
                        let hname = h.file_name().to_string_lossy().into_owned();
                        if visited.insert(hname.clone()) {
                            let hpath = sys_root.join("block").join(&hname);
                            queue.push_back((hname, hpath));
                        }
                    }
                }
                Err(e) => return Err(format!("Could not read {}: {e}", holders_dir.display())),
            }
        }
    }

    let mounts = parse_mountinfo_rows(mountinfo);
    let mut our_mount_points: Vec<String> = Vec::new();
    for m in &mounts {
        let devno_hit = m.devno.is_some_and(|d| audit.related_devnos.contains(&d));
        let source_hit = source_matches_audit(&m.source, dev_root, &audit);
        if devno_hit || source_hit {
            audit.mounted = true;
            our_mount_points.push(m.mount_point.clone());
            if is_system_mount_point(&m.mount_point) {
                audit.is_boot_system_paging = true;
            }
        }
    }

    // Parse /proc/swaps (skip header line).
    for line in swaps.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 2 {
            continue;
        }
        let fname_owned = unescape_mount_field(cols[0]);
        let (fname, kind) = (fname_owned.as_str(), cols[1]);
        if kind == "partition" || fname.starts_with("/dev/") {
            if source_matches_audit(fname, dev_root, &audit) {
                audit.is_boot_system_paging = true;
                audit.has_formatted_volume = true;
                audit.mount_or_swap_volume = true;
            }
        } else if kind == "file" {
            // Find the longest matching mount point in mountinfo for this swapfile.
            let best_mp = mounts
                .iter()
                .filter(|m| {
                    m.mount_point == "/"
                        || fname == m.mount_point
                        || fname.starts_with(&format!("{}/", m.mount_point.trim_end_matches('/')))
                })
                .max_by_key(|m| m.mount_point.len());
            if let Some(m) = best_mp {
                if our_mount_points.iter().any(|mp| mp == &m.mount_point) {
                    audit.is_boot_system_paging = true;
                    audit.has_formatted_volume = true;
                    audit.mount_or_swap_volume = true;
                }
            }
        }
    }

    audit.has_formatted_volume |= audit.mounted || audit.has_holders || audit.has_partitions;
    Ok(audit)
}

pub(crate) fn inspect_block_safety(
    sys_root: &Path,
    proc_root: &Path,
    dev_root: &Path,
    dev: &CanonicalBlockDev,
) -> Result<BlockSafetyAudit, String> {
    let mountinfo = std::fs::read_to_string(proc_root.join("self/mountinfo"))
        .map_err(|e| format!("Refused: could not read {}/self/mountinfo: {e}", proc_root.display()))?;
    let swaps = std::fs::read_to_string(proc_root.join("swaps"))
        .map_err(|e| format!("Refused: could not read {}/swaps: {e}", proc_root.display()))?;
    inspect_block_safety_with_proc_text(sys_root, dev_root, dev, &mountinfo, &swaps)
}

pub(crate) fn validate_ioctl_geometry(
    size_rc: i32,
    size: u64,
    ssz_rc: i32,
    sector_size: u32,
) -> Result<(u64, u32), String> {
    if size_rc != 0 {
        return Err(format!("BLKGETSIZE64 ioctl failed (rc={size_rc})."));
    }
    if ssz_rc != 0 {
        return Err(format!("BLKSSZGET ioctl failed (rc={ssz_rc})."));
    }
    if size == 0 {
        return Err("Refused: block device reported 0 bytes.".into());
    }
    if sector_size < 512 || !sector_size.is_power_of_two() {
        return Err(format!("Refused: invalid block sector size {sector_size}."));
    }
    Ok((size, sector_size))
}

pub(crate) fn verify_opened_fd_identity(
    sys_root: &Path,
    expected: &CanonicalBlockDev,
    fd_is_blk: bool,
    fd_major: u32,
    fd_minor: u32,
    expected_serial: &str,
) -> Result<(), String> {
    if !fd_is_blk {
        return Err(format!("Refused: {} is not a block device.", expected.dev_path.display()));
    }
    if (fd_major, fd_minor) != (expected.major, expected.minor) {
        return Err(format!(
            "Refused: opened {} major:minor changed ({}:{} != {}:{}).",
            expected.dev_path.display(),
            fd_major,
            fd_minor,
            expected.major,
            expected.minor
        ));
    }
    let reread = read_serial_for_devno(sys_root, fd_major, fd_minor)
        .ok_or_else(|| format!("Refused: could not re-read serial for {fd_major}:{fd_minor} on opened fd."))?;
    if !same_serial(&reread, expected_serial) {
        return Err(format!(
            "Refused: opened fd serial mismatch on {} (expected '{}', got '{}').",
            expected.dev_path.display(),
            expected_serial.trim(),
            reread.trim()
        ));
    }
    Ok(())
}

fn verify_live_fd(fd: RawFd, expected: &CanonicalBlockDev, expected_serial: &str) -> Result<(), String> {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut st) } != 0 {
        return Err(format!("fstat failed on {}: {}", expected.dev_path.display(), std::io::Error::last_os_error()));
    }
    let is_blk = (st.st_mode & libc::S_IFMT) == libc::S_IFBLK;
    let major = libc::major(st.st_rdev);
    let minor = libc::minor(st.st_rdev);
    verify_opened_fd_identity(Path::new("/sys"), expected, is_blk, major, minor, expected_serial)
}

/// Holds the coordinator's single exclusive handle (`O_EXCL` on Linux block devices) so worker
/// threads can open shared handles concurrently without colliding on `O_EXCL`.
pub struct VolumeLocks {
    file: Option<File>,
    /// The device path this handle holds; released from `COORDINATOR_HOLDS` when the handle drops.
    held: Option<PathBuf>,
    /// True for a kernel-exclusive `O_EXCL` open; the flock stand-in used by tests is not.
    o_excl: bool,
    /// The identity the hold was taken for. `None` until `bind_identity` runs; a format hold is refused without it.
    binding: std::sync::Mutex<Option<HoldBinding>>,
    /// The media hold this run has recorded (a Format may have reached the drive). Mirrors the persisted marker.
    format_hold: std::sync::Mutex<Option<super::offline::HoldReason>>,
    /// The reason raw writes were refused for this run, when a readback did not verify.
    refusal: std::sync::Mutex<Option<String>>,
    /// What tells the planned Sanitize from an older one, recorded with its marker.
    armed: std::sync::Mutex<Option<crate::purge::sanitize::Armed>>,
}

/// Holds whose erase is not proven, for the rest of this process or until the user's Verify passes.
static KEPT: std::sync::Mutex<Vec<(String, VolumeLocks)>> = std::sync::Mutex::new(Vec::new());

fn keep_hold(lock: VolumeLocks) {
    let serial = lock.binding().map(|b| b.serial).unwrap_or_default();
    KEPT.lock().unwrap_or_else(|e| e.into_inner()).push((serial, lock));
}

fn take_kept(serial: &str) -> Option<VolumeLocks> {
    let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    let at = kept.iter().position(|(s, _)| same_serial(s, serial))?;
    Some(kept.swap_remove(at).1)
}
/// What a coordinator hold was taken for: the device, the serial it must keep, and the safety audit at acquire. A later audit
/// must not show a mount, partition or holder that was not there then.
#[derive(Clone, Debug)]
pub(crate) struct HoldBinding {
    dev: CanonicalBlockDev,
    serial: String,
    baseline: BlockSafetyAudit,
}
/// `BLKGETSIZE64` is `_IOR(0x12, 114, size_t)`: its size field is the size of `size_t` on the build target, so the request code
/// is computed from that size rather than fixed for one word size. The formula is the asm-generic `_IOC` layout, which the
/// arches listed in the cfg below use; every other target fails to compile instead of guessing a request code.
#[cfg(any(target_arch = "x86", target_arch = "x86_64", target_arch = "arm", target_arch = "aarch64", target_arch = "riscv64"))]
pub(crate) const fn blkgetsize64_request(size_t_bytes: usize) -> libc::c_ulong {
    0x8000_0000 | ((size_t_bytes as libc::c_ulong) << 16) | ((0x12 as libc::c_ulong) << 8) | 114
}
/// The `BLKGETSIZE64` request for this build. The output is a `u64` on every target.
#[cfg(any(target_arch = "x86", target_arch = "x86_64", target_arch = "arm", target_arch = "aarch64", target_arch = "riscv64"))]
pub(crate) const BLKGETSIZE64: libc::c_ulong = blkgetsize64_request(std::mem::size_of::<usize>());
#[cfg(all(unix, not(any(target_arch = "x86", target_arch = "x86_64", target_arch = "arm", target_arch = "aarch64", target_arch = "riscv64"))))]
compile_error!("BLKGETSIZE64 is computed from the asm-generic ioctl layout; add this target to the cfg in sys_unix.rs after checking its ioctl.h");

unsafe impl Send for VolumeLocks {}
impl VolumeLocks {
    /// The purge that can Format runs through `format_hold::run_format_hold`: the hold is recorded before the send, and the
    /// result is returned unchanged. A purge that returned `Ok` but whose readback did not verify comes back as `sent_fail`;
    /// so does a failing `check`, which runs inside the hold after the readback.
    /// The purge receives the in-send gate (the hold's pre-send check) and runs it right before its Format round.
    #[allow(clippy::too_many_arguments)] // the hold, the purge, its three closures and the two error builders; the Windows wrapper has the same shape
    pub fn with_format_hold<T, E: super::format_hold::HoldNote>(&self, initial: super::offline::HoldReason, want: Option<super::offline::Want>, f: impl FnOnce(&super::format_hold::SendGate<'_>) -> Result<T, E>, sent: impl Fn(&E) -> bool, _size_changed: impl Fn(&T) -> bool, fail: impl FnOnce(String) -> E, sent_fail: impl FnOnce(String) -> E, check: impl FnOnce(&T) -> Result<(), String>) -> Result<T, E> {
        crate::purge::linux_dev::with_held_fd(self.file.as_ref().map(AsRawFd::as_raw_fd), || super::format_hold::run_format_hold(self, initial, want, f, sent, fail, sent_fail, check))
    }
    /// What tells the planned Sanitize from an older one, recorded with the hold (as on Windows).
    pub fn plan_sanitize(&self, armed: Option<crate::purge::sanitize::Armed>) {
        *self.armed.lock().unwrap_or_else(|e| e.into_inner()) = armed;
    }
    /// The end of an erase on its own: the hold goes, or stays when the erase is not proven (as `finish_with` on Windows).
    pub fn finish_with(self, _hold: Option<super::offline::HoldReason>) -> Result<(), String> {
        self.release(false)
    }
    /// Everything this hold owns, moved out; what is left holds nothing.
    fn take_all(&mut self) -> VolumeLocks {
        let take = |m: &std::sync::Mutex<Option<String>>| std::sync::Mutex::new(m.lock().unwrap_or_else(|e| e.into_inner()).take());
        VolumeLocks {
            file: self.file.take(),
            held: self.held.take(),
            o_excl: self.o_excl,
            binding: std::sync::Mutex::new(self.binding.lock().unwrap_or_else(|e| e.into_inner()).take()),
            format_hold: std::sync::Mutex::new(self.format_hold.lock().unwrap_or_else(|e| e.into_inner()).take()),
            refusal: take(&self.refusal),
            armed: std::sync::Mutex::new(None),
        }
    }
    /// The namespace this hold is on (`nvme1n1`), or `None` when no identity is bound. The purge checks the name it is about to
    /// send to against this one.
    pub fn bound_namespace(&self) -> Option<String> {
        self.binding().map(|b| b.dev.name)
    }
    /// Always false on Linux. An `O_EXCL` hold belongs to MapIO and there is no offline state of another owner to adopt. A
    /// hold that is not exclusive is refused by `with_format_hold` itself, so this never has to.
    pub fn guard_not_owned(&self) -> bool {
        false
    }
    /// Notes a hold that a run has decided on. A verified LBA change (`FormatChanged`) and the worker and panic holds need
    /// nothing here: the readback already decided the format, and `release` keeps the device while a worker is in flight.
    /// Any other media hold is recorded and refuses raw writes. Nothing here clears a media hold: only a readback does.
    pub fn note_hold(&self, reason: Option<super::offline::HoldReason>) {
        let Some(r) = reason else { return };
        if matches!(r, super::offline::HoldReason::FormatChanged | super::offline::HoldReason::Workers | super::offline::HoldReason::Panicked) {
            return;
        }
        match self.record_hold_inner(r, None) {
            Ok(_) => self.note_refusal("the run noted a media hold"),
            Err(why) => self.note_refusal(&format!("the run noted a media hold that could not be recorded ({why})")),
        }
    }
    /// Binds the hold to the device it was taken for, with the audit taken at acquire.
    pub(crate) fn bind_identity(&self, dev: &CanonicalBlockDev, serial: &str, baseline: BlockSafetyAudit) {
        *self.binding.lock().unwrap_or_else(|e| e.into_inner()) = Some(HoldBinding { dev: dev.clone(), serial: serial.to_string(), baseline });
    }
    fn binding(&self) -> Option<HoldBinding> {
        self.binding.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
    fn format_hold_set(&self) -> bool {
        self.format_hold.lock().unwrap_or_else(|e| e.into_inner()).is_some()
    }
    /// Records a media hold. When the hold is bound to a device, the persisted marker is written first, and no marker may already
    /// be recorded for that serial, of any kind (an earlier run's marker is never overwritten). The memory state is set only after that.
    /// The returned token names the marker this call wrote; `None` when the hold is not bound to a device.
    fn record_hold_inner(&self, hold: super::offline::HoldReason, want: Option<&super::offline::Want>) -> Result<Option<super::format_hold::HoldToken>, String> {
        use super::offline::MarkerStore;
        let token = match self.binding() {
            Some(b) => {
                let store = marker_store()?;
                // One writer per serial: the lock covers the read of the existing marker and the create.
                let _serial_lock = store.lock(&b.serial)?.ok_or_else(|| format!("Refused: another process holds the marker lock for {}; nothing was sent.", b.serial))?;
                super::format_hold::record_refusal(store.get(&b.serial)?.as_ref())?;
                let started_ms = super::offline::now_ms();
                let pid = std::process::id();
                let mut marker = super::format_hold::hold_marker(&b.serial, &b.dev.model, hold, want, started_ms, pid);
                marker.nsid = Some(self.held_nsid_of()?);
                if hold.is_sanitize() {
                    marker.sanitize = *self.armed.lock().unwrap_or_else(|e| e.into_inner());
                }
                marker.boot_id = read_boot_id().unwrap_or_default();
                marker.proc_start = read_proc_start(pid).unwrap_or(0);
                store.create(&marker)?;
                Some(super::format_hold::HoldToken { serial: b.serial.clone(), pid, started_ms })
            }
            None => None,
        };
        *self.format_hold.lock().unwrap_or_else(|e| e.into_inner()) = Some(hold);
        Ok(token)
    }
    /// Clears the media hold that `token` recorded. The marker is removed only when it still carries the token's writer and start
    /// time; a marker that is missing or belongs to someone else is kept, and the memory hold stays, so writes stay refused.
    fn clear_hold_token(&self, token: &super::format_hold::HoldToken) -> Result<(), String> {
        use super::offline::MarkerStore;
        let store = marker_store()?;
        let _serial = store
            .lock(&token.serial)?
            .ok_or_else(|| format!("the marker lock for {} is held by another process; the marker is kept", token.serial))?;
        let (path, on_disk) = store
            .locate(&token.serial)?
            .ok_or_else(|| format!("no marker is recorded for {}; nothing was removed", token.serial))?;
        if !same_writer_as(&on_disk, token.pid, token.started_ms) {
            return Err(format!("the marker for {} is not the one this hold wrote, so it is kept", token.serial));
        }
        store.remove_at(&path)?;
        *self.format_hold.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }
    /// The namespace id of the held fd (`held_nsid`).
    pub(crate) fn held_nsid_of(&self) -> Result<u32, String> {
        held_nsid(self.file.as_ref().ok_or("Refused: the hold has no open handle.")?)
    }
    /// The gate before a Format is sent, with its roots and device-number classifier passed in. Refuses when the hold is not the one
    /// bound, when the namespace is not namespace 1, or when the device changed, and then runs the audit (`audit_bound_in`), which
    /// includes the `/proc` holder scan. Its refusal is a plain text; the caller adds that nothing was sent. Order: the hold's
    /// binding and the coordinator check, then the identity of the held fd, then its namespace id, then the audit and scan.
    pub(crate) fn pre_send_check_in(&self, sys: &Path, proc_fs: &Path, dev_root: &Path, devno_of: DevnoOf, verify_identity: VerifyFd, nsid_of: NsidOf) -> Result<(), String> {
        let b = self.binding().ok_or("Refused: the hold has no bound device identity.")?;
        let file = self.file.as_ref().ok_or("Refused: the hold has no open handle.")?;
        require_coordinator_hold(&b.dev.dev_path, false).map_err(|e| e.to_string())?;
        // Identity first: the held fd must still be the block device the hold was taken for, before anything else is read from it.
        verify_identity(file.as_raw_fd(), &b.dev, &b.serial)?;
        let nsid = nsid_of(file)?;
        if nsid != 1 {
            return Err(format!("Refused: {} is namespace {nsid}; the purge formats namespace 1 only.", b.dev.name));
        }
        self.audit_bound_in(&b, sys, proc_fs, dev_root, devno_of)
    }
    fn audit_bound(&self, b: &HoldBinding) -> Result<(), String> {
        self.audit_bound_in(b, Path::new("/sys"), Path::new("/proc"), Path::new("/dev"), production_devno_of)
    }
    /// Compares the namespace now with the audit taken when the hold was bound: no mount, no boot, system or paging use, no
    /// formatted volume, no partition or holder that was not there, and the same related devices. Then the `/proc` scan: a
    /// process that holds the disk, its partitions, the controller or the namespace's generic node open refuses. The same
    /// audit runs before the send and after it, so a holder that appears after the Format is a sent error.
    fn audit_bound_in(&self, b: &HoldBinding, sys: &Path, proc_fs: &Path, dev_root: &Path, devno_of: DevnoOf) -> Result<(), String> {
        let now = inspect_block_safety(sys, proc_fs, dev_root, &b.dev)?;
        let base = &b.baseline;
        let name = b.dev.dev_path.display();
        if now.mounted {
            return Err(format!("Refused: {name} is mounted."));
        }
        if now.is_boot_system_paging || now.mount_or_swap_volume {
            return Err(format!("Refused: {name} is boot, system or paging, or has a formatted volume."));
        }
        if (now.has_partitions && !base.has_partitions) || (now.has_holders && !base.has_holders) {
            return Err(format!("Refused: a partition or holder appeared on {name} since the hold was taken."));
        }
        if let Some(why) = related_drift(base, &now, &b.dev.name) {
            return Err(why);
        }
        // The device set is the baseline's together with the current audit's: a device that left since the hold was taken still counts.
        let mut block = now.related_devnos.clone();
        block.extend(base.related_devnos.iter().copied());
        let holders = holder_devnos(sys, &b.dev.name, &block)?;
        let scan = scan_proc_fds_with(proc_fs, &holders.devnos, (std::process::id(), self.file.as_ref().map(AsRawFd::as_raw_fd), crate::purge::linux_dev::sending_fd()), PROC_SCAN_BUDGET, Arc::new(devno_of));
        if let Some(why) = fd_scan_refusal(&scan, running_as_root()) {
            let note = holders.note.map(|n| format!(" Holder scan: {n}.")).unwrap_or_default();
            return Err(format!("Refused: {name} is not free: {why}.{note}"));
        }
        Ok(())
    }
    /// Keeps raw writes to this device refused for the rest of the process, and records why.
    fn note_refusal(&self, why: &str) {
        if let Some(path) = &self.held {
            mark_format_unverified(path);
        }
        let mut r = self.refusal.lock().unwrap_or_else(|e| e.into_inner());
        if r.is_none() {
            *r = Some(why.to_string());
        }
    }
    /// Nothing is held offline on Linux (the exclusive open is the hold).
    #[allow(dead_code)] // no caller in the tree yet
    pub fn holds_offline(&self) -> bool {
        false
    }
    /// Reads the held device's first and last MiB through the held fd and records any known signature for the write
    /// gate (`require_coordinator_hold`). Reads are not refused here; only writes are. An unreadable device is an error.
    pub(crate) fn audit_signatures(&self) -> Result<Option<&'static str>, String> {
        let disk = self.binding().map(|b| b.dev.name);
        self.audit_signatures_of(Path::new("/sys/block"), disk.as_deref())
    }
    /// The signatures of the held device for the disk named `disk` under `sys_block`: the whole disk's first and last MiB, and each
    /// partition's first MiB (its extent from sysfs). Recorded for the write gate.
    pub(crate) fn audit_signatures_of(&self, sys_block: &Path, disk: Option<&str>) -> Result<Option<&'static str>, String> {
        use std::os::unix::fs::FileExt;
        let f = self.file.as_ref().ok_or("Refused: the coordinator hold has no open handle to audit.")?;
        let whole = held_signature(f)?;
        let extents = match disk {
            Some(d) => partition_extents(sys_block, d)?,
            None => Vec::new(),
        };
        let inside = partition_signatures(&extents, |off, len| {
            let mut buf = vec![0u8; len];
            f.read_exact_at(&mut buf, off).map_err(|e| format!("Refused: could not read a partition's first MiB for signatures: {e}"))?;
            Ok(buf)
        })?;
        let mut all: Vec<&'static str> = whole.into_iter().collect();
        all.extend(inside);
        let sig = combine_signatures(&all);
        if let Some(p) = &self.held {
            set_coordinator_signature(p, sig);
        }
        Ok(sig)
    }
    /// The run is over. With every worker's I/O proven finished, the exclusive open is closed and the device is free. With
    /// `workers_unproven` (a worker's ring could not be proven drained, so the kernel may still be doing its I/O), the hold
    /// is kept on purpose: the handle is leaked (fd open, O_EXCL kept, registry entry kept), so no other open can claim the
    /// device and no write is planned on it. The error is the result note: the hold stays until MapIO restarts.
    pub fn release(mut self, workers_unproven: bool) -> Result<(), String> {
        let format_hold = self.format_hold_set();
        if !workers_unproven && !format_hold {
            return Ok(());
        }
        let path = self.held.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
        if format_hold && !workers_unproven {
            let note = self.refusal.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_default();
            let serial = self.binding().map(|b| b.serial).unwrap_or_default();
            keep_hold(self.take_all());
            return Err(format!(
                "The exclusive hold on {path} is kept, not released: an erase may have changed the disk and its state is not verified ({note}). {}",
                super::format_hold::verify_advice(&serial)
            ));
        }
        self.held.take();
        if let Some(f) = self.file.take() {
            std::mem::forget(f);
        }
        Err(format!(
            "The exclusive hold on {path} is kept, not released: a benchmark worker's I/O could not be confirmed finished, so the kernel may still be writing to it. Restart MapIO to release the device."
        ))
    }
}
impl Drop for VolumeLocks {
    /// Dropping the hold releases it, unless a panic is unwinding or a Format hold is recorded: the workers may still be doing
    /// I/O, or the drive's state is not verified, so the hold is kept the same way `release(true)` keeps it.
    fn drop(&mut self) {
        if self.format_hold_set() && !std::thread::panicking() {
            keep_hold(self.take_all());
            return;
        }
        if std::thread::panicking() || self.format_hold_set() {
            if let Some(f) = self.file.take() {
                std::mem::forget(f);
            }
            self.held.take();
            return;
        }
        if let Some(p) = self.held.take() {
            release_coordinator_hold(&p);
        }
    }
}

/// The Linux device under the format hold: the coordinator's held namespace. Every read goes through the held fd, and the
/// media hold's marker goes through the persisted marker store. The Format itself is an admin command on the controller's
/// character device; the namespace's O_EXCL open does not gate that command. The hold keeps other exclusive openers off the
/// namespace for the run, and this impl checks the namespace (name, handle, audit) before the command is sent.
impl super::format_hold::FormatHoldDevice for VolumeLocks {
    fn is_held(&self) -> bool {
        self.file.is_some() && self.o_excl && self.binding().is_some()
    }
    fn prior_refusal(&self) -> Option<String> {
        if self.format_hold_set() {
            return Some("Refused: a media hold is already recorded for this namespace in this process; nothing was sent.".into());
        }
        if self.held.as_deref().is_some_and(format_unverified) {
            return Some("Refused: a secure erase on this namespace was sent earlier in this process and its readback did not verify; nothing was sent.".into());
        }
        None
    }
    fn pre_send_check(&self) -> Result<(), String> {
        self.pre_send_check_in(Path::new("/sys"), Path::new("/proc"), Path::new("/dev"), production_devno_of, verify_live_fd, held_nsid)
    }
    fn block_bytes(&self) -> Result<u32, String> {
        let f = self.file.as_ref().ok_or("the hold has no open handle")?;
        let mut bytes: u32 = 0;
        const BLKSSZGET: libc::c_ulong = 0x0000_1268;
        // SAFETY: BLKSSZGET writes one int into `bytes`, which outlives the call; the fd is owned by `f`.
        if unsafe { libc::ioctl(f.as_raw_fd(), BLKSSZGET as _, &mut bytes) } != 0 {
            return Err(format!("BLKSSZGET failed ({})", std::io::Error::last_os_error()));
        }
        Ok(bytes)
    }
    fn capacity_bytes(&self) -> Result<u64, String> {
        let f = self.file.as_ref().ok_or("the hold has no open handle")?;
        let mut bytes: u64 = 0;
        // SAFETY: BLKGETSIZE64 writes one u64 into `bytes`, which outlives the call; the fd is owned by `f`.
        if unsafe { libc::ioctl(f.as_raw_fd(), BLKGETSIZE64 as _, &mut bytes) } != 0 {
            return Err(format!("BLKGETSIZE64 failed ({})", std::io::Error::last_os_error()));
        }
        Ok(bytes)
    }
    fn rescan_controller(&self) -> Result<String, String> {
        let b = self.binding().ok_or("the hold has no bound device identity")?;
        let (ctrl, _) = admin::controller_of_namespace(Path::new("/sys/block"), &b.dev.name)?;
        // The NVMe rescan only queues a namespace scan, so the readback decides; a failure to rescan is a note, not an error.
        let note = match OpenOptions::new().read(true).open(format!("/dev/{ctrl}")) {
            Ok(c) => {
                // SAFETY: NVME_IOCTL_RESCAN takes no argument; the fd is the controller of the namespace this run holds.
                if unsafe { libc::ioctl(c.as_raw_fd(), admin::NVME_IOCTL_RESCAN as _) } < 0 {
                    format!("NVME_IOCTL_RESCAN failed ({})", std::io::Error::last_os_error())
                } else {
                    "NVME_IOCTL_RESCAN queued".to_string()
                }
            }
            Err(e) => format!("the controller was not opened for the rescan ({e})"),
        };
        Ok(format!("{}: {note}", b.dev.name))
    }
    fn reread_partitions(&self) -> Result<(), String> {
        let b = self.binding().ok_or("the hold has no bound device identity")?;
        let f = self.file.as_ref().ok_or("the hold has no open handle")?;
        // The erase went past the page cache, which still holds the first and last MiB the lock's audit read: drop those pages, or
        // the signature check after this would find the old partition table.
        const BLKFLSBUF: libc::c_ulong = 0x1261; // _IO(0x12, 97)
        // SAFETY: BLKFLSBUF takes no argument; the fd is the namespace this run holds.
        if unsafe { libc::ioctl(f.as_raw_fd(), BLKFLSBUF as _, 0) } < 0 {
            return Err(format!("{}: BLKFLSBUF failed ({})", b.dev.name, std::io::Error::last_os_error()));
        }
        // SAFETY: BLKRRPART takes no argument; the fd is the namespace this run holds.
        if unsafe { libc::ioctl(f.as_raw_fd(), admin::BLKRRPART as _) } < 0 {
            return Err(format!("{}: BLKRRPART failed ({})", b.dev.name, std::io::Error::last_os_error()));
        }
        Ok(())
    }
    fn identify(&self) -> Result<(String, u8, u32, u64), String> {
        held_namespace_identify(self)
    }
    fn post_send_audit(&self) -> Result<(), String> {
        let b = self.binding().ok_or("the hold has no bound device identity")?;
        self.audit_bound(&b)
    }
    fn post_send_signature(&self) -> Result<Option<&'static str>, String> {
        self.audit_signatures()
    }
    fn bound_serial(&self) -> Option<String> {
        self.binding().map(|b| b.serial)
    }
    fn record_hold(&self, hold: super::offline::HoldReason, want: Option<&super::offline::Want>) -> Result<super::format_hold::HoldToken, String> {
        self.binding().ok_or("the hold has no bound device identity")?;
        self.record_hold_inner(hold, want)?.ok_or_else(|| "no marker was written".to_string())
    }
    fn clear_hold(&self, token: &super::format_hold::HoldToken) -> Result<(), String> {
        self.clear_hold_token(token)
    }
    fn refuse_writes(&self, why: &str) {
        self.note_refusal(why);
    }
    fn pause(&self, d: std::time::Duration) {
        std::thread::sleep(d);
    }
}

/// Device paths whose format readback did not verify, for the rest of this process. A raw write to one of them is refused even
/// while its hold is registered, because the drive's sector size or identity is not known to match what was asked for.
static FORMAT_UNVERIFIED: std::sync::Mutex<std::collections::BTreeSet<PathBuf>> = std::sync::Mutex::new(std::collections::BTreeSet::new());

fn mark_format_unverified(path: &Path) {
    FORMAT_UNVERIFIED.lock().unwrap_or_else(|e| e.into_inner()).insert(path.to_path_buf());
}

fn format_unverified(path: &Path) -> bool {
    FORMAT_UNVERIFIED.lock().unwrap_or_else(|e| e.into_inner()).contains(path)
}

/// The persisted media-hold markers. The folder is `data_dir()/offline-markers` (`/var/lib/mapio` for root), the same
/// marker format the Windows folder uses. A folder that is a link, not owned by this account or by root, or writable by
/// others is refused: a marker there steers what this process refuses to run on.
pub(crate) fn marker_store() -> Result<super::offline::FileMarkers, String> {
    let dir = crate::bench::profile_guard::data_dir().join("offline-markers");
    match std::fs::symlink_metadata(&dir) {
        Ok(m) => {
            use std::os::unix::fs::MetadataExt;
            // SAFETY: geteuid takes no arguments and cannot fail.
            let euid = unsafe { libc::geteuid() };
            if m.file_type().is_symlink() || !m.is_dir() {
                return Err(format!("{} is not a plain folder", dir.display()));
            }
            if (m.uid() != euid && m.uid() != 0) || m.mode() & 0o022 != 0 {
                return Err(format!("{} is not owned by this account or is writable by others", dir.display()));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("{}: {e}", dir.display())),
    }
    Ok(super::offline::FileMarkers::new(dir))
}

/// This boot's id (`/proc/sys/kernel/random/boot_id`), or `None` when it cannot be read.
fn read_boot_id() -> Option<String> {
    std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// A process's start time (`/proc/<pid>/stat` field 22), or `None` when it cannot be read.
fn read_proc_start(pid: u32) -> Option<u64> {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).ok().and_then(|t| parse_proc_start(&t))
}

/// The start time from a `/proc/<pid>/stat` line. The command name is in parentheses and may hold spaces, so the fields are
/// counted from its last `)`: field 3 (state) is the first after it, and field 22 is the twentieth.
pub(crate) fn parse_proc_start(stat: &str) -> Option<u64> {
    let rest = stat.rsplit_once(')')?.1;
    rest.split_whitespace().nth(19)?.parse().ok()
}

/// Whether the writer of a marker is gone. Only proof counts: a different boot id (the machine rebooted since the write), or the
/// recorded pid now belonging to another process (a different start time). A marker with pid 0, a marker with no recorded boot id
/// or start time, and any unreadable process entry (an ESRCH included) count as alive, so the marker stays.
pub(crate) fn writer_gone_by(m: &super::offline::Marker, boot_now: Option<&str>, start_now: Option<u64>) -> bool {
    if m.pid == 0 {
        return false;
    }
    if !m.boot_id.is_empty() && boot_now.is_some_and(|b| b != m.boot_id) {
        return true;
    }
    if m.proc_start != 0 && start_now.is_some_and(|s| s != m.proc_start) {
        return true;
    }
    false
}

/// Whether `on_disk` was written by the writer `pid` started at `started_ms`.
pub(crate) fn same_writer_as(on_disk: &super::offline::Marker, pid: u32, started_ms: u64) -> bool {
    on_disk.pid == pid && on_disk.started_ms == started_ms
}

/// `writer_gone_by` with this machine's boot id and the marker's pid read now.
fn writer_gone(m: &super::offline::Marker) -> bool {
    writer_gone_by(m, read_boot_id().as_deref(), read_proc_start(m.pid))
}

fn held_namespace_identify(lock: &VolumeLocks) -> Result<(String, u8, u32, u64), String> {
    let b = lock.binding().ok_or("the hold has no bound device identity")?;
    let nsid = lock.held_nsid_of()?;
    let (ctrl, _) = admin::controller_of_namespace(Path::new("/sys/block"), &b.dev.name)?;
    crate::purge::linux_dev::identify_namespace_at(&format!("/dev/{ctrl}"), nsid)
}

fn append_recovery_line(dir: &Path, line: &str) -> Result<(), String> {
    use std::io::Write;
    let path = dir.join("recovery.log");
    let created = !path.exists();
    let mut f = OpenOptions::new().create(true).append(true).open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    f.write_all(line.as_bytes()).and_then(|()| f.sync_all()).map_err(|e| format!("{}: {e}", path.display()))?;
    if created {
        std::fs::File::open(dir).and_then(|d| d.sync_all()).map_err(|e| format!("{}: could not sync the folder: {e}", dir.display()))?;
    }
    Ok(())
}

/// The user's Verify after an erase that was not proven: the disk is held (the hold this process kept, or a new one when the run
/// that wrote the marker is gone), and its identity, size and, after a Sanitize, the Sanitize Status log are read. Only a pass removes the
/// marker and frees the disk. The text is there when the disk is fine but the erase is not proven.
pub(crate) fn verify_held_disk(serial: &str) -> Result<Option<String>, String> {
    use super::offline::MarkerStore;
    let store = marker_store()?;
    let _serial = store.lock(serial)?.ok_or_else(|| format!("another process holds the marker lock for {serial}; nothing was changed"))?;
    let (path, marker) = store.locate(serial)?.ok_or_else(|| format!("no marker is recorded for serial {serial}; nothing was changed"))?;
    let lock = match take_kept(&marker.serial) {
        Some(l) => l,
        None => {
            if !writer_gone(&marker) {
                return Err(format!("the run that wrote the marker for {serial} may still be running; check again after MapIO is restarted"));
            }
            let names: Vec<String> = crate::probe::serial_guard::linux_disk_ids(Path::new("/sys/block"))?
                .into_iter()
                .filter(|(_, d)| same_serial(&d.serial, &marker.serial))
                .map(|(n, _)| n)
                .collect();
            let [name] = names.as_slice() else {
                return Err(format!("{} disks report serial {serial}, not one; the marker is kept", names.len()));
            };
            // While a Sanitize runs, the drive refuses the reads the hold's audit needs: its log says so first.
            sanitize_log_verdict(&marker, name)?;
            let dev = resolve_named_namespace(Path::new("/sys"), Path::new("/dev"), name, &marker.serial)?;
            let roots = LockRoots { root: Path::new("/"), sys: Path::new("/sys"), proc_fs: Path::new("/proc"), dev_root: Path::new("/dev"), store: &store, devno_of: production_devno_of, verify_identity: verify_live_fd };
            hold_audited_dev_in(roots, dev, &marker.serial, true, true)?
        }
    };
    match check_held_marker(&lock, &marker) {
        Ok(note) => {
            clear_verified_marker(&lock, &path, &marker, &store)?;
            Ok(note)
        }
        // Dropping the lock keeps it when its erase is still open, and frees one taken only for this check.
        Err(e) => Err(format!("MapIO's check of the disk with serial {serial} did not pass ({e}); the marker is kept")),
    }
}

/// After a Sanitize: what the Sanitize Status log says about it now. Nothing for a Format.
fn sanitize_log_verdict(marker: &super::offline::Marker, name: &str) -> Result<Option<String>, String> {
    if marker.hold.as_deref() != Some("sanitize") {
        return Ok(None);
    }
    let (ctrl, _) = admin::controller_of_namespace(Path::new("/sys/block"), name)?;
    crate::purge::linux_dev::sanitize_after_hold_at(&format!("/dev/{ctrl}"), marker.sanitize.as_ref())
}

fn check_held_marker(lock: &VolumeLocks, marker: &super::offline::Marker) -> Result<Option<String>, String> {
    use super::format_hold::FormatHoldDevice;
    let name = lock.bound_namespace().ok_or("the hold has no bound device identity")?;
    let note = sanitize_log_verdict(marker, &name)?;
    lock.pre_send_check()?;
    lock.reread_partitions()?;
    let held_nsid = lock.held_nsid_of()?;
    let (serial, lbaf, data_bytes, nsze) = held_namespace_identify(lock)?;
    let facts = super::format_hold::RecoveryFacts { held_nsid, identify: (serial.as_str(), lbaf, data_bytes), nsze, block_bytes: lock.block_bytes()?, capacity: lock.capacity_bytes()? };
    super::format_hold::verify_outcome(marker, &facts)?;
    Ok(super::offline::proof_note(marker.hold.as_deref(), note))
}

/// Removes a marker whose disk passed the user's Verify, with the decision logged first, and lets the hold end normally.
fn clear_verified_marker(lock: &VolumeLocks, path: &Path, marker: &super::offline::Marker, store: &super::offline::FileMarkers) -> Result<(), String> {
    let now = super::offline::now_ms();
    let what = marker.hold.as_deref().unwrap_or("unknown");
    append_recovery_line(store.dir(), &format!("{now} intent: clearing the {what} marker for serial {} after the user's Verify passed, file {}\n", marker.serial, path.display()))
        .map_err(|e| format!("the check passed, but the decision could not be logged, so the marker for {} is kept: {e}", marker.serial))?;
    store.remove_at(path).map_err(|e| format!("the check passed, but the marker for {} could not be removed ({e})", marker.serial))?;
    if let Err(e) = append_recovery_line(store.dir(), &format!("{now} removed the {what} marker for serial {}\n", marker.serial)) {
        eprintln!("warning: the removal of the marker for {} is not logged ({e}); the marker is gone", marker.serial);
    }
    if let Some(p) = &lock.held {
        FORMAT_UNVERIFIED.lock().unwrap_or_else(|e| e.into_inner()).remove(p);
    }
    *lock.format_hold.lock().unwrap_or_else(|e| e.into_inner()) = None;
    Ok(())
}

fn recover_stale_marker(
    lock: &VolumeLocks,
    path: &Path,
    checked: &super::offline::Marker,
    store: &super::offline::FileMarkers,
) -> Result<(), String> {
    use super::format_hold::FormatHoldDevice;
    let gone = writer_gone(checked);
    let held_nsid = lock.held_nsid_of().map_err(|e| format!("Refused: the marker for {} is kept; {e}", checked.serial))?;
    let (serial, lbaf, data_bytes, nsze) =
        held_namespace_identify(lock).map_err(|e| format!("Refused: the marker for {} is kept; its namespace could not be read back ({e}).", checked.serial))?;
    let block_bytes = lock.block_bytes().map_err(|e| format!("Refused: the marker for {} is kept; the block size could not be read ({e}).", checked.serial))?;
    let capacity = lock.capacity_bytes().map_err(|e| format!("Refused: the marker for {} is kept; the capacity could not be read ({e}).", checked.serial))?;
    super::format_hold::recovery_outcome(
        checked,
        gone,
        &super::format_hold::RecoveryFacts { held_nsid, identify: (serial.as_str(), lbaf, data_bytes), nsze, block_bytes, capacity },
    )?;
    let writer = format!("writer pid {} (gone), started_ms {}", checked.pid, checked.started_ms);
    let now = super::offline::now_ms();
    // The intent is logged before the removal. Without a record of the decision the marker is kept.
    append_recovery_line(
        store.dir(),
        &format!("{now} intent: clearing the stale secure erase marker for serial {}: {writer}, namespace {held_nsid}, file {}\n", checked.serial, path.display()),
    )
    .map_err(|e| format!("Refused: the intent could not be logged, so the marker for {} is kept: {e}", checked.serial))?;
    store.remove_at(path).map_err(|e| format!("Refused: the marker for {} could not be removed ({e}); its intent is logged.", checked.serial))?;
    // The marker is gone, so a failed log line after the removal is a warning, not a refusal.
    if let Err(e) = append_recovery_line(store.dir(), &format!("{now} removed the stale secure erase marker for serial {}: {writer}\n", checked.serial)) {
        eprintln!("warning: the removal of the stale secure erase marker for {} is not logged ({e}); the marker is gone", checked.serial);
    }
    Ok(())
}

/// What the read-only /proc scan found: other processes with a device of the disk, its partitions, the controller or the
/// namespace's generic node open; the open-file entries it could not read (a process of another user, or a directory it may
/// not list); whether the scan ran out of its time budget; and, when a helper missed its deadline, `stuck`: the read that is
/// still blocked in the kernel, named by pid, fd and target.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct FdScan {
    pub(crate) holders: Vec<String>,
    pub(crate) unchecked: u32,
    pub(crate) timed_out: bool,
    pub(crate) stuck: Option<String>,
}

/// The time budget of one `/proc` scan. A scan that runs past it refuses: the rest of the processes were not checked.
pub(crate) const PROC_SCAN_BUDGET: Duration = Duration::from_secs(5);

/// Reports the device number of a path: `Ok(None)` for a path that is not a block or character device. `Err` is the stat's own
/// error and always counts as unchecked. It runs on a helper thread, so it is
/// `Send + Sync`.
pub(crate) type DevnoClassifier = dyn Fn(&Path) -> Result<Option<(u32, u32)>, std::io::Error> + Send + Sync;
/// The device-number classifier as a plain function, for the production and fixture roots of the lock.
pub(crate) type DevnoOf = fn(&Path) -> Result<Option<(u32, u32)>, std::io::Error>;
/// The live-fd identity check (`verify_live_fd` in production). A seam for the tests, which use a regular file as the device.
pub(crate) type VerifyFd = fn(RawFd, &CanonicalBlockDev, &str) -> Result<(), String>;
/// The namespace id of a held handle (`held_nsid` in production, `NVME_IOCTL_ID`). A seam for the tests, whose device is a regular file.
pub(crate) type NsidOf = fn(&File) -> Result<u32, String>;

/// Why a bounded call returned no value.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum BoundedError {
    /// The deadline passed. The helper thread stays blocked in the kernel and is abandoned.
    TimedOut,
    /// An abandoned helper is still blocked, or the lock that serialises the calls stayed taken past the deadline: no helper started.
    Busy,
    /// The helper could not be started, or it panicked.
    Failed(String),
}

/// A helper that missed its deadline: the label of its call and the flag its thread sets when the call returns.
#[derive(Debug)]
struct Abandoned {
    done: Arc<std::sync::atomic::AtomicBool>,
    label: String,
}

/// Runs the blocking reads of a scan (a descriptor stat) on a helper thread, each with its own deadline. One helper
/// at a time: a call that misses its deadline abandons its thread, which may stay blocked in the kernel. While an abandoned thread is
/// still running, every later call reports `Busy` and starts no thread. The lock is held for the whole call, so calls do not overlap;
/// waiting for it counts against the call's deadline, so a call that cannot take the lock in time is `Busy` as well.
#[derive(Debug)]
pub(crate) struct Probe {
    abandoned: std::sync::Mutex<Option<Abandoned>>,
}

/// The probe that production scans share. Tests that need an abandoned helper use their own `Probe`.
pub(crate) static PROBE: Probe = Probe::new();

impl Probe {
    pub(crate) const fn new() -> Probe {
        Probe { abandoned: std::sync::Mutex::new(None) }
    }

    /// Runs `job` on a helper thread and waits at most `deadline` (the lock wait included) for its value. `label` names the call
    /// in the refusal when the helper is abandoned.
    pub(crate) fn run<T: Send + 'static>(&self, deadline: Duration, label: &str, job: impl FnOnce() -> T + Send + 'static) -> Result<T, BoundedError> {
        use std::sync::atomic::{AtomicBool, Ordering};
        let wait_until = std::time::Instant::now() + deadline;
        let mut slot = loop {
            match self.abandoned.try_lock() {
                Ok(guard) => break guard,
                Err(std::sync::TryLockError::Poisoned(e)) => break e.into_inner(),
                Err(std::sync::TryLockError::WouldBlock) => {
                    if std::time::Instant::now() >= wait_until {
                        return Err(BoundedError::Busy);
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        };
        if let Some(a) = slot.as_ref() {
            if !a.done.load(Ordering::Acquire) {
                return Err(BoundedError::Busy);
            }
            *slot = None;
        }
        let done = std::sync::Arc::new(AtomicBool::new(false));
        let flag = done.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let spawned = std::thread::Builder::new().spawn(move || {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
            flag.store(true, Ordering::Release);
            let _ = tx.send(r);
        });
        if let Err(e) = spawned {
            return Err(BoundedError::Failed(e.to_string()));
        }
        let remaining = wait_until.saturating_duration_since(std::time::Instant::now());
        match rx.recv_timeout(remaining) {
            Ok(Ok(v)) => Ok(v),
            Ok(Err(_)) => Err(BoundedError::Failed("the helper panicked".into())),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                *slot = Some(Abandoned { done, label: label.to_string() });
                Err(BoundedError::TimedOut)
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(BoundedError::Failed("the helper ended without a value".into())),
        }
    }

    /// The label of the helper that is still blocked, if there is one. It never waits for the lock: `None` when the lock is taken.
    pub(crate) fn stuck_label(&self) -> Option<String> {
        use std::sync::atomic::Ordering;
        let slot = self.abandoned.try_lock().ok()?;
        slot.as_ref().filter(|a| !a.done.load(Ordering::Acquire)).map(|a| a.label.clone())
    }
}

/// The entries of a directory listing. An entry that cannot be read is counted as unchecked, never dropped.
fn listed<T>(items: impl Iterator<Item = std::io::Result<T>>, unchecked: &mut u32) -> Vec<T> {
    items
        .filter_map(|r| match r {
            Ok(v) => Some(v),
            Err(_) => {
                *unchecked += 1;
                None
            }
        })
        .collect()
}

/// The cause of a call the probe did not finish, naming the call (pid, fd and target) for the refusal.
fn stuck_cause(probe: &Probe, cause: BoundedError, own: &str) -> String {
    match cause {
        BoundedError::TimedOut => format!("the /proc read of {own} did not return within its deadline; its helper thread is still blocked in the kernel"),
        _ => match probe.stuck_label() {
            Some(blocked) => format!("the /proc read of {own} was not started because the read of {blocked} is still blocked in the kernel"),
            None => format!("the /proc read of {own} was not started because another read is still in progress"),
        },
    }
}

/// Scans `proc_root` for open files that `classify` reports as a device with one of `devnos`, using the production probe. See
/// `scan_proc_fds_in` for the rules.
pub(crate) fn scan_proc_fds_with(proc_root: &Path, devnos: &std::collections::BTreeSet<(u32, u32)>, own: (u32, Option<RawFd>, Option<RawFd>), budget: Duration, classify: Arc<DevnoClassifier>) -> FdScan {
    scan_proc_fds_in(proc_root, devnos, own, budget, classify, &PROBE)
}

/// Check each descriptor by device number. Even a nodev mount can have a device
/// opened before a remount. Every failed stat is unchecked. Only the exact
/// held namespace and active controller descriptors are exempt in this process.
///
/// The blocking reads run on `probe`'s helper with the remaining budget as their deadline. A missed deadline (or a call that is
/// refused because an earlier helper is still blocked) sets `timed_out` and `stuck`, naming the call, and stops the scan. The scan
/// therefore returns within the budget plus a small margin for the non-blocking steps (the listings and `readlink`). The check is
/// `>=`, so a zero budget is over budget before the first entry.
pub(crate) fn scan_proc_fds_in(
    proc_root: &Path,
    devnos: &std::collections::BTreeSet<(u32, u32)>,
    own: (u32, Option<RawFd>, Option<RawFd>),
    budget: Duration,
    classify: Arc<DevnoClassifier>,
    probe: &Probe,
) -> FdScan {
    let started = std::time::Instant::now();
    let mut out = FdScan::default();
    let left = || budget.saturating_sub(started.elapsed());
    let Ok(procs) = std::fs::read_dir(proc_root) else {
        out.unchecked += 1;
        return out;
    };
    for p in listed(procs, &mut out.unchecked) {
        if started.elapsed() >= budget {
            out.timed_out = true;
            return out;
        }
        let Some(pid) = p.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
        let pid_dir = p.path();
        let rd = match std::fs::read_dir(pid_dir.join("fd")) {
            Ok(rd) => rd,
            // A process that exited after the listing has no open files left to check.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                out.unchecked += 1;
                continue;
            }
        };
        for fd in listed(rd, &mut out.unchecked) {
            if started.elapsed() >= budget {
                out.timed_out = true;
                return out;
            }
            let fd_name = fd.file_name().to_string_lossy().into_owned();
            if pid == own.0 && fd_name.parse::<RawFd>().is_ok_and(|n| Some(n) == own.1 || Some(n) == own.2) {
                continue;
            }
            let fd_path = fd.path();
            // The link is read first: a link that is gone (the fd closed since the listing) has nothing to check.
            let target = match std::fs::read_link(&fd_path) {
                Ok(t) => t,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => {
                    out.unchecked += 1;
                    continue;
                }
            };
            let own = format!("pid {pid} fd {fd_name} ({})", target.display());
            let classify_fd = classify.clone();
            let probed = match probe.run(left(), &own, move || classify_fd(&fd_path)) {
                Ok(p) => p,
                Err(BoundedError::Failed(_)) => {
                    out.unchecked += 1;
                    continue;
                }
                Err(cause) => {
                    out.timed_out = true;
                    out.stuck = Some(stuck_cause(probe, cause, &own));
                    return out;
                }
            };
            match probed {
                Ok(Some(dn)) if devnos.contains(&dn) => out.holders.push(format!("pid {pid} fd {fd_name}")),
                Ok(_) => {}
                Err(_) => out.unchecked += 1,
            }
        }
    }
    out
}

/// The device numbers a holder of this namespace can show in `/proc/<pid>/fd`, matched by number and never by name. They are the
/// block devices in `block` (the disk and its partitions, from the audit), the controller's character node (its number is read
/// from `/sys/class/nvme/<ctrl>/dev`; the Format is sent through it), and the namespace's generic character nodes. A generic node
/// is included when its resolved sysfs parent is the controller and its `nsid` file names this namespace (or cannot be read), or
/// when it resolves under the controller's nvme-subsystem device (a multipath head). A generic node that cannot be resolved
/// refuses the set: its number is read through the same path, so it cannot be matched either. Zero or several matches do not
/// refuse: `note` says what was included and why.
#[derive(Debug)]
pub(crate) struct HolderSet {
    pub(crate) devnos: std::collections::BTreeSet<(u32, u32)>,
    pub(crate) note: Option<String>,
}

/// The device number of a sysfs node directory (its `dev` file), refused when it cannot be read.
fn entry_devno(dir: &Path) -> Result<(u32, u32), String> {
    read_sys_trimmed(&dir.join("dev"))
        .as_deref()
        .and_then(parse_devno)
        .ok_or_else(|| format!("Refused: the device number of {} could not be read for the holder scan.", dir.display()))
}

/// The nvme-subsystem device that lists controller `ctrl`: the `class/nvme-subsystem/<sub>/<ctrl>` link inside it names the same
/// controller directory. `None` when sysfs lists no such link.
fn controller_subsystem(sys: &Path, ctrl: &str) -> Option<PathBuf> {
    let ctrl_dir = std::fs::canonicalize(sys.join("class/nvme").join(ctrl)).ok()?;
    for entry in std::fs::read_dir(sys.join("class/nvme-subsystem")).ok()?.flatten() {
        let Ok(sub) = std::fs::canonicalize(entry.path()) else { continue };
        if std::fs::canonicalize(sub.join(ctrl)).ok().as_deref() == Some(ctrl_dir.as_path()) {
            return Some(sub);
        }
    }
    None
}

pub(crate) fn holder_devnos(sys: &Path, name: &str, block: &std::collections::BTreeSet<(u32, u32)>) -> Result<HolderSet, String> {
    let (ctrl, nsid) = admin::controller_of_namespace(&sys.join("block"), name).map_err(|e| format!("Refused: the holder scan could not name the controller of {name} ({e})."))?;
    let mut devnos = block.clone();
    let ctrl_dev = read_sys_trimmed(&sys.join("class/nvme").join(&ctrl).join("dev"))
        .as_deref()
        .and_then(parse_devno)
        .ok_or_else(|| format!("Refused: the holder scan could not read the device number of controller {ctrl} from sysfs."))?;
    devnos.insert(ctrl_dev);
    let subsystem = controller_subsystem(sys, &ctrl);
    let class = sys.join("class/nvme-generic");
    let entries = match std::fs::read_dir(&class) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let note = format!("there is no nvme-generic class in sysfs, so no generic node of namespace {nsid} on {ctrl} is checked");
            return Ok(HolderSet { devnos, note: Some(note) });
        }
        Err(e) => return Err(format!("Refused: the holder scan could not list {} ({e}).", class.display())),
    };
    let (mut included, mut unknown_nsid, mut multipath) = (0u32, 0u32, 0u32);
    for entry in entries {
        let entry = entry.map_err(|e| format!("Refused: the holder scan could not list {} ({e}).", class.display()))?;
        // A node that cannot be resolved cannot be placed, and its number is read through the same path, so the set is refused:
        // a node that might be this namespace's is never guessed at.
        let canon = std::fs::canonicalize(entry.path()).map_err(|e| format!("Refused: {} could not be placed in sysfs for the holder scan ({e}).", entry.path().display()))?;
        let under_controller = canon.parent().and_then(|p| p.file_name()).and_then(|n| n.to_str()) == Some(ctrl.as_str());
        if !under_controller {
            let parent = canon.parent().and_then(Path::file_name).and_then(|n| n.to_str()).unwrap_or_default();
            if parent.strip_prefix("nvme").is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())) {
                continue; // a different controller
            }
            let sub = subsystem.as_ref().ok_or_else(|| format!("Refused: cannot resolve the subsystem of {ctrl} to place {}.", canon.display()))?;
            if canon.starts_with(sub) {
                devnos.insert(entry_devno(&canon)?);
                multipath += 1;
            }
            continue;
        }
        match read_sys_trimmed(&canon.join("nsid")).and_then(|s| s.parse::<u32>().ok()) {
            Some(n) if n != nsid => continue,
            Some(_) => {}
            None => unknown_nsid += 1,
        }
        devnos.insert(entry_devno(&canon)?);
        included += 1;
    }
    let mut notes = Vec::new();
    if included == 0 {
        notes.push(format!("no generic node of {ctrl} for namespace {nsid} was found in sysfs; only the controller and the block devices are checked"));
    } else if included > 1 {
        notes.push(format!("{included} generic nodes of {ctrl} are included, because their nsid matches or cannot be read; all are checked"));
    }
    if unknown_nsid > 0 {
        notes.push(format!("the nsid of {unknown_nsid} generic node(s) of {ctrl} could not be read, so they are included"));
    }
    if multipath > 0 {
        notes.push(format!("{multipath} generic node(s) under the nvme-subsystem device of {ctrl} are included by number (multipath)"));
    }
    let note = (!notes.is_empty()).then(|| notes.join("; "));
    Ok(HolderSet { devnos, note })
}

/// Whether this process runs as root. A root scan that cannot read a `/proc` entry is a fault of the host, not of the user.
fn running_as_root() -> bool {
    // SAFETY: geteuid takes no arguments and cannot fail.
    unsafe { libc::geteuid() == 0 }
}

/// The (major, minor) of a Linux `dev_t`, decoded as the kernel encodes it (glibc `gnu_dev_major` and `gnu_dev_minor` layout).
pub(crate) fn devno_of(rdev: u64) -> (u32, u32) {
    let major = (((rdev >> 8) & 0xfff) | ((rdev >> 32) & !0xfff)) as u32;
    let minor = ((rdev & 0xff) | ((rdev >> 12) & !0xff)) as u32;
    (major, minor)
}

/// The device number of `path` when it is a block or a character device (the controller and generic nodes are character
/// devices). `Ok(None)` for anything else, and for a path that is already gone. Any other stat error is returned as it is.
pub(crate) fn production_devno_of(path: &Path) -> Result<Option<(u32, u32)>, std::io::Error> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    match std::fs::metadata(path) {
        Ok(m) => {
            let ft = m.file_type();
            Ok((ft.is_block_device() || ft.is_char_device()).then(|| devno_of(m.rdev())))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Why a `/proc` scan refuses, or `None` when it found nothing it could not rule out. `root` says whether this process runs as
/// root: an unreadable entry is named as a host fault under root and as a limit of the user's rights otherwise. Both refuse.
/// A read still blocked in the kernel is named with its pid, fd and target, and the refusal says that every later scan in this
/// process is refused until that read returns or MapIO restarts.
pub(crate) fn fd_scan_refusal(scan: &FdScan, root: bool) -> Option<String> {
    if !scan.holders.is_empty() {
        return Some(format!("another process holds the disk, its partitions, the controller or the namespace node open ({})", scan.holders.join(", ")));
    }
    if let Some(stuck) = &scan.stuck {
        return Some(format!("{stuck}, so no other holder can be ruled out; every later scan in this process is refused until that blocked read returns or MapIO restarts"));
    }
    if scan.timed_out {
        return Some(format!(
            "the /proc scan ran over its {} s budget before every process was checked, so no other holder can be ruled out",
            PROC_SCAN_BUDGET.as_secs()
        ));
    }
    if scan.unchecked > 0 {
        return Some(if root {
            format!("{} open-file entries could not be read even as root, so no other holder can be ruled out", scan.unchecked)
        } else {
            format!(
                "{} open-file entries of other users' processes could not be read (MapIO is not running as root), so no other holder can be ruled out",
                scan.unchecked
            )
        });
    }
    None
}

/// Device paths whose coordinator handle (O_EXCL, or the flock test stand-in) is live in this process, with the known
/// signature found on the device through that handle (`None`: none found, or not yet audited). A raw write is planned
/// only for a path in this map, so worker write fds exist only while the coordinator holds the device.
static COORDINATOR_HOLDS: std::sync::Mutex<std::collections::BTreeMap<PathBuf, Option<&'static str>>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

fn register_coordinator_hold(dev_path: &Path) {
    COORDINATOR_HOLDS.lock().unwrap_or_else(|e| e.into_inner()).insert(dev_path.to_path_buf(), None);
}

fn release_coordinator_hold(dev_path: &Path) {
    COORDINATOR_HOLDS.lock().unwrap_or_else(|e| e.into_inner()).remove(dev_path);
}

fn set_coordinator_signature(dev_path: &Path, sig: Option<&'static str>) {
    if let Some(s) = COORDINATOR_HOLDS.lock().unwrap_or_else(|e| e.into_inner()).get_mut(dev_path) {
        *s = sig;
    }
}

/// Refuses a raw open unless the coordinator of this run holds `dev_path` (the O_EXCL handle, registered at acquire).
/// A write is refused too when the held device carries a known signature (the audit found it; the message names it).
pub(crate) fn require_coordinator_hold(dev_path: &Path, write: bool) -> std::io::Result<()> {
    let sig = match COORDINATOR_HOLDS.lock().unwrap_or_else(|e| e.into_inner()).get(dev_path) {
        Some(sig) => *sig,
        None => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!(
                    "Refused: no coordinator exclusive hold on {}; raw access opens only while the run holds the device with O_EXCL.",
                    dev_path.display()
                ),
            ))
        }
    };
    if write && format_unverified(dev_path) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("Refused: a secure erase on {} was sent and its readback did not verify; raw writes are refused for the rest of this process.", dev_path.display()),
        ));
    }
    match sig {
        Some(name) if write => Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!(
                "Refused: {} carries a {name} signature (first or last MiB); raw writes need an unpartitioned or RAW disk with no filesystem or volume signature. Wipe it first.",
                dev_path.display()
            ),
        )),
        _ => Ok(()),
    }
}

/// Bytes of the first and the last window of a device the signature audit reads.
pub(crate) const SIGNATURE_WINDOW: usize = 1 << 20;

/// Known filesystem, volume-manager, RAID, swap and ZFS signatures in the first and last MiB of a device. `head` is
/// bytes `[0, head.len())` and `tail` is bytes `[dev_len - tail.len(), dev_len)`. Pure: no I/O. Returns the first
/// signature found, by name; `None` when none is known (unknown is not the same as clean, so the caller says so).
pub(crate) fn find_signature(head: &[u8], tail: &[u8], dev_len: u64) -> Option<&'static str> {
    let at = |buf: &[u8], off: usize, pat: &[u8]| buf.get(off..off + pat.len()).is_some_and(|s| s == pat);
    // GPT: primary header at LBA 1; the backup header is the last LBA, inside the tail window.
    if at(head, 512, b"EFI PART") {
        return Some("GPT partition table");
    }
    if tail.len() >= 512 && at(tail, tail.len() - 512, b"EFI PART") {
        return Some("GPT backup header");
    }
    // FAT12/16 and FAT32: the OEM-name strings at 54 and 82, with the boot signature. Checked before MBR (boot code).
    if (at(head, 54, b"FAT") || at(head, 82, b"FAT32")) && at(head, 510, &[0x55, 0xAA]) {
        return Some("FAT filesystem");
    }
    // MBR: 0x55AA and at least one entry with a 0x00/0x80 status, a partition type and a start sector.
    if at(head, 510, &[0x55, 0xAA]) {
        let entry = |i: usize| 446 + 16 * i;
        let real = (0..4).any(|i| {
            let e = entry(i);
            matches!(head.get(e), Some(0x00 | 0x80)) && head.get(e + 4).is_some_and(|&t| t != 0) && head.get(e + 8..e + 16).is_some_and(|s| s.iter().any(|&b| b != 0))
        });
        if real {
            return Some("MBR partition table");
        }
    }
    if at(head, 0, b"XFSB") {
        return Some("XFS filesystem");
    }
    if at(head, 0, b"LUKS\xba\xbe") {
        return Some("LUKS volume");
    }
    // ext2/3/4: s_magic 0xEF53 (little endian) at 1024 + 56.
    if at(head, 1080, &[0x53, 0xEF]) {
        return Some("ext2/3/4 filesystem");
    }
    if at(head, 65600, b"_BHRfS_M") {
        return Some("btrfs filesystem");
    }
    if at(head, 3, b"NTFS    ") {
        return Some("NTFS filesystem");
    }
    // LVM2: the label ("LABELONE") is in one of the first four sectors.
    if (0..4).any(|s| at(head, 512 * s, b"LABELONE")) {
        return Some("LVM2 physical volume");
    }
    // Swap: SWAPSPACE2 ends the first page (pagesize - 10).
    if [4096usize, 8192, 16384, 65536].iter().any(|&ps| at(head, ps - 10, b"SWAPSPACE2")) {
        return Some("swap space");
    }
    // Linux md superblock 0xa92b4efc (little endian) at a 4 KiB-aligned absolute offset: 4 KiB (1.2), or near the end (1.0).
    let md = [0xfc, 0x4e, 0x2b, 0xa9];
    let tail_start = dev_len.saturating_sub(tail.len() as u64);
    let aligned_in = |buf: &[u8], start: u64| -> bool { (0..buf.len()).any(|i| (start + i as u64).is_multiple_of(4096) && at(buf, i, &md)) };
    if aligned_in(head, 0) || aligned_in(tail, tail_start) {
        return Some("Linux md RAID member");
    }
    // ZFS: the uberblock magic 0x00bab10c (either byte order) at an 8-byte boundary in the first 256 KiB.
    let zfs_le = 0x00ba_b10c_u64.to_le_bytes();
    let zfs_be = 0x00ba_b10c_u64.to_be_bytes();
    let zfs_window = head.len().min(256 << 10);
    if (0..zfs_window).step_by(8).any(|i| at(head, i, &zfs_le) || at(head, i, &zfs_be)) {
        return Some("ZFS label");
    }
    None
}

/// Reads the first and last window of the open device through `f` (the held fd), and the device length. A block device's
/// length comes from BLKGETSIZE64; a regular file's from its size. Reads only: nothing is written.
pub(crate) fn read_signature_windows(f: &File) -> Result<(u64, Vec<u8>, Vec<u8>), String> {
    use std::os::unix::fs::FileExt;
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: `fstat` writes only into `st`, a zeroed `libc::stat` that lives for the call; the fd is owned by `f`.
    if unsafe { libc::fstat(f.as_raw_fd(), &mut st) } != 0 {
        return Err(format!("Refused: could not stat the held device for its signatures: {}", std::io::Error::last_os_error()));
    }
    let len = if (st.st_mode & libc::S_IFMT) == libc::S_IFBLK {
        let mut bytes: u64 = 0;
        // SAFETY: BLKGETSIZE64 writes one u64 into `bytes`, which outlives the call; the fd is owned by `f`.
        if unsafe { libc::ioctl(f.as_raw_fd(), BLKGETSIZE64 as _, &mut bytes) } != 0 {
            return Err(format!("Refused: could not read the held device size for its signatures: {}", std::io::Error::last_os_error()));
        }
        bytes
    } else {
        st.st_size as u64
    };
    let win = len.min(SIGNATURE_WINDOW as u64) as usize;
    let mut head = vec![0u8; win];
    let mut tail = vec![0u8; win];
    f.read_exact_at(&mut head, 0).map_err(|e| format!("Refused: could not read the first MiB for signatures: {e}"))?;
    f.read_exact_at(&mut tail, len - win as u64).map_err(|e| format!("Refused: could not read the last MiB for signatures: {e}"))?;
    Ok((len, head, tail))
}

/// The signature the held device carries (`None`: none known). Errors when the device cannot be read: unknown is refused
/// for writes by the caller, never taken as clean.
pub(crate) fn held_signature(f: &File) -> Result<Option<&'static str>, String> {
    let (len, head, tail) = read_signature_windows(f)?;
    Ok(find_signature(&head, &tail, len).or_else(|| tail_label_signature(&tail)))
}

/// `NVME_IOCTL_ID` is `_IO('N', 0x40)` in linux/nvme_ioctl.h (checked 2026-12-16). It takes no argument and returns the namespace
/// id of the block device it is issued on.
const NVME_IOCTL_ID: libc::c_ulong = 0x4E40;

/// The namespace id of the held block device, from the held fd. A device that is not an NVMe namespace answers with an error, and
/// that is refused: the id is never taken from the device name.
pub(crate) fn held_nsid(f: &File) -> Result<u32, String> {
    // SAFETY: NVME_IOCTL_ID takes no argument and returns the id; the fd is owned by `f` and open for the call.
    let rc = unsafe { libc::ioctl(f.as_raw_fd(), NVME_IOCTL_ID as _) };
    u32::try_from(rc)
        .ok()
        .filter(|&n| n != 0)
        .ok_or_else(|| format!("Refused: NVME_IOCTL_ID on the held device failed ({}); the namespace id is unknown.", std::io::Error::last_os_error()))
}

/// The ZFS end labels of a device or partition: the uberblock magic 0x00bab10c in either byte order (the OpenZFS header defines
/// it as `UBERBLOCK_MAGIC`; it is stored little endian on most hosts and big endian on others). The labels sit at the end, so
/// the last 512 KiB of `tail` are searched at every 8-byte offset counted back from the end: the search follows the end of the
/// partition, not a step from the start of the window, so an end that is not 1 KiB-aligned is still covered. The md 1.0
/// superblock at the end of a device is matched by `find_signature` on the same tail window, so it is not repeated here.
pub(crate) fn tail_label_signature(tail: &[u8]) -> Option<&'static str> {
    const ZFS_UBERBLOCK_LE: [u8; 4] = 0x00ba_b10c_u32.to_le_bytes();
    const ZFS_UBERBLOCK_BE: [u8; 4] = 0x00ba_b10c_u32.to_be_bytes();
    let at = |off: usize, pat: &[u8; 4]| tail.get(off..off + 4).is_some_and(|s| s == pat);
    let len = tail.len();
    let window = len.min(512 * 1024);
    // `back` is a distance from the end in 8-byte steps: the magic starts at `len - 8 * back`, so it stays inside the window
    // and wholly inside the buffer.
    let found = (1..=window / 8).any(|back| {
        let off = len - 8 * back;
        at(off, &ZFS_UBERBLOCK_LE) || at(off, &ZFS_UBERBLOCK_BE)
    });
    if found {
        return Some("ZFS label (uberblock)");
    }
    None
}

/// What a partition's first MiB reports when it holds a partition table or a filesystem. A table found inside a partition is not
/// the disk's own table, so it is never taken for one (a purge does not take it).
pub(crate) const PARTITION_CONTENT_SIGNATURE: &str = "filesystem or table inside a partition";

/// The byte extents (start, length) of a disk's partitions, read from `<sys_block>/<disk>/<part>/{start,size}` (512-byte units).
/// A partition whose extent cannot be read is an error: an unknown partition is never taken as clean.
pub(crate) fn partition_extents(sys_block: &Path, disk: &str) -> Result<Vec<(u64, u64)>, String> {
    let dir = sys_block.join(disk);
    let rd = std::fs::read_dir(&dir).map_err(|e| format!("Refused: could not list {}: {e}", dir.display()))?;
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let p = entry.path();
        if !p.join("partition").exists() {
            continue;
        }
        let read = |leaf: &str| read_sys_trimmed(&p.join(leaf)).and_then(|s| s.parse::<u64>().ok());
        match (read("start"), read("size")) {
            (Some(start), Some(size)) => out.push((start.saturating_mul(512), size.saturating_mul(512))),
            _ => return Err(format!("Refused: the extent of {} is not readable, so its signatures are unknown.", p.display())),
        }
    }
    Ok(out)
}

pub(crate) fn partition_signatures(extents: &[(u64, u64)], read: impl Fn(u64, usize) -> Result<Vec<u8>, String>) -> Result<Vec<&'static str>, String> {
    let mut found = Vec::new();
    for &(start, len) in extents {
        let win = len.min(SIGNATURE_WINDOW as u64) as usize;
        if win == 0 {
            continue;
        }
        let head = read(start, win)?;
        // The last window is read too: md 1.0 and ZFS labels sit at the end of a partition, not at its start. The end is
        // checked, not wrapped: an extent that runs past the address space is unreadable, so it is an error.
        let end = start.checked_add(len).ok_or_else(|| format!("Refused: a partition at byte {start} with {len} bytes runs past the end of the address space; its signatures are unknown."))?;
        let tail = read(end - win as u64, win)?;
        if let Some(sig) = find_signature(&head, &tail, len).or_else(|| tail_label_signature(&tail)) {
            found.push(if super::format_hold::is_partition_table(sig) { PARTITION_CONTENT_SIGNATURE } else { sig });
        }
    }
    Ok(found)
}

/// One signature for the write gate and the purge lock from every finding: a filesystem or content signature wins over a
/// partition table, so a disk whose table is fine but whose partition holds a filesystem is never reported as table only.
pub(crate) fn combine_signatures(all: &[&'static str]) -> Option<&'static str> {
    all.iter().copied().find(|s| !super::format_hold::is_partition_table(s)).or_else(|| all.first().copied())
}

pub(crate) fn acquire_coordinator_handle(dev_path: &Path, use_block_o_excl: bool) -> Result<VolumeLocks, String> {
    let file = if use_block_o_excl {
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_EXCL)
            .open(dev_path)
            .map_err(|e| {
                // EBUSY is the kernel's "in use" (mounted, dm/md/LVM holder, swap): name it as a refusal, not a generic open error.
                let path = dev_path.display().to_string();
                crate::probe::purge::open_busy_refusal(e.raw_os_error(), &path)
                    .unwrap_or_else(|| format!("Could not acquire exclusive coordinator handle on {path}: {e}"))
            })?
    } else {
        let f = OpenOptions::new()
            .read(true)
            .open(dev_path)
            .map_err(|e| format!("Could not open coordinator handle on {}: {e}", dev_path.display()))?;
        let rc = unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            return Err(format!(
                "Coordinator exclusive lock busy on {}: {}",
                dev_path.display(),
                std::io::Error::last_os_error()
            ));
        }
        f
    };
    register_coordinator_hold(dev_path);
    Ok(VolumeLocks {
        file: Some(file),
        held: Some(dev_path.to_path_buf()),
        o_excl: use_block_o_excl,
        binding: std::sync::Mutex::new(None),
        format_hold: std::sync::Mutex::new(None),
        refusal: std::sync::Mutex::new(None),
        armed: std::sync::Mutex::new(None),
    })
}

/// The coordinator's hold on a raw target. The disk's serial must match `expected_serial` (a blank one is refused), and the
/// opened fd is re-checked against that serial, not against the serial read a moment earlier from sysfs. There is no
/// serial-less form: a hold always names the disk it is for.
pub fn lock_and_dismount_volumes_for(disk_number: u32, expected_serial: &str, purge_next: bool) -> Result<VolumeLocks, String> {
    lock_and_dismount_volumes_inner(disk_number, expected_serial, purge_next)
}

/// The coordinator's order, in one place: take the O_EXCL hold first, then audit the held device, then verify the serial on
/// the held fd. A failed step drops the hold (released: nothing was opened for I/O yet). Each step is a parameter so the
/// order is tested with fixtures (`ep_raw_coordinator_takes_o_excl_before_the_audit_and_checks_the_serial_last`).
pub(crate) fn take_audited_hold<H>(
    acquire: impl FnOnce() -> Result<H, String>,
    audit: impl FnOnce(&H) -> Result<(), String>,
    verify_serial: impl FnOnce(&H) -> Result<(), String>,
) -> Result<H, String> {
    let held = acquire()?;
    audit(&held)?;
    verify_serial(&held)?;
    Ok(held)
}

fn lock_and_dismount_volumes_inner(disk_number: u32, expected_serial: &str, purge_next: bool) -> Result<VolumeLocks, String> {
    let dev = resolve_canonical_block_device(Path::new("/sys"), Path::new("/dev"), disk_number, Some(expected_serial))?;
    lock_audited_dev(dev, expected_serial, purge_next)
}

/// The coordinator's hold on a named namespace (`nvme1n2`): the same order as the controller form, for the raw run that
/// names its namespace by path.
pub fn lock_and_dismount_namespace(name: &str, expected_serial: &str, purge_next: bool) -> Result<VolumeLocks, String> {
    let dev = resolve_named_namespace(Path::new("/sys"), Path::new("/dev"), name, expected_serial)?;
    lock_audited_dev(dev, expected_serial, purge_next)
}

/// `purge_next`: the next step is a purge, which formats the namespace, so an unmounted partition table with no holders may be
/// taken. A raw run keeps the refusal of any partition. Mounts, holders, system use and filesystem signatures are refused in
/// both cases.
fn lock_audited_dev(dev: CanonicalBlockDev, expected_serial: &str, purge_next: bool) -> Result<VolumeLocks, String> {
    let store = marker_store()?;
    let roots = LockRoots {
        root: Path::new("/"),
        sys: Path::new("/sys"),
        proc_fs: Path::new("/proc"),
        dev_root: Path::new("/dev"),
        store: &store,
        devno_of: production_devno_of,
        verify_identity: verify_live_fd,
    };
    lock_audited_dev_in(roots, dev, expected_serial, purge_next, true)
}

/// The roots, the marker folder and the device-number classifier the coordinator's lock reads. Production passes `/` (for
/// `/etc/fstab` and udev's records), `/sys`, `/proc`, `/dev`, the marker store and `production_devno_of`; the tests pass fixtures.
#[derive(Clone, Copy)]
struct LockRoots<'a> {
    root: &'a Path,
    sys: &'a Path,
    proc_fs: &'a Path,
    dev_root: &'a Path,
    store: &'a super::offline::FileMarkers,
    devno_of: DevnoOf,
    verify_identity: VerifyFd,
}

fn lock_audited_dev_in(roots: LockRoots<'_>, dev: CanonicalBlockDev, expected_serial: &str, purge_next: bool, o_excl: bool) -> Result<VolumeLocks, String> {
    use super::offline::MarkerStore;
    let store = roots.store;
    let lock = hold_audited_dev_in(roots, dev, expected_serial, purge_next, o_excl)?;
    // The marker is read after the exclusive open and under the serial's lock, so no other process writes or clears it in between.
    let _serial = store
        .lock(expected_serial)?
        .ok_or_else(|| format!("Refused: another process holds the marker lock for {expected_serial}; nothing was opened for I/O."))?;
    let found = store.locate(expected_serial).map_err(|e| format!("Refused: the marker for this disk could not be read ({e}); nothing was opened."))?;
    if let Some((path, marker)) = found {
        // A marker whose writer may still be running refuses the hold, and the hold is released with the refusal.
        if !writer_gone(&marker) {
            return Err(super::format_hold::record_refusal(Some(&marker)).unwrap_err());
        }
        recover_stale_marker(&lock, &path, &marker, store)?;
    }
    Ok(lock)
}

/// The hold alone, with every audit but the marker's.
fn hold_audited_dev_in(roots: LockRoots<'_>, dev: CanonicalBlockDev, expected_serial: &str, purge_next: bool, o_excl: bool) -> Result<VolumeLocks, String> {
    let LockRoots { root, sys, proc_fs, dev_root, store: _, devno_of, verify_identity } = roots;
    take_audited_hold(
        || acquire_coordinator_handle(&dev.dev_path, o_excl),
        |lock| {
            // The audit reads the disk now held exclusively, so no mount or holder can appear between audit and open.
            let audit = inspect_block_safety(sys, proc_fs, dev_root, &dev)?;
            // Signatures of the disk and of each partition, read through the held fd, before the partition rule is applied.
            let signature = lock.audit_signatures_of(&sys.join("block"), Some(&dev.name))?;
            let facts = super::format_hold::LockFacts {
                mounted: audit.mounted,
                holders: audit.has_holders,
                system_or_formatted: audit.is_boot_system_paging || audit.mount_or_swap_volume,
                partitions: audit.has_partitions,
                signature,
            };
            if let Some(why) = super::format_hold::lock_refusal(&facts, purge_next) {
                return Err(format!("Refused: {} is not free for a coordinator hold: {why}.", dev.dev_path.display()));
            }
            // An unmounted disk may still be one the system starts or runs from. A purge also leaves every boot or system
            // partition alone, whichever system it belongs to. What cannot be told refuses.
            if facts.partitions || facts.signature.is_some() {
                let known = super::system_use::read_facts(root, sys, proc_fs).map_err(|e| format!("Refused: whether the system uses {} cannot be told: {e}.", dev.dev_path.display()))?;
                let mut why = super::system_use::system_use(&dev.name, &known);
                if purge_next {
                    why.extend(super::system_use::system_partitions(&dev.name, &known));
                }
                if !why.is_empty() {
                    return Err(format!("Refused: {} may be a disk a system starts or runs from: {}.", dev.dev_path.display(), why.join("; ")));
                }
            }
            // Every hold, with or without partitions: another process with the disk, a partition, the controller or the namespace's
            // generic node open refuses it.
            let holders = holder_devnos(sys, &dev.name, &audit.related_devnos)?;
            let scan = scan_proc_fds_with(proc_fs, &holders.devnos, (std::process::id(), lock.file.as_ref().map(AsRawFd::as_raw_fd), crate::purge::linux_dev::sending_fd()), PROC_SCAN_BUDGET, Arc::new(devno_of));
            if let Some(why) = fd_scan_refusal(&scan, running_as_root()) {
                let note = holders.note.map(|n| format!(" Holder scan: {n}.")).unwrap_or_default();
                return Err(format!("Refused: {} is not free for a coordinator hold: {why}.{note}", dev.dev_path.display()));
            }
            lock.bind_identity(&dev, expected_serial, audit);
            Ok(())
        },
        |lock| match &lock.file {
            Some(f) => verify_identity(f.as_raw_fd(), &dev, expected_serial),
            None => Err("Refused: the coordinator hold has no open handle to verify.".into()),
        },
    )
}
pub fn physical_info(disk_number: u32) -> Result<PhysicalGateInfo, String> {
    let dev = resolve_canonical_block_device(Path::new("/sys"), Path::new("/dev"), disk_number, None)?;
    physical_info_of(dev, disk_number)
}

/// The disks a raw run can name on Linux (`nvme<N>n<M>`), for the app's list: the number, name, model, serial, size and what is on
/// it (partitions, or where it is mounted). Read from sysfs and /proc; no device is opened.
#[cfg(feature = "gui")]
pub(crate) fn raw_disk_list() -> Result<Vec<serde_json::Value>, String> {
    let mountinfo = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    let mounts = parse_mountinfo_rows(&mountinfo);
    let mut out = Vec::new();
    for d in crate::linux_disk::list_block_disks(Path::new("/sys/block"))? {
        let Some((ctrl, _)) = admin::split_namespace_name(&d.name) else { continue };
        let Some(n) = ctrl.strip_prefix("nvme").and_then(|n| n.parse::<u32>().ok()) else { continue };
        let dir = Path::new("/sys/block").join(&d.name);
        let parts = std::fs::read_dir(&dir).into_iter().flatten().flatten().filter(|e| e.path().join("partition").exists()).map(|e| e.file_name().to_string_lossy().into_owned());
        let mut volumes: Vec<String> = std::iter::once(d.name.clone()).chain(parts)
            .filter_map(|name| {
                let at = mounts.iter().find(|m| m.source == format!("/dev/{name}")).map(|m| m.mount_point.clone());
                at.map(|p| format!("{name} on {p}")).or((name != d.name).then_some(name))
            })
            .collect();
        volumes.sort();
        out.push(serde_json::json!({ "n": n, "model": d.model, "serial": d.serial.unwrap_or_default(), "bus": "NVMe", "link": d.link_speed.unwrap_or_default(), "protocol": "NVMe", "size": d.size, "letters": volumes }));
    }
    Ok(out)
}

/// The gate facts of the named namespace (`nvme1n2`), read from its own block device. `disk_number` is the caller's number
/// for it (on Linux, the index of the disk in the disk list).
pub fn physical_info_namespace(name: &str, disk_number: u32) -> Result<PhysicalGateInfo, String> {
    let dev = resolve_named_namespace_with(Path::new("/sys"), Path::new("/dev"), name, None)?;
    physical_info_of(dev, disk_number)
}

fn physical_info_of(dev: CanonicalBlockDev, disk_number: u32) -> Result<PhysicalGateInfo, String> {
    let f = OpenOptions::new()
        .read(true)
        .open(&dev.dev_path)
        .map_err(|e| format!("Could not open {}: {e}", dev.dev_path.display()))?;
    verify_live_fd(f.as_raw_fd(), &dev, &dev.serial)?;

    let mut size = 0u64;
    let mut sector_size = 0u32;
    const BLKSSZGET: libc::c_ulong = 0x0000_1268;
    let size_rc = unsafe { libc::ioctl(f.as_raw_fd(), BLKGETSIZE64 as _, &mut size) };
    let ssz_rc = unsafe { libc::ioctl(f.as_raw_fd(), BLKSSZGET as _, &mut sector_size) };
    let (size, sector_size) = validate_ioctl_geometry(size_rc, size, ssz_rc, sector_size)?;

    let audit = inspect_block_safety(Path::new("/sys"), Path::new("/proc"), Path::new("/dev"), &dev)?;
    let sys_dir = Path::new("/sys/block").join(&dev.name);
    let logical = read_sys_trimmed(&sys_dir.join("queue/logical_block_size"))
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(sector_size)
        .max(512);
    let physical = read_sys_trimmed(&sys_dir.join("queue/physical_block_size"))
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(logical)
        .max(logical);
    Ok(PhysicalGateInfo {
        disk_number,
        model: dev.model,
        serial: dev.serial,
        size,
        sector_size: physical,
        logical_sector_size: logical,
        physical_sector_size: physical,
        is_boot_system_paging: audit.is_boot_system_paging,
        has_formatted_volume: audit.has_formatted_volume,
    })
}

/// The passthrough engine's facts for a verified raw target, read before any lock or I/O.
/// Sysfs and `/dev` only, plus a ring probe; the device is not opened here.
pub fn passthrough_target(disk_number: u32, expect_serial: &str, info: &PhysicalGateInfo, max_bs: u64) -> Result<super::nvme_passthrough::PtTarget, String> {
    let block = physical_dev_path(disk_number, expect_serial)?;
    let name = block.file_name().and_then(|n| n.to_str()).ok_or("Refused: the raw target has no block device name.")?.to_string();
    let is_char = |p: &Path| std::fs::metadata(p).map(|m| std::os::unix::fs::FileTypeExt::is_char_device(&m.file_type())).unwrap_or(false);
    super::nvme_passthrough::linux::target_facts(Path::new("/sys/block"), Path::new("/dev"), &name, info.logical_sector_size, max_bs, super::nvme_passthrough::linux::kernel_support(), &is_char)
        .map_err(|e| format!("Refused: passthrough engine: {e}"))
}

/// Extra open flags for a raw open: O_DIRECT for unbuffered I/O, O_DSYNC for write-through. Never O_EXCL: workers
/// open without it, and the coordinator alone holds the exclusive open.
pub(crate) fn raw_extra_open_flags(unbuffered: bool, write_through: bool) -> i32 {
    let mut flags = 0i32;
    if unbuffered {
        flags |= libc::O_DIRECT;
    }
    if write_through {
        flags |= libc::O_DSYNC;
    }
    flags
}

/// What a raw open may do, decided before the device is opened.
#[derive(Debug)]
pub(crate) struct RawOpenPlan {
    pub(crate) dev: CanonicalBlockDev,
    pub(crate) write: bool,
    pub(crate) extra_flags: i32,
}

/// The refusals for one disk, given its safety audit. Every refusal names its own condition. Pure: no device is touched.
pub(crate) fn plan_open_with_audit(
    dev: &CanonicalBlockDev,
    audit: &BlockSafetyAudit,
    write: bool,
    unbuffered: bool,
    write_through: bool,
) -> std::io::Result<RawOpenPlan> {
    let refuse = |m: String| std::io::Error::new(std::io::ErrorKind::PermissionDenied, m);
    let p = dev.dev_path.display();
    if write && !unbuffered {
        return Err(refuse(format!("Refused: raw writes to {p} need O_DIRECT (unbuffered); a buffered write is not opened.")));
    }
    if audit.is_boot_system_paging {
        return Err(refuse(format!("Refused: {p} is the boot, system or swap disk (paging); it is never opened raw.")));
    }
    if audit.mounted {
        return Err(refuse(format!("Refused: {p} is mounted; MapIO does not unmount, so it is never opened raw.")));
    }
    if audit.has_holders {
        return Err(refuse(format!("Refused: {p} has holders (LVM, dm-crypt, md or another stacked device); it is never opened raw.")));
    }
    if audit.has_partitions {
        return Err(refuse(format!("Refused: {p} has partitions; it is never opened raw.")));
    }
    if audit.has_formatted_volume {
        return Err(refuse(format!("Refused: {p} is in use; it is never opened raw.")));
    }
    // Reads and writes both need the coordinator's hold; a write also needs a disk with no known signature.
    require_coordinator_hold(&dev.dev_path, write)?;
    Ok(RawOpenPlan { dev: dev.clone(), write, extra_flags: raw_extra_open_flags(unbuffered, write_through) })
}

/// Resolves the disk under the given roots, audits it and plans the open. Fixture roots in tests; `/sys`, `/proc`,
/// `/dev` in production.
#[allow(clippy::too_many_arguments)] // each argument is a separate input; a parameter struct would be a design change
pub(crate) fn plan_raw_open_in(
    sys_root: &Path,
    proc_root: &Path,
    dev_root: &Path,
    disk_number: u32,
    write: bool,
    unbuffered: bool,
    write_through: bool,
    expect_serial: &str,
) -> std::io::Result<RawOpenPlan> {
    let dev = resolve_canonical_block_device(sys_root, dev_root, disk_number, Some(expect_serial)).map_err(std::io::Error::other)?;
    let audit = inspect_block_safety(sys_root, proc_root, dev_root, &dev).map_err(std::io::Error::other)?;
    plan_open_with_audit(&dev, &audit, write, unbuffered, write_through)
}

fn open_verified_physical_file(
    disk_number: u32,
    write: bool,
    unbuffered: bool,
    write_through: bool,
    expect_serial: &str,
) -> std::io::Result<File> {
    let plan = plan_raw_open_in(
        Path::new("/sys"),
        Path::new("/proc"),
        Path::new("/dev"),
        disk_number,
        write,
        unbuffered,
        write_through,
        expect_serial,
    )?;
    let file = OpenOptions::new().read(true).write(plan.write).custom_flags(plan.extra_flags).open(&plan.dev.dev_path)?;
    // The serial is re-read on the opened fd, every open (reads and writes alike).
    verify_live_fd(file.as_raw_fd(), &plan.dev, expect_serial).map_err(std::io::Error::other)?;
    Ok(file)
}

/// The raw-device open after its identity is verified: the same random-access hint a file open gets (MapIO mode sends
/// POSIX_FADV_RANDOM, DiskSpd mode none), through `advise`. A kernel that refuses the advice fails the open.
fn finish_physical_open(file: File, random_hint: bool, advise: Advise<'_>) -> std::io::Result<File> {
    apply_open_hint(&file, random_hint, advise)?;
    Ok(file)
}

/// The raw open of a named namespace (`nvme1n2`): the same audit, plan (which needs the coordinator's hold and refuses a
/// signature on a write) and held-fd serial re-read as the controller open. The I/O fd is never O_EXCL; the coordinator
/// holds the exclusive open for the whole run.
pub fn open_physical_namespace_async(name: &str, write: bool, unbuffered: bool, write_through: bool, random_hint: bool, expect_serial: &str) -> std::io::Result<Port> {
    let dev = resolve_named_namespace(Path::new("/sys"), Path::new("/dev"), name, expect_serial).map_err(std::io::Error::other)?;
    let file = open_verified_dev_file(&dev, write, unbuffered, write_through, expect_serial)?;
    let file = finish_physical_open(file, random_hint, &real_fadvise)?;
    Ok(new_port(file))
}

/// Audit, plan and open one resolved device (production roots), then re-read its serial on the opened fd.
fn open_verified_dev_file(dev: &CanonicalBlockDev, write: bool, unbuffered: bool, write_through: bool, expect_serial: &str) -> std::io::Result<File> {
    let audit = inspect_block_safety(Path::new("/sys"), Path::new("/proc"), Path::new("/dev"), dev).map_err(std::io::Error::other)?;
    let plan = plan_open_with_audit(dev, &audit, write, unbuffered, write_through)?;
    let file = OpenOptions::new().read(true).write(plan.write).custom_flags(plan.extra_flags).open(&plan.dev.dev_path)?;
    verify_live_fd(file.as_raw_fd(), &plan.dev, expect_serial).map_err(std::io::Error::other)?;
    Ok(file)
}

pub fn open_physical_async(disk_number: u32, write: bool, unbuffered: bool, write_through: bool, random_hint: bool, expect_serial: &str) -> std::io::Result<Port> {
    let file = open_verified_physical_file(disk_number, write, unbuffered, write_through, expect_serial)?;
    let file = finish_physical_open(file, random_hint, &real_fadvise)?;
    Ok(new_port(file))
}

pub fn open_physical_sync(disk_number: u32, write: bool, unbuffered: bool, write_through: bool, random_hint: bool, expect_serial: &str) -> std::io::Result<File> {
    let file = open_verified_physical_file(disk_number, write, unbuffered, write_through, expect_serial)?;
    finish_physical_open(file, random_hint, &real_fadvise)
}

pub fn thread_times() -> Option<(u64, u64)> {
    let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
    if unsafe { libc::getrusage(libc::RUSAGE_THREAD, &mut ru) } != 0 {
        return None;
    }
    let us_to_100ns = |tv: libc::timeval| -> u64 {
        (tv.tv_sec.max(0) as u64) * 10_000_000 + (tv.tv_usec.max(0) as u64) * 10
    };
    Some((us_to_100ns(ru.ru_stime), us_to_100ns(ru.ru_utime)))
}

/// Whether `thread_cycles` reports here. Linux has no QueryThreadCycleTime; on x86_64 the cycles are the thread's CPU
/// time (clock_gettime CLOCK_THREAD_CPUTIME_ID, so blocked and sleeping time is not counted) at the invariant TSC rate.
/// They are reference cycles, not core cycles: under turbo or frequency scaling the core runs at another rate.
pub fn thread_cycles_available() -> bool {
    cfg!(target_arch = "x86_64")
}

/// The TSC rate in Hz, measured once over a 50 ms sleep. Called before any worker starts (see `prepare_thread_cycles`),
/// so the calibration never lands inside a measured window.
#[cfg(target_arch = "x86_64")]
fn tsc_hz() -> Option<u64> {
    static HZ: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    *HZ.get_or_init(|| {
        let t0 = std::time::Instant::now();
        // SAFETY: rdtsc has no preconditions on x86_64.
        let c0 = unsafe { core::arch::x86_64::_rdtsc() };
        std::thread::sleep(std::time::Duration::from_millis(50));
        let c1 = unsafe { core::arch::x86_64::_rdtsc() };
        let secs = t0.elapsed().as_secs_f64();
        (secs > 0.0 && c1 > c0).then(|| ((c1 - c0) as f64 / secs).round() as u64)
    })
}

/// Calibrate the TSC rate now (once per process), so the first worker's start does not pay for it. Err when the counter
/// cannot be read, so the run is refused before any worker starts instead of saving no cycle counts.
pub fn prepare_thread_cycles() -> Result<(), &'static str> {
    super::spec::cycles_probe(thread_cycles)
}

pub fn thread_cycles() -> Option<u64> {
    #[cfg(target_arch = "x86_64")]
    {
        let hz = tsc_hz()?;
        let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        // SAFETY: `ts` is a live local the call writes; CLOCK_THREAD_CPUTIME_ID is the calling thread's CPU clock.
        if unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) } != 0 {
            return None;
        }
        let ns = (ts.tv_sec.max(0) as u128) * 1_000_000_000 + ts.tv_nsec.max(0) as u128;
        Some((ns * hz as u128 / 1_000_000_000) as u64)
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        None
    }
}

pub(super) fn diskstats_for_device(s: &str, major: u32, minor: u32) -> Option<(u64, u64)> {
    for line in s.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 10 || cols[0].parse::<u32>().ok() != Some(major) || cols[1].parse::<u32>().ok() != Some(minor) { continue; }
        let read_ops = cols[3].parse::<u64>().ok()?;
        let read_sectors = cols[5].parse::<u64>().ok()?;
        let write_ops = cols[7].parse::<u64>().ok()?;
        let write_sectors = cols[9].parse::<u64>().ok()?;
        return Some((read_sectors.checked_add(write_sectors)?.checked_mul(512)?, read_ops.checked_add(write_ops)?));
    }
    None
}

pub fn disk_io_counters(drive: &str, physical_disk: Option<u32>) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let s = std::fs::read_to_string("/proc/diskstats").ok()?;
    if let Some(disk_no) = physical_disk {
        if let Ok(dev) = resolve_canonical_block_device(Path::new("/sys"), Path::new("/dev"), disk_no, None) {
            return diskstats_for_device(&s, dev.major, dev.minor);
        }
    }
    let md = std::fs::metadata(drive).ok()?;
    let device = if (md.mode() & libc::S_IFMT) == libc::S_IFBLK { md.rdev() } else { md.dev() };
    let (maj, min) = (libc::major(device), libc::minor(device));
    if let Some(v) = diskstats_for_device(&s, maj, min) {
        return Some(v);
    }
    // Fallback for Btrfs / overlay / anonymous major=0 mounts: resolve mount source -> block rdev.
    let mountinfo = std::fs::read_to_string("/proc/self/mountinfo").ok()?;
    let norm = if drive == "/" { "/" } else { drive.trim_end_matches('/') };
    let best = parse_mountinfo_rows(&mountinfo)
        .into_iter()
        .filter(|m| m.mount_point == "/" || norm == m.mount_point || norm.starts_with(&format!("{}/", m.mount_point.trim_end_matches('/'))))
        .max_by_key(|m| m.mount_point.len())?;
    if best.source.starts_with("/dev/") {
        if let Ok(smd) = std::fs::metadata(&best.source) {
            if (smd.mode() & libc::S_IFMT) == libc::S_IFBLK {
                let r = smd.rdev();
                return diskstats_for_device(&s, libc::major(r), libc::minor(r));
            }
        }
    }
    None
}

pub fn system_times() -> Option<super::SysTimes> {
    let s = std::fs::read_to_string("/proc/stat").ok()?;
    super::parse_proc_stat_times(&s)
}

/// Parses `utime + stime` (fields 14 and 15, in clock ticks) from a `/proc/[pid]/stat` line.
/// Skips intermediate signed fields like `tpgid` (field 8), which is `-1` when running without a
/// controlling terminal (e.g. headless services or non-interactive SSH).
pub(crate) fn parse_proc_self_stat_times(s: &str) -> Option<u64> {
    let after = s.rsplit_once(')')?.1;
    let mut fields = after.split_whitespace();
    let utime: u64 = fields.nth(11)?.parse().ok()?;
    let stime: u64 = fields.next()?.parse().ok()?;
    utime.checked_add(stime)
}

/// CPU time (user + system, clock ticks: the same unit as `system_times`, which reads /proc/stat) of this whole process,
/// every thread included. None when /proc/self/stat cannot be read or parsed.
pub fn own_process_times() -> Option<u64> {
    let s = std::fs::read_to_string("/proc/self/stat").ok()?;
    parse_proc_self_stat_times(&s)
}

pub fn current_group() -> u16 { 0 }
pub fn current_cpu(_group: u16) -> super::Cpu {
    let c = unsafe { libc::sched_getcpu() }.max(0) as u32;
    super::cpu_from_linux_id(c)
}

/// Reads the calling process/thread's allowed CPU mask via `sched_getaffinity`, growing the
/// bitset buffer if the kernel has more than 1024 CPUs (supports >255 and >1024 CPUs + cgroups).
pub fn allowed_cpus() -> Option<Vec<u32>> {
    let word_bits = usize::BITS as usize;
    let mut words = (1024usize).div_ceil(word_bits);
    while words <= (65_536usize).div_ceil(word_bits) {
        let mut buf = vec![0usize; words];
        let bytes = buf.len() * std::mem::size_of::<usize>();
        let rc = unsafe { libc::sched_getaffinity(0, bytes, buf.as_mut_ptr() as *mut libc::cpu_set_t) };
        if rc == 0 {
            let mut out = Vec::new();
            for (wi, &word) in buf.iter().enumerate() {
                if word == 0 {
                    continue;
                }
                for bit in 0..word_bits {
                    if (word >> bit) & 1 == 1 {
                        out.push((wi * word_bits + bit) as u32);
                    }
                }
            }
            return Some(out);
        }
        let err = std::io::Error::last_os_error().raw_os_error();
        if err == Some(libc::EINVAL) {
            words *= 2;
            continue;
        }
        return None;
    }
    None
}

pub fn pin_current_thread(cpu: super::Cpu) -> Result<(), String> {
    let id = super::linux_cpu_id(cpu) as usize;
    let word_bits = usize::BITS as usize;
    let min_words = std::mem::size_of::<libc::cpu_set_t>().div_ceil(std::mem::size_of::<usize>());
    let words = (id / word_bits + 1).max(min_words);
    let mut buf = vec![0usize; words];
    buf[id / word_bits] |= 1usize << (id % word_bits);
    let bytes = buf.len() * std::mem::size_of::<usize>();
    let rc = unsafe { libc::sched_setaffinity(0, bytes, buf.as_ptr() as *const libc::cpu_set_t) };
    if rc != 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(())
}

/// A worker buffer's mapping: `base` and `total` are what was mapped (released with it); `start` is the usable first byte.
pub struct MappedBuf {
    pub base: *mut u8,
    pub total: usize,
    pub start: *mut u8,
}

/// Maps one worker buffer of `len` usable bytes as `plan` says (node, large pages, separation). The error names the call
/// that failed; there is no fallback to other pages or nodes.
pub fn map_buffer(plan: super::BufPlan, len: usize) -> Result<MappedBuf, String> {
    let total = plan.mapping_len(len);
    let base = map_raw(total, plan.node, plan.large)?;
    // SAFETY: `start_offset` is less than one separation stride, and `mapping_len` reserved that stride, so `start + len`
    // stays inside the `total` bytes just mapped.
    let start = unsafe { base.add(plan.start_offset(base as usize)) };
    Ok(MappedBuf { base, total, start })
}

/// Releases a buffer mapping made by `map_buffer`.
pub fn unmap_buffer(m: &MappedBuf) {
    // SAFETY: `base`/`total` are exactly what `map_buffer` mapped; the buffers that used it are gone by now.
    unsafe { libc::munmap(m.base as *mut libc::c_void, m.total) };
}

/// Maps `total` bytes of anonymous read-write memory, bound to NUMA node `node` with mbind(MPOL_BIND) when given, and on
/// 2 MiB huge pages with MAP_HUGETLB when `large`. Nothing is written here: the caller writes each buffer once (the write
/// buffers are filled, the read buffers page by page) before any measurement, so no first-touch fault is timed.
fn map_raw(total: usize, node: Option<u16>, large: bool) -> Result<*mut u8, String> {
    let mut flags = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS;
    if large {
        flags |= libc::MAP_HUGETLB;
    }
    // SAFETY: a new anonymous mapping at a kernel-chosen address; the result is checked against MAP_FAILED below.
    let p = unsafe { libc::mmap(std::ptr::null_mut(), total, libc::PROT_READ | libc::PROT_WRITE, flags, -1, 0) };
    if p == libc::MAP_FAILED {
        let why = std::io::Error::last_os_error();
        return Err(if large {
            format!("large pages refused: mmap with MAP_HUGETLB of {total} bytes failed ({why}); reserve huge pages (vm.nr_hugepages)")
        } else {
            format!("mmap of {total} bytes failed ({why})")
        });
    }
    if let Some(n) = node {
        if let Err(e) = bind_mapping_to_node(p as *mut u8, total, n) {
            // SAFETY: the mapping was created above and nothing else holds it.
            unsafe { libc::munmap(p, total) };
            return Err(e);
        }
    }
    Ok(p as *mut u8)
}

/// mbind(2) with MPOL_BIND to one node. The kernel reads `maxnode - 1` bits, so the count passed is the node's bit plus
/// two, and the mask holds at least that many bits.
fn bind_mapping_to_node(addr: *mut u8, len: usize, node: u16) -> Result<(), String> {
    const MPOL_BIND: libc::c_int = 2;
    let maxnode = node as usize + 2;
    let mut mask = vec![0u64; maxnode.div_ceil(64) + 1];
    mask[node as usize / 64] |= 1u64 << (node as usize % 64);
    // SAFETY: the mask outlives the call and holds at least `maxnode` bits; `addr`/`len` are the mapping made just before.
    let rc = unsafe { libc::syscall(libc::SYS_mbind, addr as *mut libc::c_void, len, MPOL_BIND, mask.as_ptr(), maxnode, 0u32) };
    if rc != 0 {
        return Err(format!("NUMA node {node} refused the buffer binding (mbind: {})", std::io::Error::last_os_error()));
    }
    Ok(())
}

/// Checks that huge pages can be had before any I/O: MAP_HUGETLB needs reserved pages in the kernel pool.
pub fn large_pages_available() -> Result<(), String> {
    let meminfo = std::fs::read_to_string("/proc/meminfo").map_err(|e| format!("large pages: could not read /proc/meminfo ({e})"))?;
    let total = meminfo
        .lines()
        .find_map(|l| l.strip_prefix("HugePages_Total:"))
        .and_then(|v| v.trim().parse::<u64>().ok())
        .ok_or_else(|| "large pages: /proc/meminfo has no HugePages_Total".to_string())?;
    if total == 0 {
        return Err("large pages refused: no huge pages are reserved (HugePages_Total is 0); set vm.nr_hugepages first.".into());
    }
    Ok(())
}

/// The NUMA node the kernel reports for the device under `path` (its sysfs `numa_node`), walking up from the block device
/// to the first directory that has one. None when the file has no block device or no node is reported (-1 is kept).
pub fn device_numa_node(path: &Path) -> Option<i32> {
    use std::os::unix::fs::MetadataExt;
    let dev = std::fs::metadata(path).ok()?.dev();
    // st_dev packs major:minor in the Linux dev_t encoding (the same bit layout glibc's major() and minor() use).
    let major = ((dev >> 8) & 0xfff) | ((dev >> 32) & !0xfff);
    let minor = (dev & 0xff) | ((dev >> 12) & !0xff);
    let dir = std::fs::canonicalize(format!("/sys/dev/block/{major}:{minor}")).ok()?;
    super::buffers::numa_node_at_or_above(&dir)
}

/// Nice value for a Windows-style priority level (1 above normal, 2 highest). Linux has no equivalent scale; a lower
/// nice value gets the CPU first, so these are a rough match, and the refusal text names the nice value it tried.
pub(crate) fn nice_for_level(level: i32) -> i32 {
    match level {
        i32::MIN..=0 => 0,
        1 => -5,
        _ => -10,
    }
}

/// Sets the calling thread's priority. Linux: `setpriority(PRIO_PROCESS, tid, nice)`, which on Linux acts on that one
/// thread (the kernel takes the id as a thread id; the POSIX meaning, the whole process, is not what Linux does). Raising
/// priority (a negative nice value) needs CAP_SYS_NICE or an RLIMIT_NICE allowance; when the kernel refuses, the error says
/// so and the test fails to start instead of running at normal priority under a "highest" label.
pub fn set_thread_priority(level: i32) -> Result<(), String> {
    let nice = nice_for_level(level);
    if nice == 0 {
        return Ok(());
    }
    // SAFETY: gettid takes no arguments; setpriority takes plain integers.
    let tid = unsafe { libc::syscall(libc::SYS_gettid) } as libc::id_t;
    let rc = unsafe { libc::setpriority(libc::PRIO_PROCESS, tid, nice) };
    if rc == 0 {
        Ok(())
    } else {
        Err(format!("Linux refused to set a worker's priority (nice {nice}): {}. Raising priority needs CAP_SYS_NICE (run as root or grant it); the test was not started at normal priority.", std::io::Error::last_os_error()))
    }
}

/// Windows takes workers out of power throttling (EcoQoS) here. Linux has no per-thread or per-process throttling for a
/// hidden window: CPU speed follows the cpufreq governor for the whole core, which a benchmark does not change, so the
/// worker already runs at full speed.
pub fn full_speed_current_thread() -> bool {
    true
}

/// Physical memory the kernel reports as available now (`MemAvailable` in /proc/meminfo, kB); None when it is not readable.
pub fn available_physical_memory() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let line = text.lines().find_map(|l| l.strip_prefix("MemAvailable:"))?;
    let kb: u64 = line.trim().strip_suffix("kB")?.trim().parse().ok()?;
    kb.checked_mul(1024)
}

/// Bytes this user may use on the filesystem holding `path` (`statvfs` takes any path on it).
pub fn free_bytes_at(path: &std::path::Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `c` is a NUL-terminated path that lives for the call, and `st` is a valid output buffer.
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    Some((st.f_bavail as u64).saturating_mul(st.f_frsize as u64))
}

/// Reserve physical storage before writable mmap so ENOSPC is returned here, not as SIGBUS.
pub(super) fn reserve_map(file: &std::fs::File, bytes: u64) -> std::io::Result<()> {
    let len = libc::off_t::try_from(bytes).map_err(std::io::Error::other)?;
    loop {
        // SAFETY: a live writable descriptor, offset zero, and a checked positive length.
        let rc = unsafe { libc::posix_fallocate(file.as_raw_fd(), 0, len) };
        if rc == 0 { return Ok(()); }
        if rc != libc::EINTR { return Err(std::io::Error::from_raw_os_error(rc)); }
    }
}

pub fn free_bytes(drive: &str) -> Option<u64> {
    let c = std::ffi::CString::new(drive).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    Some((st.f_bavail as u64).saturating_mul(st.f_frsize as u64))
}

/// The volume's `(total bytes, total free bytes)` from one `statvfs` call: the same basis as Windows' `GetDiskFreeSpaceExW`
/// total and total-free outputs (the caller's share, `f_bavail`, is not used here).
pub fn volume_space(drive: &str) -> Option<(u64, u64)> {
    let c = std::ffi::CString::new(drive).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    let frsize = st.f_frsize as u64;
    Some(((st.f_blocks as u64).saturating_mul(frsize), (st.f_bfree as u64).saturating_mul(frsize)))
}

pub const DIR_PREFIX: &str = "mapio-bench-";
pub fn test_dir(drive: &str, tag: &str) -> PathBuf {
    PathBuf::from(drive).join(format!("{DIR_PREFIX}{tag}"))
}

pub fn check_drive(drive: &str) -> Result<(), String> {
    if !Path::new(drive).is_absolute() {
        return Err("Target directory must be an absolute path.".into());
    }
    if Path::new(drive).is_dir() {
        Ok(())
    } else {
        Err(format!("Target directory \"{drive}\" does not exist."))
    }
}

/// The kernel release, such as "6.8.0-45-generic".
pub fn os_build() -> Option<String> {
    let release = std::fs::read_to_string("/proc/sys/kernel/osrelease").ok()?;
    let release = release.trim();
    (!release.is_empty()).then(|| release.to_string())
}

pub(crate) fn parse_sweep_roots(mountinfo: &str) -> Vec<PathBuf> {
    const LOCAL_FS: &[&str] = &[
        "ext2", "ext3", "ext4", "xfs", "btrfs", "f2fs", "zfs", "tmpfs", "vfat", "exfat", "ntfs3", "fuseblk",
    ];
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for line in mountinfo.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        let Some(sep) = cols.iter().position(|&c| c == "-") else { continue };
        if cols.len() <= sep + 2 || cols.len() < 6 {
            continue;
        }
        let fs_type = cols[sep + 1];
        if !LOCAL_FS.contains(&fs_type) {
            continue;
        }
        let mount_opts = cols[5];
        if mount_opts.split(',').any(|o| o == "ro") {
            continue;
        }
        let mp = unescape_mount_field(cols[4]);
        if mp.starts_with("/proc") || mp.starts_with("/sys") || mp.starts_with("/run") {
            continue;
        }
        if seen.insert(mp.clone()) {
            out.push(PathBuf::from(mp));
        }
    }
    out
}

pub fn sweep_roots() -> Vec<PathBuf> {
    std::fs::read_to_string("/proc/self/mountinfo")
        .map(|s| parse_sweep_roots(&s))
        .unwrap_or_default()
}

pub fn pid_running(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

pub fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().mode(0o700).create(dir)
}

#[allow(dead_code)] // no caller in the tree yet
pub fn core_records() -> Result<Vec<u8>, String> {
    Err("core_records not used on unix".into())
}
#[allow(dead_code)] // no caller in the tree yet
pub fn cache_records() -> Result<Vec<u8>, String> {
    Err("cache_records not used on unix".into())
}

#[cfg(test)]
#[path = "sys_unix_tests.rs"]
mod tests;
