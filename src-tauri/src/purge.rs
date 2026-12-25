//! Purge before a SNIA PTS 2.0.2 test (spec 3.2: "NVMe: FORMAT namespace" is a valid Purge; the method is
//! reported). The Windows vendor-tunnel Format path uses Security Send/Receive because StorNVMe refuses Format NVM
//! through IOCTL_STORAGE_PROTOCOL_COMMAND in full Windows and does not
//! translate SCSI FORMAT UNIT).
//!
//! The tested controller (PCI 1987h) accepts admin commands wrapped in a vendor-specific security protocol,
//! which StorNVMe passes as NVMe Security Send/Receive:
//! - IOCTL_SCSI_PASS_THROUGH on \\.\PhysicalDriveN with SECURITY PROTOCOL OUT (B5h) / IN (A2h), protocol FEh.
//! - SPSP C0h OUT 64 bytes: a command block (submission-entry layout, vendor opcode D0h/D2h, CRC-16/XMODEM of the
//!   block with bytes 62-63 zero, stored high byte first at 62-63).
//! - SPSP C1h OUT carries 512 zero bytes as its data and starts the Format (the round returns when the Format is done);
//!   SPSP C2h IN 4096 bytes is the data phase of a read; SPSP C3h IN 16 bytes is the completion (all zero = ok).
//! - Sequence: check (D0h), vendor info read (D2h), check, then D0h with CDW12 = 80FFh (Format
//!   NVM), CDW13 = 1, CDW14 = Format CDW10 (SES 1 user data erase, LBAF). The block's NSID field
//!   (bytes 4 to 7) is 0; the namespace is reached through the controller, with NN == 1 and the CMIC gate.
//!
//! Gates, all before anything is sent: the caller has already passed the raw gate (Get-Disk serial
//! typed by the user, not boot/system/paging, no formatted volume). Here: Identify Controller vendor 1987h, firmware
//! in OFFERED_FIRMWARE, Format and Security Send/Receive supported, not a shared controller, exactly one namespace;
//! Identify Namespace 1 at an LBA format in TESTED_LBAF with no metadata and no protection information (the sector
//! size never changes); the vendor info page names the PS5018 and the Identify firmware; optional Identify serial
//! match. The disk is taken offline (not persistent) for the Format and brought back online after.

use serde::{Deserialize, Serialize};

pub mod sanitize;
pub use sanitize::SanitizeAction;

pub const TESTED_VID: u16 = 0x1987;
/// The firmware this route is offered for.
pub const OFFERED_FIRMWARE: [&str; 2] = ["EIFM31.2", "EIFG31.3"];
/// The firmware on which this route has erased a real drive that then read back as erased. On any other offered firmware the
/// erase carries the experimental label.
const PROVEN_FIRMWARE: [&str; 1] = ["EIFM31.2"];
pub const TESTED_LBAF: [u8; 2] = [0, 1];
/// The LBA formats a purge may change TO. Each Format command block sets bytes 56-59 to
/// 16*MS + 32*PI + 256*PIL + 512*SES + LBAF, and its check is CRC-16/XMODEM (poly 0x1021, init 0, no reflection) over
/// all 64 bytes with 62-63 zero, stored big-endian.
/// The run is offline under the OfflineGuard and the change is verified before the disk goes online.
pub const CHANGE_TARGETS: [u8; 2] = [0, 1];
pub const CONTROLLER_PART: &str = "PS5018";

/// CRC-16/XMODEM over the 64-byte block with bytes 62-63 zero.
pub fn tunnel_check(src: &[u8; 64]) -> u16 {
    let mut b = *src;
    b[62] = 0;
    b[63] = 0;
    let mut c: u32 = 0;
    for v in b {
        c ^= u32::from(v) << 8;
        for _ in 0..8 {
            c = if c & 0x8000 != 0 { (c << 1) ^ 0x1021 } else { c << 1 } & 0xffff;
        }
    }
    c as u16
}

pub fn with_check(mut b: [u8; 64]) -> [u8; 64] {
    let c = tunnel_check(&b);
    b[62..64].copy_from_slice(&c.to_be_bytes());
    b
}

/// Format NVM through the tunnel at `lbaf`: only an LBA format this route has run at (never a sector-size change).
pub fn format_block(lbaf: u8) -> Result<[u8; 64], String> {
    if !TESTED_LBAF.contains(&lbaf) {
        return Err(format!("LBA format {lbaf}: this route has run at LBA formats 0 and 1 only"));
    }
    let mut b = [0u8; 64];
    b[0] = 0xd0;
    b[48..52].copy_from_slice(&0x80ffu32.to_le_bytes());
    b[52..56].copy_from_slice(&1u32.to_le_bytes());
    b[56..60].copy_from_slice(&(0x200u32 | u32::from(lbaf)).to_le_bytes());
    Ok(with_check(b))
}

pub fn check_block() -> [u8; 64] {
    let mut b = [0u8; 64];
    b[0] = 0xd0;
    b[52..56].copy_from_slice(&[0x6f, 0xfe, 0xef, 0xfa]);
    b[62] = 0x91;
    b[63] = 0xd2;
    b
}

pub fn info_block() -> [u8; 64] {
    let mut b = [0u8; 64];
    b[0] = 0xd2;
    b[41] = 0x04;
    b[48] = 0x80;
    b[62] = 0x72;
    b[63] = 0x09;
    b
}

/// SECURITY PROTOCOL OUT (B5h) / IN (A2h), 12-byte CDB: protocol FEh, SPSP (big-endian 16), length (big-endian 32).
pub fn tunnel_cdb(out: bool, spsp: u16, length: u32) -> [u8; 12] {
    let mut c = [0u8; 12];
    c[0] = if out { 0xb5 } else { 0xa2 };
    c[1] = 0xfe;
    c[2..4].copy_from_slice(&spsp.to_be_bytes());
    c[6..10].copy_from_slice(&length.to_be_bytes());
    c
}

/// What Identify said, decoded from the 4 KiB Identify Controller and Namespace pages.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Ident {
    pub vid: u16,
    pub serial: String,
    pub model: String,
    pub firmware: String,
    pub oacs: u16,
    pub cmic: u8,
    pub nn: u32,
    pub lbaf: u8,
    pub flbas: u8,
    pub metadata_bytes: u16,
    pub dps: u8,
}

pub fn decode_ident(ctrl: &[u8], ns: &[u8]) -> Option<Ident> {
    if ctrl.len() < 4096 || ns.len() < 4096 {
        return None;
    }
    let s = |a: usize, n: usize| String::from_utf8_lossy(&ctrl[a..a + n]).trim().to_string();
    let flbas = ns[26];
    let lbaf = (flbas & 0x0f) | ((flbas >> 1) & 0x30);
    let lf = 128 + 4 * usize::from(lbaf);
    Some(Ident {
        vid: u16::from_le_bytes([ctrl[0], ctrl[1]]),
        serial: s(4, 20),
        model: s(24, 40),
        firmware: s(64, 8),
        oacs: u16::from_le_bytes([ctrl[256], ctrl[257]]),
        cmic: ctrl[76],
        nn: u32::from_le_bytes(ctrl[516..520].try_into().ok()?),
        lbaf,
        flbas,
        metadata_bytes: u16::from_le_bytes([ns[lf], ns[lf + 1]]),
        dps: ns[29],
    })
}

/// Every refusal before anything is sent.
pub fn gate(id: &Ident, expect_identify_serial: Option<&str>) -> Result<(), String> {
    let norm = crate::probe::serial_guard::normalize_serial;
    if let Some(why) = empty_serial_refusal(id, expect_identify_serial) {
        return Err(why);
    }
    if let Some(want) = expect_identify_serial {
        if norm(want) != norm(&id.serial) {
            return Err(format!("Refused: Identify reports serial '{}', expected '{want}'.", id.serial));
        }
    }
    if id.vid != TESTED_VID {
        return Err(format!("Refused: this secure erase route is only available for the one controller type it was tested with; this drive reports PCI vendor {:04x}h.", id.vid));
    }
    if !OFFERED_FIRMWARE.contains(&id.firmware.as_str()) {
        return Err(format!("Refused: firmware {} has not been tested with this secure erase route.", id.firmware));
    }
    if id.cmic & 2 != 0 {
        return Err("Refused: shared controller (CMIC bit 1); the scope of the erase is not established.".into());
    }
    if id.oacs & 2 == 0 || id.oacs & 1 == 0 {
        return Err("Refused: the drive does not report command 80h (secure erase) and Security Send/Receive.".into());
    }
    if id.nn != 1 {
        return Err(format!("Refused: {} namespaces; this route formats namespace 1 only.", id.nn));
    }
    if !TESTED_LBAF.contains(&id.lbaf) || id.flbas & 0x60 != 0 {
        return Err(format!("Refused: current LBA format {} is not one this route has run at (0, 1).", id.lbaf));
    }
    if id.metadata_bytes != 0 {
        return Err("Refused: the current LBA format carries metadata bytes.".into());
    }
    if id.dps & 7 != 0 {
        return Err("Refused: end-to-end protection information is enabled.".into());
    }
    Ok(())
}

/// The vendor info page must name the controller and carry the Identify firmware revision.
pub fn check_info_page(page: &[u8], firmware: &str) -> Result<(), String> {
    let text: String = page.iter().map(|&b| if (0x20..0x7f).contains(&b) { b as char } else { ' ' }).collect();
    if !text.contains(CONTROLLER_PART) {
        return Err(format!("Refused: the vendor info page does not name the {CONTROLLER_PART} controller."));
    }
    if !text.contains(firmware) {
        return Err("Refused: the vendor info page does not carry the Identify firmware revision.".into());
    }
    Ok(())
}

/// The data size in bytes of LBA format `target` in an Identify Namespace page, when this route may format to it: one of
/// TESTED_LBAF, listed by the namespace (NLBAF, byte 25), no metadata and a data size of 512 B to 64 KiB.
pub fn lba_format_target(ns: &[u8], target: u8) -> Result<u32, String> {
    lba_format_target_in(ns, target, &CHANGE_TARGETS)
}

/// `lba_format_target` with the allowed set given (the set is CHANGE_TARGETS in production).
pub fn lba_format_target_in(ns: &[u8], target: u8, allowed: &[u8]) -> Result<u32, String> {
    if !TESTED_LBAF.contains(&target) {
        return Err(format!("LBA format {target}: this route has run at LBA formats 0 and 1 only"));
    }
    if !allowed.contains(&target) {
        return Err(format!("LBA format {target} is not an allowed change target; no erase was sent"));
    }
    if ns.len() < 4096 {
        return Err("Identify Namespace page too short".into());
    }
    if target > ns[25] {
        return Err(format!("LBA format {target} is not offered by the namespace (it lists {})", u32::from(ns[25]) + 1));
    }
    let at = 128 + 4 * usize::from(target);
    let ms = u16::from_le_bytes([ns[at], ns[at + 1]]);
    let lbads = ns[at + 2];
    if ms != 0 {
        return Err(format!("LBA format {target} carries {ms} bytes of metadata; this route formats only to formats without metadata"));
    }
    if !(9..=16).contains(&lbads) {
        return Err(format!("LBA format {target} has an unusable data size (2^{lbads})"));
    }
    Ok(1u32 << lbads)
}

/// (take the disk offline for the Format, bring it online after). When the run already holds the disk offline (its OfflineGuard),
/// the purge toggles nothing: the disk stays offline from the lock to the run's end.
pub fn offline_plan(run_holds_disk: bool) -> (bool, bool) {
    (!run_holds_disk, !run_holds_disk)
}

/// What Identify Namespace says after the Format: (LBA format now, data size in bytes), checked against what was asked.
/// `before` is the format before; `asked` the requested one (None = keep). An error names the drive state.
pub fn readback_outcome(ns: &[u8], before: u8, asked: Option<u8>) -> Result<(u8, u32), String> {
    if ns.len() < 4096 {
        return Err("Identify Namespace read back too short".into());
    }
    let flbas = ns[26];
    let now = (flbas & 0x0f) | ((flbas >> 1) & 0x30);
    let lbads = ns[128 + 4 * usize::from(now) + 2];
    if !(9..=16).contains(&lbads) {
        return Err(format!("Identify reports LBA format {now} with an unusable data size (2^{lbads})"));
    }
    let want = asked.unwrap_or(before);
    if now != want {
        return Err(format!("Identify reports LBA format {now} ({} bytes), not the {want} that was asked", 1u32 << lbads));
    }
    Ok((now, 1u32 << lbads))
}

/// The refusal of a purge that has no coordinator hold to check the disk against (the in-send gate could not run). Nothing is sent.
pub(crate) const NO_HOLD_REFUSAL: &str = "Refused: the purge has no hold on the disk, so its send gate cannot run. No erase was sent.";

/// A purge failure and whether a Format (or Sanitize) command may have reached the drive. After one was sent the drive's state is
/// unknown: the run must keep the disk offline (never restore it online) until someone has checked it.
#[derive(Clone, Debug, PartialEq)]
pub struct PurgeError {
    pub msg: String,
    pub format_sent: bool,
    /// The command that may have been sent was a Sanitize (not a Format): the hold and every text say so.
    pub sanitize: bool,
}
/// Converts a text into a PRE-SEND error (`format_sent: false`). Use it only for a refusal made before any command reached the
/// drive. Every error after the Format round is built with `format_sent: true` written out (see the admin core's readback and
/// the test `every_error_after_the_format_round_carries_format_sent`), so a `?` on a text never reaches that path.
impl From<String> for PurgeError {
    fn from(msg: String) -> Self {
        PurgeError { msg, format_sent: false, sanitize: false }
    }
}
/// The same pre-send conversion as `From<String>`.
impl From<&str> for PurgeError {
    fn from(msg: &str) -> Self {
        PurgeError { msg: msg.to_string(), format_sent: false, sanitize: false }
    }
}
impl crate::bench::format_hold::HoldNote for PurgeError {
    fn with_note(mut self, note: &str) -> Self {
        self.msg = format!("{} {note}", self.msg);
        self
    }
}

/// The in-send gate for tests that need no device hold: it passes.
#[cfg(test)]
pub(crate) fn no_send_gate() -> Result<(), String> {
    Ok(())
}
impl std::fmt::Display for PurgeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.msg)
    }
}

/// A requested target LBA format must be one with a known format block, whether or not it equals the current one.
pub fn check_requested_target(target: u8) -> Result<(), String> {
    if CHANGE_TARGETS.contains(&target) {
        Ok(())
    } else {
        Err(format!("Refused: LBA format {target} is not supported; only {CHANGE_TARGETS:?} may be requested."))
    }
}

/// A platform with no purge route: a PTS run must fail on it, never continue unpurged.
pub const NOT_BUILT_MSG: &str = "Purge is not built for this platform yet, so a PTS run cannot start (it never continues unpurged).";

/// Only a refusal made before anything was sent (an untested drive) lets a PTS run continue unpurged and listed as a deviation.
pub fn purge_failure_continues(e: &PurgeError) -> bool {
    !e.format_sent && e.msg.starts_with("Refused:")
}

/// The last gate before a disk whose sector size changed goes online: the serial is the formatted drive's and the sector size is
/// what the Format asked for, as read after the rescan.
pub fn online_decision(want_bytes: u32, serial_matches: bool, reported_bytes: Option<u32>) -> Result<(), String> {
    if !serial_matches {
        return Err("the serial read after the rescan is not the formatted drive's".into());
    }
    match reported_bytes {
        Some(b) if b == want_bytes => Ok(()),
        Some(b) => Err(format!("the rescan reports {b}-byte sectors, not the {want_bytes} the secure erase set")),
        None => Err("the sector size could not be read after the rescan".into()),
    }
}

/// What the purge did, for the PTS report (spec: "The Test Operator shall report what method of Purge was used").
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
pub struct PurgeRecord {
    pub method: String,
    pub identify_serial: String,
    pub model: String,
    pub firmware: String,
    pub lba_format: u8,
    /// The LBA format the drive had before this purge changed it (None = the purge kept the format).
    #[serde(default)]
    pub lba_format_before: Option<u8>,
    /// The data size (bytes) of the LBA format the purge asked for when it changed the format; 0 = not changed.
    #[serde(default)]
    pub sector_bytes_after: u32,
    pub seconds: f64,
    /// Every tunnel completion (hex); all zero on success.
    pub completions: Vec<String>,
    /// The drive's own estimate for this erase, seconds; None when it gives none.
    #[serde(default)]
    pub estimate_s: Option<u32>,
    /// Set while this erase was not yet proven on a real drive on the system it ran on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub experimental: Option<String>,
}

impl PurgeRecord {
    /// The plain name of the erase, without the command behind it.
    pub fn plain_name(&self) -> &str {
        self.method.split(':').next().unwrap_or("NVMe secure erase")
    }
    /// What the drive's own estimate leaves after the time the erase took. A drive can report done first and work on after it.
    pub fn estimate_left_s(&self) -> u32 {
        self.estimate_s.map_or(0, |e| e.saturating_sub(self.seconds as u32))
    }
}

/// Preflight result: the drive identity, the guard verdict, and whether a volatile write cache is present.
pub type Preflight = Result<(Ident, Result<(), String>, Option<bool>), String>;

/// Read only: Identify both pages, run every gate that needs no tunnel round, and read the volatile write cache
/// (Get Features 06h). Returns the decoded identity, the gate verdict and the cache state (None = not read).
#[cfg(windows)]
pub fn preflight(disk_number: u32, expect_identify_serial: Option<&str>) -> crate::purge::Preflight {
    win::preflight(disk_number, expect_identify_serial)
}
#[cfg(target_os = "linux")]
pub fn preflight(disk_number: u32, expect_identify_serial: Option<&str>) -> crate::purge::Preflight {
    linux_dev::preflight(disk_number, expect_identify_serial)
}
#[cfg(not(any(windows, target_os = "linux")))]
pub fn preflight(_disk_number: u32, _expect_identify_serial: Option<&str>) -> crate::purge::Preflight {
    Err("not built for this platform yet".into())
}

/// Set the volatile write cache (Set Features 06h, CDW11 bit 0) and read it back. Microsoft documents
/// IOCTL_STORAGE_SET_PROPERTY Set Features only for thermal management, so a refusal is expected on some drivers:
/// the caller then records the state it could not change. Not saved (SV = 0): a power cycle restores the drive's own.
#[cfg(windows)]
pub fn set_vwc(disk_number: u32, on: bool) -> Result<bool, String> {
    win::set_vwc(disk_number, on)
}
#[cfg(target_os = "linux")]
pub fn set_vwc(disk_number: u32, on: bool) -> Result<bool, String> {
    linux_dev::set_vwc(disk_number, on)
}
#[cfg(not(any(windows, target_os = "linux")))]
pub fn set_vwc(_disk_number: u32, _on: bool) -> Result<bool, String> {
    Err("not built for this platform yet".into())
}

/// Restores the write cache to what it was when dropped (every exit path of a run).
pub struct VwcRestore {
    pub identify_serial: String,
    pub disk_number: u32,
    pub original: bool,
}
impl Drop for VwcRestore {
    fn drop(&mut self) {
        let _ = set_vwc_if_gated(|| identity_gate(self.disk_number, &self.identify_serial), || set_vwc(self.disk_number, self.original));
    }
}

/// STORAGE_PROPERTY_SET + STORAGE_PROTOCOL_SPECIFIC_DATA_EXT for an NVMe Set Features (no data buffer).
pub fn set_feature_buffer(property_id: u32, fid: u32, cdw11: u32) -> Vec<u8> {
    let mut b = vec![0u8; 8 + 68];
    b[0..4].copy_from_slice(&property_id.to_le_bytes());
    // SetType PropertyStandardSet = 0 at 4.
    let w = |b: &mut Vec<u8>, at: usize, v: u32| b[8 + at..8 + at + 4].copy_from_slice(&v.to_le_bytes());
    w(&mut b, 0, 3); // ProtocolTypeNvme
    w(&mut b, 4, 3); // NVMeDataTypeFeature
    w(&mut b, 8, fid); // ProtocolDataValue
    w(&mut b, 12, cdw11); // ProtocolDataSubValue -> CDW11
    b
}

/// NVMe SMART / Health log (02h), the fields a test report needs. Read only.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
pub struct HealthLog {
    pub critical_warning: u8,
    pub temperature_c: f64,
    pub available_spare_pct: u8,
    pub percent_used: u8,
    pub data_read_bytes: f64,
    pub data_written_bytes: f64,
    pub host_read_commands: f64,
    pub host_write_commands: f64,
    pub media_errors: f64,
    pub error_log_entries: f64,
    pub warning_temp_minutes: u32,
    pub critical_temp_minutes: u32,
    /// Thermal management temperature 1 / 2 transition counts (TMT1/TMT2: light and heavy throttling).
    pub thermal_throttle_events: [u32; 2],
    pub thermal_throttle_secs: [u32; 2],
}

pub fn decode_health(d: &[u8]) -> Option<HealthLog> {
    if d.len() < 512 {
        return None;
    }
    let u16_ = |a: usize| u16::from_le_bytes([d[a], d[a + 1]]);
    let u32_ = |a: usize| u32::from_le_bytes(d[a..a + 4].try_into().unwrap());
    let u128_ = |a: usize| u64::from_le_bytes(d[a..a + 8].try_into().unwrap()) as f64 + u64::from_le_bytes(d[a + 8..a + 16].try_into().unwrap()) as f64 * 18_446_744_073_709_551_616.0;
    let k = u16_(1);
    Some(HealthLog {
        critical_warning: d[0],
        temperature_c: if k > 0 { f64::from(k) - 273.15 } else { f64::NAN },
        available_spare_pct: d[3],
        percent_used: d[5],
        data_read_bytes: u128_(32) * 512_000.0,
        data_written_bytes: u128_(48) * 512_000.0,
        host_read_commands: u128_(64),
        host_write_commands: u128_(80),
        media_errors: u128_(160),
        error_log_entries: u128_(176),
        warning_temp_minutes: u32_(192),
        critical_temp_minutes: u32_(196),
        thermal_throttle_events: [u32_(216), u32_(220)],
        thermal_throttle_secs: [u32_(224), u32_(228)],
    })
}

#[cfg(windows)]
pub fn health_read(disk_number: u32) -> Result<HealthLog, String> {
    win::health_read(disk_number)
}
#[cfg(target_os = "linux")]
pub fn health_read(disk_number: u32) -> Result<HealthLog, String> {
    linux_dev::health_read(disk_number)
}
#[cfg(not(any(windows, target_os = "linux")))]
pub fn health_read(_disk_number: u32) -> Result<HealthLog, String> {
    Err(NOT_BUILT_MSG.into())
}

/// `health_read` for a caller that records an unread log as absent.
pub fn health(disk_number: u32) -> Option<HealthLog> {
    health_read(disk_number).ok()
}

// ---- NVMe secure erase by Sanitize (block or crypto erase) ----
// Full Windows refuses NVMe Sanitize through IOCTL_STORAGE_PROTOCOL_COMMAND (Win32 317), so on Windows it goes out as SCSI
// SANITIZE, which StorNVMe translates to NVMe Sanitize (see `sanitize`). It acts on the whole NVM subsystem (NVMe Base 2.4
// 8.1.27), and its end is judged by the Sanitize Status log (81h). A "Refused:" result means nothing was erased; every other
// failure stops the run and keeps the disk offline.

/// Windows 11 (build 22000): the first client build whose StorNVMe translates SCSI SANITIZE.
pub const SANITIZE_MIN_BUILD: u32 = 22000;

/// NVMe Sanitize (admin 84h): CDW10 SANACT, everything else 0. A 64-byte submission entry.
pub fn sanitize_sqe(action: SanitizeAction) -> [u8; 64] {
    let mut e = [0u8; 64];
    e[0] = 0x84;
    e[40..44].copy_from_slice(&action.sanact().to_le_bytes()); // CDW10
    e
}

/// The Sanitize Status log (81h) fields this purge reads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SanitizeReading {
    /// SPROG: progress, n/65536.
    pub sprog: u16,
    /// SSTAT bits 2:0: 0 never sanitized, 1 completed, 2 in progress, 3 failed, 4 a Sanitize that asked for No-Deallocate completed, and the blocks were deallocated anyway. MapIO never asks for that.
    pub sos: u8,
    /// SSTAT bit 8, Global Data Erased: no user data written since the last sanitize or manufacture.
    pub gde: bool,
    /// SCDW10 of the last Sanitize the drive accepted.
    pub scdw10: u32,
    /// Estimated block-erase time in seconds (bytes 12-15); None when the drive does not report it (FFFFFFFFh).
    pub est_block_secs: Option<u32>,
    /// Estimated crypto-erase time in seconds (bytes 16-19); None when not reported.
    #[serde(default)]
    pub est_crypto_secs: Option<u32>,
}

pub fn decode_sanitize_log(d: &[u8]) -> Option<SanitizeReading> {
    if d.len() < 20 {
        return None;
    }
    let sstat = u16::from_le_bytes([d[2], d[3]]);
    let est = u32::from_le_bytes(d[12..16].try_into().ok()?);
    let est_crypto = u32::from_le_bytes(d[16..20].try_into().ok()?);
    Some(SanitizeReading {
        sprog: u16::from_le_bytes([d[0], d[1]]),
        sos: (sstat & 7) as u8,
        gde: sstat & 0x100 != 0,
        scdw10: u32::from_le_bytes(d[4..8].try_into().ok()?),
        est_block_secs: (est != u32::MAX).then_some(est),
        est_crypto_secs: (est_crypto != u32::MAX).then_some(est_crypto),
    })
}

/// How long to wait for the sanitize: 3x the drive's estimate plus 10 min, capped at 48 h; 24 h without an estimate.
pub fn sanitize_time_limit_secs(r: &SanitizeReading) -> u64 {
    match r.est_block_secs {
        Some(e) => (u64::from(e) * 3 + 600).min(48 * 3600),
        None => 24 * 3600,
    }
}

/// Classifies the IOCTL result for the command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProtocolForm {
    /// ReturnStatus 1 (STORAGE_PROTOCOL_STATUS_SUCCESS).
    Success,
    /// ReturnStatus 3 or FFh: Windows did not pass the command (names per winioctl.h not re-checked).
    Rejected,
    /// Anything else: the outcome is not known from the IOCTL alone.
    Transport,
}

pub fn classify_protocol(ioctl_ok: bool, return_status: Option<u32>) -> ProtocolForm {
    match (ioctl_ok, return_status) {
        (true, Some(1)) => ProtocolForm::Success,
        (true, Some(3 | 0xff)) => ProtocolForm::Rejected,
        _ => ProtocolForm::Transport,
    }
}

/// Drives whose erase call Windows has not returned yet, by Identify serial. The call can still reset the controller.
#[cfg(any(windows, test))]
static PENDING: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// On from just before the send until the call returns, whoever still waits for it.
#[cfg(any(windows, test))]
pub(crate) struct PendingCall(String);
#[cfg(any(windows, test))]
impl PendingCall {
    pub(crate) fn begin(serial: &str) -> Self {
        let s = crate::probe::serial_guard::normalize_serial(serial);
        PENDING.lock().unwrap_or_else(|e| e.into_inner()).push(s.clone());
        PendingCall(s)
    }
}
#[cfg(any(windows, test))]
impl Drop for PendingCall {
    fn drop(&mut self) {
        let mut p = PENDING.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = p.iter().position(|s| *s == self.0) {
            p.swap_remove(i);
        }
    }
}

/// Refuses a drive whose erase call is still open.
#[cfg(any(windows, test))]
pub(crate) fn no_pending_call(serial: &str) -> Result<(), String> {
    let s = crate::probe::serial_guard::normalize_serial(serial);
    if PENDING.lock().unwrap_or_else(|e| e.into_inner()).contains(&s) {
        return Err("Windows has not returned the erase call for this drive yet, and it can still reset the drive. Wait for it, or restart Windows.".into());
    }
    Ok(())
}

/// Reads log 81h of a disk left after a Sanitize and says whether it may go online (`sanitize::after_hold`).
#[cfg(windows)]
pub fn sanitize_after_hold(disk_number: u32, armed: Option<&sanitize::Armed>) -> Result<Option<String>, String> {
    win::sanitize_after_hold(disk_number, armed)
}

/// `preflight` for the look after an erase, outside the USB adapter rule. Linux reads only NVMe devices, so there the
/// two are one.
pub(crate) fn preflight_held(disk_number: u32, expect_identify_serial: Option<&str>) -> Preflight {
    #[cfg(windows)]
    return win::preflight_held(disk_number, expect_identify_serial);
    #[cfg(not(windows))]
    preflight(disk_number, expect_identify_serial)
}

/// `identify_state` for a disk held since an erase, outside the USB adapter rule.
#[cfg(windows)]
pub(crate) fn identify_state_held(disk_number: u32) -> Result<(String, u8, u32), String> {
    win::identify_state_held(disk_number)
}

/// The drive's own view, read from Identify (works while the disk is offline): its Identify serial and the sector size of its current
/// LBA format. What the app's Verify and bring online button checks Windows against.
#[cfg(windows)]
pub fn identify_state(disk_number: u32) -> Result<(String, u8, u32), String> {
    win::identify_state(disk_number)
}
#[cfg(target_os = "linux")]
pub fn identify_state(disk_number: u32) -> Result<(String, u8, u32), String> {
    linux_dev::identify_state(disk_number)
}
#[cfg(not(any(windows, target_os = "linux")))]
pub fn identify_state(_disk_number: u32) -> Result<(String, u8, u32), String> {
    Err(NOT_BUILT_MSG.into())
}

/// Windows: the Identify Namespace page of namespace 1, read only.
#[cfg(windows)]
pub fn namespace_page(disk_number: u32) -> Result<Vec<u8>, String> {
    win::namespace_page(disk_number)
}

/// Windows: the Identify Controller page, read only.
#[cfg(windows)]
pub fn controller_page(disk_number: u32) -> Result<Vec<u8>, String> {
    win::controller_page(disk_number)
}

/// The command a purge will send, decided once by one look at the drive before anything is sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Format,
    FormatCrypto,
    Sanitize(SanitizeAction),
}

impl Method {
    pub fn is_sanitize(self) -> bool {
        matches!(self, Method::Sanitize(_))
    }
}

/// The erase the user chose. There is no fallback from one to another: a refused command ends the run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EraseChoice {
    /// Format NVM with a user-data erase (SES 1).
    #[default]
    Format,
    /// Format NVM with a cryptographic erase (SES 2).
    FormatCrypto,
    SanitizeBlock,
    SanitizeCrypto,
}

impl EraseChoice {
    pub fn sanitize(self) -> Option<SanitizeAction> {
        match self {
            EraseChoice::Format | EraseChoice::FormatCrypto => None,
            EraseChoice::SanitizeBlock => Some(SanitizeAction::Block),
            EraseChoice::SanitizeCrypto => Some(SanitizeAction::Crypto),
        }
    }
    pub fn id(self) -> &'static str {
        match self {
            EraseChoice::Format => "format",
            EraseChoice::FormatCrypto => "format_crypto",
            EraseChoice::SanitizeBlock => "sanitize_block",
            EraseChoice::SanitizeCrypto => "sanitize_crypto",
        }
    }
    /// The plain name shown to the user.
    pub fn label(self) -> &'static str {
        match self {
            EraseChoice::Format => "NVMe secure erase (user data)",
            EraseChoice::FormatCrypto => "NVMe secure erase (crypto)",
            EraseChoice::SanitizeBlock => SanitizeAction::Block.label(),
            EraseChoice::SanitizeCrypto => SanitizeAction::Crypto.label(),
        }
    }
    /// The command's own name, for technical details.
    pub fn command(self) -> &'static str {
        match self {
            EraseChoice::Format => "NVMe command 80h, user data erase (SES 1)",
            EraseChoice::FormatCrypto => "NVMe command 80h, cryptographic erase (SES 2)",
            EraseChoice::SanitizeBlock => SanitizeAction::Block.command(),
            EraseChoice::SanitizeCrypto => SanitizeAction::Crypto.command(),
        }
    }
    /// The label an erase carries until it has completed and read back as erased on a real drive on this system.
    /// `route` is how command 80h goes out; a Sanitize has one route per system. The vendor route is also judged by firmware.
    pub fn experimental(self, route: Option<FormatRoute>, firmware: &str) -> Option<&'static str> {
        let proven = if cfg!(windows) { PROVEN_ON_WINDOWS } else { PROVEN_ON_LINUX };
        if !proven.contains(&(self, route)) {
            return Some(EXPERIMENTAL);
        }
        (route == Some(FormatRoute::Vendor) && !PROVEN_FIRMWARE.contains(&firmware)).then_some(EXPERIMENTAL_FIRMWARE)
    }
}

pub const EXPERIMENTAL: &str = "Experimental: not yet proven on a real drive";
pub const EXPERIMENTAL_FIRMWARE: &str = "Experimental: not yet proven on a drive with this firmware";
/// The erases that completed and read back as erased on a real drive, per system and route.
const PROVEN_ON_WINDOWS: &[(EraseChoice, Option<FormatRoute>)] = &[(EraseChoice::Format, Some(FormatRoute::Vendor)), (EraseChoice::Format, Some(FormatRoute::Standard))];
const PROVEN_ON_LINUX: &[(EraseChoice, Option<FormatRoute>)] = &[(EraseChoice::SanitizeBlock, None), (EraseChoice::Format, Some(FormatRoute::Standard))];

/// How the NVMe Format NVM command (80h) reaches the drive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormatRoute {
    /// Through the vendor security-protocol tunnel.
    Vendor,
    /// The standard command. Linux sends it as an admin command. Windows sends SCSI SANITIZE, which StorNVMe turns into command
    /// 80h (SES 1 or 2, the LBA format in use) on a drive without that Sanitize action.
    Standard,
}

impl FormatRoute {
    pub fn sent_as(self) -> &'static str {
        match self {
            FormatRoute::Vendor => "sent through the vendor tunnel",
            FormatRoute::Standard => SanitizeAction::sent_as(),
        }
    }
}

/// The NVMe Format NVM fields: CDW10 with the LBA format in use and the erase (SES 1 user data, 2 crypto).
pub fn format_cdw10(lbaf: u8, crypto: bool) -> u32 {
    u32::from(lbaf & 0xf) | (if crypto { 2 } else { 1 } << 9)
}

/// The route for an erase by Format NVM, or why this drive cannot run it here. Reads only what Identify said.
pub fn format_route(id: &Ident, ctrl: &[u8], crypto: bool, expect_identify_serial: Option<&str>, windows: bool) -> Result<FormatRoute, String> {
    if !crypto && gate(id, expect_identify_serial).is_ok() {
        return Ok(FormatRoute::Vendor);
    }
    gate_serial(id, expect_identify_serial)?;
    if id.oacs & 2 == 0 {
        return Err("Refused: the drive does not report support for this command.".into());
    }
    if crypto && ctrl.get(524).is_none_or(|fna| fna & 4 == 0) {
        return Err("Refused: the drive does not report support for the crypto erase.".into());
    }
    if id.cmic & 2 != 0 {
        return Err("Refused: the controller is shared (CMIC bit 1), so another host may use this drive.".into());
    }
    if id.nn != 1 {
        return Err(format!("Refused: the controller reports {} namespaces; MapIO erases single-namespace drives only.", id.nn));
    }
    if id.flbas & 0x60 != 0 || id.metadata_bytes != 0 || id.dps & 7 != 0 {
        return Err("Refused: the LBA format in use carries metadata or protection information, which this erase would drop.".into());
    }
    let action = if crypto { SanitizeAction::Crypto } else { SanitizeAction::Block };
    if windows && sanicap(ctrl) & action.sanicap_bit() != 0 {
        return Err(format!("Refused: Windows sends {} on this drive instead. Use that, or Linux.", action.label()));
    }
    Ok(FormatRoute::Standard)
}

impl From<SanitizeAction> for EraseChoice {
    fn from(a: SanitizeAction) -> Self {
        match a {
            SanitizeAction::Block => EraseChoice::SanitizeBlock,
            SanitizeAction::Crypto => EraseChoice::SanitizeCrypto,
        }
    }
}

/// One erase this drive can run here.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct EraseOption {
    pub id: EraseChoice,
    pub label: &'static str,
    pub command: String,
    /// The drive's own estimate, seconds.
    pub estimate_s: Option<u32>,
    /// Set until this erase has been proven on a real drive on this system.
    pub experimental: Option<&'static str>,
}

/// What the drive offers, read without changing anything.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct EraseOptions {
    pub model: String,
    pub serial: String,
    pub firmware: String,
    pub options: Vec<EraseOption>,
    /// Why an erase is not offered, one line each.
    pub not_offered: Vec<String>,
}

/// The offer from what was read: `format` holds the routes of the user data and the crypto erase, `sanitize` each action's gate.
pub fn erase_offer(id: &Ident, format: [Result<FormatRoute, String>; 2], sanitize: [(SanitizeAction, Result<(), String>); 2], log: Option<&SanitizeReading>) -> EraseOptions {
    let mut out = EraseOptions { model: id.model.clone(), serial: id.serial.clone(), firmware: id.firmware.clone(), options: Vec::new(), not_offered: Vec::new() };
    let why = |e: String| e.trim_start_matches("Refused: ").trim_start_matches("Unsafe: ").to_string();
    for (a, verdict) in sanitize {
        let choice = EraseChoice::from(a);
        match verdict {
            Ok(()) => out.options.push(EraseOption { id: choice, label: a.label(), command: format!("{}, {}", a.command(), SanitizeAction::sent_as()), estimate_s: log.and_then(|l| a.estimate(l)), experimental: choice.experimental(None, &id.firmware) }),
            Err(e) => out.not_offered.push(format!("{}: {}", a.label(), why(e))),
        }
    }
    for (choice, route) in [EraseChoice::Format, EraseChoice::FormatCrypto].into_iter().zip(format) {
        match route {
            Ok(r) => out.options.push(EraseOption { id: choice, label: choice.label(), command: format!("{}, {}", choice.command(), r.sent_as()), estimate_s: None, experimental: choice.experimental(Some(r), &id.firmware) }),
            Err(e) => out.not_offered.push(format!("{}: {}", choice.label(), why(e))),
        }
    }
    out
}

/// Windows: the erases this drive offers. Read only (Identify and the Sanitize Status log).
#[cfg(all(windows, feature = "gui"))]
pub fn erase_options(disk_number: u32) -> Result<EraseOptions, String> {
    let bus = nvme_bus_check(disk_number);
    win::erase_options(disk_number, bus)
}
#[cfg(target_os = "linux")]
pub fn erase_options(disk_number: u32) -> Result<EraseOptions, String> {
    linux_dev::erase_options(disk_number)
}
#[cfg(not(any(all(windows, feature = "gui"), target_os = "linux")))]
pub fn erase_options(disk_number: u32) -> Result<EraseOptions, String> {
    let (id, _, _) = preflight(disk_number, None)?;
    let no = || Err::<(), String>("not built for this platform".into());
    let none = || Err::<FormatRoute, String>("not built for this platform".into());
    Ok(erase_offer(&id, [none(), none()], [(SanitizeAction::Block, no()), (SanitizeAction::Crypto, no())], None))
}

/// The Sanitize route is for a drive on the NVMe bus: a USB bridge or a RAID driver gives SCSI SANITIZE another meaning.
#[cfg(all(windows, feature = "gui"))]
fn nvme_bus_check(disk_number: u32) -> Result<(), String> {
    match listed_disks().into_iter().find(|d| d.0 == disk_number) {
        Some((_, _, bus)) if bus == "NVMe" => Ok(()),
        Some((_, _, bus)) => Err(format!("Refused: Windows reports this disk on the {bus} bus, not NVMe.")),
        None => Err("Refused: Windows does not list this disk.".into()),
    }
}

/// What the purge will do: which command, and (for an LBA format change) the format it must produce, recorded with the hold.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub method: Method,
    pub want: Option<crate::bench::offline::Want>,
    /// For a Sanitize: what tells it from an older one, recorded with the hold.
    pub armed: Option<sanitize::Armed>,
}

impl Plan {
    pub(crate) fn check_record(&self, rec: &PurgeRecord) -> Result<(), String> {
        match &self.want {
            Some(w) if w.bytes != 0 && rec.sector_bytes_after == w.bytes && rec.lba_format == w.lbaf => Ok(()),
            None if rec.sector_bytes_after == 0 => Ok(()),
            _ => Err("The purge readback disagrees with the planned LBA format. The disk stays offline.".into()),
        }
    }
}

/// A request for the format the drive is already at is refused before any send: nothing would change, and nothing could be verified.
pub fn same_format_refusal(current: u8, target: u8) -> Option<String> {
    (current == target).then(|| format!("The drive is already at LBA format {target}; nothing was sent. Choose the other sector size."))
}

/// One read-only look: the route for an erase by command 80h, or this drive's refusal. The outer error is an unreadable drive.
#[cfg(all(windows, feature = "gui"))]
fn format_plan(disk_number: u32, expect: Option<&str>, crypto: bool) -> Result<Result<FormatRoute, String>, String> {
    win::format_plan(disk_number, expect, crypto, nvme_bus_check(disk_number))
}
#[cfg(all(windows, not(feature = "gui")))]
fn format_plan(disk_number: u32, expect: Option<&str>, _crypto: bool) -> Result<Result<FormatRoute, String>, String> {
    preflight(disk_number, expect).map(|(_, verdict, _)| verdict.map(|()| FormatRoute::Vendor))
}

/// One look at the drive (read only): the command a purge will use (Format only by default; an unreadable drive
/// is an error, not a verdict) and, for an LBA format request, the format and byte size it must produce. Refuses a target equal to the
/// current format. The purge takes this plan; it does not look again.
#[cfg(windows)]
pub fn plan_purge(disk_number: u32, expect_identify_serial: Option<&str>, target_lbaf: Option<u8>, choice: EraseChoice) -> Result<Plan, PurgeError> {
    let expect = expect_identify_serial.filter(|s| !s.trim().is_empty());
    if expect.is_none() {
        return Err(match target_lbaf {
            Some(_) => "Refused: an LBA format change needs the drive's Identify serial to bind the target; none was read.".into(),
            None => "The drive's Identify serial could not be read, so the purge cannot be bound to it.".into(),
        });
    }
    match (target_lbaf, choice.sanitize()) {
        (Some(_), _) if choice != EraseChoice::Format => Err("Refused: a sector-size change needs NVMe secure erase (user data); the chosen erase cannot change it. Nothing was sent.".into()),
        (Some(t), _) => {
            check_requested_target(t)?;
            win::plan_target(disk_number, expect, t)
        }
        (None, Some(action)) => match sanitize_preflight(disk_number, expect, action, true) {
            Ok((_, Some(log), Ok(()))) => Ok(Plan { method: Method::Sanitize(action), want: None, armed: Some(sanitize::Armed::planned(action, log)) }),
            Ok((_, None, Ok(()))) => Err("The Sanitize Status log could not be read before the erase. Nothing was sent.".into()),
            Ok((_, _, Err(why))) => Err(why.into()),
            Err(e) => Err(format!("The drive could not be read before the erase: {e}").into()),
        },
        (None, None) => match format_plan(disk_number, expect, choice == EraseChoice::FormatCrypto) {
            Ok(Ok(_)) => Ok(Plan { method: if choice == EraseChoice::FormatCrypto { Method::FormatCrypto } else { Method::Format }, want: None, armed: None }),
            Ok(Err(why)) => Err(format!("{why} Choose an erase this drive supports.").into()),
            Err(e) => Err(format!("The drive could not be read before the purge: {e}").into()),
        },
    }
}
#[cfg(target_os = "linux")]
pub fn plan_purge(disk_number: u32, expect_identify_serial: Option<&str>, target_lbaf: Option<u8>, choice: EraseChoice) -> Result<Plan, PurgeError> {
    linux_dev::plan_purge(disk_number, expect_identify_serial, target_lbaf, choice)
}
#[cfg(not(any(windows, target_os = "linux")))]
pub fn plan_purge(_disk_number: u32, _expect_identify_serial: Option<&str>, _target_lbaf: Option<u8>, _choice: EraseChoice) -> Result<Plan, PurgeError> {
    Err(NOT_BUILT_MSG.into())
}

/// SANICAP (Identify Controller bytes 331:328), bit 1: Block Erase supported.
pub fn sanicap(ctrl: &[u8]) -> u32 {
    ctrl.get(328..332).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()))
}

/// Whether a whole Identify Controller page says the drive has no Sanitize. A short or empty page says nothing, so false.
pub fn reports_no_sanitize(ctrl: &[u8]) -> bool {
    ctrl.len() >= 4096 && ctrl[24..64].iter().any(|b| !matches!(b, 0 | b' ')) && sanicap(ctrl) & 7 == 0
}

/// The Windows build gate for Sanitize through StorNVMe's SCSI translation. Linux has no such gate: its Sanitize goes through the
/// admin passthrough, so `build` is not read there.
#[cfg(windows)]
fn check_build(build: Option<u32>) -> Result<(), String> {
    match build {
        Some(b) if b >= SANITIZE_MIN_BUILD => Ok(()),
        Some(b) => Err(format!("Refused: Windows build {b}; NVMe Sanitize needs Windows 11 (build {SANITIZE_MIN_BUILD}) or later.")),
        None => Err("The Windows build could not be read.".into()),
    }
}
#[cfg(not(windows))]
fn check_build(_build: Option<u32>) -> Result<(), String> {
    Ok(())
}

/// Every refusal before a Sanitize is sent. Requires exactly one namespace.
pub fn sanitize_gate(id: &Ident, sanicap: u32, action: SanitizeAction, build: Option<u32>, before: Option<&SanitizeReading>, expect_identify_serial: Option<&str>) -> Result<(), String> {
    gate_serial(id, expect_identify_serial)?;
    check_build(build)?;
    gate_device(id, sanicap, action, before)
}

/// The Sanitize gate for the Linux admin route: the same checks as `sanitize_gate` without the Windows build check.
#[cfg(any(test, target_os = "linux"))]
pub fn sanitize_gate_admin(id: &Ident, sanicap: u32, action: SanitizeAction, before: Option<&SanitizeReading>, expect_identify_serial: Option<&str>) -> Result<(), String> {
    gate_serial(id, expect_identify_serial)?;
    gate_device(id, sanicap, action, before)
}

/// A serial that normalises to nothing never matches: refused when the Identify serial is empty, or when an expected serial is
/// given and is empty. `None` when both sides are usable. The one serial rule is `serial_guard::normalize_serial`.
fn empty_serial_refusal(id: &Ident, expect_identify_serial: Option<&str>) -> Option<String> {
    let norm = crate::probe::serial_guard::normalize_serial;
    if norm(&id.serial).is_empty() {
        return Some(format!("Refused: Identify reports no usable serial ('{}'), so the drive cannot be matched; nothing was sent.", id.serial));
    }
    if expect_identify_serial.is_some_and(|want| norm(want).is_empty()) {
        return Some("Refused: the expected serial is empty, so it cannot match the drive; nothing was sent.".into());
    }
    None
}

fn gate_serial(id: &Ident, expect_identify_serial: Option<&str>) -> Result<(), String> {
    let norm = crate::probe::serial_guard::normalize_serial;
    if let Some(why) = empty_serial_refusal(id, expect_identify_serial) {
        return Err(why);
    }
    if let Some(want) = expect_identify_serial {
        if norm(want) != norm(&id.serial) {
            return Err(format!("Refused: Identify serial {} is not the expected {want}.", id.serial));
        }
    }
    Ok(())
}

fn gate_device(id: &Ident, sanicap: u32, action: SanitizeAction, before: Option<&SanitizeReading>) -> Result<(), String> {
    if sanicap & action.sanicap_bit() == 0 {
        return Err(format!("Refused: {} does not report support for {} (SANICAP {sanicap:08x}h).", id.model, action.command()));
    }
    if id.cmic & 0x2 != 0 {
        return Err("Refused: the controller is shared (CMIC bit 1); a Sanitize would reach other hosts' data.".into());
    }
    if id.nn != 1 {
        return Err(format!("Refused: the controller reports {} namespaces; Sanitize erases all of them, so only single-namespace drives are purged.", id.nn));
    }
    match before {
        // "Unsafe:" (not "Refused:"): the drive's state is unknown or a sanitize is running, so the run must stop, never go on unpurged.
        None => return Err("Unsafe: the Sanitize Status log could not be read; the drive's state is unknown.".into()),
        Some(r) if r.sos == 2 => return Err("Unsafe: a sanitize is already running on this drive; it would erase anything written now. Wait for it to finish.".into()),
        Some(_) => {}
    }
    Ok(())
}

/// Read only: SANICAP, the Sanitize Status log (only with `read_log`) and the Sanitize gate's verdict. Sends no command that
/// changes the drive.
#[cfg(windows)]
#[allow(clippy::type_complexity)] // the nested type is the stored shape; an alias would only move it
pub fn sanitize_preflight(disk_number: u32, expect_identify_serial: Option<&str>, action: SanitizeAction, read_log: bool) -> Result<(u32, Option<SanitizeReading>, Result<(), String>), String> {
    win::sanitize_preflight(disk_number, expect_identify_serial, action, read_log)
}
#[cfg(target_os = "linux")]
#[allow(clippy::type_complexity)] // the nested type is the stored shape; an alias would only move it
pub fn sanitize_preflight(disk_number: u32, expect_identify_serial: Option<&str>, action: SanitizeAction, read_log: bool) -> Result<(u32, Option<SanitizeReading>, Result<(), String>), String> {
    linux_dev::sanitize_preflight(disk_number, expect_identify_serial, action, read_log)
}
#[cfg(not(any(windows, target_os = "linux")))]
#[allow(clippy::type_complexity)] // the nested result is the stored shape; an alias would only move it
pub fn sanitize_preflight(_disk_number: u32, _expect_identify_serial: Option<&str>, _action: SanitizeAction, _read_log: bool) -> Result<(u32, Option<SanitizeReading>, Result<(), String>), String> {
    Err("not built for this platform yet".into())
}

/// IOCTL_STORAGE_PROTOCOL_COMMAND input for an NVMe admin command with no data (STORAGE_PROTOCOL_COMMAND is 84 bytes with
/// Command at 80; the error info area follows the command). Pure so a test can pin the layout on every platform.
pub fn protocol_command_buffer(sqe: &[u8; 64], timeout_s: u32) -> Vec<u8> {
    const HEAD: usize = 80;
    let mut b = vec![0u8; HEAD + 64 + 64];
    let w = |b: &mut Vec<u8>, at: usize, v: u32| b[at..at + 4].copy_from_slice(&v.to_le_bytes());
    w(&mut b, 0, 1); // Version
    w(&mut b, 4, 84); // Length = sizeof(STORAGE_PROTOCOL_COMMAND)
    w(&mut b, 8, 3); // ProtocolTypeNvme
    w(&mut b, 12, 0x8000_0000); // STORAGE_PROTOCOL_COMMAND_FLAG_ADAPTER_REQUEST
    w(&mut b, 24, 64); // CommandLength
    w(&mut b, 28, 64); // ErrorInfoLength
    w(&mut b, 40, timeout_s);
    w(&mut b, 44, (HEAD + 64) as u32); // ErrorInfoOffset
    w(&mut b, 56, 1); // STORAGE_PROTOCOL_SPECIFIC_NVME_ADMIN_COMMAND
    b[HEAD..HEAD + 64].copy_from_slice(sqe);
    b
}

/// The EUI-64 of `\\.\PhysicalDriveN` from IOCTL_STORAGE_QUERY_PROPERTY (StorageDeviceIdProperty), opened with no access
/// rights. Read-only: nothing is written and the handle is closed before return. None when the disk reports no EUI-64.
#[cfg(windows)]
fn device_eui64(disk_number: u32) -> Option<String> {
    use windows::Win32::Foundation::CloseHandle;
    let h = crate::disk_identity::open_dev(&format!("\\\\.\\PhysicalDrive{disk_number}"), 0)?;
    // STORAGE_PROPERTY_QUERY { PropertyId = StorageDeviceIdProperty (2), QueryType = PropertyStandardQuery (0) }
    let mut q = [0u8; 12];
    q[0..4].copy_from_slice(&2u32.to_le_bytes());
    let mut out = vec![0u8; 1024];
    let got = crate::disk_identity::ioctl(h, crate::disk_identity::IOCTL_STORAGE_QUERY_PROPERTY, &q, &mut out);
    // SAFETY: `h` was opened above and is not used after this.
    unsafe {
        let _ = CloseHandle(h);
    }
    let got = got?;
    crate::probe::serial_guard::eui64_from_device_id(&out[..got.min(out.len())])
}

/// (disk number, serial, bus) for every physical disk. The gui build reads them with `disk::identify()`; a build without the gui
/// feature has no disk list, so it returns none and the identity gate refuses every target (fail closed).
#[cfg(all(windows, feature = "gui"))]
fn listed_disks() -> Vec<(u32, String, String)> {
    crate::disk::identify().into_iter().map(|d| (d.n, d.serial.clone(), d.bus.clone())).collect()
}
#[cfg(all(windows, not(feature = "gui")))]
fn listed_disks() -> Vec<(u32, String, String)> {
    Vec::new()
}

/// Every physical disk for the identity gate: serial and bus from `disk::identify()` (read-only queries), the EUI-64 from
/// `device_eui64`. Nothing is opened for write. A disk with no readable EUI-64 has `unique_id` None.
#[cfg(all(windows, feature = "gui"))]
pub fn all_disk_ids() -> Result<Vec<crate::probe::serial_guard::DiskId>, String> {
    let cluster = cluster::read();
    let disks: Vec<crate::probe::serial_guard::DiskId> = listed_disks()
        .into_iter()
        .map(|(n, serial, bus)| crate::probe::serial_guard::DiskId {
            disk_number: n,
            serial,
            unique_id: device_eui64(n),
            is_pool_member: bus == "Spaces",
            is_clustered: cluster.is_clustered(n),
            bus,
            has_pagefile: false,
            is_system: false,
        })
        .collect();
    if disks.is_empty() {
        return Err("Refused: no physical disk could be listed, so the purge target cannot be shown unambiguous; nothing was sent.".into());
    }
    Ok(disks)
}

/// The identity gate on the purge entry, before any device is opened: `serial_guard::refuse` over every physical disk
/// (duplicate serial or UniqueId, Storage Spaces pool member, system/boot/page-file disk, generic or empty serial), and the
/// serial the Identify read reported must be the serial the disk list shows for this disk. `serial_guard` has no separate
/// page-file flag: the boot/system/paging flag from `physical_info` covers both, and clustering is not read yet.
#[cfg(all(windows, feature = "gui"))]
fn purge_identity_gate(disk_number: u32, identify_serial: &str) -> Result<(), String> {
    let all = all_disk_ids()?;
    let info = crate::bench::purge_physical_info(disk_number)?;
    // Read only. The identifiers count only when the drive behind this disk number reports the serial the purge is bound to.
    // Asked directly, outside the USB adapter rule: this is a safety gate, and it runs only when a user starts a change.
    let (serial, ns) = win::serial_and_namespace(disk_number)?;
    let norm = crate::probe::serial_guard::normalize_serial;
    let ids = if norm(&serial) == norm(identify_serial) { crate::probe::serial_guard::namespace_ids(&ns) } else { Vec::new() };
    crate::probe::serial_guard::purge_target_decision_by(disk_number, identify_serial, &ids, &all, info.is_boot_system_paging)
}

/// The identity gate on its own, for a caller that must decide before it touches the drive's write cache (see `set_vwc_if_gated`).
/// Read only. Windows runs the purge gate; Linux has no disk-number mapping yet, so it reports not built.
#[cfg(all(windows, feature = "gui"))]
pub fn identity_gate(disk_number: u32, identify_serial: &str) -> Result<(), String> {
    purge_identity_gate(disk_number, identify_serial)
}
/// A build without the gui feature has no disk list (see `listed_disks`), so the gate refuses every target (fail closed).
#[cfg(all(windows, not(feature = "gui")))]
pub fn identity_gate(_disk_number: u32, _identify_serial: &str) -> Result<(), String> {
    Err("Refused: this build has no disk list, so the target cannot be shown unambiguous; nothing was sent.".into())
}
#[cfg(target_os = "linux")]
pub fn identity_gate(disk_number: u32, identify_serial: &str) -> Result<(), String> {
    linux_dev::identity_gate(disk_number, identify_serial)
}
#[cfg(not(any(windows, target_os = "linux")))]
pub fn identity_gate(_disk_number: u32, _identify_serial: &str) -> Result<(), String> {
    Err(NOT_BUILT_MSG.into())
}

/// Runs `gate` first and calls `set` only when it passes. A refused target never reaches `set`.
pub fn set_vwc_if_gated<T>(gate: impl FnOnce() -> Result<(), String>, set: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    gate()?;
    set()
}

/// Windows cluster membership, read from the registry only (no device command). A disk is clustered when the cluster
/// service key exists (the Services\ClusSvc key: every disk is refused on such a host, since a GUID-only cluster disk cannot be
/// listed), or when a ClusDisk signature entry names it (`DiskName` = `\Device\HarddiskN`). Any cluster key that exists but
/// cannot be read counts as a cluster host.
#[cfg(windows)]
mod cluster {
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Foundation::WIN32_ERROR;
    use windows::Win32::System::Registry::{RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_VALUE_TYPE};

    const CLUSSVC: &str = r"SYSTEM\CurrentControlSet\Services\ClusSvc";
    const SIGNATURES: &str = r"SYSTEM\CurrentControlSet\Services\ClusDisk\Parameters\Signatures";
    const ERROR_FILE_NOT_FOUND: u32 = 2;
    const ERROR_NO_MORE_ITEMS: u32 = 259;

    pub struct ClusterState {
        pub service_present: bool,
        pub disks: Vec<u32>,
    }

    impl ClusterState {
        pub fn is_clustered(&self, disk_number: u32) -> bool {
            self.service_present || self.disks.contains(&disk_number)
        }
    }

    pub(super) fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Opens HKLM\path read only. Ok(None) when the key does not exist; Err when it exists but cannot be opened.
    pub(super) fn open(path: &str) -> Result<Option<HKEY>, ()> {
        let w = wide(path);
        let mut h = HKEY::default();
        // SAFETY: `w` is a NUL-terminated UTF-16 path alive for the call; `h` is a valid out pointer.
        let rc: WIN32_ERROR = unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, PCWSTR(w.as_ptr()), 0, KEY_READ, &mut h) };
        match rc.0 {
            0 => Ok(Some(h)),
            ERROR_FILE_NOT_FOUND => Ok(None),
            _ => Err(()),
        }
    }

    pub(super) fn close(h: HKEY) {
        // SAFETY: `h` came from a successful RegOpenKeyExW and is closed once.
        unsafe {
            let _ = RegCloseKey(h);
        }
    }

    /// Names of the subkeys of `path`: Ok(empty) when the key is absent, Err when it exists but cannot be read.
    fn subkeys(path: &str) -> Result<Vec<String>, ()> {
        let Some(h) = open(path)? else { return Ok(Vec::new()) };
        let mut names = Vec::new();
        let mut i = 0u32;
        loop {
            let mut buf = [0u16; 256];
            let mut len = buf.len() as u32;
            // SAFETY: `buf` holds `len` UTF-16 units; the unused class and time out-parameters are None.
            let rc = unsafe { RegEnumKeyExW(h, i, PWSTR(buf.as_mut_ptr()), &mut len, None, PWSTR(std::ptr::null_mut()), None, None) };
            if rc.0 == ERROR_NO_MORE_ITEMS {
                break;
            }
            if rc.0 != 0 {
                close(h);
                return Err(());
            }
            names.push(String::from_utf16_lossy(&buf[..len as usize]));
            i += 1;
        }
        close(h);
        Ok(names)
    }

    /// A REG_SZ value of `path`: None when the key or value is missing or unreadable.
    fn string_value(path: &str, name: &str) -> Option<String> {
        let h = open(path).ok()??;
        let w = wide(name);
        let mut ty = REG_VALUE_TYPE(0);
        let mut buf = vec![0u8; 1024];
        let mut cb = buf.len() as u32;
        // SAFETY: `buf` holds `cb` bytes; the reserved and type out-parameters are valid.
        let rc = unsafe { RegQueryValueExW(h, PCWSTR(w.as_ptr()), None, Some(&mut ty), Some(buf.as_mut_ptr()), Some(&mut cb)) };
        close(h);
        if rc.0 != 0 {
            return None;
        }
        let units: Vec<u16> = buf[..cb as usize].chunks(2).map(|c| u16::from_le_bytes([c[0], c.get(1).copied().unwrap_or(0)])).collect();
        let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
        Some(String::from_utf16_lossy(&units[..end]))
    }

    pub fn read() -> ClusterState {
        let mut service_present = match open(CLUSSVC) {
            Ok(Some(h)) => {
                close(h);
                true
            }
            Ok(None) => false,
            Err(()) => true,
        };
        let mut disks = Vec::new();
        match subkeys(SIGNATURES) {
            Ok(names) => {
                for n in names {
                    let key = format!(r"{SIGNATURES}\{n}");
                    match string_value(&key, "DiskName").and_then(|d| crate::probe::serial_guard::harddisk_number(&d)) {
                        Some(num) => disks.push(num),
                        // A signature entry that cannot be read or placed: this host may hold cluster disks we cannot list.
                        None => service_present = true,
                    }
                }
            }
            Err(()) => service_present = true,
        }
        ClusterState { service_present, disks }
    }
}

/// The purge: the tested E18 Format or the Sanitize the user chose, optionally formatting to LBA format `target_lbaf` (the data size
/// changes). Only the tested Format route can do that. `run_holds_disk`: the run's OfflineGuard
/// holds the disk offline, so the purge toggles nothing. The error says whether a command may have reached the drive.
#[cfg(all(windows, feature = "gui"))]
pub fn purge_user_data_at(disk_number: u32, expect_identify_serial: Option<&str>, target_lbaf: Option<u8>, run_holds_disk: bool, _bound: Option<&str>, plan: &Plan, send_gate: &crate::bench::format_hold::SendGate<'_>) -> Result<PurgeRecord, PurgeError> {
    // A blank serial binds nothing: it counts as not read.
    let expect_identify_serial = expect_identify_serial.filter(|s| !s.trim().is_empty());
    if !run_holds_disk {
        return Err(NO_HOLD_REFUSAL.into());
    }
    // The identity gate (serial_guard::refuse over every disk) runs before any device is opened. A blank serial is not
    // judged here: the Identify check below refuses it. The typed-serial rules stay as they were.
    if let Some(s) = expect_identify_serial {
        purge_identity_gate(disk_number, s).map_err(PurgeError::from)?;
    }
    if let Some(t) = target_lbaf {
        check_requested_target(t)?;
        if expect_identify_serial.is_none() {
            return Err("Refused: an LBA format change needs the drive's Identify serial to bind the target; none was read.".into());
        }
        if plan.method != Method::Format || plan.want.as_ref().map(|w| w.lbaf) != Some(t) {
            return Err("The purge plan does not match the requested LBA format; nothing was sent.".into());
        }
        // Decided on the one handle that sends the Format (gate, serial, target check); a refusal there refuses the run.
        return win::format_user_data(disk_number, expect_identify_serial, target_lbaf, false, run_holds_disk, send_gate);
    }
    // The Identify serial binds every purge to this drive; without it nothing is sent.
    if expect_identify_serial.is_none() {
        // Not a gate verdict (nothing was learned about the drive): the run fails.
        return Err("The drive's Identify serial could not be read, so the purge cannot be bound to it.".into());
    }
    // The command was decided once, by `plan_purge`; this does not look again.
    match plan.method {
        Method::Format | Method::FormatCrypto => {
            let crypto = plan.method == Method::FormatCrypto;
            // Decided again right before the send: a standard erase needs the NVMe bus and the classic driver.
            win::format_plan_held(disk_number, expect_identify_serial, crypto, nvme_bus_check(disk_number))??;
            win::format_user_data(disk_number, expect_identify_serial, None, crypto, run_holds_disk, send_gate)
        }
        Method::Sanitize(action) => {
            nvme_bus_check(disk_number)?;
            win::sanitize_user_data(disk_number, expect_identify_serial, action, send_gate)
        }
    }
}
/// Linux: the same order as the Windows entry (identity gate, LBA-format checks, then the planned command). The namespace is held
/// exclusively for the send, so a mounted namespace is refused before anything is sent.
#[cfg(target_os = "linux")]
pub fn purge_user_data_at(disk_number: u32, expect_identify_serial: Option<&str>, target_lbaf: Option<u8>, run_holds_disk: bool, bound: Option<&str>, plan: &Plan, send_gate: &crate::bench::format_hold::SendGate<'_>) -> Result<PurgeRecord, PurgeError> {
    let expect_identify_serial = expect_identify_serial.filter(|s| !s.trim().is_empty());
    if let Some(s) = expect_identify_serial {
        linux_dev::identity_gate(disk_number, s).map_err(PurgeError::from)?;
    }
    if let Some(t) = target_lbaf {
        check_requested_target(t)?;
        if !run_holds_disk {
            return Err("Refused: an LBA format change needs the run to hold the disk offline (its guard), so it can be verified before it goes online.".into());
        }
        if expect_identify_serial.is_none() {
            return Err("Refused: an LBA format change needs the drive's Identify serial to bind the target; none was read.".into());
        }
        if plan.method != Method::Format || plan.want.as_ref().map(|w| w.lbaf) != Some(t) {
            return Err("The purge plan does not match the requested LBA format; nothing was sent.".into());
        }
        return linux_dev::format_user_data(disk_number, expect_identify_serial, target_lbaf, false, run_holds_disk, bound, send_gate);
    }
    if expect_identify_serial.is_none() {
        return Err("The drive's Identify serial could not be read, so the purge cannot be bound to it.".into());
    }
    match plan.method {
        Method::Format | Method::FormatCrypto => linux_dev::format_user_data(disk_number, expect_identify_serial, None, plan.method == Method::FormatCrypto, run_holds_disk, bound, send_gate),
        Method::Sanitize(action) => linux_dev::sanitize_user_data(disk_number, expect_identify_serial, action, run_holds_disk, bound, send_gate),
    }
}
#[cfg(not(any(all(windows, feature = "gui"), target_os = "linux")))]
pub fn purge_user_data_at(_disk_number: u32, _expect_identify_serial: Option<&str>, _target_lbaf: Option<u8>, _run_holds_disk: bool, _bound: Option<&str>, _plan: &Plan, _send_gate: &crate::bench::format_hold::SendGate<'_>) -> Result<PurgeRecord, PurgeError> {
    Err(NOT_BUILT_MSG.into())
}

/// After a sector-size change: rescan the disk, confirm its serial and the new sector size (Identify read back), log every step.
#[cfg(windows)]
pub fn rescan_and_verify(disk_number: u32, expect_identify_serial: &str, want_bytes: u32) -> Result<Vec<String>, String> {
    win::rescan_and_verify(disk_number, expect_identify_serial, want_bytes)
}
#[cfg(target_os = "linux")]
pub fn rescan_and_verify(disk_number: u32, expect_identify_serial: &str, want_bytes: u32) -> Result<Vec<String>, String> {
    linux_dev::rescan_and_verify(disk_number, expect_identify_serial, want_bytes)
}
#[cfg(not(any(windows, target_os = "linux")))]
pub fn rescan_and_verify(_disk_number: u32, _expect_identify_serial: &str, _want_bytes: u32) -> Result<Vec<String>, String> {
    Err(NOT_BUILT_MSG.into())
}

#[cfg(windows)]
mod win {
    use super::*;
    use crate::drive_query::Look;
    #[cfg(not(test))]
    use std::ffi::c_void;
    #[cfg(not(test))]
    use windows::core::HSTRING;
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    #[cfg(not(test))]
    use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
    #[cfg(not(test))]
    use windows::Win32::System::IO::DeviceIoControl;

    const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
    const IOCTL_DISK_UPDATE_PROPERTIES: u32 = 0x0007_0140;
    const IOCTL_SCSI_PASS_THROUGH: u32 = 0x0004_D004;
    const IOCTL_DISK_SET_DISK_ATTRIBUTES: u32 = 0x0007_C0F4;
    // SCSI_PASS_THROUGH on x64: 56 bytes (DataBufferOffset is a ULONG_PTR at 24, Cdb[16] at 36).
    const SPT_SIZE: usize = 56;
    const SENSE_LEN: usize = 32;

    /// An opened disk, and the adapter turn its questions go out in (`Look::direct` for every handle that sends).
    struct Handle(HANDLE, Look);
    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe { let _ = CloseHandle(self.0); }
        }
    }

    fn open(disk_number: u32) -> Result<Handle, String> {
        create(disk_number, 0x8000_0000 | 0x4000_0000)
    }

    #[cfg(not(test))]
    fn create(disk_number: u32, access: u32) -> Result<Handle, String> {
        let name = HSTRING::from(format!("\\\\.\\PhysicalDrive{disk_number}"));
        unsafe { CreateFileW(&name, access, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None) }
            .map(|h| Handle(h, Look::direct()))
            .map_err(|e| format!("Could not open PhysicalDrive{disk_number}: {e}"))
    }

    /// Unit tests open no disk: there is only the made-up one a test sets up.
    #[cfg(test)]
    fn create(disk_number: u32, _access: u32) -> Result<Handle, String> {
        fake::adapter().map(|_| Handle(HANDLE::default(), Look::direct())).ok_or_else(|| format!("Could not open PhysicalDrive{disk_number}: unit tests open no disk"))
    }

    /// The USB adapter of a disk, as `drive_query::usb_sender`, and whether it is still the one looked at.
    #[cfg(not(test))]
    fn adapter_of(disk_number: u32) -> Result<Option<drive_routes::Driver>, String> {
        crate::drive_query::usb_sender(disk_number)
    }
    #[cfg(not(test))]
    fn still_there(driver: &drive_routes::Driver) -> bool {
        drive_routes::still_plugged(driver)
    }
    #[cfg(test)]
    fn adapter_of(_disk_number: u32) -> Result<Option<drive_routes::Driver>, String> {
        fake::adapter().unwrap_or_else(|| Err("no made-up disk is set up".into()))
    }
    #[cfg(test)]
    fn still_there(_driver: &drive_routes::Driver) -> bool {
        true
    }

    /// Opens a disk for a read-only look under the rule every read of a USB adapter follows. Nothing is sent to an
    /// adapter that is left alone, or to a disk that cannot be looked at; the error is the reason.
    fn look_at(disk_number: u32, open: fn(u32) -> Result<Handle, String>) -> Result<Handle, String> {
        let usb = adapter_of(disk_number).map_err(|why| format!("PhysicalDrive{disk_number}: {why}"))?;
        let look = Look::begin(usb.as_ref(), still_there)?;
        let mut h = open(disk_number)?;
        h.1 = look;
        Ok(h)
    }

    fn open_look(disk_number: u32) -> Result<Handle, String> {
        look_at(disk_number, open_read)
    }

    fn ioctl(h: &Handle, code: u32, buf: &mut [u8], in_len: usize) -> Result<usize, String> {
        h.1.send(|| device_io(h, code, buf, in_len))
    }

    #[cfg(test)]
    fn device_io(_h: &Handle, code: u32, buf: &mut [u8], _in_len: usize) -> Result<usize, String> {
        fake::answer(code, buf)
    }

    #[cfg(not(test))]
    fn device_io(h: &Handle, code: u32, buf: &mut [u8], in_len: usize) -> Result<usize, String> {
        let mut ret = 0u32;
        let p = buf.as_mut_ptr() as *mut c_void;
        unsafe { DeviceIoControl(h.0, code, Some(p as *const c_void), in_len as u32, Some(p), buf.len() as u32, Some(&mut ret), None) }.map_err(|e| e.to_string())?;
        Ok(ret as usize)
    }

    /// NVMe Identify (CNS 1 controller, CNS 0 namespace) through the protocol-specific property query (read only).
    fn identify(h: &Handle, cns: u32, nsid: u32) -> Result<Vec<u8>, String> {
        let mut last = String::new();
        for prop in [50u32, 49] {
            let mut q = vec![0u8; 8 + 40 + 4096];
            q[0..4].copy_from_slice(&prop.to_le_bytes());
            let w = |q: &mut Vec<u8>, at: usize, v: u32| q[8 + at..8 + at + 4].copy_from_slice(&v.to_le_bytes());
            w(&mut q, 0, 3); // ProtocolTypeNvme
            w(&mut q, 4, 1); // NVMeDataTypeIdentify
            w(&mut q, 8, cns);
            w(&mut q, 12, nsid);
            w(&mut q, 16, 40);
            w(&mut q, 20, 4096);
            let n = q.len();
            match ioctl(h, IOCTL_STORAGE_QUERY_PROPERTY, &mut q, n) {
                Ok(_) => {
                    let off = u32::from_le_bytes(q[8 + 16..8 + 20].try_into().unwrap()) as usize;
                    let base = 8 + off;
                    if base + 4096 <= q.len() {
                        return Ok(q[base..base + 4096].to_vec());
                    }
                    last = "short Identify reply".into();
                }
                Err(e) => last = e,
            }
        }
        Err(format!("Identify (CNS {cns}) not read: {last}"))
    }

    /// Get Features, Volatile Write Cache (FID 06h), current value, through the protocol-specific query (read only).
    fn vwc(h: &Handle) -> Option<bool> {
        for prop in [50u32, 49] {
            let mut q = vec![0u8; 8 + 40 + 64];
            q[0..4].copy_from_slice(&prop.to_le_bytes());
            let w = |q: &mut Vec<u8>, at: usize, v: u32| q[8 + at..8 + at + 4].copy_from_slice(&v.to_le_bytes());
            w(&mut q, 0, 3); // ProtocolTypeNvme
            w(&mut q, 4, 3); // NVMeDataTypeFeature
            w(&mut q, 8, 6); // FID 06h, SEL 0 (current)
            w(&mut q, 12, 0);
            w(&mut q, 16, 0);
            w(&mut q, 20, 0);
            let n = q.len();
            if ioctl(h, IOCTL_STORAGE_QUERY_PROPERTY, &mut q, n).is_ok() {
                // STORAGE_PROTOCOL_DATA_DESCRIPTOR: completion dword 0 comes back in FixedProtocolReturnData (+24).
                return Some(u32::from_le_bytes(q[8 + 24..8 + 28].try_into().unwrap()) & 1 == 1);
            }
        }
        None
    }

    pub fn health_read(disk_number: u32) -> Result<HealthLog, String> {
        let h = open_look(disk_number)?;
        let mut last = String::new();
        for prop in [50u32, 49] {
            let mut q = vec![0u8; 8 + 40 + 512];
            q[0..4].copy_from_slice(&prop.to_le_bytes());
            let w = |q: &mut Vec<u8>, at: usize, v: u32| q[8 + at..8 + at + 4].copy_from_slice(&v.to_le_bytes());
            w(&mut q, 0, 3); // ProtocolTypeNvme
            w(&mut q, 4, 2); // NVMeDataTypeLogPage
            w(&mut q, 8, 2); // log 02h
            w(&mut q, 12, 0); // For a log this is the lower half of the byte offset, not a namespace.
            w(&mut q, 16, 40);
            w(&mut q, 20, 512);
            w(&mut q, 36, 1); // SubValue4 bit 0 RetainAsynEvent: the read clears no asynchronous event
            let n = q.len();
            match ioctl(&h, IOCTL_STORAGE_QUERY_PROPERTY, &mut q, n) {
                Ok(_) => {
                    let off = u32::from_le_bytes(q[8 + 16..8 + 20].try_into().unwrap()) as usize;
                    if 8 + off + 512 <= q.len() {
                        return decode_health(&q[8 + off..8 + off + 512]).ok_or_else(|| "the health log reply is too short".into());
                    }
                    last = "short health log reply".into();
                }
                Err(e) => last = e,
            }
        }
        Err(format!("the health log (02h) was not read: {last}"))
    }

    pub fn set_vwc(disk_number: u32, on: bool) -> Result<bool, String> {
        const IOCTL_STORAGE_SET_PROPERTY: u32 = 0x002D_940C;
        let h = open(disk_number)?;
        let mut last = String::new();
        for prop in [50u32, 49] {
            let mut b = set_feature_buffer(prop, 6, u32::from(on));
            let n = b.len();
            match ioctl(&h, IOCTL_STORAGE_SET_PROPERTY, &mut b, n) {
                Ok(_) => {
                    let now = vwc(&h).ok_or("write cache set, but the read-back failed")?;
                    if now != on {
                        return Err(format!("the drive accepted the request but the write cache still reads {}", if now { "enabled" } else { "disabled" }));
                    }
                    return Ok(now);
                }
                Err(e) => last = e,
            }
        }
        Err(format!("Windows refused Set Features 06h: {last}"))
    }

    pub fn preflight(disk_number: u32, expect_identify_serial: Option<&str>) -> crate::purge::Preflight {
        preflight_on(&open_look(disk_number)?, expect_identify_serial)
    }

    /// The same look after an erase. It is asked directly: the run goes by its answer, and the adapter rule could hold
    /// it back.
    pub fn preflight_held(disk_number: u32, expect_identify_serial: Option<&str>) -> crate::purge::Preflight {
        preflight_on(&open_read(disk_number)?, expect_identify_serial)
    }

    fn preflight_on(h: &Handle, expect_identify_serial: Option<&str>) -> crate::purge::Preflight {
        let id = decode_ident(&identify(h, 1, 0)?, &identify(h, 0, 1)?).ok_or("Identify pages too short")?;
        let verdict = gate(&id, expect_identify_serial);
        Ok((id, verdict, vwc(h)))
    }

    /// A handle for reads that are part of an erase under way or of an identity gate. A look takes `open_look`.
    fn open_read(disk_number: u32) -> Result<Handle, String> {
        create(disk_number, 0)
    }

    /// One SCSI pass-through. `data_in`: read `in_len` bytes; otherwise write `out`.
    fn pass(h: &Handle, cdb: &[u8; 12], data_in: bool, out: &[u8], in_len: usize, timeout_s: u32) -> Result<Vec<u8>, String> {
        let len = if data_in { in_len } else { out.len() };
        let data_off = (SPT_SIZE + SENSE_LEN + 7) & !7;
        let mut b = vec![0u8; data_off + len];
        b[0..2].copy_from_slice(&(SPT_SIZE as u16).to_le_bytes());
        b[6] = cdb.len() as u8;
        b[7] = SENSE_LEN as u8;
        b[8] = u8::from(data_in);
        b[12..16].copy_from_slice(&(len as u32).to_le_bytes());
        b[16..20].copy_from_slice(&timeout_s.to_le_bytes());
        b[24..32].copy_from_slice(&(data_off as u64).to_le_bytes());
        b[32..36].copy_from_slice(&(SPT_SIZE as u32).to_le_bytes());
        b[36..48].copy_from_slice(cdb);
        if !data_in {
            b[data_off..].copy_from_slice(out);
        }
        let n = b.len();
        ioctl(h, IOCTL_SCSI_PASS_THROUGH, &mut b, n)?;
        if b[2] != 0 {
            let sense: String = b[SPT_SIZE..SPT_SIZE + SENSE_LEN].iter().map(|x| format!("{x:02x}")).collect();
            return Err(format!("SCSI status {:02x}h, sense {sense}", b[2]));
        }
        if !data_in {
            return Ok(Vec::new());
        }
        let got = (u32::from_le_bytes(b[12..16].try_into().unwrap()) as usize).min(len);
        Ok(b[data_off..data_off + got].to_vec())
    }

    /// One tunnel round; returns the read data (info rounds). Errors unless the completion is all zero.
    fn round(h: &dyn WinIo, name: &str, block: &[u8; 64], read: bool, timeout_s: u32, completions: &mut Vec<String>) -> Result<Vec<u8>, String> {
        h.pass_cdb(&tunnel_cdb(true, 0xc0, 64), false, block, 0, timeout_s).map_err(|e| format!("{name}: {e}"))?;
        let data = if read {
            h.pass_cdb(&tunnel_cdb(false, 0xc2, 4096), true, &[], 4096, timeout_s).map_err(|e| format!("{name}: {e}"))?
        } else {
            h.pass_cdb(&tunnel_cdb(true, 0xc1, 512), false, &[0u8; 512], 0, timeout_s).map_err(|e| format!("{name}: {e}"))?;
            Vec::new()
        };
        let cq = h.pass_cdb(&tunnel_cdb(false, 0xc3, 16), true, &[], 16, timeout_s).map_err(|e| format!("{name}: {e}"))?;
        completions.push(format!("{name}:{}", cq.iter().map(|x| format!("{x:02x}")).collect::<String>()));
        if cq.len() != 16 || cq.iter().any(|&x| x != 0) {
            return Err(format!("{name}: completion not clean ({})", cq.iter().map(|x| format!("{x:02x}")).collect::<String>()));
        }
        Ok(data)
    }

    /// IOCTL_DISK_SET_DISK_ATTRIBUTES, DISK_ATTRIBUTE_OFFLINE, not persistent (a reboot brings it back).
    fn set_offline(h: &Handle, offline: bool) -> Result<(), String> {
        let mut b = vec![0u8; 40];
        b[0..4].copy_from_slice(&40u32.to_le_bytes());
        b[4] = 0; // Persist = FALSE
        b[8..16].copy_from_slice(&u64::from(offline).to_le_bytes());
        b[16..24].copy_from_slice(&1u64.to_le_bytes());
        ioctl(h, IOCTL_DISK_SET_DISK_ATTRIBUTES, &mut b, 40).map(|_| ())
    }

    /// One read-only look for an LBA format request: the gate, the same-format refusal, the size the new format gives, the Identify serial.
    pub fn plan_target(disk_number: u32, expect_identify_serial: Option<&str>, t: u8) -> Result<Plan, PurgeError> {
        let h = look_at(disk_number, open)?;
        let ctrl = identify(&h, 1, 0)?;
        let ns = identify(&h, 0, 1)?;
        let id = decode_ident(&ctrl, &ns).ok_or("Identify pages too short")?;
        gate(&id, expect_identify_serial)?;
        if let Some(m) = same_format_refusal(id.lbaf, t) {
            return Err(m.into());
        }
        let bytes = lba_format_target(&ns, t)?;
        Ok(Plan { method: Method::Format, want: Some(crate::bench::offline::Want { lbaf: t, bytes, ident: id.serial }), armed: None })
    }

    /// The made-up disk of a unit test, one per test thread: its adapter, and every question put to it. No disk is
    /// opened while it stands in.
    #[cfg(test)]
    mod fake {
        use std::cell::RefCell;

        #[derive(Default)]
        pub struct Disk {
            pub usb: Option<drive_routes::Driver>,
            /// (data type, value) of each property query: Identify 1 with its CNS, log 2, feature 3.
            pub asked: Vec<(u32, u32)>,
            /// The first answer takes as long as a slow adapter's.
            pub slow: bool,
            /// How the disk is attached cannot be read.
            pub unknown: bool,
        }

        thread_local! {
            pub static DISK: RefCell<Option<Disk>> = const { RefCell::new(None) };
        }

        /// None while no disk is set up.
        pub fn adapter() -> Option<Result<Option<drive_routes::Driver>, String>> {
            DISK.with(|d| d.borrow().as_ref().map(|d| if d.unknown { Err(drive_routes::Refusal::UnknownAttachment.to_string()) } else { Ok(d.usb.clone()) }))
        }

        pub fn answer(code: u32, buf: &mut [u8]) -> Result<usize, String> {
            if code == super::IOCTL_DISK_UPDATE_PROPERTIES {
                DISK.with(|d| d.borrow_mut().as_mut().expect("a test sets the disk up first").asked.push((0, code)));
                return Ok(0);
            }
            assert_eq!(code, super::IOCTL_STORAGE_QUERY_PROPERTY, "a look only queries");
            let word = |buf: &[u8], at: usize| u32::from_le_bytes(buf[at..at + 4].try_into().unwrap());
            let (kind, value) = (word(buf, 12), word(buf, 16));
            if kind == 2 {
                assert_eq!((word(buf, 20), word(buf, 36)), (0, 0), "log {value:02X}h is read from its first byte");
                assert_eq!(word(buf, 44), 1, "reading log {value:02X}h clears no event");
            }
            let slow = DISK.with(|d| {
                let mut d = d.borrow_mut();
                let d = d.as_mut().expect("a test sets the disk up first");
                d.asked.push((kind, value));
                std::mem::take(&mut d.slow)
            });
            if slow {
                std::thread::sleep(drive_routes::bridge::SLOW);
            }
            match kind {
                1 => {
                    buf[24..28].copy_from_slice(&40u32.to_le_bytes());
                    let page = &mut buf[48..48 + 4096];
                    if value == 1 {
                        page[0..2].copy_from_slice(&0x1987u16.to_le_bytes());
                        page[4..24].copy_from_slice(b"S4X1NX0ZTEST00001   ");
                        page[24..64].copy_from_slice(format!("{:<40}", "MODEL X").as_bytes());
                        page[64..72].copy_from_slice(b"EIFM31.2");
                        page[256..258].copy_from_slice(&3u16.to_le_bytes());
                        page[328..332].copy_from_slice(&2u32.to_le_bytes()); // SANICAP: block erase
                        page[516..520].copy_from_slice(&1u32.to_le_bytes());
                    } else {
                        page[25] = 1;
                        page[128 + 2] = 9;
                        page[132 + 2] = 12;
                    }
                }
                2 => buf[24..28].copy_from_slice(&40u32.to_le_bytes()),
                _ => buf[32..36].copy_from_slice(&1u32.to_le_bytes()),
            }
            Ok(buf.len())
        }
    }

    #[cfg(test)]
    mod look_tests {
        use super::*;
        use drive_routes::{bridge, Driver, Refusal};

        const CTRL: (u32, u32) = (1, 1);
        const NS: (u32, u32) = (1, 0);
        const VWC: (u32, u32) = (3, 6);
        const HEALTH: (u32, u32) = (2, 2);
        const SANITIZE_LOG: (u32, u32) = (2, 0x81);
        const RESCAN: (u32, u32) = (0, IOCTL_DISK_UPDATE_PROPERTIES);
        const SERIAL: &str = "S4X1NX0ZTEST00001";

        fn set_up(usb: Option<Driver>, slow: bool) {
            fake::DISK.with(|d| *d.borrow_mut() = Some(fake::Disk { usb, slow, ..Default::default() }));
        }
        fn asked() -> Vec<(u32, u32)> {
            fake::DISK.with(|d| std::mem::take(&mut d.borrow_mut().as_mut().unwrap().asked))
        }
        fn adapter(name: &str) -> Driver {
            Driver { usb: Some((0x0BDA, 0x9210)), plugged: format!("made-up adapter {name}"), ..Default::default() }
        }

        #[test]
        fn a_usb_disk_left_alone_is_asked_nothing_and_the_reason_is_given() {
            let usb = adapter("left alone");
            assert!(bridge::paced(&usb, || { std::thread::sleep(bridge::SLOW); Ok(()) }).is_ok());
            set_up(Some(usb), false);
            let why = Refusal::AdapterSilent.to_string();
            assert_eq!(preflight(0, None).err(), Some(why.clone()));
            assert_eq!(identify_state(0).err(), Some(why.clone()));
            assert_eq!(namespace_page(0).err(), Some(why.clone()));
            assert_eq!(controller_page(0).err(), Some(why.clone()));
            assert_eq!(health_read(0).err(), Some(why.clone()));
            #[cfg(feature = "gui")]
            assert_eq!(erase_options(0, Ok(())).err(), Some(why.clone()));
            assert_eq!(format_plan(0, None, false, Ok(())).err(), Some(why.clone()));
            assert_eq!(plan_target(0, None, 1).err().map(|e| e.msg), Some(why.clone()));
            assert_eq!(sanitize_preflight(0, None, SanitizeAction::Block, true).err(), Some(why));
            assert!(asked().is_empty());
        }

        #[test]
        fn a_disk_without_a_usb_adapter_is_asked_as_before() {
            set_up(None, false);
            assert!(preflight(0, None).is_ok());
            assert_eq!(asked(), [CTRL, NS, VWC]);
            assert!(identify_state(0).is_ok());
            assert_eq!(asked(), [NS, CTRL]);
            assert!(namespace_page(0).is_ok());
            assert!(controller_page(0).is_ok());
            assert_eq!(asked(), [NS, CTRL]);
            assert!(health_read(0).is_ok());
            assert_eq!(asked(), [HEALTH]);
            #[cfg(feature = "gui")]
            {
                assert!(erase_options(0, Ok(())).is_ok());
                assert_eq!(asked(), [CTRL, NS, SANITIZE_LOG]);
            }
            assert!(format_plan(0, None, false, Ok(())).is_ok());
            assert_eq!(asked(), [CTRL, NS]);
            let _ = plan_target(0, None, 1);
            assert_eq!(asked(), [CTRL, NS]);
            assert!(sanitize_preflight(0, None, SanitizeAction::Block, true).is_ok());
            assert_eq!(asked(), [CTRL, NS, SANITIZE_LOG]);
        }

        #[test]
        fn nothing_follows_a_slow_answer_from_a_usb_adapter() {
            set_up(Some(adapter("slow once")), true);
            let why = preflight(0, None).err().expect("the second question is not sent");
            assert!(why.contains(&Refusal::AdapterSilent.to_string()), "{why}");
            assert_eq!(asked(), [CTRL]);
        }

        #[test]
        fn the_reads_of_an_erase_under_way_do_not_wait_for_the_adapter_rule() {
            let usb = adapter("held disk");
            assert!(bridge::paced(&usb, || { std::thread::sleep(bridge::SLOW); Ok(()) }).is_ok());
            set_up(Some(usb), false);
            held_reads_go_out();
        }

        fn held_reads_go_out() {
            assert!(preflight_held(0, None).is_ok());
            assert!(identify_state_held(0).is_ok());
            assert_eq!(asked(), [CTRL, NS, VWC, NS, CTRL]);
            assert!(format_plan_held(0, Some(SERIAL), false, Ok(())).is_ok());
            assert_eq!(asked(), [CTRL, NS]);
            // The made-up log is all zero, so only what was asked is checked.
            let _ = sanitize_after_hold(0, None);
            assert_eq!(asked(), [CTRL, NS, SANITIZE_LOG]);
            assert!(rescan_and_verify(0, SERIAL, 512).is_ok());
            assert_eq!(asked(), [CTRL, NS, RESCAN, CTRL, NS]);
        }

        #[test]
        fn a_disk_whose_attachment_is_not_known_is_looked_at_by_nothing_but_the_held_reads() {
            fake::DISK.with(|d| *d.borrow_mut() = Some(fake::Disk { unknown: true, ..Default::default() }));
            let unknown = |why: Option<String>| assert!(why.as_deref().is_some_and(|why| why.contains(&Refusal::UnknownAttachment.to_string())), "{why:?}");
            unknown(preflight(0, None).err());
            unknown(identify_state(0).err());
            unknown(namespace_page(0).err());
            unknown(health_read(0).err());
            unknown(format_plan(0, None, false, Ok(())).err());
            unknown(plan_target(0, None, 1).err().map(|e| e.msg));
            unknown(sanitize_preflight(0, None, SanitizeAction::Block, true).err());
            assert!(asked().is_empty());
            held_reads_go_out();
        }
    }

    /// The NVMe calls the Format path makes, behind a trait so `format_on` runs its body on a fake in tests. `Handle` is the
    /// production implementor and delegates to the functions above.
    trait WinIo {
        fn identify_page(&self, cns: u32, nsid: u32) -> Result<Vec<u8>, String>;
        fn pass_cdb(&self, cdb: &[u8; 12], data_in: bool, out: &[u8], in_len: usize, timeout_s: u32) -> Result<Vec<u8>, String>;
        fn set_disk_offline(&self, offline: bool) -> Result<(), String>;
        /// The standard erase: a SCSI SANITIZE that StorNVMe sends as command 80h. Blocks until the drive is done.
        fn standard_erase(&self, action: SanitizeAction) -> sanitize::SendResult;
    }
    impl WinIo for Handle {
        fn identify_page(&self, cns: u32, nsid: u32) -> Result<Vec<u8>, String> {
            identify(self, cns, nsid)
        }
        fn pass_cdb(&self, cdb: &[u8; 12], data_in: bool, out: &[u8], in_len: usize, timeout_s: u32) -> Result<Vec<u8>, String> {
            pass(self, cdb, data_in, out, in_len, timeout_s)
        }
        fn set_disk_offline(&self, offline: bool) -> Result<(), String> {
            set_offline(self, offline)
        }
        fn standard_erase(&self, action: SanitizeAction) -> sanitize::SendResult {
            send_no_data(self, &action.cdb(), STANDARD_ERASE_TIMEOUT_S)
        }
    }

    /// Seconds Windows waits for a standard erase before it gives the call back.
    const STANDARD_ERASE_TIMEOUT_S: u32 = 1800;

    /// The route on this drive. `bus` is the verdict on the bus Windows reports. The standard route also needs a Windows build
    /// whose driver translates SCSI SANITIZE, and no driver setting that changes what it becomes.
    pub fn format_plan(disk_number: u32, expect: Option<&str>, crypto: bool, bus: Result<(), String>) -> Result<Result<FormatRoute, String>, String> {
        format_plan_on(&open_look(disk_number)?, expect, crypto, bus)
    }

    /// The same look again right before the send, with the disk held. It asks directly: whether the adapter can be looked
    /// up must not decide there.
    pub fn format_plan_held(disk_number: u32, expect: Option<&str>, crypto: bool, bus: Result<(), String>) -> Result<Result<FormatRoute, String>, String> {
        format_plan_on(&open_read(disk_number)?, expect, crypto, bus)
    }

    fn format_plan_on(h: &Handle, expect: Option<&str>, crypto: bool, bus: Result<(), String>) -> Result<Result<FormatRoute, String>, String> {
        let ctrl = identify(h, 1, 0)?;
        let id = decode_ident(&ctrl, &identify(h, 0, 1)?).ok_or("Identify pages too short")?;
        Ok(checked_route(&id, &ctrl, crypto, expect, &bus))
    }

    fn checked_route(id: &Ident, ctrl: &[u8], crypto: bool, expect: Option<&str>, bus: &Result<(), String>) -> Result<FormatRoute, String> {
        let route = format_route(id, ctrl, crypto, expect, true)?;
        if route == FormatRoute::Standard {
            bus.clone()?;
            check_build(os_build())?;
            // Only the driver in use matters: ForceCryptoEraseToUseFormatNVM turns a crypto Sanitize into command 80h, which is
            // the command asked for here.
            driver_check(id.vid, SanitizeAction::Block)?;
        }
        Ok(route)
    }

    /// `send_gate` runs after the identify, check and info rounds and right before the first Format byte: a refusal there
    /// sends no Format and is reported with `format_sent: false`.
    pub fn format_user_data(disk_number: u32, expect_identify_serial: Option<&str>, target_lbaf: Option<u8>, crypto: bool, run_holds_disk: bool, send_gate: &crate::bench::format_hold::SendGate<'_>) -> Result<PurgeRecord, PurgeError> {
        if let Some(t) = target_lbaf {
            check_requested_target(t)?;
        }
        let h = open(disk_number)?;
        let note = std::cell::RefCell::new(None);
        let gate = || {
            note.replace(Some(crate::handles::check_disk_holders(h.0, disk_number)?));
            send_gate()
        };
        let mut rec = format_on(&h, disk_number, expect_identify_serial, target_lbaf, crypto, run_holds_disk, &gate)?;
        if let Some(line) = note.into_inner() { rec.completions.push(line); }
        Ok(rec)
    }

    /// The Format body on an open drive: identity gate, LBA-format checks, check and info rounds, offline, the in-send gate,
    /// then the Format and its read back.
    fn format_on(h: &dyn WinIo, disk_number: u32, expect_identify_serial: Option<&str>, target_lbaf: Option<u8>, crypto: bool, run_holds_disk: bool, send_gate: &crate::bench::format_hold::SendGate<'_>) -> Result<PurgeRecord, PurgeError> {
        let ctrl = h.identify_page(1, 0)?;
        let ns = h.identify_page(0, 1)?;
        let id = decode_ident(&ctrl, &ns).ok_or("Identify pages too short")?;
        let route = if target_lbaf.is_some() {
            gate(&id, expect_identify_serial)?;
            FormatRoute::Vendor
        } else {
            format_route(&id, &ctrl, crypto, expect_identify_serial, true)?
        };
        let choice = if crypto { EraseChoice::FormatCrypto } else { EraseChoice::Format };
        // A requested LBA format is checked against what the namespace lists before anything is sent; the disk is taken offline
        // for the Format below unless the run already holds it offline.
        if let Some(m) = target_lbaf.and_then(|t| same_format_refusal(id.lbaf, t)) {
            return Err(m.into());
        }
        let (fmt_lbaf, new_bytes) = match target_lbaf {
            Some(t) => (t, Some(lba_format_target(&ns, t)?)),
            None => (id.lbaf, None),
        };
        let how = match new_bytes {
            Some(b) => format!("LBA format {} -> {} (data size {} -> {} bytes)", id.lbaf, fmt_lbaf, 1u32 << ns[128 + 4 * usize::from(id.lbaf) + 2], b),
            None => format!("LBA format {} (unchanged)", id.lbaf),
        };
        let mut rec = PurgeRecord { method: format!("{}: {}, namespace 1, {how}, {}", choice.label(), choice.command(), route.sent_as()), experimental: if new_bytes.is_some() { Some(EXPERIMENTAL.into()) } else { choice.experimental(Some(route), &id.firmware).map(Into::into) }, identify_serial: id.serial.clone(), model: id.model.clone(), firmware: id.firmware.clone(), lba_format: fmt_lbaf, lba_format_before: new_bytes.map(|_| id.lbaf), sector_bytes_after: new_bytes.unwrap_or(0), ..Default::default() };
        let vendor_block = if route == FormatRoute::Vendor {
            let block = format_block(fmt_lbaf)?;
            round(h, "check", &check_block(), false, 2, &mut rec.completions)?;
            let info = round(h, "info", &info_block(), true, 30, &mut rec.completions)?;
            check_info_page(&info, &id.firmware)?;
            Some(block)
        } else {
            None
        };
        let (take_offline, bring_online) = offline_plan(run_holds_disk);
        if take_offline {
            h.set_disk_offline(true).map_err(|e| format!("Could not take PhysicalDrive{disk_number} offline: {e}"))?;
        }
        let sent = std::cell::Cell::new(false);
        let refusal = std::cell::RefCell::new(None::<String>);
        let res = (|| {
            if vendor_block.is_some() {
                round(h, "check", &check_block(), false, 2, &mut rec.completions)?;
            }
            // The in-send gate: the hold's identity and holder checks, run after the rounds above and right before the first Format byte.
            if let Err(why) = send_gate() {
                *refusal.borrow_mut() = Some(why.clone());
                return Err(why);
            }
            let t0 = std::time::Instant::now();
            sent.set(true); // from here on a Format may have reached the drive
            match &vendor_block {
                Some(block) => {
                    round(h, "erase", block, false, 600, &mut rec.completions)?;
                }
                None => {
                    let r = h.standard_erase(if crypto { SanitizeAction::Crypto } else { SanitizeAction::Block });
                    rec.completions.push(r.text.clone());
                    if !r.ok {
                        return Err(r.text);
                    }
                }
            }
            rec.seconds = t0.elapsed().as_secs_f64();
            Ok::<(), String>(())
        })();
        if let Err(e) = res {
            if !sent.get() {
                if bring_online {
                    let _ = h.set_disk_offline(false);
                }
                let msg = match refusal.into_inner() {
                    Some(why) => format!("{why} No erase was sent."),
                    None => format!("The check round before the secure erase failed: {e}. No erase was sent."),
                };
                return Err(PurgeError { msg, format_sent: false, sanitize: false });
            }
            // The Format round failed or timed out: the drive may or may not have changed. It stays offline; its state is re-read.
            let state = match (h.identify_page(0, 1), h.identify_page(1, 0)) {
                (Ok(ns2), Ok(c2)) => {
                    if decode_ident(&c2, &ns2).map(|i| i.serial) != Some(id.serial.clone()) {
                        "the Identify serial read now does not match the drive that was erased".to_string()
                    } else {
                        match readback_outcome(&ns2, id.lbaf, Some(fmt_lbaf)) {
                            Ok((l, b)) => format!("Identify reports LBA format {l} ({b}-byte sectors)"),
                            Err(r) => r,
                        }
                    }
                }
                (Err(r), _) | (_, Err(r)) => format!("Identify could not be read: {r}"),
            };
            return Err(PurgeError { msg: format!("The secure erase step failed: {e}. A secure erase may have been sent: drive state unknown, not verified ({state}). PhysicalDrive{disk_number} is kept offline."), format_sent: true, sanitize: false });
        }
        // Read back on the same handle: what the drive now says is what gets recorded, not what was asked.
        let sent_err = |m: String| PurgeError { msg: format!("A secure erase may have been sent, and {m} Drive state unknown, not verified. PhysicalDrive{disk_number} is kept offline."), format_sent: true, sanitize: false };
        let ns_after = h.identify_page(0, 1).map_err(|e| sent_err(format!("Identify Namespace could not be read back ({e}).")))?;
        let ctrl_after = h.identify_page(1, 0).map_err(|e| sent_err(format!("Identify Controller could not be read back ({e}).")))?;
        if decode_ident(&ctrl_after, &ns_after).map(|i| i.serial) != Some(id.serial.clone()) {
            return Err(sent_err(format!("the Identify serial read back does not match {}.", id.serial)));
        }
        let (now, bytes_now) = readback_outcome(&ns_after, id.lbaf, new_bytes.map(|_| fmt_lbaf)).map_err(|e| sent_err(format!("{e}.")))?;
        rec.lba_format = now;
        rec.lba_format_before = (now != id.lbaf).then_some(id.lbaf);
        rec.sector_bytes_after = if now != id.lbaf { bytes_now } else { 0 };
        if bring_online {
            h.set_disk_offline(false).map_err(|e| sent_err(format!("the disk could not be brought back online ({e}).")))?;
        }
        Ok(rec)
    }


    /// Rescan (IOCTL_DISK_UPDATE_PROPERTIES re-reads the partition layout), then read Identify again: serial and sector size.
    /// Part of an erase under way, so it asks directly: the adapter rule could skip the check the disk is waiting for.
    pub fn rescan_and_verify(disk_number: u32, expect_identify_serial: &str, want_bytes: u32) -> Result<Vec<String>, String> {
        if expect_identify_serial.trim().is_empty() {
            return Err("no expected Identify serial: the rescan is refused (nothing was sent)".into());
        }
        let mut log = Vec::new();
        let h = open(disk_number)?;
        let norm = crate::probe::serial_guard::normalize_serial;
        // The serial is checked before anything is sent to the disk, even the rescan.
        let id0 = decode_ident(&identify(&h, 1, 0)?, &identify(&h, 0, 1)?).ok_or("Identify pages too short")?;
        if norm(&id0.serial) != norm(expect_identify_serial) {
            return Err(format!("PhysicalDrive{disk_number} reports serial {} before the rescan, not the formatted drive's; nothing was sent", id0.serial));
        }
        let mut b = vec![0u8; 8];
        match ioctl(&h, IOCTL_DISK_UPDATE_PROPERTIES, &mut b, 0) {
            Ok(_) => log.push(format!("PhysicalDrive{disk_number}: IOCTL_DISK_UPDATE_PROPERTIES ok (volume and partition layout re-read)")),
            Err(e) => return Err(format!("PhysicalDrive{disk_number}: IOCTL_DISK_UPDATE_PROPERTIES failed ({e}); the layout was not re-read, so the check fails")),
        }
        let ctrl = identify(&h, 1, 0)?;
        let ns = identify(&h, 0, 1)?;
        let id = decode_ident(&ctrl, &ns).ok_or("Identify pages too short")?;
        let serial_ok = norm(&id.serial) == norm(expect_identify_serial);
        let bytes = readback_outcome(&ns, id.lbaf, None).ok().map(|(_, b)| b);
        log.push(format!("Identify after the rescan: serial {} ({}), LBA format {}, sector bytes {:?}", id.serial, if serial_ok { "matches" } else { "DOES NOT MATCH" }, id.lbaf, bytes));
        online_decision(want_bytes, serial_ok, bytes).map_err(|e| format!("{e} ({})", log.join("; ")))?;
        Ok(log)
    }

    /// Sanitize Status log (81h), read only.
    pub fn identify_state(disk_number: u32) -> Result<(String, u8, u32), String> {
        identify_state_on(&open_look(disk_number)?)
    }

    /// The same for a disk held since an erase. It is asked directly: the disk stays offline until this answers.
    pub fn identify_state_held(disk_number: u32) -> Result<(String, u8, u32), String> {
        identify_state_on(&open_read(disk_number)?)
    }

    fn identify_state_on(h: &Handle) -> Result<(String, u8, u32), String> {
        let ns = identify(h, 0, 1)?;
        let id = decode_ident(&identify(h, 1, 0)?, &ns).ok_or("Identify pages too short")?;
        let (lbaf, bytes) = readback_outcome(&ns, id.lbaf, None)?;
        Ok((id.serial, lbaf, bytes))
    }

    pub fn namespace_page(disk_number: u32) -> Result<Vec<u8>, String> {
        identify(&open_look(disk_number)?, 0, 1)
    }

    pub fn controller_page(disk_number: u32) -> Result<Vec<u8>, String> {
        identify(&open_look(disk_number)?, 1, 0)
    }

    /// The Identify serial and the Identify Namespace page, read on one handle.
    #[cfg(feature = "gui")]
    pub fn serial_and_namespace(disk_number: u32) -> Result<(String, Vec<u8>), String> {
        let h = open_read(disk_number)?;
        let ns = identify(&h, 0, 1)?;
        let id = decode_ident(&identify(&h, 1, 0)?, &ns).ok_or("Identify pages too short")?;
        Ok((id.serial, ns))
    }

    /// Judges a disk held since an erase, so it asks directly: the disk stays offline until this answers.
    pub fn sanitize_after_hold(disk_number: u32, armed: Option<&sanitize::Armed>) -> Result<Option<String>, String> {
        let h = open_read(disk_number)?;
        no_pending_call(&decode_ident(&identify(&h, 1, 0)?, &identify(&h, 0, 1)?).ok_or("Identify pages too short")?.serial)?;
        sanitize::after_hold(armed, sanitize_log(&h).as_ref())
    }

    fn sanitize_log(h: &Handle) -> Option<SanitizeReading> {
        for prop in [50u32, 49] {
            let mut q = vec![0u8; 8 + 40 + 512];
            q[0..4].copy_from_slice(&prop.to_le_bytes());
            let w = |q: &mut Vec<u8>, at: usize, v: u32| q[8 + at..8 + at + 4].copy_from_slice(&v.to_le_bytes());
            w(&mut q, 0, 3); // ProtocolTypeNvme
            w(&mut q, 4, 2); // NVMeDataTypeLogPage
            w(&mut q, 8, 0x81);
            w(&mut q, 12, 0);
            w(&mut q, 16, 40);
            w(&mut q, 20, 512);
            w(&mut q, 36, 1); // SubValue4 bit 0 RetainAsynEvent: the read clears no asynchronous event
            let n = q.len();
            if ioctl(h, IOCTL_STORAGE_QUERY_PROPERTY, &mut q, n).is_ok() {
                let off = u32::from_le_bytes(q[8 + 16..8 + 20].try_into().unwrap()) as usize;
                if 8 + off + 512 <= q.len() {
                    return decode_sanitize_log(&q[8 + off..8 + off + 512]);
                }
            }
        }
        None
    }

    fn os_build() -> Option<u32> {
        use windows::Win32::System::SystemInformation::OSVERSIONINFOW;
        #[link(name = "ntdll", kind = "raw-dylib")]
        extern "system" {
            fn RtlGetVersion(info: *mut OSVERSIONINFOW) -> i32;
        }
        let mut v = OSVERSIONINFOW { dwOSVersionInfoSize: std::mem::size_of::<OSVERSIONINFOW>() as u32, ..Default::default() };
        // SAFETY: `v` is a live OSVERSIONINFOW with its size field set; RtlGetVersion writes only `v`.
        (unsafe { RtlGetVersion(&mut v) } == 0).then_some(v.dwBuildNumber)
    }

    /// SCSI_PASS_THROUGH for a command with no data (x64: 56 bytes, then 32 bytes of sense). DataIn 2 is
    /// SCSI_IOCTL_DATA_UNSPECIFIED.
    pub(super) fn no_data_buffer(cdb: &[u8; 10], timeout_s: u32) -> [u8; SPT_SIZE + SENSE_LEN] {
        let mut b = [0u8; SPT_SIZE + SENSE_LEN];
        b[0..2].copy_from_slice(&(SPT_SIZE as u16).to_le_bytes());
        b[6] = cdb.len() as u8;
        b[7] = SENSE_LEN as u8;
        b[8] = 2;
        b[16..20].copy_from_slice(&timeout_s.to_le_bytes());
        b[32..36].copy_from_slice(&(SPT_SIZE as u32).to_le_bytes());
        b[36..46].copy_from_slice(cdb);
        b
    }

    /// Sends one no-data command and blocks until Windows returns it.
    fn send_no_data(h: &Handle, cdb: &[u8; 10], timeout_s: u32) -> sanitize::SendResult {
        let mut b = no_data_buffer(cdb, timeout_s);
        let n = b.len();
        match ioctl(h, IOCTL_SCSI_PASS_THROUGH, &mut b, n) {
            Ok(_) => sanitize::SendResult::scsi(None, b[2], sanitize::decode_sense(&b[SPT_SIZE..])),
            Err(e) => sanitize::SendResult::scsi(Some(e), 0, None),
        }
    }

    /// A registry value's raw bytes. Ok(None) when the key or the value does not exist; Err when it cannot be read.
    fn reg_value(path: &str, name: &str) -> Result<Option<Vec<u8>>, ()> {
        use windows::Win32::System::Registry::RegQueryValueExW;
        let Some(k) = cluster::open(path)? else { return Ok(None) };
        let w = cluster::wide(name);
        let mut buf = vec![0u8; 65_536];
        let mut cb = buf.len() as u32;
        // SAFETY: `w` is NUL-terminated and `buf` holds `cb` bytes; both live for the call.
        let rc = unsafe { RegQueryValueExW(k, windows::core::PCWSTR(w.as_ptr()), None, None, Some(buf.as_mut_ptr()), Some(&mut cb)) };
        cluster::close(k);
        match rc.0 {
            0 => {
                buf.truncate(cb as usize);
                Ok(Some(buf))
            }
            2 => Ok(None),
            _ => Err(()),
        }
    }

    /// The Windows settings that change what a SCSI SANITIZE becomes: the native NVMe driver refuses it, and a listed controller
    /// gets its crypto erase as Format NVM, which the Sanitize Status log can never confirm.
    fn driver_check(vid: u16, action: SanitizeAction) -> Result<(), String> {
        let count = reg_value(r"SYSTEM\CurrentControlSet\Services\nvmedisk\Enum", "Count").map_err(|()| "Refused: the Windows NVMe driver in use could not be read.".to_string())?;
        if count.is_some_and(|b| b.iter().any(|v| *v != 0)) {
            return Err("Refused: Windows runs its native NVMe driver (nvmedisk) on this PC, which does not take this erase.".into());
        }
        if action == SanitizeAction::Crypto {
            let list = reg_value(r"SYSTEM\CurrentControlSet\Services\stornvme\Parameters\Device", "ForceCryptoEraseToUseFormatNVM").map_err(|()| "Refused: the Windows setting ForceCryptoEraseToUseFormatNVM could not be read.".to_string())?;
            let units: Vec<u16> = list.unwrap_or_default().chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            let entries: Vec<String> = units.split(|u| *u == 0).filter(|e| !e.is_empty()).map(String::from_utf16_lossy).collect();
            if sanitize::crypto_goes_out_as_format(&entries, vid) {
                return Err("Refused: the Windows setting ForceCryptoEraseToUseFormatNVM lists this controller's vendor, so Windows would send another command. Use the user data erase.".into());
            }
        }
        Ok(())
    }

    #[allow(clippy::type_complexity)] // the nested type is the stored shape; an alias would only move it
    pub fn sanitize_preflight(disk_number: u32, expect_identify_serial: Option<&str>, action: SanitizeAction, read_log: bool) -> Result<(u32, Option<SanitizeReading>, Result<(), String>), String> {
        let h = open_look(disk_number)?;
        let ctrl = identify(&h, 1, 0)?;
        let id = decode_ident(&ctrl, &identify(&h, 0, 1)?).ok_or("Identify pages too short")?;
        let cap = sanicap(&ctrl);
        // A drive without Sanitize has no such log, and refusing it adds an entry to its error log.
        let log = if read_log && cap & 7 != 0 { sanitize_log(&h) } else { None };
        let verdict = sanitize_gate(&id, cap, action, os_build(), log.as_ref(), expect_identify_serial).and_then(|()| driver_check(id.vid, action));
        Ok((cap, log, verdict))
    }

    /// The erases this drive offers. `bus` is the verdict on the bus Windows reports.
    #[cfg(feature = "gui")]
    pub fn erase_options(disk_number: u32, bus: Result<(), String>) -> Result<EraseOptions, String> {
        let h = open_look(disk_number)?;
        let ctrl = identify(&h, 1, 0)?;
        let id = decode_ident(&ctrl, &identify(&h, 0, 1)?).ok_or("Identify pages too short")?;
        let cap = sanicap(&ctrl);
        let log = if cap & 7 != 0 { sanitize_log(&h) } else { None };
        let verdict = |a: SanitizeAction| {
            bus.clone()?;
            sanitize_gate(&id, cap, a, os_build(), log.as_ref(), None)?;
            driver_check(id.vid, a)
        };
        let format = [false, true].map(|crypto| checked_route(&id, &ctrl, crypto, None, &bus));
        Ok(erase_offer(&id, format, [SanitizeAction::Block, SanitizeAction::Crypto].map(|a| (a, verdict(a))), log.as_ref()))
    }

    fn guarded_sanitize<T>(gate: &crate::bench::format_hold::SendGate<'_>, send: impl FnOnce() -> T) -> Result<T, PurgeError> {
        gate().map_err(|why| PurgeError { msg: format!("{why} No Sanitize was sent."), format_sent: false, sanitize: true })?;
        Ok(send())
    }

    #[test]
    fn sanitize_requires_a_passing_final_gate() {
        let err = guarded_sanitize(&|| Err("changed".into()), || panic!("unexpected send")).unwrap_err();
        assert!(!err.format_sent && err.sanitize);
        assert_eq!(guarded_sanitize(&|| Ok(()), || 42).unwrap(), 42);
    }

    #[test]
    fn the_no_data_pass_through_matches_the_sdk_struct() {
        use std::mem::{offset_of, size_of};
        use windows::Win32::Storage::IscsiDisc::SCSI_PASS_THROUGH as Spt;
        assert_eq!(size_of::<Spt>(), SPT_SIZE);
        let cdb = SanitizeAction::Crypto.cdb();
        let b = no_data_buffer(&cdb, 0x0102_0304);
        let d = |at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
        assert_eq!(u16::from_le_bytes([b[0], b[1]]) as usize, SPT_SIZE);
        assert_eq!((b[offset_of!(Spt, CdbLength)], b[offset_of!(Spt, SenseInfoLength)], b[offset_of!(Spt, DataIn)]), (10, 32, 2));
        assert_eq!((d(offset_of!(Spt, DataTransferLength)), d(offset_of!(Spt, TimeOutValue)), d(offset_of!(Spt, SenseInfoOffset))), (0, 0x0102_0304, SPT_SIZE as u32));
        assert_eq!(&b[offset_of!(Spt, Cdb)..offset_of!(Spt, Cdb) + 10], &cdb);
        assert_eq!(offset_of!(Spt, ScsiStatus), 2, "the status byte send_no_data reads");
        assert_eq!(b.iter().filter(|v| **v != 0).count(), 1 + 1 + 1 + 1 + 4 + 1 + 2, "every other byte is zero");
    }

    /// The device handle on its way to the thread that blocks in the call. A HANDLE is only a number; one thread uses it at a time.
    struct SendHandle(Handle);
    // SAFETY: the handle is moved, never shared, and Windows handles are valid on every thread of the process.
    unsafe impl Send for SendHandle {}

    /// The call's result and the log readings, each from its own thread, so a call that blocks for the whole erase never hides
    /// the drive's progress.
    struct Threads {
        rx: std::sync::mpsc::Receiver<sanitize::Msg>,
        t0: std::time::Instant,
        stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    }
    impl sanitize::Source for Threads {
        fn next(&mut self) -> Option<sanitize::Msg> {
            use std::sync::mpsc::RecvTimeoutError;
            match self.rx.recv_timeout(std::time::Duration::from_secs(1)) {
                Ok(m) => Some(m),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => {
                    std::thread::sleep(std::time::Duration::from_secs(1));
                    None
                }
            }
        }
        fn elapsed(&self) -> f64 {
            self.t0.elapsed().as_secs_f64()
        }
    }
    impl Drop for Threads {
        fn drop(&mut self) {
            self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// Writes one 4 KiB block at 1 MiB through the erase handle and flushes it, so the drive clears Global Data Erased. Only used
    /// on a drive whose log says nothing was written since its last Sanitize.
    fn write_arming_block(h: &Handle) -> Result<(), String> {
        use std::os::windows::{fs::FileExt, io::FromRawHandle};
        // SAFETY: the handle stays owned by `h`; ManuallyDrop keeps this File from closing it.
        let f = std::mem::ManuallyDrop::new(unsafe { std::fs::File::from_raw_handle(h.0 .0) });
        let block = [0x4d_u8; 4096];
        let n = f.seek_write(&block, 1 << 20).map_err(|e| e.to_string())?;
        if n != block.len() {
            return Err(format!("only {n} of {} bytes were written", block.len()));
        }
        f.sync_all().map_err(|e| e.to_string())
    }

    /// NVMe Sanitize as SCSI SANITIZE, on a disk the run holds offline. `send_gate` is the hold's own check.
    pub fn sanitize_user_data(disk_number: u32, expect_identify_serial: Option<&str>, action: SanitizeAction, send_gate: &crate::bench::format_hold::SendGate<'_>) -> Result<PurgeRecord, PurgeError> {
        use sanitize::{End, Limits, Msg};
        use std::sync::atomic::{AtomicBool, Ordering};
        let h = open(disk_number)?;
        let ctrl = identify(&h, 1, 0)?;
        let ns = identify(&h, 0, 1)?;
        let id = decode_ident(&ctrl, &ns).ok_or("Identify pages too short")?;
        let before = sanitize_log(&h);
        sanitize_gate(&id, sanicap(&ctrl), action, os_build(), before.as_ref(), expect_identify_serial)?;
        driver_check(id.vid, action)?;
        no_pending_call(&id.serial)?;
        let mut armed = before.expect("gate checked the log");
        let mut rec = PurgeRecord {
            method: format!("{}: {}, sent as SCSI SANITIZE, whole drive, LBA format {} (unchanged)", action.label(), action.command(), id.lbaf),
            identify_serial: id.serial.clone(),
            model: id.model.clone(),
            firmware: id.firmware.clone(),
            lba_format: id.lbaf,
            estimate_s: action.estimate(&armed),
            experimental: EraseChoice::from(action).experimental(None, &id.firmware).map(Into::into),
            ..Default::default()
        };
        let note = std::cell::RefCell::new(None);
        let gate = || {
            let line = crate::handles::check_disk_holders(h.0, disk_number)?;
            send_gate()?;
            note.replace(Some(line));
            Ok(())
        };
        if sanitize::needs_arming(&armed, action) {
            guarded_sanitize(&gate, || write_arming_block(&h))?.map_err(|e| format!("The block that makes this erase provable could not be written ({e}). No Sanitize was sent."))?;
            armed = sanitize_log(&h).ok_or("Unsafe: the Sanitize Status log could not be read after a write; no Sanitize was sent.")?;
            if armed.sos == 2 || armed.gde {
                return Err("Refused: the drive was erased this way before and its Sanitize Status log does not change after a write, so a new erase could not be proven. No Sanitize was sent. Write to the drive first, or choose the other erase.".into());
            }
            rec.completions.push("the drive was still blank from an earlier Sanitize: one 4 KiB block was written first, so the log can show this one".into());
        }
        let limits = Limits::of(action, &armed);
        let timeout = sanitize::send_timeout_secs(limits.total_s);
        rec.completions.push(format!("log before: SOS {} SPROG {} GDE {} SCDW10 {:08x}", armed.sos, armed.sprog, armed.gde, armed.scdw10));
        // The last look at this handle's drive: still the same serial, right before the send.
        guarded_sanitize(&gate, || ())?;
        let now = decode_ident(&identify(&h, 1, 0)?, &ns).ok_or("Identify pages too short")?;
        gate_serial(&now, Some(&id.serial))?;
        let last = sanitize_log(&h).ok_or("The Sanitize Status log could not be read right before the send. No Sanitize was sent.")?;
        if last.sos != armed.sos || last.scdw10 != armed.scdw10 || (last.gde && !armed.gde) {
            return Err("Refused: another Sanitize ran or is running on this drive since it was checked. No Sanitize was sent.".into());
        }
        armed = last;

        let (tx, rx) = std::sync::mpsc::channel();
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let t0 = std::time::Instant::now();
        let (send_tx, send_h, cdb) = (tx.clone(), SendHandle(h), action.cdb());
        let returned = std::sync::Arc::new(AtomicBool::new(false));
        let (send_returned, pending) = (returned.clone(), PendingCall::begin(&id.serial));
        std::thread::Builder::new()
            .name("mapio-sanitize-send".into())
            .spawn(move || {
                let h = send_h;
                let r = send_no_data(&h.0, &cdb, timeout);
                drop(pending);
                let _ = send_tx.send(Msg::Sent(r));
                send_returned.store(true, Ordering::SeqCst);
            })
            .map_err(|e| format!("The erase thread could not be started ({e}). No Sanitize was sent."))?;
        if let Some(line) = note.into_inner() {
            rec.completions.push(line);
        }
        let (poll_stop, poll_serial) = (stop.clone(), id.serial.clone());
        // Without this thread the monitor gets no readings and ends as "could not be read"; the erase itself is not affected.
        let _ = std::thread::Builder::new().name("mapio-sanitize-log".into()).spawn(move || {
            let mut h = None;
            while !poll_stop.load(Ordering::SeqCst) {
                if h.is_none() {
                    // The disk number is only a way to the drive: a handle on another drive gives no readings.
                    h = open_read(disk_number).ok().filter(|h| identify(h, 1, 0).ok().zip(identify(h, 0, 1).ok()).and_then(|(c, n)| decode_ident(&c, &n)).is_some_and(|i| gate_serial(&i, Some(&poll_serial)).is_ok()));
                }
                if tx.send(Msg::Log(h.as_ref().and_then(sanitize_log))).is_err() {
                    return;
                }
                let back = returned.load(Ordering::SeqCst);
                let gap = if back { sanitize::AFTER_CALL_GAP_S } else { sanitize::poll_gap_secs(t0.elapsed().as_secs_f64()) };
                let until = std::time::Instant::now() + std::time::Duration::from_secs_f64(gap);
                while std::time::Instant::now() < until && !poll_stop.load(Ordering::SeqCst) && returned.load(Ordering::SeqCst) == back {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
        });
        let mut src = Threads { rx, t0, stop };
        let mut said = None::<String>;
        let end = sanitize::monitor(&mut src, action, &armed, limits, &mut |p| {
            let text = sanitize::progress_text(action, p, &limits);
            if said.as_ref() != Some(&text) {
                crate::bench::run_status::say(&text);
                said = Some(text);
            }
        });
        rec.seconds = t0.elapsed().as_secs_f64();
        match end {
            End::Completed(r) => {
                rec.completions.push(format!("log at the end: SOS {} GDE {} SCDW10 {:08x}", r.sos, r.gde, r.scdw10));
                Ok(rec)
            }
            End::Refused(msg) => Err(PurgeError { msg, format_sent: false, sanitize: true }),
            End::Failed(msg) => Err(PurgeError { msg, format_sent: true, sanitize: true }),
        }
    }

    #[cfg(test)]
    mod format_on_tests {
        use super::*;
        use std::cell::RefCell;

        const SERIAL: &str = "S4X1NX0ZTEST00001";

        /// A fake drive for `format_on`: canned Identify pages (the values admin_tests uses), the vendor tunnel answered as a
        /// drive does, and one shared log of what was sent and toggled, in order.
        struct Fake<'a> {
            ctrl: Vec<u8>,
            ns: Vec<u8>,
            info: Vec<u8>,
            log: &'a RefCell<Vec<String>>,
        }

        fn fake(log: &RefCell<Vec<String>>) -> Fake<'_> {
            let mut ctrl = vec![0u8; 4096];
            ctrl[0..2].copy_from_slice(&0x1987u16.to_le_bytes());
            ctrl[4..24].copy_from_slice(format!("{SERIAL:<20}").as_bytes());
            ctrl[24..64].copy_from_slice(format!("{:<40}", "MODEL X").as_bytes());
            ctrl[64..72].copy_from_slice(b"EIFM31.2");
            ctrl[256..258].copy_from_slice(&3u16.to_le_bytes()); // OACS: Security Send/Receive and Format NVM
            ctrl[516..520].copy_from_slice(&1u32.to_le_bytes()); // NN
            let mut ns = vec![0u8; 4096];
            ns[25] = 1; // NLBAF: two formats listed (0-based)
            ns[128 + 2] = 9; // LBA format 0: 512 bytes
            ns[132 + 2] = 12; // LBA format 1: 4096 bytes
            let mut info = vec![0u8; 4096];
            info[..15].copy_from_slice(b"PS5018 EIFM31.2");
            Fake { ctrl, ns, info, log }
        }

        impl WinIo for Fake<'_> {
            fn identify_page(&self, cns: u32, _nsid: u32) -> Result<Vec<u8>, String> {
                Ok(if cns == 1 { self.ctrl.clone() } else { self.ns.clone() })
            }
            fn pass_cdb(&self, cdb: &[u8; 12], data_in: bool, out: &[u8], _in_len: usize, _timeout_s: u32) -> Result<Vec<u8>, String> {
                let spsp = u16::from_be_bytes([cdb[2], cdb[3]]);
                if data_in {
                    self.log.borrow_mut().push(format!("recv {spsp:02x}"));
                    return match spsp {
                        0xc2 => Ok(self.info.clone()),
                        0xc3 => Ok(vec![0u8; 16]),
                        _ => Err("unexpected SPSP".into()),
                    };
                }
                let format_block = spsp == 0xc0 && out.len() == 64 && out[0] == 0xd0 && out[48..52] == 0x80ffu32.to_le_bytes();
                self.log.borrow_mut().push(format!("send {spsp:02x}{}", if format_block { " format-block" } else { "" }));
                Ok(Vec::new())
            }
            fn standard_erase(&self, action: SanitizeAction) -> sanitize::SendResult {
                self.log.borrow_mut().push(format!("standard {:02x?}", action.cdb()));
                sanitize::SendResult::scsi(None, 0, None)
            }
            fn set_disk_offline(&self, offline: bool) -> Result<(), String> {
                self.log.borrow_mut().push(format!("offline {offline}"));
                Ok(())
            }
        }

        fn position(entries: &[String], what: &str) -> usize {
            entries.iter().position(|e| e == what).unwrap_or_else(|| panic!("{what} not in {entries:?}"))
        }

        #[test]
        fn a_refusal_at_the_in_send_gate_sends_no_format_block_and_puts_the_disk_back_online() {
            let log = RefCell::new(Vec::new());
            let drive = fake(&log);
            let gate = || {
                log.borrow_mut().push("gate".into());
                Err::<(), String>("The hold refused the send.".into())
            };
            let err = format_on(&drive, 0, Some(SERIAL), None, false, false, &gate).unwrap_err();
            assert!(!err.format_sent, "a refusal before the first secure erase byte is not a sent secure erase");
            assert_eq!(err.msg, "The hold refused the send. No erase was sent.");
            let entries = log.borrow();
            assert!(!entries.iter().any(|e| e.contains("format-block")), "a secure erase block was sent: {entries:?}");
            let gate_at = position(&entries, "gate");
            assert_eq!(entries[..gate_at].iter().filter(|e| *e == "send c1").count(), 2, "both check rounds send their data block before the gate: {entries:?}");
            assert!(position(&entries, "offline true") < gate_at, "the disk is taken offline before the gate: {entries:?}");
            assert_eq!(entries.last().map(String::as_str), Some("offline false"), "the disk is brought back online: {entries:?}");
        }

        #[test]
        fn a_drive_without_the_vendor_route_gets_one_scsi_sanitize_right_after_the_gate() {
            for (crypto, action) in [(false, 2), (true, 3)] {
                let log = RefCell::new(Vec::new());
                let mut drive = fake(&log);
                drive.ctrl[0..2].copy_from_slice(&0x144du16.to_le_bytes());
                drive.ctrl[524] = 4;
                let gate = || {
                    log.borrow_mut().push("gate".into());
                    Ok::<(), String>(())
                };
                let rec = format_on(&drive, 0, Some(SERIAL), None, crypto, true, &gate).unwrap();
                assert_eq!(*log.borrow(), ["gate".to_string(), format!("standard [48, 0{action}, 00, 00, 00, 00, 00, 00, 00, 00]")]);
                assert!(rec.method.contains("sent as SCSI SANITIZE") && rec.lba_format == 0, "{}", rec.method);
            }
        }

        #[test]
        fn a_passing_gate_is_the_last_thing_before_the_one_format_block() {
            let log = RefCell::new(Vec::new());
            let drive = fake(&log);
            let gate = || {
                log.borrow_mut().push("gate".into());
                Ok::<(), String>(())
            };
            let rec = format_on(&drive, 0, Some(SERIAL), None, false, false, &gate).expect("the secure erase goes through a passing gate");
            assert_eq!(rec.lba_format, 0, "the fake namespace is in LBA format 0 and the secure erase keeps it there");
            let entries = log.borrow();
            let formats: Vec<usize> = entries.iter().enumerate().filter(|(_, e)| e.contains("format-block")).map(|(i, _)| i).collect();
            assert_eq!(formats.len(), 1, "exactly one secure erase block: {entries:?}");
            assert!(position(&entries, "gate") < formats[0], "the gate runs before the secure erase byte: {entries:?}");
            assert_eq!(entries[formats[0] - 1], "gate", "nothing is sent between the gate and the secure erase block: {entries:?}");
            assert_eq!(entries[formats[0] + 1], "send c1", "the secure erase block is followed by its data block: {entries:?}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_values_match_the_recorded_blocks() {
        // Expected check values: fd29h for the LBA format 0 Format block, 91d2h for the check block.
        assert_eq!(u16::from_be_bytes([format_block(0).unwrap()[62], format_block(0).unwrap()[63]]), 0xfd29);
        assert_eq!(tunnel_check(&check_block()), 0x91d2);
        assert_eq!(tunnel_check(&info_block()), 0x7209);
        let f1 = format_block(1).unwrap();
        assert_eq!(u32::from_le_bytes(f1[56..60].try_into().unwrap()), 0x201, "SES 1, LBAF 1");
        assert_eq!(u32::from_le_bytes(f1[48..52].try_into().unwrap()), 0x80ff);
        assert_eq!(u32::from_le_bytes(f1[52..56].try_into().unwrap()), 1, "namespace 1");
        assert!(format_block(2).is_err(), "never a sector-size change");
    }

    #[test]
    fn set_feature_buffer_layout() {
        let b = set_feature_buffer(49, 6, 0);
        assert_eq!(b.len(), 76, "STORAGE_PROPERTY_SET header 8 + STORAGE_PROTOCOL_SPECIFIC_DATA_EXT 68");
        assert_eq!(&b[0..4], &49u32.to_le_bytes());
        assert_eq!(&b[8..12], &3u32.to_le_bytes(), "ProtocolTypeNvme");
        assert_eq!(&b[12..16], &3u32.to_le_bytes(), "NVMeDataTypeFeature");
        assert_eq!(&b[16..20], &6u32.to_le_bytes(), "FID 06h");
        assert_eq!(&b[20..24], &0u32.to_le_bytes(), "CDW11 WCE = 0");
        assert_eq!(set_feature_buffer(50, 6, 1)[20], 1);
    }

    #[test]
    fn decodes_the_health_log() {
        let mut d = vec![0u8; 512];
        d[1..3].copy_from_slice(&313u16.to_le_bytes());
        d[3] = 100;
        d[5] = 2;
        d[48..56].copy_from_slice(&1000u64.to_le_bytes());
        d[160..168].copy_from_slice(&3u64.to_le_bytes());
        d[216..220].copy_from_slice(&5u32.to_le_bytes());
        let h = decode_health(&d).unwrap();
        assert!((h.temperature_c - 39.85).abs() < 1e-9);
        assert_eq!((h.available_spare_pct, h.percent_used, h.data_written_bytes, h.media_errors, h.thermal_throttle_events[0]), (100, 2, 512_000_000.0, 3.0, 5));
        assert!(decode_health(&d[..200]).is_none());
    }

    #[test]
    fn cdbs() {
        assert_eq!(tunnel_cdb(true, 0xc0, 64), [0xb5, 0xfe, 0, 0xc0, 0, 0, 0, 0, 0, 64, 0, 0]);
        assert_eq!(tunnel_cdb(false, 0xc2, 4096), [0xa2, 0xfe, 0, 0xc2, 0, 0, 0, 0, 0x10, 0, 0, 0]);
    }

    fn ident() -> Ident {
        Ident { vid: 0x1987, serial: "TESTSERIAL0000000002".into(), model: "E18".into(), firmware: "EIFM31.2".into(), oacs: 0x17, cmic: 0, nn: 1, lbaf: 1, flbas: 1, metadata_bytes: 0, dps: 0 }
    }

    #[test]
    fn gate_refuses_everything_untested() {
        assert!(gate(&ident(), Some("TEST SERI AL00 0000 0002")).is_ok());
        assert!(gate(&Ident { firmware: "EIFG31.3".into(), lbaf: 0, flbas: 0, ..ident() }, None).is_ok());
        assert!(gate(&ident(), Some("OTHER")).is_err());
        assert!(gate(&Ident { vid: 0x144d, ..ident() }, None).is_err());
        assert!(gate(&Ident { firmware: "EIFM31.3".into(), ..ident() }, None).is_err());
        assert!(gate(&Ident { nn: 2, ..ident() }, None).is_err());
        assert!(gate(&Ident { cmic: 2, ..ident() }, None).is_err());
        assert!(gate(&Ident { oacs: 0x15, ..ident() }, None).is_err());
        assert!(gate(&Ident { lbaf: 2, flbas: 2, ..ident() }, None).is_err());
        assert!(gate(&Ident { metadata_bytes: 8, ..ident() }, None).is_err());
        assert!(gate(&Ident { dps: 1, ..ident() }, None).is_err());
    }

    #[test]
    fn decodes_identify_pages() {
        let mut c = vec![0u8; 4096];
        c[0..2].copy_from_slice(&0x1987u16.to_le_bytes());
        c[4..24].copy_from_slice(b"TESTSERIAL0000000002");
        c[64..72].copy_from_slice(b"EIFM31.2");
        c[256..258].copy_from_slice(&0x17u16.to_le_bytes());
        c[516..520].copy_from_slice(&1u32.to_le_bytes());
        let mut n = vec![0u8; 4096];
        n[26] = 1;
        let id = decode_ident(&c, &n).unwrap();
        assert_eq!((id.vid, id.serial.as_str(), id.firmware.as_str(), id.nn, id.lbaf), (0x1987, "TESTSERIAL0000000002", "EIFM31.2", 1, 1));
        assert!(gate(&id, None).is_ok());
    }

    #[test]
    fn info_page_must_name_the_controller_and_firmware() {
        let mut p = vec![0u8; 4096];
        p[100..106].copy_from_slice(b"PS5018");
        p[200..208].copy_from_slice(b"EIFM31.2");
        assert!(check_info_page(&p, "EIFM31.2").is_ok());
        assert!(check_info_page(&p, "EIFM31.3").is_err());
        assert!(check_info_page(&vec![0u8; 4096], "EIFM31.2").is_err());
    }
    #[test]
    fn sanitize_command_and_log() {
        assert_eq!(sanitize_sqe(SanitizeAction::Crypto)[40], 4);
        let e = sanitize_sqe(SanitizeAction::Block);
        assert_eq!(e[0], 0x84);
        assert_eq!(u32::from_le_bytes(e[40..44].try_into().unwrap()), 2, "CDW10 SANACT 2 block erase");
        assert!(e.iter().enumerate().all(|(i, &b)| b == 0 || i == 0 || i == 40));
        let mut l = [0u8; 512];
        l[0..2].copy_from_slice(&0x8000u16.to_le_bytes());
        l[2..4].copy_from_slice(&0x0102u16.to_le_bytes()); // SOS 2, GDE
        l[4..8].copy_from_slice(&2u32.to_le_bytes());
        l[12..16].copy_from_slice(&120u32.to_le_bytes());
        let r = decode_sanitize_log(&l).unwrap();
        assert_eq!((r.sprog, r.sos, r.gde, r.scdw10, r.est_block_secs), (0x8000, 2, true, 2, Some(120)));
        assert_eq!(sanitize_time_limit_secs(&r), 960);
        l[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(sanitize_time_limit_secs(&decode_sanitize_log(&l).unwrap()), 24 * 3600);
        assert!(decode_sanitize_log(&l[..19]).is_none());
    }

    #[test]
    fn protocol_command_layout() {
        let b = protocol_command_buffer(&sanitize_sqe(SanitizeAction::Block), 60);
        let d = |at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
        assert_eq!((d(0), d(4), d(8), d(12)), (1, 84, 3, 0x8000_0000));
        assert_eq!((d(24), d(28), d(40), d(44), d(56)), (64, 64, 60, 144, 1));
        assert_eq!(b[80], 0x84, "the submission entry starts at 80");
        assert_eq!(b.len(), 208);
    }

    #[test]
    fn protocol_results_classify_like_flash_eraser() {
        assert_eq!(classify_protocol(true, Some(1)), ProtocolForm::Success);
        assert_eq!(classify_protocol(true, Some(3)), ProtocolForm::Rejected);
        assert_eq!(classify_protocol(true, Some(0xff)), ProtocolForm::Rejected);
        for (ok, rs) in [(true, Some(0)), (true, Some(2)), (true, Some(5)), (true, None), (false, Some(1)), (false, Some(3)), (false, None)] {
            assert_eq!(classify_protocol(ok, rs), ProtocolForm::Transport, "{ok} {rs:?}");
        }
    }

    #[test]
    fn sanitize_gate_refuses_before_sending() {
        let mut id = ident();
        id.nn = 1;
        id.cmic = 0;
        let idle = SanitizeReading { sos: 1, ..Default::default() };
        assert!(sanitize_gate(&id, 0x2, SanitizeAction::Block, Some(26300), Some(&idle), None).is_ok());
        let refuse = |r: Result<(), String>| assert!(r.unwrap_err().starts_with("Refused:"));
        // The Windows build check (StorNVMe Sanitize support) only applies on Windows.
        #[cfg(windows)]
        refuse(sanitize_gate(&id, 0x2, SanitizeAction::Block, Some(19045), Some(&idle), None));
        #[cfg(windows)]
        {
            let host = sanitize_gate(&id, 0x2, SanitizeAction::Block, None, Some(&idle), None).unwrap_err();
            assert!(!host.starts_with("Refused:") && !purge_failure_continues(&PurgeError::from(host.as_str())), "a host read failure is not a gate verdict: {host}");
        }
        refuse(sanitize_gate(&id, 0x1, SanitizeAction::Block, Some(26300), Some(&idle), None));
        let unsafe_ = |r: Result<(), String>| assert!(r.unwrap_err().starts_with("Unsafe:"), "state unknown or a sanitize running must stop the run");
        unsafe_(sanitize_gate(&id, 0x2, SanitizeAction::Block, Some(26300), None, None));
        unsafe_(sanitize_gate(&id, 0x2, SanitizeAction::Block, Some(26300), Some(&SanitizeReading { sos: 2, ..Default::default() }), None));
        refuse(sanitize_gate(&id, 0x2, SanitizeAction::Block, Some(26300), Some(&idle), Some("OTHER")));
        refuse(sanitize_gate(&Ident { cmic: 2, ..id.clone() }, 0x2, SanitizeAction::Block, Some(26300), Some(&idle), None));
        refuse(sanitize_gate(&Ident { nn: 2, ..id.clone() }, 0x2, SanitizeAction::Block, Some(26300), Some(&idle), None));
        let mut ctrl = vec![0u8; 4096];
        ctrl[328] = 0x7;
        assert_eq!(sanicap(&ctrl), 7);
    }
}

#[cfg(test)]
mod lbaf_tests {
    use super::*;

    /// Identify Namespace like the E18's (read on 2026-12-09): NLBAF 1, LBAF 0 = 512 B, LBAF 1 = 4096 B, no metadata.
    fn e18_ns() -> Vec<u8> {
        let mut ns = vec![0u8; 4096];
        ns[25] = 1;
        ns[26] = 1;
        ns[128 + 2] = 9;
        ns[128 + 4 + 2] = 12;
        ns
    }

    #[test]
    fn the_e18_can_format_to_512_and_4096_byte_sectors_and_nothing_else() {
        let ns = e18_ns();
        assert_eq!(lba_format_target(&ns, 0), Ok(512));
        assert_eq!(lba_format_target(&ns, 1), Ok(4096));
        assert!(lba_format_target(&ns, 2).is_err(), "not tested on this route");
    }

    #[test]
    fn a_target_the_namespace_does_not_list_is_refused_and_the_4096_block_is_ok_when_allowed() {
        let mut ns = e18_ns();
        ns[25] = 0; // only LBAF 0 listed
        assert!(lba_format_target_in(&ns, 1, &[0, 1]).unwrap_err().contains("not offered"));
        assert_eq!(lba_format_target_in(&e18_ns(), 1, &[0, 1]), Ok(4096));
    }

    #[test]
    fn only_the_listed_formats_may_be_requested_even_when_it_is_the_current_one() {
        assert!(check_requested_target(0).is_ok());
        assert!(check_requested_target(1).is_ok(), "the rebuilt LBAF 1 block is a permitted target");
        let e = check_requested_target(2).unwrap_err();
        assert!(e.starts_with("Refused:") && e.contains("not supported"), "{e}");
        assert!(check_requested_target(7).is_err());
    }

    #[test]
    fn the_purge_serial_gates_compare_through_the_one_serial_rule_and_never_match_an_empty_serial() {
        // (Identify serial, expected serial, should the gate pass the serial check). The rule drops whitespace, `_` and `-`,
        // drops trailing dots and upper-cases; an interior `.` is kept. An empty side never matches.
        let rows: [(&str, Option<&str>, bool); 9] = [
            ("SN-1", Some("SN1"), true),
            ("SN_1", Some("sn 1"), true),
            ("SN1.", Some("SN1"), true),
            ("SN.1", Some("SN1"), false),
            ("SN1", Some("SN2"), false),
            ("SN1", None, true),
            ("", None, false),
            ("SN1", Some(""), false),
            ("- _", Some("-"), false),
        ];
        for (have, want, pass) in rows {
            let id = Ident { vid: 0, serial: have.into(), model: String::new(), firmware: String::new(), oacs: 0, cmic: 0, nn: 1, lbaf: 0, flbas: 0, metadata_bytes: 0, dps: 0 };
            assert_eq!(gate_serial(&id, want).is_ok(), pass, "gate_serial({have:?}, {want:?})");
            // gate() also refuses this fake drive for its vendor, so only the serial part of its answer is compared.
            let full = gate(&id, want).unwrap_err();
            assert_eq!(full.contains("serial"), !pass, "gate({have:?}, {want:?}) reported {full}");
        }
    }

    #[test]
    fn readback_must_match_the_requested_change() {
        let mut plan = Plan { method: Method::Format, want: None, armed: None };
        let mut record = PurgeRecord::default();
        assert!(plan.check_record(&record).is_ok());
        record.sector_bytes_after = 4096;
        assert!(plan.check_record(&record).is_err());
        plan.want = Some(crate::bench::offline::Want { lbaf: 1, bytes: 4096, ident: "fixture".into() });
        assert!(plan.check_record(&record).is_err());
        record.lba_format = 1;
        assert!(plan.check_record(&record).is_ok());
        record.sector_bytes_after = 512;
        assert!(plan.check_record(&record).is_err());
    }

    #[test]
    fn a_purge_with_no_hold_is_refused_before_any_send_and_says_so() {
        #[cfg(all(windows, feature = "gui"))]
        for method in [Method::Format, Method::Sanitize(SanitizeAction::Block), Method::Sanitize(SanitizeAction::Crypto)] {
            let plan = Plan { method, want: None, armed: None };
            let e = purge_user_data_at(u32::MAX, None, None, false, None, &plan, &|| panic!("no hold")).unwrap_err();
            assert_eq!(e.msg, NO_HOLD_REFUSAL);
        }
        let e = PurgeError::from(NO_HOLD_REFUSAL);
        assert!(!e.format_sent, "no hold means no send");
        assert!(e.msg.starts_with("Refused:") && e.msg.ends_with("No erase was sent."), "{}", e.msg);
    }

    #[test]
    fn a_note_on_a_purge_error_keeps_its_sent_flag_and_its_text() {
        use crate::bench::format_hold::HoldNote;
        let pre = PurgeError { msg: "The check round before the secure erase failed. No erase was sent.".into(), format_sent: false, sanitize: false };
        let noted = pre.with_note("The marker remains.");
        assert!(!noted.format_sent && noted.msg.ends_with("No erase was sent. The marker remains."), "{}", noted.msg);
        let sent = PurgeError { msg: "A secure erase may have been sent.".into(), format_sent: true, sanitize: true }.with_note("x");
        assert!(sent.format_sent && sent.sanitize);
    }

    #[test]
    fn a_string_error_is_a_pre_send_error_and_only_an_explicit_one_says_a_format_was_sent() {
        let e: PurgeError = String::from("Refused: x").into();
        assert!(!e.format_sent);
        assert!(PurgeError { msg: "m".into(), format_sent: true, sanitize: false }.format_sent);
    }

    #[test]
    fn only_a_refusal_before_any_send_lets_a_run_continue_unpurged() {
        assert!(purge_failure_continues(&PurgeError::from("Refused: untested firmware")));
        assert!(!purge_failure_continues(&PurgeError { msg: "Refused: x".into(), format_sent: true, sanitize: false }));
        assert!(!purge_failure_continues(&PurgeError::from(NOT_BUILT_MSG)), "a platform with no purge fails the run");
        assert!(!purge_failure_continues(&PurgeError::from("The secure erase step failed")));
    }

    #[test]
    fn a_disk_goes_online_after_a_size_change_only_when_serial_and_new_size_check_out() {
        assert!(online_decision(512, true, Some(512)).is_ok());
        assert!(online_decision(512, false, Some(512)).is_err());
        assert!(online_decision(512, true, Some(4096)).unwrap_err().contains("4096"));
        assert!(online_decision(512, true, None).is_err());
    }

    #[test]
    fn a_read_failure_before_the_purge_is_not_a_refusal_and_does_not_continue() {
        let io = PurgeError::from(format!("The drive could not be read before the purge: {}", "Identify pages too short"));
        assert!(!purge_failure_continues(&io), "an I/O failure fails the run");
        assert!(purge_failure_continues(&PurgeError::from("Refused: firmware EIFM31.3 has not been tested with this secure erase route.")));
    }

    #[cfg(windows)]
    fn plan_for_refusal_tests() -> Plan {
        Plan { method: Method::Format, want: None, armed: None }
    }

    #[test]
    fn a_target_equal_to_the_current_format_is_refused_before_any_send() {
        assert!(same_format_refusal(0, 0).unwrap().contains("nothing was sent"));
        assert!(same_format_refusal(1, 1).is_some() && same_format_refusal(0, 1).is_none() && same_format_refusal(1, 0).is_none());
    }

    #[cfg(windows)]
    #[test]
    fn an_unread_identify_serial_through_purge_user_data_at_fails_the_run_and_sends_nothing() {
        // The real entry point, before any device is opened: no serial (or a blank one) must be an error the runner does not continue on.
        for serial in [None, Some(""), Some("   ")] {
            let e = purge_user_data_at(u32::MAX, serial, None, true, None, &plan_for_refusal_tests(), &no_send_gate).unwrap_err();
            assert!(!e.format_sent && !e.msg.starts_with("Refused:") && !purge_failure_continues(&e), "{serial:?}: {}", e.msg);
            assert!(e.msg.contains("Identify serial"), "{}", e.msg);
        }
        // an LBA change without a serial or without the guard is refused before any I/O too, and with lba_format asked the run fails anyway
        assert!(purge_user_data_at(u32::MAX, Some("X"), Some(0), false, None, &plan_for_refusal_tests(), &no_send_gate).is_err());
        assert!(purge_user_data_at(u32::MAX, None, Some(0), true, None, &plan_for_refusal_tests(), &no_send_gate).is_err());
        // and the planner refuses a missing serial before it opens anything
        assert!(plan_purge(u32::MAX, Some("S"), Some(0), EraseChoice::FormatCrypto).unwrap_err().msg.contains("sector-size"), "a crypto erase never turns into a user data erase");
        assert!(plan_purge(u32::MAX, None, Some(0), EraseChoice::Format).is_err() && plan_purge(u32::MAX, Some("  "), None, EraseChoice::SanitizeBlock).is_err());
    }

    #[test]
    fn the_offer_lists_only_what_the_drive_supports_and_says_why_not() {
        let id = Ident { model: "M".into(), serial: "S".into(), firmware: "EIFM31.2".into(), ..Default::default() };
        let no = |t: &str| Err::<(), String>(format!("Refused: {t}."));
        let log = SanitizeReading { est_block_secs: Some(30), ..Default::default() };
        let block_only = erase_offer(&id, [no("not the tested drive").map(|()| FormatRoute::Vendor), no("no crypto 80h").map(|()| FormatRoute::Vendor)], [(SanitizeAction::Block, Ok(())), (SanitizeAction::Crypto, no("no crypto"))], Some(&log));
        assert_eq!(block_only.options.iter().map(|o| (o.id, o.estimate_s)).collect::<Vec<_>>(), vec![(EraseChoice::SanitizeBlock, Some(30))]);
        assert_eq!(block_only.not_offered, vec!["Sanitize (crypto): no crypto.", "NVMe secure erase (user data): not the tested drive.", "NVMe secure erase (crypto): no crypto 80h."]);
        let format_only = erase_offer(&id, [Ok(FormatRoute::Standard), Err("Refused: x.".into())], [(SanitizeAction::Block, no("no block")), (SanitizeAction::Crypto, no("no crypto"))], None);
        let vendor = erase_offer(&id, [Ok(FormatRoute::Vendor), Err("x".into())], [(SanitizeAction::Block, no("a")), (SanitizeAction::Crypto, no("b"))], None);
        assert_eq!(vendor.options[0].experimental.is_none(), cfg!(windows), "the label follows the route and the system");
        // The vendor route stays offered on the other firmware, and says that it is not proven there.
        let other = Ident { firmware: "EIFG31.3".into(), ..id.clone() };
        let unproven = erase_offer(&other, [Ok(FormatRoute::Vendor), Err("x".into())], [(SanitizeAction::Block, no("a")), (SanitizeAction::Crypto, no("b"))], None);
        assert_eq!(unproven.options[0].id, EraseChoice::Format);
        assert_eq!(unproven.options[0].experimental, Some(if cfg!(windows) { EXPERIMENTAL_FIRMWARE } else { EXPERIMENTAL }));
        assert_eq!(EraseChoice::Format.experimental(Some(FormatRoute::Standard), "EIFG31.3"), None, "the standard route is not judged by firmware");
        assert_eq!(EraseChoice::SanitizeCrypto.experimental(None, ""), Some(EXPERIMENTAL));
        assert_eq!(format_only.options.len(), 1);
        assert_eq!(format_only.options[0].id, EraseChoice::Format);
        assert!(erase_offer(&id, [Err("x".into()), Err("y".into())], [(SanitizeAction::Block, no("a")), (SanitizeAction::Crypto, no("b"))], None).options.is_empty());
        assert_eq!(serde_json::to_string(&EraseChoice::SanitizeCrypto).unwrap(), "\"sanitize_crypto\"");
        let labels = [EraseChoice::SanitizeBlock, EraseChoice::SanitizeCrypto, EraseChoice::Format, EraseChoice::FormatCrypto].map(EraseChoice::label);
        assert_eq!(labels, ["Sanitize (block)", "Sanitize (crypto)", "NVMe secure erase (user data)", "NVMe secure erase (crypto)"]);
        for o in block_only.options.iter().chain(&format_only.options) {
            assert!(!o.command.contains("ormat"), "{}", o.command);
        }
    }

    #[test]
    fn the_route_of_command_80h_follows_the_drive_and_the_system() {
        let id = Ident { vid: 0x144d, serial: "S".into(), oacs: 2, nn: 1, ..Default::default() };
        let page = |sanicap: u8, fna: u8| {
            let mut c = vec![0u8; 4096];
            c[328] = sanicap;
            c[524] = fna;
            c
        };
        for windows in [false, true] {
            assert_eq!(format_route(&id, &page(0, 0), false, Some("S"), windows), Ok(FormatRoute::Standard));
            assert_eq!(format_route(&id, &page(0, 4), true, Some("S"), windows), Ok(FormatRoute::Standard));
            assert!(format_route(&id, &page(0, 0), true, None, windows).unwrap_err().contains("crypto"));
            assert!(format_route(&id, &page(0, 0), false, Some("OTHER"), windows).is_err(), "another drive");
            for bad in [Ident { oacs: 0, ..id.clone() }, Ident { cmic: 2, ..id.clone() }, Ident { nn: 2, ..id.clone() }, Ident { metadata_bytes: 8, ..id.clone() }, Ident { dps: 1, ..id.clone() }, Ident { flbas: 0x20, ..id.clone() }] {
                assert!(format_route(&bad, &page(0, 0), false, None, windows).is_err(), "{bad:?}");
            }
        }
        // Windows turns its only command for this into a Sanitize on a drive that has that action.
        assert!(format_route(&id, &page(2, 0), false, None, true).unwrap_err().contains("Windows sends Sanitize (block)"));
        assert_eq!(format_route(&id, &page(2, 4), true, None, true), Ok(FormatRoute::Standard));
        assert_eq!(format_route(&id, &page(3, 4), false, None, false), Ok(FormatRoute::Standard), "Linux sends it itself");
        assert_eq!((format_cdw10(1, false), format_cdw10(0, true)), (0x201, 0x400));
    }

    #[test]
    fn crypto_needs_its_own_capability_bit() {
        let id = Ident { serial: "S".into(), nn: 1, ..Default::default() };
        let idle = SanitizeReading { sos: 1, ..Default::default() };
        assert!(sanitize_gate(&id, 0x2, SanitizeAction::Crypto, Some(26300), Some(&idle), None).is_err());
        assert!(sanitize_gate(&id, 0x1, SanitizeAction::Crypto, Some(26300), Some(&idle), None).is_ok());
    }

    #[test]
    fn the_lba_format_1_block_matches_the_rebuild_of_the_vendor_builder() {
        // Layout rule for the LBA format 1 block (see CHANGE_TARGETS); the check is CRC-16/XMODEM, big-endian.
        let b = format_block(1).unwrap();
        let nz: Vec<(usize, u8)> = b.iter().copied().enumerate().filter(|(_, v)| *v != 0).collect();
        assert_eq!(nz, vec![(0, 0xd0), (48, 0xff), (49, 0x80), (52, 0x01), (56, 0x01), (57, 0x02), (62, 0xba), (63, 0xfa)]);
        let z = format_block(0).unwrap();
        let diff: Vec<usize> = (0..64).filter(|&i| b[i] != z[i]).collect();
        assert_eq!(diff, vec![56, 62, 63], "only the LBAF byte and the check differ from the LBAF 0 block");
    }

    #[test]
    fn a_format_outside_the_allowed_set_is_refused_with_the_reason() {
        let e = lba_format_target_in(&e18_ns(), 1, &[0]).unwrap_err();
        assert!(e.contains("not an allowed change target") && e.contains("no erase was sent"), "{e}");
    }

    #[test]
    fn a_run_that_holds_the_disk_offline_makes_the_purge_toggle_nothing() {
        assert_eq!(offline_plan(true), (false, false), "guard holds it: no offline, no online");
        assert_eq!(offline_plan(false), (true, true), "no guard: the purge takes it offline and back");
    }

    #[test]
    fn the_read_back_is_what_gets_recorded_and_a_mismatch_names_the_state() {
        let mut ns = e18_ns();
        ns[26] = 0; // drive now at LBAF 0
        assert_eq!(readback_outcome(&ns, 1, Some(0)), Ok((0, 512)));
        assert_eq!(readback_outcome(&ns, 0, None), Ok((0, 512)));
        let e = readback_outcome(&ns, 1, None).unwrap_err();
        assert!(e.contains("LBA format 0") && e.contains("512"), "{e}");
        let mut still = e18_ns(); // still at LBAF 1 although 0 was asked
        let e = readback_outcome(&still, 1, Some(0)).unwrap_err();
        assert!(e.contains("LBA format 1") && e.contains("4096"), "{e}");
        still[128 + 4 + 2] = 0;
        assert!(readback_outcome(&still, 1, None).is_err());
    }

    #[test]
    fn a_format_the_namespace_does_not_list_or_that_carries_metadata_is_refused() {
        let mut ns = e18_ns();
        ns[128] = 8; // LBAF 0 with 8 bytes of metadata
        assert!(lba_format_target(&ns, 0).unwrap_err().contains("metadata"));
        let mut ns = e18_ns();
        ns[128 + 2] = 0; // unusable size
        assert!(lba_format_target(&ns, 0).unwrap_err().contains("unusable"));
        assert!(lba_format_target(&ns[..100], 0).is_err());
    }

    #[test]
    fn a_format_block_contains_the_requested_format_value() {
        let b = format_block(0).unwrap();
        assert_eq!(u32::from_le_bytes(b[56..60].try_into().unwrap()), 0x200);
        let b = format_block(1).unwrap();
        assert_eq!(u32::from_le_bytes(b[56..60].try_into().unwrap()), 0x201);
    }

    #[test]
    fn a_pending_erase_call_is_known_until_it_returns() {
        let p = PendingCall::begin(" fixture_PENDING_1 ");
        assert!(no_pending_call("FIXTURE_PENDING_1").unwrap_err().contains("restart Windows"));
        assert!(no_pending_call("FIXTURE_OTHER").is_ok());
        std::thread::spawn(move || drop(p)).join().unwrap();
        assert!(no_pending_call("FIXTURE_PENDING_1").is_ok());
    }
}

#[cfg(test)]
mod vwc_order_tests {
    use super::*;

    #[test]
    fn a_refused_gate_never_reaches_set_vwc() {
        let mut called = false;
        let r: Result<bool, String> = set_vwc_if_gated(|| Err("Refused: test".into()), || {
            called = true;
            Ok(true)
        });
        assert!(r.is_err());
        assert!(!called, "set_vwc must not run when the identity gate refuses");
    }

    #[test]
    fn a_passing_gate_runs_set_vwc_once() {
        let mut calls = 0;
        let r = set_vwc_if_gated(|| Ok(()), || {
            calls += 1;
            Ok(false)
        });
        assert_eq!(r, Ok(false));
        assert_eq!(calls, 1);
    }

}

// ---- Linux purge: the same commands as the Windows route, sent as NVMe admin commands (NVME_IOCTL_ADMIN_CMD) ----
// The core below is platform-neutral and runs its tests on every OS: it reaches the drive only through `Admin`, so the
// tests drive it with a recording fake. Only `linux_dev` (cfg linux) opens a device or calls ioctl.

/// `struct nvme_admin_cmd` (linux/nvme_ioctl.h) and the ioctl number, platform-neutral so the layout is tested on Windows too.
#[cfg(any(test, target_os = "linux"))]
pub mod admin {
    use super::*;
    use std::time::Instant;

    /// `struct nvme_admin_cmd`: 72 bytes, host byte order.
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct NvmeAdminCmd {
        pub opcode: u8,
        pub flags: u8,
        pub rsvd1: u16,
        pub nsid: u32,
        pub cdw2: u32,
        pub cdw3: u32,
        pub metadata: u64,
        pub addr: u64,
        pub metadata_len: u32,
        pub data_len: u32,
        pub cdw10: u32,
        pub cdw11: u32,
        pub cdw12: u32,
        pub cdw13: u32,
        pub cdw14: u32,
        pub cdw15: u32,
        pub timeout_ms: u32,
        pub result: u32,
    }

    /// _IOWR('N', 0x41, struct nvme_admin_cmd)
    pub const NVME_IOCTL_ADMIN_CMD: u64 = (3u64 << 30) | ((std::mem::size_of::<NvmeAdminCmd>() as u64) << 16) | ((b'N' as u64) << 8) | 0x41;
    /// _IO(0x12, 95): re-read the partition table of a block device (what IOCTL_DISK_UPDATE_PROPERTIES does on Windows).
    pub const BLKRRPART: u64 = 0x125f;
    /// _IO('N', 0x46): ask the kernel to rescan the controller's namespaces (the scan is queued, not waited for).
    pub const NVME_IOCTL_RESCAN: u64 = ((b'N' as u64) << 8) | 0x46;

    pub const OPC_GET_LOG_PAGE: u8 = 0x02;
    pub const OPC_IDENTIFY: u8 = 0x06;
    pub const OPC_SET_FEATURES: u8 = 0x09;
    pub const OPC_GET_FEATURES: u8 = 0x0a;
    pub const OPC_SECURITY_SEND: u8 = 0x81;
    pub const OPC_SECURITY_RECV: u8 = 0x82;
    /// Retain Asynchronous Events (CDW10 bit 15): a log read must not clear a pending event.
    pub const RAE: u32 = 1 << 15;
    /// Security Protocol FEh, the vendor tunnel (SCSI SECURITY PROTOCOL protocol FEh on Windows).
    pub const SECP_TUNNEL: u32 = 0xfe;
    /// Feature 06h, Volatile Write Cache.
    pub const FID_VWC: u32 = 6;
    pub const ADMIN_TIMEOUT_MS: u32 = 30_000;
    pub const SANITIZE_TIMEOUT_MS: u32 = 60_000;
    pub const OPC_FORMAT_NVM: u8 = 0x80;
    /// The command blocks until the drive is done.
    pub const FORMAT_TIMEOUT_MS: u32 = 1_800_000;

    /// _IOWR('N', 0x43, struct nvme_passthru_cmd): one I/O command on a namespace. The struct is `nvme_admin_cmd`.
    pub const NVME_IOCTL_IO_CMD: u64 = (3u64 << 30) | ((std::mem::size_of::<NvmeAdminCmd>() as u64) << 16) | ((b'N' as u64) << 8) | 0x43;
    pub const OPC_FLUSH: u8 = 0x00;
    pub const OPC_WRITE: u8 = 0x01;

    /// The two I/O commands of the arming write: NVMe Write of `len` bytes at byte 1 MiB of namespace 1, then Flush.
    pub fn arming_commands(block_bytes: u32, addr: u64, len: u32) -> Result<[NvmeAdminCmd; 2], String> {
        if block_bytes < 512 || !block_bytes.is_power_of_two() || len == 0 || !len.is_multiple_of(block_bytes) {
            return Err(format!("{len} bytes are not a whole number of {block_bytes}-byte blocks"));
        }
        let slba = (1u64 << 20) / u64::from(block_bytes);
        let write = NvmeAdminCmd {
            opcode: OPC_WRITE,
            nsid: 1,
            addr,
            data_len: len,
            cdw10: slba as u32,
            cdw11: (slba >> 32) as u32,
            cdw12: len / block_bytes - 1, // number of blocks, 0-based
            timeout_ms: ADMIN_TIMEOUT_MS,
            ..Default::default()
        };
        Ok([write, NvmeAdminCmd { opcode: OPC_FLUSH, nsid: 1, timeout_ms: ADMIN_TIMEOUT_MS, ..Default::default() }])
    }

    /// One admin command with its data. `out` is sent to the controller; otherwise `in_len` bytes come back.
    #[derive(Clone, Debug, PartialEq, Eq, Default)]
    pub struct Cmd {
        pub opcode: u8,
        pub nsid: u32,
        pub cdw10: u32,
        pub cdw11: u32,
        pub out: Vec<u8>,
        pub in_len: usize,
        pub timeout_ms: u32,
    }

    /// A completed command: the completion dword 0 (`result`) and the data read back.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Reply {
        pub result: u32,
        pub data: Vec<u8>,
    }

    /// A command that did not complete. `status` is the NVMe status the controller returned; None when the ioctl itself failed,
    /// in which case the command may or may not have reached the drive.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Fail {
        pub status: Option<u32>,
        pub msg: String,
    }

    /// The transport. The real one is the controller character device; tests use a fake.
    pub trait Admin {
        fn run(&mut self, cmd: &Cmd) -> Result<Reply, Fail>;
    }

    /// The ioctl struct for a command. `addr`/`data_len` describe the data buffer (0/0 when there is none).
    pub fn to_ioctl(cmd: &Cmd, addr: u64, data_len: u32) -> NvmeAdminCmd {
        NvmeAdminCmd {
            opcode: cmd.opcode,
            nsid: cmd.nsid,
            addr,
            data_len,
            cdw10: cmd.cdw10,
            cdw11: cmd.cdw11,
            timeout_ms: cmd.timeout_ms,
            ..Default::default()
        }
    }

    /// The command in a 64-byte submission entry (opcode 0, NSID 4, CDW10 40, CDW11 44), as `sanitize_sqe` builds it.
    pub fn cmd_from_sqe(sqe: &[u8; 64], timeout_ms: u32) -> Cmd {
        let w = |at: usize| u32::from_le_bytes([sqe[at], sqe[at + 1], sqe[at + 2], sqe[at + 3]]);
        Cmd { opcode: sqe[0], nsid: w(4), cdw10: w(40), cdw11: w(44), timeout_ms, ..Default::default() }
    }

    pub fn identify_cmd(cns: u32, nsid: u32) -> Cmd {
        Cmd { opcode: OPC_IDENTIFY, nsid, cdw10: cns, in_len: 4096, timeout_ms: ADMIN_TIMEOUT_MS, ..Default::default() }
    }

    /// Get Log Page for `lid`, `bytes` long (a multiple of 4), with RAE set.
    pub fn log_cmd(lid: u32, nsid: u32, bytes: usize) -> Cmd {
        let numd = (bytes / 4 - 1) as u32;
        Cmd { opcode: OPC_GET_LOG_PAGE, nsid, cdw10: (numd << 16) | RAE | lid, in_len: bytes, timeout_ms: ADMIN_TIMEOUT_MS, ..Default::default() }
    }

    /// Security Protocol in CDW10 bits 31:24, SP Specific in bits 23:8; the transfer length in CDW11.
    fn secp_cdw10(spsp: u16) -> u32 {
        (SECP_TUNNEL << 24) | (u32::from(spsp) << 8)
    }

    /// Security Send carrying `block` (the tunnel's OUT phase).
    pub fn tunnel_send(spsp: u16, block: Vec<u8>, timeout_ms: u32) -> Cmd {
        let n = block.len() as u32;
        Cmd { opcode: OPC_SECURITY_SEND, nsid: 0, cdw10: secp_cdw10(spsp), cdw11: n, out: block, in_len: 0, timeout_ms }
    }

    /// Security Receive of `len` bytes (the tunnel's IN phase).
    pub fn tunnel_recv(spsp: u16, len: usize, timeout_ms: u32) -> Cmd {
        Cmd { opcode: OPC_SECURITY_RECV, nsid: 0, cdw10: secp_cdw10(spsp), cdw11: len as u32, out: Vec::new(), in_len: len, timeout_ms }
    }

    /// `nvme0n1` -> (`nvme0`, 1). None for anything that is not an NVMe namespace name. Only the namespace number is taken from
    /// the name; the controller comes from `controller_of_namespace`, which reads the sysfs link.
    pub fn split_namespace_name(name: &str) -> Option<(String, u32)> {
        let rest = name.strip_prefix("nvme")?;
        let (ctrl, ns) = rest.split_once('n')?;
        if ctrl.is_empty() || !ctrl.bytes().all(|c| c.is_ascii_digit()) || ns.is_empty() || !ns.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        Some((format!("nvme{ctrl}"), ns.parse().ok()?))
    }

    /// The controller of a namespace and its namespace number. The controller is the target of
    /// `<sys_block>/<name>/device` (the link the kernel keeps to the namespace's own controller, which stays right behind
    /// multipath), not a split of the name. The link must name an `nvme<digits>` controller; a missing or other link is refused.
    /// The namespace number comes from the name, which must be a namespace name.
    pub fn controller_of_namespace(sys_block: &std::path::Path, name: &str) -> Result<(String, u32), String> {
        let (_, nsid) = split_namespace_name(name).ok_or_else(|| format!("Refused: {name} is not an NVMe namespace; nothing was sent."))?;
        let link = std::fs::read_link(sys_block.join(name).join("device"))
            .map_err(|e| format!("Refused: {name} has no controller link in sysfs ({e}); nothing was sent."))?;
        let ctrl = link.file_name().and_then(|s| s.to_str()).unwrap_or_default();
        if ctrl.starts_with("nvme-subsys") {
            return Err(format!(
                "Refused: {name} is reached through the NVMe subsystem {ctrl} (multipath), not one controller; MapIO does not choose a controller for it, so nothing was sent."
            ));
        }
        let digits = ctrl.strip_prefix("nvme").unwrap_or_default();
        if digits.is_empty() || !digits.bytes().all(|c| c.is_ascii_digit()) {
            return Err(format!("Refused: the controller link of {name} is not an nvme controller; nothing was sent."));
        }
        Ok((ctrl.to_string(), nsid))
    }

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    /// One vendor tunnel round (the Windows `round`): the command block, then the read phase or a zero-data phase, then the
    /// 16-byte completion, which must be all zero.
    pub fn tunnel_round(a: &mut dyn Admin, name: &str, block: &[u8; 64], read: bool, timeout_ms: u32, completions: &mut Vec<String>) -> Result<Vec<u8>, String> {
        let fail = |e: Fail| format!("{name}: {}", e.msg);
        a.run(&tunnel_send(0xc0, block.to_vec(), timeout_ms)).map_err(fail)?;
        let data = if read {
            a.run(&tunnel_recv(0xc2, 4096, timeout_ms)).map_err(fail)?.data
        } else {
            a.run(&tunnel_send(0xc1, vec![0u8; 512], timeout_ms)).map_err(fail)?;
            Vec::new()
        };
        let cq = a.run(&tunnel_recv(0xc3, 16, timeout_ms)).map_err(fail)?.data;
        completions.push(format!("{name}:{}", hex(&cq)));
        if cq.len() != 16 || cq.iter().any(|&x| x != 0) {
            return Err(format!("{name}: completion not clean ({})", hex(&cq)));
        }
        Ok(data)
    }

    pub fn identify(a: &mut dyn Admin, cns: u32, nsid: u32) -> Result<Vec<u8>, String> {
        let r = a.run(&identify_cmd(cns, nsid)).map_err(|e| format!("Identify (CNS {cns}) not read: {}", e.msg))?;
        if r.data.len() < 4096 {
            return Err(format!("Identify (CNS {cns}) not read: short Identify reply"));
        }
        Ok(r.data)
    }

    /// Get Features 06h (current): the write cache bit, or None when the read fails.
    pub fn vwc_read(a: &mut dyn Admin) -> Option<bool> {
        let cmd = Cmd { opcode: OPC_GET_FEATURES, cdw10: FID_VWC, timeout_ms: ADMIN_TIMEOUT_MS, ..Default::default() };
        a.run(&cmd).ok().map(|r| r.result & 1 == 1)
    }

    /// Set Features 06h, then read it back. Not saved (SV 0), as on Windows.
    pub fn vwc_set(a: &mut dyn Admin, on: bool) -> Result<bool, String> {
        let cmd = Cmd { opcode: OPC_SET_FEATURES, cdw10: FID_VWC, cdw11: u32::from(on), timeout_ms: ADMIN_TIMEOUT_MS, ..Default::default() };
        a.run(&cmd).map_err(|e| format!("Set Features 06h refused: {}", e.msg))?;
        let now = vwc_read(a).ok_or("write cache set, but the read-back failed")?;
        if now != on {
            return Err(format!("the drive accepted the request but the write cache still reads {}", if now { "enabled" } else { "disabled" }));
        }
        Ok(now)
    }

    pub fn health_log(a: &mut dyn Admin) -> Option<HealthLog> {
        let r = a.run(&log_cmd(0x02, 0xffff_ffff, 512)).ok()?;
        decode_health(&r.data)
    }

    pub fn sanitize_log(a: &mut dyn Admin) -> Option<SanitizeReading> {
        let r = a.run(&log_cmd(0x81, 0, 512)).ok()?;
        decode_sanitize_log(&r.data)
    }

    /// Read only: Identify both pages, the gate, and the write cache state.
    pub fn preflight(a: &mut dyn Admin, expect: Option<&str>) -> crate::purge::Preflight {
        let ctrl = identify(a, 1, 0)?;
        let ns = identify(a, 0, 1)?;
        let id = decode_ident(&ctrl, &ns).ok_or("Identify pages too short")?;
        let verdict = gate(&id, expect);
        Ok((id, verdict, vwc_read(a)))
    }

    /// Read only: the Identify serial, LBA format, data size and NSZE (in blocks) of namespace `nsid`, through its controller.
    pub fn identify_namespace_state(a: &mut dyn Admin, nsid: u32) -> Result<(String, u8, u32, u64), String> {
        let ns = identify(a, 0, nsid)?;
        let ctrl = identify(a, 1, 0)?;
        let id = decode_ident(&ctrl, &ns).ok_or("Identify pages too short")?;
        let (lbaf, bytes) = readback_outcome(&ns, id.lbaf, None)?;
        let nsze = u64::from_le_bytes(ns[0..8].try_into().map_err(|_| "Identify Namespace is too short for NSZE")?);
        Ok((id.serial, lbaf, bytes, nsze))
    }

    /// Read only: the drive's own Identify serial and the sector size of its current format.
    pub fn identify_state(a: &mut dyn Admin) -> Result<(String, u8, u32), String> {
        let ns = identify(a, 0, 1)?;
        let ctrl = identify(a, 1, 0)?;
        let id = decode_ident(&ctrl, &ns).ok_or("Identify pages too short")?;
        let (lbaf, bytes) = readback_outcome(&ns, id.lbaf, None)?;
        Ok((id.serial, lbaf, bytes))
    }


    /// Read only: SANICAP, the Sanitize log (only with `read_log`), and the Sanitize gate's verdict. Sends no command.
    #[allow(clippy::type_complexity)] // the nested type is the stored shape; an alias would only move it
    pub fn sanitize_preflight(a: &mut dyn Admin, expect: Option<&str>, action: SanitizeAction, read_log: bool) -> Result<(u32, Option<SanitizeReading>, Result<(), String>), String> {
        let ctrl = identify(a, 1, 0)?;
        let ns = identify(a, 0, 1)?;
        let id = decode_ident(&ctrl, &ns).ok_or("Identify pages too short")?;
        let cap = sanicap(&ctrl);
        let log = if read_log && cap & 7 != 0 { sanitize_log(a) } else { None };
        Ok((cap, log, sanitize_gate_admin(&id, cap, action, log.as_ref(), expect)))
    }

    /// The erases this drive offers. Read only (Identify and the Sanitize Status log).
    pub fn erase_options(a: &mut dyn Admin) -> Result<EraseOptions, String> {
        let ctrl = identify(a, 1, 0)?;
        let id = decode_ident(&ctrl, &identify(a, 0, 1)?).ok_or("Identify pages too short")?;
        let cap = sanicap(&ctrl);
        let log = if cap & 7 != 0 { sanitize_log(a) } else { None };
        let verdict = |x: SanitizeAction| (x, sanitize_gate_admin(&id, cap, x, log.as_ref(), None));
        let format = [false, true].map(|crypto| format_route(&id, &ctrl, crypto, None, false));
        Ok(erase_offer(&id, format, [verdict(SanitizeAction::Block), verdict(SanitizeAction::Crypto)], log.as_ref()))
    }

    /// One read-only look for an LBA format request (the Windows `plan_target`).
    pub fn plan_target(a: &mut dyn Admin, expect: Option<&str>, t: u8) -> Result<Plan, PurgeError> {
        let ctrl = identify(a, 1, 0)?;
        let ns = identify(a, 0, 1)?;
        let id = decode_ident(&ctrl, &ns).ok_or("Identify pages too short")?;
        gate(&id, expect)?;
        if let Some(m) = same_format_refusal(id.lbaf, t) {
            return Err(m.into());
        }
        let bytes = lba_format_target(&ns, t)?;
        Ok(Plan { method: Method::Format, want: Some(crate::bench::offline::Want { lbaf: t, bytes, ident: id.serial }), armed: None })
    }

    /// One read-only look: the route for an erase by command 80h, or this drive's refusal. The outer error is an unreadable drive.
    fn format_plan(a: &mut dyn Admin, expect: Option<&str>, crypto: bool) -> Result<Result<FormatRoute, String>, String> {
        let ctrl = identify(a, 1, 0)?;
        let id = decode_ident(&ctrl, &identify(a, 0, 1)?).ok_or("Identify pages too short")?;
        Ok(format_route(&id, &ctrl, crypto, expect, false))
    }

    /// NVMe Format NVM on namespace 1, keeping the LBA format in use.
    pub fn format_nvm_cmd(lbaf: u8, crypto: bool) -> Cmd {
        Cmd { opcode: OPC_FORMAT_NVM, nsid: 1, cdw10: format_cdw10(lbaf, crypto), timeout_ms: FORMAT_TIMEOUT_MS, ..Default::default() }
    }

    /// The Windows `plan_purge` checks, over the admin transport.
    pub fn plan_purge(a: &mut dyn Admin, expect_identify_serial: Option<&str>, target_lbaf: Option<u8>, choice: EraseChoice) -> Result<Plan, PurgeError> {
        let expect = expect_identify_serial.filter(|s| !s.trim().is_empty());
        if expect.is_none() {
            return Err(match target_lbaf {
                Some(_) => "Refused: an LBA format change needs the drive's Identify serial to bind the target; none was read.".into(),
                None => "The drive's Identify serial could not be read, so the purge cannot be bound to it.".into(),
            });
        }
        match (target_lbaf, choice.sanitize()) {
            (Some(_), _) if choice != EraseChoice::Format => Err("Refused: a sector-size change needs NVMe secure erase (user data); the chosen erase cannot change it. Nothing was sent.".into()),
            (Some(t), _) => {
                check_requested_target(t)?;
                plan_target(a, expect, t)
            }
            (None, Some(action)) => match sanitize_preflight(a, expect, action, true) {
                Ok((_, Some(log), Ok(()))) => Ok(Plan { method: Method::Sanitize(action), want: None, armed: Some(sanitize::Armed::planned(action, log)) }),
                Ok((_, None, Ok(()))) => Err("The Sanitize Status log could not be read before the erase. Nothing was sent.".into()),
                Ok((_, _, Err(why))) => Err(why.into()),
                Err(e) => Err(format!("The drive could not be read before the erase: {e}").into()),
            },
            (None, None) => match format_plan(a, expect, choice == EraseChoice::FormatCrypto) {
                Ok(Ok(_)) => Ok(Plan { method: if choice == EraseChoice::FormatCrypto { Method::FormatCrypto } else { Method::Format }, want: None, armed: None }),
                Ok(Err(why)) => Err(format!("{why} Choose an erase this drive supports.").into()),
                Err(e) => Err(format!("The drive could not be read before the purge: {e}").into()),
            },
        }
    }

    /// The Format purge over the admin transport: the Windows `format_user_data` checks in the same order. The caller holds the
    /// namespace exclusively for the whole call (the Linux counterpart of the offline disk).
    /// The Format over the admin transport. `send_gate` runs after the identify, check and info rounds and right before the Format
    /// round: a refusal there is a pre-send error (nothing was sent). Every error after the Format round carries `format_sent: true`.
    pub fn format_user_data(a: &mut dyn Admin, expect: Option<&str>, target_lbaf: Option<u8>, crypto: bool, send_gate: &crate::bench::format_hold::SendGate<'_>) -> Result<PurgeRecord, PurgeError> {
        if let Some(t) = target_lbaf {
            check_requested_target(t)?;
        }
        let ctrl = identify(a, 1, 0)?;
        let ns = identify(a, 0, 1)?;
        let id = decode_ident(&ctrl, &ns).ok_or("Identify pages too short")?;
        let route = if target_lbaf.is_some() {
            gate(&id, expect)?;
            FormatRoute::Vendor
        } else {
            format_route(&id, &ctrl, crypto, expect, false)?
        };
        let choice = if crypto { EraseChoice::FormatCrypto } else { EraseChoice::Format };
        if let Some(m) = target_lbaf.and_then(|t| same_format_refusal(id.lbaf, t)) {
            return Err(m.into());
        }
        let (fmt_lbaf, new_bytes) = match target_lbaf {
            Some(t) => (t, Some(lba_format_target(&ns, t)?)),
            None => (id.lbaf, None),
        };
        let how = match new_bytes {
            Some(b) => format!("LBA format {} -> {} (data size {} -> {} bytes)", id.lbaf, fmt_lbaf, 1u32 << ns[128 + 4 * usize::from(id.lbaf) + 2], b),
            None => format!("LBA format {} (unchanged)", id.lbaf),
        };
        let mut rec = PurgeRecord {
            method: format!("{}: {}, namespace 1, {how}, {}", choice.label(), choice.command(), route.sent_as()),
            experimental: if new_bytes.is_some() { Some(EXPERIMENTAL.into()) } else { choice.experimental(Some(route), &id.firmware).map(Into::into) },
            identify_serial: id.serial.clone(),
            model: id.model.clone(),
            firmware: id.firmware.clone(),
            lba_format: fmt_lbaf,
            lba_format_before: new_bytes.map(|_| id.lbaf),
            sector_bytes_after: new_bytes.unwrap_or(0),
            ..Default::default()
        };
        let vendor_block = if route == FormatRoute::Vendor {
            let block = format_block(fmt_lbaf)?;
            tunnel_round(a, "check", &check_block(), false, 2_000, &mut rec.completions)?;
            let info = tunnel_round(a, "info", &info_block(), true, 30_000, &mut rec.completions)?;
            check_info_page(&info, &id.firmware)?;
            if let Err(e) = tunnel_round(a, "check", &check_block(), false, 2_000, &mut rec.completions) {
                return Err(PurgeError { msg: format!("The check round before the secure erase failed: {e}. No erase was sent."), format_sent: false, sanitize: false });
            }
            Some(block)
        } else {
            None
        };
        // The in-send gate: the hold's identity and holder checks, run again after the rounds above and before the Format.
        if let Err(why) = send_gate() {
            return Err(PurgeError { msg: format!("{why} No erase was sent."), format_sent: false, sanitize: false });
        }
        let t0 = Instant::now();
        // From here on a Format may have reached the drive.
        let done = match &vendor_block {
            Some(block) => tunnel_round(a, "erase", block, false, 600_000, &mut rec.completions).map(|_| ()),
            None => {
                let r = a.run(&format_nvm_cmd(fmt_lbaf, crypto));
                let status = match &r {
                    Ok(_) => Some(0),
                    Err(f) => f.status,
                };
                rec.completions.push(status.map_or("command 80h: no status came back".into(), |s| format!("command 80h: status {s:x}h")));
                match r {
                    Ok(_) => Ok(()),
                    // Invalid opcode, invalid field, operation denied, invalid format: the drive did not start.
                    Err(f) if f.status.is_some_and(|s| matches!(s & 0x7ff, 0x001 | 0x002 | 0x015 | 0x10a)) => {
                        return Err(PurgeError { msg: format!("The drive refused the erase and did not start it ({}).", f.msg), format_sent: false, sanitize: false });
                    }
                    Err(f) => Err(f.msg),
                }
            }
        };
        if let Err(e) = done {
            // The drive may or may not have changed: its state is re-read and reported; the namespace stays held.
            let state = match (identify(a, 0, 1), identify(a, 1, 0)) {
                (Ok(ns2), Ok(c2)) => {
                    if decode_ident(&c2, &ns2).map(|i| i.serial) != Some(id.serial.clone()) {
                        "the Identify serial read now does not match the drive that was erased".to_string()
                    } else {
                        match readback_outcome(&ns2, id.lbaf, Some(fmt_lbaf)) {
                            Ok((l, b)) => format!("Identify reports LBA format {l} ({b}-byte sectors)"),
                            Err(r) => r,
                        }
                    }
                }
                (Err(r), _) | (_, Err(r)) => format!("Identify could not be read: {r}"),
            };
            return Err(PurgeError { msg: format!("The secure erase step failed: {e}. A secure erase may have been sent: drive state unknown, not verified ({state})."), format_sent: true, sanitize: false });
        }
        rec.seconds = t0.elapsed().as_secs_f64();
        let sent_err = |m: String| PurgeError { msg: format!("A secure erase may have been sent, and {m} Drive state unknown, not verified."), format_sent: true, sanitize: false };
        let ns_after = identify(a, 0, 1).map_err(|e| sent_err(format!("Identify Namespace could not be read back ({e}).")))?;
        let ctrl_after = identify(a, 1, 0).map_err(|e| sent_err(format!("Identify Controller could not be read back ({e}).")))?;
        if decode_ident(&ctrl_after, &ns_after).map(|i| i.serial) != Some(id.serial.clone()) {
            return Err(sent_err(format!("the Identify serial read back does not match {}.", id.serial)));
        }
        let (now, bytes_now) = readback_outcome(&ns_after, id.lbaf, new_bytes.map(|_| fmt_lbaf)).map_err(|e| sent_err(format!("{e}.")))?;
        rec.lba_format = now;
        rec.lba_format_before = (now != id.lbaf).then_some(id.lbaf);
        rec.sector_bytes_after = if now != id.lbaf { bytes_now } else { 0 };
        Ok(rec)
    }

    /// NVMe Sanitize over the admin transport: the Windows `sanitize_user_data` checks in the same order, and the same judge. `arm`
    /// writes one block when an older Sanitize would hide this one; it gets the block size. `send_gate` is the hold's own check.
    pub fn sanitize_user_data(a: &mut dyn Admin, expect: Option<&str>, action: SanitizeAction, send_gate: &crate::bench::format_hold::SendGate<'_>, arm: &mut dyn FnMut(u32) -> Result<(), String>, clock: &mut dyn FnMut() -> Box<dyn sanitize::Clock>) -> Result<PurgeRecord, PurgeError> {
        use sanitize::{End, Limits, Poll, SendResult};
        let ctrl = identify(a, 1, 0)?;
        let ns = identify(a, 0, 1)?;
        let id = decode_ident(&ctrl, &ns).ok_or("Identify pages too short")?;
        let before = sanitize_log(a);
        sanitize_gate_admin(&id, sanicap(&ctrl), action, before.as_ref(), expect)?;
        let mut armed = before.expect("gate checked the log");
        let mut rec = PurgeRecord {
            method: format!("{}: {}, {}, whole drive, LBA format {} (unchanged)", action.label(), action.command(), SanitizeAction::sent_as(), id.lbaf),
            identify_serial: id.serial.clone(),
            model: id.model.clone(),
            firmware: id.firmware.clone(),
            lba_format: id.lbaf,
            estimate_s: action.estimate(&armed),
            experimental: EraseChoice::from(action).experimental(None, &id.firmware).map(Into::into),
            ..Default::default()
        };
        let check = || send_gate().map_err(|why| PurgeError { msg: format!("{why} No Sanitize was sent."), format_sent: false, sanitize: true });
        if sanitize::needs_arming(&armed, action) {
            let (_, bytes) = readback_outcome(&ns, id.lbaf, None)?;
            let at = 128 + 4 * usize::from(id.lbaf);
            if ns[at] != 0 || ns[at + 1] != 0 {
                return Err("Refused: the drive was erased this way before and nothing was written since, so a new erase could not be proven, and MapIO does not write to an LBA format with metadata. No Sanitize was sent. Write to the drive first, or choose the other erase.".into());
            }
            check()?;
            arm(bytes).map_err(|e| format!("The block that makes this erase provable could not be written ({e}). No Sanitize was sent."))?;
            armed = sanitize_log(a).ok_or("Unsafe: the Sanitize Status log could not be read after a write; no Sanitize was sent.")?;
            if armed.sos == 2 || armed.gde {
                return Err("Refused: the drive was erased this way before and its Sanitize Status log does not change after a write, so a new erase could not be proven. No Sanitize was sent. Write to the drive first, or choose the other erase.".into());
            }
            rec.completions.push("the drive was still blank from an earlier Sanitize: one 4 KiB block was written first, so the log can show this one".into());
        }
        let limits = Limits::of(action, &armed);
        rec.completions.push(format!("log before: SOS {} SPROG {} GDE {} SCDW10 {:08x}", armed.sos, armed.sprog, armed.gde, armed.scdw10));
        // The last look: nobody else on the disk, still the same drive, no other Sanitize.
        check()?;
        let ctrl = identify(a, 1, 0)?;
        let now = decode_ident(&ctrl, &identify(a, 0, 1)?).ok_or("Identify pages too short")?;
        gate_serial(&now, Some(&id.serial))?;
        let last = sanitize_log(a).ok_or("The Sanitize Status log could not be read right before the send. No Sanitize was sent.")?;
        gate_device(&now, sanicap(&ctrl), action, Some(&last)).map_err(|e| format!("{e} No Sanitize was sent."))?;
        if last.sos != armed.sos || last.scdw10 != armed.scdw10 || (last.gde && !armed.gde) {
            return Err("Refused: another Sanitize ran or is running on this drive since it was checked. No Sanitize was sent.".into());
        }
        armed = last;

        let mut clock = clock();
        let t0 = clock.now();
        let sent = match a.run(&cmd_from_sqe(&sanitize_sqe(action), SANITIZE_TIMEOUT_MS)) {
            Ok(_) => SendResult::nvme(Some(0), ""),
            Err(f) => SendResult::nvme(f.status, &f.msg),
        };
        rec.completions.push(sent.text.clone());
        let mut said = None::<String>;
        let end = {
            let mut src = Poll::new(sent, clock.as_mut(), || sanitize_log(a));
            sanitize::monitor(&mut src, action, &armed, limits, &mut |p| {
                let text = sanitize::progress_text(action, p, &limits);
                if said.as_ref() != Some(&text) {
                    crate::bench::run_status::say(&text);
                    said = Some(text);
                }
            })
        };
        rec.seconds = clock.now() - t0;
        match end {
            End::Completed(r) => {
                rec.completions.push(format!("log at the end: SOS {} GDE {} SCDW10 {:08x}", r.sos, r.gde, r.scdw10));
                Ok(rec)
            }
            End::Refused(msg) => Err(PurgeError { msg, format_sent: false, sanitize: true }),
            End::Failed(msg) => Err(PurgeError { msg, format_sent: true, sanitize: true }),
        }
    }

    /// Rescan and Identify again (the Windows `rescan_and_verify`). The serial is checked before the rescan and nothing is sent
    /// when it differs or is blank; `reread` is the re-read of the partition table (BLKRRPART on Linux).
    pub fn rescan_and_verify(a: &mut dyn Admin, reread: &mut dyn FnMut() -> Result<String, String>, expect: &str, want_bytes: u32) -> Result<Vec<String>, String> {
        if expect.trim().is_empty() {
            return Err("no expected Identify serial: the rescan is refused (nothing was sent)".into());
        }
        let norm = crate::probe::serial_guard::normalize_serial;
        let mut log = Vec::new();
        let ctrl0 = identify(a, 1, 0)?;
        let ns0 = identify(a, 0, 1)?;
        let id0 = decode_ident(&ctrl0, &ns0).ok_or("Identify pages too short")?;
        if norm(&id0.serial) != norm(expect) {
            return Err(format!("the drive reports serial {} before the rescan, not the formatted drive's; nothing was sent", id0.serial));
        }
        log.push(reread().map_err(|e| format!("{e}; the layout was not re-read, so the check fails"))?);
        let ctrl = identify(a, 1, 0)?;
        let ns = identify(a, 0, 1)?;
        let id = decode_ident(&ctrl, &ns).ok_or("Identify pages too short")?;
        let serial_ok = norm(&id.serial) == norm(expect);
        let bytes = readback_outcome(&ns, id.lbaf, None).ok().map(|(_, b)| b);
        log.push(format!("Identify after the rescan: serial {} ({}), LBA format {}, sector bytes {:?}", id.serial, if serial_ok { "matches" } else { "DOES NOT MATCH" }, id.lbaf, bytes));
        online_decision(want_bytes, serial_ok, bytes).map_err(|e| format!("{e} ({})", log.join("; ")))?;
        Ok(log)
    }
}

/// The Linux device layer: the only code here that opens a device or calls ioctl.
#[cfg(target_os = "linux")]
pub(crate) mod linux_dev {
    // Only the synchronous final check may exempt the controller file borrowed by this send.
    thread_local! {
        static SENDING: std::cell::Cell<Option<i32>> = const { std::cell::Cell::new(None) };
    }

    // The namespace descriptor the run holds, for the one write that goes out under the hold.
    thread_local! {
        static HELD: std::cell::Cell<Option<i32>> = const { std::cell::Cell::new(None) };
    }

    /// Runs `f` with the held namespace's descriptor at hand. The caller keeps the descriptor open for the whole call.
    pub(crate) fn with_held_fd<T>(fd: Option<i32>, f: impl FnOnce() -> T) -> T {
        struct Reset(Option<i32>);
        impl Drop for Reset {
            fn drop(&mut self) { HELD.set(self.0); }
        }
        let _reset = Reset(HELD.replace(fd));
        f()
    }

    /// Writes one 4 KiB block at 1 MiB and flushes it, so the drive clears Global Data Erased. It goes out as NVMe commands on the
    /// held descriptor: a second open for writing would wake udev on close, and its look at the disk would fail the next check.
    fn write_arming_block(block_bytes: u32) -> Result<(), String> {
        let fd = HELD.get().ok_or("the run's hold on the namespace is not at hand")?;
        let block = [0x4d_u8; 4096];
        for (mut c, what) in admin::arming_commands(block_bytes, block.as_ptr() as u64, block.len() as u32)?.into_iter().zip(["NVMe Write", "NVMe Flush"]) {
            // SAFETY: `c` is a live nvme_passthru_cmd; its data pointer addresses `block`, alive for the whole call and only read by
            // the Write, and is null for the Flush. `fd` is the namespace descriptor the caller of `with_held_fd` keeps open.
            let r = unsafe { libc::ioctl(fd, admin::NVME_IOCTL_IO_CMD as _, &mut c as *mut NvmeAdminCmd) };
            if r < 0 {
                return Err(format!("{what} failed: {}", std::io::Error::last_os_error()));
            }
            if r > 0 {
                return Err(format!("{what}: NVMe status {r:#x}"));
            }
        }
        Ok(())
    }

    /// Sanitize is offered on a local PCIe drive only: over a network it would reach a drive in another machine.
    fn local_drive(ctrl: &str) -> Result<(), String> {
        let name = ctrl.trim_start_matches("/dev/");
        match std::fs::read_to_string(format!("/sys/class/nvme/{name}/transport")) {
            Ok(t) if t.trim() == "pcie" => Ok(()),
            Ok(t) => Err(format!("Refused: this drive is attached over {}, not PCIe.", t.trim())),
            Err(e) => Err(format!("Refused: how this drive is attached could not be read ({e}).")),
        }
    }

    pub(crate) fn sending_fd() -> Option<i32> {
        SENDING.get()
    }

    fn check_with_controller(fd: i32, check: &crate::bench::format_hold::SendGate<'_>) -> Result<(), String> {
        struct Reset(Option<i32>);
        impl Drop for Reset {
            fn drop(&mut self) { SENDING.set(self.0); }
        }
        let _reset = Reset(SENDING.replace(Some(fd)));
        check()
    }

    use super::admin::{self, Admin, Cmd, Fail, NvmeAdminCmd, Reply, BLKRRPART, NVME_IOCTL_ADMIN_CMD, NVME_IOCTL_RESCAN};
    use super::*;
    use crate::probe::purge::open_busy_refusal;
    use std::fs::{File, OpenOptions};
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;

    /// The controller character device (`/dev/nvmeN`): every admin command is sent here.
    pub struct Ctrl {
        file: File,
        path: String,
    }

    impl Admin for Ctrl {
        fn run(&mut self, cmd: &Cmd) -> Result<Reply, Fail> {
            let mut buf = if cmd.out.is_empty() { vec![0u8; cmd.in_len] } else { cmd.out.clone() };
            let (addr, len) = if buf.is_empty() { (0u64, 0u32) } else { (buf.as_mut_ptr() as u64, buf.len() as u32) };
            let mut c: NvmeAdminCmd = admin::to_ioctl(cmd, addr, len);
            // SAFETY: `c` is a live nvme_admin_cmd; its data pointer addresses `buf`, alive for the whole call, and is null when there is no data.
            let r = unsafe { libc::ioctl(self.file.as_raw_fd(), NVME_IOCTL_ADMIN_CMD as _, &mut c as *mut NvmeAdminCmd) };
            if r < 0 {
                return Err(Fail { status: None, msg: format!("NVME_IOCTL_ADMIN_CMD failed: {}", std::io::Error::last_os_error()) });
            }
            if r > 0 {
                return Err(Fail { status: Some(r as u32), msg: format!("NVMe status {r:#x}") });
            }
            buf.truncate(cmd.in_len);
            Ok(Reply { result: c.result, data: buf })
        }
    }

    /// Write commands need the controller open for writing (the kernel checks it per command); reads open read-only.
    fn open_ctrl(path: &str, write: bool) -> Result<Ctrl, String> {
        OpenOptions::new()
            .read(true)
            .write(write)
            .open(path)
            .map(|file| Ctrl { file, path: path.to_string() })
            .map_err(|e| format!("Could not open {path}: {e}"))
    }

    /// The namespace block device, opened exclusively (O_EXCL) and held for the whole run: the Linux counterpart of Windows'
    /// offline. A mounted, swapped or dm/md/LVM-held namespace is refused (EBUSY), before anything is sent.
    fn hold_ns(name: &str) -> Result<File, String> {
        let path = format!("/dev/{name}");
        OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_EXCL)
            .open(&path)
            .map_err(|e| open_busy_refusal(e.raw_os_error(), &path).unwrap_or_else(|| format!("Could not open {path} exclusively: {e}")))
    }

    /// Disk number -> (namespace name, controller device). NVMe namespace 1 only: the purge refuses any other namespace, and the Format
    /// block's NSID field is 0 (`format_block`).
    fn target(disk_number: u32) -> Result<(String, String), String> {
        target_in(std::path::Path::new("/sys/block"), disk_number)
    }

    /// `target` over a sysfs block directory. `disk_number` is the N of `nvmeNn1`, the number every other part of a Linux run uses;
    /// the controller comes from the namespace's link.
    pub(crate) fn target_in(sys_block: &std::path::Path, disk_number: u32) -> Result<(String, String), String> {
        let listed = crate::probe::serial_guard::linux_disk_ids(sys_block)?;
        let instance = format!("nvme{disk_number}");
        let mut names = listed.into_iter().map(|(n, _)| n).filter(|n| admin::split_namespace_name(n).is_some_and(|(c, _)| c == instance));
        let name = names.next().ok_or_else(|| format!("Refused: {instance} has no namespace in /sys/block; nothing was sent."))?;
        if let Some(other) = names.next() {
            return Err(format!("Refused: {instance} has more than one namespace ({name}, {other}); nothing was sent."));
        }
        let (controller, nsid) = admin::controller_of_namespace(sys_block, &name)?;
        if nsid != 1 {
            return Err(format!("Refused: {name} is namespace {nsid}; the purge formats namespace 1 only; nothing was sent."));
        }
        Ok((name, format!("/dev/{controller}")))
    }

    /// Re-read through the held namespace and the controller (Windows: IOCTL_DISK_UPDATE_PROPERTIES). BLKRRPART re-reads the
    /// partition table. NVME_IOCTL_RESCAN asks the kernel to rescan the namespaces so the block size can follow a Format; a
    /// failure there is logged, not fatal. The Identify read after this is the check; the sysfs size is logged only.
    fn reread(ns: &File, ctrl_fd: i32, name: &str) -> Result<String, String> {
        // SAFETY: BLKRRPART takes no argument and `ns` is the namespace block device this run opened.
        let r = unsafe { libc::ioctl(ns.as_raw_fd(), BLKRRPART as _) };
        if r < 0 {
            return Err(format!("{name}: BLKRRPART failed ({})", std::io::Error::last_os_error()));
        }
        // SAFETY: NVME_IOCTL_RESCAN takes no argument and `ctrl_fd` is the controller this run has open.
        let rescan = unsafe { libc::ioctl(ctrl_fd, NVME_IOCTL_RESCAN as _) };
        let rescan = if rescan < 0 {
            format!("NVME_IOCTL_RESCAN not triggered ({})", std::io::Error::last_os_error())
        } else {
            "NVME_IOCTL_RESCAN queued".to_string()
        };
        let size = std::fs::read_to_string(format!("/sys/block/{name}/queue/logical_block_size"))
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|_| "unreadable".to_string());
        Ok(format!("{name}: BLKRRPART ok (partition layout re-read); {rescan}; sysfs logical block size {size} (logged, not the check)"))
    }

    pub fn identity_gate(disk_number: u32, identify_serial: &str) -> Result<(), String> {
        let (name, _) = target(disk_number)?;
        crate::probe::serial_guard::linux_identity_gate(&name, identify_serial)
    }

    pub fn preflight(disk_number: u32, expect: Option<&str>) -> crate::purge::Preflight {
        let (_, ctrl) = target(disk_number)?;
        admin::preflight(&mut open_ctrl(&ctrl, false)?, expect)
    }

    pub fn set_vwc(disk_number: u32, on: bool) -> Result<bool, String> {
        let (_, ctrl) = target(disk_number)?;
        admin::vwc_set(&mut open_ctrl(&ctrl, true)?, on)
    }

    pub fn health_read(disk_number: u32) -> Result<HealthLog, String> {
        let (_, ctrl) = target(disk_number)?;
        admin::health_log(&mut open_ctrl(&ctrl, false)?).ok_or_else(|| "the health log (02h) was not read".into())
    }

    pub fn identify_state(disk_number: u32) -> Result<(String, u8, u32), String> {
        let (_, ctrl) = target(disk_number)?;
        admin::identify_state(&mut open_ctrl(&ctrl, false)?)
    }


    #[allow(clippy::type_complexity)] // the nested type is the stored shape; an alias would only move it
    pub fn sanitize_preflight(disk_number: u32, expect: Option<&str>, action: SanitizeAction, read_log: bool) -> Result<(u32, Option<SanitizeReading>, Result<(), String>), String> {
        let (_, ctrl) = target(disk_number)?;
        let (cap, log, verdict) = admin::sanitize_preflight(&mut open_ctrl(&ctrl, false)?, expect, action, read_log)?;
        Ok((cap, log, verdict.and_then(|()| local_drive(&ctrl))))
    }

    pub fn erase_options(disk_number: u32) -> Result<EraseOptions, String> {
        let (_, ctrl) = target(disk_number)?;
        let mut o = admin::erase_options(&mut open_ctrl(&ctrl, false)?)?;
        if let Err(why) = local_drive(&ctrl) {
            o.options.clear();
            o.not_offered = vec![why.trim_start_matches("Refused: ").to_string()];
        }
        Ok(o)
    }

    /// Reads log 81h of the drive behind `ctrl` (`/dev/nvmeN`) after a Sanitize and judges it (`sanitize::after_hold`).
    pub fn sanitize_after_hold_at(ctrl: &str, armed: Option<&sanitize::Armed>) -> Result<Option<String>, String> {
        sanitize::after_hold(armed, admin::sanitize_log(&mut open_ctrl(ctrl, false)?).as_ref())
    }

    pub fn plan_purge(disk_number: u32, expect: Option<&str>, target_lbaf: Option<u8>, choice: EraseChoice) -> Result<Plan, PurgeError> {
        let (_, ctrl) = target(disk_number)?;
        local_drive(&ctrl)?;
        admin::plan_purge(&mut open_ctrl(&ctrl, false)?, expect, target_lbaf, choice)
    }

    /// The Sanitize under the run's hold: the same binding as `format_user_data`. It acts on the whole controller; the gates allow
    /// one namespace only, and that is the one held.
    pub fn sanitize_user_data(disk_number: u32, expect: Option<&str>, action: SanitizeAction, run_holds_disk: bool, bound: Option<&str>, send_gate: &crate::bench::format_hold::SendGate<'_>) -> Result<PurgeRecord, PurgeError> {
        on_bound(disk_number, run_holds_disk, bound, |ctrl| {
            local_drive(&ctrl.path)?;
            let fd = ctrl.file.as_raw_fd();
            admin::sanitize_user_data(ctrl, expect, action, &|| check_with_controller(fd, send_gate), &mut write_arming_block, &mut || Box::new(sanitize::Wall::default()))
        })
    }

    /// `run_holds_disk`: the caller's coordinator holds a namespace exclusively, and `bound` names it. The Format is an admin
    /// command on the controller's character device, which the namespace's O_EXCL open does not gate; the hold keeps other
    /// exclusive openers off the namespace. The send is refused unless the disk number still resolves to the bound namespace,
    /// and the coordinator must have registered that namespace. A second O_EXCL open would be refused while the hold is up, so
    /// none is taken on this path. `send_gate` is the hold's pre-send check, run again right before the Format round.
    #[allow(clippy::too_many_arguments)] // the Windows entry's arguments, and the namespace that is held
    pub fn format_user_data(disk_number: u32, expect: Option<&str>, target_lbaf: Option<u8>, crypto: bool, run_holds_disk: bool, bound: Option<&str>, send_gate: &crate::bench::format_hold::SendGate<'_>) -> Result<PurgeRecord, PurgeError> {
        on_bound(disk_number, run_holds_disk, bound, |ctrl| {
            let fd = ctrl.file.as_raw_fd();
            admin::format_user_data(ctrl, expect, target_lbaf, crypto, &|| check_with_controller(fd, send_gate))
        })
    }

    /// Runs `send` on the controller of the namespace the run holds, or refuses: no hold, no name for it, or a disk number that
    /// now resolves to another namespace.
    fn on_bound(disk_number: u32, run_holds_disk: bool, bound: Option<&str>, send: impl FnOnce(&mut Ctrl) -> Result<PurgeRecord, PurgeError>) -> Result<PurgeRecord, PurgeError> {
        // No hold-less send path: an erase without the run's namespace hold is refused before the disk is resolved.
        if let Some(why) = crate::bench::format_hold::send_refusal(run_holds_disk) {
            return Err(PurgeError::from(why));
        }
        let (name, _) = target(disk_number)?;
        let bound = bound.ok_or_else(|| PurgeError::from("Refused: the run holds a namespace but names none; nothing was sent."))?;
        crate::bench::format_hold::send_on_bound(
            bound,
            &name,
            || {
                crate::bench::require_coordinator_hold(std::path::Path::new(&format!("/dev/{bound}")), false).map_err(|e| PurgeError::from(e.to_string()))?;
                let (controller, _) = admin::controller_of_namespace(std::path::Path::new("/sys/block"), bound).map_err(PurgeError::from)?;
                let mut ctrl = open_ctrl(&format!("/dev/{controller}"), true)?;
                send(&mut ctrl)
            },
            PurgeError::from,
        )
    }

    /// The Identify of namespace `nsid` through the controller device, read only.
    pub fn identify_namespace_at(ctrl: &str, nsid: u32) -> Result<(String, u8, u32, u64), String> {
        admin::identify_namespace_state(&mut open_ctrl(ctrl, false)?, nsid)
    }

    pub fn rescan_and_verify(disk_number: u32, expect: &str, want_bytes: u32) -> Result<Vec<String>, String> {
        if expect.trim().is_empty() {
            return Err("no expected Identify serial: the rescan is refused (nothing was sent)".into());
        }
        let (name, ctrl) = target(disk_number)?;
        let ns = hold_ns(&name)?;
        let mut ctrl = open_ctrl(&ctrl, false)?;
        let fd = ctrl.file.as_raw_fd();
        let mut rr = || reread(&ns, fd, &name);
        admin::rescan_and_verify(&mut ctrl, &mut rr, expect, want_bytes)
    }
}

/// Tests for the Linux admin core: a fake drive (no device is opened), the ioctl layout and the command bytes.
#[cfg(test)]
mod admin_tests {
    use super::admin::*;
    use super::*;

    /// A USB disk is `sdX`, and the reads here open only the controller of an `nvmeNn1`.
    #[cfg(target_os = "linux")]
    #[test]
    fn no_read_of_this_module_reaches_a_usb_disk() {
        let sys = std::env::temp_dir().join(format!("made-up-usb-sys-{}", std::process::id()));
        std::fs::create_dir_all(sys.join("sda/device")).unwrap();
        // The NVMe disk beside it has a link to its controller, as sysfs has.
        std::fs::create_dir_all(sys.join("nvme0n1")).unwrap();
        std::fs::create_dir_all(sys.join("controllers/nvme0")).unwrap();
        std::os::unix::fs::symlink(sys.join("controllers/nvme0"), sys.join("nvme0n1/device")).unwrap();
        assert_eq!(super::linux_dev::target_in(&sys, 0), Ok(("nvme0n1".to_string(), "/dev/nvme0".to_string())));
        // Every other number is refused, the one the disk list gives `sda` (1) included.
        for number in 1..3 {
            let why = super::linux_dev::target_in(&sys, number).expect_err("refused");
            assert!(why.contains("has no namespace"), "{why}");
        }
        std::fs::remove_dir_all(&sys).unwrap();
    }

    const SERIAL: &str = "S4X1NX0ZTEST00001";

    /// A fake drive of the tested controller that answers the admin commands the core sends, and records every command.
    struct Dev {
        ctrl: Vec<u8>,
        ns: Vec<u8>,
        info: Vec<u8>,
        log81: Vec<u8>,
        wc: bool,
        sent: Vec<Cmd>,
        fail_at: Option<usize>,
        completion: u8,
        /// A Format block is acknowledged but leaves the namespace's LBA format as it was.
        ignore_format: bool,
        /// The Identify Controller page the drive reports once a Format has reached it (a different serial, for example).
        ctrl_after_format: Option<Vec<u8>>,
        formatted: bool,
        /// What the drive does with a Sanitize.
        sanitize: OnSanitize,
        /// The status of the standard erase command 80h; 0 is success.
        format_status: u32,
    }

    #[derive(Clone, Copy, PartialEq)]
    enum OnSanitize {
        /// Runs, and is done at the third look.
        Completes,
        /// Starts and never moves on.
        Stalls,
        /// Answers with success and does nothing.
        Ignores,
        /// Refuses with this status.
        Refuses(u32),
    }

    /// A clock that jumps instead of waiting.
    #[derive(Clone, Default)]
    struct Jump(std::rc::Rc<std::cell::Cell<f64>>);
    impl sanitize::Clock for Jump {
        fn now(&self) -> f64 {
            self.0.get()
        }
        fn sleep(&mut self, seconds: f64) {
            self.0.set(self.0.get() + seconds);
        }
    }

    fn erase(dev: &mut Dev, action: SanitizeAction, arm: &mut dyn FnMut(u32) -> Result<(), String>) -> (Result<PurgeRecord, PurgeError>, f64) {
        let clock = Jump::default();
        let r = sanitize_user_data(dev, Some(SERIAL), action, &no_send_gate, arm, &mut || Box::new(clock.clone()));
        (r, clock.0.get())
    }
    fn no_arming(_: u32) -> Result<(), String> {
        panic!("this erase needs no block written first")
    }
    fn sanitizes(dev: &Dev) -> Vec<u32> {
        dev.sent.iter().filter(|c| c.opcode == 0x84).map(|c| c.cdw10).collect()
    }

    impl Dev {
        fn new() -> Self {
            let mut ctrl = vec![0u8; 4096];
            ctrl[0..2].copy_from_slice(&0x1987u16.to_le_bytes());
            ctrl[4..24].copy_from_slice(format!("{SERIAL:<20}").as_bytes());
            ctrl[24..64].copy_from_slice(format!("{:<40}", "MODEL X").as_bytes());
            ctrl[64..72].copy_from_slice(b"EIFM31.2");
            ctrl[256..258].copy_from_slice(&3u16.to_le_bytes()); // OACS: Security Send/Receive and Format NVM
            ctrl[328..332].copy_from_slice(&3u32.to_le_bytes()); // SANICAP: crypto and block erase
            ctrl[516..520].copy_from_slice(&1u32.to_le_bytes()); // NN
            let mut ns = vec![0u8; 4096];
            ns[25] = 1; // NLBAF: two formats listed (0-based)
            ns[128 + 2] = 9; // LBA format 0: 512 bytes
            ns[132 + 2] = 12; // LBA format 1: 4096 bytes
            let mut info = vec![0u8; 4096];
            info[..15].copy_from_slice(b"PS5018 EIFM31.2");
            Dev {
                ctrl,
                ns,
                info,
                log81: vec![0u8; 512],
                wc: false,
                sent: Vec::new(),
                fail_at: None,
                completion: 0,
                ignore_format: false,
                ctrl_after_format: None,
                formatted: false,
                sanitize: OnSanitize::Completes,
                format_status: 0,
            }
        }
        fn tunnel_sends(&self) -> Vec<&Cmd> {
            self.sent.iter().filter(|c| c.opcode == OPC_SECURITY_SEND).collect()
        }
        fn sent_format(&self) -> bool {
            self.tunnel_sends().iter().any(|c| c.out.len() == 64 && c.out[0] == 0xd0 && c.out[48..52] == 0x80ffu32.to_le_bytes())
        }
        fn index_of_format_send(&self) -> Option<usize> {
            self.sent.iter().position(|c| c.opcode == OPC_SECURITY_SEND && c.out == format_block(1).unwrap().to_vec())
        }
    }

    impl Admin for Dev {
        fn run(&mut self, cmd: &Cmd) -> Result<Reply, Fail> {
            self.sent.push(cmd.clone());
            if self.fail_at == Some(self.sent.len() - 1) {
                return Err(Fail { status: Some(0x2), msg: "NVMe status 0x2".into() });
            }
            let ok = |data: Vec<u8>| Ok(Reply { result: 0, data });
            match cmd.opcode {
                OPC_IDENTIFY => ok(if cmd.cdw10 == 1 {
                    match (&self.ctrl_after_format, self.formatted) {
                        (Some(after), true) => after.clone(),
                        _ => self.ctrl.clone(),
                    }
                } else {
                    self.ns.clone()
                }),
                OPC_GET_LOG_PAGE if cmd.cdw10 & 0xff == 0x81 => {
                    let page = self.log81.clone();
                    if page[2] & 7 == 2 && self.sanitize == OnSanitize::Completes {
                        // Each look moves it on by half; the third shows the end, with Global Data Erased.
                        let at = u16::from_le_bytes([page[0], page[1]]);
                        self.log81[0..2].copy_from_slice(&at.saturating_add(0x8000).to_le_bytes());
                        if at >= 0x8000 {
                            self.log81[2..4].copy_from_slice(&0x101u16.to_le_bytes());
                        }
                    }
                    ok(page)
                }
                OPC_GET_LOG_PAGE => ok(vec![0u8; 512]),
                OPC_GET_FEATURES => Ok(Reply { result: u32::from(self.wc), data: Vec::new() }),
                OPC_SET_FEATURES => {
                    self.wc = cmd.cdw11 & 1 == 1;
                    ok(Vec::new())
                }
                OPC_SECURITY_SEND => {
                    let spsp = (cmd.cdw10 >> 8) & 0xffff;
                    if spsp == 0xc0 && cmd.out.len() == 64 && cmd.out[0] == 0xd0 && cmd.out[48..52] == 0x80ffu32.to_le_bytes() {
                        // A Format: the namespace now reports the LBA format in the block.
                        if !self.ignore_format {
                            self.ns[26] = cmd.out[56] & 0xf;
                        }
                        self.formatted = true;
                    }
                    ok(Vec::new())
                }
                OPC_SECURITY_RECV => match (cmd.cdw10 >> 8) & 0xffff {
                    0xc2 => ok(self.info.clone()),
                    0xc3 => ok(vec![self.completion; 16]),
                    _ => Err(Fail { status: Some(0x2), msg: "unexpected SPSP".into() }),
                },
                OPC_FORMAT_NVM if self.format_status != 0 => Err(Fail { status: Some(self.format_status), msg: format!("NVMe status {:#x}", self.format_status) }),
                OPC_FORMAT_NVM => ok(Vec::new()),
                0x84 => {
                    if let OnSanitize::Refuses(status) = self.sanitize {
                        return Err(Fail { status: Some(status), msg: format!("NVMe status {status:#x}") });
                    }
                    if self.sanitize != OnSanitize::Ignores {
                        self.log81[0..2].copy_from_slice(&0u16.to_le_bytes());
                        self.log81[2..4].copy_from_slice(&2u16.to_le_bytes());
                        self.log81[4..8].copy_from_slice(&cmd.cdw10.to_le_bytes());
                    }
                    ok(Vec::new())
                }
                _ => Err(Fail { status: Some(0x1), msg: "unexpected opcode".into() }),
            }
        }
    }

    /// An invented drive with no Sanitize and no crypto erase, so there is no Sanitize log to ask for.
    #[test]
    fn a_drive_without_sanitize_is_offered_one_erase_and_not_asked_for_the_log() {
        let mut d = Dev::new();
        d.ctrl = include_bytes!("../drive-routes/fixtures/invented-no-sanitize-identify.bin").to_vec();
        d.ns = include_bytes!("../drive-routes/fixtures/invented-no-sanitize-namespace.bin").to_vec();
        let offer = admin::erase_options(&mut d).unwrap();
        assert_eq!((offer.model.as_str(), offer.firmware.as_str()), ("Example NVMe SSD without Sanitize", "TEST0001"));
        assert_eq!(offer.options.iter().map(|o| o.id).collect::<Vec<_>>(), [EraseChoice::Format]);
        assert_eq!(offer.not_offered.len(), 3, "{:?}", offer.not_offered);
        assert!(d.sent.iter().all(|c| c.opcode == OPC_IDENTIFY), "only Identify is sent");
    }

    #[test]
    fn the_ioctl_struct_is_the_72_byte_uapi_layout_and_the_number_is_iowr_n_41() {
        use std::mem::{offset_of, size_of};
        assert_eq!(size_of::<NvmeAdminCmd>(), 72, "sizeof(struct nvme_admin_cmd)");
        assert_eq!(offset_of!(NvmeAdminCmd, opcode), 0);
        assert_eq!(offset_of!(NvmeAdminCmd, nsid), 4);
        assert_eq!(offset_of!(NvmeAdminCmd, addr), 24);
        assert_eq!(offset_of!(NvmeAdminCmd, data_len), 36);
        assert_eq!(offset_of!(NvmeAdminCmd, cdw10), 40);
        assert_eq!(offset_of!(NvmeAdminCmd, cdw11), 44);
        assert_eq!(offset_of!(NvmeAdminCmd, cdw15), 60);
        assert_eq!(offset_of!(NvmeAdminCmd, timeout_ms), 64);
        assert_eq!(offset_of!(NvmeAdminCmd, result), 68);
        assert_eq!(NVME_IOCTL_ADMIN_CMD, 0xC048_4E41, "_IOWR('N', 0x41, 72)");
        assert_eq!(BLKRRPART, 0x125f, "_IO(0x12, 95)");
        assert_eq!(NVME_IOCTL_RESCAN, 0x4E46, "_IO('N', 0x46)");
    }

    #[test]
    fn the_ioctl_struct_carries_the_data_pointer_and_the_dwords() {
        let cmd = tunnel_send(0xc0, vec![7u8; 64], 2_000);
        let s = to_ioctl(&cmd, 0x1000, 64);
        assert_eq!((s.opcode, s.addr, s.data_len), (0x81, 0x1000, 64));
        assert_eq!(s.cdw10, 0xFE00_C000, "SECP FEh in bits 31:24, SPSP C0h in bits 23:8");
        assert_eq!((s.cdw11, s.timeout_ms), (64, 2_000));
    }

    #[test]
    fn the_namespace_name_splits_into_controller_and_namespace() {
        assert_eq!(split_namespace_name("nvme0n1"), Some(("nvme0".into(), 1)));
        assert_eq!(split_namespace_name("nvme12n2"), Some(("nvme12".into(), 2)));
        for bad in ["sda", "nvme0", "nvme0n", "nvmeXn1", "nvme0n1p1", "nvme"] {
            assert_eq!(split_namespace_name(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_sanitize_entry_becomes_the_admin_command_fields() {
        let cmd = cmd_from_sqe(&sanitize_sqe(SanitizeAction::Block), SANITIZE_TIMEOUT_MS);
        assert_eq!((cmd.opcode, cmd.nsid, cmd.cdw10, cmd.cdw11), (0x84, 0, 2, 0), "Sanitize block erase, SANACT 2");
    }

    #[test]
    fn the_command_builders_carry_the_nvme_fields() {
        let id = identify_cmd(1, 0);
        assert_eq!((id.opcode, id.cdw10, id.in_len), (0x06, 1, 4096));
        let log = log_cmd(0x81, 0, 512);
        assert_eq!((log.opcode, log.cdw10), (0x02, (127 << 16) | (1 << 15) | 0x81), "NUMD 127, RAE set, LID 81h");
        let rec = tunnel_recv(0xc3, 16, 2_000);
        assert_eq!((rec.opcode, rec.cdw10, rec.cdw11, rec.in_len), (0x82, 0xFE00_C300, 16, 16));
    }

    #[test]
    fn a_full_format_runs_the_tunnel_sequence_and_reads_back_the_new_format() {
        let mut dev = Dev::new();
        let rec = format_user_data(&mut dev, Some(SERIAL), Some(1), false, &no_send_gate).expect("the happy path formats");
        assert_eq!((rec.lba_format, rec.lba_format_before, rec.sector_bytes_after), (1, Some(0), 4096));
        assert_eq!(rec.completions.len(), 4, "check, info, check, format");
        // The command blocks (SPSP C0h) in order: check D0h, info D2h, check D0h, Format D0h.
        let blocks: Vec<u8> = dev.tunnel_sends().iter().filter(|c| c.cdw10 == 0xFE00_C000).map(|c| c.out[0]).collect();
        assert_eq!(blocks, vec![0xd0, 0xd2, 0xd0, 0xd0]);
        assert!(dev.index_of_format_send().is_some(), "the secure erase block was sent");
        let last_block = dev.tunnel_sends().into_iter().rfind(|c| c.cdw10 == 0xFE00_C000).unwrap().out.clone();
        assert_eq!(last_block, format_block(1).unwrap().to_vec(), "the secure erase block is the last command block sent");
    }

    #[test]
    fn a_serial_the_identify_read_does_not_match_refuses_before_any_tunnel_send() {
        let mut dev = Dev::new();
        let err = format_user_data(&mut dev, Some("OTHER-SERIAL"), None, false, &no_send_gate).unwrap_err();
        assert!(err.msg.starts_with("Refused:"), "{}", err.msg);
        assert!(!err.format_sent);
        assert!(dev.tunnel_sends().is_empty(), "nothing was sent to the tunnel");
    }

    #[test]
    fn an_untested_firmware_never_gets_the_vendor_route() {
        let mut dev = Dev::new();
        dev.ctrl[64..72].copy_from_slice(b"EIFM99.9");
        let rec = format_user_data(&mut dev, Some(SERIAL), None, false, &no_send_gate).unwrap();
        assert!(dev.tunnel_sends().is_empty() && rec.completions == ["command 80h: status 0h"], "{:?}", rec.completions);
        // a sector-size change has the vendor route only
        let err = format_user_data(&mut dev, Some(SERIAL), Some(1), false, &no_send_gate).unwrap_err();
        assert!(err.msg.contains("has not been tested") && dev.tunnel_sends().is_empty(), "{}", err.msg);
    }

    #[test]
    fn a_failed_check_round_sends_no_format() {
        let mut dev = Dev::new();
        dev.fail_at = Some(2); // the first Security Send (the first check block)
        let err = format_user_data(&mut dev, Some(SERIAL), None, false, &no_send_gate).unwrap_err();
        assert!(!err.format_sent, "{}", err.msg);
        assert!(err.msg.starts_with("check:"), "the first check round is reported as it is on Windows: {}", err.msg);
        assert!(!dev.sent_format());
    }

    #[test]
    fn a_failed_format_round_is_recorded_as_possibly_sent() {
        let mut dev = Dev::new();
        // Let the whole sequence run until the Format block, then fail that one send.
        let mut probe = Dev::new();
        format_user_data(&mut probe, Some(SERIAL), Some(1), false, &no_send_gate).unwrap();
        dev.fail_at = probe.index_of_format_send();
        let err = format_user_data(&mut dev, Some(SERIAL), Some(1), false, &no_send_gate).unwrap_err();
        assert!(err.format_sent && !err.sanitize, "{}", err.msg);
        assert!(err.msg.contains("A secure erase may have been sent"), "{}", err.msg);
    }

    #[test]
    fn a_target_format_the_namespace_does_not_list_is_refused_before_any_send() {
        let mut dev = Dev::new();
        let err = format_user_data(&mut dev, Some(SERIAL), Some(2), false, &no_send_gate).unwrap_err();
        assert!(err.msg.starts_with("Refused:"), "{}", err.msg);
        assert!(dev.sent.is_empty(), "no admin command at all");
    }

    #[test]
    fn the_send_gate_runs_after_the_checks_and_a_refusal_there_sends_no_format() {
        let mut dev = Dev::new();
        let calls = std::cell::Cell::new(0);
        let refuse = || {
            calls.set(calls.get() + 1);
            Err::<(), String>("Refused: a holder appeared on the disk.".into())
        };
        let err = format_user_data(&mut dev, Some(SERIAL), Some(1), false, &refuse).unwrap_err();
        assert!(!err.format_sent, "a refusal at the send gate is before the secure erase");
        assert_eq!(err.msg, "Refused: a holder appeared on the disk. No erase was sent.");
        assert_eq!(calls.get(), 1, "the gate runs once, right before the secure erase step");
        assert!(!dev.sent_format(), "no secure erase block reached the drive");
        // Command blocks (SPSP C0h) sent before the gate: the check, info and second check.
        let blocks = dev.sent.iter().filter(|c| c.opcode == OPC_SECURITY_SEND && c.cdw10 == 0xFE00_C000).count();
        assert_eq!(blocks, 3, "the check, info and second check rounds ran before the gate");
    }

    #[test]
    fn every_error_after_the_format_round_carries_format_sent() {
        // A run that sends the whole sequence gives the index of the Format block and the commands after it.
        let mut probe = Dev::new();
        format_user_data(&mut probe, Some(SERIAL), Some(1), false, &no_send_gate).unwrap();
        let format_at = probe.index_of_format_send().expect("the secure erase block is sent");
        for k in format_at..probe.sent.len() {
            let mut dev = Dev::new();
            dev.fail_at = Some(k);
            let err = format_user_data(&mut dev, Some(SERIAL), Some(1), false, &no_send_gate).unwrap_err();
            assert!(err.format_sent, "command {k} from the secure erase on failed, so the error must say a secure erase may have been sent: {}", err.msg);
        }
        let mut no_change = Dev::new();
        no_change.ignore_format = true;
        let err = format_user_data(&mut no_change, Some(SERIAL), Some(1), false, &no_send_gate).unwrap_err();
        assert!(err.format_sent && err.msg.contains("that was asked"), "the LBA readback after the secure erase: {}", err.msg);
        let mut other_serial = Dev::new();
        let mut other = Dev::new().ctrl;
        other[4..24].copy_from_slice(format!("{:<20}", "OTHER-SERIAL").as_bytes());
        other_serial.ctrl_after_format = Some(other);
        let err = format_user_data(&mut other_serial, Some(SERIAL), Some(1), false, &no_send_gate).unwrap_err();
        assert!(err.format_sent && err.msg.contains("does not match"), "the serial readback after the secure erase: {}", err.msg);
    }

    #[test]
    fn a_completion_that_is_not_all_zero_fails_the_round() {
        let mut dev = Dev::new();
        dev.completion = 0x01;
        let mut completions = Vec::new();
        let err = tunnel_round(&mut dev, "check", &check_block(), false, 2_000, &mut completions).unwrap_err();
        assert!(err.contains("completion not clean"), "{err}");
    }

    #[test]
    fn sanitize_sends_one_admin_command_and_waits_for_the_log() {
        for (action, sanact) in [(SanitizeAction::Block, 2), (SanitizeAction::Crypto, 4)] {
            let mut dev = Dev::new();
            let (r, waited) = erase(&mut dev, action, &mut no_arming);
            let rec = r.expect("the log shows this erase completed");
            assert_eq!(sanitizes(&dev), [sanact], "exactly one Sanitize");
            assert!(waited > 0.0 && rec.seconds == waited, "{waited}");
            assert!(rec.method.starts_with(action.label()), "{}", rec.method);
            assert!(rec.completions.iter().any(|l| l.starts_with("log at the end: SOS 1 GDE true")), "{:?}", rec.completions);
        }
    }

    #[test]
    fn sanitize_that_stands_still_or_never_shows_is_not_a_finished_erase() {
        let mut dev = Dev { sanitize: OnSanitize::Stalls, ..Dev::new() };
        dev.log81[12..16].copy_from_slice(&10u32.to_le_bytes());
        let (r, waited) = erase(&mut dev, SanitizeAction::Block, &mut no_arming);
        let e = r.unwrap_err();
        assert!(e.format_sent && e.sanitize && e.msg.contains("stuck"), "{}", e.msg);
        assert!((300.0..400.0).contains(&waited), "{waited}");
        let mut dev = Dev { sanitize: OnSanitize::Ignores, ..Dev::new() };
        let e = erase(&mut dev, SanitizeAction::Block, &mut no_arming).0.unwrap_err();
        assert!(e.format_sent && e.msg.contains("not proof"), "{}", e.msg);
        // a clear refusal with an unchanged log sent nothing; any other error leaves it open
        let mut dev = Dev { sanitize: OnSanitize::Refuses(0x4001), ..Dev::new() };
        let e = erase(&mut dev, SanitizeAction::Block, &mut no_arming).0.unwrap_err();
        assert!(!e.format_sent && e.msg.starts_with("Refused:"), "{}", e.msg);
        let mut dev = Dev { sanitize: OnSanitize::Refuses(0x371), ..Dev::new() };
        assert!(erase(&mut dev, SanitizeAction::Block, &mut no_arming).0.unwrap_err().format_sent);
    }

    #[test]
    fn sanitize_refuses_before_any_send() {
        let mut unsupported = Dev::new();
        unsupported.ctrl[328..332].copy_from_slice(&1u32.to_le_bytes());
        let e = erase(&mut unsupported, SanitizeAction::Block, &mut no_arming).0.unwrap_err();
        assert!(e.msg.starts_with("Refused:") && !e.format_sent, "{}", e.msg);
        let mut two = Dev::new();
        two.ctrl[516..520].copy_from_slice(&2u32.to_le_bytes());
        assert!(erase(&mut two, SanitizeAction::Block, &mut no_arming).0.unwrap_err().msg.contains("2 namespaces"));
        let mut running = Dev::new();
        running.log81[2..4].copy_from_slice(&2u16.to_le_bytes());
        assert!(erase(&mut running, SanitizeAction::Block, &mut no_arming).0.unwrap_err().msg.starts_with("Unsafe:"));
        // the hold's own check, run right before the send
        let mut held = Dev::new();
        let e = sanitize_user_data(&mut held, Some(SERIAL), SanitizeAction::Block, &|| Err("Refused: a holder appeared.".into()), &mut no_arming, &mut || Box::new(Jump::default())).unwrap_err();
        assert_eq!((e.msg.as_str(), e.format_sent), ("Refused: a holder appeared. No Sanitize was sent.", false));
        for dev in [unsupported, two, running, held] {
            assert!(sanitizes(&dev).is_empty());
        }
    }

    #[test]
    fn a_blank_drive_is_written_once_so_the_new_erase_shows() {
        let blank = || {
            let mut dev = Dev::new();
            dev.log81[2..4].copy_from_slice(&0x101u16.to_le_bytes());
            dev.log81[4..8].copy_from_slice(&2u32.to_le_bytes());
            dev
        };
        // the write reached the drive and its log did not change: a new erase could not be proven
        let mut dev = blank();
        let mut sizes = Vec::new();
        let e = erase(&mut dev, SanitizeAction::Block, &mut |b| { sizes.push(b); Ok(()) }).0.unwrap_err();
        assert!(e.msg.contains("could not be proven") && sizes == [512], "{} {sizes:?}", e.msg);
        let mut dev = blank();
        let e = erase(&mut dev, SanitizeAction::Block, &mut |_| Err("write fault".into())).0.unwrap_err();
        assert!(!e.format_sent && e.msg.contains("write fault") && sanitizes(&dev).is_empty(), "{}", e.msg);
        // metadata per block: MapIO does not write there
        let mut dev = blank();
        dev.ns[128] = 8;
        assert!(erase(&mut dev, SanitizeAction::Block, &mut no_arming).0.unwrap_err().msg.contains("metadata"));
        // the other erase shows by its action
        assert!(erase(&mut blank(), SanitizeAction::Crypto, &mut no_arming).0.is_ok());
    }

    #[test]
    fn the_arming_write_is_one_4k_block_at_1_mib_and_a_flush() {
        assert_eq!(NVME_IOCTL_IO_CMD, 0xC048_4E43, "_IOWR('N', 0x43, 72)");
        for (bytes, slba, nlb) in [(512, 2048, 7), (4096, 256, 0)] {
            let [w, f] = arming_commands(bytes, 0x1000, 4096).unwrap();
            assert_eq!((w.opcode, w.nsid, w.cdw10, w.cdw11, w.cdw12, w.data_len, w.addr), (0x01, 1, slba, 0, nlb, 4096, 0x1000));
            assert_eq!((f.opcode, f.nsid, f.data_len, f.addr), (0x00, 1, 0, 0));
        }
        assert!(arming_commands(0, 0, 4096).is_err() && arming_commands(8192, 0, 4096).is_err());
    }

    #[test]
    fn a_drive_without_the_vendor_route_gets_the_standard_command_once() {
        let other = || {
            let mut dev = Dev::new();
            dev.ctrl[0..2].copy_from_slice(&0x144du16.to_le_bytes());
            dev.ctrl[524] = 4;
            dev
        };
        for (crypto, ses) in [(false, 1u32), (true, 2)] {
            let mut dev = other();
            let rec = format_user_data(&mut dev, Some(SERIAL), None, crypto, &no_send_gate).unwrap();
            let sent: Vec<_> = dev.sent.iter().filter(|c| c.opcode == OPC_FORMAT_NVM).map(|c| (c.nsid, c.cdw10, c.cdw11, c.in_len, c.out.len())).collect();
            assert_eq!(sent, [(1, ses << 9, 0, 0, 0)], "namespace 1, the LBA format in use, SES {ses}");
            assert!(dev.tunnel_sends().is_empty() && rec.sector_bytes_after == 0, "no vendor command");
            assert!(rec.method.starts_with(if crypto { "NVMe secure erase (crypto)" } else { "NVMe secure erase (user data)" }), "{}", rec.method);
        }
        // a gate that refuses at the last moment: nothing goes out
        let mut dev = other();
        let e = format_user_data(&mut dev, Some(SERIAL), None, false, &|| Err("changed".into())).unwrap_err();
        assert!(!e.format_sent && !dev.sent.iter().any(|c| c.opcode == OPC_FORMAT_NVM), "{}", e.msg);
        // refused by the drive: nothing changed. Any other status leaves it open.
        for (status, open) in [(0x2, false), (0x10a, false), (0x6, true), (0x371, true)] {
            let mut dev = other();
            dev.format_status = status;
            let e = format_user_data(&mut dev, Some(SERIAL), None, false, &no_send_gate).unwrap_err();
            assert_eq!(e.format_sent, open, "status {status:x}: {}", e.msg);
        }
    }

    #[test]
    fn the_offer_and_the_plan_follow_what_the_drive_reports() {
        let ids = |o: &EraseOptions| o.options.iter().map(|x| x.id).collect::<Vec<_>>();
        let mut dev = Dev::new();
        assert_eq!(ids(&admin::erase_options(&mut dev).unwrap()), [EraseChoice::SanitizeBlock, EraseChoice::SanitizeCrypto, EraseChoice::Format]);
        dev.ctrl[328..332].copy_from_slice(&1u32.to_le_bytes());
        assert_eq!(ids(&admin::erase_options(&mut dev).unwrap()), [EraseChoice::SanitizeCrypto, EraseChoice::Format]);
        let p = admin::plan_purge(&mut dev, Some(SERIAL), None, EraseChoice::SanitizeCrypto).unwrap();
        assert_eq!((p.method, p.armed.map(|a| a.action)), (Method::Sanitize(SanitizeAction::Crypto), Some(SanitizeAction::Crypto)));
        assert!(admin::plan_purge(&mut dev, Some(SERIAL), None, EraseChoice::SanitizeBlock).unwrap_err().msg.contains("does not report support"));
        assert!(admin::plan_purge(&mut dev, Some(SERIAL), Some(1), EraseChoice::SanitizeCrypto).unwrap_err().msg.contains("sector-size"));
        assert!(admin::plan_purge(&mut dev, Some(SERIAL), Some(1), EraseChoice::FormatCrypto).unwrap_err().msg.contains("sector-size"));
        assert!(sanitizes(&dev).is_empty(), "looking and planning send no erase");
    }

    #[test]
    fn tunnel_rounds_match_the_windows_cdbs() {
        // Windows sends each round as a SECURITY PROTOCOL OUT (B5h) or IN (A2h) CDB. The Linux Security Send (81h) or
        // Receive (82h) must carry the same protocol, SPSP and transfer length, and the same data direction.
        for (out, spsp, len) in [(true, 0xc0u16, 64usize), (true, 0xc1, 512), (false, 0xc2, 4096), (false, 0xc3, 16)] {
            let cdb = tunnel_cdb(out, spsp, len as u32);
            assert_eq!(cdb[0], if out { 0xb5 } else { 0xa2 }, "CDB opcode");
            assert_eq!(cdb[1], 0xfe, "security protocol FEh in CDB byte 1");
            assert_eq!(u16::from_be_bytes([cdb[2], cdb[3]]), spsp, "SPSP in CDB bytes 2-3");
            assert_eq!(u32::from_be_bytes([cdb[6], cdb[7], cdb[8], cdb[9]]) as usize, len, "transfer length in CDB bytes 6-9");
            let cmd = if out { admin::tunnel_send(spsp, vec![0u8; len], 1000) } else { admin::tunnel_recv(spsp, len, 1000) };
            assert_eq!(cmd.opcode, if out { 0x81 } else { 0x82 }, "Security Send for OUT, Security Receive for IN");
            assert_eq!(cmd.cdw10, (0xfe << 24) | ((spsp as u32) << 8), "CDW10 = SECP << 24 | SPSP << 8");
            assert_eq!(cmd.cdw11 as usize, len, "CDW11 = transfer length");
            assert_eq!(cmd.nsid, 0, "security commands carry NSID 0 (not checked against the spec text here)");
            if out {
                assert_eq!(cmd.out.len(), len, "OUT data is the block length");
            } else {
                assert_eq!(cmd.in_len, len, "IN length is the allocation length");
            }
        }
    }

    #[test]
    fn rescan_refuses_a_blank_or_wrong_serial_and_re_reads_nothing() {
        let mut dev = Dev::new();
        let mut calls = 0;
        let mut reread = || {
            calls += 1;
            Ok::<String, String>("re-read".into())
        };
        assert!(admin::rescan_and_verify(&mut dev, &mut reread, "", 4096).is_err());
        assert!(admin::rescan_and_verify(&mut dev, &mut reread, "OTHER", 4096).is_err());
        assert_eq!(calls, 0, "the serial is checked before the re-read");
        assert!(dev.sent.iter().all(|c| c.opcode == OPC_IDENTIFY), "only Identify was sent");
    }

    #[test]
    fn rescan_passes_when_the_serial_and_the_new_sector_size_read_back() {
        let mut dev = Dev::new();
        dev.ns[26] = 1; // the Format already took effect
        let mut calls = 0;
        let mut reread = || {
            calls += 1;
            Ok::<String, String>("re-read".into())
        };
        let log = admin::rescan_and_verify(&mut dev, &mut reread, SERIAL, 4096).expect("serial and 4096-byte sectors match");
        assert_eq!((calls, log.len()), (1, 2));
    }

    #[test]
    fn the_write_cache_is_set_and_read_back_through_the_admin_passthrough() {
        let mut dev = Dev::new();
        assert_eq!(vwc_set(&mut dev, true), Ok(true));
        assert_eq!(vwc_read(&mut dev), Some(true));
    }
}

#[cfg(all(test, target_os = "linux"))]
mod linux_route_refusal_tests {
    use super::*;

    /// A Format with no coordinator hold is refused before the disk is resolved: no hold-less send path exists on Linux.
    #[test]
    fn a_format_without_the_runs_namespace_hold_is_refused_before_any_device_is_read() {
        let e = linux_dev::format_user_data(0, Some("SERIAL"), None, false, false, None, &no_send_gate).unwrap_err();
        assert!(e.msg.starts_with("Refused:") && e.msg.contains("does not hold"), "{}", e.msg);
        assert!(!e.format_sent, "nothing was sent");
    }

    /// The same for a Sanitize.
    #[test]
    fn a_sanitize_without_the_runs_namespace_hold_is_refused_before_any_device_is_read() {
        let e = linux_dev::sanitize_user_data(0, Some("SERIAL"), SanitizeAction::Block, false, None, &no_send_gate).unwrap_err();
        assert!(e.msg.starts_with("Refused:") && e.msg.contains("does not hold"), "{}", e.msg);
        assert!(!e.format_sent, "nothing was sent");
    }
}
