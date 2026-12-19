// Data prep for LatencyRidge3D: six latency ribbons (read and write, each p50 / avg / p99) along time.
// Pure. A ribbon segment is only drawn between two seconds that both have a value and no gap between them.
import { dirLatency, type Pt } from "./series";

export type RidgeDir = "r" | "w";
export type RidgeStat = "p50" | "avg" | "p99";
export interface RidgeLane {
  id: string;
  dir: RidgeDir;
  stat: RidgeStat;
  label: string;
}
/** Order is the x order on screen: read lanes first, then write. */
export const RIDGE_LANES: RidgeLane[] = [
  { id: "r50", dir: "r", stat: "p50", label: "Read p50" },
  { id: "ravg", dir: "r", stat: "avg", label: "Read avg" },
  { id: "r99", dir: "r", stat: "p99", label: "Read p99" },
  { id: "w50", dir: "w", stat: "p50", label: "Write p50" },
  { id: "wavg", dir: "w", stat: "avg", label: "Write avg" },
  { id: "w99", dir: "w", stat: "p99", label: "Write p99" },
];

export interface RidgeColumn {
  t: number;
  breakBefore: boolean;
  /** Latency in microseconds per lane (same order as RIDGE_LANES); null = no value this second. */
  v: (number | null)[];
}

export interface RidgeData {
  cols: RidgeColumn[];
  /** Log domain in microseconds covering every drawn value (a power of ten at each end). */
  lo: number;
  hi: number;
  /** Largest p99 in the window, microseconds (0 when none), for the caption. */
  maxP99: number;
}

export function prepRidge(pts: readonly Pt[]): RidgeData {
  const cols: RidgeColumn[] = [];
  let lo = Infinity;
  let hi = -Infinity;
  let maxP99 = 0;
  let pending = false;
  for (const p of pts) {
    const v = RIDGE_LANES.map((l) => dirLatency(p.row, l.dir, l.stat));
    if (v.every((x) => x == null)) {
      pending = true;
      continue;
    }
    for (let i = 0; i < v.length; i++) {
      const x = v[i];
      if (x == null) continue;
      if (x < lo) lo = x;
      if (x > hi) hi = x;
      if (RIDGE_LANES[i].stat === "p99" && x > maxP99) maxP99 = x;
    }
    cols.push({ t: p.row.t, breakBefore: p.gapBefore || pending, v });
    pending = false;
  }
  if (!Number.isFinite(lo)) return { cols, lo: 1, hi: 10, maxP99: 0 };
  const lo10 = Math.pow(10, Math.floor(Math.log10(lo)));
  let hi10 = Math.pow(10, Math.ceil(Math.log10(hi)));
  if (hi10 <= lo10) hi10 = lo10 * 10;
  return { cols, lo: lo10, hi: hi10, maxP99 };
}

/** Caption: worst p99 over the window, with the honest n (seconds with any latency) and gaps (seconds with none). */
export function ridgeCaption(d: RidgeData): string {
  const n = d.cols.filter((c) => c.v.some((v) => v != null)).length;
  const gaps = d.cols.length - n;
  if (n === 0) return "Latency ribbons: no second yet with a latency value (n = 0).";
  return `Worst p99 ${fmtMicros(d.maxP99)} µs over n = ${n} seconds with a latency; gaps = ${gaps}. Gaps break the ribbon, they are not zero.`;
}


/** Plain number formatting for captions (no dependency on the 3D helper module). */
function fmtMicros(v: number): string {
  return v >= 1000 ? Math.round(v).toLocaleString("en-US") : v.toFixed(v >= 10 ? 0 : 1);
}
