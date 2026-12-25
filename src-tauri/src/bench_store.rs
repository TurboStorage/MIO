//! Bench history storage: a failed or unparsable read never leads to an overwrite,
//! and every save is atomic (temp file + rename). Replaces `bench::load_history` / `bench::save_history` at their
//! call sites in `lib.rs`; the old functions stay in `bench.rs` untouched (that file belongs to another session).
use crate::history_io::{self, Read};
use crate::bench::{DurableOutcome, JournalRecovery, TestResult};
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicUsize;
use std::sync::{Mutex, MutexGuard};

static HISTORY_MUTEX: Mutex<()> = Mutex::new(());

struct HistoryLock {
    _process: MutexGuard<'static, ()>,
    _file: File,
}

/// The saved runs, and whether it is safe to write the file back.
pub struct Loaded {
    pub(crate) runs: Vec<serde_json::Value>,
    /// False when the file exists but could not be read: saving would destroy it. Private: only this module saves.
    safe_to_save: bool,
}

fn stamp() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Reads the history. Missing file: empty and safe. Unreadable file: empty, NOT safe. Text that is not a JSON array
/// (truncated, hand-edited): moved aside as `<name>.corrupt-<ms>` and an empty list is returned, safe to save.
pub fn load(path: &Path) -> Loaded {
    if !history_folder_is_writable(path) {
        return load_read_only(path);
    }
    match lock_history(path) {
        Ok(_lock) => load_unlocked(path),
        Err(_) => load_read_only(path),
    }
}

fn load_unlocked(path: &Path) -> Loaded {
    match history_io::read_text(path) {
        Read::Missing => Loaded { runs: Vec::new(), safe_to_save: true },
        Read::Unreadable(_) => Loaded { runs: Vec::new(), safe_to_save: false },
        Read::Text(t) => match serde_json::from_str::<serde_json::Value>(&t) {
            Ok(serde_json::Value::Array(runs)) => Loaded { runs, safe_to_save: true },
            _ => {
                let kept = history_io::set_aside_corrupt(path, stamp()).is_ok();
                // If the file could not be moved, it is still there: do not overwrite it.
                Loaded { runs: Vec::new(), safe_to_save: kept }
            }
        },
    }
}

fn load_read_only(path: &Path) -> Loaded {
    match history_io::read_text(path) {
        Read::Text(text) => match serde_json::from_str::<serde_json::Value>(&text) {
            Ok(serde_json::Value::Array(runs)) => Loaded { runs, safe_to_save: false },
            _ => Loaded { runs: Vec::new(), safe_to_save: false },
        },
        Read::Missing | Read::Unreadable(_) => Loaded { runs: Vec::new(), safe_to_save: false },
    }
}

fn history_folder_is_writable(path: &Path) -> bool {
    let Some(parent) = path.parent() else { return false };
    #[cfg(all(windows, feature = "gui"))]
    { !crate::settings::is_reparse_point(parent) }
    #[cfg(not(all(windows, feature = "gui")))]
    { !std::fs::symlink_metadata(parent).ok().is_some_and(|m| m.file_type().is_symlink()) }
}

/// True when `p` is a symbolic link or, on Windows with the GUI, any reparse point. Not followed, never written through.
fn is_link_entry(p: &Path) -> bool {
    #[cfg(all(windows, feature = "gui"))]
    {
        crate::settings::is_reparse_point(p)
    }
    #[cfg(not(all(windows, feature = "gui")))]
    {
        std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink())
    }
}

fn lock_history(path: &Path) -> std::io::Result<HistoryLock> {
    let process = HISTORY_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let lock_path = path.with_file_name(format!("{name}.lock"));
    for p in [path, lock_path.as_path()] {
        if is_link_entry(p) {
            return Err(std::io::Error::other(format!("{} is a link; the benchmark history is never written through one", p.display())));
        }
    }
    let file = OpenOptions::new().create(true).read(true).write(true).truncate(false).open(&lock_path).map_err(|e| {
        std::io::Error::new(e.kind(), format!("cannot open {name}.lock at {}: {e}; remove or fix its permissions", lock_path.display()))
    })?;
    file.lock()?;
    Ok(HistoryLock { _process: process, _file: file })
}

/// Runs a read-modify-write operation under one in-process and cross-process history lock.
/// Return `true` from the callback's second tuple item to atomically persist `loaded.runs`.
fn transact<T>(
    path: &Path,
    update: impl FnOnce(&mut Loaded) -> Result<(T, bool), String>,
) -> Result<T, String> {
    if !history_folder_is_writable(path) {
        return Err("benchmark history folder is not writable".into());
    }
    let _lock = lock_history(path).map_err(|e| format!("lock benchmark history: {e}"))?;
    let mut loaded = load_unlocked(path);
    let (result, should_save) = update(&mut loaded)?;
    if should_save {
        if !loaded.safe_to_save {
            return Err("benchmark history is unreadable; it was left untouched".into());
        }
        save_unlocked(path, &loaded.runs).map_err(|e| format!("save benchmark history: {e}"))?;
    }
    Ok(result)
}

/// A finished run that could not be written to the history: the run id and the reason go to stderr, and the same text is
/// returned for the user notice. The run's journal stays on disk and is recovered into the history at the next start.
pub fn unsaved_run_notice(run_id: u64, error: &str) -> String {
    let notice = format!(
        "Run {run_id} could not be saved to the benchmark history: {error}. Its run journal is kept and will be recovered at the next start."
    );
    eprintln!("mapio: {notice}");
    notice
}

/// Adds one completed run without losing concurrent runs saved by another app instance.
pub fn insert_run(path: &Path, run: serde_json::Value) -> Result<(), String> {
    transact(path, |loaded| {
        if !loaded.safe_to_save {
            return Err("benchmark history is unreadable; the run was not saved".into());
        }
        loaded.runs.insert(0, run);
        keep_recent(path, &mut loaded.runs);
        Ok(((), true))
    })
}

/// Removes a run and records a durable tombstone before saving, so journal recovery cannot resurrect it. If the save
/// fails, the run is still in the history, so the tombstone this call wrote is removed under the same lock (a tombstone
/// left behind would hide the run's journal from recovery for good).
pub fn delete_run(path: &Path, id: u64) -> Result<Vec<serde_json::Value>, String> {
    if !history_folder_is_writable(path) {
        return Err("benchmark history folder is not writable".into());
    }
    let _lock = lock_history(path).map_err(|e| format!("lock benchmark history: {e}"))?;
    let mut loaded = load_unlocked(path);
    if !loaded.safe_to_save {
        return Err("benchmark history could not be read safely; nothing was deleted".into());
    }
    let present = loaded.runs.iter().any(|run| run.get("id").and_then(|v| v.as_u64()) == Some(id));
    if !present {
        return Ok(loaded.runs);
    }
    let tombstone = deleted_dir(path).map(|dir| dir.join(format!("{id}.json")));
    let had_tombstone = tombstone.as_ref().is_some_and(|t| t.exists());
    write_delete_tombstone(path, id)?;
    loaded.runs.retain(|run| run.get("id").and_then(|v| v.as_u64()) != Some(id));
    if let Err(e) = save_unlocked(path, &loaded.runs) {
        if !had_tombstone {
            if let Some(t) = tombstone {
                if let Err(undo) = std::fs::remove_file(&t) {
                    if undo.kind() != std::io::ErrorKind::NotFound {
                        eprintln!("mapio: could not remove the deletion tombstone {} after a failed save: {undo}", t.display());
                    }
                }
            }
        }
        return Err(format!("save benchmark history: {e}"));
    }
    Ok(loaded.runs)
}

fn deleted_dir(history: &Path) -> Option<PathBuf> {
    history.parent().map(|p| p.join("bench-deleted"))
}

fn write_delete_tombstone(history: &Path, id: u64) -> Result<(), String> {
    let dir = deleted_dir(history).ok_or_else(|| "benchmark history folder is unavailable".to_string())?;
    if dir.exists() {
        let meta = std::fs::symlink_metadata(&dir).map_err(|e| format!("inspect deletion tombstones: {e}"))?;
        if meta.file_type().is_symlink() {
            return Err("benchmark deletion tombstone folder is a link".into());
        }
    }
    history_io::ensure_dir(&dir).map_err(|e| format!("create deletion tombstones: {e}"))?;
    let text = serde_json::json!({"id": id, "deleted": true}).to_string();
    history_io::save_atomic(&dir.join(format!("{id}.json")), &text)
        .map_err(|e| format!("write deletion tombstone: {e}"))
}

/// IDs of the runs in the run store beside `history` (`bench_runs/<id>.json.zst`).
fn store_ids(history: &Path) -> Result<std::collections::HashSet<u64>, String> {
    let mut ids = std::collections::HashSet::new();
    let Some(dir) = history.parent().map(|p| RunStore::new(p).runs_dir()) else { return Ok(ids) };
    match std::fs::read_dir(&dir) {
        Ok(entries) => for entry in entries {
            let entry = entry.map_err(|e| format!("read the run store: {e}"))?;
            let name = entry.file_name();
            if let Some(id) = name.to_str().and_then(|n| n.strip_suffix(".json.zst")).and_then(|s| s.parse::<u64>().ok()) {
                ids.insert(id);
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {},
        Err(e) => return Err(format!("read the run store: {e}")),
    }
    Ok(ids)
}

fn deleted_ids(history: &Path) -> Result<std::collections::HashSet<u64>, String> {
    let mut ids = std::collections::HashSet::new();
    let Some(dir) = deleted_dir(history) else { return Ok(ids) };
    match std::fs::read_dir(&dir) {
        Ok(entries) => for entry in entries {
            let entry = entry.map_err(|e| format!("read deletion tombstones: {e}"))?;
            if entry.path().extension().and_then(|s| s.to_str()) == Some("json") {
                if let Some(id) = entry.path().file_stem().and_then(|s| s.to_str()).and_then(|s| s.parse::<u64>().ok()) {
                    ids.insert(id);
                }
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {},
        Err(e) => return Err(format!("read deletion tombstones: {e}")),
    }
    Ok(ids)
}

/// Atomic save for tests only: every production write goes through `insert_run`, `delete_run` or `recover_journals`,
/// which do the read-modify-write under the history lock. A data folder that is a link is never written to.
#[cfg(test)]
fn save(path: &Path, runs: &[serde_json::Value]) -> std::io::Result<()> {
    if !history_folder_is_writable(path) {
        return Ok(());
    }
    let _lock = lock_history(path)?;
    save_unlocked(path, runs)
}

fn save_unlocked(path: &Path, runs: &[serde_json::Value]) -> std::io::Result<()> {
    let text = serde_json::to_string(runs).map_err(std::io::Error::other)?;
    history_io::save_atomic(path, &text)?;
    // Logging is never capped: series files are never deleted with the history; a run moved to the
    // archive (`keep_recent`) still names its files.
    Ok(())
}

/// Runs the history list shows when the user's `runs_listed` setting is unset. Older runs are moved to the archive folder
/// (`archive_dir`), never deleted.
pub const DEFAULT_RECENT_RUNS: usize = 200;
/// The runs kept unarchived, from the `runs_listed` setting (0 = keep all, archive none). The app sets it when its settings
/// load or change (`set_recent_runs`); until then it is the default.
static RUNS_LISTED: AtomicUsize = AtomicUsize::new(DEFAULT_RECENT_RUNS);

/// Sets how many runs the history keeps unarchived (`Settings::runs_listed`; 0 keeps every run).
pub fn set_recent_runs(runs_listed: usize) {
    RUNS_LISTED.store(runs_listed, std::sync::atomic::Ordering::Relaxed);
}

/// The folder of archived runs beside the history file, one `<id>.json` per run.
pub fn archive_dir(history: &Path) -> Option<PathBuf> {
    history.parent().map(|p| p.join("bench-archive"))
}

/// Keeps the newest `runs_listed` runs in `runs` (all of them when that setting is 0) and writes every older one to the
/// archive first. A run whose archive
/// write fails stays in the history (it is never dropped), so the list can run past the limit until the write works.
pub fn keep_recent(history: &Path, runs: &mut Vec<serde_json::Value>) {
    let keep = RUNS_LISTED.load(std::sync::atomic::Ordering::Relaxed);
    if keep == 0 || runs.len() <= keep {
        return;
    }
    let Some(dir) = archive_dir(history) else { return };
    let older = runs.split_off(keep);
    if std::fs::create_dir_all(&dir).is_err() {
        runs.extend(older);
        return;
    }
    let mut kept = Vec::new();
    for run in older {
        let id = run.get("id").and_then(|v| v.as_u64()).unwrap_or_else(stamp);
        let ok = serde_json::to_string(&run).ok().is_some_and(|t| history_io::save_atomic(&dir.join(format!("{id}.json")), &t).is_ok());
        if !ok {
            kept.push(run);
        }
    }
    runs.extend(kept);
}

/// Reconcile append-only run journals into the normal result library at startup.
/// A journal with no durable terminal record is retained as an `interrupted` result so a
/// crash cannot make the run disappear. The journal itself remains the source of truth for
/// recovery and is never rewritten or deleted here.
pub fn recover_journals(history: &Path, journal_root: &Path) -> Result<Vec<String>, String> {
    if !journal_root.try_exists().map_err(|e| format!("check journal folder: {e}"))? {
        return Ok(Vec::new());
    }
    // Journal reads happen outside the history lock: journals are never rewritten or deleted here.
    let store = RunStore::new(history.parent().ok_or("missing history parent")?);
    let mut skip = deleted_ids(history)?;
    // Only terminal, indexed snapshots with known matching content can skip replay.
    for row in store.try_list().unwrap_or_else(|e| { eprintln!("cannot use history index for recovery: {e}"); Vec::new() }) {
        if matches!(row["status"].as_str(), Some("completed" | "stopped" | "refused")) && row["storage_fault"].is_null() {
            if let Some(id) = run_id(&row) { skip.insert(id); }
        }
    }
    let recovered = crate::bench::run_journal::recover_selected(journal_root, &skip)?;
    transact(history, |loaded| {
        if !loaded.safe_to_save {
            return Err("benchmark history is unreadable; durable journals were left untouched".into());
        }
        let mut existing: std::collections::HashSet<u64> = loaded.runs.iter().filter_map(|v| v.get("id").and_then(|v| v.as_u64())).collect();
        // Deleted runs leave a tombstone, so a journal of a deleted run is never imported again.
        let deleted = deleted_ids(history)?;
        existing.extend(deleted.iter().copied());
        // Runs already in the run store (bench_runs/<id>.json.zst). The store's migrate_legacy moves bench.json aside after
        // each import, so without these every startup re-imported every journal into a new bench.json, which the store then
        // froze as another bench.json.migrated-<time> copy (113 copies, 967 MB in one data folder by 2026-12-14), a cost
        // that grew with every run.
        let stored = store_ids(history)?;
        existing.extend(stored.iter().copied());
        // History is deliberately bounded, while journals are retained. Archived IDs must also count as
        // already imported or each startup would resurrect an old run and rotate the archive again.
        if let Some(archive) = archive_dir(history) {
            match std::fs::read_dir(&archive) {
                Ok(entries) => {
                    for entry in entries {
                        let entry = entry.map_err(|e| format!("read benchmark archive: {e}"))?;
                        if entry.path().extension().and_then(|s| s.to_str()) == Some("json") {
                            if let Some(id) = entry.path().file_stem().and_then(|s| s.to_str()).and_then(|s| s.parse::<u64>().ok()) {
                                existing.insert(id);
                            }
                        }
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("read benchmark archive: {e}")),
            }
        }
        let mut messages = Vec::new();
        let mut changed = false;
        for journal in recovered {
            if deleted.contains(&journal.id) { continue; }
            if stored.contains(&journal.id) {
                let mut old = match store.get_unlocked(journal.id) {
                    Ok(Some(old)) => old,
                    Err(_) if !store.run_path(journal.id).try_exists().map_err(|e| e.to_string())? => {
                        store.put_unlocked(&recovered_run_value(&journal)).map_err(|e| e.to_string())?;
                        messages.push(format!("restored damaged run {}", journal.id));
                        continue;
                    }
                    Err(e) => { messages.push(e); continue; }
                    Ok(None) => continue,
                };
                let stale = matches!(old["status"].as_str(), Some("running" | "crashed")) || !old["storage_fault"].is_null();
                let mut changed = false;
                if stale {
                    let fresh = recovered_run_value(&journal);
                    for key in ["status", "error", "durable_outcome", "journal_file", "journal_recovered", "journal_torn_tail_ignored", "phase_steps", "row_plan", "pts", "results"] {
                        if key == "results" && old[key].as_array().map_or(0, Vec::len) > fresh[key].as_array().map_or(0, Vec::len) { continue; }
                        if fresh.get(key).is_some() && old[key] != fresh[key] { old[key] = fresh[key].clone(); changed = true; }
                    }
                } else if journal.outcome == DurableOutcome::Failed {
                    changed = reconcile_failed_run(&mut old, &journal);
                }
                if changed {
                    store.put_unlocked(&old).map_err(|e| e.to_string())?;
                    messages.push(format!("reconciled run {} with its durable journal", journal.id));
                }
                continue;
            }
            if existing.contains(&journal.id) {
                if journal.outcome == DurableOutcome::Failed {
                    if let Some(run) = loaded.runs.iter_mut().find(|run| run.get("id").and_then(|v| v.as_u64()) == Some(journal.id)) {
                        if reconcile_failed_run(run, &journal) {
                            changed = true;
                            messages.push(format!("recovered missing measured passes for failed run {}", journal.id));
                        }
                    }
                }
                continue;
            }
            existing.insert(journal.id);
            let run = recovered_run_value(&journal);
            changed = true;
            loaded.runs.insert(0, run);
            messages.push(format!("recovered durable run {} as {}{}", journal.id, outcome_name(journal.outcome), if journal.torn_tail_ignored { " (torn tail ignored)" } else { "" }));
        }
        if changed {
            keep_recent(history, &mut loaded.runs);
        }
        Ok((messages, changed))
    })
}

fn outcome_name(outcome: DurableOutcome) -> &'static str {
    match outcome {
        DurableOutcome::Unknown => "unknown",
        DurableOutcome::Complete => "completed",
        DurableOutcome::Partial => "stopped",
        DurableOutcome::Interrupted => "interrupted",
        DurableOutcome::Failed => "failed",
    }
}

fn recovered_run_value(journal: &JournalRecovery) -> serde_json::Value {
    let status = outcome_name(journal.outcome);
    let mut error = journal.error.clone();
    if journal.torn_tail_ignored {
        let note = "the final journal record was incomplete and was ignored";
        error = Some(match error {
            Some(existing) => format!("{existing}; {note}"),
            None => note.into(),
        });
    }
    let mut value = serde_json::json!({
        "format_version": 2,
        "id": journal.id,
        "durable_outcome": journal.outcome,
        "journal_file": journal.path,
        "label": journal.label,
        "drive": journal.drive,
        "when": journal.started_ms,
        "size_mb": journal.settings.get("size_mb").and_then(|v| v.as_u64()).unwrap_or(0),
        "secs": journal.settings.get("secs").and_then(|v| v.as_u64()).unwrap_or(0),
        "unbuffered": journal.settings.get("unbuffered").and_then(|v| v.as_bool()).unwrap_or(false),
        "write_through": journal.settings.get("write_through").and_then(|v| v.as_bool()).unwrap_or(false),
        "warmup": journal.settings.get("warmup").and_then(|v| v.as_bool()).unwrap_or(false),
        "repeat": journal.settings.get("repeat").and_then(|v| v.as_u64()).unwrap_or(1),
        "pattern": journal.settings.get("pattern").and_then(|v| v.as_str()).unwrap_or("random"),
        "status": status,
        "error": error,
        "storage_fault": serde_json::Value::Null,
        "results": recovered_rows(journal),
        "journal_recovered": true,
        "journal_torn_tail_ignored": journal.torn_tail_ignored,
    });
    if let Some(report) = &journal.pts { value["pts"] = report.clone(); }
    // The phase rows (including a step that was interrupted) and the planned row order are kept.
    if !journal.phase_steps.is_empty() {
        value["phase_steps"] = serde_json::to_value(&journal.phase_steps).unwrap_or(serde_json::Value::Null);
    }
    if !journal.row_plan.is_empty() {
        value["row_plan"] = serde_json::to_value(&journal.row_plan).unwrap_or(serde_json::Value::Null);
    }
    value
}

/// A pass is journaled before its enclosing row. When a process stops between those durable records, surface every
/// measured checkpoint that the saved rows do not already contain. Keep it as its own result because a crash can leave
/// an incomplete set of passes, which cannot be combined into the same headline as a finished row.
fn recovered_rows(journal: &JournalRecovery) -> Vec<TestResult> {
    let mut rows: Vec<(usize, TestResult)> = journal.rows.iter().enumerate()
        .map(|(order, (_, row))| (journal.row_sequences.get(order).copied().unwrap_or(order), row.clone()))
        .collect();
    for (_, pass, sequence, mut result) in missing_measured_passes(journal) {
        result.name = format!("{} (recovered pass {}, checkpoint {})", result.name, pass, sequence);
        rows.push((sequence, result));
    }
    rows.sort_by_key(|(sequence, _)| *sequence);
    rows.into_iter().map(|(_, row)| row).collect()
}

/// Adds durable measured checkpoints that were written after a failed run's last saved row.
/// The per-run checkpoint keys make repeated startup recovery a no-op.
fn reconcile_failed_run(run: &mut serde_json::Value, journal: &JournalRecovery) -> bool {
    if run.get("status").and_then(|v| v.as_str()) != Some("failed") {
        return false;
    }
    if !run.get("results").is_some_and(serde_json::Value::is_array) {
        return false;
    }
    let mut markers = run.get("journal_recovered_checkpoints")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mut additions = Vec::new();
    for (index, pass, sequence, result) in missing_measured_passes(journal) {
        let key = format!("{index}:{sequence}");
        if markers.iter().any(|item| item.as_str() == Some(&key)) {
            continue;
        }
        let mut value = serde_json::to_value(result).unwrap_or(serde_json::Value::Null);
        if let Some(obj) = value.as_object_mut() {
            obj.insert("name".into(), serde_json::Value::String(format!("{} (recovered pass {pass}, checkpoint {sequence})", obj.get("name").and_then(|v| v.as_str()).unwrap_or("benchmark"))));
        }
        markers.push(serde_json::Value::String(key));
        additions.push(value);
    }
    // Phase steps: a saved failed run that has none gets the journal's, once. A saved run keeps
    // the phase rows it was saved with.
    let add_phases = !journal.phase_steps.is_empty() && run.get("phase_steps").is_none();
    if additions.is_empty() && !add_phases {
        return false;
    }
    // The checkpoint results and their markers change only when there are checkpoints to add (a phase-only update leaves the saved shape alone).
    if !additions.is_empty() {
        run["results"].as_array_mut().unwrap().extend(additions);
        run["journal_recovered_checkpoints"] = serde_json::Value::Array(markers);
    }
    if add_phases {
        run["phase_steps"] = serde_json::to_value(&journal.phase_steps).unwrap_or(serde_json::Value::Null);
    }
    true
}

fn missing_measured_passes(journal: &JournalRecovery) -> Vec<(usize, u32, usize, TestResult)> {
    let mut represented = std::collections::HashSet::<usize>::new();
    for (row_order, (index, row)) in journal.rows.iter().enumerate() {
        let row_sequence = journal.row_sequences.get(row_order).copied().unwrap_or(usize::MAX);
        let count = row.passes as usize + usize::from(row.warmup_mbps.is_some());
        let mut preceding: Vec<&crate::bench::JournalPass> = journal.passes.iter()
            .filter(|pass| pass.index == *index && pass.sequence < row_sequence)
            .collect();
        preceding.sort_by_key(|pass| pass.sequence);
        represented.extend(preceding.into_iter().rev().take(count).map(|pass| pass.sequence));
    }
    let mut passes: Vec<_> = journal.passes.iter().collect();
    passes.sort_by_key(|pass| pass.sequence);
    passes.into_iter()
        .filter(|pass| !pass.warmup && !represented.contains(&pass.sequence))
        .map(|pass| (pass.index, pass.pass, pass.sequence, pass.result.clone()))
        .collect()
}

/// the folder of the drive telemetry series files, beside the history file.
pub fn telemetry_dir(history: &Path) -> Option<PathBuf> {
    history.parent().map(|p| p.join("bench-telemetry"))
}

// ------------------------------------------------------------------------------------------------------------------
// Schema v3 per-run store. One zstd-compressed JSON file per run in `<data>/bench_runs/<id>.json.zst`, a rebuildable
// summary index `<data>/bench_index.json`, and a crash-safe lifecycle (`running` -> final status).
// ------------------------------------------------------------------------------------------------------------------
use serde_json::{json, Value};

const ZSTD_LEVEL: i32 = 3;

const SUMMARY_KEYS: [&str; 22] = [
    "storage_fault", "id", "label", "drive", "when", "size_mb", "secs", "status", "error", "schema_version", "legacy_downsampled",
    "app_version", "drive_model", "drive_serial_hash", "disk_left_offline", "disk_hold_format", "disk_hold_sanitize",
    "total_bytes_r", "total_bytes_w", "headline_policy", "repeat", "write_through",
];

pub fn summarize(run: &Value) -> Value {
    let mut m = serde_json::Map::new();
    for k in SUMMARY_KEYS {
        if let Some(v) = run.get(k) {
            m.insert(k.to_string(), v.clone());
        }
    }
    let n = run.get("results").and_then(|r| r.as_array()).map_or(0, |a| a.len());
    m.insert("n_results".into(), json!(n));
    Value::Object(m)
}

fn run_id(run: &Value) -> Option<u64> {
    run.get("id").and_then(|v| v.as_u64())
}

// A zstd skippable frame precedes the JSON frame, so existing zstd readers
// still see exactly the old JSON document. Integers are little endian.
const STORE_MAGIC: [u8; 4] = 0x184D2A50u32.to_le_bytes();
const STORE_HEADER: usize = 32;

fn validate_run(run: &Value, id: u64) -> std::io::Result<()> {
    if run_id(run) != Some(id) || run.get("results").is_some_and(|v| !v.is_array()) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "wrong run identity or invalid results"));
    }
    for (key, max) in [("schema_version", 3), ("format_version", u64::from(crate::bench::RESULT_FORMAT_VERSION))] {
        if run.get(key).is_some_and(|v| v.as_u64().is_none_or(|v| v > max)) {
            return Err(std::io::Error::new(std::io::ErrorKind::Unsupported, format!("unsupported {key}")));
        }
    }
    Ok(())
}

fn read_snapshot(file: std::fs::File, id: u64) -> std::io::Result<Value> {
    use std::io::{Read, Error, ErrorKind};
    let corrupt = |s: &str| Error::new(ErrorKind::InvalidData, s.to_owned());
    let mut input = std::io::BufReader::new(file);
    let mut header = [0u8; STORE_HEADER];
    input.read_exact(&mut header[..4])?;
    let framed = header[..4] == STORE_MAGIC;
    let room = crate::bench::storage_memory().unwrap_or(isize::MAX as u64);
    let (limit, crc) = if framed {
        input.read_exact(&mut header[4..])?;
        if header[4..8] != 24u32.to_le_bytes() || header[8..12] != 1u32.to_le_bytes() {
            return Err(Error::new(ErrorKind::Unsupported, "unsupported run envelope"));
        }
        if header[12..20] != id.to_le_bytes() { return Err(corrupt("snapshot identity mismatch")); }
        let len = u64::from_le_bytes(header[20..28].try_into().unwrap());
        if len > room { return Err(Error::new(ErrorKind::OutOfMemory, "run exceeds available memory")); }
        (len, Some(u32::from_le_bytes(header[28..32].try_into().unwrap())))
    } else { (room, None) };
    if framed { input.read_exact(&mut header[..4])?; }
    if header[..4] != [0x28, 0xb5, 0x2f, 0xfd] { return Err(corrupt("invalid zstd frame")); }
    input.seek_relative(-4)?;
    let mut decoder = zstd::stream::read::Decoder::with_buffer(input)?;
    let mut data = Vec::new();
    let mut chunk = [0u8; 16384];
    loop {
        let n = decoder.read(&mut chunk)?;
        if n == 0 { break; }
        if n as u64 > limit - data.len() as u64 {
            return Err(if framed { corrupt("run exceeds declared length") } else { Error::new(ErrorKind::OutOfMemory, "legacy run exceeds available memory") });
        }
        data.try_reserve(n).map_err(|e| Error::new(ErrorKind::OutOfMemory, e))?;
        data.extend_from_slice(&chunk[..n]);
    }
    if crc.is_some_and(|crc| data.len() as u64 != limit || crate::bench::storage_crc(&data) != crc) {
        return Err(corrupt("snapshot checksum or length mismatch"));
    }
    let run = serde_json::from_slice(&data).map_err(|e| Error::new(ErrorKind::InvalidData, e))?;
    validate_run(&run, id)?;
    Ok(run)
}

pub struct RunStore {
    dir: PathBuf,
}

impl RunStore {
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        RunStore { dir: data_dir.into() }
    }
    pub fn runs_dir(&self) -> PathBuf {
        self.dir.join("bench_runs")
    }
    pub fn index_path(&self) -> PathBuf {
        self.dir.join("bench_index.json")
    }
    pub fn legacy_path(&self) -> PathBuf {
        self.dir.join("bench.json")
    }
    fn run_path(&self, id: u64) -> PathBuf {
        self.runs_dir().join(format!("{id}.json.zst"))
    }
    fn writable(&self) -> bool {
        !is_link_entry(&self.dir) && !is_link_entry(&self.runs_dir())
    }

    fn store_lock(&self) -> std::io::Result<HistoryLock> {
        if !self.writable() { return Err(std::io::Error::other("history folder is a link")); }
        history_io::ensure_dir(&self.dir)?;
        lock_history(&self.legacy_path())
    }

    fn deleted(&self, id: u64) -> std::io::Result<bool> {
        self.dir.join("bench-deleted").join(format!("{id}.json")).try_exists()
    }

    pub fn put(&self, run: &Value) -> std::io::Result<()> {
        let _lock = self.store_lock()?;
        self.put_unlocked(run)
    }

    fn put_unlocked(&self, run: &Value) -> std::io::Result<()> {
        let id = run_id(run).ok_or_else(|| std::io::Error::other("run has no numeric id"))?;
        validate_run(run, id)?;
        if self.deleted(id)? { return Err(std::io::Error::other("this run was deleted")); }
        if let Some(previous) = self.get_unlocked(id).map_err(std::io::Error::other)? {
            for key in ["when", "drive", "journal_file"] {
                if !previous[key].is_null() && !run[key].is_null() && previous[key] != run[key] {
                    return Err(std::io::Error::other(format!("run {id} identity collision ({key})")));
                }
            }
        }
        history_io::ensure_dir(&self.runs_dir())?;
        let json = serde_json::to_vec(run).map_err(std::io::Error::other)?;
        let mut z = Vec::new();
        z.extend_from_slice(&STORE_MAGIC);
        z.extend_from_slice(&24u32.to_le_bytes());
        z.extend_from_slice(&1u32.to_le_bytes());
        z.extend_from_slice(&id.to_le_bytes());
        z.extend_from_slice(&(json.len() as u64).to_le_bytes());
        z.extend_from_slice(&crate::bench::storage_crc(&json).to_le_bytes());
        zstd::stream::copy_encode(&json[..], &mut z, ZSTD_LEVEL)?;
        history_io::save_atomic_bytes(&self.run_path(id), &z)?;
        self.index_upsert(self.summary(run, id)?)
    }

    pub fn get(&self, id: u64) -> Result<Option<Value>, String> {
        let _lock = self.store_lock().map_err(|e| e.to_string())?;
        self.get_unlocked(id)
    }

    fn get_unlocked(&self, id: u64) -> Result<Option<Value>, String> {
        if self.deleted(id).map_err(|e| e.to_string())? { return Ok(None); }
        let p = self.run_path(id);
        let file = match std::fs::File::open(&p) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("run {id} could not be read: {e}")),
        };
        match read_snapshot(file, id) {
            Ok(v) => Ok(Some(v)),
            Err(e) => {
                use std::io::ErrorKind::*;
                if matches!(e.kind(), InvalidData | UnexpectedEof) {
                    let kept = history_io::set_aside_corrupt(&p, stamp()).map_err(|why| format!("run {id}: {e}, cannot quarantine: {why}"))?;
                    return Err(format!("run {id}: {e}, kept at {}", kept.display()));
                }
                Err(format!("cannot load run {id}: {e}"))
            }
        }
    }

    fn ids_on_disk(&self) -> std::io::Result<Vec<u64>> {
        let rd = match std::fs::read_dir(self.runs_dir()) {
            Ok(rd) => rd,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let mut v = Vec::new();
        for entry in rd {
            if let Some(id) = entry?.file_name().to_string_lossy().strip_suffix(".json.zst").and_then(|s| s.parse().ok()) {
                if !self.deleted(id)? { v.push(id); }
            }
        }
        v.sort_unstable();
        Ok(v)
    }

    fn generation(&self, id: u64) -> std::io::Result<Value> {
        use std::io::Read;
        let mut file = std::fs::File::open(self.run_path(id))?;
        let meta = file.metadata()?;
        let mut buf = [0; STORE_HEADER];
        let n = meta.len().min(STORE_HEADER as u64) as usize;
        file.read_exact(&mut buf[..n])?;
        Ok(json!(format!("{}:{:?}:{}", meta.len(), meta.modified()?, crate::bench::storage_crc(&buf[..n]))))
    }

    fn summary(&self, run: &Value, id: u64) -> std::io::Result<Value> {
        let mut row = summarize(run);
        row["_generation"] = self.generation(id)?;
        Ok(row)
    }

    fn read_index(&self) -> Option<Vec<Value>> {
        match history_io::read_text(&self.index_path()) {
            Read::Text(t) => serde_json::from_str::<Value>(&t).ok().and_then(|v| match v {
                Value::Array(a) => Some(a),
                _ => None,
            }),
            _ => None,
        }
    }

    fn write_index(&self, mut rows: Vec<Value>) -> std::io::Result<()> {
        rows.sort_by_key(|a| std::cmp::Reverse(run_id(a)));
        let text = serde_json::to_string(&rows).map_err(std::io::Error::other)?;
        history_io::save_atomic(&self.index_path(), &text)
    }

    fn index_upsert(&self, row: Value) -> std::io::Result<()> {
        let mut rows = match self.read_index() {
            Some(r) => r,
            None => return self.rebuild_index().map(|_| ()),
        };
        let id = run_id(&row);
        rows.retain(|r| run_id(r) != id);
        rows.push(row);
        self.write_index(rows)
    }

    fn rebuild_index(&self) -> std::io::Result<Vec<Value>> {
        let mut rows = Vec::new();
        for id in self.ids_on_disk()? {
            let run = self.get_unlocked(id).map_err(std::io::Error::other)?.ok_or_else(|| std::io::Error::other("missing snapshot"))?;
            rows.push(self.summary(&run, id)?);
        }
        if !rows.is_empty() || self.index_path().exists() { self.write_index(rows.clone())?; }
        rows.reverse();
        Ok(rows)
    }

    pub fn try_list(&self) -> std::io::Result<Vec<Value>> {
        let _lock = self.store_lock()?;
        self.list_unlocked()
    }

    fn list_unlocked(&self) -> std::io::Result<Vec<Value>> {
        let disk = self.ids_on_disk()?;
        if let Some(mut rows) = self.read_index() {
            rows.sort_by_key(run_id);
            let mut valid = rows.len() == disk.len();
            for (&id, row) in disk.iter().zip(&rows) {
                if run_id(row) != Some(id) || row["_generation"] != self.generation(id)? { valid = false; break; }
            }
            if valid { rows.reverse(); return Ok(rows); }
        }
        self.rebuild_index()
    }

    #[cfg(test)]
    pub fn list(&self) -> Vec<Value> { self.try_list().unwrap() }

    pub fn page(&self, before: Option<u64>, count: usize) -> Result<Vec<Value>, String> {
        let _lock = self.store_lock().map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for id in self.ids_on_disk().map_err(|e| e.to_string())?.into_iter().rev().filter(|id| before.is_none_or(|b| *id < b)).take(count) {
            if let Some(run) = self.get_unlocked(id)? { out.push(run); }
        }
        Ok(out)
    }

    pub fn delete(&self, id: u64) -> std::io::Result<()> {
        let _lock = self.store_lock()?;
        let p = self.run_path(id);
        if !p.try_exists()? { return Ok(()); }
        write_delete_tombstone(&self.legacy_path(), id).map_err(std::io::Error::other)?;
        std::fs::remove_file(&p)?;
        history_io::sync_parent(&p)?;
        if let Some(mut rows) = self.read_index() {
            rows.retain(|r| run_id(r) != Some(id));
            self.write_index(rows)?;
        }
        Ok(())
    }

    pub fn sweep_crashed(&self) -> usize {
        self.try_sweep_crashed().unwrap_or_else(|e| {
            eprintln!("history crash scan failed: {e}");
            0
        })
    }

    fn try_sweep_crashed(&self) -> std::io::Result<usize> {
        let _lock = self.store_lock()?;
        let mut n = 0;
        for row in self.list_unlocked()? {
            if row["status"] != "running" { continue; }
            let Some(id) = run_id(&row) else { continue };
            // A second instance can start while another writer still holds its journal.
            let path = self.dir.join("run-journals").join(format!("run-{id}.jsonl"));
            let _journal = match std::fs::File::open(path) {
                Ok(f) => match f.try_lock_shared() {
                    Ok(()) => Some(f),
                    Err(std::fs::TryLockError::WouldBlock) => continue,
                    Err(std::fs::TryLockError::Error(e)) => return Err(e),
                },
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(e),
            };
            let Some(mut run) = self.get_unlocked(id).map_err(std::io::Error::other)? else { continue };
            if run["status"] != "running" { continue; }
            run["status"] = json!("crashed");
            if run["error"].is_null() {
                run["error"] = json!("MapIO stopped before this run finished; the tests below were saved as they completed.");
            }
            self.put_unlocked(&run)?;
            n += 1;
        }
        Ok(n)
    }

    pub fn migrate_legacy(&self) -> Migration {
        let failure = |e: std::io::Error| Migration { error: Some(format!("migrate bench.json: {e}")), ..Default::default() };
        let legacy = self.legacy_path();
        let _lock = match self.store_lock() {
            Ok(lock) => lock,
            Err(e) => return failure(e),
        };
        let loaded = load_unlocked(&legacy);
        match legacy.try_exists() {
            Ok(false) => return Migration::default(),
            Err(e) => return failure(e),
            Ok(true) => (),
        }
        if !loaded.safe_to_save {
            return Migration { error: Some("bench.json exists but could not be read; left untouched".into()), ..Default::default() };
        }
        if !self.writable() {
            return Migration { error: Some("data folder is a link; nothing migrated".into()), ..Default::default() };
        }
        let mut m = Migration::default();
        for mut run in loaded.runs {
            let Some(id) = run_id(&run) else {
                m.skipped += 1;
                continue;
            };
            match (self.deleted(id), self.run_path(id).try_exists()) {
                (Err(e), _) | (_, Err(e)) => { m.error = Some(format!("run {id}: {e}")); return m; }
                (Ok(true), _) => { m.skipped += 1; continue; }
                (_, Ok(true)) => { m.already += 1; continue; }
                _ => (),
            }
            if run.get("schema_version").and_then(|v| v.as_u64()).unwrap_or(0) < 3 {
                run["legacy_downsampled"] = json!(true);
                run["schema_version"] = json!(3);
            }
            if let Err(e) = self.put_unlocked(&run) {
                m.error = Some(format!("run {id}: {e}"));
                return m;
            }
            m.migrated += 1;
        }
        let frozen = {
            let mut p = legacy.clone();
            p.set_file_name(format!("bench.json.migrated-{}", stamp()));
            p
        };
        match std::fs::rename(&legacy, &frozen).and_then(|_| history_io::sync_parent(&frozen)) {
            Ok(()) => m.frozen_as = Some(frozen),
            Err(e) => m.error = Some(format!("could not freeze bench.json: {e}")),
        }
        m
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct Migration {
    pub migrated: usize,
    pub already: usize,
    pub skipped: usize,
    pub frozen_as: Option<PathBuf>,
    pub error: Option<String>,
}

pub struct RunWriter {
    id: u64,
    when: u64,
    header: Value,
    results: Vec<Value>,
}

impl RunWriter {
    fn snapshot(&self, status: &str) -> Value {
        let mut v = self.header.clone();
        v["id"] = json!(self.id);
        v["when"] = json!(self.when);
        v["status"] = json!(status);
        v["results"] = Value::Array(self.results.clone());
        v
    }
}

pub fn record(store: &RunStore, slot: &parking_lot::Mutex<Option<RunWriter>>, ev: &crate::bench::BenchEvent) -> Result<(), String> {
    use crate::bench::BenchEvent as E;
    let mut g = slot.lock();
    match ev {
        E::Begin { run } => {
            {
                let v = serde_json::to_value(run).map_err(|e| e.to_string())?;
                let w = RunWriter { id: run_id(&v).unwrap_or(0), when: v.get("when").and_then(|x| x.as_u64()).unwrap_or(0), header: v, results: Vec::new() };
                let written = store.put(&w.snapshot("running"));
                *g = Some(w);
                written.map_err(|e| e.to_string())?;
            }
        }
        E::Result { result, .. } => {
            if let Some(w) = g.as_mut() {
                let v = serde_json::to_value(result).map_err(|e| e.to_string())?;
                w.results.push(v);
                store.put(&w.snapshot("running")).map_err(|e| e.to_string())?;
            }
        }
        E::Done { run } | E::Failed { run, .. } | E::Stopped { run } => {
            if run.journal_file.is_none() && run.storage_fault.is_some() { return Err("No run ID was reserved".into()); }
            let mut v = serde_json::to_value(run).map_err(|e| e.to_string())?;
            let status = match ev {
                E::Done { .. } => "completed",
                E::Stopped { .. } => "stopped",
                _ if run.results.is_empty() && run.total_bytes_r == 0 && run.total_bytes_w == 0 => "refused",
                _ => "failed",
            };
            if let Some(w) = g.take() {
                v["id"] = json!(w.id);
                v["when"] = json!(w.when);
            }
            v["status"] = json!(status);
            store.put(&v).map_err(|e| e.to_string())?;
        }
        _ => {}
    }
    Ok(())
}

/// Attaches a storage persistence fault onto terminal benchmark events (including inside
/// `BenchEvent::Group`) when emitting to the UI after persistence failed.
pub fn attach_save_fault(ev: &mut crate::bench::BenchEvent, fault: &str) {
    match ev {
        crate::bench::BenchEvent::Group { event, .. } => attach_save_fault(event, fault),
        crate::bench::BenchEvent::Done { run }
        | crate::bench::BenchEvent::Failed { run, .. }
        | crate::bench::BenchEvent::Stopped { run } => {
            if run.storage_fault.is_none() {
                run.storage_fault = Some(fault.to_string());
            }
        }
        _ => {}
    }
}

pub struct Recorder {
    pub store: RunStore,
    slot: parking_lot::Mutex<Option<RunWriter>>,
}
impl Recorder {
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Recorder { store: RunStore::new(data_dir), slot: parking_lot::Mutex::new(None) }
    }
    pub fn on_event(&self, ev: &crate::bench::BenchEvent) -> Result<(), String> {
        record(&self.store, &self.slot, ev)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn dir(tag: &str) -> std::path::PathBuf {
        let d = crate::bench::test_root().join(format!("mapio-bstore-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }
    #[test]
    fn journal_beats_running_snapshot_and_gui_delete_survives_restart() {
        let d = dir("snapshot-reconcile");
        let store = RunStore::new(&d);
        let journals = d.join("run-journals");
        std::fs::create_dir_all(&journals).unwrap();
        std::fs::write(journals.join("run-77.jsonl"), b"{\"kind\":\"started\",\"id\":77,\"started_ms\":123,\"drive\":\"fixture\",\"label\":\"fixture\",\"seed\":null,\"settings\":{}}\n{\"kind\":\"terminal\",\"outcome\":\"complete\",\"ended_ms\":456,\"error\":null}\n").unwrap();
        store.put(&json!({"id":77,"status":"running","when":123})).unwrap();
        let history = d.join("bench.json");
        recover_journals(&history, &journals).unwrap();
        assert_eq!(store.get(77).unwrap().unwrap()["durable_outcome"], "complete");
        store.delete(77).unwrap();
        assert!(recover_journals(&history, &journals).unwrap().is_empty());
        assert!(store.get(77).unwrap().is_none());
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn swapped_snapshots_are_refused_and_index_rechecks_contents() {
        let d = dir("swapped");
        let store = RunStore::new(&d);
        store.put(&json!({"id":71,"status":"running"})).unwrap();
        let saved = std::fs::read(store.index_path()).unwrap();
        store.put(&json!({"id":71,"status":"completed"})).unwrap();
        std::fs::write(store.index_path(), saved).unwrap();
        assert_eq!(store.list()[0]["status"], "completed");
        std::fs::copy(store.run_path(71), store.run_path(72)).unwrap();
        assert!(store.get(72).is_err());
        std::fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn unframed_runs_load_and_unknown_versions_are_left_intact() {
        let d = dir("envelopes");
        let s = RunStore::new(&d);
        std::fs::create_dir_all(s.runs_dir()).unwrap();
        let run = v3_run(12, "completed", 2);
        let legacy = zstd::encode_all(serde_json::to_vec(&run).unwrap().as_slice(), 1).unwrap();
        std::fs::write(s.run_path(12), legacy).unwrap();
        assert_eq!(s.get(12).unwrap().unwrap(), run);
        s.put(&run).unwrap();
        let mut bytes = std::fs::read(s.run_path(12)).unwrap();
        bytes[8] = 2;
        std::fs::write(s.run_path(12), &bytes).unwrap();
        assert!(s.get(12).unwrap_err().contains("unsupported"));
        assert_eq!(std::fs::read(s.run_path(12)).unwrap(), bytes);
        bytes[8] = 1;
        bytes[28] ^= 1;
        std::fs::write(s.run_path(12), &bytes).unwrap();
        assert!(s.get(12).unwrap_err().contains("checksum"));
        assert!(!s.run_path(12).exists());
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn missing_file_is_empty_and_safe_then_round_trips() {
        let d = dir("a");
        let p = d.join("bench.json");
        let l = load(&p);
        assert!(l.runs.is_empty() && l.safe_to_save);
        save(&p, &[serde_json::json!({"id": 1}), serde_json::json!({"id": 2})]).unwrap();
        let l = load(&p);
        assert!(l.safe_to_save && l.runs.len() == 2 && l.runs[1]["id"] == 2);
        let _ = std::fs::remove_dir_all(&d);
    }
    #[test]
    fn a_truncated_file_is_kept_aside_and_the_next_save_does_not_destroy_it() {
        let d = dir("b");
        let p = d.join("bench.json");
        std::fs::write(&p, "[{\"id\":1},{\"id\":2").unwrap();
        let l = load(&p);
        assert!(l.runs.is_empty() && l.safe_to_save);
        assert!(!p.exists(), "moved aside");
        let kept: Vec<_> = std::fs::read_dir(&d).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().contains(".corrupt-")).collect();
        assert_eq!(kept.len(), 1);
        save(&p, &[serde_json::json!({"id": 3})]).unwrap();
        assert_eq!(std::fs::read_to_string(kept[0].path()).unwrap(), "[{\"id\":1},{\"id\":2", "the old text survives the new save");
        let _ = std::fs::remove_dir_all(&d);
    }
    #[test]
    fn valid_json_that_is_not_an_array_counts_as_corrupt() {
        let d = dir("c");
        let p = d.join("bench.json");
        std::fs::write(&p, "{\"runs\": []}").unwrap();
        assert!(load(&p).runs.is_empty());
        assert!(!p.exists());
        let _ = std::fs::remove_dir_all(&d);
    }
    #[test]
    fn an_unreadable_path_is_not_safe_to_save() {
        let d = dir("d");
        // A directory where the file should be: reading it fails with something other than NotFound.
        let p = d.join("bench.json");
        std::fs::create_dir(&p).unwrap();
        let l = load(&p);
        assert!(l.runs.is_empty() && !l.safe_to_save);
        let _ = std::fs::remove_dir_all(&d);
    }
    #[test]
    fn a_save_never_removes_series_files_and_older_runs_go_to_the_archive() {
        let d = dir("e");
        let p = d.join("bench.json");
        let tel = telemetry_dir(&p).unwrap();
        assert_eq!(tel, d.join("bench-telemetry"));
        std::fs::create_dir_all(&tel).unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        for n in ["1-row00-try1.jsonl", "2-row00-try1.jsonl"] {
            std::fs::write(tel.join(n), "{}\n").unwrap();
            std::fs::File::options().write(true).open(tel.join(n)).unwrap().set_modified(old).unwrap();
        }
        save(&p, &[serde_json::json!({"id": 1, "telemetry_files": ["1-row00-try1.jsonl"]})]).unwrap();
        assert!(tel.join("1-row00-try1.jsonl").exists(), "a kept run's series stays");
        assert!(tel.join("2-row00-try1.jsonl").exists(), "logging is never capped: an older run's series stays too");
        let mut runs: Vec<serde_json::Value> = (0..DEFAULT_RECENT_RUNS as u64 + 3).rev().map(|i| serde_json::json!({"id": i})).collect();
        keep_recent(&p, &mut runs);
        assert_eq!(runs.len(), DEFAULT_RECENT_RUNS);
        let arch = archive_dir(&p).unwrap();
        for id in 0..3u64 {
            let t = std::fs::read_to_string(arch.join(format!("{id}.json"))).expect("an older run is archived, not deleted");
            assert!(t.contains(&format!("\"id\":{id}")));
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn durable_journal_recovery_adds_interrupted_run_once_and_keeps_torn_tail_note() {
        let d = dir("journal-recovery");
        let history = d.join("bench.json");
        let journals = d.join("run-journals");
        std::fs::create_dir_all(&journals).unwrap();
        let journal = journals.join("run-77.jsonl");
        std::fs::write(&journal, b"{\"kind\":\"started\",\"id\":77,\"started_ms\":123,\"drive\":\"G:\",\"label\":\"fixture\",\"seed\":null,\"settings\":{\"size_mb\":64,\"secs\":2}}\n{\"kind\":\"terminal\"").unwrap();

        let messages = recover_journals(&history, &journals).unwrap();
        assert_eq!(messages.len(), 1);
        assert!(messages[0].contains("interrupted") && messages[0].contains("torn tail"));
        let loaded = load(&history);
        assert_eq!(loaded.runs.len(), 1);
        assert_eq!(loaded.runs[0]["id"], 77);
        assert_eq!(loaded.runs[0]["status"], "interrupted");
        assert_eq!(loaded.runs[0]["durable_outcome"], "interrupted");
        assert_eq!(loaded.runs[0]["journal_torn_tail_ignored"], true);

        let second = recover_journals(&history, &journals).unwrap();
        assert!(second.is_empty(), "the same journal is not duplicated");
        assert_eq!(load(&history).runs.len(), 1);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_journal_whose_run_is_in_the_run_store_is_not_imported_again_after_migration() {
        let d = dir("journal-in-store");
        let history = d.join("bench.json");
        let journals = d.join("run-journals");
        std::fs::create_dir_all(&journals).unwrap();
        std::fs::write(journals.join("run-77.jsonl"), b"{\"kind\":\"started\",\"id\":77,\"started_ms\":123,\"drive\":\"fixture\",\"label\":\"fixture\",\"seed\":null,\"settings\":{}}\n").unwrap();
        // First startup: imported into bench.json, then the store migrates it and moves bench.json aside.
        assert_eq!(recover_journals(&history, &journals).unwrap().len(), 1);
        let store = RunStore::new(&d);
        let m = store.migrate_legacy();
        assert_eq!(m.migrated, 1);
        assert!(!history.exists());
        // Every later startup: nothing imported, no new bench.json, nothing for the store to freeze again.
        for _ in 0..3 {
            assert!(recover_journals(&history, &journals).unwrap().is_empty(), "a run in the store is not imported again");
            assert!(!history.exists());
            assert_eq!(store.migrate_legacy().frozen_as, None);
        }
        let frozen = std::fs::read_dir(&d).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().starts_with("bench.json.migrated-")).count();
        assert_eq!(frozen, 1, "one frozen copy from the first migration, none after");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn durable_journal_recovery_skips_archived_ids() {
        let d = dir("journal-archived-id");
        let history = d.join("bench.json");
        let journals = d.join("run-journals");
        std::fs::create_dir_all(&journals).unwrap();
        let archive = archive_dir(&history).unwrap();
        std::fs::create_dir_all(&archive).unwrap();
        std::fs::write(archive.join("77.json"), r#"{"id":77}"#).unwrap();
        std::fs::write(journals.join("run-77.jsonl"), b"{\"kind\":\"started\",\"id\":77,\"started_ms\":123,\"drive\":\"fixture\",\"label\":\"fixture\",\"seed\":null,\"settings\":{}}\n").unwrap();

        assert!(recover_journals(&history, &journals).unwrap().is_empty());
        assert!(!history.exists(), "an archived result must not be reinserted into history");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn duplicate_journal_ids_are_not_added_twice() {
        let d = dir("journal-duplicate-id");
        let history = d.join("bench.json");
        let journals = d.join("run-journals");
        std::fs::create_dir_all(&journals).unwrap();
        let started = b"{\"kind\":\"started\",\"id\":77,\"started_ms\":123,\"drive\":\"fixture\",\"label\":\"fixture\",\"seed\":null,\"settings\":{}}\n";
        std::fs::write(journals.join("run-77.jsonl"), started).unwrap();
        std::fs::write(journals.join("run-77-copy.jsonl"), started).unwrap();
        std::fs::write(journals.join("run-78.jsonl"), b"{\"kind\":\"started\",\"id\":78,\"started_ms\":124,\"drive\":\"fixture\",\"label\":\"healthy sibling\",\"seed\":null,\"settings\":{}}\n").unwrap();

        let got = recover_journals(&history, &journals).unwrap();
        assert_eq!(got.len(), 1, "duplicate-ID journals are excluded while distinct IDs recover");
        let runs = load(&history).runs;
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0]["id"], 78);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn failed_history_run_gets_missing_measured_pass_once() {
        let d = dir("failed-run-pass-reconcile");
        let history = d.join("bench.json");
        let journals = d.join("run-journals");
        std::fs::create_dir_all(&journals).unwrap();
        let result = TestResult { name: "READ".into(), mbps: 10.0, passes: 1, ..TestResult::default() };
        let existing = serde_json::json!({
            "id": 81, "status": "failed", "durable_outcome": "failed",
            "results": [result.clone()], "error": "later pass failed"
        });
        save(&history, &[existing]).unwrap();
        let records = [
            serde_json::json!({"kind":"started","id":81,"started_ms":1,"drive":"fixture","label":"fixture","seed":null,"settings":{}}),
            serde_json::json!({"kind":"pass","index":0,"pass":1,"warmup":false,"result":result}),
            serde_json::json!({"kind":"row","index":0,"result":{"name":"READ","mbps":10.0,"passes":1}}),
            serde_json::json!({"kind":"pass","index":0,"pass":1,"warmup":false,"result":{"name":"READ","mbps":20.0,"passes":1}}),
            serde_json::json!({"kind":"terminal","outcome":"failed","ended_ms":2,"error":"later pass failed"}),
        ];
        let text = records.iter().map(serde_json::Value::to_string).collect::<Vec<_>>().join("\n") + "\n";
        std::fs::write(journals.join("run-81.jsonl"), text).unwrap();

        let first = recover_journals(&history, &journals).unwrap();
        assert_eq!(first.len(), 1);
        let saved = load(&history).runs;
        assert_eq!(saved.len(), 1, "reconciliation updates the failed run instead of duplicating it");
        assert_eq!(saved[0]["results"].as_array().unwrap().len(), 2);
        assert_eq!(saved[0]["results"][1]["name"], "READ (recovered pass 1, checkpoint 3)");
        assert_eq!(saved[0]["results"][1]["mbps"], 20.0);

        assert!(recover_journals(&history, &journals).unwrap().is_empty());
        assert_eq!(load(&history).runs[0]["results"].as_array().unwrap().len(), 2);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn recovered_run_keeps_measured_checkpoints_missing_from_its_last_row() {
        let pass = |name: &str, mbps: f64| TestResult { name: name.into(), mbps, passes: 1, ..TestResult::default() };
        let journal = JournalRecovery {
            id: 80,
            started_ms: 1,
            drive: "fixture".into(),
            label: "fixture run".into(),
            seed: None,
            settings: serde_json::json!({}),
            rows: vec![(0, pass("READ", 10.0))],
            row_sequences: vec![1],
            phase_steps: Vec::new(),
            row_plan: Vec::new(),
            passes: vec![
                crate::bench::JournalPass { index: 0, pass: 1, warmup: false, result: pass("READ", 10.0), sequence: 0 },
                crate::bench::JournalPass { index: 0, pass: 2, warmup: false, result: pass("READ", 20.0), sequence: 2 },
                crate::bench::JournalPass { index: 1, pass: 1, warmup: true, result: pass("WRITE", 30.0), sequence: 3 },
                crate::bench::JournalPass { index: 1, pass: 2, warmup: false, result: pass("WRITE", 40.0), sequence: 4 },
            ],
            outcome: DurableOutcome::Interrupted,
            error: None,
            pts: None,
            torn_tail_ignored: false,
            path: PathBuf::from("run-80.jsonl"),
        };

        let value = recovered_run_value(&journal);
        let results = value["results"].as_array().unwrap();
        assert_eq!(results.len(), 3, "keep the saved row and both unrepresented measured passes");
        assert_eq!(results[0]["name"], "READ");
        assert_eq!(results[1]["name"], "READ (recovered pass 2, checkpoint 2)");
        assert_eq!(results[1]["mbps"], 20.0);
        assert_eq!(results[2]["name"], "WRITE (recovered pass 2, checkpoint 4)");
        assert_eq!(results[2]["mbps"], 40.0);
        assert_eq!(value["status"], "interrupted");
    }

    #[test]
    fn recovered_rows_preserve_retest_sequence_and_saved_attempt() {
        let pass = |mbps: f64| TestResult { name: "READ".into(), mbps, passes: 1, ..TestResult::default() };
        let journal = JournalRecovery {
            id: 82,
            started_ms: 1,
            drive: "fixture".into(),
            label: "retest fixture".into(),
            seed: None,
            settings: serde_json::json!({}),
            rows: vec![(0, pass(20.0))],
            row_sequences: vec![4],
            phase_steps: Vec::new(),
            row_plan: Vec::new(),
            passes: vec![
                crate::bench::JournalPass { index: 0, pass: 1, warmup: false, result: pass(10.0), sequence: 1 },
                crate::bench::JournalPass { index: 0, pass: 1, warmup: false, result: pass(20.0), sequence: 3 },
            ],
            outcome: DurableOutcome::Failed,
            error: Some("after retest".into()),
            pts: None,
            torn_tail_ignored: false,
            path: PathBuf::from("run-82.jsonl"),
        };

        let results = recovered_rows(&journal);
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].name, "READ (recovered pass 1, checkpoint 1)");
        assert_eq!(results[0].mbps, 10.0, "the earlier failed attempt remains a checkpoint");
        assert_eq!(results[1].name, "READ");
        assert_eq!(results[1].mbps, 20.0, "the row uses the later retest checkpoint");
    }

    fn phase_journal(id: u64, phase_steps: Vec<crate::bench::PhaseStepRecord>, row_plan: Vec<crate::bench::PlannedRow>) -> JournalRecovery {
        JournalRecovery {
            id,
            started_ms: 1,
            drive: "fixture".into(),
            label: "phase fixture".into(),
            seed: None,
            settings: serde_json::json!({}),
            rows: Vec::new(),
            row_sequences: Vec::new(),
            passes: Vec::new(),
            phase_steps,
            row_plan,
            outcome: DurableOutcome::Interrupted,
            error: None,
            pts: None,
            torn_tail_ignored: false,
            path: PathBuf::from(format!("run-{id}.jsonl")),
        }
    }

    #[test]
    fn recovered_run_keeps_its_phase_rows_and_the_planned_order() {
        // Recovered phase rows appear in the run, and the planned order is kept with them.
        let step = crate::bench::PhaseStepRecord { index: 0, kind: "trim".into(), name: "pre".into(), params: "trim_pct=50".into(), trim_answer: Some("TRIM sent, OS returned X".into()), outcome: "interrupted".into(), ..Default::default() };
        let plan = vec![
            crate::bench::PlannedRow { index: 0, name: "pre".into(), step_kind: "trim".into() },
            crate::bench::PlannedRow { index: 1, name: "read".into(), step_kind: "workload".into() },
        ];
        let value = recovered_run_value(&phase_journal(83, vec![step], plan));
        assert_eq!(value["phase_steps"][0]["kind"], "trim");
        assert_eq!(value["phase_steps"][0]["outcome"], "interrupted");
        assert_eq!(value["row_plan"].as_array().unwrap().len(), 2);
        assert_eq!(value["row_plan"][1]["name"], "read");
        assert_eq!(value["status"], "interrupted");
    }

    #[test]
    fn a_recovered_run_without_phase_steps_keeps_its_old_shape() {
        let value = recovered_run_value(&phase_journal(84, Vec::new(), Vec::new()));
        assert!(value.get("phase_steps").is_none() && value.get("row_plan").is_none(), "no new keys without steps");
    }

    #[test]
    fn reconcile_adds_recovered_phase_steps_to_a_failed_run_once() {
        let step = crate::bench::PhaseStepRecord { index: 0, kind: "trim".into(), name: "pre".into(), params: "trim_pct=50".into(), outcome: "interrupted".into(), ..Default::default() };
        let journal = phase_journal(85, vec![step], Vec::new());
        let mut run = serde_json::json!({"status": "failed", "results": []});
        assert!(reconcile_failed_run(&mut run, &journal), "the missing phase step is added to the saved failed run");
        assert_eq!(run["phase_steps"][0]["kind"], "trim");
        assert!(!reconcile_failed_run(&mut run, &journal), "the second reconcile is a no-op");
    }

    #[test]
    fn insert_run_keeps_newest_first_and_archives_past_the_limit() {
        let d = dir("insert-limit");
        let p = d.join("bench.json");
        for id in 0..DEFAULT_RECENT_RUNS as u64 + 3 {
            insert_run(&p, serde_json::json!({"id": id})).unwrap();
        }
        let runs = load(&p).runs;
        assert_eq!(runs.len(), DEFAULT_RECENT_RUNS);
        assert_eq!(runs[0]["id"], DEFAULT_RECENT_RUNS as u64 + 2, "the newest run is first");
        assert_eq!(runs[DEFAULT_RECENT_RUNS - 1]["id"], 3);
        let arch = archive_dir(&p).unwrap();
        for id in 0..3u64 {
            assert!(arch.join(format!("{id}.json")).exists(), "older run {id} is archived, not dropped");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_deleted_run_is_not_resurrected_by_journal_recovery() {
        let d = dir("delete-tombstone");
        let history = d.join("bench.json");
        let journals = d.join("run-journals");
        std::fs::create_dir_all(&journals).unwrap();
        std::fs::write(journals.join("run-77.jsonl"), b"{\"kind\":\"started\",\"id\":77,\"started_ms\":123,\"drive\":\"fixture\",\"label\":\"fixture\",\"seed\":null,\"settings\":{}}\n").unwrap();
        insert_run(&history, serde_json::json!({"id": 77, "status": "complete"})).unwrap();

        let remaining = delete_run(&history, 77).unwrap();
        assert!(remaining.is_empty());
        assert!(load(&history).runs.is_empty());
        assert!(recover_journals(&history, &journals).unwrap().is_empty(), "a deleted run's journal is not imported again");
        assert!(load(&history).runs.is_empty(), "the deleted run is not back in history");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn concurrent_insert_runs_from_four_threads_lose_no_run() {
        let d = dir("insert-concurrent");
        let p = d.join("bench.json");
        let handles: Vec<_> = (0..4u64).map(|t| {
            let p = p.clone();
            std::thread::spawn(move || {
                for i in 0..10u64 {
                    insert_run(&p, serde_json::json!({"id": t * 100 + i})).unwrap();
                }
            })
        }).collect();
        for h in handles {
            h.join().unwrap();
        }
        let mut ids: Vec<u64> = load(&p).runs.iter().map(|r| r["id"].as_u64().unwrap()).collect();
        ids.sort();
        let mut want: Vec<u64> = (0..4u64).flat_map(|t| (0..10u64).map(move |i| t * 100 + i)).collect();
        want.sort();
        assert_eq!(ids, want);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn insert_and_delete_leave_an_unreadable_history_untouched() {
        let d = dir("unreadable-writes");
        let p = d.join("bench.json");
        std::fs::create_dir(&p).unwrap();
        assert!(insert_run(&p, serde_json::json!({"id": 1})).is_err());
        assert!(delete_run(&p, 1).is_err());
        assert!(p.is_dir(), "the unreadable history is not replaced");
        assert!(!deleted_dir(&p).unwrap().exists(), "no tombstone is written for an unreadable history");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_lock_file_that_cannot_be_opened_is_named_in_the_error() {
        let d = dir("lock-open-fail");
        let p = d.join("bench.json");
        // A folder where the lock file should be: opening it for write fails with the OS error.
        std::fs::create_dir(d.join("bench.json.lock")).unwrap();
        let e = insert_run(&p, serde_json::json!({"id": 1})).expect_err("the lock cannot be opened");
        assert!(e.contains("cannot open bench.json.lock at"), "{e}");
        assert!(e.contains(&d.join("bench.json.lock").display().to_string()), "the lock path is named: {e}");
        assert!(e.contains("remove or fix its permissions"), "{e}");
        assert!(!p.exists(), "nothing was written");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(unix)]
    #[test]
    fn a_history_or_lock_that_is_a_link_is_refused_and_its_target_untouched() {
        let d = dir("link-refused");
        let target = d.join("target.json");
        std::fs::write(&target, "[]").unwrap();
        let p = d.join("bench.json");
        std::os::unix::fs::symlink(&target, &p).unwrap();
        let e = insert_run(&p, serde_json::json!({"id": 1})).expect_err("a linked history is refused");
        assert!(e.contains("is a link"), "{e}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "[]", "the link target is not written");
        std::fs::remove_file(&p).unwrap();

        let lock_target = d.join("lock-target");
        std::fs::write(&lock_target, "").unwrap();
        std::os::unix::fs::symlink(&lock_target, d.join("bench.json.lock")).unwrap();
        assert!(insert_run(&p, serde_json::json!({"id": 2})).is_err(), "a linked lock file is refused");
        assert!(!p.exists(), "no history was written");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(windows)]
    #[test]
    #[allow(clippy::permissions_set_readonly_false)] // clears the read-only flag so the file can be removed
    fn a_failed_delete_save_leaves_no_tombstone_and_the_run_is_still_listed() {
        let d = dir("delete-save-fail");
        let p = d.join("bench.json");
        insert_run(&p, serde_json::json!({"id": 9, "status": "complete"})).unwrap();
        // A read-only history file: it reads fine, but replacing it on save is refused.
        let mut perms = std::fs::metadata(&p).unwrap().permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&p, perms.clone()).unwrap();
        let e = delete_run(&p, 9).expect_err("the save must fail on a read-only history file");
        assert!(e.contains("save benchmark history"), "{e}");
        perms.set_readonly(false);
        std::fs::set_permissions(&p, perms).unwrap();
        assert!(!deleted_dir(&p).unwrap().join("9.json").exists(), "no tombstone is left behind");
        assert_eq!(load(&p).runs.len(), 1, "the run is still listed");
        let _ = std::fs::remove_dir_all(&d);
    }

    fn v3_run(id: u64, status: &str, n: usize) -> serde_json::Value {
        let results: Vec<_> = (0..n).map(|i| json!({"name": format!("t{i}"), "hist": [1, 2, 3], "series": [1.5, 2.5], "mbps": 100.0})).collect();
        json!({"id": id, "label": "x", "drive": "R:", "when": id, "size_mb": 1, "secs": 1, "status": status, "results": results, "total_bytes_r": 0, "total_bytes_w": 0})
    }
    #[test]
    fn put_get_list_delete_round_trip_with_a_compressed_file() {
        let d = dir("v3a");
        let s = RunStore::new(&d);
        s.put(&v3_run(10, "completed", 2)).unwrap();
        s.put(&v3_run(20, "completed", 1)).unwrap();
        assert!(d.join("bench_runs").join("10.json.zst").exists());
        assert_eq!(s.get(10).unwrap().unwrap()["results"][0]["series"], json!([1.5, 2.5]));
        let l = s.list();
        assert_eq!(l.iter().map(|r| r["id"].as_u64().unwrap()).collect::<Vec<_>>(), vec![20, 10], "newest first");
        assert_eq!(l[1]["n_results"], 2);
        assert!(l[0].get("results").is_none(), "the index holds summaries, never results");
        assert_eq!(s.page(None, 1).unwrap()[0]["id"], 20);
        assert_eq!(s.page(Some(20), 1).unwrap()[0]["id"], 10);
        assert_eq!(s.get(99).unwrap(), None);
        s.delete(10).unwrap();
        assert_eq!(s.list().len(), 1);
        assert_eq!(s.get(10).unwrap(), None);
        let _ = std::fs::remove_dir_all(&d);
    }
    #[test]
    fn no_run_is_ever_dropped_by_count() {
        let d = dir("v3b");
        let s = RunStore::new(&d);
        for i in 1..=250u64 {
            s.put(&v3_run(i, "completed", 0)).unwrap();
        }
        assert_eq!(s.list().len(), 250, "the old 200-run cap is gone");
        let _ = std::fs::remove_dir_all(&d);
    }
    #[test]
    fn a_missing_or_stale_index_is_rebuilt_from_the_run_files() {
        let d = dir("v3c");
        let s = RunStore::new(&d);
        s.put(&v3_run(1, "completed", 1)).unwrap();
        s.put(&v3_run(2, "failed", 0)).unwrap();
        std::fs::remove_file(s.index_path()).unwrap();
        assert_eq!(s.list().len(), 2);
        assert!(s.index_path().exists(), "rebuilt on disk");
        std::fs::write(s.index_path(), "not json").unwrap();
        assert_eq!(s.list().len(), 2);
        std::fs::write(s.index_path(), "[]").unwrap();
        assert_eq!(s.list().len(), 2, "an index that disagrees with the files is not trusted");
        let _ = std::fs::remove_dir_all(&d);
    }
    #[test]
    fn a_damaged_run_file_is_set_aside_and_never_listed_or_overwritten_silently() {
        let d = dir("v3d");
        let s = RunStore::new(&d);
        s.put(&v3_run(5, "completed", 1)).unwrap();
        std::fs::write(d.join("bench_runs").join("5.json.zst"), b"garbage").unwrap();
        assert!(s.get(5).is_err());
        assert!(!d.join("bench_runs").join("5.json.zst").exists());
        let aside: Vec<_> = std::fs::read_dir(d.join("bench_runs")).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().contains(".corrupt-")).collect();
        assert_eq!(aside.len(), 1);
        assert_eq!(std::fs::read(aside[0].path()).unwrap(), b"garbage");
        assert!(s.list().is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }
    #[test]
    fn migration_keeps_every_run_value_for_value_and_freezes_the_original() {
        let d = dir("v3e");
        let legacy: Vec<_> = (1..=3u64).map(|i| v3_run(i, "completed", 2)).collect();
        save(&d.join("bench.json"), &legacy).unwrap();
        let original_bytes = std::fs::read(d.join("bench.json")).unwrap();
        let s = RunStore::new(&d);
        let m = s.migrate_legacy();
        assert_eq!((m.migrated, m.error.clone()), (3, None));
        assert!(!d.join("bench.json").exists());
        let frozen = m.frozen_as.unwrap();
        assert_eq!(std::fs::read(&frozen).unwrap(), original_bytes, "byte-exact backup");
        for orig in &legacy {
            let got = s.get(orig["id"].as_u64().unwrap()).unwrap().unwrap();
            assert_eq!(got["legacy_downsampled"], json!(true));
            assert_eq!(got["schema_version"], json!(3));
            let mut got = got;
            got.as_object_mut().unwrap().remove("legacy_downsampled");
            got.as_object_mut().unwrap().remove("schema_version");
            assert_eq!(&got, orig, "hist and series untouched");
        }
        assert_eq!(s.migrate_legacy(), Migration::default(), "nothing left to migrate");
        let _ = std::fs::remove_dir_all(&d);
    }
    #[test]
    fn an_unreadable_legacy_file_is_left_alone() {
        let d = dir("v3f");
        std::fs::create_dir(d.join("bench.json")).unwrap();
        let m = RunStore::new(&d).migrate_legacy();
        assert!(m.error.is_some() && m.migrated == 0);
        assert!(d.join("bench.json").exists());
        let _ = std::fs::remove_dir_all(&d);
    }
    #[test]
    fn crash_scan_leaves_an_active_writer_alone() {
        let d = dir("active-writer");
        let s = RunStore::new(&d);
        s.put(&v3_run(9, "running", 1)).unwrap();
        std::fs::create_dir_all(d.join("run-journals")).unwrap();
        let active = std::fs::File::create(d.join("run-journals/run-9.jsonl")).unwrap();
        active.lock().unwrap();
        assert_eq!(s.try_sweep_crashed().unwrap(), 0);
        assert_eq!(s.get(9).unwrap().unwrap()["status"], "running");
        drop(active);
        assert_eq!(s.try_sweep_crashed().unwrap(), 1);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_run_cut_off_while_running_becomes_crashed_with_its_tests_kept() {
        let d = dir("v3g");
        let s = RunStore::new(&d);
        s.put(&v3_run(7, "running", 3)).unwrap();
        s.put(&v3_run(8, "completed", 1)).unwrap();
        assert_eq!(s.sweep_crashed(), 1);
        let r = s.get(7).unwrap().unwrap();
        assert_eq!(r["status"], "crashed");
        assert_eq!(r["results"].as_array().unwrap().len(), 3);
        assert_eq!(s.get(8).unwrap().unwrap()["status"], "completed");
        assert_eq!(s.sweep_crashed(), 0);
        let _ = std::fs::remove_dir_all(&d);
    }
    #[test]
    fn the_recorder_follows_a_run_from_begin_to_done_in_one_file() {
        use crate::bench::{BenchEvent, BenchRun, TestResult};
        let d = dir("v3h");
        let rec = Recorder::new(&d);
        let begin = BenchRun { id: 100, when: 100, drive: "R:".into(), status: "running".into(), ..Default::default() };
        rec.on_event(&BenchEvent::Begin { run: begin }).unwrap();
        assert_eq!(rec.store.get(100).unwrap().unwrap()["status"], "running");
        rec.on_event(&BenchEvent::Result { index: 0, result: TestResult { name: "a".into(), ..Default::default() } }).unwrap();
        assert_eq!(rec.store.get(100).unwrap().unwrap()["results"].as_array().unwrap().len(), 1, "saved after the first test");
        let done = BenchRun { id: 999, when: 999, drive: "R:".into(), status: "completed".into(), results: vec![TestResult { name: "a".into(), ..Default::default() }], ..Default::default() };
        rec.on_event(&BenchEvent::Done { run: done }).unwrap();
        assert_eq!(rec.store.list().len(), 1);
        let r = rec.store.get(100).unwrap().unwrap();
        assert_eq!((r["status"].as_str(), r["id"].as_u64()), (Some("completed"), Some(100)));
        let _ = std::fs::remove_dir_all(&d);
    }
    #[test]
    fn a_refusal_is_kept_as_refused_and_a_stop_with_nothing_is_kept_too() {
        use crate::bench::{BenchEvent, BenchRun};
        let d = dir("v3i");
        let rec = Recorder::new(&d);
        rec.on_event(&BenchEvent::Failed { error: "no".into(), run: BenchRun { id: 1, drive: "R:".into(), status: "failed".into(), error: Some("no".into()), ..Default::default() } }).unwrap();
        rec.on_event(&BenchEvent::Stopped { run: BenchRun { id: 2, drive: "R:".into(), status: "stopped".into(), ..Default::default() } }).unwrap();
        assert_eq!(rec.store.get(1).unwrap().unwrap()["status"], "refused");
        assert_eq!(rec.store.get(2).unwrap().unwrap()["status"], "stopped");
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[cfg(test)]
mod reliability_mocks {
    use super::*;
    use std::path::PathBuf;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let p = std::env::temp_dir().join(format!(
                "mapio-wp1-{tag}-{}-{n}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn attach_save_fault_marks_terminal_and_group_events_without_overwriting_existing_fault() {
        use crate::bench::{BenchEvent, BenchRun};
        let mut done = BenchEvent::Done {
            run: BenchRun { id: 1, ..Default::default() },
        };
        attach_save_fault(&mut done, "disk full");
        match &done {
            BenchEvent::Done { run } => assert_eq!(run.storage_fault.as_deref(), Some("disk full")),
            _ => panic!("expected Done"),
        }

        let mut stopped = BenchEvent::Stopped {
            run: BenchRun {
                id: 2,
                storage_fault: Some("earlier fault".into()),
                ..Default::default()
            },
        };
        attach_save_fault(&mut stopped, "new fault");
        match &stopped {
            BenchEvent::Stopped { run } => assert_eq!(run.storage_fault.as_deref(), Some("earlier fault")),
            _ => panic!("expected Stopped"),
        }

        let mut grouped = BenchEvent::Group {
            index: 0,
            count: 2,
            drive: "F:".into(),
            event: Box::new(BenchEvent::Failed {
                error: "io err".into(),
                run: BenchRun { id: 3, ..Default::default() },
            }),
        };
        attach_save_fault(&mut grouped, "write denied");
        match &grouped {
            BenchEvent::Group { event, .. } => match &**event {
                BenchEvent::Failed { run, .. } => assert_eq!(run.storage_fault.as_deref(), Some("write denied")),
                _ => panic!("expected Failed"),
            },
            _ => panic!("expected Group"),
        }
    }

    #[test]
    fn torn_journal_recovers_single_partial_run_and_second_pass_is_idempotent() {
        let d = TempDir::new("torn-journal");
        let history = d.0.join("bench.json");
        let journals = d.0.join("run-journals");
        std::fs::create_dir_all(&journals).unwrap();
        let journal = journals.join("run-701.jsonl");
        std::fs::write(
            &journal,
            b"{\"kind\":\"started\",\"id\":701,\"started_ms\":123,\"drive\":\"F:\",\"label\":\"torn\",\"seed\":null,\"settings\":{\"size_mb\":64,\"secs\":2}}\n{\"kind\":\"terminal\"",
        )
        .unwrap();

        let first = recover_journals(&history, &journals).unwrap();
        assert_eq!(first.len(), 1);
        assert!(first[0].contains("interrupted"));
        assert!(first[0].contains("torn tail"));

        let runs = load(&history).runs;
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0]["id"], json!(701));
        assert_eq!(runs[0]["durable_outcome"], json!("interrupted"));
        assert_eq!(runs[0]["journal_torn_tail_ignored"], json!(true));

        let second = recover_journals(&history, &journals).unwrap();
        assert!(second.is_empty(), "second recovery pass must be idempotent");
        assert_eq!(load(&history).runs.len(), 1);
    }

    #[test]
    fn unwritable_store_target_returns_error_and_preserves_prior_runs() {
        use crate::bench::{BenchEvent, BenchRun, TestResult};
        let d = TempDir::new("unwritable-store");
        let rec = Recorder::new(&d.0);
        let run1 = BenchRun {
            id: 1,
            when: 100,
            drive: "F:".into(),
            status: "completed".into(),
            results: vec![TestResult { name: "r1".into(), mbps: 120.0, ..Default::default() }],
            ..Default::default()
        };
        rec.on_event(&BenchEvent::Done { run: run1 }).unwrap();

        // Obstruct run #2's destination path with a non-empty directory so atomic rename fails.
        let obstacle = rec.store.run_path(2);
        std::fs::create_dir_all(obstacle.join("keep")).unwrap();
        std::fs::write(obstacle.join("keep").join("sentinel"), b"locked").unwrap();

        let run2 = BenchRun {
            id: 2,
            when: 200,
            drive: "F:".into(),
            status: "completed".into(),
            results: vec![TestResult { name: "r2".into(), mbps: 240.0, ..Default::default() }],
            ..Default::default()
        };
        let err = rec.on_event(&BenchEvent::Done { run: run2 }).unwrap_err();
        assert!(!err.is_empty());

        let preserved = rec.store.get(1).unwrap().expect("prior run must remain readable");
        assert_eq!(preserved["results"][0]["name"], json!("r1"));
        assert!(rec.store.get(2).is_err() || rec.store.get(2).unwrap().is_none());
    }

    #[test]
    fn changed_target_identity_refuses_start_with_zero_files_created() {
        let d = TempDir::new("target-id");
        let target_str = d.0.to_string_lossy().into_owned();
        let actual = crate::target_identity::identity(&target_str).expect("temp dir identity");
        let wrong = format!("{actual}-changed");

        let mut cfg = crate::bench::BenchConfig::default();
        cfg.drive = target_str.clone();
        cfg.target = Some(crate::bench::BenchTarget::File { drive: target_str.clone() });
        cfg.expected_target_identity = Some(wrong.clone());
        assert!(crate::bench::validate_expected_target_identity(&cfg).is_err());

        let mut ids = std::collections::BTreeMap::new();
        ids.insert(target_str.clone(), wrong);
        assert!(crate::bench_group::validate_group_identities(&cfg, &[target_str], Some(&ids)).is_err());
        assert_eq!(std::fs::read_dir(&d.0).unwrap().count(), 0, "no test files may be created on identity mismatch");
    }

    #[test]
    fn refused_assistant_proposal_executes_nothing_and_creates_zero_files() {
        use crate::assistant_proposals::{ProposalState, ProposalStore};
        let d = TempDir::new("refused-proposal");
        let state = ProposalState {
            profile_revision: 1,
            target_revision: 1,
            target: Some(d.0.to_string_lossy().into_owned()),
            raw: false,
            job_id: None,
            result_ids: vec![],
        };
        let mut store = ProposalStore::default();
        let (id, _) = store
            .issue(r#"{"version":1,"kind":"request_start"}"#, &state)
            .expect("valid start proposal issues");
        let stale = ProposalState { target_revision: 2, ..state.clone() };
        assert!(store.approve(&id, &stale).is_err(), "stale target revision must be refused");

        let (id2, _) = store
            .issue(r#"{"version":1,"kind":"request_start"}"#, &state)
            .expect("second start proposal issues");
        store.discard(&id2);
        assert!(store.approve(&id2, &state).is_err(), "discarded proposal must remain refused");
        assert_eq!(std::fs::read_dir(&d.0).unwrap().count(), 0, "no files created when proposals are refused");
    }

    #[test]
    fn fixture_stop_at_pre_start_and_rendezvous_cancel_leave_clean_state() {
        use crate::bench::BenchEvent;
        let stop = Arc::new(AtomicBool::new(true));
        let mut events = Vec::new();
        crate::bench_fixture::run_job(stop.clone(), crate::bench_fixture::Outcome::Complete, |ev| {
            events.push(ev);
        });
        assert!(matches!(events.last(), Some(BenchEvent::Stopped { run }) if run.results.is_empty()));

        let rv = crate::bench_group::Rendezvous::new(2);
        let rv2 = rv.clone();
        let stop2 = Arc::new(AtomicBool::new(false));
        let trigger = stop2.clone();
        let handle = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(40));
            trigger.store(true, Ordering::Release);
            drop(rv2);
        });
        assert!(!rv.wait(1, &stop2), "cancelled barrier must unblock with false");
        handle.join().unwrap();
    }

    #[test]
    fn export_save_disk_full_and_readonly_target_leave_existing_file_untouched() {
        let d = TempDir::new("export-fault");
        #[cfg(all(feature = "gui", any(windows, target_os = "linux")))]
        {
            let err = crate::export_save::check_room(&d.0, u64::MAX).unwrap_err();
            assert!(err.contains("bytes free"), "{err}");
        }

        let target = d.0.join("report.csv");
        std::fs::write(&target, b"original-export").unwrap();
        let mut perms = std::fs::metadata(&target).unwrap().permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&target, perms).unwrap();

        let err_ro = crate::history_io::save_atomic_bytes(&target, b"overwritten");
        // Restore writable bit in Drop cleanup after asserting result.
        let mut reset = std::fs::metadata(&target).unwrap().permissions();
        reset.set_readonly(false);
        let _ = std::fs::set_permissions(&target, reset);

        #[cfg(windows)]
        assert!(err_ro.is_err(), "readonly target must refuse overwrite on Windows");
        if err_ro.is_err() {
            assert_eq!(std::fs::read(&target).unwrap(), b"original-export");
        }
    }
}
