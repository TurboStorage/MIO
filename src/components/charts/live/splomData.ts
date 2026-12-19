// Data prep for the scatterplot matrix (Splom.tsx): every signal's value per recorded second, in the axis domain
// (log10 for log signals), with each signal's domain. Pure, so node tests run it. A value that cannot be read is null
// and the seconds with a null are gaps in that cell; a cell's n counts only seconds where both of its signals exist.
import type { Sample } from "../../../bench";
import { SPLOM_SIGNALS, signalValue, coverage, type JoinedSec } from "./sysSignals";

export interface SplomData {
  ts: number[];
  /** values[signal][row] in the axis domain. */
  values: (number | null)[][];
  domain: { lo: number; hi: number }[];
  /** Seconds where every signal has a value (the matrix's complete-case n). */
  complete: number;
  perSignal: { n: number; gaps: number }[];
}

export function prepSplom(rows: readonly Sample[], joined: readonly JoinedSec[]): SplomData {
  const signals = SPLOM_SIGNALS;
  const values = signals.map((s) => rows.map((r, i) => signalValue(s, r, joined[i])));
  const domain = values.map((vs) => {
    const valid = vs.filter((v): v is number => v != null);
    if (!valid.length) return { lo: 0, hi: 1 };
    let lo = Math.min(...valid);
    let hi = Math.max(...valid);
    if (hi - lo < 1e-9) {
      lo -= 0.5;
      hi += 0.5;
    }
    return { lo, hi };
  });
  let complete = 0;
  for (let i = 0; i < rows.length; i++) if (values.every((vs) => vs[i] != null)) complete++;
  return {
    ts: rows.map((r) => r.t),
    values,
    domain,
    complete,
    perSignal: values.map((vs) => {
      const c = coverage(vs);
      return { n: c.n, gaps: c.gaps };
    }),
  };
}

/** Plot-area margins inside each cell (CSS px): left holds the y ticks, bottom holds the x ticks. */
export const SPLOM_PAD = { l: 30, r: 10, t: 12, b: 16 } as const;

/** The plot rectangle of a cell w x h CSS px: origin at the top-left of the plot, and its width and height. */
export function plotRect(w: number, h: number): { x0: number; y0: number; pw: number; ph: number } {
  return {
    x0: SPLOM_PAD.l,
    y0: SPLOM_PAD.t,
    pw: Math.max(1, w - SPLOM_PAD.l - SPLOM_PAD.r),
    ph: Math.max(1, h - SPLOM_PAD.t - SPLOM_PAD.b),
  };
}

/** Domain value at a horizontal pixel (left to right increases) in a plot of origin x0 and width pw. */
export function xToDomain(px: number, x0: number, pw: number, lo: number, hi: number): number {
  return lo + ((px - x0) / pw) * (hi - lo);
}

/** Domain value at a vertical pixel (top to bottom decreases) in a plot of origin y0 and height ph. */
export function yToDomain(py: number, y0: number, ph: number, lo: number, hi: number): number {
  return lo + (1 - (py - y0) / ph) * (hi - lo);
}

/**
 * The IOPS x kernel CPU pair is already drawn by CpuCostTrail (kernel CPU % against IOPS, per second), so the matrix
 * shows that pair as a pointer, not a second copy of the chart. True for either order of the two cells.
 */
export function isCostTrailPair(a: string, b: string): boolean {
  return (a === "iops" && b === "kern") || (a === "kern" && b === "iops");
}
