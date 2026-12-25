//! Phison E18 vendor info read: read only, over the vendor tunnel.
//!
//! What is sent, in this order, and nothing else:
//! 1. Check round: SPSP C0h OUT 64 bytes (check block), SPSP C1h OUT 512 zero bytes (trigger), SPSP C3h IN 16 bytes
//!    (completion; must be all zero).
//! 2. Info round: SPSP C0h OUT 64 bytes (info block), SPSP C2h IN 4096 bytes (info page), SPSP C3h IN 16 bytes
//!    (completion; must be all zero).
//!
//! Transport: SECURITY PROTOCOL OUT B5h / IN A2h, protocol FEh. Windows: IOCTL_SCSI_PASS_THROUGH_DIRECT on
//! \\.\PhysicalDriveN. Linux: NVMe admin Security Send/Receive through NVME_IOCTL_ADMIN_CMD, CDW10 = SECP FEh << 24 |
//! SPSP << 8, CDW11 = length, NSID 0. The Identify Controller read that gates the run is the standard read.
//!
//! Not built: MemRead, every write, Format, sanitize, firmware and lock command.
//!
//! Gates, all before any tunnel byte is sent: the opt-in flag (off by default), Identify Controller PCI vendor 1987h, the
//! model and firmware as an exact pair from ALLOWED, and after the read: the info page names PS5018 and carries the
//! Identify firmware string (the same check the tool makes).
//!
//! Decoded from the info page: the controller part number, the firmware revision, and the security level (byte 377)
//! and protection state (byte 378), read by the vuc.rs system info parser. Every byte is also returned as hex.

use serde::Serialize;

use crate::probe::identify::parse_identify_controller;
use crate::probe::vuc::{PhisonProtectionState, PhisonSecurityLevel, PhisonSystemInfo};

/// PCI vendor ID of Phison controllers.
pub const PHISON_VID: u16 = 0x1987;
/// The opt-in the CLI and the UI both require. Without it nothing is opened.
pub const OPT_IN_FLAG: &str = "--i-understand-vendor-command";
/// Drives this read is allowed on, as exact (Identify model, Identify firmware) pairs.
/// The command blocks are not verified on every listed firmware.
pub const ALLOWED: [(&str, &str); 2] = [("E18 B47R Fortis", "EIFM31.2"), ("Phison ES Game IO", "EIFG31.3")];
/// The controller part the info page must name.
pub const CONTROLLER_PART: &str = "PS5018";

pub const SECP_VENDOR_FE: u8 = 0xFE;
pub const SPSP_COMMAND: u16 = 0xC0;
pub const SPSP_TRIGGER: u16 = 0xC1;
pub const SPSP_DATA_IN: u16 = 0xC2;
pub const SPSP_COMPLETION: u16 = 0xC3;
/// Timeouts (seconds): check round 2, info round 30.
pub const CHECK_TIMEOUT_S: u32 = 2;
pub const INFO_TIMEOUT_S: u32 = 30;
pub const INFO_PAGE_BYTES: usize = 4096;
pub const TRIGGER_BYTES: usize = 512;
pub const COMPLETION_BYTES: usize = 16;

/// Builds a 64-byte block from its non-zero bytes (offset, value). Every other byte is zero, as in the fixture.
const fn sparse(pairs: &[(usize, u8)]) -> [u8; 64] {
    let mut b = [0u8; 64];
    let mut i = 0;
    while i < pairs.len() {
        b[pairs[i].0] = pairs[i].1;
        i += 1;
    }
    b
}

/// Check block for the check round: opcode D0h, CDW13 at bytes 52-55, check at bytes 62-63 (high byte first).
pub const CHECK_BLOCK: [u8; 64] = sparse(&[(0, 0xd0), (52, 0x6f), (53, 0xfe), (54, 0xef), (55, 0xfa), (62, 0x91), (63, 0xd2)]);
/// Info block for the info round: opcode D2h, CDW10 at byte 41, CDW12 at byte 48, check at bytes 62-63.
pub const INFO_BLOCK: [u8; 64] = sparse(&[(0, 0xd2), (41, 0x04), (48, 0x80), (62, 0x72), (63, 0x09)]);

/// CRC-16/XMODEM (poly 1021h, init 0, no reflection) over the 64 bytes with bytes 62-63 zero. The stored check is high byte first.
pub fn tunnel_check(block: &[u8; 64]) -> u16 {
    let mut b = *block;
    b[62] = 0;
    b[63] = 0;
    let mut c: u32 = 0;
    for v in b {
        c ^= u32::from(v) << 8;
        for _ in 0..8 {
            c = (if c & 0x8000 != 0 { (c << 1) ^ 0x1021 } else { c << 1 }) & 0xffff;
        }
    }
    c as u16
}

/// What Identify Controller said about the drive (bytes 0-71 of the 4 KiB page).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Ident {
    pub vid: u16,
    pub serial: String,
    pub model: String,
    pub firmware: String,
}

/// Decodes the Identify Controller page (CNS 1). Fails on a page shorter than the fields it reads.
pub fn ident_from_identify(page: &[u8]) -> Result<Ident, String> {
    let c = parse_identify_controller(page).ok_or("Identify Controller page is too short to decode")?;
    Ok(Ident { vid: c.vid, serial: c.serial, model: c.model, firmware: c.firmware })
}

/// The gate on the Identify data: Phison vendor ID, and an exact (model, firmware) pair from ALLOWED.
pub fn gate(id: &Ident) -> Result<(), String> {
    if id.vid != PHISON_VID {
        return Err(format!("refused: PCI vendor 0x{:04x} is not Phison (0x1987)", id.vid));
    }
    if !ALLOWED.iter().any(|(m, f)| *m == id.model && *f == id.firmware) {
        return Err(format!(
            "refused: model '{}' with firmware '{}' is not an allowed drive for this read",
            id.model, id.firmware
        ));
    }
    Ok(())
}

/// Refuses unless the caller passed the opt-in flag. Off by default.
pub fn require_opt_in(flag_given: bool) -> Result<(), String> {
    if flag_given {
        Ok(())
    } else {
        Err(format!("refused: the vendor command read is off by default; pass {OPT_IN_FLAG} to run it"))
    }
}

/// The part and firmware decoded from the info page, the security fields (bytes 377 and 378), and the whole page as hex.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InfoPage {
    /// The first "PS5" + 3 digits + up to 4 letters or digits, e.g. "PS5018AA".
    pub controller_part: Option<String>,
    /// The first 4 uppercase letters, 2 digits, '.', 1 digit, e.g. "EIFM31.2".
    pub firmware: Option<String>,
    /// Byte 377 as read. None when the page is too short to carry it.
    pub security_level: Option<u8>,
    /// The name of `security_level` when the value is a known one (vuc.rs); None for any other value.
    pub security_level_name: Option<&'static str>,
    /// Byte 378 as read. None when the page is too short to carry it.
    pub protection_state: Option<u8>,
    /// The name of `protection_state` when the value is a known one (vuc.rs); None for any other value.
    pub protection_state_name: Option<&'static str>,
    pub raw_hex: String,
}

/// Bytes 377 (security level) and 378 (protection state), read by the vuc.rs system info parser. None for a page the
/// parser refuses (any page shorter than 4096 bytes).
fn security_bytes(page: &[u8]) -> Option<(u8, u8)> {
    PhisonSystemInfo::parse(page).ok().map(|i| (i.security_level, i.protection_state))
}

fn find_part(p: &[u8]) -> Option<String> {
    let i = p.windows(6).position(|w| w[..3] == *b"PS5" && w[3..6].iter().all(u8::is_ascii_digit))?;
    let mut j = i + 6;
    while j < p.len() && j < i + 10 && (p[j].is_ascii_uppercase() || p[j].is_ascii_digit()) {
        j += 1;
    }
    Some(String::from_utf8_lossy(&p[i..j]).into_owned())
}

fn find_firmware(p: &[u8]) -> Option<String> {
    p.windows(8)
        .find(|w| w[..4].iter().all(u8::is_ascii_uppercase) && w[4..6].iter().all(u8::is_ascii_digit) && w[6] == b'.' && w[7].is_ascii_digit())
        .map(|w| String::from_utf8_lossy(w).into_owned())
}

/// Decodes the info page and applies the checks the tool applies: exact length, names PS5018, carries the Identify firmware.
pub fn decode_info(page: &[u8], id: &Ident) -> Result<InfoPage, String> {
    if page.len() != INFO_PAGE_BYTES {
        return Err(format!("info page is {} bytes, expected {INFO_PAGE_BYTES}", page.len()));
    }
    // An empty Identify firmware cannot be checked against the page (and a zero-length window is not a search).
    if id.firmware.is_empty() {
        return Err("refused: the Identify firmware is empty, so the info page cannot be checked against it".into());
    }
    let security = security_bytes(page);
    let info = InfoPage {
        controller_part: find_part(page),
        firmware: find_firmware(page),
        security_level: security.map(|(s, _)| s),
        security_level_name: security.and_then(|(s, _)| PhisonSecurityLevel::from_raw(s)).map(PhisonSecurityLevel::label),
        protection_state: security.map(|(_, p)| p),
        protection_state_name: security.and_then(|(_, p)| PhisonProtectionState::from_raw(p)).map(PhisonProtectionState::label),
        raw_hex: hex(page),
    };
    match &info.controller_part {
        Some(p) if p.starts_with(CONTROLLER_PART) => {}
        other => return Err(format!("refused: info page names {other:?}, not the {CONTROLLER_PART} controller")),
    }
    if !page.windows(id.firmware.len()).any(|w| w == id.firmware.as_bytes()) {
        return Err(format!("refused: info page does not carry the Identify firmware '{}'", id.firmware));
    }
    Ok(info)
}

/// The byte transport. Implementations send exactly the (SPSP, data, length) they are given.
pub trait Tunnel {
    /// SECURITY PROTOCOL OUT, protocol FEh, SPSP `spsp`, `data.len()` bytes.
    fn send(&mut self, spsp: u16, data: &[u8], timeout_s: u32) -> Result<(), String>;
    /// SECURITY PROTOCOL IN, protocol FEh, SPSP `spsp`, `len` bytes.
    fn receive(&mut self, spsp: u16, len: usize, timeout_s: u32) -> Result<Vec<u8>, String>;
}

/// One transfer in the run, as the transfer log records it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Exchange {
    pub step: &'static str,
    pub direction: &'static str,
    pub spsp: String,
    pub length: usize,
    pub timeout_s: u32,
}

fn clean(cq: &[u8], step: &str) -> Result<(), String> {
    if cq.len() == COMPLETION_BYTES && cq.iter().all(|&b| b == 0) {
        Ok(())
    } else {
        Err(format!("{step}: completion not clean ({})", hex(cq)))
    }
}

/// The whole read: check round, then info round. Stops at the first failure: nothing after an unclean completion is sent.
pub fn read_info_page<T: Tunnel>(t: &mut T) -> Result<Vec<u8>, String> {
    t.send(SPSP_COMMAND, &CHECK_BLOCK, CHECK_TIMEOUT_S).map_err(|e| format!("check: {e}"))?;
    t.send(SPSP_TRIGGER, &[0u8; TRIGGER_BYTES], CHECK_TIMEOUT_S).map_err(|e| format!("check: {e}"))?;
    clean(&t.receive(SPSP_COMPLETION, COMPLETION_BYTES, CHECK_TIMEOUT_S).map_err(|e| format!("check: {e}"))?, "check")?;
    t.send(SPSP_COMMAND, &INFO_BLOCK, INFO_TIMEOUT_S).map_err(|e| format!("info: {e}"))?;
    let page = t.receive(SPSP_DATA_IN, INFO_PAGE_BYTES, INFO_TIMEOUT_S).map_err(|e| format!("info: {e}"))?;
    if page.len() != INFO_PAGE_BYTES {
        return Err(format!("info: page is {} bytes, expected {INFO_PAGE_BYTES}", page.len()));
    }
    clean(&t.receive(SPSP_COMPLETION, COMPLETION_BYTES, INFO_TIMEOUT_S).map_err(|e| format!("info: {e}"))?, "info")?;
    Ok(page)
}

/// A tunnel whose every command goes out under the adapter rule, within a turn the caller holds for the whole exchange:
/// the data step returns what the command before it asked for. None for a drive behind no USB adapter.
#[cfg(any(windows, test))]
struct Gated<'a, T: Tunnel> {
    inner: T,
    usb: Option<(&'a drive_routes::bridge::Turn, &'a drive_routes::Driver)>,
}

#[cfg(any(windows, test))]
impl<T: Tunnel> Gated<'_, T> {
    fn through<R>(&mut self, command: impl FnOnce(&mut T) -> Result<R, String>) -> Result<R, String> {
        let Some((turn, driver)) = self.usb else { return command(&mut self.inner) };
        let (inner, mut why) = (&mut self.inner, None);
        turn.send(driver, || {
            command(inner).map_err(|error| {
                why = Some(error);
                drive_routes::Failure::Refused
            })
        })
        .map_err(|_| why.unwrap_or_else(|| ADAPTER_LEFT_ALONE.into()))
    }
}

#[cfg(any(windows, test))]
impl<T: Tunnel> Tunnel for Gated<'_, T> {
    fn send(&mut self, spsp: u16, data: &[u8], timeout_s: u32) -> Result<(), String> {
        self.through(|tunnel| tunnel.send(spsp, data, timeout_s))
    }
    fn receive(&mut self, spsp: u16, len: usize, timeout_s: u32) -> Result<Vec<u8>, String> {
        self.through(|tunnel| tunnel.receive(spsp, len, timeout_s))
    }
}

#[cfg(any(windows, test))]
const ADAPTER_LEFT_ALONE: &str = "The USB adapter was slow or did not answer, or another question is out to it, so this read was not sent.";

/// The transfers `read_info_page` makes, in order, for the report.
pub fn exchanges() -> Vec<Exchange> {
    let x = |step, direction, spsp: u16, length, timeout_s| Exchange { step, direction, spsp: format!("{spsp:02X}h"), length, timeout_s };
    vec![
        x("check", "out", SPSP_COMMAND, 64, CHECK_TIMEOUT_S),
        x("check", "out", SPSP_TRIGGER, TRIGGER_BYTES, CHECK_TIMEOUT_S),
        x("check", "in", SPSP_COMPLETION, COMPLETION_BYTES, CHECK_TIMEOUT_S),
        x("info", "out", SPSP_COMMAND, 64, INFO_TIMEOUT_S),
        x("info", "in", SPSP_DATA_IN, INFO_PAGE_BYTES, INFO_TIMEOUT_S),
        x("info", "in", SPSP_COMPLETION, COMPLETION_BYTES, INFO_TIMEOUT_S),
    ]
}

/// What a successful run reports.
#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub platform: &'static str,
    pub disk: u32,
    pub identify: Ident,
    pub exchanges: Vec<Exchange>,
    pub info: InfoPage,
    pub not_sent: Vec<&'static str>,
    /// SMART read just before the tunnel round and just after it (None when it could not be read).
    pub smart_before: Option<crate::bench_schema::SmartSnapshot>,
    pub smart_after: Option<crate::bench_schema::SmartSnapshot>,
}

/// The run: refuses without the opt-in, then reads Identify, gates it, and runs the two rounds.
pub fn run(disk: u32, opt_in: bool) -> Result<Report, String> {
    require_opt_in(opt_in)?;
    platform::run(disk)
}

/// Refuses the disk holding the system volume, and refuses when that disk cannot be told (Windows; system is None
/// on other systems, where the caller passes the controller it opens).
pub fn refuse_system_disk(disk: u32, system: Option<u32>, required: bool) -> Result<(), String> {
    match system {
        Some(s) if s == disk => Err(format!("Refused: disk {disk} holds the system volume.")),
        None if required => Err("Refused: could not tell which disk holds the system volume.".into()),
        _ => Ok(()),
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Things this read never sends, listed in every report so the scope is visible.
pub const NOT_SENT: [&str; 4] = [
    "MemRead (subcommand A0h)",
    "Identify-style D2h read with CDW12 06FFh (returns serial, model and firmware, not the info page)",
    "any write, Format, sanitize, firmware or lock command",
    "close or lock-back step",
];

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// NVMe admin structure and builders, shared by the Linux transport and its layout tests.
pub mod nvme_admin {
    /// `struct nvme_admin_cmd` (linux/nvme_ioctl.h), 72 bytes.
    #[repr(C)]
    #[derive(Default, Debug)]
    pub struct AdminCmd {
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
    pub const NVME_IOCTL_ADMIN_CMD: u64 = 0xC048_4E41;
    pub const OPC_IDENTIFY: u8 = 0x06;
    pub const OPC_SECURITY_SEND: u8 = 0x81;
    pub const OPC_SECURITY_RECEIVE: u8 = 0x82;

    /// Identify Controller (CNS 1) into a buffer of `len` bytes at `addr`.
    pub fn identify_cmd(addr: u64, len: u32) -> AdminCmd {
        AdminCmd { opcode: OPC_IDENTIFY, addr, data_len: len, cdw10: 1, timeout_ms: 5000, ..Default::default() }
    }

    /// Security Send (`recv` false) or Security Receive (`recv` true) with protocol FEh, SP Specific `spsp`, NSID 0.
    /// CDW10 = SECP << 24 | SPSP << 8 (NSSF 0); CDW11 = transfer length (Send) or allocation length (Receive).
    pub fn security_cmd(recv: bool, spsp: u16, addr: u64, len: u32, timeout_ms: u32) -> AdminCmd {
        AdminCmd {
            opcode: if recv { OPC_SECURITY_RECEIVE } else { OPC_SECURITY_SEND },
            nsid: 0,
            addr,
            data_len: len,
            cdw10: (u32::from(super::SECP_VENDOR_FE) << 24) | (u32::from(spsp) << 8),
            cdw11: len,
            timeout_ms,
            ..Default::default()
        }
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use crate::bench::nvme_passthrough::{ScsiPassThroughDirect, SptdWithSense, IOCTL_SCSI_PASS_THROUGH_DIRECT, SCSI_IOCTL_DATA_IN, SCSI_IOCTL_DATA_OUT, SENSE_LEN};
    use crate::disk_identity::{ioctl, open_dev, GENERIC_READ, GENERIC_WRITE};
    use windows::Win32::Foundation::{CloseHandle, HANDLE};

    const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
    /// Sense area length in the SPTD.
    const CAPTURE_SENSE_LEN: u8 = 24;

    /// Identify Controller (CNS 1) through the protocol-specific query, read only (no access rights on the handle).
    fn identify_controller(disk: u32) -> Result<Vec<u8>, String> {
        let path = format!("\\\\.\\PhysicalDrive{disk}");
        let h = open_dev(&path, 0).ok_or_else(|| format!("cannot open {path} (no access)"))?;
        let result = (|| {
            let mut last = String::new();
            for prop in [50u32, 49] {
                let mut q = vec![0u8; 8 + 40 + 4096];
                q[0..4].copy_from_slice(&prop.to_le_bytes());
                let w = |q: &mut Vec<u8>, at: usize, v: u32| q[8 + at..8 + at + 4].copy_from_slice(&v.to_le_bytes());
                w(&mut q, 0, 3); // ProtocolTypeNvme
                w(&mut q, 4, 1); // NVMeDataTypeIdentify
                w(&mut q, 8, 1); // CNS 1, controller
                w(&mut q, 12, 0);
                w(&mut q, 16, 40);
                w(&mut q, 20, 4096);
                let input = q.clone();
                let mut out = q;
                match crate::drive_query::usb_paced(disk, || ioctl(h, IOCTL_STORAGE_QUERY_PROPERTY, &input, &mut out)) {
                    Some(_) => {
                        let off = u32::from_le_bytes(out[8 + 16..8 + 20].try_into().unwrap()) as usize;
                        let base = 8 + off;
                        if base + 4096 <= out.len() {
                            return Ok(out[base..base + 4096].to_vec());
                        }
                        last = "short Identify reply".into();
                    }
                    None => last = std::io::Error::last_os_error().to_string(),
                }
            }
            Err(format!("Identify Controller not read: {last}"))
        })();
        // SAFETY: `h` was opened above and is closed exactly once here.
        unsafe {
            let _ = CloseHandle(h);
        }
        result
    }

    /// SPTD request, with the sense area right after it.
    fn pass(h: HANDLE, out: bool, spsp: u16, data: &mut [u8], timeout_s: u32) -> Result<(), String> {
        let mut p = SptdWithSense::zeroed();
        p.sptd.length = core::mem::size_of::<ScsiPassThroughDirect>() as u16;
        p.sptd.cdb_length = 16;
        p.sptd.sense_info_length = CAPTURE_SENSE_LEN;
        p.sptd.data_in = if out { SCSI_IOCTL_DATA_OUT } else { SCSI_IOCTL_DATA_IN };
        p.sptd.data_transfer_length = data.len() as u32;
        p.sptd.time_out_value = timeout_s;
        p.sptd.data_buffer = data.as_mut_ptr().cast();
        p.sptd.sense_info_offset = core::mem::size_of::<ScsiPassThroughDirect>() as u32;
        let cdb = tunnel_cdb16(out, spsp, data.len() as u32);
        p.sptd.cdb.copy_from_slice(&cdb);
        // SAFETY: SptdWithSense is repr(C) plain data; the byte view covers exactly that struct and lives for the call.
        let input = unsafe { std::slice::from_raw_parts((&p as *const SptdWithSense).cast::<u8>(), core::mem::size_of::<SptdWithSense>()) }.to_vec();
        let mut reply = vec![0u8; input.len()];
        ioctl(h, IOCTL_SCSI_PASS_THROUGH_DIRECT, &input, &mut reply).ok_or_else(|| format!("IOCTL_SCSI_PASS_THROUGH_DIRECT: {}", std::io::Error::last_os_error()))?;
        // ScsiPassThroughDirect: Length u16 at 0, ScsiStatus u8 at 2.
        if reply[2] != 0 {
            let sense: String = reply[core::mem::size_of::<ScsiPassThroughDirect>()..][..SENSE_LEN].iter().map(|x| format!("{x:02x}")).collect();
            return Err(format!("SCSI status {:#04x}, sense {sense}", reply[2]));
        }
        Ok(())
    }

    /// SECURITY PROTOCOL OUT / IN, 16-byte CDB (the 12 significant bytes, then 4 zero bytes).
    fn tunnel_cdb16(out: bool, spsp: u16, len: u32) -> [u8; 16] {
        let mut c = [0u8; 16];
        c[0] = if out { 0xb5 } else { 0xa2 };
        c[1] = SECP_VENDOR_FE;
        c[2..4].copy_from_slice(&spsp.to_be_bytes());
        c[6..10].copy_from_slice(&len.to_be_bytes());
        c
    }

    struct WinTunnel {
        h: HANDLE,
    }

    impl Tunnel for WinTunnel {
        fn send(&mut self, spsp: u16, data: &[u8], timeout_s: u32) -> Result<(), String> {
            let mut buf = data.to_vec();
            pass(self.h, true, spsp, &mut buf, timeout_s)
        }
        fn receive(&mut self, spsp: u16, len: usize, timeout_s: u32) -> Result<Vec<u8>, String> {
            let mut buf = vec![0u8; len];
            pass(self.h, false, spsp, &mut buf, timeout_s)?;
            Ok(buf)
        }
    }

    impl Drop for WinTunnel {
        fn drop(&mut self) {
            // SAFETY: the handle came from CreateFileW in run() and is closed only here.
            unsafe {
                let _ = CloseHandle(self.h);
            }
        }
    }

    pub fn run(disk: u32) -> Result<Report, String> {
        refuse_system_disk(disk, crate::bench::probe_record::system_disk_number(), true)?;
        let id = ident_from_identify(&identify_controller(disk)?)?;
        gate(&id)?;
        let smart_before = crate::win_smart::snapshot(disk, now_ms());
        let path = format!("\\\\.\\PhysicalDrive{disk}");
        let h = open_dev(&path, GENERIC_READ | GENERIC_WRITE)
            .ok_or_else(|| format!("cannot open {path} read-write for a SCSI pass-through (it needs administrator rights)"))?;
        let tunnel = WinTunnel { h };
        // One turn for the whole exchange. The health snapshots take their own, so they stay outside it.
        let usb = crate::drive_query::usb_sender(disk).map_err(|why| format!("disk {disk}: {why}"))?;
        let turn = usb.as_ref().map(|driver| drive_routes::bridge::turn(driver, "")).transpose().map_err(|_| ADAPTER_LEFT_ALONE.to_string())?;
        let mut t = Gated { inner: tunnel, usb: turn.as_ref().zip(usb.as_ref()) };
        let page = read_info_page(&mut t)?;
        drop(t);
        drop(turn);
        let smart_after = crate::win_smart::snapshot(disk, now_ms());
        let info = decode_info(&page, &id)?;
        Ok(Report { platform: "windows", disk, identify: id, exchanges: exchanges(), info, not_sent: NOT_SENT.to_vec(), smart_before, smart_after })
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::nvme_admin::{identify_cmd, security_cmd, AdminCmd, NVME_IOCTL_ADMIN_CMD};
    use super::*;
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::os::fd::AsRawFd;

    fn admin(file: &File, cmd: &mut AdminCmd) -> Result<(), String> {
        // SAFETY: cmd is a valid nvme_admin_cmd; its data pointer addresses a buffer that the caller keeps alive for the call.
        let r = unsafe { libc::ioctl(file.as_raw_fd(), NVME_IOCTL_ADMIN_CMD as _, cmd as *mut AdminCmd) };
        if r < 0 {
            Err(io::Error::last_os_error().to_string())
        } else if r > 0 {
            Err(format!("NVMe status {r:#x}"))
        } else {
            Ok(())
        }
    }

    struct LinuxTunnel {
        file: File,
    }

    impl Tunnel for LinuxTunnel {
        fn send(&mut self, spsp: u16, data: &[u8], timeout_s: u32) -> Result<(), String> {
            let mut buf = data.to_vec();
            let mut cmd = security_cmd(false, spsp, buf.as_mut_ptr() as u64, buf.len() as u32, timeout_s * 1000);
            admin(&self.file, &mut cmd)
        }
        fn receive(&mut self, spsp: u16, len: usize, timeout_s: u32) -> Result<Vec<u8>, String> {
            let mut buf = vec![0u8; len];
            let mut cmd = security_cmd(true, spsp, buf.as_mut_ptr() as u64, len as u32, timeout_s * 1000);
            admin(&self.file, &mut cmd)?;
            Ok(buf)
        }
    }

    /// The NVMe controllers (N of /dev/nvmeN) under the root filesystem, following device-mapper slaves; None when the
    /// root device cannot be resolved (the caller refuses then).
    fn root_nvme_controllers() -> Option<Vec<u32>> {
        let mi = std::fs::read_to_string("/proc/self/mountinfo").ok()?;
        // mountinfo: id parent major:minor root mountpoint opts ... - fstype source superopts
        let majmin = mi.lines().find_map(|l| {
            let f: Vec<&str> = l.split(' ').collect();
            (f.get(4) == Some(&"/")).then(|| f.get(2).map(|s| s.to_string())).flatten()
        })?;
        let dev = std::fs::canonicalize(format!("/sys/dev/block/{majmin}")).ok()?;
        let mut out = Vec::new();
        let mut todo = vec![dev];
        let mut seen = 0;
        while let Some(d) = todo.pop() {
            seen += 1;
            if seen > 64 {
                return None;
            }
            let slaves = d.join("slaves");
            if let Ok(rd) = std::fs::read_dir(&slaves) {
                let mut any = false;
                for e in rd.flatten() {
                    any = true;
                    todo.push(std::fs::canonicalize(e.path()).ok()?);
                }
                if any {
                    continue;
                }
            }
            // A partition's sysfs dir sits inside its disk's dir; the disk's `device` link names the controller (nvmeN).
            let disk_dir = if d.join("partition").exists() { d.parent()?.to_path_buf() } else { d.clone() };
            let ctrl = std::fs::canonicalize(disk_dir.join("device")).ok();
            if let Some(n) = ctrl.as_ref().and_then(|c| c.file_name()).and_then(|n| n.to_str()).and_then(|n| n.strip_prefix("nvme")).and_then(|n| n.parse::<u32>().ok()) {
                out.push(n);
            } else if disk_dir.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("nvme")) {
                // An NVMe disk whose controller is not plain nvmeN (multipath subsystem): cannot tell, fail closed.
                return None;
            }
        }
        Some(out)
    }

    pub fn run(disk: u32) -> Result<Report, String> {
        match root_nvme_controllers() {
            Some(c) if c.contains(&disk) => return Err(format!("Refused: /dev/nvme{disk} holds the root filesystem.")),
            Some(_) => {}
            None => return Err("Refused: could not tell which disk holds the root filesystem.".into()),
        }
        let path = format!("/dev/nvme{disk}");
        let file = OpenOptions::new().read(true).write(true).open(&path).map_err(|e| format!("cannot open {path}: {e}"))?;
        let mut idbuf = vec![0u8; 4096];
        let mut cmd = identify_cmd(idbuf.as_mut_ptr() as u64, 4096);
        admin(&file, &mut cmd).map_err(|e| format!("Identify Controller on {path}: {e}"))?;
        let id = ident_from_identify(&idbuf)?;
        gate(&id)?;
        let ctrl = format!("nvme{disk}");
        let smart_before = crate::linux_smart::snapshot(&ctrl, now_ms());
        let mut t = LinuxTunnel { file };
        let page = read_info_page(&mut t)?;
        drop(t);
        let smart_after = crate::linux_smart::snapshot(&ctrl, now_ms());
        let info = decode_info(&page, &id)?;
        Ok(Report { platform: "linux", disk, identify: id, exchanges: exchanges(), info, not_sent: NOT_SENT.to_vec(), smart_before, smart_after })
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod platform {
    use super::Report;

    pub fn run(_disk: u32) -> Result<Report, String> {
        Err("the Phison info read is built for Windows and Linux only".into())
    }
}

#[cfg(test)]
mod tests {
    use super::nvme_admin::*;
    use super::*;
    use serde_json::Value;

    const FIXTURE: &str = include_str!("fixtures/phison-info-synthetic.json");

    fn fixture() -> Value {
        serde_json::from_str(FIXTURE).expect("fixture parses")
    }

    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    /// One recorded transfer.
    #[derive(Debug, Clone, PartialEq, Eq)]
    struct Sent {
        out: bool,
        spsp: u16,
        len: usize,
        timeout: u32,
        data: Vec<u8>,
    }

    struct Mock {
        log: Vec<Sent>,
        page: Vec<u8>,
        /// Completion bytes returned for every C3 read.
        completion: Vec<u8>,
    }

    impl Mock {
        fn new(page: Vec<u8>) -> Mock {
            Mock { log: Vec::new(), page, completion: vec![0u8; 16] }
        }
    }

    impl Tunnel for Mock {
        fn send(&mut self, spsp: u16, data: &[u8], timeout_s: u32) -> Result<(), String> {
            self.log.push(Sent { out: true, spsp, len: data.len(), timeout: timeout_s, data: data.to_vec() });
            Ok(())
        }
        fn receive(&mut self, spsp: u16, len: usize, timeout_s: u32) -> Result<Vec<u8>, String> {
            self.log.push(Sent { out: false, spsp, len, timeout: timeout_s, data: Vec::new() });
            Ok(match spsp {
                SPSP_DATA_IN => self.page.clone(),
                SPSP_COMPLETION => self.completion.clone(),
                other => return Err(format!("unexpected SPSP {other:#x}")),
            })
        }
    }

    fn e18_ident() -> Ident {
        Ident { vid: 0x1987, serial: "TESTSERIAL0000000002".into(), model: "E18 B47R Fortis".into(), firmware: "EIFM31.2".into() }
    }

    /// A synthetic Identify Controller page (VID, serial, model, firmware at their NVMe offsets).
    fn identify_page(vid: u16, model: &str, fw: &str) -> Vec<u8> {
        let mut p = vec![0u8; 4096];
        p[0..2].copy_from_slice(&vid.to_le_bytes());
        p[4..24].copy_from_slice(b"TESTSERIAL0000000002");
        p[24..24 + model.len()].copy_from_slice(model.as_bytes());
        p[64..64 + fw.len()].copy_from_slice(fw.as_bytes());
        p
    }

    fn fixture_entry(v: &Value, i: usize) -> &Value {
        &v["sequence"][i]
    }

    #[test]
    fn blocks_match_the_fixture_sequence() {
        let f = fixture();
        assert_eq!(unhex(fixture_entry(&f, 0)["hex"].as_str().unwrap()), CHECK_BLOCK.to_vec(), "check block is transfer 1");
        assert_eq!(unhex(fixture_entry(&f, 3)["hex"].as_str().unwrap()), INFO_BLOCK.to_vec(), "info block is transfer 4");
    }

    #[test]
    fn trigger_in_the_fixture_is_zero() {
        let f = fixture();
        assert_eq!(fixture_entry(&f, 1)["length"].as_u64(), Some(512));
        assert!(unhex(fixture_entry(&f, 1)["hex"].as_str().unwrap()).iter().all(|&b| b == 0), "trigger is 512 zero bytes (transfer 2)");
    }

    #[test]
    fn check_values_match_crc16_xmodem() {
        assert_eq!(tunnel_check(&CHECK_BLOCK), 0x91d2);
        assert_eq!(tunnel_check(&INFO_BLOCK), 0x7209);
        assert_eq!(CHECK_BLOCK[62..64], [0x91, 0xd2]);
        assert_eq!(INFO_BLOCK[62..64], [0x72, 0x09]);
    }

    #[test]
    fn sequence_matches_the_fixture_transfer_for_transfer() {
        let f = fixture();
        let page = unhex(f["responsePages"][0]["hex"].as_str().unwrap());
        let mut m = Mock::new(page.clone());
        read_info_page(&mut m).expect("clean run");
        let want: Vec<Sent> = (0..6)
            .map(|i| {
                let e = fixture_entry(&f, i);
                let out = e["direction"] == "out";
                Sent {
                    out,
                    spsp: e["spsp"].as_u64().unwrap() as u16,
                    len: e["length"].as_u64().unwrap() as usize,
                    timeout: e["timeoutSeconds"].as_u64().unwrap() as u32,
                    data: if out { unhex(e["hex"].as_str().unwrap()) } else { Vec::new() },
                }
            })
            .collect();
        // The mock records data only for sends; receives record an empty payload, as in `want`.
        assert_eq!(m.log, want);
    }

    #[test]
    fn exchange_table_matches_the_sent_sequence() {
        let rows = exchanges();
        assert_eq!(rows.len(), 6);
        assert_eq!(rows.iter().map(|r| r.spsp.as_str()).collect::<Vec<_>>(), ["C0h", "C1h", "C3h", "C0h", "C2h", "C3h"]);
        assert_eq!(rows.iter().map(|r| r.length).collect::<Vec<_>>(), [64, 512, 16, 64, 4096, 16]);
        assert_eq!(rows.iter().map(|r| r.timeout_s).collect::<Vec<_>>(), [2, 2, 2, 30, 30, 30]);
    }

    #[test]
    fn only_allowed_spsps_are_used() {
        let mut m = Mock::new(vec![0u8; 4096]);
        let _ = read_info_page(&mut m);
        assert!(m.log.iter().all(|s| matches!(s.spsp, 0xC0..=0xC3)), "no MemRead or other SPSP");
    }

    #[test]
    fn fixture_info_page_decodes_to_ps5018_and_firmware() {
        let f = fixture();
        for i in 0..2 {
            let page = unhex(f["responsePages"][i]["hex"].as_str().unwrap());
            assert_eq!(page.len(), 4096);
            let info = decode_info(&page, &e18_ident()).expect("fixture page is accepted");
            assert_eq!(info.controller_part.as_deref(), Some("PS5018AA"));
            assert_eq!(info.firmware.as_deref(), Some("EIFM31.2"));
            assert_eq!(info.raw_hex.len(), 8192);
        }
    }

    #[test]
    fn part_and_firmware_patterns_match_printable_runs() {
        // Match controller part and firmware patterns in printable runs.
        let mut p = vec![0u8; 4096];
        p[396..406].copy_from_slice(b"0482PS5018");
        p[410..420].copy_from_slice(b"EIFM31.200");
        let info = decode_info(&p, &e18_ident()).unwrap();
        assert_eq!(info.controller_part.as_deref(), Some("PS5018"));
        assert_eq!(info.firmware.as_deref(), Some("EIFM31.2"));
    }

    #[test]
    fn page_naming_another_controller_is_refused() {
        let mut p = vec![0u8; 4096];
        p[396..408].copy_from_slice(b"PS5026AA\0\0\0\0");
        p[410..418].copy_from_slice(b"EIFM31.2");
        let err = decode_info(&p, &e18_ident()).unwrap_err();
        assert!(err.contains("PS5018"), "{err}");
    }

    #[test]
    fn page_without_the_identify_firmware_is_refused() {
        let mut p = vec![0u8; 4096];
        p[396..404].copy_from_slice(b"PS5018AA");
        p[410..418].copy_from_slice(b"EIFM31.3");
        let err = decode_info(&p, &e18_ident()).unwrap_err();
        assert!(err.contains("EIFM31.2"), "{err}");
    }

    #[test]
    fn short_info_page_is_refused() {
        assert!(decode_info(&[0u8; 4095], &e18_ident()).unwrap_err().contains("4095"));
    }

    /// A 4096-byte page that passes decode_info: PS5018AA at 396 and EIFM31.2 at 410, all other bytes zero.
    fn valid_info_page() -> Vec<u8> {
        let mut p = vec![0u8; 4096];
        p[396..404].copy_from_slice(b"PS5018AA");
        p[410..418].copy_from_slice(b"EIFM31.2");
        p
    }

    #[test]
    fn security_level_and_protection_state_are_read_from_bytes_377_and_378() {
        // Offsets from vuc.rs PhisonSystemInfo::parse (security_level at 377, protection_state at 378).
        let mut p = valid_info_page();
        p[377] = 2;
        p[378] = 1;
        let info = decode_info(&p, &e18_ident()).unwrap();
        assert_eq!(info.security_level, Some(2));
        assert_eq!(info.security_level_name, Some("Default"));
        assert_eq!(info.protection_state, Some(1));
        assert_eq!(info.protection_state_name, Some("Default"));
    }

    #[test]
    fn protection_state_3_is_named_security_access_granted() {
        let mut p = valid_info_page();
        p[377] = 2;
        p[378] = 3;
        let info = decode_info(&p, &e18_ident()).unwrap();
        assert_eq!(info.protection_state, Some(3));
        assert_eq!(info.protection_state_name, Some("SecurityAccessGranted"));
    }

    #[test]
    fn unknown_security_values_stay_raw_with_no_name() {
        let mut p = valid_info_page();
        p[377] = 9;
        p[378] = 0xEE;
        let info = decode_info(&p, &e18_ident()).unwrap();
        assert_eq!(info.security_level, Some(9));
        assert_eq!(info.security_level_name, None);
        assert_eq!(info.protection_state, Some(0xEE));
        assert_eq!(info.protection_state_name, None);
    }

    #[test]
    fn security_bytes_are_none_for_a_page_shorter_than_4096() {
        assert_eq!(security_bytes(&[0u8; 4095]), None);
        assert_eq!(security_bytes(&[0u8; 379]), None);
        assert_eq!(security_bytes(&valid_info_page()), Some((0, 0)));
    }

    #[test]
    fn identify_decodes_vid_model_and_firmware() {
        let id = ident_from_identify(&identify_page(0x1987, "E18 B47R Fortis", "EIFM31.2")).unwrap();
        assert_eq!(id, e18_ident());
        assert!(ident_from_identify(&[0u8; 71]).is_err());
    }

    #[test]
    fn gate_accepts_only_the_allowed_pairs() {
        gate(&e18_ident()).expect("first allowlisted pair passes");
        let g = Ident { vid: 0x1987, serial: "x".into(), model: "Phison ES Game IO".into(), firmware: "EIFG31.3".into() };
        gate(&g).expect("second allowlisted pair passes");
    }

    #[test]
    fn gate_refuses_other_vendors() {
        let mut id = e18_ident();
        id.vid = 0x144d;
        assert!(gate(&id).unwrap_err().contains("not Phison"));
    }

    #[test]
    fn gate_refuses_other_firmware_or_model() {
        let mut id = e18_ident();
        id.firmware = "EIFM31.3".into();
        assert!(gate(&id).unwrap_err().contains("not an allowed drive"));
        let mut id = e18_ident();
        id.model = "Phison ES Game IO".into();
        assert!(gate(&id).unwrap_err().contains("not an allowed drive"));
        let mut id = e18_ident();
        id.model = "Rocket XTRM-Q".into();
        assert!(gate(&id).is_err());
    }

    #[test]
    fn opt_in_is_required() {
        assert!(require_opt_in(false).unwrap_err().contains(OPT_IN_FLAG));
        require_opt_in(true).unwrap();
        let err = run(0, false).unwrap_err();
        assert!(err.contains("off by default"), "{err}");
    }

    #[test]
    fn dirty_check_completion_stops_before_the_info_round() {
        let mut m = Mock::new(vec![0u8; 4096]);
        m.completion = vec![0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x01, 0];
        let err = read_info_page(&mut m).unwrap_err();
        assert!(err.starts_with("check: completion not clean"), "{err}");
        assert_eq!(m.log.len(), 3, "only the check round was sent");
    }

    #[test]
    fn short_data_in_is_refused() {
        struct Short;
        impl Tunnel for Short {
            fn send(&mut self, _: u16, _: &[u8], _: u32) -> Result<(), String> {
                Ok(())
            }
            fn receive(&mut self, spsp: u16, len: usize, _: u32) -> Result<Vec<u8>, String> {
                Ok(if spsp == SPSP_DATA_IN { vec![0u8; len - 1] } else { vec![0u8; 16] })
            }
        }
        assert!(read_info_page(&mut Short).unwrap_err().contains("4095"));
    }

    #[test]
    fn not_sent_list_names_memread_and_writes() {
        assert!(NOT_SENT.iter().any(|s| s.contains("MemRead")));
        assert!(NOT_SENT.iter().any(|s| s.contains("write")));
    }

    #[test]
    fn admin_command_layout_matches_linux_nvme_ioctl_h() {
        assert_eq!(std::mem::size_of::<AdminCmd>(), 72);
        assert_eq!(std::mem::offset_of!(AdminCmd, opcode), 0);
        assert_eq!(std::mem::offset_of!(AdminCmd, nsid), 4);
        assert_eq!(std::mem::offset_of!(AdminCmd, addr), 24);
        assert_eq!(std::mem::offset_of!(AdminCmd, data_len), 36);
        assert_eq!(std::mem::offset_of!(AdminCmd, cdw10), 40);
        assert_eq!(std::mem::offset_of!(AdminCmd, cdw11), 44);
        assert_eq!(std::mem::offset_of!(AdminCmd, cdw15), 60);
        assert_eq!(std::mem::offset_of!(AdminCmd, timeout_ms), 64);
        assert_eq!(std::mem::offset_of!(AdminCmd, result), 68);
        // _IOWR('N', 0x41, 72 bytes)
        assert_eq!(NVME_IOCTL_ADMIN_CMD, (3u64 << 30) | (72u64 << 16) | ((b'N' as u64) << 8) | 0x41);
    }

    #[test]
    fn security_send_and_receive_fields() {
        let s = security_cmd(false, SPSP_COMMAND, 0x1000, 64, 2000);
        assert_eq!((s.opcode, s.nsid, s.cdw10, s.cdw11, s.data_len, s.timeout_ms), (0x81, 0, 0xFE00_C000, 64, 64, 2000));
        let r = security_cmd(true, SPSP_DATA_IN, 0x2000, 4096, 30000);
        assert_eq!((r.opcode, r.cdw10, r.cdw11), (0x82, 0xFE00_C200, 4096));
        let i = identify_cmd(0x3000, 4096);
        assert_eq!((i.opcode, i.cdw10, i.data_len), (0x06, 1, 4096));
    }

    #[test]
    fn the_system_disk_is_refused_and_an_unknown_one_too_when_required() {
        assert!(refuse_system_disk(0, Some(0), true).is_err());
        assert!(refuse_system_disk(1, Some(0), true).is_ok());
        assert!(refuse_system_disk(1, None, true).is_err());
        assert!(refuse_system_disk(1, None, false).is_ok());
    }
}

/// Property-based checks (proptest) for the Phison info-page decoder: any page up to 8 KiB and any Identify firmware
/// text (including empty) are refused or decoded, never a panic.
#[cfg(test)]
mod fuzz_props {
    use super::*;
    use proptest::prelude::*;

    fn ident(firmware: String) -> Ident {
        Ident { vid: 0x1987, serial: String::new(), model: String::new(), firmware }
    }

    /// Regression (fuzz finding): an empty Identify firmware reached `windows(0)` and panicked; it is now a refusal.
    #[test]
    fn fuzz_regression_empty_identify_firmware_is_refused_not_a_panic() {
        let page = vec![0u8; INFO_PAGE_BYTES];
        let r = decode_info(&page, &ident(String::new()));
        assert!(r.is_err(), "an empty firmware must be refused");
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1000))]

        #[test]
        fn decode_info_refuses_every_page_that_is_not_4096_bytes(
            page in proptest::collection::vec(any::<u8>(), 0..8192),
            fw in ".{0,16}",
        ) {
            let r = decode_info(&page, &ident(fw));
            if page.len() != INFO_PAGE_BYTES {
                prop_assert!(r.is_err());
            }
        }

        #[test]
        fn decode_info_never_panics_on_a_full_size_page_with_any_firmware(
            page in proptest::collection::vec(any::<u8>(), INFO_PAGE_BYTES..=INFO_PAGE_BYTES),
            fw in ".{0,16}",
        ) {
            let r = decode_info(&page, &ident(fw.clone()));
            if let Ok(info) = r {
                prop_assert!(info.controller_part.as_deref().is_some_and(|p| p.starts_with(CONTROLLER_PART)));
                prop_assert!(!fw.is_empty());
                prop_assert!(page.windows(fw.len()).any(|w| w == fw.as_bytes()));
            }
        }
    }
}

#[cfg(test)]
mod adapter_rule {
    use super::*;

    #[derive(Default)]
    struct Counted(usize);
    impl Tunnel for Counted {
        fn send(&mut self, _: u16, _: &[u8], _: u32) -> Result<(), String> {
            self.0 += 1;
            Err("made-up refusal".into())
        }
        fn receive(&mut self, _: u16, len: usize, _: u32) -> Result<Vec<u8>, String> {
            self.0 += 1;
            Ok(vec![0; len])
        }
    }

    #[test]
    fn nothing_is_sent_to_an_adapter_that_is_left_alone() {
        use drive_routes::{bridge, Driver};
        let adapter = Driver { usb: Some((0x0BDA, 0x9210)), plugged: "made-up adapter for the information read".into(), ..Default::default() };
        let turn = bridge::turn(&adapter, "").unwrap();
        let mut gated = Gated { inner: Counted::default(), usb: Some((&turn, &adapter)) };
        // The drive's own refusal keeps its words.
        assert_eq!(gated.send(1, &[], 1), Err("made-up refusal".to_string()));
        assert_eq!(gated.receive(1, 4, 1), Ok(vec![0; 4]));
        bridge::paced(&Driver { plugged: "another".into(), ..adapter.clone() }, || Ok(())).unwrap();
        let _ = turn.send(&adapter, || {
            std::thread::sleep(bridge::SLOW);
            Ok::<_, drive_routes::Failure>(())
        });
        assert_eq!(gated.receive(1, 4, 1), Err(ADAPTER_LEFT_ALONE.to_string()));
        assert_eq!(gated.inner.0, 2);
    }
}
