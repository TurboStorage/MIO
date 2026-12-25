//! Read-only drive snapshot: runs the read-only probes on one drive and keeps every output, and every error as text.
//!
//! Only Identify, Get Log Page (SMART, 02h) and Get Features (Power Management, APST, HMB) are sent, all read-only.
//! Nothing here writes to a drive, and nothing here reads C:, E: (the working drive) or the Linux system drive.
//! Purge (`probe::purge`) is not referenced from this file or from any command.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::probe::controller_family::{self, Family};
use crate::probe::features::{self, Apst, Hmb, PowerMgmt};
use crate::probe::identify::{self, IdentifyController, IdentifyNamespace};
use crate::probe::linux_sysfs_nvme::{Attr, BlockQueueSysfs, NvmeCtrlSysfs};
use crate::probe::lock_blockers::{self, Holder};
use crate::probe::smart_log::{self, SmartLog};
use crate::probe::encryption_audit as enc;
use crate::probe::tcg_level0::{self, TcgState};
use crate::probe::usb_bridge;
use crate::probe::trim_caps::{self, DeallocRead, TrimInputs};

/// The working drive of the project. A run never starts on it.
const WORKING_DRIVE: char = 'E';

/// What a snapshot is for. A run may write to its target, so its snapshot refuses the working drive and the system drive. The
/// drive page only reads, so it shows every drive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Purpose {
    Run,
    View,
}

impl Purpose {
    /// The refusal that counts for this purpose.
    fn refusal(self, why: Option<String>) -> Option<String> {
        why.filter(|_| self == Purpose::Run)
    }
}

/// Why a file-run probe of this drive letter is refused, or None: the working drive, the system drive letter, or any letter whose
/// volume is the system volume (a mount point). The system drive comes from the OS (see `sysvol`), never from the SystemDrive
/// environment variable. A volume that cannot be named is refused: the probe cannot show it is not the system volume. Pure.
#[cfg_attr(not(windows), allow(dead_code))]
fn letter_refusal(letter: char, system_letter: char, volume_of: &dyn Fn(&std::path::Path) -> Option<String>, system_volume: Option<&str>) -> Option<String> {
    if letter.eq_ignore_ascii_case(&WORKING_DRIVE) || letter.eq_ignore_ascii_case(&system_letter) {
        return Some(format!("{letter}: is a working drive; the probe never reads it"));
    }
    let root = format!("{}:\\", letter.to_ascii_uppercase());
    match super::sysvol::path_on_system_volume_with(std::path::Path::new(&root), volume_of, system_volume) {
        Some(false) => None,
        Some(true) => Some(format!("{letter}: is on the system volume; the probe never reads it")),
        None => Some(format!("cannot tell whether {letter}: is on the system volume, so the probe does not read it")),
    }
}

/// Before-vs-after drive collection diff for lab validation: flags any SMART/log anomaly or feature drift.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProbeDiff {
    pub smart_available: bool,
    pub critical_warning_before: Option<u8>,
    pub critical_warning_after: Option<u8>,
    pub media_errors_delta: Option<u128>,
    pub error_log_entries_delta: Option<u128>,
    pub unsafe_shutdowns_delta: Option<u128>,
    pub data_units_read_delta: Option<u128>,
    pub data_units_written_delta: Option<u128>,
    pub host_read_commands_delta: Option<u128>,
    pub host_write_commands_delta: Option<u128>,
    pub percentage_used_delta: Option<u8>,
    pub wctt_delta_min: Option<u32>,
    pub cctt_delta_min: Option<u32>,
    /// Change in the NVMe log 02h Thermal Management Temperature 1 transition count (a count, not seconds).
    #[serde(default)]
    pub tmt1_delta: Option<u32>,
    /// Change in the NVMe log 02h Thermal Management Temperature 2 transition count (a count, not seconds).
    #[serde(default)]
    pub tmt2_delta: Option<u32>,
    /// Change in the NVMe log 02h TMT1 total time (seconds the drive spent in TMT1).
    #[serde(default)]
    pub tmt1_time_delta_s: Option<u32>,
    /// Change in the NVMe log 02h TMT2 total time (seconds the drive spent in TMT2).
    #[serde(default)]
    pub tmt2_time_delta_s: Option<u32>,
    pub temp_before_c: Option<f64>,
    pub temp_after_c: Option<f64>,
    pub ok: bool,
    pub warnings: Vec<String>,
}

pub fn diff_snapshots(before: &ProbeSnapshot, after: &ProbeSnapshot) -> ProbeDiff {
    let mut warnings = Vec::new();
    let (Some(b), Some(a)) = (&before.smart, &after.smart) else {
        warnings.push("SMART/Health log unavailable in before or after snapshot.".into());
        return ProbeDiff { smart_available: false, ok: false, warnings, ..Default::default() };
    };
    let me = a.media_errors.saturating_sub(b.media_errors);
    let err_ent = a.error_log_entries.saturating_sub(b.error_log_entries);
    let uns = a.unsafe_shutdowns.saturating_sub(b.unsafe_shutdowns);
    let wctt = a.warning_temp_time_min.saturating_sub(b.warning_temp_time_min);
    let cctt = a.critical_temp_time_min.saturating_sub(b.critical_temp_time_min);
    let tmt1 = a.tmt1_count.saturating_sub(b.tmt1_count);
    let tmt2 = a.tmt2_count.saturating_sub(b.tmt2_count);
    let tmt1_s = a.tmt1_total_s.saturating_sub(b.tmt1_total_s);
    let tmt2_s = a.tmt2_total_s.saturating_sub(b.tmt2_total_s);
    if a.critical_warning != 0 {
        warnings.push(format!("Critical Warning non-zero after test: 0x{:02X}", a.critical_warning));
    }
    if me > 0 {
        warnings.push(format!("Media and Data Integrity Errors rose by {me}"));
    }
    if err_ent > 0 {
        warnings.push(format!("Error Information Log Entries rose by {err_ent}"));
    }
    if uns > 0 {
        warnings.push(format!("Unsafe Shutdowns rose by {uns}"));
    }
    if cctt > 0 {
        warnings.push(format!("Critical Composite Temperature Time rose by {cctt} min"));
    }
    if tmt1_s > 0 {
        warnings.push(format!("The drive spent {tmt1_s} s in thermal management (TMT1)"));
    }
    if tmt2_s > 0 {
        warnings.push(format!("The drive spent {tmt2_s} s in thermal management (TMT2)"));
    }
    // `ps` is the power state the drive is in at that moment (a reading: PS4 idle, PS0 after a write), not a setting; only the workload hint is.
    if before.power_mgmt.as_ref().map(|p| p.wh) != after.power_mgmt.as_ref().map(|p| p.wh) || before.apst != after.apst || before.hmb != after.hmb {
        warnings.push("Drive power/APST/HMB feature state changed during the test.".into());
    }
    let k_to_c = |k: u16| (k > 0 && k < 600).then_some(k as f64 - 273.15);
    let ok = a.critical_warning == 0 && me == 0 && uns == 0;
    ProbeDiff {
        smart_available: true,
        critical_warning_before: Some(b.critical_warning),
        critical_warning_after: Some(a.critical_warning),
        media_errors_delta: Some(me),
        error_log_entries_delta: Some(err_ent),
        unsafe_shutdowns_delta: Some(uns),
        data_units_read_delta: Some(a.data_units_read.saturating_sub(b.data_units_read)),
        data_units_written_delta: Some(a.data_units_written.saturating_sub(b.data_units_written)),
        host_read_commands_delta: Some(a.host_read_commands.saturating_sub(b.host_read_commands)),
        host_write_commands_delta: Some(a.host_write_commands.saturating_sub(b.host_write_commands)),
        percentage_used_delta: Some(a.percentage_used.saturating_sub(b.percentage_used)),
        wctt_delta_min: Some(wctt),
        cctt_delta_min: Some(cctt),
        tmt1_delta: Some(tmt1),
        tmt2_delta: Some(tmt2),
        tmt1_time_delta_s: Some(tmt1_s),
        tmt2_time_delta_s: Some(tmt2_s),
        temp_before_c: k_to_c(b.composite_temp_k),
        temp_after_c: k_to_c(a.composite_temp_k),
        ok,
        warnings,
    }
}

/// The TRIM facts behind one snapshot (M1.4), and the verdict they give. Each fact is None when it could not be read.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TrimReport {
    /// Windows StorageDeviceTrimProperty `TrimEnabled`; Linux: discard granularity and maximum both above zero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_trim_enabled: Option<bool>,
    /// Identify Controller ONCS bit 2 (Dataset Management, which carries deallocate).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oncs_dsm: Option<bool>,
    /// Identify Namespace DLFEAT bits 0-2: what a read of a deallocated block returns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dlfeat_read: Option<String>,
    /// Linux: `queue/discard_granularity` in bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discard_granularity: Option<u64>,
    /// Linux: the mount `discard` option across the device's mounts (`/proc/self/mountinfo`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mount_discard: Option<bool>,
    /// Linux: `systemctl is-enabled fstrim.timer`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fstrim_timer: Option<bool>,
    /// The verdict line (`probe::trim_caps::verdict_label`).
    pub verdict: String,
}

/// Combines the TRIM facts into a report. The verdict is `trim_caps::trim_verdict` on the facts; nothing is sent.
pub(crate) fn trim_report(
    os_trim_enabled: Option<bool>,
    identify: Option<&IdentifyController>,
    namespace: Option<&IdentifyNamespace>,
    discard_granularity: Option<u64>,
    mount_discard: Option<bool>,
    fstrim_timer: Option<bool>,
) -> TrimReport {
    let oncs_dsm = identify.map(|c| c.oncs_dsm());
    let dlfeat = namespace.map(|n| n.dealloc_read_value());
    let read = match dlfeat {
        Some(identify::DeallocReadValue::Zeroes) => Some(DeallocRead::Zeroes),
        Some(identify::DeallocReadValue::Ones) => Some(DeallocRead::Ones),
        Some(identify::DeallocReadValue::NotReported) => Some(DeallocRead::NotReported),
        None => None,
    };
    let inputs = TrimInputs { os_trim_enabled, oncs_dsm, dlfeat_read: read, discard_granularity, is_ram_disk: false, is_file_target: false };
    TrimReport {
        os_trim_enabled,
        oncs_dsm,
        dlfeat_read: dlfeat.map(|d| format!("{d:?}")),
        discard_granularity,
        mount_discard,
        fstrim_timer,
        verdict: trim_caps::verdict_label(&trim_caps::trim_verdict(&inputs)),
    }
}

/// Everything one snapshot read. Every field is optional or empty when it was not read; `errors` says why, by probe name.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProbeSnapshot {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub target: String,
    /// "windows" or "linux".
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub os: String,
    /// Windows: the PhysicalDrive number the letter resolved to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_number: Option<u32>,
    /// Linux: the NVMe controller name (nvme1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controller: Option<String>,
    /// Linux: the namespace block name (nvme1n1), when the target named one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub namespace_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identify: Option<IdentifyController>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active_namespaces: Vec<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub namespace_id: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub namespace: Option<IdentifyNamespace>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smart: Option<SmartLog>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub power_mgmt: Option<PowerMgmt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apst: Option<Apst>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hmb: Option<Hmb>,
    /// Get Features 06h, Volatile Write Cache enabled (DW0 bit 0). Read only when Identify VWC bit 0 is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volatile_write_cache: Option<bool>,
    /// The USB-NVMe bridge on the device's chain, as `probe::usb_bridge::label`. Absent when no allowlisted bridge is on
    /// the chain (a native NVMe drive, or a USB device not in the table).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usb_bridge: Option<String>,
    /// Encryption verdict as one line (`probe::encryption_audit::verdict_label`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encryption: Option<String>,
    /// TRIM facts and their verdict (M1.4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trim: Option<TrimReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub family: Option<Family>,
    /// Linux sysfs: controller attributes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sysfs_ctrl: Option<NvmeCtrlSysfs>,
    /// Linux sysfs: namespace block-queue attributes (discard support and size).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sysfs_queue: Option<BlockQueueSysfs>,
    /// Windows: the storage descriptor serial the disk reports at the snapshot (the serial the raw gates compare).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows_serial: Option<String>,
    /// Lock blockers the probe reported, as text lines (who holds the volume). A raw run refuses while any are present.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blockers: Vec<String>,
    /// The holders behind `blockers`, kept in memory for the file-run check. Not written to the record (the text is).
    #[serde(skip)]
    pub holders: Vec<Holder>,
    /// Probe name -> the error (or the reason it was not read), as text.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub errors: BTreeMap<String, String>,
}

/// What a target string names, before any I/O.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// A Windows drive letter, upper case (G).
    WindowsLetter(char),
    /// A Linux NVMe controller (nvme1) and, when named, its namespace (nvme1n1 -> nsid 1).
    LinuxNvme { ctrl: String, ns_name: Option<String>, nsid: Option<u32> },
}

/// Reads one target string: `G:` (or `G:\`) on Windows; `nvme1n1`, `/dev/nvme1n1` or `nvme1` on Linux.
pub fn parse_target(target: &str) -> Result<Target, String> {
    let t = target.trim();
    let b = t.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b.len() == 2 || (b.len() == 3 && b[2] == b'\\')) {
        return Ok(Target::WindowsLetter(b[0].to_ascii_uppercase() as char));
    }
    let name = t.strip_prefix("/dev/").unwrap_or(t);
    let rest = name.strip_prefix("nvme").ok_or_else(|| format!("'{target}' is not a drive letter (G:) or an NVMe name (nvme1n1)"))?;
    let (ctrl_digits, tail) = match rest.find('n') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    if ctrl_digits.is_empty() || !ctrl_digits.bytes().all(|c| c.is_ascii_digit()) {
        return Err(format!("'{target}': no controller number"));
    }
    let ctrl = format!("nvme{ctrl_digits}");
    if tail.is_empty() {
        return Ok(Target::LinuxNvme { ctrl, ns_name: None, nsid: None });
    }
    let ns_digits = tail.strip_prefix('n').unwrap_or("");
    if ns_digits.is_empty() || !ns_digits.bytes().all(|c| c.is_ascii_digit()) {
        return Err(format!("'{target}': the namespace part is not a number"));
    }
    let nsid: u32 = ns_digits.parse().map_err(|_| format!("'{target}': namespace too large"))?;
    Ok(Target::LinuxNvme { ctrl: ctrl.clone(), ns_name: Some(format!("{ctrl}n{nsid}")), nsid: Some(nsid) })
}

/// One read the snapshot needs. The platform reader answers it with (completion dword 0, data).
#[derive(Debug, Clone, Copy)]
pub(crate) enum ReadOp {
    /// Identify with CNS `cns` (0 namespace, 1 controller, 2 active list) for `nsid`.
    Identify { cns: u32, nsid: u32 },
    /// Get Log Page 02h (SMART / Health), 512 bytes.
    Log02,
    /// Get Features `fid` (select Current), `len` bytes of data.
    Feature { fid: u32, len: usize },
    /// SECURITY PROTOCOL IN (Security Receive) for `protocol`, SP Specific `spsp`, `len` bytes. Data in only.
    SecurityRecv { protocol: u8, spsp: u16, len: usize },
}

/// Runs the probes through `read` and fills `snap`. Pure over the reader, so the tests use fixtures.
pub(crate) fn assemble(snap: &mut ProbeSnapshot, nsid_hint: Option<u32>, read: &mut dyn FnMut(ReadOp) -> Result<(u32, Vec<u8>), String>) {
    let err = |snap: &mut ProbeSnapshot, k: &str, e: String| {
        snap.errors.insert(k.to_string(), e);
    };

    match read(ReadOp::Identify { cns: 1, nsid: 0 }).and_then(|(_, d)| {
        identify::parse_identify_controller(&d).ok_or_else(|| format!("controller data too short ({} bytes)", d.len()))
    }) {
        Ok(c) => {
            snap.family = Some(controller_family::family(c.vid, c.ssvid, &c.model, &c.firmware));
            snap.identify = Some(c);
        }
        Err(e) => err(snap, "identify_controller", e),
    }

    match read(ReadOp::Identify { cns: 2, nsid: 0 }) {
        Ok((_, d)) => {
            snap.active_namespaces = identify::parse_active_ns_list(&d);
            if snap.active_namespaces.is_empty() {
                err(snap, "active_namespaces", "CNS 02h returned no namespace IDs".into());
            }
        }
        Err(e) => err(snap, "active_namespaces", e),
    }

    // With no list, the controller's own count decides: one namespace is NSID 1.
    let fallback = snap.identify.as_ref().filter(|c| c.nn >= 1).map(|_| 1);
    let nsid = nsid_hint.or_else(|| identify::pick_nsid(&snap.active_namespaces)).or(fallback);
    snap.namespace_id = nsid;
    match nsid {
        None => err(snap, "identify_namespace", "no namespace to identify: no active list and the controller reports none".into()),
        Some(n) => match read(ReadOp::Identify { cns: 0, nsid: n }).and_then(|(_, d)| {
            identify::parse_identify_namespace(&d).ok_or_else(|| format!("namespace {n} data too short ({} bytes)", d.len()))
        }) {
            Ok(ns) => snap.namespace = Some(ns),
            Err(e) => err(snap, "identify_namespace", e),
        },
    }

    match read(ReadOp::Log02).and_then(|(_, d)| smart_log::parse_smart_log(&d).ok_or_else(|| format!("SMART log too short ({} bytes)", d.len()))) {
        Ok(s) => snap.smart = Some(s),
        Err(e) => err(snap, "smart_log", e),
    }

    match read(ReadOp::Feature { fid: 0x02, len: 0 }) {
        Ok((dw0, _)) => snap.power_mgmt = Some(features::decode_power_mgmt(dw0)),
        Err(e) => err(snap, "power_mgmt", e),
    }
    // 06h (Volatile Write Cache) and 0Ch (APST) are sent only when Identify says the feature exists (`features::gate`), so
    // an unsupported feature is never queried and the drive's error log gets no entry. Without Identify, nothing is known.
    let ident = snap.identify.clone();
    let gate = |fid: features::FeatureId| -> Result<(), String> {
        match &ident {
            Some(c) => features::gate(fid, features::Select::Current, c.oncs, c.vwc, c.hmpre, c.apsta).map_err(|e| e.to_string()),
            None => Err("Identify Controller was not read, so the feature support bits are unknown".into()),
        }
    };
    match gate(features::FeatureId::Apst) {
        Err(why) => err(snap, "apst", format!("not read: {why}")),
        Ok(()) => match read(ReadOp::Feature { fid: 0x0C, len: 256 }) {
            Ok((dw0, d)) => match features::decode_apst(dw0, &d) {
                Some(a) => snap.apst = Some(a),
                None => err(snap, "apst", format!("APST buffer too short ({} bytes)", d.len())),
            },
            Err(e) => err(snap, "apst", e),
        },
    }
    match gate(features::FeatureId::VolatileWriteCache) {
        Err(why) => err(snap, "volatile_write_cache", format!("not read: {why}")),
        Ok(()) => match read(ReadOp::Feature { fid: 0x06, len: 0 }) {
            Ok((dw0, _)) => snap.volatile_write_cache = Some(features::decode_vwc(dw0)),
            Err(e) => err(snap, "volatile_write_cache", e),
        },
    }
    // A drive that reports no Host Memory Buffer (HMPRE 0) answers Get Features 0x0D with an error, and that error is logged
    // by the drive (Error Information Log +1). The snapshot must not change what it reads, so it does not ask.
    if snap.identify.as_ref().is_some_and(|c| !c.hmb_supported()) {
        err(snap, "hmb", "not read: the controller reports no Host Memory Buffer (HMPRE 0), so the request would only add an error-log entry".into());
    } else {
        match read(ReadOp::Feature { fid: 0x0D, len: 4096 }) {
            Ok((dw0, d)) => match features::decode_hmb(dw0, &d) {
                Some(h) => snap.hmb = Some(h),
                None => err(snap, "hmb", format!("HMB buffer too short ({} bytes)", d.len())),
            },
            Err(e) => err(snap, "hmb", e),
        }
    }

    // Encryption, TRIM and the USB bridge are read by the OS take functions below (take_windows / take_linux).
    // Windows runs the holder scan in take_disk / take_windows and removes this line once it has an answer. Linux raw runs
    // take an exclusive open instead, so no holder scan is made there.
    err(snap, "lock_blockers", "not read here: the holder scan is Windows-only; Linux raw runs take an exclusive open instead".into());
    err(snap, "serial_guard", "not run: a guard for a raw run, not a reading".into());
}

/// The TCG Level 0 read for one drive: OACS bit 0 from Identify (when it was read), then the read-only Security Receive
/// sequence in `tcg_level0::read_level0`. A failure is recorded in `errors` under "tcg_level0".
pub(crate) fn read_tcg(snap: &mut ProbeSnapshot, read: &mut dyn FnMut(ReadOp) -> Result<(u32, Vec<u8>), String>) -> TcgState {
    let oacs = snap.identify.as_ref().map(|c| c.oacs_security());
    let state = tcg_level0::read_level0(oacs, &mut |protocol, spsp, len| read(ReadOp::SecurityRecv { protocol, spsp, len }).map(|(_, d)| d));
    if let TcgState::NotRead(why) = &state {
        snap.errors.insert("tcg_level0".into(), why.clone());
    }
    state
}

/// Takes a read-only snapshot of one drive. Refuses C:, E: and the Linux drive that holds `/` or `/boot`.
pub fn take_snapshot(target: &str) -> Result<ProbeSnapshot, String> {
    snapshot_for(target, Purpose::Run)
}

/// The drive page's snapshot of one drive, by drive letter or Linux name, or by disk number when it has no letter. Reads
/// only, so the system drive is shown like every other.
pub fn view_drive(target: &str, disk: Option<&str>) -> Result<ProbeSnapshot, String> {
    let Some(disk) = disk else { return snapshot_for(target, Purpose::View) };
    let t = disk.trim();
    if cfg!(windows) {
        let n: u32 = t.parse().map_err(|_| format!("'{disk}' is not a physical disk number"))?;
        return Ok(disk_snapshot_for(n, Purpose::View));
    }
    match parse_target(t)? {
        Target::LinuxNvme { ns_name: Some(_), .. } => snapshot_for(t, Purpose::View),
        _ => Err(format!("'{disk}': a bare disk needs its namespace, like /dev/nvme0n1")),
    }
}

fn snapshot_for(target: &str, purpose: Purpose) -> Result<ProbeSnapshot, String> {
    let parsed = parse_target(target)?;
    let mut snap = ProbeSnapshot { target: target.trim().to_string(), ..Default::default() };
    match parsed {
        Target::WindowsLetter(letter) => take_windows(&mut snap, letter, purpose),
        Target::LinuxNvme { ctrl, ns_name, nsid } => take_linux(&mut snap, &ctrl, ns_name, nsid, purpose),
    }?;
    Ok(snap)
}

/// Snapshot of one physical disk (a raw run's target), taken by disk number. Never fails: every error is kept in `errors`
/// as text. The working drive's disk (E:, and the system drive's disk) is never read; the snapshot says so instead.
pub fn take_disk_snapshot(disk: u32) -> ProbeSnapshot {
    disk_snapshot_for(disk, Purpose::Run)
}

fn disk_snapshot_for(disk: u32, purpose: Purpose) -> ProbeSnapshot {
    let mut snap = ProbeSnapshot { target: format!("PhysicalDrive{disk}"), disk_number: Some(disk), ..Default::default() };
    if let Err(e) = take_disk(&mut snap, disk, purpose) {
        snap.errors.insert("snapshot".into(), e);
    }
    snap
}

/// Snapshot of a bare disk, named by the disk argument the UI sends: a Windows physical disk number ("1"), or on Linux a
/// namespace path ("/dev/nvme0n1", "nvme0n1"). A disk with no volume has no drive letter, so the probe names it directly.
pub fn take_disk_arg(disk: &str) -> Result<ProbeSnapshot, String> {
    let t = disk.trim();
    if cfg!(windows) {
        let n: u32 = t.parse().map_err(|_| format!("'{disk}' is not a physical disk number"))?;
        return Ok(take_disk_snapshot(n));
    }
    match parse_target(t)? {
        Target::LinuxNvme { ns_name: Some(_), .. } => take_snapshot(t),
        _ => Err(format!("'{disk}': a bare disk needs its namespace, like /dev/nvme0n1")),
    }
}

/// The snapshot a run stores: the disk of a raw target, otherwise the drive of a file target. Never fails; a refusal or
/// an unreadable drive is kept as text in `errors`.
pub fn run_snapshot(disk: Option<u32>, drive: &str) -> ProbeSnapshot {
    if let Some(n) = disk {
        return take_disk_snapshot(n);
    }
    match take_snapshot(drive) {
        Ok(s) => s,
        Err(e) => ProbeSnapshot { target: drive.trim().to_string(), errors: BTreeMap::from([("snapshot".to_string(), e)]), ..Default::default() },
    }
}

/// Why a run on this disk is refused, or None: it holds the working drive or the system drive, or that cannot be told.
#[cfg(windows)]
fn disk_refusal(disk: u32) -> Option<String> {
    // The system drive comes from GetWindowsDirectory, not from the SystemDrive environment variable a parent can set.
    let system = super::sysvol::system_drive_letter();
    for letter in [WORKING_DRIVE, system] {
        // A working drive whose disk cannot be resolved is refused too: the probe cannot prove it is not that disk.
        match win::disk_number_for_letter(letter) {
            Ok(d) if d != disk => {}
            Ok(_) => return Some(format!("PhysicalDrive{disk} holds {letter}: (a working drive); the probe never reads it")),
            Err(e) => return Some(format!("cannot tell whether PhysicalDrive{disk} is the working drive {letter}: {e}")),
        }
    }
    None
}

#[cfg(windows)]
fn take_disk(snap: &mut ProbeSnapshot, disk: u32, purpose: Purpose) -> Result<(), String> {
    let refused = disk_refusal(disk);
    let in_use = refused.is_some();
    if let Some(why) = purpose.refusal(refused) {
        return Err(why);
    }
    snap.os = "windows".into();
    snap.windows_serial = Some(super::sys::physical_info(disk)?.serial);
    assemble(snap, crate::drive_query::nsid_of(disk), &mut |op| win::query(disk, op));
    // A raw disk has no drive letter, so no BitLocker read: the verdict is the drive's own TCG Level 0 state only.
    let tcg = read_tcg(snap, &mut |op| win::query(disk, op));
    snap.encryption = Some(enc::verdict_label(&enc::verdict_with_tcg(None, None, &tcg)));
    // Half the programs of the PC hold the system drive open, and no run starts there: no list of holders.
    if in_use {
        return Ok(());
    }
    // A raw run's target is every volume on the disk: a holder on any of them is a blocker.
    match super::sys::volumes_on_disk(disk).and_then(|vols| holders_win::holders_on(&holders_win::dos_names(&vols))) {
        Ok(h) => set_holders(snap, h),
        Err(e) => set_scan_failed(snap, e),
    }
    Ok(())
}

#[cfg(unix)]
fn take_disk(snap: &mut ProbeSnapshot, disk: u32, purpose: Purpose) -> Result<(), String> {
    // The NVMe controller behind the disk is found by its serial, so the sysfs serial and the Identify serial both come from
    // the same controller the raw run will open.
    let info = super::sys::physical_info(disk)?;
    let root = std::path::Path::new("/sys");
    let ctrl = crate::probe::linux_sysfs_nvme::find_ctrl_by_serial(root, &info.serial)?;
    if let Some(why) = purpose.refusal(refuse_system_drive(&ctrl, None).err()) {
        return Err(why);
    }
    snap.os = "linux".into();
    snap.controller = Some(ctrl.clone());
    snap.sysfs_ctrl = Some(crate::probe::linux_sysfs_nvme::read_ctrl(root, &ctrl));
    assemble(snap, None, &mut |op| linux_read(&ctrl, op));
    let tcg = read_tcg(snap, &mut |op| linux_read(&ctrl, op));
    snap.encryption = Some(enc::verdict_label(&enc::verdict_with_tcg(None, None, &tcg)));
    Ok(())
}

#[cfg(not(any(windows, unix)))]
fn take_disk(_snap: &mut ProbeSnapshot, disk: u32) -> Result<(), String> {
    Err(format!("PhysicalDrive{disk} can only be probed by disk number on Windows or Linux"))
}

/// Records the holders a scan found: the text lines the record keeps, and the holders the file-run check reads.
#[cfg_attr(not(windows), allow(dead_code))] // Windows-only holder scan; Linux raw runs take an exclusive open
pub fn set_holders(snap: &mut ProbeSnapshot, holders: Vec<Holder>) {
    snap.blockers = blocker_lines(&holders);
    snap.holders = holders;
    snap.errors.remove("lock_blockers");
}

/// The scan could not run. The reason is a blocker line too, so a raw run refuses: it cannot prove that no holder exists.
#[cfg_attr(not(windows), allow(dead_code))] // Windows-only holder scan
pub fn set_scan_failed(snap: &mut ProbeSnapshot, why: String) {
    snap.holders.clear();
    snap.blockers = vec![format!("holder scan did not run: {why}")];
    snap.errors.insert("lock_blockers".into(), why);
}

/// One text line per holder: `explorer.exe (pid 4120) holds \Device\HarddiskVolume5\...`.
pub fn blocker_lines(holders: &[Holder]) -> Vec<String> {
    holders.iter().map(|h| format!("{} (pid {}) holds {}", h.process, h.pid, h.path)).collect()
}

/// Refusal for a file run. Only a holder that has the test file itself open refuses; other open files on the volume do not.
/// `test_file_device_path` is the file's device-form path (`\Device\HarddiskVolumeN\...`).
pub fn file_holder_refusal(holders: &[Holder], test_file_device_path: &str) -> Option<String> {
    let hits = lock_blockers::holders_at_path(holders, test_file_device_path);
    if hits.is_empty() {
        return None;
    }
    Some(format!("Refused: the test file {test_file_device_path} is held open by another process:\n{}", blocker_lines(&hits).join("\n")))
}

/// The file-run refusal for a test file named by its drive path (`E:\...`). `None` when no holder has that file open, and
/// when no scan ran (the scan's failure is recorded in `errors`, not turned into a refusal for a file run).
pub fn file_blocker_refusal(snap: &ProbeSnapshot, test_file: &str) -> Option<String> {
    #[cfg(windows)]
    {
        if snap.holders.is_empty() {
            return None;
        }
        match holders_win::device_path_of_file(test_file) {
            Ok(dev) => file_holder_refusal(&snap.holders, &dev),
            Err(e) => Some(format!("Refused: cannot tell whether {test_file} is held open: {e}")),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (snap, test_file);
        None
    }
}

/// The holder scan for Windows volumes. Device-form prefixes come from QueryDosDevice; open files are named by the handle scan.
#[cfg(windows)]
mod holders_win {
    use super::Holder;
    use crate::probe::lock_blockers::holders_on_volume;
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::QueryDosDeviceW;

    /// `\Device\HarddiskVolumeN` for a DOS name (`E:` or `Volume{guid}`), or None when it has no device.
    pub fn device_prefix(dos_name: &str) -> Option<String> {
        let mut buf = vec![0u16; 4096];
        let n = (unsafe { QueryDosDeviceW(&HSTRING::from(dos_name), Some(&mut buf)) } as usize).min(buf.len());
        if n == 0 {
            return None;
        }
        // The reply is a list of NUL-terminated names; the first is the device.
        let end = buf[..n].iter().position(|&c| c == 0).unwrap_or(n);
        let s = String::from_utf16_lossy(&buf[..end]);
        (!s.is_empty()).then_some(s)
    }

    /// The DOS names (`Volume{guid}`) of volume GUID paths (`\\?\Volume{guid}\`).
    pub fn dos_names(volume_guids: &[String]) -> Vec<String> {
        volume_guids.iter().map(|v| v.trim_start_matches(r"\\?\").trim_end_matches('\\').to_string()).collect()
    }

    /// Device-form path of a drive path: `E:\a\b.tmp` gives `\Device\HarddiskVolumeN\a\b.tmp`.
    pub fn device_path_of_file(file: &str) -> Result<String, String> {
        let t = file.trim();
        let b = t.as_bytes();
        if b.len() < 4 || b[1] != b':' || b[2] != b'\\' {
            return Err(format!("{t} is not a drive path"));
        }
        let letter = format!("{}:", (b[0] as char).to_ascii_uppercase());
        let dev = device_prefix(&letter).ok_or_else(|| format!("cannot map {letter} to its device"))?;
        Ok(format!("{dev}\\{}", &t[3..]))
    }

    /// Every process holding a file open on the named volumes. Err when the handle table cannot be read (never an empty list).
    pub fn holders_on(dos_names: &[String]) -> Result<Vec<Holder>, String> {
        let mut scanner = crate::handles::Scanner::new();
        scanner.usable()?;
        let mut prefixes: Vec<String> = Vec::new();
        for n in dos_names {
            let dev = device_prefix(n).ok_or_else(|| format!("cannot map {n} to its device"))?;
            prefixes.push(format!("{dev}\\"));
        }
        let refs: Vec<&str> = prefixes.iter().map(String::as_str).collect();
        let open = scanner.scan_open_files();
        Ok(holders_on_volume(&open, &refs))
    }
}

/// A raw run is chosen by a serial that may be the Windows descriptor serial or the NVMe Identify serial (they differ on
/// the same drive). Returns the Windows serial, which the raw gates compare, when `chosen` is either one the drive reports
/// now; otherwise a refusal that names both serials read.
pub fn resolve_chosen_serial(snap: &ProbeSnapshot, windows_serial: &str, chosen: &str) -> Result<String, String> {
    use crate::probe::serial_guard::normalize_serial;
    let c = normalize_serial(chosen);
    if c.is_empty() {
        return Err("Refused: no serial was chosen for this raw run.".into());
    }
    // The descriptor serial the gates compare (Windows: the storage descriptor; Linux: the sysfs serial), and on Linux the
    // sysfs controller attribute too. Either one names the drive.
    let sysfs = snap.sysfs_ctrl.as_ref().and_then(|s| match &s.serial {
        Attr::Value(v) => Some(v.clone()),
        Attr::Unknown(_) => None,
    });
    let descriptors: Vec<String> = std::iter::once(windows_serial.to_string()).chain(sysfs).collect();
    if descriptors.iter().any(|d| !normalize_serial(d).is_empty() && normalize_serial(d) == c) {
        return Ok(windows_serial.to_string());
    }
    let identify = snap.identify.as_ref().map(|i| i.serial.clone()).unwrap_or_default();
    if !identify.trim().is_empty() && c == normalize_serial(&identify) {
        return Ok(windows_serial.to_string());
    }
    let descriptor_text = descriptors.iter().map(|d| format!("{:?}", d.trim())).collect::<Vec<_>>().join(" or ");
    Err(format!(
        "Refused: the chosen serial {chosen:?} matches neither the drive's descriptor serial {descriptor_text} nor its NVMe Identify serial {:?} read now.",
        identify.trim()
    ))
}

/// The refusal text when the probe reported lock blockers, one line each; `None` when it reported none.
pub fn blocker_refusal(snap: &ProbeSnapshot, label: &str) -> Option<String> {
    if snap.blockers.is_empty() {
        return None;
    }
    Some(format!("Refused: {label} is held open; the probe reports these blockers:\n{}", snap.blockers.join("\n")))
}

#[cfg(windows)]
fn take_windows(snap: &mut ProbeSnapshot, letter: char, purpose: Purpose) -> Result<(), String> {
    let refused = letter_refusal(letter, super::sysvol::system_drive_letter(), &super::sysvol::volume_id_of, super::sysvol::system_volume_id().as_deref());
    let in_use = refused.is_some();
    if let Some(why) = purpose.refusal(refused) {
        return Err(why);
    }
    snap.os = "windows".into();
    let disk = win::disk_number_for_letter(letter)?;
    snap.disk_number = Some(disk);
    assemble(snap, crate::drive_query::nsid_of(disk), &mut |op| win::query(disk, op));
    // A file run's target is its volume: holders are recorded here, and only a holder of the test file refuses the run.
    // Half the programs of the PC hold the system drive open, and no run starts there: no list of holders.
    if !in_use {
        match holders_win::holders_on(&[format!("{letter}:")]) {
            Ok(h) => set_holders(snap, h),
            Err(e) => set_scan_failed(snap, e),
        }
    }
    // M1.2 / M1.4, read-only: the BitLocker state of the letter (manage-bde -status), the USB bridge from the PnP walk,
    // and the TRIM facts (StorageDeviceTrimProperty plus the Identify bits).
    // TCG Level 0 Discovery (read only): the drive's own self-encryption, named with its class and locking state.
    let tcg = read_tcg(snap, &mut |op| win::query(disk, op));
    match enc::read_bitlocker(letter) {
        Ok(b) => snap.encryption = Some(enc::verdict_label(&enc::verdict_with_tcg(Some(&b), None, &tcg))),
        Err(e) => {
            snap.encryption = Some(enc::verdict_label(&enc::verdict_with_tcg(None, None, &tcg)));
            snap.errors.insert("encryption_audit".into(), e);
        }
    }
    if let Some((vid, pid)) = usb_vid_pid_of_disk(disk) {
        snap.usb_bridge = Some(usb_bridge::label(vid, pid));
    }
    let os_trim = match win::trim_enabled(disk) {
        Ok(t) => Some(t),
        Err(e) => {
            snap.errors.insert("trim_caps".into(), e);
            None
        }
    };
    let (identify, namespace) = (snap.identify.clone(), snap.namespace.clone());
    snap.trim = Some(trim_report(os_trim, identify.as_ref(), namespace.as_ref(), None, None, None));
    Ok(())
}

/// The USB VID:PID of a Windows disk from the GUI disk identity (PnP walk, `probe::usb_bridge`). The CLI build has no
/// GUI disk module, so there the bridge is simply not read.
#[cfg(all(windows, feature = "gui"))]
fn usb_vid_pid_of_disk(disk: u32) -> Option<(u16, u16)> {
    crate::disk::identify().into_iter().find(|d| d.n == disk).and_then(|d| d.usb_vid_pid)
}

#[cfg(all(windows, not(feature = "gui")))]
fn usb_vid_pid_of_disk(_disk: u32) -> Option<(u16, u16)> {
    None
}

#[cfg(not(windows))]
fn take_windows(_snap: &mut ProbeSnapshot, letter: char, _purpose: Purpose) -> Result<(), String> {
    Err(format!("{letter}: can only be probed on Windows"))
}

#[cfg(unix)]
fn take_linux(snap: &mut ProbeSnapshot, ctrl: &str, ns_name: Option<String>, nsid: Option<u32>, purpose: Purpose) -> Result<(), String> {
    if let Some(why) = purpose.refusal(refuse_system_drive(ctrl, ns_name.as_deref()).err()) {
        return Err(why);
    }
    snap.os = "linux".into();
    snap.controller = Some(ctrl.to_string());
    snap.namespace_name = ns_name.clone();
    let root = std::path::Path::new("/sys");
    snap.sysfs_ctrl = Some(crate::probe::linux_sysfs_nvme::read_ctrl(root, ctrl));
    if let Some(ns) = &ns_name {
        snap.sysfs_queue = Some(crate::probe::linux_sysfs_nvme::read_queue(root, ns));
    }
    let ctrl_name = ctrl.to_string();
    assemble(snap, nsid, &mut |op| linux_read(&ctrl_name, op));
    // TCG Level 0 Discovery (read only), used by the dm-crypt verdict below.
    let tcg = read_tcg(snap, &mut |op| linux_read(&ctrl_name, op));
    // M1.2 / M1.3 / M1.4, read-only: sysfs and mountinfo text, plus `systemctl is-enabled` for the host fstrim timer.
    // Nothing here opens the block device.
    match ns_name.as_deref() {
        Some(ns) => {
            snap.encryption = Some(enc::verdict_label(&enc::linux_crypt_verdict(root, ns, &tcg)));
            snap.usb_bridge = usb_bridge::bridge_from_sysfs(root, ns).map(|(_, vid, pid)| usb_bridge::label(vid, pid));
            let mounts = std::fs::read_to_string("/proc/self/mountinfo").ok();
            let mount_discard = mounts.as_deref().and_then(|m| trim_caps::mount_discard_for_device(m, ns));
            let queue = snap.sysfs_queue.clone();
            let granularity = queue.as_ref().and_then(|q| match q.discard_granularity {
                crate::probe::linux_sysfs_nvme::Attr::Value(g) => Some(g),
                _ => None,
            });
            let os_trim = queue.as_ref().and_then(crate::probe::linux_sysfs_nvme::discard_supported);
            let (identify, namespace) = (snap.identify.clone(), snap.namespace.clone());
            snap.trim = Some(trim_report(os_trim, identify.as_ref(), namespace.as_ref(), granularity, mount_discard, linux_fstrim_timer()));
        }
        None => {
            let why = "not read: the target names no namespace, so no block device is known".to_string();
            snap.errors.insert("encryption_audit".into(), why.clone());
            snap.errors.insert("trim_caps".into(), why);
        }
    }
    Ok(())
}

/// `systemctl is-enabled fstrim.timer` (host configuration, read-only). None when systemctl cannot be run.
#[cfg(unix)]
fn linux_fstrim_timer() -> Option<bool> {
    let out = std::process::Command::new("systemctl").args(["is-enabled", "fstrim.timer"]).output().ok()?;
    trim_caps::parse_fstrim_timer(&String::from_utf8_lossy(&out.stdout))
}

#[cfg(not(unix))]
fn take_linux(_snap: &mut ProbeSnapshot, ctrl: &str, _ns: Option<String>, _nsid: Option<u32>, _purpose: Purpose) -> Result<(), String> {
    Err(format!("{ctrl}: can only be probed on Linux"))
}

/// Refuses a Linux NVMe drive that backs `/` or `/boot*` (read from /proc/mounts).
#[cfg(unix)]
fn refuse_system_drive(ctrl: &str, ns_name: Option<&str>) -> Result<(), String> {
    let prefix = match ns_name {
        Some(n) => n.to_string(),
        None => format!("{ctrl}n"),
    };
    let mounts = std::fs::read_to_string("/proc/mounts").map_err(|e| format!("cannot read /proc/mounts to check for the system drive: {e}"))?;
    for line in mounts.lines() {
        let mut f = line.split_whitespace();
        let (Some(src), Some(mnt)) = (f.next(), f.next()) else { continue };
        let Some(base) = src.strip_prefix("/dev/") else { continue };
        if base.starts_with(&prefix) && (mnt == "/" || mnt.starts_with("/boot")) {
            return Err(format!("{src} holds {mnt}: the system drive is never probed"));
        }
    }
    Ok(())
}

#[cfg(unix)]
fn linux_read(ctrl: &str, op: ReadOp) -> Result<(u32, Vec<u8>), String> {
    use crate::bench::profile_guard::{nvme_admin_read, nvme_admin_read_dw0};
    match op {
        ReadOp::Identify { cns, nsid } => nvme_admin_read(ctrl, 0x06, nsid, cns, 0, 4096).map(|d| (0, d)),
        ReadOp::Log02 => nvme_admin_read(ctrl, 0x02, 0xFFFF_FFFF, crate::bench::telemetry::get_log_cdw10(0x02, 512, true), 0, 512).map(|d| (0, d)),
        // Get Features (opcode 0Ah), Current select: CDW10 is the feature ID. The kernel returns completion dword 0 in the
        // passthrough `result` field, so the feature value comes back with the data buffer.
        ReadOp::Feature { fid, len } => {
            nvme_admin_read_dw0(ctrl, 0x0A, 0, fid, 0, len).map_err(|e| format!("Get Features {fid:#04x}: {e}"))
        }
        // Security Receive (opcode 82h): CDW10 SECP and SP Specific, CDW11 the allocation length. Controller-scoped, so NSID 0.
        ReadOp::SecurityRecv { protocol, spsp, len } => {
            nvme_admin_read(ctrl, 0x82, 0, tcg_level0::nvme_security_receive_cdw10(protocol, spsp), len as u32, len).map(|d| (0, d))
        }
    }
}

/// The physical disk holding the Windows system volume (%SystemDrive%), or None when it cannot be told.
pub fn system_disk_number() -> Option<u32> {
    #[cfg(windows)]
    {
        let sys = std::env::var("SystemDrive").ok()?;
        let letter = sys.chars().next()?.to_ascii_uppercase();
        win::disk_number_for_letter(letter).ok()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

#[cfg(windows)]
mod win {
    use super::ReadOp;
    use crate::disk_identity::{ioctl, open_dev, single_extent_disk, IOCTL_STORAGE_QUERY_PROPERTY, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS};
    use windows::Win32::Foundation::CloseHandle;

    pub fn disk_number_for_letter(letter: char) -> Result<u32, String> {
        let path = format!("\\\\.\\{letter}:");
        let vol = open_dev(&path, 0).ok_or_else(|| format!("cannot open {path} (no access)"))?;
        let mut ext = vec![0u8; 512];
        let got = ioctl(vol, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, &[], &mut ext);
        // SAFETY: `vol` was opened above and is not used after this.
        unsafe {
            let _ = CloseHandle(vol);
        }
        got.and_then(|g| single_extent_disk(&ext, g)).ok_or_else(|| format!("{letter}: is not on exactly one physical disk"))
    }

    /// StorageDeviceTrimProperty (id 8): the DEVICE_TRIM_DESCRIPTOR `TrimEnabled` flag, read-only (no access rights on the
    /// handle). The query header is STORAGE_PROPERTY_QUERY: PropertyId (u32), QueryType (u32, 0 = standard), and one
    /// AdditionalParameters byte, padded to 12 bytes.
    pub fn trim_enabled(disk: u32) -> Result<bool, String> {
        let path = format!("\\\\.\\PhysicalDrive{disk}");
        let h = open_dev(&path, 0).ok_or_else(|| format!("cannot open {path} (no access)"))?;
        let mut q = [0u8; 12];
        q[0..4].copy_from_slice(&8u32.to_le_bytes());
        let mut out = [0u8; 12];
        let got = ioctl(h, IOCTL_STORAGE_QUERY_PROPERTY, &q, &mut out);
        // SAFETY: `h` was opened above and is not used after this.
        unsafe {
            let _ = CloseHandle(h);
        }
        got.ok_or_else(|| format!("StorageDeviceTrimProperty on {path} returned no data"))?;
        crate::probe::trim_caps::parse_trim_property(&out).ok_or_else(|| format!("StorageDeviceTrimProperty on {path}: reply too short"))
    }

    /// One SECURITY PROTOCOL IN read: SCSI A2h through IOCTL_SCSI_PASS_THROUGH_DIRECT, which StorNVMe translates to NVMe
    /// Security Receive. Data in only; nothing is written. Two things differ from the other reads here: the CTL_CODE's
    /// access bits demand a handle open for read AND write (so this open is read-write at the handle level, although no
    /// write is sent), and the open needs administrator rights.
    pub fn security_receive(disk: u32, protocol: u8, spsp: u16, len: usize) -> Result<(u32, Vec<u8>), String> {
        use crate::bench::nvme_passthrough::{ScsiPassThroughDirect, SptdWithSense, IOCTL_SCSI_PASS_THROUGH_DIRECT, SCSI_IOCTL_DATA_IN, SENSE_LEN};
        use crate::probe::tcg_level0::security_in_cdb;
        const GENERIC_READ: u32 = 0x8000_0000;
        const GENERIC_WRITE: u32 = 0x4000_0000;
        let path = format!("\\\\.\\PhysicalDrive{disk}");
        let h = open_dev(&path, GENERIC_READ | GENERIC_WRITE)
            .ok_or_else(|| format!("cannot open {path} read-write for a SCSI pass-through (it needs administrator rights)"))?;
        let mut data = vec![0u8; len];
        let mut p = SptdWithSense::zeroed();
        p.sptd.length = core::mem::size_of::<ScsiPassThroughDirect>() as u16;
        p.sptd.cdb_length = 12;
        p.sptd.sense_info_length = SENSE_LEN as u8;
        p.sptd.data_in = SCSI_IOCTL_DATA_IN;
        p.sptd.data_transfer_length = len as u32;
        p.sptd.time_out_value = 10;
        p.sptd.data_buffer = data.as_mut_ptr().cast();
        p.sptd.sense_info_offset = core::mem::size_of::<ScsiPassThroughDirect>() as u32;
        p.sptd.cdb[..12].copy_from_slice(&security_in_cdb(protocol, spsp, len as u32));
        // SAFETY: SptdWithSense is repr(C) plain data. The byte view covers exactly that struct and lives until the call returns.
        let input = unsafe { std::slice::from_raw_parts((&p as *const SptdWithSense).cast::<u8>(), core::mem::size_of::<SptdWithSense>()) }.to_vec();
        let mut out = vec![0u8; input.len()];
        let got = crate::drive_query::usb_paced(disk, || ioctl(h, IOCTL_SCSI_PASS_THROUGH_DIRECT, &input, &mut out));
        // SAFETY: `h` was opened above and is not used after this.
        unsafe {
            let _ = CloseHandle(h);
        }
        got.ok_or_else(|| format!("SECURITY PROTOCOL IN {protocol:02X}h on {path} returned no data"))?;
        // ScsiPassThroughDirect: Length u16 at 0, ScsiStatus u8 at 2.
        if out[2] != 0 {
            return Err(format!("SECURITY PROTOCOL IN {protocol:02X}h on {path}: SCSI status {:#04X}", out[2]));
        }
        Ok((0, data))
    }

    /// One storage-protocol NVMe query, read-only (no access rights on the handle). The reply is
    /// STORAGE_PROTOCOL_DATA_DESCRIPTOR; FixedProtocolReturnData (completion dword 0) sits 24 bytes into the specific data.
    pub fn query(disk: u32, op: ReadOp) -> Result<(u32, Vec<u8>), String> {
        use drive_routes::Command;
        // The drive's own pages and settings come over the route found for it. Intel's RST driver reports success for
        // Windows' query, with the namespace page for the controller and 0 for every setting.
        let (command, min) = match op {
            ReadOp::Identify { cns: 1, .. } => (Command::IdentifyController, 4096),
            ReadOp::Identify { cns: 0, nsid } => (Command::IdentifyNamespace { nsid }, 4096),
            ReadOp::Log02 => (Command::Log { id: 2, length: 512 }, 512),
            ReadOp::Feature { fid, len } => (Command::Feature { id: fid as u8, select: 0, length: len }, len),
            ReadOp::Identify { cns, .. } if !crate::drive_query::plain_query_works(disk) => {
                return Err(format!("Identify CNS {cns:02X}h is not asked for: this storage driver does not pass Windows' own query to the drive"));
            }
            other => return windows_query(disk, other),
        };
        let (dw0, data) = crate::drive_query::read(disk, command)?;
        if data.len() < min {
            return Err(format!("reply of {} bytes, need {min}", data.len()));
        }
        Ok((dw0, data))
    }

    /// Windows' own query for the disk, sent as it is.
    fn windows_query(disk: u32, op: ReadOp) -> Result<(u32, Vec<u8>), String> {
        let (data_type, value, subvalue, lsi, len, min_len) = match op {
            ReadOp::Identify { cns, nsid } => (1u32, cns, nsid, 0u32, 4096usize, if cns == 1 { 100 } else { 4 }),
            ReadOp::Log02 => (2, 2, 0, 0, 512, 232),
            // The request always carries at least 4 bytes; `len` is what the reply must hold (0 for PM, which returns none).
            ReadOp::Feature { fid, len } => (3, fid, 0, 0, len.max(4), len),
            ReadOp::SecurityRecv { protocol, spsp, len } => return security_receive(disk, protocol, spsp, len),
        };
        let path = format!("\\\\.\\PhysicalDrive{disk}");
        let h = open_dev(&path, 0).ok_or_else(|| format!("cannot open {path} (no access)"))?;
        let spd = 40usize;
        let mut q = vec![0u8; 8 + spd + len];
        q[0..4].copy_from_slice(&50u32.to_le_bytes()); // StorageDeviceProtocolSpecificProperty
        let w = |q: &mut Vec<u8>, at: usize, v: u32| q[8 + at..8 + at + 4].copy_from_slice(&v.to_le_bytes());
        w(&mut q, 0, 3); // ProtocolTypeNvme
        w(&mut q, 4, data_type);
        w(&mut q, 8, value);
        w(&mut q, 12, subvalue);
        w(&mut q, 16, spd as u32);
        w(&mut q, 20, len as u32);
        w(&mut q, 32, lsi);
        // ProtocolDataRequestSubValue4 bit 0 RetainAsynEvent on a Get Log Page: the read clears no asynchronous event, so
        // the probe changes no drive state (same as win_smart.rs and drive_thermal.rs).
        if data_type == 2 {
            w(&mut q, 36, 1);
        }
        let mut out = vec![0u8; q.len()];
        let got = crate::drive_query::usb_paced(disk, || ioctl(h, IOCTL_STORAGE_QUERY_PROPERTY, &q, &mut out));
        // SAFETY: `h` was opened above and is not used after this.
        unsafe {
            let _ = CloseHandle(h);
        }
        got.ok_or_else(|| format!("query {data_type}/{value:#x} on {path} returned no data"))?;
        let dw0 = crate::disk_identity::rd_u32(&out, 8 + 24);
        let off = crate::disk_identity::rd_u32(&out, 8 + 16) as usize;
        let dlen = crate::disk_identity::rd_u32(&out, 8 + 20) as usize;
        let base = 8 + off;
        if dlen < min_len || base + min_len > out.len() {
            return Err(format!("query {data_type}/{value:#x} on {path}: reply of {dlen} bytes, need {min_len}"));
        }
        Ok((dw0, out[base..(base + dlen).min(out.len())].to_vec()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_probe_refuses_the_working_drive_the_system_drive_and_any_letter_on_the_system_volume() {
        const SYS: &str = r"\\?\Volume{aaaa}\";
        const OTHER: &str = r"\\?\Volume{bbbb}\";
        // Fake volume lookup: E: and G: are their own volumes, M: is a mount point onto the system volume, R: cannot be named.
        let lookup = |p: &std::path::Path| match p.to_string_lossy().chars().next().map(|c| c.to_ascii_uppercase()) {
            Some('C' | 'M') => Some(SYS.to_string()),
            Some('R') => None,
            _ => Some(OTHER.to_string()),
        };
        assert!(letter_refusal('G', 'C', &lookup, Some(SYS)).is_none(), "a data drive is probed");
        assert!(letter_refusal('g', 'C', &lookup, Some(SYS)).is_none(), "the letter case does not matter");
        assert!(letter_refusal('E', 'C', &lookup, Some(SYS)).is_some_and(|m| m.contains("working drive")));
        assert!(letter_refusal('C', 'C', &lookup, Some(SYS)).is_some_and(|m| m.contains("working drive")));
        assert!(letter_refusal('M', 'C', &lookup, Some(SYS)).is_some_and(|m| m.contains("system volume")), "a mount point onto the system volume");
        assert!(letter_refusal('R', 'C', &lookup, Some(SYS)).is_some_and(|m| m.contains("cannot tell")), "fail closed on an unnamed volume");
        assert!(letter_refusal('G', 'C', &lookup, None).is_some_and(|m| m.contains("cannot tell")), "fail closed on an unnamed system volume");
    }

    /// An inherited SystemDrive=Z: moves no probe refusal: the letters come from the OS, so Z: is probed like any data drive
    /// and the real system drive is still refused. (The variable is set and restored inside the test.)
    #[test]
    fn an_inherited_system_drive_variable_moves_no_probe_refusal() {
        const SYS: &str = r"\\?\Volume{aaaa}\";
        let lookup = |p: &std::path::Path| Some(if p.to_string_lossy().to_ascii_uppercase().starts_with('C') { SYS.to_string() } else { format!("{p:?}") });
        let (letter, z, c) = super::super::sysvol::with_inherited_system_drive("Z:", || {
            (super::super::sysvol::system_drive_letter(), letter_refusal('Z', super::super::sysvol::system_drive_letter(), &lookup, Some(SYS)), letter_refusal('C', super::super::sysvol::system_drive_letter(), &lookup, Some(SYS)))
        });
        assert_ne!(letter, 'Z', "the inherited letter is not taken as the system drive");
        assert!(z.is_none(), "Z: is an ordinary data drive here: {z:?}");
        assert!(c.is_some(), "the real system drive stays refused");
    }

    #[test]
    fn parses_drive_letters_and_nvme_names() {
        assert_eq!(parse_target("G:").unwrap(), Target::WindowsLetter('G'));
        assert_eq!(parse_target("g:\\").unwrap(), Target::WindowsLetter('G'));
        assert_eq!(parse_target("/dev/nvme1n1").unwrap(), Target::LinuxNvme { ctrl: "nvme1".into(), ns_name: Some("nvme1n1".into()), nsid: Some(1) });
        assert_eq!(parse_target("nvme1").unwrap(), Target::LinuxNvme { ctrl: "nvme1".into(), ns_name: None, nsid: None });
        assert!(parse_target("sda").is_err());
        assert!(parse_target("nvmeXn1").is_err());
        assert!(parse_target("nvme1nx").is_err());
    }

    #[test]
    fn the_drive_page_shows_the_system_drive_and_a_run_still_refuses_it() {
        let why = || Some("C: is a working drive; the probe never reads it".to_string());
        assert_eq!(Purpose::Run.refusal(why()), why());
        assert_eq!(Purpose::View.refusal(why()), None);
        assert_eq!(Purpose::Run.refusal(None), None);
        if cfg!(windows) {
            let system = super::super::sysvol::system_drive_letter();
            assert!(take_snapshot(&format!("{system}:")).is_err(), "a run's snapshot of the system drive is refused");
        }
    }

    #[test]
    fn a_failed_read_is_kept_as_text_and_the_others_still_fill() {
        let mut snap = ProbeSnapshot::default();
        assemble(&mut snap, Some(1), &mut |op| match op {
            ReadOp::Log02 => Err("smart query refused".to_string()),
            _ => Err("nothing".to_string()),
        });
        assert_eq!(snap.errors.get("smart_log").map(String::as_str), Some("smart query refused"));
        assert!(snap.smart.is_none());
        assert!(snap.errors.contains_key("identify_controller"));
    }

    /// A zeroed Identify Controller buffer with the bytes the gates and the TRIM report read set by the caller.
    fn identify_with(vwc: u8, apsta: u8, oncs: u16) -> Vec<u8> {
        let mut id = vec![0u8; 4096];
        id[525] = vwc;
        id[265] = apsta;
        id[520..522].copy_from_slice(&oncs.to_le_bytes());
        id
    }

    #[test]
    fn volatile_write_cache_is_read_and_apst_is_not_when_identify_says_so() {
        let mut sent: Vec<u32> = Vec::new();
        let mut snap = ProbeSnapshot::default();
        assemble(&mut snap, Some(1), &mut |op| match op {
            ReadOp::Identify { cns: 1, .. } => Ok((0, identify_with(1, 0, 0))),
            ReadOp::Feature { fid, .. } => {
                sent.push(fid);
                Ok((1, Vec::new())) // completion dword 0 bit 0 set: the cache is enabled
            }
            _ => Err("not under test".to_string()),
        });
        assert_eq!(snap.volatile_write_cache, Some(true), "VWC bit 0 is set, so Get Features 06h is read");
        assert!(sent.contains(&0x06) && sent.contains(&0x02), "06h and 02h are sent: {sent:02X?}");
        assert!(!sent.contains(&0x0C), "APSTA bit 0 is clear, so 0Ch is never sent: {sent:02X?}");
        assert!(snap.errors.get("apst").is_some_and(|e| e.starts_with("not read:")), "the skipped APST says why");
    }

    #[test]
    fn no_feature_is_queried_without_identify_support_bits() {
        // VWC bit clear and no Identify at all: neither 06h nor 0Ch may reach the drive.
        for identify in [Some(identify_with(0, 1, 0)), None] {
            let mut sent: Vec<u32> = Vec::new();
            let mut snap = ProbeSnapshot::default();
            assemble(&mut snap, Some(1), &mut |op| match op {
                ReadOp::Identify { cns: 1, .. } => identify.clone().ok_or_else(|| "identify refused".to_string()).map(|d| (0, d)),
                ReadOp::Feature { fid, .. } => {
                    sent.push(fid);
                    Ok((0, Vec::new()))
                }
                _ => Err("not under test".to_string()),
            });
            assert!(!sent.contains(&0x06), "VWC bit clear or unknown: 06h not sent ({identify:?})");
            assert!(snap.errors.get("volatile_write_cache").is_some_and(|e| e.starts_with("not read:")));
            if identify.is_none() {
                assert!(!sent.contains(&0x0C), "no Identify, so APST is not sent");
                assert!(snap.errors.get("apst").is_some_and(|e| e.contains("Identify Controller was not read")));
            }
        }
    }

    #[test]
    fn trim_report_names_the_refusal_and_the_ready_note_from_its_facts() {
        let id = identify::parse_identify_controller(&identify_with(0, 0, 0x04)).unwrap();
        let ns = identify::parse_identify_namespace(&vec![0u8; 4096]);
        // ONCS bit 2 set and the OS says TRIM is on: ready, with the DLFEAT note (not reported here, so the note says so).
        let ready = trim_report(Some(true), Some(&id), ns.as_ref(), Some(512), Some(true), Some(true));
        assert!(ready.verdict.starts_with("ready:"), "{}", ready.verdict);
        assert_eq!(ready.oncs_dsm, Some(true));
        assert_eq!(ready.discard_granularity, Some(512));
        // The OS reports TRIM disabled: a refusal, whatever the controller says.
        let refused = trim_report(Some(false), Some(&id), ns.as_ref(), None, None, None);
        assert!(refused.verdict.starts_with("refuse:"), "{}", refused.verdict);
        // Neither the OS nor the controller said anything: unknown, never ready.
        let unknown = trim_report(None, None, None, None, None, None);
        assert!(unknown.verdict.starts_with("unknown:"), "{}", unknown.verdict);
    }

    #[test]
    fn a_bare_disk_argument_is_checked_before_any_read() {
        // Refused before any I/O: a Linux controller with no namespace, and a non-number on Windows.
        if cfg!(unix) {
            assert!(take_disk_arg("nvme0").is_err());
            assert!(take_disk_arg("/dev/sda").is_err());
        }
        if cfg!(windows) {
            assert!(take_disk_arg("E18").is_err());
        }
    }

    #[test]
    fn an_empty_snapshot_serialises_to_almost_nothing() {
        let s = serde_json::to_value(ProbeSnapshot::default()).unwrap();
        assert_eq!(s, serde_json::json!({}));
    }
}

#[cfg(test)]
mod guard_tests {
    use super::*;

    /// Identify Controller bytes that make the feature gates open for APST (APSTA bit 0) and HMB (HMPRE nonzero).
    fn identify_for_features() -> Vec<u8> {
        let mut id = vec![0u8; 4096];
        id[265] = 1;
        id[272..276].copy_from_slice(&0x800u32.to_le_bytes());
        id
    }

    const G_JSON: &str = include_str!("../../../scripts/checks/fixtures/probe/sample-win-probe.json");
    const LINUX_JSON: &str = include_str!("../../../scripts/checks/fixtures/probe/sample-linux-probe.json");
    /// G: as Windows reports it (storage descriptor serial) and as NVMe Identify reports it (the fixture's identify serial).
    const G_WINDOWS: &str = "FIXTURE-RAW-SERIAL-01.";
    const G_IDENTIFY: &str = "FIXTURE-SERIAL-01";

    fn g() -> ProbeSnapshot {
        serde_json::from_str(G_JSON).expect("g-probe fixture loads into ProbeSnapshot")
    }

    #[test]
    fn both_fixtures_load_and_keep_their_serials() {
        let g = g();
        assert_eq!(g.identify.as_ref().map(|i| i.serial.as_str()), Some(G_IDENTIFY));
        assert!(g.smart.is_some());
        let linuxhost: ProbeSnapshot = serde_json::from_str(LINUX_JSON).expect("linuxhost fixture loads");
        assert_eq!(linuxhost.controller.as_deref(), Some("nvme0"));
        assert_eq!(linuxhost.identify.as_ref().map(|i| i.serial.trim()), Some("FIXTURE-SERIAL-02"));
    }

    #[test]
    fn a_fixture_snapshot_round_trips_through_json() {
        let g = g();
        let back: ProbeSnapshot = serde_json::from_str(&serde_json::to_string(&g).unwrap()).unwrap();
        assert_eq!(back, g);
    }

    #[test]
    fn a_run_saved_before_the_probe_fields_loads_with_none() {
        let old: crate::bench::result::BenchRun = serde_json::from_str(r#"{"label":"old","drive":"G:","format_version":1}"#).unwrap();
        assert!(old.probe_start.is_none() && old.probe_end.is_none());
        let fresh = crate::bench::result::BenchRun::default();
        let v = serde_json::to_value(&fresh).unwrap();
        assert!(v.get("probe_start").is_none() && v.get("probe_end").is_none(), "a default run gains no keys");
    }

    #[test]
    fn chosen_serial_is_accepted_in_either_form() {
        let g = g();
        assert_eq!(resolve_chosen_serial(&g, G_WINDOWS, G_WINDOWS).unwrap(), G_WINDOWS);
        assert_eq!(resolve_chosen_serial(&g, G_WINDOWS, G_IDENTIFY).unwrap(), G_WINDOWS, "Identify form resolves to the Windows serial the gates compare");
        // Case, separators and the trailing dot do not matter.
        assert!(resolve_chosen_serial(&g, G_WINDOWS, "fixture_raw-serial-01").is_ok());
    }

    #[test]
    fn a_third_serial_is_refused_with_both_serials_named() {
        let g = g();
        let err = resolve_chosen_serial(&g, G_WINDOWS, "FIXTURE-SERIAL-02").unwrap_err();
        assert!(err.contains(G_WINDOWS) && err.contains(G_IDENTIFY), "{err}");
        assert!(resolve_chosen_serial(&g, G_WINDOWS, "  ").is_err(), "an empty choice is refused");
    }

    #[test]
    fn a_missing_identify_cannot_match_an_identify_choice() {
        let mut g = g();
        g.identify = None;
        assert!(resolve_chosen_serial(&g, G_WINDOWS, G_IDENTIFY).is_err());
        assert!(resolve_chosen_serial(&g, G_WINDOWS, G_WINDOWS).is_ok());
    }

    #[test]
    fn reported_blockers_refuse_with_their_text_and_none_do_not() {
        let mut g = g();
        assert!(blocker_refusal(&g, "PhysicalDrive1").is_none());
        g.blockers = vec!["explorer.exe (pid 4120) holds G:\\".into(), "SearchIndexer.exe (pid 812) holds G:\\".into()];
        let text = blocker_refusal(&g, "PhysicalDrive1").expect("refused");
        assert!(text.starts_with("Refused:") && text.contains("explorer.exe (pid 4120)") && text.contains("SearchIndexer.exe"), "{text}");
    }

    fn holder(pid: u32, process: &str, path: &str) -> Holder {
        Holder { pid, process: process.into(), path: path.into() }
    }

    #[test]
    fn raw_run_refuses_on_any_holder_on_the_disk_and_names_each() {
        let mut s = ProbeSnapshot::default();
        set_holders(&mut s, Vec::new());
        assert!(blocker_refusal(&s, "PhysicalDrive1").is_none(), "no holder, no refusal");
        // Holders on two different volumes of the same disk: both refuse the raw run.
        let holders = vec![
            holder(4120, "explorer.exe", r"\Device\HarddiskVolume5\Users\a\notes.txt"),
            holder(812, "SearchIndexer.exe", r"\Device\HarddiskVolume6\System Volume\x.dat"),
        ];
        set_holders(&mut s, holders);
        let text = blocker_refusal(&s, "PhysicalDrive1").expect("refused");
        assert!(text.starts_with("Refused:"), "{text}");
        assert!(text.contains("explorer.exe (pid 4120) holds \\Device\\HarddiskVolume5\\Users\\a\\notes.txt"), "{text}");
        assert!(text.contains("SearchIndexer.exe (pid 812) holds \\Device\\HarddiskVolume6"), "{text}");
        assert!(!s.errors.contains_key("lock_blockers"), "a finished scan clears its error");
    }

    #[test]
    fn a_failed_scan_refuses_a_raw_run_with_its_reason() {
        let mut s = ProbeSnapshot::default();
        set_scan_failed(&mut s, "object addresses are hidden".into());
        let text = blocker_refusal(&s, "PhysicalDrive1").expect("a scan that did not run cannot clear the drive");
        assert!(text.contains("object addresses are hidden"), "{text}");
        assert!(s.holders.is_empty());
    }

    #[test]
    fn file_run_refuses_only_when_a_holder_has_the_test_file_open() {
        let test_file = r"\Device\HarddiskVolume5\MapIO\run-1\mapio-bench.tmp";
        // Another process holds a different file on the same volume: recorded in blockers, not a refusal.
        let other_files = vec![holder(4120, "explorer.exe", r"\Device\HarddiskVolume5\Users\a\notes.txt")];
        assert!(file_holder_refusal(&other_files, test_file).is_none(), "other open files on the volume do not refuse a file run");
        // The same file, in a different case and with forward slashes: it is the test file, so it refuses and names the holder.
        let holding = vec![holder(77, "bench-helper.exe", r"\device\harddiskvolume5\MapIO\RUN-1/mapio-bench.tmp")];
        let text = file_holder_refusal(&holding, test_file).expect("refused");
        assert!(text.starts_with("Refused:") && text.contains("bench-helper.exe (pid 77)"), "{text}");
        assert!(text.contains(r"\device\harddiskvolume5\MapIO\RUN-1/mapio-bench.tmp"), "the holder's path is named: {text}");
    }

    #[test]
    fn linux_chosen_serial_accepts_sysfs_or_identify_and_refuses_a_third() {
        let linuxhost: ProbeSnapshot = serde_json::from_str(LINUX_JSON).expect("linuxhost fixture loads");
        let sysfs = "FIXTURE-SERIAL-02";
        assert_eq!(resolve_chosen_serial(&linuxhost, sysfs, sysfs).unwrap(), sysfs, "the sysfs serial names the drive");
        assert_eq!(resolve_chosen_serial(&linuxhost, sysfs, "FIXTURE-SERIAL-02").unwrap(), sysfs, "the Identify serial names the same drive");
        let third = resolve_chosen_serial(&linuxhost, sysfs, "0000-0000-0000-0001").unwrap_err();
        assert!(third.contains(sysfs) && third.contains("FIXTURE-SERIAL-02"), "{third}");

        // When the two serials differ (sysfs and Identify read differently), both are accepted and a third still refuses.
        let mut split = linuxhost.clone();
        if let Some(c) = split.sysfs_ctrl.as_mut() {
            c.serial = Attr::Value("SYSFS-SERIAL-0001".into());
        }
        assert_eq!(resolve_chosen_serial(&split, "SYSFS-SERIAL-0001", "SYSFS-SERIAL-0001").unwrap(), "SYSFS-SERIAL-0001");
        assert_eq!(resolve_chosen_serial(&split, "SYSFS-SERIAL-0001", "FIXTURE-SERIAL-02").unwrap(), "SYSFS-SERIAL-0001");
        let err = resolve_chosen_serial(&split, "SYSFS-SERIAL-0001", "NOT-THIS-DRIVE").unwrap_err();
        assert!(err.contains("SYSFS-SERIAL-0001") && err.contains("FIXTURE-SERIAL-02"), "{err}");
    }

    /// Fixed completion dword 0 and buffer bytes, one feature each: the record fields must come from these values.
    #[test]
    fn linux_feature_reads_decode_their_completion_dword0() {
        let mut snap = ProbeSnapshot::default();
        assemble(&mut snap, Some(1), &mut |op| match op {
            ReadOp::Identify { cns: 1, .. } => Ok((0, identify_for_features())),
            // PS 3 (bits 4:0), WH 2 (bits 7:5).
            ReadOp::Feature { fid: 0x02, .. } => Ok((0x03 | (0x02 << 5), Vec::new())),
            // APST enable set; entry 0 is ITPS 5 (bits 7:3) and ITPT 1234 ms (bits 31:8).
            ReadOp::Feature { fid: 0x0C, .. } => {
                let mut d = vec![0u8; 256];
                d[0..8].copy_from_slice(&((5u64 << 3) | (1234u64 << 8)).to_le_bytes());
                Ok((0x01, d))
            }
            // HMB: EHM set, MR clear; HSIZE 0x800 pages, HMDLA 0x1_1234_5000, 4 descriptors.
            ReadOp::Feature { fid: 0x0D, .. } => {
                let mut d = vec![0u8; 4096];
                d[0..4].copy_from_slice(&0x0800u32.to_le_bytes());
                d[4..8].copy_from_slice(&0x1234_5000u32.to_le_bytes());
                d[8..12].copy_from_slice(&1u32.to_le_bytes());
                d[12..16].copy_from_slice(&4u32.to_le_bytes());
                Ok((0x01, d))
            }
            _ => Err("not under test".to_string()),
        });
        assert_eq!(snap.power_mgmt, Some(features::PowerMgmt { ps: 3, wh: 2 }));
        let apst = snap.apst.as_ref().expect("APST decoded");
        assert!(apst.enabled);
        assert_eq!(apst.entries[0], features::ApstEntry { itps: 5, itpt_ms: 1234 });
        let hmb = snap.hmb.expect("HMB decoded");
        assert!(hmb.enabled && !hmb.mr);
        assert_eq!((hmb.hsize_pages, hmb.desc_list_addr, hmb.desc_count), (0x800, 0x1_1234_5000, 4));
        for k in ["power_mgmt", "apst", "hmb"] {
            assert!(!snap.errors.contains_key(k), "{k} must not be an error when dword 0 is returned: {:?}", snap.errors.get(k));
        }
    }

    /// A feature read that fails keeps its text, named by the feature, and leaves the field absent.
    #[test]
    fn a_failed_feature_read_names_the_feature_and_leaves_the_field_absent() {
        let mut snap = ProbeSnapshot::default();
        assemble(&mut snap, Some(1), &mut |op| match op {
            ReadOp::Identify { cns: 1, .. } => Ok((0, identify_for_features())),
            ReadOp::Feature { fid: 0x0C, .. } => Err("Get Features 0x0c: admin command 0x0A on /dev/nvme0 failed: Invalid Field".to_string()),
            _ => Err("not under test".to_string()),
        });
        assert!(snap.apst.is_none());
        assert!(snap.errors.get("apst").is_some_and(|e| e.contains("Get Features 0x0c")), "{:?}", snap.errors);
    }

    #[test]
    fn a_failed_read_is_kept_as_text_in_the_run_snapshot() {
        let s = run_snapshot(None, "not-a-drive:::");
        assert!(s.errors.contains_key("snapshot"), "{:?}", s.errors);
    }

    #[test]
    fn a_changed_current_power_state_is_a_reading_not_a_changed_setting() {
        // Current power state can change from PS4 to PS0 without a feature-setting change.
        let smart = smart_log::SmartLog {
            critical_warning: 0, composite_temp_k: 310, available_spare: 100, available_spare_threshold: 10, percentage_used: 1, endurance_group_critical_warning: 0,
            data_units_read: 10, data_units_written: 20, host_read_commands: 100, host_write_commands: 200, controller_busy_time: 1, power_cycles: 5,
            power_on_hours: 10, unsafe_shutdowns: 0, media_errors: 0, error_log_entries: 0, warning_temp_time_min: 0, critical_temp_time_min: 0,
            temp_sensors: [None; 8], tmt1_count: 0, tmt2_count: 0, tmt1_total_s: 0, tmt2_total_s: 0,
        };
        let b = ProbeSnapshot { smart: Some(smart), power_mgmt: Some(features::PowerMgmt { ps: 4, wh: 0 }), ..Default::default() };
        let mut a = ProbeSnapshot { smart: Some(smart), power_mgmt: Some(features::PowerMgmt { ps: 0, wh: 0 }), ..Default::default() };
        assert!(!diff_snapshots(&b, &a).warnings.iter().any(|w| w.contains("feature state")), "{:?}", diff_snapshots(&b, &a).warnings);
        a.power_mgmt = Some(features::PowerMgmt { ps: 0, wh: 2 });
        assert!(diff_snapshots(&b, &a).warnings.iter().any(|w| w.contains("feature state")));
    }

    #[test]
    fn diff_snapshots_flags_smart_regressions() {
        let mut b = ProbeSnapshot::default();
        let mut a = ProbeSnapshot::default();
        let base = smart_log::SmartLog {
            critical_warning: 0,
            composite_temp_k: 310,
            available_spare: 100,
            available_spare_threshold: 10,
            percentage_used: 1,
            endurance_group_critical_warning: 0,
            data_units_read: 10,
            data_units_written: 20,
            host_read_commands: 100,
            host_write_commands: 200,
            controller_busy_time: 1,
            power_cycles: 5,
            power_on_hours: 10,
            unsafe_shutdowns: 0,
            media_errors: 0,
            error_log_entries: 0,
            warning_temp_time_min: 0,
            critical_temp_time_min: 0,
            temp_sensors: [None; 8],
            tmt1_count: 0,
            tmt2_count: 0,
            tmt1_total_s: 0,
            tmt2_total_s: 0,
        };
        let mut after_log = base;
        after_log.media_errors = 2;
        after_log.data_units_written = 1020;
        b.smart = Some(base);
        a.smart = Some(after_log);
        let d = diff_snapshots(&b, &a);
        assert!(d.smart_available);
        assert_eq!(d.media_errors_delta, Some(2));
        assert_eq!(d.data_units_written_delta, Some(1000));
        assert!(!d.ok);
        assert!(d.warnings.iter().any(|w| w.contains("Media and Data Integrity Errors")));
    }

    #[test]
    fn diff_snapshots_reports_tmt_time_when_the_counts_stay_zero() {
        let mut b = ProbeSnapshot::default();
        let mut a = ProbeSnapshot::default();
        let base = smart_log::SmartLog { tmt1_total_s: 256, ..zero_smart_log() };
        let after = smart_log::SmartLog { tmt1_total_s: 472, ..zero_smart_log() };
        b.smart = Some(base);
        a.smart = Some(after);
        let d = diff_snapshots(&b, &a);
        assert_eq!(d.tmt1_delta, Some(0), "the transition count did not move");
        assert_eq!(d.tmt1_time_delta_s, Some(216));
        assert_eq!(d.tmt2_time_delta_s, Some(0));
        assert!(d.warnings.iter().any(|w| w == "The drive spent 216 s in thermal management (TMT1)"), "{:?}", d.warnings);
    }

    #[test]
    fn probe_diff_json_without_tmt_time_fields_still_loads() {
        let old = r#"{"smart_available":true,"critical_warning_before":0,"critical_warning_after":0,"tmt1_delta":2,"tmt2_delta":0,"ok":true,"warnings":[]}"#;
        let d: ProbeDiff = serde_json::from_str(old).expect("an old record without the time fields loads");
        assert_eq!(d.tmt1_delta, Some(2));
        assert_eq!((d.tmt1_time_delta_s, d.tmt2_time_delta_s), (None, None));
    }

    fn zero_smart_log() -> smart_log::SmartLog {
        smart_log::SmartLog {
            critical_warning: 0,
            composite_temp_k: 310,
            available_spare: 100,
            available_spare_threshold: 10,
            percentage_used: 1,
            endurance_group_critical_warning: 0,
            data_units_read: 10,
            data_units_written: 20,
            host_read_commands: 100,
            host_write_commands: 200,
            controller_busy_time: 1,
            power_cycles: 5,
            power_on_hours: 10,
            unsafe_shutdowns: 0,
            media_errors: 0,
            error_log_entries: 0,
            warning_temp_time_min: 0,
            critical_temp_time_min: 0,
            temp_sensors: [None; 8],
            tmt1_count: 0,
            tmt2_count: 0,
            tmt1_total_s: 0,
            tmt2_total_s: 0,
        }
    }
}

/// Live read-only run on the test drive. Not part of the normal run (it needs the hardware):
/// `PROBE_OUT=<file> cargo test --lib --release live_probe -- --ignored --nocapture`.
#[cfg(test)]
mod live {
    use super::*;

    #[test]
    #[ignore = "takes a live snapshot of PROBE_TARGET (a real drive) and writes it to PROBE_OUT; needs a real drive and the env vars"]
    fn live_probe() {
        let target = std::env::var("PROBE_TARGET").expect("set PROBE_TARGET (G: or nvme1n1)");
        let out = std::env::var("PROBE_OUT").expect("set PROBE_OUT");
        let snap = take_snapshot(&target).expect("snapshot");
        std::fs::write(&out, serde_json::to_string_pretty(&snap).unwrap()).expect("write");
    }
}

#[cfg(test)]
mod tcg_read_tests {
    use super::*;
    use crate::probe::tcg_level0::tests::opal2;

    fn list(protocols: &[u8]) -> Vec<u8> {
        let mut d = vec![0u8; 8];
        d[6..8].copy_from_slice(&(protocols.len() as u16).to_be_bytes());
        d.extend_from_slice(protocols);
        d
    }

    #[test]
    fn tcg_read_sends_only_security_receives_and_names_the_class() {
        let mut snap = ProbeSnapshot::default();
        let mut seen = Vec::new();
        let state = read_tcg(&mut snap, &mut |op| {
            let ReadOp::SecurityRecv { protocol, spsp, len } = op else {
                panic!("a TCG read sends only Security Receive");
            };
            seen.push((protocol, spsp, len));
            Ok((0, if protocol == 0 { list(&[0x00, 0x01]) } else { opal2() }))
        });
        assert_eq!(seen, vec![(0, 0, 2048), (1, 1, 2048)]);
        assert_eq!(
            enc::verdict_label(&enc::verdict_with_tcg(None, None, &state)),
            "hardware encryption: self-encrypting (Opal 2), locking enabled, unlocked"
        );
        assert!(snap.errors.is_empty());
    }

    #[test]
    fn a_failed_tcg_read_is_recorded_by_name() {
        let mut snap = ProbeSnapshot::default();
        let state = read_tcg(&mut snap, &mut |_| Err("CHECK CONDITION".to_string()));
        assert!(matches!(state, TcgState::NotRead(_)));
        assert!(snap.errors.get("tcg_level0").is_some_and(|e| e.contains("CHECK CONDITION")));
    }
}
