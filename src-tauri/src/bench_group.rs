//! Benchmarks on several drives in one go: one after another, or all at the same time.
//!
//! One after another: the same profile runs on each drive in turn; every drive is a normal run of its own (its own
//! saved record), linked to the others by a group. At the same time: one run per drive on its own thread, held
//! together by a `Rendezvous` so every drive finishes its quiet checks, finishes preparing its file and starts each
//! timed test together. A drive whose run ends early (error, stop) leaves the rendezvous so the others never wait
//! for it. First version: mounted drives and folders only; raw physical targets need a serial confirmation each and
//! are not allowed in a group.

use crate::bench::{self, BenchConfig, BenchEvent, BenchGroup, BenchTarget};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{atomic::{AtomicBool, Ordering}, Arc, Condvar, Mutex},
    time::Duration,
};

/// A named meeting point shared by the runs of a group.
pub struct Rendezvous {
    parties: usize,
    state: Mutex<State>,
    cv: Condvar,
}

#[derive(Default)]
struct State {
    left: usize,
    arrived: HashMap<u64, usize>,
}

impl Rendezvous {
    pub fn new(parties: usize) -> Arc<Rendezvous> {
        Arc::new(Rendezvous { parties, state: Mutex::new(State::default()), cv: Condvar::new() })
    }

    /// Block until every run still taking part has reached `point`. Returns false when `stop` was set meanwhile.
    pub fn wait(&self, point: u64, stop: &AtomicBool) -> bool {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        *st.arrived.entry(point).or_insert(0) += 1;
        loop {
            let active = self.parties.saturating_sub(st.left);
            if st.arrived.get(&point).copied().unwrap_or(0) >= active {
                self.cv.notify_all();
                return true;
            }
            if stop.load(Ordering::Relaxed) {
                return false;
            }
            st = self.cv.wait_timeout(st, Duration::from_millis(100)).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    /// A run is over (however it ended): the others stop waiting for it.
    fn leave(&self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.left += 1;
        self.cv.notify_all();
    }
}

/// Leaves the rendezvous when dropped, so no return path of a run can strand the others.
pub struct LeaveGuard(Arc<Rendezvous>);
impl LeaveGuard {
    pub fn new(r: Arc<Rendezvous>) -> LeaveGuard { LeaveGuard(r) }
}
impl Drop for LeaveGuard {
    fn drop(&mut self) { self.0.leave(); }
}

fn normal(d: &str) -> String {
    let t = d.trim().trim_end_matches(['\\', '/']).to_string();
    #[cfg(windows)]
    { t.to_ascii_uppercase() }
    #[cfg(not(windows))]
    { if t.is_empty() { "/".into() } else { t } }
}

/// Check a group request: at least one drive, no repeats, no raw physical target.
pub fn validate(config: &BenchConfig, drives: &[String]) -> Result<(), String> {
    if drives.is_empty() { return Err("Pick at least one drive.".into()); }
    if matches!(config.target, Some(BenchTarget::Physical { .. })) {
        return Err("A multi-drive run uses mounted drives or folders; raw physical targets are single-drive for now.".into());
    }
    if matches!(config.target, Some(BenchTarget::ExistingFile { .. })) {
        return Err("A multi-drive run makes its own test file on every drive; an existing-file target is a single run.".into());
    }
    let mut seen = std::collections::HashSet::new();
    for d in drives {
        if d.trim().is_empty() { return Err("A drive name is empty.".into()); }
        if !seen.insert(normal(d)) { return Err(format!("{d} is listed twice.")); }
    }
    Ok(())
}

/// Validate every drive's reviewed identity before any group member prepares or starts.
/// If any member fails, returns an error naming that target so zero members are started.
pub fn validate_group_identities(
    config: &BenchConfig,
    drives: &[String],
    expected_identities: Option<&BTreeMap<String, String>>,
) -> Result<(), String> {
    let Some(map) = expected_identities else {
        return Ok(());
    };
    if map.is_empty() {
        return Err("Reviewed target identities are required for every drive in the group.".into());
    }
    for d in drives {
        let key = normal(d);
        let expected = map
            .get(d)
            .or_else(|| map.iter().find(|(k, _)| normal(k) == key).map(|(_, v)| v))
            .ok_or_else(|| format!("Target {d} is missing a reviewed target identity; no group members were started."))?;
        let mut probe_cfg = config.clone();
        probe_cfg.drive = d.clone();
        probe_cfg.target = None;
        probe_cfg.expected_target_identity = Some(expected.clone());
        bench::validate_expected_target_identity(&probe_cfg)
            .map_err(|err| format!("Target {d} failed preflight identity check ({err}); no group members were started."))?;
    }
    Ok(())
}

/// Build the per-member `BenchConfig` list for a group run, applying any per-drive workload overrides
/// and per-drive reviewed target identities.
pub fn build_member_configs(
    config: &BenchConfig,
    drives: &[String],
    parallel: bool,
    group_id: &str,
    expected_identities: Option<&BTreeMap<String, String>>,
    per_drive_configs: Option<&BTreeMap<String, BenchConfig>>,
) -> Vec<BenchConfig> {
    let count = drives.len();
    drives
        .iter()
        .enumerate()
        .map(|(i, d)| {
            let key = normal(d);
            let mut c = per_drive_configs
                .and_then(|m| m.get(d).or_else(|| m.iter().find(|(k, _)| normal(k) == key).map(|(_, v)| v)))
                .cloned()
                .unwrap_or_else(|| config.clone());
            c.drive = d.clone();
            c.target = None;
            c.telemetry_dir = config.telemetry_dir.clone();
            c.error_log_dir = config.error_log_dir.clone();
            c.trace_dir = config.trace_dir.clone();
            c.expected_target_identity = expected_identities
                .and_then(|m| m.get(d).or_else(|| m.iter().find(|(k, _)| normal(k) == key).map(|(_, v)| v)))
                .cloned();
            c.label = if count > 1 { format!("{} · {}", c.label, d) } else { c.label.clone() };
            c.group = Some(BenchGroup { id: group_id.to_string(), index: i, drives: drives.to_vec(), parallel });
            c
        })
        .collect()
}

/// Run `config` on every drive. Blocks until all runs are over. Every event comes out wrapped in
/// `BenchEvent::Group` so the caller knows which drive it belongs to.
pub fn run_group(config: BenchConfig, drives: Vec<String>, parallel: bool, stop: Arc<AtomicBool>, emit: Arc<dyn Fn(BenchEvent) + Send + Sync>) -> Result<(), String> {
    run_group_with_overrides(config, drives, parallel, None, None, stop, emit)
}

/// Run a multi-drive group with optional per-drive reviewed target identities and per-drive workload overrides.
pub fn run_group_with_overrides(
    config: BenchConfig,
    drives: Vec<String>,
    parallel: bool,
    expected_identities: Option<BTreeMap<String, String>>,
    per_drive_configs: Option<BTreeMap<String, BenchConfig>>,
    stop: Arc<AtomicBool>,
    emit: Arc<dyn Fn(BenchEvent) + Send + Sync>,
) -> Result<(), String> {
    validate(&config, &drives)?;
    validate_group_identities(&config, &drives, expected_identities.as_ref())?;
    let count = drives.len();
    let id = format!("{:x}", bench::now_ms());
    let members = build_member_configs(
        &config,
        &drives,
        parallel,
        &id,
        expected_identities.as_ref(),
        per_drive_configs.as_ref(),
    );
    let wrap = |i: usize, d: String, emit: Arc<dyn Fn(BenchEvent) + Send + Sync>| move |ev: BenchEvent| emit(BenchEvent::Group { index: i, count, drive: d.clone(), event: Box::new(ev) });
    if parallel && count > 1 {
        let rv = Rendezvous::new(count);
        let mut handles = Vec::new();
        for (i, cfg) in members.into_iter().enumerate() {
            let d = cfg.drive.clone();
            let (cancel, barrier, w) = (stop.clone(), rv.clone(), wrap(i, d, emit.clone()));
            match std::thread::Builder::new().name(format!("mapio-bench-{i}")).spawn(move || bench::run_synced(cfg, cancel, w, Some(barrier))) {
                Ok(h) => handles.push(h),
                Err(e) => {
                    stop.store(true, Ordering::Release);
                    rv.cv.notify_all();
                    for h in handles { let _ = h.join(); }
                    return Err(format!("cannot start group member {i}: {e}"));
                }
            }
        }
        let mut failed = false;
        for h in handles { failed |= h.join().is_err(); }
        if failed { return Err("A benchmark group worker panicked".into()); }
    } else {
        for (i, cfg) in members.into_iter().enumerate() {
            if stop.load(Ordering::Relaxed) { break; }
            let d = cfg.drive.clone();
            bench::run_synced(cfg, stop.clone(), wrap(i, d, emit.clone()), None);
            if i + 1 < count && !stop.load(Ordering::Relaxed) { std::thread::sleep(Duration::from_secs(2)); }
        }
    }
    Ok(())
}

/// Each group member writes its own snapshot under the shared history lock.
pub fn save_terminal(path: &std::path::Path, ev: &BenchEvent) -> Result<(), String> {
    let inner = match ev { BenchEvent::Group { event, .. } => &**event, e => e };
    if let BenchEvent::Done { run } | BenchEvent::Failed { run, .. } | BenchEvent::Stopped { run } = inner {
        if !bench::worth_saving(run) { return Ok(()); }
        if run.journal_file.is_none() && run.storage_fault.is_some() {
            return Err(crate::bench_store::unsaved_run_notice(run.id, "No run ID was reserved"));
        }
        let v = serde_json::to_value(run).map_err(|e| crate::bench_store::unsaved_run_notice(run.id, &e.to_string()))?;
        let store = crate::bench_store::RunStore::new(path.parent().unwrap_or(std::path::Path::new(".")));
        store.put(&v).map_err(|e| crate::bench_store::unsaved_run_notice(run.id, &e.to_string()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn rejects_group_when_one_member_identity_mismatches_with_zero_members_started() {
        let cfg = BenchConfig::default();
        let drives = vec!["C:".to_string(), "Z:".to_string()];
        let mut ids = BTreeMap::new();
        ids.insert("C:".to_string(), "intentionally-wrong-identity".to_string());
        ids.insert("Z:".to_string(), "also-wrong".to_string());
        let emitted = Arc::new(AtomicUsize::new(0));
        let emitted_clone = emitted.clone();
        let res = run_group_with_overrides(
            cfg,
            drives,
            true,
            Some(ids),
            None,
            Arc::new(AtomicBool::new(false)),
            Arc::new(move |_| { emitted_clone.fetch_add(1, Ordering::Relaxed); }),
        );
        assert!(res.is_err(), "group with mismatched identity must fail preflight");
        assert!(res.unwrap_err().contains("no group members were started"));
        assert_eq!(emitted.load(Ordering::Relaxed), 0, "zero members may start when preflight rejects one target");
    }

    #[test]
    #[allow(clippy::field_reassign_with_default)] // set field by field after Default; a literal would hide the layout being set
    fn supports_per_drive_workload_overrides_in_group_plan() {
        let mut base = BenchConfig::default();
        base.label = "Default".into();
        let mut custom = BenchConfig::default();
        custom.label = "Custom D".into();
        custom.size_mb = 2048;
        let mut overrides = BTreeMap::new();
        overrides.insert("D:".to_string(), custom);
        let mut ids = BTreeMap::new();
        ids.insert("C:".to_string(), "id-c".to_string());
        ids.insert("D:".to_string(), "id-d".to_string());
        let members = build_member_configs(&base, &["C:".into(), "D:".into()], true, "grp1", Some(&ids), Some(&overrides));
        assert_eq!(members.len(), 2);
        assert_eq!(members[0].label, "Default · C:");
        assert_eq!(members[0].expected_target_identity.as_deref(), Some("id-c"));
        assert_eq!(members[1].label, "Custom D · D:");
        assert_eq!(members[1].size_mb, 2048);
        assert_eq!(members[1].expected_target_identity.as_deref(), Some("id-d"));
    }

    #[test]
    fn nobody_passes_a_point_before_everyone_arrives() {
        let rv = Rendezvous::new(3);
        let stop = Arc::new(AtomicBool::new(false));
        let arrived = Arc::new(AtomicUsize::new(0));
        let mut hs = Vec::new();
        for i in 0..3u64 {
            let (rv, stop, arrived) = (rv.clone(), stop.clone(), arrived.clone());
            hs.push(std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(60 * i));
                arrived.fetch_add(1, Ordering::SeqCst);
                assert!(rv.wait(7, &stop));
                arrived.load(Ordering::SeqCst)
            }));
        }
        for h in hs { assert_eq!(h.join().unwrap(), 3, "each saw all three arrive before it was released"); }
    }

    #[test]
    fn a_run_that_leaves_releases_the_others() {
        let rv = Rendezvous::new(2);
        let stop = AtomicBool::new(false);
        let rv2 = rv.clone();
        let t = std::thread::spawn(move || { std::thread::sleep(Duration::from_millis(150)); drop(LeaveGuard::new(rv2)); });
        assert!(rv.wait(1, &stop));
        t.join().unwrap();
    }

    #[test]
    fn stop_releases_a_waiter_with_false() {
        let rv = Rendezvous::new(2);
        let stop = Arc::new(AtomicBool::new(false));
        let s2 = stop.clone();
        let t = std::thread::spawn(move || { std::thread::sleep(Duration::from_millis(150)); s2.store(true, Ordering::Relaxed); });
        assert!(!rv.wait(1, &stop));
        t.join().unwrap();
    }

    fn cfg() -> BenchConfig {
        BenchConfig { drive: "x".into(), size_mb: 1, secs: 1, tests: vec![], label: "t".into(), ..Default::default() }
    }

    #[test]
    fn requests_are_checked() {
        assert!(validate(&cfg(), &[]).is_err());
        assert!(validate(&cfg(), &["/a".into(), "/a/".into()]).is_err(), "the same drive twice");
        assert!(validate(&cfg(), &["/a".into(), " ".into()]).is_err());
        let raw = BenchConfig { target: Some(BenchTarget::Physical { disk_number: 1, serial: "S".into() }), ..cfg() };
        assert!(validate(&raw, &["/a".into(), "/b".into()]).is_err(), "raw targets are not allowed in a group");
        assert!(validate(&cfg(), &["/a".into(), "/b".into()]).is_ok());
    }

    fn collect(parallel: bool) -> Vec<(usize, usize, String, bool)> {
        let events = Arc::new(Mutex::new(Vec::new()));
        let e2 = events.clone();
        let emit: Arc<dyn Fn(BenchEvent) + Send + Sync> = Arc::new(move |ev| {
            if let BenchEvent::Group { index, count, drive, event } = ev {
                let terminal = matches!(*event, BenchEvent::Done { .. } | BenchEvent::Failed { .. } | BenchEvent::Stopped { .. });
                e2.lock().unwrap().push((index, count, drive, terminal));
            }
        });
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let r = run_group(cfg(), vec!["/nonexistent-mapio-g1".into(), "/nonexistent-mapio-g2".into()], parallel, Arc::new(AtomicBool::new(false)), emit);
            tx.send(r).unwrap();
        });
        rx.recv_timeout(Duration::from_secs(30)).expect("a group of failing runs finished (no deadlock)").unwrap();
        let mut v = events.lock().unwrap().clone();
        v.sort();
        v
    }

    #[test]
    fn failing_drives_each_end_once_in_both_modes() {
        for parallel in [false, true] {
            let v = collect(parallel);
            let ended: Vec<_> = v.iter().filter(|e| e.3).collect();
            assert_eq!(ended.len(), 2, "one terminal event per drive (parallel={parallel}): {v:?}");
            assert_eq!((ended[0].0, ended[0].1, ended[0].2.as_str()), (0, 2, "/nonexistent-mapio-g1"));
            assert_eq!((ended[1].0, ended[1].1, ended[1].2.as_str()), (1, 2, "/nonexistent-mapio-g2"));
        }
    }
}
