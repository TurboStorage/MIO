//! The order a purge that can Format runs in when the run holds the disk: the decision logic, with no device code.
//!
//! Every platform compiles this module, so the rules are tested on Windows as well as Linux. The platform supplies the
//! device through `FormatHoldDevice`: on Linux it is the coordinator's held namespace (`sys_unix.rs`), and the tests here
//! use a fake. Nothing in this file opens a device, sends a command or touches a file.
//!
//! The rules (the same shape as `OfflineGuard::with_format_hold` on Windows):
//! - Nothing is sent unless the run holds the device, no hold is already recorded for it in this process, and the held
//!   device passes the pre-send check. A hold that cannot be recorded is not sent either.
//! - The purge gets the same pre-send check as an in-send gate and runs it right before its Format round, after its own
//!   rounds (the info round can take 30 s). A refusal there is a pre-send error.
//! - The hold is recorded before the send. A refusal before the send clears the hold this call recorded, and nothing else. If
//!   that clear fails, the error keeps its text and gains a note that a marker remains, with the manual step.
//!   A send that returns an error keeps the hold, because the drive's state is then unknown.
//! - After a send that returned `Ok`, the device is read again in this order: controller rescan, wait for the new block
//!   size, partition re-read, capacity, Identify, a last audit of mounts and holders, and then the caller's `check` (a
//!   profile's post-purge size and serial match). A full match clears the hold this call recorded. Anything else keeps the
//!   hold, refuses raw writes for the rest of the process, and returns an error built by `sent_fail`, so the caller reports
//!   the purge as not done.
//! - The result of a send that returned an error is returned unchanged, so the caller's own `sent` flag stays as it is.

#![cfg_attr(not(target_os = "linux"), allow(dead_code))] // the Linux device hold is the only caller

use super::offline::{HoldReason, Marker, Want};
use std::time::Duration;

/// Readback attempts while the kernel reports the new block size, one second apart.
pub(crate) const SETTLE_ATTEMPTS: u32 = 30;

/// Why no erase is sent when the run does not hold the namespace exclusively. A Sanitize acts on the whole controller: its gate
/// allows one namespace only, so holding that one covers the drive.
pub(crate) const NOT_HELD_REFUSAL: &str = "Refused: this run does not hold the namespace exclusively, so no erase is sent; nothing was sent.";

/// The record of a hold this call wrote: the marker's serial, writer and start time. A clear removes the marker only when it
/// still carries these values, so a marker written by another process or an earlier run is never removed here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HoldToken {
    pub(crate) serial: String,
    pub(crate) pid: u32,
    pub(crate) started_ms: u64,
}

/// What the platform's device hold offers the format hold. Reads return an error text on failure; the state-changing methods
/// keep the previous state when they fail.
pub(crate) trait FormatHoldDevice {
    /// The run holds this device exclusively (a kernel-exclusive open is open).
    fn is_held(&self) -> bool;
    /// A refusal text when a media hold is already recorded for this device in this process, or the device's readback
    /// already failed. `None` when a new hold may be recorded.
    fn prior_refusal(&self) -> Option<String>;
    /// Refuses unless the held device is still the one the hold was taken for, with no mount, partition or holder that
    /// appeared since.
    fn pre_send_check(&self) -> Result<(), String>;
    /// The logical block size, read through the held handle.
    fn block_bytes(&self) -> Result<u32, String>;
    /// The device capacity in bytes, read through the held handle.
    fn capacity_bytes(&self) -> Result<u64, String>;
    /// Asks the kernel to rescan the controller's namespaces. Its result is a note; the readback decides.
    fn rescan_controller(&self) -> Result<String, String>;
    /// Re-reads the partition table through the held handle. Called after the new block size has appeared.
    fn reread_partitions(&self) -> Result<(), String>;
    /// The Identify serial, LBA format, data size in bytes and NSZE (the namespace size in blocks) of the held namespace.
    fn identify(&self) -> Result<(String, u8, u32, u64), String>;
    /// Refuses when a mount, boot or system volume, a holder or a partition is present that the hold was not taken with.
    fn post_send_audit(&self) -> Result<(), String>;
    /// The signature the disk carries after the send, read through the held handle (`None`: none found). Required: a Format
    /// that leaves a signature behind did not erase the disk, so its readback fails.
    fn post_send_signature(&self) -> Result<Option<&'static str>, String>;
    /// The serial the hold was taken for.
    fn bound_serial(&self) -> Option<String>;
    /// Records the hold in memory and in the persisted marker, when no marker is already recorded for the device. A failure
    /// records nothing.
    fn record_hold(&self, hold: HoldReason, want: Option<&Want>) -> Result<HoldToken, String>;
    /// Clears the hold recorded by `token`: removes the marker only when it still carries the token's values.
    fn clear_hold(&self, token: &HoldToken) -> Result<(), String>;
    /// Refuses raw writes to the device for the rest of the process, with the reason.
    fn refuse_writes(&self, why: &str);
    /// Waits between readback attempts.
    fn pause(&self, d: Duration);
}

/// The in-send gate a purge runs right before its Format round: the device's pre-send check, run again. A refusal from it is
/// a pre-send error of the purge (nothing was sent).
pub(crate) type SendGate<'a> = dyn Fn() -> Result<(), String> + 'a;

/// An error the hold can extend with a note. The note is appended to the message and every other field is kept.
pub(crate) trait HoldNote: Sized {
    fn with_note(self, note: &str) -> Self;
}

impl HoldNote for String {
    fn with_note(self, note: &str) -> Self {
        format!("{self} {note}")
    }
}

/// Runs a purge that can Format under the device hold. `f` is the purge: it gets the in-send gate and runs it right before
/// its Format round, after its own identify and check rounds. `sent` says whether its error may come after a command reached
/// the drive; `fail` builds the caller's error for a refusal made before anything was sent; `sent_fail` builds the caller's
/// error for a purge that returned `Ok` but whose readback did not verify (the command was sent). `check` runs on the
/// purge's result after the readback verified, still inside the hold: a failure there is a sent failure too, so the hold and
/// the marker stay.
#[allow(clippy::too_many_arguments)] // the hold, the purge, its three closures and the two error builders
pub(crate) fn run_format_hold<D, T, E>(
    dev: &D,
    initial: HoldReason,
    want: Option<Want>,
    f: impl FnOnce(&SendGate<'_>) -> Result<T, E>,
    sent: impl Fn(&E) -> bool,
    fail: impl FnOnce(String) -> E,
    sent_fail: impl FnOnce(String) -> E,
    check: impl FnOnce(&T) -> Result<(), String>,
) -> Result<T, E>
where
    D: FormatHoldDevice + ?Sized,
    E: HoldNote,
{
    let what = if initial.is_sanitize() { "Sanitize" } else { "secure erase" };
    if !dev.is_held() {
        return Err(fail(NOT_HELD_REFUSAL.into()));
    }
    if let Some(why) = dev.prior_refusal() {
        return Err(fail(why));
    }
    if let Err(why) = dev.pre_send_check() {
        return Err(fail(format!("{why} Nothing was sent.")));
    }
    let before = match dev.block_bytes() {
        Ok(b) => b,
        Err(why) => return Err(fail(format!("Refused: the sector size could not be read before the {what} ({why}); nothing was sent."))),
    };
    let token = match dev.record_hold(initial, want.as_ref()) {
        Ok(t) => t,
        Err(why) => return Err(fail(format!("The hold could not be recorded before the {what} ({why}); nothing was sent."))),
    };
    let gate = || dev.pre_send_check();
    match f(&gate) {
        Err(e) if !sent(&e) => {
            // Nothing reached the drive: the hold this call recorded goes. If the marker cannot be removed, the caller's
            // message says so and names the manual step.
            if let Err(why) = dev.clear_hold(&token) {
                dev.refuse_writes(&format!("its hold could not be cleared ({why})"));
                return Err(e.with_note(&format!(
                    "The hold marker for this drive could not be cleared ({why}), so a marker remains: clear it by hand, following the manual step in docs/FORMAT-HOLD-MARKERS.md."
                )));
            }
            Err(e)
        }
        Err(e) if initial.is_sanitize() => {
            // The drive may still be at it, and then it refuses reads: the hold stays and nothing more is asked of it here.
            dev.refuse_writes("the Sanitize may have been sent and is not proven");
            Err(e)
        }
        Err(e) => {
            // A Format may have reached the drive. The hold stays whatever the readback says (the same as the Windows hold on
            // every sent error); a readback that does not match also refuses raw writes.
            if let Err(why) = verify_after_send(dev, before, want.as_ref()) {
                dev.refuse_writes(&format!("the secure erase may have been sent and its readback did not verify ({why})"));
            }
            Err(e)
        }
        Ok(t) => {
            let verdict = verify_after_send(dev, before, want.as_ref()).and_then(|()| check(&t));
            match verdict {
                Ok(()) => match dev.clear_hold(&token) {
                    Ok(()) => Ok(t),
                    Err(why) => {
                        dev.refuse_writes(&format!("its hold could not be cleared ({why})"));
                        Err(sent_fail(format!("The {what} was sent and read back, but its hold could not be cleared ({why}). Raw writes are refused.")))
                    }
                },
                Err(why) => {
                    dev.refuse_writes(&format!("the {what} was sent and its readback did not verify ({why})"));
                    Err(sent_fail(format!("The {what} was sent, but its readback did not verify ({why}). The drive's state is not verified: the namespace stays held and raw writes are refused.")))
                }
            }
        }
    }
}

/// Whether a send is refused before the device is touched: an erase is sent only under a hold.
pub(crate) fn send_refusal(run_holds_disk: bool) -> Option<String> {
    (!run_holds_disk).then(|| NOT_HELD_REFUSAL.into())
}

/// The post-purge check a drive profile runs inside the hold: the size and the serial the namespace reports after the Format must
/// match the ones read before it. Serials compare through `normalize_serial` (whitespace, `_`, `-` and a trailing `.` ignored).
pub(crate) fn purge_readback_check(before_bytes: u64, before_serial: &str, after_bytes: u64, after_serial: &str) -> Result<(), String> {
    if after_bytes != before_bytes {
        return Err(format!("the namespace reports {after_bytes} bytes after the purge, not the {before_bytes} read before it"));
    }
    if norm(after_serial) != norm(before_serial) {
        return Err(format!("the namespace reports serial {after_serial} after the purge, not the {before_serial} read before it"));
    }
    Ok(())
}

/// The signatures a partition table produces. They do not make a disk a filesystem.
pub(crate) fn is_partition_table(signature: &str) -> bool {
    matches!(signature, "GPT partition table" | "GPT backup header" | "MBR partition table")
}

/// What the lock audit found on a namespace, as plain facts.
pub(crate) struct LockFacts<'a> {
    pub mounted: bool,
    pub holders: bool,
    /// Boot, system or paging use, or a formatted volume from the mount table.
    pub system_or_formatted: bool,
    pub partitions: bool,
    /// The first recognised signature in the first or last MiB, when the audit found one.
    pub signature: Option<&'a str>,
}

/// Refuses a namespace at the lock. A raw run keeps the old refusal of any partition. A purge that is the next step may take a
/// partition table, since the Format erases it, but never a mount, holder, system use or filesystem signature.
pub(crate) fn lock_refusal(facts: &LockFacts<'_>, purge_next: bool) -> Option<String> {
    if facts.mounted {
        return Some("it is mounted".into());
    }
    if facts.holders {
        return Some("it has holders".into());
    }
    if facts.system_or_formatted {
        return Some("it is boot, system or paging, or has a formatted volume".into());
    }
    if facts.partitions && !purge_next {
        return Some("it has partitions".into());
    }
    if purge_next {
        if let Some(sig) = facts.signature {
            if !is_partition_table(sig) {
                return Some(format!("it carries a {sig} signature; a purge does not take a filesystem"));
            }
        }
    }
    None
}

/// What a read-only look at the held namespace gives the recovery decision.
pub(crate) struct RecoveryFacts<'a> {
    /// The namespace id the run holds, read from the held fd (`NVME_IOCTL_ID`).
    pub held_nsid: u32,
    /// Identify of the held namespace: serial, LBA format and data size.
    pub identify: (&'a str, u8, u32),
    /// NSZE from the namespace's Identify, in blocks.
    pub nsze: u64,
    pub block_bytes: u32,
    /// The capacity of the held block device in bytes.
    pub capacity: u64,
}

/// What the user does with a disk whose marker MapIO does not clear on its own.
pub(crate) fn verify_advice(serial: &str) -> String {
    format!("Run MapIO's check: the Verify button in MapIO's Drives view (or `mapio-bench format-check --serial {serial}`).")
}

/// The decision behind the user's Verify on a held namespace: the marker's drive and namespace, and a sane size. After a Format
/// that recorded what it asked for, the drive has to show it. The Sanitize log is judged apart (`sanitize::after_hold`).
pub(crate) fn verify_outcome(marker: &Marker, facts: &RecoveryFacts<'_>) -> Result<(), String> {
    if !matches!(marker.hold.as_deref(), Some("format" | "sanitize")) {
        return Err(format!("Refused: the marker for {} is kept: it cannot be read, so what was sent is unknown. It needs the manual step in docs/FORMAT-HOLD-MARKERS.md.", marker.serial));
    }
    same_namespace(marker, facts)?;
    marker_clear_decision(marker, facts.identify, facts.block_bytes, facts.capacity)
}

/// The stale-marker recovery decision. Only a Format marker whose writer is gone, that recorded the LBA format it asked for and
/// the namespace it held, and whose read-only facts match, may be cleared. Every other marker stays: a Format marker with no
/// recorded `want` cannot be proven, so it waits for the user's Verify.
pub(crate) fn recovery_outcome(marker: &Marker, writer_gone: bool, facts: &RecoveryFacts<'_>) -> Result<(), String> {
    if !writer_gone {
        return Err(format!("Refused: the marker for {} is kept: the run that wrote it may still be running.", marker.serial));
    }
    if marker.hold.as_deref() != Some("format") {
        return Err(format!(
            "Refused: the marker for {} is kept: it is not a secure erase hold (a Sanitize or unknown hold is never cleared automatically). {}",
            marker.serial,
            verify_advice(&marker.serial)
        ));
    }
    if marker.want.is_none() {
        return Err(format!(
            "Refused: the marker for {} is kept: a secure erase may have been sent and nothing could prove its state, because no LBA format was recorded. {}",
            marker.serial,
            verify_advice(&marker.serial)
        ));
    }
    same_namespace(marker, facts)?;
    marker_clear_decision(marker, facts.identify, facts.block_bytes, facts.capacity)
}

/// The held namespace is the marker's, and its size in blocks is the capacity the device reports.
fn same_namespace(marker: &Marker, facts: &RecoveryFacts<'_>) -> Result<(), String> {
    if marker.nsid != Some(facts.held_nsid) {
        return Err(format!(
            "Refused: the marker for {} is kept: it was recorded for namespace {}, not the held namespace {}.",
            marker.serial,
            marker.nsid.map_or("none".to_string(), |n| n.to_string()),
            facts.held_nsid
        ));
    }
    if facts.nsze.checked_mul(u64::from(facts.block_bytes)) != Some(facts.capacity) {
        return Err(format!(
            "Refused: the marker for {} is kept: the namespace reports {} blocks of {} bytes, which is not the {} bytes of capacity.",
            marker.serial, facts.nsze, facts.block_bytes, facts.capacity
        ));
    }
    Ok(())
}

/// The readback after a send, in the order the drive state settles: the controller rescan, the wait for the new block size, the
/// partition re-read (only once the size is the new one), the capacity, the Identify data, and the audit of mounts and holders.
/// `before` is the block size read before the send; with no `want`, the size must not change.
pub(crate) fn verify_after_send<D>(dev: &D, before: u32, want: Option<&Want>) -> Result<(), String>
where
    D: FormatHoldDevice + ?Sized,
{
    dev.rescan_controller().map_err(|why| format!("the controller rescan failed: {why}"))?;
    let expected = want.map_or(before, |w| w.bytes);
    let mut seen = dev.block_bytes()?;
    let mut attempts = 0;
    while seen != expected && attempts < SETTLE_ATTEMPTS {
        dev.pause(Duration::from_secs(1));
        seen = dev.block_bytes()?;
        attempts += 1;
    }
    if seen != expected {
        return Err(format!("the logical block size is {seen} bytes, not the {expected} bytes expected"));
    }
    dev.reread_partitions().map_err(|why| format!("the partition re-read failed: {why}"))?;
    let capacity = dev.capacity_bytes()?;
    if capacity == 0 || !capacity.is_multiple_of(u64::from(seen)) {
        return Err(format!("the capacity of {capacity} bytes is not a whole number of {seen}-byte blocks"));
    }
    let (serial, lbaf, data_bytes, nsze) = dev.identify()?;
    // NSZE times the block size is the namespace size the device reports: a readback that disagrees is not a verified Format.
    let nsze_bytes = nsze.checked_mul(u64::from(seen)).ok_or("the namespace size in blocks overflows")?;
    if nsze_bytes != capacity {
        return Err(format!("the namespace reports {nsze} blocks of {seen} bytes ({nsze_bytes} bytes), not the {capacity} bytes the device reports"));
    }
    let bound = dev.bound_serial().ok_or("no serial was bound when the hold was taken")?;
    if norm(&serial) != norm(&bound) {
        return Err(format!("the Identify serial {serial} is not the bound drive's serial {bound}"));
    }
    if let Some(w) = want {
        if lbaf != w.lbaf {
            return Err(format!("the LBA format is {lbaf}, not the {} asked for", w.lbaf));
        }
        if data_bytes != w.bytes {
            return Err(format!("the data size is {data_bytes} bytes, not the {} asked for", w.bytes));
        }
        if norm(&w.ident) != norm(&serial) {
            return Err(format!("the Identify serial {serial} is not the one recorded before the secure erase"));
        }
    }
    dev.post_send_audit().map_err(|why| format!("the audit after the secure erase failed: {why}"))?;
    // The signature check is part of the readback, not a caller's option: a signature that survives the Format fails it.
    match dev.post_send_signature().map_err(|why| format!("the signature read after the secure erase failed: {why}"))? {
        Some(sig) => Err(format!("a {sig} is still on the disk after the secure erase")),
        None => Ok(()),
    }
}

/// The marker that records a media hold, with the fields the persisted record keeps. `disk_number` is left at 0: a namespace
/// hold has no disk number of its own.
pub(crate) fn hold_marker(serial: &str, model: &str, hold: HoldReason, want: Option<&Want>, started_ms: u64, pid: u32) -> Marker {
    Marker {
        serial: serial.to_string(),
        model: model.to_string(),
        pid,
        started_ms,
        boot_ms: 0,
        tick_ms: 0,
        disk_number: 0,
        serial_hash: super::offline::serial_hash(serial),
        hold: Some(if hold.is_sanitize() { "sanitize" } else { "format" }.to_string()),
        want: want.cloned(),
        sanitize: None,
        nsid: None,
        boot_id: String::new(),
        proc_start: 0,
    }
}

/// Refuses a new hold when any marker is recorded for the serial, whatever its kind: a media hold, an unreadable marker, or an
/// offline marker. A marker is never overwritten by a new hold.
pub(crate) fn record_refusal(existing: Option<&Marker>) -> Result<(), String> {
    match existing {
        Some(m) => Err(match &m.hold {
            Some(kind) => format!(
                "Refused: a {kind} hold is recorded for the disk with serial {}: an earlier run did not verify its state. Do not use this disk until its state has been checked.",
                m.serial
            ),
            None => format!("Refused: a marker is already recorded for the disk with serial {}; it is not overwritten.", m.serial),
        }),
        None => Ok(()),
    }
}

/// Whether a marker found on disk may be cleared by a read-only check. The Identify serial must be the marker's drive. When the
/// marker asked for a format, the drive must show that LBA format and data size. In every case the block size must be a power
/// of two of at least 512 bytes and the capacity a whole number of blocks; any other value keeps the marker.
pub(crate) fn marker_clear_decision(marker: &Marker, identify: (&str, u8, u32), block_bytes: u32, capacity: u64) -> Result<(), String> {
    let (serial, lbaf, data_bytes) = identify;
    if norm(serial) != norm(&marker.serial) {
        return Err(format!("Refused: the Identify serial {serial} is not the marker's drive {}; the marker is kept.", marker.serial));
    }
    if let Some(w) = &marker.want {
        if lbaf != w.lbaf || data_bytes != w.bytes {
            return Err(format!(
                "Refused: the drive shows LBA format {lbaf} ({data_bytes} bytes), not the {} ({} bytes) the marker asked for; the marker is kept.",
                w.lbaf, w.bytes
            ));
        }
    }
    if block_bytes < 512 || !block_bytes.is_power_of_two() {
        return Err(format!("Refused: the block size {block_bytes} is not a power of two of at least 512 bytes; the marker is kept."));
    }
    if capacity == 0 || !capacity.is_multiple_of(u64::from(block_bytes)) {
        return Err(format!("Refused: the capacity of {capacity} bytes is not a whole number of {block_bytes}-byte blocks; the marker is kept."));
    }
    if let Some(w) = &marker.want {
        if block_bytes != w.bytes {
            return Err(format!("Refused: the block size is {block_bytes}, not the {} the marker asked for; the marker is kept.", w.bytes));
        }
    }
    Ok(())
}

/// Refuses a Format whose device the caller is about to send to, when the device it names is not the one the hold was taken
/// for. `send` runs only when the two names agree.
pub(crate) fn send_on_bound<T, E>(bound: &str, resolved: &str, send: impl FnOnce() -> Result<T, E>, refuse: impl FnOnce(String) -> E) -> Result<T, E> {
    if bound != resolved {
        return Err(refuse(format!("Refused: the disk now resolves to {resolved}, but the hold is on {bound}; nothing was sent.")));
    }
    send()
}

fn norm(s: &str) -> String {
    crate::probe::serial_guard::normalize_serial(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::purge::PurgeError;
    use std::cell::{Cell, RefCell};

    /// A device whose readback values are set by each test. `sent` turns on once the purge has run.
    struct Fake {
        held: bool,
        prior: Option<String>,
        pre: Result<(), String>,
        before: u32,
        after: u32,
        settle_after_pauses: u32,
        sent: Cell<bool>,
        pauses: Cell<u32>,
        capacity: u64,
        rescan_result: Result<String, String>,
        reread_result: Result<(), String>,
        audit_result: Result<(), String>,
        /// What the post-send signature read returns (a signature left on the disk, or an error).
        signature: Result<Option<&'static str>, String>,
        identify_data: (String, u8, u32),
        nsze: u64,
        bound: Option<String>,
        record_fail: bool,
        /// When set, `clear_hold` fails (the marker could not be removed).
        clear_fail: bool,
        /// Number of pre-send checks run so far (the entry check and the in-send gate both count).
        pre_calls: Cell<u32>,
        /// When set, the pre-send check refuses from this call on (1 is the entry check; 2 the in-send gate).
        pre_refuse_from: Option<u32>,
        /// The started_ms of a marker on disk (written by this fake's record_hold or left by an earlier run).
        disk_marker: RefCell<Option<u64>>,
        hold: RefCell<Option<HoldReason>>,
        log: RefCell<Vec<String>>,
        refused: RefCell<Vec<String>>,
    }

    impl Fake {
        fn new() -> Self {
            Fake {
                held: true,
                prior: None,
                pre: Ok(()),
                before: 4096,
                after: 512,
                settle_after_pauses: 0,
                sent: Cell::new(false),
                pauses: Cell::new(0),
                capacity: 512 * 1000,
                rescan_result: Ok("queued".into()),
                reread_result: Ok(()),
                audit_result: Ok(()),
                signature: Ok(None),
                identify_data: ("S-1".into(), 1, 512),
                nsze: 1000,
                bound: Some("S-1".into()),
                record_fail: false,
                clear_fail: false,
                pre_calls: Cell::new(0),
                pre_refuse_from: None,
                disk_marker: RefCell::new(None),
                hold: RefCell::new(None),
                log: RefCell::new(Vec::new()),
                refused: RefCell::new(Vec::new()),
            }
        }
    }

    impl FormatHoldDevice for Fake {
        fn is_held(&self) -> bool {
            self.held
        }
        fn prior_refusal(&self) -> Option<String> {
            self.prior.clone()
        }
        fn pre_send_check(&self) -> Result<(), String> {
            self.log.borrow_mut().push("pre".into());
            self.pre_calls.set(self.pre_calls.get() + 1);
            if self.pre_refuse_from.is_some_and(|n| self.pre_calls.get() >= n) {
                return Err("Refused: a holder appeared on the disk.".into());
            }
            self.pre.clone()
        }
        fn block_bytes(&self) -> Result<u32, String> {
            if !self.sent.get() {
                return Ok(self.before);
            }
            Ok(if self.pauses.get() >= self.settle_after_pauses { self.after } else { self.before })
        }
        fn capacity_bytes(&self) -> Result<u64, String> {
            Ok(self.capacity)
        }
        fn rescan_controller(&self) -> Result<String, String> {
            self.log.borrow_mut().push("rescan".into());
            self.rescan_result.clone()
        }
        fn reread_partitions(&self) -> Result<(), String> {
            self.log.borrow_mut().push(format!("reread after {} pauses", self.pauses.get()));
            self.reread_result.clone()
        }
        fn identify(&self) -> Result<(String, u8, u32, u64), String> {
            Ok((self.identify_data.0.clone(), self.identify_data.1, self.identify_data.2, self.nsze))
        }
        fn post_send_signature(&self) -> Result<Option<&'static str>, String> {
            self.log.borrow_mut().push("signature".into());
            self.signature.clone()
        }
        fn post_send_audit(&self) -> Result<(), String> {
            self.log.borrow_mut().push("audit".into());
            self.audit_result.clone()
        }
        fn bound_serial(&self) -> Option<String> {
            self.bound.clone()
        }
        fn record_hold(&self, hold: HoldReason, _want: Option<&Want>) -> Result<HoldToken, String> {
            self.log.borrow_mut().push(format!("record {hold:?}"));
            if self.record_fail {
                return Err("marker folder full".into());
            }
            if self.disk_marker.borrow().is_some() {
                return Err("a marker is already recorded for this disk".into());
            }
            *self.disk_marker.borrow_mut() = Some(1);
            *self.hold.borrow_mut() = Some(hold);
            Ok(HoldToken { serial: "S-1".into(), pid: 1, started_ms: 1 })
        }
        fn clear_hold(&self, token: &HoldToken) -> Result<(), String> {
            self.log.borrow_mut().push("clear".into());
            if self.clear_fail {
                return Err("the marker folder is read-only".into());
            }
            if *self.disk_marker.borrow() != Some(token.started_ms) {
                return Err("the marker on disk is not this run's".into());
            }
            *self.disk_marker.borrow_mut() = None;
            *self.hold.borrow_mut() = None;
            Ok(())
        }
        fn refuse_writes(&self, why: &str) {
            self.refused.borrow_mut().push(why.to_string());
        }
        fn pause(&self, _d: Duration) {
            self.pauses.set(self.pauses.get() + 1);
        }
    }

    fn want_lba1() -> Option<Want> {
        Some(Want { lbaf: 1, bytes: 512, ident: "S-1".into() })
    }

    /// Runs a Format whose send returns `outcome`. `sent_on_err` says whether an error came after the drive was reached. A
    /// readback failure after `Ok` comes back as an error text that starts with "SENT:".
    fn go(dev: &Fake, want: Option<Want>, outcome: Result<(), String>, sent_on_err: bool) -> Result<(), String> {
        run_format_hold(
            dev,
            HoldReason::FormatUnverified,
            want,
            |_gate| {
                assert!(dev.hold.borrow().is_some(), "the hold is recorded before the send");
                if outcome.is_ok() || sent_on_err {
                    dev.sent.set(true);
                }
                outcome
            },
            move |_: &String| sent_on_err,
            |m: String| m,
            |m: String| format!("SENT: {m}"),
            |_: &()| Ok(()),
        )
    }

    #[test]
    fn a_device_that_is_not_held_never_runs_the_format() {
        let mut dev = Fake::new();
        dev.held = false;
        let e = go(&dev, want_lba1(), Ok(()), false).unwrap_err();
        assert!(e.starts_with("Refused:") && e.contains("does not hold"), "{e}");
        assert!(!dev.sent.get(), "no send");
        assert!(dev.log.borrow().is_empty(), "no check and no hold for an unheld device: {:?}", dev.log.borrow());
    }

    #[test]
    fn a_hold_already_recorded_in_this_process_refuses_before_anything_runs() {
        let mut dev = Fake::new();
        dev.prior = Some("Refused: a media hold is already recorded for this namespace; nothing was sent.".into());
        let e = go(&dev, want_lba1(), Ok(()), false).unwrap_err();
        assert!(e.contains("already recorded") && e.ends_with("nothing was sent."), "{e}");
        assert!(!dev.sent.get(), "no send");
        assert!(dev.log.borrow().is_empty(), "no check, no record: {:?}", dev.log.borrow());
    }

    #[test]
    fn an_identity_mismatch_refuses_before_the_send_and_records_no_hold() {
        let mut dev = Fake::new();
        dev.pre = Err("Refused: opened device serial mismatch.".into());
        let e = go(&dev, want_lba1(), Ok(()), false).unwrap_err();
        assert!(e.contains("serial mismatch") && e.ends_with("Nothing was sent."), "{e}");
        assert!(!dev.sent.get());
        assert_eq!(*dev.log.borrow(), vec!["pre".to_string()], "the check runs first, and nothing is recorded");
    }

    #[test]
    fn a_hold_that_cannot_be_recorded_sends_nothing_and_leaves_no_marker_change() {
        let mut dev = Fake::new();
        dev.record_fail = true;
        let e = go(&dev, want_lba1(), Ok(()), false).unwrap_err();
        assert!(e.contains("could not be recorded") && e.ends_with("nothing was sent."), "{e}");
        assert!(!dev.sent.get());
        assert!(!dev.log.borrow().iter().any(|l| l == "clear"), "a hold that was never recorded is never cleared: {:?}", dev.log.borrow());
    }

    #[test]
    fn a_marker_already_on_disk_refuses_a_new_hold_and_is_not_removed() {
        let dev = Fake::new();
        *dev.disk_marker.borrow_mut() = Some(7);
        let e = go(&dev, want_lba1(), Ok(()), false).unwrap_err();
        assert!(e.contains("could not be recorded") && e.ends_with("nothing was sent."), "{e}");
        assert!(!dev.sent.get(), "no send");
        assert_eq!(*dev.disk_marker.borrow(), Some(7), "the earlier run's marker stays on disk");
        assert!(!dev.log.borrow().iter().any(|l| l == "clear"), "no clear for a marker this call did not write: {:?}", dev.log.borrow());
    }

    #[test]
    fn a_sanitize_runs_under_the_same_hold_and_needs_it() {
        let same_size = || Fake { before: Fake::new().after, ..Fake::new() };
        let run = |dev: &Fake, end: Result<(), String>| run_format_hold(dev, HoldReason::SanitizeUnverified, None, |gate| { gate()?; dev.sent.set(true); end }, |_: &String| true, |m: String| m, |m: String| m, |_: &()| Ok(()));
        let dev = same_size();
        run(&dev, Ok(())).unwrap();
        assert!(dev.disk_marker.borrow().is_none(), "a proven erase clears its marker");
        // not proven: the marker stays, writes are refused, and the drive is asked nothing more
        let dev = same_size();
        assert_eq!(run(&dev, Err("the erase is stuck".into())).unwrap_err(), "the erase is stuck");
        assert!(dev.disk_marker.borrow().is_some());
        assert!(!dev.log.borrow().iter().any(|l| l == "rescan" || l == "clear"), "{:?}", dev.log.borrow());
        assert_eq!(dev.refused.borrow().len(), 1, "raw writes are refused");
        let dev = Fake { held: false, ..same_size() };
        assert_eq!(run(&dev, Ok(())).unwrap_err(), NOT_HELD_REFUSAL);
        assert!(!dev.sent.get());
    }

    #[test]
    fn the_users_verify_takes_a_sanitize_or_a_format_without_a_want_but_never_another_drive() {
        let facts = |id: (&'static str, u8, u32), nsid| RecoveryFacts { held_nsid: nsid, identify: id, nsze: 1000, block_bytes: 512, capacity: 512_000 };
        for hold in [HoldReason::SanitizeUnverified, HoldReason::FormatUnverified] {
            let mut m = hold_marker("S-1", "Test", hold, None, 1, 1);
            m.nsid = Some(1);
            assert!(verify_outcome(&m, &facts(("S-1", 0, 512), 1)).is_ok());
            assert!(verify_outcome(&m, &facts(("S-2", 0, 512), 1)).is_err(), "another drive");
            assert!(verify_outcome(&m, &facts(("S-1", 0, 512), 2)).is_err(), "another namespace");
            m.hold = Some("unknown".into());
            assert!(verify_outcome(&m, &facts(("S-1", 0, 512), 1)).is_err(), "a marker that cannot be read");
        }
    }

    #[test]
    fn a_sent_format_with_a_matching_readback_clears_the_hold_and_returns_its_result() {
        let dev = Fake::new();
        assert_eq!(go(&dev, want_lba1(), Ok(()), false), Ok(()));
        assert!(dev.refused.borrow().is_empty(), "nothing refused: {:?}", dev.refused.borrow());
        assert_eq!(*dev.hold.borrow(), None, "the readback verified the outcome");
        assert_eq!(dev.log.borrow().last().map(String::as_str), Some("clear"), "{:?}", dev.log.borrow());
    }

    #[test]
    fn a_readback_that_fails_after_ok_returns_a_sent_error_that_is_not_a_clean_refusal() {
        let mut dev = Fake::new();
        dev.identify_data = ("S-1".into(), 0, 512);
        let e = run_format_hold(
            &dev,
            HoldReason::FormatUnverified,
            want_lba1(),
            |_gate| {
                dev.sent.set(true);
                Ok::<(), PurgeError>(())
            },
            |_: &PurgeError| false,
            |m: String| PurgeError { msg: m, format_sent: false, sanitize: false },
            |m: String| PurgeError { msg: format!("A secure erase was sent: {m}"), format_sent: true, sanitize: false },
            |_: &()| Ok(()),
        )
        .unwrap_err();
        assert!(e.format_sent, "the send reached the drive, so the caller must not print the purge as done");
        assert!(!crate::purge::purge_failure_continues(&e), "a sent error never lets a run continue unpurged");
        assert!(e.msg.starts_with("A secure erase was sent:") && e.msg.contains("LBA format is 0"), "{}", e.msg);
        assert_eq!(*dev.hold.borrow(), Some(HoldReason::FormatUnverified), "the hold is kept");
    }

    #[test]
    fn a_sent_format_whose_lba_format_does_not_match_keeps_the_hold_and_refuses_writes() {
        let mut dev = Fake::new();
        dev.identify_data = ("S-1".into(), 0, 512);
        let e = go(&dev, want_lba1(), Ok(()), false).unwrap_err();
        assert!(e.starts_with("SENT:") && e.contains("LBA format is 0"), "{e}");
        assert_eq!(*dev.hold.borrow(), Some(HoldReason::FormatUnverified), "the hold is kept");
        let refused = dev.refused.borrow();
        assert!(refused.len() == 1 && refused[0].contains("LBA format is 0"), "{refused:?}");
    }

    #[test]
    fn a_sent_format_whose_identify_serial_differs_from_the_bound_drive_is_unverified() {
        let mut dev = Fake::new();
        dev.identify_data = ("OTHER".into(), 1, 512);
        let e = go(&dev, want_lba1(), Ok(()), false).unwrap_err();
        assert!(e.starts_with("SENT:"), "{e}");
        assert_eq!(*dev.hold.borrow(), Some(HoldReason::FormatUnverified));
        assert!(dev.refused.borrow()[0].contains("not the bound drive"), "{:?}", dev.refused.borrow());
    }

    #[test]
    fn a_want_whose_block_size_is_not_reported_is_unverified() {
        let dev = Fake::new();
        let want = Some(Want { lbaf: 1, bytes: 4096, ident: "S-1".into() });
        let e = go(&dev, want, Ok(()), false).unwrap_err();
        assert!(e.starts_with("SENT:"), "{e}");
        assert_eq!(*dev.hold.borrow(), Some(HoldReason::FormatUnverified), "512-byte sectors do not match the 4096 asked for");
        assert!(dev.refused.borrow()[0].contains("not the 4096 bytes expected"), "{:?}", dev.refused.borrow());
    }

    #[test]
    fn a_size_change_with_no_want_is_unverified() {
        let dev = Fake::new();
        let e = go(&dev, None, Ok(()), false).unwrap_err();
        assert!(e.starts_with("SENT:"), "{e}");
        assert_eq!(*dev.hold.borrow(), Some(HoldReason::FormatUnverified), "the size moved from 4096 to 512 and nothing asked for it");
    }

    #[test]
    fn a_send_with_no_size_change_and_no_want_clears_the_hold() {
        let mut dev = Fake::new();
        dev.before = 512;
        assert_eq!(go(&dev, None, Ok(()), false), Ok(()));
        assert_eq!(*dev.hold.borrow(), None);
        assert!(dev.refused.borrow().is_empty());
    }

    #[test]
    fn a_sent_error_keeps_the_hold_and_returns_the_same_error_even_when_the_readback_matches() {
        let dev = Fake::new();
        let e = go(&dev, want_lba1(), Err("round timed out".into()), true).unwrap_err();
        assert_eq!(e, "round timed out", "the send's own error is returned unchanged");
        assert_eq!(*dev.hold.borrow(), Some(HoldReason::FormatUnverified), "the media state is unknown after a sent error");
        assert!(dev.refused.borrow().is_empty());
        assert!(!dev.log.borrow().iter().any(|l| l == "clear"), "{:?}", dev.log.borrow());
    }

    #[test]
    fn a_sent_error_with_a_bad_readback_also_refuses_writes() {
        let mut dev = Fake::new();
        dev.identify_data = ("S-1".into(), 0, 512);
        let e = go(&dev, want_lba1(), Err("round timed out".into()), true).unwrap_err();
        assert_eq!(e, "round timed out");
        assert_eq!(*dev.hold.borrow(), Some(HoldReason::FormatUnverified));
        assert_eq!(dev.refused.borrow().len(), 1);
    }

    #[test]
    fn an_error_before_anything_was_sent_clears_the_hold_and_returns_the_error() {
        let dev = Fake::new();
        let e = go(&dev, want_lba1(), Err("refused before sending".into()), false).unwrap_err();
        assert_eq!(e, "refused before sending");
        assert_eq!(*dev.hold.borrow(), None, "nothing was sent, so nothing is unknown");
        assert!(dev.refused.borrow().is_empty());
        assert_eq!(dev.log.borrow().last().map(String::as_str), Some("clear"));
    }

    #[test]
    fn the_readback_waits_for_the_kernel_to_report_the_new_size() {
        let mut dev = Fake::new();
        dev.settle_after_pauses = 3;
        assert_eq!(go(&dev, want_lba1(), Ok(()), false), Ok(()));
        assert_eq!(dev.pauses.get(), 3, "three one-second waits before the new size showed");
        assert_eq!(*dev.hold.borrow(), None);
    }

    #[test]
    fn a_size_that_never_settles_is_unverified_after_the_bounded_wait() {
        let mut dev = Fake::new();
        dev.settle_after_pauses = u32::MAX;
        let e = go(&dev, want_lba1(), Ok(()), false).unwrap_err();
        assert!(e.starts_with("SENT:"), "{e}");
        assert_eq!(dev.pauses.get(), SETTLE_ATTEMPTS, "the wait is bounded");
        assert_eq!(*dev.hold.borrow(), Some(HoldReason::FormatUnverified));
    }

    #[test]
    fn a_failed_controller_rescan_is_unverified() {
        let mut dev = Fake::new();
        dev.rescan_result = Err("the controller could not be opened".into());
        let e = go(&dev, want_lba1(), Ok(()), false).unwrap_err();
        assert!(e.starts_with("SENT:"), "{e}");
        assert_eq!(*dev.hold.borrow(), Some(HoldReason::FormatUnverified));
        assert!(dev.refused.borrow()[0].contains("the controller rescan failed"), "{:?}", dev.refused.borrow());
    }

    #[test]
    fn a_failed_partition_reread_is_unverified() {
        let mut dev = Fake::new();
        dev.reread_result = Err("BLKRRPART failed (Device or resource busy)".into());
        let e = go(&dev, want_lba1(), Ok(()), false).unwrap_err();
        assert!(e.starts_with("SENT:"), "{e}");
        assert_eq!(*dev.hold.borrow(), Some(HoldReason::FormatUnverified));
        assert!(dev.refused.borrow()[0].contains("the partition re-read failed"), "{:?}", dev.refused.borrow());
    }

    #[test]
    fn a_mount_or_holder_that_appears_after_the_send_is_unverified() {
        let mut dev = Fake::new();
        dev.audit_result = Err("Refused: nvme1n1 is mounted.".into());
        let e = go(&dev, want_lba1(), Ok(()), false).unwrap_err();
        assert!(e.starts_with("SENT:") && e.contains("the audit after the secure erase failed"), "{e}");
        assert_eq!(*dev.hold.borrow(), Some(HoldReason::FormatUnverified));
    }

    #[test]
    fn the_readback_runs_in_order_rescan_then_size_then_reread_then_audit_then_clear() {
        let mut dev = Fake::new();
        dev.settle_after_pauses = 2;
        assert_eq!(go(&dev, want_lba1(), Ok(()), false), Ok(()));
        let log = dev.log.borrow().clone();
        let at = |s: &str| log.iter().position(|l| l.starts_with(s)).unwrap_or_else(|| panic!("{s} missing from {log:?}"));
        assert!(at("pre") < at("record"), "{log:?}");
        assert!(at("record") < at("rescan"), "{log:?}");
        assert!(at("rescan") < at("reread"), "the partition re-read comes after the rescan: {log:?}");
        assert!(at("reread") < at("audit"), "{log:?}");
        assert!(at("audit") < at("clear"), "{log:?}");
        assert_eq!(log[at("reread")], "reread after 2 pauses", "the re-read runs only once the new size has settled: {log:?}");
    }

    #[test]
    fn a_zero_or_ragged_capacity_is_unverified() {
        let mut zero = Fake::new();
        zero.capacity = 0;
        let e = go(&zero, want_lba1(), Ok(()), false).unwrap_err();
        assert!(e.starts_with("SENT:"), "{e}");
        assert_eq!(*zero.hold.borrow(), Some(HoldReason::FormatUnverified));
        let mut ragged = Fake::new();
        ragged.capacity = 512 * 1000 + 3;
        assert!(go(&ragged, want_lba1(), Ok(()), false).is_err());
        assert_eq!(*ragged.hold.borrow(), Some(HoldReason::FormatUnverified));
    }

    #[test]
    fn no_bound_serial_means_no_verified_readback() {
        let mut dev = Fake::new();
        dev.bound = None;
        let e = go(&dev, want_lba1(), Ok(()), false).unwrap_err();
        assert!(e.starts_with("SENT:"), "{e}");
        assert_eq!(*dev.hold.borrow(), Some(HoldReason::FormatUnverified));
        assert!(dev.refused.borrow()[0].contains("no serial was bound"), "{:?}", dev.refused.borrow());
    }

    #[test]
    fn a_marker_records_the_format_hold_and_the_asked_lba_format() {
        let w = Want { lbaf: 1, bytes: 512, ident: "S-1".into() };
        let m = hold_marker("S-1", "Test E18", HoldReason::FormatUnverified, Some(&w), 1234, 99);
        assert_eq!(m.hold.as_deref(), Some("format"));
        assert_eq!(m.want, Some(w));
        assert_eq!(m.serial_hash.len(), 12, "the same short hash a run records");
        assert_eq!(m.disk_number, 0);
        let s = hold_marker("S-1", "Test E18", HoldReason::SanitizeUnverified, None, 1, 1);
        assert_eq!(s.hold.as_deref(), Some("sanitize"));
    }

    #[test]
    fn any_marker_for_the_serial_refuses_a_new_hold_and_none_is_overwritten() {
        let m = hold_marker("S-1", "Test E18", HoldReason::FormatUnverified, None, 1, 1);
        assert!(record_refusal(Some(&m)).unwrap_err().contains("format hold is recorded"));
        let unreadable = Marker { hold: Some("unknown".into()), ..m.clone() };
        assert!(record_refusal(Some(&unreadable)).is_err(), "an unreadable marker is not taken as clean");
        let offline_only = Marker { hold: None, ..m };
        assert!(record_refusal(Some(&offline_only)).unwrap_err().contains("not overwritten"), "an offline marker is refused too, not overwritten");
        assert!(record_refusal(None).is_ok());
    }

    #[test]
    fn an_erase_is_sent_only_under_a_hold() {
        assert_eq!(send_refusal(false).as_deref(), Some(NOT_HELD_REFUSAL));
        assert_eq!(send_refusal(true), None);
    }

    #[test]
    fn a_readback_serial_that_differs_only_in_normalisation_passes_and_a_real_mismatch_does_not() {
        assert!(purge_readback_check(512, "S-1 ", 512, "s_1").is_ok(), "whitespace, case, _ and - are normalised");
        assert!(purge_readback_check(512, "SN-TEST-0001", 512, "SN-TEST-0002").is_err(), "a changed digit is a mismatch");
        let e = purge_readback_check(512, "S-1", 512, "S-2").unwrap_err();
        assert!(e.contains("serial S-2"), "{e}");
        let e = purge_readback_check(512, "S-1", 4096, "S-1").unwrap_err();
        assert!(e.contains("4096 bytes"), "{e}");
    }

    #[test]
    fn a_readback_check_failure_after_a_verified_format_keeps_the_hold_and_is_a_sent_error() {
        let dev = Fake::new();
        let e = run_format_hold(
            &dev,
            HoldReason::FormatUnverified,
            want_lba1(),
            |_gate| {
                dev.sent.set(true);
                Ok::<(), PurgeError>(())
            },
            |_: &PurgeError| false,
            |m: String| PurgeError { msg: m, format_sent: false, sanitize: false },
            |m: String| PurgeError { msg: format!("SENT: {m}"), format_sent: true, sanitize: false },
            |_: &()| Err("the namespace reports serial S-2 after the purge".to_string()),
        )
        .unwrap_err();
        assert!(e.format_sent && e.msg.starts_with("SENT:") && e.msg.contains("serial S-2"), "{}", e.msg);
        assert_eq!(*dev.hold.borrow(), Some(HoldReason::FormatUnverified), "the hold is kept");
        assert_eq!(dev.refused.borrow().len(), 1, "raw writes are refused: {:?}", dev.refused.borrow());
    }

    #[test]
    fn a_readback_check_that_passes_inside_the_hold_clears_it() {
        let dev = Fake::new();
        let r = run_format_hold(
            &dev,
            HoldReason::FormatUnverified,
            want_lba1(),
            |_gate| {
                dev.sent.set(true);
                Ok::<u32, PurgeError>(7)
            },
            |_: &PurgeError| false,
            |m: String| PurgeError { msg: m, format_sent: false, sanitize: false },
            |m: String| PurgeError { msg: m, format_sent: true, sanitize: false },
            |v: &u32| if *v == 7 { Ok(()) } else { Err("wrong result".into()) },
        );
        assert_eq!(r.ok(), Some(7));
        assert_eq!(*dev.hold.borrow(), None, "the check passed, so the hold is cleared");
    }

    #[test]
    fn a_lock_refuses_mounts_holders_system_use_and_filesystems_and_allows_a_partition_table_only_for_a_purge() {
        let clean = LockFacts { mounted: false, holders: false, system_or_formatted: false, partitions: false, signature: None };
        assert_eq!(lock_refusal(&clean, false), None);
        let mounted = LockFacts { mounted: true, ..clean };
        assert!(lock_refusal(&mounted, true).unwrap().contains("mounted"), "a mount is refused even before a purge");
        let held = LockFacts { holders: true, ..clean };
        assert!(lock_refusal(&held, true).unwrap().contains("holders"));
        let system = LockFacts { system_or_formatted: true, ..clean };
        assert!(lock_refusal(&system, true).unwrap().contains("system"));
        let fs = LockFacts { signature: Some("FAT filesystem"), ..clean };
        assert!(lock_refusal(&fs, true).unwrap().contains("FAT filesystem"), "a filesystem is refused, even for a purge");
        let parts = LockFacts { partitions: true, ..clean };
        assert!(lock_refusal(&parts, false).unwrap().contains("partitions"), "a raw run keeps the refusal of any partition");
        assert_eq!(lock_refusal(&parts, true), None, "a purge that is the next step may take an unmounted partition table");
        let gpt = LockFacts { partitions: true, signature: Some("GPT partition table"), ..clean };
        assert_eq!(lock_refusal(&gpt, true), None, "a purge may take a GPT partition table with no holders");
        assert!(lock_refusal(&gpt, false).is_some(), "a raw run does not");
        let mbr_fs = LockFacts { partitions: true, signature: Some("XFS filesystem"), ..clean };
        assert!(lock_refusal(&mbr_fs, true).is_some(), "a filesystem signature stays refused under a purge");
    }


    #[test]
    fn recovery_clears_a_stale_format_marker_only_when_the_drive_shows_the_marked_state() {
        let w = Want { lbaf: 1, bytes: 512, ident: "S-1".into() };
        let mut m = hold_marker("S-1", "Test E18", HoldReason::FormatUnverified, Some(&w), 1, 1);
        m.nsid = Some(1);
        let facts = |ident: (&'static str, u8, u32), nsid, nsze| RecoveryFacts { held_nsid: nsid, identify: ident, nsze, block_bytes: 512, capacity: 512 * 1000 };
        assert!(recovery_outcome(&m, true, &facts(("S-1", 1, 512), 1, 1000)).is_ok());
        let live = recovery_outcome(&m, false, &facts(("S-1", 1, 512), 1, 1000)).unwrap_err();
        assert!(live.contains("may still be running") && live.contains("kept"), "{live}");
        let other = recovery_outcome(&m, true, &facts(("S-2", 1, 512), 1, 1000)).unwrap_err();
        assert!(other.contains("not the marker's drive"), "{other}");
    }

    #[test]
    fn a_format_marker_with_no_recorded_want_is_never_cleared_automatically() {
        // Plain purges write this marker with no LBA format. Nothing can prove what their Format did, so it stays.
        let mut m = hold_marker("S-1", "Test E18", HoldReason::FormatUnverified, None, 1, 1);
        m.nsid = Some(1);
        let e = recovery_outcome(&m, true, &RecoveryFacts { held_nsid: 1, identify: ("S-1", 1, 512), nsze: 1000, block_bytes: 512, capacity: 512 * 1000 }).unwrap_err();
        assert!(e.contains("nothing could prove its state") && e.contains("format-check"), "{e}");
    }

    #[test]
    fn a_sanitize_or_unknown_hold_is_never_cleared_automatically() {
        let w = Want { lbaf: 1, bytes: 512, ident: "S-1".into() };
        let facts = RecoveryFacts { held_nsid: 1, identify: ("S-1", 1, 512), nsze: 1000, block_bytes: 512, capacity: 512 * 1000 };
        let mut san = hold_marker("S-1", "Test E18", HoldReason::SanitizeUnverified, None, 1, 1);
        san.nsid = Some(1);
        assert!(recovery_outcome(&san, true, &facts).unwrap_err().contains("not a secure erase hold"));
        let mut unk = Marker { hold: Some("unknown".into()), ..hold_marker("S-1", "Test E18", HoldReason::FormatUnverified, Some(&w), 1, 1) };
        unk.nsid = Some(1);
        assert!(recovery_outcome(&unk, true, &facts).unwrap_err().contains("not a secure erase hold"));
    }

    #[test]
    fn recovery_refuses_a_namespace_other_than_the_recorded_one_and_a_capacity_that_is_not_nsze_times_block() {
        let w = Want { lbaf: 1, bytes: 512, ident: "S-1".into() };
        let mut m = hold_marker("S-1", "Test E18", HoldReason::FormatUnverified, Some(&w), 1, 1);
        m.nsid = Some(1);
        let on_ns2 = RecoveryFacts { held_nsid: 2, identify: ("S-1", 1, 512), nsze: 1000, block_bytes: 512, capacity: 512 * 1000 };
        assert!(recovery_outcome(&m, true, &on_ns2).unwrap_err().contains("not the held namespace 2"));
        let mut unrecorded = m.clone();
        unrecorded.nsid = None;
        let no_ns = RecoveryFacts { held_nsid: 1, identify: ("S-1", 1, 512), nsze: 1000, block_bytes: 512, capacity: 512 * 1000 };
        assert!(recovery_outcome(&unrecorded, true, &no_ns).unwrap_err().contains("recorded for namespace none"));
        let short = RecoveryFacts { held_nsid: 1, identify: ("S-1", 1, 512), nsze: 999, block_bytes: 512, capacity: 512 * 1000 };
        assert!(recovery_outcome(&m, true, &short).unwrap_err().contains("999 blocks"), "NSZE must match the capacity, not only divide by the block size");
    }

    #[test]
    fn a_signature_left_after_the_format_is_a_sent_error_and_keeps_the_hold() {
        let mut dev = Fake::new();
        dev.signature = Ok(Some("GPT partition table"));
        let e = go(&dev, want_lba1(), Ok(()), false).unwrap_err();
        assert!(e.starts_with("SENT:") && e.contains("still on the disk after the secure erase"), "{e}");
        assert_eq!(*dev.hold.borrow(), Some(HoldReason::FormatUnverified), "the hold is kept");
        assert!(dev.log.borrow().iter().any(|l| l == "signature"), "the signature step runs in every readback");
    }

    #[test]
    fn a_failed_signature_read_after_the_format_is_a_sent_error() {
        let mut dev = Fake::new();
        dev.signature = Err("EIO".into());
        let e = go(&dev, want_lba1(), Ok(()), false).unwrap_err();
        assert!(e.starts_with("SENT:") && e.contains("signature read after the secure erase failed"), "{e}");
    }
    #[test]
    fn an_nsze_that_does_not_match_the_capacity_after_the_format_is_a_sent_error() {
        let mut dev = Fake::new();
        dev.nsze = 999;
        let e = go(&dev, want_lba1(), Ok(()), false).unwrap_err();
        assert!(e.starts_with("SENT:") && e.contains("999 blocks of 512 bytes") && e.contains("not the 512000 bytes"), "{e}");
    }
    #[test]
    fn a_send_to_a_disk_number_that_now_resolves_to_another_held_namespace_is_refused_before_the_send() {
        let sent = Cell::new(false);
        let e = send_on_bound(
            "nvme1n1",
            "nvme2n1",
            || {
                sent.set(true);
                Ok::<(), PurgeError>(())
            },
            PurgeError::from,
        )
        .unwrap_err();
        assert!(!sent.get(), "the secure erase is not sent");
        assert!(e.msg.starts_with("Refused:") && e.msg.contains("hold is on nvme1n1") && !e.format_sent, "{}", e.msg);
        assert_eq!(send_on_bound("nvme1n1", "nvme1n1", || Ok::<u8, PurgeError>(3), PurgeError::from), Ok(3));
    }

    #[test]
    fn a_clear_decision_keeps_the_marker_unless_the_drive_shows_the_asked_format() {
        let w = Want { lbaf: 1, bytes: 4096, ident: "S-1".into() };
        let m = hold_marker("S-1", "Test E18", HoldReason::FormatUnverified, Some(&w), 1, 1);
        assert!(marker_clear_decision(&m, ("S-1", 1, 4096), 4096, 4096 * 1000).is_ok());
        assert!(marker_clear_decision(&m, ("OTHER", 1, 4096), 4096, 4096 * 1000).unwrap_err().contains("not the marker's drive"));
        assert!(marker_clear_decision(&m, ("S-1", 0, 512), 512, 512 * 1000).unwrap_err().contains("LBA format 0"));
        assert!(marker_clear_decision(&m, ("S-1", 1, 4096), 512, 512 * 1000).unwrap_err().contains("asked for"), "a 512-byte block does not match the 4096 the marker asked for");
        assert!(marker_clear_decision(&m, ("S-1", 1, 4096), 4096, 4096 * 1000 + 1).is_err(), "a ragged capacity keeps it");
        assert!(marker_clear_decision(&m, ("S-1", 1, 4096), 0, 0).is_err(), "a zero block keeps it");
    }

    #[test]
    fn a_clear_decision_without_a_want_still_needs_a_sane_block_size() {
        let m = hold_marker("S-1", "Test E18", HoldReason::FormatUnverified, None, 1, 1);
        assert!(marker_clear_decision(&m, ("S-1", 1, 512), 512, 512 * 8).is_ok());
        assert!(marker_clear_decision(&m, ("S-1", 1, 512), 1000, 1000 * 8).unwrap_err().contains("not a power of two"));
        assert!(marker_clear_decision(&m, ("S-1", 1, 512), 256, 256 * 8).unwrap_err().contains("at least 512"));
    }

    #[test]
    fn the_send_gate_runs_after_the_purge_rounds_and_a_refusal_there_sends_nothing_and_clears_the_hold() {
        let mut dev = Fake::new();
        dev.pre_refuse_from = Some(2);
        let e = run_format_hold(
            &dev,
            HoldReason::FormatUnverified,
            want_lba1(),
            |gate| {
                dev.log.borrow_mut().push("rounds".into());
                gate().map_err(|why| PurgeError { msg: format!("{why} No erase was sent."), format_sent: false, sanitize: false })?;
                dev.sent.set(true);
                dev.log.borrow_mut().push("format".into());
                Ok::<(), PurgeError>(())
            },
            |_: &PurgeError| false,
            |m: String| PurgeError { msg: m, format_sent: false, sanitize: false },
            |m: String| PurgeError { msg: format!("SENT: {m}"), format_sent: true, sanitize: false },
            |_: &()| Ok(()),
        )
        .unwrap_err();
        assert!(!e.format_sent, "a refusal in the send path is a pre-send error");
        assert!(e.msg.contains("holder appeared") && e.msg.ends_with("No erase was sent."), "{}", e.msg);
        assert!(!dev.sent.get(), "the secure erase is not sent");
        assert_eq!(*dev.hold.borrow(), None, "a pre-send refusal clears the hold this call recorded");
        let log = dev.log.borrow().clone();
        let at = |s: &str| log.iter().position(|l| l == s).unwrap_or_else(|| panic!("{s} missing from {log:?}"));
        assert!(at("rounds") < at("clear"), "the gate runs after the rounds, before the hold is cleared: {log:?}");
        assert_eq!(log.iter().filter(|l| *l == "pre").count(), 2, "the entry check and the in-send gate both run: {log:?}");
        assert!(!log.iter().any(|l| l == "format"), "{log:?}");
    }

    #[test]
    fn the_send_gate_that_passes_lets_the_format_run_after_the_rounds() {
        let dev = Fake::new();
        let r = run_format_hold(
            &dev,
            HoldReason::FormatUnverified,
            want_lba1(),
            |gate| {
                gate().map_err(|why| PurgeError { msg: why, format_sent: false, sanitize: false })?;
                dev.sent.set(true);
                Ok::<(), PurgeError>(())
            },
            |_: &PurgeError| false,
            |m: String| PurgeError { msg: m, format_sent: false, sanitize: false },
            |m: String| PurgeError { msg: format!("SENT: {m}"), format_sent: true, sanitize: false },
            |_: &()| Ok(()),
        );
        assert_eq!(r, Ok(()));
        assert_eq!(*dev.hold.borrow(), None, "the readback verified, so the hold is cleared");
    }

    #[test]
    fn a_failed_marker_clear_after_a_refusal_before_the_send_is_named_in_the_error() {
        let mut dev = Fake::new();
        dev.clear_fail = true;
        let e = run_format_hold(
            &dev,
            HoldReason::FormatUnverified,
            want_lba1(),
            |_gate| Err::<(), PurgeError>(PurgeError { msg: "The check round before the secure erase failed: timed out. No erase was sent.".into(), format_sent: false, sanitize: false }),
            |_: &PurgeError| false,
            |m: String| PurgeError { msg: m, format_sent: false, sanitize: false },
            |m: String| PurgeError { msg: format!("SENT: {m}"), format_sent: true, sanitize: false },
            |_: &()| Ok(()),
        )
        .unwrap_err();
        assert!(!e.format_sent, "nothing was sent: a failed clear does not make the error a sent one");
        assert!(e.msg.contains("No erase was sent.") && e.msg.contains("marker remains"), "{}", e.msg);
        assert!(e.msg.contains("docs/FORMAT-HOLD-MARKERS.md"), "the manual step is named: {}", e.msg);
        assert_eq!(dev.refused.borrow().len(), 1, "raw writes are refused while the marker stays");
    }
}
