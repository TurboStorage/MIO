//! SCSI SANITIZE (SBC-4 opcode 48h) CDB and OVERWRITE parameter-list builders, the REPORT SUPPORTED OPERATION CODES
//! request and one-command parser, and the device-descriptor decoder that gives the bus type and serial.
//!
//! Sources, checked 2026-12-16:
//! - SBC-4 (T10 INCITS 506-2021, draft rev 22 dated 2020-09-15, listed on the T10 drafts index at
//!   https://www.t10.org/drafts.htm). The rev 22 PDF is not publicly downloadable, so no SBC-4 clause or
//!   table number is cited here. SBC-5 (INCITS 571-2025) is the newest published edition on that index and
//!   was not read.
//! - Opcode, service-action values, and the IMMED, AUSE and reserved bit positions: Windows SDK 10.0.26100.0
//!   `shared/scsi.h`, `struct _SANITIZE` and the `SERVICE_ACTION_OVERWRITE` to `SERVICE_ACTION_EXIT_FAILURE`
//!   defines under `SCSIOP_SANITIZE`. The same values, the ZNR bit (sg3_utils says it was added in SBC-4
//!   rev 07), and the OVERWRITE list layout: sg3_utils `src/sg_sanitize.c` (v1.23, BSD-2-Clause), lines
//!   40-45, 189-206, 482, 534 and 709-714. The code here is written from those facts, not copied.
//! - REPORT SUPPORTED OPERATION CODES is an SPC command, not an SBC one. Its request CDB and reporting
//!   options are in `scsi.h` (`REPORT_SUPPORTED_OPERATION_CODES_*`) and the one-command parameter data in
//!   `scsi.h` (`RS_ONE_COMMAND_PARAMETER_DATA`, `RS_COMMAND_TIMEOUTS_DESCRIPTOR`). sg3_utils
//!   `src/sg_opcodes.c` decodes the same fields (request CDB at lines 237-262; SUPPORT, CDLP and MLU at lines
//!   1127-1177) and its comment at line 77 says the MLU flag was added in SPC-5 rev 20. The SPC edition and
//!   clause that define these fields are not verified here.
//! - STORAGE_DEVICE_DESCRIPTOR (Size at 4, ProductIdOffset at 16, SerialNumberOffset at 24, BusType at 28) and
//!   STORAGE_BUS_TYPE (0-based enum: Scsi 1, Ata 3, Sas 10, Sata 11, Nvme 17, Nvmeof 20): Windows SDK 10.0.26100.0
//!   `um/winioctl.h`.
//!
//! Nothing in this module sends a command. The builders return bytes; the caller decides what to do with them.

// No production caller yet: the purge model builds plans from these, and nothing sends them.
#![cfg_attr(not(test), allow(dead_code))]

/// SCSIOP_SANITIZE (scsi.h) and sg3_utils `SANITIZE_OP` (sg_sanitize.c line 40).
pub const OPCODE_SANITIZE: u8 = 0x48;
/// SERVICE_ACTION_OVERWRITE (scsi.h); sg3_utils `SANITIZE_SA_OVERWRITE` (line 42).
pub const SERVICE_ACTION_OVERWRITE: u8 = 0x01;
/// SERVICE_ACTION_BLOCK_ERASE (scsi.h); sg3_utils line 43.
pub const SERVICE_ACTION_BLOCK_ERASE: u8 = 0x02;
/// SERVICE_ACTION_CRYPTO_ERASE (scsi.h); sg3_utils line 44.
pub const SERVICE_ACTION_CRYPTO_ERASE: u8 = 0x03;
/// SERVICE_ACTION_EXIT_FAILURE (scsi.h); sg3_utils `SANITIZE_SA_EXIT_FAIL_MODE` (line 45).
pub const SERVICE_ACTION_EXIT_FAILURE_MODE: u8 = 0x1F;

/// Byte 1, bit 7: IMMED (scsi.h `Immediate`; sg3_utils lines 200-201).
pub const BYTE1_IMMED: u8 = 0x80;
/// Byte 1, bit 6: reserved in scsi.h (`Reserved1`); ZNR in sg3_utils (line 203). No builder here sets it.
pub const BYTE1_ZNR: u8 = 0x40;
/// Byte 1, bit 5: AUSE (scsi.h `AUSE`; sg3_utils lines 204-205).
pub const BYTE1_AUSE: u8 = 0x20;

/// The SANITIZE CDB is 10 bytes (sg3_utils `SANITIZE_OP_LEN`, line 41; scsi.h `_SANITIZE` is 10 bytes).
pub const SANITIZE_CDB_LEN: usize = 10;
/// OVERWRITE COUNT is 1 to 31 (sg3_utils line 482); it is bits 4:0 of list byte 0.
pub const OVERWRITE_COUNT_MAX: u8 = 31;
/// TEST is 0 to 3 in bits 6:5 of list byte 0 (sg3_utils line 534).
pub const OVERWRITE_TEST_MAX: u8 = 3;
/// Pattern bytes allowed. The parameter list is pattern + 4 bytes and its length must fit the 16-bit field at
/// CDB bytes 7-8, so the pattern is at most 65531 bytes. sg3_utils accepts 65535, which overflows that field.
pub const OVERWRITE_PATTERN_MAX: usize = 65_531;

/// SCSIOP_MAINTENANCE_IN (scsi.h); the REPORT SUPPORTED OPERATION CODES opcode.
pub const OPCODE_MAINTENANCE_IN: u8 = 0xA3;
/// SERVICE_ACTION_REPORT_SUPPORTED_OPERATION_CODES (scsi.h); sg3_utils `RSOC_SA` (sg_opcodes.c line 41).
pub const SERVICE_ACTION_REPORT_SUPPORTED_OPERATION_CODES: u8 = 0x0C;
/// REPORT_SUPPORTED_OPERATION_CODES_REPORTING_OPTIONS_OP_SA (scsi.h): one command, with its service action.
pub const REPORTING_OPTIONS_OP_SA: u8 = 0x02;
/// The one-command request CDB is 12 bytes (sg_opcodes.c `RSOC_CMD_LEN`, line 43).
pub const RSOC_CDB_LEN: usize = 12;
/// RS_COMMAND_TIMEOUTS_DESCRIPTOR is 12 bytes: a 2-byte DescriptorLength of 0Ah, then 10 bytes (scsi.h).
pub const RS_TIMEOUTS_DESCRIPTOR_LEN: usize = 12;
/// The fixed STORAGE_DEVICE_DESCRIPTOR header (winioctl.h): the strings start after it.
pub const DEVICE_DESCRIPTOR_HEADER_LEN: usize = 36;

/// STORAGE_BUS_TYPE `BusTypeScsi` (winioctl.h, 0-based enum position 1).
pub const BUS_TYPE_SCSI: u32 = 1;
/// STORAGE_BUS_TYPE `BusTypeAta` (winioctl.h, position 3).
pub const BUS_TYPE_ATA: u32 = 3;
/// STORAGE_BUS_TYPE `BusTypeSas` (winioctl.h, position 10).
pub const BUS_TYPE_SAS: u32 = 10;
/// STORAGE_BUS_TYPE `BusTypeSata` (winioctl.h, position 11).
pub const BUS_TYPE_SATA: u32 = 11;
/// STORAGE_BUS_TYPE `BusTypeNvme` (winioctl.h, position 17).
pub const BUS_TYPE_NVME: u32 = 17;
/// STORAGE_BUS_TYPE `BusTypeNvmeof` (winioctl.h, position 20).
pub const BUS_TYPE_NVMEOF: u32 = 20;
/// The only buses a SCSI SANITIZE may be authorized on: direct-attached SCSI, ATA, SAS and SATA. USB bridges,
/// RAID, virtual and file-backed disks, Storage Spaces pools and NVMe are refused.
pub const DIRECT_ATTACHED_BUS_TYPES: [u32; 4] = [BUS_TYPE_SCSI, BUS_TYPE_ATA, BUS_TYPE_SAS, BUS_TYPE_SATA];

/// The bus-type name the Windows disk list (`DiskId.bus`) uses for a STORAGE_BUS_TYPE value. The same table as
/// `disk_identity::bus_name`, which is Windows-only, so it is repeated here; a test pins the values.
pub fn bus_type_name(t: u32) -> &'static str {
    match t {
        1 => "SCSI",
        3 => "ATA",
        7 => "USB",
        8 => "RAID",
        10 => "SAS",
        11 => "SATA",
        12 => "SD",
        13 => "MMC",
        14 => "Virtual",
        15 => "File-backed",
        16 => "Spaces",
        17 => "NVMe",
        18 => "SCM",
        19 => "UFS",
        _ => "Other",
    }
}

/// The SANITIZE actions this module can encode. EXIT FAILURE MODE is encoded but is recovery, not erase, and the
/// purge model does not authorize it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Overwrite,
    BlockErase,
    CryptoErase,
    ExitFailureMode,
}

impl Action {
    /// The service-action value in CDB byte 1, bits 4:0.
    pub fn service_action(self) -> u8 {
        match self {
            Action::Overwrite => SERVICE_ACTION_OVERWRITE,
            Action::BlockErase => SERVICE_ACTION_BLOCK_ERASE,
            Action::CryptoErase => SERVICE_ACTION_CRYPTO_ERASE,
            Action::ExitFailureMode => SERVICE_ACTION_EXIT_FAILURE_MODE,
        }
    }

    /// Only OVERWRITE carries a parameter list.
    pub fn has_parameter_list(self) -> bool {
        self == Action::Overwrite
    }
}

/// The 10-byte SANITIZE CDB.
///
/// Byte 0 is 48h. Byte 1 holds IMMED (bit 7), AUSE (bit 5) and the service action (bits 4:0); ZNR (bit 6) is always
/// 0 here. Bytes 2-6 are reserved and 0. Bytes 7-8 are the parameter list length, big endian. Byte 9 (control) is 0.
///
/// BLOCK ERASE, CRYPTO ERASE and EXIT FAILURE MODE take no parameter list, so `param_list_len` must be 0 for them.
/// OVERWRITE needs a non-zero length that fits 16 bits.
pub fn sanitize_cdb(action: Action, immed: bool, ause: bool, param_list_len: usize) -> Result<[u8; SANITIZE_CDB_LEN], String> {
    let len = match (action.has_parameter_list(), param_list_len) {
        (true, 0) => return Err("OVERWRITE needs its parameter list (length 0 given)".to_string()),
        (false, n) if n != 0 => {
            return Err(format!("{action:?} takes no parameter list, but {n} bytes were given"));
        }
        _ => u16::try_from(param_list_len)
            .map_err(|_| format!("parameter list is {param_list_len} bytes; the CDB length field holds 65535 at most"))?,
    };
    let mut cdb = [0u8; SANITIZE_CDB_LEN];
    cdb[0] = OPCODE_SANITIZE;
    cdb[1] = action.service_action()
        | if immed { BYTE1_IMMED } else { 0 }
        | if ause { BYTE1_AUSE } else { 0 };
    cdb[7..9].copy_from_slice(&len.to_be_bytes());
    Ok(cdb)
}

/// The OVERWRITE parameter list: a 4-byte header then the initialization pattern.
///
/// Byte 0 holds INVERT (bit 7), TEST (bits 6:5) and OVERWRITE COUNT (bits 4:0). Byte 1 is 0. Bytes 2-3 are the
/// pattern length, big endian. Bytes 4 onward are the pattern.
pub fn overwrite_list(count: u8, test: u8, invert: bool, pattern: &[u8]) -> Result<Vec<u8>, String> {
    if !(1..=OVERWRITE_COUNT_MAX).contains(&count) {
        return Err(format!("OVERWRITE COUNT must be 1 to {OVERWRITE_COUNT_MAX}, got {count}"));
    }
    if test > OVERWRITE_TEST_MAX {
        return Err(format!("OVERWRITE TEST must be 0 to {OVERWRITE_TEST_MAX}, got {test}"));
    }
    if !(1..=OVERWRITE_PATTERN_MAX).contains(&pattern.len()) {
        return Err(format!(
            "OVERWRITE pattern must be 1 to {OVERWRITE_PATTERN_MAX} bytes, got {}",
            pattern.len()
        ));
    }
    let pattern_len = u16::try_from(pattern.len()).map_err(|_| "pattern length does not fit 16 bits".to_string())?;
    let mut list = Vec::with_capacity(4 + pattern.len());
    list.push((count & 0x1F) | ((test & 0x3) << 5) | if invert { 0x80 } else { 0 });
    list.push(0);
    list.extend_from_slice(&pattern_len.to_be_bytes());
    list.extend_from_slice(pattern);
    Ok(list)
}

/// A REPORT SUPPORTED OPERATION CODES request: the opcode and service action asked about, and the CDB that asks.
///
/// The fields are private and the only constructor is [`report_one_command_request`]. The parser takes this token,
/// so an answer can only be decoded against the request that was actually built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RsocRequest {
    opcode: u8,
    sa: u16,
    cdb: [u8; RSOC_CDB_LEN],
}

impl RsocRequest {
    pub fn opcode(&self) -> u8 {
        self.opcode
    }

    pub fn sa(&self) -> u16 {
        self.sa
    }

    pub fn cdb(&self) -> &[u8; RSOC_CDB_LEN] {
        &self.cdb
    }
}

/// The REPORT SUPPORTED OPERATION CODES request for one command with its service action (reporting options 2).
pub fn report_one_command_request(opcode: u8, service_action: u16, alloc_len: u32) -> RsocRequest {
    RsocRequest {
        opcode,
        sa: service_action,
        cdb: report_one_command_cdb(opcode, service_action, alloc_len),
    }
}

/// Byte 0 is A3h, byte 1 is service action 0Ch, byte 2 is the reporting options (RCTD bit 7 is 0 here), byte 3 is the
/// requested opcode, bytes 4-5 the requested service action (big endian), bytes 6-9 the allocation length (big
/// endian), byte 10 reserved, byte 11 control.
fn report_one_command_cdb(opcode: u8, service_action: u16, alloc_len: u32) -> [u8; RSOC_CDB_LEN] {
    let mut cdb = [0u8; RSOC_CDB_LEN];
    cdb[0] = OPCODE_MAINTENANCE_IN;
    cdb[1] = SERVICE_ACTION_REPORT_SUPPORTED_OPERATION_CODES;
    cdb[2] = REPORTING_OPTIONS_OP_SA;
    cdb[3] = opcode;
    cdb[4..6].copy_from_slice(&service_action.to_be_bytes());
    cdb[6..10].copy_from_slice(&alloc_len.to_be_bytes());
    cdb
}

/// The SUPPORT field (response byte 1, bits 2:0) of a one-command answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Support {
    /// 0: the device cannot report it right now.
    NotCurrentlyAvailable,
    /// 1: the device does not support the command.
    NotSupported,
    /// 3: supported, conforming to a SCSI standard.
    Standard,
    /// 5: supported in a vendor-specific manner.
    Vendor,
    /// Any other value (2, 4, 6, 7).
    Reserved(u8),
}

/// A decoded REPORT SUPPORTED OPERATION CODES one-command answer, bound to the request it answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OneCommand {
    requested_opcode: u8,
    requested_sa: u16,
    rwcdlp: bool,
    support: Support,
    cdlp: u8,
    mlu: u8,
    ctdp: bool,
    cdb_size: u16,
    usage: Vec<u8>,
}

impl OneCommand {
    /// The opcode of the request this answer was parsed against (the answer does not repeat it).
    pub fn requested_opcode(&self) -> u8 {
        self.requested_opcode
    }

    /// The service action of the request this answer was parsed against.
    pub fn requested_sa(&self) -> u16 {
        self.requested_sa
    }

    /// Response byte 0, bit 0: the device reports the read/write duration-limits page.
    pub fn rwcdlp(&self) -> bool {
        self.rwcdlp
    }

    pub fn support(&self) -> Support {
        self.support
    }

    /// Response byte 1, bits 4:3.
    pub fn cdlp(&self) -> u8 {
        self.cdlp
    }

    /// Response byte 1, bits 6:5. 0 is "not reported", 1 is "affects only this logical unit", 2 is "more than one
    /// but not all logical units in this target", 3 is "all logical units in this target" (sg_opcodes.c 1177-1200).
    pub fn mlu(&self) -> u8 {
        self.mlu
    }

    /// Response byte 1, bit 7: a command timeouts descriptor follows the usage data.
    pub fn ctdp(&self) -> bool {
        self.ctdp
    }

    /// Response bytes 2-3, big endian: the CDB size the usage data describes.
    pub fn cdb_size(&self) -> u16 {
        self.cdb_size
    }

    /// The CDB usage data, `cdb_size` bytes from response byte 4. Byte 0 is the opcode the device echoes.
    pub fn usage(&self) -> &[u8] {
        &self.usage
    }
}

/// Decode a one-command REPORT SUPPORTED OPERATION CODES answer to `request`.
///
/// Fails closed on any short answer: the header needs 4 bytes, the usage data needs `cdb_size` more, and a
/// timeouts descriptor (when CTDP is set) needs 12 more, with DescriptorLength 0Ah. Nothing is interpreted beyond
/// those fields; the caller checks the SUPPORT, MLU, CDB size, usage and requested action it needs.
pub fn parse_one_command(resp: &[u8], request: &RsocRequest) -> Result<OneCommand, String> {
    if resp.len() < 4 {
        return Err(format!("REPORT SUPPORTED OPERATION CODES answer is {} bytes; the header is 4", resp.len()));
    }
    let b1 = resp[1];
    let cdb_size = u16::from_be_bytes([resp[2], resp[3]]);
    let usage_end = 4 + usize::from(cdb_size);
    if resp.len() < usage_end {
        return Err(format!(
            "REPORT SUPPORTED OPERATION CODES answer is {} bytes; {cdb_size} bytes of usage data need {usage_end}",
            resp.len()
        ));
    }
    let ctdp = b1 & 0x80 != 0;
    if ctdp {
        let desc_end = usage_end + RS_TIMEOUTS_DESCRIPTOR_LEN;
        if resp.len() < desc_end {
            return Err(format!(
                "REPORT SUPPORTED OPERATION CODES answer is {} bytes; the timeouts descriptor needs {desc_end}",
                resp.len()
            ));
        }
        let desc_len = u16::from_be_bytes([resp[usage_end], resp[usage_end + 1]]);
        if desc_len != 0x0A {
            return Err(format!("timeouts descriptor DescriptorLength is {desc_len:#x}, expected 0Ah"));
        }
    }
    let support = match b1 & 0x7 {
        0 => Support::NotCurrentlyAvailable,
        1 => Support::NotSupported,
        3 => Support::Standard,
        5 => Support::Vendor,
        other => Support::Reserved(other),
    };
    Ok(OneCommand {
        requested_opcode: request.opcode,
        requested_sa: request.sa,
        rwcdlp: resp[0] & 0x1 != 0,
        support,
        cdlp: (b1 >> 3) & 0x3,
        mlu: (b1 >> 5) & 0x3,
        ctdp,
        cdb_size,
        usage: resp[4..usage_end].to_vec(),
    })
}

/// The fields of a STORAGE_DEVICE_DESCRIPTOR the purge path uses. Every string is inside the descriptor's Size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceDescriptor {
    /// STORAGE_BUS_TYPE, from byte offset 28.
    pub bus_type: u32,
    /// The product id (ProductIdOffset at byte 16), zero-terminated ASCII, trimmed. Never empty.
    pub product_id: String,
    /// The serial number (SerialNumberOffset at byte 24), zero-terminated ASCII, trimmed. Never empty.
    pub serial: String,
}

/// Decode a STORAGE_DEVICE_DESCRIPTOR answer (IOCTL_STORAGE_QUERY_PROPERTY, StorageDeviceProperty).
///
/// `got` is the byte count the IOCTL returned. The descriptor's Size (bytes 4-7) must satisfy
/// 36 <= Size <= `got` <= `buf.len()`. Everything is then read from `buf[..Size]`: each string offset must be
/// non-zero and below Size, and its NUL terminator must lie inside Size. A missing, unterminated or empty product id
/// or serial is refused, since both are part of the identity check.
pub fn parse_device_descriptor(buf: &[u8], got: usize) -> Result<DeviceDescriptor, String> {
    if got > buf.len() {
        return Err(format!("the IOCTL reports {got} bytes but the buffer holds {}", buf.len()));
    }
    if got < DEVICE_DESCRIPTOR_HEADER_LEN {
        return Err(format!("STORAGE_DEVICE_DESCRIPTOR is {got} bytes; the header is 36"));
    }
    let size = le32(buf, 4) as usize;
    if size < DEVICE_DESCRIPTOR_HEADER_LEN || size > got {
        return Err(format!(
            "STORAGE_DEVICE_DESCRIPTOR Size {size} is outside 36..={got} (the bytes returned)"
        ));
    }
    let b = &buf[..size];
    let bus_type = le32(b, 28);
    let product_id = string_at(b, le32(b, 16) as usize, "product id")?;
    let serial = string_at(b, le32(b, 24) as usize, "serial number")?;
    Ok(DeviceDescriptor { bus_type, product_id, serial })
}

/// A little-endian u32 at `at`. The caller has checked that `b` holds at least `at + 4` bytes.
fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// The trimmed zero-terminated string at `off`, reading only inside `b` (already cut to Size).
fn string_at(b: &[u8], off: usize, what: &str) -> Result<String, String> {
    if off == 0 {
        return Err(format!("STORAGE_DEVICE_DESCRIPTOR has no {what}"));
    }
    if off >= b.len() {
        return Err(format!("STORAGE_DEVICE_DESCRIPTOR {what} offset {off} is at or past Size {}", b.len()));
    }
    let end = b[off..]
        .iter()
        .position(|&c| c == 0)
        .ok_or_else(|| format!("STORAGE_DEVICE_DESCRIPTOR {what} has no NUL inside Size"))?;
    let s = String::from_utf8_lossy(&b[off..off + end]).trim().to_string();
    if s.is_empty() {
        return Err(format!("STORAGE_DEVICE_DESCRIPTOR {what} is empty"));
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::probe::purge::{authorize_scsi_inner, identity_gates, Gates, ScsiIdentity, ScsiSanitizeMethod, ScsiSender};
    use crate::probe::serial_guard::DiskId;

    const ALLOW: &[(&str, &str)] = &[("S4X1-NX01", "Model X")];

    fn all_gates() -> Gates {
        Gates { not_system_disk: true, no_mounted_volumes: true }
    }

    /// STORAGE_DEVICE_DESCRIPTOR for a SAS disk, byte for byte: the 36-byte header, then "MODEL X" and a NUL at 36,
    /// then "S4X1NX01" and a NUL at 44. Size 53 (0x35), ProductIdOffset 36 (0x24), SerialNumberOffset 44 (0x2C),
    /// BusType 10 (0x0A) at byte 28.
    const DESCRIPTOR_SAS_MODEL_X: [u8; 53] = [
        0x00, 0x00, 0x00, 0x00, // Version
        0x35, 0x00, 0x00, 0x00, // Size
        0x00, 0x00, 0x00, 0x00, // DeviceType, modifier, removable, queueing
        0x00, 0x00, 0x00, 0x00, // VendorIdOffset
        0x24, 0x00, 0x00, 0x00, // ProductIdOffset
        0x00, 0x00, 0x00, 0x00, // ProductRevisionOffset
        0x2C, 0x00, 0x00, 0x00, // SerialNumberOffset
        0x0A, 0x00, 0x00, 0x00, // BusType: BusTypeSas
        0x00, 0x00, 0x00, 0x00, // RawPropertiesLength
        b'M', b'O', b'D', b'E', b'L', b' ', b'X', 0x00,
        b'S', b'4', b'X', b'1', b'N', b'X', b'0', b'1', 0x00,
    ];

    /// The usage data of a SANITIZE row as the device reports it: opcode 48h, byte 1 with IMMED and the SA mask.
    const USAGE_SANITIZE: [u8; 10] = [0x48, 0xFF, 0x00, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0x00];

    fn request(sa: u16) -> RsocRequest {
        report_one_command_request(OPCODE_SANITIZE, sa, 64)
    }

    /// A one-command answer with byte 1 = `b1` and `usage`, parsed against the request for (48h, `sa`).
    fn answer_for(req: &RsocRequest, b1: u8, usage: &[u8]) -> Result<OneCommand, String> {
        let mut resp = vec![0x00, b1];
        resp.extend((usage.len() as u16).to_be_bytes());
        resp.extend_from_slice(usage);
        parse_one_command(&resp, req)
    }

    fn parse_for(sa: u16, b1: u8, usage: &[u8]) -> Result<OneCommand, String> {
        answer_for(&request(sa), b1, usage)
    }

    /// STORAGE_DEVICE_DESCRIPTOR built from a bus, a product string and a serial, with correct offsets and Size.
    fn descriptor(bus: u32, product: &str, serial: &str) -> Vec<u8> {
        let p = DEVICE_DESCRIPTOR_HEADER_LEN;
        let s = p + product.len() + 1;
        let size = s + serial.len() + 1;
        let mut b = vec![0u8; DEVICE_DESCRIPTOR_HEADER_LEN];
        b[4..8].copy_from_slice(&(size as u32).to_le_bytes());
        b[16..20].copy_from_slice(&(p as u32).to_le_bytes());
        b[24..28].copy_from_slice(&(s as u32).to_le_bytes());
        b[28..32].copy_from_slice(&bus.to_le_bytes());
        b.extend_from_slice(product.as_bytes());
        b.push(0);
        b.extend_from_slice(serial.as_bytes());
        b.push(0);
        b
    }

    fn disk(number: u32, serial: &str, bus: &str) -> DiskId {
        DiskId {
            disk_number: number,
            serial: serial.to_string(),
            unique_id: None,
            bus: bus.to_string(),
            is_pool_member: false,
            is_clustered: false,
            has_pagefile: false,
            is_system: false,
        }
    }

    /// An identity through the one constructor, for disk 1 whose listed bus name matches `bus`.
    fn identity(bus: u32, serial: &str, model: &str) -> ScsiIdentity {
        let all = [disk(1, serial, bus_type_name(bus))];
        let d = descriptor(bus, model, serial);
        ScsiIdentity::from_query(&d, d.len(), 1, serial, &all, false).expect("identity fixture passes")
    }

    /// The answer a device gives for (48h, `sa`) when it supports the action as standard, MLU 1, 10-byte CDB.
    /// The byte 1 value 23h is SUPPORT 3 (bits 2:0) and MLU 1 (bits 6:5 = 01).
    fn good_answer(sa: u16) -> OneCommand {
        parse_for(sa, 0x23, &USAGE_SANITIZE).expect("fixture parses")
    }

    fn expect_err<T: std::fmt::Debug>(r: Result<T, String>) -> String {
        match r {
            Ok(v) => panic!("expected a refusal, got {v:?}"),
            Err(e) => e,
        }
    }

    // ---- SANITIZE CDB: byte-exact, one per service action ----

    #[test]
    fn overwrite_cdb_with_immed_is_byte_exact() {
        let c = sanitize_cdb(Action::Overwrite, true, false, 5).unwrap();
        assert_eq!(c, [0x48, 0x81, 0, 0, 0, 0, 0, 0x00, 0x05, 0]);
    }

    #[test]
    fn block_erase_cdb_with_immed_is_byte_exact_and_has_no_list() {
        let c = sanitize_cdb(Action::BlockErase, true, false, 0).unwrap();
        assert_eq!(c, [0x48, 0x82, 0, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn crypto_erase_cdb_with_immed_is_byte_exact_and_has_no_list() {
        let c = sanitize_cdb(Action::CryptoErase, true, false, 0).unwrap();
        assert_eq!(c, [0x48, 0x83, 0, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn exit_failure_mode_cdb_with_immed_is_byte_exact_and_has_no_list() {
        let c = sanitize_cdb(Action::ExitFailureMode, true, false, 0).unwrap();
        assert_eq!(c, [0x48, 0x9F, 0, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn immed_clear_leaves_bit_7_zero() {
        assert_eq!(sanitize_cdb(Action::BlockErase, false, false, 0).unwrap()[1], 0x02);
        assert_eq!(sanitize_cdb(Action::Overwrite, false, false, 5).unwrap()[1], 0x01);
    }

    #[test]
    fn ause_sets_bit_5_only_when_asked() {
        assert_eq!(sanitize_cdb(Action::BlockErase, true, true, 0).unwrap()[1], 0x80 | 0x20 | 0x02);
        assert_eq!(sanitize_cdb(Action::Overwrite, true, true, 5).unwrap()[1], 0x80 | 0x20 | 0x01);
        assert_eq!(sanitize_cdb(Action::BlockErase, true, false, 0).unwrap()[1] & 0x20, 0, "AUSE clear by default");
    }

    #[test]
    fn znr_bit_is_never_set_by_any_combination() {
        for action in [Action::Overwrite, Action::BlockErase, Action::CryptoErase, Action::ExitFailureMode] {
            for immed in [false, true] {
                for ause in [false, true] {
                    let len = if action.has_parameter_list() { 5 } else { 0 };
                    let c = sanitize_cdb(action, immed, ause, len).unwrap();
                    assert_eq!(c[1] & BYTE1_ZNR, 0, "{action:?} immed={immed} ause={ause}: ZNR must stay 0");
                }
            }
        }
    }

    #[test]
    fn reserved_bytes_and_control_are_zero_and_length_is_big_endian() {
        let c = sanitize_cdb(Action::Overwrite, true, false, 0x1234).unwrap();
        assert_eq!(&c[2..7], &[0u8; 5], "bytes 2-6 reserved");
        assert_eq!((c[7], c[8]), (0x12, 0x34), "parameter list length, big endian at bytes 7-8");
        assert_eq!(c[9], 0, "control byte");
        assert_eq!(sanitize_cdb(Action::Overwrite, true, false, 65_535).unwrap()[7..9], [0xFF, 0xFF]);
        assert!(sanitize_cdb(Action::Overwrite, true, false, 65_536).is_err(), "does not fit 16 bits");
    }

    #[test]
    fn list_length_must_match_the_action() {
        assert!(sanitize_cdb(Action::Overwrite, true, false, 0).is_err(), "OVERWRITE needs its list");
        for a in [Action::BlockErase, Action::CryptoErase, Action::ExitFailureMode] {
            assert!(sanitize_cdb(a, true, false, 0).is_ok());
            assert!(sanitize_cdb(a, true, false, 4).is_err(), "{a:?} takes no list");
        }
    }

    #[test]
    fn service_action_values_match_the_sdk_defines() {
        assert_eq!(Action::Overwrite.service_action(), 0x01);
        assert_eq!(Action::BlockErase.service_action(), 0x02);
        assert_eq!(Action::CryptoErase.service_action(), 0x03);
        assert_eq!(Action::ExitFailureMode.service_action(), 0x1F);
        assert_eq!(OPCODE_SANITIZE, 0x48);
    }

    // ---- OVERWRITE parameter list ----

    #[test]
    fn overwrite_list_with_sample_pattern_is_byte_exact() {
        let l = overwrite_list(3, 0, false, &[0xDE, 0xAD, 0xBE, 0xEF]).unwrap();
        assert_eq!(l, [0x03, 0x00, 0x00, 0x04, 0xDE, 0xAD, 0xBE, 0xEF]);
    }

    #[test]
    fn overwrite_list_header_bits_are_placed_in_byte_0() {
        let pat = [0xA5u8];
        assert_eq!(overwrite_list(1, 0, true, &pat).unwrap()[0], 0x81, "INVERT bit 7");
        assert_eq!(overwrite_list(1, 2, false, &pat).unwrap()[0], 0x41, "TEST 2 in bits 6:5");
        assert_eq!(overwrite_list(1, 3, false, &pat).unwrap()[0], 0x61, "TEST 3 in bits 6:5");
        assert_eq!(overwrite_list(31, 3, true, &pat).unwrap()[0], 0xFF, "all header bits together");
        assert_eq!(overwrite_list(16, 0, false, &pat).unwrap()[0], 0x10, "COUNT 16 in bits 4:0");
    }

    #[test]
    fn overwrite_list_length_field_and_reserved_byte() {
        let pat = [0x5Au8; 300];
        let l = overwrite_list(1, 0, false, &pat).unwrap();
        assert_eq!(l.len(), 304, "4-byte header plus pattern");
        assert_eq!(l[1], 0, "byte 1 reserved");
        assert_eq!((l[2], l[3]), (0x01, 0x2C), "pattern length 300 at bytes 2-3, big endian");
        assert_eq!(&l[4..], &pat[..]);
    }

    #[test]
    fn overwrite_list_bounds_are_enforced() {
        let pat = [1u8];
        assert!(overwrite_list(0, 0, false, &pat).is_err(), "COUNT 0");
        assert!(overwrite_list(32, 0, false, &pat).is_err(), "COUNT 32");
        assert!(overwrite_list(1, 4, false, &pat).is_err(), "TEST 4");
        assert!(overwrite_list(1, 0, false, &[]).is_err(), "empty pattern");
        assert!(overwrite_list(1, 0, false, &[0u8; OVERWRITE_PATTERN_MAX]).is_ok(), "65531 bytes fit");
        assert!(overwrite_list(1, 0, false, &[0u8; OVERWRITE_PATTERN_MAX + 1]).is_err(), "65532 would overflow the 16-bit length");
    }

    #[test]
    fn overwrite_list_and_cdb_agree_on_the_length() {
        let list = overwrite_list(2, 0, false, &[7u8; 10]).unwrap();
        let cdb = sanitize_cdb(Action::Overwrite, true, false, list.len()).unwrap();
        assert_eq!(u16::from_be_bytes([cdb[7], cdb[8]]) as usize, list.len(), "CDB length equals the list length");
    }

    // ---- REPORT SUPPORTED OPERATION CODES: request token ----

    #[test]
    fn rsoc_request_cdb_is_byte_exact_for_overwrite() {
        let r = report_one_command_request(OPCODE_SANITIZE, 0x0001, 64);
        assert_eq!(r.cdb(), &[0xA3, 0x0C, 0x02, 0x48, 0x00, 0x01, 0x00, 0x00, 0x00, 0x40, 0x00, 0x00]);
        assert_eq!((r.opcode(), r.sa()), (0x48, 0x0001));
    }

    #[test]
    fn rsoc_request_cdb_keeps_rctd_clear_and_carries_the_block_erase_sa() {
        let c = report_one_command_request(OPCODE_SANITIZE, u16::from(SERVICE_ACTION_BLOCK_ERASE), 64);
        let cdb = c.cdb();
        assert_eq!(cdb[2] & 0x80, 0, "RCTD is clear");
        assert_eq!(&cdb[4..6], &[0x00, 0x02]);
        assert_eq!(cdb[10], 0, "reserved");
        assert_eq!(cdb[11], 0, "control");
    }

    // ---- REPORT SUPPORTED OPERATION CODES: parser, literal device-response bytes ----

    #[test]
    fn literal_answer_byte_1_0x23_is_standard_support_with_mlu_one() {
        // 00 = RWCDLP clear; 23h = SUPPORT 011b (3), CDLP 00, MLU 01 (1), CTDP 0; 000Ah = CDB size 10.
        let resp: [u8; 14] = [0x00, 0x23, 0x00, 0x0A, 0x48, 0xFF, 0x00, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0x00];
        let one = parse_one_command(&resp, &request(0x0002)).unwrap();
        assert_eq!(one.support(), Support::Standard);
        assert_eq!(one.mlu(), 1);
        assert_eq!(one.cdlp(), 0);
        assert!(!one.ctdp() && !one.rwcdlp());
        assert_eq!(one.cdb_size(), 10);
        assert_eq!(one.usage(), USAGE_SANITIZE);
        assert_eq!((one.requested_opcode(), one.requested_sa()), (0x48, 0x0002), "the request is carried through");
    }

    #[test]
    fn literal_answer_byte_1_0xa3_is_ctdp_with_a_timeouts_descriptor_after_the_usage() {
        // A3h = CTDP 1 (bit 7), MLU 01, SUPPORT 011b. The 12-byte descriptor follows the usage data:
        // DescriptorLength 000Ah, reserved, command-specific, nominal 30 s (0000001Eh), recommended 60 s (0000003Ch).
        let resp: [u8; 26] = [
            0x00, 0xA3, 0x00, 0x0A, 0x48, 0xFF, 0x00, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0x00,
            0x00, 0x0A, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1E, 0x00, 0x00, 0x00, 0x3C,
        ];
        let one = parse_one_command(&resp, &request(0x0001)).unwrap();
        assert!(one.ctdp());
        assert_eq!((one.support(), one.mlu()), (Support::Standard, 1));
        assert_eq!(one.usage(), USAGE_SANITIZE, "usage stops before the descriptor");
    }

    #[test]
    fn literal_answer_byte_1_0x33_has_cdlp_2_in_bits_4_3() {
        // 33h = 0011 0011: SUPPORT 3, CDLP 10b (2), MLU 01b (1).
        let one = parse_for(0x0002, 0x33, &USAGE_SANITIZE).unwrap();
        assert_eq!((one.support(), one.cdlp(), one.mlu()), (Support::Standard, 2, 1));
    }

    #[test]
    fn literal_support_values_from_byte_1_bits_2_to_0() {
        // Bits 2:0 only; MLU 01 (0x20) is set in each so the support field is the only difference.
        assert_eq!(parse_for(0x0002, 0x20, &USAGE_SANITIZE).unwrap().support(), Support::NotCurrentlyAvailable);
        assert_eq!(parse_for(0x0002, 0x21, &USAGE_SANITIZE).unwrap().support(), Support::NotSupported);
        assert_eq!(parse_for(0x0002, 0x23, &USAGE_SANITIZE).unwrap().support(), Support::Standard);
        assert_eq!(parse_for(0x0002, 0x25, &USAGE_SANITIZE).unwrap().support(), Support::Vendor);
        assert_eq!(parse_for(0x0002, 0x22, &USAGE_SANITIZE).unwrap().support(), Support::Reserved(2));
        assert_eq!(parse_for(0x0002, 0x27, &USAGE_SANITIZE).unwrap().support(), Support::Reserved(7));
    }

    #[test]
    fn literal_mlu_values_from_byte_1_bits_6_to_5() {
        assert_eq!(parse_for(0x0002, 0x03, &USAGE_SANITIZE).unwrap().mlu(), 0, "00: not reported");
        assert_eq!(parse_for(0x0002, 0x43, &USAGE_SANITIZE).unwrap().mlu(), 2, "10: more than one, not all");
        assert_eq!(parse_for(0x0002, 0x63, &USAGE_SANITIZE).unwrap().mlu(), 3, "11: all logical units");
    }

    #[test]
    fn literal_rwcdlp_is_bit_0_of_byte_0() {
        let resp: [u8; 14] = [0x01, 0x23, 0x00, 0x0A, 0x48, 0xFF, 0x00, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0x00];
        assert!(parse_one_command(&resp, &request(0x0002)).unwrap().rwcdlp());
    }

    #[test]
    fn an_answer_is_bound_to_the_request_it_was_parsed_against() {
        let one = parse_for(0x0003, 0x23, &USAGE_SANITIZE).unwrap();
        assert_eq!((one.requested_opcode(), one.requested_sa()), (0x48, 0x0003));
        let other = report_one_command_request(0x84, 0x0002, 64);
        let resp = [0x00, 0x23, 0x00, 0x0A, 0x48, 0xFF, 0x00, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0x00];
        assert_eq!(parse_one_command(&resp, &other).unwrap().requested_opcode(), 0x84);
    }

    #[test]
    fn ctdp_with_a_short_or_wrong_descriptor_is_refused() {
        let mut resp = vec![0x00, 0xA3, 0x00, 0x0A];
        resp.extend_from_slice(&USAGE_SANITIZE);
        resp.extend_from_slice(&[0x00, 0x0A, 0x00, 0x00]);
        assert!(expect_err(parse_one_command(&resp, &request(0x0002))).contains("timeouts descriptor"));
        let mut wrong = resp.clone();
        wrong.truncate(14);
        wrong.extend_from_slice(&[0x00, 0x0B, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert!(expect_err(parse_one_command(&wrong, &request(0x0002))).contains("DescriptorLength"));
    }

    #[test]
    fn truncated_answers_are_refused_not_panicked_on() {
        assert!(parse_one_command(&[], &request(2)).is_err());
        assert!(parse_one_command(&[0, 0x03, 0], &request(2)).is_err(), "header is 4 bytes");
        let cut: [u8; 13] = [0x00, 0x23, 0x00, 0x0A, 0x48, 0xFF, 0x00, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xFF];
        assert!(expect_err(parse_one_command(&cut, &request(2))).contains("usage data"));
        assert!(parse_one_command(&[0u8, 0x03, 0x00, 0x0A], &request(2)).is_err(), "claims 10 usage bytes, has none");
    }

    // ---- STORAGE_DEVICE_DESCRIPTOR ----

    #[test]
    fn literal_device_descriptor_gives_bus_product_and_serial() {
        let d = parse_device_descriptor(&DESCRIPTOR_SAS_MODEL_X, DESCRIPTOR_SAS_MODEL_X.len()).unwrap();
        assert_eq!(d.bus_type, BUS_TYPE_SAS);
        assert_eq!(d.product_id, "MODEL X");
        assert_eq!(d.serial, "S4X1NX01");
    }

    #[test]
    fn size_larger_than_the_buffer_or_the_bytes_returned_is_refused() {
        let mut big = DESCRIPTOR_SAS_MODEL_X;
        big[4..8].copy_from_slice(&0x100u32.to_le_bytes());
        assert!(expect_err(parse_device_descriptor(&big, big.len())).contains("Size 256"), "Size past the bytes returned");
        // Size 53 but the IOCTL says only 40 bytes came back: the strings past 40 are not trusted.
        assert!(expect_err(parse_device_descriptor(&DESCRIPTOR_SAS_MODEL_X, 40)).contains("outside 36..=40"));
        // The IOCTL claims more bytes than the buffer holds.
        assert!(expect_err(parse_device_descriptor(&DESCRIPTOR_SAS_MODEL_X, 60)).contains("buffer holds"));
        // Size below the fixed header.
        let mut small = DESCRIPTOR_SAS_MODEL_X;
        small[4..8].copy_from_slice(&20u32.to_le_bytes());
        assert!(parse_device_descriptor(&small, small.len()).is_err());
        assert!(parse_device_descriptor(&DESCRIPTOR_SAS_MODEL_X[..35], 35).is_err(), "short header");
    }

    #[test]
    fn a_string_offset_at_or_past_size_is_refused() {
        // Product offset equal to Size (53): outside the descriptor.
        let mut at_size = DESCRIPTOR_SAS_MODEL_X;
        at_size[16..20].copy_from_slice(&53u32.to_le_bytes());
        assert!(expect_err(parse_device_descriptor(&at_size, 53)).contains("at or past Size"));
        // Serial offset past Size.
        let mut past = DESCRIPTOR_SAS_MODEL_X;
        past[24..28].copy_from_slice(&90u32.to_le_bytes());
        assert!(expect_err(parse_device_descriptor(&past, 53)).contains("at or past Size"));
        // Zero offsets: no product id, no serial.
        let mut no_product = DESCRIPTOR_SAS_MODEL_X;
        no_product[16..20].copy_from_slice(&[0, 0, 0, 0]);
        assert!(expect_err(parse_device_descriptor(&no_product, 53)).contains("no product id"));
        let mut no_serial = DESCRIPTOR_SAS_MODEL_X;
        no_serial[24..28].copy_from_slice(&[0, 0, 0, 0]);
        assert!(expect_err(parse_device_descriptor(&no_serial, 53)).contains("no serial number"));
    }

    #[test]
    fn a_string_with_no_nul_inside_size_is_refused() {
        // Size 43 ends right after "MODEL X": its terminator (byte 43) lies outside Size, though the buffer has it.
        let mut cut = DESCRIPTOR_SAS_MODEL_X;
        cut[4..8].copy_from_slice(&43u32.to_le_bytes());
        assert!(expect_err(parse_device_descriptor(&cut, 43)).contains("NUL inside Size"));
        // Size 50 ends inside the serial string: the serial has no NUL inside Size.
        let mut cut_serial = DESCRIPTOR_SAS_MODEL_X;
        cut_serial[4..8].copy_from_slice(&50u32.to_le_bytes());
        assert!(expect_err(parse_device_descriptor(&cut_serial, 50)).contains("serial number has no NUL"));
    }

    #[test]
    fn an_empty_string_is_refused() {
        let mut empty = descriptor(BUS_TYPE_SAS, "MODEL X", "S4X1NX01");
        let product_at = 36;
        empty[product_at] = 0;
        assert!(expect_err(parse_device_descriptor(&empty, empty.len())).contains("product id is empty"));
    }

    // ---- identity: the descriptor is cross-checked against the guarded disk ----

    #[test]
    fn bus_type_names_match_the_disk_list_table() {
        assert_eq!(bus_type_name(1), "SCSI");
        assert_eq!(bus_type_name(3), "ATA");
        assert_eq!(bus_type_name(7), "USB");
        assert_eq!(bus_type_name(10), "SAS");
        assert_eq!(bus_type_name(11), "SATA");
        assert_eq!(bus_type_name(16), "Spaces");
        assert_eq!(bus_type_name(17), "NVMe");
        assert_eq!(bus_type_name(20), "Other", "NVMe over fabrics has no name in the table");
    }

    #[test]
    fn from_query_refuses_a_descriptor_serial_that_is_not_the_identify_serial() {
        let all = [disk(1, "S4X1NX01", "SAS")];
        let d = descriptor(BUS_TYPE_SAS, "Model X", "S4X1NX02");
        let e = expect_err(ScsiIdentity::from_query(&d, d.len(), 1, "S4X1NX01", &all, false));
        assert!(e.contains("serial") && e.contains("S4X1NX02"), "{e}");
    }

    #[test]
    fn from_query_refuses_a_descriptor_bus_that_is_not_the_listed_bus() {
        // The listed disk says SAS; the descriptor says ATA. The two answers do not describe the same device.
        let all = [disk(1, "S4X1NX01", "SAS")];
        let d = descriptor(BUS_TYPE_ATA, "Model X", "S4X1NX01");
        let e = expect_err(ScsiIdentity::from_query(&d, d.len(), 1, "S4X1NX01", &all, false));
        assert!(e.contains("bus") && e.contains("SAS") && e.contains("ATA"), "{e}");
    }

    #[test]
    fn from_query_matches_when_serial_and_bus_agree_and_the_guard_passes() {
        let all = [disk(1, "S4X1NX01", "SAS")];
        let d = descriptor(BUS_TYPE_SAS, "Model X", "s4x1-nx01.");
        let id = ScsiIdentity::from_query(&d, d.len(), 1, "S4X1NX01", &all, false).unwrap();
        assert_eq!((id.serial.as_str(), id.bus_type), ("S4X1NX01", BUS_TYPE_SAS));
    }

    #[test]
    fn from_query_refuses_a_disk_not_in_the_list() {
        let all = [disk(1, "S4X1NX01", "SAS")];
        let d = descriptor(BUS_TYPE_SAS, "Model X", "S4X1NX01");
        assert!(ScsiIdentity::from_query(&d, d.len(), 2, "S4X1NX01", &all, false).is_err());
    }

    #[test]
    fn the_serial_guard_decision_is_required_to_build_an_identity() {
        let serial = "S4X1NX01";
        let good = descriptor(BUS_TYPE_SAS, "Model X", serial);
        let ok = [disk(1, serial, "SAS")];
        assert!(ScsiIdentity::from_query(&good, good.len(), 1, serial, &ok, false).is_ok());

        let mut pool = disk(1, serial, "SAS");
        pool.is_pool_member = true;
        assert!(expect_err(ScsiIdentity::from_query(&good, good.len(), 1, serial, &[pool], false)).contains("Storage Spaces pool member"));

        let mut paged = disk(1, serial, "SAS");
        paged.has_pagefile = true;
        assert!(expect_err(ScsiIdentity::from_query(&good, good.len(), 1, serial, &[paged], false)).contains("page file"));

        let dup = [disk(1, serial, "SAS"), disk(2, "s4x1-nx01.", "SAS")];
        assert!(expect_err(ScsiIdentity::from_query(&good, good.len(), 1, serial, &dup, false)).contains("both report serial"));

        assert!(expect_err(ScsiIdentity::from_query(&good, good.len(), 1, serial, &ok, true)).contains("running system"), "system disk");
    }

    // ---- authorization over the same gates as the NVMe path ----

    #[test]
    fn a_good_block_erase_is_planned_with_immed_and_no_list() {
        let id = identity(BUS_TYPE_SAS, "S4X1NX01", "Model X");
        let plan = authorize_scsi_inner(true, &id, "ERASE", ALLOW, &good_answer(0x0002), &ScsiSanitizeMethod::Block, &all_gates()).unwrap();
        assert_eq!(plan.cdb(), &[0x48, 0x82, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert!(plan.param_list().is_empty());
        assert_eq!((plan.serial(), plan.bus_type()), ("S4X1NX01", BUS_TYPE_SAS));
        assert_eq!(plan.method(), &ScsiSanitizeMethod::Block);
    }

    #[test]
    fn an_answer_for_block_erase_does_not_authorize_overwrite() {
        // The answer is for SA 02h; the method is OVERWRITE (SA 01h). The mismatch is refused.
        let id = identity(BUS_TYPE_SAS, "S4X1NX01", "Model X");
        let method = ScsiSanitizeMethod::Overwrite { count: 1, pattern: vec![0x55] };
        let e = expect_err(authorize_scsi_inner(true, &id, "ERASE", ALLOW, &good_answer(0x0002), &method, &all_gates()));
        assert!(e.contains("service action"), "{e}");
        assert!(e.contains("0x2") && e.contains("0x1"), "names both service actions: {e}");
    }

    #[test]
    fn an_answer_for_overwrite_does_not_authorize_block_erase_or_crypto() {
        let id = identity(BUS_TYPE_SAS, "S4X1NX01", "Model X");
        assert!(expect_err(authorize_scsi_inner(true, &id, "ERASE", ALLOW, &good_answer(0x0001), &ScsiSanitizeMethod::Block, &all_gates())).contains("service action"));
        assert!(expect_err(authorize_scsi_inner(true, &id, "ERASE", ALLOW, &good_answer(0x0001), &ScsiSanitizeMethod::Crypto, &all_gates())).contains("service action"));
    }

    #[test]
    fn a_good_overwrite_is_planned_with_its_list_and_tests_zero() {
        let id = identity(BUS_TYPE_SAS, "S4X1NX01", "Model X");
        let method = ScsiSanitizeMethod::Overwrite { count: 2, pattern: vec![0x55; 4] };
        let plan = authorize_scsi_inner(true, &id, "ERASE", ALLOW, &good_answer(0x0001), &method, &all_gates()).unwrap();
        assert_eq!(plan.param_list(), [0x02, 0x00, 0x00, 0x04, 0x55, 0x55, 0x55, 0x55]);
        assert_eq!(plan.cdb()[7..9], [0x00, 0x08], "CDB length is the list length");
        assert_eq!(plan.param_list()[0] & 0x60, 0, "TEST is forced to 0 by the purge model");
        assert_eq!(plan.param_list()[0] & 0x80, 0, "INVERT is not set by the purge model");
    }

    #[test]
    fn no_authorized_plan_sets_ause_or_znr_or_clears_immed() {
        let id = identity(BUS_TYPE_SAS, "S4X1NX01", "Model X");
        for (sa, method) in [
            (0x0002u16, ScsiSanitizeMethod::Block),
            (0x0003, ScsiSanitizeMethod::Crypto),
            (0x0001, ScsiSanitizeMethod::Overwrite { count: 1, pattern: vec![0] }),
        ] {
            let plan = authorize_scsi_inner(true, &id, "ERASE", ALLOW, &good_answer(sa), &method, &all_gates()).unwrap();
            assert_eq!(plan.cdb()[1] & (BYTE1_AUSE | BYTE1_ZNR), 0, "{method:?}");
            assert_eq!(plan.cdb()[1] & BYTE1_IMMED, BYTE1_IMMED, "{method:?}");
        }
    }

    #[test]
    fn only_direct_attached_buses_are_authorized() {
        for bus in 0..=21u32 {
            let allowed = DIRECT_ATTACHED_BUS_TYPES.contains(&bus);
            let id = identity(bus, "S4X1NX01", "Model X");
            let r = authorize_scsi_inner(true, &id, "ERASE", ALLOW, &good_answer(0x0002), &ScsiSanitizeMethod::Block, &all_gates());
            assert_eq!(r.is_ok(), allowed, "bus {bus}: {r:?}");
        }
        assert_eq!(DIRECT_ATTACHED_BUS_TYPES, [1, 3, 10, 11], "SCSI, ATA, SAS, SATA");
    }

    #[test]
    fn usb_raid_virtual_pool_and_nvme_buses_are_refused_with_their_names() {
        for (bus, want) in [(7u32, "bus type 7"), (8, "bus type 8"), (14, "bus type 14"), (15, "bus type 15"), (16, "bus type 16"), (17, "NVMe"), (20, "NVMe")] {
            let id = identity(bus, "S4X1NX01", "Model X");
            let e = expect_err(authorize_scsi_inner(true, &id, "ERASE", ALLOW, &good_answer(0x0002), &ScsiSanitizeMethod::Block, &all_gates()));
            assert!(e.contains(want), "bus {bus}: {e}");
        }
    }

    #[test]
    fn identity_is_checked_before_the_answer_so_a_bad_identity_is_refused_first() {
        // Both the identity (serial not on the allowlist) and the answer (for SA 02h, method OVERWRITE) are bad.
        // The identity refusal must come first.
        let id = identity(BUS_TYPE_SAS, "OTHERDRIVE", "Model X");
        let method = ScsiSanitizeMethod::Overwrite { count: 1, pattern: vec![0x55] };
        let e = expect_err(authorize_scsi_inner(true, &id, "ERASE", ALLOW, &good_answer(0x0002), &method, &all_gates()));
        assert!(e.contains("allowlist"), "identity refusal first: {e}");
        assert!(!e.contains("service action"), "{e}");
    }

    #[test]
    fn support_mlu_size_opcode_and_immed_refusals_come_from_the_answer() {
        let id = identity(BUS_TYPE_SAS, "S4X1NX01", "Model X");
        let refuse = |one: &OneCommand| {
            expect_err(authorize_scsi_inner(true, &id, "ERASE", ALLOW, one, &ScsiSanitizeMethod::Block, &all_gates()))
        };
        assert!(refuse(&parse_for(0x0002, 0x20, &USAGE_SANITIZE).unwrap()).contains("not currently available"));
        assert!(refuse(&parse_for(0x0002, 0x21, &USAGE_SANITIZE).unwrap()).contains("does not support"));
        assert!(refuse(&parse_for(0x0002, 0x25, &USAGE_SANITIZE).unwrap()).contains("vendor-specific"));
        assert!(refuse(&parse_for(0x0002, 0x27, &USAGE_SANITIZE).unwrap()).contains("unknown"));
        assert!(refuse(&parse_for(0x0002, 0x03, &USAGE_SANITIZE).unwrap()).contains("not reported"), "MLU 0");
        assert!(refuse(&parse_for(0x0002, 0x43, &USAGE_SANITIZE).unwrap()).contains("MLU 2"));
        assert!(refuse(&parse_for(0x0002, 0x63, &USAGE_SANITIZE).unwrap()).contains("MLU 3"));
        let mut sixteen = [0x48u8; 16];
        sixteen[1] = 0xFF;
        assert!(refuse(&parse_for(0x0002, 0x23, &sixteen).unwrap()).contains("CDB size"));
        let mut wrong_op = USAGE_SANITIZE;
        wrong_op[0] = 0x84;
        assert!(refuse(&parse_for(0x0002, 0x23, &wrong_op).unwrap()).contains("opcode"));
        let mut no_immed = USAGE_SANITIZE;
        no_immed[1] = 0x7F;
        assert!(refuse(&parse_for(0x0002, 0x23, &no_immed).unwrap()).contains("IMMED"));
    }

    #[test]
    fn an_answer_to_a_request_for_another_opcode_is_refused() {
        // The request token is built for opcode 84h, so the answer is for 84h and cannot authorize a 48h action.
        let id = identity(BUS_TYPE_SAS, "S4X1NX01", "Model X");
        let other = answer_for(&report_one_command_request(0x84, 0x0002, 64), 0x23, &USAGE_SANITIZE).unwrap();
        assert!(expect_err(authorize_scsi_inner(true, &id, "ERASE", ALLOW, &other, &ScsiSanitizeMethod::Block, &all_gates())).contains("opcode 0x84"));
    }

    #[test]
    fn a_plan_is_refused_by_a_sender_when_the_identity_has_changed() {
        struct Fake {
            sent: Vec<([u8; 10], Vec<u8>, String, u32)>,
        }
        impl ScsiSender for Fake {
            fn send_sanitize(&mut self, cdb: &[u8; 10], list: &[u8], serial: &str, bus: u32) -> Result<(), String> {
                self.sent.push((*cdb, list.to_vec(), serial.to_string(), bus));
                Ok(())
            }
        }
        let id = identity(BUS_TYPE_SAS, "S4X1NX01", "Model X");
        let plan = authorize_scsi_inner(true, &id, "ERASE", ALLOW, &good_answer(0x0002), &ScsiSanitizeMethod::Block, &all_gates()).unwrap();

        let mut fake = Fake { sent: Vec::new() };
        let moved = identity(BUS_TYPE_SAS, "OTHERDRIVE", "Model X");
        let e = crate::probe::purge::execute_scsi(plan.clone(), &moved, &mut fake).unwrap_err();
        assert!(e.contains("identity changed") && fake.sent.is_empty(), "{e}");

        let moved_bus = identity(BUS_TYPE_ATA, "S4X1NX01", "Model X");
        assert!(crate::probe::purge::execute_scsi(plan.clone(), &moved_bus, &mut fake).is_err());
        assert!(fake.sent.is_empty(), "a bus change is refused too");

        crate::probe::purge::execute_scsi(plan, &id, &mut fake).unwrap();
        assert_eq!(fake.sent.len(), 1, "exactly one send");
        assert_eq!(fake.sent[0].0, [0x48, 0x82, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!((fake.sent[0].2.as_str(), fake.sent[0].3), ("S4X1NX01", BUS_TYPE_SAS));
    }

    #[test]
    fn the_shared_identity_gate_gives_the_nvme_refusals_for_the_same_inputs() {
        // The NVMe path and the SCSI path call one gate function; the same refusal comes out of both.
        let cases: [(bool, &str, &str, &str, Gates); 5] = [
            (false, "S4X1-NX01", "Model X", "ERASE", all_gates()),
            (true, "S4X1-NX01", "Model X", "erase", all_gates()),
            (true, "OTHER", "Model X", "ERASE", all_gates()),
            (true, "S4X1-NX01", "Other", "ERASE", all_gates()),
            (true, "S4X1-NX01", "Model X", "ERASE", Gates { not_system_disk: false, no_mounted_volumes: true }),
        ];
        for (env, serial, model, confirm, gates) in cases {
            let shared = identity_gates(env, serial, model, confirm, ALLOW, &gates).err();
            let id = identity(BUS_TYPE_SAS, &normalized(serial), model);
            let scsi = authorize_scsi_inner(env, &id, confirm, ALLOW, &good_answer(0x0002), &ScsiSanitizeMethod::Block, &gates).err();
            assert!(shared.is_some(), "{serial} {model} {confirm}");
            assert_eq!(shared, scsi, "same refusal on both paths");
        }
    }

    /// The identity serial is the normalized form the Identify read produces; the allowlist refusals use the same rule.
    fn normalized(serial: &str) -> String {
        crate::probe::serial_guard::normalize_serial(serial)
    }

    #[test]
    fn scsi_overwrite_count_and_pattern_bounds_refuse_before_planning() {
        let id = identity(BUS_TYPE_SAS, "S4X1NX01", "Model X");
        let bad_count = ScsiSanitizeMethod::Overwrite { count: 0, pattern: vec![0] };
        assert!(authorize_scsi_inner(true, &id, "ERASE", ALLOW, &good_answer(0x0001), &bad_count, &all_gates()).is_err());
        let empty = ScsiSanitizeMethod::Overwrite { count: 1, pattern: vec![] };
        assert!(authorize_scsi_inner(true, &id, "ERASE", ALLOW, &good_answer(0x0001), &empty, &all_gates()).is_err());
    }
}
