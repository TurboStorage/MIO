import { useEffect, useMemo, useState } from "react";
import { api } from "../../api";
import { getField, iopsSeries, throughputSeries, valueAt } from "../../charts/perSecond";
import type { SeriesResponse } from "../../charts/contracts";
import type { BenchResult } from "../../types";
import SeriesChart, { type ChartSeries } from "./SeriesChart";
import { ChartBox } from "../ChartBox";
import "./recoveryTimeline.css";

type Loaded = { bins: SeriesResponse; latency: SeriesResponse | null; telemetry: SeriesResponse | null };
type LatencyPoint = { t: number; p50: number | null; p99: number | null };
type TelemetryTime = { t_s?: number; at_ms?: number };
type TelemetryClock = {
  measurementStartMs?: number | null;
  telemetryStartMs?: number;
  intervalMs?: number;
  first?: TelemetryTime;
  last?: TelemetryTime;
};

export function latencyBounds(resp: SeriesResponse | null): LatencyPoint[] {
  if (!resp || resp.kind !== "sec") return [];
  const buckets = resp.fields
    .map((field) => ({ field, match: /^bucket_(\d+)$/.exec(field.name) }))
    .filter((item): item is { field: SeriesResponse["fields"][number]; match: RegExpExecArray } => !!item.match)
    .map(({ field, match }) => ({ index: Number(match[1]), counts: field.mean }));
  if (!buckets.length) return [];
  return resp.t_s.map((t, i) => {
    const weighted = buckets.map((bucket) => ({ index: bucket.index, count: (bucket.counts[i] ?? 0) * (resp.per_bucket[i] ?? 1) })).filter((x) => x.count > 0);
    const total = weighted.reduce((sum, item) => sum + item.count, 0);
    if (!total) return { t, p50: null, p99: null };
    const percentileUpperBound = (fraction: number) => {
      let cumulative = 0;
      for (const item of weighted) {
        cumulative += item.count;
        if (cumulative >= total * fraction) return 2 ** ((item.index + 1) / 8);
      }
      return 2 ** ((weighted[weighted.length - 1].index + 1) / 8);
    };
    return { t, p50: percentileUpperBound(0.5), p99: percentileUpperBound(0.99) };
  });
}

/** Map telemetry samples onto the measured-row clock; an old or distant reading stays a visible gap. */
export function alignTelemetryTemperature(
  binsT: number[],
  telemetry: Pick<SeriesResponse, "t_s" | "per_bucket"> & { temp_c: (number | null)[] } | null,
  clock: TelemetryClock,
): (number | null)[] {
  const { measurementStartMs, telemetryStartMs, intervalMs, first, last } = clock;
  if (!telemetry || !Number.isFinite(measurementStartMs) || typeof measurementStartMs !== "number") return binsT.map(() => null);
  const firstT = first?.t_s;
  const firstAt = first?.at_ms;
  const anchoredAt = Number.isFinite(firstT) && Number.isFinite(firstAt)
    ? firstAt! - firstT! * 1000
    : telemetryStartMs;
  if (!Number.isFinite(anchoredAt)) return binsT.map(() => null);

  let clockRate = 1;
  const elapsedT = (last?.t_s ?? NaN) - (first?.t_s ?? NaN);
  const elapsedWall = (last?.at_ms ?? NaN) - (first?.at_ms ?? NaN);
  if (elapsedT > 0 && elapsedWall > 0) {
    clockRate = elapsedWall / (elapsedT * 1000);
    // A larger mismatch suggests a wall-clock step or incomplete anchors; without sample-level wall times,
    // drawing temperatures against this clock would imply precision the series cannot provide.
    if (!Number.isFinite(clockRate) || clockRate < 0.98 || clockRate > 1.02) return binsT.map(() => null);
  }

  const rowStart = measurementStartMs!;
  const cadence = Number.isFinite(intervalMs) && intervalMs! > 0 ? intervalMs! / 1000 : 1;
  const alignedT = telemetry.t_s.map((t) => (anchoredAt! - rowStart) / 1000 + t * clockRate);
  return binsT.map((t) => {
    let bestIndex = -1;
    let bestDistance = Infinity;
    for (let i = 0; i < alignedT.length; i++) {
      if (telemetry.temp_c[i] == null) continue;
      const distance = Math.abs(alignedT[i] - t);
      if (distance < bestDistance) { bestDistance = distance; bestIndex = i; }
    }
    if (bestIndex < 0) return null;
    const representedSamples = Math.max(1, telemetry.per_bucket[bestIndex] ?? 1);
    const freshnessWindow = cadence * representedSamples * clockRate / 2;
    return bestDistance <= freshnessWindow ? telemetry.temp_c[bestIndex] : null;
  });
}

export function recoverySeries(
  data: Loaded,
  readPct: number | null | undefined,
  telemetryClock: TelemetryClock = {},
) {
  const { bins, latency, telemetry } = data;
  const io = iopsSeries(bins);
  const bytes = getField(bins, "bytes");
  const bytesRead = getField(bins, "bytes_r");
  let written = 0;
  const gbWritten = bytes ? bytes.mean.map((n, i) => {
    if (n == null) return null;
    const count = bins.per_bucket[i] ?? 1;
    let writeBytes: number;
    if (readPct === 100) writeBytes = 0;
    else if (readPct === 0) writeBytes = n * count;
    else if (typeof readPct === "number" && bytesRead?.mean[i] != null) writeBytes = Math.max(0, n - bytesRead.mean[i]!) * count;
    else return null;
    written += writeBytes;
    return written / 1e9;
  }) : bins.t_s.map(() => null);
  const telemetrySeries = telemetry ? throughputSeries(telemetry) : null;
  const temperature = alignTelemetryTemperature(bins.t_s, telemetrySeries ? {
    t_s: telemetrySeries.t_s,
    temp_c: telemetrySeries.temp_c,
    per_bucket: telemetry!.per_bucket,
  } : null, telemetryClock);
  const p = latencyBounds(latency);
  const p50 = bins.t_s.map((t) => valueAt(p.map((x) => x.t), p.map((x) => x.p50), t));
  const p99 = bins.t_s.map((t) => valueAt(p.map((x) => x.t), p.map((x) => x.p99), t));
  const rate = bins.t_s.map((_, i) => {
    const bytesMean = bytes?.mean[i];
    if (bytesMean == null) return null;
    return bytesMean * 10 / 1e6;
  });
  return { t: bins.t_s, iops: io.iops.mean, mbps: rate, gbWritten, temperature, p50, p99, hasBytes: !!bytes };
}

export default function RecoveryTimeline({ runId, result }: { runId: number; result?: BenchResult | null }) {
  const [loaded, setLoaded] = useState<Loaded | null>(null);
  const [error, setError] = useState<string | null>(null);
  const binsFile = result?.series_file ?? null;
  const telemetryFile = result?.telemetry?.file ?? null;

  useEffect(() => {
    let live = true;
    setLoaded(null);
    setError(null);
    if (!binsFile) return;
    const read = async () => {
      try {
        const [bins, latency, telemetry] = await Promise.all([
          api.benchSeries({ runId, file: binsFile, lines: "bins", maxPoints: 2000 }),
          api.benchSeries({ runId, file: binsFile, lines: "sec", maxPoints: 2000 }).catch(() => null),
          telemetryFile ? api.benchSeries({ runId, file: telemetryFile, maxPoints: 2000 }).catch(() => null) : Promise.resolve(null),
        ]);
        if (live) setLoaded({ bins, latency, telemetry });
      } catch (reason) {
        if (live) setError(reason instanceof Error ? reason.message : String(reason));
      }
    };
    void read();
    return () => { live = false; };
  }, [runId, binsFile, telemetryFile]);

  const chart = useMemo(() => loaded ? recoverySeries(loaded, result?.test_spec?.read_pct, {
    measurementStartMs: result?.start_ms,
    telemetryStartMs: result?.telemetry?.start_ms,
    intervalMs: result?.telemetry?.interval_ms,
    first: result?.telemetry?.first,
    last: result?.telemetry?.last,
  }) : null, [loaded, result?.test_spec?.read_pct, result?.start_ms, result?.telemetry]);
  if (!result) return <p className="lpv-recovery-note">Select a measured row to show its saved timeline.</p>;
  if (!binsFile) return <p className="lpv-recovery-note">No throughput series file was saved for “{result.name}”. A recovery timeline cannot be reconstructed.</p>;
  if (error) return <p className="lpv-recovery-note" role="alert">Could not read this row’s saved recovery data: {error}</p>;
  if (!chart) return <p className="lpv-recovery-note" role="status">Loading saved timeline for “{result.name}”…</p>;
  if (!chart.t.length) return <p className="lpv-recovery-note">The saved series for “{result.name}” has no timeline samples.</p>;
  const range: [number, number] = [chart.t[0], chart.t[chart.t.length - 1] || chart.t[0] + 1];
  const throughput: ChartSeries[] = [
    { name: "IOPS", color: "#34d399", mean: chart.iops },
    { name: "MB/s", color: "#22d3ee", mean: chart.mbps, axis: "right" },
  ];
  const writtenTemperature: ChartSeries[] = [
    { name: "GB written", color: "#fbb024", mean: chart.gbWritten },
    { name: "°C", color: "#ff895b", mean: chart.temperature, axis: "right" },
  ];
  const latency: ChartSeries[] = [
    { name: "p50 bucket upper bound", color: "#22d3ee", mean: chart.p50 },
    { name: "p99 bucket upper bound", color: "#ff895b", mean: chart.p99 },
  ];
  const latencyAvailable = chart.p50.some((n) => n != null) || chart.p99.some((n) => n != null);
  return (
    <div className="lpv-recovery-timeline" aria-label={`Recovery timeline for ${result.name}`}>
      <p className="lpv-recovery-note">{result.name} · elapsed time from this row’s measured start. IOPS and throughput share the saved bin timeline. Bytes written are reconstructed from total bytes and read bytes (or the saved all-read/all-write row definition); mixed rows without a read split remain unavailable. Temperature uses the saved wall-clock start offset and telemetry cadence; bins without a fresh nearby sample stay blank. Per-second p50 and p99 are upper bounds from the saved 8-buckets-per-octave latency histogram.</p>
      <ChartBox title="IOPS and throughput over time" rows={() => ({headers:["Time (s)","IOPS","MB/s"],rows:chart.t.map((t,i)=>[t,chart.iops[i],chart.mbps[i]])})}>
        <SeriesChart t_s={chart.t} series={throughput} leftLabel="IOPS" rightLabel="MB/s" range={range} height={230} />
      </ChartBox>
      <ChartBox title="Latency over time" rows={() => ({headers:["Time (s)","p50 upper bound (µs)","p99 upper bound (µs)"],rows:chart.t.map((t,i)=>[t,chart.p50[i],chart.p99[i]])})}>
        {latencyAvailable ? <SeriesChart t_s={chart.t} series={latency} leftLabel="Latency (µs)" range={range} height={200} /> : <p className="lpv-recovery-note">Per-second latency histogram was not recorded.</p>}
      </ChartBox>
      <ChartBox title="Bytes written and temperature" rows={() => ({headers:["Time (s)","GB written","Temperature (°C)"],rows:chart.t.map((t,i)=>[t,chart.gbWritten[i],chart.temperature[i]])})}>
        <SeriesChart t_s={chart.t} series={writtenTemperature} leftLabel="GB written" rightLabel="°C" range={range} height={230} gapLabel={chart.hasBytes ? undefined : "Written bytes not available in this saved series"} />
      </ChartBox>
      <p className="lpv-recovery-note">Source: MapIO saved row series{telemetryFile ? " and drive telemetry" : "; no drive telemetry file was saved"}. Gaps mean the source did not record a value.</p>
    </div>
  );
}
