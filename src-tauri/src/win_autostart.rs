//! Start MapIO at sign-in on Windows, through one per-user Task Scheduler task named `MapIO`. Off by default.
//! MapIO runs elevated, so a Run key would raise a UAC prompt at every sign-in. A logon task with RunLevel
//! HighestAvailable starts elevated without one. The task starts this program with `--display-mode`, the same
//! view-only display session the Linux entry starts.
//! Only the task named `MapIO` is read, created or deleted, and only one this toggle created (its description
//! carries the managed marker) is ever replaced or removed. Every change is checked by querying the task back.

#![allow(dead_code)]

use std::ffi::c_void;
use std::io::Write;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{LocalFree, HLOCAL};
use windows::Win32::Security::Authorization::{ConvertSidToStringSidW, GetNamedSecurityInfoW, SE_FILE_OBJECT};
use windows::Win32::Security::{
    AclSizeInformation, GetAce, GetAclInformation, ACL, ACL_SIZE_INFORMATION, DACL_SECURITY_INFORMATION,
    OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
};

pub const TASK_NAME: &str = "MapIO";
/// Command-line flag that starts the display session (read by the Windows GUI, see lib.rs).
pub const DISPLAY_ARG: &str = "--display-mode";
const MARKER: &str = "MapIO-Managed=true";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const FILE_SHARE_READ: u32 = 0x0000_0001;
const LIMIT: Duration = Duration::from_secs(30);

/// Escapes the five XML special characters for element text.
pub fn xml_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

fn xml_unescape(text: &str) -> String {
    text.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

/// A program named mapio*.exe (any case): the only kind of action this toggle creates or removes.
pub fn is_mapio_exe(path: &str) -> bool {
    let file = path.rsplit(['\\', '/']).next().unwrap_or("").to_ascii_lowercase();
    file.starts_with("mapio") && file.ends_with(".exe")
}

fn is_sid(text: &str) -> bool {
    text.starts_with("S-1-") && text.len() > 4 && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// The task definition for `exe`, run for the user with `sid`. Run level is HighestAvailable (elevated, no UAC
/// prompt), the logon trigger and the principal name the same user, and the time limit and priority are the ones a
/// long benchmark needs (the Task Scheduler defaults stop a task after 72 hours and lower its priority).
pub fn task_xml(exe: &str, sid: &str) -> Result<String, String> {
    if exe.chars().any(|c| c.is_control()) {
        return Err("The program path contains a control character.".into());
    }
    if !is_sid(sid) {
        return Err("The signed-in user's SID is not valid.".into());
    }
    let dir = std::path::Path::new(exe).parent().map(|p| p.display().to_string()).unwrap_or_default();
    let sid = xml_escape(sid);
    let marker = MARKER;
    let command = xml_escape(exe);
    let arg = DISPLAY_ARG;
    let dir = xml_escape(&dir);
    Ok(format!(
        r##"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.4" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>{marker}. Starts MapIO at sign-in. Turn it off in MapIO Settings.</Description>
  </RegistrationInfo>
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>
      <UserId>{sid}</UserId>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>{sid}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>false</AllowHardTerminate>
    <StartWhenAvailable>false</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <IdleSettings>
      <StopOnIdleEnd>false</StopOnIdleEnd>
      <RestartOnIdle>false</RestartOnIdle>
    </IdleSettings>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <RunOnlyIfIdle>false</RunOnlyIfIdle>
    <WakeToRun>false</WakeToRun>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>4</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{command}</Command>
      <Arguments>{arg}</Arguments>
      <WorkingDirectory>{dir}</WorkingDirectory>
    </Exec>
  </Actions>
</Task>
"##
    ))
}

/// What the parts of a task definition say that this toggle relies on.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TaskInfo {
    pub command: String,
    pub arguments: String,
    pub run_level: String,
    pub enabled: bool,
    pub managed: bool,
}

/// Text between `<tag>` and its first `</tag>`, or "" when absent. Tags here carry no attributes.
fn section<'a>(xml: &'a str, tag: &str) -> &'a str {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    match xml.find(&open) {
        Some(i) => {
            let rest = &xml[i + open.len()..];
            rest.find(&close).map(|j| &rest[..j]).unwrap_or("")
        }
        None => "",
    }
}

fn text_of(xml: &str, tag: &str) -> String {
    xml_unescape(section(xml, tag).trim())
}

/// Reads a task definition as Task Scheduler writes it. The enabled flag is read from the Settings block only, because
/// the logon trigger has its own Enabled element.
pub fn parse_task_xml(xml: &str) -> TaskInfo {
    let exec = section(xml, "Exec");
    let settings = section(xml, "Settings");
    let description = text_of(xml, "Description");
    TaskInfo {
        command: text_of(exec, "Command"),
        arguments: text_of(exec, "Arguments"),
        run_level: text_of(xml, "RunLevel"),
        enabled: text_of(settings, "Enabled") != "false",
        managed: description.contains(MARKER),
    }
}

/// Text from schtasks or whoami. `schtasks /XML` to a pipe writes 8-bit text that declares UTF-16, and other output
/// may be UTF-16LE, so both are accepted.
pub fn decode_output(bytes: &[u8]) -> String {
    let utf16 = |b: &[u8]| -> String {
        let units: Vec<u16> = b.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        String::from_utf16_lossy(&units)
    };
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return utf16(rest);
    }
    if bytes.len() >= 2 && bytes[0] != 0 && bytes[1] == 0 {
        return utf16(bytes);
    }
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    String::from_utf8_lossy(bytes).into_owned()
}

/// UTF-16LE with a byte-order mark, the encoding Task Scheduler exports (the declaration says UTF-16).
fn utf16le_bytes(text: &str) -> Vec<u8> {
    let mut out = vec![0xFF, 0xFE];
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

/// The SID in `whoami /user /fo csv /nh` output: `"DOMAIN\name","S-1-5-..."`. The SID is not localized.
pub fn parse_sid(text: &str) -> Option<String> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-')).rfind(|t| is_sid(t))
        .map(str::to_string)
}

fn schtasks(args: &[&str]) -> Option<std::process::Output> {
    let mut cmd = Command::new(crate::winapi::system_path("schtasks.exe"));
    cmd.args(args).stdin(Stdio::null()).creation_flags(CREATE_NO_WINDOW);
    crate::winapi::output_within(&mut cmd, LIMIT)
}

fn current_sid() -> Result<String, String> {
    let mut cmd = Command::new(crate::winapi::system_path("whoami.exe"));
    cmd.args(["/user", "/fo", "csv", "/nh"]).stdin(Stdio::null()).creation_flags(CREATE_NO_WINDOW);
    let out = crate::winapi::output_within(&mut cmd, LIMIT).ok_or("whoami did not answer in time.")?;
    parse_sid(&decode_output(&out.stdout)).ok_or_else(|| "Cannot read the signed-in user's SID.".to_string())
}

/// The running program's full path, as the task will start it.
pub fn program_path() -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| format!("Cannot find the MapIO program: {e}"))?;
    exe.to_str().map(str::to_string).ok_or_else(|| "The MapIO program path is not valid UTF-8".to_string())
}

/// The MapIO task, or None when there is no task of that name. A query that fails for any other reason also reads as
/// no task, and set_enabled checks the managed marker before it changes anything.
fn query() -> Result<Option<TaskInfo>, String> {
    let out = schtasks(&["/Query", "/TN", TASK_NAME, "/XML"]).ok_or("Task Scheduler did not answer in time.")?;
    if !out.status.success() {
        return Ok(None);
    }
    let xml = decode_output(&out.stdout);
    if !xml.contains("<Task") {
        return Err("Task Scheduler returned no task definition.".into());
    }
    Ok(Some(parse_task_xml(&xml)))
}

fn same_path(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// On when the MapIO task exists, is enabled, and starts this program.
pub fn is_enabled() -> Result<bool, String> {
    let exe = program_path()?;
    Ok(match query()? {
        Some(task) => task.enabled && same_path(&task.command, &exe),
        None => false,
    })
}

fn delete_task() -> Result<(), String> {
    let out = schtasks(&["/Delete", "/TN", TASK_NAME, "/F"]).ok_or("Task Scheduler did not answer in time.")?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("Task Scheduler could not remove the {TASK_NAME} task (exit code {}).", out.status.code().unwrap_or(-1)))
    }
}

/// The folder for the temporary task file: the app's own data folder under LOCALAPPDATA, never the shared temp folder.
fn task_file_dir() -> Result<PathBuf, String> {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).ok_or("LOCALAPPDATA is unavailable")?;
    Ok(base.join(crate::APP_ID).join("autostart"))
}

/// Writes the definition and registers it. The file is held open, without write sharing, while schtasks reads it, so
/// no other process can swap it in between.
fn create_task(xml: &str) -> Result<(), String> {
    let dir = task_file_dir()?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("Cannot create {}: {e}", dir.display()))?;
    let path = dir.join("mapio-task.xml");
    let _ = std::fs::remove_file(&path);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .share_mode(FILE_SHARE_READ)
        .open(&path)
        .map_err(|e| format!("Cannot write {}: {e}", path.display()))?;
    file.write_all(&utf16le_bytes(xml)).and_then(|_| file.flush()).map_err(|e| format!("Cannot write {}: {e}", path.display()))?;
    let path_text = path.to_str().ok_or("The task file path is not valid UTF-8")?;
    let out = schtasks(&["/Create", "/TN", TASK_NAME, "/XML", path_text]);
    drop(file);
    let _ = std::fs::remove_file(&path);
    match out {
        Some(o) if o.status.success() => Ok(()),
        Some(o) => Err(format!("Task Scheduler refused the task (exit code {}).", o.status.code().unwrap_or(-1))),
        None => Err("Task Scheduler did not answer in time.".into()),
    }
}

/// Creates or removes the MapIO task. A task named MapIO that this toggle did not create is left as it is.
pub fn set_enabled(exe: &str, enabled: bool) -> Result<(), String> {
    if enabled {
        check_location(Path::new(exe))?;
    }
    let current = query()?;
    if let Some(task) = &current {
        if !task.managed {
            return Err(format!("A task named {TASK_NAME} was not created by MapIO; it is left as it is."));
        }
    }
    if !enabled {
        if let Some(task) = &current {
            if !is_mapio_exe(&task.command) {
                return Err(format!("The {TASK_NAME} task starts another program; it is left as it is."));
            }
            delete_task()?;
        }
        return Ok(());
    }
    let xml = task_xml(exe, &current_sid()?)?;
    if current.is_some() {
        delete_task()?;
    }
    create_task(&xml)?;
    match query()? {
        Some(task) if task.managed && task.enabled && same_path(&task.command, exe) && task.run_level == "HighestAvailable" => Ok(()),
        _ => {
            let _ = delete_task();
            Err("The task that Task Scheduler stored does not match what MapIO wrote, so it was removed.".into())
        }
    }
}

// ---- Who can change the program. A task runs the program elevated at every sign-in, so a program that a
// non-administrator can replace, rename, or plant a DLL next to would run elevated for that user. The check reads the
// owner and access list of the program, of its folder, and of every folder above it up to the volume root.

const ACE_ALLOW: u8 = 0x0;
const ACE_ALLOW_OBJECT: u8 = 0x5;
const ACE_ALLOW_CALLBACK: u8 = 0x9;
const INHERIT_ONLY_ACE: u8 = 0x08;
const RIGHT_DELETE: u32 = 0x0001_0000;
const RIGHT_WRITE_DAC: u32 = 0x0004_0000;
const RIGHT_WRITE_OWNER: u32 = 0x0008_0000;
const RIGHT_FILE_WRITE_DATA: u32 = 0x0000_0002;
const RIGHT_FILE_APPEND_DATA: u32 = 0x0000_0004;
const RIGHT_FILE_DELETE_CHILD: u32 = 0x0000_0040;
const RIGHT_GENERIC_ALL: u32 = 0x1000_0000;
const RIGHT_GENERIC_WRITE: u32 = 0x4000_0000;
pub const NOT_ADMIN_ONLY: &str = "MapIO must be installed in a folder only administrators can change, such as Program Files, to start at sign-in.";

/// What an object is in the chain: the program itself, the folder it is in, or a folder above that.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    ExeFile,
    ExeFolder,
    Ancestor,
}

/// One access entry, as far as the check needs it. `sid` is only read for allow entries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AceView {
    pub kind: u8,
    pub flags: u8,
    pub mask: u32,
    pub sid: String,
}

/// The rights that let a non-administrator change an object in this role. A folder the program sits in also needs
/// FILE_ADD_FILE (write data) and FILE_ADD_SUBDIRECTORY (append) because a planted DLL there loads elevated. Folders
/// above it need only the rights that can rename or take over the folder: a Users "create folders" entry on C:\ is
/// normal Windows and does not let anyone replace the program.
pub fn danger_mask(role: Role) -> u32 {
    let file = RIGHT_FILE_WRITE_DATA | RIGHT_FILE_APPEND_DATA | RIGHT_DELETE | RIGHT_WRITE_DAC | RIGHT_WRITE_OWNER | RIGHT_GENERIC_WRITE | RIGHT_GENERIC_ALL;
    match role {
        Role::ExeFile => file,
        Role::ExeFolder => file | RIGHT_FILE_DELETE_CHILD,
        Role::Ancestor => RIGHT_DELETE | RIGHT_WRITE_DAC | RIGHT_WRITE_OWNER | RIGHT_FILE_DELETE_CHILD | RIGHT_GENERIC_ALL,
    }
}

/// Administrators, SYSTEM, TrustedInstaller, the domain and enterprise admin groups, and CREATOR OWNER. CREATOR OWNER
/// is trusted only in the sense that the owner is checked separately: an object whose owner is not trusted fails.
pub fn is_trusted(sid: &str) -> bool {
    matches!(sid, "S-1-5-18" | "S-1-5-32-544" | "S-1-3-0")
        || sid.starts_with("S-1-5-80-")
        || (sid.starts_with("S-1-5-21-") && (sid.ends_with("-512") || sid.ends_with("-519")))
}

/// The reason a non-administrator can change the object, or None. A NULL access list means anyone can change it. Deny
/// entries and inherit-only entries do not grant the object's own rights and are skipped. An owner who is not an
/// administrator can always set the access list, so the owner is checked first.
pub fn non_admin_change(role: Role, owner: &str, aces: Option<&[AceView]>) -> Option<String> {
    if !is_trusted(owner) {
        return Some(format!("its owner {owner} can change it"));
    }
    let Some(aces) = aces else {
        return Some("it has no access list, so anyone can change it".into());
    };
    let danger = danger_mask(role);
    for ace in aces {
        if ace.flags & INHERIT_ONLY_ACE != 0 {
            continue;
        }
        if !matches!(ace.kind, ACE_ALLOW | ACE_ALLOW_OBJECT | ACE_ALLOW_CALLBACK) {
            continue;
        }
        if is_trusted(&ace.sid) {
            continue;
        }
        if ace.mask & danger != 0 {
            return Some(format!("{} can change it", ace.sid));
        }
    }
    None
}

/// Byte offset of the SID in an access entry. Object entries carry one or two optional GUIDs before the SID.
pub fn sid_offset(kind: u8, object_flags: u32) -> usize {
    if kind != ACE_ALLOW_OBJECT {
        return 8;
    }
    12 + if object_flags & 1 != 0 { 16 } else { 0 } + if object_flags & 2 != 0 { 16 } else { 0 }
}

fn sid_text(sid: PSID) -> Result<String, String> {
    if sid.0.is_null() {
        return Err("a permission entry has no SID".into());
    }
    let mut out = PWSTR(std::ptr::null_mut());
    unsafe { ConvertSidToStringSidW(sid, &mut out) }.map_err(|e| format!("cannot read a SID: {e}"))?;
    let text = unsafe { out.to_string() }.unwrap_or_default();
    unsafe {
        let _ = LocalFree(HLOCAL(out.0 as *mut c_void));
    }
    Ok(text)
}

/// Owner and access list of `path` (the list is None when the object has a NULL list).
fn read_object(path: &Path) -> Result<(String, Option<Vec<AceView>>), String> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut owner = PSID(std::ptr::null_mut());
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut sd = PSECURITY_DESCRIPTOR(std::ptr::null_mut());
    let status = unsafe {
        GetNamedSecurityInfoW(
            PCWSTR(wide.as_ptr()),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            Some(&mut dacl),
            None,
            &mut sd,
        )
    };
    if status.0 != 0 {
        return Err(format!("cannot read the permissions of {} (error {})", path.display(), status.0));
    }
    let result = read_parts(owner, dacl);
    unsafe {
        let _ = LocalFree(HLOCAL(sd.0));
    }
    result
}

/// Copies the owner and entries out of the security descriptor before it is freed.
fn read_parts(owner: PSID, dacl: *mut ACL) -> Result<(String, Option<Vec<AceView>>), String> {
    let owner_sid = sid_text(owner)?;
    if dacl.is_null() {
        return Ok((owner_sid, None));
    }
    let mut info = ACL_SIZE_INFORMATION::default();
    unsafe {
        GetAclInformation(
            dacl,
            &mut info as *mut ACL_SIZE_INFORMATION as *mut c_void,
            std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
            AclSizeInformation,
        )
    }
    .map_err(|e| format!("cannot read an access list: {e}"))?;
    let mut aces = Vec::with_capacity(info.AceCount as usize);
    for i in 0..info.AceCount {
        let mut p: *mut c_void = std::ptr::null_mut();
        unsafe { GetAce(dacl as *const ACL, i, &mut p) }.map_err(|e| format!("cannot read an access entry: {e}"))?;
        let base = p as *const u8;
        let kind = unsafe { *base };
        let flags = unsafe { *base.add(1) };
        let mask = unsafe { std::ptr::read_unaligned(base.add(4) as *const u32) };
        let object_flags = if kind == ACE_ALLOW_OBJECT { unsafe { std::ptr::read_unaligned(base.add(8) as *const u32) } } else { 0 };
        // Only allow entries are turned into SID text; other entries are not read past their header.
        let sid = if matches!(kind, ACE_ALLOW | ACE_ALLOW_OBJECT | ACE_ALLOW_CALLBACK) {
            let sid_ptr = unsafe { base.add(sid_offset(kind, object_flags)) } as *mut c_void;
            sid_text(PSID(sid_ptr))?
        } else {
            String::new()
        };
        aces.push(AceView { kind, flags, mask, sid });
    }
    Ok((owner_sid, Some(aces)))
}

/// Checks the program file, the folder it is in, and every folder above it. Returns the refusal, or Ok when none of
/// them lets a non-administrator change the program.
pub fn check_location(exe: &Path) -> Result<(), String> {
    let mut chain: Vec<(PathBuf, Role)> = vec![(exe.to_path_buf(), Role::ExeFile)];
    let mut next = exe.parent();
    let mut first = true;
    while let Some(dir) = next {
        chain.push((dir.to_path_buf(), if first { Role::ExeFolder } else { Role::Ancestor }));
        first = false;
        next = dir.parent();
    }
    for (path, role) in chain {
        let (owner, aces) = read_object(&path)?;
        if let Some(reason) = non_admin_change(role, &owner, aces.as_deref()) {
            return Err(format!("{NOT_ADMIN_ONLY} ({}: {reason})", path.display()));
        }
    }
    Ok(())
}

/// The warning for the sign-in task when its program is in a folder non-administrators can change. None when the task
/// is off, is not a MapIO task, or its program is safe.
pub fn startup_warning() -> Option<String> {
    let task = match query() {
        Ok(Some(task)) if task.enabled && task.managed && is_mapio_exe(&task.command) => task,
        _ => return None,
    };
    check_location(Path::new(&task.command))
        .err()
        .map(|e| format!("Start at sign-in is on, but it is not safe to keep: {e} Turn it off, move MapIO, and turn it on again."))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SID: &str = "S-1-5-21-111-222-333-1001";
    const EXE: &str = r"C:\Apps & Tools\it's <x>\mapio.exe";

    #[test]
    fn task_xml_escapes_the_path_and_sets_the_run_level_and_user() {
        let xml = task_xml(EXE, SID).unwrap();
        assert!(xml.contains(r"<Command>C:\Apps &amp; Tools\it&apos;s &lt;x&gt;\mapio.exe</Command>"), "{xml}");
        assert!(!xml.contains(r"Apps & Tools"), "a raw ampersand breaks the XML");
        assert!(xml.contains("<RunLevel>HighestAvailable</RunLevel>"));
        assert!(!xml.contains("<RunLevel>Highest</RunLevel>"));
        assert_eq!(xml.matches(&format!("<UserId>{SID}</UserId>")).count(), 2, "trigger and principal name one user");
        assert!(xml.contains("<LogonType>InteractiveToken</LogonType>"), "no stored password");
        assert!(xml.contains("<LogonTrigger>"));
        assert!(xml.contains("<Arguments>--display-mode</Arguments>"));
        assert!(xml.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"));
        assert!(xml.contains("<Priority>4</Priority>"));
        assert!(xml.contains("<MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>"));
        assert!(xml.contains("<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>"));
        assert!(xml.contains("<StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>"));
        assert!(xml.contains(MARKER));
        assert!(xml.starts_with("<?xml version=\"1.0\" encoding=\"UTF-16\"?>"));
    }

    #[test]
    fn task_xml_refuses_control_characters_and_a_bad_sid() {
        assert!(task_xml("C:\\a\\mapio.exe\n<Exec>", SID).is_err());
        assert!(task_xml("C:\\a\\mapio.exe", "S-1-5-21-1 2").is_err());
        assert!(task_xml("C:\\a\\mapio.exe", "not-a-sid").is_err());
        assert!(task_xml("C:\\a\\mapio.exe", "S-1-5-21-1&2").is_err());
    }

    #[test]
    fn a_built_definition_parses_back_to_the_same_action() {
        let info = parse_task_xml(&task_xml(EXE, SID).unwrap());
        assert_eq!(info.command, EXE);
        assert_eq!(info.arguments, DISPLAY_ARG);
        assert_eq!(info.run_level, "HighestAvailable");
        assert!(info.enabled);
        assert!(info.managed);
    }

    #[test]
    fn an_exported_definition_with_the_task_disabled_reads_as_off() {
        let xml = r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.4" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>MapIO-Managed=true. Starts MapIO.</Description></RegistrationInfo>
  <Triggers><LogonTrigger><Enabled>true</Enabled><UserId>S-1-5-21-1-2-3-1001</UserId></LogonTrigger></Triggers>
  <Settings><Enabled>false</Enabled><Hidden>false</Hidden></Settings>
  <Actions Context="Author"><Exec><Command>C:\MapIO\mapio.exe</Command><Arguments>--display-mode</Arguments></Exec></Actions>
</Task>"#;
        let info = parse_task_xml(xml);
        assert!(!info.enabled, "the Settings Enabled flag decides, not the trigger's");
        assert_eq!(info.command, r"C:\MapIO\mapio.exe");
        assert!(info.managed);
    }

    #[test]
    fn a_task_without_the_marker_is_not_managed() {
        let xml = "<Task><RegistrationInfo><Description>Mine</Description></RegistrationInfo><Settings><Enabled>true</Enabled></Settings><Actions><Exec><Command>C:\\x\\mapio.exe</Command></Exec></Actions></Task>";
        let info = parse_task_xml(xml);
        assert!(!info.managed);
        assert!(info.enabled);
        assert_eq!(info.command, "C:\\x\\mapio.exe");
        assert_eq!(parse_task_xml("<Task></Task>"), TaskInfo { enabled: true, ..TaskInfo::default() });
    }

    #[test]
    fn decode_reads_utf16_with_a_bom_utf16_without_one_and_8_bit_text() {
        let text = "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\n<Task/>";
        assert_eq!(decode_output(&utf16le_bytes(text)), text);
        let no_bom: Vec<u8> = text.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        assert_eq!(decode_output(&no_bom), text);
        assert_eq!(decode_output(text.as_bytes()), text);
        assert_eq!(decode_output(&[&[0xEF, 0xBB, 0xBF][..], text.as_bytes()].concat()), text);
    }

    #[test]
    fn the_8_bit_query_output_of_schtasks_parses() {
        // Task Scheduler writes this shape to a pipe: ASCII bytes whose declaration says UTF-16.
        let xml = "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\n<Task version=\"1.4\"><RegistrationInfo><Description>MapIO-Managed=true</Description></RegistrationInfo><Settings><Enabled>true</Enabled></Settings><Actions Context=\"Author\"><Exec><Command>C:\\MapIO\\mapio.exe</Command></Exec></Actions></Task>";
        let info = parse_task_xml(&decode_output(xml.as_bytes()));
        assert_eq!(info.command, "C:\\MapIO\\mapio.exe");
        assert!(info.managed && info.enabled);
    }

    #[test]
    fn only_mapio_programs_are_removable() {
        assert!(is_mapio_exe(r"C:\Program Files\MapIO\mapio.exe"));
        assert!(is_mapio_exe(r"C:\x\MAPIO.EXE"));
        assert!(is_mapio_exe(r"C:\x\mapio-bench.exe"));
        assert!(!is_mapio_exe(r"C:\x\notmapio.exe"));
        assert!(!is_mapio_exe(r"C:\x\calc.exe"));
        assert!(!is_mapio_exe(r"C:\x\mapio.bat"));
        assert!(!is_mapio_exe(""));
    }

    #[test]
    fn the_sid_is_found_in_whoami_csv() {
        assert_eq!(parse_sid("\"DESKTOP-ABC\\TESTUSER\",\"S-1-5-21-111-222-333-1001\"\r\n").as_deref(), Some(SID));
        assert_eq!(parse_sid("no sid here"), None);
    }

    const ADMINS: &str = "S-1-5-32-544";
    const USERS: &str = "S-1-5-32-545";
    const AUTH_USERS: &str = "S-1-5-11";
    const CURRENT: &str = "S-1-5-21-111-222-333-1001";
    const READ_EXEC: u32 = 0x0012_00A9;
    const FULL: u32 = 0x001F_01FF;

    fn ace(kind: u8, flags: u8, mask: u32, sid: &str) -> AceView {
        AceView { kind, flags, mask, sid: sid.to_string() }
    }

    fn allow(mask: u32, sid: &str) -> AceView {
        ace(ACE_ALLOW, 0, mask, sid)
    }

    #[test]
    fn a_program_folder_that_only_administrators_write_passes_for_every_role() {
        let aces = [allow(FULL, ADMINS), allow(FULL, "S-1-5-18"), allow(READ_EXEC, USERS), allow(READ_EXEC, AUTH_USERS)];
        for role in [Role::ExeFile, Role::ExeFolder, Role::Ancestor] {
            assert_eq!(non_admin_change(role, ADMINS, Some(&aces)), None, "{role:?}");
        }
    }

    #[test]
    fn users_who_can_modify_the_program_refuse_it() {
        let aces = [allow(FULL, ADMINS), allow(0x0013_01BF, USERS)];
        assert_eq!(non_admin_change(Role::ExeFile, ADMINS, Some(&aces)).as_deref(), Some("S-1-5-32-545 can change it"));
    }

    #[test]
    fn each_write_right_on_the_program_refuses_it() {
        for mask in [RIGHT_FILE_WRITE_DATA, RIGHT_FILE_APPEND_DATA, RIGHT_DELETE, RIGHT_WRITE_DAC, RIGHT_WRITE_OWNER, RIGHT_GENERIC_WRITE, RIGHT_GENERIC_ALL] {
            let aces = [allow(mask, AUTH_USERS)];
            assert!(non_admin_change(Role::ExeFile, ADMINS, Some(&aces)).is_some(), "mask {mask:#x}");
        }
        let read_only = [allow(READ_EXEC, AUTH_USERS)];
        assert_eq!(non_admin_change(Role::ExeFile, ADMINS, Some(&read_only)), None);
    }

    #[test]
    fn a_planted_dll_in_the_program_folder_refuses_it() {
        let add_file = [allow(RIGHT_FILE_WRITE_DATA, USERS)];
        assert!(non_admin_change(Role::ExeFolder, ADMINS, Some(&add_file)).is_some());
        let delete_child = [allow(RIGHT_FILE_DELETE_CHILD, USERS)];
        assert!(non_admin_change(Role::ExeFolder, ADMINS, Some(&delete_child)).is_some());
        let read_only = [allow(READ_EXEC, USERS)];
        assert_eq!(non_admin_change(Role::ExeFolder, ADMINS, Some(&read_only)), None);
    }

    #[test]
    fn create_folders_on_the_volume_root_does_not_refuse_the_program() {
        // The usual C:\ entry: Users may add files and folders to C:\ itself, but cannot rename or replace it.
        let root = [allow(RIGHT_FILE_APPEND_DATA | RIGHT_FILE_WRITE_DATA, USERS), allow(FULL, ADMINS)];
        assert_eq!(non_admin_change(Role::Ancestor, ADMINS, Some(&root)), None);
        let rename_root = [allow(RIGHT_DELETE, USERS), allow(FULL, ADMINS)];
        assert!(non_admin_change(Role::Ancestor, ADMINS, Some(&rename_root)).is_some());
        let take_over = [allow(RIGHT_WRITE_DAC, USERS)];
        assert!(non_admin_change(Role::Ancestor, ADMINS, Some(&take_over)).is_some());
    }

    #[test]
    fn an_inherit_only_entry_does_not_count_for_the_object_itself() {
        let aces = [ace(ACE_ALLOW, INHERIT_ONLY_ACE, FULL, AUTH_USERS), allow(FULL, ADMINS)];
        assert_eq!(non_admin_change(Role::Ancestor, ADMINS, Some(&aces)), None);
    }

    #[test]
    fn a_deny_entry_is_not_a_grant() {
        let aces = [ace(1, 0, FULL, USERS), allow(FULL, ADMINS)];
        assert_eq!(non_admin_change(Role::ExeFile, ADMINS, Some(&aces)), None);
    }

    #[test]
    fn a_non_administrator_owner_refuses_even_with_read_only_entries() {
        let aces = [allow(READ_EXEC, USERS)];
        assert_eq!(non_admin_change(Role::ExeFile, CURRENT, Some(&aces)).as_deref(), Some("its owner S-1-5-21-111-222-333-1001 can change it"));
    }

    #[test]
    fn a_null_access_list_refuses() {
        assert!(non_admin_change(Role::ExeFile, ADMINS, None).is_some());
    }

    #[test]
    fn the_current_user_with_full_control_refuses_the_program_folder() {
        let aces = [allow(FULL, CURRENT), allow(FULL, ADMINS)];
        assert_eq!(non_admin_change(Role::ExeFolder, CURRENT, Some(&aces)).as_deref(), Some("its owner S-1-5-21-111-222-333-1001 can change it"));
        let folder_owned_by_admins = non_admin_change(Role::ExeFolder, ADMINS, Some(&aces));
        assert_eq!(folder_owned_by_admins.as_deref(), Some("S-1-5-21-111-222-333-1001 can change it"));
    }

    #[test]
    fn creator_owner_and_domain_admins_are_trusted_and_others_are_not() {
        assert!(is_trusted("S-1-3-0"));
        assert!(is_trusted("S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464"));
        assert!(is_trusted("S-1-5-21-111-222-333-512"));
        assert!(is_trusted("S-1-5-21-111-222-333-519"));
        assert!(!is_trusted(USERS));
        assert!(!is_trusted(AUTH_USERS));
        assert!(!is_trusted("S-1-1-0"));
        assert!(!is_trusted(CURRENT));
        assert!(!is_trusted("S-1-5-21-111-222-333-1013"));
        let aces = [allow(FULL, "S-1-5-21-111-222-333-512")];
        assert_eq!(non_admin_change(Role::ExeFile, ADMINS, Some(&aces)), None);
    }

    #[test]
    fn object_entries_put_the_sid_after_their_guids() {
        assert_eq!(sid_offset(ACE_ALLOW, 0), 8);
        assert_eq!(sid_offset(ACE_ALLOW_CALLBACK, 0), 8);
        assert_eq!(sid_offset(ACE_ALLOW_OBJECT, 0), 12);
        assert_eq!(sid_offset(ACE_ALLOW_OBJECT, 1), 28);
        assert_eq!(sid_offset(ACE_ALLOW_OBJECT, 2), 28);
        assert_eq!(sid_offset(ACE_ALLOW_OBJECT, 3), 44);
    }

    #[test]
    fn a_program_is_refused_from_the_app_data_folder() {
        // Live, read-only check of the permissions: a fresh folder under LOCALAPPDATA, where the current user is owner.
        let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).expect("LOCALAPPDATA is set");
        let dir = base.join(crate::APP_ID).join(format!("acl-probe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("mapio.exe");
        std::fs::write(&exe, b"").unwrap();
        let result = check_location(&exe);
        let refused_before_any_change = set_enabled(exe.to_str().unwrap(), true);
        let _ = std::fs::remove_dir_all(&dir);
        let err = result.expect_err("a folder the user owns must be refused");
        assert!(err.contains(NOT_ADMIN_ONLY), "{err}");
        assert!(refused_before_any_change.is_err());
    }

    #[test]
    fn a_program_in_system32_passes_the_live_check() {
        let notepad = crate::winapi::system_path(r"notepad.exe");
        assert_eq!(check_location(&notepad), Ok(()), "{}", notepad.display());
    }
}
