// Latency spectrogram data prep: time x latency-bucket grid.
//
// Two sources, in order of preference:
//  1. Per-second rows (LatSecond, one per measured second). A second is only recorded as p50, p99 and p99.9 plus its
//     mean and op count, so each second places three rungs of mass: p50 holds 50% of its ops, p99 holds 49%, p99.9
//     holds 0.9%. The remaining 0.1% lies above p99.9 and is not drawn (it is counted in `unplotted`). This is a
//     ladder, not a full distribution, and the view's caption says so.
//  2. Per-row hist64 (the full sparse histogram) when no per-second data exists: one column, the whole row.
//
// Bins are half-octaves over [minUs, maxUs]; values outside are clamped and counted, never dropped silently.

import type { LatSecond } from "../../../../types";
import { hist64BucketUs, log2 } from "./vizMath";

export const SPEC_MIN_US = 1;
export const SPEC_MAX_US = 2 ** 24; // about 16.8 s
export const SPEC_BINS_PER_OCTAVE = 2;

/** Half-octave bin count over the fixed range. */
export const SPEC_BIN_COUNT = Math.round(log2(SPEC_MAX_US / SPEC_MIN_US) * SPEC_BINS_PER_OCTAVE);

/** Bin index for a latency in microseconds, clamped into range. */
export function binOf(us: number): { bin: number; clamped: boolean } {
  if (!(us > 0) || !Number.isFinite(us)) return { bin: 0, clamped: true };
  const raw = Math.floor((log2(us / SPEC_MIN_US) * SPEC_BINS_PER_OCTAVE));
  if (raw < 0) return { bin: 0, clamped: true };
  if (raw >= SPEC_BIN_COUNT) return { bin: SPEC_BIN_COUNT - 1, clamped: true };
  return { bin: raw, clamped: false };
}

/** Lower edge of a bin in microseconds (for axis labels). */
export function binEdgeUs(bin: number): number {
  return SPEC_MIN_US * 2 ** (bin / SPEC_BINS_PER_OCTAVE);
}

function fmtEdge(us: number): string {
  return us >= 1000 ? (us / 1000).toFixed(1) + " ms" : us.toFixed(0) + " us";
}

export interface SpectroColumn {
  /** Seconds from the measured start (per-second source) or 0 (histogram source). */
  t: number;
  /** Ops the column stands for. */
  ops: number;
  /** Mass per bin (ops), length SPEC_BIN_COUNT. */
  mass: Float64Array;
}

export interface Spectrogram {
  source: "per_second" | "row_hist" | "none";
  columns: SpectroColumn[];
  /** Ops drawn, summed over columns. */
  plottedOps: number;
  /** Ops the ladder does not draw (above p99.9 in per-second data). */
  unplottedOps: number;
  /** Mass clamped to the edge bins (a value outside the fixed range). */
  clampedOps: number;
  /** Largest single-bin mass, for the colour scale. */
  maxMass: number;
  /** Takeaway computed from the grid, one line. */
  takeaway: string;
  caption: string;
}

const SHARE_P50 = 0.5;
const SHARE_P99 = 0.49;
const SHARE_P999 = 0.009;

/** Per-second spectrogram. Seconds with no completions (ops 0) are kept as empty columns, so a stall shows as a gap. */
export function spectrogramFromSeconds(lps: LatSecond[] | null | undefined): Spectrogram {
  if (!lps || lps.length === 0) {
    return { source: "none", columns: [], plottedOps: 0, unplottedOps: 0, clampedOps: 0, maxMass: 0, takeaway: "No per-second latency recorded for this row.", caption: "" };
  }
  const sorted = [...lps].sort((a, b) => a.s - b.s);
  const columns: SpectroColumn[] = [];
  let plotted = 0;
  let unplotted = 0;
  let clamped = 0;
  let maxMass = 0;
  for (const s of sorted) {
    const mass = new Float64Array(SPEC_BIN_COUNT);
    const ops = Number.isFinite(s.ops) && s.ops > 0 ? s.ops : 0;
    if (ops > 0) {
      const rungs: [number | undefined, number][] = [
        [s.p50_us, SHARE_P50],
        [s.p99_us, SHARE_P99],
        [s.p999_us, SHARE_P999],
      ];
      for (const [us, share] of rungs) {
        if (us == null || !Number.isFinite(us)) continue;
        const { bin, clamped: c } = binOf(us);
        const m = ops * share;
        mass[bin] += m;
        plotted += m;
        if (c) clamped += m;
      }
      unplotted += ops * (1 - SHARE_P50 - SHARE_P99 - SHARE_P999);
    }
    for (const v of mass) if (v > maxMass) maxMass = v;
    columns.push({ t: s.s, ops, mass });
  }
  // Slowest second = the column whose highest populated bin is greatest.
  let worstBin = -1;
  let worstT = 0;
  for (const c of columns) {
    let top = -1;
    for (let b = 0; b < SPEC_BIN_COUNT; b++) if (c.mass[b] > 0) top = b;
    if (top > worstBin) {
      worstBin = top;
      worstT = c.t;
    }
  }
  const takeaway = worstBin >= 0
    ? `Slowest second reached the ${fmtEdge(binEdgeUs(worstBin))} bucket at ${worstT}s.`
    : "No completions recorded in any second.";
  return {
    source: "per_second",
    columns,
    plottedOps: plotted,
    unplottedOps: unplotted,
    clampedOps: clamped,
    maxMass,
    takeaway,
    caption: "Per second: p50 holds 50% of its ops, p99 49%, p99.9 0.9%; the top 0.1% is not drawn.",
  };
}

/** Whole-row histogram as one column (hist64 sparse [bucket, count]). Bucket centres are re-binned to half-octaves. */
export function spectrogramFromHist(hist: [number, number][] | null | undefined): Spectrogram {
  if (!hist || hist.length === 0) {
    return { source: "none", columns: [], plottedOps: 0, unplottedOps: 0, clampedOps: 0, maxMass: 0, takeaway: "No histogram recorded for this row.", caption: "" };
  }
  const mass = new Float64Array(SPEC_BIN_COUNT);
  let total = 0;
  let clamped = 0;
  for (const [i, c] of hist) {
    if (!(c > 0)) continue;
    const { bin, clamped: cl } = binOf(hist64BucketUs(i));
    mass[bin] += c;
    total += c;
    if (cl) clamped += c;
  }
  let maxMass = 0;
  let top = -1;
  for (let b = 0; b < mass.length; b++) {
    if (mass[b] > maxMass) maxMass = mass[b];
    if (mass[b] > 0) top = b;
  }
  return {
    source: "row_hist",
    columns: [{ t: 0, ops: total, mass }],
    plottedOps: total,
    unplottedOps: 0,
    clampedOps: clamped,
    maxMass,
    takeaway: top >= 0 ? `Highest populated bucket starts at ${fmtEdge(binEdgeUs(top))}; ${total.toLocaleString("en-US")} ops in the row.` : "Histogram holds no samples.",
    caption: "Whole-row histogram (no per-second data): one column, every completion of the row.",
  };
}

/** Rows of the waterfall: each column's mass normalised to its own total (a distribution per second). */
export function normalisedColumn(col: SpectroColumn): Float64Array {
  const out = new Float64Array(SPEC_BIN_COUNT);
  let sum = 0;
  for (const v of col.mass) sum += v;
  if (sum <= 0) return out;
  for (let b = 0; b < SPEC_BIN_COUNT; b++) out[b] = col.mass[b] / sum;
  return out;
}
