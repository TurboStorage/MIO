//! Memory and GPU monitor: one sample a second of how full RAM and video memory are, what sits in them,
//! and who is using the GPU. Sources: GlobalMemoryStatusEx, GetPerformanceInfo, per-process memory counters,
//! DXGI (adapter names and video memory size), the Windows "GPU Engine / GPU Adapter Memory / GPU Process Memory"
//! performance counters, and NVML or nvidia-smi (temperature, power, clocks, fan) when NVIDIA's driver is installed.

use parking_lot::Mutex;
use serde::Serialize;
use std::collections::HashMap;
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::core::{HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
use windows::Win32::System::Performance::{PdhAddEnglishCounterW, PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhGetFormattedCounterValue, PdhOpenQueryW, PDH_FMT_COUNTERVALUE, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE};
use windows::Win32::System::ProcessStatus::{GetPerformanceInfo, K32EnumProcesses, K32GetProcessMemoryInfo, PERFORMANCE_INFORMATION, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Serialize, Clone, Default)]
pub struct Ram {
    pub total: u64,
    pub available: u64,
    /// Standby (cached, reclaimable) pages: normal + reserve + core.
    pub standby: u64,
    pub modified: u64,
    pub free: u64,
    pub in_use: u64,
    pub commit: u64,
    pub commit_limit: u64,
    pub commit_peak: u64,
    pub kernel_paged: u64,
    pub kernel_nonpaged: u64,
    pub system_cache: u64,
    pub compressed: u64,
    pub pages_per_s: f64,
    pub faults_per_s: f64,
    pub processes: u32,
    pub threads: u32,
    pub handles: u32,
    /// Average DIMM temperature (°C) if available from HWiNFO64 Shared Memory or LibreHardwareMonitor.
    pub temp_c: Option<f64>,
    /// Individual DIMM thermal sensors [(label, °C)].
    pub dimm_temps: Vec<(String, f64)>,
}

#[derive(Serialize, Clone)]
pub struct ProcMem {
    pub pid: u32,
    pub name: String,
    pub working_set: u64,
    pub private: u64,
    pub peak: u64,
}

#[derive(Serialize, Clone, Default)]
pub struct GpuEngine {
    pub kind: String,
    pub util: f64,
}

#[derive(Serialize, Clone)]
pub struct GpuProc {
    pub pid: u32,
    pub name: String,
    pub util: f64,
    pub dedicated: u64,
    pub shared: u64,
    pub engine: String,
}

#[derive(Serialize, Clone, Default)]
pub struct Gpu {
    pub luid: String,
    pub name: String,
    pub vendor: String,
    pub vram_total: u64,
    pub shared_total: u64,
    pub dedicated_used: u64,
    pub shared_used: u64,
    pub engines: Vec<GpuEngine>,
    pub procs: Vec<GpuProc>,
    pub temp_c: Option<f64>,
    pub power_w: Option<f64>,
    pub power_limit_w: Option<f64>,
    pub clock_mhz: Option<f64>,
    pub clock_max_mhz: Option<f64>,
    pub mem_clock_mhz: Option<f64>,
    pub fan_pct: Option<f64>,
    pub pstate: Option<String>,
    pub pcie_link: Option<String>,
    pub pcie_max: Option<String>,
}

#[derive(Serialize, Clone)]
pub struct SysFrame {
    pub t: u64,
    pub ram: Ram,
    pub procs: Vec<ProcMem>,
    pub gpus: Vec<Gpu>,
    /// Whole-machine CPU split this second (null on the first sample and on a gap).
    pub cpu: crate::sys_cpu::SysCpu,
    /// Busiest processes by bytes per second this second, with CPU share (sys_cpu.rs).
    pub proc_io: Vec<crate::sys_cpu::ProcRate>,
}

// ---------------------------------------------------------------- PDH helpers

struct Query {
    q: isize,
}
unsafe impl Send for Query {}

impl Query {
    fn open() -> Option<Query> {
        let mut q = 0isize;
        unsafe {
            if PdhOpenQueryW(PCWSTR::null(), 0, &mut q) != 0 {
                return None;
            }
        }
        Some(Query { q })
    }
    fn add(&self, path: &str) -> Option<isize> {
        let mut c = 0isize;
        let s = HSTRING::from(path);
        unsafe {
            if PdhAddEnglishCounterW(self.q, &s, 0, &mut c) == 0 {
                Some(c)
            } else {
                None
            }
        }
    }
    fn collect(&self) {
        unsafe {
            let _ = PdhCollectQueryData(self.q);
        }
    }
}

fn one(c: Option<isize>) -> f64 {
    let Some(c) = c else { return 0.0 };
    unsafe {
        let mut v = PDH_FMT_COUNTERVALUE::default();
        if PdhGetFormattedCounterValue(c, PDH_FMT_DOUBLE, None, &mut v) == 0 {
            v.Anonymous.doubleValue
        } else {
            0.0
        }
    }
}

const MAX_PDH_BUFFER_BYTES: usize = 16 * 1024 * 1024;

pub(crate) fn pdh_alloc_words(size: u32) -> Option<usize> {
    let sz = size as usize;
    if sz == 0 || sz > MAX_PDH_BUFFER_BYTES {
        return None;
    }
    Some(sz.div_ceil(8))
}

pub(crate) fn parse_pdh_counter_array(buf: &[u64], reported_size: u32, count: u32) -> Vec<(String, f64)> {
    let buf_bytes = buf.len().saturating_mul(8);
    let used_bytes = (reported_size as usize).min(buf_bytes);
    let item_sz = std::mem::size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>();
    let Some(array_bytes) = (count as usize).checked_mul(item_sz) else {
        return Vec::new();
    };
    if count == 0 || array_bytes > used_bytes {
        return Vec::new();
    }
    let base_addr = buf.as_ptr() as usize;
    let str_start = base_addr + array_bytes;
    let str_end = base_addr + used_bytes;
    let items = buf.as_ptr() as *const PDH_FMT_COUNTERVALUE_ITEM_W;
    let mut out = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        // SAFETY: `buf` is u64-aligned (>= alignment of PDH_FMT_COUNTERVALUE_ITEM_W) and
        // `(i + 1) * item_sz <= array_bytes <= used_bytes <= buf_bytes`.
        let it = unsafe { &*items.add(i) };
        let name = if it.szName.is_null() {
            String::new()
        } else {
            let p = it.szName.0 as usize;
            if p >= str_start && p < str_end && (p - base_addr).is_multiple_of(std::mem::align_of::<u16>()) {
                let max_u16 = (str_end - p) / 2;
                // SAFETY: `p` is u16-aligned inside `[str_start, str_end)` within `buf`.
                let wide = unsafe { std::slice::from_raw_parts(p as *const u16, max_u16) };
                if let Some(nul) = wide.iter().position(|&c| c == 0) {
                    String::from_utf16_lossy(&wide[..nul])
                } else {
                    String::new()
                }
            } else {
                String::new()
            }
        };
        // SAFETY: `FmtValue` was populated with `PDH_FMT_DOUBLE` by caller/PDH.
        let val = unsafe { it.FmtValue.Anonymous.doubleValue };
        out.push((name, val));
    }
    out
}

fn named(c: Option<isize>) -> Vec<(String, f64)> {
    let Some(c) = c else { return Vec::new() };
    unsafe {
        let mut size = 0u32;
        let mut count = 0u32;
        let _ = PdhGetFormattedCounterArrayW(c, PDH_FMT_DOUBLE, &mut size, &mut count, None);
        let Some(words) = pdh_alloc_words(size) else {
            return Vec::new();
        };
        let mut buf = vec![0u64; words];
        let mut cap = (buf.len() * 8) as u32;
        let items = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
        if PdhGetFormattedCounterArrayW(c, PDH_FMT_DOUBLE, &mut cap, &mut count, Some(items)) != 0 {
            return Vec::new();
        }
        parse_pdh_counter_array(&buf, cap, count)
    }
}

// ---------------------------------------------------------------- RAM DIMM temperatures (HWiNFO64 Shared Memory / LHM)

/// Parses an `HWiNFO_SENSORS_SHARED_MEM2` buffer with explicit bounds and overflow checks.
pub(crate) fn parse_hwinfo_ram_temps(bytes: &[u8]) -> Vec<(String, f64)> {
    const HEADER_LEN: usize = 44;
    const MIN_READING_SZ: usize = 312;
    const MAX_READINGS: usize = 4096;

    // HWiNFO_SENSORS_SHARED_MEM2 header (44 bytes):
    //  0: dwSignature ("HWiS"), 4: dwVersion, 8: dwRevision, 12: poll_time (i64),
    // 20: dwOffsetOfSensorSection, 24: dwSizeOfSensorElement, 28: dwNumSensorElements,
    // 32: dwOffsetOfReadingSection, 36: dwSizeOfReadingElement, 40: dwNumReadingElements
    if bytes.len() < HEADER_LEN || &bytes[0..4] != b"HWiS" {
        return Vec::new();
    }
    let rd_u32 = |off: usize| -> Option<u32> {
        Some(u32::from_le_bytes(bytes.get(off..off + 4)?.try_into().ok()?))
    };
    let Some(r_off) = rd_u32(32).map(|v| v as usize) else { return Vec::new() };
    let Some(r_sz) = rd_u32(36).map(|v| v as usize) else { return Vec::new() };
    let Some(r_num) = rd_u32(40).map(|v| (v as usize).min(MAX_READINGS)) else { return Vec::new() };
    if r_sz < MIN_READING_SZ || r_off < HEADER_LEN {
        return Vec::new();
    }

    let mut out = Vec::new();
    for i in 0..r_num {
        let Some(entry_off) = i.checked_mul(r_sz).and_then(|o| r_off.checked_add(o)) else { break };
        let Some(entry_end) = entry_off.checked_add(r_sz) else { break };
        let Some(entry) = bytes.get(entry_off..entry_end) else { break };

        let r_type = u32::from_le_bytes(entry[0..4].try_into().unwrap());
        if r_type != 1 {
            continue; // 1 = SENSOR_TYPE_TEMP
        }
        // szLabelOrig @ 12 (128 bytes), szLabelUser @ 140 (128 bytes), szUnit @ 268 (16 bytes), Value @ 284 (f64)
        let lbl_slice = &entry[140..268];
        let end = lbl_slice.iter().position(|&b| b == 0).unwrap_or(128);
        let lbl = String::from_utf8_lossy(&lbl_slice[..end]).trim().to_string();
        let ll = lbl.to_ascii_lowercase();
        if ll.contains("dimm") || ll.contains("spd") || ll.contains("dram") {
            let val = f64::from_le_bytes(entry[284..292].try_into().unwrap());
            if val.is_finite() && val > 5.0 && val < 125.0 {
                out.push((lbl, val));
            }
        }
    }
    out
}

fn read_hwinfo_ram_temps() -> Vec<(String, f64)> {
    use windows::Win32::System::Memory::{
        MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, VirtualQuery, FILE_MAP_READ, MEMORY_BASIC_INFORMATION,
        MEMORY_MAPPED_VIEW_ADDRESS, MEM_COMMIT, PAGE_GUARD, PAGE_NOACCESS, PAGE_PROTECTION_FLAGS,
    };

    struct HandleGuard(HANDLE);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            unsafe { let _ = CloseHandle(self.0); }
        }
    }
    struct ViewGuard(MEMORY_MAPPED_VIEW_ADDRESS);
    impl Drop for ViewGuard {
        fn drop(&mut self) {
            unsafe { let _ = UnmapViewOfFile(self.0); }
        }
    }

    let name = HSTRING::from("Global\\HWiNFO_SENS_SM2");
    let Ok(h) = (unsafe { OpenFileMappingW(FILE_MAP_READ.0, false, &name) }) else { return Vec::new() };
    let _h_guard = HandleGuard(h);
    let view = unsafe { MapViewOfFile(h, FILE_MAP_READ, 0, 0, 0) };
    if view.Value.is_null() {
        return Vec::new();
    }
    let _v_guard = ViewGuard(view);

    let mut mbi = MEMORY_BASIC_INFORMATION::default();
    let q = unsafe { VirtualQuery(Some(view.Value), &mut mbi, std::mem::size_of::<MEMORY_BASIC_INFORMATION>()) };
    if q < std::mem::size_of::<MEMORY_BASIC_INFORMATION>() {
        return Vec::new();
    }
    if mbi.State != MEM_COMMIT || (mbi.Protect & (PAGE_NOACCESS | PAGE_GUARD)) != PAGE_PROTECTION_FLAGS(0) || mbi.RegionSize < 44 {
        return Vec::new();
    }

    // HWiNFO keeps writing this memory while we read it, so a `&[u8]` over it would be undefined behaviour. Copy it
    // out with volatile reads first and parse the private copy (a torn read just fails the parser's bounds checks).
    let bytes = unsafe { copy_shared_region(view.Value as *const u8, mbi.RegionSize) };
    parse_hwinfo_ram_temps(&bytes)
}

/// Upper bound for one copy of the HWiNFO shared-memory view (the real block is well under 1 MiB).
const HWINFO_MAX_COPY: usize = 8 << 20;

/// Copies up to `HWINFO_MAX_COPY` bytes from memory another process may be writing, byte by byte with volatile
/// reads, into a Vec.
///
/// # Safety
/// `src..src+len` must be readable for the duration of the call.
pub(crate) unsafe fn copy_shared_region(src: *const u8, len: usize) -> Vec<u8> {
    let n = len.min(HWINFO_MAX_COPY);
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        out.push(std::ptr::read_volatile(src.add(i)));
    }
    out
}

#[allow(clippy::type_complexity)] // the nested type is the stored shape; an alias would only move it
fn cached_ram_temps() -> Vec<(String, f64)> {
    use std::sync::{Mutex, OnceLock};
    static CACHE: OnceLock<Mutex<(Instant, Vec<(String, f64)>)>> = OnceLock::new();
    let m = CACHE.get_or_init(|| Mutex::new((Instant::now() - Duration::from_secs(60), Vec::new())));
    if let Ok(mut g) = m.lock() {
        if g.0.elapsed() < Duration::from_secs(3) {
            return g.1.clone();
        }
        let mut v = crate::pawnio_ram::read_dimm_temps();
        if v.is_empty() {
            v = read_hwinfo_ram_temps();
        }
        g.0 = Instant::now();
        g.1 = v.clone();
        return v;
    }
    Vec::new()
}

// ---------------------------------------------------------------- processes

fn proc_name(h: HANDLE, pid: u32) -> String {
    if pid == 0 {
        return "System Idle".into();
    }
    if pid == 4 {
        return "System".into();
    }
    let mut buf = [0u16; 520];
    let mut len = buf.len() as u32;
    unsafe {
        if QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok() {
            let s = String::from_utf16_lossy(&buf[..len as usize]);
            return s.rsplit('\\').next().unwrap_or(&s).to_string();
        }
    }
    format!("pid {pid}")
}

/// Every process, largest working set first: from the process table, or process by process when Windows refuses that.
fn processes(table: &mut crate::proc_table::Table, snaps: &mut Vec<crate::sys_cpu::ProcSnap>) -> Vec<ProcMem> {
    match table.read() {
        Some((procs, s)) => {
            *snaps = s;
            procs
        }
        None => processes_one_by_one(snaps),
    }
}

#[allow(clippy::field_reassign_with_default)] // set field by field after Default; a literal would hide the layout being set
fn processes_one_by_one(snaps: &mut Vec<crate::sys_cpu::ProcSnap>) -> Vec<ProcMem> {
    let mut pids = vec![0u32; 4096];
    let mut needed = 0u32;
    unsafe {
        if !K32EnumProcesses(pids.as_mut_ptr(), (pids.len() * 4) as u32, &mut needed).as_bool() {
            return vec![];
        }
    }
    let n = (needed as usize / 4).min(pids.len());
    let mut out = Vec::with_capacity(n);
    for &pid in &pids[..n] {
        if pid == 0 {
            continue;
        }
        unsafe {
            let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { continue };
            let mut c = PROCESS_MEMORY_COUNTERS_EX::default();
            c.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
            if K32GetProcessMemoryInfo(h, &mut c as *mut _ as *mut PROCESS_MEMORY_COUNTERS, c.cb).as_bool() {
                let name = proc_name(h, pid);
                if let Some(cum) = crate::sys_cpu::process_cum(h) {
                    snaps.push(crate::sys_cpu::ProcSnap { pid, name: name.clone(), cum });
                }
                out.push(ProcMem { pid, name, working_set: c.WorkingSetSize as u64, private: c.PrivateUsage as u64, peak: c.PeakWorkingSetSize as u64 });
            }
            let _ = CloseHandle(h);
        }
    }
    out.sort_by_key(|a| std::cmp::Reverse(a.working_set));
    out
}

// ---------------------------------------------------------------- adapters

struct Adapter {
    luid: String,
    name: String,
    vendor: String,
    vram: u64,
    shared: u64,
}

fn adapters() -> Vec<Adapter> {
    let mut out = Vec::new();
    unsafe {
        let Ok(f) = CreateDXGIFactory1::<IDXGIFactory1>() else { return out };
        let mut i = 0;
        while let Ok(a) = f.EnumAdapters1(i) {
            i += 1;
            let Ok(d) = a.GetDesc1() else { continue };
            if (d.Flags & 2) != 0 {
                continue;
            }
            let name = String::from_utf16_lossy(&d.Description).trim_end_matches('\0').to_string();
            let vendor = match d.VendorId {
                0x10DE => "NVIDIA",
                0x1002 | 0x1022 => "AMD",
                0x8086 => "Intel",
                _ => "Other",
            }
            .to_string();
            out.push(Adapter { luid: format!("luid_0x{:08x}_0x{:08x}", d.AdapterLuid.HighPart as u32, d.AdapterLuid.LowPart), name, vendor, vram: d.DedicatedVideoMemory as u64, shared: d.SharedSystemMemory as u64 });
        }
    }
    out
}

#[derive(Clone, Default, Debug)]
pub(crate) struct Nv {
    pub name: String,
    pub temp: Option<f64>,
    pub power: Option<f64>,
    pub power_limit: Option<f64>,
    pub clock: Option<f64>,
    pub clock_max: Option<f64>,
    pub mem_clock: Option<f64>,
    pub fan: Option<f64>,
    pub pstate: Option<String>,
    pub pcie_link: Option<String>,
    pub pcie_max: Option<String>,
}

pub(crate) fn fmt_pcie(gen: Option<u64>, width: Option<u64>) -> Option<String> {
    let (g, w) = (gen?, width?);
    if g == 0 || w == 0 {
        return None;
    }
    Some(format!("PCIe {g}.0 ×{w}"))
}

fn nvidia_smi() -> Vec<Nv> {
    let q = "name,temperature.gpu,power.draw,power.limit,clocks.sm,clocks.max.sm,clocks.mem,fan.speed,pstate,pcie.link.gen.current,pcie.link.width.current,pcie.link.gen.max,pcie.link.width.max";
    // By full path from System32 (where NVIDIA's driver installs it), never through PATH: MapIO runs elevated.
    let exe = crate::winapi::system_path("nvidia-smi.exe");
    if !exe.is_file() {
        return vec![];
    }
    let mut cmd = Command::new(&exe);
    cmd.args([&format!("--query-gpu={q}"), "--format=csv,noheader,nounits"]).stdin(Stdio::null()).creation_flags(CREATE_NO_WINDOW);
    let Some(out) = crate::winapi::output_within(&mut cmd, Duration::from_secs(10)) else { return vec![] };
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split(',').map(|s| s.trim()).collect();
            if f.len() < 9 {
                return None;
            }
            let num = |s: &str| s.parse::<f64>().ok();
            let u = |i: usize| f.get(i).and_then(|s| s.parse::<u64>().ok());
            Some(Nv {
                name: f[0].to_string(),
                temp: num(f[1]),
                power: num(f[2]),
                power_limit: num(f[3]),
                clock: num(f[4]),
                clock_max: num(f[5]),
                mem_clock: num(f[6]),
                fan: num(f[7]),
                pstate: Some(f[8].to_string()),
                pcie_link: fmt_pcie(u(9), u(10)),
                pcie_max: fmt_pcie(u(11), u(12)),
            })
        })
        .collect()
}

/// One-shot PnP PCIe link fallback for non-NVIDIA GPUs (AMD/Intel).
#[allow(clippy::type_complexity)] // the nested type is the stored shape; an alias would only move it
fn pnp_gpu_links() -> &'static HashMap<String, (Option<String>, Option<String>)> {
    use std::sync::OnceLock;
    static CACHE: OnceLock<HashMap<String, (Option<String>, Option<String>)>> = OnceLock::new();
    CACHE.get_or_init(|| {
        let script = r#"
$ErrorActionPreference='SilentlyContinue'
$res = @()
Get-PnpDevice -Class Display -Status OK | ForEach-Object {
  $id = $_.InstanceId
  $cs = (Get-PnpDeviceProperty -InstanceId $id -KeyName 'DEVPKEY_PciDevice_CurrentLinkSpeed').Data
  $cw = (Get-PnpDeviceProperty -InstanceId $id -KeyName 'DEVPKEY_PciDevice_CurrentLinkWidth').Data
  $ms = (Get-PnpDeviceProperty -InstanceId $id -KeyName 'DEVPKEY_PciDevice_MaxLinkSpeed').Data
  $mw = (Get-PnpDeviceProperty -InstanceId $id -KeyName 'DEVPKEY_PciDevice_MaxLinkWidth').Data
  $res += [PSCustomObject]@{ name="$($_.FriendlyName)"; cs=$cs; cw=$cw; ms=$ms; mw=$mw }
}
$res | ConvertTo-Json -Compress
"#;
        let Some(out) = crate::winapi::output_within(crate::winapi::powershell().args(["-NoProfile", "-NonInteractive", "-Command", script]), Duration::from_secs(30)) else {
            return HashMap::new();
        };
        let text = String::from_utf8_lossy(&out.stdout);
        let Ok(val) = serde_json::from_str::<serde_json::Value>(text.trim()) else {
            return HashMap::new();
        };
        let items: Vec<&serde_json::Value> = match &val {
            serde_json::Value::Array(a) => a.iter().collect(),
            serde_json::Value::Object(_) => vec![&val],
            _ => Vec::new(),
        };
        let mut map = HashMap::new();
        for it in items {
            let name = it.get("name").and_then(|v| v.as_str()).unwrap_or("").to_ascii_lowercase();
            if name.is_empty() {
                continue;
            }
            let cur = fmt_pcie(it.get("cs").and_then(|v| v.as_u64()), it.get("cw").and_then(|v| v.as_u64()));
            let max = fmt_pcie(it.get("ms").and_then(|v| v.as_u64()), it.get("mw").and_then(|v| v.as_u64()));
            if cur.is_some() || max.is_some() {
                map.insert(name, (cur, max));
            }
        }
        map
    })
}

// ---------------------------------------------------------------- the sampler

struct Counters {
    q: Query,
    standby_n: Option<isize>,
    standby_r: Option<isize>,
    standby_c: Option<isize>,
    modified: Option<isize>,
    free: Option<isize>,
    cache: Option<isize>,
    nonpaged: Option<isize>,
    paged: Option<isize>,
    pages: Option<isize>,
    faults: Option<isize>,
    gpu_eng: Option<isize>,
    gpu_ded: Option<isize>,
    gpu_sh: Option<isize>,
    gpu_pded: Option<isize>,
    gpu_psh: Option<isize>,
}

fn counters() -> Option<Counters> {
    let q = Query::open()?;
    let c = Counters {
        standby_n: q.add("\\Memory\\Standby Cache Normal Priority Bytes"),
        standby_r: q.add("\\Memory\\Standby Cache Reserve Bytes"),
        standby_c: q.add("\\Memory\\Standby Cache Core Bytes"),
        modified: q.add("\\Memory\\Modified Page List Bytes"),
        free: q.add("\\Memory\\Free & Zero Page List Bytes"),
        cache: q.add("\\Memory\\Cache Bytes"),
        nonpaged: q.add("\\Memory\\Pool Nonpaged Bytes"),
        paged: q.add("\\Memory\\Pool Paged Bytes"),
        pages: q.add("\\Memory\\Pages/sec"),
        faults: q.add("\\Memory\\Page Faults/sec"),
        gpu_eng: q.add("\\GPU Engine(*)\\Utilization Percentage"),
        gpu_ded: q.add("\\GPU Adapter Memory(*)\\Dedicated Usage"),
        gpu_sh: q.add("\\GPU Adapter Memory(*)\\Shared Usage"),
        gpu_pded: q.add("\\GPU Process Memory(*)\\Dedicated Usage"),
        gpu_psh: q.add("\\GPU Process Memory(*)\\Shared Usage"),
        q,
    };
    c.q.collect();
    Some(c)
}

/// "pid_1234_luid_0x00000000_0x0000abcd_phys_0_eng_3_engtype_3D" -> (pid, luid, eng index, type)
fn parse_engine(n: &str) -> Option<(u32, String, u32, String)> {
    let pid = n.strip_prefix("pid_")?.split('_').next()?.parse().ok()?;
    let li = n.find("luid_")?;
    let luid: String = n[li..].split('_').take(3).collect::<Vec<_>>().join("_").to_lowercase();
    let ei = n.find("_eng_")? + 5;
    let eng: u32 = n[ei..].split('_').next()?.parse().ok()?;
    let ti = n.find("_engtype_")? + 9;
    Some((pid, luid, eng, n[ti..].to_string()))
}
fn parse_mem(n: &str) -> Option<(u32, String)> {
    let pid = n.strip_prefix("pid_")?.split('_').next()?.parse().ok()?;
    let li = n.find("luid_")?;
    Some((pid, n[li..].split('_').take(3).collect::<Vec<_>>().join("_").to_lowercase()))
}
fn adapter_luid(n: &str) -> Option<String> {
    let li = n.find("luid_")?;
    Some(n[li..].split('_').take(3).collect::<Vec<_>>().join("_").to_lowercase())
}

/// The few readings the memory and graphics alerts need, once a second while the window cannot be seen.
struct AlertCounters {
    q: Query,
    ded: Option<isize>,
}

impl AlertCounters {
    fn open() -> Option<AlertCounters> {
        let q = Query::open()?;
        let ded = q.add("\\GPU Adapter Memory(*)\\Dedicated Usage");
        Some(AlertCounters { q, ded })
    }

    fn read(&self, ads: &[Adapter], nv: &[Nv], table: &mut crate::proc_table::Table) -> crate::background::Reading {
        self.q.collect();
        let mut ded: HashMap<String, f64> = HashMap::new();
        for (n, v) in named(self.ded) {
            if let Some(l) = adapter_luid(&n) {
                ded.insert(l, v);
            }
        }
        let mut cards = nv.iter();
        let gpus = ads
            .iter()
            .map(|a| crate::background::GpuReading {
                luid: a.luid.clone(),
                name: a.name.clone(),
                used: ded.get(&a.luid).copied().unwrap_or(0.0) as u64,
                total: a.vram,
                temp_c: if a.vendor == "NVIDIA" { cards.next().and_then(|n| n.temp) } else { None },
            })
            .collect();
        let mut m = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        let known = unsafe { GlobalMemoryStatusEx(&mut m) }.is_ok();
        let mut procs: HashMap<String, u64> = HashMap::new();
        for p in processes(table, &mut Vec::new()).into_iter().take(PROCS_SHOWN) {
            *procs.entry(p.name).or_default() += p.working_set;
        }
        crate::background::Reading {
            t: unix_ms(),
            ram_used: if known { m.ullTotalPhys.saturating_sub(m.ullAvailPhys) } else { 0 },
            ram_total: if known { m.ullTotalPhys } else { 0 },
            gpus,
            procs,
        }
    }
}

/// How many processes a frame lists, largest working set first. The growth alert judges the same ones.
const PROCS_SHOWN: usize = 80;

fn unix_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// What the alerts need from a full frame, so the minute before the window was hidden counts too.
fn reading_of(f: &SysFrame) -> crate::background::Reading {
    let mut procs: HashMap<String, u64> = HashMap::new();
    for p in &f.procs {
        *procs.entry(p.name.clone()).or_default() += p.working_set;
    }
    crate::background::Reading {
        t: f.t,
        ram_used: f.ram.in_use,
        ram_total: f.ram.total,
        gpus: f.gpus.iter().map(|g| crate::background::GpuReading { luid: g.luid.clone(), name: g.name.clone(), used: g.dedicated_used, total: g.vram_total, temp_c: g.temp_c }).collect(),
        procs,
    }
}

fn sample(c: &Counters, ads: &[Adapter], nv: &[Nv], table: &mut crate::proc_table::Table, prev_pids: &mut HashMap<u32, String>, cpu_st: &mut crate::sys_cpu::State) -> SysFrame {
    c.q.collect();
    let mut ram = Ram::default();
    unsafe {
        let mut m = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        if GlobalMemoryStatusEx(&mut m).is_ok() {
            ram.total = m.ullTotalPhys;
            ram.available = m.ullAvailPhys;
            ram.in_use = m.ullTotalPhys.saturating_sub(m.ullAvailPhys);
        }
        let mut p = PERFORMANCE_INFORMATION { cb: std::mem::size_of::<PERFORMANCE_INFORMATION>() as u32, ..Default::default() };
        if GetPerformanceInfo(&mut p, p.cb).is_ok() {
            let ps = p.PageSize as u64;
            ram.commit = p.CommitTotal as u64 * ps;
            ram.commit_limit = p.CommitLimit as u64 * ps;
            ram.commit_peak = p.CommitPeak as u64 * ps;
            ram.processes = p.ProcessCount;
            ram.threads = p.ThreadCount;
            ram.handles = p.HandleCount;
        }
    }
    ram.standby = (one(c.standby_n) + one(c.standby_r) + one(c.standby_c)) as u64;
    ram.modified = one(c.modified) as u64;
    ram.free = one(c.free) as u64;
    ram.system_cache = one(c.cache) as u64;
    ram.kernel_nonpaged = one(c.nonpaged) as u64;
    ram.kernel_paged = one(c.paged) as u64;
    ram.pages_per_s = one(c.pages);
    ram.faults_per_s = one(c.faults);
    let dimms = cached_ram_temps();
    if !dimms.is_empty() {
        let sum: f64 = dimms.iter().map(|(_, t)| *t).sum();
        ram.temp_c = Some(sum / dimms.len() as f64);
        ram.dimm_temps = dimms;
    }

    let mut snaps = Vec::new();
    let procs = processes(table, &mut snaps);
    let (cpu, proc_io, _machine_ticks) = cpu_st.tick(crate::sys_cpu::system_totals(), &snaps);
    ram.compressed = procs.iter().find(|p| p.name.eq_ignore_ascii_case("Memory Compression")).map(|p| p.working_set).unwrap_or(0);
    for p in &procs {
        prev_pids.entry(p.pid).or_insert_with(|| p.name.clone());
    }

    // ---- GPU
    let mut gpus: Vec<Gpu> = ads
        .iter()
        .map(|a| Gpu { luid: a.luid.clone(), name: a.name.clone(), vendor: a.vendor.clone(), vram_total: a.vram, shared_total: a.shared, ..Default::default() })
        .collect();
    // engine utilization: sum over processes per (adapter, engine index, type); an engine type's load is its busiest engine
    let mut per_eng: HashMap<(String, String, u32), f64> = HashMap::new();
    let mut per_proc: HashMap<(String, u32), HashMap<String, f64>> = HashMap::new();
    for (n, v) in named(c.gpu_eng) {
        if let Some((pid, luid, eng, ty)) = parse_engine(&n) {
            *per_eng.entry((luid.clone(), ty.clone(), eng)).or_default() += v;
            *per_proc.entry((luid, pid)).or_default().entry(ty).or_default() += v;
        }
    }
    let mut ded: HashMap<String, f64> = HashMap::new();
    for (n, v) in named(c.gpu_ded) {
        if let Some(l) = adapter_luid(&n) {
            ded.insert(l, v);
        }
    }
    let mut shr: HashMap<String, f64> = HashMap::new();
    for (n, v) in named(c.gpu_sh) {
        if let Some(l) = adapter_luid(&n) {
            shr.insert(l, v);
        }
    }
    let mut pm: HashMap<(String, u32), (u64, u64)> = HashMap::new();
    for (n, v) in named(c.gpu_pded) {
        if let Some((pid, l)) = parse_mem(&n) {
            pm.entry((l, pid)).or_default().0 = v as u64;
        }
    }
    for (n, v) in named(c.gpu_psh) {
        if let Some((pid, l)) = parse_mem(&n) {
            pm.entry((l, pid)).or_default().1 = v as u64;
        }
    }
    let name_of = |pid: u32| prev_pids.get(&pid).cloned().unwrap_or_else(|| format!("pid {pid}"));
    let mut nvi = 0usize;
    for g in gpus.iter_mut() {
        g.dedicated_used = ded.get(&g.luid).copied().unwrap_or(0.0) as u64;
        g.shared_used = shr.get(&g.luid).copied().unwrap_or(0.0) as u64;
        let mut by_type: HashMap<String, f64> = HashMap::new();
        for ((l, ty, _), v) in &per_eng {
            if *l == g.luid {
                let e = by_type.entry(ty.clone()).or_default();
                *e = e.max(*v);
            }
        }
        let mut engs: Vec<GpuEngine> = by_type.into_iter().map(|(kind, util)| GpuEngine { kind, util: util.min(100.0) }).collect();
        engs.sort_by(|a, b| b.util.partial_cmp(&a.util).unwrap_or(std::cmp::Ordering::Equal));
        g.engines = engs;
        let mut gp: HashMap<u32, GpuProc> = HashMap::new();
        for ((l, pid), types) in &per_proc {
            if *l != g.luid {
                continue;
            }
            let (ty, util) = types.iter().max_by(|a, b| a.1.partial_cmp(b.1).unwrap_or(std::cmp::Ordering::Equal)).map(|(k, v)| (k.clone(), *v)).unwrap_or_default();
            gp.insert(*pid, GpuProc { pid: *pid, name: name_of(*pid), util: util.min(100.0), dedicated: 0, shared: 0, engine: ty });
        }
        for ((l, pid), (d, s)) in &pm {
            if *l != g.luid {
                continue;
            }
            let e = gp.entry(*pid).or_insert_with(|| GpuProc { pid: *pid, name: name_of(*pid), util: 0.0, dedicated: 0, shared: 0, engine: String::new() });
            e.dedicated = *d;
            e.shared = *s;
        }
        let mut v: Vec<GpuProc> = gp.into_values().filter(|p| p.util > 0.0 || p.dedicated > 0 || p.shared > 0).collect();
        v.sort_by(|a, b| (b.dedicated + b.shared).cmp(&(a.dedicated + a.shared)).then(b.util.partial_cmp(&a.util).unwrap_or(std::cmp::Ordering::Equal)));
        v.truncate(40);
        g.procs = v;
        if g.vendor == "NVIDIA" {
            if let Some(n) = nv.get(nvi) {
                g.temp_c = n.temp;
                g.power_w = n.power;
                g.power_limit_w = n.power_limit;
                g.clock_mhz = n.clock;
                g.clock_max_mhz = n.clock_max;
                g.mem_clock_mhz = n.mem_clock;
                g.fan_pct = n.fan;
                g.pstate = n.pstate.clone();
                g.pcie_link = n.pcie_link.clone();
                g.pcie_max = n.pcie_max.clone();
                if g.name.is_empty() {
                    g.name = n.name.clone();
                }
            }
            nvi += 1;
        }
        if g.pcie_link.is_none() && !g.name.is_empty() {
            if let Some((cur, max)) = pnp_gpu_links().get(&g.name.to_ascii_lowercase()) {
                g.pcie_link = cur.clone();
                g.pcie_max = max.clone();
            }
        }
    }
    SysFrame { t: unix_ms(), ram, procs: procs.into_iter().take(PROCS_SHOWN).collect(), gpus, cpu, proc_io }
}

/// Starts the sampler. `emit` receives a frame every second, or every `background::SLOW` while the window cannot be seen.
/// In that time the memory and graphics alerts are still judged every second, and `alert` receives the active ones.
pub fn spawn(emit: impl Fn(SysFrame) + Send + 'static, alert: impl Fn(Vec<crate::background::ActiveAlert>) + Send + 'static) {
    let nv: Arc<Mutex<Vec<Nv>>> = Arc::new(Mutex::new(Vec::new()));
    let nv2 = nv.clone();
    let _ = std::thread::Builder::new().name("mapio-nvsmi".into()).spawn(move || {
        let mut lib = None;
        loop {
            if crate::quiet::active() { std::thread::sleep(Duration::from_millis(500)); continue; } // no helper process during a benchmark
            lib = lib.or_else(crate::nvml::Nvml::open);
            let read = lib.as_ref().and_then(|l| l.read());
            if read.is_none() {
                lib = None; // the driver went away (an update): open it again next time
            }
            *nv2.lock() = read.unwrap_or_else(nvidia_smi);
            std::thread::sleep(Duration::from_secs(2));
        }
    });
    let _ = std::thread::Builder::new().name("mapio-sysmon".into()).spawn(move || {
        let Some(c) = counters() else { return };
        let ads = adapters();
        let mut names: HashMap<u32, String> = HashMap::new();
        let mut last = Instant::now();
        let mut last_full: Option<Instant> = None;
        let mut cpu_st = crate::sys_cpu::State::default();
        let mut table = crate::proc_table::Table::default();
        let mut few: Option<AlertCounters> = None;
        // The last minute (and a little more) of what the alerts judge.
        let mut minute: std::collections::VecDeque<crate::background::Reading> = Default::default();
        loop {
            std::thread::sleep(Duration::from_millis(1000).saturating_sub(last.elapsed().min(Duration::from_millis(900))));
            last = Instant::now();
            if crate::quiet::active() { continue; } // a benchmark is measuring: no sampling
            let n = nv.lock().clone();
            let hidden = crate::background::active();
            if !hidden || last_full.is_none_or(|t| t.elapsed() >= crate::background::SLOW) {
                last_full = Some(last);
                if names.len() > 20_000 {
                    names.clear();
                }
                let f = sample(&c, &ads, &n, &mut table, &mut names, &mut cpu_st);
                minute.push_back(reading_of(&f));
                emit(f);
            } else if crate::background::alerts().enabled {
                few = few.or_else(AlertCounters::open);
                if let Some(k) = &few {
                    minute.push_back(k.read(&ads, &n, &mut table));
                }
            } else {
                continue;
            }
            while minute.len() > 90 {
                minute.pop_front();
            }
            if hidden {
                let active = crate::background::evaluate(minute.make_contiguous(), &crate::background::alerts());
                if !active.is_empty() {
                    alert(active);
                }
            }
        }
    });
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    #[ignore = "compares NVML with nvidia-smi on this host: needs an NVIDIA card and driver"]
    fn nvml_reads_what_nvidia_smi_shows() {
        let smi = nvidia_smi();
        let t = Instant::now();
        let lib = crate::nvml::Nvml::open().expect("nvml.dll");
        let opened = t.elapsed();
        let t = Instant::now();
        let got = lib.read().expect("cards");
        println!("open {opened:?}, read {:?}\n{got:?}\n{smi:?}", t.elapsed());
        assert_eq!(got.len(), smi.len());
        for (a, b) in got.iter().zip(&smi) {
            assert_eq!((&a.name, &a.pcie_max, a.power_limit, a.clock_max), (&b.name, &b.pcie_max, b.power_limit, b.clock_max));
            assert_eq!((a.temp.is_some(), a.power.is_some(), a.clock.is_some(), a.mem_clock.is_some(), a.fan.is_some(), a.pstate.is_some()), (b.temp.is_some(), b.power.is_some(), b.clock.is_some(), b.mem_clock.is_some(), b.fan.is_some(), b.pstate.is_some()));
            assert!((a.temp.unwrap_or(0.0) - b.temp.unwrap_or(0.0)).abs() <= 5.0);
        }
    }

    #[test]
    #[ignore = "times the parts of one system sample on this host: needs the live counters"]
    fn cost_of_each_part() {
        let time = |what: &str, f: &mut dyn FnMut()| {
            f();
            let t = Instant::now();
            for _ in 0..20 { f(); }
            println!("{what:<34} {:.2} ms", t.elapsed().as_secs_f64() * 1000.0 / 20.0);
        };
        let c = counters().expect("counters");
        let ads = adapters();
        let (mut table, mut names, mut st) = (crate::proc_table::Table::default(), HashMap::new(), crate::sys_cpu::State::default());
        time("whole frame", &mut || { sample(&c, &ads, &[], &mut table, &mut names, &mut st); });
        time("collect all counters", &mut || c.q.collect());
        time("format graphics engines", &mut || { named(c.gpu_eng); });
        time("format graphics memory", &mut || { named(c.gpu_pded); named(c.gpu_psh); named(c.gpu_ded); named(c.gpu_sh); });
        time("processes, one table", &mut || { table.read(); });
        time("processes, one by one", &mut || { processes_one_by_one(&mut Vec::new()); });
        time("memory module temperatures", &mut || { crate::pawnio_ram::read_dimm_temps(); read_hwinfo_ram_temps(); });
        let k = AlertCounters::open().unwrap();
        time("alert reading", &mut || { k.read(&ads, &[], &mut table); });
    }

    #[test]
    #[ignore = "reads live Windows GPU performance counters and nvidia-smi on this host: needs the real counters and driver"]
    fn sysmon_smoke() {
        let c = counters().expect("counters");
        let ads = adapters();
        let nv = nvidia_smi();
        println!("gpu counters present: eng {} ded {} sh {} pded {} psh {}", c.gpu_eng.is_some(), c.gpu_ded.is_some(), c.gpu_sh.is_some(), c.gpu_pded.is_some(), c.gpu_psh.is_some());
        c.q.collect();
        std::thread::sleep(Duration::from_millis(500));
        c.q.collect();
        println!("engine instances: {}  sample: {:?}", named(c.gpu_eng).len(), named(c.gpu_eng).into_iter().filter(|x| x.1 > 0.0).take(3).collect::<Vec<_>>());
        for a in &ads { println!("adapter {} {}", a.name, a.luid); }
        let mut set = std::collections::BTreeSet::new();
        for (n, _) in named(c.gpu_eng) { if let Some(l) = adapter_luid(&n) { set.insert(l); } }
        println!("pdh luids {:?}", set);
        let mut names = HashMap::new();
        let _ = sample(&c, &ads, &nv, &mut crate::proc_table::Table::default(), &mut names, &mut crate::sys_cpu::State::default());
        std::thread::sleep(Duration::from_millis(1100));
        let f = sample(&c, &ads, &nv, &mut crate::proc_table::Table::default(), &mut names, &mut crate::sys_cpu::State::default());
        let g = |b: u64| b as f64 / 1e9;
        println!("RAM total {:.1} GB in use {:.1} standby {:.1} modified {:.2} free {:.1} commit {:.1}/{:.1} compressed {:.2} cache {:.1} nonpaged {:.2} paged {:.2} procs {} threads {} handles {} faults/s {:.0}", g(f.ram.total), g(f.ram.in_use), g(f.ram.standby), g(f.ram.modified), g(f.ram.free), g(f.ram.commit), g(f.ram.commit_limit), g(f.ram.compressed), g(f.ram.system_cache), g(f.ram.kernel_nonpaged), g(f.ram.kernel_paged), f.ram.processes, f.ram.threads, f.ram.handles, f.ram.faults_per_s);
        for p in f.procs.iter().take(6) {
            println!("  {:<28} ws {:.2} GB private {:.2} GB", p.name, g(p.working_set), g(p.private));
        }
        for gpu in &f.gpus {
            println!("GPU {} [{}] vram {:.1} GB used {:.2} shared {:.2} temp {:?} power {:?} clock {:?}", gpu.name, gpu.vendor, g(gpu.vram_total), g(gpu.dedicated_used), g(gpu.shared_used), gpu.temp_c, gpu.power_w, gpu.clock_mhz);
            for e in &gpu.engines {
                println!("    engine {:<14} {:.1}%", e.kind, e.util);
            }
            for p in gpu.procs.iter().take(5) {
                println!("    {:<24} vram {:.2} GB shared {:.2} util {:.1}% {}", p.name, g(p.dedicated), g(p.shared), p.util, p.engine);
            }
        }
        assert!(f.ram.total > 0);
    }

    #[test]
    fn shared_region_copy_is_exact_bounded_and_parses() {
        let buf = make_hwinfo_buf(44, 313, 1, &[(1, "DRAM Temp", 36.0)]);
        let copy = unsafe { copy_shared_region(buf.as_ptr(), buf.len()) };
        assert_eq!(copy, buf);
        assert_eq!(parse_hwinfo_ram_temps(&copy), vec![("DRAM Temp".to_string(), 36.0)]);
        let big = vec![7u8; HWINFO_MAX_COPY + 100];
        assert_eq!(unsafe { copy_shared_region(big.as_ptr(), big.len()) }.len(), HWINFO_MAX_COPY);
        assert!(unsafe { copy_shared_region(buf.as_ptr(), 0) }.is_empty());
    }

    fn make_hwinfo_buf(r_off: u32, r_sz: u32, r_num: u32, entries: &[(u32, &str, f64)]) -> Vec<u8> {
        let entry_sz = (r_sz as usize).max(312);
        let total = (r_off as usize).max(44) + entries.len() * entry_sz;
        let mut buf = vec![0u8; total];
        buf[0..4].copy_from_slice(b"HWiS");
        buf[32..36].copy_from_slice(&r_off.to_le_bytes());
        buf[36..40].copy_from_slice(&r_sz.to_le_bytes());
        buf[40..44].copy_from_slice(&r_num.to_le_bytes());
        for (i, (rtype, label, val)) in entries.iter().enumerate() {
            let base = r_off as usize + i * entry_sz;
            buf[base..base + 4].copy_from_slice(&rtype.to_le_bytes());
            let lb = label.as_bytes();
            let n = lb.len().min(127);
            buf[base + 140..base + 140 + n].copy_from_slice(&lb[..n]);
            buf[base + 284..base + 292].copy_from_slice(&val.to_le_bytes());
        }
        buf
    }

    #[test]
    fn hwinfo_parser_handles_valid_truncated_oversized_misaligned_and_hostile() {
        // Valid DIMM/SPD/DRAM sensors, plus non-temp, non-RAM, and out-of-range values.
        let valid = make_hwinfo_buf(
            44,
            312,
            5,
            &[
                (1, "DIMM #1 Temperature", 41.5),
                (1, "SPD Hub #2", 38.25),
                (2, "DIMM Voltage", 40.0),       // not temp
                (1, "CPU Package", 65.0),        // not RAM
                (1, "DRAM Sensor", f64::NAN),    // invalid float
            ],
        );
        let parsed = parse_hwinfo_ram_temps(&valid);
        assert_eq!(parsed, vec![("DIMM #1 Temperature".to_string(), 41.5), ("SPD Hub #2".to_string(), 38.25)]);

        // Misaligned backing slice (offset +1 in a larger allocation) and unaligned r_off = 45.
        let mut unaligned_backing = vec![0xAAu8; 1 + valid.len()];
        unaligned_backing[1..].copy_from_slice(&valid);
        assert_eq!(parse_hwinfo_ram_temps(&unaligned_backing[1..]), parsed);

        let odd_off = make_hwinfo_buf(45, 313, 1, &[(1, "DRAM Temp", 36.0)]);
        assert_eq!(parse_hwinfo_ram_temps(&odd_off), vec![("DRAM Temp".to_string(), 36.0)]);

        // Truncated headers (< 44 bytes).
        for len in [0usize, 3, 4, 39, 43] {
            assert!(parse_hwinfo_ram_temps(&valid[..len]).is_empty(), "len={len}");
        }

        // Wrong signature.
        let mut bad_sig = valid.clone();
        bad_sig[0..4].copy_from_slice(b"NOPE");
        assert!(parse_hwinfo_ram_temps(&bad_sig).is_empty());

        // Oversized r_num claiming more entries than bytes available (truncated mid-second entry).
        let truncated_entry = &valid[..44 + 312 + 100];
        let partial = parse_hwinfo_ram_temps(truncated_entry);
        assert_eq!(partial, vec![("DIMM #1 Temperature".to_string(), 41.5)]);

        // Hostile headers: u32::MAX offset/size/count, overlapping header (r_off < 44), tiny r_sz.
        for (r_off, r_sz, r_num) in [
            (u32::MAX, 312, 1),
            (44, u32::MAX, 2),
            (44, 312, u32::MAX),
            (16, 312, 1),
            (44, 311, 1),
            (0, 312, 1),
        ] {
            let mut hostile = vec![0u8; 512];
            hostile[0..4].copy_from_slice(b"HWiS");
            hostile[32..36].copy_from_slice(&r_off.to_le_bytes());
            hostile[36..40].copy_from_slice(&r_sz.to_le_bytes());
            hostile[40..44].copy_from_slice(&r_num.to_le_bytes());
            assert!(parse_hwinfo_ram_temps(&hostile).is_empty(), "hostile ({r_off}, {r_sz}, {r_num})");
        }

        // Non-nul-terminated, non-UTF8 label in valid entry.
        let mut non_nul = make_hwinfo_buf(44, 312, 1, &[(1, "", 45.0)]);
        non_nul[44 + 140..44 + 268].fill(0xFF);
        non_nul[44 + 140..44 + 144].copy_from_slice(b"DIMM");
        let got = parse_hwinfo_ram_temps(&non_nul);
        assert_eq!(got.len(), 1);
        assert!(got[0].0.starts_with("DIMM"));
    }

    #[allow(clippy::field_reassign_with_default)] // set field by field after Default; a literal would hide the layout being set
    pub(crate) fn mock_pdh_buffer(entries: &[(&str, f64)]) -> (Vec<u64>, u32, u32) {
        let item_sz = std::mem::size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>();
        let arr_bytes = entries.len() * item_sz;
        let str_bytes: usize = entries.iter().map(|(s, _)| (s.encode_utf16().count() + 1) * 2).sum();
        let total_bytes = arr_bytes + str_bytes;
        let mut buf = vec![0u64; total_bytes.div_ceil(8)];
        let base = buf.as_mut_ptr() as *mut u8;
        let mut str_off = arr_bytes;
        for (i, (name, val)) in entries.iter().enumerate() {
            let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
            unsafe {
                let dst_str = base.add(str_off) as *mut u16;
                std::ptr::copy_nonoverlapping(wide.as_ptr(), dst_str, wide.len());
                let item_ptr = (base as *mut PDH_FMT_COUNTERVALUE_ITEM_W).add(i);
                let mut item = PDH_FMT_COUNTERVALUE_ITEM_W::default();
                item.szName = PWSTR(dst_str);
                item.FmtValue.Anonymous.doubleValue = *val;
                std::ptr::write(item_ptr, item);
            }
            str_off += wide.len() * 2;
        }
        (buf, total_bytes as u32, entries.len() as u32)
    }

    #[test]
    fn pdh_buffer_bounds_and_hostile_cases() {
        assert_eq!(pdh_alloc_words(0), None);
        assert_eq!(pdh_alloc_words(u32::MAX), None);
        assert_eq!(pdh_alloc_words(17 * 1024 * 1024), None);
        assert!(pdh_alloc_words(64).is_some());

        let (buf, size, count) = mock_pdh_buffer(&[("pid_12_eng_0", 42.5), ("_Total", 99.0)]);
        assert_eq!(
            parse_pdh_counter_array(&buf, size, count),
            vec![("pid_12_eng_0".to_string(), 42.5), ("_Total".to_string(), 99.0)]
        );

        // Count exceeds buffer capacity or reported_size -> fail closed (empty).
        assert!(parse_pdh_counter_array(&buf, size, count + 2).is_empty());
        assert!(parse_pdh_counter_array(&buf, size, u32::MAX).is_empty());
        assert!(parse_pdh_counter_array(&buf, 8, count).is_empty());
        assert!(parse_pdh_counter_array(&[], size, count).is_empty());

        // Hostile szName pointer outside buffer must not dereference OOB.
        let (mut bad_ptr_buf, size, count) = mock_pdh_buffer(&[("ok", 1.0)]);
        unsafe {
            let item_ptr = bad_ptr_buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
            (*item_ptr).szName = PWSTR(0x1000usize as *mut u16);
        }
        let res = parse_pdh_counter_array(&bad_ptr_buf, size, count);
        assert_eq!(res, vec![(String::new(), 1.0)]);

        // Unterminated string before reported_size end must not read past buffer.
        let (mut no_nul_buf, size, count) = mock_pdh_buffer(&[("abcd", 2.0)]);
        let item_sz = std::mem::size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>();
        // Shrink reported_size to cut off the NUL terminator.
        let cut_size = (item_sz + 4) as u32;
        let res2 = parse_pdh_counter_array(&no_nul_buf, cut_size.min(size), count);
        assert_eq!(res2, vec![(String::new(), 2.0)]);
        let _ = &mut no_nul_buf;
    }
}

/// Programs that must never be ended from here: ending them crashes Windows, logs the user out, or takes down
/// services and the desktop shell with them (one "End all" of svchost.exe ends every Windows service host).
pub const PROTECTED: &[&str] = &[
    "system",
    "system idle",
    "registry",
    "smss.exe",
    "csrss.exe",
    "wininit.exe",
    "winlogon.exe",
    "services.exe",
    "lsass.exe",
    "lsaiso.exe",
    "svchost.exe",
    "dwm.exe",
    "fontdrvhost.exe",
    "explorer.exe",
    "sihost.exe",
    "ctfmon.exe",
    "taskhostw.exe",
    "memory compression",
    "secure system",
    "mapio.exe",
];

/// True when `name` may never be ended from MapIO: on the protected list, or a name MapIO could not read ("pid N"),
/// which would turn the name check into a pid-only check.
pub fn is_protected(name: &str) -> bool {
    let n = name.trim();
    n.is_empty() || n.to_ascii_lowercase().starts_with("pid ") || PROTECTED.iter().any(|p| p.eq_ignore_ascii_case(n))
}

/// Ends one process on the user's request (the UI asks first). `expected` is the name the user saw; if the pid now
/// belongs to something else (pids get reused) nothing happens. Processes Windows marks critical (ending one stops
/// the PC with a bugcheck) are refused whatever their name.
pub fn end_process(pid: u32, expected: &str) -> Result<(), String> {
    use windows::Win32::Foundation::BOOL;
    use windows::Win32::System::Threading::{IsProcessCritical, TerminateProcess, PROCESS_QUERY_LIMITED_INFORMATION as Q, PROCESS_TERMINATE};
    if pid == 0 || pid == 4 || pid == std::process::id() {
        return Err("That process cannot be ended from here.".into());
    }
    if is_protected(expected) {
        return Err(format!("{expected} is part of Windows or MapIO itself (or its name is unknown); ending it could crash Windows or log you out."));
    }
    unsafe {
        let h = OpenProcess(PROCESS_TERMINATE | Q, false, pid).map_err(|e| format!("Windows refused access to pid {pid}: {e}. Run MapIO as administrator."))?;
        let now = proc_name(h, pid);
        if !now.eq_ignore_ascii_case(expected) || is_protected(&now) {
            let _ = CloseHandle(h);
            return Err(format!("Pid {pid} is now {now}, not {expected}. Nothing was ended."));
        }
        let mut critical = BOOL(0);
        if IsProcessCritical(h, &mut critical).is_err() || critical.as_bool() {
            let _ = CloseHandle(h);
            return Err(format!("{expected} (pid {pid}) is a critical Windows process (or Windows would not say); ending it would stop the PC. Nothing was ended."));
        }
        let r = TerminateProcess(h, 1);
        let _ = CloseHandle(h);
        r.map_err(|e| format!("Could not end {expected} (pid {pid}): {e}"))
    }
}

#[cfg(test)]
mod end_tests {
    use super::*;

    #[test]
    fn ends_a_process_only_when_name_matches() {
        let mut child = Command::new("ping").args(["-n", "60", "127.0.0.1"]).stdout(Stdio::null()).creation_flags(CREATE_NO_WINDOW).spawn().expect("spawn ping");
        let pid = child.id();
        assert!(end_process(pid, "chrome.exe").is_err(), "wrong name must be refused");
        assert!(child.try_wait().unwrap().is_none(), "still running after a refused end");
        assert!(end_process(pid, "csrss.exe").is_err(), "protected names are refused");
        end_process(pid, "PING.EXE").expect("end it");
        std::thread::sleep(Duration::from_millis(300));
        assert!(child.try_wait().unwrap().is_some(), "process should be gone");
        assert!(end_process(4, "System").is_err());
    }

    #[test]
    fn refuses_windows_core_and_unknown_names() {
        for n in ["svchost.exe", "SVCHOST.EXE", "explorer.exe", "sihost.exe", "ctfmon.exe", "lsass.exe", "csrss.exe", "pid 1234", "", "  "] {
            assert!(is_protected(n), "{n:?} must be protected");
            assert!(end_process(99_999_999, n).is_err());
        }
        for n in ["chrome.exe", "llama-server.exe", "python.exe"] {
            assert!(!is_protected(n), "{n} must be allowed");
        }
    }
}
