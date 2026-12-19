//! Fullness filler for the fullness sweep: brings a volume to a stated used percentage with ballast files, and removes
//! them afterwards.
//!
//! Safety rules, all enforced here and tested with fixture space readings (no test reads a real volume's free space):
//! - Files only, and only inside the run's own test folder, named `mapio-fill-NNNN.bin` (each at most 1 GiB, so FAT32
//!   and exFAT limits are never hit). Nothing outside that folder is opened.
//! - One space source (`(total, total free)` from the volume, the same reading the drive profile uses) for the plan and for
//!   the achieved level.
//! - A level that would leave less than the free-space margin is refused, never shrunk to fit; a level that needs more
//!   bytes than the budget has left is refused. Both refusals are computed for every planned level before any byte is
//!   written (`plan_levels`).
//! - A level at or below the current usage writes nothing and reports the level actually present, not the one asked for.
//! - Write errors are errors: no row may report a level that was not reached.
//! - The ballast is removed when the filler drops, and `remove_ballast` removes leftovers by name from a folder (the test
//!   folder's cleanup calls it, so a stopped or failed run leaves none).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// One ballast file's largest size.
pub const MAX_FILE_BYTES: u64 = 1 << 30;
/// The least free space a fill may leave, whatever the volume's size (the margin is the larger of this and 2% of the volume).
pub const MIN_FREE_MARGIN: u64 = 1 << 30;
/// The highest level a fill can name: a percent. How full a volume may really get is the free-space margin's call
/// (`free_margin`), not a fixed percent.
pub const MAX_LEVEL_PCT: u32 = 100;
/// Ballast file name prefix and suffix.
pub const PREFIX: &str = "mapio-fill-";
const SUFFIX: &str = ".bin";
const CHUNK: usize = 1 << 20;
/// Writes are whole multiples of this, so the volume's allocation unit is never split.
const UNIT: u64 = 4096;

/// The free space a fill must leave on a volume of `capacity` bytes.
pub fn free_margin(capacity: u64) -> u64 {
    MIN_FREE_MARGIN.max(capacity / 50)
}

/// What one level needs, from one space reading.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LevelPlan {
    pub level_pct: u32,
    /// Bytes in use when the plan was made.
    pub used_before: u64,
    /// Bytes in use the level asks for (`capacity * level / 100`).
    pub target_used: u64,
    /// Ballast to write, a whole number of 4096-byte units. Zero when the volume is already at or above the level.
    pub write_bytes: u64,
}

/// The plan for one level. `budget_left` is the ballast bytes this sweep may still write. Refuses (never clamps) a level above
/// the maximum, one that leaves less than `margin` free, and one that needs more than `budget_left`.
pub fn plan_level(capacity: u64, used: u64, level_pct: u32, margin: u64, budget_left: u64) -> Result<LevelPlan, String> {
    if level_pct > MAX_LEVEL_PCT {
        return Err(format!("Refused: fullness level {level_pct}% is above the {MAX_LEVEL_PCT}% maximum."));
    }
    if capacity == 0 || used > capacity {
        return Err("Refused: the volume's space reading is not usable (zero capacity, or more used than the capacity).".into());
    }
    let target_used = (u128::from(capacity) * u128::from(level_pct) / 100) as u64;
    let need = target_used.saturating_sub(used);
    let write_bytes = need - need % UNIT;
    if write_bytes > 0 {
        let free = capacity - used;
        let free_after = free - write_bytes.min(free);
        if write_bytes >= free || free_after < margin {
            return Err(format!(
                "Refused: filling to {level_pct}% needs {} MiB of ballast and would leave {} MiB free; the fill keeps at least {} MiB free on a volume of {} MiB.",
                write_bytes >> 20,
                free_after >> 20,
                margin >> 20,
                capacity >> 20
            ));
        }
        if write_bytes > budget_left {
            return Err(format!(
                "Refused: filling to {level_pct}% needs {} MiB of ballast, over the {} MiB this sweep may write (set max_fill_gib on the plan to change it).",
                write_bytes >> 20,
                budget_left >> 20
            ));
        }
    }
    Ok(LevelPlan { level_pct, used_before: used, target_used, write_bytes })
}

/// Every level of a sweep, in order, from the first reading: how `Filler::fill_to` will move the usage (adding ballast to
/// reach a higher level, removing all of it before a lower one), with the budget spent across levels. The first level that
/// cannot run names itself; nothing has been written when this is called.
pub fn plan_levels(capacity: u64, used: u64, levels_pct: &[u32], margin: u64, budget: u64) -> Result<Vec<LevelPlan>, String> {
    let (mut used, mut ballast, mut spent) = (used, 0u64, 0u64);
    let mut out = Vec::with_capacity(levels_pct.len());
    for &lvl in levels_pct {
        let target = (u128::from(capacity) * u128::from(lvl.min(1000)) / 100) as u64;
        if used > target && ballast > 0 {
            used -= ballast;
            ballast = 0;
        }
        let p = plan_level(capacity, used, lvl, margin, budget.saturating_sub(spent))?;
        used += p.write_bytes;
        ballast += p.write_bytes;
        spent += p.write_bytes;
        out.push(p);
    }
    Ok(out)
}

/// What a level reached.
#[derive(Clone, Debug, PartialEq)]
pub struct FillOutcome {
    pub requested_pct: u32,
    /// The used percentage read after the fill (and its sync), not the requested one.
    pub achieved_pct: f64,
    pub bytes_written: u64,
    /// The volume was already above the level, so nothing was written and no ballast helped: the row ran at `achieved_pct`.
    pub above_level: bool,
}

/// Ballast in one folder. Holds the files it wrote and the budget spent; removes the files on drop.
pub struct Filler {
    dir: PathBuf,
    files: Vec<PathBuf>,
    margin: u64,
    budget: u64,
    spent: u64,
    next_name: u32,
    seed: u64,
}

impl Filler {
    /// `budget` is the ballast bytes the whole sweep may write; `margin` the free space to keep.
    pub fn new(dir: &Path, budget: u64, margin: u64, seed: u64) -> Self {
        Self { dir: dir.to_path_buf(), files: Vec::new(), margin, budget, spent: 0, next_name: 0, seed: seed | 1 }
    }

    pub fn bytes_written(&self) -> u64 {
        self.spent
    }

    /// Brings the volume to `level_pct` used. `space` returns `(total, total free)` of the volume (a test passes a fixture);
    /// `stop` is polled between chunks. A level above the current usage adds ballast; a level below it removes the ballast
    /// this filler holds and then adds what is still missing (nothing, when the files were not ours).
    pub fn fill_to(&mut self, level_pct: u32, space: &dyn Fn() -> Option<(u64, u64)>, stop: &AtomicBool) -> Result<FillOutcome, String> {
        let read = || space().ok_or_else(|| "Refused: the volume's free space could not be read, so the fill level cannot be checked.".to_string());
        let (cap, free) = read()?;
        let mut used = cap.saturating_sub(free);
        let target = (u128::from(cap) * u128::from(level_pct.min(1000)) / 100) as u64;
        if used > target && !self.files.is_empty() {
            self.remove_all();
            let (c2, f2) = read()?;
            used = c2.saturating_sub(f2);
        }
        let plan = plan_level(cap, used, level_pct, self.margin, self.budget.saturating_sub(self.spent))?;
        let mut left = plan.write_bytes;
        while left > 0 {
            let n = left.min(MAX_FILE_BYTES);
            self.write_file(n, stop)?;
            left -= n;
        }
        let (c3, f3) = read()?;
        let achieved_pct = if c3 == 0 { 0.0 } else { (c3.saturating_sub(f3)) as f64 * 100.0 / c3 as f64 };
        Ok(FillOutcome { requested_pct: level_pct, achieved_pct, bytes_written: plan.write_bytes, above_level: plan.write_bytes == 0 && used > target })
    }

    fn write_file(&mut self, bytes: u64, stop: &AtomicBool) -> Result<(), String> {
        self.next_name += 1;
        let path = self.dir.join(format!("{PREFIX}{:04}{SUFFIX}", self.next_name));
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&path).map_err(|e| format!("Could not create the fill file {}: {e}", path.display()))?;
        // Registered before the first byte, so a failure below still removes it.
        self.files.push(path.clone());
        let mut x = self.seed ^ (u64::from(self.next_name)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mut chunk = vec![0u8; CHUNK];
        let mut left = bytes;
        while left > 0 {
            if stop.load(Ordering::Relaxed) {
                return Err("stopped".into());
            }
            let n = left.min(CHUNK as u64) as usize;
            for w in chunk[..n].chunks_mut(8) {
                // xorshift64*: random-looking bytes, so compression and dedupe in the drive cannot make the fill free.
                x ^= x >> 12;
                x ^= x << 25;
                x ^= x >> 27;
                let v = x.wrapping_mul(0x2545_F491_4F6C_DD1D).to_le_bytes();
                w.copy_from_slice(&v[..w.len()]);
            }
            f.write_all(&chunk[..n]).map_err(|e| format!("The fill stopped at {} MiB of {}: {e}. The volume may be full; nothing further was written.", (bytes - left) >> 20, path.display()))?;
            left -= n as u64;
            self.spent += n as u64;
        }
        f.sync_all().map_err(|e| format!("The fill file {} could not be flushed: {e}", path.display()))?;
        self.seed = x | 1;
        Ok(())
    }

    /// Removes every ballast file this filler wrote.
    pub fn remove_all(&mut self) {
        for p in self.files.drain(..) {
            let _ = std::fs::remove_file(p);
        }
    }
}

impl Drop for Filler {
    fn drop(&mut self) {
        self.remove_all();
    }
}

/// Whether a file name is a ballast file's: `mapio-fill-NNNN.bin` (digits only).
pub fn is_ballast_name(name: &str) -> bool {
    name.strip_prefix(PREFIX).and_then(|r| r.strip_suffix(SUFFIX)).is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
}

/// Removes ballast files (by name) from `dir` when a run ends before its filler dropped. Only `mapio-fill-NNNN.bin`
/// regular files directly in `dir` are touched. (A crashed run's folder is cleaned by the startup sweep, which accepts
/// these names beside the test file: `runner::sweep_root`.)
pub fn remove_ballast(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        if is_ballast_name(&e.file_name().to_string_lossy()) && e.file_type().is_ok_and(|t| t.is_file()) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// The sweep's byte budget from its plan's `max_fill_gib`. No value means no byte budget (`u64::MAX`): the free-space
/// margin is then the only limit on ballast.
pub fn budget_bytes(max_fill_gib: Option<u64>) -> u64 {
    max_fill_gib.map_or(u64::MAX, |g| g.saturating_mul(1 << 30))
}

/// Every level of a fullness sweep checked from one space reading, before the run creates its folder or writes its test file
/// of `test_file_bytes` (which counts as used from then on). `space` returns `(total, total free)`.
pub fn sweep_refusal(levels_pct: &[u32], max_fill_gib: Option<u64>, space: &dyn Fn() -> Option<(u64, u64)>, test_file_bytes: u64) -> Option<String> {
    let Some((cap, free)) = space() else {
        return Some("Refused: the volume's free space could not be read, so the fullness levels cannot be checked.".into());
    };
    let used = cap.saturating_sub(free).saturating_add(test_file_bytes);
    plan_levels(cap, used, levels_pct, free_margin(cap), budget_bytes(max_fill_gib)).err()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    const MIB: u64 = 1 << 20;

    /// A fixture volume of `cap` bytes with `base_used` in use by other files: free space falls as ballast files appear in `dir`.
    fn volume(dir: &Path, cap: u64, base_used: u64) -> impl Fn() -> Option<(u64, u64)> + '_ {
        move || {
            let ballast: u64 = std::fs::read_dir(dir).map(|rd| rd.flatten().filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum()).unwrap_or(0);
            Some((cap, cap.saturating_sub(base_used + ballast)))
        }
    }

    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mapio-filler-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_level_above_the_usage_needs_the_difference_in_whole_units() {
        let p = plan_level(1000 * MIB, 100 * MIB, 50, 10 * MIB, u64::MAX).unwrap();
        assert_eq!((p.target_used, p.write_bytes), (500 * MIB, 400 * MIB));
        let odd = plan_level(1_000_003, 1, 50, 0, u64::MAX).unwrap();
        assert_eq!(odd.write_bytes % UNIT, 0, "whole 4096-byte units");
        assert!(odd.write_bytes <= 500_001);
    }

    #[test]
    fn a_level_at_or_below_the_usage_writes_nothing() {
        for level in [0, 10, 50] {
            assert_eq!(plan_level(1000 * MIB, 500 * MIB, level, 10 * MIB, 0).unwrap().write_bytes, 0, "level {level}");
        }
    }

    #[test]
    fn a_level_that_leaves_too_little_free_is_refused_not_shrunk() {
        let e = plan_level(1000 * MIB, 100 * MIB, 95, 100 * MIB, u64::MAX).expect_err("95% leaves 50 MiB, margin is 100");
        assert!(e.contains("at least 100 MiB free"), "{e}");
        assert!(plan_level(1000 * MIB, 100 * MIB, 90, 100 * MIB, u64::MAX).is_ok(), "90% leaves exactly 100 MiB");
        assert!(plan_level(1000 * MIB, 0, 101, 0, u64::MAX).expect_err("not a percent").contains("100%"));
    }

    #[test]
    fn the_byte_budget_is_a_setting_and_an_absent_one_is_no_cap() {
        // A plan that names no budget has no byte cap at all; only the free-space margin (the refusal that would fill the
        // volume beyond what is free) still applies. A budget the user sets is kept as set.
        assert_eq!(budget_bytes(Some(64)), 64 << 30);
        assert_eq!(budget_bytes(None), u64::MAX, "no hidden 64 GiB cap");
        assert_eq!(budget_bytes(Some(0)), 0, "an explicit zero still means no ballast allowed");
        const G: u64 = 1 << 30;
        // A 100 GiB volume at 10 GiB used with 90 GiB free: 90% needs 70 GiB more; no budget means it runs.
        assert!(sweep_refusal(&[90], None, &|| Some((100 * G, 90 * G)), 0).is_none());
        // The free-space refusal is unchanged: on a 10 GiB volume 95% leaves 0.5 GiB, under the 1 GiB margin, so it is refused.
        assert!(sweep_refusal(&[95], None, &|| Some((10 * G, 9 * G)), 0).is_some_and(|e| e.contains("at least")));
    }

    #[test]
    fn a_level_over_the_budget_is_refused_and_names_the_budget() {
        let e = plan_level(1000 * MIB, 0, 50, 10 * MIB, 100 * MIB).expect_err("500 MiB is over a 100 MiB budget");
        assert!(e.contains("100 MiB") && e.contains("max_fill_gib"), "{e}");
    }

    #[test]
    fn unusable_readings_are_refused() {
        assert!(plan_level(0, 0, 10, 0, u64::MAX).is_err());
        assert!(plan_level(100, 101, 10, 0, u64::MAX).is_err());
    }

    #[test]
    fn the_default_margin_is_one_gib_or_two_percent() {
        assert_eq!(free_margin(10 << 30), MIN_FREE_MARGIN);
        assert_eq!(free_margin(2000 << 30), 40 << 30);
    }

    #[test]
    fn plan_levels_spends_the_budget_across_levels_and_refuses_before_any_write() {
        let cap = 1000 * MIB;
        // 0, 50, 90 on an empty volume: 500 MiB then 400 MiB more = 900 MiB written in all.
        let ps = plan_levels(cap, 0, &[0, 50, 90], 10 * MIB, 900 * MIB).unwrap();
        assert_eq!(ps.iter().map(|p| p.write_bytes).collect::<Vec<_>>(), vec![0, 500 * MIB, 400 * MIB]);
        let e = plan_levels(cap, 0, &[0, 50, 90], 10 * MIB, 899 * MIB).expect_err("the third level is over the budget");
        assert!(e.contains("90%"), "{e}");
        // Falling levels remove the ballast, then add again: 90 then 50 writes 900 + 500.
        let ps = plan_levels(cap, 0, &[90, 50], 10 * MIB, 1400 * MIB).unwrap();
        assert_eq!(ps.iter().map(|p| p.write_bytes).collect::<Vec<_>>(), vec![900 * MIB, 500 * MIB]);
        assert!(plan_levels(cap, 0, &[90, 50], 10 * MIB, 1399 * MIB).is_err());
    }

    #[test]
    fn a_fill_writes_files_inside_the_folder_and_reports_the_level_it_read_back() {
        let dir = scratch("fill");
        let cap = 100 * MIB;
        let space = volume(&dir, cap, 20 * MIB);
        let mut f = Filler::new(&dir, 100 * MIB, 5 * MIB, 7);
        let out = f.fill_to(50, &space, &AtomicBool::new(false)).unwrap();
        assert_eq!(out.bytes_written, 30 * MIB);
        assert!((out.achieved_pct - 50.0).abs() < 0.01, "{out:?}");
        assert!(!out.above_level);
        let names: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(names, vec!["mapio-fill-0001.bin".to_string()]);
        // A second, higher level adds ballast; the first file stays.
        let out = f.fill_to(80, &space, &AtomicBool::new(false)).unwrap();
        assert_eq!(out.bytes_written, 30 * MIB);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        assert_eq!(f.bytes_written(), 60 * MIB);
        drop(f);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "dropping the filler removes the ballast");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_lower_level_removes_the_ballast_and_a_level_below_the_other_files_reports_what_is_there() {
        let dir = scratch("down");
        let space = volume(&dir, 100 * MIB, 20 * MIB);
        let mut f = Filler::new(&dir, 200 * MIB, 5 * MIB, 3);
        f.fill_to(70, &space, &AtomicBool::new(false)).unwrap();
        let out = f.fill_to(40, &space, &AtomicBool::new(false)).unwrap();
        assert!((out.achieved_pct - 40.0).abs() < 0.01, "ballast went, then 20 MiB were added again: {out:?}");
        // 10% is below the 20 MiB the other files hold: the filler adds nothing and says so.
        let out = f.fill_to(10, &space, &AtomicBool::new(false)).unwrap();
        assert_eq!(out.bytes_written, 0);
        assert!(out.above_level, "{out:?}");
        assert!((out.achieved_pct - 20.0).abs() < 0.01, "the row ran at 20%, not 10%: {out:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_refused_level_writes_no_byte() {
        let dir = scratch("refuse");
        let space = volume(&dir, 100 * MIB, 20 * MIB);
        let mut f = Filler::new(&dir, 10 * MIB, 5 * MIB, 3);
        assert!(f.fill_to(50, &space, &AtomicBool::new(false)).is_err(), "30 MiB is over the 10 MiB budget");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        let mut g = Filler::new(&dir, 1000 * MIB, 50 * MIB, 3);
        assert!(g.fill_to(90, &space, &AtomicBool::new(false)).is_err(), "90% leaves 10 MiB, margin is 50");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unreadable_volume_refuses_the_fill() {
        let dir = scratch("nospace");
        let mut f = Filler::new(&dir, MIB, 0, 1);
        let e = f.fill_to(10, &|| None, &AtomicBool::new(false)).expect_err("no reading, no fill");
        assert!(e.contains("could not be read"), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_stop_leaves_no_ballast_once_the_filler_drops() {
        let dir = scratch("stop");
        let space = volume(&dir, 100 * MIB, 0);
        {
            let mut f = Filler::new(&dir, 100 * MIB, 5 * MIB, 1);
            let stop = AtomicBool::new(true);
            assert_eq!(f.fill_to(50, &space, &stop).unwrap_err(), "stopped");
        }
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "the half-made file is removed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remove_ballast_touches_only_fill_files_in_that_folder() {
        let dir = scratch("sweep");
        for n in ["mapio-fill-0001.bin", "mapio-fill-0002.bin", "mapio-fill-x.bin", "mapio-fill-.bin", "keep.bin", "mapio-fill-0003.txt"] {
            std::fs::write(dir.join(n), b"x").unwrap();
        }
        std::fs::create_dir(dir.join("mapio-fill-0009.bin")).unwrap();
        remove_ballast(&dir);
        let mut left: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        assert_eq!(left, vec!["keep.bin", "mapio-fill-.bin", "mapio-fill-0003.txt", "mapio-fill-0009.bin", "mapio-fill-x.bin"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_fullness_sweep_is_refused_on_a_raw_device_and_on_an_existing_file_before_any_io() {
        use super::super::runner::prepass_refusal;
        use super::super::sweep::SweepPlan;
        use super::super::{BenchConfig, BenchTarget};
        let plan = SweepPlan::Fullness { levels_pct: vec![0, 50], max_fill_gib: None };
        let cfg = BenchConfig { size_mb: 64, sweep: Some(plan), ..Default::default() };
        assert!(prepass_refusal(&cfg, true, "").is_some_and(|m| m.contains("fullness sweep")), "raw device");
        let existing = BenchConfig { target: Some(BenchTarget::ExistingFile { path: "x.bin".into(), contents_known_valid: false }), ..cfg.clone() };
        assert!(prepass_refusal(&existing, false, "C:").is_some_and(|m| m.contains("fullness sweep")), "existing file");
        assert!(!prepass_refusal(&cfg, false, "C:").is_some_and(|m| m.contains("fullness sweep")), "a created test file is allowed");
    }

    #[test]
    fn the_test_folder_cleanup_removes_the_ballast_and_then_the_folder() {
        let dir = scratch("folder");
        std::fs::write(dir.join("t.bin"), b"x").unwrap();
        std::fs::write(dir.join("mapio-fill-0001.bin"), b"x").unwrap();
        let guard = super::super::sys::DirGuard::open(&dir).unwrap();
        let mut f = super::super::runner::TestFolder { dir: dir.clone(), file: dir.join("t.bin"), guard: Some(guard) };
        f.cleanup();
        assert!(!dir.exists(), "the ballast no longer keeps remove_dir from removing the folder");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_sweep_check_counts_the_test_file_and_the_budget_from_fixture_readings() {
        const G: u64 = 1 << 30;
        // A 100 GiB volume with 10 GiB used, and a 2 GiB test file about to be written: 12 GiB used.
        let space = || Some((100 * G, 90 * G));
        // 50% needs 38 GiB more, 90% a further 40 GiB: 78 GiB in all, leaving 10 GiB free (margin: 2 GiB).
        assert!(sweep_refusal(&[0, 50, 90], Some(78), &space, 2 * G).is_none());
        let e = sweep_refusal(&[0, 50, 90], Some(77), &space, 2 * G).expect("77 GiB is under the 78 GiB the levels need");
        assert!(e.contains("90%") && e.contains("max_fill_gib"), "{e}");
        assert!(sweep_refusal(&[95], Some(200), &space, 2 * G).is_none(), "95% leaves 5 GiB, over the 2 GiB margin");
        assert!(sweep_refusal(&[101], Some(200), &space, 2 * G).expect("not a percent").contains("100%"));
    }

    #[test]
    fn the_sweep_check_refuses_an_unreadable_volume() {
        assert!(sweep_refusal(&[10], None, &|| None, 0).expect("no reading").contains("could not be read"));
    }

    #[test]
    fn the_startup_sweep_removes_a_dead_runs_ballast_with_its_folder() {
        use super::super::{sweep_root, Swept};
        let root = scratch("startup");
        let dead = root.join("mapio-bench-4000000011-1");
        let foreign = root.join("mapio-bench-4000000012-2");
        for d in [&dead, &foreign] {
            std::fs::create_dir(d).unwrap();
            std::fs::write(d.join("mapio-bench.tmp"), b"x").unwrap();
            std::fs::write(d.join("mapio-fill-0001.bin"), b"x").unwrap();
        }
        std::fs::write(foreign.join("notes.txt"), b"keep").unwrap();
        let out = sweep_root(&root, &|_| false);
        assert!(out.contains(&Swept::Removed(dead.clone())), "{out:?}");
        assert!(!dead.exists());
        assert!(foreign.join("notes.txt").exists() && foreign.join("mapio-fill-0001.bin").exists(), "a folder with a foreign file is left whole");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ballast_names_are_exact() {
        assert!(is_ballast_name("mapio-fill-0001.bin") && is_ballast_name("mapio-fill-12345.bin"));
        for n in ["mapio-fill-.bin", "mapio-fill-x1.bin", "mapio-fill-0001.txt", "mapio-bench.tmp", "xmapio-fill-1.bin", "mapio-fill-1.bin.bak"] {
            assert!(!is_ballast_name(n), "{n}");
        }
    }

    #[test]
    fn the_ballast_is_random_looking() {
        let dir = scratch("data");
        let space = volume(&dir, 100 * MIB, 0);
        let mut f = Filler::new(&dir, 100 * MIB, 5 * MIB, 9);
        f.fill_to(2, &space, &AtomicBool::new(false)).unwrap();
        let b = std::fs::read(dir.join("mapio-fill-0001.bin")).unwrap();
        assert_eq!(b.len() as u64, 2 * MIB);
        let mut seen = [0u32; 256];
        for &x in &b {
            seen[x as usize] += 1;
        }
        assert!(seen.iter().all(|&c| c > 0), "every byte value appears");
        assert_ne!(b[..4096], b[4096..8192], "no repeated block");
        drop(f);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
