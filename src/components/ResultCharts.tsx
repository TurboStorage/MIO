// Charts view of one saved result (PLAN-result-charts.md step 2, first two 3D views). Loaded lazily from
// AnalysisView so three.js stays out of the app until the view is opened. Data comes from ../resultCharts.ts.
import { useMemo, useState } from "react";
import type { BenchResult } from "../types";
import Plot3D, { type Plot3DAxis, type Plot3DMark } from "./Plot3D";
import { buildCpuPoints, buildRidges, fmtUsAxis, ridgeColors } from "../resultCharts";
import { formatNumber } from "../plot3dMath";
import { ChartExport } from "./ChartExport";
import { benchResultsSummaryRows } from "../export/chartRows";

type Kind = "ridges" | "cpu";
const n0 = (v: number) => Math.round(v).toLocaleString();

// The theme's chart colours (same CSS variables Plot3D reads), resolved at draw time.
const THEME_VARS: [string, string][] = [
  ["--read", "#22d3ee"],
  ["--write", "#fbb024"],
  ["--accent", "#e3b45a"],
  ["--mix", "#8cb2d2"],
  ["--ok", "#34d399"],
  ["--del", "#ff895b"],
];
function themePalette(): string[] {
  const cs = getComputedStyle(document.documentElement);
  return THEME_VARS.map(([name, fallback]) => cs.getPropertyValue(name).trim() || fallback);
}

export default function ResultCharts({ results, runLabel, selectedIndex, onSelectIndex }: {
  results: BenchResult[];
  runLabel: string;
  selectedIndex?: number;
  onSelectIndex?: (index: number) => void;
}) {
  const [kind, setKind] = useState<Kind>("ridges");
  return (
    <section aria-label={`3D charts for ${runLabel}`}>
      <div className="cb-head"><div className="dk-sub">Charts · {runLabel}</div><ChartExport
        title={`3D charts · ${runLabel} (${kind})`}
        rows={() => benchResultsSummaryRows(results, { runLabel, view: kind })}
      /></div>
      <div role="group" aria-label="Choose 3D chart" style={{ display: "flex", gap: "var(--sp-2)", flexWrap: "wrap", margin: "var(--sp-2) 0" }}>
        <button type="button" className={`btn ${kind === "ridges" ? "primary" : ""}`} aria-pressed={kind === "ridges"} aria-controls="result-3d-chart" onClick={() => setKind("ridges")}>
          Latency histogram per test (3D ridges)
        </button>
        <button type="button" className={`btn ${kind === "cpu" ? "primary" : ""}`} aria-pressed={kind === "cpu"} aria-controls="result-3d-chart" onClick={() => setKind("cpu")}>
          CPU vs throughput vs latency (3D)
        </button>
      </div>
      <div id="result-3d-chart" aria-live="polite">
        {kind === "ridges"
          ? <Ridges results={results} selectedIndex={selectedIndex} onSelectIndex={onSelectIndex} />
          : <CpuView results={results} selectedIndex={selectedIndex} onSelectIndex={onSelectIndex} />}
      </div>
    </section>
  );
}

function Ridges({ results, selectedIndex, onSelectIndex }: { results: BenchResult[]; selectedIndex?: number; onSelectIndex?: (index: number) => void }) {
  const { ridges, skipped, marks, axes } = useMemo(() => {
    const { ridges, skipped, labels } = buildRidges(results);
    const colors = ridgeColors(ridges.length, themePalette());
    const marks: Plot3DMark[] = [];
    // Each test has its own colour: the ridge, its legend chip, its p99 stick and its p99 dot all use it. No text on
    // the plot (the hover and the legend give the values), so the p99 dot is a bare point.
    ridges.forEach((r, i) => {
      const color = colors[i];
      marks.push({
        kind: "ridge",
        name: r.name,
        color,
        points: r.points.map((p) => ({ x: p.us, y: r.slot, z: p.share, selectId: r.row })),
        legend: `${r.name}: ${n0(r.ios)} I/Os, p99 ${fmtUsAxis(r.p99Us)}`,
      });
      if (r.p99Us > 0) {
        marks.push({ kind: "line", name: `${r.name} p99`, points: [{ x: r.p99Us, y: r.slot, z: 0, selectId: r.row }, { x: r.p99Us, y: r.slot, z: r.p99Share, selectId: r.row }], color });
        marks.push({ kind: "points", name: `${r.name} p99 (${n0(r.ios)} I/Os)`, points: [{ x: r.p99Us, y: r.slot, z: r.p99Share, selectId: r.row }], color });
      }
    });
    const axes = {
      x: { title: "Latency (log)", log: true, fmt: fmtUsAxis } as Plot3DAxis,
      y: { title: "Test (reads, then writes)", categories: labels } as Plot3DAxis,
      z: { title: "Share of the test's I/Os per 1/8-octave bucket", min: 0, fmt: (v: number) => `${formatNumber(v * 100)}%` } as Plot3DAxis,
    };
    return { ridges, skipped, marks, axes };
  }, [results]);
  if (!ridges.length) return <div className="dim" role="status">This result has no recorded latency histograms, so there are no ridges to draw.</div>;
  return (
    <>
      <Plot3D ariaLabel="Latency histogram ridges; click a plotted test to select its result row" x={axes.x} y={axes.y} z={axes.z} marks={marks} onPointSelect={onSelectIndex} />
      <table className="chart-table mono small">
        <caption>Latency histogram data, one row per rendered bucket point.</caption>
        <thead>
          <tr><th scope="col">Test</th><th scope="col">Histogram I/Os</th><th scope="col">Latency bucket</th><th scope="col">Bucket share</th><th scope="col">p99 latency</th><th scope="col">p99 bucket share</th></tr>
        </thead>
        <tbody>
          {ridges.flatMap((r, i) => r.points.map((point, j) => (
            <tr key={`${r.name}-${i}-${j}`}>
              <th scope="row"><button type="button" className="chart-select" aria-pressed={selectedIndex === r.row} onClick={() => onSelectIndex?.(r.row)}>{r.name}</button></th>
              <td>{n0(r.ios)}</td>
              <td>{fmtUsAxis(point.us)}</td>
              <td>{`${formatNumber(point.share * 100)}%`}</td>
              <td>{r.p99Us > 0 ? fmtUsAxis(r.p99Us) : "Unavailable"}</td>
              <td>{r.p99Us > 0 ? `${formatNumber(r.p99Share * 100)}%` : "Unavailable"}</td>
            </tr>
          )))}
        </tbody>
      </table>
      <div className="small dim">
        Each ridge is one test's latency histogram turned into a share of that test's own I/Os (so every ridge sums to 100%); the dot on it, in the same colour, is its p99. Reads come first, then writes. Use the camera buttons or drag to rotate, wheel to zoom, and hover a point for its values; the legend gives full test names.
        {skipped.length > 0 && ` No histogram, not drawn: ${skipped.join(", ")}.`}
      </div>
    </>
  );
}

function CpuView({ results, selectedIndex, onSelectIndex }: { results: BenchResult[]; selectedIndex?: number; onSelectIndex?: (index: number) => void }) {
  const { points, skipped, marks, axes, anySystem } = useMemo(() => {
    const { points, skipped } = buildCpuPoints(results);
    const anySystem = points.some((p) => p.cpuBasis === "system");
    const marks: Plot3DMark[] = [
      {
        kind: "points",
        name: "Test",
        // Numbers, not names, on the points: tests with close CPU/IOPS/p99 would print over each other. The table names them.
        points: points.map((p, i) => ({ x: p.cpuPct, y: p.iops, z: p.p99Us, label: `${i + 1}`, selectId: p.row })),
      },
    ];
    const axes = {
      x: { title: anySystem ? "CPU % (workers: % of one core; system: whole machine)" : "CPU % (workers' average, % of one core)", min: 0, fmt: (v: number) => `${formatNumber(v)}%` } as Plot3DAxis,
      y: { title: "IOPS", min: 0, fmt: formatNumber } as Plot3DAxis,
      z: { title: "p99 latency (log)", log: true, fmt: fmtUsAxis } as Plot3DAxis,
    };
    return { points, skipped, marks, axes, anySystem };
  }, [results]);
  if (!points.length) return <div className="dim" role="status">No test in this result has CPU, IOPS and p99 figures to draw.{skipped.length > 0 && <> {skipped.map((s) => `${s.name}: ${s.reason}`).join("; ")}</>}</div>;
  return (
    <>
      <Plot3D ariaLabel="CPU, IOPS and latency; click a plotted test to select its result row" x={axes.x} y={axes.y} z={axes.z} marks={marks} onPointSelect={onSelectIndex} />
      <table className="chart-table mono small">
        <caption>CPU, throughput and latency values used by the plotted test points.</caption>
        <thead>
          <tr>
            <th scope="col">#</th>
            <th scope="col">Test</th>
            <th scope="col">IOPS</th>
            <th scope="col">p99</th>
            <th scope="col">CPU %</th>
            <th scope="col">CPU basis</th>
            <th scope="col">I/Os per core-second</th>
            <th scope="col">IOPS per CPU %</th>
            <th scope="col">I/Os</th>
          </tr>
        </thead>
        <tbody>
          {points.map((p, i) => (
            <tr key={`${p.name}-${i}`}>
              <td>{i + 1}</td>
              <th scope="row"><button type="button" className="chart-select" aria-pressed={selectedIndex === p.row} onClick={() => onSelectIndex?.(p.row)}>{p.name}</button></th>
              <td>{n0(p.iops)}</td>
              <td>{p.p99Us.toFixed(1)} µs</td>
              <td>{p.cpuPct.toFixed(1)}</td>
              <td>{p.cpuBasis}</td>
              <td>{p.iosPerCoreSecond != null ? n0(p.iosPerCoreSecond) : "n/a (core count not saved)"}</td>
              <td>{p.iopsPerCpuPct != null ? n0(p.iopsPerCpuPct) : "n/a"}</td>
              <td>{n0(p.ios)}</td>
            </tr>
          ))}
        </tbody>
      </table>
      <div className="small dim">
        CPU % is the benchmark workers' own CPU time, averaged over workers, where 100% is one core; I/Os per core-second divides IOPS by the cores the workers used (sum of their CPU % / 100).
        {anySystem && " Rows on the system basis use whole-machine CPU %, which has no core count, so only IOPS per CPU % is given for them."}
        {skipped.length > 0 && ` Not drawn: ${skipped.map((s) => `${s.name} (${s.reason})`).join(", ")}.`}
      </div>
    </>
  );
}
