// Shared pure helpers for the benchmark-results visualizations (no DOM, no three.js).
// Latency buckets: the Rust engine (bench/stats.rs) stores hist64 buckets at 64 per octave and reads a bucket as
// 2^((i + 0.5) / 64) microseconds. Percentiles recompute from a histogram the same way stats.rs pct() does:
// want = ceil(total * q), walk the buckets until the running count reaches want.

export const HIST64_PER_OCTAVE = 64;

/** Microseconds at the centre of a hist64 bucket (stats.rs bucket_us). */
export function hist64BucketUs(i: number): number {
  return 2 ** ((i + 0.5) / HIST64_PER_OCTAVE);
}

/** Percentile (microseconds) from a sparse hist64 [bucket, count] list; null when the histogram holds no samples. */
export function histPercentileUs(hist: [number, number][], q: number): number | null {
  let total = 0;
  for (const [, c] of hist) total += c;
  if (total <= 0) return null;
  const want = Math.max(1, Math.ceil(total * q));
  const sorted = [...hist].sort((a, b) => a[0] - b[0]);
  let run = 0;
  for (const [i, c] of sorted) {
    run += c;
    if (run >= want) return hist64BucketUs(i);
  }
  return hist64BucketUs(sorted[sorted.length - 1][0]);
}

/** The latency ladder, in order. `key` is the field on LatDetail; PooledLat has no p99999/p999999 (null = gap). */
export const LADDER: readonly { key: string; label: string; q: number }[] = [
  { key: "p50_us", label: "p50", q: 0.5 },
  { key: "p95_us", label: "p95", q: 0.95 },
  { key: "p99_us", label: "p99", q: 0.99 },
  { key: "p999_us", label: "p99.9", q: 0.999 },
  { key: "p9999_us", label: "p99.99", q: 0.9999 },
  { key: "p99999_us", label: "p99.999", q: 0.99999 },
  { key: "p999999_us", label: "p99.9999", q: 0.999999 },
];

export interface LadderPoint {
  label: string;
  q: number;
  /** Microseconds, or null when the source does not record this rung. */
  us: number | null;
}

/** Ladder of one latency record. Missing rungs stay null: a gap, never zero. */
export function ladderOf(src: Record<string, unknown> | null | undefined): LadderPoint[] {
  return LADDER.map((r) => {
    const v = src ? src[r.key] : undefined;
    return { label: r.label, q: r.q, us: typeof v === "number" && Number.isFinite(v) && v > 0 ? v : null };
  });
}

/** Human latency: "850 ns", "12.4 us", "3.20 ms", "1.5 s". Non-finite input reads "no data". */
export function fmtUs(us: number | null | undefined): string {
  if (us == null || !Number.isFinite(us)) return "no data";
  if (us < 1) return `${(us * 1000).toFixed(0)} ns`;
  if (us < 1000) return `${us < 10 ? us.toFixed(2) : us.toFixed(1)} us`;
  if (us < 1_000_000) return `${(us / 1000).toFixed(us < 10_000 ? 2 : 1)} ms`;
  return `${(us / 1_000_000).toFixed(2)} s`;
}

/** Ratio as "1.04x"; null when either side is missing or zero. */
export function fmtRatio(a: number | null | undefined, b: number | null | undefined): string | null {
  if (a == null || b == null || !(a > 0) || !(b > 0)) return null;
  return `${(b / a).toFixed(2)}x`;
}

export function log2(x: number): number {
  return Math.log(x) / Math.LN2;
}

/** Signed percent change from a to b; null when either side is unusable. */
export function pctChange(a: number | null | undefined, b: number | null | undefined): number | null {
  if (a == null || b == null || !Number.isFinite(a) || !Number.isFinite(b) || a === 0) return null;
  return ((b - a) / a) * 100;
}

/** Ordinary least squares slope of y on x (null under two finite points or zero x variance). */
export function slope(xs: number[], ys: number[]): number | null {
  const pts = xs.map((x, i) => [x, ys[i]] as const).filter(([x, y]) => Number.isFinite(x) && Number.isFinite(y));
  if (pts.length < 2) return null;
  const mx = pts.reduce((s, [x]) => s + x, 0) / pts.length;
  const my = pts.reduce((s, [, y]) => s + y, 0) / pts.length;
  let sxx = 0;
  let sxy = 0;
  for (const [x, y] of pts) {
    sxx += (x - mx) * (x - mx);
    sxy += (x - mx) * (y - my);
  }
  return sxx === 0 ? null : sxy / sxx;
}

/** Summary line for accessibility: n shown and the takeaway, both required on every chart. */
export function nLabel(n: number, unit: string): string {
  return `n = ${n} ${unit}${n === 1 ? "" : "s"}`;
}

/** Format a number for labels with a unit, or "no data" for a gap. */
export function fmtNum(v: number | null | undefined, digits = 1): string {
  if (v == null || !Number.isFinite(v)) return "no data";
  return v.toLocaleString("en-US", { maximumFractionDigits: digits });
}
