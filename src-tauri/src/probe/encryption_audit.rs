//! READ-ONLY encryption state audit decoders.
//!
//! Pure parsers over data the caller already obtained: TCG Level 0 Discovery
//! bytes, `manage-bde -status` text, LUKS header bytes and dm uuid strings.
//! Nothing here builds a TCG Send, issues a method call or touches a device.

use super::tcg_level0::{locking_state, primary_ssc, TcgState};

/// BitLocker state parsed from English `manage-bde -status` output.
#[derive(Debug, Clone, PartialEq)]
pub struct BitLockerState {
    pub conversion: String,
    pub percent: f32,
    pub method: String,
    pub protection_on: bool,
    pub locked: bool,
    /// Encryption method names contain "Hardware Encryption" (eDrive).
    pub hardware_encryption: bool,
}

/// Parse `manage-bde -status X:` text. Returns None unless both the
/// "Conversion Status" and "Percentage Encrypted" lines parse.
pub fn parse_bitlocker_status(text: &str) -> Option<BitLockerState> {
    let mut conversion = None;
    let mut percent = None;
    let mut method = String::new();
    let mut protection_on = false;
    let mut locked = false;
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            "Conversion Status" => conversion = Some(value.to_string()),
            "Percentage Encrypted" => {
                percent = value
                    .trim_end_matches('%')
                    .trim()
                    .parse::<f32>()
                    .ok()
                    .filter(|p| p.is_finite())
            }
            "Encryption Method" => method = value.to_string(),
            "Protection Status" => protection_on = value.eq_ignore_ascii_case("Protection On"),
            "Lock Status" => locked = value.eq_ignore_ascii_case("Locked"),
            _ => {}
        }
    }
    let hardware_encryption = method.to_ascii_lowercase().contains("hardware encryption");
    Some(BitLockerState {
        conversion: conversion?,
        percent: percent?,
        method,
        protection_on,
        locked,
        hardware_encryption,
    })
}

/// LUKS1 magic "LUKS\xba\xbe" or LUKS2 primary/secondary magic at offset 0.
/// Returns the version (1 or 2) read as u16 BE at offset 6. The "SKUL"
/// secondary header only counts as version 2.
pub fn is_luks_header(first512: &[u8]) -> Option<u16> {
    if first512.len() < 8 {
        return None;
    }
    let magic = &first512[0..6];
    let version = u16::from_be_bytes([first512[6], first512[7]]);
    if magic == b"LUKS\xba\xbe" {
        return match version {
            1 | 2 => Some(version),
            _ => None,
        };
    }
    if magic == b"SKUL\xba\xbe" && version == 2 {
        return Some(2);
    }
    None
}

/// Device-mapper uuid of a dm-crypt mapping starts with "CRYPT-".
pub fn dm_uuid_is_crypt(uuid: &str) -> bool {
    uuid.starts_with("CRYPT-")
}

/// Encryption verdict. Only used to warn or refuse benchmarking; never
/// changes a drive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    NotEncrypted,
    SoftwareEncrypted(String),
    HardwareEncrypted(String),
    Locked(String),
    Unknown(String),
}

impl Verdict {
    /// Explanation text, None for NotEncrypted.
    pub fn detail(&self) -> Option<&str> {
        match self {
            Verdict::NotEncrypted => None,
            Verdict::SoftwareEncrypted(s)
            | Verdict::HardwareEncrypted(s)
            | Verdict::Locked(s)
            | Verdict::Unknown(s) => Some(s),
        }
    }
}

/// Encryption verdict from the sources read. Locked wins over everything. A self-encrypting drive (its Locking feature
/// reports media encryption) is named with its class and its locking state. BitLocker and LUKS keep their order after
/// that. `tcg` is what the Level 0 read decided. NotEncrypted needs a Level 0 read that names no self-encrypting class
/// and BitLocker at 0%; `NotRead` and `NoTcg` never give NotEncrypted.
pub fn verdict_with_tcg(bitlocker: Option<&BitLockerState>, luks: Option<u16>, tcg: &TcgState) -> Verdict {
    let l0 = match tcg {
        TcgState::Read(l) => Some(l),
        _ => None,
    };
    let locking = l0.and_then(locking_state);
    let ssc = l0.and_then(primary_ssc);
    let drive = match ssc {
        Some(s) => format!("drive ({s})"),
        None => "drive".to_string(),
    };

    if let Some(l) = locking {
        if l.locked {
            return Verdict::Locked(format!("{drive} reports its Locking feature Locked"));
        }
    }
    if let Some(b) = bitlocker {
        if b.locked {
            return Verdict::Locked("BitLocker reports the volume locked".to_string());
        }
    }

    if let Some(l) = locking {
        if l.media_encryption {
            let state = if l.enabled { "locking enabled, unlocked" } else { "locking not enabled" };
            return Verdict::HardwareEncrypted(match ssc {
                Some(s) => format!("self-encrypting ({s}), {state}"),
                None => format!("self-encrypting drive, {state}"),
            });
        }
    }
    if let Some(b) = bitlocker {
        if b.percent > 0.0 && b.hardware_encryption {
            return Verdict::HardwareEncrypted(format!("BitLocker hardware encryption, method {}", b.method));
        }
        if b.percent > 0.0 {
            return Verdict::SoftwareEncrypted(format!("BitLocker, method {}", b.method));
        }
    }
    if let Some(v) = luks {
        return Verdict::SoftwareEncrypted(format!("LUKS{v} dm-crypt container"));
    }

    match tcg {
        TcgState::NotRead(why) => Verdict::Unknown(format!("drive self-encryption (TCG Level 0) not read: {why}")),
        TcgState::NoTcg(why) => Verdict::Unknown(format!("no TCG support ({why}); no BitLocker or LUKS found")),
        // Level 0 was read and reports no media encryption (a Pyrite drive, or a class without it): the drive itself does
        // not encrypt, so the volume's BitLocker state decides.
        TcgState::Read(_) => {
            let what = match ssc {
                Some(s) => format!("TCG {s} with no media encryption reported"),
                None => "TCG Level 0 read: no security subsystem class listed".to_string(),
            };
            match bitlocker {
                Some(b) if b.percent == 0.0 => Verdict::NotEncrypted,
                Some(_) => Verdict::Unknown(format!("{what}; BitLocker state unclear")),
                None => Verdict::Unknown(format!("{what}; volume encryption not read")),
            }
        }
    }
}

/// The verdict as one line for a run record and the manifest: the kind, then the detail text.
pub fn verdict_label(v: &Verdict) -> String {
    match v {
        Verdict::NotEncrypted => "not encrypted".to_string(),
        Verdict::SoftwareEncrypted(s) => format!("software encryption: {s}"),
        Verdict::HardwareEncrypted(s) => format!("hardware encryption: {s}"),
        Verdict::Locked(s) => format!("locked: {s}"),
        Verdict::Unknown(s) => format!("unknown: {s}"),
    }
}

/// Linux: the dm-crypt holders of a block device, read from sysfs only (`block/<dev>/holders/*/dm/uuid` and the same
/// under each partition `block/<dev>/<dev>p*`). LUKS1/LUKS2 mappings name their version in the uuid; any other
/// CRYPT- mapping is plain dm-crypt. Reads text files only: no device is opened and no header is read.
pub fn linux_crypt_verdict(root: &std::path::Path, block: &str, tcg: &TcgState) -> Verdict {
    let mut luks: Option<u16> = None;
    let mut plain: Option<String> = None;
    let mut dirs = vec![root.join("block").join(block)];
    if let Ok(rd) = std::fs::read_dir(root.join("block").join(block)) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with(block) && name != block && e.path().join("holders").is_dir() {
                dirs.push(e.path());
            }
        }
    }
    for dir in dirs {
        let Ok(rd) = std::fs::read_dir(dir.join("holders")) else { continue };
        for h in rd.flatten() {
            let name = h.file_name().to_string_lossy().to_string();
            let uuid = std::fs::read_to_string(h.path().join("dm/uuid")).unwrap_or_default();
            let uuid = uuid.trim();
            if !dm_uuid_is_crypt(uuid) {
                continue;
            }
            if uuid.starts_with("CRYPT-LUKS2-") {
                luks = Some(2);
            } else if uuid.starts_with("CRYPT-LUKS1-") {
                luks = Some(1);
            } else {
                plain = Some(name);
            }
        }
    }
    if let Some(v) = luks {
        return verdict_with_tcg(None, Some(v), tcg);
    }
    if let Some(name) = plain {
        return Verdict::SoftwareEncrypted(format!("dm-crypt mapping {name} (plain, no LUKS header)"));
    }
    let v = verdict_with_tcg(None, None, tcg);
    // The holders were read (the device is in sysfs) and none is dm-crypt: that is Linux's answer for the volume, as
    // BitLocker at 0% is on Windows. With a Level 0 read, Unknown here only means the drive reports no media encryption
    // (locked or self-encrypting drives return earlier), so the drive is not encrypted.
    if matches!(tcg, TcgState::Read(_)) && matches!(v, Verdict::Unknown(_)) && root.join("block").join(block).is_dir() {
        return Verdict::NotEncrypted;
    }
    v
}

/// How long a BitLocker read is reused. `manage-bde -status` takes about 5 s, and a run reads it twice (probe snapshot and
/// manifest); the state of a volume changes only when someone turns BitLocker on or off, so one read per 10 minutes is enough.
#[cfg(windows)]
pub const BITLOCKER_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(600);

#[cfg(windows)]
type BitLockerRead = Result<BitLockerState, String>;

#[cfg(windows)]
/// `read_bitlocker_uncached`, reused per drive letter for `BITLOCKER_CACHE_TTL`. A failed read is reused too, so a build
/// without the rights to run manage-bde does not pay 5 s on every run.
pub fn read_bitlocker(letter: char) -> BitLockerRead {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<char, (std::time::Instant, BitLockerRead)>>> = std::sync::OnceLock::new();
    cached_read(CACHE.get_or_init(Default::default), letter, std::time::Instant::now(), BITLOCKER_CACHE_TTL, read_bitlocker_uncached)
}

#[cfg(windows)]
/// The cache rule on its own, so it is tested without running manage-bde.
fn cached_read(
    cache: &std::sync::Mutex<std::collections::HashMap<char, (std::time::Instant, BitLockerRead)>>,
    letter: char,
    now: std::time::Instant,
    ttl: std::time::Duration,
    read: impl FnOnce(char) -> BitLockerRead,
) -> BitLockerRead {
    let key = letter.to_ascii_uppercase();
    if let Some((at, value)) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        if now.saturating_duration_since(*at) < ttl { return value.clone(); }
    }
    // The read runs without the lock held, so a slow manage-bde for one letter never blocks another.
    let value = read(key);
    cache.lock().unwrap_or_else(|e| e.into_inner()).insert(key, (now, value.clone()));
    value
}

/// Windows: the BitLocker state of one volume from `manage-bde -status X:`, with no reuse. Read-only; the command only reports.
#[cfg(windows)]
pub fn read_bitlocker_uncached(letter: char) -> BitLockerRead {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = std::process::Command::new("manage-bde")
        .args(["-status", &format!("{}:", letter.to_ascii_uppercase())])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("cannot run manage-bde: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout);
    parse_bitlocker_status(&text).ok_or_else(|| {
        let why = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if why.is_empty() { "manage-bde -status did not report a conversion status".to_string() } else { format!("manage-bde -status: {why}") }
    })
}

#[cfg(all(test, windows))]
mod bitlocker_cache_tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn a_bitlocker_read_is_reused_per_letter_until_it_is_ten_minutes_old() {
        let cache = std::sync::Mutex::new(std::collections::HashMap::new());
        let t0 = Instant::now();
        let calls = std::cell::Cell::new(0);
        let read = |_: char| { calls.set(calls.get() + 1); Err::<BitLockerState, String>("denied".into()) };
        assert!(cached_read(&cache, 'g', t0, BITLOCKER_CACHE_TTL, read).is_err());
        assert!(cached_read(&cache, 'G', t0 + Duration::from_secs(599), BITLOCKER_CACHE_TTL, read).is_err());
        assert_eq!(calls.get(), 1, "the same letter, either case, inside the window is read once, a failure included");
        let _ = cached_read(&cache, 'H', t0, BITLOCKER_CACHE_TTL, read);
        assert_eq!(calls.get(), 2, "another letter is read on its own");
        let _ = cached_read(&cache, 'G', t0 + BITLOCKER_CACHE_TTL, BITLOCKER_CACHE_TTL, read);
        assert_eq!(calls.get(), 3, "a read as old as the window is read again");
    }
}

#[cfg(test)]
mod sysfs_verdict_tests {
    use super::*;

    fn no_tcg() -> TcgState {
        TcgState::NotRead("not read in this test".to_string())
    }

    #[test]
    fn linux_crypt_verdict_reads_luks_plain_partition_and_nothing() {
        let root = std::env::temp_dir().join(format!("mapio-crypt-sysfs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let blk = root.join("block/nvme1n1");
        std::fs::create_dir_all(blk.join("holders")).unwrap();
        // No holders: nothing is known about self-encryption, so the verdict is Unknown, never NotEncrypted.
        assert!(matches!(linux_crypt_verdict(&root, "nvme1n1", &no_tcg()), Verdict::Unknown(_)));

        // A LUKS2 mapping on a partition holds the namespace's partition, found one level down.
        let p1 = blk.join("nvme1n1p1");
        std::fs::create_dir_all(p1.join("holders/dm-0/dm")).unwrap();
        std::fs::write(p1.join("holders/dm-0/dm/uuid"), "CRYPT-LUKS2-0123abcd-root\n").unwrap();
        assert_eq!(linux_crypt_verdict(&root, "nvme1n1", &no_tcg()), Verdict::SoftwareEncrypted("LUKS2 dm-crypt container".into()));
        let _ = std::fs::remove_dir_all(p1.join("holders"));

        // A plain dm-crypt mapping on the whole disk, without a LUKS header.
        std::fs::create_dir_all(blk.join("holders/dm-3/dm")).unwrap();
        std::fs::write(blk.join("holders/dm-3/dm/uuid"), "CRYPT-PLAIN-x\n").unwrap();
        assert_eq!(
            linux_crypt_verdict(&root, "nvme1n1", &no_tcg()),
            Verdict::SoftwareEncrypted("dm-crypt mapping dm-3 (plain, no LUKS header)".into())
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_pyrite_drive_with_no_dm_crypt_holder_is_not_encrypted_on_linux() {
        // Header (48 bytes, length = everything after the first 4), then TPer, Locking (supported only) and Pyrite 1.
        let feats: [u8; 24] = [0x00, 0x01, 0x10, 0x04, 1, 0, 0, 0, 0x00, 0x02, 0x10, 0x04, 0x01, 0, 0, 0, 0x03, 0x02, 0x10, 0x04, 0, 0, 0, 0];
        let mut d = vec![0u8; 48];
        d[0..4].copy_from_slice(&((44 + feats.len()) as u32).to_be_bytes());
        d.extend_from_slice(&feats);
        let read = TcgState::Read(crate::probe::tcg_level0::parse_level0(&d).unwrap());
        let root = std::env::temp_dir().join(format!("mapio-crypt-pyrite-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        assert!(matches!(linux_crypt_verdict(&root, "nvme1n1", &read), Verdict::Unknown(_)), "a device missing from sysfs proves nothing");
        std::fs::create_dir_all(root.join("block/nvme1n1/holders")).unwrap();
        assert_eq!(linux_crypt_verdict(&root, "nvme1n1", &read), Verdict::NotEncrypted);
        assert!(matches!(linux_crypt_verdict(&root, "nvme1n1", &no_tcg()), Verdict::Unknown(_)), "without Level 0 the drive itself is unknown");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn verdict_labels_name_the_kind_and_the_detail() {
        assert_eq!(verdict_label(&Verdict::NotEncrypted), "not encrypted");
        assert_eq!(verdict_label(&Verdict::SoftwareEncrypted("LUKS2 dm-crypt container".into())), "software encryption: LUKS2 dm-crypt container");
        assert_eq!(verdict_label(&Verdict::Unknown("drive self-encryption (TCG Level 0) not read".into())), "unknown: drive self-encryption (TCG Level 0) not read");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use super::super::tcg_level0::{Level0, Level0Feature};

    const BL_UNLOCKED: &str = "\
BitLocker Drive Encryption: Configuration Tool version 10.0.26100
Volume E: []
[Data Volume]

    Size:                 931.51 GB
    BitLocker Version:    2.0
    Conversion Status:    Used Space Only Encrypted
    Percentage Encrypted: 45.3%
    Encryption Method:    XTS-AES 128
    Protection Status:    Protection On
    Lock Status:          Unlocked
    Identification Field: Unknown
";

    const BL_HW_LOCKED: &str = "\
    Conversion Status:    Fully Encrypted
    Percentage Encrypted: 100.0%
    Encryption Method:    XTS-AES 256 (Hardware Encryption)
    Protection Status:    Protection Off
    Lock Status:          Locked
";

    #[test]
    fn bitlocker_samples() {
        let a = parse_bitlocker_status(BL_UNLOCKED).unwrap();
        assert_eq!(a.conversion, "Used Space Only Encrypted");
        assert!((a.percent - 45.3).abs() < 0.01);
        assert_eq!(a.method, "XTS-AES 128");
        assert!(a.protection_on);
        assert!(!a.locked);
        assert!(!a.hardware_encryption);

        let b = parse_bitlocker_status(BL_HW_LOCKED).unwrap();
        assert_eq!(b.conversion, "Fully Encrypted");
        assert_eq!(b.percent, 100.0);
        assert!(!b.protection_on);
        assert!(b.locked);
        assert!(b.hardware_encryption);
    }

    #[test]
    fn bitlocker_rejects_incomplete_or_bad_text() {
        assert!(parse_bitlocker_status("").is_none());
        assert!(parse_bitlocker_status("Lock Status: Locked\n").is_none());
        let no_pct = BL_UNLOCKED.replace("Percentage Encrypted", "Percent");
        assert!(parse_bitlocker_status(&no_pct).is_none());
        let bad_pct = BL_UNLOCKED.replace("45.3%", "abc%");
        assert!(parse_bitlocker_status(&bad_pct).is_none());
        let nan_pct = BL_UNLOCKED.replace("45.3%", "NaN%");
        assert!(parse_bitlocker_status(&nan_pct).is_none());
    }

    fn luks_hdr(magic: &[u8], v: u16) -> Vec<u8> {
        let mut h = vec![0u8; 512];
        h[..6].copy_from_slice(magic);
        h[6..8].copy_from_slice(&v.to_be_bytes());
        h
    }

    #[test]
    fn luks_magic_and_versions() {
        assert_eq!(is_luks_header(&luks_hdr(b"LUKS\xba\xbe", 1)), Some(1));
        assert_eq!(is_luks_header(&luks_hdr(b"LUKS\xba\xbe", 2)), Some(2));
        assert_eq!(is_luks_header(&luks_hdr(b"SKUL\xba\xbe", 2)), Some(2));
        assert_eq!(is_luks_header(&luks_hdr(b"SKUL\xba\xbe", 1)), None);
        assert_eq!(is_luks_header(&luks_hdr(b"LUKS\xba\xbe", 3)), None);
        assert_eq!(is_luks_header(&luks_hdr(b"LUKS\xba\xbd", 1)), None);
        assert_eq!(is_luks_header(&[0u8; 512]), None);
        assert_eq!(is_luks_header(&b"LUKS\xba\xbe\x00"[..]), None);
        assert_eq!(is_luks_header(&[]), None);
    }

    #[test]
    fn dm_uuid_prefix() {
        assert!(dm_uuid_is_crypt("CRYPT-LUKS2-abc-root"));
        assert!(dm_uuid_is_crypt("CRYPT-PLAIN-x"));
        assert!(!dm_uuid_is_crypt("LVM-abc"));
        assert!(!dm_uuid_is_crypt("crypt-lower"));
    }

    fn bl(text: &str) -> BitLockerState {
        parse_bitlocker_status(text).unwrap()
    }

    fn no_tcg() -> TcgState {
        TcgState::NotRead("not read in this test".to_string())
    }

    fn feat(code: u16, data: &[u8]) -> Level0Feature {
        Level0Feature { code, version: 1, data: data.to_vec() }
    }

    fn read(feats: Vec<Level0Feature>) -> TcgState {
        TcgState::Read(Level0 { features: feats })
    }

    #[test]
    fn opal2_unlocked_is_named_with_its_locking_state() {
        let t = read(vec![feat(0x0002, &[0x0B]), feat(0x0203, &[])]);
        let v = verdict_with_tcg(None, None, &t);
        assert!(matches!(v, Verdict::HardwareEncrypted(_)), "{v:?}");
        assert_eq!(v.detail(), Some("self-encrypting (Opal 2), locking enabled, unlocked"));
        assert_eq!(verdict_label(&v), "hardware encryption: self-encrypting (Opal 2), locking enabled, unlocked");
    }

    #[test]
    fn opal2_with_locking_not_enabled_says_so() {
        let t = read(vec![feat(0x0002, &[0x09]), feat(0x0203, &[])]);
        let v = verdict_with_tcg(None, None, &t);
        assert_eq!(v.detail(), Some("self-encrypting (Opal 2), locking not enabled"));
    }

    #[test]
    fn locked_wins_over_bitlocker_and_names_the_class() {
        let t = read(vec![feat(0x0002, &[0x0F]), feat(0x0203, &[])]);
        let hw = bl(BL_HW_LOCKED);
        let v = verdict_with_tcg(Some(&hw), Some(1), &t);
        assert!(matches!(v, Verdict::Locked(_)), "{v:?}");
        assert_eq!(v.detail(), Some("drive (Opal 2) reports its Locking feature Locked"));
        let mut locked_bl = bl(BL_UNLOCKED);
        locked_bl.locked = true;
        assert!(matches!(verdict_with_tcg(Some(&locked_bl), None, &no_tcg()), Verdict::Locked(_)));
    }

    #[test]
    fn pyrite_without_media_encryption_is_unknown_not_self_encrypting() {
        let t = read(vec![feat(0x0002, &[0x01]), feat(0x0303, &[])]);
        let v = verdict_with_tcg(None, None, &t);
        assert_eq!(v, Verdict::Unknown("TCG Pyrite 2 with no media encryption reported; volume encryption not read".to_string()));
        let off = BitLockerState { conversion: "Fully Decrypted".into(), percent: 0.0, method: "None".into(), protection_on: false, locked: false, hardware_encryption: false };
        assert_eq!(verdict_with_tcg(Some(&off), None, &t), Verdict::NotEncrypted, "a drive that does not encrypt, BitLocker off");
    }

    #[test]
    fn no_tcg_is_unknown_with_the_reason() {
        let t = TcgState::NoTcg("protocol 01h not listed".to_string());
        assert_eq!(
            verdict_with_tcg(None, None, &t),
            Verdict::Unknown("no TCG support (protocol 01h not listed); no BitLocker or LUKS found".to_string())
        );
    }

    #[test]
    fn level0_not_read_is_unknown_even_with_bitlocker_at_zero() {
        let sw = bl(BL_UNLOCKED);
        let mut zero = sw.clone();
        zero.percent = 0.0;
        let not_read = "drive self-encryption (TCG Level 0) not read: test";
        let t = TcgState::NotRead("test".to_string());
        assert_eq!(verdict_with_tcg(Some(&zero), None, &t), Verdict::Unknown(not_read.to_string()));
        assert_eq!(verdict_with_tcg(None, None, &t), Verdict::Unknown(not_read.to_string()));
    }

    #[test]
    fn a_clean_level0_with_bitlocker_at_zero_is_not_encrypted() {
        let sw = bl(BL_UNLOCKED);
        let mut zero = sw.clone();
        zero.percent = 0.0;
        zero.conversion = "Fully Decrypted".to_string();
        let plain = read(vec![feat(0x0001, &[0x40])]);
        let v = verdict_with_tcg(Some(&zero), None, &plain);
        assert_eq!(v, Verdict::NotEncrypted);
        assert_eq!(v.detail(), None);
        // Without BitLocker there is no OS-level zero to rely on.
        assert!(matches!(verdict_with_tcg(None, None, &plain), Verdict::Unknown(_)));
    }

    #[test]
    fn luks_and_bitlocker_software_keep_their_order() {
        let sw = bl(BL_UNLOCKED);
        assert!(matches!(verdict_with_tcg(Some(&sw), None, &no_tcg()), Verdict::SoftwareEncrypted(_)));
        assert!(matches!(verdict_with_tcg(None, Some(2), &no_tcg()), Verdict::SoftwareEncrypted(_)));
        // LUKS evidence wins over a clean Level 0.
        let plain = read(vec![feat(0x0001, &[0x40])]);
        assert!(matches!(verdict_with_tcg(None, Some(2), &plain), Verdict::SoftwareEncrypted(_)));
    }

    #[test]
    fn self_encrypting_before_bitlocker_software() {
        let t = read(vec![feat(0x0002, &[0x0B]), feat(0x0203, &[])]);
        let sw = bl(BL_UNLOCKED);
        assert!(matches!(verdict_with_tcg(Some(&sw), None, &t), Verdict::HardwareEncrypted(_)));
        let hw = bl(BL_HW_LOCKED);
        let mut hw_unlocked = hw.clone();
        hw_unlocked.locked = false;
        assert!(matches!(verdict_with_tcg(Some(&hw_unlocked), Some(2), &no_tcg()), Verdict::HardwareEncrypted(_)));
    }
}
