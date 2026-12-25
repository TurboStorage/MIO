//! The app's "Change sector size (LBA format)" action for a drive the user chose.
//!
//! It has no Format code of its own. It takes the same path the PTS purge takes: one look (`purge::plan_purge`, which refuses a target equal
//! to the current format before anything is sent), the offline guard (`sys::lock_raw_target_volumes`), the hold set with the asked-for format
//! before the send (`with_format_hold`), `purge::purge_user_data_at`, the wait for Windows to report the new sector size, and the verified
//! bring-online (`bring_online_verified` with `runner::verify_formatted`). Any difference stops with the disk held offline.

use serde::Serialize;

/// What a finished change reports.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct SectorChangeReport {
    pub serial: String,
    pub disk_number: u32,
    pub from_bytes: u32,
    pub to_bytes: u32,
    pub log: Vec<String>,
}

/// The drive's current LBA format, for the panel.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct SectorState {
    pub lbaf: u8,
    pub bytes: u32,
}

/// The ERASE confirmation (exact text) for a sector-size change. The drive's identity is checked against the device in
/// `change_sector_size`; this refuses only a missing chosen serial or a missing confirmation. No drive is exempt.
pub fn confirmation_ok(serial: &str, confirm_token: &str) -> bool {
    !serial.trim().is_empty() && crate::probe::purge::erase_confirmed(confirm_token)
}

/// The refusals that need no device: the ERASE confirmation is missing, or the target LBA format is unsupported.
pub fn precheck(serial: &str, confirm_token: &str, target_lbaf: u8) -> Result<(), String> {
    if !confirmation_ok(serial, confirm_token) {
        return Err(format!("Refused: a sector-size change formats the drive and needs the ERASE confirmation (type ERASE exactly) for the drive with serial '{}'.", serial.trim()));
    }
    crate::purge::check_requested_target(target_lbaf)
}

/// A bring-online that did not end with the disk online and checked is an error with the hold text, never a success.
pub fn was_result(w: super::offline::Was, serial: &str) -> Result<(), String> {
    use super::offline::Was;
    match w {
        Was::Offline | Was::Online => Ok(()),
        Was::Moved | Was::Gone => Err(format!("The disk with serial {serial} was {}; MapIO left it alone and kept its hold and marker. Do not set it online yourself (a secure erase may have changed its sector size): use Verify and bring online in MapIO's Drives view.", if w == Was::Moved { "found at another disk number" } else { "no longer present" })),
    }
}

#[cfg(windows)]
pub fn state(disk_number: u32, serial: &str) -> Result<Option<SectorState>, String> {
    if serial.trim().is_empty() {
        return Ok(None);
    }
    let Ok(info) = super::sys::physical_info(disk_number) else { return Ok(None) };
    if info.is_boot_system_paging {
        return Ok(None);
    }
    if crate::probe::serial_guard::normalize_serial(&info.serial) != crate::probe::serial_guard::normalize_serial(serial) {
        return Ok(None);
    }
    match crate::purge::identify_state(disk_number) {
        Ok((_, lbaf, bytes)) => Ok(Some(SectorState { lbaf, bytes })),
        // A drive that was not asked says why; one that has no Identify has no sector size to change.
        Err(why) if crate::drive_query::is_adapter_refusal(&why) => Err(why),
        Err(_) => Ok(None),
    }
}
#[cfg(not(windows))]
pub fn state(_disk_number: u32, _serial: &str) -> Result<Option<SectorState>, String> {
    Ok(None)
}

#[cfg(windows)]
pub fn change_sector_size(disk_number: u32, serial: &str, confirm_token: &str, target_lbaf: u8) -> Result<SectorChangeReport, String> {
    use super::offline::{global, HoldReason};
    use super::{runner, sys};
    precheck(serial, confirm_token, target_lbaf)?;
    let mut log = Vec::new();
    let info = sys::physical_info(disk_number)?;
    if info.is_boot_system_paging {
        return Err(format!("Refused: {disk_name} ({}) is a boot, system, or paging disk.", info.model, disk_name = super::disk_label(disk_number)));
    }
    let norm = crate::probe::serial_guard::normalize_serial;
    if norm(&info.serial) != norm(serial) {
        return Err(format!("Refused: {disk_name} reports serial {:?}, not the drive that was chosen.", info.serial, disk_name = super::disk_label(disk_number)));
    }
    let (ident, cur_lbaf, from_bytes) = crate::purge::identify_state(disk_number)?;
    log.push(format!("{disk_name}: Identify serial {ident}, LBA format {cur_lbaf} ({from_bytes}-byte sectors); asking for LBA format {target_lbaf}", disk_name = super::disk_label(disk_number)));
    if let Some(m) = crate::purge::same_format_refusal(cur_lbaf, target_lbaf) {
        return Err(m);
    }
    // One look decides the command and the format that must result; the same refusal is made again on the handle that sends.
    let plan = crate::purge::plan_purge(disk_number, Some(&ident), Some(target_lbaf), crate::purge::EraseChoice::Format).map_err(|e| e.msg)?;
    // The same guard a PTS run takes: volumes refused, the disk set offline with a marker, nothing changed on a refusal.
    let locks = sys::lock_raw_target_volumes(disk_number, serial)?;
    if let Some(msg) = runner::purge_blocked_by_users_offline(locks.guard_not_owned()) {
        return Err(msg);
    }
    log.push("disk held offline by MapIO".into());
    let purge_run = |gate: &crate::bench::format_hold::SendGate<'_>| crate::purge::purge_user_data_at(disk_number, Some(&ident), Some(target_lbaf), true, None, &plan, gate);
    let res = locks.with_format_hold(HoldReason::FormatUnverified, plan.want.clone(), purge_run, |e| e.format_sent, |r| r.sector_bytes_after > 0, |msg| crate::purge::PurgeError { msg, format_sent: false, sanitize: false }, |msg| crate::purge::PurgeError { msg, format_sent: true, sanitize: plan.method.is_sanitize() }, |rec| plan.check_record(rec));
    let rec = match res {
        Ok(rec) => rec,
        Err(e) => {
            // Sent: the disk stays offline with its format hold. Not sent: nothing changed and the disk goes back online.
            let end = locks.finish_with(if e.format_sent { Some(HoldReason::FormatUnverified) } else { None });
            let tail = end.err().map(|t| format!(" {t}")).unwrap_or_default();
            return Err(format!("{}{tail}", e.msg));
        }
    };
    log.extend(rec.completions.iter().cloned());
    super::idle_wait::owe(&[&info.serial, &ident], rec.plain_name(), rec.estimate_left_s());
    let want = rec.sector_bytes_after;
    if want == 0 {
        // Cannot happen after the same-format refusal; if it ever does, the disk is NOT brought online unverified.
        let end = locks.finish_with(Some(HoldReason::FormatUnverified));
        let tail = end.err().map(|t| format!(" {t}")).unwrap_or_default();
        return Err(format!("The secure erase reported no change of sector size; nothing was verified and the disk is kept offline: use Verify and bring online.{tail}"));
    }
    // Windows must report the new sector size (same wait as the run).
    let (mut seen, mut last_err, mut got) = (None, String::new(), None);
    for _ in 0..30 {
        match sys::physical_info(disk_number) {
            Ok(i) => {
                if norm(&i.serial) == norm(serial) {
                    seen = Some(i.logical_sector_size);
                    if i.logical_sector_size == want {
                        got = Some(i);
                        break;
                    }
                } else {
                    last_err = format!("the disk at {disk_name} now reports serial {:?}", i.serial, disk_name = super::disk_label(disk_number));
                }
            }
            Err(e) => last_err = e,
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
    let Some(i) = got else {
        let _ = locks.finish_with(Some(HoldReason::FormatChanged));
        return Err(runner::sector_wait_message(want, seen, &last_err));
    };
    log.push(format!("Windows now reports {want}-byte sectors"));
    locks.note_hold(Some(HoldReason::FormatChanged));
    // Hand the disk to MapIO's own check: only a pass brings it online.
    let _ = locks.finish_with(Some(HoldReason::FormatChanged));
    let was = global().bring_online_verified(&i.serial, || {
        for l in runner::verify_formatted(disk_number, &i.serial, &ident, want)? {
            log.push(format!("verify: {l}"));
        }
        Ok(())
    })?;
    was_result(was, &info.serial)?;
    log.push(format!("verified and brought online ({was:?})"));
    Ok(SectorChangeReport { serial: info.serial, disk_number, from_bytes, to_bytes: want, log })
}

#[cfg(not(windows))]
pub fn change_sector_size(_disk_number: u32, serial: &str, confirm_token: &str, target_lbaf: u8) -> Result<SectorChangeReport, String> {
    precheck(serial, confirm_token, target_lbaf)?;
    Err(crate::purge::NOT_BUILT_MSG.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench::offline::Was;

    #[test]
    fn a_sector_change_needs_the_exact_erase_confirmation_and_a_chosen_drive() {
        assert!(confirmation_ok("FIXTURE-SERIAL-01", "ERASE"));
        for typed in ["", "erase", "Erase", "ERASE ", " ERASE", "FIXTURE-SERIAL-01"] {
            assert!(!confirmation_ok("FIXTURE-SERIAL-01", typed), "{typed:?} must not confirm");
        }
        assert!(!confirmation_ok("", "ERASE"), "a drive with no serial cannot be changed");
    }

    #[test]
    fn the_entry_point_refuses_before_any_device_is_opened() {
        // Missing or incorrect ERASE confirmation and unsupported targets are refused before any disk is looked at.
        // (the disk number is never used)
        let e = change_sector_size(0, "FIXTURE-SERIAL-01", "", 0).unwrap_err();
        assert!(e.starts_with("Refused:") && e.contains("ERASE confirmation"), "{e}");
        assert!(change_sector_size(0, "FIXTURE-SERIAL-01", "SOMETHING-ELSE", 0).unwrap_err().starts_with("Refused:"));
        assert!(change_sector_size(0, "FIXTURE-SERIAL-01", "ERASE", 7).is_err());
        assert!(matches!(state(0, ""), Ok(None)));
    }

    #[test]
    fn a_bring_online_that_moved_or_lost_the_disk_is_an_error_with_the_hold_text() {
        assert!(was_result(Was::Offline, "S").is_ok() && was_result(Was::Online, "S").is_ok());
        for w in [Was::Moved, Was::Gone] {
            let e = was_result(w, "S").unwrap_err();
            assert!(e.contains("Verify and bring online") && e.contains("Do not set it online") && !e.contains("Disk Management"), "{e}");
        }
    }
}
