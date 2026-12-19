//! DiskBench-style multi-file copy benchmark (cache empty vs cache full): copies `file_count` files
//! totaling `total_bytes` (default 31,241 files / 50 GiB) using direct/unbuffered I/O (`FILE_FLAG_NO_BUFFERING` / `O_DIRECT`).
//! Ends on exact file+byte count (or ENOSPC/safety stop), never on a clock or time cap.

use super::profile::{Plan, ProfileConfig, Refusal};
use super::profile_guard::{self as guard, DriveAccess, DriveIdent, RealDrive};
use super::profile_run::plan_with;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

pub const DEFAULT_COPY_FILES: u32 = 31_241;
pub const DEFAULT_COPY_BYTES: u64 = 50 * 1024 * 1024 * 1024; // 50 GiB

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CopyCacheState {
    EmptyTrimmed,
    FullSaturated,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CopyConfig {
    pub target: String,
    pub file_count: u32,
    pub total_bytes: u64,
    pub cache_state: CopyCacheState,
    pub confirm_heavy_write: bool,
    pub plan_token: Option<String>,
    pub allow_system_drive: bool,
    pub wear_ledger: Option<String>,
    pub data_dir: Option<String>,
}

impl Default for CopyConfig {
    fn default() -> Self {
        Self {
            target: String::new(),
            file_count: DEFAULT_COPY_FILES,
            total_bytes: DEFAULT_COPY_BYTES,
            cache_state: CopyCacheState::EmptyTrimmed,
            confirm_heavy_write: false,
            plan_token: None,
            allow_system_drive: false,
            wear_ledger: None,
            data_dir: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CopyResult {
    pub cache_state: CopyCacheState,
    pub files_copied: u32,
    pub bytes_copied: u64,
    #[serde(default)]
    pub issued_bytes: u64,
    #[serde(default)]
    pub completed: bool,
    pub elapsed_s: f64,
    pub mbps: f64,
    pub prefill_drop_gb: Option<f64>,
    pub end_reason: String,
    pub cleaned_up: bool,
    pub probe_before: Option<super::probe_record::ProbeSnapshot>,
    pub probe_after: Option<super::probe_record::ProbeSnapshot>,
    pub probe_diff: Option<super::probe_record::ProbeDiff>,
}

struct CopyCleaner {
    root: PathBuf,
    done: bool,
    guard: Option<super::sys::DirGuard>,
    created: u32,
    prefill: bool,
}

impl CopyCleaner {
    fn run(&mut self) -> bool {
        if self.done {
            return true;
        }
        self.done = true;
        let Some(guard) = self.guard.take() else { return false };
        let Ok(key) = guard.key() else { return false };
        if super::sys::DirGuard::open(&self.root).and_then(|g| g.key()).ok() != Some(key) { return false; }
        let mut ok = true;
        for i in 0..self.created {
            ok &= std::fs::remove_file(self.root.join(format!("f_{i:06}.bin"))).is_ok();
        }
        if self.prefill { ok &= std::fs::remove_file(self.root.join("prefill.bin")).is_ok(); }
        if !ok || std::fs::remove_file(self.root.join(".mapio-owner")).is_err() { return false; }
        drop(guard);
        std::fs::remove_dir(&self.root).is_ok()
    }
}

impl Drop for CopyCleaner {
    fn drop(&mut self) {
        self.run();
    }
}

/// Deterministic sector-aligned (4 KiB) file sizes summing to `total_bytes` across `file_count` files.
pub fn file_sizes(file_count: u32, total_bytes: u64) -> Vec<u64> {
    if file_count == 0 || total_bytes < u64::from(file_count) * 4096 || !total_bytes.is_multiple_of(4096) {
        return Vec::new();
    }
    let sector = 4096u64;
    let aligned_total = (total_bytes / sector).max(file_count as u64) * sector;
    let n = file_count as u64;
    let base_sectors = (aligned_total / sector) / n;
    let mut rem_sectors = (aligned_total / sector) % n;
    let mut out = Vec::new();
    if out.try_reserve_exact(file_count as usize).is_err() { return out; }
    for _ in 0..file_count {
        let extra = if rem_sectors > 0 { rem_sectors -= 1; 1 } else { 0 };
        out.push((base_sectors + extra) * sector);
    }
    out
}

pub fn plan_copy_with(drive: &dyn DriveAccess, cfg: &CopyConfig) -> Result<Plan, Refusal> {
    if cfg.file_count == 0 || cfg.total_bytes < u64::from(cfg.file_count) * 4096 || !cfg.total_bytes.is_multiple_of(4096) {
        return Err(Refusal::Gate("Copy needs a positive file count and a whole number of 4 KiB blocks, at least one per file".into()));
    }
    let full = cfg.cache_state == CopyCacheState::FullSaturated;
    let pc = ProfileConfig {
        fills: 1,
        bs: 4096,
        qd: 32,
        size_limit_bytes: (!full).then_some(cfg.total_bytes),
        reserve_bytes: if full { 64 << 20 } else { 0 },
        confirm_heavy_write: cfg.confirm_heavy_write,
        allow_system_drive: cfg.allow_system_drive,
        wear_ledger: cfg.wear_ledger.clone(),
        data_dir: cfg.data_dir.clone(),
        ..ProfileConfig::default()
    };
    let mut p = plan_with(drive, &pc, &cfg.target, false)?;
    if p.planned_bytes < cfg.total_bytes || (full && p.planned_bytes - cfg.total_bytes < 1 << 20) {
        return Err(Refusal::Gate("Insufficient space for the copy and requested prefill".into()));
    }
    let id = p.identity.as_ref().ok_or_else(|| Refusal::Gate("Missing copy target identity".into()))?;
    p.token = Some(copy_token(id, cfg, &p, p.planned_bytes));
    Ok(p)
}

fn copy_token(id: &DriveIdent, cfg: &CopyConfig, p: &Plan, confirmed: u64) -> String {
    guard::plan_token_with(id, p.fills, p.byte_budget, confirmed,
        &format!("copy|{}|{}|{:?}", cfg.file_count, cfg.total_bytes, cfg.cache_state))
}

fn open_direct_write(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    #[cfg(windows)]
    use std::os::windows::fs::OpenOptionsExt;
    #[cfg(unix)]
    use std::os::unix::fs::OpenOptionsExt;
    let mut oo = std::fs::OpenOptions::new();
    oo.create_new(true).write(true);
    #[cfg(windows)]
    oo.custom_flags(0x2000_0000 | 0x8000_0000); // FILE_FLAG_NO_BUFFERING | FILE_FLAG_WRITE_THROUGH
    #[cfg(unix)]
    oo.custom_flags(libc::O_DIRECT | libc::O_SYNC);
    oo.open(path)
}

/// Where a copy run keeps its run-time data (the sweep-root registry): the configured folder, else MapIO's own app data
/// folder that every other reader uses (`profile_guard::data_dir`), never the system Temp folder.
fn copy_data_dir(cfg: &CopyConfig) -> PathBuf {
    cfg.data_dir.as_ref().map(PathBuf::from).unwrap_or_else(guard::data_dir)
}

pub fn run_copy_with(
    drive: Arc<dyn DriveAccess>,
    cfg: &CopyConfig,
    stop: &AtomicBool,
) -> Result<CopyResult, String> {
    let plan = plan_copy_with(drive.as_ref(), cfg).map_err(|r| r.to_string())?;
    let ident: DriveIdent = plan.identity.clone().ok_or("missing resolved drive identity")?;
    let tok = cfg.plan_token.as_deref().ok_or("Refused: plan_token is required before writing")?;
    let confirmed = guard::token_planned_bytes(tok)
        .filter(|c| copy_token(&ident, cfg, &plan, *c) == tok)
        .ok_or("Refused: plan token no longer matches target drive")?;
    if confirmed < cfg.total_bytes {
        return Err("Refused: planned bytes exceed confirmed token".into());
    }
    let dd = copy_data_dir(cfg);
    let ledger_path = cfg.wear_ledger.as_ref().map(PathBuf::from).unwrap_or_else(|| guard::default_ledger_path(&ident.serial, &dd, None));
    let _ledger_guard = guard::Ledger::reserve(&ledger_path)?;
    let mut ledger = guard::Ledger::load(&ledger_path, &ident.serial, &ident.model)?;
    let before = drive.read_log02(&ident)?;
    let probe_before = super::probe_record::take_snapshot(&ident.target).ok();
    if before.critical_warning != 0 || before.media_errors > 0 {
        return Err(format!(
            "Refused: drive reports Critical Warning 0x{:02X} and {} Media Errors at start",
            before.critical_warning, before.media_errors
        ));
    }

    let budget = confirmed.min(plan.planned_bytes);
    let also = guard::floor_ledgers(&ledger.path, cfg.wear_ledger.is_some(), &dd, None, &ident.serial, &ident.model)?;
    ledger.check(budget, before.data_units_written, &drive.read_endurance(&ident)?, &also)?;
    let sizes = file_sizes(cfg.file_count, cfg.total_bytes);
    if sizes.is_empty() { return Err("Could not allocate the copy file plan".into()); }
    guard::register_sweep_root(&dd, std::path::Path::new(&ident.target)).map_err(|e| format!("register copy cleanup: {e}"))?;
    let tag = guard::run_folder_tag(std::process::id(), u128::from(super::now_ms()));
    let root = super::sys::test_dir(&ident.target, &tag);
    super::sys::create_private_dir(&root).map_err(|e| format!("create exclusive copy directory: {e}"))?;
    let held = super::sys::DirGuard::open(&root).map_err(|e| e.to_string())?;
    super::runner::mark_files(&root, "copy", cfg.file_count).map_err(|e| e.to_string())?;
    let mut cleaner = CopyCleaner { root: root.clone(), done: false, guard: Some(held), created: 0, prefill: false };
    let mut allocation = super::worker::Aligned::try_new(1 << 20)?;
    let buf = allocation.slice();
    buf.fill(0xA5);
    let mut issued = 0u64;
    let mut last_health = Instant::now();
    let mut send = |file: &mut std::fs::File, n: usize| -> Result<(), String> {
        use std::io::Write;
        if stop.load(Ordering::Acquire) { return Err("stopped by user".into()); }
        if last_health.elapsed().as_secs() >= 1 || issued == 0 {
            let health = drive.read_log02(&ident)?;
            if health.critical_warning != 0 || health.media_errors > before.media_errors || health.temp_c.is_some_and(|t| t >= 75.0) {
                return Err("stopped by drive health or temperature alert".into());
            }
            last_health = Instant::now();
        }
        if n as u64 > budget - issued { return Err("confirmed copy budget exhausted".into()); }
        // Charge the entire attempted chunk even when the OS reports a partial write.
        issued += n as u64;
        file.write_all(&buf[..n]).map_err(|e| format!("copy write failed: {e}"))
    };
    let mut prefill_drop_gb = None;
    let mut files_copied = 0;
    let mut bytes_copied = 0;
    let mut t0 = Instant::now();
    let result = (|| -> Result<(), String> {
        if cfg.cache_state == CopyCacheState::FullSaturated {
            let mut f = open_direct_write(&root.join("prefill.bin")).map_err(|e| format!("create prefill: {e}"))?;
            cleaner.prefill = true;
            drive.file_on_volume(&f, &ident)?;
            let mut sec_t = Instant::now();
            let (mut sec_bytes, mut pf_bytes, mut low_streak) = (0u64, 0u64, 0);
            let mut burst = Vec::new();
            while budget - cfg.total_bytes - pf_bytes >= buf.len() as u64 {
                send(&mut f, buf.len())?;
                pf_bytes += buf.len() as u64;
                sec_bytes += buf.len() as u64;
                let dt = sec_t.elapsed().as_secs_f64();
                if dt >= 1.0 {
                    let mbps = sec_bytes as f64 / 1e6 / dt;
                    sec_bytes = 0;
                    sec_t = Instant::now();
                    if burst.len() < 5 { burst.push(mbps); }
                    else if mbps < burst.iter().sum::<f64>() / burst.len() as f64 * 0.60 {
                        low_streak += 1;
                        if low_streak >= super::profile::RECOVERY_HOLD_S {
                            prefill_drop_gb = Some(pf_bytes as f64 / 1e9);
                            break;
                        }
                    } else { low_streak = 0; }
                }
            }
            f.sync_all().map_err(|e| format!("sync prefill: {e}"))?;
            if prefill_drop_gb.is_none() { return Err("prefill budget exhausted before cache saturation was observed".into()); }
        }
        t0 = Instant::now();
        for (idx, sz) in sizes.iter().enumerate() {
            let mut f = open_direct_write(&root.join(format!("f_{idx:06}.bin"))).map_err(|e| format!("create copy file: {e}"))?;
            cleaner.created += 1;
            drive.file_on_volume(&f, &ident)?;
            let mut left = *sz;
            while left > 0 {
                let n = left.min(buf.len() as u64) as usize;
                send(&mut f, n)?;
                left -= n as u64;
            }
            f.sync_all().map_err(|e| format!("copy sync failed: {e}"))?;
            files_copied += 1;
            bytes_copied += *sz;
        }
        Ok(())
    })();
    let mut end_reason = result.err().unwrap_or_else(|| "all files copied".into());
    let elapsed_s = t0.elapsed().as_secs_f64().max(1e-6);
    let cleaned_up = cleaner.run();
    if issued > 0 {
        let after = drive.read_log02(&ident).ok();
        let saved = {
            ledger.append(&tag, Some(before.data_units_written), after.as_ref().map(|h| h.data_units_written),
                issued, None, Some(before.percentage_used), after.as_ref().map(|h| h.percentage_used));
            if let Some(entry) = ledger.doc["entries"].as_array_mut().and_then(|a| a.last_mut()) {
                entry["experiment"] = serde_json::json!("copy_bench");
            }
            ledger.save()
        };
        if let Err(e) = saved { end_reason.push_str(&format!(", wear ledger failed: {e}")); }
        let _ = drive.retrim(&ident);
    }
    if !cleaned_up { end_reason.push_str(", cleanup failed"); }
    let probe_after = super::probe_record::take_snapshot(&ident.target).ok();
    let probe_diff = probe_before.as_ref().zip(probe_after.as_ref()).map(|(b, a)| super::probe_record::diff_snapshots(b, a));

    Ok(CopyResult {
        cache_state: cfg.cache_state,
        files_copied,
        bytes_copied,
        issued_bytes: issued,
        completed: end_reason == "all files copied",
        elapsed_s,
        mbps: (bytes_copied as f64 / 1e6) / elapsed_s,
        prefill_drop_gb,
        end_reason,
        cleaned_up,
        probe_before,
        probe_after,
        probe_diff,
    })
}

pub fn run_copy_cli(cfg: &CopyConfig, stop: &AtomicBool) -> Result<CopyResult, String> {
    let drive = Arc::new(RealDrive);
    let mut bound = cfg.clone();
    if bound.confirm_heavy_write && bound.plan_token.is_none() {
        let p = plan_copy_with(drive.as_ref(), &bound).map_err(|r| r.to_string())?;
        bound.plan_token = p.token;
    }
    run_copy_with(drive, &bound, stop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench::profile_guard::fixture::FixtureDrive;
    use std::sync::Mutex;

    #[test]
    fn a_copy_run_without_a_data_folder_keeps_its_data_in_the_app_folder_never_temp() {
        let cfg = CopyConfig { data_dir: None, ..CopyConfig::default() };
        let dd = copy_data_dir(&cfg);
        assert_eq!(dd, crate::bench::profile_guard::data_dir(), "the app data folder is the default");
        assert!(!dd.starts_with(std::env::temp_dir()), "run-time data must not go to Temp: {}", dd.display());
        let set = CopyConfig { data_dir: Some("E:/chosen-folder".into()), ..CopyConfig::default() };
        assert_eq!(copy_data_dir(&set), PathBuf::from("E:/chosen-folder"), "a configured folder wins");
    }

    #[test]
    fn copy_cannot_expand_an_undersized_authorization() {
        assert!(file_sizes(1024, 1 << 20).is_empty());
        assert!(file_sizes(1, 4097).is_empty());
    }
    #[test]
    fn file_sizes_sum_to_aligned_total() {
        let s = file_sizes(31_241, DEFAULT_COPY_BYTES);
        assert_eq!(s.len(), 31_241);
        assert_eq!(s.iter().sum::<u64>(), DEFAULT_COPY_BYTES);
        assert!(s.iter().all(|&x| x % 4096 == 0));
    }

    #[test]
    fn copy_bench_copies_exact_files_and_cleans_up_on_fixture() {
        let Some(dir) = crate::bench::scratch_dir("copy-bench") else { return; };
        let t = dir.to_string_lossy().to_string();
        let mut fd = FixtureDrive::ok();
        fd.space = Mutex::new(Some(((100 << 20, 100 << 20), (100 << 20, 100 << 20))));
        let drive = Arc::new(fd);
        let mut cfg = CopyConfig {
            target: t,
            file_count: 16,
            total_bytes: 256 * 1024,
            cache_state: CopyCacheState::EmptyTrimmed,
            confirm_heavy_write: true,
            plan_token: None,
            allow_system_drive: false,
            wear_ledger: Some(dir.join("ledger.json").to_string_lossy().into()),
            data_dir: Some(dir.to_string_lossy().into()),
        };
        let plan = plan_copy_with(drive.as_ref(), &cfg).unwrap();
        cfg.plan_token = plan.token;
        let stop = AtomicBool::new(false);
        let res = run_copy_with(drive, &cfg, &stop).unwrap();
        assert_eq!(res.files_copied, 16);
        assert_eq!(res.bytes_copied, 256 * 1024);
        assert!(res.cleaned_up);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
