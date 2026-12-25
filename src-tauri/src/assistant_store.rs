use serde::{Deserialize, Serialize};
#[cfg(any(feature = "gui", test))]
use std::{collections::BTreeSet, path::PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Record {
    pub conversation_id: String,
    pub role: String,
    pub text: String,
    pub incomplete: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AssistantSettings {
    #[serde(default = "default_provider")]
    pub provider: String,
    #[serde(default)]
    pub provider_model: String,
    #[serde(default)]
    pub base_url: String,
    pub executable: String,
    pub model: String,
    pub context: u32,
    pub kv_cache: String,
    pub acceleration: String,
    pub gpu_layers: u32,
}
fn default_provider() -> String { "llama_cpp".into() }
pub fn is_cloud_provider(provider: &str) -> bool {
    matches!(provider, "openai" | "anthropic" | "xai" | "gemini" | "openai_compatible")
}
impl Default for AssistantSettings {
    fn default() -> Self { Self { provider: default_provider(), provider_model: String::new(), base_url: String::new(), executable: String::new(), model: String::new(), context: 4096, kv_cache: "q8_0".into(), acceleration: "auto".into(), gpu_layers: 0 } }
}
impl AssistantSettings {
    pub fn validate(&self) -> Result<(), String> {
        let valid_provider = matches!(
            self.provider.as_str(),
            "llama_cpp"
                | "ollama"
                | "lm_studio"
                | "jan"
                | "localai"
                | "vllm"
                | "gpt4all"
                | "openai"
                | "anthropic"
                | "xai"
                | "gemini"
                | "openai_compatible"
        );
        if !(512..=32768).contains(&self.context) || self.gpu_layers > 512 ||
            !matches!(self.kv_cache.as_str(), "q8_0" | "f16") ||
            !matches!(self.acceleration.as_str(), "auto" | "cpu" | "layers") ||
            !valid_provider ||
            self.provider_model.len() > 512 || self.provider_model.chars().any(char::is_control) ||
            self.base_url.len() > 512 || self.base_url.chars().any(char::is_control) {
            return Err("Invalid model settings".into());
        }
        if self.provider != "llama_cpp" && self.provider_model.trim().is_empty() {
            return Err("Choose a model for the selected provider".into());
        }
        if self.provider == "openai_compatible" {
            let trimmed = self.base_url.trim();
            if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
                return Err("Custom endpoint URL must start with http:// or https://".into());
            }
        }
        Ok(())
    }
}

/// One line of the append-only history journal. The journal is the source of truth;
/// the SQLite tables are an index rebuilt from it on every open.
#[cfg(any(feature = "gui", test))]
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Entry {
    Record(Record),
    /// Written by older builds: every conversation that exists is deleted.
    DeleteHistory,
    /// One conversation is deleted: its text is dropped and later records for it are refused.
    DeleteConversation { conversation_id: String },
}

/// Parses the complete (newline-terminated) lines of a journal. Bytes after the last
/// newline are a torn final write: they are not parsed, and the returned length is the
/// valid prefix so the caller can cut them off. A complete line that does not parse is
/// an error, never a silent skip.
#[cfg(any(feature = "gui", test))]
pub fn parse_journal(bytes: &[u8]) -> Result<(Vec<Entry>, usize), String> {
    let valid = bytes.iter().rposition(|&b| b == b'\n').map_or(0, |at| at + 1);
    let mut entries = Vec::new();
    for (index, chunk) in bytes[..valid].split_inclusive(|&b| b == b'\n').enumerate() {
        let line = std::str::from_utf8(&chunk[..chunk.len() - 1])
            .map_err(|e| format!("Assistant history line {} is not UTF-8: {e}", index + 1))?;
        entries.push(serde_json::from_str(line).map_err(|e| format!("Assistant history line {} is invalid: {e}", index + 1))?);
    }
    Ok((entries, valid))
}

/// The journal after every delete in `entries` is applied: one tombstone per deleted
/// conversation, then the records of the conversations that are still live, in order.
/// Deleted text is not in the output at all.
#[cfg(any(feature = "gui", test))]
pub fn compact(entries: &[Entry]) -> Vec<Entry> {
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut deleted: BTreeSet<String> = BTreeSet::new();
    let mut live: Vec<Record> = Vec::new();
    for entry in entries {
        match entry {
            Entry::Record(record) => {
                seen.insert(record.conversation_id.clone());
                if !deleted.contains(&record.conversation_id) { live.push(record.clone()); }
            }
            Entry::DeleteConversation { conversation_id } => {
                seen.insert(conversation_id.clone());
                deleted.insert(conversation_id.clone());
                live.retain(|r| r.conversation_id != *conversation_id);
            }
            Entry::DeleteHistory => {
                deleted.extend(seen.iter().cloned());
                live.retain(|r| !deleted.contains(&r.conversation_id));
            }
        }
    }
    deleted.into_iter().map(|conversation_id| Entry::DeleteConversation { conversation_id })
        .chain(live.into_iter().map(Entry::Record))
        .collect()
}

/// The append-only history file: one JSON line per entry, fsync'd before the append returns.
/// It is never capped. A delete rewrites it through `compact_with`.
#[cfg(any(feature = "gui", test))]
pub struct Journal { path: PathBuf }
#[cfg(any(feature = "gui", test))]
impl Journal {
    pub fn new(path: PathBuf) -> Self { Self { path } }
    #[cfg(test)]
    pub fn path(&self) -> &std::path::Path { &self.path }
    fn temp_path(&self) -> PathBuf {
        let mut name = self.path.as_os_str().to_owned();
        name.push(".tmp");
        PathBuf::from(name)
    }
    /// Reads every complete entry. A torn final write is cut off the file first, so the
    /// next append starts on a fresh line. A stray temp from an interrupted compaction is
    /// removed: the journal itself is still the last complete version.
    pub fn load(&self) -> Result<Vec<Entry>, String> {
        let _guard = crate::history_io::transaction_lock(&self.path).map_err(|e| format!("Cannot lock assistant history: {e}"))?;
        self.load_locked()
    }
    fn load_locked(&self) -> Result<Vec<Entry>, String> {
        match std::fs::remove_file(self.temp_path()) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("Cannot remove a stray assistant history temp file: {e}")),
        }
        let bytes = match std::fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(format!("Cannot read assistant history {}: {e}", self.path.display())),
        };
        let (entries, valid) = parse_journal(&bytes)?;
        if valid < bytes.len() {
            let file = std::fs::OpenOptions::new().write(true).open(&self.path)
                .map_err(|e| format!("Cannot repair assistant history {}: {e}", self.path.display()))?;
            file.set_len(valid as u64).map_err(|e| format!("Cannot repair assistant history {}: {e}", self.path.display()))?;
            file.sync_data().map_err(|e| format!("Cannot repair assistant history {}: {e}", self.path.display()))?;
        }
        Ok(entries)
    }
    pub fn append(&self, entry: &Entry) -> Result<(), String> {
        let _guard = crate::history_io::transaction_lock(&self.path).map_err(|e| format!("Cannot lock assistant history: {e}"))?;
        let mut line = serde_json::to_string(entry).map_err(|e| e.to_string())?;
        line.push('\n');
        crate::history_io::append_line(&self.path, line.as_bytes())
            .map_err(|e| format!("Cannot write assistant history {}: {e}", self.path.display()))
    }
    /// Applies a delete to the journal: the entries so far plus `mutation` are compacted,
    /// written to a temp file in the same folder, fsync'd, and renamed over the journal.
    /// A crash before the rename leaves the old journal and a stray temp; a crash after it
    /// leaves the compacted journal, and the index is rebuilt from it on open.
    pub fn compact_with(&self, mutation: &Entry) -> Result<(), String> {
        let _guard = crate::history_io::transaction_lock(&self.path).map_err(|e| format!("Cannot lock assistant history: {e}"))?;
        let mut entries = self.load_locked()?;
        entries.push(mutation.clone());
        let mut bytes = Vec::new();
        for entry in compact(&entries) {
            bytes.extend(serde_json::to_string(&entry).map_err(|e| e.to_string())?.into_bytes());
            bytes.push(b'\n');
        }
        crate::history_io::save_atomic_bytes(&self.path, &bytes)
            .map_err(|e| format!("Cannot replace assistant history {}: {e}", self.path.display()))
    }
}

#[cfg(any(feature = "gui", test))]
fn insert_record(tx: &rusqlite::Transaction, record: &Record) -> Result<(), String> {
    tx.execute("INSERT OR IGNORE INTO conversations(id) VALUES (?1)", [&record.conversation_id]).map_err(|e| e.to_string())?;
    // Keep a streamed response in one recoverable row instead of one row per
    // token. The history limit then bounds messages, not arbitrary chunks.
    if record.role == "assistant" {
        let updated = tx.execute("UPDATE records SET text = text || ?1, incomplete = ?2
            WHERE sequence = (SELECT sequence FROM records WHERE conversation_id = ?3 ORDER BY sequence DESC LIMIT 1)
              AND role = 'assistant' AND incomplete = 1
              AND EXISTS (SELECT 1 FROM conversations WHERE id = ?3 AND deleted = 0)",
            rusqlite::params![record.text, record.incomplete, record.conversation_id]).map_err(|e| e.to_string())?;
        if updated == 1 { return Ok(()); }
    }
    let inserted = tx.execute("INSERT INTO records(conversation_id, role, text, incomplete)
        SELECT ?1, ?2, ?3, ?4 WHERE EXISTS (SELECT 1 FROM conversations WHERE id = ?1 AND deleted = 0)",
        rusqlite::params![record.conversation_id, record.role, record.text, record.incomplete]).map_err(|e| e.to_string())?;
    if inserted != 1 { return Err("Conversation was deleted".into()); }
    Ok(())
}

#[cfg(any(feature = "gui", test))]
fn delete_history_in(tx: &rusqlite::Transaction) -> Result<(), String> {
    tx.execute("UPDATE conversations SET deleted = 1", []).map_err(|e| e.to_string())?;
    tx.execute("DELETE FROM records", []).map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(any(feature = "gui", test))]
fn delete_conversation_in(tx: &rusqlite::Transaction, id: &str) -> Result<(), String> {
    tx.execute("INSERT OR IGNORE INTO conversations(id) VALUES (?1)", [id]).map_err(|e| e.to_string())?;
    tx.execute("UPDATE conversations SET deleted = 1 WHERE id = ?1", [id]).map_err(|e| e.to_string())?;
    tx.execute("DELETE FROM records WHERE conversation_id = ?1", [id]).map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(any(feature = "gui", test))]
fn valid_conversation_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
}

#[cfg(any(feature = "gui", test))]
pub struct Store { connection: rusqlite::Connection, journal: Option<Journal> }
#[cfg(any(feature = "gui", test))]
impl Store {
    pub fn new(connection: rusqlite::Connection) -> Result<Self, String> {
        // secure_delete overwrites freed index pages, so deleted text does not stay in the file.
        connection.execute_batch("PRAGMA secure_delete = ON;
            PRAGMA foreign_keys = ON;
            CREATE TABLE IF NOT EXISTS conversations (id TEXT PRIMARY KEY, deleted INTEGER NOT NULL DEFAULT 0);
            CREATE TABLE IF NOT EXISTS records (
                sequence INTEGER PRIMARY KEY AUTOINCREMENT,
                conversation_id TEXT NOT NULL REFERENCES conversations(id),
                role TEXT NOT NULL, text TEXT NOT NULL, incomplete INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS records_conversation ON records(conversation_id, sequence);
            CREATE TABLE IF NOT EXISTS assistant_settings (singleton INTEGER PRIMARY KEY CHECK(singleton = 1), value TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS assistant_safety_state (singleton INTEGER PRIMARY KEY CHECK(singleton = 1), external_quiescence_required INTEGER NOT NULL DEFAULT 0 CHECK(external_quiescence_required IN (0, 1)));").map_err(|e| e.to_string())?;
        Ok(Self { connection, journal: None })
    }
    /// Opens the store over its journal. The index tables are rebuilt by replaying the
    /// journal, so a lost or stale index cannot hide recorded history.
    pub fn with_journal(connection: rusqlite::Connection, journal: Journal) -> Result<Self, String> {
        let entries = journal.load()?;
        let mut store = Self::new(connection)?;
        {
            let tx = store.connection.unchecked_transaction().map_err(|e| e.to_string())?;
            tx.execute_batch("DELETE FROM records; DELETE FROM conversations;").map_err(|e| e.to_string())?;
            for entry in &entries {
                match entry {
                    Entry::Record(record) => insert_record(&tx, record)?,
                    Entry::DeleteHistory => delete_history_in(&tx)?,
                    Entry::DeleteConversation { conversation_id } => delete_conversation_in(&tx, conversation_id)?,
                }
            }
            tx.commit().map_err(|e| e.to_string())?;
        }
        store.journal = Some(journal);
        Ok(store)
    }
    /// The journal line is written and fsync'd before the index commits; if the write
    /// fails, the index is rolled back and the append is refused.
    pub fn append(&self, record: &Record) -> Result<(), String> {
        if !valid_conversation_id(&record.conversation_id) || !matches!(record.role.as_str(), "user" | "assistant") {
            return Err("Invalid conversation record".into());
        }
        let tx = self.connection.unchecked_transaction().map_err(|e| e.to_string())?;
        insert_record(&tx, record)?;
        if let Some(journal) = &self.journal { journal.append(&Entry::Record(record.clone()))?; }
        tx.commit().map_err(|e| e.to_string())
    }
    pub fn recent(&self, id: &str, limit: usize) -> Result<Vec<Record>, String> {
        let mut statement = self.connection.prepare("SELECT conversation_id, role, text, incomplete FROM (
            SELECT sequence, conversation_id, role, text, incomplete FROM records
            WHERE conversation_id = ?1 ORDER BY sequence DESC LIMIT ?2) ORDER BY sequence ASC").map_err(|e| e.to_string())?;
        let rows = statement.query_map(rusqlite::params![id, limit.min(2000) as i64], |row| Ok(Record {
            conversation_id: row.get(0)?, role: row.get(1)?, text: row.get(2)?, incomplete: row.get(3)?,
        })).map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
    }
    /// Deletes every conversation. The journal is compacted before the index commits.
    pub fn delete_history(&self) -> Result<(), String> {
        self.delete(None)?;
        // The freed pages were already overwritten (secure_delete); VACUUM also rebuilds the file.
        self.connection.execute_batch("VACUUM").map_err(|e| format!("Deleted, but compacting the history index failed: {e}"))
    }
    /// Deletes one conversation and keeps the others.
    #[cfg(test)]
    pub fn delete_conversation(&self, id: &str) -> Result<(), String> {
        if !valid_conversation_id(id) { return Err("Invalid conversation record".into()); }
        self.delete(Some(id))
    }
    fn delete(&self, conversation: Option<&str>) -> Result<(), String> {
        let tx = self.connection.unchecked_transaction().map_err(|e| e.to_string())?;
        match conversation {
            None => {
                if let Some(journal) = &self.journal { journal.compact_with(&Entry::DeleteHistory)?; }
                delete_history_in(&tx)?;
            }
            Some(id) => {
                if let Some(journal) = &self.journal { journal.compact_with(&Entry::DeleteConversation { conversation_id: id.to_string() })?; }
                delete_conversation_in(&tx, id)?;
            }
        }
        tx.commit().map_err(|e| e.to_string())
    }
    pub fn save_settings(&self, settings: &AssistantSettings) -> Result<(), String> {
        settings.validate()?;
        let json = serde_json::to_string(settings).map_err(|e| e.to_string())?;
        self.connection.execute("INSERT INTO assistant_settings(singleton, value) VALUES (1, ?1)
            ON CONFLICT(singleton) DO UPDATE SET value=excluded.value", [json]).map_err(|e| e.to_string())?;
        Ok(())
    }
    pub fn settings(&self) -> Result<AssistantSettings, String> {
        use rusqlite::OptionalExtension;
        let value: Option<String> = self.connection.query_row("SELECT value FROM assistant_settings WHERE singleton=1", [], |row| row.get(0)).optional().map_err(|e| e.to_string())?;
        match value {
            Some(v) => {
                let settings: AssistantSettings = serde_json::from_str(&v).map_err(|e| format!("Saved assistant settings are invalid: {e}"))?;
                settings.validate().map_err(|e| format!("Saved assistant settings are invalid: {e}"))?;
                Ok(settings)
            },
            None => Ok(AssistantSettings::default()),
        }
    }
    pub fn set_external_quiescence_required(&self, required: bool) -> Result<(), String> {
        self.connection.execute("INSERT INTO assistant_safety_state(singleton, external_quiescence_required) VALUES (1, ?1)
            ON CONFLICT(singleton) DO UPDATE SET external_quiescence_required=excluded.external_quiescence_required", [required]).map_err(|e| e.to_string())?;
        Ok(())
    }
    pub fn external_quiescence_required(&self) -> Result<bool, String> {
        use rusqlite::OptionalExtension;
        let required: Option<bool> = self.connection.query_row("SELECT external_quiescence_required FROM assistant_safety_state WHERE singleton=1", [], |row| row.get(0)).optional().map_err(|e| e.to_string())?;
        Ok(required.unwrap_or(false))
    }
    pub fn conversations(&self) -> Result<Vec<String>, String> {
        let mut statement = self.connection.prepare("SELECT c.id FROM conversations c JOIN records r ON r.conversation_id = c.id
            WHERE c.deleted = 0 GROUP BY c.id ORDER BY MAX(r.sequence) DESC LIMIT 2000").map_err(|e| e.to_string())?;
        let rows = statement.query_map([], |row| row.get(0)).map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streaming_history_preserves_full_message_and_completion() {
        let store = Store::new(rusqlite::Connection::open_in_memory().unwrap()).unwrap();
        let record = |role: &str, text: &str, incomplete| Record { conversation_id: "chat".into(), role: role.into(), text: text.into(), incomplete };
        store.append(&record("user", "question", false)).unwrap();
        for _ in 0..300 { store.append(&record("assistant", "x", true)).unwrap(); }
        store.append(&record("assistant", "", false)).unwrap();
        let rows = store.recent("chat", 2).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].text.len(), 300);
        assert!(!rows[1].incomplete);
    }

    #[test]
    fn complete_journal_lines_survive_an_interrupted_last_append() {
        let text = b"{\"kind\":\"record\",\"conversation_id\":\"a\",\"role\":\"user\",\"text\":\"hello\",\"incomplete\":false}\n{\"kind\":\"record\",\"conversation_id\":\"a\"";
        let (entries, valid) = parse_journal(text).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(valid, text.iter().position(|&b| b == b'\n').unwrap() + 1);
        assert!(matches!(&entries[0], Entry::Record(r) if r.text == "hello"));
    }

    #[test]
    fn a_corrupt_complete_journal_line_is_reported_not_silently_discarded() {
        assert!(parse_journal(b"not-json\n").is_err());
    }

    #[test]
    fn compaction_drops_deleted_text_and_keeps_live_records_in_order() {
        let rec = |c: &str, t: &str| Entry::Record(Record { conversation_id: c.into(), role: "user".into(), text: t.into(), incomplete: false });
        let entries = vec![rec("a", "a1"), rec("b", "b1"), rec("a", "a2"), Entry::DeleteConversation { conversation_id: "b".into() }, rec("c", "c1")];
        assert_eq!(compact(&entries), vec![
            Entry::DeleteConversation { conversation_id: "b".into() },
            rec("a", "a1"), rec("a", "a2"), rec("c", "c1"),
        ]);
        let all_gone = [rec("a", "a1"), Entry::DeleteHistory, rec("c", "c1")];
        assert_eq!(compact(&all_gone), vec![Entry::DeleteConversation { conversation_id: "a".into() }, rec("c", "c1")]);
    }

    #[test]
    fn recent_history_is_bounded_and_delete_rejects_late_records() {
        let store = Store::new(rusqlite::Connection::open_in_memory().unwrap()).unwrap();
        let record = |text: &str| Record { conversation_id: "chat-1".into(), role: "user".into(), text: text.into(), incomplete: false };
        store.append(&record("first")).unwrap();
        store.append(&record("second")).unwrap();
        assert_eq!(store.recent("chat-1", 1).unwrap(), vec![record("second")]);
        store.delete_history().unwrap();
        assert!(store.recent("chat-1", 10).unwrap().is_empty());
        assert!(store.append(&record("late")).is_err());
        let fresh = Record { conversation_id: "chat-2".into(), ..record("fresh") };
        store.append(&fresh).unwrap();
        assert_eq!(store.recent("chat-2", 10).unwrap(), vec![fresh]);
    }

    #[test]
    fn invalid_settings_cannot_replace_saved_settings() {
        let store = Store::new(rusqlite::Connection::open_in_memory().unwrap()).unwrap();
        let original = AssistantSettings::default();
        store.save_settings(&original).unwrap();
        let invalid = AssistantSettings { context: 0, ..original.clone() };
        assert!(store.save_settings(&invalid).is_err());
        assert_eq!(store.settings().unwrap(), original);
    }

    #[test]
    fn invalid_persisted_settings_are_rejected_on_read() {
        let store = Store::new(rusqlite::Connection::open_in_memory().unwrap()).unwrap();
        store.connection.execute("INSERT INTO assistant_settings(singleton, value) VALUES (1, ?1)",
            [r#"{"executable":"","model":"","context":0,"kv_cache":"q8_0","acceleration":"auto","gpu_layers":0}"#]).unwrap();
        assert!(store.settings().unwrap_err().contains("Saved assistant settings are invalid: Invalid model settings"));
    }

    #[test]
    fn older_saved_settings_migrate_to_the_owned_llama_runtime() {
        let legacy = r#"{"executable":"/usr/bin/llama-server","model":"/models/test.gguf","context":4096,"kv_cache":"q8_0","acceleration":"auto","gpu_layers":0}"#;
        let settings: AssistantSettings = serde_json::from_str(legacy).unwrap();
        assert_eq!(settings.provider, "llama_cpp");
        assert!(settings.provider_model.is_empty());
        settings.validate().unwrap();
    }

    #[test]
    fn external_quiescence_latch_survives_store_reopen_and_can_be_cleared() {
        let path = std::env::temp_dir().join(format!("mapio-assistant-safety-{}-{}.sqlite3", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        {
            let store = Store::new(rusqlite::Connection::open(&path).unwrap()).unwrap();
            assert!(!store.external_quiescence_required().unwrap());
            store.set_external_quiescence_required(true).unwrap();
        }
        {
            let store = Store::new(rusqlite::Connection::open(&path).unwrap()).unwrap();
            assert!(store.external_quiescence_required().unwrap());
            store.set_external_quiescence_required(false).unwrap();
        }
        let store = Store::new(rusqlite::Connection::open(&path).unwrap()).unwrap();
        assert!(!store.external_quiescence_required().unwrap());
        drop(store);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn history_list_excludes_deleted_conversations() {
        let store = Store::new(rusqlite::Connection::open_in_memory().unwrap()).unwrap();
        store.append(&Record { conversation_id: "one".into(), role: "user".into(), text: "q".into(), incomplete: false }).unwrap();
        assert_eq!(store.conversations().unwrap(), vec!["one"]);
        store.delete_history().unwrap();
        assert!(store.conversations().unwrap().is_empty());
    }

    /// A fresh scratch directory per test, removed when the guard drops.
    struct Scratch(PathBuf);
    impl Scratch {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!("mapio-journal-{tag}-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
        fn journal(&self) -> Journal { Journal::new(self.0.join("history.jsonl")) }
        fn index(&self) -> rusqlite::Connection { rusqlite::Connection::open(self.0.join("history.sqlite3")).unwrap() }
        fn journal_bytes(&self) -> String { String::from_utf8_lossy(&std::fs::read(self.0.join("history.jsonl")).unwrap()).into_owned() }
    }
    impl Drop for Scratch {
        fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
    }

    fn rec(conversation: &str, text: &str) -> Record {
        Record { conversation_id: conversation.into(), role: "user".into(), text: text.into(), incomplete: false }
    }

    #[test]
    fn a_torn_final_write_is_skipped_and_cut_before_the_next_append() {
        let scratch = Scratch::new("torn");
        {
            let store = Store::with_journal(scratch.index(), scratch.journal()).unwrap();
            store.append(&rec("chat", "one")).unwrap();
            store.append(&rec("chat", "two")).unwrap();
        }
        // An interrupted write: a partial JSON line with no newline.
        let mut file = std::fs::OpenOptions::new().append(true).open(scratch.journal().path()).unwrap();
        std::io::Write::write_all(&mut file, b"{\"kind\":\"record\",\"conversation_id\":\"ch").unwrap();
        drop(file);
        {
            let store = Store::with_journal(scratch.index(), scratch.journal()).unwrap();
            assert_eq!(store.recent("chat", 10).unwrap(), vec![rec("chat", "one"), rec("chat", "two")]);
            store.append(&rec("chat", "three")).unwrap();
        }
        let store = Store::with_journal(scratch.index(), scratch.journal()).unwrap();
        assert_eq!(store.recent("chat", 10).unwrap(), vec![rec("chat", "one"), rec("chat", "two"), rec("chat", "three")]);
        let bytes = std::fs::read(scratch.journal().path()).unwrap();
        assert!(bytes.ends_with(b"\n"));
        assert_eq!(String::from_utf8_lossy(&bytes).lines().count(), 3, "the partial line was cut off, not kept");
    }

    #[test]
    fn a_corrupt_complete_line_refuses_to_open_the_history() {
        let scratch = Scratch::new("corrupt");
        std::fs::write(scratch.journal().path(), b"not-json\n").unwrap();
        assert!(Store::with_journal(scratch.index(), scratch.journal()).is_err());
    }

    #[test]
    fn the_index_is_rebuilt_from_the_journal_when_it_is_lost() {
        let scratch = Scratch::new("lost-index");
        {
            let store = Store::with_journal(scratch.index(), scratch.journal()).unwrap();
            store.append(&rec("chat", "kept")).unwrap();
            let mut assistant = Record { role: "assistant".into(), incomplete: true, ..rec("chat", "Hel") };
            store.append(&assistant).unwrap();
            assistant.text = "lo".into();
            assistant.incomplete = false;
            store.append(&assistant).unwrap();
        }
        std::fs::remove_file(scratch.0.join("history.sqlite3")).unwrap();
        let store = Store::with_journal(scratch.index(), scratch.journal()).unwrap();
        let rows = store.recent("chat", 10).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].text, "Hello");
        assert!(!rows[1].incomplete);
    }

    #[test]
    fn delete_history_removes_the_text_from_the_journal_and_stays_deleted_after_reopen() {
        let scratch = Scratch::new("delete");
        {
            let store = Store::with_journal(scratch.index(), scratch.journal()).unwrap();
            store.append(&rec("chat-1", "SECRET-ALPHA")).unwrap();
            store.append(&rec("chat-2", "SECRET-BETA")).unwrap();
            store.delete_history().unwrap();
        }
        let bytes = scratch.journal_bytes();
        assert!(!bytes.contains("SECRET-ALPHA") && !bytes.contains("SECRET-BETA"), "deleted text is gone from the journal");
        assert!(!scratch.0.join("history.jsonl.tmp").exists(), "no temp file is left behind");
        let store = Store::with_journal(scratch.index(), scratch.journal()).unwrap();
        assert!(store.recent("chat-1", 10).unwrap().is_empty());
        assert!(store.append(&rec("chat-1", "late")).is_err());
        store.append(&rec("chat-3", "fresh")).unwrap();
        drop(store);
        let store = Store::with_journal(scratch.index(), scratch.journal()).unwrap();
        assert_eq!(store.recent("chat-3", 10).unwrap(), vec![rec("chat-3", "fresh")]);
        assert!(store.recent("chat-2", 10).unwrap().is_empty());
    }

    #[test]
    fn per_conversation_delete_removes_only_that_conversation_text() {
        let scratch = Scratch::new("per-conversation");
        {
            let store = Store::with_journal(scratch.index(), scratch.journal()).unwrap();
            store.append(&rec("keep", "KEEP-TEXT")).unwrap();
            store.append(&rec("gone", "GONE-TEXT")).unwrap();
            store.delete_conversation("gone").unwrap();
        }
        let bytes = scratch.journal_bytes();
        assert!(!bytes.contains("GONE-TEXT"));
        assert!(bytes.contains("KEEP-TEXT"));
        let store = Store::with_journal(scratch.index(), scratch.journal()).unwrap();
        assert_eq!(store.recent("keep", 10).unwrap(), vec![rec("keep", "KEEP-TEXT")]);
        assert!(store.recent("gone", 10).unwrap().is_empty());
        assert!(store.append(&rec("gone", "late")).is_err());
        store.append(&rec("keep", "more")).unwrap();
        assert_eq!(store.recent("keep", 10).unwrap().len(), 2);
    }

    #[test]
    fn a_crash_before_the_rename_keeps_the_old_journal_and_removes_the_stray_temp() {
        let scratch = Scratch::new("crash-before-rename");
        {
            let store = Store::with_journal(scratch.index(), scratch.journal()).unwrap();
            store.append(&rec("chat", "STILL-HERE")).unwrap();
        }
        // The compacted temp was written and then the process died before the rename.
        std::fs::write(scratch.0.join("history.jsonl.tmp"), b"{\"kind\":\"delete_conversation\",\"conversation_id\":\"chat\"}\n").unwrap();
        let store = Store::with_journal(scratch.index(), scratch.journal()).unwrap();
        assert!(!scratch.0.join("history.jsonl.tmp").exists(), "the stray temp is removed on open");
        assert_eq!(store.recent("chat", 10).unwrap(), vec![rec("chat", "STILL-HERE")], "the delete never happened");
    }

    #[test]
    fn a_crash_after_the_rename_before_the_index_commit_is_applied_on_open() {
        let scratch = Scratch::new("crash-after-rename");
        {
            let store = Store::with_journal(scratch.index(), scratch.journal()).unwrap();
            store.append(&rec("chat", "SECRET-GAMMA")).unwrap();
            // Step two of a delete only: the journal is compacted, then the process dies
            // before the SQLite delete commits. The index file still holds the text.
            scratch.journal().compact_with(&Entry::DeleteHistory).unwrap();
        }
        assert!(!scratch.journal_bytes().contains("SECRET-GAMMA"));
        let store = Store::with_journal(scratch.index(), scratch.journal()).unwrap();
        assert!(store.recent("chat", 10).unwrap().is_empty(), "the index is rebuilt from the compacted journal");
        assert!(store.append(&rec("chat", "late")).is_err());
    }

    #[test]
    fn a_failed_journal_write_leaves_the_index_unchanged() {
        let scratch = Scratch::new("failed-write");
        let store = Store::with_journal(scratch.index(), scratch.journal()).unwrap();
        store.append(&rec("chat", "before")).unwrap();
        // Make the journal unwritable: the path becomes a directory.
        std::fs::remove_file(scratch.journal().path()).unwrap();
        std::fs::create_dir(scratch.journal().path()).unwrap();
        assert!(store.append(&rec("chat", "refused")).is_err());
        assert_eq!(store.recent("chat", 10).unwrap(), vec![rec("chat", "before")]);
    }
}
