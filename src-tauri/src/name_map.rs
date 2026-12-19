//! Maps a kernel object key (a file object or a file key) to its path for the Windows file-name capture. A bounded
//! in-memory part spills into a SQLite sidecar file in the capture's folder, so a lookup after a spill still finds the
//! path. Nothing is ever cleared: a clear would silently lose the name of every file still open.
//! Pure: no ETW types here, so it tests on any platform.

use rusqlite::{params, OptionalExtension};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

pub(crate) struct NameMap {
    mem: HashMap<u64, Arc<str>>,
    mem_limit: usize,
    disk: rusqlite::Connection,
    spilled_rows: u64,
}

impl NameMap {
    /// Opens (creating) the sidecar at `sidecar`. `mem_limit` is the most entries held in memory before they spill.
    pub(crate) fn open(sidecar: &Path, mem_limit: usize) -> rusqlite::Result<Self> {
        let disk = rusqlite::Connection::open(sidecar)?;
        disk.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=OFF;
             CREATE TABLE IF NOT EXISTS names (key INTEGER PRIMARY KEY, path TEXT NOT NULL);",
        )?;
        Ok(NameMap { mem: HashMap::new(), mem_limit: mem_limit.max(1), disk, spilled_rows: 0 })
    }

    /// Records `key` -> `path`, replacing any older path for the key.
    pub(crate) fn insert(&mut self, key: u64, path: Arc<str>) -> rusqlite::Result<()> {
        if self.mem.len() >= self.mem_limit && !self.mem.contains_key(&key) {
            self.spill()?;
        }
        self.mem.insert(key, path);
        Ok(())
    }

    /// The path for `key`: the in-memory entry (always the newer one), else the sidecar's.
    pub(crate) fn get(&self, key: u64) -> rusqlite::Result<Option<Arc<str>>> {
        if let Some(p) = self.mem.get(&key) {
            return Ok(Some(p.clone()));
        }
        let row: Option<String> = self
            .disk
            .query_row("SELECT path FROM names WHERE key = ?1", params![key as i64], |r| r.get(0))
            .optional()?;
        Ok(row.map(|p| Arc::from(p.as_str())))
    }

    pub(crate) fn remove(&mut self, key: u64) -> rusqlite::Result<()> {
        self.mem.remove(&key);
        self.disk.execute("DELETE FROM names WHERE key = ?1", params![key as i64])?;
        Ok(())
    }

    /// Entries written to the sidecar so far (each spill counts the entries it wrote).
    #[cfg(any(test, target_os = "linux"))]
    pub(crate) fn spilled_rows(&self) -> u64 {
        self.spilled_rows
    }

    /// Writes every in-memory entry to the sidecar in one transaction, then empties the memory part. Lookups still find
    /// them there, so nothing is lost.
    fn spill(&mut self) -> rusqlite::Result<()> {
        let tx = self.disk.transaction()?;
        {
            let mut st = tx.prepare_cached("INSERT OR REPLACE INTO names (key, path) VALUES (?1, ?2)")?;
            for (k, p) in &self.mem {
                st.execute(params![*k as i64, &**p])?;
            }
        }
        tx.commit()?;
        self.spilled_rows += self.mem.len() as u64;
        self.mem.clear();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sidecar(tag: &str) -> Option<std::path::PathBuf> {
        let dir = crate::bench::scratch_dir(tag)?.join("name-map");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Some(dir.join(format!("{tag}.sqlite")))
    }

    #[test]
    fn entries_past_the_memory_limit_spill_and_still_resolve() {
        let Some(p) = sidecar("name_map_spill") else { return };
        let mut m = NameMap::open(&p, 4).unwrap();
        for k in 0..10u64 {
            m.insert(k, Arc::from(format!("C:\\f{k}").as_str())).unwrap();
        }
        assert!(m.spilled_rows() > 0, "the in-memory part spilled");
        for k in 0..10u64 {
            assert_eq!(m.get(k).unwrap().as_deref(), Some(format!("C:\\f{k}").as_str()), "key {k} is never lost");
        }
    }

    #[test]
    fn a_removed_key_is_gone_after_a_spill_and_a_reinserted_key_gets_the_newer_path() {
        let Some(p) = sidecar("name_map_remove") else { return };
        let mut m = NameMap::open(&p, 2).unwrap();
        for k in 0..6u64 {
            m.insert(k, Arc::from(format!("old{k}").as_str())).unwrap();
        }
        m.remove(0).unwrap();
        assert_eq!(m.get(0).unwrap(), None);
        m.insert(1, Arc::from("new1")).unwrap();
        assert_eq!(m.get(1).unwrap().as_deref(), Some("new1"));
        assert_eq!(m.get(5).unwrap().as_deref(), Some("old5"));
    }
}
