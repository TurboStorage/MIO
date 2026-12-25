//! Safety gates and the hardware seam of the drive profile.
//!
//! Everything that touches the real drive sits behind [`DriveAccess`]: who the target volume is (identity), the NVMe
//! health log 02h (temperature, Critical Warning, Media Errors, Percentage Used, Data Units Written) and the trim after
//! the file is deleted. The production implementation ([`RealDrive`]) is the only one the CLI and the app build; tests
//! use the fixture in `#[cfg(test)]`, so a test never reads a live drive's SMART or trims a real volume.
//!
//! Pure rules (path syntax, the system-disk rule, the log 02h parser, the wear ledger, the plan token, the sweep-root
//! registry) are plain functions with fixture tests.
#![allow(dead_code)]

use super::sys;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// One Data Units Written unit (NVMe log 02h): 1000 x 512 bytes.
pub const DUW_UNIT_BYTES: u64 = 512_000;
/// The health log must answer this many times in a row, or the link is treated as lost.
pub const MAX_HEALTH_MISSES: u32 = 3;

// ---------------------------------------------------------------- identity

/// Who the target volume really is, found from the volume, not from the typed text.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DriveIdent {
    /// The canonical folder the run uses.
    pub target: String,
    /// Volume root (`G:\` or the mount point).
    pub root: String,
    /// Windows volume GUID path, or `dev <major>:<minor>` on Linux.
    pub volume: String,
    pub letter: Option<String>,
    /// `PhysicalDrive1`, `nvme0n1`.
    pub disk: String,
    pub disk_number: Option<u32>,
    /// NVMe controller (`nvme0`), Linux.
    pub controller: Option<String>,
    pub model: String,
    pub serial: String,
    pub firmware: String,
    pub size_bytes: u64,
    /// The volume's disk holds the running system, a boot volume, a page file, or `/`, `/boot`, `/home`, `/var`, swap.
    pub on_system_disk: bool,
}

/// The one serial rule (`probe::serial_guard::normalize_serial`), kept under this name for the callers in this module.
pub fn normalize_serial(s: &str) -> String {
    crate::probe::serial_guard::normalize_serial(s)
}

/// The rules that protect any user's system, on an identity already resolved. A raw run (`raw`) overwrites the whole disk, so
/// it never takes a disk that holds the system, a boot volume or a page file. A file run writes only its own test file and
/// may use any drive, the system's included. Both need a drive that reports a serial (the typed-serial and plan-token
/// confirmations that follow are bound to it).
pub fn check_identity(id: &DriveIdent, raw: bool) -> Result<(), String> {
    if raw && id.on_system_disk {
        return Err(format!("Refused: {} ({} {}) holds the system, a boot volume or a page file; a raw run never writes there.", id.root, id.model, id.serial));
    }
    if normalize_serial(&id.serial).is_empty() {
        return Err("Refused: the drive reports no serial number, so the confirmation cannot be bound to it.".into());
    }
    Ok(())
}

/// `G:` (a drive letter alone, what the drive picker gives) means the drive's root `G:\`; everything else as typed.
pub fn normalize_target(target: &str, windows: bool) -> String {
    let t = target.trim();
    let b = t.as_bytes();
    if windows && b.len() == 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        return format!("{t}\\");
    }
    t.to_string()
}

/// Path syntax: absolute, no verbatim/device prefix, no UNC, no `..`. Pure (Windows rules when `windows`).
pub fn check_target_syntax(target: &str, windows: bool) -> Result<(), String> {
    let t = target.trim();
    if t.is_empty() {
        return Err("Refused: no target folder given.".into());
    }
    if windows {
        if t.starts_with("\\\\") || t.starts_with("//") {
            return Err(format!("Refused: \"{t}\" is a UNC, device or verbatim path; give a local folder such as G:\\mapio-tests."));
        }
        let b = t.as_bytes();
        if b.len() < 3 || !b[0].is_ascii_alphabetic() || b[1] != b':' || (b[2] != b'\\' && b[2] != b'/') {
            return Err(format!("Refused: \"{t}\" is not an absolute path with a drive letter (G:\\folder)."));
        }
        if t.split(['\\', '/']).any(|c| c == "..") {
            return Err(format!("Refused: \"{t}\" contains \"..\"."));
        }
    } else {
        if !t.starts_with('/') {
            return Err(format!("Refused: \"{t}\" is a relative path; give an absolute folder."));
        }
        if t.split('/').any(|c| c == "..") {
            return Err(format!("Refused: \"{t}\" contains \"..\"."));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- NVMe log page 02h

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Log02 {
    pub critical_warning: u8,
    /// Composite temperature in degrees C; None when the drive reports 0 K (not a reading).
    pub temp_c: Option<f64>,
    pub available_spare_pct: u8,
    pub percentage_used: u8,
    /// Data Units Written, a unit is 1000 x 512 bytes.
    pub data_units_written: u128,
    pub media_errors: u128,
    /// Warning Composite Temperature Time (minutes), bytes 192..196.
    pub wctt_min: Option<u32>,
    /// Critical Composite Temperature Time (minutes), bytes 196..200.
    pub cctt_min: Option<u32>,
    /// Thermal Management Temp 1 Transition Count, bytes 216..220.
    pub tmt1_count: Option<u32>,
    /// Thermal Management Temp 2 Transition Count, bytes 220..224.
    pub tmt2_count: Option<u32>,
    /// Thermal Management Temp 1 Total Time (seconds), bytes 224..228.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tmt1_s: Option<u32>,
    /// Thermal Management Temp 2 Total Time (seconds), bytes 228..232.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tmt2_s: Option<u32>,
}

impl Log02 {
    pub fn written_bytes(&self) -> u128 {
        self.data_units_written * 512_000
    }
}

fn le128(b: &[u8], at: usize) -> u128 {
    let mut v = [0u8; 16];
    v.copy_from_slice(&b[at..at + 16]);
    u128::from_le_bytes(v)
}

fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// NVMe base spec log page 02h (SMART / Health Information): byte 0 Critical Warning; 1-2 composite temperature
/// (Kelvin); 3 Available Spare; 5 Percentage Used; 48-63 Data Units Written; 160-175 Media and Data Integrity Errors;
/// 192-199 WCTT/CCTT; 216-227 TMT1/TMT2 transition counts.
pub fn parse_log02(b: &[u8]) -> Result<Log02, String> {
    if b.len() < 192 {
        return Err(format!("the health log is {} bytes, expected 512", b.len()));
    }
    let k = u16::from_le_bytes([b[1], b[2]]);
    let temp_c = (k > 0 && k < 600).then_some(k as f64 - 273.15);
    let (wctt_min, cctt_min, tmt1_count, tmt2_count, tmt1_s, tmt2_s) = if b.len() >= 232 {
        (Some(le32(b, 192)), Some(le32(b, 196)), Some(le32(b, 216)), Some(le32(b, 220)), Some(le32(b, 224)), Some(le32(b, 228)))
    } else {
        (None, None, None, None, None, None)
    };
    Ok(Log02 {
        critical_warning: b[0],
        temp_c,
        available_spare_pct: b[3],
        percentage_used: b[5],
        data_units_written: le128(b, 48),
        media_errors: le128(b, 160),
        wctt_min,
        cctt_min,
        tmt1_count,
        tmt2_count,
        tmt1_s,
        tmt2_s,
    })
}

// ---------------------------------------------------------------- NVMe endurance (Identify CTRATT, log page 09h)

/// What the drive says about its own endurance: Identify Controller CTRATT bit 4 (Endurance Groups) and, when set, the
/// Endurance Estimate of log page 09h.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Endurance {
    pub groups_supported: bool,
    /// Bytes the drive estimates it can take over its life (log 09h bytes 47:32, units of 10^9 bytes); None = 0 (not
    /// reported) or Endurance Groups unsupported.
    pub estimate_bytes: Option<u64>,
    pub detail: String,
}

/// CTRATT (Identify Controller bytes 99:96) bit 4: the controller supports Endurance Groups.
pub fn ctratt_endurance_groups(ctratt: u32) -> bool {
    ctratt & (1 << 4) != 0
}

/// Endurance Group Information (log page 09h, NVMe Base 2.4 Fig. 225): Endurance Estimate is bytes 47:32, in units of
/// 10^9 bytes; 0 means not reported.
pub fn parse_log09_estimate(b: &[u8]) -> Result<Option<u64>, String> {
    if b.len() < 48 {
        return Err(format!("the Endurance Group Information page is {} bytes, expected 512", b.len()));
    }
    let units = le128(b, 32);
    Ok(if units == 0 { None } else { Some(units.saturating_mul(1_000_000_000).min(u64::MAX as u128) as u64) })
}

/// The endurance facts from the raw Identify Controller data and, only when Endurance Groups are supported, log 09h.
pub fn endurance_from(identify: &[u8], read_log09: impl FnOnce() -> Result<Vec<u8>, String>) -> Result<Endurance, String> {
    if identify.len() < 100 {
        return Err(format!("the Identify Controller data is {} bytes, expected 4096", identify.len()));
    }
    let ctratt = u32::from_le_bytes([identify[96], identify[97], identify[98], identify[99]]);
    if !ctratt_endurance_groups(ctratt) {
        return Ok(Endurance { groups_supported: false, estimate_bytes: None, detail: "the controller does not support Endurance Groups (Identify CTRATT bit 4 is clear), so it reports no endurance estimate".into() });
    }
    let page = read_log09().map_err(|e| format!("the controller supports Endurance Groups but its Endurance Group Information (log 09h) could not be read: {e}"))?;
    let est = parse_log09_estimate(&page)?;
    let detail = match est {
        Some(b) => format!("log 09h Endurance Estimate {:.0} TB", b as f64 / 1e12),
        None => "log 09h reports an Endurance Estimate of 0 (not reported)".into(),
    };
    Ok(Endurance { groups_supported: true, estimate_bytes: est, detail })
}

// ---------------------------------------------------------------- the seam

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TrimOutcome {
    /// "retrim_volume", "fstrim" or "none".
    pub method: String,
    pub attempted: bool,
    pub ok: bool,
    pub detail: String,
    /// Linux: the sync before the trim did not finish within its bound, so the trim may miss freed space (RC-17).
    #[serde(default)]
    pub sync_unfinished: bool,
}

/// What the quiet gate found: the CPU/disk note and the collector acknowledgement text (`runner.rs` records the same).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QuietOutcome {
    pub note: String,
    pub collector_ack: String,
}

/// A health poll that finds another drive behind the same disk number or controller starts its message with this.
pub const IDENTITY_CHANGED: &str = "identity changed";

/// Everything the drive profile asks of the hardware.
pub trait DriveAccess: Send + Sync {
    /// Resolves the typed target to the volume, its disk and the disk's identity. Refuses nothing by itself; the policy
    /// (`check_identity`) decides.
    fn identify(&self, target: &str) -> Result<DriveIdent, String>;
    /// Resolves a raw whole-disk target (Windows) by serial: the typed-serial gate, the not-a-boot-disk and no-volumes
    /// gates, and the disk's NVMe Identify identity. Raw mode only; the default refuses.
    fn identify_raw(&self, _raw: &super::profile::RawTargetCfg) -> Result<DriveIdent, String> {
        Err("Refused: this build has no raw drive identity reader for a raw drive profile.".into())
    }
    /// NVMe log page 02h of the identified drive. Every poll first re-reads the controller's serial; a different one is an
    /// error that starts with [`IDENTITY_CHANGED`].
    fn read_log02(&self, id: &DriveIdent) -> Result<Log02, String>;
    /// The drive's own endurance estimate (Identify CTRATT and log page 09h).
    fn read_endurance(&self, id: &DriveIdent) -> Result<Endurance, String>;
    /// Whether the trim after the run can run here (elevation, the tool, a file system that takes it). A run does not
    /// start where it cannot.
    fn trim_ready(&self, id: &DriveIdent) -> Result<(), String>;
    /// Trim the freed space of the identified volume after the test file was deleted.
    fn retrim(&self, id: &DriveIdent) -> TrimOutcome;
    /// The approved volume still holds this open file (checked once before the first write).
    fn file_on_volume(&self, f: &std::fs::File, id: &DriveIdent) -> Result<(), String>;
    /// The CPU and disk quiet gate every benchmark passes before it writes, including the Linux collector's
    /// acknowledgement that it stopped tracing.
    fn quiet_gate(&self, id: &DriveIdent, stop: &std::sync::atomic::AtomicBool) -> Result<QuietOutcome, String>;
    /// Why the collector's guarantee no longer held during the run, if it did not.
    fn collector_interference(&self) -> Option<String>;
    /// The volume's `(total bytes, total free bytes)` in one reading: the fill level's basis (a test seam; the real drive
    /// reads the volume).
    fn volume_space(&self, target: &str) -> Option<(u64, u64)> {
        sys::volume_space(target)
    }
    /// The bytes programs can still write on the volume, for the plan and during a run (a test seam).
    fn available(&self, target: &str) -> Option<u64> {
        sys::free_bytes(target)
    }
}

pub struct RealDrive;

/// Why a Windows build without the gui feature refuses a drive profile: the Windows drive reader is built with gui only.
pub const NO_GUI_REFUSAL: &str = "Refused: the Windows drive profile needs the gui feature (the drive reader is built with it); this build cannot profile a drive.";

/// Without the gui feature a Windows drive profile refuses at its first step, with the reason, and opens nothing.
#[cfg(all(windows, not(feature = "gui")))]
impl DriveAccess for RealDrive {
    fn identify(&self, _target: &str) -> Result<DriveIdent, String> {
        Err(NO_GUI_REFUSAL.into())
    }
    fn read_log02(&self, _id: &DriveIdent) -> Result<Log02, String> {
        Err(NO_GUI_REFUSAL.into())
    }
    fn read_endurance(&self, _id: &DriveIdent) -> Result<Endurance, String> {
        Err(NO_GUI_REFUSAL.into())
    }
    fn trim_ready(&self, _id: &DriveIdent) -> Result<(), String> {
        Err(NO_GUI_REFUSAL.into())
    }
    fn retrim(&self, _id: &DriveIdent) -> TrimOutcome {
        TrimOutcome { method: "none".into(), attempted: false, ok: false, detail: NO_GUI_REFUSAL.into(), sync_unfinished: false }
    }
    fn file_on_volume(&self, _f: &std::fs::File, _id: &DriveIdent) -> Result<(), String> {
        Err(NO_GUI_REFUSAL.into())
    }
    fn quiet_gate(&self, _id: &DriveIdent, _stop: &std::sync::atomic::AtomicBool) -> Result<QuietOutcome, String> {
        Err(NO_GUI_REFUSAL.into())
    }
    fn collector_interference(&self) -> Option<String> {
        None
    }
}

/// The collector part of the quiet gate, as `runner.rs` does it: refuse after interference, wait for the acknowledgement,
/// and say in the record when nothing asked the collector to pause.
fn collector_gate(stop: &std::sync::atomic::AtomicBool) -> Result<String, String> {
    if crate::quiet::active() {
        if let Some(why) = crate::quiet::interference() {
            return Err(format!("The collector's stopped acknowledgement no longer holds ({why}); no test started."));
        }
        let ack = crate::quiet::await_collector_ack(stop, std::time::Duration::from_secs(10));
        let rec = crate::quiet::ack_record(&ack);
        return match ack {
            Ok(_) => Ok(rec),
            Err(f) => Err(f.message()),
        };
    }
    Ok(if cfg!(target_os = "linux") { "not_checked: this run did not ask the collector to pause".to_string() } else { "not_required".to_string() })
}

#[cfg(windows)]
fn system32_dir() -> PathBuf {
    use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
    let mut buf = [0u16; 260];
    // SAFETY: the buffer is local and its length is passed.
    let n = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    if n > 0 && n < buf.len() { PathBuf::from(String::from_utf16_lossy(&buf[..n])) } else { PathBuf::from(r"C:\Windows\System32") }
}

#[cfg(windows)]
fn volume_fs_name(root: &str) -> Option<String> {
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::GetVolumeInformationW;
    let mut name = [0u16; 64];
    // SAFETY: `root` is a NUL-terminated string made by HSTRING; the name buffer is local and sized as passed.
    unsafe { GetVolumeInformationW(&HSTRING::from(root), None, None, None, None, Some(&mut name)) }.ok()?;
    let z = name.iter().position(|&c| c == 0)?;
    Some(String::from_utf16_lossy(&name[..z]))
}

#[cfg(all(windows, feature = "gui"))]
impl DriveAccess for RealDrive {
    fn identify_raw(&self, raw: &super::profile::RawTargetCfg) -> Result<DriveIdent, String> {
        let n = raw.disk_number;
        raw_serial_named(raw)?;
        let info = sys::physical_info(n)?;
        // The chosen serial may be the Windows spelling or the NVMe Identify one: resolve it to the Windows serial, then every
        // gate compares that one (the same step the PTS raw runner takes).
        let snap = super::probe_record::take_disk_snapshot(n);
        let windows_serial = super::probe_record::resolve_chosen_serial(&snap, &info.serial, &raw.serial)?;
        super::runner::check_raw_gate(&info, true, &windows_serial, raw.confirm_token.as_deref())?;
        if let Some(e) = super::probe_record::blocker_refusal(&snap, &format!("PhysicalDrive{n}")) {
            return Err(e);
        }
        let d = crate::disk::identify_fast().into_iter().find(|d| d.n == n).ok_or_else(|| format!("Refused: PhysicalDrive{n} did not answer the identity query."))?;
        let (serial, model, firmware) = match crate::disk::nvme_identify_controller(n) {
            Some((sn, mn, fr)) => (sn, if mn.is_empty() { d.model.clone() } else { mn }, if fr.is_empty() { d.fw.clone() } else { fr }),
            None => (d.serial.clone(), d.model.clone(), d.fw.clone()),
        };
        let path = format!("\\\\.\\PhysicalDrive{n}");
        Ok(DriveIdent {
            target: path.clone(),
            root: path,
            volume: format!("raw:PhysicalDrive{n}"),
            letter: None,
            disk: format!("PhysicalDrive{n}"),
            disk_number: Some(n),
            controller: None,
            model,
            serial,
            firmware,
            size_bytes: info.size,
            on_system_disk: info.is_boot_system_paging,
        })
    }

    fn identify(&self, target: &str) -> Result<DriveIdent, String> {
        check_target_syntax(target, true)?;
        super::existing::check_not_in_run_folder(Path::new(target))?;
        let canon = std::fs::canonicalize(target).map_err(|e| format!("Refused: cannot resolve \"{target}\": {e}"))?;
        let cs = canon.to_string_lossy().to_string();
        let plain = cs.strip_prefix("\\\\?\\").unwrap_or(&cs).to_string();
        let b = plain.as_bytes();
        if plain.starts_with("UNC\\") || b.len() < 3 || !b[0].is_ascii_alphabetic() || b[1] != b':' {
            return Err(format!("Refused: \"{target}\" resolves to \"{cs}\", which is not a plain local drive-letter folder (a link or mount point to elsewhere)."));
        }
        let typed_letter = target.as_bytes()[0].to_ascii_uppercase() as char;
        let canon_letter = b[0].to_ascii_uppercase() as char;
        if typed_letter != canon_letter {
            return Err(format!("Refused: \"{target}\" resolves to {canon_letter}:, a different drive (junction or link)."));
        }
        sys::check_drive(&format!("{canon_letter}:"))?;
        let (root, guid) = sys::volume_of_path(Path::new(&plain)).ok_or_else(|| format!("Refused: the volume of \"{plain}\" could not be read."))?;
        if !root.to_ascii_uppercase().starts_with(canon_letter) || root.len() > 3 {
            return Err(format!("Refused: \"{plain}\" is on a volume mounted at \"{root}\", not on drive {canon_letter}: itself."));
        }
        let disks = sys::volume_disks(&guid)?.ok_or_else(|| format!("Refused: volume {guid} could not be mapped to a physical disk."))?;
        if disks.len() != 1 {
            return Err(format!("Refused: volume {guid} is on {} disks; a drive profile needs exactly one.", disks.len()));
        }
        let n = disks[0];
        // The storage-descriptor identity (model, serial, firmware).
        let d = crate::disk::identify_fast().into_iter().find(|d| d.n == n).ok_or_else(|| format!("Refused: PhysicalDrive{n} did not answer the identity query."))?;
        // NVMe Identify Controller serial is preferred; Windows' descriptor may use a different spelling of that serial.
        let (serial, model, firmware) = match crate::disk::nvme_identify_controller(n) {
            Some((sn, mn, fr)) => (sn, if mn.is_empty() { d.model.clone() } else { mn }, if fr.is_empty() { d.fw.clone() } else { fr }),
            None => (d.serial.clone(), d.model.clone(), d.fw.clone()),
        };
        // The system drive and volume come from the OS (GetWindowsDirectory), never from the SystemDrive environment variable.
        let on_system = sys::volume_is_system(&guid, n)? || super::sysvol::drive_is_system(canon_letter, &guid, super::sysvol::system_drive_letter(), super::sysvol::system_volume_id().as_deref());
        Ok(DriveIdent {
            target: plain,
            root,
            volume: guid,
            letter: Some(canon_letter.to_string()),
            disk: format!("PhysicalDrive{n}"),
            disk_number: Some(n),
            controller: None,
            model,
            serial,
            firmware,
            size_bytes: d.size,
            on_system_disk: on_system,
        })
    }

    fn read_log02(&self, id: &DriveIdent) -> Result<Log02, String> {
        let n = id.disk_number.ok_or("no disk number")?;
        match crate::disk::nvme_identify_controller(n) {
            Some((sn, _, _)) if normalize_serial(&sn) == normalize_serial(&id.serial) => {}
            Some((sn, _, _)) => return Err(format!("{IDENTITY_CHANGED}: PhysicalDrive{n} now reports serial {sn}, not {}", id.serial)),
            None => return Err(format!("the identity of PhysicalDrive{n} could not be read")),
        }
        let raw = crate::disk::nvme_log02_raw(n).ok_or_else(|| format!("the NVMe health log of PhysicalDrive{n} could not be read"))?;
        parse_log02(&raw)
    }

    fn read_endurance(&self, id: &DriveIdent) -> Result<Endurance, String> {
        let n = id.disk_number.ok_or("no disk number")?;
        let ident = crate::disk::nvme_identify_raw(n).ok_or_else(|| format!("the Identify Controller data of PhysicalDrive{n} could not be read"))?;
        endurance_from(&ident, || crate::disk::nvme_log_raw(n, 9, 1, 512, 48).ok_or_else(|| "the storage query failed".to_string()))
    }

    fn trim_ready(&self, id: &DriveIdent) -> Result<(), String> {
        let l = id.letter.as_deref().ok_or("Refused: no drive letter, so the volume cannot be trimmed after the run.")?;
        if !crate::winapi::is_elevated() {
            return Err("Refused: the trim after the run (ReTrim of the volume) needs an elevated process; start MapIO as administrator. A run that cannot trim its volume does not start.".into());
        }
        let tool = system32_dir().join("defrag.exe");
        if !tool.is_file() {
            return Err(format!("Refused: {} was not found, so the volume cannot be trimmed after the run.", tool.display()));
        }
        match volume_fs_name(&id.root) {
            Some(fs) if fs.eq_ignore_ascii_case("NTFS") => Ok(()),
            Some(fs) => Err(format!("Refused: {l}: is {fs}; ReTrim runs on NTFS volumes, so the volume could not be trimmed after the run.")),
            None => Err(format!("Refused: the file system of {l}: could not be read, so it is not known that the volume can be trimmed.")),
        }
    }

    fn retrim(&self, id: &DriveIdent) -> TrimOutcome {
        let Some(l) = &id.letter else { return TrimOutcome { method: "none".into(), detail: "no drive letter".into(), ..Default::default() } };
        // ReTrim of this volume only (defrag /L), by absolute path; needs an elevated process.
        let tool = system32_dir().join("defrag.exe");
        use std::os::windows::process::CommandExt;
        match std::process::Command::new(&tool).arg(format!("{l}:")).arg("/L").creation_flags(0x0800_0000).output() {
            Ok(o) if o.status.success() => TrimOutcome { method: "retrim_volume".into(), attempted: true, sync_unfinished: false, ok: true, detail: format!("defrag {l}: /L exited 0") },
            Ok(o) => TrimOutcome {
                method: "retrim_volume".into(),
                attempted: true,
                sync_unfinished: false,
                ok: false,
                detail: format!("defrag {l}: /L exited {:?}: {}", o.status.code(), String::from_utf8_lossy(&o.stdout).lines().last().unwrap_or("").trim()),
            },
            Err(e) => TrimOutcome { method: "retrim_volume".into(), attempted: true, sync_unfinished: false, ok: false, detail: format!("could not start {}: {e}", tool.display()) },
        }
    }

    fn quiet_gate(&self, id: &DriveIdent, stop: &std::sync::atomic::AtomicBool) -> Result<QuietOutcome, String> {
        let collector_ack = collector_gate(stop)?;
        let drive = id.letter.as_ref().map(|l| format!("{l}:")).unwrap_or_else(|| id.root.clone());
        let note = super::runner::quiet_cpu_gate(&drive, id.disk_number, stop)?;
        Ok(QuietOutcome { note, collector_ack })
    }

    fn collector_interference(&self) -> Option<String> {
        crate::quiet::interference()
    }

    fn file_on_volume(&self, f: &std::fs::File, id: &DriveIdent) -> Result<(), String> {
        let got = sys::volume_of_handle(f).ok_or("could not read the volume of the new test file")?;
        if !got.eq_ignore_ascii_case(&id.volume) {
            return Err(format!("the test file landed on {got}, not the chosen volume {}; nothing was written", id.volume));
        }
        Ok(())
    }
}

/// One NVMe admin command through the kernel's passthrough ioctl (`nvme_admin_cmd`, 72 bytes). Read-only commands only
/// (Identify, Get Log Page); needs root.
#[cfg(unix)]
pub(crate) fn nvme_admin_read(ctrl: &str, opcode: u8, nsid: u32, cdw10: u32, cdw11: u32, len: usize) -> Result<Vec<u8>, String> {
    nvme_admin_read_dw0(ctrl, opcode, nsid, cdw10, cdw11, len).map(|(_, data)| data)
}

/// The same admin command as `nvme_admin_read`, and also the completion dword 0. The kernel writes that dword back into the
/// `result` field of the passthrough struct on completion, so a Get Features reply carries its feature value there.
#[cfg(unix)]
pub(crate) fn nvme_admin_read_dw0(ctrl: &str, opcode: u8, nsid: u32, cdw10: u32, cdw11: u32, len: usize) -> Result<(u32, Vec<u8>), String> {
    use std::os::unix::io::AsRawFd;
    let f = std::fs::File::open(format!("/dev/{ctrl}")).map_err(|e| {
        if e.kind() == std::io::ErrorKind::PermissionDenied { NEEDS_ADMIN_REASON.to_string() } else { format!("cannot open /dev/{ctrl}: {e}") }
    })?;
    let mut page = vec![0u8; len];
    #[repr(C)]
    struct AdminCmd {
        opcode: u8,
        flags: u8,
        rsvd1: u16,
        nsid: u32,
        cdw2: u32,
        cdw3: u32,
        metadata: u64,
        addr: u64,
        metadata_len: u32,
        data_len: u32,
        cdw10: u32,
        cdw11: u32,
        cdw12: u32,
        cdw13: u32,
        cdw14: u32,
        cdw15: u32,
        timeout_ms: u32,
        result: u32,
    }
    // A command with no data buffer (Get Features 02h) passes no address.
    let addr = if len > 0 { page.as_mut_ptr() as u64 } else { 0 };
    let mut c = AdminCmd { opcode, flags: 0, rsvd1: 0, nsid, cdw2: 0, cdw3: 0, metadata: 0, addr, metadata_len: 0, data_len: len as u32, cdw10, cdw11, cdw12: 0, cdw13: 0, cdw14: 0, cdw15: 0, timeout_ms: 5000, result: 0 };
    const NVME_IOCTL_ADMIN_CMD: u64 = 0xC048_4E41; // _IOWR('N', 0x41, struct nvme_admin_cmd)
    // SAFETY: `c` is a valid nvme_admin_cmd whose `addr` points at `page`, which holds `data_len` writable bytes.
    let rc = unsafe { libc::ioctl(f.as_raw_fd(), NVME_IOCTL_ADMIN_CMD as _, &mut c as *mut AdminCmd) };
    if rc != 0 {
        return Err(admin_failure_reason(opcode, ctrl, rc, std::io::Error::last_os_error));
    }
    Ok((c.result, page))
}

/// Why an NVMe admin passthrough ioctl failed. The kernel returns a positive NVMe status when the command completed with an
/// error status (errno is not set then); a failed ioctl returns -1 with errno. Only the second case has an OS error text.
#[cfg_attr(not(unix), allow(dead_code))]
pub fn admin_failure_reason(opcode: u8, ctrl: &str, rc: i32, os_error: impl FnOnce() -> std::io::Error) -> String {
    if rc > 0 {
        return format!("admin command 0x{opcode:02X} on /dev/{ctrl} completed with NVMe status 0x{rc:04X}");
    }
    let e = os_error();
    // EPERM (1) and EACCES (13): the kernel refuses the admin passthrough to a user without CAP_SYS_ADMIN (root).
    if matches!(e.raw_os_error(), Some(1) | Some(13)) {
        return NEEDS_ADMIN_REASON.to_string();
    }
    format!("admin command 0x{opcode:02X} on /dev/{ctrl} failed: {e}")
}

/// The Unknown reason shown when an NVMe admin read is refused because the caller is not root.
pub const NEEDS_ADMIN_REASON: &str = "requires root/nvme admin access";

/// Runs `sync` on its own thread and waits at most `wait` for it (RC-17: on ext4 a trim right after a delete misses the
/// freed space until the journal commits). A sync that does not finish is given up on; it keeps running.
#[cfg_attr(not(unix), allow(dead_code))]
pub fn sync_bounded<F: FnOnce() + Send + 'static>(wait: std::time::Duration, sync: F) -> Result<(), String> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        sync();
        let _ = tx.send(());
    });
    rx.recv_timeout(wait).map_err(|_| format!("the sync did not finish within {:.0} s", wait.as_secs_f64()))
}

/// RC-17: the freed space is committed to the device before the trim, or the trim misses it. The sync gets `wait`; a sync
/// that does not finish is noted in the detail and recorded as `sync_unfinished` (the trim still runs, and the run flags it).
#[cfg(unix)]
fn trim_after_sync(tool: &Path, root: &str, wait: std::time::Duration, sync: impl FnOnce() + Send + 'static) -> TrimOutcome {
    let (sync_note, sync_unfinished) = match sync_bounded(wait, sync) {
        Ok(()) => (String::new(), false),
        Err(e) => (format!("{e}; trimming anyway. "), true),
    };
    let mut t = match std::process::Command::new(tool).arg("-v").arg(root).output() {
        Ok(o) if o.status.success() => TrimOutcome { method: "fstrim".into(), attempted: true, sync_unfinished: false, ok: true, detail: String::from_utf8_lossy(&o.stdout).trim().to_string() },
        Ok(o) => TrimOutcome { method: "fstrim".into(), attempted: true, sync_unfinished: false, ok: false, detail: String::from_utf8_lossy(&o.stderr).trim().to_string() },
        Err(e) => TrimOutcome { method: "fstrim".into(), attempted: true, sync_unfinished: false, ok: false, detail: format!("could not start {}: {e}", tool.display()) },
    };
    t.sync_unfinished = sync_unfinished;
    t.detail = format!("{sync_note}{}", t.detail);
    t
}

#[cfg(unix)]
fn fstrim_path() -> Option<PathBuf> {
    ["/usr/sbin/fstrim", "/sbin/fstrim", "/usr/bin/fstrim", "/bin/fstrim"].iter().map(PathBuf::from).find(|p| p.is_file())
}

/// `/sys/block/<disk>/queue/discard_max_bytes` text: the disk takes discard (trim) when it is above 0.
pub fn discard_supported(text: &str) -> bool {
    text.trim().parse::<u64>().is_ok_and(|v| v > 0)
}

/// The Identify Controller read of an NVMe controller (`nvme1`): (serial, model, firmware) as the controller reports them,
/// at bytes 4..24, 24..64 and 64..72 of the 4096-byte structure (NVMe Base, Identify Controller data). Read-only.
#[cfg(unix)]
pub(crate) fn identify_controller(ctrl: &str) -> Result<(String, String, String), String> {
    let page = nvme_admin_read(ctrl, 0x06, 0, 1, 0, 4096)?;
    if page.len() < 72 {
        return Err(format!("Refused: the Identify Controller data of {ctrl} is {} bytes, shorter than 72.", page.len()));
    }
    let text = |r: std::ops::Range<usize>| String::from_utf8_lossy(&page[r]).trim().to_string();
    Ok((text(4..24), text(24..64), text(64..72)))
}

#[cfg(unix)]
impl DriveAccess for RealDrive {
    /// Linux raw identity: the namespace named by `--raw-device`, its sysfs serial and the controller's Identify serial both
    /// checked against `--raw-serial`, the raw gate (system disk, mounts, holders, partitions, swap, the ERASE word) run on
    /// the live namespace. The DriveIdent's target is the device path; `controller` is what the health log reads.
    fn identify_raw(&self, raw: &super::profile::RawTargetCfg) -> Result<DriveIdent, String> {
        let dev = raw.device.as_deref().ok_or("Refused: a Linux raw run names its namespace with --raw-device /dev/nvme<C>n<N>.")?;
        let (ctrl_n, _nsid) = super::profile::nvme_namespace_device(dev)?;
        let dev = dev.trim();
        let name = dev.trim_start_matches("/dev/").to_string();
        if !crate::probe::serial_guard::linux_disk_ids(Path::new("/sys/block"))?.iter().any(|(n, _)| *n == name) {
            return Err(format!("Refused: {dev} is not in the disk list (/sys/block)."));
        }
        let info = sys::physical_info_namespace(&name, ctrl_n)?;
        let ctrl = format!("nvme{ctrl_n}");
        let (identify_serial, _model, firmware) = identify_controller(&ctrl)?;
        super::profile_run::linux_raw_serials_agree(&raw.serial, &info.serial, &identify_serial)?;
        super::runner::check_raw_gate(&info, true, &raw.serial, raw.confirm_token.as_deref())?;
        Ok(DriveIdent {
            target: dev.to_string(),
            root: dev.to_string(),
            volume: format!("raw:{dev}"),
            letter: None,
            disk: name,
            disk_number: Some(ctrl_n),
            controller: Some(ctrl),
            model: info.model.clone(),
            serial: info.serial.clone(),
            firmware,
            size_bytes: info.size,
            on_system_disk: info.is_boot_system_paging,
        })
    }

    fn identify(&self, target: &str) -> Result<DriveIdent, String> {
        use std::os::unix::fs::MetadataExt;
        check_target_syntax(target, false)?;
        super::existing::check_not_in_run_folder(Path::new(target))?;
        let canon = std::fs::canonicalize(target).map_err(|e| format!("Refused: cannot resolve \"{target}\": {e}"))?;
        if canon.to_string_lossy() != target.trim_end_matches('/') {
            return Err(format!("Refused: \"{target}\" is not its own real path (\"{}\"): a link or a doubled slash. Give the real folder.", canon.display()));
        }
        let md = std::fs::metadata(&canon).map_err(|e| format!("Refused: {e}"))?;
        let (major, minor) = (libc::major(md.dev()), libc::minor(md.dev()));
        let d = linux_resolve(Path::new("/sys"), major, minor)?;
        let sysdisks = linux_system_disks(Path::new("/sys"), &|p| std::fs::metadata(p).ok().map(|m| (libc::major(m.dev()), libc::minor(m.dev()))), &std::fs::read_to_string("/proc/swaps").unwrap_or_default())?;
        let root = linux_mount_point(&std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default(), &canon.to_string_lossy());
        Ok(DriveIdent {
            target: canon.to_string_lossy().to_string(),
            root,
            volume: format!("dev {major}:{minor}"),
            letter: None,
            disk: d.disk.clone(),
            disk_number: None,
            controller: Some(d.controller.clone()),
            model: d.model,
            serial: d.serial,
            firmware: d.firmware,
            size_bytes: d.size_bytes,
            on_system_disk: sysdisks.contains(&d.disk),
        })
    }

    fn read_log02(&self, id: &DriveIdent) -> Result<Log02, String> {
        let ctrl = id.controller.as_deref().ok_or("no NVMe controller")?;
        match sysfs_text(&Path::new("/sys/class/nvme").join(ctrl).join("serial")) {
            Some(sn) if normalize_serial(&sn) == normalize_serial(&id.serial) => {}
            Some(sn) => return Err(format!("{IDENTITY_CHANGED}: {ctrl} now reports serial {sn}, not {}", id.serial)),
            None => return Err(format!("the serial of {ctrl} could not be read")),
        }
        // Get Log Page 02h: 512 bytes, the whole controller (NSID FFFFFFFF), RAE set so the read clears no event.
        let page = nvme_admin_read(ctrl, 0x02, 0xFFFF_FFFF, crate::bench::telemetry::get_log_cdw10(0x02, 512, true), 0, 512)?;
        parse_log02(&page)
    }

    fn read_endurance(&self, id: &DriveIdent) -> Result<Endurance, String> {
        let ctrl = id.controller.as_deref().ok_or("no NVMe controller")?;
        let ident = nvme_admin_read(ctrl, 0x06, 0, 1, 0, 4096)?; // Identify, CNS 01h: the controller
        // Get Log Page 09h, Endurance Group 1 (Log Specific Identifier in CDW11 bits 31:16), NSID 0.
        endurance_from(&ident, || nvme_admin_read(ctrl, 0x02, 0, crate::bench::telemetry::get_log_cdw10(0x09, 512, true), 1 << 16, 512))
    }

    fn trim_ready(&self, id: &DriveIdent) -> Result<(), String> {
        if unsafe { libc::geteuid() } != 0 {
            return Err("Refused: the trim after the run (fstrim) needs root; run as root. A run that cannot trim its volume does not start.".into());
        }
        let Some(_) = fstrim_path() else {
            return Err("Refused: fstrim was not found (/usr/sbin, /sbin, /usr/bin), so the volume cannot be trimmed after the run.".into());
        };
        if !id.root.starts_with('/') {
            return Err(format!("Refused: the mount point \"{}\" is not an absolute path, so fstrim cannot be run on it.", id.root));
        }
        if let Some(text) = sysfs_text(&Path::new("/sys/block").join(&id.disk).join("queue/discard_max_bytes")) {
            if !discard_supported(&text) {
                return Err(format!("Refused: {} does not take discard (discard_max_bytes is 0), so the volume cannot be trimmed after the run.", id.disk));
            }
        }
        Ok(())
    }

    fn retrim(&self, id: &DriveIdent) -> TrimOutcome {
        let Some(tool) = fstrim_path() else {
            return TrimOutcome { method: "fstrim".into(), attempted: true, sync_unfinished: false, ok: false, detail: "fstrim was not found".into() };
        };
        trim_after_sync(&tool, &id.root, std::time::Duration::from_secs(30), || unsafe { libc::sync() })
    }

    fn quiet_gate(&self, id: &DriveIdent, stop: &std::sync::atomic::AtomicBool) -> Result<QuietOutcome, String> {
        let collector_ack = collector_gate(stop)?;
        let note = super::runner::quiet_cpu_gate(&id.root, None, stop)?;
        Ok(QuietOutcome { note, collector_ack })
    }

    fn collector_interference(&self) -> Option<String> {
        crate::quiet::interference()
    }

    fn file_on_volume(&self, f: &std::fs::File, id: &DriveIdent) -> Result<(), String> {
        use std::os::unix::fs::MetadataExt;
        let m = f.metadata().map_err(|e| e.to_string())?;
        let got = format!("dev {}:{}", libc::major(m.dev()), libc::minor(m.dev()));
        if got != id.volume {
            return Err(format!("the test file landed on {got}, not the chosen {}; nothing was written", id.volume));
        }
        Ok(())
    }
}

/// What `/sys` says about the disk behind a block device number (a fixture tree in tests).
#[derive(Clone, Debug, PartialEq)]
pub struct LinuxDisk {
    pub disk: String,
    pub controller: String,
    pub serial: String,
    pub model: String,
    pub firmware: String,
    pub size_bytes: u64,
}

fn sysfs_text(p: &Path) -> Option<String> {
    std::fs::read_to_string(p).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// The whole disk behind `major:minor` (a partition resolves to its parent) and the NVMe controller's identity.
pub fn linux_resolve(sys_root: &Path, major: u32, minor: u32) -> Result<LinuxDisk, String> {
    let link = sys_root.join("dev/block").join(format!("{major}:{minor}"));
    let mut dir = std::fs::canonicalize(&link).map_err(|_| format!("Refused: block device {major}:{minor} is not a disk (a memory file system, network or virtual device)."))?;
    if dir.join("partition").exists() {
        dir = dir.parent().map(|p| p.to_path_buf()).ok_or("no parent disk")?;
    }
    let disk = dir.file_name().map(|n| n.to_string_lossy().to_string()).ok_or("no disk name")?;
    let comps: Vec<String> = dir.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    let is_ctrl = |s: &str| s.len() > 4 && s.starts_with("nvme") && s[4..].chars().all(|c| c.is_ascii_digit());
    let controller = comps.windows(2).find(|w| w[0] == "nvme" && is_ctrl(&w[1])).map(|w| w[1].clone()).ok_or_else(|| format!("Refused: {disk} is not an NVMe drive, so its identity cannot be proven."))?;
    let cdir = sys_root.join("class/nvme").join(&controller);
    let serial = sysfs_text(&cdir.join("serial")).ok_or_else(|| format!("Refused: {controller} reports no serial."))?;
    Ok(LinuxDisk {
        model: sysfs_text(&cdir.join("model")).unwrap_or_default(),
        firmware: sysfs_text(&cdir.join("firmware_rev")).unwrap_or_default(),
        size_bytes: sysfs_text(&dir.join("size")).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0) * 512,
        disk,
        controller,
        serial,
    })
}

fn backing_walk(sys_root: &Path, dir: &Path, depth: u8, out: &mut Vec<String>) -> Result<(), String> {
    if depth > 8 {
        return Err("the device stack is deeper than 8 layers".into());
    }
    let mut dir = dir.to_path_buf();
    if dir.join("partition").exists() {
        dir = dir.parent().map(|p| p.to_path_buf()).ok_or("no parent disk")?;
    }
    // device-mapper, md and similar: the disks underneath are the slaves
    if let Ok(rd) = std::fs::read_dir(dir.join("slaves")) {
        let names: Vec<std::ffi::OsString> = rd.flatten().map(|e| e.file_name()).collect();
        if !names.is_empty() {
            for n in names {
                let sd = std::fs::canonicalize(sys_root.join("class/block").join(&n)).map_err(|_| format!("the underlying device {} has no sysfs entry", n.to_string_lossy()))?;
                backing_walk(sys_root, &sd, depth + 1, out)?;
            }
            return Ok(());
        }
    }
    let name = dir.file_name().map(|n| n.to_string_lossy().to_string()).ok_or("no disk name")?;
    if dir.to_string_lossy().contains("/devices/virtual/") {
        return Err(format!("{name} is a virtual device with no disk underneath that can be named"));
    }
    out.push(name);
    Ok(())
}

/// The whole disks that hold `major:minor`, following device-mapper and md layers (LVM, dm-crypt) down to their slaves.
/// An error means the device cannot be traced to disks; callers that must prove "not the system disk" refuse then.
pub fn linux_backing_disks(sys_root: &Path, major: u32, minor: u32) -> Result<Vec<String>, String> {
    let link = sys_root.join("dev/block").join(format!("{major}:{minor}"));
    let dir = std::fs::canonicalize(&link).map_err(|_| format!("block device {major}:{minor} has no sysfs entry (a memory file system or virtual device)"))?;
    let mut out = Vec::new();
    backing_walk(sys_root, &dir, 0, &mut out)?;
    out.sort();
    out.dedup();
    Ok(out)
}

/// The disks of `/`, `/boot`, `/boot/efi`, `/home`, `/var`, `/usr`, `/etc`, `/root` and of active swap. A mount that exists
/// but cannot be traced to its disks is an error: it cannot be shown that the target is not on the system disk, so the run
/// is refused rather than that mount skipped. `dev_of` gives a path's `(major, minor)`; `swaps` is `/proc/swaps` text.
pub fn linux_system_disks(sys_root: &Path, dev_of: &dyn Fn(&str) -> Option<(u32, u32)>, swaps: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for p in ["/", "/boot", "/boot/efi", "/home", "/var", "/usr", "/etc", "/root"] {
        let Some((ma, mi)) = dev_of(p) else { continue };
        match linux_backing_disks(sys_root, ma, mi) {
            Ok(v) => out.extend(v),
            Err(e) => return Err(format!("Refused: {p} cannot be traced to its disk ({e}), so it cannot be shown that the target is not on the system disk.")),
        }
    }
    for l in swaps.lines().skip(1) {
        let Some(path) = l.split_whitespace().next() else { continue };
        if let Some(name) = path.strip_prefix("/dev/") {
            if name.starts_with("zram") {
                continue; // compressed RAM, no disk
            }
            let dir = std::fs::canonicalize(sys_root.join("class/block").join(name)).map_err(|_| format!("Refused: the swap device {path} has no sysfs entry, so it cannot be shown that the target is not on the system disk."))?;
            let mut v = Vec::new();
            backing_walk(sys_root, &dir, 0, &mut v).map_err(|e| format!("Refused: the swap device {path} cannot be traced to its disk ({e})."))?;
            out.extend(v);
        } else if let Some((ma, mi)) = dev_of(path) {
            // a swap file: the disks of the file system it lives on
            out.extend(linux_backing_disks(sys_root, ma, mi).map_err(|e| format!("Refused: the swap file {path} cannot be traced to its disk ({e})."))?);
        }
    }
    out.sort();
    out.dedup();
    Ok(out)
}

/// The mount point (longest match) holding `path`, from `/proc/self/mountinfo` text.
pub fn linux_mount_point(mountinfo: &str, path: &str) -> String {
    let mut best = "/".to_string();
    for l in mountinfo.lines() {
        let mp = l.split_whitespace().nth(4).unwrap_or("/");
        if (path == mp || path.starts_with(&format!("{}/", mp.trim_end_matches('/')))) && mp.len() >= best.len() {
            best = mp.to_string();
        }
    }
    best
}

// ---------------------------------------------------------------- wear ledger

/// The wear numbers a plan, a confirmation and a result carry. `cap_bytes` is the cap with the least headroom (the one
/// that would stop the run first) and `cap_source` says where it comes from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WearInfo {
    pub cap_bytes: u64,
    /// "endurance_estimate" (the drive's log 09h), "ledger" (the ledger file states `cap_bytes`) or "default" (the drive
    /// reports no endurance estimate and the ledger states no cap: 50 TB, labelled).
    pub cap_source: String,
    /// Bytes already counted against that cap (the campaign total, or the drive's lifetime for the endurance estimate).
    pub ledger_total_bytes: u64,
    pub planned_bytes: u64,
    pub ledger_path: String,
    #[serde(default)]
    pub endurance_groups_supported: bool,
    #[serde(default)]
    pub endurance_estimate_bytes: Option<u64>,
    /// The drive's own Data Units Written x 512,000: everything written to it in its life.
    #[serde(default)]
    pub lifetime_written_bytes: u64,
    /// Written since the ledger's `start_duw`, by the drive's own counter (or the ledger's entries when larger).
    #[serde(default)]
    pub campaign_written_bytes: u64,
    #[serde(default)]
    pub start_duw: u64,
    /// One line on where the cap comes from.
    #[serde(default)]
    pub cap_note: String,
}

/// The campaign ledger JSON (`identify_serial`, `start_duw`, optional `cap_bytes`, `entries[]`).
#[derive(Debug)]
pub struct Ledger {
    pub path: PathBuf,
    pub doc: serde_json::Value,
    pub existed: bool,
}

/// `<data dir>/wear-ledger-<serial>.json`, unless the campaign ledger of that serial exists in `campaign_dir`.
pub fn default_ledger_path(serial: &str, data_dir: &Path, campaign_dir: Option<&Path>) -> PathBuf {
    let name = format!("wear-ledger-{}.json", normalize_serial(serial));
    if let Some(c) = campaign_dir {
        let p = c.join(&name);
        if p.is_file() {
            return p;
        }
    }
    data_dir.join(name)
}

/// The campaign ledger of this serial as a second ledger, when it exists and is not the file already in use.
pub fn campaign_cross_check(chosen: &Path, campaign_dir: Option<&Path>, serial: &str, model: &str) -> Result<Option<Ledger>, String> {
    let Some(dir) = campaign_dir else { return Ok(None) };
    let p = dir.join(format!("wear-ledger-{}.json", normalize_serial(serial)));
    if !p.is_file() {
        return Ok(None);
    }
    let same = match (std::fs::canonicalize(&p), std::fs::canonicalize(chosen)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    };
    if same {
        return Ok(None);
    }
    Ledger::load(&p, serial, model).map(Some)
}

/// The ledgers a run is also judged against besides `chosen`: the campaign ledger of the serial (when it exists and is
/// another file) and, when `chosen` was named with `--wear-ledger`, the ledger MapIO would use without that flag (a
/// missing one counts the drive's whole life). So a file passed by hand can never count less than no flag at all
/// (review DP Medium 1).
pub fn floor_ledgers(chosen: &Path, hand_made: bool, data_dir: &Path, campaign_dir: Option<&Path>, serial: &str, model: &str) -> Result<Vec<Ledger>, String> {
    let mut out = Vec::new();
    if let Some(c) = campaign_cross_check(chosen, campaign_dir, serial, model)? {
        out.push(c);
    }
    if hand_made {
        let own = default_ledger_path(serial, data_dir, campaign_dir);
        let same = |a: &Path, b: &Path| match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
            (Ok(x), Ok(y)) => x == y,
            _ => a == b,
        };
        if !same(&own, chosen) && !out.iter().any(|l| same(&l.path, &own)) {
            out.push(Ledger::load(&own, serial, model)?);
        }
    }
    Ok(out)
}

impl Ledger {
    pub(super) fn reserve(path: &Path) -> Result<std::fs::File, String> {
        if let Some(p) = path.parent() { crate::history_io::ensure_dir(p).map_err(|e| e.to_string())?; }
        crate::history_io::transaction_lock(path).map_err(|e| format!("Cannot reserve wear ledger {}: {e}", path.display()))
    }

    /// Loads the ledger at `path`. A missing file is a fresh ledger on a lifetime basis (`start_duw` 0): the drive's own
    /// counter then counts everything ever written, so a new or deleted file cannot reset the campaign. An unreadable
    /// ledger, one of another serial, or one without a `start_duw` is refused.
    pub fn load(path: &Path, serial: &str, model: &str) -> Result<Ledger, String> {
        match std::fs::read(path) {
            Ok(bytes) => {
                let text = std::str::from_utf8(&bytes).map_err(|e| format!("Invalid wear ledger text: {e}"))?;
                let text = text.trim_start_matches('\u{feff}');
                let doc: serde_json::Value = serde_json::from_str(text).map_err(|e| format!("Refused: the wear ledger {} is not valid JSON: {e}", path.display()))?;
                match doc.get("identify_serial").and_then(|v| v.as_str()) {
                    Some(s) if normalize_serial(s) == normalize_serial(serial) => {}
                    Some(s) => return Err(format!("Refused: the wear ledger {} belongs to serial {s}, not {serial}.", path.display())),
                    None => return Err(format!("Refused: the wear ledger {} names no identify_serial, so it cannot be matched to this drive.", path.display())),
                }
                if doc.get("start_duw").and_then(|v| v.as_u64()).is_none() {
                    return Err(format!("Refused: the wear ledger {} has no start_duw (the drive's Data Units Written when the campaign began), so the campaign total cannot be judged.", path.display()));
                }
                Ok(Ledger { path: path.to_path_buf(), doc, existed: true })
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let doc = serde_json::json!({ "identify_serial": serial, "model": model, "started_utc": utc_iso(crate::bench::now_ms()), "start_duw": 0, "entries": [] });
                Ok(Ledger { path: path.to_path_buf(), doc, existed: false })
            }
            Err(e) => Err(format!("Refused: the wear ledger {} cannot be read: {e}", path.display())),
        }
    }

    pub fn start_duw(&self) -> u64 {
        self.doc.get("start_duw").and_then(|v| v.as_u64()).unwrap_or(0)
    }

    /// The cap the ledger states (`cap_bytes`), if it states one.
    pub fn ledger_cap(&self) -> Option<u64> {
        self.doc.get("cap_bytes").and_then(|v| v.as_u64()).filter(|c| *c > 0)
    }

    /// What the entries say was issued.
    pub fn entries_total_bytes(&self) -> u64 {
        self.doc.get("entries").and_then(|e| e.as_array()).map(|a| a.iter().filter_map(|x| x.get("issued_bytes").and_then(|v| v.as_u64())).sum()).unwrap_or(0)
    }

    /// Bytes written since the campaign began, judged from the drive's own counter against `start_duw` (so a ledger that
    /// lost entries cannot lower it); the entries' total counts when it is larger. A drive counter below the ledger's
    /// `start_duw` or below its last entry means the ledger is not this drive's: refused.
    pub fn campaign_written(&self, duw_now: u128) -> Result<u64, String> {
        let start = self.start_duw() as u128;
        if duw_now < start {
            return Err(format!("Refused: the wear ledger {} starts at Data Units Written {start}, above the drive's own {duw_now}: it is not this drive's ledger, or the drive's counter was reset.", self.path.display()));
        }
        let last_after = self.doc.get("entries").and_then(|e| e.as_array()).and_then(|a| a.iter().rev().find_map(|x| x.get("duw_after").and_then(|v| v.as_u64()))).unwrap_or(0) as u128;
        if last_after > duw_now {
            return Err(format!("Refused: the last entry of the wear ledger {} ends at Data Units Written {last_after}, above the drive's own {duw_now}: it is not this drive's ledger, or the drive's counter was reset.", self.path.display()));
        }
        let by_counter = (duw_now - start).saturating_mul(DUW_UNIT_BYTES as u128).min(u64::MAX as u128) as u64;
        Ok(by_counter.max(self.entries_total_bytes()))
    }

    /// Refuses when this run on top of what the drive says was written would pass a cap. The caps are the ledger's own
    /// `cap_bytes` (against the campaign total), the drive's endurance estimate (against its lifetime writes) and, when the
    /// drive reports no estimate, the labelled 50 TB default (against the campaign total) unless the ledger states a
    /// lower cap.
    ///
    /// `also` are the other ledgers of this serial (`floor_ledgers`: the campaign ledger, and MapIO's own ledger when a
    /// `--wear-ledger` file is in use), so a hand-made file cannot reset the campaign: the largest total counts and every
    /// stated cap is enforced.
    pub fn check(&self, planned: u64, duw_now: u128, endurance: &Endurance, also: &[Ledger]) -> Result<WearInfo, String> {
        let lifetime = duw_now.saturating_mul(DUW_UNIT_BYTES as u128).min(u64::MAX as u128) as u64;
        let mut campaign = self.campaign_written(duw_now)?;
        let mut ledger_cap = self.ledger_cap();
        for o in also {
            campaign = campaign.max(o.campaign_written(duw_now)?);
            ledger_cap = match (ledger_cap, o.ledger_cap()) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
        }
        let mut cands: Vec<(u64, &'static str, u64)> = Vec::new();
        // The ledger cap and the 50 TB default are removed. The campaign total is still counted and
        // recorded; only the drive's own endurance estimate (log 09h) can still refuse a run.
        let _ = ledger_cap;
        if let Some(e) = endurance.estimate_bytes {
            cands.push((e, "endurance_estimate", lifetime));
        }
        // Without the drive's own estimate the labelled default always applies: a ledger file (which anyone can write and
        // pass with --wear-ledger) may lower the cap, never raise it.
        for &(cap, src, used) in &cands {
            if used.saturating_add(planned) > cap {
                let (what, basis) = match src {
                    "ledger" => (format!("the cap of {} ({:.2} TB)", self.path.display(), cap as f64 / 1e12), "written since the campaign began, by the drive's own counter"),
                    "endurance_estimate" => (format!("the drive's own endurance estimate ({:.2} TB, log page 09h)", cap as f64 / 1e12), "written to the drive in its life"),
                    _ => (format!("the stated default of {:.0} TB (the drive reports no endurance estimate: {})", cap as f64 / 1e12, endurance.detail), "written since the campaign began, by the drive's own counter"),
                };
                return Err(format!("Refused: this run ({:.2} TB) on top of the {:.2} TB {basis} would pass {what}. Endurance estimate of the drive: {}.", planned as f64 / 1e12, used as f64 / 1e12, endurance.detail));
            }
        }
        let (cap, src, used) = cands.iter().min_by_key(|(cap, _, used)| cap.saturating_sub(*used)).copied().unwrap_or((u64::MAX, "none", campaign));
        let cap_note = match src {
            "ledger" => format!("cap {:.0} TB from the ledger {}{}; endurance estimate of the drive: {}", cap as f64 / 1e12, self.path.display(), also.iter().filter(|o| o.existed).map(|o| format!(" (the ledger {} counts too)", o.path.display())).collect::<String>(), endurance.detail),
            "endurance_estimate" => format!("cap {:.0} TB: the drive's own endurance estimate ({})", cap as f64 / 1e12, endurance.detail),
            "none" => format!("no wear cap (removed); the campaign total is still counted; endurance estimate of the drive: {}", endurance.detail),
            _ => format!("cap {:.0} TB is the stated default: the drive reports no endurance estimate ({}){}", cap as f64 / 1e12, endurance.detail, also.iter().filter(|o| o.existed).map(|o| format!("; the ledger {} counts too", o.path.display())).collect::<String>()),
        };
        Ok(WearInfo {
            cap_bytes: cap,
            cap_source: src.into(),
            ledger_total_bytes: used,
            planned_bytes: planned,
            ledger_path: self.path.to_string_lossy().to_string(),
            endurance_groups_supported: endurance.groups_supported,
            endurance_estimate_bytes: endurance.estimate_bytes,
            lifetime_written_bytes: lifetime,
            campaign_written_bytes: campaign,
            start_duw: self.start_duw(),
            cap_note,
        })
    }

    /// One run's entry. `byte_check_ok` is null when the check was not judged or not available, never true.
    #[allow(clippy::too_many_arguments)]
    pub fn append(&mut self, run: &str, duw_before: Option<u128>, duw_after: Option<u128>, issued_bytes: u64, byte_check_ok: Option<bool>, pct_before: Option<u8>, pct_after: Option<u8>) {
        let entry = serde_json::json!({
            "run": run, "experiment": "drive_profile", "utc": utc_iso(crate::bench::now_ms()),
            "duw_before": duw_before.map(|v| v as u64), "duw_after": duw_after.map(|v| v as u64),
            "percentage_used_before": pct_before, "percentage_used_after": pct_after,
            "issued_bytes": issued_bytes, "byte_check_ok": byte_check_ok,
        });
        if let Some(a) = self.doc.get_mut("entries").and_then(|e| e.as_array_mut()) {
            a.push(entry);
        } else {
            self.doc["entries"] = serde_json::json!([entry]);
        }
    }

    pub fn save(&self) -> Result<(), String> {
        if let Some(p) = self.path.parent() {
            std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
        }
        let bytes = serde_json::to_vec_pretty(&self.doc).map_err(|e| e.to_string())?;
        crate::history_io::save_atomic_bytes(&self.path, &bytes).map_err(|e| e.to_string())
    }
}

// ---------------------------------------------------------------- plan token, data dir, sweep roots

/// Ties a confirmation to what was shown: target, volume, drive, fills and byte budget. FNV-1a, 128 bits as two lanes.
pub fn plan_token(id: &DriveIdent, fills: u8, byte_budget: u64, planned_bytes: u64) -> String {
    plan_token_with(id, fills, byte_budget, planned_bytes, "")
}

/// The token of a plan with a mode: `extra` is empty for a file run and `raw|purge=0|1` for a raw whole-disk run, so a
/// token confirmed for one mode never starts the other (a file-mode confirmation cannot start a raw erase).
pub fn plan_token_with(id: &DriveIdent, fills: u8, byte_budget: u64, planned_bytes: u64, extra: &str) -> String {
    let mut text = format!("{}|{}|{}|{}|{}|{}|{}", id.target.to_ascii_lowercase(), id.volume.to_ascii_lowercase(), id.model, normalize_serial(&id.serial), fills, byte_budget, planned_bytes);
    if !extra.is_empty() {
        text.push('|');
        text.push_str(extra);
    }
    let lane = |seed: u64| text.bytes().fold(seed, |h, b| (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3));
    // The confirmed amount rides in the token in the clear, so the run can keep to it (review DP Medium 2).
    format!("{:016x}{:016x}-{planned_bytes}", lane(0xcbf2_9ce4_8422_2325), lane(0x8422_2325_cbf2_9ce4))
}

/// The amount a token was confirmed for (`plan_token`'s last field), if it carries one.
pub fn token_planned_bytes(token: &str) -> Option<u64> {
    token.rsplit_once('-')?.1.parse().ok()
}

/// Where MapIO keeps its run-time data that is not a result (run journals, series, the sweep-root registry, the default
/// wear ledger), never Temp. One folder per account, as on Windows:
/// - Windows: the app's own data folder `%LOCALAPPDATA%\com.eyesonflash.mapio` (what the app itself uses).
/// - Linux, root: `/var/lib/mapio` (the collector's state folder).
/// - Linux, any other account: that account's app data folder, `$XDG_DATA_HOME/com.eyesonflash.mapio`, else
///   `<home>/.local/share/com.eyesonflash.mapio` (the folder the desktop app uses), with the home taken from the account
///   database for the effective uid, not `$HOME` (which `sudo -u` keeps from the caller).
///
/// Root never reads what another account can write: a shared group-writable folder would let any member of the mapio group
/// steer root (the sweep-root registry names folders a root run deletes from, and root follows links it finds there). So
/// a root run and a user run keep separate journals, series and registries; each sweeps and recovers its own.
///
/// Unit tests get [`test_data_dir`] instead, whatever the environment says. Tests that start a built program set
/// `LOCALAPPDATA` and `XDG_DATA_HOME` for it (`tests/common/mod.rs`).
pub fn data_dir() -> PathBuf {
    #[cfg(test)]
    {
        test_data_dir()
    }
    #[cfg(not(test))]
    {
        account_data_dir()
    }
}

/// The data folder of unit tests: beside the test program, in the build folder.
#[cfg(test)]
fn test_data_dir() -> PathBuf {
    std::env::current_exe().expect("the test program has a path").with_file_name("test-app-data")
}

pub(super) fn account_data_dir() -> PathBuf {
    #[cfg(windows)]
    {
        PathBuf::from(std::env::var("LOCALAPPDATA").unwrap_or_else(|_| "C:\\Users\\Public".into())).join(crate::APP_ID)
    }
    #[cfg(unix)]
    {
        // SAFETY: geteuid has no preconditions.
        let euid = unsafe { libc::geteuid() };
        unix_data_dir(euid, std::env::var_os("XDG_DATA_HOME").map(PathBuf::from), account_home(euid))
    }
}

/// The rule of `data_dir` on unix, with its inputs passed in. A relative `XDG_DATA_HOME` is ignored (the XDG spec says so).
/// No home for a non-root account leaves `/var/lib/mapio`: the writes there fail and are recorded, never sent to Temp.
#[cfg(unix)]
pub fn unix_data_dir(euid: u32, xdg_data_home: Option<PathBuf>, home: Option<PathBuf>) -> PathBuf {
    const ROOT_DIR: &str = "/var/lib/mapio";
    if euid == 0 {
        return PathBuf::from(ROOT_DIR);
    }
    if let Some(x) = xdg_data_home.filter(|x| x.is_absolute()) {
        return x.join(crate::APP_ID);
    }
    match home.filter(|h| h.is_absolute()) {
        Some(h) => h.join(".local/share").join(crate::APP_ID),
        None => PathBuf::from(ROOT_DIR),
    }
}

/// The home folder of `uid` from the account database (getpwuid_r), or None.
#[cfg(unix)]
fn account_home(uid: u32) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        let mut pw = std::mem::MaybeUninit::<libc::passwd>::uninit();
        let mut out: *mut libc::passwd = std::ptr::null_mut();
        // SAFETY: pw, buf and out are valid writable buffers of the sizes passed; the strings it fills point into buf.
        let rc = unsafe { libc::getpwuid_r(uid, pw.as_mut_ptr(), buf.as_mut_ptr().cast(), buf.len(), &mut out) };
        if rc == libc::ERANGE {
            let next = buf.len().checked_mul(2)?;
            buf.resize(next, 0);
            continue;
        }
        if rc != 0 || out.is_null() {
            return None;
        }
        // SAFETY: getpwuid_r succeeded, so pw is initialised and pw_dir is null or a NUL-terminated string inside buf.
        let dir = unsafe { pw.assume_init() }.pw_dir;
        if dir.is_null() {
            return None;
        }
        // SAFETY: as above; the bytes are copied out before buf is dropped.
        let bytes = unsafe { std::ffi::CStr::from_ptr(dir) }.to_bytes();
        return Some(PathBuf::from(std::ffi::OsStr::from_bytes(bytes)));
    }
}

const SWEEP_FILE: &str = "sweep-roots.txt";

/// Remembers a folder the drive profile writes run folders into, so the startup sweep visits it after a crash
/// (the sweep otherwise looks at drive roots only).
pub fn register_sweep_root(dir: &Path, root: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let f = dir.join(SWEEP_FILE);
    let line = root.to_string_lossy().to_string();
    let cur = std::fs::read_to_string(&f).unwrap_or_default();
    if cur.lines().any(|l| l.trim() == line) {
        return Ok(());
    }
    use std::io::Write;
    let mut h = std::fs::OpenOptions::new().create(true).append(true).open(&f)?;
    writeln!(h, "{line}")
}

pub fn registered_sweep_roots(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_to_string(dir.join(SWEEP_FILE)).unwrap_or_default().lines().map(str::trim).filter(|l| !l.is_empty()).map(PathBuf::from).collect()
}

/// `2026-11-30T22:19:39Z` from Unix milliseconds (civil-from-days, no time-zone data needed).
pub fn utc_iso(ms: u64) -> String {
    let secs = (ms / 1000) as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

/// A two-part run folder name: `<pid>-<ms>` (the form the startup sweep recognizes).
pub fn run_folder_tag(pid: u32, ms: u128) -> String {
    format!("{pid}-{ms}")
}

// ---------------------------------------------------------------- tests

#[cfg(test)]
pub(crate) mod fixture {
    use super::*;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::sync::Mutex;

    /// A scripted drive: fixed identity, health values the test sets, a call counter after which the health log stops
    /// answering (or the serial changes, or the query hangs), and a count of trims. Never touches hardware.
    pub struct FixtureDrive {
        pub serial: String,
        pub temp: Mutex<Option<f64>>,
        pub critical_warning: AtomicU64,
        pub media_errors: AtomicU64,
        pub written_units: AtomicU64,
        pub calls: AtomicUsize,
        pub fail_from_call: AtomicUsize,
        pub swap_serial_from_call: AtomicUsize,
        /// From this call on a health poll sleeps `hang_ms` before it answers (a stuck IOCTL).
        pub hang_from_call: AtomicUsize,
        pub hang_ms: AtomicU64,
        pub trims: AtomicUsize,
        pub on_system_disk: bool,
        pub percentage_used: u8,
        pub endurance: Mutex<Result<Endurance, String>>,
        pub trim_ready: Mutex<Result<(), String>>,
        pub trim_ok: bool,
        /// The retrim returns ok but its sync did not finish (RC-17).
        pub trim_sync_unfinished: bool,
        /// How long a retrim takes (a stuck trim in tests).
        pub retrim_ms: AtomicU64,
        pub interference: Mutex<Option<String>>,
        pub collector_ack: String,
        /// Scripted `(total, total free)` readings: the first call returns the first pair (the run's start), every later call
        /// the second (after the delete). None reads the real volume.
        #[allow(clippy::type_complexity)] // the nested type is the stored shape; an alias would only move it
        pub space: Mutex<Option<((u64, u64), (u64, u64))>>,
        pub space_calls: AtomicUsize,
        /// The free space the plan and the run see. None reads the real volume.
        pub available: Mutex<Option<u64>>,
    }

    impl FixtureDrive {
        pub fn ok() -> FixtureDrive {
            FixtureDrive {
                serial: "FIXTURE-SERIAL-01".into(),
                temp: Mutex::new(Some(35.0)),
                critical_warning: AtomicU64::new(0),
                media_errors: AtomicU64::new(0),
                written_units: AtomicU64::new(1000),
                calls: AtomicUsize::new(0),
                fail_from_call: AtomicUsize::new(usize::MAX),
                swap_serial_from_call: AtomicUsize::new(usize::MAX),
                hang_from_call: AtomicUsize::new(usize::MAX),
                hang_ms: AtomicU64::new(0),
                trims: AtomicUsize::new(0),
                on_system_disk: false,
                percentage_used: 1,
                endurance: Mutex::new(Ok(Endurance { groups_supported: false, estimate_bytes: None, detail: "fixture: no Endurance Groups".into() })),
                trim_ready: Mutex::new(Ok(())),
                trim_ok: true,
                trim_sync_unfinished: false,
                retrim_ms: AtomicU64::new(0),
                interference: Mutex::new(None),
                collector_ack: "not_required".into(),
                space: Mutex::new(None),
                space_calls: AtomicUsize::new(0), available: Mutex::new(None),
            }
        }
    }

    impl DriveAccess for FixtureDrive {
        fn identify_raw(&self, raw: &super::super::profile::RawTargetCfg) -> Result<DriveIdent, String> {
            // The fixture mirrors the ERASE gate of the real raw identify (exact text, the drive is named by the serial).
            if !crate::probe::purge::erase_confirmed(raw.confirm_token.as_deref().unwrap_or("")) {
                return Err(format!("Refused: raw writes on {} need the ERASE confirmation (type ERASE exactly).", crate::bench::disk_label(raw.disk_number)));
            }
            let path = format!("\\\\.\\PhysicalDrive{}", raw.disk_number);
            Ok(DriveIdent {
                target: path.clone(),
                root: path,
                volume: format!("raw:PhysicalDrive{}", raw.disk_number),
                letter: None,
                disk: format!("PhysicalDrive{}", raw.disk_number),
                disk_number: Some(raw.disk_number),
                controller: None,
                model: "Fixture NVMe".into(),
                serial: self.serial.clone(),
                firmware: "FW1".into(),
                size_bytes: 1 << 40,
                on_system_disk: self.on_system_disk,
            })
        }
        fn identify(&self, target: &str) -> Result<DriveIdent, String> {
            Ok(DriveIdent {
                target: target.to_string(),
                root: target.to_string(),
                volume: "fixture-volume".into(),
                letter: None,
                disk: "fixture0".into(),
                disk_number: Some(99),
                controller: Some("nvme99".into()),
                model: "Fixture NVMe".into(),
                serial: self.serial.clone(),
                firmware: "FW1".into(),
                size_bytes: 1 << 40,
                on_system_disk: self.on_system_disk,
            })
        }
        fn read_log02(&self, id: &DriveIdent) -> Result<Log02, String> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            if n >= self.hang_from_call.load(Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(self.hang_ms.load(Ordering::SeqCst)));
            }
            if n >= self.fail_from_call.load(Ordering::SeqCst) {
                return Err("fixture: the health log stopped answering".into());
            }
            if n >= self.swap_serial_from_call.load(Ordering::SeqCst) {
                return Err(format!("{IDENTITY_CHANGED}: fixture drive now reports another serial, not {}", id.serial));
            }
            Ok(Log02 {
                critical_warning: self.critical_warning.load(Ordering::SeqCst) as u8,
                temp_c: *self.temp.lock().unwrap(),
                available_spare_pct: 100,
                percentage_used: self.percentage_used,
                data_units_written: self.written_units.load(Ordering::SeqCst) as u128,
                media_errors: self.media_errors.load(Ordering::SeqCst) as u128,
                ..Default::default()
            })
        }
        fn read_endurance(&self, _id: &DriveIdent) -> Result<Endurance, String> {
            self.endurance.lock().unwrap().clone()
        }
        fn trim_ready(&self, _id: &DriveIdent) -> Result<(), String> {
            self.trim_ready.lock().unwrap().clone()
        }
        fn retrim(&self, _id: &DriveIdent) -> TrimOutcome {
            self.trims.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(std::time::Duration::from_millis(self.retrim_ms.load(Ordering::SeqCst)));
            TrimOutcome { method: if cfg!(windows) { "retrim_volume" } else { "fstrim" }.into(), attempted: true, ok: self.trim_ok, detail: "fixture".into(), sync_unfinished: self.trim_sync_unfinished }
        }
        fn volume_space(&self, target: &str) -> Option<(u64, u64)> {
            let n = self.space_calls.fetch_add(1, Ordering::SeqCst);
            match *self.space.lock().unwrap() {
                Some((before, after)) => Some(if n == 0 { before } else { after }),
                None => sys::volume_space(target),
            }
        }
        fn available(&self, target: &str) -> Option<u64> {
            self.available.lock().unwrap().or_else(|| sys::free_bytes(target))
        }
        fn file_on_volume(&self, _f: &std::fs::File, _id: &DriveIdent) -> Result<(), String> {
            Ok(())
        }
        fn quiet_gate(&self, _id: &DriveIdent, _stop: &std::sync::atomic::AtomicBool) -> Result<QuietOutcome, String> {
            Ok(QuietOutcome { note: "fixture: quiet".into(), collector_ack: self.collector_ack.clone() })
        }
        fn collector_interference(&self) -> Option<String> {
            self.interference.lock().unwrap().clone()
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_completed_admin_command_with_an_error_status_is_named_by_status_not_errno() {
        // rc > 0 is the NVMe status: the OS error text (a stale errno) must not be used for it.
        let r = super::admin_failure_reason(0x02, "nvme0", 0x4002, || std::io::Error::from_raw_os_error(1));
        assert_eq!(r, "admin command 0x02 on /dev/nvme0 completed with NVMe status 0x4002");
    }

    #[test]
    fn a_refused_admin_ioctl_for_a_non_root_user_is_the_needs_admin_unknown() {
        // EPERM from the passthrough ioctl, and EACCES, both mean "not root": the reason is the brief's exact text.
        assert_eq!(super::admin_failure_reason(0x02, "nvme1", -1, || std::io::Error::from_raw_os_error(1)), "requires root/nvme admin access");
        assert_eq!(super::admin_failure_reason(0x02, "nvme1", -1, || std::io::Error::from_raw_os_error(13)), "requires root/nvme admin access");
        assert_eq!(super::NEEDS_ADMIN_REASON, "requires root/nvme admin access");
    }

    #[test]
    fn a_failed_admin_ioctl_keeps_the_os_error_reason_for_other_errors() {
        let r = super::admin_failure_reason(0x02, "nvme0", -1, || std::io::Error::from_raw_os_error(5));
        assert!(r.starts_with("admin command 0x02 on /dev/nvme0 failed: "), "{r}");
        assert!(r.contains("os error 5"), "{r}");
    }

    use super::*;

    fn id(serial: &str) -> DriveIdent {
        DriveIdent { root: "G:\\".into(), serial: serial.into(), model: "E18".into(), disk: "PhysicalDrive1".into(), letter: Some("G".into()), ..Default::default() }
    }

    #[test]
    fn any_drive_with_a_serial_passes_the_identity_rule_and_no_serial_is_refused() {
        assert!(check_identity(&id("FIXTURE-SERIAL-01"), false).is_ok() && check_identity(&id("FIXTURE-SERIAL-01"), true).is_ok());
        assert!(check_identity(&id("some other serial"), false).is_ok(), "no serial is special");
        let e = check_identity(&id(""), false).unwrap_err();
        assert!(e.contains("no serial number") && !e.contains("test-drive"), "{e}");
    }

    #[test]
    fn the_system_disk_takes_a_file_run_and_never_a_raw_run() {
        let mut d = id("FIXTURE-SERIAL-01");
        d.on_system_disk = true;
        assert!(check_identity(&d, true).unwrap_err().contains("holds the system"));
        assert!(check_identity(&d, false).is_ok());
        d.letter = Some("C".into());
        assert!(check_identity(&d, false).is_ok(), "the letter C: decides nothing");
        assert!(check_identity(&d, true).is_err());
        d.serial = String::new();
        assert!(check_identity(&d, false).unwrap_err().contains("no serial number"));
    }

    #[test]
    fn target_syntax_refuses_relative_unc_verbatim_and_dotdot() {
        for bad in ["", "mapio-tests", ".\\x", "\\\\?\\G:\\x", "\\\\server\\share", "//server/share", "G:x", "G:\\a\\..\\b", "\\\\.\\PhysicalDrive1"] {
            assert!(check_target_syntax(bad, true).is_err(), "{bad}");
        }
        assert!(check_target_syntax("G:\\mapio-tests", true).is_ok());
        assert_eq!(normalize_target("g:", true), "g:\\");
        assert!(check_target_syntax(&normalize_target("G:", true), true).is_ok());
        for bad in ["", "x", "./x", "/mnt/e18/../etc"] {
            assert!(check_target_syntax(bad, false).is_err(), "{bad}");
        }
        assert!(check_target_syntax("/mnt/e18/profile", false).is_ok());
    }

    fn page() -> Vec<u8> {
        let mut b = vec![0u8; 512];
        b[0] = 0x04; // critical warning bit 2
        b[1..3].copy_from_slice(&(273u16 + 41).to_le_bytes()); // 41 C (to the degree)
        b[3] = 100;
        b[5] = 7;
        b[48..56].copy_from_slice(&1_234_567u64.to_le_bytes());
        b[56] = 1; // upper half: 1 << 64
        b[160..168].copy_from_slice(&9u64.to_le_bytes());
        b
    }

    #[test]
    fn log02_offsets_follow_the_nvme_base_spec() {
        let l = parse_log02(&page()).unwrap();
        assert_eq!(l.critical_warning, 4);
        assert!((l.temp_c.unwrap() - 40.85).abs() < 1e-9);
        assert_eq!((l.available_spare_pct, l.percentage_used), (100, 7));
        assert_eq!(l.data_units_written, 1_234_567 + (1u128 << 64));
        assert_eq!(l.media_errors, 9);
        assert_eq!(l.written_bytes(), l.data_units_written * 512_000);
    }

    #[test]
    fn log02_zero_kelvin_is_not_a_reading_and_a_short_page_is_an_error() {
        let mut b = page();
        b[1] = 0;
        b[2] = 0;
        assert_eq!(parse_log02(&b).unwrap().temp_c, None);
        assert!(parse_log02(&b[..100]).is_err());
    }

    #[test]
    fn plan_token_changes_with_every_bound_field() {
        let a = id("FIXTURE-SERIAL-01");
        let t = plan_token(&a, 2, 4_000_000_000_000, 3_000_000_000_000);
        assert_eq!(t, plan_token(&a, 2, 4_000_000_000_000, 3_000_000_000_000));
        // Review DP Medium 2: the amount the user ticked is bound too, and can be read back.
        assert_ne!(t, plan_token(&a, 2, 4_000_000_000_000, 3_000_000_000_001));
        assert_eq!(token_planned_bytes(&t), Some(3_000_000_000_000));
        assert_eq!(token_planned_bytes("0".repeat(32).as_str()), None);
        assert_ne!(t, plan_token(&a, 1, 4_000_000_000_000, 3_000_000_000_000));
        assert_ne!(t, plan_token(&a, 2, 4_000_000_000_001, 3_000_000_000_000));
        let mut b = a.clone();
        b.serial = "OTHER".into();
        assert_ne!(t, plan_token(&b, 2, 4_000_000_000_000, 3_000_000_000_000));
        let mut c = a.clone();
        c.volume = "other volume".into();
        assert_ne!(t, plan_token(&c, 2, 4_000_000_000_000, 3_000_000_000_000));
        let mut d = a.clone();
        d.target = "G:\\other".into();
        assert_ne!(t, plan_token(&d, 2, 4_000_000_000_000, 3_000_000_000_000));
    }

    fn none() -> Endurance {
        Endurance { groups_supported: false, estimate_bytes: None, detail: "no groups".into() }
    }

    fn tmpdir(tag: &str) -> PathBuf {
        let d = crate::bench::scratch_dir(tag).unwrap_or_else(|| std::env::temp_dir().join(format!("{tag}_fallback")));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_new_ledger_counts_the_drives_whole_life_so_a_deleted_file_cannot_reset_the_campaign() {
        let dir = tmpdir("guard_ledger_new");
        let p = dir.join("ledger.json");
        let l = Ledger::load(&p, "FIXTURE-SERIAL-01", "E18").unwrap();
        assert!(!l.existed && l.start_duw() == 0 && l.ledger_cap().is_none());
        // 32,523,988 units is about 16.65 TB written in the drive's life: counted at once
        let w = l.check(4_000_000_000_000, 32_523_988, &none(), &[]).unwrap();
        assert_eq!((w.cap_source.as_str(), w.cap_bytes), ("none", u64::MAX));
        assert_eq!(w.ledger_total_bytes, 32_523_988u64 * 512_000);
        assert!(w.cap_note.contains("no wear cap") && w.cap_note.contains("no groups"), "{}", w.cap_note);
        // the 50 TB default is removed: a run past it is not refused
        assert!(l.check(34_000_000_000_000, 32_523_988, &none(), &[]).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_ledger_file_states_no_cap_that_binds_since_the_caps_were_removed() {
        let dir = tmpdir("guard_ledger_raise");
        let p = dir.join("ledger.json");
        // a hand-made ledger (any --wear-ledger file) that states a huge cap and starts at today's counter
        let doc = "{ \"identify_serial\": \"FIXTURE-SERIAL-01\", \"cap_bytes\": 1000000000000000000, \"start_duw\": 32523988, \"entries\": [] }";
        std::fs::write(&p, doc).unwrap();
        let l = Ledger::load(&p, "FIXTURE-SERIAL-01", "E18").unwrap();
        assert!(l.check(50_000_000_000_000 + 1, 32_523_988, &none(), &[]).is_ok(), "a stated 1e18-byte cap does not bind at 50 TB plus one byte");
        // a stated cap no longer binds either
        let small = "{ \"identify_serial\": \"FIXTURE-SERIAL-01\", \"cap_bytes\": 1000000000000, \"start_duw\": 32523988, \"entries\": [] }";
        std::fs::write(&p, small).unwrap();
        let l = Ledger::load(&p, "FIXTURE-SERIAL-01", "E18").unwrap();
        assert!(l.check(2_000_000_000_000, 32_523_988, &none(), &[]).is_ok(), "the ledger's cap no longer binds");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_campaign_ledger_is_judged_by_the_drives_counter_against_start_duw_and_refuses_a_mismatch() {
        let dir = tmpdir("guard_ledger_campaign");
        let p = dir.join("ledger.json");
        // the shape of the real campaign ledger: BOM, 50 TB cap, start_duw, entries
        let doc = "\u{feff}{ \"identify_serial\": \"FIXTURE-SERIAL-01\", \"get_disk_serial\": \"FIXTURE-RAW-SERIAL-01.\", \"cap_bytes\": 50000000000000, \"start_duw\": 23453978, \"entries\": [ { \"run\": \"r\", \"duw_before\": 24712736, \"duw_after\": 32523988, \"issued_bytes\": 3999298224128, \"byte_check_ok\": true } ] }";
        std::fs::write(&p, doc).unwrap();
        let l = Ledger::load(&p, "FIXTURE-SERIAL-01", "E18").unwrap();
        assert_eq!((l.start_duw(), l.ledger_cap()), (23_453_978, Some(50_000_000_000_000)));
        // the drive's counter says (32,523,988 - 23,453,978) units = 4.64 TB since the campaign began
        let w = l.check(1_000_000_000_000, 32_523_988, &none(), &[]).unwrap();
        assert_eq!((w.cap_source.as_str(), w.campaign_written_bytes), ("none", 9_070_010u64 * 512_000));
        // a ledger that lost its entries cannot lower the total: the drive's own counter still says 4.64 TB
        let mut l2 = Ledger::load(&p, "FIXTURE-SERIAL-01", "E18").unwrap();
        l2.doc["entries"] = serde_json::json!([]);
        assert_eq!(l2.campaign_written(32_523_988).unwrap(), 9_070_010u64 * 512_000);
        // entries that say more than the counter (writes the counter missed) count
        l2.doc["entries"] = serde_json::json!([{ "issued_bytes": 20_000_000_000_000u64 }]);
        assert_eq!(l2.campaign_written(32_523_988).unwrap(), 20_000_000_000_000);
        assert!(l.check(46_000_000_000_000, 32_523_988, &none(), &[]).is_ok(), "the ledger's cap_bytes is no longer enforced");
        // the drive's counter below start_duw: another drive, or a reset counter
        assert!(l.check(1, 20_000_000, &none(), &[]).unwrap_err().contains("starts at Data Units Written"));
        // an entry that ends above the drive's counter
        assert!(l.check(1, 30_000_000, &none(), &[]).unwrap_err().contains("last entry"));
        // another serial, no serial, no start_duw, corrupt: all refused
        assert!(Ledger::load(&p, "SOMEONE ELSE", "x").is_err());
        std::fs::write(&p, "{ \"cap_bytes\": 1, \"start_duw\": 1, \"entries\": [] }").unwrap();
        assert!(Ledger::load(&p, "FIXTURE-SERIAL-01", "E18").unwrap_err().contains("identify_serial"));
        std::fs::write(&p, "{ \"identify_serial\": \"FIXTURE-SERIAL-01\", \"entries\": [] }").unwrap();
        assert!(Ledger::load(&p, "FIXTURE-SERIAL-01", "E18").unwrap_err().contains("start_duw"));
        std::fs::write(&p, "not json").unwrap();
        assert!(Ledger::load(&p, "FIXTURE-SERIAL-01", "E18").is_err(), "fail closed on a corrupt ledger");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_drives_endurance_estimate_is_the_cap_when_it_reports_one() {
        let dir = tmpdir("guard_ledger_ee");
        let l = Ledger::load(&dir.join("l.json"), "FIXTURE-SERIAL-01", "E18").unwrap();
        let ee = Endurance { groups_supported: true, estimate_bytes: Some(600_000_000_000_000), detail: "log 09h Endurance Estimate 600 TB".into() };
        let w = l.check(4_000_000_000_000, 32_523_988, &ee, &[]).unwrap();
        assert_eq!((w.cap_source.as_str(), w.cap_bytes, w.endurance_estimate_bytes), ("endurance_estimate", 600_000_000_000_000, Some(600_000_000_000_000)));
        assert!(w.cap_note.contains("endurance estimate") && !w.cap_note.contains("default"));
        // the lifetime writes plus this run must stay under the drive's own estimate
        let near = Endurance { estimate_bytes: Some(20_000_000_000_000), ..ee.clone() };
        let e = l.check(4_000_000_000_000, 32_523_988, &near, &[]).unwrap_err();
        assert!(e.contains("endurance estimate") && e.contains("log page 09h") && e.contains("in its life"), "{e}");
        // both a ledger cap and an estimate: both are enforced and the one with less headroom is reported
        let p = dir.join("c.json");
        std::fs::write(&p, "{ \"identify_serial\": \"FIXTURE-SERIAL-01\", \"cap_bytes\": 50000000000000, \"start_duw\": 0, \"entries\": [] }").unwrap();
        let lc = Ledger::load(&p, "FIXTURE-SERIAL-01", "E18").unwrap();
        let w = lc.check(1_000_000_000_000, 20_000_000, &ee, &[]).unwrap();
        assert_eq!(w.cap_source, "endurance_estimate", "the ledger's cap is removed; only the drive's own estimate is left");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn endurance_comes_from_ctratt_and_log_09h_and_zero_means_not_reported() {
        let mut ident = vec![0u8; 4096];
        let e = endurance_from(&ident, || panic!("log 09h is not read without Endurance Groups")).unwrap();
        assert!(!e.groups_supported && e.estimate_bytes.is_none() && e.detail.contains("CTRATT bit 4"));
        ident[96] = 1 << 4;
        let mut log = vec![0u8; 512];
        log[32..48].copy_from_slice(&1_200_000u128.to_le_bytes()); // 1,200,000 x 10^9 bytes = 1.2 PB
        let e = endurance_from(&ident, || Ok(log.clone())).unwrap();
        assert_eq!((e.groups_supported, e.estimate_bytes), (true, Some(1_200_000_000_000_000)));
        log[32..48].copy_from_slice(&0u128.to_le_bytes());
        let e = endurance_from(&ident, || Ok(log.clone())).unwrap();
        assert!(e.groups_supported && e.estimate_bytes.is_none() && e.detail.contains("0 (not reported)"));
        let e = endurance_from(&ident, || Err("boom".into())).unwrap_err();
        assert!(e.contains("supports Endurance Groups") && e.contains("could not be read"), "{e}");
        assert!(endurance_from(&ident[..50], || Ok(vec![])).is_err() && parse_log09_estimate(&log[..20]).is_err());
        assert!(ctratt_endurance_groups(0x10) && !ctratt_endurance_groups(0xFFFF_FFEF));
    }

    #[test]
    fn the_campaign_ledger_is_used_when_it_exists_and_otherwise_the_data_folder() {
        let dir = tmpdir("guard_ledger_path");
        let (camp, data) = (dir.join("camp"), dir.join("data"));
        std::fs::create_dir_all(&camp).unwrap();
        let name = "wear-ledger-FIXTURESERIAL01.json";
        assert_eq!(default_ledger_path("FIXTURE-SERIAL-01", &data, Some(&camp)), data.join(name), "no campaign ledger yet");
        std::fs::write(camp.join(name), "{}").unwrap();
        assert_eq!(default_ledger_path("FIXTURE-SERIAL-01", &data, Some(&camp)), camp.join(name));
        assert_eq!(default_ledger_path("FIXTURE-SERIAL-01", &data, None), data.join(name));
        assert_eq!(default_ledger_path("FIXTURE SERIAL-01", &data, None), data.join("wear-ledger-FIXTURESERIAL01.json"), "the serial is normalized");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_hand_made_ledger_cannot_count_less_than_the_ledger_mapio_would_use_without_it() {
        // Review DP Medium 1: no campaign ledger (Linux, or a set data folder), a --wear-ledger file whose start_duw is
        // today's counter. MapIO's own ledger for the serial does not exist yet, so it counts the drive's whole life.
        let dir = tmpdir("guard_ledger_floor");
        let data = dir.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let hand = dir.join("hand.json");
        std::fs::write(&hand, "{ \"identify_serial\": \"FIXTURE-SERIAL-01\", \"start_duw\": 32523988, \"entries\": [] }").unwrap();
        let l = Ledger::load(&hand, "FIXTURE-SERIAL-01", "E18").unwrap();
        let floors = floor_ledgers(&hand, true, &data, None, "FIXTURE-SERIAL-01", "E18").unwrap();
        assert_eq!(floors.len(), 1, "MapIO's own ledger is the floor");
        let lifetime = 32_523_988u64 * 512_000;
        let w = l.check(1_000_000_000_000, 32_523_988, &none(), &floors).unwrap();
        assert_eq!(w.campaign_written_bytes, lifetime, "the hand-made file does not reset the total");
        assert!(l.check(50_000_000_000_000 - lifetime + 1, 32_523_988, &none(), &floors).is_ok(), "the floor does not bind at 50 TB less the lifetime written");
        // Without --wear-ledger, or with the own ledger named on purpose, there is no second ledger.
        assert!(floor_ledgers(&hand, false, &data, None, "FIXTURE-SERIAL-01", "E18").unwrap().is_empty());
        let own = default_ledger_path("FIXTURE-SERIAL-01", &data, None);
        assert!(floor_ledgers(&own, true, &data, None, "FIXTURE-SERIAL-01", "E18").unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_sync_before_the_trim_is_waited_for_only_up_to_the_bound() {
        // RC-17: a sync that finishes is waited for; one that does not is given up on after the bound, not waited for.
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let d2 = done.clone();
        assert!(sync_bounded(std::time::Duration::from_secs(5), move || d2.store(true, std::sync::atomic::Ordering::SeqCst)).is_ok());
        assert!(done.load(std::sync::atomic::Ordering::SeqCst));
        let t = std::time::Instant::now();
        let r = sync_bounded(std::time::Duration::from_millis(200), || std::thread::sleep(std::time::Duration::from_secs(3)));
        assert!(r.is_err() && t.elapsed() < std::time::Duration::from_secs(2), "{r:?} after {:?}", t.elapsed());
    }

    #[cfg(unix)]
    #[test]
    fn a_trim_after_a_sync_that_never_returns_is_marked_unsynced_and_still_runs() {
        // RC-17: the sync is given up on after the bound; the trim runs, but the outcome must say the sync was unconfirmed.
        // The "fstrim" here is a script in the test folder, so no real volume is trimmed.
        let dir = tmpdir("guard_sync_stuck");
        let tool = dir.join("fstrim");
        std::fs::write(&tool, "#!/bin/sh\necho trimmed-by-fake\n").unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let root = dir.to_string_lossy().to_string();
        let stuck = trim_after_sync(&tool, &root, std::time::Duration::from_millis(200), || std::thread::sleep(std::time::Duration::from_secs(3)));
        assert!(stuck.ok, "the trim still runs: {stuck:?}");
        assert!(stuck.sync_unfinished, "a sync that did not finish must be recorded: {stuck:?}");
        assert!(stuck.detail.contains("did not finish") && stuck.detail.contains("trimmed-by-fake"), "{stuck:?}");
        assert_eq!(stuck.method, "fstrim");
        let fine = trim_after_sync(&tool, &root, std::time::Duration::from_secs(5), || {});
        assert!(fine.ok && !fine.sync_unfinished, "a sync that finished is not marked: {fine:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_cap_note_names_only_the_other_ledgers_that_exist() {
        // Review DP L6: an own ledger that does not exist yet must not be named as counting toward the cap.
        let dir = tmpdir("guard_note_missing");
        let chosen = dir.join("chosen.json");
        std::fs::write(&chosen, "{ \"identify_serial\": \"FIXTURE-SERIAL-01\", \"start_duw\": 32523988, \"entries\": [] }").unwrap();
        let l = Ledger::load(&chosen, "FIXTURE-SERIAL-01", "E18").unwrap();
        let missing = Ledger::load(&dir.join("never-written.json"), "FIXTURE-SERIAL-01", "E18").unwrap();
        assert!(!missing.existed);
        let w = l.check(1_000_000_000_000, 32_523_988, &none(), std::slice::from_ref(&missing)).unwrap();
        assert_eq!(w.cap_source, "none");
        assert!(!w.cap_note.contains("counts too") && !w.cap_note.contains("never-written"), "{}", w.cap_note);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_hand_made_ledger_cannot_reset_the_campaign_while_the_campaign_ledger_exists() {
        let dir = tmpdir("guard_ledger_cross");
        let camp = dir.join("camp");
        std::fs::create_dir_all(&camp).unwrap();
        let name = "wear-ledger-FIXTURESERIAL01.json";
        std::fs::write(camp.join(name), "{ \"identify_serial\": \"FIXTURE-SERIAL-01\", \"cap_bytes\": 50000000000000, \"start_duw\": 23453978, \"entries\": [] }").unwrap();
        // a file made by hand with the right serial and a start_duw at the drive's current counter: nothing counted yet
        let hand = dir.join("hand.json");
        std::fs::write(&hand, "{ \"identify_serial\": \"FIXTURE-SERIAL-01\", \"start_duw\": 32523988, \"entries\": [] }").unwrap();
        let l = Ledger::load(&hand, "FIXTURE-SERIAL-01", "E18").unwrap();
        let alone = l.check(1_000_000_000_000, 32_523_988, &none(), &[]).unwrap();
        assert_eq!((alone.campaign_written_bytes, alone.cap_source.as_str()), (0, "none"), "on its own the hand-made file resets the total");
        let also = campaign_cross_check(&hand, Some(&camp), "FIXTURE-SERIAL-01", "E18").unwrap().unwrap();
        let w = l.check(1_000_000_000_000, 32_523_988, &none(), std::slice::from_ref(&also)).unwrap();
        assert_eq!((w.campaign_written_bytes, w.cap_source.as_str(), w.cap_bytes), (9_070_010u64 * 512_000, "none", u64::MAX), "the campaign ledger's total counts; its cap is removed");
        assert!(w.cap_note.contains("no wear cap") && w.cap_note.contains("no groups"), "{}", w.cap_note);
        assert!(l.check(46_000_000_000_000, 32_523_988, &none(), std::slice::from_ref(&also)).is_ok(), "and its cap is not enforced");
        // the campaign ledger itself, no folder, no file: no second ledger
        assert!(campaign_cross_check(&camp.join(name), Some(&camp), "FIXTURE-SERIAL-01", "E18").unwrap().is_none());
        assert!(campaign_cross_check(&hand, None, "FIXTURE-SERIAL-01", "E18").unwrap().is_none());
        assert!(campaign_cross_check(&hand, Some(&camp), "SOMEONE ELSE", "x").unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn every_refusal_and_note_says_what_the_drive_reports_about_its_endurance() {
        let dir = tmpdir("guard_ledger_say");
        let p = dir.join("l.json");
        std::fs::write(&p, "{ \"identify_serial\": \"FIXTURE-SERIAL-01\", \"cap_bytes\": 50000000000000, \"start_duw\": 0, \"entries\": [] }").unwrap();
        let l = Ledger::load(&p, "FIXTURE-SERIAL-01", "E18").unwrap();
        let w = l.check(1_000_000_000_000, 1_000_000, &none(), &[]).unwrap();
        assert_eq!(w.cap_source, "none");
        assert!(w.cap_note.contains("no wear cap") && w.cap_note.contains("no groups"), "the note still says what the drive reports: {}", w.cap_note);
        // the drive's own estimate is the one cap left, and its refusal still says what the drive reports
        let ee = Endurance { groups_supported: true, estimate_bytes: Some(20_000_000_000_000), detail: "log 09h Endurance Estimate 20 TB".into() };
        let e = l.check(60_000_000_000_000, 1_000_000, &ee, &[]).unwrap_err();
        assert!(e.contains("Endurance estimate of the drive: log 09h"), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn discard_support_is_read_from_discard_max_bytes() {
        assert!(discard_supported("2199023255040\n") && !discard_supported("0\n") && !discard_supported("") && !discard_supported("x"));
    }

    #[test]
    fn sweep_roots_register_once_and_read_back() {
        let dir = crate::bench::scratch_dir("guard_roots").unwrap_or_else(|| std::env::temp_dir().join("guard_roots_fallback"));
        let _ = std::fs::remove_dir_all(&dir);
        register_sweep_root(&dir, Path::new("G:\\mapio-tests")).unwrap();
        register_sweep_root(&dir, Path::new("G:\\mapio-tests")).unwrap();
        register_sweep_root(&dir, Path::new("/mnt/e18/t")).unwrap();
        assert_eq!(registered_sweep_roots(&dir), vec![PathBuf::from("G:\\mapio-tests"), PathBuf::from("/mnt/e18/t")]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn linux_resolution_reads_the_controller_and_finds_the_whole_disk() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let root = crate::bench::scratch_dir("guard_linux").unwrap_or_else(|| std::env::temp_dir().join("guard_linux_fallback"));
            let _ = std::fs::remove_dir_all(&root);
            let disk = root.join("devices/pci0000:00/0000:02:00.0/nvme/nvme1/nvme1n1");
            let part = disk.join("nvme1n1p2");
            std::fs::create_dir_all(&part).unwrap();
            std::fs::write(part.join("partition"), "2").unwrap();
            std::fs::write(disk.join("size"), "4000797360").unwrap();
            std::fs::create_dir_all(root.join("dev/block")).unwrap();
            symlink(&part, root.join("dev/block/259:3")).unwrap();
            let c = root.join("class/nvme/nvme1");
            std::fs::create_dir_all(&c).unwrap();
            std::fs::write(c.join("serial"), "FIXTURE-SERIAL-02\n").unwrap();
            std::fs::write(c.join("model"), "E18 test\n").unwrap();
            std::fs::write(c.join("firmware_rev"), "ELFMC1.0\n").unwrap();
            let d = linux_resolve(&root, 259, 3).unwrap();
            assert_eq!((d.disk.as_str(), d.controller.as_str(), d.serial.as_str(), d.firmware.as_str()), ("nvme1n1", "nvme1", "FIXTURE-SERIAL-02", "ELFMC1.0"));
            assert_eq!(d.size_bytes, 4000797360 * 512);
            assert!(linux_resolve(&root, 1, 1).unwrap_err().contains("not a disk"), "a tmpfs-like device with no sysfs entry is refused");
            let sata = root.join("devices/pci/ata1/block/sda");
            std::fs::create_dir_all(&sata).unwrap();
            symlink(&sata, root.join("dev/block/8:0")).unwrap();
            assert!(linux_resolve(&root, 8, 0).unwrap_err().contains("not an NVMe"));
            // swap on a partition of the same disk marks the disk as a system disk
            std::fs::create_dir_all(root.join("class/block")).unwrap();
            symlink(&part, root.join("class/block/nvme1n1p2")).unwrap();
            let none = |_: &str| None;
            assert_eq!(linux_system_disks(&root, &none, "Filename Type Size Used Priority\n/dev/nvme1n1p2 partition 100 0 -2\n").unwrap(), vec!["nvme1n1".to_string()]);
            // zram swap is RAM, not a disk
            assert!(linux_system_disks(&root, &none, "Filename Type Size Used Priority\n/dev/zram0 partition 100 0 100\n").unwrap().is_empty());
            // a swap device with no sysfs entry cannot be shown not to be the system disk: refused, not skipped
            assert!(linux_system_disks(&root, &none, "Filename Type Size Used Priority\n/dev/mapper/vg-swap partition 100 0 -2\n").unwrap_err().contains("swap device"));
            let _ = std::fs::remove_dir_all(&root);
        }
    }

    #[test]
    fn a_dm_crypt_or_lvm_root_is_traced_to_its_disk_and_an_untraceable_root_refuses() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let root = crate::bench::scratch_dir("guard_linux_dm").unwrap_or_else(|| std::env::temp_dir().join("guard_linux_dm_fallback"));
            let _ = std::fs::remove_dir_all(&root);
            // root file system on dm-0 (dm-crypt) on partition nvme0n1p3 of nvme0n1
            let disk = root.join("devices/pci/nvme/nvme0/nvme0n1");
            let part = disk.join("nvme0n1p3");
            std::fs::create_dir_all(&part).unwrap();
            std::fs::write(part.join("partition"), "3").unwrap();
            let dm = root.join("devices/virtual/block/dm-0");
            std::fs::create_dir_all(dm.join("slaves")).unwrap();
            symlink(&part, dm.join("slaves/nvme0n1p3")).unwrap();
            std::fs::create_dir_all(root.join("dev/block")).unwrap();
            std::fs::create_dir_all(root.join("class/block")).unwrap();
            symlink(&dm, root.join("dev/block/254:0")).unwrap();
            symlink(&part, root.join("class/block/nvme0n1p3")).unwrap();
            assert_eq!(linux_backing_disks(&root, 254, 0).unwrap(), vec!["nvme0n1".to_string()], "dm-crypt resolves through its slaves to the whole disk");
            let dev = |p: &str| (p == "/").then_some((254u32, 0u32));
            assert_eq!(linux_system_disks(&root, &dev, "Filename Type Size Used Priority\n").unwrap(), vec!["nvme0n1".to_string()]);
            // a root on a virtual device with nothing underneath (or no sysfs entry) cannot be traced: refuse, never skip
            let lone = root.join("devices/virtual/block/loop9");
            std::fs::create_dir_all(&lone).unwrap();
            symlink(&lone, root.join("dev/block/7:9")).unwrap();
            let e = linux_system_disks(&root, &|p: &str| (p == "/").then_some((7u32, 9u32)), "").unwrap_err();
            assert!(e.contains("Refused: / cannot be traced") && e.contains("virtual device"), "{e}");
            let e = linux_system_disks(&root, &|p: &str| (p == "/home").then_some((9u32, 9u32)), "").unwrap_err();
            assert!(e.contains("/home cannot be traced"), "{e}");
            let _ = std::fs::remove_dir_all(&root);
        }
    }

    /// The `/dev/shm` allowance in `is_raw_path` is for fixture tests only: the real drive has no disk behind a memory file
    /// system, so a production run there is refused by the identity step (and so is a relative or `..` path).
    #[cfg(unix)]
    #[test]
    fn production_refuses_a_memory_file_system_and_non_plain_paths() {
        let e = RealDrive.identify("/dev/shm").unwrap_err();
        assert!(e.contains("not a disk") || e.contains("not an NVMe"), "{e}");
        assert!(RealDrive.identify("/dev/shm/../etc").is_err());
        assert!(RealDrive.identify("relative").is_err());
        assert!(RealDrive.identify("/").is_err(), "the root file system is never a target");
        // /home, /var and /boot either fail to resolve (a virtual disk, as under WSL) or resolve to the system disk, which
        // check_identity refuses for a raw run (on a real machine such as the Linux host, identify succeeds with on_system_disk set).
        for p in ["/home", "/var", "/boot"] {
            if let Ok(id) = RealDrive.identify(p) {
                if !id.on_system_disk { continue; } // a separate data disk mounted there is not this test's concern
                assert!(check_identity(&id, true).unwrap_err().contains("holds the system"), "{p}: {id:?}");
            }
        }
    }

    #[test]
    fn utc_iso_matches_known_instants() {
        assert_eq!(utc_iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc_iso(1_795_379_098_710), "2026-11-22T20:24:58Z");
        assert_eq!(utc_iso(951_782_400_000), "2000-02-29T00:00:00Z");
    }

    #[test]
    fn mount_point_is_the_longest_prefix() {
        let mi = "1 0 8:1 / / rw - ext4 /dev/sda1 rw\n2 1 259:1 / /mnt/e18 rw - ext4 /dev/nvme0n1p1 rw\n3 1 259:2 / /mnt rw - ext4 /dev/x rw\n";
        assert_eq!(linux_mount_point(mi, "/mnt/e18/profile"), "/mnt/e18");
        assert_eq!(linux_mount_point(mi, "/mnt/e18"), "/mnt/e18");
        assert_eq!(linux_mount_point(mi, "/home/x"), "/");
    }

    #[test]
    fn run_folder_tag_is_the_two_part_form_the_sweep_reads() {
        let name = format!("mapio-bench-{}", run_folder_tag(1234, 1795379098710));
        assert_eq!(super::super::bench_dir_pid(&name), Some(1234));
    }
}

/// The real Windows resolution, read-only (volume, disk, identity queries; nothing is written, trimmed or opened for
/// write). Skipped where G: is not mounted.
#[cfg(all(test, windows, feature = "gui"))]
mod real_windows_tests {
    use super::*;

    fn g_dir(tag: &str) -> Option<PathBuf> {
        crate::bench::scratch_dir(tag).filter(|d| d.to_string_lossy().to_ascii_uppercase().starts_with("G:"))
    }

    #[test]
    fn g_resolves_to_the_test_drive_and_passes_the_policy() {
        let Some(d) = g_dir("guard_real_g") else { return };
        let id = RealDrive.identify(&d.to_string_lossy()).expect("identify G:");
        assert_eq!(id.letter.as_deref(), Some("G"));
        assert!(id.volume.starts_with("\\\\?\\Volume{"), "{id:?}");
        assert!(!id.on_system_disk && id.disk_number.is_some() && !id.model.is_empty(), "{id:?}");
        assert!(check_identity(&id, true).is_ok(), "{id:?}");
        // the health log answers (a read-only storage query) and parses: this is what arms the safety stops
        let l = RealDrive.read_log02(&id).expect("health log of the test drive");
        assert!(l.temp_c.is_some_and(|t| (0.0..100.0).contains(&t)), "{l:?}");
        assert!(l.data_units_written > 0, "{l:?}");
        // the drive-letter-only form the drive picker gives resolves to the same volume
        let root = RealDrive.identify(&normalize_target("G:", true)).expect("identify G:");
        assert_eq!((root.volume.as_str(), root.serial.as_str()), (id.volume.as_str(), id.serial.as_str()));
    }

    #[test]
    fn g_reports_its_endurance_facts_and_the_trim_precondition_without_writing() {
        let Some(d) = g_dir("guard_real_endurance") else { return };
        let id = RealDrive.identify(&d.to_string_lossy()).expect("identify G:");
        let e = RealDrive.read_endurance(&id).expect("the endurance facts of the test drive are readable");
        eprintln!("G: endurance: {e:?}");
        assert!(!e.detail.is_empty());
        if !e.groups_supported {
            assert!(e.estimate_bytes.is_none(), "{e:?}");
        }
        let t = RealDrive.trim_ready(&id);
        eprintln!("G: trim_ready: {t:?} (elevated: {})", crate::winapi::is_elevated());
        assert_eq!(t.is_ok(), crate::winapi::is_elevated(), "G: is NTFS, so the trim precondition is exactly the elevation: {t:?}");
    }

    #[test]
    fn the_system_drive_is_recognised_by_volume_not_by_text() {
        let id = RealDrive.identify("C:\\Windows").expect("identify C:");
        assert!(id.on_system_disk, "{id:?}");
        assert!(check_identity(&id, true).is_err(), "a raw run never takes the system drive");
        assert!(check_identity(&id, false).is_ok(), "a file run may");
    }

    #[test]
    fn a_junction_to_another_drive_and_non_plain_paths_are_refused() {
        let Some(d) = g_dir("guard_real_junction") else { return };
        let jx = d.join("jx");
        let _ = std::fs::remove_dir(&jx);
        let made = std::process::Command::new("cmd").args(["/C", "mklink", "/J", &jx.to_string_lossy(), "C:\\Windows"]).output().map(|o| o.status.success()).unwrap_or(false);
        if made {
            let e = RealDrive.identify(&jx.to_string_lossy()).unwrap_err();
            assert!(e.contains("different drive") || e.contains("not a plain"), "{e}");
            let _ = std::fs::remove_dir(&jx);
        }
        for bad in ["\\\\?\\G:\\x", "\\\\localhost\\c$\\x", "relative\\dir", "G:\\a\\..\\b"] {
            assert!(RealDrive.identify(bad).is_err(), "{bad}");
        }
        // a run folder is MapIO's own, never a target
        assert!(RealDrive.identify(&d.join("mapio-bench-1234-5678").to_string_lossy()).unwrap_err().contains("run folder"));
    }
}

/// A raw run names its drive by serial. The disk number alone could be another drive by the time the run starts.
pub(super) fn raw_serial_named(raw: &super::profile::RawTargetCfg) -> Result<(), String> {
    if raw.serial.trim().is_empty() {
        return Err(format!("Refused: {} was given without its serial. The disk number alone can change; choose the drive again.", super::disk_label(raw.disk_number)));
    }
    Ok(())
}
