//! Drive profile (two full fills): pure analysis, planning and rendering. No I/O. The runner feeds it one `Sample` per
//! second; this module finds the throughput tiers, summarizes each fill, compares fill 2 with fill 1, derives the
//! working window and behaviour limits, applies the stop rules and renders `profile.md` and JSON.
//! Design: `docs/DRIVE-PROFILE-DESIGN.md`. Units: MB = 1e6 bytes, GB = 1e9 bytes.
#![allow(dead_code)]

use super::profile_guard::{DriveIdent, TrimOutcome, WearInfo};
use serde::{Deserialize, Serialize};

pub const MB: f64 = 1e6;
pub const GB: f64 = 1e9;
pub const RESERVE_BYTES: u64 = 0;
/// The least a file run leaves free on the drive the PC runs from.
pub const SYSTEM_RESERVE_MIN: u64 = 16 << 30;

/// The free space a run leaves on its volume: the configured reserve, and on the drive the PC runs from at least 16 GiB or
/// 5% of the volume, whichever is larger, so the system keeps room while the test file exists.
pub fn reserve_for(configured: u64, on_system_drive: bool, volume_bytes: Option<u64>) -> u64 {
    if !on_system_drive {
        return configured;
    }
    configured.max(SYSTEM_RESERVE_MIN).max(volume_bytes.unwrap_or(0) / 20)
}

/// Other programs used up the room a run on the system drive leaves: under half the reserve is free.
pub fn space_low(free: u64, reserve: u64) -> bool {
    free < reserve / 2
}

/// The one sentence a plan on the system drive starts with.
pub fn system_drive_note(reserve: u64) -> String {
    format!("This is the drive the PC runs from: MapIO writes only its own test file there and leaves at least {:.1} GB free. ", reserve as f64 / GB)
}

/// One second of the profile.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    pub t_s: f64,
    /// 1-based fill number.
    pub fill: u8,
    /// Bytes written since the profile started (all fills).
    pub bytes_cum: u64,
    pub mbps: f64,
    #[serde(default)]
    pub iops: Option<f64>,
    #[serde(default)]
    pub avg_lat_us: Option<f64>,
    #[serde(default)]
    pub temp_c: Option<f64>,
    #[serde(default)]
    pub crit_warn: Option<u8>,
    #[serde(default)]
    pub io_error: Option<String>,
    /// Media and Data Integrity Errors counted since the run started (log 02h minus its value before the run).
    #[serde(default)]
    pub media_errors_new: Option<u64>,
    /// Health-log polls that failed in a row at this second (the drive stopped answering).
    #[serde(default)]
    pub health_misses: u32,
    /// A health poll found another drive behind this disk (its serial changed): the message, else None.
    #[serde(default)]
    pub identity_changed: Option<String>,
    /// The in-run byte check: the drive's Data Units Written moved outside 2% of the bytes written (what it found).
    #[serde(default)]
    pub byte_mismatch: Option<String>,
    /// The free bytes on the system drive when they fell under half the reserve.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_low: Option<u64>,
    /// Cache recovery phase: the 1-based burst this second belongs to (its idle gap included); None in the fills. Fill is 0 then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub burst: Option<u8>,
    /// True for a second of the idle gap before a burst (nothing written; health still polled).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub idle: bool,
    /// A fill second written past the fills' full passes (the overrun past capacity). Not used for the cache levels.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub overrun: bool,
    /// Optional power draw in watts at this second (hwmon or external power meter CSV/JSONL; None if unavailable).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watts: Option<f64>,
    /// NVMe Warning Composite Temperature Time (minutes) from log 02h.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wctt_min: Option<u32>,
    /// NVMe Critical Composite Temperature Time (minutes) from log 02h.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cctt_min: Option<u32>,
    /// NVMe Thermal Management Temp 1 transition count from log 02h.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tmt1_count: Option<u32>,
    /// NVMe Thermal Management Temp 2 transition count from log 02h.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tmt2_count: Option<u32>,
    /// NVMe Thermal Management Temp 1 total time (seconds) from log 02h.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tmt1_s: Option<u32>,
    /// NVMe Thermal Management Temp 2 total time (seconds) from log 02h.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tmt2_s: Option<u32>,
    /// Concurrent QD1 4 KiB random-read probe p50 latency (us) in this second.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qd1_read_p50_us: Option<f64>,
    /// Concurrent QD1 4 KiB random-read probe p99 latency (us) in this second.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qd1_read_p99_us: Option<f64>,
    /// Concurrent QD1 4 KiB random-read probe max latency (us) in this second.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qd1_read_max_us: Option<f64>,
    /// Concurrent QD1 4 KiB random-read operations completed in this second.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qd1_read_ops: Option<u64>,
}

// ---------- config and plan ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lane {
    Consumer,
    Prosumer,
    Enterprise,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProfileConfig {
    pub fills: u8,
    /// Percent of one pass the last fill writes past the end of the target, wrapping to its start (raw: the whole user
    /// capacity, file: the file). Shows the spare-area tail past user capacity. 0..=100.
    #[serde(default)]
    /// Fractions are allowed (12.5 = 1/8, 6.25 = 1/16).
    pub fill_overrun_pct: f64,
    /// Seconds the drive rests after the secure erase (NVMe Format, `purge_first`) before the first fill write.
    /// 0 = no settle. Skipped, with a note in the report, when no purge ran. 0..=`SETTLE_MAX_S`.
    #[serde(default)]
    pub settle_after_purge_s: u32,
    pub bs: u64,
    pub qd: u32,
    pub lane: Lane,
    pub reserve_bytes: u64,
    /// Tests and user caps: bytes per fill (None = the volume's free space).
    pub size_limit_bytes: Option<u64>,
    pub stop_temp_c: f64,
    /// The temperature at which the drive slows itself for heat (deg C). When not set, the run uses the lower of the
    /// drive's WCTEMP and 70 C (`default_thermal_limit_c`). Some drives report a WCTEMP above where they slow down; the
    /// E18 Game IO reports 84 C and slows at about 70 C. Seconds at or above the limit are heat-limited, never a cache
    /// drop. Many consumer drives throttle without moving the log 02h throttle counters.
    #[serde(default)]
    pub thermal_limit_c: Option<f64>,
    pub min_mbps: f64,
    pub low_secs: u32,
    pub confirm_heavy_write: bool,
    /// Sampling interval in milliseconds (1000; shorter only in tests).
    #[serde(default = "default_tick_ms")]
    pub tick_ms: u64,
    /// Wear ledger file; None = the campaign ledger of the drive's serial when it exists, else `<data dir>/wear-ledger-<serial>.json`.
    #[serde(default)]
    pub wear_ledger: Option<String>,
    /// Folder for the sweep-root registry and default ledger; None = MapIO's data folder.
    #[serde(default)]
    pub data_dir: Option<String>,
    /// The in-run byte check starts once this many bytes were completed `byte_check_lag_ms` ago (the drive's counter is
    /// compared with the bytes written, within 2% plus one 512,000-byte unit at each end).
    #[serde(default = "default_byte_check_every")]
    pub byte_check_every_bytes: u64,
    /// How far the drive's counter may lag the completed writes before it counts as a mismatch.
    #[serde(default = "default_byte_check_lag")]
    pub byte_check_lag_ms: u64,
    /// How long a health read at the end of the run (and the monitor's last query) may take before the run goes on without it.
    #[serde(default = "default_health_wait")]
    pub health_wait_ms: u64,
    /// The fsync limit for the run's flushes in seconds: None = `DEFAULT_FLUSH_TIMEOUT_S`, 0 = no limit (the same setting as
    /// `BenchConfig::flush_timeout_s`).
    #[serde(default)]
    pub flush_timeout_s: Option<u64>,
    /// The plan token the user confirmed; the run refuses if the drive or plan no longer matches it.
    #[serde(default)]
    pub plan_token: Option<String>,
    /// How long the queue may take to drain after a stop before it is cancelled (tests shorten it).
    #[serde(default = "default_drain_ms")]
    pub drain_ms: u64,
    /// How long the trim after the run may take before the run ends without it (review DP).
    #[serde(default = "default_retrim_timeout")]
    pub retrim_timeout_ms: u64,
    /// Cache recovery after the fills: for each gap, the drive idles that many seconds, then writes on until its speed drops
    /// again (or one whole pass is written). Empty = no recovery phase. The amount written is never a time: it ends on the drop.
    #[serde(default)]
    pub recovery_gaps_s: Vec<u32>,
    /// Keep writing to the pass boundary after a drop before the next idle interval.
    #[serde(default)]
    pub recovery_full_pass: bool,
    #[serde(default)]
    pub max_profile_bytes: Option<u64>,
    /// Run a concurrent QD1 4 KiB random-read probe against already-written bytes during the fill.
    #[serde(default)]
    pub qd1_probe: bool,
    /// Optional external power-meter CSV/JSONL path for watts per second.
    #[serde(default)]
    pub power_log: Option<String>,
    /// Raw whole-disk mode (Windows): the profile writes the disk itself, not a file on a volume. Never inferred from the
    /// target: only this field turns it on.
    #[serde(default)]
    pub raw: Option<RawTargetCfg>,
}

/// The raw whole-disk target of a drive profile. The disk is found by serial, never by number alone; every gate of the
/// file mode (a serial, not the system disk) applies as well, plus the ERASE confirmation and an exclusive hold.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RawTargetCfg {
    pub disk_number: u32,
    /// The serial the disk was chosen by (Windows or NVMe Identify spelling); every gate compares it.
    pub serial: String,
    /// The ERASE confirmation (exact text); a raw write refuses without it. The drive is named by `serial`.
    #[serde(default)]
    pub confirm_token: Option<String>,
    /// NVMe secure erase before the fills, so the drive starts `purged`.
    #[serde(default)]
    pub purge_first: bool,
    /// Which erase `purge_first` runs. Never written to saved settings: it is chosen with each confirmation.
    #[serde(default, skip_serializing)]
    pub erase: crate::purge::EraseChoice,
    /// Linux only: the whole NVMe namespace the run writes, `/dev/nvme<C>n<N>` (`nvme_namespace_device`). The path is the
    /// identity; `disk_number` then carries the controller instance named in it. Absent on Windows, where `disk_number`
    /// names the disk.
    #[serde(default)]
    pub device: Option<String>,
}

/// The NVMe namespace a Linux raw run names: `/dev/nvme<C>n<N>` in canonical digits (no leading zero, namespace id 1 or
/// more). Returns (controller instance, namespace id). A partition (`p<k>`), a controller (`/dev/nvme<C>`) and any other
/// path are refused by name, before any filesystem call. Pure.
pub fn nvme_namespace_device(p: &str) -> Result<(u32, u32), String> {
    let t = p.trim();
    let refuse = |why: &str| format!("Refused: \"{t}\" {why}; a Linux raw run needs one whole namespace (e.g. /dev/nvme1n1).");
    let Some(rest) = t.strip_prefix("/dev/nvme") else { return Err(refuse("is not an NVMe namespace")) };
    if rest.contains('p') {
        return Err(refuse("names a partition, not a whole namespace"));
    }
    let Some((c, n)) = rest.split_once('n') else { return Err(refuse("names a controller, not a namespace")) };
    let canonical = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) && !(s.len() > 1 && s.starts_with('0'));
    if !canonical(c) || !canonical(n) {
        return Err(refuse("is not an NVMe namespace"));
    }
    let ctrl: u32 = c.parse().map_err(|_| refuse("is not an NVMe namespace"))?;
    let nsid: u32 = n.parse().map_err(|_| refuse("is not an NVMe namespace"))?;
    if nsid == 0 {
        return Err(refuse("names namespace 0, which does not exist"));
    }
    Ok((ctrl, nsid))
}

/// Seeds the recovery gaps in the drive profile panel: the idle gaps of the Iometer Write Saturation method (30 s, 1 min,
/// 5 min, 30 min), used across his 170-drive archive. The run takes the list it is given, not this constant.
pub const DEFAULT_RECOVERY_GAPS_S: [u32; 4] = [30, 60, 300, 1800];
/// The largest write past capacity the settings accept (percent of one pass). Over it is refused, never clamped.
pub const FILL_OVERRUN_MAX_PCT: f64 = 100.0;
/// The largest settle after the secure erase the settings accept (seconds, one hour). Over it is refused, never clamped.
pub const SETTLE_MAX_S: u32 = 3600;
/// Seeds `ProfileConfig::min_mbps`: the stall stop's speed line (MB/s). A stall guard, not a speed bar (see the note at the default).
pub const DEFAULT_MIN_MBPS: f64 = 5.0;
/// Seeds `ProfileConfig::low_secs`: how long the speed must stay under `min_mbps` before the run stops.
pub const DEFAULT_LOW_SECS: u32 = 60;

fn default_drain_ms() -> u64 {
    10_000
}

fn default_retrim_timeout() -> u64 {
    120_000
}

fn default_byte_check_every() -> u64 {
    10_000_000_000
}

fn default_byte_check_lag() -> u64 {
    10_000
}

fn default_health_wait() -> u64 {
    5000
}

fn default_tick_ms() -> u64 {
    1000
}

impl Default for ProfileConfig {
    fn default() -> Self {
        ProfileConfig {
            fills: 2,
            fill_overrun_pct: 0.0,
            settle_after_purge_s: 0,
            bs: 1 << 20,
            qd: 8,
            lane: Lane::Consumer,
            reserve_bytes: RESERVE_BYTES,
            size_limit_bytes: None,
            stop_temp_c: 75.0,
            thermal_limit_c: None,
            // A stall guard, not a speed bar: the slowest sustained write in a 170-drive archive was 43 MB/s, so 50 MB/s
            // stopped real QLC drives. 5 MB/s for 60 s only catches a drive that has stopped working.
            min_mbps: DEFAULT_MIN_MBPS,
            low_secs: DEFAULT_LOW_SECS,
            confirm_heavy_write: false,
            tick_ms: 1000,
            wear_ledger: None,
            data_dir: None,
            byte_check_every_bytes: 10_000_000_000,
            byte_check_lag_ms: 10_000,
            health_wait_ms: 5000,
            flush_timeout_s: None,
            plan_token: None,
            drain_ms: 10_000,
            retrim_timeout_ms: default_retrim_timeout(),
            recovery_gaps_s: Vec::new(),
            recovery_full_pass: false,
            max_profile_bytes: None,
            qd1_probe: false,
            power_log: None,
            raw: None,
        }
    }
}

/// What the user sees and confirms before a run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    pub fills: u8,
    pub bytes_per_fill: u64,
    pub byte_budget: u64,
    pub capacity_fraction: Option<f64>,
    pub est_secs_fast: f64,
    pub est_secs_slow: f64,
    pub thermal_stop_active: bool,
    pub wear_note: String,
    pub lane_note: String,
    /// What a run will really write: `bytes_per_fill` x fills (the budget above is the cap, fills x capacity).
    #[serde(default)]
    pub planned_bytes: u64,
    /// The volume's capacity the plan was made from (0 in a record that predates it).
    #[serde(default)]
    pub capacity_bytes: u64,
    /// True when one pass is shorter than the drive's capacity (other data, the reserve): the fills are partial.
    #[serde(default)]
    pub partial_fill: bool,
    #[serde(default)]
    pub token: Option<String>,
    #[serde(default)]
    pub identity: Option<DriveIdent>,
    #[serde(default)]
    pub wear: Option<WearInfo>,
    /// The whole disk is written (raw mode) and everything on it is destroyed.
    #[serde(default)]
    pub raw: bool,
    /// Cache recovery bursts after the fills (one per recovery gap). Each writes at most one pass and is not bound by
    /// `byte_budget` (which caps the fills), so `planned_bytes` and the time estimate include them.
    #[serde(default)]
    pub recovery_bursts: u64,
    /// The stop settings this plan runs with, so the plan screen states them rather than fixed numbers. None in a record
    /// that predates them.
    #[serde(default)]
    pub stop_temp_c: Option<f64>,
    #[serde(default)]
    pub min_mbps: Option<f64>,
    #[serde(default)]
    pub low_secs: Option<u32>,
    /// The approved plan permits fallback to whole-subsystem block erase.
    #[serde(default)]
    pub erase: crate::purge::EraseChoice,
    /// An NVMe purge runs before the first fill (raw mode only).
    #[serde(default)]
    pub purge_first: bool,
    /// The bytes the last fill writes past capacity (the overrun, inside `planned_bytes`); 0 when none is asked for.
    #[serde(default)]
    pub overrun_bytes: u64,
    /// Seconds the drive rests after the secure erase before the first fill (raw mode with a purge); 0 otherwise.
    #[serde(default)]
    pub settle_after_purge_s: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Refusal {
    RawDevice,
    SystemDrive,
    NotConfirmed,
    BadFills(u8),
    NoSpace { free: u64, reserve: u64 },
    NoCapacity,
    EnterpriseNeedsPurge,
    /// Identity, wear, health-log or token refusals from the gates (text already complete).
    Gate(String),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::RawDevice => write!(f, "refused: a drive profile writes a file on a volume, never a raw device"),
            Refusal::SystemDrive => write!(f, "refused: a raw run overwrites the whole disk, and this one is the drive the PC runs from"),
            Refusal::NotConfirmed => write!(f, "refused: this test writes the whole free space of the drive, twice by default; confirm with --confirm-heavy-write (UI: the confirm dialog)"),
            Refusal::BadFills(n) => write!(f, "refused: fills must be 1..3, got {n}"),
            Refusal::NoSpace { free, reserve } => write!(f, "refused: free space {free} bytes is not above the {reserve}-byte reserve"),
            Refusal::NoCapacity => write!(f, "refused: the volume size is unknown, so the byte budget (fills x the drive's capacity) cannot be computed"),
            Refusal::EnterpriseNeedsPurge => write!(f, "refused: the enterprise lane purges and preconditions first; a purge state must be recorded"),
            Refusal::Gate(s) => write!(f, "{s}"),
        }
    }
}

/// Bytes the last fill writes past its full passes: `pct` percent of one pass, whole blocks.
/// Reads a fill overrun as a percent ("12.5", "25%") or a fraction of one pass ("1/8", "1/16"). None when it is not a
/// finite number in 0..=FILL_OVERRUN_MAX_PCT (never clamped).
pub fn parse_overrun_pct(s: &str) -> Option<f64> {
    let t = s.trim();
    let v = if let Some((a, b)) = t.split_once('/') {
        let (a, b): (f64, f64) = (a.trim().parse().ok()?, b.trim().parse().ok()?);
        if b <= 0.0 {
            return None;
        }
        a / b * 100.0
    } else {
        t.trim_end_matches('%').trim().parse().ok()?
    };
    (v.is_finite() && (0.0..=FILL_OVERRUN_MAX_PCT).contains(&v)).then_some(v)
}

pub fn overrun_bytes(pass: u64, pct: f64, bs: u64) -> u64 {
    // In millionths of a pass, so 12.5% and 6.25% are exact; a share over 100 is 100, a non-number or negative is 0.
    let ppm = if pct.is_finite() { (pct.clamp(0.0, 100.0) * 10_000.0).round() as u128 } else { 0 };
    let v = (pass as u128 * ppm / 1_000_000) as u64;
    v - v % bs.max(1)
}

/// What the settle after the secure erase does in a run: `requested_s` seconds of rest, `ran_s` seconds it actually rested
/// (the run fills it in), and `skipped` names why it did not run. None when no settle was asked for.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Settle {
    pub requested_s: u32,
    #[serde(default)]
    pub ran_s: u32,
    #[serde(default)]
    pub skipped: Option<String>,
    /// How the rest ended and what the drive showed meanwhile; None in runs saved before the drive was watched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait: Option<super::idle_wait::IdleWait>,
}

/// The settle a run records for `requested_s` seconds, given whether an NVMe Format ran before the fills. Pure: no
/// drive is touched. Without a purge the settle is skipped (the drive was not secure-erased, so there is nothing to rest after).
pub fn settle_for(requested_s: u32, purged: bool) -> Option<Settle> {
    if requested_s == 0 {
        return None;
    }
    let skipped = (!purged).then(|| "no secure erase ran before the fills, so no settle was done".to_string());
    Some(Settle { requested_s, ran_s: 0, skipped, wait: None })
}

pub fn is_raw_path(p: &str) -> bool {
    let l = p.to_ascii_lowercase();
    l.starts_with("\\\\.\\") || l.starts_with("//./") || (l.starts_with("/dev/") && l != "/dev/shm" && !l.starts_with("/dev/shm/")) || l.starts_with("\\\\?\\physicaldrive")
}

/// Pure pre-run check and plan. `purge_state_recorded` matters for the enterprise lane only.
pub fn plan(
    cfg: &ProfileConfig,
    target: &str,
    free_bytes: u64,
    capacity_bytes: Option<u64>,
    is_system_drive: bool,
    temp_readable: bool,
    purge_state_recorded: bool,
) -> Result<Plan, Refusal> {
    // A raw device is a target only when the config asks for raw mode; the path alone never does.
    if is_raw_path(target) && cfg.raw.is_none() {
        return Err(Refusal::RawDevice);
    }
    if cfg.fills == 0 || cfg.fills > 3 {
        return Err(Refusal::BadFills(cfg.fills));
    }
    if !(0.0..=FILL_OVERRUN_MAX_PCT).contains(&cfg.fill_overrun_pct) {
        return Err(Refusal::Gate(format!("refused: the fill overrun must be 0..{FILL_OVERRUN_MAX_PCT}% of one pass, got {}%", cfg.fill_overrun_pct)));
    }
    if cfg.settle_after_purge_s > SETTLE_MAX_S {
        return Err(Refusal::Gate(format!("refused: the settle after the secure erase must be 0..{SETTLE_MAX_S} s, got {} s", cfg.settle_after_purge_s)));
    }
    // A file run may use the system drive; a raw run never does.
    if is_system_drive && cfg.raw.is_some() {
        return Err(Refusal::SystemDrive);
    }
    if cfg.lane == Lane::Enterprise && !purge_state_recorded {
        return Err(Refusal::EnterpriseNeedsPurge);
    }
    let reserve = reserve_for(cfg.reserve_bytes, is_system_drive, capacity_bytes);
    if free_bytes <= reserve.saturating_add(1 << 20) {
        return Err(Refusal::NoSpace { free: free_bytes, reserve });
    }
    if !cfg.confirm_heavy_write {
        return Err(Refusal::NotConfirmed);
    }
    // The write cap is computed, never typed: fills x the volume's own capacity (two fills = twice the drive).
    // `size_limit_bytes` replaces the capacity in tests only.
    let capacity = capacity_bytes.filter(|c| *c > 0).ok_or(Refusal::NoCapacity)?;
    let cap = cfg.size_limit_bytes.map_or(capacity, |l| l.min(capacity));
    let budget = (cap - cap % cfg.bs.max(1)) * cfg.fills as u64 + overrun_bytes(cap, cfg.fill_overrun_pct, cfg.bs);
    // One pass cannot be longer than the file the free space allows.
    let mut per = (free_bytes - reserve).min(cap);
    per -= per % cfg.bs.max(1);
    let frac = Some(budget as f64 / capacity as f64);
    let recovery_passes = cfg.recovery_gaps_s.len() as u64;
    // Each recovery burst ends on its drop; at most it writes one pass. The plan and the wear check count that most.
    if recovery_passes > u64::from(u8::MAX) {
        return Err(Refusal::Gate("At most 255 recovery rounds fit in the recorded burst number.".into()));
    }
    let planned = per.checked_mul(cfg.fills as u64 + recovery_passes)
        .and_then(|v| v.checked_add(overrun_bytes(per, cfg.fill_overrun_pct, cfg.bs)))
        .ok_or_else(|| Refusal::Gate("Drive profile write budget overflow".into()))?;
    if let Some(limit) = cfg.max_profile_bytes.filter(|limit| planned > *limit) {
        return Err(Refusal::Gate(format!("Planned {planned} bytes exceed the {limit} byte profile write limit.")));
    }
    Ok(Plan {
        fills: cfg.fills,
        bytes_per_fill: per,
        byte_budget: budget,
        capacity_fraction: frac,
        // From what the run will write (the fills and every recovery burst at its most), not the fills' cap alone.
        est_secs_fast: planned as f64 / (3000.0 * MB),
        est_secs_slow: planned as f64 / (500.0 * MB),
        recovery_bursts: recovery_passes,
        stop_temp_c: Some(cfg.stop_temp_c),
        min_mbps: Some(cfg.min_mbps),
        low_secs: Some(cfg.low_secs),
        thermal_stop_active: temp_readable,
        planned_bytes: planned,
        capacity_bytes: capacity,
        partial_fill: (per as f64) < 0.95 * capacity as f64,
        token: None,
        identity: None,
        wear: None,
        raw: false,
        purge_first: false,
        erase: crate::purge::EraseChoice::Format,
        overrun_bytes: overrun_bytes(per, cfg.fill_overrun_pct, cfg.bs),
        settle_after_purge_s: 0,
        wear_note: if is_system_drive { system_drive_note(reserve) } else { String::new() } + &if recovery_passes == 0 {
            format!(
                "Writes {:.1} GB in total ({} passes of {:.1} GB; the cap is {:.1} GB = fills x the drive's capacity{}). This uses program/erase cycles of the drive; do not repeat it needlessly.",
                planned as f64 / GB,
                cfg.fills,
                per as f64 / GB,
                budget as f64 / GB,
                frac.map(|f| format!(", {:.2}x", f)).unwrap_or_default()
            )
        } else {
            format!(
                "Fills the drive {} time(s) ({:.1} GB each), then {} cache recovery rounds {} (at most {:.1} GB each). Up to {:.1} GB in total. This uses program/erase cycles of the drive. Avoid unnecessary repeats.",
                cfg.fills,
                per as f64 / GB,
                recovery_passes,
                if cfg.recovery_full_pass { "with full passes between idle gaps and a final probe to the sustained floor" } else { "that each write until the speed is back at the low sustained speed" },
                per as f64 / GB,
                planned as f64 / GB
            )
        },
        lane_note: match cfg.lane {
            Lane::Enterprise => "Enterprise lane: purge and precondition were done first.".into(),
            _ => "Consumer/prosumer lane: the budget is fills x the volume's capacity; the drive is not purged.".into(),
        },
    })
}

// ---------- stop rules ----------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum StopReason {
    IoError(String),
    Temperature(f64),
    CriticalWarning(u8),
    MediaErrors(u64),
    /// The health log stopped answering for this many polls in a row (the drive or its link dropped).
    LinkLost(u32),
    LowThroughput(u32),
    /// The queue did not drain after a stop and was cancelled.
    DrainTimeout,
    /// A health poll found another drive (different serial) behind the disk.
    IdentityChanged(String),
    /// The drive's host-written counter does not follow the bytes written (outside 2%).
    ByteMismatch(String),
    /// A write hit disk full although the file was preallocated: the free space was not what the plan said.
    DiskFull,
    /// Other programs filled the system drive during the run; the bytes that were still free.
    SpaceLow(u64),
    User,
}

impl StopReason {
    pub fn text(&self) -> String {
        match self {
            StopReason::IoError(e) => format!("I/O error: {e}"),
            StopReason::Temperature(t) => format!("temperature {t:.0} C reached the stop limit"),
            StopReason::CriticalWarning(w) => format!("NVMe Critical Warning 0x{w:02X}"),
            StopReason::MediaErrors(n) => format!("{n} new Media and Data Integrity Errors"),
            StopReason::LinkLost(n) => format!("the health log did not answer (or gave no temperature) for {n} polls in a row (link or drive lost)"),
            StopReason::DrainTimeout => "the outstanding requests did not finish in time and were cancelled".into(),
            StopReason::IdentityChanged(m) => format!("the drive changed during the run ({m})"),
            StopReason::ByteMismatch(m) => format!("byte check failed during the run: {m}"),
            StopReason::DiskFull => "disk full on a preallocated file: the volume had less free space than the plan counted on".into(),
            StopReason::SpaceLow(n) => format!("only {:.1} GB were free on the drive the PC runs from", *n as f64 / GB),
            StopReason::LowThroughput(n) => format!("under the minimum throughput for {n} s"),
            StopReason::User => "stopped by the user".into(),
        }
    }
}

/// Stop rules over the samples so far. A disk-full end of a fill is not an error and never reaches here.
pub fn check_stop(samples: &[Sample], cfg: &ProfileConfig) -> Option<StopReason> {
    let l = samples.last()?;
    if let Some(e) = &l.io_error {
        return Some(StopReason::IoError(e.clone()));
    }
    if let Some(t) = l.temp_c {
        if t >= cfg.stop_temp_c {
            return Some(StopReason::Temperature(t));
        }
    }
    if let Some(w) = l.crit_warn {
        if w != 0 {
            return Some(StopReason::CriticalWarning(w));
        }
    }
    if let Some(m) = l.media_errors_new {
        if m > 0 {
            return Some(StopReason::MediaErrors(m));
        }
    }
    if let Some(m) = &l.identity_changed {
        return Some(StopReason::IdentityChanged(m.clone()));
    }
    if l.health_misses >= super::profile_guard::MAX_HEALTH_MISSES {
        return Some(StopReason::LinkLost(l.health_misses));
    }
    if let Some(m) = &l.byte_mismatch {
        return Some(StopReason::ByteMismatch(m.clone()));
    }
    if let Some(free) = l.space_low {
        return Some(StopReason::SpaceLow(free));
    }
    // Seconds under the minimum, from the time stamps: a sample cut at a pass boundary is shorter than a second and
    // counts for what it lasted, not as a whole one.
    if l.idle {
        return None; // nothing is written in an idle gap; only the health rules above apply
    }
    let low_run = samples.iter().rev().take_while(|s| !s.idle && s.burst == l.burst && s.mbps < cfg.min_mbps).count();
    if low_run > 0 {
        let start = if low_run < samples.len() { samples[samples.len() - low_run - 1].t_s } else { 0.0 };
        let secs = (l.t_s - start).max(0.0);
        if secs > cfg.low_secs as f64 {
            return Some(StopReason::LowThroughput(secs.round() as u32));
        }
    }
    None
}

/// Stop condition from the budget: total bytes written reached fills x capacity.
pub fn budget_reached(bytes_written: u64, plan: &Plan) -> bool {
    bytes_written >= plan.byte_budget
}

/// Little's law over a set of seconds: in flight = IOPS x average latency; applied when the median is >= 0.9 x QD.
pub fn qd_applied(samples: &[Sample], qd: u32) -> Option<bool> {
    let mut f: Vec<f64> = samples
        .iter()
        .filter_map(|s| Some(s.iops? * s.avg_lat_us? / 1e6))
        .collect();
    if f.is_empty() {
        return None;
    }
    Some(median(&mut f) >= 0.9 * qd as f64)
}

// ---------- statistics ----------

pub fn median(v: &mut [f64]) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    let n = v.len();
    if n % 2 == 1 { v[n / 2] } else { (v[n / 2 - 1] + v[n / 2]) / 2.0 }
}

fn median_of(v: &[f64]) -> f64 {
    let mut c = v.to_vec();
    median(&mut c)
}

/// Linear-interpolated percentile, p in 0..=100.
pub fn percentile(v: &[f64], p: f64) -> f64 {
    let mut c: Vec<f64> = v.iter().copied().filter(|x| x.is_finite()).collect();
    if c.is_empty() {
        return f64::NAN;
    }
    c.sort_by(|a, b| a.total_cmp(b));
    let r = p.clamp(0.0, 100.0) / 100.0 * (c.len() - 1) as f64;
    let (lo, hi) = (r.floor() as usize, r.ceil() as usize);
    c[lo] + (c[hi] - c[lo]) * (r - lo as f64)
}

fn rolling_median(v: &[f64], w: usize) -> Vec<f64> {
    let h = w / 2;
    (0..v.len())
        .map(|i| median_of(&v[i.saturating_sub(h)..(i + h + 1).min(v.len())]))
        .collect()
}

/// Least-squares slope in C per minute; needs 5 readings.
pub fn temp_slope_c_per_min(pts: &[(f64, f64)]) -> Option<f64> {
    if pts.len() < 5 {
        return None;
    }
    let n = pts.len() as f64;
    let (sx, sy) = pts.iter().fold((0.0, 0.0), |a, p| (a.0 + p.0, a.1 + p.1));
    let (mx, my) = (sx / n, sy / n);
    let den: f64 = pts.iter().map(|p| (p.0 - mx).powi(2)).sum();
    if den == 0.0 {
        return None;
    }
    let num: f64 = pts.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum();
    Some(num / den * 60.0)
}

// ---------- tiers ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TierKind {
    Initial,
    Cliff,
    Step,
    Rise,
}

#[derive(Clone, Copy, Debug)]
pub struct TierCfg {
    /// Relative level change that counts (stable-plateau rule).
    pub shift: f64,
    /// Seconds the change must hold.
    pub hold: usize,
    pub settle: usize,
    pub ref_len: usize,
    /// New median under this fraction of the previous median = cliff (the drop rule).
    pub cliff_frac: f64,
    /// A tier shorter than this many seconds is merged into the one before it.
    pub min_len: usize,
    /// A tier whose median is within this fraction of the previous tier's is merged into it.
    pub merge_frac: f64,
}

impl Default for TierCfg {
    fn default() -> Self {
        TierCfg { shift: 0.08, hold: 10, settle: 2, ref_len: 5, cliff_frac: 0.6, min_len: 8, merge_frac: 0.04 }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tier {
    pub kind: TierKind,
    pub start_s: f64,
    pub end_s: f64,
    /// Bytes written in this fill before the tier starts.
    pub start_gb: f64,
    pub mean_mbps: f64,
    pub median_mbps: f64,
    pub temp_start_c: Option<f64>,
    pub temp_end_c: Option<f64>,
    pub temp_slope_c_per_min: Option<f64>,
    /// Seconds from the tier start until the rolling median is inside the tier's band.
    pub settle_s: Option<f64>,
}

/// Tiers of one fill (samples of a single fill, in order).
pub fn detect_tiers(s: &[Sample], cfg: &TierCfg) -> Vec<Tier> {
    let n = s.len();
    if n == 0 {
        return vec![];
    }
    let m: Vec<f64> = s.iter().map(|x| x.mbps).collect();
    let rm = rolling_median(&m, 5);
    let mut starts: Vec<usize> = vec![0];
    let mut cur = 0usize;
    loop {
        let lo = cur + cfg.settle;
        let hi = lo + cfg.ref_len;
        if hi > n {
            break;
        }
        let r = median_of(&m[lo..hi]);
        #[allow(clippy::neg_cmp_op_on_partial_ord)] // NaN must be rejected here, and the negated comparison is what rejects it
        if !(r > 0.0) {
            break;
        }
        let (mut i, mut run, mut found) = (hi, None::<usize>, None::<usize>);
        while i < n {
            if ((rm[i] - r) / r).abs() > cfg.shift {
                let rs = *run.get_or_insert(i);
                if i + 1 - rs >= cfg.hold {
                    found = Some(rs);
                    break;
                }
            } else {
                run = None;
            }
            i += 1;
        }
        let Some(rs) = found else { break };
        let up = rm[rs] > r;
        let mut j = rs;
        while j > hi && (((m[j - 1] - r) / r).abs() > cfg.shift) && ((m[j - 1] > r) == up) {
            j -= 1;
        }
        starts.push(j);
        cur = j;
    }
    // Drop boundaries that only mark a ramp or noise: a tier shorter than `min_len` seconds, or one whose median is
    // within `merge_frac` of the tier before it, is merged into that tier (found on the real G2b series).
    loop {
        let med = |k: usize| median_of(&m[starts[k]..starts.get(k + 1).copied().unwrap_or(n)]);
        let bad = (1..starts.len()).find(|&k| {
            let len = starts.get(k + 1).copied().unwrap_or(n) - starts[k];
            len < cfg.min_len || ((med(k) - med(k - 1)) / med(k - 1)).abs() < cfg.merge_frac
        });
        match bad {
            Some(k) => {
                starts.remove(k);
            }
            None => break,
        }
    }
    let base_bytes = |idx: usize| if idx == 0 { 0 } else { s[idx - 1].bytes_cum.saturating_sub(first_base(s)) };
    let mut tiers = Vec::new();
    for (k, &a) in starts.iter().enumerate() {
        let b = starts.get(k + 1).copied().unwrap_or(n);
        let med = median_of(&m[a..b]);
        let mean = m[a..b].iter().sum::<f64>() / (b - a) as f64;
        let kind = if k == 0 {
            TierKind::Initial
        } else {
            let prev = tiers.last().map(|t: &Tier| t.median_mbps).unwrap_or(med);
            if med > prev { TierKind::Rise } else if med < cfg.cliff_frac * prev { TierKind::Cliff } else { TierKind::Step }
        };
        let pts: Vec<(f64, f64)> = s[a..b].iter().filter_map(|x| Some((x.t_s, x.temp_c?))).collect();
        let settle = (a..b).find(|&i| ((rm[i] - med) / med).abs() <= cfg.shift).map(|i| s[i].t_s - s[a].t_s);
        tiers.push(Tier {
            kind,
            start_s: s[a].t_s,
            end_s: s[b - 1].t_s,
            start_gb: base_bytes(a) as f64 / GB,
            mean_mbps: mean,
            median_mbps: med,
            temp_start_c: pts.first().map(|p| p.1),
            temp_end_c: pts.last().map(|p| p.1),
            temp_slope_c_per_min: temp_slope_c_per_min(&pts),
            settle_s: settle,
        });
    }
    tiers
}

/// Bytes at the end of the sample before this fill began is not known from one fill's slice, so the slice's first
/// sample bytes are taken as written during the first second: base = first.bytes_cum minus that second's bytes.
fn first_base(s: &[Sample]) -> u64 {
    let f = &s[0];
    f.bytes_cum.saturating_sub((f.mbps * MB) as u64)
}

// ---------- cache recovery ----------

/// Seconds the smoothed speed must stay under the drop line to end a burst. A dip that comes back inside this window is a
/// thermal dip, not the end (the drop rule).
pub const DROP_HOLD_S: usize = 5;
/// Trailing rolling-median window for the smoothed speed, in seconds. Trailing, so a live check never looks ahead.
pub const SMOOTH_S: usize = 5;
/// The early seconds of the fill whose smoothed median is the cache speed: a robust median of the fast region, not its peak.
pub const CACHE_EARLY_S: usize = 30;

/// The probe length, in seconds, of a burst that started at or below the drop line.
pub const RECOVERY_HOLD_S: usize = 10;
/// A burst that starts under the drop line but at least this many times the fill's floor tier has a middle tier back (for
/// example a full drive that writes at 3.7 GB/s, between its 4.7 GB/s cache and 1.5 GB/s post-cache speed). It writes until
/// that tier drops instead of stopping after the 10 s probe.
pub const PARTIAL_MIN_RATIO: f64 = 1.25;

/// How a burst ended, judged on its written seconds in order. `Some((first_low, from_start))`: the first of `hold` seconds in a
/// row under `threshold`; `from_start` when that run starts at the burst's first second (the drive had not recovered).
/// Used by the cliff check in burst_protocol and by copy_bench; the recovery bursts use `read_burst`.
pub fn burst_drop(mbps: &[f64], threshold: f64, hold: usize) -> Option<(usize, bool)> {
    let mut run = 0usize;
    for (i, v) in mbps.iter().enumerate() {
        if *v < threshold {
            run += 1;
            if run >= hold {
                let first = i + 1 - run;
                return Some((first, first == 0));
            }
        } else {
            run = 0;
        }
    }
    None
}

/// What the drive's own first fill says about its cache: the cache speed, the post-cache speed and the drop line between them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CacheProfile {
    /// Median of the smoothed speed over the first `CACHE_EARLY_S` seconds of the fill.
    pub cache_mbps: f64,
    /// Median of the written seconds from 60% to 95% of the fill: the stretch before the near-full tail.
    pub post_cache_mbps: f64,
    /// Halfway between the two. A burst that writes under it for `DROP_HOLD_S` seconds has dropped to post-cache.
    pub drop_line_mbps: f64,
    /// Bytes the fill wrote before its own drop under the line (the same rule); None when the fill never dropped.
    pub cache_bytes: Option<u64>,
    /// The fill's lowest sustained tier: the 10th percentile of the 30 s trailing median from 20% to 95% of the fill (the
    /// folding or direct-to-TLC speed under a middle tier such as a thermal sawtooth). A burst writes until it falls toward it.
    #[serde(default)]
    pub floor_mbps: f64,
}

/// Trailing-median window for the floor tier, in seconds: long enough that a thermal sawtooth or a short dip is not a tier.
pub const FLOOR_SMOOTH_S: usize = 30;

/// Trailing median over `w` seconds: entry i is the median of the seconds up to and including i.
fn trailing_median(v: &[f64], w: usize) -> Vec<f64> {
    (0..v.len()).map(|i| median_of(&v[i.saturating_sub(w - 1)..=i])).collect()
}

/// The first index where the smoothed speed stays under `line` for `DROP_HOLD_S` seconds in a row (the run's first second).
fn sustained_drop(smoothed: &[f64], line: f64) -> Option<usize> {
    let mut run = 0usize;
    for (i, &v) in smoothed.iter().enumerate() {
        if v < line {
            run += 1;
            if run >= DROP_HOLD_S {
                return Some(i + 1 - run);
            }
        } else {
            run = 0;
        }
    }
    None
}

/// Cache and post-cache speeds from the fill's own seconds. None for an empty fill.
pub fn cache_profile(fill: &[Sample]) -> Option<CacheProfile> {
    if fill.is_empty() {
        return None;
    }
    let m: Vec<f64> = fill.iter().map(|x| x.mbps).collect();
    let n = m.len();
    let sm = trailing_median(&m, SMOOTH_S);
    let cache_mbps = median_of(&sm[..n.min(CACHE_EARLY_S)]);
    let (a, b) = (n * 3 / 5, n - n / 20);
    let post_cache_mbps = median_of(if b > a { &m[a..b] } else { &m[..] });
    let drop_line_mbps = post_cache_mbps + 0.5 * (cache_mbps - post_cache_mbps);
    let cache_bytes = if cache_mbps > post_cache_mbps {
        sustained_drop(&sm, drop_line_mbps).map(|at| if at == 0 { 0 } else { fill[at - 1].bytes_cum.saturating_sub(first_base(fill)) })
    } else {
        None
    };
    let floor_mbps = {
        let long = trailing_median(&m, FLOOR_SMOOTH_S);
        let (fa, fb) = (n / 5, n - n / 20);
        let mut v: Vec<f64> = if fb > fa { long[fa..fb].to_vec() } else { long.clone() };
        v.sort_by(|x, y| x.total_cmp(y));
        v[(v.len() - 1) / 10]
    };
    Some(CacheProfile { cache_mbps, post_cache_mbps, drop_line_mbps, cache_bytes, floor_mbps })
}

/// How one burst's written seconds ended.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BurstEnd {
    /// The burst started above the drop line (cache came back), dropped under it at `at`, and then wrote on until its speed was
    /// back at the fill's floor (`BurstRead::floor_at`).
    Dropped { at: usize },
    /// The burst started under the drop line but above the fill's floor tier (a middle tier), that tier dropped at `at`
    /// (under the line halfway between its start and the floor), and it wrote on until it was back at the floor.
    PartialDropped { at: usize },
    /// The burst started at the floor and was cut after the `RECOVERY_HOLD_S` probe; `at` is the last probe second.
    Probe { at: usize },
    /// The speed stayed under the line while heat-limited for `THERMAL_END_HOLD_S` s from `at`, before any cool drop: the
    /// drive throttled for heat, so where its recovered cache ends is not seen.
    Thermal { at: usize },
}

/// A burst is back at the low sustained speed when its `FLOOR_REACH_SMOOTH_S` trailing median stays at or under this many
/// times the fill's floor for `DROP_HOLD_S` seconds.
pub const FLOOR_REACHED_RATIO: f64 = 1.15;
/// Trailing-median window for the floor check: longer than a thermal dip (a few seconds to near 0 MB/s on G:), so a dip is
/// never read as the floor.
pub const FLOOR_REACH_SMOOTH_S: usize = 15;

/// The heat limit ceiling: 70 C, where the E18 Game IO drives slow themselves down.
pub const DEFAULT_THERMAL_LIMIT_C: f64 = 70.0;

/// The heat limit for a run with none set: the lower of the drive's WCTEMP and `DEFAULT_THERMAL_LIMIT_C`. Some drives
/// report a WCTEMP above where they slow down; the E18 Game IO reports 84 C and slows at about 70 C. A WCTEMP outside
/// 40..=110 C, or none, is ignored and the default applies.
pub fn default_thermal_limit_c(wctemp_c: Option<f64>) -> f64 {
    match wctemp_c {
        Some(c) if (40.0..=110.0).contains(&c) => c.min(DEFAULT_THERMAL_LIMIT_C),
        _ => DEFAULT_THERMAL_LIMIT_C,
    }
}

#[cfg(test)]
mod default_thermal_limit_tests {
    use super::*;

    #[test]
    fn default_thermal_limit_is_the_lower_of_wctemp_and_70() {
        assert_eq!(default_thermal_limit_c(None), 70.0, "no WCTEMP: the default");
        assert_eq!(default_thermal_limit_c(Some(84.0)), 70.0, "WCTEMP above the slow-down point: 70");
        assert_eq!(default_thermal_limit_c(Some(65.0)), 65.0, "WCTEMP below 70: the WCTEMP");
        assert_eq!(default_thermal_limit_c(Some(30.0)), 70.0, "out of range (under 40): the default");
        assert_eq!(default_thermal_limit_c(Some(120.0)), 70.0, "out of range (over 110): the default");
    }
}
/// Seconds a second stays heat-limited after the temperature falls back under the limit: firmware releases a throttle late.
pub const HOT_HOLD_S: usize = 10;
/// A round whose speed is under its line while heat-limited for this many seconds in a row ends as thermal-limited: the drive
/// cannot stay cool enough to show where its recovered cache ends, and writing on only measures heat.
pub const THERMAL_END_HOLD_S: usize = 30;

/// Per written second: heat-limited (temperature at or over `limit_c`, or within `HOT_HOLD_S` s after it). None limit = none.
pub fn hot_mask(temps: &[Option<f64>], limit_c: Option<f64>) -> Vec<bool> {
    let Some(limit) = limit_c else { return vec![false; temps.len()] };
    let mut out = vec![false; temps.len()];
    let mut last_hot: Option<usize> = None;
    for (i, t) in temps.iter().enumerate() {
        if t.is_some_and(|c| c >= limit) {
            last_hot = Some(i);
        }
        out[i] = last_hot.is_some_and(|h| i - h <= HOT_HOLD_S);
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
pub struct BurstRead {
    /// Median of the first five written seconds.
    pub start_mbps: f64,
    /// None while the burst is still writing. Set when the burst is back at the floor (or after the probe); the burst then stops.
    pub end: Option<BurstEnd>,
    /// Dips under the burst's line that came back inside the smoothing window. Logged, and they do not end the burst.
    pub thermal_dips: u32,
    /// The line the recovered tier is judged against: the drop line, or for a middle tier halfway between its start and the
    /// fill's floor tier. 0 for a probe.
    pub line_mbps: f64,
    /// First second at which the recovered tier dropped under `line_mbps` (held `DROP_HOLD_S` s), even while the burst still writes.
    pub tier_drop_at: Option<usize>,
    /// First second of the run that put the burst back at the floor; the burst ended there.
    pub floor_at: Option<usize>,
    /// Written seconds that were heat-limited (see `hot_mask`).
    pub hot_s: u32,
}

fn first_hold_under(v: &[f64], line: f64, hot: &[bool]) -> (Option<usize>, u32) {
    let (mut run, mut dips) = (0usize, 0u32);
    for (i, &x) in v.iter().enumerate() {
        // A heat-limited second is no evidence of a cache or tier end: it breaks a run under the line.
        if hot.get(i).copied().unwrap_or(false) {
            run = 0;
            continue;
        }
        if x < line {
            run += 1;
            if run >= DROP_HOLD_S {
                return (Some(i + 1 - run), dips);
            }
        } else {
            if run > 0 {
                dips += 1;
            }
            run = 0;
        }
    }
    (None, dips)
}

/// Reads one burst from its written seconds. A burst that starts above the drop line has recovered cache; one that starts under
/// it but at least `PARTIAL_MIN_RATIO` times the fill's floor has a middle tier back. Either writes through the drop of that
/// tier (`tier_drop_at`) and on until its speed is back at the floor (`FLOOR_REACHED_RATIO` x floor), then ends. One that starts
/// at the floor is a probe and ends after `RECOVERY_HOLD_S` seconds. With no floor known (older reports) it ends at the tier
/// drop. The one-pass byte cap and the safety stops are the caller's.
pub fn read_burst(mbps: &[f64], drop_line: f64, floor: f64, hot: &[bool]) -> BurstRead {
    let hot_s = hot.iter().take(mbps.len()).filter(|h| **h).count() as u32;
    let none = |start_mbps: f64, line_mbps: f64| BurstRead { start_mbps, end: None, thermal_dips: 0, line_mbps, tier_drop_at: None, floor_at: None, hot_s };
    if mbps.is_empty() {
        return none(0.0, 0.0);
    }
    // The start needs five written seconds before it is judged; until then the burst keeps writing.
    if mbps.len() < 5 {
        return none(median_of(mbps), drop_line);
    }
    let start_mbps = median_of(&mbps[..5]);
    let (line, partial) = if start_mbps > drop_line && (floor <= 0.0 || start_mbps >= PARTIAL_MIN_RATIO * floor) {
        (drop_line, false)
    } else if floor > 0.0 && start_mbps >= PARTIAL_MIN_RATIO * floor {
        (floor + 0.5 * (start_mbps - floor), true)
    } else {
        let end = (mbps.len() >= RECOVERY_HOLD_S).then_some(BurstEnd::Probe { at: RECOVERY_HOLD_S - 1 });
        return BurstRead { start_mbps, end, thermal_dips: 0, line_mbps: 0.0, tier_drop_at: None, floor_at: end.map(|_| 0), hot_s };
    };
    let sm5 = trailing_median(mbps, SMOOTH_S);
    let (tier_drop_at, dips) = first_hold_under(&sm5, line, hot);
    // Heat-limited and under the line for THERMAL_END_HOLD_S s before any cool drop: the round ends as thermal.
    let mut run = 0usize;
    let mut thermal_at = None;
    for (i, &x) in sm5.iter().enumerate() {
        if tier_drop_at.is_some_and(|d| i >= d) {
            break;
        }
        if hot.get(i).copied().unwrap_or(false) && x < line {
            run += 1;
            if run >= THERMAL_END_HOLD_S {
                thermal_at = Some(i + 1 - run);
                break;
            }
        } else {
            run = 0;
        }
    }
    if let Some(at) = thermal_at {
        return BurstRead { start_mbps, end: Some(BurstEnd::Thermal { at }), thermal_dips: dips, line_mbps: line, tier_drop_at: None, floor_at: None, hot_s };
    }
    let tag = |at: usize| if partial { BurstEnd::PartialDropped { at } } else { BurstEnd::Dropped { at } };
    if floor <= 0.0 {
        return BurstRead { start_mbps, end: tier_drop_at.map(tag), thermal_dips: dips, line_mbps: line, tier_drop_at, floor_at: tier_drop_at, hot_s };
    }
    let floor_line = (FLOOR_REACHED_RATIO * floor).min(line);
    let floor_at = tier_drop_at.and_then(|d| {
        let sm = trailing_median(mbps, FLOOR_REACH_SMOOTH_S);
        first_hold_under(&sm[d..], floor_line, hot.get(d..).unwrap_or(&[])).0.map(|k| d + k)
    });
    let end = floor_at.and(tier_drop_at).map(tag);
    BurstRead { start_mbps, end, thermal_dips: dips, line_mbps: line, tier_drop_at, floor_at, hot_s }
}

/// Phase of one recovery burst in the report: where it started against the fill, what it recovered and how it ended.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RecoveryBurst {
    pub burst: u8,
    pub idle_s: u32,
    /// "recovered_then_dropped": started above the drop line and dropped under it; "partly_recovered_then_dropped": started
    /// under the drop line but on a middle tier above the fill's floor tier, and that tier dropped; "not_recovered": started at
    /// the floor (a 10 s probe); "no_drop_in_pass": still above its line when its one-pass cap ended it;
    /// "stopped": a safety stop.
    pub outcome: String,
    /// Median of the burst's first five written seconds.
    pub start_mbps: f64,
    /// That as a share of the first fill's burst speed.
    pub start_vs_fill: Option<f64>,
    /// The fill's post-cache speed: the level a drop goes to.
    pub post_cache_mbps: f64,
    /// The fill's drop line: halfway between the fill's cache and post-cache speeds.
    pub drop_line_mbps: f64,
    /// The fill's lowest sustained tier (`CacheProfile::floor_mbps`). Absent in older reports.
    #[serde(default)]
    pub floor_mbps: f64,
    /// The line this burst was judged against: the drop line, or for a middle tier halfway between the burst's start and the
    /// fill's floor tier; 0 for a probe. Absent in older reports.
    #[serde(default)]
    pub burst_line_mbps: f64,
    /// Bytes the burst had written when its speed was back at the fill's floor (where it stopped); None for a probe or when the
    /// pass cap or a stop ended it first. Absent in older reports.
    #[serde(default)]
    pub back_at_floor_bytes: Option<u64>,
    /// Bytes written before the drop (the cache that came back); None when it did not drop.
    pub recovered_bytes: Option<u64>,
    /// That as a share of the fill's cache (`CacheProfile::cache_bytes`).
    pub recovered_vs_fill_cache: Option<f64>,
    /// Dips under the drop line that came back inside the smoothing window; they did not end the burst.
    pub thermal_dips: u32,
    /// Written seconds at or over the drive's heat limit (`ProfileConfig::thermal_limit_c`). Absent in older reports.
    #[serde(default)]
    pub hot_s: u32,
    /// For a thermal-limited round: bytes written when the heat-limited slowdown began. Absent in older reports.
    #[serde(default)]
    pub thermal_at_bytes: Option<u64>,
    pub bytes: u64,
    pub seconds: f64,
}

pub fn analyze_recovery(samples: &[Sample], cfg: &ProfileConfig, fills: &[FillSummary], stopped: bool) -> Vec<RecoveryBurst> {
    let fill1: Vec<Sample> = samples.iter().filter(|s| s.fill == 1 && !s.overrun).cloned().collect();
    let Some(cache) = cache_profile(&fill1) else { return vec![] };
    let fill_burst = fills.first().map(|f| f.burst_mbps).filter(|v| *v > 0.0);
    let fill_cache = cache.cache_bytes.filter(|c| *c > 0).map(|c| c as f64);
    let last_burst = samples.iter().filter_map(|s| s.burst).max().unwrap_or(0);
    let mut out = Vec::new();
    for (k, gap) in cfg.recovery_gaps_s.iter().enumerate() {
        let b = (k + 1) as u8;
        let w: Vec<&Sample> = samples.iter().filter(|s| s.burst == Some(b) && !s.idle).collect();
        if w.is_empty() {
            continue;
        }
        let before = samples.iter().filter(|s| s.burst.is_none_or(|x| x < b)).map(|s| s.bytes_cum).max().unwrap_or(0);
        let mbps: Vec<f64> = w.iter().map(|s| s.mbps).collect();
        let hot = hot_mask(&w.iter().map(|s| s.temp_c).collect::<Vec<_>>(), cfg.thermal_limit_c);
        let read = read_burst(&mbps, cache.drop_line_mbps, cache.floor_mbps, &hot);
        let at_bytes = |at: usize| if at == 0 { 0 } else { w[at - 1].bytes_cum.saturating_sub(before) };
        let partial = read.line_mbps > 0.0 && read.start_mbps <= cache.drop_line_mbps;
        let (outcome, rec) = match (read.end, read.tier_drop_at) {
            (Some(BurstEnd::Probe { .. }), _) => ("not_recovered", None),
            (Some(BurstEnd::Thermal { .. }), _) => ("thermal_limited", None),
            (Some(BurstEnd::Dropped { at }), _) => ("recovered_then_dropped", Some(at_bytes(at))),
            (Some(BurstEnd::PartialDropped { at }), _) => ("partly_recovered_then_dropped", Some(at_bytes(at))),
            // The tier dropped but the pass cap or a stop ended the burst before it was back at the floor.
            (None, Some(at)) if partial => ("partly_recovered_then_dropped", Some(at_bytes(at))),
            (None, Some(at)) => ("recovered_then_dropped", Some(at_bytes(at))),
            _ if stopped && b == last_burst => ("stopped", None),
            _ => ("no_drop_in_pass", None),
        };
        let floor_reached = read.floor_at.is_some() && !matches!(read.end, Some(BurstEnd::Probe { .. }) | Some(BurstEnd::Thermal { .. }));
        let thermal_at_bytes = match read.end {
            Some(BurstEnd::Thermal { at }) => Some(at_bytes(at)),
            _ => None,
        };
        out.push(RecoveryBurst {
            burst: b,
            idle_s: *gap,
            outcome: outcome.into(),
            start_mbps: read.start_mbps,
            start_vs_fill: fill_burst.map(|f| read.start_mbps / f),
            post_cache_mbps: cache.post_cache_mbps,
            drop_line_mbps: cache.drop_line_mbps,
            floor_mbps: cache.floor_mbps,
            burst_line_mbps: read.line_mbps,
            back_at_floor_bytes: read.floor_at.filter(|_| floor_reached).map(at_bytes),
            recovered_bytes: rec,
            recovered_vs_fill_cache: rec.zip(fill_cache).map(|(r, c)| r as f64 / c),
            thermal_dips: read.thermal_dips,
            hot_s: read.hot_s,
            thermal_at_bytes,
            bytes: w.last().unwrap().bytes_cum.saturating_sub(before),
            seconds: w.last().unwrap().t_s - w[0].t_s + 1.0,
        });
    }
    out
}

// ---------- fills ----------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FillSummary {
    pub fill: u8,
    pub seconds: f64,
    pub bytes: u64,
    pub median_mbps: f64,
    pub mean_mbps: f64,
    pub p1_mbps: f64,
    pub p99_mbps: f64,
    /// Share of seconds under 50% of the fill-1 burst rate.
    pub frac_below_half_burst: f64,
    pub burst_mbps: f64,
    pub tiers: Vec<Tier>,
    pub first_drop_gb: Option<f64>,
    pub peak_temp_c: Option<f64>,
}

/// Median of the first 10 seconds.
pub fn burst_mbps(s: &[Sample]) -> f64 {
    median_of(&s.iter().take(10).map(|x| x.mbps).collect::<Vec<_>>())
}

pub fn summarize_fill(all: &[Sample], fill: u8, burst_ref: f64, cfg: &TierCfg) -> Option<FillSummary> {
    let s: Vec<Sample> = all.iter().filter(|x| x.fill == fill).cloned().collect();
    if s.is_empty() {
        return None;
    }
    let m: Vec<f64> = s.iter().map(|x| x.mbps).collect();
    let tiers = detect_tiers(&s, cfg);
    // Samples tagged fill 0 (the idle gaps and the cache-recovery bursts) carry the running total of the whole run; they are not an earlier fill.
    let prev_bytes = all.iter().filter(|x| x.fill > 0 && x.fill < fill).map(|x| x.bytes_cum).max().unwrap_or(0);
    let bytes = s.last().unwrap().bytes_cum.saturating_sub(prev_bytes);
    Some(FillSummary {
        fill,
        seconds: s.last().unwrap().t_s - s[0].t_s + 1.0,
        bytes,
        median_mbps: median_of(&m),
        mean_mbps: m.iter().sum::<f64>() / m.len() as f64,
        p1_mbps: percentile(&m, 1.0),
        p99_mbps: percentile(&m, 99.0),
        frac_below_half_burst: m.iter().filter(|v| **v < 0.5 * burst_ref).count() as f64 / m.len() as f64,
        burst_mbps: burst_mbps(&s),
        first_drop_gb: tiers.get(1).map(|t| t.start_gb),
        peak_temp_c: s.iter().filter_map(|x| x.temp_c).fold(None, |a: Option<f64>, t| Some(a.map_or(t, |v| v.max(t)))),
        tiers,
    })
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Comparison {
    pub median_ratio: f64,
    pub burst_ratio: f64,
    /// Where each fill's write speed first stepped down (GB into the fill): a throughput step, not a measured cache
    /// size.
    pub first_step_gb_fill1: Option<f64>,
    pub first_step_gb_fill2: Option<f64>,
    pub tiers_fill1: usize,
    pub tiers_fill2: usize,
    pub verdict: String,
}

/// The size of a fast first stage, named only when the second tier is a cliff (under 60% of the first); a smaller step is
/// a step, not proof of a cache.
pub fn cliff_gb(f: &FillSummary) -> Option<f64> {
    f.tiers.get(1).filter(|t| t.kind == TierKind::Cliff).map(|t| t.start_gb)
}

pub fn compare(f1: &FillSummary, f2: &FillSummary) -> Comparison {
    let median_ratio = f2.median_mbps / f1.median_mbps;
    let burst_ratio = f2.burst_mbps / f1.burst_mbps;
    let verdict = if burst_ratio < 0.6 {
        "fill 2 starts far below fill 1's burst: the fast first stage was not available again at the start of the in-place second pass (the cause is not separated here)".to_string()
    } else if median_ratio < 0.85 {
        "fill 2 is slower than fill 1 overall (consistent with a drive that has to reclaim space while writing; not separated from heat)".to_string()
    } else if median_ratio > 1.15 {
        "fill 2 is faster than fill 1".to_string()
    } else {
        "fill 2 behaves like fill 1 (within 15% on the median)".to_string()
    };
    Comparison {
        median_ratio,
        burst_ratio,
        first_step_gb_fill1: cliff_gb(f1),
        first_step_gb_fill2: cliff_gb(f2),
        tiers_fill1: f1.tiers.len(),
        tiers_fill2: f2.tiers.len(),
        verdict,
    }
}

// ---------- window, limits, transition ----------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkingWindow {
    pub fill: u8,
    pub start_s: f64,
    pub end_s: f64,
    pub start_gb: f64,
    pub median_mbps: f64,
    pub p1_mbps: f64,
    pub p99_mbps: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Limit {
    pub kind: String,
    pub fill: u8,
    pub at_s: f64,
    pub at_gb: f64,
    pub reading: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Transition {
    /// Seconds from the start of fill 2 until its rolling median is inside its first tier's band.
    pub fill_switch_settle_s: Option<f64>,
}

/// The last tier of the last fill is where results settle for the sustained write workload.
pub fn working_window(all: &[Sample], fills: &[FillSummary]) -> Option<WorkingWindow> {
    let f = fills.last()?;
    let t = f.tiers.last()?;
    let v: Vec<f64> = all.iter().filter(|x| x.fill == f.fill && x.t_s >= t.start_s && x.t_s <= t.end_s).map(|x| x.mbps).collect();
    Some(WorkingWindow {
        fill: f.fill,
        start_s: t.start_s,
        end_s: t.end_s,
        start_gb: t.start_gb,
        median_mbps: t.median_mbps,
        p1_mbps: percentile(&v, 1.0),
        p99_mbps: percentile(&v, 99.0),
    })
}

pub fn behavior_limits(fills: &[FillSummary], stop: Option<&StopReason>) -> Vec<Limit> {
    let mut out = Vec::new();
    for f in fills {
        for (k, t) in f.tiers.iter().enumerate().skip(1) {
            let kind = match (f.fill, k, t.kind) {
                (1, 1, TierKind::Cliff) => "first_step", // a throughput step; a cache is one possible cause, not shown here
                (_, _, TierKind::Rise) => "tier_rise",
                _ => "tier_step",
            };
            let prev = &f.tiers[k - 1];
            out.push(Limit {
                kind: kind.into(),
                fill: f.fill,
                at_s: t.start_s,
                at_gb: t.start_gb,
                reading: format!("{:.0} MB/s -> {:.0} MB/s (median)", prev.median_mbps, t.median_mbps),
            });
        }
        if let Some(p) = f.peak_temp_c {
            out.push(Limit { kind: "peak_temperature".into(), fill: f.fill, at_s: f64::NAN, at_gb: f64::NAN, reading: format!("{p:.0} C") });
        }
    }
    if let Some(s) = stop {
        out.push(Limit { kind: "stop_rule".into(), fill: fills.last().map(|f| f.fill).unwrap_or(1), at_s: f64::NAN, at_gb: f64::NAN, reading: s.text() });
    }
    out
}

pub fn transition(all: &[Sample], fills: &[FillSummary], cfg: &TierCfg) -> Transition {
    let f2: Vec<&Sample> = all.iter().filter(|x| x.fill == 2).collect();
    let settle = fills.iter().find(|f| f.fill == 2).and_then(|f| {
        // Settles into the level the pass ends in (its working tier), not the initial transient.
        let t0 = f.tiers.last()?;
        let m: Vec<f64> = f2.iter().map(|x| x.mbps).collect();
        let rm = rolling_median(&m, 5);
        (0..rm.len()).find(|&i| ((rm[i] - t0.median_mbps) / t0.median_mbps).abs() <= cfg.shift).map(|i| f2[i].t_s - f2[0].t_s)
    });
    Transition { fill_switch_settle_s: settle }
}

// ---------- result ----------

pub const FLAG_SINGLE_PASS: &str = "single_pass_exploratory";
/// The wait after the secure erase ended without a quiet drive.
pub const FLAG_DRIVE_NOT_QUIET: &str = "drive_not_quiet";
pub const FLAG_THERMAL_UNAVAILABLE: &str = "thermal_unavailable";
pub const FLAG_STOPPED_EARLY: &str = "stopped_early";
pub const FLAG_BYTES_MISMATCH: &str = "write_bytes_mismatch";
pub const FLAG_QD_NOT_APPLIED: &str = "qd_not_applied";
pub const FLAG_STATE_UNKNOWN: &str = "state_unknown";
/// The start state was declared by the user (typed or picked), not measured; `state_unknown` is raised too.
pub const FLAG_STATE_DECLARED: &str = "state_declared";
pub const FLAG_PARTIAL_FILL: &str = "partial_fill";
pub const FLAG_DRAIN_TIMEOUT: &str = "drain_timeout";
pub const FLAG_TRIM_FAILED: &str = "trim_failed";
/// The trim ran, but the sync before it did not finish: the freed space may not be committed (RC-17).
pub const FLAG_TRIM_UNSYNCED: &str = "trim_unsynced";
pub const FLAG_COLLECTOR_INTERFERENCE: &str = "collector_interference";
pub const FLAG_CACHE_NOT_RECOVERED: &str = "cache_not_recovered";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Cleanup {
    pub deleted: bool,
    /// Total free bytes of the volume (not the caller's share) read at the start of the run, in the same call as the
    /// capacity below, so the fill level compares one basis at one moment.
    pub free_before_bytes: Option<u64>,
    /// Total free bytes of the volume after the file was deleted (same basis as `free_before_bytes`).
    pub free_after_bytes: Option<u64>,
    /// Total bytes of the volume, read with `free_before_bytes` at the start of the run.
    #[serde(default)]
    pub capacity_before_bytes: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ByteCheck {
    /// Drive counter delta (host writes) in bytes, `None` = unavailable on this platform or drive.
    pub drive_delta_bytes: Option<u64>,
    /// False when the run wrote too little for the counter's 512,000-byte unit to judge a 2% match.
    #[serde(default)]
    pub judged: bool,
    pub issued_bytes: u64,
    pub ratio: Option<f64>,
    pub note: String,
}

pub fn byte_check(drive_delta: Option<u64>, issued: u64) -> ByteCheck {
    match drive_delta {
        Some(d) if issued > 0 => {
            let r = d as f64 / issued as f64;
            // The counter counts in units of 512,000 bytes: under about 50 MB a 2% check means nothing.
            let judged = issued >= 51_200_000;
            ByteCheck { drive_delta_bytes: Some(d), judged, issued_bytes: issued, ratio: Some(r), note: format!("drive counter {d} bytes vs issued {issued} bytes (ratio {r:.4}){}", if judged { "" } else { "; too little written to judge a 2% match" }) }
        }
        _ => ByteCheck { drive_delta_bytes: None, judged: false, issued_bytes: issued, ratio: None, note: "unavailable: no host-written counter was readable".into() },
    }
}

/// The drive's health counters at one moment (NVMe log 02h).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HealthSnap {
    pub percentage_used: u8,
    pub data_units_written: u64,
    pub written_bytes: u64,
    pub media_errors: u64,
    pub critical_warning: u8,
    pub temp_c: Option<f64>,
}

/// Run facts from outside the per-second log (identity, health, wear, trim, leaks).
#[derive(Clone, Debug, Default)]
pub struct RunExtras {
    pub identity: Option<DriveIdent>,
    pub health_before: Option<HealthSnap>,
    pub health_after: Option<HealthSnap>,
    pub wear: Option<WearInfo>,
    pub trim: Option<TrimOutcome>,
    pub leaked: bool,
    pub drain_timed_out: bool,
    /// The quiet gate's collector acknowledgement text (`confirmed_stopped`, `no_socket`, `not_required`, ...).
    pub collector_ack: Option<String>,
    /// Why the collector's stopped acknowledgement no longer held at the end of the run, if it did not.
    pub collector_interference: Option<String>,
    pub start_state: Option<String>,
    pub run_id: String,
    pub now_utc: String,
    /// When the trim returned ok (UTC); None when no trim completed. Recorded as `last_trim_utc`.
    pub trim_done_utc: Option<String>,
    pub probe_before: Option<super::probe_record::ProbeSnapshot>,
    pub probe_after: Option<super::probe_record::ProbeSnapshot>,
    pub probe_diff: Option<super::probe_record::ProbeDiff>,
    /// What the NVMe Format before the fills did (raw mode with the purge on).
    pub raw_purge: Option<crate::purge::PurgeRecord>,
    /// The settle after the secure erase, as the run did it (None when none was asked for).
    pub settle: Option<Settle>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DriveProfileResult {
    pub schema: u32,
    pub label: String,
    pub config: ProfileConfig,
    pub plan: Option<Plan>,
    pub fills: Vec<FillSummary>,
    pub comparison: Option<Comparison>,
    pub working_window: Option<WorkingWindow>,
    pub behavior_limits: Vec<Limit>,
    pub transition: Transition,
    pub flags: Vec<String>,
    pub end_reason: String,
    pub cleanup: Option<Cleanup>,
    pub byte_check: Option<ByteCheck>,
    pub samples: Vec<Sample>,
    #[serde(default)]
    pub identity: Option<DriveIdent>,
    #[serde(default)]
    pub health_before: Option<HealthSnap>,
    #[serde(default)]
    pub health_after: Option<HealthSnap>,
    #[serde(default)]
    pub wear: Option<WearInfo>,
    #[serde(default)]
    pub trim: Option<TrimOutcome>,
    #[serde(default)]
    pub drive_state: Option<crate::drive_state::DriveState>,
    #[serde(default)]
    pub planned_bytes: u64,
    #[serde(default)]
    pub partial_fill: bool,
    #[serde(default)]
    pub buffers_leaked: bool,
    /// The collector acknowledgement recorded by the quiet gate (the same field a normal run records).
    #[serde(default)]
    pub collector_ack: Option<String>,
    /// What the numbers do and do not say (printed in the report).
    #[serde(default)]
    pub interpretation: Vec<String>,
    /// Cache recovery bursts after the fills (empty when the run had no recovery phase).
    #[serde(default)]
    pub recovery: Vec<RecoveryBurst>,
    /// MB/s per watt split before and after the first drop (when power readings are available).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub power_split: Option<PowerEfficiencySplit>,
    /// Heat vs cache drop analysis at each tier drop (slope before/at/after drop + throttle counters).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub drop_thermals: Vec<DropThermalEvent>,
    /// Concurrent QD1 4 KiB read latency summary pre-drop vs post-drop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qd1_fill: Option<Qd1FillSummary>,
    /// Full before-test drive collection dump (Identify, SMART 02h, Power/APST/HMB).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe_before: Option<super::probe_record::ProbeSnapshot>,
    /// Full after-test drive collection dump.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe_after: Option<super::probe_record::ProbeSnapshot>,
    /// Before-vs-after drive collection diff & anomaly check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe_diff: Option<super::probe_record::ProbeDiff>,
    /// What the NVMe Format before the fills did (raw mode with the purge on); None when no purge ran.
    #[serde(default)]
    pub raw_purge: Option<crate::purge::PurgeRecord>,
    /// The settle after the secure erase: seconds asked for, seconds rested, or why it was skipped. None when none was asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settle: Option<Settle>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PowerEfficiencySplit {
    pub pre_drop_mbps: f64,
    pub pre_drop_watts: Option<f64>,
    pub pre_drop_mbps_per_watt: Option<f64>,
    pub post_drop_mbps: Option<f64>,
    pub post_drop_watts: Option<f64>,
    pub post_drop_mbps_per_watt: Option<f64>,
    pub power_source: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DropThermalEvent {
    pub fill: u8,
    pub tier_index: usize,
    pub kind: TierKind,
    pub at_s: f64,
    pub at_gb: f64,
    pub temp_at_drop_c: Option<f64>,
    pub pre_slope_c_per_min: Option<f64>,
    pub drop_window_slope_c_per_min: Option<f64>,
    pub post_slope_c_per_min: Option<f64>,
    pub wctt_delta: Option<u32>,
    pub cctt_delta: Option<u32>,
    /// Change in the TMT1 transition count across the drop window (a count, not seconds).
    pub tmt1_delta: Option<u32>,
    /// Change in the TMT2 transition count across the drop window (a count, not seconds).
    pub tmt2_delta: Option<u32>,
    /// Change in the TMT1 total time (seconds) across the drop window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tmt1_time_delta_s: Option<u32>,
    /// Change in the TMT2 total time (seconds) across the drop window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tmt2_time_delta_s: Option<u32>,
    pub attribution: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Qd1ProbeStats {
    pub samples: usize,
    pub ops: u64,
    pub p50_us: f64,
    pub p99_us: f64,
    pub max_us: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Qd1FillSummary {
    pub pre_drop: Option<Qd1ProbeStats>,
    pub post_drop: Option<Qd1ProbeStats>,
}

pub fn analyze_power_split(samples: &[Sample], fills: &[FillSummary], power_source: Option<&str>) -> Option<PowerEfficiencySplit> {
    let f1: Vec<&Sample> = samples.iter().filter(|s| s.fill == 1 && !s.idle).collect();
    if f1.is_empty() {
        return None;
    }
    let drop_s = fills.first().and_then(|f| f.tiers.get(1)).map(|t| t.start_s);
    let (pre, post): (Vec<&Sample>, Vec<&Sample>) = match drop_s {
        Some(ds) => f1.into_iter().partition(|s| s.t_s < ds),
        None => (f1, Vec::new()),
    };
    let mean_mbps = |v: &[&Sample]| -> Option<f64> {
        (!v.is_empty()).then(|| v.iter().map(|s| s.mbps).sum::<f64>() / v.len() as f64)
    };
    let mean_watts = |v: &[&Sample]| -> Option<f64> {
        let w: Vec<f64> = v.iter().filter_map(|s| s.watts).filter(|x| *x > 0.0).collect();
        (!w.is_empty()).then(|| w.iter().sum::<f64>() / w.len() as f64)
    };
    let pre_mbps = mean_mbps(&pre)?;
    let pre_w = mean_watts(&pre);
    let post_mbps = mean_mbps(&post);
    let post_w = mean_watts(&post);
    if pre_w.is_none() && post_w.is_none() {
        return None;
    }
    Some(PowerEfficiencySplit {
        pre_drop_mbps: pre_mbps,
        pre_drop_watts: pre_w,
        pre_drop_mbps_per_watt: pre_w.filter(|w| *w > 0.0).map(|w| pre_mbps / w),
        post_drop_mbps: post_mbps,
        post_drop_watts: post_w,
        post_drop_mbps_per_watt: post_mbps.zip(post_w).filter(|(_, w)| *w > 0.0).map(|(m, w)| m / w),
        power_source: power_source.map(String::from),
    })
}

pub fn analyze_drop_thermals(samples: &[Sample], fills: &[FillSummary], thermal_limit_c: Option<f64>) -> Vec<DropThermalEvent> {
    let mut out = Vec::new();
    for f in fills {
        let fs: Vec<&Sample> = samples.iter().filter(|s| s.fill == f.fill && !s.idle).collect();
        for (idx, t) in f.tiers.iter().enumerate().skip(1) {
            if !matches!(t.kind, TierKind::Cliff | TierKind::Step) {
                continue;
            }
            let prev = &f.tiers[idx - 1];
            let win: Vec<(f64, f64)> = fs
                .iter()
                .filter(|s| (s.t_s - t.start_s).abs() <= 30.0)
                .filter_map(|s| s.temp_c.map(|c| (s.t_s, c)))
                .collect();
            let temp_at = fs.iter().min_by(|a, b| (a.t_s - t.start_s).abs().total_cmp(&(b.t_s - t.start_s).abs())).and_then(|s| s.temp_c);
            let drop_slope = temp_slope_c_per_min(&win);
            let w_lo = fs.iter().filter(|s| s.t_s >= (t.start_s - 30.0).max(prev.start_s)).copied().next();
            let w_hi = fs.iter().rfind(|s| s.t_s <= (t.start_s + 30.0).min(t.end_s)).copied();
            let delta = |sel: fn(&Sample) -> Option<u32>| -> Option<u32> {
                w_lo.and_then(sel).zip(w_hi.and_then(sel)).map(|(a, b)| b.saturating_sub(a))
            };
            let wctt_d = delta(|s| s.wctt_min);
            let cctt_d = delta(|s| s.cctt_min);
            let tmt1_d = delta(|s| s.tmt1_count);
            let tmt2_d = delta(|s| s.tmt2_count);
            let tmt1_time_d = delta(|s| s.tmt1_s);
            let tmt2_time_d = delta(|s| s.tmt2_s);
            let time_in_tmt = tmt1_time_d.unwrap_or(0) + tmt2_time_d.unwrap_or(0);
            let any_counter = wctt_d.is_some() || cctt_d.is_some() || tmt1_d.is_some() || tmt2_d.is_some() || tmt1_time_d.is_some() || tmt2_time_d.is_some();
            let counts_rose = wctt_d.unwrap_or(0) > 0 || cctt_d.unwrap_or(0) > 0 || tmt1_d.unwrap_or(0) > 0 || tmt2_d.unwrap_or(0) > 0;
            let at_limit = temp_at.zip(thermal_limit_c).is_some_and(|(t, l)| t >= l);
            let attribution = if counts_rose {
                "thermal throttle active at drop (NVMe log 02h thermal counters rose)".into()
            } else if time_in_tmt > 0 {
                format!("the drive reported {time_in_tmt} s of thermal management time while its transition counts stayed 0")
            } else if at_limit {
                format!("heat: the drive was at or over its {:.0} C limit at the drop (its throttle counters did not move)", thermal_limit_c.unwrap_or(0.0))
            } else if any_counter {
                "no NVMe thermal-throttle counter rise at drop".into()
            } else {
                "thermal throttle counters unavailable".into()
            };
            out.push(DropThermalEvent {
                fill: f.fill,
                tier_index: idx + 1,
                kind: t.kind,
                at_s: t.start_s,
                at_gb: t.start_gb,
                temp_at_drop_c: temp_at,
                pre_slope_c_per_min: prev.temp_slope_c_per_min,
                drop_window_slope_c_per_min: drop_slope,
                post_slope_c_per_min: t.temp_slope_c_per_min,
                wctt_delta: wctt_d,
                cctt_delta: cctt_d,
                tmt1_delta: tmt1_d,
                tmt2_delta: tmt2_d,
                tmt1_time_delta_s: tmt1_time_d,
                tmt2_time_delta_s: tmt2_time_d,
                attribution,
            });
        }
    }
    out
}

pub fn analyze_qd1_fill(samples: &[Sample], fills: &[FillSummary]) -> Option<Qd1FillSummary> {
    let f1: Vec<&Sample> = samples.iter().filter(|s| s.fill == 1 && !s.idle && s.qd1_read_p50_us.is_some()).collect();
    if f1.is_empty() {
        return None;
    }
    let drop_s = fills.first().and_then(|f| f.tiers.get(1)).map(|t| t.start_s);
    let (pre, post): (Vec<&Sample>, Vec<&Sample>) = match drop_s {
        Some(ds) => f1.into_iter().partition(|s| s.t_s < ds),
        None => (f1, Vec::new()),
    };
    let stats = |v: &[&Sample]| -> Option<Qd1ProbeStats> {
        if v.is_empty() {
            return None;
        }
        let mut p50s: Vec<f64> = v.iter().filter_map(|s| s.qd1_read_p50_us).collect();
        let mut p99s: Vec<f64> = v.iter().filter_map(|s| s.qd1_read_p99_us).collect();
        let max_us = v.iter().filter_map(|s| s.qd1_read_max_us).fold(0.0f64, f64::max);
        let ops = v.iter().filter_map(|s| s.qd1_read_ops).sum();
        Some(Qd1ProbeStats {
            samples: v.len(),
            ops,
            p50_us: median(&mut p50s),
            p99_us: median(&mut p99s),
            max_us,
        })
    };
    Some(Qd1FillSummary {
        pre_drop: stats(&pre),
        post_drop: stats(&post),
    })
}

/// The volume's logical fill (percent used) before the run: `(capacity - total free) / capacity`, both from the same
/// volume reading (total bytes and total free bytes, not the caller's share). None when either is unknown or the free
/// space cannot be right for that capacity.
pub fn logical_fill_pct(capacity_bytes: u64, free_before_bytes: Option<u64>) -> Option<f64> {
    let free = free_before_bytes?;
    if capacity_bytes == 0 || free > capacity_bytes {
        return None;
    }
    Some(100.0 * (capacity_bytes - free) as f64 / capacity_bytes as f64)
}

/// The trim fields of the drive state, from the run's own trim outcome (the single source for them). A trim that ran
/// records its time (`done_utc`, read right after it returned) and its scope, with the sync status; a trim that did not
/// complete or never ran says so with its own reason, never "no trim step".
pub fn record_trim(s: &mut crate::drive_state::DriveState, trim: Option<&TrimOutcome>, done_utc: Option<&str>) {
    use crate::manifest::{unknown, Field};
    match trim {
        Some(t) if t.attempted && t.ok => {
            let sync = if t.sync_unfinished { "the sync before it did not finish, so the freed space may not be committed" } else { "the sync before it finished" };
            s.trim_scope = Field::Known(format!("free space of the volume, by {} ({sync})", t.method));
            s.last_trim_utc = match done_utc {
                Some(d) => Field::Known(d.to_string()),
                None => unknown("the trim ran; its time was not read"),
            };
        }
        Some(t) if t.attempted => {
            s.trim_scope = unknown(&format!("the trim did not complete, so no freed space is recorded as trimmed: {}", t.detail));
            s.last_trim_utc = unknown(&format!("no completed trim: {}", t.detail));
        }
        Some(t) => {
            s.trim_scope = unknown(&format!("no trim ran: {}", t.detail));
            s.last_trim_utc = unknown(&format!("no trim ran: {}", t.detail));
        }
        None => {
            s.trim_scope = unknown("no trim outcome recorded for this run");
            s.last_trim_utc = unknown("no trim outcome recorded for this run");
        }
    }
}

/// Everything derived from the per-second log.
pub fn analyze(
    cfg: &ProfileConfig,
    plan: Option<Plan>,
    samples: Vec<Sample>,
    stop: Option<StopReason>,
    drive_delta_bytes: Option<u64>,
    cleanup: Option<Cleanup>,
    start_state_known: bool,
) -> DriveProfileResult {
    analyze_with(cfg, plan, samples, stop, drive_delta_bytes, cleanup, start_state_known, RunExtras::default())
}

#[allow(clippy::too_many_arguments)]
pub fn analyze_with(
    cfg: &ProfileConfig,
    plan: Option<Plan>,
    samples: Vec<Sample>,
    stop: Option<StopReason>,
    drive_delta_bytes: Option<u64>,
    cleanup: Option<Cleanup>,
    start_state_known: bool,
    x: RunExtras,
) -> DriveProfileResult {
    let tc = TierCfg::default();
    let fill_pct = cleanup.as_ref().and_then(|c| logical_fill_pct(c.capacity_before_bytes?, c.free_before_bytes));
    let burst1 = samples.iter().filter(|s| s.fill == 1).take(10).map(|s| s.mbps).collect::<Vec<_>>();
    let burst_ref = if burst1.is_empty() { f64::NAN } else { median_of(&burst1) };
    let fills: Vec<FillSummary> = (1..=cfg.fills).filter_map(|k| summarize_fill(&samples, k, burst_ref, &tc)).collect();
    let comparison = match (fills.first(), fills.get(1)) {
        (Some(a), Some(b)) => Some(compare(a, b)),
        _ => None,
    };
    let issued = samples.last().map(|s| s.bytes_cum).unwrap_or(0);
    let bc = byte_check(drive_delta_bytes, issued);
    let mut flags = Vec::new();
    if fills.len() < 2 {
        flags.push(FLAG_SINGLE_PASS.to_string());
    }
    if !samples.iter().any(|s| s.temp_c.is_some()) {
        flags.push(FLAG_THERMAL_UNAVAILABLE.to_string());
    }
    if stop.is_some() {
        flags.push(FLAG_STOPPED_EARLY.to_string());
    }
    if bc.judged && bc.ratio.is_some_and(|r| (r - 1.0).abs() > 0.02) {
        flags.push(FLAG_BYTES_MISMATCH.to_string());
    }
    if qd_applied(&samples, cfg.qd) == Some(false) {
        flags.push(FLAG_QD_NOT_APPLIED.to_string());
    }
    // A drive profile never measures its start state: a declared one is the user's word .
    flags.push(FLAG_STATE_UNKNOWN.to_string());
    if start_state_known {
        flags.push(FLAG_STATE_DECLARED.to_string());
    }
    let partial = plan.as_ref().is_some_and(|p| p.partial_fill);
    if partial {
        flags.push(FLAG_PARTIAL_FILL.to_string());
    }
    if x.drain_timed_out {
        flags.push(FLAG_DRAIN_TIMEOUT.to_string());
    }
    if x.trim.as_ref().is_some_and(|t| t.attempted && !t.ok) {
        flags.push(FLAG_TRIM_FAILED.to_string());
    }
    if x.trim.as_ref().is_some_and(|t| t.attempted && t.ok && t.sync_unfinished) {
        flags.push(FLAG_TRIM_UNSYNCED.to_string());
    }
    if x.collector_interference.is_some() {
        flags.push(FLAG_COLLECTOR_INTERFERENCE.to_string());
    }
    let first_step_gb = fills.first().and_then(cliff_gb);
    let (method, verified) = match &x.trim {
        // An unconfirmed sync is not a committed trim: the state stays delete-only and the flag names the gap.
        Some(t) if t.attempted && t.ok && !t.sync_unfinished => (t.method.as_str(), "none"),
        _ => ("delete_only", "none"),
    };
    let mut drive_state = crate::drive_state::DriveState::after_drive_profile(
        x.start_state.as_deref(),
        fills.len() as u64,
        first_step_gb,
        &x.run_id,
        drive_delta_bytes,
        fill_pct,
        &x.now_utc,
        method,
        verified,
    );
    record_trim(&mut drive_state, x.trim.as_ref(), x.trim_done_utc.as_deref());
    let drive_state = Some(drive_state);
    let mut interpretation = vec![
        "n = 1: this is one profile run. A repeat could differ; run-to-run spread is not measured here.".to_string(),
        "Thermal not separated: temperature is logged beside throughput, but a drop in throughput is not attributed to a cache, to garbage collection or to heat from these numbers alone.".to_string(),
    ];
    if first_step_gb.is_none() {
        interpretation.push("No fast first stage is named: the first fill has no cliff tier (a drop under 60% of the first level).".to_string());
    }
    if partial {
        interpretation.push("Partial fill: each pass is shorter than the drive's capacity (other data on the volume or the reserve), so the later tiers of a full drive may not be reached.".to_string());
    }
    if let Some(why) = &x.collector_interference {
        interpretation.push(format!("Collector interference: {why}. The file-activity collector may have traced during the run."));
    }
    let recovery = analyze_recovery(&samples, cfg, &fills, stop.is_some());
    if recovery.iter().any(|b| b.outcome == "not_recovered") {
        flags.push(FLAG_CACHE_NOT_RECOVERED.to_string());
    }
    if !cfg.recovery_gaps_s.is_empty() {
        interpretation.push("Cache recovery: after each idle gap a recovery round writes. If it starts above the drop line (halfway between the first fill's cache and post-cache speeds), or on a middle tier well above the fill's low sustained speed, it writes through the drop of that tier and on until its 15 s median is back at the low sustained speed for 5 s, or until its one-pass cap. A round that starts at the low sustained speed is a 10 s probe. Thermal dips never end a round. Seconds at or over the drive's heat limit (WCTEMP, else 70 C; held 10 s after) never count as a drop; a round under its line while heat-limited for 30 s ends as thermal-limited, because writing on would only measure heat.".to_string());
    }
    let power_split = analyze_power_split(&samples, &fills, cfg.power_log.as_deref());
    let drop_thermals = analyze_drop_thermals(&samples, &fills, cfg.thermal_limit_c);
    let qd1_fill = analyze_qd1_fill(&samples, &fills);
    let plan_planned = plan.as_ref().map_or(0, |p| p.planned_bytes);
    let label = if flags.iter().any(|f| f == FLAG_SINGLE_PASS) { "exploratory (single pass)" } else { "profile" };
    DriveProfileResult {
        schema: 2,
        label: label.into(),
        config: cfg.clone(),
        plan,
        comparison,
        working_window: working_window(&samples, &fills),
        behavior_limits: behavior_limits(&fills, stop.as_ref()),
        transition: transition(&samples, &fills, &tc),
        end_reason: stop.map(|s| s.text()).unwrap_or_else(|| "all fills completed".into()),
        flags,
        cleanup,
        byte_check: Some(bc),
        fills,
        samples,
        identity: x.identity,
        health_before: x.health_before,
        health_after: x.health_after,
        wear: x.wear,
        trim: x.trim,
        drive_state,
        planned_bytes: plan_planned,
        partial_fill: partial,
        buffers_leaked: x.leaked,
        collector_ack: x.collector_ack,
        interpretation,
        recovery,
        power_split,
        drop_thermals,
        qd1_fill,
        probe_before: x.probe_before,
        probe_after: x.probe_after,
        probe_diff: x.probe_diff,
        raw_purge: x.raw_purge,
        settle: x.settle,
    }
}

// ---------- rendering ----------

pub fn to_json(r: &DriveProfileResult) -> String {
    let mut v = serde_json::to_value(r).unwrap();
    scrub_nan(&mut v);
    serde_json::to_string_pretty(&v).unwrap()
}

fn scrub_nan(_v: &mut serde_json::Value) {
    // serde_json already writes NaN as null.
}

pub fn per_second_csv(samples: &[Sample]) -> String {
    let mut o = String::from("t_s,fill,mbps,bytes_cum,temp_c,iops,avg_lat_us,crit_warn,media_errors_new,burst,idle,overrun\n");
    let f = |v: Option<f64>| v.map(|x| format!("{x:.3}")).unwrap_or_default();
    for s in samples {
        o += &format!(
            "{:.3},{},{:.3},{},{},{},{},{},{},{},{},{}\n",
            s.t_s, s.fill, s.mbps, s.bytes_cum, f(s.temp_c), f(s.iops), f(s.avg_lat_us), s.crit_warn.map(|w| w.to_string()).unwrap_or_default(), s.media_errors_new.map(|w| w.to_string()).unwrap_or_default(),
            s.burst.map(|b| b.to_string()).unwrap_or_default(), if s.idle { "1" } else { "" }, if s.overrun { "1" } else { "" }
        );
    }
    o
}

pub fn render_markdown(r: &DriveProfileResult) -> String {
    let mut o = String::new();
    o += &format!("# Drive profile ({})\n\nMB = 1e6 bytes, GB = 1e9 bytes. Sequential {} KiB QD{} direct writes into one new file.\n\n", r.label, r.config.bs / 1024, r.config.qd);
    if let Some(i) = &r.identity {
        o += &format!("Drive: {} {} (serial {}, firmware {}), {:.0} GB, {} on {}.\n\n", i.model, i.disk, i.serial, i.firmware, i.size_bytes as f64 / GB, i.target, i.volume);
    }
    if !r.flags.is_empty() {
        o += &format!("Validity flags: {}\n\n", r.flags.join(", "));
    }
    for n in &r.interpretation {
        o += &format!("- {n}\n");
    }
    if !r.interpretation.is_empty() {
        o += "\n";
    }
    if !r.recovery.is_empty() {
        o += "## Cache recovery\n\nThe drop line is halfway between the fill's cache speed and its post-cache speed. A burst that starts above it, or on a middle tier well above the fill's floor speed, writes through the drop of that tier and on until it is back at the floor, then the next idle starts; a burst that starts at the floor is a 10 s probe.\n\n| Round | Idle | Outcome | Start MB/s | vs fill | Post-cache MB/s | Drop line MB/s | Floor MB/s | Came back (GB) | Back at floor (GB) | vs fill cache | Thermal dips | Hot s | Heat-limited at (GB) | Written (GB) | Seconds |\n|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|\n";
        for b in &r.recovery {
            let pc = |v: Option<f64>| v.map(|x| format!("{:.0}%", x * 100.0)).unwrap_or_else(|| "-".into());
            o += &format!(
                "| {} | {} s | {} | {:.0} | {} | {:.0} | {:.0} | {:.0} | {} | {} | {} | {} | {} | {} | {:.1} | {:.0} |\n",
                b.burst, b.idle_s, b.outcome, b.start_mbps, pc(b.start_vs_fill), b.post_cache_mbps, b.drop_line_mbps, b.floor_mbps,
                b.recovered_bytes.map(|x| format!("{:.1}", x as f64 / GB)).unwrap_or_else(|| "-".into()),
                b.back_at_floor_bytes.map(|x| format!("{:.1}", x as f64 / GB)).unwrap_or_else(|| "-".into()),
                pc(b.recovered_vs_fill_cache), b.thermal_dips, b.hot_s,
                b.thermal_at_bytes.map(|x| format!("{:.1}", x as f64 / GB)).unwrap_or_else(|| "-".into()),
                b.bytes as f64 / GB, b.seconds
            );
        }
        o += "\n";
    }
    for f in &r.fills {
        o += &format!(
            "## Fill {}\n\n- {:.0} s, {:.1} GB written; median {:.0} MB/s, p1 {:.0}, p99 {:.0}; {:.0}% of seconds under half the fill-1 burst\n",
            f.fill, f.seconds, f.bytes as f64 / GB, f.median_mbps, f.p1_mbps, f.p99_mbps, f.frac_below_half_burst * 100.0
        );
        if let Some(p) = f.peak_temp_c {
            o += &format!("- peak temperature {p:.0} C\n");
        }
        o += "\n| Tier | Kind | Start (s) | Start (GB) | Median MB/s | Temp start/end (C) | Slope (C/min) | Settle (s) |\n|---|---|---|---|---|---|---|---|\n";
        for (i, t) in f.tiers.iter().enumerate() {
            let tf = |v: Option<f64>| v.map(|x| format!("{x:.1}")).unwrap_or_else(|| "unavailable".into());
            o += &format!(
                "| {} | {:?} | {:.0} | {:.1} | {:.0} | {}/{} | {} | {} |\n",
                i + 1, t.kind, t.start_s, t.start_gb, t.median_mbps, tf(t.temp_start_c), tf(t.temp_end_c), tf(t.temp_slope_c_per_min), tf(t.settle_s)
            );
        }
        o += "\n";
    }
    if let Some(c) = &r.comparison {
        o += &format!("## Fill 2 versus fill 1\n\n- median ratio {:.2}, burst ratio {:.2}; tiers {} vs {}\n- {}\n\n", c.median_ratio, c.burst_ratio, c.tiers_fill1, c.tiers_fill2, c.verdict);
    }
    if let Some(w) = &r.working_window {
        o += &format!("## Working window\n\nFill {}, from {:.0} s ({:.1} GB): median {:.0} MB/s (p1 {:.0}, p99 {:.0}).\n\n", w.fill, w.start_s, w.start_gb, w.median_mbps, w.p1_mbps, w.p99_mbps);
    }
    o += "## Behaviour limits\n\n";
    for l in &r.behavior_limits {
        o += &format!("- {} (fill {}): {}{}\n", l.kind, l.fill, l.reading, if l.at_s.is_nan() { String::new() } else { format!(" at {:.0} s, {:.1} GB", l.at_s, l.at_gb) });
    }
    if let Some(st) = &r.settle {
        let what = match &st.skipped {
            Some(why) => format!("skipped ({} s asked for): {why}", st.requested_s),
            None if st.wait.is_some() => st.wait.as_ref().map(|w| w.text()).unwrap_or_default(),
            None => format!("{} s of the {} s asked for, rested after the secure erase before the first fill", st.ran_s, st.requested_s),
        };
        o += &format!("\n## Settle\n\nSettle after the secure erase: {what}.\n");
    }
    o += &format!("\n## Transition\n\nFill 2 settles {}.\n\n", r.transition.fill_switch_settle_s.map(|s| format!("{s:.0} s after the switch")).unwrap_or_else(|| "n/a".into()));
    o += &format!("End: {}.\n", r.end_reason);
    if let Some(b) = &r.byte_check {
        o += &format!("Byte check: {}.\n", b.note);
    }
    if let (Some(a), Some(b)) = (&r.health_before, &r.health_after) {
        o += &format!(
            "Drive health before/after: Percentage Used {} -> {}, Data Units Written {} -> {}, Media Errors {} -> {}, Critical Warning {} -> {}.\n",
            a.percentage_used, b.percentage_used, a.data_units_written, b.data_units_written, a.media_errors, b.media_errors, a.critical_warning, b.critical_warning
        );
    }
    if let Some(w) = &r.wear {
        let capt = if w.cap_source == "none" { "no wear cap".to_string() } else { format!("a {:.1} TB cap", w.cap_bytes as f64 / 1e12) };
        o += &format!("Wear: planned {:.1} GB; {:.2} TB already written; {}. {}.\n", w.planned_bytes as f64 / GB, w.ledger_total_bytes as f64 / 1e12, capt, w.cap_note);
    }
    if let Some(t) = &r.trim {
        o += &format!("After the file was deleted: {} ({}).\n", t.method, if t.attempted { if t.ok { "done" } else { "failed" } } else { "not attempted" });
    }
    if let Some(a) = &r.collector_ack {
        o += &format!("Collector acknowledgement: {a}.\n");
    }
    if let Some(c) = &r.cleanup {
        o += &format!("Cleanup: file deleted {}; free after {}.\n", c.deleted, c.free_after_bytes.map(|v| v.to_string()).unwrap_or_else(|| "unknown".into()));
    }
    o
}

// ---------- tests ----------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_level_is_the_used_share_of_the_capacity_before_the_run() {
        // Review DP fix (manifest schema 3): fill_logical_pct was always unknown for a drive profile.
        assert_eq!(logical_fill_pct(1000, Some(250)), Some(75.0));
        assert_eq!(logical_fill_pct(1000, Some(1000)), Some(0.0), "an empty volume is 0 % full");
        assert_eq!(logical_fill_pct(1000, None), None, "no free-space reading, no fill level");
        assert_eq!(logical_fill_pct(0, Some(10)), None, "no capacity, no fill level");
        assert_eq!(logical_fill_pct(1000, Some(1001)), None, "free space above the capacity is not a reading");
    }

    #[test]
    fn the_trim_fields_name_the_real_reason_for_each_trim_outcome() {
        // Review DP fix: a drive profile always has a trim step; the record never says "no trim step" or "not part of a run".
        let mut s = crate::drive_state::DriveState::all_unknown("x");
        let not_deleted = TrimOutcome { method: "none".into(), attempted: false, ok: false, sync_unfinished: false, detail: "the file was not deleted, so no trim".into() };
        record_trim(&mut s, Some(&not_deleted), None);
        assert!(s.trim_scope.render().contains("no trim ran") && s.trim_scope.render().contains("not deleted"), "{}", s.trim_scope.render());
        assert!(!s.trim_scope.render().contains("no trim step") && !s.last_trim_utc.is_known());
        let ok = TrimOutcome { method: "fstrim".into(), attempted: true, ok: true, sync_unfinished: false, detail: "fixture".into() };
        record_trim(&mut s, Some(&ok), Some("2026-12-01T02:00:00Z"));
        assert_eq!(s.last_trim_utc.render(), "2026-12-01T02:00:00Z");
        assert!(s.trim_scope.render().contains("fstrim") && s.trim_scope.render().contains("sync before it finished"), "{}", s.trim_scope.render());
    }

    /// Deterministic pseudo-noise in -1..1.
    fn noise(i: usize) -> f64 {
        let x = (i as f64 * 12.9898).sin() * 43758.5453;
        (x - x.floor()) * 2.0 - 1.0
    }

    /// Series of (level MB/s, seconds) segments with +-amp relative noise; temperature rises 29 -> 67 C.
    fn series(fill: u8, segs: &[(f64, usize)], amp: f64, bytes0: u64, t0: f64) -> Vec<Sample> {
        let mut out = Vec::new();
        let mut b = bytes0;
        let mut i = 0usize;
        for &(lvl, n) in segs {
            for _ in 0..n {
                let v = lvl * (1.0 + amp * noise(i));
                b += (v * MB) as u64;
                out.push(Sample {
                    t_s: t0 + i as f64,
                    fill,
                    bytes_cum: b,
                    mbps: v,
                    temp_c: Some(29.0 + (i as f64 * 0.25).min(38.0)),
                    ..Default::default()
                });
                i += 1;
            }
        }
        out
    }

    fn g2_shape() -> Vec<Sample> {
        series(1, &[(6900.0, 33), (3850.0, 42), (3190.0, 14), (2820.0, 60)], 0.03, 0, 1.0)
    }

    #[test]
    fn g2_shape_gives_four_tiers() {
        let t = detect_tiers(&g2_shape(), &TierCfg::default());
        assert_eq!(t.len(), 4, "{t:#?}");
        assert_eq!(t[0].kind, TierKind::Initial);
        assert_eq!(t[1].kind, TierKind::Cliff, "6.9 -> 3.85 GB/s is under 60%");
        assert_eq!(t[2].kind, TierKind::Step);
        assert_eq!(t[3].kind, TierKind::Step);
        for (tier, want) in t.iter().zip([6900.0, 3850.0, 3190.0, 2820.0]) {
            assert!((tier.median_mbps / want - 1.0).abs() < 0.04, "{} vs {}", tier.median_mbps, want);
        }
        // boundaries near 33, 75, 89 s into the series
        assert!((t[1].start_s - 34.0).abs() <= 3.0, "{}", t[1].start_s);
        assert!((t[2].start_s - 76.0).abs() <= 3.0, "{}", t[2].start_s);
        assert!((t[3].start_s - 90.0).abs() <= 3.0, "{}", t[3].start_s);
        // cache size: about 33 s at 6.9 GB/s
        assert!((t[1].start_gb - 227.0).abs() < 12.0, "{}", t[1].start_gb);
    }

    #[test]
    fn temperature_slope_per_tier() {
        let t = detect_tiers(&g2_shape(), &TierCfg::default());
        let s = t[0].temp_slope_c_per_min.unwrap();
        assert!((s - 15.0).abs() < 1.0, "0.25 C/s is 15 C/min, got {s}");
    }

    #[test]
    fn flat_noisy_series_has_one_tier() {
        let t = detect_tiers(&series(1, &[(3000.0, 300)], 0.06, 0, 0.0), &TierCfg::default());
        assert_eq!(t.len(), 1, "{t:#?}");
    }

    #[test]
    fn slow_drift_is_not_a_tier() {
        // 3.9 -> 3.67 GB/s over 40 s is 6%: inside the 8% band
        let segs: Vec<(f64, usize)> = (0..40).map(|i| (3900.0 - i as f64 * 6.0, 1)).collect();
        assert_eq!(detect_tiers(&series(1, &segs, 0.01, 0, 0.0), &TierCfg::default()).len(), 1);
    }

    #[test]
    fn short_series_and_empty() {
        assert!(detect_tiers(&[], &TierCfg::default()).is_empty());
        let t = detect_tiers(&series(1, &[(1000.0, 6)], 0.0, 0, 0.0), &TierCfg::default());
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].kind, TierKind::Initial);
    }

    #[test]
    fn brief_dip_is_not_a_tier() {
        let t = detect_tiers(&series(1, &[(3000.0, 40), (1000.0, 6), (3000.0, 40)], 0.02, 0, 0.0), &TierCfg::default());
        assert_eq!(t.len(), 1, "a 6 s dip is shorter than the 10 s hold");
    }

    #[test]
    fn rise_is_detected() {
        let t = detect_tiers(&series(2, &[(2000.0, 40), (3500.0, 40)], 0.02, 0, 0.0), &TierCfg::default());
        assert_eq!(t.len(), 2);
        assert_eq!(t[1].kind, TierKind::Rise);
    }

    fn two_fills() -> Vec<Sample> {
        let mut a = g2_shape();
        let end = a.last().unwrap().bytes_cum;
        let t0 = a.last().unwrap().t_s + 1.0;
        // fill 2: no re-arm, starts at 2.8 GB/s with a dip to 2.4
        let b = series(2, &[(2800.0, 50), (2400.0, 40)], 0.03, end, t0);
        a.extend(b);
        a
    }

    #[test]
    fn two_fill_analysis() {
        let cfg = ProfileConfig::default();
        let r = analyze(&cfg, None, two_fills(), None, None, None, true);
        assert_eq!(r.label, "profile");
        assert_eq!(r.fills.len(), 2);
        let f1 = &r.fills[0];
        assert!((f1.burst_mbps - 6900.0).abs() < 300.0);
        assert!((f1.frac_below_half_burst - 0.5).abs() < 0.1, "the 3.19 and 2.82 GB/s tiers are under half of 6.9 GB/s: {}", f1.frac_below_half_burst);
        assert!(f1.p1_mbps <= f1.median_mbps && f1.median_mbps <= f1.p99_mbps);
        let c = r.comparison.as_ref().unwrap();
        assert!(c.burst_ratio < 0.6 && c.verdict.contains("not available again"), "{c:?}");
        assert!(r.working_window.is_some());
        assert!(r.behavior_limits.iter().any(|l| l.kind == "first_step" && l.fill == 1), "a drop is a throughput step, not proof of a cache (review DP Medium 3)");
        assert!(r.transition.fill_switch_settle_s.is_some());
        let md = render_markdown(&r);
        assert!(md.contains("## Fill 2 versus fill 1") && md.contains("first_step") && !md.contains("cache_end"));
        let j: serde_json::Value = serde_json::from_str(&to_json(&r)).unwrap();
        assert_eq!(j["schema"], 2);
        // the saved comparison names a throughput step, never a cache size.
        let s = j.to_string();
        assert!(!s.contains("cache_gb"), "no cache size in the saved profile");
        assert!(j["comparison"]["first_step_gb_fill1"].is_number(), "{}", j["comparison"]);
        assert_eq!(j["fills"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn a_fill_counts_its_own_bytes_even_when_recovery_samples_follow() {
        // Recovery samples from the prior fill do not count toward the next fill.
        let mut all: Vec<Sample> = (1..=3).map(|i| Sample { fill: 1, bytes_cum: i * 1_000_000, t_s: i as f64, mbps: 1000.0, ..smp(1000.0) }).collect();
        all.push(Sample { fill: 0, bytes_cum: 3_000_000, t_s: 10.0, mbps: 0.0, idle: true, ..smp(0.0) });
        all.push(Sample { fill: 0, bytes_cum: 3_500_000, t_s: 11.0, mbps: 500.0, burst: Some(1), ..smp(500.0) });
        let f1 = summarize_fill(&all, 1, 1000.0, &TierCfg::default()).unwrap();
        assert_eq!(f1.bytes, 3_000_000);
    }

    #[test]
    fn fill_two_bytes_are_relative() {
        let all = two_fills();
        let f2 = summarize_fill(&all, 2, 6900.0, &TierCfg::default()).unwrap();
        let sum: f64 = all.iter().filter(|s| s.fill == 2).map(|s| s.mbps * MB).sum();
        assert!((f2.bytes as f64 / sum - 1.0).abs() < 0.001);
    }

    #[test]
    fn single_pass_is_exploratory_and_flags() {
        let cfg = ProfileConfig { fills: 1, ..Default::default() };
        let mut s = g2_shape();
        for x in &mut s {
            x.temp_c = None;
        }
        let r = analyze(&cfg, None, s, Some(StopReason::User), Some(1), None, false);
        assert_eq!(r.label, "exploratory (single pass)");
        for f in [FLAG_SINGLE_PASS, FLAG_THERMAL_UNAVAILABLE, FLAG_STOPPED_EARLY, FLAG_BYTES_MISMATCH, FLAG_STATE_UNKNOWN] {
            assert!(r.flags.iter().any(|x| x == f), "{f} missing in {:?}", r.flags);
        }
        assert!(r.fills[0].tiers[0].temp_slope_c_per_min.is_none(), "no temperature, no slope");
        assert!(r.behavior_limits.iter().any(|l| l.kind == "stop_rule"));
    }

    #[test]
    fn byte_check_within_two_percent() {
        let s = g2_shape();
        let issued = s.last().unwrap().bytes_cum;
        let ok = analyze(&ProfileConfig::default(), None, s.clone(), None, Some(issued + issued / 1000), None, true);
        assert!(!ok.flags.iter().any(|f| f == FLAG_BYTES_MISMATCH));
        let bad = analyze(&ProfileConfig::default(), None, s, None, Some(issued * 2), None, true);
        assert!(bad.flags.iter().any(|f| f == FLAG_BYTES_MISMATCH));
        assert!(byte_check(None, 5).note.starts_with("unavailable"));
    }

    #[test]
    fn recovery_idle_is_not_low_throughput_and_a_burst_count_starts_at_the_burst() {
        let cfg = ProfileConfig { min_mbps: 50.0, low_secs: 30, ..ProfileConfig::default() };
        let fill: Vec<Sample> = (0..120).map(|i| Sample { t_s: i as f64, fill: 1, mbps: if i < 60 { 3000.0 } else { 600.0 }, ..Default::default() }).collect();
        // an hour of idle seconds (0 MB/s) never trips the low-throughput guard, and a slow burst's count starts at the burst
        let mut s = fill.clone();
        for i in 0..3600 {
            s.push(Sample { t_s: 120.0 + i as f64, burst: Some(1), idle: true, ..Default::default() });
        }
        assert_eq!(check_stop(&s, &cfg), None);
        s.push(Sample { t_s: 3721.0, burst: Some(1), mbps: 10.0, ..Default::default() });
        assert_eq!(check_stop(&s, &cfg), None, "the idle gap is not counted as slow writing");
    }

    #[test]
    fn plan_counts_one_pass_per_recovery_burst_at_most() {
        let cfg = ProfileConfig { fills: 1, confirm_heavy_write: true, recovery_gaps_s: DEFAULT_RECOVERY_GAPS_S.to_vec(), ..ProfileConfig::default() };
        let p = plan(&cfg, "F:\\", 500 << 30, Some(512 << 30), false, true, false).unwrap();
        assert_eq!(p.planned_bytes, p.bytes_per_fill * 5, "1 fill + 4 bursts of at most one pass");
        assert!(p.wear_note.contains("until the speed is back at the low sustained speed"));
    }

    fn smp(mbps: f64) -> Sample {
        Sample { mbps, fill: 1, temp_c: Some(40.0), crit_warn: Some(0), ..Default::default() }
    }

    #[test]
    fn stop_rules() {
        // The rule's mechanics at a 50 MB/s, 30 s guard (the default guard is lower; see the default's comment).
        let cfg = ProfileConfig { min_mbps: 50.0, low_secs: 30, ..ProfileConfig::default() };
        assert_eq!(check_stop(&[], &cfg), None);
        assert_eq!(check_stop(&[smp(500.0)], &cfg), None);
        let mut e = smp(500.0);
        e.io_error = Some("bad".into());
        assert_eq!(check_stop(&[e], &cfg), Some(StopReason::IoError("bad".into())));
        let mut h = smp(500.0);
        h.temp_c = Some(75.0);
        assert_eq!(check_stop(&[h], &cfg), Some(StopReason::Temperature(75.0)));
        let mut w = smp(500.0);
        w.crit_warn = Some(2);
        assert_eq!(check_stop(&[w], &cfg), Some(StopReason::CriticalWarning(2)));
        let at = |n: usize, step: f64| -> Vec<Sample> { (0..n).map(|i| Sample { t_s: (i + 1) as f64 * step, ..smp(10.0) }).collect() };
        assert_eq!(check_stop(&at(30, 1.0), &cfg), None, "30 s is not over 30 s");
        let mut slow = at(31, 1.0);
        assert_eq!(check_stop(&slow, &cfg), Some(StopReason::LowThroughput(31)));
        slow.push(Sample { t_s: 32.0, ..smp(900.0) });
        assert_eq!(check_stop(&slow, &cfg), None, "a recovery resets the count");
        // seconds, not samples: 100 samples cut at 0.1 s are 10 s, and 31 samples over 62 s are 62 s
        assert_eq!(check_stop(&at(100, 0.1), &cfg), None, "100 short samples last 10 s");
        assert_eq!(check_stop(&at(31, 2.0), &cfg), Some(StopReason::LowThroughput(62)), "31 slow samples of 2 s are 62 s");
        let mut id = smp(500.0);
        id.identity_changed = Some("serial changed".into());
        assert_eq!(check_stop(&[id], &cfg), Some(StopReason::IdentityChanged("serial changed".into())));
        let mut bm = smp(500.0);
        bm.byte_mismatch = Some("counter 1 vs 9".into());
        assert_eq!(check_stop(&[bm], &cfg), Some(StopReason::ByteMismatch("counter 1 vs 9".into())));
        let mut nt = smp(500.0);
        nt.temp_c = None;
        assert_eq!(check_stop(&[nt], &cfg), None, "no temperature: thermal stop inactive, flagged elsewhere");
    }

    #[test]
    fn littles_law() {
        let mk = |iops: f64, lat: f64| Sample { iops: Some(iops), avg_lat_us: Some(lat), ..Default::default() };
        assert_eq!(qd_applied(&[mk(6300.0, 1208.0)], 8), Some(true));
        assert_eq!(qd_applied(&[mk(6300.0, 400.0)], 8), Some(false));
        assert_eq!(qd_applied(&[Sample::default()], 8), None);
    }

    const FREE: u64 = 1_800_000_000_000;

    fn go(cfg: &ProfileConfig, target: &str, sys: bool) -> Result<Plan, Refusal> {
        plan(cfg, target, FREE, Some(2_000_000_000_000), sys, true, false)
    }

    #[test]
    fn a_fill_overrun_writes_a_share_of_one_pass_past_capacity_and_is_counted_in_the_plan() {
        let cfg = ProfileConfig { confirm_heavy_write: true, fills: 1, fill_overrun_pct: 25.0, ..Default::default() };
        let base = go(&ProfileConfig { fill_overrun_pct: 0.0, ..cfg.clone() }, "G:\\x", false).unwrap();
        let p = go(&cfg, "G:\\x", false).unwrap();
        let extra = overrun_bytes(base.bytes_per_fill, 25.0, cfg.bs);
        assert_eq!(p.planned_bytes, base.planned_bytes + extra, "the overrun is in what the run will write");
        assert!(p.byte_budget > base.byte_budget, "and in the cap");
        assert!(extra.is_multiple_of(cfg.bs) && extra > base.bytes_per_fill / 5 && extra <= base.bytes_per_fill / 4);
        assert_eq!(overrun_bytes(1000 << 20, 0.0, 1 << 20), 0);
        assert_eq!(overrun_bytes(1000 << 20, 100.0, 1 << 20), 1000 << 20);
        assert!(matches!(go(&ProfileConfig { fill_overrun_pct: 101.0, ..cfg.clone() }, "G:\\x", false), Err(Refusal::Gate(_))));
    }

    #[test]
    fn overrun_bytes_rounds_down_to_whole_blocks_and_clamps_the_share() {
        const MIB: u64 = 1 << 20;
        assert_eq!(overrun_bytes(10 * MIB + 1234, 50.0, MIB), 5 * MIB, "5243497 bytes rounds down to 5 MiB");
        assert_eq!(overrun_bytes(10 * MIB + 1234, 100.0, MIB), 10 * MIB, "100% of an unaligned pass is its aligned part");
        assert_eq!(overrun_bytes(10 * MIB, 150.0, MIB), 10 * MIB, "a share over 100 is 100");
        assert_eq!(overrun_bytes(MIB, 50.0, MIB), 0, "half a block is no whole block");
        assert_eq!(overrun_bytes(1000, 50.0, 0), 500, "a zero block size counts as one byte");
        assert_eq!(overrun_bytes(0, 100.0, MIB), 0, "no pass, no overrun");
    }

    #[test]
    fn a_fill_overrun_of_100_percent_is_accepted_and_planned() {
        let cfg = ProfileConfig { confirm_heavy_write: true, fills: 1, fill_overrun_pct: 100.0, ..Default::default() };
        let base = go(&ProfileConfig { fill_overrun_pct: 0.0, ..cfg.clone() }, "G:\\x", false).unwrap();
        let p = go(&cfg, "G:\\x", false).expect("100 is the top of the range");
        assert_eq!(p.overrun_bytes, overrun_bytes(base.bytes_per_fill, 100.0, cfg.bs));
        assert_eq!(p.planned_bytes, base.planned_bytes + p.overrun_bytes);
    }

    #[test]
    fn a_drop_at_the_heat_limit_with_no_counter_rise_is_named_heat() {
        fn attribution(temp: f64, wctt_after_drop: u32, limit: f64) -> String {
            let s: Vec<Sample> = (0..40)
                .map(|i| Sample {
                    t_s: i as f64,
                    fill: 1,
                    bytes_cum: (i as u64 + 1) * 1_000_000_000,
                    mbps: if i < 20 { 6000.0 } else { 1000.0 },
                    temp_c: Some(temp),
                    wctt_min: Some(if i < 20 { 0 } else { wctt_after_drop }),
                    ..Default::default()
                })
                .collect();
            let cfg = ProfileConfig { thermal_limit_c: Some(limit), ..Default::default() };
            let r = analyze_with(&cfg, None, s, None, None, None, false, RunExtras::default());
            r.drop_thermals.first().expect("the cliff is a drop").attribution.clone()
        }
        let heat = attribution(72.0, 0, 70.0);
        assert!(heat.starts_with("heat:") && heat.contains("70 C"), "{heat}");
        assert_eq!(attribution(72.0, 0, 80.0), "no NVMe thermal-throttle counter rise at drop", "under the limit it is not heat");
        assert!(attribution(72.0, 1, 70.0).starts_with("thermal throttle active"), "a counter rise outranks heat");
    }

    #[test]
    fn overrun_seconds_are_left_out_of_the_cache_levels() {
        let mut s: Vec<Sample> = (0..200).map(|i| Sample { t_s: i as f64, fill: 1, mbps: if i < 60 { 3000.0 } else { 600.0 }, bytes_cum: i * 1000, ..Default::default() }).collect();
        s.extend((200..260).map(|i| Sample { t_s: i as f64, fill: 1, mbps: 50.0, bytes_cum: i * 1000, overrun: true, ..Default::default() }));
        let r = analyze_recovery(&s, &ProfileConfig { recovery_gaps_s: vec![30], ..Default::default() }, &[], false);
        assert!(r.is_empty(), "no recovery round was written");
        let fill1: Vec<Sample> = s.iter().filter(|x| x.fill == 1 && !x.overrun).cloned().collect();
        assert!((cache_profile(&fill1).unwrap().floor_mbps - 600.0).abs() < 1.0, "the 50 MB/s tail past capacity is not the floor");
        assert!(per_second_csv(&s).lines().last().unwrap().ends_with(",1"), "the CSV marks overrun seconds");
    }

    #[test]
    fn plan_budget_and_refusals() {
        let cfg = ProfileConfig { confirm_heavy_write: true, ..Default::default() };
        let p = go(&cfg, "G:\\mapio-tests", false).unwrap();
        assert_eq!(p.fills, 2);
        assert_eq!(p.byte_budget, 2 * (2_000_000_000_000 - 2_000_000_000_000 % cfg.bs), "two fills = twice the capacity");
        assert!(budget_reached(p.byte_budget, &p) && !budget_reached(p.byte_budget - 1, &p));
        assert!(p.bytes_per_fill <= FREE - RESERVE_BYTES && p.bytes_per_fill.is_multiple_of(cfg.bs));
        assert!((p.capacity_fraction.unwrap() - 2.0).abs() < 0.001);
        assert!(p.est_secs_slow > p.est_secs_fast && p.wear_note.contains("GB") && p.thermal_stop_active);

        assert_eq!(go(&ProfileConfig::default(), "G:\\x", false), Err(Refusal::NotConfirmed));
        assert_eq!(go(&cfg, "\\\\.\\PhysicalDrive1", false), Err(Refusal::RawDevice));
        assert_eq!(go(&cfg, "/dev/nvme0n1", false), Err(Refusal::RawDevice));
        assert!(!is_raw_path("/dev/shm/mapio-tests"), "a RAM disk folder is a file target");
        // The system drive takes a file run, says so in one sentence, and keeps its reserve free; a raw run is refused there.
        let sys = go(&cfg, "C:\\x", true).unwrap();
        assert!(sys.wear_note.starts_with("This is the drive the PC runs from: ") && sys.wear_note.contains("leaves at least 100.0 GB free. Writes "), "{}", sys.wear_note);
        assert!(!p.wear_note.contains("PC runs from"), "{}", p.wear_note);
        assert!(FREE - sys.bytes_per_fill >= 100_000_000_000, "5% of the 2 TB volume stays free: {}", sys.bytes_per_fill);
        let raw = ProfileConfig { raw: Some(RawTargetCfg { disk_number: 0, serial: "S".into(), confirm_token: None, purge_first: false, erase: Default::default(), device: None }), ..cfg.clone() };
        assert_eq!(go(&raw, "\\\\.\\PhysicalDrive0", true), Err(Refusal::SystemDrive));
        let gib = 1u64 << 30;
        assert_eq!(reserve_for(0, false, Some(1 << 40)), 0, "other drives keep the configured reserve");
        assert_eq!(reserve_for(0, true, Some(100 * gib)), 16 * gib, "a small system drive keeps 16 GiB");
        assert_eq!(reserve_for(0, true, Some(1000 * gib)), 50 * gib);
        assert_eq!(reserve_for(200 * gib, true, Some(1000 * gib)), 200 * gib, "a larger configured reserve wins");
        assert_eq!(reserve_for(0, true, None), 16 * gib);
        assert!(!space_low(8 * gib, 16 * gib) && space_low(8 * gib - 1, 16 * gib));
        let s = Sample { space_low: Some(5_000_000_000), idle: true, ..Default::default() };
        assert_eq!(check_stop(&[s], &ProfileConfig::default()), Some(StopReason::SpaceLow(5_000_000_000)), "in an idle gap too");
        assert!(matches!(plan(&cfg, "C:\\x", 16 * gib, Some(100 * gib), true, true, false), Err(Refusal::NoSpace { reserve, .. }) if reserve == 16 * gib));
        assert_eq!(go(&ProfileConfig { fills: 4, ..cfg.clone() }, "G:\\x", false), Err(Refusal::BadFills(4)));
        assert!(matches!(plan(&cfg, "G:\\x", 100, Some(1 << 40), false, true, false), Err(Refusal::NoSpace { .. })));
        assert_eq!(plan(&cfg, "G:\\x", FREE, None, false, true, false), Err(Refusal::NoCapacity));
        let ent = ProfileConfig { lane: Lane::Enterprise, ..cfg.clone() };
        assert_eq!(go(&ent, "G:\\x", false), Err(Refusal::EnterpriseNeedsPurge));
        assert!(plan(&ent, "G:\\x", FREE, Some(2_000_000_000_000), false, true, true).is_ok());
        let small = ProfileConfig { size_limit_bytes: Some(8 << 20), ..cfg };
        assert_eq!(go(&small, "G:\\x", false).unwrap().byte_budget, 16 << 20);
    }

    /// Real two-fill data (G2b persec.csv). Ignored: needs MAPIO_G2B_CSV. Run with --ignored --nocapture.
    #[test]
    #[ignore = "reads the recorded G2B series named in MAPIO_G2B_CSV, a campaign file on the development PC; prints SKIPPED without it"]
    fn real_g2b_series() {
        let Some(p) = std::env::var_os("MAPIO_G2B_CSV") else {
            eprintln!("SKIPPED: MAPIO_G2B_CSV not set");
            return;
        };
        let txt = std::fs::read_to_string(p).unwrap();
        let mut s = Vec::new();
        for l in txt.trim_start_matches('\u{feff}').lines().skip(1) {
            let c: Vec<&str> = l.split(',').collect();
            let fill = match c.get(1) {
                Some(&"fill1") => 1,
                Some(&"fill2") => 2,
                _ => continue,
            };
            s.push(Sample { t_s: c[0].parse().unwrap(), fill, bytes_cum: c[3].parse().unwrap(), mbps: c[2].parse().unwrap(), temp_c: c[4].parse().ok(), ..Default::default() });
        }
        let r = analyze(&ProfileConfig::default(), None, s, None, None, None, true);
        eprintln!("{}", render_markdown(&r));
        assert_eq!(r.fills.len(), 2);
        assert!(r.fills[0].tiers.len() >= 4);
    }

    #[test]
    fn per_second_csv_shape() {
        let c = per_second_csv(&g2_shape()[..2]);
        assert_eq!(c.lines().count(), 3);
        assert!(c.starts_with("t_s,fill,mbps"));
    }

    #[test]
    fn a_trim_whose_sync_did_not_finish_is_flagged_and_the_state_is_delete_only() {
        // RC-17: fstrim exited 0, but the sync before it was given up on, so the freed space is not confirmed committed.
        let trim = TrimOutcome { method: "fstrim".into(), attempted: true, ok: true, detail: "fixture".into(), sync_unfinished: true };
        let x = RunExtras { trim: Some(trim), run_id: "r1".into(), now_utc: "2026-12-01T00:00:00Z".into(), ..Default::default() };
        let r = analyze_with(&ProfileConfig::default(), None, vec![], None, None, None, false, x);
        assert!(r.flags.iter().any(|f| f == FLAG_TRIM_UNSYNCED), "{:?}", r.flags);
        assert!(!r.flags.iter().any(|f| f == FLAG_TRIM_FAILED), "the trim ran; only the sync is unconfirmed");
        assert_eq!(r.drive_state.as_ref().unwrap().state_method.render(), "delete_only");
    }

    #[test]
    fn a_trim_with_a_confirmed_sync_keeps_the_fstrim_state_and_no_flag() {
        let trim = TrimOutcome { method: "fstrim".into(), attempted: true, ok: true, detail: "fixture".into(), sync_unfinished: false };
        let x = RunExtras { trim: Some(trim), run_id: "r2".into(), now_utc: "2026-12-01T00:00:00Z".into(), ..Default::default() };
        let r = analyze_with(&ProfileConfig::default(), None, vec![], None, None, None, false, x);
        assert!(!r.flags.iter().any(|f| f == FLAG_TRIM_UNSYNCED));
        assert_eq!(r.drive_state.as_ref().unwrap().state_method.render(), "fstrim");
    }

    #[test]
    fn a_finished_trim_is_recorded_with_its_time_and_scope() {
        // Manifest schema 3: last_trim_utc and trim_scope were never set, so a trim left no history in the record.
        let trim = TrimOutcome { method: "retrim_volume".into(), attempted: true, ok: true, detail: "fixture".into(), sync_unfinished: false };
        let x = RunExtras { trim: Some(trim), trim_done_utc: Some("2026-12-01T01:00:00Z".into()), run_id: "r3".into(), now_utc: "2026-12-01T00:00:00Z".into(), ..Default::default() };
        let r = analyze_with(&ProfileConfig::default(), None, vec![], None, None, None, false, x);
        let s = r.drive_state.as_ref().unwrap();
        assert_eq!(s.last_trim_utc.render(), "2026-12-01T01:00:00Z");
        assert!(s.trim_scope.render().contains("retrim_volume"), "{}", s.trim_scope.render());
        let none = analyze_with(&ProfileConfig::default(), None, vec![], None, None, None, false, RunExtras { run_id: "r4".into(), now_utc: "2026-12-01T00:00:00Z".into(), ..Default::default() });
        assert!(!none.drive_state.as_ref().unwrap().last_trim_utc.is_known(), "no trim, no trim time");
    }

    #[test]
    fn power_split_and_drop_thermals_and_qd1_split_at_cliff() {
        let mut s = Vec::new();
        for i in 0..40 {
            let fast = i < 20;
            s.push(Sample {
                t_s: i as f64,
                fill: 1,
                bytes_cum: (i as u64 + 1) * 1_000_000_000,
                mbps: if fast { 6000.0 } else { 1000.0 },
                temp_c: Some(40.0 + i as f64 * 0.5),
                watts: Some(if fast { 6.0 } else { 4.0 }),
                wctt_min: Some(if fast { 0 } else { 1 }),
                qd1_read_p50_us: Some(if fast { 80.0 } else { 400.0 }),
                qd1_read_p99_us: Some(if fast { 150.0 } else { 2000.0 }),
                qd1_read_max_us: Some(if fast { 300.0 } else { 5000.0 }),
                qd1_read_ops: Some(1000),
                ..Default::default()
            });
        }
        let r = analyze_with(&ProfileConfig { power_log: Some("quarch.csv".into()), ..Default::default() }, None, s, None, None, None, false, RunExtras::default());
        let pw = r.power_split.as_ref().expect("power split");
        assert_eq!(pw.pre_drop_mbps_per_watt, Some(1000.0));
        assert_eq!(pw.post_drop_mbps_per_watt, Some(250.0));
        assert!(!r.drop_thermals.is_empty());
        assert_eq!(r.drop_thermals[0].wctt_delta, Some(1));
        let q = r.qd1_fill.as_ref().expect("qd1 fill");
        assert_eq!(q.pre_drop.as_ref().unwrap().p50_us, 80.0);
        assert_eq!(q.post_drop.as_ref().unwrap().p50_us, 400.0);
    }

    #[test]
    fn a_settle_is_skipped_with_a_note_when_no_secure_erase_ran() {
        assert_eq!(settle_for(0, true), None, "no settle asked for");
        assert_eq!(settle_for(0, false), None);
        let skipped = settle_for(120, false).unwrap();
        assert_eq!((skipped.requested_s, skipped.ran_s), (120, 0));
        assert!(skipped.skipped.as_deref().unwrap_or("").contains("no secure erase"), "{skipped:?}");
        let run = settle_for(120, true).unwrap();
        assert_eq!((run.requested_s, run.ran_s, run.skipped.clone()), (120, 0, None), "the run fills in ran_s when it has rested");
    }

    #[test]
    fn a_file_plan_states_no_settle_and_the_overrun_bytes_it_writes() {
        let cfg = ProfileConfig { confirm_heavy_write: true, fills: 1, fill_overrun_pct: 25.0, settle_after_purge_s: 120, ..Default::default() };
        let p = go(&cfg, "G:\\x", false).unwrap();
        assert_eq!(p.overrun_bytes, overrun_bytes(p.bytes_per_fill, 25.0, cfg.bs), "the plan names the overrun it writes");
        assert!(p.overrun_bytes > 0);
        assert_eq!(p.settle_after_purge_s, 0, "a file run never purges, so no settle is planned");
    }

    #[test]
    fn the_settle_field_defaults_to_zero_and_older_config_json_still_parses() {
        let mut v = serde_json::to_value(ProfileConfig::default()).unwrap();
        v.as_object_mut().unwrap().remove("settle_after_purge_s");
        let old: ProfileConfig = serde_json::from_value(v).unwrap();
        assert_eq!(old.settle_after_purge_s, 0);
        let set = ProfileConfig { settle_after_purge_s: 120, ..Default::default() };
        let back: ProfileConfig = serde_json::from_str(&serde_json::to_string(&set).unwrap()).unwrap();
        assert_eq!(back, set);
    }

    #[test]
    fn a_result_records_the_settle_and_leaves_the_key_out_when_none_was_asked_for() {
        let cfg = ProfileConfig::default();
        let mut r = analyze(&cfg, None, two_fills(), None, None, None, true);
        r.settle = settle_for(120, false);
        let md = render_markdown(&r);
        assert!(md.contains("## Settle") && md.contains("skipped (120 s asked for)"), "{md}");
        let v: serde_json::Value = serde_json::from_str(&to_json(&r)).unwrap();
        assert_eq!(v["settle"]["requested_s"], 120);
        assert!(v["settle"]["skipped"].is_string(), "the skip reason is saved");
        r.settle = None;
        let v: serde_json::Value = serde_json::from_str(&to_json(&r)).unwrap();
        assert!(v.get("settle").is_none(), "no settle asked for: no key, so older readers see the same file");
    }

    #[test]
    fn a_settle_record_from_json_without_the_run_fields_still_loads() {
        let s: Settle = serde_json::from_str(r#"{"requested_s":120}"#).unwrap();
        assert_eq!((s.requested_s, s.ran_s, s.skipped), (120, 0, None));
    }

}

/// Linux raw-target tests (no device is touched): the namespace name is the only identity a Linux raw run accepts.
#[cfg(test)]
mod linux_raw_target_tests {
    use super::*;

    #[test]
    fn a_linux_raw_target_is_one_whole_nvme_namespace_in_canonical_spelling() {
        assert_eq!(nvme_namespace_device("/dev/nvme1n1"), Ok((1, 1)));
        assert_eq!(nvme_namespace_device("  /dev/nvme12n2 "), Ok((12, 2)), "surrounding spaces are not part of the name");
        let part = nvme_namespace_device("/dev/nvme1n1p1").unwrap_err();
        assert!(part.contains("partition") && part.contains("whole namespace"), "{part}");
        let ctrl = nvme_namespace_device("/dev/nvme1").unwrap_err();
        assert!(ctrl.contains("controller"), "{ctrl}");
        assert!(nvme_namespace_device("/dev/sda").unwrap_err().contains("NVMe namespace"));
        assert!(nvme_namespace_device("nvme1n1").is_err(), "the /dev path is required");
        assert!(nvme_namespace_device("/dev/nvme01n1").is_err(), "a leading zero is not the canonical name");
        assert!(nvme_namespace_device("/dev/nvme1n0").is_err(), "namespace id 0 does not exist");
        assert!(nvme_namespace_device("/dev/nvme1n").is_err());
        assert!(nvme_namespace_device("/dev/nvme1n1/").is_err());
        assert!(nvme_namespace_device("/dev/nvme1n1 x").is_err());
    }

}

/// Property-based checks (proptest) for the burst reader, the heat mask, the trailing median and the recovery analysis.
#[cfg(test)]
mod fuzz_props {
    use super::*;
    use proptest::prelude::*;

    fn end_at(e: &BurstEnd) -> usize {
        match *e {
            BurstEnd::Dropped { at } | BurstEnd::PartialDropped { at } | BurstEnd::Probe { at } | BurstEnd::Thermal { at } => at,
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        #[test]
        fn trailing_median_keeps_the_length(
            v in proptest::collection::vec(0.0f64..20000.0, 0..2000),
            w in 1usize..=60,
        ) {
            prop_assert_eq!(trailing_median(&v, w).len(), v.len());
        }

        #[test]
        fn hot_mask_keeps_the_length_of_its_input(
            temps in proptest::collection::vec(proptest::option::of(-40.0f64..150.0), 0..600),
            limit in proptest::option::of(40.0f64..110.0),
        ) {
            let m = hot_mask(&temps, limit);
            prop_assert_eq!(m.len(), temps.len());
        }

        #[test]
        fn read_burst_indices_stay_inside_the_written_seconds(
            mbps in proptest::collection::vec(0.0f64..20000.0, 0..2000),
            drop_line in 0.0f64..20000.0,
            floor in 0.0f64..20000.0,
            hot in proptest::collection::vec(any::<bool>(), 0..2500),
        ) {
            let n = mbps.len();
            let r = read_burst(&mbps, drop_line, floor, &hot);
            prop_assert!(r.hot_s as usize <= n);
            if let Some(i) = r.tier_drop_at {
                prop_assert!(i < n);
            }
            if let Some(i) = r.floor_at {
                prop_assert!(i < n);
            }
            if let Some(e) = &r.end {
                prop_assert!(end_at(e) < n);
            }
        }

        #[test]
        fn read_burst_never_panics_on_any_float_including_nan_and_infinity(
            mbps in proptest::collection::vec(proptest::num::f64::ANY, 0..300),
            drop_line in proptest::num::f64::ANY,
            floor in proptest::num::f64::ANY,
            hot in proptest::collection::vec(any::<bool>(), 0..400),
        ) {
            let r = read_burst(&mbps, drop_line, floor, &hot);
            prop_assert!(r.hot_s as usize <= mbps.len());
        }

        #[test]
        fn analyze_recovery_never_panics_on_random_samples(
            rows in proptest::collection::vec(
                (0.0f64..5000.0, 1u8..=3, 0u64..(1u64 << 40), 0.0f64..20000.0, proptest::option::of(1u8..=4), any::<bool>(), any::<bool>()),
                0..400,
            ),
            stopped in any::<bool>(),
        ) {
            let samples: Vec<Sample> = rows
                .iter()
                .enumerate()
                .map(|(i, &(t, fill, bytes, mbps, burst, idle, overrun))| Sample {
                    t_s: t + i as f64,
                    fill,
                    bytes_cum: bytes,
                    mbps,
                    burst,
                    idle,
                    overrun,
                    ..Default::default()
                })
                .collect();
            let cfg = ProfileConfig { recovery_gaps_s: DEFAULT_RECOVERY_GAPS_S.to_vec(), ..ProfileConfig::default() };
            let _ = analyze_recovery(&samples, &cfg, &[], stopped);
        }
    }
}

/// Property-based checks (proptest) for the saved-report reader: JSON-ish text never panics the typed decode.
#[cfg(test)]
mod fuzz_json {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        #[test]
        fn saved_profile_report_decode_never_panics_on_json_ish_text(
            text in r#"[\[\]{}:,"0-9a-zA-Z.\- +eE]{0,300}"#,
        ) {
            let _ = serde_json::from_str::<DriveProfileResult>(&text);
        }
    }

    fn tmt_sample(t_s: f64, tmt1_s: u32) -> Sample {
        Sample { t_s, fill: 1, mbps: 500.0, tmt1_count: Some(0), tmt2_count: Some(0), tmt1_s: Some(tmt1_s), tmt2_s: Some(0), ..Default::default() }
    }

    #[test]
    fn drop_thermal_with_only_tmt_time_rising_is_throttled_and_says_so() {
        let tier = |kind, start_s, end_s| Tier {
            kind,
            start_s,
            end_s,
            start_gb: 0.0,
            mean_mbps: 500.0,
            median_mbps: 500.0,
            temp_start_c: None,
            temp_end_c: None,
            temp_slope_c_per_min: None,
            settle_s: None,
        };
        let fill = FillSummary {
            fill: 1,
            seconds: 200.0,
            bytes: 0,
            median_mbps: 500.0,
            mean_mbps: 500.0,
            p1_mbps: 500.0,
            p99_mbps: 500.0,
            frac_below_half_burst: 0.0,
            burst_mbps: 500.0,
            tiers: vec![tier(TierKind::Initial, 0.0, 100.0), tier(TierKind::Cliff, 100.0, 200.0)],
            first_drop_gb: None,
            peak_temp_c: None,
        };
        // Both transition counts stay 0; the TMT1 total time rises from 256 s to 472 s across the drop.
        let samples = vec![tmt_sample(80.0, 256), tmt_sample(120.0, 472)];
        let events = analyze_drop_thermals(&samples, &[fill], None);
        assert_eq!(events.len(), 1);
        let e = &events[0];
        assert_eq!(e.tmt1_delta, Some(0), "the transition count did not move");
        assert_eq!(e.tmt1_time_delta_s, Some(216));
        assert_eq!(e.tmt2_time_delta_s, Some(0));
        assert_eq!(e.attribution, "the drive reported 216 s of thermal management time while its transition counts stayed 0");
    }
}
