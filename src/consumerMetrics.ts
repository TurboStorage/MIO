import type { BenchResult } from "./types";
import type { DpRecoveryBurst } from "./driveProfile";

/** Constant-rate input minus measured service, floored at zero once the buffer drains. */
export function bufferDemand(r: BenchResult, offeredMBps: number) {
  let pending = 0, peak = 0;
  const seconds = (r.series_ms ?? 100) / 1000;
  for (const bps of r.series) {
    pending = Math.max(0, pending + (offeredMBps * 1e6 - bps) * seconds);
    peak = Math.max(peak, pending);
  }
  return { peakMiB:peak / 1048576, endMiB:pending / 1048576 };
}

export function writeCurve(r: BenchResult) {
  if (r.ops_r || !r.ops_w) return [];
  let bytes = 0;
  return r.series.map(bps => {
    bytes += bps * (r.series_ms ?? 100) / 1000;
    return {x: bytes / 1e9, y: bps / 1e6};
  });
}
export function rollingFloor(r: BenchResult, seconds: number) {
  const count = seconds * 1000 / (r.series_ms ?? 100);
  if (!Number.isInteger(count) || count < 1 || count > r.series.length) return null;
  let sum = 0, min = Infinity;
  r.series.forEach((v,i) => {
    sum += v;
    if (i >= count) sum -= r.series[i-count];
    if (i+1 >= count) min = Math.min(min,sum/count);
  });
  return min / 1e6;
}
export function stallBounds(hist: number[], ms: number) {
  let low = 0, high = 0;
  hist.forEach((n,i) => {
    if (2 ** (i/8) >= ms*1000) low += n;
    if (i === hist.length-1 || 2 ** ((i+1)/8) > ms*1000) high += n;
  });
  return low === high ? String(low) : low + "–" + high;
}
export function latencyCurve(results: BenchResult[]) {
  return results.flatMap(r => {
    const [read,write] = r.stream_results ?? [];
    const spec = r.test_spec?.streams;
    if (spec?.length !== 2 || spec[0].qd !== 1 || spec[0].threads !== 1 || spec[0].bs !== 4096 ||
        spec[0].seq || spec[0].read_pct !== 100 || spec[1].read_pct || !write?.ops_w || !read?.lat || read.ops_r < 1000) return [];
    return [{x:write.mbps, y:read.lat.p99_us}];
  });
}
export function recoveryCurve(bursts: DpRecoveryBurst[]) {
  return bursts.filter(b => ["recovered_then_dropped","partly_recovered_then_dropped","not_recovered"].includes(b.outcome) && !b.hot_s && b.recovered_bytes != null)
    .map(b => ({x:b.idle_s, y:b.recovered_bytes! / 1e9, fraction:b.recovered_vs_fill_cache}));
}
type RecoveryPoint = ReturnType<typeof recoveryCurve>[number];

/** Estimate only across two measured, increasing time points. Never invent a zero-time anchor. */
export function recoveryEstimates(points: RecoveryPoint[]) {
  const ordered = [...points].sort((a,b) => a.x-b.x);
  const intervals = ordered.slice(1).map((b,i) => {
    const a = ordered[i];
    return {start:a.x,end:b.x,gbps:b.x > a.x ? (b.y-a.y)/(b.x-a.x) : null};
  });
  const times = [.5,.9,1].map(target => {
    const i = ordered.findIndex(p => p.fraction != null && p.fraction >= target);
    const b = ordered[i], a = ordered[i-1];
    if (b?.fraction === target) return b.x;
    if (a?.fraction == null || b?.fraction == null || b.x === a.x || a.fraction >= target) return null;
    return a.x + (target-a.fraction)*(b.x-a.x)/(b.fraction-a.fraction);
  });
  return {intervals,times};
}

export function calibrationMiB(input: unknown) {
  const report = input as Partial<import("./driveProfile").DpResult>;
  const first = report?.fills?.[0];
  const gb = first?.first_drop_gb;
  if (!first || first.fill !== 1 || typeof gb !== "number" || !Number.isFinite(gb) || gb <= 0 ||
      !Number.isSafeInteger(first.bytes) || gb*1e9 > first.bytes + 1e6) throw Error("Need a Drive Profile JSON with an observed first-fill drop.");
  const heat = report.drop_thermals?.find(d => d.fill === 1 && Math.abs(d.at_gb - gb) < .01);
  if (!heat || !/no NVMe thermal-throttle counter rise/.test(heat.attribution) || heat.temp_at_drop_c == null || heat.temp_at_drop_c >= 70)
    throw Error("Missing or ambiguous thermal evidence at the first drop. Enter a reviewed capacity manually.");
  return Math.ceil(gb*1e9/1048576);
}

export function rateAssessment(results: BenchResult[], maxLatencyMs = 100) {
  const rows = results.filter(r => r.ops_w && !r.ops_r && r.seq && r.test_spec?.rate_mbps && !r.pre);
  const samples = rows.map(r => {
    const rate = r.test_spec!.rate_mbps!;
    const achieved = r.bytes_w/1e6/r.secs;
    const queue = bufferDemand(r,rate);
    const ok = r.secs >= 3 && r.series.length > 0 && r.max_us > 0 && r.max_us <= maxLatencyMs*1000 &&
      !r.errors_tolerated && !r.pressure?.failures && !r.pressure?.unserved && achieved >= rate*.98 &&
      queue.endMiB <= Math.max(r.bs/1048576*2,rate*.1);
    return {rate,achieved,ok};
  });
  const levels = [...new Set(samples.map(s => s.rate))].sort((a,b) => a-b);
  const firstFail = levels.findIndex(rate => samples.some(s => s.rate === rate && !s.ok));
  return {samples,best:levels[firstFail < 0 ? levels.length-1 : firstFail-1]};
}

export function repeatStats(values:number[]) {
  const sorted = values.filter(Number.isFinite).sort((a,b) => a-b);
  if (sorted.length < 2) return null;
  const mid = Math.floor(sorted.length/2);
  const median = (sorted[mid]+sorted[sorted.length-1-mid])/2;
  const mean = sorted.reduce((n,v) => n+v,0)/sorted.length;
  const sd = Math.sqrt(sorted.reduce((n,v) => n+(mean-v)**2,0)/(sorted.length-1));
  return {count:sorted.length,median,cv:mean > 0 ? sd/mean*100 : null};
}

export function firstObserved(points: ReturnType<typeof recoveryCurve>, fraction: number) {
  return points.filter(p => p.fraction != null && p.fraction >= fraction).sort((a,b) => a.x-b.x)[0]?.x;
}
