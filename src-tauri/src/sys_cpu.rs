//! Whole-machine CPU split and per-process I/O and CPU share, one sample a second, for the live charts.
//!
//! The parsing and delta math here are pure (fixture-tested). The OS readers are thin wrappers:
//! Windows: GetSystemTimes (whole machine) and GetProcessTimes + GetProcessIoCounters (per process, needs only
//! PROCESS_QUERY_LIMITED_INFORMATION, so no elevation). Linux: /proc/stat and /proc/<pid>/{stat,io}.
//!
//! Gap rule: a value that cannot be computed this second is None (JSON null), never zero. That covers the first
//! sample (no previous counter), a counter that went backwards (pid reuse or reset), a zero-length interval, and a
//! process that disappeared or could not be opened.
//!
//! Scope of the process byte counts: on Windows they are the I/O transfer counts, which include files, pipes and
//! sockets (not only drive I/O). On Linux they are the storage-layer counts (read_bytes/write_bytes in /proc/<pid>/io).
//! Each ProcRate carries its `scope` so the chart can say which one it is showing.

#[cfg(any(windows, test))]
use serde::Serialize;
use std::collections::HashMap;
#[cfg(any(windows, test))]
use std::time::Instant;

/// How many processes the frame carries (the busiest by bytes per second, then by CPU).
#[cfg(any(windows, test))]
pub const TOP_N: usize = 24;

/// Whole-machine CPU time since boot, in the counter's own unit (100 ns on Windows, USER_HZ ticks on Linux).
/// The three buckets are disjoint: `kernel` excludes idle (Windows' kernel counter includes it, so it is subtracted).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct CpuTotals {
    pub user: u64,
    pub kernel: u64,
    pub idle: u64,
    /// Linux only (time the hypervisor ran other guests). Always 0 on Windows.
    pub steal: u64,
}

impl CpuTotals {
    #[cfg(any(windows, test))]
    pub fn total(&self) -> u64 {
        self.user + self.kernel + self.idle + self.steal
    }
}

/// Windows GetSystemTimes: idle, kernel (which includes idle) and user, each as a FILETIME count in 100 ns.
#[cfg(any(windows, test))]
pub fn from_windows_times(idle: u64, kernel_incl_idle: u64, user: u64) -> CpuTotals {
    CpuTotals { user, kernel: kernel_incl_idle.saturating_sub(idle), idle, steal: 0 }
}

/// Parse the aggregate "cpu " line of /proc/stat. Fields: user nice system idle iowait irq softirq steal
/// (guest and guest_nice are already inside user/nice, so they are not added again). Missing steal reads as 0.
#[cfg(any(test, target_os = "linux"))]
pub fn parse_proc_stat(text: &str) -> Option<CpuTotals> {
    let line = text.lines().find(|l| l.starts_with("cpu "))?;
    let v: Vec<u64> = line.split_whitespace().skip(1).map(|x| x.parse::<u64>().ok()).collect::<Option<Vec<u64>>>()?;
    if v.len() < 4 {
        return None;
    }
    let g = |i: usize| v.get(i).copied().unwrap_or(0);
    Some(CpuTotals {
        user: g(0) + g(1),
        kernel: g(2) + g(5) + g(6),
        idle: g(3) + g(4),
        steal: g(7),
    })
}

/// Percent of the interval, split by kind. `total` is 100 minus idle (busy share); `kernel` and `user` are its parts.
#[derive(Serialize, Clone, Copy, Debug, PartialEq, Default)]
#[cfg(any(windows, test))]
pub struct CpuPct {
    pub total: f64,
    pub kernel: f64,
    pub user: f64,
}

/// Counter deltas between two whole-machine reads. None when a counter went backwards or nothing elapsed.
#[cfg(any(windows, test))]
pub fn cpu_delta(prev: &CpuTotals, cur: &CpuTotals) -> Option<(CpuTotals, u64)> {
    let d = CpuTotals {
        user: cur.user.checked_sub(prev.user)?,
        kernel: cur.kernel.checked_sub(prev.kernel)?,
        idle: cur.idle.checked_sub(prev.idle)?,
        steal: cur.steal.checked_sub(prev.steal)?,
    };
    let total = d.total();
    if total == 0 {
        return None;
    }
    Some((d, total))
}

/// Kernel, user and total CPU percent for an interval (see `cpu_delta`).
#[cfg(any(windows, test))]
pub fn cpu_pct(prev: &CpuTotals, cur: &CpuTotals) -> Option<CpuPct> {
    let (d, total) = cpu_delta(prev, cur)?;
    let t = total as f64;
    let clamp = |x: f64| x.clamp(0.0, 100.0);
    Some(CpuPct {
        total: clamp((total - d.idle) as f64 / t * 100.0),
        kernel: clamp(d.kernel as f64 / t * 100.0),
        user: clamp((d.user + d.steal) as f64 / t * 100.0),
    })
}

/// Cumulative counters for one process. `cpu_ticks` is user + kernel time in the same unit as CpuTotals.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct ProcCum {
    pub read_bytes: u64,
    pub write_bytes: u64,
    pub read_ops: u64,
    pub write_ops: u64,
    pub cpu_ticks: u64,
}

/// /proc/<pid>/io: rchar wchar syscr syscw read_bytes write_bytes (read_bytes and write_bytes are storage-layer).
#[cfg(any(test, target_os = "linux"))]
pub fn parse_proc_io(text: &str) -> Option<(u64, u64, u64, u64)> {
    let mut map: HashMap<&str, u64> = HashMap::new();
    for line in text.lines() {
        if let Some((k, v)) = line.split_once(':') {
            if let Ok(n) = v.trim().parse::<u64>() {
                map.insert(k.trim(), n);
            }
        }
    }
    Some((*map.get("read_bytes")?, *map.get("write_bytes")?, *map.get("syscr")?, *map.get("syscw")?))
}

/// /proc/<pid>/stat: utime and stime (fields 14 and 15) in ticks. The command name is in parentheses and may hold
/// spaces or ')', so the fields are read after the LAST ')'.
#[cfg(any(test, target_os = "linux"))]
pub fn parse_proc_pid_stat(text: &str) -> Option<u64> {
    let after = &text[text.rfind(')')? + 1..];
    let f: Vec<&str> = after.split_whitespace().collect();
    // after ')' the first field is state (field 3), so utime (14) is index 11 and stime (15) is index 12.
    let ut: u64 = f.get(11)?.parse().ok()?;
    let st: u64 = f.get(12)?.parse().ok()?;
    Some(ut + st)
}

/// Per-second rates for one process, plus its CPU share of the whole machine (0..100).
#[derive(Serialize, Clone, Debug, PartialEq)]
#[cfg(any(windows, test))]
pub struct ProcRate {
    pub pid: u32,
    pub name: String,
    pub r_bps: f64,
    pub w_bps: f64,
    pub r_ops: f64,
    pub w_ops: f64,
    /// Share of the whole machine's CPU capacity over the interval; null when the machine total is unknown.
    pub cpu_pct: Option<f64>,
    /// "windows-transfer" (all I/O kinds) or "linux-storage" (block layer). See the module comment.
    pub scope: &'static str,
}

/// Rates between two cumulative reads. None when a counter went backwards or the interval is not positive.
#[cfg(any(windows, test))]
pub fn proc_rate(prev: &ProcCum, cur: &ProcCum, dt_s: f64, machine_total_ticks: Option<u64>) -> Option<(f64, f64, f64, f64, Option<f64>)> {
    if !(dt_s > 0.0 && dt_s.is_finite()) {
        return None;
    }
    let rb = cur.read_bytes.checked_sub(prev.read_bytes)?;
    let wb = cur.write_bytes.checked_sub(prev.write_bytes)?;
    let ro = cur.read_ops.checked_sub(prev.read_ops)?;
    let wo = cur.write_ops.checked_sub(prev.write_ops)?;
    let ct = cur.cpu_ticks.checked_sub(prev.cpu_ticks)?;
    let cpu = machine_total_ticks.filter(|t| *t > 0).map(|t| (ct as f64 / t as f64 * 100.0).clamp(0.0, 100.0));
    Some((rb as f64 / dt_s, wb as f64 / dt_s, ro as f64 / dt_s, wo as f64 / dt_s, cpu))
}

/// Busiest first by bytes per second, then CPU share, then pid (stable). Keeps `n`.
#[cfg(any(windows, test))]
pub fn top_rates(mut v: Vec<ProcRate>, n: usize) -> Vec<ProcRate> {
    v.sort_by(|a, b| {
        let ab = a.r_bps + a.w_bps;
        let bb = b.r_bps + b.w_bps;
        bb.partial_cmp(&ab)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.cpu_pct.unwrap_or(0.0).partial_cmp(&a.cpu_pct.unwrap_or(0.0)).unwrap_or(std::cmp::Ordering::Equal))
            .then(a.pid.cmp(&b.pid))
    });
    v.truncate(n);
    v
}

/// One process as read this second.
#[derive(Clone, Debug)]
#[cfg(any(windows, test))]
pub struct ProcSnap {
    pub pid: u32,
    pub name: String,
    pub cum: ProcCum,
}

/// Whole-machine CPU for one second. Fields are None on the first sample and on any gap.
#[derive(Serialize, Clone, Copy, Debug, PartialEq, Default)]
#[cfg(any(windows, test))]
pub struct SysCpu {
    pub total_pct: Option<f64>,
    pub kernel_pct: Option<f64>,
    pub user_pct: Option<f64>,
    /// Logical processors (the capacity the percentages are of). Used for CPU ms per GB in the charts.
    pub cores: u32,
}

/// Carries the previous reading between seconds. One instance lives in the sampler thread.
#[derive(Default)]
#[cfg(any(windows, test))]
#[allow(dead_code)] // the Windows sampler builds it; Linux code only reads its fields
pub struct State {
    prev_sys: Option<CpuTotals>,
    prev_procs: HashMap<u32, ProcCum>,
    #[allow(dead_code)] // built only on the Windows path; no Linux reader yet
    last: Option<Instant>,
}

#[cfg(any(windows, test))]
impl State {
    /// Take this second's readings. The interval is measured here (from the previous call).
    #[cfg(windows)]
    pub fn tick(&mut self, sys: Option<CpuTotals>, procs: &[ProcSnap]) -> (SysCpu, Vec<ProcRate>, Option<u64>) {
        let now = Instant::now();
        let dt = self.last.map(|p| now.duration_since(p).as_secs_f64()).unwrap_or(0.0);
        self.last = Some(now);
        let (mut cpu, rates, machine) = self.step_at(sys, procs, dt);
        cpu.cores = std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(0);
        (cpu, rates, machine)
    }

    /// The same as `tick` with the interval given (for tests and for callers that time it themselves).
    #[cfg(any(windows, test))]
    pub fn step_at(&mut self, sys: Option<CpuTotals>, procs: &[ProcSnap], dt_s: f64) -> (SysCpu, Vec<ProcRate>, Option<u64>) {
        let (pct, delta_total) = match (self.prev_sys, sys) {
            (Some(p), Some(c)) => match (cpu_pct(&p, &c), cpu_delta(&p, &c)) {
                (Some(x), Some((_, t))) => (Some(x), Some(t)),
                _ => (None, None),
            },
            _ => (None, None),
        };
        self.prev_sys = sys;
        let cpu = SysCpu { total_pct: pct.map(|p| p.total), kernel_pct: pct.map(|p| p.kernel), user_pct: pct.map(|p| p.user), cores: 0 };

        let mut out = Vec::new();
        let mut next = HashMap::with_capacity(procs.len());
        for p in procs {
            if let Some(prev) = self.prev_procs.get(&p.pid) {
                if let Some((rb, wb, ro, wo, cpu_share)) = proc_rate(prev, &p.cum, dt_s, delta_total) {
                    out.push(ProcRate { pid: p.pid, name: p.name.clone(), r_bps: rb, w_bps: wb, r_ops: ro, w_ops: wo, cpu_pct: cpu_share, scope: PROC_SCOPE });
                }
            }
            next.insert(p.pid, p.cum);
        }
        self.prev_procs = next;
        (cpu, top_rates(out, TOP_N), delta_total)
    }
}

#[cfg(windows)]
pub const PROC_SCOPE: &str = "windows-transfer";
#[cfg(not(windows))]
#[cfg(any(windows, test))]
pub const PROC_SCOPE: &str = "linux-storage";

#[cfg(windows)]
fn ft(f: windows::Win32::Foundation::FILETIME) -> u64 {
    ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64
}

/// Whole-machine counters now (GetSystemTimes). None when the call fails.
#[cfg(windows)]
pub fn system_totals() -> Option<CpuTotals> {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::GetSystemTimes;
    let (mut i, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
    unsafe { GetSystemTimes(Some(&mut i as *mut FILETIME), Some(&mut k as *mut FILETIME), Some(&mut u as *mut FILETIME)).ok()? };
    Some(from_windows_times(ft(i), ft(k), ft(u)))
}

/// Cumulative I/O and CPU for one process handle (opened with PROCESS_QUERY_LIMITED_INFORMATION). None if refused.
#[cfg(windows)]
pub fn process_cum(h: windows::Win32::Foundation::HANDLE) -> Option<ProcCum> {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::{GetProcessIoCounters, GetProcessTimes, IO_COUNTERS};
    let mut io = IO_COUNTERS::default();
    unsafe { GetProcessIoCounters(h, &mut io as *mut IO_COUNTERS).ok()? };
    let (mut c, mut e, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    unsafe { GetProcessTimes(h, &mut c as *mut FILETIME, &mut e as *mut FILETIME, &mut k as *mut FILETIME, &mut u as *mut FILETIME).ok()? };
    Some(ProcCum {
        read_bytes: io.ReadTransferCount,
        write_bytes: io.WriteTransferCount,
        read_ops: io.ReadOperationCount,
        write_ops: io.WriteOperationCount,
        cpu_ticks: ft(k) + ft(u),
    })
}

/// Whole-machine counters from /proc/stat. Not wired to an emitter yet: the Linux build has no SysFrame sampler.
#[cfg(target_os = "linux")]
#[allow(dead_code)]
pub fn system_totals() -> Option<CpuTotals> {
    parse_proc_stat(&std::fs::read_to_string("/proc/stat").ok()?)
}

/// Cumulative I/O and CPU for one pid from /proc. None when the process cannot be read (no elevation is attempted).
#[cfg(target_os = "linux")]
#[allow(dead_code)]
pub fn linux_process_cum(pid: u32) -> Option<ProcCum> {
    let io = parse_proc_io(&std::fs::read_to_string(format!("/proc/{pid}/io")).ok()?)?;
    let ticks = parse_proc_pid_stat(&std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)?;
    Some(ProcCum { read_bytes: io.0, write_bytes: io.1, read_ops: io.2, write_ops: io.3, cpu_ticks: ticks })
}

#[cfg(test)]
mod tests {
    use super::*;

    const STAT: &str = "cpu  100 20 50 800 30 5 5 4 0 0\ncpu0 50 10 25 400 15 2 2 2 0 0\nintr 12345\n";

    fn snap(pid: u32, name: &str, rb: u64, wb: u64, ro: u64, wo: u64, ct: u64) -> ProcSnap {
        ProcSnap { pid, name: name.into(), cum: ProcCum { read_bytes: rb, write_bytes: wb, read_ops: ro, write_ops: wo, cpu_ticks: ct } }
    }

    #[test]
    fn proc_stat_aggregate_line_is_split_into_user_kernel_idle_steal() {
        let t = parse_proc_stat(STAT).expect("parses");
        assert_eq!(t.user, 120, "user + nice");
        assert_eq!(t.kernel, 60, "system + irq + softirq");
        assert_eq!(t.idle, 830, "idle + iowait");
        assert_eq!(t.steal, 4);
        assert_eq!(t.total(), 1014);
    }

    #[test]
    fn proc_stat_rejects_short_or_garbled_lines() {
        assert_eq!(parse_proc_stat("cpu  1 2\n"), None, "fewer than four fields");
        assert_eq!(parse_proc_stat("cpu  1 x 3 4\n"), None, "a non-number is not guessed");
        assert_eq!(parse_proc_stat("intr 1 2 3\n"), None, "no aggregate line");
        assert_eq!(parse_proc_stat("cpu  10 0 5 85\n").map(|t| t.steal), Some(0), "old kernels without steal read as 0");
    }

    #[test]
    fn windows_kernel_counter_includes_idle_and_is_split_out() {
        let t = from_windows_times(700, 1000, 200);
        assert_eq!(t.kernel, 300);
        assert_eq!(t.idle, 700);
        assert_eq!(t.user, 200);
        assert_eq!(t.total(), 1200, "kernel (300) + idle (700) + user (200)");
    }

    #[test]
    fn cpu_percent_from_two_reads() {
        let a = CpuTotals { user: 1000, kernel: 500, idle: 8500, steal: 0 };
        let b = CpuTotals { user: 1300, kernel: 600, idle: 9000, steal: 0 };
        // deltas: user 300, kernel 100, idle 500 -> total 900
        let p = cpu_pct(&a, &b).expect("pct");
        assert!((p.total - 400.0 / 900.0 * 100.0).abs() < 1e-9);
        assert!((p.kernel - 100.0 / 900.0 * 100.0).abs() < 1e-9);
        assert!((p.user - 300.0 / 900.0 * 100.0).abs() < 1e-9);
    }

    #[test]
    fn cpu_percent_is_null_on_backwards_counter_or_no_elapsed_time() {
        let a = CpuTotals { user: 100, kernel: 100, idle: 100, steal: 0 };
        assert_eq!(cpu_pct(&a, &a), None, "nothing elapsed is a gap, not 0 percent");
        let back = CpuTotals { user: 90, kernel: 200, idle: 200, steal: 0 };
        assert_eq!(cpu_pct(&a, &back), None, "a counter that went backwards is a gap");
    }

    #[test]
    fn proc_io_fixture_parses_storage_counts() {
        let io = "rchar: 9000\nwchar: 8000\nsyscr: 30\nsyscw: 20\nread_bytes: 4096\nwrite_bytes: 8192\ncancelled_write_bytes: 0\n";
        assert_eq!(parse_proc_io(io), Some((4096, 8192, 30, 20)));
        assert_eq!(parse_proc_io("rchar: 1\n"), None, "missing counters are not guessed");
    }

    #[test]
    fn proc_stat_fixture_handles_spaces_and_parens_in_the_name() {
        // comm is "(my (odd) app)": fields after the LAST ')' start at state. utime=700 stime=300.
        let s = "1234 (my (odd) app) S 1 1234 1234 0 -1 4194560 100 0 0 0 700 300 0 0 20 0 4 0 99 1000 50 18446744073709551615\n";
        assert_eq!(parse_proc_pid_stat(s), Some(1000));
        assert_eq!(parse_proc_pid_stat("1 (x) S 1"), None, "truncated stat line is a gap");
    }

    #[test]
    fn process_rate_is_bytes_per_second_and_cpu_share_of_the_machine() {
        let a = ProcCum { read_bytes: 1000, write_bytes: 0, read_ops: 1, write_ops: 0, cpu_ticks: 100 };
        let b = ProcCum { read_bytes: 3000, write_bytes: 500, read_ops: 5, write_ops: 2, cpu_ticks: 160 };
        let (rb, wb, ro, wo, cpu) = proc_rate(&a, &b, 2.0, Some(1200)).expect("rate");
        assert_eq!((rb, wb), (1000.0, 250.0));
        assert_eq!((ro, wo), (2.0, 1.0));
        assert!((cpu.unwrap() - 5.0).abs() < 1e-9, "60 of 1200 ticks is 5 percent");
        assert_eq!(proc_rate(&a, &b, 0.0, Some(1200)), None, "zero interval is a gap");
        assert_eq!(proc_rate(&b, &a, 1.0, Some(1200)), None, "counters that went backwards are a gap");
        assert_eq!(proc_rate(&a, &b, 2.0, None).unwrap().4, None, "unknown machine total gives no CPU share");
    }

    #[test]
    fn first_second_has_no_rates_and_later_seconds_do() {
        let mut st = State::default();
        let p1 = vec![snap(10, "a.exe", 0, 0, 0, 0, 0), snap(11, "b.exe", 100, 0, 1, 0, 10)];
        let s0 = CpuTotals { user: 0, kernel: 0, idle: 0, steal: 0 };
        let (cpu, rates, _) = st.step_at(Some(s0), &p1, 1.0);
        assert_eq!(cpu.total_pct, None, "first sample has no CPU percent");
        assert!(rates.is_empty(), "first sample has no process rates");

        let s1 = CpuTotals { user: 30, kernel: 10, idle: 60, steal: 0 };
        let p2 = vec![snap(10, "a.exe", 4096, 0, 1, 0, 50), snap(11, "b.exe", 100, 0, 1, 0, 10), snap(12, "new.exe", 9, 9, 9, 9, 9)];
        let (cpu, rates, total) = st.step_at(Some(s1), &p2, 1.0);
        assert!((cpu.total_pct.unwrap() - 40.0).abs() < 1e-9);
        assert_eq!(total, Some(100));
        assert_eq!(rates.len(), 2, "a process seen for the first time has no rate yet");
        assert_eq!(rates[0].pid, 10, "busiest by bytes first");
        assert_eq!(rates[0].r_bps, 4096.0);
        assert_eq!(rates[0].cpu_pct, Some(50.0));
        assert_eq!(rates[1].r_bps, 0.0, "a process that moved no bytes is a measured zero");
    }

    #[test]
    fn a_gap_in_system_reads_nulls_the_cpu_split_but_keeps_process_rates() {
        let mut st = State::default();
        let p = vec![snap(7, "x", 0, 0, 0, 0, 0)];
        let s0 = CpuTotals { user: 0, kernel: 0, idle: 0, steal: 0 };
        st.step_at(Some(s0), &p, 1.0);
        let (cpu, _, _) = st.step_at(None, &[snap(7, "x", 10, 0, 1, 0, 1)], 1.0);
        assert_eq!(cpu, SysCpu::default(), "no system read this second is null, not zero");
        let (cpu, rates, _) = st.step_at(Some(s0), &[snap(7, "x", 20, 0, 2, 0, 2)], 1.0);
        assert_eq!(cpu.total_pct, None, "the previous system read was missing, so this second has no delta");
        assert_eq!(rates.len(), 1);
    }

    #[test]
    fn top_list_orders_by_bytes_then_cpu_and_keeps_n() {
        let r = |pid: u32, bps: f64, cpu: Option<f64>| ProcRate { pid, name: format!("p{pid}"), r_bps: bps, w_bps: 0.0, r_ops: 0.0, w_ops: 0.0, cpu_pct: cpu, scope: PROC_SCOPE };
        let v = vec![r(1, 10.0, Some(1.0)), r(2, 30.0, None), r(3, 30.0, Some(4.0)), r(4, 0.0, Some(9.0))];
        let top = top_rates(v, 3);
        assert_eq!(top.iter().map(|x| x.pid).collect::<Vec<_>>(), vec![3, 2, 1]);
    }
}
