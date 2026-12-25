//! NVIDIA temperature, power, clocks, fan and PCIe link through NVML, the library nvidia-smi itself reads from. A call
//! takes well under a millisecond; starting nvidia-smi.exe for the same numbers takes tens of milliseconds of processor
//! time. Read only: nothing here changes a setting on the card.

use crate::sysmon::{fmt_pcie, Nv};
use std::ffi::{c_char, c_void, CStr};
use windows::core::{HSTRING, PCSTR};
use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_WITH_ALTERED_SEARCH_PATH};

type Dev = *mut c_void;
type Init = unsafe extern "C" fn() -> i32;
type Count = unsafe extern "C" fn(*mut u32) -> i32;
type ByIndex = unsafe extern "C" fn(u32, *mut Dev) -> i32;
type Name = unsafe extern "C" fn(Dev, *mut c_char, u32) -> i32;
type Get = unsafe extern "C" fn(Dev, *mut u32) -> i32;
type GetKind = unsafe extern "C" fn(Dev, u32, *mut u32) -> i32;

const CLOCK_SM: u32 = 1;
const CLOCK_MEM: u32 = 2;
const TEMP_GPU: u32 = 0;
const PSTATE_UNKNOWN: u32 = 32;

pub struct Nvml {
    lib: HMODULE,
    shutdown: Init,
    count: Count,
    by_index: ByIndex,
    name: Name,
    temp: GetKind,
    power: Get,
    limit: Get,
    clock: GetKind,
    clock_max: GetKind,
    fan: Get,
    pstate: Get,
    gen: Get,
    width: Get,
    gen_max: Get,
    width_max: Get,
}

impl Nvml {
    /// Loads NVML by full path from System32 (where NVIDIA's driver installs it), never through PATH: MapIO can run
    /// elevated. None when it is not there, too old, or does not start.
    pub fn open() -> Option<Nvml> {
        let path = crate::winapi::system_path("nvml.dll");
        if !path.is_file() {
            return None;
        }
        // SAFETY: a full path to a system library; every function is taken with the signature NVIDIA documents, and the
        // library stays loaded for as long as `Nvml` lives.
        unsafe {
            let lib = LoadLibraryExW(&HSTRING::from(path.as_os_str()), None, LOAD_WITH_ALTERED_SEARCH_PATH).ok()?;
            let open = || -> Option<Nvml> {
                macro_rules! f {
                    ($name:literal, $t:ty) => {
                        std::mem::transmute::<unsafe extern "system" fn() -> isize, $t>(GetProcAddress(lib, PCSTR(concat!($name, "\0").as_ptr()))?)
                    };
                }
                let init = f!("nvmlInit_v2", Init);
                let n = Nvml {
                    lib,
                    shutdown: f!("nvmlShutdown", Init),
                    count: f!("nvmlDeviceGetCount_v2", Count),
                    by_index: f!("nvmlDeviceGetHandleByIndex_v2", ByIndex),
                    name: f!("nvmlDeviceGetName", Name),
                    temp: f!("nvmlDeviceGetTemperature", GetKind),
                    power: f!("nvmlDeviceGetPowerUsage", Get),
                    limit: f!("nvmlDeviceGetPowerManagementLimit", Get),
                    clock: f!("nvmlDeviceGetClockInfo", GetKind),
                    clock_max: f!("nvmlDeviceGetMaxClockInfo", GetKind),
                    fan: f!("nvmlDeviceGetFanSpeed", Get),
                    pstate: f!("nvmlDeviceGetPerformanceState", Get),
                    gen: f!("nvmlDeviceGetCurrPcieLinkGeneration", Get),
                    width: f!("nvmlDeviceGetCurrPcieLinkWidth", Get),
                    gen_max: f!("nvmlDeviceGetMaxPcieLinkGeneration", Get),
                    width_max: f!("nvmlDeviceGetMaxPcieLinkWidth", Get),
                };
                if init() == 0 {
                    return Some(n);
                }
                // Never started, so it must not be shut down either: only the library is let go (below).
                std::mem::forget(n);
                None
            };
            let out = open();
            if out.is_none() {
                let _ = FreeLibrary(lib);
            }
            out
        }
    }

    /// Every card, in nvidia-smi's order. None when the driver no longer answers (for example after a driver update).
    pub fn read(&self) -> Option<Vec<Nv>> {
        // SAFETY: the function pointers belong to the loaded library; every out pointer is a live local.
        unsafe {
            let mut n = 0u32;
            if (self.count)(&mut n) != 0 {
                return None;
            }
            let mut out = Vec::new();
            for i in 0..n {
                let mut d: Dev = std::ptr::null_mut();
                if (self.by_index)(i, &mut d) != 0 {
                    return None;
                }
                let get = |f: Get| {
                    let mut v = 0u32;
                    (f(d, &mut v) == 0).then_some(v)
                };
                let kind = |f: GetKind, k: u32| {
                    let mut v = 0u32;
                    (f(d, k, &mut v) == 0).then_some(v as f64)
                };
                let mut name = [0 as c_char; 128];
                let named = (self.name)(d, name.as_mut_ptr(), name.len() as u32 - 1) == 0;
                out.push(Nv {
                    name: if named { CStr::from_ptr(name.as_ptr()).to_string_lossy().into_owned() } else { String::new() },
                    temp: kind(self.temp, TEMP_GPU),
                    power: get(self.power).map(|mw| mw as f64 / 1000.0),
                    power_limit: get(self.limit).map(|mw| mw as f64 / 1000.0),
                    clock: kind(self.clock, CLOCK_SM),
                    clock_max: kind(self.clock_max, CLOCK_SM),
                    mem_clock: kind(self.clock, CLOCK_MEM),
                    fan: get(self.fan).map(f64::from),
                    pstate: get(self.pstate).filter(|p| *p < PSTATE_UNKNOWN).map(|p| format!("P{p}")),
                    pcie_link: fmt_pcie(get(self.gen).map(u64::from), get(self.width).map(u64::from)),
                    pcie_max: fmt_pcie(get(self.gen_max).map(u64::from), get(self.width_max).map(u64::from)),
                });
            }
            Some(out)
        }
    }
}

impl Drop for Nvml {
    fn drop(&mut self) {
        // SAFETY: started in `open`; the pointers are not used after this.
        unsafe {
            (self.shutdown)();
            let _ = FreeLibrary(self.lib);
        }
    }
}
