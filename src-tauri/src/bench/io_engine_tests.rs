//! Real-I/O tests of the completion batch and the submit path, shared by Windows and Linux: the same test names and the
//! same bodies run on both systems (only the `sys` module behind them differs). Files live under `test_root()` only:
//! G: (MAPIO_TEST_DIR) on Windows, a /dev/shm folder on Linux.

use super::spec::PollMode;
use super::sys;
use std::time::{Duration, Instant};

/// A fresh file of `len` bytes of data under `test_root()`, opened for reading through the port.
fn port_on_file(tag: &str, len: usize) -> (std::path::PathBuf, std::path::PathBuf, sys::Port) {
    let dir = super::test_root().join(format!("mapio-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("test folder");
    let file = dir.join("data.bin");
    let (f, id) = sys::create_new(&file, false, false).expect("test file created");
    sys::write_at(&f, &vec![9u8; len], 0).expect("test file filled");
    drop(f);
    let port = sys::open_async(&file, false, false, false, id).expect("port opens");
    (dir, file, port)
}

/// Starts `n` reads of 4 KiB at consecutive offsets, one buffer per read, and returns the buffers with their slots.
#[allow(clippy::vec_box)] // each slot is boxed so its address stays fixed while the ring holds it
fn start_reads(port: &sys::Port, bufs: &mut [Vec<u8>]) -> Vec<Box<sys::Slot>> {
    let mut slots = Vec::new();
    for (i, b) in bufs.iter_mut().enumerate() {
        let mut s = sys::Slot::new(b.as_mut_ptr(), 4096);
        // SAFETY: the buffer is owned by `bufs` and outlives the port, which the test drops first.
        unsafe { sys::submit(port, &mut s, (i * 4096) as u64, true).expect("read starts") };
        slots.push(s);
    }
    slots
}

/// Opens a read-write port on `path` on the batched engine under test: IoRing on Windows, io_uring on Linux.
#[cfg(windows)]
fn open_batched(path: &std::path::Path, id: sys::FileIdent, qd: u32) -> sys::Port {
    sys::open_ioring_as(path, 0xC000_0000, true, false, false, id, qd).expect("the IoRing engine opens")
}
#[cfg(unix)]
fn open_batched(path: &std::path::Path, id: sys::FileIdent, _qd: u32) -> sys::Port {
    sys::open_async(path, true, false, false, id).expect("the io_uring engine opens")
}

/// The engine name each system records for `open_batched`.
#[cfg(windows)]
const BATCHED_VARIANT: &str = "ioring";
#[cfg(unix)]
const BATCHED_VARIANT: &str = "io_uring";

#[test]
fn registered_buffers_read_and_write_on_the_batched_engine() {
    let dir = super::test_root().join(format!("mapio-regio-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("test folder");
    let file = dir.join("regio.bin");
    let (f, id) = sys::create_new(&file, false, false).expect("test file created");
    sys::write_at(&f, &vec![9u8; 64 * 1024], 0).expect("test file filled");
    drop(f);
    let port = open_batched(&file, id, 8);
    assert_eq!(sys::variant(&port), BATCHED_VARIANT, "the port records the engine it runs on");
    let mut bufs: Vec<Vec<u8>> = (0..4).map(|_| vec![0u8; 4096]).collect();
    let regions: Vec<(usize, u32)> = bufs.iter_mut().map(|b| (b.as_mut_ptr() as usize, 4096u32)).collect();
    sys::register_io(&port, &regions).expect("the buffers register before any I/O");
    let slots = start_reads(&port, &mut bufs);
    let mut ents = sys::Entries::new(16);
    ents.set_min(4);
    let mut out = Vec::new();
    sys::wait_with(&port, &mut ents, &mut out, 5000);
    assert_eq!(out.len(), 4, "all four registered reads complete in one wait");
    for s in &slots {
        assert!(sys::outcome(s).is_ok(), "each read moved its full 4 KiB");
    }
    assert!(bufs.iter().all(|b| b.iter().all(|&x| x == 9)), "the reads landed in the registered buffers");
    drop(port);
    drop(slots);
    let _ = std::fs::remove_file(&file);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn batched_writes_then_a_flush_complete_on_the_batched_engine() {
    let dir = super::test_root().join(format!("mapio-batchw-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("test folder");
    let file = dir.join("batchw.bin");
    let (f, id) = sys::create_new(&file, false, false).expect("test file created");
    sys::write_at(&f, &vec![0u8; 16 * 1024], 0).expect("test file sized");
    drop(f);
    let port = open_batched(&file, id, 4);
    let mut bufs: Vec<Vec<u8>> = (0..4).map(|_| vec![7u8; 4096]).collect();
    let regions: Vec<(usize, u32)> = bufs.iter_mut().map(|b| (b.as_mut_ptr() as usize, 4096u32)).collect();
    sys::register_io(&port, &regions).expect("the buffers register before any I/O");
    let mut slots = Vec::new();
    for (i, b) in bufs.iter_mut().enumerate() {
        let mut s = sys::Slot::new(b.as_mut_ptr(), 4096);
        // SAFETY: the buffer is owned by `bufs` and outlives the port, which the test drops first.
        unsafe { sys::submit(&port, &mut s, (i * 4096) as u64, false).expect("write starts") };
        slots.push(s);
    }
    let mut ents = sys::Entries::new(8);
    ents.set_min(4);
    let mut out = Vec::new();
    sys::wait_with(&port, &mut ents, &mut out, 5000);
    assert_eq!(out.len(), 4, "all four writes complete");
    assert!(slots.iter().all(|s| sys::outcome(s).is_ok()), "each write moved its full 4 KiB");
    sys::flush_result(&port).expect("the flush completes");
    let back = std::fs::read(&file).expect("test file readable");
    assert!(back[..16 * 1024].iter().all(|&x| x == 7), "the writes reached the file");
    drop(port);
    drop(slots);
    let _ = std::fs::remove_file(&file);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The polled setups: Windows refuses IOPOLL and SQPOLL (it has neither) and spin needs no setup; Linux builds IOPOLL
/// (after one direct probe read) and SQPOLL, or refuses each with the kernel's reason. Either way nothing runs unpolled.
#[test]
fn polled_setup_runs_or_refuses_with_a_reason() {
    let dir = super::test_root().join(format!("mapio-poll-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("test folder");
    let file = dir.join("poll.bin");
    let (f, id) = sys::create_new(&file, false, false).expect("test file created");
    sys::write_at(&f, &vec![5u8; 64 * 1024], 0).expect("test file filled");
    drop(f);
    #[cfg(windows)]
    {
        let port = sys::open_async(&file, false, false, false, id).expect("port opens");
        let why = sys::configure_io(&port, &[], PollMode::Iopoll, 8).expect_err("Windows has no IOPOLL");
        assert!(why.contains("Windows"), "the refusal names the system: {why}");
        assert!(sys::configure_io(&port, &[], PollMode::Spin, 8).is_ok(), "spin needs no setup");
    }
    #[cfg(unix)]
    {
        // Polled completion needs direct I/O. If this folder refuses it, the row is refused by `io_knobs` before any
        // run, so the test reports that and stops rather than hiding it.
        match sys::open_async(&file, false, true, false, id) {
            Err(e) => eprintln!("polled setup not tested here: direct I/O is unavailable in this folder ({e})"),
            Ok(port) => {
                match sys::configure_io(&port, &[], PollMode::Iopoll, 8) {
                    Ok(()) => eprintln!("IOPOLL: built on this kernel (probe read completed)"),
                    Err(why) => {
                        eprintln!("NOT RUN: IOPOLL refused here (kernel or file system), so no polled read ran: {why}");
                        assert!(why.contains("polled") || why.contains("IOPOLL"), "a refusal names the reason: {why}");
                    }
                }
                // A setup is applied once, before the first request: SQPOLL gets a port of its own.
                let sq = sys::open_async(&file, false, true, false, id).expect("second port opens");
                match sys::configure_io(&sq, &[], PollMode::Sqpoll, 8) {
                    Ok(()) => eprintln!("SQPOLL: built on this kernel"),
                    Err(why) => {
                        eprintln!("NOT RUN: SQPOLL refused on this kernel, so no kernel-polled read ran: {why}");
                        assert!(why.contains("SQPOLL") || why.contains("io_uring"), "a refusal names the reason: {why}");
                    }
                }
            }
        }
    }
    let _ = std::fs::remove_file(&file);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Reads through a kernel-polled submit queue: on Linux the SQPOLL ring takes the reads and they complete; on Windows the
/// setup is refused (it has no SQPOLL), and the test checks that the refusal happens before any read is started.
#[test]
fn sqpoll_reads_complete_or_the_setup_is_refused() {
    let dir = super::test_root().join(format!("mapio-sqp-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("test folder");
    let file = dir.join("sqp.bin");
    let (f, id) = sys::create_new(&file, false, false).expect("test file created");
    sys::write_at(&f, &vec![4u8; 64 * 1024], 0).expect("test file filled");
    drop(f);
    let port = sys::open_async(&file, false, false, false, id).expect("port opens");
    // A refusal is not proof. When the kernel probe can build the ring, the port's setup must build it too; a refusal
    // then fails the test. When the probe cannot build it, the run is NOT RUN and says why (the parity row cites that).
    #[cfg(unix)]
    let probe_builds = sys::engine_caps(4).sqpoll.is_none();
    match sys::configure_io(&port, &[], PollMode::Sqpoll, 4) {
        Err(why) => {
            #[cfg(windows)]
            assert!(why.contains("SQPOLL"), "the refusal names the setup: {why}");
            #[cfg(unix)]
            {
                assert!(why.contains("SQPOLL") || why.contains("io_uring"), "the refusal names the reason: {why}");
                assert!(!probe_builds, "the probe built an SQPOLL ring but the port's setup refused it: {why}");
            }
            eprintln!("NOT RUN: SQPOLL setup refused here, so no SQPOLL read ran: {why}");
        }
        Ok(()) => {
            let mut bufs: Vec<Vec<u8>> = (0..4).map(|_| vec![0u8; 4096]).collect();
            let slots = start_reads(&port, &mut bufs);
            let mut ents = sys::Entries::new(8);
            ents.set_min(4);
            let mut out = Vec::new();
            sys::wait_with(&port, &mut ents, &mut out, 5000);
            assert_eq!(out.len(), 4, "every read completes through the kernel-polled queue");
            assert!(slots.iter().all(|s| sys::outcome(s).is_ok()), "each read moved its full 4 KiB");
            assert!(bufs.iter().all(|b| b.iter().all(|&x| x == 4)), "the reads landed");
            // Every read was taken, so nothing is in flight: the slots may go before the port.
            drop(slots);
        }
    }
    // The port closes before its file is removed (Windows does not delete an open file).
    drop(port);
    let _ = std::fs::remove_file(&file);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn reap_min_waits_for_that_many_completions() {
    let (dir, file, port) = port_on_file("reapmin", 64 * 1024);
    let mut bufs: Vec<Vec<u8>> = (0..4).map(|_| vec![0u8; 4096]).collect();
    let slots = start_reads(&port, &mut bufs);
    let mut ents = sys::Entries::new(16);
    ents.set_min(4);
    let mut out = Vec::new();
    // One call with a generous limit: it must hand back all four, not whichever finished first.
    sys::wait_with(&port, &mut ents, &mut out, 5000);
    assert_eq!(out.len(), 4, "reap min 4: one wait returned every completion it was asked for");
    drop(port);
    drop(slots);
    let _ = std::fs::remove_file(&file);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn reap_max_caps_each_wait() {
    let (dir, file, port) = port_on_file("reapmax", 64 * 1024);
    let mut bufs: Vec<Vec<u8>> = (0..4).map(|_| vec![0u8; 4096]).collect();
    let slots = start_reads(&port, &mut bufs);
    let mut ents = sys::Entries::new(2);
    let mut out = Vec::new();
    let t = Instant::now();
    let mut total = 0usize;
    while total < 4 && t.elapsed() < Duration::from_secs(5) {
        sys::wait_with(&port, &mut ents, &mut out, 1000);
        assert!(out.len() <= 2, "reap max 2: a wait never returns more than two completions");
        total += out.len();
    }
    assert_eq!(total, 4, "every read still completes, two at a time");
    drop(port);
    drop(slots);
    let _ = std::fs::remove_file(&file);
    let _ = std::fs::remove_dir_all(&dir);
}
