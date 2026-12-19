// LoadShareStack data: who is loading one drive over time, as a stacked share by program. Pure.
// Each bucket's shares are of the measured (known) bytes in that bucket. A bucket with no rows is a gap (null), never a
// zero share. A bucket whose rows are all unknown-byte ops has no shares at all; its unknown count is reported instead.
import { nonNeg, NOT_ATTRIBUTED_LABEL, OTHER } from "./shared";

export interface ShareSample {
  t: number;
  drive: string;
  prog: string;
  bytes: number | null;
  unknown: boolean;
}

export interface ShareBucket {
  t: number;
  known: number;
  unknownOps: number;
  parts: { prog: string; bytes: number; share: number }[];
}

export interface LoadShare {
  programs: string[];
  buckets: (ShareBucket | null)[];
  takeaway: string;
}

/**
 * Stacked share by program for one drive over [fromT, toT), in buckets of bucketMs. The top `topN` programs by bytes
 * keep their names; the rest are "Other". Programs are listed busiest first.
 */
export function loadShare(samples: readonly ShareSample[], drive: string, fromT: number, toT: number, bucketMs: number, topN = 6): LoadShare {
  const inRange = samples.filter((s) => s.drive === drive && s.t >= fromT && s.t < toT);
  const total = new Map<string, number>();
  for (const s of inRange) if (!s.unknown && s.bytes != null) total.set(progName(s.prog), (total.get(progName(s.prog)) ?? 0) + nonNeg(s.bytes));
  const ranked = [...total.entries()].sort((a, b) => b[1] - a[1]).map(([p]) => p);
  const named = new Set(ranked.slice(0, topN));
  const n = Math.max(0, Math.ceil((toT - fromT) / bucketMs));
  const buckets: (ShareBucket | null)[] = Array.from({ length: n }, (_, i) => {
    const t = fromT + i * bucketMs;
    const rows = inRange.filter((s) => s.t >= t && s.t < t + bucketMs);
    if (rows.length === 0) return null;
    const sums = new Map<string, number>();
    let unknownOps = 0;
    for (const s of rows) {
      if (s.unknown || s.bytes == null) {
        if (s.unknown) unknownOps++;
        continue;
      }
      const p = named.has(progName(s.prog)) ? progName(s.prog) : OTHER;
      sums.set(p, (sums.get(p) ?? 0) + nonNeg(s.bytes));
    }
    const known = [...sums.values()].reduce((a, b) => a + b, 0);
    const parts = [...sums.entries()]
      .map(([prog, bytes]) => ({ prog, bytes, share: known > 0 ? bytes / known : 0 }))
      .sort((a, b) => b.bytes - a.bytes);
    return { t, known, unknownOps, parts };
  });
  const programs = [...ranked.slice(0, topN), ...(ranked.length > topN ? [OTHER] : [])];
  const takeaway = takeawayFor(ranked, total, inRange.some((s) => s.unknown));
  return { programs, buckets, takeaway };
}

function progName(p: string): string {
  return p && p.length > 0 ? p : NOT_ATTRIBUTED_LABEL;
}

function takeawayFor(ranked: string[], total: Map<string, number>, anyUnknown: boolean): string {
  if (ranked.length === 0) return anyUnknown ? "No measured bytes on this drive in the window; only unknown-byte ops" : "No loads recorded on this drive in the window";
  const sum = [...total.values()].reduce((a, b) => a + b, 0);
  if (!(sum > 0)) return "No measured bytes on this drive in the window";
  const top = ranked[0];
  const pct = Math.round(((total.get(top) ?? 0) / sum) * 100);
  return `${top} is ${pct}% of the measured bytes on this drive${anyUnknown ? "; unknown-byte ops are not in the shares" : ""}`;
}
