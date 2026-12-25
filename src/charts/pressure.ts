import type { BenchResult } from "../types";
import { hasResult, tailValid } from "../benchValidity";

export interface PressureMetrics {
  offered_iops?: number | null;
  arrivals_scheduled?: number | null;
  arrivals_attempted?: number | null;
  arrivals_issued?: number | null;
  arrival_completions?: number | null;
  arrival_latency?: PressureLatency | null;
  completions?: number | null;
  failures?: number | null;
  late?: number | null;
  unserved?: number | null;
  achieved_iops?: number | null;
  latency_basis?: "intended_time" | "submit_time" | string | null;
}

export interface PressureLatency {
  ops: number;
  p50_us?: number | null;
  p99_us?: number | null;
  p999_us?: number | null;
  p9999_us?: number | null;
  p99999_us?: number | null;
  hist?: number[] | null;
  hist64?: [number, number][] | null;
}

export interface PressurePass {
  warmup?: boolean;
  start_ms?: number;
  end_ms?: number;
  iops: number;
  p50_us: number;
  p99_us: number;
  p999_us?: number | null;
  p9999_us?: number | null;
  p99999_us?: number | null;
  ops_r?: number;
  ops_w?: number;
  qd_device?: number;
  pressure?: PressureMetrics | null;
  hist?: number[];
  lat?: { ops?: number; hist?: number[] | null; hist64?: [number, number][] | null } | null;
}

export type PressureResult = BenchResult & { pressure?: PressureMetrics | null; pass_detail?: PressurePass[] };

export interface PressurePoint {
  result: PressureResult;
  label: string;
  workloadKey: string;
  workloadLabel: string;
  x: number;
  offered: number | null;
  achieved: number;
  completed: number;
  latencySamples: number;
  scheduled: number | null;
  attempted: number | null;
  issued: number | null;
  late: number | null;
  unserved: number | null;
  failures: number | null;
  inflight: number | null;
  latencyBasis: string | null;
  windowStartMs: number | null;
  windowEndMs: number | null;
  windowDurationMs: number | null;
  p50: number;
  p99: number;
  p999: number;
  p9999: number;
  p99999: number;
  latencyRecorded: boolean;
  hist: number[];
  arrivalLatency: PressureLatency | null;
  arrivalCompletions: number | null;
}

export interface MatchedPressureCurves {
  a: PressurePoint[];
  b: PressurePoint[];
  matchedLoads: number[];
  excludedLoads: number[];
}

/** Only overlay common load points with the same workload, timing basis, and near-equal measured windows. */
export function matchPressureCurves(a: PressurePoint[], b: PressurePoint[], workloadKey: string, maxWindowDeltaMs = 1000): MatchedPressureCurves {
  const aWork = a.filter((point) => point.workloadKey === workloadKey);
  const bWork = b.filter((point) => point.workloadKey === workloadKey);
  const aLoads = new Set(aWork.map((point) => point.x));
  const bLoads = new Set(bWork.map((point) => point.x));
  const common = [...aLoads].filter((load) => bLoads.has(load)).sort((x, y) => x - y);
  const matchedLoads: number[] = [];
  const matchedA: PressurePoint[] = [];
  const matchedB: PressurePoint[] = [];
  for (const load of common) {
    const left = aWork.filter((point) => point.x === load);
    const right = bWork.filter((point) => point.x === load);
    const basisA = new Set(left.map((point) => point.latencyBasis ?? "unrecorded"));
    const basisB = new Set(right.map((point) => point.latencyBasis ?? "unrecorded"));
    const durationsA = left.map((point) => point.windowDurationMs).filter((duration): duration is number => duration != null);
    const durationsB = right.map((point) => point.windowDurationMs).filter((duration): duration is number => duration != null);
    const median = (values: number[]) => { const sorted = [...values].sort((x, y) => x - y); return sorted.length ? sorted[Math.floor(sorted.length / 2)] : null; };
    const durationA = median(durationsA), durationB = median(durationsB);
    if (basisA.size !== 1 || basisB.size !== 1 || [...basisA][0] === "unrecorded" || [...basisA][0] !== [...basisB][0] || durationA == null || durationB == null || durationA <= 0 || durationB <= 0 || Math.abs(durationA - durationB) > maxWindowDeltaMs) continue;
    const eligibleA = left.filter((point) => point.windowDurationMs != null && Math.abs(point.windowDurationMs - durationB) <= maxWindowDeltaMs);
    const eligibleB = right.filter((point) => point.windowDurationMs != null && Math.abs(point.windowDurationMs - durationA) <= maxWindowDeltaMs);
    if (!eligibleA.length || !eligibleB.length) continue;
    matchedLoads.push(load);
    matchedA.push(...eligibleA);
    matchedB.push(...eligibleB);
  }
  const matched = new Set(matchedLoads);
  return {
    a: matchedA,
    b: matchedB,
    matchedLoads,
    excludedLoads: common.filter((load) => !matched.has(load)),
  };
}

export interface PressureRepeatSummary {
  load: number;
  n: number;
  min: number;
  q1: number;
  median: number;
  q3: number;
  max: number;
}

export function summarizePressureRepeats(points: PressurePoint[], field: "p50" | "p99" | "p999" | "p9999" | "p99999"): PressureRepeatSummary[] {
  const groups = new Map<number, number[]>();
  for (const point of points) if (point[field] > 0) groups.set(point.x, [...(groups.get(point.x) ?? []), point[field]]);
  const quantile = (values: number[], q: number) => {
    const rank = (values.length - 1) * q;
    const low = Math.floor(rank), high = Math.ceil(rank);
    return values[low] + (values[high] - values[low]) * (rank - low);
  };
  return [...groups].map(([load, values]) => {
    values.sort((a, b) => a - b);
    return { load, n: values.length, min: values[0], q1: quantile(values, 0.25), median: quantile(values, 0.5), q3: quantile(values, 0.75), max: values[values.length - 1] };
  }).sort((a, b) => a.load - b.load);
}

export function latencyBudgetCompliance(point: PressurePoint, budgetUs: number, requiredFraction = 0.999): { inBudget: number; scheduled: number; fraction: number; sampleSufficient: boolean; meets: boolean } | null {
  if (!(budgetUs > 0) || point.scheduled == null || point.scheduled <= 0 || !point.arrivalLatency) return null;
  let inBudget = 0;
  const sparse = point.arrivalLatency.hist64;
  if (sparse?.length) {
    for (const [bucket, count] of sparse) if (Math.pow(2, (bucket + 1) / 64) <= budgetUs) inBudget += count;
  } else if (point.arrivalLatency.hist?.length) {
    for (let index = 0; index < point.arrivalLatency.hist.length; index++) {
      if (Math.pow(2, (index + 1) / 8) <= budgetUs) inBudget += point.arrivalLatency.hist[index];
    }
  } else return null;
  const scheduled = point.scheduled;
  const fraction = Math.min(scheduled, inBudget) / scheduled;
  const sampleSufficient = scheduled >= 10000;
  return { inBudget: Math.min(scheduled, inBudget), scheduled, fraction, sampleSufficient, meets: sampleSufficient && fraction >= requiredFraction };
}

function displayHistogram(latency: PressureLatency | null, fallback: number[]): number[] {
  if (latency?.hist?.length) return latency.hist;
  if (!latency?.hist64?.length) return fallback;
  const hist = new Array<number>(192).fill(0);
  for (const [bucket, count] of latency.hist64) hist[Math.max(0, Math.min(191, Math.floor(bucket / 8)))] += count;
  return hist;
}

function histogramPercentile(latency: PressureLatency | null, p: number): number {
  if (latency?.hist?.length) {
    const total = latency.hist.reduce((sum, count) => sum + count, 0);
    let seen = 0;
    for (let index = 0; index < latency.hist.length; index++) {
      seen += latency.hist[index];
      if (seen >= Math.ceil(total * p / 100)) return Math.pow(2, (index + 1) / 8);
    }
  }
  if (latency?.hist64?.length) {
    const sorted = [...latency.hist64].sort((a, b) => a[0] - b[0]);
    const total = sorted.reduce((sum, [, count]) => sum + count, 0);
    let seen = 0;
    for (const [bucket, count] of sorted) {
      seen += count;
      if (seen >= Math.ceil(total * p / 100)) return Math.pow(2, (bucket + 1) / 64);
    }
  }
  return 0;
}

const validTailPercentile = (value: number, count: number, p: number) => value > 0 && tailValid(count, p / 100) ? value : 0;

const finite = (n: number | null | undefined): number | null => typeof n === "number" && Number.isFinite(n) && n >= 0 ? n : null;

/** Uses offered IOPS for paced rows, and achieved IOPS for uncapped sweeps. */
export function latencyPressurePoints(results: BenchResult[]): PressurePoint[] {
  const points = results.filter((result) => !result.pre && hasResult(result.flags)).flatMap((row) => {
    const result = row as PressureResult;
    const measuredPasses = ((result.pass_detail ?? []) as unknown as PressurePass[]).filter((pass) => !pass.warmup);
    const passRows = measuredPasses.filter((pass) => pass.pressure);
    const samples = passRows.length ? passRows.map((pass, index) => ({
      label: `${result.name} · pass ${index + 1}`,
      metrics: pass.pressure!,
      achievedIops: pass.iops,
      inflight: pass.qd_device,
      p50: pass.pressure?.arrival_latency ? pass.pressure.arrival_latency.p50_us ?? 0 : pass.p50_us,
      p99: pass.pressure?.arrival_latency ? pass.pressure.arrival_latency.p99_us ?? 0 : pass.p99_us,
      p999: pass.pressure?.arrival_latency ? pass.pressure.arrival_latency.p999_us ?? 0 : pass.p999_us ?? 0,
      p9999: pass.pressure?.arrival_latency ? pass.pressure.arrival_latency.p9999_us ?? 0 : pass.p9999_us ?? 0,
      p99999: pass.pressure?.arrival_latency ? pass.pressure.arrival_latency.p99999_us ?? 0 : pass.p99999_us ?? 0,
      completions: (pass.ops_r ?? 0) + (pass.ops_w ?? 0),
      hist: displayHistogram(pass.pressure?.arrival_latency ?? null, pass.lat?.hist ?? pass.hist ?? []),
      passLatency: pass.lat,
      arrivalLatency: pass.pressure?.arrival_latency ?? null,
      arrivalCompletions: pass.pressure?.arrival_completions ?? null,
      startMs: pass.start_ms,
      endMs: pass.end_ms,
    })) : measuredPasses.length ? [] : [{
      label: result.name,
      metrics: result.pressure,
      achievedIops: result.iops,
      inflight: result.qd_device,
      p50: result.pressure?.arrival_latency ? result.pressure.arrival_latency.p50_us ?? 0 : result.p50_us,
      p99: result.pressure?.arrival_latency ? result.pressure.arrival_latency.p99_us ?? 0 : result.p99_us,
      p999: result.pressure?.arrival_latency ? result.pressure.arrival_latency.p999_us ?? 0 : result.p999_us,
      p9999: result.pressure?.arrival_latency ? result.pressure.arrival_latency.p9999_us ?? 0 : result.p9999_us,
      p99999: result.pressure?.arrival_latency ? result.pressure.arrival_latency.p99999_us ?? 0 : result.p99999_us,
      completions: result.ops_r + result.ops_w,
      hist: displayHistogram(result.pressure?.arrival_latency ?? null, result.hist ?? []),
      passLatency: undefined,
      arrivalLatency: result.pressure?.arrival_latency ?? null,
      arrivalCompletions: result.pressure?.arrival_completions ?? null,
      startMs: result.start_ms,
      endMs: result.end_ms,
    }];
    return samples.map((sample) => {
    const metrics = sample.metrics;
    const offered = finite(metrics?.offered_iops) ?? finite(result.test_spec?.rate_iops) ?? finite(result.rate_iops);
    const scheduled = finite(metrics?.arrivals_scheduled);
    const late = finite(metrics?.late);
    const unserved = finite(metrics?.unserved);
      const completed = finite(metrics?.completions) ?? Math.max(0, sample.completions);
      const latencySamples = finite(sample.arrivalLatency?.ops) ?? completed;
      const highTailHistogram = sample.arrivalLatency ?? (sample.passLatency ? { ops: sample.passLatency.ops ?? 0, hist: sample.passLatency.hist ?? undefined, hist64: sample.passLatency.hist64 ?? undefined } : null);
    return {
      result,
      label: sample.label,
      workloadKey: `${result.seq ? "seq" : "rand"}|${result.bs}|${result.read_pct}|${result.qd}|${result.threads}`,
      workloadLabel: `${result.seq ? "seq" : "rand"} ${result.bs >= 1048576 ? `${result.bs / 1048576}M` : `${result.bs / 1024}K`} · ${result.read_pct}% read · QD${result.qd}×${result.threads}`,
      x: offered ?? finite(metrics?.achieved_iops) ?? sample.achievedIops,
      offered,
      achieved: finite(metrics?.achieved_iops) ?? sample.achievedIops,
      completed,
      latencySamples,
      scheduled,
      attempted: finite(metrics?.arrivals_attempted),
      issued: finite(metrics?.arrivals_issued),
      late,
      unserved,
      failures: finite(metrics?.failures),
      inflight: finite(sample.inflight),
      latencyBasis: metrics?.latency_basis ?? null,
      windowStartMs: finite(sample.startMs),
      windowEndMs: finite(sample.endMs),
      windowDurationMs: finite(sample.startMs) != null && finite(sample.endMs) != null ? Math.max(0, finite(sample.endMs)! - finite(sample.startMs)!) : null,
      latencyRecorded: sample.p50 > 0 || sample.p99 > 0 || sample.p999 > 0,
      p50: tailValid(latencySamples, 0.5) ? sample.p50 : 0,
      p99: tailValid(latencySamples, 0.99) ? sample.p99 : 0,
      p999: tailValid(latencySamples, 0.999) ? sample.p999 : 0,
      p9999: validTailPercentile(sample.p9999 || histogramPercentile(highTailHistogram, 99.99), latencySamples, 99.99),
      p99999: validTailPercentile(sample.p99999 || histogramPercentile(highTailHistogram, 99.999), latencySamples, 99.999),
      hist: sample.hist,
      arrivalLatency: sample.arrivalLatency,
      arrivalCompletions: finite(sample.arrivalCompletions),
    };
    });
  });
  return points.filter((point) => point.x > 0 && ([point.p50, point.p99, point.p999].some((value) => value > 0) || point.offered != null))
    .sort((a, b) => a.x - b.x);
}
