//! NVMe Get Features (admin opcode 0Ah): request builders and result decoders.
//!
//! Read-only by construction: only four Feature IDs are accepted, and the only
//! command builder produces opcode 0Ah. There is no Set Features (opcode 09h)
//! builder anywhere in this module.
//!
//! Pure functions only. No I/O, no device access. Callers send a command only
//! after `gate` returns `Ok`, and gate inputs come from Identify Controller.
//!
//! Value decoders (`decode_power_mgmt`, `decode_vwc`, `decode_apst`,
//! `decode_hmb`) are for Current, Default and Saved results only. A Supported
//! (SEL 3h) result is a capability bitmap: decode it with `decode_supported_caps`.
//!
//! Windows: StorNVMe refused Get Features sent through
//! IOCTL_STORAGE_PROTOCOL_COMMAND. Send them through the
//! IOCTL_STORAGE_QUERY_PROPERTY protocol-specific path (NVMeDataTypeFeature).

/// NVMe admin opcode for Get Features.
const OPC_GET_FEATURES: u8 = 0x0A;

/// Feature identifiers permitted for Get Features.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeatureId {
    PowerMgmt = 0x02,
    VolatileWriteCache = 0x06,
    Apst = 0x0C,
    HostMemBuffer = 0x0D,
}

impl FeatureId {
    /// Size of the data buffer returned for this feature (0 = no data).
    pub fn data_len(self) -> usize {
        match self {
            FeatureId::PowerMgmt | FeatureId::VolatileWriteCache => 0,
            FeatureId::Apst => 256,
            FeatureId::HostMemBuffer => 4096,
        }
    }
}

/// CDW10 bits 10:8 "SEL" field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Select {
    Current = 0,
    Default = 1,
    Saved = 2,
    Supported = 3,
}

/// A Get Features command ready to be issued by the caller.
///
/// Fields are private. Only `build_get_features` constructs this type, so every
/// value of it carries opcode 0Ah. Read the fields through the getters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GetFeaturesCmd {
    /// Always 0x0A.
    opcode: u8,
    /// Always 0 (Get Features does not use a namespace).
    nsid: u32,
    /// Feature identifier in bits 7:0, SEL in bits 10:8.
    cdw10: u32,
    /// Expected data buffer length in bytes (0 when no data is returned).
    data_len: usize,
}

impl GetFeaturesCmd {
    /// Admin opcode. Always 0x0A.
    pub fn opcode(&self) -> u8 {
        self.opcode
    }

    /// Namespace ID. Always 0.
    pub fn nsid(&self) -> u32 {
        self.nsid
    }

    /// CDW10: Feature identifier in bits 7:0, SEL in bits 10:8.
    pub fn cdw10(&self) -> u32 {
        self.cdw10
    }

    /// Expected data buffer length in bytes (0 when no data is returned).
    pub fn data_len(&self) -> usize {
        self.data_len
    }
}

/// Build a Get Features command. Read-only; the opcode is always 0x0A.
pub fn build_get_features(fid: FeatureId, sel: Select) -> GetFeaturesCmd {
    GetFeaturesCmd {
        opcode: OPC_GET_FEATURES,
        nsid: 0,
        cdw10: (fid as u32) | ((sel as u32) << 8),
        data_len: fid.data_len(),
    }
}

/// Decide whether a feature may be queried, from Identify Controller values.
///
/// Saved and Supported selects need ONCS bit 4 (Save and Select fields in
/// Get/Set Features). Without it the query is refused for every feature.
pub fn gate(
    fid: FeatureId,
    sel: Select,
    oncs: u16,
    vwc: u8,
    hmpre: u32,
    apsta: u8,
) -> Result<(), &'static str> {
    if matches!(sel, Select::Saved | Select::Supported) && (oncs & (1 << 4)) == 0 {
        return Err("Saved/Supported select not supported (Identify ONCS bit4 clear)");
    }
    match fid {
        FeatureId::PowerMgmt => Ok(()),
        FeatureId::VolatileWriteCache => {
            if vwc & 0x01 != 0 {
                Ok(())
            } else {
                Err("volatile write cache not present (Identify VWC bit0 clear)")
            }
        }
        FeatureId::HostMemBuffer => {
            if hmpre > 0 {
                Ok(())
            } else {
                Err("host memory buffer not supported (Identify HMPRE is 0)")
            }
        }
        FeatureId::Apst => {
            if apsta & 0x01 != 0 {
                Ok(())
            } else {
                Err("APST not supported (Identify APSTA bit0 clear)")
            }
        }
    }
}

/// Supported Capabilities (SEL 3h) Dword0 of a Feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SupportedCaps {
    /// Bit 0: the feature can be saved.
    pub saveable: bool,
    /// Bit 1: the feature is namespace specific.
    pub ns_specific: bool,
    /// Bit 2: the feature can be changed with Set Features.
    pub changeable: bool,
}

/// Decode a Supported (SEL 3h) capabilities Dword0.
///
/// Use this for Supported results. The value decoders below are for Current,
/// Default and Saved results only; do not pass them a Supported dword.
pub fn decode_supported_caps(dw0: u32) -> SupportedCaps {
    SupportedCaps {
        saveable: dw0 & 0x01 != 0,
        ns_specific: dw0 & 0x02 != 0,
        changeable: dw0 & 0x04 != 0,
    }
}

/// Power Management (FID 02h) completion Dword0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PowerMgmt {
    /// Power State, bits 4:0.
    pub ps: u8,
    /// Workload Hint, bits 7:5.
    pub wh: u8,
}

/// Decode Power Management completion Dword0.
pub fn decode_power_mgmt(dw0: u32) -> PowerMgmt {
    PowerMgmt {
        ps: (dw0 & 0x1F) as u8,
        wh: ((dw0 >> 5) & 0x07) as u8,
    }
}

/// Decode Volatile Write Cache (FID 06h) completion Dword0: bit 0 = enabled.
pub fn decode_vwc(dw0: u32) -> bool {
    dw0 & 0x01 != 0
}

/// One APST entry (32 per table).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ApstEntry {
    /// Idle Transition Power State, bits 7:3 of the entry.
    pub itps: u8,
    /// Idle Time Prior to Transition in milliseconds, bits 31:8 of the entry.
    pub itpt_ms: u32,
}

/// APST (FID 0Ch) decoded result.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Apst {
    /// Dword0 bit 0.
    pub enabled: bool,
    /// Exactly 32 entries, read from the first 256 bytes of the buffer.
    pub entries: Vec<ApstEntry>,
}

/// Decode APST. `data` is the 256-byte buffer of 32 little-endian u64 entries.
/// Returns None if `data` is shorter than 256 bytes. Extra bytes are ignored.
pub fn decode_apst(dw0: u32, data: &[u8]) -> Option<Apst> {
    if data.len() < 256 {
        return None;
    }
    let entries = data[..256]
        .as_chunks::<8>().0.iter()
        .map(|c| {
            let mut b = [0u8; 8];
            b.copy_from_slice(c);
            let e = u64::from_le_bytes(b);
            ApstEntry {
                itps: ((e >> 3) & 0x1F) as u8,
                itpt_ms: ((e >> 8) & 0x00FF_FFFF) as u32,
            }
        })
        .collect();
    Some(Apst {
        enabled: dw0 & 0x01 != 0,
        entries,
    })
}

/// Host Memory Buffer (FID 0Dh) decoded result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Hmb {
    /// Dword0 bit 0: EHM (enable host memory).
    pub enabled: bool,
    /// Dword0 bit 1: MR (memory return).
    pub mr: bool,
    /// HSIZE, in memory page units, as reported.
    pub hsize_pages: u32,
    /// Host Memory Descriptor List base address: HMDLUA:HMDLAL, as reported.
    pub desc_list_addr: u64,
    /// HMDLEC: number of entries in the descriptor list.
    pub desc_count: u32,
}

/// Decode Host Memory Buffer. `data` is the 4096-byte buffer; only the first
/// 16 bytes are used. Returns None if `data` is shorter than 16 bytes.
pub fn decode_hmb(dw0: u32, data: &[u8]) -> Option<Hmb> {
    if data.len() < 16 {
        return None;
    }
    let word = |o: usize| u32::from_le_bytes([data[o], data[o + 1], data[o + 2], data[o + 3]]);
    let hsize = word(0);
    let hmdlal = word(4);
    let hmdlua = word(8);
    let hmdlec = word(12);
    Some(Hmb {
        enabled: dw0 & 0x01 != 0,
        mr: dw0 & 0x02 != 0,
        hsize_pages: hsize,
        desc_list_addr: ((hmdlua as u64) << 32) | (hmdlal as u64),
        desc_count: hmdlec,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_FIDS: [FeatureId; 4] = [
        FeatureId::PowerMgmt,
        FeatureId::VolatileWriteCache,
        FeatureId::Apst,
        FeatureId::HostMemBuffer,
    ];
    const ALL_SELS: [Select; 4] = [
        Select::Current,
        Select::Default,
        Select::Saved,
        Select::Supported,
    ];

    #[test]
    fn feature_ids_have_spec_values() {
        assert_eq!(FeatureId::PowerMgmt as u8, 0x02);
        assert_eq!(FeatureId::VolatileWriteCache as u8, 0x06);
        assert_eq!(FeatureId::Apst as u8, 0x0C);
        assert_eq!(FeatureId::HostMemBuffer as u8, 0x0D);
    }

    #[test]
    fn data_len_per_feature() {
        assert_eq!(FeatureId::PowerMgmt.data_len(), 0);
        assert_eq!(FeatureId::VolatileWriteCache.data_len(), 0);
        assert_eq!(FeatureId::Apst.data_len(), 256);
        assert_eq!(FeatureId::HostMemBuffer.data_len(), 4096);
    }

    #[test]
    fn opcode_is_always_get_features_never_set() {
        for fid in ALL_FIDS {
            for sel in ALL_SELS {
                let cmd = build_get_features(fid, sel);
                assert_eq!(cmd.opcode(), 0x0A, "fid {:?} sel {:?}", fid, sel);
                assert_ne!(cmd.opcode(), 0x09, "Set Features must never be built");
                assert_eq!(cmd.nsid(), 0);
                assert_eq!(cmd.data_len(), fid.data_len());
            }
        }
    }

    #[test]
    fn cdw10_packs_fid_and_sel() {
        let cmd = build_get_features(FeatureId::Apst, Select::Saved);
        assert_eq!(cmd.cdw10(), 0x0C | (2 << 8));
        assert_eq!(cmd.cdw10() & 0xFF, 0x0C);
        assert_eq!((cmd.cdw10() >> 8) & 0x7, 2);

        let cmd = build_get_features(FeatureId::HostMemBuffer, Select::Supported);
        assert_eq!(cmd.cdw10(), 0x0D | (3 << 8));

        let cmd = build_get_features(FeatureId::PowerMgmt, Select::Current);
        assert_eq!(cmd.cdw10(), 0x02);
    }

    #[test]
    fn gate_power_mgmt_always_ok() {
        assert_eq!(gate(FeatureId::PowerMgmt, Select::Current, 0, 0, 0, 0), Ok(()));
        assert_eq!(
            gate(FeatureId::PowerMgmt, Select::Default, 0xFFFF, 0xFF, 0xFFFF_FFFF, 0xFF),
            Ok(())
        );
    }

    #[test]
    fn gate_vwc_needs_bit0() {
        assert!(gate(FeatureId::VolatileWriteCache, Select::Current, 0, 0, 0, 0).is_err());
        assert!(gate(FeatureId::VolatileWriteCache, Select::Current, 0, 0b10, 0, 0).is_err());
        assert_eq!(gate(FeatureId::VolatileWriteCache, Select::Current, 0, 0x01, 0, 0), Ok(()));
        assert_eq!(gate(FeatureId::VolatileWriteCache, Select::Current, 0, 0x07, 0, 0), Ok(()));
    }

    #[test]
    fn gate_hmb_needs_hmpre_nonzero() {
        assert!(gate(FeatureId::HostMemBuffer, Select::Current, 0, 0, 0, 0).is_err());
        assert_eq!(gate(FeatureId::HostMemBuffer, Select::Current, 0, 0, 1, 0), Ok(()));
        assert_eq!(gate(FeatureId::HostMemBuffer, Select::Current, 0, 0, 0x1000, 0), Ok(()));
    }

    #[test]
    fn gate_apst_needs_apsta_bit0() {
        assert!(gate(FeatureId::Apst, Select::Current, 0, 0, 0, 0).is_err());
        assert!(gate(FeatureId::Apst, Select::Current, 0, 0, 0, 0b10).is_err());
        assert_eq!(gate(FeatureId::Apst, Select::Current, 0, 0, 0, 0x01), Ok(()));
    }

    #[test]
    fn gate_saved_and_supported_need_oncs_bit4() {
        // Current and Default never need ONCS bit 4.
        assert_eq!(gate(FeatureId::Apst, Select::Current, 0, 0, 0, 1), Ok(()));
        assert_eq!(gate(FeatureId::Apst, Select::Default, 0, 0, 0, 1), Ok(()));

        // Saved and Supported are refused without ONCS bit 4, for every feature.
        for sel in [Select::Saved, Select::Supported] {
            assert!(gate(FeatureId::PowerMgmt, sel, 0, 0, 0, 0).is_err());
            assert!(gate(FeatureId::Apst, sel, 0x0000, 0, 0, 1).is_err());
            assert!(gate(FeatureId::Apst, sel, 0xFFEF, 0, 0, 1).is_err());

            // With bit 4 set, the normal per-feature rules apply.
            assert_eq!(gate(FeatureId::Apst, sel, 0x0010, 0, 0, 1), Ok(()));
            assert!(gate(FeatureId::Apst, sel, 0x0010, 0, 0, 0).is_err());
        }
    }

    #[test]
    fn supported_caps_bits() {
        let none = SupportedCaps {
            saveable: false,
            ns_specific: false,
            changeable: false,
        };
        assert_eq!(decode_supported_caps(0), none);
        assert_eq!(
            decode_supported_caps(0b001),
            SupportedCaps { saveable: true, ..none }
        );
        assert_eq!(
            decode_supported_caps(0b010),
            SupportedCaps { ns_specific: true, ..none }
        );
        assert_eq!(
            decode_supported_caps(0b100),
            SupportedCaps { changeable: true, ..none }
        );
        assert_eq!(
            decode_supported_caps(0xFFFF_FFFF),
            SupportedCaps {
                saveable: true,
                ns_specific: true,
                changeable: true,
            }
        );
        // Bits above 2 are not capability bits and are ignored.
        assert_eq!(decode_supported_caps(0xFFFF_FFF8), none);
    }

    #[test]
    fn power_mgmt_fields() {
        let p = decode_power_mgmt(0);
        assert_eq!(p, PowerMgmt { ps: 0, wh: 0 });

        // PS = 0x1F (bits 4:0), WH = 0b101 (bits 7:5); higher bits ignored.
        let p = decode_power_mgmt(0xFFFF_FFFF);
        assert_eq!(p, PowerMgmt { ps: 0x1F, wh: 0x07 });

        let dw0 = 0x03 | (0x02 << 5) | 0xFFFF_FF00;
        let p = decode_power_mgmt(dw0);
        assert_eq!(p.ps, 3);
        assert_eq!(p.wh, 2);
    }

    #[test]
    fn vwc_bit0() {
        assert!(!decode_vwc(0));
        assert!(decode_vwc(1));
        assert!(!decode_vwc(0b10));
        assert!(decode_vwc(0xFFFF_FFFF));
    }

    fn apst_fixture(entries: &[u64; 32]) -> Vec<u8> {
        let mut buf = Vec::with_capacity(256);
        for e in entries {
            buf.extend_from_slice(&e.to_le_bytes());
        }
        buf
    }

    #[test]
    fn apst_decodes_32_entries() {
        let mut raw = [0u64; 32];
        // ITPS = 5 (bits 7:3), ITPT = 1234 ms (bits 31:8).
        raw[0] = (5u64 << 3) | (1234u64 << 8);
        // ITPS = 31 (max 5-bit), ITPT = 0xFFFFFF (max 24-bit).
        raw[31] = (31u64 << 3) | (0xFF_FFFFu64 << 8);
        // Bits 2:0 are not part of ITPS and must be ignored.
        raw[1] = 0b111 | (7u64 << 3) | (9u64 << 8);
        let buf = apst_fixture(&raw);

        let a = decode_apst(0x01, &buf).expect("256 bytes decode");
        assert!(a.enabled);
        assert_eq!(a.entries.len(), 32);
        assert_eq!(a.entries[0], ApstEntry { itps: 5, itpt_ms: 1234 });
        assert_eq!(a.entries[1], ApstEntry { itps: 7, itpt_ms: 9 });
        assert_eq!(a.entries[31], ApstEntry { itps: 31, itpt_ms: 0xFF_FFFF });
        assert_eq!(a.entries[2], ApstEntry { itps: 0, itpt_ms: 0 });
    }

    #[test]
    fn apst_enabled_flag_from_dw0_bit0() {
        let buf = apst_fixture(&[0u64; 32]);
        assert!(!decode_apst(0, &buf).unwrap().enabled);
        assert!(!decode_apst(0b10, &buf).unwrap().enabled);
        assert!(decode_apst(1, &buf).unwrap().enabled);
    }

    #[test]
    fn apst_short_buffer_is_none() {
        let buf = vec![0u8; 255];
        assert!(decode_apst(1, &buf).is_none());
        assert!(decode_apst(1, &[]).is_none());
    }

    #[test]
    fn apst_extra_bytes_ignored() {
        let buf = vec![0u8; 512];
        let a = decode_apst(0, &buf).unwrap();
        assert_eq!(a.entries.len(), 32);
    }

    fn hmb_fixture(hsize: u32, lal: u32, lua: u32, count: u32) -> Vec<u8> {
        let mut buf = vec![0u8; 4096];
        buf[0..4].copy_from_slice(&hsize.to_le_bytes());
        buf[4..8].copy_from_slice(&lal.to_le_bytes());
        buf[8..12].copy_from_slice(&lua.to_le_bytes());
        buf[12..16].copy_from_slice(&count.to_le_bytes());
        buf
    }

    #[test]
    fn hmb_decodes_fields_and_flags() {
        let buf = hmb_fixture(0x0000_0800, 0x1234_5000, 0x0000_0001, 4);
        let h = decode_hmb(0b11, &buf).expect("4096 bytes decode");
        assert!(h.enabled);
        assert!(h.mr);
        assert_eq!(h.hsize_pages, 0x800);
        assert_eq!(h.desc_list_addr, 0x0000_0001_1234_5000);
        assert_eq!(h.desc_count, 4);
    }

    #[test]
    fn hmb_flags_are_independent() {
        let buf = hmb_fixture(0, 0, 0, 0);
        let h = decode_hmb(0b01, &buf).unwrap();
        assert!(h.enabled);
        assert!(!h.mr);
        let h = decode_hmb(0b10, &buf).unwrap();
        assert!(!h.enabled);
        assert!(h.mr);
        let h = decode_hmb(0, &buf).unwrap();
        assert!(!h.enabled);
        assert!(!h.mr);
    }

    #[test]
    fn hmb_address_uses_full_64_bits() {
        let buf = hmb_fixture(1, 0xFFFF_F000, 0xFFFF_FFFF, 1);
        let h = decode_hmb(1, &buf).unwrap();
        assert_eq!(h.desc_list_addr, 0xFFFF_FFFF_FFFF_F000);
    }

    #[test]
    fn hmb_short_buffer_is_none() {
        assert!(decode_hmb(1, &[0u8; 15]).is_none());
        assert!(decode_hmb(1, &[]).is_none());
        assert!(decode_hmb(1, &[0u8; 16]).is_some());
    }

    /// Fixed completion dword 0 values, one per feature, against the bit layouts the decoders above use.
    #[test]
    fn completion_dword0_fixed_values_per_feature() {
        // Power Management: PS = 0x05 (bits 4:0), WH = 0b010 (bits 7:5).
        assert_eq!(decode_power_mgmt(0x45), PowerMgmt { ps: 5, wh: 2 });
        // APST: enable is bit 0 of dword 0.
        let buf = apst_fixture(&[0u64; 32]);
        assert!(decode_apst(0x0000_0001, &buf).unwrap().enabled);
        assert!(!decode_apst(0x0000_0002, &buf).unwrap().enabled);
        // Host Memory Buffer: EHM is bit 0, MR is bit 1.
        let hmb = hmb_fixture(0x100, 0x2000, 0, 2);
        let h = decode_hmb(0x0000_0002, &hmb).unwrap();
        assert!(!h.enabled && h.mr);
        assert_eq!((h.hsize_pages, h.desc_list_addr, h.desc_count), (0x100, 0x2000, 2));
    }
}
