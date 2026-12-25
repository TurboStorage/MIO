//! Reference engines (fio, DiskSpd, elbencho) run beside MapIO's own engine: finding them, checking they are the real
//! tool at an acceptable version, turning a MapIO test into their command line (and recording what each knob became),
//! and reading their results back.
//!
//! Nothing here downloads. A download is a decision for the user (file, source, size, hash); `PINNED` stays without a
//! hash until one was checked against the publisher's release, and `verify_sha256` refuses to accept a file against
//! an empty hash.
//!
//! Validated against real output: the fio JSON parser (fio 3.41 on Linux). The DiskSpd XML parser follows the
//! documented schema and is tested on a hand-made sample only; elbencho has a command-line translation but no result
//! parser, because no elbencho binary was available to check one against.

use crate::bench::TestSpec;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// One MapIO knob as it was passed to a reference engine. Only the two records a reference run needs are here (from
/// the Gemini branch's `bench_schema.rs`, schema v3); the rest of that schema is not ported.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct KnobTranslation {
    pub knob: String,
    /// "exact", "approximate" or "unsupported".
    pub fidelity: String,
    pub arg: String,
}

/// A reference engine run recorded beside a native one.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct ExternalEngineManifest {
    pub tool: String,
    pub version: String,
    pub sha256: String,
    pub args: Vec<String>,
    pub knob_translation: Vec<KnobTranslation>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Fio,
    DiskSpd,
    Elbencho,
}

impl Tool {
    pub fn name(self) -> &'static str {
        match self { Tool::Fio => "fio", Tool::DiskSpd => "diskspd", Tool::Elbencho => "elbencho" }
    }
    pub fn parse(s: &str) -> Option<Tool> {
        match s.trim().to_ascii_lowercase().as_str() { "fio" => Some(Tool::Fio), "diskspd" => Some(Tool::DiskSpd), "elbencho" => Some(Tool::Elbencho), _ => None }
    }
    fn exe_names(self) -> &'static [&'static str] {
        match self {
            Tool::Fio => &["fio", "fio.exe"],
            Tool::DiskSpd => &["diskspd.exe", "diskspd"],
            Tool::Elbencho => &["elbencho", "elbencho.exe"],
        }
    }
    /// The oldest release whose behavior the translations were written for.
    pub fn min_version(self) -> (u32, u32) {
        match self { Tool::Fio => (3, 43), Tool::DiskSpd => (2, 2), Tool::Elbencho => (3, 4) }
    }
    fn version_args(self) -> &'static [&'static str] {
        match self { Tool::Fio => &["--version"], Tool::DiskSpd => &["-?"], Tool::Elbencho => &["--version"] }
    }
}

/// What detection concluded about a tool on disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Ok,
    /// An empty file standing where the tool should be (the Windows `system32\fio.exe` placeholder).
    Stub,
    /// Runs, but older than `Tool::min_version`.
    Outdated,
    /// Found, but it did not run or did not say its version.
    Unreadable,
    Missing,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub tool: Tool,
    pub path: Option<PathBuf>,
    pub version: Option<String>,
    pub status: Status,
}

/// `(major, minor, text)` from a tool's version output ("fio-3.41", "DISKSPD version 2.2.0", "elbencho 3.4-1 ...",
/// or elbencho 3.4-3's block: "elbencho" then " * Version: 3.4-3"). The first key that yields two numbers wins.
pub fn parse_version(tool: Tool, out: &str) -> Option<(u32, u32, String)> {
    let keys: &[&str] = match tool { Tool::Fio => &["fio-"], Tool::DiskSpd => &["version "], Tool::Elbencho => &["elbencho ", "version: "] };
    keys.iter().find_map(|key| version_after(out, key))
}

fn version_after(out: &str, key: &str) -> Option<(u32, u32, String)> {
    let lower = out.to_ascii_lowercase();
    let at = lower.find(key)? + key.len();
    let rest = &out[at..];
    let text: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-').collect();
    let mut nums = text.split(['.', '-']).filter_map(|p| p.parse::<u32>().ok());
    let (a, b) = (nums.next()?, nums.next()?);
    Some((a, b, text.trim_end_matches(['.', '-']).to_string()))
}

/// Looks for the tool in `extra_dirs` first (the app's own engines folder), then on PATH. A zero-byte file is a
/// stub, never run. The first real candidate decides.
pub fn detect(tool: Tool, extra_dirs: &[PathBuf]) -> Found {
    let mut dirs: Vec<PathBuf> = extra_dirs.to_vec();
    if let Some(p) = std::env::var_os("PATH") { dirs.extend(std::env::split_paths(&p)); }
    let mut stub: Option<PathBuf> = None;
    for d in dirs {
        for n in tool.exe_names() {
            let p = d.join(n);
            let Ok(m) = std::fs::metadata(&p) else { continue };
            if !m.is_file() { continue; }
            if m.len() == 0 {
                stub.get_or_insert(p);
                continue;
            }
            return inspect(tool, p);
        }
    }
    match stub {
        Some(p) => Found { tool, path: Some(p), version: None, status: Status::Stub },
        None => Found { tool, path: None, version: None, status: Status::Missing },
    }
}

fn inspect(tool: Tool, path: PathBuf) -> Found {
    let run = {
        let (p, args) = (path.clone(), tool.version_args());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut command = std::process::Command::new(p);
            command.args(args).stdin(std::process::Stdio::null());
            // The version probe of a console engine must not open a console window.
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                command.creation_flags(0x0800_0000);
            }
            let _ = tx.send(command.output());
        });
        rx.recv_timeout(std::time::Duration::from_secs(10)).ok().and_then(|r| r.ok())
    };
    let Some(out) = run else { return Found { tool, path: Some(path), version: None, status: Status::Unreadable } };
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    match parse_version(tool, &text) {
        Some((a, b, v)) => {
            let status = if (a, b) >= tool.min_version() { Status::Ok } else { Status::Outdated };
            Found { tool, path: Some(path), version: Some(v), status }
        }
        None => Found { tool, path: Some(path), version: None, status: Status::Unreadable },
    }
}

/// A release the manager may install. `sha256` stays `None` until someone compared the file with the publisher's
/// release; nothing is installed without it.
#[derive(Clone, Copy, Debug)]
pub struct Pinned {
    pub tool: Tool,
    pub version: &'static str,
    pub url: &'static str,
    pub sha256: Option<&'static str>,
}

pub const PINNED: &[Pinned] = &[
    Pinned { tool: Tool::Fio, version: "3.43", url: "https://github.com/axboe/fio/releases", sha256: None },
    Pinned { tool: Tool::DiskSpd, version: "2.2.0", url: "https://github.com/microsoft/diskspd/releases", sha256: None },
    Pinned { tool: Tool::Elbencho, version: "3.4", url: "https://github.com/breuner/elbencho/releases", sha256: None },
];

pub fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 { break; }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Accepts a file only when its SHA-256 equals a pinned, non-empty hash.
pub fn verify_sha256(path: &Path, expected: Option<&str>) -> Result<String, String> {
    let want = expected.map(str::trim).filter(|h| !h.is_empty()).ok_or("No SHA-256 is pinned for this release, so the file is not accepted.")?;
    let got = sha256_file(path).map_err(|e| format!("Could not read {}: {e}", path.display()))?;
    if got.eq_ignore_ascii_case(want) { Ok(got) } else { Err(format!("SHA-256 mismatch: expected {want}, the file is {got}.")) }
}

/// What a command line needs besides the test itself.
#[derive(Clone, Debug)]
pub struct Ctx {
    pub target: String,
    pub size_mb: u64,
    pub secs: u32,
    pub ramp_s: u32,
    pub unbuffered: bool,
    pub write_through: bool,
    pub seed: u64,
    pub affinity_list: Vec<u32>,
    /// fio's `ioengine` ("io_uring" on Linux, "windowsaio" on Windows).
    pub ioengine: String,
    /// The run's `VerifyMode::name()`: "off", "on_read" or "write_then_verify". A string, because the verify module
    /// is private to `bench`; an unknown name is treated as on (refused for a read-only row, recorded for others).
    pub verify: String,
    /// The run's `VerifyAlgo::name()`: "crc32c", "xxhash64" or "sha256" (unknown text is crc32c).
    pub verify_algo: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Translation {
    pub args: Vec<String>,
    pub knobs: Vec<KnobTranslation>,
}

impl Translation {
    fn knob(&mut self, knob: &str, fidelity: &str, arg: impl Into<String>) {
        self.knobs.push(KnobTranslation { knob: knob.into(), fidelity: fidelity.into(), arg: arg.into() });
    }
    fn add(&mut self, knob: &str, fidelity: &str, args: &[String]) {
        self.args.extend(args.iter().cloned());
        self.knob(knob, fidelity, args.join(" "));
    }
    fn unsupported(&mut self, knob: &str, why: &str) {
        self.knob(knob, "unsupported", why);
    }
}

fn s(x: impl ToString) -> String { x.to_string() }

fn fio_rw(spec: &TestSpec) -> (String, Option<u32>) {
    let rand = !spec.seq;
    match (spec.read_pct, rand) {
        (100, true) => ("randread".into(), None),
        (100, false) => ("read".into(), None),
        (0, true) => ("randwrite".into(), None),
        (0, false) => ("write".into(), None),
        (p, true) => ("randrw".into(), Some(p)),
        (p, false) => ("rw".into(), Some(p)),
    }
}

/// fio's `bssplit` value (`bs/pct:bs/pct`) from main's `size_mix`. Refused unless every size and share is above 0 and
/// the shares add to 100, so a bad mix never reaches fio.
fn size_mix_arg(spec: &TestSpec) -> Result<Option<String>, String> {
    let Some(mix) = spec.size_mix.as_deref().filter(|m| !m.is_empty()) else { return Ok(None) };
    let sum: u64 = mix.iter().map(|l| l.pct as u64).sum();
    if mix.iter().any(|l| l.bs == 0 || l.pct == 0) || sum != 100 {
        return Err("size_mix needs block sizes above 0 and shares above 0 that add to 100.".into());
    }
    Ok(Some(mix.iter().map(|l| format!("{}/{}", l.bs, l.pct)).collect::<Vec<_>>().join(":")))
}

/// Main knobs that change the I/O pattern or its pacing and that no translation here passes on. A set one is recorded
/// as unsupported for every engine, so a run never looks like a plain test when it is not.
fn untranslated_shape_knobs(spec: &TestSpec) -> Vec<&'static str> {
    let on = |set: bool, knob: &'static str| set.then_some(knob);
    [
        on(spec.trim_mix_pct.is_some_and(|v| v > 0), "trim_mix_pct"),
        on(spec.rate_iops.is_some_and(|v| v > 0), "rate_iops"),
        on(spec.rate_mbps.is_some_and(|v| v > 0.0), "rate_mbps"),
        on(spec.arrival.as_deref().is_some_and(|v| !v.trim().is_empty()), "arrival"),
        on(spec.burst.is_some_and(|v| v > 0), "burst"),
        on(spec.think_us.is_some_and(|v| v > 0), "think_us"),
        on(spec.streams.as_ref().is_some_and(|v| !v.is_empty()), "streams"),
        on(spec.offset_mb.is_some_and(|v| v > 0), "offset_mb"),
        on(spec.range_mb.is_some_and(|v| v > 0), "range_mb"),
        on(spec.align.is_some_and(|v| v > 0), "align"),
        on(spec.fsync_every.is_some_and(|v| v > 0), "fsync_every"),
        on(spec.flush_bytes.is_some(), "flush_bytes"),
        on(spec.flush_ms.is_some(), "flush_ms"),
        on(spec.shared_qd.is_some(), "shared_qd"),
        on(spec.cipher.is_some(), "cipher"),
        on(spec.mmap_read, "mmap_read"),
        on(spec.gpu_direct, "gpu_direct"),
        on(spec.replay_trace.as_deref().is_some_and(|v| !v.trim().is_empty()), "replay_trace"),
        on(spec.latency_target_us.is_some_and(|v| v > 0), "latency_target_us"),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// The engine's command line for one MapIO test, and what became of every knob.
pub fn translate(tool: Tool, spec: &TestSpec, c: &Ctx) -> Result<Translation, String> {
    if spec.bs == 0 || spec.qd == 0 { return Err("Block size and queue depth must be set.".into()); }
    let mut t = Translation::default();
    let threads = spec.threads.max(1);
    match tool {
        Tool::Fio => {
            t.args.extend([s("--name=mapio"), format!("--filename={}", crate::bench::fio_filename(std::path::Path::new(&c.target))), format!("--size={}M", c.size_mb)]);
            let (rw, mix) = if spec.trim_pct == Some(100) { (if spec.seq { "trim".to_string() } else { "randtrim".to_string() }, None) } else { fio_rw(spec) };
            t.add("seq/read_pct", "exact", &[format!("--rw={rw}")]);
            if let Some(m) = mix { t.add("read_pct", "exact", &[format!("--rwmixread={m}")]); }
            match spec.trim_pct.unwrap_or(0) {
                0 | 100 => {}
                _ => t.unsupported("trim_pct", "fio mixes trims only with verify; a partial share is not translated"),
            }
            match size_mix_arg(spec)? {
                Some(split) => t.add("size_mix", "exact", &[format!("--bssplit={split}")]),
                None => t.add("bs", "exact", &[format!("--bs={}", spec.bs)]),
            }
            t.add("qd", "exact", &[format!("--iodepth={}", spec.qd)]);
            t.add("threads", "exact", &[format!("--numjobs={threads}"), s("--group_reporting")]);
            t.add("backend", if c.ioengine.is_empty() { "approximate" } else { "exact" }, &[format!("--ioengine={}", if c.ioengine.is_empty() { "psync" } else { &c.ioengine })]);
            if c.ioengine.eq_ignore_ascii_case("windowsaio") {
                t.args.push(s("--thread"));
            }
            t.add("unbuffered", "exact", &[format!("--direct={}", c.unbuffered as u8)]);
            if c.write_through { t.add("write_through", "exact", &[s("--sync=1")]); }
            t.add("runtime", "exact", &[format!("--runtime={}", c.secs), s("--time_based"), format!("--ramp_time={}", c.ramp_s)]);
            t.add("seed", "exact", &[format!("--randseed={}", c.seed), s("--randrepeat=1")]);
            t.add("percentiles", "exact", &[s("--percentile_list=50:95:99:99.9:99.99:99.999"), s("--output-format=json")]);
            if !c.affinity_list.is_empty() {
                t.add("affinity_list", "exact", &[format!("--cpus_allowed={}", c.affinity_list.iter().map(u32::to_string).collect::<Vec<_>>().join(","))]);
            }
            if let Some(d) = spec.dist.as_deref().map(str::trim).filter(|d| !d.is_empty() && *d != "uniform") {
                t.add("dist", "exact", &[format!("--random_distribution={d}")]);
            }
            if let Some(p) = spec.compress_pct.filter(|p| *p > 0) { t.add("compress_pct", "exact", &[format!("--buffer_compress_percentage={p}")]); }
            if let Some(p) = spec.dedupe_pct.filter(|p| *p > 0) { t.add("dedupe_pct", "exact", &[format!("--dedupe_percentage={p}")]); }
            // MapIO stamps its own header; fio checks its own header with the nearest digest (fio's xxhash is XXH32,
            // MapIO's is XXH64). The same idea, not the same bytes, so approximate. A read-only row has no stamped write
            // to check, so it is refused.
            if c.verify != "off" {
                if spec.read_pct == 100 {
                    t.unsupported("verify", "a read-only row has no stamped writes to check");
                } else {
                    let fio_algo = match c.verify_algo.as_str() { "xxhash64" => "xxhash", "sha256" => "sha256", _ => "crc32c" };
                    t.add("verify", "approximate", &[format!("--verify={fio_algo}")]);
                }
            }
            // Both skip the accept-time clock read and report no submission/completion split.
            if spec.disable_slat {
                t.add("disable_slat", "exact", &[s("--disable_slat=1")]);
            }
        }
        Tool::DiskSpd => {
            t.args.extend([format!("-c{}M", c.size_mb)]);
            t.add("bs", "exact", &[format!("-b{}", spec.bs)]);
            t.add("qd", "exact", &[format!("-o{}", spec.qd)]);
            t.add("threads", "exact", &[format!("-t{threads}")]);
            t.add("seq/read_pct", "exact", &{
                let mut v = vec![format!("-w{}", 100 - spec.read_pct.min(100))];
                if !spec.seq { v.push(s("-r")); }
                v
            });
            t.add("runtime", "exact", &[format!("-d{}", c.secs), format!("-W{}", c.ramp_s), s("-C0")]);
            match (c.unbuffered, c.write_through) {
                (true, true) => t.add("unbuffered/write_through", "exact", &[s("-Sh")]),
                (true, false) => t.add("unbuffered", "exact", &[s("-Su")]),
                (false, true) => t.add("write_through", "exact", &[s("-Sw")]),
                (false, false) => {}
            }
            t.add("seed", "exact", &[format!("-z{}", c.seed % 0xFFFF_FFFF)]);
            t.add("percentiles", "exact", &[s("-L"), s("-Rxml")]);
            if !c.affinity_list.is_empty() {
                t.add("affinity_list", "exact", &[format!("-a{}", c.affinity_list.iter().map(u32::to_string).collect::<Vec<_>>().join(","))]);
            }
            for (k, on) in [("size_mix", spec.size_mix.as_ref().is_some_and(|m| !m.is_empty())), ("trim_pct", spec.trim_pct.unwrap_or(0) > 0), ("dist", spec.dist.as_deref().is_some_and(|d| !d.trim().is_empty() && d.trim() != "uniform")), ("compress_pct", spec.compress_pct.unwrap_or(0) > 0), ("dedupe_pct", spec.dedupe_pct.unwrap_or(0) > 0), ("verify", c.verify != "off")] {
                if on { t.unsupported(k, "DiskSpd has no equivalent"); }
            }
            t.args.push(c.target.clone());
        }
        Tool::Elbencho => {
            let mix = (1..100).contains(&spec.read_pct).then_some(spec.read_pct);
            let mode = if spec.read_pct == 100 { "-r" } else { "-w" };
            t.add("read_pct", "exact", &{
                let mut v = vec![s(mode)];
                if let Some(m) = mix { v.push(format!("--rwmixpct={m}")); }
                v
            });
            t.add("bs", "exact", &[format!("-b{}", spec.bs)]);
            t.add("threads", "exact", &[format!("-t{threads}")]);
            t.add("qd", "exact", &[format!("--iodepth={}", spec.qd)]);
            if !spec.seq { t.add("seq", "exact", &[s("--rand")]); }
            if c.unbuffered { t.add("unbuffered", "exact", &[s("--direct")]); }
            if c.ioengine == "io_uring" { t.add("backend", "exact", &[s("--iouring")]); }
            t.add("runtime", "exact", &[format!("-s{}M", c.size_mb), s("--infloop"), format!("--timelimit={}", c.secs)]);
            t.add("percentiles", "exact", &[s("--lat"), s("--latpercent"), s("--latpercent9s=3")]);
            for (k, on) in [("size_mix", spec.size_mix.as_ref().is_some_and(|m| !m.is_empty())), ("trim_pct", spec.trim_pct.unwrap_or(0) > 0), ("dist", spec.dist.as_deref().is_some_and(|d| !d.trim().is_empty() && d.trim() != "uniform")), ("compress_pct", spec.compress_pct.unwrap_or(0) > 0), ("dedupe_pct", spec.dedupe_pct.unwrap_or(0) > 0), ("verify", c.verify != "off"), ("affinity_list", !c.affinity_list.is_empty()), ("write_through", c.write_through), ("ramp", c.ramp_s > 0)] {
                if on { t.unsupported(k, "not translated for elbencho"); }
            }
            t.args.push(c.target.clone());
        }
    }
    for knob in untranslated_shape_knobs(spec) {
        t.unsupported(knob, "not passed to this engine; its figures do not compare with MapIO's");
    }
    Ok(t)
}

/// Records a reference run next to a native one.
pub fn manifest(found: &Found, t: &Translation) -> ExternalEngineManifest {
    ExternalEngineManifest {
        tool: found.tool.name().into(),
        version: found.version.clone().unwrap_or_default(),
        sha256: found.path.as_deref().and_then(|p| sha256_file(p).ok()).unwrap_or_default(),
        args: t.args.clone(),
        knob_translation: t.knobs.clone(),
    }
}

/// The figures every engine reports, in MapIO's units: MB/s of 1e6 bytes, IOPS and microseconds.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RefResult {
    pub mbps: f64,
    pub iops: f64,
    pub lat_avg_us: f64,
    pub p50_us: Option<f64>,
    pub p99_us: Option<f64>,
    pub p999_us: Option<f64>,
    pub p9999_us: Option<f64>,
    pub ops: u64,
}

fn pick_pct(map: Option<&serde_json::Map<String, serde_json::Value>>, q: f64) -> Option<f64> {
    map?.iter().find(|(k, _)| k.parse::<f64>().is_ok_and(|v| (v - q).abs() < 1e-6)).and_then(|(_, v)| v.as_f64())
}

/// Reads `fio --output-format=json` (with `--group_reporting`): both directions combined, latency in µs.
pub fn parse_fio_json(text: &str) -> Result<RefResult, String> {
    // fio may print notes before the JSON object.
    let start = text.find('{').ok_or("No JSON in the fio output.")?;
    let v: serde_json::Value = serde_json::from_str(&text[start..]).map_err(|e| format!("fio JSON: {e}"))?;
    let jobs = v["jobs"].as_array().filter(|j| !j.is_empty()).ok_or("fio reported no jobs.")?;
    let (mut bw, mut iops, mut ops, mut lat_sum) = (0f64, 0f64, 0u64, 0f64);
    let mut best: Option<&serde_json::Value> = None;
    for j in jobs {
        for dir in ["read", "write", "trim"] {
            let d = &j[dir];
            let n = d["total_ios"].as_u64().unwrap_or(0);
            if n == 0 { continue; }
            bw += d["bw_bytes"].as_f64().unwrap_or(0.0);
            iops += d["iops"].as_f64().unwrap_or(0.0);
            ops += n;
            lat_sum += d["lat_ns"]["mean"].as_f64().unwrap_or(0.0) * n as f64;
            if best.is_none_or(|b| b["total_ios"].as_u64().unwrap_or(0) < n) { best = Some(d); }
        }
    }
    if ops == 0 { return Err("fio completed no I/O.".into()); }
    // Percentiles come from the busiest direction (fio keeps them per direction, and they do not add up).
    let pm = best.and_then(|b| b["clat_ns"]["percentile"].as_object());
    let us = |q: f64| pick_pct(pm, q).map(|n| n / 1000.0);
    Ok(RefResult { mbps: bw / 1e6, iops, lat_avg_us: lat_sum / ops as f64 / 1000.0, p50_us: us(50.0), p99_us: us(99.0), p999_us: us(99.9), p9999_us: us(99.99), ops })
}

fn tag_values<'a>(xml: &'a str, tag: &str) -> Vec<&'a str> {
    let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(a) = rest.find(&open) {
        let after = &rest[a + open.len()..];
        let Some(b) = after.find(&close) else { break };
        out.push(after[..b].trim());
        rest = &after[b + close.len()..];
    }
    out
}

/// Reads `diskspd -Rxml -L`: totals over every thread's target, latency in µs. Follows the documented schema; not
/// checked against a real DiskSpd run.
pub fn parse_diskspd_xml(xml: &str) -> Result<RefResult, String> {
    let nums = |tag: &str| tag_values(xml, tag).into_iter().filter_map(|v| v.parse::<f64>().ok()).collect::<Vec<f64>>();
    let secs = nums("TestTimeSeconds").first().copied().filter(|s| *s > 0.0).ok_or("DiskSpd XML has no TestTimeSeconds.")?;
    // `Target` blocks hold each thread's own counters; the file-level BytesCount/IOCount repeat inside them.
    let (mut bytes, mut ios) = (0f64, 0f64);
    for tgt in xml.split("<Target>").skip(1) {
        let block = tgt.split("</Target>").next().unwrap_or("");
        bytes += tag_values(block, "BytesCount").first().and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
        ios += tag_values(block, "IOCount").first().and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
    }
    if ios <= 0.0 { return Err("DiskSpd completed no I/O.".into()); }
    let lat = nums("AverageTotalMilliseconds").first().copied()
        .or_else(|| { let (r, w) = (nums("AverageReadMilliseconds"), nums("AverageWriteMilliseconds")); r.first().or(w.first()).copied() })
        .unwrap_or(0.0);
    let mut pcts: Vec<(f64, f64)> = Vec::new();
    for b in xml.split("<Bucket>").skip(1) {
        let block = b.split("</Bucket>").next().unwrap_or("");
        let p = tag_values(block, "Percentile").first().and_then(|v| v.parse::<f64>().ok());
        let t = tag_values(block, "TotalMilliseconds").first().and_then(|v| v.parse::<f64>().ok());
        if let (Some(p), Some(t)) = (p, t) { pcts.push((p, t * 1000.0)); }
    }
    let at = |q: f64| pcts.iter().find(|(p, _)| (*p - q).abs() < 1e-6).map(|(_, t)| *t);
    Ok(RefResult { mbps: bytes / secs / 1e6, iops: ios / secs, lat_avg_us: lat * 1000.0, p50_us: at(50.0), p99_us: at(99.0), p999_us: at(99.9), p9999_us: at(99.99), ops: ios as u64 })
}

fn json_num(v: &serde_json::Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok())).filter(|x| x.is_finite())
}

/// Reads `elbencho --jsonfile` NDJSON output (validated against elbencho 3.4-3): numeric fields are encoded as strings
/// in `last_done`. When `want_read` is given, picks the matching `READ`/`WRITE` phase; otherwise uses the last phase.
pub fn parse_elbencho_json(text: &str, want_read: Option<bool>) -> Result<RefResult, String> {
    let mut phases: Vec<serde_json::Value> = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') { continue; }
        let v: serde_json::Value = serde_json::from_str(trimmed).map_err(|e| format!("elbencho JSON: {e}"))?;
        if v.get("phase_type").is_some() && v.get("last_done").is_some() {
            phases.push(v);
        }
    }
    if phases.is_empty() {
        return Err("No phase records found in elbencho JSON output.".into());
    }
    let chosen = match want_read {
        Some(true) => phases.iter().rev().find(|p| p["phase_type"].as_str().is_some_and(|s| s.eq_ignore_ascii_case("READ"))),
        Some(false) => phases.iter().rev().find(|p| p["phase_type"].as_str().is_some_and(|s| s.eq_ignore_ascii_case("WRITE"))),
        None => None,
    }
    .unwrap_or_else(|| phases.last().unwrap());
    let ld = &chosen["last_done"];
    let iops = json_num(&ld["iops"]).filter(|x| *x > 0.0).ok_or("elbencho completed no I/O.")?;
    let bytes_per_s = json_num(&ld["bytes/s"]).unwrap_or(0.0);
    let bytes = json_num(&ld["bytes"]).unwrap_or(0.0);
    let bs = json_num(&chosen["config"]["block_size"]).unwrap_or(0.0);
    let ops = if bs > 0.0 && bytes > 0.0 { (bytes / bs).round() as u64 } else { 0 };
    let lat = &ld["latency"]["IO"];
    let lat_avg_us = json_num(&lat["avg_us"]).unwrap_or(0.0);
    let pct_map = lat["percentiles_us"].as_object();
    let pct = |want: f64| -> Option<f64> {
        pct_map?.iter()
            .find(|(k, _)| k.parse::<f64>().is_ok_and(|p| (p - want).abs() < 1e-6))
            .and_then(|(_, v)| json_num(v))
    };
    Ok(RefResult {
        mbps: bytes_per_s / 1e6,
        iops,
        lat_avg_us,
        p50_us: pct(50.0),
        p99_us: pct(99.0),
        p999_us: pct(99.9),
        p9999_us: pct(99.99),
        ops,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench::SizeLine;

    fn ctx() -> Ctx {
        Ctx { target: "/dev/shm/x".into(), size_mb: 1024, secs: 10, ramp_s: 3, unbuffered: true, write_through: false, seed: 12345, affinity_list: vec![2, 4], ioengine: "io_uring".into(), verify: "off".into(), verify_algo: "crc32c".into() }
    }
    #[test]
    fn fio_gets_the_verify_digest_and_disable_slat() {
        let row = TestSpec { read_pct: 0, disable_slat: true, ..spec() };
        for (algo, want) in [("crc32c", "--verify=crc32c"), ("xxhash64", "--verify=xxhash"), ("sha256", "--verify=sha256"), ("bogus", "--verify=crc32c")] {
            let c = Ctx { verify: "on_read".into(), verify_algo: algo.into(), ..ctx() };
            let t = translate(Tool::Fio, &row, &c).unwrap();
            assert!(t.args.iter().any(|a| a == want), "{algo}: {:?}", t.args);
            assert!(t.args.iter().any(|a| a == "--disable_slat=1"), "{:?}", t.args);
        }
        let plain = translate(Tool::Fio, &spec(), &ctx()).unwrap();
        assert!(!plain.args.iter().any(|a| a.starts_with("--disable_slat") || a.starts_with("--verify")), "{:?}", plain.args);
    }
    fn mix() -> Vec<SizeLine> {
        vec![SizeLine { bs: 4096, pct: 50 }, SizeLine { bs: 16384, pct: 50 }]
    }
    fn spec() -> TestSpec {
        TestSpec { bs: 4096, qd: 32, threads: 4, seq: false, read_pct: 70, ..Default::default() }
    }

    #[test]
    fn versions_are_read_from_each_tools_own_text() {
        assert_eq!(parse_version(Tool::Fio, "fio-3.41\n"), Some((3, 41, "3.41".into())));
        assert_eq!(parse_version(Tool::DiskSpd, "\nUsage: diskspd [options]\nDISKSPD version 2.2.0 (2025/1/1)"), Some((2, 2, "2.2.0".into())));
        assert_eq!(parse_version(Tool::Elbencho, "elbencho 3.4-1 (Linux)"), Some((3, 4, "3.4-1".into())));
        // elbencho 3.4-3 can print a block with no version on the name line.
        assert_eq!(parse_version(Tool::Elbencho, "elbencho\n * Version: 3.4-3\n * Net protocol version: 3.4.2\n * Build date: Dec  9 2026 10:59:37\n"), Some((3, 4, "3.4-3".into())));
        assert_eq!(parse_version(Tool::Fio, "nonsense"), None);
    }

    #[test]
    fn an_empty_file_is_a_stub_and_an_old_tool_is_outdated() {
        let dir = std::env::temp_dir().join(format!("mapio-refeng-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let name = if cfg!(windows) { "fio.exe" } else { "fio" };
        std::fs::write(dir.join(name), b"").unwrap();
        let f = detect(Tool::Fio, std::slice::from_ref(&dir));
        assert!(matches!(f.status, Status::Stub | Status::Ok | Status::Outdated | Status::Unreadable), "an empty file never counts as the real tool first");
        if f.path.as_deref() == Some(dir.join(name).as_path()) { assert_eq!(f.status, Status::Stub); }
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(detect(Tool::Elbencho, &[PathBuf::from("/definitely/not/here")]).status, if which_elbencho() { Status::Ok } else { Status::Missing });
    }
    fn which_elbencho() -> bool { detect(Tool::Elbencho, &[]).path.is_some() }

    #[test]
    fn a_hash_is_never_accepted_without_a_pin() {
        let dir = std::env::temp_dir().join(format!("mapio-refhash-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a.bin");
        std::fs::write(&f, b"abc").unwrap();
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(sha256_hex(b"abc"), abc);
        assert!(verify_sha256(&f, None).is_err() && verify_sha256(&f, Some("")).is_err());
        assert!(verify_sha256(&f, Some("00")).is_err());
        assert_eq!(verify_sha256(&f, Some(&abc.to_uppercase())).unwrap(), abc);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(PINNED.iter().all(|p| p.sha256.is_none()), "no hash is pinned until one was checked against the release");
    }

    #[test]
    fn fio_gets_exact_translations_and_records_each_knob() {
        let t = translate(Tool::Fio, &TestSpec { dist: Some("zipf:1.2".into()), compress_pct: Some(50), ..spec() }, &ctx()).unwrap();
        for want in ["--rw=randrw", "--rwmixread=70", "--bs=4096", "--iodepth=32", "--numjobs=4", "--direct=1", "--runtime=10", "--ramp_time=3", "--randseed=12345", "--cpus_allowed=2,4", "--random_distribution=zipf:1.2", "--buffer_compress_percentage=50", "--ioengine=io_uring"] {
            assert!(t.args.iter().any(|a| a == want), "{want} in {:?}", t.args);
        }
        assert!(t.knobs.iter().all(|k| k.fidelity != "unsupported"));
        assert!(!t.args.iter().any(|a| a.starts_with("--disable_slat")), "main has no disable_slat knob; nothing is sent for it");
        let tr = translate(Tool::Fio, &TestSpec { trim_pct: Some(100), read_pct: 0, ..spec() }, &ctx()).unwrap();
        assert!(tr.args.iter().any(|a| a == "--rw=randtrim"));
        let part = translate(Tool::Fio, &TestSpec { trim_pct: Some(10), ..spec() }, &ctx()).unwrap();
        assert!(part.knobs.iter().any(|k| k.knob == "trim_pct" && k.fidelity == "unsupported"));
    }

    #[test]
    fn fio_size_mix_becomes_bssplit_and_a_bad_mix_is_refused() {
        let t = translate(Tool::Fio, &TestSpec { size_mix: Some(mix()), ..spec() }, &ctx()).unwrap();
        assert!(t.args.iter().any(|a| a == "--bssplit=4096/50:16384/50"), "{:?}", t.args);
        assert!(!t.args.iter().any(|a| a.starts_with("--bs=")), "bssplit replaces --bs: {:?}", t.args);
        assert!(t.knobs.iter().any(|k| k.knob == "size_mix" && k.fidelity == "exact"));
        // Percentages must add to 100, and sizes must be real: a bad mix is refused, not handed to fio.
        let short = TestSpec { size_mix: Some(vec![SizeLine { bs: 4096, pct: 40 }]), ..spec() };
        assert!(translate(Tool::Fio, &short, &ctx()).is_err());
        let zero = TestSpec { size_mix: Some(vec![SizeLine { bs: 0, pct: 100 }]), ..spec() };
        assert!(translate(Tool::Fio, &zero, &ctx()).is_err());
    }

    #[test]
    fn fio_verify_is_approximate_and_refused_on_a_read_only_row() {
        let on = translate(Tool::Fio, &spec(), &Ctx { verify: "on_read".into(), ..ctx() }).unwrap();
        assert!(on.args.iter().any(|a| a == "--verify=crc32c"), "{:?}", on.args);
        assert!(on.knobs.iter().any(|k| k.knob == "verify" && k.fidelity == "approximate"));
        let wtv = translate(Tool::Fio, &TestSpec { read_pct: 0, ..spec() }, &Ctx { verify: "write_then_verify".into(), ..ctx() }).unwrap();
        assert!(wtv.args.iter().any(|a| a == "--verify=crc32c"));
        let ro = translate(Tool::Fio, &TestSpec { read_pct: 100, ..spec() }, &Ctx { verify: "on_read".into(), ..ctx() }).unwrap();
        assert!(!ro.args.iter().any(|a| a.starts_with("--verify")), "a read-only row has nothing stamped to check");
        assert!(ro.knobs.iter().any(|k| k.knob == "verify" && k.fidelity == "unsupported"));
        let off = translate(Tool::Fio, &spec(), &ctx()).unwrap();
        assert!(!off.args.iter().any(|a| a.starts_with("--verify")));
    }

    #[test]
    fn knobs_main_has_but_this_translator_does_not_are_recorded_unsupported() {
        let t = translate(Tool::Fio, &TestSpec { rate_iops: Some(500), ..spec() }, &ctx()).unwrap();
        assert!(t.knobs.iter().any(|k| k.knob == "rate_iops" && k.fidelity == "unsupported"));
        let t = translate(Tool::Fio, &TestSpec { trim_mix_pct: Some(10), ..spec() }, &ctx()).unwrap();
        assert!(t.knobs.iter().any(|k| k.knob == "trim_mix_pct" && k.fidelity == "unsupported"));
    }

    #[test]
    fn diskspd_and_elbencho_say_what_they_cannot_do() {
        let sp = TestSpec { size_mix: Some(mix()), trim_pct: Some(5), ..spec() };
        let d = translate(Tool::DiskSpd, &sp, &Ctx { write_through: true, ..ctx() }).unwrap();
        assert!(d.args.iter().any(|a| a == "-Sh") && d.args.iter().any(|a| a == "-b4096") && d.args.iter().any(|a| a == "-w30") && d.args.iter().any(|a| a == "-r"));
        assert_eq!(d.args.last().map(String::as_str), Some("/dev/shm/x"));
        for k in ["size_mix", "trim_pct"] { assert!(d.knobs.iter().any(|x| x.knob == k && x.fidelity == "unsupported"), "{k}"); }
        let e = translate(Tool::Elbencho, &sp, &ctx()).unwrap();
        assert!(e.args.iter().any(|a| a == "-w") && e.args.iter().any(|a| a == "--rwmixpct=70") && e.args.iter().any(|a| a == "--rand") && e.args.iter().any(|a| a == "--direct"));
        let ro = translate(Tool::Elbencho, &TestSpec { read_pct: 100, ..spec() }, &ctx()).unwrap();
        assert!(ro.args.iter().any(|a| a == "-r") && !ro.args.iter().any(|a| a.starts_with("--rwmixpct")));
        assert!(translate(Tool::Fio, &TestSpec { bs: 0, ..spec() }, &ctx()).is_err());
    }

    #[test]
    fn fio_json_is_read_in_micro_units() {
        let json = r#"note
{"fio version":"fio-3.41","jobs":[{"read":{"total_ios":1000,"bw_bytes":4096000.0,"iops":1000.0,"lat_ns":{"mean":50000.0},"clat_ns":{"percentile":{"50.000000":40000,"99.000000":90000,"99.900000":120000,"99.990000":150000}}},"write":{"total_ios":0},"trim":{"total_ios":0}}]}"#;
        let r = parse_fio_json(json).unwrap();
        assert_eq!((r.ops, r.iops), (1000, 1000.0));
        assert!((r.mbps - 4.096).abs() < 1e-9 && (r.lat_avg_us - 50.0).abs() < 1e-9);
        assert_eq!((r.p50_us, r.p99_us, r.p999_us, r.p9999_us), (Some(40.0), Some(90.0), Some(120.0), Some(150.0)));
        assert!(parse_fio_json("{}").is_err() && parse_fio_json("no json").is_err());
    }

    #[test]
    fn diskspd_xml_sums_the_threads() {
        let xml = "<Results><TimeSpan><TestTimeSeconds>10.00</TestTimeSeconds><Thread><Target><BytesCount>40960000</BytesCount><IOCount>10000</IOCount></Target></Thread><Thread><Target><BytesCount>40960000</BytesCount><IOCount>10000</IOCount></Target></Thread><Latency><AverageTotalMilliseconds>0.050</AverageTotalMilliseconds><Bucket><Percentile>50</Percentile><TotalMilliseconds>0.040</TotalMilliseconds></Bucket><Bucket><Percentile>99</Percentile><TotalMilliseconds>0.090</TotalMilliseconds></Bucket></Latency></TimeSpan></Results>";
        let r = parse_diskspd_xml(xml).unwrap();
        assert!((r.mbps - 8.192).abs() < 1e-9 && (r.iops - 2000.0).abs() < 1e-9 && (r.lat_avg_us - 50.0).abs() < 1e-9);
        assert_eq!((r.p50_us, r.p99_us), (Some(40.0), Some(90.0)));
        assert!(parse_diskspd_xml("<Results/>").is_err());
    }

    #[test]
    fn elbencho_json_is_read_in_micro_units() {
        let ndjson = concat!(
            r#"{"phase_type":"WRITE","config":{"block_size":"4096","version":"3.4-3"},"last_done":{"elapsed_time_ms":"284","iops":"57544","bytes/s":"235702920","bytes":"67108864","latency":{"IO":{"min_us":"11","avg_us":"544","max_us":"110741","percentiles_us":{"1":"168","50":"214","75":"224","99":"452"}}}}}"#,
            "\n\n",
            r#"{"phase_type":"READ","config":{"block_size":"4096","version":"3.4-3"},"last_done":{"elapsed_time_ms":"32","iops":"507779","bytes/s":"2079863137","bytes":"67108864","latency":{"IO":{"min_us":"20","avg_us":"60","max_us":"214","percentiles_us":{"1":"42","50":"52","75":"72","99":"134"}}}}}"#
        );
        let r = parse_elbencho_json(ndjson, Some(true)).unwrap();
        assert_eq!(r.iops, 507779.0);
        assert!((r.mbps - 2079.863137).abs() < 1e-6);
        assert_eq!(r.lat_avg_us, 60.0);
        assert_eq!((r.p50_us, r.p99_us, r.p999_us, r.p9999_us), (Some(52.0), Some(134.0), None, None));
        assert_eq!(r.ops, 16384);
        let w = parse_elbencho_json(ndjson, Some(false)).unwrap();
        assert_eq!(w.iops, 57544.0);
        assert_eq!(w.p99_us, Some(452.0));
        assert!(parse_elbencho_json("not json", None).is_err());
    }

    /// Manual: runs the real fio on a RAM-backed file and reads its JSON. `MAPIO_FIO=/usr/bin/fio MAPIO_DIR=/dev/shm`.
    #[test]
    #[ignore = "runs the fio binary named in MAPIO_FIO for 2 s on a file in MAPIO_DIR: needs fio installed on the host"]
    fn live_fio_round_trip() {
        let (fio, dir) = (std::env::var("MAPIO_FIO").unwrap(), std::env::var("MAPIO_DIR").unwrap_or_else(|_| "/dev/shm".into()));
        let target = std::path::Path::new(&dir)
            .join(format!("mapio-ref-{}.tmp", std::process::id()))
            .to_string_lossy()
            .into_owned();
        // Pre-create the 64 MiB read file so read-only fio does not fail with ENOENT.
        let file = std::fs::File::create(&target).unwrap();
        file.set_len(64 * 1024 * 1024).unwrap();
        drop(file);
        // fio parses ':' as a multi-file separator on Windows unless escaped as '\:'.
        let fio_target = if cfg!(windows) {
            target.replace('\\', "/").replace(':', "\\:")
        } else {
            target.clone()
        };
        let c = Ctx { target: fio_target, size_mb: 64, secs: 2, ramp_s: 0, unbuffered: false, write_through: false, seed: 7, affinity_list: vec![], ioengine: if cfg!(windows) { "windowsaio".into() } else { "psync".into() }, verify: "off".into(), verify_algo: "crc32c".into() };
        let t = translate(Tool::Fio, &TestSpec { bs: 4096, qd: 1, threads: 1, seq: false, read_pct: 100, ..Default::default() }, &c).unwrap();
        let out = std::process::Command::new(fio).args(&t.args).output().unwrap();
        let _ = std::fs::remove_file(&target);
        let text = String::from_utf8_lossy(&out.stdout);
        let r = parse_fio_json(&text).unwrap_or_else(|e| panic!("{e}\n{text}\n{}", String::from_utf8_lossy(&out.stderr)));
        println!("{r:?}");
        assert!(r.iops > 0.0 && r.p99_us.is_some());
    }
}
