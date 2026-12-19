//! In-memory activity tree: every observed path, with decaying heat and mass.

use serde::Serialize;
use std::collections::HashMap;
use std::f64::consts::LN_2;
use std::sync::Arc;

/// Bytes counted per operation so tiny metadata reads still register.
pub const OP_WEIGHT: f64 = 4096.0;

fn path_parts(path: &str) -> impl Iterator<Item = &str> {
    let linux = path.starts_with('/');
    std::iter::once("/").take(usize::from(linux))
        .chain(path.split(if linux { '/' } else { '\\' }).filter(|part| !part.is_empty()))
}

fn join_path(base: &str, name: &str) -> String {
    if base.is_empty() { return name.to_string(); }
    if base == "/" { return format!("/{name}"); }
    let separator = if base.starts_with('/') { '/' } else { '\\' };
    format!("{base}{separator}{name}")
}

fn other_path(base: &str) -> String {
    if base.is_empty() { "\\\u{2026}".to_string() } else { join_path(base, "\u{2026}") }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Op {
    Read,
    Write,
    Delete,
    Rename,
    Create,
}

impl Op {
    pub fn as_str(self) -> &'static str {
        match self {
            Op::Read => "read",
            Op::Write => "write",
            Op::Delete => "delete",
            Op::Rename => "rename",
            Op::Create => "create",
        }
    }
}

/// One file event after path and process resolution.
#[derive(Clone, Debug)]
pub struct Ev {
    pub ts: u64,
    pub proc_name: Arc<str>,
    pub op: Op,
    /// Bytes from events whose size is known. Unknown-size events contribute 0 here and 1 to `unknown`.
    pub bytes: u64,
    pub ops: u64,
    /// Operations whose byte count is unknown (fanotify). Always at most `ops`.
    pub unknown: u64,
    pub path: Arc<str>,
}

fn is_zero(v: &u64) -> bool { *v == 0 }

/// Exponentially decaying accumulator.
#[derive(Clone, Copy, Default, Debug)]
pub struct Decay {
    v: f64,
    t: u64,
}

impl Decay {
    #[inline]
    pub fn get(&self, now: u64, hl_ms: f64) -> f64 {
        if self.v == 0.0 {
            return 0.0;
        }
        let dt = now.saturating_sub(self.t) as f64;
        self.v * (-dt * LN_2 / hl_ms).exp()
    }
    #[inline]
    pub fn add(&mut self, now: u64, x: f64, hl_ms: f64) {
        if now > self.t {
            self.v = self.get(now, hl_ms);
            self.t = now;
        }
        self.v += x;
    }
    /// Steady-state rate per second implied by the accumulator.
    #[inline]
    pub fn rate(&self, now: u64, hl_ms: f64) -> f64 {
        self.get(now, hl_ms) * LN_2 / (hl_ms / 1000.0)
    }
}

#[derive(Clone, Default, Debug)]
pub struct Stats {
    pub hr: Decay,
    pub hw: Decay,
    pub mb: Decay,
    pub mo: Decay,
    pub rb: u64,
    pub wb: u64,
    pub ro: u64,
    pub wo: u64,
    pub dl: u64,
    pub rn: u64,
    /// Operations whose byte count is unknown (they are in `ro`/`wo` but add nothing to `rb`/`wb`).
    pub uo: u64,
    pub last: u64,
    /// Space-saving top processes: (name, bytes+op weight, bytes read, bytes written).
    pub procs: Vec<(Arc<str>, u64, u64, u64)>,
}

impl Stats {
    fn apply(&mut self, ev: &Ev, hl_heat: f64, hl_mass: f64) {
        let weight = ev.bytes as f64 + ev.ops as f64 * OP_WEIGHT;
        match ev.op {
            Op::Read => {
                self.hr.add(ev.ts, weight, hl_heat);
                self.rb += ev.bytes;
                self.ro += ev.ops;
            }
            Op::Write | Op::Create => {
                self.hw.add(ev.ts, weight, hl_heat);
                self.wb += ev.bytes;
                self.wo += ev.ops;
            }
            Op::Delete => {
                self.hw.add(ev.ts, weight, hl_heat);
                self.dl += ev.ops;
            }
            Op::Rename => {
                self.hw.add(ev.ts, weight, hl_heat);
                self.rn += ev.ops;
            }
        }
        self.uo += ev.unknown;
        self.mb.add(ev.ts, weight, hl_mass);
        self.mo.add(ev.ts, ev.ops as f64, hl_mass);
        if ev.ts > self.last {
            self.last = ev.ts;
        }
        let w = weight as u64;
        let (r, wr) = match ev.op {
            Op::Read => (ev.bytes, 0),
            Op::Write | Op::Create => (0, ev.bytes),
            _ => (0, 0),
        };
        if let Some(e) = self.procs.iter_mut().find(|e| Arc::ptr_eq(&e.0, &ev.proc_name) || *e.0 == *ev.proc_name) {
            e.1 += w;
            e.2 += r;
            e.3 += wr;
        } else if self.procs.len() < 6 {
            self.procs.push((ev.proc_name.clone(), w, r, wr));
        } else if let Some(min) = self.procs.iter_mut().min_by_key(|e| e.1) {
            *min = (ev.proc_name.clone(), min.1 + w, r, wr);
        }
    }
}

pub struct Node {
    pub name: Box<str>,
    pub parent: u32,
    pub children: Option<HashMap<Box<str>, u32>>,
    pub s: Stats,
}

pub struct Tree {
    pub nodes: Vec<Node>,
    pub hl_heat: f64,
    pub hl_mass: f64,
}

#[derive(Serialize, Clone, Debug)]
pub struct FNode {
    /// full path
    pub p: String,
    /// display name
    pub n: String,
    /// is a leaf (file)
    pub f: bool,
    /// "other" bucket for hidden siblings
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub o: bool,
    /// area weight
    pub a: f64,
    pub hr: f64,
    pub hw: f64,
    pub rb: u64,
    pub wb: u64,
    pub ro: u64,
    pub wo: u64,
    pub dl: u64,
    pub rn: u64,
    /// Operations here whose byte count is unknown; rb/wb do not include them. Omitted when zero.
    #[serde(skip_serializing_if = "is_zero")]
    pub uo: u64,
    pub lt: u64,
    /// Top programs here: (name, bytes read, bytes written).
    pub pr: Vec<(String, u64, u64)>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub c: Vec<FNode>,
}

#[derive(Serialize, Clone, Debug)]
pub struct TopItem {
    pub p: String,
    pub hr: f64,
    pub hw: f64,
    pub rb: u64,
    pub wb: u64,
    pub ops: u64,
    /// Operations whose byte count is unknown (fanotify): rb/wb exclude them. Omitted when zero.
    #[serde(skip_serializing_if = "is_zero")]
    pub uo: u64,
    pub lt: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AreaMode {
    /// Current speed: busy items swell, quiet ones shrink to a small footprint.
    Speed,
    Bytes,
    Ops,
    /// Everything counted in the node (used for window and session trees).
    Total,
}

/// Size for a window or session tree: bytes plus a little per operation so metadata-only activity shows.
pub fn total_area(s: &Stats) -> f64 {
    (s.rb + s.wb) as f64 + (s.ro + s.wo + s.dl + s.rn) as f64 * 512.0
}

impl Tree {
    pub fn new(hl_heat_s: f64, hl_mass_s: f64) -> Self {
        Tree {
            nodes: vec![Node { name: "".into(), parent: 0, children: Some(HashMap::new()), s: Stats::default() }],
            hl_heat: hl_heat_s * 1000.0,
            hl_mass: hl_mass_s * 1000.0,
        }
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn apply(&mut self, ev: &Ev) {
        let (hh, hm) = (self.hl_heat, self.hl_mass);
        self.nodes[0].s.apply(ev, hh, hm);
        let mut cur = 0u32;
        for comp in path_parts(&ev.path) {
            let next = {
                let len = self.nodes.len() as u32;
                let node = &mut self.nodes[cur as usize];
                let kids = node.children.get_or_insert_with(HashMap::new);
                match kids.get(comp) {
                    Some(&i) => i,
                    None => {
                        kids.insert(comp.into(), len);
                        self.nodes.push(Node { name: comp.into(), parent: cur, children: None, s: Stats::default() });
                        len
                    }
                }
            };
            self.nodes[next as usize].s.apply(ev, hh, hm);
            cur = next;
        }
    }

    pub fn find(&self, path: &str) -> Option<u32> {
        let mut cur = 0u32;
        for comp in path_parts(path) {
            let kids = self.nodes[cur as usize].children.as_ref()?;
            cur = *kids.get(comp).or_else(|| {
                if path.starts_with('/') { None } else { kids.iter().find(|(k, _)| k.eq_ignore_ascii_case(comp)).map(|(_, v)| v) }
            })?;
        }
        Some(cur)
    }

    pub fn path_of(&self, mut idx: u32) -> String {
        let mut parts = Vec::new();
        while idx != 0 {
            let n = &self.nodes[idx as usize];
            parts.push(&*n.name);
            idx = n.parent;
        }
        parts.reverse();
        parts.into_iter().fold(String::new(), |path, part| join_path(&path, part))
    }

    fn area(&self, s: &Stats, now: u64, mode: AreaMode) -> f64 {
        match mode {
            AreaMode::Speed => s.hr.get(now, self.hl_heat) + s.hw.get(now, self.hl_heat) + s.mb.get(now, self.hl_mass) * 0.02,
            AreaMode::Bytes => s.mb.get(now, self.hl_mass),
            AreaMode::Ops => s.mo.get(now, self.hl_mass),
            AreaMode::Total => total_area(s),
        }
    }

    fn fnode(&self, idx: u32, path: String, now: u64, mode: AreaMode) -> FNode {
        let n = &self.nodes[idx as usize];
        let s = &n.s;
        let pr = top_procs(s);
        FNode {
            n: if idx == 0 { "This PC".into() } else { n.name.to_string() },
            p: path,
            f: n.children.is_none(),
            o: false,
            a: self.area(s, now, mode),
            hr: s.hr.rate(now, self.hl_heat),
            hw: s.hw.rate(now, self.hl_heat),
            rb: s.rb,
            wb: s.wb,
            uo: s.uo,
            ro: s.ro,
            wo: s.wo,
            dl: s.dl,
            rn: s.rn,
            lt: s.last,
            pr,
            c: Vec::new(),
        }
    }

    /// Build the nested view for `focus`, `depth` levels deep.
    pub fn frame(&self, focus: &str, depth: u32, caps: &[usize], now: u64, mode: AreaMode, collapse: bool) -> Option<FNode> {
        let idx = self.find(focus)?;
        let path = if idx == 0 { String::new() } else { self.path_of(idx) };
        Some(self.build(idx, path, depth, caps, now, mode, collapse))
    }

    /// The only sub-folder of `k`, when `k` holds exactly one folder and nothing else.
    fn only_dir(&self, k: u32) -> Option<(&str, u32)> {
        let kids = self.nodes[k as usize].children.as_ref()?;
        if kids.len() != 1 {
            return None;
        }
        let (name, &c) = kids.iter().next()?;
        self.nodes[c as usize].children.as_ref().filter(|g| !g.is_empty()).map(|_| (&**name, c))
    }

    #[allow(clippy::too_many_arguments)] // each argument is a separate input; a parameter struct would be a design change
    fn build(&self, idx: u32, path: String, depth: u32, caps: &[usize], now: u64, mode: AreaMode, collapse: bool) -> FNode {
        let mut out = self.fnode(idx, path.clone(), now, mode);
        if depth == 0 {
            return out;
        }
        let Some(kids) = self.nodes[idx as usize].children.as_ref() else { return out };
        // Rank by recent volume plus what is happening right now, so a folder that is busy
        // this second is never folded into "N more" just because it moved little data before.
        let hot = |s: &Stats| s.hr.get(now, self.hl_heat) + s.hw.get(now, self.hl_heat);
        let mut list: Vec<(u32, f64, bool)> = kids
            .values()
            .map(|&k| {
                let s = &self.nodes[k as usize].s;
                let h = hot(s);
                let score = self.area(s, now, mode)
                    + match mode {
                        AreaMode::Speed | AreaMode::Total => 0.0,
                        AreaMode::Bytes => h * 8.0,
                        AreaMode::Ops => h / OP_WEIGHT * 8.0,
                    };
                (k, score, h > 256.0)
            })
            .filter(|(_, a, _)| *a > 1e-6)
            .collect();
        list.sort_by(|a, b| b.2.cmp(&a.2).then(b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal)));
        let cap = caps.first().copied().unwrap_or(40);
        let active = list.iter().filter(|x| x.2).count();
        let keep = cap.max(active.min(cap * 2));
        let rest = if list.len() > keep { list.split_off(keep) } else { Vec::new() };
        let total: f64 = list.iter().map(|x| x.1).sum::<f64>() + rest.iter().map(|x| x.1).sum::<f64>();
        for (k, score, is_hot) in list {
            let name = &self.nodes[k as usize].name;
            let mut child_path = join_path(&path, name);
            // A chain of folders that each hold just one folder is shown as one tile ("E: › Work › Dev").
            let mut k = k;
            let mut shown = name.to_string();
            if collapse {
                while let Some((n2, c)) = self.only_dir(k) {
                    child_path = join_path(&child_path, n2);
                    shown = format!("{} \u{203a} {}", shown, n2);
                    k = c;
                }
            }
            let mut child = self.build(k, child_path, depth - 1, &caps[caps.len().min(1)..], now, mode, collapse);
            child.n = shown;
            // Busy folders get at least ~1.5% of the space so they can be seen and clicked.
            child.a = if is_hot { score.max(total * 0.015) } else { score };
            out.c.push(child);
        }
        if !rest.is_empty() {
            let mut o = FNode {
                p: other_path(&path),
                n: format!("{} more", rest.len()),
                f: true,
                o: true,
                a: 0.0,
                hr: 0.0,
                hw: 0.0,
                rb: 0,
                wb: 0,
                uo: 0,
                ro: 0,
                wo: 0,
                dl: 0,
                rn: 0,
                lt: 0,
                pr: Vec::new(),
                c: Vec::new(),
            };
            for (k, a, _) in rest {
                let s = &self.nodes[k as usize].s;
                o.a += a;
                o.hr += s.hr.rate(now, self.hl_heat);
                o.hw += s.hw.rate(now, self.hl_heat);
                o.rb += s.rb;
                o.wb += s.wb;
                o.ro += s.ro;
                o.wo += s.wo;
                o.lt = o.lt.max(s.last);
            }
            out.c.push(o);
        }
        out
    }

    /// Frame for a window or session: sizes from this (window) tree, heat from `live`.
    /// Folders busy right now always show, even if the window tree has not caught up with them yet.
    pub fn frame_scoped(&self, live: &Tree, focus: &str, depth: u32, caps: &[usize], now: u64, collapse: bool) -> Option<FNode> {
        let wi = self.find(focus);
        let li = live.find(focus);
        let path = match (wi, li) {
            (Some(0), _) | (_, Some(0)) => String::new(),
            (Some(w), _) => self.path_of(w),
            (None, Some(l)) => live.path_of(l),
            (None, None) => return None,
        };
        Some(self.build_scoped(live, wi, li, path, depth, caps, now, collapse))
    }

    #[allow(clippy::too_many_arguments)]
    fn build_scoped(&self, live: &Tree, wi: Option<u32>, li: Option<u32>, path: String, depth: u32, caps: &[usize], now: u64, collapse: bool) -> FNode {
        let heat = |l: Option<u32>| -> (f64, f64, u64) {
            l.map(|i| {
                let s = &live.nodes[i as usize].s;
                (s.hr.rate(now, live.hl_heat), s.hw.rate(now, live.hl_heat), s.last)
            })
            .unwrap_or((0.0, 0.0, 0))
        };
        let (hr, hw, llast) = heat(li);
        let mut out = match wi {
            Some(w) => {
                let mut f = self.fnode(w, path.clone(), now, AreaMode::Total);
                if w == 0 {
                    f.n = "This PC".into();
                }
                f
            }
            None => {
                // Only in the live tree: size it by roughly the bytes since the window was last refreshed.
                let mut f = live.fnode(li.unwrap_or(0), path.clone(), now, AreaMode::Speed);
                f.a = (hr + hw) * 2.0;
                f.rb = (hr * 2.0) as u64;
                f.wb = (hw * 2.0) as u64;
                f
            }
        };
        out.hr = hr;
        out.hw = hw;
        out.lt = out.lt.max(llast);
        if depth == 0 {
            return out;
        }
        // Union of children: everything in the window, plus live children busy right now.
        let mut kids: Vec<(Box<str>, Option<u32>, Option<u32>)> = Vec::new();
        let mut at: HashMap<&str, usize> = HashMap::new();
        if let Some(w) = wi {
            if let Some(k) = self.nodes[w as usize].children.as_ref() {
                for (name, &i) in k {
                    at.insert(name, kids.len());
                    kids.push((name.clone(), Some(i), None));
                }
            }
        }
        if let Some(l) = li {
            if let Some(k) = live.nodes[l as usize].children.as_ref() {
                for (name, &i) in k {
                    if let Some(&j) = at.get(&**name) {
                        kids[j].2 = Some(i);
                    } else {
                        let s = &live.nodes[i as usize].s;
                        if s.hr.rate(now, live.hl_heat) + s.hw.rate(now, live.hl_heat) > 256.0 {
                            kids.push((name.clone(), None, Some(i)));
                        }
                    }
                }
            }
        }
        if kids.is_empty() {
            return out;
        }
        let mut list: Vec<(usize, f64, bool)> = kids
            .iter()
            .enumerate()
            .map(|(j, (_, w, l))| {
                let (h_r, h_w, _) = heat(*l);
                let score = match w {
                    Some(w) => total_area(&self.nodes[*w as usize].s),
                    None => (h_r + h_w) * 2.0,
                };
                (j, score, h_r + h_w > 256.0)
            })
            .filter(|(_, a, hot)| *a > 1e-6 || *hot)
            .collect();
        list.sort_by(|a, b| b.2.cmp(&a.2).then(b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal)));
        let cap = caps.first().copied().unwrap_or(40);
        let active = list.iter().filter(|x| x.2).count();
        let keep = cap.max(active.min(cap * 2));
        let rest = if list.len() > keep { list.split_off(keep) } else { Vec::new() };
        let total: f64 = list.iter().map(|x| x.1).sum::<f64>() + rest.iter().map(|x| x.1).sum::<f64>();
        for (j, score, is_hot) in list {
            let (name, w, l) = &kids[j];
            let mut child_path = join_path(&path, name);
            let (mut w, mut l) = (*w, *l);
            let mut shown = name.to_string();
            if collapse {
                while let Some((n2, c)) = w.and_then(|w| self.only_dir(w)) {
                    // Don't fold away a live sibling that is busy right now.
                    if l.and_then(|l| live.nodes[l as usize].children.as_ref()).map(|k| k.len() > 1).unwrap_or(false) {
                        break;
                    }
                    child_path = join_path(&child_path, n2);
                    shown = format!("{} \u{203a} {}", shown, n2);
                    l = l.and_then(|l| live.nodes[l as usize].children.as_ref()).and_then(|k| k.get(n2).copied());
                    w = Some(c);
                }
            }
            let mut child = self.build_scoped(live, w, l, child_path, depth - 1, &caps[caps.len().min(1)..], now, collapse);
            child.n = shown;
            child.a = if is_hot { score.max(total * 0.015) } else { score };
            out.c.push(child);
        }
        if !rest.is_empty() {
            let mut o = FNode { p: other_path(&path), n: format!("{} more", rest.len()), f: true, o: true, a: 0.0, hr: 0.0, hw: 0.0, rb: 0, wb: 0, ro: 0, wo: 0, dl: 0, rn: 0, uo: 0, lt: 0, pr: Vec::new(), c: Vec::new() };
            for (j, a, _) in rest {
                let (_, w, l) = &kids[j];
                let (h_r, h_w, ll) = heat(*l);
                o.a += a;
                o.hr += h_r;
                o.hw += h_w;
                o.lt = o.lt.max(ll);
                if let Some(w) = w {
                    let s = &self.nodes[*w as usize].s;
                    o.rb += s.rb;
                    o.wb += s.wb;
                    o.ro += s.ro;
                    o.wo += s.wo;
                }
            }
            out.c.push(o);
        }
        out
    }

    /// Sub-folders of `path` with their totals and speed now, biggest first (for the path dropdowns).
    pub fn children_of(&self, path: &str, now: u64, n: usize) -> Vec<ChildInfo> {
        let Some(i) = self.find(path) else { return Vec::new() };
        let base = if i == 0 { String::new() } else { self.path_of(i) };
        let Some(kids) = self.nodes[i as usize].children.as_ref() else { return Vec::new() };
        let mut v: Vec<ChildInfo> = kids
            .iter()
            .filter(|(_, &k)| self.nodes[k as usize].children.is_some())
            .map(|(name, &k)| {
                let s = &self.nodes[k as usize].s;
                ChildInfo {
                    p: join_path(&base, name),
                    n: name.to_string(),
                    total: s.rb + s.wb,
                    rate: s.hr.rate(now, self.hl_heat) + s.hw.rate(now, self.hl_heat),
                }
            })
            .collect();
        v.sort_by(|a, b| b.total.cmp(&a.total).then(a.n.to_lowercase().cmp(&b.n.to_lowercase())));
        v.truncate(n);
        v
    }

    /// Add another tree's counted totals (not its heat) into this one, path by path.
    pub fn absorb_counts(&mut self, other: &Tree) {
        fn walk(dst: &mut Tree, di: u32, src: &Tree, si: u32) {
            {
                let a = &src.nodes[si as usize].s;
                let d = &mut dst.nodes[di as usize].s;
                d.rb += a.rb;
                d.wb += a.wb;
                d.ro += a.ro;
                d.wo += a.wo;
                d.dl += a.dl;
                d.rn += a.rn;
                d.last = d.last.max(a.last);
                for p in &a.procs {
                    if let Some(e) = d.procs.iter_mut().find(|e| *e.0 == *p.0) {
                        e.1 += p.1;
                        e.2 += p.2;
                        e.3 += p.3;
                    } else if d.procs.len() < 6 {
                        d.procs.push(p.clone());
                    }
                }
            }
            let Some(kids) = src.nodes[si as usize].children.as_ref() else { return };
            let kids: Vec<(Box<str>, u32)> = kids.iter().map(|(k, v)| (k.clone(), *v)).collect();
            for (name, sk) in kids {
                let existing = dst.nodes[di as usize].children.as_ref().and_then(|c| c.get(&name).copied());
                let dk = match existing {
                    Some(k) => k,
                    None => {
                        let k = dst.nodes.len() as u32;
                        dst.nodes.push(Node { name: name.clone(), parent: di, children: if src.nodes[sk as usize].children.is_some() { Some(HashMap::new()) } else { None }, s: Stats::default() });
                        dst.nodes[di as usize].children.get_or_insert_with(HashMap::new).insert(name, k);
                        k
                    }
                };
                if src.nodes[sk as usize].children.is_some() && dst.nodes[dk as usize].children.is_none() {
                    dst.nodes[dk as usize].children = Some(HashMap::new());
                }
                walk(dst, dk, src, sk);
            }
        }
        walk(self, 0, other, 0);
    }

    /// Hottest files and folders right now.
    pub fn tops(&self, now: u64, n: usize) -> (Vec<TopItem>, Vec<TopItem>) {
        let mut files: Vec<(f64, u32)> = Vec::new();
        let mut dirs: Vec<(f64, u32)> = Vec::new();
        for (i, node) in self.nodes.iter().enumerate().skip(1) {
            let s = &node.s;
            let score = s.hr.get(now, self.hl_heat) + s.hw.get(now, self.hl_heat) + s.mb.get(now, self.hl_mass) * 1e-3;
            if score < 1.0 {
                continue;
            }
            let bucket = if node.children.is_none() {
                &mut files
            } else if node.parent != 0 {
                &mut dirs
            } else {
                continue;
            };
            push_top(bucket, (score, i as u32), n);
        }
        let conv = |v: Vec<(f64, u32)>| {
            let mut v = v;
            v.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
            v.into_iter()
                .map(|(_, i)| {
                    let s = &self.nodes[i as usize].s;
                    TopItem {
                        p: self.path_of(i),
                        hr: s.hr.rate(now, self.hl_heat),
                        hw: s.hw.rate(now, self.hl_heat),
                        rb: s.rb,
                        wb: s.wb,
                        ops: s.ro + s.wo + s.dl + s.rn,
                        uo: s.uo,
                        lt: s.last,
                    }
                })
                .collect()
        };
        (conv(files), conv(dirs))
    }

    /// Paths containing `q` (case-insensitive), hottest first.
    pub fn search(&self, q: &str, now: u64, n: usize) -> Vec<String> {
        let ql = q.to_lowercase();
        let mut hits: Vec<(f64, u32)> = Vec::new();
        for (i, node) in self.nodes.iter().enumerate().skip(1) {
            if node.name.to_lowercase().contains(&ql) {
                push_top(&mut hits, (node.s.mb.get(now, self.hl_mass) + 1.0, i as u32), n * 4);
            }
        }
        let mut out: Vec<(f64, String)> = hits
            .into_iter()
            .map(|(s, i)| (s, self.path_of(i)))
            .filter(|(_, p)| p.to_lowercase().contains(&ql))
            .collect();
        out.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        out.into_iter().take(n).map(|(_, p)| p).collect()
    }

    /// Drop nodes whose mass has decayed to nothing. Returns a fresh tree.
    pub fn compact(&self, now: u64) -> Tree {
        let mut t = Tree { nodes: Vec::with_capacity(self.nodes.len() / 2), hl_heat: self.hl_heat, hl_mass: self.hl_mass };
        t.nodes.push(Node { name: "".into(), parent: 0, children: Some(HashMap::new()), s: self.nodes[0].s.clone() });
        let mut stack: Vec<(u32, u32)> = vec![(0, 0)];
        while let Some((old, new)) = stack.pop() {
            let Some(kids) = self.nodes[old as usize].children.as_ref() else { continue };
            for (name, &k) in kids {
                let kn = &self.nodes[k as usize];
                let alive = kn.s.mb.get(now, self.hl_mass) >= 64.0 || now.saturating_sub(kn.s.last) < 120_000;
                if !alive {
                    continue;
                }
                let ni = t.nodes.len() as u32;
                t.nodes.push(Node {
                    name: name.clone(),
                    parent: new,
                    children: if kn.children.is_some() { Some(HashMap::new()) } else { None },
                    s: kn.s.clone(),
                });
                t.nodes[new as usize].children.get_or_insert_with(HashMap::new).insert(name.clone(), ni);
                stack.push((k, ni));
            }
        }
        t
    }
}

#[derive(Serialize, Clone, Debug)]
pub struct ChildInfo {
    pub p: String,
    pub n: String,
    pub total: u64,
    pub rate: f64,
}

/// Top programs for a node as (name, bytes read, bytes written), busiest first.
pub fn top_procs(s: &Stats) -> Vec<(String, u64, u64)> {
    let mut v: Vec<&(Arc<str>, u64, u64, u64)> = s.procs.iter().collect();
    v.sort_by_key(|a| std::cmp::Reverse(a.1));
    v.into_iter().take(4).map(|e| (e.0.to_string(), e.2, e.3)).collect()
}

fn push_top(v: &mut Vec<(f64, u32)>, item: (f64, u32), n: usize) {
    if v.len() < n {
        v.push(item);
        return;
    }
    if let Some((mi, m)) = v.iter().enumerate().min_by(|a, b| a.1 .0.partial_cmp(&b.1 .0).unwrap_or(std::cmp::Ordering::Equal)) {
        if item.0 > m.0 {
            v[mi] = item;
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn unknown_bytes_add_operations_and_a_count_but_never_a_byte_sum() {
        let mut t = Tree::new(5.0, 600.0);
        t.apply(&Ev { ts: 1000, proc_name: Arc::from("p"), op: Op::Read, bytes: 0, ops: 1, unknown: 1, path: Arc::from("/home/a") });
        t.apply(&Ev { ts: 1100, proc_name: Arc::from("p"), op: Op::Read, bytes: 100, ops: 1, unknown: 0, path: Arc::from("/home/a") });
        let s = &t.nodes[t.find("/home/a").unwrap() as usize].s;
        assert_eq!((s.rb, s.ro, s.uo), (100, 2, 1), "operations count both reads; only the known read adds bytes");
    }

    use super::*;

    fn ev(ts: u64, path: &str, op: Op, bytes: u64) -> Ev {
        Ev { ts, proc_name: Arc::from("test.exe"), op, bytes, ops: 1, unknown: 0, path: Arc::from(path) }
    }

    #[test]
    fn linux_paths_keep_root_and_case_in_tree_and_frame() {
        let mut t = Tree::new(5.0, 600.0);
        t.apply(&ev(1000, "/home/User/a.txt", Op::Read, 1000));
        t.apply(&ev(1000, "/home/user/b.txt", Op::Write, 500));
        let upper = t.find("/home/User/a.txt").unwrap();
        let lower = t.find("/home/user/b.txt").unwrap();
        assert_ne!(upper, lower);
        assert!(t.find("/home/USER/a.txt").is_none());
        assert_eq!(t.path_of(upper), "/home/User/a.txt");
        let frame = t.frame("/home", 2, &[40, 40], 1000, AreaMode::Bytes, false).unwrap();
        assert_eq!(frame.p, "/home");
        assert!(frame.c.iter().any(|child| child.p == "/home/User"));
        assert!(frame.c.iter().any(|child| child.p == "/home/user"));
    }

    #[test]
    fn rolls_up_to_parents() {
        let mut t = Tree::new(5.0, 600.0);
        t.apply(&ev(1000, "C:\\Users\\a.txt", Op::Read, 1000));
        t.apply(&ev(1000, "C:\\Users\\b.txt", Op::Write, 500));
        let users = t.find("C:\\Users").unwrap();
        assert_eq!(t.nodes[users as usize].s.rb, 1000);
        assert_eq!(t.nodes[users as usize].s.wb, 500);
        assert_eq!(t.nodes[0].s.ro, 1);
        assert_eq!(t.path_of(t.find("c:\\users\\A.TXT").unwrap()), "C:\\Users\\a.txt");
        let f = t.frame("", 2, &[40, 10], 1000, AreaMode::Bytes, false).unwrap();
        assert_eq!(f.c.len(), 1);
        assert_eq!(f.c[0].p, "C:");
        assert_eq!(f.c[0].c[0].p, "C:\\Users");
    }

    #[test]
    fn heat_decays() {
        let mut t = Tree::new(5.0, 600.0);
        t.apply(&ev(0, "C:\\x", Op::Read, 1_000_000));
        let s = &t.nodes[t.find("C:\\x").unwrap() as usize].s;
        let a = s.hr.get(0, t.hl_heat);
        let b = s.hr.get(5000, t.hl_heat);
        assert!((b / a - 0.5).abs() < 1e-6);
    }

    #[test]
    fn compact_keeps_recent() {
        let mut t = Tree::new(5.0, 600.0);
        t.apply(&ev(0, "C:\\old\\f", Op::Read, 10));
        t.apply(&ev(10_000_000, "C:\\new\\f", Op::Read, 100_000));
        let c = t.compact(10_000_000);
        assert!(c.find("C:\\new\\f").is_some());
        assert!(c.find("C:\\old").is_none());
    }

    #[test]
    fn children_are_the_sub_folders_with_their_totals_biggest_first() {
        let mut t = Tree::new(5.0, 600.0);
        t.apply(&ev(0, "C:\\small\\f", Op::Write, 100));
        t.apply(&ev(0, "C:\\big\\f", Op::Read, 500));
        t.apply(&ev(0, "C:\\big\\g\\h", Op::Read, 50));
        t.apply(&ev(0, "C:\\loose.bin", Op::Read, 999));
        let kids = t.children_of("C:", 0, 10);
        let names: Vec<&str> = kids.iter().map(|k| k.n.as_str()).collect();
        assert_eq!(names, ["big", "small"], "folders only, biggest first; the loose file is not a folder");
        assert_eq!((kids[0].p.as_str(), kids[0].total), ("C:\\big", 550), "a folder's total includes everything under it");
        assert_eq!(kids[1].total, 100);
        let under_big: Vec<String> = t.children_of("C:\\big", 0, 10).into_iter().map(|k| k.n).collect();
        assert_eq!(under_big, vec!["g".to_string()], "a file under big is not listed, its folder g is");
        assert!(t.children_of("C:\\nope", 0, 10).is_empty());
    }
}
