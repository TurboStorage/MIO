//! License-respectful downloader for external reference benchmark engines: the open-source engines
//! (DiskSpd MIT, fio GPLv2, Iometer Intel/GPLv2, elbencho GPLv3) and the Microsoft DirectStorage 1.4.0 runtime
//! (Microsoft license, Windows only; its DLLs are not bundled with MapIO).
//! Only allowlisted upstream release URLs are permitted. License acceptance is a boolean that the UI must
//! obtain from the user before calling `install_tool`; this module refuses the install when it is false.
//! Binaries are installed inside MapIO's own app-data `tools/` folder.
//! Entries that pin a SHA-256 are verified before the download is extracted.

use serde::Serialize;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy, Debug, Serialize)]
pub struct ToolSpec {
    pub id: &'static str,
    pub display_name: &'static str,
    pub license: &'static str,
    pub upstream_url: &'static str,
    pub windows_zip_url: Option<&'static str>,
    pub exe_name: &'static str,
    /// SHA-256 of the file at `windows_zip_url`, when pinned. The download is refused unless it matches.
    pub sha256: Option<&'static str>,
}

pub const ALLOWED_TOOLS: &[ToolSpec] = &[
    ToolSpec {
        id: "diskspd",
        display_name: "Microsoft DiskSpd 2.3",
        license: "MIT License",
        upstream_url: "https://github.com/microsoft/diskspd",
        windows_zip_url: Some("https://github.com/microsoft/diskspd/releases/download/v2.3/DiskSpd.ZIP"),
        exe_name: "diskspd.exe",
        sha256: Some("18609981E8B04B4F645F1FD182AD0541615FE71722DE36A9A933C54F747218A3"),
    },
    ToolSpec {
        id: "fio",
        display_name: "fio 3.43 (Flexible I/O Tester)",
        license: "GPLv2",
        upstream_url: "https://github.com/axboe/fio",
        windows_zip_url: Some("https://github.com/axboe/fio/releases/download/fio-3.43/fio-3.43-x64.msi"),
        exe_name: "fio.exe",
        sha256: Some("8299E6E6FBC024D3B74AA1CE62FB94EF6960B45629FBFA678B720834B6EB34AA"),
    },
    ToolSpec {
        id: "iometer",
        display_name: "Iometer 1.1.0",
        license: "Intel Open Source / GPLv2",
        upstream_url: "https://sourceforge.net/projects/iometer/",
        windows_zip_url: Some("https://downloads.sourceforge.net/project/iometer/iometer-stable/1.1.0/iometer-1.1.0-win64.x86_64-bin.zip"),
        exe_name: "Iometer.exe",
        sha256: Some("BA0265EFE61EAD451F34EBA0DCE022C9D83DDF7232934EB59252EDA48C1509BF"),
    },
    ToolSpec {
        id: "elbencho",
        display_name: "elbencho 3.4-3",
        license: "GPLv3",
        upstream_url: "https://github.com/breuner/elbencho",
        windows_zip_url: Some("https://github.com/breuner/elbencho/releases/download/v3.4-3/elbencho-windows.zip"),
        exe_name: "elbencho.exe",
        sha256: Some("7647DD7C94FA69D298EF74FE2F55F293B0D1DC775DFDA3476BEAF1C431EC13C1"),
    },
    ToolSpec {
        id: "directstorage",
        display_name: "Microsoft DirectStorage 1.4.0 runtime",
        license: "Microsoft DirectStorage license (see LICENSE.txt in the package)",
        upstream_url: "https://github.com/microsoft/DirectStorage",
        windows_zip_url: Some("https://api.nuget.org/v3-flatcontainer/microsoft.direct3d.directstorage/1.4.0/microsoft.direct3d.directstorage.1.4.0.nupkg"),
        exe_name: "dstorage.dll",
        sha256: Some("0838E7F71B14ACFBD1AC7ECC5E943F6C95E4F4E679E8A67F8FF6E7C102414321"),
    },
];

#[derive(Clone, Debug, Serialize)]
pub struct InstallResult {
    pub tool: String,
    pub executable_path: String,
    pub license: String,
    pub notice_path: String,
}

pub fn lookup_tool(id: &str) -> Result<ToolSpec, String> {
    let key = id.trim().to_ascii_lowercase();
    ALLOWED_TOOLS
        .iter()
        .copied()
        .find(|t| t.id == key)
        .ok_or_else(|| format!("Unsupported external tool '{id}'. Only allowlisted engines (diskspd, fio, iometer, elbencho, directstorage) can be installed."))
}

/// SHA-256 of `bytes` as 64 lowercase hex characters.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest: [u8; 32] = Sha256::digest(bytes).into();
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Checks `bytes` against an expected SHA-256 (hex, any case). The error names both hashes; callers add context.
pub fn verify_sha256_hex(bytes: &[u8], expected: &str) -> Result<(), String> {
    let actual = sha256_hex(bytes);
    let want = expected.trim();
    if actual.eq_ignore_ascii_case(want) {
        Ok(())
    } else {
        Err(format!("SHA-256 mismatch: expected {want}, actual {actual}."))
    }
}

/// Pinned SHA-256 of the x64 `dstorage.dll` shipped in the DirectStorage 1.4.0 package (native/bin/x64).
pub const DSTORAGE_DLL_SHA256: &str = "7F8D110FFF4AABA15BA50135DAF0584FAA098942DC24F5853ABFC66BD617E19D";
/// Pinned SHA-256 of the x64 `dstoragecore.dll` shipped beside it in the same package.
pub const DSTORAGECORE_DLL_SHA256: &str = "7A5D3C9B5DEE9AC9AC10AF6761F5BB46B498F57C45B87BFA50AAF95210490CD8";

/// Download cap for the DirectStorage NuGet package: a download that writes more than this is aborted.
pub const DIRECTSTORAGE_MAX_DOWNLOAD_BYTES: u64 = 64 * 1024 * 1024;
/// Download cap for every other allowlisted tool.
pub const MAX_DOWNLOAD_BYTES: u64 = 512 * 1024 * 1024;
/// Per-entry cap for each DLL in the DirectStorage package (declared size, and the bytes it really inflates to).
pub const DIRECTSTORAGE_MAX_DLL_BYTES: u64 = 8 * 1024 * 1024;
/// Per-entry cap for each license or notice text in the DirectStorage package.
pub const DIRECTSTORAGE_MAX_TEXT_BYTES: u64 = 1024 * 1024;
/// Largest file the DirectStorage pair check will read: checked against metadata().len() before any fs::read.
/// The loader (`pinned_dll`) uses this same constant.
pub const DS_MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// Serialises every DirectStorage install (and the in-memory download that feeds it). The loader takes the same lock
/// so it never reads a pair while an install is swapping files. Never take it while `DS_LIB` is held.
pub static DS_INSTALL_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

/// FILE_ATTRIBUTE_REPARSE_POINT (winnt.h): set on junctions, symbolic links and other reparse points.
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

/// True when `attrs` (a Win32 file attribute word) marks a reparse point. Pure, so it is tested on every OS.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub fn is_link_attr(attrs: u32) -> bool {
    attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

/// True for a symbolic link or, on Windows, a reparse point (junction). Inspects the entry itself, never its target.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn is_link_meta(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        is_link_attr(meta.file_attributes())
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        false
    }
}

fn file_label(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// Refuses a missing path, a symbolic link, a Windows reparse point (junction or link) or anything that is not a
/// regular file. Uses `symlink_metadata` so the link itself is inspected, not its target.
fn check_plain_file(path: &Path) -> Result<(), String> {
    let name = file_label(path);
    let meta = fs::symlink_metadata(path).map_err(|e| format!("{name} is missing or unreadable: {e}"))?;
    if meta.file_type().is_symlink() {
        return Err(format!("{name} is a symbolic link; refusing to follow it"));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if is_link_attr(meta.file_attributes()) {
            return Err(format!("{name} is a reparse point (junction or link); refusing to load it"));
        }
    }
    if !meta.is_file() {
        return Err(format!("{name} is not a regular file"));
    }
    Ok(())
}

/// Hashes the file at `path` against `expected`. The length is read from metadata first, so a file over
/// `DS_MAX_FILE_BYTES` is refused before any byte is read into memory.
fn check_pinned_bytes(path: &Path, expected: &str) -> Result<(), String> {
    let name = file_label(path);
    let len = fs::metadata(path).map_err(|e| format!("{name}: stat failed: {e}"))?.len();
    if len > DS_MAX_FILE_BYTES {
        return Err(format!("{name}: {len} bytes is above the {DS_MAX_FILE_BYTES}-byte cap; refused without reading"));
    }
    let bytes = fs::read(path).map_err(|e| format!("{name}: read failed: {e}"))?;
    verify_sha256_hex(&bytes, expected).map_err(|e| format!("{name}: {e}"))
}

/// Install-time pair check, used by tests and tools. No production code calls it: the loader verifies through
/// `pinned_dll::open_pinned_pair`, which holds both files read-only and hashes the bytes it holds.
/// Checks `dll` and the `dstoragecore.dll` beside it: both must be plain files whose full bytes match the pins.
pub fn verify_directstorage_pair(dll: &Path) -> Result<(), String> {
    let core = dll.with_file_name("dstoragecore.dll");
    // Both files must exist and be plain files before either is hashed, so a missing core is named as missing.
    check_plain_file(dll)?;
    check_plain_file(&core)?;
    check_pinned_bytes(dll, DSTORAGE_DLL_SHA256)?;
    check_pinned_bytes(&core, DSTORAGECORE_DLL_SHA256)
}

/// Copies `src` into `dst` in 64 KiB chunks. Fails before writing any chunk that would take the total past `cap`.
pub fn copy_capped<R: std::io::Read, W: std::io::Write>(src: &mut R, dst: &mut W, cap: u64) -> Result<u64, String> {
    let mut buf = vec![0u8; 64 * 1024];
    let mut total: u64 = 0;
    loop {
        let n = match src.read(&mut buf) {
            Ok(0) => return Ok(total),
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("read download: {e}")),
        };
        total += n as u64;
        if total > cap {
            return Err(format!("download exceeds the {cap}-byte cap; aborted"));
        }
        dst.write_all(&buf[..n]).map_err(|e| format!("write archive: {e}"))?;
    }
}

/// Absolute path to `<system32>\<relative>`. The system directory comes from GetSystemDirectoryW, never from an
/// environment variable, so a changed SYSTEMROOT cannot redirect the PowerShell or msiexec this module starts.
#[cfg(windows)]
pub fn system_exe(relative: &str) -> Result<PathBuf, String> {
    Ok(join_system_exe(&system_directory()?, relative))
}

/// Joins `rel` under `system_dir`. Separate from the Win32 call so the join can be tested on any OS.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn join_system_exe(system_dir: &Path, rel: &str) -> PathBuf {
    system_dir.join(rel)
}

/// The Windows system directory (System32 for this 64-bit process) from `GetSystemDirectoryW`.
#[cfg(windows)]
fn system_directory() -> Result<PathBuf, String> {
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
    let mut buf = vec![0u16; 260];
    loop {
        // SAFETY: GetSystemDirectoryW writes at most `buf.len()` UTF-16 units into the slice we pass, and the
        // slice outlives the call. A return value of 0 is failure; a value >= the buffer length is the size needed.
        let n = unsafe { GetSystemDirectoryW(Some(buf.as_mut_slice())) } as usize;
        if n == 0 {
            return Err(format!("GetSystemDirectoryW failed: {}", std::io::Error::last_os_error()));
        }
        if n < buf.len() {
            return Ok(PathBuf::from(std::ffi::OsString::from_wide(&buf[..n])));
        }
        buf.resize(n + 1, 0);
    }
}

/// Folder that holds the installed DirectStorage runtime: `<data_root>/tools/directstorage`.
pub fn directstorage_dir(data_root: &Path) -> PathBuf {
    data_root.join("tools").join("directstorage")
}

/// True when both `dstorage.dll` and `dstoragecore.dll` are present in `dir`.
pub fn directstorage_files_present(dir: &Path) -> bool {
    dir.join("dstorage.dll").is_file() && dir.join("dstoragecore.dll").is_file()
}

pub fn install_tool(data_root: &Path, tool_id: &str, accept_license: bool) -> Result<InstallResult, String> {
    let spec = lookup_tool(tool_id)?;
    if !accept_license {
        return Err(format!(
            "License acceptance is required before downloading {} ({}).",
            spec.display_name, spec.license
        ));
    }

    #[cfg(not(windows))]
    {
        let _ = data_root;
        if spec.id == "directstorage" {
            return Err(format!(
                "{} is a Windows-only runtime and is not used on Linux. Upstream: {}",
                spec.display_name, spec.upstream_url
            ));
        }
        Err(format!(
            "On Linux, install {} ({}) via your system package manager (e.g. apt/dnf install {}) or set its executable path directly. Upstream: {}",
            spec.display_name, spec.license, spec.id, spec.upstream_url
        ))
    }

    #[cfg(windows)]
    {
        let url = spec.windows_zip_url.ok_or_else(|| {
            format!("Automatic Windows download is not configured for {}. Visit {}.", spec.display_name, spec.upstream_url)
        })?;
        if spec.id == "directstorage" {
            return download_directstorage(data_root, &spec, url);
        }
        let tool_dir = data_root.join("tools").join(spec.id);
        fs::create_dir_all(&tool_dir).map_err(|e| format!("create tool folder: {e}"))?;
        let is_msi = url.to_ascii_lowercase().ends_with(".msi");
        let pkg_path = tool_dir.join(format!("{}.{}", spec.id, if is_msi { "msi" } else { "zip" }));

        let client = tool_http_client()?;
        let mut resp = client
            .get(url)
            .send()
            .map_err(|e| format!("download {} from {url}: {e}", spec.display_name))?;
        if !resp.status().is_success() {
            return Err(format!("download {} failed with HTTP {}", spec.display_name, resp.status()));
        }
        let mut file = fs::File::create(&pkg_path).map_err(|e| format!("create archive: {e}"))?;
        let written = copy_capped(&mut resp, &mut file, MAX_DOWNLOAD_BYTES);
        drop(file);
        if let Err(e) = written {
            let _ = fs::remove_file(&pkg_path);
            return Err(format!("{} download refused: {e}. Nothing was extracted.", spec.display_name));
        }

        // Verify before anything is extracted. A mismatch deletes only this download.
        if let Some(expected) = spec.sha256 {
            let checked = fs::read(&pkg_path)
                .map_err(|e| format!("read download for hash check: {e}"))
                .and_then(|bytes| verify_sha256_hex(&bytes, expected));
            if let Err(e) = checked {
                let _ = fs::remove_file(&pkg_path);
                return Err(format!("{} download refused: {e} Nothing was extracted.", spec.display_name));
            }
        }

        let extract_dir = tool_dir.join("extracted");
        if extract_dir.exists() {
            let _ = fs::remove_dir_all(&extract_dir);
        }
        fs::create_dir_all(&extract_dir).map_err(|e| format!("create extract dir: {e}"))?;

        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: the extraction tools must not open a console window.
        let status = if is_msi {
            std::process::Command::new(system_exe("msiexec.exe")?)
                .arg("/a")
                .arg(&pkg_path)
                .arg("/qn")
                .arg(format!("TARGETDIR={}", extract_dir.to_string_lossy()))
                .creation_flags(0x0800_0000)
                .status()
                .map_err(|e| format!("extract msi: {e}"))?
        } else {
            // Time-limited: a stuck extraction ends after 10 minutes instead of holding the install forever.
            let ps_dir = system_directory()?;
            crate::proc_limit::status_within(
                crate::proc_limit::powershell_at(&ps_dir)
                    .args([
                        "-NoProfile",
                        "-NonInteractive",
                        "-Command",
                        "Expand-Archive -LiteralPath $env:MAPIO_ZIP_PATH -DestinationPath $env:MAPIO_EXTRACT_DIR -Force",
                    ])
                    .env("MAPIO_ZIP_PATH", &pkg_path)
                    .env("MAPIO_EXTRACT_DIR", &extract_dir),
                std::time::Duration::from_secs(600),
            )
            .ok_or_else(|| "extract archive: PowerShell did not finish within 10 minutes".to_string())?
        };
        let _ = fs::remove_file(&pkg_path);
        if !status.success() {
            return Err(format!("failed to extract {} package (exit {:?})", spec.display_name, status.code()));
        }

        let exe_path = find_executable(&extract_dir, spec.exe_name).ok_or_else(|| {
            format!("Extracted {} archive, but could not locate {} inside {}.", spec.display_name, spec.exe_name, extract_dir.display())
        })?;

        let notice_path = tool_dir.join("LICENSE-NOTICE.txt");
        let notice = format!(
            "{}\nLicense: {}\nUpstream: {}\nDownloaded from: {}\nInstalled locally for MapIO reference benchmarking.\n",
            spec.display_name, spec.license, spec.upstream_url, url
        );
        let _ = fs::write(&notice_path, notice);

        Ok(InstallResult {
            tool: spec.id.to_string(),
            executable_path: exe_path.to_string_lossy().to_string(),
            license: spec.license.to_string(),
            notice_path: notice_path.to_string_lossy().to_string(),
        })
    }
}

/// Entries the DirectStorage extractor may write: exact name in the package, flat file name, byte cap.
/// Written in this order: core DLL, the two texts, then `dstorage.dll` last, so an interrupted write never leaves a
/// `dstorage.dll` without its `dstoragecore.dll`.
const DIRECTSTORAGE_ENTRIES: [(&str, &str, u64); 4] = [
    ("native/bin/x64/dstoragecore.dll", "dstoragecore.dll", DIRECTSTORAGE_MAX_DLL_BYTES),
    ("LICENSE.txt", "LICENSE.txt", DIRECTSTORAGE_MAX_TEXT_BYTES),
    ("NOTICES.txt", "NOTICES.txt", DIRECTSTORAGE_MAX_TEXT_BYTES),
    ("native/bin/x64/dstorage.dll", "dstorage.dll", DIRECTSTORAGE_MAX_DLL_BYTES),
];

/// True for an archive entry name that could leave the destination folder or name a drive, stream or device:
/// `..`, a leading `/`, any backslash, any colon, or a NUL byte.
#[cfg_attr(not(windows), allow(dead_code))]
fn hostile_entry_name(name: &str) -> bool {
    name.contains("..") || name.starts_with('/') || name.contains('\\') || name.contains(':') || name.contains('\0')
}

/// Reads `r` to its end but never more than `cap` bytes. It reads one byte past the cap, so an entry whose data
/// inflates past its cap is refused rather than buffered.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn read_entry_capped<R: Read>(r: R, cap: u64, name: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let n = r.take(cap + 1).read_to_end(&mut out).map_err(|e| format!("read {name}: {e}"))?;
    if n as u64 > cap {
        return Err(format!("{name} inflates past its {cap}-byte cap; refused"));
    }
    Ok(out)
}

/// A file written beside its final name as `.dstorage-new-<pid>-<n>.tmp`, waiting for the swap into place.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
#[derive(Debug)]
struct StagedFile {
    flat: &'static str,
    tmp: PathBuf,
}

/// Source of unique temp and backup names within this process (the pid makes them unique across processes).
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
static STAGE_SEQ: AtomicU64 = AtomicU64::new(0);

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn unique_name(prefix: &str) -> String {
    let n = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
    format!(".dstorage-{prefix}-{}-{n}.tmp", std::process::id())
}

/// The four final file names of an installed pair, in the order the swap replaces them.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
const INSTALL_FLAT_NAMES: [&str; 4] = ["dstoragecore.dll", "dstorage.dll", "LICENSE.txt", "NOTICES.txt"];
/// Prefix of a temp that holds a new file until the swap moves it into place.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
const NEW_PREFIX: &str = ".dstorage-new-";
/// Prefix of a backup that holds the previous file while the swap runs.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
const OLD_PREFIX: &str = ".dstorage-old-";
/// Suffix shared by every temp and backup this module writes.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
const TEMP_SUFFIX: &str = ".tmp";

/// Name of the backup that holds the previous `flat` during a swap: `.dstorage-old-<pid>-<n>-<flat>.tmp`. The name
/// carries the final file's name, so a sweep after a crash can tell which final file a backup belongs to.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn backup_name(flat: &str) -> String {
    let n = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{OLD_PREFIX}{}-{n}-{flat}{TEMP_SUFFIX}", std::process::id())
}

/// The final file a backup name belongs to, when the name is exactly one `backup_name` writes. `None` for any other
/// name: the sweep then deletes it and never restores it.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn backup_target(file_name: &str) -> Option<&'static str> {
    let rest = file_name.strip_prefix(OLD_PREFIX)?.strip_suffix(TEMP_SUFFIX)?;
    let mut parts = rest.splitn(3, '-');
    let (pid, n, flat) = (parts.next()?, parts.next()?, parts.next()?);
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(pid) || !digits(n) {
        return None;
    }
    INSTALL_FLAT_NAMES.iter().copied().find(|f| *f == flat)
}

/// Removes every temp in `staged`. A temp that was already renamed into place no longer exists; that is not an error.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn remove_staged(staged: &[StagedFile]) {
    for s in staged {
        let _ = fs::remove_file(&s.tmp);
    }
}

/// Writes `data` to a new temp file in `dir` and flushes it to disk. The temp is removed again on any failure.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn stage_one(dir: &Path, flat: &'static str, data: &[u8]) -> Result<StagedFile, String> {
    let tmp = dir.join(unique_name("new"));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .map_err(|e| format!("create temp for {flat} in {}: {e}", dir.display()))?;
    let written = file.write_all(data).and_then(|()| file.sync_all());
    drop(file);
    if let Err(e) = written {
        let _ = fs::remove_file(&tmp);
        return Err(format!("write temp for {flat} in {}: {e}", dir.display()));
    }
    Ok(StagedFile { flat, tmp })
}

/// Stages every `(name, bytes)` pair as a temp in `dir`. If one fails, the temps already written are removed.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn stage_all(dir: &Path, files: &[(&'static str, Vec<u8>)]) -> Result<Vec<StagedFile>, String> {
    let mut staged: Vec<StagedFile> = Vec::new();
    for (flat, data) in files {
        match stage_one(dir, flat, data) {
            Ok(s) => staged.push(s),
            Err(e) => {
                remove_staged(&staged);
                return Err(e);
            }
        }
    }
    Ok(staged)
}

/// Moves the staged temps over their final names: core DLL, then `dstorage.dll`, then the two texts. Before each
/// final name is replaced, the existing file is renamed to a `.old` backup. If any step fails, every step already
/// done is undone (new file removed, backup renamed back), so the previous pair comes back whole. `rename` is
/// `fs::rename` in production; tests pass a closure that fails on purpose.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn swap_staged<F>(dir: &Path, staged: &[StagedFile], rename: F) -> Result<(), String>
where
    F: Fn(&Path, &Path) -> std::io::Result<()>,
{
    // (final path, backup of the previous file if there was one), in the order they were replaced.
    let mut done: Vec<(PathBuf, Option<PathBuf>)> = Vec::new();
    for flat in INSTALL_FLAT_NAMES {
        let Some(s) = staged.iter().find(|s| s.flat == flat) else {
            undo_swap(&done, &rename);
            remove_staged(staged);
            return Err(format!("internal: {flat} was not staged; nothing was installed."));
        };
        let final_path = dir.join(flat);
        let mut backup: Option<PathBuf> = None;
        if fs::symlink_metadata(&final_path).is_ok() {
            let old = dir.join(backup_name(flat));
            if let Err(e) = rename(&final_path, &old) {
                undo_swap(&done, &rename);
                remove_staged(staged);
                return Err(format!(
                    "DirectStorage files are in use by a running MapIO; restart MapIO and install again ({flat}: {e})."
                ));
            }
            backup = Some(old);
        }
        if let Err(e) = rename(&s.tmp, &final_path) {
            if let Some(old) = &backup {
                let _ = rename(old, &final_path);
            }
            undo_swap(&done, &rename);
            remove_staged(staged);
            return Err(format!("could not put {flat} in place in {}: {e}. The previous files were restored.", dir.display()));
        }
        done.push((final_path, backup));
    }
    // Success: the backups are no longer needed. Any temp left over is removed too.
    for (_, backup) in &done {
        if let Some(old) = backup {
            let _ = fs::remove_file(old);
        }
    }
    remove_staged(staged);
    Ok(())
}

/// Undoes the swaps in `done`, newest first: the new file is removed and the backup renamed back over it.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn undo_swap<F>(done: &[(PathBuf, Option<PathBuf>)], rename: &F)
where
    F: Fn(&Path, &Path) -> std::io::Result<()>,
{
    for (final_path, backup) in done.iter().rev() {
        let _ = fs::remove_file(final_path);
        if let Some(old) = backup {
            let _ = rename(old, final_path);
        }
    }
}

/// Writes the four allowlisted entries of the DirectStorage NuGet package flat into `dest`.
/// All entry names are checked before anything is read or written: a hostile name, or an allowlisted name listed
/// twice, refuses the whole package. Other entries are skipped and never written. Each allowlisted entry is refused
/// when its declared size, or the bytes it really inflates to, passes its cap. All four are read into memory first,
/// then staged as temps, then swapped in (see `swap_staged`). No pin is checked here; callers that need one use
/// `extract_directstorage_zip_with`.
#[cfg_attr(not(test), allow(dead_code))]
pub fn extract_directstorage_zip(bytes: &[u8], dest: &Path) -> Result<(), String> {
    extract_directstorage_zip_with(bytes, dest, |_| Ok(()))
}

/// As `extract_directstorage_zip`, but `verify_staged` sees the four temps (still outside their final names) before
/// the swap. A verification error removes the temps and leaves `dest` as it was.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn extract_directstorage_zip_with<V>(bytes: &[u8], dest: &Path, verify_staged: V) -> Result<(), String>
where
    V: FnOnce(&[StagedFile]) -> Result<(), String>,
{
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))
        .map_err(|e| format!("DirectStorage package is not a readable zip: {e}"))?;
    let mut names: Vec<String> = Vec::new();
    for entry in archive.file_names() {
        let name = entry.map_err(|e| format!("DirectStorage package has an unreadable entry name: {e}"))?;
        names.push(name.into_owned());
    }
    for name in &names {
        if hostile_entry_name(name) {
            return Err(format!(
                "DirectStorage package entry name {name:?} is not allowed (.., leading slash, backslash or colon); refusing the whole package"
            ));
        }
    }
    // file_names() yields each name once, so the reader's own duplicate flag is the check for repeated names.
    if archive.has_duplicate_names() {
        return Err("DirectStorage package lists an entry name more than once; refusing the whole package".to_string());
    }

    let mut extracted: Vec<(&str, Vec<u8>)> = Vec::new();
    for (entry, flat, cap) in DIRECTSTORAGE_ENTRIES {
        let Some(index) = archive.index_for_name(entry) else {
            return Err(format!("The DirectStorage package is missing {entry}."));
        };
        let mut file = archive
            .by_index(index)
            .map_err(|e| format!("read {entry} from the DirectStorage package: {e}"))?;
        if file.is_dir() || file.is_symlink() {
            return Err(format!("DirectStorage package entry {entry} is not a regular file; refusing it"));
        }
        if file.size() > cap {
            return Err(format!(
                "DirectStorage package entry {entry} declares {} bytes, above its {cap}-byte cap; refused",
                file.size()
            ));
        }
        let data = read_entry_capped(&mut file, cap, entry)?;
        extracted.push((flat, data));
    }

    fs::create_dir_all(dest).map_err(|e| format!("create {}: {e}", dest.display()))?;
    // Stage every file as a temp beside its final name. Nothing in `dest` under a real name changes until the swap.
    let staged = stage_all(dest, &extracted)?;
    if let Err(e) = verify_staged(&staged) {
        remove_staged(&staged);
        return Err(e);
    }
    swap_staged(dest, &staged, |from, to| fs::rename(from, to))
        .map_err(|e| format!("{e} (folder {})", dest.display()))
}

/// Installs the DirectStorage runtime from the bytes of the pinned NuGet package: no temp file and no re-read of an
/// archive. The package hash is checked first, so an altered download is never opened as a zip. The extracted DLLs
/// are checked against their pins while still temps; only then are they swapped into place (see `swap_staged`).
/// Holds `DS_INSTALL_LOCK` for the whole install.
#[cfg_attr(not(test), allow(dead_code))]
pub fn install_directstorage_from_bytes(data_root: &Path, bytes: &[u8]) -> Result<InstallResult, String> {
    let _guard = DS_INSTALL_LOCK.lock();
    install_directstorage_from_bytes_locked(data_root, bytes)
}

/// The install itself. The caller must already hold `DS_INSTALL_LOCK`.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn install_directstorage_from_bytes_locked(data_root: &Path, bytes: &[u8]) -> Result<InstallResult, String> {
    let spec = lookup_tool("directstorage")?;
    let name = spec.display_name;
    // Refuse a link or a non-folder destination before anything is written.
    check_install_destination(data_root).map_err(|e| format!("{name} install refused: {e}"))?;
    let expected = spec.sha256.ok_or_else(|| format!("{name} has no pinned SHA-256; refusing to install."))?;
    verify_sha256_hex(bytes, expected).map_err(|e| format!("{name} download refused: {e} Nothing was extracted."))?;

    let dir = directstorage_dir(data_root);
    extract_directstorage_zip_with(bytes, &dir, |staged| {
        for (flat, pin) in [("dstoragecore.dll", DSTORAGECORE_DLL_SHA256), ("dstorage.dll", DSTORAGE_DLL_SHA256)] {
            let s = staged.iter().find(|s| s.flat == flat).ok_or_else(|| format!("{name} install refused: {flat} was not staged."))?;
            check_pinned_bytes(&s.tmp, pin).map_err(|e| format!("{name} install refused: {e}. Nothing was installed."))?;
        }
        Ok(())
    })
    .map_err(|e| format!("{name} install refused: {e}"))?;
    let dll = dir.join("dstorage.dll");

    let url = spec.windows_zip_url.unwrap_or(spec.upstream_url);
    let notice_path = dir.join("LICENSE-NOTICE.txt");
    let notice = format!(
        "{}\nLicense: {}\nUpstream: {}\nDownloaded from: {}\nInstalled locally for MapIO reference benchmarking.\n",
        spec.display_name, spec.license, spec.upstream_url, url
    );
    let _ = fs::write(&notice_path, notice);

    Ok(InstallResult {
        tool: spec.id.to_string(),
        executable_path: dll.to_string_lossy().to_string(),
        license: spec.license.to_string(),
        notice_path: notice_path.to_string_lossy().to_string(),
    })
}

/// Refuses an install when `<data_root>/tools` or `<data_root>/tools/directstorage` is a link or reparse point, or
/// exists and is not a folder. Looks at the entries themselves (symlink_metadata), never through them.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn check_install_destination(data_root: &Path) -> Result<(), String> {
    let tools = data_root.join("tools");
    let dir = directstorage_dir(data_root);
    for (path, label) in [(tools, r"tools"), (dir, r"tools\directstorage")] {
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!(r"{label} could not be inspected before install: {e}")),
            Ok(meta) => {
                if is_link_meta(&meta) {
                    return Err(format!(r"{label} is a link (reparse point); refusing to install into it."));
                }
                if !meta.is_dir() {
                    return Err(format!(r"{label} exists and is not a folder; refusing to install into it."));
                }
            }
        }
    }
    Ok(())
}

/// Startup sweep of `<data_root>/tools/directstorage`, run once before anything loads the pair. A crash during an install
/// can leave `.dstorage-new-*.tmp` temps and `.dstorage-old-*.tmp` backups. A backup whose final file is missing is the
/// previous file of a swap that was cut short, so it is renamed back to its final name; if that rename fails it is kept.
/// Every other temp or backup is deleted. Links and non-files are skipped, never followed. The four real files are never
/// named by the sweep. Holds `DS_INSTALL_LOCK`; errors are ignored and a leftover that stays is tried again next start.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub fn sweep_stale_install_files(data_root: &Path) {
    let _guard = DS_INSTALL_LOCK.lock();
    // A link or a non-folder at `tools` or `tools/directstorage` means nothing is swept through it.
    if check_install_destination(data_root).is_err() {
        return;
    }
    let dir = directstorage_dir(data_root);
    let Ok(entries) = fs::read_dir(&dir) else { return };
    let mut backups: Vec<(Option<&'static str>, PathBuf)> = Vec::new();
    let mut temps: Vec<PathBuf> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else { continue };
        let is_old = name.starts_with(OLD_PREFIX) && name.ends_with(TEMP_SUFFIX);
        let is_new = name.starts_with(NEW_PREFIX) && name.ends_with(TEMP_SUFFIX);
        if !is_old && !is_new {
            continue;
        }
        // The entry itself is inspected, never its target: a link or a non-file is skipped.
        let Ok(meta) = fs::symlink_metadata(&path) else { continue };
        if is_link_meta(&meta) || !meta.is_file() {
            continue;
        }
        if is_old {
            let target = backup_target(name);
            backups.push((target, path));
        } else {
            temps.push(path);
        }
    }
    backups.sort_by(|a, b| a.1.cmp(&b.1));
    for flat in INSTALL_FLAT_NAMES {
        let final_path = dir.join(flat);
        let mut missing = matches!(fs::symlink_metadata(&final_path), Err(ref e) if e.kind() == std::io::ErrorKind::NotFound);
        for (_, path) in backups.iter().filter(|(target, _)| *target == Some(flat)) {
            if !missing {
                let _ = fs::remove_file(path);
            } else if fs::rename(path, &final_path).is_ok() {
                // Restored: the first backup in name order comes back, and any later backup for this name is removed.
                missing = false;
            }
        }
    }
    for (target, path) in &backups {
        if target.is_none() {
            let _ = fs::remove_file(path);
        }
    }
    for path in &temps {
        let _ = fs::remove_file(path);
    }
}

#[cfg(windows)]
fn tool_http_client() -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(180))
        .user_agent("MapIO-Desktop/0.1")
        .build()
        .map_err(|e| format!("http client: {e}"))
}

/// DirectStorage download: the NuGet package is read into memory under its cap, then handed to
/// `install_directstorage_from_bytes`. Nothing reaches the disk until the pinned hash matches.
#[cfg(windows)]
fn download_directstorage(data_root: &Path, spec: &ToolSpec, url: &str) -> Result<InstallResult, String> {
    // Held across the download and the install, so a loader never sees the folder mid-swap. The install below must
    // not take the lock again (parking_lot mutexes are not reentrant), hence the unlocked variant.
    let _guard = DS_INSTALL_LOCK.lock();
    let client = tool_http_client()?;
    let mut resp = client
        .get(url)
        .send()
        .map_err(|e| format!("download {} from {url}: {e}", spec.display_name))?;
    if !resp.status().is_success() {
        return Err(format!("download {} failed with HTTP {}", spec.display_name, resp.status()));
    }
    let mut bytes: Vec<u8> = Vec::new();
    copy_capped(&mut resp, &mut bytes, DIRECTSTORAGE_MAX_DOWNLOAD_BYTES)
        .map_err(|e| format!("{} download refused: {e}. Nothing was extracted.", spec.display_name))?;
    install_directstorage_from_bytes_locked(data_root, &bytes)
}

#[cfg(windows)]
fn find_executable(root: &Path, target_name: &str) -> Option<PathBuf> {
    let want = target_name.to_ascii_lowercase();
    let mut stack = vec![root.to_path_buf()];
    let mut fallback: Option<PathBuf> = None;
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                stack.push(p);
            } else if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                if name.to_ascii_lowercase() == want {
                    let s = p.to_string_lossy().to_ascii_lowercase();
                    if s.contains("amd64") || s.contains("x64") || s.contains("win64") {
                        return Some(p);
                    }
                    fallback.get_or_insert(p);
                }
            }
        }
    }
    fallback
}

#[cfg(test)]
mod tests {
    use super::*;

    const ABC_SHA256: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    #[test]
    fn allowlist_has_all_open_source_engines() {
        for id in ["diskspd", "fio", "iometer", "elbencho"] {
            let spec = lookup_tool(id).expect("allowlisted engine");
            assert!(!spec.license.is_empty());
            assert!(spec.upstream_url.starts_with("https://"));
        }
    }

    #[test]
    fn all_allowlisted_engines_pin_sha256_and_fixed_urls() {
        for spec in ALLOWED_TOOLS {
            let hash = spec.sha256.unwrap_or_else(|| panic!("{} must pin a sha256", spec.id));
            assert_eq!(hash.len(), 64, "{} sha256 length", spec.id);
            assert!(hash.chars().all(|c| c.is_ascii_hexdigit()), "{} sha256 hex: {hash}", spec.id);
            if let Some(url) = spec.windows_zip_url {
                assert!(!url.contains("/releases/latest/"), "{} must pin a release tag, not /releases/latest/: {url}", spec.id);
            }
        }
    }

    #[test]
    fn the_elbencho_pin_is_the_newest_release_with_its_downloaded_sha256() {
        // GitHub latest release v3.4-3 (published 2026-12-09). The digest matches GitHub's release-asset digest and a
        // download of elbencho-windows.zip hashed on 2026-12-13.
        let spec = lookup_tool("elbencho").expect("elbencho is allowlisted");
        assert_eq!(spec.display_name, "elbencho 3.4-3");
        assert_eq!(spec.windows_zip_url, Some("https://github.com/breuner/elbencho/releases/download/v3.4-3/elbencho-windows.zip"));
        assert_eq!(spec.sha256, Some("7647DD7C94FA69D298EF74FE2F55F293B0D1DC775DFDA3476BEAF1C431EC13C1"));
    }

    #[test]
    fn directstorage_is_allowlisted_with_pinned_nuget_package() {
        let spec = lookup_tool("directstorage").expect("directstorage is allowlisted");
        assert_eq!(spec.exe_name, "dstorage.dll");
        assert_eq!(spec.display_name, "Microsoft DirectStorage 1.4.0 runtime");
        assert_eq!(spec.upstream_url, "https://github.com/microsoft/DirectStorage");
        let url = spec.windows_zip_url.expect("nupkg download url");
        assert!(url.starts_with("https://api.nuget.org/"), "download must come from nuget.org: {url}");
        assert!(url.ends_with("microsoft.direct3d.directstorage.1.4.0.nupkg"));
        let hash = spec.sha256.expect("directstorage pins a sha256");
        assert_eq!(hash.len(), 64);
        assert!(hash.chars().all(|c| c.is_ascii_hexdigit()), "sha256 must be hex: {hash}");
    }

    #[test]
    fn rejects_unknown_tool() {
        assert!(lookup_tool("arbitrary-binary").is_err());
        let err = lookup_tool("arbitrary-binary").unwrap_err();
        assert!(err.contains("directstorage"), "error must list directstorage: {err}");
    }

    #[test]
    fn refuses_install_without_license_acceptance() {
        let err = install_tool(Path::new("."), "diskspd", false).unwrap_err();
        assert!(err.contains("License acceptance is required"));
    }

    #[test]
    fn refuses_directstorage_install_without_license_acceptance() {
        let err = install_tool(Path::new("."), "directstorage", false).unwrap_err();
        assert!(err.contains("License acceptance is required"), "got: {err}");
    }

    #[test]
    fn verify_sha256_accepts_correct_hash_of_known_bytes() {
        assert_eq!(sha256_hex(b"abc"), ABC_SHA256);
        assert!(verify_sha256_hex(b"abc", ABC_SHA256).is_ok());
    }

    #[test]
    fn verify_sha256_is_case_insensitive() {
        assert!(verify_sha256_hex(b"abc", &ABC_SHA256.to_ascii_uppercase()).is_ok());
    }

    #[test]
    fn verify_sha256_refuses_wrong_hash_naming_both() {
        let wrong = "0".repeat(64);
        let err = verify_sha256_hex(b"abc", &wrong).unwrap_err();
        assert!(err.contains(&wrong), "message must name the expected hash: {err}");
        assert!(err.contains(ABC_SHA256), "message must name the actual hash: {err}");
    }

    #[test]
    fn directstorage_dir_ends_with_tools_directstorage() {
        let dir = directstorage_dir(Path::new("some-data-root"));
        assert!(dir.ends_with(Path::new("tools").join("directstorage")), "got {}", dir.display());
    }

    #[test]
    fn directstorage_files_present_false_for_empty_dir() {
        let Some(dir) = crate::bench::scratch_dir("ds-files-empty") else { return };
        assert!(!directstorage_files_present(&dir));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn directstorage_files_present_needs_both_dlls() {
        let Some(dir) = crate::bench::scratch_dir("ds-files-both") else { return };
        fs::write(dir.join("dstorage.dll"), b"x").unwrap();
        assert!(!directstorage_files_present(&dir), "dstorage.dll alone is not enough");
        fs::write(dir.join("dstoragecore.dll"), b"x").unwrap();
        assert!(directstorage_files_present(&dir));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pinned_directstorage_hashes_are_64_hex_chars() {
        for h in [DSTORAGE_DLL_SHA256, DSTORAGECORE_DLL_SHA256] {
            assert_eq!(h.len(), 64, "{h}");
            assert!(h.chars().all(|c| c.is_ascii_hexdigit()), "not hex: {h}");
        }
    }

    #[test]
    fn unit_tests_do_not_reach_the_network() {
        // The HTTP client is only used by install_tool's download path, which no unit test calls.
        let src = include_str!("tool_installer.rs");
        let tests = &src[src.find("#[cfg(test)]").expect("test module")..];
        assert!(!tests.contains(concat!("req", "west")), "unit tests must stay offline");
    }

    #[test]
    fn verify_directstorage_pair_refuses_missing_core_file() {
        let Some(dir) = crate::bench::scratch_dir("ds-pair-missing-core") else { return };
        fs::write(dir.join("dstorage.dll"), b"x").unwrap();
        let err = verify_directstorage_pair(&dir.join("dstorage.dll")).unwrap_err();
        assert!(err.contains("dstoragecore.dll"), "message must name the missing core: {err}");
        assert!(err.contains("missing"), "message must say it is missing: {err}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn verify_directstorage_pair_refuses_wrong_bytes_naming_the_file() {
        let Some(dir) = crate::bench::scratch_dir("ds-pair-wrong-bytes") else { return };
        fs::write(dir.join("dstorage.dll"), b"not the pinned dstorage.dll").unwrap();
        fs::write(dir.join("dstoragecore.dll"), b"not the pinned dstoragecore.dll").unwrap();
        let err = verify_directstorage_pair(&dir.join("dstorage.dll")).unwrap_err();
        assert!(err.contains("dstorage.dll"), "message must name the file: {err}");
        assert!(err.contains(DSTORAGE_DLL_SHA256), "message must name the expected hash: {err}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn verify_directstorage_pair_accepts_nothing_when_files_are_empty() {
        let Some(dir) = crate::bench::scratch_dir("ds-pair-empty") else { return };
        fs::write(dir.join("dstorage.dll"), b"").unwrap();
        fs::write(dir.join("dstoragecore.dll"), b"").unwrap();
        assert!(verify_directstorage_pair(&dir.join("dstorage.dll")).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn verify_directstorage_pair_refuses_symbolic_link() {
        use crate::bench::pinned_dll::{require_runtime, skip_decision};
        let Some(dir) = crate::bench::scratch_dir("ds-pair-symlink") else { return };
        let target = dir.join("real-dstorage.dll");
        fs::write(&target, b"").unwrap();
        if let Err(e) = std::os::windows::fs::symlink_file(&target, dir.join("dstorage.dll")) {
            let msg = format!("verify_directstorage_pair_refuses_symbolic_link cannot create a symbolic link here ({e}); it needs developer mode or the symlink privilege");
            match skip_decision(require_runtime(), &msg) {
                Ok(()) => {
                    eprintln!("SKIPPED {msg}");
                    let _ = fs::remove_dir_all(&dir);
                    return;
                }
                Err(m) => panic!("{m}"),
            }
        }
        fs::write(dir.join("dstoragecore.dll"), b"").unwrap();
        let err = verify_directstorage_pair(&dir.join("dstorage.dll")).unwrap_err();
        assert!(err.contains("symbolic link"), "got: {err}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn copy_capped_copies_up_to_the_cap_and_no_further() {
        let mut dst: Vec<u8> = Vec::new();
        let n = copy_capped(&mut std::io::Cursor::new(vec![7u8; 10]), &mut dst, 10).expect("exactly at cap");
        assert_eq!(n, 10);
        assert_eq!(dst.len(), 10);

        let mut dst: Vec<u8> = Vec::new();
        let err = copy_capped(&mut std::io::Cursor::new(vec![7u8; 10]), &mut dst, 9).unwrap_err();
        assert!(err.contains("cap"), "got: {err}");
        assert!(dst.len() <= 9, "wrote {} bytes past a 9-byte cap", dst.len());
    }

    #[test]
    fn download_caps_are_64_mib_for_directstorage_and_512_mib_otherwise() {
        assert_eq!(DIRECTSTORAGE_MAX_DOWNLOAD_BYTES, 64 * 1024 * 1024);
        assert_eq!(MAX_DOWNLOAD_BYTES, 512 * 1024 * 1024);
    }

    #[test]
    fn join_system_exe_joins_under_the_given_system_dir() {
        assert_eq!(join_system_exe(Path::new("/sys/dir"), "msiexec.exe"), PathBuf::from("/sys/dir/msiexec.exe"));
    }

    #[cfg(windows)]
    #[test]
    fn system_exe_is_under_the_win32_system_directory() {
        let p = system_exe(r"WindowsPowerShell\v1.0\powershell.exe").expect("GetSystemDirectoryW");
        let s = p.to_string_lossy().to_ascii_lowercase();
        assert!(s.ends_with(r"\system32\windowspowershell\v1.0\powershell.exe"), "got {s}");
    }

    #[test]
    fn system_exe_reads_no_environment_variables() {
        // Production code only: the slice stops at the test module, so the needles below are not found in this test.
        let src = include_str!("tool_installer.rs");
        let prod = &src[..src.find("#[cfg(test)]").expect("test module")];
        assert!(!prod.contains("env::var"), "system paths must come from the Win32 API, not the environment");
        assert!(!prod.contains("var_os("), "system paths must come from the Win32 API, not the environment");
    }

    #[test]
    fn directstorage_refuses_without_acceptance_before_any_network() {
        let Some(dir) = crate::bench::scratch_dir("ds-refuse-no-accept") else { return };
        let err = install_tool(&dir, "directstorage", false).unwrap_err();
        assert!(err.contains("License acceptance is required"), "got: {err}");
        assert!(!dir.join("tools").join("directstorage").exists(), "no tools/directstorage folder before acceptance");
        let _ = fs::remove_dir_all(&dir);
    }

    /// Builds an in-memory zip (deflate) from `entries`, for the extractor tests.
    fn build_zip(entries: &[(&str, Vec<u8>)]) -> Vec<u8> {
        use std::io::Write;
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, data) in entries {
            w.start_file(*name, opts).expect("start zip entry");
            w.write_all(data).expect("write zip entry");
        }
        w.finish().expect("finish zip").into_inner()
    }

    /// The four allowlisted entries with small fixture bodies. Fixture bytes do not match the real pins; the
    /// extractor does not check pins (install_directstorage_from_bytes does that, and verify_directstorage_pair).
    fn fixture_package() -> Vec<(&'static str, Vec<u8>)> {
        vec![
            ("native/bin/x64/dstoragecore.dll", b"core-fixture".to_vec()),
            ("LICENSE.txt", b"license-fixture".to_vec()),
            ("NOTICES.txt", b"notices-fixture".to_vec()),
            ("native/bin/x64/dstorage.dll", b"dll-fixture".to_vec()),
        ]
    }

    #[test]
    fn directstorage_extractor_writes_only_the_four_allowlisted_entries() {
        let Some(dir) = crate::bench::scratch_dir("ds-extract-allowlist") else { return };
        let mut entries = fixture_package();
        entries.push(("native/bin/x64/other.dll", b"other".to_vec()));
        entries.push(("docs/readme.txt", b"readme".to_vec()));
        entries.push(("lib/net8.0/dstorage.managed.dll", b"managed".to_vec()));
        let dest = dir.join("out");
        extract_directstorage_zip(&build_zip(&entries), &dest).expect("extract");
        let mut names: Vec<String> = fs::read_dir(&dest)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, vec!["LICENSE.txt", "NOTICES.txt", "dstorage.dll", "dstoragecore.dll"]);
        assert_eq!(fs::read(dest.join("dstorage.dll")).unwrap(), b"dll-fixture");
        assert_eq!(fs::read(dest.join("dstoragecore.dll")).unwrap(), b"core-fixture");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn directstorage_extractor_refuses_hostile_names_and_writes_nothing() {
        let Some(dir) = crate::bench::scratch_dir("ds-extract-hostile") else { return };
        for hostile in ["../evil.dll", r"..\x", "/abs", r"\abs", "C:/x", "native/bin/x64/dstorage.dll:ads", r"native\bin\x64\other.dll"] {
            let mut entries = fixture_package();
            entries.push((hostile, b"evil".to_vec()));
            let dest = dir.join("out");
            let err = extract_directstorage_zip(&build_zip(&entries), &dest).unwrap_err();
            assert!(err.contains("not allowed"), "{hostile}: got {err}");
            assert!(!dest.exists(), "{hostile}: nothing may be created or written");
        }
        assert!(!dir.join("evil.dll").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn directstorage_extractor_refuses_a_repeated_allowlisted_name() {
        let Some(dir) = crate::bench::scratch_dir("ds-extract-dup") else { return };
        let mut entries = fixture_package();
        // The zip writer refuses a repeated name, so write a same-length decoy name and patch every copy of it
        // (local header and central directory) back to the real name. The names are not part of the CRC.
        entries.push(("LICENSE.tzt", b"second".to_vec()));
        let mut bytes = build_zip(&entries);
        let (from, to) = (b"LICENSE.tzt".as_slice(), b"LICENSE.txt".as_slice());
        let mut patched = 0;
        let mut i = 0;
        while i + from.len() <= bytes.len() {
            if &bytes[i..i + from.len()] == from {
                bytes[i..i + from.len()].copy_from_slice(to);
                patched += 1;
                i += from.len();
            } else {
                i += 1;
            }
        }
        assert_eq!(patched, 2, "expected the decoy name in the local header and the central directory");
        let dest = dir.join("out");
        let err = extract_directstorage_zip(&bytes, &dest).unwrap_err();
        assert!(err.contains("more than once"), "got: {err}");
        assert!(!dest.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn directstorage_extractor_refuses_declared_oversize_dll() {
        let Some(dir) = crate::bench::scratch_dir("ds-extract-oversize") else { return };
        let mut entries = fixture_package();
        entries.retain(|(n, _)| *n != "native/bin/x64/dstorage.dll");
        entries.push(("native/bin/x64/dstorage.dll", vec![0u8; DIRECTSTORAGE_MAX_DLL_BYTES as usize + 1]));
        let dest = dir.join("out");
        let err = extract_directstorage_zip(&build_zip(&entries), &dest).unwrap_err();
        assert!(err.contains("dstorage.dll") && err.contains("cap"), "got: {err}");
        assert!(!dest.join("dstorage.dll").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_entry_capped_refuses_a_read_past_the_cap() {
        let ok = read_entry_capped(std::io::Cursor::new(vec![7u8; 10]), 10, "t").expect("exactly at the cap");
        assert_eq!(ok.len(), 10);
        let err = read_entry_capped(std::io::Cursor::new(vec![7u8; 10]), 9, "t").unwrap_err();
        assert!(err.contains("cap"), "got: {err}");
    }

    #[test]
    fn install_from_bytes_checks_the_package_hash_before_unzipping() {
        let Some(dir) = crate::bench::scratch_dir("ds-install-hash-first") else { return };
        // A valid zip with the right entries, but not the pinned bytes: it must be refused before any extraction.
        let bytes = build_zip(&fixture_package());
        let err = install_directstorage_from_bytes(&dir, &bytes).unwrap_err();
        assert!(err.contains("SHA-256 mismatch"), "got: {err}");
        assert!(!directstorage_dir(&dir).exists(), "a hash mismatch must not create or extract anything");
        let _ = fs::remove_dir_all(&dir);
    }

    fn write_old_pair(dir: &Path) {
        fs::write(dir.join("dstoragecore.dll"), b"old-core").unwrap();
        fs::write(dir.join("dstorage.dll"), b"old-dll").unwrap();
    }

    fn names_in(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    fn staged_new_set(dir: &Path) -> Vec<StagedFile> {
        stage_all(
            dir,
            &[
                ("dstoragecore.dll", b"new-core".to_vec()),
                ("dstorage.dll", b"new-dll".to_vec()),
                ("LICENSE.txt", b"new-license".to_vec()),
                ("NOTICES.txt", b"new-notices".to_vec()),
            ],
        )
        .expect("stage the new files")
    }

    #[test]
    fn is_link_attr_detects_the_reparse_point_bit_only() {
        assert!(is_link_attr(0x400), "FILE_ATTRIBUTE_REPARSE_POINT alone");
        assert!(is_link_attr(0x420), "reparse point with directory bit");
        assert!(!is_link_attr(0x10), "plain directory");
        assert!(!is_link_attr(0x20), "archive attribute");
        assert!(!is_link_attr(0), "no attributes");
    }

    #[test]
    fn ds_install_lock_is_held_while_a_guard_exists() {
        let guard = DS_INSTALL_LOCK.lock();
        assert!(DS_INSTALL_LOCK.try_lock().is_none(), "a second taker must wait while a guard is held");
        drop(guard);
    }

    #[test]
    fn install_refuses_when_tools_directstorage_is_a_regular_file() {
        let Some(root) = crate::bench::scratch_dir("ds-install-dest-file") else { return };
        fs::create_dir_all(root.join("tools")).unwrap();
        fs::write(root.join("tools").join("directstorage"), b"not a folder").unwrap();
        let err = install_directstorage_from_bytes(&root, &build_zip(&fixture_package())).unwrap_err();
        assert!(err.contains(r"tools\directstorage"), "got: {err}");
        assert!(err.contains("not a folder"), "got: {err}");
        assert_eq!(fs::read(root.join("tools").join("directstorage")).unwrap(), b"not a folder", "the file must be untouched");
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn install_refuses_when_tools_directstorage_is_a_link() {
        use crate::bench::pinned_dll::{require_runtime, skip_decision};
        let Some(root) = crate::bench::scratch_dir("ds-install-dest-link") else { return };
        let target = root.join("elsewhere");
        fs::create_dir_all(&target).unwrap();
        fs::create_dir_all(root.join("tools")).unwrap();
        if let Err(e) = std::os::windows::fs::symlink_dir(&target, root.join("tools").join("directstorage")) {
            let msg = format!("install_refuses_when_tools_directstorage_is_a_link cannot create a directory symbolic link here ({e}); it needs developer mode or the symlink privilege");
            match skip_decision(require_runtime(), &msg) {
                Ok(()) => {
                    eprintln!("SKIPPED {msg}");
                    let _ = fs::remove_dir_all(&root);
                    return;
                }
                Err(m) => panic!("{m}"),
            }
        }
        let err = install_directstorage_from_bytes(&root, &build_zip(&fixture_package())).unwrap_err();
        assert!(err.contains(r"tools\directstorage is a link (reparse point); refusing to install into it."), "got: {err}");
        assert!(fs::read_dir(&target).unwrap().next().is_none(), "nothing may be written through the link");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn verify_directstorage_pair_refuses_a_file_over_the_cap_before_reading_it() {
        let Some(dir) = crate::bench::scratch_dir("ds-pair-over-cap") else { return };
        let big = fs::File::create(dir.join("dstorage.dll")).unwrap();
        big.set_len(DS_MAX_FILE_BYTES + 1).unwrap();
        drop(big);
        fs::write(dir.join("dstoragecore.dll"), b"x").unwrap();
        let err = verify_directstorage_pair(&dir.join("dstorage.dll")).unwrap_err();
        assert!(err.contains("cap"), "got: {err}");
        assert!(err.contains("refused without reading"), "got: {err}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn swap_success_leaves_exactly_the_four_files_and_no_temp_or_old_files() {
        let Some(dir) = crate::bench::scratch_dir("ds-swap-ok") else { return };
        write_old_pair(&dir);
        let staged = staged_new_set(&dir);
        swap_staged(&dir, &staged, |f, t| fs::rename(f, t)).expect("swap");
        assert_eq!(names_in(&dir), vec!["LICENSE.txt", "NOTICES.txt", "dstorage.dll", "dstoragecore.dll"]);
        assert_eq!(fs::read(dir.join("dstorage.dll")).unwrap(), b"new-dll");
        assert_eq!(fs::read(dir.join("dstoragecore.dll")).unwrap(), b"new-core");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn swap_second_failure_rolls_back_to_the_previous_pair_with_no_leftovers() {
        let Some(dir) = crate::bench::scratch_dir("ds-swap-rollback") else { return };
        write_old_pair(&dir);
        let staged = staged_new_set(&dir);
        // Fails only the temp -> dstorage.dll step: the core has already been swapped by then.
        let fail_dll_swap = |from: &Path, to: &Path| -> std::io::Result<()> {
            let from_is_temp = from.file_name().is_some_and(|n| n.to_string_lossy().starts_with(".dstorage-new-"));
            if from_is_temp && to.file_name() == Some(std::ffi::OsStr::new("dstorage.dll")) {
                return Err(std::io::Error::other("injected second swap failure"));
            }
            fs::rename(from, to)
        };
        let err = swap_staged(&dir, &staged, fail_dll_swap).unwrap_err();
        assert!(err.contains("restored"), "got: {err}");
        assert_eq!(fs::read(dir.join("dstoragecore.dll")).unwrap(), b"old-core", "core must be the previous one");
        assert_eq!(fs::read(dir.join("dstorage.dll")).unwrap(), b"old-dll", "dll must be the previous one");
        assert_eq!(names_in(&dir), vec!["dstorage.dll", "dstoragecore.dll"], "no temp or .old files may remain");
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn swap_refused_while_dstorage_dll_is_held_restores_the_previous_pair() {
        use std::os::windows::fs::OpenOptionsExt;
        let Some(dir) = crate::bench::scratch_dir("ds-swap-held") else { return };
        write_old_pair(&dir);
        let staged = staged_new_set(&dir);
        // FILE_SHARE_READ only: no delete or write sharing, as a loaded DLL is opened.
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(dir.join("dstorage.dll"))
            .expect("hold dstorage.dll open");
        let err = swap_staged(&dir, &staged, |f, t| fs::rename(f, t)).unwrap_err();
        drop(held);
        assert!(err.contains("in use by a running MapIO"), "got: {err}");
        assert!(err.contains("restart MapIO"), "got: {err}");
        assert_eq!(fs::read(dir.join("dstoragecore.dll")).unwrap(), b"old-core", "the core swapped before the failure must be undone");
        assert_eq!(names_in(&dir), vec!["dstorage.dll", "dstoragecore.dll"], "no temp or .old files may remain");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn extract_with_failing_verification_leaves_the_folder_without_the_four_files() {
        let Some(dir) = crate::bench::scratch_dir("ds-extract-verify-fail") else { return };
        let dest = dir.join("out");
        let err = extract_directstorage_zip_with(&build_zip(&fixture_package()), &dest, |_| Err("pin refused".to_string()))
            .unwrap_err();
        assert_eq!(err, "pin refused");
        assert!(names_in(&dest).is_empty(), "temps must be removed when verification fails");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn backup_name_round_trips_the_original_file_name() {
        for flat in INSTALL_FLAT_NAMES {
            let name = backup_name(flat);
            assert!(name.starts_with(".dstorage-old-") && name.ends_with(".tmp"), "got {name}");
            assert_eq!(backup_target(&name), Some(flat), "the backup of {flat} must name it back: {name}");
        }
    }

    #[test]
    fn backup_target_rejects_unknown_and_malformed_names() {
        for bad in [
            ".dstorage-old-1-2-evil.dll.tmp",
            ".dstorage-old-a-2-dstorage.dll.tmp",
            ".dstorage-old-1-b-dstorage.dll.tmp",
            ".dstorage-old-1-2-dstorage.dll",
            ".dstorage-old-1-2-dstorage.dll.tmp.bak",
            "dstorage.dll",
            "LICENSE-NOTICE.txt",
        ] {
            assert_eq!(backup_target(bad), None, "{bad} must not decode to a final file");
        }
    }

    #[test]
    fn swap_names_each_backup_after_the_file_it_holds() {
        let Some(dir) = crate::bench::scratch_dir("ds-swap-backup-names") else { return };
        write_old_pair(&dir);
        let staged = staged_new_set(&dir);
        let pairs = std::cell::RefCell::new(Vec::<(String, String)>::new());
        let record = |from: &Path, to: &Path| -> std::io::Result<()> {
            let to_name = to.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if to_name.starts_with(".dstorage-old-") {
                let from_name = from.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                pairs.borrow_mut().push((from_name, to_name));
            }
            fs::rename(from, to)
        };
        swap_staged(&dir, &staged, record).expect("swap");
        let pairs = pairs.into_inner();
        assert_eq!(pairs.len(), 2, "both old files must be backed up");
        for (final_name, backup) in pairs {
            assert_eq!(backup_target(&backup), Some(final_name.as_str()), "{backup} must name {final_name}");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    /// The `tools/directstorage` folder under a scratch root, created empty. Returns (root, dir).
    fn sweep_fixture(tag: &str) -> Option<(PathBuf, PathBuf)> {
        let root = crate::bench::scratch_dir(tag)?;
        let dir = directstorage_dir(&root);
        fs::create_dir_all(&dir).ok()?;
        Some((root, dir))
    }

    #[test]
    fn sweep_removes_leftover_temps_and_keeps_the_real_files() {
        let Some((root, dir)) = sweep_fixture("ds-sweep-leftovers") else { return };
        fs::write(dir.join("dstorage.dll"), b"keep-dll").unwrap();
        fs::write(dir.join("dstoragecore.dll"), b"keep-core").unwrap();
        fs::write(dir.join("LICENSE.txt"), b"keep-license").unwrap();
        fs::write(dir.join("NOTICES.txt"), b"keep-notices").unwrap();
        fs::write(dir.join(".dstorage-new-7-1.tmp"), b"half-written").unwrap();
        // Its final file is present, so this backup is only a leftover of a swap that finished.
        fs::write(dir.join(backup_name("dstorage.dll")), b"old-dll").unwrap();
        sweep_stale_install_files(&root);
        assert_eq!(names_in(&dir), vec!["LICENSE.txt", "NOTICES.txt", "dstorage.dll", "dstoragecore.dll"]);
        assert_eq!(fs::read(dir.join("dstorage.dll")).unwrap(), b"keep-dll");
        assert_eq!(fs::read(dir.join("dstoragecore.dll")).unwrap(), b"keep-core");
        assert_eq!(fs::read(dir.join("LICENSE.txt")).unwrap(), b"keep-license");
        assert_eq!(fs::read(dir.join("NOTICES.txt")).unwrap(), b"keep-notices");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn sweep_restores_a_backup_whose_final_file_is_missing() {
        let Some((root, dir)) = sweep_fixture("ds-sweep-restore") else { return };
        // A kill between the two renames of a swap: the core is new, the dll was backed up and not yet replaced.
        fs::write(dir.join("dstoragecore.dll"), b"new-core").unwrap();
        fs::write(dir.join(backup_name("dstorage.dll")), b"old-dll").unwrap();
        fs::write(dir.join(".dstorage-new-7-2.tmp"), b"new-dll").unwrap();
        sweep_stale_install_files(&root);
        assert_eq!(fs::read(dir.join("dstorage.dll")).unwrap(), b"old-dll", "the backup must be renamed back");
        assert_eq!(names_in(&dir), vec!["dstorage.dll", "dstoragecore.dll"], "no backup or temp may remain");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn sweep_leaves_near_miss_names_alone() {
        let Some((root, dir)) = sweep_fixture("ds-sweep-near-miss") else { return };
        for name in ["LICENSE-NOTICE.txt", ".dstorage-other.tmp", "x.dstorage-new-1.tmp", ".dstorage-new-1-2.txt"] {
            fs::write(dir.join(name), b"keep").unwrap();
        }
        sweep_stale_install_files(&root);
        assert_eq!(
            names_in(&dir),
            vec![".dstorage-new-1-2.txt", ".dstorage-other.tmp", "LICENSE-NOTICE.txt", "x.dstorage-new-1.tmp"]
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn sweep_does_not_follow_a_link_named_like_a_backup() {
        use crate::bench::pinned_dll::{require_runtime, skip_decision};
        let Some((root, dir)) = sweep_fixture("ds-sweep-link") else { return };
        let target = root.join("outside.bin");
        fs::write(&target, b"outside").unwrap();
        let link = dir.join(backup_name("dstorage.dll"));
        if let Err(e) = std::os::windows::fs::symlink_file(&target, &link) {
            let msg = format!("sweep link test cannot create a symbolic link here ({e}); it needs developer mode or the symlink privilege");
            match skip_decision(require_runtime(), &msg) {
                Ok(()) => {
                    eprintln!("SKIPPED {msg}");
                    let _ = fs::remove_dir_all(&root);
                    return;
                }
                Err(m) => panic!("{m}"),
            }
        }
        sweep_stale_install_files(&root);
        assert_eq!(fs::read(&target).unwrap(), b"outside", "the link's target must not be touched");
        assert!(fs::symlink_metadata(&link).is_ok(), "a link is skipped, not removed");
        assert!(fs::symlink_metadata(dir.join("dstorage.dll")).is_err(), "a link must not be restored over a missing final");
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn sweep_does_nothing_when_the_install_folder_is_a_link() {
        use crate::bench::pinned_dll::{require_runtime, skip_decision};
        let Some(root) = crate::bench::scratch_dir("ds-sweep-folder-link") else { return };
        let real = root.join("elsewhere");
        fs::create_dir_all(&real).unwrap();
        // backup_name() advances a process-wide counter on every call, so the name is taken once and reused.
        let backup = backup_name("dstorage.dll");
        fs::write(real.join(&backup), b"old-dll").unwrap();
        fs::create_dir_all(root.join("tools")).unwrap();
        if let Err(e) = std::os::windows::fs::symlink_dir(&real, directstorage_dir(&root)) {
            let msg = format!("sweep folder-link test cannot create a directory symbolic link here ({e}); it needs developer mode or the symlink privilege");
            match skip_decision(require_runtime(), &msg) {
                Ok(()) => {
                    eprintln!("SKIPPED {msg}");
                    let _ = fs::remove_dir_all(&root);
                    return;
                }
                Err(m) => panic!("{m}"),
            }
        }
        sweep_stale_install_files(&root);
        assert_eq!(names_in(&real), vec![backup], "nothing may be renamed or deleted through the link");
        assert!(fs::symlink_metadata(real.join("dstorage.dll")).is_err(), "nothing may be restored through the link");
        let _ = fs::remove_dir_all(&root);
    }
}
