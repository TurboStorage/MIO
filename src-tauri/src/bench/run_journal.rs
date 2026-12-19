//! Append-only durable run journal. A bounded writer owns the file so benchmark workers never wait for disk I/O.
use super::result::{PhaseStepRecord, PlannedRow};
use super::TestResult;
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const CHECKPOINT: Duration = Duration::from_secs(5);
const QUEUE: usize = 32;
static RUN_ID_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub(super) fn allocate_id() -> u64 {
    use std::sync::atomic::Ordering::Relaxed;
    let now = now_ms();
    let mut last = RUN_ID_SEQ.load(Relaxed);
    loop {
        let next = now.max(last.saturating_add(1));
        match RUN_ID_SEQ.compare_exchange_weak(last, next, Relaxed, Relaxed) {
            Ok(_) => return next,
            Err(current) => last = current,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DurableOutcome {
    #[default]
    Unknown,
    Complete,
    Partial,
    Interrupted,
    Failed,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Record {
    Started {
        id: u64,
        started_ms: u64,
        drive: String,
        label: String,
        seed: Option<u64>,
        settings: serde_json::Value,
        /// The run's ordered row plan, written only when the run has a phase step. Older
        /// journals have none and load with an empty plan.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        row_plan: Vec<PlannedRow>,
    },
    Row {
        index: usize,
        result: TestResult,
    },
    Pass {
        index: usize,
        pass: u32,
        #[serde(default)]
        warmup: bool,
        result: TestResult,
    },
    /// A phase step (SPRandom, TRIM, idle) written when it ends. A struct variant: `PhaseStepRecord` has its own `kind` key,
    /// which a newtype would flatten into this record's tag. Older journals have no such line and load with no phase steps.
    Phase {
        step: PhaseStepRecord,
    },
    /// A phase step's start, written and synced before the step runs (`outcome` "started", `end_ms` 0). A start with no
    /// `Phase` record after it means the process ended during the step: recovery reports it as "interrupted".
    /// A second record type, so `Phase` keeps its shape and older journals load unchanged.
    PhaseStarted {
        step: PhaseStepRecord,
    },
    Terminal {
        outcome: DurableOutcome,
        ended_ms: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pts: Option<serde_json::Value>,
        error: Option<String>,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct JournalRecovery {
    pub id: u64,
    pub started_ms: u64,
    pub drive: String,
    pub label: String,
    pub seed: Option<u64>,
    pub settings: serde_json::Value,
    pub rows: Vec<(usize, TestResult)>,
    #[serde(default)]
    pub row_sequences: Vec<usize>,
    pub passes: Vec<JournalPass>,
    /// Phase steps, in the order they ended (the `Phase` lines); a step that started and never ended is last, with outcome
    /// "interrupted". Empty for a journal written before phase steps existed.
    #[serde(default)]
    pub phase_steps: Vec<PhaseStepRecord>,
    /// The run's ordered row plan (the Started record); empty when the run had no phase step or the journal is older.
    #[serde(default)]
    pub row_plan: Vec<PlannedRow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pts: Option<serde_json::Value>,
    pub outcome: DurableOutcome,
    pub error: Option<String>,
    pub torn_tail_ignored: bool,
    pub path: PathBuf,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct JournalPass {
    pub index: usize,
    pub pass: u32,
    pub warmup: bool,
    pub result: TestResult,
    pub sequence: usize,
}

enum Command {
    Row(usize, TestResult, SyncSender<Result<(), String>>),
    Pass(usize, u32, bool, TestResult, SyncSender<Result<(), String>>),
    Phase(PhaseStepRecord, SyncSender<Result<(), String>>),
    PhaseStarted(PhaseStepRecord, SyncSender<Result<(), String>>),
    Finish(
        DurableOutcome,
        Option<String>,
        Option<serde_json::Value>,
        SyncSender<Result<(), String>>,
    ),
}

pub(super) struct RunJournal {
    pub(super) id: u64,
    tx: SyncSender<Command>,
    join: Option<JoinHandle<()>>,
    path: PathBuf,
    last_durable: std::sync::Arc<std::sync::Mutex<Instant>>,
}

impl RunJournal {
    pub(super) fn start(
        root: &Path,
        id: u64,
        cfg: &super::BenchConfig,
        drive: String,
    ) -> Result<Self, String> {
        crate::history_io::ensure_dir(root).map_err(|e| format!("create run journal folder: {e}"))?;
        // Coordinate the create-and-lock window with recovery scans. Once the per-journal
        // lock is held, recovery uses try_lock to recognize a live writer without waiting.
        let gate = recovery_gate_writer(root)?;
        gate.lock().map_err(|e| format!("lock run journal recovery gate: {e}"))?;
        let mut id = id;
        let (path, file) = loop {
            let path = root.join(format!("run-{id}.jsonl"));
            let data = root.parent().unwrap_or(root);
            let exists = |p: PathBuf| p.try_exists().map_err(|e| format!("check run identity: {e}"));
            if !exists(data.join("bench_runs").join(format!("{id}.json.zst")))?
                && !exists(data.join("bench-deleted").join(format!("{id}.json")))?
                && !exists(data.join("bench-archive").join(format!("{id}.json")))? {
                match OpenOptions::new().create_new(true).write(true).open(&path) {
                    Ok(f) => break (path, f),
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(format!("create run journal: {e}")),
                }
            }
            id = allocate_id();
        };
        file.lock().map_err(|e| format!("lock active run journal: {e}"))?;
        let mut out = BufWriter::new(file);
        let settings = serde_json::json!({
            "size_mb": cfg.size_mb, "secs": cfg.secs, "tests": cfg.tests, "repeat": cfg.repeat,
            "warmup": cfg.warmup, "gap_ms": cfg.gap_ms, "pass_gap_ms": cfg.pass_gap_ms,
            "unbuffered": cfg.unbuffered, "write_through": cfg.write_through, "io_engine": cfg.io_engine,
            "pattern": cfg.pattern, "affinity": cfg.affinity, "seed": cfg.seed, "pts": cfg.pts,
        });
        write_record(
            &mut out, &mut 0,
            &Record::Started {
                id,
                started_ms: now_ms(),
                drive,
                label: cfg.label.clone(),
                seed: cfg.seed,
                settings,
                row_plan: super::runner::planned_rows(&cfg.tests),
            },
        )?;
        out.flush()
            .map_err(|e| format!("flush run start journal: {e}"))?;
        out.get_ref()
            .sync_all()
            .map_err(|e| format!("sync run start journal: {e}"))?;
        crate::history_io::sync_parent(&path).map_err(|e| format!("sync run journal directory: {e}"))?;
        let file = out
            .into_inner()
            .map_err(|e| format!("open run journal writer: {}", e.error()))?;
        let (tx, rx) = mpsc::sync_channel(QUEUE);
        let last_durable = std::sync::Arc::new(std::sync::Mutex::new(Instant::now()));
        let writer_last_durable = last_durable.clone();
        let join = thread::Builder::new()
            .name("mapio-run-journal".into())
            .spawn(move || writer_loop(file, rx, writer_last_durable))
            .map_err(|e| format!("start run journal writer: {e}"))?;
        drop(gate);
        Ok(Self {
            id,
            tx,
            join: Some(join),
            path,
            last_durable,
        })
    }
    pub(super) fn row(&self, index: usize, result: TestResult) -> Result<(), String> {
        let (tx, rx) = mpsc::sync_channel(0);
        self.tx
            .send(Command::Row(index, result, tx))
            .map_err(|e| format!("run journal writer unavailable: {e}"))?;
        rx.recv()
            .map_err(|e| format!("run journal checkpoint unavailable: {e}"))?
    }
    pub(super) fn pass(&self, index: usize, pass: u32, warmup: bool, result: TestResult) -> Result<(), String> {
        let (tx, rx) = mpsc::sync_channel(0);
        self.tx
            .send(Command::Pass(index, pass, warmup, result, tx))
            .map_err(|e| format!("run journal writer unavailable: {e}"))?;
        rx.recv()
            .map_err(|e| format!("run journal checkpoint unavailable: {e}"))?
    }
    /// Writes and syncs one phase step's record as the step ends; returns once it is on disk.
    pub(super) fn phase(&self, step: PhaseStepRecord) -> Result<(), String> {
        let (tx, rx) = mpsc::sync_channel(0);
        self.tx
            .send(Command::Phase(step, tx))
            .map_err(|e| format!("run journal writer unavailable: {e}"))?;
        rx.recv()
            .map_err(|e| format!("run journal checkpoint unavailable: {e}"))?
    }
    /// Writes and syncs one phase step's start record before the step runs; returns once it is on disk.
    pub(super) fn phase_started(&self, step: PhaseStepRecord) -> Result<(), String> {
        let (tx, rx) = mpsc::sync_channel(0);
        self.tx
            .send(Command::PhaseStarted(step, tx))
            .map_err(|e| format!("run journal writer unavailable: {e}"))?;
        rx.recv()
            .map_err(|e| format!("run journal checkpoint unavailable: {e}"))?
    }
    #[cfg(test)]
    fn finish(&mut self, outcome: DurableOutcome, error: Option<String>) -> Result<(), String> {
        self.finish_with_pts(outcome, error, None)
    }

    pub(super) fn finish_with_pts(
        &mut self,
        outcome: DurableOutcome,
        error: Option<String>,
        pts: Option<serde_json::Value>,
    ) -> Result<(), String> {
        let (tx, rx) = mpsc::sync_channel(0);
        self.tx
            .send(Command::Finish(outcome, error, pts, tx))
            .map_err(|e| format!("run journal writer unavailable: {e}"))?;
        let result = rx
            .recv()
            .map_err(|e| format!("run journal final sync unavailable: {e}"))?;
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
        result
    }
    pub(super) fn path(&self) -> &Path {
        &self.path
    }
    pub(super) fn durable_age_ms(&self) -> u64 {
        self.last_durable
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .elapsed()
            .as_millis() as u64
    }
}

fn writer_loop(
    file: File,
    rx: Receiver<Command>,
    last_durable: std::sync::Arc<std::sync::Mutex<Instant>>,
) {
    let mut out = BufWriter::new(file);
    let mut seq = 1u64;
    let mut last_sync = Instant::now();
    loop {
        match rx.recv_timeout(CHECKPOINT.saturating_sub(last_sync.elapsed())) {
            Ok(Command::Row(index, result, ack)) => {
                let result = write_record(&mut out, &mut seq, &Record::Row { index, result })
                    .and_then(|_| checkpoint(&mut out));
                let failed = result.is_err();
                if !failed {
                    *last_durable.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
                }
                let _ = ack.send(result);
                if failed {
                    return;
                }
                last_sync = Instant::now();
            }
            Ok(Command::Pass(index, pass, warmup, result, ack)) => {
                let result = write_record(
                    &mut out, &mut seq,
                    &Record::Pass {
                        index,
                        pass,
                        warmup,
                        result,
                    },
                )
                .and_then(|_| checkpoint(&mut out));
                let failed = result.is_err();
                if !failed {
                    *last_durable.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
                }
                let _ = ack.send(result);
                if failed {
                    return;
                }
                last_sync = Instant::now();
            }
            Ok(Command::Phase(step, ack)) => {
                let result = write_record(&mut out, &mut seq, &Record::Phase { step })
                    .and_then(|_| checkpoint(&mut out));
                let failed = result.is_err();
                if !failed {
                    *last_durable.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
                }
                let _ = ack.send(result);
                if failed {
                    return;
                }
                last_sync = Instant::now();
            }
            Ok(Command::PhaseStarted(step, ack)) => {
                let result = write_record(&mut out, &mut seq, &Record::PhaseStarted { step })
                    .and_then(|_| checkpoint(&mut out));
                let failed = result.is_err();
                if !failed {
                    *last_durable.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
                }
                let _ = ack.send(result);
                if failed {
                    return;
                }
                last_sync = Instant::now();
            }
            Ok(Command::Finish(outcome, error, pts, ack)) => {
                let done = write_record(
                    &mut out, &mut seq,
                    &Record::Terminal {
                        outcome,
                        ended_ms: now_ms(),
                        pts,
                        error,
                    },
                )
                .and_then(|_| checkpoint(&mut out));
                if done.is_ok() {
                    *last_durable.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
                }
                let _ = ack.send(done);
                return;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if checkpoint(&mut out).is_err() {
                    return;
                }
                *last_durable.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
                last_sync = Instant::now();
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Frame {
    version: u8,
    seq: u64,
    bytes: usize,
    crc32c: u32,
    record: String,
}

fn write_record(out: &mut impl Write, seq: &mut u64, record: &Record) -> Result<(), String> {
    let data = serde_json::to_string(record).map_err(|e| e.to_string())?;
    let frame = Frame { version: 1, seq: *seq, bytes: data.len(), crc32c: super::verify::crc32c(data.as_bytes()), record: data };
    serde_json::to_writer(&mut *out, &frame).map_err(|e| format!("serialize run journal: {e}"))?;
    out.write_all(b"\n").map_err(|e| format!("write run journal: {e}"))?;
    *seq += 1;
    Ok(())
}

fn read_records(file: File) -> Result<(Vec<Record>, bool), String> {
    use std::io::BufRead;
    let mut reader = std::io::BufReader::new(file);
    let mut line = Vec::new();
    let mut records = Vec::new();
    let mut framed = None;
    let room = super::sys::available_physical_memory().unwrap_or(isize::MAX as u64);
    loop {
        let chunk = reader.fill_buf().map_err(|e| e.to_string())?;
        if chunk.is_empty() { return Ok((records, !line.is_empty())); }
        let n = chunk.iter().position(|b| *b == b'\n').map_or(chunk.len(), |i| i + 1);
        if (line.len() + n) as u64 > room { return Err("journal line exceeds available memory".into()); }
        line.try_reserve(n).map_err(|e| e.to_string())?;
        line.extend_from_slice(&chunk[..n]);
        reader.consume(n);
        if !line.ends_with(b"\n") { continue; }
        if line.iter().all(u8::is_ascii_whitespace) { line.clear(); continue; }
        let frame = serde_json::from_slice::<Frame>(&line);
        let protected = *framed.get_or_insert(frame.is_ok());
        let decoded = if protected {
            frame.ok().filter(|f| f.version == 1 && f.seq == records.len() as u64 && f.bytes == f.record.len()
                && super::verify::crc32c(f.record.as_bytes()) == f.crc32c)
                .and_then(|f| serde_json::from_str(&f.record).ok())
        } else { serde_json::from_slice(&line).ok() };
        let Some(record) = decoded else {
            if protected && !records.is_empty() {
                eprintln!("damaged journal record {}, retaining verified prefix", records.len());
                return Ok((records, true));
            }
            return Err(format!("invalid journal record {}", records.len()));
        };
        records.try_reserve(1).map_err(|e| e.to_string())?;
        records.push(record);
        line.clear();
    }
}
fn checkpoint(out: &mut BufWriter<File>) -> Result<(), String> {
    out.flush().map_err(|e| format!("flush run journal: {e}"))?;
    out.get_ref()
        .sync_all()
        .map_err(|e| format!("sync run journal: {e}"))
}
fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// A phase step that started and has no end record: the process ended during it. `end_ms` stays 0 (no end was written).
fn interrupted_step(mut step: PhaseStepRecord) -> PhaseStepRecord {
    step.outcome = "interrupted".into();
    step
}

fn recovery_gate_writer(root: &Path) -> Result<File, String> {
    OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(root.join(".recovery.lock"))
        .map_err(|e| format!("open run journal recovery gate: {e}"))
}

fn journal_paths(root: &Path) -> Result<Vec<PathBuf>, String> {
    let mut paths = fs::read_dir(root)
        .map_err(|e| format!("read run journals: {e}"))?
        .collect::<Result<Vec<_>, _>>().map_err(|e| format!("list run journals: {e}"))?
        .into_iter().map(|e| e.path())
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("jsonl"))
        .collect::<Vec<_>>();
    paths.sort();
    Ok(paths)
}

/// Scans journals without mutating them. A malformed final line is treated as a torn tail;
/// corrupt journals are reported and skipped so one damaged file cannot hide other valid runs.
pub fn recover_run_journals(root: &Path) -> Result<Vec<JournalRecovery>, String> {
    recover_selected(root, &Default::default())
}

pub(crate) fn recover_selected(root: &Path, skip: &std::collections::HashSet<u64>) -> Result<Vec<JournalRecovery>, String> {
    // Snapshot before checking the optional gate. If a writer creates its gate after this
    // snapshot, its new path is absent; if it creates the journal before the snapshot,
    // the per-file shared lock below either observes no Started record or sees the writer's
    // exclusive lock. When a gate already exists, take it and refresh the path snapshot.
    let mut paths = journal_paths(root)?;
    // Recovery is also used by the read-only CLI against arbitrary directories. Only
    // writers create the gate; scanners open it read-only when present and never create it.
    let gate = match File::open(root.join(".recovery.lock")) {
        Ok(file) => {
            file.lock_shared().map_err(|e| format!("lock run journal recovery gate: {e}"))?;
            paths = journal_paths(root)?;
            Some(file)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            eprintln!("run journal recovery gate unavailable; using per-file locks: {e}");
            None
        }
    };
    // The gate only protects the directory snapshot. Each reader still takes a per-file lock.
    drop(gate);
    let mut recovered = Vec::new();
    let mut id_counts = std::collections::HashMap::<u64, usize>::new();
    for path in paths {
        let named = path.file_stem().and_then(|n| n.to_str()).and_then(|n| n.strip_prefix("run-")).and_then(|s| s.parse::<u64>().ok());
        if named.is_some_and(|id| skip.contains(&id)) { continue; }
        let file = match File::open(&path) {
            Ok(file) => file,
            Err(e) => {
                eprintln!("skip unreadable run journal {}: {e}", path.display());
                continue;
            }
        };
        if let Err(e) = file.try_lock_shared() {
            match e {
                std::fs::TryLockError::WouldBlock => {
                    eprintln!("skip active run journal {}", path.display());
                }
                std::fs::TryLockError::Error(e) => {
                    eprintln!("skip un-lockable run journal {}: {e}", path.display());
                }
            }
            continue;
        }
        let (records, torn) = match read_records(file) {
            Ok(records) => records,
            Err(e) => { eprintln!("cannot recover {}: {e}", path.display()); continue; }
        };
        let Some(Record::Started {
            id,
            started_ms,
            drive,
            label,
            seed,
            settings,
            row_plan,
        }) = records.first().cloned()
        else {
            eprintln!("skip corrupt run journal {}: no started record", path.display());
            continue;
        };
        if named.is_some_and(|expected| expected != id) {
            eprintln!("journal filename and ID disagree: {}", path.display());
            continue;
        }
        let mut rows = Vec::new();
        let mut row_sequences = Vec::new();
        let mut passes = Vec::new();
        let mut phase_steps = Vec::new();
        // A phase start waiting for its end record. If none comes, the step was interrupted.
        let mut open_phase: Option<PhaseStepRecord> = None;
        let mut terminal = None;
        let mut semantic_corruption = false;
        for (sequence, record) in records.into_iter().enumerate().skip(1) {
            if terminal.is_some() {
                eprintln!("skip corrupt run journal {}: record after terminal", path.display());
                semantic_corruption = true;
                break;
            }
            match record {
                Record::Row { index, result } => {
                    rows.push((index, result));
                    row_sequences.push(sequence);
                }
                Record::Pass {
                    index,
                    pass,
                    warmup,
                    result,
                } => passes.push(JournalPass { index, pass, warmup, result, sequence }),
                Record::PhaseStarted { step } => {
                    if let Some(prev) = open_phase.replace(step) {
                        phase_steps.push(interrupted_step(prev));
                    }
                }
                Record::Phase { step } => {
                    // The end of the open start with the same index closes it; any other open start was interrupted.
                    if let Some(open) = open_phase.take() {
                        if open.index != step.index {
                            phase_steps.push(interrupted_step(open));
                        }
                    }
                    phase_steps.push(step);
                }
                Record::Terminal { outcome, error, pts, .. } => terminal = Some((outcome, error, pts)),
                Record::Started { .. } => {
                    eprintln!("skip corrupt run journal {}: duplicate started record", path.display());
                    semantic_corruption = true;
                    break;
                }
            }
        }
        if semantic_corruption {
            continue;
        }
        if let Some(open) = open_phase.take() {
            phase_steps.push(interrupted_step(open));
        }
        *id_counts.entry(id).or_default() += 1;
        let (outcome, error, pts) = terminal.unwrap_or((
            DurableOutcome::Interrupted,
            Some("process ended before a durable terminal record".into()),
            None,
        ));
        recovered.push(JournalRecovery {
            id,
            started_ms,
            drive,
            label,
            seed,
            settings,
            rows,
            row_sequences,
            passes,
            phase_steps,
            row_plan,
            pts,
            outcome,
            error,
            torn_tail_ignored: torn,
            path,
        });
    }
    recovered.retain(|journal| {
        let unique = id_counts.get(&journal.id).copied().unwrap_or(0) == 1;
        if !unique {
            eprintln!("skip journals with ambiguous duplicate run ID {}", journal.id);
        }
        unique
    });
    Ok(recovered)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_checkpoint_from_before_the_warmup_marker_still_loads_as_measured() {
        let record: Record = serde_json::from_str(
            r#"{"kind":"pass","index":0,"pass":1,"result":{"name":"READ"}}"#,
        )
        .unwrap();
        assert!(matches!(record, Record::Pass { warmup: false, .. }));
    }

    #[test]
    fn simultaneous_ids_are_reserved_and_valid_json_corruption_is_detected() {
        let d = crate::bench::test_root().join(format!("collision-{}", std::process::id()));
        let cfg = super::super::BenchConfig::default();
        let mut a = RunJournal::start(&d, 81, &cfg, "fixture".into()).unwrap();
        let mut b = RunJournal::start(&d, 81, &cfg, "fixture".into()).unwrap();
        assert_ne!(a.id, b.id);
        a.finish(DurableOutcome::Failed, Some("fault-1".into())).unwrap();
        b.finish_with_pts(DurableOutcome::Complete, None, Some(serde_json::json!({"round":7}))).unwrap();
        let text = fs::read_to_string(a.path()).unwrap().replace("fault-1", "fault-2");
        fs::write(a.path(), text).unwrap();
        let got = recover_run_journals(&d).unwrap();
        assert_eq!(got.iter().find(|r| r.id == b.id).unwrap().pts.as_ref().unwrap()["round"], 7);
        assert_eq!(got.iter().find(|r| r.id == 81).unwrap().outcome, DurableOutcome::Interrupted);
        fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn torn_utf8_does_not_discard_a_complete_start() {
        let d = crate::bench::test_root().join(format!("torn-utf8-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("run-44.jsonl"), b"{\"kind\":\"started\",\"id\":44,\"started_ms\":1,\"drive\":\"G:\",\"label\":\"fixture\",\"seed\":null,\"settings\":{}}\n{\"kind\":\"terminal\",\"error\":\"\xe2\x80").unwrap();
        let got = recover_run_journals(&d).unwrap();
        assert_eq!(got.len(), 1);
        assert!(got[0].torn_tail_ignored);
        fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn recovery_marks_started_run_interrupted_and_ignores_torn_tail() {
        let Some(root) = super::super::scratch_dir("run-journal-recovery") else { return };
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let path = root.join("run-44.jsonl");
        fs::write(&path, b"{\"kind\":\"started\",\"id\":44,\"started_ms\":1,\"drive\":\"G:\",\"label\":\"fixture\",\"seed\":null,\"settings\":{}}\n{\"kind\":\"terminal\"").unwrap();
        let got = recover_run_journals(&root).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].outcome, DurableOutcome::Interrupted);
        assert!(got[0].torn_tail_ignored);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn recovery_rejects_a_complete_malformed_last_record() {
        let Some(root) = super::super::scratch_dir("run-journal-complete-corruption") else { return };
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let path = root.join("run-46.jsonl");
        fs::write(&path, b"{\"kind\":\"started\",\"id\":46,\"started_ms\":1,\"drive\":\"fixture\",\"label\":\"fixture\",\"seed\":null,\"settings\":{}}\n{bad}\n").unwrap();
        let valid = root.join("run-47.jsonl");
        fs::write(&valid, b"{\"kind\":\"started\",\"id\":47,\"started_ms\":2,\"drive\":\"fixture\",\"label\":\"valid sibling\",\"seed\":null,\"settings\":{}}\n").unwrap();

        let got = recover_run_journals(&root).unwrap();
        assert_eq!(got.len(), 1, "a corrupt journal must not hide a valid sibling");
        assert_eq!(got[0].id, 47);
        assert!(!root.join(".recovery.lock").exists(), "a scan must not create files in an arbitrary logs directory");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn recovery_scans_read_only_journal_files_without_creating_a_gate() {
        let Some(root) = super::super::scratch_dir("run-journal-read-only-scan") else { return };
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let path = root.join("run-93.jsonl");
        fs::write(&path, b"{\"kind\":\"started\",\"id\":93,\"started_ms\":1,\"drive\":\"fixture\",\"label\":\"read only\",\"seed\":null,\"settings\":{}}\n").unwrap();
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&path, permissions).unwrap();

        let got = recover_run_journals(&root).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].id, 93);
        assert!(!root.join(".recovery.lock").exists());

        let mut permissions = fs::metadata(&path).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)] // clears the read-only flag so the file can be removed
        permissions.set_readonly(false);
        fs::set_permissions(&path, permissions).unwrap();
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn recovery_rejects_records_after_terminal_but_keeps_valid_siblings() {
        let Some(root) = super::super::scratch_dir("run-journal-after-terminal") else { return };
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let invalid = root.join("run-90.jsonl");
        fs::write(&invalid, b"{\"kind\":\"started\",\"id\":90,\"started_ms\":1,\"drive\":\"fixture\",\"label\":\"invalid\",\"seed\":null,\"settings\":{}}\n{\"kind\":\"terminal\",\"outcome\":\"failed\",\"ended_ms\":2,\"error\":null}\n{\"kind\":\"row\",\"index\":0,\"result\":{\"name\":\"READ\"}}\n").unwrap();
        let valid = root.join("run-91.jsonl");
        fs::write(&valid, b"{\"kind\":\"started\",\"id\":91,\"started_ms\":3,\"drive\":\"fixture\",\"label\":\"valid sibling\",\"seed\":null,\"settings\":{}}\n").unwrap();

        let got = recover_run_journals(&root).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].id, 91);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[allow(clippy::field_reassign_with_default)] // set field by field after Default; a literal would hide the layout being set
    fn active_journal_is_skipped_then_recovered_after_writer_finishes() {
        let Some(root) = super::super::scratch_dir("run-journal-active-writer") else { return };
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let mut cfg = super::super::BenchConfig::default();
        cfg.label = "active lock fixture".into();
        let mut journal = RunJournal::start(&root, 92, &cfg, "fixture".into()).unwrap();

        assert!(recover_run_journals(&root).unwrap().is_empty(), "an active writer must not be imported as interrupted");

        journal.finish(DurableOutcome::Complete, None).unwrap();
        let got = recover_run_journals(&root).unwrap();
        assert_eq!(got.len(), 1, "the journal becomes eligible when its writer releases the lock");
        assert_eq!(got[0].id, 92);
        assert_eq!(got[0].outcome, DurableOutcome::Complete);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn acknowledged_pass_survives_abrupt_process_exit() {
        const CHILD: &str = "MAPIO_JOURNAL_EXIT_FIXTURE";
        if let Some(dir) = std::env::var_os(CHILD) {
            let cfg = super::super::BenchConfig::default();
            let j = RunJournal::start(Path::new(&dir), 42, &cfg, "fixture".into()).unwrap();
            j.pass(0, 1, false, TestResult::default()).unwrap();
            // Exit while the writer still owns the file. No destructors, no final checkpoint.
            std::process::exit(73);
        }
        let root = super::super::test_root().join(format!("journal-exit-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "bench::run_journal::tests::acknowledged_pass_survives_abrupt_process_exit"])
            .env(CHILD, &root).status().unwrap();
        assert_eq!(status.code(), Some(73));
        let got = recover_run_journals(&root).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].outcome, DurableOutcome::Interrupted);
        assert_eq!(got[0].passes.len(), 1);
        assert_eq!(got[0].passes[0].pass, 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn short_journal_writes_never_advance_the_sequence_on_failure() {
        struct Limited(usize);
        impl Write for Limited {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                if self.0 == 0 { return Err(std::io::ErrorKind::StorageFull.into()); }
                let n = self.0.min(bytes.len()).min(3);
                self.0 -= n;
                Ok(n)
            }
            fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
        }
        let record = Record::Terminal { outcome: DurableOutcome::Complete, ended_ms: 12, error: None, pts: None };
        let mut bytes = Vec::new();
        write_record(&mut bytes, &mut 0, &record).unwrap();
        for available in 0..=bytes.len() {
            let mut seq = 0;
            let ok = write_record(&mut Limited(available), &mut seq, &record).is_ok();
            assert_eq!(ok, available == bytes.len());
            assert_eq!(seq, u64::from(ok));
        }
    }

    #[test]
    fn active_journal_becomes_interrupted_after_writer_disappears() {
        let Some(root) = super::super::scratch_dir("run-journal-writer-exit") else { return };
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let cfg = super::super::BenchConfig::default();
        let mut journal = RunJournal::start(&root, 94, &cfg, "fixture".into()).unwrap();
        assert!(recover_run_journals(&root).unwrap().is_empty());

        // Simulate a process exit after the durable Started record: drop the command sender
        // without sending Terminal, then join the writer to make OS-lock release deterministic.
        let writer_join = journal.join.take().unwrap();
        drop(journal.tx);
        writer_join.join().unwrap();

        let got = recover_run_journals(&root).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].id, 94);
        assert_eq!(got[0].outcome, DurableOutcome::Interrupted);
        let _ = fs::remove_dir_all(root);
    }
    #[test]
    #[allow(clippy::field_reassign_with_default)] // set field by field after Default; a literal would hide the layout being set
    fn checkpoint_cost_is_measured_on_fixture_writer() {
        let Some(root) = super::super::scratch_dir("run-journal-overhead") else { return };
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let started = Instant::now();
        let mut cfg = super::super::BenchConfig::default();
        cfg.label = "overhead".into();
        cfg.seed = Some(1);
        let mut journal = RunJournal::start(&root, 45, &cfg, "fixture".into()).unwrap();
        let start_cost = started.elapsed();
        let row = TestResult::default();
        let checkpoint_start = Instant::now();
        journal.pass(0, 1, false, row.clone()).unwrap();
        journal.row(0, row).unwrap();
        journal.finish(DurableOutcome::Complete, None).unwrap();
        eprintln!(
            "journal fixture overhead: started sync {:?}, row/terminal enqueue+sync {:?}",
            start_cost,
            checkpoint_start.elapsed()
        );
        assert!(journal.path().exists());
        let recovered = recover_run_journals(&root).unwrap();
        assert_eq!(recovered[0].outcome, DurableOutcome::Complete);
        assert_eq!(recovered[0].passes.len(), 1);
        assert_eq!(recovered[0].rows.len(), 1);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_phase_line_recovers_its_step_and_an_old_journal_has_none() {
        let Some(root) = super::super::scratch_dir("run-journal-phase-fixture") else { return };
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let started = "{\"kind\":\"started\",\"id\":95,\"started_ms\":1,\"drive\":\"fixture\",\"label\":\"phase\",\"seed\":null,\"settings\":{}}\n";
        let phase = "{\"kind\":\"phase\",\"step\":{\"index\":1,\"kind\":\"trim\",\"name\":\"t\",\"params\":\"trim_pct=50\",\"seed\":null,\"start_ms\":2,\"end_ms\":3,\"bytes_written\":0,\"trim_answer\":\"TRIM sent, OS returned FSCTL_FILE_LEVEL_TRIM (1 ranges processed; 2097152 bytes requested)\",\"telemetry_series\":null,\"outcome\":\"completed\"}}\n";
        fs::write(root.join("run-95.jsonl"), format!("{started}{phase}")).unwrap();
        fs::write(root.join("run-96.jsonl"), started.replace("\"id\":95", "\"id\":96")).unwrap();

        let got = recover_run_journals(&root).unwrap();
        let with = got.iter().find(|j| j.id == 95).unwrap();
        assert_eq!(with.phase_steps.len(), 1, "the phase line is rebuilt into the recovery");
        assert_eq!(with.phase_steps[0].kind, "trim");
        assert_eq!(with.phase_steps[0].index, 1);
        assert_eq!(with.outcome, DurableOutcome::Interrupted);
        let old = got.iter().find(|j| j.id == 96).unwrap();
        assert!(old.phase_steps.is_empty(), "a journal written before phase steps loads with none");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[allow(clippy::field_reassign_with_default)] // set field by field after Default; a literal would hide the layout being set
    fn a_phase_record_is_on_disk_before_the_run_ends() {
        let Some(root) = super::super::scratch_dir("run-journal-phase-writer") else { return };
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let mut cfg = super::super::BenchConfig::default();
        cfg.label = "phase writer".into();
        let mut journal = RunJournal::start(&root, 97, &cfg, "fixture".into()).unwrap();
        let step = PhaseStepRecord { index: 0, kind: "idle".into(), name: "gap".into(), params: "delay_s=1".into(), outcome: "completed".into(), ..Default::default() };
        journal.phase(step.clone()).unwrap();
        // Interrupted before the terminal record: the phase evidence must survive the crash.
        let writer_join = journal.join.take().unwrap();
        drop(journal.tx);
        writer_join.join().unwrap();
        let got = recover_run_journals(&root).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].outcome, DurableOutcome::Interrupted);
        assert_eq!(got[0].phase_steps, vec![step]);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_phase_start_with_no_end_recovers_as_interrupted() {
        // A started step whose end never reached the file is "interrupted", not lost.
        let Some(root) = super::super::scratch_dir("run-journal-phase-started-only") else { return };
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let started = "{\"kind\":\"started\",\"id\":98,\"started_ms\":1,\"drive\":\"fixture\",\"label\":\"phase start\",\"seed\":null,\"settings\":{}}\n";
        let open = "{\"kind\":\"phase_started\",\"step\":{\"index\":1,\"kind\":\"trim\",\"name\":\"t\",\"params\":\"trim_pct=50\",\"seed\":null,\"start_ms\":2,\"end_ms\":0,\"bytes_written\":0,\"trim_answer\":null,\"telemetry_series\":null,\"outcome\":\"started\"}}\n";
        fs::write(root.join("run-98.jsonl"), format!("{started}{open}")).unwrap();
        let got = recover_run_journals(&root).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].outcome, DurableOutcome::Interrupted);
        assert_eq!(got[0].phase_steps.len(), 1);
        assert_eq!(got[0].phase_steps[0].kind, "trim");
        assert_eq!(got[0].phase_steps[0].outcome, "interrupted", "a step that started and never ended is interrupted");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_phase_end_closes_its_start_so_the_step_is_recovered_once() {
        let Some(root) = super::super::scratch_dir("run-journal-phase-closed") else { return };
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let started = "{\"kind\":\"started\",\"id\":99,\"started_ms\":1,\"drive\":\"fixture\",\"label\":\"phase closed\",\"seed\":null,\"settings\":{}}\n";
        let open = "{\"kind\":\"phase_started\",\"step\":{\"index\":1,\"kind\":\"trim\",\"name\":\"t\",\"params\":\"trim_pct=50\",\"seed\":null,\"start_ms\":2,\"end_ms\":0,\"bytes_written\":0,\"trim_answer\":null,\"telemetry_series\":null,\"outcome\":\"started\"}}\n";
        let end = "{\"kind\":\"phase\",\"step\":{\"index\":1,\"kind\":\"trim\",\"name\":\"t\",\"params\":\"trim_pct=50\",\"seed\":null,\"start_ms\":2,\"end_ms\":3,\"bytes_written\":0,\"trim_answer\":\"TRIM sent\",\"telemetry_series\":null,\"outcome\":\"completed\"}}\n";
        fs::write(root.join("run-99.jsonl"), format!("{started}{open}{end}")).unwrap();
        let got = recover_run_journals(&root).unwrap();
        assert_eq!(got[0].phase_steps.len(), 1, "a start followed by its end is one step, not two");
        assert_eq!(got[0].phase_steps[0].outcome, "completed");
        assert_eq!(got[0].phase_steps[0].end_ms, 3);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[allow(clippy::field_reassign_with_default)] // set field by field after Default; a literal would hide the layout being set
    fn a_phase_start_is_durable_before_the_step_ends() {
        let Some(root) = super::super::scratch_dir("run-journal-phase-start-writer") else { return };
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let mut cfg = super::super::BenchConfig::default();
        cfg.label = "phase start writer".into();
        let mut journal = RunJournal::start(&root, 100, &cfg, "fixture".into()).unwrap();
        let step = PhaseStepRecord { index: 0, kind: "sprandom".into(), name: "pre".into(), params: "spr_op=0.2".into(), seed: Some(7), start_ms: 5, outcome: "started".into(), ..Default::default() };
        journal.phase_started(step.clone()).unwrap();
        // Crash after the start and before any end: the start alone must be on disk.
        let writer_join = journal.join.take().unwrap();
        drop(journal.tx);
        writer_join.join().unwrap();
        let got = recover_run_journals(&root).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].phase_steps.len(), 1);
        assert_eq!(got[0].phase_steps[0].outcome, "interrupted");
        assert_eq!(got[0].phase_steps[0].seed, Some(7));
        assert_eq!(got[0].phase_steps[0].params, "spr_op=0.2");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[allow(clippy::field_reassign_with_default)] // set field by field after Default; a literal would hide the layout being set
    fn the_started_record_carries_the_row_plan_and_an_old_journal_has_none() {
        let Some(root) = super::super::scratch_dir("run-journal-row-plan") else { return };
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        // A run with a trim step: the writer writes the plan into its Started record.
        let mut cfg = super::super::BenchConfig::default();
        cfg.label = "row plan writer".into();
        cfg.tests = vec![super::super::TestSpec { name: "pre trim".into(), step_kind: Some("trim".into()), ..Default::default() }];
        let mut journal = RunJournal::start(&root, 101, &cfg, "fixture".into()).unwrap();
        journal.finish(DurableOutcome::Complete, None).unwrap();
        // A journal written before the plan existed: no row_plan key.
        fs::write(root.join("run-102.jsonl"), "{\"kind\":\"started\",\"id\":102,\"started_ms\":1,\"drive\":\"fixture\",\"label\":\"old\",\"seed\":null,\"settings\":{}}\n").unwrap();
        let got = recover_run_journals(&root).unwrap();
        let new = got.iter().find(|j| j.id == 101).unwrap();
        assert_eq!(new.row_plan.len(), 1);
        assert_eq!(new.row_plan[0].name, "pre trim");
        assert_eq!(new.row_plan[0].step_kind, "trim");
        let old = got.iter().find(|j| j.id == 102).unwrap();
        assert!(old.row_plan.is_empty(), "a journal without the plan loads with none");
        let _ = fs::remove_dir_all(root);
    }
}
