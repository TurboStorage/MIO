// Pure builders (no DOM) for the charts on one result (PLAN-result-charts.md, "Charts on one result": tail exceedance,
// percentile ladder, worker CPU heatmap, pass-to-pass gap, queue check). Each returns what the chart draws, the I/O
// count behind it and its warnings. The shared math (tailCurve, percentileFromHist, LADDER, minIosFor, rowIos) comes
// from ./contracts and is never re-implemented here.
import type { BenchResult } from "../types";
import { LADDER, minIosFor, percentileFromHist, rowIos, tailCurve } from "./contracts";
import { median } from "../median";

const finite = (v: unknown): v is number => typeof v === "number" && Number.isFinite(v);
const n0 = (v: number) => Math.round(v).toLocaleString("en-US");

export { median };

/** A row's label with its position, so two rows with one name stay apart. */
const rowName = (r: BenchResult, i: number) => r.name || `test ${i + 1}`;

/* ------------------------------------------------------------------ a. tail exceedance */

export interface TailMarker {
  label: string;
  p: number;
  us: number;
  /** I/Os the row has; the marker is not trustworthy when fewer than `needed`. */
  ios: number;
  needed: number;
  tooFew: boolean;
}
export interface TailRow {
  name: string;
  ios: number;
  /** x = latency µs (bucket upper edge), share = fraction of I/Os slower than x. Share 0 ends the curve and is kept (the chart drops it on a log axis). */
  points: { us: number; share: number }[];
  markers: TailMarker[];
}
export interface TailView {
  rows: TailRow[];
  /** The tail zone starts at the lowest p99 over the drawn rows (null when no row has one). */
  zoneFromUs: number | null;
  skipped: { name: string; reason: string }[];
  warnings: string[];
}
/** The three marker percentiles: label, p, and the result row field they read. */
export const TAIL_MARKS: { label: string; p: number; field: "p99_us" | "p999_us" | "p99999_us" }[] = [
  { label: "p99", p: 99, field: "p99_us" },
  { label: "p99.9", p: 99.9, field: "p999_us" },
  { label: "p99.999", p: 99.999, field: "p99999_us" },
];

export function buildTail(results: readonly BenchResult[]): TailView {
  const rows: TailRow[] = [];
  const skipped: { name: string; reason: string }[] = [];
  const warnings: string[] = [];
  results.forEach((r, i) => {
    const name = rowName(r, i);
    const points = r.hist && r.hist.length ? tailCurve(r.hist) : [];
    if (!points.length) {
      skipped.push({ name, reason: "no latency histogram" });
      return;
    }
    const ios = rowIos(r);
    const markers: TailMarker[] = [];
    for (const m of TAIL_MARKS) {
      const saved = r[m.field];
      const us = finite(saved) && saved > 0 ? saved : percentileFromHist(r.hist, m.p);
      if (us == null || !(us > 0)) continue;
      const needed = minIosFor(m.p);
      const tooFew = ios < needed || !!r.too_few_ios?.includes(m.label);
      markers.push({ label: m.label, p: m.p, us, ios, needed, tooFew });
      if (tooFew) warnings.push(`${name}: ${m.label} rests on ${n0(ios)} I/Os; ${n0(needed)} are needed for it to mean anything.`);
    }
    rows.push({ name, ios, points, markers });
  });
  const p99s = rows.map((r) => r.markers.find((m) => m.label === "p99")?.us).filter(finite);
  return { rows, zoneFromUs: p99s.length ? Math.min(...p99s) : null, skipped, warnings };
}

/* ------------------------------------------------------------------ b. percentile ladder */

export interface LadderRung {
  label: string;
  p: number;
  /** null when the row saved no value (0 or absent). */
  us: number | null;
  ios: number;
  needed: number;
  tooFew: boolean;
}
export interface LadderRow {
  name: string;
  ios: number;
  rungs: LadderRung[];
}
export interface LadderView {
  rows: LadderRow[];
  warnings: string[];
}
export function buildLadder(results: readonly BenchResult[]): LadderView {
  const rows: LadderRow[] = [];
  const warnings: string[] = [];
  results.forEach((r, i) => {
    const name = rowName(r, i);
    const ios = rowIos(r);
    const flagged = new Set(r.too_few_ios ?? []);
    const rungs: LadderRung[] = LADDER.map((l) => {
      const v = r[l.field];
      const needed = minIosFor(l.p);
      return { label: l.label, p: l.p, us: finite(v) && v > 0 ? v : null, ios, needed, tooFew: ios < needed || flagged.has(l.label) };
    });
    const bad = rungs.filter((g) => g.tooFew && g.us != null).map((g) => g.label);
    if (bad.length) warnings.push(`${name}: too few I/Os (${n0(ios)}) for ${bad.join(", ")}.`);
    rows.push({ name, ios, rungs });
  });
  return { rows, warnings };
}

/* ------------------------------------------------------------------ c. worker CPU heatmap */

export interface HeatRow {
  label: string;
  kind: "test" | "pass";
  /** One value per worker (CPU %, 100 = one core); null where this row has fewer workers. */
  values: (number | null)[];
  ios: number;
  warmup?: boolean;
}
export interface HeatView {
  rows: HeatRow[];
  cols: number;
  max: number;
  skipped: { name: string; reason: string }[];
  warnings: string[];
}
export function buildCpuHeat(results: readonly BenchResult[], opts: { perPass?: boolean } = {}): HeatView {
  const rows: HeatRow[] = [];
  const skipped: { name: string; reason: string }[] = [];
  const warnings: string[] = [];
  results.forEach((r, i) => {
    const name = rowName(r, i);
    const cpu = (r.workers ?? []).map((w) => (finite(w.cpu_pct) ? w.cpu_pct : null));
    if (!cpu.some((v) => v != null)) {
      skipped.push({ name, reason: "no worker CPU saved" });
      return;
    }
    rows.push({ label: name, kind: "test", values: cpu, ios: rowIos(r) });
    if (opts.perPass) {
      (r.pass_detail ?? []).forEach((p, k) => {
        const pc = (p.workers ?? []).map((w) => (finite(w.cpu_pct) ? w.cpu_pct : null));
        if (!pc.some((v) => v != null)) return;
        rows.push({ label: `${name} · ${p.warmup ? "warm-up" : `pass ${k + 1}`}`, kind: "pass", values: pc, ios: (p.ops_r ?? 0) + (p.ops_w ?? 0), warmup: p.warmup });
      });
    }
  });
  const cols = rows.reduce((m, r) => Math.max(m, r.values.length), 0);
  const all = rows.flatMap((r) => r.values).filter(finite);
  const max = all.length ? Math.max(...all) : 0;
  if (rows.some((r) => r.values.some((v) => v != null && v >= 95))) warnings.push("A worker is at or near 100% of one core: the host, not the drive, may be the limit for that row.");
  return { rows, cols, max, skipped, warnings };
}

/* ------------------------------------------------------------------ d. pass-to-pass gap */

export interface PassGapPoint {
  /** 1-based, counting measured passes only. */
  pass: number;
  value: number;
  /** Percent above (+) or below (-) the row median. */
  deltaPct: number;
  outside: boolean;
}
export interface PassGapRow {
  name: string;
  metric: "mbps" | "iops";
  median: number;
  points: PassGapPoint[];
  flagged: number;
  /** I/Os of the whole row (all passes). */
  ios: number;
}
export interface PassGapView {
  rows: PassGapRow[];
  bandPct: number;
  warnings: string[];
}
/** Each value against the median of the values: percent off, and whether it is outside ±bandPct. Pure. */
export function passGap(values: readonly number[], bandPct = 5): { median: number; points: PassGapPoint[] } {
  const med = median(values);
  const points = values.map((v, i) => {
    const deltaPct = med > 0 ? (v / med - 1) * 100 : 0;
    return { pass: i + 1, value: v, deltaPct, outside: Math.abs(deltaPct) > bandPct + 1e-9 };
  });
  return { median: med, points };
}
export function buildPassGap(results: readonly BenchResult[], bandPct = 5): PassGapView {
  const rows: PassGapRow[] = [];
  const warnings: string[] = [];
  results.forEach((r, i) => {
    const name = rowName(r, i);
    const ios = rowIos(r);
    const add = (metric: "mbps" | "iops", vals: number[]) => {
      if (vals.length < 2) return;
      const g = passGap(vals, bandPct);
      const flagged = g.points.filter((p) => p.outside).length;
      rows.push({ name, metric, median: g.median, points: g.points, flagged, ios });
      if (flagged) warnings.push(`${name}: ${flagged} of ${vals.length} passes are more than ${bandPct}% from the median ${metric === "mbps" ? "throughput" : "IOPS"}.`);
    };
    add("mbps", (r.pass_mbps ?? []).filter(finite));
    add("iops", (r.pass_detail ?? []).filter((p) => !p.warmup && finite(p.iops)).map((p) => p.iops));
  });
  if (!rows.length && results.length) warnings.push("No test has two or more measured passes, so there is no pass-to-pass gap to draw.");
  return { rows, bandPct, warnings };
}

/* ------------------------------------------------------------------ e. queue check (Little's law) */

/** Little's law: average requests in flight = completions per second × average latency in seconds. */
export const littleInflight = (iops: number, latAvgUs: number) => (iops * latAvgUs) / 1e6;
/** A second counts as host-limited when fewer than 90% of the requested I/Os were in flight. */
export const HOST_LIMITED_BELOW = 0.9;

export interface QueueSecond {
  s: number;
  inflight: number;
  ratio: number;
  hostLimited: boolean;
}
export interface QueueRow {
  name: string;
  /** qd × threads asked for. */
  requested: number;
  iops: number;
  latAvgUs: number;
  /** IOPS × average latency (s). */
  little: number;
  /** little / requested. */
  ratio: number;
  /** The engine's own achieved figure (row qd_device, else the sum over workers), null when not saved. */
  reported: number | null;
  hostLimited: boolean;
  perSecond: QueueSecond[];
  hostLimitedSeconds: number;
  ios: number;
  notes: string[];
}
export interface QueueView {
  rows: QueueRow[];
  skipped: { name: string; reason: string }[];
  warnings: string[];
}
/** In-flight over one second of per-second latency: completions per second × mean latency. */
export function secondInflight(l: { ops: number; mean_us: number; span_s?: number }): number {
  const span = l.span_s && l.span_s > 0 ? l.span_s : 1;
  return littleInflight(l.ops / span, l.mean_us);
}
export function buildQueue(results: readonly BenchResult[]): QueueView {
  const rows: QueueRow[] = [];
  const skipped: { name: string; reason: string }[] = [];
  const warnings: string[] = [];
  results.forEach((r, i) => {
    const name = rowName(r, i);
    const requested = r.total_oio && r.total_oio > 0 ? r.total_oio : r.qd * r.threads;
    if (!(requested > 0) || !(r.iops > 0) || !(r.lat_avg_us > 0)) {
      skipped.push({ name, reason: "no IOPS, average latency or requested queue depth" });
      return;
    }
    const little = littleInflight(r.iops, r.lat_avg_us);
    const ratio = little / requested;
    const wSum = (r.workers ?? []).reduce((s, w) => s + (finite(w.qd_device) ? w.qd_device : 0), 0);
    const reported = finite(r.qd_device) ? r.qd_device : (r.workers ?? []).some((w) => finite(w.qd_device)) ? wSum : null;
    const perSecond: QueueSecond[] = (r.lat_per_s ?? [])
      .filter((l) => l.ops > 0 && l.mean_us > 0)
      .map((l) => {
        const inflight = secondInflight(l);
        const rt = inflight / requested;
        return { s: l.s, inflight, ratio: rt, hostLimited: rt < HOST_LIMITED_BELOW };
      });
    const notes: string[] = [];
    if (reported != null && Math.abs(reported - little) > 0.1 * Math.max(little, 1e-9)) notes.push(`the engine reports ${reported.toFixed(1)} in flight, Little's law gives ${little.toFixed(1)}`);
    if (r.flags?.includes("passthrough_windows_serialized")) notes.push("Windows pass-through serializes requests: in flight below the request is the path, not only the host");
    if (!perSecond.length) notes.push("no per-second latency saved: whole-row figure only");
    const hostLimitedSeconds = perSecond.filter((p) => p.hostLimited).length;
    const hostLimited = ratio < HOST_LIMITED_BELOW;
    if (hostLimited) warnings.push(`${name}: ${little.toFixed(1)} in flight of ${requested} requested (${(ratio * 100).toFixed(0)}%): host-limited.`);
    rows.push({ name, requested, iops: r.iops, latAvgUs: r.lat_avg_us, little, ratio, reported, hostLimited, perSecond, hostLimitedSeconds, ios: rowIos(r), notes });
  });
  return { rows, skipped, warnings };
}

/* ------------------------------------------------------------------ axis and colour helpers for the charts (pure) */

/** Percentile on the ladder's x axis: each step is one more nine, -log10(1 - p). */
export const nines = (p: number) => -Math.log10(1 - p / 100);

/** Every rung the ladder labels. p90 has no saved rung (LADDER has none): it is a tick only. */
export const LADDER_AXIS: { label: string; p: number; rung: boolean }[] = [
  { label: "p50", p: 50, rung: true },
  { label: "p90", p: 90, rung: false },
  { label: "p95", p: 95, rung: true },
  { label: "p99", p: 99, rung: true },
  { label: "p99.9", p: 99.9, rung: true },
  { label: "p99.99", p: 99.99, rung: true },
  { label: "p99.999", p: 99.999, rung: true },
  { label: "p99.9999", p: 99.9999, rung: true },
];
/** Ticks the ladder draws: rungs only. p90 has no saved value, so it gets no tick (its note stays in the axis title). */
export const ladderAxisTicks = (): { x: number; label: string }[] => LADDER_AXIS.filter((a) => a.rung).map((a) => ({ x: nines(a.p), label: a.label }));
/** Label for a ladder x position, "" when the position is not a drawn tick. */
export function ladderLabelAt(x: number): string {
  const t = LADDER_AXIS.find((a) => a.rung && Math.abs(nines(a.p) - x) < 1e-6);
  return t ? t.label : "";
}
/** Ladder plot height in px (the box, margins included): 380 - 14 top - 46 for two tick rows = 320 px of plot. */
export const LADDER_HEIGHT = 380;
export const LADDER_MIN_PLOT_PX = 320;
/** Rungs flagged "too few I/Os", per row, with the row index so the view can draw them in that row's colour. */
export function ladderFewGroups(rows: readonly LadderRow[]): { row: number; name: string; points: { x: number; y: number; label: string }[] }[] {
  return rows
    .map((r, row) => ({
      row,
      name: r.name,
      points: r.rungs.filter((g) => g.us != null && g.tooFew).map((g) => ({ x: nines(g.p), y: g.us as number, label: g.label })),
    }))
    .filter((g) => g.points.length > 0);
}

/* Axis text (AxisChart draws every tick label and axis title with these): 12 px, in the theme's text colour. */
export const AXIS_FONT_PX = 12;
export const AXIS_FONT = `${AXIS_FONT_PX}px Cascadia Mono, Consolas, monospace`;
/** Rows of tick labels so that labels in one row keep at least `minGap` px apart (greedy, in order). */
export function labelRows(xsPx: number[], minGap: number): number[] {
  const last: number[] = [];
  return xsPx.map((x) => {
    let row = 0;
    while (last[row] != null && x - last[row] < minGap) row++;
    last[row] = x;
    return row;
  });
}

/** Ticks at 1, 2 and 5 times each power of ten within [lo, hi]. */
export function logTicks125(lo: number, hi: number): number[] {
  const out: number[] = [];
  if (!(lo > 0) || !(hi >= lo)) return out;
  for (let e = Math.floor(Math.log10(lo)); e <= Math.ceil(Math.log10(hi)); e++)
    for (const m of [1, 2, 5]) {
      const v = Number((m * Math.pow(10, e)).toPrecision(12));
      if (v >= lo * (1 - 1e-9) && v <= hi * (1 + 1e-9)) out.push(v);
    }
  return out;
}

/* Worker CPU ramp: opaque, so it reads the same in both themes. Low values pale, high values deeper teal. The deep end stays mid-luminance (about 0.25), so the dark ink reaches 5:1 on every cell. */
const RAMP_LO: [number, number, number] = [186, 230, 240];
const RAMP_HI: [number, number, number] = [34, 150, 170];
const INK_DARK = "#0b1020";
const INK_LIGHT = "#ffffff";
const clamp01 = (t: number) => (Number.isFinite(t) ? Math.min(1, Math.max(0, t)) : 0);
export function cpuCellRgb(t: number): [number, number, number] {
  const u = clamp01(t);
  return [0, 1, 2].map((i) => Math.round(RAMP_LO[i] + (RAMP_HI[i] - RAMP_LO[i]) * u)) as [number, number, number];
}
export const cpuCellFill = (t: number) => {
  const [r, g, b] = cpuCellRgb(t);
  return `rgb(${r}, ${g}, ${b})`;
};
/** Dark or white ink, whichever contrasts more with the cell's fill (WCAG relative luminance). */
export function cpuCellInk(t: number): string {
  const lin = (v: number) => ((v /= 255) <= 0.03928 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4));
  const lum = (c: [number, number, number]) => 0.2126 * lin(c[0]) + 0.7152 * lin(c[1]) + 0.0722 * lin(c[2]);
  const ratio = (a: number, b: number) => (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
  const L = lum(cpuCellRgb(t));
  return ratio(L, lum([11, 16, 32])) >= ratio(L, lum([255, 255, 255])) ? INK_DARK : INK_LIGHT;
}
/** Colour stops of the legend bar, from the same ramp as the cells. */
export const cpuLegendStops = (n = 6) => Array.from({ length: n }, (_, i) => cpuCellFill(i / (n - 1)));

/** Greedy packing of labels as pixel intervals into rows: each item takes the first row where it does not touch one already placed. Items past `maxRows` are left out. Returns key -> row. */
export function packIntervals(items: { key: number; a: number; b: number }[], maxRows: number): Map<number, number> {
  const rows: [number, number][][] = [];
  const out = new Map<number, number>();
  for (const it of items) {
    for (let r = 0; r < maxRows; r++) {
      const taken = rows[r] ?? (rows[r] = []);
      if (taken.every(([a, b]) => it.b <= a || it.a >= b)) {
        taken.push([it.a, it.b]);
        out.set(it.key, r);
        break;
      }
    }
  }
  return out;
}

/** A worker column past the number of workers a row ran is "not run", never a reading of 0. */
export const isNotRunCell = (rowWorkers: number, col: number) => col >= rowWorkers;
