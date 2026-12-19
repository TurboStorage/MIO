//! Folders only Administrators and SYSTEM can write: created with a protected admin-only DACL, or accepted only when
//! they already are one (a same-user process could have pre-created a look-alike). Used for the PawnIO installer
//! staging folder and the offline markers, both of which an elevated MapIO acts on.

use std::ffi::c_void;
use windows::Win32::Foundation::HANDLE;

/// Whether this process runs with an elevated (Administrator) token.
pub(crate) fn is_elevated() -> bool {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    let mut tok = HANDLE::default();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok) }.is_err() {
        return false;
    }
    let mut e = TOKEN_ELEVATION::default();
    let mut n = 0u32;
    let ok = unsafe { GetTokenInformation(tok, TokenElevation, Some(&mut e as *mut _ as *mut c_void), std::mem::size_of::<TOKEN_ELEVATION>() as u32, &mut n) }.is_ok();
    unsafe { let _ = CloseHandle(tok); }
    ok && e.TokenIsElevated != 0
}

/// Validates that a directory's DACL is protected (no inherited world-writable ACEs) and
/// contains only Administrators and SYSTEM SIDs.
pub(crate) fn is_protected_admin_acl(
    dacl_protected: bool,
    ace_sids: &[Vec<u8>],
    admin_sid: &[u8],
    system_sid: &[u8],
) -> Result<(), String> {
    if !dacl_protected {
        return Err("Directory DACL is not protected; inherited ACEs could allow tampering.".into());
    }
    if ace_sids.is_empty() {
        return Err("Directory has an empty or null DACL.".into());
    }
    for sid in ace_sids {
        if sid.as_slice() != admin_sid && sid.as_slice() != system_sid {
            return Err("Directory DACL grants access to a non-admin principal.".into());
        }
    }
    Ok(())
}

pub(crate) fn admin_and_system_sids() -> Result<(Vec<u8>, Vec<u8>), String> {
    use windows::Win32::Security::{CreateWellKnownSid, GetLengthSid, WinBuiltinAdministratorsSid, WinLocalSystemSid, PSID, SECURITY_MAX_SID_SIZE};
    let mut out = Vec::with_capacity(2);
    for kind in [WinBuiltinAdministratorsSid, WinLocalSystemSid] {
        let mut buf = [0u8; SECURITY_MAX_SID_SIZE as usize];
        let mut n = SECURITY_MAX_SID_SIZE;
        unsafe { CreateWellKnownSid(kind, PSID::default(), PSID(buf.as_mut_ptr() as *mut _), &mut n) }
            .map_err(|e| format!("CreateWellKnownSid failed: {e}"))?;
        let len = unsafe { GetLengthSid(PSID(buf.as_ptr() as *mut _)) } as usize;
        out.push(buf[..len].to_vec());
    }
    let system = out.pop().unwrap();
    let admin = out.pop().unwrap();
    Ok((admin, system))
}

pub(crate) fn verify_admin_only_dir_acl(dir: &std::path::Path) -> Result<(), String> {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::BOOL;
    use windows::Win32::Security::{
        AclSizeInformation, GetAce, GetAclInformation, GetFileSecurityW, GetLengthSid,
        GetSecurityDescriptorControl, GetSecurityDescriptorDacl, ACL, ACL_SIZE_INFORMATION,
        DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SE_DACL_PROTECTED,
    };
    let (admin_sid, system_sid) = admin_and_system_sids()?;
    let name = HSTRING::from(dir.as_os_str());
    let mut need = 0u32;
    let _ = unsafe { GetFileSecurityW(&name, DACL_SECURITY_INFORMATION.0, PSECURITY_DESCRIPTOR::default(), 0, &mut need) };
    if need == 0 || need > 65536 {
        return Err("Could not read directory security descriptor.".into());
    }
    let mut buf = vec![0u64; (need as usize).div_ceil(8).max(8)];
    let psd = PSECURITY_DESCRIPTOR(buf.as_mut_ptr() as *mut _);
    if !unsafe { GetFileSecurityW(&name, DACL_SECURITY_INFORMATION.0, psd, (buf.len() * 8) as u32, &mut need) }.as_bool() {
        return Err("GetFileSecurityW failed on the directory.".into());
    }
    let (mut ctl, mut rev) = (0u16, 0u32);
    unsafe { GetSecurityDescriptorControl(psd, &mut ctl, &mut rev) }
        .map_err(|e| format!("GetSecurityDescriptorControl failed: {e}"))?;
    let dacl_protected = (ctl & SE_DACL_PROTECTED.0) != 0;
    let (mut present, mut defaulted) = (BOOL(0), BOOL(0));
    let mut pacl: *mut ACL = std::ptr::null_mut();
    unsafe { GetSecurityDescriptorDacl(psd, &mut present, &mut pacl, &mut defaulted) }
        .map_err(|e| format!("GetSecurityDescriptorDacl failed: {e}"))?;
    if !present.as_bool() || pacl.is_null() {
        return is_protected_admin_acl(dacl_protected, &[], &admin_sid, &system_sid);
    }
    let mut info = ACL_SIZE_INFORMATION::default();
    unsafe { GetAclInformation(pacl, &mut info as *mut _ as *mut _, std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32, AclSizeInformation) }
        .map_err(|e| format!("GetAclInformation failed: {e}"))?;
    let mut sids = Vec::with_capacity(info.AceCount as usize);
    for i in 0..info.AceCount {
        let mut ace: *mut c_void = std::ptr::null_mut();
        unsafe { GetAce(pacl, i, &mut ace) }.map_err(|e| format!("GetAce failed: {e}"))?;
        let sid = unsafe {
            let p = (ace as *const u8).add(8);
            let n = GetLengthSid(PSID(p as *mut _)) as usize;
            std::slice::from_raw_parts(p, n).to_vec()
        };
        sids.push(sid);
    }
    is_protected_admin_acl(dacl_protected, &sids, &admin_sid, &system_sid)
}

pub(crate) fn create_admin_only_dir(dir: &std::path::Path) -> Result<(), String> {
    use windows::core::HSTRING;
    use windows::Win32::Security::{
        AddAccessAllowedAceEx, GetLengthSid, InitializeAcl, InitializeSecurityDescriptor,
        SetSecurityDescriptorControl, SetSecurityDescriptorDacl, ACCESS_ALLOWED_ACE, ACL, ACL_REVISION,
        CONTAINER_INHERIT_ACE, OBJECT_INHERIT_ACE, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES,
        SECURITY_DESCRIPTOR, SE_DACL_PROTECTED,
    };
    use windows::Win32::Storage::FileSystem::{CreateDirectoryW, FILE_ALL_ACCESS};

    let (admin_sid, system_sid) = admin_and_system_sids()?;
    let sids = [PSID(admin_sid.as_ptr() as *mut _), PSID(system_sid.as_ptr() as *mut _)];
    let acl_len = std::mem::size_of::<ACL>()
        + sids.iter().map(|s| std::mem::size_of::<ACCESS_ALLOWED_ACE>() - 4 + unsafe { GetLengthSid(*s) } as usize).sum::<usize>();
    let mut acl = vec![0u64; acl_len.div_ceil(8)];
    let pacl = acl.as_mut_ptr() as *mut ACL;
    unsafe { InitializeAcl(pacl, acl_len as u32, ACL_REVISION) }
        .map_err(|e| format!("InitializeAcl failed: {e}"))?;
    for s in sids {
        unsafe { AddAccessAllowedAceEx(pacl, ACL_REVISION, OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE, FILE_ALL_ACCESS.0, s) }
            .map_err(|e| format!("AddAccessAllowedAceEx failed: {e}"))?;
    }
    let mut sd = SECURITY_DESCRIPTOR::default();
    let psd = PSECURITY_DESCRIPTOR(&mut sd as *mut SECURITY_DESCRIPTOR as *mut _);
    unsafe {
        InitializeSecurityDescriptor(psd, 1).map_err(|e| format!("InitializeSecurityDescriptor failed: {e}"))?;
        SetSecurityDescriptorDacl(psd, true, Some(pacl), false).map_err(|e| format!("SetSecurityDescriptorDacl failed: {e}"))?;
        SetSecurityDescriptorControl(psd, SE_DACL_PROTECTED, SE_DACL_PROTECTED).map_err(|e| format!("SetSecurityDescriptorControl failed: {e}"))?;
    }
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: psd.0,
        bInheritHandle: false.into(),
    };
    unsafe { CreateDirectoryW(&HSTRING::from(dir.as_os_str()), Some(&sa)) }
        .map_err(|e| format!("Could not create directory {}: {e}", dir.display()))?;
    verify_admin_only_dir_acl(dir)
}

/// The real ProgramData folder from the shell (`FOLDERID_ProgramData`), not the `%ProgramData%` variable, which any
/// process that starts MapIO can set to a folder it controls.
pub(crate) fn known_program_data() -> Result<std::ffi::OsString, String> {
    use std::os::windows::ffi::OsStringExt;
    use windows::core::GUID;
    #[link(name = "shell32", kind = "raw-dylib")]
    extern "system" {
        fn SHGetKnownFolderPath(rfid: *const GUID, flags: u32, token: HANDLE, out: *mut *mut u16) -> i32;
    }
    #[link(name = "ole32", kind = "raw-dylib")]
    extern "system" {
        fn CoTaskMemFree(p: *mut c_void);
    }
    const FOLDERID_PROGRAMDATA: GUID = GUID::from_u128(0x62AB5D82_FDC1_4DC3_A9DD_070D1D495D97);
    let mut p: *mut u16 = std::ptr::null_mut();
    let hr = unsafe { SHGetKnownFolderPath(&FOLDERID_PROGRAMDATA, 0, HANDLE::default(), &mut p) };
    if hr < 0 || p.is_null() {
        if !p.is_null() {
            unsafe { CoTaskMemFree(p as *mut c_void) };
        }
        return Err(format!("Could not locate ProgramData (HRESULT {hr:#x})."));
    }
    let mut len = 0usize;
    while len < 32768 && unsafe { *p.add(len) } != 0 {
        len += 1;
    }
    let s = std::ffi::OsString::from_wide(unsafe { std::slice::from_raw_parts(p, len) });
    unsafe { CoTaskMemFree(p as *mut c_void) };
    Ok(s)
}

/// The ProgramData root must be a real directory owned by Administrators/SYSTEM before anything is placed under it.
pub(crate) fn verify_program_data_root(root: &std::path::Path) -> Result<(), String> {
    if is_reparse(root) || !root.is_dir() {
        return Err(format!("{} is a reparse point or not a directory.", root.display()));
    }
    verify_owner_admin_or_system(root)
}

/// The directory owner must be Administrators or SYSTEM: an owner can always rewrite the DACL (WRITE_DAC), so a
/// user-owned directory with an admin-only DACL is still swappable.
pub(crate) fn verify_owner_admin_or_system(dir: &std::path::Path) -> Result<(), String> {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::BOOL;
    use windows::Win32::Security::{EqualSid, GetFileSecurityW, GetSecurityDescriptorOwner, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID};
    let (admin_sid, system_sid) = admin_and_system_sids()?;
    let name = HSTRING::from(dir.as_os_str());
    let mut need = 0u32;
    let _ = unsafe { GetFileSecurityW(&name, OWNER_SECURITY_INFORMATION.0, PSECURITY_DESCRIPTOR::default(), 0, &mut need) };
    if need == 0 || need > 65536 {
        return Err("Could not read directory owner.".into());
    }
    let mut buf = vec![0u64; (need as usize).div_ceil(8).max(8)];
    let psd = PSECURITY_DESCRIPTOR(buf.as_mut_ptr() as *mut _);
    if !unsafe { GetFileSecurityW(&name, OWNER_SECURITY_INFORMATION.0, psd, (buf.len() * 8) as u32, &mut need) }.as_bool() {
        return Err("GetFileSecurityW(owner) failed.".into());
    }
    let mut owner = PSID::default();
    let mut defaulted = BOOL(0);
    unsafe { GetSecurityDescriptorOwner(psd, &mut owner, &mut defaulted) }.map_err(|e| format!("GetSecurityDescriptorOwner failed: {e}"))?;
    if owner.0.is_null() {
        return Err("Directory has no owner.".into());
    }
    let is = |sid: &[u8]| unsafe { EqualSid(owner, PSID(sid.as_ptr() as *mut _)) }.is_ok();
    if is(&admin_sid) || is(&system_sid) {
        Ok(())
    } else {
        Err(format!("{} is not owned by Administrators/SYSTEM; refusing to use it.", dir.display()))
    }
}

/// Creates `dir` admin-only, or, when it already exists, accepts it only if it is a non-reparse directory with a
/// protected admin-only DACL owned by Administrators/SYSTEM (an attacker could have pre-created it).
pub(crate) fn ensure_admin_only_dir(dir: &std::path::Path) -> Result<(), String> {
    if std::fs::symlink_metadata(dir).is_ok() {
        if is_reparse(dir) || !dir.is_dir() {
            return Err(format!("{} is a reparse point or not a directory.", dir.display()));
        }
        verify_admin_only_dir_acl(dir)?;
        return verify_owner_admin_or_system(dir);
    }
    create_admin_only_dir(dir)?;
    verify_owner_admin_or_system(dir)
}

pub(crate) fn is_reparse(path: &std::path::Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    std::fs::symlink_metadata(path)
        .map(|m| (m.file_attributes() & 0x0400) != 0 || m.file_type().is_symlink())
        .unwrap_or(true)
}
