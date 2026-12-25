import type { BenchResult } from "./types";

function count(n: unknown): n is number {
  return typeof n === "number" && Number.isSafeInteger(n) && n >= 0;
}
function sum(counts: unknown[]): number | null {
  let total = 0;
  for (const n of counts) {
    if (!count(n) || !count(total + n)) return null;
    total += n;
  }
  return total;
}

/** The native headline histogram covers one pass. Never combine percentile values across passes. */
export function coverage(row: BenchResult) {
  if (row.ds_batches != null || row.ds_format != null) return { kind: "batch" } as const;
  if (row.latency_source === "external_tool" || row.external_passes?.length) return { kind: "adapter" } as const;
  const expected = sum([row.ops_r, row.ops_w]);
  const histogram = row.hist64?.length ? sum(row.hist64.map(pair => pair?.[1])) : null;
  const tail = row.series_tail_ops;
  const timeline = row.series_ops?.length && (tail != null || row.series_last_ms === 0)
    ? sum([...row.series_ops, tail ?? 0]) : null;
  const state = expected == null || expected === 0 ? "unavailable"
    : [timeline, histogram].some(n => n != null && n !== expected) ? "mismatch"
    : histogram == null || timeline == null ? "incomplete" : "matched";
  return {kind:"native", expected, histogram, timeline, state} as const;
}
export function midpointCount(bins?: [number, number][] | null) {
  if (!bins?.length) return null;
  let last = -1;
  for (const pair of bins) {
    if (!count(pair?.[0]) || pair[0] <= last) return null;
    last = pair[0];
  }
  return sum(bins.map(p => p[1]));
}
