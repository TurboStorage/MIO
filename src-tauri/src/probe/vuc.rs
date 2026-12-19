//! Phison VSC (vendor specific command) read side.
//!
//! This module is read-side only: the command opcodes, the memory-read field builders and the parser for the VSC
//! system-info log page (0xC2). It builds and parses fields and sends nothing to a drive. It holds no unlock sequence
//! and no memory-write command. Whatever sends these commands owns the hardware gate and the serial allowlist.
//!
//! Status of the fields: `PhisonSystemInfo::parse` reads the security level (byte 377), the protection state (byte 378)
//! and the firmware name (bytes 410..418). phison_info.rs uses it for the info page. The memory-read builders are unverified placeholders and must not be sent. Nothing
//! in MapIO sends any of these commands.
//!
//! Command opcode (NVMe admin/vendor space), read direction only:
//!   PHISON_RECEIVE   = 0xD2
//! The table's write-direction opcodes (0xD0 configure, 0xD1 send) are deliberately not defined here: nothing in this
//! read-only module may name a command that moves data or state toward the drive.
//!
//! Subcommands (CDW12), read side:
//!   MEM_READ         = 0xA0
//!   EXECUTE_STANDARD = 0xFF
//!
//! Constants:
//!   PHISON_RW_CHUNK_SIZE    = 0x100 (256 bytes)
//!   PHISON_NVME_BUFFER_SIZE = 0x20000 (128 KiB)
//!   PHISON_FW_NAME_SIZE     = 8

use serde::{Deserialize, Serialize};

/// Phison VSC command opcodes this read-only module knows (the receive direction only).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PhisonVscCmd {
    Receive = 0xD2,
}

/// Phison VSC subcommands (CDW12) used on the read side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PhisonVscSubCmd {
    MemRead      = 0xA0,
    ExecuteStd   = 0xFF,
}

/// Phison VSC log page IDs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PhisonVscLogPageId {
    SystemInfo = 0xC2,
    C6        = 0xC6,
}

/// Phison firmware name size in bytes.
pub const PHISON_FW_NAME_SIZE: usize = 8;

/// Maximum read chunk size (PHISON_RW_CHUNK_SIZE).
pub const PHISON_RW_CHUNK_SIZE: usize = 0x100;

/// Phison NVMe buffer size.
pub const PHISON_NVME_BUFFER_SIZE: usize = 0x20000;

/// Phison controller protection state (system info byte 378).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PhisonProtectionState {
    Default = 1,
    SecurityAccessGranted = 3,
}

impl PhisonProtectionState {
    /// The named state for a raw byte; None for any other value, which the caller keeps as the raw number.
    pub fn from_raw(raw: u8) -> Option<Self> {
        [Self::Default, Self::SecurityAccessGranted].into_iter().find(|s| *s as u8 == raw)
    }

    /// The variant name, as a fixed string.
    pub fn label(self) -> &'static str {
        match self {
            Self::Default => "Default",
            Self::SecurityAccessGranted => "SecurityAccessGranted",
        }
    }
}

/// Phison security level (system info byte 377).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PhisonSecurityLevel {
    Default = 2,
}

impl PhisonSecurityLevel {
    /// The named level for a raw byte; None for any other value, which the caller keeps as the raw number.
    pub fn from_raw(raw: u8) -> Option<Self> {
        [Self::Default].into_iter().find(|s| *s as u8 == raw)
    }

    /// The variant name, as a fixed string.
    pub fn label(self) -> &'static str {
        match self {
            Self::Default => "Default",
        }
    }
}

/// A Phison system info structure (from VSC log page 0xC2).
///
/// Layout mirrors `PhisonSystemInfo` in phison_defs.py:
///   unk0: 377 bytes
///   security_level: 1 byte
///   protection_state: 1 byte
///   unk1: 31 bytes
///   fw_ver: 8 bytes
///   unk2: 3678 bytes
/// Total: 377 + 1 + 1 + 31 + 8 + 3678 = 4096 bytes
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PhisonSystemInfo {
    pub security_level: u8,
    pub protection_state: u8,
    pub fw_ver: Vec<u8>,
}

impl PhisonSystemInfo {
    /// Parse a 4096-byte VSC log page into a PhisonSystemInfo.
    pub fn parse(raw: &[u8]) -> Result<Self, String> {
        if raw.len() < 4096 {
            return Err(format!("PhisonSystemInfo requires 4096 bytes, got {}", raw.len()));
        }
        // security_level is at offset 377
        let security_level = raw[377];
        // protection_state is at offset 378
        let protection_state = raw[378];
        // fw_ver is at offset 410 (377 + 1 + 1 + 31)
        let fw_ver: Vec<u8> = raw[410..410 + PHISON_FW_NAME_SIZE].to_vec();
        Ok(Self { security_level, protection_state, fw_ver })
    }

    /// Human-readable firmware version string (null-terminated, trimmed).
    pub fn fw_version(&self) -> String {
        let s: Vec<u8> = self.fw_ver.iter()
            .copied()
            .take_while(|&b| b != 0)
            .collect();
        String::from_utf8_lossy(&s).into_owned()
    }
}

/// UNPROVEN placeholder (see the module's provenance notes): never send a block built from the mem_read_* helpers.
/// CDW10 value for a Phison VSC memory read of one chunk (in dwords).
pub fn mem_read_cdw10() -> u32 {
    (PHISON_RW_CHUNK_SIZE as u32) >> 2
}

/// CDW12 subcommand for a Phison VSC memory read.
pub fn mem_read_subcmd() -> PhisonVscSubCmd {
    PhisonVscSubCmd::MemRead
}

/// CDW13 value (address) for a Phison VSC memory read.
pub fn mem_addr_cdw13(addr: u32) -> u32 {
    addr
}

/// CDW14 value (length in bytes) for a Phison VSC memory read. A length that does not fit the 32-bit field is an error,
/// never a silently truncated value.
pub fn mem_len_cdw14(len: usize) -> Result<u32, String> {
    u32::try_from(len).map_err(|_| format!("memory read length {len} does not fit the 32-bit CDW14 field"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page_with(security: u8, protection: u8, fw: &[u8]) -> Vec<u8> {
        let mut raw = vec![0u8; 4096];
        raw[377] = security;
        raw[378] = protection;
        raw[410..410 + fw.len()].copy_from_slice(fw);
        raw
    }

    #[test]
    fn opcodes_and_subcommands_match_the_phison_command_set() {
        assert_eq!(PhisonVscCmd::Receive as u8, 0xD2);
        assert_eq!(PhisonVscSubCmd::MemRead as u8, 0xA0);
        assert_eq!(PhisonVscSubCmd::ExecuteStd as u8, 0xFF);
    }

    #[test]
    fn system_info_reads_the_fields_at_their_offsets() {
        let info = PhisonSystemInfo::parse(&page_with(2, 1, b"EGFM13.0")).unwrap();
        assert_eq!(info.security_level, 2);
        assert_eq!(info.protection_state, PhisonProtectionState::Default as u8);
        assert_eq!(info.fw_version(), "EGFM13.0");
    }

    #[test]
    fn security_and_protection_values_map_to_named_variants_only() {
        assert_eq!(PhisonSecurityLevel::from_raw(2), Some(PhisonSecurityLevel::Default));
        assert_eq!(PhisonSecurityLevel::from_raw(0), None);
        assert_eq!(PhisonProtectionState::from_raw(1), Some(PhisonProtectionState::Default));
        assert_eq!(PhisonProtectionState::from_raw(3), Some(PhisonProtectionState::SecurityAccessGranted));
        assert_eq!(PhisonProtectionState::from_raw(2), None);
        assert_eq!(PhisonProtectionState::SecurityAccessGranted.label(), "SecurityAccessGranted");
        assert_eq!(PhisonSecurityLevel::Default.label(), "Default");
    }

    #[test]
    fn system_info_refuses_a_short_page() {
        let err = PhisonSystemInfo::parse(&[0u8; 4095]).unwrap_err();
        assert!(err.contains("4096") && err.contains("4095"), "{err}");
    }

    #[test]
    fn firmware_name_stops_at_the_first_nul() {
        let info = PhisonSystemInfo::parse(&page_with(2, 1, b"AB\0CDEFG")).unwrap();
        assert_eq!(info.fw_version(), "AB");
    }

    #[test]
    fn memory_read_fields() {
        assert_eq!(mem_read_cdw10(), 0x40); // 256 bytes in dwords
        assert_eq!(mem_read_subcmd(), PhisonVscSubCmd::MemRead);
        assert_eq!(mem_addr_cdw13(0x1000), 0x1000);
        assert_eq!(mem_len_cdw14(256), Ok(256));
        assert_eq!(mem_len_cdw14(u32::MAX as usize), Ok(u32::MAX));
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn memory_read_length_past_32_bits_is_an_error_not_a_wrapped_value() {
        let e = mem_len_cdw14(u32::MAX as usize + 1).unwrap_err();
        assert!(e.contains("CDW14"), "{e}");
        assert!(mem_len_cdw14(usize::MAX).is_err());
    }
}
