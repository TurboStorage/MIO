//! DirectStorage 1.4.0 native Rust bindings, probe, archive preparation, and benchmark engine (Windows only).
//!
//! Dynamically loads `dstorage.dll` (and `dstoragecore.dll` beside it) so MapIO still runs when the DLLs
//! are absent. All struct layouts match `dstorage.h` 1.4.0 (DSTORAGE_SDK_VERSION = 400) and are verified
//! by unit tests against MSVC `sizeof`/`offsetof`.
//!
//! Labeling rules (never dropped):
//! - Uncompressed DS read = drive + DirectStorage I/O stack (BypassIO recorded per target).
//! - Compressed DS read = disk MB/s, output MB/s, ratio, and CPU ms/GB side by side.
//! - Latency is per batch (`batch_lat_*`), separate from Win32 per-I/O percentiles.
//! - DirectStorage has no QD knob: comparisons use "same request size, same submitted backlog".

#![cfg(all(windows, feature = "dstorage"))]

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use windows::core::{GUID, HRESULT, PCSTR};
use windows::Win32::Foundation::{CloseHandle, FreeLibrary, FILETIME, HANDLE, WAIT_OBJECT_0};
use crate::bench::pinned_dll::{load_pinned_pair, open_pinned_pair, LoadedDs};
use crate::bench::tool_installer::DS_INSTALL_LOCK;
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_1;
use windows::Win32::Graphics::Direct3D12::{
    D3D12CreateDevice, ID3D12Device, ID3D12Fence, ID3D12Resource, D3D12_FENCE_FLAG_NONE,
    D3D12_HEAP_FLAG_NONE, D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_DEFAULT,
    D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_BUFFER,
    D3D12_RESOURCE_STATE_COMMON, D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory2, IDXGIAdapter1, IDXGIFactory6, DXGI_ADAPTER_DESC1, DXGI_ADAPTER_FLAG_SOFTWARE,
    DXGI_CREATE_FACTORY_FLAGS, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
};
use windows::Win32::Storage::FileSystem::BY_HANDLE_FILE_INFORMATION;
use windows::Win32::System::LibraryLoader::GetProcAddress;
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, GetProcessTimes, WaitForSingleObject, INFINITE,
};
use windows::core::Interface;

// ============================================================================
// DirectStorage 1.4.0 ABI types & COM vtables (verified against dstorage.h)
// ============================================================================

pub const DSTORAGE_SDK_VERSION: u32 = 400;
pub const DSTORAGE_MIN_QUEUE_CAPACITY: u16 = 0x80;
pub const DSTORAGE_MAX_QUEUE_CAPACITY: u16 = 0x2000;
pub const DSTORAGE_REQUEST_MAX_NAME: usize = 64;
pub const DSTORAGE_DISABLE_BUILTIN_CPU_DECOMPRESSION: i32 = -1;

pub const DSTORAGE_PRIORITY_LOW: i8 = -1;
pub const DSTORAGE_PRIORITY_NORMAL: i8 = 0;
pub const DSTORAGE_PRIORITY_HIGH: i8 = 1;
pub const DSTORAGE_PRIORITY_REALTIME: i8 = 2;

pub const DSTORAGE_REQUEST_SOURCE_FILE: u64 = 0;
pub const DSTORAGE_REQUEST_SOURCE_MEMORY: u64 = 1;

pub const DSTORAGE_REQUEST_DESTINATION_MEMORY: u64 = 0;
pub const DSTORAGE_REQUEST_DESTINATION_BUFFER: u64 = 1;

pub const DSTORAGE_COMPRESSION_FORMAT_NONE: u8 = 0;
pub const DSTORAGE_COMPRESSION_FORMAT_GDEFLATE: u8 = 1;
pub const DSTORAGE_COMPRESSION_FORMAT_ZSTD: u8 = 2;
pub const DSTORAGE_COMPRESSION_FORMAT_UNSPECIFIED: u8 = 0x0F;

pub const DSTORAGE_GACL_SHUFFLE_TRANSFORM_NONE: u8 = 0;
pub const DSTORAGE_GACL_SHUFFLE_TRANSFORM_BC1: u8 = 1;
pub const DSTORAGE_GACL_SHUFFLE_TRANSFORM_BC3: u8 = 2;
pub const DSTORAGE_GACL_SHUFFLE_TRANSFORM_BC4: u8 = 3;
pub const DSTORAGE_GACL_SHUFFLE_TRANSFORM_BC5: u8 = 4;
pub const DSTORAGE_GACL_SHUFFLE_TRANSFORM_BC7: u8 = 5;

pub const DSTORAGE_COMPRESSION_SUPPORT_NONE: u32 = 0x0;
pub const DSTORAGE_COMPRESSION_SUPPORT_GPU_OPTIMIZED: u32 = 0x01;
pub const DSTORAGE_COMPRESSION_SUPPORT_GPU_FALLBACK: u32 = 0x02;
pub const DSTORAGE_COMPRESSION_SUPPORT_CPU_FALLBACK: u32 = 0x04;
pub const DSTORAGE_COMPRESSION_SUPPORT_USES_COMPUTE_QUEUE: u32 = 0x08;
pub const DSTORAGE_COMPRESSION_SUPPORT_USES_COPY_QUEUE: u32 = 0x10;

pub const DSTORAGE_ENQUEUE_REQUEST_FLAG_NONE: u32 = 0;

pub const DSTORAGE_COMPRESSION_FASTEST: i32 = -1;
pub const DSTORAGE_COMPRESSION_DEFAULT: i32 = 0;
pub const DSTORAGE_COMPRESSION_BEST_RATIO: i32 = 1;

// Interface IIDs from dstorage.h 1.4.0
pub const IID_IDSTORAGE_FILE: GUID = GUID::from_u128(0x5de95e7b_955a_4868_a73c_243b29f4b8da);
pub const IID_IDSTORAGE_FACTORY: GUID = GUID::from_u128(0x6924ea0c_c3cd_4826_b10a_f64f4ed927c1);
pub const IID_IDSTORAGE_FACTORY1: GUID = GUID::from_u128(0x1e0da17e_b6d9_4c17_91b0_e57ae9bda12e);
pub const IID_IDSTORAGE_STATUS_ARRAY: GUID = GUID::from_u128(0x82397587_7cd5_453b_a02e_31379bd64656);
pub const IID_IDSTORAGE_QUEUE: GUID = GUID::from_u128(0xcfdbd83f_9e06_4fda_8ea5_69042137f49b);
pub const IID_IDSTORAGE_QUEUE1: GUID = GUID::from_u128(0xdd2f482c_5eff_41e8_9c9e_d2374b278128);
pub const IID_IDSTORAGE_QUEUE2: GUID = GUID::from_u128(0xb1c9d643_3a49_44a2_b46f_653649470d18);
pub const IID_IDSTORAGE_QUEUE3: GUID = GUID::from_u128(0xdeb54c52_eca8_46b3_82a7_031b72262653);
pub const IID_IDSTORAGE_QUEUE4: GUID = GUID::from_u128(0x639ff1a7_739e_4291_b672_c721c5f2a3da);
pub const IID_IDSTORAGE_COMPRESSION_CODEC: GUID =
    GUID::from_u128(0x84ef5121_9b43_4d03_b5c1_cc34606b262d);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DSTORAGE_QUEUE_DESC {
    pub source_type: u64,
    pub capacity: u16,
    pub priority: i8,
    pub _pad: [u8; 5],
    pub name: *const i8,
    pub device: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DSTORAGE_QUEUE_DESC1 {
    pub source_type: u64,
    pub capacity: u16,
    pub priority: i8,
    pub _pad0: [u8; 5],
    pub name: *const i8,
    pub device: *mut c_void,
    pub compression_format: u8,
    pub _pad1: [u8; 3],
    pub uses_gacl_shuffle_transform: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DSTORAGE_QUEUE_INFO {
    pub desc: DSTORAGE_QUEUE_DESC,
    pub empty_slot_count: u16,
    pub request_count_until_auto_submit: u16,
    pub _pad: [u8; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DSTORAGE_QUEUE_INFO1 {
    pub desc: DSTORAGE_QUEUE_DESC1,
    pub empty_slot_count: u16,
    pub request_count_until_auto_submit: u16,
    pub _pad: [u8; 4],
}

/// Bitfield-compatible layout matching C++ `DSTORAGE_REQUEST_OPTIONS` (16 bytes, align 8).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DSTORAGE_REQUEST_OPTIONS {
    pub compression_format: u8,
    pub gacl_transform_type: u8,
    pub reserved1: [u8; 6],
    /// Bit 0: SourceType (0=File, 1=Memory); Bits 1..=7: DestinationType; Bits 8..=63: Reserved (0).
    pub source_dest_bits: u64,
}

impl DSTORAGE_REQUEST_OPTIONS {
    pub fn new(
        compression_format: u8,
        gacl_transform_type: u8,
        source_type: u64,
        destination_type: u64,
    ) -> Self {
        Self {
            compression_format,
            gacl_transform_type,
            reserved1: [0; 6],
            source_dest_bits: (source_type & 0x1) | ((destination_type & 0x7F) << 1),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DSTORAGE_SOURCE_FILE {
    pub source: *mut c_void,
    pub offset: u64,
    pub size: u32,
    pub _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DSTORAGE_SOURCE_MEMORY {
    pub source: *const c_void,
    pub size: u32,
    pub _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union DSTORAGE_SOURCE {
    pub memory: DSTORAGE_SOURCE_MEMORY,
    pub file: DSTORAGE_SOURCE_FILE,
    pub raw: [u8; 24],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DSTORAGE_DESTINATION_MEMORY {
    pub buffer: *mut c_void,
    pub size: u32,
    pub _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DSTORAGE_DESTINATION_BUFFER {
    pub resource: *mut c_void,
    pub offset: u64,
    pub size: u32,
    pub _pad: u32,
}

/// 40 bytes, align 8 (largest union member is TextureRegion / Tiles = 40 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub union DSTORAGE_DESTINATION {
    pub memory: DSTORAGE_DESTINATION_MEMORY,
    pub buffer: DSTORAGE_DESTINATION_BUFFER,
    pub raw: [u64; 5],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DSTORAGE_REQUEST {
    pub options: DSTORAGE_REQUEST_OPTIONS,
    pub source: DSTORAGE_SOURCE,
    pub destination: DSTORAGE_DESTINATION,
    pub uncompressed_size: u32,
    pub _pad: u32,
    pub cancellation_tag: u64,
    pub name: *const i8,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DSTORAGE_ERROR_FIRST_FAILURE {
    pub hresult: HRESULT,
    pub command_type: i32,
    pub payload: [u64; 86], // 688 bytes -> total 696 bytes, align 8
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DSTORAGE_ERROR_RECORD {
    pub failure_count: u32,
    pub _pad: u32,
    pub first_failure: DSTORAGE_ERROR_FIRST_FAILURE,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DSTORAGE_CONFIGURATION {
    pub num_submit_threads: u32,
    pub num_builtin_cpu_decompression_threads: i32,
    pub force_mapping_layer: i32,
    pub disable_bypass_io: i32,
    pub disable_telemetry: i32,
    pub disable_gpu_decompression_metacommand: i32,
    pub disable_gpu_decompression: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DSTORAGE_CONFIGURATION1 {
    pub num_submit_threads: u32,
    pub num_builtin_cpu_decompression_threads: i32,
    pub force_mapping_layer: i32,
    pub disable_bypass_io: i32,
    pub disable_telemetry: i32,
    pub disable_gpu_decompression_metacommand: i32,
    pub disable_gpu_decompression: i32,
    pub force_file_buffering: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DSTORAGE_CONFIGURATION2 {
    pub num_submit_threads: u32,
    pub num_builtin_cpu_decompression_threads: i32,
    pub force_mapping_layer: i32,
    pub disable_bypass_io: i32,
    pub disable_telemetry: i32,
    pub disable_gpu_decompression_metacommand: i32,
    pub disable_gpu_decompression: i32,
    pub force_file_buffering: i32,
    pub creator_id: GUID,
}

// Raw COM vtables (x64 Windows __stdcall / system ABI)

#[repr(C)]
struct IUnknownVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
}

#[allow(dead_code)]
#[repr(C)]
struct IDStorageFileVtbl {
    base: IUnknownVtbl,
    close: unsafe extern "system" fn(*mut c_void),
    get_file_information: unsafe extern "system" fn(*mut c_void, *mut BY_HANDLE_FILE_INFORMATION) -> HRESULT,
}

#[repr(C)]
struct IDStorageFactory1Vtbl {
    base: IUnknownVtbl,
    create_queue: unsafe extern "system" fn(*mut c_void, *const DSTORAGE_QUEUE_DESC, *const GUID, *mut *mut c_void) -> HRESULT,
    open_file: unsafe extern "system" fn(*mut c_void, *const u16, *const GUID, *mut *mut c_void) -> HRESULT,
    create_status_array: unsafe extern "system" fn(*mut c_void, u32, *const i8, *const GUID, *mut *mut c_void) -> HRESULT,
    set_debug_flags: unsafe extern "system" fn(*mut c_void, u32),
    set_staging_buffer_size: unsafe extern "system" fn(*mut c_void, u32) -> HRESULT,
    create_queue1: unsafe extern "system" fn(*mut c_void, *const DSTORAGE_QUEUE_DESC1, *const GUID, *mut *mut c_void) -> HRESULT,
}

#[repr(C)]
struct IDStorageQueue4Vtbl {
    base: IUnknownVtbl,
    // IDStorageQueue
    enqueue_request: unsafe extern "system" fn(*mut c_void, *const DSTORAGE_REQUEST),
    enqueue_status: unsafe extern "system" fn(*mut c_void, *mut c_void, u32),
    enqueue_signal: unsafe extern "system" fn(*mut c_void, *mut c_void, u64),
    submit: unsafe extern "system" fn(*mut c_void),
    cancel_requests_with_tag: unsafe extern "system" fn(*mut c_void, u64, u64),
    close: unsafe extern "system" fn(*mut c_void),
    get_error_event: unsafe extern "system" fn(*mut c_void) -> HANDLE,
    retrieve_error_record: unsafe extern "system" fn(*mut c_void, *mut DSTORAGE_ERROR_RECORD),
    query: unsafe extern "system" fn(*mut c_void, *mut DSTORAGE_QUEUE_INFO),
    // IDStorageQueue1
    enqueue_set_event: unsafe extern "system" fn(*mut c_void, HANDLE),
    // IDStorageQueue2
    get_compression_support: unsafe extern "system" fn(*mut c_void, u8) -> u32,
    // IDStorageQueue3
    enqueue_requests: unsafe extern "system" fn(*mut c_void, *const DSTORAGE_REQUEST, u32, *mut c_void, u64, u32),
    // IDStorageQueue4
    query1: unsafe extern "system" fn(*mut c_void, *mut DSTORAGE_QUEUE_INFO1),
}

#[repr(C)]
struct IDStorageCompressionCodecVtbl {
    base: IUnknownVtbl,
    compress_buffer: unsafe extern "system" fn(*mut c_void, *const c_void, usize, i32, *mut c_void, usize, *mut usize) -> HRESULT,
    decompress_buffer: unsafe extern "system" fn(*mut c_void, *const c_void, usize, *mut c_void, usize, *mut usize) -> HRESULT,
    compress_buffer_bound: unsafe extern "system" fn(*mut c_void, usize) -> usize,
}

/// Safe RAII wrapper for a raw COM interface pointer.
struct ComPtr {
    ptr: *mut c_void,
}

impl ComPtr {
    fn new(ptr: *mut c_void) -> Option<Self> {
        if ptr.is_null() { None } else { Some(Self { ptr }) }
    }
    fn as_ptr(&self) -> *mut c_void {
        self.ptr
    }
    unsafe fn vtbl<T>(&self) -> &T {
        &*(*(self.ptr as *const *const T))
    }
}

impl Drop for ComPtr {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe {
                let vtbl = &*(*(self.ptr as *const *const IUnknownVtbl));
                (vtbl.release)(self.ptr);
            }
        }
    }
}

// ============================================================================
// Dynamic dstorage.dll loader
// ============================================================================

type FnDStorageSetConfiguration = unsafe extern "system" fn(*const DSTORAGE_CONFIGURATION) -> HRESULT;
type FnDStorageSetConfiguration1 = unsafe extern "system" fn(*const DSTORAGE_CONFIGURATION1) -> HRESULT;
type FnDStorageSetConfiguration2 = unsafe extern "system" fn(*const DSTORAGE_CONFIGURATION2) -> HRESULT;
type FnDStorageGetFactory = unsafe extern "system" fn(*const GUID, *mut *mut c_void) -> HRESULT;
type FnDStorageCreateCompressionCodec =
    unsafe extern "system" fn(u8, u32, *const GUID, *mut *mut c_void) -> HRESULT;

struct DsLib {
    /// The pinned pair, loaded from its held paths. Its guard keeps both files locked for the process lifetime.
    loaded: LoadedDs,
    dll_path: String,
    set_config: FnDStorageSetConfiguration,
    set_config1: Option<FnDStorageSetConfiguration1>,
    set_config2: Option<FnDStorageSetConfiguration2>,
    get_factory: FnDStorageGetFactory,
    create_codec: Option<FnDStorageCreateCompressionCodec>,
}

unsafe impl Send for DsLib {}
unsafe impl Sync for DsLib {}

/// Only a successful load is cached (leaked, so callers get `&'static`). A failed load is retried on the next call,
/// so a Download engine click for DirectStorage takes effect without restarting MapIO.
static DS_LIB: Mutex<Option<&'static DsLib>> = Mutex::new(None);
/// App-data root set once at startup by `set_tools_root`; the runtime is looked for in `<root>/tools/directstorage`.
static TOOLS_ROOT: OnceLock<PathBuf> = OnceLock::new();
/// DirectStorage's DStorageSetConfiguration* and factory lifecycle are process-global; serialize runtime sessions.
static DS_RUNTIME_LOCK: Mutex<()> = Mutex::new(());

fn to_wide(s: &str) -> Vec<u16> {
    std::ffi::OsStr::new(s).encode_wide().chain(Some(0)).collect()
}


/// Sets the app-data root (the folder that holds `tools/`). Called once at startup; later calls are ignored.
pub fn set_tools_root(root: PathBuf) {
    let _ = TOOLS_ROOT.set(root);
}

/// Lock order: `DS_INSTALL_LOCK` first, then `DS_LIB`. `DS_LIB` is read alone for the cache hit, so a cached lookup
/// never waits for an install; a miss takes the install lock (held across the whole open and load, so an install and
/// a load cannot interleave) and only then `DS_LIB`. Never take `DS_INSTALL_LOCK` while `DS_LIB` is held.
fn load_ds_lib() -> Result<&'static DsLib, String> {
    let cached_now = *DS_LIB.lock();
    if let Some(lib) = cached_now {
        return Ok(lib);
    }
    let _install_guard = DS_INSTALL_LOCK.lock();
    let mut cached = DS_LIB.lock();
    if let Some(lib) = *cached {
        return Ok(lib);
    }
    // Leaked on success: a loaded DirectStorage module is never unloaded, so the reference stays valid.
    let lib: &'static DsLib = Box::leak(Box::new(load_ds_lib_uncached()?));
    *cached = Some(lib);
    Ok(lib)
}

/// Environment override: a full path to a DirectStorage `dstorage.dll`. When it is set (and not blank) it is the only
/// candidate: a refusal or a failed load is the error, and no other candidate is tried.
const DS_OVERRIDE_ENV: &str = "MAPIO_DSTORAGE_DLL";
/// Message when no override is set and no installed copy is present.
const DS_NOT_FOUND_MSG: &str = "DirectStorage runtime not found. Click Download engine for DirectStorage in the Benchmark tools panel to install it.";

/// One candidate: the file must exist, pass the pinned-pair check (no links, pinned hashes, both held read-only) and
/// load from its held paths. Every failure is an `Err` that names the path and the reason.
fn load_pinned_candidate(dll: &Path) -> Result<LoadedDs, String> {
    if !dll.is_file() {
        return Err(format!("file at {} does not exist or is not a file", dll.display()));
    }
    let pair = open_pinned_pair(dll)
        .map_err(|reason| format!("file at {} failed the pinned check: {reason}", dll.display()))?;
    load_pinned_pair(pair)
        .map_err(|reason| format!("file at {} could not be loaded: {reason}", dll.display()))
}

/// Candidates, and nothing else is tried: (1) `MAPIO_DSTORAGE_DLL` when it is set; a refusal is an error (strict);
/// (2) `<tools root>/tools/directstorage/dstorage.dll`, the copy the Download engine installs. The exe folder is never
/// a candidate: nothing ships there, and holding it would block an install.
/// The one candidate the loader tries. Pure: the environment and the tools root are passed in.
#[derive(Debug, PartialEq, Eq)]
enum DsCandidate {
    /// `MAPIO_DSTORAGE_DLL` is set and not blank: strict, the only candidate.
    Override(PathBuf),
    /// `<tools root>/tools/directstorage/dstorage.dll`.
    Installed(PathBuf),
    /// No override and no tools root: nothing to load.
    NotConfigured,
}

fn pick_ds_candidate(override_env: Option<&std::ffi::OsStr>, tools_root: Option<&Path>) -> DsCandidate {
    // Empty or blank counts as unset. A value that is not valid Unicode is never blank: it is the override, and the pin
    // check refuses it. It is not skipped in favour of the installed copy.
    if let Some(p) = override_env.filter(|p| !p.is_empty() && p.to_str().is_none_or(|s| !s.trim().is_empty())) {
        return DsCandidate::Override(PathBuf::from(p.to_os_string()));
    }
    match tools_root {
        Some(root) => DsCandidate::Installed(
            crate::bench::tool_installer::directstorage_dir(root).join("dstorage.dll"),
        ),
        None => DsCandidate::NotConfigured,
    }
}

fn load_ds_lib_uncached() -> Result<DsLib, String> {
    // var_os, not var: a non-Unicode value must reach pick_ds_candidate as the override, not be read as unset.
    let override_env = std::env::var_os(DS_OVERRIDE_ENV);
    let root = TOOLS_ROOT.get().map(|p| p.as_path());
    let loaded = match pick_ds_candidate(override_env.as_deref(), root) {
        DsCandidate::Override(p) => load_pinned_candidate(&p).map_err(|e| {
            format!("{DS_OVERRIDE_ENV} is set and was refused: {e} Unset {DS_OVERRIDE_ENV} to use the installed copy.")
        })?,
        DsCandidate::Installed(p) => {
            if !p.is_file() {
                return Err(DS_NOT_FOUND_MSG.to_string());
            }
            load_pinned_candidate(&p).map_err(|e| {
                format!("DirectStorage runtime could not be loaded: {e} Click Download engine for DirectStorage to reinstall the pinned copy.")
            })?
        }
        DsCandidate::NotConfigured => return Err(DS_NOT_FOUND_MSG.to_string()),
    };
    build_ds_lib(loaded)
}

/// Resolves the entry points of a loaded pair. Consumes the pair; on a missing required export both modules are released.
fn build_ds_lib(loaded: LoadedDs) -> Result<DsLib, String> {
    let dll_path = loaded.dll_path().display().to_string();

    // SAFETY: `loaded.dll` and `loaded.core` are live HMODULEs that load_pinned_pair returned from LoadLibraryW on the
    // held, verified paths (GetModuleFileNameW matched). They stay loaded for the process lifetime (see load_ds_lib).
    // On a missing required export both are released with FreeLibrary before returning. Each export is cast to the
    // signature declared in dstorage.h 1.4.0 (types at the top of this file).
    unsafe {
        let module = loaded.dll_module();
        let get_sym = |name: &[u8]| -> Option<*const c_void> {
            GetProcAddress(module, PCSTR(name.as_ptr())).map(|f| f as *const c_void)
        };
        let get_factory_ptr = get_sym(b"DStorageGetFactory\0");
        let set_cfg_ptr = get_sym(b"DStorageSetConfiguration\0");
        let (Some(get_factory_ptr), Some(set_cfg_ptr)) = (get_factory_ptr, set_cfg_ptr) else {
            // Release both modules (dll, then core), so a failed probe does not leak a reference per attempt.
            let _ = FreeLibrary(loaded.dll_module());
            let _ = FreeLibrary(loaded.core_module());
            return Err(format!(
                "required export missing in {dll_path} (DStorageGetFactory and DStorageSetConfiguration are needed)"
            ));
        };
        let set_config1: Option<FnDStorageSetConfiguration1> =
            get_sym(b"DStorageSetConfiguration1\0").map(|p| std::mem::transmute(p));
        let set_config2: Option<FnDStorageSetConfiguration2> =
            get_sym(b"DStorageSetConfiguration2\0").map(|p| std::mem::transmute(p));
        let create_codec: Option<FnDStorageCreateCompressionCodec> =
            get_sym(b"DStorageCreateCompressionCodec\0").map(|p| std::mem::transmute(p));
        let set_config: FnDStorageSetConfiguration = std::mem::transmute(set_cfg_ptr);
        let get_factory: FnDStorageGetFactory = std::mem::transmute(get_factory_ptr);

        Ok(DsLib {
            loaded,
            dll_path,
            set_config,
            set_config1,
            set_config2,
            get_factory,
            create_codec,
        })
    }
}

/// The DirectStorage version label: the pin the loaded pair matched (for example "1.4.0 (pinned)"), or "unavailable".
/// It is never inferred from which exports exist.
pub fn dstorage_dll_version() -> String {
    match load_ds_lib() {
        Ok(lib) => lib.loaded.version().to_string(),
        Err(_) => "unavailable".to_string(),
    }
}

// ============================================================================
// Microsoft GpuDecompressionBenchmark .metadata binary format (round-trip)
// ============================================================================

pub const METADATA_MAGIC: u32 = 0xDEADBEEF;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChunkMeta {
    /// Byte offset inside the source file or archive (`u64` so uncompressed reads span >4 GiB;
    /// Microsoft's `.metadata` binary format stores `u32`).
    pub offset: u64,
    pub compressed_size: u32,
    pub uncompressed_size: u32,
    pub transform_type: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveMeta {
    pub chunk_size_bytes: u32,
    pub uncompressed_size: u32,
    pub compressed_size: u32,
    pub largest_compressed_chunk_size: u32,
    pub archive_last_write_low: u32,
    pub archive_last_write_high: u32,
    pub chunks: Vec<ChunkMeta>,
}

impl ArchiveMeta {
    pub fn uses_gacl_shuffle(&self) -> bool {
        self.chunks.iter().any(|c| c.transform_type != 0)
    }

    /// Saves in the exact binary format of Microsoft's `GpuDecompressionBenchmark/Metadata.cpp`.
    pub fn save_to(&self, meta_path: &Path) -> Result<(), String> {
        let mut f = File::create(meta_path).map_err(|e| format!("create {}: {e}", meta_path.display()))?;
        let mut buf = Vec::with_capacity(36 + self.chunks.len() * 16);
        buf.extend_from_slice(&METADATA_MAGIC.to_le_bytes());
        buf.extend_from_slice(&self.chunk_size_bytes.to_le_bytes());
        buf.extend_from_slice(&self.uncompressed_size.to_le_bytes());
        buf.extend_from_slice(&self.compressed_size.to_le_bytes());
        buf.extend_from_slice(&self.largest_compressed_chunk_size.to_le_bytes());
        buf.extend_from_slice(&self.archive_last_write_low.to_le_bytes());
        buf.extend_from_slice(&self.archive_last_write_high.to_le_bytes());
        buf.extend_from_slice(&(self.chunks.len() as u64).to_le_bytes());
        for c in &self.chunks {
            buf.extend_from_slice(&(c.offset as u32).to_le_bytes());
            buf.extend_from_slice(&c.compressed_size.to_le_bytes());
            buf.extend_from_slice(&c.uncompressed_size.to_le_bytes());
            buf.extend_from_slice(&c.transform_type.to_le_bytes());
        }
        f.write_all(&buf).map_err(|e| format!("write {}: {e}", meta_path.display()))
    }

    /// Loads Microsoft's `.metadata` binary file.
    pub fn load_from(meta_path: &Path) -> Result<Self, String> {
        let data = std::fs::read(meta_path).map_err(|e| format!("read {}: {e}", meta_path.display()))?;
        if data.len() < 36 {
            return Err(format!("{} is too small ({} bytes)", meta_path.display(), data.len()));
        }
        let u32_at = |i: usize| u32::from_le_bytes(data[i..i + 4].try_into().unwrap());
        let magic = u32_at(0);
        if magic != METADATA_MAGIC {
            return Err(format!("invalid metadata magic 0x{magic:08x}"));
        }
        let chunk_size_bytes = u32_at(4);
        let uncompressed_size = u32_at(8);
        let compressed_size = u32_at(12);
        let largest_compressed_chunk_size = u32_at(16);
        let archive_last_write_low = u32_at(20);
        let archive_last_write_high = u32_at(24);
        let num_chunks = u64::from_le_bytes(data[28..36].try_into().unwrap()) as usize;
        let expected_len = 36 + num_chunks * 16;
        if data.len() < expected_len {
            return Err(format!("truncated chunk table: got {}, expected {}", data.len(), expected_len));
        }
        let mut chunks = Vec::with_capacity(num_chunks);
        for i in 0..num_chunks {
            let off = 36 + i * 16;
            chunks.push(ChunkMeta {
                offset: u64::from(u32_at(off)),
                compressed_size: u32_at(off + 4),
                uncompressed_size: u32_at(off + 8),
                transform_type: u32_at(off + 12),
            });
        }
        Ok(Self {
            chunk_size_bytes,
            uncompressed_size,
            compressed_size,
            largest_compressed_chunk_size,
            archive_last_write_low,
            archive_last_write_high,
            chunks,
        })
    }
}

// ============================================================================
// 64-bit MapIO DirectStorage streaming archive (.mds) + procedural asset generator
// ============================================================================

pub const MDS_MAGIC: [u8; 8] = *b"MAPIODS1";
pub const MDS_VERSION: u32 = 1;
pub const MDS_HEADER_SIZE: usize = 128;
pub const MDS_CHUNK_SIZE: usize = 32;
pub const MDS_FLAG_MIXED_CHUNKS: u16 = 0x0001;

/// Calibrated compressibility presets matching MapIO's 27-game real-world compression survey.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum AssetPreset {
    Custom = 0,
    /// ~0.50x ratio (matches Windrose / Enshrouded raw asset packs)
    RawAssets = 1,
    /// ~0.75x ratio (matches Sons Of The Forest / Gray Zone Warfare / Ground Branch)
    GameMix = 2,
    /// ~0.98x ratio (matches pre-compressed AAA games / worst-case SSD bandwidth)
    HighEntropy = 3,
}

impl AssetPreset {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "raw_assets" | "raw" => Ok(Self::RawAssets),
            "game_mix" | "mix" | "mixed" => Ok(Self::GameMix),
            "high_entropy" | "incompressible" | "precompressed" => Ok(Self::HighEntropy),
            "custom" => Ok(Self::Custom),
            other => Err(format!("unknown compressibility preset '{other}'")),
        }
    }

    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::RawAssets,
            2 => Self::GameMix,
            3 => Self::HighEntropy,
            _ => Self::Custom,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Custom => "custom",
            Self::RawAssets => "raw_assets",
            Self::GameMix => "game_mix",
            Self::HighEntropy => "high_entropy",
        }
    }

    /// Percentage of 1 KiB sub-blocks generated with compressible structured game-asset patterns.
    fn structured_pct(self) -> u32 {
        match self {
            Self::RawAssets => 68,   // ~0.50x on both GDeflate and Zstd
            Self::GameMix => 36,     // ~0.75x on both GDeflate and Zstd
            Self::HighEntropy => 4,  // ~0.98x on both GDeflate and Zstd
            Self::Custom => 50,
        }
    }
}

#[inline]
fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Generates one deterministic uncompressed chunk of game-asset-like data from `(seed, chunk_index, preset)`.
///
/// Mixes structured BCn/vertex-like 1 KiB sub-blocks with high-entropy SplitMix64 sub-blocks inside every
/// 64 KiB tile so both GDeflate (64 KiB tiles) and Zstd hit calibrated ratios (`~0.50x`, `~0.75x`, `~0.98x`)
/// without producing all-zero blocks that storage controllers could deduplicate away.
pub fn generate_asset_chunk(seed: u64, chunk_index: u64, len: usize, preset: AssetPreset) -> Vec<u8> {
    let mut buf = vec![0u8; len];
    let structured_pct = preset.structured_pct();
    let chunk_tag = seed ^ chunk_index.wrapping_mul(0xD6E8_FEB8_6659_FD93);
    let mut rng = chunk_tag ^ 0xA076_1D64_78BD_642F;

    // 16-entry local palette per chunk for realistic BCn/vertex locality
    let mut palette = [0u64; 16];
    for p in &mut palette {
        *p = splitmix64(&mut rng);
    }

    const SUB: usize = 1024;
    for (sub_idx, slice) in buf.chunks_mut(SUB).enumerate() {
        let tile_pos = sub_idx % 64;
        // Deterministic quasi-uniform selection within each 64 KiB tile
        let bucket = (tile_pos as u32 * 37 + (chunk_index as u32 & 63) * 17) % 100;
        if bucket < structured_pct {
            // Structured asset block: quantized palette texels + smooth vertex deltas
            let base = (sub_idx as u64).wrapping_mul(13) ^ (chunk_index & 0xFF);
            let p0 = palette[(sub_idx + 1) & 15].to_le_bytes();
            let p1 = palette[(sub_idx + 3) & 15].to_le_bytes();
            for (r, rec) in slice.chunks_mut(16).enumerate() {
                let idx = (r as u64).wrapping_add(base);
                let pattern = [
                    p0[0],
                    p0[1],
                    p1[0],
                    0x3F, // float exponent-like constant byte
                    ((idx & 0x0F) as u8) | ((((idx * 3) & 0x0F) as u8) << 4),
                    ((idx >> 2) & 0x1F) as u8,
                    p0[2],
                    0x40,
                    p1[1],
                    p1[2],
                    ((idx * 5) & 0x3F) as u8,
                    0x3E,
                    p0[3],
                    ((idx ^ (idx >> 3)) & 0x0F) as u8,
                    p1[3],
                    0x01,
                ];
                let n = rec.len().min(16);
                rec[..n].copy_from_slice(&pattern[..n]);
            }
        } else {
            // High-entropy incompressible block (hash sub_idx independently so adjacent sub-blocks never share SplitMix64 trajectories)
            let mut seed_mix = chunk_tag.wrapping_add((sub_idx as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9));
            let mut s = splitmix64(&mut seed_mix);
            for word in slice.as_chunks_mut::<8>().0 {
                word.copy_from_slice(&splitmix64(&mut s).to_le_bytes());
            }
            let rem = slice.len() % 8;
            if rem > 0 {
                let tail = splitmix64(&mut s).to_le_bytes();
                let start = slice.len() - rem;
                slice[start..].copy_from_slice(&tail[..rem]);
            }
        }
    }
    buf
}

/// Computes a deterministic list of chunk sizes covering `total_bytes`.
/// When `mixed_chunks` is true, picks sizes across `[64 KiB, 128 KiB, 256 KiB, 512 KiB, 1 MiB, 2 MiB, 4 MiB]`
/// weighted toward realistic open-world texture/mesh streaming assets.
pub fn plan_chunk_sizes(total_bytes: u64, base_chunk_size: u32, mixed_chunks: bool, seed: u64) -> Vec<u32> {
    const MIXED_WEIGHTS: [u32; 16] = [
        64 * 1024, 64 * 1024, 64 * 1024,
        128 * 1024, 128 * 1024, 128 * 1024,
        256 * 1024, 256 * 1024, 256 * 1024, 256 * 1024,
        512 * 1024, 512 * 1024,
        1024 * 1024, 1024 * 1024,
        2 * 1024 * 1024,
        4 * 1024 * 1024,
    ];
    let base = base_chunk_size.max(4096);
    let mut out = Vec::new();
    let mut rem = total_bytes.max(4096);
    let mut rng = seed ^ 0x517C_C1B7_2722_0A95;
    while rem > 0 {
        let want = if mixed_chunks {
            let pick = (splitmix64(&mut rng) as usize) & 15;
            MIXED_WEIGHTS[pick]
        } else {
            base
        };
        let sz = rem.min(u64::from(want)) as u32;
        // Keep 4 KiB alignment unless final tail is smaller
        let aligned = if sz >= 4096 { (sz / 4096) * 4096 } else { sz };
        let take = rem.min(u64::from(aligned.max(4096))) as u32;
        out.push(take);
        rem -= u64::from(take);
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MdsHeader {
    pub version: u32,
    pub compression_format: u8,
    pub preset: u8,
    pub flags: u16,
    pub seed: u64,
    pub chunk_count: u64,
    pub default_chunk_size: u32,
    pub largest_compressed_chunk: u32,
    pub largest_uncompressed_chunk: u32,
    pub total_uncompressed_bytes: u64,
    pub total_compressed_bytes: u64,
    pub payload_offset: u64,
    pub source_sha256: [u8; 32],
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MdsChunk {
    pub offset: u64,
    pub compressed_size: u32,
    pub uncompressed_size: u32,
    pub transform_type: u32,
    pub uncomp_hash64: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MdsArchive {
    pub header: MdsHeader,
    pub chunks: Vec<MdsChunk>,
}

fn sha256_hash64(data: &[u8]) -> ([u8; 32], u64) {
    let digest: [u8; 32] = Sha256::digest(data).into();
    let h64 = u64::from_le_bytes(digest[0..8].try_into().unwrap());
    (digest, h64)
}

impl MdsHeader {
    pub fn to_bytes(&self) -> [u8; MDS_HEADER_SIZE] {
        let mut buf = [0u8; MDS_HEADER_SIZE];
        buf[0..8].copy_from_slice(&MDS_MAGIC);
        buf[8..12].copy_from_slice(&self.version.to_le_bytes());
        buf[12] = self.compression_format;
        buf[13] = self.preset;
        buf[14..16].copy_from_slice(&self.flags.to_le_bytes());
        buf[16..24].copy_from_slice(&self.seed.to_le_bytes());
        buf[24..32].copy_from_slice(&self.chunk_count.to_le_bytes());
        buf[32..36].copy_from_slice(&self.default_chunk_size.to_le_bytes());
        buf[36..40].copy_from_slice(&self.largest_compressed_chunk.to_le_bytes());
        buf[40..44].copy_from_slice(&self.largest_uncompressed_chunk.to_le_bytes());
        buf[48..56].copy_from_slice(&self.total_uncompressed_bytes.to_le_bytes());
        buf[56..64].copy_from_slice(&self.total_compressed_bytes.to_le_bytes());
        buf[64..72].copy_from_slice(&self.payload_offset.to_le_bytes());
        buf[72..104].copy_from_slice(&self.source_sha256);
        buf
    }

    pub fn from_bytes(buf: &[u8]) -> Result<Self, String> {
        if buf.len() < MDS_HEADER_SIZE {
            return Err(format!("MDS header truncated ({} bytes)", buf.len()));
        }
        if buf[0..8] != MDS_MAGIC {
            return Err("invalid .mds magic".into());
        }
        let u32_at = |i: usize| u32::from_le_bytes(buf[i..i + 4].try_into().unwrap());
        let u64_at = |i: usize| u64::from_le_bytes(buf[i..i + 8].try_into().unwrap());
        let version = u32_at(8);
        if version != MDS_VERSION {
            return Err(format!("unsupported .mds version {version}"));
        }
        let mut source_sha256 = [0u8; 32];
        source_sha256.copy_from_slice(&buf[72..104]);
        Ok(Self {
            version,
            compression_format: buf[12],
            preset: buf[13],
            flags: u16::from_le_bytes(buf[14..16].try_into().unwrap()),
            seed: u64_at(16),
            chunk_count: u64_at(24),
            default_chunk_size: u32_at(32),
            largest_compressed_chunk: u32_at(36),
            largest_uncompressed_chunk: u32_at(40),
            total_uncompressed_bytes: u64_at(48),
            total_compressed_bytes: u64_at(56),
            payload_offset: u64_at(64),
            source_sha256,
        })
    }
}

impl MdsArchive {
    /// Checks whether `path` begins with `MAPIODS1`.
    pub fn is_mds_file(path: &Path) -> bool {
        let Ok(mut f) = File::open(path) else { return false };
        let mut magic = [0u8; 8];
        f.read_exact(&mut magic).is_ok() && magic == MDS_MAGIC
    }

    /// Reads only the 128-byte `.mds` header and `u64` chunk table (supports 4/8/16/32 GiB+ archives).
    pub fn load_meta(path: &Path) -> Result<Self, String> {
        let mut f = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
        let mut hbuf = [0u8; MDS_HEADER_SIZE];
        f.read_exact(&mut hbuf)
            .map_err(|e| format!("read header {}: {e}", path.display()))?;
        let header = MdsHeader::from_bytes(&hbuf)?;
        let count = usize::try_from(header.chunk_count)
            .map_err(|_| "chunk_count exceeds usize".to_string())?;
        let table_bytes = count
            .checked_mul(MDS_CHUNK_SIZE)
            .ok_or_else(|| "chunk table size overflow".to_string())?;
        let mut tbuf = vec![0u8; table_bytes];
        f.read_exact(&mut tbuf)
            .map_err(|e| format!("read chunk table {}: {e}", path.display()))?;
        let mut chunks = Vec::with_capacity(count);
        for i in 0..count {
            let off = i * MDS_CHUNK_SIZE;
            chunks.push(MdsChunk {
                offset: u64::from_le_bytes(tbuf[off..off + 8].try_into().unwrap()),
                compressed_size: u32::from_le_bytes(tbuf[off + 8..off + 12].try_into().unwrap()),
                uncompressed_size: u32::from_le_bytes(tbuf[off + 12..off + 16].try_into().unwrap()),
                transform_type: u32::from_le_bytes(tbuf[off + 16..off + 20].try_into().unwrap()),
                uncomp_hash64: u64::from_le_bytes(tbuf[off + 24..off + 32].try_into().unwrap()),
            });
        }
        Ok(Self { header, chunks })
    }

    pub fn to_chunk_metas(&self) -> Vec<ChunkMeta> {
        self.chunks
            .iter()
            .map(|c| ChunkMeta {
                offset: c.offset,
                compressed_size: c.compressed_size,
                uncompressed_size: c.uncompressed_size,
                transform_type: c.transform_type,
            })
            .collect()
    }
}

pub struct MdsPrepConfig<'a> {
    pub out_path: &'a Path,
    pub total_uncompressed_bytes: u64,
    pub chunk_size_bytes: u32,
    pub mixed_chunks: bool,
    pub compression_format: u8,
    pub preset: AssetPreset,
    pub seed: u64,
    pub threads: usize,
    pub stop: Option<&'a AtomicBool>,
    pub progress: Option<&'a dyn Fn(f64)>,
}

/// Builds a 64-bit `.mds` streaming archive using deterministic procedural game-asset generation and
/// multi-threaded `DStorageCreateCompressionCodec` compression (GDeflate, Zstd, or uncompressed).
/// Streams sequentially to disk so 8–32 GiB archives never require gigabytes of RAM.
pub fn prepare_mds_archive(cfg: &MdsPrepConfig<'_>) -> Result<MdsArchive, String> {
    let chunk_sizes = plan_chunk_sizes(
        cfg.total_uncompressed_bytes,
        cfg.chunk_size_bytes,
        cfg.mixed_chunks,
        cfg.seed,
    );
    let chunk_count = chunk_sizes.len();
    let table_end = MDS_HEADER_SIZE + chunk_count * MDS_CHUNK_SIZE;
    let payload_offset = ((table_end + 4095) & !4095) as u64;

    if cfg.compression_format != DSTORAGE_COMPRESSION_FORMAT_NONE {
        let lib = load_ds_lib()?;
        if lib.create_codec.is_none() {
            return Err("DStorageCreateCompressionCodec missing in dstorage.dll".to_string());
        }
    }

    let num_threads = if cfg.threads > 0 {
        cfg.threads.min(chunk_count.max(1))
    } else {
        // Auto: one thread per logical processor (no ceiling of 16), never more than there are chunks.
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .max(1)
            .min(chunk_count.max(1))
    };

    let mut file = File::create(cfg.out_path)
        .map_err(|e| format!("create {}: {e}", cfg.out_path.display()))?;
    file.seek(SeekFrom::Start(payload_offset))
        .map_err(|e| format!("seek payload {}: {e}", cfg.out_path.display()))?;

    struct ReadyChunk {
        index: usize,
        payload: Vec<u8>,
        uncomp_size: u32,
        digest: [u8; 32],
        hash64: u64,
    }

    let next_idx = AtomicUsize::new(0);
    let cancelled = AtomicBool::new(false);
    let (tx, rx) = std::sync::mpsc::sync_channel::<Result<ReadyChunk, String>>(num_threads * 2);

    let comp_fmt = cfg.compression_format;
    let preset = cfg.preset;
    let seed = cfg.seed;
    let stop_flag = cfg.stop;

    std::thread::scope(|scope| {
        for _ in 0..num_threads {
            let tx_w = tx.clone();
            let next_ref = &next_idx;
            let sizes_ref = &chunk_sizes;
            let cancel_ref = &cancelled;
            scope.spawn(move || {
                let codec: Option<ComPtr> = if comp_fmt != DSTORAGE_COMPRESSION_FORMAT_NONE {
                    let lib = match load_ds_lib() {
                        Ok(l) => l,
                        Err(e) => {
                            cancel_ref.store(true, Ordering::Relaxed);
                            let _ = tx_w.send(Err(e));
                            return;
                        }
                    };
                    let create_codec = lib.create_codec.unwrap();
                    let mut cptr: *mut c_void = std::ptr::null_mut();
                    let hr = unsafe {
                        create_codec(comp_fmt, 0, &IID_IDSTORAGE_COMPRESSION_CODEC, &mut cptr)
                    };
                    if hr.is_err() || cptr.is_null() {
                        cancel_ref.store(true, Ordering::Relaxed);
                        let _ = tx_w.send(Err(format!(
                            "DStorageCreateCompressionCodec({comp_fmt}) failed: 0x{:08x}",
                            hr.0 as u32
                        )));
                        return;
                    }
                    ComPtr::new(cptr)
                } else {
                    None
                };

                loop {
                    if cancel_ref.load(Ordering::Relaxed)
                        || stop_flag.is_some_and(|s| s.load(Ordering::Relaxed))
                    {
                        break;
                    }
                    let idx = next_ref.fetch_add(1, Ordering::Relaxed);
                    if idx >= sizes_ref.len() {
                        break;
                    }
                    let ulen = sizes_ref[idx];
                    let raw = generate_asset_chunk(seed, idx as u64, ulen as usize, preset);
                    let (digest, hash64) = sha256_hash64(&raw);

                    let payload = if let Some(ref c) = codec {
                        let cvtbl = unsafe { c.vtbl::<IDStorageCompressionCodecVtbl>() };
                        let bound = unsafe { (cvtbl.compress_buffer_bound)(c.as_ptr(), raw.len()) };
                        let mut dst = vec![0u8; bound.max(raw.len() + 1024)];
                        let mut actual = 0usize;
                        let hr = unsafe {
                            (cvtbl.compress_buffer)(
                                c.as_ptr(),
                                raw.as_ptr() as *const c_void,
                                raw.len(),
                                DSTORAGE_COMPRESSION_FASTEST,
                                dst.as_mut_ptr() as *mut c_void,
                                dst.len(),
                                &mut actual,
                            )
                        };
                        if hr.is_err() {
                            cancel_ref.store(true, Ordering::Relaxed);
                            let _ = tx_w.send(Err(format!(
                                "CompressBuffer chunk {idx} failed: 0x{:08x}",
                                hr.0 as u32
                            )));
                            return;
                        }
                        dst.truncate(actual);
                        dst
                    } else {
                        raw
                    };

                    if tx_w
                        .send(Ok(ReadyChunk {
                            index: idx,
                            payload,
                            uncomp_size: ulen,
                            digest,
                            hash64,
                        }))
                        .is_err()
                    {
                        break;
                    }
                }
            });
        }
        drop(tx);

        let mut reorder: BTreeMap<usize, ReadyChunk> = BTreeMap::new();
        let mut write_idx = 0usize;
        let mut file_offset = payload_offset;
        let mut chunks = Vec::with_capacity(chunk_count);
        let mut total_uncomp = 0u64;
        let mut total_comp = 0u64;
        let mut largest_comp = 0u32;
        let mut largest_uncomp = 0u32;
        let mut root_hasher = Sha256::new();
        let mut last_pct_step = 0usize;

        while write_idx < chunk_count {
            if stop_flag.is_some_and(|s| s.load(Ordering::Relaxed)) {
                cancelled.store(true, Ordering::Relaxed);
                drop(file);
                let _ = std::fs::remove_file(cfg.out_path);
                return Err("stopped".into());
            }
            match rx.recv() {
                Ok(Ok(rc)) => {
                    reorder.insert(rc.index, rc);
                    while let Some(ready) = reorder.remove(&write_idx) {
                        file.write_all(&ready.payload)
                            .map_err(|e| format!("write .mds chunk: {e}"))?;
                        let csize = ready.payload.len() as u32;
                        largest_comp = largest_comp.max(csize);
                        largest_uncomp = largest_uncomp.max(ready.uncomp_size);
                        total_comp += u64::from(csize);
                        total_uncomp += u64::from(ready.uncomp_size);
                        root_hasher.update(ready.digest);
                        chunks.push(MdsChunk {
                            offset: file_offset,
                            compressed_size: csize,
                            uncompressed_size: ready.uncomp_size,
                            transform_type: 0,
                            uncomp_hash64: ready.hash64,
                        });
                        file_offset += u64::from(csize);
                        write_idx += 1;
                        if let Some(cb) = cfg.progress {
                            let pct = (write_idx * 100) / chunk_count.max(1);
                            if pct > last_pct_step {
                                last_pct_step = pct;
                                cb(pct as f64);
                            }
                        }
                    }
                }
                Ok(Err(e)) => {
                    cancelled.store(true, Ordering::Relaxed);
                    drop(file);
                    let _ = std::fs::remove_file(cfg.out_path);
                    return Err(e);
                }
                Err(_) => {
                    if stop_flag.is_some_and(|s| s.load(Ordering::Relaxed)) {
                        drop(file);
                        let _ = std::fs::remove_file(cfg.out_path);
                        return Err("stopped".into());
                    }
                    drop(file);
                    let _ = std::fs::remove_file(cfg.out_path);
                    return Err("worker channel closed before all .mds chunks finished".into());
                }
            }
        }

        let source_sha256: [u8; 32] = root_hasher.finalize().into();
        let header = MdsHeader {
            version: MDS_VERSION,
            compression_format: comp_fmt,
            preset: preset as u8,
            flags: if cfg.mixed_chunks { MDS_FLAG_MIXED_CHUNKS } else { 0 },
            seed: cfg.seed,
            chunk_count: chunk_count as u64,
            default_chunk_size: if cfg.mixed_chunks { 0 } else { cfg.chunk_size_bytes.max(4096) },
            largest_compressed_chunk: largest_comp,
            largest_uncompressed_chunk: largest_uncomp,
            total_uncompressed_bytes: total_uncomp,
            total_compressed_bytes: total_comp,
            payload_offset,
            source_sha256,
        };

        let mut table = Vec::with_capacity(MDS_HEADER_SIZE + chunk_count * MDS_CHUNK_SIZE);
        table.extend_from_slice(&header.to_bytes());
        for c in &chunks {
            table.extend_from_slice(&c.offset.to_le_bytes());
            table.extend_from_slice(&c.compressed_size.to_le_bytes());
            table.extend_from_slice(&c.uncompressed_size.to_le_bytes());
            table.extend_from_slice(&c.transform_type.to_le_bytes());
            table.extend_from_slice(&0u32.to_le_bytes());
            table.extend_from_slice(&c.uncomp_hash64.to_le_bytes());
        }
        file.seek(SeekFrom::Start(0))
            .map_err(|e| format!("seek header {}: {e}", cfg.out_path.display()))?;
        file.write_all(&table)
            .map_err(|e| format!("write header/table {}: {e}", cfg.out_path.display()))?;
        file.flush()
            .map_err(|e| format!("flush {}: {e}", cfg.out_path.display()))?;

        Ok(MdsArchive { header, chunks })
    })
}

// ============================================================================
// Probe: DS version, D3D12 adapters, Zstd/GDeflate/GACL support, BypassIO
// ============================================================================

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AdapterProbe {
    pub index: u32,
    pub name: String,
    pub is_warp: bool,
    pub vram_bytes: u64,
    pub gdeflate_path: String,
    pub zstd_path: String,
    pub gacl_supported: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DsProbe {
    pub available: bool,
    pub version: String,
    pub dll_path: Option<String>,
    pub adapters: Vec<AdapterProbe>,
    pub bypassio: Option<String>,
    pub error: Option<String>,
}

pub fn compression_support_label(bits: u32) -> &'static str {
    if bits & DSTORAGE_COMPRESSION_SUPPORT_GPU_OPTIMIZED != 0 {
        "GPU_OPTIMIZED"
    } else if bits & DSTORAGE_COMPRESSION_SUPPORT_GPU_FALLBACK != 0 {
        "GPU_FALLBACK"
    } else if bits & DSTORAGE_COMPRESSION_SUPPORT_CPU_FALLBACK != 0 {
        "CPU_FALLBACK"
    } else {
        "NONE"
    }
}

/// Queries `fsutil bypassio state X:` for a drive letter (e.g. `"G:"`).
/// Note: `fsutil bypassio state` requires elevation; returns a clear status string either way.
pub fn query_bypassio(drive: &str) -> String {
    let letter = drive.trim().trim_end_matches('\\');
    if letter.len() < 2 || !letter.ends_with(':') {
        return "not a volume letter".into();
    }
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let Ok(out) = std::process::Command::new("fsutil")
        .args(["bypassio", "state", letter])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    else {
        return "fsutil unavailable".into();
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let err = String::from_utf8_lossy(&out.stderr);
    let combined = if text.trim().is_empty() { err.trim() } else { text.trim() };
    if !out.status.success() {
        if combined.contains("Access is denied") || combined.contains("Error 5") {
            return "unknown (needs elevation)".into();
        }
        return format!("unavailable ({})", combined.lines().next().unwrap_or("error").trim());
    }
    // Compact multi-line fsutil output into one clear, readable line
    let lines: Vec<&str> = combined.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    if lines.is_empty() {
        "unknown".into()
    } else {
        lines.join(" | ")
    }
}

fn enumerate_d3d12_adapters() -> Result<Vec<(IDXGIAdapter1, DXGI_ADAPTER_DESC1, bool)>, String> {
    let factory: IDXGIFactory6 = unsafe { CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)) }
        .map_err(|e| format!("CreateDXGIFactory2 failed: {e}"))?;
    let mut out = Vec::new();
    let mut idx = 0u32;
    loop {
        let res: windows::core::Result<IDXGIAdapter1> =
            unsafe { factory.EnumAdapterByGpuPreference(idx, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE) };
        let Ok(adapter) = res else { break };
        idx += 1;
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else { continue };
        if (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
            continue;
        }
        let mut dev: Option<ID3D12Device> = None;
        if unsafe { D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_1, &mut dev) }.is_ok() {
            out.push((adapter, desc, false));
        }
    }
    if let Ok(warp) = unsafe { factory.EnumWarpAdapter::<IDXGIAdapter1>() } {
        if let Ok(desc) = unsafe { warp.GetDesc1() } {
            let mut dev: Option<ID3D12Device> = None;
            if unsafe { D3D12CreateDevice(&warp, D3D_FEATURE_LEVEL_12_1, &mut dev) }.is_ok() {
                out.push((warp, desc, true));
            }
        }
    }
    Ok(out)
}

fn adapter_name(desc: &DXGI_ADAPTER_DESC1) -> String {
    let end = desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
    String::from_utf16_lossy(&desc.Description[..end])
}

/// Probes DirectStorage 1.4.0 availability, D3D12 adapters, per-adapter GDeflate/Zstd/GACL support
/// (creating a `CreateQueue1` queue declaring Zstd as required by DS 1.4), and optional BypassIO state.
pub fn probe(drive: Option<&str>) -> DsProbe {
    let bypassio = drive.map(query_bypassio);
    let lib = match load_ds_lib() {
        Ok(l) => l,
        Err(e) => {
            return DsProbe {
                available: false,
                version: "unavailable".into(),
                dll_path: None,
                adapters: Vec::new(),
                bypassio,
                error: Some(e),
            };
        }
    };

    let _rt_guard = DS_RUNTIME_LOCK.lock();
    let mut factory_ptr: *mut c_void = std::ptr::null_mut();
    let hr = unsafe { (lib.get_factory)(&IID_IDSTORAGE_FACTORY1, &mut factory_ptr) };
    // The version is the label of the pin the loaded pair matched; it is never inferred from which exports exist.
    let version = lib.loaded.version().to_string();
    if !(hr.is_ok() && !factory_ptr.is_null()) {
        return DsProbe {
            available: false,
            version,
            dll_path: Some(lib.dll_path.clone()),
            adapters: Vec::new(),
            bypassio,
            error: Some(format!("IDStorageFactory1 not supported (HRESULT 0x{:08x})", hr.0 as u32)),
        };
    }
    let factory = ComPtr::new(factory_ptr).unwrap();

    let raw_adapters = match enumerate_d3d12_adapters() {
        Ok(a) => a,
        Err(e) => {
            return DsProbe {
                available: true,
                version,
                dll_path: Some(lib.dll_path.clone()),
                adapters: Vec::new(),
                bypassio,
                error: Some(e),
            };
        }
    };

    let mut adapters = Vec::with_capacity(raw_adapters.len());
    for (i, (adapter, desc, is_warp)) in raw_adapters.into_iter().enumerate() {
        let name = adapter_name(&desc);
        let mut dev: Option<ID3D12Device> = None;
        let mut gdeflate_path = "NONE".to_string();
        let mut zstd_path = "NONE".to_string();
        let mut gacl_supported = false;

        if unsafe { D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_1, &mut dev) }.is_ok() {
            if let Some(device) = dev {
                let fvtbl = unsafe { factory.vtbl::<IDStorageFactory1Vtbl>() };
                // GDeflate queue via CreateQueue1
                let qd_gd = DSTORAGE_QUEUE_DESC1 {
                    source_type: DSTORAGE_REQUEST_SOURCE_FILE,
                    capacity: DSTORAGE_MIN_QUEUE_CAPACITY,
                    priority: DSTORAGE_PRIORITY_NORMAL,
                    _pad0: [0; 5],
                    name: std::ptr::null(),
                    device: device.as_raw(),
                    compression_format: DSTORAGE_COMPRESSION_FORMAT_GDEFLATE,
                    _pad1: [0; 3],
                    uses_gacl_shuffle_transform: 0,
                };
                let mut qptr: *mut c_void = std::ptr::null_mut();
                if unsafe { (fvtbl.create_queue1)(factory.as_ptr(), &qd_gd, &IID_IDSTORAGE_QUEUE4, &mut qptr) }.is_ok() {
                    if let Some(q) = ComPtr::new(qptr) {
                        let qvtbl = unsafe { q.vtbl::<IDStorageQueue4Vtbl>() };
                        let sup = unsafe { (qvtbl.get_compression_support)(q.as_ptr(), DSTORAGE_COMPRESSION_FORMAT_GDEFLATE) };
                        gdeflate_path = compression_support_label(sup).into();
                        unsafe { (qvtbl.close)(q.as_ptr()) };
                    }
                }
                // Zstd queue via CreateQueue1 declaring ZSTD (CreateQueue always returns NONE!)
                let qd_zs = DSTORAGE_QUEUE_DESC1 {
                    source_type: DSTORAGE_REQUEST_SOURCE_FILE,
                    capacity: DSTORAGE_MIN_QUEUE_CAPACITY,
                    priority: DSTORAGE_PRIORITY_NORMAL,
                    _pad0: [0; 5],
                    name: std::ptr::null(),
                    device: device.as_raw(),
                    compression_format: DSTORAGE_COMPRESSION_FORMAT_ZSTD,
                    _pad1: [0; 3],
                    uses_gacl_shuffle_transform: 0,
                };
                let mut qptr2: *mut c_void = std::ptr::null_mut();
                if unsafe { (fvtbl.create_queue1)(factory.as_ptr(), &qd_zs, &IID_IDSTORAGE_QUEUE4, &mut qptr2) }.is_ok() {
                    if let Some(q) = ComPtr::new(qptr2) {
                        let qvtbl = unsafe { q.vtbl::<IDStorageQueue4Vtbl>() };
                        let sup = unsafe { (qvtbl.get_compression_support)(q.as_ptr(), DSTORAGE_COMPRESSION_FORMAT_ZSTD) };
                        zstd_path = compression_support_label(sup).into();
                        unsafe { (qvtbl.close)(q.as_ptr()) };
                    }
                }
                // GACL shuffle queue check
                let qd_gacl = DSTORAGE_QUEUE_DESC1 {
                    source_type: DSTORAGE_REQUEST_SOURCE_FILE,
                    capacity: DSTORAGE_MIN_QUEUE_CAPACITY,
                    priority: DSTORAGE_PRIORITY_NORMAL,
                    _pad0: [0; 5],
                    name: std::ptr::null(),
                    device: device.as_raw(),
                    compression_format: DSTORAGE_COMPRESSION_FORMAT_ZSTD,
                    _pad1: [0; 3],
                    uses_gacl_shuffle_transform: 1,
                };
                let mut qptr3: *mut c_void = std::ptr::null_mut();
                if unsafe { (fvtbl.create_queue1)(factory.as_ptr(), &qd_gacl, &IID_IDSTORAGE_QUEUE4, &mut qptr3) }.is_ok() {
                    if let Some(q) = ComPtr::new(qptr3) {
                        let qvtbl = unsafe { q.vtbl::<IDStorageQueue4Vtbl>() };
                        gacl_supported = true;
                        unsafe { (qvtbl.close)(q.as_ptr()) };
                    }
                }
            }
        }
        adapters.push(AdapterProbe {
            index: i as u32,
            name,
            is_warp,
            vram_bytes: desc.DedicatedVideoMemory as u64,
            gdeflate_path,
            zstd_path,
            gacl_supported,
        });
    }

    DsProbe {
        available: true,
        version,
        dll_path: Some(lib.dll_path.clone()),
        adapters,
        bypassio,
        error: None,
    }
}

// ============================================================================
// Archive preparation using DStorageCreateCompressionCodec
// ============================================================================

pub fn parse_format(name: &str) -> Result<(u8, bool, bool), String> {
    match name.trim().to_ascii_lowercase().as_str() {
        "" | "none" | "uncompressed" => Ok((DSTORAGE_COMPRESSION_FORMAT_NONE, false, false)),
        "gdeflate" | "gpugdeflate" => Ok((DSTORAGE_COMPRESSION_FORMAT_GDEFLATE, false, false)),
        "cpugdeflate" => Ok((DSTORAGE_COMPRESSION_FORMAT_GDEFLATE, true, false)),
        "zstd" | "gpuzstd" => Ok((DSTORAGE_COMPRESSION_FORMAT_ZSTD, false, false)),
        "cpuzstd" => Ok((DSTORAGE_COMPRESSION_FORMAT_ZSTD, true, false)),
        "gacl" | "gpugacl" => Ok((DSTORAGE_COMPRESSION_FORMAT_ZSTD, false, true)),
        "cpugacl" => Ok((DSTORAGE_COMPRESSION_FORMAT_ZSTD, true, true)),
        other => Err(format!("unknown DirectStorage format '{other}'")),
    }
}

/// Compresses `source_bytes` into `archive_path` + `<archive_path>.metadata` using
/// `DStorageCreateCompressionCodec` (for `none`, `gdeflate`, or `zstd`).
pub fn prepare_archive_from_bytes(
    source_bytes: &[u8],
    archive_path: &Path,
    chunk_size_bytes: u32,
    compression_format: u8,
) -> Result<ArchiveMeta, String> {
    let chunk_sz = chunk_size_bytes.max(4096) as usize;
    let mut codec: Option<ComPtr> = None;
    if compression_format != DSTORAGE_COMPRESSION_FORMAT_NONE {
        let lib = load_ds_lib()?;
        let create_codec = lib
            .create_codec
            .ok_or_else(|| "DStorageCreateCompressionCodec missing in dstorage.dll".to_string())?;
        let mut cptr: *mut c_void = std::ptr::null_mut();
        let hr = unsafe { create_codec(compression_format, 0, &IID_IDSTORAGE_COMPRESSION_CODEC, &mut cptr) };
        if hr.is_err() || cptr.is_null() {
            return Err(format!("DStorageCreateCompressionCodec({compression_format}) failed: 0x{:08x}", hr.0 as u32));
        }
        codec = ComPtr::new(cptr);
    }

    let mut out = File::create(archive_path).map_err(|e| format!("create {}: {e}", archive_path.display()))?;
    let mut chunks = Vec::new();
    let mut offset = 0u32;
    let mut largest_comp = 0u32;
    let mut total_uncomp = 0u32;

    for slice in source_bytes.chunks(chunk_sz) {
        let written_bytes: Vec<u8> = if let Some(ref c) = codec {
            let cvtbl = unsafe { c.vtbl::<IDStorageCompressionCodecVtbl>() };
            let bound = unsafe { (cvtbl.compress_buffer_bound)(c.as_ptr(), slice.len()) };
            let mut dst = vec![0u8; bound.max(slice.len() + 1024)];
            let mut actual = 0usize;
            let hr = unsafe {
                (cvtbl.compress_buffer)(
                    c.as_ptr(),
                    slice.as_ptr() as *const c_void,
                    slice.len(),
                    DSTORAGE_COMPRESSION_DEFAULT,
                    dst.as_mut_ptr() as *mut c_void,
                    dst.len(),
                    &mut actual,
                )
            };
            if hr.is_err() {
                return Err(format!("CompressBuffer failed: 0x{:08x}", hr.0 as u32));
            }
            dst.truncate(actual);
            dst
        } else {
            slice.to_vec()
        };

        out.write_all(&written_bytes).map_err(|e| format!("write archive: {e}"))?;
        let csize = written_bytes.len() as u32;
        let usize_u32 = slice.len() as u32;
        largest_comp = largest_comp.max(csize);
        total_uncomp = total_uncomp.saturating_add(usize_u32);
        chunks.push(ChunkMeta {
            offset: u64::from(offset),
            compressed_size: csize,
            uncompressed_size: usize_u32,
            transform_type: 0,
        });
        offset = offset.saturating_add(csize);
    }
    out.flush().map_err(|e| format!("flush archive: {e}"))?;
    drop(out);

    let meta = ArchiveMeta {
        chunk_size_bytes: chunk_sz as u32,
        uncompressed_size: total_uncomp,
        compressed_size: offset,
        largest_compressed_chunk_size: largest_comp,
        archive_last_write_low: 0,
        archive_last_write_high: 0,
        chunks,
    };
    let meta_path = PathBuf::from(format!("{}.metadata", archive_path.display()));
    meta.save_to(&meta_path)?;
    Ok(meta)
}

// ============================================================================
// Benchmark execution (`run_ds_test`)
// ============================================================================

#[derive(Clone, Debug, Default)]
pub struct DsRunParams {
    pub name: String,
    pub drive: String,
    /// Path to an existing file (uncompressed direct reads), a `.mds` archive, or a `.metadata` archive.
    pub file_path: PathBuf,
    pub file_size: u64,
    pub request_size: u32,
    pub backlog: u32,
    pub batch_size: u32,
    pub queue_capacity: u16,
    pub staging_mb: u32,
    pub secs: u64,
    pub sustained: bool,
    pub format: String,      // "uncompressed", "gpugdeflate", "cpugdeflate", "gpuzstd", "cpuzstd", "gpugacl", "cpugacl"
    pub destination: String, // "memory" or "gpu"
    pub adapter_index: Option<u32>,
    pub use_warp: bool,
    pub cpu_decomp_threads: Option<i32>,
    pub submit_threads: Option<u32>,
    /// Fixed VRAM ring buffer size in MiB (at least 1, no upper limit of MapIO's own; default 256 or 512 MiB by workload).
    pub vram_ring_mb: Option<u32>,
    /// "sequential" | "random" | "mixed_game" (None derives from `seq`).
    pub access_pattern: Option<String>,
    /// "sustained" | "level_load" | "open_world_random" | "sustained_thermal"
    pub workload_mode: Option<String>,
    pub validate_sha256: Option<[u8; 32]>,
    pub validate_spot_chunks: Option<usize>,
    pub validate_full: bool,
    pub seq: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DsRunOutcome {
    pub ds_version: String,
    pub ds_format: String,
    pub ds_decomp_path: String,
    pub destination: String,
    pub adapter: String,
    pub bypassio: String,
    pub staging_mb: u32,
    pub vram_ring_mb: u32,
    pub ring_wraps: u64,
    pub time_to_load_s: Option<f64>,
    pub secs: f64,
    pub disk_bytes: u64,
    pub output_bytes: u64,
    pub disk_mb_s: f64,
    pub output_mb_s: f64,
    pub ratio: f64,
    pub cpu_ms_per_gb: f64,
    pub batches: u64,
    pub requests: u64,
    pub batch_lat_avg_us: f64,
    pub batch_lat_p50_us: f64,
    pub batch_lat_p99_us: f64,
    pub batch_lat_max_us: f64,
    pub series_output_bps: Vec<f64>,
    pub validated: Option<bool>,
    pub partial: bool,
    pub flags: Vec<String>,
}

fn process_cpu_ms() -> f64 {
    let mut create = FILETIME::default();
    let mut exit = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    if unsafe { GetProcessTimes(GetCurrentProcess(), &mut create, &mut exit, &mut kernel, &mut user) }.is_ok() {
        let k = ((kernel.dwHighDateTime as u64) << 32) | (kernel.dwLowDateTime as u64);
        let u = ((user.dwHighDateTime as u64) << 32) | (user.dwLowDateTime as u64);
        (k + u) as f64 / 10_000.0 // 100ns ticks -> ms
    } else {
        0.0
    }
}

fn percentile_sorted(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() as f64 - 1.0) * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn check_queue_error(queue: &ComPtr) -> Result<(), String> {
    let qvtbl = unsafe { queue.vtbl::<IDStorageQueue4Vtbl>() };
    let mut rec = DSTORAGE_ERROR_RECORD {
        failure_count: 0,
        _pad: 0,
        first_failure: DSTORAGE_ERROR_FIRST_FAILURE {
            hresult: HRESULT(0),
            command_type: -1,
            payload: [0; 86],
        },
    };
    unsafe { (qvtbl.retrieve_error_record)(queue.as_ptr(), &mut rec) };
    if rec.failure_count > 0 || rec.first_failure.hresult.is_err() {
        return Err(format!(
            "DirectStorage queue error: failure_count={}, hresult=0x{:08x}, cmd_type={}",
            rec.failure_count,
            rec.first_failure.hresult.0 as u32,
            rec.first_failure.command_type
        ));
    }
    Ok(())
}

/// Generates a deterministic permutation of `0..len` for full-span random / mixed-game chunk access.
fn build_chunk_order(len: usize, random: bool, seed: u64) -> Vec<usize> {
    let mut order: Vec<usize> = (0..len).collect();
    if random && len > 1 {
        let mut s = seed ^ (len as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        for i in (1..len).rev() {
            let j = (splitmix64(&mut s) as usize) % (i + 1);
            order.swap(i, j);
        }
    }
    order
}

/// Summarizes measured DirectStorage batch durations in microseconds, returning `None` when no
/// batch was completed so callers can distinguish absent latency from `0.0`.
pub(crate) fn summarize_batch_latencies(batch_lats_us: &[f64]) -> Option<(f64, f64, f64, f64)> {
    if batch_lats_us.is_empty() {
        return None;
    }
    let mut sorted = batch_lats_us.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let avg = batch_lats_us.iter().sum::<f64>() / batch_lats_us.len() as f64;
    let p50 = percentile_sorted(&sorted, 0.50);
    let p99 = percentile_sorted(&sorted, 0.99);
    let max = sorted.last().copied().unwrap_or(0.0);
    Some((avg, p50, p99, max))
}

/// Runs a DirectStorage 1.4.0 benchmark test. Keeps partial results if `stop` is triggered.
pub fn run_ds_test(params: &DsRunParams, stop: &AtomicBool) -> Result<DsRunOutcome, String> {
    let lib = load_ds_lib()?;
    let (comp_fmt, force_cpu, req_gacl) = parse_format(&params.format)?;
    let use_gpu_dest = params.destination.eq_ignore_ascii_case("gpu") || req_gacl;

    let _rt_guard = DS_RUNTIME_LOCK.lock();

    // Configure submit threads, CPU decompression threads, and GPU decomp toggle
    let mut cfg = DSTORAGE_CONFIGURATION2::default();
    if let Some(sub_th) = params.submit_threads {
        cfg.num_submit_threads = sub_th;
    }
    if let Some(th) = params.cpu_decomp_threads {
        cfg.num_builtin_cpu_decompression_threads = th;
    }
    if force_cpu {
        cfg.disable_gpu_decompression = 1;
    }
    if let Some(set_cfg2) = lib.set_config2 {
        let _ = unsafe { set_cfg2(&cfg) };
    } else if let Some(set_cfg1) = lib.set_config1 {
        let c1 = DSTORAGE_CONFIGURATION1 {
            num_submit_threads: cfg.num_submit_threads,
            num_builtin_cpu_decompression_threads: cfg.num_builtin_cpu_decompression_threads,
            disable_gpu_decompression: cfg.disable_gpu_decompression,
            ..Default::default()
        };
        let _ = unsafe { set_cfg1(&c1) };
    } else {
        let c0 = DSTORAGE_CONFIGURATION {
            num_submit_threads: cfg.num_submit_threads,
            num_builtin_cpu_decompression_threads: cfg.num_builtin_cpu_decompression_threads,
            disable_gpu_decompression: cfg.disable_gpu_decompression,
            ..Default::default()
        };
        let _ = unsafe { (lib.set_config)(&c0) };
    }

    let mut factory_ptr: *mut c_void = std::ptr::null_mut();
    let hr = unsafe { (lib.get_factory)(&IID_IDSTORAGE_FACTORY1, &mut factory_ptr) };
    if hr.is_err() || factory_ptr.is_null() {
        return Err(format!("DStorageGetFactory(IDStorageFactory1) failed: 0x{:08x}", hr.0 as u32));
    }
    let factory = ComPtr::new(factory_ptr).unwrap();
    let fvtbl = unsafe { factory.vtbl::<IDStorageFactory1Vtbl>() };

    // Detect `.mds` 64-bit streaming archive, or Microsoft `.metadata`, or raw file
    let mds_archive: Option<MdsArchive> = if MdsArchive::is_mds_file(&params.file_path) {
        Some(MdsArchive::load_meta(&params.file_path)?)
    } else {
        None
    };
    if let Some(ref mds) = mds_archive {
        if mds.header.compression_format != comp_fmt {
            return Err(format!(
                ".mds archive codec ({}) does not match requested format '{}' ({})",
                mds.header.compression_format, params.format, comp_fmt
            ));
        }
    }

    let meta_path = PathBuf::from(format!("{}.metadata", params.file_path.display()));
    let archive_meta: Option<ArchiveMeta> = if mds_archive.is_none() && meta_path.is_file() {
        Some(ArchiveMeta::load_from(&meta_path)?)
    } else {
        None
    };
    let is_archive = mds_archive.is_some() || archive_meta.is_some();
    let uses_gacl = req_gacl || archive_meta.as_ref().is_some_and(|m| m.uses_gacl_shuffle());

    // Set staging buffer size before creating any queues. The size is the user's (at least 1 MiB; no ceiling here: the
    // u32 byte count saturates at its width). A refusal from the API surfaces as its own HRESULT, never silently.
    let staging_mb = params.staging_mb.max(1);
    let staging_bytes = staging_mb.saturating_mul(1024 * 1024);
    unsafe { (fvtbl.set_staging_buffer_size)(factory.as_ptr(), staging_bytes) }
        .ok()
        .map_err(|e| format!("SetStagingBufferSize({staging_mb} MiB) failed: {e}"))?;

    // Pick D3D12 adapter & create device
    let adapters = enumerate_d3d12_adapters()?;
    if adapters.is_empty() {
        return Err("No D3D12 feature-level 12.1 adapter available".into());
    }
    let picked = if params.use_warp {
        adapters
            .iter()
            .find(|(_, _, is_warp)| *is_warp)
            .unwrap_or(&adapters[adapters.len() - 1])
    } else {
        let idx = params.adapter_index.unwrap_or(0) as usize;
        adapters.get(idx).unwrap_or(&adapters[0])
    };
    let adapter_label = format!(
        "{}{}",
        adapter_name(&picked.1),
        if picked.2 { " (WARP)" } else { "" }
    );
    let mut device_opt: Option<ID3D12Device> = None;
    unsafe { D3D12CreateDevice(&picked.0, D3D_FEATURE_LEVEL_12_1, &mut device_opt) }
        .map_err(|e| format!("D3D12CreateDevice failed: {e}"))?;
    let device = device_opt.ok_or_else(|| "D3D12CreateDevice returned null".to_string())?;

    // Create DirectStorage queue via IDStorageFactory1::CreateQueue1
    // The API's own range (dstorage.h; bindings in direct-storage 0.7.1: 128 and 8192). Outside it the API would refuse
    // the queue, so the run refuses first with the range; nothing is clamped to a different value.
    let q_cap = params.queue_capacity;
    if !(DSTORAGE_MIN_QUEUE_CAPACITY..=DSTORAGE_MAX_QUEUE_CAPACITY).contains(&q_cap) {
        return Err(format!("queue capacity {q_cap} is outside the DirectStorage range {DSTORAGE_MIN_QUEUE_CAPACITY} to {DSTORAGE_MAX_QUEUE_CAPACITY}"));
    }
    let qdesc = DSTORAGE_QUEUE_DESC1 {
        source_type: DSTORAGE_REQUEST_SOURCE_FILE,
        capacity: q_cap,
        priority: DSTORAGE_PRIORITY_NORMAL,
        _pad0: [0; 5],
        name: std::ptr::null(),
        device: device.as_raw(),
        compression_format: comp_fmt,
        _pad1: [0; 3],
        uses_gacl_shuffle_transform: if uses_gacl { 1 } else { 0 },
    };
    let mut qptr: *mut c_void = std::ptr::null_mut();
    let hr = unsafe { (fvtbl.create_queue1)(factory.as_ptr(), &qdesc, &IID_IDSTORAGE_QUEUE4, &mut qptr) };
    if hr.is_err() || qptr.is_null() {
        return Err(format!("CreateQueue1 failed: 0x{:08x}", hr.0 as u32));
    }
    let queue = ComPtr::new(qptr).unwrap();
    let qvtbl = unsafe { queue.vtbl::<IDStorageQueue4Vtbl>() };

    // Query actual decompression path
    let decomp_support = if comp_fmt == DSTORAGE_COMPRESSION_FORMAT_NONE {
        DSTORAGE_COMPRESSION_SUPPORT_NONE
    } else {
        unsafe { (qvtbl.get_compression_support)(queue.as_ptr(), comp_fmt) }
    };
    let ds_decomp_path = compression_support_label(decomp_support).to_string();

    // Open file via DirectStorage
    let wide_path = to_wide(&params.file_path.to_string_lossy());
    let mut file_ptr: *mut c_void = std::ptr::null_mut();
    let hr = unsafe { (fvtbl.open_file)(factory.as_ptr(), wide_path.as_ptr(), &IID_IDSTORAGE_FILE, &mut file_ptr) };
    if hr.is_err() || file_ptr.is_null() {
        unsafe { (qvtbl.close)(queue.as_ptr()) };
        return Err(format!(
            "IDStorageFactory::OpenFile({}) failed: 0x{:08x}",
            params.file_path.display(),
            hr.0 as u32
        ));
    }
    let ds_file = ComPtr::new(file_ptr).unwrap();

    // Create fence + Win32 event for batch completion
    let fence: ID3D12Fence = unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }
        .map_err(|e| format!("CreateFence failed: {e}"))?;
    let fence_event = unsafe { CreateEventW(None, false, false, None) }
        .map_err(|e| format!("CreateEventW failed: {e}"))?;

    let pattern_str = params
        .access_pattern
        .as_deref()
        .unwrap_or(if params.seq { "sequential" } else { "random" });
    let is_mixed_game = pattern_str.eq_ignore_ascii_case("mixed_game");
    let is_random_order = !pattern_str.eq_ignore_ascii_case("sequential")
        || params.workload_mode.as_deref() == Some("open_world_random");

    // Build chunk list: from `.mds`, `.metadata`, or full-span slices over `file_path`
    let req_sz = params.request_size.max(4096);
    let chunks: Vec<ChunkMeta> = if let Some(ref mds) = mds_archive {
        mds.to_chunk_metas()
    } else if let Some(ref meta) = archive_meta {
        meta.chunks.clone()
    } else {
        let fsize = if params.file_size > 0 {
            params.file_size
        } else {
            std::fs::metadata(&params.file_path)
                .map_err(|e| format!("stat {}: {e}", params.file_path.display()))?
                .len()
        };
        if is_mixed_game {
            let sizes = plan_chunk_sizes(fsize, req_sz, true, 0xCAFE_BABE_1234_5678);
            let mut off = 0u64;
            sizes
                .into_iter()
                .map(|sz| {
                    let c = ChunkMeta {
                        offset: off,
                        compressed_size: sz,
                        uncompressed_size: sz,
                        transform_type: 0,
                    };
                    off += u64::from(sz);
                    c
                })
                .collect()
        } else {
            // One chunk per request-sized step over the whole file (no step ceiling: every request-sized step is read).
            let n = (fsize / req_sz as u64).max(1) as usize;
            let mut table: Vec<ChunkMeta> = Vec::new();
            table.try_reserve_exact(n).map_err(|_| {
                format!("the chunk table for {n} requests ({} bytes) cannot be allocated", n.saturating_mul(std::mem::size_of::<ChunkMeta>()))
            })?;
            for i in 0..n {
                let off = (i as u64) * (req_sz as u64);
                let sz = (fsize - off).min(req_sz as u64) as u32;
                table.push(ChunkMeta { offset: off, compressed_size: sz, uncompressed_size: sz, transform_type: 0 });
            }
            table
        }
    };

    let total_uncomp_pass: u64 = chunks.iter().map(|c| c.uncompressed_size as u64).sum();
    let total_comp_pass: u64 = chunks.iter().map(|c| c.compressed_size as u64).sum();
    let largest_uncomp: u64 = chunks
        .iter()
        .map(|c| u64::from(c.uncompressed_size))
        .max()
        .unwrap_or(u64::from(req_sz))
        .max(4096);

    // Fixed 256-512 MiB VRAM ring buffer for GPU/streaming (bounded even for 8-32 GiB+ archives!)
    let min_ring_bytes = (largest_uncomp * 2).max(4096);
    let default_ring_mb: u32 = if total_uncomp_pass <= 32 * 1024 * 1024 {
        total_uncomp_pass.max(min_ring_bytes).div_ceil(1024 * 1024)
            .clamp(1, 256) as u32
    } else if staging_mb >= 256 {
        512
    } else {
        256
    };
    // No upper clamp: the ring is the size the user set (a size the GPU cannot allocate fails there, reported as such).
    let ring_mb = params.vram_ring_mb.map(|m| m.max(1)).unwrap_or(default_ring_mb);
    let dest_bytes_needed: u64 = (u64::from(ring_mb) * 1024 * 1024).max(min_ring_bytes);
    let actual_ring_mb = dest_bytes_needed.div_ceil(1024 * 1024) as u32;

    let batch_reqs = params
        .batch_size
        .max(1)
        .min((q_cap as u32 / 2).max(1)) as usize;

    let mut sys_buf: Vec<u8> = Vec::new();
    let mut gpu_buf: Option<ID3D12Resource> = None;

    if use_gpu_dest {
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            ..Default::default()
        };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: dest_bytes_needed,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_UNKNOWN,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let mut res: Option<ID3D12Resource> = None;
        unsafe {
            device.CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &desc,
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut res,
            )
        }
        .map_err(|e| format!("CreateCommittedResource(GPU buffer, {dest_bytes_needed} B) failed: {e}"))?;
        gpu_buf = res;
    } else {
        sys_buf = vec![0u8; dest_bytes_needed as usize];
    }

    // Streaming / spot-check validation into a bounded <=16 MiB memory buffer (safe on 8-32 GiB+ archives)
    let mut validated: Option<bool> = None;
    let mut fence_val: u64 = 1;

    let mut validate_indices = |indices: &[usize], check_full_hash: Option<[u8; 32]>, check_stream_sha: Option<[u8; 32]>| -> Result<bool, String> {
        let max_batch_bytes = (16 * 1024 * 1024usize).max(largest_uncomp as usize);
        let mut val_mem = vec![0u8; max_batch_bytes];
        let max_reqs = (q_cap as usize / 2).max(1);
        let mut stream_hasher = Sha256::new();
        let mut root_hasher = Sha256::new();
        let mut pos = 0usize;

        while pos < indices.len() {
            let mut dst_off = 0usize;
            let mut reqs = Vec::new();
            let mut batch_meta: Vec<(usize, usize, u32)> = Vec::new();

            while pos < indices.len() && reqs.len() < max_reqs {
                let cidx = indices[pos];
                let c = &chunks[cidx];
                let usz = c.uncompressed_size as usize;
                if !reqs.is_empty() && dst_off + usz > val_mem.len() {
                    break;
                }
                let mut r = DSTORAGE_REQUEST {
                    options: DSTORAGE_REQUEST_OPTIONS::new(
                        comp_fmt,
                        c.transform_type as u8,
                        DSTORAGE_REQUEST_SOURCE_FILE,
                        DSTORAGE_REQUEST_DESTINATION_MEMORY,
                    ),
                    source: DSTORAGE_SOURCE {
                        file: DSTORAGE_SOURCE_FILE {
                            source: ds_file.as_ptr(),
                            offset: c.offset,
                            size: c.compressed_size,
                            _pad: 0,
                        },
                    },
                    destination: DSTORAGE_DESTINATION {
                        memory: DSTORAGE_DESTINATION_MEMORY {
                            buffer: unsafe { val_mem.as_mut_ptr().add(dst_off) as *mut c_void },
                            size: c.uncompressed_size,
                            _pad: 0,
                        },
                    },
                    uncompressed_size: if comp_fmt == DSTORAGE_COMPRESSION_FORMAT_NONE { 0 } else { c.uncompressed_size },
                    _pad: 0,
                    cancellation_tag: 0,
                    name: std::ptr::null(),
                };
                if comp_fmt == DSTORAGE_COMPRESSION_FORMAT_NONE {
                    r.uncompressed_size = 0;
                }
                reqs.push(r);
                batch_meta.push((cidx, dst_off, c.uncompressed_size));
                dst_off += usz;
                pos += 1;
            }

            unsafe {
                fence
                    .SetEventOnCompletion(fence_val, fence_event)
                    .map_err(|e| format!("SetEventOnCompletion: {e}"))?;
                (qvtbl.enqueue_requests)(
                    queue.as_ptr(),
                    reqs.as_ptr(),
                    reqs.len() as u32,
                    std::ptr::null_mut(),
                    0,
                    DSTORAGE_ENQUEUE_REQUEST_FLAG_NONE,
                );
                (qvtbl.enqueue_signal)(queue.as_ptr(), fence.as_raw(), fence_val);
                (qvtbl.submit)(queue.as_ptr());
                if WaitForSingleObject(fence_event, INFINITE) != WAIT_OBJECT_0 {
                    return Err("WaitForSingleObject failed during validation".into());
                }
            }
            fence_val += 1;
            check_queue_error(&queue)?;

            for (cidx, off, len) in batch_meta {
                let slice = &val_mem[off..off + len as usize];
                if check_stream_sha.is_some() {
                    stream_hasher.update(slice);
                }
                if let Some(ref mds) = mds_archive {
                    let (dig, h64) = sha256_hash64(slice);
                    if h64 != mds.chunks[cidx].uncomp_hash64 {
                        return Ok(false);
                    }
                    if check_full_hash.is_some() {
                        root_hasher.update(dig);
                    } else {
                        let preset = AssetPreset::from_u8(mds.header.preset);
                        if preset != AssetPreset::Custom {
                            let expected_chunk = generate_asset_chunk(mds.header.seed, cidx as u64, len as usize, preset);
                            if slice != expected_chunk.as_slice() {
                                return Ok(false);
                            }
                        }
                    }
                }
            }
        }

        if let Some(expected_stream) = check_stream_sha {
            let actual: [u8; 32] = stream_hasher.finalize().into();
            return Ok(actual == expected_stream);
        }
        if let Some(expected_root) = check_full_hash {
            let actual: [u8; 32] = root_hasher.finalize().into();
            return Ok(actual == expected_root);
        }
        Ok(true)
    };

    if let Some(expected_hash) = params.validate_sha256 {
        let all: Vec<usize> = (0..chunks.len()).collect();
        let ok = validate_indices(&all, None, Some(expected_hash))?;
        validated = Some(ok);
        if !ok {
            unsafe {
                let _ = CloseHandle(fence_event);
                (qvtbl.close)(queue.as_ptr());
            }
            return Err("DirectStorage validation failed: SHA-256 mismatch".into());
        }
    } else if params.validate_full {
        if let Some(ref mds) = mds_archive {
            let all: Vec<usize> = (0..chunks.len()).collect();
            let ok = validate_indices(&all, Some(mds.header.source_sha256), None)?;
            validated = Some(ok);
            if !ok {
                unsafe {
                    let _ = CloseHandle(fence_event);
                    (qvtbl.close)(queue.as_ptr());
                }
                return Err("DirectStorage .mds full validation failed: SHA-256 mismatch".into());
            }
        }
    } else if let Some(spot_n) = params.validate_spot_chunks {
        if spot_n > 0 && mds_archive.is_some() && !chunks.is_empty() {
            let count = spot_n.min(chunks.len());
            let mut picks = Vec::with_capacity(count);
            if count == 1 {
                picks.push(0);
            } else {
                for i in 0..count {
                    picks.push((i * (chunks.len() - 1)) / (count - 1));
                }
                picks.dedup();
            }
            let ok = validate_indices(&picks, None, None)?;
            validated = Some(ok);
            if !ok {
                unsafe {
                    let _ = CloseHandle(fence_event);
                    (qvtbl.close)(queue.as_ptr());
                }
                return Err("DirectStorage .mds spot-check validation failed: chunk mismatch".into());
            }
        }
    }

    let workload_mode = params.workload_mode.as_deref().unwrap_or("");
    let is_level_load = workload_mode.eq_ignore_ascii_case("level_load");
    let use_sustained = params.sustained
        || is_level_load
        || workload_mode.eq_ignore_ascii_case("sustained_thermal")
        || workload_mode.eq_ignore_ascii_case("open_world_random");

    let chunk_order = build_chunk_order(
        chunks.len(),
        is_random_order,
        mds_archive.as_ref().map(|m| m.header.seed).unwrap_or(0xA5A5_5A5A_1234_5678),
    );

    let dst_cap = dest_bytes_needed as usize;
    let half_ring = (dst_cap / 2).max(largest_uncomp as usize);
    let mut ring_cursor: usize = 0;
    let mut ring_wraps: u64 = 0;

    let mut build_ring_batch = |file_cursor: &mut usize,
                                inflight_range: Option<(usize, usize)>,
                                ring_cur: &mut usize,
                                wraps: &mut u64|
     -> (Vec<DSTORAGE_REQUEST>, u64, u64, Option<(usize, usize)>) {
        let mut reqs = Vec::with_capacity(batch_reqs);
        let mut disk_b = 0u64;
        let mut out_b = 0u64;
        let mut batch_start: Option<usize> = None;
        let mut batch_end: usize = 0;

        for _ in 0..batch_reqs {
            if is_level_load && *file_cursor >= chunk_order.len() {
                break;
            }
            let cidx = chunk_order[*file_cursor % chunk_order.len()];
            let c = &chunks[cidx];
            let usz = c.uncompressed_size as usize;

            if !reqs.is_empty() && (out_b as usize) + usz > half_ring {
                break;
            }

            if *ring_cur + usz > dst_cap {
                if !reqs.is_empty() {
                    break;
                }
                *ring_cur = 0;
                *wraps += 1;
            }

            if let Some((is, ie)) = inflight_range {
                if *ring_cur < ie && (*ring_cur + usz) > is {
                    if !reqs.is_empty() {
                        break;
                    }
                    *ring_cur = ie;
                    if *ring_cur + usz > dst_cap {
                        *ring_cur = 0;
                        *wraps += 1;
                    }
                }
            }

            let dst_off = *ring_cur;
            *ring_cur += usz;
            batch_start.get_or_insert(dst_off);
            batch_end = *ring_cur;

            let dest_type = if use_gpu_dest {
                DSTORAGE_REQUEST_DESTINATION_BUFFER
            } else {
                DSTORAGE_REQUEST_DESTINATION_MEMORY
            };
            let dest = if let Some(ref gb) = gpu_buf {
                DSTORAGE_DESTINATION {
                    buffer: DSTORAGE_DESTINATION_BUFFER {
                        resource: gb.as_raw(),
                        offset: dst_off as u64,
                        size: c.uncompressed_size,
                        _pad: 0,
                    },
                }
            } else {
                DSTORAGE_DESTINATION {
                    memory: DSTORAGE_DESTINATION_MEMORY {
                        buffer: unsafe { sys_buf.as_mut_ptr().add(dst_off) as *mut c_void },
                        size: c.uncompressed_size,
                        _pad: 0,
                    },
                }
            };
            reqs.push(DSTORAGE_REQUEST {
                options: DSTORAGE_REQUEST_OPTIONS::new(
                    comp_fmt,
                    c.transform_type as u8,
                    DSTORAGE_REQUEST_SOURCE_FILE,
                    dest_type,
                ),
                source: DSTORAGE_SOURCE {
                    file: DSTORAGE_SOURCE_FILE {
                        source: ds_file.as_ptr(),
                        offset: c.offset,
                        size: c.compressed_size,
                        _pad: 0,
                    },
                },
                destination: dest,
                uncompressed_size: if comp_fmt == DSTORAGE_COMPRESSION_FORMAT_NONE {
                    0
                } else {
                    c.uncompressed_size
                },
                _pad: 0,
                cancellation_tag: 0,
                name: std::ptr::null(),
            });
            disk_b += c.compressed_size as u64;
            out_b += c.uncompressed_size as u64;
            if is_level_load {
                *file_cursor += 1;
            } else {
                *file_cursor = (*file_cursor + 1) % chunk_order.len();
            }
        }
        let range = batch_start.map(|s| (s, batch_end));
        (reqs, disk_b, out_b, range)
    };

    // Measurement loop
    let target_dur = Duration::from_secs(params.secs.max(1));
    let mut cursor = 0usize;
    let mut total_disk = 0u64;
    let mut total_out = 0u64;
    let mut total_reqs = 0u64;
    let mut total_batches = 0u64;
    let mut batch_lats_us: Vec<f64> = Vec::new();
    let mut series_output_bps: Vec<f64> = Vec::new();
    let mut partial = false;

    let cpu_start_ms = process_cpu_ms();
    let t_start = Instant::now();
    let mut bin_start = t_start;
    let mut bin_out_bytes = 0u64;

    if use_sustained {
        let (b0, d0, o0, r0) = build_ring_batch(&mut cursor, None, &mut ring_cursor, &mut ring_wraps);
        if !b0.is_empty() {
            let mut inflight_t = Instant::now();
            let mut inflight_disk = d0;
            let mut inflight_out = o0;
            let mut inflight_reqs = b0.len() as u64;
            let mut inflight_range = r0;
            let mut wait_fv = fence_val;

            unsafe {
                (qvtbl.enqueue_requests)(
                    queue.as_ptr(),
                    b0.as_ptr(),
                    b0.len() as u32,
                    std::ptr::null_mut(),
                    0,
                    DSTORAGE_ENQUEUE_REQUEST_FLAG_NONE,
                );
                (qvtbl.enqueue_signal)(queue.as_ptr(), fence.as_raw(), wait_fv);
                (qvtbl.submit)(queue.as_ptr());
            }
            drop(b0);

            loop {
                let stopping = stop.load(Ordering::Relaxed);
                let more_chunks = !is_level_load || cursor < chunk_order.len();
                let time_ok = is_level_load || t_start.elapsed() < target_dur;
                let keep_going = !stopping && more_chunks && time_ok;
                if stopping {
                    partial = true;
                }
                #[allow(clippy::type_complexity)] // the nested type is the stored shape; an alias would only move it
                let mut next_info: Option<(u64, u64, u64, u64, Instant, Option<(usize, usize)>)> = None;
                if keep_going {
                    let (bn, dn, on, rn) =
                        build_ring_batch(&mut cursor, inflight_range, &mut ring_cursor, &mut ring_wraps);
                    if !bn.is_empty() {
                        fence_val += 1;
                        let nreqs = bn.len() as u64;
                        let tn = Instant::now();
                        unsafe {
                            (qvtbl.enqueue_requests)(
                                queue.as_ptr(),
                                bn.as_ptr(),
                                bn.len() as u32,
                                std::ptr::null_mut(),
                                0,
                                DSTORAGE_ENQUEUE_REQUEST_FLAG_NONE,
                            );
                            (qvtbl.enqueue_signal)(queue.as_ptr(), fence.as_raw(), fence_val);
                            (qvtbl.submit)(queue.as_ptr());
                        }
                        next_info = Some((fence_val, dn, on, nreqs, tn, rn));
                    }
                }

                unsafe {
                    fence
                        .SetEventOnCompletion(wait_fv, fence_event)
                        .map_err(|e| format!("SetEventOnCompletion: {e}"))?;
                    WaitForSingleObject(fence_event, INFINITE);
                }
                check_queue_error(&queue)?;
                let batch_us = inflight_t.elapsed().as_secs_f64() * 1e6;
                batch_lats_us.push(batch_us);
                total_disk += inflight_disk;
                total_out += inflight_out;
                total_reqs += inflight_reqs;
                total_batches += 1;
                bin_out_bytes += inflight_out;

                let bin_dt = bin_start.elapsed().as_secs_f64();
                if bin_dt >= 0.1 {
                    series_output_bps.push(bin_out_bytes as f64 / bin_dt);
                    bin_out_bytes = 0;
                    bin_start = Instant::now();
                }

                if let Some((nfv, nd, no, nr, nt, nrange)) = next_info {
                    wait_fv = nfv;
                    inflight_disk = nd;
                    inflight_out = no;
                    inflight_reqs = nr;
                    inflight_t = nt;
                    inflight_range = nrange;
                } else {
                    break;
                }
            }
        }
    } else {
        while t_start.elapsed() < target_dur {
            if stop.load(Ordering::Relaxed) {
                partial = true;
                break;
            }
            let (bn, dn, on, _rn) = build_ring_batch(&mut cursor, None, &mut ring_cursor, &mut ring_wraps);
            if bn.is_empty() {
                break;
            }
            let nreqs = bn.len() as u64;
            let tb = Instant::now();
            unsafe {
                fence
                    .SetEventOnCompletion(fence_val, fence_event)
                    .map_err(|e| format!("SetEventOnCompletion: {e}"))?;
                (qvtbl.enqueue_requests)(
                    queue.as_ptr(),
                    bn.as_ptr(),
                    bn.len() as u32,
                    std::ptr::null_mut(),
                    0,
                    DSTORAGE_ENQUEUE_REQUEST_FLAG_NONE,
                );
                (qvtbl.enqueue_signal)(queue.as_ptr(), fence.as_raw(), fence_val);
                (qvtbl.submit)(queue.as_ptr());
                WaitForSingleObject(fence_event, INFINITE);
            }
            check_queue_error(&queue)?;
            batch_lats_us.push(tb.elapsed().as_secs_f64() * 1e6);
            total_disk += dn;
            total_out += on;
            total_reqs += nreqs;
            total_batches += 1;
            bin_out_bytes += on;
            let bin_dt = bin_start.elapsed().as_secs_f64();
            if bin_dt >= 0.1 {
                series_output_bps.push(bin_out_bytes as f64 / bin_dt);
                bin_out_bytes = 0;
                bin_start = Instant::now();
            }
            fence_val += 1;
        }
    }

    let elapsed_s = t_start.elapsed().as_secs_f64().max(1e-6);
    let time_to_load_s = if is_level_load { Some(elapsed_s) } else { None };
    let cpu_ms = (process_cpu_ms() - cpu_start_ms).max(0.0);

    unsafe {
        let _ = CloseHandle(fence_event);
        (qvtbl.close)(queue.as_ptr());
    }
    drop(ds_file);
    drop(gpu_buf);

    let disk_mb_s = (total_disk as f64 / elapsed_s) / 1e6;
    let output_mb_s = (total_out as f64 / elapsed_s) / 1e6;
    let ratio = if total_out > 0 {
        total_disk as f64 / total_out as f64
    } else if total_uncomp_pass > 0 {
        total_comp_pass as f64 / total_uncomp_pass as f64
    } else {
        1.0
    };
    let output_gb = total_out as f64 / 1e9;
    let cpu_ms_per_gb = if output_gb > 0.0 { cpu_ms / output_gb } else { 0.0 };

    let (batch_lat_avg_us, batch_lat_p50_us, batch_lat_p99_us, batch_lat_max_us) =
        summarize_batch_latencies(&batch_lats_us).unwrap_or((0.0, 0.0, 0.0, 0.0));

    let bypassio = query_bypassio(&params.drive);
    let mut flags = Vec::new();
    if comp_fmt != DSTORAGE_COMPRESSION_FORMAT_NONE && ds_decomp_path == "CPU_FALLBACK" && !force_cpu {
        flags.push("ds_cpu_fallback".to_string());
    }
    if bypassio.to_ascii_lowercase().contains("not supported")
        || bypassio.to_ascii_lowercase().contains("partially supported")
        || bypassio.to_ascii_lowercase().contains("disabled")
    {
        flags.push("ds_bypassio_off".to_string());
    }
    if partial {
        flags.push("partial_stopped".to_string());
    }
    if !is_archive && params.file_size == 0 && chunks.is_empty() {
        flags.push("ds_empty_file".to_string());
    }

    Ok(DsRunOutcome {
        ds_version: dstorage_dll_version(),
        ds_format: params.format.clone(),
        ds_decomp_path,
        destination: if use_gpu_dest { "gpu".into() } else { "memory".into() },
        adapter: adapter_label,
        bypassio,
        staging_mb,
        vram_ring_mb: actual_ring_mb,
        ring_wraps,
        time_to_load_s,
        secs: elapsed_s,
        disk_bytes: total_disk,
        output_bytes: total_out,
        disk_mb_s,
        output_mb_s,
        ratio,
        cpu_ms_per_gb,
        batches: total_batches,
        requests: total_reqs,
        batch_lat_avg_us,
        batch_lat_p50_us,
        batch_lat_p99_us,
        batch_lat_max_us,
        series_output_bps,
        validated,
        partial,
        flags,
    })
}

// ============================================================================
// Unit tests: struct layout vs dstorage.h, metadata round-trip, WARP 1 MiB read & hash validate
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench::pinned_dll::{require_runtime, skip_decision};
    use std::mem::{align_of, offset_of, size_of};

    /// Item 5 and 6: a set override is the only candidate (a refusal is then an error, never a fall-through); a blank
    /// override counts as unset; with no override the only other candidate is the installed copy under the tools root.
    /// No exe-folder candidate exists.
    #[test]
    fn override_is_the_only_candidate_when_set() {
        let root = Path::new(r"C:\mapio-data");
        let installed = root.join("tools").join("directstorage").join("dstorage.dll");
        assert_eq!(
            pick_ds_candidate(Some(std::ffi::OsStr::new(r"D:\pin\dstorage.dll")), Some(root)),
            DsCandidate::Override(PathBuf::from(r"D:\pin\dstorage.dll")),
            "a set override must be the only candidate"
        );
        assert_eq!(
            pick_ds_candidate(Some(std::ffi::OsStr::new("   ")), Some(root)),
            DsCandidate::Installed(installed.clone()),
            "a blank override is unset"
        );
        assert_eq!(
            pick_ds_candidate(Some(std::ffi::OsStr::new("")), Some(root)),
            DsCandidate::Installed(installed.clone()),
            "an empty override is unset"
        );
        assert_eq!(pick_ds_candidate(None, Some(root)), DsCandidate::Installed(installed));
        assert_eq!(pick_ds_candidate(None, None), DsCandidate::NotConfigured);
    }

    /// A non-Unicode override (an unpaired surrogate in the UTF-16 value) is still an override: it must not be read as
    /// unset and fall through to the installed copy.
    #[test]
    fn non_unicode_override_is_the_override_not_ignored() {
        use std::os::windows::ffi::OsStringExt;
        let root = Path::new(r"C:\mapio-data");
        let raw = std::ffi::OsString::from_wide(&[0x43, 0x3A, 0x5C, 0xD800]);
        assert!(raw.to_str().is_none(), "the fixture must be non-Unicode");
        assert_eq!(
            pick_ds_candidate(Some(raw.as_os_str()), Some(root)),
            DsCandidate::Override(PathBuf::from(raw.clone())),
            "a non-Unicode override must be the only candidate"
        );
        assert_eq!(
            pick_ds_candidate(Some(raw.as_os_str()), None),
            DsCandidate::Override(PathBuf::from(raw)),
            "a non-Unicode override is used even with no tools root"
        );
    }

    #[test]
    fn struct_layout_matches_dstorage_h_1_4_0() {
        assert_eq!(size_of::<DSTORAGE_QUEUE_DESC>(), 32);
        assert_eq!(align_of::<DSTORAGE_QUEUE_DESC>(), 8);
        assert_eq!(offset_of!(DSTORAGE_QUEUE_DESC, source_type), 0);
        assert_eq!(offset_of!(DSTORAGE_QUEUE_DESC, capacity), 8);
        assert_eq!(offset_of!(DSTORAGE_QUEUE_DESC, priority), 10);
        assert_eq!(offset_of!(DSTORAGE_QUEUE_DESC, name), 16);
        assert_eq!(offset_of!(DSTORAGE_QUEUE_DESC, device), 24);

        assert_eq!(size_of::<DSTORAGE_QUEUE_DESC1>(), 40);
        assert_eq!(align_of::<DSTORAGE_QUEUE_DESC1>(), 8);
        assert_eq!(offset_of!(DSTORAGE_QUEUE_DESC1, compression_format), 32);
        assert_eq!(offset_of!(DSTORAGE_QUEUE_DESC1, uses_gacl_shuffle_transform), 36);

        assert_eq!(size_of::<DSTORAGE_QUEUE_INFO>(), 40);
        assert_eq!(offset_of!(DSTORAGE_QUEUE_INFO, empty_slot_count), 32);
        assert_eq!(offset_of!(DSTORAGE_QUEUE_INFO, request_count_until_auto_submit), 34);

        assert_eq!(size_of::<DSTORAGE_QUEUE_INFO1>(), 48);
        assert_eq!(offset_of!(DSTORAGE_QUEUE_INFO1, empty_slot_count), 40);
        assert_eq!(offset_of!(DSTORAGE_QUEUE_INFO1, request_count_until_auto_submit), 42);

        assert_eq!(size_of::<DSTORAGE_REQUEST_OPTIONS>(), 16);
        assert_eq!(align_of::<DSTORAGE_REQUEST_OPTIONS>(), 8);

        assert_eq!(size_of::<DSTORAGE_SOURCE_FILE>(), 24);
        assert_eq!(offset_of!(DSTORAGE_SOURCE_FILE, offset), 8);
        assert_eq!(offset_of!(DSTORAGE_SOURCE_FILE, size), 16);
        assert_eq!(size_of::<DSTORAGE_SOURCE>(), 24);

        assert_eq!(size_of::<DSTORAGE_DESTINATION_MEMORY>(), 16);
        assert_eq!(size_of::<DSTORAGE_DESTINATION_BUFFER>(), 24);
        assert_eq!(size_of::<DSTORAGE_DESTINATION>(), 40);

        assert_eq!(size_of::<DSTORAGE_REQUEST>(), 104);
        assert_eq!(offset_of!(DSTORAGE_REQUEST, options), 0);
        assert_eq!(offset_of!(DSTORAGE_REQUEST, source), 16);
        assert_eq!(offset_of!(DSTORAGE_REQUEST, destination), 40);
        assert_eq!(offset_of!(DSTORAGE_REQUEST, uncompressed_size), 80);
        assert_eq!(offset_of!(DSTORAGE_REQUEST, cancellation_tag), 88);
        assert_eq!(offset_of!(DSTORAGE_REQUEST, name), 96);

        assert_eq!(size_of::<DSTORAGE_ERROR_FIRST_FAILURE>(), 696);
        assert_eq!(size_of::<DSTORAGE_ERROR_RECORD>(), 704);
        assert_eq!(offset_of!(DSTORAGE_ERROR_RECORD, first_failure), 8);

        assert_eq!(size_of::<DSTORAGE_CONFIGURATION>(), 28);
        assert_eq!(size_of::<DSTORAGE_CONFIGURATION1>(), 32);
        assert_eq!(size_of::<DSTORAGE_CONFIGURATION2>(), 48);
        assert_eq!(offset_of!(DSTORAGE_CONFIGURATION2, disable_gpu_decompression), 24);
        assert_eq!(offset_of!(DSTORAGE_CONFIGURATION2, force_file_buffering), 28);
        assert_eq!(offset_of!(DSTORAGE_CONFIGURATION2, creator_id), 32);
    }

    const RUNTIME_NOT_FOUND: &str = "DirectStorage runtime not found";

    /// True when no DirectStorage runtime is installed and the test may return. It prints the SKIPPED line, unless
    /// `MAPIO_REQUIRE_RUNTIME=1`: then the skip panics with `REQUIRED but skipped:`. Any other load error is left for
    /// the test's own call to report.
    fn skip_without_runtime(test: &str) -> bool {
        match load_ds_lib() {
            Err(e) if e.contains(RUNTIME_NOT_FOUND) => {
                let msg = format!("{test}: DirectStorage runtime not installed (set MAPIO_DSTORAGE_DLL to a verified dstorage.dll, or install it with Download engine)");
                match skip_decision(require_runtime(), &msg) {
                    Ok(()) => {
                        eprintln!("SKIPPED {msg}");
                        true
                    }
                    Err(m) => panic!("{m}"),
                }
            }
            _ => false,
        }
    }

    fn test_dir() -> PathBuf {
        let base = std::env::var_os("MAPIO_TEST_DIR")
            .filter(|d| !d.is_empty())
            .map(PathBuf::from)
            .expect("MAPIO_TEST_DIR must be set to an absolute path on G:, R: or M:; tests never default to a drive");
        assert!(crate::bench::test_drive_checked(&base), "MAPIO_TEST_DIR {} is not an absolute path on a test drive (RAM disk R: or M:, or G: when MAPIO_TEST_SERIALS lists the serial of the disk behind it)", base.display());
        let d = base.join("ds-unit");
        let _ = std::fs::create_dir_all(&d);
        d
    }

    #[test]
    fn chunk_table_metadata_round_trip() {
        let dir = test_dir();
        let meta_path = dir.join("roundtrip.bin.metadata");
        let orig = ArchiveMeta {
            chunk_size_bytes: 262_144,
            uncompressed_size: 524_288,
            compressed_size: 310_000,
            largest_compressed_chunk_size: 160_000,
            archive_last_write_low: 0x12345678,
            archive_last_write_high: 0x01DB_4567,
            chunks: vec![
                ChunkMeta { offset: 0, compressed_size: 160_000, uncompressed_size: 262_144, transform_type: 5 },
                ChunkMeta { offset: 160_000, compressed_size: 150_000, uncompressed_size: 262_144, transform_type: 1 },
            ],
        };
        orig.save_to(&meta_path).expect("save metadata");
        let loaded = ArchiveMeta::load_from(&meta_path).expect("load metadata");
        assert_eq!(orig, loaded);
        assert!(loaded.uses_gacl_shuffle());
        let _ = std::fs::remove_file(&meta_path);
    }

    #[test]
    #[ignore = "needs the pinned DirectStorage runtime: set MAPIO_DSTORAGE_DLL and run with --ignored"]
    fn warp_uncompressed_1mib_read_go_nogo_and_hash_validate() {
        if skip_without_runtime("warp_uncompressed_1mib_read_go_nogo_and_hash_validate") {
            return;
        }
        let p = probe(Some("G:"));
        assert!(p.available, "DirectStorage 1.4.0 probe failed: {:?}", p.error);
        assert!(p.adapters.iter().any(|a| a.is_warp), "WARP adapter not found in probe");

        let dir = test_dir();
        let src_path = dir.join("warp_1mib_uncomp.bin");
        let mut data = vec![0u8; 1024 * 1024];
        for (i, b) in data.iter_mut().enumerate() {
            *b = ((i.wrapping_mul(31) ^ (i >> 5)) & 0xFF) as u8;
        }
        std::fs::write(&src_path, &data).expect("write 1 MiB test file on G:");
        let expected: [u8; 32] = Sha256::digest(&data).into();

        let stop = AtomicBool::new(false);
        let outcome = run_ds_test(
            &DsRunParams {
                name: "WARP 1 MiB uncompressed".into(),
                drive: "G:".into(),
                file_path: src_path.clone(),
                file_size: data.len() as u64,
                request_size: 256 * 1024,
                backlog: 4,
                batch_size: 4,
                queue_capacity: 128,
                staging_mb: 32,
                secs: 1,
                sustained: false,
                format: "uncompressed".into(),
                destination: "memory".into(),
                adapter_index: None,
                use_warp: true,
                cpu_decomp_threads: None,
                validate_sha256: Some(expected),
                seq: true,
                ..Default::default()
            },
            &stop,
        )
        .expect("WARP 1 MiB uncompressed DirectStorage read failed");

        assert_eq!(outcome.validated, Some(true));
        assert!(outcome.output_bytes >= data.len() as u64);
        assert!(outcome.adapter.contains("WARP"));
        let _ = std::fs::remove_file(&src_path);
    }

    #[test]
    #[ignore = "needs the pinned DirectStorage runtime: set MAPIO_DSTORAGE_DLL and run with --ignored"]
    fn warp_gdeflate_and_zstd_hash_validate() {
        if skip_without_runtime("warp_gdeflate_and_zstd_hash_validate") {
            return;
        }
        let dir = test_dir();
        let mut data = vec![0u8; 1024 * 1024];
        for (i, b) in data.iter_mut().enumerate() {
            *b = ((i >> 3) & 0x3F) as u8 ^ ((i & 0x0F) as u8);
        }
        let expected: [u8; 32] = Sha256::digest(&data).into();

        for (fmt_name, fmt_id) in [
            ("cpugdeflate", DSTORAGE_COMPRESSION_FORMAT_GDEFLATE),
            ("cpuzstd", DSTORAGE_COMPRESSION_FORMAT_ZSTD),
        ] {
            let arch = dir.join(format!("warp_1mib_{fmt_name}.bin"));
            let meta = prepare_archive_from_bytes(&data, &arch, 256 * 1024, fmt_id)
                .expect("prepare compressed archive");
            assert!(meta.compressed_size < meta.uncompressed_size, "{fmt_name} should compress");

            let stop = AtomicBool::new(false);
            let outcome = run_ds_test(
                &DsRunParams {
                    name: format!("WARP 1 MiB {fmt_name}"),
                    drive: "G:".into(),
                    file_path: arch.clone(),
                    file_size: meta.compressed_size as u64,
                    request_size: 256 * 1024,
                    backlog: 4,
                    batch_size: 4,
                    queue_capacity: 128,
                    staging_mb: 32,
                    secs: 1,
                    sustained: false,
                    format: fmt_name.into(),
                    destination: "memory".into(),
                    adapter_index: None,
                    use_warp: true,
                    cpu_decomp_threads: None,
                    validate_sha256: Some(expected),
                    seq: true,
                    ..Default::default()
                },
                &stop,
            )
            .expect("WARP compressed DirectStorage read failed");

            assert_eq!(outcome.validated, Some(true));
            assert!(outcome.ratio < 1.0);
            let _ = std::fs::remove_file(&arch);
            let _ = std::fs::remove_file(format!("{}.metadata", arch.display()));
        }
    }

    #[test]
    #[ignore = "needs the pinned DirectStorage runtime: set MAPIO_DSTORAGE_DLL and run with --ignored"]
    fn mds_preset_ratios_and_streaming_validate() {
        if skip_without_runtime("mds_preset_ratios_and_streaming_validate") {
            return;
        }
        let dir = test_dir();
        let stop = AtomicBool::new(false);
        for (preset, lo, hi) in [
            (AssetPreset::RawAssets, 0.45, 0.55),
            (AssetPreset::GameMix, 0.70, 0.80),
            (AssetPreset::HighEntropy, 0.94, 1.02),
        ] {
            for (fmt_name, fmt_id) in [
                ("cpugdeflate", DSTORAGE_COMPRESSION_FORMAT_GDEFLATE),
                ("cpuzstd", DSTORAGE_COMPRESSION_FORMAT_ZSTD),
            ] {
                let p = dir.join(format!("mds_cal_{}_{}.mds", preset.as_str(), fmt_name));
                let mds = prepare_mds_archive(&MdsPrepConfig {
                    out_path: &p,
                    total_uncompressed_bytes: 4 * 1024 * 1024,
                    chunk_size_bytes: 256 * 1024,
                    mixed_chunks: false,
                    compression_format: fmt_id,
                    preset,
                    seed: 42,
                    threads: 4,
                    stop: Some(&stop),
                    progress: None,
                })
                .expect("prepare_mds_archive");
                let ratio = mds.header.total_compressed_bytes as f64 / mds.header.total_uncompressed_bytes as f64;
                eprintln!("preset={} fmt={} ratio={:.4}", preset.as_str(), fmt_name, ratio);
                assert!(
                    (lo..=hi).contains(&ratio),
                    "preset {} fmt {} ratio {:.4} outside [{:.2}, {:.2}]",
                    preset.as_str(),
                    fmt_name,
                    ratio,
                    lo,
                    hi
                );
                let loaded = MdsArchive::load_meta(&p).expect("load_meta");
                assert_eq!(mds, loaded);
                let out = run_ds_test(
                    &DsRunParams {
                        name: format!("mds {}", preset.as_str()),
                        drive: "G:".into(),
                        file_path: p.clone(),
                        request_size: 256 * 1024,
                        backlog: 4,
                        batch_size: 4,
                        queue_capacity: 128,
                        staging_mb: 32,
                        vram_ring_mb: Some(1),
                        secs: 1,
                        sustained: true,
                        format: fmt_name.into(),
                        destination: "memory".into(),
                        use_warp: true,
                        validate_spot_chunks: Some(4),
                        seq: true,
                        ..Default::default()
                    },
                    &stop,
                )
                .expect("run_ds_test on .mds");
                assert_eq!(out.validated, Some(true));
                assert!(out.ring_wraps >= 1, "expected ring wraps >= 1, got {}", out.ring_wraps);
                let _ = std::fs::remove_file(&p);
            }
        }
    }

    #[test]
    fn mds_over_4gib_header_and_chunk_table_round_trip() {
        let dir = test_dir();
        let path = dir.join("over_4gib_roundtrip.mds");
        let chunk_count = 32_768usize; // 32,768 * 256 KiB = 8 GiB
        let table_end = MDS_HEADER_SIZE + chunk_count * MDS_CHUNK_SIZE;
        let payload_offset = ((table_end + 4095) & !4095) as u64;
        let eight_gib = 8u64 * 1024 * 1024 * 1024;
        let six_gib = 6u64 * 1024 * 1024 * 1024;

        let mut chunks = Vec::with_capacity(chunk_count);
        let mut off = payload_offset;
        for i in 0..chunk_count {
            let csize = 196_608u32; // 0.75x of 256 KiB (~6 GiB compressed total)
            chunks.push(MdsChunk {
                offset: off,
                compressed_size: csize,
                uncompressed_size: 262_144,
                transform_type: 0,
                uncomp_hash64: (i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15),
            });
            off += u64::from(csize);
        }
        assert!(chunks.last().unwrap().offset > u64::from(u32::MAX), "must span past 4 GiB u32 cap");

        let header = MdsHeader {
            version: MDS_VERSION,
            compression_format: DSTORAGE_COMPRESSION_FORMAT_GDEFLATE,
            preset: AssetPreset::GameMix as u8,
            flags: 0,
            seed: 0xDEAD_BEEF_CAFE_BABE,
            chunk_count: chunk_count as u64,
            default_chunk_size: 262_144,
            largest_compressed_chunk: 196_608,
            largest_uncompressed_chunk: 262_144,
            total_uncompressed_bytes: eight_gib,
            total_compressed_bytes: six_gib,
            payload_offset,
            source_sha256: [0x5A; 32],
        };

        let mut raw = Vec::with_capacity(MDS_HEADER_SIZE + chunk_count * MDS_CHUNK_SIZE);
        raw.extend_from_slice(&header.to_bytes());
        for c in &chunks {
            raw.extend_from_slice(&c.offset.to_le_bytes());
            raw.extend_from_slice(&c.compressed_size.to_le_bytes());
            raw.extend_from_slice(&c.uncompressed_size.to_le_bytes());
            raw.extend_from_slice(&c.transform_type.to_le_bytes());
            raw.extend_from_slice(&0u32.to_le_bytes());
            raw.extend_from_slice(&c.uncomp_hash64.to_le_bytes());
        }
        std::fs::write(&path, &raw).expect("write >4 GiB .mds header+table");
        assert!(MdsArchive::is_mds_file(&path));

        let loaded = MdsArchive::load_meta(&path).expect("load >4 GiB .mds meta");
        assert_eq!(loaded.header, header);
        assert_eq!(loaded.chunks.len(), chunk_count);
        assert_eq!(loaded.chunks.last().unwrap(), chunks.last().unwrap());
        let metas = loaded.to_chunk_metas();
        assert_eq!(metas.last().unwrap().offset, chunks.last().unwrap().offset);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    #[ignore = "needs the pinned DirectStorage runtime: set MAPIO_DSTORAGE_DLL and run with --ignored"]
    fn warp_vram_ring_buffer_wraparound_level_load_and_full_validate() {
        if skip_without_runtime("warp_vram_ring_buffer_wraparound_level_load_and_full_validate") {
            return;
        }
        let dir = test_dir();
        let stop = AtomicBool::new(false);
        let path = dir.join("warp_ring_8mib_level_load.mds");
        let total = 8u64 * 1024 * 1024;
        let mds = prepare_mds_archive(&MdsPrepConfig {
            out_path: &path,
            total_uncompressed_bytes: total,
            chunk_size_bytes: 256 * 1024,
            mixed_chunks: false,
            compression_format: DSTORAGE_COMPRESSION_FORMAT_GDEFLATE,
            preset: AssetPreset::RawAssets,
            seed: 777,
            threads: 4,
            stop: Some(&stop),
            progress: None,
        })
        .expect("prepare 8 MiB .mds");
        assert_eq!(mds.header.total_uncompressed_bytes, total);

        let out = run_ds_test(
            &DsRunParams {
                name: "WARP 8 MiB level_load 1 MiB VRAM ring".into(),
                drive: "G:".into(),
                file_path: path.clone(),
                request_size: 256 * 1024,
                backlog: 4,
                batch_size: 4,
                queue_capacity: 128,
                staging_mb: 32,
                vram_ring_mb: Some(1),
                submit_threads: Some(2),
                workload_mode: Some("level_load".into()),
                secs: 30,
                sustained: true,
                format: "cpugdeflate".into(),
                destination: "gpu".into(),
                use_warp: true,
                validate_full: true,
                seq: true,
                ..Default::default()
            },
            &stop,
        )
        .expect("WARP level_load ring wraparound failed");

        assert_eq!(out.validated, Some(true));
        assert_eq!(out.vram_ring_mb, 1);
        assert!(out.ring_wraps >= 7, "expected >=7 ring wraps for 8 MiB in 1 MiB ring, got {}", out.ring_wraps);
        assert!(out.time_to_load_s.is_some());
        assert_eq!(out.output_bytes, total);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn random_and_mixed_game_chunk_planning() {
        let total = 64u64 * 1024 * 1024;
        let sizes = plan_chunk_sizes(total, 256 * 1024, true, 12345);
        assert_eq!(sizes.iter().map(|&s| u64::from(s)).sum::<u64>(), total);
        let unique: std::collections::BTreeSet<u32> = sizes.iter().copied().collect();
        assert!(unique.len() >= 4, "expected mixed chunk sizes across 64K-4M, got {unique:?}");
        assert!(sizes.iter().all(|&s| (64 * 1024..=4 * 1024 * 1024).contains(&s) && s % 4096 == 0));

        let order = build_chunk_order(1024, true, 999);
        assert_eq!(order.len(), 1024);
        let mut sorted = order.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, (0..1024).collect::<Vec<_>>());
        assert_ne!(order, (0..1024).collect::<Vec<_>>());
    }

    #[test]
    #[ignore = "needs the pinned DirectStorage runtime: set MAPIO_DSTORAGE_DLL and run with --ignored"]
    fn random_and_mixed_game_chunk_distribution() {
        // End-to-end WARP open_world_random mixed 64K-4M test
        if skip_without_runtime("random_and_mixed_game_chunk_distribution") {
            return;
        }
        let dir = test_dir();
        let stop = AtomicBool::new(false);
        let path = dir.join("warp_open_world_mixed.mds");
        prepare_mds_archive(&MdsPrepConfig {
            out_path: &path,
            total_uncompressed_bytes: 8 * 1024 * 1024,
            chunk_size_bytes: 256 * 1024,
            mixed_chunks: true,
            compression_format: DSTORAGE_COMPRESSION_FORMAT_ZSTD,
            preset: AssetPreset::GameMix,
            seed: 999,
            threads: 4,
            stop: Some(&stop),
            progress: None,
        })
        .expect("prepare mixed .mds");

        let out = run_ds_test(
            &DsRunParams {
                name: "WARP open_world_random mixed".into(),
                drive: "G:".into(),
                file_path: path.clone(),
                request_size: 256 * 1024,
                backlog: 4,
                batch_size: 4,
                queue_capacity: 128,
                staging_mb: 32,
                vram_ring_mb: Some(8),
                access_pattern: Some("mixed_game".into()),
                workload_mode: Some("open_world_random".into()),
                secs: 1,
                sustained: true,
                format: "cpuzstd".into(),
                destination: "gpu".into(),
                use_warp: true,
                validate_spot_chunks: Some(6),
                seq: false,
                ..Default::default()
            },
            &stop,
        )
        .expect("WARP open_world_random failed");
        assert_eq!(out.validated, Some(true));
        assert!(out.requests > 0);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn plan_chunk_sizes_handles_exact_4gib_and_8gib_multiples() {
        for gib in [4u64, 8u64] {
            let total = gib * 1024 * 1024 * 1024;
            let sizes = plan_chunk_sizes(total, 256 * 1024, false, 1);
            assert_eq!(sizes.len() as u64, total / (256 * 1024));
            assert_eq!(sizes.iter().map(|&s| u64::from(s)).sum::<u64>(), total);
        }
    }

    #[test]
    fn summarize_batch_latencies_distinguishes_empty_from_measured_batches() {
        assert!(summarize_batch_latencies(&[]).is_none());
        let (avg, p50, p99, max) =
            summarize_batch_latencies(&[100.0, 300.0, 200.0, 400.0]).expect("non-empty");
        assert!((avg - 250.0).abs() < 1e-9);
        assert!(p50 >= 200.0 && p50 <= 300.0);
        assert!(p99 >= 300.0 && p99 <= 400.0);
        assert!((max - 400.0).abs() < 1e-9);
    }
}
