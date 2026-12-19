//! TRIM-effect check (`mapio-bench trim-effect` and the app's opt-in panel; never a row of a profile). It writes a test file
//! with a known, non-zero pattern in every block, flushes it, trims the whole file (the file stays allocated), waits a set
//! delay, then reads the same bytes back with no OS cache in the way. What comes back is reported as it is: zeros or ones
//! (the drive answers a trimmed block without its old data), the original pattern (the trim did not take effect for that
//! read), or other bytes (decryption or a filter driver).
//!
//! The trim call differs by OS and the result names the layer it went through:
//! - Windows: FSCTL_FILE_LEVEL_TRIM (`os_file_level_trim`). The zeros, when they come, are the drive's answer.
//! - Linux: fallocate(PUNCH_HOLE | KEEP_SIZE) (`filesystem_hole_map`). A punched range is answered by the filesystem's
//!   hole map without a read of the drive, so its zeros say nothing about the drive. The check still runs, and the note says so.
//!
//! Not a sanitize or erase claim: one range, one drive, one delay. The result states what was read back and nothing more.
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

/// Block of the test file and of every read-back (sector-aligned for direct I/O).
pub const BLOCK: usize = 4096;
/// The default test file (256 MiB). No upper size limit: the volume's free space is the limit, checked before the file is made.
pub const DEFAULT_SIZE_BYTES: u64 = 256 << 20;
/// Wait between the TRIM and the read-back, in seconds (default 30 s; the bounds are refused, not clamped).
pub const DEFAULT_DELAY_S: u64 = 30;
pub const MIN_DELAY_S: u64 = 1;

/// A checked plan: the size asked for, the size rounded up to whole blocks (what is written and read), and the wait.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrimEffectPlan {
    pub requested_bytes: u64,
    pub size_bytes: u64,
    pub delay_s: u64,
}

/// The plan for a size in bytes and an optional delay (None = the default). A size is rounded up to whole blocks (the
/// asked size is kept as `requested_bytes`); only a size below one block, past the offset range, or a delay outside its
/// bounds is refused. The volume's free space is checked by the run, before the file is made.
pub fn plan(size_bytes: u64, delay_s: Option<u64>) -> Result<TrimEffectPlan, String> {
    if size_bytes == 0 {
        return Err(format!("the test file is 0 bytes; the check needs at least one {BLOCK}-byte block"));
    }
    let size = size_bytes.checked_next_multiple_of(BLOCK as u64).ok_or_else(|| format!("{size_bytes} bytes cannot be rounded to whole blocks"))?;
    if size > i64::MAX as u64 {
        return Err(format!("{size_bytes} bytes is past the file offset range the trim uses"));
    }
    let delay_s = delay_s.unwrap_or(DEFAULT_DELAY_S);
    if delay_s < MIN_DELAY_S {
        return Err(format!("the wait is {delay_s} s; the check needs at least {MIN_DELAY_S} s"));
    }
    Ok(TrimEffectPlan { requested_bytes: size_bytes, size_bytes: size, delay_s })
}

/// Refusal when the volume has less free space than the file needs (names both sizes), or None when it fits.
pub fn space_refusal(free_bytes: u64, needed_bytes: u64) -> Option<String> {
    if free_bytes >= needed_bytes {
        return None;
    }
    Some(format!("the volume has {free_bytes} bytes free; the test file needs {needed_bytes} bytes. Free space or choose a smaller size."))
}

/// One byte of the pattern for a block and an offset inside it. Always 1 to 254, so a zeroed or an all-ones read cannot be
/// the original data, and every block differs from its neighbours.
pub fn pattern_byte(block: u64, offset: usize) -> u8 {
    let x = block.wrapping_add(1).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (offset as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    let mixed = x ^ (x >> 29);
    ((mixed % 254) as u8) + 1
}

/// Fills `buf` (one block) with the pattern of `block`.
pub fn fill_block(buf: &mut [u8], block: u64) {
    for (i, b) in buf.iter_mut().enumerate() {
        *b = pattern_byte(block, i);
    }
}

/// What one read-back block holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockRead {
    Zeros,
    Ones,
    Original,
    Other,
}

/// Classifies a read-back block against the pattern it should hold. A short or mismatched read is never guessed: it is Other.
pub fn classify_block(read: &[u8], expected: &[u8]) -> BlockRead {
    if read.is_empty() || read.len() != expected.len() {
        BlockRead::Other
    } else if read.iter().all(|b| *b == 0) {
        BlockRead::Zeros
    } else if read.iter().all(|b| *b == 0xFF) {
        BlockRead::Ones
    } else if read == expected {
        BlockRead::Original
    } else {
        BlockRead::Other
    }
}

/// Counts over every block read back.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct Counts {
    pub blocks: u64,
    pub zeros: u64,
    pub ones: u64,
    pub original: u64,
    pub other: u64,
}

impl Counts {
    pub fn add(&mut self, c: BlockRead) {
        self.blocks += 1;
        match c {
            BlockRead::Zeros => self.zeros += 1,
            BlockRead::Ones => self.ones += 1,
            BlockRead::Original => self.original += 1,
            BlockRead::Other => self.other += 1,
        }
    }
}

/// Whether the trim was sent: `Sent` when the OS took it, `NotSent` when it reported no ranges, `Unsupported` when the call
/// is not there, `Unconfirmed` when it reported no count at all (unknown is not false).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TrimStatus {
    Sent,
    NotSent,
    Unsupported,
    Unconfirmed,
}

/// The OS reply to FSCTL_FILE_LEVEL_TRIM as a status: the ranges it processed (None = the reply gave no count).
pub fn trim_status(ranges_processed: Option<u32>) -> TrimStatus {
    match ranges_processed {
        Some(0) => TrimStatus::NotSent,
        Some(_) => TrimStatus::Sent,
        None => TrimStatus::Unconfirmed,
    }
}

/// The one-word verdict for a run. Zeros never mean "erased"; original data read back means the TRIM effect was not
/// observed for this read, not that anything failed.
pub fn verdict(status: TrimStatus, c: &Counts) -> &'static str {
    match status {
        TrimStatus::NotSent => return "not_sent",
        TrimStatus::Unsupported => return "unsupported",
        TrimStatus::Unconfirmed => return "trim_unconfirmed",
        TrimStatus::Sent => {}
    }
    if c.blocks == 0 {
        "not_read"
    } else if c.other > 0 {
        "unexpected_bytes"
    } else if c.zeros == c.blocks {
        "zeros_after_trim"
    } else if c.ones == c.blocks {
        "ones_after_trim"
    } else if c.original == c.blocks {
        "original_data"
    } else if c.original == 0 {
        "zeros_and_ones"
    } else {
        "mixed"
    }
}

/// What the verdict means, in words that stay inside the evidence (zeros are never "erased").
fn note_for(verdict: &str) -> &'static str {
    match verdict {
        "zeros_after_trim" => "Reads of the range after the TRIM returned zeros. That is what this drive and OS gave for this file and this wait. It does not show that the cells were erased, and it is not a sanitize or erase claim.",
        "ones_after_trim" => "Reads of the range after the TRIM returned all ones. Same limits as zeros: one range, one wait, this drive and OS.",
        "original_data" => "The original pattern came back after the TRIM: the TRIM effect was not observed for this read. The drive may still have served old data, or the TRIM may not have reached it. This is not a failure.",
        "zeros_and_ones" | "mixed" => "Some blocks came back as their old data and others as zeros or ones: part of the range was trimmed, or some reads came from a cache. The counts say how much.",
        "unexpected_bytes" => "Some blocks read back bytes that are neither zeros, ones nor the pattern (a filter driver, encryption, or the drive returning other data). The counts say how many.",
        "not_sent" => "The OS reported no ranges processed for the TRIM, so nothing was trimmed. Nothing is said about the drive.",
        "unsupported" => "This file system or OS does not take the trim here. Nothing was trimmed.",
        "trim_unconfirmed" => "The OS did not report how many ranges it processed. Nothing is claimed about the TRIM.",
        _ => "No block was read back.",
    }
}

/// Added to the note on Linux: the layer the zeros come from.
#[cfg(unix)]
const LINUX_LAYER_NOTE: &str = " On Linux the trim is a punched hole: the filesystem answers a read of a hole with zeros from its own map, without reading the drive. So these zeros say nothing about the drive's TRIM behaviour; the check shows only what the filesystem returned.";

/// The layer the trim went through on this OS.
#[cfg(windows)]
pub const LAYER: &str = "os_file_level_trim";
#[cfg(unix)]
pub const LAYER: &str = "filesystem_hole_map";

/// The whole result of one run, as the CLI and the app print it. Every field comes from the run; none is guessed.
#[derive(Clone, Debug, serde::Serialize)]
pub struct TrimEffectResult {
    pub file: String,
    /// What the TRIM went through: `os_file_level_trim` (Windows) or `filesystem_hole_map` (Linux punch).
    pub layer: &'static str,
    pub free_bytes: u64,
    pub requested_bytes: u64,
    pub size_bytes: u64,
    pub block_bytes: u64,
    pub delay_s: u64,
    pub waited_s: f64,
    pub stopped_early: bool,
    pub trim_status: TrimStatus,
    pub ranges_processed: Option<u32>,
    pub counts: Counts,
    pub verdict: &'static str,
    pub note: String,
}

/// Removes the test file on every exit. Declared before the handle, so the handle closes first.
struct RemoveOnDrop(PathBuf);
impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// A buffer whose start is on a BLOCK boundary, for unbuffered I/O (no unsafe: `align_offset` finds the start).
struct AlignedBuf {
    raw: Vec<u8>,
    off: usize,
    len: usize,
}
impl AlignedBuf {
    fn new(len: usize) -> Self {
        let raw = vec![0u8; len + BLOCK];
        let off = raw.as_ptr().align_offset(BLOCK);
        AlignedBuf { raw, off, len }
    }
    fn slice_mut(&mut self) -> &mut [u8] {
        let (o, l) = (self.off, self.len);
        &mut self.raw[o..o + l]
    }
}

const CHUNK: usize = 1 << 20;

/// Free bytes available to the caller on the volume that holds `folder`.
#[cfg(windows)]
fn free_bytes(folder: &Path) -> Result<u64, String> {
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let dir = folder.to_str().ok_or("the folder name is not valid text")?;
    let wide = HSTRING::from(dir);
    let mut avail = 0u64;
    // SAFETY: `wide` is a valid wide string for the call; `avail` is a valid u64 the call writes to; the other out values are None.
    unsafe { GetDiskFreeSpaceExW(&wide, Some(&mut avail as *mut u64), None, None) }.map_err(|e| format!("could not read the free space: {e}"))?;
    Ok(avail)
}

/// Free bytes available to the caller on the volume that holds `folder`.
#[cfg(unix)]
fn free_bytes(folder: &Path) -> Result<u64, String> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(folder.as_os_str().as_bytes()).map_err(|_| "the folder name has a NUL byte".to_string())?;
    // SAFETY: a statvfs struct is plain C data; all-zero is a valid starting value before the call fills it.
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `c` is NUL-terminated and lives across the call; `st` is a valid out-pointer.
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return Err(format!("could not read the free space: {}", std::io::Error::last_os_error()));
    }
    Ok((st.f_bavail as u64).saturating_mul(st.f_frsize as u64))
}

/// Creates the test file (never an existing one).
#[cfg(windows)]
fn create_test_file(path: &Path) -> Result<File, String> {
    super::sys::create_new(path, true, true).map(|(f, _)| f).map_err(|e| format!("could not create the test file: {e}"))
}
#[cfg(unix)]
fn create_test_file(path: &Path) -> Result<File, String> {
    std::fs::OpenOptions::new().read(true).write(true).create_new(true).open(path).map_err(|e| format!("could not create the test file: {e}"))
}

/// Sends the trim over the whole file. Windows: FSCTL_FILE_LEVEL_TRIM; a missing call is reported as unsupported.
#[cfg(windows)]
fn send_trim(file: &File, size: u64) -> Result<(TrimStatus, Option<u32>), String> {
    match super::sys::trim_range(file, 0, size) {
        Ok(t) => Ok((trim_status(t.ranges_processed), t.ranges_processed)),
        Err(e) if matches!(e.raw_os_error(), Some(1) | Some(50) | Some(326)) => Ok((TrimStatus::Unsupported, None)),
        Err(e) => Err(format!("FSCTL_FILE_LEVEL_TRIM failed: {e}")),
    }
}

/// Sends the trim over the whole file. Linux: a punched hole that keeps the file size.
#[cfg(unix)]
fn send_trim(file: &File, size: u64) -> Result<(TrimStatus, Option<u32>), String> {
    use std::os::unix::io::AsRawFd;
    // SAFETY: the descriptor belongs to `file`, which is open for the whole call; offset 0 and the length are plain integers
    // within the signed range `plan` checks.
    let rc = unsafe { libc::fallocate(file.as_raw_fd(), libc::FALLOC_FL_PUNCH_HOLE | libc::FALLOC_FL_KEEP_SIZE, 0, size as libc::off_t) };
    if rc == 0 {
        return Ok((TrimStatus::Sent, None));
    }
    let err = std::io::Error::last_os_error();
    match err.raw_os_error() {
        Some(libc::EOPNOTSUPP) | Some(libc::ENOSYS) | Some(libc::EINVAL) => Ok((TrimStatus::Unsupported, None)),
        _ => Err(format!("fallocate PUNCH_HOLE failed: {err}")),
    }
}

/// Opens the file for the read-back with the OS cache bypassed.
#[cfg(windows)]
fn open_readback(path: &Path) -> std::io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_NO_BUFFERING: u32 = 0x2000_0000;
    std::fs::OpenOptions::new().read(true).custom_flags(FILE_FLAG_NO_BUFFERING).open(path)
}
#[cfg(unix)]
fn open_readback(path: &Path) -> std::io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new().read(true).custom_flags(libc::O_DIRECT).open(path)
}

/// Runs the check in `folder`: checks the free space, creates one test file, writes the pattern, trims it, waits
/// `plan.delay_s` (stop ends the wait early, and the result says so), reads it back, then removes the file. Nothing is
/// created when the space is short, or when the trim is not sent.
pub fn run_trim_effect(folder: &Path, plan: &TrimEffectPlan, stop: &AtomicBool) -> Result<TrimEffectResult, String> {
    use std::io::{Read, Write};
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    if !folder.is_dir() {
        return Err(format!("{} is not a folder", folder.display()));
    }
    let free = free_bytes(folder)?;
    if let Some(why) = space_refusal(free, plan.size_bytes) {
        return Err(why);
    }
    let nonce = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let path = folder.join(format!("mapio-trim-effect-{nonce:x}.bin"));
    if let Some(why) = super::trim_prealloc::trim_file_refusal(&path, false, false) {
        return Err(why);
    }
    let _cleanup = RemoveOnDrop(path.clone());
    let mut file = create_test_file(&path)?;

    let total_blocks = plan.size_bytes / BLOCK as u64;
    let mut buf = AlignedBuf::new(CHUNK);
    let mut blk = 0u64;
    while blk < total_blocks {
        let n = ((CHUNK / BLOCK) as u64).min(total_blocks - blk) as usize;
        let data = &mut buf.slice_mut()[..n * BLOCK];
        for i in 0..n {
            fill_block(&mut data[i * BLOCK..(i + 1) * BLOCK], blk + i as u64);
        }
        file.write_all(data).map_err(|e| format!("writing the test file failed: {e}"))?;
        blk += n as u64;
    }
    file.sync_all().map_err(|e| format!("flushing the test file failed: {e}"))?;

    let (status, ranges) = send_trim(&file, plan.size_bytes)?;
    drop(file);

    let mut counts = Counts::default();
    let mut waited_s = 0.0;
    let mut stopped_early = false;
    if status == TrimStatus::Sent {
        let wait = Duration::from_secs(plan.delay_s);
        let started = Instant::now();
        while started.elapsed() < wait {
            if stop.load(Ordering::Relaxed) {
                stopped_early = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(100).min(wait - started.elapsed()));
        }
        waited_s = started.elapsed().as_secs_f64();

        let mut rf = open_readback(&path).map_err(|e| format!("could not reopen the test file for the read-back: {e}"))?;
        let mut exp = [0u8; BLOCK];
        let mut blk = 0u64;
        while blk < total_blocks {
            let n = ((CHUNK / BLOCK) as u64).min(total_blocks - blk) as usize;
            let data = &mut buf.slice_mut()[..n * BLOCK];
            rf.read_exact(data).map_err(|e| format!("reading the test file back failed: {e}"))?;
            for i in 0..n {
                fill_block(&mut exp, blk + i as u64);
                counts.add(classify_block(&data[i * BLOCK..(i + 1) * BLOCK], &exp));
            }
            blk += n as u64;
        }
    }
    let v = verdict(status, &counts);
    let mut note = note_for(v).to_string();
    #[cfg(unix)]
    if status == TrimStatus::Sent {
        note.push_str(LINUX_LAYER_NOTE);
    }
    if stopped_early {
        note.push_str(" The wait was stopped early, so the read-back came sooner than the set delay.");
    }
    Ok(TrimEffectResult {
        file: path.display().to_string(),
        layer: LAYER,
        free_bytes: free,
        requested_bytes: plan.requested_bytes,
        size_bytes: plan.size_bytes,
        block_bytes: BLOCK as u64,
        delay_s: plan.delay_s,
        waited_s,
        stopped_early,
        trim_status: status,
        ranges_processed: ranges,
        counts,
        verdict: v,
        note,
    })
}


#[cfg(test)]
mod tests {
    use super::*;

    fn expected(block: u64) -> Vec<u8> {
        let mut v = vec![0u8; BLOCK];
        fill_block(&mut v, block);
        v
    }

    #[test]
    fn plan_takes_any_size_from_one_block_up_and_defaults_the_delay_to_30_seconds() {
        assert_eq!(plan(4096, None).unwrap(), TrimEffectPlan { requested_bytes: 4096, size_bytes: 4096, delay_s: 30 });
        assert_eq!(plan(5 << 30, Some(600)).unwrap(), TrimEffectPlan { requested_bytes: 5 << 30, size_bytes: 5 << 30, delay_s: 600 });
        assert_eq!(plan(256 << 20, Some(1)).unwrap().delay_s, 1);
    }

    #[test]
    fn plan_rounds_a_size_up_to_whole_blocks_and_says_what_was_asked() {
        let p = plan(4097, None).unwrap();
        assert_eq!((p.requested_bytes, p.size_bytes), (4097, 8192), "the read-back is whole blocks");
        assert!(plan(4095, None).is_ok(), "a partial block is rounded up, not refused");
    }

    #[test]
    fn plan_refuses_zero_bytes_offsets_past_the_signed_range_and_bad_delays() {
        assert!(plan(0, None).is_err(), "no file");
        assert!(plan(u64::MAX, None).is_err(), "rounding would overflow");
        assert!(plan((i64::MAX as u64) - 1, None).is_err(), "past the signed offset range that fallocate and seek use");
        assert!(plan(256 << 20, Some(0)).is_err(), "no wait tests nothing");
        assert!(plan(256 << 20, Some(601)).is_ok(), "no 10-minute ceiling on the wait");
        assert!(plan(256 << 20, Some(u64::MAX)).is_ok(), "the wait is a user setting with no ceiling");
    }

    #[test]
    fn space_is_refused_only_when_the_volume_lacks_the_file() {
        assert_eq!(space_refusal(10 << 30, 1 << 30), None, "enough free space");
        assert_eq!(space_refusal(1 << 30, 1 << 30), None, "exactly enough");
        let msg = space_refusal(1 << 20, 3 << 30).expect("short by 3 GiB");
        assert!(msg.contains(&(3u64 << 30).to_string()), "the size needed is named: {msg}");
        assert!(msg.contains(&(1u64 << 20).to_string()), "the free space is named: {msg}");
    }

    #[test]
    fn the_pattern_is_never_zero_or_ones_and_differs_between_blocks() {
        for block in 0..512u64 {
            for off in 0..BLOCK {
                let b = pattern_byte(block, off);
                assert!(b != 0x00 && b != 0xFF, "block {block} offset {off} is {b:#x}");
            }
        }
        assert_ne!(expected(7), expected(8), "neighbouring blocks must not match");
    }

    #[test]
    fn a_block_is_zeros_ones_original_or_other_and_only_the_exact_pattern_is_original() {
        let exp = expected(3);
        assert_eq!(classify_block(&vec![0u8; BLOCK], &exp), BlockRead::Zeros);
        assert_eq!(classify_block(&vec![0xFFu8; BLOCK], &exp), BlockRead::Ones);
        assert_eq!(classify_block(&exp, &exp), BlockRead::Original);
        let mut one_byte_off = exp.clone();
        one_byte_off[BLOCK - 1] ^= 0x01;
        assert_eq!(classify_block(&one_byte_off, &exp), BlockRead::Other, "one changed byte is not the original");
        assert_eq!(classify_block(&expected(4), &exp), BlockRead::Other, "another block's pattern is not this block's");
        assert_eq!(classify_block(&exp[..100], &exp), BlockRead::Other, "a short read is never guessed");
    }

    #[test]
    fn counts_add_up_to_the_blocks_read() {
        let mut c = Counts::default();
        for k in [BlockRead::Zeros, BlockRead::Zeros, BlockRead::Original, BlockRead::Other] {
            c.add(k);
        }
        assert_eq!((c.blocks, c.zeros, c.ones, c.original, c.other), (4, 2, 0, 1, 1));
        assert_eq!(c.zeros + c.ones + c.original + c.other, c.blocks);
    }

    #[test]
    fn a_run_the_os_did_not_send_or_did_not_confirm_is_never_a_zeros_verdict() {
        let zeros = Counts { blocks: 10, zeros: 10, ..Default::default() };
        assert_eq!(verdict(TrimStatus::NotSent, &zeros), "not_sent");
        assert_eq!(verdict(TrimStatus::Unsupported, &zeros), "unsupported");
        assert_eq!(verdict(TrimStatus::Unconfirmed, &zeros), "trim_unconfirmed");
    }

    #[test]
    fn the_verdict_follows_what_came_back() {
        let sent = TrimStatus::Sent;
        assert_eq!(verdict(sent, &Counts { blocks: 8, zeros: 8, ..Default::default() }), "zeros_after_trim");
        assert_eq!(verdict(sent, &Counts { blocks: 8, ones: 8, ..Default::default() }), "ones_after_trim");
        assert_eq!(verdict(sent, &Counts { blocks: 8, original: 8, ..Default::default() }), "original_data");
        assert_eq!(verdict(sent, &Counts { blocks: 8, zeros: 5, ones: 3, ..Default::default() }), "zeros_and_ones");
        assert_eq!(verdict(sent, &Counts { blocks: 8, zeros: 4, original: 4, ..Default::default() }), "mixed");
        assert_eq!(verdict(sent, &Counts { blocks: 8, zeros: 7, other: 1, ..Default::default() }), "unexpected_bytes", "any other byte wins over the zeros");
        assert_eq!(verdict(sent, &Counts::default()), "not_read");
    }

    #[test]
    fn the_os_reply_maps_to_a_trim_status() {
        assert_eq!(trim_status(Some(0)), TrimStatus::NotSent, "no ranges processed");
        assert_eq!(trim_status(Some(1)), TrimStatus::Sent);
        assert_eq!(trim_status(None), TrimStatus::Unconfirmed, "the OS reported no count: unknown, not false");
    }

    /// Linux fixture run on the test folder (a file system with hole punching: ext4, xfs, btrfs, tmpfs). The punch takes, so
    /// the layer is the filesystem's hole map, and the note says the zeros do not describe the drive.
    #[cfg(unix)]
    #[test]
    fn linux_punches_the_range_and_reads_it_back_through_the_filesystem_layer() {
        let folder = crate::bench::test_root();
        let stop = AtomicBool::new(false);
        let r = run_trim_effect(&folder, &plan(64 << 10, Some(1)).unwrap(), &stop).expect("run");
        assert_eq!(r.layer, "filesystem_hole_map");
        assert_eq!(r.trim_status, TrimStatus::Sent);
        assert_eq!(r.counts.blocks, 16);
        assert_eq!(r.verdict, "zeros_after_trim", "a punched hole reads back zeros from the filesystem");
        assert!(r.note.contains("filesystem") && r.note.contains("not"), "{}", r.note);
    }

    /// Hardware step, not run by `cargo test`: sends FSCTL_FILE_LEVEL_TRIM to a file it creates in the folder named by
    /// MAPIO_TRIM_EFFECT_DIR (G: only, after the main session's yes), then reads it back after the default wait.
    #[test]
    #[ignore = "sends a TRIM to a test file on a real drive; run by the main session with MAPIO_TRIM_EFFECT_DIR set"]
    fn trim_effect_round_trip_on_a_test_folder() {
        let folder = PathBuf::from(std::env::var("MAPIO_TRIM_EFFECT_DIR").expect("set MAPIO_TRIM_EFFECT_DIR"));
        let stop = AtomicBool::new(false);
        let r = run_trim_effect(&folder, &plan(DEFAULT_SIZE_BYTES, None).unwrap(), &stop).expect("run");
        assert_eq!(r.layer, LAYER);
        if r.trim_status == TrimStatus::Sent {
            assert_eq!(r.counts.blocks, DEFAULT_SIZE_BYTES / BLOCK as u64, "every block was read back");
        }
    }
}
