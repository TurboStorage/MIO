// Shared data-prep for the live charts. Pure: no React, DOM or three.js imports, so node tests can run it.
// Input is the per-second Sample rows recorded by bench.ts (idle seconds are already dropped there, so a jump in
// `t` is a real gap). Nothing here invents a value: a reading that is missing or invalid comes back as null, and a
// null is drawn as a gap, never as zero.
import type { Sample } from "../../../bench";
import { latencyReading, queueReading } from "../../../readings";

export const MAX_POINTS = 600;
/** A jump in t larger than this (seconds) breaks a trail, ribbon or stream; it is never bridged. */
export const GAP_S = 1.5;

export interface Pt {
  row: Sample;
  /** True when the previous recorded second is more than GAP_S seconds earlier (or this is the first point). */
  gapBefore: boolean;
}

/** The last `max` recorded seconds, each flagged when a gap sits in front of it. */
export function recentRows(rows: readonly Sample[], max = MAX_POINTS): Pt[] {
  const out: Pt[] = [];
  const start = Math.max(0, rows.length - max);
  for (let i = start; i < rows.length; i++) {
    const gapBefore = i === 0 ? true : rows[i].t - rows[i - 1].t > GAP_S;
    out.push({ row: rows[i], gapBefore });
  }
  return out;
}

export const isNonNeg = (v: unknown): v is number => typeof v === "number" && Number.isFinite(v) && v >= 0;
export const isPos = (v: unknown): v is number => typeof v === "number" && Number.isFinite(v) && v > 0;

/** Mean latency of the second in microseconds (readings.ts latencyReading), or null when unavailable or invalid. */
export function latencyUs(r: Sample): number | null {
  const x = latencyReading(r);
  return x.state === "ok" && x.value != null ? x.value : null;
}

/** Average queue depth of the second (qd_avg), or null when invalid. */
export function qdAvg(r: Sample): number | null {
  const x = queueReading(r);
  return x.state === "ok" && x.value != null ? x.value : null;
}

/** IOPS of the second (reads + writes), or null when either count is invalid. */
export function totalIops(r: Sample): number | null {
  return isNonNeg(r.r_iops) && isNonNeg(r.w_iops) ? r.r_iops + r.w_iops : null;
}

/**
 * Per-direction latency statistic in microseconds. A direction with no operations this second has no latency:
 * null, not 0. A stat that is not a positive finite number is also null (log axes cannot draw it).
 */
export function dirLatency(r: Sample, dir: "r" | "w", stat: "avg" | "p50" | "p99"): number | null {
  const ops = dir === "r" ? r.r_iops : r.w_iops;
  if (!(isNonNeg(ops) && ops > 0)) return null;
  const v = r[`${dir}_${stat}` as "r_avg" | "r_p50" | "r_p99" | "w_avg" | "w_p50" | "w_p99"];
  return isPos(v) ? v : null;
}

/** Bytes per second in one direction. Zero operations means zero bytes (a measured zero); a bad number is null. */
export function dirBytes(r: Sample, dir: "r" | "w"): number | null {
  const v = dir === "r" ? r.r_bps : r.w_bps;
  return isNonNeg(v) ? v : null;
}

/** Sequential share of the second in percent (0..100), or null when invalid. */
export function seqPct(r: Sample): number | null {
  return isNonNeg(r.seq_pct) && r.seq_pct <= 100 ? r.seq_pct : null;
}

/** Keep the index of the first point after a gap, so a trail or ribbon restarts there. */
export function sameSeries(a: Pt | undefined, b: Pt): boolean {
  return !!a && !b.gapBefore;
}

/** Human-readable size label for a byte count (512 B, 4 KB, 1 MB). */
export function sizeLabel(bytes: number): string {
  if (bytes >= 1 << 20) return `${Math.round(bytes / (1 << 20))} MB`;
  if (bytes >= 1024) return `${Math.round(bytes / 1024)} KB`;
  return `${Math.round(bytes)} B`;
}

/**
 * Wall-clock time of a recorded second (unix seconds) in local time, HH:MM:SS. The one time label the live charts
 * use on their axes, so a reader never has to decode a raw timestamp.
 */
export function clockLabel(t: number): string {
  const d = new Date(t * 1000);
  const p = (v: number) => String(v).padStart(2, "0");
  return `${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`;
}

/** Rate in MB/s with a fixed two-decimal style for captions and the aria text. */
export const mbps = (bps: number): string => `${(bps / 1e6).toFixed(bps >= 1e8 ? 0 : 1)} MB/s`;
