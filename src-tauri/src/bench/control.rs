//! Outside start and stop control. A run can wait at a start gate until another program
//! opens it, and another program can stop a run that is waiting or running, so several MapIO runs (or a run and a trace
//! or a second machine's driver) begin and end at the same moment.
//!
//! Signals are named by `StartControl::name` (letters, digits, `-` and `_`, at most 32 characters):
//! - Windows: two manual-reset named events, `Local\MapIO-<name>-start` and `Local\MapIO-<name>-stop` (the event
//!   API DiskSpd's `-y` uses; `Local` keeps them in this user session). An event created before the run keeps its
//!   signal, so a start sent before the gate is armed still opens it.
//! - Linux: two files, `<dir>/<name>.start` and `<dir>/<name>.stop`, watched by the same 50 ms poll. `dir` must be an
//!   absolute folder owned by the running user and not writable by group or others, so no other account can open the
//!   gate. A signal file is removed when it is consumed.
//!
//! A start is consumed when the gate opens; a stop is consumed when the run sees it. Signals sent before a gate is armed
//! are discarded when it is armed, on both OSes: a Windows event exists only while a handle to it is open, so a signal
//! sent before the run keeps no state. The outside program sends its start after the run is waiting at the gate.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Longest signal name (it is part of an event name and a file name).
pub const NAME_MAX: usize = 32;

/// The two signals a gate listens for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    Start,
    Stop,
}

impl Signal {
    #[cfg_attr(windows, allow(dead_code))] // Linux names the signal files with it; Windows names events
    fn word(self) -> &'static str {
        match self {
            Signal::Start => "start",
            Signal::Stop => "stop",
        }
    }
}

/// Where a run's signals live (`BenchConfig::start_control`).
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct StartControl {
    pub name: String,
    /// Linux only: the folder the signal files live in. Ignored on Windows (named events need no folder).
    pub dir: Option<String>,
    /// Longest wait at the gate for the start signal, seconds. None (the default) waits without a limit; a run past its
    /// limit fails without starting and says so. 1 s or more (no upper limit), checked before any I/O.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wait_limit_s: Option<u64>,
}


/// What `Gate::wait_start` returned.
#[derive(Debug, PartialEq, Eq)]
pub enum Waited {
    /// The start signal arrived: the run goes on.
    Started,
    /// The stop signal arrived first: the run ends without starting.
    Stopped,
    /// The wait limit passed with no start signal: the run ends without starting.
    TimedOut,
}

/// A wait limit must be 1 second or more when set (no upper limit).
pub fn check_wait_limit(limit: Option<u64>) -> Result<(), String> {
    match limit {
        Some(0) => Err("the start wait limit must be 1 s or more; leave it empty to wait without a limit".to_string()),
        _ => Ok(()),
    }
}

/// A name can be part of an event name and a file name, so only plain characters are allowed.
pub fn check_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > NAME_MAX {
        return Err(format!("the signal name must be 1 to {NAME_MAX} characters"));
    }
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err(format!("the signal name {name:?} may use only letters, digits, '-' and '_'"));
    }
    Ok(())
}

/// Linux: the folder must be absolute, exist, belong to the running user, and not be writable by group or others.
#[cfg(unix)]
pub fn check_dir(dir: &str) -> Result<PathBuf, String> {
    use std::os::unix::fs::MetadataExt;
    let p = PathBuf::from(dir);
    if !p.is_absolute() {
        return Err(format!("the control folder {dir:?} must be an absolute path"));
    }
    let md = std::fs::metadata(&p).map_err(|e| format!("the control folder {dir:?} cannot be read: {e}"))?;
    if !md.is_dir() {
        return Err(format!("the control folder {dir:?} is not a folder"));
    }
    // SAFETY: getuid has no preconditions and cannot fail.
    if md.uid() != unsafe { libc::getuid() } {
        return Err(format!("the control folder {dir:?} is not owned by the user running MapIO"));
    }
    if md.mode() & 0o022 != 0 {
        return Err(format!("the control folder {dir:?} is writable by group or others; no one but its owner may open the gate"));
    }
    Ok(p)
}

/// Windows has no folder for the signals (named events live in the session), so there is nothing to check.
#[cfg(windows)]
pub fn check_dir(_dir: &str) -> Result<PathBuf, String> {
    Ok(PathBuf::new())
}

/// Sends one signal to a named gate. Another program does the same thing with its own tools (`SetEvent` on the event
/// name, or creating the file); this is the same action, used by the tests and by a helper that drives a run.
pub fn fire(ctl: &StartControl, which: Signal) -> Result<(), String> {
    check_name(&ctl.name)?;
    fire_os(ctl, which)
}

/// A gate that one run has armed: it waits for the start and sees the stop.
pub struct Gate {
    inner: imp::Gate,
    /// `StartControl::wait_limit_s`; None waits without a limit.
    limit: Option<Duration>,
}

impl Gate {
    /// Opens (or creates) the run's signals. Refused before any I/O when the name, the folder or the wait limit is not
    /// usable. Any start or stop sent before this call is discarded.
    pub fn arm(ctl: &StartControl) -> Result<Gate, String> {
        check_name(&ctl.name)?;
        check_wait_limit(ctl.wait_limit_s)?;
        let inner = imp::Gate::arm(&ctl.name, ctl.dir.as_deref())?;
        Ok(Gate { inner, limit: ctl.wait_limit_s.map(Duration::from_secs) })
    }

    /// The wait limit the gate was armed with, seconds.
    pub fn limit_s(&self) -> Option<u64> {
        self.limit.map(|d| d.as_secs())
    }

    /// Waits until the start signal (`Started`) or the stop signal (`Stopped`) arrives, or the run's own stop flag is set
    /// (then `Stopped`), or the wait limit passes (`TimedOut`). Polls every `poll`.
    pub fn wait_start(&self, stop: &AtomicBool, poll: Duration) -> Waited {
        let t0 = std::time::Instant::now();
        loop {
            if stop.load(Ordering::Relaxed) || self.inner.take(Signal::Stop) {
                return Waited::Stopped;
            }
            if self.inner.take(Signal::Start) {
                return Waited::Started;
            }
            let left = match self.limit {
                Some(l) => match l.checked_sub(t0.elapsed()) {
                    Some(left) if !left.is_zero() => left,
                    _ => return Waited::TimedOut,
                },
                None => poll,
            };
            std::thread::sleep(poll.min(left));
        }
    }

    /// True once when the stop signal has been sent (and consumes it).
    pub fn stop_requested(&self) -> bool {
        self.inner.take(Signal::Stop)
    }
}

#[cfg(windows)]
fn fire_os(ctl: &StartControl, which: Signal) -> Result<(), String> {
    imp::fire(&ctl.name, which)
}

#[cfg(unix)]
fn fire_os(ctl: &StartControl, which: Signal) -> Result<(), String> {
    let dir = check_dir(ctl.dir.as_deref().ok_or("a Linux start signal needs a control folder")?)?;
    let path = dir.join(format!("{}.{}", ctl.name, which.word()));
    std::fs::write(&path, b"").map_err(|e| format!("could not write {}: {e}", path.display()))
}

#[cfg(windows)]
mod imp {
    use super::Signal;
    use std::sync::Mutex;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{CreateEventW, ResetEvent, SetEvent, WaitForSingleObject};

    /// One named event. Dropped with CloseHandle.
    struct Ev(HANDLE);
    // SAFETY: a kernel event handle may be used from any thread; the Mutex around the gate serialises our own calls.
    unsafe impl Send for Ev {}

    impl Drop for Ev {
        fn drop(&mut self) {
            // SAFETY: the handle came from CreateEventW and is closed once.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }

    fn event_name(name: &str, which: Signal) -> String {
        let word = match which {
            Signal::Start => "start",
            Signal::Stop => "stop",
        };
        format!("Local\\MapIO-{name}-{word}")
    }

    /// Opens the named event, creating it (manual reset, not signaled) when it does not exist yet.
    fn open(name: &str, which: Signal) -> Result<Ev, String> {
        let wide: Vec<u16> = event_name(name, which).encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: the name is a NUL-terminated UTF-16 string that outlives the call; no security attributes.
        let h = unsafe { CreateEventW(None, true, false, PCWSTR(wide.as_ptr())) }.map_err(|e| format!("could not open the {which:?} event: {e}"))?;
        Ok(Ev(h))
    }

    /// Whether the event is signaled now (without waiting).
    fn signaled(ev: &Ev) -> bool {
        // SAFETY: the handle is open for the life of `ev`; a zero timeout returns at once.
        unsafe { WaitForSingleObject(ev.0, 0) == WAIT_OBJECT_0 }
    }

    pub struct Gate {
        start: Mutex<Ev>,
        stop: Mutex<Ev>,
    }

    impl Gate {
        pub fn arm(name: &str, _dir: Option<&str>) -> Result<Gate, String> {
            let stop = open(name, Signal::Stop)?;
            let start = open(name, Signal::Start)?;
            // Signals sent before this gate was armed are discarded (see the module note).
            // SAFETY: both handles are open here.
            unsafe { ResetEvent(stop.0) }.map_err(|e| format!("could not clear an old stop signal: {e}"))?;
            unsafe { ResetEvent(start.0) }.map_err(|e| format!("could not clear an old start signal: {e}"))?;
            Ok(Gate { start: Mutex::new(start), stop: Mutex::new(stop) })
        }

        /// True when the signal was set, and clears it (a start or stop is taken once).
        pub fn take(&self, which: Signal) -> bool {
            let ev = match which {
                Signal::Start => self.start.lock(),
                Signal::Stop => self.stop.lock(),
            };
            let Ok(ev) = ev else { return false };
            if !signaled(&ev) {
                return false;
            }
            // SAFETY: the handle is open for the life of `ev`.
            let _ = unsafe { ResetEvent(ev.0) };
            true
        }
    }

    pub fn fire(name: &str, which: Signal) -> Result<(), String> {
        let ev = open(name, which)?;
        // SAFETY: the handle is open for the life of `ev`.
        unsafe { SetEvent(ev.0) }.map_err(|e| format!("could not set the {which:?} event: {e}"))
    }

}

#[cfg(unix)]
mod imp {
    use super::{check_dir, Signal};
    use std::path::PathBuf;

    pub struct Gate {
        dir: PathBuf,
        name: String,
    }

    impl Gate {
        pub fn arm(name: &str, dir: Option<&str>) -> Result<Gate, String> {
            let dir = check_dir(dir.ok_or("a Linux start signal needs a control folder")?)?;
            let gate = Gate { dir, name: name.to_string() };
            // Signal files sent before this gate was armed are discarded (see the module note).
            let _ = std::fs::remove_file(gate.path(Signal::Start));
            let _ = std::fs::remove_file(gate.path(Signal::Stop));
            Ok(gate)
        }

        fn path(&self, which: Signal) -> PathBuf {
            let word = match which {
                Signal::Start => "start",
                Signal::Stop => "stop",
            };
            self.dir.join(format!("{}.{word}", self.name))
        }

        /// True when the signal file exists, and removes it (a start or stop is taken once).
        pub fn take(&self, which: Signal) -> bool {
            let p = self.path(which);
            if p.exists() {
                let _ = std::fs::remove_file(&p);
                true
            } else {
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    /// A signal name unique to one test (Windows events are machine-wide in the session). Short: names are capped.
    fn unique(tag: &str) -> String {
        format!("{tag}{}", std::process::id())
    }

    /// The control for one test. Linux: a private folder under the test root, owned by this user and not shared.
    fn control_for(name: &str) -> StartControl {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir = crate::bench::test_root().join(format!("mapio-ctl-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
            StartControl { wait_limit_s: None, name: name.into(), dir: Some(dir.to_string_lossy().into_owned()) }
        }
        #[cfg(windows)]
        {
            StartControl { wait_limit_s: None, name: name.into(), dir: None }
        }
    }

    #[test]
    fn signal_names_are_plain_letters_digits_dash_and_underscore_up_to_the_cap() {
        assert!(check_name("run-1_A").is_ok());
        assert!(check_name("").is_err());
        assert!(check_name(&"x".repeat(NAME_MAX + 1)).is_err());
        assert!(check_name("a/b").is_err(), "a name is part of a path or an event name");
        assert!(check_name("a b").is_err());
    }

    #[test]
    fn a_wait_limit_is_one_second_or_more_with_no_upper_limit_and_none_means_no_limit() {
        assert!(check_wait_limit(None).is_ok(), "no limit: the run waits indefinitely");
        assert!(check_wait_limit(Some(1)).is_ok());
        assert!(check_wait_limit(Some(31_536_000)).is_ok(), "a 365-day wait limit is accepted");
        assert!(check_wait_limit(Some(u64::MAX)).is_ok());
        let e = check_wait_limit(Some(0)).expect_err("zero would never wait");
        assert!(e.contains("wait limit"), "{e}");
        let bad = StartControl { wait_limit_s: Some(0), ..control_for(&unique("wl0")) };
        assert!(Gate::arm(&bad).is_err(), "a bad limit is refused when the gate is armed, before any I/O");
    }

    #[test]
    fn a_gate_with_a_wait_limit_ends_the_wait_when_no_start_comes() {
        let ctl = StartControl { wait_limit_s: Some(1), ..control_for(&unique("wl")) };
        let gate = Gate::arm(&ctl).unwrap();
        // A stop after 4 s ends the wait if the limit does not, so a broken limit fails here and never hangs the suite.
        let sender = ctl.clone();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(4));
            let _ = fire(&sender, Signal::Stop);
        });
        let stop = AtomicBool::new(false);
        let t0 = Instant::now();
        let w = gate.wait_start(&stop, Duration::from_millis(50));
        let took = t0.elapsed();
        t.join().unwrap();
        assert_eq!(w, Waited::TimedOut);
        assert!(took >= Duration::from_millis(950) && took < Duration::from_millis(3000), "ended at its 1 s limit, took {took:?}");
    }

    #[test]
    fn a_start_from_another_thread_opens_the_gate_within_one_poll() {
        let ctl = control_for(&unique("st"));
        let gate = Gate::arm(&ctl).unwrap();
        let sender = ctl.clone();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            fire(&sender, Signal::Start).unwrap();
        });
        let stop = AtomicBool::new(false);
        let t0 = Instant::now();
        let w = gate.wait_start(&stop, Duration::from_millis(50));
        let took = t0.elapsed();
        t.join().unwrap();
        assert_eq!(w, Waited::Started);
        assert!(took >= Duration::from_millis(150), "the gate waited for the signal, took {took:?}");
        assert!(took < Duration::from_millis(1500), "the gate opened within a poll of the signal, took {took:?}");
    }

    #[test]
    fn a_stop_while_waiting_ends_the_wait_without_starting() {
        let ctl = control_for(&unique("sp"));
        let gate = Gate::arm(&ctl).unwrap();
        let sender = ctl.clone();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            fire(&sender, Signal::Stop).unwrap();
        });
        let stop = AtomicBool::new(false);
        assert_eq!(gate.wait_start(&stop, Duration::from_millis(50)), Waited::Stopped);
        t.join().unwrap();
    }

    #[test]
    fn a_start_sent_before_the_gate_is_armed_is_discarded() {
        let ctl = control_for(&unique("sb"));
        fire(&ctl, Signal::Start).unwrap();
        let gate = Gate::arm(&ctl).unwrap();
        let sender = ctl.clone();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            fire(&sender, Signal::Start).unwrap();
        });
        let stop = AtomicBool::new(false);
        let t0 = Instant::now();
        assert_eq!(gate.wait_start(&stop, Duration::from_millis(50)), Waited::Started);
        assert!(t0.elapsed() >= Duration::from_millis(250), "only a start sent after the arm opens the gate");
        t.join().unwrap();
    }

    #[test]
    fn a_stop_sent_before_the_gate_is_armed_is_discarded() {
        let ctl = control_for(&unique("old"));
        fire(&ctl, Signal::Stop).unwrap();
        let gate = Gate::arm(&ctl).unwrap();
        assert!(!gate.stop_requested(), "a stale stop does not stop the next run");
    }

    #[test]
    fn a_stop_is_seen_once_and_then_consumed() {
        let ctl = control_for(&unique("once"));
        let gate = Gate::arm(&ctl).unwrap();
        fire(&ctl, Signal::Stop).unwrap();
        assert!(gate.stop_requested());
        assert!(!gate.stop_requested(), "the same stop is not reported twice");
    }

    #[test]
    fn the_run_stop_flag_also_ends_the_wait() {
        let ctl = control_for(&unique("flag"));
        let gate = Gate::arm(&ctl).unwrap();
        let stop = AtomicBool::new(true);
        assert_eq!(gate.wait_start(&stop, Duration::from_millis(50)), Waited::Stopped);
    }

    #[test]
    fn a_gate_needs_a_usable_folder_on_linux_and_no_folder_on_windows() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let name = unique("nodir");
            assert!(Gate::arm(&StartControl { wait_limit_s: None, name: name.clone(), dir: None }).is_err(), "a Linux gate needs a folder");
            let dir = crate::bench::test_root().join(format!("mapio-ctl-open-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o777)).unwrap();
            let open = StartControl { wait_limit_s: None, name, dir: Some(dir.to_string_lossy().into_owned()) };
            let e = Gate::arm(&open).err().expect("a folder others can write is refused");
            assert!(e.contains("writable by group or others"), "{e}");
            assert!(Gate::arm(&StartControl { wait_limit_s: None, name: "rel".into(), dir: Some("relative/dir".into()) }).is_err());
        }
        #[cfg(windows)]
        {
            assert!(Gate::arm(&StartControl { wait_limit_s: None, name: unique("nodir"), dir: None }).is_ok(), "named events need no folder");
        }
    }
}
