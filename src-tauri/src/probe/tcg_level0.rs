//! TCG Storage Level 0 Discovery, read-only: the request fields, the decoders and the one sequence that decides which
//! reads to send. Pure: nothing here opens a device. The callers (`bench::probe_record`) pass in the reader, so the
//! bytes are tested on every OS.
//!
//! Only two Security Receive reads are ever sent, both read-only:
//! - protocol 00h (supported security protocol list), SP Specific 0000h;
//! - protocol 01h (Level 0 Discovery), SP Specific 0001h, sent only when 01h is in the list.
//!
//! No Security Send, no ComID session, no method call.
//!
//! Spec references (section numbers from memory of the published documents; not re-checked against the PDFs in
//! this change, so the lead should check them when the live reply is reviewed):
//! - TCG Storage Architecture Core Specification 2.01, Level 0 Discovery header (48 bytes: length, version, vendor
//!   bytes) and feature descriptors (code u16 BE, version in the high nibble of byte 2, length byte 3, data from byte 4).
//! - TCG Storage Opal SSC 2.02: feature codes, and the Locking feature (0002h) bits in its first data byte.
//! - SPC-4 SECURITY PROTOCOL IN (A2h): protocol list parameter data (length u16 BE at bytes 6-7, list from byte 8).
//! - NVMe Security Receive: CDW10 SECP in bits 31:24, SP Specific in bits 23:8; CDW11 allocation length.

/// SCSI SECURITY PROTOCOL IN opcode (SPC-4). StorNVMe translates it to NVMe Security Receive on Windows.
pub const SECURITY_PROTOCOL_IN: u8 = 0xA2;
/// Security Protocol 00h: the supported security protocol list.
pub const PROTO_LIST: u8 = 0x00;
/// Security Protocol 01h: TCG Level 0 Discovery.
pub const PROTO_L0: u8 = 0x01;
/// SP Specific value for Level 0 Discovery (the discovery ComID).
pub const SP_L0: u16 = 0x0001;
/// Allocation length asked for every Security Receive here.
pub const DISCOVERY_LEN: usize = 2048;
/// Length of the Level 0 Discovery parameter-data header.
const L0_HEADER_LEN: usize = 48;

/// One Level 0 feature descriptor. Unknown codes are kept with their raw data; none is guessed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Level0Feature {
    pub code: u16,
    /// Feature version, the high nibble of descriptor byte 2.
    pub version: u8,
    pub data: Vec<u8>,
}

/// Decoded Level 0 Discovery response.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Level0 {
    pub features: Vec<Level0Feature>,
}

/// What the Level 0 read established. `NotRead` carries why a read failed or was skipped; `NoTcg` means the drive
/// answered and does not offer protocol 01h (or says it has no Security Send/Receive at all).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TcgState {
    NotRead(String),
    NoTcg(String),
    Read(Level0),
}

/// Bits of the Locking feature (code 0x0002), first data byte (Opal SSC 2.02, Locking feature).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LockingState {
    pub supported: bool,
    pub enabled: bool,
    pub locked: bool,
    pub media_encryption: bool,
    pub mbr_enabled: bool,
    pub mbr_done: bool,
}

/// The 12-byte SECURITY PROTOCOL IN CDB (SPC-4): byte 0 opcode A2h, byte 1 security protocol, bytes 2-3 SP Specific
/// (big endian), byte 4 INC_512 (0 here: the allocation length counts bytes), bytes 6-9 allocation length (big endian),
/// byte 11 control.
pub fn security_in_cdb(protocol: u8, spsp: u16, alloc: u32) -> [u8; 12] {
    let mut c = [0u8; 12];
    c[0] = SECURITY_PROTOCOL_IN;
    c[1] = protocol;
    c[2..4].copy_from_slice(&spsp.to_be_bytes());
    c[6..10].copy_from_slice(&alloc.to_be_bytes());
    c
}

/// NVMe Security Receive CDW10 for the same read: SECP in bits 31:24, SP Specific in bits 23:8.
pub fn nvme_security_receive_cdw10(protocol: u8, spsp: u16) -> u32 {
    (u32::from(protocol) << 24) | (u32::from(spsp) << 8)
}

/// Supported security protocol list (protocol 00h). Header 8 bytes; the list length at bytes 6-7 (big endian) counts
/// the protocol IDs that follow from byte 8. A list running past the bytes returned is an error.
pub fn parse_protocol_list(d: &[u8]) -> Result<Vec<u8>, String> {
    if d.len() < 8 {
        return Err(format!("protocol list too short: {} bytes, header needs 8", d.len()));
    }
    let len = u16::from_be_bytes([d[6], d[7]]) as usize;
    if 8 + len > d.len() {
        return Err(format!("protocol list length {len} runs past the {} bytes returned", d.len()));
    }
    Ok(d[8..8 + len].to_vec())
}

/// Parse TCG Level 0 Discovery parameter data (response to Security Receive 01h, SP Specific 0001h).
///
/// Header: length u32 BE at 0 (bytes after this field), version at 4, 48 bytes in all. Feature descriptors follow:
/// code u16 BE, version in the high nibble of byte 2, length u8 at byte 3, then `length` data bytes.
/// A declared length longer than the bytes returned is an error (the reply is cut short, so features may be missing),
/// and so is a descriptor running past the declared end. Any input is panic-free.
pub fn parse_level0(d: &[u8]) -> Result<Level0, String> {
    if d.len() < L0_HEADER_LEN {
        return Err(format!("level 0 response too short: {} bytes, header needs {}", d.len(), L0_HEADER_LEN));
    }
    let declared = u32::from_be_bytes([d[0], d[1], d[2], d[3]]) as usize;
    let end = declared.saturating_add(4);
    if end < L0_HEADER_LEN {
        return Err(format!("level 0 length field {declared} leaves no room for the {L0_HEADER_LEN}-byte header"));
    }
    if end > d.len() {
        return Err(format!("level 0 response truncated: the header says {end} bytes, {} were returned", d.len()));
    }

    let mut features = Vec::new();
    let mut off = L0_HEADER_LEN;
    while off < end {
        if end - off < 4 {
            return Err(format!("truncated feature descriptor header at offset {off}"));
        }
        let code = u16::from_be_bytes([d[off], d[off + 1]]);
        let version = d[off + 2] >> 4;
        let len = d[off + 3] as usize;
        let start = off + 4;
        let stop = start + len;
        if stop > end {
            return Err(format!("feature 0x{code:04X} at offset {off} runs past the parameter data ({stop} > {end})"));
        }
        features.push(Level0Feature { code, version, data: d[start..stop].to_vec() });
        off = stop;
    }
    Ok(Level0 { features })
}

fn find_feature(l: &Level0, code: u16) -> Option<&Level0Feature> {
    l.features.iter().find(|f| f.code == code)
}

/// Locking feature (0x0002) decoded from its first data byte: bit 0 supported, bit 1 enabled, bit 2 locked,
/// bit 3 media encryption, bit 4 MBR enabled, bit 5 MBR done.
pub fn locking_state(l: &Level0) -> Option<LockingState> {
    let b = *find_feature(l, 0x0002)?.data.first()?;
    Some(LockingState {
        supported: b & 0x01 != 0,
        enabled: b & 0x02 != 0,
        locked: b & 0x04 != 0,
        media_encryption: b & 0x08 != 0,
        mbr_enabled: b & 0x10 != 0,
        mbr_done: b & 0x20 != 0,
    })
}

/// TPer feature (0x0001): returns `(sync, async)` support. Sync is bit 0 and Async bit 1 of the first data byte
/// (sedutil DtaStructures.h). Bit 6 is ComID Management and is not read here.
pub fn tper_sync_async(l: &Level0) -> Option<(bool, bool)> {
    let b = *find_feature(l, 0x0001)?.data.first()?;
    Some((b & 0x01 != 0, b & 0x02 != 0))
}

/// Block SID Authentication feature (0x0402) is present.
pub fn block_sid_supported(l: &Level0) -> bool {
    find_feature(l, 0x0402).is_some()
}

/// Short name of a security subsystem class feature, or None for any other code.
fn ssc_short(code: u16) -> Option<&'static str> {
    match code {
        0x0100 => Some("Enterprise"),
        0x0200 => Some("Opal 1"),
        0x0203 => Some("Opal 2"),
        0x0301 => Some("Opal Lite"),
        0x0302 => Some("Pyrite 1"),
        0x0303 => Some("Pyrite 2"),
        0x0304 => Some("Ruby"),
        0x0305 => Some("Key Per I/O"),
        _ => None,
    }
}

/// Short names of the security subsystem classes advertised, in feature order.
pub fn ssc_names(l: &Level0) -> Vec<&'static str> {
    l.features.iter().filter_map(|f| ssc_short(f.code)).collect()
}

/// The class to name in a verdict when a drive lists several: the most capable one (Opal 2 over Opal 1, and so on).
pub fn primary_ssc(l: &Level0) -> Option<&'static str> {
    let rank = |code: u16| match code {
        0x0203 => 9,
        0x0200 => 8,
        0x0301 => 7,
        0x0304 => 6,
        0x0100 => 5,
        0x0303 => 4,
        0x0302 => 3,
        0x0305 => 2,
        _ => 0,
    };
    l.features
        .iter()
        .filter(|f| rank(f.code) > 0)
        .max_by_key(|f| rank(f.code))
        .and_then(|f| ssc_short(f.code))
}

/// The Level 0 read, in the order the spec requires: the protocol list (00h) first, and protocol 01h only when the
/// list has it. `oacs_security` is OACS bit 0 from Identify Controller (None when Identify was not read). When it is
/// clear the controller has no Security Send/Receive and nothing is sent. `recv(protocol, sp_specific, len)` is the
/// one read-only Security Receive the caller provides.
pub fn read_level0(
    oacs_security: Option<bool>,
    recv: &mut dyn FnMut(u8, u16, usize) -> Result<Vec<u8>, String>,
) -> TcgState {
    if oacs_security == Some(false) {
        return TcgState::NoTcg("OACS bit 0 clear, so the controller has no Security Send/Receive".to_string());
    }
    let list = match recv(PROTO_LIST, 0, DISCOVERY_LEN).and_then(|d| parse_protocol_list(&d)) {
        Ok(l) => l,
        Err(e) => return TcgState::NotRead(format!("supported protocol list (00h): {e}")),
    };
    if !list.contains(&PROTO_L0) {
        return TcgState::NoTcg("protocol 01h not listed".to_string());
    }
    match recv(PROTO_L0, SP_L0, DISCOVERY_LEN).and_then(|d| parse_level0(&d)) {
        Ok(l) => TcgState::Read(l),
        Err(e) => TcgState::NotRead(format!("Level 0 Discovery (01h): {e}")),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::cell::RefCell;

    fn feat(code: u16, data: &[u8]) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(&code.to_be_bytes());
        v.push(0x10);
        v.push(data.len() as u8);
        v.extend_from_slice(data);
        v
    }

    fn build(feats: &[Vec<u8>]) -> Vec<u8> {
        let body: Vec<u8> = feats.concat();
        let total = (L0_HEADER_LEN - 4 + body.len()) as u32;
        let mut d = Vec::new();
        d.extend_from_slice(&total.to_be_bytes());
        d.extend_from_slice(&1u32.to_be_bytes());
        d.resize(L0_HEADER_LEN, 0);
        d.extend_from_slice(&body);
        d
    }

    fn l0(feats: &[Vec<u8>]) -> Level0 {
        parse_level0(&build(feats)).expect("fixture must parse")
    }

    /// Shaped like a real Opal 2 reply: TPer, Locking (supported, enabled, media encryption), Geometry, Opal SSC v2.
    /// Synthetic bytes laid out to the spec, not a captured reply.
    pub(crate) fn opal2() -> Vec<u8> {
        build(&[
            feat(0x0001, &[0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]),
            feat(0x0002, &[0x0B, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]),
            feat(0x0003, &[0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00]),
            feat(0x0203, &[0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00]),
        ])
    }

    /// Pyrite 2: TPer and Locking (supported only), and the Pyrite v2 class.
    fn pyrite2() -> Vec<u8> {
        build(&[
            feat(0x0001, &[0x01, 0x00, 0x00, 0x00]),
            feat(0x0002, &[0x01, 0x00, 0x00, 0x00]),
            feat(0x0303, &[0x10, 0x00, 0x00, 0x00]),
        ])
    }

    #[test]
    fn opal2_reply_decodes_features_in_order_with_versions() {
        let l = parse_level0(&opal2()).unwrap();
        let codes: Vec<u16> = l.features.iter().map(|f| f.code).collect();
        assert_eq!(codes, vec![0x0001, 0x0002, 0x0003, 0x0203]);
        assert!(l.features.iter().all(|f| f.version == 1));
        assert_eq!(ssc_names(&l), vec!["Opal 2"]);
        assert_eq!(primary_ssc(&l), Some("Opal 2"));
    }

    #[test]
    fn opal2_locking_bits_show_media_encryption_enabled_unlocked() {
        let s = locking_state(&parse_level0(&opal2()).unwrap()).unwrap();
        assert_eq!(
            s,
            LockingState { supported: true, enabled: true, locked: false, media_encryption: true, mbr_enabled: false, mbr_done: false }
        );
    }

    #[test]
    fn pyrite2_reply_names_pyrite_and_reports_no_media_encryption() {
        let l = parse_level0(&pyrite2()).unwrap();
        assert_eq!(ssc_names(&l), vec!["Pyrite 2"]);
        let s = locking_state(&l).unwrap();
        assert!(s.supported && !s.media_encryption && !s.enabled && !s.locked);
    }

    #[test]
    fn no_features_reply_is_valid_and_empty() {
        let l = parse_level0(&build(&[])).unwrap();
        assert!(l.features.is_empty());
        assert!(ssc_names(&l).is_empty());
        assert_eq!(primary_ssc(&l), None);
        assert_eq!(locking_state(&l), None);
    }

    #[test]
    fn several_classes_name_the_most_capable() {
        let l = l0(&[feat(0x0200, &[]), feat(0x0203, &[]), feat(0x0301, &[])]);
        assert_eq!(primary_ssc(&l), Some("Opal 2"));
        assert_eq!(ssc_names(&l), vec!["Opal 1", "Opal 2", "Opal Lite"]);
    }

    #[test]
    fn unknown_codes_are_kept_raw_and_not_named() {
        let l = l0(&[feat(0xBEEF, &[0xAA, 0xBB]), feat(0x0203, &[])]);
        assert_eq!(l.features[0], Level0Feature { code: 0xBEEF, version: 1, data: vec![0xAA, 0xBB] });
        assert_eq!(ssc_names(&l), vec!["Opal 2"]);
    }

    #[test]
    fn each_ssc_is_named_and_non_ssc_is_not() {
        let cases = [
            (0x0100, "Enterprise"),
            (0x0200, "Opal 1"),
            (0x0203, "Opal 2"),
            (0x0301, "Opal Lite"),
            (0x0302, "Pyrite 1"),
            (0x0303, "Pyrite 2"),
            (0x0304, "Ruby"),
            (0x0305, "Key Per I/O"),
        ];
        for (code, name) in cases {
            let l = l0(&[feat(0x0001, &[0]), feat(code, &[])]);
            assert_eq!(ssc_names(&l), vec![name], "code {code:#06x}");
        }
        assert!(ssc_names(&l0(&[feat(0x0402, &[])])).is_empty());
        assert!(block_sid_supported(&l0(&[feat(0x0402, &[])])));
    }

    #[test]
    fn locking_bits_each_decode() {
        for bit in 0..6usize {
            let l = l0(&[feat(0x0002, &[1u8 << bit])]);
            let s = locking_state(&l).unwrap();
            let fields = [s.supported, s.enabled, s.locked, s.media_encryption, s.mbr_enabled, s.mbr_done];
            for (i, f) in fields.iter().enumerate() {
                assert_eq!(*f, i == bit, "bit {bit} field index {i}");
            }
        }
        assert_eq!(locking_state(&l0(&[feat(0x0203, &[])])), None);
    }

    #[test]
    fn tper_sync_async_and_block_sid() {
        assert_eq!(tper_sync_async(&l0(&[feat(0x0001, &[0x01])])), Some((true, false)));
        assert_eq!(tper_sync_async(&l0(&[feat(0x0001, &[0x02])])), Some((false, true)));
        // Bit 6 is ComID Management, not Sync.
        assert_eq!(tper_sync_async(&l0(&[feat(0x0001, &[0x40])])), Some((false, false)));
        assert_eq!(tper_sync_async(&l0(&[])), None);
    }

    #[test]
    fn truncated_reply_is_an_error_never_a_panic() {
        let full = opal2();
        assert!(parse_level0(&full[..full.len() - 1]).is_err(), "cut inside the last descriptor");
        assert!(parse_level0(&full[..47]).is_err(), "header itself cut");
        assert!(parse_level0(&full[..40]).is_err());
        assert!(parse_level0(&[]).is_err());
    }

    #[test]
    fn lengths_pointing_past_the_buffer_are_errors() {
        // Header says 500 bytes of parameter data, but only the 48-byte header and a few features arrived.
        let mut long = opal2();
        long[0..4].copy_from_slice(&500u32.to_be_bytes());
        let e = parse_level0(&long).unwrap_err();
        assert!(e.contains("truncated"), "{e}");
        // A descriptor whose length byte runs past the declared end.
        let mut bad = build(&[feat(0x0203, &[1, 2])]);
        bad[L0_HEADER_LEN + 3] = 200;
        assert!(parse_level0(&bad).unwrap_err().contains("runs past"));
        // Declared length too small to hold the header.
        let mut small = opal2();
        small[0..4].copy_from_slice(&10u32.to_be_bytes());
        assert!(parse_level0(&small).is_err());
        // Declared end lands inside a descriptor header.
        let mut mid = build(&[feat(0x0203, &[])]);
        mid[0..4].copy_from_slice(&((L0_HEADER_LEN - 4 + 2) as u32).to_be_bytes());
        assert!(parse_level0(&mid).is_err());
    }

    #[test]
    fn every_prefix_and_byte_flip_is_panic_free() {
        let s = opal2();
        for n in 0..=s.len() {
            let r = parse_level0(&s[..n]);
            if n < L0_HEADER_LEN {
                assert!(r.is_err(), "prefix {n} must be an error");
            }
        }
        assert!(parse_level0(&s).is_ok());
        for i in 0..s.len() {
            for b in [0x00u8, 0x7F, 0xFF] {
                let mut m = s.clone();
                m[i] = b;
                let _ = parse_level0(&m);
            }
        }
    }

    #[test]
    fn security_in_cdb_bytes_for_level0_discovery() {
        assert_eq!(security_in_cdb(0x01, 0x0001, 2048), [0xA2, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00]);
        assert_eq!(security_in_cdb(0x00, 0x0000, 2048)[1], 0x00);
        assert_eq!(SECURITY_PROTOCOL_IN, 0xA2);
    }

    #[test]
    fn nvme_cdw10_carries_secp_and_sp_specific() {
        assert_eq!(nvme_security_receive_cdw10(0x01, 0x0001), 0x0100_0100);
        assert_eq!(nvme_security_receive_cdw10(0x00, 0x0000), 0);
        assert_eq!(nvme_security_receive_cdw10(0xEA, 0xFFFF), 0xEAFF_FF00);
    }

    #[test]
    fn protocol_list_decodes_and_rejects_short_input() {
        let mut d = vec![0u8; 8];
        d[6..8].copy_from_slice(&3u16.to_be_bytes());
        d.extend_from_slice(&[0x00, 0x01, 0xEC]);
        assert_eq!(parse_protocol_list(&d), Ok(vec![0x00, 0x01, 0xEC]));
        assert!(parse_protocol_list(&d[..7]).is_err());
        assert!(parse_protocol_list(&d[..9]).is_err(), "list of 3 with 1 byte returned");
    }

    #[test]
    fn read_level0_refuses_with_no_security_send_receive_without_sending() {
        let calls = RefCell::new(0);
        let s = read_level0(Some(false), &mut |_, _, _| {
            *calls.borrow_mut() += 1;
            Ok(vec![])
        });
        assert!(matches!(s, TcgState::NoTcg(ref w) if w.contains("OACS bit 0")), "{s:?}");
        assert_eq!(*calls.borrow(), 0);
    }

    #[test]
    fn read_level0_sends_01h_only_when_the_list_has_it() {
        let seen = RefCell::new(Vec::new());
        let list = {
            let mut d = vec![0u8; 8];
            d[6..8].copy_from_slice(&1u16.to_be_bytes());
            d.push(0x00); // only protocol 00h
            d
        };
        let s = read_level0(Some(true), &mut |p, sp, len| {
            seen.borrow_mut().push((p, sp, len));
            Ok(list.clone())
        });
        assert_eq!(s, TcgState::NoTcg("protocol 01h not listed".to_string()));
        assert_eq!(*seen.borrow(), vec![(0x00, 0x0000, 2048)]);
    }

    #[test]
    fn read_level0_full_sequence_reads_the_opal2_reply() {
        let seen = RefCell::new(Vec::new());
        let list = {
            let mut d = vec![0u8; 8];
            d[6..8].copy_from_slice(&2u16.to_be_bytes());
            d.extend_from_slice(&[0x00, 0x01]);
            d
        };
        let s = read_level0(None, &mut |p, sp, len| {
            seen.borrow_mut().push((p, sp, len));
            Ok(if p == 0x00 { list.clone() } else { opal2() })
        });
        assert!(matches!(s, TcgState::Read(ref l) if ssc_names(l) == vec!["Opal 2"]), "{s:?}");
        assert_eq!(*seen.borrow(), vec![(0x00, 0x0000, 2048), (0x01, 0x0001, 2048)]);
    }

    #[test]
    fn read_level0_failures_say_which_read_failed() {
        let s = read_level0(None, &mut |_, _, _| Err("CHECK CONDITION".to_string()));
        assert!(matches!(s, TcgState::NotRead(ref w) if w.contains("00h") && w.contains("CHECK CONDITION")), "{s:?}");

        let mut calls = 0;
        let s = read_level0(Some(true), &mut |p, _, _| {
            calls += 1;
            if p == 0x00 {
                let mut d = vec![0u8; 8];
                d[6..8].copy_from_slice(&1u16.to_be_bytes());
                d.push(0x01);
                Ok(d)
            } else {
                Ok(vec![0u8; 10]) // a 01h reply too short to hold the header
            }
        });
        assert!(matches!(s, TcgState::NotRead(ref w) if w.contains("01h")), "{s:?}");
        assert_eq!(calls, 2);
    }
}

/// Property-based checks (proptest) for the TCG security-protocol parsers: arbitrary replies never panic, and a
/// declared length the reply cannot hold is an error.
#[cfg(test)]
mod fuzz_props {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1000))]

        #[test]
        fn protocol_list_is_err_when_its_length_runs_past_the_reply(d in proptest::collection::vec(any::<u8>(), 0..4096)) {
            let r = parse_protocol_list(&d);
            if d.len() < 8 {
                prop_assert!(r.is_err());
            } else {
                let len = u16::from_be_bytes([d[6], d[7]]) as usize;
                if 8 + len > d.len() {
                    prop_assert!(r.is_err());
                } else {
                    prop_assert_eq!(r.unwrap().len(), len);
                }
            }
        }

        #[test]
        fn level0_discovery_never_panics_on_arbitrary_bytes(d in proptest::collection::vec(any::<u8>(), 0..4096)) {
            let _ = parse_level0(&d);
        }
    }
}
