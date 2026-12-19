//! The run's series CSV, streamed: one row per series point of every pass, read from the pass's 100 ms series file
//! (`.bins.jsonl`) line by line when it has one, else from the series kept in the record. Nothing is gathered in memory,
//! so a pass of any length exports whole (a week of 100 ms bins is about 6 million rows).
//!
//! Columns: test, pass, warmup, t_ms, bytes_per_s, iops, source ("file": every 100 ms bin; "inline": the record's own
//! series, an overview with coarser points on very long passes). Text cells follow the app's CSV rules (src/exportCsv.ts):
//! RFC 4180 quoting, a leading apostrophe on a cell a spreadsheet would run as a formula, UTF-8 byte-order mark, CRLF.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use super::{BenchRun, PassDetail, BINS_PER_S};

pub const HEADERS: [&str; 7] = ["test", "pass", "warmup", "t_ms", "bytes_per_s", "iops", "source"];

/// One text cell, as `esc` in src/exportCsv.ts.
fn cell(s: &str) -> String {
    // As the app's number test: one optional sign, then digits (thousands commas allowed) or a leading dot.
    let body = s.strip_prefix(['+', '-']).unwrap_or(s);
    let is_number = body.starts_with(|c: char| c.is_ascii_digit() || c == '.') && body.replace(',', "").parse::<f64>().is_ok_and(f64::is_finite);
    let mut v = s.to_string();
    if s.starts_with(['=', '+', '-', '@', '＠', '\t', '\r']) && !is_number {
        v.insert(0, '\'');
    }
    if v.contains(['"', ',', '\r', '\n']) {
        format!("\"{}\"", v.replace('"', "\"\""))
    } else {
        v
    }
}

/// Where a pass's series file is: its own folder when the engine saved it elsewhere, else the run's series folder.
fn file_path(p: &PassDetail, series_dir: Option<&Path>) -> Option<PathBuf> {
    let name = p.series_file.as_deref()?;
    // A bare name only: the record is data, never a path to follow out of its folder.
    if name.is_empty() || name.contains(['/', '\\']) || name.contains("..") {
        return None;
    }
    match p.series_file_dir.as_deref() {
        Some(d) => Some(Path::new(d).join(name)),
        None => series_dir.map(|d| d.join(name)),
    }
}

fn num(v: f64) -> String {
    if v.is_finite() { format!("{v}") } else { String::new() }
}

/// Writes the rows of one pass from its series file; returns the rows written, or Err when the file cannot be read
/// (the caller then uses the inline series).
fn file_rows(path: &Path, prefix: &str, out: &mut impl Write) -> std::io::Result<u64> {
    let f = std::fs::File::open(path)?;
    let bin_ms = 1000 / BINS_PER_S;
    let per_s = BINS_PER_S as f64;
    let mut n = 0u64;
    for line in std::io::BufReader::with_capacity(1 << 20, f).lines() {
        let line = line?;
        if !line.starts_with("{\"bin\"") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else { continue };
        let Some(bin) = v.get("bin").and_then(|b| b.as_u64()) else { continue };
        let bytes = v.get("bytes").and_then(|b| b.as_f64()).unwrap_or(0.0);
        let iops = v.get("ops").and_then(|o| o.as_f64()).map(|o| num(o * per_s)).unwrap_or_default();
        write!(out, "{prefix},{},{},{iops},file\r\n", bin * bin_ms, num(bytes * per_s))?;
        n += 1;
    }
    Ok(n)
}

/// Writes the whole CSV for `run` to `out`. `series_dir` is the run's series folder (`bench_store::telemetry_dir`).
/// Returns the data rows written.
pub fn write_csv(run: &BenchRun, series_dir: Option<&Path>, out: &mut impl Write) -> std::io::Result<u64> {
    out.write_all("\u{FEFF}".as_bytes())?;
    out.write_all(HEADERS.join(",").as_bytes())?;
    out.write_all(b"\r\n")?;
    let mut rows = 0u64;
    for r in &run.results {
        for (i, p) in r.pass_detail.iter().enumerate() {
            let prefix = format!("{},{i},{}", cell(&r.name), if p.warmup { "yes" } else { "no" });
            if let Some(path) = file_path(p, series_dir) {
                // A file that cannot be opened falls back to the inline series; one that fails part way keeps what it wrote.
                match std::fs::metadata(&path) {
                    Ok(m) if m.is_file() => {
                        rows += file_rows(&path, &prefix, out)?;
                        continue;
                    }
                    _ => {}
                }
            }
            let step = if p.series_ms == 0 { 1000 / BINS_PER_S } else { p.series_ms };
            for (k, v) in p.series.iter().enumerate() {
                let iops = p.series_ops.get(k).map(|o| num(*o as f64 * 1000.0 / step as f64)).unwrap_or_default();
                write!(out, "{prefix},{},{},{iops},inline\r\n", k as u64 * step, num(*v))?;
                rows += 1;
            }
        }
    }
    out.flush()?;
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench::TestResult;

    fn pass(series: Vec<f64>, ms: u64, file: Option<&str>) -> PassDetail {
        PassDetail { series, series_ms: ms, series_file: file.map(String::from), ..Default::default() }
    }

    #[test]
    fn a_pass_with_a_file_exports_every_bin_and_one_without_its_inline_series() {
        let dir = std::env::temp_dir().join(format!("mapio-series-csv-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.bins.jsonl"), "{\"bin\":0,\"bytes\":100000,\"ops\":25}\n{\"sec\":0,\"ops\":1,\"ns\":1,\"buckets\":[[1,1]]}\n{\"bin\":1,\"bytes\":200000,\"ops\":50,\"sys_cpu\":3.5}\n").unwrap();
        let mut with_ops = pass(vec![7e6], 100, None);
        with_ops.series_ops = vec![10];
        let r = TestResult {
            name: "=SUM(A1), \"x\"".into(),
            pass_detail: vec![pass(vec![1.0, 2.0], 1000, Some("a.bins.jsonl")), with_ops, pass(vec![9.0], 100, Some("missing.bins.jsonl"))],
            ..Default::default()
        };
        let run = BenchRun { results: vec![r], ..Default::default() };
        let mut out = Vec::new();
        let rows = write_csv(&run, Some(&dir), &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        let lines: Vec<&str> = text.trim_start_matches('\u{FEFF}').split("\r\n").filter(|l| !l.is_empty()).collect();
        assert_eq!(lines[0], "test,pass,warmup,t_ms,bytes_per_s,iops,source");
        let name = "\"'=SUM(A1), \"\"x\"\"\"";
        assert_eq!(lines[1], format!("{name},0,no,0,1000000,250,file"), "a bin of 100,000 bytes is 1,000,000 bytes/s");
        assert_eq!(lines[2], format!("{name},0,no,100,2000000,500,file"), "second lines are skipped, every bin is kept");
        assert_eq!(lines[3], format!("{name},1,no,0,7000000,100,inline"), "no file: the inline series and its completions");
        assert_eq!(lines[4], format!("{name},2,no,0,9,,inline"), "a file that is gone falls back to the inline series");
        assert_eq!(rows, 4);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_name_with_a_path_is_never_followed() {
        let p = pass(vec![], 100, Some("../outside.bins.jsonl"));
        assert!(file_path(&p, Some(Path::new("/tmp"))).is_none());
        let mut q = pass(vec![], 100, Some("x.bins.jsonl"));
        q.series_file_dir = Some("/home/u/.local/share/com.eyesonflash.mapio/series".into());
        assert_eq!(file_path(&q, None), Some(PathBuf::from("/home/u/.local/share/com.eyesonflash.mapio/series/x.bins.jsonl")));
    }

    #[test]
    fn cells_follow_the_app_csv_rules() {
        assert_eq!(cell("plain"), "plain");
        assert_eq!(cell("-12.50"), "-12.50", "a number is not a formula");
        assert_eq!(cell("@cmd"), "'@cmd");
        assert_eq!(cell("a,b"), "\"a,b\"");
    }
}
