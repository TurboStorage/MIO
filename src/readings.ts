/**
 * Drive meter readings: one value with an explicit state, so "unavailable" is never drawn as zero.
 * Pure, no React and no runtime imports (one type-only import, erased before it runs), so the checks in
 * `scripts/checks/readings*.test.mjs` can test it with plain node.
 *
 * The Rust collectors (src-tauri/src/disk.rs) use 0.0 for "unknown" in `DiskHealth` (temp_c, used_pct,
 * spare_pct, power_on_hours). Those zeros are translated here; a meter must only ever see a Reading.
 */

import type { DiskFrame } from "./types";

export type ReadingState = "ok" | "unavailable" | "invalid" | "stale";

export interface Reading {
  /** null unless state is "ok" or "stale". */
  value: number | null;
  unit: string;
  state: ReadingState;
  /** Why the reading is not ok (shown as the meter's tooltip and screen-reader text). */
  reason?: string;
}

export type Signal = "temp" | "wear" | "spare" | "busy" | "throughput" | "iops" | "latency" | "queue" | "errors";

/** Health signals lead the meter area; activity signals follow. */
export const HEALTH_SIGNALS: Signal[] = ["temp", "wear", "spare", "errors"];
export const ACTIVITY_SIGNALS: Signal[] = ["busy", "throughput", "iops", "latency", "queue"];

const UNIT: Record<Signal, string> = { temp: "°C", wear: "%", spare: "%", busy: "%", throughput: "B/s", iops: "IOPS", latency: "µs", queue: "", errors: "" };

/** Plausible range per signal. The temperature range matches the backend's own check in disk.rs. */
const RANGE: Record<Signal, [number, number]> = {
  temp: [-50, 150],
  wear: [0, 100],
  spare: [0, 100],
  busy: [0, 100],
  throughput: [0, Number.MAX_SAFE_INTEGER],
  iops: [0, Number.MAX_SAFE_INTEGER],
  latency: [0, 1e9], // up to 1000 s
  queue: [0, 1e6],
  errors: [0, Number.MAX_SAFE_INTEGER],
};

export const unavailable = (signal: Signal, reason = "Not reported by this drive"): Reading => ({ value: null, unit: UNIT[signal], state: "unavailable", reason });

export interface ReadingOpts {
  /** Age of the sample in ms and the age after which it is stale. Both must be given to flag staleness. */
  ageMs?: number;
  staleAfterMs?: number;
}

/**
 * How old a reading may be before it is stale. All three measure the time since the newest frame arrived in the app, the only
 * age the app can see. A frame of one disk arrives once a second (lib.rs), so activity is stale after three missed frames.
 * Health (temperature, wear, spare) is refreshed by the backend only every 15 s (disk.rs), so it gets three of those. The Linux
 * view polls every 2 s. Whether a health value itself is old inside a fresh frame cannot be seen from here.
 */
export const STALE_ACTIVITY_MS = 3000;
export const STALE_HEALTH_MS = 45000;
export const STALE_LINUX_MS = 6000;

export const staleReason = (ageMs: number, limitMs: number): string => `Stale: ${Math.round(ageMs / 1000)} s old (expected within ${Math.round(limitMs / 1000)} s)`;

/** Validate one raw number for a signal. null/undefined = unavailable; NaN, Infinity or out of range = invalid. */
export function reading(signal: Signal, raw: number | null | undefined, opts: ReadingOpts = {}): Reading {
  const unit = UNIT[signal];
  if (raw == null) return unavailable(signal);
  if (typeof raw !== "number" || !Number.isFinite(raw)) return { value: null, unit, state: "invalid", reason: "Reading is not a finite number" };
  const [lo, hi] = RANGE[signal];
  if (raw < lo || raw > hi) return { value: null, unit, state: "invalid", reason: `Reading ${raw} is outside the plausible range ${lo} to ${hi}` };
  if (opts.ageMs != null && opts.staleAfterMs != null && opts.ageMs > opts.staleAfterMs) return { value: raw, unit, state: "stale", reason: staleReason(opts.ageMs, opts.staleAfterMs) };
  return { value: raw, unit, state: "ok" };
}

/** Subset of the backend's DiskHealth (types.ts). Zero means "unknown" for several fields. */
export interface HealthLike {
  temp_c: number;
  used_pct: number;
  spare_pct: number;
  power_on_hours?: number;
}

/** Temperature: the backend sends 0 when it has none (disk.rs only accepts a source above 0). */
export function tempReading(h: HealthLike | null | undefined, opts?: ReadingOpts): Reading {
  if (!h || h.temp_c === 0) return unavailable("temp", "Temperature not reported");
  return reading("temp", h.temp_c, opts);
}

/**
 * Wear (percentage used). used_pct 0 together with spare_pct 0 is the backend's "unknown" (a real NVMe drive
 * with 0% used reports a spare near 100%). A genuine 0% used with a known spare is shown as 0.
 */
export function wearReading(h: HealthLike | null | undefined, opts?: ReadingOpts): Reading {
  if (!h) return unavailable("wear", "Wear not reported");
  if (h.used_pct === 0 && h.spare_pct === 0) return unavailable("wear", "Wear not reported");
  return reading("wear", h.used_pct, opts);
}

/**
 * Available spare. The WMI fallback sends spare_pct 0 for "unknown", so 0 is only believed once the drive's
 * wear is at 100% (spare exhausted).
 */
export function spareReading(h: HealthLike | null | undefined, opts?: ReadingOpts): Reading {
  if (!h) return unavailable("spare", "Spare capacity not reported");
  if (h.spare_pct === 0 && h.used_pct < 100) return unavailable("spare", "Spare capacity not reported");
  return reading("spare", h.spare_pct, opts);
}

/** Subset of DiskSec (types.ts). */
export interface SecLike {
  r_iops: number;
  w_iops: number;
  r_bps: number;
  w_bps: number;
  qd_avg: number;
  r_avg: number;
  w_avg: number;
  busy: number;
}

const sumFinite = (a: number, b: number): number | null => (Number.isFinite(a) && Number.isFinite(b) ? a + b : null);

export const busyReading = (s: SecLike | null | undefined, opts?: ReadingOpts): Reading => (s ? reading("busy", s.busy, opts) : unavailable("busy"));
export const queueReading = (s: SecLike | null | undefined, opts?: ReadingOpts): Reading => (s ? reading("queue", s.qd_avg, opts) : unavailable("queue"));

export function throughputReading(s: SecLike | null | undefined, opts?: ReadingOpts): Reading {
  if (!s) return unavailable("throughput");
  const v = sumFinite(s.r_bps, s.w_bps);
  return v == null ? { value: null, unit: UNIT.throughput, state: "invalid", reason: "Reading is not a finite number" } : reading("throughput", v, opts);
}

export function iopsReading(s: SecLike | null | undefined, opts?: ReadingOpts): Reading {
  if (!s) return unavailable("iops");
  const v = sumFinite(s.r_iops, s.w_iops);
  return v == null ? { value: null, unit: UNIT.iops, state: "invalid", reason: "Reading is not a finite number" } : reading("iops", v, opts);
}

/** Mean latency over reads and writes, weighted by IOPS. With no I/O in the second there is no latency: unavailable, not 0. */
export function latencyReading(s: SecLike | null | undefined, opts?: ReadingOpts): Reading {
  if (!s) return unavailable("latency");
  const ops = s.r_iops + s.w_iops;
  if (!Number.isFinite(ops) || s.r_iops < 0 || s.w_iops < 0 || (s.r_iops > 0 && !Number.isFinite(s.r_avg)) || (s.w_iops > 0 && !Number.isFinite(s.w_avg))) {
    return { value: null, unit: UNIT.latency, state: "invalid", reason: "Reading is not a finite number" };
  }
  if (ops <= 0) return unavailable("latency", "No I/O this second");
  const weighted = (s.r_iops > 0 ? s.r_avg * s.r_iops : 0) + (s.w_iops > 0 ? s.w_avg * s.w_iops : 0);
  return reading("latency", weighted / ops, opts);
}

/**
 * Increase of a monotone counter between two polls. A counter that went backwards (restart, wrap, bad read) is
 * `invalid`, unlike health.ts delta() which returns 0 for it.
 */
export function counterDelta(signal: Signal, prev: number | null | undefined, cur: number | null | undefined): Reading {
  if (prev == null || cur == null) return unavailable(signal);
  if (!Number.isFinite(prev) || !Number.isFinite(cur)) return { value: null, unit: UNIT[signal], state: "invalid", reason: "Counter is not a finite number" };
  if (cur < prev) return { value: null, unit: UNIT[signal], state: "invalid", reason: "Counter went backwards" };
  return { value: cur - prev, unit: UNIT[signal], state: "ok" };
}

// ---------------------------------------------------------------------------------------------------------------
// Capability map: which signals each kind of drive view declares. Meters render only for declared signals.
// ---------------------------------------------------------------------------------------------------------------

export type DriveKind = "physical" | "aggregate" | "virtual" | "linux";

/**
 * Conservative first version. "physical" is what DiskFrame carries on Windows. "errors" is in no list yet: no collector
 * reports an error counter, so it stays absent rather than showing a placeholder (a later collector adds it here).
 * The "virtual" and "linux" entries are limited to what the existing collectors are known to supply (byte and
 * operation rates); widen them only after checking the collectors.
 */
const CAPABILITIES: Record<DriveKind, Signal[]> = {
  physical: ["temp", "wear", "spare", "busy", "throughput", "iops", "latency", "queue"],
  aggregate: ["temp", "wear", "spare", "busy", "throughput", "iops", "latency", "queue"],
  // Virtual drives (RAM disk, mounted image, network drive): only byte rates, from the volume's file events.
  virtual: ["throughput"],
  // Linux (/proc/diskstats via linux_disk_snapshot): byte and operation rates, and in_flight as the queue depth.
  linux: ["throughput", "iops", "queue"],
};

export const signalsFor = (kind: DriveKind): Signal[] => CAPABILITIES[kind].slice();
export const supports = (kind: DriveKind, signal: Signal): boolean => CAPABILITIES[kind].includes(signal);

/** Signals to draw for a drive kind, health group first, then activity. */
export function meterLayout(kind: DriveKind): { health: Signal[]; activity: Signal[] } {
  const has = (s: Signal) => supports(kind, s);
  return { health: HEALTH_SIGNALS.filter(has), activity: ACTIVITY_SIGNALS.filter(has) };
}

// ---------------------------------------------------------------------------------------------------------------
// Aggregate drives: how member readings combine.
// ---------------------------------------------------------------------------------------------------------------

type Rule = "sum" | "max" | "min" | "mean";
const AGGREGATE_RULE: Record<Signal, Rule> = { throughput: "sum", iops: "sum", queue: "sum", temp: "max", latency: "max", wear: "max", errors: "sum", busy: "mean", spare: "min" };

export interface AggregateReading extends Reading {
  /** Members that contributed an ok reading, and members in total. */
  used: number;
  total: number;
}

/**
 * Combine member readings. Only ok readings count; partial coverage is reported in used/total. When no member is ok but some are
 * stale, the combined reading is stale (computed from the stale values, never shown as current). No usable member = unavailable.
 */
export function aggregate(signal: Signal, members: Reading[]): AggregateReading {
  const total = members.length;
  const okMembers = members.filter((m) => m.state === "ok" && m.value != null);
  const staleMembers = members.filter((m) => m.state === "stale" && m.value != null);
  const useStale = okMembers.length === 0 && staleMembers.length > 0;
  const ok = (useStale ? staleMembers : okMembers).map((m) => m.value as number);
  const unit = UNIT[signal];
  if (ok.length === 0) {
    const anyInvalid = members.some((m) => m.state === "invalid");
    return { value: null, unit, state: anyInvalid ? "invalid" : "unavailable", reason: anyInvalid ? "No valid member reading" : "No member reports this signal", used: 0, total };
  }
  const rule = AGGREGATE_RULE[signal];
  const value: number = rule === "sum" ? ok.reduce((a, b) => a + b, 0) : rule === "max" ? Math.max(...ok) : rule === "min" ? Math.min(...ok) : ok.reduce((a, b) => a + b, 0) / ok.length;
  const combined = reading(signal, value);
  if (combined.state !== "ok") return { ...combined, used: 0, total };
  const partial = ok.length < total;
  if (useStale) return { ...combined, state: "stale", reason: staleMembers[0].reason, used: 0, total };
  return { ...combined, reason: partial ? `${ok.length} of ${total} members reporting` : undefined, used: ok.length, total };
}

/** Text for screen readers and tooltips: the value with its unit, or the state and reason. */
export function readingText(r: Reading, label: string): string {
  if (r.state === "ok" && r.value != null) return `${label}: ${r.value}${r.unit ? " " + r.unit : ""}`;
  if (r.state === "stale" && r.value != null) return `${label}: ${r.value}${r.unit ? " " + r.unit : ""} (stale)`;
  return `${label}: ${r.state}${r.reason ? ` (${r.reason})` : ""}`;
}

// ---------------------------------------------------------------------------------------------------------------
// Meter inputs: what DriveMeters draws, built per kind of drive view.
// ---------------------------------------------------------------------------------------------------------------

export interface MeterInput {
  readings: Partial<Record<Signal, Reading>>;
  /** Full-scale value of the bar per signal. Percent signals (temp, wear, spare, busy) default to 100; others without a scale draw no bar. */
  scale?: Partial<Record<Signal, number>>;
  /** Read and write parts of throughput and IOPS, drawn as two labelled segments. */
  split?: Partial<Record<"throughput" | "iops", [number, number]>>;
}

const peak = (xs: number[]): number => Math.max(1, ...xs.filter((v) => Number.isFinite(v)));
const finite = (n: number) => (Number.isFinite(n) ? n : 0);

/**
 * One physical disk (Windows DiskFrame). `ageMs` is the time since the newest frame arrived; left out (replay), nothing is
 * ever stale. Activity signals go stale after STALE_ACTIVITY_MS, health after STALE_HEALTH_MS.
 */
export function physicalInput(d: DiskFrame, ageMs?: number): MeterInput {
  const act: ReadingOpts | undefined = ageMs == null ? undefined : { ageMs, staleAfterMs: STALE_ACTIVITY_MS };
  const hlt: ReadingOpts | undefined = ageMs == null ? undefined : { ageMs, staleAfterMs: STALE_HEALTH_MS };
  const s = d.now;
  const h = d.hist;
  const sec = { ...s, busy: d.busy };
  return {
    readings: {
      temp: tempReading(d.health, hlt),
      wear: wearReading(d.health, hlt),
      spare: spareReading(d.health, hlt),
      busy: busyReading(sec, act),
      throughput: throughputReading(s, act),
      iops: iopsReading(s, act),
      latency: latencyReading(s, act),
      queue: queueReading(s, act),
    },
    scale: {
      throughput: peak(h.map((x) => x.r_bps + x.w_bps)),
      iops: peak(h.map((x) => x.r_iops + x.w_iops)),
      latency: peak(h.map((x) => Math.max(x.r_avg, x.w_avg))),
      queue: peak(h.map((x) => x.qd_peak)),
    },
    split: { throughput: [finite(s.r_bps), finite(s.w_bps)], iops: [finite(s.r_iops), finite(s.w_iops)] },
  };
}

/**
 * All physical drives together: each signal combines the members' readings with the aggregate rules (throughput, IOPS and
 * queue depth summed; temperature, latency and wear: the worst member; busy: the mean; spare: the lowest). Members whose
 * reading is not ok are left out and the meter says how many reported.
 */
export function aggregateInput(disks: DiskFrame[], ageMs?: number): MeterInput {
  // An arrow function on purpose: handing physicalInput straight to map would pass each disk's index in as its age.
  const parts = disks.map((d) => physicalInput(d, ageMs));
  const readings: Partial<Record<Signal, Reading>> = {};
  for (const sg of signalsFor("aggregate")) readings[sg] = aggregate(sg, parts.map((p) => p.readings[sg] ?? unavailable(sg)));
  const sum = (sg: Signal) => parts.reduce((a, p) => a + (p.scale?.[sg] ?? 0), 0);
  // The split follows the members the combined value was computed from: the ok ones, or the stale ones when none is ok.
  const splitOf = (sg: "throughput" | "iops"): [number, number] =>
    parts.reduce<[number, number]>((a, p) => (p.readings[sg]?.state === (parts.some((q) => q.readings[sg]?.state === "ok") ? "ok" : "stale") && p.split?.[sg] ? [a[0] + p.split[sg][0], a[1] + p.split[sg][1]] : a), [0, 0]);
  return {
    readings,
    scale: { throughput: Math.max(1, sum("throughput")), iops: Math.max(1, sum("iops")), queue: Math.max(1, sum("queue")), latency: Math.max(1, ...parts.map((p) => p.scale?.latency ?? 0)) },
    split: { throughput: splitOf("throughput"), iops: splitOf("iops") },
  };
}

/** A virtual drive (RAM disk, mounted image, network drive): only the byte rates its file events supply. */
export function volumeInput(v: { now: { r: number; w: number }; hist: { r: number[]; w: number[] } }, ageMs?: number): MeterInput {
  const n = Math.max(v.hist.r.length, v.hist.w.length);
  const total = Array.from({ length: n }, (_, i) => (v.hist.r[i] ?? 0) + (v.hist.w[i] ?? 0));
  const age: ReadingOpts | undefined = ageMs == null ? undefined : { ageMs, staleAfterMs: STALE_ACTIVITY_MS };
  return {
    readings: { throughput: reading("throughput", v.now.r + v.now.w, age) },
    scale: { throughput: peak(total) },
    split: { throughput: [finite(v.now.r), finite(v.now.w)] },
  };
}

/**
 * One Linux device from /proc/diskstats. `rates` is null when the previous snapshot is missing or unusable (first poll,
 * counter reset, device change): those meters are unavailable, not zero. in_flight is the queue depth at the poll.
 */
export function linuxInput(rates: { reads: number; writes: number; readBytes: number; writeBytes: number } | null, inFlight: number, ageMs?: number): MeterInput {
  const why = "No usable previous sample yet";
  const age: ReadingOpts | undefined = ageMs == null ? undefined : { ageMs, staleAfterMs: STALE_LINUX_MS };
  return {
    readings: {
      throughput: rates ? reading("throughput", rates.readBytes + rates.writeBytes, age) : unavailable("throughput", why),
      iops: rates ? reading("iops", rates.reads + rates.writes, age) : unavailable("iops", why),
      queue: Number.isSafeInteger(inFlight) ? reading("queue", inFlight, age) : { value: null, unit: "", state: "invalid", reason: "In-flight count is not a whole number" },
    },
    split: rates ? { throughput: [finite(rates.readBytes), finite(rates.writeBytes)], iops: [finite(rates.reads), finite(rates.writes)] } : undefined,
  };
}

// ---------------------------------------------------------------------------------------------------------------
// Scatter plot: which vertical signal the reader picked, and whether the samples support it.
// ---------------------------------------------------------------------------------------------------------------

export type ScatterSignal = "queue" | "latency" | "busy" | "iops";
export const SCATTER_SIGNALS: ScatterSignal[] = ["queue", "latency", "busy", "iops"];
export const SCATTER_LABEL: Record<ScatterSignal, string> = { queue: "Queue depth", latency: "Latency", busy: "Busy time", iops: "IOPS" };

/** A signal needs at least this many valid seconds before the plot offers it. */
export const SCATTER_MIN_POINTS = 2;

const SCATTER_READER: Record<ScatterSignal, (s: SecLike) => Reading> = {
  queue: (s) => queueReading(s),
  latency: (s) => latencyReading(s),
  busy: (s) => busyReading(s),
  iops: (s) => iopsReading(s),
};

export interface ScatterPoint {
  x: number;
  y: number;
  /** Index of the source row, so the caller can colour or label the dot. */
  i: number;
}

export interface ScatterData {
  /** The signal on the vertical axis and the one on the horizontal axis. */
  y: ScatterSignal;
  x: ScatterSignal;
  points: ScatterPoint[];
  /** Seconds left out because either value was unavailable or invalid (an idle second has no latency). */
  excluded: number;
}

/** The horizontal signal: IOPS, except when IOPS is the vertical one, then queue depth (a signal never plots against itself). */
export const scatterX = (y: ScatterSignal): ScatterSignal => (y === "iops" ? "queue" : "iops");

/** Points for one vertical signal against its default horizontal signal. */
export function scatterData(rows: SecLike[], y: ScatterSignal): ScatterData {
  return scatterPair(rows, y, scatterX(y));
}

/**
 * The drive view's scatter grid: each pair once, never the same pair transposed. Latency vs queue depth is the
 * queueing knee: where more outstanding requests stop adding IOPS and only add wait.
 */
export const SCATTER_PAIRS: { y: ScatterSignal; x: ScatterSignal }[] = [
  { y: "queue", x: "iops" },
  { y: "latency", x: "iops" },
  { y: "busy", x: "iops" },
  { y: "latency", x: "queue" },
];

/** Points for any vertical/horizontal pair. A second is used only when both of its readings are ok. */
export function scatterPair(rows: SecLike[], y: ScatterSignal, x: ScatterSignal): ScatterData {
  const points: ScatterPoint[] = [];
  let excluded = 0;
  rows.forEach((s, i) => {
    const ry = SCATTER_READER[y](s);
    const rx = SCATTER_READER[x](s);
    if (ry.state === "ok" && rx.state === "ok" && ry.value != null && rx.value != null) points.push({ x: rx.value, y: ry.value, i });
    else excluded += 1;
  });
  return { y, x, points, excluded };
}

export interface ScatterSupport {
  ok: boolean;
  /** Valid seconds for this signal as the vertical axis. */
  valid: number;
  /** Why it is disabled (shown as the option's tooltip). */
  why?: string;
}

export function scatterSupport(rows: SecLike[]): Record<ScatterSignal, ScatterSupport> {
  const out = {} as Record<ScatterSignal, ScatterSupport>;
  for (const sg of SCATTER_SIGNALS) {
    const valid = scatterData(rows, sg).points.length;
    out[sg] = valid >= SCATTER_MIN_POINTS ? { ok: true, valid } : { ok: false, valid, why: `${SCATTER_LABEL[sg]} needs at least ${SCATTER_MIN_POINTS} valid seconds with ${SCATTER_LABEL[scatterX(sg)]}; this drive has ${valid}` };
  }
  return out;
}

/** Order tried when the chosen signal is not supported. */
const SCATTER_FALLBACK: ScatterSignal[] = ["latency", "iops", "queue", "busy"];

/**
 * The signal to draw. The reader's pick when its samples support it; otherwise the first supported fallback, with a
 * notice saying the choice was reset. null signal = no signal has enough samples (draw nothing, say why).
 */
export function resolveScatterSignal(selected: ScatterSignal, support: Record<ScatterSignal, ScatterSupport>): { signal: ScatterSignal | null; notice?: string } {
  if (support[selected].ok) return { signal: selected };
  const next = SCATTER_FALLBACK.find((sg) => support[sg].ok);
  if (!next) return { signal: null, notice: "Not enough valid seconds for any signal yet" };
  return { signal: next, notice: `${SCATTER_LABEL[selected]} is not available for this drive; showing ${SCATTER_LABEL[next]}` };
}
