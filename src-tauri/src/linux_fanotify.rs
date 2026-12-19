//! fanotify source for the Linux collector: file reads and writes from the kernel's fanotify notifications, for machines
//! where neither CO-RE eBPF nor a trusted bpftrace is available. fanotify names the file and the process but not the byte
//! count, so these events carry unknown bytes (`bytes: None`) and the desktop shows operation counts. Needs
//! CAP_SYS_ADMIN, so the collector must run as root. Kernel interface: fanotify(7) and /usr/include/linux/fanotify.h
//! (linux 6.18 headers, read 2026-12-08). The lifecycle mirrors `linux_collector_core`: watch only while a desktop wants
//! tracing and is not paused, and acknowledge `stopped` only after the group is closed.

use crate::linux_collector::{resolve_path, Hub};
use crate::linux_collector_protocol::{Event, EventCategory, EventSource, Operation};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The events the source reports, and so the only ones it marks: reads (ACCESS) and writes (MODIFY). Open and close are
/// not reported by this protocol, so they are not watched; watching them would only wake the source for nothing.
pub const MARKS: u64 = libc::FAN_ACCESS | libc::FAN_MODIFY;

/// One decoded fanotify record (the fields this source uses).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fan { pub mask: u64, pub fd: i32, pub pid: i32 }

/// Decodes a read() buffer into records. A truncated tail, a version mismatch or an impossible length ends the walk.
pub fn parse_fan(buf: &[u8]) -> Vec<Fan> {
    let sz = std::mem::size_of::<libc::fanotify_event_metadata>();
    let mut out = Vec::new();
    let mut off = 0;
    while off + sz <= buf.len() {
        // SAFETY: [off, off + sz) lies inside buf by the loop condition; read_unaligned copes with any alignment.
        let m: libc::fanotify_event_metadata = unsafe { std::ptr::read_unaligned(buf[off..].as_ptr().cast()) };
        let len = m.event_len as usize;
        if m.vers != libc::FANOTIFY_METADATA_VERSION || len < sz || off + len > buf.len() { break; }
        out.push(Fan { mask: m.mask, fd: m.fd, pid: m.pid });
        off += len;
    }
    out
}

/// Read or write for a record's mask; nothing else is reported.
pub fn op_of(mask: u64) -> Option<Operation> {
    if mask & libc::FAN_MODIFY != 0 { Some(Operation::Write) } else if mask & libc::FAN_ACCESS != 0 { Some(Operation::Read) } else { None }
}

/// Mount points of real, disk-backed file systems from the text of /proc/self/mountinfo (tmpfs, proc and the like are
/// not watched: their traffic is not user file activity).
pub fn real_mounts(mountinfo: &str) -> Vec<String> {
    const REAL: [&str; 12] = ["ext4", "ext3", "ext2", "xfs", "btrfs", "f2fs", "vfat", "exfat", "ntfs", "ntfs3", "fuseblk", "zfs"];
    let mut out: Vec<String> = Vec::new();
    for l in mountinfo.lines() {
        let Some((pre, post)) = l.split_once(" - ") else { continue };
        let (Some(mp), Some(fs)) = (pre.split_whitespace().nth(4), post.split_whitespace().next()) else { continue };
        let mp = mp.replace("\\040", " ");
        if REAL.contains(&fs) && !out.contains(&mp) { out.push(mp); }
    }
    out
}

/// Whether this kernel and this process can use fanotify at all (CAP_SYS_ADMIN). Opens and closes one group.
pub fn probe() -> Result<(), String> {
    init().map(drop).map_err(|e| format!("fanotify needs CAP_SYS_ADMIN and kernel support: {e}"))
}

fn init() -> io::Result<OwnedFd> {
    // SAFETY: a plain syscall with constant flags; a negative result is an error and owns nothing.
    let fd = unsafe { libc::fanotify_init(libc::FAN_CLOEXEC | libc::FAN_CLASS_NOTIF | libc::FAN_NONBLOCK, (libc::O_RDONLY | libc::O_LARGEFILE) as u32) };
    if fd < 0 { return Err(io::Error::last_os_error()); }
    // SAFETY: fd is a fresh descriptor this process owns, so OwnedFd is its only owner and closes it.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// An open fanotify group with marks on some mounts. Dropping it closes the group, which ends its marks.
pub struct Watch { fd: OwnedFd, pub marked: usize }

impl Watch {
    /// Marks each mount in `mounts` (absolute paths). Fails only when the group cannot be made or no mount can be marked.
    pub fn open(mounts: &[String]) -> io::Result<Watch> {
        let fd = init()?;
        let mut marked = 0;
        for m in mounts {
            let c = std::ffi::CString::new(m.as_str()).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "mount path has a NUL"))?;
            // SAFETY: fd is a live fanotify group and c is NUL-terminated; with AT_FDCWD an absolute path ignores dirfd.
            let r = unsafe { libc::fanotify_mark(fd.as_raw_fd(), libc::FAN_MARK_ADD | libc::FAN_MARK_MOUNT, MARKS, libc::AT_FDCWD, c.as_ptr()) };
            if r == 0 { marked += 1 } else { eprintln!("mapio-collector: cannot watch {m}: {}", io::Error::last_os_error()); }
        }
        if marked == 0 { return Err(io::Error::other("no mount could be watched")); }
        Ok(Watch { fd, marked })
    }
}

fn now_ms() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0) }

/// Turns one buffer of kernel records into events. Each record's descriptor is owned here and closed when its record is
/// done, whichever branch ends it. The path is the file the event's descriptor names, through `resolve_path` (regular
/// files only, the same filtering as the bpftrace and CO-RE sources); this process's own events are dropped.
pub fn dispatch(buf: &[u8], hub: &Hub, proc_root: &Path, own_pid: u32) {
    for f in parse_fan(buf) {
        // The kernel queued an overflow: events were lost. The count is a lower bound (the queue dropped them).
        if f.mask & libc::FAN_Q_OVERFLOW != 0 { hub.stats.lost_events.fetch_add(1, Relaxed); }
        if f.fd < 0 { continue; }
        // SAFETY: the kernel handed this process the descriptor with the event, and nothing else owns it.
        let owned = unsafe { OwnedFd::from_raw_fd(f.fd) };
        if f.pid <= 0 || f.pid as u32 == own_pid { continue; }
        let Some(operation) = op_of(f.mask) else { continue };
        let category = match operation { Operation::Read => EventCategory::ScalarRead, _ => EventCategory::ScalarWrite };
        // An unresolved path is published with no path (the engine names it "Unresolved\<program>"), never dropped. It is
        // delivered, so it is not a filtered event: the GUI side counts it as unresolved (linux_capture).
        let path = resolve_path(proc_root, own_pid, owned.as_raw_fd());
        hub.publish(&Event { pid: f.pid as u32, time_ms: now_ms(), operation, category, source: EventSource::Fanotify, bytes: None, path });
    }
}

/// Reads and dispatches records from `watch` until `stop` is set or no desktop wants tracing any more.
pub fn watch_loop(watch: &Watch, hub: &Hub, proc_root: &Path, own_pid: u32, stop: &AtomicBool) {
    let mut buf = vec![0u8; 256 * 1024];
    while hub.wanted() && !stop.load(Relaxed) {
        let mut p = libc::pollfd { fd: watch.fd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: one valid pollfd; 100 ms bounds the wait so a pause or a stop is seen promptly.
        if unsafe { libc::poll(&mut p, 1, 100) } <= 0 { continue; }
        // SAFETY: buf is writable for its full length; the group is non-blocking, so an empty queue returns at once.
        let n = unsafe { libc::read(watch.fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
        if n <= 0 { continue; }
        dispatch(&buf[..n as usize], hub, proc_root, own_pid);
    }
}

fn run_session(hub: &Hub, proc_root: &Path, own_pid: u32, stop: &AtomicBool) -> Result<(), String> {
    let mountinfo = std::fs::read_to_string("/proc/self/mountinfo").map_err(|e| format!("cannot read the mount table: {e}"))?;
    let watch = Watch::open(&real_mounts(&mountinfo)).map_err(|e| format!("fanotify: {e}"))?;
    eprintln!("mapio-collector: watching {} mount(s) with fanotify (no byte counts)", watch.marked);
    hub.set_attached();
    watch_loop(&watch, hub, proc_root, own_pid, stop);
    drop(watch);
    hub.set_stopped();
    Ok(())
}

/// Lifecycle loop for fanotify, shaped like `trace_core_forever`: it watches only while a desktop wants tracing, and a
/// failed attach is reported to the desktops and retried with backoff.
pub fn trace_fanotify_forever(hub: &Hub, proc_root: &Path, own_pid: u32, stop: &AtomicBool) {
    let mut backoff = Duration::from_secs(1);
    while !stop.load(Relaxed) {
        if !hub.begin_session() {
            std::thread::sleep(Duration::from_millis(100));
            continue;
        }
        match run_session(hub, proc_root, own_pid, stop) {
            Ok(()) => backoff = Duration::from_secs(1),
            Err(e) => {
                eprintln!("mapio-collector: fanotify session failed: {e}");
                hub.set_attach_failed(&e);
                std::thread::sleep(backoff);
                backoff = (backoff * 2).min(Duration::from_secs(30));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux_collector_protocol::{read_handshake, read_message, Message};
    use std::os::fd::IntoRawFd;
    use std::os::unix::net::UnixStream;
    use std::path::PathBuf;
    use std::sync::Arc;

    const OWN: u32 = 4242;

    /// One fanotify_event_metadata record built byte by byte from /usr/include/linux/fanotify.h (linux 6.18 headers,
    /// read 2026-12-08): event_len u32 @0, vers u8 @4, reserved u8 @5, metadata_len u16 @6, mask u64 @8, fd s32 @16,
    /// pid s32 @20. Built by hand so the test does not depend on the libc struct it is checking.
    fn record(mask: u64, fd: i32, pid: i32) -> Vec<u8> {
        let mut r = vec![0u8; 24];
        r[0..4].copy_from_slice(&24u32.to_ne_bytes());
        r[4] = 3;
        r[6..8].copy_from_slice(&24u16.to_ne_bytes());
        r[8..16].copy_from_slice(&mask.to_ne_bytes());
        r[16..20].copy_from_slice(&fd.to_ne_bytes());
        r[20..24].copy_from_slice(&pid.to_ne_bytes());
        r
    }

    /// A proc look-alike for OWN: `<dir>/<OWN>/fd/<n>` links to a file in `dir`. Returns the directory.
    fn fake_proc(name: &str) -> PathBuf {
        let dir = crate::bench::test_root().join(format!("mapio-fan-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(OWN.to_string()).join("fd")).unwrap();
        std::fs::write(dir.join("f.dat"), b"x").unwrap();
        dir
    }

    /// Opens `target` and links that descriptor's number in the fake proc. dispatch() owns and closes the descriptor.
    fn open_linked(dir: &Path, target: &Path) -> i32 {
        let fd = std::fs::File::open(target).unwrap().into_raw_fd();
        // A closed descriptor's number is reused, so a link left by an earlier test step may still be there.
        let link = dir.join(OWN.to_string()).join("fd").join(fd.to_string());
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(target, link).unwrap();
        fd
    }

    fn attached(hub: &Hub) -> UnixStream {
        let (server, mut client) = UnixStream::pair().unwrap();
        hub.add(server).unwrap();
        hub.set_attached();
        read_handshake(&mut client).unwrap();
        client
    }

    fn next_event(client: &mut UnixStream) -> Event {
        loop {
            if let Message::Event(e) = read_message(&mut *client).unwrap() { return e; }
        }
    }

    #[test]
    fn fanotify_metadata_layout_matches_the_kernel_header() {
        // /usr/include/linux/fanotify.h: struct fanotify_event_metadata, 24 bytes, mask aligned to 8 on every bitness.
        assert_eq!(std::mem::size_of::<libc::fanotify_event_metadata>(), 24);
        assert_eq!(std::mem::offset_of!(libc::fanotify_event_metadata, mask), 8);
        assert_eq!(std::mem::offset_of!(libc::fanotify_event_metadata, fd), 16);
        assert_eq!(std::mem::offset_of!(libc::fanotify_event_metadata, pid), 20);
        assert_eq!(libc::FANOTIFY_METADATA_VERSION, 3);
    }

    #[test]
    fn fanotify_buffers_decode_and_a_cut_or_mismatched_tail_stops_the_walk() {
        let mut buf = record(libc::FAN_MODIFY, 5, 100);
        buf.extend(record(libc::FAN_ACCESS, 6, 101));
        assert_eq!(parse_fan(&buf), vec![Fan { mask: libc::FAN_MODIFY, fd: 5, pid: 100 }, Fan { mask: libc::FAN_ACCESS, fd: 6, pid: 101 }]);
        assert_eq!(parse_fan(&buf[..buf.len() - 3]).len(), 1, "a cut record is not read");
        let mut bad = record(libc::FAN_MODIFY, 5, 100);
        bad[4] = 99;
        assert!(parse_fan(&bad).is_empty(), "an unknown metadata version ends the walk");
        let mut short = record(libc::FAN_MODIFY, 5, 100);
        short[0] = 1;
        assert!(parse_fan(&short).is_empty(), "an event_len smaller than the header ends the walk");
        assert!(parse_fan(&[]).is_empty());
    }

    #[test]
    fn masks_map_to_read_and_write_and_nothing_else() {
        assert_eq!(op_of(libc::FAN_MODIFY), Some(Operation::Write));
        assert_eq!(op_of(libc::FAN_ACCESS), Some(Operation::Read));
        assert_eq!(op_of(libc::FAN_MODIFY | libc::FAN_ACCESS), Some(Operation::Write));
        assert_eq!(op_of(libc::FAN_OPEN), None, "open is not a read or write");
        assert_eq!(op_of(libc::FAN_CLOSE_WRITE), None, "close is not a read or write");
        assert_eq!(op_of(libc::FAN_Q_OVERFLOW), None);
    }

    #[test]
    fn marks_watch_only_the_operations_the_source_reports() {
        assert_eq!(MARKS, libc::FAN_ACCESS | libc::FAN_MODIFY);
    }

    #[test]
    fn mountinfo_gives_only_disk_backed_mounts() {
        let t = "22 1 259:2 / / rw - ext4 /dev/nvme0n1p2 rw\n30 22 0:5 / /proc rw - proc proc rw\n41 22 259:3 / /mnt/data\\040x rw - xfs /dev/nvme1n1 rw\n50 22 0:30 / /dev/shm rw - tmpfs tmpfs rw\n51 22 259:2 / / rw - ext4 /dev/nvme0n1p2 rw\n";
        assert_eq!(real_mounts(t), vec!["/".to_string(), "/mnt/data x".to_string()]);
    }

    #[test]
    fn a_write_and_a_read_become_fanotify_events_with_unknown_bytes() {
        let hub = Hub::default();
        let mut client = attached(&hub);
        let dir = fake_proc("basic");
        let data = dir.join("f.dat");
        let (w, r) = (open_linked(&dir, &data), open_linked(&dir, &data));
        let mut buf = record(libc::FAN_MODIFY, w, 77);
        buf.extend(record(libc::FAN_ACCESS, r, 78));
        dispatch(&buf, &hub, &dir, OWN);
        let write = next_event(&mut client);
        assert_eq!((write.pid, write.operation, write.category, write.source), (77, Operation::Write, EventCategory::ScalarWrite, EventSource::Fanotify));
        assert_eq!((write.bytes, write.path.as_deref()), (None, Some(data.to_str().unwrap())), "fanotify has no byte counts: unknown, not 0");
        let read = next_event(&mut client);
        assert_eq!((read.pid, read.operation, read.category, read.bytes), (78, Operation::Read, EventCategory::ScalarRead, None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn own_events_are_dropped_and_non_regular_files_are_delivered_with_no_path() {
        let hub = Hub::default();
        let mut client = attached(&hub);
        let dir = fake_proc("dropped");
        let data = dir.join("f.dat");
        let own_fd = open_linked(&dir, &data);
        let dev_null = std::fs::File::open("/dev/null").unwrap().into_raw_fd();
        std::os::unix::fs::symlink("/dev/null", dir.join(OWN.to_string()).join("fd").join(dev_null.to_string())).unwrap();
        let mut buf = record(libc::FAN_MODIFY, own_fd, OWN as i32);
        buf.extend(record(libc::FAN_MODIFY, dev_null, 77));
        dispatch(&buf, &hub, &dir, OWN);
        // A device is not a regular file: delivered with no path (the engine names it unresolved), not dropped.
        let dev = next_event(&mut client);
        assert_eq!((dev.pid, dev.path.clone()), (77, None), "a device is delivered with no path");
        assert_eq!(hub.stats.unresolved.load(Relaxed), 0, "not filtered");
        // A later ordinary event still reaches the desktop: nothing above stalled the source.
        let ok_fd = open_linked(&dir, &data);
        dispatch(&record(libc::FAN_MODIFY, ok_fd, 79), &hub, &dir, OWN);
        assert_eq!(next_event(&mut client).pid, 79);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_queue_overflow_counts_as_lost_events_and_carries_no_descriptor() {
        let hub = Hub::default();
        let dir = fake_proc("overflow");
        dispatch(&record(libc::FAN_Q_OVERFLOW, -1, 0), &hub, &dir, OWN);
        assert_eq!(hub.stats.lost_events.load(Relaxed), 1);
        assert_eq!(hub.client_count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn probing_needs_cap_sys_admin_and_says_so_without_it() {
        let root = unsafe { libc::geteuid() } == 0;
        let r = probe();
        if root {
            assert!(r.is_ok(), "{r:?}");
        } else {
            let e = r.unwrap_err();
            assert!(e.contains("CAP_SYS_ADMIN"), "{e}");
        }
    }

    /// Needs root (CAP_SYS_ADMIN): `sudo cargo test --lib linux_fanotify -- --ignored`. Watches only /dev/shm (tmpfs)
    /// and writes one file under the test root.
    #[test]
    #[ignore = "needs fanotify marks (root) and a write by another process on this host while it runs"]
    fn fanotify_sees_a_write_made_by_another_process() {
        let dir = crate::bench::test_root().join(format!("mapio-fan-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("probe.txt");
        let hub = Arc::new(Hub::default());
        let mut client = attached(&hub);
        let watch = Watch::open(&["/dev/shm".to_string()]).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let (h2, s2) = (hub.clone(), stop.clone());
        let t = std::thread::spawn(move || watch_loop(&watch, &h2, Path::new("/proc"), std::process::id(), &s2));
        std::thread::sleep(Duration::from_millis(300));
        let child = std::process::Command::new("sh").arg("-c").arg(format!("echo hi > '{}'", file.display())).status().unwrap();
        assert!(child.success());
        client.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let mut seen = false;
        for _ in 0..200 {
            match read_message(&mut client) {
                Ok(Message::Event(e)) if e.path.as_deref() == Some(file.to_str().unwrap()) && e.operation == Operation::Write => { seen = true; break; }
                Ok(_) => continue,
                Err(_) => break,
            }
        }
        stop.store(true, Relaxed);
        let _ = t.join();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(seen, "no fanotify write event for {}", file.display());
    }
}
