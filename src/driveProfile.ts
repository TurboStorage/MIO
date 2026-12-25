/**
 * Drive profile (two full fills): types that mirror `src-tauri/src/bench/profile.rs` and pure display helpers.
 * No React, so `scripts/checks/frontend.test.mjs` can test it with plain node.
 * Units: MB = 1e6 bytes, GB = 1e9 bytes.
 */
import { ON_LINUX } from "./hostOs";

export interface DpSample {
  t_s: number;
  fill: number;
  bytes_cum: number;
  mbps: number;
  /** Requests completed in this second, per second; null = not measured. */
  iops?: number | null;
  avg_lat_us?: number | null;
  temp_c?: number | null;
  /** NVMe Critical Warning byte read at this second; null = no health reading. */
  crit_warn?: number | null;
  /** The write error at this second, if any. */
  io_error?: string | null;
  /** Media and Data Integrity Errors counted since the run started; null = not read. */
  media_errors_new?: number | null;
  /** Health-log polls that failed in a row at this second (0 is a real zero; absent in older records). */
  health_misses?: number;
  /** A health poll found another drive behind this disk: the message. */
  identity_changed?: string | null;
  /** The in-run byte check found the drive counter outside 2% of the bytes written: what it found. */
  byte_mismatch?: string | null;
  /** Cache recovery: the 1-based burst this second belongs to (fill is 0 then); absent in the fills. */
  burst?: number;
  /** A second of the idle gap before a burst: nothing written. */
  idle?: boolean;
  /** Optional power draw in watts at this second. */
  watts?: number | null;
  wctt_min?: number | null;
  cctt_min?: number | null;
  tmt1_count?: number | null;
  tmt2_count?: number | null;
  qd1_read_p50_us?: number | null;
  qd1_read_p99_us?: number | null;
  qd1_read_max_us?: number | null;
  qd1_read_ops?: number | null;
}

export interface DpPowerSplit {
  pre_drop_mbps: number;
  pre_drop_watts?: number | null;
  pre_drop_mbps_per_watt?: number | null;
  post_drop_mbps?: number | null;
  post_drop_watts?: number | null;
  post_drop_mbps_per_watt?: number | null;
  power_source?: string | null;
}

export interface DpDropThermal {
  fill: number;
  tier_index: number;
  kind: string;
  at_s: number;
  at_gb: number;
  temp_at_drop_c?: number | null;
  pre_slope_c_per_min?: number | null;
  drop_window_slope_c_per_min?: number | null;
  post_slope_c_per_min?: number | null;
  wctt_delta?: number | null;
  cctt_delta?: number | null;
  tmt1_delta?: number | null;
  tmt2_delta?: number | null;
  tmt1_time_delta_s?: number | null;
  tmt2_time_delta_s?: number | null;
  attribution: string;
}

export interface DpQd1Stats {
  samples: number;
  ops: number;
  p50_us: number;
  p99_us: number;
  max_us: number;
}

export interface DpQd1Fill {
  pre_drop?: DpQd1Stats | null;
  post_drop?: DpQd1Stats | null;
}

export interface DpProbeDiff {
  smart_available: boolean;
  media_errors_delta?: number | null;
  error_log_entries_delta?: number | null;
  unsafe_shutdowns_delta?: number | null;
  data_units_written_delta?: number | null;
  wctt_delta_min?: number | null;
  cctt_delta_min?: number | null;
  /** Transition-count deltas (counts, not seconds). */
  tmt1_delta?: number | null;
  tmt2_delta?: number | null;
  /** TMT total-time deltas (seconds). */
  tmt1_time_delta_s?: number | null;
  tmt2_time_delta_s?: number | null;
  ok: boolean;
  warnings: string[];
}

export interface DpRecoveryBurst {
  burst: number;
  idle_s: number;
  /** "recovered_then_dropped" | "partly_recovered_then_dropped" | "not_recovered" | "thermal_limited" | "no_drop_in_pass" | "stopped" */
  outcome: string;
  start_mbps: number;
  start_vs_fill?: number | null;
  /** The fill's post-cache speed (MB/s). */
  post_cache_mbps: number;
  /** Halfway between the fill's cache and post-cache speeds (MB/s): the line a burst drops under. */
  drop_line_mbps: number;
  /** The fill's lowest sustained tier (MB/s); absent in older reports. */
  floor_mbps?: number;
  /** The line this burst was judged against: the drop line, or for a middle tier halfway between its start and the floor; 0 for a probe. */
  burst_line_mbps?: number;
  /** Bytes written when the burst was back at the fill's floor speed, where it stopped; null for a probe or a capped burst. */
  back_at_floor_bytes?: number | null;
  /** Bytes written before the drop (the cache that came back). */
  recovered_bytes?: number | null;
  /** recovered_bytes as a share of the fill's cache bytes. */
  recovered_vs_fill_cache?: number | null;
  /** Dips under the drop line that came back inside the smoothing window; they did not end the burst. */
  thermal_dips: number;
  /** Written seconds at or over the drive's heat limit (the lower of the drive's WCTEMP and 70 C); absent in older reports. */
  hot_s?: number;
  /** For a heat-limited round: bytes written when the heat-limited slowdown began. */
  thermal_at_bytes?: number | null;
  bytes: number;
  seconds: number;
}

export interface DpTier {
  kind: "initial" | "cliff" | "step" | "rise";
  start_s: number;
  end_s: number;
  start_gb: number;
  mean_mbps: number;
  median_mbps: number;
  temp_start_c?: number | null;
  temp_end_c?: number | null;
  temp_slope_c_per_min?: number | null;
  settle_s?: number | null;
}

export interface DpFill {
  fill: number;
  seconds: number;
  bytes: number;
  median_mbps: number;
  /** Absent in records written before the field existed. */
  mean_mbps?: number;
  p1_mbps: number;
  p99_mbps: number;
  frac_below_half_burst: number;
  burst_mbps: number;
  tiers: DpTier[];
  first_drop_gb?: number | null;
  peak_temp_c?: number | null;
}

export interface DpIdent {
  target: string;
  model: string;
  serial: string;
  firmware: string;
  disk: string;
  size_bytes: number;
}

export interface DpWear {
  cap_bytes: number;
  /** "endurance_estimate" (the drive's own log 09h), "ledger" (the ledger states the cap) or "default" (the drive reports no endurance estimate: 50 TB, labelled). */
  cap_source: string;
  /** Bytes already counted against that cap (the campaign total by the drive's own counter, or its lifetime writes). */
  ledger_total_bytes: number;
  planned_bytes: number;
  ledger_path: string;
  endurance_estimate_bytes?: number | null;
  lifetime_written_bytes?: number;
  campaign_written_bytes?: number;
  start_duw?: number;
  /** One line from the backend on where the cap comes from. */
  cap_note?: string;
}

export interface DpPlan {
  fills: number;
  bytes_per_fill: number;
  byte_budget: number;
  /** What a run will really write: bytes_per_fill x fills (the budget is the cap, fills x capacity). */
  planned_bytes?: number;
  partial_fill?: boolean;
  /** The confirmation is for this token (target, volume, drive, fills, budget); the backend re-checks it at start. */
  token?: string | null;
  identity?: DpIdent | null;
  wear?: DpWear | null;
  capacity_fraction?: number | null;
  est_secs_fast: number;
  est_secs_slow: number;
  thermal_stop_active: boolean;
  wear_note: string;
  lane_note: string;
  /** Raw whole-disk run (Windows): the whole disk is overwritten and its data destroyed. */
  raw?: boolean;
  /** An erase runs before the first fill (raw mode). */
  purge_first?: boolean;
  /** Bytes the last fill writes past capacity (the overrun, inside planned_bytes); 0 or absent when none. */
  overrun_bytes?: number | null;
  /** Seconds the drive must stay quiet after the erase before the first fill (raw mode with a purge); 0 or absent when none. */
  settle_after_purge_s?: number | null;
  /** Cache recovery bursts after the fills; each writes at most one pass and is not bound by the fills' cap. */
  recovery_bursts?: number;
  /** The stop settings the plan runs with (absent in a record that predates them). */
  stop_temp_c?: number | null;
  min_mbps?: number | null;
  low_secs?: number | null;
}

export interface DpResult {
  schema: number;
  label: string;
  plan?: DpPlan | null;
  fills: DpFill[];
  config?: DpConfig | null;
  comparison?: DpComparison | null;
  working_window?: DpWorkingWindow | null;
  transition?: DpTransition | null;
  /** The wait for a quiet drive after the erase. */
  settle?: { requested_s: number; ran_s: number; skipped?: string | null; wait?: import("./types").IdleWait | null } | null;
  byte_check?: DpByteCheck | null;
  behavior_limits: { kind: string; fill: number; at_s: number | null; at_gb: number | null; reading: string }[];
  flags: string[];
  end_reason: string;
  samples: DpSample[];
  /** Cache recovery bursts after the fills (empty or absent without a recovery phase). */
  recovery?: DpRecoveryBurst[];
  power_split?: DpPowerSplit | null;
  drop_thermals?: DpDropThermal[];
  qd1_fill?: DpQd1Fill | null;
  probe_diff?: DpProbeDiff | null;
  identity?: DpIdent | null;
  wear?: DpWear | null;
  trim?: { method: string; attempted: boolean; ok: boolean; detail: string } | null;
  cleanup?: DpCleanup | null;
  health_before?: DpHealth | null;
  health_after?: DpHealth | null;
  interpretation?: string[];
  planned_bytes?: number;
  partial_fill?: boolean;
  /** Manifest schema 3 drive state (Rust `DriveState`); absent in older records. */
  drive_state?: Record<string, DpField> | null;
  buffers_leaked?: boolean;
  collector_ack?: string | null;
}

/** Rust `Comparison`. */
export interface DpComparison {
  median_ratio: number;
  burst_ratio: number;
  /** Where each fill's write speed first stepped down (GB into the fill): a throughput step, not a measured cache size. Null = no cliff. */
  first_step_gb_fill1?: number | null;
  first_step_gb_fill2?: number | null;
  tiers_fill1: number;
  tiers_fill2: number;
  verdict: string;
}

/** Rust `WorkingWindow`: the last tier of the last fill. */
export interface DpWorkingWindow {
  fill: number;
  start_s: number;
  end_s?: number;
  start_gb: number;
  median_mbps: number;
  p1_mbps: number;
  p99_mbps: number;
}

/** Rust `Transition`. */
export interface DpTransition {
  fill_switch_settle_s?: number | null;
}

/** Rust `Cleanup`: free bytes are the volume's total free bytes, read with the capacity in one call. */
export interface DpCleanup {
  deleted: boolean;
  free_before_bytes?: number | null;
  free_after_bytes?: number | null;
  capacity_before_bytes?: number | null;
}

/** Rust `ByteCheck`: the drive's host-written counter against the bytes issued. */
export interface DpByteCheck {
  drive_delta_bytes?: number | null;
  judged?: boolean;
  issued_bytes: number;
  ratio?: number | null;
  note: string;
}

/** Seeds of the drive profile panel's settings (Rust `profile::DEFAULT_RECOVERY_GAPS_S`, `DEFAULT_MIN_MBPS`, `DEFAULT_LOW_SECS`). Only seeds: the panel's fields are the values sent. */
export const DEFAULT_RECOVERY_GAPS_S: number[] = [30, 60, 300, 1800];
export const DEFAULT_MIN_MBPS = 5;
export const DEFAULT_LOW_SECS = 60;
/** Width of the Rust u32 seconds fields: the only limit on the gaps and the stall window. */
export const U32_MAX = 4294967295;

/** Rust `DriveProfileSettings`: sent with a plan or start. An absent field takes the Rust default. */
export interface DpSettings {
  write_qd?: number;
  recovery_full_pass?: boolean;
  max_profile_gib?: number;
  recovery_gaps_s?: number[] | null;
  min_mbps?: number | null;
  low_secs?: number | null;
  /** Write past capacity on the last fill, percent of one pass (0..100; fractions allowed, 12.5 = 1/8). */
  fill_overrun_pct?: number | null;
  /** Seconds the drive must stay quiet after the erase (30..3600). */
  settle_after_purge_s?: number | null;
}

/** Width of the overrun and settle limits, as the Rust settings check them (not clamped). */
export const FILL_OVERRUN_MAX_PCT = 100;
export const SETTLE_MIN_S = 30;
export const SETTLE_MAX_S = 3600;

/** Reads a write-past-capacity value: a percent ("12.5", "25%") or a fraction of one pass ("1/8", "1/16"). Null when it is
 * not a number from 0 to FILL_OVERRUN_MAX_PCT. Never clamps. Same rule as Rust `parse_overrun_pct`. */
export function parseOverrunPct(text: string): number | null {
  const t = text.trim();
  const num = /^\d+(\.\d+)?$/;
  let v: number;
  const frac = /^(\d+(?:\.\d+)?)\s*\/\s*(\d+(?:\.\d+)?)$/.exec(t);
  if (frac) {
    const b = Number(frac[2]);
    if (b <= 0) return null;
    v = (Number(frac[1]) / b) * 100;
  } else {
    const p = t.replace(/%$/, "").trim();
    if (!num.test(p)) return null;
    v = Number(p);
  }
  return Number.isFinite(v) && v >= 0 && v <= FILL_OVERRUN_MAX_PCT ? v : null;
}

/**
 * Reads the write-past-capacity and settle fields. `settleText` is null when the settle field is not shown (no secure
 * erase is ticked): then it is neither checked nor sent. The overrun is a percent or a fraction of one pass (12.5 or 1/8);
 * the quiet time is whole seconds. A value out of range is named in `error` and no settings are sent. Never clamps.
 */
export function parseDpWriteSettings(overrunText: string, settleText: string | null): { settings: DpSettings; error: string | null } {
  const o = parseOverrunPct(overrunText);
  if (o === null) {
    return { settings: {}, error: `Write past capacity: a percent from 0 to ${FILL_OVERRUN_MAX_PCT} of one pass, such as 12.5, or a fraction such as 1/8.` };
  }
  if (settleText === null) return { settings: { fill_overrun_pct: o }, error: null };
  const t = settleText.trim();
  if (!/^\d+$/.test(t) || Number(t) < SETTLE_MIN_S || Number(t) > SETTLE_MAX_S) {
    return { settings: {}, error: `Quiet time after the erase: whole seconds from ${SETTLE_MIN_S} to ${SETTLE_MAX_S}.` };
  }
  return { settings: { fill_overrun_pct: o, settle_after_purge_s: Number(t) }, error: null };
}

/** Reads the panel's settings fields. Never clamps: a value that cannot run is named in `error`, and no settings are sent. */
export function parseDpSettings(gapsText: string, minText: string, lowText: string): { settings: DpSettings; error: string | null } {
  const parts = gapsText.split(",").map((s) => s.trim()).filter((s) => s !== "");
  if (parts.length > 255) return { settings: {}, error: "At most 255 recovery rounds fit in a profile." };
  // The only limit is the setting's width (Rust u32 seconds); no one-day ceiling.
  if (parts.some((s) => !/^\d+$/.test(s) || Number(s) > U32_MAX)) {
    return { settings: {}, error: `Recovery gaps: whole seconds separated by commas, each 0 to ${U32_MAX} (for example 30, 60, 300, 1800).` };
  }
  const min = Number(minText.trim());
  if (minText.trim() === "" || !Number.isFinite(min) || min <= 0) {
    return { settings: {}, error: "Stall speed: a number of MB/s above 0." };
  }
  const low = Number(lowText.trim());
  if (!/^\d+$/.test(lowText.trim()) || low < 1 || low > U32_MAX) {
    return { settings: {}, error: `Stall window: whole seconds from 1 to ${U32_MAX}.` };
  }
  return { settings: { recovery_gaps_s: parts.map(Number), min_mbps: min, low_secs: low }, error: null };
}

/** Rust `ProfileConfig` (the settings the run used). */
export interface DpConfig {
  recovery_full_pass?: boolean;
  fills: number;
  bs: number;
  qd: number;
  lane: "consumer" | "prosumer" | "enterprise" | string;
  reserve_bytes: number;
  size_limit_bytes?: number | null;
  stop_temp_c: number;
  min_mbps: number;
  low_secs: number;
  confirm_heavy_write: boolean;
  tick_ms?: number;
  wear_ledger?: string | null;
  data_dir?: string | null;
  byte_check_every_bytes?: number;
  byte_check_lag_ms?: number;
  health_wait_ms?: number;
  plan_token?: string | null;
  drain_ms?: number;
  retrim_timeout_ms?: number;
}

/** Rust `HealthSnap` (NVMe log 02h at one moment). */
export interface DpHealth {
  percentage_used: number;
  data_units_written: number;
  /** Data Units Written in bytes (× 512,000). Absent in older records. */
  written_bytes?: number;
  media_errors: number;
  critical_warning: number;
  temp_c?: number | null;
}

/** Events of the run (Tauri event "drive_profile"). */
export type DpEvent =
  | { kind: "status"; text: string; remaining_s?: number | null }
  | { kind: "sample"; sample: DpSample }
  | { kind: "done"; result: DpResult; markdown: string; saved?: string | null; save_error?: string | null }
  | { kind: "failed"; error: string };

const FLAG_TEXT: Record<string, string> = {
  drive_not_quiet: "MapIO could not show that the drive was quiet after the erase: background work may still be in the first results.",
  single_pass_exploratory: "Single pass: exploratory. The rule is two full fills.",
  thermal_unavailable: "Drive temperature could not be read: the heat stop was inactive and temperature slope is unavailable.",
  stopped_early: "Stopped before the end of the last fill.",
  write_bytes_mismatch: "The drive's own host-written counter differs from the bytes issued by more than 2%.",
  qd_not_applied: "The requested queue depth was not reached (Little's law check).",
  state_unknown: "The drive state before the run was not measured (a drive profile never measures it).",
  state_declared: "The start state shown is what was declared for the run, not a reading of the drive.",
  partial_fill: "Partial fill: each pass was shorter than the drive's capacity, so the later tiers of a full drive may not have been reached.",
  drain_timeout: "The outstanding writes did not finish after the stop and were cancelled.",
  trim_failed: "The trim after the file was deleted did not succeed; the drive state is delete-only.",
  trim_unsynced: "The trim ran, but the sync before it did not finish in time, so the freed space may not be committed; the drive state is delete-only.",
  collector_interference: "The file-activity collector may have traced during the run (its stopped acknowledgement no longer held).",
  cache_not_recovered: "Cache not recovered: at least one recovery round stayed slow from the start after its idle gap.",
};

/** Where the wear cap comes from, in words. The default is always labelled as a default. */
export function capSourceText(source: string): string {
  if (source === "endurance_estimate") return "the drive's own endurance estimate";
  if (source === "none") return "no wear cap";
  if (source === "ledger") return "the cap in the wear ledger";
  return "stated default: the drive reports no endurance estimate";
}

/** Plain-language text for a validity flag; unknown flags are shown as they are, never hidden. */
export function flagText(flag: string): string {
  return FLAG_TEXT[flag] ?? flag.replaceAll("_", " ");
}

export function fmtGB(bytes: number): string {
  return `${(bytes / 1e9).toFixed(1)} GB`;
}

export function fmtDuration(s: number): string {
  if (s < 90) return `${Math.round(s)} s`;
  if (s < 5400) return `${Math.round(s / 60)} min`;
  return `${(s / 3600).toFixed(1)} h`;
}

/** The stops the run will apply, from the plan's own settings; every stop is listed whether or not heat can be read. */
export function stopLine(p: DpPlan): string {
  const stops: string[] = [];
  if (p.thermal_stop_active && p.stop_temp_c != null) stops.push(`at ${p.stop_temp_c} °C`);
  stops.push("on a Critical Warning", "on new Media Errors", "if the drive stops answering or another drive appears behind it", "if the drive's written-bytes counter leaves 2% of the bytes written");
  if (p.min_mbps != null && p.low_secs != null) stops.push(`under ${p.min_mbps} MB/s for more than ${p.low_secs} s`);
  const last = stops.pop();
  const heat = p.thermal_stop_active ? "" : " The drive temperature cannot be read here, so the run cannot stop on heat.";
  return `The run stops ${stops.join(", ")}, or ${last}.${heat}`;
}

/** The text of the confirm dialog: exactly what will be written, how long it takes, and the wear. */
export function confirmLines(p: DpPlan, linux = ON_LINUX): string[] {
  const planned = p.planned_bytes ?? p.byte_budget;
  const id = p.identity;
  const lines: string[] = [];
  if (id) lines.push(`Drive: ${id.model} (serial ${id.serial}, firmware ${id.firmware || "unknown"}) at ${id.target}.`);
  const bursts = p.recovery_bursts ?? 0;
  if (bursts > 0) {
    lines.push(`Writes up to ${fmtGB(planned)} in total: ${p.fills} fill pass${p.fills > 1 ? "es" : ""} of ${fmtGB(p.bytes_per_fill)} (capped at ${fmtGB(p.byte_budget)}, fills x the drive's capacity), then ${bursts} cache recovery round${bursts > 1 ? "s" : ""} of at most ${fmtGB(p.bytes_per_fill)} each. The selected recovery mode determines whether to complete each pass after a slowdown.`);
  } else {
    lines.push(`Writes ${fmtGB(planned)} in total (${p.fills} pass${p.fills > 1 ? "es" : ""} of ${fmtGB(p.bytes_per_fill)}); the cap is ${fmtGB(p.byte_budget)}, fills x the drive's capacity.`);
  }
  if (p.partial_fill) lines.push("This is a partial fill: the drive holds other data or the reserve, so each pass is shorter than its capacity.");
  const overrun = p.overrun_bytes ?? 0;
  if (overrun > 0) {
    lines.push(p.raw
      ? `Writes ${fmtGB(overrun)} past the drive's user capacity on the last fill, starting again at the beginning (the spare-area tail).`
      : `Writes ${fmtGB(overrun)} past the end of the test file on the last fill, starting again at its beginning.`);
  }
  const settle = p.settle_after_purge_s ?? 0;
  if (settle > 0) lines.push(`After the erase MapIO waits until the drive shows no work for ${settle} s, ${Math.max(30, Math.ceil(settle / 30))} minutes at most, before the first fill starts.`);
  lines.push(`Estimated time: ${fmtDuration(p.est_secs_fast)} to ${fmtDuration(p.est_secs_slow)}; the speed after the cache is not known before the run.`);
  lines.push(p.wear_note);
  if (p.wear) {
    lines.push(`Wear: ${(p.wear.ledger_total_bytes / 1e12).toFixed(2)} TB already written${p.wear.cap_source === "none" ? "; no wear cap" : ` of a ${(p.wear.cap_bytes / 1e12).toFixed(0)} TB cap (${capSourceText(p.wear.cap_source)})`}.`);
    if (p.wear.cap_note) lines.push(p.wear.cap_note);
  }
  lines.push(stopLine(p));
  if (p.raw) {
    lines.push(`There is no test file: the disk is held ${linux ? "with an exclusive open" : "offline"} for the run, written from the first byte to the last, and ${linux ? "released" : "brought back online"} afterwards as an unpartitioned (RAW) disk. Nothing is trimmed. Everything that was on it is gone.`);
    return lines;
  }
  lines.push("The test file is deleted when the run ends or is stopped, and the drive is trimmed afterwards (Windows: ReTrim, needs an elevated MapIO; Linux: fstrim, needs root). If MapIO is killed, the leftover folder is removed by the next start of the app or the next mapio-bench drive-profile run (on Linux a root-owned leftover only by a run as root).");
  return lines;
}

/** True when a run may be started: a plan with a token exists and the user ticked the confirmation FOR THAT plan. */
export function canStart(plan: DpPlan | null | undefined, confirmedFor: string | null | undefined): boolean {
  return !!plan && !!plan.token && confirmedFor === plan.token;
}

/** One manifest field as the record writes it: a value, or null with the reason it is unknown (Rust `Field`). */
export interface DpField {
  value?: string | number | boolean | null;
  reason?: string | null;
}

const STATE_LABELS: [string, string][] = [
  ["drive_state", "Drive state before the run"],
  ["state_method", "How the state was made"],
  ["state_made_utc", "State made (UTC)"],
  ["last_trim_utc", "Last trim (UTC)"],
  ["trim_scope", "Trim covered"],
  ["trim_verified", "Trim verified by"],
  ["fill_logical_pct", "Fill before the run (% of the volume)"],
  ["host_written_since_purge_bytes", "Written by the host since the last purge (bytes)"],
  ["host_written_since_trim_bytes", "Written by the host since the last trim (bytes)"],
  ["host_written_delta_bytes", "Host writes by the drive counter (bytes)"],
  ["slc_cache_estimate_gb", "Cache estimate (GB)"],
  ["slc_profile_run", "Cache estimate from run"],
  ["temp_idle_baseline_c", "Idle temperature baseline (°C)"],
  ["fills_done", "Fills done"],
];

/** The 14 Rust `DriveState` fields, in the order of drive_state.rs (for views that need the keys). */
export const DRIVE_STATE_KEYS = STATE_LABELS.map(([k]) => k);
export const driveStateLabel = (key: string): string => STATE_LABELS.find(([k]) => k === key)?.[1] ?? key.replaceAll("_", " ");

/** Drive state rows for the view (manifest schema 3): a value, or "not measured" with its reason, or "not recorded". */
export function stateLines(state: Record<string, DpField> | null | undefined): string[] {
  if (!state) return [];
  return STATE_LABELS.map(([key, label]) => {
    const f = state[key];
    if (!f) return `${label}: not recorded`;
    if (f.value !== null && f.value !== undefined) return `${label}: ${f.value}`;
    return `${label}: not measured (${f.reason ?? "no reason recorded"})`;
  });
}

/** What happened to the test file and the drive afterwards, in one line. */
export function cleanupLine(r: DpResult): string {
  const c = r.cleanup;
  const file = c ? (c.deleted ? "test file deleted" : "TEST FILE NOT DELETED: remove the mapio-bench-* folder by hand") : "cleanup not reported";
  const t = r.trim;
  const trim = !t ? "" : !t.attempted ? "; no trim" : t.ok ? `; ${t.method.replaceAll("_", " ")} done` : `; ${t.method.replaceAll("_", " ")} failed (${t.detail})`;
  return file + trim + (r.buffers_leaked ? "; some I/O buffers were leaked" : "") + ".";
}

/** Chart points (x = GB written in the fill, y = MB/s) for one fill. */
export function fillPoints(samples: DpSample[], fill: number): { x: number; y: number }[] {
  const s = samples.filter((p) => p.fill === fill && !p.burst);
  if (!s.length) return [];
  const base = Math.max(0, ...samples.filter((p) => p.fill < fill && !p.burst).map((p) => p.bytes_cum));
  return s.map((p) => ({ x: Math.max(0, (p.bytes_cum - base) / 1e9), y: p.mbps }));
}

/** Chart points (x = GB written in the burst, y = MB/s) for one recovery burst. */
export function burstPoints(samples: DpSample[], burst: number): { x: number; y: number }[] {
  const s = samples.filter((p) => p.burst === burst && !p.idle);
  if (!s.length) return [];
  const base = Math.max(0, ...samples.filter((p) => (p.burst ?? 0) < burst).map((p) => p.bytes_cum));
  return s.map((p) => ({ x: Math.max(0, (p.bytes_cum - base) / 1e9), y: p.mbps }));
}

export function tierLabel(t: DpTier): string {
  return t.kind === "cliff" ? "cliff" : t.kind === "step" ? "step down" : t.kind === "rise" ? "step up" : "start";
}

export function exportName(label: string, ext: "json" | "md"): string {
  return `drive-profile-${label.startsWith("exploratory") ? "exploratory-" : ""}${new Date().toISOString().slice(0, 10)}.${ext}`;
}
