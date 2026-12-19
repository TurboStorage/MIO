// Pure builders for the "Drive extras" views (DATA-CAPTURE-AUDIT, groups Telemetry, Series files and Drive profile of
// "Not displayed and not planned"): drive-counter command rates, the Critical Warning timeline, the thermal-throttle
// minutes, the log 02h hex diff, and the drive-profile per-sample error/integrity timeline, tier table, fill summary,
// first-step comparison, cleanup, health before/after, config and drive state cards.
// Missing readings stay null: a gap, never 0. Nothing here reads files or touches the DOM.
// Tested on real files in scripts/checks/charts-drive-extras.test.mjs.

import type { SeriesResponse } from "./contracts";
import type { DpCleanup, DpComparison, DpConfig, DpField, DpFill, DpHealth, DpSample, DpTier } from "../driveProfile";
import { DRIVE_STATE_KEYS, driveStateLabel, tierLabel } from "../driveProfile";

export type Num = number | null;

const toNum = (v: unknown): Num => {
  if (v === null || v === undefined || v === "") return null;
  const n = typeof v === "number" ? v : Number(v);
  return Number.isFinite(n) ? n : null;
};
const field = (resp: SeriesResponse, name: string) => resp.fields.find((f) => f.name === name);
const nulls = (n: number): Num[] => new Array(n).fill(null);

// ---------------------------------------------------------------------------------------------------------------
// Telemetry: host command rates from the drive's own counters

export interface CmdRates {
  t_s: number[];
  /** Commands per second between consecutive buckets (the counter's max in each bucket); null = gap. */
  read_per_s: Num[];
  write_per_s: Num[];
  /** Totals over the window (last - first reading), null when the counter was never read. */
  read_total: Num;
  write_total: Num;
}

function rateOf(t: number[], c: Num[] | undefined): Num[] {
  const out = nulls(t.length);
  if (!c) return out;
  for (let i = 1; i < t.length; i++) {
    const a = c[i - 1], b = c[i], dt = t[i] - t[i - 1];
    // A counter that goes backwards (wrap, or another drive) is a gap, not a negative rate.
    out[i] = a === null || b === null || !(dt > 0) || b < a ? null : (b - a) / dt;
  }
  return out;
}
function span(c: Num[] | undefined): Num {
  if (!c) return null;
  const v = c.filter((x): x is number => x !== null);
  return v.length ? v[v.length - 1] - v[0] : null;
}

/** host_read_cmds / host_write_cmds per second from a telemetry response (cumulative counters: the bucket max is used). */
export function cmdRates(resp: SeriesResponse): CmdRates {
  const r = field(resp, "host_read_cmds")?.max, w = field(resp, "host_write_cmds")?.max;
  return { t_s: resp.t_s.slice(), read_per_s: rateOf(resp.t_s, r), write_per_s: rateOf(resp.t_s, w), read_total: span(r), write_total: span(w) };
}

// ---------------------------------------------------------------------------------------------------------------
// Critical Warning

/** NVMe Critical Warning bits (log 02h byte 0). */
export const CRIT_BITS: { bit: number; text: string }[] = [
  { bit: 0, text: "spare below threshold" },
  { bit: 1, text: "temperature over or under a threshold" },
  { bit: 2, text: "reliability degraded" },
  { bit: 3, text: "read-only" },
  { bit: 4, text: "volatile memory backup failed" },
  { bit: 5, text: "persistent memory region read-only" },
];
export function critWarnText(v: number): string {
  if (v === 0) return "no warning";
  const on = CRIT_BITS.filter((b) => v & (1 << b.bit)).map((b) => b.text);
  const rest = v & ~0x3f;
  return [...on, ...(rest ? [`reserved bits 0x${rest.toString(16)}`] : [])].join(", ");
}

export interface CritTimeline {
  t_s: number[];
  /** The worst (OR of) warning in each bucket; null = no reading. */
  value: Num[];
  /** Spans where the warning was not 0. */
  events: { from_s: number; to_s: number; value: number; text: string }[];
  /** Buckets with a reading. */
  read: number;
}

/**
 * Critical Warning over time. A bucket keeps its max (a mean of a bit field means nothing and would hide a one-sample
 * warning). Works on a telemetry response (`critical_warning`) or a persec.csv response (`crit_warn`).
 */
export function critTimeline(resp: SeriesResponse): CritTimeline {
  const f = field(resp, "critical_warning") ?? field(resp, "crit_warn");
  const value = f ? f.max.slice() : nulls(resp.t_s.length);
  const events: CritTimeline["events"] = [];
  value.forEach((v, i) => {
    if (v === null || v === 0) return;
    const last = events[events.length - 1];
    if (last && last.value === v && i > 0 && value[i - 1] === v) last.to_s = resp.t_s[i];
    else events.push({ from_s: resp.t_s[i], to_s: resp.t_s[i], value: v, text: critWarnText(v) });
  });
  return { t_s: resp.t_s.slice(), value, events, read: value.filter((v) => v !== null).length };
}

// ---------------------------------------------------------------------------------------------------------------
// Thermal throttle minutes (WCTT / CCTT)

export interface ThermalMinutes {
  t_s: number[];
  wctt: Num[];
  cctt: Num[];
  /** Minutes added over the window (last - first), null when never read. */
  wctt_delta: Num;
  cctt_delta: Num;
}

/** Warning / Critical Composite Temperature Time (minutes, cumulative counters) per bucket (max). */
export function thermalMinutes(resp: SeriesResponse): ThermalMinutes {
  const w = field(resp, "wctt_min")?.max, c = field(resp, "cctt_min")?.max;
  return { t_s: resp.t_s.slice(), wctt: w ? w.slice() : nulls(resp.t_s.length), cctt: c ? c.slice() : nulls(resp.t_s.length), wctt_delta: span(w), cctt_delta: span(c) };
}

// ---------------------------------------------------------------------------------------------------------------
// Log 02h hex: first vs last

/** NVMe SMART / Health log (02h) fields by byte offset and length (little-endian). */
export const HEALTH_FIELDS: { name: string; off: number; len: number; unit?: string }[] = [
  { name: "Critical Warning", off: 0, len: 1 },
  { name: "Composite Temperature (K)", off: 1, len: 2 },
  { name: "Available Spare (%)", off: 3, len: 1 },
  { name: "Available Spare Threshold (%)", off: 4, len: 1 },
  { name: "Percentage Used", off: 5, len: 1 },
  { name: "Endurance Group Critical Warning Summary", off: 6, len: 1 },
  { name: "Data Units Read", off: 32, len: 16 },
  { name: "Data Units Written", off: 48, len: 16 },
  { name: "Host Read Commands", off: 64, len: 16 },
  { name: "Host Write Commands", off: 80, len: 16 },
  { name: "Controller Busy Time (min)", off: 96, len: 16 },
  { name: "Power Cycles", off: 112, len: 16 },
  { name: "Power On Hours", off: 128, len: 16 },
  { name: "Unsafe Shutdowns", off: 144, len: 16 },
  { name: "Media and Data Integrity Errors", off: 160, len: 16 },
  { name: "Error Information Log Entries", off: 176, len: 16 },
  { name: "Warning Composite Temperature Time (min)", off: 192, len: 4 },
  { name: "Critical Composite Temperature Time (min)", off: 196, len: 4 },
  ...Array.from({ length: 8 }, (_, k) => ({ name: `Temperature Sensor ${k + 1} (K)`, off: 200 + 2 * k, len: 2 })),
  { name: "Thermal Mgmt Temp 1 Transitions", off: 216, len: 4 },
  { name: "Thermal Mgmt Temp 2 Transitions", off: 220, len: 4 },
  { name: "Thermal Mgmt Temp 1 Total Time (s)", off: 224, len: 4 },
  { name: "Thermal Mgmt Temp 2 Total Time (s)", off: 228, len: 4 },
];

function hexBytes(hex: string): number[] | null {
  const h = hex.replace(/\s+/g, "");
  if (!h.length || h.length % 2 || /[^0-9a-fA-F]/.test(h)) return null;
  const out: number[] = [];
  for (let i = 0; i < h.length; i += 2) out.push(parseInt(h.slice(i, i + 2), 16));
  return out;
}
function leValue(b: number[], off: number, len: number): bigint | null {
  if (off + len > b.length) return null;
  let v = 0n;
  for (let i = len - 1; i >= 0; i--) v = (v << 8n) | BigInt(b[off + i]);
  return v;
}

export interface HexDiffRow {
  name: string;
  before: string;
  after: string;
  /** after - before as text (big counters stay exact). */
  delta: string;
}
export interface HexDiff {
  /** "ok", or why there is nothing to compare ("not recorded" when either hex is missing). */
  status: "ok" | "not recorded" | "unreadable";
  note?: string;
  /** Named fields that changed. */
  changed: HexDiffRow[];
  /** Named fields that did not change (count). */
  unchanged: number;
  /** Byte offsets that differ outside the named fields (reserved / vendor area). */
  otherBytes: number[];
  length: number;
}

/** Field-by-field diff of the log 02h page read at the start and at the end of the row. */
export function healthHexDiff(first?: string | null, last?: string | null): HexDiff {
  const empty = { changed: [], unchanged: 0, otherBytes: [], length: 0 };
  if (!first || !last) return { ...empty, status: "not recorded", note: !first && !last ? "no log 02h hex was saved for this row" : `only the ${first ? "first" : "last"} log 02h hex was saved` };
  const a = hexBytes(first), b = hexBytes(last);
  if (!a || !b) return { ...empty, status: "unreadable", note: "the saved hex is not whole bytes" };
  const changed: HexDiffRow[] = [];
  let unchanged = 0;
  const covered = new Set<number>();
  for (const f of HEALTH_FIELDS) {
    for (let i = 0; i < f.len; i++) covered.add(f.off + i);
    const x = leValue(a, f.off, f.len), y = leValue(b, f.off, f.len);
    if (x === null || y === null) continue;
    if (x === y) { unchanged++; continue; }
    changed.push({ name: f.name, before: x.toString(), after: y.toString(), delta: (y - x).toString() });
  }
  const n = Math.max(a.length, b.length);
  const otherBytes: number[] = [];
  for (let i = 0; i < n; i++) if (!covered.has(i) && a[i] !== b[i]) otherBytes.push(i);
  return { status: "ok", changed, unchanged, otherBytes, length: n };
}

// ---------------------------------------------------------------------------------------------------------------
// Drive profile: samples from persec.csv (the Rust writer's columns)

/** Parse a drive-profile persec.csv (profile.rs per_second_csv). Empty cells stay null. Extra columns are ignored. */
export function samplesFromPerSecondCsv(text: string): DpSample[] {
  const lines = text.replace(/^\ufeff/, "").trim().split("\n").map((l) => l.replace(/\r$/, ""));
  if (lines.length < 2) return [];
  const cols = lines[0].split(",");
  const ix = (n: string) => cols.indexOf(n);
  const at = (v: string[], n: string): Num => (ix(n) < 0 ? null : toNum(v[ix(n)]));
  const out: DpSample[] = [];
  for (const l of lines.slice(1)) {
    const v = l.split(",");
    const t = at(v, "t_s"), fill = at(v, "fill"), mbps = at(v, "mbps"), bytes = at(v, "bytes_cum");
    if (t === null || fill === null || mbps === null || bytes === null) continue;
    out.push({ t_s: t, fill, mbps, bytes_cum: bytes, temp_c: at(v, "temp_c"), iops: at(v, "iops"), avg_lat_us: at(v, "avg_lat_us"), crit_warn: at(v, "crit_warn"), media_errors_new: at(v, "media_errors_new") });
  }
  return out;
}

// ---------------------------------------------------------------------------------------------------------------
// Drive profile: per-sample error / integrity timeline

export type DpLaneKey = "io_error" | "media_errors_new" | "health_misses" | "identity_changed" | "byte_mismatch" | "crit_warn";
export interface DpLane {
  key: DpLaneKey;
  label: string;
  /** Samples that carry this field (a reading, including a real 0); the rest are gaps. */
  read: number;
  /** Seconds where the lane flags something. */
  hits: { t_s: number; fill: number; text: string }[];
}

const LANES: { key: DpLaneKey; label: string }[] = [
  { key: "io_error", label: "I/O error" },
  { key: "media_errors_new", label: "New media errors" },
  { key: "health_misses", label: "Health polls missed" },
  { key: "identity_changed", label: "Drive identity changed" },
  { key: "byte_mismatch", label: "Byte check mismatch" },
  { key: "crit_warn", label: "Critical Warning" },
];

/**
 * One lane per error/integrity field of the per-second samples. A text field (io_error, identity_changed,
 * byte_mismatch) is read in every sample of a record that has the key; a number field counts as read only where it is
 * not null. media_errors_new flags each second where the count rises (and the first second when already above 0).
 */
export function dpErrorLanes(samples: DpSample[]): DpLane[] {
  return LANES.map(({ key, label }) => {
    let read = 0;
    const hits: DpLane["hits"] = [];
    let prevMe: number | null = null;
    for (const s of samples) {
      const raw = (s as unknown as Record<string, unknown>)[key];
      if (key === "io_error" || key === "identity_changed" || key === "byte_mismatch") {
        if (raw === undefined) continue;
        read++;
        if (typeof raw === "string" && raw) hits.push({ t_s: s.t_s, fill: s.fill, text: raw });
        continue;
      }
      const v = toNum(raw);
      if (v === null) continue;
      read++;
      if (key === "media_errors_new") {
        if (v > (prevMe ?? 0)) hits.push({ t_s: s.t_s, fill: s.fill, text: `${v} since the start (+${v - (prevMe ?? 0)})` });
        prevMe = v;
      } else if (key === "health_misses") {
        if (v > 0) hits.push({ t_s: s.t_s, fill: s.fill, text: `${v} poll${v > 1 ? "s" : ""} in a row unanswered` });
      } else if (v !== 0) hits.push({ t_s: s.t_s, fill: s.fill, text: `0x${v.toString(16)}: ${critWarnText(v)}` });
    }
    return { key, label, read, hits };
  });
}

// ---------------------------------------------------------------------------------------------------------------
// Drive profile: tier table, fill summary, comparison

export interface TierRow {
  fill: number;
  kind: string;
  start_s: number;
  end_s: number;
  seconds: number;
  start_gb: number;
  mean_mbps: number;
  median_mbps: number;
  /** mean ÷ median: above 1 = short fast bursts inside the tier, below 1 = short stalls. */
  mean_over_median: Num;
  temp_start_c: Num;
  temp_end_c: Num;
  settle_s: Num;
}

export function tierRows(fills: DpFill[]): TierRow[] {
  return fills.flatMap((f) =>
    f.tiers.map((t: DpTier) => ({
      fill: f.fill,
      kind: tierLabel(t),
      start_s: t.start_s,
      end_s: t.end_s,
      seconds: t.end_s - t.start_s + 1,
      start_gb: t.start_gb,
      mean_mbps: t.mean_mbps,
      median_mbps: t.median_mbps,
      mean_over_median: t.median_mbps > 0 && Number.isFinite(t.mean_mbps) ? t.mean_mbps / t.median_mbps : null,
      temp_start_c: t.temp_start_c ?? null,
      temp_end_c: t.temp_end_c ?? null,
      settle_s: t.settle_s ?? null,
    })),
  );
}

export interface CardLine { label: string; value: string }
const mb = (v: number) => `${Math.round(v).toLocaleString("en-US")} MB/s`;
const gb = (bytes: number) => `${(bytes / 1e9).toFixed(1)} GB`;
const gbv = (g: number | null | undefined) => (g === null || g === undefined ? null : `${g.toFixed(1)} GB`);

/** The fill summary as card lines; missing fields say "not recorded". */
export function fillCard(f: DpFill): CardLine[] {
  return [
    { label: "Written", value: `${gb(f.bytes)} in ${Math.round(f.seconds)} s` },
    { label: "Burst (first 10 s median)", value: mb(f.burst_mbps) },
    { label: "Median", value: mb(f.median_mbps) },
    { label: "Mean", value: f.mean_mbps === undefined || f.mean_mbps === null ? "not recorded" : mb(f.mean_mbps) },
    { label: "p1 / p99", value: `${mb(f.p1_mbps)} / ${mb(f.p99_mbps)}` },
    { label: "Seconds under half the fill-1 burst", value: `${(f.frac_below_half_burst * 100).toFixed(1)}%` },
    { label: "First level change", value: gbv(f.first_drop_gb) ?? "none (one level)" },
    { label: "Peak temperature", value: f.peak_temp_c === null || f.peak_temp_c === undefined ? "not read" : `${f.peak_temp_c.toFixed(1)} °C` },
    { label: "Levels", value: String(f.tiers.length) },
  ];
}

export interface FirstStep { fill: number; gb: Num; text: string }

/** Where each fill first stepped down (a cliff under 60% of the first level): a throughput step, not a cache size. */
export function firstSteps(c: DpComparison | null | undefined): { rows: FirstStep[]; note: string } | null {
  if (!c) return null;
  const row = (fill: number, v: number | null | undefined): FirstStep => ({ fill, gb: v ?? null, text: v === null || v === undefined ? "no cliff (no level under 60% of the first)" : `${v.toFixed(1)} GB into the fill` });
  const a = c.first_step_gb_fill1, b = c.first_step_gb_fill2;
  const note =
    a !== undefined || b !== undefined
      ? a != null && b != null
        ? `Fill 2 stepped down ${b < a ? `${(a - b).toFixed(1)} GB earlier` : b > a ? `${(b - a).toFixed(1)} GB later` : "at the same point"} than fill 1.`
        : "A throughput step, not a measured cache size."
      : "This record has no first-step fields (written before they were added).";
  return { rows: [row(1, a), row(2, b)], note };
}

// ---------------------------------------------------------------------------------------------------------------
// Cleanup, health, config, drive state

export function cleanupCard(c: DpCleanup | null | undefined): CardLine[] {
  if (!c) return [{ label: "Cleanup", value: "not reported" }];
  const v = (x: number | null | undefined) => (x === null || x === undefined ? "not read" : gb(x));
  const lines: CardLine[] = [
    { label: "Test file", value: c.deleted ? "deleted" : "NOT DELETED: remove the mapio-bench-* folder by hand" },
    { label: "Volume capacity", value: v(c.capacity_before_bytes) },
    { label: "Free before", value: v(c.free_before_bytes) },
    { label: "Free after", value: v(c.free_after_bytes) },
  ];
  if (c.capacity_before_bytes && c.free_before_bytes != null && c.free_before_bytes <= c.capacity_before_bytes)
    lines.push({ label: "Fill before the run", value: `${((100 * (c.capacity_before_bytes - c.free_before_bytes)) / c.capacity_before_bytes).toFixed(1)}% of the volume` });
  if (c.free_before_bytes != null && c.free_after_bytes != null)
    lines.push({ label: "Free after − before", value: `${((c.free_after_bytes - c.free_before_bytes) / 1e9).toFixed(1)} GB` });
  return lines;
}

export interface HealthRow { label: string; before: string; after: string; delta: string }

export function healthRows(b: DpHealth | null | undefined, a: DpHealth | null | undefined): HealthRow[] | null {
  if (!b && !a) return null;
  const val = (h: DpHealth | null | undefined, k: keyof DpHealth): Num => (h ? toNum(h[k]) : null);
  const row = (label: string, k: keyof DpHealth, fmt: (v: number) => string = (v) => v.toLocaleString("en-US"), fmtD: (v: number) => string = fmt): HealthRow => {
    const x = val(b, k), y = val(a, k);
    return { label, before: x === null ? "not read" : fmt(x), after: y === null ? "not read" : fmt(y), delta: x === null || y === null ? "" : `${y - x >= 0 ? "+" : ""}${fmtD(y - x)}` };
  };
  return [
    row("Percentage Used", "percentage_used", (v) => `${v}%`),
    row("Data Units Written", "data_units_written"),
    row("Written (bytes ÷ 1e9)", "written_bytes", (v) => `${(v / 1e9).toFixed(1)} GB`),
    row("Media Errors", "media_errors"),
    row("Critical Warning", "critical_warning", (v) => (v === 0 ? "0" : `0x${v.toString(16)} (${critWarnText(v)})`), (v) => String(v)),
    row("Temperature", "temp_c", (v) => `${v.toFixed(1)} °C`),
  ];
}

export function configCard(c: DpConfig | null | undefined): CardLine[] {
  if (!c) return [{ label: "Settings", value: "not in this record" }];
  const ms = (v?: number) => (v === undefined ? "default" : v >= 1000 ? `${v / 1000} s` : `${v} ms`);
  return [
    { label: "Fills", value: String(c.fills) },
    { label: "Block size / queue depth", value: `${c.bs >= 1048576 ? `${c.bs / 1048576} MiB` : `${c.bs / 1024} KiB`} / QD${c.qd}` },
    { label: "Lane", value: String(c.lane) },
    { label: "Reserve kept free", value: gb(c.reserve_bytes) },
    { label: "Bytes per fill cap", value: c.size_limit_bytes == null ? "the volume's free space" : gb(c.size_limit_bytes) },
    { label: "Stop at", value: `${c.stop_temp_c} °C, or under ${c.min_mbps} MB/s for ${c.low_secs} s` },
    { label: "Sampling", value: ms(c.tick_ms) },
    { label: "Byte check", value: c.byte_check_every_bytes === undefined ? "default" : `every ${gb(c.byte_check_every_bytes)}, counter lag ${ms(c.byte_check_lag_ms)}` },
    { label: "Health read wait / drain / trim timeout", value: `${ms(c.health_wait_ms)} / ${ms(c.drain_ms)} / ${ms(c.retrim_timeout_ms)}` },
    { label: "Heavy-write confirmed / system drive allowed", value: `${c.confirm_heavy_write ? "yes" : "no"} / ${c.allow_system_drive ? "yes" : "no"}` },
    { label: "Wear ledger", value: c.wear_ledger ?? "default (per drive serial)" },
  ];
}

export interface StateRow { key: string; label: string; value: string | null; reason: string | null; status: "known" | "unknown" | "not recorded" }

/** Every DriveState field: its value, or the reason it is unknown, or "not recorded" (never hidden). */
export function driveStateRows(state: Record<string, DpField> | null | undefined): StateRow[] | null {
  if (!state) return null;
  const keys = [...DRIVE_STATE_KEYS, ...Object.keys(state).filter((k) => !DRIVE_STATE_KEYS.includes(k))];
  return keys.map((key) => {
    const f = state[key];
    const label = driveStateLabel(key);
    if (!f) return { key, label, value: null, reason: null, status: "not recorded" as const };
    if (f.value !== null && f.value !== undefined) return { key, label, value: String(f.value), reason: null, status: "known" as const };
    return { key, label, value: null, reason: f.reason ?? "no reason recorded", status: "unknown" as const };
  });
}

// ---------------------------------------------------------------------------------------------------------------
// Format 2 SMART extras over time (log 02h: spare, wear, busy time, power, unsafe shutdowns, error log, sensors 1-8)

export const SMART_COUNTERS: { key: string; label: string }[] = [
  { key: "controller_busy_min", label: "Controller busy time (min)" },
  { key: "power_cycles", label: "Power cycles" },
  { key: "power_on_hours", label: "Power-on hours" },
  { key: "unsafe_shutdowns", label: "Unsafe shutdowns" },
  { key: "error_log_entries", label: "Error log entries" },
];
export const TEMP_SENSORS = Array.from({ length: 8 }, (_, k) => ({ key: `temp${k + 1}_c`, label: `Sensor ${k + 1}` }));

export interface SmartLine { key: string; label: string; values: Num[]; first: Num; last: Num; delta: Num; recorded: boolean }
export interface SmartExtras {
  t_s: number[];
  /** Available spare (bucket min: the worst reading) against its threshold (bucket max). */
  spare: SmartLine;
  spareThreshold: SmartLine;
  /** Buckets where spare was at or below its threshold. */
  spareLow: number;
  percentUsed: SmartLine;
  counters: SmartLine[];
  /** Sensors 1-8 (bucket mean, °C); a sensor never read is all null, recorded = false. */
  temps: SmartLine[];
  /** True when the file has any of these fields (format 2 telemetry). */
  any: boolean;
}

function smartLine(resp: SeriesResponse, key: string, label: string, agg: "min" | "max" | "mean"): SmartLine {
  const f = field(resp, key);
  const values = f ? f[agg].map(toNum) : nulls(resp.t_s.length);
  const v = values.filter((x): x is number => x !== null);
  const first = v.length ? v[0] : null, last = v.length ? v[v.length - 1] : null;
  return { key, label, values, first, last, delta: first !== null && last !== null ? last - first : null, recorded: v.length > 0 };
}

export function smartExtras(resp: SeriesResponse): SmartExtras {
  const spare = smartLine(resp, "available_spare", "Available spare (%)", "min");
  const spareThreshold = smartLine(resp, "available_spare_threshold", "Spare threshold (%)", "max");
  const spareLow = spare.values.filter((s, i) => s !== null && spareThreshold.values[i] !== null && s <= (spareThreshold.values[i] as number)).length;
  const percentUsed = smartLine(resp, "percentage_used", "Percentage used", "max");
  const counters = SMART_COUNTERS.map((c) => smartLine(resp, c.key, c.label, "max"));
  const temps = TEMP_SENSORS.map((s) => smartLine(resp, s.key, s.label, "mean"));
  const any = [spare, spareThreshold, percentUsed, ...counters, ...temps].some((l) => l.recorded);
  return { t_s: resp.t_s.slice(), spare, spareThreshold, spareLow, percentUsed, counters, temps, any };
}
