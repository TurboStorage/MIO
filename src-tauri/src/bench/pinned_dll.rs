//! Pinned DirectStorage loader (Windows only).
//!
//! A DirectStorage DLL pair (`dstorage.dll` and `dstoragecore.dll` in one folder) is loaded only through these steps:
//! 1. the folder chain is opened read-only with `FILE_SHARE_READ` only, no reparse point is followed, and each folder's
//!    final path must equal the typed path (a junction anywhere above the files makes it differ);
//! 2. each file is opened with `GENERIC_READ` and `FILE_SHARE_READ` only (the std default share mode 7 is not used), so
//!    no other program can write, rename or delete it while MapIO holds the handle;
//! 3. the file's final path must equal the held folder's final path plus its name; a reparse point (link) is refused;
//! 4. the size is checked against a cap before any byte is read; the bytes are read through the same handle and
//!    their SHA-256 must equal the pinned value;
//! 5. `LoadLibraryW` loads the core, then the DLL, from the held final paths; each module's `GetModuleFileNameW` must
//!    equal the held path, or the loads are released in reverse order and the load is refused.
//!
//! The handles stay open inside `LoadedDs` for the life of the process, so the loaded files cannot be swapped.
//! Nothing here falls back to another method: a refusal is an error and the caller reports it.

use crate::bench::tool_installer::{
    sha256_hex, DSTORAGECORE_DLL_SHA256, DSTORAGE_DLL_SHA256, DS_MAX_FILE_BYTES,
};
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{FreeLibrary, HANDLE, HMODULE};
use windows::Win32::Storage::FileSystem::{
    GetFinalPathNameByHandleW, GetLongPathNameW, GETFINALPATHNAMEBYHANDLE_FLAGS,
};
use windows::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW, LoadLibraryW};

/// FILE_ATTRIBUTE_REPARSE_POINT (winnt.h).
const ATTR_REPARSE_POINT: u32 = 0x400;
/// GENERIC_READ (winnt.h).
const GENERIC_READ: u32 = 0x8000_0000;
/// FILE_SHARE_READ alone (winnt.h). The std default is READ|WRITE|DELETE (7); that is never used here.
const FILE_SHARE_READ_ONLY: u32 = 0x0000_0001;
/// FILE_FLAG_BACKUP_SEMANTICS (winbase.h): needed to open a folder handle.
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
/// FILE_FLAG_OPEN_REPARSE_POINT (winbase.h): open the link itself, never its target.
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
/// ERROR_SHARING_VIOLATION (winerror.h).
const ERROR_SHARING_VIOLATION: i32 = 32;
/// File name of the DirectStorage core that sits beside `dstorage.dll`.
const CORE_NAME: &str = "dstoragecore.dll";

/// One pinned DirectStorage release: the SHA-256 of both DLLs as shipped in that package.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DsPin {
    label: &'static str,
    dll_sha256: &'static str,
    core_sha256: &'static str,
}

impl DsPin {
    pub fn label(&self) -> &'static str {
        self.label
    }
    pub fn dll_sha256(&self) -> &'static str {
        self.dll_sha256
    }
    pub fn core_sha256(&self) -> &'static str {
        self.core_sha256
    }
}

/// The pins MapIO accepts. The label is what `dstorage_dll_version` reports.
pub const DS_PINS: &[DsPin] = &[DsPin {
    label: "1.4.0 (pinned)",
    dll_sha256: DSTORAGE_DLL_SHA256,
    core_sha256: DSTORAGECORE_DLL_SHA256,
}];

/// One file held open with read-only sharing, its verified final path, and the hash of the bytes read through it.
#[derive(Debug)]
pub struct PinnedDll {
    #[allow(dead_code)] // held open for its share lock; the handle itself is never read
    file: File,
    final_path: PathBuf,
    sha256_hex: String,
    len: u64,
}

impl PinnedDll {
    pub fn final_path(&self) -> &Path {
        &self.final_path
    }
    pub fn sha256_hex(&self) -> &str {
        &self.sha256_hex
    }
    #[allow(clippy::len_without_is_empty)] // len is the byte count of the pinned file; is_empty has no caller
    pub fn len(&self) -> u64 {
        self.len
    }
}

/// The two folders above the files (`tools` and the folder holding the DLLs), held open with read-only sharing.
#[derive(Debug)]
pub struct PinnedDirs {
    _tools: File,
    _dir: File,
    dir_final_path: PathBuf,
}

/// Held guard for a verified pair. Dropping it releases the handles; `load_pinned_pair` keeps it for the process lifetime.
#[derive(Debug)]
pub struct PinnedPair {
    _dirs: PinnedDirs,
    dll: PinnedDll,
    core: PinnedDll,
    pin: &'static DsPin,
}

/// Both DLLs loaded from their held paths. `_pair` keeps the files locked while the modules are in use.
pub struct LoadedDs {
    dll: HMODULE,
    core: HMODULE,
    version: &'static str,
    _pair: PinnedPair,
}

impl LoadedDs {
    /// The final path the DLL was loaded from (the held file, without the `\\?\` prefix).
    pub fn dll_path(&self) -> &Path {
        &self._pair.dll.final_path
    }
    /// Module handle for `dstorage.dll`.
    pub fn dll_module(&self) -> HMODULE {
        self.dll
    }
    /// Module handle for `dstoragecore.dll`.
    pub fn core_module(&self) -> HMODULE {
        self.core
    }
    /// Pinned release label (e.g. `"1.4.0 (pinned)"`).
    pub fn version(&self) -> &'static str {
        self.version
    }
}

/// True when the attributes of a handle opened with FILE_FLAG_OPEN_REPARSE_POINT say the handle is a link (junction,
/// symlink or other reparse point). Pure, so the refusal rule is testable without a link on disk.
fn is_reparse(attrs: u32) -> bool {
    attrs & ATTR_REPARSE_POINT != 0
}

fn name_of(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.display().to_string())
}

fn wide(s: &str) -> Vec<u16> {
    std::ffi::OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// Drops a `\\?\` or `\\?\UNC\` prefix, turns `/` into `\`, and removes a trailing `\`, so typed and resolved paths compare.
fn plain(p: &str) -> String {
    let s = p.replace('/', "\\");
    let s = if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        s
    };
    s.trim_end_matches('\\').to_string()
}

fn same_path(a: &str, b: &str) -> bool {
    plain(a).eq_ignore_ascii_case(&plain(b))
}

fn hex_eq(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

fn open_error(name: &str, e: &std::io::Error) -> String {
    if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION) {
        format!("{name} is open for writing by another program (sharing violation 32); refusing to load.")
    } else {
        format!("{name} could not be opened read-only with FILE_SHARE_READ: {e}")
    }
}

/// The final path of an open handle, with its `\\?\` prefix (GetFinalPathNameByHandleW).
fn final_path_of(f: &File) -> Result<String, String> {
    let h = HANDLE(f.as_raw_handle());
    let mut buf = vec![0u16; 1024];
    // SAFETY: `h` is the raw handle of `f`, which the caller holds open for the whole call, and `buf` is a live
    // buffer whose length is passed by the slice. The function writes at most `buf.len()` UTF-16 units.
    let mut n = unsafe { GetFinalPathNameByHandleW(h, &mut buf, GETFINALPATHNAMEBYHANDLE_FLAGS(0)) } as usize;
    if n >= buf.len() {
        buf = vec![0u16; n + 1];
        // SAFETY: same invariant as above, with the buffer resized to the length the first call reported.
        n = unsafe { GetFinalPathNameByHandleW(h, &mut buf, GETFINALPATHNAMEBYHANDLE_FLAGS(0)) } as usize;
    }
    if n == 0 || n >= buf.len() {
        return Err(format!(
            "GetFinalPathNameByHandleW failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(String::from_utf16_lossy(&buf[..n]))
}

/// Opens a folder read-only, sharing read only, without following a link. A reparse point or a non-folder is refused.
fn open_folder(path: &Path) -> Result<File, String> {
    let name = name_of(path);
    let f = OpenOptions::new()
        .access_mode(GENERIC_READ)
        .share_mode(FILE_SHARE_READ_ONLY)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|e| open_error(&name, &e))?;
    let meta = f
        .metadata()
        .map_err(|e| format!("{name}: could not read its attributes: {e}"))?;
    if is_reparse(meta.file_attributes()) {
        return Err(format!(
            "{name} is a reparse point (link); refusing to load it."
        ));
    }
    if !meta.is_dir() {
        return Err(format!("{name} is not a folder; refusing to load it."));
    }
    Ok(f)
}

/// Expands any 8.3 short-path components in `path` via `GetLongPathNameW` without resolving junctions or symlinks,
/// so `C:\Users\TESTUS~1\...` compares equal to `GetFinalPathNameByHandleW` while links still fail.
fn long_path_of(path: &Path) -> String {
    let typed = path.to_string_lossy().into_owned();
    let w = wide(&typed);
    let mut buf = vec![0u16; 1024];
    // SAFETY: `w` is null-terminated and `buf` is a live writable buffer of `buf.len()` UTF-16 units.
    let mut n = unsafe { GetLongPathNameW(PCWSTR(w.as_ptr()), Some(&mut buf)) } as usize;
    if n >= buf.len() {
        buf = vec![0u16; n + 1];
        // SAFETY: resized to the required UTF-16 length reported by the first call.
        n = unsafe { GetLongPathNameW(PCWSTR(w.as_ptr()), Some(&mut buf)) } as usize;
    }
    if n == 0 || n >= buf.len() {
        typed
    } else {
        String::from_utf16_lossy(&buf[..n])
    }
}

impl PinnedDirs {
    /// Holds `tools` and `dir` (its direct child). Each final path must equal its long typed path, and `dir`'s final path
    /// must be `tools`' final path plus `dir`'s long name.
    fn open(tools: &Path, dir: &Path) -> Result<Self, String> {
        let tools_f = open_folder(tools)?;
        let dir_f = open_folder(dir)?;
        let tools_final = final_path_of(&tools_f)?;
        let dir_final = final_path_of(&dir_f)?;
        let tools_typed = long_path_of(tools);
        let dir_typed = long_path_of(dir);
        if !same_path(&tools_final, &tools_typed) {
            return Err(format!(
                "{} resolves to {}, not {}; a link is in the path.",
                name_of(tools),
                plain(&tools_final),
                plain(&tools_typed)
            ));
        }
        if !same_path(&dir_final, &dir_typed) {
            return Err(format!(
                "{} resolves to {}, not {}; a link is in the path.",
                name_of(dir),
                plain(&dir_final),
                plain(&dir_typed)
            ));
        }
        let dir_long_name = name_of(Path::new(&dir_typed));
        let expected = format!("{}\\{}", plain(&tools_final), dir_long_name);
        if !same_path(&dir_final, &expected) {
            return Err(format!(
                "{} resolves to {}, not {}; a link is in the path.",
                name_of(dir),
                plain(&dir_final),
                expected
            ));
        }
        Ok(Self {
            _tools: tools_f,
            _dir: dir_f,
            dir_final_path: PathBuf::from(plain(&dir_final)),
        })
    }
}

/// Opens one file read-only with FILE_SHARE_READ only, checks it, reads it through the same handle (size capped
/// before the read) and hashes the bytes. `dir_final` is the held folder's final path.
fn open_pinned_file(path: &Path, dir_final: &Path) -> Result<PinnedDll, String> {
    let name = name_of(path);
    let file = OpenOptions::new()
        .access_mode(GENERIC_READ)
        .share_mode(FILE_SHARE_READ_ONLY)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|e| open_error(&name, &e))?;
    let meta = file
        .metadata()
        .map_err(|e| format!("{name}: could not read its attributes: {e}"))?;
    if is_reparse(meta.file_attributes()) {
        return Err(format!(
            "{name} is a reparse point (link); refusing to load it."
        ));
    }
    if !meta.is_file() {
        return Err(format!(
            "{name} is not a regular file; refusing to load it."
        ));
    }
    let actual = plain(&final_path_of(&file)?);
    let expected = format!("{}\\{}", plain(&dir_final.to_string_lossy()), name);
    if !actual.eq_ignore_ascii_case(&expected) {
        return Err(format!(
            "{name} resolves to {actual}, not {expected}; a link is in the path."
        ));
    }
    let len = meta.len();
    if len > DS_MAX_FILE_BYTES {
        return Err(format!(
            "{name} is {len} bytes, above the {DS_MAX_FILE_BYTES}-byte cap; refusing to load it."
        ));
    }
    let mut bytes = Vec::with_capacity(len as usize);
    (&file)
        .take(DS_MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{name}: read failed: {e}"))?;
    if bytes.len() as u64 > DS_MAX_FILE_BYTES {
        return Err(format!("{name} grew past the {DS_MAX_FILE_BYTES}-byte cap while it was read; refusing to load it."));
    }
    if bytes.len() as u64 != len {
        return Err(format!(
            "{name} changed size while it was read; refusing to load it."
        ));
    }
    let hash = sha256_hex(&bytes);
    Ok(PinnedDll {
        file,
        final_path: PathBuf::from(actual),
        sha256_hex: hash,
        len,
    })
}

/// Picks the pin both hashes match. When none does, the message names the first file that differs from the first pin.
fn match_pins(
    dll: &PinnedDll,
    core: &PinnedDll,
    pins: &'static [DsPin],
) -> Result<&'static DsPin, String> {
    for pin in pins {
        if hex_eq(&dll.sha256_hex, pin.dll_sha256) && hex_eq(&core.sha256_hex, pin.core_sha256) {
            return Ok(pin);
        }
    }
    let Some(first) = pins.first() else {
        return Err("no pinned DirectStorage version is configured; refusing to load.".to_string());
    };
    if !hex_eq(&dll.sha256_hex, first.dll_sha256) {
        return Err(mismatch(&dll.final_path, first.dll_sha256, &dll.sha256_hex));
    }
    if !hex_eq(&core.sha256_hex, first.core_sha256) {
        return Err(mismatch(
            &core.final_path,
            first.core_sha256,
            &core.sha256_hex,
        ));
    }
    Err("the DLL and core do not match one pinned pair; refusing to load.".to_string())
}

fn mismatch(path: &Path, expected: &str, actual: &str) -> String {
    format!(
        "{} does not match the pinned SHA-256 (expected {expected}, actual {actual}). Reinstall the pinned copy.",
        name_of(path)
    )
}

/// Opens and verifies `dll` and the `dstoragecore.dll` beside it against `pins`, holding both files read-only.
/// `dll` must be an absolute path. Any failure is an `Err` that names the file and the reason; nothing is loaded.
pub fn open_pinned_pair(dll: &Path) -> Result<PinnedPair, String> {
    open_pinned_pair_with(dll, DS_PINS)
}

/// As `open_pinned_pair`, with the pins given by the caller (tests use fixture pins).
pub(crate) fn open_pinned_pair_with(
    dll: &Path,
    pins: &'static [DsPin],
) -> Result<PinnedPair, String> {
    let name = name_of(dll);
    if !dll.is_absolute() {
        return Err(format!(
            "{name} must be given as an absolute path; refusing to load it."
        ));
    }
    let dir = dll
        .parent()
        .ok_or_else(|| format!("{name} has no folder; refusing to load it."))?;
    let tools = dir
        .parent()
        .ok_or_else(|| format!("{name} has no folder above its folder; refusing to load it."))?;
    let dirs = PinnedDirs::open(tools, dir)?;
    let dll_file = open_pinned_file(dll, &dirs.dir_final_path)?;
    let core_file = open_pinned_file(&dir.join(CORE_NAME), &dirs.dir_final_path)?;
    let pin = match_pins(&dll_file, &core_file, pins)?;
    Ok(PinnedPair {
        _dirs: dirs,
        dll: dll_file,
        core: core_file,
        pin,
    })
}

/// Loads the held core and DLL by their final paths. Refused if another `dstoragecore.dll` is already in the process.
/// On any failure every module loaded so far is released (reverse order) and the error is returned.
pub fn load_pinned_pair(pair: PinnedPair) -> Result<LoadedDs, String> {
    let core_name = wide(CORE_NAME);
    // Ok means a module with this base name is already mapped; Err (NULL handle) means none is.
    // SAFETY: `core_name` is a NUL-terminated UTF-16 string that lives across the call; the call only reads it and
    // does not keep the pointer. The returned handle is not stored (a lookup, not a reference).
    let already_loaded = unsafe { GetModuleHandleW(PCWSTR(core_name.as_ptr())) }.is_ok();
    if already_loaded {
        return Err(
            "a different dstoragecore.dll is already loaded in this process; restart MapIO."
                .to_string(),
        );
    }
    let version = pair.pin.label;
    let core = load_verified(&pair.core.final_path, CORE_NAME)?;
    let dll_name = name_of(&pair.dll.final_path);
    let dll = match load_verified(&pair.dll.final_path, &dll_name) {
        Ok(m) => m,
        Err(e) => {
            // SAFETY: `core` was returned by LoadLibraryW in load_verified above and has not been freed yet; this
            // releases the one reference that call took, before the error is returned.
            let _ = unsafe { FreeLibrary(core) };
            return Err(e);
        }
    };
    Ok(LoadedDs {
        dll,
        core,
        version,
        _pair: pair,
    })
}

/// LoadLibraryW on a held final path, then GetModuleFileNameW must equal that path; otherwise the module is released.
fn load_verified(path: &Path, name: &str) -> Result<HMODULE, String> {
    let w = wide(&path.to_string_lossy());
    // SAFETY: `w` is a NUL-terminated UTF-16 path that lives across the call. LoadLibraryW only reads it. On success
    // the returned module carries one reference, which the caller releases on every failure path.
    let module = unsafe { LoadLibraryW(PCWSTR(w.as_ptr())) }
        .map_err(|e| format!("LoadLibraryW({name}) failed: {e}."))?;
    let actual = module_file_name(module);
    let expected = path.to_string_lossy().into_owned();
    if !same_path(&actual, &expected) {
        // SAFETY: `module` is the handle LoadLibraryW returned just above, released once here and not used after.
        let _ = unsafe { FreeLibrary(module) };
        return Err(format!(
            "loaded module path {actual} differs from the held file {expected}."
        ));
    }
    Ok(module)
}

fn module_file_name(m: HMODULE) -> String {
    let mut buf = vec![0u16; 32768];
    // SAFETY: `m` is a module handle returned by LoadLibraryW (or the caller's live module); the slice gives the
    // buffer length, and the function writes at most that many UTF-16 units.
    let n = unsafe { GetModuleFileNameW(m, &mut buf) } as usize;
    if n == 0 || n >= buf.len() {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..n])
}

/// Environment switch for runtime-dependent tests: when `MAPIO_REQUIRE_RUNTIME` is `1`, a skip is a failure.
#[cfg(test)]
pub(crate) fn require_runtime() -> bool {
    std::env::var("MAPIO_REQUIRE_RUNTIME")
        .map(|v| v.trim() == "1")
        .unwrap_or(false)
}

/// Decides what a skipped test does. `Ok(())` lets the test print its SKIPPED line and return; `Err` is the panic text
/// when the runtime is required. Pure, so the rule is testable without touching the process environment.
#[cfg(test)]
pub(crate) fn skip_decision(require: bool, msg: &str) -> Result<(), String> {
    if require {
        Err(format!("REQUIRED but skipped: {msg}"))
    } else {
        Ok(())
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use crate::bench::scratch_dir;
    use std::fs::{self, OpenOptions};
    use std::os::windows::fs::OpenOptionsExt;

    fn leak(s: String) -> &'static str {
        Box::leak(s.into_boxed_str())
    }

    fn os_err<T>(r: std::io::Result<T>) -> Option<i32> {
        r.err().and_then(|e| e.raw_os_error())
    }

    /// Writes fixture DLL stand-ins into `<scratch>/tools/directstorage` and returns the DLL path, the core path and
    /// the fixture pin (its hashes are computed from the bytes written, so no real DirectStorage file is needed).
    fn fixture(tag: &str, label: &'static str) -> Option<(PathBuf, PathBuf, &'static [DsPin])> {
        let base = scratch_dir(tag)?;
        let dir = base.join("tools").join("directstorage");
        fs::create_dir_all(&dir).ok()?;
        let dll = dir.join("dstorage.dll");
        let core = dir.join(CORE_NAME);
        let dll_bytes = b"fixture dstorage.dll bytes".to_vec();
        let core_bytes = b"fixture dstoragecore.dll bytes".to_vec();
        fs::write(&dll, &dll_bytes).ok()?;
        fs::write(&core, &core_bytes).ok()?;
        let pins: &'static [DsPin] = Box::leak(Box::new([DsPin {
            label,
            dll_sha256: leak(sha256_hex(&dll_bytes)),
            core_sha256: leak(sha256_hex(&core_bytes)),
        }]));
        Some((dll, core, pins))
    }

    #[test]
    fn t1_wrong_bytes_are_refused_and_the_message_names_file_and_expected_hash() {
        let Some((dll, _core, pins)) = fixture("pinned-t1", "fixture") else {
            return;
        };
        fs::write(&dll, b"tampered bytes").expect("T1: tamper the dll");
        let err = match open_pinned_pair_with(&dll, pins) {
            Ok(_) => panic!("T1: a DLL whose bytes differ from the pin was accepted"),
            Err(e) => e,
        };
        assert!(
            err.contains("dstorage.dll"),
            "T1: the message must name the file: {err}"
        );
        assert!(
            err.contains(pins[0].dll_sha256),
            "T1: the message must name the expected hash: {err}"
        );
    }

    #[test]
    fn t2_held_pair_blocks_write_open_write_delete_and_renames() {
        let Some((dll, _core, pins)) = fixture("pinned-t2", "fixture") else {
            return;
        };
        let pair = match open_pinned_pair_with(&dll, pins) {
            Ok(p) => p,
            Err(e) => panic!("T2: the pinned fixture pair must open: {e}"),
        };
        let dir = dll.parent().expect("T2: parent").to_path_buf();
        assert_eq!(
            os_err(OpenOptions::new().write(true).open(&dll)),
            Some(32),
            "T2: a write open of the held dstorage.dll must fail with sharing violation 32"
        );
        assert_eq!(
            os_err(fs::write(&dll, b"x")),
            Some(32),
            "T2: fs::write of the held dstorage.dll must fail with 32"
        );
        assert_eq!(
            os_err(fs::remove_file(&dll)),
            Some(32),
            "T2: remove_file of the held dstorage.dll must fail with 32"
        );
        assert_eq!(
            os_err(fs::rename(&dll, dir.join("moved.dll"))),
            Some(32),
            "T2: renaming the held dstorage.dll must fail with 32"
        );
        let moved_dir = dir
            .parent()
            .expect("T2: grandparent")
            .join("directstorage-moved");
        assert_eq!(
            os_err(fs::rename(&dir, &moved_dir)),
            Some(32),
            "T2: renaming the held directstorage folder must fail with 32"
        );
        drop(pair);
    }

    #[test]
    fn t3_dropping_the_pair_releases_the_files() {
        let Some((dll, _core, pins)) = fixture("pinned-t3", "fixture") else {
            return;
        };
        let pair =
            open_pinned_pair_with(&dll, pins).expect("T3: the pinned fixture pair must open");
        drop(pair);
        fs::write(&dll, b"rewritten after release")
            .expect("T3: a write must succeed once the pair is dropped");
    }

    #[test]
    fn t4_a_writer_already_open_makes_the_open_refuse() {
        let Some((dll, _core, pins)) = fixture("pinned-t4", "fixture") else {
            return;
        };
        let writer = OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(3)
            .open(&dll)
            .expect("T4: the pre-existing writer must open");
        let err = match open_pinned_pair_with(&dll, pins) {
            Ok(_) => panic!("T4: a DLL with a writer already open was accepted"),
            Err(e) => e,
        };
        assert!(
            err.contains("sharing violation 32"),
            "T4: the refusal must name the sharing violation: {err}"
        );
        drop(writer);
    }

    #[test]
    fn t5_a_symlink_leaf_is_refused() {
        let Some((dll, _core, pins)) = fixture("pinned-t5", "fixture") else {
            return;
        };
        let target = dll.with_file_name("real-target.dll");
        fs::write(&target, b"link target").expect("T5: write the link target");
        fs::remove_file(&dll).expect("T5: remove the real dll before linking");
        if let Err(e) = std::os::windows::fs::symlink_file(&target, &dll) {
            let msg = format!("T5 cannot create a symbolic link here ({e}); it needs developer mode or the symlink privilege");
            match skip_decision(require_runtime(), &msg) {
                Ok(()) => {
                    eprintln!("SKIPPED {msg}");
                    return;
                }
                Err(m) => panic!("{m}"),
            }
        }
        let err = match open_pinned_pair_with(&dll, pins) {
            Ok(_) => panic!("T5: a symlink leaf was accepted"),
            Err(e) => e,
        };
        assert!(
            err.contains("reparse point"),
            "T5: the refusal must say reparse point: {err}"
        );
    }

    /// Pins for fixture bytes written to disk (no real DirectStorage file is needed).
    fn fixture_pins(dll_bytes: &[u8], core_bytes: &[u8]) -> &'static [DsPin] {
        Box::leak(Box::new([DsPin {
            label: "fixture",
            dll_sha256: leak(sha256_hex(dll_bytes)),
            core_sha256: leak(sha256_hex(core_bytes)),
        }]))
    }

    /// The skip rule: a skip is allowed only when `MAPIO_REQUIRE_RUNTIME` is not set to 1, and the failure text carries
    /// the `REQUIRED but skipped:` prefix. Not ignored: it runs in every `cargo test`.
    #[test]
    fn skip_decision_fails_only_when_the_runtime_is_required() {
        assert_eq!(skip_decision(false, "T5 no symlink privilege"), Ok(()));
        assert_eq!(
            skip_decision(true, "T5 no symlink privilege"),
            Err("REQUIRED but skipped: T5 no symlink privilege".to_string())
        );
    }

    /// The refusal rule for folders and files: any reparse attribute refuses, whatever other bits are set.
    #[test]
    fn reparse_attribute_is_refused_whatever_the_other_bits() {
        assert!(is_reparse(0x410), "a folder with the reparse bit must be refused");
        assert!(is_reparse(0x400), "a bare reparse point must be refused");
        assert!(!is_reparse(0x10), "a plain folder is not refused");
        assert!(!is_reparse(0x20), "an archive-bit file is not refused");
    }

    /// T13: `tools/directstorage` is a directory symlink to a real folder holding a valid pair. The pair must be refused
    /// because the `directstorage` folder itself is a reparse point (opened with FILE_FLAG_OPEN_REPARSE_POINT).
    #[test]
    fn t13_a_linked_directstorage_folder_is_refused() {
        let Some(base) = scratch_dir("pinned-t13") else {
            return;
        };
        let real = base.join("real-ds");
        fs::create_dir_all(&real).expect("T13: create the real folder");
        fs::create_dir_all(base.join("tools")).expect("T13: create tools");
        let dll_bytes = b"fixture dstorage.dll bytes".to_vec();
        let core_bytes = b"fixture dstoragecore.dll bytes".to_vec();
        fs::write(real.join("dstorage.dll"), &dll_bytes).expect("T13: write the dll");
        fs::write(real.join(CORE_NAME), &core_bytes).expect("T13: write the core");
        let pins = fixture_pins(&dll_bytes, &core_bytes);
        let link = base.join("tools").join("directstorage");
        if let Err(e) = std::os::windows::fs::symlink_dir(&real, &link) {
            let msg = format!("T13 cannot create a directory symbolic link here ({e}); it needs developer mode or the symlink privilege");
            match skip_decision(require_runtime(), &msg) {
                Ok(()) => {
                    eprintln!("SKIPPED {msg}");
                    return;
                }
                Err(m) => panic!("{m}"),
            }
        }
        let err = match open_pinned_pair_with(&link.join("dstorage.dll"), pins) {
            Ok(_) => panic!("T13: a linked directstorage folder was accepted"),
            Err(e) => e,
        };
        assert!(
            err.contains("directstorage") && err.contains("reparse point"),
            "T13: the refusal must name the directstorage folder as a reparse point: {err}"
        );
    }

    /// T14: `tools` itself is a directory symlink to a real `tools` folder. The pair must be refused at the `tools` level.
    #[test]
    fn t14_a_linked_tools_folder_is_refused() {
        let Some(base) = scratch_dir("pinned-t14") else {
            return;
        };
        let real_tools = base.join("real-tools");
        let real_ds = real_tools.join("directstorage");
        fs::create_dir_all(&real_ds).expect("T14: create the real folders");
        let dll_bytes = b"fixture dstorage.dll bytes".to_vec();
        let core_bytes = b"fixture dstoragecore.dll bytes".to_vec();
        fs::write(real_ds.join("dstorage.dll"), &dll_bytes).expect("T14: write the dll");
        fs::write(real_ds.join(CORE_NAME), &core_bytes).expect("T14: write the core");
        let pins = fixture_pins(&dll_bytes, &core_bytes);
        let link = base.join("tools");
        if let Err(e) = std::os::windows::fs::symlink_dir(&real_tools, &link) {
            let msg = format!("T14 cannot create a directory symbolic link here ({e}); it needs developer mode or the symlink privilege");
            match skip_decision(require_runtime(), &msg) {
                Ok(()) => {
                    eprintln!("SKIPPED {msg}");
                    return;
                }
                Err(m) => panic!("{m}"),
            }
        }
        let err = match open_pinned_pair_with(&link.join("directstorage").join("dstorage.dll"), pins) {
            Ok(_) => panic!("T14: a linked tools folder was accepted"),
            Err(e) => e,
        };
        assert!(
            err.contains("tools") && err.contains("reparse point"),
            "T14: the refusal must name the tools folder as a reparse point: {err}"
        );
    }

    #[test]
    fn t10_version_label_comes_from_the_matched_pin() {
        assert_eq!(
            DS_PINS[0].label, "1.4.0 (pinned)",
            "T10: the shipped pin label"
        );
        assert_eq!(
            DS_PINS[0].dll_sha256, DSTORAGE_DLL_SHA256,
            "T10: the shipped DLL pin"
        );
        assert_eq!(
            DS_PINS[0].core_sha256, DSTORAGECORE_DLL_SHA256,
            "T10: the shipped core pin"
        );
        let Some((dll, _core, pins)) = fixture("pinned-t10", "1.4.0 (pinned)") else {
            return;
        };
        let pair =
            open_pinned_pair_with(&dll, pins).expect("T10: the pinned fixture pair must open");
        assert_eq!(
            pair.pin.label, "1.4.0 (pinned)",
            "T10: the version label must come from the pin that matched"
        );
    }

    /// T7 and T12 in one test: a second `load_pinned_pair` in the same process would be refused by design, so the
    /// guard check (T12: after a successful image load the files stay locked) runs in the same process as the load.
    /// Uses two system DLL copies (version.dll as the DLL, winmm.dll as the core). The LoadLibraryW result with our
    /// handles held is unconfirmed by design; a failure here is reported as such.
    #[test]
    fn t7_t12_load_with_the_handles_held_then_the_guard_still_blocks_writes() {
        let Some(base) = scratch_dir("pinned-t7") else {
            return;
        };
        let dir = base.join("tools").join("directstorage");
        fs::create_dir_all(&dir).expect("T7: create the folder");
        let sysroot = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let dll = dir.join("dstorage.dll");
        let core = dir.join(CORE_NAME);
        fs::copy(sysroot.join("System32").join("version.dll"), &dll)
            .expect("T7: copy version.dll as the dll");
        fs::copy(sysroot.join("System32").join("winmm.dll"), &core)
            .expect("T7: copy winmm.dll as the core");
        let dll_hash = sha256_hex(&fs::read(&dll).expect("T7: read the dll copy"));
        let core_hash = sha256_hex(&fs::read(&core).expect("T7: read the core copy"));
        let pins: &'static [DsPin] = Box::leak(Box::new([DsPin {
            label: "fixture",
            dll_sha256: leak(dll_hash),
            core_sha256: leak(core_hash),
        }]));
        let pair = open_pinned_pair_with(&dll, pins)
            .expect("T7: the system DLL copies must open as a pinned pair");
        let loaded = match load_pinned_pair(pair) {
            Ok(l) => l,
            Err(e) => panic!("T7 (unconfirmed by design, report it): LoadLibraryW with the handles held failed: {e}"),
        };
        assert_eq!(
            loaded.version, "fixture",
            "T7: the version label must be the pin label"
        );
        assert_eq!(
            os_err(OpenOptions::new().write(true).open(&dll)),
            Some(32),
            "T12: after a successful image load the write guard must still hold (write open of the loaded dll)"
        );
        assert_eq!(
            os_err(fs::write(&dll, b"x")),
            Some(32),
            "T12: after a successful image load the write guard must still hold (fs::write of the loaded dll)"
        );
        assert!(
            fs::remove_file(&core).is_err(),
            "T12: after a successful image load the loaded core must not be removable"
        );
    }

    #[test]
    fn short_8_3_path_is_expanded_before_link_check() {
        let Some(base) = crate::bench::scratch_dir("pinned-dll-short-path") else { return; };
        let tools = base.join("long tools folder");
        let dir = tools.join("directstorage");
        fs::create_dir_all(&dir).expect("create test folder");
        // On NTFS volumes with 8.3 short names enabled, GetShortPathNameW produces a `~1` path.
        #[link(name = "kernel32")]
        extern "system" {
            fn GetShortPathNameW(short: *const u16, long: *mut u16, cch: u32) -> u32;
        }
        let w = wide(&dir.to_string_lossy());
        let mut short_buf = vec![0u16; 1024];
        let n = unsafe { GetShortPathNameW(w.as_ptr(), short_buf.as_mut_ptr(), short_buf.len() as u32) } as usize;
        assert!(n > 0 && n < short_buf.len(), "GetShortPathNameW failed");
        let short_dir = PathBuf::from(String::from_utf16_lossy(&short_buf[..n]));
        let short_tools = short_dir.parent().unwrap();
        let opened = PinnedDirs::open(short_tools, &short_dir);
        assert!(opened.is_ok(), "8.3 short path should not be misdiagnosed as a link: {:?}", opened.err());
        let _ = fs::remove_dir_all(&base);
    }
}
