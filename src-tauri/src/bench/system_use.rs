//! Which Linux disk the running system starts or runs from beyond what is mounted now, and which disk carries a boot, EFI or
//! system partition. Read only: `/etc/fstab`, `/proc/cmdline`, the EFI variables of the boot entry, sysfs and udev's
//! database. Every reference is resolved against the block devices sysfs lists.
//!
//! What cannot be read or matched counts against the disk: a caller refuses on every reason returned here. A source that does
//! not exist by design (no fstab, no EFI on a BIOS system, no `resume=`) is not unreadable.
//!
//! The rules are plain functions over [`Facts`], so they are tested on every platform. Only `read_facts` is Linux code.
#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use std::collections::{BTreeMap, BTreeSet};

/// Where the system's own file systems are mounted.
const SYSTEM_MOUNTS: &[&str] = &["/", "/boot", "/boot/efi", "/boot/firmware", "/efi", "/home", "/usr", "/var"];
const ESP: &str = "c12a7328-f81f-11d2-ba4b-00a0c93ec93b";
const BIOS_BOOT: &str = "21686148-6449-6e6f-744e-656564454649";
/// Partition types that hold what a system starts or runs from (GPT GUIDs, and MBR ids as udev writes them).
const SYSTEM_TYPES: &[(&str, &str)] = &[
    (ESP, "EFI system partition"),
    ("0xef", "EFI system partition"),
    (BIOS_BOOT, "BIOS boot partition"),
    ("bc13c2ff-59e6-4262-a352-b275fd6f7172", "Linux extended boot partition"),
    ("4f68bce3-e8cd-4db1-96e7-fbcaf984b709", "Linux root partition"),
    ("44479540-f297-41b2-9af7-d131d5f0458a", "Linux root partition"),
    ("b921b045-1df0-41c3-af44-4c6f280d3fae", "Linux root partition"),
    ("8484680c-9521-48c6-9c11-b0720656f69e", "Linux /usr partition"),
    ("de94bba4-06d1-4d40-a16a-bfd50179d6ac", "Windows recovery partition"),
    ("0x27", "Windows recovery partition"),
    ("fe3a2a5d-4f32-41a7-b725-accc3285a309", "ChromeOS kernel partition"),
];
/// File system labels and partition names that installers give to boot and system partitions (compared without case).
const SYSTEM_LABELS: &[&str] = &["efi", "esp", "efi system partition", "uefi", "boot", "bootfs", "system", "system reserved", "system-boot", "recovery", "root", "rootfs", "cloudimg-rootfs"];

/// A source of facts: read, absent by design, or not readable.
#[derive(Clone, Debug, PartialEq)]
pub enum Source<T> {
    Read(T),
    Absent,
    Unreadable,
}

/// The boot entry the firmware started this system from.
#[derive(Clone, Debug, PartialEq)]
pub enum Boot {
    /// The system was not started through UEFI.
    Bios,
    Partition(String),
    /// Storage the entry names without a partition.
    Unnamed,
    /// A network or firmware volume entry.
    Elsewhere,
    Unreadable,
}

/// A whole disk, partition or stacked device, with udev's facts about it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Node {
    pub name: String,
    /// The disk this node is or is on.
    pub disk: String,
    pub partition: bool,
    pub devno: String,
    /// `/dev/...` links udev made for it.
    pub links: Vec<String>,
    /// udev has a record of the node. Without one its type and content are unknown.
    pub known: bool,
    pub parttype: String,
    pub partuuid: String,
    pub partlabel: String,
    /// The MBR boot flag is set.
    pub active: bool,
    pub fstype: String,
    pub label: String,
    pub uuid: String,
}

#[derive(Clone, Debug)]
pub struct Facts {
    pub nodes: Vec<Node>,
    pub fstab: Source<String>,
    pub cmdline: Source<String>,
    pub boot: Boot,
    pub mount_points: BTreeSet<String>,
    /// Names of the imported ZFS pools and UUIDs of the mounted btrfs file systems. `None`: the list could not be read.
    pub zfs_pools: Option<Vec<String>>,
    pub btrfs: Option<Vec<String>>,
}

/// The device path's hard drive node (UEFI 2.10, 10.3.5.1). The variable starts with 4 attribute bytes, then EFI_LOAD_OPTION:
/// attributes (4), device path length (2), description (UTF-16, NUL ended), device path.
pub fn boot_entry(variable: &[u8]) -> Boot {
    let le16 = |at: usize| variable.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let parse = || -> Option<Boot> {
        let length = le16(8)? as usize;
        let mut at = 10;
        while le16(at)? != 0 {
            at += 2;
        }
        at += 2;
        let end = at + length;
        if end > variable.len() {
            return None;
        }
        let mut elsewhere = false;
        while at + 4 <= end {
            let (kind, sub, size) = (variable[at], variable[at + 1], le16(at + 2)? as usize);
            if size < 4 || at + size > end {
                return None;
            }
            if kind == 0x7f && sub == 0xff {
                break;
            }
            if kind == 4 && sub == 1 {
                if size < 42 {
                    return None;
                }
                let sig = &variable[at + 24..at + 40];
                let hex = |b: &mut dyn Iterator<Item = &u8>| b.map(|x| format!("{x:02x}")).collect::<String>();
                return match variable[at + 41] {
                    2 => Some(Boot::Partition(format!(
                        "{}-{}-{}-{}-{}",
                        hex(&mut sig[0..4].iter().rev()),
                        hex(&mut sig[4..6].iter().rev()),
                        hex(&mut sig[6..8].iter().rev()),
                        hex(&mut sig[8..10].iter()),
                        hex(&mut sig[10..16].iter())
                    ))),
                    1 => {
                        let number = u32::from_le_bytes(variable[at + 4..at + 8].try_into().ok()?);
                        Some(Boot::Partition(format!("{}-{number:02x}", hex(&mut sig[0..4].iter().rev()))))
                    }
                    _ => None,
                };
            }
            if (kind == 3 && matches!(sub, 0x0b..=0x0d | 0x18)) || (kind == 4 && matches!(sub, 6 | 7)) {
                elsewhere = true;
            }
            at += size;
        }
        Some(if elsewhere { Boot::Elsewhere } else { Boot::Unnamed })
    };
    parse().unwrap_or(Boot::Unreadable)
}

/// `\040` in fstab and mount tables, `\x20` in udev's values.
fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let code = (b[i] == b'\\').then(|| s.get(i + 1..i + 4)).flatten();
        let byte = code.and_then(|c| match c.strip_prefix('x') {
            Some(h) => u8::from_str_radix(h, 16).ok(),
            None => u8::from_str_radix(c, 8).ok(),
        });
        match byte {
            Some(v) => {
                out.push(v);
                i += 4;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The nodes a device reference names; `None` when it does not name a block device (a network share, a pseudo file system).
fn named<'a>(spec: &str, nodes: &'a [Node]) -> Option<Vec<&'a Node>> {
    let mut text = spec.replace(['"', '\''], "");
    for (folder, tag) in [("uuid", "UUID"), ("partuuid", "PARTUUID"), ("label", "LABEL"), ("partlabel", "PARTLABEL")] {
        if let Some(rest) = text.strip_prefix(&format!("/dev/disk/by-{folder}/")) {
            text = format!("{tag}={}", unescape(rest));
            break;
        }
    }
    if let Some((key, value)) = text.split_once('=') {
        let field: fn(&Node) -> &String = match key.to_ascii_uppercase().as_str() {
            "UUID" => |n| &n.uuid,
            "PARTUUID" => |n| &n.partuuid,
            "LABEL" => |n| &n.label,
            "PARTLABEL" => |n| &n.partlabel,
            _ => return None,
        };
        let exact = key.to_ascii_uppercase().ends_with("LABEL");
        return Some(nodes.iter().filter(|n| !field(n).is_empty() && if exact { field(n) == value } else { field(n).eq_ignore_ascii_case(value) }).collect());
    }
    if text.split_once(':').is_some_and(|(a, b)| a.parse::<u32>().is_ok() && b.parse::<u32>().is_ok()) {
        return Some(nodes.iter().filter(|n| n.devno == text).collect());
    }
    let name = text.strip_prefix("/dev/")?;
    Some(nodes.iter().filter(|n| n.name == name || n.links.contains(&text)).collect())
}

/// What a pool or array member is, by udev's file system type.
fn pool_kind(fstype: &str) -> Option<&'static str> {
    Some(match fstype {
        "zfs_member" => "ZFS pool member",
        "linux_raid_member" => "md RAID member",
        "LVM2_member" | "LVM1_member" => "LVM physical volume",
        "bcache" => "bcache device",
        "bcachefs" => "bcachefs member",
        "ceph_bluestore" => "Ceph OSD",
        "VMFS_volume_member" => "VMware VMFS member",
        "btrfs" => "btrfs file system",
        "mpath_member" => "multipath member",
        "drbd" | "drbdmanage_control_volume" => "DRBD device",
        "stratis" => "Stratis pool member",
        t if t.ends_with("_raid_member") => "RAID set member",
        _ => return None,
    })
}

/// Why `disk` may be a disk this system starts or runs from. Empty: it is clear of it.
pub fn system_use(disk: &str, facts: &Facts) -> Vec<String> {
    let nodes = &facts.nodes;
    let mine: Vec<&Node> = nodes.iter().filter(|n| n.disk == disk).collect();
    let mut out = Vec::new();
    if mine.is_empty() {
        return vec![format!("{disk} is not in the list of block devices, so its use by the system is unknown")];
    }
    // A disk with no partition and no recognised content cannot hold a boot or system partition.
    if mine.len() == 1 && mine[0].known && mine[0].fstype.is_empty() {
        return out;
    }
    out.extend(mine.iter().filter(|n| !n.known).map(|n| format!("the type and content of /dev/{} could not be read, so use by the system cannot be ruled out", n.name)));
    let on_disk = |n: &Node| n.disk == disk;
    // A btrfs file system over several disks shares one UUID: naming one member names all.
    let members = |found: Vec<&Node>| -> Vec<Node> {
        let shared: BTreeSet<&str> = found.iter().filter(|n| n.fstype == "btrfs" && !n.uuid.is_empty()).map(|n| n.uuid.as_str()).collect();
        nodes.iter().filter(|n| found.iter().any(|f| f.name == n.name) || shared.contains(n.uuid.as_str())).cloned().collect()
    };
    let mut startup: BTreeSet<String> = BTreeSet::new();
    let unmatched = |what: String, out: &mut Vec<String>| out.push(format!("{what} matches no listed partition, so it cannot be ruled out that it is on this disk"));

    match &facts.fstab {
        Source::Read(text) => {
            for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
                let mut cols = line.split_whitespace();
                let (Some(spec), Some(target)) = (cols.next(), cols.next()) else { continue };
                let target = unescape(target);
                let target = if target.len() > 1 { target.trim_end_matches('/') } else { &target };
                let Some(found) = named(&unescape(spec), nodes) else { continue };
                let none = found.is_empty();
                let all = members(found);
                startup.extend(all.iter().map(|n| n.name.clone()));
                if !SYSTEM_MOUNTS.contains(&target) {
                    continue;
                }
                out.extend(all.iter().filter(|n| on_disk(n)).map(|n| format!("/dev/{} is named in /etc/fstab for {target}", n.name)));
                if none && !facts.mount_points.contains(target) {
                    unmatched(format!("the /etc/fstab entry for {target}"), &mut out);
                }
            }
        }
        Source::Absent => {}
        Source::Unreadable => out.push("/etc/fstab could not be read, so use by the system cannot be ruled out".into()),
    }
    match &facts.cmdline {
        Source::Read(text) => {
            if let Some(found) = text.split_whitespace().find_map(|w| w.strip_prefix("resume=")).and_then(|spec| named(spec, nodes)) {
                if found.is_empty() {
                    unmatched("the resume= device on the kernel command line".into(), &mut out);
                }
                out.extend(members(found).iter().filter(|n| on_disk(n)).map(|n| format!("/dev/{} is the hibernation device on the kernel command line", n.name)));
            }
        }
        // Every Linux system has it.
        Source::Absent | Source::Unreadable => out.push("/proc/cmdline could not be read, so use by the system cannot be ruled out".into()),
    }
    match &facts.boot {
        Boot::Partition(id) => {
            let found: Vec<&Node> = nodes.iter().filter(|n| n.partuuid.eq_ignore_ascii_case(id)).collect();
            out.extend(found.iter().filter(|n| on_disk(n)).map(|n| format!("/dev/{} holds the boot entry the firmware started this system from", n.name)));
            if found.is_empty() && mine.iter().any(|n| n.partition && n.partuuid.is_empty()) {
                out.push("the partition of the firmware's boot entry matches no listed partition, and this disk has a partition without a readable identifier".into());
            }
        }
        Boot::Unnamed => {
            if mine.iter().any(|n| n.fstype == "vfat" || (n.partition && (n.parttype.is_empty() || n.parttype == ESP || n.parttype == "0xef"))) {
                out.push("the firmware's boot entry names no partition, so it cannot be ruled out that the system started from this disk".into());
            }
        }
        Boot::Bios => out.extend(mine.iter().filter(|n| n.partition).filter_map(|n| {
            let what = match n.parttype.as_str() {
                BIOS_BOOT => "is a BIOS boot partition",
                "" => "has no readable partition type",
                _ if n.active => "is marked as the active (boot) partition",
                _ => return None,
            };
            Some(format!("/dev/{} {what} and this system was not started through UEFI, so it cannot be ruled out that it starts from it", n.name))
        })),
        Boot::Elsewhere => {}
        Boot::Unreadable => out.push("the firmware's boot entry could not be read, so it cannot be ruled out that the system started from this disk".into()),
    }
    for n in mine {
        let Some(kind) = pool_kind(&n.fstype) else { continue };
        let named_at_start = startup.contains(&n.name) || (!n.uuid.is_empty() && nodes.iter().any(|o| o.uuid == n.uuid && startup.contains(&o.name)));
        let doubt = match n.fstype.as_str() {
            "zfs_member" => match &facts.zfs_pools {
                Some(_) if n.label.is_empty() => Some("its pool name could not be read"),
                Some(pools) if pools.contains(&n.label) => Some("its pool is imported on this system"),
                Some(_) => named_at_start.then_some("this system names it at startup"),
                None => Some("the list of imported pools could not be read"),
            },
            "btrfs" => match &facts.btrfs {
                _ if n.uuid.is_empty() => Some("its file system could not be identified"),
                Some(mounted) => mounted.contains(&n.uuid).then_some("its file system is mounted on this system"),
                None => Some("the list of mounted btrfs file systems could not be read"),
            },
            _ => Some("whether this system uses it cannot be told"),
        };
        if let Some(why) = doubt {
            out.push(format!("/dev/{} is a {kind} and {why}", n.name));
        }
    }
    let mut seen = BTreeSet::new();
    out.retain(|r| seen.insert(r.clone()));
    out
}

/// The partitions of `disk` that hold what some system starts or runs from, or whose kind cannot be told, by partition type,
/// boot flag, label and content. For an erase, which takes no file system: an empty data partition passes.
pub fn system_partitions(disk: &str, facts: &Facts) -> Vec<String> {
    let mut out = Vec::new();
    for n in facts.nodes.iter().filter(|n| n.disk == disk && n.partition) {
        let dev = format!("/dev/{}", n.name);
        if !n.known || n.parttype.is_empty() {
            out.push(format!("the type of partition {dev} could not be read, so it cannot be ruled out that it is a boot or system partition"));
            continue;
        }
        if let Some((_, what)) = SYSTEM_TYPES.iter().find(|(t, _)| n.parttype.eq_ignore_ascii_case(t)) {
            out.push(format!("{dev} has the partition type \"{what}\""));
        } else if n.active {
            out.push(format!("{dev} is marked as the active (boot) partition"));
        } else if let Some(l) = [&n.label, &n.partlabel].into_iter().find(|l| SYSTEM_LABELS.iter().any(|s| l.trim().eq_ignore_ascii_case(s))) {
            out.push(format!("{dev} is labeled \"{l}\", a name used for boot and system partitions"));
        } else if !n.fstype.is_empty() {
            out.push(format!("{dev} holds a {} file system or volume", n.fstype));
        }
    }
    out
}

/// One udev database record (`/run/udev/data/b<major>:<minor>`): `E:KEY=value` properties and `S:` links.
fn udev_record(text: &str, node: &mut Node) {
    let mut props: BTreeMap<&str, &str> = BTreeMap::new();
    for line in text.lines() {
        if let Some(link) = line.strip_prefix("S:") {
            node.links.push(format!("/dev/{link}"));
        } else if let Some((k, v)) = line.strip_prefix("E:").and_then(|e| e.split_once('=')) {
            props.insert(k, v);
        }
    }
    let get = |keys: &[&str]| keys.iter().find_map(|k| props.get(k)).map(|v| unescape(v)).unwrap_or_default();
    node.known = true;
    node.fstype = get(&["ID_FS_TYPE"]);
    node.label = get(&["ID_FS_LABEL_ENC", "ID_FS_LABEL"]);
    node.uuid = get(&["ID_FS_UUID_ENC", "ID_FS_UUID"]);
    if node.partition {
        node.parttype = get(&["ID_PART_ENTRY_TYPE"]).to_ascii_lowercase();
        node.partuuid = get(&["ID_PART_ENTRY_UUID"]).to_ascii_lowercase();
        node.partlabel = get(&["ID_PART_ENTRY_NAME"]);
        node.active = get(&["ID_PART_ENTRY_SCHEME"]) == "dos" && get(&["ID_PART_ENTRY_FLAGS"]) == "0x80";
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use std::io::ErrorKind;
    use std::path::Path;

    const EFI_GLOBAL: &str = "8be4df61-93ca-11d2-aa0d-00e098032b8c";

    fn source(path: &Path) -> Source<String> {
        match std::fs::read(path) {
            Ok(b) => Source::Read(String::from_utf8_lossy(&b).into_owned()),
            Err(e) if e.kind() == ErrorKind::NotFound => Source::Absent,
            Err(_) => Source::Unreadable,
        }
    }
    /// The names in a folder; empty when the folder is absent (the module is not loaded), `None` when it cannot be read.
    fn names(dir: &Path) -> Option<Vec<String>> {
        match std::fs::read_dir(dir) {
            Ok(rd) => rd.map(|e| e.ok().map(|e| e.file_name().to_string_lossy().into_owned())).collect(),
            Err(e) if e.kind() == ErrorKind::NotFound => Some(Vec::new()),
            Err(_) => None,
        }
    }
    fn boot(sys: &Path) -> Boot {
        let efi = sys.join("firmware/efi");
        match efi.try_exists() {
            Ok(false) => return Boot::Bios,
            Err(_) => return Boot::Unreadable,
            Ok(true) => {}
        }
        let var = |name: &str| std::fs::read(efi.join(format!("efivars/{name}-{EFI_GLOBAL}"))).ok();
        let Some(number) = var("BootCurrent").and_then(|b| b.get(4..6).map(|n| u16::from_le_bytes([n[0], n[1]]))) else { return Boot::Unreadable };
        var(&format!("Boot{number:04X}")).map_or(Boot::Unreadable, |v| boot_entry(&v))
    }

    /// Reads the facts below `root` (`/etc`, `/run`), `sys` and `proc_fs`. Production passes `/`, `/sys` and `/proc`.
    pub fn read_facts(root: &Path, sys: &Path, proc_fs: &Path) -> Result<Facts, String> {
        let block = sys.join("block");
        let disks = std::fs::read_dir(&block).map_err(|e| format!("could not list {}: {e}", block.display()))?;
        let mut nodes = Vec::new();
        let mut add = |name: String, disk: &str, partition: bool, dir: &Path| {
            let mut n = Node { name, disk: disk.to_string(), partition, ..Default::default() };
            n.devno = std::fs::read_to_string(dir.join("dev")).unwrap_or_default().trim().to_string();
            if !n.devno.is_empty() {
                if let Ok(b) = std::fs::read(root.join("run/udev/data").join(format!("b{}", n.devno))) {
                    udev_record(&String::from_utf8_lossy(&b), &mut n);
                }
            }
            nodes.push(n);
        };
        for d in disks {
            let d = d.map_err(|e| format!("could not list {}: {e}", block.display()))?;
            let disk = d.file_name().to_string_lossy().into_owned();
            add(disk.clone(), &disk, false, &d.path());
            let parts = std::fs::read_dir(d.path()).map_err(|e| format!("could not list {}: {e}", d.path().display()))?;
            for p in parts {
                let p = p.map_err(|e| format!("could not list {}: {e}", d.path().display()))?;
                if p.path().join("partition").exists() {
                    add(p.file_name().to_string_lossy().into_owned(), &disk, true, &p.path());
                }
            }
        }
        let mountinfo = std::fs::read(proc_fs.join("self/mountinfo")).map_err(|e| format!("could not read the mount table: {e}"))?;
        let mount_points = String::from_utf8_lossy(&mountinfo).lines().filter_map(|l| l.split_whitespace().nth(4)).map(unescape).collect();
        Ok(Facts {
            nodes,
            fstab: source(&root.join("etc/fstab")),
            cmdline: source(&proc_fs.join("cmdline")),
            boot: boot(sys),
            mount_points,
            zfs_pools: names(&proc_fs.join("spl/kstat/zfs")),
            btrfs: names(&sys.join("fs/btrfs")),
        })
    }
}
#[cfg(target_os = "linux")]
pub use linux::read_facts;

#[cfg(test)]
mod tests {
    use super::*;

    fn disk(name: &str) -> Node {
        Node { name: name.into(), disk: name.into(), known: true, ..Default::default() }
    }
    fn part(disk: &str, n: u32, parttype: &str) -> Node {
        Node { name: format!("{disk}p{n}"), disk: disk.into(), partition: true, known: true, parttype: parttype.into(), partuuid: format!("{disk}-uuid-{n}"), ..Default::default() }
    }
    const DATA: &str = "0fc63daf-8483-4772-8e79-3d69d8477de4";
    /// The running system on nvme0n1, a second disk nvme1n1 with one empty data partition, a blank nvme2n1.
    fn facts() -> Facts {
        let mut root = part("nvme0n1", 2, DATA);
        root.uuid = "root-fs".into();
        root.fstype = "ext4".into();
        Facts {
            nodes: vec![disk("nvme0n1"), part("nvme0n1", 1, ESP), root, disk("nvme1n1"), part("nvme1n1", 1, DATA), disk("nvme2n1")],
            fstab: Source::Read("# comment\nUUID=root-fs / ext4 defaults 0 1\nPARTUUID=nvme0n1-uuid-1 /boot/efi vfat umask=0077 0 1\n".into()),
            cmdline: Source::Read("root=UUID=root-fs ro quiet".into()),
            boot: Boot::Partition("nvme0n1-uuid-1".into()),
            mount_points: ["/", "/boot/efi"].iter().map(|s| s.to_string()).collect(),
            zfs_pools: Some(vec![]),
            btrfs: Some(vec![]),
        }
    }

    #[test]
    fn a_plain_data_disk_and_a_blank_disk_are_clear_and_the_running_system_is_not() {
        let f = facts();
        for d in ["nvme1n1", "nvme2n1"] {
            assert_eq!((system_use(d, &f), system_partitions(d, &f)), (vec![], vec![]), "{d}");
        }
        let why = system_use("nvme0n1", &f).join("; ");
        assert!(why.contains("/dev/nvme0n1p2 is named in /etc/fstab for /") && why.contains("holds the boot entry"), "{why}");
        assert!(system_use("nvme9n1", &f)[0].contains("not in the list"));
    }

    #[test]
    fn a_second_disk_with_a_boot_efi_or_system_partition_is_named_with_the_reason() {
        for (t, word) in [(ESP, "EFI system partition"), ("0xef", "EFI system partition"), (BIOS_BOOT, "BIOS boot"), ("4F68BCE3-E8CD-4DB1-96E7-FBCAF984B709", "Linux root")] {
            let mut f = facts();
            f.nodes[4].parttype = t.into();
            let why = system_partitions("nvme1n1", &f).join("; ");
            assert!(why.contains("/dev/nvme1n1p1 has the partition type") && why.contains(word), "{t}: {why}");
        }
        for label in ["EFI", "System Reserved", "boot"] {
            let mut f = facts();
            f.nodes[4].label = label.into();
            assert!(system_partitions("nvme1n1", &f)[0].contains(label));
            f.nodes[4].label = String::new();
            f.nodes[4].partlabel = label.into();
            assert!(system_partitions("nvme1n1", &f)[0].contains(label));
        }
        let mut f = facts();
        f.nodes[4].active = true;
        assert!(system_partitions("nvme1n1", &f)[0].contains("active (boot)"));
        let mut f = facts();
        f.nodes[4].fstype = "BitLocker".into();
        assert!(system_partitions("nvme1n1", &f)[0].contains("BitLocker"));
    }

    #[test]
    fn an_unknown_partition_refuses() {
        let mut f = facts();
        f.nodes[4].known = false;
        assert!(system_partitions("nvme1n1", &f)[0].contains("could not be read"));
        assert!(system_use("nvme1n1", &f)[0].contains("/dev/nvme1n1p1 could not be read"));
        let mut f = facts();
        f.nodes[5].known = false;
        assert!(system_use("nvme2n1", &f)[0].contains("/dev/nvme2n1 could not be read"), "a disk without a record is not known to be blank");
        let mut f = facts();
        f.nodes[4].parttype = String::new();
        assert!(system_partitions("nvme1n1", &f)[0].contains("could not be read"));
    }

    #[test]
    fn an_unmounted_partition_named_in_fstab_the_command_line_or_the_boot_entry_refuses() {
        let with = |line: &str| {
            let mut f = facts();
            f.nodes[4].uuid = "ABCD-1234".into();
            f.nodes[4].label = "my boot".into();
            f.nodes[4].devno = "259:5".into();
            f.nodes[4].links = vec!["/dev/disk/by-id/nvme-x-part1".into()];
            f.fstab = Source::Read(line.into());
            system_use("nvme1n1", &f).join("; ")
        };
        for spec in ["UUID=abcd-1234", "LABEL=my\\040boot", "PARTUUID=NVME1N1-uuid-1", "/dev/nvme1n1p1", "/dev/disk/by-uuid/ABCD-1234", "/dev/disk/by-id/nvme-x-part1", "\"UUID=ABCD-1234\""] {
            assert!(with(&format!("{spec} /boot ext4 noauto 0 0")).contains("/dev/nvme1n1p1 is named in /etc/fstab for /boot"), "{spec}");
        }
        assert_eq!(with("UUID=ABCD-1234 /data ext4 noauto 0 0"), "", "a data mount is not a system use");
        assert_eq!(with("server:/share /home nfs defaults 0 0"), "");
        assert!(with("UUID=gone /boot ext4 noauto 0 0").contains("matches no listed partition"));
        assert_eq!(with("UUID=gone / ext4 defaults 0 0"), "", "/ is mounted, so its entry needs no match");
        let mut f = facts();
        f.cmdline = Source::Read("quiet resume=PARTUUID=nvme1n1-uuid-1".into());
        assert!(system_use("nvme1n1", &f)[0].contains("hibernation"));
        let mut f = facts();
        f.boot = Boot::Partition("nvme1n1-uuid-1".into());
        assert!(system_use("nvme1n1", &f)[0].contains("boot entry"));
    }

    #[test]
    fn what_cannot_be_read_refuses_a_disk_with_partitions_and_leaves_a_blank_disk_clear() {
        for i in 0..4 {
            let mut f = facts();
            match i {
                0 => f.fstab = Source::Unreadable,
                1 => f.cmdline = Source::Absent,
                2 => f.boot = Boot::Unreadable,
                _ => {
                    f.boot = Boot::Unnamed;
                    f.nodes[4].parttype = ESP.into();
                }
            }
            assert_eq!(system_use("nvme1n1", &f).len(), 1, "case {i}");
            assert!(system_use("nvme2n1", &f).is_empty(), "case {i}");
        }
        let mut f = facts();
        f.fstab = Source::Absent;
        assert!(system_use("nvme1n1", &f).is_empty(), "no fstab is not unreadable");
        f.boot = Boot::Bios;
        assert!(system_use("nvme1n1", &f).is_empty());
        f.nodes[4].parttype = BIOS_BOOT.into();
        assert!(system_use("nvme1n1", &f)[0].contains("BIOS boot"));
        f.nodes[4].parttype = String::new();
        assert!(system_use("nvme1n1", &f)[0].contains("no readable partition type"));
        f.nodes[4].parttype = "0x83".into();
        f.nodes[4].active = true;
        assert!(system_use("nvme1n1", &f)[0].contains("active (boot)"));
    }

    #[test]
    fn pool_and_array_members_refuse_unless_shown_free() {
        let with = |fstype: &str, edit: &dyn Fn(&mut Facts)| {
            let mut f = facts();
            f.nodes[4].fstype = fstype.into();
            f.nodes[4].label = "tank".into();
            f.nodes[4].uuid = "u1".into();
            edit(&mut f);
            system_use("nvme1n1", &f)
        };
        assert!(with("zfs_member", &|_| {}).is_empty());
        assert!(with("zfs_member", &|f| f.zfs_pools = Some(vec!["tank".into()]))[0].contains("imported"));
        assert_eq!(with("zfs_member", &|f| f.zfs_pools = None).len(), 1);
        assert!(with("btrfs", &|_| {}).is_empty());
        assert!(with("btrfs", &|f| f.btrfs = Some(vec!["u1".into()]))[0].contains("mounted"));
        assert_eq!(with("LVM2_member", &|_| {}).len(), 1);
        assert_eq!(with("isw_raid_member", &|_| {}).len(), 1);
    }

    #[test]
    fn the_boot_entry_is_read_from_the_efi_variable() {
        let entry = |nodes: &[u8]| {
            let mut v = vec![7, 0, 0, 0, 1, 0, 0, 0];
            v.extend((nodes.len() as u16).to_le_bytes());
            v.extend("Linux\0".encode_utf16().flat_map(u16::to_le_bytes));
            v.extend(nodes);
            v
        };
        let mut hd = vec![4, 1, 42, 0, 1, 0, 0, 0];
        hd.extend([0u8; 16]);
        hd.extend([0x28, 0x73, 0x2a, 0xc1, 0x1f, 0xf8, 0xd2, 0x11, 0xba, 0x4b, 0x00, 0xa0, 0xc9, 0x3e, 0xc9, 0x3b]);
        hd.extend([2, 2]);
        assert_eq!(boot_entry(&entry(&hd)), Boot::Partition(ESP.into()));
        let mut mbr = hd.clone();
        mbr[40] = 1;
        mbr[41] = 1;
        assert_eq!(boot_entry(&entry(&mbr)), Boot::Partition("c12a7328-01".into()));
        assert_eq!(boot_entry(&entry(&[3, 0x17, 4, 0, 0x7f, 0xff, 4, 0])), Boot::Unnamed);
        assert_eq!(boot_entry(&entry(&[3, 0x0b, 4, 0, 0x7f, 0xff, 4, 0])), Boot::Elsewhere);
        assert_eq!(boot_entry(&entry(&hd[..20])), Boot::Unreadable);
        for cut in 0..entry(&hd).len() {
            assert_eq!(boot_entry(&entry(&hd)[..cut]), Boot::Unreadable, "cut at {cut}");
        }
    }

    #[test]
    fn a_udev_record_gives_the_type_labels_and_links() {
        let mut n = Node { partition: true, ..Default::default() };
        udev_record("S:disk/by-label/my\\x20boot\nE:ID_FS_TYPE=vfat\nE:ID_FS_LABEL=my_boot\nE:ID_FS_LABEL_ENC=my\\x20boot\nE:ID_PART_ENTRY_TYPE=C12A7328-F81F-11D2-BA4B-00A0C93EC93B\nE:ID_PART_ENTRY_NAME=EFI\\x20System\nE:ID_PART_ENTRY_UUID=AB\nE:ID_PART_ENTRY_SCHEME=gpt\n", &mut n);
        assert_eq!((n.known, n.parttype.as_str(), n.partuuid.as_str(), n.label.as_str(), n.partlabel.as_str(), n.fstype.as_str(), n.active), (true, ESP, "ab", "my boot", "EFI System", "vfat", false));
        assert_eq!(n.links, ["/dev/disk/by-label/my\\x20boot"]);
        udev_record("E:ID_PART_ENTRY_SCHEME=dos\nE:ID_PART_ENTRY_FLAGS=0x80\nE:ID_PART_ENTRY_TYPE=0x7\n", &mut n);
        assert!(n.active && n.parttype == "0x7");
    }
}
