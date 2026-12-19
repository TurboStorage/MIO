//! Read-only NVMe SMART / Health Information (Get Log Page 02h) through the admin passthrough ioctl.
//! Reads only: no command here can change the drive. Never call it for a drive that is running a benchmark.

use std::io;
use std::os::fd::AsRawFd;

/// `struct nvme_admin_cmd` from <linux/nvme_ioctl.h>.
#[repr(C)]
#[derive(Default)]
struct AdminCmd {
    opcode: u8, flags: u8, rsvd1: u16, nsid: u32, cdw2: u32, cdw3: u32,
    metadata: u64, addr: u64, metadata_len: u32, data_len: u32,
    cdw10: u32, cdw11: u32, cdw12: u32, cdw13: u32, cdw14: u32, cdw15: u32,
    timeout_ms: u32, result: u32,
}

/// _IOWR('N', 0x41, struct nvme_admin_cmd)
const NVME_IOCTL_ADMIN_CMD: u64 = (3u64 << 30) | ((std::mem::size_of::<AdminCmd>() as u64) << 16) | ((b'N' as u64) << 8) | 0x41;
const GET_LOG_PAGE: u8 = 0x02;
const LID_SMART: u32 = 0x02;
const RAE: u32 = 1 << 15; // retain asynchronous events: reading must not clear them
const LOG_BYTES: usize = 512;

/// The Get Log Page command for the SMART log, all namespaces, 512 bytes, into `buf`.
fn smart_command(buf: &mut [u8; LOG_BYTES]) -> AdminCmd {
    let numd = (LOG_BYTES / 4 - 1) as u32;
    AdminCmd { opcode: GET_LOG_PAGE, nsid: 0xFFFF_FFFF, addr: buf.as_mut_ptr() as u64, data_len: LOG_BYTES as u32,
        cdw10: (numd << 16) | RAE | LID_SMART, timeout_ms: 5000, ..Default::default() }
}

pub use crate::nvme_smart::{parse_smart, Smart};

/// Controller names look like nvme0; their namespaces are nvme0n1, nvme0n2, ...
pub fn is_controller(name: &str) -> bool { name.strip_prefix("nvme").is_some_and(|r| !r.is_empty() && r.bytes().all(|c| c.is_ascii_digit())) }

/// True when no namespace of `controller` has a request in flight, from /proc/diskstats text (column 12, index 11: iostats field 9, requests in flight).
pub fn controller_is_idle(diskstats: &str, controller: &str) -> bool {
    let prefix = format!("{controller}n");
    diskstats.lines().all(|l| {
        let f: Vec<&str> = l.split_whitespace().collect();
        match f.get(2) {
            Some(n) if n.starts_with(&prefix) && n[prefix.len()..].bytes().next().is_some_and(|c| c.is_ascii_digit()) => f.get(11).and_then(|v| v.parse::<u64>().ok()) == Some(0),
            _ => true,
        }
    })
}

/// True when any process holds a generic character device (/dev/ngXnY) of the controller open. Passthrough I/O through it
/// is not counted in /proc/diskstats, so the in-flight check alone would miss a benchmark running that way.
pub fn generic_device_in_use(controller: &str) -> bool {
    let prefix = format!("/dev/ng{}n", controller.trim_start_matches("nvme"));
    let Ok(procs) = std::fs::read_dir("/proc") else { return true };
    for p in procs.flatten() {
        if !p.file_name().to_string_lossy().bytes().all(|c| c.is_ascii_digit()) { continue; }
        let Ok(fds) = std::fs::read_dir(p.path().join("fd")) else { continue };
        for fd in fds.flatten() {
            if std::fs::read_link(fd.path()).ok().and_then(|t| t.to_str().map(|t| t.starts_with(&prefix))).unwrap_or(false) { return true; }
        }
    }
    false
}

#[derive(Debug)]
pub enum SmartError { NotController, Busy, UnderTest, Io(io::Error), Short }
impl From<io::Error> for SmartError { fn from(e: io::Error) -> Self { SmartError::Io(e) } }

/// Reads the SMART log of `/dev/<controller>`. Refuses while the drive is under test or has I/O in flight.
/// Needs CAP_SYS_ADMIN (the collector has it).
pub fn read_smart(controller: &str, under_test: bool) -> Result<Smart, SmartError> {
    if !is_controller(controller) { return Err(SmartError::NotController); }
    if under_test { return Err(SmartError::UnderTest); }
    if !controller_is_idle(&std::fs::read_to_string("/proc/diskstats")?, controller) || generic_device_in_use(controller) { return Err(SmartError::Busy); }
    let file = std::fs::OpenOptions::new().read(true).open(format!("/dev/{controller}"))?;
    let mut buf = [0u8; LOG_BYTES];
    let mut cmd = smart_command(&mut buf);
    // SAFETY: cmd is a valid nvme_admin_cmd whose data pointer addresses `buf` (512 bytes, alive for the call).
    let r = unsafe { libc::ioctl(file.as_raw_fd(), NVME_IOCTL_ADMIN_CMD as _, &mut cmd as *mut AdminCmd) };
    if r < 0 { return Err(io::Error::last_os_error().into()); }
    if r > 0 { return Err(io::Error::other(format!("NVMe status {r:#x}")).into()); }
    parse_smart(&buf).ok_or(SmartError::Short)
}

/// The NVMe controller (`nvme0`) behind the file system that holds `path`, found through sysfs (None for RAM disks,
/// null_blk, network shares and anything not on NVMe). Reads the symlink `/sys/dev/block/<major>:<minor>` and takes
/// the first path component that names a controller.
pub fn controller_for_path(path: &std::path::Path) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let dev = std::fs::metadata(path).ok()?.dev();
    let (major, minor) = (((dev >> 8) & 0xfff) | ((dev >> 32) & !0xfff), (dev & 0xff) | ((dev >> 12) & !0xff));
    let real = std::fs::canonicalize(format!("/sys/dev/block/{major}:{minor}")).ok()?;
    controller_in(&real.to_string_lossy())
}

/// The first `nvmeN` component of a sysfs device path.
pub fn controller_in(sysfs_path: &str) -> Option<String> {
    sysfs_path.split('/').find(|c| is_controller(c)).map(str::to_string)
}

/// The composite temperature from the controller's hwmon sensor (sysfs, no command to the drive), in °C.
pub fn hwmon_temp_c(controller: &str) -> Option<f64> {
    // The sensor sits directly under the controller (/sys/class/nvme/nvme1/hwmon4/temp1_input = Composite).
    for dir in std::fs::read_dir(format!("/sys/class/nvme/{controller}")).ok()?.flatten() {
        if !dir.file_name().to_string_lossy().starts_with("hwmon") { continue; }
        if let Ok(t) = std::fs::read_to_string(dir.path().join("temp1_input")) {
            return t.trim().parse::<f64>().ok().map(|m| m / 1000.0);
        }
    }
    None
}

/// A SMART snapshot for a run record: before or after the test, never during it (`read_smart` refuses a drive with
/// I/O in flight). None when the drive is not NVMe, the process lacks the privilege, or the drive is busy.
pub fn snapshot(controller: &str, now_ms: u64) -> Option<crate::bench_schema::SmartSnapshot> {
    let s = read_smart(controller, false).ok()?;
    Some(crate::nvme_smart::to_snapshot(&s, "controller", controller, now_ms))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_matches_the_kernel_abi() {
        assert_eq!(std::mem::size_of::<AdminCmd>(), 72);
        assert_eq!((std::mem::offset_of!(AdminCmd, nsid), std::mem::offset_of!(AdminCmd, addr), std::mem::offset_of!(AdminCmd, data_len)), (4, 24, 36));
        assert_eq!((std::mem::offset_of!(AdminCmd, cdw10), std::mem::offset_of!(AdminCmd, cdw15), std::mem::offset_of!(AdminCmd, timeout_ms), std::mem::offset_of!(AdminCmd, result)), (40, 60, 64, 68));
        assert_eq!(NVME_IOCTL_ADMIN_CMD, 0xC048_4E41);
        let mut buf = [0u8; 512];
        let c = smart_command(&mut buf);
        assert_eq!((c.opcode, c.nsid, c.data_len), (0x02, 0xFFFF_FFFF, 512));
        assert_eq!(c.cdw10, (127 << 16) | (1 << 15) | 0x02, "NUMD 127 (512 bytes), RAE set, log page 02h");
        assert_eq!((c.cdw11, c.cdw12, c.cdw13, c.cdw14, c.cdw15), (0, 0, 0, 0, 0));
        assert_eq!(c.addr, buf.as_ptr() as u64);
    }

    #[test]
    fn a_log_page_decodes_field_by_field() {
        let mut b = [0u8; 512];
        b[0] = 0x04;
        b[1..3].copy_from_slice(&(273u16 + 41).to_le_bytes());
        b[3] = 100; b[4] = 10; b[5] = 7;
        b[32] = 5; b[48] = 9; b[64] = 11; b[80] = 13; b[96] = 3; b[112] = 4; b[128..130].copy_from_slice(&1234u16.to_le_bytes());
        b[144] = 2; b[160] = 1; b[176] = 6;
        b[192] = 8; b[196] = 0;
        b[200..202].copy_from_slice(&(273u16 + 45).to_le_bytes());
        b[202..204].copy_from_slice(&(273u16 + 52).to_le_bytes());
        let s = parse_smart(&b).unwrap();
        assert_eq!((s.critical_warning, s.temperature_c, s.available_spare_pct, s.spare_threshold_pct, s.percent_used), (4, 41, 100, 10, 7));
        assert_eq!((s.data_units_read, s.data_units_written, s.host_read_commands, s.host_write_commands), (5, 9, 11, 13));
        assert_eq!((s.controller_busy_minutes, s.power_cycles, s.power_on_hours, s.unsafe_shutdowns, s.media_errors, s.error_log_entries), (3, 4, 1234, 2, 1, 6));
        assert_eq!((s.warning_temp_minutes, s.critical_temp_minutes, s.sensors_c.clone()), (8, 0, vec![45, 52]));
        assert_eq!(s.bytes_written(), Some(9 * 512_000));
        assert!(parse_smart(&b[..100]).is_none());
    }

    #[test]
    fn a_full_width_counter_does_not_wrap() {
        let mut b = [0u8; 512];
        b[48..64].copy_from_slice(&[0xFF; 16]);
        let s = parse_smart(&b).unwrap();
        assert_eq!(s.data_units_written, u128::MAX);
        assert_eq!(s.bytes_written(), None);
    }

    #[test]
    fn the_only_command_this_module_can_build_is_get_log_page() {
        let mut buf = [0u8; 512];
        assert_eq!(smart_command(&mut buf).opcode, 0x02);
        assert!(!generic_device_in_use("nvme9999"));
    }

    #[test]
    fn only_controller_names_are_accepted() {
        assert!(is_controller("nvme0") && is_controller("nvme12"));
        assert!(!is_controller("nvme0n1") && !is_controller("nvme") && !is_controller("sda") && !is_controller("../nvme0"));
    }

    #[test]
    fn busy_namespaces_block_the_read_and_other_drives_do_not() {
        let line = |n: &str, inflight: u32| format!("   259       0 {n} 10 0 80 5 10 0 80 5 {inflight} 7 9 0 0 0 0 0 0\n");
        let idle = format!("{}{}", line("nvme0n1", 0), line("nvme1n1", 3));
        assert!(controller_is_idle(&idle, "nvme0"));
        assert!(!controller_is_idle(&idle, "nvme1"));
        assert!(controller_is_idle(&line("nvme10n1", 5), "nvme1"), "nvme1 must not match nvme10n1");
    }

    #[test]
    fn a_drive_under_test_or_a_bad_name_is_refused_before_any_device_is_opened() {
        assert!(matches!(read_smart("nvme0", true), Err(SmartError::UnderTest)));
        assert!(matches!(read_smart("sda", false), Err(SmartError::NotController)));
    }

    /// Manual: `sudo <test binary> --ignored live_smart --nocapture` with MAPIO_NVME=nvme0 on an idle drive.
    #[test]
    #[ignore = "reads the live SMART log of the NVMe controller named in MAPIO_NVME (default nvme0): needs a real controller"]
    fn live_smart() {
        let c = std::env::var("MAPIO_NVME").unwrap_or_else(|_| "nvme0".into());
        println!("{:#?}", read_smart(&c, false));
    }

    #[test]
    fn controller_is_found_in_a_sysfs_path() {
        assert_eq!(controller_in("/sys/devices/pci0000:00/0000:00:06.0/nvme/nvme3/nvme3n1/nvme3n1p2").as_deref(), Some("nvme3"));
        assert_eq!(controller_in("/sys/devices/virtual/block/nullb0"), None);
        assert_eq!(controller_in("/sys/devices/pci0000:00/nvme/nvme12/nvme12n1"), Some("nvme12".to_string()));
    }

    /// Manual: `MAPIO_PATH=/ cargo test live_controller -- --ignored --nocapture` on a machine with NVMe.
    #[test]
    #[ignore = "maps the path in MAPIO_PATH (default /) to its sysfs controller: needs real storage on the host"]
    fn live_controller_for_path() {
        let p = std::env::var("MAPIO_PATH").unwrap_or_else(|_| "/".into());
        let c = controller_for_path(std::path::Path::new(&p));
        println!("{p} -> {c:?}; hwmon {:?}", c.as_deref().and_then(hwmon_temp_c));
    }
}
