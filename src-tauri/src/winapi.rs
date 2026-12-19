//! Small Windows helpers: device paths, process names, elevation, shell actions, icons.

use std::os::windows::process::CommandExt;
use std::process::Command;

use windows::core::{HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND};
use windows::Win32::Storage::FileSystem::QueryDosDeviceW;
use windows::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::UI::Shell::{IsUserAnAdmin, SHObjectProperties, ShellExecuteW, SHOP_FILEPATH};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

// ---- Starting helper programs from an elevated process.
// MapIO runs as administrator, so a program found through PATH (or a PowerShell module found in the user's
// Documents) would run elevated even if a normal process planted it. Helpers are started by full path from the
// Windows system folder only, PowerShell sees only Windows' own modules, and every run has a time limit.

/// Full path of `rel` under the Windows system folder (System32), as Windows reports it.
pub fn system_path(rel: &str) -> std::path::PathBuf {
    use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
    let mut buf = [0u16; 260];
    let n = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    let dir = if n > 0 && n < buf.len() { String::from_utf16_lossy(&buf[..n]) } else { r"C:\Windows\System32".to_string() };
    std::path::PathBuf::from(dir).join(rel)
}

/// Windows PowerShell 5.1 by full path. PSModulePath is reset to the System32 modules (PowerShell adds the Program
/// Files modules itself); both folders are admin-only, so a module in the user's Documents never loads elevated.
pub fn powershell() -> Command {
    let mut c = Command::new(system_path(r"WindowsPowerShell\v1.0\powershell.exe"));
    c.env("PSModulePath", system_path(r"WindowsPowerShell\v1.0\Modules"));
    c.stdin(std::process::Stdio::null()).creation_flags(CREATE_NO_WINDOW);
    c
}

/// The time-limited runner lives in `proc_limit` (plain std, shared with the CLI binaries).
pub use crate::proc_limit::output_within;

/// Full path of a program in the Windows folder (explorer.exe), the parent of System32.
pub fn windows_path(rel: &str) -> std::path::PathBuf {
    let sys = system_path("");
    sys.parent().map(|w| w.join(rel)).unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows").join(rel))
}

/// Maps NT device prefixes (\Device\HarddiskVolume3) to drive letters (C:).
#[derive(Default, Clone)]
pub struct DevMap {
    entries: Vec<(String, String)>,
}

impl DevMap {
    pub fn load() -> DevMap {
        let mut entries = Vec::new();
        for letter in b'A'..=b'Z' {
            let drive = format!("{}:", letter as char);
            let mut buf = vec![0u16; 1024];
            let n = unsafe { QueryDosDeviceW(&HSTRING::from(drive.as_str()), Some(&mut buf)) };
            if n == 0 {
                continue;
            }
            let first_end = buf.iter().position(|&c| c == 0).unwrap_or(0);
            let target = String::from_utf16_lossy(&buf[..first_end]);
            if target.starts_with("\\Device\\") || target.starts_with("\\??\\") {
                entries.push((target.to_ascii_lowercase(), drive));
            }
        }
        // Longest prefix first so \Device\HarddiskVolume1 never shadows ...Volume10.
        entries.sort_by_key(|a| std::cmp::Reverse(a.0.len()));
        DevMap { entries }
    }

    /// Converts an NT path to a display path, or None for pipes, consoles and other non-file devices.
    pub fn convert(&self, nt: &str) -> Option<String> {
        if nt.is_empty() {
            return None;
        }
        if nt.len() >= 2 && nt.as_bytes()[1] == b':' {
            return Some(nt.trim_end_matches('\\').to_string());
        }
        let lower = nt.to_ascii_lowercase();
        for (dev, letter) in &self.entries {
            if lower.starts_with(dev.as_str()) {
                let rest = &nt[dev.len()..];
                if rest.is_empty() {
                    return Some(letter.clone());
                }
                if rest.starts_with('\\') {
                    return Some(format!("{}{}", letter, rest.trim_end_matches('\\')));
                }
            }
        }
        if let Some(rest) = lower.strip_prefix("\\device\\mup\\") {
            let _ = rest;
            return Some(format!("Network\\{}", nt[12..].trim_end_matches('\\')));
        }
        if lower.starts_with("\\device\\harddiskvolume") {
            return Some(nt[8..].trim_end_matches('\\').to_string());
        }
        None
    }

    pub fn is_unmapped_volume(&self, nt: &str) -> bool {
        let lower = nt.to_ascii_lowercase();
        lower.starts_with("\\device\\harddiskvolume") && !self.entries.iter().any(|(d, _)| lower.starts_with(d.as_str()))
    }
}

/// Full image path of a running process.
pub fn process_image(pid: u32) -> Option<String> {
    if pid == 0 || pid == 4 {
        return None;
    }
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        if ok {
            Some(String::from_utf16_lossy(&buf[..len as usize]))
        } else {
            None
        }
    }
}

pub fn file_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

pub fn is_elevated() -> bool {
    unsafe { IsUserAnAdmin().as_bool() }
}

pub fn relaunch_elevated() -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    let r = unsafe { ShellExecuteW(HWND::default(), &HSTRING::from("runas"), &HSTRING::from(exe.as_os_str()), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL) };
    r.0 as isize > 32
}

/// Display path ("C:" or "C:\x") to a filesystem path.
pub fn fs_path(p: &str) -> String {
    let p = p.trim_end_matches('\\');
    if let Some(rest) = p.strip_prefix("Network\\") {
        return format!("\\\\{}", rest);
    }
    if p.len() == 2 && p.ends_with(':') {
        return format!("{}\\", p);
    }
    p.to_string()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ShellLaunchMode {
    Direct,
    DeElevatedToken,
}

pub(crate) fn sanitize_shell_path(p: &str) -> Result<String, String> {
    if p.trim().is_empty() {
        return Err("Refused: empty path.".into());
    }
    if p.chars().any(|c| c == '"' || c < '\x20') {
        return Err("Refused: path contains unsupported quotes or control characters.".into());
    }
    let fp = fs_path(p);
    if fp.trim().is_empty() || fp.starts_with("\\\\") || fp.chars().any(|c| c == '"' || c < '\x20') {
        return Err("Refused: UNC/network or unsafe paths cannot be opened from MapIO.".into());
    }
    Ok(fp)
}

pub(crate) fn shell_launch_decision(elevated: bool, has_shell_token: bool, p: &str) -> Result<ShellLaunchMode, String> {
    let _ = sanitize_shell_path(p)?;
    if elevated {
        if has_shell_token {
            Ok(ShellLaunchMode::DeElevatedToken)
        } else {
            Err("Refused: cannot launch Explorer without a non-elevated desktop shell token.".into())
        }
    } else {
        Ok(ShellLaunchMode::Direct)
    }
}

pub(crate) fn properties_decision(elevated: bool, p: &str) -> Result<String, String> {
    let fp = sanitize_shell_path(p)?;
    if elevated {
        return Err("File properties cannot be opened safely while MapIO runs elevated; use Reveal in Explorer instead.".into());
    }
    Ok(fp)
}

/// Chooses how Explorer is launched by calling `shell_launch_decision`; the three closures do the real work, so a
/// test can prove which one runs. When elevated, only the de-elevated path is ever taken; failure to get the
/// desktop shell's token is a refusal, never an elevated Explorer.
pub(crate) fn run_shell_launch<T>(
    p: &str,
    elevated: bool,
    acquire_token: impl FnOnce() -> Result<T, String>,
    direct: impl FnOnce() -> Result<(), String>,
    with_token: impl FnOnce(T) -> Result<(), String>,
) -> Result<(), String> {
    sanitize_shell_path(p)?;
    let token = if elevated { Some(acquire_token()) } else { None };
    let has_token = matches!(token, Some(Ok(_)));
    match shell_launch_decision(elevated, has_token, p) {
        Err(e) => Err(match token {
            Some(Err(why)) => why,
            _ => e,
        }),
        Ok(ShellLaunchMode::Direct) => direct(),
        Ok(ShellLaunchMode::DeElevatedToken) => match token {
            Some(Ok(t)) => with_token(t),
            _ => Err("Refused: no shell token.".into()),
        },
    }
}

fn spawn_explorer_de_elevated(p: &str, arg: &str) -> Result<(), String> {
    let exe = windows_path("explorer.exe");
    run_shell_launch(
        p,
        is_elevated(),
        acquire_shell_primary_token,
        || {
            Command::new(&exe)
                .raw_arg(arg)
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .map(|_| ())
                .map_err(|e| e.to_string())
        },
        |tok| create_explorer_with_token(tok, &exe, arg),
    )
}

/// A primary token duplicated from the running desktop shell (medium integrity, not elevated).
fn acquire_shell_primary_token() -> Result<windows::Win32::Foundation::HANDLE, String> {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Security::{DuplicateTokenEx, SecurityImpersonation, TokenPrimary, TOKEN_ACCESS_MASK, TOKEN_DUPLICATE};
    use windows::Win32::UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId};

    let shell_hwnd = unsafe { GetShellWindow() };
    if shell_hwnd.0.is_null() {
        return Err("Refused: desktop shell window is unavailable; will not launch Explorer elevated.".into());
    }
    let mut shell_pid = 0u32;
    let _ = unsafe { GetWindowThreadProcessId(shell_hwnd, Some(&mut shell_pid)) };
    if shell_pid == 0 {
        return Err("Refused: desktop shell process not found; will not launch Explorer elevated.".into());
    }

    let shell_proc = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, shell_pid) }
        .map_err(|e| format!("Refused: could not query desktop shell ({e}); will not launch Explorer elevated."))?;
    let mut shell_tok = HANDLE::default();
    let tok_res = unsafe { windows::Win32::System::Threading::OpenProcessToken(shell_proc, TOKEN_DUPLICATE, &mut shell_tok) };
    unsafe { let _ = CloseHandle(shell_proc); }
    tok_res.map_err(|e| format!("Refused: could not read desktop shell token ({e}); will not launch Explorer elevated."))?;

    let mut primary_tok = HANDLE::default();
    // MAXIMUM_ALLOWED (0x0200_0000) keeps the desktop shell's non-elevated medium-IL primary token.
    let dup_res = unsafe {
        DuplicateTokenEx(
            shell_tok,
            TOKEN_ACCESS_MASK(0x0200_0000),
            None,
            SecurityImpersonation,
            TokenPrimary,
            &mut primary_tok,
        )
    };
    unsafe { let _ = CloseHandle(shell_tok); }
    dup_res.map_err(|e| format!("Refused: could not duplicate non-elevated shell token ({e})."))?;
    Ok(primary_tok)
}

fn create_explorer_with_token(primary_tok: windows::Win32::Foundation::HANDLE, exe: &std::path::Path, arg: &str) -> Result<(), String> {
    use windows::Win32::Foundation::{BOOL, HANDLE};
    use windows::Win32::System::Threading::{PROCESS_INFORMATION, STARTUPINFOW};
    #[link(name = "advapi32", kind = "raw-dylib")]
    extern "system" {
        fn CreateProcessWithTokenW(
            token: HANDLE,
            logon_flags: u32,
            app_name: PCWSTR,
            cmd_line: PWSTR,
            creation_flags: u32,
            env: *const core::ffi::c_void,
            cur_dir: PCWSTR,
            startup_info: *const STARTUPINFOW,
            proc_info: *mut PROCESS_INFORMATION,
        ) -> BOOL;
    }
    let exe_h = HSTRING::from(exe.as_os_str());
    let mut cmd_w: Vec<u16> = format!("\"{}\" {}", exe.display(), arg)
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let si = STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOW>() as u32, ..Default::default() };
    let mut pi = PROCESS_INFORMATION::default();
    let ok = unsafe {
        CreateProcessWithTokenW(
            primary_tok,
            0,
            PCWSTR(exe_h.as_ptr()),
            PWSTR(cmd_w.as_mut_ptr()),
            CREATE_NO_WINDOW,
            std::ptr::null(),
            PCWSTR::null(),
            &si,
            &mut pi,
        )
    };
    unsafe { let _ = CloseHandle(primary_tok); }
    if ok.as_bool() {
        unsafe {
            let _ = CloseHandle(pi.hProcess);
            let _ = CloseHandle(pi.hThread);
        }
        Ok(())
    } else {
        Err(format!("Refused: could not launch non-elevated Explorer ({}).", std::io::Error::last_os_error()))
    }
}

/// Opens through Explorer so the target app starts un-elevated, as the signed-in user.
pub fn open_path(p: &str) -> Result<(), String> {
    let fp = sanitize_shell_path(p)?;
    if !std::path::Path::new(&fp).exists() {
        return Err(format!("{} no longer exists", fp));
    }
    spawn_explorer_de_elevated(&fp, &format!("\"{}\"", fp))
}

pub fn reveal_path(p: &str) -> Result<(), String> {
    let fp = sanitize_shell_path(p)?;
    let path = std::path::Path::new(&fp);
    if !path.exists() {
        // Fall back to the nearest folder that still exists.
        let mut cur = path.parent();
        while let Some(c) = cur {
            if c.exists() {
                let cp = sanitize_shell_path(&c.to_string_lossy())?;
                return spawn_explorer_de_elevated(&cp, &format!("\"{}\"", cp));
            }
            cur = c.parent();
        }
        return Err(format!("{} no longer exists", fp));
    }
    spawn_explorer_de_elevated(&fp, &format!("/select,\"{}\"", fp))
}

pub fn show_properties(p: &str) -> Result<(), String> {
    let fp = properties_decision(is_elevated(), p)?;
    if !std::path::Path::new(&fp).exists() {
        return Err(format!("{} no longer exists", fp));
    }
    std::thread::spawn(move || unsafe {
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let _ = SHObjectProperties(HWND::default(), SHOP_FILEPATH, &HSTRING::from(fp.as_str()), PCWSTR::null());
        // The property sheet runs on its own shell thread; keep this STA alive briefly while it starts.
        std::thread::sleep(std::time::Duration::from_secs(5));
    });
    Ok(())
}

/// PNG data URL of the icon for an executable or file.
pub fn icon_data_url(path: &str) -> Option<String> {
    use base64::Engine;
    use windows::Win32::Graphics::Imaging::*;
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::Shell::{SHGetFileInfoW, SHFILEINFOW, SHGFI_ICON};
    use windows::Win32::UI::WindowsAndMessaging::DestroyIcon;
    if path.is_empty() || path.contains('\0') {
        return None;
    }
    // Blocking workers may already belong to a different COM apartment.
    let (width, height, pixels) = unsafe {
        let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if init.is_err() && init != windows::Win32::Foundation::RPC_E_CHANGED_MODE {
            return None;
        }
        let result = (|| {
            let factory: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
            let mut info = SHFILEINFOW::default();
            if SHGetFileInfoW(&HSTRING::from(path), Default::default(), Some(&mut info), std::mem::size_of_val(&info) as u32, SHGFI_ICON) == 0 {
                return None;
            }
            // WIC copies the icon and handles both mask and alpha transparency.
            let bitmap = factory.CreateBitmapFromHICON(info.hIcon);
            let _ = DestroyIcon(info.hIcon);
            let rgba = WICConvertBitmapSource(&GUID_WICPixelFormat32bppRGBA, &bitmap.ok()?).ok()?;
            let (mut w, mut h) = (0, 0);
            rgba.GetSize(&mut w, &mut h).ok()?;
            if !(1..=512).contains(&w) || !(1..=512).contains(&h) {
                return None;
            }
            let mut bytes = vec![0u8; (w * h * 4) as usize];
            rgba.CopyPixels(std::ptr::null(), w * 4, &mut bytes).ok()?;
            Some((w, h, bytes))
        })();
        if init.is_ok() {
            CoUninitialize();
        }
        result?
    };
    let mut png_bytes = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut png_bytes, width, height);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().ok()?;
        w.write_image_data(&pixels).ok()?;
    }
    Some(format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png_bytes)))
}

#[cfg(test)]
#[test]
fn shell_icon_has_visible_and_transparent_pixels() {
    use base64::Engine;
    let url = icon_data_url(&system_path("cmd.exe").to_string_lossy()).unwrap();
    let bytes = base64::engine::general_purpose::STANDARD.decode(url.strip_prefix("data:image/png;base64,").unwrap()).unwrap();
    let mut reader = png::Decoder::new(&bytes[..]).read_info().unwrap();
    let mut pixels = vec![0; reader.output_buffer_size()];
    let frame = reader.next_frame(&mut pixels).unwrap();
    assert_eq!(frame.color_type, png::ColorType::Rgba);
    assert!(pixels.chunks_exact(4).any(|p| p[3] == 0));
    assert!(pixels.chunks_exact(4).any(|p| p[3] == 255));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_device_paths() {
        let m = DevMap { entries: vec![("\\device\\harddiskvolume10".into(), "D:".into()), ("\\device\\harddiskvolume1".into(), "C:".into())] };
        assert_eq!(m.convert("\\Device\\HarddiskVolume1\\Users\\a.txt").as_deref(), Some("C:\\Users\\a.txt"));
        assert_eq!(m.convert("\\Device\\HarddiskVolume10\\x").as_deref(), Some("D:\\x"));
        assert_eq!(m.convert("\\Device\\HarddiskVolume1\\").as_deref(), Some("C:"));
        assert_eq!(m.convert("\\Device\\Mup\\srv\\share\\f").as_deref(), Some("Network\\srv\\share\\f"));
        assert_eq!(m.convert("\\Device\\NamedPipe\\x"), None);
        assert_eq!(m.convert("\\Device\\HarddiskVolume7\\y").as_deref(), Some("HarddiskVolume7\\y"));
        assert_eq!(fs_path("C:"), "C:\\");
        assert_eq!(fs_path("Network\\srv\\share"), "\\\\srv\\share");
    }

    #[test]
    fn real_drive_map_has_c() {
        let m = DevMap::load();
        assert!(m.entries.iter().any(|(_, l)| l == "C:"));
    }

    #[test]
    fn shell_launch_blocks_unc_quotes_and_elevated_fallback() {
        // UNC, Network\, quotes, control chars, and empty paths must be rejected.
        for bad in [
            "",
            "   ",
            r"\\evil\share\file.exe",
            r"Network\evil\share\file.exe",
            r#"C:\Users\a"b\file.txt"#,
            "C:\\Users\\a\0b.txt",
            "C:\\Users\\a\nb.txt",
        ] {
            assert!(sanitize_shell_path(bad).is_err(), "must reject {bad:?}");
            assert!(shell_launch_decision(false, false, bad).is_err());
            assert!(properties_decision(false, bad).is_err());
        }

        // Valid local paths pass sanitization.
        assert_eq!(sanitize_shell_path("C:").unwrap(), r"C:\");
        assert_eq!(sanitize_shell_path(r"C:\Windows\notepad.exe").unwrap(), r"C:\Windows\notepad.exe");

        // Un-elevated runs directly; elevated requires shell token (never falls back to elevated Explorer).
        assert_eq!(
            shell_launch_decision(false, false, r"C:\test.txt").unwrap(),
            ShellLaunchMode::Direct
        );
        assert_eq!(
            shell_launch_decision(true, true, r"C:\test.txt").unwrap(),
            ShellLaunchMode::DeElevatedToken
        );
        assert!(shell_launch_decision(true, false, r"C:\test.txt").is_err());

        // In-process SHObjectProperties must never run when elevated.
        assert!(properties_decision(false, r"C:\test.txt").is_ok());
        assert!(properties_decision(true, r"C:\test.txt").is_err());
    }

    #[test]
    fn production_launch_path_goes_through_the_decision() {
        use std::cell::Cell;
        let (acq, direct, tok) = (Cell::new(0), Cell::new(0), Cell::new(0));
        let run = |elevated: bool, token_ok: bool, p: &str| {
            run_shell_launch(
                p,
                elevated,
                || {
                    acq.set(acq.get() + 1);
                    if token_ok { Ok(7u32) } else { Err("no shell".to_string()) }
                },
                || {
                    direct.set(direct.get() + 1);
                    Ok(())
                },
                |t| {
                    assert_eq!(t, 7);
                    tok.set(tok.get() + 1);
                    Ok(())
                },
            )
        };
        // Not elevated: direct launch, no token is even fetched.
        assert!(run(false, false, r"C:\x.txt").is_ok());
        assert_eq!((acq.get(), direct.get(), tok.get()), (0, 1, 0));
        // Elevated with a shell token: only the de-elevated path runs.
        assert!(run(true, true, r"C:\x.txt").is_ok());
        assert_eq!((acq.get(), direct.get(), tok.get()), (1, 1, 1));
        // Elevated without a token: refused, never falls back to a direct (elevated) launch.
        let e = run(true, false, r"C:\x.txt").unwrap_err();
        assert!(e.contains("no shell"), "the token failure reason is kept: {e}");
        assert_eq!((acq.get(), direct.get(), tok.get()), (2, 1, 1));
        // Unsafe path: refused before anything runs.
        assert!(run(true, true, r"\\evil\share\a").is_err());
        assert_eq!((acq.get(), direct.get(), tok.get()), (2, 1, 1));
    }
}


#[derive(serde::Serialize, Clone)]
pub struct DriveInfo {
    pub d: String,
    pub label: String,
    pub total: u64,
    pub free: u64,
    pub removable: bool,
    /// True for cloud/SUBST/virtual mounts backed by another local drive (not additive system storage).
    pub virtual_mount: bool,
    /// Interface label for non-physical volumes (e.g. "RAM Disk (ImDisk)", "Cloud / Virtual").
    pub iface: String,
    /// Hardware link/speed for non-physical volumes (e.g. "DDR5-6000" for a RAM disk).
    pub link: String,
    /// File system name from GetVolumeInformationW ("NTFS", "ReFS", "exFAT", ...); empty when it could not be read.
    pub fs: String,
}

fn ram_link_speed() -> String {
    use std::sync::OnceLock;
    static CACHE: OnceLock<String> = OnceLock::new();
    CACHE
        .get_or_init(|| {
            let script = "Get-CimInstance Win32_PhysicalMemory | Select-Object SMBIOSMemoryType,ConfiguredClockSpeed,Speed,Capacity | ConvertTo-Json -Compress";
            let Some(out) = output_within(powershell().args(["-NoProfile", "-NonInteractive", "-Command", script]), std::time::Duration::from_secs(30)) else {
                return "System RAM".into();
            };
            let text = String::from_utf8_lossy(&out.stdout);
            let Ok(val) = serde_json::from_str::<serde_json::Value>(text.trim()) else {
                return "System RAM".into();
            };
            let items: Vec<&serde_json::Value> = match &val {
                serde_json::Value::Array(a) => a.iter().collect(),
                serde_json::Value::Object(_) => vec![&val],
                _ => Vec::new(),
            };
            let Some(first) = items.first() else {
                return "System RAM".into();
            };
            let mtype = first.get("SMBIOSMemoryType").and_then(|v| v.as_u64()).unwrap_or(0);
            let gen = match mtype {
                24 => "DDR3",
                26 => "DDR4",
                27 => "LPDDR",
                28 => "LPDDR2",
                29 => "LPDDR3",
                30 => "LPDDR4",
                34 => "DDR5",
                35 => "LPDDR5",
                36 => "LPDDR5X",
                _ => "DDR",
            };
            let mt = first
                .get("ConfiguredClockSpeed")
                .and_then(|v| v.as_u64())
                .filter(|&v| v > 0)
                .or_else(|| first.get("Speed").and_then(|v| v.as_u64()).filter(|&v| v > 0))
                .unwrap_or(0);
            let dimms = items.len();
            if mt > 0 && dimms > 1 {
                format!("{gen}-{mt} ({dimms}ch)")
            } else if mt > 0 {
                format!("{gen}-{mt}")
            } else {
                gen.into()
            }
        })
        .clone()
}

fn classify_mount(letter: char, label: &str) -> (bool, String, String) {
    let low = label.to_ascii_lowercase();
    let name = HSTRING::from(format!("{letter}:"));
    let mut buf = [0u16; 512];
    let n = unsafe { QueryDosDeviceW(PCWSTR(name.as_ptr()), Some(&mut buf)) } as usize;
    let dev = if n > 0 {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(n);
        String::from_utf16_lossy(&buf[..end]).to_ascii_lowercase()
    } else {
        String::new()
    };
    if dev.contains("imdisk") {
        return (false, "RAM Disk (ImDisk)".into(), ram_link_speed());
    }
    if dev.contains("ramdisk") || low.contains("ramdisk") || low.contains("ram disk") {
        return (false, "RAM Disk".into(), ram_link_speed());
    }
    if ["google drive", "onedrive", "dropbox", "icloud", "pcloud", "box drive", "nextcloud"].iter().any(|k| low.contains(k)) {
        return (true, "Cloud / Virtual".into(), String::new());
    }
    if dev.starts_with("\\??\\") {
        return (true, "SUBST / Virtual".into(), String::new());
    }
    if !dev.is_empty() && !dev.starts_with("\\device\\harddiskvolume") {
        return (true, "Virtual mount".into(), String::new());
    }
    (false, String::new(), String::new())
}

/// Fixed and removable drives with their size and free space.
pub fn drives() -> Vec<DriveInfo> {
    use windows::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW};
    let mask = unsafe { GetLogicalDrives() };
    let mut out = Vec::new();
    for i in 0..26u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let letter = (b'A' + i as u8) as char;
        let root = HSTRING::from(format!("{letter}:\\"));
        let kind = unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) };
        // 2 = removable, 3 = fixed
        if kind != 2 && kind != 3 {
            continue;
        }
        let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
        let ok = unsafe { GetDiskFreeSpaceExW(PCWSTR(root.as_ptr()), Some(&mut avail), Some(&mut total), Some(&mut free)) }.is_ok();
        if !ok || total == 0 {
            continue;
        }
        let mut name = [0u16; 261];
        let mut fsn = [0u16; 261];
        let z = |b: &[u16]| String::from_utf16_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(0)]);
        // SAFETY: `root` is a NUL-terminated wide string that outlives the call; both buffers are live locals of
        // MAX_PATH + 1 wide chars and the slices passed carry their lengths.
        let (label, fs) = if unsafe { GetVolumeInformationW(PCWSTR(root.as_ptr()), Some(&mut name), None, None, None, Some(&mut fsn)) }.is_ok() {
            (z(&name), z(&fsn))
        } else {
            (String::new(), String::new())
        };
        let (virtual_mount, iface, link) = classify_mount(letter, &label);
        // `free` is the caller's share (GetDiskFreeSpaceEx's first output), the figure Explorer shows and the Linux
        // statvfs f_bavail basis, so used = total - free matches This PC. The volume's total free is not used here.
        let _ = free;
        out.push(DriveInfo { d: format!("{letter}:"), label, total, free: avail, removable: kind == 2, virtual_mount, iface, link, fs });
    }
    out
}
