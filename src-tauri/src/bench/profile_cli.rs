//! Headless entry for the drive profile: `mapio-bench drive-profile ...`. Parsing, the plan/confirm text and the
//! refusals live here (testable); the run itself is `profile_run`. The write cap is never typed: it is computed from the
//! drive (fills x capacity), so there is no size flag.
#![allow(dead_code)]

use super::profile::{self, Lane, Plan, ProfileConfig, Refusal};
use super::profile_guard::{DriveAccess, RealDrive};
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq)]
pub struct CliArgs {
    pub target: String,
    pub cfg: ProfileConfig,
    pub plan_only: bool,
    pub out_dir: Option<PathBuf>,
    /// Drive state before the run as the caller knows it (purged, trimmed_empty, ...); absent = state_unknown.
    pub start_state: Option<String>,
}

pub const USAGE: &str = "Usage: mapio-bench drive-profile --target <folder on the volume> [--fills 1..3] [--fill-overrun-pct 0..100 or 1/8] [--thermal-limit-c 40..110] [--settle-s 0..3600 (after --purge-first: seconds without a sign of drive work before the first fill; 0 = 120, at least 30)] [--lane consumer|prosumer|enterprise] [--recovery] [--qd1-probe] [--power-log <path>] [--plan-only] [--confirm-heavy-write] [--wear-ledger <file>] [--out <folder>] [--start-state purged|trimmed_empty|trimmed_after_fill|filled_valid|dirty_steady] | raw whole disk (Windows): --raw-disk <N> --raw-serial <serial> --confirm-token ERASE [--purge-first [--erase format|format_crypto|sanitize_block|sanitize_crypto (which erase: format is the NVMe secure erase; the default)]] | raw whole namespace (Linux): --raw-device /dev/nvme<C>n<N> --raw-serial <serial> --confirm-token ERASE [--purge-first] (destroys everything on the disk or namespace)\n\
Writes a new file sequentially (1 MiB, QD8, direct) until the volume is full, then repeats in place (fills, default 2), logs per second with the drive's health log, finds the throughput tiers and deletes the file. It writes the free space of the volume once per fill: without --confirm-heavy-write it prints the plan and refuses (--plan-only prints it and exits 0). The target must pass the built-in safety checks; there is no override. The volume is trimmed after the delete (Windows ReTrim, elevated; Linux fstrim, root), and a run does not start where that cannot happen.";

pub fn parse_args(a: &[String]) -> Result<CliArgs, String> {
    parse_args_for(a, cfg!(windows))
}

/// `is_windows` picks the raw-target flag of the host: `--raw-disk <N>` on Windows, `--raw-device /dev/nvme<C>n<N>` on Linux.
/// The caller passes the host explicitly, so the rule for each OS is tested on either host.
pub fn parse_args_for(a: &[String], is_windows: bool) -> Result<CliArgs, String> {
    let mut o = CliArgs { target: String::new(), cfg: ProfileConfig::default(), plan_only: false, out_dir: None, start_state: None };
    let mut i = 0;
    let mut erase: Option<crate::purge::EraseChoice> = None;
    let (mut raw_disk, mut raw_serial, mut raw_confirm, mut raw_purge): (Option<u32>, Option<String>, Option<String>, bool) = (None, None, None, false);
    let mut raw_device: Option<String> = None;
    let val = |i: usize, name: &str| a.get(i + 1).cloned().ok_or_else(|| format!("{name} needs a value"));
    while i < a.len() {
        match a[i].as_str() {
            "--target" => { o.target = val(i, "--target")?; i += 2; }
            "--fill-overrun-pct" => {
                let raw = val(i, "--fill-overrun-pct")?;
                let v = profile::parse_overrun_pct(&raw).ok_or_else(|| format!("--fill-overrun-pct must be a percent 0..{} (12.5) or a fraction of one pass (1/8); got {raw}", profile::FILL_OVERRUN_MAX_PCT))?;
                o.cfg.fill_overrun_pct = v;
                i += 2;
            }
            "--thermal-limit-c" => {
                let v: f64 = val(i, "--thermal-limit-c")?.parse().map_err(|_| "--thermal-limit-c must be 40..110 C".to_string())?;
                if !(40.0..=110.0).contains(&v) {
                    return Err(format!("--thermal-limit-c must be 40..110 C (got {v}); it is not clamped"));
                }
                o.cfg.thermal_limit_c = Some(v);
                i += 2;
            }
            "--settle-s" => {
                let v: u32 = val(i, "--settle-s")?.parse().map_err(|_| format!("--settle-s must be 0..{} seconds", profile::SETTLE_MAX_S))?;
                if v > profile::SETTLE_MAX_S {
                    return Err(format!("--settle-s must be 0..{} seconds (got {v}); it is not clamped", profile::SETTLE_MAX_S));
                }
                o.cfg.settle_after_purge_s = v;
                i += 2;
            }
            "--fills" => {
                let v: u8 = val(i, "--fills")?.parse().map_err(|_| "--fills must be 1..3".to_string())?;
                if !(1..=3).contains(&v) {
                    return Err(format!("--fills must be 1..3 (got {v}); it is not clamped"));
                }
                o.cfg.fills = v;
                i += 2;
            }
            "--lane" => {
                o.cfg.lane = match val(i, "--lane")?.as_str() {
                    "consumer" => Lane::Consumer,
                    "prosumer" => Lane::Prosumer,
                    "enterprise" => Lane::Enterprise,
                    x => return Err(format!("unknown lane {x}")),
                };
                i += 2;
            }
            "--out" => { o.out_dir = Some(PathBuf::from(val(i, "--out")?)); i += 2; }
            "--wear-ledger" => { o.cfg.wear_ledger = Some(val(i, "--wear-ledger")?); i += 2; }
            "--plan-only" => { o.plan_only = true; i += 1; }
            "--confirm-heavy-write" => { o.cfg.confirm_heavy_write = true; i += 1; }
            "--recovery" => { o.cfg.recovery_gaps_s = profile::DEFAULT_RECOVERY_GAPS_S.to_vec(); i += 1; }
            "--qd1-probe" => { o.cfg.qd1_probe = true; i += 1; }
            "--power-log" => { o.cfg.power_log = Some(val(i, "--power-log")?); i += 2; }
            "--start-state" => { o.start_state = Some(val(i, "--start-state")?); i += 2; }
            "--raw-disk" => { raw_disk = Some(val(i, "--raw-disk")?.parse().map_err(|_| "--raw-disk must be a disk number".to_string())?); i += 2; }
            "--raw-device" => { raw_device = Some(val(i, "--raw-device")?); i += 2; }
            "--raw-serial" => { raw_serial = Some(val(i, "--raw-serial")?); i += 2; }
            "--confirm-token" => { raw_confirm = Some(val(i, "--confirm-token")?); i += 2; }
            "--erase" => {
                let v = val(i, "--erase")?;
                erase = Some(serde_json::from_value(serde_json::Value::String(v.clone())).map_err(|_| format!("--erase must be format, format_crypto, sanitize_block or sanitize_crypto (got {v})"))?);
                i += 2;
            }
            "--purge-first" => { raw_purge = true; i += 1; }
            x => return Err(format!("unknown argument {x}")),
        }
    }
    if raw_disk.is_some() && raw_device.is_some() {
        return Err("--raw-disk and --raw-device are not both allowed: --raw-disk is the Windows form, --raw-device the Linux form".into());
    }
    if raw_device.is_some() && is_windows {
        return Err("--raw-device is Linux only: on Windows name the disk with --raw-disk <N> --raw-serial <serial>".into());
    }
    if raw_disk.is_some() && !is_windows {
        return Err("--raw-disk is Windows only: on Linux name the whole namespace with --raw-device /dev/nvme<C>n<N> --raw-serial <serial>".into());
    }
    if erase.is_some() && ((raw_disk.is_none() && raw_device.is_none()) || !raw_purge) {
        return Err("--erase requires --purge-first and a raw target (--raw-disk on Windows, --raw-device on Linux)".into());
    }
    if let Some(dev) = raw_device {
        let (ctrl, _nsid) = profile::nvme_namespace_device(&dev).map_err(|e| format!("--raw-device: {e}"))?;
        let serial = raw_serial.ok_or("--raw-device needs --raw-serial (the namespace is found by serial, never by path alone)")?;
        let dev = dev.trim().to_string();
        o.cfg.raw = Some(profile::RawTargetCfg { disk_number: ctrl, serial, confirm_token: raw_confirm, purge_first: raw_purge, erase: erase.unwrap_or_default(), device: Some(dev.clone()) });
        o.target = dev;
    } else if let Some(n) = raw_disk {
        let serial = raw_serial.ok_or("--raw-disk needs --raw-serial (the disk is found by serial, never by number alone)")?;
        o.cfg.raw = Some(profile::RawTargetCfg { disk_number: n, serial, confirm_token: raw_confirm, purge_first: raw_purge, erase: erase.unwrap_or_default(), device: None });
        o.target = format!("\\\\.\\PhysicalDrive{n}");
    } else if raw_serial.is_some() || raw_confirm.is_some() || raw_purge {
        return Err("--raw-serial, --confirm-token and --purge-first belong to --raw-disk or --raw-device".into());
    }
    if o.target.is_empty() {
        return Err("--target is required".into());
    }
    Ok(o)
}

/// The text the user must see before confirming: drive, byte budget, planned bytes, duration estimate, wear, stops.
pub fn plan_text(p: &Plan) -> String {
    let m = |s: f64| format!("{:.0} min", (s / 60.0).max(1.0));
    let drive = p.identity.as_ref().map(|i| format!("{} {} serial {} firmware {} ({:.0} GB) on {}", i.model, i.disk, i.serial, i.firmware, i.size_bytes as f64 / profile::GB, i.target)).unwrap_or_default();
    let wear = p.wear.as_ref().map(|w| {
        format!(
            "wear: {:.2} TB already written, {}; {} (ledger {}, start Data Units Written {}, the drive's lifetime writes {:.2} TB)",
            w.ledger_total_bytes as f64 / 1e12,
            if w.cap_source == "none" { "no wear cap".to_string() } else { format!("cap {:.0} TB", w.cap_bytes as f64 / 1e12) },
            w.cap_note,
            w.ledger_path,
            w.start_duw,
            w.lifetime_written_bytes as f64 / 1e12
        )
    });
    let passes = if p.recovery_bursts > 0 {
        format!("{} fill passes of {:.1} GB, then {} recovery rounds of at most {:.1} GB each", p.fills, p.bytes_per_fill as f64 / profile::GB, p.recovery_bursts, p.bytes_per_fill as f64 / profile::GB)
    } else {
        format!("{} passes of {:.1} GB", p.fills, p.bytes_per_fill as f64 / profile::GB)
    };
    let cap = if p.recovery_bursts > 0 {
        format!("fill cap: {} bytes ({:.1} GB) = fills x the drive's capacity; each recovery round ends when its speed is back at the low sustained speed", p.byte_budget, p.byte_budget as f64 / profile::GB)
    } else {
        format!("byte cap: {} bytes ({:.1} GB) = fills x the drive's capacity", p.byte_budget, p.byte_budget as f64 / profile::GB)
    };
    let heat = match (p.thermal_stop_active, p.stop_temp_c) {
        (true, Some(t)) => format!("{t:.0} C, "),
        (true, None) => String::new(),
        (false, _) => "no heat stop (the temperature cannot be read), ".into(),
    };
    let stall = match (p.min_mbps, p.low_secs) {
        (Some(m), Some(s)) => format!("under {m} MB/s for more than {s} s, "),
        _ => String::new(),
    };
    let extra: String = [
        (p.overrun_bytes > 0).then(|| format!("\n  write past capacity: {:.1} GB ({} bytes) on the last fill, starting again at the beginning", p.overrun_bytes as f64 / profile::GB, p.overrun_bytes)),
        (p.settle_after_purge_s > 0).then(|| format!("\n  after the secure erase the drive rests {} s before the first fill", p.settle_after_purge_s)),
    ]
    .into_iter()
    .flatten()
    .collect();
    format!(
        "Drive profile plan\n  drive: {drive}\n  fills: {}\n  will write: up to {:.1} GB ({} bytes) = {passes}{}\n  {cap}{extra}\n  duration estimate: {} to {} (post-cache speed is unknown before the run)\n  safety stops: {heat}Critical Warning, new Media Errors, link lost, {stall}I/O error, another serial behind the disk, the drive's written-bytes counter leaving 2% of the bytes written\n  {}\n  {}\n  {}\n  confirmation token: {}\n",
        p.fills, p.planned_bytes as f64 / profile::GB, p.planned_bytes,
        if p.partial_fill { " (a partial fill: the drive holds other data or the reserve)" } else { "" },
        m(p.est_secs_fast), m(p.est_secs_slow),
        p.wear_note, wear.unwrap_or_default(), p.lane_note, p.token.clone().unwrap_or_default()
    )
}

/// The label of one per-second line: the settle after the secure erase, a recovery idle (with its gap), a recovery burst or
/// a fill. Pure, so the label of each phase is tested without a drive.
pub fn phase_label(s: &profile::Sample, gaps: &[u32], settle_s: u32) -> String {
    match s.burst {
        Some(b) if s.idle => format!("[idle {b}/{} {} s]", gaps.len(), (b as usize).checked_sub(1).and_then(|i| gaps.get(i)).copied().unwrap_or(0)),
        Some(b) => format!("[recovery {b}/{}]", gaps.len()),
        None if s.idle && s.fill == 0 => format!("[settle {settle_s} s]"),
        None => format!("[fill {}]", s.fill),
    }
}

/// Total size of the volume that holds `target` (the drive's capacity for a file target).
pub fn volume_total_bytes(target: &str) -> Option<u64> {
    #[cfg(windows)]
    {
        use windows::core::HSTRING;
        use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        let root = HSTRING::from(format!("{}\\", target.trim_end_matches('\\')));
        let mut total = 0u64;
        unsafe { GetDiskFreeSpaceExW(&root, None, Some(&mut total as *mut u64), None).ok()? };
        Some(total)
    }
    #[cfg(unix)]
    {
        let c = std::ffi::CString::new(target).ok()?;
        let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
            return None;
        }
        Some((st.f_blocks as u64).saturating_mul(st.f_frsize as u64))
    }
}

/// True when the target sits on the OS volume (a first, textual check; the identity gate decides by volume).
pub fn is_system_target(target: &str) -> bool {
    #[cfg(windows)]
    {
        // The volume that holds the target against the volume that holds the running system (GetWindowsDirectory), never the
        // SystemDrive environment variable or the target's letter; a volume that cannot be named counts as the system's.
        super::sysvol::may_be_on_system_volume(std::path::Path::new(target))
    }
    #[cfg(not(windows))]
    {
        // The target's device against the root filesystem's, and the longest-mount-point rule; either one makes it the system's.
        if super::sysvol::may_be_on_system_volume(std::path::Path::new(target)) {
            return true;
        }
        let mi = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
        let mut best = ("/".to_string(), true);
        for l in mi.lines() {
            let mp = l.split_whitespace().nth(4).unwrap_or("/");
            if (target == mp || target.starts_with(&format!("{}/", mp.trim_end_matches('/')))) && mp.len() >= best.0.len() {
                best = (mp.to_string(), mp == "/");
            }
        }
        best.1
    }
}

/// Returns the process exit code: 0 done, 1 error, 2 bad arguments, 3 refused, 5 stopped early.
pub fn run_cli(a: &[String], stop: std::sync::Arc<std::sync::atomic::AtomicBool>) -> i32 {
    run_cli_with(a, stop, Arc::new(RealDrive), None, None)
}

/// `test_limit_bytes` replaces the capacity and `test_data_dir` the fixed data folder, in tests only; the command line has
/// neither option.
pub fn run_cli_with(a: &[String], stop: std::sync::Arc<std::sync::atomic::AtomicBool>, drive: Arc<dyn DriveAccess>, test_limit_bytes: Option<u64>, test_data_dir: Option<String>) -> i32 {
    let mut args = match parse_args(a) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("{e}\n{USAGE}");
            return 2;
        }
    };
    args.cfg.size_limit_bytes = test_limit_bytes;
    args.cfg.data_dir = test_data_dir;
    if profile::is_raw_path(&args.target) && args.cfg.raw.is_none() {
        eprintln!("{}", Refusal::RawDevice);
        return 3;
    }
    let cfg = args.cfg.clone();
    let known = args.start_state.is_some();
    // Show the plan even without the confirm flag, then refuse.
    let shown = ProfileConfig { confirm_heavy_write: true, ..cfg.clone() };
    let plan = match super::profile_run::plan_with(&*drive, &shown, &args.target, known) {
        Ok(p) => p,
        Err(r) => {
            eprintln!("{r}");
            return 3;
        }
    };
    eprint!("{}", plan_text(&plan));
    // The plan alone is information: it needs no confirmation and writes nothing.
    if args.plan_only {
        return 0;
    }
    if !cfg.confirm_heavy_write {
        eprintln!("{}", Refusal::NotConfirmed);
        return 3;
    }
    // The run is bound to the plan just shown.
    let run_cfg = ProfileConfig { plan_token: plan.token.clone(), ..cfg };
    let out_dir = args.out_dir.clone().unwrap_or_else(|| {
        let name = format!("drive-profile-{}", super::runner::now_ms());
        std::env::current_dir().map(|d| d.join(&name)).unwrap_or_else(|_| PathBuf::from(&name))
    });
    let out_dir = if out_dir.is_absolute() { out_dir } else { std::env::current_dir().map(|d| d.join(&out_dir)).unwrap_or(out_dir) };
    // The phase names the fill, a recovery idle (with its gap) or a recovery burst, out of the recovery count.
    let gaps = run_cfg.recovery_gaps_s.clone();
    let settle_s = run_cfg.settle_after_purge_s;
    let phase = |s: &profile::Sample| phase_label(s, &gaps, settle_s);
    let run = super::profile_run::run_with(drive.clone(), &run_cfg, &args.target, args.start_state.as_deref(), &stop, |s| {
        eprintln!(
            "{:<16} {:>7.0} s  {:>7.0} MB/s  {:>7.1} GB  {}",
            phase(s),
            s.t_s,
            s.mbps,
            s.bytes_cum as f64 / profile::GB,
            s.temp_c.map(|t| format!("{t:.0} C")).unwrap_or_else(|| "temp n/a".into())
        );
    });
    match run {
        Ok(out) => {
            if let Err(e) = super::profile_run::write_outputs(&out_dir, &out) {
                eprintln!("could not write the results to {}: {e}", out_dir.display());
                return 1;
            }
            eprintln!("{}\nResults: {}", out.result.end_reason, out_dir.display());
            if out.result.cleanup.as_ref().is_none_or(|c| !c.deleted) {
                eprintln!("WARNING: the test file could not be deleted; remove the mapio-bench-* folder on the target by hand");
                return 1;
            }
            if out.result.flags.iter().any(|f| f == profile::FLAG_STOPPED_EARLY) {
                5
            } else {
                0
            }
        }
        Err(e) => {
            eprintln!("{e}");
            if e.starts_with("Refused") { 3 } else { 1 }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::profile_guard::fixture::FixtureDrive;
    use super::*;
    fn v(s: &[&str]) -> Vec<String> {
        s.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn parses_flags_and_has_no_size_flag() {
        let a = parse_args(&v(&["--target", "G:\\mapio-tests", "--fills", "3", "--lane", "prosumer", "--confirm-heavy-write", "--plan-only", "--wear-ledger", "L.json"])).unwrap();
        assert_eq!(a.cfg.fills, 3);
        assert_eq!(a.cfg.lane, Lane::Prosumer);
        assert_eq!(a.cfg.size_limit_bytes, None);
        assert!(a.cfg.confirm_heavy_write && a.plan_only);
        assert_eq!(a.cfg.wear_ledger.as_deref(), Some("L.json"));
        assert!(parse_args(&v(&["--target", "x", "--size-limit-mb", "4"])).is_err(), "the write cap is computed, never typed");
        for gone in [["--allow-serial", "ABC"], ["--no-retrim", ""], ["--fstrim", ""]] {
            let mut x = vec!["--target".to_string(), "x".to_string(), gone[0].to_string()];
            if !gone[1].is_empty() {
                x.push(gone[1].to_string());
            }
            assert!(parse_args(&x).unwrap_err().contains("unknown argument"), "{} no longer exists", gone[0]);
        }
        assert!(!USAGE.contains("--allow-serial") && !USAGE.contains("--no-retrim") && !USAGE.contains("--fstrim"));
    }

    #[test]
    fn rejects_bad_input() {
        assert!(parse_args(&v(&["--fills", "2"])).is_err(), "target required");
        assert!(parse_args(&v(&["--target", "x", "--bogus"])).is_err());
        assert!(parse_args(&v(&["--target", "x", "--lane", "gold"])).is_err());
        assert!(parse_args(&v(&["--target", "x", "--fills"])).is_err());
    }

    fn tiny_plan() -> Plan {
        let cfg = ProfileConfig { confirm_heavy_write: true, size_limit_bytes: Some(8 << 20), ..Default::default() };
        let mut p = profile::plan(&cfg, "G:\\x", 1 << 30, Some(1 << 31), false, true, false).unwrap();
        p.token = Some("tok".into());
        p
    }

    #[test]
    fn plan_text_shows_budget_planned_bytes_wear_and_stops() {
        let t = plan_text(&tiny_plan());
        assert!(t.contains("byte cap: 16777216 bytes") && t.contains("will write: up to 0.0 GB (16777216 bytes) = 2 passes") && t.contains("duration estimate") && t.contains("program/erase") && t.contains("Media Errors") && t.contains("token: tok"), "{t}");
        // the stops come from the settings, not fixed text
        let cfg = ProfileConfig::default();
        assert!(t.contains(&format!("under {} MB/s for more than {} s", cfg.min_mbps, cfg.low_secs)) && t.contains(&format!("{:.0} C,", cfg.stop_temp_c)), "{t}");
    }

    #[test]
    fn a_recovery_plan_states_its_bursts_and_times_them() {
        let cfg = ProfileConfig { confirm_heavy_write: true, size_limit_bytes: Some(8 << 20), recovery_gaps_s: vec![30, 60], min_mbps: 7.5, low_secs: 90, ..Default::default() };
        let p = profile::plan(&cfg, "G:\\x", 1 << 30, Some(1 << 31), false, true, false).unwrap();
        let plain = tiny_plan();
        assert_eq!(p.recovery_bursts, 2);
        assert_eq!(p.planned_bytes, 2 * plain.planned_bytes, "two fills plus two bursts of one pass");
        assert!(p.est_secs_slow > plain.est_secs_slow, "the estimate counts the bursts");
        let t = plan_text(&p);
        assert!(t.contains("then 2 recovery rounds") && t.contains("fill cap:") && !t.contains("byte cap:") && t.contains("under 7.5 MB/s for more than 90 s"), "{t}");
    }

    fn scratch(tag: &str) -> Option<(std::path::PathBuf, String)> {
        let root = crate::bench::scratch_dir(tag)?;
        std::fs::create_dir_all(&root).unwrap();
        let t = root.to_string_lossy().to_string();
        Some((root, t))
    }

    #[test]
    fn refuses_without_the_confirm_flag_for_raw_devices_and_other_drives() {
        assert_eq!(run_cli(&v(&["--target", "/dev/nvme0n1"]), Default::default()), 3, "raw device refused");
        assert_eq!(run_cli(&v(&["--target", "\\\\.\\PhysicalDrive1", "--confirm-heavy-write"]), Default::default()), 3);
        assert_eq!(run_cli(&v(&["--target", "relative-folder", "--confirm-heavy-write"]), Default::default()), 3, "relative path");
        let Some((_, t)) = scratch("profile_cli_ref") else { return };
        let d: Arc<dyn DriveAccess> = Arc::new(FixtureDrive::ok());
        let led = format!("{t}/l.json");
        assert_eq!(run_cli_with(&v(&["--target", &t, "--wear-ledger", &led]), Default::default(), d.clone(), Some(4 << 20), Some(t.clone())), 3, "no confirm flag: refused");
        assert_eq!(run_cli_with(&v(&["--target", &t, "--plan-only", "--wear-ledger", &led]), Default::default(), d.clone(), Some(4 << 20), Some(t.clone())), 0, "plan-only needs no confirm flag");
        assert_eq!(run_cli_with(&v(&["--target", &t, "--confirm-heavy-write", "--plan-only", "--wear-ledger", &led]), Default::default(), d, Some(4 << 20), Some(t.clone())), 0);
        // No serial allowlist: only a drive that reports no serial is refused (its identity cannot be re-checked during the run).
        let anon: Arc<dyn DriveAccess> = Arc::new(FixtureDrive { serial: String::new(), ..FixtureDrive::ok() });
        assert_eq!(run_cli_with(&v(&["--target", &t, "--confirm-heavy-write", "--wear-ledger", &led]), Default::default(), anon, Some(4 << 20), Some(t.clone())), 3, "no serial: refused");
    }

    #[test]
    fn a_confirmed_tiny_run_writes_the_three_result_files_and_cleans_up() {
        let Some((root, t)) = scratch("profile_cli_run") else { return };
        let out = root.join("out");
        let o = out.to_string_lossy().to_string();
        let led = root.join("ledger.json").to_string_lossy().to_string();
        let code = run_cli_with(&v(&["--target", &t, "--confirm-heavy-write", "--start-state", "trimmed_empty", "--out", &o, "--wear-ledger", &led]), Default::default(), Arc::new(FixtureDrive::ok()), Some(4 << 20), Some(t.clone()));
        assert_eq!(code, 0);
        for f in ["profile.md", "drive_profile.json", "persec.csv"] {
            assert!(out.join(f).is_file(), "{f}");
        }
        let left: Vec<_> = std::fs::read_dir(&root).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("mapio-bench-")).collect();
        assert!(left.is_empty(), "test folder removed");
    }

    #[test]
    fn the_raw_disk_flags_build_a_raw_config_and_never_stand_alone() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // Windows rules, passed explicitly so the test holds on any host.
        let ok = parse_args_for(&a(&["--raw-disk", "3", "--raw-serial", "SN1", "--confirm-token", "ERASE", "--purge-first"]), true).unwrap();
        let raw = ok.cfg.raw.clone().unwrap();
        assert_eq!(raw.erase, crate::purge::EraseChoice::Format);
        let args = a(&["--raw-disk", "3", "--raw-serial", "SN1", "--erase", "sanitize_block"]);
        assert!(parse_args_for(&args, true).is_err());
        let mut args = args;
        args.push("--purge-first".into());
        assert_eq!(parse_args_for(&args, true).unwrap().cfg.raw.unwrap().erase, crate::purge::EraseChoice::SanitizeBlock);
        assert!(parse_args_for(&args, false).is_err());
        assert_eq!((raw.disk_number, raw.serial.as_str(), raw.confirm_token.as_deref(), raw.purge_first, raw.device.clone()), (3, "SN1", Some("ERASE"), true, None));
        assert_eq!(ok.target, "\\\\.\\PhysicalDrive3");
        assert!(parse_args_for(&a(&["--raw-disk", "3"]), true).unwrap_err().contains("--raw-serial"), "the disk is found by serial, never by number alone");
        assert!(parse_args_for(&a(&["--target", "G:\\x", "--purge-first"]), true).unwrap_err().contains("belong to --raw-disk"));
        assert!(parse_args_for(&a(&["--target", "G:\\x"]), true).unwrap().cfg.raw.is_none());
    }

    #[test]
    fn the_settle_and_overrun_flags_parse_and_refuse_out_of_range_values() {
        let a = parse_args(&v(&["--target", "G:\\x", "--settle-s", "120", "--fill-overrun-pct", "25"])).unwrap();
        assert_eq!((a.cfg.settle_after_purge_s, a.cfg.fill_overrun_pct), (120, 25.0));
        assert_eq!(parse_args(&v(&["--target", "G:\\x", "--settle-s", "0"])).unwrap().cfg.settle_after_purge_s, 0);
        assert_eq!(parse_args(&v(&["--target", "G:\\x", "--settle-s", "3600"])).unwrap().cfg.settle_after_purge_s, 3600);
        let e = parse_args(&v(&["--target", "G:\\x", "--settle-s", "3601"])).unwrap_err();
        assert!(e.contains("0..3600") && e.contains("3601"), "{e}");
        assert!(parse_args(&v(&["--target", "G:\\x", "--settle-s", "-1"])).is_err(), "not a number of seconds");
        assert!(parse_args(&v(&["--target", "G:\\x", "--settle-s"])).is_err(), "a value is required");
        let e = parse_args(&v(&["--target", "G:\\x", "--fill-overrun-pct", "101"])).unwrap_err();
        assert!(e.contains("0..100") && e.contains("101"), "{e}");
        assert!(USAGE.contains("--settle-s") && USAGE.contains("--fill-overrun-pct"));
    }

    #[test]
    fn the_thermal_limit_flag_takes_40_to_110_c_and_is_never_clamped() {
        assert_eq!(parse_args(&v(&["--target", "G:\\x"])).unwrap().cfg.thermal_limit_c, None, "no flag, no limit");
        for ok in [40.0, 110.0] {
            let a = parse_args(&v(&["--target", "G:\\x", "--thermal-limit-c", &ok.to_string()])).unwrap();
            assert_eq!(a.cfg.thermal_limit_c, Some(ok), "the value lands in the config");
        }
        for bad in ["39.9", "110.1", "x", "NaN"] {
            assert!(parse_args(&v(&["--target", "G:\\x", "--thermal-limit-c", bad])).is_err(), "refused: {bad}");
        }
        let e = parse_args(&v(&["--target", "G:\\x", "--thermal-limit-c", "39.9"])).unwrap_err();
        assert!(e.contains("40..110") && e.contains("39.9"), "{e}");
        assert!(parse_args(&v(&["--target", "G:\\x", "--thermal-limit-c"])).is_err(), "a value is required");
    }

    #[test]
    fn the_fill_overrun_flag_accepts_0_and_100_and_refuses_text_and_a_missing_value() {
        assert_eq!(parse_args(&v(&["--target", "G:\\x", "--fill-overrun-pct", "100"])).unwrap().cfg.fill_overrun_pct, 100.0);
        assert_eq!(parse_args(&v(&["--target", "G:\\x", "--fill-overrun-pct", "0"])).unwrap().cfg.fill_overrun_pct, 0.0);
        for (t, want) in [("1/8", 12.5), ("1/16", 6.25), ("12.5", 12.5), ("25%", 25.0)] {
            assert_eq!(parse_args(&v(&["--target", "G:\\x", "--fill-overrun-pct", t])).unwrap().cfg.fill_overrun_pct, want, "{t}");
        }
        for t in ["100.5", "3/2", "1/0", "-1", "NaN", "inf"] {
            assert!(parse_args(&v(&["--target", "G:\\x", "--fill-overrun-pct", t])).is_err(), "{t}");
        }
        assert!(parse_args(&v(&["--target", "G:\\x", "--fill-overrun-pct", "x"])).is_err(), "not a number");
        assert!(parse_args(&v(&["--target", "G:\\x", "--fill-overrun-pct"])).is_err(), "a value is required");
    }

    #[test]
    fn the_settle_second_is_labelled_like_the_idle_lines() {
        let settle = profile::Sample { idle: true, fill: 0, burst: None, ..Default::default() };
        assert_eq!(phase_label(&settle, &[30], 120), "[settle 120 s]");
        let fill = profile::Sample { fill: 1, ..Default::default() };
        assert_eq!(phase_label(&fill, &[30], 120), "[fill 1]");
        let idle = profile::Sample { idle: true, burst: Some(1), fill: 0, ..Default::default() };
        assert_eq!(phase_label(&idle, &[30], 120), "[idle 1/1 30 s]");
        let burst = profile::Sample { burst: Some(1), fill: 0, ..Default::default() };
        assert_eq!(phase_label(&burst, &[30], 120), "[recovery 1/1]");
    }
}

/// The raw-target flags per OS: `--raw-disk` is Windows only, `--raw-device` is Linux only, and never both (tests pass the OS
/// explicitly, so each rule is checked on either host).
#[cfg(test)]
mod raw_flag_os_tests {
    use super::*;
    fn a(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn linux_raw_device_flag_builds_a_linux_raw_config_for_one_namespace() {
        let ok = parse_args_for(&a(&["--raw-device", "/dev/nvme1n1", "--raw-serial", "SN1", "--confirm-token", "ERASE", "--purge-first"]), false).unwrap();
        let raw = ok.cfg.raw.clone().unwrap();
        assert_eq!((raw.disk_number, raw.device.as_deref(), raw.serial.as_str(), raw.confirm_token.as_deref(), raw.purge_first), (1, Some("/dev/nvme1n1"), "SN1", Some("ERASE"), true));
        let raw = parse_args_for(&a(&["--raw-device", "/dev/nvme1n1", "--raw-serial", "SN1", "--purge-first", "--erase", "sanitize_crypto"]), false).unwrap().cfg.raw.unwrap();
        assert_eq!(raw.erase, crate::purge::EraseChoice::SanitizeCrypto);
        assert!(parse_args_for(&a(&["--raw-device", "/dev/nvme1n1", "--raw-serial", "SN1", "--erase", "sanitize_crypto"]), false).is_err(), "an erase nobody asked to run");
        assert_eq!(ok.target, "/dev/nvme1n1");
        assert!(parse_args_for(&a(&["--raw-device", "/dev/nvme1n1"]), false).unwrap_err().contains("--raw-serial"), "the namespace is found by serial too");
        for bad in ["/dev/nvme1n1p1", "/dev/nvme1", "/dev/sda"] {
            let e = parse_args_for(&a(&["--raw-device", bad, "--raw-serial", "SN1"]), false).unwrap_err();
            assert!(e.contains("--raw-device"), "{bad}: {e}");
        }
    }

    #[test]
    fn each_raw_flag_is_refused_on_the_other_os_and_both_together_are_refused() {
        let e = parse_args_for(&a(&["--raw-device", "/dev/nvme1n1", "--raw-serial", "SN1"]), true).unwrap_err();
        assert!(e.contains("--raw-device is Linux only") && e.contains("--raw-disk"), "{e}");
        let e = parse_args_for(&a(&["--raw-disk", "3", "--raw-serial", "SN1"]), false).unwrap_err();
        assert!(e.contains("--raw-disk is Windows only") && e.contains("--raw-device"), "{e}");
        let e = parse_args_for(&a(&["--raw-disk", "3", "--raw-device", "/dev/nvme1n1", "--raw-serial", "SN1"]), false).unwrap_err();
        assert!(e.contains("not both"), "{e}");
        assert!(USAGE.contains("--raw-device /dev/nvme") && USAGE.contains("--raw-disk <N>"), "the usage names both forms");
    }
}

/// Property-based checks (proptest) for the CLI parser: any argument vector from the real flag vocabulary plus random
/// tokens never panics, and an accepted config is inside the documented ranges.
#[cfg(test)]
mod fuzz_props {
    use super::*;
    use proptest::prelude::*;

    const VOCAB: &[&str] = &[
        "--target", "--fills", "--fill-overrun-pct", "--thermal-limit-c", "--settle-s", "--lane", "--out", "--wear-ledger",
        "--plan-only", "--confirm-heavy-write", "--recovery", "--qd1-probe", "--power-log", "--start-state",
        "--raw-disk", "--raw-device", "--raw-serial", "--confirm-token", "--purge-first", "--allow-sanitize",
        "0", "1", "2", "3", "4", "40", "100", "101", "109", "110", "111", "3600", "3601", "-1", "1.5", "40.0", "NaN", "inf",
        "consumer", "prosumer", "enterprise", "purged", "/dev/nvme1n1", "/dev/nvme1n1p1", "/dev/nvme0", "G:\\x",
        "\\\\.\\PhysicalDrive1", "ERASE", "serial", "",
    ];

    fn token() -> impl Strategy<Value = String> {
        prop_oneof![
            4 => proptest::sample::select(VOCAB).prop_map(|s| s.to_string()),
            1 => "[ -~]{0,12}",
        ]
    }

    /// Regression (fuzz finding): `--fills` accepted 0 and 4 at parse time (only the plan refused them); now refused here.
    #[test]
    fn fuzz_regression_fills_outside_one_to_three_are_refused_at_parse() {
        let args = |f: &str| -> Vec<String> { ["--target", "G:\\x", "--fills", f].iter().map(|s| s.to_string()).collect() };
        for bad in ["0", "4", "255", "256"] {
            assert!(parse_args_for(&args(bad), true).is_err(), "--fills {bad} must be refused");
        }
        assert_eq!(parse_args_for(&args("3"), true).unwrap().cfg.fills, 3);
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1000))]

        #[test]
        fn parse_args_never_panics_and_an_accepted_config_is_in_range(
            args in proptest::collection::vec(token(), 0..16),
            is_windows in any::<bool>(),
        ) {
            if let Ok(o) = parse_args_for(&args, is_windows) {
                prop_assert!(o.cfg.fill_overrun_pct <= profile::FILL_OVERRUN_MAX_PCT);
                prop_assert!(o.cfg.settle_after_purge_s <= profile::SETTLE_MAX_S);
                if let Some(t) = o.cfg.thermal_limit_c {
                    prop_assert!((40.0..=110.0).contains(&t));
                }
                prop_assert!((1..=3).contains(&o.cfg.fills));
                prop_assert!(!o.target.is_empty());
            }
        }
    }
}
