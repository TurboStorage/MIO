//! DRM fdinfo parsing; values are per client and are not aggregated here.
//! Format: https://docs.kernel.org/gpu/drm-usage-stats.html

use std::collections::BTreeMap;

#[derive(Debug, PartialEq, serde::Serialize)]
pub struct GpuClient {
    pub driver: String,
    pub pci_device: Option<String>,
    pub client_id: Option<u64>,
    pub engines_ns: BTreeMap<String, u64>,
    pub capacities: BTreeMap<String, u64>,
    pub memory_bytes: BTreeMap<String, u64>,
}

#[derive(Debug, serde::Serialize)]
pub struct ObservedClient {
    pub pid: u32,
    pub device: String,
    pub client: GpuClient,
}

fn deduplicate_clients(mut rows: Vec<ObservedClient>) -> (Vec<ObservedClient>, usize) {
    use std::collections::HashSet;
    rows.sort_unstable_by_key(|row| row.pid);
    let mut seen = HashSet::new();
    let mut unique = Vec::new();
    let mut unidentifiable = 0;
    for row in rows {
        let Some(id) = row.client.client_id else { unidentifiable += 1; continue };
        let key = (row.device.clone(), row.client.driver.clone(), id);
        if seen.insert(key) { unique.push(row); }
    }
    (unique, unidentifiable)
}

#[derive(serde::Serialize)]
pub struct GpuScan {
    pub clients: Vec<ObservedClient>,
    pub inaccessible_processes: usize,
    pub inaccessible_descriptors: usize,
    pub unidentifiable_clients: usize,
}

/// Inspect only readable DRM descriptors. Incomplete permissions and missing client IDs are disclosed.
pub fn scan_gpu_clients() -> Result<GpuScan, String> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let processes = std::fs::read_dir("/proc").map_err(|e| format!("Cannot enumerate /proc: {e}"))?;
    let mut rows = Vec::new();
    let mut inaccessible_processes = 0;
    let mut inaccessible_descriptors = 0;
    for process in processes {
        let process = process.map_err(|e| format!("Cannot enumerate /proc: {e}"))?;
        let Some(pid) = process.file_name().to_str().and_then(|s| s.parse::<u32>().ok()).filter(|p| *p > 0) else { continue };
        let fds = match std::fs::read_dir(process.path().join("fd")) {
            Ok(fds) => fds,
            Err(_) => { inaccessible_processes += 1; continue; }
        };
        for fd in fds {
            let fd = match fd { Ok(fd) => fd, Err(_) => { inaccessible_descriptors += 1; continue; } };
            let metadata = match std::fs::metadata(fd.path()) {
                Ok(metadata) => metadata,
                Err(_) => { inaccessible_descriptors += 1; continue; }
            };
            if !metadata.file_type().is_char_device() || libc::major(metadata.rdev()) != 226 { continue; }
            let info = process.path().join("fdinfo").join(fd.file_name());
            let client = match std::fs::read_to_string(info).ok().and_then(|s| parse_fdinfo(&s).ok()) {
                Some(client) => client,
                None => { inaccessible_descriptors += 1; continue; }
            };
            let device = client.pci_device.clone().unwrap_or_else(|| format!("{}:{}", libc::major(metadata.rdev()), libc::minor(metadata.rdev())));
            rows.push(ObservedClient { pid, device, client });
        }
    }
    let (clients, unidentifiable_clients) = deduplicate_clients(rows);
    Ok(GpuScan { clients, inaccessible_processes, inaccessible_descriptors, unidentifiable_clients })
}

/// Returns a cumulative engine-time delta only for the same identifiable client.
/// A decreasing value is unavailable; the caller must retain the prior high-water mark.
#[cfg(any(windows, test))]
pub fn engine_delta_ns(before: &GpuClient, after: &GpuClient, engine: &str) -> Option<u64> {
    if before.driver != after.driver || before.pci_device != after.pci_device || before.client_id.is_none() || before.client_id != after.client_id {
        return None;
    }
    after.engines_ns.get(engine)?.checked_sub(*before.engines_ns.get(engine)?)
}

pub fn parse_fdinfo(text: &str) -> Result<GpuClient, String> {
    use std::collections::HashSet;
    let mut driver = None;
    let mut pci_device = None;
    let mut client_id = None;
    let mut engines_ns = BTreeMap::new();
    let mut capacities = BTreeMap::new();
    let mut memory_bytes = BTreeMap::new();
    let mut seen = HashSet::new();
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else { continue };
        let key = key.trim();
        let value = value.trim();
        if key.starts_with("drm-total-cycles-") { continue; }
        let known = matches!(key, "drm-driver" | "drm-pdev" | "drm-client-id")
            || key.starts_with("drm-engine-")
            || ["drm-total-", "drm-shared-", "drm-resident-", "drm-memory-", "drm-purgeable-", "drm-active-"].iter().any(|prefix| key.starts_with(prefix));
        if !known { continue; }
        if !seen.insert(key) { return Err(format!("duplicate GPU field {key}")); }
        if key == "drm-driver" || key == "drm-pdev" {
            if value.is_empty() { return Err(format!("empty GPU field {key}")); }
            if key == "drm-driver" { driver = Some(value.to_string()); } else { pci_device = Some(value.to_string()); }
        } else if key == "drm-client-id" {
            client_id = Some(value.parse::<u64>().map_err(|_| "invalid GPU client id")?);
        } else if let Some(engine) = key.strip_prefix("drm-engine-capacity-") {
            if engine.is_empty() || engine.chars().any(char::is_whitespace) { return Err("invalid GPU engine name".into()); }
            let n = value.parse::<u64>().map_err(|_| "invalid GPU engine capacity")?;
            if n == 0 { return Err("zero GPU engine capacity".into()); }
            capacities.insert(engine.to_string(), n);
        } else if let Some(engine) = key.strip_prefix("drm-engine-") {
            if engine.is_empty() || engine.chars().any(char::is_whitespace) { return Err("invalid GPU engine name".into()); }
            let mut parts = value.split_whitespace();
            let n = parts.next().ok_or("missing GPU engine time")?.parse::<u64>().map_err(|_| "invalid GPU engine time")?;
            if parts.next() != Some("ns") || parts.next().is_some() { return Err("invalid GPU engine time unit".into()); }
            engines_ns.insert(engine.to_string(), n);
        } else {
            let prefix = ["drm-total-", "drm-shared-", "drm-resident-", "drm-memory-", "drm-purgeable-", "drm-active-"]
                .into_iter().find(|prefix| key.starts_with(prefix)).ok_or("invalid GPU memory key")?;
            let region = &key[prefix.len()..];
            if region.is_empty() || region.chars().any(char::is_whitespace) { return Err("invalid GPU memory region".into()); }
            let mut parts = value.split_whitespace();
            let n = parts.next().ok_or("missing GPU memory value")?.parse::<u64>().map_err(|_| "invalid GPU memory value")?;
            let scale = match parts.next() { None => 1, Some("KiB") => 1024, Some("MiB") => 1024 * 1024, _ => return Err("invalid GPU memory unit".into()) };
            if parts.next().is_some() { return Err("invalid GPU memory value".into()); }
            memory_bytes.insert(key.to_string(), n.checked_mul(scale).ok_or("GPU memory value overflow")?);
        }
    }
    Ok(GpuClient { driver: driver.ok_or("GPU driver is unavailable")?, pci_device, client_id, engines_ns, capacities, memory_bytes })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_client_engine_capacity_and_memory_units() {
        let p = parse_fdinfo("pos:\t0\ndrm-driver:\ti915\ndrm-pdev:\t0000:00:02.0\ndrm-client-id:\t17\ndrm-engine-render:\t900 ns\ndrm-engine-capacity-render:\t2\ndrm-resident-memory:\t12 KiB\ndrm-total-vram:\t3 MiB\ndrm-total-cycles-render:\t100\n").unwrap();
        assert_eq!(p.driver, "i915");
        assert_eq!(p.client_id, Some(17));
        assert_eq!(p.pci_device.as_deref(), Some("0000:00:02.0"));
        assert_eq!(p.engines_ns["render"], 900);
        assert_eq!(p.capacities["render"], 2);
        assert_eq!(p.memory_bytes["drm-resident-memory"], 12_288);
        assert_eq!(p.memory_bytes["drm-total-vram"], 3_145_728);
        assert!(!p.memory_bytes.contains_key("drm-total-cycles-render"));
    }

    #[test]
    fn rejects_malformed_duplicate_and_overflowing_values() {
        assert!(parse_fdinfo("drm-engine-render: 10 ns\n").is_err());
        assert!(parse_fdinfo("drm-driver: i915\ndrm-engine-render: 10 ms\n").is_err());
        assert!(parse_fdinfo("drm-driver: i915\ndrm-engine-capacity-render: 0\n").is_err());
        assert!(parse_fdinfo("drm-driver: i915\ndrm-resident-vram: 18446744073709551615 MiB\n").is_err());
        assert!(parse_fdinfo("drm-driver: i915\ndrm-client-id: 1\ndrm-client-id: 2\n").is_err());
    }

    #[test]
    fn engine_delta_requires_same_client_and_never_counts_a_counter_regression() {
        let old = parse_fdinfo("drm-driver: i915\ndrm-pdev: 0000:00:02.0\ndrm-client-id: 7\ndrm-engine-render: 100 ns\n").unwrap();
        let new = parse_fdinfo("drm-driver: i915\ndrm-pdev: 0000:00:02.0\ndrm-client-id: 7\ndrm-engine-render: 160 ns\n").unwrap();
        let other = parse_fdinfo("drm-driver: i915\ndrm-pdev: 0000:00:02.0\ndrm-client-id: 8\ndrm-engine-render: 160 ns\n").unwrap();
        let anonymous = parse_fdinfo("drm-driver: i915\ndrm-engine-render: 160 ns\n").unwrap();
        assert_eq!(engine_delta_ns(&old, &new, "render"), Some(60));
        assert_eq!(engine_delta_ns(&new, &old, "render"), None);
        assert_eq!(engine_delta_ns(&old, &other, "render"), None);
        assert_eq!(engine_delta_ns(&anonymous, &anonymous, "render"), None);
        assert_eq!(engine_delta_ns(&old, &new, "copy"), None);
    }

    #[test]
    fn duplicate_fdinfo_clients_are_not_counted_twice() {
        let row = |pid, device: &str, id: Option<u64>| ObservedClient {
            pid,
            device: device.into(),
            client: GpuClient { driver: "i915".into(), pci_device: None, client_id: id, engines_ns: Default::default(), capacities: Default::default(), memory_bytes: Default::default() },
        };
        let (clients, unidentifiable) = deduplicate_clients(vec![row(1, "226:128", Some(7)), row(2, "226:128", Some(7)), row(2, "226:129", Some(7)), row(3, "226:128", None)]);
        assert_eq!(clients.len(), 2);
        assert_eq!(unidentifiable, 1);
    }

    #[test]
    fn host_gpu_scan_can_report_an_empty_or_partial_view() {
        let scan = scan_gpu_clients().expect("/proc should be readable");
        assert!(scan.clients.iter().all(|row| row.client.client_id.is_some()));
        let value = serde_json::to_value(scan).unwrap();
        assert!(value["clients"].is_array());
        assert!(value["inaccessible_processes"].is_u64());
    }

    #[test]
    fn gpu_adapters_read_sysfs_busy_vram_and_temp() {
        let root = std::env::temp_dir().join(format!("mapio-drm-{}", std::process::id()));
        let dev = root.join("card0/device");
        let hwmon = dev.join("hwmon/hwmon0");
        std::fs::create_dir_all(&hwmon).unwrap();
        std::fs::write(dev.join("gpu_busy_percent"), "42\n").unwrap();
        std::fs::write(dev.join("mem_info_vram_used"), "1073741824\n").unwrap();
        std::fs::write(dev.join("mem_info_vram_total"), "8589934592\n").unwrap();
        std::fs::write(hwmon.join("temp1_input"), "63000\n").unwrap();

        let adapters = read_gpu_adapters_at(&root);
        assert_eq!(adapters.len(), 1);
        assert_eq!(adapters[0].card, "card0");
        assert_eq!(adapters[0].util, Some(42.0));
        assert_eq!(adapters[0].vram_used, Some(1073741824));
        assert_eq!(adapters[0].vram_total, Some(8589934592));
        assert_eq!(adapters[0].temp_c, Some(63.0));

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn gpu_frequency_and_board_power_read_from_the_fixture_layout() {
        // i915 keeps the clock on the card (card1/gt_cur_freq_mhz); board power comes from hwmon when the driver exposes it.
        let root = std::env::temp_dir().join(format!("mapio-drm-freq-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dev = root.join("card1/device");
        std::fs::create_dir_all(dev.join("hwmon/hwmon4")).unwrap();
        std::fs::write(root.join("card1/gt_cur_freq_mhz"), "350\n").unwrap();
        std::fs::write(dev.join("hwmon/hwmon4/power1_average"), "12500000\n").unwrap();
        // xe card: clock under the device tile tree, no hwmon power at all
        let xe = root.join("card2/device/tile0/gt0/freq0");
        std::fs::create_dir_all(&xe).unwrap();
        std::fs::write(xe.join("cur_freq"), "1200\n").unwrap();
        std::fs::create_dir_all(root.join("card2/device")).unwrap();
        // a bogus clock is dropped, and an out-of-range power reading is not trusted
        std::fs::create_dir_all(root.join("card3/device/hwmon/hwmon0")).unwrap();
        std::fs::write(root.join("card3/gt_cur_freq_mhz"), "99999999\n").unwrap();
        std::fs::write(root.join("card3/device/hwmon/hwmon0/power1_input"), "9000000000\n").unwrap();

        let adapters = read_gpu_adapters_at(&root);
        let get = |c: &str| adapters.iter().find(|a| a.card == c).cloned();
        let i915 = get("card1").unwrap();
        assert_eq!(i915.freq_mhz, Some(350));
        assert_eq!(i915.power_w, Some(12.5));
        let xe_card = get("card2").unwrap();
        assert_eq!(xe_card.freq_mhz, Some(1200));
        assert_eq!(xe_card.power_w, None);
        assert!(get("card3").is_none(), "neither reading is trusted, so no row is invented");

        std::fs::remove_dir_all(root).unwrap();
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct GpuAdapterStats {
    pub card: String,
    pub util: Option<f64>,
    pub vram_used: Option<u64>,
    pub vram_total: Option<u64>,
    pub temp_c: Option<f64>,
    /// Current graphics clock in MHz: i915 `gt_cur_freq_mhz` on the card, or xe `tile0/gt0/freq0/cur_freq`.
    pub freq_mhz: Option<u64>,
    /// Board power from hwmon `power1_average` (or `power1_input`), in watts.
    pub power_w: Option<f64>,
}

fn read_u64_sysfs(path: &std::path::Path) -> Option<u64> {
    std::fs::read_to_string(path).ok()?.trim().parse::<u64>().ok()
}

pub fn read_gpu_adapters_at(drm_root: &std::path::Path) -> Vec<GpuAdapterStats> {
    let Ok(entries) = std::fs::read_dir(drm_root) else { return Vec::new() };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let fname = entry.file_name();
        let Some(card) = fname.to_str() else { continue };
        if !card.starts_with("card") || card.contains('-') { continue; }
        let dev = entry.path().join("device");
        if !dev.exists() { continue; }
        let util = read_u64_sysfs(&dev.join("gpu_busy_percent")).filter(|&v| v <= 100).map(|v| v as f64);
        let vram_used = read_u64_sysfs(&dev.join("mem_info_vram_used"));
        let vram_total = read_u64_sysfs(&dev.join("mem_info_vram_total"));
        let mut temp_c = None;
        if let Ok(hw) = std::fs::read_dir(dev.join("hwmon")) {
            for h in hw.flatten() {
                if let Some(milli) = read_u64_sysfs(&h.path().join("temp1_input")) {
                    let c = milli as f64 / 1000.0;
                    if (-20.0..=140.0).contains(&c) {
                        temp_c = Some(c);
                        break;
                    }
                }
            }
        }
        let freq_mhz = read_u64_sysfs(&entry.path().join("gt_cur_freq_mhz"))
            .or_else(|| read_u64_sysfs(&dev.join("tile0/gt0/freq0/cur_freq")))
            .filter(|&v| v <= 10_000);
        let mut power_w = None;
        if let Ok(hw) = std::fs::read_dir(dev.join("hwmon")) {
            for h in hw.flatten() {
                let micro = read_u64_sysfs(&h.path().join("power1_average")).or_else(|| read_u64_sysfs(&h.path().join("power1_input")));
                if let Some(uw) = micro {
                    let w = uw as f64 / 1_000_000.0;
                    if (0.0..=2000.0).contains(&w) {
                        power_w = Some(w);
                        break;
                    }
                }
            }
        }
        if util.is_some() || vram_used.is_some() || vram_total.is_some() || temp_c.is_some() || freq_mhz.is_some() || power_w.is_some() {
            out.push(GpuAdapterStats { card: card.to_string(), util, vram_used, vram_total, temp_c, freq_mhz, power_w });
        }
    }
    out.sort_by(|a, b| a.card.cmp(&b.card));
    out
}

pub fn read_gpu_adapters() -> Vec<GpuAdapterStats> {
    read_gpu_adapters_at(std::path::Path::new("/sys/class/drm"))
}

/// What the GPU view shows for the device as a whole: sysfs adapters (i915/xe/amdgpu) and the NVIDIA tool's rows.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct GpuAdapters {
    pub adapters: Vec<GpuAdapterStats>,
    pub nvidia: Vec<NvidiaGpu>,
}

pub fn read_adapters() -> GpuAdapters {
    GpuAdapters { adapters: read_gpu_adapters(), nvidia: read_nvidia_smi() }
}

/// One NVIDIA adapter from `nvidia-smi --query-gpu`. A field the driver reports as `[N/A]` or `[Not Supported]` is None.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct NvidiaGpu {
    pub index: u32,
    pub name: String,
    pub util: Option<f64>,
    pub vram_used_mib: Option<f64>,
    pub vram_total_mib: Option<f64>,
    pub temp_c: Option<f64>,
    pub power_w: Option<f64>,
    pub clock_mhz: Option<f64>,
    pub mem_clock_mhz: Option<f64>,
}

const NVIDIA_QUERY: &str = "index,name,utilization.gpu,memory.used,memory.total,temperature.gpu,power.draw,clocks.sm,clocks.mem";
/// Only the system copy is run, by full path: a PATH entry must never be able to substitute a program for the driver tool.
pub const NVIDIA_SMI: &str = "/usr/bin/nvidia-smi";
pub const NVIDIA_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Parses `--format=csv,noheader,nounits` output. A line with the wrong field count or a non-numeric index is dropped whole.
pub fn parse_nvidia_smi_csv(text: &str) -> Vec<NvidiaGpu> {
    let num = |s: &str| -> Option<f64> {
        if s == "[N/A]" || s == "[Not Supported]" { return None; }
        s.parse::<f64>().ok().filter(|v| v.is_finite())
    };
    text.lines().filter_map(|line| {
        let f: Vec<&str> = line.split(',').map(str::trim).collect();
        if f.len() != 9 || f[1].is_empty() { return None; }
        Some(NvidiaGpu {
            index: f[0].parse::<u32>().ok()?,
            name: f[1].to_string(),
            util: num(f[2]).filter(|v| (0.0..=100.0).contains(v)),
            vram_used_mib: num(f[3]).filter(|v| *v >= 0.0),
            vram_total_mib: num(f[4]).filter(|v| *v >= 0.0),
            temp_c: num(f[5]).filter(|c| (-20.0..=140.0).contains(c)),
            power_w: num(f[6]).filter(|w| (0.0..=2000.0).contains(w)),
            clock_mhz: num(f[7]).filter(|v| (0.0..=10_000.0).contains(v)),
            mem_clock_mhz: num(f[8]).filter(|v| (0.0..=20_000.0).contains(v)),
        })
    }).collect()
}

/// Runs the read-only query against `binary`. An absent binary, a failed run, or a run past `timeout` gives no data
/// (the child is killed at the timeout). Nothing is written and no argument comes from the user.
pub fn read_nvidia_smi_at(binary: &std::path::Path, timeout: std::time::Duration) -> Vec<NvidiaGpu> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    if !binary.is_file() { return Vec::new(); }
    let Ok(mut child) = Command::new(binary)
        .arg(format!("--query-gpu={NVIDIA_QUERY}"))
        .arg("--format=csv,noheader,nounits")
        .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null())
        .spawn() else { return Vec::new() };
    let mut stdout = child.stdout.take();
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(out) = stdout.as_mut() { let _ = out.read_to_string(&mut text); }
        text
    });
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() { return Vec::new(); }
                break;
            }
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Vec::new();
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(_) => { let _ = child.kill(); return Vec::new(); }
        }
    }
    let text = reader.join().unwrap_or_default();
    parse_nvidia_smi_csv(&text)
}

pub fn read_nvidia_smi() -> Vec<NvidiaGpu> {
    read_nvidia_smi_at(std::path::Path::new(NVIDIA_SMI), NVIDIA_TIMEOUT)
}

#[cfg(test)]
mod nvidia_tests {
    use super::*;

    #[test]
    fn parses_query_rows_and_drops_malformed_ones() {
        let text = "0, NVIDIA GeForce RTX 4090, 55, 1024, 24564, 64, 280.45, 2520, 10501\n\
                    1, Quadro T1000, [N/A], [Not Supported], 4096, 41, [N/A], 1200, 5001\n\
                    garbage line\n\
                    x, Bad Index, 1, 1, 1, 1, 1, 1, 1\n\
                    0, Short, 1, 2\n\
                    2, Hot, 101, 1, 2, 300, 2500, 1, 1\n";
        let rows = parse_nvidia_smi_csv(text);
        assert_eq!(rows.len(), 3, "the malformed, short, bad-index rows drop; the out-of-range fields become None");
        assert_eq!(rows[0].name, "NVIDIA GeForce RTX 4090");
        assert_eq!(rows[0].util, Some(55.0));
        assert_eq!(rows[0].power_w, Some(280.45));
        assert_eq!(rows[0].clock_mhz, Some(2520.0));
        assert_eq!(rows[0].mem_clock_mhz, Some(10501.0));
        assert_eq!(rows[1].util, None);
        assert_eq!(rows[1].vram_used_mib, None);
        assert_eq!(rows[1].vram_total_mib, Some(4096.0));
        assert_eq!(rows[1].power_w, None);
        assert_eq!(rows[2].util, None, "utilization above 100 is not a reading");
        assert_eq!(rows[2].temp_c, None, "a 300 C temperature is not a reading");
        assert_eq!(rows[2].power_w, None, "power above 2000 W is not a reading");
    }

    #[test]
    fn absent_binary_gives_no_data() {
        let missing = std::env::temp_dir().join(format!("mapio-no-such-nvidia-smi-{}", std::process::id()));
        assert!(read_nvidia_smi_at(&missing, std::time::Duration::from_secs(1)).is_empty());
    }

    #[cfg(unix)]
    fn fixture(dir: &std::path::Path, name: &str, body: &str) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[cfg(unix)]
    #[test]
    fn reads_output_from_a_fixture_tool_and_refuses_failure_and_timeout() {
        let dir = std::env::temp_dir().join(format!("mapio-smi-fixture-{}", std::process::id()));
        let ok = fixture(&dir, "ok", "echo '0, Test GPU, 12, 100, 8000, 50, 90.5, 1500, 7000'");
        let rows = read_nvidia_smi_at(&ok, std::time::Duration::from_secs(5));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].power_w, Some(90.5));

        let failing = fixture(&dir, "fail", "echo '0, Test GPU, 12, 100, 8000, 50, 90.5, 1500, 7000'; exit 3");
        assert!(read_nvidia_smi_at(&failing, std::time::Duration::from_secs(5)).is_empty(), "a failed run gives no data");

        let slow = fixture(&dir, "slow", "sleep 30");
        let started = std::time::Instant::now();
        assert!(read_nvidia_smi_at(&slow, std::time::Duration::from_millis(300)).is_empty());
        assert!(started.elapsed() < std::time::Duration::from_secs(10), "the timeout kills the child instead of waiting");
        let _ = std::fs::remove_dir_all(dir);
    }
}
