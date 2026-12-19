//! Saved settings, live view filters and noise presets.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Arc;

use crate::model::Op;

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct WatchRule {
    pub path: String,
    #[serde(default = "default_threshold")]
    pub threshold: u32,
    #[serde(default = "default_window")]
    pub window_s: u32,
}
fn default_threshold() -> u32 {
    50
}
fn default_window() -> u32 {
    10
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Settings {
    pub heat_half_life_s: f64,
    pub mass_half_life_s: f64,
    pub retention_hours: u32,
    /// Size cap of history.db in MiB (oldest history is pruned first above it). Default 2048 (2 GiB).
    pub history_cap_mb: u32,
    /// Runs the benchmark history lists before older ones are archived to bench-archive (0 = keep every run listed, archive
    /// none). Default 200 (`bench_store::DEFAULT_RECENT_RUNS`). Archived runs are never deleted.
    pub runs_listed: u32,
    pub area_mode: String,
    pub noise: BTreeMap<String, bool>,
    pub hidden_paths: Vec<String>,
    pub watch: Vec<WatchRule>,
    pub alerts: bool,
    pub theme: String,
    pub close_to_tray: bool,
}

impl Default for Settings {
    fn default() -> Self {
        let noise = NOISE_PRESETS.iter().map(|p| (p.id.to_string(), p.default_on)).collect();
        Settings {
            heat_half_life_s: 5.0,
            mass_half_life_s: 600.0,
            retention_hours: 24,
            history_cap_mb: 2048,
            runs_listed: crate::bench_store::DEFAULT_RECENT_RUNS as u32,
            area_mode: "speed".into(),
            noise,
            hidden_paths: Vec::new(),
            watch: Vec::new(),
            alerts: true,
            theme: "system".into(),
            close_to_tray: true,
        }
    }
}

/// How the settings file was found at startup, for the UI.
#[derive(Serialize, Clone, Debug, PartialEq, Default)]
pub struct SettingsLoad {
    /// "ok", "missing" (first run: defaults), "recovered" (the file was not valid settings JSON: it was kept as
    /// `bad_file` and the defaults are in use) or "unreadable" (the file could not be read; left in place, defaults
    /// in use).
    pub status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bad_file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl SettingsLoad {
    /// Why saving must be refused: the settings file could not be read, or a bad file could not be set aside. In both
    /// cases the user's file is still where it was, and a save would replace it with defaults. None = saving is fine.
    pub fn blocks_saving(&self) -> Option<String> {
        let why = self.error.clone().unwrap_or_default();
        match (self.status, &self.bad_file) {
            ("unreadable", _) => Some(format!("Settings are not saved: settings.json could not be read ({why}). Fix or remove the file and restart MapIO.")),
            ("recovered", None) => Some(format!("Settings are not saved: settings.json is not valid and could not be set aside ({why}). Fix or remove the file and restart MapIO.")),
            _ => None,
        }
    }
}

/// Appends one line to ui.log in the data folder `dir` (rotated to ui.old.log past 1 MB), stamped with ms since 1970: the
/// app log the UI and the backend share, on Windows and Linux. A data folder that is a link is never written to.
pub fn append_app_log(dir: &Path, line: &str) {
    use std::io::Write;
    if is_reparse_point(dir) {
        return;
    }
    let p = dir.join("ui.log");
    if std::fs::metadata(&p).map(|m| m.len() > 1_000_000).unwrap_or(false) {
        let _ = std::fs::rename(&p, dir.join("ui.old.log"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
        let line: String = line.chars().take(4000).collect();
        let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        let _ = writeln!(f, "{ms} {line}");
    }
}

/// Whether `p` is a junction, symbolic link or other reparse point (not followed).
#[cfg(windows)]
pub fn is_reparse_point(p: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    std::fs::symlink_metadata(p).map(|m| m.file_attributes() & 0x400 != 0).unwrap_or(false)
}

#[cfg(unix)]
pub fn is_reparse_point(p: &Path) -> bool {
    std::fs::symlink_metadata(p).map(|m| m.file_type().is_symlink()).unwrap_or(false)
}

/// The temporary file a save writes before it replaces the settings file (same folder, so the rename stays on one
/// volume).
fn tmp_path(path: &Path) -> std::path::PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(".tmp");
    p.into()
}

/// Where a corrupt settings file is kept: `<name>.bad`, or `<name>.bad-<ms>` when a `.bad` already exists.
fn bad_path(path: &Path) -> std::path::PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(".bad");
    let p: std::path::PathBuf = p.into();
    if !p.exists() {
        return p;
    }
    let mut q = p.into_os_string();
    q.push(format!("-{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)));
    q.into()
}

/// One save at a time in this process (the temporary file name is fixed).
static SAVE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

impl Settings {
    /// Loads the settings and says how it went. A temporary file left by a save that was cut off is deleted (the
    /// settings file itself is still the last complete save, because a save only replaces it by a rename). A file that
    /// is not valid settings JSON is kept as `.bad` and the defaults are used, so nothing is silently overwritten.
    pub fn load_checked(path: &Path) -> (Settings, SettingsLoad) {
        let _ = std::fs::remove_file(tmp_path(path));
        // A read error other than "not found" is tried once more after a short pause (another program, such as a
        // virus scanner or a backup, may have the file open for a moment).
        let read = match std::fs::read_to_string(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                std::thread::sleep(std::time::Duration::from_millis(150));
                std::fs::read_to_string(path)
            }
            r => r,
        };
        match read {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Settings::load_from_value(Settings::default()), SettingsLoad { status: "missing", ..Default::default() }),
            Err(e) => (Settings::load_from_value(Settings::default()), SettingsLoad { status: "unreadable", bad_file: None, error: Some(e.to_string()) }),
            // Settings must be a JSON object: serde would also accept an array (as a tuple of fields).
            Ok(t) => match serde_json::from_str::<serde_json::Value>(&t).map_err(|e| e.to_string()).and_then(|v| if v.is_object() { serde_json::from_value::<Settings>(v).map_err(|e| e.to_string()) } else { Err("not a JSON object".into()) }) {
                Ok(s) => (Settings::load_from_value(s), SettingsLoad { status: "ok", ..Default::default() }),
                Err(e) => {
                    let bad = bad_path(path);
                    let kept = std::fs::rename(path, &bad).is_ok();
                    let st = SettingsLoad { status: "recovered", bad_file: kept.then(|| bad.display().to_string()), error: Some(format!("settings file is not valid: {e}")) };
                    (Settings::load_from_value(Settings::default()), st)
                }
            },
        }
    }
    pub fn load_from_value(mut s: Settings) -> Settings {
        for p in NOISE_PRESETS {
            s.noise.entry(p.id.to_string()).or_insert(p.default_on);
        }
        s.heat_half_life_s = s.heat_half_life_s.clamp(1.0, 60.0);
        s.mass_half_life_s = s.mass_half_life_s.clamp(30.0, 3600.0);
        // No upper bound: history is kept as long and as large as the user sets.
        s.retention_hours = s.retention_hours.max(1);
        s.history_cap_mb = s.history_cap_mb.max(64);
        s
    }
    /// Atomic save: flush a new sibling file, then replace the old file in one rename.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        use std::io::Write;
        let _g = SAVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let json = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        let tmp = tmp_path(path);
        let written = (|| {
            #[cfg(windows)]
            use std::os::windows::fs::OpenOptionsExt;
            #[cfg(unix)]
            use std::os::unix::fs::OpenOptionsExt;
            // A fresh file: delete any leftover, then create_new (fails if something reappeared) without following a
            // reparse point (FILE_FLAG_OPEN_REPARSE_POINT), so a planted link at the .tmp name is never written through.
            // remove_dir removes a junction itself (never its target); remove_file a file or file link.
            #[cfg(windows)]
            let _ = std::fs::remove_file(&tmp).or_else(|_| std::fs::remove_dir(&tmp));
            #[cfg(unix)]
            let _ = std::fs::remove_file(&tmp);
            #[cfg(windows)]
            let mut f = std::fs::OpenOptions::new().write(true).create_new(true).custom_flags(0x0020_0000).open(&tmp)?;
            #[cfg(unix)]
            let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
            f.write_all(json.as_bytes())?;
            f.sync_all()
        })();
        if let Err(e) = written.and_then(|_| replace_file(&tmp, path)) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        Ok(())
    }
}

/// Renames `from` over `to` in one step, flushed before it returns.
#[cfg(windows)]
fn replace_file(from: &Path, to: &Path) -> std::io::Result<()> {
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH};
    // SAFETY: both names are valid NUL-terminated HSTRINGs alive for the call.
    unsafe { MoveFileExW(&HSTRING::from(from.as_os_str()), &HSTRING::from(to.as_os_str()), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH) }.map_err(|e| std::io::Error::other(format!("could not replace the settings file: {e}")))
}

#[cfg(unix)]
fn replace_file(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::rename(from, to)?;
    let parent = to.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    std::fs::File::open(parent)?.sync_all()
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct OpsFilter {
    pub read: bool,
    pub write: bool,
    pub delete: bool,
    pub rename: bool,
}
impl Default for OpsFilter {
    fn default() -> Self {
        OpsFilter { read: true, write: true, delete: true, rename: true }
    }
}

/// Filters set from the filter bar (not saved between runs).
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct ViewFilters {
    pub procs: Vec<String>,
    pub ops: OpsFilter,
    pub exts: Vec<String>,
    pub min_io: u64,
    pub pattern: String,
}

pub struct NoisePreset {
    pub id: &'static str,
    pub label: &'static str,
    pub desc: &'static str,
    pub default_on: bool,
    paths: &'static [&'static str],
    procs: &'static [&'static str],
}

#[cfg(windows)]
pub const NOISE_PRESETS: &[NoisePreset] = &[
    NoisePreset { id: "pagefile", label: "Page, swap and hibernation files", desc: "pagefile.sys, swapfile.sys, hiberfil.sys", default_on: true, paths: &[], procs: &[] },
    NoisePreset { id: "ntfs", label: "NTFS metadata ($MFT, $LogFile, $Extend)", desc: "Any path part starting with $, except $Recycle.Bin", default_on: true, paths: &[], procs: &[] },
    NoisePreset {
        id: "browser",
        label: "Browser caches",
        desc: "Cache, Code Cache, GPUCache, cache2 and INetCache folders under AppData",
        default_on: true,
        paths: &[],
        procs: &[],
    },
    NoisePreset {
        id: "defender",
        label: "Microsoft Defender",
        desc: "MsMpEng.exe, MpDefenderCoreService.exe, NisSrv.exe and Defender's own folders",
        default_on: true,
        paths: &["\\windows defender\\", "\\microsoft\\windows defender"],
        procs: &["msmpeng.exe", "mpdefendercoreservice.exe", "nissrv.exe", "mssense.exe"],
    },
    NoisePreset {
        id: "indexer",
        label: "Windows Search indexer",
        desc: "SearchIndexer.exe, SearchProtocolHost.exe, SearchFilterHost.exe and the index data",
        default_on: true,
        paths: &["\\microsoft\\search\\data\\"],
        procs: &["searchindexer.exe", "searchprotocolhost.exe", "searchfilterhost.exe"],
    },
    NoisePreset { id: "svi", label: "System Volume Information", desc: "Restore points and volume shadow data", default_on: true, paths: &["\\system volume information"], procs: &[] },
    NoisePreset { id: "prefetch", label: "Windows Prefetch", desc: "C:\\Windows\\Prefetch", default_on: false, paths: &["\\windows\\prefetch\\"], procs: &[] },
    NoisePreset {
        id: "logs",
        label: "Windows event and system logs",
        desc: "winevt\\Logs, System32\\LogFiles, Windows\\Logs",
        default_on: false,
        paths: &["\\winevt\\logs\\", "\\system32\\logfiles\\", "\\windows\\logs\\"],
        procs: &[],
    },
];

/// Linux presets: same shape and ids as the Windows list, paths in POSIX form. The ids here are not
/// the Windows ids, so `Filter::path_ok` applies the plain path-part match to them.
#[cfg(unix)]
pub const NOISE_PRESETS: &[NoisePreset] = &[
    NoisePreset { id: "swap", label: "Swap files", desc: "/swapfile and /swap.img", default_on: true, paths: &["/swapfile", "/swap.img"], procs: &[] },
    NoisePreset {
        id: "linux-browser",
        label: "Browser caches",
        desc: "Cache folders under ~/.cache for Firefox, Chromium, Chrome, Edge and Brave",
        default_on: true,
        paths: &["/.cache/mozilla/", "/.cache/chromium/", "/.cache/google-chrome/", "/.cache/microsoft-edge/", "/.cache/bravesoftware/"],
        procs: &[],
    },
    NoisePreset { id: "thumbs", label: "Thumbnail cache", desc: "~/.cache/thumbnails", default_on: true, paths: &["/.cache/thumbnails/"], procs: &[] },
    NoisePreset {
        id: "journal",
        label: "System journal",
        desc: "/var/log/journal and /run/log/journal",
        default_on: false,
        paths: &["/var/log/journal/", "/run/log/journal/"],
        procs: &[],
    },
];

#[derive(Serialize)]
pub struct PresetInfo {
    pub id: &'static str,
    pub label: &'static str,
    pub desc: &'static str,
}

pub fn preset_infos() -> Vec<PresetInfo> {
    NOISE_PRESETS.iter().map(|p| PresetInfo { id: p.id, label: p.label, desc: p.desc }).collect()
}

/// Fast compiled form of noise presets + hidden paths + view filters.
pub struct Filter {
    noise: Vec<&'static NoisePreset>,
    hidden: Vec<String>,
    procs: Vec<String>,
    ops: OpsFilter,
    exts: Vec<String>,
    min_io: u64,
    pattern: Option<Vec<char>>,
    pattern_sub: Option<String>,
    path_cache: HashMap<Arc<str>, bool>,
    proc_cache: HashMap<Arc<str>, bool>,
}

impl Filter {
    pub fn new(settings: &Settings, view: &ViewFilters) -> Filter {
        let noise = NOISE_PRESETS.iter().filter(|p| settings.noise.get(p.id).copied().unwrap_or(p.default_on)).collect();
        let pat = view.pattern.trim().to_lowercase();
        let (pattern, pattern_sub) = if pat.is_empty() {
            (None, None)
        } else if pat.contains('*') || pat.contains('?') {
            (Some(pat.chars().collect()), None)
        } else {
            (None, Some(pat))
        };
        Filter {
            noise,
            hidden: settings.hidden_paths.iter().map(|h| {
                if h.starts_with('/') { if h == "/" { "/".into() } else { h.trim_end_matches('/').to_string() } }
                else { h.trim_end_matches('\\').to_lowercase() }
            }).filter(|h| !h.is_empty()).collect(),
            procs: view.procs.iter().map(|p| p.trim().to_lowercase()).filter(|p| !p.is_empty()).collect(),
            ops: view.ops.clone(),
            exts: view.exts.iter().map(|e| e.trim().trim_start_matches('.').to_lowercase()).filter(|e| !e.is_empty()).collect(),
            min_io: view.min_io,
            pattern,
            pattern_sub,
            path_cache: HashMap::new(),
            proc_cache: HashMap::new(),
        }
    }

    pub fn allow(&mut self, path: &Arc<str>, proc_name: &Arc<str>, op: Op, bytes: u64) -> bool {
        self.allow_sized(path, proc_name, op, Some(bytes))
    }

    /// For an operation whose byte count is unknown (fanotify): the minimum-size floor cannot judge it, so only the
    /// operation, process and path filters apply.
    pub fn allow_unknown_bytes(&mut self, path: &Arc<str>, proc_name: &Arc<str>, op: Op) -> bool {
        self.allow_sized(path, proc_name, op, None)
    }

    fn allow_sized(&mut self, path: &Arc<str>, proc_name: &Arc<str>, op: Op, bytes: Option<u64>) -> bool {
        let op_ok = match op {
            Op::Read => self.ops.read,
            Op::Write | Op::Create => self.ops.write,
            Op::Delete => self.ops.delete,
            Op::Rename => self.ops.rename,
        };
        if !op_ok {
            return false;
        }
        if self.min_io > 0 && matches!(op, Op::Read | Op::Write) && bytes.is_some_and(|b| b < self.min_io) {
            return false;
        }
        let proc_ok = match self.proc_cache.get(proc_name) {
            Some(&v) => v,
            None => {
                let v = self.proc_ok(&proc_name.to_lowercase());
                if self.proc_cache.len() > 20_000 {
                    self.proc_cache.clear();
                }
                self.proc_cache.insert(proc_name.clone(), v);
                v
            }
        };
        if !proc_ok {
            return false;
        }
        match self.path_cache.get(path) {
            Some(&v) => v,
            None => {
                let hidden = self.hidden.iter().any(|h| {
                    if h.starts_with('/') {
                        h == "/" && path.starts_with('/') || path.as_ref() == h || path.strip_prefix(h.as_str()).is_some_and(|rest| rest.starts_with('/'))
                    } else {
                        let lower = path.to_lowercase();
                        lower == *h || lower.strip_prefix(h.as_str()).is_some_and(|rest| rest.starts_with('\\'))
                    }
                });
                let v = !hidden && self.path_ok(&path.to_lowercase());
                if self.path_cache.len() > 300_000 {
                    self.path_cache.clear();
                }
                self.path_cache.insert(path.clone(), v);
                v
            }
        }
    }

    fn proc_ok(&self, p: &str) -> bool {
        if self.noise.iter().any(|n| n.procs.contains(&p)) {
            return false;
        }
        self.procs.is_empty() || self.procs.iter().any(|x| p.contains(x.as_str()))
    }

    fn path_ok(&self, p: &str) -> bool {
        for n in &self.noise {
            let hit = match n.id {
                "pagefile" => p.ends_with("\\pagefile.sys") || p.ends_with("\\swapfile.sys") || p.ends_with("\\hiberfil.sys"),
                "ntfs" => p.split('\\').skip(1).any(|c| c.starts_with('$') && c != "$recycle.bin"),
                "browser" => {
                    p.contains("\\appdata\\")
                        && ["\\cache\\", "\\cache2\\", "\\code cache\\", "\\gpucache\\", "\\shadercache\\", "\\cache_data\\", "\\inetcache\\", "\\dawncache\\", "\\grshadercache\\"]
                            .iter()
                            .any(|x| p.contains(x))
                }
                _ => n.paths.iter().any(|x| p.contains(x)),
            };
            if hit {
                return false;
            }
        }
        if !self.exts.is_empty() {
            let last = p.rsplit('\\').next().unwrap_or("");
            let ext = last.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
            if !self.exts.iter().any(|e| e == ext) {
                return false;
            }
        }
        if let Some(sub) = &self.pattern_sub {
            if !p.contains(sub.as_str()) {
                return false;
            }
        }
        if let Some(pat) = &self.pattern {
            let text: Vec<char> = p.chars().collect();
            // Unanchored: allow the pattern to match anywhere.
            let mut full = vec!['*'];
            full.extend(pat.iter());
            full.push('*');
            if !wildcard(&full, &text) {
                return false;
            }
        }
        true
    }
}

fn wildcard(p: &[char], t: &[char]) -> bool {
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star, mut mark) = (None::<usize>, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

#[cfg(test)]
mod tests {
    #[test]
    fn unknown_bytes_pass_the_size_floor_but_still_obey_the_operation_filters() {
        // fanotify reports no size: the minimum-size floor cannot judge it, so it passes; a disabled operation still refuses it.
        let v = ViewFilters { min_io: 1 << 20, ..Default::default() };
        let mut f = Filter::new(&Settings::default(), &v);
        let (p, pr): (Arc<str>, Arc<str>) = (Arc::from("/home/a"), Arc::from("p"));
        assert!(f.allow_unknown_bytes(&p, &pr, Op::Read), "a read with no size is not judged by the size floor");
        assert!(!f.allow(&p, &pr, Op::Read, 1), "a known small read is still filtered");
        let v = ViewFilters { min_io: 1 << 20, ops: OpsFilter { read: false, ..Default::default() }, ..Default::default() };
        let mut f = Filter::new(&Settings::default(), &v);
        assert!(!f.allow_unknown_bytes(&p, &pr, Op::Read), "a disabled operation refuses unknown bytes too");
    }

    use super::*;

    #[test]
    fn the_app_log_appends_stamped_lines_and_rotates_past_one_megabyte() {
        let d = std::env::temp_dir().join(format!("mapio-applog-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        append_app_log(&d, "launch run: starting");
        append_app_log(&d, "second");
        let t = std::fs::read_to_string(d.join("ui.log")).unwrap();
        let lines: Vec<&str> = t.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].ends_with(" launch run: starting") && lines[0].split(' ').next().unwrap().parse::<u64>().unwrap() > 1_700_000_000_000);
        std::fs::write(d.join("ui.log"), vec![b'x'; 1_000_001]).unwrap();
        append_app_log(&d, "after rotation");
        assert_eq!(std::fs::metadata(d.join("ui.old.log")).unwrap().len(), 1_000_001);
        assert!(std::fs::read_to_string(d.join("ui.log")).unwrap().ends_with(" after rotation\n"));
        let _ = std::fs::remove_dir_all(&d);
    }

    fn a(s: &str) -> Arc<str> {
        Arc::from(s)
    }

    #[test]
    fn noise_and_filters() {
        let s = Settings::default();
        let mut f = Filter::new(&s, &ViewFilters::default());
        let p = a("explorer.exe");
        // The Windows noise presets; Linux has its own list (linux_preset_tests).
        #[cfg(windows)]
        {
            assert!(!f.allow(&a("C:\\pagefile.sys"), &p, Op::Read, 4096));
            assert!(!f.allow(&a("C:\\$Mft"), &p, Op::Read, 4096));
            assert!(f.allow(&a("C:\\$Recycle.Bin\\x"), &p, Op::Read, 4096));
            assert!(!f.allow(&a("C:\\Users\\me\\AppData\\Local\\Google\\Chrome\\User Data\\Default\\Cache\\Cache_Data\\f_1"), &p, Op::Read, 1));
            assert!(!f.allow(&a("C:\\x.txt"), &a("MsMpEng.exe"), Op::Read, 1));
            assert!(f.allow(&a("C:\\Users\\me\\doc.txt"), &p, Op::Write, 1));
        }
        #[cfg(not(windows))]
        let _ = &mut f;

        let v = ViewFilters { exts: vec![".TXT".into()], pattern: "users\\*\\doc".into(), ..Default::default() };
        let mut f = Filter::new(&s, &v);
        assert!(f.allow(&a("C:\\Users\\me\\doc.txt"), &p, Op::Write, 1));
        assert!(!f.allow(&a("C:\\Users\\me\\doc.md"), &p, Op::Write, 1));
        assert!(!f.allow(&a("C:\\Temp\\doc.txt"), &p, Op::Write, 1));
    }

    /// A fresh folder in the temp folder (the configured temporary folder), removed by the caller.
    fn scratch(tag: &str) -> std::path::PathBuf {
        let d = crate::bench::test_root().join(format!("mapio-settings-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn custom(i: u32) -> Settings {
        Settings { retention_hours: 2 + i, hidden_paths: vec![format!("C:\\Temp{i}\\")], watch: vec![WatchRule { path: format!("D:\\w{i}"), threshold: 10 + i, window_s: 5 }], theme: if i.is_multiple_of(2) { "dark".into() } else { "light".into() }, alerts: i.is_multiple_of(3), ..Default::default() }
    }

    #[test]
    fn save_then_load_round_trips() {
        let d = scratch("rt");
        let p = d.join("settings.json");
        for i in 0..8 {
            let s = custom(i);
            s.save(&p).unwrap();
            let (back, st) = Settings::load_checked(&p);
            assert_eq!(st.status, "ok");
            assert_eq!(serde_json::to_value(&back).unwrap(), serde_json::to_value(Settings::load_from_value(s)).unwrap());
            assert!(!tmp_path(&p).exists(), "no temporary file left after a save");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_save_cut_off_mid_write_keeps_the_old_settings() {
        let d = scratch("kill");
        let p = d.join("settings.json");
        custom(1).save(&p).unwrap();
        // A save killed after writing part of the temporary file: the rename never happened.
        std::fs::write(tmp_path(&p), b"{\"retention_hours\": 9, \"hidden_pa").unwrap();
        let (s, st) = Settings::load_checked(&p);
        assert_eq!(st.status, "ok");
        assert_eq!(s.retention_hours, 3, "the last complete save");
        assert_eq!(s.watch[0].path, "D:\\w1");
        assert!(!tmp_path(&p).exists(), "the leftover temporary file is cleaned up");
        // A save that cannot write its temporary file fails and leaves the settings file as it was.
        std::fs::create_dir(tmp_path(&p)).unwrap();
        std::fs::write(tmp_path(&p).join("x"), b"x").unwrap();
        assert!(custom(5).save(&p).is_err());
        let _ = std::fs::remove_dir_all(tmp_path(&p));
        assert_eq!(Settings::load_checked(&p).0.retention_hours, 3);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_corrupt_file_is_kept_as_bad_and_reported() {
        let d = scratch("bad");
        let p = d.join("settings.json");
        std::fs::write(&p, b"{ not json").unwrap();
        let (s, st) = Settings::load_checked(&p);
        assert_eq!(st.status, "recovered");
        assert!(st.error.is_some());
        let bad = std::path::PathBuf::from(st.bad_file.clone().expect("kept"));
        assert_eq!(bad, d.join("settings.json.bad"));
        assert_eq!(std::fs::read(&bad).unwrap(), b"{ not json", "the corrupt file is kept as it was");
        assert!(!p.exists());
        assert_eq!(s.retention_hours, Settings::default().retention_hours);
        // A second corrupt file does not overwrite the first .bad.
        std::fs::write(&p, b"{ also bad").unwrap();
        let (_, st2) = Settings::load_checked(&p);
        assert!(st2.bad_file.unwrap().contains("settings.json.bad-"));
        assert_eq!(std::fs::read(&bad).unwrap(), b"{ not json");
        // First run: no file is not an error.
        let _ = std::fs::remove_dir_all(&d);
        let d2 = scratch("missing");
        assert_eq!(Settings::load_checked(&d2.join("settings.json")).1.status, "missing");
        let _ = std::fs::remove_dir_all(&d2);
    }

    #[test]
    fn an_unreadable_file_blocks_saving_and_is_never_overwritten() {
        let d = scratch("unreadable");
        let p = d.join("settings.json");
        // A name that exists but cannot be read as a file (a folder stands in for a locked or denied file).
        std::fs::create_dir(&p).unwrap();
        std::fs::write(p.join("keep.txt"), b"user data").unwrap();
        let (s, st) = Settings::load_checked(&p);
        assert_eq!(st.status, "unreadable");
        assert_eq!(s.retention_hours, Settings::default().retention_hours);
        let why = st.blocks_saving().expect("saving refused");
        assert!(why.contains("not saved"), "{why}");
        assert!(p.join("keep.txt").exists(), "nothing touched");
        // Recovered with the bad file kept: saving is fine. Recovered without (rename failed): refused.
        assert!(SettingsLoad { status: "recovered", bad_file: Some("x.bad".into()), error: None }.blocks_saving().is_none());
        assert!(SettingsLoad { status: "recovered", bad_file: None, error: Some("e".into()) }.blocks_saving().is_some());
        assert!(SettingsLoad { status: "ok", ..Default::default() }.blocks_saving().is_none());
        assert!(SettingsLoad { status: "missing", ..Default::default() }.blocks_saving().is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_json_array_counts_as_invalid() {
        let d = scratch("array");
        let p = d.join("settings.json");
        std::fs::write(&p, b"[]").unwrap();
        assert_eq!(Settings::load_checked(&p).1.status, "recovered");
        assert!(d.join("settings.json.bad").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(windows)]
    #[test]
    fn a_planted_link_at_the_temp_name_is_not_written_through() {
        use std::os::windows::process::CommandExt;
        let d = scratch("tmplink");
        let p = d.join("settings.json");
        let target = d.join("elsewhere");
        std::fs::create_dir(&target).unwrap();
        // A junction at settings.json.tmp: the save deletes the link (not its target) and makes a fresh file.
        let ok = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(tmp_path(&p)).arg(&target).creation_flags(0x0800_0000).output().map(|o| o.status.success()).unwrap_or(false);
        assert!(ok, "could not make the test junction");
        custom(2).save(&p).unwrap();
        assert_eq!(Settings::load_checked(&p).0.retention_hours, 4);
        assert!(target.exists() && std::fs::read_dir(&target).unwrap().count() == 0, "nothing written into the link's target");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn reparse_points_are_recognised() {
        let d = scratch("reparse");
        assert!(!is_reparse_point(&d));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn hidden_paths() {
        let s = Settings { hidden_paths: vec!["C:\\Temp\\".into()], ..Default::default() };
        let mut f = Filter::new(&s, &ViewFilters::default());
        let p = a("x.exe");
        assert!(!f.allow(&a("C:\\Temp\\a"), &p, Op::Read, 1));
        assert!(!f.allow(&a("C:\\Temp"), &p, Op::Read, 1));
        assert!(f.allow(&a("C:\\Temporary\\a"), &p, Op::Read, 1));
    }

    #[test]
    fn hidden_linux_paths_preserve_case_and_component_boundaries() {
        let s = Settings { hidden_paths: vec!["/home/User/Private/".into()], ..Default::default() };
        let mut f = Filter::new(&s, &ViewFilters::default());
        let p = a("app");
        assert!(!f.allow(&a("/home/User/Private/file"), &p, Op::Read, 1));
        assert!(f.allow(&a("/home/user/Private/file"), &p, Op::Read, 1));
        assert!(f.allow(&a("/home/User/Private2/file"), &p, Op::Read, 1));
    }

    #[cfg(unix)]
    #[test]
    fn unix_settings_replace_keeps_link_target_unchanged() {
        use std::os::unix::fs::symlink;
        let d = scratch("unix-link");
        let p = d.join("settings.json");
        let target = d.join("elsewhere");
        std::fs::write(&target, b"keep").unwrap();
        symlink(&target, tmp_path(&p)).unwrap();
        custom(2).save(&p).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"keep");
        assert_eq!(Settings::load_checked(&p).0.retention_hours, 4);
        custom(3).save(&p).unwrap();
        assert_eq!(Settings::load_checked(&p).0.retention_hours, 5);
        let _ = std::fs::remove_dir_all(&d);
    }

}

#[cfg(unix)]
#[cfg(test)]
mod linux_preset_tests {
    use super::*;

    #[test]
    fn linux_presets_hide_their_paths_and_keep_other_paths() {
        let f = Filter::new(&Settings::default(), &ViewFilters::default());
        assert!(!f.path_ok("/home/user/.cache/mozilla/firefox/abc/cache2/entries/1"));
        assert!(!f.path_ok("/home/user/.cache/thumbnails/large/x.png"));
        assert!(!f.path_ok("/swapfile"));
        assert!(f.path_ok("/home/user/Documents/report.odt"));
    }
}
