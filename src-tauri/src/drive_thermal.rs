//! M24: what a test's start or end knows about the drive's heat and link, and the RC-1 throttle producer.
//! Pure parsers (all platforms, tested over fixture bytes) plus read-only platform readers: Windows through
//! IOCTL_STORAGE_QUERY_PROPERTY (NVMe log 02h and Identify Controller on the disk's own handle, opened with no access
//! rights) and, for the link, disk n's own parent devnode (SetupAPI; each disk interface is opened with no access
//! rights only to find which one is disk n); Linux through sysfs (hwmon temperature, PCIe link files). Nothing here
//! writes to a device.

use serde::{Deserialize, Serialize};

/// Kelvin values are the drive's own (0 = no reading, stored as None). Counters are the NVMe SMART / Health log (02h)
/// fields, NVMe Base 2.1 Figure 206; thresholds are Identify Controller fields, Figure 312.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct ThermalSnapshot {
    /// Composite temperature, Kelvin (log 02h bytes 2:1).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temp_k: Option<u16>,
    /// Warning and critical composite temperature thresholds, Kelvin (WCTEMP 267:266, CCTEMP 269:268).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warn_temp_k: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crit_temp_k: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub critical_warning: Option<u8>,
    /// Minutes at or above WCTEMP (195:192) and at or above CCTEMP (199:196).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wctt_min: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cctt_min: Option<u32>,
    /// Host-controlled thermal management: transition counts (219:216, 223:220) and seconds (227:224, 231:228).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tmt1_count: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tmt2_count: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tmt1_s: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tmt2_s: Option<u32>,
    /// The negotiated link as the OS labels it, and whether it is below what the device is capable of (None = unknown).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link_below_capable: Option<bool>,
}

impl ThermalSnapshot {
    pub fn temp_c(&self) -> Option<f64> {
        self.temp_k.map(|k| k as f64 - 273.15)
    }
    fn counters(&self) -> [Option<u32>; 6] {
        [self.wctt_min, self.cctt_min, self.tmt1_count, self.tmt2_count, self.tmt1_s, self.tmt2_s]
    }
}

pub const FLAG_THROTTLED: &str = "throttled";
pub const FLAG_LINK_DOWNTRAINED: &str = "link_downtrained";
pub const FLAG_THROTTLE_UNCHECKED: &str = "throttle_unchecked";
pub const FLAG_LINK_BELOW_CAPABLE: &str = "link_below_capable";

fn u16_at(d: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([d[at], d[at + 1]])
}
fn u32_at(d: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([d[at], d[at + 1], d[at + 2], d[at + 3]])
}
fn kelvin(v: u16) -> Option<u16> {
    (v != 0).then_some(v)
}
/// A composite temperature inside -40..150 C (233..423 K), the range the Linux reader accepts; else no reading.
fn plausible_k(v: u16) -> Option<u16> {
    (233..=423).contains(&v).then_some(v)
}

/// Composite temperature, critical warning and thermal counters from a log 02h payload. None when shorter than 232
/// bytes; a longer buffer is read from its first 232.
pub fn parse_smart_thermal(d: &[u8]) -> Option<ThermalSnapshot> {
    if d.len() < 232 {
        return None;
    }
    Some(ThermalSnapshot {
        temp_k: plausible_k(u16_at(d, 1)),
        critical_warning: Some(d[0]),
        wctt_min: Some(u32_at(d, 192)),
        cctt_min: Some(u32_at(d, 196)),
        tmt1_count: Some(u32_at(d, 216)),
        tmt2_count: Some(u32_at(d, 220)),
        tmt1_s: Some(u32_at(d, 224)),
        tmt2_s: Some(u32_at(d, 228)),
        ..Default::default()
    })
}

/// WCTEMP and CCTEMP (Kelvin, 0 = not reported) from an Identify Controller payload. None when shorter than 270 bytes.
pub fn parse_identify_thresholds(d: &[u8]) -> Option<(Option<u16>, Option<u16>)> {
    (d.len() >= 270).then(|| (kelvin(u16_at(d, 266)), kelvin(u16_at(d, 268))))
}

/// The data part of a STORAGE_PROTOCOL_DATA_DESCRIPTOR (Windows), bounded by the bytes the IOCTL returned: Version,
/// Size, then STORAGE_PROTOCOL_SPECIFIC_DATA (at byte 8) whose ProtocolDataOffset (+16) is relative to itself and
/// ProtocolDataLength is at +20. Version and Size must be 48 and the offset at least 40 (Microsoft's
/// sample checks the same), and a non-zero echoed ProtocolType (+0), DataType (+4) or RequestValue (+8) must match the
/// request (zero is accepted: whether every driver echoes them is not verified).
pub fn protocol_payload(out: &[u8], returned: usize, data_type: u32, value: u32) -> Option<&[u8]> {
    const DESCRIPTOR: u32 = 48;
    const SPECIFIC: usize = 40;
    let end = returned.min(out.len());
    if end < 8 + SPECIFIC || u32_at(out, 0) != DESCRIPTOR || u32_at(out, 4) != DESCRIPTOR {
        return None;
    }
    let echo_ok = |at: usize, want: u32| matches!(u32_at(out, 8 + at), 0) || u32_at(out, 8 + at) == want;
    if !(echo_ok(0, 3) && echo_ok(4, data_type) && echo_ok(8, value)) {
        return None;
    }
    let off = u32_at(out, 8 + 16) as usize;
    let len = u32_at(out, 8 + 20) as usize;
    if off < SPECIFIC {
        return None;
    }
    let start = 8usize.checked_add(off)?;
    let stop = start.checked_add(len)?;
    (len > 0 && stop <= end).then(|| &out[start..stop])
}

/// The one disk number of a VOLUME_DISK_EXTENTS buffer (count, 4 bytes padding, then 24-byte DISK_EXTENTs whose first
/// field is the disk number). None for zero or several extents: a spanned volume is not guessed.
pub fn single_disk_extent(buf: &[u8], returned: usize) -> Option<u32> {
    let end = returned.min(buf.len());
    if end < 8 + 24 || u32_at(buf, 0) != 1 {
        return None;
    }
    Some(u32_at(buf, 8))
}

/// the link of disk n's own parent devnode from its four PCI properties (speed as the PCIe
/// generation code, width as lanes; 0 = unknown): the label and whether it is below capable (None when either
/// maximum is unknown).
pub fn link_from_pci(cur_gen: u32, cur_width: u32, max_gen: u32, max_width: u32) -> (Option<String>, Option<bool>) {
    if cur_gen == 0 || cur_width == 0 {
        return (None, None);
    }
    let cur = format!("PCIe {cur_gen}.0 ×{cur_width}");
    if max_gen == 0 || max_width == 0 {
        return (Some(cur), None);
    }
    let below = cur_gen < max_gen || cur_width < max_width;
    (Some(if below { format!("{cur} (max {max_gen}.0 ×{max_width})") } else { cur }), Some(below))
}

/// the parent's PCIe link is the drive's own only when the parent is the NVMe controller itself (its
/// driver service names NVMe: stornvme or a vendor NVMe driver). A VMD/RST (iaStorVD, iaStorAC) or AHCI parent is not.
pub fn nvme_parent(service: &str) -> bool {
    service.to_ascii_lowercase().contains("nvme")
}

/// the payload is the length asked for. IOCTL_STORAGE_QUERY_PROPERTY is METHOD_BUFFERED (one system
/// buffer for input and output), so echo fields a driver leaves alone come back holding the request itself: the echo
/// check in `protocol_payload` cannot prove the driver answered this request, so the payload is checked on its own too.
pub fn checked_payload(out: &[u8], returned: usize, data_type: u32, value: u32, len: usize) -> Option<&[u8]> {
    protocol_payload(out, returned, data_type, value).filter(|p| p.len() == len)
}

/// an Identify Controller payload looks like one: a non-zero PCI vendor id (bytes 1:0) and a model
/// number (63:24) of printable ASCII that is not all spaces. A log page returned in its place fails this.
pub fn identify_looks_valid(d: &[u8]) -> bool {
    if d.len() < 270 || u16_at(d, 0) == 0 {
        return false;
    }
    let model = &d[24..64];
    model.iter().all(|b| (0x20..=0x7E).contains(b)) && model.iter().any(|b| *b != b' ')
}

/// a raw target's reading counts only when the gated serial is read both before and after it.
pub fn same_drive(expect: Option<&str>, before: Option<&str>, after: Option<&str>) -> bool {
    let is = |g: Option<&str>, e: &str| g.is_some_and(|g| g.trim().eq_ignore_ascii_case(e.trim()));
    match expect {
        None => true,
        Some(e) => is(before, e) && is(after, e),
    }
}

/// the serial number from a STORAGE_DEVICE_DESCRIPTOR (SerialNumberOffset at byte 24; ASCII up to a NUL or
/// the end of the returned bytes, as the raw-disk gate reads it), trimmed. None when absent, empty or out of bounds.
pub fn descriptor_serial(buf: &[u8], returned: usize) -> Option<String> {
    let end = returned.min(buf.len());
    if end < 28 {
        return None;
    }
    let off = u32_at(buf, 24) as usize;
    if off == 0 || off >= end {
        return None;
    }
    // As the gate reads it (D2): up to a NUL or the end of the returned bytes.
    let stop = buf[off..end].iter().position(|b| *b == 0).map_or(end, |n| off + n);
    let s = String::from_utf8_lossy(&buf[off..stop]).trim().to_string();
    (!s.is_empty()).then_some(s)
}

/// a raw target's snapshot is kept only when the disk at that number still has the serial the run was
/// gated on; otherwise (or when it cannot be read) nothing is kept, so the row reads as unchecked.
pub fn keep_if_same_drive(snap: ThermalSnapshot, expect: Option<&str>, got: Option<&str>) -> ThermalSnapshot {
    match expect {
        None => snap,
        Some(e) if got.is_some_and(|g| g.trim().eq_ignore_ascii_case(e.trim())) => snap,
        Some(_) => ThermalSnapshot::default(),
    }
}

/// runs a drive query on its own thread and gives up after `limit` (DeviceIoControl has no timeout; a hung
/// drive would block the run). A query that comes back late is dropped when it does.
pub fn with_timeout<T: Send + 'static>(limit: std::time::Duration, f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("mapio-drive-query".into())
        .spawn(move || {
            let _ = tx.send(f());
        })
        .ok()?;
    rx.recv_timeout(limit).ok()
}

/// bytes asked for in the serial re-check's StorageDeviceProperty query (the gate's size).
pub const SERIAL_QUERY_BYTES: usize = 4096;

/// once one drive query times out, further queries are skipped (rows read `throttle_unchecked`) until
/// `reset` at the start of the next run, so a hung drive costs one stall and one stuck thread, not one per query.
pub struct QueryGate(std::sync::atomic::AtomicBool);

impl QueryGate {
    pub const fn new() -> Self {
        QueryGate(std::sync::atomic::AtomicBool::new(false))
    }
    pub fn run<T: Send + 'static>(&self, limit: std::time::Duration, f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
        use std::sync::atomic::Ordering;
        if self.0.load(Ordering::Acquire) {
            return None;
        }
        let r = with_timeout(limit, f);
        if r.is_none() {
            self.0.store(true, Ordering::Release);
        }
        r
    }
    pub fn reset(&self) {
        self.0.store(false, std::sync::atomic::Ordering::Release);
    }
}

impl Default for QueryGate {
    fn default() -> Self {
        Self::new()
    }
}

/// The process's gate for drive queries (D1). Linux uses it too (D4): reading hwmon `temp1_input` makes the kernel send
/// the drive a Get Log Page, bounded only by the NVMe admin timeout (about 60 s by default).
#[cfg(any(windows, target_os = "linux"))]
static DRIVE_QUERIES: QueryGate = QueryGate::new();

/// Called at the start of each run: a drive that hung in an earlier run is tried again (once).
pub fn reset_query_gate() {
    // A new run looks the adapters up again.
    #[cfg(windows)]
    crate::drive_query::forget_senders();
    #[cfg(any(windows, target_os = "linux"))]
    DRIVE_QUERIES.reset();
}

/// How long one drive query (a snapshot, a log or temperature read, a serial read) may take before the row goes on
/// without it.
#[cfg(any(windows, target_os = "linux"))]
const QUERY_LIMIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Runs a drive query through the process gate (5 s limit; skipped once a query has hung this run).
#[cfg(any(windows, target_os = "linux"))]
pub fn run_gated<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    DRIVE_QUERIES.run(QUERY_LIMIT, f)
}

/// Linux: the log 02h thermal counters and the Identify Controller thresholds through an admin read (`read(opcode, nsid,
/// cdw10, len)`, the passthrough ioctl; needs root), so a Linux row can be judged as a Windows row is. Get Log Page has
/// RAE set (reading clears no asynchronous event). The log's composite temperature is used when present (the unit
/// WCTEMP is given in); the link fields are kept. A read that fails leaves the snapshot as it was.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn merge_admin_thermal(s: &mut ThermalSnapshot, read: &dyn Fn(u8, u32, u32, usize) -> Result<Vec<u8>, String>) {
    if let Some(log) = read(0x02, 0xFFFF_FFFF, crate::bench::telemetry::get_log_cdw10(0x02, 512, true), 512).ok().as_deref().and_then(parse_smart_thermal) {
        let temp_k = log.temp_k.or(s.temp_k);
        *s = ThermalSnapshot { temp_k, warn_temp_k: s.warn_temp_k, crit_temp_k: s.crit_temp_k, link: s.link.take(), link_below_capable: s.link_below_capable, ..log };
    }
    if let Some((w, c)) = read(0x06, 0, 1, 4096).ok().filter(|d| identify_looks_valid(d)).as_deref().and_then(parse_identify_thresholds) {
        s.warn_temp_k = w;
        s.crit_temp_k = c;
    }
}

/// Linux sysfs link files: current/max speed ("16.0 GT/s PCIe") and width. None when any is missing, unparsable or 0.
pub fn link_below_capable_sysfs(cur_speed: &str, max_speed: &str, cur_width: &str, max_width: &str) -> Option<bool> {
    let gts = |s: &str| s.split_whitespace().next()?.parse::<f64>().ok().filter(|v| *v > 0.0);
    let width = |s: &str| s.trim().parse::<u32>().ok().filter(|v| *v > 0);
    let (cs, ms, cw, mw) = (gts(cur_speed)?, gts(max_speed)?, width(cur_width)?, width(max_width)?);
    Some(cs < ms || cw < mw)
}

/// The flags a test row earns from its start and end snapshots (RC-1 producer):
/// - `throttled`: a log 02h thermal counter grew (WCTT, CCTT, TMT1/TMT2 counts or seconds), or the composite
///   temperature at either end reached WCTEMP (compared in Kelvin as the drive reports both);
/// - `link_downtrained`: the link was at full capability at the start and below it at the end (it dropped during the
///   row); `link_below_capable` (a note): below capable with no drop seen, usually the slot's limit;
/// - `throttle_unchecked`: the row could not be judged. It is "checked" only when WCTT can move, that is both WCTEMP
///   and CCTEMP are reported (NVMe Base 2.1 Fig. 206: WCTT is always 0 when either is 0) and WCTT was read at both
///   ends. The TMT counters count only host-controlled thermal management (0 = not implemented), so they can raise
///   `throttled` but never make a row checked.
///   Limits even when checked: WCTT counts whole minutes at or above WCTEMP, so a throttle shorter than a minute, or one
///   the firmware applies below WCTEMP, leaves it unchanged; temperature is read only at the two ends.
pub fn thermal_flags(start: &ThermalSnapshot, end: &ThermalSnapshot) -> Vec<&'static str> {
    let mut out = Vec::new();
    let pairs: Vec<(u32, u32)> = start.counters().iter().zip(end.counters()).filter_map(|(a, b)| Some(((*a)?, b?))).collect();
    let grew = pairs.iter().any(|(a, b)| b > a);
    let warn = end.warn_temp_k.or(start.warn_temp_k);
    let crit = end.crit_temp_k.or(start.crit_temp_k);
    let hot = warn.is_some_and(|w| [start.temp_k, end.temp_k].iter().flatten().any(|t| *t >= w));
    let checked = warn.is_some() && crit.is_some() && start.wctt_min.is_some() && end.wctt_min.is_some();
    if grew || hot {
        out.push(FLAG_THROTTLED);
    }
    match (start.link_below_capable, end.link_below_capable) {
        (Some(false), Some(true)) => out.push(FLAG_LINK_DOWNTRAINED),
        (a, b) if b.or(a) == Some(true) => out.push(FLAG_LINK_BELOW_CAPABLE),
        _ => {}
    }
    if !checked {
        out.push(FLAG_THROTTLE_UNCHECKED);
    }
    out
}

/// The log 02h part of `later` with the thresholds and link of `full` (the row's snapshot before its warm-up).
pub fn with_static(later: ThermalSnapshot, full: &ThermalSnapshot) -> ThermalSnapshot {
    ThermalSnapshot { warn_temp_k: full.warn_temp_k, crit_temp_k: full.crit_temp_k, link: full.link.clone(), link_below_capable: full.link_below_capable, ..later }
}

/// Log 02h only (temperature and counters; no Identify, no link, no disk enumeration): the cheap read for the start of
/// the measured window after a warm-up. Linux reads the same sysfs files as `snapshot`.
pub fn log_snapshot(path: &std::path::Path) -> ThermalSnapshot {
    #[cfg(windows)]
    {
        let p = path.to_path_buf();
        run_gated(move || win::log_only(&p)).flatten().unwrap_or_default()
    }
    #[cfg(target_os = "linux")]
    {
        let p = path.to_path_buf();
        run_gated(move || linux::snapshot(&p)).flatten().unwrap_or_default()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = path;
        ThermalSnapshot::default()
    }
}

/// `snapshot` / `log_snapshot` for a row: with `expect` (a raw target's gated serial) the reading is kept only when the
/// disk behind `path` still reports that serial.
pub fn row_snapshot(path: &std::path::Path, expect: Option<&str>, full: bool) -> ThermalSnapshot {
    if expect.is_none() {
        return if full { snapshot(path) } else { log_snapshot(path) };
    }
    // D6: the serial before and after the reading, so a hot-plug in between is caught.
    let before = disk_serial(path);
    let s = if full { snapshot(path) } else { log_snapshot(path) };
    let after = disk_serial(path);
    if same_drive(expect, before.as_deref(), after.as_deref()) { s } else { ThermalSnapshot::default() }
}

/// The serial the OS reports for the disk behind `path` (Windows: StorageDeviceProperty; Linux: the NVMe controller's
/// sysfs `serial`). None when it cannot be read.
pub fn disk_serial(path: &std::path::Path) -> Option<String> {
    #[cfg(windows)]
    {
        let p = path.to_path_buf();
        run_gated(move || win::disk_serial(&p)).flatten()
    }
    #[cfg(target_os = "linux")]
    {
        let p = path.to_path_buf();
        run_gated(move || linux::disk_serial(&p)).flatten()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = path;
        None
    }
}

/// Read-only snapshot of the drive that holds `path` (a file, a folder, or a raw `\\.\PhysicalDriveN` / `/dev/...`).
/// Every field the platform cannot read stays None.
pub fn snapshot(path: &std::path::Path) -> ThermalSnapshot {
    #[cfg(windows)]
    {
        let p = path.to_path_buf();
        run_gated(move || win::snapshot(&p)).flatten().unwrap_or_default()
    }
    #[cfg(target_os = "linux")]
    {
        let p = path.to_path_buf();
        run_gated(move || linux::snapshot(&p)).flatten().unwrap_or_default()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = path;
        ThermalSnapshot::default()
    }
}

#[cfg(windows)]
pub(crate) mod win {
    use super::*;
    use std::ffi::c_void;
    use windows::core::HSTRING;
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
    use windows::Win32::System::IO::DeviceIoControl;

    const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
    const IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS: u32 = 0x0056_0000;

    /// Opens with no access rights (query IOCTLs only), so it needs no elevation and cannot read or write the media.
    struct Dev(HANDLE);
    impl Dev {
        fn open(path: &str) -> Option<Dev> {
            unsafe { CreateFileW(&HSTRING::from(path), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None).ok().map(Dev) }
        }
        fn ioctl(&self, code: u32, input: &[u8], out: &mut [u8]) -> Option<usize> {
            let mut ret = 0u32;
            unsafe {
                DeviceIoControl(self.0, code, (!input.is_empty()).then_some(input.as_ptr() as *const c_void), input.len() as u32, Some(out.as_mut_ptr() as *mut c_void), out.len() as u32, Some(&mut ret), None).ok()?;
            }
            Some(ret as usize)
        }
    }
    impl Drop for Dev {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    /// `\\.\PhysicalDriveN` -> N; a path on a volume -> the volume's single disk (spanned volumes: None).
    pub fn disk_number(path: &std::path::Path) -> Option<u32> {
        let s = path.to_string_lossy();
        let lower = s.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix(r"\\.\physicaldrive") {
            return rest.parse().ok();
        }
        let b = s.as_bytes();
        if b.len() < 2 || b[1] != b':' || !b[0].is_ascii_alphabetic() {
            return None;
        }
        let vol = Dev::open(&format!(r"\\.\{}:", b[0] as char))?;
        let mut buf = vec![0u8; 8 + 24 * 4];
        let got = vol.ioctl(IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, &[], &mut buf)?;
        single_disk_extent(&buf, got)
    }

    /// One NVMe protocol-specific query (STORAGE_PROPERTY_QUERY with `property` 49 StorageAdapterProtocolSpecificProperty
    /// or 50 StorageDeviceProtocolSpecificProperty, ProtocolTypeNvme): `data_type` 1 = Identify (`value` = CNS),
    /// 2 = log page (`value` = log ID).
    fn nvme_query(n: u32, dev: &Dev, property: u32, data_type: u32, value: u32, len: usize) -> Option<Vec<u8>> {
        nvme_query_via(&|input, out| query(n, dev, input, out), property, data_type, value, len)
    }

    /// One property query that can reach the drive. A disk behind a USB adapter is asked under the adapter rule.
    fn query(n: u32, dev: &Dev, input: &[u8], out: &mut [u8]) -> Option<usize> {
        crate::drive_query::usb_paced(n, || dev.ioctl(IOCTL_STORAGE_QUERY_PROPERTY, input, out))
    }

    /// The query buffer: the property id, then the protocol data at byte 8 (type 3 NVMe, data type, request value,
    /// sub-value 0, data offset 40, data length `len`), then room for the reply payload.
    fn nvme_query_input(property: u32, data_type: u32, value: u32, len: usize) -> Vec<u8> {
        let spd = 40usize;
        let mut q = vec![0u8; 8 + spd + len];
        q[0..4].copy_from_slice(&property.to_le_bytes());
        let mut w = |at: usize, v: u32| q[8 + at..8 + at + 4].copy_from_slice(&v.to_le_bytes());
        w(0, 3);
        w(4, data_type);
        w(8, value);
        w(12, 0);
        w(16, spd as u32);
        w(20, len as u32);
        // A log page read sets RetainAsynEvent (SubValue4 bit 0), so it clears no asynchronous event.
        if data_type == 2 {
            w(36, 1);
        }
        q
    }

    /// One NVMe query through `io` (the IOCTL on a drive, a fake in tests). None when the IOCTL fails or the reply does
    /// not check out as the payload of this request.
    #[allow(clippy::type_complexity)] // the nested type is the stored shape; an alias would only move it
    fn nvme_query_via(io: &dyn Fn(&[u8], &mut [u8]) -> Option<usize>, property: u32, data_type: u32, value: u32, len: usize) -> Option<Vec<u8>> {
        let q = nvme_query_input(property, data_type, value, len);
        let mut out = vec![0u8; q.len()];
        let got = io(&q, &mut out)?;
        checked_payload(&out, got, data_type, value, len).map(<[u8]>::to_vec)
    }

    /// The composite temperature from a log 02h reply through `io`.
    #[allow(clippy::type_complexity)] // the nested type is the stored shape; an alias would only move it
    fn log02_temp_c(io: &dyn Fn(&[u8], &mut [u8]) -> Option<usize>) -> Option<f64> {
        nvme_query_via(io, 50, 2, 2, 512).as_deref().and_then(parse_smart_thermal)?.temp_c()
    }

    /// The query buffer of a Get Log Page for `lid` with Retain Asynchronous Event set: bit 0 of
    /// STORAGE_PROTOCOL_DATA_SUBVALUE_GET_LOG_PAGE, carried in ProtocolDataRequestSubValue4 (byte 36 of
    /// STORAGE_PROTOCOL_SPECIFIC_DATA; winioctl.h, SDK 10.0.26100), so a per-second read does not clear an asynchronous
    /// event the OS is waiting for.
    fn log_query_input(lid: u8, len: usize) -> Vec<u8> {
        nvme_query_input(50, 2, lid as u32, len)
    }

    /// Get Log Page `lid` through `io`: the payload only when the reply checks out as this request's, `len` bytes long.
    #[allow(clippy::type_complexity)] // the nested type is the stored shape; an alias would only move it
    fn log_page_via(io: &dyn Fn(&[u8], &mut [u8]) -> Option<usize>, lid: u8, len: usize) -> Option<Vec<u8>> {
        let q = log_query_input(lid, len);
        let mut out = vec![0u8; q.len()];
        let got = io(&q, &mut out)?;
        checked_payload(&out, got, 2, lid as u32, len).map(<[u8]>::to_vec)
    }

    /// Get Log Page `lid` (`len` bytes) of `PhysicalDrive<n>`, read-only, on a handle with no access rights.
    pub fn log_page(n: u32, lid: u8, len: usize) -> Result<Vec<u8>, String> {
        if cfg!(test) {
            return Err("tests make no log call to a drive".into());
        }
        let dev = Dev::open(&format!(r"\\.\PhysicalDrive{n}")).ok_or_else(|| format!("PhysicalDrive{n} could not be opened for a query"))?;
        // The OS error of a refused query is kept, so "Incorrect function" (the driver refused the log) reads apart from a
        // device error; a reply that came back but does not check out has none.
        let os_err = std::cell::RefCell::new(None);
        let io = |input: &[u8], out: &mut [u8]| {
            let r = query(n, &dev, input, out);
            if r.is_none() {
                *os_err.borrow_mut() = Some(std::io::Error::last_os_error().to_string());
            }
            r
        };
        log_page_via(&io, lid, len).ok_or_else(|| match os_err.borrow_mut().take() {
            Some(e) => format!("log {lid:02X}h of PhysicalDrive{n} was refused: {e}"),
            None => format!("log {lid:02X}h of PhysicalDrive{n} came back, but not as this log's {len}-byte reply"),
        })
    }

    pub fn log_only(path: &std::path::Path) -> Option<ThermalSnapshot> {
        if cfg!(test) {
            return None;
        }
        let n = disk_number(path)?;
        let dev = Dev::open(&format!(r"\\.\PhysicalDrive{n}"))?;
        nvme_query(n, &dev, 50, 2, 2, 512).as_deref().and_then(parse_smart_thermal)
    }

    /// StorageDeviceProperty (PropertyId 0) serial of the disk behind `path`.
    pub fn disk_serial(path: &std::path::Path) -> Option<String> {
        if cfg!(test) {
            return None;
        }
        let dev = Dev::open(&format!(r"\\.\PhysicalDrive{}", disk_number(path)?))?;
        let q = [0u8; 12];
        let mut out = vec![0u8; SERIAL_QUERY_BYTES];
        let got = dev.ioctl(IOCTL_STORAGE_QUERY_PROPERTY, &q, &mut out)?;
        descriptor_serial(&out, got)
    }

    /// Composite temperature only (one log 02h query; no Identify, no disk enumeration), for the per-pass reading,
    /// given up on after `QUERY_LIMIT`.
    pub fn temp_c(path: &std::path::Path) -> Option<f64> {
        let p = path.to_path_buf();
        super::run_gated(move || temp_c_now(&p)).flatten()
    }

    fn temp_c_now(path: &std::path::Path) -> Option<f64> {
        if cfg!(test) {
            return None; // tests make no temperature or log call to a drive (5d safety limit)
        }
        let n = disk_number(path)?;
        let dev = Dev::open(&format!(r"\\.\PhysicalDrive{n}"))?;
        log02_temp_c(&|input, out| query(n, &dev, input, out))
    }

    pub fn snapshot(path: &std::path::Path) -> Option<ThermalSnapshot> {
        if cfg!(test) {
            return None;
        }
        let n = disk_number(path)?;
        let mut snap = ThermalSnapshot::default();
        let mut nvme = false;
        if let Some(dev) = Dev::open(&format!(r"\\.\PhysicalDrive{n}")) {
            if let Some(s) = nvme_query(n, &dev, 50, 2, 2, 512).as_deref().and_then(parse_smart_thermal) {
                snap = s;
                nvme = true;
            }
            // Identify Controller over the route found for this drive: some drivers answer Windows' query with another page.
            let id = crate::drive_query::read(n, drive_routes::Command::IdentifyController).ok().map(|(_, page)| page);
            if let Some((w, c)) = id.as_deref().filter(|d| identify_looks_valid(d)).and_then(parse_identify_thresholds) {
                snap.warn_temp_k = w;
                snap.crit_temp_k = c;
            }
        }
        // the link of disk n's own parent devnode, read only when that parent is an NVMe controller.
        if nvme {
            if let Some((cs, cw, ms, mw)) = pci_link_of_disk(n) {
                let (label, below) = link_from_pci(cs, cw, ms, mw);
                snap.link = label;
                snap.link_below_capable = below;
            }
        }
        Some(snap)
    }

    /// The PCI link properties (current/max speed code and width) of disk `n`'s parent devnode, when that parent's driver
    /// is an NVMe one. Walks the disk interfaces until the one whose device number is `n` (each opened with no access
    /// rights for IOCTL_STORAGE_GET_DEVICE_NUMBER only); reads properties of that one parent only.
    fn pci_link_of_disk(n: u32) -> Option<(u32, u32, u32, u32)> {
        use windows::Win32::Devices::DeviceAndDriverInstallation::{
            CM_Get_DevNode_PropertyW, CM_Get_Parent, CR_SUCCESS, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, SP_DEVICE_INTERFACE_DATA, SP_DEVINFO_DATA,
            SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
        };
        use windows::Win32::Devices::Properties::{DEVPKEY_Device_Service, DEVPROPKEY, DEVPROPTYPE};
        const PCI_FMTID: windows::core::GUID = windows::core::GUID::from_u128(0x3ab22e31_8264_4b4e_9af5_a8d2d8e33e62);
        const GUID_DEVINTERFACE_DISK: windows::core::GUID = windows::core::GUID::from_u128(0x53f56307_b6bf_11d0_94f2_00a0c91efb8b);
        const IOCTL_STORAGE_GET_DEVICE_NUMBER: u32 = 0x002D_1080;
        let prop = |inst: u32, key: &DEVPROPKEY| -> Option<Vec<u8>> {
            let mut t = DEVPROPTYPE(0);
            let mut len = 0u32;
            let _ = unsafe { CM_Get_DevNode_PropertyW(inst, key, &mut t, None, &mut len, 0) };
            if len == 0 || len > 4096 {
                return None;
            }
            let mut buf = vec![0u8; len as usize];
            (unsafe { CM_Get_DevNode_PropertyW(inst, key, &mut t, Some(buf.as_mut_ptr()), &mut len, 0) } == CR_SUCCESS).then(|| {
                buf.truncate(len as usize);
                buf
            })
        };
        let u32_prop = |inst: u32, pid: u32| prop(inst, &DEVPROPKEY { fmtid: PCI_FMTID, pid }).filter(|b| b.len() >= 4).map(|b| u32_at(&b, 0)).unwrap_or(0);
        let h_dev = unsafe { SetupDiGetClassDevsW(Some(&GUID_DEVINTERFACE_DISK), None, None, DIGCF_PRESENT | DIGCF_DEVICEINTERFACE) }.ok()?;
        let mut found = None;
        let mut idx = 0u32;
        loop {
            let mut if_data = SP_DEVICE_INTERFACE_DATA { cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32, ..Default::default() };
            if unsafe { SetupDiEnumDeviceInterfaces(h_dev, None, &GUID_DEVINTERFACE_DISK, idx, &mut if_data) }.is_err() {
                break;
            }
            idx += 1;
            let mut needed = 0u32;
            let _ = unsafe { SetupDiGetDeviceInterfaceDetailW(h_dev, &if_data, None, 0, Some(&mut needed), None) };
            if !(8..=8192).contains(&needed) {
                continue;
            }
            // D5: a u32 buffer, so the SP_DEVICE_INTERFACE_DETAIL_DATA_W the API writes into is 4-byte aligned.
            let mut detail = vec![0u32; (needed as usize).div_ceil(4)];
            // SP_DEVICE_INTERFACE_DETAIL_DATA_W.cbSize: 8 on 64-bit (DWORD + WCHAR[1], aligned), 6 on 32-bit.
            detail[0] = if cfg!(target_pointer_width = "64") { 8 } else { 6 };
            let mut info = SP_DEVINFO_DATA { cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32, ..Default::default() };
            if unsafe { SetupDiGetDeviceInterfaceDetailW(h_dev, &if_data, Some(detail.as_mut_ptr() as *mut _), needed, None, Some(&mut info)) }.is_err() {
                continue;
            }
            let bytes: Vec<u8> = detail.iter().flat_map(|d| d.to_le_bytes()).take(needed as usize).collect();
            let w: Vec<u16> = bytes[4..].as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
            let Some(dev) = Dev::open(&String::from_utf16_lossy(&w)) else { continue };
            let mut num = [0u8; 12];
            let got = dev.ioctl(IOCTL_STORAGE_GET_DEVICE_NUMBER, &[], &mut num);
            drop(dev);
            if got.is_some_and(|g| g >= 8) && u32_at(&num, 4) == n {
                found = Some(info.DevInst);
                break;
            }
        }
        unsafe {
            let _ = SetupDiDestroyDeviceInfoList(h_dev);
        }
        let mut parent = 0u32;
        if unsafe { CM_Get_Parent(&mut parent, found?, 0) } != CR_SUCCESS || parent == 0 {
            return None;
        }
        let svc_w: Vec<u16> = prop(parent, &DEVPKEY_Device_Service)?.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
        if !nvme_parent(&String::from_utf16_lossy(&svc_w)) {
            return None;
        }
        Some((u32_prop(parent, 9), u32_prop(parent, 10), u32_prop(parent, 7), u32_prop(parent, 8)))
    }

    /// The seam tests: the NVMe query bytes and the reply parsing that `temp_c` runs, fed through a fake IOCTL, so a
    /// wrong input offset, a wrong reply offset or a reply for the wrong request fails here without a drive.
    #[cfg(test)]
    mod seam_tests {
        use super::*;

        const G_LOG02: &str = include_str!("../tests/fixtures/nvme/e18_g_log02.hex");

        fn fixture_log() -> Vec<u8> {
            let h: String = G_LOG02.lines().filter(|l| !l.starts_with('#')).flat_map(|l| l.trim().chars()).collect();
            (0..h.len()).step_by(2).map(|i| u8::from_str_radix(&h[i..i + 2], 16).unwrap()).collect()
        }

        /// The buffer Windows returns for a query: the descriptor (Version and Size 48, the request echoed, offset 40 and
        /// the payload length), then the payload at byte 48.
        fn reply(payload: &[u8], data_type: u32, value: u32, offset: u32) -> Vec<u8> {
            let mut out = vec![0u8; 48 + payload.len()];
            out[0..4].copy_from_slice(&48u32.to_le_bytes());
            out[4..8].copy_from_slice(&48u32.to_le_bytes());
            out[8..12].copy_from_slice(&3u32.to_le_bytes());
            out[12..16].copy_from_slice(&data_type.to_le_bytes());
            out[16..20].copy_from_slice(&value.to_le_bytes());
            out[24..28].copy_from_slice(&offset.to_le_bytes());
            out[28..32].copy_from_slice(&(payload.len() as u32).to_le_bytes());
            out[48..].copy_from_slice(payload);
            out
        }

        #[test]
        fn disk_number_of_a_physical_drive_path_is_its_number() {
            assert_eq!(disk_number(std::path::Path::new(r"\\.\PhysicalDrive3")), Some(3));
            assert_eq!(disk_number(std::path::Path::new(r"\\.\physicaldrive12")), Some(12));
            assert_eq!(disk_number(std::path::Path::new(r"\\.\PhysicalDrivex")), None);
        }

        #[test]
        fn the_log02_query_asks_for_the_nvme_log_at_the_spec_offsets() {
            let q = nvme_query_input(50, 2, 2, 512);
            let u = |at: usize| u32::from_le_bytes([q[at], q[at + 1], q[at + 2], q[at + 3]]);
            assert_eq!(q.len(), 8 + 40 + 512, "the query header, the 40-byte protocol data, the payload");
            assert_eq!(u(0), 50, "StorageDeviceProtocolSpecificProperty");
            assert_eq!(u(8), 3, "ProtocolTypeNvme");
            assert_eq!(u(12), 2, "NVMeDataTypeLogPage");
            assert_eq!(u(16), 2, "log page 02h");
            assert_eq!(u(24), 40, "ProtocolDataOffset: the payload follows the 40-byte specific data");
            assert_eq!(u(28), 512, "ProtocolDataLength");
            assert_eq!(u(44), 1, "SubValue4 bit 0: RetainAsynEvent, the thermal read clears no event");
            assert_eq!(u32::from_le_bytes(nvme_query_input(49, 1, 1, 4096)[44..48].try_into().unwrap()), 0, "Identify carries no log flag");
        }

        #[test]
        fn the_telemetry_log_queries_carry_the_lid_length_and_retain_async_event() {
            for (lid, len) in [(0x00u8, 1024usize), (0x02, 512), (0xC0, 512)] {
                let q = log_query_input(lid, len);
                let u = |at: usize| u32::from_le_bytes([q[at], q[at + 1], q[at + 2], q[at + 3]]);
                assert_eq!(q.len(), 8 + 40 + len);
                assert_eq!((u(0), u(8), u(12)), (50, 3, 2), "device property, NVMe, log page");
                assert_eq!(u(16), lid as u32, "ProtocolDataRequestValue is the log id");
                assert_eq!((u(24), u(28)), (40, len as u32), "data offset and length");
                assert_eq!(u(40), 0, "SubValue3 (log specific identifier) stays 0");
                assert_eq!(u(44), 1, "SubValue4 bit 0: RetainAsynEvent");
            }
        }

        #[test]
        fn a_telemetry_log_reply_is_taken_only_when_it_answers_that_log() {
            let page: Vec<u8> = (0..1024u32).map(|i| i as u8).collect();
            let answer = |dt: u32, v: u32, n: usize| {
                let page = page.clone();
                move |_: &[u8], out: &mut [u8]| {
                    let r = reply(&page[..n], dt, v, 40);
                    out[..r.len()].copy_from_slice(&r);
                    Some(r.len())
                }
            };
            assert_eq!(log_page_via(&answer(2, 0, 1024), 0x00, 1024).as_deref(), Some(&page[..]));
            assert_eq!(log_page_via(&answer(2, 2, 512), 0xC0, 512), None, "asked for C0h, the reply says 02h");
            assert_eq!(log_page_via(&answer(2, 0xC0, 256), 0xC0, 512), None, "a short payload");
            assert!(log_page(0, 0x02, 512).is_err(), "tests make no live log call");
        }

        #[test]
        fn a_log02_reply_through_the_ioctl_gives_the_composite_temperature() {
            let log = fixture_log();
            let io = |input: &[u8], out: &mut [u8]| {
                assert_eq!(input.len(), out.len());
                let r = reply(&log, 2, 2, 40);
                out[..r.len()].copy_from_slice(&r);
                Some(r.len())
            };
            let c = log02_temp_c(&io).expect("the fixture reply reads");
            assert!((c - 27.85).abs() < 1e-9, "301 K is 27.85 C, got {c}");
        }

        #[test]
        fn a_reply_to_another_request_or_a_failed_ioctl_is_no_reading() {
            let log = fixture_log();
            let failed = |_: &[u8], _: &mut [u8]| None;
            assert_eq!(log02_temp_c(&failed), None, "the IOCTL failed");
            let identify_reply = |_: &[u8], out: &mut [u8]| {
                let r = reply(&log, 1, 1, 40);
                out[..r.len()].copy_from_slice(&r);
                Some(r.len())
            };
            assert_eq!(log02_temp_c(&identify_reply), None, "asked for log 02h, the reply is Identify");
            let short = |_: &[u8], out: &mut [u8]| {
                let r = reply(&log, 2, 2, 40);
                out[..r.len()].copy_from_slice(&r);
                Some(r.len() - 1)
            };
            assert_eq!(log02_temp_c(&short), None, "the driver returned one byte less than the payload");
            let inside_specific = |_: &[u8], out: &mut [u8]| {
                let r = reply(&log, 2, 2, 39);
                out[..r.len()].copy_from_slice(&r);
                Some(r.len())
            };
            assert_eq!(log02_temp_c(&inside_specific), None, "the payload would sit inside the specific data");
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use std::path::Path;

    pub fn disk_serial(path: &Path) -> Option<String> {
        let dev = crate::drive_temp::device_number(&std::fs::metadata(path).ok()?);
        // SAFETY: major/minor are pure arithmetic on the device number.
        let (major, minor) = (libc::major(dev), libc::minor(dev));
        let s = std::fs::read_to_string(crate::drive_temp::controller_dir(Path::new("/sys"), major, minor)?.join("serial")).ok()?;
        let s = s.trim().to_string();
        (!s.is_empty()).then_some(s)
    }

    pub fn snapshot(path: &Path) -> Option<ThermalSnapshot> {
        let dev = crate::drive_temp::device_number(&std::fs::metadata(path).ok()?);
        // SAFETY: major/minor are pure arithmetic on the device number.
        let (major, minor) = (libc::major(dev), libc::minor(dev));
        let mut s = snapshot_for_block_dev(Path::new("/sys"), major, minor);
        // The thermal counters and thresholds: log 02h and Identify through the admin passthrough. Without root the
        // device does not open and the row stays `throttle_unchecked`.
        if let Some(ctrl) = crate::drive_temp::controller_dir(Path::new("/sys"), major, minor).and_then(|d| d.file_name().map(|n| n.to_string_lossy().into_owned())) {
            merge_admin_thermal(&mut s, &|op, nsid, cdw10, len| crate::bench::profile_guard::nvme_admin_read(&ctrl, op, nsid, cdw10, 0, len));
        }
        Some(s)
    }

    /// Temperature from hwmon and the PCIe link from the controller's `device/` files (sysfs only; `snapshot` adds the
    /// log 02h counters and thresholds through the admin passthrough).
    #[allow(clippy::field_reassign_with_default)] // set field by field after Default; the thermal fields are filled from several reads
    pub fn snapshot_for_block_dev(sys_root: &Path, major: u32, minor: u32) -> ThermalSnapshot {
        let mut s = ThermalSnapshot::default();
        s.temp_k = crate::drive_temp::temp_for_block_dev(sys_root, major, minor).map(|c| (c + 273.15).round() as u16);
        if let Some(ctrl) = crate::drive_temp::controller_dir(sys_root, major, minor) {
            let rd = |f: &str| std::fs::read_to_string(ctrl.join("device").join(f)).ok();
            if let (Some(cs), Some(ms), Some(cw), Some(mw)) = (rd("current_link_speed"), rd("max_link_speed"), rd("current_link_width"), rd("max_link_width")) {
                s.link_below_capable = link_below_capable_sysfs(&cs, &ms, &cw, &mw);
                s.link = Some(format!("{} x{}", cs.trim(), cw.trim()));
            }
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 512-byte NVMe SMART/Health log fixture with synthetic temperatures, counters and thresholds.
    fn g_log(temp_c: u16, wctt: u32, cctt: u32, tmt: [u32; 4]) -> Vec<u8> {
        let mut d = vec![0u8; 512];
        d[1..3].copy_from_slice(&(temp_c + 273).to_le_bytes());
        d[3] = 100;
        d[4] = 5;
        d[5] = 1;
        d[192..196].copy_from_slice(&wctt.to_le_bytes());
        d[196..200].copy_from_slice(&cctt.to_le_bytes());
        for (i, v) in tmt.iter().enumerate() {
            d[216 + 4 * i..220 + 4 * i].copy_from_slice(&v.to_le_bytes());
        }
        d
    }
    /// Synthetic Identify Controller thresholds: warning 70 C and critical 110 C (343 K, 383 K).
    fn g_identify(warn_k: u16, crit_k: u16) -> Vec<u8> {
        let mut d = vec![0u8; 4096];
        d[266..268].copy_from_slice(&warn_k.to_le_bytes());
        d[268..270].copy_from_slice(&crit_k.to_le_bytes());
        d
    }

    #[test]
    fn log02_thermal_fields_at_spec_offsets() {
        let t = parse_smart_thermal(&g_log(27, 10, 0, [1, 2, 30, 40])).unwrap();
        assert_eq!((t.temp_k, t.wctt_min, t.cctt_min, t.critical_warning), (Some(300), Some(10), Some(0), Some(0)));
        assert_eq!((t.tmt1_count, t.tmt2_count, t.tmt1_s, t.tmt2_s), (Some(1), Some(2), Some(30), Some(40)));
        assert!((t.temp_c().unwrap() - 26.85).abs() < 1e-9);
        let mut zero = g_log(27, 0, 0, [0; 4]);
        zero[1] = 0;
        zero[2] = 0;
        assert_eq!(parse_smart_thermal(&zero).unwrap().temp_k, None, "0 K is no reading, never -273 C");
        assert_eq!(parse_smart_thermal(&g_log(27, 0, 0, [0; 4])[..231]), None, "truncated");
        assert!(parse_smart_thermal(&[]).is_none());
        assert!(parse_smart_thermal(&vec![0xFF; 4096]).is_some(), "oversized is read from its first 232 bytes");
        // an implausible composite temperature (FFFFh, or above 150 C / below -40 C) is no reading.
        assert_eq!(parse_smart_thermal(&vec![0xFF; 512]).unwrap().temp_k, None);
        assert_eq!(parse_smart_thermal(&g_log(151, 0, 0, [0; 4])).unwrap().temp_k, None);
        assert_eq!(parse_smart_thermal(&g_log(150, 0, 0, [0; 4])).unwrap().temp_k, Some(423));
    }

    /// Linux admin read: the log 02h counters and the Identify thresholds fill the snapshot, the link is kept, the log is
    /// asked for with RAE set; a reader that fails changes nothing.
    #[test]
    fn the_admin_thermal_read_fills_counters_and_thresholds_with_rae_set() {
        let ident = hex_fixture(G_IDENTIFY);
        let read = |op: u8, nsid: u32, cdw10: u32, len: usize| -> Result<Vec<u8>, String> {
            match op {
                0x02 => {
                    assert_eq!((nsid, cdw10 & 0xFF, (cdw10 >> 15) & 1, len), (0xFFFF_FFFF, 0x02, 1, 512), "log 02h, controller-wide, RAE set");
                    Ok(g_log(30, 10, 0, [0; 4]))
                }
                0x06 => Ok(ident.clone()),
                _ => Err("unexpected".into()),
            }
        };
        let mut s = ThermalSnapshot { temp_k: Some(318), link: Some("16.0 GT/s PCIe x4".into()), link_below_capable: Some(false), ..Default::default() };
        merge_admin_thermal(&mut s, &read);
        assert_eq!((s.temp_k, s.wctt_min, s.cctt_min), (Some(303), Some(10), Some(0)));
        assert_eq!((s.link.as_deref(), s.link_below_capable), (Some("16.0 GT/s PCIe x4"), Some(false)));
        let (w, c) = parse_identify_thresholds(&ident).unwrap();
        assert_eq!((s.warn_temp_k, s.crit_temp_k), (w, c));
        if w.is_some() && c.is_some() {
            assert!(!thermal_flags(&s, &s).contains(&FLAG_THROTTLE_UNCHECKED), "both thresholds and WCTT read: the row is checked");
        }
        let before = ThermalSnapshot { temp_k: Some(318), ..Default::default() };
        let mut same = before.clone();
        merge_admin_thermal(&mut same, &|_, _, _, _| Err("no root".into()));
        assert_eq!(same, before, "a failed read leaves the snapshot as it was");
    }

    #[test]
    fn identify_thresholds_in_kelvin_and_zero_is_none() {
        assert_eq!(parse_identify_thresholds(&g_identify(343, 383)), Some((Some(343), Some(383))));
        assert_eq!(parse_identify_thresholds(&g_identify(0, 0)), Some((None, None)));
        assert_eq!(parse_identify_thresholds(&g_identify(343, 383)[..269]), None);
    }

    /// A STORAGE_PROTOCOL_DATA_DESCRIPTOR as Windows returns it: Version = Size = 48, then the request echoed
    /// (ProtocolType 3 NVMe, DataType, RequestValue), offset and length, then the payload.
    fn descriptor_for(payload: &[u8], dtype: u32, value: u32, off: u32, len: u32) -> Vec<u8> {
        let mut out = vec![0u8; 8 + 40 + payload.len()];
        out[0..4].copy_from_slice(&48u32.to_le_bytes());
        out[4..8].copy_from_slice(&48u32.to_le_bytes());
        out[8..12].copy_from_slice(&3u32.to_le_bytes());
        out[12..16].copy_from_slice(&dtype.to_le_bytes());
        out[16..20].copy_from_slice(&value.to_le_bytes());
        out[8 + 16..8 + 20].copy_from_slice(&off.to_le_bytes());
        out[8 + 20..8 + 24].copy_from_slice(&len.to_le_bytes());
        out[48..48 + payload.len()].copy_from_slice(payload);
        out
    }
    fn descriptor(payload: &[u8], off: u32, len: u32) -> Vec<u8> {
        descriptor_for(payload, 2, 2, off, len)
    }

    /// Hex fixture from `tests/fixtures/nvme` (lines starting with '#' are notes).
    fn hex_fixture(text: &str) -> Vec<u8> {
        let h: String = text.lines().filter(|l| !l.starts_with('#')).flat_map(|l| l.trim().chars()).collect();
        (0..h.len()).step_by(2).map(|i| u8::from_str_radix(&h[i..i + 2], 16).unwrap()).collect()
    }
    const G_LOG02: &str = include_str!("../tests/fixtures/nvme/e18_g_log02.hex");
    const G_IDENTIFY: &str = include_str!("../tests/fixtures/nvme/e18_g_identify_ctrl.hex");

    /// Synthetic NVMe log and Identify Controller fixtures decode at the expected specification offsets.
    /// They contain no hardware-captured identity or health values and no test queries a drive.
    #[test]
    fn nvme_fixtures_decode_at_spec_offsets() {
        let log = hex_fixture(G_LOG02);
        let id = hex_fixture(G_IDENTIFY);
        assert_eq!((log.len(), id.len()), (512, 4096));
        let t = parse_smart_thermal(&log).unwrap();
        assert_eq!((t.temp_k, t.critical_warning, t.wctt_min, t.cctt_min), (Some(301), Some(0), Some(10), Some(0)));
        assert_eq!((t.tmt1_count, t.tmt2_count, t.tmt1_s, t.tmt2_s), (Some(2), Some(1), Some(600), Some(10)));
        assert_eq!(parse_identify_thresholds(&id), Some((Some(343), Some(383))));
        assert_eq!(&id[4..24], &[b' '; 20], "synthetic fixture serial is blank");
        // Wrapped as Windows returns them (560 and 4144 bytes), both come back out of the descriptor whole.
        let out = descriptor_for(&log, 2, 2, 40, 512);
        assert_eq!((out.len(), protocol_payload(&out, out.len(), 2, 2)), (560, Some(&log[..])));
        let out = descriptor_for(&id, 1, 1, 40, 4096);
        assert_eq!((out.len(), protocol_payload(&out, out.len(), 1, 1).map(<[u8]>::len)), (4144, Some(4096)));
    }

    /// the descriptor's Version and Size are 48, the payload starts after the 40-byte specific data, and
    /// a non-zero echoed ProtocolType / DataType / RequestValue must match the request. Zero echo fields are accepted
    /// (whether every driver echoes them is not verified; the committed fixtures hold payloads only).
    #[test]
    fn protocol_payload_checks_version_size_offset_and_echo() {
        let p = vec![7u8; 512];
        let good = descriptor(&p, 40, 512);
        assert!(protocol_payload(&good, good.len(), 2, 2).is_some());
        let mut v = good.clone();
        v[0] = 0;
        assert_eq!(protocol_payload(&v, v.len(), 2, 2), None, "Version != 48");
        let mut v = good.clone();
        v[4] = 40;
        assert_eq!(protocol_payload(&v, v.len(), 2, 2), None, "Size != 48");
        let short = descriptor(&p, 39, 512);
        assert_eq!(protocol_payload(&short, short.len(), 2, 2), None, "payload inside the specific data");
        let mut v = good.clone();
        v[8] = 1;
        assert_eq!(protocol_payload(&v, v.len(), 2, 2), None, "ProtocolType echoed as ATA");
        assert_eq!(protocol_payload(&good, good.len(), 1, 2), None, "asked for Identify, got a log page");
        assert_eq!(protocol_payload(&good, good.len(), 2, 3), None, "asked for log 03h, got 02h");
        let mut z = good.clone();
        z[8..20].fill(0);
        assert!(protocol_payload(&z, z.len(), 2, 2).is_some(), "a driver that leaves the echo fields zero");
    }

    #[test]
    fn link_from_pci_properties_and_nvme_parent() {
        assert_eq!(link_from_pci(4, 4, 4, 4), (Some("PCIe 4.0 ×4".into()), Some(false)), "valid current link values");
        assert_eq!(link_from_pci(3, 4, 4, 4), (Some("PCIe 3.0 ×4 (max 4.0 ×4)".into()), Some(true)));
        assert_eq!(link_from_pci(4, 2, 4, 4), (Some("PCIe 4.0 ×2 (max 4.0 ×4)".into()), Some(true)));
        assert_eq!(link_from_pci(4, 4, 0, 0), (Some("PCIe 4.0 ×4".into()), None), "maximum unknown");
        assert_eq!(link_from_pci(0, 4, 4, 4), (None, None), "current unknown");
        assert!(nvme_parent("stornvme") && nvme_parent("StorNVMe") && nvme_parent("secnvme"));
        assert!(!nvme_parent("iaStorVD") && !nvme_parent("iaStorAC") && !nvme_parent("storahci") && !nvme_parent(""));
    }

    #[test]
    fn serial_recheck_for_a_raw_target() {
        let mut b = vec![0u8; 64];
        b[24..28].copy_from_slice(&40u32.to_le_bytes());
        b[40..40 + 21].copy_from_slice(b"FIXTURE-SERIAL-00001\0");
        assert_eq!(descriptor_serial(&b, b.len()).as_deref(), Some("FIXTURE-SERIAL-00001"));
        assert_eq!(descriptor_serial(&b, 50).as_deref(), Some("FIXTURE-SE"), "cut at the returned bytes, as the gate reads it (it then fails the compare)");
        b[24..28].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(descriptor_serial(&b, b.len()), None, "no serial");
        b[24..28].copy_from_slice(&9999u32.to_le_bytes());
        assert_eq!(descriptor_serial(&b, b.len()), None, "offset out of bounds");
        let s = ThermalSnapshot { temp_k: Some(301), ..Default::default() };
        assert_eq!(keep_if_same_drive(s.clone(), Some("A1"), Some(" A1 ")), s);
        assert_eq!(keep_if_same_drive(s.clone(), Some("A1"), Some("B2")), ThermalSnapshot::default(), "another drive at that number");
        assert_eq!(keep_if_same_drive(s.clone(), Some("A1"), None), ThermalSnapshot::default(), "serial unreadable");
        assert_eq!(keep_if_same_drive(s.clone(), None, None), s, "a file target is found through its volume");
    }

    /// the re-check reads the serial the way the gate does (stop at a NUL or at the end of the returned
    /// bytes), from a buffer as large as the gate's (4096).
    #[test]
    fn serial_far_in_the_descriptor_without_a_nul() {
        let mut b = vec![0u8; 1120];
        b[24..28].copy_from_slice(&1100u32.to_le_bytes());
        b[1100..1120].copy_from_slice(b"FIXTURE-SERIAL-00001");
        assert_eq!(descriptor_serial(&b, b.len()).as_deref(), Some("FIXTURE-SERIAL-00001"));
        const _: () = assert!(SERIAL_QUERY_BYTES >= 4096);
    }

    /// after one query times out, the gate gives up on drive queries at once (no new thread, no new
    /// 5 s stall) until it is reset at the start of the next run.
    #[test]
    fn a_hung_drive_is_not_queried_again() {
        let gate = QueryGate::new();
        let started = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (_keep, rx) = std::sync::mpsc::channel::<()>();
        let rx = std::sync::Arc::new(std::sync::Mutex::new(rx));
        let blocking = |n: std::sync::Arc<std::sync::atomic::AtomicUsize>, rx: std::sync::Arc<std::sync::Mutex<std::sync::mpsc::Receiver<()>>>| {
            move || {
                n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let _ = rx.lock().map(|r| r.recv_timeout(std::time::Duration::from_secs(2)));
                7
            }
        };
        let limit = std::time::Duration::from_millis(50);
        assert_eq!(gate.run(limit, blocking(started.clone(), rx.clone())), None);
        let t = std::time::Instant::now();
        assert_eq!(gate.run(limit, blocking(started.clone(), rx.clone())), None);
        assert!(t.elapsed() < std::time::Duration::from_millis(20), "the second call waited {:?}", t.elapsed());
        // On a busy PC the first thread may start only after its limit has passed.
        let wait = std::time::Instant::now();
        while started.load(std::sync::atomic::Ordering::SeqCst) == 0 && wait.elapsed() < std::time::Duration::from_secs(10) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert_eq!(started.load(std::sync::atomic::Ordering::SeqCst), 1, "no second thread");
        gate.reset();
        assert_eq!(gate.run(std::time::Duration::from_secs(5), || 9), Some(9), "a new run queries again");
    }

    /// checks that do not rely on the echo (METHOD_BUFFERED leaves the request in fields the driver does
    /// not write): exact payload length, and an Identify payload that looks like Identify.
    #[test]
    fn payloads_are_checked_without_the_echo() {
        let log = hex_fixture(G_LOG02);
        let id = hex_fixture(G_IDENTIFY);
        assert!(identify_looks_valid(&id), "synthetic Identify fixture");
        assert!(!identify_looks_valid(&log), "a log page returned for an Identify request");
        assert!(!identify_looks_valid(&vec![0u8; 4096]), "all zeros");
        let mut blank = id.clone();
        blank[24..64].fill(b' ');
        assert!(!identify_looks_valid(&blank), "no model number");
        assert!(!identify_looks_valid(&id[..40]), "truncated");
        let out = descriptor_for(&log, 2, 2, 40, 512);
        assert_eq!(checked_payload(&out, out.len(), 2, 2, 512).map(<[u8]>::len), Some(512));
        let short = descriptor_for(&log[..256], 2, 2, 40, 256);
        assert_eq!(checked_payload(&short, short.len(), 2, 2, 512), None, "a 256-byte answer to a 512-byte request");
    }

    /// the serial is read before and after the reading; a change in between (a hot-plug) drops it.
    #[test]
    fn serial_before_and_after_the_reading() {
        assert!(same_drive(Some("A1"), Some("A1"), Some(" a1 ")));
        assert!(!same_drive(Some("A1"), Some("A1"), Some("B2")), "another drive by the end");
        assert!(!same_drive(Some("A1"), Some("B2"), Some("A1")), "another drive at the start");
        assert!(!same_drive(Some("A1"), None, Some("A1")), "unreadable before");
        assert!(!same_drive(Some("A1"), Some("A1"), None), "unreadable after");
        assert!(same_drive(None, None, None), "a file target is found through its volume");
    }

    #[test]
    fn a_hung_query_is_given_up_on() {
        assert_eq!(with_timeout(std::time::Duration::from_secs(5), || 7), Some(7));
        let t = std::time::Instant::now();
        let r = with_timeout(std::time::Duration::from_millis(50), || {
            std::thread::sleep(std::time::Duration::from_millis(400));
            7
        });
        assert_eq!(r, None);
        assert!(t.elapsed() < std::time::Duration::from_millis(300), "returned after {:?}", t.elapsed());
    }

    #[test]
    fn protocol_payload_is_bounded_by_the_returned_bytes() {
        let p = vec![7u8; 512];
        let out = descriptor(&p, 40, 512);
        assert_eq!(protocol_payload(&out, out.len(), 2, 2).map(<[u8]>::len), Some(512));
        assert_eq!(protocol_payload(&out, out.len() - 1, 2, 2), None, "the driver returned fewer bytes than the descriptor claims");
        assert_eq!(protocol_payload(&descriptor(&p, 40, 0), out.len(), 2, 2), None, "empty");
        assert_eq!(protocol_payload(&descriptor(&p, u32::MAX, 512), out.len(), 2, 2), None, "hostile offset");
        assert_eq!(protocol_payload(&descriptor(&p, 40, u32::MAX), out.len(), 2, 2), None, "hostile length");
        assert_eq!(protocol_payload(&out[..20], 20, 2, 2), None, "truncated header");
    }

    #[test]
    fn disk_extents_need_exactly_one() {
        let mk = |n: u32, disks: &[u32]| {
            let mut b = vec![0u8; 8 + 24 * disks.len().max(1)];
            b[0..4].copy_from_slice(&n.to_le_bytes());
            for (i, d) in disks.iter().enumerate() {
                b[8 + 24 * i..12 + 24 * i].copy_from_slice(&d.to_le_bytes());
            }
            b
        };
        let one = mk(1, &[3]);
        assert_eq!(single_disk_extent(&one, one.len()), Some(3));
        let two = mk(2, &[3, 4]);
        assert_eq!(single_disk_extent(&two, two.len()), None, "spanned volume");
        assert_eq!(single_disk_extent(&mk(0, &[]), 32), None);
        assert_eq!(single_disk_extent(&one, 12), None, "short return");
    }

    #[test]
    fn link_sysfs() {
        assert_eq!(link_below_capable_sysfs("16.0 GT/s PCIe\n", "16.0 GT/s PCIe", "4", "4"), Some(false));
        assert_eq!(link_below_capable_sysfs("8.0 GT/s PCIe", "16.0 GT/s PCIe", "4", "4"), Some(true));
        assert_eq!(link_below_capable_sysfs("16.0 GT/s PCIe", "16.0 GT/s PCIe", "2\n", "4"), Some(true));
        assert_eq!(link_below_capable_sysfs("Unknown", "16.0 GT/s PCIe", "4", "4"), None);
        assert_eq!(link_below_capable_sysfs("16.0 GT/s PCIe", "16.0 GT/s PCIe", "0", "4"), None, "0 is unknown, never downtrained");
    }

    fn snap(temp_c: u16, wctt: u32, tmt: [u32; 4]) -> ThermalSnapshot {
        let mut s = parse_smart_thermal(&g_log(temp_c, wctt, 0, tmt)).unwrap();
        let (w, c) = parse_identify_thresholds(&g_identify(343, 383)).unwrap();
        s.warn_temp_k = w;
        s.crit_temp_k = c;
        s
    }

    #[test]
    fn throttle_and_link_flags() {
        let cool = snap(40, 10, [0; 4]);
        assert!(thermal_flags(&cool, &snap(55, 10, [0; 4])).is_empty(), "warm but no counter moved and under WCTEMP");
        assert_eq!(thermal_flags(&cool, &snap(55, 11, [0; 4])), vec!["throttled"], "WCTT grew a minute");
        assert_eq!(thermal_flags(&cool, &snap(55, 10, [1, 0, 0, 0])), vec!["throttled"], "a TMT1 transition");
        assert_eq!(thermal_flags(&cool, &snap(55, 10, [0, 0, 0, 3])), vec!["throttled"], "TMT2 seconds");
        assert_eq!(thermal_flags(&cool, &snap(70, 10, [0; 4])), vec!["throttled"], "343 K = WCTEMP reached, compared in Kelvin");
        assert!(thermal_flags(&cool, &snap(69, 10, [0; 4])).is_empty());
        assert!(thermal_flags(&snap(55, 12, [0; 4]), &snap(55, 10, [0; 4])).is_empty(), "a counter going down (reset) is not a throttle");
        // No counters on either side: unchecked, never clean. Temperature alone at WCTEMP still throttles.
        let none = ThermalSnapshot::default();
        assert_eq!(thermal_flags(&none, &none), vec!["throttle_unchecked"]);
        let hot = ThermalSnapshot { temp_k: Some(350), warn_temp_k: Some(343), ..Default::default() };
        assert_eq!(thermal_flags(&none, &hot), vec!["throttled", "throttle_unchecked"]);
        // counters that cannot move do not make a row "checked". WCTT counts only with both thresholds
        // reported (Fig. 206: WCTT is always 0 when WCTEMP or CCTEMP is 0); TMT counters (HCTM only, 0 = not
        // implemented) can raise `throttled` but never make the row checked.
        let blind = |temp_k: u16, warn: Option<u16>, crit: Option<u16>| ThermalSnapshot { temp_k: Some(temp_k), warn_temp_k: warn, crit_temp_k: crit, ..snap(40, 0, [0; 4]) };
        assert_eq!(thermal_flags(&blind(300, None, None), &blind(380, None, None)), vec!["throttle_unchecked"], "no thresholds: nothing can be judged");
        assert_eq!(thermal_flags(&blind(300, Some(343), None), &blind(300, Some(343), None)), vec!["throttle_unchecked"], "no CCTEMP: WCTT stays 0");
        assert_eq!(thermal_flags(&blind(300, Some(343), None), &blind(380, Some(343), None)), vec!["throttled", "throttle_unchecked"]);
        let tmt_only = ThermalSnapshot { tmt1_count: Some(1), ..blind(300, None, None) };
        assert_eq!(thermal_flags(&blind(300, None, None), &tmt_only), vec!["throttled", "throttle_unchecked"], "a TMT transition still throttles");
        // a link below capable at both ends is the slot's limit (a note); only a drop during the row is
        // `link_downtrained`. An unknown start cannot show a drop.
        let down = ThermalSnapshot { link_below_capable: Some(true), ..cool.clone() };
        let up = ThermalSnapshot { link_below_capable: Some(false), ..cool.clone() };
        assert_eq!(thermal_flags(&up, &down), vec!["link_downtrained"], "full speed at the start, below at the end");
        assert_eq!(thermal_flags(&down, &down), vec!["link_below_capable"], "static: Gen4 drive in a Gen3 slot");
        assert_eq!(thermal_flags(&cool, &down), vec!["link_below_capable"], "start unknown");
        assert_eq!(thermal_flags(&down, &cool), vec!["link_below_capable"], "end unknown: the start reading");
        assert!(thermal_flags(&down, &up).is_empty(), "an idle-time low link that is back at full speed after the load");
    }

    /// Advisor round: the start of the measured window after a warm-up reads only log 02h (no Identify, no disk
    /// enumeration, so the zero-gap warm-up layout keeps its gap); thresholds and link come from the row's full
    /// snapshot taken before the warm-up.
    #[test]
    fn measured_start_merges_counters_with_the_row_thresholds_and_link() {
        let full = ThermalSnapshot { link: Some("PCIe 4.0 ×4".into()), link_below_capable: Some(false), ..snap(40, 10, [0; 4]) };
        let counters = parse_smart_thermal(&g_log(55, 11, 0, [0; 4])).unwrap();
        let m = with_static(counters, &full);
        assert_eq!((m.temp_k, m.wctt_min), (Some(328), Some(11)), "counters and temperature from the later read");
        assert_eq!((m.warn_temp_k, m.crit_temp_k, m.link_below_capable), (Some(343), Some(383), Some(false)), "thresholds and link from the row");
        assert_eq!(with_static(ThermalSnapshot::default(), &full).wctt_min, None, "an unanswered log read stays unknown");
    }

    #[test]
    fn snapshots_round_trip_and_empty_saves_nothing() {
        let s = snap(55, 10, [1, 2, 3, 4]);
        let v = serde_json::to_value(&s).unwrap();
        assert_eq!(v["wctt_min"], 10);
        assert_eq!(serde_json::from_value::<ThermalSnapshot>(v).unwrap(), s);
        assert_eq!(serde_json::to_string(&ThermalSnapshot::default()).unwrap(), "{}");
    }

    /// Linux: temperature from hwmon and the link from the controller's sysfs files, on a fixture tree.
    #[cfg(target_os = "linux")]
    #[test]
    fn linux_snapshot_reads_hwmon_and_link_files() {
        use std::os::unix::fs::symlink;
        let root = crate::bench::test_root().join(format!("mapio-thermal-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let part = root.join("devices/pci0000:00/0000:02:00.0/nvme/nvme1/nvme1n1/nvme1n1p2");
        std::fs::create_dir_all(&part).unwrap();
        std::fs::create_dir_all(root.join("dev/block")).unwrap();
        symlink(&part, root.join("dev/block/259:3")).unwrap();
        let ctrl = root.join("class/nvme/nvme1");
        std::fs::create_dir_all(ctrl.join("hwmon4")).unwrap();
        std::fs::write(ctrl.join("hwmon4/temp1_input"), "45000\n").unwrap();
        std::fs::create_dir_all(ctrl.join("device")).unwrap();
        for (f, v) in [("current_link_speed", "8.0 GT/s PCIe\n"), ("max_link_speed", "16.0 GT/s PCIe\n"), ("current_link_width", "4\n"), ("max_link_width", "4\n")] {
            std::fs::write(ctrl.join("device").join(f), v).unwrap();
        }
        let s = linux::snapshot_for_block_dev(&root, 259, 3);
        assert_eq!((s.temp_k, s.link_below_capable, s.link.as_deref()), (Some(318), Some(true), Some("8.0 GT/s PCIe x4")));
        assert_eq!(s.wctt_min, None, "no log 02h on Linux without root");
        assert_eq!(thermal_flags(&s, &s), vec!["link_below_capable", "throttle_unchecked"]);
        let _ = std::fs::remove_dir_all(&root);
    }
}

/// Property-based checks (proptest) for the thermal and identify parsers that read outside bytes.
#[cfg(test)]
mod fuzz_props {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1000))]

        #[test]
        fn identify_thresholds_are_some_exactly_from_270_bytes(d in proptest::collection::vec(any::<u8>(), 0..4096)) {
            let r = parse_identify_thresholds(&d);
            prop_assert_eq!(r.is_some(), d.len() >= 270);
        }

        #[test]
        fn log02_smart_thermal_is_some_exactly_from_232_bytes_and_temps_are_plausible(d in proptest::collection::vec(any::<u8>(), 0..4096)) {
            let r = parse_smart_thermal(&d);
            prop_assert_eq!(r.is_some(), d.len() >= 232);
            if let Some(s) = r {
                if let Some(k) = s.temp_k {
                    prop_assert!((233..=423).contains(&k));
                }
            }
        }

        #[test]
        fn protocol_payload_never_reads_past_the_returned_bytes(
            out in proptest::collection::vec(any::<u8>(), 0..256),
            returned in 0usize..512,
            data_type in any::<u32>(),
            value in any::<u32>(),
        ) {
            if let Some(p) = protocol_payload(&out, returned, data_type, value) {
                prop_assert!(!p.is_empty());
                prop_assert!(p.len() <= returned.min(out.len()));
            }
        }

        #[test]
        fn protocol_payload_accepts_a_well_formed_descriptor(
            payload in proptest::collection::vec(any::<u8>(), 1..200),
            data_type in any::<u32>(),
            value in 1u32..,
        ) {
            // Descriptor 48 bytes, echo fields equal to the request, payload at offset 40 (relative to the specific data).
            let mut out = vec![0u8; 48 + payload.len()];
            out[0..4].copy_from_slice(&48u32.to_le_bytes());
            out[4..8].copy_from_slice(&48u32.to_le_bytes());
            out[8..12].copy_from_slice(&3u32.to_le_bytes());
            out[12..16].copy_from_slice(&data_type.to_le_bytes());
            out[16..20].copy_from_slice(&value.to_le_bytes());
            out[24..28].copy_from_slice(&40u32.to_le_bytes());
            out[28..32].copy_from_slice(&(payload.len() as u32).to_le_bytes());
            out[48..].copy_from_slice(&payload);
            let got = protocol_payload(&out, out.len(), data_type, value);
            prop_assert_eq!(got, Some(&out[48..]));
        }

        #[test]
        fn single_disk_extent_is_some_only_for_exactly_one_extent(buf in proptest::collection::vec(any::<u8>(), 0..256), returned in 0usize..512) {
            if let Some(disk) = single_disk_extent(&buf, returned) {
                prop_assert_eq!(u32::from_le_bytes(buf[0..4].try_into().unwrap()), 1);
                prop_assert_eq!(disk, u32::from_le_bytes(buf[8..12].try_into().unwrap()));
            }
        }

        #[test]
        fn descriptor_serial_never_panics_and_has_no_nul(buf in proptest::collection::vec(any::<u8>(), 0..512), returned in 0usize..1024) {
            if let Some(s) = descriptor_serial(&buf, returned) {
                prop_assert!(!s.is_empty());
                prop_assert!(!s.contains('\0'));
            }
        }

        #[test]
        fn identify_looks_valid_is_false_below_270_bytes(d in proptest::collection::vec(any::<u8>(), 0..300)) {
            if d.len() < 270 {
                prop_assert!(!identify_looks_valid(&d));
            }
        }
    }
}
