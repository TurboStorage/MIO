//! The run's error log (logging is never capped, a run may go on indefinitely). Every failed
//! request of a run is streamed as one JSON line to `bench-errors-<ms>-<pid>-<n>.jsonl` in the folder the host gives
//! (`BenchConfig::error_log_dir`, next to the saved results), buffered and flushed at least every `FLUSH_EVERY` and at
//! the end of every pass. The file is made on the first failure only, so a clean run leaves none.
//!
//! Memory stays bounded however many requests fail: the file holds every record, a pass keeps only its newest
//! `RECENT_WINDOW` in memory for the UI (`TestResult::failed_requests`), and the counts stay exact
//! (`TestResult::errors_tolerated`, `ErrorLogRef::records`). A record that cannot be written ends the pass as a fatal
//! fault: a result never stands on a log with records missing.
use super::*;
use std::collections::VecDeque;

/// Failed requests a pass keeps in memory for the UI: the newest ones. Every failure is in the error log file.
pub(super) const RECENT_WINDOW: usize = 64;
/// Longest time a written record waits in the buffer while failures keep coming.
const FLUSH_EVERY: Duration = Duration::from_secs(1);

/// Where a run's error log is and how many records it holds (`BenchRun::error_log`). `file` is the bare file name in
/// the folder the results are saved in; `records` is every line written, one per failed request.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(default)]
pub struct ErrorLogRef {
    pub file: String,
    pub records: u64,
    /// Why the log could not take a record (the pass that hit it failed with this text).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub write_error: Option<String>,
}

/// One line of the file: which row and run-wide pass, when (Unix ms), and the failed request as `FailedRequest` has it.
#[derive(Serialize)]
struct Line<'a> {
    row: &'a str,
    pass: u64,
    at_ms: u64,
    op: &'a str,
    offset: u64,
    os_error: &'a str,
}

/// One run's error log. Shared by every pass and every worker of the run.
pub(super) struct ErrorLog {
    dir: PathBuf,
    passes: AtomicU64,
    inner: std::sync::Mutex<Inner>,
}

impl std::fmt::Debug for ErrorLog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ErrorLog").field("dir", &self.dir).field("file", &self.file_name()).finish()
    }
}

struct Inner {
    /// The open file and its bare name, from the first failure on.
    file: Option<(String, std::io::BufWriter<std::fs::File>)>,
    records: u64,
    last_flush: Instant,
    /// The first write that failed; every later record fails with it too.
    failed: Option<String>,
}

/// Distinguishes logs made by one process in the same millisecond (the runs of a parallel group).
static LOG_SEQ: AtomicU64 = AtomicU64::new(0);

/// True when `dir` is a link (symlink or, on Windows with the GUI, any reparse point). The log is never written through
/// one, the same rule as the bench history (`bench_store::save`).
fn is_link(dir: &Path) -> bool {
    #[cfg(all(windows, feature = "gui"))]
    {
        crate::settings::is_reparse_point(dir)
    }
    #[cfg(not(all(windows, feature = "gui")))]
    {
        std::fs::symlink_metadata(dir).is_ok_and(|m| m.file_type().is_symlink())
    }
}

impl Inner {
    fn fail(&mut self, why: String) -> String {
        self.failed.get_or_insert(why).clone()
    }
    /// Opens a new file of this run's own (`create_new`: never another run's or a planted file).
    fn open(&mut self, dir: &Path) -> Result<(), String> {
        if is_link(dir) {
            return Err(format!("the error log folder {} is a link; the log is never written through one", dir.display()));
        }
        let stamp = now_ms();
        loop {
            let name = format!("bench-errors-{stamp}-{}-{}.jsonl", std::process::id(), LOG_SEQ.fetch_add(1, Ordering::Relaxed));
            match std::fs::OpenOptions::new().write(true).create_new(true).open(dir.join(&name)) {
                Ok(f) => {
                    crate::history_io::sync_parent(&dir.join(&name)).map_err(|e| e.to_string())?;
                    self.file = Some((name, std::io::BufWriter::with_capacity(64 * 1024, f)));
                    self.last_flush = Instant::now();
                    return Ok(());
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("could not create the error log in {}: {e}", dir.display())),
            }
        }
    }
    fn flush(&mut self) -> Result<(), String> {
        use std::io::Write;
        if let Some((name, w)) = self.file.as_mut() {
            if let Err(e) = w.flush().and_then(|_| w.get_ref().sync_all()) {
                let why = format!("could not write the error log {name}: {e}");
                return Err(self.fail(why));
            }
        }
        self.last_flush = Instant::now();
        Ok(())
    }
}

impl ErrorLog {
    pub(super) fn new(dir: PathBuf) -> Self {
        ErrorLog { dir, passes: AtomicU64::new(0), inner: std::sync::Mutex::new(Inner { file: None, records: 0, last_flush: Instant::now(), failed: None }) }
    }
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        // A worker that panicked while holding the lock left whole lines or none: the log stays usable.
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// A new pass begins; its records carry the returned run-wide pass number (1, 2, ...).
    pub(super) fn begin_pass(&self) -> u64 {
        self.passes.fetch_add(1, Ordering::Relaxed) + 1
    }
    /// Writes one failed request. An error means the record was not written; the caller fails the pass.
    pub(super) fn record(&self, row: &str, pass: u64, f: &FailedRequest) -> Result<(), String> {
        use std::io::Write;
        let mut g = self.lock();
        if let Some(why) = &g.failed {
            return Err(why.clone());
        }
        if g.file.is_none() {
            if let Err(e) = g.open(&self.dir) {
                return Err(g.fail(e));
            }
        }
        let line = Line { row, pass, at_ms: now_ms(), op: &f.op, offset: f.offset, os_error: &f.os_error };
        let Some((name, w)) = g.file.as_mut() else { unreachable!("opened above") };
        let wrote = serde_json::to_writer(&mut *w, &line).map_err(|e| e.to_string()).and_then(|()| w.write_all(b"\n").map_err(|e| e.to_string()));
        if let Err(e) = wrote {
            let why = format!("could not write the error log {name}: {e}");
            return Err(g.fail(why));
        }
        g.records += 1;
        if g.last_flush.elapsed() >= FLUSH_EVERY {
            g.flush()?;
        }
        Ok(())
    }
    /// Sends every buffered record to the file.
    pub(super) fn flush(&self) -> Result<(), String> {
        let mut g = self.lock();
        if let Some(why) = &g.failed {
            return Err(why.clone());
        }
        g.flush()
    }
    /// The log's file name and record count; None when no request failed (no file was made).
    pub(super) fn summary(&self) -> Option<ErrorLogRef> {
        let g = self.lock();
        if g.file.is_none() && g.failed.is_none() {
            return None;
        }
        Some(ErrorLogRef { file: g.file.as_ref().map(|(n, _)| n.clone()).unwrap_or_default(), records: g.records, write_error: g.failed.clone() })
    }
    /// The file's bare name, once it exists.
    pub(super) fn file_name(&self) -> Option<String> {
        self.lock().file.as_ref().map(|(n, _)| n.clone())
    }
    /// The full path of the log file, once it exists.
    #[cfg(test)]
    pub(super) fn path(&self) -> Option<PathBuf> {
        self.file_name().map(|n| self.dir.join(n))
    }
}

/// The error log folder for `mapio-bench`: next to the `--out` file when one is given, else next to the `--config` file,
/// else the working folder (config read from stdin and results printed). A relative path is taken from `cwd`.
pub fn cli_error_log_dir(out: Option<&Path>, config: Option<&Path>, cwd: &Path) -> PathBuf {
    let beside = |p: &Path| -> PathBuf {
        let abs = if p.is_absolute() { p.to_path_buf() } else { cwd.join(p) };
        abs.parent().map(Path::to_path_buf).unwrap_or_else(|| cwd.to_path_buf())
    };
    match (out, config) {
        (Some(o), _) => beside(o),
        (None, Some(c)) => beside(c),
        (None, None) => cwd.to_path_buf(),
    }
}

/// Keeps a failed request in a pass's in-memory window: the newest `RECENT_WINDOW`, oldest dropped first.
pub(super) fn push_recent(w: &mut VecDeque<FailedRequest>, f: FailedRequest) {
    if w.len() == RECENT_WINDOW {
        w.pop_front();
    }
    w.push_back(f);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(tag: &str) -> PathBuf {
        let d = crate::bench::test_root().join(format!("mapio-errlog-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }
    fn failure(i: u64) -> FailedRequest {
        FailedRequest { op: if i.is_multiple_of(2) { "read".into() } else { "write".into() }, offset: i * 4096, os_error: format!("OS error code {}", i % 7) }
    }
    fn lines(p: &Path) -> Vec<serde_json::Value> {
        std::fs::read_to_string(p).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    #[test]
    fn every_failure_reaches_the_file_and_memory_keeps_only_the_newest_window() {
        // 100 000 failures, far past the 64 records the log once kept: every one is a line in the file, the in-memory
        // window holds the newest RECENT_WINDOW only, and the count is exact.
        const N: u64 = 100_000;
        let d = dir("many");
        let log = ErrorLog::new(d.clone());
        let pass = log.begin_pass();
        assert_eq!(pass, 1, "passes are numbered from 1");
        let mut window = VecDeque::new();
        for i in 0..N {
            let f = failure(i);
            log.record("RND 4K Q4", pass, &f).unwrap();
            push_recent(&mut window, f);
            assert!(window.len() <= RECENT_WINDOW, "the in-memory window never grows past its size");
        }
        log.flush().unwrap();
        let s = log.summary().expect("a log with failures has a file");
        assert_eq!(s.records, N);
        assert!(s.write_error.is_none());
        assert!(s.file.starts_with("bench-errors-") && s.file.ends_with(".jsonl") && !s.file.contains(['/', '\\']), "a bare file name: {}", s.file);
        let all = lines(&d.join(&s.file));
        assert_eq!(all.len() as u64, N, "one line per failure, none dropped");
        for (i, l) in all.iter().enumerate() {
            assert_eq!(l["offset"], (i as u64) * 4096, "line {i} is failure {i}, in order");
        }
        assert_eq!(all[7]["row"], "RND 4K Q4");
        assert_eq!(all[7]["pass"], 1);
        assert_eq!(all[7]["op"], "write");
        assert_eq!(all[7]["os_error"], "OS error code 0");
        assert_eq!(window.len(), RECENT_WINDOW);
        let kept: Vec<u64> = window.iter().map(|f| f.offset / 4096).collect();
        assert_eq!(kept, (N - RECENT_WINDOW as u64..N).collect::<Vec<_>>(), "the window is the newest failures, oldest first");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_cli_log_goes_beside_the_results_file_then_the_config_then_the_working_folder() {
        let cwd = crate::bench::test_root().join("cwd");
        let abs = crate::bench::test_root().join("runs").join("r.json");
        assert_eq!(cli_error_log_dir(Some(&abs), Some(Path::new("c.json")), &cwd), crate::bench::test_root().join("runs"));
        assert_eq!(cli_error_log_dir(Some(Path::new("out/r.json")), None, &cwd), cwd.join("out"));
        assert_eq!(cli_error_log_dir(Some(Path::new("r.json")), None, &cwd), cwd, "a bare file name is in the working folder");
        assert_eq!(cli_error_log_dir(None, Some(Path::new("cfg/c.json")), &cwd), cwd.join("cfg"));
        assert_eq!(cli_error_log_dir(None, None, &cwd), cwd, "stdin in, stdout out: the working folder");
    }

    #[test]
    fn a_clean_run_makes_no_file() {
        let d = dir("clean");
        let log = ErrorLog::new(d.clone());
        let _ = log.begin_pass();
        log.flush().unwrap();
        assert!(log.summary().is_none());
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 0, "no failure, no file");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn passes_are_numbered_across_the_run() {
        let d = dir("passes");
        let log = ErrorLog::new(d.clone());
        let p1 = log.begin_pass();
        log.record("a", p1, &failure(1)).unwrap();
        let p2 = log.begin_pass();
        log.record("b", p2, &failure(2)).unwrap();
        log.flush().unwrap();
        let all = lines(&log.path().unwrap());
        assert_eq!((p1, p2), (1, 2));
        assert_eq!((all[0]["row"].as_str(), all[0]["pass"].as_u64()), (Some("a"), Some(1)));
        assert_eq!((all[1]["row"].as_str(), all[1]["pass"].as_u64()), (Some("b"), Some(2)));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn two_runs_in_one_folder_never_share_a_file() {
        // A parallel multi-drive group runs several runs in one process at the same moment, with the same folder.
        let d = dir("two");
        let (a, b) = (ErrorLog::new(d.clone()), ErrorLog::new(d.clone()));
        a.record("a", a.begin_pass(), &failure(1)).unwrap();
        b.record("b", b.begin_pass(), &failure(2)).unwrap();
        a.flush().unwrap();
        b.flush().unwrap();
        let (fa, fb) = (a.summary().unwrap().file, b.summary().unwrap().file);
        assert_ne!(fa, fb);
        assert_eq!(lines(&d.join(&fa)).len(), 1);
        assert_eq!(lines(&d.join(&fb)).len(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn buffered_records_reach_the_file_without_a_final_flush() {
        // Records are flushed on a timer while failures keep coming: a run that never ends still has its log on disk.
        let d = dir("timer");
        let log = ErrorLog::new(d.clone());
        let p = log.begin_pass();
        log.record("r", p, &failure(1)).unwrap();
        std::thread::sleep(FLUSH_EVERY + Duration::from_millis(100));
        log.record("r", p, &failure(2)).unwrap();
        assert_eq!(lines(&log.path().unwrap()).len(), 2, "the timer flushed both records");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_folder_that_cannot_take_the_log_is_an_error_not_a_silent_loss() {
        let d = dir("bad");
        let not_a_folder = d.join("plain-file");
        std::fs::write(&not_a_folder, b"x").unwrap();
        let log = ErrorLog::new(not_a_folder);
        let e = log.record("r", log.begin_pass(), &failure(1)).expect_err("the record could not be written");
        assert!(e.contains("error log"), "{e}");
        assert!(log.record("r", 1, &failure(2)).is_err(), "a log that failed stays failed");
        let s = log.summary().expect("the failure is reported");
        assert_eq!(s.records, 0);
        assert!(s.write_error.is_some());
        let _ = std::fs::remove_dir_all(&d);
    }
}
