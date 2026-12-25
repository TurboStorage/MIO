//! Read-only Linux block counters; values are kept in the kernel's reported units.

#[derive(serde::Serialize)]
pub struct MountRow {
    pub d: String,
    pub label: String,
    pub total: u64,
    pub free: u64,
    pub removable: Option<bool>,
    pub virtual_mount: Option<bool>,
    pub iface: String,
    pub link: String,
}

/// The Unknown reason for an NVMe reading this user may not make (not root). Same text as
/// `bench::profile_guard::NEEDS_ADMIN_REASON`, which the admin ioctl returns.
pub const NEEDS_ADMIN_REASON: &str = "requires root/nvme admin access";

#[cfg(any(feature = "gui", unix))]
pub fn mount_row(entry: crate::fstree::FsEntry) -> MountRow {
    MountRow { d: entry.path, label: String::new(), total: entry.total, free: entry.total.saturating_sub(entry.size), removable: None, virtual_mount: None, iface: String::new(), link: String::new() }
}

#[cfg(target_os = "linux")]
#[cfg(any(feature = "gui", unix))]
pub fn mount_rows() -> Result<Vec<MountRow>, String> {
    Ok(crate::fstree::list_dir("")?.into_iter()
        .filter(|entry| !boot_mount(&entry.path))
        .map(mount_row)
        .collect())
}

// Keep boot partitions out of the volume picker without hiding them
// from path resolution or making them aliases of their parent volume.
#[cfg(target_os = "linux")]
fn boot_mount(path: &str) -> bool {
    let path = std::path::Path::new(path);
    path.starts_with("/boot") || path.starts_with("/efi")
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct DiskCounters {
    pub major: u32,
    pub minor: u32,
    pub name: String,
    pub reads: u64,
    pub read_sectors: u64,
    pub read_ms: u64,
    pub writes: u64,
    pub write_sectors: u64,
    pub write_ms: u64,
    pub in_flight: u64,
    pub io_ms: u64,
    pub weighted_io_ms: u64,
}

/// Historical Linux block-device sample. `/proc/diskstats` does not expose request-level latency histograms,
/// file names, or per-process attribution; the API reports that coverage explicitly.
#[derive(Clone, Debug, serde::Serialize)]
pub struct DiskHistoryFrame {
    pub n: u32,
    pub dev: String,
    pub model: String,
    pub serial: String,
    pub bus: String,
    pub protocol: String,
    /// PCIe link of an NVMe drive ("PCIe 4.0 ×4"); empty for other disks.
    pub link: String,
    /// The storage driver that serves the disk.
    pub driver: Option<crate::drive_query::DriverInfo>,
    pub size: u64,
    pub letters: Vec<String>,
    pub now: crate::disk_types::DiskSec,
    pub qd_now: f64,
    pub pdh_qd: f64,
    pub busy: f64,
    pub split_iops: f64,
    pub hist: Vec<crate::disk_types::DiskSec>,
    pub lat_r: Vec<u64>,
    pub lat_w: Vec<u64>,
    pub sizes: Vec<u64>,
    pub r_p95: f64,
    pub w_p95: f64,
    pub top_procs: Vec<(String, u64, u64)>,
    pub top_files: Vec<(String, u64, u64)>,
    pub health: Option<serde_json::Value>,
    /// Why there is no health (requires root/nvme admin access, busy, under test); None when health is read or not wanted.
    pub health_note: Option<String>,
    /// blk-mq hardware dispatch queues (`mq/` entries); None without blk-mq.
    pub hw_queues: Option<u32>,
    /// `queue/nr_requests`: the per-queue request ceiling the kernel allows.
    pub nr_requests: Option<u32>,
    /// Block trace (CAP-04-014): true while the collector delivers this disk's per-request histograms (lat_r, lat_w,
    /// sizes hold the last 10 s). False leaves those three empty.
    pub hist_active: bool,
    /// Block trace counts over the same window, collector-wide: events the kernel dropped, and requests that never
    /// matched an issue with a completion.
    pub hist_lost: u64,
    pub hist_unmatched: u64,
}

#[derive(Clone, Debug, Default)]
pub struct LinuxDiskIdentity {
    pub n: u32,
    pub major: u32,
    pub minor: u32,
    #[allow(dead_code)] // sysfs label, read only on the Linux listing path
    pub name: String,
    pub dev: String,
    pub model: String,
    pub serial: String,
    pub size: u64,
    /// "NVMe", "SATA/SAS", "USB", or empty when sysfs does not say.
    pub bus: String,
    pub link: String,
    pub driver: Option<crate::drive_query::DriverInfo>,
}

impl LinuxDiskIdentity {
    fn bus(&self) -> String {
        if self.bus.is_empty() { "Linux block".into() } else { self.bus.clone() }
    }
    fn protocol(&self) -> String {
        match &self.driver {
            Some(driver) if !driver.service.is_empty() => format!("{} ({})", self.bus(), driver.service),
            _ => "block".into(),
        }
    }
}

/// Encode Linux's 12-bit major and 20-bit minor device number into the stable u32 key stored in history.db.
pub fn dev_number(major: u32, minor: u32) -> Option<u32> {
    if major > 0x0fff || minor > 0x000f_ffff { return None; }
    Some((major << 8) | (minor & 0xff) | ((minor & 0x000f_ff00) << 12))
}

/// Resolve whole block devices from sysfs. No `/dev` nodes are opened and no device commands are issued.
#[cfg(target_os = "linux")]
pub fn disk_identities(root: &std::path::Path) -> Result<Vec<LinuxDiskIdentity>, String> {
    let disks = list_block_disks(root)?;
    let mut out = Vec::with_capacity(disks.len());
    for disk in disks {
        let dir = root.join(&disk.name);
        let dev = match std::fs::read_to_string(dir.join("dev")) {
            Ok(value) => value,
            // A hot-removed device can disappear between read_dir and this read.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(format!("Cannot read {}: {error}", dir.join("dev").display())),
        };
        let (major, minor) = parse_dev_number(&dev)?;
        let n = dev_number(major, minor).ok_or_else(|| format!("Invalid device number {major}:{minor}"))?;
        let serial = std::fs::read_to_string(dir.join("device/serial"))
            .or_else(|_| std::fs::read_to_string(dir.join("serial")))
            .unwrap_or_default().trim().to_string();
        let (bus, link, driver) = crate::drive_query::linux_disk(&disk.name);
        out.push(LinuxDiskIdentity { n, major, minor, name: disk.name, dev: disk.dev, model: disk.model, serial, size: disk.size, bus, link, driver });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

#[cfg(target_os = "linux")]
fn parse_dev_number(value: &str) -> Result<(u32, u32), String> {
    let (major, minor) = value.trim().split_once(':').ok_or("invalid sysfs device number")?;
    Ok((major.parse().map_err(|_| "invalid sysfs device major")?, minor.parse().map_err(|_| "invalid sysfs device minor")?))
}

/// Build one per-second row for each whole disk with counters in both snapshots. Values are real `/proc/diskstats`
/// deltas. Percentiles and request distributions are not inferred.
#[cfg(any(feature = "gui", unix))]
pub fn history_rows(before: &[DiskCounters], after: &[DiskCounters], identities: &[LinuxDiskIdentity], elapsed: f64, sec: u64) -> Vec<crate::history::DiskRow> {
    if !elapsed.is_finite() || elapsed <= 0.0 { return Vec::new(); }
    let by_dev: std::collections::HashMap<(u32, u32), &DiskCounters> = before.iter().map(|r| ((r.major, r.minor), r)).collect();
    let allowed: std::collections::HashMap<(u32, u32), u32> = identities.iter().map(|id| ((id.major, id.minor), id.n)).collect();
    after.iter().filter_map(|current| {
        let n = *allowed.get(&(current.major, current.minor))?;
        let previous = *by_dev.get(&(current.major, current.minor))?;
        let rates = rates_between(previous, current, elapsed)?;
        let busy_ms = current.io_ms.checked_sub(previous.io_ms)? as f64;
        let weighted_ms = current.weighted_io_ms.checked_sub(previous.weighted_io_ms)? as f64;
        Some(crate::history::DiskRow {
            disk: n,
            s: crate::disk_types::DiskSec {
                t: sec,
                r_iops: rates.reads_per_s,
                w_iops: rates.writes_per_s,
                r_bps: rates.read_sectors_per_s * 512.0,
                w_bps: rates.write_sectors_per_s * 512.0,
                qd_avg: weighted_ms / (elapsed * 1000.0),
                qd_peak: rates.in_flight as f64,
                busy: (busy_ms / (elapsed * 10.0)).clamp(0.0, 100.0),
                ..Default::default()
            },
            lat_r: Vec::new(), lat_w: Vec::new(), sizes: Vec::new(), top: Vec::new(),
        })
    }).collect()
}

/// Reconstruct the two-minute replay window. Missing seconds are idle rows; no samples at all are represented as an
/// empty `samples` vector by the command response.
#[cfg(any(feature = "gui", unix))]
pub fn history_frames(rows: Vec<crate::history::DiskRow>, ids: &[LinuxDiskIdentity], t: u64) -> Vec<DiskHistoryFrame> {
    use std::collections::BTreeMap;
    let mut by: BTreeMap<u32, Vec<crate::history::DiskRow>> = BTreeMap::new();
    for row in rows { by.entry(row.disk).or_default().push(row); }
    let mut nums: Vec<u32> = by.keys().copied().collect();
    for id in ids { if !nums.contains(&id.n) { nums.push(id.n); } }
    nums.sort_unstable();
    nums.into_iter().map(|n| {
        let rs = by.remove(&n).unwrap_or_default();
        let start = t.saturating_sub(119);
        let mut hist: Vec<crate::disk_types::DiskSec> = (start..=t).map(|sec| crate::disk_types::DiskSec { t: sec, ..Default::default() }).collect();
        for row in &rs { if row.s.t >= start && row.s.t <= t { hist[(row.s.t - start) as usize] = row.s.clone(); } }
        let id = ids.iter().find(|id| id.n == n);
        let now = hist.last().cloned().unwrap_or_default();
        DiskHistoryFrame {
            n,
            dev: id.map(|id| id.dev.clone()).unwrap_or_default(),
            model: id.map(|id| id.model.clone()).filter(|s| !s.is_empty()).unwrap_or_else(|| format!("Linux block device {n}")),
            serial: id.map(|id| id.serial.clone()).unwrap_or_default(),
            bus: id.map(|id| id.bus()).unwrap_or_else(|| "Linux block".into()), protocol: id.map(|id| id.protocol()).unwrap_or_else(|| "block".into()),
            link: id.map(|id| id.link.clone()).unwrap_or_default(), driver: id.and_then(|id| id.driver.clone()), size: id.map(|id| id.size).unwrap_or(0), letters: Vec::new(),
            qd_now: now.qd_avg, pdh_qd: 0.0, busy: now.busy, split_iops: 0.0,
            hist, lat_r: vec![0; crate::disk_types::LAT_BUCKETS], lat_w: vec![0; crate::disk_types::LAT_BUCKETS],
            sizes: vec![0; crate::disk_types::SIZE_BUCKETS], r_p95: 0.0, w_p95: 0.0,
            top_procs: Vec::new(), top_files: Vec::new(), health: None, health_note: None, now, hw_queues: None, nr_requests: None,
            hist_active: false, hist_lost: 0, hist_unmatched: 0,
        }
    }).collect()
}

pub fn parse_diskstats(text: &str) -> Result<Vec<DiskCounters>, String> {
    use std::collections::HashSet;
    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 14 { return Err("truncated diskstats row".into()); }
        let major = cols[0].parse::<u32>().map_err(|_| "invalid device major")?;
        let minor = cols[1].parse::<u32>().map_err(|_| "invalid device minor")?;
        if !seen.insert((major, minor)) { return Err("duplicate diskstats device".into()); }
        let n: Vec<u64> = cols[3..14].iter().map(|v| v.parse::<u64>().map_err(|_| "invalid disk counter"))
            .collect::<Result<_, _>>()?;
        rows.push(DiskCounters {
            major, minor, name: cols[2].into(), reads: n[0], read_sectors: n[2], read_ms: n[3],
            writes: n[4], write_sectors: n[6], write_ms: n[7], in_flight: n[8], io_ms: n[9], weighted_io_ms: n[10],
        });
    }
    if rows.is_empty() { Err("diskstats is empty".into()) } else { Ok(rows) }
}

#[cfg(target_os = "linux")]
pub fn read_diskstats() -> Result<Vec<DiskCounters>, String> {
    let text = std::fs::read_to_string("/proc/diskstats").map_err(|e| format!("Cannot read /proc/diskstats: {e}"))?;
    parse_diskstats(&text)
}

/// One whole block disk from /sys/block: its device path (the probe takes /dev/nvme0n1) and size. Partitions are not
/// listed, they sit under their disk.
#[derive(Debug, PartialEq, serde::Serialize)]
pub struct BlockDisk {
    pub name: String,
    pub dev: String,
    pub model: String,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bus: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link_speed: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removable: Option<bool>,
    /// The storage driver, filled in for the drive list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driver: Option<crate::drive_query::DriverInfo>,
}

const SKIPPED_BLOCK_PREFIXES: [&str; 4] = ["loop", "ram", "zram", "dm-"];

fn read_trimmed_nonempty(path: std::path::PathBuf) -> Option<String> {
    std::fs::read_to_string(path).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn infer_bus(name: &str, dir: &std::path::Path) -> Option<String> {
    if name.starts_with("nvme") { return Some("NVMe".into()); }
    if name.starts_with("vd") { return Some("VirtIO".into()); }
    if let Ok(target) = std::fs::read_link(dir.join("device/subsystem")) {
        if let Some(sub) = target.file_name().and_then(|s| s.to_str()) {
            return match sub {
                "nvme" => Some("NVMe".into()),
                "usb" => Some("USB".into()),
                "scsi" => Some("SCSI/SATA".into()),
                "virtio" => Some("VirtIO".into()),
                "mmc" => Some("MMC".into()),
                other => Some(other.to_string()),
            };
        }
    }
    None
}

/// Lists the whole disks under `root` (/sys/block at run time), by name. A disk whose size or model is unreadable keeps
/// size 0 and an empty model.
pub fn list_block_disks(root: &std::path::Path) -> Result<Vec<BlockDisk>, String> {
    let entries = std::fs::read_dir(root).map_err(|e| format!("Cannot read {}: {e}", root.display()))?;
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if SKIPPED_BLOCK_PREFIXES.iter().any(|p| name.starts_with(p)) {
            continue;
        }
        let dir = entry.path();
        let sectors = std::fs::read_to_string(dir.join("size")).ok().and_then(|s| s.trim().parse::<u64>().ok()).unwrap_or(0);
        let model = read_trimmed_nonempty(dir.join("device/model")).unwrap_or_default();
        let serial = read_trimmed_nonempty(dir.join("device/serial"));
        let bus = infer_bus(&name, &dir);
        let link_speed = read_trimmed_nonempty(dir.join("device/current_link_speed"))
            .or_else(|| read_trimmed_nonempty(dir.join("device/device/current_link_speed")));
        let removable = read_trimmed_nonempty(dir.join("removable")).and_then(|v| match v.as_str() {
            "1" => Some(true),
            "0" => Some(false),
            _ => None,
        });
        out.push(BlockDisk { dev: format!("/dev/{name}"), name, model, size: sectors * 512, serial, bus, link_speed, removable, driver: None });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// One sysfs stat read of a whole disk (`/sys/block/<dev>/stat`, Documentation/block/stat.rst): the fields the live
/// Disks view needs. Kernels before 5.5 have 11 fields, later ones 17; the first 11 are the same in both.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct BlockStat {
    pub reads: u64,
    pub read_sectors: u64,
    pub read_ticks_ms: u64,
    pub writes: u64,
    pub write_sectors: u64,
    pub write_ticks_ms: u64,
    pub in_flight: u64,
    pub io_ticks_ms: u64,
    pub time_in_queue_ms: u64,
}

fn block_counters(text: &str, what: &str) -> Result<Vec<u64>, String> {
    text.split_whitespace().map(|v| v.parse::<u64>().map_err(|_| format!("invalid {what} counter {v:?}"))).collect()
}

pub fn parse_block_stat(text: &str) -> Result<BlockStat, String> {
    let c = block_counters(text, "block stat")?;
    if c.len() < 11 {
        return Err(format!("block stat has {} fields, need at least 11", c.len()));
    }
    Ok(BlockStat {
        reads: c[0],
        read_sectors: c[2],
        read_ticks_ms: c[3],
        writes: c[4],
        write_sectors: c[6],
        write_ticks_ms: c[7],
        in_flight: c[8],
        io_ticks_ms: c[9],
        time_in_queue_ms: c[10],
    })
}

/// `/sys/block/<dev>/inflight`: requests in flight as (reads, writes).
pub fn parse_inflight(text: &str) -> Result<(u64, u64), String> {
    let c = block_counters(text, "inflight")?;
    match c.as_slice() {
        [r, w] => Ok((*r, *w)),
        _ => Err(format!("inflight has {} fields, expected 2", c.len())),
    }
}

/// Hardware dispatch queues: one directory per queue under `/sys/block/<dev>/mq/` (blk-mq). None when the device has no
/// `mq` directory (a legacy single-queue driver or a fixture without it).
pub fn hw_queue_count(dir: &std::path::Path) -> Option<u32> {
    let entries = std::fs::read_dir(dir.join("mq")).ok()?;
    Some(entries.filter_map(Result::ok).filter(|e| e.path().is_dir()).count() as u32)
}

/// Everything one live read of a disk gives: the stat counters, the in-flight split, the queue counts.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct LiveSample {
    pub stat: BlockStat,
    pub inflight: Option<(u64, u64)>,
    pub hw_queues: Option<u32>,
    pub nr_requests: Option<u32>,
}

impl LiveSample {
    /// Requests in flight now: the inflight file when it reads, else the stat counter (the same kernel counter).
    pub fn qd_now(&self) -> u64 {
        match self.inflight {
            Some((r, w)) => r + w,
            None => self.stat.in_flight,
        }
    }
}

/// Read one disk's live counters from its sysfs directory (`/sys/block/<dev>`). `stat` is required; the others are
/// optional so an older kernel or a fixture without them still gives the counters.
pub fn read_live_sample(dir: &std::path::Path) -> Result<LiveSample, String> {
    let stat = std::fs::read_to_string(dir.join("stat")).map_err(|e| format!("Cannot read {}: {e}", dir.join("stat").display()))?;
    let inflight = std::fs::read_to_string(dir.join("inflight")).ok().and_then(|t| parse_inflight(&t).ok());
    let nr_requests = std::fs::read_to_string(dir.join("queue/nr_requests")).ok().and_then(|t| t.trim().parse::<u32>().ok());
    Ok(LiveSample { stat: parse_block_stat(&stat)?, inflight, hw_queues: hw_queue_count(dir), nr_requests })
}

/// Rates between two live reads. `qd_avg` is the time-in-queue delta over the interval (Little's law on the kernel's
/// own counter); `busy` is the io_ticks share of the interval; latencies are mean ticks per completed request.
#[derive(Clone, Debug, PartialEq)]
pub struct LiveRates {
    pub r_iops: f64,
    pub w_iops: f64,
    pub r_bps: f64,
    pub w_bps: f64,
    pub qd_now: f64,
    pub qd_avg: f64,
    pub busy: f64,
    pub r_avg_us: f64,
    pub w_avg_us: f64,
}

pub fn live_rates(before: &LiveSample, after: &LiveSample, secs: f64) -> Option<LiveRates> {
    if !secs.is_finite() || secs <= 0.0 {
        return None;
    }
    let (b, a) = (&before.stat, &after.stat);
    let d = |x: u64, y: u64| x.checked_sub(y).map(|v| v as f64);
    let (dr, dw) = (d(a.reads, b.reads)?, d(a.writes, b.writes)?);
    let (dsr, dsw) = (d(a.read_sectors, b.read_sectors)?, d(a.write_sectors, b.write_sectors)?);
    let (dtr, dtw) = (d(a.read_ticks_ms, b.read_ticks_ms)?, d(a.write_ticks_ms, b.write_ticks_ms)?);
    let dio = d(a.io_ticks_ms, b.io_ticks_ms)?;
    let dq = d(a.time_in_queue_ms, b.time_in_queue_ms)?;
    let ms = secs * 1000.0;
    let rates = LiveRates {
        r_iops: dr / secs,
        w_iops: dw / secs,
        r_bps: dsr * 512.0 / secs,
        w_bps: dsw * 512.0 / secs,
        qd_now: after.qd_now() as f64,
        qd_avg: dq / ms,
        busy: (dio / ms * 100.0).clamp(0.0, 100.0),
        r_avg_us: if dr > 0.0 { dtr * 1000.0 / dr } else { 0.0 },
        w_avg_us: if dw > 0.0 { dtw * 1000.0 / dw } else { 0.0 },
    };
    [rates.r_iops, rates.w_iops, rates.r_bps, rates.w_bps, rates.qd_avg, rates.busy, rates.r_avg_us, rates.w_avg_us].iter().all(|v| v.is_finite()).then_some(rates)
}

/// Health the live Disks view shows, from the NVMe SMART log (Linux). Field names match the view's DiskHealth.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct HealthView {
    pub temp_c: f64,
    pub used_pct: f64,
    pub spare_pct: f64,
    pub read_bytes: f64,
    pub written_bytes: f64,
    pub power_on_hours: f64,
}

/// The view's health from a decoded SMART log. The temperature is the hwmon composite sensor when it reads (no command
/// to the drive), else the log's own. A byte counter that overflows is 0 (not shown), never a wrapped value.
pub fn health_view(s: &crate::nvme_smart::Smart, hwmon_temp_c: Option<f64>) -> HealthView {
    HealthView {
        temp_c: hwmon_temp_c.unwrap_or(s.temperature_c as f64),
        used_pct: s.percent_used as f64,
        spare_pct: s.available_spare_pct as f64,
        read_bytes: s.bytes_read().map(|v| v as f64).unwrap_or(0.0),
        written_bytes: s.bytes_written().map(|v| v as f64).unwrap_or(0.0),
        power_on_hours: s.power_on_hours as f64,
    }
}

/// The NVMe controller behind a namespace block device: nvme1n1 -> nvme1. None for anything else (sda, nvme1, dm-0).
pub fn controller_of_namespace(name: &str) -> Option<String> {
    let (ctl, ns) = name.strip_prefix("nvme")?.split_once('n')?;
    let digits = |v: &str| !v.is_empty() && v.bytes().all(|c| c.is_ascii_digit());
    (digits(ctl) && digits(ns)).then(|| format!("nvme{ctl}"))
}

/// SMART is read at most this often per controller: the log is cheap but the Disks view does not need it each second.
pub const HEALTH_EVERY_SECS: u64 = 30;

/// Per-controller health state for the live frames: the last reading, or the reason there is none ("requires root/nvme admin access").
#[derive(Default, Debug)]
pub struct HealthTrack {
    read_at: Option<std::time::Instant>,
    pub view: Option<HealthView>,
    pub note: Option<String>,
}

impl HealthTrack {
    pub fn due(&self, now: std::time::Instant) -> bool {
        self.read_at.is_none_or(|t| now.duration_since(t).as_secs() >= HEALTH_EVERY_SECS)
    }

    pub fn record(&mut self, now: std::time::Instant, outcome: Result<HealthView, String>) {
        self.read_at = Some(now);
        match outcome {
            Ok(view) => { self.view = Some(view); self.note = None; }
            Err(note) => { self.view = None; self.note = Some(note); }
        }
    }
}

/// Seconds of live history the Disks view keeps per disk.
pub const LIVE_HISTORY_SECS: usize = 120;

/// Per-disk live state: the previous read and the rolling per-second window the view draws.
#[derive(Default)]
pub struct LiveTrack {
    prev: Option<LiveSample>,
    hist: std::collections::VecDeque<crate::disk_types::DiskSec>,
}

impl LiveTrack {
    /// Fold one live read taken `secs` after the previous one. Returns the frame for the Disks view, or None for the
    /// first read and after a counter reset (no interval to measure).
    pub fn step(&mut self, id: &LinuxDiskIdentity, sample: LiveSample, secs: f64, sec: u64) -> Option<DiskHistoryFrame> {
        let rates = self.prev.as_ref().and_then(|p| live_rates(p, &sample, secs));
        let frame = rates.map(|r| {
            let now = crate::disk_types::DiskSec {
                t: sec,
                r_iops: r.r_iops,
                w_iops: r.w_iops,
                r_bps: r.r_bps,
                w_bps: r.w_bps,
                qd_avg: r.qd_avg,
                qd_peak: r.qd_now,
                r_avg: r.r_avg_us,
                w_avg: r.w_avg_us,
                busy: r.busy,
                ..Default::default()
            };
            self.hist.push_back(now.clone());
            while self.hist.len() > LIVE_HISTORY_SECS {
                self.hist.pop_front();
            }
            DiskHistoryFrame {
                n: id.n,
                dev: id.dev.clone(),
                model: id.model.clone(),
                serial: id.serial.clone(),
                bus: id.bus(),
                protocol: id.protocol(),
                link: id.link.clone(),
                driver: id.driver.clone(),
                size: id.size,
                letters: Vec::new(),
                qd_now: r.qd_now,
                pdh_qd: 0.0,
                busy: r.busy,
                split_iops: 0.0,
                hist: self.hist.iter().cloned().collect(),
                // Filled by the sampler from the block trace window (blk_trace::window); empty until the collector traces.
                lat_r: Vec::new(),
                lat_w: Vec::new(),
                sizes: Vec::new(),
                r_p95: 0.0,
                w_p95: 0.0,
                top_procs: Vec::new(),
                top_files: Vec::new(),
                health: None,
                health_note: None,
                now,
                hw_queues: sample.hw_queues,
                nr_requests: sample.nr_requests,
                hist_active: false,
                hist_lost: 0,
                hist_unmatched: 0,
            }
        });
        self.prev = Some(sample);
        frame
    }
}

#[derive(Debug, PartialEq)]
pub struct DiskRates {
    pub reads_per_s: f64,
    pub writes_per_s: f64,
    pub read_sectors_per_s: f64,
    pub write_sectors_per_s: f64,
    pub in_flight: u64,
    pub busy_pct: Option<f64>,
}

pub fn rates_between(before: &DiskCounters, after: &DiskCounters, seconds: f64) -> Option<DiskRates> {
    if !seconds.is_finite() || seconds <= 0.0 || before.major != after.major || before.minor != after.minor || before.name != after.name {
        return None;
    }
    let busy_pct = after.io_ms.checked_sub(before.io_ms)
        .map(|ms| ((ms as f64 / (seconds * 1000.0)) * 100.0).clamp(0.0, 100.0))
        .filter(|v| v.is_finite());
    let rates = DiskRates {
        reads_per_s: after.reads.checked_sub(before.reads)? as f64 / seconds,
        writes_per_s: after.writes.checked_sub(before.writes)? as f64 / seconds,
        read_sectors_per_s: after.read_sectors.checked_sub(before.read_sectors)? as f64 / seconds,
        write_sectors_per_s: after.write_sectors.checked_sub(before.write_sectors)? as f64 / seconds,
        in_flight: after.in_flight,
        busy_pct,
    };
    if [rates.reads_per_s, rates.writes_per_s, rates.read_sectors_per_s, rates.write_sectors_per_s].iter().all(|v| v.is_finite()) { Some(rates) } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(clippy::too_many_arguments)] // each argument is a separate input; a parameter struct would be a design change
    fn disk(name: &str, major: u32, minor: u32, reads: u64, read_sectors: u64, writes: u64, write_sectors: u64, in_flight: u64, io_ms: u64, weighted_io_ms: u64) -> DiskCounters {
        DiskCounters { major, minor, name: name.into(), reads, read_sectors, read_ms: 0, writes, write_sectors, write_ms: 0, in_flight, io_ms, weighted_io_ms }
    }

    #[test]
    #[cfg(any(feature = "gui", unix))]
    fn history_uses_real_diskstats_deltas_and_stable_major_minor_identity() {
        assert_eq!(dev_number(8, 0), Some(2048));
        assert_eq!(dev_number(259, 1), Some((259 << 8) | 1));
        assert_eq!(dev_number(0x1000, 0), None);
        let before = [disk("nvme0n1", 259, 0, 100, 200, 50, 100, 0, 500, 700)];
        let after = [disk("nvme0n1", 259, 0, 112, 456, 57, 228, 2, 550, 820)];
        let id = LinuxDiskIdentity { n: dev_number(259, 0).unwrap(), major: 259, minor: 0, name: "nvme0n1".into(), dev: "/dev/nvme0n1".into(), model: "E18".into(), serial: "serial-1".into(), size: 2000, ..Default::default() };
        let rows = history_rows(&before, &after, std::slice::from_ref(&id), 2.0, 1_700_000_000);
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row.disk, id.n);
        assert_eq!(row.s.t, 1_700_000_000);
        assert_eq!((row.s.r_iops, row.s.w_iops), (6.0, 3.5));
        assert_eq!((row.s.r_bps, row.s.w_bps), (128.0 * 512.0, 64.0 * 512.0));
        assert_eq!(row.s.qd_avg, 0.06);
        assert_eq!(row.s.busy, 2.5);
        assert_eq!((row.s.r_p50, row.s.r_p99, row.s.w_p50, row.s.w_p99), (0.0, 0.0, 0.0, 0.0));
        assert!(row.lat_r.is_empty() && row.lat_w.is_empty() && row.sizes.is_empty() && row.top.is_empty());
    }

    #[test]
    #[cfg(any(feature = "gui", unix))]
    fn history_skips_counter_resets_and_devices_without_whole_disk_identity() {
        let before = [disk("sda", 8, 0, 10, 20, 40, 50, 0, 70, 80)];
        let after = [disk("sda", 8, 0, 8, 24, 44, 58, 1, 75, 88), disk("sda1", 8, 1, 5, 5, 6, 6, 0, 0, 0)];
        let id = LinuxDiskIdentity { n: 2048, major: 8, minor: 0, name: "sda".into(), dev: "/dev/sda".into(), model: String::new(), serial: String::new(), size: 0, ..Default::default() };
        assert!(history_rows(&before, &after, &[id], 1.0, 100).is_empty(), "a counter reset invalidates the interval");
        let forward = [disk("sda", 8, 0, 12, 24, 44, 58, 1, 75, 88), after[1].clone()];
        assert_eq!(history_rows(&before, &forward, &[], 1.0, 100).len(), 0, "partition counters without a whole-disk sysfs identity are omitted");
    }

    #[test]
    #[cfg(any(feature = "gui", unix))]
    fn history_frames_keep_device_identity_and_reconstruct_the_window() {
        let id = LinuxDiskIdentity { n: 2048, major: 8, minor: 0, name: "sda".into(), dev: "/dev/sda".into(), model: "Example".into(), serial: "S123".into(), size: 1024, ..Default::default() };
        let at = 1_700_000_101;
        let row = crate::history::DiskRow { disk: id.n, s: crate::disk_types::DiskSec { t: at, r_iops: 4.0, ..Default::default() }, lat_r: vec![], lat_w: vec![], sizes: vec![], top: vec![] };
        let frames = history_frames(vec![row], &[id], at);
        assert_eq!(frames.len(), 1);
        assert_eq!((frames[0].dev.as_str(), frames[0].model.as_str(), frames[0].serial.as_str()), ("/dev/sda", "Example", "S123"));
        assert_eq!(frames[0].hist.len(), 120);
        assert_eq!(frames[0].hist.last().unwrap().r_iops, 4.0);
        assert!(frames[0].lat_r.iter().all(|v| *v == 0));
    }

    #[test]
    fn parses_counters_without_combining_devices_or_partitions() {
        let data = "8 0 sda 10 1 20 30 40 2 50 60 1 70 80\n8 1 sda1 2 0 3 4 5 0 6 7 0 8 9\n";
        let rows = parse_diskstats(data).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!((rows[0].major, rows[0].minor, rows[0].name.as_str()), (8, 0, "sda"));
        assert_eq!((rows[0].reads, rows[0].read_sectors, rows[0].writes, rows[0].write_sectors), (10, 20, 40, 50));
        assert_eq!((rows[0].in_flight, rows[0].io_ms, rows[0].weighted_io_ms), (1, 70, 80));
        assert_eq!((rows[1].minor, rows[1].reads), (1, 2));
    }

    #[test]
    fn refuses_truncated_malformed_or_duplicate_counters() {
        assert!(parse_diskstats("").is_err());
        assert!(parse_diskstats("8 0 sda 1 2\n").is_err());
        assert!(parse_diskstats("8 0 sda bad 0 2 3 4 0 5 6 0 7 8\n").is_err());
        let row = "8 0 sda 1 0 2 3 4 0 5 6 0 7 8\n";
        assert!(parse_diskstats(&format!("{row}{row}")).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reads_host_diskstats_without_opening_a_device() {
        let rows = read_diskstats().expect("/proc/diskstats should be readable");
        assert!(!rows.is_empty());
        assert!(rows.iter().all(|r| !r.name.is_empty()));
    }

    #[test]
    fn rates_refuse_resets_and_device_changes() {
        let before = parse_diskstats("8 0 sda 10 0 20 30 40 0 50 60 1 70 80\n").unwrap().pop().unwrap();
        let after = parse_diskstats("8 0 sda 14 0 28 34 46 0 62 66 2 75 88\n").unwrap().pop().unwrap();
        let rates = rates_between(&before, &after, 2.0).unwrap();
        assert_eq!(rates.reads_per_s, 2.0);
        assert_eq!(rates.writes_per_s, 3.0);
        assert_eq!(rates.read_sectors_per_s, 4.0);
        assert_eq!(rates.write_sectors_per_s, 6.0);
        assert_eq!(rates.in_flight, 2);
        assert_eq!(rates.busy_pct, Some(0.25));
        assert!(rates_between(&after, &before, 2.0).is_none());
        assert!(rates_between(&before, &after, 0.0).is_none());
        assert!(rates_between(&before, &after, f64::NAN).is_none());
        let other = parse_diskstats("8 1 sda1 14 0 28 34 46 0 62 66 2 75 88\n").unwrap().pop().unwrap();
        assert!(rates_between(&before, &other, 2.0).is_none());
    }

    #[test]
    fn block_disks_come_from_a_sysfs_tree_with_dev_paths() {
        let root = crate::bench::test_root().join(format!("mapio-sysblock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for name in ["nvme0n1", "sda", "loop0", "ram0", "zram0", "dm-0"] {
            std::fs::create_dir_all(root.join(name).join("device")).unwrap();
        }
        std::fs::write(root.join("nvme0n1/size"), "3907029168\n").unwrap();
        std::fs::write(root.join("nvme0n1/device/model"), "Example NVMe SSD B\n").unwrap();
        std::fs::write(root.join("nvme0n1/device/serial"), "TESTSERIAL0000000001\n").unwrap();
        std::fs::write(root.join("nvme0n1/device/current_link_speed"), "16.0 GT/s PCIe\n").unwrap();
        std::fs::write(root.join("nvme0n1/removable"), "0\n").unwrap();
        std::fs::write(root.join("sda/size"), "0\n").unwrap();
        let disks = list_block_disks(&root);
        let _ = std::fs::remove_dir_all(&root);
        let disks = disks.unwrap();
        assert_eq!(disks.iter().map(|d| d.dev.as_str()).collect::<Vec<_>>(), ["/dev/nvme0n1", "/dev/sda"]);
        assert_eq!(disks[0].size, 3907029168 * 512);
        assert_eq!(disks[0].model, "Example NVMe SSD B");
        assert_eq!(disks[0].serial.as_deref(), Some("TESTSERIAL0000000001"));
        assert_eq!(disks[0].bus.as_deref(), Some("NVMe"));
        assert_eq!(disks[0].link_speed.as_deref(), Some("16.0 GT/s PCIe"));
        assert_eq!(disks[0].removable, Some(false));
        assert_eq!((disks[1].size, disks[1].model.as_str()), (0, ""));
        assert!(list_block_disks(&root).is_err(), "a missing root is an error, not an empty list");
    }

    #[test]
    #[cfg(any(feature = "gui", unix))]
    #[cfg(target_os = "linux")]
    fn volume_picker_excludes_boot_mounts_by_path_component() {
        for path in ["/boot", "/boot/efi", "/boot/EFI", "/efi", "/efi/loader"] {
            assert!(boot_mount(path), "{path}");
        }
        for path in ["/", "/bootleg", "/efibackup", "/mnt/fixture", "/media/boot"] {
            assert!(!boot_mount(path), "{path}");
        }
    }

    #[test]
    #[cfg(any(feature = "gui", unix))]
    fn mount_rows_preserve_capacity_and_mark_unavailable_properties() {
        let entry = crate::fstree::FsEntry { path: "/mnt/Data".into(), name: "/mnt/Data".into(), is_dir: true, size: 300, total: 1000, virtual_mount: false, modified_ms: 0, rb: 0, wb: 0, ops: 0, hr: 0.0, hw: 0.0 };
        let row = mount_row(entry);
        assert_eq!(row.d, "/mnt/Data");
        assert_eq!((row.total, row.free), (1000, 700));
        assert_eq!(row.removable, None);
        assert_eq!(row.virtual_mount, None);
    }

    #[test]
    fn sysfs_offline_guard_checks_serial_before_toggling_state() {
        let root = crate::bench::test_root().join(format!("mapio-sysfs-offline-{}", std::process::id()));
        let dev = root.join("nvme0n1/device");
        std::fs::create_dir_all(&dev).unwrap();
        std::fs::write(dev.join("serial"), "TESTSERIAL0000000001\n").unwrap();
        std::fs::write(dev.join("state"), "running\n").unwrap();

        assert!(!sysfs_disk_is_offline(&root.join("nvme0n1"), "testserial0000000001").unwrap());
        assert!(sysfs_set_disk_offline(&root.join("nvme0n1"), "WRONG_SERIAL", true).is_err());
        assert_eq!(std::fs::read_to_string(dev.join("state")).unwrap().trim(), "running");

        sysfs_set_disk_offline(&root.join("nvme0n1"), "TESTSERIAL0000000001", true).unwrap();
        assert!(sysfs_disk_is_offline(&root.join("nvme0n1"), "TESTSERIAL0000000001").unwrap());
        sysfs_set_disk_offline(&root.join("nvme0n1"), "TESTSERIAL0000000001", false).unwrap();
        assert!(!sysfs_disk_is_offline(&root.join("nvme0n1"), "TESTSERIAL0000000001").unwrap());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn nvme_smart_log_parser_decodes_512_byte_page_and_rejects_short() {
        assert!(parse_nvme_smart_log(&[0u8; 511]).is_err());
        let mut buf = [0u8; 512];
        buf[0] = 0x02; // critical warning
        buf[1..3].copy_from_slice(&318u16.to_le_bytes()); // 318 K = 44.85 C
        buf[3] = 98; // available spare %
        buf[4] = 10; // threshold %
        buf[5] = 4; // percentage used %
        buf[32..48].copy_from_slice(&1234u128.to_le_bytes()); // data units read
        buf[48..64].copy_from_slice(&5678u128.to_le_bytes()); // data units written
        buf[112..128].copy_from_slice(&12u128.to_le_bytes()); // power cycles
        buf[128..144].copy_from_slice(&400u128.to_le_bytes()); // power on hours
        buf[144..160].copy_from_slice(&1u128.to_le_bytes()); // unsafe shutdowns
        buf[160..176].copy_from_slice(&0u128.to_le_bytes()); // media errors
        buf[176..192].copy_from_slice(&3u128.to_le_bytes()); // err log entries

        let parsed = parse_nvme_smart_log(&buf).unwrap();
        assert_eq!(parsed.critical_warning, 0x02);
        assert!((parsed.temperature_c - 44.85).abs() < 0.01);
        assert_eq!(parsed.available_spare_pct, 98);
        assert_eq!(parsed.available_spare_threshold_pct, 10);
        assert_eq!(parsed.percentage_used, 4);
        assert_eq!(parsed.data_units_read, 1234);
        assert_eq!(parsed.data_units_written, 5678);
        assert_eq!(parsed.power_cycles, 12);
        assert_eq!(parsed.power_on_hours, 400);
        assert_eq!(parsed.unsafe_shutdowns, 1);
        assert_eq!(parsed.media_errors, 0);
        assert_eq!(parsed.num_err_log_entries, 3);
    }
}

#[cfg(any(windows, test))]
fn verify_sysfs_serial(block_dir: &std::path::Path, expected_serial: &str) -> Result<(), String> {
    let want = expected_serial.trim();
    if want.is_empty() {
        return Err("Expected serial must not be empty.".into());
    }
    let got = std::fs::read_to_string(block_dir.join("device/serial"))
        .map_err(|e| format!("Cannot read {}: {e}", block_dir.join("device/serial").display()))?;
    if !got.trim().eq_ignore_ascii_case(want) {
        return Err(format!("Sysfs serial mismatch: expected {want}, found {}", got.trim()));
    }
    Ok(())
}

/// Checks whether a Linux block device's sysfs `device/state` is `"offline"` after verifying `device/serial`.
#[cfg(any(windows, test))]
pub fn sysfs_disk_is_offline(block_dir: &std::path::Path, expected_serial: &str) -> Result<bool, String> {
    verify_sysfs_serial(block_dir, expected_serial)?;
    let state = std::fs::read_to_string(block_dir.join("device/state"))
        .map_err(|e| format!("Cannot read {}: {e}", block_dir.join("device/state").display()))?;
    match state.trim() {
        "offline" => Ok(true),
        "running" | "live" => Ok(false),
        other => Err(format!("Unknown sysfs device/state: {other}")),
    }
}

/// Sets a Linux block device's sysfs `device/state` to `"offline"` or `"running"` after verifying `device/serial`.
#[cfg(any(windows, test))]
pub fn sysfs_set_disk_offline(block_dir: &std::path::Path, expected_serial: &str, offline: bool) -> Result<(), String> {
    verify_sysfs_serial(block_dir, expected_serial)?;
    let target = if offline { "offline\n" } else { "running\n" };
    std::fs::write(block_dir.join("device/state"), target)
        .map_err(|e| format!("Cannot write {}: {e}", block_dir.join("device/state").display()))
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[cfg(any(windows, test))]
pub struct NvmeHealthLog {
    pub critical_warning: u8,
    pub temperature_c: f64,
    pub available_spare_pct: u8,
    pub available_spare_threshold_pct: u8,
    pub percentage_used: u8,
    pub data_units_read: u128,
    pub data_units_written: u128,
    pub power_cycles: u128,
    pub power_on_hours: u128,
    pub unsafe_shutdowns: u128,
    pub media_errors: u128,
    pub num_err_log_entries: u128,
}

/// Decodes a 512-byte NVMe SMART / Health Information Log (Log Identifier `0x02`).
#[cfg(any(windows, test))]
pub fn parse_nvme_smart_log(buf: &[u8]) -> Result<NvmeHealthLog, String> {
    if buf.len() < 512 {
        return Err(format!("NVMe SMART log page was {} bytes, expected 512", buf.len()));
    }
    // The offsets live in one decoder, `probe::smart_log` (NVMe Base 2.x, log page 02h); this maps its fields.
    let s = crate::probe::smart_log::parse_smart_log(buf).ok_or_else(|| "NVMe SMART log page is too short".to_string())?;
    Ok(NvmeHealthLog {
        critical_warning: s.critical_warning,
        temperature_c: s.composite_temp_k as f64 - 273.15,
        available_spare_pct: s.available_spare,
        available_spare_threshold_pct: s.available_spare_threshold,
        percentage_used: s.percentage_used,
        data_units_read: s.data_units_read,
        data_units_written: s.data_units_written,
        power_cycles: s.power_cycles,
        power_on_hours: s.power_on_hours,
        unsafe_shutdowns: s.unsafe_shutdowns,
        media_errors: s.media_errors,
        num_err_log_entries: s.error_log_entries,
    })
}

#[cfg(test)]
mod live_tests {
    use super::*;

    const STAT_11: &str = "      100        0     2048      300       50        0     1024      150        2     1000     4000\n";
    const STAT_17: &str = "      100        0     2048      300       50        0     1024      150        2     1000     4000        0        0        0        0        7        9\n";

    fn id() -> LinuxDiskIdentity {
        LinuxDiskIdentity { n: 2048, major: 8, minor: 0, name: "sda".into(), dev: "/dev/sda".into(), model: "Fixture SSD".into(), serial: "S1".into(), size: 1 << 30, ..Default::default() }
    }

    fn sample(stat: &str) -> LiveSample {
        LiveSample { stat: parse_block_stat(stat).unwrap(), ..Default::default() }
    }

    #[test]
    fn stat_parses_the_eleven_field_and_seventeen_field_kernel_layouts_the_same() {
        let a = parse_block_stat(STAT_11).unwrap();
        let b = parse_block_stat(STAT_17).unwrap();
        assert_eq!(a, b, "the first 11 fields are the same in both layouts");
        assert_eq!((a.reads, a.read_sectors, a.read_ticks_ms), (100, 2048, 300));
        assert_eq!((a.writes, a.write_sectors, a.write_ticks_ms), (50, 1024, 150));
        assert_eq!((a.in_flight, a.io_ticks_ms, a.time_in_queue_ms), (2, 1000, 4000));
    }

    #[test]
    fn stat_rejects_short_and_non_numeric_rows() {
        assert!(parse_block_stat("1 2 3 4 5 6 7 8 9 10").unwrap_err().contains("10 fields"));
        assert!(parse_block_stat("1 2 x 4 5 6 7 8 9 10 11").unwrap_err().contains("invalid"));
    }

    #[test]
    fn inflight_is_reads_then_writes_and_needs_exactly_two() {
        assert_eq!(parse_inflight("       3        1\n").unwrap(), (3, 1));
        assert!(parse_inflight("3\n").is_err());
        assert!(parse_inflight("3 1 4\n").is_err());
    }

    #[test]
    fn live_sample_reads_stat_inflight_mq_and_nr_requests_from_a_fixture_tree() {
        let root = crate::bench::test_root().join(format!("mapio-live-sample-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("mq/0")).unwrap();
        std::fs::create_dir_all(root.join("mq/1")).unwrap();
        std::fs::create_dir_all(root.join("queue")).unwrap();
        std::fs::write(root.join("stat"), STAT_11).unwrap();
        std::fs::write(root.join("inflight"), "4 6\n").unwrap();
        std::fs::write(root.join("queue/nr_requests"), "1023\n").unwrap();
        let s = read_live_sample(&root);
        let _ = std::fs::remove_dir_all(&root);
        let s = s.unwrap();
        assert_eq!(s.hw_queues, Some(2));
        assert_eq!(s.nr_requests, Some(1023));
        assert_eq!(s.inflight, Some((4, 6)));
        assert_eq!(s.qd_now(), 10, "the inflight file is the live queue depth");
    }

    #[test]
    fn live_sample_without_optional_files_still_gives_counters_and_stat_queue_depth() {
        let root = crate::bench::test_root().join(format!("mapio-live-bare-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("stat"), STAT_11).unwrap();
        let s = read_live_sample(&root);
        let missing = read_live_sample(&root.join("gone"));
        let _ = std::fs::remove_dir_all(&root);
        let s = s.unwrap();
        assert_eq!((s.hw_queues, s.nr_requests, s.inflight), (None, None, None));
        assert_eq!(s.qd_now(), 2, "falls back to the stat in-flight counter");
        assert!(missing.is_err(), "a missing stat file is an error, not zeros");
    }

    #[test]
    fn rates_come_from_real_counter_deltas_over_the_interval() {
        let before = sample(STAT_11);
        let mut after = before.clone();
        after.stat.reads += 200;
        after.stat.read_sectors += 400;
        after.stat.read_ticks_ms += 400;
        after.stat.time_in_queue_ms += 4000;
        after.stat.io_ticks_ms += 1000;
        after.stat.in_flight = 5;
        let r = live_rates(&before, &after, 2.0).unwrap();
        assert_eq!(r.r_iops, 100.0);
        assert_eq!(r.r_bps, 400.0 * 512.0 / 2.0);
        assert_eq!(r.qd_avg, 2.0, "time in queue over the interval");
        assert_eq!(r.busy, 50.0, "io ticks over the interval");
        assert_eq!(r.r_avg_us, 2000.0, "2 ms of read ticks over 200 reads");
        assert_eq!(r.qd_now, 5.0);
        assert_eq!(r.w_iops, 0.0);
        assert_eq!(r.w_avg_us, 0.0, "no writes, no write latency");
    }

    #[test]
    fn a_counter_reset_or_a_zero_interval_gives_no_rates() {
        let before = sample(STAT_11);
        let mut reset = before.clone();
        reset.stat.reads = 1;
        assert!(live_rates(&before, &reset, 1.0).is_none(), "a counter that went backwards is not a rate");
        assert!(live_rates(&before, &before, 0.0).is_none());
        assert!(live_rates(&before, &before, f64::NAN).is_none());
    }

    #[test]
    fn busy_never_exceeds_100_percent_even_if_the_clock_stalls() {
        let before = sample(STAT_11);
        let mut after = before.clone();
        after.stat.io_ticks_ms += 5000;
        assert_eq!(live_rates(&before, &after, 1.0).unwrap().busy, 100.0);
    }

    #[test]
    fn health_view_takes_the_hwmon_temperature_and_the_log_fields() {
        let mut b = [0u8; 512];
        b[1..3].copy_from_slice(&(273u16 + 41).to_le_bytes());
        b[3] = 100; // available spare
        b[5] = 3; // percent used
        b[32..48].copy_from_slice(&1000u128.to_le_bytes()); // data units read
        b[48..64].copy_from_slice(&2000u128.to_le_bytes()); // data units written
        let s = crate::nvme_smart::parse_smart(&b).unwrap();
        let v = health_view(&s, Some(44.5));
        assert_eq!((v.temp_c, v.used_pct, v.spare_pct), (44.5, 3.0, 100.0), "hwmon wins over the log temperature");
        assert_eq!(v.read_bytes, 1000.0 * 512_000.0);
        assert_eq!(v.written_bytes, 2000.0 * 512_000.0);
        assert_eq!(health_view(&s, None).temp_c, 41.0, "without hwmon, the log temperature");
    }

    #[test]
    fn a_namespace_maps_to_its_controller_and_nothing_else_does() {
        assert_eq!(controller_of_namespace("nvme1n1").as_deref(), Some("nvme1"));
        assert_eq!(controller_of_namespace("nvme12n3").as_deref(), Some("nvme12"));
        assert_eq!(controller_of_namespace("nvme1"), None, "a controller is not a namespace");
        assert_eq!(controller_of_namespace("sda"), None);
        assert_eq!(controller_of_namespace("nvmeXn1"), None);
    }

    #[test]
    fn health_is_read_once_per_interval_and_keeps_the_reason_when_it_cannot() {
        let t0 = std::time::Instant::now();
        let mut track = HealthTrack::default();
        assert!(track.due(t0), "the first frame reads health");
        track.record(t0, Err(NEEDS_ADMIN_REASON.into()));
        assert_eq!(track.note.as_deref(), Some(NEEDS_ADMIN_REASON));
        assert!(track.view.is_none(), "no reading is shown as a number");
        assert!(!track.due(t0 + std::time::Duration::from_secs(29)));
        assert!(track.due(t0 + std::time::Duration::from_secs(30)));
        let view = HealthView { temp_c: 40.0, used_pct: 1.0, spare_pct: 99.0, read_bytes: 0.0, written_bytes: 0.0, power_on_hours: 5.0 };
        track.record(t0 + std::time::Duration::from_secs(30), Ok(view.clone()));
        assert_eq!((track.view.as_ref(), track.note.as_ref()), (Some(&view), None), "a good read clears an old reason");
    }

    #[test]
    fn live_track_emits_from_the_second_read_and_keeps_a_120_second_window() {
        let mut track = LiveTrack::default();
        assert!(track.step(&id(), sample(STAT_11), 1.0, 100).is_none(), "the first read has no interval");
        let mut next = sample(STAT_11);
        next.stat.reads += 10;
        let f = track.step(&id(), next.clone(), 1.0, 101).expect("second read gives a frame");
        assert_eq!((f.n, f.dev.as_str(), f.bus.as_str()), (2048, "/dev/sda", "Linux block"));
        assert_eq!(f.now.r_iops, 10.0);
        assert!(f.lat_r.is_empty() && f.sizes.is_empty(), "no distributions from block counters");
        assert_eq!(f.hist.len(), 1);
        for t in 0..150u64 {
            next.stat.reads += 1;
            track.step(&id(), next.clone(), 1.0, 102 + t);
        }
        let last = track.step(&id(), next.clone(), 1.0, 300).unwrap();
        assert_eq!(last.hist.len(), LIVE_HISTORY_SECS);
        assert_eq!(last.hist.last().unwrap().t, 300);
    }
}

