//! Linux tuning observations with a rating and, where a change would help, the command to run. Nothing is changed here:
//! the UI only shows and copies the command. Missing values are explicitly unavailable.

use serde::Serialize;

#[derive(Serialize, Debug)]
pub struct TuningItem {
    id: String,
    group: String,
    title: String,
    value: String,
    status: &'static str,
    why: String,
    read: String,
    set: String,
}

/// Rating and suggested command for one setting. `value` is the trimmed file content; `dev` is the block device for
/// per-device ids. An empty command means there is nothing to suggest.
fn rate(id: &str, value: &str, dev: Option<&str>) -> (&'static str, String) {
    let num = value.parse::<i64>().ok();
    let sysctl = |k: &str, v: i64| format!("sudo sysctl {k}={v}");
    let tee = |v: &str, path: &str| format!("echo {v} | sudo tee {path}");
    match (id, dev) {
        ("swappiness", None) => match num {
            Some(n) if n <= 60 => ("ok", String::new()),
            Some(_) => ("note", sysctl("vm.swappiness", 10)),
            None => ("unknown", String::new()),
        },
        ("dirty_ratio", None) => match num {
            Some(n) if n <= 20 => ("ok", String::new()),
            Some(n) if n <= 40 => ("note", sysctl("vm.dirty_ratio", 20)),
            Some(_) => ("warn", sysctl("vm.dirty_ratio", 20)),
            None => ("unknown", String::new()),
        },
        ("dirty_background_ratio", None) => match num {
            Some(n) if n <= 10 => ("ok", String::new()),
            Some(_) => ("note", sysctl("vm.dirty_background_ratio", 5)),
            None => ("unknown", String::new()),
        },
        ("cpu0_governor", None) => match value {
            "performance" => ("ok", String::new()),
            "" => ("unknown", String::new()),
            _ => ("note", tee("performance", "/sys/devices/system/cpu/cpu*/cpufreq/scaling_governor")),
        },
        ("pcie_aspm", None) => {
            let selected = value.split_whitespace().find_map(|w| w.strip_prefix('[').and_then(|w| w.strip_suffix(']')));
            match selected {
                Some("default") | Some("performance") => ("ok", String::new()),
                Some("powersave") | Some("powersupersave") => ("note", tee("performance", "/sys/module/pcie_aspm/parameters/policy")),
                _ => ("unknown", String::new()),
            }
        }
        ("nvme_apst_latency", None) => match num {
            Some(0) => ("ok", String::new()),
            Some(_) => ("note", tee("0", "/sys/module/nvme_core/parameters/default_ps_max_latency_us")),
            None => ("unknown", String::new()),
        },
        ("scheduler", Some(d)) => {
            let selected = value.split_whitespace().find_map(|w| w.strip_prefix('[').and_then(|w| w.strip_suffix(']')));
            match selected {
                Some("none") => ("ok", String::new()),
                Some(_) if d.starts_with("nvme") && value.split_whitespace().any(|w| w == "none") => ("note", tee("none", &shell_quote(&format!("/sys/block/{d}/queue/scheduler")))),
                Some(_) => ("ok", String::new()),
                None => ("unknown", String::new()),
            }
        }
        ("read_ahead_kb", Some(d)) => match num {
            Some(0) => ("note", tee("128", &shell_quote(&format!("/sys/block/{d}/queue/read_ahead_kb")))),
            Some(_) => ("ok", String::new()),
            None => ("unknown", String::new()),
        },
        ("write_cache", Some(_)) => match value {
            "write back" => ("ok", String::new()),
            "write through" => ("note", String::new()),
            _ => ("info", String::new()),
        },
        _ => ("info", String::new()),
    }
}

/// The background threshold must stay below the hard one, or writeback starts only when writers are already throttled.
fn cross_check(rows: &mut [TuningItem]) {
    let get = |rows: &[TuningItem], id: &str| rows.iter().find(|r| r.id == id).and_then(|r| r.value.parse::<i64>().ok());
    if let (Some(bg), Some(hard)) = (get(rows, "dirty_background_ratio"), get(rows, "dirty_ratio")) {
        if bg >= hard {
            if let Some(r) = rows.iter_mut().find(|r| r.id == "dirty_background_ratio") {
                r.status = "warn";
                r.set = "sudo sysctl vm.dirty_background_ratio=5".into();
            }
        }
    }
}

fn report_with(read: impl Fn(&str) -> std::io::Result<String>) -> Vec<TuningItem> {
    let specs = [
        ("swappiness", "Memory", "Swappiness", "/proc/sys/vm/swappiness", "Controls the kernel's preference for swapping relative to reclaiming file-backed pages."),
        ("dirty_ratio", "Memory", "Dirty ratio", "/proc/sys/vm/dirty_ratio", "Sets a threshold for processes writing dirty memory to storage."),
        ("dirty_background_ratio", "Memory", "Background dirty ratio", "/proc/sys/vm/dirty_background_ratio", "Sets a threshold for background writeback."),
        ("cpu0_governor", "CPU and power", "CPU 0 governor", "/sys/devices/system/cpu/cpu0/cpufreq/scaling_governor", "The selected frequency governor for CPU 0; other CPUs may differ."),
        ("nvme_apst_latency", "Storage", "NVMe default power-state latency", "/sys/module/nvme_core/parameters/default_ps_max_latency_us", "The NVMe driver's default latency limit in microseconds."),
        ("pcie_aspm", "CPU and power", "PCIe ASPM policy", "/sys/module/pcie_aspm/parameters/policy", "Link power saving for PCIe devices. Aggressive policies can add latency to NVMe I/O."),
    ];
    let mut rows: Vec<TuningItem> = specs.into_iter().map(|(id, group, title, path, why)| {
        let observed = read(path).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty() && s.len() <= 256 && !s.contains('\n'));
        let (status, set) = observed.as_deref().map(|v| rate(id, v, None)).unwrap_or(("unknown", String::new()));
        TuningItem {
            id: id.into(), group: group.into(), title: title.into(),
            value: observed.clone().unwrap_or_else(|| "unavailable".into()),
            status, why: why.into(), read: format!("cat {}", shell_quote(path)), set,
        }
    }).collect();
    cross_check(&mut rows);
    rows
}

fn device_rows(name: &str, read: impl Fn(&str) -> std::io::Result<String>) -> Result<Vec<TuningItem>, String> {
    if name.is_empty() || name == "." || name == ".." || !name.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.')) {
        return Err("invalid block device name".into());
    }
    let specs = [
        ("scheduler", "I/O scheduler", "The queue scheduler selected for this block device."),
        ("nr_requests", "Queue requests", "The configured request limit for this block device."),
        ("read_ahead_kb", "Read-ahead (KiB)", "The block layer's read-ahead setting."),
        ("write_cache", "Write cache policy", "The block layer's reported write-cache policy."),
    ];
    Ok(specs.into_iter().map(|(field, title, why)| {
        let path = format!("/sys/block/{name}/queue/{field}");
        let observed = read(&path).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty() && s.len() <= 256 && !s.contains('\n'));
        let (status, set) = observed.as_deref().map(|v| rate(field, v, Some(name))).unwrap_or(("unknown", String::new()));
        TuningItem {
            id: format!("{name}.{field}"), group: format!("Block device {name}"), title: title.into(),
            value: observed.clone().unwrap_or_else(|| "unavailable".into()),
            status, why: why.into(), read: format!("cat {}", shell_quote(&path)), set,
        }
    }).collect())
}

/// fstrim.timer counts as enabled when systemd's wants link for it exists, which is what `systemctl is-enabled` reports.
fn timer_row(read: &impl Fn(&str) -> std::io::Result<String>) -> TuningItem {
    const WANTS: &str = "/etc/systemd/system/timers.target.wants/fstrim.timer";
    let (value, status, set): (String, &'static str, String) = match read(WANTS) {
        Ok(_) => ("enabled".into(), "ok", String::new()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => ("disabled".into(), "note", "sudo systemctl enable --now fstrim.timer".into()),
        Err(_) => ("unavailable".into(), "unknown", String::new()),
    };
    TuningItem {
        id: "fstrim_timer".into(), group: "Storage".into(), title: "fstrim.timer".into(), value, status,
        why: "Trims unused blocks on a schedule, the usual alternative to the continuous discard mount option.".into(),
        read: "systemctl is-enabled fstrim.timer".into(), set,
    }
}

/// Shown in place of a copy-paste command when a path has characters that are not safe to paste.
const OMITTED: &str = "command omitted: unusual characters in path";

/// Single-quotes a value for a POSIX shell: each `'` becomes `'\''`, so nothing inside is interpreted.
fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// Decodes the octal escapes /proc/mounts uses for special bytes (\040 space, \011 tab, \012 newline, \134 backslash).
fn unescape_mount(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 3 < bytes.len() && bytes[i + 1..i + 4].iter().all(|b| (b'0'..=b'7').contains(b)) {
            let value = bytes[i + 1..i + 4].iter().fold(0u32, |acc, b| acc * 8 + (b - b'0') as u32);
            if value <= 255 {
                out.push(value as u8);
                i += 4;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Device and partition names: the same rule device_rows applies to block device names.
fn safe_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && name.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.'))
}

/// Mount paths may hold letters, digits, `/`, `.`, `_`, `-` and a space (which is then shell-quoted). Anything else gets
/// no command at all.
fn safe_mount(path: &str) -> bool {
    !path.is_empty() && path.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'/' | b'.' | b'_' | b'-' | b' '))
}

/// Mount options and partition alignment for block-device mounts in /proc/mounts text. Only `/dev/` sources are
/// listed, and at most eight mounts. A remount lasts until reboot, so the rows say to set fstab for a permanent change.
/// Every path that reaches a copy-paste command is decoded, checked, and shell-quoted first.
fn mount_rows(mounts: &str, read: &impl Fn(&str) -> std::io::Result<String>) -> Vec<TuningItem> {
    let mut out = Vec::new();
    for line in mounts.lines().filter(|l| l.starts_with("/dev/")).take(8) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 4 { continue; }
        let (source, raw_mount, fstype, options) = (fields[0], fields[1], fields[2], fields[3]);
        let mount = unescape_mount(raw_mount);
        let mount_ok = safe_mount(&mount);
        let access_time_quiet = options.split(',').any(|o| o == "noatime" || o == "relatime");
        out.push(TuningItem {
            id: format!("mount.{mount}"), group: "Mounts".into(), title: format!("Mount options {mount}"),
            value: format!("{fstype} {options}"),
            status: if access_time_quiet { "ok" } else { "note" },
            why: "Reading a file with atime on writes its access time back. relatime or noatime avoids that writing.".into(),
            read: if mount_ok { format!("findmnt -no OPTIONS --target {}", shell_quote(&mount)) } else { OMITTED.into() },
            set: if !mount_ok || access_time_quiet { String::new() } else { format!("sudo mount -o remount,relatime {}", shell_quote(&mount)) },
        });
        // Partition name -> disk: nvme1n1p1 -> nvme1n1, sda2 -> sda. A whole-disk mount has no partition start file.
        let part = source.trim_start_matches("/dev/");
        let base = part.trim_end_matches(|c: char| c.is_ascii_digit());
        let disk = base.strip_suffix('p').filter(|d| d.ends_with(|c: char| c.is_ascii_digit())).unwrap_or(base);
        let names_ok = safe_name(part) && safe_name(disk);
        let start_path = format!("/sys/block/{disk}/{part}/start");
        let start_bytes = if names_ok {
            read(&start_path).ok().and_then(|s| s.trim().parse::<u64>().ok()).and_then(|sectors| sectors.checked_mul(512))
        } else {
            None
        };
        let (value, status) = match start_bytes {
            Some(bytes) if bytes % 1_048_576 == 0 => (format!("{fstype}, starts at {bytes} bytes (1 MiB aligned)"), "ok"),
            Some(bytes) if bytes % 4096 == 0 => (format!("{fstype}, starts at {bytes} bytes (4 KiB aligned)"), "ok"),
            Some(bytes) => (format!("{fstype}, starts at {bytes} bytes (not 4 KiB aligned)"), "warn"),
            None => ("unavailable".into(), "unknown"),
        };
        out.push(TuningItem {
            id: format!("alignment.{part}"), group: format!("Partition {part}"), title: "Partition alignment".into(),
            value, status,
            why: "A partition that does not start on a 4 KiB boundary splits device writes. Fixing it means repartitioning, so nothing is suggested here.".into(),
            read: if names_ok { format!("cat {}", shell_quote(&start_path)) } else { OMITTED.into() }, set: String::new(),
        });
    }
    out
}

/// Names in a directory, for listing sysfs and procfs. Only names are read; nothing is opened for writing.
fn list_dir(path: &str) -> std::io::Result<Vec<String>> {
    Ok(std::fs::read_dir(path)?.filter_map(|e| e.ok()).filter_map(|e| e.file_name().into_string().ok()).collect())
}

/// Every CPU's scaling governor, grouped: "performance (6 CPUs), powersave (2 CPUs)". All performance is good; anything
/// else is a note, and the command sets every CPU, not only CPU 0.
fn governors_row(cpus: &[(String, String)]) -> TuningItem {
    let mut counts: Vec<(String, usize)> = Vec::new();
    for (_, governor) in cpus {
        match counts.iter_mut().find(|(g, _)| g == governor) {
            Some(entry) => entry.1 += 1,
            None => counts.push((governor.clone(), 1)),
        }
    }
    let read = "cat /sys/devices/system/cpu/cpu*/cpufreq/scaling_governor".to_string();
    let why = "The frequency governor decides how fast each CPU core ramps up after an idle period. A powersave governor adds ramp-up time to the first requests of a run.".to_string();
    if counts.is_empty() {
        return TuningItem { id: "cpu_governors".into(), group: "CPU and power".into(), title: "CPU governors (all CPUs)".into(), value: "unavailable".into(), status: "unknown", why, read, set: String::new() };
    }
    let value = counts.iter().map(|(g, n)| format!("{g} ({n} CPU{})", if *n == 1 { "" } else { "s" })).collect::<Vec<_>>().join(", ");
    let all_performance = counts.len() == 1 && counts[0].0 == "performance";
    TuningItem {
        id: "cpu_governors".into(), group: "CPU and power".into(), title: "CPU governors (all CPUs)".into(), value,
        status: if all_performance { "ok" } else { "note" }, why, read,
        set: if all_performance { String::new() } else { "echo performance | sudo tee /sys/devices/system/cpu/cpu*/cpufreq/scaling_governor".into() },
    }
}

/// The power profile from whichever service is present: tuned, then power-profiles-daemon's saved state, then the
/// kernel's ACPI platform profile. The file contents are passed in; a missing file is None.
fn power_profile_row(tuned: Option<&str>, platform: Option<&str>, ppd_state: Option<&str>) -> TuningItem {
    let tuned = tuned.map(str::trim).filter(|s| !s.is_empty());
    let platform = platform.map(str::trim).filter(|s| !s.is_empty());
    let ppd = ppd_state.and_then(|s| s.lines().map(str::trim).find_map(|l| l.strip_prefix("Profile="))).map(str::trim).filter(|s| !s.is_empty());
    let (value, profile, set_good) = if let Some(p) = tuned {
        (format!("tuned: {p}"), p, "sudo tuned-adm profile latency-performance")
    } else if let Some(p) = ppd {
        (format!("power-profiles-daemon: {p}"), p, "powerprofilesctl set performance")
    } else if let Some(p) = platform {
        (format!("platform: {p}"), p, "echo performance | sudo tee /sys/firmware/acpi/platform_profile")
    } else {
        return TuningItem {
            id: "power_profile".into(), group: "CPU and power".into(), title: "Power profile".into(),
            value: "unavailable: no power profile service or ACPI platform profile found".into(), status: "unknown",
            why: "A balanced or power-saver profile lets CPUs and the PCIe link idle deeper, which adds wake-up delay to the first request after a pause.".into(),
            read: "cat /etc/tuned/active_profile /sys/firmware/acpi/platform_profile".into(), set: String::new(),
        };
    };
    let status = if profile.contains("performance") { "ok" } else if profile.contains("balanced") || profile.contains("powersave") || profile.contains("power-saver") || profile.contains("low-power") { "note" } else { "info" };
    TuningItem {
        id: "power_profile".into(), group: "CPU and power".into(), title: "Power profile".into(), value, status,
        why: "A balanced or power-saver profile lets CPUs and the PCIe link idle deeper, which adds wake-up delay to the first request after a pause.".into(),
        read: "cat /etc/tuned/active_profile /sys/firmware/acpi/platform_profile".into(),
        set: if status == "note" { set_good.into() } else { String::new() },
    }
}

/// `discard` on a block mount, or fstrim.timer, keeps freed blocks trimmed. `timer` is None when systemd was not read.
fn discard_row(mounts: &str, timer: Option<bool>) -> TuningItem {
    let discard: Vec<String> = mounts.lines().filter(|l| l.starts_with("/dev/")).take(8).filter_map(|l| {
        let f: Vec<&str> = l.split_whitespace().collect();
        (f.len() >= 4 && f[3].split(',').any(|o| o == "discard")).then(|| unescape_mount(f[1]))
    }).collect();
    let read = "cat /proc/mounts (look for discard); systemctl is-enabled fstrim.timer".to_string();
    let why = "Continuous discard tells the drive about freed blocks as files go, so writes stay consistent. The timer does the same once a week; either one is enough.".to_string();
    if !discard.is_empty() {
        return TuningItem { id: "discard".into(), group: "Storage".into(), title: "Discard (TRIM)".into(), value: format!("discard on: {}", discard.join(", ")), status: "ok", why, read, set: String::new() };
    }
    match timer {
        Some(true) => TuningItem { id: "discard".into(), group: "Storage".into(), title: "Discard (TRIM)".into(), value: "no discard mount option; fstrim.timer enabled".into(), status: "ok", why, read, set: String::new() },
        Some(false) => TuningItem { id: "discard".into(), group: "Storage".into(), title: "Discard (TRIM)".into(), value: "no discard mount option; fstrim.timer disabled".into(), status: "note", why, read, set: "sudo systemctl enable --now fstrim.timer".into() },
        None => TuningItem { id: "discard".into(), group: "Storage".into(), title: "Discard (TRIM)".into(), value: "unavailable: no timer reading".into(), status: "unknown", why, read, set: String::new() },
    }
}

/// For each block mount: a plain partition has no layer above it; a device-mapper mount reports the layer named in its
/// dm uuid (dm-crypt, LVM). Layers are information only: nothing is suggested.
fn layer_rows(mounts: &str, read: &impl Fn(&str) -> std::io::Result<String>, list: &impl Fn(&str) -> std::io::Result<Vec<String>>) -> Vec<TuningItem> {
    let mut out = Vec::new();
    for line in mounts.lines().filter(|l| l.starts_with("/dev/")).take(8) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 4 { continue; }
        let (source, mount) = (fields[0], unescape_mount(fields[1]));
        let (value, status) = match source.strip_prefix("/dev/mapper/") {
            None => ("none, the file system sits on the partition".to_string(), "ok"),
            Some(name) => match dm_layer(name, read, list) {
                Some(layer) => (layer.to_string(), "note"),
                None => ("unavailable: no sysfs entry for this mapper name".to_string(), "unknown"),
            },
        };
        out.push(TuningItem {
            id: format!("layers.{mount}"), group: "Mounts".into(), title: format!("Storage layers under {mount}"), value, status,
            why: "Encryption and volume managers sit between the file system and the drive. Each layer adds CPU work to every I/O, so a benchmark through one is slower than the drive itself.".into(),
            read: "lsblk -o NAME,TYPE,MOUNTPOINT".into(), set: String::new(),
        });
    }
    out
}

/// Finds the dm-N device with this mapper name in sysfs and names its layer from the uuid prefix.
fn dm_layer(name: &str, read: &impl Fn(&str) -> std::io::Result<String>, list: &impl Fn(&str) -> std::io::Result<Vec<String>>) -> Option<&'static str> {
    let devices = list("/sys/block").ok()?;
    let dm = devices.iter().filter(|d| d.starts_with("dm-")).find(|d| read(&format!("/sys/block/{d}/dm/name")).map(|n| n.trim() == name).unwrap_or(false))?;
    let uuid = read(&format!("/sys/block/{dm}/dm/uuid")).ok()?;
    let uuid = uuid.trim();
    Some(if uuid.starts_with("CRYPT-LUKS") { "dm-crypt (LUKS)" } else if uuid.starts_with("CRYPT-") { "dm-crypt" } else if uuid.starts_with("LVM-") { "LVM" } else { "device-mapper (other)" })
}

/// The desktop search indexers that read files in the background. `procs` holds each process's name (comm), or None
/// when /proc could not be listed.
fn indexer_row(procs: Option<&[String]>) -> TuningItem {
    const NAMES: &[&str] = &["tracker-miner", "tracker-extract", "localsearch", "baloo_file"];
    let read = "cat /proc/*/comm (look for tracker-miner, tracker-extract, localsearch, baloo_file)".to_string();
    let why = "A desktop indexer reads and writes files in the background. Its work during a run adds I/O the test did not ask for.".to_string();
    let Some(list) = procs else {
        return TuningItem { id: "search-indexer".into(), group: "Background work".into(), title: "Desktop search indexer".into(), value: "unavailable: process list not readable".into(), status: "unknown", why, read, set: String::new() };
    };
    let running: Vec<&str> = list.iter().map(String::as_str).filter(|c| NAMES.iter().any(|n| c.starts_with(n))).collect();
    if running.is_empty() {
        return TuningItem { id: "search-indexer".into(), group: "Background work".into(), title: "Desktop search indexer".into(), value: "not running".into(), status: "ok", why, read, set: String::new() };
    }
    TuningItem {
        id: "search-indexer".into(), group: "Background work".into(), title: "Desktop search indexer".into(), value: format!("running: {}", running.join(", ")), status: "note", why, read,
        set: "Turn off indexing in your desktop's search settings (text only; MapIO does not stop services)".into(),
    }
}

/// systemd-tmpfiles-clean.timer deletes old temporary files on a schedule: the Linux twin of Windows Storage Sense.
fn tmpfiles_timer_row(read: &impl Fn(&str) -> std::io::Result<String>) -> TuningItem {
    const WANTS: &str = "/etc/systemd/system/timers.target.wants/systemd-tmpfiles-clean.timer";
    let (value, status): (&str, &'static str) = match read(WANTS) {
        Ok(_) => ("enabled", "note"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => ("disabled", "ok"),
        Err(_) => ("unavailable", "unknown"),
    };
    TuningItem {
        id: "tmpfiles_timer".into(), group: "Background work".into(), title: "systemd-tmpfiles-clean.timer".into(), value: value.into(), status,
        why: "Deletes old temporary files on a timer. Cleanup during a run adds deletes and writes to the drive, the same effect as Windows Storage Sense.".into(),
        read: "systemctl is-enabled systemd-tmpfiles-clean.timer".into(), set: String::new(),
    }
}

/// Process names from /proc, one per running process. None when /proc cannot be listed.
fn process_names() -> Option<Vec<String>> {
    let pids = list_dir("/proc").ok()?;
    Some(pids.iter().filter(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())).filter_map(|p| std::fs::read_to_string(format!("/proc/{p}/comm")).ok()).map(|c| c.trim().to_string()).collect())
}

pub fn report() -> Result<serde_json::Value, String> {
    let read = |path: &str| std::fs::read_to_string(path);
    let mut rows = report_with(read);
    let timer = timer_row(&read);
    let timer_enabled = match timer.value.as_str() { "enabled" => Some(true), "disabled" => Some(false), _ => None };
    rows.push(timer);
    let mounts = read("/proc/mounts").unwrap_or_default();
    rows.extend(mount_rows(&mounts, &read));
    rows.extend(layer_rows(&mounts, &read, &list_dir));
    rows.push(discard_row(&mounts, timer_enabled));
    let cpus: Vec<(String, String)> = list_dir("/sys/devices/system/cpu").unwrap_or_default().into_iter()
        .filter(|n| n.strip_prefix("cpu").is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit())))
        .filter_map(|n| read(&format!("/sys/devices/system/cpu/{n}/cpufreq/scaling_governor")).ok().map(|g| (n, g.trim().to_string())))
        .collect();
    rows.push(governors_row(&cpus));
    rows.push(power_profile_row(read("/etc/tuned/active_profile").ok().as_deref(), read("/sys/firmware/acpi/platform_profile").ok().as_deref(), read("/var/lib/power-profiles-daemon/state.ini").ok().as_deref()));
    rows.push(indexer_row(process_names().as_deref()));
    rows.push(tmpfiles_timer_row(&read));
    let entries = std::fs::read_dir("/sys/block").map_err(|e| format!("Cannot enumerate block devices: {e}"))?;
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("Cannot enumerate block devices: {e}"))?;
        names.push(entry.file_name().into_string().map_err(|_| "A block device name is not valid UTF-8")?);
    }
    names.sort();
    for name in names { rows.extend(device_rows(&name, |path| std::fs::read_to_string(path))?); }
    serde_json::to_value(rows).map_err(|e| format!("Cannot serialize tuning report: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tuning_rows_show_values_and_mark_missing_files_unknown() {
        let rows = report_with(|path| match path {
            "/proc/sys/vm/swappiness" => Ok("60\n".into()),
            "/proc/sys/vm/dirty_ratio" => Ok("20\n".into()),
            _ => Err(std::io::Error::new(std::io::ErrorKind::NotFound, "fixture")),
        });
        let swap = rows.iter().find(|r| r.id == "swappiness").unwrap();
        assert_eq!(swap.value, "60");
        assert_eq!(swap.status, "ok");
        let dirty = rows.iter().find(|r| r.id == "dirty_ratio").unwrap();
        assert_eq!(dirty.value, "20");
        let governor = rows.iter().find(|r| r.id == "cpu0_governor").unwrap();
        assert_eq!(governor.status, "unknown");
        assert!(governor.value.contains("unavailable"));
        assert!(rows.iter().filter(|r| r.status == "unknown").all(|r| r.set.is_empty()));
    }

    #[test]
    fn values_are_rated_and_a_command_is_given_only_when_something_should_change() {
        assert_eq!(rate("swappiness", "60", None), ("ok", String::new()));
        assert_eq!(rate("swappiness", "100", None), ("note", "sudo sysctl vm.swappiness=10".into()));
        assert_eq!(rate("dirty_ratio", "20", None).0, "ok");
        assert_eq!(rate("dirty_ratio", "30", None).0, "note");
        assert_eq!(rate("dirty_ratio", "60", None), ("warn", "sudo sysctl vm.dirty_ratio=20".into()));
        assert_eq!(rate("cpu0_governor", "performance", None).0, "ok");
        assert_eq!(rate("cpu0_governor", "powersave", None), ("note", "echo performance | sudo tee /sys/devices/system/cpu/cpu*/cpufreq/scaling_governor".into()));
        assert_eq!(rate("nvme_apst_latency", "0", None).0, "ok");
        assert_eq!(rate("nvme_apst_latency", "100000", None).0, "note");
        assert_eq!(rate("swappiness", "abc", None).0, "unknown");
    }

    #[test]
    fn the_background_threshold_must_stay_below_the_hard_one() {
        let rows = report_with(|path| match path {
            "/proc/sys/vm/dirty_ratio" => Ok("10\n".into()),
            "/proc/sys/vm/dirty_background_ratio" => Ok("10\n".into()),
            _ => Err(std::io::Error::new(std::io::ErrorKind::NotFound, "fixture")),
        });
        let bg = rows.iter().find(|r| r.id == "dirty_background_ratio").unwrap();
        assert_eq!(bg.status, "warn");
        assert!(bg.set.contains("dirty_background_ratio=5"));
    }

    #[test]
    fn nvme_schedulers_other_than_none_get_a_command_and_other_devices_do_not() {
        assert_eq!(rate("scheduler", "none [mq-deadline]", Some("nvme0n1")), ("note", "echo none | sudo tee '/sys/block/nvme0n1/queue/scheduler'".into()));
        assert_eq!(rate("scheduler", "[none] mq-deadline", Some("nvme0n1")), ("ok", String::new()));
        assert_eq!(rate("scheduler", "none [mq-deadline] kyber bfq", Some("sda")), ("ok", String::new()));
        assert_eq!(rate("read_ahead_kb", "0", Some("sda")).0, "note");
        assert_eq!(rate("write_cache", "write back", Some("sda")).0, "ok");
    }

    #[test]
    fn device_tuning_keeps_each_device_and_reports_missing_fields() {
        let rows = device_rows("nvme0n1", |path| match path {
            "/sys/block/nvme0n1/queue/scheduler" => Ok("none [mq-deadline]\n".into()),
            "/sys/block/nvme0n1/queue/nr_requests" => Ok("128\n".into()),
            _ => Err(std::io::Error::new(std::io::ErrorKind::NotFound, "fixture")),
        }).unwrap();
        assert_eq!(rows.len(), 4);
        assert!(rows.iter().any(|r| r.id == "nvme0n1.scheduler" && r.value == "none [mq-deadline]"));
        assert!(rows.iter().any(|r| r.id == "nvme0n1.read_ahead_kb" && r.status == "unknown"));
        assert!(rows.iter().any(|r| r.id == "nvme0n1.scheduler" && r.status == "note" && r.set.contains("tee '/sys/block/nvme0n1/queue/scheduler'")));
        assert!(device_rows("../escape", |_| Ok("x".into())).is_err());
    }

    #[test]
    fn pcie_aspm_is_rated_from_the_bracketed_policy() {
        // Linux host fixture: /sys/module/pcie_aspm/parameters/policy
        assert_eq!(rate("pcie_aspm", "[default] performance powersave powersupersave", None).0, "ok");
        assert_eq!(rate("pcie_aspm", "default [performance] powersave", None).0, "ok");
        assert_eq!(rate("pcie_aspm", "default performance [powersupersave]", None), ("note", "echo performance | sudo tee /sys/module/pcie_aspm/parameters/policy".into()));
        assert_eq!(rate("pcie_aspm", "default performance powersave", None).0, "unknown", "no bracket means no selection");
    }

    #[test]
    fn fstrim_timer_is_enabled_when_its_wants_link_exists() {
        let enabled = timer_row(&|path: &str| match path {
            "/etc/systemd/system/timers.target.wants/fstrim.timer" => Ok("[Unit]\n".into()),
            _ => Err(std::io::Error::new(std::io::ErrorKind::NotFound, "fixture")),
        });
        assert_eq!((enabled.value.as_str(), enabled.status, enabled.set.as_str()), ("enabled", "ok", ""));
        let off = timer_row(&|_: &str| Err(std::io::Error::new(std::io::ErrorKind::NotFound, "fixture")));
        assert_eq!((off.value.as_str(), off.status), ("disabled", "note"));
        assert_eq!(off.set, "sudo systemctl enable --now fstrim.timer");
        let denied = timer_row(&|_: &str| Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "fixture")));
        assert_eq!(denied.status, "unknown");
    }

    #[test]
    fn mount_options_and_partition_alignment_come_from_the_fixture_mounts() {
        // Linux host fixture /proc/mounts line, its partition start (2048 sectors = 1 MiB), and a second, unaligned disk
        let mounts = "/dev/nvme0n1p2 / ext4 rw,relatime 0 0\n/dev/nvme1n1p1 /mnt/mapio-e18 ext4 rw,relatime 0 0\n/dev/sda2 /data xfs rw,strictatime 0 0\ntmpfs /run tmpfs rw 0 0\n";
        let read = |path: &str| match path {
            "/sys/block/nvme1n1/nvme1n1p1/start" => Ok("2048\n".into()),
            "/sys/block/nvme0n1/nvme0n1p2/start" => Ok("1050624\n".into()),
            "/sys/block/sda/sda2/start" => Ok("63\n".into()),
            _ => Err(std::io::Error::new(std::io::ErrorKind::NotFound, "fixture")),
        };
        let rows = mount_rows(mounts, &read);
        let find = |id: &str| rows.iter().find(|r| r.id == id).unwrap_or_else(|| panic!("missing {id}"));
        assert_eq!(find("mount./mnt/mapio-e18").status, "ok");
        assert_eq!(find("alignment.nvme1n1p1").status, "ok");
        assert!(find("alignment.nvme1n1p1").value.contains("1 MiB aligned"));
        assert_eq!(find("mount./data").status, "note");
        assert_eq!(find("mount./data").set, "sudo mount -o remount,relatime '/data'");
        assert_eq!(find("alignment.sda2").status, "warn");
        assert!(find("alignment.sda2").set.is_empty(), "repartitioning is not offered as a command");
        assert!(rows.iter().all(|r| !r.id.contains("tmpfs")), "only block-device mounts are listed");
    }

    #[test]
    fn the_report_module_never_spawns_a_process() {
        // Only read closures reach the data, so nothing in this module can run the suggested commands. The needle is
        // split so this test's own text does not match it.
        let source = include_str!("linux_tuning.rs");
        let needle = concat!("std::process", "::Command");
        assert!(!source.contains(needle));
        assert!(!source.contains(concat!("Command", "::new")));
    }

    #[test]
    fn shell_quoting_and_octal_decoding_follow_the_proc_mounts_format() {
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
        assert_eq!(unescape_mount("/mnt/my\\040disk"), "/mnt/my disk");
        assert_eq!(unescape_mount("/mnt/a\\134b"), "/mnt/a\\b");
        assert_eq!(unescape_mount("/mnt/keep\\9"), "/mnt/keep\\9", "a non-octal sequence stays as written");
    }

    #[test]
    fn a_mount_path_with_a_space_is_decoded_and_quoted() {
        let mounts = "/dev/sdb1 /mnt/my\\040disk ext4 rw,strictatime 0 0\n";
        let rows = mount_rows(mounts, &|_: &str| Ok("2048\n".into()));
        let mount = rows.iter().find(|r| r.id == "mount./mnt/my disk").expect("decoded id");
        assert_eq!(mount.set, "sudo mount -o remount,relatime '/mnt/my disk'");
        assert_eq!(mount.read, "findmnt -no OPTIONS --target '/mnt/my disk'");
    }

    #[test]
    fn paths_with_shell_metacharacters_get_no_command() {
        let mounts = "/dev/sdc1 /mnt/a;rm ext4 rw,strictatime 0 0\n/dev/sdd1 /mnt/$(id) ext4 rw,strictatime 0 0\n/dev/sde1 /mnt/`id` ext4 rw,strictatime 0 0\n";
        let rows = mount_rows(mounts, &|_: &str| Ok("2048\n".into()));
        for id in ["mount./mnt/a;rm", "mount./mnt/$(id)", "mount./mnt/`id`"] {
            let row = rows.iter().find(|r| r.id == id).unwrap_or_else(|| panic!("missing {id}"));
            assert!(row.set.is_empty(), "{id} must not get a remount command");
            assert_eq!(row.read, OMITTED, "{id} must not get a read command");
        }
        // a device name with a metacharacter gets no start-file command either
        let dev = mount_rows("/dev/sd;x /mnt/q ext4 rw,strictatime 0 0\n", &|_: &str| Ok("2048\n".into()));
        let align = dev.iter().find(|r| r.id.starts_with("alignment.")).expect("alignment row");
        assert_eq!(align.read, OMITTED);
        assert_eq!(align.status, "unknown", "no start file is read for an unsafe name");
    }

    #[test]
    fn governors_across_all_cpus_are_listed_and_a_mixed_set_is_a_note() {
        let all = governors_row(&[("cpu0".into(), "performance".into()), ("cpu1".into(), "performance".into())]);
        assert_eq!((all.id.as_str(), all.status), ("cpu_governors", "ok"));
        assert_eq!(all.value, "performance (2 CPUs)");
        let mixed = governors_row(&[("cpu0".into(), "performance".into()), ("cpu1".into(), "powersave".into())]);
        assert_eq!(mixed.status, "note");
        assert_eq!(mixed.value, "performance (1 CPU), powersave (1 CPU)");
        assert!(mixed.set.contains("cpu*/cpufreq/scaling_governor"));
        let none = governors_row(&[]);
        assert_eq!(none.status, "unknown");
        assert!(none.set.is_empty(), "an unknown reading never suggests a change");
    }

    #[test]
    fn the_power_profile_comes_from_tuned_then_power_profiles_daemon_then_the_acpi_platform_profile() {
        let tuned = power_profile_row(Some("latency-performance\n"), Some("balanced"), None);
        assert_eq!((tuned.value.as_str(), tuned.status), ("tuned: latency-performance", "ok"));
        let saver = power_profile_row(Some("powersave"), None, None);
        assert_eq!((saver.value.as_str(), saver.status), ("tuned: powersave", "note"));
        assert_eq!(saver.set, "sudo tuned-adm profile latency-performance");
        let ppd = power_profile_row(None, Some("balanced"), None);
        assert_eq!((ppd.value.as_str(), ppd.status), ("platform: balanced", "note"));
        assert_eq!(ppd.set, "echo performance | sudo tee /sys/firmware/acpi/platform_profile");
        let perf = power_profile_row(None, None, Some("Profile=performance\n"));
        assert_eq!((perf.value.as_str(), perf.status), ("power-profiles-daemon: performance", "ok"));
        let none = power_profile_row(None, None, None);
        assert_eq!(none.status, "unknown");
        assert!(none.value.contains("no power profile service"));
    }

    #[test]
    fn discard_on_a_block_mount_or_an_enabled_fstrim_timer_is_good() {
        let on = discard_row("/dev/nvme1n1p1 /mnt/e18 ext4 rw,relatime,discard 0 0\n", Some(false));
        assert_eq!((on.id.as_str(), on.status), ("discard", "ok"));
        assert!(on.value.contains("/mnt/e18"));
        let timer = discard_row("/dev/nvme0n1p2 / ext4 rw,relatime 0 0\n", Some(true));
        assert_eq!(timer.status, "ok", "the timer alone counts");
        let off = discard_row("/dev/nvme0n1p2 / ext4 rw,relatime 0 0\n", Some(false));
        assert_eq!(off.status, "note");
        assert_eq!(off.set, "sudo systemctl enable --now fstrim.timer");
        let unknown = discard_row("/dev/nvme0n1p2 / ext4 rw,relatime 0 0\n", None);
        assert_eq!(unknown.status, "unknown", "no timer reading is unknown, not off");
    }

    #[test]
    fn a_device_mapper_mount_reports_its_layer_from_the_dm_uuid() {
        // sysfs fixture: dm-0 is the device-mapper device named "cryptdata" with a LUKS uuid; dm-1 is an LVM volume
        let read = |path: &str| match path {
            "/sys/block/dm-0/dm/name" => Ok("cryptdata\n".into()),
            "/sys/block/dm-0/dm/uuid" => Ok("CRYPT-LUKS2-0123abcd-cryptdata\n".into()),
            "/sys/block/dm-1/dm/name" => Ok("vg-lv\n".into()),
            "/sys/block/dm-1/dm/uuid" => Ok("LVM-abc123\n".into()),
            _ => Err(std::io::Error::new(std::io::ErrorKind::NotFound, "fixture")),
        };
        let list = |path: &str| match path {
            "/sys/block" => Ok(vec!["dm-0".into(), "dm-1".into(), "nvme0n1".into()]),
            _ => Err(std::io::Error::new(std::io::ErrorKind::NotFound, "fixture")),
        };
        let mounts = "/dev/mapper/cryptdata /mnt/secret ext4 rw,relatime 0 0\n/dev/mapper/vg-lv /mnt/lvm xfs rw,relatime 0 0\n/dev/nvme1n1p1 /mnt/e18 ext4 rw,relatime 0 0\n/dev/mapper/missing /mnt/gone ext4 rw 0 0\n";
        let rows = layer_rows(mounts, &read, &list);
        let find = |m: &str| rows.iter().find(|r| r.id == format!("layers.{m}")).unwrap_or_else(|| panic!("missing {m}"));
        assert_eq!((find("/mnt/secret").value.as_str(), find("/mnt/secret").status), ("dm-crypt (LUKS)", "note"));
        assert_eq!((find("/mnt/lvm").value.as_str(), find("/mnt/lvm").status), ("LVM", "note"));
        assert_eq!((find("/mnt/e18").value.as_str(), find("/mnt/e18").status), ("none, the file system sits on the partition", "ok"));
        assert_eq!(find("/mnt/gone").status, "unknown", "a mapper name with no sysfs match is unknown");
        assert!(rows.iter().all(|r| r.set.is_empty()), "layers are information only, nothing is suggested");
    }

    #[test]
    fn a_running_search_indexer_is_a_note_and_none_running_is_good() {
        let busy = indexer_row(Some(&["bash".into(), "tracker-miner-f".into(), "tracker-extract".into()]));
        assert_eq!((busy.id.as_str(), busy.status), ("search-indexer", "note"));
        assert_eq!(busy.value, "running: tracker-miner-f, tracker-extract");
        let quiet = indexer_row(Some(&["bash".into(), "sshd".into()]));
        assert_eq!((quiet.value.as_str(), quiet.status), ("not running", "ok"));
        let unknown = indexer_row(None);
        assert_eq!(unknown.status, "unknown");
    }

    #[test]
    fn the_tmpfiles_cleanup_timer_is_the_linux_twin_of_storage_sense() {
        let on = tmpfiles_timer_row(&|path: &str| match path {
            "/etc/systemd/system/timers.target.wants/systemd-tmpfiles-clean.timer" => Ok("[Unit]\n".into()),
            _ => Err(std::io::Error::new(std::io::ErrorKind::NotFound, "fixture")),
        });
        assert_eq!((on.value.as_str(), on.status), ("enabled", "note"));
        let off = tmpfiles_timer_row(&|_: &str| Err(std::io::Error::new(std::io::ErrorKind::NotFound, "fixture")));
        assert_eq!((off.value.as_str(), off.status), ("disabled", "ok"));
        assert!(off.set.is_empty());
    }

    #[test]
    fn a_normal_mount_path_gets_exactly_the_expected_commands() {
        let mounts = "/dev/sdf1 /mnt/normal ext4 rw,strictatime 0 0\n";
        let rows = mount_rows(mounts, &|_: &str| Ok("2048\n".into()));
        let row = rows.iter().find(|r| r.id == "mount./mnt/normal").unwrap();
        assert_eq!(row.read, "findmnt -no OPTIONS --target '/mnt/normal'");
        assert_eq!(row.set, "sudo mount -o remount,relatime '/mnt/normal'");
        let align = rows.iter().find(|r| r.id == "alignment.sdf1").unwrap();
        assert_eq!(align.read, "cat '/sys/block/sdf/sdf1/start'");
    }
}
