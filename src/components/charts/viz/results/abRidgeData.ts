// A/B difference ridge: per matched row and per latency rung, B minus A (microseconds) and log2(B/A).
// Rows match by name. Unmatched rows are listed, not dropped. Diverging: negative = B faster.

import type { BenchResult, RunDiff } from "../../../../types";
import { LADDER, fmtUs, histPercentileUs, ladderOf, log2, type LadderPoint } from "./vizMath";

export interface RidgeRung {
  label: string;
  a: number | null;
  b: number | null;
  /** B - A in microseconds; null when either side is missing. */
  deltaUs: number | null;
  /** log2(B / A); null when either side is missing or zero. Positive = B slower. */
  log2Ratio: number | null;
}

export interface RidgeRow {
  name: string;
  rungs: RidgeRung[];
}

export interface AbRidge {
  rows: RidgeRow[];
  unmatchedA: string[];
  unmatchedB: string[];
  /** Largest |log2Ratio| over every rung, for the colour scale. */
  maxAbsLog2: number;
  takeaway: string;
}

/** Ladder of a row: its own percentile fields (BenchResult has p50..p999 on the pooled pass; LatDetail rungs otherwise). */
function rowLadder(r: BenchResult): LadderPoint[] {
  // Preference: the row's full histogram (every rung, same arithmetic as the engine), then its pooled ladder,
  // then whatever top-level rungs the row carries. A rung nothing records stays a gap.
  if (r.hist64 && r.hist64.length) {
    return LADDER.map((g) => ({ label: g.label, q: g.q, us: histPercentileUs(r.hist64 as [number, number][], g.q) }));
  }
  if (r.pooled_lat) return ladderOf(r.pooled_lat as unknown as Record<string, unknown>);
  const src: Record<string, unknown> = {};
  for (const g of LADDER) {
    const v = (r as unknown as Record<string, unknown>)[g.key];
    if (typeof v === "number") src[g.key] = v;
  }
  return ladderOf(src);
}

export function abRidge(a: BenchResult[] | null | undefined, b: BenchResult[] | null | undefined): AbRidge {
  const A = a ?? [];
  const B = b ?? [];
  const byNameB = new Map<string, BenchResult>();
  for (const r of B) if (!byNameB.has(r.name)) byNameB.set(r.name, r);
  const seenA = new Set<string>();
  const rows: RidgeRow[] = [];
  const unmatchedA: string[] = [];
  let maxAbs = 0;
  for (const ra of A) {
    if (seenA.has(ra.name)) continue;
    seenA.add(ra.name);
    const rb = byNameB.get(ra.name);
    if (!rb) {
      unmatchedA.push(ra.name);
      continue;
    }
    const la = rowLadder(ra);
    const lb = rowLadder(rb);
    const rungs: RidgeRung[] = LADDER.map((_, i) => {
      const av = la[i].us;
      const bv = lb[i].us;
      const deltaUs = av != null && bv != null ? bv - av : null;
      const log2Ratio = av != null && bv != null && av > 0 && bv > 0 ? log2(bv / av) : null;
      if (log2Ratio != null && Math.abs(log2Ratio) > maxAbs) maxAbs = Math.abs(log2Ratio);
      return { label: la[i].label, a: av, b: bv, deltaUs, log2Ratio };
    });
    rows.push({ name: ra.name, rungs });
  }
  const unmatchedB = B.map((r) => r.name).filter((n, i, arr) => arr.indexOf(n) === i && !seenA.has(n));
  const worst = rows
    .flatMap((r) => r.rungs.map((g) => ({ row: r.name, g })))
    .filter((x) => x.g.log2Ratio != null)
    .sort((x, y) => Math.abs(y.g.log2Ratio as number) - Math.abs(x.g.log2Ratio as number))[0];
  const takeaway = !worst
    ? "No matched rows with latency on both sides."
    : worst.g.log2Ratio === 0
    ? "No difference: every latency is the same in both runs."
    : `Largest shift: ${worst.row} at ${worst.g.label}, ${fmtUs(worst.g.a)} to ${fmtUs(worst.g.b)} (${(worst.g.log2Ratio! >= 0 ? "B slower" : "B faster")}).`;
  return { rows, unmatchedA, unmatchedB, maxAbsLog2: maxAbs, takeaway };
}

/** Settings and environment that differ between the two runs, grouped by kind (RunDiff from the engine). */
export function runDiffCounts(diffs: RunDiff[] | null | undefined): Record<RunDiff["kind"], number> {
  const out: Record<RunDiff["kind"], number> = { setting: 0, drive: 0, app: 0, os: 0 };
  for (const d of diffs ?? []) out[d.kind] = (out[d.kind] ?? 0) + 1;
  return out;
}
