// Percentile skyline: p50 .. p99.9999 as a stepped silhouette, one or two runs.
// Rungs are placed at equal spacing (their own order), the value axis is log10 microseconds.
// A missing rung is a gap in the step line, never a zero.

import type { LatDetail, PooledLat } from "../../../../types";
import { LADDER, fmtRatio, fmtUs, histPercentileUs, ladderOf, type LadderPoint } from "./vizMath";

export interface SkylineRun {
  name: string;
  points: LadderPoint[];
}

/** Step path segments for one run: horizontal to the next rung, then a vertical step. Gaps break the path. */
export interface StepSegment {
  x0: number;
  x1: number;
  y: number;
}

export function skylineSteps(points: LadderPoint[]): StepSegment[][] {
  const runs: StepSegment[][] = [];
  let cur: StepSegment[] = [];
  for (let i = 0; i < points.length; i++) {
    const p = points[i];
    if (p.us == null) {
      if (cur.length) runs.push(cur);
      cur = [];
      continue;
    }
    // Plateau at this rung's value, running to the next rung's x when that rung exists (the step happens there).
    const hasNext = i + 1 < points.length && points[i + 1].us != null;
    cur.push({ x0: i, x1: hasNext ? i + 1 : i, y: Math.log10(p.us) });
  }
  if (cur.length) runs.push(cur);
  return runs;
}

/** Log10 of microseconds for the value axis; null for gaps. */
export function logUs(us: number | null): number | null {
  return us == null ? null : Math.log10(us);
}

/** Rungs of a LatDetail or PooledLat record, in ladder order. */
export function runFrom(name: string, lat: LatDetail | PooledLat | null | undefined): SkylineRun {
  return { name, points: ladderOf(lat as unknown as Record<string, unknown> | null | undefined) };
}

/** Rungs computed from a row's hist64 (the same arithmetic as the engine); used when no LatDetail is at hand. */
export function runFromHist(name: string, hist: [number, number][] | null | undefined): SkylineRun {
  return {
    name,
    points: LADDER.map((g) => ({ label: g.label, q: g.q, us: hist && hist.length ? histPercentileUs(hist, g.q) : null })),
  };
}

/** One-line takeaway, computed. With two runs it compares their tails; with one it names the spread. */
export function skylineTakeaway(runs: SkylineRun[]): string {
  if (runs.length === 0) return "No latency ladder recorded.";
  const [a] = runs;
  const top = (r: SkylineRun) => [...r.points].reverse().find((p) => p.us != null) ?? null;
  if (runs.length === 1) {
    const lo = a.points[0].us;
    const hi = top(a);
    if (lo == null || hi == null || hi.us == null) return `${a.name}: the ladder is incomplete.`;
    return `${a.name}: p50 ${fmtUs(lo)}, ${hi.label} ${fmtUs(hi.us)} (${(hi.us / lo).toFixed(1)}x the median).`;
  }
  const b = runs[1];
  const ta = top(a);
  const tb = top(b);
  const medR = fmtRatio(a.points[0].us, b.points[0].us);
  if (ta == null || tb == null || ta.us == null || tb.us == null || ta.label !== tb.label) {
    return `${b.name} vs ${a.name}: tail rungs not comparable (gaps).`;
  }
  const tailR = fmtRatio(ta.us, tb.us);
  return `${b.name} p50 ${medR ?? "n/a"} of ${a.name}; its ${tb.label} is ${tailR ?? "n/a"} of ${a.name}'s.`;
}

export const SKYLINE_RUNG_LABELS = LADDER.map((r) => r.label);
