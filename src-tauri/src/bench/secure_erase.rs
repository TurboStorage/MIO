//! The app's "Erase drive" action for a drive the user chose, on its own or before a benchmark elsewhere.
//!
//! It has no command code of its own. It takes the path the erase before a benchmark takes: one look at the drive
//! (`purge::plan_purge`), the hold on the disk (`sys::lock_raw_target_volumes`: offline on Windows, an exclusive open on Linux; both
//! refuse a disk in use), the hold recorded
//! before the send (`with_format_hold`) and `purge::purge_user_data_at`. The disk is given back only when the erase is proven;
//! any other end after the command was sent keeps it held with its marker.

use serde::Serialize;

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct EraseReport {
    pub label: String,
    pub seconds: f64,
    /// Technical details, one line each: the command, the drive's log before and after.
    pub details: Vec<String>,
    /// Set until this erase has been proven on a real drive on this system.
    pub experimental: Option<String>,
}

/// The refusals that need no device.
pub fn precheck(serial: &str, confirm_token: &str) -> Result<(), String> {
    if super::sector_change::confirmation_ok(serial, confirm_token) {
        return Ok(());
    }
    Err(format!("Refused: an erase destroys all data and needs the ERASE confirmation (type ERASE exactly) for the drive with serial '{}'.", serial.trim()))
}

/// What the chosen drive offers. Read only.
pub fn options(disk_number: u32, serial: &str) -> Result<crate::purge::EraseOptions, String> {
    check_drive(disk_number, serial)?;
    crate::purge::erase_options(disk_number)
}

fn check_drive(disk_number: u32, serial: &str) -> Result<super::sys::PhysicalGateInfo, String> {
    let info = super::sys::physical_info(disk_number)?;
    if info.is_boot_system_paging {
        return Err(format!("Refused: {} ({}) is a boot, system, or paging disk.", super::disk_label(disk_number), info.model));
    }
    let norm = crate::probe::serial_guard::normalize_serial;
    if norm(serial).is_empty() || norm(&info.serial) != norm(serial) {
        return Err(format!("Refused: {} reports serial {:?}, not the drive that was chosen.", super::disk_label(disk_number), info.serial));
    }
    Ok(info)
}

/// Erases the drive. `say` gets one line at a time while it runs.
pub fn erase(disk_number: u32, serial: &str, confirm_token: &str, choice: crate::purge::EraseChoice, say: impl Fn(&str) + 'static) -> Result<EraseReport, String> {
    use super::offline::HoldReason;
    use crate::purge::PurgeError;
    precheck(serial, confirm_token)?;
    let info = check_drive(disk_number, serial)?;
    let _status = super::run_status::set(move |s| say(&s.text));
    super::run_status::say("Checking the drive");
    let (ident, _, _) = crate::purge::identify_state(disk_number)?;
    let plan = crate::purge::plan_purge(disk_number, Some(&ident), None, choice).map_err(|e| e.msg)?;
    let locks = super::sys::lock_raw_target_volumes(disk_number, serial)?;
    if let Some(msg) = super::runner::purge_blocked_by_users_offline(locks.guard_not_owned()) {
        return Err(msg);
    }
    let sanitize = plan.method.is_sanitize();
    let hold = if sanitize { HoldReason::SanitizeUnverified } else { HoldReason::FormatUnverified };
    super::run_status::say(&format!("{} started. Do not turn off the PC", choice.label()));
    let bound = locks.bound_namespace();
    let run = |gate: &super::format_hold::SendGate<'_>| crate::purge::purge_user_data_at(disk_number, Some(&ident), None, true, bound.as_deref(), &plan, gate);
    locks.plan_sanitize(plan.armed);
    let res = locks.with_format_hold(hold, None, run, |e| e.format_sent, |r| r.sector_bytes_after > 0, |msg| PurgeError { msg, format_sent: false, sanitize: false }, |msg| PurgeError { msg, format_sent: true, sanitize }, |rec| plan.check_record(rec));
    match res {
        Ok(rec) => {
            super::idle_wait::owe(&[&info.serial, &ident], rec.plain_name(), rec.estimate_left_s());
            locks.finish_with(None).map_err(|e| format!("The erase is done, but the disk could not be given back: {e}"))?;
            let mut details = vec![rec.method.clone()];
            details.extend(rec.completions.iter().cloned());
            Ok(EraseReport { label: choice.label().into(), seconds: rec.seconds, details, experimental: rec.experimental })
        }
        Err(e) => {
            let tail = locks.finish_with(e.format_sent.then_some(hold)).err().map(|t| format!(" {t}")).unwrap_or_default();
            Err(format!("{}{tail}", e.msg))
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_erase_refuses_without_the_exact_word_before_any_device_is_opened() {
        for typed in ["", "erase", "ERASE ", "FIXTURE-SERIAL-01"] {
            let e = erase(u32::MAX, "FIXTURE-SERIAL-01", typed, crate::purge::EraseChoice::SanitizeBlock, |_| panic!("nothing may start")).unwrap_err();
            assert!(e.starts_with("Refused:") && e.contains("ERASE confirmation"), "{e}");
        }
        assert!(precheck("", "ERASE").is_err() && precheck("S", "ERASE").is_ok());
    }
}
