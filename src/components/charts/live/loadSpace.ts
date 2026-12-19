// Data prep for LoadSpace3D: one point per recorded second in (log10 IOPS, queue depth, log10 latency) space.
// Pure. A second missing any of the three values is skipped and the trail breaks before the next drawn point.
import type { Workload } from "../../../bench";
import { latencyUs, qdAvg, totalIops, type Pt } from "./series";

export interface LoadPoint {
  /** log10 of total IOPS. */
  x: number;
  /** Average queue depth. */
  y: number;
  /** log10 of mean latency in microseconds. */
  z: number;
  w: Workload;
  t: number;
  iops: number;
  latencyUs: number;
  qd: number;
  /** A gap sits in front of this point (or an invalid second was skipped): the trail must not join to the previous point. */
  breakBefore: boolean;
}

/** Little's law check for the current second: L (measured QD) against lambda * W (IOPS x mean latency). */
export interface Littles {
  measuredQd: number;
  predictedQd: number;
  iops: number;
  latencyUs: number;
}

export interface LoadSpaceData {
  points: LoadPoint[];
  current: LoadPoint | null;
  /** Upper bound of the queue-depth axis (a multiple of 4, at least 4). */
  qdMax: number;
  /** Fitted log10 ranges of the IOPS and latency axes: the data extent plus a pad. Ticks name exactly these values. */
  domain: { x: [number, number]; z: [number, number] };
  littles: Littles | null;
}

/** Domain used before any point exists: 1 to 10^7 IOPS and 1 us to 10^8 us (100 s). */
export const DEFAULT_LOG_IOPS: [number, number] = [0, 7];
export const DEFAULT_LOG_LAT: [number, number] = [0, 8];
/** Decades of air on each side of the data, and the least span an axis is given (a flat trail still reads). */
const DOMAIN_PAD = 0.25;
const MIN_SPAN = 1;

/** Fit a log10 axis to the values: their extent plus a pad, at least MIN_SPAN wide (widened around the centre). */
export function fitDomain(values: readonly number[], fallback: [number, number]): [number, number] {
  if (!values.length) return fallback;
  let lo = Math.min(...values) - DOMAIN_PAD;
  let hi = Math.max(...values) + DOMAIN_PAD;
  if (hi - lo < MIN_SPAN) {
    const c = (lo + hi) / 2;
    lo = c - MIN_SPAN / 2;
    hi = c + MIN_SPAN / 2;
  }
  return [lo, hi];
}

export interface AxisTick {
  /** Position on the log10 axis. */
  log: number;
  /** The value the tick names (10^log, written as its own 1-2-5 step). */
  value: number;
}

/**
 * Ticks inside a fitted log10 domain. A domain of two or more decades gets the whole decades only. A narrower one also
 * gets the 2x and 5x steps of each decade, so it keeps at least three labels (every domain is at least one decade
 * wide, and a 1-2-5 step has three ticks per decade). Each tick's position is the log of the value it names.
 */
export function logTicks(d: [number, number]): AxisTick[] {
  const steps = d[1] - d[0] < 2 ? [1, 2, 5] : [1];
  const out: AxisTick[] = [];
  for (let p = Math.floor(d[0]) - 1; p <= Math.ceil(d[1]) + 1; p++) {
    for (const m of steps) {
      const log = p + Math.log10(m);
      if (log >= d[0] && log <= d[1]) out.push({ log, value: m * 10 ** p });
    }
  }
  return out.sort((a, b) => a.log - b.log);
}

/** A latency in microseconds as a tick label: µs below 1 ms, ms below 1 s, then s. */
export function formatMicros(us: number): string {
  if (us < 1e3) return `${us} µs`;
  if (us < 1e6) return `${us / 1e3} ms`;
  return `${us / 1e6} s`;
}

export function prepLoadSpace(pts: readonly Pt[]): LoadSpaceData {
  const points: LoadPoint[] = [];
  let pending = false;
  for (const p of pts) {
    const iops = totalIops(p.row);
    const lat = latencyUs(p.row);
    const qd = qdAvg(p.row);
    if (iops == null || iops <= 0 || lat == null || qd == null) {
      pending = true;
      continue;
    }
    points.push({
      x: Math.log10(iops),
      y: qd,
      z: Math.log10(lat),
      w: p.row.w,
      t: p.row.t,
      iops,
      latencyUs: lat,
      qd,
      breakBefore: p.gapBefore || pending,
    });
    pending = false;
  }
  const current = points.length ? points[points.length - 1] : null;
  let qdMax = 4;
  for (const p of points) if (p.y > qdMax) qdMax = Math.ceil(p.y / 4) * 4;
  const littles = current
    ? { measuredQd: current.qd, predictedQd: (current.iops * current.latencyUs) / 1e6, iops: current.iops, latencyUs: current.latencyUs }
    : null;
  const domain = {
    x: fitDomain(points.map((p) => p.x), DEFAULT_LOG_IOPS),
    z: fitDomain(points.map((p) => p.z), DEFAULT_LOG_LAT),
  };
  return { points, current, qdMax, domain, littles };
}
