//! Run manifest: every condition that shaped a number. A missing item is `Unknown(reason)`,
//! never omitted and never blank-as-fine. Collection (read-only) is added later from `disk.rs`; this is the schema.
use serde::{Serialize, Deserialize};

#[derive(Clone, Debug, PartialEq)]
pub enum Field<T> {
    Known(T),
    Unknown(String),
}

impl<T: Serialize> Serialize for Field<T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut out = serializer.serialize_struct("Field", 2)?;
        match self {
            Self::Known(v) => { out.serialize_field("value", v)?; out.serialize_field("reason", &Option::<String>::None)?; }
            Self::Unknown(reason) => { out.serialize_field("value", &Option::<T>::None)?; out.serialize_field("reason", reason)?; }
        }
        out.end()
    }
}
impl<'de, T: Deserialize<'de>> Deserialize<'de> for Field<T> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Wire<T> { value: Option<T>, reason: Option<String> }
        let wire = Wire::deserialize(deserializer)?;
        Ok(match wire.value { Some(v) => Self::Known(v), None => Self::Unknown(wire.reason.unwrap_or_else(|| "not recorded".into())) })
    }
}

impl<T: ToString> Field<T> {
    /// "value" or "null (reason)" for text exports; JSON writers map Unknown to null plus a reason key.
    pub fn render(&self) -> String {
        match self {
            Field::Known(v) => v.to_string(),
            Field::Unknown(why) => format!("null ({why})"),
        }
    }
    pub fn is_known(&self) -> bool {
        matches!(self, Field::Known(_))
    }
}

pub fn unknown<T>(why: &str) -> Field<T> {
    Field::Unknown(why.to_string())
}

/// Schema v2 core. Extend with driver details, VBS/Defender, SMART deltas as collectors land.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub schema: u32,
    pub target_kind: Field<String>,
    pub fs_type: Field<String>,
    pub logical_sector: Field<u32>,
    pub physical_sector: Field<u32>,
    pub link_negotiated: Field<String>,
    pub link_capable: Field<String>,
    pub driver: Field<String>,
    /// The versions of the controller's and the disk's driver.
    #[serde(default = "not_recorded")]
    pub driver_version: Field<String>,
    /// Filter drivers (Windows) or layers (Linux, by kind) on the disk and on its volumes. Those at the file system, such
    /// as virus scanners, are not among them.
    #[serde(default = "not_recorded")]
    pub filters: Field<String>,
    /// Windows as major.minor.build.revision, or the Linux kernel release.
    #[serde(default = "not_recorded")]
    pub os_build: Field<String>,
    pub power_plan: Field<String>,
    pub engine: Field<String>,
    pub seed: Field<u64>,
    pub quiet_gate: Field<String>,
    /// Whether the Linux collector confirmed it had stopped tracing before the run: confirmed_stopped, no_socket,
    /// not_required, refused, refused_permission_denied, timeout, stopped_by_user. Records saved before read "not recorded".
    #[serde(default = "not_recorded")]
    pub collector_ack: Field<String>,
    pub temp_start_c: Field<f64>,
    pub temp_end_c: Field<f64>,
    pub firmware: Field<String>,
    pub written_start_bytes: Field<f64>,
    pub written_end_bytes: Field<f64>,
    #[serde(default = "default_not_collected")]
    pub dstorage_version: Field<String>,
    #[serde(default = "default_not_collected")]
    pub gpu_driver: Field<String>,
    #[serde(default = "default_not_collected")]
    pub bypassio: Field<String>,
    /// Linux only: bytes issued to the block device from sysfs (512-byte sectors).
    #[serde(default = "not_recorded")]
    pub os_block_written_start_bytes: Field<u64>,
    #[serde(default = "not_recorded")]
    pub os_block_written_end_bytes: Field<u64>,
    #[serde(default = "not_recorded")]
    pub target_mode: Field<String>,
    #[serde(default = "not_recorded")]
    pub contents_known_valid: Field<bool>,
    #[serde(default = "not_recorded")]
    pub contents_declared_by_caller: Field<bool>,
    #[serde(default = "not_recorded")]
    pub target_size_bytes: Field<u64>,
    #[serde(default = "not_recorded")]
    pub target_mtime_ms: Field<u64>,
    #[serde(default = "not_recorded")]
    pub target_path_hash: Field<String>,
    #[serde(default = "not_recorded")]
    pub unfilled_regions: Field<String>,
    #[serde(default = "not_recorded")]
    pub writer_check: Field<String>,
    #[serde(default)]
    pub state: crate::drive_state::DriveState,
    #[serde(default = "not_recorded")]
    pub started_by: Field<String>,
    #[serde(default = "not_recorded")]
    pub launched_from: Field<String>,
    #[serde(default = "not_recorded")]
    pub parent_process: Field<String>,
    #[serde(default = "not_recorded")]
    pub start_control: Field<String>,
    /// Encryption state of the target at the start: BitLocker (Windows letter) or dm-crypt/LUKS (Linux), one line. A
    /// software-encrypted target is noted in benchmark comparisons (M1.4).
    #[serde(default = "default_not_collected")]
    pub encryption: Field<String>,
}

fn default_not_collected() -> Field<String> {
    unknown("not collected")
}

fn not_recorded<T>() -> Field<T> {
    Field::Unknown("not recorded".to_string())
}

impl Manifest {
    /// Everything unknown, each with its reason: the starting point before collectors fill fields in.
    pub fn empty() -> Manifest {
        let why = "not collected";
        Manifest {
            schema: 3,
            target_kind: unknown(why),
            fs_type: unknown(why),
            logical_sector: unknown(why),
            physical_sector: unknown(why),
            link_negotiated: unknown(why),
            link_capable: unknown(why),
            driver: unknown(why),
            driver_version: unknown(why),
            filters: unknown(why),
            os_build: unknown(why),
            power_plan: unknown(why),
            engine: unknown(why),
            seed: unknown(why),
            quiet_gate: unknown(why),
            collector_ack: unknown(why),
            temp_start_c: unknown(why),
            temp_end_c: unknown(why),
            firmware: unknown(why),
            written_start_bytes: unknown(why),
            written_end_bytes: unknown(why),
            dstorage_version: unknown(why),
            gpu_driver: unknown(why),
            bypassio: unknown(why),
            os_block_written_start_bytes: unknown(why),
            os_block_written_end_bytes: unknown(why),
            state: crate::drive_state::DriveState::all_unknown(why),
            target_mode: unknown(why),
            contents_known_valid: unknown(why),
            contents_declared_by_caller: unknown(why),
            target_size_bytes: unknown(why),
            target_mtime_ms: unknown(why),
            target_path_hash: unknown(why),
            unfilled_regions: unknown(why),
            writer_check: unknown(why),
            started_by: unknown(why),
            launched_from: unknown(why),
            parent_process: unknown(why),
            start_control: unknown(why),
            encryption: unknown(why),
        }
    }
    /// (key, rendered value) for every field, in a fixed order; unknown ones keep their reason.
    pub fn rows(&self) -> Vec<(&'static str, String)> {
        vec![
            ("target_kind", self.target_kind.render()),
            ("fs_type", self.fs_type.render()),
            ("logical_sector", self.logical_sector.render()),
            ("physical_sector", self.physical_sector.render()),
            ("link_negotiated", self.link_negotiated.render()),
            ("link_capable", self.link_capable.render()),
            ("driver", self.driver.render()),
            ("driver_version", self.driver_version.render()),
            ("filters", self.filters.render()),
            ("os_build", self.os_build.render()),
            ("power_plan", self.power_plan.render()),
            ("engine", self.engine.render()),
            ("seed", self.seed.render()),
            ("quiet_gate", self.quiet_gate.render()),
            ("collector_ack", self.collector_ack.render()),
            ("temp_start_c", self.temp_start_c.render()),
            ("temp_end_c", self.temp_end_c.render()),
            ("firmware", self.firmware.render()),
            ("encryption", self.encryption.render()),
            ("written_start_bytes", self.written_start_bytes.render()),
            ("written_end_bytes", self.written_end_bytes.render()),
            ("dstorage_version", self.dstorage_version.render()),
            ("gpu_driver", self.gpu_driver.render()),
            ("bypassio", self.bypassio.render()),
            ("target_mode", self.target_mode.render()),
            ("contents_known_valid", self.contents_known_valid.render()),
            ("contents_declared_by_caller", self.contents_declared_by_caller.render()),
            ("target_size_bytes", self.target_size_bytes.render()),
            ("target_mtime_ms", self.target_mtime_ms.render()),
            ("target_path_hash", self.target_path_hash.render()),
            ("unfilled_regions", self.unfilled_regions.render()),
            ("writer_check", self.writer_check.render()),
            ("os_block_written_start_bytes", self.os_block_written_start_bytes.render()),
            ("os_block_written_end_bytes", self.os_block_written_end_bytes.render()),
            ("started_by", self.started_by.render()),
            ("launched_from", self.launched_from.render()),
            ("parent_process", self.parent_process.render()),
            ("start_control", self.start_control.render()),
        ]
    }
    pub fn unknown_keys(&self) -> Vec<&'static str> {
        self.rows().into_iter().filter(|(_, v)| v.starts_with("null (")).map(|(k, _)| k).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn empty_manifest_lists_every_field_with_a_reason() {
        let m = Manifest::empty();
        assert_eq!(m.rows().len(), 38);
        assert_eq!(m.unknown_keys().len(), 38);
        assert!(m.rows().iter().all(|(_, v)| v == "null (not collected)"));
    }
    #[test]
    fn a_record_saved_without_the_driver_version_filters_and_build_still_loads() {
        let mut json = serde_json::to_value(Manifest::empty()).unwrap();
        for key in ["driver_version", "filters", "os_build"] {
            assert!(json.as_object_mut().unwrap().remove(key).is_some(), "{key}");
        }
        let old: Manifest = serde_json::from_value(json).unwrap();
        for field in [&old.driver_version, &old.filters, &old.os_build] {
            assert_eq!(field, &Field::Unknown("not recorded".into()));
        }
    }
    #[test]
    fn a_driver_record_fills_the_driver_version_and_filters() {
        let mut m = Manifest::empty();
        let record = crate::drive_query::DriverRecord { driver: Some("StorNVMe, classic".into()), version: Some("stornvme 1; disk.sys 2".into()), filters: Some("disk: none; volumes: none".into()) };
        apply_driver(&mut m, Some(record));
        assert_eq!(m.driver, Field::Known("StorNVMe, classic".into()));
        assert_eq!(m.driver_version, Field::Known("stornvme 1; disk.sys 2".into()));
        assert_eq!(m.filters, Field::Known("disk: none; volumes: none".into()));
        // Nothing read keeps a name that was already there and says why the rest is not known.
        let mut linux = Manifest::empty();
        linux.driver = Field::Known("nvme".into());
        apply_driver(&mut linux, None);
        assert_eq!(linux.driver, Field::Known("nvme".into()));
        assert!(matches!(&linux.filters, Field::Unknown(why) if why.contains("did not list")));
    }
    #[cfg(windows)]
    #[test]
    fn a_target_on_no_physical_disk_says_so_for_every_driver_field() {
        let mut m = Manifest::empty();
        collect_windows_driver("no drive here", &mut m, &|_| panic!("there is no disk to read"));
        for field in [&m.driver, &m.driver_version, &m.filters] {
            assert!(matches!(field, Field::Unknown(why) if why.contains("no single physical disk")), "{field:?}");
        }
    }
    #[cfg(windows)]
    #[test]
    fn a_windows_run_gets_its_driver_without_the_window_build() {
        let mut m = Manifest::empty();
        collect_windows_driver("PhysicalDrive7", &mut m, &|n| {
            assert_eq!(n, 7);
            Some(crate::drive_query::DriverRecord { driver: Some("nvmedisk, native NVMe".into()), version: Some("nvmedisk.sys 1".into()), filters: None })
        });
        assert_eq!(m.driver, Field::Known("nvmedisk, native NVMe".into()));
        assert_eq!(m.driver_version, Field::Known("nvmedisk.sys 1".into()));
        assert!(matches!(&m.filters, Field::Unknown(why) if why != "not collected"));
    }
    #[test]
    fn known_values_render_and_leave_the_unknown_list() {
        let mut m = Manifest::empty();
        m.engine = Field::Known("iocp".into());
        m.seed = Field::Known(42);
        m.temp_start_c = unknown("sensor refused");
        let rows = m.rows();
        assert!(rows.contains(&("engine", "iocp".to_string())) && rows.contains(&("seed", "42".to_string())));
        assert!(rows.contains(&("temp_start_c", "null (sensor refused)".to_string())));
        assert!(!m.unknown_keys().contains(&"engine") && m.unknown_keys().contains(&"temp_start_c"));
        assert!(m.engine.is_known() && !m.driver.is_known());
        let json = serde_json::to_value(&m).unwrap();
        assert_eq!(json["seed"]["value"], 42);
        assert!(json["driver"]["value"].is_null());
        assert_eq!(json["driver"]["reason"], "not collected");
        assert_eq!(serde_json::from_value::<Manifest>(json).unwrap(), m);
    }
    #[test]
    fn parses_powercfg_active_scheme_output() {
        let out = "Power Scheme GUID: 381b4222-f694-41f0-9685-ff5bb260df2e  (Balanced)\r\n";
        assert_eq!(parse_powercfg_scheme(out).as_deref(), Some("Balanced (381b4222-f694-41f0-9685-ff5bb260df2e)"));
        assert_eq!(parse_powercfg_scheme("not a scheme"), None);
    }
    /// Admin reads that must not happen in a fixture test: a real controller is never addressed from here.
    fn no_admin(_: &str) -> Result<Vec<u8>, String> {
        Err("fixture test: no admin read".to_string())
    }

    #[test]
    fn collects_full_linux_manifest_for_nvme_and_tmpfs_from_fixtures() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/linux_manifest");
        let sys_root = root.join("sys");
        let proc_root = root.join("proc");

        // NVMe ext4 target at /var/tmp
        let mut m = Manifest::empty();
        collect_linux_from_with(&sys_root, &proc_root, "/var/tmp", Some((259, 2)), false, &mut m, &no_admin);
        collect_linux_from_with(&sys_root, &proc_root, "/var/tmp", Some((259, 2)), true, &mut m, &no_admin);
        assert_eq!(m.fs_type, Field::Known("ext4".into()));
        assert_eq!(m.logical_sector, Field::Known(512));
        assert_eq!(m.physical_sector, Field::Known(4096));
        assert_eq!(m.link_negotiated, Field::Known("PCIe Gen4 x4 (16.0 GT/s)".into()));
        assert_eq!(m.link_capable, Field::Known("PCIe Gen5 x4 (32.0 GT/s)".into()));
        assert_eq!(m.driver, Field::Known("nvme".into()));
        assert_eq!(m.firmware, Field::Known("RKT4P1.2".into()));
        assert_eq!(m.power_plan, Field::Known("performance".into()));
        assert_eq!(m.temp_start_c, Field::Known(38.5));
        assert_eq!(m.temp_end_c, Field::Known(38.5));

        // tmpfs target at /dev/shm: fs_type and power_plan known, hardware fields honestly Unknown.
        let mut shm = Manifest::empty();
        collect_linux_from_with(&sys_root, &proc_root, "/dev/shm", Some((0, 24)), false, &mut shm, &no_admin);
        assert_eq!(shm.fs_type, Field::Known("tmpfs".into()));
        assert_eq!(shm.power_plan, Field::Known("performance".into()));
        assert!(!shm.link_negotiated.is_known());
        assert!(!shm.driver.is_known());
        for field in [&shm.driver, &shm.driver_version, &shm.filters] {
            assert!(matches!(field, Field::Unknown(why) if why.contains("no single physical disk")), "{field:?}");
        }
        assert!(!shm.temp_start_c.is_known());

        // PhysicalDrive0 target on Linux
        let mut raw = Manifest::empty();
        collect_linux_from_with(&sys_root, &proc_root, "PhysicalDrive0", None, false, &mut raw, &no_admin);
        assert_eq!(raw.fs_type, Field::Known("RAW".into()));
        assert_eq!(raw.logical_sector, Field::Known(512));
        assert_eq!(raw.physical_sector, Field::Known(4096));
        assert_eq!(raw.driver, Field::Known("nvme".into()));
        assert_eq!(raw.temp_start_c, Field::Known(38.5));
    }

    /// A health log page whose Data Units Written (bytes 48-63, little-endian) is `units`.
    fn health_page(units: u128) -> Vec<u8> {
        let mut p = vec![0u8; 512];
        p[48..64].copy_from_slice(&units.to_le_bytes());
        p
    }

    #[test]
    fn linux_manifest_labels_the_os_block_counter_and_reads_the_drive_counter_when_allowed() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/linux_manifest");
        let (sys_root, proc_root) = (root.join("sys"), root.join("proc"));
        // The fake admin read answers only for nvme0 and reports 1000 units (512,000 bytes each -> 512,000,000 bytes).
        let admin = |ctrl: &str| if ctrl == "nvme0" { Ok(health_page(1000)) } else { Err(format!("unexpected controller {ctrl}")) };
        let mut m = Manifest::empty();
        collect_linux_from_with(&sys_root, &proc_root, "/var/tmp", Some((259, 2)), false, &mut m, &admin);
        collect_linux_from_with(&sys_root, &proc_root, "/var/tmp", Some((259, 2)), true, &mut m, &admin);
        // /sys/block/nvme0n1/stat in the fixture: 4000 sectors written, 512 bytes each.
        assert_eq!(m.os_block_written_start_bytes, Field::Known(4000 * 512));
        assert_eq!(m.os_block_written_end_bytes, Field::Known(4000 * 512));
        assert_eq!(m.written_start_bytes, Field::Known(512_000_000.0));
        assert_eq!(m.written_end_bytes, Field::Known(512_000_000.0));
        let mut shm = Manifest::empty();
        collect_linux_from_with(&sys_root, &proc_root, "/dev/shm", Some((0, 24)), false, &mut shm, &admin);
        assert!(!shm.os_block_written_start_bytes.is_known(), "tmpfs has no block counter");
        assert!(!shm.written_start_bytes.is_known(), "tmpfs has no drive counter");
    }

    #[test]
    fn linux_drive_counter_without_root_is_unknown_with_the_reason() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/linux_manifest");
        let (sys_root, proc_root) = (root.join("sys"), root.join("proc"));
        let refused = |_: &str| Err("cannot open /dev/nvme0 (needs root): Permission denied (os error 13)".to_string());
        let mut m = Manifest::empty();
        collect_linux_from_with(&sys_root, &proc_root, "/var/tmp", Some((259, 2)), false, &mut m, &refused);
        match &m.written_start_bytes {
            Field::Unknown(why) => assert!(why.contains("02h") && why.contains("nvme0") && why.contains("needs root"), "{why}"),
            other => panic!("a refused read must stay unknown with its reason: {other:?}"),
        }
        assert!(m.os_block_written_start_bytes.is_known(), "the OS counter is independent of the drive counter");
    }

    #[test]
    fn nvme_data_units_written_is_read_from_log_02h_bytes_48_to_63() {
        assert_eq!(linux_parse_duw_bytes(&health_page(1000)), Some(512_000_000));
        assert_eq!(linux_parse_duw_bytes(&health_page(0)), Some(0));
        assert_eq!(linux_parse_duw_bytes(&[0u8; 63]), None, "a short page is not a counter");
        assert_eq!(linux_parse_duw_bytes(&health_page(u128::MAX)), None, "an overflowing product is refused, not wrapped");
    }

    #[test]
    fn drive_counter_for_a_disk_without_a_controller_names_the_reason() {
        let never = |_: &str| -> Result<Vec<u8>, String> { panic!("no controller: the admin read must not be tried") };
        match linux_drive_written_from(None, &never) {
            Field::Unknown(why) => assert!(why.contains("NVMe controller"), "{why}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_multipath_head_with_two_controllers_has_no_drive_counter_from_one_of_them() {
        let two = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/linux_multipath_two/sys");
        assert_eq!(linux_subsystem_controllers(&two, "nvme0n1"), vec!["nvme1".to_string(), "nvme2".to_string()]);
        let never = |_: &str| -> Result<Vec<u8>, String> { panic!("two controllers: no single controller may be read as the drive") };
        match linux_drive_written_for(&two, "nvme0n1", &never) {
            Field::Unknown(why) => assert!(why.contains("2 controllers"), "{why}"),
            other => panic!("{other:?}"),
        }
        // A single-controller subsystem still reads its one controller.
        let one = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/linux_multipath/sys");
        let one_ctrl = |ctrl: &str| -> Result<Vec<u8>, String> {
            assert_eq!(ctrl, "nvme1");
            Ok(health_page(1000))
        };
        assert!(matches!(linux_drive_written_for(&one, "nvme0n1", &one_ctrl), Field::Known(_)));
    }

    #[test]
    fn multipath_head_admin_controller_is_its_subsystem_child_not_the_same_named_controller() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/linux_multipath/sys");
        // nvme0n1 is the head; nvme1 is the subsystem's controller child. nvme0 is a separate single-path drive.
        assert_eq!(linux_admin_controller(&root, "nvme0n1").as_deref(), Some("nvme1"));
        assert_eq!(linux_admin_controller(&fixture_sys(), "nvme0n1").as_deref(), Some("nvme0"), "a plain NVMe disk is its own controller");
        assert_eq!(linux_admin_controller(&fixture_sys(), "sda"), None, "non-NVMe disks have no NVMe admin queue");
    }

    #[test]
    fn non_nvme_bus_is_named_from_the_sysfs_path() {
        assert_eq!(linux_scsi_bus_from_path("/devices/pci0000:00/0000:00:17.0/ata1/host0/target0:0:0/0:0:0:0/block/sda"), "SATA");
        assert_eq!(linux_scsi_bus_from_path("/devices/pci0000:00/0000:00:14.0/usb1/1-4/1-4:1.0/host6/target6:0:0/6:0:0:0/block/sdb"), "USB");
        assert_eq!(linux_scsi_bus_from_path("/devices/pci0000:00/host0/port-0:0/end_device-0:0/target0:0:0/block/sdc"), "SAS");
        assert_eq!(linux_scsi_bus_from_path("/devices/platform/x/block/sdd"), "SCSI");
    }

    #[test]
    fn vpd_page_80_gives_the_unit_serial() {
        assert_eq!(linux_parse_vpd_serial(b"\x00\x80\x00\x0cSATA00000001").as_deref(), Some("SATA00000001"));
        assert_eq!(linux_parse_vpd_serial(b"\x00\x83\x00\x0cSATA00000001"), None, "another page is not a serial");
        assert_eq!(linux_parse_vpd_serial(b"\x00\x80"), None, "too short");
    }

    fn fixture_sys() -> std::path::PathBuf {
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/linux_manifest/sys")
    }

    #[test]
    fn linux_file_run_identity_comes_from_sysfs_for_whole_disk_and_partition() {
        // 259:0 is the whole disk nvme0n1; 259:2 is its partition nvme0n1p2 (the file's mount source).
        for devno in [(259, 0), (259, 2)] {
            let id = linux_identity_from(&fixture_sys(), Some(devno)).unwrap_or_else(|| panic!("no identity for {devno:?}"));
            assert_eq!(id.model, "MAPIO FIXTURE 1TB");
            assert_eq!(id.serial, "FIX0000000000001");
            assert_eq!(id.revision, "RKT4P1.2");
            assert_eq!(id.bus, "NVMe");
        }
    }

    #[test]
    fn linux_file_run_identity_is_none_without_a_block_device() {
        // tmpfs (0:24) has no block device behind it, and an unknown number has none either.
        assert_eq!(linux_identity_from(&fixture_sys(), Some((0, 24))), None);
        assert_eq!(linux_identity_from(&fixture_sys(), None), None);
    }

    #[test]
    fn linux_file_run_identity_for_a_multipath_head_comes_from_its_subsystem_controller() {
        // nvme0n1 is a multipath head (subsystem nvme-subsys0). Its identity is the subsystem's controller child nvme1
        // ("MAPIO FIXTURE MULTIPATH"), never class/nvme/nvme0, which is a separate single-path drive.
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/linux_multipath/sys");
        let id = linux_identity_from(&root, Some((259, 0))).expect("the head's subsystem controller answers");
        assert_eq!(id.model, "MAPIO FIXTURE MULTIPATH");
        assert_eq!(id.serial, "FIXMP0000000002");
        assert_eq!(id.revision, "MP1.0");
        assert_eq!(id.bus, "NVMe");
    }

    #[test]
    fn linux_file_run_identity_for_a_sata_disk_comes_from_its_sysfs_device() {
        // The SATA fixture: block/sda (8:0) with device/model, vendor ("ATA" is dropped), rev and vpd_pg80 serial.
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/linux_sata/sys");
        let id = linux_identity_from(&root, Some((8, 0))).expect("sda has sysfs identity");
        assert_eq!(id.model, "Fixture SSD 860");
        assert_eq!(id.revision, "RVU2");
        assert_eq!(id.serial, "SATA00000001");
        assert_eq!(id.bus, "SCSI", "the fixture has no device tree, so the bus falls back to SCSI");
    }

    #[test]
    fn linux_file_run_disk_size_is_the_whole_disk_sector_count_times_512() {
        // block/nvme0n1/size = 3907029168 sectors (a 2 TB E18, 2,000,398,934,016 bytes). The partition's number (259:2)
        // gives the same whole-disk figure: a partition must never stand in for the drive.
        for devno in [(259, 0), (259, 2)] {
            assert_eq!(linux_disk_bytes_from(&fixture_sys(), Some(devno)), Some(2_000_398_934_016), "{devno:?}");
        }
    }

    #[test]
    fn linux_file_run_disk_size_is_none_when_unknown() {
        assert_eq!(linux_disk_bytes_from(&fixture_sys(), Some((0, 24))), None, "tmpfs: no disk behind it");
        assert_eq!(linux_disk_bytes_from(&fixture_sys(), None), None);
        // The SATA fixture has no size file: unknown, never a guess.
        let sata = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/linux_sata/sys");
        assert_eq!(linux_disk_bytes_from(&sata, Some((8, 0))), None);
    }

    #[test]
    fn linux_block_stat_sectors_written_is_bytes_at_512() {
        // Field 7 of /sys/block/<dev>/stat (index 6) is sectors written; the kernel counts them in 512-byte units.
        assert_eq!(linux_parse_block_stat_written("   1000  0  8000  100  500  0  4000  50  0  0  0\n"), Some(4000 * 512));
        assert_eq!(linux_parse_block_stat_written("1 2 3"), None, "too few fields");
        assert_eq!(linux_parse_block_stat_written("1 2 3 4 5 6 x 8"), None, "not a number");
    }
}

fn parse_powercfg_scheme(out: &str) -> Option<String> {
    let line = out.lines().find(|l| l.contains("GUID:"))?;
    let after = line.split("GUID:").nth(1)?.trim();
    let guid = after.split_whitespace().next()?;
    let name = after.split('(').nth(1).and_then(|s| s.split(')').next()).map(str::trim).filter(|s| !s.is_empty());
    Some(match name {
        Some(n) => format!("{n} ({guid})"),
        None => guid.to_string(),
    })
}

#[cfg(all(windows, feature = "gui"))]
fn system32_exe(rel: &str) -> std::path::PathBuf {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| std::ffi::OsString::from(r"C:\Windows"));
    std::path::PathBuf::from(root).join("System32").join(rel)
}

#[cfg(all(windows, feature = "gui"))]
fn query_gpu_driver() -> Field<String> {
    let Some(out) = crate::winapi::output_within(
        crate::winapi::powershell().args([
            "-NoProfile",
            "-Command",
            "Get-CimInstance Win32_VideoController | Where-Object { $_.AdapterRAM -gt 0 } | Sort-Object AdapterRAM -Descending | Select-Object -First 1 | ForEach-Object { \"$($_.Name) ($($_.DriverVersion))\" }",
        ]),
        std::time::Duration::from_secs(30),
    ) else {
        return unknown("GPU driver query failed or did not finish within 30 seconds");
    };
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if out.status.success() && !s.is_empty() {
        Field::Known(s)
    } else {
        unknown("GPU driver unavailable")
    }
}

#[cfg(all(windows, feature = "gui"))]
fn query_power_plan() -> Field<String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let Ok(out) = std::process::Command::new(system32_exe("powercfg.exe")).arg("/getactivescheme").creation_flags(CREATE_NO_WINDOW).output() else {
        return unknown("powercfg failed to run");
    };
    if !out.status.success() {
        return unknown("powercfg exited non-zero");
    }
    let text = String::from_utf8_lossy(&out.stdout);
    parse_powercfg_scheme(&text).map(Field::Known).unwrap_or_else(|| unknown("powercfg output unrecognised"))
}

#[cfg(all(windows, feature = "gui"))]
fn query_sector_alignment(dev_path: &str) -> Option<(u32, u32)> {
    use windows::{core::HSTRING, Win32::{Foundation::CloseHandle, Storage::FileSystem::{CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING}, System::IO::DeviceIoControl}};
    let name = HSTRING::from(dev_path);
    let h = unsafe { CreateFileW(&name, 0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None) }.ok()?;
    let query = [6u32, 0u32, 0u32];
    let mut alignment = [0u32; 7];
    let mut returned = 0u32;
    let ok = unsafe { DeviceIoControl(h, 2954240, Some(query.as_ptr().cast()), 12, Some(alignment.as_mut_ptr().cast()), 28, Some(&mut returned), None) }.is_ok();
    unsafe { let _ = CloseHandle(h); }
    (ok && returned >= 28 && alignment[4] > 0 && alignment[5] > 0).then_some((alignment[4], alignment[5]))
}

fn linux_read_trimmed(p: &std::path::Path) -> Option<String> {
    std::fs::read_to_string(p).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn linux_parse_devno(raw: &str) -> Option<(u32, u32)> {
    let (a, b) = raw.trim().split_once(':')?;
    Some((a.parse().ok()?, b.parse().ok()?))
}

fn linux_unescape_mount(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 3 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 4], 8) {
                out.push(v as char);
                i += 4;
                continue;
            }
        }
        out.push(b[i] as char);
        i += 1;
    }
    out
}

#[allow(clippy::type_complexity)] // the nested type is the stored shape; an alias would only move it
fn linux_find_mount(mountinfo: &str, target: &str) -> Option<(Option<(u32, u32)>, String, String)> {
    let norm = if target == "/" { "/" } else { target.trim_end_matches('/') };
    #[allow(clippy::type_complexity)] // the nested type is the stored shape; an alias would only move it
    let mut best: Option<(usize, Option<(u32, u32)>, String, String)> = None;
    for line in mountinfo.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        let Some(sep) = cols.iter().position(|&c| c == "-") else { continue };
        if cols.len() <= sep + 2 || cols.len() < 5 {
            continue;
        }
        let mp = linux_unescape_mount(cols[4]);
        let matches = mp == "/" || norm == mp || norm.starts_with(&format!("{}/", mp.trim_end_matches('/')));
        if !matches {
            continue;
        }
        if best.as_ref().is_none_or(|b| mp.len() >= b.0) {
            best = Some((mp.len(), linux_parse_devno(cols[2]), cols[sep + 1].to_string(), linux_unescape_mount(cols[sep + 2])));
        }
    }
    best.map(|(_, devno, fs, src)| (devno, fs, src))
}

fn linux_resolve_whole_disk(sys_root: &std::path::Path, devno: Option<(u32, u32)>, source: Option<&str>) -> Option<String> {
    // 1. Live Linux /sys/dev/block/<maj>:<min> canonical symlink
    if let Some((maj, min)) = devno {
        if maj > 0 {
            let link = sys_root.join("dev/block").join(format!("{maj}:{min}"));
            if let Ok(canon) = std::fs::canonicalize(&link) {
                let is_part = canon.join("partition").exists();
                let target_dir = if is_part { canon.parent().unwrap_or(&canon) } else { &canon };
                if let Some(name) = target_dir.file_name().and_then(|s| s.to_str()) {
                    if sys_root.join("block").join(name).exists() {
                        return Some(linux_unwrap_single_slave(sys_root, name.to_string()));
                    }
                }
            }
            // 2. Fixture/portable scan of sys_root/block/<disk> and its partitions
            if let Ok(rd) = std::fs::read_dir(sys_root.join("block")) {
                for entry in rd.flatten() {
                    let disk_name = entry.file_name().to_string_lossy().into_owned();
                    let disk_path = entry.path();
                    if linux_read_trimmed(&disk_path.join("dev")).and_then(|s| linux_parse_devno(&s)) == Some((maj, min)) {
                        return Some(linux_unwrap_single_slave(sys_root, disk_name));
                    }
                    if let Ok(sub) = std::fs::read_dir(&disk_path) {
                        for child in sub.flatten() {
                            if child.path().join("partition").exists()
                                && linux_read_trimmed(&child.path().join("dev")).and_then(|s| linux_parse_devno(&s)) == Some((maj, min))
                            {
                                return Some(linux_unwrap_single_slave(sys_root, disk_name));
                            }
                        }
                    }
                }
            }
        }
    }
    // 3. Fallback via mount source like /dev/nvme0n1p2 or /dev/sda1
    if let Some(src) = source {
        if let Some(dev_name) = src.strip_prefix("/dev/") {
            if sys_root.join("block").join(dev_name).exists() {
                return Some(linux_unwrap_single_slave(sys_root, dev_name.to_string()));
            }
            if let Ok(rd) = std::fs::read_dir(sys_root.join("block")) {
                for entry in rd.flatten() {
                    if entry.path().join(dev_name).join("partition").exists() {
                        let disk_name = entry.file_name().to_string_lossy().into_owned();
                        return Some(linux_unwrap_single_slave(sys_root, disk_name));
                    }
                }
            }
        }
    }
    None
}

fn linux_unwrap_single_slave(sys_root: &std::path::Path, mut name: String) -> String {
    for _ in 0..4 {
        let slaves_dir = sys_root.join("block").join(&name).join("slaves");
        let Ok(rd) = std::fs::read_dir(&slaves_dir) else { break };
        let slaves: Vec<String> = rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        if slaves.len() != 1 {
            break;
        }
        let s = &slaves[0];
        if sys_root.join("block").join(s).exists() {
            name = s.clone();
            continue;
        }
        // Slave might be a partition (e.g. nvme0n1p2 -> parent nvme0n1).
        let mut parent = None;
        if let Ok(brd) = std::fs::read_dir(sys_root.join("block")) {
            for e in brd.flatten() {
                if e.path().join(s).join("partition").exists() {
                    parent = Some(e.file_name().to_string_lossy().into_owned());
                    break;
                }
            }
        }
        match parent {
            Some(p) => name = p,
            None => break,
        }
    }
    name
}

/// True when a block device is a multipath namespace head. The kernel names a head `nvme<subsys>n<ns>` from the NVM
/// subsystem instance, so its number is not a controller index and must not select a controller's sysfs entries.
fn linux_is_multipath_head(sys_root: &std::path::Path, disk_name: &str) -> bool {
    let subsystems = sys_root.join("devices/virtual/nvme-subsystem");
    if let Ok(rd) = std::fs::read_dir(&subsystems) {
        if rd.flatten().any(|e| e.path().join(disk_name).exists()) {
            return true;
        }
    }
    std::fs::canonicalize(sys_root.join("block").join(disk_name))
        .map(|p| p.components().any(|c| c.as_os_str() == "nvme-subsystem"))
        .unwrap_or(false)
}

/// The NVMe controller that owns a disk, for reading its identity and PCIe fields. A multipath head has no single
/// controller behind its name, so it gets None and its identity is reported as unavailable.
fn linux_nvme_controller_for(sys_root: &std::path::Path, disk_name: &str) -> Option<String> {
    if linux_is_multipath_head(sys_root, disk_name) {
        return None;
    }
    linux_nvme_controller(disk_name)
}

fn linux_nvme_controller(disk_name: &str) -> Option<String> {
    if !disk_name.starts_with("nvme") {
        return None;
    }
    let rest = &disk_name[4..];
    let digits_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits_len == 0 {
        return None;
    }
    Some(format!("nvme{}", &rest[..digits_len]))
}

fn linux_format_pcie_link(speed_raw: Option<String>, width_raw: Option<String>) -> Option<String> {
    let speed = speed_raw?;
    let width = width_raw?.trim().trim_start_matches('x').to_string();
    if width.is_empty() || width == "0" || speed.eq_ignore_ascii_case("unknown") {
        return None;
    }
    let gt = speed.split_whitespace().next().unwrap_or(speed.as_str());
    let gen = match gt {
        "2.5" => Some("Gen1"),
        "5.0" | "5" => Some("Gen2"),
        "8.0" | "8" => Some("Gen3"),
        "16.0" | "16" => Some("Gen4"),
        "32.0" | "32" => Some("Gen5"),
        "64.0" | "64" => Some("Gen6"),
        _ => None,
    };
    Some(match gen {
        Some(g) => format!("PCIe {g} x{width} ({gt} GT/s)"),
        None => format!("PCIe x{width} ({speed})"),
    })
}

fn linux_read_driver(dev_dir: &std::path::Path) -> Option<String> {
    if let Ok(target) = std::fs::read_link(dev_dir.join("driver")) {
        if let Some(name) = target.file_name().and_then(|s| s.to_str()) {
            if !name.is_empty() {
                return Some(name.to_string());
            }
        }
    }
    if let Ok(uevent) = std::fs::read_to_string(dev_dir.join("uevent")) {
        for line in uevent.lines() {
            if let Some(drv) = line.strip_prefix("DRIVER=") {
                let d = drv.trim();
                if !d.is_empty() {
                    return Some(d.to_string());
                }
            }
        }
    }
    None
}

fn linux_read_hwmon_temp(dir: &std::path::Path) -> Option<f64> {
    let rd = std::fs::read_dir(dir).ok()?;
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("hwmon") {
            continue;
        }
        if let Some(raw) = linux_read_trimmed(&entry.path().join("temp1_input")) {
            if let Ok(milli) = raw.parse::<f64>() {
                if (-40_000.0..=150_000.0).contains(&milli) {
                    return Some(milli / 1000.0);
                }
            }
        }
    }
    None
}

fn linux_collect_governor(sys_root: &std::path::Path) -> Field<String> {
    let cpu_root = sys_root.join("devices/system/cpu");
    let Ok(rd) = std::fs::read_dir(&cpu_root) else {
        return unknown("cpufreq scaling_governor unavailable");
    };
    let mut govs = std::collections::BTreeSet::new();
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(rest) = name.strip_prefix("cpu") {
            if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
                if let Some(g) = linux_read_trimmed(&entry.path().join("cpufreq/scaling_governor")) {
                    govs.insert(g);
                }
            }
        }
    }
    if govs.is_empty() {
        unknown("cpufreq scaling_governor unavailable")
    } else {
        Field::Known(govs.into_iter().collect::<Vec<_>>().join(", "))
    }
}

/// The block device number (`(major, minor)`) of the volume a path lives on, from its `st_dev` (a block device path gives
/// its own `rdev`). None when the path cannot be read.
#[cfg(target_os = "linux")]
pub fn linux_target_devno(path: &str) -> Option<(u32, u32)> {
    use std::os::unix::fs::MetadataExt;
    let md = std::fs::metadata(path).ok()?;
    let d = if (md.mode() & libc::S_IFMT) == libc::S_IFBLK { md.rdev() } else { md.dev() };
    Some((libc::major(d), libc::minor(d)))
}

/// A drive's identity as sysfs reports it (the Linux side of a run's drive record; the Windows side is `disk::DriveIdent`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SysfsIdent {
    pub model: String,
    pub revision: String,
    pub serial: String,
    pub bus: String,
}

/// Drive identity (model, firmware as revision, serial, bus) of the disk behind a block device number, read from sysfs
/// (`class/nvme/<ctrl>/{model,serial,firmware_rev}` for NVMe). Only NVMe is read; any other disk, or a device number with no
/// disk behind it (tmpfs, a RAM disk with no sysfs entry), gives None. Fields a controller does not report stay empty.
pub fn linux_identity_from(sys_root: &std::path::Path, devno: Option<(u32, u32)>) -> Option<SysfsIdent> {
    let devno = devno.filter(|&(maj, _)| maj > 0)?;
    let disk = linux_resolve_whole_disk(sys_root, Some(devno), None)?;
    if !disk.starts_with("nvme") {
        return linux_scsi_identity(sys_root, &disk);
    }
    // A multipath head's identity is its subsystem controller's (see `linux_admin_controller`).
    let ctrl = linux_admin_controller(sys_root, &disk)?;
    let dir = sys_root.join("class/nvme").join(&ctrl);
    let model = linux_read_trimmed(&dir.join("model")).unwrap_or_default();
    let serial = linux_read_trimmed(&dir.join("serial")).unwrap_or_default();
    let revision = linux_read_trimmed(&dir.join("firmware_rev")).unwrap_or_default();
    if model.is_empty() && serial.is_empty() && revision.is_empty() {
        return None;
    }
    Some(SysfsIdent { model, revision, serial, bus: "NVMe".into() })
}

/// Size in bytes of the WHOLE disk behind a block device number (a partition's number gives its parent disk's size, never
/// the partition's), from `block/<disk>/size` (512-byte sectors, whatever the logical sector size). None for no device
/// number, no disk behind it, a missing or unparsable size file, or a zero size. Read-only; never a device open.
pub fn linux_disk_bytes_from(sys_root: &std::path::Path, devno: Option<(u32, u32)>) -> Option<u64> {
    let devno = devno.filter(|&(maj, _)| maj > 0)?;
    let disk = linux_resolve_whole_disk(sys_root, Some(devno), None)?;
    let sectors: u64 = linux_read_trimmed(&sys_root.join("block").join(disk).join("size"))?.parse().ok()?;
    sectors.checked_mul(512).filter(|b| *b > 0)
}

/// Identity of a SCSI-type disk (SATA, SAS, USB bridge, SCSI) from `block/<disk>/device`: model, vendor (not "ATA"), rev,
/// the unit serial from vpd_pg80, and the bus from the disk's sysfs path. None when the device reports none of them.
fn linux_scsi_identity(sys_root: &std::path::Path, disk: &str) -> Option<SysfsIdent> {
    let block_dir = sys_root.join("block").join(disk);
    let dev = block_dir.join("device");
    let model = linux_read_trimmed(&dev.join("model")).unwrap_or_default();
    let vendor = linux_read_trimmed(&dev.join("vendor")).filter(|v| !v.eq_ignore_ascii_case("ATA"));
    let revision = linux_read_trimmed(&dev.join("rev")).unwrap_or_default();
    let serial = std::fs::read(dev.join("vpd_pg80")).ok().and_then(|p| linux_parse_vpd_serial(&p)).unwrap_or_default();
    let model = match vendor {
        Some(v) if !model.is_empty() => format!("{v} {model}"),
        Some(v) => v,
        None => model,
    };
    if model.is_empty() && serial.is_empty() && revision.is_empty() {
        return None;
    }
    // The bus from the path below the sysfs root, so a fixture or a moved root classifies the same way as /sys.
    let canon_block = std::fs::canonicalize(&block_dir).ok();
    let canon_root = std::fs::canonicalize(sys_root).ok();
    let rel = match (canon_block, canon_root) {
        (Some(b), Some(r)) => b.strip_prefix(&r).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
        _ => String::new(),
    };
    Some(SysfsIdent { model, revision, serial, bus: linux_scsi_bus_from_path(&rel).to_string() })
}

/// Bytes written to a block device, from its `/sys/block/<dev>/stat` line: field 7 (index 6) counts 512-byte sectors.
/// This is the kernel's count of writes issued to the device since boot. It is not the drive's own host-written counter.
pub fn linux_parse_block_stat_written(stat: &str) -> Option<u64> {
    let fields: Vec<&str> = stat.split_whitespace().collect();
    if fields.len() < 7 {
        return None;
    }
    fields[6].parse::<u64>().ok().map(|sectors| sectors * 512)
}

/// Data Units Written of an NVMe health log page (02h, bytes 48-63, 128-bit little-endian), in bytes. One unit is
/// 1000 x 512 bytes. None when the page is too short or the product overflows.
pub fn linux_parse_duw_bytes(page: &[u8]) -> Option<u64> {
    if page.len() < 64 {
        return None;
    }
    let mut raw = [0u8; 16];
    raw.copy_from_slice(&page[48..64]);
    let units = u128::from_le_bytes(raw);
    units.checked_mul(crate::bench::profile_guard::DUW_UNIT_BYTES as u128).and_then(|b| u64::try_from(b).ok())
}

/// The drive's host-written bytes from its health log, read through `admin` for `ctrl`. Unknown with the reason when no
/// controller is behind the disk, the read is refused (the admin command needs root or CAP_SYS_ADMIN), or the page is short.
pub fn linux_drive_written_from(ctrl: Option<&str>, admin: &dyn Fn(&str) -> Result<Vec<u8>, String>) -> Field<f64> {
    let Some(ctrl) = ctrl else {
        return unknown("NVMe Data Units Written (log 02h) needs an NVMe controller; this disk has none");
    };
    match admin(ctrl) {
        Ok(page) => match linux_parse_duw_bytes(&page) {
            Some(bytes) => Field::Known(bytes as f64),
            None => unknown("NVMe health log 02h page is too short for Data Units Written"),
        },
        Err(e) => unknown(&format!("NVMe Data Units Written (log 02h) not read from {ctrl}: {e}")),
    }
}

/// The NVMe controller whose admin queue answers for a disk. A controller's own disk is its `nvme<N>` controller; a
/// multipath head (`nvme<S>n<N>`, S = subsystem) uses the first controller of its NVM subsystem, never a controller
/// that is named after the head's number. None for a non-NVMe disk.
pub(crate) fn linux_admin_controller(sys_root: &std::path::Path, disk_name: &str) -> Option<String> {
    if !disk_name.starts_with("nvme") {
        return None;
    }
    if !linux_is_multipath_head(sys_root, disk_name) {
        return linux_nvme_controller(disk_name);
    }
    linux_subsystem_controllers(sys_root, disk_name).into_iter().next()
}

/// The NVMe controllers of the NVM subsystem a multipath head belongs to, sorted by name. Empty when the disk is not a
/// multipath head of a subsystem under `sys_root`.
pub(crate) fn linux_subsystem_controllers(sys_root: &std::path::Path, disk_name: &str) -> Vec<String> {
    let subsystems = sys_root.join("devices/virtual/nvme-subsystem");
    let Ok(rd) = std::fs::read_dir(&subsystems) else {
        return Vec::new();
    };
    let mut dirs: Vec<std::path::PathBuf> = rd.flatten().map(|e| e.path()).collect();
    dirs.sort();
    for dir in dirs {
        if !dir.join(disk_name).exists() {
            continue;
        }
        let Ok(kids_rd) = std::fs::read_dir(&dir) else {
            return Vec::new();
        };
        let mut kids: Vec<String> = kids_rd
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.strip_prefix("nvme").is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit())))
            .collect();
        kids.sort();
        return kids;
    }
    Vec::new()
}

/// The drive's host-written count for a disk, read through one controller's admin queue. A multipath head whose subsystem
/// has more than one controller is unknown: each controller counts only the commands it served, so the count of the one
/// controller read is not the drive's.
pub(crate) fn linux_drive_written_for(sys_root: &std::path::Path, disk_name: &str, admin: &dyn Fn(&str) -> Result<Vec<u8>, String>) -> Field<f64> {
    let ctrls = linux_subsystem_controllers(sys_root, disk_name);
    if ctrls.len() > 1 {
        return unknown(&format!(
            "NVMe Data Units Written (log 02h): the multipath subsystem has {} controllers and each counts only its own commands, so one controller's count is not this drive's",
            ctrls.len()
        ));
    }
    linux_drive_written_from(linux_admin_controller(sys_root, disk_name).as_deref(), admin)
}

/// Bus of a non-NVMe disk, from its sysfs path (relative to the sysfs root): USB, SATA, SAS, or SCSI when none shows.
pub fn linux_scsi_bus_from_path(path: &str) -> &'static str {
    let comps: Vec<&str> = path.split('/').collect();
    if comps.iter().any(|c| c.starts_with("usb")) {
        "USB"
    } else if comps.iter().any(|c| c.starts_with("ata")) {
        "SATA"
    } else if comps.iter().any(|c| c.starts_with("end_device") || c.starts_with("port-")) {
        "SAS"
    } else {
        "SCSI"
    }
}

/// The serial from a SCSI/ATA Vital Product Data page 80h (unit serial number): a 4-byte header (page 80h, length), then ASCII.
pub fn linux_parse_vpd_serial(page: &[u8]) -> Option<String> {
    if page.len() < 4 || page[1] != 0x80 {
        return None;
    }
    let len = u16::from_be_bytes([page[2], page[3]]) as usize;
    let end = (4 + len).min(page.len());
    let s = String::from_utf8_lossy(&page[4..end]).trim().trim_matches('\0').trim().to_string();
    (!s.is_empty()).then_some(s)
}

/// The real Linux admin read: NVMe Get Log Page 02h (health log) of a controller, read-only, through the passthrough ioctl.
#[cfg(target_os = "linux")]
fn linux_admin_read_health_log(ctrl: &str) -> Result<Vec<u8>, String> {
    crate::bench::profile_guard::nvme_admin_read(ctrl, 0x02, 0xFFFF_FFFF, crate::bench::telemetry::get_log_cdw10(0x02, 512, true), 0, 512)
}

/// Linux manifest collector with the real admin read (what `collect` uses).
#[cfg(target_os = "linux")]
pub fn collect_linux_from(
    sys_root: &std::path::Path,
    proc_root: &std::path::Path,
    drive: &str,
    target_dev: Option<(u32, u32)>,
    end: bool,
    m: &mut Manifest,
) {
    let disk = collect_linux_from_with(sys_root, proc_root, drive, target_dev, end, m, &linux_admin_read_health_log);
    if let Some(disk) = disk.filter(|_| !end) {
        apply_driver(m, crate::drive_query::driver_record(&disk));
    }
}

/// Fixture-testable Linux manifest collector (fs, sector sizes, PCIe link, driver, firmware, governor, hwmon temp, and the
/// drive's host-written counter through `admin`, which tests replace so no real controller is ever addressed).
pub fn collect_linux_from_with(
    sys_root: &std::path::Path,
    proc_root: &std::path::Path,
    drive: &str,
    target_dev: Option<(u32, u32)>,
    end: bool,
    m: &mut Manifest,
    admin: &dyn Fn(&str) -> Result<Vec<u8>, String>,
) -> Option<String> {
    let phys_num = drive
        .strip_prefix("\\\\.\\PhysicalDrive")
        .or_else(|| drive.strip_prefix("PhysicalDrive"))
        .and_then(|s| s.parse::<u32>().ok());
    let is_raw_block = phys_num.is_some()
        || drive
            .strip_prefix("/dev/")
            .is_some_and(|n| !n.is_empty() && !n.contains('/') && sys_root.join("block").join(n).exists());
    let mountinfo = std::fs::read_to_string(proc_root.join("self/mountinfo")).unwrap_or_default();

    let mut resolved_devno = target_dev;
    let mut mount_source: Option<String> = None;

    if !end {
        m.power_plan = linux_collect_governor(sys_root);
        if is_raw_block {
            m.fs_type = Field::Known("RAW".into());
        } else if let Some((devno, fs, src)) = linux_find_mount(&mountinfo, drive) {
            m.fs_type = Field::Known(fs);
            if resolved_devno.is_none() {
                resolved_devno = devno;
            }
            mount_source = Some(src);
        } else {
            m.fs_type = unknown("mountinfo entry not found for target");
        }
    } else if !is_raw_block {
        if let Some((devno, _, src)) = linux_find_mount(&mountinfo, drive) {
            if resolved_devno.is_none() {
                resolved_devno = devno;
            }
            mount_source = Some(src);
        }
    }

    let disk_name = if let Some(n) = phys_num {
        let nvme = format!("nvme{n}n1");
        let ram = format!("ram{n}");
        if sys_root.join("block").join(&nvme).exists() {
            Some(nvme)
        } else if sys_root.join("block").join(&ram).exists() {
            Some(ram)
        } else {
            None
        }
    } else if is_raw_block {
        linux_resolve_whole_disk(sys_root, resolved_devno, Some(drive))
    } else {
        linux_resolve_whole_disk(sys_root, resolved_devno, mount_source.as_deref())
    };

    if let Some(disk) = disk_name.clone() {
        let block_dir = sys_root.join("block").join(&disk);
        if !end {
            // Read-only: dm-crypt holders from sysfs (M1.4). No device is opened.
            m.encryption = Field::Known(crate::probe::encryption_audit::verdict_label(&crate::probe::encryption_audit::linux_crypt_verdict(sys_root, &disk, &crate::probe::tcg_level0::TcgState::NotRead("the manifest does not send Level 0 Discovery".to_string()))));
        }
        let ctrl = linux_nvme_controller_for(sys_root, &disk);
        let ctrl_dir = ctrl.as_ref().map(|c| sys_root.join("class/nvme").join(c));
        let pci_dir = ctrl_dir
            .as_ref()
            .map(|c| c.join("device"))
            .filter(|p| p.exists())
            .unwrap_or_else(|| block_dir.join("device"));

        if !end {
            m.logical_sector = linux_read_trimmed(&block_dir.join("queue/logical_block_size"))
                .and_then(|s| s.parse::<u32>().ok())
                .filter(|&v| v > 0)
                .map(Field::Known)
                .unwrap_or_else(|| unknown("logical_block_size unavailable"));
            m.physical_sector = linux_read_trimmed(&block_dir.join("queue/physical_block_size"))
                .and_then(|s| s.parse::<u32>().ok())
                .filter(|&v| v > 0)
                .map(Field::Known)
                .unwrap_or_else(|| unknown("physical_block_size unavailable"));

            m.link_negotiated = linux_format_pcie_link(
                linux_read_trimmed(&pci_dir.join("current_link_speed")),
                linux_read_trimmed(&pci_dir.join("current_link_width")),
            )
            .map(Field::Known)
            .unwrap_or_else(|| unknown("PCIe current link speed/width unavailable"));

            m.link_capable = linux_format_pcie_link(
                linux_read_trimmed(&pci_dir.join("max_link_speed")),
                linux_read_trimmed(&pci_dir.join("max_link_width")),
            )
            .map(Field::Known)
            .unwrap_or_else(|| unknown("PCIe max link speed/width unavailable"));

            m.driver = linux_read_driver(&pci_dir)
                .or_else(|| linux_read_driver(&block_dir.join("device")))
                .map(Field::Known)
                .unwrap_or_else(|| unknown("sysfs storage driver unavailable"));

            m.firmware = ctrl_dir
                .as_ref()
                .and_then(|c| linux_read_trimmed(&c.join("firmware_rev")))
                .or_else(|| linux_read_trimmed(&block_dir.join("device/firmware_rev")))
                .or_else(|| linux_read_trimmed(&block_dir.join("device/rev")))
                .map(Field::Known)
                .unwrap_or_else(|| unknown("device did not report firmware"));
        }

        let temp = ctrl_dir
            .as_ref()
            .and_then(|c| linux_read_hwmon_temp(c))
            .or_else(|| linux_read_hwmon_temp(&block_dir.join("device")))
            .map(Field::Known)
            .unwrap_or_else(|| unknown("hwmon temperature sensor unavailable"));
        // The drive's own host-written count: NVMe log 02h Data Units Written, read through the read-only admin command of
        // the disk's controller (a multipath head uses its subsystem controller). Unknown with the reason when it cannot be read.
        let written = linux_drive_written_for(sys_root, &disk, admin);
        let os_written = linux_read_trimmed(&block_dir.join("stat"))
            .and_then(|s| linux_parse_block_stat_written(&s))
            .map(Field::Known)
            .unwrap_or_else(|| unknown("/sys/block stat unavailable"));
        if end {
            m.temp_end_c = temp;
            m.written_end_bytes = written;
            m.os_block_written_end_bytes = os_written;
        } else {
            m.temp_start_c = temp;
            m.written_start_bytes = written;
            m.os_block_written_start_bytes = os_written;
        }
    } else {
        let reason = "target has no single physical disk (for example tmpfs or a RAM disk)";
        if !end {
            m.logical_sector = unknown(reason);
            m.physical_sector = unknown(reason);
            m.link_negotiated = unknown(reason);
            m.link_capable = unknown(reason);
            no_disk_driver(m);
            m.firmware = unknown(reason);
            m.temp_start_c = unknown(reason);
            m.written_start_bytes = unknown(reason);
            m.os_block_written_start_bytes = unknown(reason);
        } else {
            m.temp_end_c = unknown(reason);
            m.written_end_bytes = unknown(reason);
            m.os_block_written_end_bytes = unknown(reason);
        }
    }
    disk_name
}

/// Only existing read-only identity and health collectors; never infers sensor readings.
pub fn collect(drive: &str, end: bool, m: &mut Manifest) {
    #[cfg(all(windows, feature = "gui"))]
    {
        let phys_num = drive.strip_prefix("\\\\.\\PhysicalDrive").or_else(|| drive.strip_prefix("PhysicalDrive")).and_then(|s| s.parse::<u32>().ok());
        if !end {
            m.power_plan = query_power_plan();
            #[cfg(feature = "dstorage")]
            {
                if phys_num.is_none() {
                    m.bypassio = Field::Known(crate::dstorage::query_bypassio(drive));
                }
                let ds_p = crate::dstorage::probe(None);
                m.dstorage_version = if ds_p.available {
                    Field::Known(ds_p.version)
                } else {
                    unknown(&ds_p.error.unwrap_or_else(|| "DirectStorage unavailable".into()))
                };
                m.gpu_driver = query_gpu_driver();
            }
            if phys_num.is_none() {
                // Read-only BitLocker state of the letter (`manage-bde -status`); a raw disk has no volume to report.
                m.encryption = match drive.chars().next().filter(|c| c.is_ascii_alphabetic()) {
                    Some(letter) => match crate::probe::encryption_audit::read_bitlocker(letter) {
                        Ok(b) => Field::Known(crate::probe::encryption_audit::verdict_label(&crate::probe::encryption_audit::verdict_with_tcg(Some(&b), None, &crate::probe::tcg_level0::TcgState::NotRead("the manifest does not send Level 0 Discovery".to_string())))),
                        Err(e) => unknown(&e),
                    },
                    None => unknown("target is not a drive letter"),
                };
                use windows::{core::HSTRING, Win32::Storage::FileSystem::{GetDiskFreeSpaceW, GetVolumeInformationW}};
                let root = HSTRING::from(format!("{}\\", drive.trim_end_matches('\\')));
                let mut fs = [0u16; 64];
                if unsafe { GetVolumeInformationW(&root, None, None, None, None, Some(&mut fs)) }.is_ok() {
                    m.fs_type = Field::Known(String::from_utf16_lossy(&fs[..fs.iter().position(|v| *v == 0).unwrap_or(fs.len())]));
                } else { m.fs_type = unknown("GetVolumeInformation failed"); }
                let mut bytes = 0;
                if unsafe { GetDiskFreeSpaceW(&root, None, Some(&mut bytes), None, None) }.is_ok() && bytes > 0 {
                    m.logical_sector = Field::Known(bytes);
                } else { m.logical_sector = unknown("volume sector size unavailable"); }
                if let Some((logical, physical)) = query_sector_alignment(&format!("\\\\.\\{}", drive.trim_end_matches('\\'))) {
                    if !m.logical_sector.is_known() { m.logical_sector = Field::Known(logical); }
                    m.physical_sector = Field::Known(physical);
                } else {
                    m.physical_sector = unknown("storage alignment property unavailable");
                }
            }
        }
        let found = if let Some(n) = phys_num {
            crate::disk::identify().into_iter().find(|d| d.n == n)
        } else {
            crate::disk::identify().into_iter().find(|d| d.letters.iter().any(|l| l.eq_ignore_ascii_case(drive)))
        };
        if let Some(id) = found {
            if !end {
                m.firmware = if id.fw.is_empty() { unknown("device did not report firmware") } else { Field::Known(id.fw.clone()) };
                m.link_negotiated = if id.link.is_empty() { unknown("PnP did not report a link") } else { Field::Known(id.link.clone()) };
                m.link_capable = if let Some((_, max)) = id.link.split_once("(max ") { Field::Known(max.trim_end_matches(')').to_string()) } else { unknown("capable link not separately reported by PnP") };
                if !m.physical_sector.is_known() {
                    if let Some((logical, physical)) = query_sector_alignment(&format!("\\\\.\\PhysicalDrive{}", id.n)) {
                        if !m.logical_sector.is_known() { m.logical_sector = Field::Known(logical); }
                        m.physical_sector = Field::Known(physical);
                    }
                }
            }
            let health = crate::disk::disk_health(&id);
            let nvme_health = if id.bus == "NVMe" { crate::disk::nvme_health(id.n) } else { None };
            let temp = health.as_ref().filter(|h| h.temp_c > 0.0).map(|h| Field::Known(h.temp_c)).unwrap_or_else(|| unknown("health sensor unavailable"));
            let written = nvme_health.as_ref().map(|h| Field::Known(h.written_bytes)).unwrap_or_else(|| unknown("NVMe host written counter unavailable"));
            if end { m.temp_end_c = temp; m.written_end_bytes = written; }
            else { m.temp_start_c = temp; m.written_start_bytes = written; }
        } else {
            let reason = "target has no single physical disk (for example a RAM disk)";
            m.link_negotiated = unknown(reason); m.link_capable = unknown(reason);
            m.firmware = unknown(reason); m.temp_start_c = unknown(reason); m.temp_end_c = unknown(reason);
            m.written_start_bytes = unknown(reason); m.written_end_bytes = unknown(reason);
        }
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        let target_dev = std::fs::metadata(drive).ok().map(|md| {
            let d = if (md.mode() & libc::S_IFMT) == libc::S_IFBLK { md.rdev() } else { md.dev() };
            (libc::major(d), libc::minor(d))
        });
        collect_linux_from(std::path::Path::new("/sys"), std::path::Path::new("/proc"), drive, target_dev, end, m);
    }
    #[cfg(not(any(all(windows, feature = "gui"), target_os = "linux")))]
    { let _ = drive; m.link_negotiated = unknown("native disk collectors unavailable in this build"); }
    // Read once, before the measured part. The Windows drivers are read in every build, also the one without a window.
    if !end {
        m.os_build = crate::bench::os_build_text().map(Field::Known).unwrap_or_else(|| unknown("the system did not tell its build"));
        #[cfg(windows)]
        collect_windows_driver(drive, m, &crate::drive_query::driver_record);
    }
}

const NO_SINGLE_DISK: &str = "target has no single physical disk (for example tmpfs or a RAM disk)";

/// The driver fields of a target that lies on no one physical disk.
fn no_disk_driver(m: &mut Manifest) {
    m.driver = unknown(NO_SINGLE_DISK);
    m.driver_version = unknown(NO_SINGLE_DISK);
    m.filters = unknown(NO_SINGLE_DISK);
}

/// Puts what was read about a drive's drivers into the record. A value the reader does not have keeps what was there.
pub fn apply_driver(m: &mut Manifest, record: Option<crate::drive_query::DriverRecord>) {
    let record = record.unwrap_or_default();
    for (field, value, why) in [
        (&mut m.driver, record.driver, "the system named no storage driver for this drive"),
        (&mut m.driver_version, record.version, "the system told no driver version for this drive"),
        (&mut m.filters, record.filters, "the system did not list what sits on this drive"),
    ] {
        match value {
            Some(value) => *field = Field::Known(value),
            None if !field.is_known() => *field = unknown(why),
            None => {}
        }
    }
}

/// The driver record of the one physical disk behind a drive letter or a PhysicalDrive path.
#[cfg(windows)]
fn collect_windows_driver(drive: &str, m: &mut Manifest, read: &dyn Fn(u32) -> Option<crate::drive_query::DriverRecord>) {
    let number = drive.strip_prefix("PhysicalDrive").and_then(|s| s.parse::<u32>().ok())
        .or_else(|| crate::drive_thermal::win::disk_number(std::path::Path::new(drive)));
    match number {
        Some(number) => apply_driver(m, read(number)),
        None => no_disk_driver(m),
    }
}
