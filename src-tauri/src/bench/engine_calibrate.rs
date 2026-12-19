//! Engine overhead calibration: what one I/O costs in the engine's own submit and reap calls, with no
//! device or file I/O behind it. Linux runs io_uring `IORING_OP_NOP` through one `io_uring_enter` per batch, the same
//! ring setup the file engine uses. Windows posts completions to an I/O completion port with
//! `PostQueuedCompletionStatus` and reaps them with `GetQueuedCompletionStatusEx`, the same port calls the file engine
//! makes per request and per batch. Neither touches a drive; the numbers are the engine's floor, printed beside real
//! runs so a device figure near the floor is read as an engine limit.
//!
//! Honest difference: on Linux one enter both submits and waits for a batch; on Windows each post is its own kernel
//! call (no batched submit exists for PostQueuedCompletionStatus), so `ios_per_submit_call` is 1 there by construction.
//! Compare `ios_per_wait_call` across OSes, not `ios_per_submit_call`.

use serde::Serialize;
use std::time::Duration;

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct EngineCalibration {
    pub os: &'static str,
    pub mechanism: &'static str,
    /// The ring or port setup the run used: the io_uring setup flags that took (Linux), or the completion port (Windows).
    pub setup: String,
    pub ops: u64,
    pub batch: u32,
    /// Kernel calls that submitted work (Linux: io_uring_enter; Windows: PostQueuedCompletionStatus).
    pub submit_calls: u64,
    /// Kernel calls that reaped completions (Linux: the same enter, which waits; Windows: GetQueuedCompletionStatusEx).
    pub wait_calls: u64,
    pub ios_per_submit_call: f64,
    pub ios_per_wait_call: f64,
    pub ns_per_io: f64,
    pub elapsed_ms: f64,
}

/// Refuses a calibration that cannot run, with the reason. Checked before any kernel object is created. The batch has no
/// ceiling of its own: `u32` is the width of the batch field (and of GetQueuedCompletionStatusEx's entry count).
pub fn validate(ops: u64, batch: u32) -> Result<(), String> {
    if ops == 0 {
        return Err("engine calibration needs at least one operation".into());
    }
    if batch == 0 {
        return Err("engine calibration batch must be at least 1".into());
    }
    if u64::from(batch) > ops {
        return Err(format!("engine calibration batch {batch} is larger than the {ops} operations asked for"));
    }
    Ok(())
}

/// Pure arithmetic from the counts and the elapsed time; the OS code only measures.
pub fn summarize(os: &'static str, mechanism: &'static str, ops: u64, batch: u32, submit_calls: u64, wait_calls: u64, elapsed: Duration) -> EngineCalibration {
    let per = |n: u64, calls: u64| if calls == 0 { 0.0 } else { n as f64 / calls as f64 };
    EngineCalibration {
        os,
        mechanism,
        setup: String::new(),
        ops,
        batch,
        submit_calls,
        wait_calls,
        ios_per_submit_call: per(ops, submit_calls),
        ios_per_wait_call: per(ops, wait_calls),
        ns_per_io: if ops == 0 { 0.0 } else { elapsed.as_nanos() as f64 / ops as f64 },
        elapsed_ms: elapsed.as_secs_f64() * 1000.0,
    }
}

/// Runs `ops` no-op I/Os in batches of `batch` on this OS.
pub fn run(ops: u64, batch: u32) -> Result<EngineCalibration, String> {
    validate(ops, batch)?;
    #[cfg(unix)]
    {
        linux::calibrate(ops, batch)
    }
    #[cfg(windows)]
    {
        windows_impl::calibrate(ops, batch)
    }
    #[cfg(not(any(unix, windows)))]
    {
        Err("engine calibration has no implementation on this OS".into())
    }
}

#[cfg(unix)]
mod linux {
    use super::*;
    use std::time::Instant;

    pub fn calibrate(ops: u64, batch: u32) -> Result<EngineCalibration, String> {
        // The file engine's own ring setup for this queue depth: its flags change what an enter costs, so a plain builder
        // would measure a different floor.
        let (mut ring, mode) = crate::bench::sys::build_io_uring(batch as usize)
            .ok_or_else(|| "io_uring setup failed, or the kernel lacks the features the file engine needs".to_string())?;
        let (mut done, mut enters) = (0u64, 0u64);
        let t0 = Instant::now();
        while done < ops {
            let n = u64::from(batch).min(ops - done);
            for i in 0..n {
                let sqe = io_uring::opcode::Nop::new().build().user_data(done + i);
                // SAFETY: a NOP carries no pointers, so there is no buffer the kernel could touch after this call.
                unsafe { ring.submission().push(&sqe) }.map_err(|_| "io_uring submission queue is full".to_string())?;
            }
            // The file engine's shape per batch: a submit-only enter (the accept), then a wait enter (sys_unix wait_with_fd).
            ring.submit().map_err(|e| format!("io_uring_enter failed: {e}"))?;
            ring.submit_and_wait(n as usize).map_err(|e| format!("io_uring_enter failed: {e}"))?;
            enters += 1;
            let mut got = 0u64;
            for cqe in ring.completion() {
                if cqe.result() < 0 {
                    return Err(format!("io_uring NOP completed with error {}", cqe.result()));
                }
                got += 1;
            }
            if got != n {
                return Err(format!("io_uring returned {got} completions for {n} NOPs"));
            }
            done += n;
        }
        let mut s = summarize(
            "linux",
            "io_uring IORING_OP_NOP through the file engine's ring setup: one submit enter and one wait enter per batch",
            ops,
            batch,
            enters,
            enters,
            t0.elapsed(),
        );
        s.setup = format!("{mode:?}");
        Ok(s)
    }
}

#[cfg(windows)]
mod windows_impl {
    use super::*;
    use std::time::Instant;
    use windows::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows::Win32::System::IO::{CreateIoCompletionPort, GetQueuedCompletionStatusEx, PostQueuedCompletionStatus, OVERLAPPED_ENTRY};

    pub fn calibrate(ops: u64, batch: u32) -> Result<EngineCalibration, String> {
        // SAFETY: a fresh port with no file attached; closed below on every path.
        let port = unsafe { CreateIoCompletionPort(INVALID_HANDLE_VALUE, None, 0, 1) }.map_err(|e| format!("CreateIoCompletionPort failed: {e}"))?;
        let result = run_on(port, ops, batch);
        // SAFETY: `port` was created above and is closed once.
        unsafe {
            let _ = CloseHandle(port);
        }
        result
    }

    fn run_on(port: windows::Win32::Foundation::HANDLE, ops: u64, batch: u32) -> Result<EngineCalibration, String> {
        let (mut done, mut posts, mut reaps) = (0u64, 0u64, 0u64);
        // One reap buffer sized by the batch (validated: 1 to the field width, and no larger than `ops`). A batch the
        // machine cannot hold is refused with its byte count, never an abort.
        let mut entries: Vec<OVERLAPPED_ENTRY> = Vec::new();
        entries
            .try_reserve_exact(batch as usize)
            .map_err(|_| format!("a batch of {batch} completion entries ({} bytes) cannot be allocated", batch as usize * std::mem::size_of::<OVERLAPPED_ENTRY>()))?;
        entries.resize(batch as usize, OVERLAPPED_ENTRY::default());
        let t0 = Instant::now();
        while done < ops {
            let n = u64::from(batch).min(ops - done);
            for i in 0..n {
                // SAFETY: a null OVERLAPPED with a completion key; nothing is read through it.
                unsafe { PostQueuedCompletionStatus(port, 0, (done + i) as usize, None) }.map_err(|e| format!("PostQueuedCompletionStatus failed: {e}"))?;
                posts += 1;
            }
            let mut left = n as u32;
            while left > 0 {
                let mut got = 0u32;
                // SAFETY: `entries` holds `batch` writable entries (the slice length); `got` is a valid out pointer; zero timeout
                // because every completion for this batch is already queued.
                unsafe { GetQueuedCompletionStatusEx(port, &mut entries, &mut got, 0, false) }.map_err(|e| format!("GetQueuedCompletionStatusEx failed: {e}"))?;
                reaps += 1;
                if got == 0 {
                    return Err("the completion port returned nothing for queued NOPs".into());
                }
                left = left.saturating_sub(got);
            }
            done += n;
        }
        let mut s = summarize("windows", "IOCP PostQueuedCompletionStatus and GetQueuedCompletionStatusEx", ops, batch, posts, reaps, t0.elapsed());
        s.setup = "IoCompletionPort".into();
        Ok(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_a_run_that_cannot_work_before_any_kernel_object_exists() {
        assert!(validate(0, 1).unwrap_err().contains("at least one"));
        assert!(validate(10, 0).unwrap_err().contains("at least 1"));
        assert!(validate(10, u32::MAX).unwrap_err().contains("larger than"), "no batch ceiling below the field width");
        assert!(validate(4, 8).unwrap_err().contains("larger than"));
        assert!(validate(64, 64).is_ok());
        assert!(validate(u64::MAX, u32::MAX).is_ok());
    }

    #[test]
    fn summary_counts_ios_per_call_and_cost_per_io() {
        let s = summarize("test", "fake", 1_000, 32, 40, 40, Duration::from_micros(500));
        assert_eq!(s.ios_per_wait_call, 25.0);
        assert_eq!(s.ios_per_submit_call, 25.0);
        assert_eq!(s.ns_per_io, 500.0, "500 us over 1000 I/Os is 500 ns each");
        assert_eq!(s.elapsed_ms, 0.5);
        let none = summarize("test", "fake", 10, 1, 0, 0, Duration::from_millis(1));
        assert_eq!((none.ios_per_submit_call, none.ios_per_wait_call), (0.0, 0.0), "no calls means no ratio, not infinity");
    }

    #[test]
    fn null_engine_runs_on_this_os_and_batches_its_reaps() {
        let s = match run(4_096, 32) {
            Ok(s) => s,
            Err(e) => panic!("calibration failed: {e}"),
        };
        assert_eq!(s.ops, 4_096);
        assert!(s.wait_calls >= 4_096 / 32, "at least one reap per batch");
        assert!(s.ios_per_wait_call > 1.0, "reaps return more than one I/O on average at batch 32: {}", s.ios_per_wait_call);
        assert!(s.ns_per_io > 0.0);
    }

    /// The calibration must measure the file engine's own ring setup, and say which one it used.
    #[cfg(unix)]
    #[test]
    fn the_calibration_ring_is_the_file_engines_ring_setup() {
        let s = run(256, 32).expect("calibration runs");
        let engine = crate::bench::sys::engine_ring_setup_label(32).expect("io_uring is available for the engine");
        assert_eq!(s.setup, engine, "the calibration and the file engine build the ring the same way");
        assert!(s.mechanism.contains("file engine"), "the mechanism names the engine setup: {}", s.mechanism);
    }

    #[cfg(windows)]
    #[test]
    fn the_calibration_names_its_completion_port_setup() {
        let s = run(256, 32).expect("calibration runs");
        assert_eq!(s.setup, "IoCompletionPort", "the Windows path posts to a fresh completion port");
    }

    #[test]
    fn a_batch_of_one_reaps_once_per_io() {
        let s = run(256, 1).expect("calibration runs");
        assert_eq!(s.wait_calls, 256, "one reap per I/O at batch 1");
    }
}
