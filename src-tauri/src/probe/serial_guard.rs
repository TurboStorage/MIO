//! Refuses an ambiguous target identity before a raw run.
//! `normalize_serial` is a local copy of the rule in bench/profile_guard.rs (not imported).

/// One physical disk as the probe sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskId {
    pub disk_number: u32,
    pub serial: String,
    pub unique_id: Option<String>,
    pub bus: String,
    pub is_pool_member: bool,
    pub is_clustered: bool,
    pub has_pagefile: bool,
    pub is_system: bool,
}

/// The one serial rule. Every comparison of a serial and the marker file key use it: the Windows and the Linux identity gates,
/// the purge gates, the readbacks and `sys_unix::same_serial`. It drops every whitespace character, `_` and `-` wherever they
/// are; it drops trailing dots only (an interior `.` is kept); it upper-cases ASCII. An empty result matches nothing (the
/// callers refuse it). `serial_rule_table` runs the same rows through the Windows and the Linux identity gates.
pub fn normalize_serial(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace() && *c != '_' && *c != '-')
        .collect::<String>()
        .trim_end_matches('.')
        .to_ascii_uppercase()
}

const GENERIC_LITERALS: &[&str] = &[
    "0123456789ABCDEF",
    "To be filled by O.E.M.",
    "Default string",
    "None",
    "N/A",
    "123456789",
];

/// True when a serial is a firmware placeholder or too short to identify a disk.
pub fn is_generic_serial(s: &str) -> bool {
    if s.chars().all(|c| c == ' ' || c == '_' || c == '.') {
        return true;
    }
    let n = normalize_serial(s);
    if n.chars().count() < 4 {
        return true;
    }
    if n.chars().all(|c| c == '0') || n.chars().all(|c| c == 'F') {
        return true;
    }
    GENERIC_LITERALS.iter().any(|g| normalize_serial(g) == n)
}

/// Ok when `target` is unambiguous and safe for a raw run; otherwise a plain reason.
pub fn refuse(target: &DiskId, all: &[DiskId]) -> Result<(), String> {
    if is_generic_serial(&target.serial) {
        return Err(format!(
            "Refused: disk {} reports a generic serial ({:?}), so its identity is ambiguous.",
            target.disk_number, target.serial
        ));
    }
    let serial = normalize_serial(&target.serial);
    let unique = target
        .unique_id
        .as_deref()
        .map(normalize_serial)
        .filter(|u| !u.is_empty());
    for other in all.iter().filter(|d| d.disk_number != target.disk_number) {
        if normalize_serial(&other.serial) == serial {
            return Err(format!(
                "Refused: disk {} and disk {} both report serial {:?}.",
                target.disk_number, other.disk_number, target.serial
            ));
        }
        if let (Some(u), Some(other_u)) = (&unique, other.unique_id.as_deref()) {
            if *u == normalize_serial(other_u) {
                return Err(format!(
                    "Refused: disk {} and disk {} share the unique id {:?}.",
                    target.disk_number, other.disk_number, u
                ));
            }
        }
    }
    if target.is_pool_member {
        return Err(format!("Refused: disk {} is a Storage Spaces pool member.", target.disk_number));
    }
    if target.is_clustered {
        return Err(format!("Refused: disk {} is a clustered disk.", target.disk_number));
    }
    if target.has_pagefile {
        return Err(format!("Refused: disk {} holds a page file.", target.disk_number));
    }
    if target.is_system {
        return Err(format!("Refused: disk {} holds the running system.", target.disk_number));
    }
    Ok(())
}

fn le32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn le16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

/// The device's EUI-64 identifier from a STORAGE_DEVICE_ID_DESCRIPTOR answer (winioctl.h): IOCTL_STORAGE_QUERY_PROPERTY with
/// StorageDeviceIdProperty (2) and PropertyStandardQuery (0). Header: Version @0, Size @4, NumberOfIdentifiers @8; the
/// identifiers start @12. Each STORAGE_IDENTIFIER: CodeSet @0, Type @4 (StorageIdTypeEUI64 = 2), IdentifierSize @8 (u16),
/// NextOffset @10 (u16, 0 on the last), Association @12 (StorageIdAssocDevice = 0), Identifier @16. Returns the first
/// device-associated EUI-64 as upper-case hex, or None when the device reports none or the answer is short.
pub fn eui64_from_device_id(buf: &[u8]) -> Option<String> {
    const TYPE_EUI64: u32 = 2;
    const ASSOC_DEVICE: u32 = 0;
    let count = le32(buf, 8)? as usize;
    let mut off = 12usize;
    for _ in 0..count.min(64) {
        let ty = le32(buf, off + 4)?;
        let size = le16(buf, off + 8)? as usize;
        let next = le16(buf, off + 10)? as usize;
        let assoc = le32(buf, off + 12)?;
        let start = off + 16;
        if ty == TYPE_EUI64 && assoc == ASSOC_DEVICE && size > 0 {
            let bytes = buf.get(start..start + size)?;
            return Some(bytes.iter().map(|b| format!("{b:02X}")).collect());
        }
        if next == 0 {
            break;
        }
        off += next;
    }
    None
}

/// Every disk on a Linux sysfs block directory, built from the names it lists and a reader for each file. `names` are the
/// block device names (e.g. `nvme0n1`); loop and RAM devices are skipped. The serial comes from `<name>/device/serial`
/// and the unique id from `<name>/device/wwid` (NVMe reports its namespace id there). `disk_number` is the position in the
/// sorted list. Pure over its inputs: nothing is opened, the reader is the only access.
pub fn linux_disk_ids_with(names: &[String], read: &dyn Fn(&str) -> Option<String>) -> Vec<(String, DiskId)> {
    let mut sorted: Vec<&String> = names.iter().filter(|n| !n.starts_with("loop") && !n.starts_with("ram") && !n.starts_with("zram")).collect();
    sorted.sort();
    sorted
        .into_iter()
        .enumerate()
        .map(|(i, name)| {
            let serial = read(&format!("{name}/device/serial")).unwrap_or_default().trim().to_string();
            let unique_id = read(&format!("{name}/device/wwid")).map(|w| w.trim().to_string()).filter(|w| !w.is_empty());
            let disk = DiskId {
                disk_number: i as u32,
                serial,
                unique_id,
                bus: if name.starts_with("nvme") { "NVMe".into() } else { "Other".into() },
                is_pool_member: false,
                is_clustered: false,
                has_pagefile: false,
                is_system: false,
            };
            (name.clone(), disk)
        })
        .collect()
}

/// The disks under a sysfs block directory (`/sys/block` in production), read with `linux_disk_ids_with`.
pub fn linux_disk_ids(sys_block: &std::path::Path) -> Result<Vec<(String, DiskId)>, String> {
    let names: Vec<String> = std::fs::read_dir(sys_block)
        .map_err(|e| format!("Refused: cannot list {}: {e}", sys_block.display()))?
        .filter_map(|e| e.ok().and_then(|e| e.file_name().into_string().ok()))
        .collect();
    let read = |rel: &str| std::fs::read_to_string(sys_block.join(rel)).ok();
    Ok(linux_disk_ids_with(&names, &read))
}

/// The purge target's identity decision over a disk list, pure: the target is `disk_number` in `all`; `is_system` is its
/// boot, system or page-file flag; `identify_serial` is what the Identify read reported for it. Refuses when the target is
/// absent, when the Identify serial and the listed serial differ (normalized), and on every `refuse` rule.
pub fn purge_target_decision(disk_number: u32, identify_serial: &str, all: &[DiskId], is_system: bool) -> Result<(), String> {
    purge_target_decision_by(disk_number, identify_serial, &[], all, is_system)
}

/// The identifiers an Identify Namespace page gives for the namespace, as hex: NGUID (bytes 119:104) and EUI-64 (bytes 127:120).
/// An all-zero field is not reported. Windows lists an NVMe disk by one of these when the drive has it, not by its serial number.
pub fn namespace_ids(ns: &[u8]) -> Vec<String> {
    [104..120, 120..128]
        .into_iter()
        .filter_map(|r| ns.get(r))
        .filter(|b| b.iter().any(|x| *x != 0))
        .map(|b| b.iter().map(|x| format!("{x:02X}")).collect())
        .collect()
}

/// `purge_target_decision` where the disk list may show the namespace's own identifier instead of the serial number. `ids` come
/// from the same drive, read together with `identify_serial`.
pub fn purge_target_decision_by(disk_number: u32, identify_serial: &str, ids: &[String], all: &[DiskId], is_system: bool) -> Result<(), String> {
    let mut target = all
        .iter()
        .find(|d| d.disk_number == disk_number)
        .cloned()
        .ok_or_else(|| format!("Refused: PhysicalDrive{disk_number} is not in the disk list; nothing was sent."))?;
    target.is_system = is_system;
    let listed = normalize_serial(&target.serial);
    if listed != normalize_serial(identify_serial) && !ids.iter().any(|id| normalize_serial(id) == listed) {
        return Err(format!(
            "Refused: PhysicalDrive{disk_number} reports serial {:?} in the disk list but Identify read {identify_serial:?}; nothing was sent.",
            target.serial
        ));
    }
    refuse(&target, all)
}

/// The disk number in a `\Device\HarddiskN` name (ClusDisk's DiskName value); None for any other name, such as a volume.
pub fn harddisk_number(device_name: &str) -> Option<u32> {
    let rest = device_name.strip_prefix(r"\Device\Harddisk")?;
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    let after = &rest[digits.len()..];
    if !after.is_empty() && !after.starts_with('\\') {
        return None;
    }
    digits.parse().ok()
}

/// The Linux identity decision over a sysfs disk list: the namespace `name` (e.g. `nvme0n1`) must be listed, and its Identify
/// serial must pass `purge_target_decision` against every listed disk. Pure over its inputs.
pub fn linux_identity_decision(name: &str, identify_serial: &str, listed: &[(String, DiskId)]) -> Result<(), String> {
    let all: Vec<DiskId> = listed.iter().map(|(_, d)| d.clone()).collect();
    let (_, target) = listed
        .iter()
        .find(|(n, _)| n == name)
        .ok_or_else(|| format!("Refused: {name} is not in the disk list; nothing was sent."))?;
    purge_target_decision(target.disk_number, identify_serial, &all, false)
}

/// The same decision over the live `/sys/block` list (read only).
#[cfg_attr(not(test), allow(dead_code))]
pub fn linux_identity_gate(name: &str, identify_serial: &str) -> Result<(), String> {
    let listed = linux_disk_ids(std::path::Path::new("/sys/block"))?;
    linux_identity_decision(name, identify_serial, &listed)
}

/// The one disk whose serial matches (normalized), if it is unambiguous and passes `refuse`.
pub fn pick_by_serial(serial: &str, all: &[DiskId]) -> Result<u32, String> {
    let n = normalize_serial(serial);
    let hits: Vec<&DiskId> = all.iter().filter(|d| normalize_serial(&d.serial) == n).collect();
    match hits.len() {
        0 => Err(format!("Refused: no disk reports serial {serial:?}.")),
        1 => {
            refuse(hits[0], all)?;
            Ok(hits[0].disk_number)
        }
        k => Err(format!("Refused: {k} disks report serial {serial:?}; the target is ambiguous.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disk(n: u32, serial: &str) -> DiskId {
        DiskId {
            disk_number: n,
            serial: serial.to_string(),
            unique_id: None,
            bus: "NVMe".to_string(),
            is_pool_member: false,
            is_clustered: false,
            has_pagefile: false,
            is_system: false,
        }
    }

    const G_SERIAL: &str = "FIXTURE-RAW-SERIAL-01.";
    const LINUX_SERIAL: &str = "FIXTURE-SERIAL-02";

    #[test]
    fn generic_serials_are_refused() {
        for s in [
            "", "0000", "00000000000", "FFFF", "FFFFFFFFFFFF", "   ", "_._", "ab", "abc",
            "0123456789ABCDEF", "To be filled by O.E.M.", "Default string", "None", "N/A", "123456789",
        ] {
            assert!(is_generic_serial(s), "expected generic: {s:?}");
        }
    }

    #[test]
    fn real_test_drive_serials_are_accepted() {
        assert!(!is_generic_serial(G_SERIAL));
        assert!(!is_generic_serial(LINUX_SERIAL));
        assert!(refuse(&disk(1, G_SERIAL), &[disk(1, G_SERIAL)]).is_ok());
        assert!(refuse(&disk(2, LINUX_SERIAL), &[disk(2, LINUX_SERIAL), disk(3, "S4X9NX0T123456")]).is_ok());
    }

    #[test]
    fn generic_target_is_refused() {
        assert!(refuse(&disk(4, "0000000"), &[disk(4, "0000000")]).is_err());
    }

    #[test]
    fn duplicate_serial_with_different_casing_and_dot_is_refused() {
        let all = [disk(1, G_SERIAL), disk(2, "fixture raw serial 01")];
        let err = refuse(&all[0], &all).unwrap_err();
        assert!(err.contains("both report serial"), "{err}");
        let err = pick_by_serial("Fixture-Raw_Serial 01", &all).unwrap_err();
        assert!(err.contains("ambiguous"), "{err}");
    }

    #[test]
    fn duplicate_serial_trailing_dot_only_is_refused() {
        let all = [disk(1, "ABCD1234."), disk(2, "abcd1234")];
        assert!(refuse(&all[0], &all).is_err());
    }

    #[test]
    fn duplicate_unique_id_is_refused() {
        let mut a = disk(1, G_SERIAL);
        let mut b = disk(2, LINUX_SERIAL);
        a.unique_id = Some("eui.0025.".to_string());
        b.unique_id = Some("EUI.0025".to_string());
        let all = [a.clone(), b];
        let err = refuse(&a, &all).unwrap_err();
        assert!(err.contains("unique id"), "{err}");
    }

    #[test]
    fn unique_id_on_one_side_only_is_accepted() {
        let mut a = disk(1, G_SERIAL);
        a.unique_id = Some("EUI.0025".to_string());
        let b = disk(2, LINUX_SERIAL);
        assert!(refuse(&a, &[a.clone(), b]).is_ok());
    }

    #[test]
    fn pool_member_is_refused() {
        let mut d = disk(1, G_SERIAL);
        d.is_pool_member = true;
        assert!(refuse(&d, &[d.clone()]).is_err());
    }

    #[test]
    fn clustered_is_refused() {
        let mut d = disk(1, G_SERIAL);
        d.is_clustered = true;
        assert!(refuse(&d, &[d.clone()]).is_err());
    }

    #[test]
    fn pagefile_is_refused() {
        let mut d = disk(1, G_SERIAL);
        d.has_pagefile = true;
        assert!(refuse(&d, &[d.clone()]).is_err());
    }

    #[test]
    fn system_disk_is_refused() {
        let mut d = disk(1, G_SERIAL);
        d.is_system = true;
        assert!(refuse(&d, &[d.clone()]).is_err());
    }

    #[test]
    fn pick_by_serial_finds_one_disk_across_casing() {
        let all = [disk(0, "S4X9NX0T123456"), disk(2, LINUX_SERIAL)];
        assert_eq!(pick_by_serial("fixture-serial-02", &all), Ok(2));
        assert_eq!(pick_by_serial("FIXTURE-RAW-serial-01", &[disk(1, G_SERIAL)]), Ok(1));
    }

    #[test]
    fn pick_by_serial_zero_matches_is_refused() {
        let all = [disk(0, "S4X9NX0T123456")];
        assert!(pick_by_serial("FIXTURE-RAW-SERIAL-01.", &all).is_err());
    }

    #[test]
    fn pick_by_serial_system_disk_is_refused() {
        let mut d = disk(1, G_SERIAL);
        d.is_system = true;
        assert!(pick_by_serial(G_SERIAL, &[d]).is_err());
    }

    #[test]
    fn pick_by_serial_generic_input_is_refused() {
        let all = [disk(1, "0000"), disk(2, "0000")];
        assert!(pick_by_serial("0000", &all).is_err());
    }
}

#[cfg(test)]
mod device_id_and_sysfs_tests {
    use super::*;

    /// One STORAGE_IDENTIFIER: CodeSet, Type, IdentifierSize, NextOffset, Association, then the identifier bytes.
    fn ident(ty: u32, assoc: u32, id: &[u8], next: u16) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend(1u32.to_le_bytes());
        v.extend(ty.to_le_bytes());
        v.extend((id.len() as u16).to_le_bytes());
        v.extend(next.to_le_bytes());
        v.extend(assoc.to_le_bytes());
        v.extend(id);
        v
    }

    /// A STORAGE_DEVICE_ID_DESCRIPTOR: Version, Size, NumberOfIdentifiers, then the identifiers from offset 12.
    fn descriptor(ids: &[Vec<u8>]) -> Vec<u8> {
        let mut body: Vec<u8> = Vec::new();
        for id in ids {
            body.extend(id);
        }
        let mut v = Vec::new();
        v.extend(2u32.to_le_bytes());
        v.extend(((12 + body.len()) as u32).to_le_bytes());
        v.extend((ids.len() as u32).to_le_bytes());
        v.extend(body);
        v
    }

    #[test]
    #[allow(clippy::identity_op)] // 22 + 0: the vendor record's 16-byte header plus its 6-byte id, then 0 bytes of padding, as written
    fn the_first_device_eui64_is_read_from_its_offset_16() {
        let eui = [0x00, 0x25, 0x38, 0xAB, 0xCD, 0xEF, 0x12, 0x34];
        // a vendor-specific identifier first (type 0), then the EUI-64 (type 2, device association)
        let first = ident(0, 0, b"VENDOR", 22 + 0);
        let second = ident(2, 0, &eui, 0);
        let mut buf = descriptor(&[first.clone(), second.clone()]);
        // NextOffset of the first identifier must point at the second one (bytes from its start)
        let next = first.len() as u16;
        buf[12 + 10..12 + 12].copy_from_slice(&next.to_le_bytes());
        assert_eq!(eui64_from_device_id(&buf).as_deref(), Some("002538ABCDEF1234"));
    }

    #[test]
    fn an_eui64_on_another_association_or_none_at_all_is_not_taken() {
        let port = ident(2, 1, &[1, 2, 3, 4, 5, 6, 7, 8], 0);
        assert_eq!(eui64_from_device_id(&descriptor(&[port])), None, "port-associated EUI-64 is not the device's");
        assert_eq!(eui64_from_device_id(&descriptor(&[])), None);
        assert_eq!(eui64_from_device_id(&[0u8; 8]), None, "a short answer is None, not a panic");
    }

    #[test]
    fn a_truncated_identifier_is_none() {
        let mut buf = descriptor(&[ident(2, 0, &[9; 8], 0)]);
        buf.truncate(buf.len() - 4); // the identifier bytes run past the end
        assert_eq!(eui64_from_device_id(&buf), None);
    }

    #[test]
    fn sysfs_disks_come_from_names_with_serial_and_wwid_and_skip_loop_and_ram() {
        let names: Vec<String> = ["nvme1n1", "loop0", "nvme0n1", "ram0"].iter().map(|s| s.to_string()).collect();
        let read = |p: &str| -> Option<String> {
            match p {
                "nvme0n1/device/serial" => Some("TESTSERIAL0000000001\n".into()),
                "nvme0n1/device/wwid" => Some("nvme.126f-XYZ\n".into()),
                "nvme1n1/device/serial" => Some("TESTSERIAL0000000002\n".into()),
                _ => None,
            }
        };
        let disks = linux_disk_ids_with(&names, &read);
        assert_eq!(disks.len(), 2, "loop and RAM devices are not disks here");
        assert_eq!(disks[0].0, "nvme0n1");
        assert_eq!(disks[0].1.serial, "TESTSERIAL0000000001");
        assert_eq!(disks[0].1.unique_id.as_deref(), Some("nvme.126f-XYZ"));
        assert_eq!(disks[1].1.unique_id, None, "no wwid file means no unique id, never an empty one");
        assert_eq!(disks[1].1.disk_number, 1);
    }

    #[test]
    fn a_duplicate_serial_on_two_sysfs_disks_is_refused_by_refuse() {
        let names: Vec<String> = vec!["nvme0n1".into(), "nvme1n1".into()];
        let read = |p: &str| -> Option<String> {
            if p.ends_with("/device/serial") { Some("SAMESERIAL01".into()) } else { None }
        };
        let disks: Vec<DiskId> = linux_disk_ids_with(&names, &read).into_iter().map(|(_, d)| d).collect();
        assert!(refuse(&disks[0], &disks).unwrap_err().contains("both report serial"));
    }
}

#[cfg(test)]
mod purge_decision_tests {
    use super::*;

    fn disk(n: u32, serial: &str, uid: Option<&str>, bus: &str) -> DiskId {
        DiskId {
            disk_number: n,
            serial: serial.into(),
            unique_id: uid.map(Into::into),
            bus: bus.into(),
            is_pool_member: bus == "Spaces",
            is_clustered: false,
            has_pagefile: false,
            is_system: false,
        }
    }

    #[test]
    fn a_clean_listed_disk_with_a_matching_identify_serial_passes() {
        let all = vec![disk(1, "FIXTURE-A-01", Some("eui.0001"), "NVMe"), disk(2, "FIXTURE-B-02", Some("eui.0002"), "NVMe")];
        assert!(purge_target_decision(1, "fixture-a-01", &all, false).is_ok(), "case and punctuation normalize");
    }

    #[test]
    fn a_disk_windows_lists_by_its_namespace_identifier_is_matched_through_the_drive() {
        let mut ns = vec![0u8; 4096];
        assert!(namespace_ids(&ns).is_empty() && namespace_ids(&[0; 8]).is_empty());
        ns[120..128].copy_from_slice(&[0x12, 0x34, 0xAB, 0xCD, 0x30, 0, 0, 8]);
        let ids = namespace_ids(&ns);
        assert_eq!(ids, ["1234ABCD30000008"]);
        let all = vec![disk(1, "1234_ABCD_3000_0008.", None, "NVMe"), disk(2, "FIXTURE-B-02", None, "NVMe")];
        assert!(purge_target_decision_by(1, "FIXTURE-A-01", &ids, &all, false).is_ok());
        assert!(purge_target_decision_by(1, "FIXTURE-A-01", &[], &all, false).unwrap_err().contains("Identify read"));
        assert!(purge_target_decision_by(2, "FIXTURE-A-01", &ids, &all, false).unwrap_err().contains("Identify read"), "another disk's entry");
        assert!(purge_target_decision_by(1, "FIXTURE-A-01", &ids, &all, true).is_err(), "every other rule still holds");
        let twin = vec![all[0].clone(), disk(2, "1234ABCD30000008", None, "NVMe")];
        assert!(purge_target_decision_by(1, "FIXTURE-A-01", &ids, &twin, false).unwrap_err().contains("both report serial"));
        ns[104..120].copy_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0, 0x12, 0x34, 0xAB, 0xCD, 0xBA, 0x20, 0x14, 0xB4]);
        assert_eq!(namespace_ids(&ns)[0], normalize_serial("0000_0000_0000_0000_1234_ABCD_BA20_14B4."), "the NGUID form");
    }

    #[test]
    fn a_serial_the_identify_read_does_not_match_is_refused_and_sends_nothing() {
        let all = vec![disk(1, "FIXTURE-A-01", None, "NVMe")];
        assert!(purge_target_decision(1, "FIXTURE-OTHER", &all, false).unwrap_err().contains("Identify read"));
    }

    #[test]
    fn a_duplicate_serial_or_unique_id_on_another_disk_is_refused() {
        let same_serial = vec![disk(1, "FIXTURE-A-01", None, "NVMe"), disk(2, "fixture-a-01.", None, "NVMe")];
        assert!(purge_target_decision(1, "FIXTURE-A-01", &same_serial, false).unwrap_err().contains("both report serial"));
        let same_uid = vec![disk(1, "FIXTURE-A-01", Some("eui.0001"), "NVMe"), disk(2, "FIXTURE-B-02", Some("EUI.0001"), "NVMe")];
        assert!(purge_target_decision(1, "FIXTURE-A-01", &same_uid, false).unwrap_err().contains("unique id"));
    }

    #[test]
    fn a_storage_spaces_pool_member_system_disk_or_absent_target_is_refused() {
        let pool = vec![disk(1, "FIXTURE-A-01", None, "Spaces")];
        assert!(purge_target_decision(1, "FIXTURE-A-01", &pool, false).unwrap_err().contains("Storage Spaces pool member"));
        let sys = vec![disk(0, "FIXTURE-SYS-00", None, "NVMe")];
        assert!(purge_target_decision(0, "FIXTURE-SYS-00", &sys, true).unwrap_err().contains("running system"));
        assert!(purge_target_decision(9, "FIXTURE-A-01", &sys, false).unwrap_err().contains("not in the disk list"));
    }

    #[test]
    fn a_generic_or_empty_listed_serial_is_refused() {
        let blank = vec![disk(1, "", None, "NVMe")];
        assert!(purge_target_decision(1, "", &blank, false).is_err());
        let generic = vec![disk(1, "0000", None, "NVMe")];
        assert!(purge_target_decision(1, "0000", &generic, false).unwrap_err().contains("generic serial"));
    }
}

#[cfg(test)]
mod linux_identity_tests {
    use super::*;

    fn fixture(files: &[(&str, &str)]) -> Vec<(String, DiskId)> {
        let names: Vec<String> = ["nvme0n1", "nvme1n1", "loop0"].iter().map(|s| s.to_string()).collect();
        let map: std::collections::HashMap<String, String> = files.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        linux_disk_ids_with(&names, &|rel: &str| map.get(rel).cloned())
    }

    fn base() -> Vec<(String, DiskId)> {
        fixture(&[
            ("nvme0n1/device/serial", "SERIAL0001"),
            ("nvme0n1/device/wwid", "eui.0001"),
            ("nvme1n1/device/serial", "SERIAL0002"),
            ("nvme1n1/device/wwid", "eui.0002"),
        ])
    }

    #[test]
    fn a_listed_disk_whose_identify_serial_matches_passes() {
        assert!(linux_identity_decision("nvme0n1", "serial 0001", &base()).is_ok());
    }

    #[test]
    fn an_unlisted_namespace_is_refused() {
        let e = linux_identity_decision("nvme9n1", "SERIAL0001", &base()).unwrap_err();
        assert!(e.starts_with("Refused:") && e.contains("not in the disk list"));
    }

    #[test]
    fn an_identify_serial_that_differs_from_the_listed_one_is_refused() {
        let e = linux_identity_decision("nvme0n1", "SERIAL0002", &base()).unwrap_err();
        assert!(e.starts_with("Refused:"), "{e}");
    }

    #[test]
    fn a_duplicate_serial_on_another_listed_disk_is_refused() {
        let dup = fixture(&[
            ("nvme0n1/device/serial", "SERIAL0001"),
            ("nvme1n1/device/serial", "serial-0001."),
        ]);
        let e = linux_identity_decision("nvme0n1", "SERIAL0001", &dup).unwrap_err();
        assert!(e.contains("both report serial"), "{e}");
    }

    #[test]
    fn a_shared_wwid_on_another_listed_disk_is_refused() {
        let dup = fixture(&[
            ("nvme0n1/device/serial", "SERIAL0001"),
            ("nvme0n1/device/wwid", "eui.SAME"),
            ("nvme1n1/device/serial", "SERIAL0002"),
            ("nvme1n1/device/wwid", "eui.SAME"),
        ]);
        let e = linux_identity_decision("nvme0n1", "SERIAL0001", &dup).unwrap_err();
        assert!(e.contains("unique id"), "{e}");
    }

    #[test]
    fn a_generic_listed_serial_is_refused() {
        let generic = fixture(&[("nvme0n1/device/serial", "0123456789ABCDEF"), ("nvme1n1/device/serial", "SERIAL0002")]);
        assert!(linux_identity_decision("nvme0n1", "0123456789ABCDEF", &generic).is_err());
    }
}

#[cfg(test)]
mod harddisk_name_tests {
    use super::harddisk_number;

    #[test]
    fn a_harddisk_device_name_gives_its_disk_number() {
        assert_eq!(harddisk_number(r"\Device\Harddisk8"), Some(8));
        assert_eq!(harddisk_number(r"\Device\Harddisk22\DR5"), Some(22));
    }

    #[test]
    fn volumes_and_malformed_names_give_none() {
        assert_eq!(harddisk_number(r"\Device\HarddiskVolume3"), None);
        assert_eq!(harddisk_number(r"\Device\Harddisk"), None);
        assert_eq!(harddisk_number(r"\Device\Harddisk8x"), None);
        assert_eq!(harddisk_number("Harddisk8"), None);
    }
}

/// One table of serial pairs through the Windows identity gate (`purge_target_decision`) and the Linux identity gate
/// (`linux_identity_decision`). Both gates use `normalize_serial`, so every row gives the same answer under each.
#[cfg(test)]
mod serial_rule_table {
    use super::*;

    fn disk(serial: &str) -> DiskId {
        DiskId {
            disk_number: 1,
            serial: serial.into(),
            unique_id: None,
            bus: "NVMe".into(),
            is_pool_member: false,
            is_clustered: false,
            has_pagefile: false,
            is_system: false,
        }
    }

    #[test]
    fn the_windows_and_linux_identity_gates_give_one_answer_per_serial_pair() {
        // (serial in the disk list, serial Identify read, should both gates pass)
        let rows: [(&str, &str, bool); 7] = [
            ("SN-0001", "SN0001", true),
            ("SN_0001", "sn 0001", true),
            ("SN0001.", "SN0001", true),
            ("SN.0001", "SN0001", false),
            ("SN0001", "SN0002", false),
            ("SN-0001", "", false),
            ("SN_0001", "SN-0001 X", false),
        ];
        for (listed, identify, pass) in rows {
            let windows = purge_target_decision(1, identify, &[disk(listed)], false);
            let linux = linux_identity_decision("nvme1n1", identify, &[("nvme1n1".to_string(), disk(listed))]);
            assert_eq!(windows.is_ok(), pass, "the Windows gate on list {listed:?} and Identify {identify:?}: {windows:?}");
            assert_eq!(linux.is_ok(), pass, "the Linux gate on list {listed:?} and Identify {identify:?}: {linux:?}");
        }
    }
}

/// Property-based checks (proptest) for the serial normalizer and the EUI-64 descriptor reader.
#[cfg(test)]
mod fuzz_props {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1000))]

        #[test]
        fn normalize_serial_is_idempotent_and_drops_separators(s in ".{0,64}") {
            let once = normalize_serial(&s);
            prop_assert_eq!(normalize_serial(&once), once.clone());
            prop_assert!(!once.chars().any(|c| c.is_whitespace() || c == '_' || c == '-'));
            prop_assert!(!once.ends_with('.'));
        }

        #[test]
        fn eui64_from_device_id_never_panics_and_is_even_upper_hex(buf in proptest::collection::vec(any::<u8>(), 0..512)) {
            if let Some(hex) = eui64_from_device_id(&buf) {
                prop_assert!(!hex.is_empty());
                prop_assert_eq!(hex.len() % 2, 0);
                prop_assert!(hex.bytes().all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b)));
            }
        }
    }
}
