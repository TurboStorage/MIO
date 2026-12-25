//! Per-second history in SQLite for timeline playback.

use crossbeam_channel::{Receiver, Sender};
use rusqlite::{params, Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

#[derive(Clone, Copy, Default, Debug, Serialize, Deserialize)]
pub struct Cnt {
    pub rb: u64,
    pub wb: u64,
    pub ro: u64,
    pub wo: u64,
    pub dl: u64,
    pub rn: u64,
    /// Read/write operations whose byte count is unknown (fanotify). They are in ro/wo; rb/wb exclude them.
    pub ruo: u64,
    pub wuo: u64,
}

#[derive(Serialize, Deserialize)]
pub struct SecondBatch {
    pub sec: u64,
    pub rows: Vec<(Arc<str>, Arc<str>, Cnt)>,
    pub tp: Vec<(Arc<str>, u64, u64)>,
    /// Producer-tagged activity; kept separately from legacy totals so older producers remain compatible.
    #[serde(default)]
    pub activity: Vec<EventActivityRow>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EventActivityRow {
    pub path: Arc<str>,
    pub proc_name: Arc<str>,
    pub category: crate::capture_types::EventCategory,
    pub source: crate::capture_types::EventSource,
    /// Known bytes only: operations with unknown bytes add nothing here.
    pub bytes: u64,
    pub ops: u64,
    /// Operations whose byte count is unknown (fanotify). Stored as a count, never as zero bytes.
    pub unknown_ops: u64,
}

#[derive(Serialize, Clone, Debug)]
pub struct EventActivityPoint {
    pub sec: u64,
    pub path: String,
    pub proc_name: String,
    pub category: crate::capture_types::EventCategory,
    pub source: crate::capture_types::EventSource,
    pub bytes: u64,
    pub ops: u64,
    pub unknown_ops: u64,
}

/// Tagged replay contract. An empty array never means that the producer is unsupported.
#[derive(Serialize, Clone, Debug)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum EventActivityResult {
    Unsupported { reason: String },
    Empty { source: String, coverage: crate::capture_types::ProducerCoverage },
    Data { samples: Vec<EventActivityPoint>, source: String, coverage: crate::capture_types::ProducerCoverage },
    Error { reason: String },
}

/// One closed second of one physical disk, for replay.
pub struct DiskRow {
    pub disk: u32,
    pub s: crate::disk_types::DiskSec,
    pub lat_r: Vec<u64>,
    pub lat_w: Vec<u64>,
    pub sizes: Vec<u64>,
    pub top: Vec<(String, u64, u64)>,
}

/// Explicit per-disk replay result shared by both desktop backends. An available response may contain no samples for
/// the requested time window; unsupported history is separate, and storage/query faults remain `Err`.
#[derive(Serialize, Clone, Debug)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum DiskHistoryResponse<T> {
    Unsupported { reason: String },
    Available {
        samples: T,
        source: String,
        available_metrics: Vec<String>,
        unavailable_metrics: Vec<String>,
    },
}

/// One 10-second system (RAM + GPU + top processes) rollup for 24h history.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SysGpuSnap {
    pub luid: String,
    pub name: String,
    pub dedicated_used: u64,
    pub vram_total: u64,
    pub shared_used: u64,
    pub util: f64,
    pub temp_c: Option<f64>,
    pub power_w: Option<f64>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SysProcSnap {
    pub name: String,
    pub ws: u64,
    pub priv_b: u64,
    pub vram: u64,
    pub gpu_util: f64,
}

pub struct SysRow {
    pub sec: u64,
    pub ram_used: u64,
    pub ram_total: u64,
    pub ram_commit: u64,
    pub ram_standby: u64,
    pub pages_s: f64,
    pub faults_s: f64,
    pub gpus: Vec<SysGpuSnap>,
    pub procs: Vec<SysProcSnap>,
}

#[derive(Serialize, Clone, Debug)]
pub struct SysHistPoint {
    pub sec: u64,
    pub ram_used: u64,
    pub ram_total: u64,
    pub ram_commit: u64,
    pub ram_standby: u64,
    pub pages_s: f64,
    pub faults_s: f64,
    pub gpus: Vec<SysGpuSnap>,
}

#[derive(Serialize, Clone, Debug)]
pub struct SysProcHistPoint {
    pub sec: u64,
    pub ws: u64,
    pub priv_b: u64,
    pub vram: u64,
    pub gpu_util: f64,
}

pub enum Msg {
    Batch(Arc<SecondBatch>),
    Retention(u32),
    /// New size cap in bytes (0 = none).
    Cap(u64),
    /// Manual compaction (history_compact); the result goes back on the channel.
    Compact(Sender<Result<String, String>>),
    Disk(Vec<DiskRow>),
    Sys(SysRow),
}

/// WAL file size the database trims back to after a checkpoint (64 MiB).
const JOURNAL_SIZE_LIMIT: i64 = 64 << 20;

pub fn open(path: &Path) -> rusqlite::Result<Connection> {
    if let Some(d) = path.parent() {
        crate::history_io::ensure_dir(d).map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    }
    let c = Connection::open(path)?;
    c.busy_timeout(Duration::from_secs(5))?;
    // auto_vacuum=INCREMENTAL lets maintain() hand freed pages back to the file system. It takes effect only on a new
    // database (set before the first table); an existing one is never converted automatically: history_compact()
    // does it on request.
    c.execute_batch("PRAGMA auto_vacuum=INCREMENTAL;")?;
    c.execute_batch(
        "PRAGMA journal_mode=WAL;
         PRAGMA synchronous=FULL;
         CREATE TABLE IF NOT EXISTS spill_replay(segment TEXT NOT NULL, line INTEGER NOT NULL, PRIMARY KEY(segment,line));
         CREATE TABLE IF NOT EXISTS paths(id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE);
         CREATE TABLE IF NOT EXISTS procs(id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE);
         CREATE TABLE IF NOT EXISTS io(sec INTEGER NOT NULL, path_id INTEGER NOT NULL, proc_id INTEGER NOT NULL,
             rb INTEGER, wb INTEGER, ro INTEGER, wo INTEGER, dl INTEGER, rn INTEGER, ruo INTEGER NOT NULL DEFAULT 0, wuo INTEGER NOT NULL DEFAULT 0);
         CREATE INDEX IF NOT EXISTS io_sec ON io(sec);
         CREATE TABLE IF NOT EXISTS io_min(min INTEGER NOT NULL, path_id INTEGER NOT NULL, proc_id INTEGER NOT NULL,
             rb INTEGER, wb INTEGER, ro INTEGER, wo INTEGER, dl INTEGER, rn INTEGER, ruo INTEGER NOT NULL DEFAULT 0, wuo INTEGER NOT NULL DEFAULT 0);
         CREATE INDEX IF NOT EXISTS io_min_min ON io_min(min);
         CREATE TABLE IF NOT EXISTS event_activity(sec INTEGER NOT NULL, path_id INTEGER NOT NULL, proc_id INTEGER NOT NULL,
             category TEXT NOT NULL, source TEXT NOT NULL, bytes INTEGER NOT NULL, ops INTEGER NOT NULL,
             unknown_ops INTEGER NOT NULL DEFAULT 0);
         CREATE INDEX IF NOT EXISTS event_activity_sec ON event_activity(sec);
         CREATE TABLE IF NOT EXISTS tp(sec INTEGER NOT NULL, drive TEXT NOT NULL, rb INTEGER, wb INTEGER);
         CREATE INDEX IF NOT EXISTS tp_sec ON tp(sec);
         CREATE TABLE IF NOT EXISTS disk(sec INTEGER NOT NULL, disk INTEGER NOT NULL,
             r_iops REAL, w_iops REAL, r_bps REAL, w_bps REAL, qd_avg REAL, qd_peak REAL,
             r_p50 REAL, r_p99 REAL, w_p50 REAL, w_p99 REAL, r_avg REAL, w_avg REAL,
             size_avg REAL, seq_pct REAL, busy REAL, lat_r TEXT, lat_w TEXT, sizes TEXT, top TEXT,
             PRIMARY KEY(sec, disk));
         CREATE TABLE IF NOT EXISTS sys_sec(sec INTEGER PRIMARY KEY,
             ram_used INTEGER, ram_total INTEGER, ram_commit INTEGER, ram_standby INTEGER,
             pages_s REAL, faults_s REAL, gpus_json TEXT);
         CREATE TABLE IF NOT EXISTS sys_proc(sec INTEGER NOT NULL, name TEXT NOT NULL,
             ws INTEGER, priv_b INTEGER, vram INTEGER, gpu_util REAL);
         CREATE INDEX IF NOT EXISTS sys_proc_sec ON sys_proc(sec);
         CREATE INDEX IF NOT EXISTS sys_proc_name_sec ON sys_proc(name, sec);
         CREATE TABLE IF NOT EXISTS gone_paths(id INTEGER PRIMARY KEY);
         CREATE TABLE IF NOT EXISTS gone_procs(id INTEGER PRIMARY KEY);",
    )?;
    // Databases written before unknown_ops existed: their rows were all known-bytes activity, so they read as 0 unknown.
    if !event_activity_has_unknown_ops(&c)? {
        c.execute_batch("ALTER TABLE event_activity ADD COLUMN unknown_ops INTEGER NOT NULL DEFAULT 0;")?;
    }
    // Same for the per-file tables: rows written before `uo` existed had no unknown-bytes operations.
    for table in ["io", "io_min"] {
        for col in ["ruo", "wuo"] {
            if !has_column(&c, table, col)? {
                c.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {col} INTEGER NOT NULL DEFAULT 0;"))?;
            }
        }
    }
    // An older writer could emit several aggregates for one key on late delivery.
    if !c.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='index' AND name='io_min_key')", [], |r| r.get::<_, bool>(0))? {
        let tx = c.unchecked_transaction()?;
        if tx.query_row("SELECT EXISTS(SELECT 1 FROM io_min GROUP BY min,path_id,proc_id HAVING count(*)>1)", [], |r| r.get::<_, bool>(0))? {
            tx.execute_batch("CREATE TEMP TABLE merged_minutes AS SELECT min,path_id,proc_id,SUM(rb),SUM(wb),SUM(ro),SUM(wo),SUM(dl),SUM(rn),SUM(ruo),SUM(wuo) FROM io_min GROUP BY min,path_id,proc_id;
                DELETE FROM io_min; INSERT INTO io_min(min,path_id,proc_id,rb,wb,ro,wo,dl,rn,ruo,wuo) SELECT * FROM merged_minutes; DROP TABLE merged_minutes;")?;
        }
        tx.execute_batch("CREATE UNIQUE INDEX IF NOT EXISTS io_min_key ON io_min(min,path_id,proc_id)")?;
        tx.commit()?;
    }
    // Indexes for prune_unreferenced (NOT EXISTS probes). Best effort: on an existing database the first build takes
    // time and space; if it fails, history still works and pruning just scans.
    let _ = c.execute_batch(
        "CREATE INDEX IF NOT EXISTS io_path ON io(path_id);
         CREATE INDEX IF NOT EXISTS io_proc ON io(proc_id);
         CREATE INDEX IF NOT EXISTS io_min_path ON io_min(path_id);
         CREATE INDEX IF NOT EXISTS io_min_proc ON io_min(proc_id);
         CREATE INDEX IF NOT EXISTS event_activity_path ON event_activity(path_id);
         CREATE INDEX IF NOT EXISTS event_activity_proc ON event_activity(proc_id);",
    );
    c.pragma_update(None, "journal_size_limit", JOURNAL_SIZE_LIMIT)?;
    let _ = c.execute("UPDATE OR IGNORE disk SET sec = sec - 11644473600 WHERE sec > 10000000000", []);
    Ok(c)
}

/// True while the history writer is opening or recovering the database; readers wait (bounded) so they never open a
/// file that is about to be renamed aside.
static WRITER_STARTING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Fast read-only connection: no DDL, no write lock, 5 s busy timeout, mmap + in-memory temp store. Waits up to 10 s
/// while the writer is still starting. It never creates the database (only the writer does): a missing file is an
/// error, and so is a database whose folder is a junction or link (the writer refuses such a folder, and a reader
/// must not reach through it either). Callers treat the error as "no history".
pub fn open_read(path: &Path) -> rusqlite::Result<Connection> {
    let t = Instant::now();
    while WRITER_STARTING.load(std::sync::atomic::Ordering::Acquire) && t.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(25));
    }
    let refuse = |m: String| rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CANTOPEN), Some(m));
    if read_refused(path) {
        return Err(refuse(format!("history is not read: its folder {} is a link or junction", path.parent().map(|p| p.display().to_string()).unwrap_or_default())));
    }
    if !path.exists() {
        return Err(refuse(format!("no history database at {}", path.display())));
    }
    let c = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    c.busy_timeout(Duration::from_secs(5))?;
    let _ = c.execute_batch("PRAGMA query_only=ON; PRAGMA temp_store=MEMORY; PRAGMA cache_size=-32000; PRAGMA mmap_size=268435456;");
    Ok(c)
}

/// True when history at `db` is refused for reading because its folder is a link or junction (`open_read` errors
/// until that changes; callers back off instead of retrying).
pub fn read_refused(db: &Path) -> bool {
    db.parent().is_some_and(crate::settings::is_reparse_point)
}

/// `open_read` for the query functions: a database that does not exist yet (nothing has been captured) is `None`, so
/// the view shows an empty result rather than an error. A refused folder (link or junction) stays an error, which
/// the UI shows as history unavailable.
fn open_read_opt(path: &Path) -> rusqlite::Result<Option<Connection>> {
    match open_read(path) {
        Ok(c) => Ok(Some(c)),
        Err(_) if !path.exists() && !read_refused(path) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Whether `table` has column `col`. Only called with fixed table names from this file.
fn has_column(c: &Connection, table: &str, col: &str) -> rusqlite::Result<bool> {
    let names = c.prepare(&format!("PRAGMA table_info({table})"))?.query_map([], |r| r.get::<_, String>(1))?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(names.iter().any(|n| n == col))
}

/// Whether event_activity has the unknown_ops column (databases from before it did not).
fn event_activity_has_unknown_ops(c: &Connection) -> rusqlite::Result<bool> {
    has_column(c, "event_activity", "unknown_ops")
}

/// Read typed producer activity for replay. `supported=false` is a platform/producer capability decision made by the
/// caller; SQL failures remain visible as `error`, and a supported query with no rows is explicitly `empty`.
pub fn event_activity(
    db: &Path,
    from: u64,
    to: u64,
    supported: bool,
) -> EventActivityResult {
    if !supported {
        return EventActivityResult::Unsupported { reason: "This collector does not provide typed event activity.".into() };
    }
    let coverage = crate::capture_types::ProducerCoverage::bpftrace_legacy();
    let source = "history:event_activity".to_owned();
    let result = (|| -> rusqlite::Result<Vec<EventActivityPoint>> {
        let Some(c) = open_read_opt(db)? else { return Ok(Vec::new()) };
        // A database from before unknown_ops was never migrated (read-only open): its rows are all known bytes.
        let unknown_ops = if event_activity_has_unknown_ops(&c)? { "a.unknown_ops" } else { "0" };
        let mut st = c.prepare(&format!(
            "SELECT a.sec, p.path, q.name, a.category, a.source, a.bytes, a.ops, {unknown_ops}
             FROM event_activity a JOIN paths p ON p.id=a.path_id JOIN procs q ON q.id=a.proc_id
             WHERE a.sec >= ?1 AND a.sec <= ?2 ORDER BY a.sec DESC, a.bytes DESC, p.path LIMIT 5000",
        ))?;
        let rows = st.query_map(params![from as i64, to as i64], |r| {
            let category: String = r.get(3)?;
            let source: String = r.get(4)?;
            let category = serde_json::from_str(&format!("\"{category}\"")).map_err(|e| rusqlite::Error::FromSqlConversionFailure(3, rusqlite::types::Type::Text, Box::new(e)))?;
            let source = serde_json::from_str(&format!("\"{source}\"")).map_err(|e| rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(e)))?;
            Ok(EventActivityPoint { sec: r.get::<_, i64>(0)? as u64, path: r.get(1)?, proc_name: r.get(2)?, category, source, bytes: r.get::<_, i64>(5)? as u64, ops: r.get::<_, i64>(6)? as u64, unknown_ops: r.get::<_, i64>(7)? as u64 })
        })?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    })();
    match result {
        Ok(samples) if samples.is_empty() => EventActivityResult::Empty { source, coverage },
        Ok(samples) => EventActivityResult::Data { samples, source, coverage },
        Err(e) => EventActivityResult::Error { reason: e.to_string() },
    }
}

/// What the history writer reports to the UI (`history_state` command).
#[derive(Serialize, Clone, Debug, Default)]
pub struct HistoryState {
    /// "starting", "ok", "pruned" (the size limit removed old history), "recovered" (the database was corrupt: it was
    /// kept as `bad_file` and a new one started) or "off" (history is not being written: `error` says why).
    pub status: String,
    /// Size of history.db plus its WAL file, bytes, at the last check.
    pub size_bytes: u64,
    /// History data is kept under this many bytes (pages in use; the file can be a little larger until a checkpoint).
    pub cap_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bad_file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Rows removed by the size limit since startup.
    pub pruned_rows: u64,
    /// Batches whose write failed and was rolled back (nothing cached from them).
    pub failed_writes: u64,
    /// Messages dropped because the writer's queue was full and the spill file could not take them. Kept across restarts.
    pub dropped_msgs: u64,
    /// Seconds of data that did not fit the writer's queue and were parked in the spill file instead of being lost. Kept
    /// across restarts.
    pub spilled_msgs: u64,
    /// Parked seconds the writer has since written to the database.
    pub replayed_msgs: u64,
    /// The database predates incremental vacuum: it works, but its file never shrinks until `history_compact` is run.
    pub convertible: bool,
    /// The last manual compaction, if any ("<ms> ok" or "<ms> failed: reason"); it is never retried automatically.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compact: Option<String>,
    /// The last maintenance run did not finish in its time budget; the rest runs at the next one.
    pub maintenance_pending: bool,
    /// A manual compaction is running (a second request is refused until it ends).
    pub compacting: bool,
    /// Bytes of database pages in use (what the data limit counts; the file plus WAL can be larger), at the last check.
    pub data_bytes: u64,
    /// Oldest second held (the `tp` table), at the last check; None when empty or unknown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oldest_sec: Option<u64>,
}

pub type SharedHistoryState = Arc<parking_lot::Mutex<HistoryState>>;

/// The sending side of the history queue: a full queue drops the message and counts it in `HistoryState`.
#[derive(Clone)]
pub struct HistTx {
    tx: Sender<Msg>,
    state: SharedHistoryState,
    spill: Option<Arc<Spill>>,
}
impl HistTx {
    /// Queues a message. A per-second batch that does not fit the queue is parked in the spill file (the writer replays it
    /// when it catches up) and counted in `spilled_msgs`; anything else that does not fit is dropped and counted.
    pub fn try_send(&self, m: Msg) -> Result<(), ()> {
        match self.tx.try_send(m) {
            Ok(()) => Ok(()),
            Err(e) => {
                if let (Msg::Batch(b), Some(sp)) = (e.into_inner(), &self.spill) {
                    if sp.append(&b) {
                        self.state.lock().spilled_msgs += 1;
                        return Ok(());
                    }
                }
                self.state.lock().dropped_msgs += 1;
                Err(())
            }
        }
    }
}

/// An append-only file of per-second batches (one JSON line each) that did not fit the writer's queue. It has no size
/// limit of its own: a line is refused (and the message dropped and counted) only when it would leave the volume under
/// `spill::free_margin`, or when that volume's free space cannot be read.
pub struct Spill {
    path: PathBuf,
    lock: parking_lot::Mutex<()>,
}
impl Spill {
    fn new(path: PathBuf) -> Self {
        Spill { path, lock: parking_lot::Mutex::new(()) }
    }
    fn append(&self, b: &SecondBatch) -> bool {
        let _g = self.lock.lock();
        let Ok(mut line) = serde_json::to_vec(b) else { return false };
        line.push(b'\n');
        let Some((total, free)) = space_at(&self.path) else { return false };
        if free.saturating_sub(line.len() as u64) < crate::spill::free_margin(total) {
            return false;
        }
        crate::history_io::append_line(&self.path, &line).is_ok()
    }
    fn draining(&self) -> PathBuf { PathBuf::from(format!("{}.draining", self.path.display())) }

    // One immutable segment per rotation. Its nonce and line identify legacy batches too.
    fn replay(&self, mut accept: impl FnMut(&str, usize, SecondBatch) -> bool) -> std::io::Result<(String, u64)> {
        use std::io::BufRead;
        let aside = self.draining();
        let marker = aside.with_extension("draining.id");
        {
            let _g = self.lock.lock();
            if !aside.try_exists()? {
                if marker.try_exists()? { std::fs::remove_file(&marker)?; crate::history_io::sync_parent(&marker)?; }
                std::fs::rename(&self.path, &aside)?;
                crate::history_io::sync_parent(&aside)?;
            }
        }
        let segment = if marker.try_exists()? {
            std::fs::read_to_string(&marker)?
        } else {
            let id = format!("{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(std::io::Error::other)?.as_nanos());
            crate::history_io::save_atomic(&marker, &id)?;
            id
        };
        if segment.is_empty() { return Err(std::io::Error::other("empty spill segment identity")); }
        let mut bad = 0;
        let mut reader = std::io::BufReader::new(std::fs::File::open(&aside)?);
        let mut line = Vec::new();
        let mut i = 0;
        while reader.read_until(b'\n', &mut line)? > 0 {
            i += 1;
            match serde_json::from_slice(&line) {
                Ok(b) if line.ends_with(b"\n") => {
                    if !accept(&segment, i, b) { return Err(std::io::Error::other("spill transaction failed")); }
                }
                _ => bad += 1,
            }
            line.clear();
        }
        drop(reader);
        if bad == 0 {
            std::fs::remove_file(&aside)?;
        } else {
            let quarantine = aside.with_extension(format!("corrupt-{}", now_ms()));
            if quarantine.try_exists()? { return Err(std::io::Error::other("spill quarantine collision")); }
            std::fs::rename(&aside, quarantine)?;
        }
        crate::history_io::sync_parent(&aside)?;
        std::fs::remove_file(marker)?;
        Ok((segment, bad))
    }
    #[cfg(test)]
    fn take_each(&self, mut f: impl FnMut(SecondBatch)) -> u64 {
        self.replay(|_, _, b| { f(b); true }).unwrap().1
    }
    fn exists(&self) -> bool {
        self.path.try_exists().unwrap_or(true) || self.draining().try_exists().unwrap_or(true)
    }
}

fn spill_path(db: &Path) -> PathBuf {
    PathBuf::from(format!("{}.spill", db.display()))
}

fn counters_path(db: &Path) -> PathBuf {
    PathBuf::from(format!("{}.counters", db.display()))
}

/// Writes every parked batch to the database (called when the queue is quiet).
fn drain_spill(spill: &Spill, c: &mut Connection, path_ids: &mut HashMap<Arc<str>, i64>, proc_ids: &mut HashMap<Arc<str>, i64>, minute: &mut MinAcc, state: &SharedHistoryState) {
    if !spill.exists() {
        return;
    }
    let mut ok = 0;
    let mut failure = None;
    let result = spill.replay(|segment, i, b| {
        match write_batch_once(c, &b, path_ids, proc_ids, minute, Some((segment, i))) {
            Ok(inserted) => { ok += u64::from(inserted); true }
            Err(e) => { failure = Some(e.to_string()); false }
        }
    });
    let mut s = state.lock();
    s.replayed_msgs += ok;
    match result {
        Ok((segment, bad)) => {
            s.failed_writes += bad;
            if let Err(e) = c.execute("DELETE FROM spill_replay WHERE segment=?1", [&segment]) { s.error = Some(e.to_string()); }
        }
        Err(e) => { s.failed_writes += 1; s.error = Some(failure.unwrap_or_else(|| e.to_string())); }
    }
}

/// The three message counters survive a restart so a loss is never forgotten.
fn load_counters(db: &Path, state: &SharedHistoryState) {
    if let Some(v) = std::fs::read_to_string(counters_path(db)).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()) {
        let mut s = state.lock();
        let g = |k: &str| v.get(k).and_then(|x| x.as_u64()).unwrap_or(0);
        s.dropped_msgs += g("dropped_msgs");
        s.spilled_msgs += g("spilled_msgs");
        s.replayed_msgs += g("replayed_msgs");
    }
}

fn save_counters(db: &Path, state: &SharedHistoryState) {
    let s = state.lock();
    let v = serde_json::json!({"dropped_msgs": s.dropped_msgs, "spilled_msgs": s.spilled_msgs, "replayed_msgs": s.replayed_msgs});
    drop(s);
    let _ = std::fs::write(counters_path(db), v.to_string());
}

/// Marker kept beside history.db while the app runs; found at startup it means the last run did not exit cleanly, and
/// only then is the (whole-file) quick_check run.
fn running_marker(db: &Path) -> PathBuf {
    PathBuf::from(format!("{}.running", db.display()))
}

/// Called on a clean app exit: removes the running marker.
pub fn mark_clean_exit(db: &Path) {
    let marker = running_marker(db);
    if let Err(e) = std::fs::remove_file(&marker).and_then(|_| crate::history_io::sync_parent(&marker)) {
        if e.kind() != std::io::ErrorKind::NotFound { eprintln!("history exit marker: {e}"); }
    }
}

/// Starts the history writer. `refuse`: history must not be written (for example the data folder is a link); the
/// writer reports "off" with that reason and drops every message.
pub fn spawn_writer(db: PathBuf, retention_hours: u32, cap_bytes: u64, refuse: Option<String>) -> (HistTx, SharedHistoryState) {
    let (tx, rx) = crossbeam_channel::bounded::<Msg>(600);
    let state: SharedHistoryState = Arc::new(parking_lot::Mutex::new(HistoryState { status: "starting".into(), cap_bytes, ..Default::default() }));
    let st = state.clone();
    if let Some(r) = refuse {
        let mut s = state.lock();
        s.status = "off".into();
        s.error = Some(r);
        return (HistTx { tx, state: state.clone(), spill: None }, state.clone());
    }
    let spill = Arc::new(Spill::new(spill_path(&db)));
    let wspill = spill.clone();
    WRITER_STARTING.store(true, std::sync::atomic::Ordering::Release);
    let spawned = std::thread::Builder::new().name("mapio-history".into()).spawn(move || writer(db, rx, retention_hours, cap_bytes, st, wspill));
    if spawned.is_err() {
        WRITER_STARTING.store(false, std::sync::atomic::Ordering::Release);
        let mut s = state.lock();
        s.status = "off".into();
        s.error = Some("the history thread could not be started".into());
    }
    (HistTx { tx, state: state.clone(), spill: Some(spill) }, state)
}

/// Queues a manual compaction for the writer. Refused while one is running (`compacting`), so a second click never
/// queues another; the writer clears the flag when it is done.
pub fn request_compact(tx: &HistTx) -> Result<Receiver<Result<String, String>>, String> {
    let (reply, rx) = crossbeam_channel::bounded(1);
    {
        let mut s = tx.state.lock();
        if s.compacting {
            return Err("compaction already running".into());
        }
        if s.status == "off" {
            return Err(format!("history is off: {}", s.error.clone().unwrap_or_default()));
        }
        s.compacting = true;
    }
    if tx.tx.try_send(Msg::Compact(reply)).is_err() {
        tx.state.lock().compacting = false;
        return Err("the history writer is busy or off".into());
    }
    Ok(rx)
}

/// Data in use and the oldest second, for `HistoryState`.
fn usage(c: &Connection) -> (u64, Option<u64>) {
    let used = db_used_bytes(c).unwrap_or(0);
    let oldest = c.query_row("SELECT MIN(sec) FROM tp", [], |r| r.get::<_, Option<i64>>(0)).ok().flatten().map(|v| v as u64);
    (used, oldest)
}

/// history.db plus its -wal file, bytes.
fn file_bytes(db: &Path) -> u64 {
    let wal = PathBuf::from(format!("{}-wal", db.display()));
    std::fs::metadata(db).map(|m| m.len()).unwrap_or(0) + std::fs::metadata(wal).map(|m| m.len()).unwrap_or(0)
}

/// Sets the state to "off" when the writer thread ends for any reason (queue closed, panic), and clears the starting
/// flag so readers never wait on a dead writer.
struct WriterGuard(SharedHistoryState);
impl Drop for WriterGuard {
    fn drop(&mut self) {
        WRITER_STARTING.store(false, std::sync::atomic::Ordering::Release);
        let mut s = self.0.lock();
        // A writer that died mid-compaction must not leave "compacting" set for good.
        s.compacting = false;
        if s.status != "off" {
            s.status = "off".into();
            s.error = Some(if std::thread::panicking() { "the history writer crashed".into() } else { "the history writer stopped".into() });
        }
    }
}

/// Time a maintenance run may take before it hands the rest to the next run.
const MAINT_BUDGET: Duration = Duration::from_secs(2);

fn writer(db: PathBuf, rx: Receiver<Msg>, mut retention: u32, mut cap: u64, state: SharedHistoryState, spill: Arc<Spill>) {
    let _guard = WriterGuard(state.clone());
    // Legacy swaps may have left the only valid database under the backup name.
    let pre = pre_compact_path(&db);
    let new = new_path(&db);
    let opened = (|| -> Result<_, String> {
        let exists = |p: &Path| p.try_exists().map_err(|e| e.to_string());
        if let Some(p) = db.parent() { crate::history_io::ensure_dir(p).map_err(|e| e.to_string())?; }
        let marker = running_marker(&db);
        let check = exists(&marker)? || !exists(&db)?;
        crate::history_io::save_atomic(&marker, "").map_err(|e| format!("persist history running marker: {e}"))?;
        if exists(&pre)? || exists(&new)? {
            let candidate = if exists(&db)? { &db } else if exists(&pre)? { &pre } else { &new };
            let existing = Connection::open_with_flags(candidate, OpenFlags::SQLITE_OPEN_READ_WRITE).map_err(|e| e.to_string())?;
            validate_history(&existing)?;
            drop(existing);
            if candidate != &db {
                std::fs::rename(candidate, &db).map_err(|e| format!("restore history: {e}"))?;
                crate::history_io::sync_parent(&db).map_err(|e| e.to_string())?;
            }
            let restored = open(&db).map_err(|e| e.to_string())?;
            validate_history(&restored)?;
            let _ = std::fs::remove_file(&new);
            return Ok((restored, None));
        }
        open_or_recover(&db, check).map_err(|e| e.to_string())
    })();
    WRITER_STARTING.store(false, std::sync::atomic::Ordering::Release);
    let mut c = match opened {
        Ok((c, bad)) => {
            let av: i64 = c.query_row("PRAGMA auto_vacuum", [], |r| r.get(0)).unwrap_or(0);
            // A good start (no recovery) ends the grace period of the copy a compaction kept.
            if bad.is_none() {
                let _ = std::fs::remove_file(&pre);
            }
            let mut s = state.lock();
            s.status = if bad.is_some() { "recovered".into() } else { "ok".into() };
            s.bad_file = bad.map(|b| b.display().to_string());
            s.convertible = av != 2;
            s.compact = std::fs::read_to_string(compact_marker(&db)).ok();
            s.size_bytes = file_bytes(&db);
            (s.data_bytes, s.oldest_sec) = usage(&c);
            c
        }
        Err(e) => {
            let mut s = state.lock();
            s.status = "off".into();
            s.error = Some(format!("history could not be opened: {e}"));
            return;
        }
    };
    let mut path_ids: HashMap<Arc<str>, i64> = HashMap::new();
    let mut proc_ids: HashMap<Arc<str>, i64> = HashMap::new();
    // None = maintenance is due now; Some(t) = the last run started at t.
    let mut last_prune: Option<Instant> = None;
    let mut pending = false;
    let mut minute = MinAcc::default();
    if let Err(e) = drop_all_expired(&c, (now_ms() / 1000).saturating_sub(retention as u64 * 3600)) {
        state.lock().error = Some(format!("history maintenance failed: {e}"));
    }
    if let Err(e) = backfill_minutes(&c, now_ms() / 1000 / 60) {
        state.lock().error = Some(format!("history backfill: {e}"));
    }
    load_counters(&db, &state);
    // Batches a crash left parked are written first.
    drain_spill(&spill, &mut c, &mut path_ids, &mut proc_ids, &mut minute, &state);
    let mut saved: (u64, u64, u64) = (0, 0, 0);
    loop {
        let msg = match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(m) => m,
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                // The queue is quiet: catch up on parked batches and keep the counters on disk.
                drain_spill(&spill, &mut c, &mut path_ids, &mut proc_ids, &mut minute, &state);
                let now = { let s = state.lock(); (s.dropped_msgs, s.spilled_msgs, s.replayed_msgs) };
                if now != saved {
                    save_counters(&db, &state);
                    saved = now;
                }
                continue;
            }
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
        };
        match msg {
            Msg::Retention(h) => {
                retention = h;
                last_prune = None;
            }
            Msg::Cap(b) => {
                cap = b;
                state.lock().cap_bytes = b;
                last_prune = None;
            }
            Msg::Compact(reply) => {
                let (res, back) = compact(c, &db);
                let Some(back) = back else {
                    let mut s = state.lock();
                    s.status = "off".into();
                    s.compacting = false;
                    s.error = Some(format!("history was closed for a compaction and could not be reopened: {}", res.err().unwrap_or_default()));
                    return;
                };
                c = back;
                path_ids.clear();
                proc_ids.clear();
                let mut s = state.lock();
                s.compact = std::fs::read_to_string(compact_marker(&db)).ok();
                if res.is_ok() {
                    s.convertible = false;
                }
                s.size_bytes = file_bytes(&db);
                (s.data_bytes, s.oldest_sec) = usage(&c);
                s.compacting = false;
                let _ = reply.send(res);
            }
            Msg::Batch(b) => {
                if let Err(e) = write_batch(&mut c, &b, &mut path_ids, &mut proc_ids, &mut minute) {
                    let parked = spill.append(&b);
                    let mut s = state.lock();
                    s.failed_writes += 1;
                    if parked { s.spilled_msgs += 1; } else { s.dropped_msgs += 1; }
                    s.error = Some(format!("history batch write failed ({e}), {}",
                        if parked { "saved to spill for replay" } else { "spill unavailable, batch dropped" }));
                }
            }
            Msg::Disk(rows) => {
                if let Err(e) = write_disk(&mut c, &rows) {
                    let mut s = state.lock();
                    s.failed_writes += 1;
                    s.error = Some(format!("disk history write: {e}"));
                }
            }
            Msg::Sys(row) => {
                if let Err(e) = write_sys(&mut c, &row) {
                    let mut s = state.lock();
                    s.failed_writes += 1;
                    s.error = Some(format!("system history write: {e}"));
                }
            }
        }
        let every = if pending { Duration::from_secs(10) } else { Duration::from_secs(600) };
        if last_prune.is_none_or(|t| t.elapsed() > every) {
            last_prune = Some(Instant::now());
            let now_s = now_ms() / 1000;
            // Keep the most recent batch's IDs live while maintenance runs.
            let keep_from = if minute.min == 0 { now_s } else { minute.min * 60 };
            let out = maintain(&c, now_s, retention, cap, keep_from, MAINT_BUDGET);
            // Pruned path/proc rows may be cached: drop the caches so a later batch looks them up again.
            path_ids.clear();
            proc_ids.clear();
            let (used, oldest) = usage(&c);
            let mut s = state.lock();
            s.size_bytes = file_bytes(&db);
            (s.data_bytes, s.oldest_sec) = (used, oldest);
            match out {
                Ok(m) => {
                    pending = !m.done;
                    s.maintenance_pending = pending;
                    if m.pruned_rows > 0 {
                        s.pruned_rows += m.pruned_rows;
                        if s.status == "ok" {
                            s.status = "pruned".into();
                        }
                    }
                }
                Err(e) => s.error = Some(format!("history maintenance failed: {e}")),
            }
        }
    }
}

/// What one maintenance run did.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Maint {
    /// Rows the size limit removed.
    pub pruned_rows: u64,
    /// False when the time budget ran out; the rest is done at the next run.
    pub done: bool,
}

/// Page cache of the writer's connection: SQLite's own default between runs, larger while old rows are deleted (each
/// deleted row touches a page of every index, so a small cache reads the same pages again and again).
const IDLE_CACHE_KIB: i64 = 2_000;
const MAINT_CACHE_KIB: i64 = 64_000;

/// Periodic upkeep within `budget`: delete rows older than the retention (in chunks), enforce the size limit (oldest
/// first), drop the `paths`/`procs` rows those deletes left without a reference, give free pages back to the file
/// system, and checkpoint the WAL (trimmed to 64 MiB). Work left over is done at the next run. Nothing at or after
/// `keep_from_s` is deleted: the writer passes the start of the minute it is still summing in memory, whose path/proc
/// ids must not be pruned (a pruned id can be handed to another path, which would credit the minute to the wrong path).
pub fn maintain(c: &Connection, now_s: u64, retention_h: u32, cap_bytes: u64, keep_from_s: u64, budget: Duration) -> rusqlite::Result<Maint> {
    c.pragma_update(None, "cache_size", -MAINT_CACHE_KIB)?;
    let out = maintain_within(c, now_s, retention_h, cap_bytes, keep_from_s, Instant::now() + budget);
    let back = c.pragma_update(None, "cache_size", -IDLE_CACHE_KIB).and_then(|()| c.execute_batch("PRAGMA shrink_memory;"));
    let out = out?;
    back?;
    Ok(out)
}

fn maintain_within(c: &Connection, now_s: u64, retention_h: u32, cap_bytes: u64, keep_from_s: u64, deadline: Instant) -> rusqlite::Result<Maint> {
    let cutoff = now_s.saturating_sub(retention_h as u64 * 3600).min(keep_from_s);
    let mut done = delete_before(c, cutoff, deadline)?.1;
    let mut pruned = 0;
    if done {
        let (n, d) = enforce_cap(c, cap_bytes, keep_from_s, deadline)?;
        pruned = n;
        done = d;
    }
    done = done && prune_gone(c, deadline)? && incremental_vacuum(c, deadline)?;
    c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
    Ok(Maint { pruned_rows: pruned, done })
}

/// Gives the pages on the free list back, 4,000 at a time, until none is left or `deadline` passes. True when none is
/// left. (PRAGMA incremental_vacuum returns a row per step: it must be stepped to the end.)
fn incremental_vacuum(c: &Connection, deadline: Instant) -> rusqlite::Result<bool> {
    if c.query_row("PRAGMA auto_vacuum", [], |r| r.get::<_, i64>(0))? != 2 {
        return Ok(true);
    }
    loop {
        if c.query_row("PRAGMA freelist_count", [], |r| r.get::<_, i64>(0))? == 0 {
            return Ok(true);
        }
        {
            let mut st = c.prepare("PRAGMA incremental_vacuum(4000)")?;
            let mut rows = st.raw_query();
            while rows.next()?.is_some() {}
        }
        // Checked after a step, so every run gets something done.
        if Instant::now() >= deadline {
            return Ok(c.query_row("PRAGMA freelist_count", [], |r| r.get::<_, i64>(0))? == 0);
        }
    }
}

/// The tables whose rows name a path and a program.
const REF_TABLES: [(&str, &str); 3] = [("io", "sec"), ("io_min", "min"), ("event_activity", "sec")];

/// When every file row is older than the cutoff (the app was closed for longer than the retention), empties those
/// tables and `paths`/`procs` whole. That takes seconds; deleting row by row takes many runs. True when it did.
fn drop_all_expired(c: &Connection, cutoff_s: u64) -> rusqlite::Result<bool> {
    let mut any = false;
    for (t, col) in REF_TABLES {
        let before = if col == "min" { cutoff_s as i64 / 60 } else { cutoff_s as i64 };
        match c.query_row(&format!("SELECT MAX({col}) FROM {t}"), [], |r| r.get::<_, Option<i64>>(0))? {
            Some(newest) if newest >= before => return Ok(false),
            Some(_) => any = true,
            None => {}
        }
    }
    if any {
        let tx = c.unchecked_transaction()?;
        tx.execute_batch("DELETE FROM io; DELETE FROM io_min; DELETE FROM event_activity; DELETE FROM paths; DELETE FROM procs; DELETE FROM gone_paths; DELETE FROM gone_procs;")?;
        tx.commit()?;
    }
    Ok(any)
}

/// Deletes rows older than `cutoff_s` from every time table, 20,000 rows at a time, until done or `deadline`. The path
/// and program ids of deleted file rows are noted in `gone_paths`/`gone_procs` in the same transaction, for `prune_gone`.
/// Returns (rows removed, done).
fn delete_before(c: &Connection, cutoff_s: u64, deadline: Instant) -> rusqlite::Result<(u64, bool)> {
    let s = cutoff_s as i64;
    let mut n = 0;
    let jobs = [("io", "sec", s), ("event_activity", "sec", s), ("tp", "sec", s), ("disk", "sec", s), ("sys_sec", "sec", s), ("sys_proc", "sec", s), ("io_min", "min", s / 60)];
    for (t, col, v) in jobs {
        let refs = REF_TABLES.iter().any(|r| r.0 == t);
        let chunk = format!("SELECT rowid FROM {t} WHERE {col} < ?1 ORDER BY {col} LIMIT 20000");
        loop {
            let tx = c.unchecked_transaction()?;
            if refs {
                tx.execute(&format!("INSERT OR IGNORE INTO gone_paths(id) SELECT path_id FROM {t} WHERE rowid IN ({chunk})"), params![v])?;
                tx.execute(&format!("INSERT OR IGNORE INTO gone_procs(id) SELECT proc_id FROM {t} WHERE rowid IN ({chunk})"), params![v])?;
            }
            let k = tx.execute(&format!("DELETE FROM {t} WHERE rowid IN ({chunk})"), params![v])? as u64;
            tx.commit()?;
            n += k;
            if k < 20000 {
                break;
            }
            if Instant::now() >= deadline {
                return Ok((n, false));
            }
        }
    }
    Ok((n, true))
}

/// Condition for a `paths`/`procs` row that no history row refers to (probes the path_id/proc_id indexes).
fn unreferenced(table: &str, col: &str) -> String {
    REF_TABLES.map(|(t, _)| format!("NOT EXISTS (SELECT 1 FROM {t} WHERE {t}.{col} = {table}.id)")).join(" AND ")
}

/// Removes the `paths`/`procs` rows that deleted history rows named and nothing names any more, 5,000 ids at a time,
/// until done or `deadline`. Only ids noted by `delete_before` are looked at. True when none is left to check.
fn prune_gone(c: &Connection, deadline: Instant) -> rusqlite::Result<bool> {
    for (table, gone, col) in [("procs", "gone_procs", "proc_id"), ("paths", "gone_paths", "path_id")] {
        let chunk = format!("SELECT id FROM {gone} ORDER BY id LIMIT 5000");
        loop {
            let tx = c.unchecked_transaction()?;
            tx.execute(&format!("DELETE FROM {table} WHERE id IN ({chunk}) AND {}", unreferenced(table, col)), [])?;
            let k = tx.execute(&format!("DELETE FROM {gone} WHERE id IN ({chunk})"), [])?;
            tx.commit()?;
            if k < 5000 {
                break;
            }
            if Instant::now() >= deadline {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// Removes every `paths` and `procs` row that no history row refers to. It checks all of them, so it runs only when the
/// size limit is still exceeded with nothing else left to delete.
pub fn prune_unreferenced(c: &Connection) -> rusqlite::Result<u64> {
    let a = c.execute(&format!("DELETE FROM paths WHERE {}", unreferenced("paths", "path_id")), [])?;
    let b = c.execute(&format!("DELETE FROM procs WHERE {}", unreferenced("procs", "proc_id")), [])?;
    Ok((a + b) as u64)
}

/// Bytes of pages in use (page_count - freelist_count) x page_size: the size the file shrinks to after a vacuum.
pub fn db_used_bytes(c: &Connection) -> rusqlite::Result<u64> {
    let pages: i64 = c.query_row("PRAGMA page_count", [], |r| r.get(0))?;
    let free: i64 = c.query_row("PRAGMA freelist_count", [], |r| r.get(0))?;
    let size: i64 = c.query_row("PRAGMA page_size", [], |r| r.get(0))?;
    Ok(((pages - free).max(0) * size) as u64)
}

/// Keeps history data under `cap_bytes`: oldest first, each round drops the oldest tenth of the time span still held
/// (at least one minute) from every time table, until the pages in use fit, `deadline` passes or `keep_from_s` is
/// reached (it never deletes at or after it, even if still over). A cap of 0 means no limit. Returns (rows removed,
/// done).
pub fn enforce_cap(c: &Connection, cap_bytes: u64, keep_from_s: u64, deadline: Instant) -> rusqlite::Result<(u64, bool)> {
    if cap_bytes == 0 {
        return Ok((0, true));
    }
    let mut removed = 0u64;
    for _ in 0..64 {
        // Pages freed by deletes stay counted as used by the paths/procs rows until pruned; prune when measuring.
        let checked = prune_gone(c, deadline)?;
        if db_used_bytes(c)? <= cap_bytes {
            return Ok((removed, true));
        }
        if !checked || Instant::now() >= deadline {
            return Ok((removed, false));
        }
        let span: (Option<i64>, Option<i64>) = c.query_row(
            "SELECT MIN(s), MAX(s) FROM (SELECT MIN(sec) AS s FROM io UNION ALL SELECT MAX(sec) FROM io
                UNION ALL SELECT MIN(min) * 60 FROM io_min UNION ALL SELECT MAX(min) * 60 FROM io_min
                UNION ALL SELECT MIN(sec) FROM tp UNION ALL SELECT MAX(sec) FROM tp
                UNION ALL SELECT MIN(sec) FROM disk UNION ALL SELECT MAX(sec) FROM disk
                UNION ALL SELECT MIN(sec) FROM sys_sec UNION ALL SELECT MAX(sec) FROM sys_sec
                UNION ALL SELECT MIN(sec) FROM sys_proc UNION ALL SELECT MAX(sec) FROM sys_proc)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let (Some(lo), Some(hi)) = span else {
            prune_unreferenced(c)?;
            return Ok((removed, true));
        };
        let cut = ((lo + ((hi - lo) / 10).max(60)).max(0) as u64).min(keep_from_s);
        if cut as i64 <= lo {
            prune_unreferenced(c)?;
            return Ok((removed, true));
        }
        let (n, done) = delete_before(c, cut, deadline)?;
        removed += n;
        if !done {
            return Ok((removed, false));
        }
    }
    Ok((removed, true))
}

fn pre_compact_path(db: &Path) -> PathBuf {
    PathBuf::from(format!("{}.pre-compact", db.display()))
}
fn new_path(db: &Path) -> PathBuf {
    PathBuf::from(format!("{}.new", db.display()))
}
fn compact_marker(db: &Path) -> PathBuf {
    PathBuf::from(format!("{}.compact", db.display()))
}

/// The `(total bytes, free bytes)` of the volume holding `path`'s folder (the file itself need not exist). Free is what
/// this user may use (`GetDiskFreeSpaceExW` / `f_bavail`).
#[cfg(windows)]
pub(crate) fn space_at(path: &Path) -> Option<(u64, u64)> {
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let dir = path.parent()?;
    let (mut free, mut total) = (0u64, 0u64);
    // SAFETY: a valid folder name; `free` and `total` are live locals.
    unsafe { GetDiskFreeSpaceExW(&HSTRING::from(dir.as_os_str()), Some(&mut free), Some(&mut total), None) }.ok()?;
    Some((total, free))
}

#[cfg(unix)]
#[allow(clippy::unnecessary_cast)] // statvfs fields are c_ulong / fsblkcnt_t, which differ by target; the casts stay
pub(crate) fn space_at(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::ffi::OsStrExt;
    let dir = std::ffi::CString::new(path.parent()?.as_os_str().as_bytes()).ok()?;
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `dir` is NUL-terminated and `stats` is a valid output buffer.
    if unsafe { libc::statvfs(dir.as_ptr(), stats.as_mut_ptr()) } != 0 { return None; }
    // SAFETY: the successful statvfs call initialized `stats`.
    let stats = unsafe { stats.assume_init() };
    let frsize = stats.f_frsize as u64;
    Some(((stats.f_blocks as u64).saturating_mul(frsize), (stats.f_bavail as u64).saturating_mul(frsize)))
}

/// Tables whose row counts must match between a database and its compacted copy.
const KEY_TABLES: [&str; 8] = ["paths", "procs", "io", "io_min", "tp", "disk", "sys_sec", "sys_proc"];

fn row_counts(c: &Connection) -> rusqlite::Result<Vec<i64>> {
    KEY_TABLES.iter().map(|t| c.query_row(&format!("SELECT COUNT(*) FROM {t}"), [], |r| r.get(0))).collect()
}

fn validate_history(c: &Connection) -> Result<(), String> {
    let ok: String = c.query_row("PRAGMA quick_check", [], |r| r.get(0)).map_err(|e| e.to_string())?;
    if ok != "ok" { return Err(format!("history check: {ok}")); }
    row_counts(c).map_err(|e| e.to_string())?;
    Ok(())
}

fn checkpoint(c: &Connection) -> Result<(), String> {
    let (busy, log, copied): (i64, i64, i64) = c.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(|e| e.to_string())?;
    if busy != 0 || log != copied { return Err(format!("history checkpoint busy ({copied}/{log} frames copied)")); }
    Ok(())
}

/// Keep SQLite in charge of the live database and all WAL files. Only a validated,
/// synced backup is renamed. A failed VACUUM rolls back through SQLite itself.
pub fn compact(c: Connection, db: &Path) -> (Result<String, String>, Option<Connection>) {
    let new = new_path(db);
    let pre = pre_compact_path(db);
    if new.try_exists().unwrap_or(true) || pre.try_exists().unwrap_or(true) {
        return (Err("a compaction already ran; its kept copy is removed at the next good start".into()), Some(c));
    }
    let result = (|| -> Result<String, String> {
        let size = file_bytes(db);
        let (_, free) = space_at(db).ok_or("cannot determine history free space")?;
        if (free as f64) < size as f64 * 2.2 { return Err("insufficient space for history compaction".into()); }
        let sql = |e: rusqlite::Error| e.to_string();
        checkpoint(&c)?;
        let counts = row_counts(&c).map_err(sql)?;
        c.execute("VACUUM INTO ?1", [new.display().to_string()]).map_err(sql)?;
        let backup = Connection::open_with_flags(&new, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(sql)?;
        validate_history(&backup)?;
        if row_counts(&backup).map_err(sql)? != counts { return Err("backup row counts differ".into()); }
        drop(backup);
        std::fs::OpenOptions::new().write(true).open(&new).and_then(|f| f.sync_all()).map_err(|e| e.to_string())?;
        std::fs::rename(&new, &pre).map_err(|e| e.to_string())?;
        crate::history_io::sync_parent(&pre).map_err(|e| e.to_string())?;
        c.execute_batch("PRAGMA auto_vacuum=INCREMENTAL; VACUUM;").map_err(sql)?;
        checkpoint(&c)?;
        validate_history(&c)?;
        if row_counts(&c).map_err(sql)? != counts || c.query_row("PRAGMA auto_vacuum", [], |r| r.get::<_, i64>(0)).map_err(sql)? != 2 {
            return Err("compacted history failed validation; backup retained".into());
        }
        Ok(format!("{size} -> {} bytes; backup kept as history.db.pre-compact until the next good start", file_bytes(db)))
    })();
    let line = match &result { Ok(m) => format!("{} ok: {m}", now_ms()), Err(e) => format!("{} failed: {e}", now_ms()) };
    if let Err(e) = crate::history_io::save_atomic(&compact_marker(db), &line) { eprintln!("history compaction marker: {e}"); }
    (result, Some(c))
}

/// Opens history.db. With `check` (first start, or the last run did not exit cleanly) a quick_check runs too. If SQLite
/// says the file is not a database or is corrupt, the file and its -wal/-shm are renamed `history.db.bad-<ms>*` and a
/// new database is started; if any of those renames fails, the ones done are put back and an error is returned (the
/// writer then reports off). Any other error (locked, no access) is returned as is and nothing is renamed.
pub fn open_or_recover(path: &Path, check: bool) -> rusqlite::Result<(Connection, Option<PathBuf>)> {
    let corrupt = |e: &rusqlite::Error| matches!(e, rusqlite::Error::SqliteFailure(f, _) if matches!(f.code, rusqlite::ErrorCode::NotADatabase | rusqlite::ErrorCode::DatabaseCorrupt));
    let quick = |c: &Connection| -> rusqlite::Result<bool> {
        Ok(c.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))? == "ok")
    };
    match open(path) {
        Ok(c) if !check => return Ok((c, None)),
        Ok(c) => match quick(&c) {
            Ok(true) => return Ok((c, None)),
            Ok(false) => drop(c),
            Err(e) if corrupt(&e) => drop(c),
            Err(e) => return Err(e),
        },
        Err(e) if corrupt(&e) => {}
        Err(e) => return Err(e),
    }
    let ts = now_ms();
    let fail = |m: String| rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CANTOPEN), Some(m));
    let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
    for sfx in ["", "-wal", "-shm"] {
        let from = PathBuf::from(format!("{}{sfx}", path.display()));
        if !sfx.is_empty() && !from.try_exists().map_err(|e| fail(e.to_string()))? {
            continue;
        }
        let to = PathBuf::from(format!("{}.bad-{ts}{sfx}", path.display()));
        if let Err(e) = std::fs::rename(&from, &to) {
            for (a, b) in moved.iter().rev() {
                let _ = std::fs::rename(b, a);
            }
            return Err(fail(format!("could not set the corrupt history aside ({}): {e}", from.display())));
        }
        moved.push((from, to));
    }
    crate::history_io::sync_parent(path).map_err(|e| fail(e.to_string()))?;
    Ok((open(path)?, Some(PathBuf::from(format!("{}.bad-{ts}", path.display())))))
}

/// The id of `v` in `table`: from the committed cache, from this transaction's pending ids, or inserted now (then kept
/// in `pending` only; the caller moves pending ids into the cache after the transaction commits).
fn id_for(c: &rusqlite::Transaction, cache: &HashMap<Arc<str>, i64>, pending: &mut HashMap<Arc<str>, i64>, table: &str, col: &str, v: &Arc<str>) -> rusqlite::Result<i64> {
    if let Some(&id) = cache.get(v).or_else(|| pending.get(v)) {
        return Ok(id);
    }
    c.execute(&format!("INSERT OR IGNORE INTO {table}({col}) VALUES (?1)"), params![&**v])?;
    let id: i64 = c.query_row(&format!("SELECT id FROM {table} WHERE {col} = ?1"), params![&**v], |r| r.get(0))?;
    pending.insert(v.clone(), id);
    Ok(id)
}

/// The latest batch minute and its cached keys, used to protect live IDs during maintenance.
#[derive(Default)]
pub struct MinAcc {
    min: u64,
    rows: HashMap<(i64, i64), Cnt>,
}

/// Fill `io_min` from `io` for whole minutes it is missing (capped to last 24h so startup stays fast).
pub fn backfill_minutes(c: &Connection, cur_min: u64) -> rusqlite::Result<usize> {
    let to_sec = cur_min as i64 * 60;
    let floor_sec = to_sec.saturating_sub(86400);
    let from_sec = floor_sec;
    c.execute(
        "INSERT INTO io_min(min,path_id,proc_id,rb,wb,ro,wo,dl,rn,ruo,wuo)
         SELECT sec / 60, path_id, proc_id, SUM(rb), SUM(wb), SUM(ro), SUM(wo), SUM(dl), SUM(rn), SUM(ruo), SUM(wuo)
         FROM io WHERE sec >= ?1 AND sec < ?2 GROUP BY sec / 60, path_id, proc_id
         ON CONFLICT(min,path_id,proc_id) DO NOTHING",
        params![from_sec, to_sec],
    )
}

/// Writes one second in one transaction. Commit-then-cache: path/proc ids created in it, and its per-minute sums, are
/// kept in memory only after the commit succeeds, so a rolled-back batch leaves no id in the caches that the database
/// does not have (D2). Every minute delta is durable with its raw batch.
pub(crate) fn write_batch(c: &mut Connection, b: &SecondBatch, paths: &mut HashMap<Arc<str>, i64>, procs: &mut HashMap<Arc<str>, i64>, minute: &mut MinAcc) -> rusqlite::Result<()> {
    write_batch_once(c, b, paths, procs, minute, None).map(|_| ())
}

fn write_batch_once(c: &mut Connection, b: &SecondBatch, paths: &mut HashMap<Arc<str>, i64>, procs: &mut HashMap<Arc<str>, i64>, minute: &mut MinAcc, replay: Option<(&str, usize)>) -> rusqlite::Result<bool> {
    let tx = c.transaction()?;
    if let Some((id, i)) = replay {
        if tx.execute("INSERT OR IGNORE INTO spill_replay(segment,line) VALUES(?1,?2)", params![id, i as i64])? == 0 {
            return Ok(false);
        }
    }
    let m = b.sec / 60;
    let new_minute = m != minute.min;
    let mut new_paths: HashMap<Arc<str>, i64> = HashMap::new();
    let mut new_procs: HashMap<Arc<str>, i64> = HashMap::new();
    let mut delta: HashMap<(i64, i64), Cnt> = HashMap::new();
    {
        for (path, proc_name, n) in &b.rows {
            let pid = id_for(&tx, paths, &mut new_paths, "paths", "path", path)?;
            let qid = id_for(&tx, procs, &mut new_procs, "procs", "name", proc_name)?;
            let mut st = tx.prepare_cached("INSERT INTO io(sec,path_id,proc_id,rb,wb,ro,wo,dl,rn,ruo,wuo) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)")?;
            st.execute(params![b.sec as i64, pid, qid, n.rb as i64, n.wb as i64, n.ro as i64, n.wo as i64, n.dl as i64, n.rn as i64, n.ruo as i64, n.wuo as i64])?;
            let e = delta.entry((pid, qid)).or_default();
            e.rb += n.rb;
            e.wb += n.wb;
            e.ro += n.ro;
            e.wo += n.wo;
            e.dl += n.dl;
            e.rn += n.rn;
            e.ruo += n.ruo;
            e.wuo += n.wuo;
        }
        let mut activity_st = tx.prepare_cached("INSERT INTO event_activity(sec,path_id,proc_id,category,source,bytes,ops,unknown_ops) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)")?;
        for activity in &b.activity {
            let pid = id_for(&tx, paths, &mut new_paths, "paths", "path", &activity.path)?;
            let qid = id_for(&tx, procs, &mut new_procs, "procs", "name", &activity.proc_name)?;
            activity_st.execute(params![b.sec as i64, pid, qid, activity.category.as_str(), activity.source.as_str(), activity.bytes as i64, activity.ops as i64, activity.unknown_ops as i64])?;
        }
        let mut st = tx.prepare_cached("INSERT INTO tp(sec,drive,rb,wb) VALUES (?1,?2,?3,?4)")?;
        for (d, r, w) in &b.tp {
            st.execute(params![b.sec as i64, &**d, *r as i64, *w as i64])?;
        }
    }
    // Commit raw data, rollup and spill receipt together, regardless of delivery order.
    {
        let mut rollup = tx.prepare_cached("INSERT INTO io_min(min,path_id,proc_id,rb,wb,ro,wo,dl,rn,ruo,wuo)
            VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
            ON CONFLICT(min,path_id,proc_id) DO UPDATE SET rb=rb+excluded.rb,wb=wb+excluded.wb,
            ro=ro+excluded.ro,wo=wo+excluded.wo,dl=dl+excluded.dl,rn=rn+excluded.rn,ruo=ruo+excluded.ruo,wuo=wuo+excluded.wuo")?;
        for (&(pid, qid), n) in &delta {
            rollup.execute(params![m as i64, pid, qid, n.rb as i64, n.wb as i64, n.ro as i64, n.wo as i64, n.dl as i64, n.rn as i64, n.ruo as i64, n.wuo as i64])?;
        }
    }
    tx.commit()?;
    paths.extend(new_paths);
    procs.extend(new_procs);
    if new_minute {
        minute.rows.clear();
        minute.min = m;
    }
    for (k, n) in delta {
        let e = minute.rows.entry(k).or_default();
        e.rb += n.rb;
        e.wb += n.wb;
        e.ro += n.ro;
        e.wo += n.wo;
        e.dl += n.dl;
        e.rn += n.rn;
        e.ruo += n.ruo;
        e.wuo += n.wuo;
    }
    Ok(true)
}

#[derive(Serialize)]
pub struct TpPoint {
    pub t: u64,
    pub d: String,
    pub r: u64,
    pub w: u64,
}

/// Throughput per drive between two times (seconds), bucketed into `step`-second bins, plus oldest timestamp.
pub fn timeline_with_oldest(db: &Path, from: u64, to: u64, step: u64) -> rusqlite::Result<(Vec<TpPoint>, Option<u64>)> {
    let Some(c) = open_read_opt(db)? else { return Ok(Default::default()) };
    let step = step.max(1) as i64;
    let mut st = c.prepare("SELECT (sec / ?3) * ?3 AS b, drive, SUM(rb), SUM(wb) FROM tp WHERE sec >= ?1 AND sec <= ?2 GROUP BY b, drive ORDER BY b")?;
    let points: Vec<TpPoint> = st
        .query_map(params![from as i64, to as i64, step], |r| {
            Ok(TpPoint { t: r.get::<_, i64>(0)? as u64, d: r.get(1)?, r: r.get::<_, i64>(2)? as u64, w: r.get::<_, i64>(3)? as u64 })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let oldest: Option<u64> = c
        .query_row("SELECT MIN(sec) FROM tp", [], |r| r.get::<_, Option<i64>>(0))
        .ok()
        .flatten()
        .map(|s| s as u64 * 1000);
    Ok((points, oldest))
}

/// Throughput per drive between two times (seconds), bucketed into `step`-second bins.
#[allow(dead_code)] // no caller in the tree yet
pub fn timeline(db: &Path, from: u64, to: u64, step: u64) -> rusqlite::Result<Vec<TpPoint>> {
    Ok(timeline_with_oldest(db, from, to, step)?.0)
}

pub struct HistRow {
    pub sec: u64,
    pub path: Arc<str>,
    pub proc_name: Arc<str>,
    pub n: Cnt,
}

/// Fast hybrid replay fetch: uses pre-aggregated `io_min` for older lookback (>15s ago) and raw `io`
/// for the last 15 seconds around `to` — 30x–60x faster than scanning 600k raw rows.
/// Streams every row of a replay frame's span to `on_row`, with no row limit (no truncated frame;
/// memory holds the caller's tree, not the rows). Returns how many rows were streamed.
pub fn rows_for_frame(db: &Path, from: u64, to: u64, on_row: &mut dyn FnMut(HistRow)) -> rusqlite::Result<u64> {
    let Some(c) = open_read_opt(db)? else { return Ok(0) };
    let mut path_cache: HashMap<String, Arc<str>> = HashMap::new();
    let mut proc_cache: HashMap<String, Arc<str>> = HashMap::new();
    let mut total: u64 = 0;

    let raw_from = to.saturating_sub(15).max(from);
    let intern = |cache: &mut HashMap<String, Arc<str>>, s: String| -> Arc<str> {
        if let Some(a) = cache.get(s.as_str()) {
            return a.clone();
        }
        let a: Arc<str> = Arc::from(s.as_str());
        cache.insert(s, a.clone());
        a
    };

    // 1. Older lookback from per-minute rollups (`io_min`)
    if raw_from > from + 60 {
        let m_from = (from / 60) as i64;
        let m_to = (raw_from / 60) as i64;
        let mut st = c.prepare(
            "SELECT io_min.min * 60 + 30, paths.path, procs.name, rb, wb, ro, wo, dl, rn, ruo, wuo FROM io_min
             JOIN paths ON paths.id = io_min.path_id JOIN procs ON procs.id = io_min.proc_id
             WHERE io_min.min >= ?1 AND io_min.min < ?2",
        )?;
        let mut q = st.query(params![m_from, m_to])?;
        while let Some(r) = q.next()? {
            total += 1;
            let path = intern(&mut path_cache, r.get(1)?);
            let proc_name = intern(&mut proc_cache, r.get(2)?);
            on_row(HistRow {
                sec: r.get::<_, i64>(0)? as u64,
                path,
                proc_name,
                n: Cnt {
                    rb: r.get::<_, i64>(3)? as u64,
                    wb: r.get::<_, i64>(4)? as u64,
                    ro: r.get::<_, i64>(5)? as u64,
                    wo: r.get::<_, i64>(6)? as u64,
                    dl: r.get::<_, i64>(7)? as u64,
                    rn: r.get::<_, i64>(8)? as u64,
                    ruo: r.get::<_, i64>(9)? as u64,
                    wuo: r.get::<_, i64>(10)? as u64,
                },
            });
        }
    }

    // 2. Recent 15s around the playhead from raw `io` for exact 1s heat + feed
    let mut st = c.prepare(
        "SELECT io.sec, paths.path, procs.name, rb, wb, ro, wo, dl, rn, ruo, wuo FROM io
         JOIN paths ON paths.id = io.path_id JOIN procs ON procs.id = io.proc_id
         WHERE io.sec >= ?1 AND io.sec <= ?2",
    )?;
    let mut q = st.query(params![raw_from as i64, to as i64])?;
    while let Some(r) = q.next()? {
        total += 1;
        let path = intern(&mut path_cache, r.get(1)?);
        let proc_name = intern(&mut proc_cache, r.get(2)?);
        on_row(HistRow {
            sec: r.get::<_, i64>(0)? as u64,
            path,
            proc_name,
            n: Cnt {
                rb: r.get::<_, i64>(3)? as u64,
                wb: r.get::<_, i64>(4)? as u64,
                ro: r.get::<_, i64>(5)? as u64,
                wo: r.get::<_, i64>(6)? as u64,
                dl: r.get::<_, i64>(7)? as u64,
                rn: r.get::<_, i64>(8)? as u64,
                ruo: r.get::<_, i64>(9)? as u64,
                wuo: r.get::<_, i64>(10)? as u64,
            },
        });
    }
    Ok(total)
}

/// Rows between two times (seconds), at most `limit` (newest kept).
#[cfg(test)]
pub fn rows(db: &Path, from: u64, to: u64, limit: usize) -> rusqlite::Result<Vec<HistRow>> {
    let Some(c) = open_read_opt(db)? else { return Ok(Default::default()) };
    let mut st = c.prepare(
        "SELECT io.sec, paths.path, procs.name, rb, wb, ro, wo, dl, rn, ruo, wuo FROM io
         JOIN paths ON paths.id = io.path_id JOIN procs ON procs.id = io.proc_id
         WHERE io.sec >= ?1 AND io.sec <= ?2 ORDER BY io.sec DESC LIMIT ?3",
    )?;
    let mut path_cache: HashMap<String, Arc<str>> = HashMap::new();
    let mut proc_cache: HashMap<String, Arc<str>> = HashMap::new();
    let mut out = Vec::new();
    let mut q = st.query(params![from as i64, to as i64, limit as i64])?;
    while let Some(r) = q.next()? {
        let p: String = r.get(1)?;
        let n: String = r.get(2)?;
        let path = if let Some(a) = path_cache.get(p.as_str()) {
            a.clone()
        } else {
            let a: Arc<str> = Arc::from(p.as_str());
            path_cache.insert(p, a.clone());
            a
        };
        let proc_name = if let Some(a) = proc_cache.get(n.as_str()) {
            a.clone()
        } else {
            let a: Arc<str> = Arc::from(n.as_str());
            proc_cache.insert(n, a.clone());
            a
        };
        out.push(HistRow {
            sec: r.get::<_, i64>(0)? as u64,
            path,
            proc_name,
            n: Cnt {
                rb: r.get::<_, i64>(3)? as u64,
                wb: r.get::<_, i64>(4)? as u64,
                ro: r.get::<_, i64>(5)? as u64,
                wo: r.get::<_, i64>(6)? as u64,
                dl: r.get::<_, i64>(7)? as u64,
                rn: r.get::<_, i64>(8)? as u64,
                ruo: r.get::<_, i64>(9)? as u64,
                wuo: r.get::<_, i64>(10)? as u64,
            },
        });
    }
    out.reverse();
    Ok(out)
}

#[derive(serde::Serialize)]
pub struct Series {
    pub p: String,
    pub r: Vec<f64>,
    pub w: Vec<f64>,
    pub total: f64,
}

#[derive(serde::Serialize)]
pub struct SeriesSet {
    pub from: u64,
    pub step: u64,
    pub n: usize,
    pub series: Vec<Series>,
    pub truncated: bool,
}

/// The child of `focus` that `path` lies under ("" focus -> drive or Linux root).
pub fn child_of(path: &str, focus: &str) -> Option<String> {
    if path.starts_with('/') {
        if focus.is_empty() { return Some("/".to_string()); }
        let focus = if focus.starts_with('/') { let f = focus.trim_end_matches('/'); if f.is_empty() { "/" } else { f } } else { focus };
        let rest = if focus == "/" { path.strip_prefix('/')? } else { path.strip_prefix(focus)?.strip_prefix('/')? };
        if rest.is_empty() { return None; }
        let end = path.len() - rest.len() + rest.find('/').unwrap_or(rest.len());
        return Some(path[..end].to_string());
    }
    if focus.starts_with('/') { return None; }
    if focus.is_empty() {
        let end = path.find('\\').unwrap_or(path.len());
        return Some(path[..end].to_string());
    }
    let head = path.get(..focus.len())?;
    if !head.eq_ignore_ascii_case(focus) || path.as_bytes().get(focus.len()) != Some(&b'\\') {
        return None;
    }
    let rest = &path[focus.len() + 1..];
    let end = rest.find('\\').map(|i| focus.len() + 1 + i).unwrap_or(path.len());
    Some(path[..end].to_string())
}

/// One summed row: totals for a path and process inside time bucket `b`.
#[derive(Clone)]
pub struct AggRow {
    pub path: Arc<str>,
    pub proc_name: Arc<str>,
    pub b: u64,
    pub n: Cnt,
}

/// Fast path-only aggregate row for the File Tree view (joins `paths` only for the top N rows).
pub struct TopFileRow {
    pub path: String,
    pub rb: u64,
    pub wb: u64,
    pub ops: u64,
    /// Operations whose byte count is unknown (fanotify); rb/wb exclude them.
    pub uo: u64,
}

/// Top `limit` files by bytes moved in `[from, to]`, grouping by `path_id` before joining `paths`.
pub fn top_files(db: &Path, from: u64, to: u64, limit: usize) -> rusqlite::Result<Vec<TopFileRow>> {
    let Some(c) = open_read_opt(db)? else { return Ok(Default::default()) };
    let (from, to) = (from as i64, to as i64);
    let flushed: Option<i64> = c.query_row("SELECT MAX(min) FROM io_min", [], |r| r.get(0))?;
    let m_from = (from + 59) / 60;
    let mut m_to = (to + 1) / 60;
    if to - from < 600 {
        m_to = m_from;
    }
    m_to = m_to.min(flushed.map(|f| f + 1).unwrap_or(m_from)).max(m_from);
    let (s1_to, s2_from) = if m_to > m_from { (m_from * 60, m_to * 60) } else { (to + 1, to + 1) };
    let mut st = c.prepare_cached(
        "WITH top AS (
             SELECT path_id, SUM(rb) AS rb, SUM(wb) AS wb, SUM(ro + wo + dl + rn) AS ops, SUM(ruo + wuo) AS uo FROM (
                 SELECT path_id, rb, wb, ro, wo, dl, rn, ruo, wuo FROM io_min WHERE min >= ?1 AND min < ?2
                 UNION ALL
                 SELECT path_id, rb, wb, ro, wo, dl, rn, ruo, wuo FROM io WHERE sec >= ?3 AND sec < ?4
                 UNION ALL
                 SELECT path_id, rb, wb, ro, wo, dl, rn, ruo, wuo FROM io WHERE sec >= ?5 AND sec <= ?6
             )
             GROUP BY path_id
             ORDER BY SUM(rb + wb) DESC
             LIMIT ?7
         )
         SELECT p.path, top.rb, top.wb, top.ops, top.uo FROM top JOIN paths p ON p.id = top.path_id",
    )?;
    let rows = st.query_map(params![m_from, m_to, from, s1_to, s2_from, to, limit as i64], |r| {
        Ok(TopFileRow {
            path: r.get(0)?,
            rb: r.get::<_, Option<i64>>(1)?.unwrap_or(0).max(0) as u64,
            wb: r.get::<_, Option<i64>>(2)?.unwrap_or(0).max(0) as u64,
            ops: r.get::<_, Option<i64>>(3)?.unwrap_or(0).max(0) as u64,
            uo: r.get::<_, Option<i64>>(4)?.unwrap_or(0).max(0) as u64,
        })
    })?;
    rows.collect()
}

use std::sync::{Mutex, OnceLock};

struct AggCacheEntry {
    key: (PathBuf, u64, u64, u64, String),
    at: Instant,
    rows: Arc<Vec<AggRow>>,
}

static AGG_CACHE: OnceLock<Mutex<Vec<AggCacheEntry>>> = OnceLock::new();
static AGG_FLIGHT: OnceLock<Mutex<()>> = OnceLock::new();

fn like_prefix(focus: &str) -> String {
    let focus = if focus.starts_with('/') { let f = focus.trim_end_matches('/'); if f.is_empty() { "/" } else { f } } else { focus };
    let mut out = String::with_capacity(focus.len() + 8);
    for ch in focus.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(ch);
    }
    if focus.starts_with('/') {
        if focus != "/" { out.push('/'); }
        out.push('%');
    } else {
        out.push_str("\\\\%");
    }
    out
}

/// Sums per path, process and `step`-second bucket between `from` and `to` (seconds, inclusive),
/// singleflight + 4 s TTL cached so concurrent Rankings columns (`folders`, `files`, `procs`, `drives`)
/// share a single SQLite scan instead of running 4–8 identical full-table scans in parallel.
pub fn agg_cached(db: &Path, from: u64, to: u64, step: u64, focus: &str) -> rusqlite::Result<Arc<Vec<AggRow>>> {
    let key = (db.to_path_buf(), from / 5, to / 5, step, if focus.starts_with('/') { focus.to_string() } else { focus.to_ascii_lowercase() });
    let cache = AGG_CACHE.get_or_init(|| Mutex::new(Vec::new()));
    if let Ok(mut g) = cache.lock() {
        g.retain(|e| e.at.elapsed() < Duration::from_secs(6));
        if let Some(hit) = g.iter().find(|e| e.key == key) {
            return Ok(hit.rows.clone());
        }
    }
    let _flight = AGG_FLIGHT.get_or_init(|| Mutex::new(())).lock();
    if let Ok(mut g) = cache.lock() {
        g.retain(|e| e.at.elapsed() < Duration::from_secs(6));
        if let Some(hit) = g.iter().find(|e| e.key == key) {
            return Ok(hit.rows.clone());
        }
    }
    let Some(c) = open_read_opt(db)? else { return Ok(Default::default()) };
    let rows = Arc::new(agg_conn_focus(&c, from, to, step, focus)?);
    if let Ok(mut g) = cache.lock() {
        g.retain(|e| e.key != key && e.at.elapsed() < Duration::from_secs(6));
        if g.len() >= 3 {
            g.remove(0);
        }
        g.push(AggCacheEntry { key, at: Instant::now(), rows: rows.clone() });
    }
    Ok(rows)
}

/// Sums per path, process and `step`-second bucket between `from` and `to` (seconds, inclusive),
/// added up in SQLite so nothing is cut off. Whole minutes come from `io_min`, the edges from `io`.
pub fn agg(db: &Path, from: u64, to: u64, step: u64) -> rusqlite::Result<Vec<AggRow>> {
    let Some(c) = open_read_opt(db)? else { return Ok(Default::default()) };
    agg_conn(&c, from, to, step)
}

pub fn agg_conn(c: &Connection, from: u64, to: u64, step: u64) -> rusqlite::Result<Vec<AggRow>> {
    agg_conn_focus(c, from, to, step, "")
}

pub fn agg_conn_focus(c: &Connection, from: u64, to: u64, step: u64, focus: &str) -> rusqlite::Result<Vec<AggRow>> {
    let step = step.max(1) as i64;
    let (from, to) = (from as i64, to as i64);
    // Minutes wholly inside the window that are already written to io_min.
    let flushed: Option<i64> = c.query_row("SELECT MAX(min) FROM io_min", [], |r| r.get(0))?;
    let m_from = (from + 59) / 60;
    let mut m_to = (to + 1) / 60; // exclusive
    if to - from < 120 {
        m_to = m_from; // very short windows (<2 min): per-second table only
    }
    m_to = m_to.min(flushed.map(|f| f + 1).unwrap_or(m_from)).max(m_from);
    let (s1_to, s2_from) = if m_to > m_from { (m_from * 60, m_to * 60) } else { (to + 1, to + 1) };
    let mut path_cache: HashMap<String, Arc<str>> = HashMap::new();
    let mut proc_cache: HashMap<String, Arc<str>> = HashMap::new();
    let mut out = Vec::new();
    let mut st = if focus.is_empty() {
        c.prepare_cached(
            "SELECT p.path, q.name, (x.t - ?1) / ?2 AS b, SUM(x.rb), SUM(x.wb), SUM(x.ro), SUM(x.wo), SUM(x.dl), SUM(x.rn), SUM(x.ruo), SUM(x.wuo) FROM (
                 SELECT min * 60 AS t, path_id, proc_id, rb, wb, ro, wo, dl, rn, ruo, wuo FROM io_min WHERE min >= ?3 AND min < ?4
                 UNION ALL
                 SELECT sec AS t, path_id, proc_id, rb, wb, ro, wo, dl, rn, ruo, wuo FROM io WHERE sec >= ?1 AND sec < ?5
                 UNION ALL
                 SELECT sec AS t, path_id, proc_id, rb, wb, ro, wo, dl, rn, ruo, wuo FROM io WHERE sec >= ?6 AND sec <= ?7
             ) x JOIN paths p ON p.id = x.path_id JOIN procs q ON q.id = x.proc_id
             GROUP BY x.path_id, x.proc_id, b",
        )?
    } else {
        c.prepare_cached(
            "SELECT p.path, q.name, (x.t - ?1) / ?2 AS b, SUM(x.rb), SUM(x.wb), SUM(x.ro), SUM(x.wo), SUM(x.dl), SUM(x.rn), SUM(x.ruo), SUM(x.wuo) FROM (
                 SELECT min * 60 AS t, path_id, proc_id, rb, wb, ro, wo, dl, rn, ruo, wuo FROM io_min WHERE min >= ?3 AND min < ?4
                 UNION ALL
                 SELECT sec AS t, path_id, proc_id, rb, wb, ro, wo, dl, rn, ruo, wuo FROM io WHERE sec >= ?1 AND sec < ?5
                 UNION ALL
                 SELECT sec AS t, path_id, proc_id, rb, wb, ro, wo, dl, rn, ruo, wuo FROM io WHERE sec >= ?6 AND sec <= ?7
             ) x JOIN paths p ON p.id = x.path_id JOIN procs q ON q.id = x.proc_id
             WHERE p.path LIKE ?8 ESCAPE '\\'
             GROUP BY x.path_id, x.proc_id, b",
        )?
    };
    let pat = if focus.is_empty() { String::new() } else { like_prefix(focus) };
    let mut q = if focus.is_empty() {
        st.query(params![from, step, m_from, m_to, s1_to, s2_from, to])?
    } else {
        st.query(params![from, step, m_from, m_to, s1_to, s2_from, to, pat])?
    };
    while let Some(r) = q.next()? {
        let p: String = r.get(0)?;
        // SQLite LIKE is ASCII case-insensitive; Linux paths are not. The SQL pattern
        // is a broad prefilter and this boundary-aware check supplies exact semantics.
        if focus.starts_with('/') && child_of(&p, focus).is_none() { continue; }
        let n: String = r.get(1)?;
        let path = if let Some(a) = path_cache.get(p.as_str()) {
            a.clone()
        } else {
            let a: Arc<str> = Arc::from(p.as_str());
            path_cache.insert(p, a.clone());
            a
        };
        let proc_name = if let Some(a) = proc_cache.get(n.as_str()) {
            a.clone()
        } else {
            let a: Arc<str> = Arc::from(n.as_str());
            proc_cache.insert(n, a.clone());
            a
        };
        let g = |i: usize| -> rusqlite::Result<u64> { Ok(r.get::<_, Option<i64>>(i)?.unwrap_or(0).max(0) as u64) };
        out.push(AggRow { path, proc_name, b: r.get::<_, i64>(2)?.max(0) as u64, n: Cnt { rb: g(3)?, wb: g(4)?, ro: g(5)?, wo: g(6)?, dl: g(7)?, rn: g(8)?, ruo: g(9)?, wuo: g(10)? } });
    }
    Ok(out)
}

/// Read/write bytes per second for each child of `focus`, bucketed by `step` seconds; the top `top` children are kept.
/// Fast path: when `focus` is empty ("This PC"), reads directly from the lightweight `tp` drive table (<2ms);
/// when focused on a folder, skips the `procs` join completely and filters `paths` by `focus` prefix in SQL.
#[cfg(test)]
pub fn series(db: &Path, focus: &str, from: u64, to: u64, step: u64, top: usize) -> rusqlite::Result<SeriesSet> {
    series_into(db, focus, from, to, step, top, &mut HashMap::new())
}

#[cfg(test)]
fn series_into(
    db: &Path,
    focus: &str,
    from: u64,
    to: u64,
    step: u64,
    top: usize,
    map: &mut HashMap<String, (Vec<f64>, Vec<f64>, f64)>,
) -> rusqlite::Result<SeriesSet> {
    let step = step.max(1);
    let n = ((to.saturating_sub(from)) / step + 1) as usize;
    let Some(c) = open_read_opt(db)? else { return Ok(SeriesSet { from, step, n, series: Vec::new(), truncated: false }) };

    if focus.is_empty() {
        let mut st = c.prepare_cached(
            "SELECT drive, (sec - ?1) / ?2 AS b, SUM(rb), SUM(wb) FROM tp WHERE sec >= ?1 AND sec <= ?3 GROUP BY drive, b",
        )?;
        let mut q = st.query(params![from as i64, step as i64, to as i64])?;
        while let Some(r) = q.next()? {
            let drv: String = r.get(0)?;
            let b = r.get::<_, i64>(1)?.max(0) as usize;
            if b >= n {
                continue;
            }
            let rb = r.get::<_, Option<i64>>(2)?.unwrap_or(0).max(0) as f64;
            let wb = r.get::<_, Option<i64>>(3)?.unwrap_or(0).max(0) as f64;
            let e = map.entry(drv).or_insert_with(|| (vec![0.0; n], vec![0.0; n], 0.0));
            e.0[b] += rb / step as f64;
            e.1[b] += wb / step as f64;
            e.2 += rb + wb;
        }
    } else {
        let (from_i, to_i, step_i) = (from as i64, to as i64, step as i64);
        let flushed: Option<i64> = c.query_row("SELECT MAX(min) FROM io_min", [], |r| r.get(0))?;
        let m_from = (from_i + 59) / 60;
        let mut m_to = (to_i + 1) / 60;
        // io_min holds whole minutes only, so it is read only when a bin is a minute or longer; shorter steps need per-second rows.
        if step < 60 || to_i - from_i < 120 {
            m_to = m_from;
        }
        m_to = m_to.min(flushed.map(|f| f + 1).unwrap_or(m_from)).max(m_from);
        let (s1_to, s2_from) = if m_to > m_from { (m_from * 60, m_to * 60) } else { (to_i + 1, to_i + 1) };
        let pat = like_prefix(focus);
        let mut st = c.prepare_cached(
            "SELECT p.path, (x.t - ?1) / ?2 AS b, SUM(x.rb), SUM(x.wb) FROM (
                 SELECT min * 60 AS t, path_id, rb, wb FROM io_min WHERE min >= ?3 AND min < ?4
                 UNION ALL
                 SELECT sec AS t, path_id, rb, wb FROM io WHERE sec >= ?1 AND sec < ?5
                 UNION ALL
                 SELECT sec AS t, path_id, rb, wb FROM io WHERE sec >= ?6 AND sec <= ?7
             ) x JOIN paths p ON p.id = x.path_id
             WHERE p.path LIKE ?8 ESCAPE '\\'
             GROUP BY x.path_id, b",
        )?;
        let mut q = st.query(params![from_i, step_i, m_from, m_to, s1_to, s2_from, to_i, pat])?;
        while let Some(r) = q.next()? {
            let path: String = r.get(0)?;
            let Some(ch) = child_of(&path, focus) else { continue };
            let b = r.get::<_, i64>(1)?.max(0) as usize;
            if b >= n {
                continue;
            }
            let rb = r.get::<_, Option<i64>>(2)?.unwrap_or(0).max(0) as f64;
            let wb = r.get::<_, Option<i64>>(3)?.unwrap_or(0).max(0) as f64;
            let e = map.entry(ch).or_insert_with(|| (vec![0.0; n], vec![0.0; n], 0.0));
            e.0[b] += rb / step as f64;
            e.1[b] += wb / step as f64;
            e.2 += rb + wb;
        }
    }

    Ok(finalize_series(from, step, n, top, map))
}

fn finalize_series(
    from: u64,
    step: u64,
    n: usize,
    top: usize,
    map: &mut HashMap<String, (Vec<f64>, Vec<f64>, f64)>,
) -> SeriesSet {
    let mut v: Vec<Series> = map.drain().map(|(p, (r, w, total))| Series { p, r, w, total }).collect();
    v.sort_by(|a, b| b.total.partial_cmp(&a.total).unwrap_or(std::cmp::Ordering::Equal));
    if v.len() > top {
        let rest = v.split_off(top);
        let mut o = Series { p: "\u{2026}other".into(), r: vec![0.0; n], w: vec![0.0; n], total: 0.0 };
        for s in rest {
            for i in 0..n {
                o.r[i] += s.r[i];
                o.w[i] += s.w[i];
            }
            o.total += s.total;
        }
        v.push(o);
    }
    SeriesSet { from, step, n, series: v, truncated: false }
}

/// The `growth` view: each bin becomes the bytes moved up to and including it (the running sum of the rate bins x step).
pub fn running_totals(set: &mut SeriesSet) {
    let step = set.step as f64;
    for s in &mut set.series {
        let (mut r, mut w) = (0.0, 0.0);
        for (rv, wv) in s.r.iter_mut().zip(s.w.iter_mut()) {
            r += *rv * step;
            w += *wv * step;
            *rv = r;
            *wv = w;
        }
    }
}

/// Combines logged history (if any) with the fresh in-memory live batches so River works
/// immediately with zero recording/DB dependency and still includes older logged data.
pub fn series_with_live(
    db: &Path,
    focus: &str,
    from: u64,
    to: u64,
    step: u64,
    top: usize,
    live: &[Arc<SecondBatch>],
) -> SeriesSet {
    let step = step.max(1);
    let n = ((to.saturating_sub(from)) / step + 1) as usize;
    let mut map: HashMap<String, (Vec<f64>, Vec<f64>, f64)> = HashMap::new();
    let live_from = live.first().map(|b| b.sec).unwrap_or(to + 1);
    if from < live_from {
        let db_to = to.min(live_from.saturating_sub(1));
        if db_to >= from {
            // Query DB for the older logged portion; if DB is unavailable/empty, keep going with live data.
            let c_res = open_read(db);
            if let Ok(c) = c_res {
                if focus.is_empty() {
                    if let Ok(mut st) = c.prepare_cached(
                        "SELECT drive, (sec - ?1) / ?2 AS b, SUM(rb), SUM(wb) FROM tp WHERE sec >= ?1 AND sec <= ?3 GROUP BY drive, b",
                    ) {
                        if let Ok(mut q) = st.query(params![from as i64, step as i64, db_to as i64]) {
                            while let Ok(Some(r)) = q.next() {
                                let Ok(drv) = r.get::<_, String>(0) else { continue };
                                let b = r.get::<_, i64>(1).unwrap_or(0).max(0) as usize;
                                if b >= n { continue; }
                                let rb = r.get::<_, Option<i64>>(2).ok().flatten().unwrap_or(0).max(0) as f64;
                                let wb = r.get::<_, Option<i64>>(3).ok().flatten().unwrap_or(0).max(0) as f64;
                                let e = map.entry(drv).or_insert_with(|| (vec![0.0; n], vec![0.0; n], 0.0));
                                e.0[b] += rb / step as f64;
                                e.1[b] += wb / step as f64;
                                e.2 += rb + wb;
                            }
                        }
                    }
                } else {
                    let (from_i, to_i, step_i) = (from as i64, db_to as i64, step as i64);
                    let flushed: Option<i64> = c.query_row("SELECT MAX(min) FROM io_min", [], |r| r.get(0)).ok().flatten();
                    let m_from = (from_i + 59) / 60;
                    let mut m_to = (to_i + 1) / 60;
                    // Same rule as series_into: io_min only for a minute or longer bin.
                    if step_i < 60 || to_i - from_i < 120 { m_to = m_from; }
                    m_to = m_to.min(flushed.map(|f| f + 1).unwrap_or(m_from)).max(m_from);
                    let (s1_to, s2_from) = if m_to > m_from { (m_from * 60, m_to * 60) } else { (to_i + 1, to_i + 1) };
                    let pat = like_prefix(focus);
                    if let Ok(mut st) = c.prepare_cached(
                        "SELECT p.path, (x.t - ?1) / ?2 AS b, SUM(x.rb), SUM(x.wb) FROM (
                             SELECT min * 60 AS t, path_id, rb, wb FROM io_min WHERE min >= ?3 AND min < ?4
                             UNION ALL
                             SELECT sec AS t, path_id, rb, wb FROM io WHERE sec >= ?1 AND sec < ?5
                             UNION ALL
                             SELECT sec AS t, path_id, rb, wb FROM io WHERE sec >= ?6 AND sec <= ?7
                         ) x JOIN paths p ON p.id = x.path_id
                         WHERE p.path LIKE ?8 ESCAPE '\\'
                         GROUP BY x.path_id, b",
                    ) {
                        if let Ok(mut q) = st.query(params![from_i, step_i, m_from, m_to, s1_to, s2_from, to_i, pat]) {
                            while let Ok(Some(r)) = q.next() {
                                let Ok(path) = r.get::<_, String>(0) else { continue };
                                let Some(ch) = child_of(&path, focus) else { continue };
                                let b = r.get::<_, i64>(1).unwrap_or(0).max(0) as usize;
                                if b >= n { continue; }
                                let rb = r.get::<_, Option<i64>>(2).ok().flatten().unwrap_or(0).max(0) as f64;
                                let wb = r.get::<_, Option<i64>>(3).ok().flatten().unwrap_or(0).max(0) as f64;
                                let e = map.entry(ch).or_insert_with(|| (vec![0.0; n], vec![0.0; n], 0.0));
                                e.0[b] += rb / step as f64;
                                e.1[b] += wb / step as f64;
                                e.2 += rb + wb;
                            }
                        }
                    }
                }
            }
        }
    }
    for batch in live {
        if batch.sec < from || batch.sec > to {
            continue;
        }
        let b = ((batch.sec - from) / step) as usize;
        if b >= n {
            continue;
        }
        if focus.is_empty() {
            for (drv, rb, wb) in &batch.tp {
                let (rb, wb) = (*rb as f64, *wb as f64);
                let e = map.entry(drv.to_string()).or_insert_with(|| (vec![0.0; n], vec![0.0; n], 0.0));
                e.0[b] += rb / step as f64;
                e.1[b] += wb / step as f64;
                e.2 += rb + wb;
            }
        } else {
            for (path, _, cnt) in &batch.rows {
                let Some(ch) = child_of(path, focus) else { continue };
                let (rb, wb) = (cnt.rb as f64, cnt.wb as f64);
                if rb == 0.0 && wb == 0.0 {
                    continue;
                }
                let e = map.entry(ch).or_insert_with(|| (vec![0.0; n], vec![0.0; n], 0.0));
                e.0[b] += rb / step as f64;
                e.1[b] += wb / step as f64;
                e.2 += rb + wb;
            }
        }
    }
    finalize_series(from, step, n, top, &mut map)
}

/// Oldest second with data.
#[allow(dead_code)] // no caller in the tree yet
pub fn oldest(db: &Path) -> Option<u64> {
    let c = open_read(db).ok()?;
    c.query_row("SELECT MIN(sec) FROM tp", [], |r| r.get::<_, Option<i64>>(0)).ok().flatten().map(|v| v as u64)
}

#[cfg(test)]
mod tests {
    #[test]
    fn unknown_bytes_round_trip_through_event_activity_and_old_rows_read_as_known() {
        let db = activity_db("unknown-bytes");
        let old = Connection::open(&db).unwrap();
        old.execute_batch("CREATE TABLE paths(id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE);
            CREATE TABLE procs(id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE);
            CREATE TABLE event_activity(sec INTEGER NOT NULL, path_id INTEGER NOT NULL, proc_id INTEGER NOT NULL,
              category TEXT NOT NULL, source TEXT NOT NULL, bytes INTEGER NOT NULL, ops INTEGER NOT NULL);
            INSERT INTO paths VALUES(1, '/fixture/a.bin'); INSERT INTO procs VALUES(1, 'fixture');
            INSERT INTO event_activity VALUES(10, 1, 1, 'scalar_read', 'bpftrace', 32, 1);").unwrap();
        drop(old);
        let migrated = open(&db).unwrap();
        migrated.execute("INSERT INTO event_activity(sec,path_id,proc_id,category,source,bytes,ops,unknown_ops) VALUES(11,1,1,'scalar_read','fanotify',0,1,1)", []).unwrap();
        drop(migrated);
        match event_activity(&db, 0, 20, true) {
            EventActivityResult::Data { samples, .. } => {
                let old_row = samples.iter().find(|s| s.sec == 10).expect("the legacy row is still readable");
                assert_eq!((old_row.bytes, old_row.ops, old_row.unknown_ops), (32, 1, 0), "legacy rows are known bytes");
                let new_row = samples.iter().find(|s| s.sec == 11).expect("the fanotify row");
                assert_eq!((new_row.bytes, new_row.ops, new_row.unknown_ops), (0, 1, 1), "unknown stays unknown");
                assert_eq!(serde_json::to_value(new_row).unwrap()["unknown_ops"], 1);
            }
            other => panic!("expected data, got {other:?}"),
        }
        let _ = std::fs::remove_file(db);
    }

    #[test]
    fn write_path_stores_unknown_ops_as_a_count_and_reads_them_back() {
        use crate::capture_types::{EventCategory, EventSource};
        let db = activity_db("write-path-unknown");
        let mut c = open(&db).unwrap();
        let (mut pa, mut pr, mut m) = (HashMap::new(), HashMap::new(), MinAcc::default());
        let b = SecondBatch {
            sec: 30,
            rows: vec![],
            tp: vec![],
            activity: vec![EventActivityRow { path: Arc::from("/fixture/w.bin"), proc_name: Arc::from("fixture"), category: EventCategory::ScalarRead, source: EventSource::Fanotify, bytes: 4096, ops: 3, unknown_ops: 2 }],
        };
        write_batch(&mut c, &b, &mut pa, &mut pr, &mut m).unwrap();
        drop(c);
        match event_activity(&db, 0, 60, true) {
            EventActivityResult::Data { samples, .. } => {
                let s = samples.iter().find(|s| s.sec == 30).expect("the written fanotify row");
                assert_eq!((s.bytes, s.ops, s.unknown_ops), (4096, 3, 2), "the write path keeps the unknown count");
            }
            other => panic!("expected data, got {other:?}"),
        }
        let _ = std::fs::remove_file(db);
    }

    #[test]
    fn unknown_file_ops_round_trip_through_io_and_old_io_rows_read_as_known() {
        let db = activity_db("io-unknown");
        let old = Connection::open(&db).unwrap();
        old.execute_batch("CREATE TABLE paths(id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE);
            CREATE TABLE procs(id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE);
            CREATE TABLE io(sec INTEGER NOT NULL, path_id INTEGER NOT NULL, proc_id INTEGER NOT NULL, rb INTEGER, wb INTEGER, ro INTEGER, wo INTEGER, dl INTEGER, rn INTEGER);
            CREATE TABLE io_min(min INTEGER NOT NULL, path_id INTEGER NOT NULL, proc_id INTEGER NOT NULL, rb INTEGER, wb INTEGER, ro INTEGER, wo INTEGER, dl INTEGER, rn INTEGER);
            INSERT INTO paths VALUES(1, '/fixture/a.bin'); INSERT INTO procs VALUES(1, 'fixture');
            INSERT INTO io VALUES(10, 1, 1, 32, 0, 1, 0, 0, 0);").unwrap();
        drop(old);
        let mut c = open(&db).unwrap();
        let has = |t: &str, col: &str| has_column(&c, t, col).unwrap();
        assert!(has("io", "ruo") && has("io", "wuo") && has("io_min", "ruo") && has("io_min", "wuo"), "migration adds the unknown-op columns");
        let (mut pa, mut pr, mut m) = (HashMap::new(), HashMap::new(), MinAcc::default());
        let b = SecondBatch { sec: 11, rows: vec![(Arc::from("/fixture/a.bin"), Arc::from("fixture"), Cnt { rb: 100, ro: 2, ruo: 1, ..Default::default() })], tp: vec![], activity: vec![] };
        write_batch(&mut c, &b, &mut pa, &mut pr, &mut m).unwrap();
        drop(c);
        let rows = super::rows(&db, 0, 20, 100).unwrap();
        let old_row = rows.iter().find(|r| r.sec == 10).expect("the legacy io row is still readable");
        assert_eq!((old_row.n.rb, old_row.n.ruo, old_row.n.wuo), (32, 0, 0), "legacy io rows are known bytes");
        let new_row = rows.iter().find(|r| r.sec == 11).expect("the written io row");
        assert_eq!((new_row.n.rb, new_row.n.ro, new_row.n.ruo, new_row.n.wuo), (100, 2, 1, 0), "the unknown read is kept as a count, not bytes");
        let agg = agg(&db, 0, 20, 100).unwrap();
        let total: u64 = agg.iter().map(|a| a.n.ruo).sum();
        assert_eq!(total, 1, "the ranking aggregate carries the unknown count");
        let _ = std::fs::remove_file(db);
    }

    use super::*;

    fn batch(sec: u64, path: &str, rb: u64, wb: u64) -> SecondBatch {
        SecondBatch { sec, rows: vec![(Arc::from(path), Arc::from("p.exe"), Cnt { rb, wb, ro: 1, wo: 1, ..Default::default() })], tp: vec![], activity: vec![] }
    }

    #[test]
    fn minute_rollup_and_agg() {
        let dir = crate::bench::test_root().join(format!("mapio-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let db = dir.join("h.db");
        let _ = std::fs::remove_file(&db);
        let mut c = open(&db).unwrap();
        let (mut pa, mut pr, mut m) = (HashMap::new(), HashMap::new(), MinAcc::default());
        let base = 1_000_020; // inside minute 16667
        for i in 0..200u64 {
            write_batch(&mut c, &batch(base + i, "C:\\a\\x.bin", 10, 1), &mut pa, &mut pr, &mut m).unwrap();
        }
        // Minutes that ended were written to io_min.
        let mins: i64 = c.query_row("SELECT COUNT(DISTINCT min) FROM io_min", [], |r| r.get(0)).unwrap();
        assert!(mins >= 2, "minutes flushed: {mins}");
        // Totals over the window add up whichever table each part came from.
        let rows = agg_conn(&c, base, base + 199, 1_000_000).unwrap();
        let rb: u64 = rows.iter().map(|r| r.n.rb).sum();
        let wb: u64 = rows.iter().map(|r| r.n.wb).sum();
        assert_eq!(rb, 2000);
        assert_eq!(wb, 200);
        // Backfill from io matches when io_min is wiped.
        c.execute("DELETE FROM io_min", []).unwrap();
        backfill_minutes(&c, (base + 200) / 60).unwrap();
        let rows = agg_conn(&c, base, base + 199, 1_000_000).unwrap();
        assert_eq!(rows.iter().map(|r| r.n.rb).sum::<u64>(), 2000);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A fresh folder in the temp folder (the configured temporary folder), removed by the caller.
    fn scratch(tag: &str) -> PathBuf {
        let d = crate::bench::test_root().join(format!("mapio-hist-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn many(sec: u64, paths: &[String]) -> SecondBatch {
        SecondBatch { sec, rows: paths.iter().map(|p| (Arc::from(p.as_str()), Arc::from("p.exe"), Cnt { rb: 1, wb: 1, ro: 1, wo: 1, ..Default::default() })).collect(), tp: vec![(Arc::from("C:"), 1, 1)], activity: vec![] }
    }

    fn activity_db(label: &str) -> PathBuf {
        let root = crate::bench::test_root().join("mapio-event-activity-tests");
        std::fs::create_dir_all(&root).unwrap();
        root.join(format!("{label}-{}-{}.db", std::process::id(), now_ms()))
    }

    #[test]
    fn old_history_database_migrates_without_losing_totals() {
        let db = activity_db("migration");
        let old = Connection::open(&db).unwrap();
        old.execute_batch("CREATE TABLE paths(id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE);
            CREATE TABLE procs(id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE);
            CREATE TABLE io(sec INTEGER NOT NULL, path_id INTEGER NOT NULL, proc_id INTEGER NOT NULL, rb INTEGER, wb INTEGER, ro INTEGER, wo INTEGER, dl INTEGER, rn INTEGER);
            INSERT INTO paths VALUES(1, '/fixture/old.bin'); INSERT INTO procs VALUES(1, 'fixture');
            INSERT INTO io VALUES(10, 1, 1, 32, 0, 1, 0, 0, 0);").unwrap();
        drop(old);

        let migrated = open(&db).unwrap();
        let typed_table: i64 = migrated.query_row("SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='event_activity'", [], |r| r.get(0)).unwrap();
        let old_bytes: i64 = migrated.query_row("SELECT rb FROM io WHERE sec=10", [], |r| r.get(0)).unwrap();
        assert_eq!(typed_table, 1);
        assert_eq!(old_bytes, 32);
        drop(migrated);
        let _ = std::fs::remove_file(db);
    }

    #[test]
    fn event_activity_query_has_unsupported_empty_data_and_error_states() {
        use crate::capture_types::{EventCategory, EventSource};
        let missing = activity_db("empty");
        assert!(matches!(event_activity(&missing, 0, 20, false), EventActivityResult::Unsupported { .. }));
        assert!(matches!(event_activity(&missing, 0, 20, true), EventActivityResult::Empty { .. }));

        let db = activity_db("data");
        let mut c = open(&db).unwrap();
        let row = EventActivityRow { path: Arc::from("/fixture/vector.bin"), proc_name: Arc::from("fixture"), category: EventCategory::VectoredRead, source: EventSource::LibbpfCore, bytes: 4096, ops: 2, unknown_ops: 0 };
        let batch = SecondBatch { sec: 12, rows: vec![], tp: vec![], activity: vec![row] };
        write_batch(&mut c, &batch, &mut HashMap::new(), &mut HashMap::new(), &mut MinAcc::default()).unwrap();
        drop(c);
        match event_activity(&db, 10, 13, true) {
            EventActivityResult::Data { samples, .. } => {
                assert_eq!(samples.len(), 1);
                assert_eq!(samples[0].category, EventCategory::VectoredRead);
                assert_eq!(samples[0].source, EventSource::LibbpfCore);
                assert_eq!((samples[0].bytes, samples[0].ops), (4096, 2));
                assert_eq!(samples[0].path, "/fixture/vector.bin");
            }
            other => panic!("expected typed data, got {other:?}"),
        }

        let broken = activity_db("error");
        let c = Connection::open(&broken).unwrap();
        c.execute_batch("CREATE TABLE event_activity(sec INTEGER);").unwrap();
        drop(c);
        assert!(matches!(event_activity(&broken, 0, 20, true), EventActivityResult::Error { .. }));
        let _ = std::fs::remove_file(missing);
        let _ = std::fs::remove_file(db);
        let _ = std::fs::remove_file(broken);
    }

    #[test]
    fn a_rolled_back_batch_caches_no_ids() {
        let d = scratch("rollback");
        let mut c = open(&d.join("h.db")).unwrap();
        let (mut pa, mut pr, mut m) = (HashMap::new(), HashMap::new(), MinAcc::default());
        write_batch(&mut c, &batch(1_000_000, "C:\\old.bin", 1, 1), &mut pa, &mut pr, &mut m).unwrap();
        let before_min = m.rows.clone();
        // Make the batch fail after its path insert (the tp insert errors), so the transaction rolls back.
        c.execute_batch("ALTER TABLE tp RENAME TO tp_gone;").unwrap();
        let mut b = batch(1_000_001, "C:\\new.bin", 5, 5);
        b.tp = vec![(Arc::from("C:"), 1, 1)];
        assert!(write_batch(&mut c, &b, &mut pa, &mut pr, &mut m).is_err());
        assert!(!pa.contains_key("C:\\new.bin"), "no id cached from a rolled-back transaction");
        let n: i64 = c.query_row("SELECT COUNT(*) FROM paths WHERE path = 'C:\\new.bin'", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 0, "and the database does not have it either");
        assert_eq!(m.rows.len(), before_min.len(), "the minute sums are unchanged");
        // After the fault is gone the same path gets an id that really exists, and its io row points to it.
        c.execute_batch("ALTER TABLE tp_gone RENAME TO tp;").unwrap();
        write_batch(&mut c, &b, &mut pa, &mut pr, &mut m).unwrap();
        let id = pa["C:\\new.bin"];
        let (db_id, io_ref): (i64, i64) = c.query_row("SELECT p.id, (SELECT COUNT(*) FROM io WHERE path_id = p.id) FROM paths p WHERE path = 'C:\\new.bin'", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!((id, io_ref), (db_id, 1));
        drop(c);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn unreferenced_paths_and_procs_are_pruned() {
        let d = scratch("prune");
        let mut c = open(&d.join("h.db")).unwrap();
        let (mut pa, mut pr, mut m) = (HashMap::new(), HashMap::new(), MinAcc::default());
        write_batch(&mut c, &batch(1_000_000, "C:\\gone.bin", 1, 1), &mut pa, &mut pr, &mut m).unwrap();
        write_batch(&mut c, &batch(1_090_000, "C:\\kept.bin", 1, 1), &mut pa, &mut pr, &mut m).unwrap();
        // Retention 24 h at "now" = 1_090_000 drops the first second; its path is then referenced by nothing.
        maintain(&c, 1_090_000, 24, 0, 1_090_000, Duration::from_secs(30)).unwrap();
        let names: Vec<String> = c.prepare("SELECT path FROM paths").unwrap().query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect();
        assert_eq!(names, vec!["C:\\kept.bin".to_string()]);
        let procs: i64 = c.query_row("SELECT COUNT(*) FROM procs", [], |r| r.get(0)).unwrap();
        assert_eq!(procs, 1, "p.exe is still referenced");
        drop(c);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// An old-style database (WAL, real schema, auto_vacuum NONE) with some history.
    fn old_style_db(p: &Path, seconds: u64) {
        let o = Connection::open(p).unwrap();
        o.execute_batch("PRAGMA auto_vacuum=NONE; PRAGMA journal_mode=WAL; CREATE TABLE paths(id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE); CREATE TABLE procs(id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE); CREATE TABLE io(sec INTEGER NOT NULL, path_id INTEGER NOT NULL, proc_id INTEGER NOT NULL, rb INTEGER, wb INTEGER, ro INTEGER, wo INTEGER, dl INTEGER, rn INTEGER);").unwrap();
        drop(o);
        let mut c = open(p).unwrap();
        let (mut pa, mut pr, mut m) = (HashMap::new(), HashMap::new(), MinAcc::default());
        for i in 0..seconds {
            let paths: Vec<String> = (0..4).map(|k| format!("C:\\old\\{i}-{k}.bin")).collect();
            write_batch(&mut c, &many(1_000_000 + i, &paths), &mut pa, &mut pr, &mut m).unwrap();
        }
    }

    #[test]
    fn existing_databases_are_never_converted_automatically() {
        let d = scratch("noconv");
        let p = d.join("h.db");
        let c = open(&p).unwrap();
        assert_eq!(c.query_row("PRAGMA auto_vacuum", [], |r| r.get::<_, i64>(0)).unwrap(), 2, "a new database is incremental");
        drop(c);
        let old = d.join("old.db");
        old_style_db(&old, 10);
        let (o, _) = open_or_recover(&old, true).unwrap();
        assert_eq!(o.query_row("PRAGMA auto_vacuum", [], |r| r.get::<_, i64>(0)).unwrap(), 0, "opening leaves an old database as it is");
        drop(o);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn manual_compaction_converts_shrinks_and_keeps_the_old_file() {
        let d = scratch("compact");
        let p = d.join("history.db");
        old_style_db(&p, 600);
        let c = open(&p).unwrap();
        let before = row_counts(&c).unwrap();
        // Delete most of it: an old database keeps the pages (the file does not shrink).
        c.execute("DELETE FROM io WHERE sec < 1000500", []).unwrap();
        prune_unreferenced(&c).unwrap();
        c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);").unwrap();
        let after_delete = row_counts(&c).unwrap();
        let big = file_bytes(&p);
        let (r, n) = compact(c, &p);
        let msg = r.expect("compacted");
        let n = n.expect("reopened");
        assert!(msg.contains("pre-compact"), "{msg}");
        assert_eq!(n.query_row("PRAGMA auto_vacuum", [], |r| r.get::<_, i64>(0)).unwrap(), 2, "converted to incremental");
        assert_eq!(row_counts(&n).unwrap(), after_delete, "every key table has the same row count");
        assert_ne!(before, after_delete);
        drop(n);
        assert!(file_bytes(&p) < big, "{} vs {big}", file_bytes(&p));
        assert!(pre_compact_path(&p).exists(), "the old file is kept until the next good start");
        assert!(std::fs::read_to_string(compact_marker(&p)).unwrap().contains(" ok: "), "the attempt is recorded");
        assert!(!PathBuf::from(format!("{}.new", p.display())).exists());
        // A second compaction is refused while the kept copy is there (never overwritten).
        let marker = std::fs::read_to_string(compact_marker(&p)).unwrap();
        let (r2, n2) = compact(open(&p).unwrap(), &p);
        assert!(r2.unwrap_err().contains("already ran"));
        assert!(n2.is_some(), "a refused compaction goes on with the original");
        drop(n2);
        assert_eq!(std::fs::read_to_string(compact_marker(&p)).unwrap(), marker, "the record of the real compaction is kept");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn late_minutes_survive_replay_and_a_second_backfill() {
        let mut c = open(Path::new(":memory:")).unwrap();
        let (mut pa, mut pr, mut m) = (HashMap::new(), HashMap::new(), MinAcc::default());
        for minute in [11, 10, 11, 12, 13] {
            write_batch(&mut c, &batch(minute * 60, "p", 100, 1), &mut pa, &mut pr, &mut m).unwrap();
        }
        for _ in 0..2 { backfill_minutes(&c, 13).unwrap(); }
        assert_eq!(c.query_row("SELECT SUM(rb) FROM io_min WHERE min=11", [], |r| r.get::<_, i64>(0)).unwrap(), 200);
    }

    #[test]
    fn a_compaction_cut_off_between_its_renames_is_undone_at_start() {
        let d = scratch("cutoff");
        let p = d.join("history.db");
        old_style_db(&p, 50);
        let rows: i64 = Connection::open(&p).unwrap().query_row("SELECT COUNT(*) FROM io", [], |r| r.get(0)).unwrap();
        // The state a crash between the two renames leaves: original as .pre-compact, the copy as .new, no history.db.
        for sfx in ["-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{sfx}", p.display()));
        }
        std::fs::rename(&p, pre_compact_path(&p)).unwrap();
        std::fs::write(new_path(&p), b"half a copy").unwrap();
        // The rows are dated 1970: a hundred years keeps them, where a shorter limit would delete them at the start.
        let (tx, st) = spawn_writer(p.clone(), 24 * 365 * 100, 1 << 30, None);
        let t = Instant::now();
        while st.lock().status == "starting" && t.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(st.lock().status, "ok");
        let back: i64 = open_read(&p).unwrap().query_row("SELECT COUNT(*) FROM io", [], |r| r.get(0)).unwrap();
        assert_eq!(back, rows, "the original history is back");
        assert!(!new_path(&p).exists(), "the stale copy is gone");
        drop(tx);
        let t = Instant::now();
        while st.lock().status != "off" && t.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn maintenance_frees_every_page_and_the_file_shrinks() {
        let d = scratch("freelist");
        let p = d.join("h.db");
        let mut c = open(&p).unwrap();
        let (mut pa, mut pr, mut m) = (HashMap::new(), HashMap::new(), MinAcc::default());
        for i in 0..1500u64 {
            let paths: Vec<String> = (0..4).map(|k| format!("C:\\f\\{i}-{k}.bin")).collect();
            write_batch(&mut c, &many(1_000_000 + i * 60, &paths), &mut pa, &mut pr, &mut m).unwrap();
        }
        c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);").unwrap();
        let big = std::fs::metadata(&p).unwrap().len();
        // Retention 1 h at the last second: almost everything goes.
        let out = maintain(&c, 1_000_000 + 1499 * 60, 1, 0, 1_000_000 + 1499 * 60, Duration::from_secs(30)).unwrap();
        assert!(out.done);
        assert_eq!(c.query_row("PRAGMA freelist_count", [], |r| r.get::<_, i64>(0)).unwrap(), 0, "every free page given back");
        let small = std::fs::metadata(&p).unwrap().len();
        assert!(small * 4 < big, "file {big} -> {small}");
        let wal = std::fs::metadata(format!("{}-wal", p.display())).map(|m| m.len()).unwrap_or(0);
        assert_eq!(wal, 0, "the WAL was checkpointed and truncated");
        drop(c);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn maintenance_checks_only_the_paths_of_deleted_rows() {
        let mut c = open(Path::new(":memory:")).unwrap();
        let (mut pa, mut pr, mut m) = (HashMap::new(), HashMap::new(), MinAcc::default());
        write_batch(&mut c, &batch(1_000_000, "C:\\old.bin", 1, 1), &mut pa, &mut pr, &mut m).unwrap();
        write_batch(&mut c, &batch(1_000_000, "C:\\both.bin", 1, 1), &mut pa, &mut pr, &mut m).unwrap();
        write_batch(&mut c, &batch(1_100_000, "C:\\both.bin", 1, 1), &mut pa, &mut pr, &mut m).unwrap();
        c.execute("INSERT INTO paths(path) VALUES ('C:\\untouched.bin')", []).unwrap();
        let out = maintain(&c, 1_100_000, 1, 0, 1_100_000, Duration::from_secs(30)).unwrap();
        assert!(out.done);
        let names: Vec<String> = c.prepare("SELECT path FROM paths ORDER BY path").unwrap().query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect();
        assert_eq!(names, vec!["C:\\both.bin", "C:\\untouched.bin"], "the old path went, the one still in use stayed, no other row was looked at");
        assert_eq!(c.query_row("SELECT (SELECT COUNT(*) FROM gone_paths) + (SELECT COUNT(*) FROM gone_procs)", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
    }

    /// With no time at all each run still does one step, so the work ends, and the result equals one long run.
    #[test]
    fn maintenance_cut_short_goes_on_at_the_next_run() {
        let mut c = open(Path::new(":memory:")).unwrap();
        let (mut pa, mut pr, mut m) = (HashMap::new(), HashMap::new(), MinAcc::default());
        for i in 0..300u64 {
            let paths: Vec<String> = (0..100).map(|k| format!("C:\\f\\{i}-{k}.bin")).collect();
            write_batch(&mut c, &many(1_000_000 + i * 60, &paths), &mut pa, &mut pr, &mut m).unwrap();
        }
        let now = 1_000_000 + 299 * 60;
        let mut runs = 0;
        while !maintain(&c, now, 1, 0, now, Duration::ZERO).unwrap().done {
            runs += 1;
            assert!(runs < 100, "maintenance never ends");
        }
        assert!(runs > 1, "one run did it all: the time limit was not kept");
        let count = |t: &str| c.query_row(&format!("SELECT COUNT(*) FROM {t}"), [], |r| r.get::<_, i64>(0)).unwrap();
        // One hour at one second a minute, 100 files each. The cutoff falls inside the minute table's 61st minute.
        assert_eq!(count("io"), 61 * 100);
        assert_eq!(count("paths"), c.query_row("SELECT COUNT(DISTINCT path_id) FROM (SELECT path_id FROM io UNION ALL SELECT path_id FROM io_min)", [], |r| r.get::<_, i64>(0)).unwrap());
        assert_eq!((count("gone_paths"), count("gone_procs")), (0, 0));
        assert_eq!(c.query_row("PRAGMA freelist_count", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
    }

    #[test]
    fn a_history_older_than_the_retention_is_emptied_at_once() {
        let mut c = open(Path::new(":memory:")).unwrap();
        let (mut pa, mut pr, mut m) = (HashMap::new(), HashMap::new(), MinAcc::default());
        assert!(!drop_all_expired(&c, 2_000_000).unwrap(), "nothing to drop");
        for i in 0..50 {
            write_batch(&mut c, &batch(1_000_000 + i, &format!("C:\\{i}.bin"), 1, 1), &mut pa, &mut pr, &mut m).unwrap();
        }
        assert!(!drop_all_expired(&c, 1_000_049).unwrap(), "the newest second is not older than the cutoff");
        assert_eq!(c.query_row("SELECT COUNT(*) FROM io", [], |r| r.get::<_, i64>(0)).unwrap(), 50);
        assert!(drop_all_expired(&c, 1_000_200).unwrap());
        for t in ["io", "io_min", "event_activity", "paths", "procs"] {
            assert_eq!(c.query_row(&format!("SELECT COUNT(*) FROM {t}"), [], |r| r.get::<_, i64>(0)).unwrap(), 0, "{t}");
        }
    }

    /// Times the upkeep of a copy of a real history. MAPIO_HISTORY_COPY names the copy, which is changed.
    #[test]
    #[ignore = "needs a copy of a large history.db in MAPIO_HISTORY_COPY"]
    fn time_the_upkeep_of_a_history_copy() {
        let p = PathBuf::from(std::env::var("MAPIO_HISTORY_COPY").expect("MAPIO_HISTORY_COPY"));
        let c = open(&p).unwrap();
        let now = now_ms() / 1000;
        let t = Instant::now();
        println!("emptied whole: {} in {:?}", drop_all_expired(&c, now - 24 * 3600).unwrap(), t.elapsed());
        for i in 1..=200 {
            let t = Instant::now();
            let m = maintain(&c, now, 24, 2048 << 20, now, MAINT_BUDGET).unwrap();
            println!("run {i}: {:?}, {m:?}, file {} MB", t.elapsed(), file_bytes(&p) >> 20);
            if m.done { break; }
        }
    }

    #[test]
    fn prune_uses_not_exists_on_indexes() {
        let d = scratch("notexists");
        let mut c = open(&d.join("h.db")).unwrap();
        for ix in ["io_path", "io_proc", "io_min_path", "io_min_proc"] {
            let n: i64 = c.query_row("SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = ?1", params![ix], |r| r.get(0)).unwrap();
            assert_eq!(n, 1, "{ix}");
        }
        // The plan of the NOT EXISTS probe uses the index, not a scan of io.
        let plan: Vec<String> = c.prepare("EXPLAIN QUERY PLAN SELECT 1 FROM paths WHERE NOT EXISTS (SELECT 1 FROM io WHERE io.path_id = paths.id)").unwrap().query_map([], |r| r.get::<_, String>(3)).unwrap().map(|r| r.unwrap()).collect();
        assert!(plan.iter().any(|l| l.contains("io_path")), "{plan:?}");
        // A path referenced only from io_min is kept; one referenced by nothing goes.
        let (mut pa, mut pr, mut m) = (HashMap::new(), HashMap::new(), MinAcc::default());
        write_batch(&mut c, &batch(1_000_000, "C:\\min-only.bin", 1, 1), &mut pa, &mut pr, &mut m).unwrap();
        write_batch(&mut c, &batch(1_000_100, "C:\\x.bin", 1, 1), &mut pa, &mut pr, &mut m).unwrap();
        c.execute("DELETE FROM io", []).unwrap();
        c.execute("INSERT INTO paths(path) VALUES ('C:\\nobody.bin')", []).unwrap();
        prune_unreferenced(&c).unwrap();
        let names: Vec<String> = c.prepare("SELECT path FROM paths ORDER BY path").unwrap().query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect();
        assert_eq!(names, vec!["C:\\min-only.bin", "C:\\x.bin"], "both committed minutes refer to their paths");
        drop(c);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn writer_death_and_refusal_show_as_off() {
        let d = scratch("death");
        let p = d.join("history.db");
        let (tx, st) = spawn_writer(p.clone(), 24, 1 << 30, None);
        let t = Instant::now();
        while st.lock().status == "starting" && t.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(st.lock().status, "ok");
        assert!(running_marker(&p).exists(), "the running marker is set while the app runs");
        drop(tx);
        let t = Instant::now();
        while st.lock().status != "off" && t.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let s = st.lock().clone();
        assert_eq!(s.status, "off");
        assert_eq!(s.error.as_deref(), Some("the history writer stopped"));
        mark_clean_exit(&p);
        assert!(!running_marker(&p).exists());
        // Refused (for example the data folder is a link): off at once, messages dropped and counted.
        let (tx2, st2) = spawn_writer(d.join("other.db"), 24, 1 << 30, Some("the data folder is a link".into()));
        assert_eq!(st2.lock().status, "off");
        for _ in 0..700 {
            let _ = tx2.try_send(Msg::Retention(1));
        }
        assert_eq!(st2.lock().dropped_msgs, 700, "no writer: every message dropped and counted");
        assert!(!d.join("other.db").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(windows)]
    #[test]
    fn a_failed_side_file_rename_puts_everything_back() {
        let d = scratch("renameback");
        let p = d.join("history.db");
        std::fs::write(&p, (0..8192u32).map(|i| (i * 13) as u8).collect::<Vec<u8>>()).unwrap();
        let wal = PathBuf::from(format!("{}-wal", p.display()));
        std::fs::write(&wal, b"junk wal").unwrap();
        // Hold the -wal open without delete sharing, so it cannot be renamed.
        let hold = { use std::os::windows::fs::OpenOptionsExt; std::fs::OpenOptions::new().read(true).share_mode(0x1 | 0x2).open(&wal).unwrap() };
        let r = open_or_recover(&p, true);
        assert!(r.is_err(), "reported, not half done");
        assert!(p.exists() && wal.exists(), "the database file was renamed back");
        assert_eq!(std::fs::read_dir(&d).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().contains(".bad-")).count(), 0);
        drop(hold);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Synthetic load at small scale: a day of seconds compressed into 3000 batches of new paths, maintenance every
    /// 300 batches with a 1 MiB cap. The pages in use stay under the cap, the newest data is kept, the oldest went.
    #[test]
    fn synthetic_load_stays_under_a_tiny_cap() {
        let d = scratch("cap");
        let p = d.join("h.db");
        let mut c = open(&p).unwrap();
        let (mut pa, mut pr, mut m) = (HashMap::new(), HashMap::new(), MinAcc::default());
        let cap = 1u64 << 20;
        let t0 = 1_000_000u64;
        let mut pruned = 0;
        for i in 0..3000u64 {
            let paths: Vec<String> = (0..4).map(|k| format!("C:\\load\\dir{}\\file{}-{}.bin", i % 50, i, k)).collect();
            write_batch(&mut c, &many(t0 + i * 29, &paths), &mut pa, &mut pr, &mut m).unwrap();
            if i % 300 == 299 {
                pruned += maintain(&c, t0 + i * 29, 24 * 30, cap, m.min * 60, Duration::from_secs(30)).unwrap().pruned_rows;
                pa.clear();
                pr.clear();
                assert!(db_used_bytes(&c).unwrap() <= cap, "after batch {i}: {} bytes in use", db_used_bytes(&c).unwrap());
            }
        }
        assert!(pruned > 0, "the cap had to prune");
        let newest: i64 = c.query_row("SELECT MAX(sec) FROM io", [], |r| r.get(0)).unwrap();
        let oldest: i64 = c.query_row("SELECT MIN(sec) FROM io", [], |r| r.get(0)).unwrap();
        assert_eq!(newest as u64, t0 + 2999 * 29, "the newest second is kept");
        assert!(oldest as u64 > t0, "the oldest seconds were pruned first");
        // Integrity: every io row's path and proc exist, and no path or proc row is unreferenced.
        let dangling: i64 = c.query_row("SELECT (SELECT COUNT(*) FROM io WHERE path_id NOT IN (SELECT id FROM paths) OR proc_id NOT IN (SELECT id FROM procs)) + (SELECT COUNT(*) FROM io_min WHERE path_id NOT IN (SELECT id FROM paths) OR proc_id NOT IN (SELECT id FROM procs))", [], |r| r.get(0)).unwrap();
        let orphans: i64 = c.query_row("SELECT COUNT(*) FROM paths WHERE id NOT IN (SELECT path_id FROM io UNION SELECT path_id FROM io_min)", [], |r| r.get(0)).unwrap();
        assert_eq!((dangling, orphans), (0, 0));
        drop(c);
        let file = std::fs::metadata(&p).unwrap().len();
        assert!(file <= cap + (256 << 10), "the file itself shrank too (incremental vacuum): {file}");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Randomized invariant check (a fixed-seed xorshift drives it, so the cases are the same on every run): whatever mix
    /// of batches, failed batches and maintenance runs, cached ids always exist in the database with the same path.
    #[test]
    fn cached_ids_always_match_the_database() {
        let d = scratch("inv");
        let mut c = open(&d.join("h.db")).unwrap();
        let (mut pa, mut pr, mut m) = (HashMap::new(), HashMap::new(), MinAcc::default());
        let mut x = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        let mut sec = 2_000_000u64;
        for _ in 0..400 {
            sec += 1 + next() % 120;
            let paths: Vec<String> = (0..1 + next() % 3).map(|_| format!("C:\\r\\{}.bin", next() % 40)).collect();
            match next() % 10 {
                0 => {
                    c.execute_batch("ALTER TABLE tp RENAME TO tp_gone;").unwrap();
                    assert!(write_batch(&mut c, &many(sec, &paths), &mut pa, &mut pr, &mut m).is_err());
                    c.execute_batch("ALTER TABLE tp_gone RENAME TO tp;").unwrap();
                }
                1 => {
                    // A 1-byte cap prunes everything it may: all but the minute still summed in memory.
                    maintain(&c, sec, 1, 1, m.min * 60, Duration::from_secs(30)).unwrap();
                    pa.clear();
                    pr.clear();
                    // The ids the in-memory minute holds were not pruned (so they cannot be handed to another path).
                    for &(pid, qid) in m.rows.keys() {
                        let alive: i64 = c.query_row("SELECT (SELECT COUNT(*) FROM paths WHERE id = ?1) + (SELECT COUNT(*) FROM procs WHERE id = ?2)", params![pid, qid], |r| r.get(0)).unwrap();
                        assert_eq!(alive, 2, "minute ids {pid}/{qid} survived maintenance");
                    }
                }
                _ => write_batch(&mut c, &many(sec, &paths), &mut pa, &mut pr, &mut m).unwrap(),
            }
            for (p, id) in &pa {
                let db: Option<String> = c.query_row("SELECT path FROM paths WHERE id = ?1", params![id], |r| r.get(0)).ok();
                assert_eq!(db.as_deref(), Some(&**p), "cached id {id} for {p}");
            }
            let dangling: i64 = c.query_row("SELECT COUNT(*) FROM io_min WHERE path_id NOT IN (SELECT id FROM paths) OR proc_id NOT IN (SELECT id FROM procs)", [], |r| r.get(0)).unwrap();
            assert_eq!(dangling, 0, "every io_min row points to a live path and proc");
        }
        drop(c);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_corrupt_database_is_kept_aside_and_replaced() {
        let d = scratch("corrupt");
        let p = d.join("history.db");
        let junk: Vec<u8> = (0..16384u32).map(|i| (i * 7 + 3) as u8).collect();
        std::fs::write(&p, &junk).unwrap();
        let (mut c, bad) = open_or_recover(&p, true).unwrap();
        let bad = bad.expect("recovered");
        assert!(bad.file_name().unwrap().to_string_lossy().starts_with("history.db.bad-"));
        assert_eq!(std::fs::read(&bad).unwrap(), junk, "the bad file is kept as it was");
        let (mut pa, mut pr, mut m) = (HashMap::new(), HashMap::new(), MinAcc::default());
        write_batch(&mut c, &batch(1_000_000, "C:\\a.bin", 1, 1), &mut pa, &mut pr, &mut m).unwrap();
        drop(c);
        // A healthy database is opened as is, nothing renamed.
        let (_c, again) = open_or_recover(&p, true).unwrap();
        assert!(again.is_none());
        drop(_c);
        let bads = std::fs::read_dir(&d).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().contains(".bad-")).count();
        assert_eq!(bads, 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_writer_reports_its_state() {
        let d = scratch("state");
        let p = d.join("history.db");
        std::fs::write(&p, b"definitely not sqlite, long enough to have a header....................................").unwrap();
        let (tx, st) = spawn_writer(p.clone(), 24, 1 << 30, None);
        let t = Instant::now();
        while st.lock().status == "starting" && t.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let s = st.lock().clone();
        assert_eq!(s.status, "recovered");
        assert!(s.bad_file.is_some());
        assert_eq!(s.cap_bytes, 1 << 30);
        drop(tx);
        std::thread::sleep(Duration::from_millis(200));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(windows)]
    #[test]
    fn open_read_never_creates_and_refuses_links() {
        use std::os::windows::process::CommandExt;
        let d = scratch("openread");
        // Missing database: an error, and nothing created.
        let missing = d.join("history.db");
        assert!(open_read(&missing).is_err());
        assert!(!missing.exists(), "the reader never creates the database");
        // A folder that is a junction: refused, nothing created in its target.
        let target = d.join("target");
        std::fs::create_dir(&target).unwrap();
        let link = d.join("link");
        let ok = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&link).arg(&target).creation_flags(0x0800_0000).output().map(|o| o.status.success()).unwrap_or(false);
        assert!(ok, "could not make the test junction");
        let e = open_read(&link.join("history.db")).expect_err("refused");
        assert!(e.to_string().contains("link or junction"), "{e}");
        assert_eq!(std::fs::read_dir(&target).unwrap().count(), 0, "nothing created through the link");
        // Even with a real database behind the link, the reader refuses.
        drop(open(&target.join("history.db")).unwrap());
        assert!(open_read(&link.join("history.db")).is_err());
        // A normal database opens read-only.
        let real = d.join("real.db");
        drop(open(&real).unwrap());
        let c = open_read(&real).unwrap();
        assert!(c.execute("CREATE TABLE x(a)", []).is_err(), "read-only");
        drop(c);
        // Query functions: a missing database is an empty result (no file created); a linked folder is an error.
        assert!(rows(&missing, 0, 10, 10).unwrap().is_empty());
        assert!(timeline_with_oldest(&missing, 0, 10, 1).unwrap().0.is_empty());
        assert!(disk_rows(&missing, 0, 10).unwrap().is_empty());
        assert!(series(&missing, "", 0, 10, 1, 5).unwrap().series.is_empty());
        assert!(!missing.exists(), "queries never create the database");
        assert!(rows(&link.join("history.db"), 0, 10, 10).is_err());
        let _ = std::fs::remove_dir(&link);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn spill_restart_retries_rolled_back_batches_without_duplicate_counts() {
        let d = scratch("replay");
        let spill = Spill::new(d.join("h.spill"));
        for i in 1..=2 { assert!(spill.append(&batch(i, "p", 12, 0))); }
        let mut c = open(&d.join("h.db")).unwrap();
        let (mut pa, mut pr, mut m) = (HashMap::new(), HashMap::new(), MinAcc::default());
        assert!(spill.replay(|id, i, b| {
            i == 1 && write_batch_once(&mut c, &b, &mut pa, &mut pr, &mut m, Some((id, i))).unwrap()
        }).is_err());
        assert!(spill.exists());
        let state = Arc::new(parking_lot::Mutex::new(HistoryState::default()));
        drain_spill(&spill, &mut c, &mut pa, &mut pr, &mut m, &state);
        assert!(!spill.exists());
        assert_eq!(c.query_row("SELECT SUM(rb) FROM io_min", [], |r| r.get::<_, i64>(0)).unwrap(), 24);
        drop(c);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_full_queue_spills_batches_to_disk_and_the_writer_replays_them() {
        let d = std::env::temp_dir().join(format!("mapio-spill-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let batch = |sec: u64| Arc::new(SecondBatch { sec, rows: vec![(Arc::from("C-a"), Arc::from("x.exe"), Cnt { rb: 1, ..Default::default() })], tp: vec![], activity: vec![] });
        // No writer is draining a queue of one: the first fits, the rest are parked, none is lost.
        let (tx, _rx) = crossbeam_channel::bounded::<Msg>(1);
        let state: SharedHistoryState = Arc::new(parking_lot::Mutex::new(HistoryState { status: "ok".into(), ..Default::default() }));
        let h = HistTx { tx, state: state.clone(), spill: Some(Arc::new(Spill::new(d.join("h.db.spill")))) };
        for s in 0..4 {
            assert!(h.try_send(Msg::Batch(batch(s))).is_ok());
        }
        let (sp, dr) = { let s = state.lock(); (s.spilled_msgs, s.dropped_msgs) };
        assert_eq!((sp, dr), (3, 0));
        // A message that is not a batch cannot be parked: dropped and counted.
        assert!(h.try_send(Msg::Retention(1)).is_err());
        assert_eq!(state.lock().dropped_msgs, 1);
        let mut back = Vec::new();
        let skipped = h.spill.as_ref().unwrap().take_each(|b| back.push(b));
        assert_eq!(skipped, 0);
        assert_eq!(back.iter().map(|b| b.sec).collect::<Vec<_>>(), vec![1, 2, 3], "order kept");
        assert_eq!(back[0].rows[0].2.rb, 1);
        assert!(!d.join("h.db.spill").exists(), "taking empties the file");
        // A malformed line is skipped and counted; the good lines around it still come back.
        std::fs::write(d.join("h.db.spill"), format!("not json\n{}\n", serde_json::to_string(&*batch(9)).unwrap())).unwrap();
        let mut again = Vec::new();
        let skipped = h.spill.as_ref().unwrap().take_each(|b| again.push(b.sec));
        assert_eq!((skipped, again), (1, vec![9]));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_second_compaction_request_is_refused_while_one_runs() {
        let (tx, rx) = crossbeam_channel::bounded::<Msg>(4);
        let state: SharedHistoryState = Arc::new(parking_lot::Mutex::new(HistoryState { status: "ok".into(), ..Default::default() }));
        let h = HistTx { tx, state: state.clone(), spill: None };
        let first = request_compact(&h).expect("first request queued");
        assert!(state.lock().compacting);
        assert_eq!(request_compact(&h).unwrap_err(), "compaction already running");
        assert_eq!(rx.len(), 1, "only one compaction queued");
        // The writer clears the flag when done; then a new request is accepted.
        state.lock().compacting = false;
        drop(first);
        assert!(request_compact(&h).is_ok());
        // History off: refused with the reason.
        let off: SharedHistoryState = Arc::new(parking_lot::Mutex::new(HistoryState { status: "off".into(), error: Some("link".into()), ..Default::default() }));
        let (tx2, _rx2) = crossbeam_channel::bounded::<Msg>(4);
        assert!(request_compact(&HistTx { tx: tx2, state: off, spill: None }).unwrap_err().contains("link"));
    }

    #[test]
    fn child_of_works() {
        assert_eq!(child_of("C:\\a\\b.txt", "").as_deref(), Some("C:"));
        assert_eq!(child_of("C:\\a\\b.txt", "c:").as_deref(), Some("C:\\a"));
        assert_eq!(child_of("C:\\ab\\b.txt", "C:\\a"), None);
    }

    #[test]
    fn linux_child_paths_keep_root_case_and_boundaries() {
        assert_eq!(child_of("/home/User/file", "").as_deref(), Some("/"));
        assert_eq!(child_of("/home/User/file", "/").as_deref(), Some("/home"));
        assert_eq!(child_of("/home/User/file", "/home").as_deref(), Some("/home/User"));
        assert_eq!(child_of("/home/User/file", "/home/user"), None);
        assert_eq!(child_of("/home2/file", "/home"), None);
    }

    #[test]
    fn linux_aggregate_focus_is_case_sensitive_and_escapes_wildcards() {
        let d = scratch("linux-focus");
        let mut c = open(&d.join("h.db")).unwrap();
        let (mut pa, mut pr, mut m) = (HashMap::new(), HashMap::new(), MinAcc::default());
        for path in ["/mnt/A%_/one", "/mnt/a%_/two", "/mnt/Axx/three", "/mnt/A%_extra/four"] {
            write_batch(&mut c, &batch(100, path, 1, 0), &mut pa, &mut pr, &mut m).unwrap();
        }
        let rows = agg_conn_focus(&c, 100, 100, 1, "/mnt/A%_").unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(&*rows[0].path, "/mnt/A%_/one");
        let trailing = agg_conn_focus(&c, 100, 100, 1, "/mnt/A%_/").unwrap();
        assert_eq!(trailing.len(), 1);
        assert_eq!(&*trailing[0].path, "/mnt/A%_/one");
        let root = agg_conn_focus(&c, 100, 100, 1, "/").unwrap();
        assert_eq!(root.len(), 4);
        drop(c);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn cached_aggregates_do_not_cross_history_databases() {
        let d = scratch("cache-db-identity");
        let a = d.join("a.db");
        let b = d.join("b.db");
        for (path, bytes) in [(&a, 11), (&b, 29)] {
            let mut c = open(path).unwrap();
            let (mut pa, mut pr, mut m) = (HashMap::new(), HashMap::new(), MinAcc::default());
            write_batch(&mut c, &batch(7_654_320, "C:\\fixture\\file", bytes, 0), &mut pa, &mut pr, &mut m).unwrap();
        }
        let first = agg_cached(&a, 7_654_320, 7_654_320, 1, "").unwrap();
        let second = agg_cached(&b, 7_654_320, 7_654_320, 1, "").unwrap();
        assert_eq!(first[0].n.rb, 11);
        assert_eq!(second[0].n.rb, 29);
        let _ = std::fs::remove_dir_all(d);
    }

    #[cfg(unix)]
    #[test]
    fn unix_history_rejects_symlinked_data_directory() {
        use std::os::unix::fs::symlink;
        let d = scratch("unix-link");
        let target = d.join("target");
        std::fs::create_dir(&target).unwrap();
        drop(open(&target.join("history.db")).unwrap());
        let link = d.join("link");
        symlink(&target, &link).unwrap();
        assert!(open_read(&link.join("history.db")).is_err());
        assert!(open_read(&target.join("history.db")).is_ok());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn series_with_live_works_without_db() {
        let missing = std::env::temp_dir().join("mapio-nonexistent-dir").join("missing.db");
        let b1 = Arc::new(SecondBatch {
            sec: 1000,
            rows: vec![(Arc::from("C:\\a\\x.bin"), Arc::from("p.exe"), Cnt { rb: 4000, wb: 2000, ro: 1, wo: 1, ..Default::default() })],
            tp: vec![(Arc::from("C:"), 4000, 2000)],
            activity: vec![],
        });
        let s_root = series_with_live(&missing, "", 990, 1005, 1, 10, std::slice::from_ref(&b1));
        assert_eq!(s_root.series.len(), 1);
        assert_eq!(s_root.series[0].p, "C:");
        assert_eq!(s_root.series[0].total, 6000.0);

        let s_focus = series_with_live(&missing, "C:", 990, 1005, 1, 10, &[b1]);
        assert_eq!(s_focus.series.len(), 1);
        assert_eq!(s_focus.series[0].p, "C:\\a");
        assert_eq!(s_focus.series[0].total, 6000.0);
    }

    #[test]
    fn series_bins_each_second_under_a_minute_and_reads_io_min_from_a_minute_up() {
        let dir = scratch("series-step");
        let db = dir.join("h.db");
        let mut c = open(&db).unwrap();
        let (mut pa, mut pr, mut m) = (HashMap::new(), HashMap::new(), MinAcc::default());
        let base = 1_000_020u64; // a minute start: 180 seconds, three minutes
        for i in 0..180u64 {
            write_batch(&mut c, &batch(base + i, "C:\\a\\x.bin", 10, 1), &mut pa, &mut pr, &mut m).unwrap();
        }
        let mins: i64 = c.query_row("SELECT COUNT(DISTINCT min) FROM io_min", [], |r| r.get(0)).unwrap();
        assert!(mins >= 2, "whole minutes were written to io_min: {mins}");
        // Step 1 s: one bin per second, each holding that second's 10 bytes read. A minute from io_min must not land in one bin.
        let s = series(&db, "C:", base, base + 179, 1, 10).unwrap();
        let x = s.series.iter().find(|x| x.p == "C:\\a").expect("folder series");
        assert_eq!(x.r.len(), 180);
        assert!(x.r.iter().all(|v| *v == 10.0), "per-second bins: {:?}", &x.r[..3]);
        // Step 60 s: whole minutes come from io_min; each bin is 600 bytes read over 60 s.
        let s = series(&db, "C:", base, base + 179, 60, 10).unwrap();
        let x = s.series.iter().find(|x| x.p == "C:\\a").expect("folder series");
        assert_eq!(x.r, vec![10.0, 10.0, 10.0]);
        assert_eq!(x.w, vec![1.0, 1.0, 1.0]);
        // The same answer through the live-merging reader, with no live batches.
        let live = series_with_live(&db, "C:", base, base + 179, 1, 10, &[]);
        let y = live.series.iter().find(|x| x.p == "C:\\a").expect("folder series");
        assert!(y.r.iter().all(|v| *v == 10.0), "live reader per-second bins: {:?}", &y.r[..3]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn growth_turns_each_series_into_running_totals() {
        // Bins are bytes per second over a 60 s step, so the running total of bin i is (sum of bins up to i) x step.
        let mut set = SeriesSet {
            from: 0,
            step: 60,
            n: 3,
            series: vec![Series { p: "C:\\a".into(), r: vec![1.0, 2.0, 3.0], w: vec![0.5, 0.0, 0.5], total: 7.0 }],
            truncated: false,
        };
        running_totals(&mut set);
        assert_eq!(set.series[0].r, vec![60.0, 180.0, 360.0]);
        assert_eq!(set.series[0].w, vec![30.0, 30.0, 60.0]);
        assert_eq!(set.series[0].total, 7.0, "the total is unchanged");
    }
}

fn join_u64(v: &[u64]) -> String {
    v.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(",")
}
fn split_u64(s: &str, n: usize) -> Vec<u64> {
    let mut v: Vec<u64> = s.split(',').filter_map(|x| x.parse().ok()).collect();
    v.resize(n, 0);
    v
}

#[cfg(all(test, windows))]
pub fn write_disk_pub(c: &mut Connection, rows: &[DiskRow]) -> rusqlite::Result<()> {
    write_disk(c, rows)
}

fn write_disk(c: &mut Connection, rows: &[DiskRow]) -> rusqlite::Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let tx = c.transaction()?;
    {
        let mut st = tx.prepare_cached(
            "INSERT OR REPLACE INTO disk(sec,disk,r_iops,w_iops,r_bps,w_bps,qd_avg,qd_peak,r_p50,r_p99,w_p50,w_p99,r_avg,w_avg,size_avg,seq_pct,busy,lat_r,lat_w,sizes,top)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21)",
        )?;
        for r in rows {
            let s = &r.s;
            let top = serde_json::to_string(&r.top).unwrap_or_else(|_| "[]".into());
            st.execute(params![
                s.t as i64, r.disk, s.r_iops, s.w_iops, s.r_bps, s.w_bps, s.qd_avg, s.qd_peak, s.r_p50, s.r_p99, s.w_p50, s.w_p99, s.r_avg, s.w_avg,
                s.size_avg, s.seq_pct, s.busy, join_u64(&r.lat_r), join_u64(&r.lat_w), join_u64(&r.sizes), top
            ])?;
        }
    }
    tx.commit()
}

/// Disk seconds in [from, to] (inclusive), ordered by time.
pub fn disk_rows(db: &Path, from: u64, to: u64) -> rusqlite::Result<Vec<DiskRow>> {
    let Some(c) = open_read_opt(db)? else { return Ok(Default::default()) };
    let mut st = c.prepare(
        "SELECT sec,disk,r_iops,w_iops,r_bps,w_bps,qd_avg,qd_peak,r_p50,r_p99,w_p50,w_p99,r_avg,w_avg,size_avg,seq_pct,busy,lat_r,lat_w,sizes,top
         FROM disk WHERE sec >= ?1 AND sec <= ?2 ORDER BY sec",
    )?;
    let rows = st.query_map(params![from as i64, to as i64], |r| {
        let top: String = r.get(20)?;
        Ok(DiskRow {
            disk: r.get(1)?,
            s: crate::disk_types::DiskSec {
                t: r.get::<_, i64>(0)? as u64,
                r_iops: r.get(2)?,
                w_iops: r.get(3)?,
                r_bps: r.get(4)?,
                w_bps: r.get(5)?,
                qd_avg: r.get(6)?,
                qd_peak: r.get(7)?,
                r_p50: r.get(8)?,
                r_p99: r.get(9)?,
                w_p50: r.get(10)?,
                w_p99: r.get(11)?,
                r_avg: r.get(12)?,
                w_avg: r.get(13)?,
                size_avg: r.get(14)?,
                seq_pct: r.get(15)?,
                busy: r.get(16)?,
            },
            lat_r: split_u64(&r.get::<_, String>(17)?, crate::disk_types::LAT_BUCKETS),
            lat_w: split_u64(&r.get::<_, String>(18)?, crate::disk_types::LAT_BUCKETS),
            sizes: split_u64(&r.get::<_, String>(19)?, crate::disk_types::SIZE_BUCKETS),
            top: serde_json::from_str(&top).unwrap_or_default(),
        })
    })?;
    rows.collect()
}

fn write_sys(c: &mut Connection, r: &SysRow) -> rusqlite::Result<()> {
    let tx = c.transaction()?;
    {
        let gpus_json = serde_json::to_string(&r.gpus).unwrap_or_else(|_| "[]".into());
        tx.execute(
            "INSERT OR REPLACE INTO sys_sec(sec,ram_used,ram_total,ram_commit,ram_standby,pages_s,faults_s,gpus_json) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            params![r.sec as i64, r.ram_used as i64, r.ram_total as i64, r.ram_commit as i64, r.ram_standby as i64, r.pages_s, r.faults_s, gpus_json],
        )?;
        let mut st = tx.prepare_cached("INSERT INTO sys_proc(sec,name,ws,priv_b,vram,gpu_util) VALUES (?1,?2,?3,?4,?5,?6)")?;
        for p in &r.procs {
            st.execute(params![r.sec as i64, p.name, p.ws as i64, p.priv_b as i64, p.vram as i64, p.gpu_util])?;
        }
    }
    tx.commit()
}

/// System (RAM + GPU) history in [from_sec, to_sec], downsampled to at most ~360 points before JSON parsing.
pub fn sys_history(db: &Path, from_sec: u64, to_sec: u64) -> rusqlite::Result<Vec<SysHistPoint>> {
    let Some(c) = open_read_opt(db)? else { return Ok(Default::default()) };
    let count: i64 = c.query_row("SELECT COUNT(*) FROM sys_sec WHERE sec >= ?1 AND sec <= ?2", params![from_sec as i64, to_sec as i64], |r| r.get(0))?;
    let stride = ((count as f64) / 360.0).ceil().max(1.0) as usize;
    let mut st = c.prepare("SELECT sec,ram_used,ram_total,ram_commit,ram_standby,pages_s,faults_s,gpus_json FROM sys_sec WHERE sec >= ?1 AND sec <= ?2 ORDER BY sec")?;
    let mut q = st.query(params![from_sec as i64, to_sec as i64])?;
    let mut out = Vec::with_capacity(365);
    let mut idx = 0usize;
    while let Some(r) = q.next()? {
        let keep = idx.is_multiple_of(stride);
        idx += 1;
        if !keep {
            continue;
        }
        let gjson: String = r.get(7)?;
        out.push(SysHistPoint {
            sec: r.get::<_, i64>(0)? as u64,
            ram_used: r.get::<_, i64>(1)? as u64,
            ram_total: r.get::<_, i64>(2)? as u64,
            ram_commit: r.get::<_, i64>(3)? as u64,
            ram_standby: r.get::<_, i64>(4)? as u64,
            pages_s: r.get(5)?,
            faults_s: r.get(6)?,
            gpus: serde_json::from_str(&gjson).unwrap_or_default(),
        });
    }
    Ok(out)
}

/// Per-process RAM/VRAM/GPU history in [from_sec, to_sec], downsampled to at most ~360 points.
pub fn sys_proc_history(db: &Path, name: &str, from_sec: u64, to_sec: u64) -> rusqlite::Result<Vec<SysProcHistPoint>> {
    let Some(c) = open_read_opt(db)? else { return Ok(Default::default()) };
    let mut st = c.prepare("SELECT sec,ws,priv_b,vram,gpu_util FROM sys_proc WHERE name = ?1 AND sec >= ?2 AND sec <= ?3 ORDER BY sec")?;
    let all: Vec<SysProcHistPoint> = st
        .query_map(params![name, from_sec as i64, to_sec as i64], |r| {
            Ok(SysProcHistPoint {
                sec: r.get::<_, i64>(0)? as u64,
                ws: r.get::<_, i64>(1)? as u64,
                priv_b: r.get::<_, i64>(2)? as u64,
                vram: r.get::<_, i64>(3)? as u64,
                gpu_util: r.get(4)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    if all.len() <= 360 {
        return Ok(all);
    }
    let step = (all.len() as f64 / 360.0).ceil() as usize;
    Ok(all.into_iter().step_by(step.max(1)).collect())
}

#[cfg(test)]
mod sys_tests {
    use super::*;

    #[test]
    fn sys_rollup_roundtrip() {
        let p = crate::bench::test_root().join(format!("mapio-sys-test-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&p);
        let mut c = open(&p).unwrap();
        let row = SysRow {
            sec: 1_700_000_000,
            ram_used: 16 << 30,
            ram_total: 64 << 30,
            ram_commit: 20 << 30,
            ram_standby: 12 << 30,
            pages_s: 42.0,
            faults_s: 120.0,
            gpus: vec![SysGpuSnap { luid: "0:1".into(), name: "RTX 4090".into(), dedicated_used: 8 << 30, vram_total: 24 << 30, shared_used: 1 << 30, util: 55.0, temp_c: Some(64.0), power_w: Some(280.0) }],
            procs: vec![SysProcSnap { name: "ollama.exe".into(), ws: 4 << 30, priv_b: 4 << 30, vram: 8 << 30, gpu_util: 55.0 }],
        };
        write_sys(&mut c, &row).unwrap();
        let h = sys_history(&p, 1_699_999_990, 1_700_000_010).unwrap();
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].gpus[0].name, "RTX 4090");
        let ph = sys_proc_history(&p, "ollama.exe", 1_699_999_990, 1_700_000_010).unwrap();
        assert_eq!(ph.len(), 1);
        assert_eq!(ph[0].vram, 8 << 30);
        let _ = std::fs::remove_file(&p);
    }
}
