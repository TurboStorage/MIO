//! I/O engine picker: the engines this OS supports, detected at run time, and the seam that lets a later engine plug in
//! by name.
//!
//! An engine is one row of `ENGINES`. Two kinds exist:
//! - `Internal`: the engine is MapIO's own loop. `iocp` and `io_uring` are the batched defaults; `sync` (Windows) and
//!   `pread` (Linux) are the blocking one-request-at-a-time path (`sync_q1`). The names `iocp`, `sync`, `io_uring` and
//!   `pread_fallback` are the ones saved in every result (`TestResult::engine`); `pread` picked by hand records as `sync`,
//!   because it is the same blocking path.
//! - `External`: a separate program (fio, DiskSpd, elbencho) runs the row on the same test file, and its numbers are
//!   labelled with its name.
//!
//! Adding an engine: add a row to `ENGINES` with its name and OS, and a match arm wherever `Kind` is matched (the
//! compiler lists them). An engine is refused, with its reason, when it is not on this OS or its program is missing;
//! MapIO never substitutes another engine for a picked one.

use super::TestSpec;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    Windows,
    Linux,
}

pub fn current_os() -> Os {
    if cfg!(windows) {
        Os::Windows
    } else {
        Os::Linux
    }
}

/// External tools MapIO can run. `key` is the settings key for the tool's path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Fio,
    DiskSpd,
    Elbencho,
}

impl Tool {
    pub fn key(self) -> &'static str {
        match self {
            Tool::Fio => "fio",
            Tool::DiskSpd => "diskspd",
            Tool::Elbencho => "elbencho",
        }
    }
    /// Program names searched for on PATH, in order (Windows names first on Windows).
    pub fn program_names(self, os: Os) -> &'static [&'static str] {
        match (self, os) {
            (Tool::Fio, Os::Windows) => &["fio.exe"],
            (Tool::Fio, Os::Linux) => &["fio"],
            (Tool::DiskSpd, Os::Windows) => &["DiskSpd64.exe", "diskspd.exe"],
            (Tool::DiskSpd, Os::Linux) => &[],
            (Tool::Elbencho, Os::Windows) => &["elbencho.exe"],
            (Tool::Elbencho, Os::Linux) => &["elbencho"],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// MapIO's own loop. `sync_q1` selects the blocking one-request-at-a-time path.
    Internal { sync_q1: bool },
    /// A separate program. `fio_engine` is fio's `--ioengine` value (fio only).
    External {
        tool: Tool,
        fio_engine: Option<&'static str>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    /// The name saved in results and sent by the UI (`BenchConfig::io_engine`).
    pub name: &'static str,
    pub label: &'static str,
    /// `None` = every OS.
    pub os: Option<Os>,
    pub kind: Kind,
}

/// The seam. Engines planned on other branches (Windows IoRing, io_uring polled and registered, NVMe passthrough) join
/// here by name when they land; nothing else in the picker changes.
pub const ENGINES: &[Entry] = &[
    Entry {
        name: "iocp",
        label: "IOCP (overlapped, batched, default)",
        os: Some(Os::Windows),
        kind: Kind::Internal { sync_q1: false },
    },
    Entry {
        name: "sync",
        label: "Blocking ReadFile/WriteFile (QD1 only)",
        os: Some(Os::Windows),
        kind: Kind::Internal { sync_q1: true },
    },
    Entry {
        name: "io_uring",
        label: "io_uring (batched, default)",
        os: Some(Os::Linux),
        kind: Kind::Internal { sync_q1: false },
    },
    Entry {
        name: "pread",
        label: "pread/pwrite (blocking, QD1 only)",
        os: Some(Os::Linux),
        kind: Kind::Internal { sync_q1: true },
    },
    Entry {
        name: "fio-windowsaio",
        label: "fio --ioengine=windowsaio",
        os: Some(Os::Windows),
        kind: Kind::External {
            tool: Tool::Fio,
            fio_engine: Some("windowsaio"),
        },
    },
    Entry {
        name: "fio-io_uring",
        label: "fio --ioengine=io_uring",
        os: Some(Os::Linux),
        kind: Kind::External {
            tool: Tool::Fio,
            fio_engine: Some("io_uring"),
        },
    },
    Entry {
        name: "fio-libaio",
        label: "fio --ioengine=libaio",
        os: Some(Os::Linux),
        kind: Kind::External {
            tool: Tool::Fio,
            fio_engine: Some("libaio"),
        },
    },
    Entry {
        name: "diskspd",
        label: "DiskSpd (Windows, CDM-style command line)",
        os: Some(Os::Windows),
        kind: Kind::External {
            tool: Tool::DiskSpd,
            fio_engine: None,
        },
    },
    Entry {
        name: "elbencho",
        label: "elbencho (direct I/O)",
        os: None,
        kind: Kind::External {
            tool: Tool::Elbencho,
            fio_engine: None,
        },
    },
];

/// The engine a run uses when none is picked: what MapIO did before the picker existed.
pub fn default_name(os: Os) -> &'static str {
    match os {
        Os::Windows => "iocp",
        Os::Linux => "io_uring",
    }
}

pub fn find(name: &str) -> Option<&'static Entry> {
    ENGINES.iter().find(|e| e.name == name)
}

/// Engines listed for an OS, in table order.
pub fn for_os(os: Os) -> impl Iterator<Item = &'static Entry> {
    ENGINES
        .iter()
        .filter(move |e| e.os.is_none() || e.os == Some(os))
}

/// Whether a program found at `path` may be run: it must be a regular file with bytes in it, and not the 0-byte
/// `System32` stub that `where fio` finds on Windows (notes, 2026-11-23).
pub fn judge_program(path: &Path, len: Option<u64>, is_file: bool) -> Result<(), String> {
    if !is_file {
        return Err(format!("{} is not a file", path.display()));
    }
    let lower = path
        .to_string_lossy()
        .to_ascii_lowercase()
        .replace('/', "\\");
    if lower.contains("\\windows\\system32\\") {
        return Err(format!(
            "{} is in System32 (a stub on this PC); set the tool's path in settings",
            path.display()
        ));
    }
    match len {
        Some(0) => Err(format!(
            "{} is 0 bytes (a stub); set the tool's path in settings",
            path.display()
        )),
        Some(_) => Ok(()),
        None => Err(format!("{} could not be read", path.display())),
    }
}

/// Where a tool's program is: the settings path if one is set, else the first match on PATH.
pub fn locate_tool(
    tool: Tool,
    os: Os,
    settings_path: Option<&str>,
    path_var: &str,
) -> Result<PathBuf, String> {
    if let Some(p) = settings_path.map(str::trim).filter(|p| !p.is_empty()) {
        let path = PathBuf::from(p);
        return judge_at(&path).map(|_| path);
    }
    let dirs: Vec<PathBuf> = std::env::split_paths(path_var).collect();
    for name in tool.program_names(os) {
        for dir in &dirs {
            let cand = dir.join(name);
            if cand.exists() {
                return judge_at(&cand).map(|_| cand);
            }
        }
    }
    Err(format!(
        "{} was not found on PATH; set its path in settings",
        tool.key()
    ))
}

fn judge_at(path: &Path) -> Result<(), String> {
    let meta = std::fs::metadata(path).ok();
    judge_program(
        path,
        meta.as_ref().map(|m| m.len()),
        meta.as_ref().is_some_and(|m| m.is_file()),
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Availability {
    Available { program: Option<String> },
    Unavailable { reason: String },
}

/// Whether an engine can run here. `locate` finds an external tool's program (see `locate_tool`).
pub fn availability(
    entry: &Entry,
    os: Os,
    locate: &dyn Fn(Tool) -> Result<PathBuf, String>,
) -> Availability {
    if entry.os.is_some_and(|eos| eos != os) {
        let want = match entry.os {
            Some(Os::Windows) => "Windows",
            _ => "Linux",
        };
        return Availability::Unavailable {
            reason: format!("{} runs only on {want}", entry.name),
        };
    }
    match entry.kind {
        Kind::Internal { .. } => Availability::Available { program: None },
        Kind::External { tool, .. } => match locate(tool) {
            Ok(p) => Availability::Available {
                program: Some(p.display().to_string()),
            },
            Err(reason) => Availability::Unavailable { reason },
        },
    }
}

/// One engine as the picker shows it: available, or the reason it is not.
#[derive(serde::Serialize, Clone, Debug, PartialEq)]
pub struct EngineStatus {
    pub name: &'static str,
    pub label: &'static str,
    /// "internal" (MapIO's loop) or "external" (a separate program).
    pub kind: &'static str,
    pub default: bool,
    pub available: bool,
    pub reason: Option<String>,
    /// The external program that will run, when found.
    pub program: Option<String>,
}

/// Every engine listed for `os`, with availability decided by `locate`.
pub fn status_list_with(
    os: Os,
    locate: &dyn Fn(Tool) -> Result<PathBuf, String>,
) -> Vec<EngineStatus> {
    for_os(os)
        .map(|e| {
            let (available, reason, program) = match availability(e, os, locate) {
                Availability::Available { program } => (true, None, program),
                Availability::Unavailable { reason } => (false, Some(reason), None),
            };
            let kind = if matches!(e.kind, Kind::Internal { .. }) {
                "internal"
            } else {
                "external"
            };
            EngineStatus {
                name: e.name,
                label: e.label,
                kind,
                default: e.name == default_name(os),
                available,
                reason,
                program,
            }
        })
        .collect()
}

/// `status_list_with` for this machine: tool paths from the UI's settings, else PATH.
pub fn status_list(tool_paths: &std::collections::BTreeMap<String, String>) -> Vec<EngineStatus> {
    let os = current_os();
    let path_var = std::env::var("PATH").unwrap_or_default();
    status_list_with(os, &|tool| {
        locate_tool(
            tool,
            os,
            tool_paths.get(tool.key()).map(String::as_str),
            &path_var,
        )
    })
}

/// Engine names must be unique: a result records only the name.
#[cfg(test)]
pub(crate) fn duplicate_name(entries: &[Entry]) -> Option<&'static str> {
    entries.iter().enumerate().find_map(|(i, e)| {
        entries[..i]
            .iter()
            .any(|o| o.name == e.name)
            .then_some(e.name)
    })
}

/// `resolve` with this machine's OS, PATH and the tool paths the settings hold (`BenchConfig::tool_paths`).
pub fn resolve_for_run(cfg: &super::BenchConfig) -> Result<&'static Entry, String> {
    let os = current_os();
    let path_var = std::env::var("PATH").unwrap_or_default();
    resolve(cfg, os, &|tool| {
        locate_tool(
            tool,
            os,
            cfg.tool_paths.get(tool.key()).map(String::as_str),
            &path_var,
        )
    })
}

/// The engine a run asked for: the picked name, or the OS default. Refused with a reason when the name is unknown, the
/// engine is not on this OS, its external program is missing, or it contradicts the legacy `sync_q1` flag.
pub fn resolve(
    cfg: &super::BenchConfig,
    os: Os,
    locate: &dyn Fn(Tool) -> Result<PathBuf, String>,
) -> Result<&'static Entry, String> {
    let name = cfg
        .io_engine
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .unwrap_or(default_name(os));
    let Some(entry) = find(name) else {
        let names: Vec<&str> = for_os(os).map(|e| e.name).collect();
        return Err(format!(
            "Unknown I/O engine \"{name}\"; this system offers {}.",
            names.join(", ")
        ));
    };
    if let Availability::Unavailable { reason } = availability(entry, os, locate) {
        return Err(format!("I/O engine {name} is not available: {reason}."));
    }
    if let Kind::Internal { sync_q1: want } = entry.kind {
        if cfg.io_engine.is_some() && cfg.sync_q1 && !want {
            return Err(format!(
                "I/O engine {name} conflicts with the blocking-path switch (sync_q1); pick one."
            ));
        }
    }
    Ok(entry)
}

/// Run-level options an external engine cannot take (warm-up, SPRandom, the experiment switches). Refused before any file
/// is touched. Internal engines take every option.
pub fn check_run(entry: &Entry, cfg: &super::BenchConfig) -> Result<(), String> {
    let Kind::External { tool, .. } = entry.kind else {
        return Ok(());
    };
    let why = if cfg.warmup {
        Some("the warm-up pass")
    } else if cfg.sweep.is_some() {
        Some("sweeps")
    } else if cfg.verify.is_on() {
        Some("data verification")
    } else if cfg.drive_telemetry {
        Some("drive telemetry")
    } else if cfg.sprandom || cfg.tests.iter().any(|t| t.is_sprandom()) {
        Some("SPRandom preconditioning")
    } else if cfg.tuning != super::Tuning::default() {
        Some("the experiment switches (tuning)")
    } else if !cfg.unbuffered {
        Some("buffered I/O (external engines always use direct I/O)")
    } else if cfg.sync_q1 || cfg.per_entry_stamp {
        Some("the internal blocking-path or timestamp switches")
    } else if !matches!(cfg.affinity, super::Affinity::Auto | super::Affinity::None)
        || cfg.affinity_start != 0
        || !cfg.affinity_list.is_empty()
    {
        Some("CPU affinity")
    } else if cfg.numa != super::NumaPlacement::default() {
        Some("NUMA placement")
    } else if cfg.large_pages {
        Some("large-page buffers")
    } else if cfg.separate_buffers {
        Some("separate buffers")
    } else if cfg.seed.is_some() {
        Some("a fixed random-offset seed")
    } else if cfg.write_through && tool != Tool::DiskSpd && cfg.tests.iter().any(|t| t.read_pct < 100) {
        Some("write-through (only DiskSpd has a matching switch)")
    } else {
        None
    };
    match why {
        Some(w) => Err(format!(
            "the {} engine does not run {w}; turn it off or pick an internal engine.",
            entry.name
        )),
        None => Ok(()),
    }
}

/// The program an external tool runs: the settings path if set (judged, never replaced by PATH), else PATH.
pub fn program_for(
    cfg: &super::BenchConfig,
    tool: Tool,
    os: Os,
    path_var: &str,
) -> Result<PathBuf, String> {
    locate_tool(
        tool,
        os,
        cfg.tool_paths.get(tool.key()).map(String::as_str),
        path_var,
    )
}

/// Checks one row against the engine it will run on. Refusals name the row and the reason; nothing is substituted.
pub fn check_row(
    entry: &Entry,
    spec: &TestSpec,
    pattern: &str,
    raw_target: bool,
    existing_file: bool,
) -> Result<(), String> {
    // A phase step (SPRandom, TRIM, idle) is MapIO's own phase, not an I/O row an external tool can run.
    if spec.is_phase_step() && matches!(entry.kind, Kind::External { .. }) {
        return Err(format!("{}: a {} step is run by MapIO's own engine; an external engine cannot run it. Pick an internal engine for this run.", spec.name, spec.kind()));
    }
    // Phase steps have no queue depth, block size or pinning of their own: the I/O row checks do not describe them.
    if spec.is_phase_step() {
        return Ok(());
    }
    let qd = spec.qd.max(1);
    match entry.kind {
        Kind::Internal { sync_q1: true } if qd != 1 => Err(format!(
            "{}: the {} engine runs one request at a time; this row has queue depth {qd}. Set QD 1 on the row or pick a batched engine.",
            spec.name, entry.name
        )),
        Kind::Internal { .. } => Ok(()),
        Kind::External { tool, .. } => {
            let why = if raw_target {
                Some("a raw device (external tools run on a test file only)")
            } else if existing_file {
                Some("an existing file (external tools would write to it)")
            } else if spec.trim_pct.unwrap_or(0) > 0 || spec.pre || spec.split_bytes {
                Some("TRIM, preconditioning or split bytes")
            } else if spec.steady.is_some() || spec.steady_metric.is_some() || spec.min_ops.is_some() || spec.min_bytes.is_some() || spec.delay_s.is_some() {
                Some("steady-state, min-ops, min-bytes or idle-delay rules")
            } else if spec.rate_iops.is_some() || spec.rate_mbps.is_some() || spec.think_us.is_some() || spec.arrival.is_some() {
                Some("pacing or think time")
            } else if spec.flush || spec.fsync_every.unwrap_or(0) > 0 {
                Some("flush or fsync")
            } else if spec.offset_mb.unwrap_or(0) > 0 || spec.range_mb.is_some() {
                Some("a restricted file offset or range")
            } else if spec.dist.is_some() || spec.no_repeat {
                Some("a random-offset distribution or no-repeat map")
            } else if spec.compress_pct.unwrap_or(0) > 0 || spec.dedupe_pct.unwrap_or(0) > 0 || spec.refill_pct.unwrap_or(0) > 0 {
                Some("compressibility, deduplication or per-write refill settings")
            } else if spec.replay_trace.is_some() || spec.replay_scale.is_some() || spec.replay_idle_cap_ms.is_some() || spec.record_trace.is_some() || spec.size_mix.is_some() || spec.burst.is_some() || spec.burst_delay_us.is_some() {
                Some("trace, block-size mix or burst behavior")
            } else if spec.trim_pct.unwrap_or(0) > 0 || spec.trim_mix_pct.unwrap_or(0) > 0 || spec.trim_opt_in.unwrap_or(false) {
                Some("TRIM settings")
            } else if spec.error_budget.unwrap_or(0) > 0 {
                Some("an error budget")
            } else if spec.file_count.is_some_and(|n| n > 1) {
                // The tool is handed the run's one test file; it would run the row on that file, not on file_count files.
                Some("several test files (file_count above 1)")
            } else if spec.align.is_some() && (tool != Tool::DiskSpd || spec.seq) {
                Some("custom block alignment (only DiskSpd receives this setting)")
            } else if tool == Tool::Elbencho && spec.read_pct > 0 && spec.read_pct < 100 {
                Some("a mixed read/write row (elbencho runs pure reads or pure writes)")
            } else if tool == Tool::Elbencho && spec.ramp.unwrap_or(0) > 0 {
                Some("ramp-up (elbencho has no ramp)")
            } else if pattern != "random" {
                Some("a data pattern other than random (the tool writes its own data)")
            } else {
                None
            };
            match why {
                Some(w) => Err(format!("{}: the {} engine ({}) does not run {w}; pick an internal engine for this row.", spec.name, entry.name, tool.key())),
                None => Ok(()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(qd: u32) -> TestSpec {
        TestSpec {
            name: "R4K_Q1".into(),
            bs: 4096,
            qd,
            threads: 1,
            read_pct: 100,
            ..Default::default()
        }
    }
    /// The message `locate_tool` gives when nothing is found (the same text, so the reason is checked as it reads).
    fn never(t: Tool) -> Result<PathBuf, String> {
        Err(format!(
            "{} was not found on PATH; set its path in settings",
            t.key()
        ))
    }
    fn found(_: Tool) -> Result<PathBuf, String> {
        Ok(PathBuf::from("C:\\tools\\fio.exe"))
    }

    #[test]
    fn registry_names_are_unique() {
        assert_eq!(duplicate_name(ENGINES), None);
    }

    #[test]
    fn each_os_lists_its_recorded_internal_engines() {
        let win: Vec<&str> = for_os(Os::Windows).map(|e| e.name).collect();
        let lin: Vec<&str> = for_os(Os::Linux).map(|e| e.name).collect();
        assert!(
            win.contains(&"iocp")
                && win.contains(&"sync")
                && !win.contains(&"io_uring")
                && !win.contains(&"pread")
        );
        assert!(
            lin.contains(&"io_uring")
                && lin.contains(&"pread")
                && !lin.contains(&"iocp")
                && !lin.contains(&"sync")
        );
    }

    #[test]
    fn defaults_are_the_batched_engines() {
        assert_eq!(default_name(Os::Windows), "iocp");
        assert_eq!(default_name(Os::Linux), "io_uring");
        assert_eq!(
            find("iocp").unwrap().kind,
            Kind::Internal { sync_q1: false }
        );
    }

    #[test]
    fn the_blocking_engines_take_the_sync_q1_path() {
        assert_eq!(find("sync").unwrap().kind, Kind::Internal { sync_q1: true });
        assert_eq!(
            find("pread").unwrap().kind,
            Kind::Internal { sync_q1: true }
        );
    }

    #[test]
    fn an_engine_on_the_other_os_is_unavailable_with_its_reason() {
        let e = find("iocp").unwrap();
        assert_eq!(
            availability(e, Os::Linux, &never),
            Availability::Unavailable {
                reason: "iocp runs only on Windows".into()
            }
        );
        assert_eq!(
            availability(e, Os::Windows, &never),
            Availability::Available { program: None }
        );
    }

    #[test]
    fn an_external_engine_without_its_program_says_why() {
        let e = find("fio-windowsaio").unwrap();
        match availability(e, Os::Windows, &never) {
            Availability::Unavailable { reason } => assert!(
                reason.contains("fio") && reason.contains("settings"),
                "{reason}"
            ),
            other => panic!("expected unavailable, got {other:?}"),
        }
        assert_eq!(
            availability(e, Os::Windows, &found),
            Availability::Available {
                program: Some("C:\\tools\\fio.exe".into())
            }
        );
    }

    #[test]
    fn a_zero_byte_program_is_refused_as_a_stub() {
        let err = judge_program(Path::new("D:\\tools\\fio.exe"), Some(0), true).unwrap_err();
        assert!(err.contains("0 bytes"), "{err}");
    }

    #[test]
    fn a_program_in_system32_is_refused_even_with_bytes() {
        let err =
            judge_program(Path::new("C:\\Windows\\System32\\fio.exe"), Some(10), true).unwrap_err();
        assert!(err.contains("System32"), "{err}");
    }

    #[test]
    fn a_real_program_outside_system32_is_accepted() {
        assert_eq!(
            judge_program(Path::new("E:\\tools\\fio\\fio.exe"), Some(6_825_043), true),
            Ok(())
        );
        assert!(judge_program(Path::new("E:\\tools"), Some(4096), false).is_err());
    }

    #[test]
    fn a_blocking_engine_refuses_a_row_above_queue_depth_one_by_name() {
        let e = find("sync").unwrap();
        let err = check_row(e, &row(4), "random", false, false).unwrap_err();
        assert!(
            err.contains("R4K_Q1") && err.contains("queue depth 4"),
            "{err}"
        );
    }

    #[test]
    fn a_blocking_engine_accepts_queue_depth_one() {
        assert_eq!(
            check_row(find("pread").unwrap(), &row(1), "random", false, false),
            Ok(())
        );
    }

    #[test]
    fn the_picker_lists_this_os_with_the_default_marked_and_reasons_for_the_rest() {
        let list = status_list_with(Os::Linux, &never);
        let names: Vec<&str> = list.iter().map(|s| s.name).collect();
        assert_eq!(
            names,
            [
                "io_uring",
                "pread",
                "fio-io_uring",
                "fio-libaio",
                "elbencho"
            ]
        );
        let io_uring = &list[0];
        assert!(
            io_uring.default
                && io_uring.available
                && io_uring.reason.is_none()
                && io_uring.kind == "internal"
        );
        let fio = list.iter().find(|s| s.name == "fio-io_uring").unwrap();
        assert!(
            !fio.available
                && fio.kind == "external"
                && fio.reason.as_deref().unwrap().contains("fio")
        );
    }

    #[test]
    fn the_picker_shows_the_program_that_will_run() {
        let list = status_list_with(Os::Windows, &found);
        let diskspd = list.iter().find(|s| s.name == "diskspd").unwrap();
        assert!(diskspd.available && diskspd.program.as_deref() == Some("C:\\tools\\fio.exe"));
    }

    #[test]
    fn a_tool_on_path_is_found_and_a_stub_on_path_is_refused_with_the_reason() {
        let dir = super::super::test_root().join("engines-locate");
        std::fs::create_dir_all(&dir).unwrap();
        let stub = dir.join("fio.exe");
        std::fs::write(&stub, b"").unwrap();
        let path_var = dir.display().to_string();
        let err = locate_tool(Tool::Fio, Os::Windows, None, &path_var).unwrap_err();
        assert!(err.contains("0 bytes"), "{err}");
        std::fs::write(&stub, b"MZ-fixture").unwrap();
        assert_eq!(
            locate_tool(Tool::Fio, Os::Windows, None, &path_var).unwrap(),
            stub
        );
        // A path in the settings wins over PATH, and is judged the same way.
        assert_eq!(
            locate_tool(
                Tool::Fio,
                Os::Windows,
                Some(&stub.display().to_string()),
                ""
            )
            .unwrap(),
            stub
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn cfg_with(io_engine: Option<&str>, sync_q1: bool) -> super::super::BenchConfig {
        super::super::BenchConfig {
            io_engine: io_engine.map(str::to_string),
            sync_q1,
            unbuffered: true,
            no_retest: true,
            ..Default::default()
        }
    }

    #[test]
    fn no_pick_resolves_to_the_os_default() {
        assert_eq!(
            resolve(&cfg_with(None, false), Os::Windows, &never)
                .unwrap()
                .name,
            "iocp"
        );
        assert_eq!(
            resolve(&cfg_with(None, false), Os::Linux, &never)
                .unwrap()
                .name,
            "io_uring"
        );
    }

    #[test]
    fn an_unknown_name_is_refused_and_lists_what_this_os_offers() {
        let err = resolve(&cfg_with(Some("ioring"), false), Os::Windows, &never).unwrap_err();
        assert!(
            err.contains("Unknown I/O engine \"ioring\"")
                && err.contains("iocp")
                && !err.contains("io_uring"),
            "{err}"
        );
    }

    #[test]
    fn a_picked_engine_on_the_other_os_is_refused_not_substituted() {
        let err = resolve(&cfg_with(Some("io_uring"), false), Os::Windows, &never).unwrap_err();
        assert!(err.contains("io_uring") && err.contains("Linux"), "{err}");
    }

    #[test]
    fn a_picked_external_engine_with_no_program_is_refused_with_the_reason() {
        let err = resolve(&cfg_with(Some("diskspd"), false), Os::Windows, &never).unwrap_err();
        assert!(
            err.contains("not available") && err.contains("settings"),
            "{err}"
        );
        assert_eq!(
            resolve(&cfg_with(Some("diskspd"), false), Os::Windows, &found)
                .unwrap()
                .name,
            "diskspd"
        );
    }

    #[test]
    fn picking_a_batched_engine_while_the_blocking_switch_is_on_is_a_conflict() {
        let err = resolve(&cfg_with(Some("iocp"), true), Os::Windows, &never).unwrap_err();
        assert!(err.contains("conflicts"), "{err}");
        assert_eq!(
            resolve(&cfg_with(Some("sync"), true), Os::Windows, &never)
                .unwrap()
                .name,
            "sync"
        );
    }

    #[test]
    fn elbencho_refuses_mixed_rows_and_ramp_up_it_cannot_run() {
        let e = find("elbencho").unwrap();
        let mixed = TestSpec {
            read_pct: 70,
            ..row(4)
        };
        assert!(check_row(e, &mixed, "random", false, false)
            .unwrap_err()
            .contains("pure reads or pure writes"));
        let ramped = TestSpec {
            ramp: Some(5),
            ..row(4)
        };
        assert!(check_row(e, &ramped, "random", false, false)
            .unwrap_err()
            .contains("ramp"));
        assert_eq!(check_row(e, &row(4), "random", false, false), Ok(()));
    }

    #[test]
    fn an_external_run_refuses_options_the_tools_cannot_take() {
        let e = find("diskspd").unwrap();
        let warm = super::super::BenchConfig {
            warmup: true,
            ..cfg_with(Some("diskspd"), false)
        };
        assert!(check_run(e, &warm).unwrap_err().contains("warm-up"));
        let sprand = super::super::BenchConfig {
            sprandom: true,
            ..cfg_with(Some("diskspd"), false)
        };
        assert!(check_run(e, &sprand).unwrap_err().contains("SPRandom"));
        let wt_fio = super::super::BenchConfig {
            write_through: true,
            no_retest: true,
            ..cfg_with(Some("fio-windowsaio"), false)
        };
        let mut written = wt_fio.clone();
        written.tests = vec![TestSpec { read_pct: 0, ..row(4) }];
        assert!(check_run(find("fio-windowsaio").unwrap(), &written)
            .unwrap_err()
            .contains("write-through"));
        // It says nothing about a run that only reads, as the short file-read check of the setup page.
        let mut only_read = wt_fio;
        only_read.tests = vec![TestSpec { read_pct: 100, ..row(4) }];
        assert_eq!(check_run(find("fio-windowsaio").unwrap(), &only_read), Ok(()));
        let affinity = super::super::BenchConfig {
            affinity: super::super::Affinity::RoundRobin,
            no_retest: true,
            ..cfg_with(Some("diskspd"), false)
        };
        assert!(check_run(e, &affinity)
            .unwrap_err()
            .contains("CPU affinity"));
        // auto (the default) and an explicit none ask for no pinning: an external tool can run them.
        for a in [super::super::Affinity::Auto, super::super::Affinity::None] {
            let c = super::super::BenchConfig { affinity: a, no_retest: true, ..cfg_with(Some("diskspd"), false) };
            assert!(check_run(e, &c).map_or_else(|m| !m.contains("CPU affinity"), |_| true), "{a:?}");
        }
        let seeded = super::super::BenchConfig {
            seed: Some(4),
            ..cfg_with(Some("diskspd"), false)
        };
        assert!(check_run(e, &seeded)
            .unwrap_err()
            .contains("fixed random-offset seed"));
        let sync = super::super::BenchConfig {
            sync_q1: true,
            no_retest: true,
            ..cfg_with(Some("fio-windowsaio"), false)
        };
        assert!(check_run(find("fio-windowsaio").unwrap(), &sync)
            .unwrap_err()
            .contains("blocking-path"));
        let accepted = super::super::BenchConfig {
            no_retest: true,
            ..cfg_with(Some("diskspd"), false)
        };
        assert_eq!(check_run(e, &accepted), Ok(()));
        assert_eq!(
            check_run(find("iocp").unwrap(), &warm),
            Ok(()),
            "internal engines take every option"
        );
    }

    #[test]
    fn the_program_for_a_tool_comes_from_the_settings_path_first() {
        let cfg = super::super::BenchConfig {
            tool_paths: [("fio".to_string(), "C:\\tools\\fio-custom.exe".to_string())]
                .into_iter()
                .collect(),
            ..Default::default()
        };
        // The settings path is judged, so a missing file is refused with the reason (it does not fall back to PATH).
        let err = program_for(&cfg, Tool::Fio, Os::Windows, "").unwrap_err();
        assert!(
            err.contains("fio-custom.exe") || err.contains("not"),
            "{err}"
        );
    }

    #[test]
    fn an_external_engine_refuses_rows_it_cannot_express() {
        let e = find("fio-windowsaio").unwrap();
        assert!(check_row(e, &row(16), "random", true, false)
            .unwrap_err()
            .contains("raw device"));
        assert!(check_row(e, &row(16), "random", false, true)
            .unwrap_err()
            .contains("existing file"));
        assert!(check_row(e, &row(16), "zero", false, false)
            .unwrap_err()
            .contains("data pattern"));
        let paced = TestSpec {
            rate_iops: Some(100),
            ..row(16)
        };
        assert!(check_row(e, &paced, "random", false, false)
            .unwrap_err()
            .contains("pacing"));
        let offset = TestSpec {
            offset_mb: Some(1),
            ..row(16)
        };
        assert!(check_row(e, &offset, "random", false, false)
            .unwrap_err()
            .contains("offset or range"));
        let flushed = TestSpec {
            flush: true,
            ..row(16)
        };
        assert!(check_row(e, &flushed, "random", false, false)
            .unwrap_err()
            .contains("flush or fsync"));
        let replay_scale = TestSpec {
            replay_scale: Some(2.0),
            ..row(16)
        };
        assert!(check_row(e, &replay_scale, "random", false, false)
            .unwrap_err()
            .contains("trace"));
        let many = TestSpec {
            file_count: Some(16),
            ..row(16)
        };
        assert!(check_row(e, &many, "random", false, false)
            .unwrap_err()
            .contains("several test files"));
        let one = TestSpec {
            file_count: Some(1),
            ..row(16)
        };
        assert_eq!(check_row(e, &one, "random", false, false), Ok(()));
        assert_eq!(check_row(e, &row(16), "random", false, false), Ok(()));
    }
}
