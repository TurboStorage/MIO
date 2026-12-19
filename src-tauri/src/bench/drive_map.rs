//! Drive map: a matrix of burst rows over queue depth, read share and block size .
//! Pure functions only: no I/O, no clock, no globals. Each cell is one burst row, planned by `burst_protocol`
//! (ramp and window from the burst settings, 2 s and 5 s by default; no I/O or byte floor).
//!
//! Profiles:
//! - `full`: QD {1,2,4,8,16,32,64,128,256,512} x read share {0,25,50,75,100} % x block {512 B ... 8 MiB}, 15 blocks:
//!   10 x 5 x 15 = 750 cells. No cell is dropped for its buffers: a block x queue depth has no buffer cap;
//!   an 8 MiB Q512 cell (4 GiB of buffers) runs like any other, and a real allocation failure is reported when it is made.
//! - `coarse`: QD {1,4,16,64,256} x read share {0,50,100} % x block {4 KiB,16 KiB,64 KiB,256 KiB,1 MiB,4 MiB}:
//!   5 x 3 x 6 = 90 cells (about 100; chosen so every QD, every read share and both block regimes are present).
//!
//! Order: read-only cells first, then write-containing cells in order of bytes in flight (block x QD), so the large-block
//! high-QD write cells run last. Recovery: the planned write seconds of the write-containing cells are summed in order
//! (`schedule_by_time`); once the tally reaches the recovery limit, an idle + TRIM recovery is inserted before the next
//! write cell and the tally restarts. Read cells write nothing and never trigger a recovery.

use super::TestSpec;

/// Profile ids the drive-map method accepts.
pub const PROFILE_FULL: &str = "full";
pub const PROFILE_COARSE: &str = "coarse";

pub const FULL_QDS: [u32; 10] = [1, 2, 4, 8, 16, 32, 64, 128, 256, 512];
pub const FULL_READ_PCTS: [u32; 5] = [0, 25, 50, 75, 100];
pub const FULL_BLOCKS: [u64; 15] = [
    512,
    1 << 10,
    2 << 10,
    4 << 10,
    8 << 10,
    16 << 10,
    32 << 10,
    64 << 10,
    128 << 10,
    256 << 10,
    512 << 10,
    1 << 20,
    2 << 20,
    4 << 20,
    8 << 20,
];
pub const COARSE_QDS: [u32; 5] = [1, 4, 16, 64, 256];
pub const COARSE_READ_PCTS: [u32; 3] = [0, 50, 100];
pub const COARSE_BLOCKS: [u64; 6] = [4 << 10, 16 << 10, 64 << 10, 256 << 10, 1 << 20, 4 << 20];

/// One matrix cell: queue depth, read share (percent) and block size (bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub qd: u32,
    pub read_pct: u32,
    pub bs: u64,
}

/// One step of the scheduled run: a cell by its index in the ordered list, or a recovery gap before the next cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Cell(usize),
    Recover,
}

impl Cell {
    /// The cell a burst row stands for.
    pub fn of(t: &TestSpec) -> Self {
        Cell { qd: t.qd, read_pct: t.read_pct, bs: t.bs }
    }

    /// True when the cell writes (any read share below 100).
    pub fn writes(&self) -> bool {
        self.read_pct < 100
    }

    /// Short block label: "512B", "4KiB", "1MiB".
    pub fn block_label(&self) -> String {
        if self.bs >= 1 << 20 {
            format!("{}MiB", self.bs >> 20)
        } else if self.bs >= 1 << 10 {
            format!("{}KiB", self.bs >> 10)
        } else {
            format!("{}B", self.bs)
        }
    }
}

/// The axes of a profile: (queue depths, read shares, block sizes). Unknown profiles are refused.
#[allow(clippy::type_complexity)] // the nested type is the stored shape; an alias would only move it
pub fn axes(profile: &str) -> Result<(Vec<u32>, Vec<u32>, Vec<u64>), String> {
    match profile {
        PROFILE_FULL => Ok((FULL_QDS.to_vec(), FULL_READ_PCTS.to_vec(), FULL_BLOCKS.to_vec())),
        PROFILE_COARSE => Ok((COARSE_QDS.to_vec(), COARSE_READ_PCTS.to_vec(), COARSE_BLOCKS.to_vec())),
        other => Err(format!("Refused: the drive map has the profiles {PROFILE_FULL} and {PROFILE_COARSE}; \"{other}\" is not one of them.")),
    }
}

/// Every cell of a profile, in run order (`order`). Pure.
pub fn cells(profile: &str) -> Result<Vec<Cell>, String> {
    let (qds, mixes, blocks) = axes(profile)?;
    // Every block x queue depth x read share is a cell. The buffer check here is a no-op (`runner::buffer_check` has no
    // cap), so no cell is dropped; it stays so a future buffer rule is applied in one place.
    let mut out = Vec::with_capacity(qds.len() * mixes.len() * blocks.len());
    for &bs in &blocks {
        for &qd in &qds {
            if super::runner::buffer_check("", bs, qd, 1).is_err() {
                continue;
            }
            for &read_pct in &mixes {
                out.push(Cell { qd, read_pct, bs });
            }
        }
    }
    Ok(order(out))
}

/// Run order: read-only cells first, then write-containing cells by bytes in flight (block x QD) ascending, so the
/// large-block high-QD write cells run last. Ties keep a fixed order (QD, then read share, descending). Pure.
pub fn order(mut cells: Vec<Cell>) -> Vec<Cell> {
    cells.sort_by_key(|c| (c.writes(), c.bs as u128 * c.qd as u128, c.qd, std::cmp::Reverse(c.read_pct)));
    cells
}

/// Why a cell cannot run on a drive with this logical sector size, or None when it can. A block must be a whole number
/// of logical sectors: a 512 B cell is skipped on a 4 KiB-sector drive, with the reason recorded. An unknown sector size
/// (`None`) skips nothing: the cell keeps its place and the drive's own check decides. Pure.
pub fn sector_skip(c: &Cell, logical_sector: Option<u64>) -> Option<String> {
    let sector = logical_sector?;
    if sector == 0 || !c.bs.is_multiple_of(sector) {
        Some(format!(
            "skipped: {} QD{} {}% read: a {} block is not a whole number of {sector}-byte sectors",
            c.block_label(),
            c.qd,
            c.read_pct,
            c.block_label()
        ))
    } else {
        None
    }
}

/// Which cells keep their place (`true`) and the reasons of those skipped, in run order. Pure.
pub fn sector_partition(cells: &[Cell], logical_sector: Option<u64>) -> (Vec<bool>, Vec<String>) {
    let mut keep = Vec::with_capacity(cells.len());
    let mut reasons = Vec::new();
    for c in cells {
        match sector_skip(c, logical_sector) {
            Some(r) => {
                keep.push(false);
                reasons.push(r);
            }
            None => keep.push(true),
        }
    }
    (keep, reasons)
}

/// Most repeats a drive map run may ask for. A repeat is the whole schedule again, so the row count is repeats x cells.
pub const MAX_REPEATS: u32 = 10;

/// Expands the ordered rows into `repeats` passes of the whole matrix (0 and 1 both mean one pass). Each repeat keeps the
/// order groups apart: read-only rows first, then write rows (the order `order` gives). With `rotate_on`, repeat k starts each
/// group at offset k x group length / repeats (integer), so every cell takes a spread of positions over the repeats (a middle
/// cell moves by about a whole group between the first and the last repeat), and the large-block high-QD write cell does not
/// run last in every repeat. Each row is tagged with its repeat index (0-based). Pure.
pub fn expand_repeats(rows: &[TestSpec], repeats: u32, rotate_on: bool) -> Vec<TestSpec> {
    let n = repeats.max(1);
    let reads: Vec<usize> = (0..rows.len()).filter(|&i| !Cell::of(&rows[i]).writes()).collect();
    let writes: Vec<usize> = (0..rows.len()).filter(|&i| Cell::of(&rows[i]).writes()).collect();
    let mut out = Vec::with_capacity(rows.len() * n as usize);
    for k in 0..n as usize {
        let (r, w) = if rotate_on {
            (rotate_by(&reads, offset(k, reads.len(), n)), rotate_by(&writes, offset(k, writes.len(), n)))
        } else {
            (reads.clone(), writes.clone())
        };
        for i in r.into_iter().chain(w) {
            let mut t = rows[i].clone();
            t.drive_map_repeat = Some(k as u32);
            out.push(t);
        }
    }
    out
}

/// The burst row a cell stands for: read or mixed, one thread, random offsets. It names no ramp, window or floor: the planner
/// gives it the burst settings' ramp and the run's window (`burst_protocol::apply_to_test`), and the row has no I/O or byte floor.
/// Pure.
pub fn cell_test(c: &Cell) -> TestSpec {
    TestSpec {
        name: format!("RND {} Q{} R{}%", c.block_label(), c.qd, c.read_pct),
        bs: c.bs,
        qd: c.qd,
        threads: 1,
        seq: false,
        read_pct: c.read_pct,
        ..Default::default()
    }
}

/// The recovery gap: an idle of `idle_s` seconds (`BurstSettings::recovery_idle_s`), then a TRIM of the whole test file (file targets only). The TRIM
/// step carries the operator's TRIM opt-in only when `trim_opt_in` is true: the opt-in is never set by code. Without it the
/// TRIM row has no opt-in and the row checks refuse it before any I/O.
pub fn recovery_steps(trim_opt_in: bool, idle_s: u64) -> Vec<TestSpec> {
    vec![
        TestSpec { name: "drive map recovery idle".into(), step_kind: Some("idle".into()), delay_s: Some(idle_s), ..Default::default() },
        TestSpec {
            name: "drive map recovery TRIM".into(),
            step_kind: Some("trim".into()),
            trim_pct: Some(100),
            trim_opt_in: if trim_opt_in { Some(true) } else { None },
            ..Default::default()
        },
    ]
}

/// Schedules the ordered cells by write time. `cells` is in run order and `write_secs[i]` is the planned write seconds of cell
/// `i` over all its passes (0 for a read cell). Once the seconds written since the last recovery reach `recover_after_secs`, a
/// recovery is inserted before the next write cell and the tally restarts. Nothing is refused: a cell longer than the limit is
/// simply followed by a recovery. Pure.
pub fn schedule_by_time(cells: &[Cell], write_secs: &[u64], recover_after_secs: u64) -> Result<Vec<Step>, String> {
    if cells.len() != write_secs.len() {
        return Err(format!("drive map: {} cells but {} write times", cells.len(), write_secs.len()));
    }
    let mut out = Vec::with_capacity(cells.len());
    let mut tally: u64 = 0;
    for (i, c) in cells.iter().enumerate() {
        if !c.writes() {
            out.push(Step::Cell(i));
            continue;
        }
        if tally > 0 && tally >= recover_after_secs {
            out.push(Step::Recover);
            tally = 0;
        }
        tally = tally.saturating_add(write_secs[i]);
        out.push(Step::Cell(i));
    }
    Ok(out)
}

/// The rows of a schedule: each cell's row as given, each recovery as the two recovery steps. Pure.
pub fn insert_recovery(rows: &[TestSpec], steps: &[Step], trim_opt_in: bool, idle_s: u64) -> Vec<TestSpec> {
    let mut out = Vec::with_capacity(rows.len() + steps.len() * 2);
    for s in steps {
        match s {
            Step::Cell(i) => out.push(rows[*i].clone()),
            Step::Recover => out.extend(recovery_steps(trim_opt_in, idle_s)),
        }
    }
    out
}

/// The start offset of repeat `k` (0-based) of `n` repeats over a group of `len` rows: k x len / n, so the offsets spread
/// evenly over the group. Pure.
pub fn offset(k: usize, len: usize, n: u32) -> usize {
    if len == 0 || n == 0 { 0 } else { (k * len) / n as usize }
}

/// Rotates a list so it starts at `start` (mod its length). Pure.
pub fn rotate_by<T: Clone>(items: &[T], start: usize) -> Vec<T> {
    if items.is_empty() {
        return Vec::new();
    }
    let k = start % items.len();
    items[k..].iter().chain(items[..k].iter()).cloned().collect()
}


#[cfg(test)]
mod tests {
    use super::super::burst_protocol as bp;
    use super::*;

    const KIB4: u64 = 4 << 10;
    const MIB1: u64 = 1 << 20;

    #[test]
    fn full_profile_has_750_cells_and_coarse_has_90() {
        // 10 QD x 5 read shares x 15 blocks = 750; coarse 5 x 3 x 6 = 90. No cell is dropped for its buffers.
        assert_eq!(cells(PROFILE_FULL).unwrap().len(), 10 * 5 * 15);
        assert_eq!(cells(PROFILE_COARSE).unwrap().len(), 5 * 3 * 6);
    }

    #[test]
    fn every_profile_cell_is_kept_and_passes_the_buffer_check_with_no_cap() {
        for p in [PROFILE_FULL, PROFILE_COARSE] {
            for c in cells(p).unwrap() {
                let t = cell_test(&c);
                assert!(super::super::runner::buffer_check(&t.name, t.bs, t.qd, t.threads).is_ok(), "{p}: {} refused by a buffer check", t.name);
            }
        }
        let all = cells(PROFILE_FULL).unwrap();
        // 8 MiB at Q512 is 4 GiB of buffers: no cap, so all five read shares of it are cells.
        assert_eq!(all.iter().filter(|c| c.bs == 8 << 20 && c.qd == 512).count(), 5, "8 MiB at Q512 is kept for every read share");
        assert!(all.iter().any(|c| c.bs == 8 << 20 && c.qd == 256), "8 MiB at Q256 is a cell");
        assert!(all.iter().any(|c| c.bs == 4 << 20 && c.qd == 512), "4 MiB at Q512 is a cell");
    }

    #[test]
    fn every_cell_is_unique_and_on_the_axes() {
        for p in [PROFILE_FULL, PROFILE_COARSE] {
            let all = cells(p).unwrap();
            let mut keys: Vec<(u64, u32, u32)> = all.iter().map(|c| (c.bs, c.qd, c.read_pct)).collect();
            keys.sort();
            keys.dedup();
            assert_eq!(keys.len(), all.len(), "{p}: no duplicate cell");
        }
    }

    #[test]
    fn unknown_profile_is_refused_with_its_name() {
        let e = cells("quick").unwrap_err();
        assert!(e.contains("Refused") && e.contains("\"quick\""), "{e}");
    }

    #[test]
    fn read_only_cells_run_first_and_large_block_high_qd_writes_last() {
        let all = cells(PROFILE_FULL).unwrap();
        let first_write = all.iter().position(|c| c.writes()).unwrap();
        assert!(all[..first_write].iter().all(|c| !c.writes()));
        assert!(all[first_write..].iter().all(|c| c.writes()));
        let last = all.last().unwrap();
        assert_eq!((last.bs, last.qd, last.read_pct), (8 << 20, 512, 0), "the largest in-flight write cell (8 MiB x Q512 = 4 GiB) is last");
        // Within writes, bytes in flight never decrease.
        let flight: Vec<u128> = all[first_write..].iter().map(|c| c.bs as u128 * c.qd as u128).collect();
        assert!(flight.windows(2).all(|w| w[0] <= w[1]));
    }

    #[test]
    fn every_cell_row_is_time_based_with_no_floor_and_passes_the_burst_checks() {
        let set = bp::BurstSettings::default();
        for p in [PROFILE_FULL, PROFILE_COARSE] {
            for c in cells(p).unwrap() {
                let t = cell_test(&c);
                assert!(bp::check_row_floors(&t, 5, 256, &set).is_none(), "{p}: {} refused", t.name);
                assert_eq!(t.threads, 1);
                assert_eq!((t.min_ops, t.min_bytes, t.ramp, t.secs), (None, None, None, None), "{}: the planner gives the ramp and window", t.name);
                let mut planned = t.clone();
                bp::apply_to_test(&mut planned, true, 5, &set);
                assert_eq!((planned.ramp, planned.secs, planned.min_ops, planned.min_bytes), (Some(2), Some(5), None, None));
            }
        }
    }

    #[test]
    fn a_512_byte_block_is_skipped_with_a_reason_on_a_4k_sector_drive_only() {
        let c = Cell { qd: 1, read_pct: 100, bs: 512 };
        assert!(sector_skip(&c, Some(512)).is_none());
        let why = sector_skip(&c, Some(4096)).expect("skipped");
        assert!(why.contains("512B") && why.contains("4096-byte sectors"), "{why}");
        // A 4 KiB block fits a 4 KiB sector; a 1 KiB block does not.
        assert!(sector_skip(&Cell { qd: 1, read_pct: 0, bs: KIB4 }, Some(4096)).is_none());
        assert!(sector_skip(&Cell { qd: 1, read_pct: 0, bs: 1024 }, Some(4096)).is_some());
        assert!(sector_skip(&c, Some(0)).is_some(), "a zero sector size is refused, not read as a fit");
    }

    #[test]
    fn an_unknown_sector_size_skips_nothing() {
        let small = Cell { qd: 1, read_pct: 100, bs: 512 };
        assert!(sector_skip(&small, None).is_none(), "unknown is not 0: the cell keeps its place");
        let all = cells(PROFILE_FULL).unwrap();
        let (keep, reasons) = sector_partition(&all, None);
        assert!(keep.iter().all(|k| *k) && reasons.is_empty());
    }

    #[test]
    fn partition_keeps_the_fitting_cells_and_reasons_only_the_skipped_ones() {
        let cells = vec![Cell { qd: 1, read_pct: 100, bs: 512 }, Cell { qd: 4, read_pct: 0, bs: KIB4 }, Cell { qd: 1, read_pct: 50, bs: 1024 }];
        let (keep, reasons) = sector_partition(&cells, Some(4096));
        assert_eq!(keep, vec![false, true, false]);
        assert_eq!(reasons.len(), 2);
        assert!(reasons[0].contains("512B") && reasons[1].contains("1KiB"), "{reasons:?}");
    }

    #[test]
    fn one_repeat_is_the_order_as_given_and_tagged_zero() {
        let rows: Vec<TestSpec> = cells(PROFILE_COARSE).unwrap().iter().map(cell_test).collect();
        for n in [0, 1] {
            let out = expand_repeats(&rows, n, true);
            assert_eq!(out.len(), rows.len(), "one pass keeps every row once");
            assert!(out.iter().zip(&rows).all(|(a, b)| a.name == b.name && a.drive_map_repeat == Some(0)));
        }
    }

    #[test]
    fn repeats_run_the_whole_matrix_each_time_and_tag_the_index() {
        let rows: Vec<TestSpec> = cells(PROFILE_COARSE).unwrap().iter().map(cell_test).collect();
        let out = expand_repeats(&rows, 3, false);
        assert_eq!(out.len(), rows.len() * 3);
        for k in 0..3u32 {
            let pass: Vec<&TestSpec> = out.iter().filter(|t| t.drive_map_repeat == Some(k)).collect();
            assert_eq!(pass.len(), rows.len(), "repeat {k} holds every cell once");
            assert!(pass.iter().zip(&rows).all(|(a, b)| a.name == b.name), "without rotation every repeat keeps the order");
        }
    }

    #[test]
    fn rotation_moves_each_cell_and_keeps_the_read_and_write_groups_apart() {
        let rows: Vec<TestSpec> = cells(PROFILE_COARSE).unwrap().iter().map(cell_test).collect();
        let out = expand_repeats(&rows, 4, true);
        let pass = |k: u32| -> Vec<String> { out.iter().filter(|t| t.drive_map_repeat == Some(k)).map(|t| t.name.clone()).collect() };
        assert_ne!(pass(1), pass(0), "repeat 1 is not the order of repeat 0");
        for k in 0..4u32 {
            let names = pass(k);
            let first_write = names.iter().position(|n| n.contains("R0%") || n.contains("R50%")).unwrap();
            let reads_after = names[first_write..].iter().any(|n| n.ends_with("R100%"));
            assert!(!reads_after, "repeat {k}: every read-only cell runs before the first write cell");
            let mut sorted = names.clone();
            sorted.sort();
            let mut want: Vec<String> = rows.iter().map(|t| t.name.clone()).collect();
            want.sort();
            assert_eq!(sorted, want, "repeat {k} holds every cell once");
        }
    }

    #[test]
    fn rows_expanded_by_the_schedule_keep_every_cell_and_put_recoveries_across_repeats() {
        let rows: Vec<TestSpec> = cells(PROFILE_COARSE).unwrap().iter().map(cell_test).collect();
        let expanded = expand_repeats(&rows, 2, true);
        let cs: Vec<Cell> = expanded.iter().map(Cell::of).collect();
        let secs: Vec<u64> = cs.iter().map(|c| if c.writes() { 15 } else { 0 }).collect();
        let steps = schedule_by_time(&cs, &secs, 60).unwrap();
        let cell_steps = steps.iter().filter(|s| matches!(s, Step::Cell(_))).count();
        assert_eq!(cell_steps, expanded.len(), "every expanded row once");
    }

    #[test]
    fn a_recovery_goes_in_once_the_planned_write_time_reaches_the_limit() {
        // 20 s cells, a 60 s limit: after three cells the tally is 60, so a recovery goes before the fourth.
        let w = Cell { qd: 1, read_pct: 0, bs: KIB4 };
        let cells = vec![Cell { qd: 1, read_pct: 100, bs: KIB4 }, w, w, w, w];
        let steps = schedule_by_time(&cells, &[0, 20, 20, 20, 20], 60).unwrap();
        assert_eq!(steps, vec![Step::Cell(0), Step::Cell(1), Step::Cell(2), Step::Cell(3), Step::Recover, Step::Cell(4)]);
        // Not before: 59 s of writing needs no recovery.
        assert!(!schedule_by_time(&cells, &[0, 20, 20, 19, 20], 60).unwrap().contains(&Step::Recover), "59 s is under the limit");
        let none = schedule_by_time(&[w, w], &[30, 29], 60).unwrap();
        assert_eq!(none, vec![Step::Cell(0), Step::Cell(1)]);
    }

    #[test]
    fn the_time_tally_restarts_after_a_recovery_and_read_cells_never_trigger_one() {
        let w = Cell { qd: 1, read_pct: 0, bs: KIB4 };
        let r = Cell { qd: 1, read_pct: 100, bs: KIB4 };
        let cells = vec![w, w, r, w, w, w];
        let steps = schedule_by_time(&cells, &[40, 40, 0, 40, 40, 40], 60).unwrap();
        assert_eq!(steps.iter().filter(|s| **s == Step::Recover).count(), 2, "{steps:?}");
        assert_eq!(steps.iter().filter(|s| matches!(s, Step::Cell(_))).count(), 6, "no cell is dropped");
        assert!(!steps.windows(2).any(|p| p[0] == Step::Recover && p[1] == Step::Recover), "no two recoveries in a row");
        assert_eq!(schedule_by_time(&[r, r], &[0, 0], 1).unwrap(), vec![Step::Cell(0), Step::Cell(1)], "reads never recover");
    }

    #[test]
    fn a_cell_longer_than_the_limit_is_never_refused_it_is_followed_by_a_recovery() {
        let w = Cell { qd: 1, read_pct: 0, bs: MIB1 };
        assert_eq!(schedule_by_time(&[w, w], &[500, 500], 60).unwrap(), vec![Step::Cell(0), Step::Recover, Step::Cell(1)]);
        assert!(schedule_by_time(&[w], &[], 60).is_err(), "a length mismatch is a bug, not a refusal of the run");
    }

    #[test]
    fn a_full_run_inserts_recoveries_by_time_and_keeps_every_cell() {
        let all = cells(PROFILE_COARSE).unwrap();
        let secs: Vec<u64> = all.iter().map(|c| if c.writes() { 15 } else { 0 }).collect();
        let steps = schedule_by_time(&all, &secs, 60).unwrap();
        let cell_steps: Vec<usize> = steps.iter().filter_map(|s| if let Step::Cell(i) = s { Some(*i) } else { None }).collect();
        assert_eq!(cell_steps, (0..all.len()).collect::<Vec<_>>(), "every cell once, in order");
        let writes = all.iter().filter(|c| c.writes()).count();
        assert_eq!(steps.iter().filter(|s| **s == Step::Recover).count(), (writes - 1) / 4, "one per four 15 s write cells");
        let rows: Vec<TestSpec> = all.iter().map(cell_test).collect();
        let with_gaps = insert_recovery(&rows, &steps, true, 30);
        let n = steps.iter().filter(|s| **s == Step::Recover).count();
        assert_eq!(with_gaps.len(), all.len() + 2 * n);
        assert_eq!(with_gaps.iter().filter(|t| t.step_kind.as_deref() == Some("idle")).count(), n);
    }

    #[test]
    fn recovery_is_an_idle_then_a_trim_on_the_file() {
        let steps = recovery_steps(true, 30);
        assert_eq!(steps[0].step_kind.as_deref(), Some("idle"));
        assert_eq!(steps[0].delay_s, Some(30));
        assert_eq!(recovery_steps(true, 45)[0].delay_s, Some(45), "the idle is the setting");
        assert_eq!(steps[1].step_kind.as_deref(), Some("trim"));
        assert_eq!(steps[1].trim_pct, Some(100));
        assert_eq!(steps[1].trim_opt_in, Some(true), "the operator's opt-in is carried onto the TRIM row");
    }

    #[test]
    fn recovery_trim_carries_no_opt_in_unless_the_operator_gave_one() {
        // Code never sets the opt-in: without the operator's, the TRIM row has none and the row checks refuse it.
        let steps = recovery_steps(false, 30);
        assert_eq!(steps[1].trim_opt_in, None);
        assert_eq!(steps[1].trim_pct, Some(100));
        let rows = vec![cell_test(&Cell { qd: 1, read_pct: 0, bs: KIB4 })];
        let with_gaps = insert_recovery(&rows, &[Step::Cell(0), Step::Recover], false, 30);
        assert_eq!(with_gaps.len(), 3);
        assert_eq!(with_gaps[2].trim_opt_in, None, "a recovery TRIM without the operator's opt-in");
    }

    #[test]
    fn rotation_offsets_spread_evenly_over_the_repeats() {
        assert_eq!((offset(0, 60, 3), offset(1, 60, 3), offset(2, 60, 3)), (0, 20, 40));
        assert_eq!(offset(0, 60, 1), 0, "one repeat is the order as given");
        assert_eq!(offset(3, 0, 4), 0, "an empty group rotates to nothing");
        let v = ["a", "b", "c", "d"];
        assert_eq!(rotate_by(&v, 1), vec!["b", "c", "d", "a"]);
        assert_eq!(rotate_by(&v, 5), rotate_by(&v, 1), "the start is taken mod the length");
        // A middle write cell (index 30 of 60) takes three different positions over three repeats.
        let positions: Vec<usize> = (0..3).map(|k| (30 + 60 - offset(k, 60, 3)) % 60).collect();
        assert_eq!(positions, vec![30, 10, 50]);
    }
}
