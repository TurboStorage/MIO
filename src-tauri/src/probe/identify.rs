//! NVMe Identify data parsers (NVMe Base Spec 2.x).
//!
//! Pure functions over byte slices. All multi-byte fields are little-endian.
//! Covers CNS 01h (Identify Controller), CNS 00h (Identify Namespace) and
//! CNS 02h (Active Namespace ID list). No I/O and no dependencies.

/// Minimum buffer length accepted by [`parse_identify_controller`].
///
/// The structure is 4096 bytes. The parser only reads offsets below 526, so
/// any buffer of at least 1024 bytes is decoded. Shorter buffers return `None`.
pub const IDENTIFY_CONTROLLER_MIN_LEN: usize = 1024;

/// Minimum buffer length accepted by [`parse_identify_namespace`].
///
/// The LBA format table is 64 entries of 4 bytes starting at offset 128, so
/// it ends at 384. Reading up to 384 bytes covers every format the table can
/// declare (nlbaf is clamped to 64 entries). Shorter buffers return `None`.
pub const IDENTIFY_NAMESPACE_MIN_LEN: usize = 384;

/// Maximum number of LBA formats reported by an Identify Namespace.
pub const MAX_LBA_FORMATS: usize = 64;

fn le_bytes<const N: usize>(d: &[u8], off: usize) -> [u8; N] {
    let mut a = [0u8; N];
    a.copy_from_slice(&d[off..off + N]);
    a
}

fn u16_at(d: &[u8], off: usize) -> u16 {
    u16::from_le_bytes(le_bytes::<2>(d, off))
}

fn u32_at(d: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(le_bytes::<4>(d, off))
}

fn u64_at(d: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(le_bytes::<8>(d, off))
}

fn u128_at(d: &[u8], off: usize) -> u128 {
    u128::from_le_bytes(le_bytes::<16>(d, off))
}

/// Test bit `n` (0 = least significant) of an unsigned value.
fn bit<T: Into<u64>>(v: T, n: u32) -> bool {
    (v.into() >> n) & 1 == 1
}

/// Decode a fixed-width ASCII string field: keep printable ASCII bytes
/// (0x20..=0x7E), drop NUL padding and other bytes, then trim spaces.
fn ascii_field(d: &[u8], start: usize, end: usize) -> String {
    let kept: Vec<u8> = d[start..end]
        .iter()
        .copied()
        .filter(|b| (0x20..=0x7E).contains(b))
        .collect();
    String::from_utf8_lossy(&kept).trim().to_string()
}

/// Identify Controller data (CNS 01h).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct IdentifyController {
    /// PCI Vendor ID (offset 0).
    pub vid: u16,
    /// PCI Subsystem Vendor ID (offset 2).
    pub ssvid: u16,
    /// Serial number, ASCII, bytes 4..24, trimmed.
    pub serial: String,
    /// Model number, ASCII, bytes 24..64, trimmed.
    pub model: String,
    /// Firmware revision, ASCII, bytes 64..72, trimmed.
    pub firmware: String,
    /// IEEE OUI identifier, raw bytes 73..76 in stored order.
    pub ieee_oui: [u8; 3],
    /// Controller ID (offset 78).
    pub cntlid: u16,
    /// NVMe version (offset 80).
    pub ver: u32,
    /// Controller attributes (offset 96).
    pub ctratt: u32,
    /// Optional admin command support (offset 256).
    pub oacs: u16,
    /// Abort command limit (offset 258).
    pub acl: u8,
    /// Asynchronous event request limit (offset 259).
    pub aerl: u8,
    /// Firmware updates (offset 260).
    pub frmw: u8,
    /// Log page attributes (offset 261).
    pub lpa: u8,
    /// Error log page entries (offset 262).
    pub elpe: u8,
    /// Number of power states, zero-based (offset 263). See [`IdentifyController::power_states`].
    pub npss: u8,
    /// Autonomous Power State Transition Attributes (offset 265). Bit 0: APST supported.
    pub apsta: u8,
    /// Warning composite temperature threshold (offset 266).
    pub wctemp: u16,
    /// Critical composite temperature threshold (offset 268).
    pub cctemp: u16,
    /// Host Memory Buffer preferred size (offset 272).
    pub hmpre: u32,
    /// Host Memory Buffer minimum size (offset 276).
    pub hmmin: u32,
    /// Total NVM capacity in bytes (offset 280).
    pub tnvmcap: u128,
    /// Sanitize capabilities (offset 328).
    pub sanicap: u32,
    /// Number of namespaces (offset 516).
    pub nn: u32,
    /// Optional NVM command support (offset 520).
    pub oncs: u16,
    /// Format NVM attributes (offset 524).
    pub fna: u8,
    /// Volatile write cache (offset 525).
    pub vwc: u8,
}

impl IdentifyController {
    /// Number of power states (NPSS is zero-based, so this is `npss + 1`).
    pub fn power_states(&self) -> u16 {
        u16::from(self.npss) + 1
    }

    /// OACS bit 0: Security Send and Security Receive supported (the TCG Level 0 read needs it).
    pub fn oacs_security(&self) -> bool {
        bit(self.oacs, 0)
    }

    /// OACS bit 1: Format NVM command supported.
    pub fn oacs_format_nvm(&self) -> bool {
        bit(self.oacs, 1)
    }

    /// OACS bit 3: Namespace Management and Attachment supported.
    pub fn oacs_ns_mgmt(&self) -> bool {
        bit(self.oacs, 3)
    }

    /// ONCS bit 2: Dataset Management (deallocate) supported.
    pub fn oncs_dsm(&self) -> bool {
        bit(self.oncs, 2)
    }

    /// ONCS bit 3: Write Zeroes supported.
    pub fn oncs_write_zeroes(&self) -> bool {
        bit(self.oncs, 3)
    }

    /// ONCS bit 4: Save and Select fields in Get/Set Features supported.
    pub fn supports_get_features_sel(&self) -> bool {
        bit(self.oncs, 4)
    }

    /// ONCS bit 7: Verify supported.
    pub fn oncs_verify(&self) -> bool {
        bit(self.oncs, 7)
    }

    /// SANICAP bit 0: Cryptographic Erase sanitize supported.
    pub fn sanicap_crypto(&self) -> bool {
        bit(self.sanicap, 0)
    }

    /// SANICAP bit 1: Block Erase sanitize supported.
    pub fn sanicap_block(&self) -> bool {
        bit(self.sanicap, 1)
    }

    /// SANICAP bit 2: Overwrite sanitize supported.
    pub fn sanicap_overwrite(&self) -> bool {
        bit(self.sanicap, 2)
    }

    /// FNA bit 0: Format applies to all namespaces.
    pub fn fna_format_all_ns(&self) -> bool {
        bit(self.fna, 0)
    }

    /// FNA bit 1: Secure Erase applies to all namespaces.
    pub fn fna_secure_erase_all_ns(&self) -> bool {
        bit(self.fna, 1)
    }

    /// FNA bit 2: Cryptographic Erase supported.
    pub fn fna_crypto_erase_supported(&self) -> bool {
        bit(self.fna, 2)
    }

    /// APSTA bit 0: Autonomous Power State Transitions (APST) supported.
    pub fn apst_supported(&self) -> bool {
        bit(self.apsta, 0)
    }

    /// Host Memory Buffer is supported when the preferred size is non-zero.
    pub fn hmb_supported(&self) -> bool {
        self.hmpre > 0
    }
}

/// Parse an Identify Controller structure (CNS 01h).
///
/// Returns `None` if `d` is shorter than [`IDENTIFY_CONTROLLER_MIN_LEN`].
pub fn parse_identify_controller(d: &[u8]) -> Option<IdentifyController> {
    if d.len() < IDENTIFY_CONTROLLER_MIN_LEN {
        return None;
    }
    Some(IdentifyController {
        vid: u16_at(d, 0),
        ssvid: u16_at(d, 2),
        serial: ascii_field(d, 4, 24),
        model: ascii_field(d, 24, 64),
        firmware: ascii_field(d, 64, 72),
        ieee_oui: le_bytes::<3>(d, 73),
        cntlid: u16_at(d, 78),
        ver: u32_at(d, 80),
        ctratt: u32_at(d, 96),
        oacs: u16_at(d, 256),
        acl: d[258],
        aerl: d[259],
        frmw: d[260],
        lpa: d[261],
        elpe: d[262],
        npss: d[263],
        apsta: d[265],
        wctemp: u16_at(d, 266),
        cctemp: u16_at(d, 268),
        hmpre: u32_at(d, 272),
        hmmin: u32_at(d, 276),
        tnvmcap: u128_at(d, 280),
        sanicap: u32_at(d, 328),
        nn: u32_at(d, 516),
        oncs: u16_at(d, 520),
        fna: d[524],
        vwc: d[525],
    })
}

/// One entry of the LBA Format table in Identify Namespace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LbaFormat {
    /// Metadata size in bytes per LBA (bits 0-15).
    pub ms: u16,
    /// LBA data size as a power of two; 0 means the format is unsupported (bits 16-23).
    pub lbads: u8,
    /// Relative performance (bits 24-25).
    pub rp: u8,
}

/// Value returned by a deallocated or unwritten logical block read (DLFEAT bits 0-2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum DeallocReadValue {
    /// 000b, or a reserved value. The read value is not reported.
    NotReported,
    /// 001b: reads return zeroes.
    Zeroes,
    /// 010b: reads return all ones.
    Ones,
}

/// Identify Namespace data (CNS 00h).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct IdentifyNamespace {
    /// Namespace size in logical blocks (offset 0).
    pub nsze: u64,
    /// Namespace capacity in logical blocks (offset 8).
    pub ncap: u64,
    /// Namespace utilization in logical blocks (offset 16).
    pub nuse: u64,
    /// Namespace features (offset 24).
    pub nsfeat: u8,
    /// Number of LBA formats, zero-based (offset 25).
    pub nlbaf: u8,
    /// Formatted LBA size (offset 26).
    pub flbas: u8,
    /// Deallocated or unwritten logical block error and read features (offset 33).
    pub dlfeat: u8,
    /// LBA format table, `min(nlbaf + 1, 64)` entries, starting at offset 128.
    pub lbaf: Vec<LbaFormat>,
}

impl IdentifyNamespace {
    /// Index of the currently formatted LBA format:
    /// FLBAS bits 0-3, plus FLBAS bits 5-6 as the upper bits (index bits 4-5).
    pub fn current_format_index(&self) -> u8 {
        (self.flbas & 0x0F) | (((self.flbas >> 5) & 0x03) << 4)
    }

    /// The currently formatted LBA format, or `None` if the index is out of the table.
    pub fn current_format(&self) -> Option<LbaFormat> {
        self.lbaf.get(usize::from(self.current_format_index())).copied()
    }

    /// Logical block size in bytes of the current format.
    ///
    /// Accepts only LBADS 9 through 16 (512 B to 65536 B). Returns `None` if
    /// the format is not in the table or its LBADS is outside that range.
    pub fn lba_bytes(&self) -> Option<u64> {
        let f = self.current_format()?;
        if !(9..=16).contains(&f.lbads) {
            return None;
        }
        Some(1u64 << u32::from(f.lbads))
    }

    /// DLFEAT bits 0-2: value read from a deallocated or unwritten block.
    /// Reserved encodings (011b-111b) map to [`DeallocReadValue::NotReported`].
    pub fn dealloc_read_value(&self) -> DeallocReadValue {
        match self.dlfeat & 0x07 {
            0b001 => DeallocReadValue::Zeroes,
            0b010 => DeallocReadValue::Ones,
            _ => DeallocReadValue::NotReported,
        }
    }

    /// DLFEAT bit 3: the controller supports the Deallocate bit in Write Zeroes.
    /// It does not say that reads return zeroes after Write Zeroes; see [`Self::dealloc_read_value`].
    pub fn dealloc_bit_in_write_zeroes(&self) -> bool {
        bit(self.dlfeat, 3)
    }

    /// DLFEAT bit 4: deallocated blocks read back with a guard CRC of the read value.
    pub fn dealloc_guard_crc(&self) -> bool {
        bit(self.dlfeat, 4)
    }

    /// NSFEAT bit 0: thin provisioning supported.
    pub fn nsfeat_thinp(&self) -> bool {
        bit(self.nsfeat, 0)
    }

    /// NSFEAT bit 2: Deallocated or Unwritten Logical Block error (DAE) reporting supported.
    pub fn nsfeat_deallocated_error(&self) -> bool {
        bit(self.nsfeat, 2)
    }
}

/// Parse an Identify Namespace structure (CNS 00h).
///
/// Returns `None` if `d` is shorter than [`IDENTIFY_NAMESPACE_MIN_LEN`].
pub fn parse_identify_namespace(d: &[u8]) -> Option<IdentifyNamespace> {
    if d.len() < IDENTIFY_NAMESPACE_MIN_LEN {
        return None;
    }
    let count = (usize::from(d[25]) + 1).min(MAX_LBA_FORMATS);
    let lbaf = (0..count)
        .map(|i| {
            let w = u32_at(d, 128 + 4 * i);
            LbaFormat {
                ms: (w & 0xFFFF) as u16,
                lbads: ((w >> 16) & 0xFF) as u8,
                rp: ((w >> 24) & 0x03) as u8,
            }
        })
        .collect();
    Some(IdentifyNamespace {
        nsze: u64_at(d, 0),
        ncap: u64_at(d, 8),
        nuse: u64_at(d, 16),
        nsfeat: d[24],
        nlbaf: d[25],
        flbas: d[26],
        dlfeat: d[33],
        lbaf,
    })
}

/// Parse an Active Namespace ID list (CNS 02h) into NSIDs.
///
/// Reads little-endian u32 values in order and stops at the first 0, which
/// terminates the list. A trailing partial word is ignored.
pub fn parse_active_ns_list(d: &[u8]) -> Vec<u32> {
    d.as_chunks::<4>().0.iter()
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .take_while(|&nsid| nsid != 0)
        .collect()
}

/// Pick the lowest non-zero NSID from a decoded Active Namespace ID list.
///
/// Scanning stops at the first 0, matching the list terminator. Returns
/// `None` if the list is empty or starts with 0.
pub fn pick_nsid(active_list: &[u32]) -> Option<u32> {
    active_list
        .iter()
        .copied()
        .take_while(|&nsid| nsid != 0)
        .min()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(d: &mut [u8], off: usize, bytes: &[u8]) {
        d[off..off + bytes.len()].copy_from_slice(bytes);
    }

    /// Write `s` at `off`, space-padded to `len` bytes.
    fn put_ascii(d: &mut [u8], off: usize, len: usize, s: &str) {
        let mut v = vec![b' '; len];
        v[..s.len()].copy_from_slice(s.as_bytes());
        put(d, off, &v);
    }

    fn controller_fixture() -> Vec<u8> {
        let mut d = vec![0u8; 4096];
        put(&mut d, 0, &0x1234u16.to_le_bytes());
        put(&mut d, 2, &0x5678u16.to_le_bytes());
        put_ascii(&mut d, 4, 20, "S4EVNX0T123456");
        put_ascii(&mut d, 24, 40, "Test SSD 1TB");
        // Firmware is NUL padded, not space padded.
        put(&mut d, 64, b"EXA7301Q");
        put(&mut d, 73, &[0xAC, 0xDE, 0x48]);
        put(&mut d, 78, &0x0002u16.to_le_bytes());
        put(&mut d, 80, &0x0001_0400u32.to_le_bytes());
        put(&mut d, 96, &0x0000_0002u32.to_le_bytes());
        // OACS bits 1, 2, 3 -> Format NVM and NS mgmt set.
        put(&mut d, 256, &0x000Eu16.to_le_bytes());
        d[258] = 3; // ACL
        d[259] = 7; // AERL
        d[260] = 0x12; // FRMW
        d[261] = 0x06; // LPA
        d[262] = 63; // ELPE
        d[263] = 4; // NPSS -> 5 power states
        d[265] = 0x01; // APSTA bit 0 -> APST supported
        put(&mut d, 266, &343u16.to_le_bytes());
        put(&mut d, 268, &363u16.to_le_bytes());
        put(&mut d, 272, &0x0000_1000u32.to_le_bytes());
        put(&mut d, 276, &0x0000_0800u32.to_le_bytes());
        put(&mut d, 280, &1_000_204_886_016u128.to_le_bytes());
        // SANICAP bits 0 and 2 -> crypto and overwrite, not block erase.
        put(&mut d, 328, &0x0000_0005u32.to_le_bytes());
        // ONCS bits 2, 3, 4, 7 -> DSM, Write Zeroes, SEL, Verify.
        put(&mut d, 516, &4u32.to_le_bytes());
        put(&mut d, 520, &0x009Cu16.to_le_bytes());
        // FNA bits 0 and 2 -> format all NS, crypto erase; not secure erase.
        d[524] = 0b0000_0101;
        d[525] = 0x01; // VWC
        d
    }

    #[test]
    fn controller_fields_decode() {
        let c = parse_identify_controller(&controller_fixture()).expect("parses");
        assert_eq!(c.vid, 0x1234);
        assert_eq!(c.ssvid, 0x5678);
        assert_eq!(c.serial, "S4EVNX0T123456");
        assert_eq!(c.model, "Test SSD 1TB");
        assert_eq!(c.firmware, "EXA7301Q");
        assert_eq!(c.ieee_oui, [0xAC, 0xDE, 0x48]);
        assert_eq!(c.cntlid, 2);
        assert_eq!(c.ver, 0x0001_0400);
        assert_eq!(c.ctratt, 2);
        assert_eq!(c.oacs, 0x000E);
        assert_eq!(c.acl, 3);
        assert_eq!(c.aerl, 7);
        assert_eq!(c.frmw, 0x12);
        assert_eq!(c.lpa, 0x06);
        assert_eq!(c.elpe, 63);
        assert_eq!(c.npss, 4);
        assert_eq!(c.power_states(), 5);
        assert_eq!(c.apsta, 0x01);
        assert_eq!(c.wctemp, 343);
        assert_eq!(c.cctemp, 363);
        assert_eq!(c.hmpre, 0x1000);
        assert_eq!(c.hmmin, 0x800);
        assert_eq!(c.tnvmcap, 1_000_204_886_016);
        assert_eq!(c.sanicap, 5);
        assert_eq!(c.nn, 4);
        assert_eq!(c.oncs, 0x009C);
        assert_eq!(c.fna, 0b101);
        assert_eq!(c.vwc, 1);
    }

    #[test]
    fn controller_helpers() {
        let c = parse_identify_controller(&controller_fixture()).expect("parses");
        assert!(c.oacs_format_nvm());
        assert!(c.oacs_ns_mgmt());
        assert!(c.oncs_dsm());
        assert!(c.oncs_write_zeroes());
        assert!(c.oncs_verify());
        assert!(c.supports_get_features_sel());
        assert!(c.sanicap_crypto());
        assert!(!c.sanicap_block());
        assert!(c.sanicap_overwrite());
        assert!(c.fna_format_all_ns());
        assert!(!c.fna_secure_erase_all_ns());
        assert!(c.fna_crypto_erase_supported());
        assert!(c.hmb_supported());
        assert!(c.apst_supported());
    }

    #[test]
    fn controller_helpers_clear_when_bits_unset() {
        let mut d = controller_fixture();
        put(&mut d, 256, &0u16.to_le_bytes());
        put(&mut d, 520, &0u16.to_le_bytes());
        put(&mut d, 272, &0u32.to_le_bytes());
        d[263] = 0;
        d[265] = 0;
        let c = parse_identify_controller(&d).expect("parses");
        assert!(!c.oacs_format_nvm());
        assert!(!c.oacs_ns_mgmt());
        assert!(!c.oncs_dsm());
        assert!(!c.oncs_write_zeroes());
        assert!(!c.oncs_verify());
        assert!(!c.supports_get_features_sel());
        assert!(!c.hmb_supported());
        assert!(!c.apst_supported());
        assert_eq!(c.power_states(), 1);
    }

    #[test]
    fn controller_short_buffer_is_none() {
        let d = controller_fixture();
        assert!(parse_identify_controller(&d[..IDENTIFY_CONTROLLER_MIN_LEN - 1]).is_none());
        assert!(parse_identify_controller(&d[..IDENTIFY_CONTROLLER_MIN_LEN]).is_some());
        assert!(parse_identify_controller(&[]).is_none());
    }

    // identity_op: each LBAF dword writes its RP (bits 24-25) and LBADS (bits 16-23) fields out in full, as the layout is tested.
    #[allow(clippy::identity_op)]
    fn namespace_fixture(nlbaf: u8, flbas: u8) -> Vec<u8> {
        let mut d = vec![0u8; 4096];
        put(&mut d, 0, &0x0000_0001_D1C1_1000u64.to_le_bytes());
        put(&mut d, 8, &0x0000_0001_D1C0_0000u64.to_le_bytes());
        put(&mut d, 16, &0x0000_0000_0123_4567u64.to_le_bytes());
        d[24] = 0b0000_0101; // NSFEAT: thin provisioning and DAE
        d[25] = nlbaf;
        d[26] = flbas;
        d[33] = 0x19; // DLFEAT: read zeroes, guard CRC, write zeroes bit
        // Format 0: 512 B LBA, 0 metadata, best performance.
        put(&mut d, 128, &((0u32 << 24) | (9u32 << 16)).to_le_bytes());
        // Format 1: 4096 B LBA with 8 B metadata.
        put(&mut d, 132, &((1u32 << 24) | (12u32 << 16) | 8u32).to_le_bytes());
        d
    }

    #[test]
    fn namespace_fields_decode() {
        let d = namespace_fixture(1, 0x01);
        let ns = parse_identify_namespace(&d).expect("parses");
        assert_eq!(ns.nsze, 0x0000_0001_D1C1_1000);
        assert_eq!(ns.ncap, 0x0000_0001_D1C0_0000);
        assert_eq!(ns.nuse, 0x0123_4567);
        assert_eq!(ns.nsfeat, 0b101);
        assert_eq!(ns.nlbaf, 1);
        assert_eq!(ns.flbas, 0x01);
        assert_eq!(ns.dlfeat, 0x19);
        assert_eq!(ns.lbaf.len(), 2);
        assert_eq!(
            ns.lbaf[0],
            LbaFormat { ms: 0, lbads: 9, rp: 0 }
        );
        assert_eq!(
            ns.lbaf[1],
            LbaFormat { ms: 8, lbads: 12, rp: 1 }
        );
    }

    #[test]
    fn namespace_current_format_and_lba_bytes() {
        let ns = parse_identify_namespace(&namespace_fixture(1, 0x01)).expect("parses");
        assert_eq!(ns.current_format_index(), 1);
        assert_eq!(ns.current_format(), Some(LbaFormat { ms: 8, lbads: 12, rp: 1 }));
        assert_eq!(ns.lba_bytes(), Some(4096));
    }

    #[test]
    #[allow(clippy::identity_op)] // the format dword keeps its NPDG byte (0) written out, as in the fixture above
    fn namespace_flbas_upper_bits_select_format() {
        // FLBAS 0100_0011b: low nibble 3, bits 5-6 = 10b -> index 3 | (2 << 4) = 35.
        let mut d = namespace_fixture(40, 0b0100_0011);
        put(&mut d, 128 + 4 * 35, &((0u32 << 24) | (12u32 << 16) | 0).to_le_bytes());
        let ns = parse_identify_namespace(&d).expect("parses");
        assert_eq!(ns.current_format_index(), 35);
        assert_eq!(ns.lbaf.len(), 41);
        assert_eq!(ns.lba_bytes(), Some(4096));

        // FLBAS bit 5 only: index 16, which is unsupported here (lbads 0).
        let mut d2 = namespace_fixture(40, 0b0010_0000);
        put(&mut d2, 128 + 4 * 16, &0u32.to_le_bytes());
        let ns2 = parse_identify_namespace(&d2).expect("parses");
        assert_eq!(ns2.current_format_index(), 16);
        assert_eq!(ns2.current_format(), Some(LbaFormat { ms: 0, lbads: 0, rp: 0 }));
        assert_eq!(ns2.lba_bytes(), None);
    }

    #[test]
    fn namespace_lbads_zero_is_unsupported() {
        let mut d = namespace_fixture(0, 0x00);
        put(&mut d, 128, &0u32.to_le_bytes());
        let ns = parse_identify_namespace(&d).expect("parses");
        assert_eq!(ns.lba_bytes(), None);
    }

    #[test]
    fn namespace_lbads_range_is_9_to_16() {
        let mut ns = parse_identify_namespace(&namespace_fixture(1, 0x00)).expect("parses");
        // Format 0 is LBADS 9 (512 B) in the fixture.
        assert_eq!(ns.lba_bytes(), Some(512));
        ns.lbaf[0].lbads = 8;
        assert_eq!(ns.lba_bytes(), None);
        ns.lbaf[0].lbads = 17;
        assert_eq!(ns.lba_bytes(), None);
        ns.lbaf[0].lbads = 16;
        assert_eq!(ns.lba_bytes(), Some(65536));
        ns.lbaf[0].lbads = 12;
        assert_eq!(ns.lba_bytes(), Some(4096));
    }

    #[test]
    fn namespace_format_index_out_of_table_is_none() {
        // Index 5 with only one format in the table.
        let ns = parse_identify_namespace(&namespace_fixture(0, 0x05)).expect("parses");
        assert_eq!(ns.current_format(), None);
        assert_eq!(ns.lba_bytes(), None);
    }

    #[test]
    fn namespace_nlbaf_is_clamped_to_64() {
        let d = namespace_fixture(0xFF, 0x00);
        let ns = parse_identify_namespace(&d).expect("parses");
        assert_eq!(ns.nlbaf, 0xFF);
        assert_eq!(ns.lbaf.len(), 64);
    }

    #[test]
    fn namespace_lba_rp_and_lbads_fields() {
        let mut d = namespace_fixture(0, 0x00);
        // MS 0x0102, LBADS 0x0C, RP 0b10.
        put(&mut d, 128, &(0x0102u32 | (12u32 << 16) | (2u32 << 24)).to_le_bytes());
        let ns = parse_identify_namespace(&d).expect("parses");
        assert_eq!(ns.lbaf[0], LbaFormat { ms: 0x0102, lbads: 12, rp: 2 });
    }

    #[test]
    fn namespace_dlfeat_and_nsfeat_helpers() {
        let mut ns = parse_identify_namespace(&namespace_fixture(0, 0)).expect("parses");
        // DLFEAT 0x19: bits 0-2 = 001b (zeroes), bit 3 and bit 4 set.
        assert_eq!(ns.dealloc_read_value(), DeallocReadValue::Zeroes);
        assert!(ns.dealloc_bit_in_write_zeroes());
        assert!(ns.dealloc_guard_crc());
        assert!(ns.nsfeat_thinp());
        assert!(ns.nsfeat_deallocated_error());

        ns.dlfeat = 0b0000_0010;
        assert_eq!(ns.dealloc_read_value(), DeallocReadValue::Ones);
        assert!(!ns.dealloc_bit_in_write_zeroes());
        assert!(!ns.dealloc_guard_crc());

        ns.dlfeat = 0;
        assert_eq!(ns.dealloc_read_value(), DeallocReadValue::NotReported);

        ns.dlfeat = 0b0000_0111; // reserved encoding
        assert_eq!(ns.dealloc_read_value(), DeallocReadValue::NotReported);

        ns.nsfeat = 0b0000_0010;
        assert!(!ns.nsfeat_thinp());
        assert!(!ns.nsfeat_deallocated_error());
    }

    #[test]
    fn namespace_short_buffer_is_none() {
        let d = namespace_fixture(0, 0);
        assert!(parse_identify_namespace(&d[..IDENTIFY_NAMESPACE_MIN_LEN - 1]).is_none());
        assert!(parse_identify_namespace(&d[..IDENTIFY_NAMESPACE_MIN_LEN]).is_some());
        assert!(parse_identify_namespace(&[]).is_none());
    }

    #[test]
    fn active_list_parse_stops_at_zero() {
        let mut d = vec![0u8; 4096];
        for (i, nsid) in [1u32, 2, 5, 0, 9].iter().enumerate() {
            put(&mut d, 4 * i, &nsid.to_le_bytes());
        }
        assert_eq!(parse_active_ns_list(&d), vec![1, 2, 5]);
    }

    #[test]
    fn active_list_parse_ignores_trailing_partial_word() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&7u32.to_le_bytes());
        bytes.extend_from_slice(&[0xFF, 0xFF]);
        assert_eq!(parse_active_ns_list(&bytes), vec![7]);
        assert!(parse_active_ns_list(&[]).is_empty());
        assert!(parse_active_ns_list(&[1, 0, 0]).is_empty());
    }

    #[test]
    fn pick_nsid_lowest_nonzero() {
        assert_eq!(pick_nsid(&[7, 3, 9]), Some(3));
        assert_eq!(pick_nsid(&[4, 0, 1]), Some(4));
        assert_eq!(pick_nsid(&[1]), Some(1));
        assert_eq!(pick_nsid(&[0, 7]), None);
        assert_eq!(pick_nsid(&[]), None);
    }

    #[test]
    fn active_list_round_trip_pick() {
        let mut d = vec![0u8; 4096];
        put(&mut d, 0, &2u32.to_le_bytes());
        put(&mut d, 4, &1u32.to_le_bytes());
        let list = parse_active_ns_list(&d);
        assert_eq!(list, vec![2, 1]);
        assert_eq!(pick_nsid(&list), Some(1));
    }
}

/// Property-based checks (proptest) for the Identify parsers: arbitrary pages never panic, and length gates hold.
#[cfg(test)]
mod fuzz_props {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1000))]

        #[test]
        fn identify_controller_is_some_exactly_from_the_minimum_length(d in proptest::collection::vec(any::<u8>(), 0..8192)) {
            prop_assert_eq!(parse_identify_controller(&d).is_some(), d.len() >= IDENTIFY_CONTROLLER_MIN_LEN);
        }

        #[test]
        fn identify_namespace_lba_table_is_bounded_by_the_format_count(d in proptest::collection::vec(any::<u8>(), 0..8192)) {
            match parse_identify_namespace(&d) {
                None => prop_assert!(d.len() < IDENTIFY_NAMESPACE_MIN_LEN),
                Some(ns) => {
                    prop_assert!(d.len() >= IDENTIFY_NAMESPACE_MIN_LEN);
                    prop_assert_eq!(ns.lbaf.len(), (usize::from(d[25]) + 1).min(MAX_LBA_FORMATS));
                }
            }
        }

        #[test]
        fn active_ns_list_stops_at_zero_and_never_exceeds_the_words(d in proptest::collection::vec(any::<u8>(), 0..4096)) {
            let ids = parse_active_ns_list(&d);
            prop_assert!(ids.len() * 4 <= d.len());
            prop_assert!(ids.iter().all(|&n| n != 0));
        }

        #[test]
        fn pick_nsid_is_the_minimum_nonzero_entry(list in proptest::collection::vec(any::<u32>(), 0..64)) {
            match pick_nsid(&list) {
                None => prop_assert!(list.first().is_none_or(|&x| x == 0)),
                Some(n) => {
                    prop_assert!(n != 0);
                    prop_assert!(list.iter().take_while(|&&x| x != 0).all(|&x| x >= n));
                }
            }
        }
    }
}
