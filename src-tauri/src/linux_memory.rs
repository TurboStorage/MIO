//! Read-only Linux memory observations. Missing fields remain unavailable.

#[derive(Debug, PartialEq, serde::Serialize)]
pub struct MemorySnapshot {
    pub total: u64,
    pub available: Option<u64>,
    pub free: Option<u64>,
    pub cached: Option<u64>,
    pub dirty: Option<u64>,
    pub writeback: Option<u64>,
    pub swap_total: Option<u64>,
    pub swap_free: Option<u64>,
    /// Kernel slab (SReclaimable plus SUnreclaim); the Windows "Pool" counterpart.
    pub slab: Option<u64>,
    /// Committed_AS: memory promised to processes; compare with commit_limit (Windows "Commit").
    pub committed: Option<u64>,
    pub commit_limit: Option<u64>,
}

pub fn parse_meminfo(text: &str) -> Result<MemorySnapshot, String> {
    use std::collections::HashMap;
    let mut values: HashMap<&str, Option<u64>> = HashMap::new();
    for line in text.lines() {
        let Some((key, rest)) = line.split_once(':') else { continue };
        if !matches!(key, "MemTotal" | "MemAvailable" | "MemFree" | "Cached" | "Dirty" | "Writeback" | "SwapTotal" | "SwapFree" | "Slab" | "Committed_AS" | "CommitLimit") { continue; }
        let mut words = rest.split_whitespace();
        let value = words.next().and_then(|v| v.parse::<u64>().ok())
            .filter(|_| words.next() == Some("kB") && words.next().is_none())
            .and_then(|v| v.checked_mul(1024));
        match values.entry(key) {
            std::collections::hash_map::Entry::Vacant(e) => { e.insert(value); }
            std::collections::hash_map::Entry::Occupied(mut e) => { e.insert(None); }
        }
    }
    let get = |key| values.get(key).copied().flatten();
    let total = get("MemTotal").filter(|v| *v > 0).ok_or("MemTotal is missing, invalid, or duplicated")?;
    let swap_total = get("SwapTotal");
    Ok(MemorySnapshot {
        total,
        available: get("MemAvailable").filter(|v| *v <= total),
        free: get("MemFree").filter(|v| *v <= total),
        cached: get("Cached").filter(|v| *v <= total),
        dirty: get("Dirty").filter(|v| *v <= total),
        writeback: get("Writeback").filter(|v| *v <= total),
        swap_total,
        swap_free: get("SwapFree").filter(|v| swap_total.is_some_and(|t| *v <= t)),
        slab: get("Slab").filter(|v| *v <= total),
        committed: get("Committed_AS").filter(|v| *v <= total),
        commit_limit: get("CommitLimit"),
    })
}

pub fn read_memory() -> Result<MemorySnapshot, String> {
    let text = std::fs::read_to_string("/proc/meminfo").map_err(|e| format!("Cannot read /proc/meminfo: {e}"))?;
    parse_meminfo(&text)
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VmstatCounters {
    pub pgpgin: Option<u64>,
    pub pgpgout: Option<u64>,
    pub pgfault: Option<u64>,
    pub pgmajfault: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize)]
pub struct VmstatRates {
    /// Linux reports pgpgin/pgpgout rates in KiB/s.
    pub page_in_kib_per_second: Option<f64>,
    pub page_out_kib_per_second: Option<f64>,
    pub faults_per_second: Option<f64>,
    pub major_faults_per_second: Option<f64>,
}

pub fn parse_vmstat(text: &str) -> VmstatCounters {
    use std::collections::HashMap;
    let mut values: HashMap<&str, Option<u64>> = HashMap::new();
    for line in text.lines() {
        let mut words = line.split_whitespace();
        let Some(key) = words.next() else { continue };
        if !matches!(key, "pgpgin" | "pgpgout" | "pgfault" | "pgmajfault") { continue; }
        let value = words.next().and_then(|v| v.parse::<u64>().ok()).filter(|_| words.next().is_none());
        match values.entry(key) {
            std::collections::hash_map::Entry::Vacant(e) => { e.insert(value); }
            std::collections::hash_map::Entry::Occupied(mut e) => { e.insert(None); }
        }
    }
    let get = |key| values.get(key).copied().flatten();
    VmstatCounters { pgpgin: get("pgpgin"), pgpgout: get("pgpgout"), pgfault: get("pgfault"), pgmajfault: get("pgmajfault") }
}

fn counter_rate(previous: Option<u64>, current: Option<u64>, elapsed: std::time::Duration) -> Option<f64> {
    if elapsed.is_zero() { return None; }
    let delta = current?.checked_sub(previous?)?;
    Some(delta as f64 / elapsed.as_secs_f64())
}

pub fn vmstat_rates_between(previous: &VmstatCounters, current: &VmstatCounters, elapsed: std::time::Duration) -> VmstatRates {
    VmstatRates {
        page_in_kib_per_second: counter_rate(previous.pgpgin, current.pgpgin, elapsed),
        page_out_kib_per_second: counter_rate(previous.pgpgout, current.pgpgout, elapsed),
        faults_per_second: counter_rate(previous.pgfault, current.pgfault, elapsed),
        major_faults_per_second: counter_rate(previous.pgmajfault, current.pgmajfault, elapsed),
    }
}

pub fn sample_vmstat_rates() -> Result<VmstatRates, String> {
    use std::sync::{Mutex, OnceLock};
    use std::time::Instant;
    static PREVIOUS: OnceLock<Mutex<Option<(Instant, VmstatCounters)>>> = OnceLock::new();

    let text = std::fs::read_to_string("/proc/vmstat").map_err(|e| format!("Cannot read /proc/vmstat: {e}"))?;
    let current = parse_vmstat(&text);
    let now = Instant::now();
    let mut previous = PREVIOUS.get_or_init(|| Mutex::new(None)).lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let rates = previous.as_ref().map(|(then, before)| vmstat_rates_between(before, &current, now.saturating_duration_since(*then))).unwrap_or_default();
    *previous = Some((now, current));
    Ok(rates)
}

#[derive(Debug, PartialEq, serde::Serialize)]
pub struct ProcessMemory {
    pub pid: u32,
    pub name: String,
    pub resident: Option<u64>,
    /// Anonymous plus shared-memory RSS; this is not a private-memory measurement.
    pub anonymous_and_shmem: Option<u64>,
    pub peak: Option<u64>,
}

pub fn parse_process_status(pid: u32, text: &str) -> Result<ProcessMemory, String> {
    use std::collections::HashMap;
    let mut name: Option<&str> = None;
    let mut values: HashMap<&str, Option<u64>> = HashMap::new();
    for line in text.lines() {
        let Some((key, rest)) = line.split_once(':') else { continue };
        if key == "Name" {
            if name.is_some() { return Err("duplicate process name".into()); }
            name = Some(rest.trim());
            continue;
        }
        if !matches!(key, "VmRSS" | "RssAnon" | "RssShmem" | "VmHWM") { continue; }
        let mut words = rest.split_whitespace();
        let value = words.next().and_then(|v| v.parse::<u64>().ok())
            .filter(|_| words.next() == Some("kB") && words.next().is_none())
            .and_then(|v| v.checked_mul(1024));
        match values.entry(key) {
            std::collections::hash_map::Entry::Vacant(e) => { e.insert(value); }
            std::collections::hash_map::Entry::Occupied(mut e) => { e.insert(None); }
        }
    }
    let get = |key| values.get(key).copied().flatten();
    Ok(ProcessMemory {
        pid,
        name: name.filter(|v| !v.is_empty()).ok_or("process name is unavailable")?.to_string(),
        resident: get("VmRSS"),
        anonymous_and_shmem: get("RssAnon").zip(get("RssShmem")).and_then(|(a, b)| a.checked_add(b)),
        peak: get("VmHWM"),
    })
}

#[cfg(any(windows, test))]
pub fn read_process(pid: u32) -> Result<ProcessMemory, String> {
    let path = format!("/proc/{pid}/status");
    let text = std::fs::read_to_string(&path).map_err(|e| format!("Cannot read {path}: {e}"))?;
    parse_process_status(pid, &text)
}

#[derive(serde::Serialize)]
pub struct ProcessScan {
    pub processes: Vec<ProcessMemory>,
    /// Numeric process entries whose status could not be read or parsed.
    pub unavailable: usize,
}

fn scan_processes_at(root: &std::path::Path) -> Result<ProcessScan, String> {
    let entries = std::fs::read_dir(root).map_err(|e| format!("Cannot enumerate processes: {e}"))?;
    let mut scan = ProcessScan { processes: Vec::new(), unavailable: 0 };
    for entry in entries {
        let entry = entry.map_err(|e| format!("Cannot enumerate processes: {e}"))?;
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(|s| s.parse::<u32>().ok()).filter(|p| *p > 0) else { continue };
        let status = std::fs::read_to_string(entry.path().join("status"))
            .map_err(|e| e.to_string()).and_then(|text| parse_process_status(pid, &text));
        match status {
            Ok(p) => scan.processes.push(p),
            Err(_) => scan.unavailable += 1,
        }
    }
    scan.processes.sort_unstable_by_key(|p| p.pid);
    Ok(scan)
}

pub fn scan_processes() -> Result<ProcessScan, String> {
    scan_processes_at(std::path::Path::new("/proc"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meminfo_converts_kib_and_keeps_unavailable_fields() {
        let m = parse_meminfo("MemTotal: 8000 kB\nMemAvailable: 3000 kB\nMemFree: 1000 kB\nCached: 500 kB\nDirty: 7 kB\nSwapTotal: 2000 kB\nSwapFree: 1000 kB\n").unwrap();
        assert_eq!(m.total, 8_192_000);
        assert_eq!(m.available, Some(3_072_000));
        assert_eq!(m.cached, Some(512_000));
        assert_eq!(m.dirty, Some(7168));
        assert_eq!(m.writeback, None);
        assert_eq!(m.swap_free, Some(1_024_000));
    }

    #[test]
    fn meminfo_reads_slab_and_commit_from_the_linux_layout() {
        // Example /proc/meminfo values.
        let text = "MemTotal: 31808384 kB\nMemAvailable: 23317056 kB\nSlab: 3566104 kB\nSReclaimable: 2933028 kB\nSUnreclaim: 633076 kB\nCommitLimit: 24292796 kB\nCommitted_AS: 19714636 kB\n";
        let m = parse_meminfo(text).unwrap();
        assert_eq!(m.slab, Some(3566104 * 1024));
        assert_eq!(m.committed, Some(19714636 * 1024));
        assert_eq!(m.commit_limit, Some(24292796 * 1024));
        let missing = parse_meminfo("MemTotal: 8 kB\n").unwrap();
        assert_eq!((missing.slab, missing.committed, missing.commit_limit), (None, None, None));
        // a value above total memory is not trusted, the same rule as the other fields (overcommit can exceed the limit, so the limit is not a bound)
        let over = parse_meminfo("MemTotal: 8 kB\nCommitLimit: 4 kB\nCommitted_AS: 9 kB\n").unwrap();
        assert_eq!(over.committed, None);
        assert_eq!(over.commit_limit, Some(4096));
    }

    #[test]
    fn memory_snapshot_serializes_missing_readings_as_null() {
        let m = parse_meminfo("MemTotal: 8 kB\n").unwrap();
        let value = serde_json::to_value(m).unwrap();
        assert_eq!(value["total"], 8192);
        assert!(value["available"].is_null());
        assert!(value["cached"].is_null());
    }

    #[test]
    fn meminfo_rejects_bad_required_values_and_keeps_bad_optional_values_unknown() {
        assert!(parse_meminfo("MemTotal: nope kB\n").is_err());
        assert!(parse_meminfo("MemTotal: 18446744073709551615 kB\n").is_err());
        assert!(parse_meminfo("MemTotal: 3 MB\n").is_err());
        assert!(parse_meminfo("MemTotal: 4 kB\nMemTotal: 5 kB\n").is_err());
        let m = parse_meminfo("MemTotal: 8 kB\nMemFree: broken kB\n").unwrap();
        assert_eq!(m.free, None);
    }

    #[test]
    fn reads_the_host_memory_snapshot() {
        let m = read_memory().expect("/proc/meminfo should be readable");
        assert!(m.total > 0);
        assert!(m.available.is_some_and(|v| v <= m.total));
    }

    #[test]
    fn process_status_uses_reported_resident_and_memory_components() {
        let p = parse_process_status(42, "Name:\tworker\nVmRSS:\t150 kB\nRssAnon:\t70 kB\nRssShmem:\t10 kB\nVmHWM:\t200 kB\n").unwrap();
        assert_eq!(p.name, "worker");
        assert_eq!(p.pid, 42);
        assert_eq!(p.resident, Some(153_600));
        assert_eq!(p.anonymous_and_shmem, Some(81_920));
        assert_eq!(p.peak, Some(204_800));
    }

    #[test]
    fn process_status_does_not_invent_missing_or_invalid_values() {
        let p = parse_process_status(9, "Name: worker\nVmRSS: broken kB\nRssAnon: 1 kB\n").unwrap();
        assert_eq!(p.resident, None);
        assert_eq!(p.anonymous_and_shmem, None);
        assert_eq!(p.peak, None);
        assert!(parse_process_status(9, "VmRSS: 2 kB\n").is_err());
    }

    #[test]
    fn reads_current_process_and_reports_missing_process() {
        let pid = std::process::id();
        let p = read_process(pid).expect("current process status is readable");
        assert_eq!(p.pid, pid);
        assert!(!p.name.is_empty());
        assert!(p.resident.is_some());
        assert!(read_process(u32::MAX).is_err());
    }

    #[test]
    fn process_scan_reports_unavailable_entries_without_inventing_rows() {
        let root = crate::bench::test_root().join(format!("mapio-proc-fixture-{}", std::process::id()));
        std::fs::create_dir_all(root.join("42")).unwrap();
        std::fs::create_dir_all(root.join("43")).unwrap();
        std::fs::create_dir_all(root.join("not-a-pid")).unwrap();
        std::fs::write(root.join("42/status"), "Name: worker\nVmRSS: 3 kB\n").unwrap();
        let scan = scan_processes_at(&root).unwrap();
        assert_eq!(scan.processes.len(), 1);
        assert_eq!(scan.processes[0].pid, 42);
        assert_eq!(scan.processes[0].resident, Some(3072));
        assert_eq!(scan.unavailable, 1);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn vmstat_fixture_parses_paging_and_fault_counters() {
        let counters = parse_vmstat("pgpgin 120\npgpgout 80\npgfault 900\npgmajfault 12\n");
        assert_eq!(counters.pgpgin, Some(120));
        assert_eq!(counters.pgpgout, Some(80));
        assert_eq!(counters.pgfault, Some(900));
        assert_eq!(counters.pgmajfault, Some(12));
    }

    #[test]
    fn vmstat_rates_use_counter_deltas_and_leave_resets_unknown() {
        let previous = VmstatCounters { pgpgin: Some(100), pgpgout: Some(50), pgfault: Some(40), pgmajfault: Some(4) };
        let current = VmstatCounters { pgpgin: Some(160), pgpgout: Some(70), pgfault: Some(100), pgmajfault: Some(9) };
        let rates = vmstat_rates_between(&previous, &current, std::time::Duration::from_secs(2));
        assert_eq!(rates.page_in_kib_per_second, Some(30.0));
        assert_eq!(rates.page_out_kib_per_second, Some(10.0));
        assert_eq!(rates.faults_per_second, Some(30.0));
        assert_eq!(rates.major_faults_per_second, Some(2.5));

        let reset = VmstatCounters { pgpgin: Some(2), ..current };
        let rates = vmstat_rates_between(&current, &reset, std::time::Duration::from_secs(2));
        assert_eq!(rates.page_in_kib_per_second, None);
        assert_eq!(rates.page_out_kib_per_second, Some(0.0));
    }

    #[test]
    fn vmstat_rates_are_unknown_without_complete_valid_samples_or_elapsed_time() {
        let counters = VmstatCounters { pgpgin: Some(3), pgpgout: None, pgfault: Some(5), pgmajfault: Some(1) };
        let rates = vmstat_rates_between(&counters, &counters, std::time::Duration::ZERO);
        assert_eq!(rates.page_in_kib_per_second, None);
        assert_eq!(rates.page_out_kib_per_second, None);
        assert_eq!(rates.faults_per_second, None);
        assert_eq!(rates.major_faults_per_second, None);
    }

    #[test]
    fn dimm_temps_read_jc42_spd5118_and_labeled_hwmon_sensors() {
        let root = std::env::temp_dir().join(format!("mapio-hwmon-{}", std::process::id()));
        let h0 = root.join("hwmon0");
        let h1 = root.join("hwmon1");
        std::fs::create_dir_all(&h0).unwrap();
        std::fs::create_dir_all(&h1).unwrap();
        std::fs::write(h0.join("name"), "spd5118\n").unwrap();
        std::fs::write(h0.join("temp1_input"), "41500\n").unwrap();
        std::fs::write(h0.join("temp1_label"), "DIMM A1\n").unwrap();
        std::fs::write(h1.join("name"), "coretemp\n").unwrap();
        std::fs::write(h1.join("temp1_input"), "55000\n").unwrap();
        std::fs::write(h1.join("temp1_label"), "Package id 0\n").unwrap();

        let temps = read_dimm_temps_c_at(&root);
        assert_eq!(temps.len(), 1);
        assert_eq!(temps[0].label, "DIMM A1");
        assert!((temps[0].temp_c - 41.5).abs() < 0.01);

        std::fs::remove_dir_all(root).unwrap();
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct DimmTemp {
    pub label: String,
    pub temp_c: f64,
}

pub fn read_dimm_temps_c_at(hwmon_root: &std::path::Path) -> Vec<DimmTemp> {
    let Ok(entries) = std::fs::read_dir(hwmon_root) else { return Vec::new() };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let dir = entry.path();
        let driver = std::fs::read_to_string(dir.join("name"))
            .map(|s| s.trim().to_ascii_lowercase())
            .unwrap_or_default();
        let is_dimm_driver = matches!(driver.as_str(), "jc42" | "spd5118" | "ee1004" | "ddr5");
        let Ok(files) = std::fs::read_dir(&dir) else { continue };
        for f in files.flatten() {
            let fname = f.file_name();
            let Some(s) = fname.to_str() else { continue };
            let Some(stem) = s.strip_suffix("_input") else { continue };
            if !stem.starts_with("temp") { continue; }
            let label = std::fs::read_to_string(dir.join(format!("{stem}_label")))
                .map(|l| l.trim().to_string())
                .unwrap_or_else(|_| format!("{driver} {stem}"));
            let label_lc = label.to_ascii_lowercase();
            if !is_dimm_driver && !label_lc.contains("dimm") && !label_lc.contains("dram") {
                continue;
            }
            let Ok(raw) = std::fs::read_to_string(f.path()) else { continue };
            if let Ok(milli) = raw.trim().parse::<i64>() {
                let c = milli as f64 / 1000.0;
                if (-20.0..=130.0).contains(&c) {
                    out.push(DimmTemp { label, temp_c: c });
                }
            }
        }
    }
    out.sort_by(|a, b| a.label.cmp(&b.label));
    out
}

pub fn read_dimm_temps_c() -> Vec<DimmTemp> {
    read_dimm_temps_c_at(std::path::Path::new("/sys/class/hwmon"))
}
