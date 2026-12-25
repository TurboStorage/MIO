//! Unit and fault-injection tests for `sys_unix.rs` (L1 io_uring, L2 raw safety, L3 F2/sweep/diskstats).
//! Compiled and executed on Unix/Linux (`cargo test --no-default-features --lib bench::sys::tests`).

use super::*;
use std::cell::Cell;
use std::collections::VecDeque;
use std::rc::Rc;

#[test]
fn own_process_times_skips_signed_proc_fields_before_utime_and_stime() {
    let stat = "123 (mapio-bench worker) S 1 2 3 0 -1 0 0 0 0 0 1234 56 0 0 20 0 1 0 999 0 0";
    assert_eq!(super::parse_proc_self_stat_times(stat), Some(1290));
    assert!(super::parse_proc_self_stat_times("123 (missing counters) S 1 2 3 0 -1").is_none());
}

// ---- MockUring backend for deterministic fault injection without kernel side effects ----

#[derive(Debug, Clone)]
struct MockSqe {
    user_data: u64,
    is_fsync: bool,
}

#[derive(Debug, Clone)]
enum SubmitOutcome {
    /// Kernel consumes all queued SQEs and immediately produces completions (res = len or 0 for fsync).
    OkCompleteAll,
    /// Kernel consumes `consume` SQEs (leaving the rest stranded in SQ) and returns `Err(errno)`.
    PartialErr { consume: usize, errno: i32 },
    /// Kernel consumes 0 SQEs and returns `Err(errno)` (e.g. ETIME, EINTR, EIO, EFAULT).
    Err(i32),
    /// Kernel consumes all queued SQEs and completes the first `n` of them at once (already done when reaped).
    OkCompleteFirst(usize),
}

struct MockUring {
    sq_cap: usize,
    sq: VecDeque<MockSqe>,
    kernel_ops: VecDeque<MockSqe>,
    cq: VecDeque<(u64, i32)>,
    submit_script: VecDeque<SubmitOutcome>,
    getevents_script: VecDeque<Result<usize, i32>>,
    fsync_result: i32,
    enter_calls: usize,
    cancel_calls: usize,
    auto_complete_on_getevents: bool,
    /// While > 0, `enter_getevents` returns Ok(0) without completing anything (a slow or erroring device).
    getevents_idle_polls: usize,
    /// When set, every `enter_getevents` fails with this errno (a ring that can no longer be waited on).
    getevents_always_err: Option<i32>,
    /// When set, every submit fails with this errno (e.g. ETIME forever: an fsync that never completes).
    submit_always_err: Option<i32>,
    /// Written on drop with the number of ops the (mock) kernel still held: ring closed under live DMA.
    kernel_ops_at_drop: Option<Rc<Cell<usize>>>,
    /// Each enter call in order: the `min_complete` it passed (0 for a submit-only enter) and the instant it was entered.
    enter_log: Vec<(u32, std::time::Instant)>,
}

impl Drop for MockUring {
    fn drop(&mut self) {
        if let Some(p) = &self.kernel_ops_at_drop {
            p.set(self.kernel_ops.len());
        }
    }
}

impl MockUring {
    fn new(sq_cap: usize) -> Self {
        Self {
            sq_cap,
            sq: VecDeque::new(),
            kernel_ops: VecDeque::new(),
            cq: VecDeque::new(),
            submit_script: VecDeque::new(),
            getevents_script: VecDeque::new(),
            fsync_result: 0,
            enter_calls: 0,
            cancel_calls: 0,
            auto_complete_on_getevents: true,
            getevents_idle_polls: 0,
            getevents_always_err: None,
            submit_always_err: None,
            kernel_ops_at_drop: None,
            enter_log: Vec::new(),
        }
    }

    fn complete_op(&mut self, op: MockSqe) {
        let res = if op.is_fsync { self.fsync_result } else { 4096 };
        self.cq.push_back((op.user_data, res));
    }

    fn run_submit(&mut self, wait_min: u32) -> Result<usize, i32> {
        self.enter_calls += 1;
        if let Some(e) = self.submit_always_err {
            return Err(e);
        }
        let action = self.submit_script.pop_front().unwrap_or(SubmitOutcome::OkCompleteAll);
        match action {
            SubmitOutcome::OkCompleteAll => {
                let n = self.sq.len();
                while let Some(op) = self.sq.pop_front() {
                    self.kernel_ops.push_back(op);
                }
                if wait_min > 0 {
                    while let Some(op) = self.kernel_ops.pop_front() {
                        self.complete_op(op);
                    }
                }
                Ok(n)
            }
            SubmitOutcome::PartialErr { consume, errno } => {
                for _ in 0..consume {
                    if let Some(op) = self.sq.pop_front() {
                        self.kernel_ops.push_back(op);
                    }
                }
                Err(errno)
            }
            SubmitOutcome::Err(errno) => Err(errno),
            SubmitOutcome::OkCompleteFirst(k) => {
                let n = self.sq.len();
                while let Some(op) = self.sq.pop_front() {
                    self.kernel_ops.push_back(op);
                }
                for _ in 0..k {
                    if let Some(op) = self.kernel_ops.pop_front() {
                        self.complete_op(op);
                    }
                }
                Ok(n)
            }
        }
    }
}

impl UringBackend for MockUring {
    fn sq_capacity(&self) -> usize {
        self.sq_cap
    }
    fn sq_space(&mut self) -> usize {
        self.sq_cap.saturating_sub(self.sq.len())
    }
    fn sq_unsubmitted(&mut self) -> usize {
        self.sq.len()
    }
    fn push_rw(&mut self, _fd: RawFd, _buf: *mut u8, _len: u32, _off: u64, _is_read: bool, user_data: u64) -> Result<(), ()> {
        if self.sq.len() >= self.sq_cap {
            return Err(());
        }
        self.sq.push_back(MockSqe { user_data, is_fsync: false });
        Ok(())
    }
    fn push_fsync(&mut self, _fd: RawFd, user_data: u64) -> Result<(), ()> {
        if self.sq.len() >= self.sq_cap {
            return Err(());
        }
        self.sq.push_back(MockSqe { user_data, is_fsync: true });
        Ok(())
    }
    fn submit(&mut self) -> Result<usize, i32> {
        self.enter_log.push((0, std::time::Instant::now()));
        self.run_submit(0)
    }
    fn submit_and_wait(&mut self, min_complete: u32, _ms: u32) -> Result<usize, i32> {
        self.enter_log.push((min_complete, std::time::Instant::now()));
        self.run_submit(min_complete)
    }
    fn reap_cqes(&mut self, out: &mut Vec<(u64, i32)>) {
        while let Some(item) = self.cq.pop_front() {
            out.push(item);
        }
    }
    fn cancel_all(&mut self) -> Result<bool, i32> {
        self.cancel_calls += 1;
        Ok(false)
    }
    fn enter_getevents(&mut self, _min_complete: u32, _ms: u32) -> Result<usize, i32> {
        self.enter_calls += 1;
        if let Some(e) = self.getevents_always_err {
            return Err(e);
        }
        if self.getevents_idle_polls > 0 {
            self.getevents_idle_polls -= 1;
            return Ok(0);
        }
        if let Some(res) = self.getevents_script.pop_front() {
            return res;
        }
        if self.auto_complete_on_getevents {
            if let Some(op) = self.kernel_ops.pop_front() {
                self.complete_op(op);
            }
        }
        Ok(0)
    }
}

#[test]
fn ring_depth_scales_with_qd_up_to_4096() {
    assert_eq!(ring_entries_for_qd(1), (16, 32));
    assert_eq!(ring_entries_for_qd(32), (32, 64));
    assert_eq!(ring_entries_for_qd(256), (256, 512));
    assert_eq!(ring_entries_for_qd(512), (512, 1024));
    assert_eq!(ring_entries_for_qd(1000), (1024, 2048));
    assert_eq!(ring_entries_for_qd(4096), (4096, 8192));
    assert_eq!(ring_entries_for_qd(9000), (16384, 32768), "no 4096 cap: the requested depth is the ring, and the kernel decides if it can make it");
    assert_eq!(ring_entries_for_qd(65_536), (65_536, 131_072));
}

#[test]
fn batched_submit_uses_one_enter_for_whole_qd_batch() {
    let mock = MockUring::new(64);
    let mut drv = RingDriver::with_backend(mock);
    let mut bufs: Vec<[u8; 4096]> = vec![[0u8; 4096]; 32];
    let mut slots: Vec<Box<Slot>> = bufs.iter_mut().map(|b| Slot::new(b.as_mut_ptr(), 4096)).collect();

    for (i, s) in slots.iter_mut().enumerate() {
        drv.queue_rw(s.as_mut(), (i as u64) * 4096, true).unwrap();
    }
    // Zero io_uring_enter calls while queuing all 32 SQEs.
    assert_eq!(drv.backend.as_ref().unwrap().enter_calls, 0);

    let mut done = Vec::new();
    drv.wait_with_fd(0, 32, &mut done, 100);
    assert_eq!(done.len(), 32, "all 32 requests completed");
    assert_eq!(drv.backend.as_ref().unwrap().enter_calls, 2, "one submit-only io_uring_enter for all 32 SQEs, then one wait enter");
    assert_eq!(drv.kernel_inflight_len(), 0);
    for &sp in &done {
        assert_eq!(outcome(unsafe { &*sp }), Ok(4096));
    }
}

#[test]
fn injected_submit_partial_failure_drains_without_strand_or_hang() {
    let mut mock = MockUring::new(16);
    // 2 of 4 SQEs consumed by kernel, 2 left stranded in SQ, submit returns EIO (5).
    mock.submit_script.push_back(SubmitOutcome::PartialErr { consume: 2, errno: libc::EIO });
    let mut drv = RingDriver::with_backend(mock);

    let mut bufs: Vec<[u8; 4096]> = vec![[0u8; 4096]; 4];
    let mut slots: Vec<Box<Slot>> = bufs.iter_mut().map(|b| Slot::new(b.as_mut_ptr(), 4096)).collect();
    for (i, s) in slots.iter_mut().enumerate() {
        drv.queue_rw(s.as_mut(), (i as u64) * 4096, false).unwrap();
    }

    let mut done = Vec::new();
    drv.wait_with_fd(0, 16, &mut done, 100);
    // Every single one of the 4 queued slots MUST be returned so worker inflight reaches 0 without hanging!
    assert_eq!(done.len(), 4, "all 4 slots accounted for (2 drained from kernel + 2 failed unsubmitted)");
    assert_eq!(drv.kernel_inflight_len(), 0, "no kernel DMA left in flight before buffers drop");
    assert!(drv.backend.is_none(), "poisoned ring dropped cleanly before returning unsubmitted slots");
    let errs: Vec<_> = done.iter().filter(|&&sp| outcome(unsafe { &*sp }).is_err()).collect();
    assert_eq!(errs.len(), 2, "the 2 unsubmitted slots report the EIO failure");
    // Further submissions must be refused immediately via sticky error.
    assert_eq!(drv.queue_rw(slots[0].as_mut(), 0, false), Err(libc::EIO as u32));
}

/// F1: a slot is only ever returned with its own CQE. A wait error must not make the driver drop the ring
/// and report in-flight slots failed while the kernel still holds their buffers.
#[test]
fn wait_error_never_returns_a_slot_without_its_cqe() {
    let probe = Rc::new(Cell::new(usize::MAX));
    let mut mock = MockUring::new(16);
    mock.kernel_ops_at_drop = Some(probe.clone());
    // Submit consumes both SQEs into the kernel, then reports EBADF; the first drain wait also fails.
    mock.submit_script.push_back(SubmitOutcome::PartialErr { consume: 2, errno: libc::EBADF });
    mock.getevents_script.push_back(Err(libc::EBADF));
    let mut drv = RingDriver::with_backend(mock);

    let mut bufs: Vec<[u8; 4096]> = vec![[0u8; 4096]; 2];
    let mut slots: Vec<Box<Slot>> = bufs.iter_mut().map(|b| Slot::new(b.as_mut_ptr(), 4096)).collect();
    for (i, s) in slots.iter_mut().enumerate() {
        drv.queue_rw(s.as_mut(), (i as u64) * 4096, true).unwrap();
    }

    let mut done = Vec::new();
    drv.wait_with_fd(0, 16, &mut done, 100);
    assert_eq!(done.len(), 2);
    for &sp in &done {
        // The mock kernel completes each op with 4096; a slot failed with -EBADF would mean no CQE was seen.
        assert_eq!(outcome(unsafe { &*sp }), Ok(4096), "slot must carry its real CQE result");
    }
    assert!(drv.backend.is_none(), "ring is released only after every op completed");
    assert_eq!(probe.get(), 0, "the kernel must hold no op when the ring is closed");
    assert!(!drv.leaked, "completion was proven, nothing to leak");
}

/// F1: the old bounded wait (200 empty polls) gave up on a slow device; the drain must wait on.
#[test]
fn drain_waits_past_the_old_bound_for_a_slow_device() {
    let probe = Rc::new(Cell::new(usize::MAX));
    let mut mock = MockUring::new(16);
    mock.kernel_ops_at_drop = Some(probe.clone());
    mock.submit_script.push_back(SubmitOutcome::PartialErr { consume: 2, errno: libc::EIO });
    mock.getevents_idle_polls = 1000;
    let mut drv = RingDriver::with_backend(mock);

    let mut bufs: Vec<[u8; 4096]> = vec![[0u8; 4096]; 2];
    let mut slots: Vec<Box<Slot>> = bufs.iter_mut().map(|b| Slot::new(b.as_mut_ptr(), 4096)).collect();
    for (i, s) in slots.iter_mut().enumerate() {
        drv.queue_rw(s.as_mut(), (i as u64) * 4096, false).unwrap();
    }
    let mut done = Vec::new();
    drv.wait_with_fd(0, 16, &mut done, 100);
    assert_eq!(done.len(), 2);
    for &sp in &done {
        assert_eq!(outcome(unsafe { &*sp }), Ok(4096));
    }
    assert_eq!(probe.get(), 0);
}

/// F1: when completion cannot be proven (the ring cannot be waited on), the slots are released only with the
/// buffer-leak flag raised, so the worker leaks its buffers instead of freeing memory the kernel may still use.
#[test]
fn unprovable_completion_raises_the_leak_flag() {
    let mut mock = MockUring::new(16);
    mock.auto_complete_on_getevents = false;
    mock.getevents_always_err = Some(libc::EBADF);
    mock.submit_script.push_back(SubmitOutcome::PartialErr { consume: 2, errno: libc::EBADF });
    let mut drv = RingDriver::with_backend(mock);
    drv.hard_error_grace = std::time::Duration::from_millis(30);

    let mut bufs: Vec<[u8; 4096]> = vec![[0u8; 4096]; 2];
    let mut slots: Vec<Box<Slot>> = bufs.iter_mut().map(|b| Slot::new(b.as_mut_ptr(), 4096)).collect();
    for (i, s) in slots.iter_mut().enumerate() {
        drv.queue_rw(s.as_mut(), (i as u64) * 4096, true).unwrap();
    }
    let mut done = Vec::new();
    drv.wait_with_fd(0, 16, &mut done, 100);
    assert_eq!(done.len(), 2, "the worker still has to be able to finish");
    assert!(drv.leaked, "no CQE was seen: the buffers must be leaked, not freed");
    assert!(drv.leak_flag().load(std::sync::atomic::Ordering::SeqCst));
    for &sp in &done {
        assert!(outcome(unsafe { &*sp }).is_err());
    }
}

/// N3: the leak decision belongs to one port. A ring that was closed without proof does not make every later,
/// healthy port leak its buffers; the process-wide counter only feeds the "restart MapIO" warning.
#[test]
fn leak_flag_is_per_driver() {
    use std::sync::atomic::Ordering;
    let mut bad_mock = MockUring::new(16);
    bad_mock.auto_complete_on_getevents = false;
    bad_mock.getevents_always_err = Some(libc::EBADF);
    bad_mock.submit_script.push_back(SubmitOutcome::PartialErr { consume: 1, errno: libc::EBADF });
    let mut bad = RingDriver::with_backend(bad_mock);
    bad.hard_error_grace = std::time::Duration::from_millis(30);
    let mut good = RingDriver::with_backend(MockUring::new(16));
    let (bad_flag, good_flag) = (bad.leak_flag(), good.leak_flag());

    let mut bufs: Vec<[u8; 4096]> = vec![[0u8; 4096]; 2];
    let mut slots: Vec<Box<Slot>> = bufs.iter_mut().map(|b| Slot::new(b.as_mut_ptr(), 4096)).collect();
    bad.queue_rw(slots[0].as_mut(), 0, true).unwrap();
    let mut done = Vec::new();
    bad.wait_with_fd(0, 16, &mut done, 100);
    assert!(bad_flag.load(Ordering::SeqCst), "the bad port must leak its buffers");
    assert!(!good_flag.load(Ordering::SeqCst), "a healthy port is not affected");
    good.queue_rw(slots[1].as_mut(), 4096, true).unwrap();
    good.wait_with_fd(0, 16, &mut done, 100);
    assert_eq!(done.len(), 1);
    assert!(!good_flag.load(Ordering::SeqCst));
}

/// N6: a slot whose CQE was already reaped during an fsync wait (deferred_done) is still listed in kernel_inflight
/// until it is delivered. A drain must deliver it first, not wait for a completion that was already consumed.
#[test]
fn drain_delivers_deferred_completions_instead_of_waiting_for_them() {
    let mut mock = MockUring::new(16);
    mock.auto_complete_on_getevents = false;
    mock.getevents_always_err = Some(libc::EBADF);
    let mut drv = RingDriver::with_backend(mock);
    drv.hard_error_grace = std::time::Duration::from_millis(30);
    let mut buf = [0u8; 4096];
    let mut slot = Slot::new(buf.as_mut_ptr(), 4096);
    let sp: *mut Slot = slot.as_mut();
    drv.kernel_inflight.push(sp);
    drv.deferred_done.push((sp, 4096));
    let mut out = Vec::new();
    drv.drain_and_fail(libc::ECANCELED, &mut out);
    assert!(!drv.leaked, "the completion had already been seen: nothing is unproven");
    assert_eq!(out, vec![sp]);
    assert_eq!(outcome(unsafe { &*sp }), Ok(4096), "delivered with its real result, not a fake error");
}

#[test]
fn wait_allows_etime_and_eintr_without_poisoning_ring() {
    let mut mock = MockUring::new(16);
    // Enter order: submit-only (consumes the SQE, EINTR is harmless there), then the blocking waits (ETIME, EINTR, complete).
    mock.submit_script.push_back(SubmitOutcome::PartialErr { consume: 1, errno: libc::EINTR });
    mock.submit_script.push_back(SubmitOutcome::Err(libc::ETIME));
    mock.submit_script.push_back(SubmitOutcome::Err(libc::EINTR));
    mock.submit_script.push_back(SubmitOutcome::OkCompleteAll);
    let mut drv = RingDriver::with_backend(mock);

    let mut buf = [0u8; 4096];
    let mut slot = Slot::new(buf.as_mut_ptr(), 4096);
    drv.queue_rw(slot.as_mut(), 0, true).unwrap();

    let mut done = Vec::new();
    drv.wait_with_fd(0, 16, &mut done, 10);
    assert!(done.is_empty(), "ETIME timeout yields 0 completions without poisoning");
    assert_eq!(drv.sticky_error, None);
    assert_eq!(drv.kernel_inflight_len(), 1);

    drv.wait_with_fd(0, 16, &mut done, 10);
    assert!(done.is_empty(), "EINTR yields 0 completions without poisoning");
    assert_eq!(drv.sticky_error, None);

    drv.wait_with_fd(0, 16, &mut done, 100);
    assert_eq!(done.len(), 1);
    assert_eq!(outcome(unsafe { &*done[0] }), Ok(4096));
}

#[test]
fn fsync_via_uring_propagates_error_and_preserves_concurrent_cqes() {
    let mut mock = MockUring::new(16);
    mock.fsync_result = -libc::EIO;
    let mut drv = RingDriver::with_backend(mock);

    let mut buf = [0u8; 4096];
    let mut slot = Slot::new(buf.as_mut_ptr(), 4096);
    // Simulate one in-flight read completing concurrently while fsync waits.
    drv.backend.as_mut().unwrap().cq.push_back((slot.as_mut() as *mut Slot as u64, 4096));
    drv.kernel_inflight.push(slot.as_mut() as *mut Slot);

    let res = drv.flush_uring(0);
    assert_eq!(res, Err(libc::EIO as u32), "IORING_OP_FSYNC failure must propagate");
    assert_eq!(drv.sticky_error, Some(libc::EIO as u32), "flush failure latches sticky error");
    // Next submit refuses immediately so worker fails the test.
    assert_eq!(drv.queue_rw(slot.as_mut(), 0, false), Err(libc::EIO as u32));
    // The concurrent CQE was preserved in deferred_done and is delivered on wait_with.
    let mut done = Vec::new();
    drv.wait_with_fd(0, 16, &mut done, 10);
    assert_eq!(done.len(), 1);
    assert_eq!(outcome(unsafe { &*done[0] }), Ok(4096));
}

/// The synchronous fallback (no io_uring) must take its accept stamp before the blocking pread/pwrite,
/// so its completion splits into queue time (slat) and device time (clat). Without the stamp, every fallback row was
/// all submit time and no device time.
#[test]
fn fallback_pread_takes_its_accept_stamp_before_the_syscall() {
    let Some(dir) = crate::bench::scratch_dir("mapio-fallback-accept") else { return };
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("fallback.bin");
    let (f, id) = create_new(&file, false, false).unwrap();
    f.set_len(4096 * 4).unwrap();
    drop(f);
    let port = open_async(&file, false, false, false, id).unwrap();
    port.state.borrow_mut().uring_available = false;
    let mut bufs: Vec<[u8; 4096]> = vec![[0u8; 4096]; 4];
    let mut slots: Vec<Box<Slot>> = bufs.iter_mut().map(|b| Slot::new(b.as_mut_ptr(), 4096)).collect();
    for (i, s) in slots.iter_mut().enumerate() {
        unsafe { submit(&port, s.as_mut(), (i as u64) * 4096, true).unwrap() };
    }
    let mut done = Vec::new();
    let mut batch = Vec::new();
    let mut ents = Entries::new(16);
    while done.len() < 4 {
        wait_with(&port, &mut ents, &mut batch, 100);
        assert!(!batch.is_empty(), "the fallback makes progress");
        done.extend(batch.iter().copied());
    }
    assert_eq!(done.len(), 4, "every fallback request completes");
    for &sp in &done {
        let s = unsafe { &*sp };
        let issued = s.issued.expect("the fallback takes an accept stamp before its syscall");
        assert!(issued >= s.start, "accepted after it was queued");
        assert!(issued <= std::time::Instant::now(), "accepted before the completion was reaped");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn live_io_uring_high_qd_512_on_temp_file() {
    let Some(dir) = crate::bench::scratch_dir("mapio-uring-qd512") else { return };
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("qd512.bin");
    let (f, id) = create_new(&file, false, false).unwrap();
    let total = 512u64 * 4096;
    f.set_len(total).unwrap();
    drop(f);

    if !probe_io_uring_available() {
        eprintln!("SKIP live_io_uring_high_qd_512: io_uring is blocked or too old here (seccomp, container or kernel < 5.11); nothing was proven");
        let _ = std::fs::remove_dir_all(&dir);
        return;
    }
    let port = open_async(&file, true, false, false, id).unwrap();
    let mut bufs: Vec<[u8; 4096]> = (0..512).map(|i| [(i & 0xFF) as u8; 4096]).collect();
    let mut slots: Vec<Box<Slot>> = bufs.iter_mut().map(|b| Slot::new(b.as_mut_ptr(), 4096)).collect();

    for (i, s) in slots.iter_mut().enumerate() {
        unsafe { submit(&port, s.as_mut(), (i as u64) * 4096, false).unwrap() };
    }
    let mut done = Vec::with_capacity(512);
    let mut completed = 0usize;
    let mut ents = Entries::new(512);
    while completed < 512 {
        wait_with(&port, &mut ents, &mut done, 1000);
        assert!(!done.is_empty(), "must make progress at QD 512");
        for &sp in &done {
            assert_eq!(outcome(unsafe { &*sp }), Ok(4096));
            completed += 1;
        }
    }
    assert_eq!(flush_result(&port), Ok(()));
    assert_ne!(uring_setup_mode(&port), RingSetupMode::Fallback, "the QD 512 run must have used io_uring, not pread/pwrite");
    assert_eq!(uring_state(&port), Some(true));
    drop(port);
    drop(slots);
    drop(bufs);
    let _ = std::fs::remove_dir_all(&dir);
}

#[repr(align(4096))]
struct Aligned4k([u8; 4096]);

/// N2: on a real DEFER_TASKRUN ring a completion only becomes visible once the task enters the kernel with
/// IORING_ENTER_GETEVENTS. The lookaside poll (ms == 0) must do that, so a read that finished while the worker slept
/// is returned by the very next poll. (O_DIRECT so the read really goes through the block layer, not inline.)
#[test]
fn n2_lookaside_poll_sees_a_completion_on_a_real_ring() {
    let Some(dir) = crate::bench::scratch_dir("mapio-uring-n2") else { return };
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("n2.bin");
    let (f, id) = create_new(&file, false, false).unwrap();
    f.set_len(2 * 4096).unwrap();
    drop(f);
    if !probe_io_uring_available() {
        eprintln!("SKIP n2: io_uring unavailable here; nothing was proven");
        let _ = std::fs::remove_dir_all(&dir);
        return;
    }
    let port = match open_async(&file, true, true, false, id) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("SKIP n2: O_DIRECT open failed ({e}); nothing was proven");
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
    };
    let mut bufs = vec![Aligned4k([0; 4096]), Aligned4k([0; 4096])];
    let mut slots: Vec<Box<Slot>> = bufs.iter_mut().map(|b| Slot::new(b.0.as_mut_ptr(), 4096)).collect();
    let mut ents = Entries::new(16);
    let mut done = Vec::new();
    // A blocking round creates the ring on this thread (as the worker would).
    unsafe { submit(&port, slots[0].as_mut(), 0, false).unwrap() };
    wait_with(&port, &mut ents, &mut done, 2000);
    assert_eq!(done.len(), 1);
    assert_eq!(outcome(unsafe { &*done[0] }), Ok(4096));
    eprintln!("n2: ring setup mode = {:?}", uring_setup_mode(&port));
    // Lookaside: the first poll submits; then the worker "does other work" while the device finishes.
    unsafe { submit(&port, slots[1].as_mut(), 4096, false).unwrap() };
    wait_with(&port, &mut ents, &mut done, 0);
    let mut got = done.len();
    std::thread::sleep(std::time::Duration::from_millis(50));
    wait_with(&port, &mut ents, &mut done, 0);
    got += done.len();
    assert_eq!(got, 1, "the completion that arrived during the sleep must be returned by a ms==0 poll");
    drop(port);
    drop(slots);
    drop(bufs);
    let _ = std::fs::remove_dir_all(&dir);
}

/// a port dropped while its ring state is borrowed cannot be drained, so its buffers must be treated as leaked.
#[test]
fn l9_port_dropped_while_state_is_borrowed_raises_the_leak_flag() {
    let Some(dir) = crate::bench::scratch_dir("mapio-l9") else { return };
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("l9.bin");
    let (f, id) = create_new(&file, false, false).unwrap();
    f.set_len(4096).unwrap();
    drop(f);
    let port = open_async(&file, true, false, false, id).unwrap();
    let flag = port.leak_flag();
    assert!(!flag.load(std::sync::atomic::Ordering::SeqCst));
    std::mem::forget(port.state.borrow_mut()); // leaves the RefCell borrowed for good
    drop(port);
    assert!(flag.load(std::sync::atomic::Ordering::SeqCst), "undrainable port: the owner must leak its memory");
    let _ = std::fs::remove_dir_all(&dir);
}

/// the Linux stub must not pretend to have locked anything.
#[test]
fn l5_lock_raw_target_volumes_stub_refuses() {
    assert!(lock_raw_target_volumes(0, "ANY").is_err());
}

// ---- Linux raw device identity, mountinfo/holders/swaps, ioctl, fd recheck, coordinator ----

fn raw_fixture(name: &str) -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/linux_raw")
        .join(name)
}

#[test]
fn l2_nvme0n1_and_nvme0n10_do_not_collide_and_never_fallback_to_ram() {
    let root = raw_fixture("nvme_collision");
    let sys_root = root.join("sys");
    let proc_root = root.join("proc");
    let dev_root = root.join("dev");

    // Real sysfs serial resolves /dev/nvme0n1, NEVER /dev/ram0.
    let dev0 = resolve_canonical_block_device(&sys_root, &dev_root, 0, Some("SERIAL_NVME0N1")).unwrap();
    assert_eq!(dev0.name, "nvme0n1");
    assert_eq!(dev0.dev_path, dev_root.join("nvme0n1"));
    assert_eq!((dev0.major, dev0.minor), (259, 0));
    assert_eq!(dev0.serial, "SERIAL_NVME0N1");

    // Wrong serial MUST fail, NEVER fall back to /dev/ram0.
    let mismatch = resolve_canonical_block_device(&sys_root, &dev_root, 0, Some("WRONG_SERIAL"));
    assert!(mismatch.is_err(), "serial mismatch must fail instead of falling back to /dev/ram0");

    // Missing nvme disk with real serial MUST NOT fall back to /dev/ram0.
    let missing = resolve_canonical_block_device(&sys_root, &dev_root, 9, Some("FIXTURE-RAW-SERIAL-01"));
    assert!(missing.is_err(), "missing nvme9n1 must not fall back to /dev/ram9");

    // nvme0n10 is mounted at `/`, but nvme0n1 MUST NOT match nvme0n10 (no prefix collision!).
    let audit0 = inspect_block_safety(&sys_root, &proc_root, &dev_root, &dev0).unwrap();
    assert!(!audit0.is_boot_system_paging, "nvme0n1 must not collide with nvme0n10 mounted at /");
    assert!(!audit0.has_formatted_volume, "unmounted clean nvme0n1 must not inherit nvme0n10 mount");

    // Inspecting nvme0n10 directly MUST flag it as boot/system and formatted.
    let dev10 = CanonicalBlockDev {
        name: "nvme0n10".into(),
        dev_path: dev_root.join("nvme0n10"),
        major: 259,
        minor: 10,
        serial: "SERIAL_NVME0N10".into(),
        model: "Sabrent Root SSD".into(),
    };
    let audit10 = inspect_block_safety(&sys_root, &proc_root, &dev_root, &dev10).unwrap();
    assert!(audit10.is_boot_system_paging, "nvme0n10 mounted at / must be flagged boot/system");
    assert!(audit10.has_formatted_volume);
}

#[test]
fn l2_dmcrypt_lvm_root_detected_via_recursive_holders_and_dm_name() {
    let root = raw_fixture("dmcrypt_lvm_root");
    let sys_root = root.join("sys");
    let proc_root = root.join("proc");
    let dev_root = root.join("dev");

    let dev = resolve_canonical_block_device(&sys_root, &dev_root, 0, Some("ROOT_E18_SER")).unwrap();
    let audit = inspect_block_safety(&sys_root, &proc_root, &dev_root, &dev).unwrap();
    assert!(audit.has_partitions, "partitions on nvme0n1 must be detected");
    assert!(audit.has_holders, "dm-0/dm-1/dm-2 holders must be detected");
    assert!(audit.is_boot_system_paging, "dm-crypt/LVM root via holders must flag boot/system/paging");
    assert!(audit.has_formatted_volume);
    assert!(audit.related_devnos.contains(&(253, 1)), "LVM root dm-1 (253:1) must be in holder graph");
    assert!(audit.related_devnos.contains(&(253, 2)), "LVM swap dm-2 (253:2) must be in holder graph");

    // Also verify Btrfs-style anonymous mountinfo devno (0:31) with /dev/mapper/<dm/name> source.
    let btrfs_mountinfo = "36 35 0:31 / / rw,relatime shared:1 - btrfs /dev/mapper/ubuntu--vg-ubuntu--lv rw\n";
    let btrfs_audit = inspect_block_safety_with_proc_text(&sys_root, &dev_root, &dev, btrfs_mountinfo, "").unwrap();
    assert!(btrfs_audit.is_boot_system_paging, "Btrfs on dm-crypt/LVM root must be caught via dm/name");
}

#[test]
fn l2_swap_partition_and_swapfile_detected_as_paging() {
    let root = raw_fixture("swap_partition");
    let sys_root = root.join("sys");
    let proc_root = root.join("proc");
    let dev_root = root.join("dev");

    let dev = resolve_canonical_block_device(&sys_root, &dev_root, 1, Some("DATA_SWAP_SER")).unwrap();
    let audit = inspect_block_safety(&sys_root, &proc_root, &dev_root, &dev).unwrap();
    assert!(audit.is_boot_system_paging, "swap partition on nvme1n1p1 must set is_boot_system_paging");
    assert!(audit.has_formatted_volume);

    // Swap file living on a mounted non-root filesystem backed by our disk must also set paging.
    let mountinfo = "40 29 259:17 / /mnt/data rw,relatime - ext4 /dev/nvme1n1p1 rw\n";
    let swaps = "Filename\tType\tSize\tUsed\tPriority\n/mnt/data/swapfile\tfile\t1048572\t0\t-2\n";
    let sf_audit = inspect_block_safety_with_proc_text(&sys_root, &dev_root, &dev, mountinfo, swaps).unwrap();
    assert!(sf_audit.is_boot_system_paging, "swap file on mounted partition of this disk must set paging");
}

#[test]
fn l2_ioctl_errors_and_invalid_geometry_are_refused() {
    assert_eq!(validate_ioctl_geometry(0, 1 << 30, 0, 512), Ok((1 << 30, 512)));
    assert_eq!(validate_ioctl_geometry(0, 1 << 30, 0, 4096), Ok((1 << 30, 4096)));
    assert!(validate_ioctl_geometry(-1, 1 << 30, 0, 512).is_err(), "BLKGETSIZE64 ioctl error must fail");
    assert!(validate_ioctl_geometry(0, 1 << 30, -1, 512).is_err(), "BLKSSZGET ioctl error must fail");
    assert!(validate_ioctl_geometry(0, 0, 0, 512).is_err(), "zero disk size must fail");
    assert!(validate_ioctl_geometry(0, 1 << 30, 0, 0).is_err(), "zero sector size must fail");
    assert!(validate_ioctl_geometry(0, 1 << 30, 0, 300).is_err(), "non-power-of-2 sector size must fail");
}

#[test]
fn l2_opened_fd_rdev_and_serial_recheck_catches_toctou_and_mismatch() {
    let root = raw_fixture("nvme_collision");
    let sys_root = root.join("sys");
    let dev_root = root.join("dev");
    let dev0 = resolve_canonical_block_device(&sys_root, &dev_root, 0, Some("SERIAL_NVME0N1")).unwrap();

    // Exact match passes.
    assert!(verify_opened_fd_identity(&sys_root, &dev0, true, 259, 0, "SERIAL_NVME0N1").is_ok());
    // Non-block-device refused.
    assert!(verify_opened_fd_identity(&sys_root, &dev0, false, 259, 0, "SERIAL_NVME0N1").is_err());
    // rdev swapped to nvme0n10 (259:10) refused.
    assert!(verify_opened_fd_identity(&sys_root, &dev0, true, 259, 10, "SERIAL_NVME0N1").is_err());
    // Serial mismatch on re-read refused.
    assert!(verify_opened_fd_identity(&sys_root, &dev0, true, 259, 0, "DIFFERENT_SERIAL").is_err());
}

#[test]
fn l2_coordinator_exclusive_handle_allows_multi_worker_shared_opens() {
    let Some(dir) = crate::bench::scratch_dir("mapio-coord-excl") else { return };
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let fpath = dir.join("fake_block.img");
    std::fs::write(&fpath, [0u8; 4096]).unwrap();

    // Coordinator acquires ONE exclusive handle; second coordinator attempt fails while held;
    // multiple worker shared opens succeed concurrently without colliding.
    let coord = acquire_coordinator_handle(&fpath, false).expect("first coordinator succeeds");
    assert!(acquire_coordinator_handle(&fpath, false).is_err(), "second concurrent coordinator must fail");
    let w1 = OpenOptions::new().read(true).open(&fpath).expect("worker 1 shared open succeeds");
    let w2 = OpenOptions::new().read(true).open(&fpath).expect("worker 2 shared open succeeds");
    drop(w1);
    drop(w2);
    drop(coord);
    // Once coordinator drops, another coordinator can acquire again.
    let coord2 = acquire_coordinator_handle(&fpath, false).expect("coordinator succeeds after drop");
    drop(coord2);
    let _ = std::fs::remove_dir_all(&dir);
}

fn clean_gate_info() -> PhysicalGateInfo {
    PhysicalGateInfo {
        disk_number: 1,
        model: "E18".into(),
        serial: "FIXTURE-RAW-SERIAL-01".into(),
        size: 2 << 40,
        sector_size: 4096,
        logical_sector_size: 512,
        physical_sector_size: 4096,
        is_boot_system_paging: false,
        has_formatted_volume: false,
    }
}

/// The gate info the runner would build from a real audit.
fn gate_info_from_audit(a: &BlockSafetyAudit) -> PhysicalGateInfo {
    PhysicalGateInfo { is_boot_system_paging: a.is_boot_system_paging, has_formatted_volume: a.has_formatted_volume, ..clean_gate_info() }
}

#[allow(clippy::assertions_on_constants)] // the constant is asserted on purpose; a change to it must fail here
#[test]
fn l2_raw_reads_are_gated_by_identity_and_idle_state() {
    use super::super::{check_raw_gate, check_raw_gate_with, LINUX_RAW_READS_ENABLED};
    let clean = clean_gate_info();
    let ser = "FIXTURE-RAW-SERIAL-01";
    // The gate accepts a clean, matching, idle disk and refuses unsafe targets.
    assert!(LINUX_RAW_READS_ENABLED, "Linux raw reads are on; the gates below are what refuse");
    assert!(check_raw_gate(&clean, false, ser, None).is_ok());
    assert!(check_raw_gate_with(&clean, false, ser, None, true).is_ok());
    assert!(check_raw_gate_with(&clean, false, "OTHER", None, true).is_err(), "serial mismatch");
    assert!(check_raw_gate_with(&PhysicalGateInfo { serial: String::new(), ..clean.clone() }, false, "", None, true).is_err(), "unknown serial");
    assert!(check_raw_gate_with(&PhysicalGateInfo { is_boot_system_paging: true, ..clean.clone() }, false, ser, None, true).is_err(), "boot/system/swap refused");
    assert!(check_raw_gate_with(&PhysicalGateInfo { has_formatted_volume: true, ..clean.clone() }, false, ser, None, true).is_err(), "mounted/holder/partitioned disks are refused for reads");
    // The switch passed in as off still refuses (the test seam keeps the old switch testable).
    assert!(check_raw_gate_with(&clean, false, ser, None, false).is_err(), "switch off refuses");
}

#[test]
fn l2_reads_refuse_a_data_disk_mounted_outside_the_old_system_mount_list() {
    use super::super::check_raw_gate_with;
    let root = raw_fixture("nvme_collision");
    let (sys_root, dev_root) = (root.join("sys"), root.join("dev"));
    let dev0 = resolve_canonical_block_device(&sys_root, &dev_root, 0, Some("SERIAL_NVME0N1")).unwrap();
    // F2: /home is not in is_system_mount_point, so the old read gate let this disk through once enabled.
    let mountinfo = "40 29 259:0 / /home rw,relatime - ext4 /dev/nvme0n1 rw\n";
    let audit = inspect_block_safety_with_proc_text(&sys_root, &dev_root, &dev0, mountinfo, "").unwrap();
    assert!(audit.mounted);
    assert!(!audit.is_boot_system_paging, "/home is not a system mount: the old test saw nothing wrong");
    let info = gate_info_from_audit(&audit);
    assert!(check_raw_gate_with(&info, false, &info.serial, None, true).is_err(), "a mounted disk must be refused for reads");
    // The same disk with nothing mounted is fine.
    let idle = inspect_block_safety_with_proc_text(&sys_root, &dev_root, &dev0, "", "").unwrap();
    let info = gate_info_from_audit(&idle);
    assert!(check_raw_gate_with(&info, false, &info.serial, None, true).is_ok());
    // Holder-backed (dm-crypt/LVM) disk is refused too.
    let r2 = raw_fixture("dmcrypt_lvm_root");
    let dev = resolve_canonical_block_device(&r2.join("sys"), &r2.join("dev"), 0, Some("ROOT_E18_SER")).unwrap();
    let a2 = inspect_block_safety_with_proc_text(&r2.join("sys"), &r2.join("dev"), &dev, "", "").unwrap();
    assert!(a2.has_holders);
    let info = gate_info_from_audit(&a2);
    assert!(check_raw_gate_with(&info, false, &info.serial, None, true).is_err(), "holder-backed disk refused for reads");
}

/// `disk_number` is the controller instance; the namespace is not always 1, and the sysfs serial belongs to
/// the controller, so it cannot tell two namespaces of one drive apart. One namespace resolves (whatever its id);
/// several namespaces under one controller serial are refused instead of guessing; nvme4n1 never matches nvme4n10.
#[test]
fn f10_namespaces_resolve_by_controller_and_refuse_when_ambiguous() {
    let root = raw_fixture("nvme_multi_ns");
    let (sys_root, dev_root) = (root.join("sys"), root.join("dev"));
    // A drive whose only namespace is 2 (nvme3n2) used to fail with "no canonical block device".
    let d3 = resolve_canonical_block_device(&sys_root, &dev_root, 3, Some("CTRL3_SERIAL")).unwrap();
    assert_eq!(d3.name, "nvme3n2");
    assert_eq!((d3.major, d3.minor), (259, 20));
    // Two namespaces behind one controller serial: the serial cannot say which, so refuse.
    let e = resolve_canonical_block_device(&sys_root, &dev_root, 2, Some("CTRL2_SERIAL")).unwrap_err();
    assert!(e.contains("namespace"), "message should name the problem: {e}");
    assert!(resolve_canonical_block_device(&sys_root, &dev_root, 2, None).is_err(), "no serial and two namespaces: refuse");
    // Wrong serial still fails, namespaces or not.
    assert!(resolve_canonical_block_device(&sys_root, &dev_root, 3, Some("CTRL2_SERIAL")).is_err());
    // nvme4n1 and nvme4n10 are both controller 4's namespaces (same serial): ambiguous, never prefix-confused.
    assert!(resolve_canonical_block_device(&sys_root, &dev_root, 4, Some("CTRL4_SERIAL")).is_err());
    // Controller 1 has no namespaces here: nvme10n1 style names must not match `nvme1n`.
    assert!(resolve_canonical_block_device(&sys_root, &dev_root, 1, Some("CTRL2_SERIAL")).is_err());
}

/// RC-18: with NVMe multipath on, the block name `nvme{S}n{M}` uses the subsystem instance S, not the controller
/// instance. Controller 1 sits in nvme-subsys0, so its namespace is nvme0n1 and controller 0 has none here.
#[test]
fn rc18_multipath_on_uses_the_subsystem_number_for_block_names() {
    let root = raw_fixture("nvme_mpath_subsys");
    let (sys_root, dev_root) = (root.join("sys"), root.join("dev"));
    let d = resolve_canonical_block_device(&sys_root, &dev_root, 1, Some("MP_SERIAL")).unwrap();
    assert_eq!(d.name, "nvme0n1");
    assert_eq!(d.dev_path, dev_root.join("nvme0n1"));
    assert!(resolve_canonical_block_device(&sys_root, &dev_root, 1, Some("WRONG_SERIAL")).is_err());
    // Controller 0 is not in this topology: nvme0n1 belongs to subsystem 0, not to a controller 0 namespace.
    assert!(resolve_canonical_block_device(&sys_root, &dev_root, 0, Some("MP_SERIAL")).is_err());
}

/// RC-18: two controllers in one subsystem share every namespace, so a controller number cannot pick one. Refuse.
#[test]
fn rc18_two_controllers_on_one_subsystem_are_refused_as_ambiguous() {
    let root = raw_fixture("nvme_mpath_two_ctrl");
    let (sys_root, dev_root) = (root.join("sys"), root.join("dev"));
    for ctrl in [1, 2] {
        let e = resolve_canonical_block_device(&sys_root, &dev_root, ctrl, Some("TWO_SERIAL")).unwrap_err();
        assert!(e.contains("ambiguous"), "controller {ctrl} must be refused as ambiguous: {e}");
    }
    assert!(resolve_canonical_block_device(&sys_root, &dev_root, 1, None).is_err());
}

/// RC-18: with multipath off, block names use the controller number even when its subsystem number differs.
#[test]
fn rc18_multipath_off_uses_the_controller_number() {
    let root = raw_fixture("nvme_nomp_subsys");
    let (sys_root, dev_root) = (root.join("sys"), root.join("dev"));
    let d = resolve_canonical_block_device(&sys_root, &dev_root, 2, Some("NOMP_SERIAL")).unwrap();
    assert_eq!(d.name, "nvme2n1");
    assert_eq!((d.major, d.minor), (259, 8));
    // nvme0n1 (controller 0, another serial) must not answer for controller 2 or the other way round.
    assert!(resolve_canonical_block_device(&sys_root, &dev_root, 2, Some("OTHER_SERIAL")).is_err());
    assert!(resolve_canonical_block_device(&sys_root, &dev_root, 0, Some("NOMP_SERIAL")).is_err());
}

/// RC-18: one controller with two namespaces under multipath: refuse, and never pick a decoy namespace of another
/// subsystem (nvme3n1) that shares the controller's number.
#[test]
fn rc18_multipath_multiple_namespaces_refuse_and_ignore_decoys() {
    let root = raw_fixture("nvme_mpath_multi_ns");
    let (sys_root, dev_root) = (root.join("sys"), root.join("dev"));
    let e = resolve_canonical_block_device(&sys_root, &dev_root, 3, Some("C3_SERIAL")).unwrap_err();
    assert!(e.contains("namespaces"), "two namespaces must be refused: {e}");
    assert!(resolve_canonical_block_device(&sys_root, &dev_root, 3, None).is_err());
    assert!(resolve_canonical_block_device(&sys_root, &dev_root, 3, Some("DECOY_SERIAL")).is_err());
}

/// on a host with NVMe controllers in sysfs, a /dev/ramN target whose N is not a controller
/// number must still reach the ram fallback. Controller 0 is absent here, so only /dev/ram0 can answer for disk 0,
/// and the serial check still refuses a real serial it cannot match.
#[test]
fn review_ram_fallback_stays_reachable_when_nvme_topology_exists() {
    let root = raw_fixture("ram_nvme_topology");
    let (sys_root, dev_root) = (root.join("sys"), root.join("dev"));
    let ram = resolve_canonical_block_device(&sys_root, &dev_root, 0, Some("/dev/ram0")).unwrap();
    assert_eq!(ram.name, "ram0");
    assert_eq!(ram.serial, "/dev/ram0");
    assert!(resolve_canonical_block_device(&sys_root, &dev_root, 0, Some("NVME1_SERIAL")).is_err(), "a real serial must not fall back to ram");
    let d1 = resolve_canonical_block_device(&sys_root, &dev_root, 1, Some("NVME1_SERIAL")).unwrap();
    assert_eq!(d1.name, "nvme1n1");
}

// ---- E-RAW: Linux raw writes behind the same gates as Windows (ERASE confirmation, idle disk, coordinator O_EXCL hold) ----

/// Gate info for the disk `a` describes, with the serial the caller expects (the audit carries no serial).
fn write_gate_info(a: &BlockSafetyAudit, serial: &str) -> PhysicalGateInfo {
    PhysicalGateInfo { serial: serial.into(), ..gate_info_from_audit(a) }
}

/// A regular file under MAPIO_TEST_DIR standing in for a block device, with a `CanonicalBlockDev` that names it.
/// Nothing here opens a /dev node: the coordinator and the open flags only ever see this scratch file.
fn scratch_block_stand_in(tag: &str) -> Option<(std::path::PathBuf, CanonicalBlockDev)> {
    let dir = crate::bench::scratch_dir(tag)?;
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("nvme0n1");
    std::fs::write(&path, [0u8; 4096]).unwrap();
    let dev = CanonicalBlockDev {
        name: "nvme0n1".into(),
        dev_path: path,
        major: 259,
        minor: 0,
        serial: "SERIAL_NVME0N1".into(),
        model: "Test E18".into(),
    };
    Some((dir, dev))
}

#[test]
fn ep_raw_write_gate_refuses_without_the_erase_confirmation() {
    use super::super::check_raw_gate_with;
    let ser = "FIXTURE-RAW-SERIAL-01";
    let e = check_raw_gate_with(&clean_gate_info(), true, ser, None, true).unwrap_err();
    assert!(e.contains("need the ERASE confirmation"), "no ERASE confirmation must be refused: {e}");
}

#[test]
fn ep_raw_write_gate_refuses_a_wrong_erase_confirmation() {
    use super::super::check_raw_gate_with;
    let ser = "FIXTURE-RAW-SERIAL-01";
    let e = check_raw_gate_with(&clean_gate_info(), true, ser, Some("WRONG"), true).unwrap_err();
    assert!(e.contains("need the ERASE confirmation"), "a wrong ERASE confirmation must be refused: {e}");
}

#[test]
fn ep_raw_write_gate_allows_a_clean_matching_disk_with_the_erase_confirmation() {
    use super::super::check_raw_gate_with;
    let ser = "FIXTURE-RAW-SERIAL-01";
    assert!(check_raw_gate_with(&clean_gate_info(), true, ser, Some("ERASE"), true).is_ok());
    assert!(check_raw_gate_with(&clean_gate_info(), true, ser, Some("erase"), true).is_err(), "the ERASE confirmation must be exact");
}

#[test]
fn ep_raw_write_gate_refuses_a_mounted_disk_by_name() {
    use super::super::check_raw_gate_with;
    let root = raw_fixture("nvme_collision");
    let (sys_root, dev_root) = (root.join("sys"), root.join("dev"));
    let dev0 = resolve_canonical_block_device(&sys_root, &dev_root, 0, Some("SERIAL_NVME0N1")).unwrap();
    let mountinfo = "40 29 259:0 / /data rw,relatime - ext4 /dev/nvme0n1 rw\n";
    let a = inspect_block_safety_with_proc_text(&sys_root, &dev_root, &dev0, mountinfo, "").unwrap();
    assert!(a.mounted, "fixture must mount nvme0n1 at /data");
    let ser = "SERIAL_NVME0N1";
    let e = check_raw_gate_with(&write_gate_info(&a, ser), true, ser, Some(ser), true).unwrap_err();
    assert!(e.contains("mounted"), "a mounted disk must be refused for writes: {e}");
}

/// E-RAW: each refusal in the open plan names its own reason; no refusal is a generic "in use".
#[test]
fn ep_raw_write_plan_refuses_each_in_use_condition_with_its_own_reason() {
    let Some((dir, dev)) = scratch_block_stand_in("mapio-ep-raw-refusals") else { return };
    let mounted = BlockSafetyAudit { mounted: true, has_formatted_volume: true, ..Default::default() };
    let holders = BlockSafetyAudit { has_holders: true, has_formatted_volume: true, ..Default::default() };
    let parts = BlockSafetyAudit { has_partitions: true, has_formatted_volume: true, ..Default::default() };
    let boot_or_swap = BlockSafetyAudit { is_boot_system_paging: true, has_formatted_volume: true, mounted: true, ..Default::default() };
    let clean = BlockSafetyAudit::default();

    let e = plan_open_with_audit(&dev, &mounted, true, true, false).unwrap_err().to_string();
    assert!(e.contains("mounted"), "{e}");
    let e = plan_open_with_audit(&dev, &holders, true, true, false).unwrap_err().to_string();
    assert!(e.contains("holders"), "{e}");
    let e = plan_open_with_audit(&dev, &parts, true, true, false).unwrap_err().to_string();
    assert!(e.contains("partitions"), "{e}");
    let e = plan_open_with_audit(&dev, &boot_or_swap, true, true, false).unwrap_err().to_string();
    assert!(e.contains("boot") && e.contains("swap"), "boot/system/swap must be named: {e}");
    let e = plan_open_with_audit(&dev, &clean, true, false, false).unwrap_err().to_string();
    assert!(e.contains("O_DIRECT"), "a buffered raw write must be refused, not opened buffered: {e}");
    // Writes need the coordinator's O_EXCL hold; with none, a clean disk is still refused.
    let e = plan_open_with_audit(&dev, &clean, true, true, false).unwrap_err().to_string();
    assert!(e.contains("coordinator"), "no coordinator hold must be refused: {e}");
    // Reads need the coordinator hold as well (see ep_raw_read_plan_needs_the_coordinator_hold_too).
    assert!(plan_open_with_audit(&dev, &clean, false, true, false).is_err(), "clean read without the hold: refused");
    let _ = std::fs::remove_dir_all(&dir);
}

/// E-RAW: the allowed write plan builds O_DIRECT and read-write flags, and the planned flags really open a regular
/// file read-write with direct I/O. The write open is only planned while the coordinator holds O_EXCL (or flock here).
#[test]
fn ep_raw_write_plan_builds_direct_write_flags_only_while_the_coordinator_holds_the_device() {
    let Some((dir, dev)) = scratch_block_stand_in("mapio-ep-raw-flags") else { return };
    let clean = BlockSafetyAudit::default();
    assert!(plan_open_with_audit(&dev, &clean, true, true, false).is_err(), "no hold yet: refused");
    // The coordinator's real O_EXCL branch (on a regular scratch file: O_EXCL without O_CREAT opens it on Linux).
    let coord = acquire_coordinator_handle(&dev.dev_path, true).expect("coordinator takes the hold with O_EXCL");
    let plan = plan_open_with_audit(&dev, &clean, true, true, false).expect("write planned under the hold");
    assert!(plan.write, "write access");
    assert_ne!(plan.extra_flags & libc::O_DIRECT, 0, "O_DIRECT for raw writes");
    assert_eq!(plan.extra_flags & libc::O_EXCL, 0, "worker fds never take O_EXCL");
    // The planned flags really open the scratch file read-write with direct I/O. A filesystem that refuses O_DIRECT fails
    // this test on purpose: MAPIO_TEST_DIR must be one that supports it.
    let f = OpenOptions::new()
        .read(true)
        .write(plan.write)
        .custom_flags(plan.extra_flags)
        .open(&plan.dev.dev_path)
        .expect("the planned write flags open the scratch file (O_DIRECT supported by MAPIO_TEST_DIR)");
    let fl = unsafe { libc::fcntl(f.as_raw_fd(), libc::F_GETFL) };
    assert_eq!(fl & libc::O_ACCMODE, libc::O_RDWR, "read-write access");
    assert_ne!(fl & libc::O_DIRECT, 0, "O_DIRECT set on the open file");
    drop(f);
    drop(coord);
    assert!(plan_open_with_audit(&dev, &clean, true, true, false).is_err(), "hold released: refused again");
    let _ = std::fs::remove_dir_all(&dir);
}

/// raw reads of a disk need the coordinator's hold too, as writes do. Without it a read plan is refused;
/// under the hold it is planned.
#[test]
fn ep_raw_read_plan_needs_the_coordinator_hold_too() {
    let Some((dir, dev)) = scratch_block_stand_in("mapio-ep-raw-read-hold") else { return };
    let clean = BlockSafetyAudit::default();
    let e = plan_open_with_audit(&dev, &clean, false, true, false).unwrap_err().to_string();
    assert!(e.contains("coordinator"), "a raw read with no coordinator hold is refused by name: {e}");
    let coord = acquire_coordinator_handle(&dev.dev_path, true).expect("coordinator takes the hold");
    let plan = plan_open_with_audit(&dev, &clean, false, true, false).expect("read planned under the hold");
    assert!(!plan.write, "read access only");
    drop(coord);
    assert!(plan_open_with_audit(&dev, &clean, false, true, false).is_err(), "hold released: read refused again");
    let _ = std::fs::remove_dir_all(&dir);
}

/// E-RAW: the production planner refuses an unknown disk for writes before any open, on fixtures only.
#[test]
fn ep_raw_write_plan_from_fixture_roots_refuses_wrong_serial_and_missing_disks() {
    let root = raw_fixture("nvme_collision");
    let (sys_root, proc_root, dev_root) = (root.join("sys"), root.join("proc"), root.join("dev"));
    // Each refusal is checked by its reason, not just by `is_err`.
    let e = plan_raw_open_in(&sys_root, &proc_root, &dev_root, 0, true, true, false, "WRONG_SERIAL").unwrap_err().to_string();
    assert!(e.contains("serial mismatch") && e.contains("nvme0n1") && e.contains("WRONG_SERIAL"), "wrong serial refused by name: {e}");
    let e = plan_raw_open_in(&sys_root, &proc_root, &dev_root, 9, true, true, false, "FIXTURE-RAW-SERIAL-01").unwrap_err().to_string();
    assert!(e.contains("No canonical block device found for disk 9"), "a missing disk is named as missing: {e}");
    // nvme0n10 (mounted at /) must never stand in for nvme0n1 (no prefix collision). Its own serial names nvme0n10, so the
    // planner resolves nvme0n10 and refuses it as the boot disk; it is never planned as nvme0n1.
    let e = plan_raw_open_in(&sys_root, &proc_root, &dev_root, 0, true, true, false, "SERIAL_NVME0N10").unwrap_err().to_string();
    assert!(e.contains("nvme0n10") && e.contains("boot"), "the serial names nvme0n10 and the boot refusal names it: {e}");
    // The right serial with the write planned and no coordinator hold is refused for the hold, not for anything else.
    let e = plan_raw_open_in(&sys_root, &proc_root, &dev_root, 0, true, true, false, "SERIAL_NVME0N1").unwrap_err().to_string();
    assert!(e.contains("coordinator"), "no hold on the fixture disk: {e}");
}

/// a raw target is named by its serial. An empty or blank serial is no identity, so it is refused
/// rather than read as "any namespace" (nvme3n2 is the only namespace of controller 3 in this fixture).
#[test]
fn ep_raw_an_empty_serial_never_selects_a_disk() {
    let root = raw_fixture("nvme_multi_ns");
    let (sys_root, dev_root) = (root.join("sys"), root.join("dev"));
    assert!(resolve_canonical_block_device(&sys_root, &dev_root, 3, Some("CTRL3_SERIAL")).is_ok(), "control: the serial resolves");
    let e = resolve_canonical_block_device(&sys_root, &dev_root, 3, Some("   ")).unwrap_err();
    assert!(e.contains("serial"), "a blank serial is refused by name: {e}");
    assert!(resolve_canonical_block_device(&sys_root, &dev_root, 3, Some("")).is_err(), "an empty serial is refused");
}

/// Serials compare through the one serial rule (`normalize_serial`: whitespace, `_` and `-` dropped, trailing dots dropped,
/// ASCII upper-cased), then whole. Two serials are the same disk only when their normalised forms are equal: a prefix or a
/// longer serial is a different disk, and a serial that normalises to nothing never matches.
#[test]
fn ep_raw_serials_compare_whole_after_the_one_serial_rule() {
    assert!(same_serial(" SERIAL_NVME0N1 ", "serial_nvme0n1"), "trimmed, `_` dropped and case-folded: the same serial");
    assert!(same_serial("SERIAL NVME", "SERIALNVME"), "interior whitespace is dropped by the rule, so these normalise alike");
    assert!(same_serial("SERIAL-NVME0N1.", "SERIALNVME0N1"), "`-` and a trailing dot are dropped by the rule");
    assert!(!same_serial("SERIAL_NVME0", "SERIAL_NVME0N1"), "a prefix is not the disk");
    assert!(!same_serial("SERIAL_NVME0N1X", "SERIAL_NVME0N1"), "a longer serial is not the disk");
    assert!(!same_serial("", "SERIAL_NVME0N1"), "an empty serial never matches");
    assert!(!same_serial("", ""), "two empty serials never match each other");
    assert!(!same_serial(" _- ", " _- "), "a serial that normalises to nothing never matches");
    assert_eq!(super::super::offline::norm_serial(" ab "), "AB", "trimmed and upper-cased by the rule");
    assert_eq!(super::super::offline::norm_serial("a_b-c"), "ABC", "`_` and `-` are dropped by the rule");
}

/// F7: the opened fd is compared with the serial the caller asked for, not with the serial just read from sysfs.
#[test]
fn l2_fd_check_uses_the_expected_serial_not_the_resolved_one() {
    let root = raw_fixture("nvme_collision");
    let (sys_root, dev_root) = (root.join("sys"), root.join("dev"));
    let dev0 = resolve_canonical_block_device(&sys_root, &dev_root, 0, Some("SERIAL_NVME0N1")).unwrap();
    assert!(verify_opened_fd_identity(&sys_root, &dev0, true, 259, 0, "SERIAL_NVME0N1").is_ok());
    assert!(verify_opened_fd_identity(&sys_root, &dev0, true, 259, 0, "SOME_OTHER_DISK").is_err());
    // lock_and_dismount_volumes_for resolves with the expected serial, so a wrong one fails before any open.
    assert!(resolve_canonical_block_device(&sys_root, &dev_root, 0, Some("SOME_OTHER_DISK")).is_err());
}

/// when a worker's I/O could not be proven finished, the coordinator's O_EXCL hold is kept (leaked on
/// purpose, with a result note) and stays registered, so no write is planned on that device. A clean end releases it.
/// A panic that unwinds through the hold keeps it too (the workers may still be writing).
#[test]
fn ep_raw_hold_stays_registered_when_a_worker_is_unproven() {
    let Some((dir, dev)) = scratch_block_stand_in("mapio-ep-raw-hold-kept") else { return };
    let path = dev.dev_path.clone();
    let lock = acquire_coordinator_handle(&path, true).expect("O_EXCL on a regular file opens (no O_CREAT, so no create)");
    assert!(require_coordinator_hold(&path, true).is_ok(), "held after acquire");
    let end = lock.release(true);
    let note = end.expect_err("an unproven worker must be reported, not released silently");
    assert!(note.contains("kept"), "the result note says the hold is kept: {note}");
    assert!(require_coordinator_hold(&path, true).is_ok(), "still registered: a write must not be planned while a worker is unproven");

    // A clean end releases the registry entry.
    let clean_dir = dir.join("clean");
    std::fs::create_dir_all(&clean_dir).unwrap();
    let clean_path = clean_dir.join("nvme0n1");
    std::fs::write(&clean_path, [0u8; 4096]).unwrap();
    let clean = acquire_coordinator_handle(&clean_path, true).expect("second scratch hold");
    clean.release(false).expect("clean release");
    assert!(require_coordinator_hold(&clean_path, true).is_err(), "released: no hold any more");

    // A panic while the hold is live does not release it either.
    let panic_path = clean_dir.join("panicking");
    std::fs::write(&panic_path, [0u8; 4096]).unwrap();
    let unwound = std::panic::catch_unwind(|| {
        let _held = acquire_coordinator_handle(&panic_path, true).expect("hold before the panic");
        panic!("simulated coordinator panic");
    });
    assert!(unwound.is_err());
    assert!(require_coordinator_hold(&panic_path, true).is_ok(), "a panic keeps the hold registered (workers may still write)");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- whole-disk signatures in the first and last MiB refuse a raw write ----

/// A 4 MiB device image with `set` applied, split into the same first and last MiB windows the gate reads.
fn sig_device(set: &[(usize, &[u8])]) -> Vec<u8> {
    let mut dev = vec![0u8; 4 << 20];
    for (off, bytes) in set {
        dev[*off..*off + bytes.len()].copy_from_slice(bytes);
    }
    dev
}

fn sig_windows(dev: &[u8]) -> (&[u8], &[u8]) {
    let w = 1 << 20;
    (&dev[..w], &dev[dev.len() - w..])
}

fn sig_of(dev: &[u8]) -> Option<&'static str> {
    let (h, t) = sig_windows(dev);
    find_signature(h, t, dev.len() as u64)
}

#[test]
fn ep_raw_signature_scan_names_each_known_signature_at_its_offset() {
    assert_eq!(sig_of(&sig_device(&[])), None, "an all-zero disk has no signature");
    assert_eq!(sig_of(&sig_device(&[(512, b"EFI PART")])), Some("GPT partition table"));
    assert_eq!(sig_of(&sig_device(&[(4 * 1024 * 1024 - 512, b"EFI PART")])), Some("GPT backup header"), "backup GPT at the last LBA");
    assert_eq!(sig_of(&sig_device(&[(1024, b"EFI PART")])), None, "EFI PART away from LBA 1 is not a GPT");
    // MBR: 0x55AA and an entry with a status of 0x00/0x80, a type and a start sector.
    let mut mbr = vec![0u8; 512];
    mbr[446] = 0x80;
    mbr[446 + 4] = 0x83;
    mbr[446 + 12] = 0x01;
    mbr[510] = 0x55;
    mbr[511] = 0xAA;
    assert_eq!(sig_of(&sig_device(&[(0, &mbr)])), Some("MBR partition table"));
    let mut bare = vec![0u8; 512];
    bare[510] = 0x55;
    bare[511] = 0xAA;
    assert_eq!(sig_of(&sig_device(&[(0, &bare)])), None, "0x55AA with no partition entry is not a partition table");
    assert_eq!(sig_of(&sig_device(&[(3, b"NTFS    ")])), Some("NTFS filesystem"));
    assert_eq!(sig_of(&sig_device(&[(0, b"XFSB")])), Some("XFS filesystem"));
    assert_eq!(sig_of(&sig_device(&[(0, b"LUKS\xba\xbe")])), Some("LUKS volume"));
    assert_eq!(sig_of(&sig_device(&[(1080, &[0x53, 0xEF])])), Some("ext2/3/4 filesystem"));
    assert_eq!(sig_of(&sig_device(&[(65600, b"_BHRfS_M")])), Some("btrfs filesystem"));
    assert_eq!(sig_of(&sig_device(&[(512 * 2, b"LABELONE")])), Some("LVM2 physical volume"), "LVM label in sector 2");
    assert_eq!(sig_of(&sig_device(&[(4096, &[0xfc, 0x4e, 0x2b, 0xa9])])), Some("Linux md RAID member"), "md superblock 0xa92b4efc at 4 KiB");
    assert_eq!(sig_of(&sig_device(&[(4 * 1024 * 1024 - 8192, &[0xfc, 0x4e, 0x2b, 0xa9])])), Some("Linux md RAID member"), "md 1.0 superblock near the end");
    assert_eq!(sig_of(&sig_device(&[(4086, b"SWAPSPACE2")])), Some("swap space"), "SWAPSPACE2 at pagesize-10");
    assert_eq!(sig_of(&sig_device(&[(8192, &[0x0c, 0xb1, 0xba, 0x00, 0, 0, 0, 0])])), Some("ZFS label"), "uberblock magic in the first 256 KiB");
    // FAT: the 54 or 82 strings with the 0x55AA boot signature.
    let mut fat = vec![0u8; 512];
    fat[54..62].copy_from_slice(b"FAT16   ");
    fat[510] = 0x55;
    fat[511] = 0xAA;
    assert_eq!(sig_of(&sig_device(&[(0, &fat)])), Some("FAT filesystem"));
    assert_eq!(sig_of(&sig_device(&[(0, b"FAT16   ")])), None, "the FAT string without the boot signature is not a FAT volume");
}

/// the write gate reads the held device through the coordinator's fd, refuses a write on a known
/// signature (naming it) and still allows a read. The device read is tested on a regular scratch file.
#[test]
fn ep_raw_write_is_refused_when_the_held_device_carries_a_signature_and_reads_stay_allowed() {
    let Some((dir, dev)) = scratch_block_stand_in("mapio-ep-raw-signature") else { return };
    let mut image = vec![0u8; 4 << 20];
    image[1080..1082].copy_from_slice(&[0x53, 0xEF]); // ext2/3/4 magic in the first MiB
    std::fs::write(&dev.dev_path, &image).unwrap();
    let lock = acquire_coordinator_handle(&dev.dev_path, true).expect("hold");
    let sig = lock.audit_signatures().expect("the held fd reads the first and last MiB");
    assert_eq!(sig, Some("ext2/3/4 filesystem"));
    let clean = BlockSafetyAudit::default();
    assert!(plan_open_with_audit(&dev, &clean, false, true, false).is_ok(), "a read is allowed on a signed disk");
    let e = plan_open_with_audit(&dev, &clean, true, true, false).unwrap_err().to_string();
    assert!(e.contains("ext2/3/4 filesystem"), "the refusal names the signature: {e}");
    drop(lock);
    // The same disk, last-MiB signature: a GPT backup header at the last LBA of a clean-looking head.
    let mut tail_image = vec![0u8; 4 << 20];
    let n = tail_image.len();
    tail_image[n - 512..n - 512 + 8].copy_from_slice(b"EFI PART");
    std::fs::write(&dev.dev_path, &tail_image).unwrap();
    let lock = acquire_coordinator_handle(&dev.dev_path, true).expect("hold again");
    assert_eq!(lock.audit_signatures().unwrap(), Some("GPT backup header"));
    drop(lock);
    // A blank scratch disk has none and a write plans.
    std::fs::write(&dev.dev_path, vec![0u8; 4 << 20]).unwrap();
    let lock = acquire_coordinator_handle(&dev.dev_path, true).expect("hold on a blank disk");
    assert_eq!(lock.audit_signatures().unwrap(), None);
    assert!(plan_open_with_audit(&dev, &clean, true, true, false).is_ok(), "blank disk: write planned");
    drop(lock);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- O_EXCL first, then the audit of the held device, then the serial on the held fd ----

/// The coordinator's order is tested with a real O_EXCL-style hold on a scratch file: the audit step sees the hold already
/// registered (so no audit can run before the exclusive open), and the serial check is last.
#[test]
fn ep_raw_coordinator_takes_o_excl_before_the_audit_and_checks_the_serial_last() {
    let Some((dir, dev)) = scratch_block_stand_in("mapio-ep-raw-order") else { return };
    let path = dev.dev_path.clone();
    let log = std::cell::RefCell::new(Vec::<&str>::new());
    let held = take_audited_hold(
        || {
            log.borrow_mut().push("acquire");
            acquire_coordinator_handle(&path, true)
        },
        |lock| {
            log.borrow_mut().push("audit");
            assert!(require_coordinator_hold(&path, false).is_ok(), "the audit runs with the O_EXCL hold already taken");
            lock.audit_signatures().map(|_| ())
        },
        |_| {
            log.borrow_mut().push("serial");
            Ok(())
        },
    );
    assert!(held.is_ok());
    assert_eq!(*log.borrow(), ["acquire", "audit", "serial"]);
    drop(held);
    assert!(require_coordinator_hold(&path, false).is_err(), "dropped with the run: released");

    // An audit refusal ends the attempt with the hold released, and the serial is never checked.
    log.borrow_mut().clear();
    let refused = take_audited_hold(
        || {
            log.borrow_mut().push("acquire");
            acquire_coordinator_handle(&path, true)
        },
        |_| {
            log.borrow_mut().push("audit");
            Err("Refused: mounted (fixture)".to_string())
        },
        |_| {
            log.borrow_mut().push("serial");
            Ok(())
        },
    );
    assert_eq!(refused.err().as_deref(), Some("Refused: mounted (fixture)"));
    assert_eq!(*log.borrow(), ["acquire", "audit"], "no serial check after a refused audit");
    assert!(require_coordinator_hold(&path, false).is_err(), "a refused audit leaves no hold behind");

    // A serial mismatch on the held fd is the last step and also releases the hold.
    log.borrow_mut().clear();
    let mismatch = take_audited_hold(
        || {
            log.borrow_mut().push("acquire");
            acquire_coordinator_handle(&path, true)
        },
        |_| {
            log.borrow_mut().push("audit");
            Ok(())
        },
        |_| {
            log.borrow_mut().push("serial");
            Err("Refused: opened fd serial mismatch (fixture)".to_string())
        },
    );
    assert!(mismatch.is_err());
    assert_eq!(*log.borrow(), ["acquire", "audit", "serial"]);
    assert!(require_coordinator_hold(&path, false).is_err(), "a serial mismatch leaves no hold behind");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- F2 exclusive guard (F_SETLEASE), hard-link refusal, sweep_roots ----

#[test]
fn l3_classify_lease_result_handles_exclusive_busy_and_unsupported() {
    assert!(classify_lease_result(0, 0).unwrap());
    assert!(!classify_lease_result(-1, libc::EAGAIN).unwrap());
    assert!(!classify_lease_result(-1, libc::EOPNOTSUPP).unwrap());
    assert!(!classify_lease_result(-1, libc::EINVAL).unwrap());
    assert!(!classify_lease_result(-1, libc::EACCES).unwrap());
    assert!(classify_lease_result(-1, libc::EBADF).is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn l3_probe_exclusive_detects_unadvised_concurrent_reader_via_setlease() {
    let Some(dir) = crate::bench::scratch_dir("mapio-f2-lease") else { return };
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("mapio-bench.tmp");
    let (f, id) = create_new(&file, false, false).unwrap();
    write_at(&f, &[0x5Au8; 4096], 0).unwrap();
    drop(f);

    // No other fd open: F_SETLEASE(F_WRLCK) succeeds -> Ok(true).
    assert!(probe_exclusive(&file, id).unwrap(), "clean file must report exclusive");
    // Open a plain unadvised reader (no flock!): F_SETLEASE must detect it and return Ok(false).
    let reader = File::open(&file).unwrap();
    assert!(!probe_exclusive(&file, id).unwrap(), "F_SETLEASE must detect concurrent unadvised reader");
    drop(reader);
    assert!(probe_exclusive(&file, id).unwrap(), "after reader closes, exclusive again");

    // Hard link must be refused by ident check.
    let link = dir.join("other-name");
    std::fs::hard_link(&file, &link).unwrap();
    assert!(probe_exclusive(&file, id).is_err(), "hard-linked test file must be refused");
    assert!(open_async(&file, false, false, false, id).is_err(), "open_async must refuse hard-linked file");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn l3_parse_sweep_roots_keeps_local_rw_mounts_and_skips_pseudo_and_network() {
    let mountinfo = "\
29 1 259:2 / / rw,relatime - ext4 /dev/nvme0n1p2 rw
30 29 0:5 / /proc rw,nosuid - proc proc rw
31 29 0:6 / /sys rw,nosuid - sysfs sysfs rw
32 29 0:24 / /dev/shm rw,nosuid - tmpfs tmpfs rw
33 29 0:25 / /run rw,nosuid - tmpfs tmpfs rw
34 29 0:40 / /mnt/nas rw,relatime - nfs4 10.0.0.5:/export rw
35 29 259:5 / /mnt/ro ro,relatime - ext4 /dev/nvme1n1p1 ro
36 29 259:6 / /mnt/data rw,relatime - xfs /dev/nvme1n1p2 rw
";
    let roots = parse_sweep_roots(mountinfo);
    assert!(roots.contains(&PathBuf::from("/")));
    assert!(roots.contains(&PathBuf::from("/dev/shm")));
    assert!(roots.contains(&PathBuf::from("/mnt/data")));
    assert!(!roots.contains(&PathBuf::from("/proc")));
    assert!(!roots.contains(&PathBuf::from("/sys")));
    assert!(!roots.contains(&PathBuf::from("/run")));
    assert!(!roots.contains(&PathBuf::from("/mnt/nas")));
    assert!(!roots.contains(&PathBuf::from("/mnt/ro")));
}

// ---- F5 / F6 / F10 ----

#[test]
fn f5_kernel_without_ext_arg_or_opcodes_falls_back() {
    use io_uring::opcode::{Fsync, Read, Write};
    let all = |_op: u8| true;
    assert!(engine_requirements_met(true, all));
    assert!(!engine_requirements_met(false, all), "5.6-5.10: no timed wait (EXT_ARG), so no io_uring engine");
    assert!(!engine_requirements_met(true, |op| op != Read::CODE), "no READ opcode");
    assert!(!engine_requirements_met(true, |op| op != Write::CODE), "no WRITE opcode");
    assert!(!engine_requirements_met(true, |op| op != Fsync::CODE), "no FSYNC opcode");
}

#[test]
fn f6_lookaside_poll_runs_task_work_and_submits_queued_requests_each_pass() {
    let mock = MockUring::new(16);
    let mut drv = RingDriver::with_backend(mock);
    let mut bufs: Vec<[u8; 4096]> = vec![[0u8; 4096]; 2];
    let mut slots: Vec<Box<Slot>> = bufs.iter_mut().map(|b| Slot::new(b.as_mut_ptr(), 4096)).collect();
    let mut done = Vec::new();

    drv.queue_rw(slots[0].as_mut(), 0, true).unwrap();
    drv.wait_with_fd(0, 16, &mut done, 0);
    assert!(done.is_empty());
    assert_eq!(drv.kernel_inflight_len(), 1, "first request submitted on the first pass");

    // The completion is only visible after the task enters the kernel (DEFER_TASKRUN): the pass must do that, and
    // must also submit the second request instead of holding it until a blocking wait.
    drv.queue_rw(slots[1].as_mut(), 4096, true).unwrap();
    let before = drv.backend.as_ref().unwrap().enter_calls;
    drv.wait_with_fd(0, 16, &mut done, 0);
    assert_eq!(done.len(), 1, "getevents(0,0) made the first completion visible");
    assert_eq!(outcome(unsafe { &*done[0] }), Ok(4096));
    assert_eq!(drv.backend.as_ref().unwrap().sq.len(), 0, "queued request left user space on this pass");
    assert_eq!(drv.kernel_inflight_len(), 1, "second request is in the kernel");
    assert!(drv.backend.as_ref().unwrap().enter_calls >= before + 2, "getevents plus submit");
}

#[test]
fn f10_flush_uring_gives_up_after_its_overall_limit() {
    let mut mock = MockUring::new(16);
    mock.submit_always_err = Some(libc::ETIME);
    let mut drv = RingDriver::with_backend(mock);
    drv.flush_limit = Some(std::time::Duration::from_millis(50));
    let t0 = std::time::Instant::now();
    assert_eq!(drv.flush_uring(0), Err(libc::ETIMEDOUT as u32));
    assert!(t0.elapsed() < std::time::Duration::from_secs(5), "must not loop forever on ETIME");
    assert_eq!(drv.sticky_error, Some(libc::ETIMEDOUT as u32));
}

#[test]
fn f10_mount_fields_unescape_bytes_not_chars() {
    assert_eq!(unescape_mount_field(r"/mnt/my\040disk"), "/mnt/my disk");
    assert_eq!(unescape_mount_field(r"/mnt/caf\303\251"), "/mnt/café", "UTF-8 bytes survive");
    assert_eq!(unescape_mount_field("/mnt/café"), "/mnt/café", "literal UTF-8 passes through");
    assert_eq!(unescape_mount_field(r"a\134b\011c"), "a\\b\tc");
    assert_eq!(unescape_mount_field(r"end\04"), r"end\04", "short or invalid escape stays literal");
    assert_eq!(unescape_mount_field(r"\999"), r"\999");
}

#[test]
fn f10_swap_file_name_with_spaces_is_unescaped() {
    let root = raw_fixture("swap_partition");
    let (sys_root, dev_root) = (root.join("sys"), root.join("dev"));
    let dev = resolve_canonical_block_device(&sys_root, &dev_root, 1, Some("DATA_SWAP_SER")).unwrap();
    let mountinfo = "40 29 259:17 / /mnt/my\\040data rw,relatime - ext4 /dev/nvme1n1p1 rw\n";
    let swaps = "Filename\tType\tSize\tUsed\tPriority\n/mnt/my\\040data/swapfile\tfile\t1048572\t0\t-2\n";
    let a = inspect_block_safety_with_proc_text(&sys_root, &dev_root, &dev, mountinfo, swaps).unwrap();
    assert!(a.is_boot_system_paging, "a swapfile under an escaped mount point must still match");
}

// ---- open path: the random-access hint reaches the kernel, and a refused hint fails the open ----

#[test]
fn open_path_applies_the_random_hint_and_fails_on_refusal() {
    let Some(dir) = crate::bench::scratch_dir("mapio-open-hint") else { return };
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("hint.bin");
    let (f, id) = create_new(&file, false, false).unwrap();
    drop(f);
    const READ: u32 = 0x8000_0000;

    // MapIO mode: the open sends POSIX_FADV_RANDOM, and a kernel that refuses it fails the open with that reason.
    let calls = Cell::new(0);
    let advice = Cell::new(-1);
    let refuse = |_f: &File, a: libc::c_int| {
        calls.set(calls.get() + 1);
        advice.set(a);
        libc::EINVAL
    };
    let err = open_async_advised(&file, READ, true, false, false, id, &refuse).err().expect("a refused hint must fail the async open");
    assert_eq!(err.raw_os_error(), Some(libc::EINVAL), "the open reports the advice's own error");
    assert_eq!((calls.get(), advice.get()), (1, libc::POSIX_FADV_RANDOM), "MapIO mode sends the random hint once");
    let err = open_sync_advised(&file, READ, true, false, false, id, &refuse).expect_err("a refused hint must fail the sync open");
    assert_eq!(err.raw_os_error(), Some(libc::EINVAL));
    assert_eq!(calls.get(), 2, "the sync open sends the hint too");

    // MapIO mode with an accepting kernel: the open succeeds after one hint.
    let accept_calls = Cell::new(0);
    let accept = |_f: &File, _a: libc::c_int| {
        accept_calls.set(accept_calls.get() + 1);
        0
    };
    assert!(open_async_advised(&file, READ, true, false, false, id, &accept).is_ok());
    assert_eq!(accept_calls.get(), 1);

    // DiskSpd mode: no hint is sent, so a kernel that would refuse one does not matter.
    let diskspd_calls = Cell::new(0);
    let would_refuse = |_f: &File, _a: libc::c_int| {
        diskspd_calls.set(diskspd_calls.get() + 1);
        libc::EINVAL
    };
    assert!(open_async_advised(&file, READ, false, false, false, id, &would_refuse).is_ok(), "DiskSpd's mode opens");
    assert!(open_sync_advised(&file, READ, false, false, false, id, &would_refuse).is_ok(), "DiskSpd's sync mode opens");
    assert_eq!(diskspd_calls.get(), 0, "DiskSpd's mode sends no hint");
}

// ---- open path: the access bits decide read and write, as on Windows ----

fn open_mode_of(fd: RawFd) -> libc::c_int {
    // SAFETY: F_GETFL reads the descriptor's status flags; the fd is open for the whole call.
    unsafe { libc::fcntl(fd, libc::F_GETFL) & libc::O_ACCMODE }
}

#[test]
fn open_access_bits_pick_read_write_and_write_only() {
    let Some(dir) = crate::bench::scratch_dir("mapio-open-access") else { return };
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("access.bin");
    let (f, id) = create_new(&file, false, false).unwrap();
    drop(f);
    // DiskSpd's write-only open (GENERIC_WRITE | FILE_READ_ATTRIBUTES, no GENERIC_READ) must not open the file for reading.
    const WRITE_ONLY: u32 = 0x4000_0000 | 0x0000_0080;
    let p = open_async_as(&file, WRITE_ONLY, false, false, false, id).unwrap();
    assert_eq!(open_mode_of(p.file.as_raw_fd()), libc::O_WRONLY, "a write-only request opens write-only (async)");
    let f = open_sync_as(&file, WRITE_ONLY, false, false, false, id).unwrap();
    assert_eq!(open_mode_of(f.as_raw_fd()), libc::O_WRONLY, "a write-only request opens write-only (sync)");
    let p = open_async_as(&file, 0xC000_0000, true, false, false, id).unwrap();
    assert_eq!(open_mode_of(p.file.as_raw_fd()), libc::O_RDWR, "read and write keep the read bit");
    let p = open_async_as(&file, 0x8000_0000, true, false, false, id).unwrap();
    assert_eq!(open_mode_of(p.file.as_raw_fd()), libc::O_RDONLY, "read only stays read only");
}

#[test]
fn a_raw_device_open_sends_the_random_hint_only_when_the_mode_asks_for_it() {
    let Some(dir) = crate::bench::scratch_dir("mapio-raw-hint") else { return };
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("raw-hint.bin");
    let (f, _id) = create_new(&file, false, false).unwrap();
    drop(f);
    let f = File::open(&file).unwrap();

    // MapIO mode: a raw device gets the same hint a file gets, and a kernel that refuses it fails the open with its reason.
    let calls = Cell::new(0);
    let advice = Cell::new(-1);
    let refuse = |_f: &File, a: libc::c_int| {
        calls.set(calls.get() + 1);
        advice.set(a);
        libc::EINVAL
    };
    let err = finish_physical_open(f.try_clone().unwrap(), true, &refuse).expect_err("a refused hint must fail a raw open");
    assert_eq!(err.raw_os_error(), Some(libc::EINVAL));
    assert_eq!((calls.get(), advice.get()), (1, libc::POSIX_FADV_RANDOM), "MapIO mode sends the random hint once");

    // DiskSpd mode: no hint, so the same refusing kernel does not fail the open.
    let none = Cell::new(0);
    let quiet = |_f: &File, _a: libc::c_int| {
        none.set(none.get() + 1);
        libc::EINVAL
    };
    assert!(finish_physical_open(f, false, &quiet).is_ok());
    assert_eq!(none.get(), 0, "DiskSpd mode sends no hint");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- Windows-parity lookaside look: at most `max_events` completions per look (GetQueuedCompletionStatusEx) ----

#[test]
fn lookaside_look_returns_at_most_its_buffer_and_the_next_look_gets_the_rest() {
    let mock = MockUring::new(16);
    let mut drv = RingDriver::with_backend(mock);
    let mut bufs: Vec<[u8; 4096]> = vec![[0u8; 4096]; 3];
    let mut slots: Vec<Box<Slot>> = bufs.iter_mut().map(|b| Slot::new(b.as_mut_ptr(), 4096)).collect();
    for (i, s) in slots.iter_mut().enumerate() {
        drv.queue_rw(s.as_mut(), 4096 * i as u64, true).unwrap();
    }
    let mut seen: Vec<*mut Slot> = Vec::new();
    let mut look = Vec::new();
    // Submit all three, then a blocking look: the mock completes them all, the buffer takes two.
    drv.wait_with_fd(0, 2, &mut look, 0);
    drv.wait_with_fd(0, 2, &mut look, 100);
    assert_eq!(look.len(), 2, "a look returns at most its buffer size, as GetQueuedCompletionStatusEx does");
    seen.extend(look.iter().copied());
    // The rest comes back on the next look, without waiting, and each request is delivered exactly once.
    drv.wait_with_fd(0, 2, &mut look, 0);
    assert_eq!(look.len(), 1, "the third completion waits for the next look");
    seen.extend(look.iter().copied());
    let mut uniq = seen.clone();
    uniq.sort();
    uniq.dedup();
    assert_eq!(uniq.len(), 3, "no request is delivered twice");
    assert_eq!(drv.kernel_inflight_len(), 0);
    for sp in &seen {
        assert_eq!(outcome(unsafe { &**sp }), Ok(4096));
    }
}

// ---- Linux cycle counts: per-thread CPU time at the TSC rate (the QueryThreadCycleTime fields) ----

/// The calling thread's CPU time in ns, read straight from the kernel (independent of `thread_cycles`' conversion).
fn thread_cpu_ns_for_test() -> u64 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `ts` is a live local the call writes; CLOCK_THREAD_CPUTIME_ID is the calling thread's CPU clock.
    assert_eq!(unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) }, 0, "thread CPU clock readable");
    ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
}

#[test]
fn thread_cycles_rise_with_work_and_barely_move_while_sleeping() {
    if !thread_cycles_available() {
        return;
    }
    let spin0 = thread_cycles().expect("thread cycles readable");
    let t0 = std::time::Instant::now();
    let mut x = 0u64;
    while t0.elapsed() < std::time::Duration::from_millis(40) {
        x = x.wrapping_add(std::hint::black_box(1));
    }
    std::hint::black_box(x);
    let spin1 = thread_cycles().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(60));
    let sleep1 = thread_cycles().unwrap();
    let spun = spin1.saturating_sub(spin0);
    let slept = sleep1.saturating_sub(spin1);
    assert!(spun > 1_000_000, "a 40 ms spin counts millions of cycles, got {spun}");
    assert!(slept * 20 < spun, "60 ms of sleep is a small fraction of the spin: spin {spun}, sleep {slept}");
}

#[cfg(target_arch = "x86_64")]
#[test]
fn thread_cycles_convert_at_the_tsc_rate_and_the_cpu_clock_unit() {
    // The conversion check: over a CPU-bound spin, the cycle delta must match the raw TSC ticks elapsed over the same
    // wall window (the TSC is the rate `thread_cycles` converts at) within a tolerance. A 2x rate error, or a ns-vs-us
    // unit slip (1000x), fails this; the monotonicity test above cannot see either.
    if !thread_cycles_available() {
        return;
    }
    let spin_window = std::time::Duration::from_millis(200);
    let (cyc0, cpu0) = (thread_cycles().expect("thread cycles readable"), thread_cpu_ns_for_test());
    // SAFETY: rdtsc has no preconditions on x86_64 (this test runs only where thread_cycles_available() is true).
    let tsc0 = unsafe { core::arch::x86_64::_rdtsc() };
    let t0 = std::time::Instant::now();
    let mut x = 0u64;
    while t0.elapsed() < spin_window {
        x = x.wrapping_add(std::hint::black_box(1));
    }
    std::hint::black_box(x);
    let tsc1 = unsafe { core::arch::x86_64::_rdtsc() };
    let cpu1 = thread_cpu_ns_for_test();
    let cyc1 = thread_cycles().expect("thread cycles readable");
    let cycles = cyc1.saturating_sub(cyc0) as f64;
    let wall_tsc = tsc1.saturating_sub(tsc0) as f64;
    let cpu_ns = cpu1.saturating_sub(cpu0) as f64;
    // The spin keeps the thread on the CPU almost the whole window, so its CPU time is close to the wall time, and the
    // cycle delta is then the TSC ticks over that CPU time. Preemption only adds wall TSC ticks, so the tolerance is one-sided
    // in practice; 15% covers the calibration error and scheduler noise.
    assert!(cpu_ns > 0.5 * spin_window.as_nanos() as f64, "the spin ran on the CPU: {cpu_ns} ns of CPU time");
    let rel = (cycles - wall_tsc).abs() / wall_tsc;
    assert!(rel < 0.15, "cycles {cycles} vs raw TSC ticks over the same window {wall_tsc}: off by {:.1}%", rel * 100.0);
    // Units: cycles per CPU ns is the TSC rate in GHz; it must be a plausible clock, not a 1000x or 2x error.
    let ghz = cycles / cpu_ns;
    assert!((0.5..10.0).contains(&ghz), "cycles per CPU nanosecond (the TSC GHz) is plausible, got {ghz}");
}

/// Timing contract: the accept stamp is taken after the enter call that consumed the SQEs, once per batch.
/// Time a request spends queued in user space before that enter is submit time (slat), not device time (clat).
#[test]
fn accept_stamp_is_after_the_enter_and_shared_by_the_batch() {
    let mock = MockUring::new(64);
    let mut drv = RingDriver::with_backend(mock);
    let mut bufs: Vec<[u8; 4096]> = vec![[0u8; 4096]; 8];
    let mut slots: Vec<Box<Slot>> = bufs.iter_mut().map(|b| Slot::new(b.as_mut_ptr(), 4096)).collect();
    for s in slots.iter_mut() {
        s.start = std::time::Instant::now();
        drv.queue_rw(s.as_mut(), 0, true).unwrap();
    }
    assert!(slots.iter().all(|s| s.issued.is_none()), "nothing is accepted before the enter");
    std::thread::sleep(std::time::Duration::from_millis(5)); // user-space hold before the batched enter
    let mut done = Vec::new();
    drv.wait_with_fd(0, 8, &mut done, 100);
    assert_eq!(done.len(), 8);
    let first = unsafe { (*done[0]).issued }.expect("accepted");
    for &sp in &done {
        let s = unsafe { &*sp };
        assert_eq!(s.issued, Some(first), "one accept stamp per enter call");
        assert!(first.duration_since(s.start) >= std::time::Duration::from_millis(5), "hold time before the enter is submit time");
        assert!(first <= std::time::Instant::now());
    }
}

/// The accept stamp is taken before any blocking wait. With SQEs to submit, the
/// kernel accepts them on a submit-only enter; the stamp follows that enter and the wait is a separate enter after it.
/// Order is checked from the enter log, not from sleeps, so the test does not depend on device timing.
#[test]
fn accept_stamp_is_taken_before_a_blocking_wait() {
    let mock = MockUring::new(64);
    let mut drv = RingDriver::with_backend(mock);
    let mut bufs: Vec<[u8; 4096]> = vec![[0u8; 4096]; 8];
    let mut slots: Vec<Box<Slot>> = bufs.iter_mut().map(|b| Slot::new(b.as_mut_ptr(), 4096)).collect();
    for s in slots.iter_mut() {
        s.start = std::time::Instant::now();
        drv.queue_rw(s.as_mut(), 0, true).unwrap();
    }
    let mut done = Vec::new();
    drv.wait_with_fd(0, 8, &mut done, 100);
    assert_eq!(done.len(), 8);
    let log = drv.backend.as_ref().unwrap().enter_log.clone();
    let mins: Vec<u32> = log.iter().map(|e| e.0).collect();
    assert_eq!(mins, vec![0, 1], "a submit-only enter first, then the blocking wait");
    let accepted = unsafe { (*done[0]).issued }.expect("accepted");
    assert!(accepted >= log[0].1, "the accept stamp follows the submit enter");
    assert!(accepted <= log[1].1, "the accept stamp is taken before the blocking wait is entered");
    for &sp in &done {
        assert_eq!(unsafe { (*sp).issued }, Some(accepted), "one accept stamp for the batch");
    }
}

/// On the fsync path: the queued writes and the fsync SQE are accepted on a submit-only enter, and
/// the accept stamp is taken before the blocking wait for the fsync completion.
#[test]
fn fsync_accept_stamp_is_taken_before_its_blocking_wait() {
    let mock = MockUring::new(16);
    let mut drv = RingDriver::with_backend(mock);
    let mut bufs: Vec<[u8; 4096]> = vec![[0u8; 4096]; 2];
    let mut slots: Vec<Box<Slot>> = bufs.iter_mut().map(|b| Slot::new(b.as_mut_ptr(), 4096)).collect();
    for (i, s) in slots.iter_mut().enumerate() {
        s.start = std::time::Instant::now();
        let sp = s.as_mut() as *mut Slot;
        drv.backend.as_mut().unwrap().push_rw(0, s.buf, s.len, (i as u64) * 4096, false, sp as u64).unwrap();
        drv.note_pushed_slot(sp);
    }
    drv.flush_uring(0).expect("the fsync completes");
    let log = drv.backend.as_ref().unwrap().enter_log.clone();
    let mins: Vec<u32> = log.iter().map(|e| e.0).collect();
    assert_eq!(mins, vec![0, 1], "a submit-only enter for the writes and the fsync, then the blocking wait");
    for s in &slots {
        let issued = s.issued.expect("accepted");
        assert!(issued >= s.start, "accepted after it was queued");
        assert!(issued <= log[1].1, "the accept stamp precedes the fsync wait");
    }
}

// ---- Passthrough engine: port behaviour on fixture files only; no device is opened ----

/// A fixture file of 0xAB bytes under the test root, opened read-only, standing in for `/dev/ngXnY`.
fn pt_fixture(tag: &str) -> Option<(std::path::PathBuf, File)> {
    let dir = crate::bench::scratch_dir(tag)?;
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("pt-fixture.bin");
    std::fs::write(&path, vec![0xABu8; 64 << 10]).unwrap();
    let f = File::open(&path).unwrap();
    Some((path, f))
}

const PT_TARGET: crate::bench::nvme_passthrough::PtTarget = crate::bench::nvme_passthrough::PtTarget { nsid: 1, block_bytes: 4096, max_transfer: 16 << 10 };

fn no_ring(_: usize) -> Option<crate::bench::nvme_passthrough::linux::PtRing> {
    None
}

/// The passthrough port's first wait must not fall back to pread when its ring cannot be built: the request fails, the
/// buffer is untouched, and no read reached the file.
#[test]
fn a_passthrough_port_never_falls_back_to_pread_when_its_ring_cannot_be_built() {
    let Some((path, f)) = pt_fixture("pt-no-fallback") else { return };
    let port = new_passthrough_port(f, None, PtSetup { target: PT_TARGET, build: no_ring });
    let mut buf = vec![0u8; 4096];
    let mut slot = Slot::new(buf.as_mut_ptr(), 4096);
    unsafe { submit(&port, slot.as_mut(), 0, true) }.expect("queued");
    let mut done = Vec::new();
    wait(&port, &mut done, 100);
    assert_eq!(done.len(), 1, "the request is handed back");
    let err = outcome(unsafe { &*done[0] }).unwrap_err();
    assert_eq!(err.errno, libc::EOPNOTSUPP as u32, "failed with the ring's reason: {err}");
    assert!(buf.iter().all(|&b| b == 0), "no pread filled the buffer");
    assert_eq!(uring_state(&port), Some(true), "a passthrough port is never reported as the pread fallback");
    drop(port);
    let _ = std::fs::remove_file(path);
}

/// With a real big-entry ring, a passthrough request is an NVMe uring_cmd: on a regular file the kernel refuses it, so
/// the completion is an error and the buffer is untouched (a plain READ would have filled it with 0xAB).
#[test]
fn a_passthrough_port_sends_a_uring_cmd_not_a_file_read() {
    if !crate::bench::nvme_passthrough::linux::kernel_support().big_entries {
        eprintln!("skipped: this kernel builds no 128-byte SQE ring");
        return;
    }
    let Some((path, f)) = pt_fixture("pt-uring-cmd") else { return };
    let port = new_passthrough_port(f, None, PtSetup { target: PT_TARGET, build: crate::bench::nvme_passthrough::linux::build_ring });
    let mut buf = vec![0u8; 8192];
    let mut slot = Slot::new(buf.as_mut_ptr(), 8192);
    unsafe { submit(&port, slot.as_mut(), 4096, true) }.expect("queued");
    let mut done = Vec::new();
    for _ in 0..20 {
        wait(&port, &mut done, 100);
        if !done.is_empty() {
            break;
        }
    }
    assert_eq!(done.len(), 1, "one completion");
    let s = unsafe { &*done[0] };
    assert!(outcome(s).is_err(), "a regular file is not an NVMe namespace: res {}", s.res);
    assert!(s.issued.is_some(), "the batch accept stamp is taken as for the file engine");
    assert!(buf.iter().all(|&b| b == 0), "no file read happened");
    drop(port);
    let _ = std::fs::remove_file(path);
}

/// A request that is not whole blocks of the namespace, or is over the transfer limit, is refused at submit (EINVAL);
/// a flush is refused on a passthrough port.
#[test]
fn a_passthrough_port_refuses_partial_blocks_oversize_transfers_and_flushes() {
    let Some((path, f)) = pt_fixture("pt-refuse") else { return };
    let port = new_passthrough_port(f, None, PtSetup { target: PT_TARGET, build: no_ring });
    let mut buf = vec![0u8; 32 << 10];
    let mut slot = Slot::new(buf.as_mut_ptr(), 4096);
    assert_eq!(unsafe { submit(&port, slot.as_mut(), 512, true) }, Err(libc::EINVAL as u32), "offset inside a block");
    let mut half = Slot::new(buf.as_mut_ptr(), 2048);
    assert_eq!(unsafe { submit(&port, half.as_mut(), 0, true) }, Err(libc::EINVAL as u32), "half a block");
    let mut big = Slot::new(buf.as_mut_ptr(), 32 << 10);
    assert_eq!(unsafe { submit(&port, big.as_mut(), 0, false) }, Err(libc::EINVAL as u32), "over the 16 KiB transfer limit");
    assert_eq!(flush_result(&port), Err(libc::EOPNOTSUPP as u32), "the passthrough engine sends no flush");
    drop(port);
    let _ = std::fs::remove_file(path);
}

/// The NVMe status of a failed passthrough command reaches the error message raw; a file-engine error reads as before.
#[test]
fn an_nvme_status_is_shown_with_the_errno_and_file_errors_read_as_before() {
    let mut buf = [0u8; 4096];
    let mut s = Slot::new(buf.as_mut_ptr(), 4096);
    s.res = -libc::EIO;
    assert_eq!(outcome(&s).unwrap_err().to_string(), "5");
    s.dev_status = 0x4281;
    assert_eq!(outcome(&s).unwrap_err().to_string(), "5 (NVMe status 0x4281)");
}

// ---- the ring's accept stamp driven by an injected clock ----

thread_local! {
    /// Planned readings for `FakeClock` on this test thread, and how many were taken.
    static FAKE_NOW: std::cell::RefCell<(VecDeque<std::time::Instant>, usize)> = const { std::cell::RefCell::new((VecDeque::new(), 0)) };
}

struct FakeClock;
impl StampClock for FakeClock {
    fn now() -> std::time::Instant {
        FAKE_NOW.with(|f| {
            let mut f = f.borrow_mut();
            f.1 += 1;
            f.0.pop_front().expect("a clock read the test did not plan")
        })
    }
}

/// The batch loop's accept stamp is exactly one clock reading per batch, shared by every request of the batch, so slat
/// and clat are exact for a known start and completion time. Driven through `wait_with_fd` with the mock ring.
#[test]
fn the_accept_stamp_is_one_injected_clock_reading_per_batch() {
    let base = std::time::Instant::now();
    let accept = base + std::time::Duration::from_millis(5);
    FAKE_NOW.with(|f| *f.borrow_mut() = (VecDeque::from([accept]), 0));
    let mut drv = RingDriver::<MockUring, FakeClock>::with_backend_clocked(MockUring::new(16));
    let mut bufs: Vec<[u8; 4096]> = vec![[0u8; 4096]; 3];
    let mut slots: Vec<Box<Slot>> = bufs.iter_mut().map(|b| Slot::new(b.as_mut_ptr(), 4096)).collect();
    for (i, s) in slots.iter_mut().enumerate() {
        s.start = base; // what submit_at(.., Some(base)) stores
        drv.queue_rw(s.as_mut(), (i as u64) * 4096, true).unwrap();
    }
    let mut done = Vec::new();
    drv.wait_with_fd(0, 16, &mut done, 100);
    assert_eq!(done.len(), 3);
    assert_eq!(FAKE_NOW.with(|f| f.borrow().1), 1, "one clock reading for the whole batch");
    let finished = base + std::time::Duration::from_millis(12);
    for &sp in &done {
        let s = unsafe { &*sp };
        assert_eq!(s.issued, Some(accept), "every request of the batch carries the batch's accept reading");
        let (slat, clat) = crate::bench::worker::split_latencies(s.start, s.issued, finished);
        assert_eq!((slat, clat), (std::time::Duration::from_millis(5), std::time::Duration::from_millis(7)), "exact split for the injected times");
    }
}

/// `TestSpec::disable_slat`: with the accept stamp off the batch loop reads no clock, and every request comes back
/// unstamped, so the row reports no slat/clat split.
#[test]
fn disable_slat_reads_no_accept_clock_and_leaves_requests_unstamped() {
    let base = std::time::Instant::now();
    FAKE_NOW.with(|f| *f.borrow_mut() = (VecDeque::new(), 0));
    let mut drv = RingDriver::<MockUring, FakeClock>::with_backend_clocked(MockUring::new(16));
    drv.no_accept_stamp = true;
    let mut bufs: Vec<[u8; 4096]> = vec![[0u8; 4096]; 3];
    let mut slots: Vec<Box<Slot>> = bufs.iter_mut().map(|b| Slot::new(b.as_mut_ptr(), 4096)).collect();
    for (i, s) in slots.iter_mut().enumerate() {
        s.start = base;
        drv.queue_rw(s.as_mut(), (i as u64) * 4096, true).unwrap();
    }
    let mut done = Vec::new();
    drv.wait_with_fd(0, 16, &mut done, 100);
    assert_eq!(done.len(), 3);
    assert_eq!(FAKE_NOW.with(|f| f.borrow().1), 0, "no accept clock reading");
    for &sp in &done {
        assert_eq!(unsafe { &*sp }.issued, None);
    }
}

/// Entries the submit-only enter did not take (EINTR here; the SQPOLL thread does the same) are
/// taken by the blocking wait's enter. Each comes back once, unstamped, and nothing is left queued or in flight, so a
/// reused slot is never moved into flight again and the shutdown drain has nothing to wait for.
#[test]
fn entries_taken_by_the_wait_enter_come_back_once_unstamped_and_leave_nothing_queued() {
    let mut mock = MockUring::new(64);
    mock.submit_script.push_back(SubmitOutcome::Err(libc::EINTR));
    let mut drv = RingDriver::with_backend(mock);
    let mut bufs: Vec<[u8; 4096]> = vec![[0u8; 4096]; 4];
    let mut slots: Vec<Box<Slot>> = bufs.iter_mut().map(|b| Slot::new(b.as_mut_ptr(), 4096)).collect();
    for (i, s) in slots.iter_mut().enumerate() {
        drv.queue_rw(s.as_mut(), (i as u64) * 4096, true).unwrap();
    }
    let mut done = Vec::new();
    drv.wait_with_fd(0, 16, &mut done, 100);
    assert_eq!(done.len(), 4, "every request completes");
    let mut seen: Vec<usize> = done.iter().map(|&p| p as usize).collect();
    seen.sort();
    seen.dedup();
    assert_eq!(seen.len(), 4, "no slot comes back twice");
    assert!(done.iter().all(|&p| unsafe { (*p).issued }.is_none()), "accepted inside the wait: no accept stamp");
    assert!(drv.sq_unsubmitted_slots.is_empty(), "nothing left listed as queued");
    assert!(drv.kernel_inflight.is_empty(), "nothing left in flight");
}

/// Reap_min counts the completions the submit-only enter already made ready and waits for the
/// rest, never returning fewer than asked while more are in flight.
#[test]
fn reap_min_waits_for_the_rest_after_completions_already_reaped() {
    let mut mock = MockUring::new(64);
    mock.submit_script.push_back(SubmitOutcome::OkCompleteFirst(1));
    let mut drv = RingDriver::with_backend(mock);
    let mut bufs: Vec<[u8; 4096]> = vec![[0u8; 4096]; 4];
    let mut slots: Vec<Box<Slot>> = bufs.iter_mut().map(|b| Slot::new(b.as_mut_ptr(), 4096)).collect();
    for (i, s) in slots.iter_mut().enumerate() {
        drv.queue_rw(s.as_mut(), (i as u64) * 4096, true).unwrap();
    }
    let mut done = Vec::with_capacity(16);
    drv.wait_with_fd_min(0, 16, 4, &mut done, 100);
    assert_eq!(done.len(), 4, "reap_min 4 returns 4");
    let log = &drv.backend.as_ref().unwrap().enter_log;
    assert_eq!(log.first().map(|e| e.0), Some(0), "submit-only enter first");
    assert_eq!(log.last().map(|e| e.0), Some(3), "then a wait for the 3 still missing");
}

/// an fsync SQE still in the SQ was counted as a stranded request, so a write the kernel
/// had already taken stayed listed as never submitted. The failure drain then closed the ring and reported that write
/// failed while the kernel still held its buffer. With every SQE counted, the write is in flight and the drain waits for
/// its completion before the ring closes.
#[test]
fn an_fsync_left_in_the_sq_never_hides_a_taken_write_from_the_drain() {
    let probe = Rc::new(Cell::new(usize::MAX));
    let mut mock = MockUring::new(16);
    mock.kernel_ops_at_drop = Some(probe.clone());
    // The fsync's submit takes only the first write, then fails: [W0 taken | W1, F still in the SQ].
    mock.submit_script.push_back(SubmitOutcome::PartialErr { consume: 1, errno: libc::EIO });
    let mut drv = RingDriver::with_backend(mock);
    let mut bufs: Vec<[u8; 4096]> = vec![[0u8; 4096]; 2];
    let mut slots: Vec<Box<Slot>> = bufs.iter_mut().map(|b| Slot::new(b.as_mut_ptr(), 4096)).collect();
    for (i, s) in slots.iter_mut().enumerate() {
        let sp = s.as_mut() as *mut Slot;
        drv.backend.as_mut().unwrap().push_rw(0, s.buf, s.len, (i as u64) * 4096, false, sp as u64).unwrap();
        drv.note_pushed_slot(sp);
    }
    assert_eq!(drv.flush_uring(0), Err(libc::EIO as u32));
    assert_eq!(drv.kernel_inflight.len(), 1, "the write the kernel took is in flight, not listed as queued");
    assert_eq!(drv.sq_unsubmitted_slots.len(), 1, "only the write still in the SQ is queued");
    let mut out = Vec::new();
    drv.drain_and_fail(libc::EIO, &mut out);
    assert_eq!(probe.get(), 0, "the ring closed only after the kernel gave back every request it held");
    let w0 = slots[0].as_mut() as *mut Slot;
    assert_eq!(unsafe { (*w0).res }, 4096, "the taken write comes back with its own completion");
    let w1 = slots[1].as_mut() as *mut Slot;
    assert_eq!(unsafe { (*w1).res }, -libc::EIO, "the write never taken is failed: it can never run once the ring is closed");
    assert!(!drv.leaked);
}

#[test]
fn proc_self_stat_parser_handles_negative_tpgid_and_parens_in_comm() {
    // Field 8 (tpgid) is -1 when running headless / over non-interactive SSH.
    // Fields after ')': [0]=S [1]=ppid [2]=pgrp [3]=sid [4]=tty [5]=-1(tpgid) [6]=flags [7]=minflt [8]=cminflt [9]=majflt [10]=cmajflt [11]=utime(42) [12]=stime(17)
    let line = "12345 (mapio bench (v2)) S 1 12345 12345 0 -1 4194304 100 0 0 0 42 17 0 0 20 0 4 0 9999";
    assert_eq!(parse_proc_self_stat_times(line), Some(59));
    assert_eq!(parse_proc_self_stat_times("broken line"), None);
    assert!(own_process_times().is_some());
}

// ---- libaio and preadv2 (Engine::Libaio, Engine::Preadv2) ----

/// A heap buffer aligned for O_DIRECT (4096 bytes), freed on drop. The kernel reads and writes it while a request is in flight.
struct AlignedBuf(*mut u8, std::alloc::Layout);
impl AlignedBuf {
    fn new(len: usize) -> AlignedBuf {
        let layout = std::alloc::Layout::from_size_align(len, 4096).expect("layout");
        // SAFETY: the layout is non-zero; the pointer is checked below and freed by `drop` with the same layout.
        let p = unsafe { std::alloc::alloc_zeroed(layout) };
        assert!(!p.is_null(), "aligned buffer");
        AlignedBuf(p, layout)
    }
}
impl Drop for AlignedBuf {
    fn drop(&mut self) {
        // SAFETY: the buffer came from `alloc_zeroed` with this layout, and no request names it once its test has reaped them.
        unsafe { std::alloc::dealloc(self.0, self.1) };
    }
}

/// A folder under `test_root()` holding one `len`-byte file of 7s, and a check that the folder takes O_DIRECT. A folder
/// that refuses it (a tmpfs such as /dev/shm) prints SKIPPED with the reason and returns None: the test does not run.
fn direct_file(tag: &str, len: usize) -> Option<(std::path::PathBuf, std::path::PathBuf)> {
    let dir = crate::bench::test_root().join(format!("{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("test folder");
    let file = dir.join("aio.bin");
    let (f, _) = create_new(&file, false, false).expect("test file created");
    write_at(&f, &vec![7u8; len], 0).expect("test file filled");
    drop(f);
    match std::fs::OpenOptions::new().read(true).custom_flags(libc::O_DIRECT).open(&file) {
        Ok(_) => Some((dir, file)),
        Err(e) => {
            eprintln!("SKIPPED {tag}: {} refuses O_DIRECT ({e}); point MAPIO_TEST_DIR at an ext4 folder", dir.display());
            let _ = std::fs::remove_dir_all(&dir);
            None
        }
    }
}

/// `struct iocb` and `struct io_event` from <linux/aio_abi.h> (linux-libc-dev 6.8.0, WSL Ubuntu). The kernel reads the
/// iocb fields at io_submit and writes io_event back at io_getevents, so a wrong offset sends the request to the wrong
/// place. Both structs hold no pointers, so the layout is the same on 32-bit and 64-bit.
#[test]
fn aio_structs_match_linux_aio_abi() {
    use std::mem::{offset_of, size_of};
    assert_eq!(size_of::<Iocb>(), 64, "struct iocb is 64 bytes (\"/* 64 bytes */\")");
    assert_eq!(offset_of!(Iocb, aio_data), 0);
    #[cfg(target_endian = "little")]
    {
        assert_eq!(offset_of!(Iocb, aio_key), 8, "the header's little-endian branch: key first");
        assert_eq!(offset_of!(Iocb, aio_rw_flags), 12);
    }
    assert_eq!(offset_of!(Iocb, aio_lio_opcode), 16);
    assert_eq!(offset_of!(Iocb, aio_reqprio), 18);
    assert_eq!(offset_of!(Iocb, aio_fildes), 20);
    assert_eq!(offset_of!(Iocb, aio_buf), 24);
    assert_eq!(offset_of!(Iocb, aio_nbytes), 32);
    assert_eq!(offset_of!(Iocb, aio_offset), 40);
    assert_eq!(offset_of!(Iocb, aio_reserved2), 48);
    assert_eq!(offset_of!(Iocb, aio_flags), 56);
    assert_eq!(offset_of!(Iocb, aio_resfd), 60);
    assert_eq!(size_of::<IoEvent>(), 32, "struct io_event is 32 bytes");
    assert_eq!(offset_of!(IoEvent, data), 0);
    assert_eq!(offset_of!(IoEvent, obj), 8);
    assert_eq!(offset_of!(IoEvent, res), 16);
    assert_eq!(offset_of!(IoEvent, res2), 24);
    assert_eq!((IOCB_CMD_PREAD, IOCB_CMD_PWRITE, IOCB_CMD_FDSYNC), (0, 1, 3), "IOCB_CMD_ values, aio_abi.h");
}

/// One io_submit takes every queued request (queue depth honoured): eight reads queued, one submit call that returns 8,
/// and eight completions with their bytes, each carrying its own user data.
#[test]
fn aio_ring_takes_a_whole_batch_in_one_io_submit_and_reaps_each_read() {
    let Some((dir, file)) = direct_file("mapio-aio-batch", 1 << 20) else { return };
    let f = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_DIRECT).open(&file).expect("O_DIRECT open");
    let mut ring = AioRing::new(16).expect("io_setup at queue depth 16");
    let bufs: Vec<AlignedBuf> = (0..8).map(|_| AlignedBuf::new(4096)).collect();
    for (i, b) in bufs.iter().enumerate() {
        ring.push_rw(f.as_raw_fd(), b.0, 4096, (i * 4096) as u64, true, 100 + i as u64).expect("queued");
    }
    assert_eq!(ring.sq_unsubmitted(), 8, "eight requests queued, none submitted yet");
    assert_eq!(ring.submit(), Ok(8), "one io_submit call took all eight");
    assert_eq!(ring.sq_unsubmitted(), 0);
    let mut got = Vec::new();
    while got.len() < 8 {
        ring.enter_getevents(1, 5000).expect("io_getevents waits for a completion");
        ring.reap_cqes(&mut got);
    }
    got.sort();
    for (i, (ud, res)) in got.iter().enumerate() {
        assert_eq!(*ud, 100 + i as u64, "user data comes back with its request");
        assert_eq!(*res, 4096, "each read moved its 4096 bytes");
    }
    assert_eq!(ring.sq_space(), 16, "every control block went back to the pool");
    drop(ring);
    drop(f);
    let _ = std::fs::remove_dir_all(dir);
}

/// The libaio port: eight reads through the driver, byte counts right, and the accept stamp taken after the request was
/// queued and before the completion was reaped (TIMING-CONTRACT, Latency: submit split).
#[test]
fn libaio_port_counts_bytes_and_stamps_accept_between_queue_and_reap() {
    let Some((dir, file)) = direct_file("mapio-aio-port", 1 << 20) else { return };
    let id = ident_fd(std::fs::File::open(&file).expect("open").as_raw_fd()).expect("identity");
    let port = open_libaio_as(&file, 0x8000_0000, true, true, false, id).expect("libaio port opens with O_DIRECT");
    configure_io(&port, &[], PollMode::None, 8).expect("the AIO context builds at queue depth 8");
    assert_eq!(variant(&port), "libaio", "the port records the engine it runs on");
    assert_eq!(uring_state(&port), Some(true), "a libaio port is not a pread fallback");
    let bufs: Vec<AlignedBuf> = (0..8).map(|_| AlignedBuf::new(4096)).collect();
    let mut slots: Vec<Box<Slot>> = bufs.iter().map(|b| Slot::new(b.0, 4096)).collect();
    for (i, s) in slots.iter_mut().enumerate() {
        // SAFETY: each slot's buffer belongs to `bufs`, which outlives the port (dropped after it below).
        unsafe { submit(&port, s, (i * 4096) as u64, true).expect("read queued") };
    }
    let mut out = Vec::with_capacity(64);
    let mut done: Vec<*mut Slot> = Vec::new();
    while done.len() < 8 {
        wait(&port, &mut out, 5000);
        done.extend(out.iter().copied());
    }
    let reaped = std::time::Instant::now();
    let mut bytes = 0i64;
    for sp in &done {
        // SAFETY: the port hands back each slot it was given, and the slots are alive until this loop ends.
        let s = unsafe { &**sp };
        assert_eq!(s.res, 4096, "the read moved its bytes");
        bytes += s.res as i64;
        let issued = s.issued.expect("the accept stamp is taken at the submit call");
        assert!(s.start <= issued, "accept is not before the request was queued");
        assert!(issued <= reaped, "accept is not after the completion was reaped");
    }
    assert_eq!(bytes, 8 * 4096);
    drop(port);
    drop(slots);
    drop(bufs);
    let _ = std::fs::remove_dir_all(dir);
}

/// preadv2/pwritev2 with RWF flags on the blocking path: the bytes land where asked, a flag the kernel does not know is
/// refused by the probe with EOPNOTSUPP before any request, and `None` keeps the plain pread/pwrite path.
#[test]
fn preadv2_reads_and_writes_and_refuses_an_unknown_flag_before_any_io() {
    let dir = crate::bench::test_root().join(format!("mapio-preadv2-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("test folder");
    let file = dir.join("p.bin");
    let (f, _) = create_new(&file, false, false).expect("test file created");
    write_at(&f, &vec![5u8; 8192], 0).expect("test file filled");
    let mut buf = vec![0u8; 4096];
    assert_eq!(read_at_rwf(&f, &mut buf, 4096, Some(0)).expect("preadv2 reads"), 4096);
    assert!(buf.iter().all(|&b| b == 5), "the second page holds the fill");
    rwf_probe(&f, 0).expect("no flags are always accepted");
    let unknown = rwf_probe(&f, 0x4000_0000).expect_err("an unknown flag is refused");
    assert_eq!(unknown.raw_os_error(), Some(libc::EOPNOTSUPP), "the kernel's EOPNOTSUPP, from the probe");
    let six = vec![6u8; 4096];
    assert_eq!(write_at_rwf(&f, &six, 0, Some(crate::bench::io_knobs::RWF_DSYNC)).expect("pwritev2 with RWF_DSYNC"), 4096);
    assert_eq!(write_at_rwf(&f, &six, 0, None).expect("plain pwrite"), 4096);
    assert_eq!(read_at(&f, &mut buf, 0).expect("plain pread"), 4096);
    assert!(buf.iter().all(|&b| b == 6), "both writes landed");
    drop(f);
    let _ = std::fs::remove_dir_all(dir);
}

/// A libaio port flushes through its context: IOCB_CMD_FDSYNC is queued and reaped like a request. A flush before the
/// context exists is refused (it never builds an io_uring ring in its place).
#[test]
fn libaio_flush_is_an_fdatasync_through_the_context() {
    let Some((dir, file)) = direct_file("mapio-aio-flush", 1 << 20) else { return };
    let id = ident_fd(std::fs::File::open(&file).expect("open").as_raw_fd()).expect("identity");
    let unconfigured = open_libaio_as(&file, 0xC000_0000, true, true, false, id).expect("libaio port opens read-write");
    assert!(flush_result(&unconfigured).is_err(), "no context yet: the flush is refused, not run on another ring");
    drop(unconfigured);
    let port = open_libaio_as(&file, 0xC000_0000, true, true, false, id).expect("libaio port opens read-write");
    configure_io(&port, &[], PollMode::None, 8).expect("the context builds at queue depth 8");
    let buf = AlignedBuf::new(4096);
    let mut s = Slot::new(buf.0, 4096);
    // SAFETY: the buffer outlives the port (dropped after it below) and the request is reaped before the slot is read.
    unsafe { submit(&port, &mut s, 0, false).expect("O_DIRECT write queued") };
    let mut out = Vec::with_capacity(8);
    let mut done = 0;
    while done < 1 {
        wait(&port, &mut out, 5000);
        done += out.len();
    }
    assert_eq!(s.res, 4096, "the O_DIRECT write moved its bytes");
    flush_result(&port).expect("the flush completes through the context");
    drop(port);
    drop(s);
    drop(buf);
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(target_os = "linux")]
fn replaced_file_is_refused_in(dir: &std::path::Path) {
    let base = dir.join(format!("mapio-ident-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let file = base.join("t.tmp");
    let result = std::panic::catch_unwind(|| {
        let (f, id) = create_new(&file, false, false).unwrap();
        write_at(&f, &[9u8; 4096], 0).unwrap();
        drop(f);
        let s = open_sync(&file, false, false, false, id).expect("the same file opens after its writes (ctime changed)");
        drop(s);
        std::fs::remove_file(&file).unwrap();
        std::fs::write(&file, [1u8; 4096]).unwrap();
        assert!(open_sync(&file, false, false, false, id).is_err(), "a replaced file is refused");
        std::fs::remove_file(&file).unwrap();
        let (f2, id2) = create_new(&file, false, false).unwrap();
        drop(f2);
        let link = base.join("other");
        std::fs::hard_link(&file, &link).unwrap();
        assert!(open_sync(&file, false, false, false, id2).is_err(), "a hard-linked file is refused");
    });
    release_keep_alive();
    let _ = std::fs::remove_dir_all(&base);
    assert!(result.is_ok());
}

#[cfg(target_os = "linux")]
#[test]
fn file_identity_holds_on_the_temp_dir_file_system() {
    replaced_file_is_refused_in(&std::env::temp_dir());
}

#[cfg(target_os = "linux")]
#[test]
fn file_identity_holds_on_tmpfs() {
    let shm = std::path::Path::new("/dev/shm");
    if shm.is_dir() {
        replaced_file_is_refused_in(shm);
    }
}

#[test]
fn flush_limit_unset_is_the_default_zero_is_no_limit_and_a_named_value_is_seconds() {
    use std::time::Duration;
    assert_eq!(flush_limit_for(None), Some(Duration::from_secs(super::super::spec::DEFAULT_FLUSH_TIMEOUT_S)), "unset is the 600 s default");
    assert_eq!(flush_limit_for(Some(0)), None, "0 waits without limit");
    assert_eq!(flush_limit_for(Some(90)), Some(Duration::from_secs(90)));
    // A limit too large to add to the clock has no deadline instead of panicking (checked_add in flush_uring).
    let huge = flush_limit_for(Some(u64::MAX));
    assert!(std::time::Instant::now().checked_add(huge.unwrap()).is_none());
}

// ---- E-RAW-LINUX: a raw run names one whole namespace (`/dev/nvmeCnN`), resolved by name, behind the same audit and hold ----

/// A sysfs/dev fixture in the scratch folder: two namespaces of one controller that report the same serial (the controller's),
/// as on a multi-namespace NVMe drive. Nothing here is a device node. `None` when no scratch folder is set (the test returns).
fn namespace_fixture(tag: &str) -> Option<(std::path::PathBuf, std::path::PathBuf, std::path::PathBuf)> {
    let root = crate::bench::scratch_dir(tag)?;
    let _ = std::fs::remove_dir_all(&root);
    let (sys, dev) = (root.join("sys"), root.join("dev"));
    std::fs::create_dir_all(&dev).unwrap();
    for (name, minor) in [("nvme1n1", 4u32), ("nvme1n2", 5)] {
        let d = sys.join("block").join(name);
        std::fs::create_dir_all(d.join("device")).unwrap();
        std::fs::write(d.join("dev"), format!("259:{minor}\n")).unwrap();
        std::fs::write(d.join("device/serial"), "SN-SHARED\n").unwrap();
        std::fs::write(d.join("device/model"), "Fixture E18\n").unwrap();
        std::fs::write(dev.join(name), b"").unwrap();
    }
    Some((root, sys, dev))
}

#[test]
fn a_named_namespace_resolves_on_a_controller_whose_namespaces_share_one_serial() {
    let Some((_root, sys, dev)) = namespace_fixture("ep_named_ns_resolve") else { return };
    // The controller-number resolver refuses here: the serial names the controller, not one namespace.
    assert!(resolve_canonical_block_device(&sys, &dev, 1, Some("SN-SHARED")).is_err());
    // The named resolver takes the namespace the path names and checks its serial.
    let d = resolve_named_namespace(&sys, &dev, "nvme1n2", "SN-SHARED").unwrap();
    assert_eq!((d.name.as_str(), d.dev_path.clone(), d.major, d.minor), ("nvme1n2", dev.join("nvme1n2"), 259, 5));
}

#[test]
fn a_named_namespace_refuses_another_serial_an_absent_name_a_non_namespace_and_a_blank_serial() {
    let Some((_root, sys, dev)) = namespace_fixture("ep_named_ns_refuse") else { return };
    let e = resolve_named_namespace(&sys, &dev, "nvme1n1", "SN-OTHER").unwrap_err();
    assert!(e.contains("serial mismatch"), "{e}");
    let e = resolve_named_namespace(&sys, &dev, "nvme1n9", "SN-SHARED").unwrap_err();
    assert!(e.contains("nvme1n9"), "{e}");
    let e = resolve_named_namespace(&sys, &dev, "nvme1", "SN-SHARED").unwrap_err();
    assert!(e.contains("namespace"), "a controller name is not a namespace: {e}");
    assert!(resolve_named_namespace(&sys, &dev, "nvme1n1", "  ").is_err(), "a blank serial never identifies a namespace");
}

#[test]
fn a_named_namespace_with_a_partition_a_holder_a_swap_or_root_on_it_is_refused_for_writes() {
    let proc_none = "";
    // Partition: sysfs shows a partition under the namespace.
    let Some((_r1, sys, dev)) = namespace_fixture("ep_named_ns_part") else { return };
    std::fs::create_dir_all(sys.join("block/nvme1n1/nvme1n1p1")).unwrap();
    std::fs::write(sys.join("block/nvme1n1/nvme1n1p1/partition"), "1\n").unwrap();
    let d = resolve_named_namespace(&sys, &dev, "nvme1n1", "SN-SHARED").unwrap();
    let a = inspect_block_safety_with_proc_text(&sys, &dev, &d, proc_none, "").unwrap();
    assert!(a.has_partitions && a.has_formatted_volume);
    let e = plan_open_with_audit(&d, &a, true, true, true).unwrap_err().to_string();
    assert!(e.contains("partitions"), "{e}");
    // Holder: a dm device stacked on the namespace.
    let Some((_r2, sys, dev)) = namespace_fixture("ep_named_ns_holder") else { return };
    std::fs::create_dir_all(sys.join("block/nvme1n1/holders/dm-0")).unwrap();
    let d = resolve_named_namespace(&sys, &dev, "nvme1n1", "SN-SHARED").unwrap();
    let a = inspect_block_safety_with_proc_text(&sys, &dev, &d, proc_none, "").unwrap();
    assert!(a.has_holders);
    let e = plan_open_with_audit(&d, &a, true, true, true).unwrap_err().to_string();
    assert!(e.contains("holders"), "{e}");
    // Mounted as root: the namespace's source is the root filesystem.
    let Some((_r3, sys, dev)) = namespace_fixture("ep_named_ns_root") else { return };
    let d = resolve_named_namespace(&sys, &dev, "nvme1n1", "SN-SHARED").unwrap();
    let root_mount = "40 29 259:4 / / rw,relatime - ext4 /dev/nvme1n1 rw\n";
    let a = inspect_block_safety_with_proc_text(&sys, &dev, &d, root_mount, "").unwrap();
    assert!(a.is_boot_system_paging && a.mounted, "root on the namespace is the boot/system disk");
    assert!(plan_open_with_audit(&d, &a, true, true, true).is_err());
    // Swap on the namespace.
    let Some((_r4, sys, dev)) = namespace_fixture("ep_named_ns_swap") else { return };
    let d = resolve_named_namespace(&sys, &dev, "nvme1n1", "SN-SHARED").unwrap();
    let swaps = "Filename\tType\tSize\tUsed\tPriority\n/dev/nvme1n1\tpartition\t1024\t0\t-2\n";
    let a = inspect_block_safety_with_proc_text(&sys, &dev, &d, proc_none, swaps).unwrap();
    assert!(a.is_boot_system_paging && a.has_formatted_volume, "swap on the namespace is refused");
    // A clean namespace is not refused by the audit (only the coordinator hold is missing).
    let Some((_r5, sys, dev)) = namespace_fixture("ep_named_ns_clean") else { return };
    let d = resolve_named_namespace(&sys, &dev, "nvme1n2", "SN-SHARED").unwrap();
    let a = inspect_block_safety_with_proc_text(&sys, &dev, &d, proc_none, "").unwrap();
    assert!(!a.mounted && !a.has_holders && !a.has_partitions && !a.is_boot_system_paging && !a.has_formatted_volume);
    let e = plan_open_with_audit(&d, &a, true, true, true).unwrap_err().to_string();
    assert!(e.contains("coordinator"), "a clean namespace still needs the coordinator hold: {e}");
}

// ---- The format hold on the coordinator's namespace: the shared order (`format_hold`) on the real VolumeLocks ----

fn unheld_locks() -> VolumeLocks {
    VolumeLocks {
        file: None,
        held: None,
        o_excl: true,
        binding: std::sync::Mutex::new(None),
        format_hold: std::sync::Mutex::new(None),
        refusal: std::sync::Mutex::new(None),
        armed: std::sync::Mutex::new(None),
    }
}

#[test]
fn fmt_hold_never_runs_the_format_when_the_handle_is_released() {
    let lock = unheld_locks();
    let ran = Cell::new(false);
    let r: Result<(), String> = lock.with_format_hold(
        crate::bench::offline::HoldReason::FormatUnverified,
        None,
        |_gate| {
            ran.set(true);
            Ok(())
        },
        |_: &String| false,
        |_: &()| false,
        |m: String| m,
        |m: String| m,
        |_| Ok(()),
    );
    assert!(!ran.get(), "no secure erase runs without a held handle");
    assert!(r.unwrap_err().starts_with("Refused:"));
    assert!(!lock.guard_not_owned(), "an O_EXCL hold belongs to MapIO on Linux");
}

#[test]
fn fmt_hold_refuses_an_exclusive_hold_that_was_never_bound_to_a_device() {
    let Some((dir, dev)) = scratch_block_stand_in("mapio-fmt-hold-unbound") else { return };
    let lock = acquire_coordinator_handle(&dev.dev_path, true).expect("exclusive stand-in hold");
    let ran = Cell::new(false);
    let r: Result<(), String> = lock.with_format_hold(
        crate::bench::offline::HoldReason::FormatUnverified,
        None,
        |_gate| {
            ran.set(true);
            Ok(())
        },
        |_: &String| false,
        |_: &()| false,
        |m: String| m,
        |m: String| m,
        |_| Ok(()),
    );
    assert!(!ran.get(), "an unbound hold sends nothing");
    assert!(r.unwrap_err().contains("does not hold"));
    drop(lock);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fmt_hold_flock_stand_in_is_not_exclusive_so_nothing_is_sent() {
    let Some((dir, dev)) = scratch_block_stand_in("mapio-fmt-hold-flock") else { return };
    let lock = acquire_coordinator_handle(&dev.dev_path, false).expect("flock stand-in hold");
    lock.bind_identity(&dev, "SERIAL_NVME0N1", BlockSafetyAudit::default());
    let ran = Cell::new(false);
    let r: Result<(), String> = lock.with_format_hold(
        crate::bench::offline::HoldReason::FormatUnverified,
        None,
        |_gate| {
            ran.set(true);
            Ok(())
        },
        |_: &String| false,
        |_: &()| false,
        |m: String| m,
        |m: String| m,
        |_| Ok(()),
    );
    assert!(!ran.get(), "a flock is not kernel-exclusive: no secure erase");
    assert!(r.unwrap_err().contains("does not hold"));
    drop(lock);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fmt_hold_an_unproven_erase_keeps_its_hold_until_it_is_taken_back() {
    let Some((dir, dev)) = scratch_block_stand_in("mapio-fmt-hold-kept") else { return };
    let serial = format!("KEPT-{}", std::process::id());
    let lock = acquire_coordinator_handle(&dev.dev_path, false).expect("stand-in hold");
    lock.bind_identity(&dev, &serial, BlockSafetyAudit::default());
    *lock.format_hold.lock().unwrap() = Some(crate::bench::offline::HoldReason::SanitizeUnverified);
    let e = lock.finish_with(None).unwrap_err();
    assert!(e.contains("is kept, not released") && e.contains("Verify") && e.contains(&serial), "{e}");
    assert!(acquire_coordinator_handle(&dev.dev_path, false).is_err(), "nothing else can take the disk");
    let back = take_kept(&serial).expect("the hold is there for the user's Verify");
    assert!(take_kept(&serial).is_none());
    assert_eq!(back.bound_namespace(), Some(dev.name.clone()));
    // a check that did not pass drops the lock: it is kept again, not freed
    drop(back);
    let back = take_kept(&serial).expect("kept again");
    // a check that passed clears the hold first, and then the disk is free
    *back.format_hold.lock().unwrap() = None;
    drop(back);
    assert!(take_kept(&serial).is_none());
    assert!(acquire_coordinator_handle(&dev.dev_path, false).is_ok(), "the disk is free again");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fmt_hold_pre_send_refuses_a_device_whose_identity_does_not_re_read() {
    let Some((dir, dev)) = scratch_block_stand_in("mapio-fmt-hold-presend") else { return };
    let lock = acquire_coordinator_handle(&dev.dev_path, true).expect("exclusive stand-in hold");
    lock.bind_identity(&dev, "SERIAL_NVME0N1", BlockSafetyAudit::default());
    // A regular file is not a block device: the live-fd check refuses before anything is recorded or sent.
    let ran = Cell::new(false);
    let r: Result<(), String> = lock.with_format_hold(
        crate::bench::offline::HoldReason::FormatUnverified,
        None,
        |_gate| {
            ran.set(true);
            Ok(())
        },
        |_: &String| false,
        |_: &()| false,
        |m: String| m,
        |m: String| m,
        |_| Ok(()),
    );
    assert!(!ran.get(), "a device that does not re-read as a block device sends nothing");
    assert!(r.unwrap_err().contains("not a block device"));
    drop(lock);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fmt_hold_refuses_raw_writes_after_an_unverified_format_and_still_allows_reads() {
    let Some((dir, dev)) = scratch_block_stand_in("mapio-fmt-hold-unverified") else { return };
    let lock = acquire_coordinator_handle(&dev.dev_path, true).expect("hold");
    assert!(require_coordinator_hold(&dev.dev_path, true).is_ok(), "a clean hold allows a write");
    lock.note_refusal("the readback did not verify");
    let e = require_coordinator_hold(&dev.dev_path, true).unwrap_err().to_string();
    assert!(e.contains("readback did not verify"), "{e}");
    assert!(require_coordinator_hold(&dev.dev_path, false).is_ok(), "reads stay allowed");
    drop(lock);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[cfg(any(target_arch = "x86", target_arch = "x86_64", target_arch = "arm", target_arch = "aarch64", target_arch = "riscv64"))]
fn blkgetsize64_request_code_follows_the_size_of_size_t() {
    // _IOR(0x12, 114, size_t): direction read (2) in bits 31..30, size in bits 29..16, type 0x12, number 114.
    assert_eq!(blkgetsize64_request(8), 0x8008_1272, "64-bit size_t");
    assert_eq!(blkgetsize64_request(4), 0x8004_1272, "32-bit size_t");
    #[cfg(target_pointer_width = "64")]
    assert_eq!(BLKGETSIZE64, 0x8008_1272);
}

#[test]
fn a_lock_with_no_bound_identity_names_no_namespace() {
    assert_eq!(unheld_locks().bound_namespace(), None);
}

// ---- The controller link and the two disk-number resolvers, over a sysfs tree built in a temp folder ----

/// A sysfs and dev tree in the kernel's shape for one controller with one namespace. `devices/nvme0/serial` is the controller's
/// serial, `block/nvme0n1/device` is the kernel's link to that controller, and `block/nvme0n1/dev` holds the major:minor.
fn controller_link_tree(tag: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!("mapio-ctrl-link-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let sys = root.join("sys");
    std::fs::create_dir_all(sys.join("devices/nvme0")).unwrap();
    std::fs::write(sys.join("devices/nvme0/serial"), "CTRL-LINK-SERIAL\n").unwrap();
    std::fs::create_dir_all(sys.join("block/nvme0n1")).unwrap();
    std::fs::write(sys.join("block/nvme0n1/dev"), "259:0\n").unwrap();
    std::os::unix::fs::symlink("../../devices/nvme0", sys.join("block/nvme0n1/device")).unwrap();
    std::fs::create_dir_all(root.join("dev")).unwrap();
    std::fs::write(root.join("dev/nvme0n1"), b"").unwrap();
    root
}

#[test]
fn the_controller_of_a_namespace_comes_from_its_link_not_its_name() {
    let root = controller_link_tree("link-not-name");
    let sys_block = root.join("sys/block");
    assert_eq!(crate::purge::admin::controller_of_namespace(&sys_block, "nvme0n1"), Ok(("nvme0".to_string(), 1)));
    // The name says controller 3; the kernel's link says nvme0, and the link decides.
    std::fs::create_dir_all(sys_block.join("nvme3n1")).unwrap();
    std::os::unix::fs::symlink("../../devices/nvme0", sys_block.join("nvme3n1/device")).unwrap();
    assert_eq!(crate::purge::admin::controller_of_namespace(&sys_block, "nvme3n1"), Ok(("nvme0".to_string(), 1)));
    // A namespace with no controller link is refused.
    std::fs::create_dir_all(sys_block.join("nvme5n1")).unwrap();
    assert!(crate::purge::admin::controller_of_namespace(&sys_block, "nvme5n1").unwrap_err().contains("no controller link"));
    // A link that names something other than an nvme controller is refused.
    std::fs::create_dir_all(root.join("sys/devices/sda")).unwrap();
    std::fs::create_dir_all(sys_block.join("nvme6n1")).unwrap();
    std::os::unix::fs::symlink("../../devices/sda", sys_block.join("nvme6n1/device")).unwrap();
    assert!(crate::purge::admin::controller_of_namespace(&sys_block, "nvme6n1").unwrap_err().contains("not an nvme controller"));
    // A name that is not a namespace is refused before the link is read.
    assert!(crate::purge::admin::controller_of_namespace(&sys_block, "sda").unwrap_err().contains("not an NVMe namespace"));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_two_disk_number_resolvers_agree_on_one_controller_fixture() {
    let root = controller_link_tree("resolvers-agree");
    let (sys, dev) = (root.join("sys"), root.join("dev"));
    // The raw-run resolver (lock path) and the purge target (Format path) must name the same namespace and controller.
    let canonical = resolve_canonical_block_device(&sys, &dev, 0, Some("CTRL-LINK-SERIAL")).unwrap();
    let (purge_name, purge_ctrl) = crate::purge::linux_dev::target_in(&sys.join("block"), 0).unwrap();
    assert_eq!(canonical.name, purge_name, "both resolvers name nvme0n1");
    assert_eq!(purge_ctrl, "/dev/nvme0", "the purge sends to the controller the namespace links to");
    let listed = crate::probe::serial_guard::linux_disk_ids(&sys.join("block")).unwrap();
    assert_eq!(listed[0].0, canonical.name);
    assert_eq!(listed[0].1.serial, canonical.serial, "the disk list and the canonical resolver read one serial");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn related_drift_lets_a_format_erase_partitions_but_refuses_anything_new_or_a_lost_disk() {
    let set = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<std::collections::BTreeSet<String>>();
    let devs = |v: &[(u32, u32)]| v.iter().copied().collect::<std::collections::BTreeSet<(u32, u32)>>();
    let base = BlockSafetyAudit {
        related_names: set(&["nvme0n1", "nvme0n1p1", "nvme0n1p2"]),
        related_devnos: devs(&[(259, 0), (259, 1), (259, 2)]),
        has_partitions: true,
        ..BlockSafetyAudit::default()
    };
    // The Format erased both partitions: the whole disk remains, nothing new appeared.
    let erased = BlockSafetyAudit { related_names: set(&["nvme0n1"]), related_devnos: devs(&[(259, 0)]), ..BlockSafetyAudit::default() };
    assert_eq!(related_drift(&base, &erased, "nvme0n1"), None, "erased partitions are the purge's own effect");
    // The whole disk is gone from the list: refused.
    let lost = BlockSafetyAudit { related_names: set(&["nvme0n1p1"]), related_devnos: devs(&[(259, 1)]), ..BlockSafetyAudit::default() };
    assert!(related_drift(&base, &lost, "nvme0n1").is_some(), "the whole disk must still be there");
    // A device that was not there at the hold appeared: refused.
    let grew = BlockSafetyAudit { related_names: set(&["nvme0n1", "dm-0"]), related_devnos: devs(&[(259, 0), (253, 0)]), ..BlockSafetyAudit::default() };
    assert!(related_drift(&base, &grew, "nvme0n1").is_some(), "a new related device is refused even when partitions went");
    // Partitions still there and unchanged: no drift.
    assert_eq!(related_drift(&base, &base, "nvme0n1"), None);
    // A disk with no partitions at the hold: any change in the related set is refused.
    let bare = BlockSafetyAudit { related_names: set(&["nvme0n1"]), related_devnos: devs(&[(259, 0)]), ..BlockSafetyAudit::default() };
    assert_eq!(related_drift(&bare, &bare, "nvme0n1"), None);
    let bare_grew = BlockSafetyAudit { related_names: set(&["nvme0n1", "nvme0n1p1"]), related_devnos: devs(&[(259, 0), (259, 1)]), has_partitions: true, ..BlockSafetyAudit::default() };
    assert!(related_drift(&bare, &bare_grew, "nvme0n1").is_some(), "a partition that appeared since the hold is refused");
}

// ---- Partition signatures, the multipath link, and the two disk-number meanings (fixtures in a temp folder) ----

/// A sysfs and dev tree with one controller `ctrl` for each `(namespace, controller, serial)` entry: `devices/<ctrl>/serial` holds
/// the serial, `block/<ns>/device` is the kernel's link to the controller, `block/<ns>/dev` the major:minor, `dev/<ns>` the node.
fn named_controller_tree(tag: &str, namespaces: &[(&str, &str, &str)]) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!("mapio-named-tree-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let sys = root.join("sys");
    std::fs::create_dir_all(root.join("dev")).unwrap();
    for (i, (ns, ctrl, serial)) in namespaces.iter().enumerate() {
        std::fs::create_dir_all(sys.join("devices").join(ctrl)).unwrap();
        std::fs::write(sys.join("devices").join(ctrl).join("serial"), serial).unwrap();
        std::fs::create_dir_all(sys.join("block").join(ns)).unwrap();
        std::fs::write(sys.join("block").join(ns).join("dev"), format!("259:{i}")).unwrap();
        std::os::unix::fs::symlink(format!("../../devices/{ctrl}"), sys.join("block").join(ns).join("device")).unwrap();
        std::fs::write(root.join("dev").join(ns), b"").unwrap();
    }
    root
}

#[test]
fn the_controller_behind_a_multipath_head_is_refused_not_guessed() {
    let root = named_controller_tree("multipath", &[("nvme0n1", "nvme-subsys0", "MP-SERIAL")]);
    let e = crate::purge::admin::controller_of_namespace(&root.join("sys/block"), "nvme0n1").unwrap_err();
    assert!(e.contains("multipath") && e.contains("nothing was sent"), "{e}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_purge_and_the_run_mean_the_same_disk_by_a_number() {
    // Sorted by name nvme10n1 comes before nvme1n1, and another disk can come before both: the number is never a place in a list.
    let root = named_controller_tree("one-number", &[("nvme0n1", "nvme0", "SER-A"), ("nvme10n1", "nvme10", "SER-X"), ("nvme1n1", "nvme1", "SER-B"), ("nvme2n1", "nvme2", "SER-C"), ("nvme2n2", "nvme2", "SER-C")]);
    let (sys, dev) = (root.join("sys"), root.join("dev"));
    for (n, serial, name) in [(0, "SER-A", "nvme0n1"), (1, "SER-B", "nvme1n1"), (10, "SER-X", "nvme10n1")] {
        assert_eq!(resolve_canonical_block_device(&sys, &dev, n, Some(serial)).unwrap().name, name);
        assert_eq!(crate::purge::linux_dev::target_in(&sys.join("block"), n), Ok((name.to_string(), format!("/dev/nvme{n}"))));
    }
    assert!(crate::purge::linux_dev::target_in(&sys.join("block"), 2).unwrap_err().contains("more than one namespace"));
    assert!(crate::purge::linux_dev::target_in(&sys.join("block"), 3).unwrap_err().contains("no namespace"));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn partition_extents_come_from_sysfs_and_an_unreadable_partition_is_an_error() {
    let root = std::env::temp_dir().join(format!("mapio-part-extents-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let disk = root.join("nvme0n1");
    std::fs::create_dir_all(disk.join("nvme0n1p1")).unwrap();
    std::fs::write(disk.join("nvme0n1p1/partition"), "1").unwrap();
    std::fs::write(disk.join("nvme0n1p1/start"), "2048").unwrap();
    std::fs::write(disk.join("nvme0n1p1/size"), "1000").unwrap();
    std::fs::create_dir_all(disk.join("queue")).unwrap();
    assert_eq!(partition_extents(&root, "nvme0n1"), Ok(vec![(2048 * 512, 1000 * 512)]), "the queue directory is not a partition");
    std::fs::create_dir_all(disk.join("nvme0n1p2")).unwrap();
    std::fs::write(disk.join("nvme0n1p2/partition"), "2").unwrap();
    std::fs::write(disk.join("nvme0n1p2/size"), "10").unwrap();
    assert!(partition_extents(&root, "nvme0n1").unwrap_err().contains("not readable"), "a partition with no start is refused");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_filesystem_in_a_partition_is_found_and_a_table_inside_one_is_never_taken_as_the_disks_table() {
    let mut fat = vec![0u8; 4096];
    fat[54..57].copy_from_slice(b"FAT");
    fat[510] = 0x55;
    fat[511] = 0xAA;
    let mut gpt = vec![0u8; 4096];
    gpt[512..520].copy_from_slice(b"EFI PART");
    let blank = vec![0u8; 4096];
    let disk = [fat.clone(), blank.clone(), gpt.clone()].concat();
    let read = |off: u64, len: usize| -> Result<Vec<u8>, String> {
        let start = off as usize;
        let end = (start + len).min(disk.len());
        Ok(disk[start..end].to_vec())
    };
    let found = partition_signatures(&[(0, 4096), (4096, 4096), (8192, 4096)], read).unwrap();
    assert_eq!(found, vec!["FAT filesystem", PARTITION_CONTENT_SIGNATURE], "the blank partition is clean; the GPT inside a partition is content, not the disk's table");
    let failing = partition_signatures(&[(0, 4096)], |_, _| Err("EIO".to_string()));
    assert!(failing.is_err(), "an unreadable partition is an error, never clean");
    // The combined choice: a filesystem or content finding beats the whole disk's own table.
    assert_eq!(combine_signatures(&["GPT partition table", "FAT filesystem"]), Some("FAT filesystem"));
    assert_eq!(combine_signatures(&["GPT partition table"]), Some("GPT partition table"));
    assert_eq!(combine_signatures(&[]), None);
}

fn writer_marker(pid: u32, boot_id: &str, proc_start: u64) -> super::super::offline::Marker {
    super::super::offline::Marker {
        want: None,
        sanitize: None,
        hold: Some("format".into()),
        serial: "SERIAL_WRITER".into(),
        model: "Test".into(),
        pid,
        started_ms: 5,
        boot_ms: 0,
        tick_ms: 0,
        disk_number: 0,
        serial_hash: String::new(),
        nsid: Some(1),
        boot_id: boot_id.into(),
        proc_start,
    }
}

#[test]
fn a_writer_is_gone_only_on_proof_and_an_unknown_writer_stays_alive() {
    let m = writer_marker(4242, "boot-a", 9000);
    assert!(!writer_gone_by(&writer_marker(0, "boot-a", 9000), Some("boot-b"), Some(1)), "pid 0 is never proof");
    assert!(writer_gone_by(&m, Some("boot-b"), Some(9000)), "a different boot id proves the writer gone");
    assert!(!writer_gone_by(&m, Some("boot-a"), Some(9000)), "same boot and same start time: the writer may be running");
    assert!(writer_gone_by(&m, Some("boot-a"), Some(9001)), "the pid now starts at another time: its writer is gone");
    assert!(!writer_gone_by(&m, Some("boot-a"), None), "an unreadable or ESRCH process entry is alive, not gone");
    assert!(!writer_gone_by(&m, None, None), "no boot id and no start time is no proof");
    assert!(!writer_gone_by(&writer_marker(4242, "", 0), Some("boot-b"), Some(1)), "a marker with no recorded boot id or start time is not decided by either");
    assert!(writer_gone_by(&writer_marker(4242, "", 9000), None, Some(1)), "the recorded start time alone can prove the writer gone");
}

#[test]
fn the_start_time_is_field_22_after_the_last_parenthesis_even_with_spaces_in_the_name() {
    let stat = "42 (a b) S 1 1 1 0 -1 4194560 0 0 0 0 0 0 0 0 20 0 1 0 987654 0 0";
    assert_eq!(parse_proc_start(stat), Some(987654));
    assert_eq!(parse_proc_start("42 (x) S 1"), None, "a short stat line is unreadable");
    assert_eq!(parse_proc_start("no parenthesis here"), None);
}

#[test]
fn the_same_writer_is_the_pid_and_start_time_and_nothing_else() {
    let checked = writer_marker(10, "b", 1);
    let mut on_disk = checked.clone();
    assert!(same_writer_as(&on_disk, checked.pid, checked.started_ms));
    on_disk.pid = 11;
    assert!(!same_writer_as(&on_disk, checked.pid, checked.started_ms), "another writer's marker is kept");
    on_disk.pid = 10;
    on_disk.started_ms = 6;
    assert!(!same_writer_as(&on_disk, checked.pid, checked.started_ms), "a re-written marker with a new start time is kept");
}

#[test]
fn a_device_number_decodes_as_the_kernel_encodes_it() {
    assert_eq!(devno_of(0x0801), (8, 1), "sda1");
    assert_eq!(devno_of(0x0001_0300), (259, 0), "nvme0n1");
    assert_eq!(devno_of(0x0011_032c), (259, 300), "a minor above 255 uses the high bits");
}

#[test]
fn the_proc_scan_finds_another_holder_and_counts_entries_it_cannot_read() {
    let root = std::env::temp_dir().join(format!("mapio-proc-scan-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let proc_fs = root.join("proc");
    for d in ["100/fd", "101/fd", "42/fd", "300"] {
        std::fs::create_dir_all(proc_fs.join(d)).unwrap();
    }
    // Each fd is a link, as in /proc: a device fd links into /dev.
    std::os::unix::fs::symlink("/dev/nvme0n1", proc_fs.join("100/fd/3")).unwrap();
    std::os::unix::fs::symlink("/dev/nvme0n1", proc_fs.join("101/fd/4")).unwrap();
    std::os::unix::fs::symlink("/dev/nvme0n1", proc_fs.join("42/fd/0")).unwrap();
    std::fs::create_dir_all(proc_fs.join("self")).unwrap();
    // pid 200 has an `fd` that is a file, not a directory: its open files cannot be listed.
    std::fs::create_dir_all(proc_fs.join("200")).unwrap();
    std::fs::write(proc_fs.join("200/fd"), "").unwrap();
    let devnos: std::collections::BTreeSet<(u32, u32)> = [(8, 16)].into_iter().collect();
    let classify = |p: &std::path::Path| -> Result<Option<(u32, u32)>, std::io::Error> {
        if p.ends_with("100/fd/3") || p.ends_with("42/fd/0") {
            Ok(Some((8, 16)))
        } else if p.ends_with("101/fd/4") {
            Err(std::io::Error::from_raw_os_error(libc::EACCES))
        } else {
            Ok(None)
        }
    };
    let scan = scan_proc_fds_with(&proc_fs, &devnos, (42, Some(0), None), PROC_SCAN_BUDGET, std::sync::Arc::new(classify));
    assert_eq!(scan.holders, vec!["pid 100 fd 3".to_string()], "only held fd 0 of pid 42 is skipped; pid 100 holds the disk");
    let scan = scan_proc_fds_with(&proc_fs, &devnos, (42, Some(1), Some(2)), PROC_SCAN_BUDGET, std::sync::Arc::new(classify));
    assert!(scan.holders.iter().any(|s| s == "pid 42 fd 0"), "another fd in this process must refuse");
    assert_eq!(scan.unchecked, 2, "pid 200's fd list and pid 101's fd 4 could not be checked");
    assert!(!scan.timed_out);
    let _ = std::fs::remove_dir_all(&root);
}

/// The mountinfo text the scan tests use. Mount 25 is `/dev` (no `nodev`), mount 36 is `/mnt/fuse` (`nodev`), and mount 37 is a
/// nested `/mnt/fuse/rw` without `nodev`.
const SCAN_MOUNTINFO: &str = "25 1 0:22 / /dev rw,nosuid,relatime shared:2 - devtmpfs udev rw\n\
36 25 0:31 / /mnt/fuse rw,nosuid,nodev,relatime - fuse.sshfs host:/ rw\n\
37 36 0:32 / /mnt/fuse/rw rw,relatime - ext4 /dev/sda1 rw\n";

/// A `/proc` tree with one other process (pid 100): its mount table, and one fd per `(number, link target, mount ID)`, with the
/// fdinfo that names the mount ID. Returns the root (to remove) and the proc root.
fn scan_fixture(tag: &str, fds: &[(u32, &str, u32)]) -> (std::path::PathBuf, std::path::PathBuf) {
    let root = std::env::temp_dir().join(format!("mapio-scan-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let proc_fs = root.join("proc");
    std::fs::create_dir_all(proc_fs.join("100/fd")).unwrap();
    std::fs::create_dir_all(proc_fs.join("100/fdinfo")).unwrap();
    std::fs::write(proc_fs.join("100/mountinfo"), SCAN_MOUNTINFO).unwrap();
    for (n, target, mount) in fds {
        std::os::unix::fs::symlink(target, proc_fs.join(format!("100/fd/{n}"))).unwrap();
        std::fs::write(proc_fs.join(format!("100/fdinfo/{n}")), format!("pos:\t0\nflags:\t0100002\nmnt_id:\t{mount}\nino:\t1\n")).unwrap();
    }
    (root, proc_fs)
}

/// A classifier that records every path it is asked about, for the stat-or-skip assertions.
/// The paths a recording classifier was asked about, shared with the test.
type Recorded = std::sync::Arc<std::sync::Mutex<Vec<String>>>;

fn recording_classifier(answer: DevnoOf) -> (Recorded, std::sync::Arc<DevnoClassifier>) {
    let seen: Recorded = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let rec = seen.clone();
    let f: std::sync::Arc<DevnoClassifier> = std::sync::Arc::new(move |p: &Path| {
        rec.lock().unwrap().push(p.display().to_string());
        answer(p)
    });
    (seen, f)
}

fn any_fd_is_disk(p: &Path) -> Result<Option<(u32, u32)>, std::io::Error> {
    Ok(if p.to_string_lossy().contains("/fd/") { Some((259, 0)) } else { None })
}

#[test]
fn every_successful_stat_is_checked_by_number_whatever_the_mount() {
    // fd 3 is on the nodev mount 36 and its stat finds the disk: a holder. The kernel checks nodev only when a file is opened, so an fd
    // opened before a nodev remount can still be a device. fd 4 is on mount 37 (no nodev) and is a holder. fd 5 is a deleted node
    // whose stat fails with EIO: unchecked. fd 6 names mount 99, which the table does not have, and its stat finds nothing.
    let (root, proc_fs) = scan_fixture("nodev", &[(3, "/mnt/fuse/nodes/nvme0n1", 36), (4, "/mnt/fuse/rw/nvme0n1", 37), (5, "/dev/nvme0n1 (deleted)", 25), (6, "/srv/unknown", 99)]);
    let (seen, classify) = recording_classifier(|p| {
        if p.ends_with("100/fd/5") {
            Err(std::io::Error::from_raw_os_error(libc::EIO))
        } else if p.ends_with("100/fd/6") {
            Ok(None)
        } else {
            any_fd_is_disk(p)
        }
    });
    let devnos: std::collections::BTreeSet<(u32, u32)> = [(259, 0)].into_iter().collect();
    let scan = scan_proc_fds_with(&proc_fs, &devnos, (42, Some(0), None), PROC_SCAN_BUDGET, classify);
    let stats = seen.lock().unwrap().clone();
    assert!(stats.iter().any(|p| p.ends_with("100/fd/3")), "an fd on a nodev mount is stat-ed too: {stats:?}");
    let mut holders = scan.holders.clone();
    holders.sort();
    assert_eq!(holders, vec!["pid 100 fd 3".to_string(), "pid 100 fd 4".to_string()]);
    assert_eq!(scan.unchecked, 1, "the deleted node whose stat failed is unchecked");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_denied_stat_is_unchecked_even_on_nodev() {
    let (root, proc_fs) = scan_fixture("denied", &[(3, "/mnt/fuse/nodes/a", 36), (4, "/mnt/fuse/nodes/b", 36), (5, "/mnt/fuse/rw/c", 37), (6, "/srv/d", 99), (7, "/mnt/fuse/nodes/e", 36)]);
    let (_seen, classify) = recording_classifier(|p| {
        if p.ends_with("100/fd/3") || p.ends_with("100/fd/5") || p.ends_with("100/fd/6") {
            Err(std::io::Error::from_raw_os_error(libc::EACCES))
        } else if p.ends_with("100/fd/4") {
            Err(std::io::Error::from_raw_os_error(libc::EPERM))
        } else if p.ends_with("100/fd/7") {
            Err(std::io::Error::from_raw_os_error(libc::EIO))
        } else {
            Ok(None)
        }
    });
    let devnos: std::collections::BTreeSet<(u32, u32)> = [(259, 0)].into_iter().collect();
    let scan = scan_proc_fds_with(&proc_fs, &devnos, (42, Some(0), None), PROC_SCAN_BUDGET, classify);
    assert!(scan.holders.is_empty(), "a denial is unchecked: {:?}", scan.holders);
    assert_eq!(scan.unchecked, 5, "every failed stat is unchecked");
    let refusal = fd_scan_refusal(&scan, true).expect("the unchecked fds refuse");
    assert!(refusal.contains("could not be read"), "{refusal}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_device_node_outside_dev_on_a_mount_without_nodev_is_found_as_a_holder() {
    // A block node another process created under /srv, on mount 25 (no nodev): a holder of the disk.
    let (root, proc_fs) = scan_fixture("outside-dev", &[(5, "/srv/nodes/nvme0n1", 25)]);
    let devnos: std::collections::BTreeSet<(u32, u32)> = [(259, 0)].into_iter().collect();
    let scan = scan_proc_fds_with(&proc_fs, &devnos, (42, Some(0), None), PROC_SCAN_BUDGET, std::sync::Arc::new(any_fd_is_disk));
    assert_eq!(scan.holders, vec!["pid 100 fd 5".to_string()], "the node outside /dev is a holder of the disk");
    assert_eq!(scan.unchecked, 0);
    let refusal = fd_scan_refusal(&scan, true).expect("a holder refuses");
    assert!(refusal.contains("holds the disk"), "{refusal}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_process_whose_mount_table_or_fdinfo_cannot_be_trusted_excuses_nothing() {
    // pid 100: a mountinfo row that does not parse makes the whole table unusable, so fd 3 (mount 36, nodev in the good table) is not excused.
    let (root, proc_fs) = scan_fixture("bad-table", &[(3, "/mnt/fuse/nodes/nvme0n1", 36)]);
    std::fs::write(proc_fs.join("100/mountinfo"), format!("{SCAN_MOUNTINFO}this row is not mountinfo\n")).unwrap();
    // pid 101: a good table, but the fdinfo of its fd is missing: fd 4 is not excused either.
    std::fs::create_dir_all(proc_fs.join("101/fd")).unwrap();
    std::fs::create_dir_all(proc_fs.join("101/fdinfo")).unwrap();
    std::fs::write(proc_fs.join("101/mountinfo"), SCAN_MOUNTINFO).unwrap();
    std::os::unix::fs::symlink("/mnt/fuse/nodes/nvme0n1", proc_fs.join("101/fd/4")).unwrap();
    let devnos: std::collections::BTreeSet<(u32, u32)> = [(259, 0)].into_iter().collect();
    let (_seen, classify) = recording_classifier(|p| if p.ends_with("fd/3") || p.ends_with("fd/4") { Err(std::io::Error::from_raw_os_error(libc::EACCES)) } else { Ok(None) });
    let scan = scan_proc_fds_with(&proc_fs, &devnos, (42, Some(0), None), PROC_SCAN_BUDGET, classify);
    assert!(scan.holders.is_empty(), "{:?}", scan.holders);
    assert_eq!(scan.unchecked, 2, "both denied fds stay unchecked");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_call_that_cannot_take_the_probe_lock_in_its_deadline_is_busy_and_returns_on_time() {
    // The lock is part of the deadline: another call holds it, so this one gives up at its own 100 ms, starting no helper.
    let probe = std::sync::Arc::new(Probe::new());
    let holder = probe.clone();
    let (locked_tx, locked_rx) = std::sync::mpsc::channel();
    let t = std::thread::spawn(move || {
        let _guard = holder.abandoned.lock().unwrap();
        locked_tx.send(()).unwrap();
        std::thread::sleep(Duration::from_millis(1200));
    });
    locked_rx.recv().unwrap();
    let started = std::time::Instant::now();
    let r = probe.run(Duration::from_millis(100), "pid 1 fd 2 (/dev/nvme0n1)", || 1u32);
    assert_eq!(r, Err(BoundedError::Busy));
    assert!(started.elapsed() < Duration::from_millis(900), "the wait stayed inside the deadline: {:?}", started.elapsed());
    t.join().unwrap();
}

#[test]
fn a_generic_node_under_the_controllers_subsystem_is_included_by_number_and_one_that_cannot_be_placed_refuses() {
    let root = std::env::temp_dir().join(format!("mapio-holders-subsys-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let sys = root.join("sys");
    std::fs::create_dir_all(sys.join("block/nvme1n1")).unwrap();
    std::os::unix::fs::symlink("nvme1", sys.join("block/nvme1n1/device")).unwrap();
    // The controller's directory and its class link, as the kernel keeps them (class/nvme/nvme1 leads to devices/nvme/nvme1).
    let ctrl_dir = sys.join("devices/nvme/nvme1");
    std::fs::create_dir_all(&ctrl_dir).unwrap();
    std::fs::write(ctrl_dir.join("dev"), "239:1").unwrap();
    std::fs::create_dir_all(sys.join("class/nvme")).unwrap();
    std::os::unix::fs::symlink(&ctrl_dir, sys.join("class/nvme/nvme1")).unwrap();
    // The nvme-subsystem device lists the controller. A multipath generic node sits under the subsystem, not under the controller.
    let sub = sys.join("devices/virtual/nvme-subsystem/nvme-subsys0");
    std::fs::create_dir_all(sub.join("ng2n1")).unwrap();
    std::fs::write(sub.join("ng2n1/dev"), "238:5").unwrap();
    std::os::unix::fs::symlink(&ctrl_dir, sub.join("nvme1")).unwrap();
    std::fs::create_dir_all(sys.join("class/nvme-subsystem")).unwrap();
    std::os::unix::fs::symlink(&sub, sys.join("class/nvme-subsystem/nvme-subsys0")).unwrap();
    std::fs::create_dir_all(sys.join("class/nvme-generic")).unwrap();
    std::os::unix::fs::symlink(sub.join("ng2n1"), sys.join("class/nvme-generic/ng2n1")).unwrap();
    let block: std::collections::BTreeSet<(u32, u32)> = [(259, 0)].into_iter().collect();
    let held = holder_devnos(&sys, "nvme1n1", &block).expect("the holder set reads");
    assert!(held.devnos.contains(&(238, 5)), "the multipath node is included by number: {:?}", held.devnos);
    assert!(held.devnos.contains(&(239, 1)), "{:?}", held.devnos);
    assert!(held.note.as_deref().is_some_and(|n| n.contains("multipath")), "{:?}", held.note);
    std::fs::remove_file(sub.join("nvme1")).unwrap();
    assert!(holder_devnos(&sys, "nvme1n1", &block).unwrap_err().contains("subsystem"));
    std::os::unix::fs::symlink(&ctrl_dir, sub.join("nvme1")).unwrap();
    // A generic link whose target is gone cannot be placed, and its number cannot be read either: the set is refused, not guessed.
    std::os::unix::fs::symlink(root.join("gone/ng9n1"), sys.join("class/nvme-generic/ng9n1")).unwrap();
    let refused = holder_devnos(&sys, "nvme1n1", &block).expect_err("an unplaceable generic node refuses");
    assert!(refused.contains("could not be placed"), "{refused}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_stat_error_on_an_open_target_is_unchecked_and_refuses_and_a_missing_path_is_not_a_device() {
    let (root, proc_fs) = scan_fixture("stat-err", &[(3, "/dev/nvme0n1", 25)]);
    let (_seen, classify) = recording_classifier(|_p| Err(std::io::Error::from_raw_os_error(libc::EIO)));
    let devnos: std::collections::BTreeSet<(u32, u32)> = [(259, 0)].into_iter().collect();
    let scan = scan_proc_fds_with(&proc_fs, &devnos, (42, Some(0), None), PROC_SCAN_BUDGET, classify);
    assert_eq!(scan.unchecked, 1, "a stat error is unchecked, not skipped");
    let refusal = fd_scan_refusal(&scan, true).expect("an unchecked target refuses the hold");
    assert!(refusal.contains("could not be read"), "{refusal}");
    // The production classifier: a path that is gone is not a device; a regular file is not a device either.
    let missing = root.join("no-such-node");
    assert!(matches!(production_devno_of(&missing), Ok(None)), "a missing path is not a device");
    let plain = root.join("plain");
    std::fs::write(&plain, b"x").unwrap();
    assert!(matches!(production_devno_of(&plain), Ok(None)), "a regular file is not a device");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_listing_entry_that_cannot_be_read_is_counted_as_unchecked_and_never_dropped_silently() {
    let mut unchecked = 0;
    let kept = listed(vec![Ok(1u32), Err(std::io::Error::other("entry")), Ok(2u32)].into_iter(), &mut unchecked);
    assert_eq!(kept, vec![1, 2]);
    assert_eq!(unchecked, 1, "the unreadable entry is counted");
}

#[test]
fn a_blocked_stat_is_abandoned_at_the_budget_and_no_second_helper_starts_while_it_is_stuck() {
    let (root, proc_fs) = scan_fixture("blocked", &[(3, "/dev/nvme0n1", 25)]);
    let devnos: std::collections::BTreeSet<(u32, u32)> = [(259, 0)].into_iter().collect();
    let probe = Probe::new();
    let slow: std::sync::Arc<DevnoClassifier> = std::sync::Arc::new(|_p: &Path| {
        std::thread::sleep(Duration::from_millis(1500));
        Ok(Some((259, 0)))
    });
    let started = std::time::Instant::now();
    let scan = scan_proc_fds_in(&proc_fs, &devnos, (42, Some(0), None), Duration::from_millis(200), slow, &probe);
    assert!(scan.timed_out, "a stat that misses its deadline is a timeout");
    assert!(started.elapsed() < Duration::from_millis(1200), "the scan returns within the budget plus a margin: {:?}", started.elapsed());
    let fast: std::sync::Arc<DevnoClassifier> = std::sync::Arc::new(|_p: &Path| Ok(Some((259, 0))));
    let again_started = std::time::Instant::now();
    let again = scan_proc_fds_in(&proc_fs, &devnos, (42, Some(0), None), PROC_SCAN_BUDGET, fast, &probe);
    assert!(again.timed_out, "the abandoned helper is still blocked, so the next scan refuses without starting a helper");
    assert!(again.holders.is_empty());
    assert!(again_started.elapsed() < Duration::from_millis(500), "a busy probe answers at once: {:?}", again_started.elapsed());
    // The refusal names the blocked read by pid, fd and target, and says that every later scan is refused until it returns.
    assert!(scan.stuck.as_deref().is_some_and(|s| s.contains("pid 100 fd 3 (/dev/nvme0n1)") && s.contains("did not return")), "{:?}", scan.stuck);
    let why = fd_scan_refusal(&again, true).expect("a timed-out scan refuses");
    assert!(why.contains("pid 100 fd 3 (/dev/nvme0n1)"), "{why}");
    assert!(why.contains("every later scan in this process is refused until that blocked read returns or MapIO restarts"), "{why}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_proc_scan_over_its_time_budget_stops_and_refuses() {
    let (root, proc_fs) = scan_fixture("zero-budget", &[(3, "/dev/nvme0n1", 25)]);
    let devnos: std::collections::BTreeSet<(u32, u32)> = [(259, 0)].into_iter().collect();
    // The check is `>=`: a zero budget is spent before the first entry, every time.
    let scan = scan_proc_fds_with(&proc_fs, &devnos, (42, Some(0), None), Duration::ZERO, std::sync::Arc::new(fixture_devno_of_any));
    assert!(scan.timed_out, "a zero budget is over budget at the first entry");
    let why = fd_scan_refusal(&scan, true).expect("an over-budget scan refuses");
    assert!(why.contains("budget") && why.contains("no other holder can be ruled out"), "{why}");
    let _ = std::fs::remove_dir_all(&root);
}

fn fixture_devno_of_any(_p: &Path) -> Result<Option<(u32, u32)>, std::io::Error> {
    Ok(None)
}

/// A controller's character node as sysfs keeps it: `class/nvme/<ctrl>/dev` holds its device number.
fn write_controller(sys: &Path, ctrl: &str, devno: &str) {
    std::fs::create_dir_all(sys.join("class/nvme").join(ctrl)).unwrap();
    std::fs::write(sys.join("class/nvme").join(ctrl).join("dev"), devno).unwrap();
}

/// A generic character node as sysfs keeps it: a directory under its controller's devices path with `dev` and, when given, `nsid`,
/// and a link to it in `class/nvme-generic` under its name.
fn write_generic_node(sys: &Path, ctrl: &str, name: &str, devno: &str, nsid: Option<u32>) {
    let dir = sys.join("devices/nvme").join(ctrl).join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("dev"), devno).unwrap();
    if let Some(n) = nsid {
        std::fs::write(dir.join("nsid"), n.to_string()).unwrap();
    }
    std::fs::create_dir_all(sys.join("class/nvme-generic")).unwrap();
    std::os::unix::fs::symlink(&dir, sys.join("class/nvme-generic").join(name)).unwrap();
}

#[test]
fn the_controller_and_the_matching_generic_node_are_held_by_number_from_sysfs() {
    // The generic minors are not in controller order (ng0n1 is 238:1, ng1n1 is 238:0). nvme1n1 is on nvme1 with nsid 1.
    let root = std::env::temp_dir().join(format!("mapio-holders-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let sys = root.join("sys");
    std::fs::create_dir_all(sys.join("block/nvme1n1")).unwrap();
    std::os::unix::fs::symlink("nvme1", sys.join("block/nvme1n1/device")).unwrap();
    write_controller(&sys, "nvme1", "239:1");
    write_controller(&sys, "nvme0", "239:0");
    write_generic_node(&sys, "nvme1", "ng1n1", "238:0", Some(1));
    write_generic_node(&sys, "nvme0", "ng0n1", "238:1", Some(1));
    write_generic_node(&sys, "nvme1", "ng1n2", "238:2", Some(2));
    let block: std::collections::BTreeSet<(u32, u32)> = [(259, 0)].into_iter().collect();
    let held = holder_devnos(&sys, "nvme1n1", &block).expect("the holder set reads");
    let want: std::collections::BTreeSet<(u32, u32)> = [(259, 0), (239, 1), (238, 0)].into_iter().collect();
    assert_eq!(held.devnos, want, "the controller and the namespace's own generic node, by number; another namespace's node and the other controller's are not in it");
    assert_eq!(held.note, None, "one matching generic node: nothing to say");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn zero_or_several_generic_nodes_are_kept_in_the_set_and_said_so_without_a_refusal() {
    let root = std::env::temp_dir().join(format!("mapio-holders-notes-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let block: std::collections::BTreeSet<(u32, u32)> = [(259, 0)].into_iter().collect();
    // Zero: the controller has no generic node for this namespace.
    let none = root.join("none");
    std::fs::create_dir_all(none.join("block/nvme1n1")).unwrap();
    std::os::unix::fs::symlink("nvme1", none.join("block/nvme1n1/device")).unwrap();
    write_controller(&none, "nvme1", "239:1");
    write_generic_node(&none, "nvme0", "ng0n1", "238:1", Some(1));
    let zero = holder_devnos(&none, "nvme1n1", &block).expect("zero matches is not a refusal");
    assert_eq!(zero.devnos, [(259, 0), (239, 1)].into_iter().collect());
    assert!(zero.note.as_deref().is_some_and(|n| n.contains("no generic node")), "{:?}", zero.note);
    // Several: two generic nodes of nvme1 carry nsid 1.
    let many = root.join("many");
    std::fs::create_dir_all(many.join("block/nvme1n1")).unwrap();
    std::os::unix::fs::symlink("nvme1", many.join("block/nvme1n1/device")).unwrap();
    write_controller(&many, "nvme1", "239:1");
    write_generic_node(&many, "nvme1", "ng1n1", "238:0", Some(1));
    write_generic_node(&many, "nvme1", "ng1n3", "238:3", Some(1));
    let several = holder_devnos(&many, "nvme1n1", &block).expect("several matches is not a refusal");
    assert_eq!(several.devnos, [(259, 0), (239, 1), (238, 0), (238, 3)].into_iter().collect());
    assert!(several.note.as_deref().is_some_and(|n| n.contains("2 generic nodes")), "{:?}", several.note);
    // An nsid that cannot be read is included, and the note says so.
    let unreadable = root.join("unreadable");
    std::fs::create_dir_all(unreadable.join("block/nvme1n1")).unwrap();
    std::os::unix::fs::symlink("nvme1", unreadable.join("block/nvme1n1/device")).unwrap();
    write_controller(&unreadable, "nvme1", "239:1");
    write_generic_node(&unreadable, "nvme1", "ng1n1", "238:0", None);
    let unk = holder_devnos(&unreadable, "nvme1n1", &block).expect("an unreadable nsid is not a refusal");
    assert!(unk.devnos.contains(&(238, 0)), "included: {:?}", unk.devnos);
    assert!(unk.note.as_deref().is_some_and(|n| n.contains("could not be read")), "{:?}", unk.note);
    let _ = std::fs::remove_dir_all(&root);
}

fn controller_node_devno(p: &Path) -> Result<Option<(u32, u32)>, std::io::Error> {
    Ok(p.ends_with("100/fd/3").then_some((239, 1)))
}

fn generic_node_devno(p: &Path) -> Result<Option<(u32, u32)>, std::io::Error> {
    Ok(p.ends_with("100/fd/3").then_some((238, 1)))
}

#[test]
fn a_controller_or_namespace_node_held_by_another_process_refuses_the_lock_and_the_send() {
    // The holder is a process with the controller's character node open (`/dev/nvme0`, where the Format is sent), then the generic
    // node (`/dev/ng0n1`). Both devnos come from sysfs; the classifier matches them by number.
    let (root, sys, proc_fs, dev_root, dev_path) = holder_fixture("ctrl-holder");
    write_controller(&sys, "nvme0", "239:1");
    write_generic_node(&sys, "nvme0", "ng0n1", "238:1", Some(1));
    std::fs::remove_file(proc_fs.join("100/fd/3")).unwrap();
    std::os::unix::fs::symlink("/dev/nvme0", proc_fs.join("100/fd/3")).unwrap();
    let store = super::super::offline::FileMarkers::new(root.join("markers"));
    let roots = LockRoots { root: &root, sys: &sys, proc_fs: &proc_fs, dev_root: &dev_root, store: &store, devno_of: controller_node_devno, verify_identity: accept_fixture_identity };
    let err = match lock_audited_dev_in(roots, holder_dev(&dev_path), "SERIAL_HOLDER", false, false) {
        Ok(_) => panic!("a holder of the controller node must refuse the lock"),
        Err(e) => e,
    };
    assert!(err.contains("holds the disk, its partitions, the controller or the namespace node"), "{err}");
    // The generic node: a holder of `/dev/ng0n1` refuses the same way.
    std::fs::remove_file(proc_fs.join("100/fd/3")).unwrap();
    std::os::unix::fs::symlink("/dev/ng0n1", proc_fs.join("100/fd/3")).unwrap();
    let roots = LockRoots { root: &root, sys: &sys, proc_fs: &proc_fs, dev_root: &dev_root, store: &store, devno_of: generic_node_devno, verify_identity: accept_fixture_identity };
    assert!(lock_audited_dev_in(roots, holder_dev(&dev_path), "SERIAL_HOLDER", false, false).is_err(), "a holder of the generic node refuses too");
    // The send gate: the controller's holder, seen by the pre-send check, refuses with the node named.
    std::fs::remove_file(proc_fs.join("100/fd/3")).unwrap();
    std::os::unix::fs::symlink("/dev/nvme0", proc_fs.join("100/fd/3")).unwrap();
    let lock = acquire_coordinator_handle(&dev_path, false).unwrap();
    bind_fixture_hold(&lock, &sys, &proc_fs, &dev_root, &dev_path);
    let gate = lock.pre_send_check_in(&sys, &proc_fs, &dev_root, controller_node_devno, accept_fixture_identity, fixture_nsid_is_one).unwrap_err();
    assert!(gate.contains("the controller or the namespace node"), "{gate}");
    drop(lock);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_holder_that_appears_after_the_send_is_a_refusal_of_the_post_send_audit() {
    // The post-send audit is `audit_bound_in` with the production roots; the fixture roots run the same function.
    let (root, sys, proc_fs, dev_root, dev_path) = holder_fixture("post-send");
    let _ = std::fs::remove_file(proc_fs.join("100/fd/3"));
    let lock = acquire_coordinator_handle(&dev_path, false).unwrap();
    bind_fixture_hold(&lock, &sys, &proc_fs, &dev_root, &dev_path);
    // Before the send: no holder, so the bound audit passes.
    let binding = lock.binding().expect("bound");
    assert!(lock.audit_bound_in(&binding, &sys, &proc_fs, &dev_root, fixture_devno_of).is_ok(), "no holder before the send");
    // A process opens the disk after the send: the same audit refuses, and the text is a post-send refusal (no pre-send wording).
    std::os::unix::fs::symlink("/dev/nvme0n1", proc_fs.join("100/fd/3")).unwrap();
    let err = lock.audit_bound_in(&binding, &sys, &proc_fs, &dev_root, fixture_devno_of).unwrap_err();
    assert!(err.contains("holds the disk") && !err.contains("Nothing was sent"), "{err}");
    drop(lock);
    let _ = std::fs::remove_dir_all(&root);
}

fn partition_one_devno_of(p: &Path) -> Result<Option<(u32, u32)>, std::io::Error> {
    Ok(p.ends_with("100/fd/3").then_some((259, 1)))
}

#[test]
fn the_post_send_scan_also_counts_a_device_that_was_in_the_baseline_and_has_left() {
    // The hold was bound with partition 1 (259:1) present. The partition has gone since, which is allowed (`related_drift`
    // accepts fewer partitions). A process still holds that partition open: the post-send scan must find it by its devno.
    let (root, sys, proc_fs, dev_root, dev_path) = holder_fixture("post-send-union");
    let _ = std::fs::remove_file(proc_fs.join("100/fd/3"));
    std::os::unix::fs::symlink("/dev/nvme0n1p1", proc_fs.join("100/fd/3")).unwrap();
    let lock = acquire_coordinator_handle(&dev_path, false).unwrap();
    let baseline = BlockSafetyAudit {
        related_devnos: [(259, 0), (259, 1)].into_iter().collect(),
        related_names: ["nvme0n1", "nvme0n1p1"].into_iter().map(String::from).collect(),
        has_partitions: true,
        ..BlockSafetyAudit::default()
    };
    lock.bind_identity(&holder_dev(&dev_path), "SERIAL_HOLDER", baseline);
    let binding = lock.binding().expect("bound");
    let err = lock.audit_bound_in(&binding, &sys, &proc_fs, &dev_root, partition_one_devno_of).expect_err("the partition's holder refuses the post-send audit");
    assert!(err.contains("holds the disk"), "{err}");
    drop(lock);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_in_send_gate_refuses_a_holder_that_appears_after_the_entry_check() {
    // The send path runs `pre_send_check` again right before the Format round. Here the entry check passes with no holder, and
    // the second check after a holder opens the disk refuses.
    let (root, sys, proc_fs, dev_root, dev_path) = holder_fixture("in-send-gate");
    let _ = std::fs::remove_file(proc_fs.join("100/fd/3"));
    let lock = acquire_coordinator_handle(&dev_path, false).unwrap();
    bind_fixture_hold(&lock, &sys, &proc_fs, &dev_root, &dev_path);
    assert!(lock.pre_send_check_in(&sys, &proc_fs, &dev_root, fixture_devno_of, accept_fixture_identity, fixture_nsid_is_one).is_ok(), "the entry check passes");
    std::os::unix::fs::symlink("/dev/nvme0n1", proc_fs.join("100/fd/3")).unwrap();
    let err = lock.pre_send_check_in(&sys, &proc_fs, &dev_root, fixture_devno_of, accept_fixture_identity, fixture_nsid_is_one).unwrap_err();
    assert!(err.contains("holds the disk"), "{err}");
    drop(lock);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_m1_lock_refuses_a_filesystem_in_partition_one_before_any_hold_is_bound() {
    let root = std::env::temp_dir().join(format!("mapio-m1-lock-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let sys = root.join("sys");
    let proc_fs = root.join("proc");
    let dev_root = root.join("dev");
    std::fs::create_dir_all(sys.join("block/nvme0n1/nvme0n1p1")).unwrap();
    std::fs::write(sys.join("block/nvme0n1/nvme0n1p1/partition"), "1").unwrap();
    std::fs::write(sys.join("block/nvme0n1/nvme0n1p1/start"), "2048").unwrap();
    std::fs::write(sys.join("block/nvme0n1/nvme0n1p1/size"), "2048").unwrap();
    std::fs::create_dir_all(proc_fs.join("self")).unwrap();
    std::fs::write(proc_fs.join("self/mountinfo"), "").unwrap();
    std::fs::write(proc_fs.join("swaps"), "Filename\tType\tSize\tUsed\tPriority\n").unwrap();
    std::fs::create_dir_all(&dev_root).unwrap();
    // The disk image is 3 MiB with a FAT boot sector at 1 MiB, where partition 1 starts.
    let dev_path = root.join("nvme0n1");
    let mut image = vec![0u8; 3 << 20];
    let p1 = 1 << 20;
    image[p1 + 54..p1 + 57].copy_from_slice(b"FAT");
    image[p1 + 510] = 0x55;
    image[p1 + 511] = 0xAA;
    std::fs::write(&dev_path, &image).unwrap();
    let dev = CanonicalBlockDev { name: "nvme0n1".into(), dev_path, major: 259, minor: 0, serial: "SERIAL_M1".into(), model: "Test".into() };
    let store = super::super::offline::FileMarkers::new(root.join("markers"));
    // The flock stand-in opens the scratch file (no O_EXCL on a regular file); production passes O_EXCL.
    let roots = LockRoots { root: &root, sys: &sys, proc_fs: &proc_fs, dev_root: &dev_root, store: &store, devno_of: fixture_devno_of, verify_identity: verify_live_fd };
    let err = match lock_audited_dev_in(roots, dev, "SERIAL_M1", true, false) {
        Ok(_) => panic!("a filesystem in partition 1 must refuse the purge lock"),
        Err(e) => e,
    };
    assert!(err.contains("FAT filesystem"), "{err}");
    let _ = std::fs::remove_dir_all(&root);
}

/// A second disk with one empty, unmounted partition: whether a purge may take it depends on what udev, fstab and the boot
/// entry say about that partition.
#[test]
fn the_purge_lock_refuses_an_unmounted_boot_or_system_partition_and_takes_an_empty_data_partition() {
    const DATA: &str = "E:ID_PART_ENTRY_TYPE=0fc63daf-8483-4772-8e79-3d69d8477de4\nE:ID_PART_ENTRY_UUID=aa-01\n";
    let attempt = |case: &str, udev: Option<&str>, fstab: &str, purge_next: bool| {
        let root = std::env::temp_dir().join(format!("mapio-system-lock-{case}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (sys, proc_fs, dev_root) = (root.join("sys"), root.join("proc"), root.join("dev"));
        for d in ["sys/block/nvme0n1/nvme0n1p1", "proc/self", "dev", "etc", "run/udev/data"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        for (f, text) in [
            ("sys/block/nvme0n1/dev", "259:0\n"),
            ("sys/block/nvme0n1/nvme0n1p1/dev", "259:1\n"),
            ("sys/block/nvme0n1/nvme0n1p1/partition", "1"),
            ("sys/block/nvme0n1/nvme0n1p1/start", "2048"),
            ("sys/block/nvme0n1/nvme0n1p1/size", "2048"),
            ("proc/self/mountinfo", "1 0 8:1 / / rw - ext4 /dev/sda1 rw\n"),
            ("proc/swaps", "Filename\tType\tSize\tUsed\tPriority\n"),
            ("proc/cmdline", "ro quiet\n"),
            ("run/udev/data/b259:0", "E:ID_PART_TABLE_TYPE=gpt\n"),
            ("etc/fstab", fstab),
        ] {
            std::fs::write(root.join(f), text).unwrap();
        }
        if let Some(text) = udev {
            std::fs::write(root.join("run/udev/data/b259:1"), text).unwrap();
        }
        std::os::unix::fs::symlink("nvme0", sys.join("block/nvme0n1/device")).unwrap();
        write_controller(&sys, "nvme0", "245:0");
        let dev_path = root.join("nvme0n1");
        std::fs::write(&dev_path, vec![0u8; 3 << 20]).unwrap();
        let dev = CanonicalBlockDev { name: "nvme0n1".into(), dev_path, major: 259, minor: 0, serial: format!("SERIAL_{case}"), model: "Test".into() };
        let store = super::super::offline::FileMarkers::new(root.join("markers"));
        let roots = LockRoots { root: &root, sys: &sys, proc_fs: &proc_fs, dev_root: &dev_root, store: &store, devno_of: no_holder_devno_of, verify_identity: accept_fixture_identity };
        let r = lock_audited_dev_in(roots, dev, &format!("SERIAL_{case}"), purge_next, false).map(drop);
        let _ = std::fs::remove_dir_all(&root);
        r
    };
    attempt("data", Some(DATA), "", true).expect("an empty data partition may be purged");
    let e = attempt("efi", Some("E:ID_PART_ENTRY_TYPE=c12a7328-f81f-11d2-ba4b-00a0c93ec93b\n"), "", true).unwrap_err();
    assert!(e.contains("nvme0n1p1 has the partition type") && e.contains("EFI system partition"), "{e}");
    let e = attempt("fstab", Some(DATA), "PARTUUID=AA-01 /boot ext4 noauto 0 0\n", true).unwrap_err();
    assert!(e.contains("is named in /etc/fstab for /boot"), "{e}");
    let e = attempt("unknown", None, "", true).unwrap_err();
    assert!(e.contains("could not be read"), "{e}");
    let e = attempt("raw", Some(DATA), "", false).unwrap_err();
    assert!(e.contains("it has partitions"), "a raw run keeps its refusal of any partition: {e}");
}

#[test]
fn the_recovery_log_gets_each_line_in_order() {
    let dir = std::env::temp_dir().join(format!("mapio-recovery-log-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    append_recovery_line(&dir, "one\n").unwrap();
    append_recovery_line(&dir, "two\n").unwrap();
    assert_eq!(std::fs::read_to_string(dir.join("recovery.log")).unwrap(), "one\ntwo\n");
    let _ = std::fs::remove_dir_all(&dir);
}

fn fixture_devno_of(p: &Path) -> Result<Option<(u32, u32)>, std::io::Error> {
    Ok(if p.ends_with("100/fd/3") { Some((259, 0)) } else { None })
}

fn no_holder_devno_of(_p: &Path) -> Result<Option<(u32, u32)>, std::io::Error> {
    Ok(None)
}

/// The test seam for the identity check: the scratch file stands in for the block device, so the identity is accepted here.
fn accept_fixture_identity(_fd: RawFd, _dev: &CanonicalBlockDev, _serial: &str) -> Result<(), String> {
    Ok(())
}

/// The namespace-id seam for the fixtures: the scratch file is not an NVMe namespace, so the held namespace is taken as namespace 1.
fn fixture_nsid_is_one(_f: &File) -> Result<u32, String> {
    Ok(1)
}

/// The audit a hold takes when it is bound in production: `inspect_block_safety` of the disk as it stands at that moment.
fn fixture_baseline(sys: &Path, proc_fs: &Path, dev_root: &Path, dev: &CanonicalBlockDev) -> BlockSafetyAudit {
    inspect_block_safety(sys, proc_fs, dev_root, dev).expect("the fixture audit reads")
}

/// Binds the fixture hold to the holder disk with the audit taken now, as `lock_audited_dev_in` does.
fn bind_fixture_hold(lock: &VolumeLocks, sys: &Path, proc_fs: &Path, dev_root: &Path, dev_path: &Path) {
    let dev = holder_dev(dev_path);
    let baseline = fixture_baseline(sys, proc_fs, dev_root, &dev);
    lock.bind_identity(&dev, "SERIAL_HOLDER", baseline);
}

/// A disk with no partitions, a /proc with one other process (pid 100) holding a file the classifier calls the disk, and a
/// 4 KiB scratch file standing in for the block device.
fn holder_fixture(tag: &str) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
    let root = std::env::temp_dir().join(format!("mapio-r5-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (sys, proc_fs, dev_root) = (root.join("sys"), root.join("proc"), root.join("dev"));
    std::fs::create_dir_all(sys.join("block/nvme0n1")).unwrap();
    // The namespace's controller link, as the kernel keeps it: `controller_of_namespace` reads its file name.
    std::os::unix::fs::symlink("nvme0", sys.join("block/nvme0n1/device")).unwrap();
    // The controller's character device number, as sysfs keeps it: the holder scan reads it from here.
    write_controller(&sys, "nvme0", "245:0");
    std::fs::create_dir_all(proc_fs.join("self")).unwrap();
    std::fs::create_dir_all(proc_fs.join("100/fd")).unwrap();
    // The other process holds the disk open: its fd link points into /dev, as a real one does.
    std::os::unix::fs::symlink("/dev/nvme0n1", proc_fs.join("100/fd/3")).unwrap();
    std::fs::write(proc_fs.join("self/mountinfo"), "").unwrap();
    std::fs::write(proc_fs.join("swaps"), "Filename\tType\tSize\tUsed\tPriority\n").unwrap();
    std::fs::create_dir_all(&dev_root).unwrap();
    let dev_path = root.join("nvme0n1");
    std::fs::write(&dev_path, [0u8; 4096]).unwrap();
    (root, sys, proc_fs, dev_root, dev_path)
}

fn holder_dev(dev_path: &Path) -> CanonicalBlockDev {
    CanonicalBlockDev { name: "nvme0n1".into(), dev_path: dev_path.to_path_buf(), major: 259, minor: 0, serial: "SERIAL_HOLDER".into(), model: "Test".into() }
}

#[test]
fn a_holder_of_the_disk_refuses_the_lock_even_with_no_partitions() {
    let (root, sys, proc_fs, dev_root, dev_path) = holder_fixture("lock-holder");
    let store = super::super::offline::FileMarkers::new(root.join("markers"));
    let roots = LockRoots { root: &root, sys: &sys, proc_fs: &proc_fs, dev_root: &dev_root, store: &store, devno_of: fixture_devno_of, verify_identity: verify_live_fd };
    let err = match lock_audited_dev_in(roots, holder_dev(&dev_path), "SERIAL_HOLDER", false, false) {
        Ok(_) => panic!("another process holding the disk must refuse the hold, with or without partitions"),
        Err(e) => e,
    };
    assert!(err.contains("holds the disk"), "{err}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_holder_found_just_before_the_send_refuses_the_format_and_nothing_is_sent() {
    let (root, sys, proc_fs, dev_root, dev_path) = holder_fixture("presend-holder");
    let lock = acquire_coordinator_handle(&dev_path, false).unwrap();
    bind_fixture_hold(&lock, &sys, &proc_fs, &dev_root, &dev_path);
    let err = match lock.pre_send_check_in(&sys, &proc_fs, &dev_root, fixture_devno_of, accept_fixture_identity, fixture_nsid_is_one) {
        Ok(()) => panic!("the pre-send gate must refuse while another process holds the disk"),
        Err(e) => e,
    };
    // The gate names the holder. The caller adds that nothing was sent (run_format_hold), so the text itself does not.
    assert!(err.starts_with("Refused:") && err.contains("holds the disk"), "{err}");
    drop(lock);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_fd_scan_refuses_a_holder_and_any_unreadable_entry_with_or_without_partitions() {
    let holder = FdScan { holders: vec!["pid 9 fd 3".into()], unchecked: 0, timed_out: false, stuck: None };
    assert!(fd_scan_refusal(&holder, true).unwrap().contains("holds the disk"));
    let unread = FdScan { holders: vec![], unchecked: 1, timed_out: false, stuck: None };
    assert!(fd_scan_refusal(&unread, true).unwrap().contains("could not be read"), "an unread entry is no pass, partitions or not");
    assert_eq!(fd_scan_refusal(&FdScan::default(), true), None);
}

#[test]
fn a_superblock_or_zfs_label_at_the_end_of_a_partition_is_found() {
    let mib = 1usize << 20;
    let mut image = vec![0u8; 3 * mib];
    // md 1.0 superblock magic 4 KiB before the end of partition 1 (1 MiB .. 2 MiB).
    image[2 * mib - 8192..2 * mib - 8192 + 4].copy_from_slice(&0xa92b_4efcu32.to_le_bytes());
    // ZFS uberblock magic in the end labels of partition 2 (2 MiB .. 3 MiB), 1 KiB aligned.
    image[3 * mib - 512 * 1024 + 1024..3 * mib - 512 * 1024 + 1024 + 4].copy_from_slice(&0x00ba_b10cu32.to_le_bytes());
    let read = |off: u64, len: usize| -> Result<Vec<u8>, String> { Ok(image[off as usize..off as usize + len].to_vec()) };
    // The md 1.0 label at the end of the partition is named by the md matcher, which reads the partition's last window.
    assert_eq!(partition_signatures(&[(mib as u64, mib as u64)], read).unwrap(), vec!["Linux md RAID member"]);
    // The tail window alone carries the label: a blank head cannot be the source.
    assert_eq!(find_signature(&[0u8; 4096], &image[mib..2 * mib], mib as u64), Some("Linux md RAID member"), "found by the tail scan");
    assert_eq!(partition_signatures(&[(2 * mib as u64, mib as u64)], read).unwrap(), vec!["ZFS label (uberblock)"]);
    assert_eq!(tail_label_signature(&image[2 * mib..3 * mib]), Some("ZFS label (uberblock)"), "the end labels are found by the tail matcher");
    assert_eq!(partition_signatures(&[(0, mib as u64)], read).unwrap(), Vec::<&str>::new(), "a blank partition is clean");
    assert_eq!(tail_label_signature(&[0u8; 4096]), None);
}

#[test]
fn the_namespace_id_comes_from_the_held_fd_and_a_device_that_is_not_a_namespace_is_refused() {
    let path = std::env::temp_dir().join(format!("mapio-nsid-{}", std::process::id()));
    std::fs::write(&path, [0u8; 16]).unwrap();
    let f = File::open(&path).unwrap();
    let err = held_nsid(&f).unwrap_err();
    assert!(err.contains("NVME_IOCTL_ID") && err.contains("unknown"), "{err}");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn the_serial_rule_gives_one_answer_in_every_comparison() {
    // The rule drops whitespace, `_` and `-` anywhere and a trailing dot; an interior `.` is kept.
    for (a, b, same) in [("AB.12", "AB12", false), ("AB-12", "AB12", true), ("AB_12", "AB12", true)] {
        assert_eq!(same_serial(a, b), same, "same_serial({a}, {b})");
        assert_eq!(crate::probe::serial_guard::normalize_serial(a) == crate::probe::serial_guard::normalize_serial(b), same, "the rule on {a} and {b}");
        let id = crate::purge::Ident {
            vid: 0,
            serial: a.into(),
            model: String::new(),
            firmware: String::new(),
            oacs: 0,
            cmic: 0,
            nn: 1,
            lbaf: 0,
            flbas: 0,
            metadata_bytes: 0,
            dps: 0,
        };
        let refused_on_serial = crate::purge::gate(&id, Some(b)).unwrap_err().contains("Identify reports serial");
        assert_eq!(!refused_on_serial, same, "the purge gate on {a} against {b}");
    }
}

#[test]
fn a_marker_whose_writer_may_run_refuses_the_lock_after_the_exclusive_open_and_is_kept() {
    use super::super::offline::MarkerStore;
    let (root, sys, proc_fs, dev_root, dev_path) = holder_fixture("marker-after-open");
    let store = super::super::offline::FileMarkers::new(root.join("markers"));
    let mut m = writer_marker(std::process::id(), "", 0);
    m.serial = "SERIAL_HOLDER".into();
    store.create(&m).unwrap();
    let roots = LockRoots { root: &root, sys: &sys, proc_fs: &proc_fs, dev_root: &dev_root, store: &store, devno_of: no_holder_devno_of, verify_identity: accept_fixture_identity };
    let err = match lock_audited_dev_in(roots, holder_dev(&dev_path), "SERIAL_HOLDER", false, false) {
        Ok(_) => panic!("a marker whose writer may be running must refuse the hold"),
        Err(e) => e,
    };
    assert!(err.contains("is recorded for the disk with serial SERIAL_HOLDER"), "{err}");
    assert!(store.get("SERIAL_HOLDER").unwrap().is_some(), "the marker is kept");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_stale_marker_is_never_cleared_before_the_namespace_id_is_read_from_the_held_fd() {
    use super::super::offline::MarkerStore;
    let (root, _sys, _proc_fs, _dev_root, dev_path) = holder_fixture("recover-order");
    let store = super::super::offline::FileMarkers::new(root.join("markers"));
    let mut m = writer_marker(0x7fff_fff0, "boot-gone", 1);
    m.serial = "SERIAL_HOLDER".into();
    store.create(&m).unwrap();
    let (path, on_disk) = store.locate("SERIAL_HOLDER").unwrap().unwrap();
    // The scratch file is not a namespace, so the id read from the fd fails: nothing is logged and nothing is removed.
    let lock = acquire_coordinator_handle(&dev_path, false).unwrap();
    lock.bind_identity(&holder_dev(&dev_path), "SERIAL_HOLDER", BlockSafetyAudit::default());
    let err = recover_stale_marker(&lock, &path, &on_disk, &store).unwrap_err();
    assert!(err.contains("NVME_IOCTL_ID"), "{err}");
    assert!(path.exists(), "the marker file is kept");
    assert!(!store.dir().join("recovery.log").exists(), "no intent is logged when the clear is refused before it");
    drop(lock);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_zfs_label_is_searched_back_from_the_partition_end_at_8_byte_steps_in_either_byte_order() {
    // An end that is not 1 KiB-aligned: the magic sits on an 8-byte step back from the end, so a step from the window start would miss it.
    let le = 0x00ba_b10c_u32.to_le_bytes();
    let be = 0x00ba_b10c_u32.to_be_bytes();
    let len = (1usize << 20) - 3;
    let off = len - 8 * 100;
    let mut little = vec![0u8; len];
    little[off..off + 4].copy_from_slice(&le);
    assert_eq!(tail_label_signature(&little), Some("ZFS label (uberblock)"), "little endian at an unaligned end");
    let mut big = vec![0u8; len];
    big[off..off + 4].copy_from_slice(&be);
    assert_eq!(tail_label_signature(&big), Some("ZFS label (uberblock)"), "big endian at an unaligned end");
    let mut off_grid = vec![0u8; len];
    off_grid[len - 803..len - 799].copy_from_slice(&le);
    assert_eq!(tail_label_signature(&off_grid), None, "a magic off the 8-byte grid from the end is not a label");
    let mut outside = vec![0u8; 1 << 20];
    outside[100..104].copy_from_slice(&le);
    assert_eq!(tail_label_signature(&outside), None, "only the last 512 KiB are searched");
}

#[test]
fn a_partition_extent_that_runs_past_the_address_space_is_an_error_not_a_wrap() {
    let read = |_: u64, _: usize| -> Result<Vec<u8>, String> { Ok(vec![0u8; 4096]) };
    let err = partition_signatures(&[(u64::MAX - 100, 4096)], read).unwrap_err();
    assert!(err.contains("address space"), "{err}");
}
