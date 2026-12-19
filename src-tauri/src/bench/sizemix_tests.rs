//! Block-size mix, burst and delay (feature parity item 9, the blocking QD1 slice): the share draw, the refusals, and one
//! Linux run on a tmpfs test file. Fixture-only apart from that tmpfs file; no Windows run is added here, so no Windows
//! drive is touched by these tests.

use super::*;
use super::runner::size_mix_refusal;
use super::spec::SizeLine;
use super::worker::pick_size;

fn mix_row(lines: &[(u64, u32)]) -> TestSpec {
    let max = lines.iter().map(|l| l.0).max().unwrap_or(4096);
    TestSpec {
        name: "mix".into(),
        bs: max,
        qd: 1,
        threads: 1,
        read_pct: 0,
        size_mix: Some(lines.iter().map(|&(bs, pct)| SizeLine { bs, pct }).collect()),
        ..Default::default()
    }
}

#[test]
fn size_lines_are_drawn_by_their_share() {
    let lines = [(4096u64, 70u32), (65536, 30)];
    let mut x = Xor(0x2545_F491_4F6C_DD1D);
    let n = 200_000usize;
    let big = (0..n).filter(|_| pick_size(&mut x, &lines) == 1).count();
    let share = big as f64 / n as f64;
    assert!((share - 0.30).abs() < 0.005, "the 64 KiB line got {share}, expected 30%");
}

#[test]
fn a_size_mix_is_refused_before_any_io_when_it_cannot_run() {
    let t = Tuning::default();
    assert!(size_mix_refusal(&mix_row(&[(4096, 50), (16384, 50)]), true).is_none(), "a valid mix runs on QD1");
    let shares = size_mix_refusal(&mix_row(&[(4096, 40), (16384, 50)]), true).expect("shares must add up");
    assert!(shares.contains("add up to 90%"), "{shares}");
    let small_bs = TestSpec { bs: 4096, ..mix_row(&[(4096, 50), (16384, 50)]) };
    assert!(size_mix_refusal(&small_bs, true).expect("the row's bs must be the largest").contains("largest size"));
    let mbps = TestSpec { rate_mbps: Some(10.0), ..mix_row(&[(4096, 50), (16384, 50)]) };
    assert!(size_mix_refusal(&mbps, true).expect("no MB/s cap").contains("MB/s"));
    // fio bssplit: a mix runs on the queued loops too (QD>1, or QD1 with the blocking switch off).
    let qd4 = TestSpec { qd: 4, ..mix_row(&[(4096, 50), (16384, 50)]) };
    assert!(size_mix_refusal(&qd4, true).is_none(), "a mix runs at QD4");
    assert!(size_mix_refusal(&mix_row(&[(4096, 50), (16384, 50)]), false).is_none(), "a mix runs with the blocking switch off");
    // A queued completion names its line by its length, so a size may appear once there; QD1 blocking keeps its lines.
    let dup = mix_row(&[(4096, 30), (4096, 20), (16384, 50)]);
    assert!(size_mix_refusal(&TestSpec { qd: 8, ..dup.clone() }, true).expect("repeated size at QD8").contains("once"));
    assert!(size_mix_refusal(&dup, true).is_none(), "the blocking path counts lines by index");
    let odd = TestSpec { bs: 5000, ..mix_row(&[(5000, 100)]) };
    assert!(size_mix_refusal(&odd, true).expect("512-byte multiples").contains("512-byte"));
    // Table 13-1 sizes below 4 KiB are whole sectors: 0.5, 1.5, 2.5, 3.5 KiB pass; 1 KiB, 2 KiB and 3 KiB are multiples of 512 too.
    let t13 = [(512u64, 4u32), (1024, 1), (1536, 1), (2048, 1), (2560, 1), (3072, 1), (3584, 1), (4096, 67), (8192, 10), (16384, 7), (32768, 3), (65536, 3)];
    assert!(size_mix_refusal(&mix_row(&t13), true).is_none(), "the twelve Table 13-1 sizes run as one mix");
    let seventeen: Vec<(u64, u32)> = (1..=17u64).map(|i| (i * 512, if i == 1 { 100 - 16 } else { 1 })).collect();
    assert!(size_mix_refusal(&mix_row(&seventeen), true).expect("17 lines").contains("16 lines"));
    // The full check (check_knobs) carries the same refusal.
    assert!(super::runner::check_knobs(&mix_row(&[(4096, 40), (16384, 50)]), &t, true).is_err());
}

#[test]
fn burst_and_delay_need_each_other_and_the_blocking_path() {
    let burst_only = TestSpec { burst: Some(8), ..mix_row(&[(4096, 100)]) };
    assert!(size_mix_refusal(&burst_only, true).expect("a delay is needed").contains("delay"));
    let delay_only = TestSpec { burst_delay_us: Some(200), ..mix_row(&[(4096, 100)]) };
    assert!(size_mix_refusal(&delay_only, true).expect("a burst length is needed").contains("burst length"));
    let both = TestSpec { burst: Some(8), burst_delay_us: Some(200), ..mix_row(&[(4096, 100)]) };
    assert!(size_mix_refusal(&both, true).is_none());
    assert!(size_mix_refusal(&both, false).expect("blocking path only").contains("QD1"));
}

/// A burst on a paced row (rate cap or think time) would hold the burst wait inside intended-time latency: refused.
#[test]
fn burst_is_refused_on_paced_rows() {
    // No size mix here: a mix with a MB/s cap has its own refusal, and this test is about the burst alone.
    let base = TestSpec { name: "burst".into(), bs: 4096, qd: 1, threads: 1, burst: Some(10), burst_delay_us: Some(5000), ..Default::default() };
    assert!(size_mix_refusal(&TestSpec { rate_iops: Some(1000), ..base.clone() }, true).expect("rate IOPS").contains("paced"));
    assert!(size_mix_refusal(&TestSpec { rate_mbps: Some(100.0), ..base.clone() }, true).expect("rate MB/s").contains("paced"));
    assert!(size_mix_refusal(&TestSpec { think_us: Some(5), ..base.clone() }, true).expect("think time").contains("paced"));
    assert!(size_mix_refusal(&base, true).is_none(), "an unpaced burst row is allowed");
}

#[cfg(unix)]
#[test]
fn a_blocking_row_with_a_size_mix_sends_both_sizes_on_a_test_file() {
    let dir = std::path::PathBuf::from("/dev/shm").join(format!("mapio-sizemix-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("mix.bin");
    let stop = Arc::new(AtomicBool::new(false));
    let traffic = Arc::new(std::sync::Mutex::new(Traffic::default()));
    let size = 8u64 << 20;
    let base = Opts { flush_timeout_s: None, unbuffered: false, write_through: false, pattern: "random".into(), ident: None, physical: None, raw_edge: 0, volumes_checked: false, existing: false, affinity: Affinity::None, affinity_start: 0, affinity_list: vec![], topology: None, per_entry_stamp: false, sync_q1: true, tuning: Tuning::default(), buffers: super::buffers::BufPlan::default(), error_log: None, trace_dir: None, series_dir: Err(String::new()) };
    let id = prepare(&file, size, &base, 11, &stop, &traffic, &|_| {}).unwrap();
    let o = Opts { flush_timeout_s: None, ident: Some(id), ..base };
    let spec = TestSpec { secs: Some(1), burst: Some(16), burst_delay_us: Some(50), ..mix_row(&[(4096, 50), (16384, 50)]) };
    let r = run_test(&file, size, 1, &spec, &o, 1, &stop, &traffic, None, |_, _, _| {}).unwrap_or_else(|e| panic!("a size-mix row must run: {e}"));
    let lines = r.size_mix.clone().expect("the row records its size mix");
    assert_eq!(lines.len(), 2);
    assert!(lines[0].ops > 0 && lines[1].ops > 0, "both sizes were sent: {lines:?}");
    let total = lines[0].ops + lines[1].ops;
    let share_small = lines[0].ops as f64 / total as f64;
    assert!((share_small - 0.5).abs() < 0.05, "the 4 KiB share {share_small} is near 50%");
    assert_eq!(std::fs::metadata(&file).unwrap().len(), size);
    let _ = std::fs::remove_dir_all(&dir);
}

/// fio bssplit at queue depth: the queued loop sends each line's size, counts bytes by the request's own length, and
/// reports each line's operations near its share.
#[cfg(unix)]
#[test]
fn a_queued_row_with_a_size_mix_sends_every_size_at_qd8() {
    let dir = std::path::PathBuf::from("/dev/shm").join(format!("mapio-sizemix-qd-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("mixqd.bin");
    let stop = Arc::new(AtomicBool::new(false));
    let traffic = Arc::new(std::sync::Mutex::new(Traffic::default()));
    let size = 16u64 << 20;
    let base = Opts { flush_timeout_s: None, unbuffered: false, write_through: false, pattern: "random".into(), ident: None, physical: None, raw_edge: 0, volumes_checked: false, existing: false, affinity: Affinity::None, affinity_start: 0, affinity_list: vec![], topology: None, per_entry_stamp: false, sync_q1: false, tuning: Tuning::default(), buffers: super::buffers::BufPlan::default(), error_log: None, trace_dir: None, series_dir: Err(String::new()) };
    let id = prepare(&file, size, &base, 12, &stop, &traffic, &|_| {}).unwrap();
    let o = Opts { flush_timeout_s: None, ident: Some(id), ..base };
    let spec = TestSpec { secs: Some(1), qd: 8, ..mix_row(&[(4096, 70), (16384, 20), (65536, 10)]) };
    let r = run_test(&file, size, 1, &spec, &o, 1, &stop, &traffic, None, |_, _, _| {}).unwrap_or_else(|e| panic!("a QD8 size-mix row must run: {e}"));
    let lines = r.size_mix.clone().expect("the row records its size mix");
    assert_eq!(lines.len(), 3);
    let total: u64 = lines.iter().map(|l| l.ops).sum();
    assert!(total > 1000, "enough requests to judge the shares: {total}");
    for (l, want) in lines.iter().zip([0.70, 0.20, 0.10]) {
        let got = l.ops as f64 / total as f64;
        assert!((got - want).abs() < 0.04, "the {} byte line got {got}, expected {want}: {lines:?}", l.bs);
    }
    // Bytes follow the sizes actually sent: the mean request is near 0.7*4K + 0.2*16K + 0.1*64K = 12,697 bytes, far
    // from the row's 64 KiB label.
    let bytes: u64 = lines.iter().map(|l| l.ops * l.bs).sum();
    let mean = bytes as f64 / total as f64;
    assert!((mean - 12697.6).abs() < 1500.0, "mean request {mean} bytes");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The queued-loop helpers: the drawn length is a line's size, and a completion is counted on the line of its length.
#[test]
fn queued_mix_helpers_draw_a_line_size_and_count_by_length() {
    use super::worker::{count_mix_line, set_mix_len, Xor};
    let lines = [(4096u64, 50u32), (16384, 50)];
    let mut buf = vec![0u8; 16384];
    let mut s = super::sys::Slot::new(buf.as_mut_ptr(), 16384);
    let mut x = Xor(7);
    let mut seen = [0u32; 2];
    for _ in 0..1000 {
        set_mix_len(&mut s, &mut x, Some(&lines));
        let i = lines.iter().position(|l| l.0 == s.len as u64).expect("the length is a line's size");
        seen[i] += 1;
    }
    assert!(seen[0] > 400 && seen[1] > 400, "both lines drawn: {seen:?}");
    set_mix_len(&mut s, &mut x, None);
    assert!(s.len == 4096 || s.len == 16384, "no mix leaves the length alone");
    let mut acc = super::worker::WorkerAcc::new();
    acc.size_ops.resize(2, 0);
    count_mix_line(&mut acc, Some(&lines), 16384);
    count_mix_line(&mut acc, Some(&lines), 16384);
    count_mix_line(&mut acc, Some(&lines), 8192);
    count_mix_line(&mut acc, None, 4096);
    assert_eq!(acc.size_ops, vec![0, 2]);
}

#[test]
fn a_size_mix_on_a_sequential_row_is_refused() {
    let seq = TestSpec { seq: true, ..mix_row(&[(4096, 50), (16384, 50)]) };
    let why = size_mix_refusal(&seq, true).expect("a sequential row with a size mix is refused");
    assert!(why.contains("sequential"), "{why}");
}

/// File targets read the volume's logical sector at the start. Unbuffered I/O (Windows NO_BUFFERING, Linux O_DIRECT) must
/// be sector-aligned, so a 4096-byte-sector volume refuses a 512 B line before any I/O instead of failing request by request.
#[test]
fn an_unbuffered_file_run_refuses_size_lines_below_the_volume_sector() {
    use super::runner::unbuffered_file_sector_refusal;
    let t13 = [(512u64, 4u32), (1024, 1), (1536, 1), (2048, 1), (2560, 1), (3072, 1), (3584, 1), (4096, 67), (8192, 10), (16384, 7), (32768, 3), (65536, 3)];
    let rows = [mix_row(&t13)];
    assert!(unbuffered_file_sector_refusal(&rows, Some(512), true).is_none(), "a 512-byte-sector volume takes every line");
    let why = unbuffered_file_sector_refusal(&rows, Some(4096), true).expect("a 4096-byte-sector volume refuses the sub-4K lines");
    assert!(why.contains("512") && why.contains("4096"), "{why}");
    assert!(unbuffered_file_sector_refusal(&rows, Some(4096), false).is_none(), "buffered I/O has no sector rule");
    assert!(unbuffered_file_sector_refusal(&rows, None, true).is_none(), "an unread sector size refuses nothing (it is recorded as unknown)");
    let whole = [mix_row(&[(4096, 50), (16384, 50)])];
    assert!(unbuffered_file_sector_refusal(&whole, Some(4096), true).is_none(), "4 KiB and larger lines fit a 4096 sector");
    let odd = [TestSpec { bs: 3584, ..mix_row(&[(3584, 100)]) }];
    assert!(unbuffered_file_sector_refusal(&odd, Some(4096), true).is_some(), "a plain 3584-byte row is refused too");
}

/// The JESD219 enterprise table end to end on a small buffered test file in the system temp folder: all twelve sizes
/// (seven below 4 KiB) are sent at queue depth 8, the three address zones are drawn, and each line's share is near its
/// table value. No drive-level I/O: one 16 MiB file, deleted at the end.
#[test]
fn the_jesd219_twelve_size_table_runs_at_qd8_with_three_zones() {
    let dir = std::env::temp_dir().join(format!("mapio-jesd219-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("jesd.bin");
    let stop = Arc::new(AtomicBool::new(false));
    let traffic = Arc::new(std::sync::Mutex::new(Traffic::default()));
    let size = 16u64 << 20;
    let base = Opts { flush_timeout_s: None, unbuffered: false, write_through: false, pattern: "random".into(), ident: None, physical: None, raw_edge: 0, volumes_checked: false, existing: false, affinity: Affinity::None, affinity_start: 0, affinity_list: vec![], topology: None, per_entry_stamp: false, sync_q1: false, tuning: Tuning::default(), buffers: super::buffers::BufPlan::default(), error_log: None, trace_dir: None, series_dir: Err(String::new()) };
    let id = prepare(&file, size, &base, 13, &stop, &traffic, &|_| {}).unwrap();
    let o = Opts { flush_timeout_s: None, ident: Some(id), ..base };
    let table = [(512u64, 4u32), (1024, 1), (1536, 1), (2048, 1), (2560, 1), (3072, 1), (3584, 1), (4096, 67), (8192, 10), (16384, 7), (32768, 3), (65536, 3)];
    let spec = TestSpec { secs: Some(2), qd: 8, read_pct: 40, align: Some(4096), dist: Some("zoned:50/5:30/15:20/80".into()), ..mix_row(&table) };
    assert!(super::runner::check_knobs(&spec, &Tuning::default(), false).is_ok(), "the whole row passes the knob checks");
    let r = run_test(&file, size, 1, &spec, &o, 1, &stop, &traffic, None, |_, _, _| {}).unwrap_or_else(|e| panic!("the JESD219 row must run: {e}"));
    let lines = r.size_mix.clone().expect("the row records its size mix");
    assert_eq!(lines.len(), 12);
    let total: u64 = lines.iter().map(|l| l.ops).sum();
    assert!(total > 3000, "enough requests to judge the shares: {total}");
    for (l, (bs, pct)) in lines.iter().zip(table) {
        assert_eq!(l.bs, bs);
        let got = l.ops as f64 / total as f64 * 100.0;
        assert!(l.ops > 0, "the {bs} byte line was never sent: {lines:?}");
        assert!((got - f64::from(pct)).abs() < 2.0 + f64::from(pct) * 0.2, "the {bs} byte line got {got:.2}%, table says {pct}%");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
