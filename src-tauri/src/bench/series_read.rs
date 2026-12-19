//! Reads a run's series files (telemetry `.jsonl`, 100 ms `.bins.jsonl`, drive-profile `persec.csv`) for the result
//! charts. The file is streamed line by line and never capped: only the bucket accumulators are kept in memory. The
//! window's samples are split evenly into at most `max_points` buckets, each with min, max and mean per field, so a zoom
//! asks again for the narrower window at full detail. A missing reading is a gap (null), never zero.
//!
//! Two passes over the file: the first counts the samples (whole file and window) and collects the field names, the
//! second fills the buckets. Every line is treated as hostile: a line that is not valid, too long or without a time is
//! skipped (a run still writing leaves a half line at the end), and no parse failure escapes as a panic.

use serde::Serialize;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read};
use std::path::{Component, Path, PathBuf};

pub const DEFAULT_POINTS: usize = 2000;
/// Upper bound on buckets so a silly request cannot allocate without limit (a screen draws far fewer points).
/// A line longer than this is skipped (not loaded).
const MAX_LINE: usize = 1 << 20;
/// Length of one bin of a `.bins.jsonl` line (the default series interval, 100 ms).
pub const BIN_S: f64 = 0.1;

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct SeriesField {
    pub name: String,
    pub min: Vec<Option<f64>>,
    pub max: Vec<Option<f64>>,
    pub mean: Vec<Option<f64>>,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct SeriesNote {
    pub i: usize,
    pub field: String,
    pub text: String,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct SeriesResponse {
    pub file: String,
    pub kind: String,
    pub t_s: Vec<f64>,
    pub per_bucket: Vec<usize>,
    pub total_samples: usize,
    pub window_samples: usize,
    pub fields: Vec<SeriesField>,
    pub notes: Vec<SeriesNote>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Telemetry,
    Bins,
    /// The one-second latency lines of a `.bins.jsonl` file.
    Sec,
    Csv,
}
impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Telemetry => "telemetry",
            Kind::Bins => "bins",
            Kind::Sec => "sec",
            Kind::Csv => "csv",
        }
    }
}

fn kind_of(name: &str) -> Option<Kind> {
    let l = name.to_ascii_lowercase();
    if l.ends_with(".bins.jsonl") {
        Some(Kind::Bins)
    } else if l.ends_with(".jsonl") {
        Some(Kind::Telemetry)
    } else if l.ends_with(".csv") {
        Some(Kind::Csv)
    } else {
        None
    }
}

/// A bare series file name inside `dir`: no separators, no `..`, no drive prefix, only `.jsonl` or `.csv`, and a
/// regular file that exists. The result is always `dir/name`.
pub fn resolve_in_dir(dir: &Path, name: &str) -> Result<PathBuf, String> {
    if name.is_empty() || name.len() > 255 {
        return Err("the series file name is empty or too long".into());
    }
    if name.contains(['/', '\\', ':', '\0']) || name.contains("..") {
        return Err("a series file is a bare name inside the run's folder, never a path".into());
    }
    if kind_of(name).is_none() {
        return Err("only .jsonl and .csv series files can be read".into());
    }
    let p = dir.join(name);
    match std::fs::metadata(&p) {
        Ok(m) if m.is_file() => Ok(p),
        Ok(_) => Err("the series file is not a regular file".into()),
        Err(e) => Err(format!("the series file cannot be read: {e}")),
    }
}

/// An absolute path the user picked: absolute, no `..`, `.jsonl` or `.csv`, a regular file.
pub fn check_path(path: &str) -> Result<PathBuf, String> {
    let p = PathBuf::from(path);
    if !p.is_absolute() {
        return Err("the series file path must be absolute".into());
    }
    if p.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("the series file path must not contain '..'".into());
    }
    let name = p.file_name().and_then(|n| n.to_str()).ok_or("the path has no file name")?;
    if kind_of(name).is_none() {
        return Err("only .jsonl and .csv series files can be read".into());
    }
    match std::fs::metadata(&p) {
        Ok(m) if m.is_file() => Ok(p),
        Ok(_) => Err("the series file is not a regular file".into()),
        Err(e) => Err(format!("the series file cannot be read: {e}")),
    }
}

// ---- one parsed sample ----

#[derive(Default)]
struct Row {
    t: f64,
    nums: Vec<(String, f64)>,
    texts: Vec<(String, String)>,
}

/// Adds one field per histogram bucket of `key` (`[[bucket, count], ...]`, bucket below 192) named `{prefix}_{bucket}`.
fn push_buckets(o: &serde_json::Map<String, serde_json::Value>, key: &str, prefix: &str, row: &mut Row) {
    let Some(serde_json::Value::Array(bs)) = o.get(key) else { return };
    for b in bs {
        if let Some([i, c]) = b.as_array().map(|a| a.as_slice()).and_then(|a| <&[serde_json::Value; 2]>::try_from(a).ok()) {
            if let (Some(i), Some(c)) = (i.as_u64(), as_num(c)) {
                if i < 192 {
                    row.nums.push((format!("{prefix}_{i}"), c));
                }
            }
        }
    }
}

fn finite(v: f64) -> Option<f64> {
    v.is_finite().then_some(v)
}

/// A JSON value as a number: a number, or a decimal string (Counter fields), or a bool as 0/1.
fn as_num(v: &serde_json::Value) -> Option<f64> {
    match v {
        serde_json::Value::Number(n) => n.as_f64().and_then(finite),
        serde_json::Value::String(s) => s.trim().parse::<f64>().ok().and_then(finite),
        serde_json::Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

struct Parser {
    kind: Kind,
    bin_s: f64,
    header: Vec<String>,
    t_col: usize,
}
impl Parser {
    fn new(kind: Kind, bin_s: f64) -> Self {
        Parser { kind, bin_s: if bin_s > 0.0 && bin_s.is_finite() { bin_s } else { BIN_S }, header: Vec::new(), t_col: 0 }
    }
    /// Fills `row`; false when the line is not a sample (header, blank, invalid, no time).
    fn parse(&mut self, line: &[u8], row: &mut Row) -> bool {
        row.nums.clear();
        row.texts.clear();
        let line = match std::str::from_utf8(line) {
            Ok(s) => s.trim_matches(|c| c == '\r' || c == '\n' || c == '\u{feff}'),
            Err(_) => return false,
        };
        if line.trim().is_empty() {
            return false;
        }
        match self.kind {
            Kind::Csv => self.parse_csv(line, row),
            Kind::Telemetry | Kind::Bins | Kind::Sec => self.parse_json(line, row),
        }
    }
    fn parse_json(&self, line: &str, row: &mut Row) -> bool {
        let Ok(serde_json::Value::Object(o)) = serde_json::from_str::<serde_json::Value>(line) else { return false };
        let bins = self.kind == Kind::Bins;
        if self.kind == Kind::Sec {
            // {"sec","ops","ns","buckets"}: one line per second (the 100 ms "bin" lines are skipped).
            if o.contains_key("bin") {
                return false;
            }
            let Some(sec) = o.get("sec").and_then(|v| v.as_f64()).and_then(finite) else { return false };
            row.t = sec + 0.5;
            let ops = o.get("ops").and_then(as_num);
            let ns = o.get("ns").and_then(as_num);
            if let Some(ops) = ops {
                row.nums.push(("ops".into(), ops));
            }
            if let (Some(ops), Some(ns)) = (ops, ns) {
                if ops > 0.0 {
                    row.nums.push(("lat_mean_us".into(), ns / ops / 1000.0));
                }
            }
            if let Some(ns) = ns {
                row.nums.push(("inflight".into(), ns / 1e9));
            }
            // The second's latency histogram: [[bucket, count], ...] on the 8-per-octave grid, one field per bucket.
            push_buckets(&o, "buckets", "bucket", row);
            // A mixed row's read and write parts (format 2): the same three fields for each direction.
            for (tag, ops_k, ns_k, buckets_k) in [("r", "ops_r", "ns_r", "buckets_r"), ("w", "ops_w", "ns_w", "buckets_w")] {
                let ops = o.get(ops_k).and_then(as_num);
                if let Some(ops) = ops {
                    row.nums.push((format!("ops_{tag}"), ops));
                }
                if let (Some(ops), Some(ns)) = (ops, o.get(ns_k).and_then(as_num)) {
                    if ops > 0.0 {
                        row.nums.push((format!("lat_mean_{tag}_us"), ns / ops / 1000.0));
                    }
                }
                push_buckets(&o, buckets_k, &format!("bucket_{tag}"), row);
            }
            return true;
        }
        if bins && o.contains_key("sec") && !o.contains_key("bin") {
            return false; // a one-second latency line, not a 100 ms bin
        }
        let t = match o.get("t_s").and_then(as_num) {
            Some(t) => t,
            None if bins => match o.get("bin").and_then(|b| b.as_f64()).and_then(finite) {
                Some(b) => b * self.bin_s,
                None => return false,
            },
            None => return false,
        };
        row.t = t;
        for (k, v) in o.iter() {
            if k == "t_s" || k == "at_ms" || (bins && k == "bin") {
                continue;
            }
            if let Some(n) = as_num(v) {
                row.nums.push((k.clone(), n));
            } else if let serde_json::Value::String(s) = v {
                if !s.is_empty() {
                    row.texts.push((k.clone(), s.clone()));
                }
            }
        }
        if bins {
            let get = |n: &str| row.nums.iter().find(|(k, _)| k == n).map(|(_, v)| *v);
            let (b, o) = (get("bytes"), get("ops"));
            if let Some(b) = b {
                row.nums.push(("mbps".into(), b / 1e6 / self.bin_s));
            }
            if let Some(o) = o {
                row.nums.push(("iops".into(), o / self.bin_s));
            }
        }
        true
    }
    fn parse_csv(&mut self, line: &str, row: &mut Row) -> bool {
        let cells = split_csv(line);
        if self.header.is_empty() {
            self.t_col = cells.iter().position(|c| c.trim() == "t_s").unwrap_or(0);
            self.header = cells.into_iter().map(|c| c.trim().to_string()).collect();
            return false;
        }
        let Some(t) = cells.get(self.t_col).and_then(|c| c.trim().parse::<f64>().ok()).and_then(finite) else { return false };
        row.t = t;
        for (i, c) in cells.iter().enumerate() {
            if i == self.t_col || i >= self.header.len() {
                continue;
            }
            let c = c.trim();
            if c.is_empty() {
                continue;
            }
            match c.parse::<f64>().ok().and_then(finite) {
                Some(n) => row.nums.push((self.header[i].clone(), n)),
                None => row.texts.push((self.header[i].clone(), c.to_string())),
            }
        }
        true
    }
}

/// Splits one CSV line (double quotes allowed around a cell, `""` inside is a quote).
fn split_csv(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut q = false;
    let mut it = line.chars().peekable();
    while let Some(c) = it.next() {
        match (c, q) {
            ('"', true) if it.peek() == Some(&'"') => {
                cur.push('"');
                it.next();
            }
            ('"', _) => q = !q,
            (',', false) => out.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    out.push(cur);
    out
}

/// Reads the next line (without the newline) into `buf`; a line longer than `MAX_LINE` is skipped to its end and
/// reported as `Some(false)`. `None` at end of file.
fn next_line<R: BufRead>(r: &mut R, buf: &mut Vec<u8>) -> std::io::Result<Option<bool>> {
    buf.clear();
    let n = r.by_ref().take(MAX_LINE as u64 + 1).read_until(b'\n', buf)?;
    if n == 0 {
        return Ok(None);
    }
    if buf.last() == Some(&b'\n') {
        return Ok(Some(true));
    }
    if buf.len() > MAX_LINE {
        // Skip the rest of this long line without keeping it.
        loop {
            let (done, used) = {
                let avail = r.fill_buf()?;
                if avail.is_empty() {
                    (true, 0)
                } else if let Some(p) = avail.iter().position(|b| *b == b'\n') {
                    (true, p + 1)
                } else {
                    (false, avail.len())
                }
            };
            r.consume(used);
            if done {
                break;
            }
        }
        buf.clear();
        return Ok(Some(false));
    }
    Ok(Some(true)) // last line without a newline
}

fn scan(path: &Path, kind: Kind, bin_s: f64, mut f: impl FnMut(&Row)) -> Result<(), String> {
    let file = std::fs::File::open(path).map_err(|e| format!("cannot open the series file: {e}"))?;
    let mut r = BufReader::with_capacity(256 * 1024, file);
    let mut p = Parser::new(kind, bin_s);
    let mut buf = Vec::new();
    let mut row = Row::default();
    loop {
        match next_line(&mut r, &mut buf).map_err(|e| format!("reading the series file failed: {e}"))? {
            None => break,
            Some(false) => continue,
            Some(true) => {
                if p.parse(&buf, &mut row) {
                    f(&row);
                }
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct Acc {
    min: f64,
    max: f64,
    sum: f64,
    n: u32,
}
const EMPTY: Acc = Acc { min: f64::INFINITY, max: f64::NEG_INFINITY, sum: 0.0, n: 0 };

/// Reads `path` as a series of the kind its name says. `name` is only echoed in the response.
pub fn read_series(path: &Path, name: &str, from_s: Option<f64>, to_s: Option<f64>, max_points: Option<usize>, bin_s: f64, lines: Option<&str>) -> Result<SeriesResponse, String> {
    let mut kind = kind_of(name).ok_or("only .jsonl and .csv series files can be read")?;
    match lines {
        None | Some("") | Some("bins") => {}
        Some("sec") if kind == Kind::Bins => kind = Kind::Sec,
        Some("sec") => return Err("lines=sec needs a .bins.jsonl file".into()),
        Some(_) => return Err("lines must be \"bins\" or \"sec\"".into()),
    }
    let from = from_s.filter(|v| v.is_finite()).unwrap_or(f64::NEG_INFINITY);
    let to = to_s.filter(|v| v.is_finite()).unwrap_or(f64::INFINITY);
    let in_window = |t: f64| t >= from && t <= to;
    let want = max_points.unwrap_or(DEFAULT_POINTS).max(1);

    // Pass 1: counts and field names (over the whole file, so the set does not change with the window).
    let (mut total, mut window) = (0usize, 0usize);
    let mut names: Vec<String> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    if kind == Kind::Sec {
        for n in ["ops", "lat_mean_us", "inflight"] {
            index.insert(n.into(), names.len());
            names.push(n.into());
        }
    }
    scan(path, kind, bin_s, |row| {
        total += 1;
        if in_window(row.t) {
            window += 1;
        }
        for (k, _) in &row.nums {
            if !index.contains_key(k) {
                index.insert(k.clone(), names.len());
                names.push(k.clone());
            }
        }
    })?;
    let mut resp = SeriesResponse { file: name.to_string(), kind: kind.name().into(), t_s: vec![], per_bucket: vec![], total_samples: total, window_samples: window, fields: vec![], notes: vec![] };
    if window == 0 {
        resp.fields = names.into_iter().map(|name| SeriesField { name, min: vec![], max: vec![], mean: vec![] }).collect();
        return Ok(resp);
    }
    // Samples per bucket (the last bucket may hold fewer).
    let size = window.div_ceil(want);
    let nb = window.div_ceil(size);
    let nf = names.len();
    let mut acc = vec![EMPTY; nb * nf];
    let mut counts = vec![0usize; nb];
    let mut t_first = vec![f64::NAN; nb];
    let mut t_last = vec![f64::NAN; nb];
    let mut last_text: HashMap<String, String> = HashMap::new();
    let mut k = 0usize;
    let mut seen = 0usize;
    // Pass 2: fill the buckets. The file may have grown between the passes (a live run): extra samples are ignored.
    scan(path, kind, bin_s, |row| {
        // The last second line of a pass is partial: its duration is unknown, so its in-flight figure is left out.
        let partial = kind == Kind::Sec && seen + 1 == total;
        seen += 1;
        if !in_window(row.t) || k >= window {
            return;
        }
        let b = k / size;
        k += 1;
        counts[b] += 1;
        if t_first[b].is_nan() {
            t_first[b] = row.t;
        }
        t_last[b] = row.t;
        if partial {
            resp.notes.push(SeriesNote { i: b, field: "inflight".into(), text: "partial last second".into() });
        }
        for (name, v) in &row.nums {
            if partial && name == "inflight" {
                continue;
            }
            if let Some(&fi) = index.get(name) {
                let a = &mut acc[b * nf + fi];
                a.min = a.min.min(*v);
                a.max = a.max.max(*v);
                a.sum += *v;
                a.n += 1;
            }
        }
        for (name, text) in &row.texts {
            if last_text.get(name) != Some(text) {
                last_text.insert(name.clone(), text.clone());
                resp.notes.push(SeriesNote { i: b, field: name.clone(), text: text.clone() });
            }
        }
    })?;
    // A file that shrank between the passes leaves empty tail buckets: drop them.
    let nb = counts.iter().rposition(|c| *c > 0).map_or(0, |i| i + 1);
    resp.t_s = (0..nb).map(|b| (t_first[b] + t_last[b]) / 2.0).collect();
    resp.per_bucket = counts[..nb].to_vec();
    resp.window_samples = counts[..nb].iter().sum();
    resp.fields = names
        .into_iter()
        .enumerate()
        .map(|(fi, name)| {
            let cell = |b: usize| acc[b * nf + fi];
            SeriesField {
                name,
                min: (0..nb).map(|b| Some(cell(b)).filter(|a| a.n > 0).map(|a| a.min)).collect(),
                max: (0..nb).map(|b| Some(cell(b)).filter(|a| a.n > 0).map(|a| a.max)).collect(),
                mean: (0..nb).map(|b| Some(cell(b)).filter(|a| a.n > 0).map(|a| a.sum / a.n as f64)).collect(),
            }
        })
        .collect();
    Ok(resp)
}

/// The command bodies, shared by the desktop app (`lib.rs`).
pub fn read_in_dir(dir: &Path, file: &str, from_s: Option<f64>, to_s: Option<f64>, max_points: Option<usize>, lines: Option<&str>) -> Result<SeriesResponse, String> {
    let p = resolve_in_dir(dir, file)?;
    read_series(&p, file, from_s, to_s, max_points, BIN_S, lines)
}
pub fn read_path(path: &str, from_s: Option<f64>, to_s: Option<f64>, max_points: Option<usize>, lines: Option<&str>) -> Result<SeriesResponse, String> {
    let p = check_path(path)?;
    let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_string();
    read_series(&p, &name, from_s, to_s, max_points, BIN_S, lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(tag: &str) -> PathBuf {
        let d = crate::bench::test_root().join(format!("mapio-series-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }
    fn field<'a>(r: &'a SeriesResponse, n: &str) -> &'a SeriesField {
        r.fields.iter().find(|f| f.name == n).unwrap_or_else(|| panic!("no field {n}"))
    }

    #[test]
    fn telemetry_buckets_min_max_mean_window_and_gaps() {
        let d = dir("tel");
        let lines = [
            r#"{"t_s":0.0,"at_ms":1,"temp_c":30.0,"data_units_read":"1000"}"#,
            r#"{"t_s":1.0,"temp_c":40.0,"data_units_read":"2000"}"#,
            r#"{"t_s":2.0,"data_units_read":3000,"read_error":"busy"}"#,
            r#"{"t_s":3.0,"temp_c":50.0,"read_error":"busy"}"#,
            "not json",
            r#"{"t_s":4.0,"temp_c":60.0,"read_error":"ok"}"#,
            r#"{"t_s":5.0,"temp_c":70.0"#, // half line of a live run
        ];
        std::fs::write(d.join("1-row00-try1.jsonl"), lines.join("\n")).unwrap();
        let r = read_in_dir(&d, "1-row00-try1.jsonl", None, None, Some(2), None).unwrap();
        assert_eq!(r.kind, "telemetry");
        assert_eq!(r.total_samples, 5);
        assert_eq!(r.window_samples, 5);
        assert_eq!(r.per_bucket, vec![3, 2]);
        assert_eq!(r.t_s, vec![1.0, 3.5]);
        let t = field(&r, "temp_c");
        assert_eq!(t.min, vec![Some(30.0), Some(50.0)]);
        assert_eq!(t.max, vec![Some(40.0), Some(60.0)]);
        assert_eq!(t.mean, vec![Some(35.0), Some(55.0)]); // sample 2 has no temp_c: a gap, not 0
        let c = field(&r, "data_units_read"); // decimal strings parse as numbers
        assert_eq!(c.min, vec![Some(1000.0), None]);
        assert_eq!(c.max, vec![Some(3000.0), None]);
        assert!(r.fields.iter().all(|f| f.name != "at_ms" && f.name != "t_s" && f.name != "read_error"));
        // Text goes to notes once per change, with the bucket it first appears in.
        assert_eq!(r.notes, vec![SeriesNote { i: 0, field: "read_error".into(), text: "busy".into() }, SeriesNote { i: 1, field: "read_error".into(), text: "ok".into() }]);
        // Window 1..=3 at full detail.
        let w = read_in_dir(&d, "1-row00-try1.jsonl", Some(1.0), Some(3.0), None, None).unwrap();
        assert_eq!((w.total_samples, w.window_samples), (5, 3));
        assert_eq!(w.per_bucket, vec![1, 1, 1]);
        assert_eq!(w.t_s, vec![1.0, 2.0, 3.0]);
        assert_eq!(field(&w, "temp_c").mean, vec![Some(40.0), None, Some(50.0)]);
        // An empty window answers with no buckets but the totals.
        let e = read_in_dir(&d, "1-row00-try1.jsonl", Some(100.0), None, None, None).unwrap();
        assert_eq!((e.total_samples, e.window_samples, e.t_s.len()), (5, 0, 0));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn bins_get_mbps_and_iops_per_second_of_bin() {
        let d = dir("bins");
        let lines = [
            r#"{"bin":0,"bytes":100000000,"ops":1000,"sys_cpu":10.0}"#,
            r#"{"bin":1,"bytes":200000000,"ops":3000,"sys_cpu":null}"#,
            r#"{"bin":2,"bytes":300000000,"ops":5000}"#,
        ];
        std::fs::write(d.join("1-0-row.bins.jsonl"), lines.join("\n")).unwrap();
        let r = read_in_dir(&d, "1-0-row.bins.jsonl", None, None, Some(10), None).unwrap();
        assert_eq!(r.kind, "bins");
        assert_eq!(r.per_bucket, vec![1, 1, 1]);
        for (got, want) in r.t_s.iter().zip([0.0, 0.1, 0.2]) {
            assert!((got - want).abs() < 1e-9);
        }
        assert_eq!(field(&r, "mbps").mean, vec![Some(1000.0), Some(2000.0), Some(3000.0)]);
        assert_eq!(field(&r, "iops").mean, vec![Some(10000.0), Some(30000.0), Some(50000.0)]);
        assert_eq!(field(&r, "bytes").max[2], Some(300000000.0));
        assert_eq!(field(&r, "sys_cpu").mean, vec![Some(10.0), None, None]);
        // Merged into one bucket: min/max/mean over the three bins.
        let m = read_in_dir(&d, "1-0-row.bins.jsonl", None, None, Some(1), None).unwrap();
        assert_eq!(m.per_bucket, vec![3]);
        assert_eq!(field(&m, "mbps").min, vec![Some(1000.0)]);
        assert_eq!(field(&m, "mbps").max, vec![Some(3000.0)]);
        assert_eq!(field(&m, "mbps").mean, vec![Some(2000.0)]);
        // A window in seconds: bins 1 and 2 are at 0.1 and 0.2 s.
        let w = read_in_dir(&d, "1-0-row.bins.jsonl", Some(0.15), Some(1.0), None, None).unwrap();
        assert_eq!((w.total_samples, w.window_samples), (3, 1));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn csv_empty_cells_are_gaps_and_text_goes_to_notes() {
        let d = dir("csv");
        let text = "t_s,phase,mbps,temp_c,note\n1.0,write,300,28,\n2.0,write,,29,\"hot, very\"\n3.0,read,500,,\n4.0,read,600,31,\n";
        std::fs::write(d.join("persec.csv"), text).unwrap();
        let r = read_in_dir(&d, "persec.csv", None, None, Some(2), None).unwrap();
        assert_eq!(r.kind, "csv");
        assert_eq!((r.total_samples, r.per_bucket.clone()), (4, vec![2, 2]));
        assert_eq!(field(&r, "mbps").mean, vec![Some(300.0), Some(550.0)]);
        assert_eq!(field(&r, "temp_c").mean, vec![Some(28.5), Some(31.0)]);
        assert!(r.fields.iter().all(|f| f.name != "phase" && f.name != "note" && f.name != "t_s"));
        let phase: Vec<_> = r.notes.iter().filter(|n| n.field == "phase").map(|n| (n.i, n.text.as_str())).collect();
        assert_eq!(phase, vec![(0, "write"), (1, "read")]);
        assert!(r.notes.iter().any(|n| n.field == "note" && n.text == "hot, very" && n.i == 0));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn bad_names_are_refused_and_good_ones_resolve_inside_the_folder() {
        let d = dir("names");
        std::fs::write(d.join("ok.jsonl"), "{\"t_s\":0}\n").unwrap();
        std::fs::write(d.join("ok.csv"), "t_s\n0\n").unwrap();
        std::fs::write(d.join("x.json"), "{}").unwrap();
        std::fs::create_dir(d.join("sub.jsonl")).unwrap();
        for bad in ["", "..", "../ok.jsonl", "a/../ok.jsonl", "sub/ok.jsonl", "sub\\ok.jsonl", "C:ok.jsonl", "C:\\ok.jsonl", "\\\\srv\\s\\ok.jsonl", "/etc/passwd.csv", "ok.jsonl\0", "x.json", "ok.txt", "sub.jsonl", "missing.jsonl", "ok..jsonl"] {
            assert!(resolve_in_dir(&d, bad).is_err(), "{bad:?} must be refused");
        }
        assert_eq!(resolve_in_dir(&d, "ok.jsonl").unwrap(), d.join("ok.jsonl"));
        assert_eq!(resolve_in_dir(&d, "ok.csv").unwrap(), d.join("ok.csv"));
        // The explicit-path form: absolute, no .., right extension.
        assert!(check_path("ok.jsonl").is_err());
        assert!(check_path(d.join("..").join("ok.jsonl").to_str().unwrap()).is_err());
        assert!(check_path(d.join("x.json").to_str().unwrap()).is_err());
        assert!(check_path(d.join("ok.csv").to_str().unwrap()).is_ok());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn mixed_bins_files_split_into_100ms_bins_and_one_second_lines() {
        let d = dir("mixed");
        let lines = [
            r#"{"bin":0,"bytes":100000000,"ops":1000,"sys_cpu":1.0}"#,
            r#"{"sec":0,"ops":2000,"ns":4000000000,"buckets":[[1,2]]}"#,
            r#"{"bin":1,"bytes":100000000,"ops":1000,"sys_cpu":1.0}"#,
            r#"{"sec":1,"ops":500,"ns":1000000000,"buckets":[]}"#,
        ];
        std::fs::write(d.join("m.bins.jsonl"), lines.join("\n")).unwrap();
        let b = read_in_dir(&d, "m.bins.jsonl", None, None, None, None).unwrap();
        assert_eq!((b.kind.as_str(), b.total_samples), ("bins", 2));
        assert_eq!(field(&b, "ops").mean, vec![Some(1000.0), Some(1000.0)]);
        let s = read_in_dir(&d, "m.bins.jsonl", None, None, None, Some("sec")).unwrap();
        assert_eq!((s.kind.as_str(), s.total_samples), ("sec", 2));
        assert_eq!(s.t_s, vec![0.5, 1.5]);
        assert_eq!(field(&s, "ops").mean, vec![Some(2000.0), Some(500.0)]);
        assert_eq!(field(&s, "lat_mean_us").mean, vec![Some(2000.0), Some(2000.0)]);
        assert_eq!(field(&s, "inflight").mean, vec![Some(4.0), None], "the last second is partial");
        assert_eq!(field(&s, "bucket_1").mean, vec![Some(2.0), None], "each second's histogram bucket is a field");
        assert_eq!(s.notes, vec![SeriesNote { i: 1, field: "inflight".into(), text: "partial last second".into() }]);
        assert!(read_in_dir(&d, "m.bins.jsonl", None, None, None, Some("x")).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_mixed_second_reads_its_read_and_write_fields() {
        let Some(d) = super::super::scratch_dir("series_sec_rw") else { return };
        std::fs::create_dir_all(&d).unwrap();
        // Second 0: 4 reads (bucket 3, 400 ns total) and 6 writes (bucket 5, 600 ns total). Second 1 is a read-only second.
        let lines = [
            r#"{"sec":0,"ops":10,"ns":1000,"buckets":[[3,4],[5,6]],"ops_r":4,"ns_r":400,"buckets_r":[[3,4]],"ops_w":6,"ns_w":600,"buckets_w":[[5,6]]}"#,
            r#"{"sec":1,"ops":2,"ns":200,"buckets":[[3,2]],"ops_r":2,"ns_r":200,"buckets_r":[[3,2]],"ops_w":0,"ns_w":0,"buckets_w":[]}"#,
        ];
        std::fs::write(d.join("rw.bins.jsonl"), lines.join("\n")).unwrap();
        let s = read_in_dir(&d, "rw.bins.jsonl", None, None, None, Some("sec")).unwrap();
        assert_eq!(field(&s, "ops").mean, vec![Some(10.0), Some(2.0)], "the combined fields stay");
        assert_eq!(field(&s, "ops_r").mean, vec![Some(4.0), Some(2.0)]);
        assert_eq!(field(&s, "ops_w").mean, vec![Some(6.0), Some(0.0)]);
        assert_eq!(field(&s, "lat_mean_r_us").mean, vec![Some(0.1), Some(0.1)], "ns_r / ops_r, in us");
        assert_eq!(field(&s, "lat_mean_w_us").mean, vec![Some(0.1), None], "no writes in second 1");
        assert_eq!(field(&s, "bucket_r_3").mean, vec![Some(4.0), Some(2.0)]);
        assert_eq!(field(&s, "bucket_w_5").mean, vec![Some(6.0), None]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_real_fixture_has_301_bins_and_31_second_lines() {
        let f = Path::new(env!("CARGO_MANIFEST_DIR")).join("../scripts/checks/fixtures/persec");
        let n = "1796177667088-0-telemetry_4K_QD32_read.bins.jsonl";
        assert!(f.join(n).is_file(), "the fixture is part of the repo");
        let b = read_in_dir(&f, n, None, None, Some(50), None).unwrap();
        assert_eq!((b.kind.as_str(), b.total_samples), ("bins", 301));
        let s = read_in_dir(&f, n, None, None, None, Some("sec")).unwrap();
        assert_eq!((s.kind.as_str(), s.total_samples), ("sec", 31));
        assert_eq!(s.t_s[0], 0.5);
        let inflight = &field(&s, "inflight").mean;
        assert!(inflight[29].is_some() && inflight[30].is_none());
        assert!(s.notes.iter().any(|n| n.text == "partial last second" && n.i == 30));
    }

    #[test]
    fn an_over_long_line_is_skipped_not_loaded() {
        let d = dir("long");
        let mut s = String::from("{\"t_s\":0,\"v\":1}\n");
        s.push_str(&"x".repeat(MAX_LINE + 10));
        s.push_str("\n{\"t_s\":1,\"v\":3}\n");
        std::fs::write(d.join("a.jsonl"), s).unwrap();
        let r = read_in_dir(&d, "a.jsonl", None, None, None, None).unwrap();
        assert_eq!(r.total_samples, 2);
        assert_eq!(field(&r, "v").mean, vec![Some(1.0), Some(3.0)]);
        let _ = std::fs::remove_dir_all(&d);
    }

}
