//! Drive temperature for the device that holds a path, so a throughput change can be told apart from thermal
//! throttling. Linux: the NVMe controller's hwmon `temp1_input` (readable without root). Windows: the composite
//! temperature of NVMe log 02h through IOCTL_STORAGE_QUERY_PROPERTY (`drive_thermal`). Elsewhere, and for drives
//! that answer neither: `None`, which the report shows as "unavailable".

use std::path::Path;

/// Temperature in degrees Celsius of the NVMe drive that holds `path`, if it can be read.
pub fn temp_c(path: &Path) -> Option<f64> {
    #[cfg(target_os = "linux")]
    {
        // D4: the hwmon read makes the kernel query the drive; it goes through the 5 s drive-query gate.
        let p = path.to_path_buf();
        crate::drive_thermal::run_gated(move || {
            let dev = device_number(&std::fs::metadata(&p).ok()?);
            // SAFETY: major/minor are pure arithmetic on the device number.
            let (major, minor) = (libc::major(dev), libc::minor(dev));
            temp_for_block_dev(Path::new("/sys"), major, minor)
        })
        .flatten()
    }
    #[cfg(windows)]
    {
        crate::drive_thermal::win::temp_c(path)
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = path;
        None
    }
}

/// The device number to look the drive up by. A regular file or folder: `st_dev`, the device of the filesystem that holds
/// it. A block-device node (a raw run on `/dev/nvme0n1`): `st_rdev`, the device the node stands for; its `st_dev` is the
/// device of devtmpfs, which has no drive and so never resolved to a temperature.
#[cfg(unix)]
pub(crate) fn device_number(md: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    if md.file_type().is_block_device() { md.rdev() } else { md.dev() }
}

/// `sys_root` is `/sys` (a fixture tree in tests). Finds the controller name (`nvmeN`) in the resolved
/// `/sys/dev/block/<major>:<minor>` path, then reads `class/nvme/nvmeN/hwmon*/temp1_input` (millidegrees).
pub fn temp_for_block_dev(sys_root: &Path, major: u32, minor: u32) -> Option<f64> {
    let dir = controller_dir(sys_root, major, minor)?;
    for entry in std::fs::read_dir(&dir).ok()? {
        let entry = entry.ok()?;
        if !entry.file_name().to_string_lossy().starts_with("hwmon") { continue; }
        let raw = std::fs::read_to_string(entry.path().join("temp1_input")).ok()?;
        let milli: f64 = raw.trim().parse().ok()?;
        if (-40_000.0..=150_000.0).contains(&milli) { return Some(milli / 1000.0); }
    }
    None
}

/// `class/nvme/nvmeN` of the controller behind a block device (the `nvmeN` found in the resolved
/// `/sys/dev/block/<major>:<minor>` path). None for a device that is not NVMe.
pub fn controller_dir(sys_root: &Path, major: u32, minor: u32) -> Option<std::path::PathBuf> {
    let resolved = std::fs::canonicalize(sys_root.join("dev/block").join(format!("{major}:{minor}"))).ok()?;
    let comps: Vec<String> = resolved.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    let is_ctrl = |s: &str| s.len() > 4 && s.starts_with("nvme") && s[4..].chars().all(|c| c.is_ascii_digit());
    let ctrl = comps.windows(2).find(|w| w[0] == "nvme" && is_ctrl(&w[1]))?[1].clone();
    Some(sys_root.join("class/nvme").join(ctrl))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    /// A regular file is looked up by the device of its filesystem (`st_dev`), not by `st_rdev` (0 for a file).
    #[test]
    fn a_regular_file_uses_the_filesystem_device_number() {
        use std::os::unix::fs::MetadataExt;
        let dir = crate::bench::test_root().join(format!("mapio-dev-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("f");
        std::fs::write(&f, b"x").unwrap();
        let md = std::fs::metadata(&f).unwrap();
        assert_eq!(device_number(&md), md.dev());
        assert_eq!(md.rdev(), 0, "a regular file has no device of its own, so rdev would be wrong for it");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A block-device node is looked up by what it stands for (`st_rdev`). Reads only the metadata of a node under
    /// /dev; nothing is opened. Skipped (and says so) where /dev has no block node.
    #[test]
    fn a_block_device_node_uses_rdev_not_the_devtmpfs_device() {
        use std::os::unix::fs::{FileTypeExt, MetadataExt};
        let node = std::fs::read_dir("/dev").into_iter().flatten().flatten().map(|e| e.path()).find(|p| std::fs::symlink_metadata(p).map(|m| m.file_type().is_block_device()).unwrap_or(false));
        let Some(node) = node else {
            eprintln!("SKIPPED a_block_device_node_uses_rdev: no block device node under /dev here");
            return;
        };
        let md = std::fs::metadata(&node).unwrap();
        assert_eq!(device_number(&md), md.rdev());
        assert_ne!(md.rdev(), md.dev(), "the node's own number differs from devtmpfs's");
    }

    #[test]
    fn reads_the_controller_hwmon_for_a_partition() {
        let root = crate::bench::test_root().join(format!("mapio-temp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let part = root.join("devices/pci0000:00/0000:02:00.0/nvme/nvme1/nvme1n1/nvme1n1p2");
        std::fs::create_dir_all(&part).unwrap();
        std::fs::create_dir_all(root.join("dev/block")).unwrap();
        symlink(&part, root.join("dev/block/259:3")).unwrap();
        let hw = root.join("class/nvme/nvme1/hwmon4");
        std::fs::create_dir_all(&hw).unwrap();
        std::fs::write(hw.join("temp1_input"), "33850\n").unwrap();
        assert_eq!(temp_for_block_dev(&root, 259, 3), Some(33.85));
        assert_eq!(temp_for_block_dev(&root, 259, 9), None, "unknown device");
        std::fs::write(hw.join("temp1_input"), "999999\n").unwrap();
        assert_eq!(temp_for_block_dev(&root, 259, 3), None, "an absurd reading is not reported");
        let sata = root.join("devices/pci/ata1/host0/target0/block/sda");
        std::fs::create_dir_all(&sata).unwrap();
        symlink(&sata, root.join("dev/block/8:0")).unwrap();
        assert_eq!(temp_for_block_dev(&root, 8, 0), None, "not an NVMe device");
        let _ = std::fs::remove_dir_all(&root);
    }
}

/// The runner's start and end temperature around one test run, with the reader as a parameter so a test can feed a
/// fake source. Order: the start read, then `run`, then the end read; an error from `run` skips the end read (as the
/// runner's `?` always did). `runner.rs` calls this with `temp_c` for every test pass.
pub fn around<T, E>(path: &Path, source: impl Fn(&Path) -> Option<f64>, run: impl FnOnce() -> Result<T, E>) -> Result<(Option<f64>, T, Option<f64>), E> {
    let start = source(path);
    let res = run()?;
    let end = source(path);
    Ok((start, res, end))
}

#[cfg(test)]
mod bracket_tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    #[test]
    fn the_run_is_bracketed_by_one_read_each_side() {
        let order = RefCell::new(Vec::<String>::new());
        let n = Cell::new(40.0);
        let source = |p: &Path| {
            order.borrow_mut().push(format!("read {}", p.display()));
            n.set(n.get() + 1.0);
            Some(n.get())
        };
        let (start, res, end) = around(Path::new("G:/t.bin"), source, || {
            order.borrow_mut().push("run".to_string());
            Ok::<u8, ()>(7)
        })
        .unwrap();
        assert_eq!((start, res, end), (Some(41.0), 7, Some(42.0)));
        assert_eq!(*order.borrow(), ["read G:/t.bin", "run", "read G:/t.bin"]);
    }

    #[test]
    fn an_unreadable_drive_is_none_at_either_end_and_the_run_still_happens() {
        let ran = Cell::new(false);
        let (start, res, end) = around(Path::new("G:/t.bin"), |_| None, || {
            ran.set(true);
            Ok::<&str, ()>("done")
        })
        .unwrap();
        assert!(ran.get());
        assert_eq!((start, res, end), (None, "done", None));
    }

    #[test]
    fn a_failed_run_skips_the_end_read() {
        let reads = Cell::new(0u32);
        let r = around(
            Path::new("G:/t.bin"),
            |_| {
                reads.set(reads.get() + 1);
                Some(30.0)
            },
            || Err::<u8, &str>("the test failed"),
        );
        assert_eq!(r.err(), Some("the test failed"));
        assert_eq!(reads.get(), 1, "only the start was read");
    }
}
