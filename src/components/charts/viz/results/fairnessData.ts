// Worker fairness strip and pass-to-pass drift band.
// A worker's share is its ops over the mean of the workers that recorded ops. Missing counts stay null.

import type { PassDetail, WorkerInfo } from "../../../../types";
import { pctChange, slope } from "./vizMath";

export interface WorkerCell {
  index: number;
  pinned: string | null;
  ops: number | null;
  /** ops / mean ops over workers with ops; null when this worker has no ops count. */
  share: number | null;
  mbps: number | null;
  cpuPct: number | null;
  qdDevice: number | null;
  migrations: number | null;
  /** Diverging position in [-1, 1]: (share - 1) clamped to +-0.5, scaled. Null = gap. */
  position: number | null;
}

export interface WorkerFairness {
  cells: WorkerCell[];
  meanOps: number | null;
  /** (max - min) / mean over workers with ops, percent; null when fewer than two. */
  spreadPct: number | null;
  takeaway: string;
  n: number;
}

const SPREAD_CAP = 0.5;

function num(v: unknown): number | null {
  return typeof v === "number" && Number.isFinite(v) ? v : null;
}

export function workerFairness(workers: WorkerInfo[] | null | undefined): WorkerFairness {
  const ws = workers ?? [];
  const ops = ws.map((w) => num(w.ops));
  const withOps = ops.filter((o): o is number => o != null && o > 0);
  const meanOps = withOps.length ? withOps.reduce((a, b) => a + b, 0) / withOps.length : null;
  const cells: WorkerCell[] = ws.map((w, i) => {
    const o = ops[i];
    const share = o != null && meanOps != null && meanOps > 0 ? o / meanOps : null;
    const position = share == null ? null : Math.max(-1, Math.min(1, (share - 1) / SPREAD_CAP));
    return {
      index: i,
      pinned: w.pinned ?? null,
      ops: o,
      share,
      mbps: num(w.mbps),
      cpuPct: num(w.cpu_pct),
      qdDevice: num(w.qd_device),
      migrations: num(w.migrations),
      position,
    };
  });
  let spreadPct: number | null = null;
  if (withOps.length >= 2 && meanOps != null && meanOps > 0) {
    spreadPct = ((Math.max(...withOps) - Math.min(...withOps)) / meanOps) * 100;
  }
  const takeaway = cells.length === 0
    ? "No per-worker counts recorded."
    : spreadPct == null
      ? `${cells.length} workers; fewer than two report ops, so no spread.`
      : `Fastest and slowest worker differ by ${spreadPct.toFixed(1)}% of the mean (${withOps.length} workers with ops).`;
  return { cells, meanOps, spreadPct, takeaway, n: cells.length };
}

export interface DriftPass {
  index: number;
  warmup: boolean;
  value: number | null;
}

export interface PassDrift {
  metric: "mbps" | "iops" | "p99_us";
  passes: DriftPass[];
  /** Band over measured (non-warm-up) passes. */
  min: number | null;
  max: number | null;
  mean: number | null;
  /** Slope in metric units per measured pass. */
  slopePerPass: number | null;
  /** Slope as percent of the mean per pass. */
  slopePct: number | null;
  takeaway: string;
}

export function passDrift(passes: PassDetail[] | null | undefined, metric: "mbps" | "iops" | "p99_us" = "mbps"): PassDrift {
  const ps = passes ?? [];
  const out: DriftPass[] = ps.map((p, i) => ({ index: i, warmup: !!p.warmup, value: num(p[metric]) }));
  const measured = out.filter((p) => !p.warmup && p.value != null);
  const vals = measured.map((p) => p.value as number);
  const min = vals.length ? Math.min(...vals) : null;
  const max = vals.length ? Math.max(...vals) : null;
  const mean = vals.length ? vals.reduce((a, b) => a + b, 0) / vals.length : null;
  const s = slope(measured.map((p) => measured.indexOf(p)), vals);
  const slopePct = s != null && mean ? (s / mean) * 100 : null;
  const takeaway = measured.length === 0
    ? "No measured passes recorded."
    : measured.length < 2
      ? `Only ${measured.length} measured pass; no drift to read.`
      : `Measured passes ${min!.toFixed(1)} to ${max!.toFixed(1)} (${measured.length} passes); trend ${slopePct == null ? "n/a" : (slopePct >= 0 ? "+" : "") + slopePct.toFixed(2) + "% per pass"}.`;
  return { metric, passes: out, min, max, mean, slopePerPass: s, slopePct, takeaway };
}

/** Relative change between the first and last measured pass, percent (null when not computable). */
export function firstToLastPct(d: PassDrift): number | null {
  const m = d.passes.filter((p) => !p.warmup && p.value != null);
  if (m.length < 2) return null;
  return pctChange(m[0].value, m[m.length - 1].value);
}
