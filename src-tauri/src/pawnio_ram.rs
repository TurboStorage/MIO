//! Pure-Rust PawnIO client for reading per-DIMM RAM temperatures over SMBus.
//!
//! Uses Microsoft-signed PawnIO (`\Device\PawnIO`) with official signed modules
//! `SmbusPIIX4.bin` (AMD FCH / AM4 / AM5) and `SmbusI801.bin` (Intel PCH).
//! Read-only: never writes to SMBus registers, and acquires the standard
//! `Global\Access_SMBUS.HTP.Method` mutex around bus transfers.

use crate::admin_dir::is_reparse;
use parking_lot::Mutex;
use std::ffi::c_void;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};

const SMBUS_PIIX4_BIN: &[u8] = include_bytes!("pawnio/SmbusPIIX4.bin");
const SMBUS_I801_BIN: &[u8] = include_bytes!("pawnio/SmbusI801.bin");

// CTL_CODE(41394, func, METHOD_BUFFERED=0, FILE_ANY_ACCESS=0)
const PAWNIO_DEVICE_TYPE: u32 = 41394;
const IOCTL_PIO_LOAD_BINARY: u32 = (PAWNIO_DEVICE_TYPE << 16) | (0x821 << 2);
const IOCTL_PIO_EXECUTE_FN: u32 = (PAWNIO_DEVICE_TYPE << 16) | (0x841 << 2);

const FN_NAME_LEN: usize = 32;
const I2C_SMBUS_READ: u64 = 1;
const I2C_SMBUS_BYTE_DATA: u64 = 2;
const I2C_SMBUS_WORD_DATA: u64 = 3;

struct PawnHandle(HANDLE);
unsafe impl Send for PawnHandle {}

impl Drop for PawnHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

impl PawnHandle {
    fn open() -> Option<Self> {
        for path in [r"\\.\GLOBALROOT\Device\PawnIO", r"\\.\PawnIO"] {
            let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
            let h = unsafe {
                CreateFileW(
                    PCWSTR(wide.as_ptr()),
                    GENERIC_READ.0 | GENERIC_WRITE.0,
                    FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                    None,
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    None,
                )
            };
            if let Ok(handle) = h {
                if !handle.is_invalid() {
                    return Some(Self(handle));
                }
            }
        }
        None
    }

    fn load_binary(&self, blob: &[u8]) -> bool {
        let mut returned = 0u32;
        unsafe {
            DeviceIoControl(
                self.0,
                IOCTL_PIO_LOAD_BINARY,
                Some(blob.as_ptr() as *const c_void),
                blob.len() as u32,
                None,
                0,
                Some(&mut returned),
                None,
            )
            .is_ok()
        }
    }

    fn execute(&self, fn_name: &str, args: &[u64], out: &mut [u64]) -> Option<usize> {
        let name_bytes = fn_name.as_bytes();
        if name_bytes.len() >= FN_NAME_LEN {
            return None;
        }
        let mut in_buf = vec![0u8; FN_NAME_LEN + args.len() * 8];
        in_buf[..name_bytes.len()].copy_from_slice(name_bytes);
        for (i, &v) in args.iter().enumerate() {
            in_buf[FN_NAME_LEN + i * 8..FN_NAME_LEN + (i + 1) * 8].copy_from_slice(&v.to_le_bytes());
        }
        let mut returned = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                self.0,
                IOCTL_PIO_EXECUTE_FN,
                Some(in_buf.as_ptr() as *const c_void),
                in_buf.len() as u32,
                if out.is_empty() { None } else { Some(out.as_mut_ptr() as *mut c_void) },
                (out.len() * 8) as u32,
                Some(&mut returned),
                None,
            )
            .is_ok()
        };
        if ok {
            Some(returned as usize / 8)
        } else {
            None
        }
    }

    fn smbus_read_byte(&self, addr: u8, reg: u8) -> Option<u8> {
        let mut out = [0u64; 1];
        let n = self.execute("ioctl_smbus_xfer", &[addr as u64, I2C_SMBUS_READ, reg as u64, I2C_SMBUS_BYTE_DATA], &mut out)?;
        if n >= 1 { Some((out[0] & 0xFF) as u8) } else { None }
    }

    fn smbus_read_word(&self, addr: u8, reg: u8) -> Option<u16> {
        let mut out = [0u64; 1];
        let n = self.execute("ioctl_smbus_xfer", &[addr as u64, I2C_SMBUS_READ, reg as u64, I2C_SMBUS_WORD_DATA], &mut out)?;
        if n >= 1 { Some((out[0] & 0xFFFF) as u16) } else { None }
    }
}

struct SmbusMutexGuard(HANDLE);

impl SmbusMutexGuard {
    fn acquire(timeout_ms: u32) -> Option<Self> {
        let wide: Vec<u16> = "Global\\Access_SMBUS.HTP.Method\0".encode_utf16().collect();
        let h = unsafe { CreateMutexW(None, false, PCWSTR(wide.as_ptr())).ok()? };
        let w = unsafe { WaitForSingleObject(h, timeout_ms) };
        if w == WAIT_OBJECT_0 || w == WAIT_ABANDONED {
            Some(Self(h))
        } else {
            unsafe {
                let _ = CloseHandle(h);
            }
            None
        }
    }
}

impl Drop for SmbusMutexGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = ReleaseMutex(self.0);
            let _ = CloseHandle(self.0);
        }
    }
}

/// Decode JEDEC JESD300-5 DDR5 SPD5118 thermal sensor (MR49 = LSB, MR50 = MSB).
/// 13-bit two's complement in bits [12:2], 0.25 °C resolution.
pub fn decode_spd5118_temp(lsb: u8, msb: u8) -> Option<f64> {
    let raw = (((msb as u16) << 8) | (lsb as u16)) & 0x1FFF;
    let signed = if (raw & 0x1000) != 0 {
        (raw as i16) - 0x2000
    } else {
        raw as i16
    };
    let c = (signed >> 2) as f64 * 0.25;
    if (5.0..=125.0).contains(&c) { Some(c) } else { None }
}

/// Decode JEDEC JC-42.4 DDR4 TSOD thermal sensor (register 0x05, SMBus word read).
/// 13-bit two's complement in bits [12:0] after big-endian byte swap, 0.0625 °C resolution.
pub fn decode_tsod_temp(smbus_word: u16) -> Option<f64> {
    let be = smbus_word.swap_bytes();
    let raw = be & 0x1FFF;
    let signed = if (raw & 0x1000) != 0 {
        (raw as i16) - 0x2000
    } else {
        raw as i16
    };
    let c = signed as f64 * 0.0625;
    if (5.0..=125.0).contains(&c) { Some(c) } else { None }
}

struct Session {
    handle: PawnHandle,
    ddr5_addrs: Vec<u8>,
    ddr4_addrs: Vec<u8>,
}

impl Session {
    fn init() -> Option<Self> {
        let handle = Self::load_smbus_module()?;
        let _guard = SmbusMutexGuard::acquire(500)?;

        // Probe DDR5 SPD5118 hubs on 0x50..=0x57 (MR0 == 0x51, MR1 == 0x18).
        let mut ddr5_addrs = Vec::new();
        for addr in 0x50u8..=0x57u8 {
            if let (Some(mr0), Some(mr1)) = (handle.smbus_read_byte(addr, 0x00), handle.smbus_read_byte(addr, 0x01)) {
                if mr0 == 0x51 && mr1 == 0x18 {
                    ddr5_addrs.push(addr);
                }
            }
        }

        // Fallback: probe DDR4 TSOD sensors on 0x18..=0x1F (Manufacturer ID reg 0x06 valid).
        let mut ddr4_addrs = Vec::new();
        if ddr5_addrs.is_empty() {
            for addr in 0x18u8..=0x1Fu8 {
                if let Some(mfr) = handle.smbus_read_word(addr, 0x06) {
                    if mfr != 0x0000 && mfr != 0xFFFF {
                        if let Some(w) = handle.smbus_read_word(addr, 0x05) {
                            if decode_tsod_temp(w).is_some() {
                                ddr4_addrs.push(addr);
                            }
                        }
                    }
                }
            }
        }

        Some(Self { handle, ddr5_addrs, ddr4_addrs })
    }

    fn load_smbus_module() -> Option<PawnHandle> {
        for bin in [SMBUS_PIIX4_BIN, SMBUS_I801_BIN] {
            let h = PawnHandle::open()?;
            if h.load_binary(bin) {
                let mut id = [0u64; 3];
                if h.execute("ioctl_identity", &[], &mut id).is_some() {
                    return Some(h);
                }
            }
        }
        None
    }

    fn read_temps(&self) -> Vec<(String, f64)> {
        let Some(_guard) = SmbusMutexGuard::acquire(500) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        if !self.ddr5_addrs.is_empty() {
            for (idx, &addr) in self.ddr5_addrs.iter().enumerate() {
                if let (Some(lsb), Some(msb)) = (self.handle.smbus_read_byte(addr, 0x31), self.handle.smbus_read_byte(addr, 0x32)) {
                    if let Some(c) = decode_spd5118_temp(lsb, msb) {
                        out.push((format!("DIMM #{}", idx + 1), c));
                    }
                }
            }
        } else if !self.ddr4_addrs.is_empty() {
            for (idx, &addr) in self.ddr4_addrs.iter().enumerate() {
                if let Some(w) = self.handle.smbus_read_word(addr, 0x05) {
                    if let Some(c) = decode_tsod_temp(w) {
                        out.push((format!("DIMM #{}", idx + 1), c));
                    }
                }
            }
        }
        out
    }
}

struct State {
    session: Option<Session>,
    last_init_attempt: Instant,
}

fn state() -> &'static Mutex<State> {
    static STATE: OnceLock<Mutex<State>> = OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(State {
            session: None,
            last_init_attempt: Instant::now() - Duration::from_secs(60),
        })
    })
}

/// Read per-DIMM RAM temperatures via PawnIO if installed.
/// Returns an empty Vec cleanly if PawnIO is not installed or no thermal hubs are found.
pub fn read_dimm_temps() -> Vec<(String, f64)> {
    let mut g = state().lock();
    if g.session.is_none() {
        // Retry opening PawnIO every 10s so installing it works without restarting MapIO.
        if g.last_init_attempt.elapsed() < Duration::from_secs(10) {
            return Vec::new();
        }
        g.last_init_attempt = Instant::now();
        g.session = Session::init();
    }
    if let Some(ref s) = g.session {
        let temps = s.read_temps();
        if !temps.is_empty() {
            return temps;
        }
    }
    Vec::new()
}

/// Pinned PawnIO installer. `src-tauri/windows/pawnio-download.ps1` (the installer's check script) holds the same
/// values; `pinned_values_match_the_installer_script` fails when they differ. Source: the official release at
/// https://github.com/namazso/PawnIO.Setup/releases/tag/2.2.0 (its SHA-256 is that release's asset digest and the
/// winget manifest namazso.PawnIO 2.2.0). Nothing else is ever run as the installer.
const PAWNIO_SETUP_VERSION: &str = "2.2.0";
const PAWNIO_SETUP_URL: &str = "https://github.com/namazso/PawnIO.Setup/releases/download/2.2.0/PawnIO_setup.exe";
const PAWNIO_SETUP_SHA256: &str = "1f519a22e47187f70a1379a48ca604981c4fcf694f4e65b734aaa74a9fba3032";
const PAWNIO_SETUP_SIGNER_ORG: &str = "namazso";
const PAWNIO_DOWNLOAD_TIMEOUT_SECS: u64 = 120;
const PAWNIO_SETUP_MAX_BYTES: u64 = 16 * 1024 * 1024;

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// Hash refusal, pure: the bytes must hash to `expected`. Used with the pinned hash for the download and again through
/// the held file before anything runs.
pub(crate) fn check_setup_hash(bytes: &[u8], expected: &str) -> Result<(), String> {
    let got = sha256_hex(bytes);
    if got != expected {
        return Err(format!("Refused: the PawnIO {PAWNIO_SETUP_VERSION} setup has SHA-256 {got}, not the pinned hash. Nothing was run."));
    }
    Ok(())
}

/// Signer refusal, pure: the Authenticode signer's organisation must be exactly the pinned signer.
pub(crate) fn check_pawnio_signer(org: Option<&str>) -> Result<(), String> {
    match org {
        Some(o) if o == PAWNIO_SETUP_SIGNER_ORG => Ok(()),
        Some(o) => Err(format!("Refused: the PawnIO setup is signed by {o:?}, not {PAWNIO_SETUP_SIGNER_ORG:?}. Nothing was run.")),
        None => Err("Refused: the PawnIO setup has no readable signer. Nothing was run.".into()),
    }
}

/// Opens the file for reading with FILE_SHARE_READ only: nobody else can open it for write or delete, or rename it,
/// while this handle lives. The hash and the signature check run under it, and so does the launch.
fn hold_file_no_write_delete(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ_ONLY: u32 = 0x1;
    std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ_ONLY).open(path)
}

/// Removes the download folder when the install ends, success or refusal. Declared before the held handle, so the
/// handle closes first.
struct WorkDirGuard(std::path::PathBuf);

impl Drop for WorkDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Downloads the pinned setup from its official release. A 120 s limit covers the whole request. The size is capped.
fn download_pawnio_setup() -> Result<Vec<u8>, String> {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(PAWNIO_DOWNLOAD_TIMEOUT_SECS))
        .user_agent("MapIO-Desktop/0.1")
        .build()
        .map_err(|e| format!("PawnIO download could not start its HTTP client: {e}. Nothing was run."))?;
    let mut resp = client.get(PAWNIO_SETUP_URL).send().map_err(|e| {
        format!("PawnIO download failed (no network, or no response within {PAWNIO_DOWNLOAD_TIMEOUT_SECS} s): {e}. Nothing was run.")
    })?;
    if !resp.status().is_success() {
        return Err(format!("PawnIO download failed with HTTP {}. Nothing was run.", resp.status()));
    }
    let mut bytes: Vec<u8> = Vec::new();
    crate::bench::tool_installer::copy_capped(&mut resp, &mut bytes, PAWNIO_SETUP_MAX_BYTES)
        .map_err(|e| format!("PawnIO download refused: {e}. Nothing was run."))?;
    Ok(bytes)
}

/// Authenticode check of a file on disk: returns the WinVerifyTrust result (0 = trusted chain) and the signer's
/// organisation (the O= attribute of the signing certificate), read before the state is closed.
fn authenticode_trust_and_signer_org(path: &std::path::Path) -> (i32, Option<String>) {
    use windows::core::GUID;
    use windows::Win32::Foundation::HWND;
    #[repr(C)]
    struct WinTrustFileInfo {
        cb_struct: u32,
        pcwsz_file_path: *const u16,
        h_file: HANDLE,
        pg_known_subject: *const GUID,
    }
    #[repr(C)]
    struct WinTrustData {
        cb_struct: u32,
        p_policy_callback_data: *mut c_void,
        p_sip_client_data: *mut c_void,
        dw_ui_choice: u32,
        fdw_revocation_checks: u32,
        dw_union_choice: u32,
        p_file: *mut WinTrustFileInfo,
        dw_state_action: u32,
        h_wvt_state_data: HANDLE,
        pwsz_url_reference: *const u16,
        dw_prov_flags: u32,
        dw_ui_context: u32,
        p_signature_settings: *mut c_void,
    }
    // Prefixes of CRYPT_PROVIDER_SGNR and CRYPT_PROVIDER_CERT (x64 layout): only the fields read here.
    #[repr(C)]
    struct CryptProviderCert {
        cb_struct: u32,
        p_cert: *const c_void,
    }
    #[repr(C)]
    struct CryptProviderSgnr {
        cb_struct: u32,
        sft_verify_as_of: [u32; 2],
        cs_cert_chain: u32,
        pas_cert_chain: *const CryptProviderCert,
    }
    #[link(name = "wintrust", kind = "raw-dylib")]
    extern "system" {
        fn WinVerifyTrust(hwnd: HWND, pg_action_id: *const GUID, p_wvt_data: *mut WinTrustData) -> i32;
        fn WTHelperProvDataFromStateData(h_state_data: HANDLE) -> *mut c_void;
        fn WTHelperGetProvSignerFromChain(p_prov_data: *mut c_void, idx_signer: u32, f_counter: i32, idx_counter: u32) -> *mut CryptProviderSgnr;
    }
    #[link(name = "crypt32", kind = "raw-dylib")]
    extern "system" {
        fn CertGetNameStringW(p_cert: *const c_void, dw_type: u32, dw_flags: u32, pv_type_para: *const c_void, psz: *mut u16, cch: u32) -> u32;
    }
    const WINTRUST_ACTION_GENERIC_VERIFY_V2: GUID = GUID::from_u128(0x00AAC56B_CD44_11D0_8CC2_00C04FC295EE);
    const WTD_UI_NONE: u32 = 2;
    const WTD_REVOKE_NONE: u32 = 0;
    const WTD_CHOICE_FILE: u32 = 1;
    const WTD_STATEACTION_VERIFY: u32 = 1;
    const WTD_STATEACTION_CLOSE: u32 = 2;
    const WTD_CACHE_ONLY_URL_RETRIEVAL: u32 = 0x1000_0000;
    const CERT_NAME_ATTR_TYPE: u32 = 3;
    const OID_ORGANIZATION: &[u8] = b"2.5.4.10\0";

    // Reads the O= attribute of the first certificate in the signer's chain. The state must still be open.
    unsafe fn signer_org(state: HANDLE, oid: &[u8], attr_type: u32) -> Option<String> {
        let prov = WTHelperProvDataFromStateData(state);
        if prov.is_null() {
            return None;
        }
        let sgnr = WTHelperGetProvSignerFromChain(prov, 0, 0, 0);
        if sgnr.is_null() || (*sgnr).cs_cert_chain == 0 || (*sgnr).pas_cert_chain.is_null() {
            return None;
        }
        let cert = (*(*sgnr).pas_cert_chain).p_cert;
        if cert.is_null() {
            return None;
        }
        let mut buf = vec![0u16; 256];
        let n = CertGetNameStringW(cert, attr_type, 0, oid.as_ptr() as *const c_void, buf.as_mut_ptr(), buf.len() as u32);
        if n <= 1 {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..(n as usize - 1)]))
    }

    let wide: Vec<u16> = {
        use std::os::windows::ffi::OsStrExt;
        path.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
    };
    let mut file_info = WinTrustFileInfo {
        cb_struct: std::mem::size_of::<WinTrustFileInfo>() as u32,
        pcwsz_file_path: wide.as_ptr(),
        h_file: HANDLE::default(),
        pg_known_subject: std::ptr::null(),
    };
    let mut data = WinTrustData {
        cb_struct: std::mem::size_of::<WinTrustData>() as u32,
        p_policy_callback_data: std::ptr::null_mut(),
        p_sip_client_data: std::ptr::null_mut(),
        dw_ui_choice: WTD_UI_NONE,
        fdw_revocation_checks: WTD_REVOKE_NONE,
        dw_union_choice: WTD_CHOICE_FILE,
        p_file: &mut file_info,
        dw_state_action: WTD_STATEACTION_VERIFY,
        h_wvt_state_data: HANDLE::default(),
        pwsz_url_reference: std::ptr::null(),
        dw_prov_flags: WTD_CACHE_ONLY_URL_RETRIEVAL,
        dw_ui_context: 0,
        p_signature_settings: std::ptr::null_mut(),
    };
    let hwnd = HWND((-1isize) as *mut c_void);
    let rc = unsafe { WinVerifyTrust(hwnd, &WINTRUST_ACTION_GENERIC_VERIFY_V2, &mut data) };
    let org = if rc == 0 { unsafe { signer_org(data.h_wvt_state_data, OID_ORGANIZATION, CERT_NAME_ATTR_TYPE) } } else { None };
    data.dw_state_action = WTD_STATEACTION_CLOSE;
    let _ = unsafe { WinVerifyTrust(hwnd, &WINTRUST_ACTION_GENERIC_VERIFY_V2, &mut data) };
    (rc, org)
}

/// The installer's file check, on the held file: trust chain must verify, and the signer must be namazso.
fn verify_pawnio_setup_signature(path: &std::path::Path) -> Result<(), String> {
    let (rc, org) = authenticode_trust_and_signer_org(path);
    if rc != 0 {
        return Err(format!("Refused: the PawnIO setup Authenticode trust check failed (0x{:08X}). Nothing was run.", rc as u32));
    }
    check_pawnio_signer(org.as_deref())
}

/// Exit code PawnIO's installer returns when the driver installed but a restart is needed (winget lists it as a success code).
const PAWNIO_SETUP_EXIT_RESTART_NEEDED: i32 = 3010;
/// Windows ERROR_ALREADY_EXISTS — returned when PawnIO is already installed.
const PAWNIO_SETUP_EXIT_ALREADY_EXISTS: i32 = 183;
const PAWNIO_RESTART_NEEDED_MSG: &str = "PawnIO installed; restart needed. Restart Windows to finish the driver setup. DIMM sensors appear after the restart.";

/// What a PawnIO installer exit code means to MapIO.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PawnioSetupExit {
    Installed,
    RestartNeeded,
    Failed(Option<i32>),
}

fn classify_pawnio_setup_exit(code: Option<i32>) -> PawnioSetupExit {
    match code {
        Some(0) | Some(PAWNIO_SETUP_EXIT_ALREADY_EXISTS) => PawnioSetupExit::Installed,
        Some(PAWNIO_SETUP_EXIT_RESTART_NEEDED) => PawnioSetupExit::RestartNeeded,
        other => PawnioSetupExit::Failed(other),
    }
}

/// Downloads the pinned PawnIO setup, verifies it, and runs it silently (`-install -silent`). Nothing is written to
/// disk until the download passes the pinned SHA-256. The file lives in `<data_root>\pawnio`, is re-hashed and
/// signature-checked while held (no write, delete or rename by anyone else), runs from there, and is removed afterwards.
pub fn install_pawnio(data_root: &std::path::Path) -> Result<String, String> {
    use std::io::{Read, Write};
    use std::os::windows::process::CommandExt;
    use std::path::PathBuf;
    use std::process::{Command, Stdio};

    if PawnHandle::open().is_some() {
        let mut g = state().lock();
        g.session = None;
        g.last_init_attempt = Instant::now() - Duration::from_secs(60);
        return Ok("PawnIO is already installed.".into());
    }

    let bytes = download_pawnio_setup()?;
    check_setup_hash(&bytes, PAWNIO_SETUP_SHA256)?;

    if !data_root.is_dir() || is_reparse(data_root) {
        return Err("MapIO's data folder is missing or is a link; PawnIO was not installed.".into());
    }
    let work: PathBuf = data_root.join("pawnio");
    if work.exists() {
        if is_reparse(&work) {
            return Err("MapIO's PawnIO download folder is a link; PawnIO was not installed.".into());
        }
        std::fs::remove_dir_all(&work).map_err(|e| format!("Could not clear the old PawnIO download folder: {e}"))?;
    }
    std::fs::create_dir_all(&work).map_err(|e| format!("Could not create the PawnIO download folder: {e}"))?;
    let _work_guard = WorkDirGuard(work.clone());
    let setup = work.join("PawnIO_setup.exe");
    {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&setup)
            .map_err(|e| format!("Could not write the PawnIO setup: {e}"))?;
        f.write_all(&bytes).map_err(|e| format!("Could not write the PawnIO setup: {e}"))?;
        f.sync_all().map_err(|e| format!("Could not flush the PawnIO setup: {e}"))?;
    }
    // From here to the end of the launch this handle denies every other writer, deleter and renamer. The hash and the
    // signature are taken through it, so what is checked is what runs.
    let mut held = hold_file_no_write_delete(&setup).map_err(|e| format!("Could not hold the PawnIO setup: {e}"))?;
    let mut on_disk: Vec<u8> = Vec::with_capacity(bytes.len());
    held.read_to_end(&mut on_disk).map_err(|e| format!("Could not re-read the PawnIO setup: {e}"))?;
    check_setup_hash(&on_disk, PAWNIO_SETUP_SHA256)?;
    verify_pawnio_setup_signature(&setup)?;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let status = Command::new(&setup)
        .args(["-install", "-silent"])
        .stdin(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map_err(|e| format!("Failed to launch PawnIO_setup.exe: {e}"))?;
    drop(held);

    let exit = classify_pawnio_setup_exit(status.code());
    if let PawnioSetupExit::Failed(code) = exit {
        return Err(format!("PawnIO installer exited with code {:?}. Make sure MapIO is running as Administrator.", code));
    }

    // Reset cached state so the very next sysmon tick probes DIMMs immediately.
    {
        let mut g = state().lock();
        g.session = None;
        g.last_init_attempt = Instant::now() - Duration::from_secs(60);
    }

    // 3010 means the driver is installed but Windows must restart before it loads, so the probe would fail now.
    if exit == PawnioSetupExit::RestartNeeded {
        return Ok(PAWNIO_RESTART_NEEDED_MSG.into());
    }

    if PawnHandle::open().is_some() {
        Ok("PawnIO installed. Reading DIMM sensors…".into())
    } else {
        Ok("PawnIO installer finished; sensors will appear shortly.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_exit_0_is_installed() {
        assert_eq!(classify_pawnio_setup_exit(Some(0)), PawnioSetupExit::Installed);
    }


    #[test]
    fn setup_exit_3010_is_restart_needed_not_failure() {
        assert_eq!(classify_pawnio_setup_exit(Some(3010)), PawnioSetupExit::RestartNeeded);
        assert!(PAWNIO_RESTART_NEEDED_MSG.contains("restart needed"));
    }


    #[test]
    fn setup_other_nonzero_and_killed_exits_are_failures() {
        assert_eq!(classify_pawnio_setup_exit(Some(1603)), PawnioSetupExit::Failed(Some(1603)));
        assert_eq!(classify_pawnio_setup_exit(Some(1)), PawnioSetupExit::Failed(Some(1)));
        assert_eq!(classify_pawnio_setup_exit(None), PawnioSetupExit::Failed(None));
    }


    #[test]
    fn decodes_ddr5_spd5118_temps() {
        // 42.25 °C -> 169 * 0.25 -> (169 << 2) = 0x02A4 -> msb=0x02, lsb=0xA4
        assert_eq!(decode_spd5118_temp(0xA4, 0x02), Some(42.25));
        // 35.0 °C -> 140 * 0.25 -> (140 << 2) = 0x0230 -> msb=0x02, lsb=0x30
        assert_eq!(decode_spd5118_temp(0x30, 0x02), Some(35.0));
        // 0.0 °C (disabled / uninitialized) -> filtered out
        assert_eq!(decode_spd5118_temp(0x00, 0x00), None);
        // Negative (-10 °C) -> filtered out
        assert_eq!(decode_spd5118_temp(0x60, 0x1F), None);
    }


    #[test]
    fn decodes_ddr4_tsod_temps() {
        // 40.5 °C -> 648 * 0.0625 = 0x0288 big-endian -> SMBus word 0x8802
        assert_eq!(decode_tsod_temp(0x8802), Some(40.5));
        // 0.0 °C -> filtered out
        assert_eq!(decode_tsod_temp(0x0000), None);
    }


    #[test]
    fn hash_refusal_is_exact() {
        assert!(check_setup_hash(b"fixture", &sha256_hex(b"fixture")).is_ok());
        let err = check_setup_hash(b"not the installer", PAWNIO_SETUP_SHA256).unwrap_err();
        assert!(err.contains("not the pinned hash") && err.contains("Nothing was run"), "{err}");
        // One byte off is refused.
        assert!(check_setup_hash(b"fixturf", &sha256_hex(b"fixture")).is_err());
    }

    #[test]
    fn signer_refusal_accepts_only_namazso() {
        assert!(check_pawnio_signer(Some("namazso")).is_ok());
        assert!(check_pawnio_signer(Some("Microsoft Corporation")).is_err(), "another signer is refused");
        assert!(check_pawnio_signer(Some("namazso2")).is_err(), "a look-alike is refused");
        assert!(check_pawnio_signer(None).is_err(), "no signer is refused");
    }

    #[test]
    fn signed_by_another_publisher_is_trusted_but_refused_as_pawnio() {
        // Fixture: a Windows binary with an embedded Microsoft signature. The trust check passes; the namazso check refuses it.
        let Ok(root) = std::env::var("SystemRoot") else { return };
        let Some(exe) = ["explorer.exe", "regedit.exe", "notepad.exe"]
            .iter()
            .map(|n| std::path::Path::new(&root).join(n))
            .find(|p| p.is_file() && authenticode_trust_and_signer_org(p).0 == 0)
        else {
            panic!("no embedded-signed Windows binary found to use as the fixture");
        };
        let (rc, org) = authenticode_trust_and_signer_org(&exe);
        assert_eq!(rc, 0, "{} has a valid chain", exe.display());
        assert_eq!(org.as_deref(), Some("Microsoft Corporation"));
        let err = verify_pawnio_setup_signature(&exe).unwrap_err();
        assert!(err.contains("not \"namazso\""), "{err}");
    }

    #[test]
    fn unsigned_file_fails_the_trust_check() {
        let Some(d) = crate::bench::scratch_dir("pawnio-unsigned") else { return };
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("PawnIO_setup.exe");
        std::fs::write(&f, b"MZ unsigned fixture").unwrap();
        let err = verify_pawnio_setup_signature(&f).unwrap_err();
        assert!(err.contains("trust check failed"), "{err}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn pinned_values_match_the_installer_script() {
        let ps1 = include_str!("../windows/pawnio-download.ps1");
        assert!(ps1.contains(&format!("$PawnIOVersion = \"{PAWNIO_SETUP_VERSION}\"")), "version");
        assert!(ps1.contains(&format!("$PawnIOUrl = \"{PAWNIO_SETUP_URL}\"")), "url");
        assert!(ps1.contains(&format!("$PawnIOSha256 = \"{PAWNIO_SETUP_SHA256}\"")), "sha256");
        assert!(ps1.contains(&format!("O={PAWNIO_SETUP_SIGNER_ORG}")), "signer");
        assert!(ps1.contains(&format!("$TimeLimitSec = {PAWNIO_DOWNLOAD_TIMEOUT_SECS}")), "time limit");
    }

    #[test]
    fn work_dir_guard_removes_the_download_folder() {
        let Some(d) = crate::bench::scratch_dir("pawnio-guard") else { return };
        let work = d.join("pawnio");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(work.join("PawnIO_setup.exe"), b"x").unwrap();
        {
            let _g = WorkDirGuard(work.clone());
        }
        assert!(!work.exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn held_file_blocks_write_delete_and_rename_but_allows_read() {
        let Some(d) = crate::bench::scratch_dir("hold") else { return };
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("a.exe");
        std::fs::write(&f, b"hello").unwrap();
        let held = hold_file_no_write_delete(&f).unwrap();
        assert!(std::fs::OpenOptions::new().write(true).open(&f).is_err(), "write must be blocked");
        assert!(std::fs::remove_file(&f).is_err(), "delete must be blocked");
        assert!(std::fs::rename(&f, d.join("b.exe")).is_err(), "rename must be blocked");
        assert_eq!(std::fs::read(&f).unwrap(), b"hello", "read (launch) still works");
        drop(held);
        std::fs::remove_dir_all(&d).unwrap();
    }
}
