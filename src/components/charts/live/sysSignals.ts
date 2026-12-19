// Per-second signals for the CPU, process and matrix charts. Pure: no React, DOM or three.js, so node tests run it.
// Rule: a value that cannot be read is null. A null is a gap in a chart, never zero. A second with no system frame
// (the sampler was quiet or late) has null CPU values; a second with no process row has no process bands.
import type { Sample } from "../../../bench";
import type { ProcRate, SysFrame } from "../../../types";
import { dirBytes, dirLatency, GAP_S, isNonNeg, isPos, qdAvg, seqPct, totalIops } from "./series";
import { median } from "./matrices";

/** A system frame joins a recorded second when it is at most this far away (seconds). */
export const JOIN_TOL_S = 0.5;

export interface JoinedSec {
  t: number;
  cpuTotal: number | null;
  cpuKernel: number | null;
  cpuUser: number | null;
  cores: number | null;
  /** Busiest processes this second (top-N cut in the backend), or null when no frame joined. */
  procs: ProcRate[] | null;
}

/** Join each recorded second to the nearest system frame within JOIN_TOL_S. Frames must be sorted by t (they arrive so). */
export function joinSys(rows: readonly Sample[], frames: readonly SysFrame[]): JoinedSec[] {
  return rows.map((r) => {
    const f = nearestFrame(frames, r.t);
    if (!f) return { t: r.t, cpuTotal: null, cpuKernel: null, cpuUser: null, cores: null, procs: null };
    const c = f.cpu;
    return {
      t: r.t,
      cpuTotal: finitePct(c?.total_pct),
      cpuKernel: finitePct(c?.kernel_pct),
      cpuUser: finitePct(c?.user_pct),
      cores: c && Number.isInteger(c.cores) && c.cores > 0 ? c.cores : null,
      procs: Array.isArray(f.proc_io) ? f.proc_io : null,
    };
  });
}

function finitePct(v: number | null | undefined): number | null {
  return typeof v === "number" && Number.isFinite(v) && v >= 0 && v <= 100 ? v : null;
}

function nearestFrame(frames: readonly SysFrame[], tSec: number): SysFrame | null {
  let lo = 0;
  let hi = frames.length;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (frames[mid].t / 1000 < tSec) lo = mid + 1;
    else hi = mid;
  }
  let best: SysFrame | null = null;
  let bestD = Infinity;
  for (const i of [lo - 1, lo]) {
    if (i < 0 || i >= frames.length) continue;
    const d = Math.abs(frames[i].t / 1000 - tSec);
    if (d < bestD) {
      bestD = d;
      best = frames[i];
    }
  }
  return best && bestD <= JOIN_TOL_S ? best : null;
}

/** Drive bytes per second (reads + writes), or null when either direction is invalid. */
export function totalBytes(r: Sample): number | null {
  const a = dirBytes(r, "r");
  const b = dirBytes(r, "w");
  return a != null && b != null ? a + b : null;
}

/**
 * CPU ms per GB = (busy CPU time across all cores in that second, in ms) / (bytes moved that second / 1e9).
 * Busy CPU time across all cores = (total CPU % / 100) x logical processors x 1000 ms, because the sampler's CPU %
 * is a share of the whole machine's capacity (GetSystemTimes busy share, sys_cpu.rs), not of one core.
 * Bytes are r_bps + w_bps (bytes per second, not MB), and GB is 1e9 bytes (the same GB as the MB/s tiles' 1e6).
 * Null when any input is missing, or when no bytes moved (the cost of nothing is not defined).
 * Both the CpuCostTrail caption and the SparkGrid tile call this one function.
 */
export function cpuMsPerGb(cpuTotal: number | null, cores: number | null, bytesPerSec: number | null): number | null {
  if (cpuTotal == null || cores == null || bytesPerSec == null || !(bytesPerSec > 0)) return null;
  const cpuMsPerSec = (cpuTotal / 100) * cores * 1000;
  return cpuMsPerSec / (bytesPerSec / 1e9);
}

/** One CPU-cost point: IOPS, kernel CPU %, and CPU ms per GB. Null fields are gaps. */
export interface CostPoint {
  t: number;
  iops: number | null;
  kernel: number | null;
  msPerGb: number | null;
  cpuTotal: number | null;
}

export function costPoints(rows: readonly Sample[], joined: readonly JoinedSec[]): CostPoint[] {
  return rows.map((r, i) => {
    const j = joined[i];
    const bytes = totalBytes(r);
    return {
      t: r.t,
      iops: totalIops(r),
      kernel: j.cpuKernel,
      cpuTotal: j.cpuTotal,
      msPerGb: cpuMsPerGb(j.cpuTotal, j.cores, bytes),
    };
  });
}

export interface Signal {
  key: string;
  label: string;
  unit: string;
  /** Log axis: the value must be positive; zero or negative is a gap. */
  log: boolean;
  get(r: Sample, j: JoinedSec | undefined): number | null;
}

const worstP99 = (r: Sample): number | null => {
  const a = dirLatency(r, "r", "p99");
  const b = dirLatency(r, "w", "p99");
  return a != null && b != null ? Math.max(a, b) : (a ?? b);
};

/** The seven per-second signals the scatterplot matrix uses. */
export const SPLOM_SIGNALS: Signal[] = [
  { key: "iops", label: "IOPS", unit: "IOPS", log: true, get: (r) => totalIops(r) },
  { key: "mbps", label: "MB/s", unit: "MB/s", log: true, get: (r) => { const b = totalBytes(r); return b != null ? b / 1e6 : null; } },
  { key: "size", label: "Avg size", unit: "KB", log: true, get: (r) => (isPos(r.size_avg) ? r.size_avg / 1024 : null) },
  { key: "qd", label: "Queue depth", unit: "", log: true, get: (r) => { const q = qdAvg(r); return q != null && q > 0 ? q : null; } },
  { key: "p99", label: "p99 latency", unit: "µs", log: true, get: worstP99 },
  { key: "busy", label: "Busy", unit: "%", log: false, get: (r) => (isNonNeg(r.busy) && r.busy <= 100 ? r.busy : null) },
  { key: "kern", label: "Kernel CPU", unit: "%", log: false, get: (_r, j) => j?.cpuKernel ?? null },
];

/** Every live signal for the sparkline grid: the SPLOM set plus CPU split, sequential share and CPU cost. */
export const SPARK_SIGNALS: Signal[] = [
  ...SPLOM_SIGNALS,
  { key: "cpu", label: "Total CPU", unit: "%", log: false, get: (_r, j) => j?.cpuTotal ?? null },
  { key: "user", label: "User CPU", unit: "%", log: false, get: (_r, j) => j?.cpuUser ?? null },
  { key: "seq", label: "Sequential", unit: "%", log: false, get: (r) => seqPct(r) },
  { key: "cost", label: "CPU ms per GB", unit: "ms/GB", log: true, get: (r, j) => cpuMsPerGb(j?.cpuTotal ?? null, j?.cores ?? null, totalBytes(r)) },
];

/** Log-axis transform for a signal value; a non-positive value on a log signal is null (a gap). */
export function signalValue(s: Signal, r: Sample, j: JoinedSec | undefined): number | null {
  const v = s.get(r, j);
  if (v == null || !Number.isFinite(v)) return null;
  if (s.log) return v > 0 ? Math.log10(v) : null;
  return v;
}

export interface Box {
  x0: number;
  x1: number;
  y0: number;
  y1: number;
}

/** Seconds whose two signal values both fall inside the box (values already in the axis domain). */
export function brushSeconds(ts: readonly number[], xs: readonly (number | null)[], ys: readonly (number | null)[], box: Box): Set<number> {
  const lo = (a: number, b: number) => Math.min(a, b);
  const hi = (a: number, b: number) => Math.max(a, b);
  const out = new Set<number>();
  const x0 = lo(box.x0, box.x1);
  const x1 = hi(box.x0, box.x1);
  const y0 = lo(box.y0, box.y1);
  const y1 = hi(box.y0, box.y1);
  ts.forEach((t, i) => {
    const x = xs[i];
    const y = ys[i];
    if (x == null || y == null) return;
    if (x >= x0 && x <= x1 && y >= y0 && y <= y1) out.add(t);
  });
  return out;
}

/** Coverage of a series: how many seconds have a value, and how many are gaps. Drives the honest n in captions. */
export function coverage(values: readonly (number | null)[]): { n: number; gaps: number } {
  let n = 0;
  for (const v of values) if (v != null) n++;
  return { n, gaps: values.length - n };
}

/** Busiest processes over the window: total bytes per second summed over the seconds each process was listed. */
export function topProcesses(joined: readonly JoinedSec[], count: number): { pid: number; name: string; bytes: number; listedSeconds: number }[] {
  const acc = new Map<number, { pid: number; name: string; bytes: number; listedSeconds: number }>();
  for (const j of joined) {
    if (!j.procs) continue;
    for (const p of j.procs) {
      const b = p.r_bps + p.w_bps;
      const e = acc.get(p.pid) ?? { pid: p.pid, name: p.name, bytes: 0, listedSeconds: 0 };
      e.bytes += b;
      e.listedSeconds += 1;
      e.name = p.name;
      acc.set(p.pid, e);
    }
  }
  return [...acc.values()].sort((a, b) => b.bytes - a.bytes || a.pid - b.pid).slice(0, count);
}

export interface CostSummary {
  /** Seconds with both IOPS and kernel CPU (the trail's points). */
  n: number;
  gaps: number;
  msPerGbMedian: number | null;
  msPerGbN: number;
  kernelAtPeakIops: number | null;
  peakIops: number | null;
}

/** Caption numbers from the points: honest n and gaps; medians only over seconds with a CPU cost. */
export function summarizeCost(points: readonly CostPoint[]): CostSummary {
  const ok = points.filter((p) => p.iops != null && p.kernel != null);
  const cov = coverage(points.map((p) => (p.iops != null && p.kernel != null ? p.kernel : null)));
  const costs = points.map((p) => p.msPerGb).filter((v): v is number => v != null && Number.isFinite(v));
  let peak: CostPoint | null = null;
  for (const p of ok) if (!peak || (p.iops as number) > (peak.iops as number)) peak = p;
  return {
    n: ok.length,
    gaps: cov.gaps,
    msPerGbMedian: costs.length ? median(costs) : null,
    msPerGbN: costs.length,
    kernelAtPeakIops: peak ? peak.kernel : null,
    peakIops: peak ? peak.iops : null,
  };
}

export function costCaption(s: CostSummary): string {
  if (s.n === 0) return "CPU cost of I/O: no second yet with both IOPS and a system CPU reading (n = 0).";
  const cost = s.msPerGbMedian != null ? `median CPU cost ${s.msPerGbMedian.toFixed(s.msPerGbMedian >= 100 ? 0 : 1)} ms per GB (n = ${s.msPerGbN} seconds with bytes moved)` : "CPU cost per GB: no second with bytes moved and CPU yet";
  const peak = s.peakIops != null && s.kernelAtPeakIops != null ? `; at peak IOPS (${Math.round(s.peakIops)}) kernel CPU was ${s.kernelAtPeakIops.toFixed(1)}%` : "";
  return `${cost}${peak}. n = ${s.n} seconds, gaps = ${s.gaps}.`;
}


/**
 * Tile text for a signal's RAW value (the unit the signal is measured in, not its log10 axis value). SparkGrid passes
 * raw values here; passing a log-axis value is the bug that printed "3 IOPS" for 1000 IOPS.
 */
export function fmtSignal(s: Signal, v: number | null): string {
  if (v == null || !Number.isFinite(v)) return "no reading";
  if (s.key === "iops") return v >= 1000 ? `${(v / 1000).toFixed(1)}k IOPS` : `${Math.round(v)} IOPS`;
  if (s.key === "mbps") return `${v.toFixed(v >= 100 ? 0 : 1)} MB/s`;
  if (s.key === "size") return v >= 1024 ? `${(v / 1024).toFixed(1)} MB` : `${v.toFixed(v >= 10 ? 0 : 1)} KB`;
  if (s.key === "p99") return v >= 1000 ? `${(v / 1000).toFixed(1)} ms` : `${Math.round(v)} µs`;
  if (s.key === "cost") return `${v.toFixed(v >= 100 ? 0 : 1)} ms/GB`;
  if (s.key === "qd") return `QD ${v.toFixed(1)}`;
  return `${v.toFixed(v >= 10 ? 0 : 1)}${s.unit}`;
}

/** The raw readout of every sparkline tile at one recorded second: the same value the signal's own formula gives. */
export function readoutAt(rows: readonly Sample[], joined: readonly JoinedSec[], at: number): { key: string; text: string }[] {
  if (at < 0 || at >= rows.length) return SPARK_SIGNALS.map((s) => ({ key: s.key, text: "no reading" }));
  return SPARK_SIGNALS.map((s) => ({ key: s.key, text: fmtSignal(s, s.get(rows[at], joined[at])) }));
}

export const WHO_TOP = 6;

export interface WhoSummary {
  /** Seconds with a process list (a frame joined). */
  n: number;
  gaps: number;
  names: string[];
  scope: string;
  /** Share of the window's bytes that the listed processes account for (0..100), or null when nothing is listed. */
  listedSharePct: number | null;
}

export function summarizeWho(rows: readonly Sample[], joined: readonly JoinedSec[]): WhoSummary {
  const top = topProcesses(joined, WHO_TOP);
  const cov = coverage(joined.map((j) => (j.procs ? 1 : null)));
  let listed = 0;
  let all = 0;
  joined.forEach((j, i) => {
    const b = totalBytes(rows[i]);
    if (b != null) all += b;
    if (j.procs) for (const p of j.procs) if (top.some((t) => t.pid === p.pid)) listed += p.r_bps + p.w_bps;
  });
  return {
    n: cov.n,
    gaps: cov.gaps,
    names: top.map((t) => t.name),
    scope: joined.find((j) => j.procs && j.procs.length)?.procs?.[0]?.scope ?? "",
    listedSharePct: all > 0 ? Math.min(100, (100 * listed) / all) : null,
  };
}

export function whoCaption(s: WhoSummary): string {
  if (s.n === 0) return "Who loads the drive: no second yet with a process list (n = 0).";
  const names = s.names.length ? s.names.slice(0, 3).join(", ") : "no process listed";
  const share = s.listedSharePct != null ? ` The listed processes carry ${s.listedSharePct.toFixed(0)}% of the window's drive bytes.` : "";
  const scope = s.scope === "windows-transfer" ? " Process bytes are Windows I/O transfer counts (all I/O kinds), so they can exceed the drive's bytes." : "";
  return `Top ${WHO_TOP} by bytes: ${names}.${share} n = ${s.n} seconds with a process list, gaps = ${s.gaps}.${scope}`;
}


const W = 240;
const H = 46;

/** Each signal's series over the recorded seconds, with its coverage. */
export function sparkSeries(rows: readonly Sample[], joined: readonly JoinedSec[]) {
  return SPARK_SIGNALS.map((s) => {
    const values = rows.map((r, i) => signalValue(s, r, joined[i]));
    return { signal: s, values, cov: coverage(values) };
  });
}

/** Polyline points for one tile, split into runs at gaps and at recording gaps (GAP_S). */
export function sparkRuns(rows: readonly Sample[], values: readonly (number | null)[], lo: number, hi: number): string[] {
  const runs: string[] = [];
  let cur: string[] = [];
  const span = hi - lo || 1;
  const n = rows.length;
  values.forEach((v, i) => {
    const gap = i > 0 && rows[i].t - rows[i - 1].t > GAP_S;
    if (v == null || gap) {
      if (cur.length) runs.push(cur.join(" "));
      cur = [];
      if (v == null) return;
    }
    const x = n <= 1 ? W / 2 : (i / (n - 1)) * W;
    const y = H - 3 - ((v - lo) / span) * (H - 6);
    cur.push(`${x.toFixed(1)},${y.toFixed(1)}`);
  });
  if (cur.length) runs.push(cur.join(" "));
  return runs;
}

