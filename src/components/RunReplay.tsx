import { useEffect, useMemo, useState } from "react";
import type { BenchResult, BenchRun, TelemetrySample } from "../types";
import { fmtRate } from "../format";
import { fmtUs } from "./disks/units";
import { deltaPct, rankable, tailValid, verdict } from "../benchValidity";
import { useThroughput } from "../charts/useRowSeries";
import { ChartExport } from "./ChartExport";
import { csvCell } from "../export/chartRows";

function linePath(values: Array<number | null>, max: number, min = 0, width = 760, height = 66): string {
  let path = "";
  let drawing = false;
  const usable = Math.max(1, values.length - 1);
  values.forEach((value, index) => {
    if (value == null || !Number.isFinite(value)) { drawing = false; return; }
    const x = 4 + index / usable * (width - 8);
    const y = height - 4 - Math.max(0, Math.min(1, (value - min) / Math.max(1, max - min))) * (height - 8);
    path += `${drawing ? " L" : "M"}${x.toFixed(1)} ${y.toFixed(1)}`;
    drawing = true;
  });
  return path;
}

function alignedValue(values: Array<number | null> | undefined, progress: number): number | null {
  if (!values?.length) return null;
  return values[Math.min(values.length - 1, Math.round(progress * Math.max(0, values.length - 1)))] ?? null;
}

function maxValue(...series: Array<Array<number | null> | number[]>): number {
  let max = 1;
  for (const values of series) for (const value of values) if (value != null && Number.isFinite(value)) max = Math.max(max, value);
  return max;
}

function minValue(...series: Array<Array<number | null> | number[]>): number {
  let min = Number.POSITIVE_INFINITY;
  for (const values of series) for (const value of values) if (value != null && Number.isFinite(value)) min = Math.min(min, value);
  return Number.isFinite(min) ? min : 0;
}

function meanPresent(values?: Array<number | null>): number | null {
  const present = values?.filter((value): value is number => value != null && Number.isFinite(value)) ?? [];
  return present.length ? present.reduce((sum, value) => sum + value, 0) / present.length : null;
}

function MetricRail({ label, a, b, min = 0, max, color, cursor, format }: {
  label: string;
  a: Array<number | null>;
  b?: Array<number | null>;
  min?: number;
  max: number;
  color: string;
  cursor: number;
  format: (value: number) => string;
}) {
  const width = 760;
  const x = 4 + cursor * (width - 8);
  const current = a[Math.round(cursor * Math.max(0, a.length - 1))] ?? null;
  const bCurrent = b ? alignedValue(b, cursor) : null;
  return <figure className="rr-rail">
    <div className="cb-head">
      <figcaption><b>{label}</b><span>{current == null ? "not recorded" : format(current)}{b ? ` · B ${bCurrent == null ? "not recorded" : format(bCurrent)}` : ""}</span><small className="rr-range">Scale {format(min)}–{format(max)}</small></figcaption>
      <ChartExport
        title={label}
        rows={() => ({
          headers: b ? ["Sample index", `Run A (${label})`, `Run B (${label})`] : ["Sample index", `Run A (${label})`],
          rows: a.map((v, i) => (b ? [i, csvCell(v), csvCell(b[i])] : [i, csvCell(v)])),
        })}
      />
    </div>
    <svg viewBox={`0 0 ${width} 66`} role="img" aria-label={`${label} over elapsed test time`}>
      <line x1="4" x2={width - 4} y1="62" y2="62" className="rr-axis" />
      <path d={linePath(a, max, min, width)} className="rr-line-a" style={{ stroke: color }} />
      {b && <path d={linePath(b, max, min, width)} className="rr-line-b" />}
      <line x1={x} x2={x} y1="2" y2="62" className="rr-cursor" />
    </svg>
  </figure>;
}

export function RunReplay({ run, results, selectedIndex, onSelectIndex, compareRun, compareResult, compareNotes = [], comparePending = false }: {
  run: BenchRun;
  results: BenchResult[];
  selectedIndex: number;
  onSelectIndex: (index: number) => void;
  compareRun?: BenchRun | null;
  compareResult?: BenchResult | null;
  compareNotes?: string[];
  comparePending?: boolean;
}) {
  const [playing, setPlaying] = useState(false);
  const [speed, setSpeed] = useState(1);
  const [cursor, setCursor] = useState(0);
  const [passIndex, setPassIndex] = useState(0);
  const row = results[selectedIndex];
  const detail = row?.pass_detail ?? [];
  // A pass with a series: its inline overview or its full series file.
  const hasSeries = (pass: { warmup: boolean; series: number[]; series_file?: string | null }) => !pass.warmup && (pass.series.length > 0 || !!pass.series_file);
  const measuredPasses = detail.filter(hasSeries);
  const replayPass = measuredPasses[passIndex] ?? measuredPasses[0] ?? null;
  const comparisonPass = compareResult?.pass_detail?.filter(hasSeries)[passIndex] ?? null;
  // Every point comes from the pass's full series file when it has one; the inline series is an overview.
  const aSpeed = useThroughput(run.id, replayPass ?? row);
  const bSpeed = useThroughput(compareRun?.id, comparisonPass ?? compareResult);
  const replaySeries = aSpeed?.values ?? [];
  const seriesMs = aSpeed?.stepMs ?? 100;
  const n = replaySeries.length;
  const progress = n > 1 ? cursor : 0;
  const index = n > 1 ? Math.round(progress * (n - 1)) : 0;
  const elapsedS = index * seriesMs / 1000;
  const compareSeries = bSpeed?.values ?? [];
  const compareIops = bSpeed?.iops;
  const aIopsAll = aSpeed?.iops;
  const aIops = aIopsAll?.[index] ?? null;
  const aCpu = aSpeed?.cpu;
  const bCpu = bSpeed?.cpu;
  const alignedCompare = compareSeries.length ? Array.from({ length: Math.max(1, n) }, (_, i) => alignedValue(compareSeries, n > 1 ? i / (n - 1) : 0)) : undefined;
  const telemetry: TelemetrySample[] = row?.telemetry?.preview ?? [];
  const passStart = replayPass?.start_ms ?? row?.start_ms ?? null;
  const passEnd = replayPass?.end_ms ?? row?.end_ms ?? null;
  const whenMs = passStart == null ? null : passStart + elapsedS * 1000;
  const tempAt = useMemo(() => {
    if (whenMs == null || !telemetry.length) return null;
    const within = telemetry.filter((sample) => (passStart == null || sample.at_ms >= passStart) && (passEnd == null || sample.at_ms <= passEnd) && sample.temp_c != null);
    if (!within.length) return null;
    return within.reduce((best, sample) => Math.abs(sample.at_ms - whenMs) < Math.abs(best.at_ms - whenMs) ? sample : best);
  }, [telemetry, whenMs, passStart, passEnd]);
  const tempValues: Array<number | null> = useMemo(() => {
    if (passStart == null || !telemetry.length) return replaySeries.map(() => null);
    const points = telemetry.filter((entry) => entry.at_ms >= passStart && (passEnd == null || entry.at_ms <= passEnd) && entry.temp_c != null);
    let pointer = 0;
    return replaySeries.map((_, i) => {
      const at = passStart + i * seriesMs;
      while (pointer + 1 < points.length && Math.abs(points[pointer + 1].at_ms - at) <= Math.abs(points[pointer].at_ms - at)) pointer++;
      return points[pointer]?.temp_c ?? null;
    });
  }, [replaySeries, telemetry, passStart, passEnd, seriesMs]);
  const aIopsSeries: Array<number | null> = useMemo(() => replaySeries.map((_, i) => aIopsAll?.[i] ?? null), [replaySeries, aIopsAll]);
  const bIopsSeries: Array<number | null> | undefined = useMemo(() => alignedCompare && compareIops ? alignedCompare.map((_, i) => alignedValue(compareIops, n > 1 ? i / (n - 1) : 0)) : undefined, [alignedCompare, compareIops, n]);
  const cpuSeries: Array<number | null> = useMemo(() => replaySeries.map((_, i) => alignedValue(aCpu ?? undefined, n > 1 ? i / (n - 1) : 0)), [replaySeries, aCpu, n]);
  const bCpuSeries: Array<number | null> | undefined = useMemo(() => alignedCompare && bCpu ? alignedCompare.map((_, i) => alignedValue(bCpu, n > 1 ? i / (n - 1) : 0)) : undefined, [alignedCompare, bCpu, n]);
  const phase = row?.phases?.phases.find((item) => elapsedS >= item.start_s && elapsedS <= item.end_s);
  const cacheDrop = replayPass?.cache_drop ?? row?.cache_drop;
  const changepoints = replayPass?.changepoints ?? row?.changepoints ?? [];
  const event = cacheDrop && Math.abs(cacheDrop.at_s - elapsedS) <= Math.max(1, seriesMs / 1000)
    ? `Detected cache drop near ${cacheDrop.at_s.toFixed(1)} s (${fmtRate(cacheDrop.before_bps)} → ${fmtRate(cacheDrop.after_bps)}).`
    : changepoints.find((item) => Math.abs(item.at_s - elapsedS) <= Math.max(1, seriesMs / 1000))
      ? `Throughput level change near ${changepoints.find((item) => Math.abs(item.at_s - elapsedS) <= Math.max(1, seriesMs / 1000))!.at_s.toFixed(1)} s.`
      : !replayPass && phase ? `Current result phase: ${phase.kind} · ${fmtRate(phase.mbps)}.` : "No pass-level phase boundary or throughput event was recorded at this point.";

  useEffect(() => { setCursor(0); setPassIndex(0); setPlaying(false); }, [selectedIndex, run.id]);
  useEffect(() => {
    if (!playing || n < 2) return;
    const timer = window.setInterval(() => setCursor((value) => {
      const next = value + 0.1 * speed / Math.max(0.1, (n - 1) * seriesMs / 1000);
      return Math.min(1, next);
    }), 100);
    return () => window.clearInterval(timer);
  }, [playing, n, seriesMs, speed]);
  useEffect(() => { if (cursor >= 1) setPlaying(false); }, [cursor]);

  if (!row) return null;
  const latency = replayPass?.lat?.p99_us ?? row.p99_us;
  const latencyOps = replayPass?.lat?.ops ?? (row.ops_r + row.ops_w);
  const qd = replayPass?.qd_device ?? row.qd_device;
  const latencyLabel = replayPass?.lat?.p99_us != null ? "Selected-pass p99 · not time-resolved" : "Row headline p99 · not time-resolved";
  const qdLabel = replayPass?.qd_device != null ? "Achieved OIO · pass aggregate" : "Achieved OIO · row aggregate";
  const temp = tempAt?.temp_c;
  const cpuA = meanPresent(aCpu);
  const cpuB = meanPresent(bCpu);
  const source = replayPass ? `Measured pass ${passIndex + 1}` : row.series_ms ? "Saved row series" : "Legacy row series";
  return <section className="rr-panel dk-box" aria-label="Run replay">
    <header className="rr-head">
      <div><span className="rr-eyebrow">RUN REPLAY</span><h3>{row.name}</h3><small className="dim">{run.label} · {run.drive} · {source}</small></div>
      <div className="rr-controls">
        <label>Row <select className="be-in" value={selectedIndex} onChange={(event) => onSelectIndex(Number(event.target.value))}>{results.map((item, i) => <option key={`${item.name}-${i}`} value={i}>{i + 1}. {item.name}</option>)}</select></label>
        {measuredPasses.length > 1 && <label>Pass <select className="be-in" value={passIndex} onChange={(event) => { setPassIndex(Number(event.target.value)); setCursor(0); setPlaying(false); }}>{measuredPasses.map((_, i) => <option key={i} value={i}>Pass {i + 1}</option>)}</select></label>}
      </div>
    </header>
    {!n ? <div className="notice">This saved row has no throughput time series to replay.</div> : <>
      <div className="rr-metrics">
        <div><small>Elapsed</small><b>{elapsedS.toFixed(1)} s</b></div>
        <div><small>Throughput</small><b>{fmtRate(replaySeries[index] ?? 0)}</b></div>
        <div><small>IOPS {aIops == null ? "· series unavailable" : "· 100 ms bin"}</small><b>{aIops == null ? "—" : Math.round(aIops).toLocaleString()}</b></div>
        <div><small>{latencyLabel}</small><b>{tailValid(latencyOps, 0.99) ? fmtUs(latency) : "Insufficient I/Os"}</b></div>
        <div><small>{qdLabel}</small><b>{qd == null ? "not recorded" : qd.toFixed(1)}</b></div>
        <div><small>Drive temperature · nearest telemetry sample</small><b>{temp == null ? "not recorded" : `${temp.toFixed(0)} °C`}</b></div>
      </div>
      <MetricRail label={`Throughput · ${seriesMs} ms bins`} a={replaySeries} b={alignedCompare} max={maxValue(replaySeries, compareSeries ?? [])} color="var(--accent)" cursor={progress} format={fmtRate} />
      {aIopsAll && <MetricRail label="Completed requests · IOPS derived from recorded per-bin completion counts" a={aIopsSeries} b={bIopsSeries} max={maxValue(aIopsSeries, bIopsSeries ?? [])} color="var(--write)" cursor={progress} format={(value) => Math.round(value).toLocaleString()} />}
      {aCpu?.length ? <MetricRail label="Host CPU · pass samples aligned by relative progress" a={cpuSeries} b={bCpuSeries} max={100} color="var(--read)" cursor={progress} format={(value) => `${value.toFixed(1)}%`} /> : null}
      {tempValues.some((value) => value != null) ? <MetricRail label="Drive temperature · nearest one-second SMART sample" a={tempValues} min={Math.max(0, minValue(tempValues) - 1)} max={maxValue(tempValues) + 1} color="var(--warn)" cursor={progress} format={(value) => `${value.toFixed(0)} °C`} /> : null}
      <div className="rr-scrub">
        <button className="btn primary" onClick={() => { if (cursor >= 1) setCursor(0); setPlaying((value) => !value); }} disabled={n < 2}>{playing ? "Pause" : cursor >= 1 ? "Replay" : "Play"}</button>
        <label>Playback <select className="be-in" value={speed} onChange={(event) => setSpeed(Number(event.target.value))}><option value={1}>1×</option><option value={2}>2×</option><option value={4}>4×</option><option value={8}>8×</option></select></label>
        <input aria-label="Scrub through the selected run" type="range" min="0" max="1000" value={Math.round(progress * 1000)} onChange={(event) => { setCursor(Number(event.target.value) / 1000); setPlaying(false); }} disabled={n < 2} />
        <span className="mono">{elapsedS.toFixed(1)} / {(n * seriesMs / 1000).toFixed(1)} s</span>
      </div>
      <div className="rr-context"><b>At this point</b><span>{event}</span>{row.flags?.length ? <small className="dim">Validity flags: {row.flags.join(" · ")}</small> : <small className="dim">No row validity flags were recorded.</small>}</div>
      {compareRun && compareResult && <div className="rr-compare-note"><span className="rr-key-a" /> A: {run.label} <span className="rr-key-b" /> B: {compareRun.label} · traces align by relative pass progress; unrecorded time bins remain unavailable.</div>}
      {compareRun && compareResult && <section className="rr-why" aria-label="Observed comparison differences">
        <div><b>Row headline comparison</b>{(() => {
          const valid = !comparePending && compareNotes.length === 0 && rankable(verdict(row.flags, row.steady)) && rankable(verdict(compareResult.flags, compareResult.steady));
          const delta = valid ? deltaPct(row, compareResult) : null;
          return <><span>{delta ? `${delta.pct.toFixed(1)}% throughput change · ${delta.basis}` : "Throughput delta unavailable until both rows and their recorded context are comparable."}</span><small>A p99 {tailValid(row.ops_r + row.ops_w, 0.99) ? fmtUs(row.p99_us) : "insufficient I/Os"} · B p99 {tailValid(compareResult.ops_r + compareResult.ops_w, 0.99) ? fmtUs(compareResult.p99_us) : "insufficient I/Os"}. Values are row aggregates.</small></>;
        })()}</div>
        <div><b>Recorded context</b>{comparePending ? <small>Checking recorded settings and drive/app/OS identity…</small> : <>
          {compareNotes.length ? <ul>{compareNotes.map((note) => <li key={note}>{note}</li>)}</ul> : <small>No recorded setting, drive, app, or OS mismatch was reported.</small>}
          {(cpuA != null || cpuB != null) && <small>Average captured host CPU: A {cpuA == null ? "unknown" : `${cpuA.toFixed(1)}%`} · B {cpuB == null ? "unknown" : `${cpuB.toFixed(1)}%`}.</small>}
          {(row.temp_c_start != null || row.temp_c_end != null || compareResult.temp_c_start != null || compareResult.temp_c_end != null) && <small>Drive temperature at row boundaries: A {row.temp_c_start == null ? "?" : `${row.temp_c_start.toFixed(0)}°`} → {row.temp_c_end == null ? "?" : `${row.temp_c_end.toFixed(0)}°`} · B {compareResult.temp_c_start == null ? "?" : `${compareResult.temp_c_start.toFixed(0)}°`} → {compareResult.temp_c_end == null ? "?" : `${compareResult.temp_c_end.toFixed(0)}°`}.</small>}
          <small>Background activity and time variation may still explain part of a delta; this view reports evidence, not causality.</small>
        </>}</div>
      </section>}
      <div className="rr-axis-labels"><span>0%</span><span>Relative pass progress · slider cursor applies to every rail</span><span>100%</span></div>
    </>}
  </section>;
}
