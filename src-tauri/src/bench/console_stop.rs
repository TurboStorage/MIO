//! Windows console close, logoff and shutdown: what the handler does after it asks the run to stop. The handler is a
//! C callback that the system calls on its own thread, so its steps are passed in as closures and a test drives them
//! with fakes. No console event is sent in any test.

use std::path::Path;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

/// Set by the run when it has returned: its test file handle is closed and its guards have restored what they held.
pub struct RunEnd {
    ended: Mutex<bool>,
    cv: Condvar,
}

impl RunEnd {
    pub const fn new() -> Self {
        Self { ended: Mutex::new(false), cv: Condvar::new() }
    }

    pub fn mark_ended(&self) {
        let mut g = self.ended.lock().unwrap_or_else(|e| e.into_inner());
        *g = true;
        self.cv.notify_all();
    }

    /// True once the run has ended; false when `budget` passes first. Never waits longer than `budget`.
    pub fn wait_ended(&self, budget: Duration) -> bool {
        let deadline = Instant::now() + budget;
        let mut g = self.ended.lock().unwrap_or_else(|e| e.into_inner());
        while !*g {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            g = self.cv.wait_timeout(g, deadline - now).unwrap_or_else(|e| e.into_inner()).0;
        }
        true
    }
}

impl Default for RunEnd {
    fn default() -> Self {
        Self::new()
    }
}

/// The close-side sequence, in order: wait (bounded) for the run to end so its file is closed, put offline disks back,
/// then remove the run's own folder here. The removal runs even when the run did not end in time. It cannot remove a
/// folder whose test file is still open (the run opens it without delete sharing), so `sweep` returns false then, and
/// the output says the folder was kept: the next start's sweep removes it. Returns the lines to print.
pub fn close_sequence(
    wait_ended: &mut dyn FnMut(Duration) -> bool,
    restore: &mut dyn FnMut(Duration) -> Vec<String>,
    sweep: &mut dyn FnMut() -> bool,
    wait: Duration,
    restore_grace: Duration,
) -> Vec<String> {
    let mut lines = Vec::new();
    let ended = wait_ended(wait);
    lines.extend(restore(restore_grace));
    let removed = sweep();
    if !ended {
        lines.push("the run did not finish within the close grace period.".to_string());
    }
    if !removed {
        lines.push("a temp folder of this run was kept, because its test file is still open or the folder holds something else. The next start removes it.".to_string());
    }
    lines
}

/// How long a close, logoff or shutdown event waits for the run to close its file. The system ends the process about 5 s
/// after a close event, so the wait and the restore grace together stay under that.
pub const CLOSE_WAIT: Duration = Duration::from_millis(1500);
/// How long the close path lets a disk restore run after the wait.
pub const CLOSE_RESTORE_GRACE: Duration = Duration::from_millis(2000);

/// The value the console handler keeps in its hit counter: 2 for Ctrl+C, 15 for every other event. The second event
/// is only a second Ctrl+C when the counter already held a value.
pub fn hit_code(event: u32) -> i32 {
    if event == 0 {
        2
    } else {
        15
    }
}

/// One console event, as the handler runs it: set the stop flag when the plan says so, then (for close, logoff,
/// shutdown or a second Ctrl+C) the close-side sequence with the named budgets, and the sweep of the noted `roots`.
/// Returns the handler's return value and the lines to print. The system calls the handler on its own thread, so each
/// step is a closure and the tests pass fakes.
pub fn handle_console_event(
    event: u32,
    seen_before: bool,
    roots: &[String],
    set_stop: &mut dyn FnMut(),
    run_end: &RunEnd,
    restore: &mut dyn FnMut(Duration) -> Vec<String>,
    sweep: &mut dyn FnMut(&[String]) -> bool,
) -> (i32, Vec<String>) {
    let (stop, restore_now, ret) = super::offline::console_event_plan(event, seen_before);
    if stop {
        set_stop();
    }
    let lines = if restore_now {
        close_sequence(&mut |d| run_end.wait_ended(d), restore, &mut || sweep(roots), CLOSE_WAIT, CLOSE_RESTORE_GRACE)
    } else {
        Vec::new()
    };
    (ret, lines)
}

/// Sweeps the run folders of process `my_pid` under `roots` (other processes' folders are left alone), then reports
/// whether none of this process's folders is left under them. True means nothing of this run remains to remove.
pub fn sweep_own_folders(roots: &[String], my_pid: u32) -> bool {
    for root in roots.iter().filter(|r| !r.is_empty()) {
        let _ = super::sweep_root(Path::new(root), &|pid| pid != my_pid);
    }
    !roots.iter().filter(|r| !r.is_empty()).any(|root| own_folder_present(Path::new(root), my_pid))
}

fn own_folder_present(root: &Path, my_pid: u32) -> bool {
    let prefix = format!("{}{my_pid}-", super::sys::DIR_PREFIX);
    std::fs::read_dir(root).map(|rd| rd.flatten().any(|e| e.file_name().to_string_lossy().starts_with(&prefix))).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::sync::Arc;

    #[test]
    fn close_waits_for_the_run_then_restores_then_removes_its_folder() {
        let order = RefCell::new(Vec::<&'static str>::new());
        let lines = close_sequence(
            &mut |d| {
                order.borrow_mut().push("wait");
                assert_eq!(d, CLOSE_WAIT);
                true
            },
            &mut |d| {
                order.borrow_mut().push("restore");
                assert_eq!(d, CLOSE_RESTORE_GRACE);
                vec!["restored disk 2".to_string()]
            },
            &mut || {
                order.borrow_mut().push("sweep");
                true
            },
            CLOSE_WAIT,
            CLOSE_RESTORE_GRACE,
        );
        assert_eq!(*order.borrow(), vec!["wait", "restore", "sweep"], "the folder is removed after the run's file is closed");
        assert_eq!(lines, vec!["restored disk 2".to_string()]);
    }

    #[test]
    fn a_run_still_going_after_the_bounded_wait_is_reported_and_its_folder_is_still_swept() {
        let swept = RefCell::new(0);
        let lines = close_sequence(
            &mut |_| false,
            &mut |_| Vec::new(),
            &mut || {
                *swept.borrow_mut() += 1;
                true
            },
            Duration::from_millis(1),
            Duration::from_millis(1),
        );
        assert_eq!(*swept.borrow(), 1, "the handler removes the folder itself when the run did not finish in time");
        assert!(lines.iter().any(|l| l.contains("did not finish")), "the user is told the run was still going: {lines:?}");
    }

    #[test]
    fn a_folder_kept_while_its_test_file_is_open_is_named_in_the_output() {
        // The run is still writing: its test file is open without delete sharing, so the sweep cannot remove the folder.
        let lines = close_sequence(&mut |_| true, &mut |_| Vec::new(), &mut || false, Duration::from_millis(1), Duration::from_millis(1));
        assert!(lines.iter().any(|l| l.contains("kept")), "a folder the sweep could not remove is named as kept: {lines:?}");
    }

    #[test]
    fn a_run_that_ended_needs_no_warning() {
        let lines = close_sequence(&mut |_| true, &mut |_| Vec::new(), &mut || true, Duration::from_millis(1), Duration::from_millis(1));
        assert!(lines.is_empty(), "no line when the run ended in time: {lines:?}");
    }

    #[test]
    fn the_wait_never_outlasts_its_budget_when_the_run_never_ends() {
        let end = RunEnd::new();
        let t0 = Instant::now();
        assert!(!end.wait_ended(Duration::from_millis(60)));
        let took = t0.elapsed();
        assert!(took >= Duration::from_millis(50) && took < Duration::from_secs(2), "bounded wait took {took:?}");
    }

    #[test]
    fn the_close_budgets_are_the_named_consts() {
        assert_eq!(CLOSE_WAIT, Duration::from_millis(1500));
        assert_eq!(CLOSE_RESTORE_GRACE, Duration::from_millis(2000));
    }

    #[test]
    fn the_handler_marks_ctrl_c_apart_from_the_console_close_events() {
        assert_eq!(hit_code(0), 2, "Ctrl+C");
        assert_eq!(hit_code(1), 15, "Ctrl+Break");
        assert_eq!(hit_code(2), 15, "close");
        assert_eq!(hit_code(5), 15, "logoff or shutdown");
    }

    #[test]
    fn a_close_event_stops_the_run_restores_then_sweeps_the_noted_roots_with_the_named_budget() {
        let end = RunEnd::new();
        end.mark_ended();
        let order = RefCell::new(Vec::<&'static str>::new());
        let roots = vec!["G:/mapio-tests".to_string()];
        let (ret, lines) = handle_console_event(
            2,
            false,
            &roots,
            &mut || order.borrow_mut().push("stop"),
            &end,
            &mut |d| {
                assert_eq!(d, CLOSE_RESTORE_GRACE, "the restore grace is the named budget");
                order.borrow_mut().push("restore");
                vec!["restored disk 2".to_string()]
            },
            &mut |r| {
                assert_eq!(r, roots.as_slice(), "the sweep gets the folders the run noted");
                order.borrow_mut().push("sweep");
                true
            },
        );
        assert_eq!(ret, 1, "a close event returns 1 to the system");
        assert_eq!(*order.borrow(), vec!["stop", "restore", "sweep"]);
        assert_eq!(lines, vec!["restored disk 2".to_string()]);
    }

    #[test]
    fn a_first_ctrl_c_only_stops_the_run_and_leaves_its_folder_to_the_run() {
        let end = RunEnd::new();
        let order = RefCell::new(Vec::<&'static str>::new());
        let (ret, lines) = handle_console_event(
            0,
            false,
            &[],
            &mut || order.borrow_mut().push("stop"),
            &end,
            &mut |_| {
                order.borrow_mut().push("restore");
                Vec::new()
            },
            &mut |_| {
                order.borrow_mut().push("sweep");
                true
            },
        );
        assert_eq!(ret, 1);
        assert_eq!(*order.borrow(), vec!["stop"], "the run restores its own disk when it returns");
        assert!(lines.is_empty());
    }

    #[test]
    fn a_second_ctrl_c_restores_and_sweeps_then_falls_through() {
        let end = RunEnd::new();
        end.mark_ended();
        let order = RefCell::new(Vec::<&'static str>::new());
        let (ret, _) = handle_console_event(
            0,
            true,
            &[],
            &mut || order.borrow_mut().push("stop"),
            &end,
            &mut |_| {
                order.borrow_mut().push("restore");
                Vec::new()
            },
            &mut |_| {
                order.borrow_mut().push("sweep");
                true
            },
        );
        assert_eq!(ret, 0, "a second Ctrl+C falls through to the system");
        assert_eq!(*order.borrow(), vec!["stop", "restore", "sweep"]);
    }

    #[test]
    fn marking_the_run_ended_from_another_thread_releases_the_wait() {
        let end = Arc::new(RunEnd::new());
        let e2 = end.clone();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            e2.mark_ended();
        });
        assert!(end.wait_ended(Duration::from_secs(5)));
        t.join().unwrap();
        assert!(end.wait_ended(Duration::ZERO), "an ended run stays ended");
    }
}
