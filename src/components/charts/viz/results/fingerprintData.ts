// Drive fingerprint: one radial glyph per run (or drive), built from its latency ladder and its IOPS.
// Scales are FIXED so glyphs compare across a grid of drives: latency spokes are log10(us) over [1 us, 10 s],
// the IOPS spoke is log10(IOPS) over [100, 10 000 000]. A missing rung is a gap in its spoke, never zero.

import type { BenchResult } from "../../../../types";
import { histPercentileUs, LADDER } from "./vizMath";

export const FP_LAT_MIN_LOG = 0; // log10(1 us)
export const FP_LAT_MAX_LOG = 7; // log10(10 s)
export const FP_IOPS_MIN_LOG = 2; // log10(100)
export const FP_IOPS_MAX_LOG = 7; // log10(10 000 000)

export interface FingerprintSpoke {
  label: string;
  /** 0..1 along the spoke, or null for a gap. */
  r: number | null;
  /** The raw value (us for latency rungs, IOPS for the last spoke), for the tooltip. */
  raw: number | null;
}

export interface Fingerprint {
  name: string;
  spokes: FingerprintSpoke[];
  /** Spokes with a value / total spokes. */
  complete: number;
  total: number;
}

function clamp01(x: number): number {
  return Math.max(0, Math.min(1, x));
}

/** Position of a value on a fixed log10 domain, 0..1. */
export function logPosition(v: number, lo: number, hi: number): number {
  return clamp01((Math.log10(v) - lo) / (hi - lo));
}

/** Fingerprint of one row: its histogram ladder (or fastest-pass ladder when that is all there is) plus IOPS. */
export function fingerprint(row: BenchResult): Fingerprint {
  const spokes: FingerprintSpoke[] = LADDER.map((g) => {
    let us: number | null = null;
    if (row.hist64 && row.hist64.length) us = histPercentileUs(row.hist64 as [number, number][], g.q);
    else if (row.pooled_lat) {
      const v = (row.pooled_lat as unknown as Record<string, unknown>)[g.key];
      us = typeof v === "number" && v > 0 ? v : null;
    }
    const ok = us != null && us > 0;
    // Inverted: a faster (smaller) latency sits further out, so outward is better on every spoke.
    return { label: g.label, r: ok ? 1 - logPosition(us as number, FP_LAT_MIN_LOG, FP_LAT_MAX_LOG) : null, raw: ok ? us : null };
  });
  const iops = (row as unknown as { iops?: unknown }).iops;
  const ok = typeof iops === "number" && iops > 0;
  spokes.push({ label: "IOPS", r: ok ? logPosition(iops as number, FP_IOPS_MIN_LOG, FP_IOPS_MAX_LOG) : null, raw: ok ? (iops as number) : null });
  const complete = spokes.filter((s) => s.r != null).length;
  return { name: row.name, spokes, complete, total: spokes.length };
}

/** Polygon points for a glyph of radius R centred at (cx, cy); gaps are skipped and reported as breaks. */
export function glyphPath(spokes: FingerprintSpoke[], cx: number, cy: number, R: number): string[] {
  const n = spokes.length;
  return spokes.map((s, i) => {
    const a = -Math.PI / 2 + (i / n) * Math.PI * 2;
    const r = (s.r ?? 0) * R;
    return `${(cx + Math.cos(a) * r).toFixed(2)},${(cy + Math.sin(a) * r).toFixed(2)}`;
  });
}
