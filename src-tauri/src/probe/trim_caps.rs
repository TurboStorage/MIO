//! Pre-flight TRIM/discard capability decision. Pure inputs only: this module parses what the OS and the device
//! report (a Windows DEVICE_TRIM_DESCRIPTOR, a Linux mountinfo line, `systemctl is-enabled` output) and turns the
//! reported facts into a verdict. It never opens a device and never sends a TRIM. Reads of trimmed blocks are a note
//! on a Ready verdict, never a refusal and never a ranking change.

/// What a device returns for a read of a trimmed (deallocated) block, from the DLFEAT field of Identify Namespace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeallocRead {
    /// The device does not report a deallocated read value.
    NotReported,
    /// Reads of deallocated blocks return zeroes.
    Zeroes,
    /// Reads of deallocated blocks return ones.
    Ones,
}

/// Facts gathered before a run. `None` means the fact could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrimInputs {
    /// Windows StorageDeviceTrimProperty TrimEnabled, or Linux discard_max_bytes > 0.
    pub os_trim_enabled: Option<bool>,
    /// NVMe ONCS bit 2 (Dataset Management, which carries deallocate).
    pub oncs_dsm: Option<bool>,
    /// NVMe DLFEAT read behaviour for deallocated blocks.
    pub dlfeat_read: Option<DeallocRead>,
    /// Discard granularity in bytes, when reported.
    pub discard_granularity: Option<u64>,
    /// True when the target is a RAM disk.
    pub is_ram_disk: bool,
    /// True when the target is a file rather than a raw device.
    pub is_file_target: bool,
}

/// The pre-flight decision. `Ready` carries a note on what reads of trimmed blocks return.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrimVerdict {
    Ready { note: String },
    Refuse(String),
    Unknown(String),
}

/// Parses a DEVICE_TRIM_DESCRIPTOR from IOCTL_STORAGE_QUERY_PROPERTY (StorageDeviceTrimProperty). Layout: Version u32
/// at 0, Size u32 at 4, TrimEnabled BOOLEAN (u8) at 8. Little-endian. None when the buffer or the reported Size is
/// shorter than 9 bytes.
pub fn parse_trim_property(d: &[u8]) -> Option<bool> {
    if d.len() < 9 {
        return None;
    }
    let size = u32::from_le_bytes([d[4], d[5], d[6], d[7]]);
    if size < 9 {
        return None;
    }
    Some(d[8] != 0)
}

/// Reads a /proc/self/mountinfo line. Field 6 (index 5) holds the mount options; after the " - " separator come the
/// fstype, the source and the super options. True when either option list has a `discard` entry, false when neither
/// does, None when the line is malformed or the super options cannot be located while field 6 has no discard.
pub fn parse_mount_discard(mountinfo_line: &str) -> Option<bool> {
    let toks: Vec<&str> = mountinfo_line.split_whitespace().collect();
    if toks.len() < 6 {
        return None;
    }
    let has_discard = |list: &str| list.split(',').any(|o| o == "discard");
    if has_discard(toks[5]) {
        return Some(true);
    }
    let dash = toks.iter().position(|t| *t == "-")?;
    let super_opts = toks.get(dash + 3)?;
    Some(has_discard(super_opts))
}

/// Reads `systemctl is-enabled fstrim.timer` output. "enabled" is true; "disabled", "masked" and "static" are false;
/// anything else is None.
pub fn parse_fstrim_timer(systemctl_is_enabled_output: &str) -> Option<bool> {
    match systemctl_is_enabled_output.trim() {
        "enabled" => Some(true),
        "disabled" | "masked" | "static" => Some(false),
        _ => None,
    }
}

/// The TRIM verdict as one line for a run record: the kind, then the text.
pub fn verdict_label(v: &TrimVerdict) -> String {
    match v {
        TrimVerdict::Ready { note } => format!("ready: {note}"),
        TrimVerdict::Refuse(why) => format!("refuse: {why}"),
        TrimVerdict::Unknown(why) => format!("unknown: {why}"),
    }
}

/// The mount `discard` state for one block device across every mountinfo line whose source is `/dev/<dev>` or one of
/// its partitions (`/dev/<dev>p<N>`). True if any such mount has `discard`, false if mounts exist and none does, None
/// when no mount of the device is listed. Read from `/proc/self/mountinfo` text only.
pub fn mount_discard_for_device(mountinfo: &str, dev: &str) -> Option<bool> {
    let mut found: Option<bool> = None;
    for line in mountinfo.lines() {
        let toks: Vec<&str> = line.split_whitespace().collect();
        let Some(dash) = toks.iter().position(|t| *t == "-") else { continue };
        let Some(src) = toks.get(dash + 2).and_then(|s| s.strip_prefix("/dev/")) else { continue };
        // A partition is `<dev>N` for sd-style names (sda1) and `<dev>pN` when the disk name ends in a digit (nvme1n1p2).
        let digits = |n: &str| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit());
        let is_device = match src.strip_prefix(dev) {
            Some("") => true,
            Some(rest) if dev.ends_with(|c: char| c.is_ascii_digit()) => rest.strip_prefix('p').is_some_and(digits),
            Some(rest) => digits(rest),
            None => false,
        };
        if is_device {
            if let Some(d) = parse_mount_discard(line) {
                found = Some(found.unwrap_or(false) || d);
            }
        }
    }
    found
}

fn read_note(r: Option<DeallocRead>) -> &'static str {
    match r {
        Some(DeallocRead::Zeroes) => "reads of trimmed blocks return zeroes",
        Some(DeallocRead::Ones) => "reads of trimmed blocks return ones",
        Some(DeallocRead::NotReported) => "reads of trimmed blocks are undefined; counted as a note",
        None => "reads of trimmed blocks are undefined (DLFEAT not read); counted as a note",
    }
}

/// The pre-flight TRIM decision. A RAM disk is Ready unless the OS says TRIM is off. Elsewhere, an explicit refusal
/// from the OS or the controller (Some(false)) refuses the run; when neither the OS nor the controller says anything
/// the verdict is Unknown; otherwise it is Ready. Reads of trimmed blocks never change the verdict, only the note.
pub fn trim_verdict(i: &TrimInputs) -> TrimVerdict {
    if i.is_ram_disk {
        if i.os_trim_enabled == Some(false) {
            return TrimVerdict::Refuse("the OS reports TRIM disabled on this RAM disk".into());
        }
        return TrimVerdict::Ready { note: format!("RAM disk: {}", read_note(i.dlfeat_read)) };
    }
    if i.os_trim_enabled == Some(false) {
        return TrimVerdict::Refuse("the OS reports TRIM disabled for this device".into());
    }
    if i.oncs_dsm == Some(false) {
        return TrimVerdict::Refuse("the controller does not support Dataset Management (ONCS bit 2 is clear), so no deallocate".into());
    }
    if i.os_trim_enabled.is_none() && i.oncs_dsm.is_none() {
        return TrimVerdict::Unknown("neither the OS TRIM property nor ONCS could be read".into());
    }
    TrimVerdict::Ready { note: read_note(i.dlfeat_read).to_string() }
}

/// Running totals for TRIM operations in one row: count, bytes trimmed, total and worst latency in nanoseconds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TrimStats {
    pub ops: u64,
    pub bytes: u64,
    pub total_ns: u64,
    pub max_ns: u64,
}

impl TrimStats {
    /// Adds one TRIM of `bytes` that took `ns` nanoseconds.
    pub fn record(&mut self, bytes: u64, ns: u64) {
        self.ops = self.ops.saturating_add(1);
        self.bytes = self.bytes.saturating_add(bytes);
        self.total_ns = self.total_ns.saturating_add(ns);
        self.max_ns = self.max_ns.max(ns);
    }

    /// TRIM operations per second over a wall-clock window of `wall_ns`. 0 when there are no ops or no window.
    pub fn iops(&self, wall_ns: u64) -> f64 {
        if self.ops == 0 || wall_ns == 0 {
            return 0.0;
        }
        self.ops as f64 * 1e9 / wall_ns as f64
    }

    /// Mean TRIM latency in microseconds. 0 when there are no ops.
    pub fn mean_us(&self) -> f64 {
        if self.ops == 0 {
            return 0.0;
        }
        self.total_ns as f64 / self.ops as f64 / 1000.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inputs() -> TrimInputs {
        TrimInputs {
            os_trim_enabled: Some(true),
            oncs_dsm: Some(true),
            dlfeat_read: Some(DeallocRead::Zeroes),
            discard_granularity: Some(4096),
            is_ram_disk: false,
            is_file_target: false,
        }
    }

    fn trim_prop(size: u32, enabled: u8) -> Vec<u8> {
        let mut v = vec![0u8; 12];
        v[0..4].copy_from_slice(&1u32.to_le_bytes());
        v[4..8].copy_from_slice(&size.to_le_bytes());
        v[8] = enabled;
        v
    }

    #[test]
    fn trim_property_reads_enabled_flag() {
        assert_eq!(parse_trim_property(&trim_prop(12, 1)), Some(true));
        assert_eq!(parse_trim_property(&trim_prop(12, 0)), Some(false));
        assert_eq!(parse_trim_property(&trim_prop(9, 1)), Some(true));
    }

    #[test]
    fn trim_property_rejects_short_buffer_or_size() {
        assert_eq!(parse_trim_property(&[]), None);
        assert_eq!(parse_trim_property(&trim_prop(12, 1)[..8]), None);
        assert_eq!(parse_trim_property(&trim_prop(8, 1)), None);
        assert_eq!(parse_trim_property(&trim_prop(0, 1)), None);
    }

    const PLAIN: &str = "36 35 98:0 /mnt1 /mnt2 rw,noatime shared:1 - ext4 /dev/root rw,errors=remount-ro";
    const SUPER: &str = "36 35 98:0 /mnt1 /mnt2 rw,noatime shared:1 - ext4 /dev/root rw,discard,errors=remount-ro";
    const FIELD6: &str = "36 35 98:0 /mnt1 /mnt2 rw,discard shared:1 - ext4 /dev/root rw";

    #[test]
    fn mount_discard_in_super_options() {
        assert_eq!(parse_mount_discard(SUPER), Some(true));
    }

    #[test]
    fn mount_discard_in_mount_options() {
        assert_eq!(parse_mount_discard(FIELD6), Some(true));
    }

    #[test]
    fn mount_discard_absent() {
        assert_eq!(parse_mount_discard(PLAIN), Some(false));
        assert_eq!(parse_mount_discard("29 23 0:26 / /proc rw,nosuid - proc proc rw"), Some(false));
    }

    #[test]
    fn mount_discard_needs_exact_option_name() {
        let line = "36 35 98:0 /m /n rw - ext4 /dev/x rw,nodiscard_x";
        assert_eq!(parse_mount_discard(line), Some(false));
    }

    #[test]
    fn mount_discard_malformed_is_none() {
        assert_eq!(parse_mount_discard(""), None);
        assert_eq!(parse_mount_discard("garbage line"), None);
        assert_eq!(parse_mount_discard("36 35 98:0 /m /n rw,ro"), None);
    }

    /// Two mountinfo lines: the whole NVMe disk mounted with discard, and a partition on the next disk without it.
    const MOUNTINFO: &str = "36 25 259:1 / / rw,relatime shared:1 - ext4 /dev/nvme1n1p2 rw,discard\n\
37 36 259:2 / /data rw,relatime shared:2 - ext4 /dev/nvme10n1p1 rw\n\
38 36 8:1 / /srv rw - xfs /dev/sda1 rw,discard\n";

    #[test]
    fn mount_discard_is_per_device_and_partition_aware() {
        assert_eq!(mount_discard_for_device(MOUNTINFO, "nvme1n1"), Some(true), "a partition of nvme1n1 has discard");
        assert_eq!(mount_discard_for_device(MOUNTINFO, "nvme10n1"), Some(false), "nvme10n1 is not nvme1n1 with a digit");
        assert_eq!(mount_discard_for_device(MOUNTINFO, "sda"), Some(true));
        assert_eq!(mount_discard_for_device(MOUNTINFO, "nvme2n1"), None, "no mount of this device is listed");
        assert_eq!(mount_discard_for_device(MOUNTINFO, "nvme1n"), None, "a prefix of a name is not the device");
    }

    #[test]
    fn trim_verdict_labels_name_the_kind() {
        assert_eq!(verdict_label(&TrimVerdict::Refuse("the OS reports TRIM disabled for this device".into())), "refuse: the OS reports TRIM disabled for this device");
        assert_eq!(verdict_label(&TrimVerdict::Ready { note: "reads of trimmed blocks return zeroes".into() }), "ready: reads of trimmed blocks return zeroes");
    }

    #[test]
    fn fstrim_timer_states() {
        assert_eq!(parse_fstrim_timer("enabled\n"), Some(true));
        assert_eq!(parse_fstrim_timer("disabled"), Some(false));
        assert_eq!(parse_fstrim_timer("masked"), Some(false));
        assert_eq!(parse_fstrim_timer("static\n"), Some(false));
        assert_eq!(parse_fstrim_timer("indirect"), None);
        assert_eq!(parse_fstrim_timer(""), None);
    }

    #[test]
    fn verdict_ready_with_zeroes_note() {
        match trim_verdict(&inputs()) {
            TrimVerdict::Ready { note } => assert_eq!(note, "reads of trimmed blocks return zeroes"),
            other => panic!("expected Ready, got {other:?}"),
        }
    }

    #[test]
    fn verdict_ready_notes_ones_and_not_reported() {
        let mut i = inputs();
        i.dlfeat_read = Some(DeallocRead::Ones);
        assert_eq!(trim_verdict(&i), TrimVerdict::Ready { note: "reads of trimmed blocks return ones".into() });
        i.dlfeat_read = Some(DeallocRead::NotReported);
        assert_eq!(trim_verdict(&i), TrimVerdict::Ready { note: "reads of trimmed blocks are undefined; counted as a note".into() });
        i.dlfeat_read = None;
        match trim_verdict(&i) {
            TrimVerdict::Ready { note } => assert!(note.contains("undefined")),
            other => panic!("expected Ready, got {other:?}"),
        }
    }

    #[test]
    fn verdict_refuses_when_os_says_off() {
        let mut i = inputs();
        i.os_trim_enabled = Some(false);
        assert!(matches!(trim_verdict(&i), TrimVerdict::Refuse(_)));
    }

    #[test]
    fn verdict_refuses_when_dsm_missing() {
        let mut i = inputs();
        i.oncs_dsm = Some(false);
        assert!(matches!(trim_verdict(&i), TrimVerdict::Refuse(_)));
    }

    #[test]
    fn verdict_unknown_when_both_unknown() {
        let mut i = inputs();
        i.os_trim_enabled = None;
        i.oncs_dsm = None;
        assert!(matches!(trim_verdict(&i), TrimVerdict::Unknown(_)));
    }

    #[test]
    fn verdict_ready_when_one_side_unknown_and_other_true() {
        let mut i = inputs();
        i.os_trim_enabled = None;
        assert!(matches!(trim_verdict(&i), TrimVerdict::Ready { .. }));
        i.os_trim_enabled = Some(true);
        i.oncs_dsm = None;
        assert!(matches!(trim_verdict(&i), TrimVerdict::Ready { .. }));
    }

    #[test]
    fn read_behaviour_never_refuses() {
        let mut i = inputs();
        i.dlfeat_read = Some(DeallocRead::NotReported);
        assert!(matches!(trim_verdict(&i), TrimVerdict::Ready { .. }));
    }

    #[test]
    fn ram_disk_ready_unless_os_off() {
        let mut i = inputs();
        i.is_ram_disk = true;
        i.oncs_dsm = Some(false);
        i.os_trim_enabled = None;
        assert!(matches!(trim_verdict(&i), TrimVerdict::Ready { .. }));
        i.os_trim_enabled = Some(true);
        assert!(matches!(trim_verdict(&i), TrimVerdict::Ready { .. }));
        i.os_trim_enabled = Some(false);
        assert!(matches!(trim_verdict(&i), TrimVerdict::Refuse(_)));
    }

    #[test]
    fn stats_record_and_totals() {
        let mut s = TrimStats::default();
        s.record(4096, 2_000);
        s.record(8192, 6_000);
        assert_eq!(s.ops, 2);
        assert_eq!(s.bytes, 12288);
        assert_eq!(s.total_ns, 8_000);
        assert_eq!(s.max_ns, 6_000);
    }

    #[test]
    fn stats_iops_and_mean() {
        let mut s = TrimStats::default();
        assert_eq!(s.iops(1_000_000_000), 0.0);
        assert_eq!(s.mean_us(), 0.0);
        s.record(4096, 2_000);
        s.record(4096, 4_000);
        assert_eq!(s.mean_us(), 3.0);
        assert_eq!(s.iops(1_000_000_000), 2.0);
        assert_eq!(s.iops(0), 0.0);
    }
}
