//! Aggregation engine: turns raw ETW events into the activity tree, feed, throughput and history.

use crossbeam_channel::Receiver;
use parking_lot::Mutex;
use serde::Serialize;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::capture_types::{Counters, EventCategory, EventSource, ProcInfo, ProcMap, RawEv};
use crate::history::{self, Cnt, SecondBatch};
use crate::model::{AreaMode, ChildInfo, Decay, Ev, FNode, Op, TopItem, Tree};
use crate::settings::{Filter, Settings, ViewFilters};
#[cfg(windows)]
use crate::winapi;
#[cfg(unix)]
mod winapi {
    pub fn process_image(pid: u32) -> Option<String> {
        std::fs::read_link(format!("/proc/{pid}/exe")).ok()?.into_os_string().into_string().ok()
    }
    pub fn file_name(path: &str) -> &str { path.rsplit('/').next().unwrap_or(path) }
}

/// How many children to send per level: wide for 2 levels, narrower when 3 levels are shown.
pub fn caps_for(depth: u32) -> &'static [usize] {
    if depth >= 3 {
        &[36, 12, 6]
    } else {
        &[64, 18]
    }
}

pub fn area_mode_of(s: &str) -> AreaMode {
    match s {
        "ops" => AreaMode::Ops,
        "bytes" => AreaMode::Bytes,
        _ => AreaMode::Speed,
    }
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

#[derive(Serialize, Clone)]
pub struct FeedEv {
    pub t: u64,
    pub pr: Arc<str>,
    pub op: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<EventCategory>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<EventSource>,
    pub p: Arc<str>,
    /// Bytes, 0 when unknown: check `bytes_unknown` before showing a size.
    pub b: u64,
    /// The producer reported no byte count (fanotify): `b` is not a measurement.
    #[serde(rename = "bu", skip_serializing_if = "std::ops::Not::not")]
    pub bytes_unknown: bool,
}

#[derive(Serialize, Clone)]
pub struct ProcTop {
    pub name: String,
    pub exe: Option<String>,
    pub hr: f64,
    pub hw: f64,
    pub rb: u64,
    pub wb: u64,
    pub ops: u64,
    /// Operations whose byte count is unknown (fanotify): rb/wb exclude them. Omitted when zero.
    #[serde(skip_serializing_if = "is_zero_u64")]
    pub uo: u64,
}

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

#[derive(Default)]
struct PStat {
    hr: Decay,
    hw: Decay,
    mb: Decay,
    rb: u64,
    wb: u64,
    ops: u64,
    uo: u64,
    exe: Option<String>,
}

#[derive(Serialize, Clone)]
pub struct Tops {
    pub files: Vec<TopItem>,
    pub folders: Vec<TopItem>,
    pub procs: Vec<ProcTop>,
}

#[derive(Serialize, Clone)]
pub struct DriveTick {
    pub d: Arc<str>,
    pub r: u64,
    pub w: u64,
}

#[derive(Serialize, Clone)]
pub struct SessDrive {
    pub d: String,
    pub rb: u64,
    pub wb: u64,
}

/// Everything moved since MapIO started (or since the session counter was reset), after noise filters.
#[derive(Serialize, Clone, Default)]
pub struct Session {
    pub since: u64,
    pub rb: u64,
    pub wb: u64,
    pub ro: u64,
    pub wo: u64,
    pub dl: u64,
    pub rn: u64,
    /// Operations whose byte count is unknown (fanotify). They are in ro/wo; rb/wb do not include them.
    pub uo: u64,
    pub drives: Vec<SessDrive>,
}

#[derive(Serialize, Clone)]
pub struct Totals {
    pub session: Session,
    pub r_bps: f64,
    pub w_bps: f64,
    pub eps: f64,
    pub dropped: u64,
    pub sampling: bool,
    pub unresolved_pct: f64,
    pub nodes: usize,
}

#[derive(Serialize, Clone)]
pub struct Frame {
    pub t: u64,
    pub focus: String,
    pub root: Option<FNode>,
    pub feed: Vec<FeedEv>,
    pub totals: Totals,
}

#[derive(Serialize, Clone)]
pub struct Alert {
    pub path: String,
    pub files: usize,
    pub window_s: u32,
}

pub struct View {
    pub focus: String,
    pub depth: u32,
    pub scope: Scope,
}

/// What sizes count: speed right now, or bytes moved in a time window.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Scope {
    Live,
    Min5,
    Hour1,
    Session,
    Day1,
}

impl Scope {
    pub fn parse(s: &str) -> Scope {
        match s {
            "live" => Scope::Live,
            "5m" => Scope::Min5,
            "1h" => Scope::Hour1,
            "24h" => Scope::Day1,
            _ => Scope::Session,
        }
    }
    /// The (from, to) window in seconds for this scope.
    pub fn window(self, now_s: u64, since_ms: u64) -> (u64, u64) {
        let from = match self {
            Scope::Live => now_s.saturating_sub(60),
            Scope::Min5 => now_s.saturating_sub(300),
            Scope::Hour1 => now_s.saturating_sub(3600),
            Scope::Day1 => now_s.saturating_sub(86_400),
            Scope::Session => since_ms / 1000,
        };
        (from, now_s)
    }
    /// How often the window tree is rebuilt.
    pub fn refresh(self) -> Duration {
        match self {
            Scope::Live | Scope::Min5 | Scope::Session => Duration::from_secs(2),
            Scope::Hour1 => Duration::from_secs(10),
            Scope::Day1 => Duration::from_secs(60),
        }
    }
}

/// A tree of totals for one time window, rebuilt from history in the background.
pub struct WinTree {
    pub scope: Scope,
    pub gen: u64,
    pub tree: Tree,
    pub built: Instant,
}

struct WatchState {
    prefix: String,
    threshold: usize,
    window_ms: u64,
    hits: VecDeque<(u64, Arc<str>)>,
    last_alert: u64,
}

pub struct State {
    pub tree: Tree,
    pub settings: Settings,
    pub view_filters: ViewFilters,
    pub view: View,
    filter: Filter,
    procs: HashMap<Arc<str>, PStat>,
    feed: VecDeque<FeedEv>,
    feed_total: u64,
    cur_sec: u64,
    sec_rows: HashMap<(Arc<str>, Arc<str>), Cnt>,
    /// Per (path, process, category, source) in this second: (known bytes, operations, operations with unknown bytes).
    #[allow(clippy::type_complexity)] // the nested type is the stored shape; an alias would only move it
    sec_activity: HashMap<(Arc<str>, Arc<str>, EventCategory, EventSource), (u64, u64, u64)>,
    sec_tp: HashMap<Arc<str>, (u64, u64)>,
    sess: Session,
    sess_drives: HashMap<Arc<str>, (u64, u64)>,
    last_tp: Vec<DriveTick>,
    pending_ticks: Vec<(u64, Vec<DriveTick>)>,
    recent_batches: VecDeque<Arc<SecondBatch>>,
    watches: Vec<WatchState>,
    pending_alerts: Vec<Alert>,
    hist_tx: history::HistTx,
    /// Bumped whenever filters or noise settings change, so window trees rebuild.
    pub filter_gen: u64,
    pub win: Option<Arc<WinTree>>,
    /// Set when the live tree was reset by a filter change and should be refilled from history.
    pub refill_from: Option<u64>,
    last_compact: Instant,
    last_events: u64,
    eps: f64,
    last_dropped: u64,
    dropped_recent: u64,
    last_rate_check: Instant,
}

impl State {
    /// The history writer, for other producers (disk seconds).
    #[cfg(windows)]
    pub fn history_tx(&self) -> history::HistTx {
        self.hist_tx.clone()
    }

    pub fn new(settings: Settings, hist_tx: history::HistTx) -> State {
        let view_filters = ViewFilters::default();
        let filter = Filter::new(&settings, &view_filters);
        let tree = Tree::new(settings.heat_half_life_s, settings.mass_half_life_s);
        let mut s = State {
            tree,
            filter,
            view_filters,
            view: View { focus: String::new(), depth: 2, scope: Scope::Session },
            procs: HashMap::new(),
            feed: VecDeque::new(),
            feed_total: 0,
            cur_sec: 0,
            sec_rows: HashMap::new(),
            sec_activity: HashMap::new(),
            sess: Session { since: now_ms(), ..Default::default() },
            sess_drives: HashMap::new(),
            sec_tp: HashMap::new(),
            last_tp: Vec::new(),
            pending_ticks: Vec::new(),
            recent_batches: VecDeque::new(),
            watches: Vec::new(),
            pending_alerts: Vec::new(),
            hist_tx,
            filter_gen: 0,
            win: None,
            refill_from: None,
            last_compact: Instant::now(),
            last_events: 0,
            eps: 0.0,
            last_dropped: 0,
            dropped_recent: 0,
            last_rate_check: Instant::now(),
            settings,
        };
        s.rebuild_watches();
        s
    }

    fn rebuild_watches(&mut self) {
        self.watches = self
            .settings
            .watch
            .iter()
            .filter(|w| !w.path.trim().is_empty())
            .map(|w| WatchState {
                prefix: if w.path.trim().starts_with('/') {
                    let p = w.path.trim();
                    if p == "/" { "/".to_string() } else { p.trim_end_matches('/').to_string() }
                } else { w.path.trim().trim_end_matches('\\').to_lowercase() },
                threshold: w.threshold.max(1) as usize,
                window_ms: w.window_s.max(1) as u64 * 1000,
                hits: VecDeque::new(),
                last_alert: 0,
            })
            .collect();
    }

    /// Apply new settings. Returns true if the map had to restart.
    pub fn apply_settings(&mut self, s: Settings) -> bool {
        let reset = s.noise != self.settings.noise || s.hidden_paths != self.settings.hidden_paths;
        let hl_changed = s.heat_half_life_s != self.settings.heat_half_life_s || s.mass_half_life_s != self.settings.mass_half_life_s;
        if s.retention_hours != self.settings.retention_hours {
            let _ = self.hist_tx.try_send(history::Msg::Retention(s.retention_hours));
        }
        if s.history_cap_mb != self.settings.history_cap_mb {
            let _ = self.hist_tx.try_send(history::Msg::Cap(s.history_cap_mb as u64 * 1024 * 1024));
        }
        if s.runs_listed != self.settings.runs_listed {
            crate::bench_store::set_recent_runs(s.runs_listed as usize);
        }
        self.settings = s;
        self.rebuild_watches();
        if hl_changed {
            self.tree.hl_heat = self.settings.heat_half_life_s * 1000.0;
            self.tree.hl_mass = self.settings.mass_half_life_s * 1000.0;
        }
        if reset {
            self.filter = Filter::new(&self.settings, &self.view_filters);
            self.reset_tree();
        }
        reset
    }

    pub fn apply_view_filters(&mut self, v: ViewFilters) {
        self.view_filters = v;
        self.filter = Filter::new(&self.settings, &self.view_filters);
        self.reset_tree();
    }

    fn reset_tree(&mut self) {
        self.filter_gen += 1;
        self.win = None;
        // History up to now is replayed under the new filters by the window thread.
        self.refill_from = Some(now_ms() / 1000);
        self.tree = Tree::new(self.settings.heat_half_life_s, self.settings.mass_half_life_s);
        self.procs.clear();
        self.recent_batches.clear();
    }

    pub fn area_mode(&self) -> AreaMode {
        area_mode_of(&self.settings.area_mode)
    }

    fn ingest(&mut self, raw: RawEv, proc_map: &HashMap<u32, ProcInfo>, local_names: &mut HashMap<u32, (Arc<str>, Option<String>, Instant)>) {
        let (proc_name, exe) = match raw.pid {
            0 => (Arc::from("Idle"), None),
            #[cfg(windows)]
            4 => (Arc::from("System"), None),
            pid => match proc_map.get(&pid) {
                Some(p) => (p.name.clone(), p.exe.clone()),
                None => {
                    let fresh = local_names.get(&pid).map(|(_, _, t)| t.elapsed() < Duration::from_secs(30)).unwrap_or(false);
                    if !fresh {
                        let exe = winapi::process_image(pid);
                        let name: Arc<str> = match &exe {
                            Some(e) => Arc::from(winapi::file_name(e)),
                            None => Arc::from(format!("pid {}", pid).as_str()),
                        };
                        local_names.insert(pid, (name, exe, Instant::now()));
                    }
                    let (n, e, _) = &local_names[&pid];
                    (n.clone(), e.clone())
                }
            },
        };
        let path: Arc<str> = match raw.path {
            Some(p) => p,
            None => Arc::from(format!("Unresolved\\{}", proc_name).as_str()),
        };
        // An unknown byte count adds an operation, never bytes: it is not a measured zero.
        let unknown = u64::from(raw.bytes.is_none());
        let bytes = raw.bytes.map_or(0, u64::from);
        let allowed = match raw.bytes {
            Some(_) => self.filter.allow(&path, &proc_name, raw.op, bytes),
            None => self.filter.allow_unknown_bytes(&path, &proc_name, raw.op),
        };
        if !allowed {
            return;
        }
        self.sess.uo += unknown;
        let ev = Ev { ts: raw.ts, proc_name: proc_name.clone(), op: raw.op, bytes, ops: 1, unknown, path: path.clone() };
        self.tree.apply(&ev);

        // Process stats
        let hl_heat = self.tree.hl_heat;
        let hl_mass = self.tree.hl_mass;
        let ps = self.procs.entry(proc_name.clone()).or_default();
        let weight = bytes as f64 + crate::model::OP_WEIGHT;
        if raw.op == Op::Read {
            ps.hr.add(raw.ts, weight, hl_heat);
            ps.rb += bytes;
        } else {
            ps.hw.add(raw.ts, weight, hl_heat);
            ps.wb += bytes;
        }
        ps.mb.add(raw.ts, weight, hl_mass);
        ps.ops += 1;
        ps.uo += unknown;
        if ps.exe.is_none() {
            ps.exe = exe;
        }

        // Feed
        self.feed_total += 1;
        let metadata = raw.metadata;
        self.feed.push_back(FeedEv {
            t: raw.ts, pr: proc_name.clone(), op: raw.op.as_str(),
            category: metadata.map(|m| m.category), source: metadata.map(|m| m.source),
            p: path.clone(), b: bytes, bytes_unknown: raw.bytes.is_none(),
        });
        if self.feed.len() > 400 {
            self.feed.pop_front();
        }

        // Per-second history and throughput
        let sec = raw.ts / 1000;
        if sec > self.cur_sec {
            self.flush_second(sec);
        }
        let c = self.sec_rows.entry((path.clone(), proc_name.clone())).or_default();
        if let Some(metadata) = metadata {
            let agg = self.sec_activity.entry((path.clone(), proc_name, metadata.category, metadata.source)).or_default();
            agg.0 += bytes;
            agg.1 += 1;
            agg.2 += unknown;
        }
        let mut volume = crate::paths::volume_key(&path).map(|drive| {
            let drive: Arc<str> = Arc::from(drive);
            (self.sess_drives.entry(drive.clone()).or_default(), self.sec_tp.entry(drive).or_default())
        });
        match raw.op {
            Op::Read => {
                c.rb += bytes;
                c.ro += 1;
                c.ruo += unknown;
                if let Some((sd, tp)) = &mut volume { tp.0 += bytes; sd.0 += bytes; }
                self.sess.rb += bytes;
                self.sess.ro += 1;
            }
            Op::Write | Op::Create => {
                c.wb += bytes;
                c.wo += 1;
                c.wuo += unknown;
                if let Some((sd, tp)) = &mut volume { tp.1 += bytes; sd.1 += bytes; }
                self.sess.wb += bytes;
                self.sess.wo += 1;
            }
            Op::Delete => {
                c.dl += 1;
                self.sess.dl += 1;
            }
            Op::Rename => {
                c.rn += 1;
                self.sess.rn += 1;
            }
        }

        // Watch alerts on writes, creates, deletes and renames
        if raw.op != Op::Read && !self.watches.is_empty() {
            let lower = path.to_lowercase();
            for w in &mut self.watches {
                let hit = if w.prefix.starts_with('/') {
                    path.as_ref() == w.prefix || under(&path, &w.prefix)
                } else {
                    lower.starts_with(&w.prefix) && (lower.len() == w.prefix.len() || lower.as_bytes()[w.prefix.len()] == b'\\')
                };
                if hit {
                    w.hits.push_back((raw.ts, path.clone()));
                    while w.hits.front().map(|(t, _)| raw.ts.saturating_sub(*t) > w.window_ms).unwrap_or(false) {
                        w.hits.pop_front();
                    }
                    if w.hits.len() >= w.threshold && raw.ts.saturating_sub(w.last_alert) > 60_000 {
                        let distinct: HashSet<&str> = w.hits.iter().map(|(_, p)| &**p).collect();
                        if distinct.len() >= w.threshold {
                            w.last_alert = raw.ts;
                            self.pending_alerts.push(Alert { path: w.prefix.clone(), files: distinct.len(), window_s: (w.window_ms / 1000) as u32 });
                        }
                    }
                    if w.hits.len() > 100_000 {
                        w.hits.clear();
                    }
                }
            }
        }
    }

    /// Close out the current second: send it to history and record per-drive throughput.
    pub fn flush_second(&mut self, next_sec: u64) {
        if self.cur_sec != 0 && (!self.sec_rows.is_empty() || !self.sec_tp.is_empty() || !self.sec_activity.is_empty()) {
            let rows: Vec<_> = self.sec_rows.drain().map(|((p, n), c)| (p, n, c)).collect();
            let tp: Vec<_> = self.sec_tp.drain().map(|(d, (r, w))| (d, r, w)).collect();
            let activity: Vec<_> = self.sec_activity.drain().map(|((path, proc_name, category, source), (bytes, ops, unknown_ops))| history::EventActivityRow { path, proc_name, category, source, bytes, ops, unknown_ops }).collect();
            self.last_tp = tp.iter().map(|(d, r, w)| DriveTick { d: d.clone(), r: *r, w: *w }).collect();
            self.pending_ticks.push((self.cur_sec, self.last_tp.clone()));
            let batch = Arc::new(SecondBatch { sec: self.cur_sec, rows, tp, activity });
            self.recent_batches.push_back(batch.clone());
            while self.recent_batches.front().map(|b| self.cur_sec.saturating_sub(b.sec) > 300).unwrap_or(false) {
                self.recent_batches.pop_front();
            }
            let _ = self.hist_tx.try_send(history::Msg::Batch(batch));
        } else if self.cur_sec != 0 {
            self.last_tp.clear();
            self.pending_ticks.push((self.cur_sec, Vec::new()));
        }
        self.cur_sec = next_sec;
    }

    /// Snapshot of in-memory per-second batches overlapping `[from, to]`, including the live in-progress second.
    pub fn snapshot_live(&self, from: u64, to: u64) -> Vec<Arc<SecondBatch>> {
        let mut out: Vec<Arc<SecondBatch>> = self
            .recent_batches
            .iter()
            .filter(|b| b.sec >= from && b.sec <= to)
            .cloned()
            .collect();
        if self.cur_sec >= from && self.cur_sec <= to && (!self.sec_rows.is_empty() || !self.sec_tp.is_empty() || !self.sec_activity.is_empty()) {
            let rows = self.sec_rows.iter().map(|((p, n), c)| (p.clone(), n.clone(), *c)).collect();
            let tp = self.sec_tp.iter().map(|(d, (r, w))| (d.clone(), *r, *w)).collect();
            let activity = self.sec_activity.iter().map(|((path, proc_name, category, source), (bytes, ops, unknown_ops))| history::EventActivityRow { path: path.clone(), proc_name: proc_name.clone(), category: *category, source: *source, bytes: *bytes, ops: *ops, unknown_ops: *unknown_ops }).collect();
            out.push(Arc::new(SecondBatch { sec: self.cur_sec, rows, tp, activity }));
        }
        out
    }

    pub fn take_ticks(&mut self) -> Vec<(u64, Vec<DriveTick>)> {
        std::mem::take(&mut self.pending_ticks)
    }

    pub fn take_alerts(&mut self) -> Vec<Alert> {
        std::mem::take(&mut self.pending_alerts)
    }

    pub fn frame(&mut self, counters: &Counters, feed_since: &mut u64) -> Frame {
        let now = now_ms();
        // Keep the live view about one ETW flush behind wall clock so new events land "now".
        let t = now;
        let mode = self.area_mode();
        let focus = self.view.focus.clone();
        let caps = caps_for(self.view.depth);
        // 3D views (3 levels) fold single-folder chains into one tile.
        let collapse = self.view.depth >= 3;
        let root = match (self.view.scope, &self.win) {
            (Scope::Live, _) => self.tree.frame(&focus, self.view.depth, caps, t, mode, collapse),
            (s, Some(w)) if w.scope == s && w.gen == self.filter_gen => w.tree.frame_scoped(&self.tree, &focus, self.view.depth, caps, t, collapse),
            // Window not built yet: session totals from the live tree so the map is never blank.
            _ => self.tree.frame(&focus, self.view.depth, caps, t, AreaMode::Total, collapse),
        };

        let new = self.feed_total.saturating_sub(*feed_since) as usize;
        let take = new.min(self.feed.len()).min(150);
        let feed: Vec<FeedEv> = self.feed.iter().skip(self.feed.len() - take).cloned().collect();
        *feed_since = self.feed_total;

        let elapsed = self.last_rate_check.elapsed().as_secs_f64();
        if elapsed >= 1.0 {
            let ev = counters.events.load(Ordering::Relaxed);
            self.eps = (ev - self.last_events) as f64 / elapsed;
            self.last_events = ev;
            let dr = counters.dropped.load(Ordering::Relaxed);
            self.dropped_recent = dr - self.last_dropped;
            self.last_dropped = dr;
            self.last_rate_check = Instant::now();
        }
        let ev_total = counters.events.load(Ordering::Relaxed).max(1);
        let (r, w) = self.last_tp.iter().fold((0u64, 0u64), |a, d| (a.0 + d.r, a.1 + d.w));
        Frame {
            t,
            focus,
            root,
            feed,
            totals: Totals {
                session: {
                    let mut s = self.sess.clone();
                    let mut d: Vec<SessDrive> = self.sess_drives.iter().map(|(k, v)| SessDrive { d: k.to_string(), rb: v.0, wb: v.1 }).collect();
                    d.sort_by_key(|a| std::cmp::Reverse(a.rb + a.wb));
                    s.drives = d;
                    s
                },
                r_bps: r as f64,
                w_bps: w as f64,
                eps: self.eps,
                dropped: counters.dropped.load(Ordering::Relaxed),
                sampling: self.dropped_recent > 0,
                unresolved_pct: counters.unresolved.load(Ordering::Relaxed) as f64 * 100.0 / ev_total as f64,
                nodes: self.tree.len(),
            },
        }
    }

    pub fn reset_session(&mut self) {
        self.sess = Session { since: now_ms(), ..Default::default() };
        self.sess_drives.clear();
        self.win = None;
    }

    pub fn session_since(&self) -> u64 {
        self.sess.since
    }

    pub fn children(&self, path: &str) -> Vec<ChildInfo> {
        self.tree.children_of(path, now_ms(), 60)
    }

    /// Speed right now (bytes/s) under a path, from the live tree.
    pub fn live_rate_path(&self, p: &str) -> (f64, f64) {
        let now = now_ms();
        self.tree
            .find(p)
            .map(|i| {
                let s = &self.tree.nodes[i as usize].s;
                (s.hr.rate(now, self.tree.hl_heat), s.hw.rate(now, self.tree.hl_heat))
            })
            .unwrap_or((0.0, 0.0))
    }

    /// Session bytes read/written, ops, and live read/write rates for one path from the live tree.
    #[cfg(windows)]
    pub fn live_stats_path(&self, p: &str) -> (u64, u64, u64, f64, f64) {
        let now = now_ms();
        self.tree
            .find(p)
            .map(|i| {
                let s = &self.tree.nodes[i as usize].s;
                (s.rb, s.wb, s.ro + s.wo + s.dl + s.rn, s.hr.rate(now, self.tree.hl_heat), s.hw.rate(now, self.tree.hl_heat))
            })
            .unwrap_or((0, 0, 0, 0.0, 0.0))
    }

    pub fn live_rate_proc(&self, name: &str) -> (f64, f64) {
        let now = now_ms();
        let hl = self.tree.hl_heat;
        self.procs.get(name).map(|p| (p.hr.rate(now, hl), p.hw.rate(now, hl))).unwrap_or((0.0, 0.0))
    }


    pub fn tops(&self) -> Tops {
        let now = now_ms();
        let (files, folders) = self.tree.tops(now, 15);
        let hl = self.tree.hl_heat;
        let hm = self.tree.hl_mass;
        let mut procs: Vec<(f64, ProcTop)> = self
            .procs
            .iter()
            .map(|(n, p)| {
                let score = p.hr.get(now, hl) + p.hw.get(now, hl) + p.mb.get(now, hm) * 1e-3;
                (score, ProcTop { name: n.to_string(), exe: p.exe.clone(), hr: p.hr.rate(now, hl), hw: p.hw.rate(now, hl), rb: p.rb, wb: p.wb, ops: p.ops, uo: p.uo })
            })
            .filter(|(s, _)| *s >= 1.0)
            .collect();
        procs.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        Tops { files, folders, procs: procs.into_iter().take(15).map(|(_, p)| p).collect() }
    }

    pub fn maybe_compact(&mut self) {
        if self.last_compact.elapsed() < Duration::from_secs(20) {
            return;
        }
        self.last_compact = Instant::now();
        if self.tree.len() > 20_000 {
            self.tree = self.tree.compact(now_ms());
        }
        let now = now_ms();
        let hm = self.tree.hl_mass;
        self.procs.retain(|_, p| p.mb.get(now, hm) > 64.0);
    }

    pub fn last_rates(&self) -> (u64, u64) {
        self.last_tp.iter().fold((0, 0), |a, d| (a.0 + d.r, a.1 + d.w))
    }
}

/// Ingest loop: drains the ETW channel in batches.
pub fn spawn_ingest(state: Arc<Mutex<State>>, rx: Receiver<RawEv>, procs: ProcMap) {
    std::thread::Builder::new()
        .name("mapio-ingest".into())
        .spawn(move || {
            let mut local_names: HashMap<u32, (Arc<str>, Option<String>, Instant)> = HashMap::new();
            let mut batch: Vec<RawEv> = Vec::with_capacity(8192);
            loop {
                match rx.recv_timeout(Duration::from_millis(100)) {
                    Ok(ev) => batch.push(ev),
                    Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                    Err(_) => break,
                }
                while batch.len() < 20_000 {
                    match rx.try_recv() {
                        Ok(ev) => batch.push(ev),
                        Err(_) => break,
                    }
                }
                let pm = procs.lock().clone();
                let mut st = state.lock();
                for ev in batch.drain(..) {
                    st.ingest(ev, &pm, &mut local_names);
                }
                // Close seconds even when the disk is idle.
                let now_sec = now_ms() / 1000;
                if st.cur_sec != 0 && now_sec > st.cur_sec + 2 {
                    st.flush_second(now_sec - 2);
                }
                st.maybe_compact();
                drop(st);
                if local_names.len() > 5000 {
                    local_names.clear();
                }
            }
        })
        .ok();
}

// ---------- History playback ----------

#[derive(Serialize)]
pub struct HistoryFrame {
    pub t: u64,
    pub root: Option<FNode>,
    pub feed: Vec<FeedEv>,
    pub activity: history::EventActivityResult,
    pub tops: Tops,
    pub rows: usize,
    /// Rows the span holds in all. Every row is loaded (rows are streamed into the tree, no row limit), so this equals `rows`.
    pub total_rows: u64,
    /// Always false: a frame is never cut short. Kept for the UI's type.
    pub truncated: bool,
}

pub fn history_frame(db: &std::path::Path, t_ms: u64, focus: &str, settings: &Settings, view: &ViewFilters, depth: u32) -> Result<HistoryFrame, String> {
    let t_sec = t_ms / 1000;
    let lookback = (settings.mass_half_life_s * 2.0).clamp(60.0, 600.0) as u64;
    let mut tree = Tree::new(settings.heat_half_life_s, settings.mass_half_life_s);
    let mut filter = Filter::new(settings, view);
    let mut procs: HashMap<Arc<str>, PStat> = HashMap::new();
    let mut feed: Vec<FeedEv> = Vec::new();
    let mut on_row = |row: history::HistRow| {
        let r = &row;
        let ts = r.sec * 1000 + 500;
        let mut push = |op: Op, bytes: u64, ops: u64, unknown: u64| {
            if ops == 0 || !filter.allow(&r.path, &r.proc_name, op, bytes.checked_div(ops).unwrap_or(0)) {
                return;
            }
            let ev = Ev { ts, proc_name: r.proc_name.clone(), op, bytes, ops, unknown: unknown.min(ops), path: r.path.clone() };
            tree.apply(&ev);
            let ps = procs.entry(r.proc_name.clone()).or_default();
            let weight = bytes as f64 + ops as f64 * crate::model::OP_WEIGHT;
            if op == Op::Read {
                ps.hr.add(ts, weight, tree.hl_heat);
                ps.rb += bytes;
            } else {
                ps.hw.add(ts, weight, tree.hl_heat);
                ps.wb += bytes;
            }
            ps.mb.add(ts, weight, tree.hl_mass);
            ps.ops += ops;
            ps.uo += unknown.min(ops);
            if r.sec + 2 >= t_sec {
                feed.push(FeedEv { t: ts, pr: r.proc_name.clone(), op: op.as_str(), category: None, source: None, p: r.path.clone(), b: bytes, bytes_unknown: false });
            }
        };
        push(Op::Read, r.n.rb, r.n.ro, r.n.ruo);
        push(Op::Write, r.n.wb, r.n.wo, r.n.wuo);
        push(Op::Delete, 0, r.n.dl, 0);
        push(Op::Rename, 0, r.n.rn, 0);
    };
    let total_rows = history::rows_for_frame(db, t_sec.saturating_sub(lookback), t_sec, &mut on_row).map_err(|e| e.to_string())?;
    let mode = area_mode_of(&settings.area_mode);
    let root = tree.frame(focus, depth, caps_for(depth), t_ms, mode, depth >= 3);
    let (files, folders) = tree.tops(t_ms, 15);
    let hl = tree.hl_heat;
    let mut ptops: Vec<ProcTop> = procs
        .into_iter()
        .map(|(n, p)| ProcTop { name: n.to_string(), exe: None, hr: p.hr.rate(t_ms, hl), hw: p.hw.rate(t_ms, hl), rb: p.rb, wb: p.wb, ops: p.ops, uo: p.uo })
        .collect();
    ptops.sort_by(|a, b| (b.hr + b.hw).partial_cmp(&(a.hr + a.hw)).unwrap_or(std::cmp::Ordering::Equal).then(b.rb.max(b.wb).cmp(&a.rb.max(a.wb))));
    ptops.truncate(15);
    feed.sort_by_key(|a| std::cmp::Reverse(a.b));
    feed.truncate(150);
    let activity = history::event_activity(db, t_sec.saturating_sub(2), t_sec, cfg!(target_os = "linux"));
    Ok(HistoryFrame { t: t_ms, root, feed, activity, tops: Tops { files, folders, procs: ptops }, rows: total_rows as usize, total_rows, truncated: false })
}


// ---------- Window trees, refill and rankings ----------

/// Build a tree of totals from summed history rows, keeping only what the filters allow.
/// This session's history up to `until_s` (seconds), summed in SQL and folded into a fresh tree under the current filters.
/// Used after a filter or noise change, so the view is rebuilt from the database and not from the tree that was dropped.
pub fn refill_tree(db: &std::path::Path, since_ms: u64, until_s: u64, settings: &Settings, view: &ViewFilters) -> Option<Tree> {
    let rows = history::agg(db, since_ms / 1000, until_s.saturating_sub(1), u64::MAX / 4).ok()?;
    Some(tree_from_agg(&rows, settings, view, now_ms().saturating_sub(600_000)))
}

pub fn tree_from_agg(rows: &[history::AggRow], settings: &Settings, view: &ViewFilters, ts: u64) -> Tree {
    let mut tree = Tree::new(settings.heat_half_life_s, settings.mass_half_life_s);
    let mut filter = Filter::new(settings, view);
    for r in rows {
        let mut push = |op: Op, bytes: u64, ops: u64, unknown: u64| {
            if ops == 0 || !filter.allow(&r.path, &r.proc_name, op, bytes / ops.max(1)) {
                return;
            }
            tree.apply(&Ev { ts, proc_name: r.proc_name.clone(), op, bytes, ops, unknown: unknown.min(ops), path: r.path.clone() });
        };
        push(Op::Read, r.n.rb, r.n.ro, r.n.ruo);
        push(Op::Write, r.n.wb, r.n.wo, r.n.wuo);
        push(Op::Delete, 0, r.n.dl, 0);
        push(Op::Rename, 0, r.n.rn, 0);
    }
    tree
}

/// Background thread: keeps the window tree for the chosen scope fresh, and refills the
/// live tree from history after a filter change.
pub fn spawn_window_builder(state: Arc<Mutex<State>>, db: std::path::PathBuf) {
    std::thread::Builder::new()
        .name("mapio-window".into())
        .spawn(move || {
            // History refused (its folder is a link): stop the 400 ms retries and look again only once a minute.
            let mut quiet_until: Option<Instant> = None;
            loop {
                std::thread::sleep(Duration::from_millis(400));
                if quiet_until.is_some_and(|t| Instant::now() < t) {
                    continue;
                }
                // Nothing to build: the live map needs no history, and nobody sees another one now.
                {
                    let st = state.lock();
                    if st.refill_from.is_none() && (st.view.scope == Scope::Live || crate::background::active()) {
                        continue;
                    }
                }
                if history::read_refused(&db) {
                    quiet_until = Some(Instant::now() + Duration::from_secs(60));
                    // Nothing can be refilled from a refused history.
                    state.lock().refill_from = None;
                    continue;
                }
                quiet_until = None;
                let (scope, gen, since, settings, view, stale, refill) = {
                    let st = state.lock();
                    let stale = match &st.win {
                        Some(w) => w.scope != st.view.scope || w.gen != st.filter_gen || w.built.elapsed() >= st.view.scope.refresh(),
                        None => true,
                    };
                    (st.view.scope, st.filter_gen, st.sess.since, st.settings.clone(), st.view_filters.clone(), stale, st.refill_from)
                };
                if let Some(until) = refill {
                    // Replay this session's history (before the filter change) into the fresh live tree.
                    if let Some(hist) = refill_tree(&db, since, until, &settings, &view) {
                        let mut st = state.lock();
                        if st.filter_gen == gen {
                            st.tree.absorb_counts(&hist);
                            st.refill_from = None;
                        }
                    }
                }
                if scope == Scope::Live || !stale {
                    continue;
                }
                let now_s = now_ms() / 1000;
                let (from, to) = scope.window(now_s, since);
                let Ok(rows) = history::agg(&db, from, to, u64::MAX / 4) else { continue };
                let tree = tree_from_agg(&rows, &settings, &view, now_ms());
                let mut st = state.lock();
                if st.filter_gen == gen && st.view.scope == scope {
                    st.win = Some(Arc::new(WinTree { scope, gen, tree, built: Instant::now() }));
                }
            }
        })
        .ok();
}

#[derive(Serialize, Clone)]
pub struct RankRow {
    pub k: String,
    pub rank: u32,
    pub prev: Option<u32>,
    pub rb: u64,
    pub wb: u64,
    pub ops: u64,
    /// Operations whose byte count is unknown (fanotify): rb/wb exclude them. Omitted when zero.
    #[serde(skip_serializing_if = "is_zero_u64")]
    pub uo: u64,
    pub hr: f64,
    pub hw: f64,
    pub trend: Vec<f64>,
}

#[derive(Serialize)]
pub struct Rankings {
    pub kind: String,
    pub from: u64,
    pub to: u64,
    pub step: u64,
    pub has_prev: bool,
    pub rows: Vec<RankRow>,
}

#[derive(Serialize)]
pub struct AllRankings {
    pub folders: Rankings,
    pub files: Rankings,
    pub procs: Rankings,
    pub drives: Rankings,
}

pub const RANK_BUCKETS: u64 = 24;

fn parent_folder(path: &str) -> Option<&str> {
    if path.starts_with('/') {
        path.rfind('/').map(|i| if i == 0 { "/" } else { &path[..i] })
    } else {
        path.rfind('\\').map(|i| &path[..i])
    }
}

/// Key a row is ranked under: the folder holding the file, the file, the program, or the drive.
pub fn rank_key(kind: &str, path: &str, proc_name: &str) -> Option<String> {
    match kind {
        "folders" => parent_folder(path).map(str::to_string),
        "files" => Some(path.to_string()),
        "procs" => Some(proc_name.to_string()),
        "drives" => crate::paths::volume_key(path),
        _ => None,
    }
}

fn under(path: &str, focus: &str) -> bool {
    if focus.is_empty() { return true; }
    if focus.starts_with('/') {
        let trimmed = focus.trim_end_matches('/');
        let focus = if trimmed.is_empty() { "/" } else { trimmed };
        return if focus == "/" { path.starts_with('/') && path.len() > 1 }
            else { path.strip_prefix(focus).is_some_and(|rest| rest.starts_with('/')) };
    }
    path.as_bytes().get(focus.len()) == Some(&b'\\')
        && path.get(..focus.len()).is_some_and(|head| head.eq_ignore_ascii_case(focus))
}

type RankMap = HashMap<String, (u64, u64, u64, Vec<f64>, u64)>;

/// Compute totals for all 4 ranking kinds in a single pass over `rows`.
fn rank_totals_all<'a>(rows: impl Iterator<Item = &'a history::AggRow>, focus: &str, settings: &Settings, view: &ViewFilters, step: u64, with_trend: bool) -> [RankMap; 4] {
    let mut filter = Filter::new(settings, view);
    let mut maps: [RankMap; 4] = Default::default();
    let buckets = if with_trend { RANK_BUCKETS as usize } else { 0 };
    for r in rows {
        if !under(&r.path, focus) {
            continue;
        }
        let ok_r = r.n.ro > 0 && filter.allow(&r.path, &r.proc_name, Op::Read, r.n.rb / r.n.ro.max(1));
        let ok_w = r.n.wo > 0 && filter.allow(&r.path, &r.proc_name, Op::Write, r.n.wb / r.n.wo.max(1));
        let ok_o = (r.n.dl + r.n.rn) > 0 && filter.allow(&r.path, &r.proc_name, Op::Delete, 0);
        if !(ok_r || ok_w || ok_o) {
            continue;
        }
        let rb = if ok_r { r.n.rb } else { 0 };
        let wb = if ok_w { r.n.wb } else { 0 };
        let ops = (if ok_r { r.n.ro } else { 0 }) + (if ok_w { r.n.wo } else { 0 }) + (if ok_o { r.n.dl + r.n.rn } else { 0 });
        let b = (r.b as usize).min(RANK_BUCKETS as usize - 1);
        let uo = (if ok_r { r.n.ruo } else { 0 }) + (if ok_w { r.n.wuo } else { 0 });
        let rate = (rb + wb) as f64 / step as f64;
        let drive = crate::paths::volume_key(&r.path);
        let keys: [Option<&str>; 4] = [
            parent_folder(&r.path),
            Some(r.path.as_ref()),
            Some(r.proc_name.as_ref()),
            drive.as_deref(),
        ];
        for (idx, key_opt) in keys.into_iter().enumerate() {
            let Some(k) = key_opt else { continue };
            let e = maps[idx].entry(k.to_string()).or_insert_with(|| (0, 0, 0, vec![0.0; buckets], 0));
            e.0 += rb;
            e.1 += wb;
            e.2 += ops;
            e.4 += uo;
            if with_trend {
                e.3[b] += rate;
            }
        }
    }
    maps
}

/// Totals per key for one window: (rb, wb, ops, trend buckets).
pub fn rank_totals(rows: &[history::AggRow], kind: &str, focus: &str, settings: &Settings, view: &ViewFilters, step: u64) -> HashMap<String, (u64, u64, u64, Vec<f64>, u64)> {
    let mut filter = Filter::new(settings, view);
    let mut m: HashMap<String, (u64, u64, u64, Vec<f64>, u64)> = HashMap::new();
    for r in rows {
        if !under(&r.path, focus) {
            continue;
        }
        let ok_r = r.n.ro > 0 && filter.allow(&r.path, &r.proc_name, Op::Read, r.n.rb / r.n.ro.max(1));
        let ok_w = r.n.wo > 0 && filter.allow(&r.path, &r.proc_name, Op::Write, r.n.wb / r.n.wo.max(1));
        let ok_o = (r.n.dl + r.n.rn) > 0 && filter.allow(&r.path, &r.proc_name, Op::Delete, 0);
        if !(ok_r || ok_w || ok_o) {
            continue;
        }
        let Some(k) = rank_key(kind, &r.path, &r.proc_name) else { continue };
        let rb = if ok_r { r.n.rb } else { 0 };
        let wb = if ok_w { r.n.wb } else { 0 };
        let ops = (if ok_r { r.n.ro } else { 0 }) + (if ok_w { r.n.wo } else { 0 }) + (if ok_o { r.n.dl + r.n.rn } else { 0 });
        let e = m.entry(k).or_insert_with(|| (0, 0, 0, vec![0.0; RANK_BUCKETS as usize], 0));
        let uo = (if ok_r { r.n.ruo } else { 0 }) + (if ok_w { r.n.wuo } else { 0 });
        e.0 += rb;
        e.1 += wb;
        e.2 += ops;
        e.4 += uo;
        let b = (r.b as usize).min(RANK_BUCKETS as usize - 1);
        e.3[b] += (rb + wb) as f64 / step as f64;
    }
    m
}

fn order(m: &HashMap<String, (u64, u64, u64, Vec<f64>, u64)>) -> Vec<String> {
    let mut v: Vec<(&String, u64)> = m.iter().map(|(k, x)| (k, x.0 + x.1 + x.2 * 512)).collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    v.into_iter().map(|(k, _)| k.clone()).collect()
}

fn agg_from_batches(live: &[Arc<SecondBatch>], from: u64, to: u64, step: u64) -> Vec<history::AggRow> {
    let step = step.max(1);
    let mut out = Vec::new();
    for batch in live {
        if batch.sec < from || batch.sec > to {
            continue;
        }
        let b = (batch.sec - from) / step;
        for (path, proc_name, n) in &batch.rows {
            out.push(history::AggRow { path: path.clone(), proc_name: proc_name.clone(), b, n: *n });
        }
    }
    out
}

/// Rankings for a window, with each key's rank in the previous window of the same length.
/// Uses the in-memory live batches for recent activity and merges logged DB history when available.
#[allow(clippy::too_many_arguments)] // each argument is a separate input; a parameter struct would be a design change
pub fn rankings(
    db: &std::path::Path,
    scope: Scope,
    since_ms: u64,
    kind: &str,
    focus: &str,
    n: usize,
    settings: &Settings,
    view: &ViewFilters,
    live: &[Arc<SecondBatch>],
) -> Result<Rankings, String> {
    let now_s = now_ms() / 1000;
    let (from, to) = scope.window(now_s, since_ms);
    let span = (to - from).max(1);
    let live_from = live.first().map(|b| b.sec).unwrap_or(to + 1);
    let tree_mode = kind == "files" && n > 100;
    if tree_mode && view.procs.is_empty() && view.ops.read && view.ops.write {
        let mut by_path: HashMap<String, (u64, u64, u64, u64)> = HashMap::new();
        if from < live_from {
            if let Ok(raw) = history::top_files(db, from, to.min(live_from.saturating_sub(1)), (n * 2).max(8000)) {
                for r in raw {
                    if under(&r.path, focus) {
                        let e = by_path.entry(r.path).or_default();
                        e.0 += r.rb;
                        e.1 += r.wb;
                        e.2 += r.ops;
                        e.3 += r.uo;
                    }
                }
            }
        }
        for batch in live {
            if batch.sec < from || batch.sec > to {
                continue;
            }
            for (p, _, c) in &batch.rows {
                if under(p, focus) {
                    let e = by_path.entry(p.to_string()).or_default();
                    e.0 += c.rb;
                    e.1 += c.wb;
                    e.2 += c.ro + c.wo + c.dl + c.rn;
                    e.3 += c.ruo + c.wuo;
                }
            }
        }
        let mut raw: Vec<(String, u64, u64, u64, u64)> = by_path.into_iter().map(|(p, (rb, wb, ops, uo))| (p, rb, wb, ops, uo)).collect();
        raw.sort_by_key(|a| std::cmp::Reverse(a.1 + a.2));
        let mut filter = Filter::new(settings, view);
        let empty_proc: Arc<str> = Arc::from("");
        let mut rows = Vec::with_capacity(n.min(raw.len()));
        for (path, rb, wb, ops, uo) in raw {
            let p_arc: Arc<str> = Arc::from(path.as_str());
            let avg = (rb + wb) / ops.max(1);
            if !(filter.allow(&p_arc, &empty_proc, Op::Read, avg) || filter.allow(&p_arc, &empty_proc, Op::Write, avg)) {
                continue;
            }
            let rank = rows.len() as u32 + 1;
            rows.push(RankRow { k: path, rank, prev: None, rb, wb, ops, uo, hr: 0.0, hw: 0.0, trend: Vec::new() });
            if rows.len() >= n {
                break;
            }
        }
        return Ok(Rankings { kind: kind.to_string(), from, to, step: span, has_prev: false, rows });
    }
    let step = if tree_mode { u64::MAX / 4 } else { (span / RANK_BUCKETS).max(1) };
    let db_rows = if from < live_from {
        history::agg_cached(db, from, to.min(live_from.saturating_sub(1)), step, focus).ok()
    } else {
        None
    };
    let live_rows = agg_from_batches(live, from, to, step);
    let cur = match (db_rows, live_rows.is_empty()) {
        (Some(d), true) => rank_totals(&d, kind, focus, settings, view, step),
        (None, _) => rank_totals(&live_rows, kind, focus, settings, view, step),
        (Some(d), false) => {
            let mut combined = Vec::with_capacity(d.len() + live_rows.len());
            combined.extend(d.iter().cloned());
            combined.extend(live_rows);
            rank_totals(&combined, kind, focus, settings, view, step)
        }
    };
    // Previous window: same length just before; Session compares with a minute ago; 24 h and file tree skip it.
    let prev_win = if tree_mode {
        None
    } else {
        match scope {
            Scope::Day1 => None,
            Scope::Session => (to > from + 60 && span <= 1800).then(|| (from, to - 60)),
            _ => Some((from.saturating_sub(span), from.saturating_sub(1))),
        }
    };
    let prev_rank: Option<HashMap<String, u32>> = match prev_win {
        Some((a, b)) if b > a => {
            let pdb = if a < live_from {
                history::agg_cached(db, a, b.min(live_from.saturating_sub(1)), u64::MAX / 4, focus).ok()
            } else {
                None
            };
            let plive = agg_from_batches(live, a, b, u64::MAX / 4);
            let pm = match (pdb, plive.is_empty()) {
                (Some(d), true) => rank_totals(&d, kind, focus, settings, view, (b - a).max(1)),
                (None, _) => rank_totals(&plive, kind, focus, settings, view, (b - a).max(1)),
                (Some(d), false) => {
                    let mut combined = Vec::with_capacity(d.len() + plive.len());
                    combined.extend(d.iter().cloned());
                    combined.extend(plive);
                    rank_totals(&combined, kind, focus, settings, view, (b - a).max(1))
                }
            };
            Some(order(&pm).into_iter().enumerate().map(|(i, k)| (k, i as u32 + 1)).collect())
        }
        _ => None,
    };
    let keys = order(&cur);
    let rows: Vec<RankRow> = keys
        .into_iter()
        .take(n)
        .enumerate()
        .map(|(i, k)| {
            let (rb, wb, ops, trend, uo) = cur.get(&k).cloned().unwrap_or_default();
            let prev = prev_rank.as_ref().and_then(|p| p.get(&k).copied());
            RankRow { k, rank: i as u32 + 1, prev, rb, wb, ops, uo, hr: 0.0, hw: 0.0, trend }
        })
        .collect();
    Ok(Rankings { kind: kind.to_string(), from, to, step, has_prev: prev_rank.is_some(), rows })
}

fn build_rankings(kind: &str, from: u64, to: u64, step: u64, n: usize, cur: &RankMap, prev_map: Option<&RankMap>) -> Rankings {
    let prev_rank: Option<HashMap<String, u32>> = prev_map.map(|pm| order(pm).into_iter().enumerate().map(|(i, k)| (k, i as u32 + 1)).collect());
    let keys = order(cur);
    let rows: Vec<RankRow> = keys
        .into_iter()
        .take(n)
        .enumerate()
        .map(|(i, k)| {
            let (rb, wb, ops, trend, uo) = cur.get(&k).cloned().unwrap_or_default();
            let prev = prev_rank.as_ref().and_then(|p| p.get(&k).copied());
            RankRow { k, rank: i as u32 + 1, prev, rb, wb, ops, uo, hr: 0.0, hw: 0.0, trend }
        })
        .collect();
    Rankings { kind: kind.to_string(), from, to, step, has_prev: prev_rank.is_some(), rows }
}

/// Computes all 4 ranking kinds (folders, files, procs, drives) in a single SQLite + live scan.
#[allow(clippy::too_many_arguments)] // each argument is a separate input; a parameter struct would be a design change
pub fn rankings_all(
    db: &std::path::Path,
    scope: Scope,
    since_ms: u64,
    focus: &str,
    n: usize,
    settings: &Settings,
    view: &ViewFilters,
    live: &[Arc<SecondBatch>],
) -> Result<AllRankings, String> {
    let now_s = now_ms() / 1000;
    let (from, to) = scope.window(now_s, since_ms);
    let span = (to - from).max(1);
    let live_from = live.first().map(|b| b.sec).unwrap_or(to + 1);
    let step = (span / RANK_BUCKETS).max(1);
    let db_rows = if from < live_from {
        history::agg_cached(db, from, to.min(live_from.saturating_sub(1)), step, focus).ok()
    } else {
        None
    };
    let live_rows = agg_from_batches(live, from, to, step);
    let empty_slice: &[history::AggRow] = &[];
    let db_iter = db_rows.as_deref().map(|v| v.as_slice()).unwrap_or(empty_slice).iter();
    let cur_maps = rank_totals_all(db_iter.chain(live_rows.iter()), focus, settings, view, step, true);

    let prev_win = match scope {
        Scope::Day1 => None,
        Scope::Session => (to > from + 60 && span <= 1800).then(|| (from, to - 60)),
        _ => Some((from.saturating_sub(span), from.saturating_sub(1))),
    };
    let prev_maps = match prev_win {
        Some((a, b)) if b > a => {
            let pdb = if a < live_from {
                history::agg_cached(db, a, b.min(live_from.saturating_sub(1)), u64::MAX / 4, focus).ok()
            } else {
                None
            };
            let plive = agg_from_batches(live, a, b, u64::MAX / 4);
            let pdb_iter = pdb.as_deref().map(|v| v.as_slice()).unwrap_or(empty_slice).iter();
            Some(rank_totals_all(pdb_iter.chain(plive.iter()), focus, settings, view, (b - a).max(1), false))
        }
        _ => None,
    };

    Ok(AllRankings {
        folders: build_rankings("folders", from, to, step, n, &cur_maps[0], prev_maps.as_ref().map(|m| &m[0])),
        files: build_rankings("files", from, to, step, n, &cur_maps[1], prev_maps.as_ref().map(|m| &m[1])),
        procs: build_rankings("procs", from, to, step, n, &cur_maps[2], prev_maps.as_ref().map(|m| &m[2])),
        drives: build_rankings("drives", from, to, step, n, &cur_maps[3], prev_maps.as_ref().map(|m| &m[3])),
    })
}

#[cfg(test)]
mod refill_tests {
    use super::*;

    #[test]
    fn a_filter_change_refills_the_tree_from_the_summed_sql_rows() {
        let dir = crate::bench::test_root().join(format!("mapio-refill-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("h.db");
        let mut c = history::open(&db).unwrap();
        let (mut pa, mut pr, mut m) = (HashMap::new(), HashMap::new(), history::MinAcc::default());
        let base = 1_000_020u64; // a minute start
        for i in 0..120u64 {
            let b = SecondBatch {
                sec: base + i,
                rows: vec![(Arc::from("C:\\a\\x.bin"), Arc::from("p.exe"), Cnt { rb: 10, wb: 1, ro: 1, wo: 1, ..Default::default() })],
                tp: vec![],
                activity: vec![],
            };
            history::write_batch(&mut c, &b, &mut pa, &mut pr, &mut m).unwrap();
        }
        drop(c);
        // The refill covers this session's history up to the moment of the change: the SQL sums, not a stale in-memory set.
        let tree = refill_tree(&db, base * 1000, base + 120, &Settings::default(), &ViewFilters::default()).expect("refill");
        let s = &tree.nodes[tree.find("C:\\a\\x.bin").expect("the file is in the refilled tree") as usize].s;
        assert_eq!((s.rb, s.wb), (1200, 120), "every second from SQL, counted once");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod rank_tests {
    #[test]
    fn fanotify_unknown_bytes_count_operations_and_are_never_reported_as_zero_bytes() {
        use crate::capture_types::{EventCategory, EventMetadata, EventSource};
        let (tx, _) = history::spawn_writer(std::path::PathBuf::new(), 1, 1, Some("fixture".into()));
        let mut state = State::new(Settings::default(), tx);
        let fan = Some(EventMetadata { category: EventCategory::ScalarRead, source: EventSource::Fanotify });
        state.ingest(RawEv { ts: 100_000, pid: 0, op: Op::Read, bytes: None, path: Some(Arc::from("/home/file")), metadata: fan }, &HashMap::new(), &mut HashMap::new());
        let known = Some(EventMetadata { category: EventCategory::ScalarRead, source: EventSource::LibbpfCore });
        state.ingest(RawEv { ts: 100_200, pid: 0, op: Op::Read, bytes: Some(4096), path: Some(Arc::from("/home/known")), metadata: known }, &HashMap::new(), &mut HashMap::new());
        let feed = state.feed.front().expect("the unknown event reaches the live feed");
        assert!(feed.bytes_unknown, "the feed row knows its bytes are unknown");
        assert_eq!(serde_json::to_value(feed).unwrap()["bu"], true);
        assert_eq!(state.sess.ro, 2, "both reads are counted as operations");
        assert_eq!(state.sess.rb, 4096, "byte totals come from known events only");
        assert_eq!(state.sess.uo, 1, "one operation had unknown bytes");
        let procs: Vec<ProcTop> = state.procs.iter().map(|(n, p)| ProcTop { name: n.to_string(), exe: None, hr: 0.0, hw: 0.0, rb: p.rb, wb: p.wb, ops: p.ops, uo: p.uo }).collect();
        assert_eq!(procs.iter().map(|p| (p.ops, p.uo, p.rb + p.wb)).fold((0, 0, 0), |a, b| (a.0 + b.0, a.1 + b.1, a.2 + b.2)), (2, 1, 4096), "the process list counts the unknown op and adds no bytes for it");
        state.flush_second(101);
        let batch = state.recent_batches.back().expect("the second was persisted");
        let row = batch.activity.iter().find(|a| &*a.path == "/home/file").expect("the fanotify activity row");
        assert_eq!((row.bytes, row.ops, row.unknown_ops), (0, 1, 1));
    }

    use super::*;
    use crate::history::{AggRow, Cnt};

    #[test]
    fn rankings_show_unknown_ops_as_a_count_and_never_as_zero_bytes_in_a_real_row() {
        let s = Settings::default();
        let v = ViewFilters::default();
        let unknown_only = AggRow { path: Arc::from("/home/only.bin"), proc_name: Arc::from("p"), b: 0, n: Cnt { ro: 2, ruo: 2, ..Default::default() } };
        let known = AggRow { path: Arc::from("/home/known.bin"), proc_name: Arc::from("p"), b: 0, n: Cnt { rb: 4096, ro: 1, ..Default::default() } };
        let m = rank_totals(&[unknown_only, known], "files", "", &s, &v, 1);
        let (rb, wb, ops, _, uo) = m.get("/home/only.bin").cloned().expect("the unknown-only file is ranked");
        assert_eq!((rb, wb, ops, uo), (0, 0, 2, 2), "two operations, no bytes, two unknown");
        let row = RankRow { k: "/home/only.bin".into(), rank: 1, prev: None, rb, wb, ops, uo, hr: 0.0, hw: 0.0, trend: vec![] };
        assert_eq!(serde_json::to_value(&row).unwrap()["uo"], 2, "the row carries the count");
        let known_row = m.get("/home/known.bin").cloned().expect("the known file is ranked");
        assert_eq!((known_row.0, known_row.4), (4096, 0), "known bytes are unchanged and carry no unknown count");
    }

    fn row(p: &str, pr: &str, rb: u64, b: u64) -> AggRow {
        AggRow { path: Arc::from(p), proc_name: Arc::from(pr), b, n: Cnt { rb, ro: 1, ..Default::default() } }
    }

    #[test]
    fn scope_respects_linux_case_boundaries_and_root() {
        assert!(under("/home/User/file", "/home/User"));
        assert!(under("/home/User/file", "/home/User/"));
        assert!(under("/home/User/file", "/"));
        assert!(!under("/home/user/file", "/home/User"));
        assert!(!under("/home2/file", "/home"));
        assert!(under("C:\\Users\\file", "c:\\users"));
    }

    #[test]
    fn linux_folder_rankings_keep_absolute_paths_and_root() {
        let rows = vec![row("/home/User/file", "p", 100, 0), row("/file", "p", 20, 0)];
        let s = Settings::default();
        let v = ViewFilters::default();
        let m = rank_totals(&rows, "folders", "", &s, &v, 1);
        assert_eq!(m["/home/User"].0, 100);
        assert_eq!(m["/"].0, 20);
        assert_eq!(rank_key("folders", "/home/User/file", "p").as_deref(), Some("/home/User"));
        assert_eq!(rank_key("folders", "/file", "p").as_deref(), Some("/"));
    }

    #[cfg(windows)]
    #[test]
    fn linux_drive_ranking_without_mount_inventory_is_unavailable() {
        assert_eq!(rank_key("drives", "/mnt/test/file", "p"), None);
    }

    #[test]
    fn linux_watch_alerts_match_case_and_path_boundaries() {
        let s = Settings { watch: vec![crate::settings::WatchRule { path: "/home/User/Docs/".into(), threshold: 1, window_s: 10 }], ..Default::default() };
        let (tx, _) = history::spawn_writer(std::path::PathBuf::new(), 1, 1, Some("fixture".into()));
        let mut state = State::new(s, tx);
        let mut names = HashMap::new();
        for (ts, path) in [(100_000, "/home/user/Docs/a"), (101_000, "/home/User/Docs2/a"), (102_000, "/home/User/Docs/a")] {
            state.ingest(RawEv { ts, pid: 0, op: Op::Write, bytes: Some(1), path: Some(Arc::from(path)), metadata: None }, &HashMap::new(), &mut names);
        }
        assert_eq!(state.pending_alerts.len(), 1);
        assert_eq!(state.pending_alerts[0].path, "/home/User/Docs");
        #[cfg(windows)]
        assert!(state.sess_drives.is_empty(), "an unknown mount must not become a drive name");
    }

    #[cfg(unix)]
    #[test]
    fn linux_pid_four_uses_collector_process_identity() {
        let (tx, _) = history::spawn_writer(std::path::PathBuf::new(), 1, 1, Some("fixture".into()));
        let mut state = State::new(Settings::default(), tx);
        let proc_map = HashMap::from([(4, ProcInfo { name: Arc::from("fixture"), exe: None })]);
        state.ingest(RawEv { ts: 100_000, pid: 4, op: Op::Read, bytes: Some(1), path: Some(Arc::from("/home/file")), metadata: None }, &proc_map, &mut HashMap::new());
        assert!(state.procs.contains_key("fixture"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn live_feed_preserves_linux_event_category_and_producer() {
        use crate::capture_types::{EventCategory, EventMetadata, EventSource};
        let (tx, _) = history::spawn_writer(std::path::PathBuf::new(), 1, 1, Some("fixture".into()));
        let mut state = State::new(Settings::default(), tx);
        state.ingest(RawEv {
            ts: 100_000, pid: 0, op: Op::Read, bytes: Some(4096),
            path: Some(Arc::from("/home/file")),
            metadata: Some(EventMetadata { category: EventCategory::VectoredRead, source: EventSource::LibbpfCore }),
        }, &HashMap::new(), &mut HashMap::new());
        let feed = state.feed.back().expect("event reaches the live feed");
        assert_eq!((feed.op, feed.category, feed.source), ("read", Some(EventCategory::VectoredRead), Some(EventSource::LibbpfCore)));
        let json = serde_json::to_value(feed).unwrap();
        assert_eq!(json["category"], "vectored_read");
        assert_eq!(json["source"], "libbpf_core");
        state.flush_second(101);
        let persisted = &state.recent_batches.back().unwrap().activity[0];
        assert_eq!((persisted.category, persisted.source, persisted.bytes, persisted.ops), (EventCategory::VectoredRead, EventSource::LibbpfCore, 4096, 1));
    }

    #[cfg(unix)]
    #[test]
    fn linux_current_process_image_is_resolved() {
        let image = winapi::process_image(std::process::id()).expect("the current process image is readable");
        assert!(image.starts_with('/'));
        assert!(!winapi::file_name(&image).is_empty());
    }

    #[test]
    fn folders_rank_by_direct_files() {
        let rows = vec![row("C:\\a\\x.bin", "p.exe", 100, 0), row("C:\\a\\y.bin", "p.exe", 50, 1), row("C:\\b\\z.bin", "q.exe", 120, 2)];
        let s = Settings::default();
        let v = ViewFilters::default();
        let m = rank_totals(&rows, "folders", "", &s, &v, 1);
        let o = order(&m);
        assert_eq!(o[0], "C:\\a");
        assert_eq!(m["C:\\a"].0, 150);
        assert_eq!(o[1], "C:\\b");
        let d = rank_totals(&rows, "drives", "", &s, &v, 1);
        assert_eq!(d["C:"].0, 270);
        let f = rank_totals(&rows, "files", "C:\\b", &s, &v, 1);
        assert_eq!(f.len(), 1);
    }

    #[test]
    fn scoped_frame_sizes_from_window_heat_from_live() {
        let s = Settings::default();
        let v = ViewFilters::default();
        let rows = vec![row("C:\\a\\x.bin", "p.exe", 1000, 0), row("C:\\b\\z.bin", "q.exe", 3000, 0)];
        let win = tree_from_agg(&rows, &s, &v, now_ms());
        let mut live = Tree::new(5.0, 600.0);
        live.apply(&Ev { ts: now_ms(), proc_name: Arc::from("r.exe"), op: Op::Write, bytes: 5_000_000, ops: 1, unknown: 0, path: Arc::from("D:\\new\\f.bin") });
        let f = win.frame_scoped(&live, "", 2, &[64, 18], now_ms(), false).unwrap();
        assert_eq!(f.rb + f.wb, 4000);
        let names: Vec<&str> = f.c.iter().map(|c| c.p.as_str()).collect();
        assert!(names.contains(&"C:"));
        assert!(names.contains(&"D:"), "busy live-only drive shows: {names:?}");
        let d = f.c.iter().find(|c| c.p == "D:").unwrap();
        assert!(d.hw > 0.0);
    }

    #[test]
    fn single_folder_chains_collapse() {
        let s = Settings::default();
        let v = ViewFilters::default();
        let rows = vec![row("E:\\Work\\Dev\\a\\x.bin", "p.exe", 1000, 0), row("E:\\Work\\Dev\\b\\y.bin", "p.exe", 500, 0), row("C:\\w\\z.bin", "q.exe", 10, 0), row("C:\\u\\z.bin", "q.exe", 10, 0)];
        let win = tree_from_agg(&rows, &s, &v, now_ms());
        let live = Tree::new(5.0, 600.0);
        let f = win.frame_scoped(&live, "", 3, &[36, 12, 6], now_ms(), true).unwrap();
        let e = f.c.iter().find(|c| c.p.starts_with("E:")).unwrap();
        assert_eq!(e.p, "E:\\Work\\Dev");
        assert_eq!(e.n, "E: \u{203a} Work \u{203a} Dev");
        assert_eq!(e.c.len(), 2);
        let c = f.c.iter().find(|c| c.p == "C:").unwrap();
        assert_eq!(c.c.len(), 2);
    }

    #[test]
    fn rankings_work_with_live_batches_only() {
        let missing = std::env::temp_dir().join("mapio-nonexistent-dir").join("missing.db");
        let s = Settings::default();
        let v = ViewFilters::default();
        let now_s = now_ms() / 1000;
        let live = vec![Arc::new(SecondBatch {
            sec: now_s,
            rows: vec![(Arc::from("C:\\a\\x.bin"), Arc::from("p.exe"), Cnt { rb: 8000, wb: 4000, ro: 2, wo: 1, ..Default::default() })],
            tp: vec![(Arc::from("C:"), 8000, 4000)],
            activity: vec![],
        })];
        let r = rankings(&missing, Scope::Live, now_ms(), "folders", "", 25, &s, &v, &live).unwrap();
        assert_eq!(r.rows.len(), 1);
        assert_eq!(r.rows[0].k, "C:\\a");
        assert_eq!(r.rows[0].rb, 8000);
        assert_eq!(r.rows[0].wb, 4000);
        let all = rankings_all(&missing, Scope::Live, now_ms(), "", 25, &s, &v, &live).unwrap();
        assert_eq!(all.folders.rows.len(), 1);
        assert_eq!(all.folders.rows[0].k, "C:\\a");
        assert_eq!(all.files.rows[0].k, "C:\\a\\x.bin");
        assert_eq!(all.procs.rows[0].k, "p.exe");
        assert_eq!(all.drives.rows[0].k, "C:");
    }
}
