//! SPRandom's queue driver. Accepted requests are always drained before their buffers can be freed.
use std::sync::atomic::{AtomicBool, Ordering};

#[allow(clippy::needless_range_loop)] // the index walks several slices in step; an iterator would hide that
pub fn drive(
    depth: usize,
    stop: &AtomicBool,
    mut next: impl FnMut() -> Option<u64>,
    mut submit: impl FnMut(usize, u64) -> Result<(), u32>,
    mut wait: impl FnMut() -> Vec<(usize, Result<u32, String>)>,
    mut record: impl FnMut(u64),
) -> Result<(), String> {
    let mut active = vec![false; depth];
    let mut error = None;
    for slot in 0..depth {
        if stop.load(Ordering::Relaxed) { break; }
        let Some(off) = next() else { break };
        match submit(slot, off) {
            Ok(()) => active[slot] = true,
            Err(code) => { error = Some(format!("SPRandom submit failed (error {code})")); break; }
        }
    }
    while active.iter().any(|v| *v) {
        for (slot, result) in wait() {
            // A completion must identify exactly one accepted request.
            if slot >= depth || !active[slot] {
                error.get_or_insert_with(|| "SPRandom received an unexpected completion".into());
                continue;
            }
            active[slot] = false;
            match result {
                Ok(bytes) => record(bytes as u64),
                Err(detail) => { error.get_or_insert_with(|| format!("SPRandom completion failed: {detail}")); }
            }
            if error.is_none() && !stop.load(Ordering::Relaxed) {
                if let Some(off) = next() {
                    match submit(slot, off) {
                        Ok(()) => active[slot] = true,
                        Err(code) => { error = Some(format!("SPRandom submit failed (error {code})")); }
                    }
                }
            }
        }
    }
    if let Some(e) = error { Err(e) }
    else if stop.load(Ordering::Relaxed) { Err("stopped".into()) }
    else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    #[test]
    fn submit_failure_drains_accepted_requests_and_does_not_report_success() {
        let queue = RefCell::new(Vec::new());
        let mut offsets = 0..8;
        let mut written = 0;
        let r = drive(4, &AtomicBool::new(false), || offsets.next(), |slot, _| {
            if slot == 2 { Err(5) } else { queue.borrow_mut().push((slot, Ok(4096))); Ok(()) }
        }, || std::mem::take(&mut *queue.borrow_mut()), |n| written += n);
        assert!(r.unwrap_err().contains("submit"));
        assert_eq!(written, 8192);
        assert!(queue.borrow().is_empty());
    }
    #[test]
    fn completion_failure_is_not_counted_and_remaining_requests_are_drained() {
        let queue = RefCell::new(Vec::new());
        let mut offsets = 0..4;
        let mut written = 0;
        let r = drive(4, &AtomicBool::new(false), || offsets.next(), |slot, _| {
            queue.borrow_mut().push((slot, if slot == 0 { Err("short transfer: 2048 of 4096 bytes".into()) } else { Ok(4096) })); Ok(())
        }, || std::mem::take(&mut *queue.borrow_mut()), |n| written += n);
        assert!(r.unwrap_err().contains("completion"));
        assert_eq!(written, 12288);
        assert!(queue.borrow().is_empty());
    }
    #[test]
    fn stop_during_initial_fill_drains_the_first_request() {
        let stop = AtomicBool::new(false);
        let queue = RefCell::new(Vec::new());
        let r = drive(4, &stop, || Some(0), |slot, _| {
            queue.borrow_mut().push((slot, Ok(4096))); stop.store(true, Ordering::Relaxed); Ok(())
        }, || std::mem::take(&mut *queue.borrow_mut()), |_| {});
        assert_eq!(r, Err("stopped".into()));
        assert!(queue.borrow().is_empty());
    }
}
