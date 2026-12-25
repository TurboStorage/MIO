//! Controlled parity harness: MapIO's native engine against a reference engine (fio, DiskSpd), alternating runs of the
//! same workload on the same target, with paired 95% intervals and the reference's own noise as the yardstick.
//!
//!   parity-harness --tool fio --path /dev/shm --pairs 5 --bs 4096 --qd 32 --threads 4 --rand --read-pct 100 \
//!                  --affinity 2,4,6,8 --out ./parity-out [--tool-bin /usr/bin/fio] [--allow-outdated]
//!                  [--compat-tuning '{"loop_mode":"lookaside"}']
//!
//! It runs on files only (never a raw device), writes `report.json` and `report.md` into `--out`, and exits 0 when
//! every gate passes, 1 when one fails, 2 on an error before a verdict. Peak Native is never throttled: the compat
//! series only changes the `tuning` MapIO already offers.

use mapio_lib::bench::TestSpec;
use mapio_lib::parity_stats::{cv_pct, gate, paired_rel_diff, peak_not_below, Kind, RelDiff};
use mapio_lib::ref_engines::{self, Ctx, RefResult, Status, Tool};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
struct Args {
    tool: Tool,
    tool_bin: Option<PathBuf>,
    allow_outdated: bool,
    /// Extra arguments appended to the reference tool's command line (recorded in the report).
    ref_extra: Vec<String>,
    /// Optional second reference arm with these extra arguments (e.g. "--gtod_reduce=1 --disable_clat=1") for A/B in one session.
    ref_ab: Vec<String>,
    bench_bin: Option<PathBuf>,
    path: String,
    pairs: usize,
    secs: u32,
    ramp: u32,
    size_mb: u64,
    bs: u64,
    qd: u32,
    threads: u32,
    seq: bool,
    read_pct: u32,
    affinity: Vec<u32>,
    compat: Option<Value>,
    seed: u64,
    out: PathBuf,
}

fn usage() -> ! {
    eprintln!("Usage: parity-harness --tool fio|diskspd --path <folder on the target> --out <folder> [--pairs 5] [--secs 10] [--ramp 3]\n  [--size-mb 1024] [--bs 4096] [--qd 32] [--threads 4] [--rand|--seq] [--read-pct 100] [--affinity 2,4,6,8]\n  [--tool-bin <exe>] [--bench-bin <mapio-bench>] [--allow-outdated] [--compat-tuning <json>] [--fio-matched]\n  [--ref-extra '<flags>'] [--ref-ab '<flags>'] [--seed 12345]");
    std::process::exit(2)
}

fn parse_args() -> Args {
    parse_args_from(std::env::args().skip(1))
}

fn parse_args_from(args_iter: impl IntoIterator<Item = String>) -> Args {
    let mut a = Args { tool: Tool::Fio, tool_bin: None, allow_outdated: false, ref_extra: vec![], ref_ab: vec![], bench_bin: None, path: String::new(), pairs: 5, secs: 10, ramp: 3, size_mb: 1024, bs: 4096, qd: 32, threads: 4, seq: false, read_pct: 100, affinity: vec![], compat: None, seed: 12345, out: PathBuf::new() };
    let argv: Vec<String> = args_iter.into_iter().collect();
    let mut i = 0;
    let val = |i: usize| argv.get(i + 1).cloned().unwrap_or_else(|| usage());
    while i < argv.len() {
        let mut step = 2;
        match argv[i].as_str() {
            "--tool" => a.tool = Tool::parse(&val(i)).unwrap_or_else(|| usage()),
            "--tool-bin" => a.tool_bin = Some(val(i).into()),
            "--bench-bin" => a.bench_bin = Some(val(i).into()),
            "--path" => a.path = val(i),
            "--pairs" => a.pairs = val(i).parse().unwrap_or_else(|_| usage()),
            "--secs" => a.secs = val(i).parse().unwrap_or_else(|_| usage()),
            "--ramp" => a.ramp = val(i).parse().unwrap_or_else(|_| usage()),
            "--size-mb" => a.size_mb = val(i).parse().unwrap_or_else(|_| usage()),
            "--bs" => a.bs = val(i).parse().unwrap_or_else(|_| usage()),
            "--qd" => a.qd = val(i).parse().unwrap_or_else(|_| usage()),
            "--threads" => a.threads = val(i).parse().unwrap_or_else(|_| usage()),
            "--read-pct" => a.read_pct = val(i).parse().unwrap_or_else(|_| usage()),
            "--seed" => a.seed = val(i).parse().unwrap_or_else(|_| usage()),
            "--affinity" => a.affinity = val(i).split(',').filter_map(|x| x.trim().parse().ok()).collect(),
            "--compat-tuning" => a.compat = Some(serde_json::from_str(&val(i)).unwrap_or_else(|e| { eprintln!("--compat-tuning: {e}"); usage() })),
            "--fio-matched" => {
                if a.compat.is_none() {
                    a.compat = Some(json!({"clock": "batch", "stats": "lean"}));
                }
                step = 1;
            }
            "--out" => a.out = val(i).into(),
            "--rand" => { a.seq = false; step = 1 }
            "--seq" => { a.seq = true; step = 1 }
            "--ref-extra" => a.ref_extra = val(i).split_whitespace().map(String::from).collect(),
            "--ref-ab" => a.ref_ab = val(i).split_whitespace().map(String::from).collect(),
            "--allow-outdated" => { a.allow_outdated = true; step = 1 }
            _ => usage(),
        }
        i += step;
    }
    if a.path.is_empty() || a.out.as_os_str().is_empty() { usage() }
    a
}

/// Every console tool the harness starts (powercfg, MapIO, the reference engine) runs without a console window on Windows.
fn hide_console(command: &mut std::process::Command) -> &mut std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    command
}

/// What was set on the machine for the run (recorded; the harness changes none of it).
fn env_lock(a: &Args) -> Value {
    let read = |p: &str| std::fs::read_to_string(p).ok().map(|s| s.trim().to_string());
    let mut v = json!({ "os": std::env::consts::OS, "arch": std::env::consts::ARCH, "affinity_list": a.affinity, "path": a.path });
    if cfg!(target_os = "linux") {
        v["kernel"] = read("/proc/sys/kernel/osrelease").into();
        v["governor"] = read("/sys/devices/system/cpu/cpu0/cpufreq/scaling_governor").into();
        v["epp"] = read("/sys/devices/system/cpu/cpu0/cpufreq/energy_performance_preference").into();
        v["intel_no_turbo"] = read("/sys/devices/system/cpu/intel_pstate/no_turbo").into();
        v["amd_boost"] = read("/sys/devices/system/cpu/cpufreq/boost").into();
        v["loadavg"] = read("/proc/loadavg").into();
        let mounts = std::fs::read_to_string("/proc/mounts").unwrap_or_default();
        let best = mounts.lines().filter_map(|l| { let f: Vec<&str> = l.split_whitespace().collect(); (f.len() > 2 && a.path.starts_with(f[1])).then(|| (f[1].len(), f[0].to_string(), f[2].to_string())) }).max();
        if let Some((_, dev, fs)) = best { v["target_device"] = dev.into(); v["target_fs"] = fs.into(); }
        v["irqbalance_running"] = std::fs::read_dir("/proc").map(|d| d.flatten().any(|e| std::fs::read_to_string(e.path().join("comm")).is_ok_and(|c| c.trim() == "irqbalance"))).unwrap_or(false).into();
    } else if cfg!(windows) {
        v["power_plan"] = hide_console(std::process::Command::new("powercfg").arg("/getactivescheme")).output().ok().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).into();
    }
    v
}

#[derive(Clone, Debug, Default)]
struct Sample {
    mbps: f64,
    iops: f64,
    lat_avg_us: Option<f64>,
    p99_us: Option<f64>,
    p999_us: Option<f64>,
    flags: Vec<String>,
    qd_device: Option<f64>,
}

fn pos_opt(v: Option<f64>) -> Option<f64> {
    v.filter(|x| x.is_finite() && *x > 0.0)
}

impl From<RefResult> for Sample {
    fn from(r: RefResult) -> Sample {
        Sample {
            mbps: r.mbps,
            iops: r.iops,
            lat_avg_us: pos_opt(Some(r.lat_avg_us)),
            p99_us: pos_opt(r.p99_us),
            p999_us: pos_opt(r.p999_us),
            flags: Vec::new(),
            qd_device: None,
        }
    }
}

fn mapio_config(a: &Args, tuning: Option<&Value>) -> Value {
    let mut test = serde_json::to_value(TestSpec { name: "parity".into(), bs: a.bs, qd: a.qd, threads: a.threads, seq: a.seq, read_pct: a.read_pct, ..Default::default() }).unwrap();
    test["ramp"] = a.ramp.into();
    test["secs"] = a.secs.into();
    let mut c = json!({ "drive": a.path, "size_mb": a.size_mb, "secs": a.secs, "label": "parity", "repeat": 1, "gap_ms": 1000, "pass_gap_ms": 0, "warmup": false, "seed": a.seed, "headline_policy": "median", "unbuffered": true, "write_through": false, "tests": [test] });
    if !a.affinity.is_empty() { c["affinity_list"] = json!(a.affinity); }
    if let Some(t) = tuning { c["tuning"] = t.clone(); }
    c
}

fn run_mapio(a: &Args, bin: &Path, tuning: Option<&Value>, tag: &str) -> Result<Sample, String> {
    let cfg = a.out.join(format!("{tag}.cfg.json"));
    let out = a.out.join(format!("{tag}.run.json"));
    std::fs::write(&cfg, serde_json::to_string_pretty(&mapio_config(a, tuning)).unwrap()).map_err(|e| e.to_string())?;
    // The quiet gate is a momentary CPU sample on a shared box: wait and retry it (never bypass it).
    let mut tries = 0;
    let run: Value = loop {
        let st = hide_console(std::process::Command::new(bin).arg("--config").arg(&cfg).arg("--out").arg(&out).stderr(std::process::Stdio::null())).status().map_err(|e| format!("{}: {e}", bin.display()))?;
        let run: Value = serde_json::from_str(&std::fs::read_to_string(&out).map_err(|e| format!("no result from MapIO: {e}"))?).map_err(|e| e.to_string())?;
        if st.success() && run["status"] == "completed" { break run; }
        if run["error"].as_str().is_some_and(|e| e.contains("quiet gate")) && tries < 30 {
            tries += 1;
            std::thread::sleep(std::time::Duration::from_secs(10));
            continue;
        }
        return Err(format!("MapIO run {tag} did not complete: status {}, {}", run["status"], run["error"]));
    };
    let r = &run["results"][0];
    let f = |k: &str| r[k].as_f64();
    let flags = r["flags"].as_array().map(|arr| arr.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default();
    Ok(Sample {
        mbps: f("mbps").ok_or("no mbps")? / 1e6,
        iops: f("iops").ok_or("no iops")?,
        lat_avg_us: pos_opt(f("lat_avg_us")),
        p99_us: pos_opt(f("p99_us")),
        p999_us: pos_opt(f("p999_us")),
        flags,
        qd_device: pos_opt(f("qd_device")),
    })
}

fn run_ref(a: &Args, exe: &Path, extra: &[String], tag: &str) -> Result<Sample, String> {
    let target = format!("{}{}mapio-parity-ref.bin", a.path.trim_end_matches(['/', '\\']), if a.path.contains('\\') { '\\' } else { '/' });
    let spec = TestSpec { bs: a.bs, qd: a.qd, threads: a.threads, seq: a.seq, read_pct: a.read_pct, ..Default::default() };
    let ctx = Ctx { target: target.clone(), size_mb: a.size_mb, secs: a.secs, ramp_s: a.ramp, unbuffered: true, write_through: false, seed: a.seed, affinity_list: a.affinity.clone(), ioengine: if cfg!(windows) { "windowsaio".into() } else { "io_uring".into() }, verify: "off".into(), verify_algo: "crc32c".into() };
    let t = ref_engines::translate(a.tool, &spec, &ctx)?;
    let mut args = t.args.clone();
    let elb_json = a.out.join(format!("{tag}.elbencho.json"));
    if a.tool == Tool::Fio { args.push("--unlink=1".into()); }
    if a.tool == Tool::Elbencho {
        let _ = std::fs::remove_file(&elb_json);
        if a.read_pct == 100 && !Path::new(&target).exists() {
            let prep = hide_console(std::process::Command::new(exe).args(["-w", "-b1m", &format!("-s{}M", a.size_mb), "-t1", "--direct", &target])).output().map_err(|e| format!("elbencho prepare: {e}"))?;
            if !prep.status.success() {
                return Err(format!("elbencho prepare failed: {}", String::from_utf8_lossy(&prep.stderr)));
            }
        }
        if let Some(pos) = args.pop() {
            args.push("--jsonfile".into());
            args.push(elb_json.display().to_string());
            args.extend(extra.iter().cloned());
            args.push(pos);
        }
    } else {
        args.extend(extra.iter().cloned());
    }
    let o = hide_console(std::process::Command::new(exe).args(&args)).output().map_err(|e| format!("{}: {e}", exe.display()))?;
    let _ = std::fs::remove_file(&target);
    let text = String::from_utf8_lossy(&o.stdout).to_string();
    let _ = std::fs::write(a.out.join(format!("{tag}.out.txt")), &text);
    match a.tool {
        Tool::Fio => ref_engines::parse_fio_json(&text).map(Into::into),
        Tool::DiskSpd => ref_engines::parse_diskspd_xml(&text).map(Into::into),
        Tool::Elbencho => {
            let jtxt = std::fs::read_to_string(&elb_json).map_err(|e| format!("elbencho jsonfile missing: {e}"))?;
            ref_engines::parse_elbencho_json(&jtxt, Some(a.read_pct == 100)).map(Into::into)
        }
    }
}

fn series(v: &[Sample], f: impl Fn(&Sample) -> Option<f64>) -> Vec<f64> { v.iter().map(|s| f(s).unwrap_or(f64::NAN)).collect() }

fn diff_json(d: &Option<RelDiff>, kind: Kind, cv_ref: f64) -> Value {
    match d {
        None => json!({ "status": "insufficient pairs" }),
        Some(d) => {
            let g = gate(d, kind, cv_ref);
            json!({ "n": d.n, "mean_pct": d.mean_pct, "lo_pct": d.lo_pct, "hi_pct": d.hi_pct, "tolerance_pct": g.tolerance_pct, "pass": g.pass, "noise_floor_limited": g.noise_floor_limited })
        }
    }
}

fn main() {
    let mut a = parse_args();
    if let Err(e) = std::fs::create_dir_all(&a.out) { eprintln!("{}: {e}", a.out.display()); std::process::exit(2); }
    let found = match &a.tool_bin {
        Some(p) => ref_engines::detect(a.tool, &[p.parent().map(Path::to_path_buf).unwrap_or_default()]),
        None => ref_engines::detect(a.tool, &[]),
    };
    let exe = match (&found.path, found.status) {
        (Some(p), Status::Ok) => p.clone(),
        (Some(p), Status::Outdated) if a.allow_outdated => p.clone(),
        (_, st) => { eprintln!("{} is not usable: {st:?} (version {:?}; need {:?}+). Use --allow-outdated to run an older release, recorded as such.", a.tool.name(), found.version, a.tool.min_version()); std::process::exit(2) }
    };
    let bench = a.bench_bin.clone().unwrap_or_else(|| { let mut p = std::env::current_exe().unwrap_or_default(); p.set_file_name(if cfg!(windows) { "mapio-bench.exe" } else { "mapio-bench" }); p });
    let (mut peak, mut compat, mut refs, mut ref_ab) = (Vec::<Sample>::new(), Vec::<Sample>::new(), Vec::<Sample>::new(), Vec::<Sample>::new());
    let wanted = a.pairs;
    let mut aborted: Option<String> = None;
    'pairs: for i in 0..wanted {
        // Alternate who goes first so a slow drift does not always favor the same side.
        let order: Vec<&str> = if i % 2 == 0 { vec!["peak", "compat", "ref", "ref_ab"] } else { vec!["ref_ab", "ref", "compat", "peak"] };
        for who in order {
            let tag = format!("{who}{i}");
            eprintln!("[{}/{}] {tag}", i + 1, wanted);
            let r = match who {
                "peak" => run_mapio(&a, &bench, None, &tag).map(|s| peak.push(s)),
                "compat" => match &a.compat { Some(t) => run_mapio(&a, &bench, Some(t), &tag).map(|s| compat.push(s)), None => Ok(()) },
                "ref_ab" => if a.ref_ab.is_empty() { Ok(()) } else { run_ref(&a, &exe, &a.ref_ab, &tag).map(|s| ref_ab.push(s)) },
                _ => run_ref(&a, &exe, &a.ref_extra, &tag).map(|s| refs.push(s)),
            };
            if let Err(e) = r { eprintln!("{tag}: {e}"); aborted = Some(format!("{tag}: {e}")); break 'pairs; }
        }
    }
    // An aborted pass keeps only the pairs that completed on every side, and says so; it can never pass the 5-pair rule.
    let mut n = peak.len().min(refs.len());
    if a.compat.is_some() { n = n.min(compat.len()); }
    if !a.ref_ab.is_empty() { n = n.min(ref_ab.len()); }
    if n < 2 { eprintln!("fewer than 2 complete pairs; no report"); std::process::exit(2); }
    peak.truncate(n); refs.truncate(n);
    compat.truncate(if a.compat.is_some() { n } else { 0 });
    ref_ab.truncate(if a.ref_ab.is_empty() { 0 } else { n });
    a.pairs = n;
    type Metric = (&'static str, Kind, fn(&Sample) -> Option<f64>);
    let metrics: [Metric; 5] = [("mbps", Kind::Central, |s| Some(s.mbps)), ("iops", Kind::Central, |s| Some(s.iops)), ("lat_avg_us", Kind::Central, |s| s.lat_avg_us), ("p99_us", Kind::Tail, |s| s.p99_us), ("p999_us", Kind::Tail, |s| s.p999_us)];
    let compat_lean = a.compat.as_ref().is_some_and(|t| t["stats"].as_str() == Some("lean"));
    let host_notes: Vec<String> = {
        let mut s = std::collections::BTreeSet::new();
        for p in peak.iter().chain(compat.iter()) {
            for f in &p.flags {
                if matches!(f.as_str(), "host_limited" | "quiet_gate_failed" | "worker_host_limited") {
                    s.insert(f.clone());
                }
            }
        }
        s.into_iter().collect()
    };
    let mut all_pass = a.pairs >= 5;
    let mut report = json!({
        "schema": 1,
        "environment": env_lock(&a),
        "tool": { "name": a.tool.name(), "path": exe.display().to_string(), "version": found.version, "status": format!("{:?}", found.status), "min_version": format!("{:?}", a.tool.min_version()) },
        "aborted": aborted,
        "ref_extra": a.ref_extra,
        "ref_ab_extra": a.ref_ab,
        "pairs_requested": wanted,
        "workload": { "bs": a.bs, "qd": a.qd, "threads": a.threads, "seq": a.seq, "read_pct": a.read_pct, "secs": a.secs, "ramp": a.ramp, "size_mb": a.size_mb, "pairs": a.pairs },
        "mapio_bench": bench.display().to_string(),
        "compat_tuning": a.compat,
        "mapio_flags": host_notes,
        "mapio_qd_device_peak": peak.iter().filter_map(|s| s.qd_device).collect::<Vec<_>>(),
        "metrics": {},
    });
    let mut md = format!("# Parity: MapIO vs {} {}\n\n{} pairs, {} B, QD{} x {} threads, {}, read {}%.\n", a.tool.name(), found.version.clone().unwrap_or_default(), a.pairs, a.bs, a.qd, a.threads, if a.seq { "sequential" } else { "random" }, a.read_pct);
    if !host_notes.is_empty() {
        md += &format!("\n> **Host warning:** MapIO flagged `{}` during this run; throughput/latency parity may be host-CPU or background-load limited.\n", host_notes.join(", "));
    }
    md += "\n| metric | series | mean vs ref % | 95% CI % | tolerance % | verdict |\n|---|---|---|---|---|---|\n";
    for (name, kind, f) in metrics {
        let r = series(&refs, f);
        let cv_ref = cv_pct(&r);
        let mut m = json!({ "cv_ref_pct": cv_ref, "ref": r, "peak": series(&peak, f) });
        let dp = paired_rel_diff(&series(&peak, f), &r);
        m["peak_vs_ref"] = diff_json(&dp, kind, cv_ref);
        let mut rows = vec![("peak", dp)];
        if !compat.is_empty() {
            let cs = series(&compat, f);
            let is_lat = name == "lat_avg_us" || name == "p99_us" || name == "p999_us";
            let uncollected = is_lat && compat_lean && cs.iter().all(|v| !v.is_finite());
            m["compat"] = json!(cs);
            if uncollected {
                m["compat_vs_ref"] = json!({ "status": "not collected (stats=lean)" });
                m["peak_not_below_compat"] = json!("not collected");
                rows.push(("compat", None));
            } else {
                let dc = paired_rel_diff(&cs, &r);
                m["compat_vs_ref"] = diff_json(&dc, kind, cv_ref);
                let pc = paired_rel_diff(&series(&peak, f), &cs);
                let ok = pc.is_some_and(|d| if is_lat { d.lo_pct <= cv_ref.max(1.0) } else { peak_not_below(&d, cv_ref) });
                m["peak_not_below_compat"] = ok.into();
                if !ok { all_pass = false; }
                rows.push(("compat", dc));
            }
        }
        if !ref_ab.is_empty() {
            let ab = series(&ref_ab, f);
            let d_ab_ref = paired_rel_diff(&ab, &r);
            let d_peak_ab = paired_rel_diff(&series(&peak, f), &ab);
            m["ref_ab"] = json!(ab);
            m["ref_ab_vs_ref"] = diff_json(&d_ab_ref, kind, cv_ref);
            m["peak_vs_ref_ab"] = diff_json(&d_peak_ab, kind, cv_ref);
        }
        for (label, d) in rows {
            match d {
                Some(d) => {
                    let g = gate(&d, kind, cv_ref);
                    if !g.pass { all_pass = false; }
                    md += &format!("| {name} | {label} | {:+.2} | {:+.2} .. {:+.2} | {:.2}{} | {} |\n", d.mean_pct, d.lo_pct, d.hi_pct, g.tolerance_pct, if g.noise_floor_limited { " (NOISE_FLOOR_LIMITED)" } else { "" }, if g.pass { "pass" } else { "FAIL" });
                }
                None => {
                    let is_lat = name == "lat_avg_us" || name == "p99_us" || name == "p999_us";
                    if label == "compat" && is_lat && compat_lean {
                        md += &format!("| {name} | {label} | n/a | n/a | n/a | not collected (stats=lean) |\n");
                    } else {
                        all_pass = false;
                        md += &format!("| {name} | {label} | n/a | n/a | n/a | not enough data |\n");
                    }
                }
            }
        }
        report["metrics"][name] = m;
    }
    if a.pairs < 5 { md += "\nFewer than 5 pairs: no verdict can pass.\n"; }
    report["pass"] = all_pass.into();
    md += &format!("\nOverall: **{}**\n", if all_pass { "PASS" } else { "FAIL" });
    let _ = std::fs::write(a.out.join("report.json"), serde_json::to_string_pretty(&report).unwrap());
    let _ = std::fs::write(a.out.join("report.md"), &md);
    println!("{md}");
    std::process::exit(if all_pass { 0 } else { 1 });
}
