//! External engines: fio, DiskSpd and elbencho run one row on the same test file that MapIO prepared, as a separate
//! process. MapIO builds each command line from the typed row (no shell, no free-form arguments), parses the tool's own
//! output into a `TestResult` with the engine named and the flag `external_tool`, and never substitutes its own loop.
//!
//! Command lines follow docs/COMPARISON-TOOLS-PLAN.md "Must set": fio `--direct=1`, batch flags equal to QD above QD 1,
//! `--output-format=json+`, no `--refill_buffers`; DiskSpd `-L -D1000 -Rxml` with `-Su` (no write-through) or `-Sh`
//! (write-through), random alignment `-r4096`; elbencho `--direct` and `--csvfile`.
//!
//! The parsers read the formats the tools document. fio's JSON is checked against a real `json+` file; DiskSpd's XML
//! element names come from its results writer (XmlResultParser) and elbencho's CSV columns from its documented field list.
//! Both are checked on hand-written fixtures only (no tool output of those two was captured on this PC).

use super::engines::Tool;
use super::{TestResult, TestSpec, Traffic};
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Windows CreateProcess flag: the child runs without a console window (winbase.h).
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Set on every result an external tool produced: the numbers are that tool's, not MapIO's loop.
pub(super) const FLAG_EXTERNAL_TOOL: &str = "external_tool";

/// Longest output read from a tool (the whole stream, bounded).
const MAX_OUTPUT: u64 = 64 << 20;
/// Time allowed past the test length before a tool is killed.
const GRACE: Duration = Duration::from_secs(300);
const MIB: f64 = 1_048_576.0;

/// One row to hand to an external tool.
pub(super) struct Row<'a> {
    pub(super) tool: Tool,
    /// fio's `--ioengine` (fio only).
    pub(super) fio_engine: Option<&'static str>,
    /// The engine name saved in the result (`engines::ENGINES`).
    pub(super) engine_name: &'static str,
    pub(super) program: &'a Path,
    /// The test file MapIO prepared; the tool reads and writes it, never another path.
    pub(super) file: &'a Path,
    /// Where elbencho writes its end-of-run CSV (a file in the run's scratch folder, removed after reading).
    pub(super) scratch: &'a Path,
    pub(super) spec: &'a TestSpec,
    pub(super) size: u64,
    pub(super) secs: u64,
    pub(super) ramp: u64,
    pub(super) write_through: bool,
}

fn qd_of(spec: &TestSpec) -> u32 {
    spec.qd.max(1)
}

fn threads_of(spec: &TestSpec) -> u32 {
    spec.threads.max(1)
}

fn rw_of(spec: &TestSpec) -> &'static str {
    match (spec.read_pct, spec.seq) {
        (100, true) => "read",
        (100, false) => "randread",
        (0, true) => "write",
        (0, false) => "randwrite",
        (_, true) => "rw",
        (_, false) => "randrw",
    }
}

/// The filename fio takes: fio splits its filename list on colons, so a drive letter's colon is escaped.
pub(crate) fn fio_filename(path: &Path) -> String {
    path.display().to_string().replace(':', "\\:")
}

/// fio command line for one row (fio 3.43 options; see the module note).
pub(super) fn fio_args(r: &Row) -> Vec<String> {
    let s = r.spec;
    let qd = qd_of(s);
    let mut a = vec![
        "--name=mapio".to_string(),
        format!("--ioengine={}", r.fio_engine.unwrap_or("sync")),
        format!("--filename={}", fio_filename(r.file)),
        format!("--size={}", r.size),
        format!("--rw={}", rw_of(s)),
        format!("--bs={}", s.bs),
        format!("--iodepth={qd}"),
        format!("--numjobs={}", threads_of(s)),
        "--direct=1".to_string(),
        "--thread".to_string(),
        "--group_reporting".to_string(),
        "--randrepeat=0".to_string(),
        "--lat_percentiles=1".to_string(),
        "--time_based".to_string(),
        format!("--runtime={}", r.secs),
        format!("--ramp_time={}", r.ramp),
        "--output-format=json+".to_string(),
    ];
    if s.read_pct > 0 && s.read_pct < 100 {
        a.push(format!("--rwmixread={}", s.read_pct));
    }
    // MapIO's repeating random map is fio's norandommap=1. A no_repeat row is a permutation that visits every block once
    // per pass, which is fio's default random map, so it must not send the flag (it used to send it: the opposite).
    if !s.seq && !s.no_repeat {
        a.push("--norandommap".to_string());
    }
    if qd > 1 {
        // Batch flags equal to QD: without them fio submits one request per call and is CPU-bound near 1.5M IOPS.
        a.push(format!("--iodepth_batch_submit={qd}"));
        a.push(format!("--iodepth_batch_complete_max={qd}"));
    }
    a
}

/// DiskSpd command line for one row. The file is the last argument.
pub(super) fn diskspd_args(r: &Row) -> Vec<String> {
    let s = r.spec;
    let mut a = vec![
        format!("-b{}", s.bs),
        format!("-t{}", threads_of(s)),
        format!("-o{}", qd_of(s)),
        format!("-d{}", r.secs),
        format!("-W{}", r.ramp),
        "-L".to_string(),
        "-D1000".to_string(),
        "-Rxml".to_string(),
        // -Su is the write-through-off setting, -Sh (-Suw) write-through on: the COMPARISON-TOOLS-PLAN rule.
        if r.write_through {
            "-Sh".to_string()
        } else {
            "-Su".to_string()
        },
    ];
    if !s.seq {
        a.push(format!("-r{}", s.align.unwrap_or(4096)));
    }
    if s.read_pct < 100 {
        a.push(format!("-w{}", 100 - s.read_pct));
        // A random write source of the block's size: DiskSpd's own zero buffer would be compressible.
        a.push(format!("-Z{}", s.bs));
    }
    a.push(r.file.display().to_string());
    a
}

/// elbencho command line for one row. Only pure reads and pure writes (checked before the run; see `engines::check_row`).
pub(super) fn elbencho_args(r: &Row) -> Vec<String> {
    let s = r.spec;
    let mut a = vec![
        "--direct".to_string(),
        format!("--iodepth={}", qd_of(s)),
        format!("--threads={}", threads_of(s)),
        format!("--block={}", s.bs),
        format!("--size={}", r.size),
        "--infloop".to_string(),
        format!("--timelimit={}", r.secs),
        "--nolive".to_string(),
        "--lat".to_string(),
        "--latpercent".to_string(),
        "--latpercent9s=3".to_string(),
        format!("--csvfile={}", elbencho_csv(r.scratch).display()),
    ];
    // elbencho refuses io_uring at queue depth 1, where it does plain synchronous I/O.
    #[cfg(target_os = "linux")]
    if qd_of(s) > 1 {
        a.push("--iouring".to_string());
    }
    if !s.seq {
        a.push("--rand".to_string());
    }
    a.push(if s.read_pct == 100 {
        "-r".to_string()
    } else {
        "-w".to_string()
    });
    a.push(r.file.display().to_string());
    a
}

/// The CSV elbencho writes its end results to: a file of its own in the run's scratch folder.
pub(super) fn elbencho_csv(scratch: &Path) -> std::path::PathBuf {
    scratch.join("elbencho-results.csv")
}

fn clear_previous_csv(path: &Path) -> Result<(), String> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!(
            "could not clear elbencho's previous CSV results: {error}"
        )),
    }
}

pub(super) type Outcome = super::result::ExternalPass;

fn fio_bins(section: &serde_json::Value) -> Result<Option<Vec<(u64, u64)>>, String> {
    let Some(bins) = section.pointer("/clat_ns/bins") else { return Ok(None) };
    let bins = bins.as_object().ok_or("Invalid fio completion histogram")?;
    if bins.len() > 65536 { return Err("Too many fio histogram buckets".into()); }
    let mut values = Vec::with_capacity(bins.len());
    let mut samples = 0u64;
    for (key, count) in bins {
        let ns = key.parse::<u64>().map_err(|_| "Invalid fio bucket midpoint")?;
        let n = count.as_u64().ok_or("Invalid fio bucket count")?;
        samples = samples.checked_add(n).ok_or("Overflow in fio histogram")?;
        values.push((ns, n));
    }
    values.sort_unstable();
    if values.windows(2).any(|v| v[0].0 == v[1].0) {
        return Err("Ambiguous fio histogram midpoints".into());
    }
    if section.pointer("/clat_ns/N").and_then(|v| v.as_u64()).is_some_and(|n| n != samples) {
        return Err("Incomplete fio histogram".into());
    }
    Ok(Some(values))
}

fn json_u64(v: &serde_json::Value, key: &str) -> Option<u64> {
    v.get(key).and_then(|x| x.as_u64())
}

fn json_f64(v: &serde_json::Value, key: &str) -> Option<f64> {
    v.get(key).and_then(|x| x.as_f64())
}

fn valid_number(n: f64) -> bool {
    n.is_finite() && n >= 0.0
}

fn fio_percentiles(section: &serde_json::Value) -> Result<Vec<(f64, f64)>, String> {
    let mut values = Vec::new();
    if let Some(pct) = section.pointer("/clat_ns/percentile") {
        for (k, v) in pct.as_object().ok_or("Invalid fio percentiles")? {
            let q = k.parse::<f64>().map_err(|_| "Invalid fio percentile")?;
            let ns = v.as_f64().filter(|n| valid_number(*n)).ok_or("Invalid fio latency")?;
            if !(0.0..=100.0).contains(&q) { return Err("Invalid fio percentile".into()); }
            values.push((q, ns / 1000.0));
        }
        values.sort_by(|a,b| a.0.total_cmp(&b.0));
    }
    Ok(values)
}

/// fio `json+` output (3.43). Group reporting gives one job with a read and a write section.
pub(super) fn parse_fio(json: &str) -> Result<Outcome, String> {
    let v: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("fio's output is not JSON: {e}"))?;
    if v["jobs"].as_array().is_some_and(|jobs| jobs.len() > 1) {
        return Err("Expected a single grouped fio job".into());
    }
    let job = v
        .get("jobs")
        .and_then(|j| j.get(0))
        .ok_or("fio's output has no job")?;
    let error = job
        .get("error")
        .and_then(|e| e.as_i64())
        .ok_or("fio's job has no valid error status")?;
    if error != 0 {
        return Err(format!("fio reported error {error} for its job"));
    }
    let mut o = Outcome {
        version: v
            .get("fio version")
            .and_then(|x| x.as_str())
            .map(str::to_string),
        ..Default::default()
    };
    let (read, write) = (job.get("read"), job.get("write"));
    let read = read.ok_or("fio's job has no read results")?;
    let write = write.ok_or("fio's job has no write results")?;
    o.read_pct_us = fio_percentiles(read)?;
    o.write_pct_us = fio_percentiles(write)?;
    o.user_cpu_pct = json_f64(job, "usr_cpu").filter(|v| valid_number(*v));
    o.system_cpu_pct = json_f64(job, "sys_cpu").filter(|v| valid_number(*v));
    if let Some(depth) = job.get("iodepth_level") {
        for key in ["1", "2", "4", "8", "16", "32", ">=64"] {
            if let Some(p) = json_f64(depth, key).filter(|v| (0.0..=100.0).contains(v)) {
                o.depth_pct.push((key.to_string(), p));
            }
        }
    }
    o.read_clat_ns = fio_bins(read)?;
    o.write_clat_ns = fio_bins(write)?;
    let required_u64 = |section: &serde_json::Value, direction: &str, key: &str| {
        json_u64(section, key)
            .ok_or_else(|| format!("fio's {direction} results have no valid {key}"))
    };
    let required_f64 = |section: &serde_json::Value, direction: &str, key: &str| {
        json_f64(section, key)
            .filter(|value| value.is_finite())
            .ok_or_else(|| format!("fio's {direction} results have no valid {key}"))
    };
    let bytes_r = required_u64(read, "read", "io_bytes")?;
    let bytes_w = required_u64(write, "write", "io_bytes")?;
    let ops_r = required_u64(read, "read", "total_ios")?;
    let ops_w = required_u64(write, "write", "total_ios")?;
    o.bytes_r = Some(bytes_r);
    o.bytes_w = Some(bytes_w);
    o.ops_r = Some(ops_r);
    o.ops_w = Some(ops_w);
    let runtime_ms =
        required_u64(read, "read", "runtime")?.max(required_u64(write, "write", "runtime")?);
    if runtime_ms > 0 {
        o.secs = Some(runtime_ms as f64 / 1000.0);
    }
    let bw_r = required_f64(read, "read", "bw_bytes")?;
    let bw_w = required_f64(write, "write", "bw_bytes")?;
    o.bytes_per_s = Some(bw_r + bw_w);
    let iops_r = required_f64(read, "read", "iops")?;
    let iops_w = required_f64(write, "write", "iops")?;
    o.iops = Some(iops_r + iops_w);
    // Latency: completion latency (`clat_ns`, ns). One direction only: its percentiles. Both: the average is weighted by
    // requests and the percentiles are left out, because fio does not give a combined distribution.
    let only_r = ops_w == 0;
    let only_w = ops_r == 0;
    fn clat(s: &serde_json::Value) -> Option<&serde_json::Value> {
        s.get("clat_ns")
    }
    let ops_total = ops_r
        .checked_add(ops_w)
        .ok_or("fio's read and write operation counts overflow")?;
    if ops_total > 0 {
        let metric = |section, count, field| {
            if count == 0 { Some(0.0) }
            else { clat(section).and_then(|c| json_f64(c, field)).filter(|v| valid_number(*v)) }
        };
        o.lat_avg_us = metric(read, ops_r, "mean").zip(metric(write, ops_w, "mean"))
            .map(|(r, w)| (r * ops_r as f64 + w * ops_w as f64) / ops_total as f64 / 1000.0);
        o.lat_max_us = metric(read, ops_r, "max").zip(metric(write, ops_w, "max"))
            .map(|(r, w)| r.max(w) / 1000.0);
        if only_r { o.pct_us.clone_from(&o.read_pct_us); }
        if only_w { o.pct_us.clone_from(&o.write_pct_us); }
    }
    Ok(o)
}

/// Text between `<tag>` and `</tag>` for every occurrence, in order.
fn tag_values<'a>(s: &'a str, tag: &str) -> Vec<&'a str> {
    let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
    let mut out = Vec::new();
    let mut rest = s;
    while let Some(i) = rest.find(&open) {
        let after = &rest[i + open.len()..];
        let Some(j) = after.find(&close) else { break };
        out.push(after[..j].trim());
        rest = &after[j + close.len()..];
    }
    out
}

fn tag_f64(s: &str, tag: &str) -> Result<Option<f64>, String> {
    match tag_values(s, tag).first() {
        None => Ok(None),
        Some(t) => t
            .parse::<f64>()
            .map(Some)
            .map_err(|_| format!("DiskSpd's <{tag}> is not a number: \"{t}\"")),
    }
}

fn sum_tag_u64(s: &str, tag: &str) -> Result<Option<u64>, String> {
    let vals = tag_values(s, tag);
    if vals.is_empty() {
        return Ok(None);
    }
    let mut sum: u64 = 0;
    for t in vals {
        let n = t
            .parse::<u64>()
            .map_err(|_| format!("DiskSpd's <{tag}> is not a whole number: \"{t}\""))?;
        sum = sum
            .checked_add(n)
            .ok_or_else(|| format!("DiskSpd's <{tag}> values overflow"))?;
    }
    Ok(Some(sum))
}

/// DiskSpd `-Rxml` output. The TimeSpan head (before the first `<Thread>`) carries the test time and the latency
/// buckets (milliseconds); each `<Target>` carries its byte and I/O counts.
#[allow(clippy::field_reassign_with_default)] // set field by field after Default; a literal would hide the layout being set
pub(super) fn parse_diskspd(xml: &str) -> Result<Outcome, String> {
    if let Some(e) = tag_values(xml, "Error").first() {
        return Err(format!("DiskSpd reported an error: {e}"));
    }
    let head_end = xml.find("<Thread>").unwrap_or(xml.len());
    let (head, body) = xml.split_at(head_end);
    let mut o = Outcome::default();
    o.secs = tag_f64(head, "TestTimeSeconds")?;
    o.lat_avg_us = tag_f64(head, "AverageTotalMilliseconds")?.map(|ms| ms * 1000.0);
    for bucket in head.split("<Bucket>").skip(1) {
        let pct_tag: Vec<&str> = tag_values(bucket, "Percentile");
        let Some(p_text) = pct_tag.first().copied() else {
            continue;
        };
        let total = tag_f64(bucket, "TotalMilliseconds")?;
        let p = p_text
            .parse::<f64>()
            .map_err(|_| format!("DiskSpd's <Percentile> is not a number: \"{p_text}\""))?;
        if !(0.0..=100.0).contains(&p) { return Err("DiskSpd percentile out of range".into()); }
        for (tag, dst) in [("ReadMilliseconds", &mut o.read_pct_us), ("WriteMilliseconds", &mut o.write_pct_us)] {
            if let Some(v) = tag_f64(bucket, tag)? {
                if !valid_number(v) { return Err("Invalid DiskSpd direction latency".into()); }
                dst.push((p, v * 1000.0));
            }
        }
        let Some(ms) = total else { continue };
        if !valid_number(ms) { return Err("Invalid DiskSpd latency".into()); }
        if p == 100.0 {
            o.lat_max_us = Some(ms * 1000.0);
        } else {
            o.pct_us.push((p, ms * 1000.0));
        }
    }
    o.bytes_r = sum_tag_u64(body, "ReadBytes")?;
    o.bytes_w = sum_tag_u64(body, "WriteBytes")?;
    o.ops_r = sum_tag_u64(body, "ReadCount")?;
    o.ops_w = sum_tag_u64(body, "WriteCount")?;
    o.secs = o.secs.filter(|s| s.is_finite() && *s > 0.0);
    for (tag, found) in [("TestTimeSeconds", o.secs.is_some()), ("ReadBytes", o.bytes_r.is_some()), ("WriteBytes", o.bytes_w.is_some()), ("ReadCount", o.ops_r.is_some()), ("WriteCount", o.ops_w.is_some())] {
        if !found {
            return Err(format!("DiskSpd gave no result: its output has no usable <{tag}>"));
        }
    }
    if let Some(secs) = o.secs {
        let bytes = o.bytes_r.unwrap_or(0) + o.bytes_w.unwrap_or(0);
        let ops = o.ops_r.unwrap_or(0) + o.ops_w.unwrap_or(0);
        o.bytes_per_s = Some(bytes as f64 / secs);
        o.iops = Some(ops as f64 / secs);
    }
    Ok(o)
}

/// elbencho `--csvfile` output: the row for the phase this run did (READ for a read row, WRITE for a write row),
/// matched by column name. A header without the columns MapIO reads is refused, never guessed.
pub(super) fn parse_elbencho(csv: &str, read: bool) -> Result<Outcome, String> {
    let mut lines = csv.lines().filter(|l| !l.trim().is_empty());
    let header: Vec<&str> = lines
        .next()
        .ok_or("elbencho wrote no CSV results")?
        .split(',')
        .map(str::trim)
        .collect();
    let col = |name: &str| {
        header
            .iter()
            .position(|h| *h == name)
            .ok_or_else(|| format!("unrecognised elbencho CSV: no column \"{name}\""))
    };
    let (c_op, c_time, c_iops, c_mibs, c_mib, c_lat_avg, c_lat_max) = (
        col("operation")?,
        col("time ms [last]")?,
        col("IOPS [last]")?,
        col("MiB/s [last]")?,
        col("MiB [last]")?,
        col("IO lat us [avg]")?,
        col("IO lat us [max]")?,
    );
    let want = if read { "READ" } else { "WRITE" };
    let row: Vec<&str> = lines
        .map(|l| l.split(',').map(str::trim).collect::<Vec<_>>()).rfind(|c| c.get(c_op).is_some_and(|op| op.eq_ignore_ascii_case(want)))
        .ok_or_else(|| format!("elbencho wrote no {want} row"))?;
    let num = |i: usize, name: &str| -> Result<f64, String> {
        row.get(i)
            .ok_or_else(|| format!("elbencho's row has no \"{name}\" value"))?
            .parse::<f64>().ok().filter(|v| valid_number(*v))
            .ok_or_else(|| format!("elbencho's \"{name}\" is not a number"))
    };
    let secs = num(c_time, "time ms [last]")? / 1000.0;
    let mut o = Outcome {
        estimated_ops: true,
        secs: Some(secs),
        ..Default::default()
    };
    o.bytes_per_s = Some(num(c_mibs, "MiB/s [last]")? * MIB);
    o.iops = Some(num(c_iops, "IOPS [last]")?);
    let bytes = (num(c_mib, "MiB [last]")? * MIB).round() as u64;
    if read {
        o.bytes_r = Some(bytes);
        o.ops_r = Some((o.iops.unwrap_or(0.0) * secs).round() as u64);
        o.bytes_w = Some(0);
        o.ops_w = Some(0);
    } else {
        o.bytes_w = Some(bytes);
        o.ops_w = Some((o.iops.unwrap_or(0.0) * secs).round() as u64);
        o.bytes_r = Some(0);
        o.ops_r = Some(0);
    }
    o.lat_avg_us = Some(num(c_lat_avg, "IO lat us [avg]")?);
    o.lat_max_us = Some(num(c_lat_max, "IO lat us [max]")?);
    // Parse every --latpercent column ("IO lat us [N%]") when present; absent columns leave pct_us empty.
    for (i, h) in header.iter().enumerate() {
        let Some(inner) = h.strip_prefix("IO lat us [").and_then(|rest| rest.strip_suffix("%]")) else {
            continue;
        };
        let Ok(q) = inner.trim().parse::<f64>() else { continue };
        if !(0.0..=100.0).contains(&q) { continue; }
        let Some(raw) = row.get(i).map(|s| s.trim()).filter(|s| !s.is_empty()) else { continue };
        if let Ok(us) = raw.parse::<f64>() {
            if valid_number(us) {
                o.pct_us.push((q, us));
            }
        }
    }
    o.pct_us.sort_by(|a, b| a.0.total_cmp(&b.0));
    if let Some(c_ver) = header.iter().position(|h| *h == "version") {
        o.version = row
            .get(c_ver)
            .filter(|v| !v.is_empty())
            .map(|v| v.to_string());
    }
    Ok(o)
}

/// The tool's version from its `--version` (fio, elbencho) or usage (DiskSpd) text, if the text has one.
pub(super) fn version_from_output(tool: Tool, text: &str) -> Option<String> {
    match tool {
        Tool::Fio => text
            .lines()
            .map(str::trim)
            .find(|l| l.starts_with("fio-"))
            .map(str::to_string),
        Tool::DiskSpd => text
            .lines()
            .map(str::trim)
            .find_map(|l| {
                l.strip_prefix("version ")
                    .and_then(|r| r.split_whitespace().next())
            })
            .map(str::to_string),
        Tool::Elbencho => text
            .lines()
            .map(str::trim)
            .find_map(|l| l.strip_prefix("* Version:").map(|v| v.trim().to_string())),
    }
}

/// What a finished (or stopped, or timed-out) child process left behind.
#[derive(Debug, Default)]
pub(super) struct Captured {
    pub(super) stdout: String,
    pub(super) stderr: String,
    pub(super) code: Option<i32>,
    pub(super) stopped: bool,
    pub(super) timed_out: bool,
}

fn read_capped(mut s: impl Read) -> String {
    let mut buf = Vec::new();
    let mut chunk = [0; 8192];
    loop {
        match s.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let remaining = (MAX_OUTPUT as usize).saturating_sub(buf.len());
                buf.extend_from_slice(&chunk[..n.min(remaining)]);
            }
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

/// The longest an external engine may run: its measured time plus its ramp, plus the grace period. Saturates, so a
/// user-set run of centuries never overflows.
pub(super) fn run_limit(secs: u64, ramp: u64) -> Duration {
    Duration::from_secs(secs.saturating_add(ramp)).saturating_add(GRACE)
}

#[cfg(test)]
mod run_limit_tests {
    use super::*;

    #[test]
    fn run_limit_saturates_instead_of_overflowing_on_a_huge_run() {
        assert_eq!(run_limit(10, 2), Duration::from_secs(12) + GRACE);
        assert!(run_limit(u64::MAX, u64::MAX) >= Duration::from_secs(u64::MAX / 2), "no panic and no wrap");
    }
}

/// Runs `program` with `args` (no shell), reads its output, and kills it when `stop` is set or `limit` has passed.
#[cfg(test)]
pub(super) fn run_program(
    program: &Path,
    args: &[String],
    stop: &AtomicBool,
    limit: Duration,
) -> Result<Captured, String> {
    run_program_with_progress(program, args, stop, limit, &mut |_| {})
}

pub(super) fn run_program_with_progress(
    program: &Path,
    args: &[String],
    stop: &AtomicBool,
    limit: Duration,
    progress: &mut dyn FnMut(u64),
) -> Result<Captured, String> {
    let mut command = Command::new(program);
    command.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    // A console engine (fio, DiskSpd, elbencho) must not open a console window on the desktop.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command.spawn().map_err(|e| format!("could not start {}: {e}", program.display()))?;
    let out_t = child
        .stdout
        .take()
        .map(|s| std::thread::spawn(move || read_capped(s)));
    let err_t = child
        .stderr
        .take()
        .map(|s| std::thread::spawn(move || read_capped(s)));
    let started = Instant::now();
    let mut last_progress = Duration::ZERO;
    let (mut stopped, mut timed_out) = (false, false);
    let code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code(),
            Ok(None) => {}
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("waiting for {} failed: {e}", program.display()));
            }
        }
        if stop.load(Ordering::Relaxed) {
            stopped = true;
        } else if started.elapsed() > limit {
            timed_out = true;
        }
        if stopped || timed_out {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        let elapsed = started.elapsed();
        if elapsed.saturating_sub(last_progress) >= Duration::from_secs(1) {
            progress(elapsed.as_secs());
            last_progress = elapsed;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let stdout = out_t.and_then(|t| t.join().ok()).unwrap_or_default();
    let stderr = err_t.and_then(|t| t.join().ok()).unwrap_or_default();
    Ok(Captured {
        stdout,
        stderr,
        code,
        stopped,
        timed_out,
    })
}

/// Runs one row with its tool and returns the result, with the engine named and `external_tool` set. Adds the bytes the
/// tool moved to the run's totals. A stop returns "stopped" (the caller reports it like any other stop).
pub(super) fn run_row(
    r: &Row,
    stop: &AtomicBool,
    traffic: &std::sync::Mutex<Traffic>,
    progress: &mut dyn FnMut(u64),
) -> Result<TestResult, String> {
    let limit = run_limit(r.secs, r.ramp);
    if r.tool == Tool::Elbencho {
        clear_previous_csv(&elbencho_csv(r.scratch))?;
    }
    #[allow(clippy::type_complexity)] // the nested type is the stored shape; an alias would only move it
    let (args, parse): (
        Vec<String>,
        Box<dyn Fn(&Captured) -> Result<Outcome, String>>,
    ) = match r.tool {
        Tool::Fio => (fio_args(r), Box::new(|c: &Captured| parse_fio(&c.stdout))),
        Tool::DiskSpd => (
            diskspd_args(r),
            Box::new(|c: &Captured| parse_diskspd(&c.stdout)),
        ),
        Tool::Elbencho => {
            let csv = elbencho_csv(r.scratch);
            let read = r.spec.read_pct == 100;
            let csv_for_parse = csv.clone();
            (
                elbencho_args(r),
                Box::new(move |_c: &Captured| {
                    let text = std::fs::read_to_string(&csv_for_parse)
                        .map_err(|e| format!("elbencho's CSV results could not be read: {e}"))?;
                    parse_elbencho(&text, read)
                }),
            )
        }
    };
    let cap = run_program_with_progress(r.program, &args, stop, limit, progress)?;
    if cap.stopped {
        return Err("stopped".into());
    }
    if cap.timed_out {
        return Err(format!(
            "{} did not finish within {} s and was stopped",
            r.engine_name,
            limit.as_secs()
        ));
    }
    if cap.code != Some(0) {
        let why = cap
            .stderr
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("no message");
        return Err(format!(
            "{} exited with code {:?}: {}",
            r.engine_name,
            cap.code,
            why.trim()
        ));
    }
    let mut o = parse(&cap)?;
    if o.version.is_none() {
        o.version = version_from_output(r.tool, &cap.stdout)
            .or_else(|| version_from_output(r.tool, &cap.stderr));
    }
    if r.tool == Tool::Elbencho {
        let _ = std::fs::remove_file(elbencho_csv(r.scratch));
    }
    let res = to_result(&o, r);
    {
        let mut t = traffic.lock().unwrap_or_else(|e| e.into_inner());
        t.add(true, res.bytes_r);
        t.add(false, res.bytes_w);
    }
    Ok(res)
}

/// Maps the tool's numbers onto a `TestResult`. A value the tool did not report stays 0 (the app shows 0 as "–").
pub(super) fn to_result(o: &Outcome, r: &Row) -> TestResult {
    let s = r.spec;
    let qd = qd_of(s);
    let threads = threads_of(s);
    let pct = |want: f64| {
        o.pct_us
            .iter()
            .find(|(p, _)| (p - want).abs() < 1e-6)
            .map(|(_, us)| *us)
            .unwrap_or(0.0)
    };
    let version = o
        .version
        .as_deref()
        .map(|v| format!(" ({v})"))
        .unwrap_or_default();
    let mbps = o.bytes_per_s.unwrap_or(0.0);
    let p99_us = pct(99.0);
    let p999_us = pct(99.9);
    let p9999_us = pct(99.99);
    let p99999_us = pct(99.999);
    let p999999_us = pct(99.9999);
    let reported_pcts = [
        ("p99", p99_us),
        ("p99.9", p999_us),
        ("p99.99", p9999_us),
        ("p99.999", p99999_us),
        ("p99.9999", p999999_us),
    ];
    let too_few_ios = if o.ops_r.is_some() || o.ops_w.is_some() {
        let total_ops = o.ops_r.unwrap_or(0) + o.ops_w.unwrap_or(0);
        let needed = super::stats::too_few_ios(total_ops);
        reported_pcts
            .iter()
            .filter(|(label, val)| *val > 0.0 && needed.iter().any(|n| n == label))
            .map(|(label, _)| (*label).to_string())
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let mut flags = vec![FLAG_EXTERNAL_TOOL.to_string()];
    if !too_few_ios.is_empty() {
        flags.push(super::FLAG_TOO_FEW_IOS.to_string());
    }
    if [o.bytes_r, o.bytes_w, o.ops_r, o.ops_w].iter().all(|n| n.unwrap_or(0) == 0) {
        flags.push(super::FLAG_NO_IO_COMPLETED.to_string());
    }
    TestResult {
        name: s.name.clone(),
        bs: s.bs,
        qd,
        threads,
        seq: s.seq,
        read_pct: s.read_pct,
        passes: 1,
        pass_mbps: vec![mbps],
        secs: o.secs.unwrap_or(r.secs as f64),
        bytes_r: o.bytes_r.unwrap_or(0),
        bytes_w: o.bytes_w.unwrap_or(0),
        traffic_r: o.bytes_r.unwrap_or(0),
        traffic_w: o.bytes_w.unwrap_or(0),
        ops_r: o.ops_r.unwrap_or(0),
        ops_w: o.ops_w.unwrap_or(0),
        mbps,
        iops: o.iops.unwrap_or(0.0),
        lat_avg_us: o.lat_avg_us.unwrap_or(0.0),
        p50_us: pct(50.0),
        p95_us: pct(95.0),
        p99_us,
        p999_us,
        p9999_us,
        p99999_us,
        p999999_us,
        max_us: o.lat_max_us.unwrap_or_else(|| pct(100.0)),
        too_few_ios,
        total_oio: qd as u64 * threads as u64,
        engine: Some(format!("{}{}", r.engine_name, version)),
        flags,
        latency_source: "external_tool".to_string(),
        external_passes: vec![Outcome {
            tool: r.tool.key().into(),
            engine: r.fio_engine.unwrap_or(r.engine_name).into(),
            requested_seconds: u64::from(r.secs),
            ..o.clone()
        }],
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn external_capture_preserves_raw_percentile_keys_and_absence() {
        let cfg = spec(100, true, 1, 1);
        let path = Path::new("private-input");
        for (tool, outcome) in [
            (Tool::Fio, parse_fio(FIO_JSON).unwrap()),
            (Tool::DiskSpd, parse_diskspd(DISKSPD_XML).unwrap()),
            (Tool::Elbencho, parse_elbencho(ELBENCHO_CSV, true).unwrap()),
        ] {
            let input = row(tool, None, &cfg, path, path, false);
            let r = to_result(&outcome, &input);
            let payload = serde_json::to_string(&r.external_passes).unwrap();
            assert!(!payload.contains("private-input"));
            let saved: Vec<Outcome> = serde_json::from_str(&payload).unwrap();
            assert_eq!(saved[0].tool, tool.key());
            assert_eq!(saved[0].pct_us.len(), outcome.pct_us.len());
            assert_eq!(saved[0].ops_w, outcome.ops_w);
            assert_eq!(saved[0].estimated_ops, tool.key() == "elbencho");
            assert_eq!(saved[0].read_pct_us.len(), outcome.read_pct_us.len());
            assert_eq!(saved[0].read_clat_ns, outcome.read_clat_ns);
        }
    }

    #[test]
    fn fio_counts_are_validated_and_sorted_without_inventing_zero_samples() {
        let mut value = serde_json::json!({"clat_ns":{"N":3,"bins":{"100":2,"9":1}}});
        assert_eq!(fio_bins(&value).unwrap(), Some(vec![(9,1),(100,2)]));
        value["clat_ns"]["N"] = 4.into();
        assert!(fio_bins(&value).is_err());
        assert_eq!(fio_bins(&serde_json::json!({})).unwrap(), None);
        assert!(parse_fio(r#"{"jobs":[{},{}]}"#).is_err());
    }

    #[test]
    fn mixed_fio_preserves_directions_without_pooling_quantiles() {
        let mut v: serde_json::Value = serde_json::from_str(FIO_JSON).unwrap();
        let job = &mut v["jobs"][0];
        job["write"] = job["read"].clone();
        job["write"]["clat_ns"].as_object_mut().unwrap().remove("mean");
        job["iodepth_level"] = serde_json::json!({"1":70,"2":30,"unexpected":1});
        let o = parse_fio(&v.to_string()).unwrap();
        assert!(o.pct_us.is_empty() && !o.read_pct_us.is_empty() && !o.write_pct_us.is_empty());
        assert_eq!(o.lat_avg_us, None);
        assert_eq!(o.depth_pct.len(), 2);
    }

    const FIO_JSON: &str = include_str!("external_fixtures/fio-3.43-json-plus-read.json");
    const DISKSPD_XML: &str = include_str!("external_fixtures/diskspd-2.3-rxml-read.xml");
    const ELBENCHO_CSV: &str = include_str!("external_fixtures/elbencho-3.4-end-results.csv");
    const FIO_VERSION: &str = include_str!("external_fixtures/fio-3.43-version.txt");
    const ELBENCHO_VERSION: &str = include_str!("external_fixtures/elbencho-3.4-version.txt");
    const DISKSPD_USAGE: &str = include_str!("external_fixtures/diskspd-2.3-usage.txt");

    fn spec(read_pct: u32, seq: bool, qd: u32, threads: u32) -> TestSpec {
        TestSpec {
            name: "RND4K_Q16T16".into(),
            bs: 4096,
            qd,
            threads,
            seq,
            read_pct,
            ..Default::default()
        }
    }

    fn row<'a>(
        tool: Tool,
        fio_engine: Option<&'static str>,
        s: &'a TestSpec,
        file: &'a Path,
        scratch: &'a Path,
        write_through: bool,
    ) -> Row<'a> {
        Row {
            tool,
            fio_engine,
            engine_name: "x",
            program: file,
            file,
            scratch,
            spec: s,
            size: 1 << 30,
            secs: 5,
            ramp: 0,
            write_through,
        }
    }

    #[test]
    fn fio_gets_direct_batched_json_and_no_refill() {
        let s = spec(100, false, 16, 16);
        let f = PathBuf::from("G:\\mapio-tests\\bench.dat");
        let args = fio_args(&row(
            Tool::Fio,
            Some("windowsaio"),
            &s,
            &f,
            Path::new("."),
            false,
        ));
        for want in [
            "--direct=1",
            "--ioengine=windowsaio",
            "--iodepth=16",
            "--numjobs=16",
            "--iodepth_batch_submit=16",
            "--iodepth_batch_complete_max=16",
            "--output-format=json+",
            "--rw=randread",
            "--thread",
            "--runtime=5",
            "--bs=4096",
        ] {
            assert!(args.iter().any(|a| a == want), "missing {want} in {args:?}");
        }
        assert!(
            !args.iter().any(|a| a.contains("refill_buffers")),
            "refill_buffers costs 23% and is never sent"
        );
        assert!(
            args.iter()
                .any(|a| a == "--filename=G\\:\\mapio-tests\\bench.dat"),
            "{args:?}"
        );
    }

    #[test]
    fn fio_norandommap_follows_the_repeat_rule_in_both_directions() {
        let f = PathBuf::from("G:\\t.dat");
        let args_for = |s: &TestSpec| {
            fio_args(&row(Tool::Fio, Some("windowsaio"), s, &f, Path::new("."), false))
        };
        // Repeating random offsets (MapIO default) = fio norandommap=1.
        let repeat = spec(100, false, 4, 1);
        assert!(args_for(&repeat).iter().any(|a| a == "--norandommap"), "{:?}", args_for(&repeat));
        // No-repeat permutation = fio's default map: no flag.
        let mut once = spec(100, false, 4, 1);
        once.no_repeat = true;
        assert!(!args_for(&once).iter().any(|a| a == "--norandommap"), "{:?}", args_for(&once));
        // Sequential rows have no offset map to choose, so no flag either way.
        let mut seq = spec(100, true, 4, 1);
        seq.no_repeat = false;
        assert!(!args_for(&seq).iter().any(|a| a == "--norandommap"), "{:?}", args_for(&seq));
    }

    #[test]
    fn fio_queue_depth_one_sends_no_batch_flags() {
        let s = spec(0, true, 1, 1);
        let f = PathBuf::from("G:\\t.dat");
        let args = fio_args(&row(
            Tool::Fio,
            Some("windowsaio"),
            &s,
            &f,
            Path::new("."),
            false,
        ));
        assert!(!args.iter().any(|a| a.starts_with("--iodepth_batch")));
        assert!(args.iter().any(|a| a == "--rw=write"));
    }

    #[test]
    fn fio_mixed_row_sends_the_read_share() {
        let s = spec(70, false, 4, 1);
        let f = PathBuf::from("G:\\t.dat");
        let args = fio_args(&row(
            Tool::Fio,
            Some("io_uring"),
            &s,
            &f,
            Path::new("."),
            false,
        ));
        assert!(
            args.iter().any(|a| a == "--rw=randrw") && args.iter().any(|a| a == "--rwmixread=70")
        );
    }

    #[test]
    fn diskspd_uses_the_must_set_switches_and_write_through_follows_the_plan() {
        let s = spec(100, false, 16, 4);
        let f = PathBuf::from("G:\\t.dat");
        let args = diskspd_args(&row(Tool::DiskSpd, None, &s, &f, Path::new("."), false));
        for want in [
            "-L", "-D1000", "-Rxml", "-Su", "-b4096", "-t4", "-o16", "-d5", "-W0", "-r4096",
        ] {
            assert!(args.iter().any(|a| a == want), "missing {want} in {args:?}");
        }
        assert_eq!(
            args.last().map(String::as_str),
            Some("G:\\t.dat"),
            "the file is the last argument"
        );
        let wt = diskspd_args(&row(Tool::DiskSpd, None, &s, &f, Path::new("."), true));
        assert!(wt.iter().any(|a| a == "-Sh") && !wt.iter().any(|a| a == "-Su"));
    }

    #[test]
    fn diskspd_writes_get_a_random_source_and_sequential_rows_have_no_alignment() {
        let s = spec(0, true, 8, 1);
        let f = PathBuf::from("G:\\t.dat");
        let args = diskspd_args(&row(Tool::DiskSpd, None, &s, &f, Path::new("."), false));
        assert!(args.iter().any(|a| a == "-w100") && args.iter().any(|a| a == "-Z4096"));
        assert!(
            !args.iter().any(|a| a.starts_with("-r")),
            "a sequential row is not aligned randomly"
        );
    }

    #[test]
    fn elbencho_uses_direct_and_its_own_results_file_in_the_scratch_folder() {
        let s = spec(100, false, 8, 2);
        let f = PathBuf::from("G:\\t.dat");
        let scratch = PathBuf::from("G:\\scratch");
        let args = elbencho_args(&row(Tool::Elbencho, None, &s, &f, &scratch, false));
        for want in [
            "--direct",
            "--iodepth=8",
            "--threads=2",
            "--block=4096",
            "--rand",
            "-r",
            "--infloop",
            "--timelimit=5",
            "--nolive",
            "--lat",
            "--latpercent",
            "--latpercent9s=3",
        ] {
            assert!(args.iter().any(|a| a == want), "missing {want} in {args:?}");
        }
        #[cfg(target_os = "linux")]
        assert!(args.iter().any(|a| a == "--iouring"), "missing --iouring on Linux: {args:?}");
        let single = spec(100, false, 1, 1);
        let args_qd1 = elbencho_args(&row(Tool::Elbencho, None, &single, &f, &scratch, false));
        assert!(args_qd1.iter().any(|a| a == "--iodepth=1") && !args_qd1.iter().any(|a| a == "--iouring"), "io_uring needs a depth above 1: {args_qd1:?}");
        let csv_path = format!(
            "--csvfile={}",
            scratch.join("elbencho-results.csv").display()
        );
        assert!(
            args.iter().any(|arg| arg == &csv_path),
            "the CSV path is the scratch folder's file: {args:?}"
        );
    }

    #[test]
    fn the_fio_json_fixture_is_read_into_the_real_numbers() {
        let o = parse_fio(FIO_JSON).unwrap();
        assert_eq!(o.version.as_deref(), Some("fio-3.43"));
        assert_eq!(o.secs, Some(5.001));
        assert_eq!(o.bytes_r, Some(1_205_096_448));
        assert_eq!(o.ops_r, Some(294_213));
        assert_eq!(o.bytes_per_s, Some(240_971_095.0));
        assert!((o.iops.unwrap() - 58_830.833_833).abs() < 1e-6);
        assert!(
            (o.lat_avg_us.unwrap() - 259.429_261_477).abs() < 1e-6,
            "clat mean, ns to µs"
        );
        assert!((o.lat_max_us.unwrap() - 14_155.219).abs() < 1e-6);
        let p = |want: f64| {
            o.pct_us
                .iter()
                .find(|(q, _)| (q - want).abs() < 1e-9)
                .unwrap()
                .1
        };
        assert!((p(99.0) - 1220.608).abs() < 1e-9);
        assert!((p(99.99) - 9895.936).abs() < 1e-9);
        assert_eq!(o.bytes_w, Some(0), "a read row writes nothing");
    }

    #[test]
    fn fio_with_an_error_or_no_job_is_refused() {
        let bad = FIO_JSON.replace("\"error\" : 0", "\"error\" : 22");
        assert!(parse_fio(&bad).unwrap_err().contains("error 22"));
        assert!(parse_fio("{\"jobs\":[]}").is_err());
        assert!(parse_fio("not json").unwrap_err().contains("not JSON"));
        let mut incomplete: serde_json::Value = serde_json::from_str(FIO_JSON).unwrap();
        incomplete["jobs"][0]["read"]
            .as_object_mut()
            .unwrap()
            .remove("total_ios");
        assert!(parse_fio(&serde_json::to_string(&incomplete).unwrap())
            .unwrap_err()
            .contains("total_ios"));
    }

    #[test]
    fn fio_mixed_rows_give_an_average_and_no_percentiles() {
        let mut mixed: serde_json::Value = serde_json::from_str(FIO_JSON).unwrap();
        let write = &mut mixed["jobs"][0]["write"];
        write["io_bytes"] = serde_json::json!(500_000);
        write["bw_bytes"] = serde_json::json!(100_000);
        write["bw"] = serde_json::json!(97);
        write["iops"] = serde_json::json!(25.0);
        write["runtime"] = serde_json::json!(5000);
        write["total_ios"] = serde_json::json!(125);
        write["clat_ns"] = serde_json::json!({"mean": 5000.0, "max": 7000.0});
        let o = parse_fio(&serde_json::to_string(&mixed).unwrap()).unwrap();
        assert!(
            o.ops_r.unwrap() > 0 && o.ops_w.unwrap() > 0,
            "both directions present"
        );
        assert!(
            o.pct_us.is_empty(),
            "no combined distribution from fio, so no percentiles"
        );
        assert!(o.lat_avg_us.is_some());
    }

    /// A fio job that ended on a completion limit (`number_ios` or `io_size`) instead of its time: fio stops the
    /// direction early, so its `runtime` is the time actually run, not the requested one. The parser must take the
    /// measured runtime, never the requested `--runtime`, or the rate of a count-limited job is understated.
    #[test]
    fn a_job_ended_by_its_completion_limit_takes_the_measured_runtime() {
        let mut limited: serde_json::Value = serde_json::from_str(FIO_JSON).unwrap();
        let read = &mut limited["jobs"][0]["read"];
        read["runtime"] = serde_json::json!(1234);
        read["total_ios"] = serde_json::json!(300_000);
        read["iops"] = serde_json::json!(243_112.0);
        let o = parse_fio(&serde_json::to_string(&limited).unwrap()).unwrap();
        assert_eq!(o.ops_r, Some(300_000), "the completion limit is the count fio ran");
        assert_eq!(o.secs, Some(1.234), "the measured runtime, not the requested 5 s");
        assert_eq!(o.ops_w, Some(0), "a read-only limited job writes nothing");
    }

    /// Mixed directions where the write side reached its completion limit first: the job's run time is the longer of
    /// the two sections, so the read side (still running) sets it.
    #[test]
    fn a_mixed_job_where_one_direction_ends_early_keeps_the_longer_runtime() {
        let mut mixed: serde_json::Value = serde_json::from_str(FIO_JSON).unwrap();
        let write = &mut mixed["jobs"][0]["write"];
        write["io_bytes"] = serde_json::json!(4096 * 10);
        write["bw_bytes"] = serde_json::json!(40_960.0);
        write["bw"] = serde_json::json!(40);
        write["iops"] = serde_json::json!(10.0);
        write["runtime"] = serde_json::json!(812);
        write["total_ios"] = serde_json::json!(10);
        let o = parse_fio(&serde_json::to_string(&mixed).unwrap()).unwrap();
        assert_eq!(o.ops_w, Some(10));
        assert_eq!(o.secs, Some(5.001), "read's 5001 ms is the longer section");
    }

    /// A job that never ran (no time, no I/O on either side) has no run time, so no rate can be given from it.
    #[test]
    fn a_job_with_no_run_time_gives_no_seconds() {
        let mut empty: serde_json::Value = serde_json::from_str(FIO_JSON).unwrap();
        for dir in ["read", "write"] {
            let s = &mut empty["jobs"][0][dir];
            s["io_bytes"] = serde_json::json!(0);
            s["bw_bytes"] = serde_json::json!(0.0);
            s["bw"] = serde_json::json!(0);
            s["iops"] = serde_json::json!(0.0);
            s["runtime"] = serde_json::json!(0);
            s["total_ios"] = serde_json::json!(0);
        }
        let o = parse_fio(&serde_json::to_string(&empty).unwrap()).unwrap();
        assert_eq!(o.secs, None);
        assert_eq!((o.ops_r, o.ops_w), (Some(0), Some(0)));
    }

    #[test]
    fn the_diskspd_fixture_is_read_into_its_numbers_in_microseconds() {
        let o = parse_diskspd(DISKSPD_XML).unwrap();
        assert_eq!(o.secs, Some(5.0));
        assert_eq!(o.bytes_r, Some(819_200_000));
        assert_eq!(o.bytes_w, Some(0));
        assert_eq!(o.ops_r, Some(200_000));
        assert_eq!(o.bytes_per_s, Some(163_840_000.0));
        assert_eq!(o.iops, Some(40_000.0));
        assert!(
            (o.lat_avg_us.unwrap() - 150.0).abs() < 1e-9,
            "milliseconds to µs"
        );
        assert!((o.lat_max_us.unwrap() - 5000.0).abs() < 1e-9);
        let p = |want: f64| {
            o.pct_us
                .iter()
                .find(|(q, _)| (q - want).abs() < 1e-9)
                .unwrap()
                .1
        };
        assert!(
            (p(50.0) - 120.0).abs() < 1e-9
                && (p(99.9) - 900.0).abs() < 1e-9
                && (p(99.99) - 2500.0).abs() < 1e-9
        );
    }

    #[test]
    fn diskspd_hostile_numbers_and_errors_are_refused() {
        let bad = DISKSPD_XML.replace(
            "<ReadBytes>409600000</ReadBytes>",
            "<ReadBytes>4096x</ReadBytes>",
        );
        assert!(parse_diskspd(&bad).unwrap_err().contains("ReadBytes"));
        assert!(parse_diskspd("<Results><Error>The test was interrupted before the measurements began.</Error></Results>").is_err());
    }

    #[test]
    fn diskspd_output_without_its_measurements_is_no_result() {
        for empty in ["", "<Results></Results>"] {
            assert!(parse_diskspd(empty).unwrap_err().contains("no result"), "{empty:?}");
        }
        for tag in ["TestTimeSeconds", "ReadBytes", "WriteBytes", "ReadCount", "WriteCount"] {
            let cut = DISKSPD_XML.replace(&format!("<{tag}>"), "<Other>").replace(&format!("</{tag}>"), "</Other>");
            assert_ne!(cut, DISKSPD_XML, "{tag} is in the recorded output");
            assert!(parse_diskspd(&cut).unwrap_err().contains(tag), "{tag}");
        }
        let zero = DISKSPD_XML.replace("<TestTimeSeconds>5.00<", "<TestTimeSeconds>0.00<");
        assert!(parse_diskspd(&zero).unwrap_err().contains("TestTimeSeconds"));
    }

    #[test]
    fn an_outside_tool_that_completed_nothing_is_flagged_as_no_result() {
        let cfg = spec(100, true, 1, 1);
        let path = Path::new("private-input");
        let input = row(Tool::DiskSpd, None, &cfg, path, path, false);
        let nothing = Outcome { secs: Some(5.0), bytes_r: Some(0), bytes_w: Some(0), ops_r: Some(0), ops_w: Some(0), bytes_per_s: Some(0.0), iops: Some(0.0), ..Default::default() };
        assert!(to_result(&nothing, &input).flags.iter().any(|f| f == "no_io_completed"));
        let some = parse_diskspd(DISKSPD_XML).unwrap();
        assert!(!to_result(&some, &input).flags.iter().any(|f| f == "no_io_completed"));
    }

    #[test]
    fn the_elbencho_fixture_is_read_by_column_name_into_bytes_and_microseconds() {
        let o = parse_elbencho(ELBENCHO_CSV, true).unwrap();
        assert_eq!(o.secs, Some(5.004));
        assert_eq!(o.bytes_r, Some(819_200_000), "781.25 MiB");
        assert!((o.bytes_per_s.unwrap() - 163_840_000.0).abs() < 1.0);
        assert_eq!(o.lat_avg_us, Some(150.0));
        assert_eq!(o.lat_max_us, Some(4000.0));
        assert_eq!(o.version.as_deref(), Some("3.4-1"));
        assert!(
            o.pct_us.is_empty(),
            "elbencho's CSV has no percentile columns"
        );
    }

    #[test]
    fn parse_elbencho_reads_latpercent_columns_when_present() {
        let csv = concat!(
            "operation,time ms [last],IOPS [last],MiB/s [last],MiB [last],IO lat us [avg],IO lat us [max],IO lat us [50%],IO lat us [99%],IO lat us [99.9%],version\n",
            "READ,5000,100000,390.625,1953.125,150,4000,120,450,900,3.4-3\n"
        );
        let o = parse_elbencho(csv, true).unwrap();
        assert_eq!(o.pct_us, vec![(50.0, 120.0), (99.0, 450.0), (99.9, 900.0)]);
        assert_eq!(o.version.as_deref(), Some("3.4-3"));
    }

    #[test]
    fn elbencho_with_a_changed_header_is_refused_not_guessed() {
        let renamed = ELBENCHO_CSV.replacen("IOPS [last]", "IOPS total", 1);
        let err = parse_elbencho(&renamed, true).unwrap_err();
        assert!(err.contains("IOPS [last]"), "{err}");
        assert!(
            parse_elbencho(ELBENCHO_CSV, false)
                .unwrap_err()
                .contains("WRITE"),
            "a read file has no write row"
        );
    }

    #[test]
    fn an_unremovable_old_elbencho_csv_refuses_before_launch() {
        let dir = super::super::test_root().join("elbencho-csv-is-directory");
        std::fs::create_dir_all(&dir).unwrap();
        let err = clear_previous_csv(&dir).unwrap_err();
        assert!(
            err.contains("could not clear") && err.contains("CSV"),
            "{err}"
        );
        std::fs::remove_dir(&dir).unwrap();
    }

    #[test]
    fn versions_come_from_the_tools_own_text() {
        assert_eq!(
            version_from_output(Tool::Fio, FIO_VERSION).as_deref(),
            Some("fio-3.43")
        );
        assert_eq!(
            version_from_output(Tool::Elbencho, ELBENCHO_VERSION).as_deref(),
            Some("3.4-1")
        );
        assert_eq!(
            version_from_output(Tool::DiskSpd, DISKSPD_USAGE).as_deref(),
            Some("2.3.0")
        );
        assert_eq!(version_from_output(Tool::Fio, "nothing"), None);
    }

    #[test]
    fn a_result_from_a_tool_names_the_engine_and_carries_the_flag() {
        let s = spec(100, false, 16, 16);
        let f = PathBuf::from("G:\\t.dat");
        let mut r = row(Tool::Fio, Some("windowsaio"), &s, &f, Path::new("."), false);
        r.engine_name = "fio-windowsaio";
        let mut o = parse_fio(FIO_JSON).unwrap();
        o.version = Some("fio-3.43".into());
        let t = to_result(&o, &r);
        assert_eq!(t.engine.as_deref(), Some("fio-windowsaio (fio-3.43)"));
        assert_eq!(t.flags, vec![FLAG_EXTERNAL_TOOL.to_string()]);
        assert_eq!(t.total_oio, 256);
        assert!((t.p99_us - 1220.608).abs() < 1e-9);
        assert!((t.mbps - 240_971_095.0).abs() < 1e-6, "bytes per second");
        assert_eq!(
            t.p999999_us, 0.0,
            "a percentile the tool did not give is 0, shown as a dash"
        );
    }

    #[test]
    fn a_program_that_is_not_there_is_an_error_not_a_fallback() {
        let stop = AtomicBool::new(false);
        let err = run_program(
            Path::new("G:\\no-such-dir\\no-such-tool.exe"),
            &[],
            &stop,
            Duration::from_secs(5),
        )
        .unwrap_err();
        assert!(err.contains("could not start"), "{err}");
    }

    #[test]
    fn a_stop_kills_the_child_and_says_so() {
        let stop = AtomicBool::new(true);
        let (prog, args): (&str, Vec<String>) = if cfg!(windows) {
            (
                r"C:\Windows\System32\cmd.exe",
                vec!["/C".into(), "ping -n 30 127.0.0.1 >nul".into()],
            )
        } else {
            ("/bin/sh", vec!["-c".into(), "sleep 30".into()])
        };
        let cap = run_program(Path::new(prog), &args, &stop, Duration::from_secs(60)).unwrap();
        assert!(cap.stopped && cap.code.is_none());
    }

    #[test]
    fn a_child_that_prints_is_captured_and_its_exit_code_kept() {
        let stop = AtomicBool::new(false);
        let (prog, args): (&str, Vec<String>) = if cfg!(windows) {
            (
                r"C:\Windows\System32\cmd.exe",
                vec!["/C".into(), "echo mapio-picker".into()],
            )
        } else {
            ("/bin/sh", vec!["-c".into(), "echo mapio-picker".into()])
        };
        let cap = run_program(Path::new(prog), &args, &stop, Duration::from_secs(30)).unwrap();
        assert_eq!(cap.code, Some(0));
        assert!(cap.stdout.contains("mapio-picker"), "{:?}", cap.stdout);
    }

    #[test]
    fn low_io_external_result_marks_only_reported_underpowered_percentiles() {
        let s = spec(100, false, 4, 1);
        let f = PathBuf::from("G:\\t.dat");
        let r = row(Tool::Fio, Some("windowsaio"), &s, &f, Path::new("."), false);
        let low = Outcome {
            ops_r: Some(500),
            ops_w: Some(0),
            bytes_per_s: Some(40_960_000.0),
            iops: Some(100.0),
            pct_us: vec![(50.0, 80.0), (99.0, 210.0), (99.9, 950.0)],
            ..Default::default()
        };
        let res = to_result(&low, &r);
        assert_eq!(res.too_few_ios, vec!["p99".to_string(), "p99.9".to_string()]);
        assert!(res.flags.contains(&super::super::FLAG_TOO_FEW_IOS.to_string()));

        let no_ops = Outcome {
            pct_us: vec![(99.0, 210.0)],
            ..Default::default()
        };
        let unknown = to_result(&no_ops, &r);
        assert!(unknown.too_few_ios.is_empty());
        assert!(!unknown.flags.contains(&super::super::FLAG_TOO_FEW_IOS.to_string()));
    }
}
