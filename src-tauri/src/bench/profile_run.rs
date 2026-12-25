//! Drive profile run: one new file written sequentially (1 MiB, QD8 by default, direct, write-through) in passes that
//! follow each other with no idle, logged once per second; then the analysis in `profile.rs`. Uses the engine's own I/O
//! layer (`sys`: IOCP on Windows, io_uring on Linux), its request slots, its batch-stamped timing (docs/TIMING-CONTRACT.md:
//! one clock read per completion batch, used as the next submit's start) and its buffer tagging.
//!
//! Safety (what stands between a typed path and a write):
//! - the target is resolved to its volume and disk and every drive gets the same checks (`profile_guard`);
//!   the system disk, C:, links to elsewhere, relative, UNC and verbatim paths are refused;
//! - the drive's health log (temperature, Critical Warning, Media Errors) must be readable before the run, a drive that
//!   already reports Media Errors is not written to, and the log is polled every second by a monitor thread while it runs:
//!   75 C, a Critical Warning, new Media Errors, a lost link, another serial behind the disk and an unreadable temperature
//!   stop it; so does the drive's host-written counter leaving 2% of the bytes written (checked during the run);
//! - the wear cap comes from the drive's own endurance estimate (log page 09h) when it reports one, else from the ledger
//!   or the labelled 50 TB default; the campaign total is judged by the drive's own counter against the ledger's start;
//! - the trim after the run must be able to run (elevation, tool, file system), or the run does not start;
//! - the file lives in its own folder `mapio-bench-<pid>-<ms>` as `mapio-bench.tmp`, so the startup sweep removes it after
//!   a crash, and the target folder is registered as a sweep root in MapIO's fixed data folder. The sweep runs at the
//!   start of the desktop app (Windows and Linux) and at the start of every `mapio-bench drive-profile`. The folder and file
//!   are removed on every exit path of this process (end, stop, error, panic), the free space is read again afterwards and
//!   the volume is trimmed once the file is deleted.

use super::profile::{self, Cleanup, DriveProfileResult, HealthSnap, Plan, ProfileConfig, Refusal, RunExtras, Sample, StopReason};
use super::profile_guard::{self as guard, DriveAccess, DriveIdent, Ledger, Log02, RealDrive, TrimOutcome};
use super::sys;
use super::worker::{mix_seed, tag_block, Aligned, IoMem, Xor};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The file name inside the run folder (the name the startup sweep deletes).
const FILE_NAME: &str = "mapio-bench.tmp";

/// Removes the file and folder when dropped, on every exit path, and reads the free space again.
struct Cleaner {
    /// Raw whole-disk run: there is no file or folder to remove and no volume to read.
    raw: bool,
    file: PathBuf,
    dir: PathBuf,
    target: String,
    drive: Arc<dyn DriveAccess>,
    /// `(total bytes, total free bytes)` of the volume read at the start of the run (one reading, the fill level's basis).
    space_before: Option<(u64, u64)>,
    done: Option<Cleanup>,
}

impl Cleaner {
    fn run(&mut self) -> Cleanup {
        if let Some(c) = &self.done {
            return c.clone();
        }
        if self.raw {
            let c = Cleanup { deleted: true, free_before_bytes: None, capacity_before_bytes: None, free_after_bytes: None };
            self.done = Some(c.clone());
            return c;
        }
        let file_gone = match std::fs::remove_file(&self.file) {
            Ok(()) => true,
            Err(e) => e.kind() == std::io::ErrorKind::NotFound,
        };
        let dir_gone = std::fs::remove_dir(&self.dir).is_ok() || !self.dir.exists();
        let after = self.drive.volume_space(&self.target);
        let c = Cleanup {
            deleted: file_gone && dir_gone,
            free_before_bytes: self.space_before.map(|s| s.1),
            capacity_before_bytes: self.space_before.map(|s| s.0),
            free_after_bytes: after.map(|s| s.1),
        };
        self.done = Some(c.clone());
        c
    }
}

impl Drop for Cleaner {
    fn drop(&mut self) {
        self.run();
    }
}

/// Disk full, by number: Windows ERROR_DISK_FULL 112, Linux ENOSPC 28; or the NTSTATUS / errno text of a completion.
fn is_disk_full_code(code: u32) -> bool {
    code == 112 || code == 28
}
fn is_disk_full(msg: &str) -> bool {
    msg.contains("0xC000007F") || msg.contains("errno 28") || msg.contains("disk full") || msg.contains("(code 112)") || msg.contains("(code 28)")
}

#[cfg(windows)]
fn done_ok(s: &sys::Slot) -> Result<(), String> {
    sys::outcome(s)
}
#[cfg(unix)]
fn done_ok(s: &sys::Slot) -> Result<(), String> {
    sys::outcome(s).map(|_| ()).map_err(|e| format!("errno {e}"))
}

/// Enables SeManageVolumePrivilege in this process's token. Call it BEFORE the test file is opened: NTFS checks the
/// privilege when the handle is opened, so enabling it after `create_new` leaves SetFileValidData with
/// ERROR_PRIVILEGE_NOT_HELD (0x80070522) even in an elevated process.
fn enable_manage_volume_privilege() -> bool {
    sys::enable_manage_volume_privilege().is_ok()
}

/// Runs the privilege enable, then the open, in that order, and returns what the enable found with the opened value.
/// The seam keeps the order testable without a drive.
fn enable_then_open<H>(enable: impl FnOnce() -> bool, open: impl FnOnce() -> Result<H, String>) -> Result<(bool, H), String> {
    let privileged = enable();
    let handle = open()?;
    Ok((privileged, handle))
}

/// Reserve `size` bytes for the file. Windows: `set_len`, then `SetFileValidData` so the writes do not serialize at the
/// valid-data length (needs SeManageVolumePrivilege, held only if `privileged` came from an enable before the open; without
/// it the run still works and the queue-depth check says if QD was not applied). Linux: `fallocate` (unwritten extents),
/// falling back to `set_len`.
fn reserve(f: &std::fs::File, size: u64, privileged: bool) -> Result<Option<String>, String> {
    #[cfg(windows)]
    {
        f.set_len(size).map_err(|e| format!("could not size the test file: {e}"))?;
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::Storage::FileSystem::SetFileValidData;
        if !privileged {
            return Ok(Some("SeManageVolumePrivilege is not available: writes past the valid-data length may run one at a time".into()));
        }
        // SAFETY: the handle is the open test file, which this call created and owns.
        match unsafe { SetFileValidData(HANDLE(f.as_raw_handle() as _), size as i64) } {
            Ok(()) => Ok(None),
            Err(e) => Ok(Some(format!("SetFileValidData failed: {e}"))),
        }
    }
    #[cfg(not(windows))]
    let _ = privileged;
    #[cfg(unix)]
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        let rc = unsafe { libc::fallocate(f.as_raw_fd(), 0, 0, size as libc::off_t) };
        if rc == 0 {
            return Ok(None);
        }
        let e = std::io::Error::last_os_error();
        if e.raw_os_error() == Some(libc::ENOSPC) {
            return Err(format!("could not reserve {size} bytes: disk full"));
        }
        f.set_len(size).map_err(|e| format!("could not size the test file: {e}"))?;
        Ok(Some(format!("fallocate unavailable ({e}); sparse file used, allocation happens while writing")))
    }
}

#[derive(Debug)]
pub struct RunOutput {
    pub result: DriveProfileResult,
    pub markdown: String,
    pub json: String,
    pub csv: String,
}

fn snap(l: &Log02) -> HealthSnap {
    HealthSnap {
        percentage_used: l.percentage_used,
        data_units_written: l.data_units_written.min(u64::MAX as u128) as u64,
        written_bytes: l.written_bytes().min(u64::MAX as u128) as u64,
        media_errors: l.media_errors.min(u64::MAX as u128) as u64,
        critical_warning: l.critical_warning,
        temp_c: l.temp_c,
    }
}

fn data_dir_of(cfg: &ProfileConfig) -> PathBuf {
    cfg.data_dir.as_ref().map(PathBuf::from).unwrap_or_else(guard::data_dir)
}

/// The ledger of this drive: the configured file, else `wear-ledger-<serial>.json` in MapIO's data folder.
fn ledger_path_of(cfg: &ProfileConfig, serial: &str) -> PathBuf {
    match &cfg.wear_ledger {
        Some(p) => PathBuf::from(p),
        None => guard::default_ledger_path(serial, &data_dir_of(cfg), None),
    }
}

/// Everything checked before a byte is written: target syntax and identity, the health log (readable,
/// no Critical Warning, no Media Errors yet), that the trim can run, the drive's endurance estimate and the wear cap, the
/// plan itself and, for a run, the confirmed token. Writes nothing. The plan carries the identity, the wear numbers and
/// the token the confirmation is bound to.
/// The disk number of a Windows raw path (`\\.\PhysicalDrive3`), if it is one.
pub fn raw_disk_of(t: &str) -> Option<u32> {
    let l = t.trim().to_ascii_lowercase();
    l.strip_prefix(r"\\.\physicaldrive").or_else(|| l.strip_prefix("//./physicaldrive")).and_then(|d| d.parse().ok())
}

/// Whether a target text names the raw run's disk: on Linux the namespace path itself (`/dev/nvme1n1`), on Windows the
/// disk number's `\\.\PhysicalDrive<N>`. Pure.
pub fn raw_device_matches(target: &str, raw: &profile::RawTargetCfg) -> bool {
    match &raw.device {
        Some(dev) => target.trim() == dev.trim(),
        None => raw_disk_of(target) == Some(raw.disk_number),
    }
}

/// The three serials a Linux raw run compares: the one typed (`--raw-serial`), the namespace controller's sysfs serial and
/// its Identify Controller serial. All three must name the same drive; a blank one is unknown and refuses. Pure.
pub fn linux_raw_serials_agree(typed: &str, sysfs: &str, identify: &str) -> Result<(), String> {
    use crate::probe::serial_guard::normalize_serial;
    let want = normalize_serial(typed);
    if want.is_empty() {
        return Err("Refused: no serial was typed for this raw run; the drive is named by its serial.".into());
    }
    let sys = normalize_serial(sysfs);
    if sys.is_empty() {
        return Err("Refused: the drive's sysfs serial could not be read, so it cannot be matched to --raw-serial.".into());
    }
    if sys != want {
        return Err(format!("Refused: the sysfs serial '{}' is not --raw-serial '{}'.", sysfs.trim(), typed.trim()));
    }
    let id = normalize_serial(identify);
    if id.is_empty() {
        return Err("Refused: the drive's Identify serial could not be read, so it cannot be matched to --raw-serial.".into());
    }
    if id != want {
        return Err(format!("Refused: the Identify serial '{}' is not --raw-serial '{}'.", identify.trim(), typed.trim()));
    }
    Ok(())
}

/// The sysfs `size` of a block device (512-byte sectors, always, whatever the logical block size) as bytes. Pure.
pub fn sysfs_sectors_to_bytes(text: &str) -> Result<u64, String> {
    let sectors: u64 = text.trim().parse().map_err(|_| format!("Refused: the device size '{}' is not a sector count.", text.trim()))?;
    if sectors == 0 {
        return Err("Refused: the device reports 0 sectors.".into());
    }
    sectors.checked_mul(512).ok_or_else(|| "Refused: the device size overflows.".to_string())
}

/// A raw run writes one whole pass: a namespace smaller than the pass is refused before the write. Pure.
pub fn raw_size_refusal(name: &str, size_bytes: u64, pass: u64) -> Option<String> {
    (size_bytes < pass).then(|| format!("Refused: {name} is {size_bytes} bytes, smaller than the planned pass of {pass} bytes."))
}

/// A file-mode run's probe snapshot: the volume's letter on Windows; on Linux the target is a folder, so the snapshot is taken
/// of the drive's namespace (`/dev/nvme1n1`), which `take_snapshot` cannot parse from a folder path.
fn snapshot_of(ident: &DriveIdent) -> Option<super::probe_record::ProbeSnapshot> {
    if cfg!(windows) { super::probe_record::take_snapshot(&ident.target).ok() } else { super::probe_record::take_disk_arg(&format!("/dev/{}", ident.disk)).ok() }
}

/// The probe snapshot of a raw run: on Windows by disk number (as before); on Linux by the namespace path, because the disk
/// number there is the disk-list index and not a controller instance.
fn raw_probe_snapshot(ident: &DriveIdent) -> super::probe_record::ProbeSnapshot {
    if cfg!(windows) {
        super::probe_record::run_snapshot(ident.disk_number, &ident.target)
    } else {
        super::probe_record::run_snapshot(None, &ident.target)
    }
}

#[cfg(windows)]
type RawLock = sys::VolumeLocks;
#[cfg(not(windows))]
type RawLock = sys::VolumeLocks;

struct RawSetup {
    port: sys::Port,
    lock: Option<RawLock>,
    purge: Option<crate::purge::PurgeRecord>,
    notes: Vec<String>,
}

/// Linux: opens the named namespace (`--raw-device /dev/nvmeCnN`) for a raw run. The order is the one the Linux raw gate
/// takes: the serials and the gate on the live namespace, a size check, the coordinator's exclusive hold with the mount, holder,
/// partition and swap audit, then the purge if one is asked for, sent under that hold through `with_format_hold`, a re-audit of
/// the signatures the purge left, a size and serial re-read, and the write open with the serial re-read on its fd. Every refusal
/// happens before the first write.
#[cfg(not(windows))]
fn raw_setup(raw: &profile::RawTargetCfg, ident: &DriveIdent, pass: u64, flush_timeout_s: Option<u64>) -> Result<RawSetup, String> {
    let dev = raw.device.as_deref().ok_or("Refused: a Linux raw run names its namespace with --raw-device /dev/nvme<C>n<N>.")?;
    let index = ident.disk_number.ok_or("Refused: the namespace has no controller number.")?;
    let name = ident.disk.clone();
    let info = sys::physical_info_namespace(&name, index)?;
    let controller = ident.controller.clone().ok_or("Refused: the namespace has no NVMe controller to read its Identify serial from.")?;
    let (identify_serial, _model, _fw) = super::profile_guard::identify_controller(&controller)?;
    super::profile_run::linux_raw_serials_agree(&raw.serial, &info.serial, &identify_serial)?;
    super::runner::check_raw_gate(&info, true, &raw.serial, raw.confirm_token.as_deref())?;
    let sysfs_text = std::fs::read_to_string(format!("/sys/block/{name}/size")).map_err(|e| format!("Refused: could not read /sys/block/{name}/size: {e}"))?;
    let sysfs_size = sysfs_sectors_to_bytes(&sysfs_text)?;
    if let Some(e) = raw_size_refusal(&name, sysfs_size, pass) {
        return Err(e);
    }
    // The coordinator's exclusive hold first: the audit (mounts, holders, partitions, swap, root) and the signature scan run now,
    // and the hold stays for the whole run. A purge asked for below is sent under this hold, never before it.
    // A purge that is asked for is the next step, so the hold may take a partition table the Format will erase.
    let lock = sys::lock_and_dismount_namespace(&name, &info.serial, raw.purge_first)?;
    let mut purge = None;
    if raw.purge_first {
        let plan = crate::purge::plan_purge(index, Some(&info.serial), None, raw.erase).map_err(|e| format!("The secure erase before the run could not be planned: {}", e.msg))?;
        let bound = lock.bound_namespace();
        let initial = if plan.method.is_sanitize() { super::offline::HoldReason::SanitizeUnverified } else { super::offline::HoldReason::FormatUnverified };
        lock.plan_sanitize(plan.armed);
        let run = |gate: &crate::bench::format_hold::SendGate<'_>| crate::purge::purge_user_data_at(index, Some(&info.serial), None, true, bound.as_deref(), &plan, gate);
        let rec = lock
            .with_format_hold(
                initial,
                plan.want.clone(),
                run,
                |e| e.format_sent,
                |r| r.sector_bytes_after > 0,
                |msg| crate::purge::PurgeError { msg, format_sent: false, sanitize: false },
                |msg| crate::purge::PurgeError { msg, format_sent: true, sanitize: plan.method.is_sanitize() },
                |rec| {
                    // Inside the hold: a mismatch here keeps the hold and refuses raw writes, the same as a readback failure.
                    if rec.sector_bytes_after > 0 {
                        return Err("The purge changed the LBA format, which a drive profile never asks for; the namespace is not opened.".into());
                    }
                    let after = sys::physical_info_namespace(&name, index)?;
                    crate::bench::format_hold::purge_readback_check(info.size, &info.serial, after.size, &after.serial)
                        .map_err(|why| format!("Refused: {dev} reports another size or serial after the purge; it is not opened: {why}."))
                },
            )
            .map_err(|e| {
                format!("The secure erase before the run did not complete; the run wrote nothing. {} {}", if e.format_sent { "The erase command may have reached the drive; the namespace is not opened." } else { "No erase command was sent." }, e.msg)
            })?;
        purge = Some(rec);
    }
    let port = sys::open_physical_namespace_async(&name, true, true, true, true, &info.serial).map_err(|e| format!("could not open {dev}: {e}"))?;
    sys::set_flush_limit(&port, flush_timeout_s);
    let mut notes = vec![format!("raw whole-disk run on {dev} ({}, serial {}); no partition mounted; opened exclusively", info.model, info.serial)];
    if let Some(rec) = &purge {
        notes.push(format!("erased before the fills: {} in {:.1} s{}", rec.method, rec.seconds, rec.experimental.as_ref().map(|e| format!(". {e}")).unwrap_or_default()));
    }
    Ok(RawSetup { port, lock: Some(lock), purge, notes })
}

/// Opens the disk for a raw run: re-checks the gate against the live disk, takes it offline (nothing is dismounted; any
/// volume found is a refusal), runs the optional NVMe Format on the same hold, and opens the device with the serial check.
#[cfg(windows)]
fn raw_setup(raw: &profile::RawTargetCfg, ident: &DriveIdent, pass: u64, flush_timeout_s: Option<u64>) -> Result<RawSetup, String> {
    let n = raw.disk_number;
    super::profile_guard::raw_serial_named(raw)?;
    let info = sys::physical_info(n)?;
    let snap = super::probe_record::take_disk_snapshot(n);
    let wser = super::probe_record::resolve_chosen_serial(&snap, &info.serial, &raw.serial)?;
    super::runner::check_raw_gate(&info, true, &wser, raw.confirm_token.as_deref())?;
    if info.size < pass {
        return Err(format!("Refused: PhysicalDrive{n} is {} bytes, smaller than the planned pass of {pass} bytes.", info.size));
    }
    let lock = sys::lock_raw_target_volumes(n, &wser)?;
    let mut notes = vec![format!("raw whole-disk run on PhysicalDrive{n} ({}, Identify serial {}); the disk was held offline for the run", info.model, ident.serial)];
    let mut purge = None;
    if raw.purge_first {
        let not_owned = lock.guard_not_owned();
        let plan = crate::purge::plan_purge(n, Some(&ident.serial), None, raw.erase).map_err(|e| format!("The secure erase before the run could not be planned: {}", e.msg))?;
        let run = |gate: &crate::bench::format_hold::SendGate<'_>| crate::purge::purge_user_data_at(n, Some(&ident.serial), None, true, None, &plan, gate);
        let initial = if plan.method.is_sanitize() { super::offline::HoldReason::SanitizeUnverified } else { super::offline::HoldReason::FormatUnverified };
        lock.plan_sanitize(plan.armed);
        let res = match super::runner::purge_blocked_by_users_offline(not_owned) {
            Some(msg) => Err(crate::purge::PurgeError::from(msg)),
            None => lock.with_format_hold(initial, plan.want.clone(), run, |e| e.format_sent, |r| r.sector_bytes_after > 0, |msg| crate::purge::PurgeError { msg, format_sent: false, sanitize: false }, |msg| crate::purge::PurgeError { msg, format_sent: true, sanitize: plan.method.is_sanitize() }, |rec| plan.check_record(rec)),
        };
        match res {
            Ok(rec) => {
                if rec.sector_bytes_after > 0 {
                    return Err("The purge changed the LBA format, which a drive profile never asks for; the disk is kept offline.".into());
                }
                notes.push(format!("erased before the fills: {} in {:.1} s{}", rec.method, rec.seconds, rec.experimental.as_ref().map(|e| format!(". {e}")).unwrap_or_default()));
                purge = Some(rec);
            }
            Err(e) => {
                return Err(format!("The secure erase before the run did not complete; the run wrote nothing. {} {}", if e.format_sent { "The erase command may have reached the drive; the disk is kept offline." } else { "No erase command was sent." }, e.msg));
            }
        }
        let after = sys::physical_info(n)?;
        if after.size != info.size || !after.serial.trim().eq_ignore_ascii_case(info.serial.trim()) {
            return Err(format!("Refused: PhysicalDrive{n} reports another size or serial after the purge ({} bytes, serial {}); the disk is kept offline.", after.size, after.serial));
        }
    }
    let port = sys::open_physical_async(n, true, true, true, true, &wser).map_err(|e| format!("could not open PhysicalDrive{n}: {e}"))?;
    sys::set_flush_limit(&port, flush_timeout_s);
    Ok(RawSetup { port, lock: Some(lock), purge, notes })
}

/// The extra the plan token carries: empty for a file run, the whole-disk mode and the purge flag for a raw run.
pub fn token_extra(plan: &Plan) -> String {
    if !plan.raw {
        return String::new();
    }
    let suffix = if plan.purge_first && plan.erase.sanitize().is_some() { format!("|erase={}", plan.erase.id()) } else { String::new() };
    format!("raw|purge={}{suffix}", plan.purge_first as u8)
}

/// The health log and endurance gates both modes share: the safety stops must be armable and the drive must be clean.
fn health_gate(drive: &dyn DriveAccess, ident: &DriveIdent) -> Result<Log02, Refusal> {
    let gate = |s: String| Refusal::Gate(s);
    let log = drive.read_log02(ident).map_err(|e| gate(format!("Refused: the safety stops cannot be armed: {e}. Without the drive's temperature, Critical Warning and Media Errors a drive profile does not start.")))?;
    if log.temp_c.is_none() {
        return Err(gate("Refused: the drive reports no temperature, so the heat stop cannot be armed.".into()));
    }
    if log.critical_warning != 0 {
        return Err(gate(format!("Refused: the drive reports Critical Warning 0x{:02X}; it is not written to.", log.critical_warning)));
    }
    if log.media_errors > 0 {
        return Err(gate(format!("Refused: the drive already reports {} Media and Data Integrity Errors; a drive with media errors is not written to.", log.media_errors)));
    }
    Ok(log)
}

/// The plan of a raw whole-disk run: the disk is found by serial, typed-serial confirmed and not the system
/// disk; the wear gates are the file mode's. The whole disk is the capacity and everything on it is destroyed.
fn plan_raw_with(drive: &dyn DriveAccess, cfg: &ProfileConfig, raw: &profile::RawTargetCfg, target: &str, start_state_known: bool) -> Result<Plan, Refusal> {
    let gate = |s: String| Refusal::Gate(s);
    let t = target.trim();
    if !t.is_empty() && !raw_device_matches(t, raw) {
        let named = raw.device.clone().unwrap_or_else(|| format!("PhysicalDrive{}", raw.disk_number));
        return Err(gate(format!("Refused: raw mode targets {named}; the target given (\"{t}\") is not that disk.")));
    }
    let ident = drive.identify_raw(raw).map_err(gate)?;
    guard::check_identity(&ident, true).map_err(gate)?;
    match &raw.device {
        // Linux: the namespace path is the identity; the disk-list index it answered as is not the controller number.
        Some(dev) => {
            if ident.target != dev.trim() {
                return Err(gate(format!("Refused: the namespace answered as {}, not {dev}.", ident.target)));
            }
        }
        None => {
            if ident.disk_number != Some(raw.disk_number) {
                return Err(gate(format!("Refused: the disk answered as {:?}, not PhysicalDrive{}.", ident.disk, raw.disk_number)));
            }
        }
    }
    let log = health_gate(drive, &ident)?;
    let endurance = drive.read_endurance(&ident).map_err(|e| gate(format!("Refused: the wear cap cannot be set: {e}.")))?;
    let mut plan = profile::plan(cfg, &ident.target, ident.size_bytes, Some(ident.size_bytes), ident.on_system_disk, true, start_state_known || raw.purge_first)?;
    let ledger = Ledger::load(&ledger_path_of(cfg, &ident.serial), &ident.serial, &ident.model).map_err(gate)?;
    let also = guard::floor_ledgers(&ledger.path, cfg.wear_ledger.is_some(), &data_dir_of(cfg), None, &ident.serial, &ident.model).map_err(gate)?;
    plan.wear = Some(ledger.check(plan.planned_bytes, log.data_units_written, &endurance, &also).map_err(gate)?);
    plan.raw = true;
    plan.purge_first = raw.purge_first;
    plan.erase = raw.erase;
    plan.settle_after_purge_s = if raw.purge_first { cfg.settle_after_purge_s } else { 0 };
    plan.wear_note = format!(
        "WHOLE DISK: every byte of {} ({}, serial {}) is overwritten and its partition table and data are destroyed{}. {}",
        ident.disk,
        ident.model,
        ident.serial,
        if raw.purge_first { format!("; {} runs first, so the run starts from an erased drive", raw.erase.label()) } else { String::new() },
        plan.wear_note
    );
    plan.token = Some(guard::plan_token_with(&ident, plan.fills, plan.byte_budget, plan.planned_bytes, &token_extra(&plan)));
    plan.identity = Some(ident);
    Ok(plan)
}

pub fn plan_with(drive: &dyn DriveAccess, cfg: &ProfileConfig, target: &str, start_state_known: bool) -> Result<Plan, Refusal> {
    let gate = |s: String| Refusal::Gate(s);
    if let Some(raw) = &cfg.raw {
        return plan_raw_with(drive, cfg, raw, target, start_state_known);
    }
    let target = &guard::normalize_target(target, cfg!(windows));
    if profile::is_raw_path(target) {
        return Err(Refusal::RawDevice);
    }
    guard::check_target_syntax(target, cfg!(windows)).map_err(gate)?;
    super::check_not_in_run_folder(Path::new(target)).map_err(gate)?;
    let ident = drive.identify(target).map_err(gate)?;
    guard::check_identity(&ident, false).map_err(gate)?;
    // The health log must be readable now: temperature, Critical Warning and Media Errors are the run's stop rules.
    let log = health_gate(drive, &ident)?;
    drive.trim_ready(&ident).map_err(gate)?;
    let endurance = drive.read_endurance(&ident).map_err(|e| gate(format!("Refused: the wear cap cannot be set: {e}.")))?;
    let free = drive.available(&ident.target).ok_or_else(|| gate(format!("cannot read the free space of {}", ident.target)))?;
    let mut plan = profile::plan(cfg, &ident.target, free, super::profile_cli::volume_total_bytes(&ident.target), ident.on_system_disk, true, start_state_known)?;
    let ledger = Ledger::load(&ledger_path_of(cfg, &ident.serial), &ident.serial, &ident.model).map_err(gate)?;
    let also = guard::floor_ledgers(&ledger.path, cfg.wear_ledger.is_some(), &data_dir_of(cfg), None, &ident.serial, &ident.model).map_err(gate)?;
    plan.wear = Some(ledger.check(plan.planned_bytes, log.data_units_written, &endurance, &also).map_err(gate)?);
    plan.token = Some(guard::plan_token(&ident, plan.fills, plan.byte_budget, plan.planned_bytes));
    plan.identity = Some(ident);
    Ok(plan)
}

/// Runs the profile on the volume holding `target` on the real drive. `on_sample` sees every second as it is logged.
pub fn run_drive_profile(cfg: &ProfileConfig, target: &str, start_state: Option<&str>, stop: &Arc<AtomicBool>, on_sample: impl FnMut(&Sample)) -> Result<RunOutput, String> {
    run_with(Arc::new(RealDrive), cfg, target, start_state, stop, on_sample)
}

/// A read-only handle that bypasses the system cache; None when the target cannot be opened that way.
fn open_unbuffered(p: &Path) -> Option<std::fs::File> {
    #[cfg(unix)]
    use std::os::unix::fs::OpenOptionsExt;
    #[cfg(windows)]
    use std::os::windows::fs::OpenOptionsExt;
    let mut o = std::fs::OpenOptions::new();
    o.read(true);
    #[cfg(windows)]
    o.custom_flags(0x2000_0000); // FILE_FLAG_NO_BUFFERING
    #[cfg(unix)]
    o.custom_flags(libc::O_DIRECT);
    o.open(p).ok()
}

struct Shared {
    latest: Option<Log02>,
    misses: u32,
    last_ok: Instant,
    identity_changed: Option<String>,
    byte_mismatch: Option<String>,
    space_low: Option<u64>,
}

/// Stops the health monitor on every way out of the run, a panic included.
struct StopOnDrop(Arc<AtomicBool>);
impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// One health read that cannot hang the caller: the query runs on its own thread and the answer is waited for `ms`.
/// A query that never returns is left behind (a stuck drive IOCTL cannot be cancelled from here).
fn read_log02_within(drive: &Arc<dyn DriveAccess>, id: &DriveIdent, ms: u64) -> Result<Log02, String> {
    let (tx, rx) = std::sync::mpsc::channel();
    let (d, i) = (drive.clone(), id.clone());
    std::thread::Builder::new().name("mapio-dp-health-once".into()).spawn(move || drop(tx.send(d.read_log02(&i)))).map_err(|e| format!("could not start the health query: {e}"))?;
    rx.recv_timeout(Duration::from_millis(ms)).map_err(|_| format!("the health log did not answer within {} s", ms / 1000))?
}

/// The in-run byte check: the drive's host-written delta against what the engine wrote. `completed_lagged` is the bytes
/// completed `lag` before the poll (the drive's counter may trail), `issued_now` the bytes submitted by the time the poll
/// returned (the drive cannot have counted more); each end gets two 512,000-byte units of slack. Nothing is judged before
/// `every` bytes were completed.
pub fn byte_mismatch(delta_bytes: u64, completed_lagged: u64, issued_now: u64, every: u64) -> Option<String> {
    if completed_lagged < every.max(1) {
        return None;
    }
    let slack = 2.0 * guard::DUW_UNIT_BYTES as f64;
    let (lo, hi) = (completed_lagged as f64 * 0.98 - slack, issued_now as f64 * 1.02 + slack);
    let d = delta_bytes as f64;
    if d < lo {
        return Some(format!("the drive counted {:.2} GB written but the engine had completed {:.2} GB some seconds earlier (counter at {:.0}% of it, limit 98%)", d / 1e9, completed_lagged as f64 / 1e9, d / completed_lagged as f64 * 100.0));
    }
    if d > hi {
        return Some(format!("the drive counted {:.2} GB written but the engine had issued only {:.2} GB (counter at {:.0}% of it, limit 102%)", d / 1e9, issued_now as f64 / 1e9, d / issued_now.max(1) as f64 * 100.0));
    }
    None
}

/// The trim after the run on its own thread, waited for at most `wait` (review DP). A trim that does not finish is left
/// running and recorded as timed out; the run does not wait for it.
fn retrim_bounded(drive: Arc<dyn DriveAccess>, ident: DriveIdent, wait: Duration) -> TrimOutcome {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(drive.retrim(&ident));
    });
    match rx.recv_timeout(wait) {
        Ok(t) => t,
        Err(_) => TrimOutcome {
            method: if cfg!(windows) { "retrim_volume" } else { "fstrim" }.into(),
            attempted: true,
            sync_unfinished: false,
            ok: false,
            detail: format!("retrim timed out after {:.0} s; it was left running and the freed space may not be trimmed", wait.as_secs_f64()),
        },
    }
}

pub fn run_with(drive: Arc<dyn DriveAccess>, cfg: &ProfileConfig, target: &str, start_state: Option<&str>, stop: &Arc<AtomicBool>, mut on_sample: impl FnMut(&Sample)) -> Result<RunOutput, String> {
    let start_state_known = start_state.is_some();
    let mut plan = plan_with(&*drive, cfg, target, start_state_known).map_err(|r| r.to_string())?;
    let ident = plan.identity.clone().ok_or("internal: plan without identity")?;
    // A confirmed run is bound to the plan the user saw (review DP): without its token nothing binds the amount.
    if cfg.confirm_heavy_write && cfg.plan_token.is_none() {
        return Err("Refused: a confirmed run needs the plan token the confirmation was bound to; confirm the plan again.".into());
    }
    let mut clamp_note: Option<String> = None;
    if let Some(tok) = &cfg.plan_token {
        // The token binds the drive, folder, fills, budget and the amount the user confirmed (review DP Medium 2). Free
        // space may have changed since: the run then writes the smaller of today's plan and the confirmed amount.
        let extra = token_extra(&plan);
        let confirmed = guard::token_planned_bytes(tok).filter(|c| guard::plan_token_with(&ident, plan.fills, plan.byte_budget, *c, &extra) == *tok);
        let Some(confirmed) = confirmed else {
            return Err("Refused: the drive, folder, fills, byte budget or amount changed since the plan was confirmed; review the new plan and confirm again.".into());
        };
        if plan.planned_bytes > confirmed {
            let fills = (plan.fills as u64 + cfg.recovery_gaps_s.len() as u64).max(1);
            if cfg.fill_overrun_pct > 0.0 {
                return Err("The planned write grew after confirmation. Review the new pass and overrun budget.".into());
            }
            let per = (confirmed / fills) / cfg.bs.max(1) * cfg.bs.max(1);
            if per == 0 {
                return Err("Refused: the confirmed amount is smaller than one request per pass; review the plan and confirm again.".into());
            }
            clamp_note = Some(format!(
                "the run was clamped to the confirmed {} bytes (the plan now asks for {} bytes: free space changed since the confirmation)",
                per * fills,
                plan.planned_bytes
            ));
            plan.bytes_per_fill = per;
            plan.planned_bytes = per * fills;
        }
    }
    // The heat limit: the user's, else the lower of the drive's WCTEMP and 70 C. Some drives report a WCTEMP above where
    // they slow down (the E18 Game IO reports 84 C and slows at about 70 C). A second at or over the limit is never a cache drop.
    let mut cfg_owned = cfg.clone();
    if cfg_owned.thermal_limit_c.is_none() {
        let wctemp_c = crate::drive_thermal::snapshot(Path::new(&ident.target)).warn_temp_k.map(|k| k as f64 - 273.15);
        cfg_owned.thermal_limit_c = Some(profile::default_thermal_limit_c(wctemp_c));
    }
    let cfg = &cfg_owned;
    let quiet = drive.quiet_gate(&ident, stop)?;
    let before_log = read_log02_within(&drive, &ident, cfg.health_wait_ms).map_err(|e| format!("the health log could not be read at the start: {e}"))?;
    if before_log.critical_warning != 0 || before_log.media_errors > 0 {
        return Err(format!("Refused: the drive reports Critical Warning 0x{:02X} and {} Media Errors at the start; it is not written to.", before_log.critical_warning, before_log.media_errors));
    }
    // The ledger and the endurance estimate once more, against the drive's counter as it is now.
    let ledger_path = ledger_path_of(cfg, &ident.serial);
    let _ledger_guard = Ledger::reserve(&ledger_path)?;
    let mut ledger = Ledger::load(&ledger_path, &ident.serial, &ident.model)?;
    let endurance = drive.read_endurance(&ident).map_err(|e| format!("Refused: the wear cap cannot be set: {e}."))?;
    let also = guard::floor_ledgers(&ledger.path, cfg.wear_ledger.is_some(), &data_dir_of(cfg), None, &ident.serial, &ident.model)?;
    let wear = ledger.check(plan.planned_bytes, before_log.data_units_written, &endurance, &also)?;
    let dd = data_dir_of(cfg);
    let health_before = snap(&before_log);
    let probe_before = if cfg.raw.is_some() { Some(raw_probe_snapshot(&ident)) } else { snapshot_of(&ident) };

    let bs = cfg.bs as usize;
    let pass = plan.bytes_per_fill; // the file: one pass (raw: the whole disk, one pass)
    // The fills, plus the overrun past capacity on the last fill (the offset wraps to the start: `% pass`).
    let total_target = (pass * cfg.fills as u64 + profile::overrun_bytes(pass, cfg.fill_overrun_pct, cfg.bs)).min(plan.byte_budget);
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let mut raw_lock: Option<RawLock> = None;
    let mut raw_purge: Option<crate::purge::PurgeRecord> = None;
    let (mut cleaner, port0, mut notes) = if let Some(raw) = &cfg.raw {
        let setup = raw_setup(raw, &ident, plan.bytes_per_fill, cfg.flush_timeout_s)?;
        raw_lock = setup.lock;
        raw_purge = setup.purge;
        let mut notes: Vec<String> = vec![format!("quiet gate {}", quiet.note)];
        notes.extend(clamp_note);
        notes.extend(setup.notes);
        let cleaner = Cleaner { raw: true, file: PathBuf::new(), dir: PathBuf::new(), target: ident.target.clone(), drive: drive.clone(), space_before: None, done: None };
        (cleaner, setup.port, notes)
    } else {
        // The sweep visits the target folder after a crash: register it before anything is created there.
        if let Err(e) = guard::register_sweep_root(&dd, Path::new(&ident.target)) {
            return Err(format!("could not register the folder for the startup sweep in {} ({e}); nothing was written", dd.display()));
        }
        // `mapio-bench-<pid>-<ms>`; a name that exists is skipped (ms + 1), never reused.
        let mut dir = None;
        for k in 0..16u128 {
            let d = sys::test_dir(&ident.target, &guard::run_folder_tag(std::process::id(), ms + k));
            match sys::create_private_dir(&d) {
                Ok(()) => {
                    dir = Some(d);
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("could not create the run folder in {}: {e}", ident.target)),
            }
        }
        let dir = dir.ok_or("could not find a free run folder name")?;
        let file = dir.join(FILE_NAME);
        let cleaner = Cleaner { raw: false, file: file.clone(), dir: dir.clone(), target: ident.target.clone(), drive: drive.clone(), space_before: drive.volume_space(&ident.target), done: None };

        // The privilege is enabled before the file is opened (NTFS checks it at open); reserve() then uses what it found.
        let (privileged, (f, fident)) = enable_then_open(enable_manage_volume_privilege, || sys::create_new(&file, true, true).map_err(|e| format!("could not create the test file: {e}")))?;
        drive.file_on_volume(&f, &ident)?;
        let mut notes: Vec<String> = vec![format!("quiet gate {}", quiet.note)];
        notes.extend(clamp_note);
        if let Some(n) = reserve(&f, pass, privileged)? {
            notes.push(n);
        }
        drop(f);
        let port0 = sys::open_async(&file, true, true, true, fident).map_err(|e| format!("could not open the test file: {e}"))?;
        sys::set_flush_limit(&port0, cfg.flush_timeout_s);
        (cleaner, port0, notes)
    };
    // A raw run that purged first starts from a purged drive: the start state is measured by the Format itself, not declared.
    let start_state: Option<&str> = if raw_purge.is_some() { Some("purged") } else { start_state };
    let start_state_known = start_state.is_some();
    let leak = port0.leak_flag();

    // Memory the kernel may still touch lives in IoMem values declared before the port is re-bound below, so on every exit
    // (return or panic) the port drops first (it drains or cancels), and the memory is leaked, not freed, when it could not.
    let seed = mix_seed(ms as u64 | 1, u64::MAX, 7);
    let mut x = Xor(seed);
    let mut bufs = IoMem::new((0..cfg.qd.max(1)).map(|_| Aligned::new(bs)).collect::<Vec<Aligned>>(), leak.clone());
    for b in bufs.iter_mut() {
        for c in b.slice().chunks_mut(8) {
            let v = x.next().to_le_bytes();
            c.copy_from_slice(&v[..c.len()]);
        }
    }
    let mut slots = IoMem::new(bufs.iter_mut().map(|b| sys::Slot::new(b.slice().as_mut_ptr(), bs as u32)).collect::<Vec<Box<sys::Slot>>>(), leak.clone());
    let port = port0;

    // The health monitor: its own thread, so a stuck drive query can never hold the write loop (or the end of the run).
    let shared = Arc::new(Mutex::new(Shared { latest: Some(before_log.clone()), misses: 0, last_ok: Instant::now(), identity_changed: None, byte_mismatch: None, space_low: None }));
    let mon_stop = Arc::new(AtomicBool::new(false));
    let _stop_monitor = StopOnDrop(mon_stop.clone());
    let completed_a = Arc::new(AtomicU64::new(0));
    let issued_a = Arc::new(AtomicU64::new(0));
    let tick = Duration::from_millis(cfg.tick_ms.max(1));
    let media_base = before_log.media_errors;
    let monitor = {
        let (shared, mon_stop, completed_a, issued_a, drive, ident) = (shared.clone(), mon_stop.clone(), completed_a.clone(), issued_a.clone(), drive.clone(), ident.clone());
        // The free space of the system drive is watched too: other programs write there while the test file takes its room.
        let kept_free = (ident.on_system_disk && cfg.raw.is_none()).then(|| profile::reserve_for(cfg.reserve_bytes, true, super::profile_cli::volume_total_bytes(&ident.target)));
        let (every, lag, base_duw) = (cfg.byte_check_every_bytes, Duration::from_millis(cfg.byte_check_lag_ms), before_log.data_units_written);
        std::thread::Builder::new().name("mapio-dp-health".into()).spawn(move || {
            let mut hist: VecDeque<(Instant, u64)> = VecDeque::new();
            while !mon_stop.load(Ordering::SeqCst) {
                let t_call = Instant::now();
                hist.push_back((t_call, completed_a.load(Ordering::SeqCst)));
                while hist.len() > 2 && hist.get(1).is_some_and(|(t, _)| t_call.saturating_duration_since(*t) > lag + tick) {
                    hist.pop_front();
                }
                if let Some(free) = kept_free.and_then(|reserve| drive.available(&ident.target).filter(|free| profile::space_low(*free, reserve))) {
                    shared.lock().unwrap_or_else(|e| e.into_inner()).space_low = Some(free);
                }
                let r = drive.read_log02(&ident);
                let t_ret = Instant::now();
                let issued_now = issued_a.load(Ordering::SeqCst);
                {
                    let mut s = shared.lock().unwrap_or_else(|e| e.into_inner());
                    match r {
                        Ok(l) => {
                            if l.temp_c.is_none() {
                                // a poll that gives no temperature is a missed poll: the heat stop would be blind
                                s.misses += 1;
                            } else {
                                s.misses = 0;
                                s.last_ok = t_ret;
                            }
                            if s.byte_mismatch.is_none() {
                                let delta = l.data_units_written.saturating_sub(base_duw).saturating_mul(guard::DUW_UNIT_BYTES as u128).min(u64::MAX as u128) as u64;
                                let cutoff = t_ret.checked_sub(lag).unwrap_or(t_ret);
                                let lagged = hist.iter().rev().find(|(t, _)| *t <= cutoff).map(|(_, c)| *c).unwrap_or(0);
                                s.byte_mismatch = byte_mismatch(delta, lagged, issued_now, every);
                            }
                            s.latest = Some(l);
                        }
                        Err(e) if e.starts_with(guard::IDENTITY_CHANGED) => s.identity_changed = Some(e),
                        Err(_) => s.misses += 1,
                    }
                }
                let until = Instant::now() + tick;
                while Instant::now() < until && !mon_stop.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(5).min(tick));
                }
            }
        })
        .map_err(|e| format!("could not start the health monitor: {e}"))?
    };

    let mut stop_reason: Option<StopReason> = None;
    let mut samples: Vec<Sample> = Vec::new();
    // Set once, inside the run block, before the phases (the settle, or None when none was asked for).
    let mut settle_rec: Option<profile::Settle>;
    let completed_total: u64;
    let mut drain_timed_out = false;

    {
        let t0 = Instant::now();
        let mut next_tick = t0 + tick;
        let (mut issued, mut completed, mut inflight) = (0u64, 0u64, 0usize);
        let mut seq = 0u64;
        let (mut iv_bytes, mut iv_ios, mut iv_lat_ns) = (0u64, 0u64, 0u128);
        let mut iv_start = t0;
        let mut done: Vec<*mut sys::Slot> = Vec::with_capacity(64);
        let mut stopping = false;
        let mut stopping_since: Option<Instant> = None;
        let mut pass_done = 0u64; // passes completed so far; a sample is cut at every pass boundary
        // Phase: the fills first (target = fills x pass), then one burst per recovery gap. A burst's target is one more pass,
        // but it ends at its drop under the drop line (smoothed speed under it for DROP_HOLD_S seconds), or after the probe when
        // it started at or below the line: the amount written is set by the drive.
        let mut phase_target = total_target;
        let mut cur_burst: Option<u8> = None;
        let mut burst_from = 0usize; // index in `samples` of the burst's first written second
        let mut burst_done = false;
        let mut cache: Option<profile::CacheProfile> = None;
        let power_series: Vec<(f64, f64)> = cfg.power_log.as_deref().and_then(|p| std::fs::read_to_string(p).ok()).map(|txt| {
            let mut out = Vec::new();
            for line in txt.lines().skip(1) {
                let cols: Vec<&str> = line.split(',').collect();
                if cols.len() >= 9 {
                    if let (Ok(ms), Ok(mw)) = (cols[8].trim().parse::<f64>(), cols[7].trim().parse::<f64>()) {
                        out.push((ms / 1000.0, mw / 1000.0));
                    }
                } else if cols.len() >= 2 {
                    if let (Ok(ts), Ok(w)) = (cols[0].trim().parse::<f64>(), cols[1].trim().parse::<f64>()) {
                        out.push((ts, w));
                    }
                }
            }
            out
        }).unwrap_or_default();
        let qd1_safe_bytes = Arc::new(AtomicU64::new(0));
        let qd1_stop = Arc::new(AtomicBool::new(false));
        let qd1_lats: Arc<Mutex<Vec<f64>>> = Arc::new(Mutex::new(Vec::new()));
        let mut qd1_handle = if cfg.qd1_probe {
            let p = if cfg.raw.is_some() { PathBuf::from(&ident.target) } else { cleaner.file.clone() };
            let sb = Arc::clone(&qd1_safe_bytes);
            let st = Arc::clone(&qd1_stop);
            let lats = Arc::clone(&qd1_lats);
            std::thread::Builder::new().name("mapio-qd1-probe".into()).spawn(move || {
                #[cfg(windows)]
                use std::os::windows::fs::{FileExt, OpenOptionsExt};
                #[cfg(unix)]
                use std::os::unix::fs::{FileExt, OpenOptionsExt};
                let mut oo = std::fs::OpenOptions::new();
                oo.read(true);
                #[cfg(windows)]
                oo.custom_flags(0x2000_0000); // FILE_FLAG_NO_BUFFERING
                #[cfg(unix)]
                oo.custom_flags(libc::O_DIRECT);
                let Ok(f) = oo.open(&p) else { return; };
                let layout = std::alloc::Layout::from_size_align(4096, 4096).unwrap();
                // SAFETY: 4096-byte page-aligned buffer for direct/unbuffered I/O, freed before thread exit.
                let ptr = unsafe { std::alloc::alloc_zeroed(layout) };
                if ptr.is_null() { return; }
                let buf = unsafe { std::slice::from_raw_parts_mut(ptr, 4096) };
                let mut rng = 0x9E37_79B9_7F4A_7C15u64;
                while !st.load(Ordering::Relaxed) {
                    let avail = sb.load(Ordering::Acquire).min(pass);
                    if avail < 8192 {
                        std::thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    let blocks = (avail - 4096) / 4096;
                    rng ^= rng << 13;
                    rng ^= rng >> 7;
                    rng ^= rng << 17;
                    let off = (rng % blocks.max(1)) * 4096;
                    let t_r = Instant::now();
                    #[cfg(unix)]
                    let ok = f.read_exact_at(buf, off).is_ok();
                    #[cfg(windows)]
                    let ok = f.seek_read(buf, off).map(|n| n == 4096).unwrap_or(false);
                    if ok {
                        let us = t_r.elapsed().as_secs_f64() * 1e6;
                        if let Ok(mut g) = lats.lock() {
                            g.push(us);
                        }
                    }
                }
                unsafe { std::alloc::dealloc(ptr, layout); }
            }).ok()
        } else {
            None
        };

        macro_rules! submit_one {
            ($s:expr, $stamp:expr) => {{
                let off = (issued / bs as u64 * bs as u64) % pass;
                // SAFETY: slot and buffer are owned by `slots`/`bufs` for the whole run; the port outlives every request.
                let sl: &mut sys::Slot = $s;
                unsafe {
                    let b = std::slice::from_raw_parts_mut(sl.buf, bs);
                    tag_block(b, 0, seq, off);
                    sys::submit_at(&port, sl, off, false, $stamp)
                }
            }};
        }

        macro_rules! health_sample {
            ($now:expr, $mbps:expr, $iops:expr, $lat:expr, $fill:expr, $idle:expr) => {{
                let (latest, misses, stale, idc, bm, space_low) = {
                    let s = shared.lock().unwrap_or_else(|e| e.into_inner());
                    (s.latest.clone(), s.misses, $now.saturating_duration_since(s.last_ok), s.identity_changed.clone(), s.byte_mismatch.clone(), s.space_low)
                };
                // A poll that never returns counts as missed too: three seconds without an answer is a lost link.
                let misses = if stale >= Duration::from_secs(3) { misses.max(guard::MAX_HEALTH_MISSES) } else { misses };
                let qd1_stats = if cfg.qd1_probe {
                    let mut v = qd1_lats.lock().map(|mut g| std::mem::take(&mut *g)).unwrap_or_default();
                    if v.is_empty() {
                        None
                    } else {
                        v.sort_by(|a, b| a.total_cmp(b));
                        let n = v.len() as u64;
                        let p50 = v[v.len() / 2];
                        let p99 = v[((v.len() - 1) * 99) / 100];
                        let mx = *v.last().unwrap();
                        Some((p50, p99, mx, n))
                    }
                } else {
                    None
                };
                Sample {
                    t_s: $now.saturating_duration_since(t0).as_secs_f64(),
                    fill: $fill,
                    bytes_cum: completed,
                    mbps: $mbps,
                    iops: $iops,
                    avg_lat_us: $lat,
                    temp_c: latest.as_ref().and_then(|l| l.temp_c),
                    crit_warn: latest.as_ref().map(|l| l.critical_warning),
                    io_error: None,
                    media_errors_new: latest.as_ref().map(|l| l.media_errors.saturating_sub(media_base).min(u64::MAX as u128) as u64),
                    health_misses: misses,
                    identity_changed: idc,
                    byte_mismatch: bm,
                    space_low,
                    burst: cur_burst,
                    idle: $idle,
                    overrun: cur_burst.is_none() && !$idle && completed > pass * cfg.fills as u64,
                    watts: {
                        let t_now = $now.saturating_duration_since(t0).as_secs_f64();
                        power_series.iter().min_by(|a, b| (a.0 - t_now).abs().total_cmp(&(b.0 - t_now).abs())).filter(|(t, _)| (t - t_now).abs() <= 2.0).map(|(_, w)| *w)
                    },
                    wctt_min: latest.as_ref().and_then(|l| l.wctt_min),
                    cctt_min: latest.as_ref().and_then(|l| l.cctt_min),
                    tmt1_count: latest.as_ref().and_then(|l| l.tmt1_count),
                    tmt2_count: latest.as_ref().and_then(|l| l.tmt2_count),
                    tmt1_s: latest.as_ref().and_then(|l| l.tmt1_s),
                    tmt2_s: latest.as_ref().and_then(|l| l.tmt2_s),
                    qd1_read_p50_us: qd1_stats.as_ref().map(|x| x.0),
                    qd1_read_p99_us: qd1_stats.as_ref().map(|x| x.1),
                    qd1_read_max_us: qd1_stats.as_ref().map(|x| x.2),
                    qd1_read_ops: qd1_stats.as_ref().map(|x| x.3),
                }
            }};
        }

        // After a secure erase or a TRIM the drive has to go quiet before the first fill write. Nothing is written meanwhile; the
        // health monitor keeps polling and the safety stops keep their rules, as in a recovery idle. Without one the settle is
        // skipped and the report says why.
        if let Some(rec) = &raw_purge {
            super::idle_wait::owe(&[&rec.identify_serial, &ident.serial], rec.plain_name(), rec.estimate_left_s());
        }
        settle_rec = profile::settle_for(cfg.settle_after_purge_s, raw_purge.is_some());
        if let Some((what, left_s)) = super::idle_wait::owed_by(&ident.serial) {
            use super::idle_wait::{Judge, Outcome, Probe, Rules};
            let rules = Rules::new(cfg.settle_after_purge_s, left_s);
            let target = if cfg.raw.is_some() { PathBuf::from(&ident.target) } else { cleaner.file.clone() };
            let mut probe = Probe::new(open_unbuffered(&target), 0, pass, super::telemetry::log_source_for(&target).ok());
            let mut judge = Judge::new(rules);
            let rest_from = Instant::now();
            let mut next_look = rest_from;
            let end = loop {
                let t = rest_from.elapsed().as_secs_f64();
                if Instant::now() >= next_look {
                    next_look = Instant::now() + Duration::from_secs_f64(rules.gap_s);
                    if let Some(end) = judge.look(t, probe.burst().as_ref(), &probe.signals()) {
                        break end;
                    }
                }
                super::run_status::send(&super::run_status::Status { text: super::idle_wait::live_text(&what, judge.sign()), wait: Some(judge.left(t)) });
                let until = Instant::now() + tick;
                while Instant::now() < until && !stop.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(20).min(tick));
                }
                if stop.load(Ordering::Relaxed) {
                    stop_reason.get_or_insert(StopReason::User);
                    break (Outcome::Stopped, "Stopped by the user during the wait.".into());
                }
                let now = Instant::now();
                let smp = health_sample!(now, 0.0, None, None, 0, true);
                on_sample(&smp);
                samples.push(smp);
                if let Some(r) = profile::check_stop(&samples, cfg) {
                    let why = format!("A safety stop ended the run during the wait: {r:?}.");
                    stop_reason = Some(r);
                    break (Outcome::Stopped, why);
                }
            };
            let wait = judge.finish(&what, rest_from.elapsed().as_secs_f64(), end);
            if wait.outcome != Outcome::Stopped {
                super::idle_wait::settle_debt(&ident.serial);
            }
            settle_rec = Some(profile::Settle { requested_s: wait.quiet_s, ran_s: wait.waited_s, skipped: None, wait: Some(wait) });
            // The first fill's samples are timed from here, not from the start of the settle.
            next_tick = Instant::now() + tick;
            iv_start = Instant::now();
            (iv_bytes, iv_ios, iv_lat_ns) = (0, 0, 0);
        }
        'phases: loop {
            // A stop during the settle ends the run before any fill write.
            if stop_reason.is_some() {
                break 'phases;
            }
            // Prime the queue.
            for s in slots.iter_mut() {
                if issued >= phase_target {
                    break;
                }
                match submit_one!(&mut **s, None) {
                    Ok(()) => {
                        issued += bs as u64;
                        seq += 1;
                        inflight += 1;
                        issued_a.store(issued, Ordering::SeqCst);
                    }
                    Err(code) => {
                        stop_reason = Some(if is_disk_full_code(code) { StopReason::DiskFull } else { StopReason::IoError(format!("submit failed (code {code})")) });
                        break;
                    }
                }
            }

            while inflight > 0 {
                sys::wait(&port, &mut done, 50);
                let t_batch = Instant::now(); // one clock read per completion batch
                let mut batch_err: Option<String> = None;
                for &p in done.iter() {
                    // SAFETY: the slot pointer came from a completion of this port and points into `slots`.
                    let s: &mut sys::Slot = unsafe { &mut *p };
                    inflight -= 1;
                    match done_ok(s) {
                        Ok(()) => {
                            completed += bs as u64;
                            qd1_safe_bytes.store(completed, Ordering::Release);
                            iv_bytes += bs as u64;
                            iv_ios += 1;
                            iv_lat_ns += t_batch.saturating_duration_since(s.start).as_nanos();
                        }
                        Err(e) => {
                            batch_err.get_or_insert(e);
                            continue;
                        }
                    }
                    if !stopping && issued < phase_target {
                        match submit_one!(s, Some(t_batch)) {
                            Ok(()) => {
                                issued += bs as u64;
                                seq += 1;
                                inflight += 1;
                            }
                            Err(code) => {
                                batch_err.get_or_insert(format!("submit failed (code {code})"));
                            }
                        }
                    }
                }
                completed_a.store(completed, Ordering::SeqCst);
                issued_a.store(issued, Ordering::SeqCst);
                if let Some(e) = batch_err {
                    if stop_reason.is_none() {
                        // The file is preallocated, so a full disk is not the expected end of a pass: it stops the run.
                        stop_reason = Some(if is_disk_full(&e) { StopReason::DiskFull } else { StopReason::IoError(e) });
                    }
                    stopping = true;
                }
                let now = Instant::now();
                let finished = inflight == 0;
                let crossed = completed / pass > pass_done;
                if now >= next_tick || finished || crossed {
                    let dt = now.saturating_duration_since(iv_start).as_secs_f64().max(1e-3);
                    if iv_bytes > 0 || !finished {
                        let fill = if cur_burst.is_some() { 0 } else { (pass_done + 1).min(cfg.fills as u64) as u8 };
                        let smp = health_sample!(now, iv_bytes as f64 / dt / profile::MB, Some(iv_ios as f64 / dt), (iv_ios > 0).then(|| iv_lat_ns as f64 / iv_ios as f64 / 1000.0), fill, false);
                        on_sample(&smp);
                        samples.push(smp);
                        if stop_reason.is_none() {
                            stop_reason = profile::check_stop(&samples, cfg);
                        }
                        // A burst ends at its drop under the drop line, or after the probe when it started at or below the line.
                        if let (Some(_), Some(c)) = (cur_burst.filter(|b| !cfg.recovery_full_pass || usize::from(*b) == cfg.recovery_gaps_s.len()), cache.as_ref()) {
                            let w: Vec<&Sample> = samples[burst_from..].iter().filter(|x| !x.idle).collect();
                            let m: Vec<f64> = w.iter().map(|x| x.mbps).collect();
                            let hot = profile::hot_mask(&w.iter().map(|x| x.temp_c).collect::<Vec<_>>(), cfg.thermal_limit_c);
                            if profile::read_burst(&m, c.drop_line_mbps, c.floor_mbps, &hot).end.is_some() {
                                burst_done = true;
                            }
                        }
                    }
                    pass_done = completed / pass;
                    iv_bytes = 0;
                    iv_ios = 0;
                    iv_lat_ns = 0;
                    iv_start = now;
                    next_tick = now + tick;
                }
                if !stopping {
                    if stop.load(Ordering::Relaxed) {
                        stop_reason.get_or_insert(StopReason::User);
                    }
                    if stop_reason.is_some() || completed >= phase_target || burst_done {
                        stopping = true;
                    }
                }
                if stopping && inflight > 0 {
                    let since = *stopping_since.get_or_insert_with(Instant::now);
                    if since.elapsed() >= Duration::from_millis(cfg.drain_ms) {
                        // The device did not give the requests back: leave the loop. The port cancels what is outstanding
                        // when it is dropped, and the memory is leaked if it cannot prove the requests finished.
                        drain_timed_out = true;
                        stop_reason.get_or_insert(StopReason::DrainTimeout);
                        break 'phases;
                    }
                }
            }

            // Next recovery burst, if any: the fills (and every burst before) finished without a stop.
            let next = cur_burst.map_or(0, |b| b as usize);
            if stop_reason.is_some() || next >= cfg.recovery_gaps_s.len() {
                break 'phases;
            }
            if cache.is_none() {
                let fill1: Vec<Sample> = samples.iter().filter(|x| x.fill == 1 && !x.overrun).cloned().collect();
                cache = profile::cache_profile(&fill1);
                if cache.is_none() {
                    notes.push("cache recovery skipped: the first fill gave no speed to judge a burst against".into());
                    break 'phases;
                }
            }
            // Finish the read probe before the idle clock starts. Waiting for the
            // outstanding read here keeps every recovery gap free of probe traffic.
            if let Some(handle) = qd1_handle.take() {
                qd1_stop.store(true, Ordering::SeqCst);
                let _ = handle.join();
            }
            cur_burst = Some(next as u8 + 1);
            // Idle: nothing is written; the health monitor keeps polling and its rules (heat, warnings, link) still stop the run.
            let idle_until = Instant::now() + Duration::from_secs(cfg.recovery_gaps_s[next] as u64);
            while Instant::now() < idle_until {
                let until = (Instant::now() + tick).min(idle_until);
                while Instant::now() < until && !stop.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(20).min(tick));
                }
                if stop.load(Ordering::Relaxed) {
                    stop_reason.get_or_insert(StopReason::User);
                    break 'phases;
                }
                let now = Instant::now();
                let smp = health_sample!(now, 0.0, None, None, 0, true);
                on_sample(&smp);
                samples.push(smp);
                if let Some(r) = profile::check_stop(&samples, cfg) {
                    stop_reason = Some(r);
                    break 'phases;
                }
            }
            // The burst: on from where the writes stopped, one more pass at most.
            phase_target = completed + pass;
            burst_from = samples.len();
            burst_done = false;
            stopping = false;
            stopping_since = None;
            iv_bytes = 0;
            iv_ios = 0;
            iv_lat_ns = 0;
            iv_start = Instant::now();
            next_tick = iv_start + tick;
            pass_done = completed / pass;
        }
        completed_total = completed;
        qd1_stop.store(true, Ordering::SeqCst);
        if let Some(h) = qd1_handle {
            let _ = h.join();
        }
    }

    drop(port); // drains or cancels before the memory goes
    let leaked = leak.load(Ordering::SeqCst);
    drop(slots);
    drop(bufs);
    // The file and folder go first (an app exit waits at most 20 s for this worker, review DP Medium 4), then the counters
    // after the run, then the trim of the freed space. The delete adds no host writes worth a 512,000-byte unit.
    mon_stop.store(true, Ordering::SeqCst);
    let cleanup = cleaner.run();
    let after_log = read_log02_within(&drive, &ident, cfg.health_wait_ms).ok();
    // The monitor leaves within one tick unless its last query is stuck; give it a moment, then leave it behind.
    let wait_until = Instant::now() + Duration::from_millis(cfg.health_wait_ms);
    while !monitor.is_finished() && Instant::now() < wait_until {
        std::thread::sleep(Duration::from_millis(10));
    }
    if !monitor.is_finished() {
        notes.push("the health monitor's last query did not return (a stuck drive query); it was left running".into());
    }
    // A raw run ends the lock first: the disk comes back online (or stays offline with its marker when the workers are unproven).
    #[cfg(windows)]
    if let Some(l) = raw_lock.take() {
        match l.finish(leaked) {
            Ok(super::offline::Was::Offline) => notes.push("the disk was brought back online after the run; it is unpartitioned (RAW): initialize and format it before using it".into()),
            Ok(w) => notes.push(format!("the disk's online state after the run: {w:?}; check Disk Management")),
            Err(e) => notes.push(format!("the disk could not be brought back online ({e}); it may still be offline: Disk Management")),
        }
    }
    #[cfg(not(windows))]
    if let Some(l) = raw_lock.take() {
        // The hold ends with the run; when a worker's I/O could not be proven finished, it is kept (the release says so).
        if let Err(e) = l.release(leaked) {
            notes.push(e);
        }
    }
    let trim = if cfg.raw.is_some() {
        TrimOutcome { method: "none".into(), attempted: false, sync_unfinished: false, ok: false, detail: "raw whole-disk run: there is no volume to trim; the disk keeps what was written".into() }
    } else if cleanup.deleted {
        retrim_bounded(drive.clone(), ident.clone(), Duration::from_millis(cfg.retrim_timeout_ms))
    } else {
        TrimOutcome { method: "none".into(), attempted: false, sync_unfinished: false, ok: false, detail: "the file was not deleted, so no trim".into() }
    };
    if leaked {
        notes.push("the I/O port could not prove every request finished; its buffers were leaked".into());
    }
    let interference = drive.collector_interference();

    let health_after = after_log.as_ref().map(snap);
    let drive_delta = after_log.as_ref().and_then(|a| a.data_units_written.checked_sub(before_log.data_units_written))
        .and_then(|units| units.checked_mul(guard::DUW_UNIT_BYTES as u128))
        .and_then(|bytes| u64::try_from(bytes).ok());
    let run_id = format!("dp-{ms}");
    let now_utc = guard::utc_iso(ms as u64);
    let byte_stop = matches!(stop_reason, Some(StopReason::ByteMismatch(_)));
    // The trim's time is read right after it returned ok. An unfinished sync is recorded in the trim scope and the flag,
    // not by dropping the time: the trim did run.
    let trim_done_utc = trim.ok.then(|| guard::utc_iso(super::runner::now_ms()));
    let probe_after = if cfg.raw.is_some() { Some(raw_probe_snapshot(&ident)) } else { snapshot_of(&ident) };
    let probe_diff = probe_before.as_ref().zip(probe_after.as_ref()).map(|(b, a)| super::probe_record::diff_snapshots(b, a));
    let extras = RunExtras {
        identity: Some(ident.clone()),
        health_before: Some(health_before.clone()),
        health_after: health_after.clone(),
        wear: Some(wear),
        trim: Some(trim),
        leaked,
        drain_timed_out,
        collector_ack: Some(quiet.collector_ack.clone()),
        collector_interference: interference,
        start_state: start_state.map(str::to_string),
        run_id: run_id.clone(),
        now_utc,
        trim_done_utc,
        probe_before,
        probe_after,
        probe_diff,
        raw_purge,
        settle: settle_rec,
    };
    let result = profile::analyze_with(cfg, Some(plan), samples, stop_reason, drive_delta, Some(cleanup), start_state_known, extras);
    // The ledger takes what was really issued, also for a stopped run. The byte check is null when it was not judged or the
    // counter was not available, true only when judged and within 2%, false on a mismatch (also one that stopped the run).
    let ok_bytes = if byte_stop {
        Some(false)
    } else {
        result.byte_check.as_ref().filter(|b| b.judged).and_then(|b| b.ratio).map(|r| (r - 1.0).abs() <= 0.02)
    };
    ledger.append(&run_id, Some(before_log.data_units_written), after_log.as_ref().map(|a| a.data_units_written), completed_total, ok_bytes, Some(before_log.percentage_used), after_log.as_ref().map(|a| a.percentage_used));
    if let Err(e) = ledger.save() {
        notes.push(format!("the wear ledger could not be updated ({e}); add this run's {completed_total} bytes by hand"));
    }
    let mut result = result;
    if result.settle.as_ref().and_then(|s| s.wait.as_ref()).is_some_and(|w| w.outcome.is_unproven()) {
        result.flags.push(profile::FLAG_DRIVE_NOT_QUIET.into());
    }
    if after_log.as_ref().is_some_and(|a| a.data_units_written < before_log.data_units_written) {
        if let Some(state) = result.drive_state.as_mut() {
            state.host_written_delta_bytes = crate::manifest::unknown("unavailable: the host-written counter decreased during the run");
        }
        if let Some(check) = result.byte_check.as_mut() {
            check.note = "unavailable: the host-written counter decreased during the run".into();
        }
    }
    for n in notes {
        result.end_reason.push_str(&format!("; note: {n}"));
    }
    Ok(RunOutput { markdown: profile::render_markdown(&result), json: profile::to_json(&result), csv: profile::per_second_csv(&result.samples), result })
}

/// Writes `profile.md`, `drive_profile.json` and `persec.csv` into `dir` (created if needed).
pub fn write_outputs(dir: &Path, out: &RunOutput) -> std::io::Result<()> {
    crate::history_io::ensure_dir(dir)?;
    let save = |name: &str, text: &str| crate::history_io::save_atomic(&dir.join(name), text);
    save("profile.md", &out.markdown)?;
    if let Some(pb) = &out.result.probe_before {
        save("probe_before.json", &serde_json::to_string_pretty(pb).map_err(std::io::Error::other)?)?;
    }
    if let Some(pa) = &out.result.probe_after {
        save("probe_after.json", &serde_json::to_string_pretty(pa).map_err(std::io::Error::other)?)?;
    }
    if let Some(pd) = &out.result.probe_diff {
        save("probe_diff.json", &serde_json::to_string_pretty(pd).map_err(std::io::Error::other)?)?;
    }
    save("persec.csv", &out.csv)?;
    save("drive_profile.json", &out.json)
}

/// The drive profile panel's settings, carried from the UI to a plan or a run. An absent field takes the `DEFAULT_*` value in
/// `profile` (the old fixed numbers); a present one is used as given and refused only when it cannot run.
#[derive(Clone, Debug, Default, PartialEq, serde::Deserialize)]
pub struct DriveProfileSettings {
    #[serde(default)]
    pub write_qd: Option<u32>,
    #[serde(default)]
    pub recovery_full_pass: bool,
    #[serde(default)]
    pub max_profile_gib: Option<u64>,
    /// Idle gaps (seconds) of the recovery phase. Used only when the recovery checkbox is on.
    #[serde(default)]
    pub recovery_gaps_s: Option<Vec<u32>>,
    /// The stall stop's speed line, MB/s.
    #[serde(default)]
    pub min_mbps: Option<f64>,
    /// How long the speed must stay under `min_mbps` before the run stops, seconds.
    #[serde(default)]
    pub low_secs: Option<u32>,
    /// Write past capacity on the last fill, percent of one pass (0..=100; the offset wraps to the start). Absent = 0.
    #[serde(default)]
    pub fill_overrun_pct: Option<f64>,
    /// Seconds the drive rests after the secure erase before the first fill (0..=3600). Absent = 0, no settle.
    #[serde(default)]
    pub settle_after_purge_s: Option<u32>,
}

impl DriveProfileSettings {
    /// Applies the settings to `cfg` with the recovery checkbox `recovery`. Refuses what cannot run (a speed that is not a
    /// finite number above zero, a stall window of zero seconds); never clamps a value. Gaps and the window are u32 seconds
    /// (the field width is the only limit).
    pub fn apply(&self, mut cfg: ProfileConfig, recovery: bool) -> Result<ProfileConfig, String> {
        let gaps = self.recovery_gaps_s.clone().unwrap_or_else(|| profile::DEFAULT_RECOVERY_GAPS_S.to_vec());
        let min_mbps = self.min_mbps.unwrap_or(profile::DEFAULT_MIN_MBPS);
        if !(min_mbps.is_finite() && min_mbps > 0.0) {
            return Err(format!("Refused: the stall speed must be a number above 0 MB/s (got {min_mbps})."));
        }
        let low_secs = self.low_secs.unwrap_or(profile::DEFAULT_LOW_SECS);
        if low_secs == 0 {
            return Err("Refused: the stall window must be at least 1 s (got 0).".into());
        }
        // Over the range is refused, never clamped: the value the user typed is the value that runs or is refused.
        let overrun = self.fill_overrun_pct.unwrap_or(0.0);
        if !(overrun.is_finite() && (0.0..=profile::FILL_OVERRUN_MAX_PCT).contains(&overrun)) {
            return Err(format!("Refused: the write past capacity must be 0..{}% of one pass (got {overrun}%); it is not clamped.", profile::FILL_OVERRUN_MAX_PCT));
        }
        let settle = self.settle_after_purge_s.unwrap_or(0);
        if settle > profile::SETTLE_MAX_S {
            return Err(format!("Refused: the settle after the secure erase must be 0..{} s (got {settle} s); it is not clamped.", profile::SETTLE_MAX_S));
        }
        cfg.recovery_gaps_s = if recovery { gaps } else { Vec::new() };
        cfg.recovery_full_pass = recovery && self.recovery_full_pass;
        cfg.max_profile_bytes = self.max_profile_gib.map(|n| n.checked_mul(1 << 30).ok_or("Profile budget overflow")).transpose()?;
        if let Some(qd) = self.write_qd {
            if !matches!(qd, 1..=4 | 8) { return Err("Choose QD1–4 or QD8.".into()); }
            cfg.qd = qd;
        }
        cfg.min_mbps = min_mbps;
        cfg.low_secs = low_secs;
        cfg.fill_overrun_pct = overrun;
        cfg.settle_after_purge_s = settle;
        Ok(cfg)
    }
}

/// The plan the confirm dialog shows. Writes nothing; the confirmation itself is the user's checkbox at start.
pub fn plan_for(target: &str, fills: u8, recovery: bool, settings: &DriveProfileSettings) -> Result<Plan, String> {
    plan_for_with(&RealDrive, target, fills, recovery, settings)
}

/// The plan of a raw whole-disk run (Windows), for the confirm dialog: the disk, the purge flag and the ERASE confirmation.
pub fn plan_for_raw(raw: profile::RawTargetCfg, fills: u8, recovery: bool, settings: &DriveProfileSettings) -> Result<Plan, String> {
    let cfg = settings.apply(ProfileConfig { fills, confirm_heavy_write: true, raw: Some(raw), ..Default::default() }, recovery)?;
    plan_with(&RealDrive, &cfg, "", false).map_err(|r| r.to_string())
}

pub fn plan_for_with(drive: &dyn DriveAccess, target: &str, fills: u8, recovery: bool, settings: &DriveProfileSettings) -> Result<Plan, String> {
    let cfg = settings.apply(ProfileConfig { fills, confirm_heavy_write: true, ..Default::default() }, recovery)?;
    plan_with(drive, &cfg, target, false).map_err(|r| r.to_string())
}

/// The start checks both GUI commands run before the drive profile thread starts: one place, so the two desktop builds
/// agree. Returns the refusal text, or None when the run may start. `history_allowed` is false when the data folder is a
/// link (history and the saved profile could be written elsewhere).
pub fn start_refusal(history_allowed: bool, confirmed: bool, token: Option<&str>, benchmark_running: bool) -> Option<String> {
    if !history_allowed {
        return Some("The data directory is a link; benchmark history cannot be saved safely.".into());
    }
    if !confirmed {
        return Some("Not confirmed: tick the confirmation for the plan shown first.".into());
    }
    if token.is_none() {
        return Some("The plan token is missing; review the plan again.".into());
    }
    if benchmark_running {
        return Some("A benchmark is already running.".into());
    }
    None
}

/// GUI entry (both desktop builds): runs the profile and reports as JSON events: `{"kind":"sample","sample":..}`, then
/// `{"kind":"done","result":..,"markdown":..}` or `{"kind":"failed","error":..}` (also when the run panics). The results
/// are also saved to `save_dir`. `confirmed` is what the user ticked; `token` is the plan token the confirmation was for.
#[allow(clippy::too_many_arguments)] // each argument is a separate input; a parameter struct would be a design change
pub fn run_for_gui(target: &str, fills: u8, recovery: bool, start_state: Option<String>, confirmed: bool, token: Option<String>, stop: &Arc<AtomicBool>, save_dir: Option<PathBuf>, emit: impl Fn(serde_json::Value) + 'static) {
    run_for_gui_with_opts(target, fills, recovery, false, None, start_state, confirmed, token, stop, save_dir, emit)
}

#[allow(clippy::too_many_arguments)] // each argument is a separate input; a parameter struct would be a design change
pub fn run_for_gui_with_opts(target: &str, fills: u8, recovery: bool, qd1_probe: bool, power_log: Option<String>, start_state: Option<String>, confirmed: bool, token: Option<String>, stop: &Arc<AtomicBool>, save_dir: Option<PathBuf>, emit: impl Fn(serde_json::Value) + 'static) {
    run_for_gui_raw(target, None, fills, recovery, &DriveProfileSettings::default(), qd1_probe, power_log, start_state, confirmed, token, stop, save_dir, emit)
}

/// The same with an optional raw whole-disk target (Windows): `raw` turns raw mode on; the target text is then only checked
/// against the disk number.
#[allow(clippy::too_many_arguments)]
pub fn run_for_gui_raw(target: &str, raw: Option<profile::RawTargetCfg>, fills: u8, recovery: bool, settings: &DriveProfileSettings, qd1_probe: bool, power_log: Option<String>, start_state: Option<String>, confirmed: bool, token: Option<String>, stop: &Arc<AtomicBool>, save_dir: Option<PathBuf>, emit: impl Fn(serde_json::Value) + 'static) {
    let cfg = match settings.apply(ProfileConfig { fills, confirm_heavy_write: confirmed, plan_token: token, qd1_probe, power_log, raw, ..Default::default() }, recovery) {
        Ok(cfg) => cfg,
        Err(e) => return emit(serde_json::json!({ "kind": "failed", "error": e })),
    };
    // The erase and the wait after it have no speed to show: they are said as text.
    let emit = std::rc::Rc::new(emit);
    let _status = {
        let emit = emit.clone();
        super::run_status::set(move |s| emit(serde_json::json!({ "kind": "status", "text": s.text, "remaining_s": s.wait.map(|w| w.0) })))
    };
    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run_drive_profile(&cfg, target, start_state.as_deref(), stop, |s| emit(serde_json::json!({ "kind": "sample", "sample": s })))
    }));
    match run {
        Ok(Ok(out)) => {
            let saved = save_dir.map(|d| {
                let d = d.join(format!("drive-profile-{}", super::runner::now_ms()));
                write_outputs(&d, &out).map(|_| d.to_string_lossy().to_string()).map_err(|e| e.to_string())
            });
            emit(serde_json::json!({ "kind": "done", "result": out.result, "markdown": out.markdown, "saved": saved.as_ref().and_then(|r| r.as_ref().ok()), "save_error": saved.and_then(|r| r.err()) }));
        }
        Ok(Err(e)) => emit(serde_json::json!({ "kind": "failed", "error": e })),
        Err(_) => emit(serde_json::json!({ "kind": "failed", "error": "the drive profile stopped unexpectedly (an internal error). Cleanup was attempted while it unwound, but it was not checked: look in the target folder for a mapio-bench-* folder and at the drive's free space. A leftover is removed by the next MapIO start or by the next drive-profile run." })) ,
    }
}

#[cfg(test)]
mod tests {
    use super::guard::fixture::FixtureDrive;
    use super::*;
    use std::sync::atomic::Ordering::SeqCst;

    fn tiny(fills: u8, tag: &str) -> ProfileConfig {
        let dd = crate::bench::scratch_dir(&format!("dpdata_{tag}")).unwrap_or_else(|| std::env::temp_dir().join(format!("dpdata_{tag}")));
        ProfileConfig {
            fills,
            size_limit_bytes: Some(8 << 20),
            confirm_heavy_write: true,
            tick_ms: 20,
            health_wait_ms: 500,
            data_dir: Some(dd.to_string_lossy().to_string()),
            wear_ledger: Some(dd.join("ledger.json").to_string_lossy().to_string()),
            ..Default::default()
        }
    }

    fn root(tag: &str) -> Option<String> {
        let r = crate::bench::scratch_dir(&format!("profile_run_{tag}"))?;
        std::fs::create_dir_all(&r).ok()?;
        Some(r.to_string_lossy().to_string())
    }

    fn leftovers(root: &str) -> Vec<String> {
        std::fs::read_dir(root).map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().to_string()).filter(|n| n.starts_with("mapio-bench-")).collect()).unwrap_or_default()
    }

    fn stop() -> Arc<AtomicBool> {
        Arc::new(AtomicBool::new(false))
    }

    fn fx() -> Arc<FixtureDrive> {
        Arc::new(FixtureDrive::ok())
    }

    fn fresh_ledger(cfg: &ProfileConfig) {
        let _ = std::fs::remove_file(cfg.wear_ledger.as_ref().unwrap());
    }

    #[test]
    fn a_counter_that_goes_backwards_does_not_report_zero_written() {
        let Some(r) = root("counter_backwards") else { return };
        let d = fx();
        let cfg = tiny(1, "counter_backwards");
        fresh_ledger(&cfg);
        let out = run_tok(d.clone(), &cfg, &r, None, &stop(), |_| {
            d.written_units.store(1, SeqCst);
        }).expect("run");
        assert!(out.result.byte_check.as_ref().unwrap().drive_delta_bytes.is_none());
        let delta = &out.result.drive_state.as_ref().unwrap().host_written_delta_bytes;
        assert!(!delta.is_known() && delta.render().contains("decreased"));
    }

    /// Runs with the token of the plan the test would confirm (what the GUI and the CLI pass), unless one is given.
    fn run_tok(d: Arc<FixtureDrive>, cfg: &ProfileConfig, target: &str, start_state: Option<&str>, stop: &Arc<AtomicBool>, on_sample: impl FnMut(&Sample)) -> Result<RunOutput, String> {
        let mut c = cfg.clone();
        if c.plan_token.is_none() && c.confirm_heavy_write {
            if let Ok(p) = plan_with(&*d, &c, target, start_state.is_some()) {
                c.plan_token = p.token.clone();
            }
        }
        // The plan's own health reads are not the run's: the fixture's call count starts again for the run, so the
        // scripted faults (fail_from_call, hang_from_call) hit the same calls as they did before the token existed.
        d.calls.store(0, SeqCst);
        run_with(d, &c, target, start_state, stop, on_sample)
    }

    #[test]
    fn a_confirmed_run_without_a_plan_token_is_refused_before_writing() {
        // Review DP L3: the token binds the amount the user confirmed; a confirmed run without one must not start.
        let Some(r) = root("no_token") else { return };
        let d = fx();
        let cfg = tiny(1, "no_token");
        fresh_ledger(&cfg);
        let e = run_with(d.clone(), &cfg, &r, Some("trimmed_empty"), &stop(), |_| {}).unwrap_err();
        assert!(e.contains("plan token"), "{e}");
        assert!(leftovers(&r).is_empty());
        assert_eq!(d.trims.load(SeqCst), 0, "no trim either: nothing ran");
    }

    #[test]
    fn the_privilege_is_enabled_before_the_test_file_is_opened() {
        // NTFS checks SeManageVolumePrivilege at open time (SetFileValidData remarks): the enable must be recorded first.
        let log = std::cell::RefCell::new(Vec::<&str>::new());
        let (held, handle) = enable_then_open(
            || {
                log.borrow_mut().push("enable");
                true
            },
            || {
                log.borrow_mut().push("open");
                Ok::<_, String>(7u8)
            },
        )
        .unwrap();
        assert_eq!((held, handle), (true, 7));
        assert_eq!(log.borrow().as_slice(), &["enable", "open"]);
        // A refused open still comes after the enable, and its error is returned unchanged.
        let log = std::cell::RefCell::new(Vec::<&str>::new());
        let err = enable_then_open(
            || {
                log.borrow_mut().push("enable");
                false
            },
            || {
                log.borrow_mut().push("open");
                Err::<u8, _>("could not create the test file".to_string())
            },
        )
        .unwrap_err();
        assert_eq!(err, "could not create the test file");
        assert_eq!(log.borrow().as_slice(), &["enable", "open"]);
    }

    #[test]
    fn a_recovery_burst_idles_then_writes_at_most_one_more_pass_and_is_reported() {
        let Some(r) = root("recovery") else { return };
        let d = fx();
        let cfg = ProfileConfig { recovery_gaps_s: vec![1], ..tiny(1, "recovery") };
        fresh_ledger(&cfg);
        let out = run_tok(d.clone(), &cfg, &r, Some("trimmed_empty"), &stop(), |s| {
            d.written_units.store(1000 + s.bytes_cum / 512_000, SeqCst);
        })
        .expect("run");
        let res = &out.result;
        assert!(res.samples.iter().any(|s| s.idle && s.burst == Some(1)), "the idle gap is in the trace");
        let last = res.samples.last().unwrap();
        assert!(last.bytes_cum > 8 << 20 && last.bytes_cum <= 16 << 20, "the burst wrote, and at most one more pass: {}", last.bytes_cum);
        assert_eq!(res.fills.len(), 1, "burst seconds are not counted as a fill");
        assert_eq!(res.recovery.len(), 1);
        assert_eq!(res.recovery[0].idle_s, 1);
        assert!(out.markdown.contains("Cache recovery"));
        assert!(res.cleanup.as_ref().unwrap().deleted);
    }

    #[test]
    fn two_fills_write_twice_the_limit_then_clean_up_and_trim() {
        let Some(r) = root("two_fills") else { return };
        let before = leftovers(&r);
        let d = fx();
        let cfg = tiny(2, "two_fills");
        fresh_ledger(&cfg);
        let mut seen = 0;
        let out = run_tok(d.clone(), &cfg, &r, Some("trimmed_empty"), &stop(), |s| {
            seen += 1;
            d.written_units.store(1000 + s.bytes_cum / 512_000, SeqCst);
        })
        .expect("run");
        assert!(seen >= 1, "at least the final sample");
        let last = out.result.samples.last().unwrap();
        assert_eq!(last.bytes_cum, 16 << 20, "two fills of 8 MiB");
        assert_eq!(last.fill, 2);
        assert_eq!(out.result.fills.len(), 2, "{:?}", out.result.flags);
        assert_eq!(out.result.label, "profile");
        assert!(out.result.cleanup.as_ref().unwrap().deleted);
        assert_eq!(leftovers(&r), before, "the folder and file are gone");
        assert!(out.markdown.contains("Fill 2") && out.json.contains("\"schema\"") && out.csv.lines().count() >= 2);
        // identity, health before/after, wear, collector ack and the end state are in the result
        let res = &out.result;
        assert_eq!(res.identity.as_ref().unwrap().model, "Fixture NVMe");
        assert!(res.health_before.is_some() && res.health_after.is_some() && res.wear.is_some());
        assert_eq!(res.wear.as_ref().unwrap().cap_source, "none");
        assert_eq!(res.collector_ack.as_deref(), Some("not_required"));
        assert_eq!(res.planned_bytes, 16 << 20);
        // the trim always runs once the file is deleted, on both platforms
        let t = res.trim.as_ref().unwrap();
        assert!(t.attempted && t.ok, "{t:?}");
        assert_eq!(d.trims.load(SeqCst), 1);
        let ds = res.drive_state.as_ref().unwrap();
        assert_eq!(ds.state_method.render(), if cfg!(windows) { "retrim_volume" } else { "fstrim" });
        assert_eq!(ds.trim_verified.render(), "none", "a trim is never claimed as verified");
        assert!(res.interpretation.iter().any(|l| l.contains("n = 1")) && res.interpretation.iter().any(|l| l.contains("Thermal not separated")));
        // the counter moved with the writes, so the 2% check was judged only if big enough (16 MiB is not)
        assert!(!res.byte_check.as_ref().unwrap().judged);
        assert!(!res.flags.iter().any(|f| f == profile::FLAG_BYTES_MISMATCH));
    }

    #[test]
    fn the_wear_ledger_gets_the_issued_bytes_and_null_for_an_unjudged_byte_check() {
        let Some(r) = root("ledger") else { return };
        let d = fx();
        let mut cfg = tiny(1, "ledger");
        fresh_ledger(&cfg);
        let led = cfg.wear_ledger.clone().unwrap();
        run_tok(d.clone(), &cfg, &r, Some("trimmed_empty"), &stop(), |_| {}).expect("first run");
        let l = Ledger::load(Path::new(&led), &d.serial, "x").unwrap();
        assert_eq!(l.entries_total_bytes(), 8 << 20);
        let doc: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&led).unwrap()).unwrap();
        assert!(doc["entries"][0]["byte_check_ok"].is_null(), "8 MiB is too little to judge: null, never true: {doc}");
        assert_eq!(doc["entries"][0]["duw_before"], 1000);
        // a ledger that states a small cap no longer refuses the next run (the caps were removed, 2026-12-11)
        std::fs::write(&led, format!("{{ \"identify_serial\": \"{}\", \"cap_bytes\": {}, \"start_duw\": 0, \"entries\": [{{ \"issued_bytes\": {} }}] }}", d.serial, 10 << 20, 8 << 20)).unwrap();
        cfg.wear_ledger = Some(led);
        run_tok(d.clone(), &cfg, &r, Some("trimmed_empty"), &stop(), |_| {}).unwrap();
        assert!(leftovers(&r).is_empty());
    }

    #[test]
    fn a_fresh_or_deleted_ledger_counts_the_drives_own_lifetime_writes() {
        let Some(r) = root("lifetime") else { return };
        let d = fx();
        d.written_units.store(60_000_000, SeqCst); // 30.7 TB written in the drive's life
        let cfg = tiny(1, "lifetime");
        fresh_ledger(&cfg);
        let p = plan_with(&*d, &cfg, &r, true).unwrap();
        let w = p.wear.unwrap();
        assert_eq!((w.cap_source.as_str(), w.ledger_total_bytes), ("none", 60_000_000u64 * 512_000));
        d.written_units.store(100_000_000, SeqCst); // 51.2 TB: no 50 TB cap any more
        assert!(plan_with(&*d, &cfg, &r, true).is_ok());
    }

    #[test]
    fn the_drives_endurance_estimate_is_read_shown_and_enforced() {
        let Some(r) = root("endurance") else { return };
        let cfg = tiny(1, "endurance");
        fresh_ledger(&cfg);
        let d = fx();
        *d.endurance.lock().unwrap() = Ok(guard::Endurance { groups_supported: true, estimate_bytes: Some(600_000_000_000_000), detail: "log 09h Endurance Estimate 600 TB".into() });
        let w = plan_with(&*d, &cfg, &r, true).unwrap().wear.unwrap();
        assert_eq!((w.cap_source.as_str(), w.cap_bytes), ("endurance_estimate", 600_000_000_000_000));
        assert!(w.cap_note.contains("endurance estimate") && !w.cap_note.contains("stated default"));
        *d.endurance.lock().unwrap() = Ok(guard::Endurance { groups_supported: true, estimate_bytes: Some(100_000_000), detail: "tiny".into() });
        let e = plan_with(&*d, &cfg, &r, true).unwrap_err().to_string();
        assert!(e.contains("endurance estimate") && e.contains("log page 09h"), "{e}");
        // supported but reported as 0: the labelled default, and the text says so
        *d.endurance.lock().unwrap() = Ok(guard::Endurance { groups_supported: true, estimate_bytes: None, detail: "log 09h reports an Endurance Estimate of 0 (not reported)".into() });
        let w = plan_with(&*d, &cfg, &r, true).unwrap().wear.unwrap();
        assert_eq!(w.cap_source, "none");
        assert!(w.cap_note.contains("no wear cap") && w.cap_note.contains("0 (not reported)"), "{}", w.cap_note);
        // an endurance log that cannot be read refuses: the cap is not guessed
        *d.endurance.lock().unwrap() = Err("the controller supports Endurance Groups but its Endurance Group Information (log 09h) could not be read: x".into());
        assert!(plan_with(&*d, &cfg, &r, true).unwrap_err().to_string().contains("wear cap cannot be set"));
    }

    #[test]
    fn a_byte_counter_that_does_not_follow_the_writes_flags_a_mismatch() {
        let Some(r) = root("bytes") else { return };
        let d = fx();
        let mut cfg = tiny(1, "bytes");
        cfg.size_limit_bytes = Some(64 << 20); // above the 50 MB the 2% check needs
        fresh_ledger(&cfg);
        let out = run_tok(d.clone(), &cfg, &r, Some("trimmed_empty"), &stop(), |s| d.written_units.store(1000 + s.bytes_cum / 2 / 512_000, SeqCst)).expect("run");
        let b = out.result.byte_check.as_ref().unwrap();
        assert!(b.judged && b.ratio.unwrap() < 0.6, "{b:?}");
        assert!(out.result.flags.iter().any(|f| f == profile::FLAG_BYTES_MISMATCH));
        d.written_units.store(1000, SeqCst);
        fresh_ledger(&cfg);
        let ok = run_tok(d.clone(), &cfg, &r, Some("trimmed_empty"), &stop(), |s| d.written_units.store(1000 + s.bytes_cum / 512_000, SeqCst)).expect("run");
        assert!(!ok.result.flags.iter().any(|f| f == profile::FLAG_BYTES_MISMATCH), "{:?}", ok.result.byte_check);
        let doc: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(cfg.wear_ledger.as_ref().unwrap()).unwrap()).unwrap();
        assert_eq!(doc["entries"][0]["byte_check_ok"], true, "judged and within 2%: true");
    }

    #[test]
    fn the_in_run_byte_check_judges_the_counter_against_the_bytes_written() {
        let every = 1_000_000_000;
        assert_eq!(byte_mismatch(0, 500_000_000, 500_000_000, every), None, "nothing is judged before the first checkpoint");
        assert_eq!(byte_mismatch(10_000_000_000, 10_000_000_000, 10_400_000_000, every), None, "exact");
        assert_eq!(byte_mismatch(9_850_000_000, 10_000_000_000, 10_000_000_000, every), None, "within 2% low");
        assert_eq!(byte_mismatch(10_300_000_000, 10_000_000_000, 10_400_000_000, every), None, "high but under what was issued");
        assert!(byte_mismatch(9_700_000_000, 10_000_000_000, 10_000_000_000, every).unwrap().contains("limit 98%"), "3% low");
        assert!(byte_mismatch(0, 10_000_000_000, 10_000_000_000, every).is_some(), "a counter that does not move");
        assert!(byte_mismatch(11_000_000_000, 10_000_000_000, 10_000_000_000, every).unwrap().contains("limit 102%"), "10% high");
        // the counter's units and its lag: a counter one unit short or a poll just behind the writes does not trip
        assert_eq!(byte_mismatch(9_800_000_000 - 512_000, 10_000_000_000, 10_000_000_000, every), None);
    }

    #[test]
    fn a_counter_that_stops_following_the_writes_stops_the_run_and_the_ledger_says_false() {
        let Some(r) = root("bytes_stop") else { return };
        let d = fx();
        let mut cfg = tiny(3, "bytes_stop");
        cfg.size_limit_bytes = Some(512 << 20);
        cfg.byte_check_every_bytes = 8 << 20;
        cfg.byte_check_lag_ms = 0;
        fresh_ledger(&cfg);
        // the drive's counter stays where it was: every poll after 8 MiB completed finds it far below the writes
        let out = run_tok(d.clone(), &cfg, &r, Some("trimmed_empty"), &stop(), |_| {}).expect("run");
        assert!(out.result.flags.iter().any(|f| f == profile::FLAG_STOPPED_EARLY), "{:?} {}", out.result.flags, out.result.end_reason);
        assert!(out.result.end_reason.contains("byte check failed during the run"), "{}", out.result.end_reason);
        let doc: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(cfg.wear_ledger.as_ref().unwrap()).unwrap()).unwrap();
        assert_eq!(doc["entries"][0]["byte_check_ok"], false);
        assert!(out.result.cleanup.as_ref().unwrap().deleted);
    }

    #[test]
    fn one_fill_is_exploratory() {
        let Some(r) = root("one_fill") else { return };
        let cfg = tiny(1, "one_fill");
        fresh_ledger(&cfg);
        let out = run_tok(fx(), &cfg, &r, Some("trimmed_empty"), &stop(), |_| {}).expect("run");
        assert_eq!(out.result.label, "exploratory (single pass)");
        assert_eq!(out.result.samples.last().unwrap().bytes_cum, 8 << 20);
    }

    #[test]
    fn user_stop_ends_early_and_still_cleans_up() {
        let Some(r) = root("user_stop") else { return };
        let before = leftovers(&r);
        let s = Arc::new(AtomicBool::new(true));
        let cfg = tiny(3, "user_stop");
        fresh_ledger(&cfg);
        let out = run_tok(fx(), &cfg, &r, Some("trimmed_empty"), &s, |_| {}).expect("run");
        assert!(out.result.flags.iter().any(|f| f == profile::FLAG_STOPPED_EARLY), "{:?}", out.result.flags);
        assert!(out.result.end_reason.contains("stopped by the user"));
        assert!(out.result.samples.last().map_or(0, |s| s.bytes_cum) < (24 << 20));
        assert_eq!(leftovers(&r), before);
    }

    #[test]
    fn safety_stops_end_the_run_cleanly() {
        let Some(r) = root("stops") else { return };
        // each stop is raised by the fixture's health log after the run started; the write is long enough to see it
        for (name, want) in [("heat", "temperature"), ("media", "Media"), ("link", "did not answer"), ("identity", "drive changed"), ("notemp", "did not answer")] {
            let d = fx();
            let mut cfg = tiny(3, &format!("stops_{name}"));
            cfg.size_limit_bytes = Some(512 << 20);
            fresh_ledger(&cfg);
            if name == "identity" {
                d.swap_serial_from_call.store(5, SeqCst);
            }
            let out = run_tok(d.clone(), &cfg, &r, Some("trimmed_empty"), &stop(), |s| match name {
                // the drive heats / reports errors / goes silent / loses its temperature once the run is under way
                "heat" if s.bytes_cum > 0 => *d.temp.lock().unwrap() = Some(80.0),
                "media" if s.bytes_cum > 0 => d.media_errors.store(3, SeqCst),
                "link" if s.bytes_cum > 0 => d.fail_from_call.store(4, SeqCst),
                "notemp" if s.bytes_cum > 0 => *d.temp.lock().unwrap() = None,
                _ => {}
            })
            .expect("run");
            assert!(out.result.flags.iter().any(|f| f == profile::FLAG_STOPPED_EARLY), "{name}: {:?} {}", out.result.flags, out.result.end_reason);
            assert!(out.result.end_reason.contains(want), "{name}: {}", out.result.end_reason);
            assert!(out.result.cleanup.as_ref().unwrap().deleted && leftovers(&r).is_empty(), "{name}");
        }
    }

    #[test]
    fn a_system_drive_that_other_programs_fill_ends_the_run_and_the_file_is_deleted() {
        let Some(r) = root("space") else { return };
        let d = Arc::new(FixtureDrive { on_system_disk: true, available: Mutex::new(Some(1 << 40)), ..FixtureDrive::ok() });
        let mut cfg = tiny(3, "space");
        cfg.size_limit_bytes = Some(512 << 20);
        fresh_ledger(&cfg);
        let out = run_tok(d.clone(), &cfg, &r, Some("trimmed_empty"), &stop(), |s| {
            if s.bytes_cum > 0 {
                *d.available.lock().unwrap() = Some(1 << 30);
            }
        })
        .expect("run");
        assert!(out.result.end_reason.contains("were free on the drive the PC runs from"), "{}", out.result.end_reason);
        assert!(out.result.cleanup.as_ref().unwrap().deleted && leftovers(&r).is_empty());
    }

    #[test]
    fn a_stuck_health_query_cannot_hold_the_end_of_the_run() {
        let Some(r) = root("hang") else { return };
        let d = fx();
        d.hang_from_call.store(2, SeqCst); // the monitor's first poll never comes back in time
        d.hang_ms.store(4000, SeqCst);
        let cfg = tiny(1, "hang");
        fresh_ledger(&cfg);
        let t = Instant::now();
        // Under load the monitor thread can start after a tiny run has already ended, and then it never polls. Hold the
        // first sample until the monitor's poll (call 2 or later) is in flight, so the stuck query is always there to leave.
        let dd = d.clone();
        let out = run_tok(d.clone(), &cfg, &r, Some("trimmed_empty"), &stop(), move |_| {
            let until = Instant::now() + Duration::from_millis(1000);
            while dd.calls.load(SeqCst) < 3 && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(2));
            }
        })
        .expect("run");
        assert!(d.calls.load(SeqCst) >= 3, "the monitor never polled during the run");
        assert!(t.elapsed() < Duration::from_millis(3500), "the run ended without waiting for the stuck query: {:?}", t.elapsed());
        assert!(out.result.health_after.is_none(), "the after-run read timed out");
        assert!(out.result.end_reason.contains("stuck drive query"), "{}", out.result.end_reason);
        assert!(out.result.cleanup.as_ref().unwrap().deleted && leftovers(&r).is_empty());
    }

    #[test]
    fn the_file_is_deleted_before_the_after_run_health_read() {
        // Review DP Medium 4: on exit the app waits 20 s for the worker; the after-run read (up to health_wait_ms) and the
        // monitor wait must not stand between the end of the writes and the delete.
        let Some(r) = root("delete_first") else { return };
        let d = fx();
        d.hang_from_call.store(2, SeqCst); // every later health query hangs, so the after-run read takes its full wait
        d.hang_ms.store(4000, SeqCst);
        let cfg = tiny(1, "delete_first");
        fresh_ledger(&cfg);
        let watch_root = r.clone();
        let gone = Arc::new(std::sync::Mutex::new(None::<Instant>));
        let g2 = gone.clone();
        let done = Arc::new(AtomicBool::new(false));
        let d2 = done.clone();
        let sampled = Arc::new(AtomicBool::new(false)); // a sample is taken while the file exists
        let s2 = sampled.clone();
        let watcher = std::thread::spawn(move || {
            while !d2.load(SeqCst) {
                if s2.load(SeqCst) && leftovers(&watch_root).is_empty() && g2.lock().unwrap().is_none() {
                    *g2.lock().unwrap() = Some(Instant::now());
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        let out = run_tok(d.clone(), &cfg, &r, Some("trimmed_empty"), &stop(), |_| sampled.store(true, SeqCst)).expect("run");
        let end = Instant::now();
        done.store(true, SeqCst);
        watcher.join().unwrap();
        assert!(out.result.cleanup.as_ref().unwrap().deleted && leftovers(&r).is_empty());
        let gone = gone.lock().unwrap().unwrap_or(end); // not seen gone before the end: deleted at the very end
        assert!(end.duration_since(gone) >= Duration::from_millis(300), "the delete came only {:?} before the end: it waited for the after-run read", end.duration_since(gone));
    }

    #[test]
    fn a_declared_start_state_is_flagged_as_not_measured() {
        // drive_state is stored as Unknown for a declared state, so the flags must not say the
        // start state was known.
        let Some(r) = root("declared_flag") else { return };
        let cfg = tiny(1, "declared_flag");
        fresh_ledger(&cfg);
        let out = run_tok(fx(), &cfg, &r, Some("trimmed_empty"), &stop(), |_| {}).expect("run");
        assert!(out.result.flags.iter().any(|f| f == profile::FLAG_STATE_UNKNOWN), "{:?}", out.result.flags);
        assert!(out.result.flags.iter().any(|f| f == profile::FLAG_STATE_DECLARED), "{:?}", out.result.flags);
        let cfg2 = tiny(1, "declared_flag2");
        fresh_ledger(&cfg2);
        let none = run_tok(fx(), &cfg2, &r, None, &stop(), |_| {}).expect("run");
        assert!(none.result.flags.iter().any(|f| f == profile::FLAG_STATE_UNKNOWN));
        assert!(!none.result.flags.iter().any(|f| f == profile::FLAG_STATE_DECLARED));
    }

    #[test]
    fn the_collector_ack_is_recorded_and_interference_is_flagged() {
        let Some(r) = root("collector") else { return };
        let mut f = FixtureDrive::ok();
        f.collector_ack = "confirmed_stopped".into();
        *f.interference.lock().unwrap() = Some("collector connection lost during the run: interference unknown".into());
        let cfg = tiny(1, "collector");
        fresh_ledger(&cfg);
        let out = run_tok(Arc::new(f), &cfg, &r, Some("trimmed_empty"), &stop(), |_| {}).expect("run");
        assert_eq!(out.result.collector_ack.as_deref(), Some("confirmed_stopped"));
        assert!(out.result.flags.iter().any(|f| f == profile::FLAG_COLLECTOR_INTERFERENCE), "{:?}", out.result.flags);
        assert!(out.markdown.contains("Collector acknowledgement: confirmed_stopped") && out.result.interpretation.iter().any(|l| l.contains("Collector interference")));
    }

    #[test]
    fn a_retrim_that_does_not_finish_in_time_is_recorded_and_the_run_ends() {
        // Review DP L1: the retrim after the delete has a time limit; the run ends and the result says it timed out.
        let Some(r) = root("retrim_timeout") else { return };
        let d = fx();
        d.retrim_ms.store(4000, SeqCst);
        let mut cfg = tiny(1, "retrim_timeout");
        cfg.retrim_timeout_ms = 300;
        fresh_ledger(&cfg);
        let t = Instant::now();
        let out = run_tok(d.clone(), &cfg, &r, Some("trimmed_empty"), &stop(), |_| {}).expect("run");
        assert!(t.elapsed() < Duration::from_millis(3500), "the run waited for the retrim: {:?}", t.elapsed());
        let trim = out.result.trim.as_ref().unwrap();
        assert!(!trim.ok && trim.attempted && trim.detail.contains("retrim timed out"), "{trim:?}");
        assert!(leftovers(&r).is_empty());
        // The record says the trim did not complete, with the timeout as the reason; no trim time is invented.
        let s = out.result.drive_state.as_ref().unwrap();
        assert!(!s.last_trim_utc.is_known() && s.last_trim_utc.render().contains("retrim timed out"), "{}", s.last_trim_utc.render());
        assert!(s.trim_scope.render().contains("did not complete") && !s.trim_scope.render().contains("no trim step"), "{}", s.trim_scope.render());
    }

    #[test]
    fn a_failed_trim_is_flagged_and_the_state_stays_delete_only() {
        let Some(r) = root("trimfail") else { return };
        let f = FixtureDrive { trim_ok: false, ..FixtureDrive::ok() };
        let cfg = tiny(1, "trimfail");
        fresh_ledger(&cfg);
        let out = run_tok(Arc::new(f), &cfg, &r, Some("trimmed_empty"), &stop(), |_| {}).expect("run");
        assert!(out.result.flags.iter().any(|f| f == profile::FLAG_TRIM_FAILED));
        let s = out.result.drive_state.as_ref().unwrap();
        assert_eq!(s.state_method.render(), "delete_only");
        assert!(!s.last_trim_utc.is_known(), "a trim that failed has no trim time");
        assert!(s.trim_scope.render().contains("did not complete") && s.trim_scope.render().contains("fixture"), "{}", s.trim_scope.render());
    }

    #[test]
    fn a_trim_that_ran_with_an_unfinished_sync_keeps_its_time_and_method_and_says_so() {
        // Review DP fix: the trim did run and returned ok; its time and method are recorded, and the unfinished sync is
        // named in the scope, not used to erase the trim.
        let Some(r) = root("trim_unsynced") else { return };
        let f = FixtureDrive { trim_sync_unfinished: true, ..FixtureDrive::ok() };
        let cfg = tiny(1, "trim_unsynced");
        fresh_ledger(&cfg);
        let out = run_tok(Arc::new(f), &cfg, &r, Some("trimmed_empty"), &stop(), |_| {}).expect("run");
        assert!(out.result.flags.iter().any(|f| f == profile::FLAG_TRIM_UNSYNCED), "{:?}", out.result.flags);
        let s = out.result.drive_state.as_ref().unwrap();
        assert!(s.last_trim_utc.is_known(), "the trim ran: {}", s.last_trim_utc.render());
        assert!(s.last_trim_utc.render().ends_with('Z'), "a UTC time: {}", s.last_trim_utc.render());
        assert!(s.trim_scope.render().contains(if cfg!(windows) { "retrim_volume" } else { "fstrim" }), "{}", s.trim_scope.render());
        assert!(s.trim_scope.render().contains("did not finish"), "{}", s.trim_scope.render());
        assert_eq!(s.state_method.render(), "delete_only", "an unconfirmed sync stays delete-only");
    }

    #[test]
    fn a_completed_trim_records_its_time_method_and_confirmed_sync_through_the_run() {
        let Some(r) = root("trim_good") else { return };
        let cfg = tiny(1, "trim_good");
        fresh_ledger(&cfg);
        let out = run_tok(fx(), &cfg, &r, Some("trimmed_empty"), &stop(), |_| {}).expect("run");
        let s = out.result.drive_state.as_ref().unwrap();
        assert!(s.last_trim_utc.is_known() && s.last_trim_utc.render().ends_with('Z'), "{}", s.last_trim_utc.render());
        assert!(s.trim_scope.render().contains("the sync before it finished"), "{}", s.trim_scope.render());
        assert_eq!(s.trim_verified.render(), "none", "a trim is never claimed as verified");
    }

    #[test]
    fn the_fill_level_comes_from_one_volume_reading_on_the_total_basis_through_the_run() {
        // Review DP fix: fill = (total - total free) / total, both from one reading at the start of the run. The
        // caller's share (available) is not the basis: the fixture's available bytes differ from its total free and the
        // record must not use them.
        let Some(r) = root("fill") else { return };
        let f = FixtureDrive { space: Mutex::new(Some(((1000, 250), (1000, 200)))), ..FixtureDrive::ok() };
        let cfg = tiny(1, "fill");
        fresh_ledger(&cfg);
        let out = run_tok(Arc::new(f), &cfg, &r, Some("trimmed_empty"), &stop(), |_| {}).expect("run");
        let c = out.result.cleanup.as_ref().unwrap();
        assert_eq!(c.capacity_before_bytes, Some(1000));
        assert_eq!(c.free_before_bytes, Some(250));
        assert_eq!(c.free_after_bytes, Some(200), "the after-delete reading is its own field");
        let s = out.result.drive_state.as_ref().unwrap();
        assert_eq!(s.fill_logical_pct, crate::manifest::Field::Known(75.0), "{}", s.fill_logical_pct.render());
    }

    #[test]
    fn a_volume_reading_that_is_missing_gives_no_fill_level_and_no_invented_value() {
        let Some(r) = root("fill_none") else { return };
        let f = FixtureDrive { space: Mutex::new(Some(((0, 0), (0, 0)))), ..FixtureDrive::ok() };
        let cfg = tiny(1, "fill_none");
        fresh_ledger(&cfg);
        let out = run_tok(Arc::new(f), &cfg, &r, Some("trimmed_empty"), &stop(), |_| {}).expect("run");
        let s = out.result.drive_state.as_ref().unwrap();
        assert!(!s.fill_logical_pct.is_known(), "a zero-capacity reading is not a fill level: {}", s.fill_logical_pct.render());
    }

    #[test]
    fn refuses_before_writing() {
        let Some(r) = root("refuses") else { return };
        let before = leftovers(&r);
        let ok = fx();
        let mk = |tag: &str| {
            let c = tiny(2, tag);
            fresh_ledger(&c);
            c
        };
        let mut unconfirmed = mk("refuses");
        unconfirmed.confirm_heavy_write = false;
        assert!(run_tok(ok.clone(), &unconfirmed, &r, Some("trimmed_empty"), &stop(), |_| {}).unwrap_err().contains("--confirm-heavy-write"));
        assert!(run_tok(ok.clone(), &mk("refuses"), "/dev/nvme0n1", Some("x"), &stop(), |_| {}).is_err());
        // no serial, no readable health log, a critical warning, media errors already, no trim possible,
        // a wrong plan token
        let other = Arc::new(FixtureDrive { serial: "".into(), ..FixtureDrive::ok() });
        let e = run_tok(other, &mk("refuses"), &r, Some("trimmed_empty"), &stop(), |_| {}).unwrap_err();
        assert!(e.contains("no serial number"), "{e}");
        // the system disk is no refusal for a file run: the plan says which drive it is
        let sys = FixtureDrive { on_system_disk: true, ..FixtureDrive::ok() };
        match plan_with(&sys, &mk("refuses"), &r, true) {
            Ok(p) => assert!(p.wear_note.starts_with("This is the drive the PC runs from"), "{}", p.wear_note),
            Err(e) => assert!(matches!(e, Refusal::NoSpace { .. }), "only the reserve may refuse it: {e}"),
        }
        let blind = fx();
        blind.fail_from_call.store(0, SeqCst);
        assert!(run_tok(blind, &mk("refuses"), &r, Some("trimmed_empty"), &stop(), |_| {}).unwrap_err().contains("safety stops cannot be armed"));
        let notemp = fx();
        *notemp.temp.lock().unwrap() = None;
        assert!(run_tok(notemp, &mk("refuses"), &r, Some("trimmed_empty"), &stop(), |_| {}).unwrap_err().contains("temperature"));
        let warn = fx();
        warn.critical_warning.store(4, SeqCst);
        assert!(run_tok(warn, &mk("refuses"), &r, Some("trimmed_empty"), &stop(), |_| {}).unwrap_err().contains("Critical Warning"));
        let worn = fx();
        worn.media_errors.store(2, SeqCst);
        assert!(run_tok(worn, &mk("refuses"), &r, Some("trimmed_empty"), &stop(), |_| {}).unwrap_err().contains("already reports 2 Media"));
        let notrim = fx();
        *notrim.trim_ready.lock().unwrap() = Err("Refused: the trim after the run needs an elevated process".into());
        assert!(run_tok(notrim, &mk("refuses"), &r, Some("trimmed_empty"), &stop(), |_| {}).unwrap_err().contains("elevated process"));
        let mut stale = mk("refuses");
        stale.plan_token = Some("0".repeat(32));
        let e = run_tok(ok.clone(), &stale, &r, Some("trimmed_empty"), &stop(), |_| {}).unwrap_err();
        assert!(e.contains("changed since the plan was confirmed"), "{e}");
        let good = plan_with(&*ok, &mk("refuses"), &r, true).unwrap();
        let mut bound = mk("refuses");
        bound.plan_token = good.token.clone();
        assert!(run_tok(ok.clone(), &bound, &r, Some("trimmed_empty"), &stop(), |_| {}).is_ok(), "the token from the plan matches");
        bound.fills = 1;
        assert!(run_tok(ok.clone(), &bound, &r, Some("trimmed_empty"), &stop(), |_| {}).unwrap_err().contains("changed since"), "other fills, other token");
        assert_eq!(leftovers(&r), before);
    }

    #[test]
    fn a_run_never_writes_more_than_the_confirmed_amount() {
        // Review DP Medium 2: free space grew after the user ticked "writes X GB"; the run keeps to X.
        let Some(r) = root("confirmed_amount") else { return };
        let d = fx();
        let mut cfg = tiny(1, "confirmed_amount");
        fresh_ledger(&cfg);
        let plan = plan_with(&*d, &cfg, &r, true).unwrap();
        let ident = plan.identity.clone().unwrap();
        let half = (plan.planned_bytes / 2) / cfg.bs * cfg.bs;
        assert!(half > 0 && half < plan.planned_bytes);
        cfg.plan_token = Some(guard::plan_token(&ident, plan.fills, plan.byte_budget, half));
        let out = run_tok(d.clone(), &cfg, &r, Some("trimmed_empty"), &stop(), |_| {}).expect("run");
        let written = out.result.samples.last().unwrap().bytes_cum;
        assert!(written <= half, "wrote {written} bytes, more than the {half} confirmed");
        assert!(written > 0);
        // Review DP L5: the result says the run was clamped and by how much, so the smaller run is not silent.
        assert!(out.result.end_reason.contains("clamped to the confirmed"), "{}", out.result.end_reason);
        // A token whose amount was edited no longer matches its hash.
        let tok = guard::plan_token(&ident, plan.fills, plan.byte_budget, half);
        cfg.plan_token = Some(format!("{}-{}", tok.rsplit_once('-').unwrap().0, half + 4096));
        assert!(run_tok(d.clone(), &cfg, &r, Some("trimmed_empty"), &stop(), |_| {}).unwrap_err().contains("changed since"));
        assert!(leftovers(&r).is_empty());
    }

    #[test]
    fn a_leftover_run_folder_of_a_dead_process_is_seen_and_removed_by_the_sweep_of_a_registered_root() {
        let Some(r) = root("sweep") else { return };
        let cfg = tiny(1, "sweep");
        fresh_ledger(&cfg);
        let dd = PathBuf::from(cfg.data_dir.clone().unwrap());
        let _ = std::fs::remove_file(dd.join("sweep-roots.txt"));
        // a run registers its folder; then a crashed run's leftover is made with the runner's own naming
        run_tok(fx(), &cfg, &r, Some("trimmed_empty"), &stop(), |_| {}).expect("run");
        assert!(guard::registered_sweep_roots(&dd).iter().any(|p| p == Path::new(&r)), "the target folder is a registered sweep root");
        let dead_pid = 4_000_000_011u32;
        let dir = sys::test_dir(&r, &guard::run_folder_tag(dead_pid, 1_795_379_098_710));
        sys::create_private_dir(&dir).unwrap();
        std::fs::write(dir.join(FILE_NAME), b"leftover").unwrap();
        let mut swept = Vec::new();
        for root in guard::registered_sweep_roots(&dd) {
            swept.extend(super::super::sweep_root(&root, &|pid| pid != dead_pid));
        }
        assert!(swept.iter().any(|s| matches!(s, super::super::Swept::Removed(p) if p == &dir)), "{swept:?}");
        assert!(!dir.exists(), "the leftover file and folder are gone");
    }

    #[test]
    fn the_registry_lives_in_the_accounts_own_data_folder() {
        // `run_with` writes the registry and `sweep_stale` (the desktop start, the CLI start) reads it, both through
        // `guard::data_dir()`: one folder per account, so root never reads a registry another account can write.
        let d = guard::data_dir();
        assert!(d.is_absolute(), "{}", d.display());
        assert_eq!(d, guard::data_dir(), "deterministic");
        assert_eq!(d, std::env::current_exe().unwrap().with_file_name("test-app-data"), "unit tests never use the account's folder");
        #[cfg(unix)]
        {
            use guard::unix_data_dir as u;
            let home = Some(PathBuf::from("/home/a"));
            assert_eq!(u(0, Some("/x".into()), home.clone()), PathBuf::from("/var/lib/mapio"), "root keeps the system folder");
            assert_eq!(u(1000, None, home.clone()), PathBuf::from("/home/a/.local/share/com.eyesonflash.mapio"));
            assert_eq!(u(1000, Some("/x".into()), home.clone()), PathBuf::from("/x/com.eyesonflash.mapio"), "XDG_DATA_HOME wins");
            assert_eq!(u(1000, Some("rel".into()), home), PathBuf::from("/home/a/.local/share/com.eyesonflash.mapio"), "a relative XDG_DATA_HOME is ignored");
            assert_eq!(u(1000, None, None), PathBuf::from("/var/lib/mapio"), "no home: the writes fail and are recorded, never Temp");
        }
        #[cfg(windows)]
        assert!(guard::account_data_dir().ends_with("com.eyesonflash.mapio"), "{}", guard::account_data_dir().display());
    }

    #[test]
    fn a_drain_that_does_not_finish_in_time_is_cancelled_flagged_and_cleaned_up() {
        let Some(r) = root("drain") else { return };
        let before = leftovers(&r);
        let mut cfg = tiny(2, "drain");
        fresh_ledger(&cfg);
        cfg.drain_ms = 0; // the queue is never given time to drain: the deadline path runs at once
        let s = Arc::new(AtomicBool::new(true));
        let out = run_tok(fx(), &cfg, &r, Some("trimmed_empty"), &s, |_| {}).expect("run");
        assert!(out.result.flags.iter().any(|f| f == profile::FLAG_DRAIN_TIMEOUT), "{:?}", out.result.flags);
        assert!(out.result.end_reason.contains("did not finish in time") || out.result.end_reason.contains("stopped by the user"), "{}", out.result.end_reason);
        assert!(out.result.cleanup.as_ref().unwrap().deleted);
        assert_eq!(leftovers(&r), before, "cancelled, then deleted");
    }

    #[test]
    fn the_target_folder_must_be_a_plain_absolute_path_not_inside_a_run_folder() {
        let ok = fx();
        let cfg = tiny(2, "syntax");
        for bad in ["relative", "..", "./x"] {
            assert!(plan_with(&*ok, &cfg, bad, true).is_err(), "{bad}");
        }
        assert!(plan_with(&*ok, &cfg, "/x/mapio-bench-1234-5678/sub", true).unwrap_err().to_string().contains("run folder") || cfg!(windows));
    }

    #[test]
    fn disk_full_is_told_by_number_and_stops_the_run() {
        assert!(is_disk_full_code(112) && is_disk_full_code(28) && !is_disk_full_code(5));
        assert!(is_disk_full("submit failed (code 112)") && is_disk_full("Windows status 0xC000007F") && is_disk_full("errno 28"));
        assert!(!is_disk_full("Windows status 0xC0000185"));
        // the file is preallocated, so a full disk is not an expected end: it is a stop with a reason of its own
        let cfg = ProfileConfig::default();
        let r = profile::analyze(&cfg, None, vec![Sample { t_s: 1.0, fill: 1, bytes_cum: 1 << 20, mbps: 100.0, ..Default::default() }], Some(StopReason::DiskFull), None, None, true);
        assert!(r.flags.iter().any(|f| f == profile::FLAG_STOPPED_EARLY) && r.end_reason.contains("preallocated"), "{:?} {}", r.flags, r.end_reason);
    }

    #[test]
    fn cleaner_removes_the_file_when_dropped_after_a_panic() {
        let Some(r) = root("cleaner") else { return };
        let dir = sys::test_dir(&r, "1-2");
        sys::create_private_dir(&dir).unwrap();
        let file = dir.join(FILE_NAME);
        std::fs::write(&file, b"x").unwrap();
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _c = Cleaner { raw: false, file: file.clone(), dir: dir.clone(), target: r.clone(), drive: Arc::new(guard::fixture::FixtureDrive::ok()), space_before: None, done: None };
            panic!("boom");
        }));
        assert!(res.is_err());
        assert!(!file.exists() && !dir.exists());
    }

    #[test]
    fn the_gui_entry_reports_a_failed_event_for_a_refusal() {
        let evs = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
        let sink = evs.clone();
        run_for_gui("/dev/nvme0n1", 2, false, None, true, None, &stop(), None, move |v| sink.lock().unwrap().push(v));
        let e = evs.lock().unwrap();
        assert_eq!(e.last().unwrap()["kind"], "failed");
        assert!(e.last().unwrap()["error"].as_str().unwrap().contains("raw device"));
    }

    /// Both GUI builds call `start_refusal` before a drive profile thread starts. The Windows command used to lack the
    /// linked-data-folder check the Linux command had; the order and text are the ones the Linux build always used.
    #[test]
    fn start_refusals_keep_their_order_and_text() {
        assert!(start_refusal(true, true, Some("t"), false).is_none());
        assert!(start_refusal(false, true, Some("t"), false).unwrap().contains("link"), "a linked data folder refuses first");
        assert!(start_refusal(false, false, None, true).unwrap().contains("link"), "the link check comes before the others");
        assert!(start_refusal(true, false, Some("t"), false).unwrap().contains("Not confirmed"));
        assert!(start_refusal(true, true, None, false).unwrap().contains("token is missing"));
        assert!(start_refusal(true, true, Some("t"), true).unwrap().contains("already running"));
    }

    fn raw_cfg(tag: &str, confirm: Option<&str>, purge: bool) -> ProfileConfig {
        let mut c = tiny(1, tag);
        c.confirm_heavy_write = true;
        c.raw = Some(profile::RawTargetCfg { disk_number: 7, serial: "FIXTURE-SERIAL-01".into(), confirm_token: confirm.map(Into::into), purge_first: purge, erase: Default::default(), device: None });
        c
    }

    #[test]
    fn a_raw_plan_needs_raw_mode_the_erase_confirmation_and_a_non_system_disk() {
        let d = FixtureDrive::ok();
        // the path alone never turns raw mode on
        let mut file_mode = raw_cfg("rawplan_path", Some("ERASE"), false);
        file_mode.raw = None;
        assert!(matches!(plan_with(&d, &file_mode, "\\\\.\\PhysicalDrive7", false), Err(Refusal::RawDevice)));
        // raw mode without the ERASE confirmation, or with other text (any case included), is refused
        let e = plan_with(&d, &raw_cfg("rawplan_a", None, false), "", false).unwrap_err().to_string();
        assert!(e.contains("need the ERASE confirmation"), "{e}");
        let e = plan_with(&d, &raw_cfg("rawplan_a2", Some("WRONG"), false), "", false).unwrap_err().to_string();
        assert!(e.contains("need the ERASE confirmation"), "{e}");
        let e = plan_with(&d, &raw_cfg("rawplan_a3", Some("erase"), false), "", false).unwrap_err().to_string();
        assert!(e.contains("need the ERASE confirmation"), "{e}");
        // the exact ERASE confirmation: the plan is a whole-disk plan and says so
        let p = plan_with(&d, &raw_cfg("rawplan_b", Some("ERASE"), true), "", false).unwrap();
        assert!(p.raw && p.purge_first, "{p:?}");
        let mut opted = raw_cfg("rawplan_b", Some("ERASE"), true);
        opted.raw.as_mut().unwrap().erase = crate::purge::EraseChoice::SanitizeBlock;
        let sanitize_plan = plan_with(&d, &opted, "", false).unwrap();
        assert!(sanitize_plan.wear_note.contains("Sanitize (block) runs first"), "{}", sanitize_plan.wear_note);
        assert_ne!(sanitize_plan.token, p.token);
        assert!(p.wear_note.starts_with("WHOLE DISK") && p.wear_note.contains("NVMe secure erase (user data) runs first"), "{}", p.wear_note);
        let id = p.identity.clone().unwrap();
        assert_eq!(id.target, "\\\\.\\PhysicalDrive7");
        assert_eq!(p.capacity_bytes, id.size_bytes, "the whole disk is the capacity");
        // a target naming another disk is refused; the right one and an empty one pass
        let e = plan_with(&d, &raw_cfg("rawplan_c", Some("ERASE"), false), "\\\\.\\PhysicalDrive8", false).unwrap_err().to_string();
        assert!(e.contains("not that disk"), "{e}");
        assert!(plan_with(&d, &raw_cfg("rawplan_c2", Some("ERASE"), false), "\\\\.\\PhysicalDrive7", false).is_ok());
        // the identity rules (a serial, not the system disk) apply exactly as in file mode
        let other = FixtureDrive { serial: "".into(), ..FixtureDrive::ok() };
        let e = plan_with(&other, &raw_cfg("rawplan_d", Some("ERASE"), false), "", false).unwrap_err().to_string();
        assert!(e.contains("no serial number"), "{e}");
        let sys = FixtureDrive { on_system_disk: true, ..FixtureDrive::ok() };
        let e = plan_with(&sys, &raw_cfg("rawplan_e", Some("ERASE"), false), "", false).unwrap_err().to_string();
        assert!(e.contains("system"), "{e}");
        // the same health stops apply
        let hot = FixtureDrive::ok();
        hot.media_errors.store(3, SeqCst);
        let e = plan_with(&hot, &raw_cfg("rawplan_f", Some("ERASE"), false), "", false).unwrap_err().to_string();
        assert!(e.contains("Media"), "{e}");
    }

    #[test]
    fn a_file_mode_token_never_confirms_a_raw_run_and_the_purge_flag_is_bound() {
        let d = FixtureDrive::ok();
        let raw_plan = plan_with(&d, &raw_cfg("rawtok_a", Some("ERASE"), false), "", false).unwrap();
        let purge_plan = plan_with(&d, &raw_cfg("rawtok_b", Some("ERASE"), true), "", false).unwrap();
        let (t_raw, t_purge) = (raw_plan.token.clone().unwrap(), purge_plan.token.clone().unwrap());
        assert_ne!(t_raw, t_purge, "turning the purge on changes the token");
        let id = raw_plan.identity.clone().unwrap();
        let file_token = guard::plan_token(&id, raw_plan.fills, raw_plan.byte_budget, raw_plan.planned_bytes);
        assert_ne!(file_token, t_raw, "a token made without the raw mode is not the raw token of the same disk");
        assert_eq!(token_extra(&raw_plan), "raw|purge=0");
        assert_eq!(token_extra(&purge_plan), "raw|purge=1");
        assert_eq!(guard::token_planned_bytes(&t_raw), Some(raw_plan.planned_bytes));
        // a run bound to the file-mode token is refused before anything opens (the purge flag is part of what was confirmed)
        let mut cfg = raw_cfg("rawtok_c", Some("ERASE"), true);
        cfg.plan_token = Some(file_token);
        let e = run_with(Arc::new(FixtureDrive::ok()), &cfg, "", None, &Arc::new(AtomicBool::new(false)), |_| {}).unwrap_err();
        assert!(e.contains("changed since the plan was confirmed"), "{e}");
        cfg.plan_token = Some(t_raw);
        let e = run_with(Arc::new(FixtureDrive::ok()), &cfg, "", None, &Arc::new(AtomicBool::new(false)), |_| {}).unwrap_err();
        assert!(e.contains("changed since the plan was confirmed"), "the raw token without the purge flag does not start the purge run: {e}");
    }
}

#[cfg(test)]
mod settings_tests {
    use super::*;

    #[test]
    fn drive_profile_settings_seed_from_the_defaults_and_carry_the_user_values() {
        let base = ProfileConfig::default();
        let none = DriveProfileSettings::default();
        let seeded = none.apply(base.clone(), true).unwrap();
        assert_eq!(seeded.qd, 8);
        let bounded = DriveProfileSettings { recovery_full_pass: true, max_profile_gib: Some(1), ..Default::default() }.apply(base.clone(),true).unwrap();
        assert!(bounded.recovery_full_pass);
        assert_eq!(bounded.max_profile_bytes, Some(1 << 30));
        let limited = ProfileConfig { reserve_bytes: 0, confirm_heavy_write: true, ..bounded };
        let check = |cfg| profile::plan(cfg, "fixture", 2 << 30, Some(2 << 30), false, true, true);
        assert!(matches!(check(&limited), Err(Refusal::Gate(msg)) if msg.contains("write limit")));
        let too_many = ProfileConfig { recovery_gaps_s: vec![0; 256], max_profile_bytes: None, ..limited.clone() };
        assert!(matches!(check(&too_many), Err(Refusal::Gate(msg)) if msg.contains("255")));
        for depth in [1,2,3,4,8] {
            let settings = DriveProfileSettings { write_qd: Some(depth), ..Default::default() };
            assert_eq!(settings.apply(base.clone(), true).unwrap().qd, depth);
        }
        assert!(DriveProfileSettings { write_qd: Some(0), ..Default::default() }.apply(base.clone(), true).is_err());
        assert_eq!(seeded.recovery_gaps_s, profile::DEFAULT_RECOVERY_GAPS_S.to_vec(), "the recovery checkbox seeds the old 30 s / 1 min / 5 min / 30 min");
        assert_eq!((seeded.min_mbps, seeded.low_secs), (profile::DEFAULT_MIN_MBPS, profile::DEFAULT_LOW_SECS));
        assert!(none.apply(base.clone(), false).unwrap().recovery_gaps_s.is_empty(), "no recovery checkbox, no gaps");
        let mine = DriveProfileSettings { recovery_gaps_s: Some(vec![10, 120]), min_mbps: Some(20.0), low_secs: Some(15), ..Default::default() };
        let c = mine.apply(base.clone(), true).unwrap();
        assert_eq!((c.recovery_gaps_s, c.min_mbps, c.low_secs), (vec![10, 120], 20.0, 15));
        assert!(mine.apply(base, false).unwrap().recovery_gaps_s.is_empty(), "the checkbox still decides whether recovery runs");
    }

    #[test]
    fn drive_profile_settings_refuse_values_that_cannot_run_and_never_clamp() {
        let base = ProfileConfig::default();
        for bad in [f64::NAN, 0.0, -1.0, f64::INFINITY] {
            assert!(DriveProfileSettings { min_mbps: Some(bad), ..Default::default() }.apply(base.clone(), false).is_err(), "{bad}");
        }
        assert!(DriveProfileSettings { low_secs: Some(0), ..Default::default() }.apply(base.clone(), false).is_err());
        // No ceiling on a recovery gap: a gap past a day is taken as given.
        assert_eq!(DriveProfileSettings { recovery_gaps_s: Some(vec![86_401]), ..Default::default() }.apply(base.clone(), true).unwrap().recovery_gaps_s, vec![86_401]);
        // A value far above the old 50 MB/s bar is taken as given: the app does not limit the drive under test.
        let fast = DriveProfileSettings { min_mbps: Some(9000.0), ..Default::default() }.apply(base, false).unwrap();
        assert_eq!(fast.min_mbps, 9000.0);
    }

    #[test]
    fn drive_profile_settings_load_from_json_with_missing_fields_defaulted() {
        let s: DriveProfileSettings = serde_json::from_str(r#"{"low_secs":90}"#).unwrap();
        assert_eq!((s.recovery_gaps_s, s.min_mbps, s.low_secs), (None, None, Some(90)));
        let none: Option<DriveProfileSettings> = serde_json::from_str("null").unwrap();
        assert!(none.is_none());
    }

    #[test]
    fn the_overrun_and_settle_settings_are_applied_and_refused_never_clamped() {
        let base = ProfileConfig::default();
        let ok = DriveProfileSettings { fill_overrun_pct: Some(25.0), settle_after_purge_s: Some(120), ..Default::default() }.apply(base.clone(), false).unwrap();
        assert_eq!((ok.fill_overrun_pct, ok.settle_after_purge_s), (25.0, 120));
        // Absent fields keep the behaviour from before the options: no overrun, no settle.
        let absent = DriveProfileSettings::default().apply(base.clone(), false).unwrap();
        assert_eq!((absent.fill_overrun_pct, absent.settle_after_purge_s), (0.0, 0));
        // Over 100 % of one pass is refused with the range named; the value is not clamped to 100.
        let e = DriveProfileSettings { fill_overrun_pct: Some(101.0), ..Default::default() }.apply(base.clone(), false).unwrap_err();
        assert!(e.contains("0..100") && e.contains("101"), "{e}");
        // Over 3600 s of settle is refused; exactly 3600 is taken as given.
        let e = DriveProfileSettings { settle_after_purge_s: Some(3601), ..Default::default() }.apply(base.clone(), false).unwrap_err();
        assert!(e.contains("0..3600") && e.contains("3601"), "{e}");
        assert_eq!(DriveProfileSettings { settle_after_purge_s: Some(3600), ..Default::default() }.apply(base.clone(), false).unwrap().settle_after_purge_s, 3600);
        assert_eq!(DriveProfileSettings { fill_overrun_pct: Some(100.0), ..Default::default() }.apply(base, false).unwrap().fill_overrun_pct, 100.0);
    }

    #[test]
    fn settings_json_from_before_the_overrun_and_settle_fields_still_parses() {
        let s: DriveProfileSettings = serde_json::from_str(r#"{"recovery_gaps_s":[30],"min_mbps":5.0,"low_secs":60}"#).unwrap();
        assert_eq!((s.fill_overrun_pct, s.settle_after_purge_s), (None, None));
        let s: DriveProfileSettings = serde_json::from_str(r#"{"fill_overrun_pct":10,"settle_after_purge_s":120}"#).unwrap();
        assert_eq!((s.fill_overrun_pct, s.settle_after_purge_s), (Some(10.0), Some(120)));
    }
}

/// Linux raw-run gates as pure functions over plain values and sysfs text (no device is touched), so they run on Windows too.
#[cfg(test)]
mod linux_raw_gate_tests {
    use super::*;

    fn lin(device: &str) -> profile::RawTargetCfg {
        profile::RawTargetCfg { disk_number: 1, serial: "SN-1".into(), confirm_token: None, purge_first: false, erase: Default::default(), device: Some(device.into()) }
    }

    #[test]
    fn a_linux_raw_run_is_bound_to_its_device_path_and_a_windows_run_to_its_disk_number() {
        assert!(raw_device_matches("/dev/nvme1n1", &lin("/dev/nvme1n1")));
        assert!(!raw_device_matches("/dev/nvme1n2", &lin("/dev/nvme1n1")), "another namespace of the same controller is another disk");
        assert!(!raw_device_matches("\\\\.\\PhysicalDrive1", &lin("/dev/nvme1n1")), "a Windows path never names a Linux device");
        let win = profile::RawTargetCfg { device: None, disk_number: 7, ..lin("/dev/nvme1n1") };
        assert!(raw_device_matches("\\\\.\\PhysicalDrive7", &win));
        assert!(!raw_device_matches("\\\\.\\PhysicalDrive8", &win));
        assert!(!raw_device_matches("/dev/nvme1n1", &win), "a Windows run does not take a device path");
    }

    #[test]
    fn a_raw_config_written_before_the_device_field_still_parses_with_no_device() {
        // The GUI and the saved settings send the Windows shape: the new field is optional and defaults to none.
        let c: profile::RawTargetCfg = serde_json::from_str(r#"{"disk_number":3,"serial":"SN1","confirm_token":"ERASE"}"#).unwrap();
        assert_eq!((c.disk_number, c.device.clone(), c.confirm_token.as_deref()), (3, None, Some("ERASE")));
    }

    #[test]
    fn the_typed_serial_sysfs_and_identify_must_all_agree_and_each_disagreement_names_its_source() {
        assert!(linux_raw_serials_agree("SN-1", "SN-1", "SN-1").is_ok());
        assert!(linux_raw_serials_agree(" sn-1", "SN-1 ", "SN-1").is_ok(), "case and surrounding spaces are not a difference");
        let s = linux_raw_serials_agree("SN-1", "SN-2", "SN-1").unwrap_err();
        assert!(s.contains("sysfs") && s.contains("SN-2"), "{s}");
        let i = linux_raw_serials_agree("SN-1", "SN-1", "SN-9").unwrap_err();
        assert!(i.contains("Identify") && i.contains("SN-9"), "{i}");
        assert!(linux_raw_serials_agree("SN-1", "SN-1", "").unwrap_err().contains("Identify"), "an unread Identify serial is refused");
        assert!(linux_raw_serials_agree("SN-1", "", "SN-1").unwrap_err().contains("sysfs"), "an unread sysfs serial is refused");
        assert!(linux_raw_serials_agree("", "SN-1", "SN-1").is_err(), "an empty --raw-serial never identifies a disk");
    }

    #[test]
    fn the_sysfs_size_is_read_in_512_byte_sectors_and_must_cover_the_planned_pass() {
        assert_eq!(sysfs_sectors_to_bytes("2000409264\n"), Ok(2_000_409_264u64 * 512));
        assert!(sysfs_sectors_to_bytes("").is_err());
        assert!(sysfs_sectors_to_bytes("0").is_err(), "a zero-size namespace is refused");
        assert!(sysfs_sectors_to_bytes("12x").is_err());
        let e = raw_size_refusal("nvme1n1", 1 << 30, 2 << 30).unwrap();
        assert!(e.contains("smaller than the planned pass") && e.contains("nvme1n1"), "{e}");
        assert!(raw_size_refusal("nvme1n1", 2 << 30, 2 << 30).is_none(), "a namespace exactly the pass size is enough");
    }
}
