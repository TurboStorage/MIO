//! Launch an owned server under the desktop shell's unelevated token.
use std::{os::windows::{ffi::OsStrExt, io::{AsRawHandle, FromRawHandle, OwnedHandle}}, ptr};
use windows::{core::{PCWSTR, PWSTR}, Win32::{Foundation::{BOOL, HANDLE, HANDLE_FLAGS, CloseHandle, SetHandleInformation, HANDLE_FLAG_INHERIT, WAIT_TIMEOUT}, Security::{DuplicateTokenEx, EqualSid, GetTokenInformation, SecurityImpersonation, TokenElevation, TokenPrimary, TokenUser, TOKEN_ACCESS_MASK, TOKEN_ADJUST_DEFAULT, TOKEN_ADJUST_SESSIONID, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_ELEVATION, TOKEN_QUERY, TOKEN_USER}, System::{JobObjects::{AssignProcessToJobObject, CreateJobObjectW, SetInformationJobObject, JobObjectExtendedLimitInformation, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE}, Threading::{CreateProcessW, DeleteProcThreadAttributeList, GetCurrentProcess, InitializeProcThreadAttributeList, OpenProcess, OpenProcessToken, ResumeThread, TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject, CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT, LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROC_THREAD_ATTRIBUTE_JOB_LIST, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW}}, UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId}}};
use crate::assistant_runtime::{quote_windows_arg, scrub_environment};

/// Closing the job kills only the process tree created in this job, including when MapIO exits.
pub struct OwnedServer { job: Option<OwnedHandle>, process: OwnedHandle }
impl OwnedServer {
    pub fn alive(&mut self) -> Result<bool, String> {
        // SAFETY: process is an owned valid process handle; zero performs a nonblocking check.
        let result = unsafe { WaitForSingleObject(HANDLE(self.process.as_raw_handle()), 0) };
        if result == WAIT_TIMEOUT { Ok(true) } else if result.0 == 0 { Ok(false) } else { Err("Cannot query the local runtime process".into()) }
    }
    pub fn shutdown(&mut self) -> Result<(), String> {
        drop(self.job.take());
        // SAFETY: process remains an owned valid handle. A signaled process has terminated.
        let result = unsafe { WaitForSingleObject(HANDLE(self.process.as_raw_handle()), 5000) };
        if result.0 == 0 { Ok(()) } else { Err("Could not verify local runtime termination".into()) }
    }
}
impl Drop for OwnedServer {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

struct Attributes { list: LPPROC_THREAD_ATTRIBUTE_LIST, _storage: Vec<usize>, job_handle: Box<HANDLE> }
impl Drop for Attributes {
    fn drop(&mut self) {
        // SAFETY: list was successfully initialized and its backing allocation is still alive.
        unsafe { DeleteProcThreadAttributeList(self.list); }
    }
}
fn own(handle: HANDLE) -> OwnedHandle {
    // SAFETY: caller supplies a newly owned valid handle, and transfers ownership exactly once.
    unsafe { OwnedHandle::from_raw_handle(handle.0) }
}

fn token_user(token: HANDLE) -> Result<Vec<usize>, String> {
    let mut bytes = 0;
    // SAFETY: a null buffer requests the required length without writing a TOKEN_USER.
    let _ = unsafe { GetTokenInformation(token, TokenUser, None, 0, &mut bytes) };
    if bytes < std::mem::size_of::<TOKEN_USER>() as u32 { return Err("Cannot read token user identity".into()); }
    let mut storage = vec![0usize; (bytes as usize).div_ceil(std::mem::size_of::<usize>())];
    // SAFETY: storage is aligned and has at least the requested writable size.
    unsafe { GetTokenInformation(token, TokenUser, Some(storage.as_mut_ptr().cast()), bytes, &mut bytes) }.map_err(|e| e.to_string())?;
    Ok(storage)
}

/// Access the token branch asks DuplicateTokenEx for. MS Learn lists TOKEN_QUERY, TOKEN_DUPLICATE and
/// TOKEN_ASSIGN_PRIMARY for CreateProcessWithTokenW, but the Secondary Logon service also sets the session ID and
/// default DACL on the token, so with only those three the call can fail with ERROR_ACCESS_DENIED (0x80070005).
/// TOKEN_ADJUST_DEFAULT and
/// TOKEN_ADJUST_SESSIONID are added for that; nothing else is requested.
const TOKEN_BRANCH_ACCESS: TOKEN_ACCESS_MASK = TOKEN_ACCESS_MASK(TOKEN_QUERY.0 | TOKEN_DUPLICATE.0 | TOKEN_ASSIGN_PRIMARY.0 | TOKEN_ADJUST_DEFAULT.0 | TOKEN_ADJUST_SESSIONID.0);

/// STARTUPINFOW for the token branch. CreateProcessWithTokenW does not duplicate or validate inherited standard
/// handles, so MapIO's log handle value is never passed (it is meaningless in the child), and STARTF_USESTDHANDLES
/// stays off. The child gets no usable std handles. The runtime log therefore comes from llama-server itself:
/// assistant_runtime.rs adds `--log-file <path>` for elevated launches (runtime_log_args), and the child opens that
/// path with its own handle. The file is created by MapIO and must be writable by the desktop user (ACL note in
/// assistant_runtime.rs Runtime::start).
fn token_branch_startup() -> STARTUPINFOW {
    STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOW>() as u32, ..Default::default() }
}

/// Marks MapIO's log and NUL handles inheritable for the unelevated CreateProcessW call only. Dropping the guard clears
/// HANDLE_FLAG_INHERIT on every handle it set, so the flag is gone after CreateProcessW returns, on success and on
/// failure, and also if a later setup step returns early. The caller keeps the files open until the guard is dropped.
struct InheritableHandles(Vec<HANDLE>);
impl InheritableHandles {
    fn set(handles: &[HANDLE]) -> windows::core::Result<Self> {
        let mut guard = InheritableHandles(Vec::with_capacity(handles.len()));
        for handle in handles {
            // SAFETY: the caller keeps each handle's file open while the guard lives; the guard is dropped before the file.
            unsafe { SetHandleInformation(*handle, HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT) }?;
            guard.0.push(*handle);
        }
        Ok(guard)
    }
}
impl Drop for InheritableHandles {
    fn drop(&mut self) {
        for handle in &self.0 {
            // SAFETY: the same handles were set by `set` and their files are still open (see `set`); clearing cannot fail
            // in a way that matters here, so the result is ignored.
            let _ = unsafe { SetHandleInformation(*handle, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS::default()) };
        }
    }
}

/// Whether MapIO's own token is elevated. spawn takes the token branch exactly when this is true, so the runtime
/// asks llama-server for `--log-file` only in that case.
pub fn elevated_launch() -> Result<bool, String> {
    let mut raw = HANDLE::default();
    // SAFETY: the pseudo-handle refers to this process; OpenProcessToken returns an owned handle on success.
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw) }.map_err(|e| format!("Cannot inspect MapIO token: {e}"))?;
    let token = own(raw);
    let mut elevation = TOKEN_ELEVATION::default();
    let mut returned = 0;
    // SAFETY: elevation points to writable storage of the exact type and size requested.
    unsafe { GetTokenInformation(HANDLE(token.as_raw_handle()), TokenElevation, Some((&mut elevation as *mut TOKEN_ELEVATION).cast()), std::mem::size_of::<TOKEN_ELEVATION>() as u32, &mut returned) }.map_err(|e| format!("Cannot inspect MapIO elevation: {e}"))?;
    Ok(elevation.TokenIsElevated != 0)
}

pub fn spawn(executable: &str, args: &[String], log: Option<std::fs::File>) -> Result<OwnedServer, String> {
    // SAFETY: Windows owns the shell window; only its numeric process ID is read.
    let shell = unsafe { GetShellWindow() };
    let mut pid = 0;
    if shell.0.is_null() || unsafe { GetWindowThreadProcessId(shell, Some(&mut pid)) } == 0 || pid == 0 {
        return Err("Cannot find the unelevated desktop shell; Cell was not started".into());
    }
    // SAFETY: the PID came from the active shell window; handles are wrapped immediately.
    let shell_process = own(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.map_err(|e| format!("Cannot inspect desktop shell process: {e}"))?);
    let mut raw_token = HANDLE::default();
    unsafe { OpenProcessToken(HANDLE(shell_process.as_raw_handle()), TOKEN_QUERY | TOKEN_DUPLICATE, &mut raw_token) }.map_err(|e| format!("Cannot inspect desktop shell token: {e}"))?;
    let token = own(raw_token);
    let mut raw_current = HANDLE::default();
    // SAFETY: the pseudo-handle refers to this process; OpenProcessToken returns an owned handle.
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_current) }.map_err(|e| format!("Cannot inspect MapIO token: {e}"))?;
    let current = own(raw_current);
    let mut current_elevation = TOKEN_ELEVATION::default();
    let mut current_returned = 0;
    // SAFETY: current_elevation is writable and has the requested type and size.
    unsafe { GetTokenInformation(HANDLE(current.as_raw_handle()), TokenElevation, Some((&mut current_elevation as *mut TOKEN_ELEVATION).cast()), std::mem::size_of::<TOKEN_ELEVATION>() as u32, &mut current_returned) }.map_err(|e| e.to_string())?;
    if current_elevation.TokenIsElevated == 0 {
        let current_user = token_user(HANDLE(current.as_raw_handle()))?;
        let shell_user = token_user(HANDLE(token.as_raw_handle()))?;
        // SAFETY: both buffers contain TOKEN_USER values returned by Windows and remain alive during comparison.
        let same = unsafe { EqualSid((*(current_user.as_ptr().cast::<TOKEN_USER>())).User.Sid, (*(shell_user.as_ptr().cast::<TOKEN_USER>())).User.Sid) }.is_ok();
        if !same { return Err("MapIO is not running as the desktop user; Cell was not started".into()); }
    }
    let mut elevation = TOKEN_ELEVATION::default();
    let mut returned = 0;
    // SAFETY: elevation points to writable storage of the exact type and size requested.
    unsafe { GetTokenInformation(HANDLE(token.as_raw_handle()), TokenElevation, Some((&mut elevation as *mut TOKEN_ELEVATION).cast()), std::mem::size_of::<TOKEN_ELEVATION>() as u32, &mut returned) }.map_err(|e| format!("Cannot inspect desktop token elevation: {e}"))?;
    if elevation.TokenIsElevated != 0 { return Err("Desktop shell is elevated; Cell requires an unelevated desktop user".into()); }
    let mut raw_primary = HANDLE::default();
    unsafe { DuplicateTokenEx(HANDLE(token.as_raw_handle()), TOKEN_BRANCH_ACCESS, None, SecurityImpersonation, TokenPrimary, &mut raw_primary) }.map_err(|e| format!("Cannot duplicate desktop token: {e}"))?;
    let primary = own(raw_primary);
    let job = own(unsafe { CreateJobObjectW(None, PCWSTR::null()) }.map_err(|e| e.to_string())?);
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: limits is initialized and the API reads precisely its declared size.
    unsafe { SetInformationJobObject(HANDLE(job.as_raw_handle()), JobObjectExtendedLimitInformation, (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(), std::mem::size_of_val(&limits) as u32) }.map_err(|e| e.to_string())?;
    let mut size = 0;
    // SAFETY: the initial call requests the allocation size and does not dereference the null list.
    let count = if log.is_some() { 2 } else { 1 };
    let _ = unsafe { InitializeProcThreadAttributeList(LPPROC_THREAD_ATTRIBUTE_LIST(ptr::null_mut()), count, 0, &mut size) };
    if size == 0 { return Err("Cannot allocate process job attributes".into()); }
    let mut storage = vec![0usize; size.div_ceil(std::mem::size_of::<usize>())];
    let list = LPPROC_THREAD_ATTRIBUTE_LIST(storage.as_mut_ptr().cast());
    // SAFETY: storage is aligned, writable, and at least the requested number of bytes.
    unsafe { InitializeProcThreadAttributeList(list, count, 0, &mut size) }.map_err(|e| e.to_string())?;
    let attributes = Attributes { list, _storage: storage, job_handle: Box::new(HANDLE(job.as_raw_handle())) };
    // SAFETY: the boxed handle value lives until after the attribute list is destroyed.
    unsafe { UpdateProcThreadAttribute(attributes.list, 0, PROC_THREAD_ATTRIBUTE_JOB_LIST as usize, Some((&*attributes.job_handle as *const HANDLE).cast()), std::mem::size_of::<HANDLE>(), None, None) }.map_err(|e| e.to_string())?;
    let mut startup = STARTUPINFOEXW::default();
    startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
    startup.lpAttributeList = attributes.list;
    // Both branches start in the executable's folder, never MapIO's own folder. Computed before `executable` is shadowed.
    let work_dir: Option<Vec<u16>> = std::path::Path::new(executable)
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| p.as_os_str().encode_wide().chain(Some(0)).collect());
    let cur_dir = work_dir.as_ref().map_or(PCWSTR::null(), |w| PCWSTR(w.as_ptr()));
    let command = std::iter::once(executable).chain(args.iter().map(String::as_str)).map(quote_windows_arg).collect::<Vec<_>>().join(" ");
    if command.encode_utf16().count() >= 1024 { return Err("Local runtime command line is too long".into()); }
    let mut command: Vec<u16> = command.encode_utf16().chain(Some(0)).collect();
    let executable: Vec<u16> = executable.encode_utf16().chain(Some(0)).collect();
    let mut vars: Vec<_> = std::env::vars_os().filter(|(key, _)| !scrub_environment(&key.to_string_lossy()) && !key.to_string_lossy().contains('=')) .collect();
    vars.sort_by_key(|(key, _)| key.to_string_lossy().to_uppercase());
    let mut environment = Vec::<u16>::new();
    for (key, value) in vars { environment.extend(key.encode_wide()); environment.push(b'=' as u16); environment.extend(value.encode_wide()); environment.push(0); }
    environment.push(0);
    let mut info = PROCESS_INFORMATION::default();
    // The NUL handle is opened for the unelevated branch only: the token branch never inherits handles, so it needs none.
    // null_input lives until CreateProcessW returns (the handle guard below is dropped before it).
    let null_input = if current_elevation.TokenIsElevated == 0 && log.is_some() {
        Some(std::fs::OpenOptions::new().read(true).open("NUL").map_err(|e| format!("Cannot open empty runtime input: {e}"))?)
    } else { None };
    let process = if current_elevation.TokenIsElevated == 0 {
        // Unelevated branch only: CreateProcessW honours PROC_THREAD_ATTRIBUTE_HANDLE_LIST, which limits inheritance to
        // the log and NUL handles. The inherit flag is set on those two handles only, never process-wide in the token branch.
        let std_handles = log.as_ref().zip(null_input.as_ref()).map(|(file, input)| [HANDLE(file.as_raw_handle()), HANDLE(input.as_raw_handle())]);
        let inheritable = match std_handles.as_ref() {
            Some(handles) => {
                // The guard clears the inherit flag on every exit path, including the early returns below.
                let guard = InheritableHandles::set(handles).map_err(|e| format!("Cannot share runtime standard handles: {e}"))?;
                // SAFETY: the handle array outlives CreateProcessW; the attribute list stores only the pointer value.
                unsafe { UpdateProcThreadAttribute(attributes.list, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize, Some(handles.as_ptr().cast()), std::mem::size_of_val(handles), None, None) }.map_err(|e| format!("Cannot restrict inherited handles: {e}"))?;
                startup.StartupInfo.dwFlags |= STARTF_USESTDHANDLES;
                startup.StartupInfo.hStdInput = handles[1];
                startup.StartupInfo.hStdOutput = handles[0];
                startup.StartupInfo.hStdError = handles[0];
                Some(guard)
            }
            None => None,
        };
        // SAFETY: buffers stay valid through the call; the attribute list attaches the child to the
        // kill-on-close job atomically. An unelevated caller is allowed only after matching the shell SID.
        let created = unsafe {
            CreateProcessW(PCWSTR(executable.as_ptr()), PWSTR(command.as_mut_ptr()), None, None, log.is_some(), CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT, Some(environment.as_ptr().cast()), cur_dir, &startup.StartupInfo, &mut info)
        };
        // Clear the inherit flag right after CreateProcessW returns, on success and failure alike.
        drop(inheritable);
        created.map_err(|e| format!("Cannot start Cell under the desktop user: {e}"))?;
        // SAFETY: successful creation returns owned handles. The thread handle is no longer needed.
        unsafe { let _ = CloseHandle(info.hThread); }
        own(info.hProcess)
    } else {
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
        let token_startup = token_branch_startup();
        // SAFETY: CreateProcessWithTokenW only needs SeImpersonatePrivilege (held by elevated admins,
        // unlike CreateProcessAsUserW which requires SeAssignPrimaryTokenPrivilege). Create suspended
        // so the process is placed into the kill-on-close job before executing any instruction.
        let ok = unsafe {
            CreateProcessWithTokenW(
                HANDLE(primary.as_raw_handle()),
                0,
                PCWSTR(executable.as_ptr()),
                PWSTR(command.as_mut_ptr()),
                (CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT | CREATE_SUSPENDED).0,
                environment.as_ptr().cast(),
                cur_dir,
                &token_startup,
                &mut info,
            )
        };
        if !ok.as_bool() {
            let err = windows::core::Error::from_win32();
            return Err(format!("Cannot start Cell under the desktop user: {err}"));
        }
        let process = own(info.hProcess);
        let thread = own(info.hThread);
        // SAFETY: job and process are owned valid handles; terminate on failure before resuming.
        if let Err(e) = unsafe { AssignProcessToJobObject(HANDLE(job.as_raw_handle()), HANDLE(process.as_raw_handle())) } {
            unsafe { let _ = TerminateProcess(HANDLE(process.as_raw_handle()), 1); }
            return Err(format!("Cannot assign Cell runtime to job object: {e}"));
        }
        // SAFETY: thread is an owned valid handle to the suspended primary thread.
        if unsafe { ResumeThread(HANDLE(thread.as_raw_handle())) } == u32::MAX {
            let err = windows::core::Error::from_win32();
            unsafe { let _ = TerminateProcess(HANDLE(process.as_raw_handle()), 1); }
            return Err(format!("Cannot resume Cell runtime: {err}"));
        }
        process
    };
    Ok(OwnedServer { job: Some(job), process })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn configured_server_version_fixture_can_start_and_exit() {
        let Ok(executable) = std::env::var("MAPIO_TEST_SERVER") else { return; };
        let mut child = spawn(&executable, &["--version".into()], None).expect("desktop-user launch prerequisite");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while child.alive().expect("runtime status") && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(!child.alive().unwrap(), "version fixture did not exit");
        child.shutdown().unwrap();
    }

    #[test]
    fn elevation_query_reads_only_this_process_token() {
        // Opens no device and starts no process: it only reads MapIO's own token elevation.
        assert!(elevated_launch().is_ok(), "MapIO token elevation can be read");
    }

    #[test]
    fn token_branch_requests_the_rights_secondary_logon_needs() {
        // windows 0.58 Win32/Security/mod.rs: TOKEN_ASSIGN_PRIMARY = 0x1, TOKEN_DUPLICATE = 0x2, TOKEN_QUERY = 0x8,
        // TOKEN_ADJUST_DEFAULT = 0x80, TOKEN_ADJUST_SESSIONID = 0x100. Without the last two, CreateProcessWithTokenW
        // returns ERROR_ACCESS_DENIED from an elevated MapIO.
        assert_eq!(TOKEN_BRANCH_ACCESS.0, 0x0000_018B, "QUERY | DUPLICATE | ASSIGN_PRIMARY | ADJUST_DEFAULT | ADJUST_SESSIONID");
    }

    #[test]
    fn token_branch_startup_passes_no_std_handle_values_or_inherit_flag() {
        // No file, no MapIO handle: the token API does not duplicate or validate inherited handles.
        let info = token_branch_startup();
        assert_eq!(info.cb as usize, std::mem::size_of::<STARTUPINFOW>(), "STARTUPINFOW.cb");
        assert_eq!(info.dwFlags.0 & STARTF_USESTDHANDLES.0, 0, "no STARTF_USESTDHANDLES");
        assert!(info.hStdInput.0.is_null() && info.hStdOutput.0.is_null() && info.hStdError.0.is_null(), "no std handle values");
    }

    #[test]
    fn inheritable_log_handle_is_cleared_when_the_guard_is_dropped() {
        // Opens a file under the test folder only (skipped without MAPIO_TEST_DIR); no process is started.
        let Some(dir) = crate::bench::scratch_dir("assistant-inherit") else { return; };
        let file = std::fs::OpenOptions::new().read(true).write(true).create_new(true).open(dir.join("runtime-inherit.log")).expect("temp runtime log");
        let handle = HANDLE(file.as_raw_handle());
        let inherits = || {
            let mut flags = 0u32;
            // SAFETY: handle is the open log file owned by this test; flags is a writable u32.
            unsafe { windows::Win32::Foundation::GetHandleInformation(handle, &mut flags) }.expect("query handle flags");
            flags & HANDLE_FLAG_INHERIT.0 != 0
        };
        let guard = InheritableHandles::set(&[handle]).expect("mark log inheritable for the launch");
        assert!(inherits(), "the launch sees the log as inheritable");
        drop(guard);
        assert!(!inherits(), "inherit flag cleared right after the launch");
        drop(file);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
