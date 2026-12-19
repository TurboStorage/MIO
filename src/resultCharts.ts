// Data builders for the Charts view of one saved result (PLAN-result-charts.md, "Charts on one result"). Pure: no DOM,
// no three.js, so scripts/checks/charts.test.mjs runs them on a real saved result in node.
import type { BenchResult } from "./types";

/** Latency histogram bucket i spans 2^(i/8) .. 2^((i+1)/8) microseconds (BenchResult.hist). */
export const BUCKETS_PER_OCTAVE = 8;

/** Geometric middle of bucket i, in microseconds (where the ridge point is drawn). */
export const bucketMidUs = (i: number): number => Math.pow(2, (i + 0.5) / BUCKETS_PER_OCTAVE);

export interface Ridge {
  /** Test name from the row. */
  name: string;
  /** Row index in the result (the ridge's slot on the test axis). */
  row: number;
  /** I/Os the ridge is made of: the histogram's total (what the shares are shares of). */
  ios: number;
  /** I/Os the row reports as ops_r + ops_w (differs from `ios` only when the histogram did not see every I/O). */
  opsReported: number;
  /** One point per histogram bucket from the first to the last non-empty one: latency (us) and share of this test's I/Os in that bucket. */
  points: { us: number; share: number }[];
  /** The row's p99, drawn as a marker at exactly this latency (us). */
  p99Us: number;
  /** Share of the bucket that holds p99Us (the marker's height on the ridge); 0 if p99Us is not a positive number. */
  p99Share: number;
  /** Short depth-axis name (shortTestName), made unique within the chart. */
  short: string;
  /** True for a read-heavy row (read_pct >= 50): reads are drawn first, then writes. */
  read: boolean;
  /** The ridge's slot on the depth axis: its index in the labels buildRidges returns. */
  slot: number;
}

const SIZE_MIB = 1048576;
const sizeLabel = (bs: number): string => (bs % SIZE_MIB === 0 ? `${bs / SIZE_MIB}M` : bs % 1024 === 0 ? `${bs / 1024}K` : `${bs}B`);

/**
 * Short test name for the depth axis, from the row's own fields: "SEQ1M Q8 R", "RND4K Q16T16 W" (threads shown only
 * above 1). Full names stay in the legend. A row without the fields keeps its own name.
 */
export function shortTestName(r: BenchResult): string {
  if (!(r.bs > 0) || !Number.isFinite(r.qd) || !Number.isFinite(r.read_pct)) return r.name;
  const dir = r.read_pct >= 100 ? "R" : r.read_pct <= 0 ? "W" : `${Math.round(r.read_pct)}R`;
  const q = `Q${r.qd}${r.threads > 1 ? `T${r.threads}` : ""}`;
  return `${r.seq ? "SEQ" : "RND"}${sizeLabel(r.bs)} ${q} ${dir}`;
}

const HEX = /^#([0-9a-f]{6})$/i;
/** Mix two #rrggbb colours: t = 0 gives a, t = 1 gives b. */
export function mixHex(a: string, b: string, t: number): string {
  const pa = HEX.exec(a);
  const pb = HEX.exec(b);
  if (!pa || !pb) return a;
  const ch = (h: string, k: number) => parseInt(h.slice(1 + 2 * k, 3 + 2 * k), 16);
  const out = [0, 1, 2].map((k) => Math.round(ch(a, k) * (1 - t) + ch(b, k) * t));
  return `#${out.map((v) => v.toString(16).padStart(2, "0")).join("")}`;
}

/**
 * `n` colours for the ridges, taken from the theme palette (#rrggbb entries). Past the palette's length, each round
 * is the palette colour lightened a step more, so every ridge still gets its own colour.
 */
export function ridgeColors(n: number, base: string[]): string[] {
  const pal = base.filter((c) => HEX.test(c));
  const use = pal.length ? pal : ["#22d3ee"];
  const out: string[] = [];
  for (let i = 0; i < n; i++) {
    const round = Math.floor(i / use.length);
    out.push(round === 0 ? use[i % use.length] : mixHex(use[i % use.length], "#ffffff", Math.min(0.6, 0.35 * round)));
  }
  return out;
}

const sum = (a: number[]) => a.reduce((s, v) => s + (Number.isFinite(v) && v > 0 ? v : 0), 0);

/** Bucket index holding `us`, or -1 when `us` is not a positive number. */
export function bucketOf(us: number, buckets: number): number {
  if (!(us > 0) || !Number.isFinite(us) || buckets <= 0) return -1;
  return Math.max(0, Math.min(buckets - 1, Math.floor(Math.log2(us) * BUCKETS_PER_OCTAVE)));
}

/**
 * One ridge per result row that has a latency histogram with at least one I/O. Counts become the share of that row's
 * I/Os (each ridge sums to 1), so rows with very different I/O counts are comparable. Rows without a histogram (e.g.
 * a pre-fill row) get no ridge; they are listed in `skipped`.
 */
export function buildRidges(rows: BenchResult[]): { ridges: Ridge[]; skipped: string[]; labels: string[] } {
  const all: Ridge[] = [];
  const skipped: string[] = [];
  rows.forEach((r, row) => {
    const hist = Array.isArray(r.hist) ? r.hist : [];
    const ios = sum(hist);
    if (ios <= 0) {
      skipped.push(r.name);
      return;
    }
    let first = hist.findIndex((c) => c > 0);
    let last = hist.length - 1;
    while (last > first && !(hist[last] > 0)) last--;
    // one empty bucket of padding each side so the ridge returns to the floor
    first = Math.max(0, first - 1);
    last = Math.min(hist.length - 1, last + 1);
    const points: Ridge["points"] = [];
    for (let i = first; i <= last; i++) points.push({ us: bucketMidUs(i), share: (hist[i] > 0 ? hist[i] : 0) / ios });
    const b = bucketOf(r.p99_us, hist.length);
    all.push({
      name: r.name,
      row,
      ios,
      opsReported: (r.ops_r || 0) + (r.ops_w || 0),
      points,
      p99Us: r.p99_us,
      p99Share: b >= 0 && hist[b] > 0 ? hist[b] / ios : 0,
      short: shortTestName(r),
      read: Number(r.read_pct) >= 50,
      slot: -1,
    });
  });
  // Reads first, then writes, with one blank depth slot between the two groups. `labels[slot]` is the depth-axis name
  // ("" for the gap); a repeated short name gets " (2)", " (3)" so every slot is distinct.
  const ridges: Ridge[] = [];
  const labels: string[] = [];
  const counts = new Map<string, number>();
  const groups = [all.filter((g) => g.read), all.filter((g) => !g.read)];
  groups.forEach((group, gi) => {
    if (gi === 1 && groups[0].length && group.length) labels.push("");
    for (const g of group) {
      const n = (counts.get(g.short) ?? 0) + 1;
      counts.set(g.short, n);
      g.short = n > 1 ? `${g.short} (${n})` : g.short;
      g.slot = labels.length;
      labels.push(g.short);
      ridges.push(g);
    }
  });
  return { ridges, skipped, labels };
}

export interface CpuPoint {
  /** Source result row, used to link the chart back to the selected result. */
  row: number;
  name: string;
  /** CPU % on the axis: the mean of the workers' cpu_pct (each worker's CPU as % of one core), or the mean of sys_cpu_pct (whole system, 0-100). */
  cpuPct: number;
  /** "workers" (process CPU of the benchmark's workers) or "system" (whole-system CPU, per second). */
  cpuBasis: "workers" | "system";
  iops: number;
  p99Us: number;
  /** I/Os this row ran (ops_r + ops_w); the histogram total when the ops fields are 0. */
  ios: number;
  /** Cores the workers used, sum of cpu_pct / 100 ("workers" basis only; null for "system": the core count is not in the data). */
  coresUsed: number | null;
  /** iops / coresUsed, "workers" basis only. */
  iosPerCoreSecond: number | null;
  /** iops / cpuPct: I/Os per second for each CPU percent on the axis (available on both bases). */
  iopsPerCpuPct: number | null;
}

const mean = (a: number[]) => (a.length ? a.reduce((s, v) => s + v, 0) / a.length : NaN);

/**
 * One point per row for "CPU vs throughput vs latency". Needs a finite iops and a positive p99 (the z axis is log) and
 * a CPU figure; a row missing any of them is listed in `skipped` with the reason instead of being drawn at a made-up
 * place.
 */
export function buildCpuPoints(rows: BenchResult[]): { points: CpuPoint[]; skipped: { name: string; reason: string }[] } {
  const points: CpuPoint[] = [];
  const skipped: { name: string; reason: string }[] = [];
  for (const [row, r] of rows.entries()) {
    const w = (r.workers ?? []).map((x) => x.cpu_pct).filter((v): v is number => typeof v === "number" && Number.isFinite(v));
    const sys = (r.sys_cpu_pct ?? []).filter((v): v is number => typeof v === "number" && Number.isFinite(v));
    let cpuPct: number;
    let basis: CpuPoint["cpuBasis"];
    let coresUsed: number | null = null;
    if (w.length) {
      cpuPct = mean(w);
      basis = "workers";
      coresUsed = w.reduce((s, v) => s + v, 0) / 100;
    } else if (sys.length) {
      cpuPct = mean(sys);
      basis = "system";
    } else {
      skipped.push({ name: r.name, reason: "no CPU figure saved" });
      continue;
    }
    if (!Number.isFinite(r.iops)) {
      skipped.push({ name: r.name, reason: "no IOPS" });
      continue;
    }
    if (!(r.p99_us > 0)) {
      skipped.push({ name: r.name, reason: "no p99 latency" });
      continue;
    }
    const ios = (r.ops_r || 0) + (r.ops_w || 0) || sum(Array.isArray(r.hist) ? r.hist : []);
    points.push({
      row,
      name: r.name,
      cpuPct,
      cpuBasis: basis,
      iops: r.iops,
      p99Us: r.p99_us,
      ios,
      coresUsed,
      iosPerCoreSecond: coresUsed && coresUsed > 0 ? r.iops / coresUsed : null,
      iopsPerCpuPct: cpuPct > 0 ? r.iops / cpuPct : null,
    });
  }
  return { points, skipped };
}

/** Latency for an axis label or read-out: 68.7 us, 1.5 ms, 2.1 s. */
export function fmtUsAxis(us: number): string {
  if (!Number.isFinite(us)) return "";
  const t = (n: number) => String(Number(n.toPrecision(3)));
  if (us >= 1e6) return `${t(us / 1e6)} s`;
  if (us >= 1e3) return `${t(us / 1e3)} ms`;
  return `${t(us)} µs`;
}
