//! USB-to-NVMe bridge table for the probe layer.
//!
//! Standalone: std only, no crate paths. The table is wider than the vendor-passthrough allowlist in `disk.rs`
//! on purpose: a bridge listed here is only named, and `bridge_to_use` decides whether a vendor CDB may go to it.
//! `verified_here` says the vendor CDB was confirmed on real hardware in this tree; only the Realtek RTL9210 was.

/// Protocol family of a bridge. JMicron is named for the label only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BridgeKind {
    Realtek,
    Asmedia,
    JMicron,
}

/// One bridge in the table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BridgeEntry {
    pub vid: u16,
    pub pid: u16,
    pub kind: BridgeKind,
    pub name: &'static str,
    pub verified_here: bool,
}

/// Known USB-NVMe bridges. The VID:PID decides the protocol; see the known limit in `disk.rs`.
pub const BRIDGES: &[BridgeEntry] = &[
    BridgeEntry { vid: 0x0BDA, pid: 0x9210, kind: BridgeKind::Realtek, name: "RTL9210", verified_here: true },
    BridgeEntry { vid: 0x0BDA, pid: 0x9211, kind: BridgeKind::Realtek, name: "RTL9211", verified_here: false },
    BridgeEntry { vid: 0x0BDA, pid: 0x9220, kind: BridgeKind::Realtek, name: "RTL9220", verified_here: false },
    BridgeEntry { vid: 0x174C, pid: 0x2362, kind: BridgeKind::Asmedia, name: "ASM2362", verified_here: false },
    BridgeEntry { vid: 0x174C, pid: 0x2364, kind: BridgeKind::Asmedia, name: "ASM2364", verified_here: false },
    BridgeEntry { vid: 0x152D, pid: 0x0583, kind: BridgeKind::JMicron, name: "JMS583", verified_here: false },
    // JMS581 is listed under PID 0562 in the vendor's data.
    BridgeEntry { vid: 0x152D, pid: 0x0562, kind: BridgeKind::JMicron, name: "JMS581", verified_here: false },
];

/// Looks up a bridge by VID:PID. Returns None for hubs and any device not in the table.
pub fn lookup(vid: u16, pid: u16) -> Option<&'static BridgeEntry> {
    BRIDGES.iter().find(|e| e.vid == vid && e.pid == pid)
}

/// The bridge a vendor CDB may be sent to.
///
/// Verified entries are always returned. Unverified entries are returned only when `allow_unverified` is set.
/// JMicron entries return None always: no vendor passthrough is implemented for JMicron, so the table names them
/// for the label only and nothing may send them a CDB, even with `allow_unverified`.
pub fn bridge_to_use(vid: u16, pid: u16, allow_unverified: bool) -> Option<BridgeKind> {
    let entry = lookup(vid, pid)?;
    if entry.kind == BridgeKind::JMicron {
        return None;
    }
    if entry.verified_here || allow_unverified {
        Some(entry.kind)
    } else {
        None
    }
}

/// Human-readable name for a VID:PID, for UI and logs.
pub fn label(vid: u16, pid: u16) -> String {
    match lookup(vid, pid) {
        Some(entry) => {
            let vendor = match entry.kind {
                BridgeKind::Realtek => "Realtek",
                BridgeKind::Asmedia => "ASMedia",
                BridgeKind::JMicron => "JMicron",
            };
            if entry.verified_here {
                format!("{} {}", vendor, entry.name)
            } else {
                format!("{} {} (not verified here)", vendor, entry.name)
            }
        }
        None => format!("unknown USB bridge {:04X}:{:04X}", vid, pid),
    }
}

/// Deepest ancestor index the walk reads. Index 0 is the disk itself; the walk reads indices 0 through
/// `MAX_WALK_DEPTH` inclusive, and anything deeper is ignored.
pub const MAX_WALK_DEPTH: usize = 6;

/// Walks device-instance IDs from the disk upward (index 0 = disk) and returns the first one whose VID:PID is in
/// `BRIDGES`, as `(depth index, vid, pid)`. Only indices up to `MAX_WALK_DEPTH` are read. IDs that are not USB
/// (or not parseable) and USB devices not in the table, such as hubs, are skipped and do not stop the walk.
pub fn find_bridge_in_ancestors(ids: &[&str]) -> Option<(usize, u16, u16)> {
    find_bridge_within(ids, MAX_WALK_DEPTH + 1)
}

/// Linux sysfs walk depth: the device itself plus 8 parents (M1.2: "walk up to 8 levels").
pub const SYSFS_WALK_DEPTH: usize = 8;

/// The first bridge in `ids` (index 0 = the block device's own device node) within `depth` entries, as
/// `(index, vid, pid)`. Non-USB entries and USB devices not in `BRIDGES` (hubs) are skipped.
fn find_bridge_within(ids: &[&str], depth: usize) -> Option<(usize, u16, u16)> {
    for (index, id) in ids.iter().take(depth).enumerate() {
        if let Some((vid, pid)) = parse_usb_vid_pid(id) {
            if lookup(vid, pid).is_some() {
                return Some((index, vid, pid));
            }
        }
    }
    None
}

/// Linux twin of the Windows PnP walk. Starts at `<root>/block/<block>/device` (a symlink into the device tree; it is
/// resolved), then reads `idVendor` and `idProduct` on that node and up to `SYSFS_WALK_DEPTH` parents, and returns the
/// first USB node whose VID:PID is in `BRIDGES`. Read-only: it reads sysfs text files and never opens a device.
/// Returns None for a native NVMe controller (no USB node on its chain) and when the link cannot be resolved.
pub fn bridge_from_sysfs(root: &std::path::Path, block: &str) -> Option<(usize, u16, u16)> {
    let start = std::fs::canonicalize(root.join("block").join(block).join("device")).ok()?;
    let mut ids: Vec<String> = Vec::new();
    let mut cur: Option<&std::path::Path> = Some(start.as_path());
    for _ in 0..=SYSFS_WALK_DEPTH {
        let Some(dir) = cur else { break };
        let read = |name: &str| std::fs::read_to_string(dir.join(name)).ok().map(|s| s.trim().to_string());
        let id = match (read("idVendor"), read("idProduct")) {
            (Some(v), Some(p)) => format!("USB\\VID_{}&PID_{}", v.to_ascii_uppercase(), p.to_ascii_uppercase()),
            _ => String::new(),
        };
        ids.push(id);
        cur = dir.parent();
    }
    let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
    find_bridge_within(&refs, SYSFS_WALK_DEPTH + 1)
}

/// Extracts `(VID, PID)` from a Windows USB PnP instance ID (e.g. `USB\VID_0BDA&PID_9210\...`).
/// Local copy of `disk.rs::parse_usb_vid_pid`: case-insensitive, requires the `USB\` prefix.
fn parse_usb_vid_pid(pnp_id: &str) -> Option<(u16, u16)> {
    let upper = pnp_id.to_ascii_uppercase();
    if !upper.starts_with("USB\\") {
        return None;
    }
    let parse_hex4 = |tag: &str| -> Option<u16> {
        let idx = upper.find(tag)? + tag.len();
        let hex = upper.get(idx..idx + 4)?;
        if hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            u16::from_str_radix(hex, 16).ok()
        } else {
            None
        }
    };
    Some((parse_hex4("VID_")?, parse_hex4("PID_")?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_rows_match_spec() {
        let expect = [
            (0x0BDA, 0x9210, BridgeKind::Realtek, "RTL9210", true),
            (0x0BDA, 0x9211, BridgeKind::Realtek, "RTL9211", false),
            (0x0BDA, 0x9220, BridgeKind::Realtek, "RTL9220", false),
            (0x174C, 0x2362, BridgeKind::Asmedia, "ASM2362", false),
            (0x174C, 0x2364, BridgeKind::Asmedia, "ASM2364", false),
            (0x152D, 0x0583, BridgeKind::JMicron, "JMS583", false),
            (0x152D, 0x0562, BridgeKind::JMicron, "JMS581", false),
        ];
        assert_eq!(BRIDGES.len(), expect.len());
        for (vid, pid, kind, name, verified) in expect {
            let e = lookup(vid, pid).expect("row present");
            assert_eq!(e.kind, kind);
            assert_eq!(e.name, name);
            assert_eq!(e.verified_here, verified);
        }
    }

    #[test]
    fn lookup_misses_unknown_and_hub_ids() {
        assert!(lookup(0x1234, 0x5678).is_none());
        assert!(lookup(0x0BDA, 0x9211 + 1).is_none());
        assert!(lookup(0x152D, 0x0583 ^ 0x0001).is_none());
    }

    #[test]
    fn verified_bridge_always_usable() {
        assert_eq!(bridge_to_use(0x0BDA, 0x9210, false), Some(BridgeKind::Realtek));
        assert_eq!(bridge_to_use(0x0BDA, 0x9210, true), Some(BridgeKind::Realtek));
    }

    #[test]
    fn unverified_bridges_gated_by_flag() {
        for (vid, pid) in [(0x0BDA, 0x9211), (0x0BDA, 0x9220), (0x174C, 0x2362), (0x174C, 0x2364)] {
            assert_eq!(bridge_to_use(vid, pid, false), None, "{vid:04X}:{pid:04X} refused without flag");
            assert!(bridge_to_use(vid, pid, true).is_some(), "{vid:04X}:{pid:04X} allowed with flag");
        }
        assert_eq!(bridge_to_use(0x174C, 0x2362, true), Some(BridgeKind::Asmedia));
    }

    #[test]
    fn jmicron_never_used() {
        for (vid, pid) in [(0x152D, 0x0583), (0x152D, 0x0562)] {
            assert_eq!(bridge_to_use(vid, pid, false), None);
            assert_eq!(bridge_to_use(vid, pid, true), None);
        }
    }

    #[test]
    fn unknown_ids_not_usable() {
        assert_eq!(bridge_to_use(0x1234, 0x5678, true), None);
    }

    #[test]
    fn labels() {
        assert_eq!(label(0x0BDA, 0x9210), "Realtek RTL9210");
        assert_eq!(label(0x0BDA, 0x9211), "Realtek RTL9211 (not verified here)");
        assert_eq!(label(0x0BDA, 0x9220), "Realtek RTL9220 (not verified here)");
        assert_eq!(label(0x174C, 0x2362), "ASMedia ASM2362 (not verified here)");
        assert_eq!(label(0x174C, 0x2364), "ASMedia ASM2364 (not verified here)");
        assert_eq!(label(0x152D, 0x0583), "JMicron JMS583 (not verified here)");
        assert_eq!(label(0x152D, 0x0562), "JMicron JMS581 (not verified here)");
        assert_eq!(label(0x1234, 0x5678), "unknown USB bridge 1234:5678");
    }

    #[test]
    fn walk_finds_at_depth_4_and_6_and_ignores_7() {
        let disk = r"USB\VID_1111&PID_2222\A";
        let hub = r"USB\VID_05E3&PID_0610\HUB";
        let ids = |bridge_at: usize| -> Vec<String> {
            (0..10)
                .map(|i| if i == bridge_at { r"USB\VID_0BDA&PID_9210\X".to_string() } else if i == 0 { disk.to_string() } else { hub.to_string() })
                .collect()
        };
        fn as_refs(v: &[String]) -> Vec<&str> {
            v.iter().map(|s| s.as_str()).collect()
        }

        let v4 = ids(4);
        assert_eq!(find_bridge_in_ancestors(&as_refs(&v4)), Some((4, 0x0BDA, 0x9210)));

        let v6 = ids(6);
        assert_eq!(find_bridge_in_ancestors(&as_refs(&v6)), Some((6, 0x0BDA, 0x9210)));

        let v7 = ids(7);
        assert_eq!(find_bridge_in_ancestors(&as_refs(&v7)), None);
    }

    /// A mock sysfs tree: the block device's `device` link resolves into the USB node tree (Realtek bridge at
    /// `devices/usb1/1-2`, four levels above the SCSI device) and a native NVMe chain with no USB node above it.
    #[cfg(unix)]
    #[test]
    fn sysfs_walk_finds_the_bridge_above_a_block_device_and_none_for_native_nvme() {
        let root = std::env::temp_dir().join(format!("mapio-usb-sysfs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let usb = root.join("devices/usb1/1-2");
        let scsi = usb.join("1-2:1.0/host0/target0:0:0/0:0:0:0");
        std::fs::create_dir_all(&scsi).unwrap();
        std::fs::write(usb.join("idVendor"), "0bda\n").unwrap();
        std::fs::write(usb.join("idProduct"), "9210\n").unwrap();
        std::fs::create_dir_all(root.join("block/sdb")).unwrap();
        std::os::unix::fs::symlink(&scsi, root.join("block/sdb/device")).unwrap();
        // The USB device node sits four levels above the SCSI device: target, host, interface, device.
        assert_eq!(bridge_from_sysfs(&root, "sdb"), Some((4, 0x0BDA, 0x9210)));

        // A native NVMe namespace: its device link climbs PCI nodes that carry no idVendor.
        let pci = root.join("devices/pci0000:00/0000:00:01.0/nvme/nvme1");
        std::fs::create_dir_all(&pci).unwrap();
        std::fs::create_dir_all(root.join("block/nvme1n1")).unwrap();
        std::os::unix::fs::symlink(&pci, root.join("block/nvme1n1/device")).unwrap();
        assert_eq!(bridge_from_sysfs(&root, "nvme1n1"), None, "native NVMe is not a USB enclosure");
        assert_eq!(bridge_from_sysfs(&root, "sdz"), None, "a missing block device is None");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn walk_skips_hubs_and_non_usb_then_finds_bridge() {
        let ids = [
            r"USB\VID_1111&PID_2222\A",
            r"USB\VID_05E3&PID_0610\HUB",
            r"PCI\VEN_174C&DEV_2362\1234",
            r"USB\ROOT_HUB30\4&1234&0",
            r"usb\vid_174c&pid_2362&mi_00\6&1a2b3c&0&0000",
        ];
        assert_eq!(find_bridge_in_ancestors(&ids), Some((4, 0x174C, 0x2362)));
    }

    #[test]
    fn walk_returns_jmicron_match_but_bridge_to_use_still_refuses() {
        let ids = [r"USB\VID_1111&PID_2222\A", r"USB\VID_152D&PID_0583\B"];
        let (depth, vid, pid) = find_bridge_in_ancestors(&ids).expect("found");
        assert_eq!((depth, vid, pid), (1, 0x152D, 0x0583));
        assert_eq!(bridge_to_use(vid, pid, true), None);
    }

    #[test]
    fn parser_cases_from_disk_rs() {
        assert_eq!(parse_usb_vid_pid(r"USB\VID_0BDA&PID_9210\0123456789AB"), Some((0x0BDA, 0x9210)));
        assert_eq!(parse_usb_vid_pid(r"usb\vid_174c&pid_2362&mi_00\6&1a2b3c&0&0000"), Some((0x174C, 0x2362)));
        assert_eq!(parse_usb_vid_pid(r"PCI\VEN_174C&DEV_2362\1234"), None);
        assert_eq!(parse_usb_vid_pid(r"USB\ROOT_HUB30\4&1234&0"), None);
        assert_eq!(parse_usb_vid_pid(r"USB\VID_ZZZZ&PID_9210\0"), None);
        assert_eq!(parse_usb_vid_pid(""), None);
    }
}
