import { useRef, useState } from "react";
import { saveFile } from "../../export/save";
import type { CSSProperties } from "react";
import type { BenchRun } from "../../types";
import { latencyBudgetCompliance, latencyPressurePoints, matchPressureCurves, summarizePressureRepeats, type PressurePoint } from "../../charts/pressure";
import { tailCurve } from "../../charts/contracts";
import RecoveryTimeline from "./RecoveryTimeline";
import "./latencyPressure.css";
import { ChartExport } from "../ChartExport";

const PERCENTILE_LABELS: Record<string, string> = { p50: "p50", p99: "p99", p999: "p99.9", p9999: "p99.99", p99999: "p99.999" };

export function pressurePercentileFields(primary: { p9999: number; p99999: number }[], comparison: { p9999: number; p99999: number }[] = []) {
  const displayed = [...primary, ...comparison];
  return ["p50", "p99", "p999", ...(displayed.some((point) => point.p9999 > 0) ? ["p9999"] : []), ...(displayed.some((point) => point.p99999 > 0) ? ["p99999"] : [])] as ("p50" | "p99" | "p999" | "p9999" | "p99999")[];
}

export function pressureExportProvenance(run: BenchRun, workload: string, comparisonRun: BenchRun | null | undefined, budgetUs: number, highestPassingLoad: number | null) {
  const describe = (item: BenchRun) => `run ${item.id}, ${item.label}, drive ${item.drive}, ${item.app_version || "version unavailable"}, ${item.when > 0 ? new Date(item.when).toISOString() : "date unavailable"}`;
  const runs = `${describe(run)}${comparisonRun ? `; compared with ${describe(comparisonRun)}` : ""}`;
  const passing = highestPassingLoad == null ? "highest passing load not established" : `highest observed passing load ${highestPassingLoad.toLocaleString()} IOPS`;
  return {
    title: `Latency Pressure · ${runs} · ${workload}`,
    description: `X-axis: offered IOPS for paced arrivals, achieved IOPS for uncapped tests. Y-axis: latency in microseconds. Workload: ${workload}. Selected budget: ${budgetUs} microseconds; qualification requires at least 99.9% of scheduled arrivals within budget and at least 10,000 scheduled arrivals per pass. ${passing}. A/B points are shown only at matching offered loads, timing bases, and measurement-window durations.`,
  };
}

export function pressureExportLegend(fields: string[], runLabel: string, comparisonLabel: string | null, budgetUs: number, colors: Record<string, string> = {}) {
  const esc = (value: string) => value.replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;").replaceAll('"', "&quot;").replaceAll("'", "&apos;");
  const fallback: Record<string, string> = { p50: "#22d3ee", p99: "#a3e635", p999: "#fbbf24", p9999: "#f87171", p99999: "#facc15" };
  const percentileItems = fields.map((field, index) => {
    const x = 64 + index * 132;
    return `<line class="lpv-export-percentile" x1="${x}" x2="${x + 26}" y1="365" y2="365" stroke="${esc(colors[field] || fallback[field] || "#ffffff")}" stroke-width="3"/><text x="${x + 32}" y="369">${esc(PERCENTILE_LABELS[field] || field)}</text>`;
  }).join("");
  const comparisonLine = comparisonLabel == null ? "" : `<line x1="64" x2="90" y1="393" y2="393" stroke="#9aa1b5" stroke-width="2"/><text x="96" y="397">A solid · ${esc(runLabel)}</text><line x1="300" x2="326" y1="393" y2="393" stroke="#9aa1b5" stroke-width="2" stroke-dasharray="5 3"/><text x="332" y="397">B dashed · ${esc(comparisonLabel)}</text>`;
  const singleRunLine = comparisonLabel == null ? `<line x1="64" x2="90" y1="393" y2="393" stroke="#9aa1b5" stroke-width="2"/><text x="96" y="397">${esc(runLabel)}</text>` : "";
  return `<g class="lpv-export-legend" font-family="sans-serif" font-size="12" fill="${esc(colors._text || "#1f2937")}"><text x="64" y="345" font-size="13" font-weight="600">Latency percentiles (µs)</text>${percentileItems}<text x="64" y="421">Selected arrival budget: ${budgetUs} µs · p50/IQR/min–max summarizes repeats; dots are individual passes</text>${comparisonLine}${singleRunLine}</g>`;
}

function downloadCsv(series: { run: BenchRun; points: PressurePoint[] }[], budgetUs: number) {
  const quote = (v: string | number | boolean | null | undefined) => v == null ? "" : `"${String(v).replaceAll('"', '""')}"`;
  const lines = [
    ["run_id", "run", "run_when_ms", "app_version", "drive", "workload", "test_or_pass", "window_start_ms", "window_end_ms", "observation_status", "offered_iops", "achieved_iops", "p50_us", "p99_us", "p99_9_us", "p99_99_us", "p99_999_us", "arrivals_scheduled", "arrivals_attempted", "arrivals_issued", "arrival_completions", "arrival_latency_ops", "arrival_latency_hist", "arrival_latency_hist64", "selected_budget_us", "arrivals_within_budget", "budget_fraction", "budget_sample_sufficient", "required_fraction", "completion_window_completions", "latency_sample_count", "late", "unserved", "failures", "actual_inflight", "latency_basis"].map(quote).join(","),
    ...series.flatMap(({ run, points }) => points.map((p) => {
      const compliance = latencyBudgetCompliance(p, budgetUs);
      return [run.id, run.label, run.when, run.app_version, run.drive, p.workloadLabel, p.label, p.windowStartMs, p.windowEndMs, p.latencyRecorded ? p.p50 > 0 ? "observed" : "sample-poor" : "unobserved", p.offered, p.achieved, p.p50, p.p99, p.p999, p.p9999, p.p99999, p.scheduled, p.attempted, p.issued, p.arrivalCompletions, p.arrivalLatency?.ops, p.arrivalLatency?.hist ? JSON.stringify(p.arrivalLatency.hist) : null, p.arrivalLatency?.hist64 ? JSON.stringify(p.arrivalLatency.hist64) : null, budgetUs, compliance?.inBudget, compliance?.fraction, compliance?.sampleSufficient, 0.999, p.completed, p.latencySamples, p.late, p.unserved, p.failures, p.inflight, p.latencyBasis].map(quote).join(",");
    })),
  ];
  saveFile(`mapio-latency-pressure-${series.map(({ run }) => run.id).join("-and-")}.csv`, lines.join("\n"), "text/csv;charset=utf-8").catch((error: unknown) => console.error("Export failed", error));
}

function downloadSvg(svg: SVGSVGElement | null, run: BenchRun, workloadLabel: string, percentileFields: string[], budgetUs: number, highestPassingLoad: number | null, comparisonRun?: BenchRun | null) {
  if (!svg) return;
  const copy = svg.cloneNode(true) as SVGSVGElement;
  copy.setAttribute("xmlns", "http://www.w3.org/2000/svg");
  const sourceNodes = [svg, ...Array.from(svg.querySelectorAll("*"))];
  const targetNodes = [copy, ...Array.from(copy.querySelectorAll("*"))];
  sourceNodes.forEach((sourceNode, index) => {
    const source = sourceNode as SVGElement;
    const target = targetNodes[index] as SVGElement;
    const style = getComputedStyle(source);
    for (const property of ["fill", "fill-opacity", "stroke", "stroke-opacity", "stroke-width", "stroke-dasharray", "font-family", "font-size", "font-weight"]) {
      const value = style.getPropertyValue(property);
      if (value && value !== "none") target.setAttribute(property, value);
    }
  });
  const provenance = pressureExportProvenance(run, workloadLabel, comparisonRun, budgetUs, highestPassingLoad);
  const title = document.createElementNS("http://www.w3.org/2000/svg", "title");
  title.textContent = provenance.title;
  const desc = document.createElementNS("http://www.w3.org/2000/svg", "desc");
  desc.textContent = provenance.description;
  copy.prepend(desc, title);
  const colors: Record<string, string> = {};
  for (const field of percentileFields) {
    const sample = svg.querySelector(`.lpv-dot-observation.${field}`) ?? svg.querySelector(`.lpv-repeat.${field} .lpv-median`) ?? svg.querySelector(`.lpv-line.${field}`);
    if (!sample) continue;
    const style = getComputedStyle(sample);
    const color = style.fill && style.fill !== "none" ? style.fill : style.stroke;
    if (color && color !== "none") colors[field] = color;
  }
  copy.setAttribute("viewBox", "0 0 820 435");
  copy.setAttribute("width", "1024");
  copy.setAttribute("height", "544");
  const theme = getComputedStyle(svg);
  const background = document.createElementNS("http://www.w3.org/2000/svg", "rect");
  background.setAttribute("class", "lpv-export-background");
  background.setAttribute("x", "0");
  background.setAttribute("y", "0");
  background.setAttribute("width", "820");
  background.setAttribute("height", "435");
  background.setAttribute("fill", theme.getPropertyValue("--panel").trim() || "#ffffff");
  copy.insertBefore(background, copy.children[2] ?? null);
  colors._text = theme.getPropertyValue("--text").trim() || "#1f2937";
  const legend = pressureExportLegend(percentileFields, `run ${run.id}`, comparisonRun ? `run ${comparisonRun.id}` : null, budgetUs, colors);
  const serialized = new XMLSerializer().serializeToString(copy);
  const content = serialized.replace("</svg>", `${legend}</svg>`);
  saveFile(`mapio-latency-pressure-${run.id}${comparisonRun ? `-and-${comparisonRun.id}` : ""}.svg`, content, "image/svg+xml;charset=utf-8").catch((error: unknown) => console.error("Export failed", error));
}

export default function LatencyPressureView({ run, comparisonRun, onShowTelemetry }: { run: BenchRun; comparisonRun?: BenchRun | null; onShowTelemetry?: () => void }) {
  const svgRef = useRef<SVGSVGElement>(null);
  const [tailIndex, setTailIndex] = useState(0);
  const [budgetUs, setBudgetUs] = useState(250);
  const [selectedWorkloadKey, setSelectedWorkloadKey] = useState("");
  const [recoveryRowName, setRecoveryRowName] = useState("");
  const points = latencyPressurePoints(run.results ?? []);
  const comparisonPoints = comparisonRun && comparisonRun.id !== run.id ? latencyPressurePoints(comparisonRun.results ?? []) : [];
  const workloadOptions = [...new Map(points.map((point) => [point.workloadKey, point.workloadLabel])).entries()];
  const activeWorkloadKey = workloadOptions.some(([key]) => key === selectedWorkloadKey) ? selectedWorkloadKey : workloadOptions[0]?.[0] ?? "";
  const activeWorkloadLabel = workloadOptions.find(([key]) => key === activeWorkloadKey)?.[1] ?? "";
  const matched = comparisonPoints.length ? matchPressureCurves(points, comparisonPoints, activeWorkloadKey) : null;
  const plotPoints = points.filter((point) => point.workloadKey === activeWorkloadKey && (!matched?.matchedLoads.length || matched.a.includes(point)));
  const comparisonPlotPoints = matched?.b ?? [];
  const percentileFields = pressurePercentileFields(plotPoints, comparisonPlotPoints);
  const seriesPoints = [{ run, points: plotPoints }, ...(comparisonRun && comparisonPlotPoints.length ? [{ run: comparisonRun, points: comparisonPlotPoints }] : [])];
  const repeatSummaries = seriesPoints.map((series) => ({
    run: series.run,
    points: series.points,
    p50: summarizePressureRepeats(series.points, "p50"),
    p99: summarizePressureRepeats(series.points, "p99"),
    p999: summarizePressureRepeats(series.points, "p999"),
    p9999: summarizePressureRepeats(series.points, "p9999"),
    p99999: summarizePressureRepeats(series.points, "p99999"),
  }));
  const budgetStats = plotPoints.map((point) => latencyBudgetCompliance(point, budgetUs));
  const allBudgetPoints = seriesPoints.flatMap((series) => series.points);
  const allBudgetStats = allBudgetPoints.map((point) => latencyBudgetCompliance(point, budgetUs));
  const byLoad = new Map<number, number[]>();
  allBudgetPoints.forEach((point, index) => byLoad.set(point.x, [...(byLoad.get(point.x) ?? []), index]));
  const passingLoads = [...byLoad].filter(([, indexes]) => indexes.every((index) => allBudgetStats[index]?.meets) && seriesPoints.length === (comparisonPoints.length && comparisonPlotPoints.length ? 2 : 1)).map(([load]) => load);
  const highestPassingLoad = passingLoads.length ? Math.max(...passingLoads) : null;
  const selectedTail = plotPoints[Math.min(tailIndex, Math.max(0, plotPoints.length - 1))];
  const recoveryRows = [...new Map(plotPoints.filter((point) => point.result.series_file).map((point) => [point.result.name, point.result])).values()];
  const recoveryResult = recoveryRows.find((result) => result.name === recoveryRowName) ?? recoveryRows[0] ?? null;
  const tail = selectedTail?.hist.length ? tailCurve(selectedTail.hist) : [];
  const maxX = Math.max(1, ...allBudgetPoints.map((p) => p.x));
  const maxY = Math.max(1, ...allBudgetPoints.flatMap((p) => [p.p50, p.p99, p.p999, p.p9999, p.p99999]));
  const width = 820;
  const height = 330;
  const left = 64;
  const top = 24;
  const chartWidth = width - left - 22;
  const chartHeight = height - top - 48;
  const xPos = (x: number) => left + (x / maxX) * chartWidth;
  const yPos = (y: number) => top + chartHeight - (y / maxY) * chartHeight;
  const line = (summaries: ReturnType<typeof summarizePressureRepeats>) => summaries.map((summary) => `${xPos(summary.load)},${yPos(summary.median)}`).join(" ");

  return (
    <section className="lpv" aria-label="Latency pressure analysis">
      <div className="lpv-head">
        <div>
          <h2>Latency Pressure</h2>
          <p>A: {run.label} · {run.drive}{comparisonRun && comparisonRun.id !== run.id ? ` · B: ${comparisonRun.label} · ${comparisonRun.drive}` : ""} · offered rate where recorded, achieved IOPS for uncapped tests</p>
        </div>
        <div className="lpv-export"><label>Workload<select className="be-in" value={activeWorkloadKey} onChange={(event) => { setSelectedWorkloadKey(event.target.value); setTailIndex(0); }}>{workloadOptions.map(([key, label]) => <option key={key} value={key}>{label}</option>)}</select></label><label>Arrival latency budget<select className="be-in" value={budgetUs} onChange={(event) => setBudgetUs(Number(event.target.value))}><option value={100}>100 µs</option><option value={250}>250 µs</option><option value={500}>500 µs</option><option value={1000}>1 ms</option><option value={5000}>5 ms</option></select></label>{onShowTelemetry && <button className="btn" onClick={onShowTelemetry}>Open saved telemetry</button>}<button className="btn" onClick={() => downloadSvg(svgRef.current, run, activeWorkloadLabel, percentileFields, budgetUs, highestPassingLoad, comparisonPlotPoints.length ? comparisonRun : null)} disabled={!plotPoints.length}>Export SVG</button><button className="btn" onClick={() => downloadCsv([{ run, points: plotPoints }, ...(comparisonRun && comparisonPlotPoints.length ? [{ run: comparisonRun, points: comparisonPlotPoints }] : [])], budgetUs)} disabled={!plotPoints.length}>Export plotted A/B data CSV</button></div>
      </div>
      {comparisonRun && comparisonRun.id !== run.id && <div className="lpv-budget" role="status">A/B overlay uses only common offered loads with the same workload shape, latency timing basis, and actual measurement-window durations within 1 second. {matched?.excludedLoads.length ? `Excluded unmatched loads: ${matched.excludedLoads.map((load) => load.toLocaleString()).join(", ")} IOPS.` : ""}{comparisonPoints.length && !comparisonPlotPoints.length ? " No comparison points met the matching rules; only A is plotted." : ` Comparing ${matched?.matchedLoads.length ?? 0} matched load point(s), maximum two runs.`}</div>}
      <div className="lpv-budget" role="status">{activeWorkloadLabel} · Required: ≥99.9% of scheduled arrivals complete within budget, with ≥10,000 scheduled arrivals per pass · Highest observed load meeting it for every displayed run: {highestPassingLoad == null ? "not established by saved arrival histograms" : `${highestPassingLoad.toLocaleString()} IOPS`}</div>
      {!points.length ? <div className="lpv-empty">This run has no measured latency and throughput points to plot.</div> : (
        <>
          <div className="lpv-chart">
            <svg ref={svgRef} viewBox={`0 0 ${width} ${height}`} role="img" aria-label="Latency percentiles against offered or achieved IOPS">
              {[0, 0.25, 0.5, 0.75, 1].map((fraction) => {
                const y = top + chartHeight * (1 - fraction);
                return <g key={fraction}><line className="lpv-grid" x1={left} x2={left + chartWidth} y1={y} y2={y} /><text className="lpv-tick" x={left - 7} y={y + 4} textAnchor="end">{(maxY * fraction).toFixed(maxY < 10 ? 1 : 0)}</text></g>;
              })}
              <line className="lpv-axis" x1={left} x2={left + chartWidth} y1={top + chartHeight} y2={top + chartHeight} />
              <line className="lpv-axis" x1={left} x2={left} y1={top} y2={top + chartHeight} />
              {budgetUs <= maxY && <g><line className="lpv-budget-line" x1={left} x2={left + chartWidth} y1={yPos(budgetUs)} y2={yPos(budgetUs)} /><text className="lpv-tick" x={left + chartWidth - 3} y={yPos(budgetUs) - 4} textAnchor="end">{budgetUs} µs budget</text></g>}
              {repeatSummaries.flatMap((series, runIndex) => (series.points.length > 1) ? percentileFields.map((field) => <polyline key={`line-${runIndex}-${field}`} className={`lpv-line ${field} ${runIndex ? "run-b" : ""}`} points={line(series[field])} />) : [])}
              {repeatSummaries.flatMap((series, runIndex) => percentileFields.flatMap((field) => series[field].map((summary) => <g key={`${runIndex}-${field}-${summary.load}`} className={`lpv-repeat ${field} ${runIndex ? "run-b" : ""}`}>
                <line className="lpv-range" x1={xPos(summary.load)} x2={xPos(summary.load)} y1={yPos(summary.min)} y2={yPos(summary.max)} />
                <line className="lpv-range-cap" x1={xPos(summary.load) - 4} x2={xPos(summary.load) + 4} y1={yPos(summary.min)} y2={yPos(summary.min)} />
                <line className="lpv-range-cap" x1={xPos(summary.load) - 4} x2={xPos(summary.load) + 4} y1={yPos(summary.max)} y2={yPos(summary.max)} />
                <rect className="lpv-iqr" x={xPos(summary.load) - 5} y={yPos(summary.q3)} width="10" height={Math.max(1, yPos(summary.q1) - yPos(summary.q3))} />
                <line className="lpv-median" x1={xPos(summary.load) - 6} x2={xPos(summary.load) + 6} y1={yPos(summary.median)} y2={yPos(summary.median)} />
                <title>{field === "p999" ? "p99.9" : field} at {summary.load.toLocaleString()} IOPS · median {summary.median.toFixed(1)} µs · IQR {summary.q1.toFixed(1)}–{summary.q3.toFixed(1)} µs · range {summary.min.toFixed(1)}–{summary.max.toFixed(1)} µs · {summary.n} pass(es)</title>
              </g>)))}
              {repeatSummaries.flatMap((series, runIndex) => series.points.map((p, i) => <g key={`${runIndex}-${p.label}-${i}`}>
                {percentileFields.filter((field) => p[field] > 0).map((field) => <circle key={field} className={`lpv-dot-observation ${field} ${runIndex ? "run-b" : ""}`} cx={xPos(p.x)} cy={yPos(p[field])} r="2.5"><title>{series.run.label} · {p.label} · {p.offered == null ? "achieved" : "offered"} {p.x.toLocaleString()} IOPS · individual {field === "p999" ? "p99.9" : field === "p9999" ? "p99.99" : field === "p99999" ? "p99.999" : field} {p[field].toFixed(2)} µs</title></circle>)}
              </g>))}
              {[0, 0.5, 1].map((fraction) => <text key={fraction} className="lpv-tick" x={left + chartWidth * fraction} y={top + chartHeight + 20} textAnchor="middle">{Math.round(maxX * fraction).toLocaleString()}</text>)}
              <text className="lpv-title" x={left + chartWidth / 2} y={height - 3} textAnchor="middle">Offered IOPS, or achieved IOPS when uncapped</text>
              <text className="lpv-title" transform={`translate(14 ${top + chartHeight / 2}) rotate(-90)`} textAnchor="middle">Latency (µs)</text>
            </svg>
          </div>
          <div className="lpv-legend">{percentileFields.map((field) => <span key={field}><i className={field} />{field === "p999" ? "p99.9" : field === "p9999" ? "p99.99" : field === "p99999" ? "p99.999" : field}</span>)}<span>Median line · IQR box · min–max whisker · small dots are individual passes{comparisonPlotPoints.length ? ` · solid A ${run.drive} · dashed B ${comparisonRun?.drive}` : ""}</span></div>
          <div className="lpv-breakdown">
            {plotPoints.map((p, i) => <article key={`${p.label}-${i}`}>
              <b>{p.label}</b>
              <span>{p.latencyRecorded ? p.p50 > 0 ? "Observed latency" : "Sample-poor: latency recorded but below percentile minimum" : "Unobserved ladder point: offered load recorded without latency percentiles"}</span>
              <span>{p.offered == null ? `${p.achieved.toLocaleString()} achieved IOPS` : `${p.offered.toLocaleString()} offered · ${p.achieved.toLocaleString()} achieved IOPS`}</span>
              <span>{p.completed.toLocaleString()} completion-window I/Os · {p.latencySamples.toLocaleString()} latency samples · p99.9 {p.p999 > 0 ? `${p.p999.toFixed(1)} µs` : p.latencySamples > 0 ? "sample-poor" : "unavailable"}{p.p9999 > 0 ? ` · p99.99 ${p.p9999.toFixed(1)} µs` : ""}{p.p99999 > 0 ? ` · p99.999 ${p.p99999.toFixed(1)} µs` : ""}</span>
              <span>{budgetStats[i] ? `${budgetStats[i]!.inBudget.toLocaleString()}/${budgetStats[i]!.scheduled.toLocaleString()} scheduled arrivals within ${budgetUs} µs (${(budgetStats[i]!.fraction * 100).toFixed(3)}%) · ${budgetStats[i]!.sampleSufficient ? budgetStats[i]!.meets ? "meets budget" : "below budget" : "sample-poor, cannot qualify"}` : "Latency-budget evidence unavailable; no verdict for this pass"}</span>
              <span>{p.scheduled == null ? "Arrival accounting unavailable" : `${p.scheduled.toLocaleString()} scheduled · ${(p.attempted ?? 0).toLocaleString()} attempted · ${(p.issued ?? 0).toLocaleString()} issued · ${(p.late ?? 0).toLocaleString()} late · ${(p.unserved ?? 0).toLocaleString()} unserved`}</span>
              <span>{p.failures == null ? "Failures unavailable" : `${p.failures.toLocaleString()} failed`}{p.inflight == null ? " · Actual in-flight depth unavailable" : ` · Actual in-flight depth ${p.inflight.toFixed(1)}`}</span>
              <span>{p.latencyBasis ? `Latency timing: ${p.latencyBasis === "intended_time" ? "due time to completion" : p.latencyBasis === "submit_time" ? "submit to completion" : p.latencyBasis}` : "Latency timing basis unavailable"}</span>
            </article>)}
          </div>
          <div className="lpv-heat-wrap">
            <div className="cb-head"><h3>Load by latency</h3><ChartExport
              title={`Load by latency · ${run.label}`}
              rows={() => ({
                headers: ["Test / Point", "Offered (IOPS)", "Achieved (IOPS)", "p50 (µs)", "p99 (µs)", "p99.9 (µs)", "Completed I/Os", "Latency basis"],
                rows: plotPoints.map((p) => [
                  p.label,
                  p.offered ?? "",
                  p.achieved,
                  p.p50 > 0 ? p.p50 : "",
                  p.p99 > 0 ? p.p99 : "",
                  p.p999 > 0 ? p.p999 : "",
                  p.completed,
                  p.latencyBasis ?? "",
                ]),
              })}
            /></div>
            <p>Observed percentile values for each measured load. Color indicates relative latency within this run.</p>
            <div className="lpv-heat" role="table" aria-label="Load by latency percentile heatmap">
              <div className="lpv-heat-row header" role="row"><span role="columnheader">Load</span><span role="columnheader">p50</span><span role="columnheader">p99</span><span role="columnheader">p99.9</span></div>
              {plotPoints.map((p, i) => <div className="lpv-heat-row" role="row" key={`${p.label}-${i}`}>
                <span role="rowheader">{p.offered == null ? `${p.achieved.toLocaleString()} achieved` : `${p.offered.toLocaleString()} offered · ${p.achieved.toLocaleString()} achieved`} IOPS</span>
                {[p.p50, p.p99, p.p999].map((value, j) => <span role="cell" key={j} className="lpv-heat-cell" style={{ "--heat": `${Math.min(0.8, Math.max(0.08, value / maxY))}` } as CSSProperties}>{value > 0 ? `${value.toFixed(1)} µs` : "—"}</span>)}
              </div>)}
            </div>
          </div>
          <div className="lpv-tail-wrap">
            <div className="lpv-subhead"><div><h3>Tail distribution for selected point</h3><p>Share of due-window arrivals slower than each latency when the arrival histogram exists; otherwise the saved pass histogram is shown.</p></div><label>Load/pass<select className="be-in" value={tailIndex} onChange={(event) => setTailIndex(Number(event.target.value))}>{plotPoints.map((point, index) => <option key={`${point.label}-${index}`} value={index}>{point.label} · {point.x.toLocaleString()} IOPS</option>)}</select></label></div>
            {tail.length ? <svg className="lpv-tail" viewBox="0 0 620 190" role="img" aria-label={`Tail distribution for ${selectedTail.label}`}>
              <line className="lpv-axis" x1="48" x2="605" y1="156" y2="156" /><line className="lpv-axis" x1="48" x2="48" y1="12" y2="156" />
              {[0, 0.5, 1].map((share) => { const y = 156 - share * 144; return <g key={share}><line className="lpv-grid" x1="48" x2="605" y1={y} y2={y} /><text className="lpv-tick" x="42" y={y + 4} textAnchor="end">{(share * 100).toFixed(0)}%</text></g>; })}
              <polyline className="lpv-tail-line" points={tail.map((point) => `${48 + (Math.log2(Math.max(0.01, point.us) / Math.max(0.01, tail[0].us)) / Math.max(1, Math.log2(tail[tail.length - 1].us / Math.max(0.01, tail[0].us)))) * 557},${156 - point.share * 144}`).join(" ")} />
              <text className="lpv-tick" x="326" y="183" textAnchor="middle">Latency (µs, log scale)</text>
            </svg> : <div className="lpv-empty">No per-pass histogram was saved for this point.</div>}
          </div>
          <div className="lpv-recovery">
            <div><h3>Recovery timeline</h3><p>Signals share this row’s measured elapsed time. Distinct workflow rows are not aligned to a common clock; their phase order and configured idle intervals remain visible in the workflow record.</p></div>
            {recoveryRows.length > 1 && <label>Measured row<select className="be-in" value={recoveryResult?.name ?? ""} onChange={(event) => setRecoveryRowName(event.target.value)}>{recoveryRows.map((result) => <option key={result.name} value={result.name}>{result.name}</option>)}</select></label>}
            <RecoveryTimeline runId={run.id} result={recoveryResult} />
            {onShowTelemetry && <button className="btn" onClick={onShowTelemetry}>Open detailed per-second traces</button>}
          </div>
        </>
      )}
    </section>
  );
}
