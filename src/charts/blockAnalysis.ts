// Block-size, queue-depth and latency analysis of one saved result: the 3D latency scatter, the per-bucket latency
// cloud, MB/s and IOPS against block size with the knee, and the block size x QD / test x latency heat maps.
// Pure data builders (no React); drawn by ../components/charts/BlockAnalysisViews.tsx. A cell or point that was never
// run stays null ("not run"), never 0. Percentiles with too few I/Os behind them are flagged with contracts.minIosFor.
import type { BenchResult } from "../types";
import { bucketMidUs, histTotal, minIosFor, rowIos } from "./contracts";
import { median } from "./oneResult";

const finite = (v: unknown): v is number => typeof v === "number" && Number.isFinite(v);
const pos = (v: unknown): v is number => finite(v) && v > 0;

/** Binary block-size name: 512, 4K, 8K ... 512K, 1M, 2M (the names the tests use). */
export const bsLabel = (b: number) => (b >= 1048576 ? `${+(b / 1048576).toPrecision(3)}M` : b >= 1024 ? `${+(b / 1024).toPrecision(3)}K` : `${b}`);
export const depthLabel = (qd: number, threads: number) => (threads > 1 ? `QD${qd}×${threads}T` : `QD${qd}`);

/**
 * Block-size axis: a log2 range that covers the sizes present (a single size gets one octave each side), with a tick at
 * every power of two in it plus each size present. Null when no size is given.
 */
export function bsAxis(sizes: readonly number[]): { min: number; max: number; ticks: number[] } | null {
  const s = sizes.filter(pos);
  if (!s.length) return null;
  let a = Math.floor(Math.log2(Math.min(...s)));
  let b = Math.ceil(Math.log2(Math.max(...s)));
  if (a === b) {
    a -= 1;
    b += 1;
  }
  const ticks = new Set<number>(s);
  for (let e = a; e <= b; e++) ticks.add(2 ** e);
  return { min: 2 ** a, max: 2 ** b, ticks: [...ticks].sort((x, y) => x - y) };
}

/** Short test name for a chart label, e.g. "SEQ1M QD8 R" (kind, block size, depth, read / write). */
export function shortTest(r: Pick<BenchResult, "seq" | "read_pct" | "bs" | "qd" | "threads">): string {
  const rw = r.read_pct >= 100 ? "R" : r.read_pct <= 0 ? "W" : `${r.read_pct}%R`;
  return `${r.seq ? "SEQ" : "RND"}${bsLabel(r.bs)} ${depthLabel(r.qd, Math.max(1, r.threads || 1))} ${rw}`;
}

/** read / write / mixed and seq / rand of one row. */
export function kindOf(r: Pick<BenchResult, "read_pct" | "seq">): string {
  const rw = r.read_pct >= 100 ? "read" : r.read_pct <= 0 ? "write" : `mix ${r.read_pct}% read`;
  return `${r.seq ? "seq" : "rand"} ${rw}`;
}

/** Sum of the workers' CPU % (100 = one full core); null when no worker CPU was saved. */
export function rowCpuPct(r: Pick<BenchResult, "workers">): number | null {
  const c = (r.workers ?? []).map((w) => w.cpu_pct).filter(finite);
  return c.length ? c.reduce((s, v) => s + v, 0) : null;
}

/* ------------------------------------------------------------------ 1. 3D latency scatter */

export const SCATTER_MARKS: { label: string; p: number; field: "p50_us" | "p99_us" | "p999_us" }[] = [
  { label: "p50", p: 50, field: "p50_us" },
  { label: "p99", p: 99, field: "p99_us" },
  { label: "p99.9", p: 99.9, field: "p999_us" },
];

export interface ScatterPoint {
  name: string;
  /** Index of the test in the results list (one column per test). */
  row: number;
  /** Short label drawn next to the dot, e.g. "SEQ1M QD8 R". */
  short: string;
  bs: number;
  /** QD x threads: the I/Os in flight the test asked for. */
  depth: number;
  us: number;
  ios: number;
  needed: number;
  tooFew: boolean;
}
export interface ScatterSeries {
  label: string;
  p: number;
  points: ScatterPoint[];
}
export interface ScatterView {
  series: ScatterSeries[];
  skipped: { name: string; reason: string }[];
}

export function buildLatencyScatter(results: readonly BenchResult[]): ScatterView {
  const skipped: { name: string; reason: string }[] = [];
  const series: ScatterSeries[] = SCATTER_MARKS.map((m) => ({ label: m.label, p: m.p, points: [] }));
  results.forEach((r, i) => {
    const name = r.name || `test ${i + 1}`;
    const ios = rowIos(r);
    if (!pos(r.bs) || !pos(r.qd)) {
      skipped.push({ name, reason: "no block size or QD" });
      return;
    }
    let any = false;
    SCATTER_MARKS.forEach((m, k) => {
      const us = r[m.field];
      if (!pos(us)) return;
      any = true;
      const needed = minIosFor(m.p);
      series[k].points.push({ name, row: i, short: shortTest(r), bs: r.bs, depth: r.qd * Math.max(1, r.threads || 1), us, ios, needed, tooFew: ios < needed });
    });
    if (!any) skipped.push({ name, reason: "no latency saved" });
  });
  return { series, skipped };
}

/* ------------------------------------------------------------------ 2. per-bucket latency cloud */

export interface CloudPoint {
  /** Bucket middle, µs. */
  us: number;
  /** Row slot (0..rows-1) on the test axis. */
  row: number;
  share: number;
  count: number;
}
/** Points grouped by how many I/Os landed in the bucket (Plot3D draws one dot size, so size is a colour class). */
export interface CloudClass {
  label: string;
  min: number;
  points: CloudPoint[];
}
export interface CloudView {
  /** `short` is the axis label; the full `name` stays in the hover text. */
  tests: { name: string; short: string; ios: number }[];
  classes: CloudClass[];
  skipped: { name: string; reason: string }[];
}
export const CLOUD_CLASSES = [
  { label: "≥ 100,000 I/Os in bucket", min: 100000 },
  { label: "1,000 – 99,999", min: 1000 },
  { label: "10 – 999", min: 10 },
  { label: "1 – 9", min: 1 },
];

export function buildLatencyCloud(results: readonly BenchResult[]): CloudView {
  const tests: { name: string; short: string; ios: number }[] = [];
  const skipped: { name: string; reason: string }[] = [];
  const classes: CloudClass[] = CLOUD_CLASSES.map((c) => ({ ...c, points: [] }));
  results.forEach((r, i) => {
    const name = r.name || `test ${i + 1}`;
    const n = r.hist ? histTotal(r.hist) : 0;
    if (!(n > 0)) {
      skipped.push({ name, reason: "no latency histogram" });
      return;
    }
    const row = tests.length;
    tests.push({ name, short: shortTest(r), ios: n });
    r.hist!.forEach((c, b) => {
      if (!(c > 0)) return;
      const cls = classes.find((k) => c >= k.min)!;
      cls.points.push({ us: bucketMidUs(b), row, share: c / n, count: c });
    });
  });
  return { tests, classes, skipped };
}

/* ------------------------------------------------------------------ 3. block-size speed */

export interface BlockRow {
  name: string;
  kind: string;
  bs: number;
  qd: number;
  threads: number;
  depth: string;
  /** MB/s, 10^6 bytes per second. */
  mbps: number;
  iops: number;
  p99: number | null;
  ios: number;
  cpuPct: number | null;
  /** MB/s per 1% of one core (worker CPU summed); null without worker CPU. */
  mbpsPerCpu: number | null;
}
export interface BlockCurve {
  /** kind + depth, e.g. "seq read · QD8". */
  key: string;
  kind: string;
  depth: string;
  /** One point per block size (median when a size ran more than once), sorted by size. */
  points: { bs: number; mbps: number; iops: number; runs: number }[];
  /** Block size after which MB/s gains less than KNEE_GAIN per doubling; null when it never flattens or < 2 sizes. */
  kneeBs: number | null;
  /** Gain per doubling for each step i -> i+1. */
  gains: number[];
}
export interface BlockView {
  rows: BlockRow[];
  curves: BlockCurve[];
  skipped: { name: string; reason: string }[];
}
export const KNEE_GAIN = 0.1;

/** Gain per doubling of block size between two points: (m2/m1)^(1/log2(b2/b1)) - 1. */
export function gainPerDoubling(b1: number, m1: number, b2: number, m2: number): number {
  const d = Math.log2(b2 / b1);
  if (!(d > 0) || !(m1 > 0)) return NaN;
  return Math.pow(m2 / m1, 1 / d) - 1;
}

/** The knee: the first size whose next step gains less than `gain` per doubling. */
export function findKnee(points: readonly { bs: number; mbps: number }[], gain = KNEE_GAIN): { kneeBs: number | null; gains: number[] } {
  const gains: number[] = [];
  let kneeBs: number | null = null;
  for (let i = 0; i + 1 < points.length; i++) {
    const g = gainPerDoubling(points[i].bs, points[i].mbps, points[i + 1].bs, points[i + 1].mbps);
    gains.push(g);
    if (kneeBs == null && Number.isFinite(g) && g < gain) kneeBs = points[i].bs;
  }
  return { kneeBs, gains };
}

export function buildBlockSpeed(results: readonly BenchResult[]): BlockView {
  const rows: BlockRow[] = [];
  const skipped: { name: string; reason: string }[] = [];
  results.forEach((r, i) => {
    const name = r.name || `test ${i + 1}`;
    if (!pos(r.bs) || !finite(r.mbps)) {
      skipped.push({ name, reason: "no block size or speed" });
      return;
    }
    const threads = Math.max(1, r.threads || 1);
    const mbps = r.mbps / 1e6;
    const cpuPct = rowCpuPct(r);
    rows.push({
      name,
      kind: kindOf(r),
      bs: r.bs,
      qd: r.qd,
      threads,
      depth: depthLabel(r.qd, threads),
      mbps,
      iops: finite(r.iops) ? r.iops : 0,
      p99: pos(r.p99_us) ? r.p99_us : null,
      ios: rowIos(r),
      cpuPct,
      mbpsPerCpu: cpuPct != null && cpuPct > 0 ? mbps / cpuPct : null,
    });
  });
  const groups = new Map<string, BlockRow[]>();
  for (const r of rows) {
    const key = `${r.kind} · ${r.depth}`;
    groups.set(key, [...(groups.get(key) ?? []), r]);
  }
  const curves: BlockCurve[] = [...groups.entries()].map(([key, rs]) => {
    const sizes = [...new Set(rs.map((r) => r.bs))].sort((a, b) => a - b);
    const points = sizes.map((bs) => {
      const at = rs.filter((r) => r.bs === bs);
      return { bs, mbps: median(at.map((r) => r.mbps)), iops: median(at.map((r) => r.iops)), runs: at.length };
    });
    return { key, kind: rs[0].kind, depth: rs[0].depth, points, ...findKnee(points) };
  });
  return { rows, curves, skipped };
}

/* ------------------------------------------------------------------ 4. heat maps */

export interface GridView {
  kind: string;
  rowLabels: string[];
  colLabels: string[];
  rowBs: number[];
  /** values[row][col]; null = not run. Several runs of one cell give their median. */
  values: (number | null)[][];
  ios: (number | null)[][];
  /** Cells that are not run, as "4K × QD8". */
  notRun: string[];
}

/** Block size x QD (x threads) grids, one per kind (seq/rand x read/write), of MB/s or p99 µs. */
export function buildBsQdGrids(results: readonly BenchResult[], metric: "mbps" | "p99"): GridView[] {
  const kinds = [...new Set(results.map(kindOf))];
  return kinds
    .map((kind) => {
      const rs = results.filter((r) => kindOf(r) === kind && pos(r.bs) && pos(r.qd));
      const sizes = [...new Set(rs.map((r) => r.bs))].sort((a, b) => a - b);
      const depthKey = (r: BenchResult) => [r.qd * Math.max(1, r.threads || 1), r.qd, Math.max(1, r.threads || 1)];
      const depths = [...new Map(rs.map((r) => [depthLabel(r.qd, Math.max(1, r.threads || 1)), depthKey(r)])).entries()].sort((a, b) => a[1][0] - b[1][0] || a[1][1] - b[1][1]);
      const values: (number | null)[][] = [];
      const ios: (number | null)[][] = [];
      const notRun: string[] = [];
      sizes.forEach((bs) => {
        const vr: (number | null)[] = [];
        const ir: (number | null)[] = [];
        depths.forEach(([dl]) => {
          const at = rs.filter((r) => r.bs === bs && depthLabel(r.qd, Math.max(1, r.threads || 1)) === dl);
          const vals = at.map((r) => (metric === "mbps" ? r.mbps / 1e6 : r.p99_us)).filter(pos);
          if (!vals.length) {
            vr.push(null);
            ir.push(null);
            notRun.push(`${bsLabel(bs)} × ${dl}`);
          } else {
            vr.push(median(vals));
            ir.push(at.reduce((s, r) => s + rowIos(r), 0));
          }
        });
        values.push(vr);
        ios.push(ir);
      });
      return { kind, rowLabels: sizes.map(bsLabel), colLabels: depths.map(([d]) => d), rowBs: sizes, values, ios, notRun };
    })
    .filter((g) => g.rowLabels.length > 0);
}

export interface HistHeatView {
  rowLabels: string[];
  ios: number[];
  /** Bucket indexes of the columns (first to last bucket any test used). */
  buckets: number[];
  colLabels: string[];
  /** Share of the row's I/Os in the bucket; null = no I/O landed there. */
  shares: (number | null)[][];
  /** log10(share) shifted so the smallest share is LOG_FLOOR and 100% is the top: the colour value. */
  logValues: (number | null)[][];
  minShare: number;
  skipped: { name: string; reason: string }[];
}
export const LOG_FLOOR = 0.05;

/** Test x latency bucket heat map of the share of I/Os per bucket, for a log colour scale. */
export function buildHistHeat(results: readonly BenchResult[], fmtUs: (v: number) => string = (v) => `${+v.toPrecision(3)}µs`): HistHeatView {
  const used = results.map((r, i) => ({ r, name: r.name || `test ${i + 1}`, n: r.hist ? histTotal(r.hist) : 0 }));
  const skipped = used.filter((u) => !(u.n > 0)).map((u) => ({ name: u.name, reason: "no latency histogram" }));
  const ok = used.filter((u) => u.n > 0);
  let lo = Infinity;
  let hi = -Infinity;
  for (const u of ok)
    u.r.hist!.forEach((c, b) => {
      if (c > 0) {
        lo = Math.min(lo, b);
        hi = Math.max(hi, b);
      }
    });
  const buckets = ok.length ? Array.from({ length: hi - lo + 1 }, (_, k) => lo + k) : [];
  const shares = ok.map((u) => buckets.map((b) => ((u.r.hist![b] ?? 0) > 0 ? u.r.hist![b] / u.n : null)));
  const all = shares.flat().filter(pos);
  const minShare = all.length ? Math.min(...all) : 1;
  const span = Math.max(1e-9, -Math.log10(minShare));
  const logValues = shares.map((row) => row.map((s) => (s == null ? null : LOG_FLOOR + (1 - LOG_FLOOR) * (1 + Math.log10(s) / span))));
  return { rowLabels: ok.map((u) => u.name), ios: ok.map((u) => u.n), buckets, colLabels: buckets.map((b) => fmtUs(bucketMidUs(b))), shares, logValues, minShare, skipped };
}

/** Undo the log colour value back to a share (for the cell text and read-out). */
export function shareFromLog(v: number, minShare: number): number {
  const span = Math.max(1e-9, -Math.log10(minShare));
  return Math.pow(10, ((v - LOG_FLOOR) / (1 - LOG_FLOOR) - 1) * span);
}
