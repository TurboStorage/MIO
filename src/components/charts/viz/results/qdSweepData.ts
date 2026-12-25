// QD sweep curves: IOPS and latency against outstanding I/O, with Little's-law overlay, host-limited shading
// and a computed knee.
//
// Outstanding I/O per row = qd x threads (the engine's total_oio). Little's law for a closed loop: outstanding =
// IOPS x mean latency. The overlay predicts IOPS = outstanding / mean latency. Where the measured IOPS falls more
// than HOST_LIMIT_RATIO below that prediction, requests spend time outside the I/O (host-side queueing or
// scheduling), so the point is shaded "host-limited".
//
// KNEE RULE (documented, applied in order over the QD-sorted points):
//   the knee is the first step i (from point i-1 to point i) where
//     IOPS gain  = iops[i] / iops[i-1] - 1  is below KNEE_IOPS_GAIN (5%), AND
//     latency gain = lat[i] / lat[i-1] - 1  is above KNEE_LAT_GAIN (20%).
//   Latency is the row's mean access time (avg_access_us). A step with a missing value is skipped, never counted.

import { hasResult } from "../../../../benchValidity";
import type { BenchResult } from "../../../../types";
import { fmtUs } from "./vizMath";

export const KNEE_IOPS_GAIN = 0.05;
export const KNEE_LAT_GAIN = 0.2;
export const HOST_LIMIT_RATIO = 0.9;

export interface QdPoint {
  name: string;
  qd: number;
  threads: number;
  outstanding: number;
  iops: number | null;
  latUs: number | null;
  /** IOPS predicted by Little's law: outstanding / latency. */
  littleIops: number | null;
  /** measured / predicted. */
  littleRatio: number | null;
  hostLimited: boolean;
}

export interface QdSweep {
  points: QdPoint[];
  /** Index into points of the knee (the point reached by the knee step), or null. */
  kneeIndex: number | null;
  takeaway: string;
  n: number;
}

function finite(v: unknown): number | null {
  return typeof v === "number" && Number.isFinite(v) && v > 0 ? v : null;
}

/** Points for one sweep: rows sorted by outstanding I/O (ties keep the input order). Rows without outstanding count are dropped. */
export function qdPoints(rows: BenchResult[] | null | undefined): QdPoint[] {
  const pts: QdPoint[] = [];
  for (const r of rows ?? []) {
    if (!hasResult(r.flags)) continue;
    const qd = finite(r.qd);
    const threads = finite(r.threads) ?? 1;
    if (qd == null) continue;
    const outstanding = qd * threads;
    const iops = finite((r as unknown as { iops?: unknown }).iops);
    const latUs = finite(r.avg_access_us);
    const littleIops = latUs != null ? outstanding / (latUs / 1e6) : null;
    const littleRatio = iops != null && littleIops != null ? iops / littleIops : null;
    pts.push({
      name: r.name,
      qd,
      threads,
      outstanding,
      iops,
      latUs,
      littleIops,
      littleRatio,
      hostLimited: littleRatio != null && littleRatio < HOST_LIMIT_RATIO,
    });
  }
  return pts.sort((a, b) => a.outstanding - b.outstanding);
}

/** Knee per the rule above; null when no step meets it (or the data cannot judge it). */
export function findKnee(points: QdPoint[]): number | null {
  for (let i = 1; i < points.length; i++) {
    const p = points[i - 1];
    const c = points[i];
    if (p.iops == null || c.iops == null || p.latUs == null || c.latUs == null) continue;
    const iopsGain = c.iops / p.iops - 1;
    const latGain = c.latUs / p.latUs - 1;
    if (iopsGain < KNEE_IOPS_GAIN && latGain > KNEE_LAT_GAIN) return i;
  }
  return null;
}

export function qdSweep(rows: BenchResult[] | null | undefined): QdSweep {
  const points = qdPoints(rows);
  const kneeIndex = findKnee(points);
  let takeaway: string;
  if (points.length === 0) takeaway = "No sweep rows with a queue depth recorded.";
  else if (kneeIndex == null) takeaway = `No knee in ${points.length} points: extra outstanding I/O kept adding IOPS, or the steps lack latency.`;
  else {
    const k = points[kneeIndex];
    takeaway = `Knee at ${k.outstanding} outstanding (${k.name}): IOPS gain under 5% while latency rises over 20%, mean ${fmtUs(k.latUs)}.`;
  }
  const hostN = points.filter((p) => p.hostLimited).length;
  if (hostN > 0 && points.length) takeaway += ` ${hostN} point${hostN === 1 ? "" : "s"} host-limited.`;
  return { points, kneeIndex, takeaway, n: points.length };
}
