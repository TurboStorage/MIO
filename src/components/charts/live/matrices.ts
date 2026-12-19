// Data prep for the matrix views: Spearman correlation between per-second metrics (pairwise complete, gaps counted),
// the QD x request-size matrix of medians from recorded seconds, and one-line takeaway captions computed from the data.
// Pure. No value is filled in for a missing reading: a pair or cell without enough data is reported as empty with its n.
import type { Sample } from "../../../bench";
import { dirLatency, latencyUs, qdAvg, totalIops, isPos, isNonNeg } from "./series";
import { median } from "../../../median";

export interface MetricSeries {
  key: string;
  label: string;
  /** One value per second, null where the reading is missing. */
  values: (number | null)[];
}

/** The per-second metrics the matrices use. CPU is not listed: no live per-second CPU series exists (see report). */
export function metricSeries(rows: readonly Sample[]): MetricSeries[] {
  const mk = (key: string, label: string, f: (r: Sample) => number | null): MetricSeries => ({ key, label, values: rows.map(f) });
  return [
    mk("iops", "IOPS", totalIops),
    mk("mbps", "MB/s", (r) => (isNonNeg(r.r_bps) && isNonNeg(r.w_bps) ? (r.r_bps + r.w_bps) / 1e6 : null)),
    mk("qd", "Queue depth", qdAvg),
    mk("p50", "Latency p50", (r) => {
      const a = dirLatency(r, "r", "p50");
      const b = dirLatency(r, "w", "p50");
      return a != null && b != null ? Math.min(a, b) : (a ?? b);
    }),
    mk("p99", "Latency p99", (r) => {
      const a = dirLatency(r, "r", "p99");
      const b = dirLatency(r, "w", "p99");
      return a != null && b != null ? Math.max(a, b) : (a ?? b);
    }),
    mk("size", "Request size", (r) => (isPos(r.size_avg) ? r.size_avg : null)),
    mk("busy", "Busy %", (r) => (isNonNeg(r.busy) && r.busy <= 100 ? r.busy : null)),
    mk("avg", "Mean latency", latencyUs),
  ];
}

/** Average rank with ties (1-based), same length as the input. */
export function ranks(v: number[]): number[] {
  const idx = v.map((_, i) => i).sort((a, b) => v[a] - v[b]);
  const out = new Array<number>(v.length);
  let i = 0;
  while (i < idx.length) {
    let j = i;
    while (j + 1 < idx.length && v[idx[j + 1]] === v[idx[i]]) j++;
    const avg = (i + j) / 2 + 1;
    for (let k = i; k <= j; k++) out[idx[k]] = avg;
    i = j + 1;
  }
  return out;
}

export function pearson(x: number[], y: number[]): number | null {
  const n = x.length;
  if (n < 3) return null;
  const mx = x.reduce((a, b) => a + b, 0) / n;
  const my = y.reduce((a, b) => a + b, 0) / n;
  let sxy = 0;
  let sxx = 0;
  let syy = 0;
  for (let i = 0; i < n; i++) {
    sxy += (x[i] - mx) * (y[i] - my);
    sxx += (x[i] - mx) ** 2;
    syy += (y[i] - my) ** 2;
  }
  if (sxx === 0 || syy === 0) return null;
  return sxy / Math.sqrt(sxx * syy);
}

export interface CorrCell {
  /** Spearman rho, or null when fewer than 3 complete pairs or a metric is constant. */
  rho: number | null;
  /** Complete pairs used. */
  n: number;
  /** Seconds dropped because one of the two readings was missing. */
  excluded: number;
}

/** Spearman correlation matrix. Each cell uses only the seconds where both metrics have a value. */
export function correlationMatrix(metrics: MetricSeries[]): CorrCell[][] {
  return metrics.map((a) =>
    metrics.map((b) => {
      const xs: number[] = [];
      const ys: number[] = [];
      let excluded = 0;
      for (let i = 0; i < a.values.length; i++) {
        const x = a.values[i];
        const y = b.values[i];
        if (x == null || y == null) {
          excluded++;
          continue;
        }
        xs.push(x);
        ys.push(y);
      }
      const rho = a === b && xs.length >= 3 ? 1 : pearson(ranks(xs), ranks(ys));
      return { rho, n: xs.length, excluded };
    }),
  );
}

export const QD_BINS: { label: string; lo: number; hi: number }[] = [
  { label: "1", lo: 0.5, hi: 1.5 },
  { label: "2-3", lo: 1.5, hi: 3.5 },
  { label: "4-7", lo: 3.5, hi: 7.5 },
  { label: "8-15", lo: 7.5, hi: 15.5 },
  { label: "16-31", lo: 15.5, hi: 31.5 },
  { label: "32-63", lo: 31.5, hi: 63.5 },
  { label: "64+", lo: 63.5, hi: Infinity },
];
export const SIZE_MATRIX_BINS: { label: string; lo: number; hi: number }[] = [
  { label: "<=4 KB", lo: 0, hi: 4096 },
  { label: "8-16 KB", lo: 4096, hi: 16384 },
  { label: "32-64 KB", lo: 16384, hi: 65536 },
  { label: "128-256 KB", lo: 65536, hi: 262144 },
  { label: "512 KB-1 MB", lo: 262144, hi: 1048576 },
  { label: ">1 MB", lo: 1048576, hi: Infinity },
];

export type MatrixMetric = "iops" | "mbps";
export interface MatrixCell {
  /** Median of the chosen metric over the seconds in the cell; null when the cell has no seconds. */
  median: number | null;
  n: number;
}

/**
 * QD (rows) x request size (columns) matrix of medians from recorded seconds. Bin by the second's qd_avg and size_avg.
 * IOPS = reads + writes; MB/s = (r_bps + w_bps) / 1e6. A second missing either field is not counted.
 */
export function qdSizeMatrix(rows: readonly Sample[], metric: MatrixMetric): MatrixCell[][] {
  const buckets: number[][][] = QD_BINS.map(() => SIZE_MATRIX_BINS.map(() => [] as number[]));
  for (const r of rows) {
    const qd = qdAvg(r);
    const size = isPos(r.size_avg) ? r.size_avg : null;
    const v = metric === "iops" ? totalIops(r) : isNonNeg(r.r_bps) && isNonNeg(r.w_bps) ? (r.r_bps + r.w_bps) / 1e6 : null;
    if (qd == null || size == null || v == null) continue;
    const qi = QD_BINS.findIndex((b) => qd >= b.lo && qd < b.hi);
    const si = SIZE_MATRIX_BINS.findIndex((b) => size > b.lo && size <= b.hi);
    if (qi < 0 || si < 0) continue;
    buckets[qi][si].push(v);
  }
  return buckets.map((row) =>
    row.map((vals) => ({ median: vals.length ? median(vals) : null, n: vals.length })),
  );
}

export { median };

/**
 * One-line caption for the QD view: how p99 changed between seconds at QD <= 8 and at QD >= 32 (medians of the
 * seconds that have a p99). Null when either side has fewer than `minN` seconds: no caption rather than a guess.
 */
export function p99VsQdCaption(rows: readonly Sample[], minN = 5): string | null {
  const low: number[] = [];
  const high: number[] = [];
  for (const r of rows) {
    const qd = qdAvg(r);
    const p99 = Math.max(...[dirLatency(r, "r", "p99"), dirLatency(r, "w", "p99")].map((x) => x ?? 0));
    if (qd == null || !(p99 > 0)) continue;
    if (qd <= 8) low.push(p99);
    else if (qd >= 32) high.push(p99);
  }
  if (low.length < minN || high.length < minN) return null;
  const ratio = median(high) / median(low);
  const dir = ratio >= 1 ? "rose" : "fell";
  return `p99 ${dir} ${(ratio >= 1 ? ratio : 1 / ratio).toFixed(1)}x from QD 8 or less (median ${Math.round(median(low))} µs, n=${low.length}) to QD 32 or more (median ${Math.round(median(high))} µs, n=${high.length})`;
}
