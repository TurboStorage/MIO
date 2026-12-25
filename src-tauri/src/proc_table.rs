//! Every process with its memory, I/O and processor counters from one call (NtQuerySystemInformation, class 5).
//!
//! Opening each process and asking it five questions costs a few milliseconds of processor time a second on a PC with
//! hundreds of processes; this call returns the same counters in one copy, and also covers processes that may not be
//! opened. 64-bit Windows only (the offsets below).

use crate::sys_cpu::{ProcCum, ProcSnap};
use crate::sysmon::ProcMem;
use std::ffi::c_void;

#[link(name = "ntdll")]
extern "system" {
    fn NtQuerySystemInformation(class: u32, info: *mut c_void, len: u32, ret_len: *mut u32) -> i32;
}

const SYSTEM_PROCESS_INFORMATION: u32 = 5;
const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004u32 as i32;

/// Byte offsets inside one SYSTEM_PROCESS_INFORMATION record on 64-bit Windows.
mod at {
    pub const NEXT: usize = 0;
    pub const USER_TIME: usize = 40;
    pub const KERNEL_TIME: usize = 48;
    pub const NAME_LEN: usize = 56;
    pub const NAME_PTR: usize = 64;
    pub const PID: usize = 80;
    pub const PEAK_WORKING_SET: usize = 136;
    pub const WORKING_SET: usize = 144;
    pub const PRIVATE: usize = 184;
    pub const READ_OPS: usize = 208;
    pub const WRITE_OPS: usize = 216;
    pub const READ_BYTES: usize = 232;
    pub const WRITE_BYTES: usize = 240;
    /// Size of the record without its threads.
    pub const FIXED: usize = 256;
}

/// The record list in `buf`, which was filled at address `base` (the name pointers point into it).
fn parse(buf: &[u8], base: usize) -> (Vec<ProcMem>, Vec<ProcSnap>) {
    let (mut procs, mut snaps) = (Vec::new(), Vec::new());
    let mut pos = 0usize;
    while let Some(rec) = buf.get(pos..).filter(|r| r.len() >= at::FIXED) {
        let u64_at = |o: usize| u64::from_le_bytes(rec[o..o + 8].try_into().unwrap());
        let next = u32::from_le_bytes(rec[at::NEXT..at::NEXT + 4].try_into().unwrap()) as usize;
        let pid = u64_at(at::PID) as u32;
        if pid != 0 {
            let name_len = u16::from_le_bytes([rec[at::NAME_LEN], rec[at::NAME_LEN + 1]]) as usize;
            let name = (u64_at(at::NAME_PTR) as usize)
                .checked_sub(base)
                .and_then(|o| buf.get(o..o.checked_add(name_len)?))
                .map(|b| String::from_utf16_lossy(&b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<u16>>()))
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| if pid == 4 { "System".into() } else { format!("pid {pid}") });
            let cum = ProcCum {
                read_bytes: u64_at(at::READ_BYTES),
                write_bytes: u64_at(at::WRITE_BYTES),
                read_ops: u64_at(at::READ_OPS),
                write_ops: u64_at(at::WRITE_OPS),
                cpu_ticks: u64_at(at::USER_TIME).wrapping_add(u64_at(at::KERNEL_TIME)),
            };
            snaps.push(ProcSnap { pid, name: name.clone(), cum });
            procs.push(ProcMem { pid, name, working_set: u64_at(at::WORKING_SET), private: u64_at(at::PRIVATE), peak: u64_at(at::PEAK_WORKING_SET) });
        }
        if next == 0 {
            break;
        }
        pos += next;
    }
    procs.sort_by_key(|p| std::cmp::Reverse(p.working_set));
    (procs, snaps)
}

/// Reads the table, keeping its buffer between calls.
#[derive(Default)]
pub struct Table {
    buf: Vec<u64>,
}

impl Table {
    /// Every process, largest working set first, and its cumulative counters. None when Windows refuses the call.
    pub fn read(&mut self) -> Option<(Vec<ProcMem>, Vec<ProcSnap>)> {
        if cfg!(not(target_pointer_width = "64")) {
            return None;
        }
        if self.buf.is_empty() {
            self.buf = vec![0; 1 << 17];
        }
        for _ in 0..8 {
            let bytes = self.buf.len() * 8;
            let mut ret = 0u32;
            // SAFETY: the buffer is `bytes` long, 8-byte aligned and lives through the call.
            let st = unsafe { NtQuerySystemInformation(SYSTEM_PROCESS_INFORMATION, self.buf.as_mut_ptr() as *mut c_void, bytes as u32, &mut ret) };
            if st == STATUS_INFO_LENGTH_MISMATCH {
                let want = (ret as usize).max(bytes) / 8 * 5 / 4;
                if want > 1 << 25 {
                    return None;
                }
                self.buf = vec![0; want];
                continue;
            }
            if st < 0 {
                return None;
            }
            let used = (ret as usize).min(bytes);
            // SAFETY: `used` is within the buffer the call just filled.
            let data = unsafe { std::slice::from_raw_parts(self.buf.as_ptr() as *const u8, used) };
            return Some(parse(data, self.buf.as_ptr() as usize));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(next: u32, pid: u64, name_at: Option<(usize, usize)>, seed: u64) -> Vec<u8> {
        let mut r = vec![0u8; at::FIXED];
        let mut put = |o: usize, v: u64| r[o..o + 8].copy_from_slice(&v.to_le_bytes());
        put(at::USER_TIME, seed + 1);
        put(at::KERNEL_TIME, seed + 2);
        put(at::PID, pid);
        put(at::PEAK_WORKING_SET, seed + 3);
        put(at::WORKING_SET, seed + 4);
        put(at::PRIVATE, seed + 5);
        put(at::READ_OPS, seed + 6);
        put(at::WRITE_OPS, seed + 7);
        put(at::READ_BYTES, seed + 8);
        put(at::WRITE_BYTES, seed + 9);
        if let Some((ptr, len)) = name_at {
            put(at::NAME_PTR, ptr as u64);
            r[at::NAME_LEN..at::NAME_LEN + 2].copy_from_slice(&(len as u16).to_le_bytes());
        }
        r[at::NEXT..at::NEXT + 4].copy_from_slice(&next.to_le_bytes());
        r
    }

    #[test]
    fn records_are_read_with_names_and_counters() {
        let base = 0x10000;
        let name: Vec<u8> = "a.exe".encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
        let mut buf = record(at::FIXED as u32, 0, None, 0);
        buf.extend(record(at::FIXED as u32, 4, None, 100));
        buf.extend(record(0, 77, Some((base + 3 * at::FIXED, name.len())), 1000));
        buf.extend(&name);
        let (procs, snaps) = parse(&buf, base);
        assert_eq!(procs.iter().map(|p| (p.pid, p.name.as_str(), p.working_set, p.private, p.peak)).collect::<Vec<_>>(), vec![(77, "a.exe", 1004, 1005, 1003), (4, "System", 104, 105, 103)], "largest first, the idle process left out");
        assert_eq!(snaps[1].cum, ProcCum { read_bytes: 1008, write_bytes: 1009, read_ops: 1006, write_ops: 1007, cpu_ticks: 2003 });
    }

    #[test]
    fn a_broken_list_ends_without_reading_outside_the_buffer() {
        assert!(parse(&[0u8; 40], 0).0.is_empty(), "shorter than one record");
        let far = record(1 << 30, 9, Some((usize::MAX - 4, 40)), 0);
        let (p, _) = parse(&far, 0x10000);
        assert_eq!(p[0].name, "pid 9", "a name outside the buffer is not read");
    }

    /// The offsets against Windows' own per-process calls, for this process.
    #[test]
    fn own_counters_match_the_per_process_calls() {
        use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
        use windows::Win32::System::Threading::GetCurrentProcess;
        let hold = vec![1u8; 32 << 20];
        let me = std::process::id();
        let before = crate::sys_cpu::process_cum(unsafe { GetCurrentProcess() }).unwrap();
        let (procs, snaps) = Table::default().read().expect("the process table");
        let after = crate::sys_cpu::process_cum(unsafe { GetCurrentProcess() }).unwrap();
        let mut c = PROCESS_MEMORY_COUNTERS::default();
        assert!(unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32) }.as_bool());
        let p = procs.iter().find(|p| p.pid == me).expect("this process is listed");
        let s = snaps.iter().find(|s| s.pid == me).unwrap();
        for (what, lo, v, hi) in [
            ("bytes read", before.read_bytes, s.cum.read_bytes, after.read_bytes),
            ("bytes written", before.write_bytes, s.cum.write_bytes, after.write_bytes),
            ("reads", before.read_ops, s.cum.read_ops, after.read_ops),
            ("writes", before.write_ops, s.cum.write_ops, after.write_ops),
            ("processor time", before.cpu_ticks, s.cum.cpu_ticks, after.cpu_ticks),
        ] {
            assert!(lo <= v && v <= hi, "{what}: {lo} <= {v} <= {hi}");
        }
        let near = |a: u64, b: u64| a.abs_diff(b) <= 24 << 20;
        assert!(near(p.working_set, c.WorkingSetSize as u64), "working set {} vs {}", p.working_set, c.WorkingSetSize);
        assert!(near(p.private, c.PagefileUsage as u64), "private {} vs {}", p.private, c.PagefileUsage);
        assert!(near(p.peak, c.PeakWorkingSetSize as u64), "peak {} vs {}", p.peak, c.PeakWorkingSetSize);
        let exe = std::env::current_exe().unwrap();
        assert_eq!(p.name, exe.file_name().unwrap().to_string_lossy());
        assert_eq!(hold[100], 1);
    }
}
