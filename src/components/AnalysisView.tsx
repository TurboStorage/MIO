import { groupCode, groupWindows, summaryRows, evidenceRows } from "../groupEvidence";
import { toCsv } from "../exportCsv";
import { CaptureCoverage } from "./CaptureCoverage";
import { Suspense, lazy, useEffect, useMemo, useRef, useState } from "react";
import { PtsReportView } from "./PtsReportView";
import IdleWaits from "./IdleWaits";
import { runWaits } from "../idleWaits";
import { saveFile } from "../export/save";
import { api } from "../api";
import { useBenchmark } from "../BenchmarkContext";
import type { BenchResult, BenchRun, RunDiff } from "../types";
import { compareGate, compareTestSpecs, deltaAllowed } from "../compareGate";
import { CompareGateBanner } from "./CompareGate";
import { ResultTrust } from "./ResultTrust";
import { engineVersionLabel } from "../resultTrust";
import { BarChart, CellHeatmap, LineChart, MatrixView, ScatterChart, cssVar } from "./AxisChart";
import { ChartExport } from "./ChartExport";
import type { ExportMenuItem } from "./ExportMenu";
import { compareModel, iopsMatrix, outcomeOf as outcomeOfRun, passLatencyGrid, secondLatencyGrid } from "../analysisModel";
import { buildAnalysisReportHtml } from "../export/analysisReport";
import { fmtRate } from "../format";
import { engineUsed } from "../engineUsed";
import { fmtCount, fmtNum, fmtUs } from "./disks/units";
import { badgeLevel, flagLines, hasResult, pairResults, tailValid, verdict, deltaWithinNoise } from "../benchValidity";
import { buildPtsHtml, buildSvgWithCaption, changeLines, diffChipViews, headlineBasis, ioCountLine, latencySource, latencyStampLabel, pooledLatencyLine, spreadLine } from "../resultProvenance";
import ErrorBoundary from "./ErrorBoundary";
import { useThroughput } from "../charts/useRowSeries";
import { CompareExtras, RunDriveFingerprint, RunDriveMap, RunPercentileSkyline, RunQdSweep } from "./charts/viz/results/mounts";

// three.js loads only when the Charts view is opened.
const ResultCharts = lazy(() => import("./ResultCharts"));
const OneResultViews = lazy(() => import("./charts/OneResultViews"));
const PerSecondViews = lazy(() => import("./charts/PerSecondViews"));
const CompareView = lazy(() => import("./charts/CompareView"));
const BlockAnalysisViews = lazy(() => import("./charts/BlockAnalysisViews"));
const RowDetailViews = lazy(() => import("./charts/RowDetailViews"));
const DriveExtrasViews = lazy(() => import("./charts/DriveExtrasViews"));
const ImportPanel = lazy(() => import("./charts/ImportPanel"));
const LatencyPressureView = lazy(() => import("./charts/LatencyPressureView"));
const DriveReportsView = lazy(() => import("./charts/DriveReportsView"));
const StorageInsightsView = lazy(() => import("./charts/StorageInsightsView"));

// The latency heatmap is gone: it divided one whole-run histogram evenly across the pass columns, so every
// pass looked identical. It comes back when per-pass histograms are stored.
type ViewId = "time" | "passes" | "workers" | "latency" | "pressure" | "oio" | "pts" | "charts" | "oneresult" | "persec" | "compare" | "compareall" | "blockheat" | "rowdetail" | "driveextras" | "insights" | "drivereports";

const VIEWS: { id: ViewId; label: string }[] = [
  { id: "time", label: "Throughput & CPU over time" },
  { id: "insights", label: "Storage insights & fingerprint" },
  { id: "passes", label: "Per-pass spread" },
  { id: "workers", label: "Per-worker breakdown" },
  { id: "latency", label: "Latency CDF, nines & hist" },
  { id: "pressure", label: "Latency Pressure" },
  { id: "oio", label: "OIO: device vs host-held" },
  { id: "pts", label: "PTS matrix & rounds" },
  { id: "charts", label: "Charts (3D)" },
  { id: "oneresult", label: "Tail, ladder, CPU heatmap, pass gap, queue" },
  { id: "persec", label: "Per-second (zones, °C, WA, 3D)" },
  { id: "compare", label: "Compare A vs B" },
  { id: "driveextras", label: "Drive extras (commands/s, warnings, throttle time, log 02h diff)" },
  { id: "rowdetail", label: "Row detail (workers, passes, submit, spec, integrity, thermal, timing)" },
  { id: "blockheat", label: "Block size, QD & latency (3D scatter, heat maps)" },
  { id: "compareall", label: "Compare runs and imports" },
  { id: "drivereports", label: "Drive profile reports (archive percentiles, fresh vs used)" },
];
const PRIMARY_VIEWS = VIEWS.filter((v) => v.id === "time" || v.id === "compareall");
const ADVANCED_VIEWS = VIEWS.filter((v) => !PRIMARY_VIEWS.some((primary) => primary.id === v.id));

const bsLabel = (b: number) => (b >= 1048576 ? `${b / 1048576}M` : b >= 1024 ? `${b / 1024}K` : `${b}B`);

/** Saves a text document through the one save path (src/export/save.ts). */
function saveText(name: string, content: string, type: string): Promise<void> {
  return saveFile(name, content, type).then(() => undefined);
}

/** Canvas PNG through the one save path. Rejects when the chart is not drawn yet, so the menu shows the reason. */
function exportChartPng(container: HTMLElement | null, name: string): Promise<void> {
  const cv = container?.querySelector("canvas");
  if (!cv) return Promise.reject(new Error("the chart is not drawn yet"));
  return new Promise<Blob>((resolve, reject) => cv.toBlob((blob) => (blob ? resolve(blob) : reject(new Error("the canvas gave no PNG")))))
    .then((blob) => blob.arrayBuffer())
    .then((buf) => saveFile(name, new Uint8Array(buf), "image/png"))
    .then(() => undefined);
}

/** Not a vector export: the chart is a canvas, so this wraps its PNG in an SVG file (labelled so on the button), with a caption band naming the row, verdict, flags, I/O count and provenance. */
function exportChartSvg(container: HTMLElement | null, name: string, runs: BenchRun[], res: BenchResult | null): Promise<void> {
  const cv = container?.querySelector("canvas");
  if (!cv) return Promise.resolve();
  const wrapper = cv.closest<HTMLElement>("[data-chart-legend]");
  let legend: { label: string; color: string; dashed?: boolean }[] = [];
  try {
    const parsed = JSON.parse(wrapper?.dataset.chartLegend ?? "[]");
    if (Array.isArray(parsed)) legend = parsed.filter((item): item is { label: string; color: string; dashed?: boolean } =>
      item && typeof item.label === "string" && typeof item.color === "string");
  } catch {
    // A missing or malformed optional legend must not prevent chart export.
  }
  const context = runs.length
    ? {
        fixtureOnly: runs.some((run) => run.fixture_only),
        provenance: runs.flatMap((run) => [
          `Run ${run.id} · ${outcomeForRun(run)} · ${Number.isFinite(run.when) && run.when > 0 ? new Date(run.when).toISOString() : "time not recorded"}`,
          `Source: ${run.fixture_only ? "synthetic fixture" : "MapIO"} · App: ${run.app_version ?? "not recorded"}`,
          `Target: ${run.drive_model ?? "model not recorded"} · ${run.drive || "target not recorded"}${run.drive_revision ? ` · firmware ${run.drive_revision}` : ""}${run.drive_serial_hash ? ` · serial hash ${run.drive_serial_hash}` : ""}`,
        ]),
      }
    : undefined;
  return saveFile(name, buildSvgWithCaption(cv.toDataURL("image/png"), cv.width, cv.height, res, legend, context), "image/svg+xml").then(() => undefined);
}

function exportPtsHtmlReport(run: BenchRun): Promise<void> {
  return saveText(`mapio-pts-${run.id}.html`, buildPtsHtml(run), "text/html");
}

const outcomeForRun = outcomeOfRun;

function formatRunWhen(value: number) {
  return Number.isFinite(value) && value > 0 ? new Date(value).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" }) : "Date unavailable";
}

/** The trace chart takes the height the stage leaves under its header (240 px minimum), so a tall window is not a small chart in a big box. */
function useTraceChartHeight(): number {
  const [winH, setWinH] = useState(() => (typeof window === "undefined" ? 800 : window.innerHeight));
  useEffect(() => {
    const onResize = () => setWinH(window.innerHeight);
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, []);
  return Math.min(1000, Math.max(240, winH - 440));
}

export default function AnalysisView({ onOpenBenchmark }: { onOpenBenchmark?: () => void }) {
  const traceH = useTraceChartHeight();
  const { history, refreshHistory, loadOlder, historyError, importedRuns: imported, setImportedRuns: setImported, selectedRunId: runAId, setSelectedRunId: setRunAId } = useBenchmark();
  const [runBId, setRunBId] = useState<number | null>(null);
  const [view, setView] = useState<ViewId>("time");
  const [testIdx, setTestIdx] = useState(0);
  const [runSearch, setRunSearch] = useState("");
  const [targetFilter, setTargetFilter] = useState("all");
  const [sourceFilter, setSourceFilter] = useState("all");
  const [outcomeFilter, setOutcomeFilter] = useState("all");
  const [dateFilter, setDateFilter] = useState("all");
  const [diffs, setDiffs] = useState<RunDiff[] | null>(null);
  const [diffErr, setDiffErr] = useState(false);
  const [comparisonAck, setComparisonAck] = useState<{ key: string; value: boolean }>({ key: "", value: false });
  const chartBoxRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    void refreshHistory();
    const onOpenRun = (event: Event) => {
      const id = Number((event as CustomEvent<{ runId?: string | number }>).detail?.runId);
      if (Number.isFinite(id) && id > 0) {
        setRunAId(id);
        setTestIdx(0);
      }
    };
    window.addEventListener("mapio-open-run", onOpenRun);
    return () => window.removeEventListener("mapio-open-run", onOpenRun);
  }, [refreshHistory, setRunAId]);

  const runA = useMemo(() => history.find((r) => r.id === runAId) ?? null, [history, runAId]);
  useEffect(() => {
    if (!runA) return;
    const isPtsRun = /pts|swordfish/i.test(runA.label) || runA.results.some((r) => r.pre || (r.steady_rounds && r.steady_rounds.length > 0));
    if (isPtsRun) setView("pts");
  }, [runA?.id]);
  const runB = useMemo(() => history.find((r) => r.id === runBId) ?? null, [history, runBId]);
  const comparisonPairKey = runA && runB ? `${runA.id}:${runB.id}` : "";
  const comparisonAcknowledged = comparisonAck.key === comparisonPairKey && comparisonAck.value;
  useEffect(() => setComparisonAck({ key: comparisonPairKey, value: false }), [comparisonPairKey]);
  const comparisonGate = useMemo(() => {
    if (!runA || !runB) return compareGate({ sameRun: true, pending: false, failed: false, diffs: [] });
    if (diffs == null) return compareGate({ sameRun: false, pending: !diffErr, failed: diffErr, diffs: null });
    const pairs = pairResults(runA.results, runB.results);
    const rowDiffs = pairs.flatMap(({ a, b }, index) =>
      compareTestSpecs([a], [b]).map((diff) => ({ ...diff, field: `paired test ${index + 1}: ${diff.field.replace(/^test 1: /, "")}` })),
    );
    return compareGate({ sameRun: runA.id === runB.id, pending: false, failed: false, pairs: pairs.length, diffs: [...diffs, ...rowDiffs] });
  }, [runA, runB, diffs, diffErr]);
  const windows=useMemo(()=>runA && runB && (runA.cell || runB.cell) ? groupWindows(runA,runB) : [], [runA,runB]);
  const comparisonDeltaVisible = !windows.some(row=>row.issue) && deltaAllowed(comparisonGate, comparisonAcknowledged);
  const targets = useMemo(() => [...new Set(history.map((run) => run.drive).filter(Boolean))].sort((a, b) => a.localeCompare(b)), [history]);
  const filteredHistory = useMemo(() => {
    const query = runSearch.trim().toLowerCase();
    const cutoff = dateFilter === "7d" ? Date.now() - 7 * 86400000 : dateFilter === "30d" ? Date.now() - 30 * 86400000 : 0;
    return history.filter((run) => {
      const source = run.fixture_only ? "fixture" : "mapio";
      return (targetFilter === "all" || run.drive === targetFilter)
        && (sourceFilter === "all" || source === sourceFilter)
        && (outcomeFilter === "all" || outcomeForRun(run).toLowerCase() === outcomeFilter)
        && (!cutoff || run.when >= cutoff)
        && (!query || `${run.label} ${run.drive} ${run.drive_model ?? ""} ${run.app_version ?? ""} ${source}`.toLowerCase().includes(query));
    });
  }, [history, runSearch, targetFilter, sourceFilter, outcomeFilter, dateFilter]);

  useEffect(() => {
    if (!runA || !runB || runA.id === runB.id) {
      setDiffs(null);
      setDiffErr(false);
      return;
    }
    let alive = true;
    api
      .benchCompare(runA.id, runB.id)
      .then((d) => {
        if (alive) {
          setDiffs(d);
          setDiffErr(false);
        }
      })
      .catch(() => {
        if (alive) {
          setDiffs(null);
          setDiffErr(true);
        }
      });
    return () => {
      alive = false;
    };
  }, [runA?.id, runB?.id]);

  const res: BenchResult | null = runA?.results[testIdx] ?? runA?.results[0] ?? null;
  // The time chart reads the row's full series file; the inline series is an overview.
  const resSpeed = useThroughput(runA?.id, res);
  const resStep = resSpeed?.stepMs ?? 100;
  const readC = cssVar("--read", "#22d3ee");
  const writeC = cssVar("--write", "#fbb024");
  const accentC = cssVar("--accent", "#7dd3fc");
  const mutedC = cssVar("--muted", "#94a3b8");

  // The chip text is `label` / `detail`; a failed comparison is an error chip, never silence.
  const diffChips = useMemo(() => diffChipViews(diffs, diffErr), [diffs, diffErr]);

  const ptsMatrix = useMemo(() => {
    if (!runA) return null;
    // A SNIA PTS run: the Measurement Window average of every cell (the standard's Measurement Plot), never round 1.
    const pts = runA.pts;
    if (pts) {
      const win = pts.measurement_window ? pts.rounds.slice(pts.measurement_window[0] - 1, pts.measurement_window[1]) : pts.rounds.slice(-1);
      const first = win[0] ?? [];
      const avg = (i: number, f: (c: (typeof first)[number]) => number) => win.reduce((a, r) => a + f(r[i]), 0) / win.length;
      const bss = [...new Set(first.map((c) => c.bs))];
      const rds = [...new Set(first.map((c) => c.read_pct))].sort((a, b) => b - a);
      const metric = (i: number) => (pts.metric === "MB/s" ? avg(i, (c) => c.mb_s / 1e6) : pts.metric.startsWith("average latency") ? avg(i, (c) => c.avg_latency_us) : avg(i, (c) => c.iops));
      const labels = bss.map((b) => `${bsLabel(b)} (${pts.metric})`);
      const cells = bss.map((b) => rds.map((rd) => {
        const i = first.findIndex((c) => c.bs === b && c.read_pct === rd);
        return i < 0 ? null : metric(i);
      }));
      return { labels, rds, cells };
    }
    return iopsMatrix(runA.results);
  }, [runA]);

  const exportBase = runA ? `mapio-${view}${runB ? "-comparison" : ""}` : "mapio-analysis";
  const analysisExportItems: ExportMenuItem[] = [
    {
      id: "measurements",
      label: "Run measurements as CSV",
      disabled: !runA,
      onSelect: () => {
        if(!runA)return;
        const {headers,rows}=summaryRows(runA);
        return saveText(exportBase+"-measurements.csv",toCsv(headers,rows),"text/csv;charset=utf-8");
      },
    },
    {
      id: "samples",
      label: "Selected row samples and passes as CSV",
      disabled: !res,
      onSelect: () => {
        if(!res)return;
        const {headers,rows}=evidenceRows(res);
        if(!rows.length)throw Error("This row has no samples to export.");
        return saveText(exportBase+"-samples.csv",toCsv(headers,rows),"text/csv;charset=utf-8");
      },
    },
    {
      id: "png",
      label: "Chart as PNG image",
      title: res ? undefined : "Select a saved run first: there is no chart to export yet.",
      disabled: !res,
      onSelect: () => exportChartPng(chartBoxRef.current, `${exportBase}.png`),
    },
    {
      id: "svg",
      label: "Chart as PNG in SVG (not vector)",
      title: res ? "The charts are canvases: this saves the PNG wrapped in an SVG file, not a vector drawing." : "Select a saved run first: there is no chart to export yet.",
      disabled: !res,
      onSelect: () => exportChartSvg(chartBoxRef.current, `${exportBase}-png-in-svg.svg`, runA ? [runA, ...(runB ? [runB] : [])] : [], res),
    },
    {
      id: "html",
      label: "Analysis HTML report",
      title: runA ? "One self-contained HTML file: Run A's rows, the compare deltas (only when allowed), latency grids and the IOPS matrix." : "Select a saved run first.",
      disabled: !runA,
      onSelect: () => {
        if (!runA) return Promise.resolve();
        const html = buildAnalysisReportHtml({
          runA,
          runB,
          res,
          gate: comparisonGate,
          deltasVisible: comparisonDeltaVisible,
          generatedAt: new Date().toISOString(),
        });
        return saveText(`${exportBase}.html`, html, "text/html");
      },
    },
    {
      id: "pts",
      label: "PTS HTML report",
      title: runA?.pts ? undefined : "Only for a SNIA PTS run.",
      disabled: !runA?.pts,
      onSelect: () => (runA ? exportPtsHtmlReport(runA) : undefined),
    },
  ];

  return (
    <div className="dk-wrap analysis-layout">
      <aside className="dk-box analysis-nav" aria-label="Run library">
        <section className="analysis-run-library" aria-label="Run library">
          <div className="analysis-run-library-head">
            <div><div className="dk-sub">Run library</div><span className="analysis-run-count">{history.length} loaded</span></div>
            <button className="btn ghost" type="button" onClick={() => void refreshHistory()} aria-label="Refresh run library" title="Refresh run library"><span aria-hidden="true">↻</span></button>
          </div>
          <input className="analysis-run-search" type="search" value={runSearch} onChange={(e) => setRunSearch(e.target.value)} placeholder="Search runs or targets" aria-label="Search runs or targets" />
          <div className="analysis-run-filters">
            <label><span>Target</span>
              <select aria-label="Filter runs by target" value={targetFilter} onChange={(e) => setTargetFilter(e.target.value)}>
                <option value="all">All targets</option>
                {targets.map((target) => <option key={target} value={target}>{target}</option>)}
              </select>
            </label>
            <label><span>Outcome</span>
              <select aria-label="Filter runs by outcome" value={outcomeFilter} onChange={(e) => setOutcomeFilter(e.target.value)}>
                <option value="all">All outcomes</option>
                {(["complete", "partial", "interrupted", "failed", "unknown"] as const).map((value) => <option key={value} value={value}>{value[0].toUpperCase() + value.slice(1)}</option>)}
              </select>
            </label>
            <label><span>Source</span>
              <select aria-label="Filter runs by source" value={sourceFilter} onChange={(e) => setSourceFilter(e.target.value)}>
                <option value="all">All sources</option><option value="mapio">MapIO</option><option value="fixture">Fixture</option>
              </select>
            </label>
            <label><span>Date</span>
              <select aria-label="Filter runs by date" value={dateFilter} onChange={(e) => setDateFilter(e.target.value)}>
                <option value="all">Any time</option><option value="7d">Last 7 days</option><option value="30d">Last 30 days</option>
              </select>
            </label>
          </div>
          {runA && (
            <div className="analysis-selected-run" role="group" aria-label="Selected run summary">
              <div className="analysis-selected-run-top"><strong>{runA.label}</strong><span className={`analysis-outcome ${outcomeForRun(runA).toLowerCase()}`}>{outcomeForRun(runA)}</span></div>
              <div>{runA.fixture_only ? "Fixture" : "MapIO"} · {runA.drive_model ?? runA.drive}</div>
              <div>{formatRunWhen(runA.when)} · {runA.results.length} {runA.results.length === 1 ? "row" : "rows"} · {runA.secs}s</div>
            </div>
          )}
          {runAId != null && !runA && <div className="analysis-run-empty" role="status">The selected run is unavailable in saved history.</div>}
        {historyError && <div role="alert">Could not read saved runs. {historyError}</div>}
        {loadOlder && <button type="button" className="btn ghost" onClick={() => void loadOlder()}>Load older runs</button>}
          <div className="analysis-run-list" role="group" aria-label="Saved runs">
            {filteredHistory.map((run) => (
              <button key={`mapio:${run.id}`} type="button" aria-pressed={runAId === run.id} className={`analysis-run-option${runAId === run.id ? " selected" : ""}`} onClick={() => { setRunAId(run.id); setTestIdx(0); }}>
                <span className="analysis-run-option-title">{run.label || "Unnamed run"}</span>
                <span className="analysis-run-option-meta">{run.drive_model ?? run.drive} · {formatRunWhen(run.when)}</span>
                <span className="analysis-run-option-foot"><span>{run.fixture_only ? "Fixture" : "MapIO"}</span><span className={`analysis-outcome ${outcomeForRun(run).toLowerCase()}`}>{outcomeForRun(run)}</span></span>
              </button>
            ))}
            {filteredHistory.length === 0 && <div className="analysis-run-empty">{history.length ? "No runs match these filters." : "No runs saved yet."}</div>}
          </div>
          {filteredHistory.length === 0 && history.length > 0 && <button className="btn ghost" type="button" onClick={() => { setRunSearch(""); setTargetFilter("all"); setSourceFilter("all"); setOutcomeFilter("all"); setDateFilter("all"); }}>Clear filters</button>}
        </section>
      </aside>

      <div className="analysis-workspace-column">
        <nav className="analysis-views" aria-label="Analysis views">
        <div className="dk-sub">Analysis views</div>
        {PRIMARY_VIEWS.map((v) => (
          <button key={v.id} aria-pressed={view === v.id} className={`btn ${view === v.id ? "primary" : ""}`} onClick={() => setView(v.id)}>
            {v.label}
          </button>
        ))}
        <details className="analysis-secondary" open={ADVANCED_VIEWS.some((v) => v.id === view)}>
          <summary>More analysis ({ADVANCED_VIEWS.length})</summary>
          <div className="analysis-secondary-list">
            {ADVANCED_VIEWS.map((v) => (
              <button key={v.id} aria-pressed={view === v.id} className={`btn ${view === v.id ? "primary" : ""}`} onClick={() => setView(v.id)}>
                {v.label}
              </button>
            ))}
          </div>
        </details>
        </nav>
        {runA?.ds_summary && (() => {
          const ds = runA.ds_summary;
          const dsB = runB?.ds_summary;
          const copyMd = () => {
            const lines = [
              `### MapIO DirectStorage Standard (\`${ds.standard_id}\`) — ${ds.official ? "OFFICIAL" : "UNVERIFIED / CUSTOM"}`,
              `- **Drive:** ${runA.drive_model ?? runA.drive} (${runA.drive_revision ?? "—"}, ${runA.drive_bus ?? "NVMe"})`,
              `- **GPU / Runtime:** ${ds.gpu_adapter ?? "—"} · DirectStorage ${ds.dstorage_version} · Decomp: ${ds.decomp_path} · BypassIO: ${ds.bypassio_active ? "Active" : "Inactive"}`,
              `- **Total Level-Load Time:** ${ds.total_level_load_s.toFixed(2)} s`,
              `- **Effective Output:** ${ds.effective_output_gb_s.toFixed(2)} GB/s`,
              `- **Drive Raw (Uncompressed):** ${ds.drive_raw_gb_s.toFixed(2)} GB/s`,
              `- **Open-World p99 Batch Latency:** ${fmtUs(ds.open_world_p99_us)}`,
              `- **Sustained Thermal 60s:** ${ds.thermal_disk_gb_s.toFixed(2)} GB/s${ds.thermal_delta_c != null ? ` (Δ${ds.thermal_delta_c > 0 ? "+" : ""}${ds.thermal_delta_c.toFixed(1)} °C)` : ""}`,
              `- **Avg CPU Cost:** ${ds.cpu_ms_per_gb_avg.toFixed(1)} ms/GB`,
              ...(ds.disqualify_reasons.length ? [`- **Disqualified:** ${ds.disqualify_reasons.join("; ")}`] : []),
            ];
            void navigator.clipboard?.writeText(lines.join("\n"));
          };
          return (
            <div
              className="dk-box"
              style={{
                display: "flex",
                flexDirection: "column",
                gap: 8,
                padding: "var(--sp-2) var(--sp-3)",
                borderColor: ds.official
                  ? "color-mix(in srgb, var(--ok, #22c55e) 45%, var(--line))"
                  : "color-mix(in srgb, var(--warn, #f59e0b) 55%, var(--line))",
              }}
            >
              <div style={{ display: "flex", flexWrap: "wrap", gap: 8, alignItems: "center", justifyContent: "space-between" }}>
                <div style={{ display: "flex", flexWrap: "wrap", gap: 8, alignItems: "center" }}>
                  <span className={"dk-tag " + (ds.official ? "ok" : "warn")}>
                    {ds.official ? `OFFICIAL · ${ds.standard_id}` : `UNVERIFIED / CUSTOM · ${ds.standard_id}`}
                  </span>
                  <span className="dk-tag">{ds.decomp_path}</span>
                  <span className={"dk-tag " + (ds.bypassio_active ? "ok" : "warn")}>
                    BypassIO: {ds.bypassio_active ? "Active" : "Inactive"}
                  </span>
                  <span className="dim small">
                    {ds.gpu_adapter ?? "Hardware GPU"} · DS {ds.dstorage_version}
                    {runA.drive_model ? ` · ${runA.drive_model}` : ""}
                    {runA.os_build ? ` · Win ${runA.os_build}` : ""}
                  </span>
                </div>
                <button type="button" className="btn-sm" onClick={copyMd}>
                  Copy DS-v1 Markdown
                </button>
              </div>
              <div style={{ display: "flex", flexWrap: "wrap", gap: "var(--sp-4)", fontSize: "var(--fs-base)" }}>
                <span>
                  <b>Total Level Load:</b>{" "}
                  <span className="mono">{ds.total_level_load_s.toFixed(2)} s</span>
                  {dsB && (
                    <span className="dim small mono">
                      {" "}({ds.total_level_load_s - dsB.total_level_load_s >= 0 ? "+" : ""}{(ds.total_level_load_s - dsB.total_level_load_s).toFixed(2)} s vs B)
                    </span>
                  )}
                </span>
                <span>
                  <b>Effective Output:</b>{" "}
                  <span className="mono write">{ds.effective_output_gb_s.toFixed(2)} GB/s</span>
                  {dsB && (
                    <span className="dim small mono">
                      {" "}({ds.effective_output_gb_s - dsB.effective_output_gb_s >= 0 ? "+" : ""}{(ds.effective_output_gb_s - dsB.effective_output_gb_s).toFixed(2)} GB/s vs B)
                    </span>
                  )}
                </span>
                <span>
                  <b>Drive Raw:</b>{" "}
                  <span className="mono read">{ds.drive_raw_gb_s.toFixed(2)} GB/s</span>
                  {dsB && (
                    <span className="dim small mono">
                      {" "}({ds.drive_raw_gb_s - dsB.drive_raw_gb_s >= 0 ? "+" : ""}{(ds.drive_raw_gb_s - dsB.drive_raw_gb_s).toFixed(2)} GB/s vs B)
                    </span>
                  )}
                </span>
                <span>
                  <b>Open-World p99:</b> <span className="mono">{fmtUs(ds.open_world_p99_us)}</span>
                </span>
                <span>
                  <b>Thermal 60s:</b>{" "}
                  <span className="mono">{ds.thermal_disk_gb_s.toFixed(2)} GB/s</span>
                  {ds.thermal_delta_c != null && (
                    <span className="dim mono"> ({ds.thermal_delta_c > 0 ? "+" : ""}{ds.thermal_delta_c.toFixed(1)} °C)</span>
                  )}
                </span>
                <span>
                  <b>CPU:</b> <span className="mono">{ds.cpu_ms_per_gb_avg.toFixed(1)} ms/GB</span>
                </span>
              </div>
              {ds.disqualify_reasons.length > 0 && (
                <div className="small" style={{ color: "var(--warn, #f59e0b)" }}>
                  Disqualified from Official: {ds.disqualify_reasons.join(" · ")}
                </div>
              )}
            </div>
          );
        })()}
        {res?.engine === "dstorage" && (
          <div className="dk-box" style={{ display: "flex", flexWrap: "wrap", gap: "var(--sp-3)", alignItems: "center", fontSize: "var(--fs-sm)" }}>
            <b>DirectStorage 1.4</b>
            <span className="dk-tag">{res.ds_format ?? "uncompressed"}</span>
            <span className="dk-tag">Decomp Path: {res.ds_decomp_path ?? "NONE"}</span>
            {res.ds_workload_mode && <span className="dk-tag">{res.ds_workload_mode}</span>}
            {res.time_to_load_s != null && <span className="mono">Time-to-Load: {res.time_to_load_s.toFixed(2)} s</span>}
            {res.disk_mb_s != null && <span className="mono read">Disk: {(res.disk_mb_s / 1000).toFixed(2)} GB/s</span>}
            {res.output_mb_s != null && <span className="mono write">Output: {(res.output_mb_s / 1000).toFixed(2)} GB/s</span>}
            {res.ratio != null && <span className="mono">Ratio: {res.ratio.toFixed(3)}×</span>}
            {res.cpu_ms_per_gb != null && <span className="mono">CPU: {res.cpu_ms_per_gb.toFixed(1)} ms/GB</span>}
            {res.vram_ring_mb != null && <span className="mono">VRAM ring: {res.vram_ring_mb} MiB</span>}
            {(res.batch_lat_avg_us != null || res.batch_lat_p50_us != null || res.batch_lat_p99_us != null || res.batch_lat_max_us != null) && (
              <span className="mono">
                Per-batch lat: avg {res.batch_lat_avg_us != null ? fmtUs(res.batch_lat_avg_us) : "–"} · p50 {res.batch_lat_p50_us != null ? fmtUs(res.batch_lat_p50_us) : "–"} · p99 {res.batch_lat_p99_us != null ? fmtUs(res.batch_lat_p99_us) : "–"} · max {res.batch_lat_max_us != null ? fmtUs(res.batch_lat_max_us) : "–"} (not per-I/O)
              </span>
            )}
            {res.bypassio && <span className="dim">BypassIO: {res.bypassio}</span>}
            <span className="dim">Same request size, same submitted backlog (not QD-equivalent)</span>
          </div>
        )}
        <div className="dk-box analysis-result-toolbar">
          <div className="analysis-run-context"><strong>Run A</strong><span>{runA ? `${runA.label} · ${outcomeForRun(runA)} · ${runA.fixture_only ? "Fixture" : "MapIO"}` : "Choose a saved run from the library"}</span></div>
          <div className="analysis-run-controls">
            <label className="analysis-run-pick">
              <span>Compare Run B</span>
              <select value={runBId ?? ""} onChange={(e) => setRunBId(e.target.value ? Number(e.target.value) : null)}>
                <option value="">None</option>
                {history.filter((r) => r.id !== runAId).map((r) => (
                  <option key={r.id} value={r.id}>
                    {r.label} ({r.drive})
                  </option>
                ))}
              </select>
            </label>
            {runA && runA.results.length > 0 && (
              <label className="analysis-run-pick">
                <span>Test</span>
                <select value={testIdx} onChange={(e) => setTestIdx(Number(e.target.value))}>
                  {runA.results.map((r, i) => (
                    <option key={`${r.name}-${i}`} value={i}>
                      {r.name}
                    </option>
                  ))}
                </select>
              </label>
            )}
            {/* Export is the last lane of the result toolbar, where its menu opens over the chart, not in the scrolling sidebar. */}
            <div className="analysis-export-slot">
              <ChartExport title={exportBase} items={analysisExportItems} />
            </div>
          </div>
        </div>

        {runA?.cell && <div className="notice" style={{marginBottom:8}}>
          Group {groupCode(runA.cell.host)} · Device {groupCode(runA.cell.member)}
          {runB?.cell && <> · Compared with {groupCode(runB.cell.member)}</>}
        </div>}
        {windows.length>0 && <details open className="notice" style={{marginBottom:8}}>
          <summary>Measurement windows · {windows.some(row=>row.issue)?"Check before comparing · deltas hidden":"Reported times align"}</summary>
          <p>Start gaps and overlap use recorded wall clocks. Check that both computers were synchronized.</p>
          <div style={{maxHeight:172,overflow:"auto"}} tabIndex={0} role="region" aria-label="Group measurement windows">
            {windows.map(w=><div key={w.index}>Row {w.index} · {w.gap!=null && <>{w.gap} ms apart · {w.overlap} ms overlap </>}{w.issue}</div>)}
          </div>
        </details>}
        {runA && runB && (outcomeForRun(runA) !== "Complete" || outcomeForRun(runB) !== "Complete") && (
          <div className="notice warn" role="alert" style={{ marginBottom: 8 }}>
            <strong>Incomplete comparison:</strong> Run A is <b>{outcomeForRun(runA)}</b> and Run B is <b>{outcomeForRun(runB)}</b>. Overall verdict is suppressed; deltas are shown only for compatible valid measured rows.
          </div>
        )}
        {runA && runB && <CompareGateBanner gate={comparisonGate} acknowledged={comparisonAcknowledged} onAck={(value) => setComparisonAck({ key: comparisonPairKey, value })} what="analysis delta" />}
        {diffChips.length > 0 && (
          <div style={{ display: "flex", gap: 8, flexWrap: "wrap", alignItems: "flex-start" }}>
            {diffChips.map((c, i) => (
              <details key={i} className="cmp-chip">
                <summary className={"badge " + (c.level === "warn" ? "warn" : c.level === "error" ? "err" : "info")}>{c.label}</summary>
                <ul className="small">
                  {c.detail.split("\n").map((l, j) => (
                    <li key={j}>{l}</li>
                  ))}
                </ul>
              </details>
            ))}
          </div>
        )}

        <div ref={chartBoxRef} className="dk-box analysis-chart-panel">
          {view === "compareall" ? (
            <Suspense fallback={<div className="dim">Loading comparison…</div>}>
              <CompareView runs={history} imported={imported} importSlot={<ImportPanel onImported={setImported} />} onOpenBenchmark={onOpenBenchmark} />
            </Suspense>
          ) : view === "drivereports" ? (
            <Suspense fallback={<div className="dim">Loading reports…</div>}>
              <DriveReportsView />
            </Suspense>
          ) : view === "insights" && runA && res ? (
            <>
              <Suspense fallback={<div className="dim">Loading storage insights…</div>}>
                <StorageInsightsView run={runA} result={res} history={history} />
              </Suspense>
              <RunDriveFingerprint results={runA.results} />
            </>
          ) : !runA || !res ? (
            <div className="analysis-empty-workspace">
              <section className="analysis-empty-hero">
                <div className="analysis-empty-copy">
                  <span className="analysis-empty-kicker">RESULTS WORKSPACE</span>
                  <strong>{runAId != null ? "This run is unavailable" : "Ready to analyze storage runs"}</strong>
                  <span>{runAId != null ? "Refresh the library or select another saved run." : "Run a benchmark on a drive or import external results to inspect throughput traces, tail latency, queue scaling, and side-by-side comparisons."}</span>
                </div>
                <div className="analysis-empty-hero-actions">
                  {onOpenBenchmark && <button type="button" className="btn primary" onClick={onOpenBenchmark}>Open Benchmark setup</button>}
                  <button type="button" className="btn" onClick={() => setView("compareall")}>Import or compare runs</button>
                </div>
              </section>
              <div className="analysis-empty-grid" aria-label="Analysis areas">
                {[
                  { id: "time" as ViewId, badge: "TRACES", title: "Throughput & CPU", note: "Track 100 ms read/write throughput, per-pass spread, and system CPU overhead over time.", tags: ["MB/s", "IOPS", "CPU %", "Per-pass"] },
                  { id: "latency" as ViewId, badge: "TAILS", title: "Latency profile", note: "Inspect CDF curves, p50–p99.99 nines, histograms, and intended vs. submit-time latency.", tags: ["p50 / p99", "p99.99", "CDF", "Histogram"] },
                  { id: "blockheat" as ViewId, badge: "SCALING", title: "Queue & block size", note: "Explore queue-depth scaling, block-size heat maps, OIO breakdown, and interactive 3D plots.", tags: ["QD1–32", "4K–1M", "3D Surface", "Thermal"] },
                  { id: "compareall" as ViewId, badge: "COMPARE", title: "Compare & import", note: "Overlay MapIO runs with external tool outputs with automatic unit alignment and validity checks.", tags: ["external", "comparison", "import"] },
                ].map((item) => (
                  <button key={item.id} type="button" className={`analysis-empty-tile${view === item.id ? " active" : ""}`} onClick={() => setView(item.id)}>
                    <span className="analysis-empty-tile-badge">{item.badge}</span>
                    <strong>{item.title}</strong>
                    <span className="analysis-empty-tile-note">{item.note}</span>
                    <div className="analysis-empty-tile-tags">{item.tags.map((tag) => <span key={tag} className="analysis-empty-tag">{tag}</span>)}</div>
                    <span className="analysis-empty-tile-link">{item.id === "compareall" ? "Open comparison →" : "Select a run to explore →"}</span>
                  </button>
                ))}
              </div>
              <footer className="analysis-empty-foot">
                <span><strong>Supported imports:</strong> fio JSON · DiskSpd XML &amp; text · CrystalDiskMark · Iometer · elbencho · SPDK · IOR · CSV</span>
                <span className="dim">Outcome, units &amp; provenance preserved on every chart and export</span>
              </footer>
            </div>
          ) : view === "time" ? (
            <>
              <div className="dk-sub">
                {res.name} — Throughput ({resStep >= 1000 ? `${resStep / 1000} s` : `${resStep} ms`} points) &amp; System CPU % · {res.pass_detail?.length ? res.pass_detail.filter((p) => !p.warmup).length : res.passes} measured pass(es)
              </div>
              <div className="small dim">Engine: {engineVersionLabel(res, runA.io_engine, runA.app_version)} · Trace and CPU: {latencySource(res)}.{hasResult(res.flags) && ` Headline speed: ${headlineBasis(res)}.`}</div>
              <ResultTrust r={res} spd={fmtRate} />
              {!hasResult(res.flags) && <div className="dim">No speed was measured.</div>}
              {(hasResult(res.flags) || !!resSpeed?.cpu?.length) && (
                <LineChart
                  height={traceH}
                  stepS={resStep / 1000}
                  yfmt={(v) => fmtRate(v)}
                  yTitle="Speed"
                  percentTitle="Processor load"
                  series={[
                    ...(hasResult(res.flags) ? [{ label: "Throughput", color: res.read_pct >= 50 ? readC : writeC, values: resSpeed?.values ?? [] }] : []),
                    ...(resSpeed?.cpu?.length ? [{ label: "Processor load", color: cssVar("--muted", "#94a3b8"), values: resSpeed.cpu.map((c) => c ?? NaN), percent: true }] : []),
                  ]}
                />
              )}
            </>
          ) : view === "passes" ? (
            <>
              <div className="dk-sub">
                {res.name} — Per-pass speeds ({res.pass_mbps.length} measured{res.warmup_mbps != null ? " + 1 warmup" : ""})
              </div>
              {hasResult(res.flags) ? (
                <BarChart
                  height={230}
                  yfmt={(v) => fmtRate(v)}
                  xTitle="Pass"
                  yTitle="Speed"
                  bars={[
                    ...(res.warmup_mbps != null ? [{ label: "Warm", a: res.warmup_mbps, tip: `Warmup: ${fmtRate(res.warmup_mbps)}` }] : []),
                    ...res.pass_mbps.map((v, i) => ({
                      label: `P${i + 1}`,
                      a: v,
                      tip: `Pass ${i + 1}: ${fmtRate(v)}${res.pass_slowest_pct?.[i] != null ? ` (slowest ${res.pass_slowest_pct[i].toFixed(0)}%)` : ""}`,
                    })),
                  ]}
                  aColor={res.read_pct >= 50 ? readC : writeC}
                />
              ) : (
                <div className="dim">No speed was measured.</div>
              )}
              <div className="small dim">
                Engine: {engineVersionLabel(res, runA.io_engine, runA.app_version)} · Headline: {headlineBasis(res)}. {spreadLine(res) || "One measured pass: no spread to show."} {ioCountLine(res)}.
              </div>
              <ResultTrust r={res} spd={fmtRate} />
              <CaptureCoverage row={res} />
            </>
          ) : view === "workers" ? (
            <>
              <div className="dk-sub">
                {res.name} — Requests and processor load per worker ({res.workers?.length ?? 0} {res.workers?.length === 1 ? "worker" : "workers"})
              </div>
              {res.workers?.length ? (
                <BarChart
                  height={230}
                  yfmt={fmtCount}
                  xTitle="Worker"
                  yTitle="Requests"
                  bPercentTitle="Processor load"
                  bars={res.workers.map((w, i) => ({
                    label: `W${i}`,
                    a: w.ops,
                    b: w.cpu_pct ?? undefined,
                    tip: `W${i}: ${fmtNum(w.ops)} requests · processor ${w.cpu_pct == null ? "not measured" : `${w.cpu_pct.toFixed(1)}%`} · QD ${(w.qd_device ?? 0).toFixed(1)} · CPUs [${w.cpus.join(",")}]`,
                  }))}
                  aColor={res.read_pct >= 50 ? readC : writeC}
                  bColor={cssVar("--muted", "#94a3b8")}
                />
              ) : (
                <div className="dim">No per-worker data recorded for this older run.</div>
              )}
            </>
          ) : view === "latency" ? (
            <>
              <div className="dk-sub">{res.name} — Latency Nines &amp; Histogram</div>
              <ResultTrust r={res} spd={fmtRate} />
              <div className="small dim">
                Source: {latencySource(res)}{latencyStampLabel(res.lat_stamp) ? ` (${latencyStampLabel(res.lat_stamp)})` : ""}{res.submit_lat_avg_us != null ? `. Intended-time latency (from when each paced request was due); submit-time view: avg ${fmtUs(res.submit_lat_avg_us)}${res.submit_p99_us != null ? `, p99 ${fmtUs(res.submit_p99_us)}` : ""}` : ""}. {ioCountLine(res)}.
                {res.lat_stddev_us != null && <> Stddev {fmtUs(res.lat_stddev_us)} (sample, fastest pass).</>}
              </div>
              {res.pooled_lat && (
                <div className="small dim">
                  {pooledLatencyLine(res.pooled_lat)}
                </div>
              )}
              {res.first_done_s != null && (
                <div className="small dim">
                  First worker done at {res.first_done_s.toFixed(2)} s: {fmtRate(res.first_done_mbps ?? 0)} moved up to then with every worker busy (the headline is last-done).
                </div>
              )}
              {res.lat_per_s && res.lat_per_s.length > 0 && (
                <details className="small">
                  <summary>Per-second latency ({res.lat_per_s.length} seconds, 8-per-octave buckets)</summary>
                  <table className="mono small">
                    <thead><tr><th>s</th><th>requests</th><th>mean</th><th>p50</th><th>p99</th><th>p99.9</th></tr></thead>
                    <tbody>
                      {res.lat_per_s.slice(0, 600).map((x) => (
                        <tr key={x.s}><td>{x.span_s ? `${x.s}–${x.s + x.span_s}` : x.s}</td><td>{x.ops}</td><td>{fmtUs(x.mean_us)}</td><td>{fmtUs(x.p50_us)}</td><td>{fmtUs(x.p99_us)}</td><td>{fmtUs(x.p999_us)}</td></tr>
                      ))}
                    </tbody>
                  </table>
                </details>
              )}
              {hasResult(res.flags) ? (
                <ScatterChart
                  height={220}
                  xlog
                  connect
                  xTitle="Tail percentile (1 / (1 - q))"
                  yTitle="Latency"
                  xfmt={(v) => `${v}x`}
                  yfmt={(v) => fmtUs(v)}
                  dots={[
                    { q: 0.5, x: 2, y: res.p50_us, color: accentC, label: `p50 ${fmtUs(res.p50_us)}` },
                    { q: 0.95, x: 20, y: res.p95_us, color: accentC, label: `p95 ${fmtUs(res.p95_us)}` },
                    { q: 0.99, x: 100, y: res.p99_us, color: readC, label: `p99 ${fmtUs(res.p99_us)}` },
                    { q: 0.999, x: 1000, y: res.p999_us, color: readC, label: `p99.9 ${fmtUs(res.p999_us)}` },
                    { q: 0.9999, x: 10000, y: res.p9999_us, color: writeC, label: `p99.99 ${fmtUs(res.p9999_us)}` },
                    { q: 0.99999, x: 100000, y: res.p99999_us, color: writeC, label: `p99.999 ${fmtUs(res.p99999_us)}` },
                  ]
                    // Drop the nines this row has too few I/Os for (n >= 10 / (1 - q)); same rule as the results table.
                    .filter((d) => d.y > 0 && tailValid(res.ops_r + res.ops_w, d.q))
                    .map(({ q: _q, ...d }) => d)}
                />
              ) : (
                <div className="dim">No latency was measured.</div>
              )}
              {(() => {
                const ops = res.ops_r + res.ops_w;
                const dropped = [["p99.9", 0.999], ["p99.99", 0.9999], ["p99.999", 0.99999]].filter(([, q]) => !tailValid(ops, q as number)).map(([n]) => n);
                return dropped.length && hasResult(res.flags) ? <div className="small dim">Not shown (too few I/Os, {fmtNum(ops)} here): {dropped.join(", ")}.</div> : null;
              })()}
              {(() => {
                // Heatmaps of saved percentiles, never counts: per pass (pass_detail) and per second (lat_per_s).
                const perPass = passLatencyGrid(res);
                const perSecond = secondLatencyGrid(res);
                if (!perPass && !perSecond) return null;
                return (
                  <>
                    {perPass && (
                      <>
                        <div className="dk-sub">{res.name} — Latency per pass</div>
                        <div className="small dim">{perPass.basis}</div>
                        <MatrixView rowLabels={perPass.rowLabels} colLabels={perPass.colLabels} cells={perPass.values} fmt={fmtUs} corner="Measure" fitContent />
                      </>
                    )}
                    {perSecond && (
                      <>
                        <div className="dk-sub">{res.name} — Latency per second</div>
                        <div className="small dim">{perSecond.basis}</div>
                        <CellHeatmap rowLabels={perSecond.rowLabels} colLabels={perSecond.colLabels} values={perSecond.values} fmt={fmtUs} xTitle="Second" />
                      </>
                    )}
                  </>
                );
              })()}
              <RunPercentileSkyline results={runA.results} />
            </>
          ) : view === "oio" ? (
            <>
              <div className="dk-sub">{res.name} — Outstanding I/O: Requested vs Device vs Host-held</div>
              <ResultTrust r={res} spd={fmtRate} />
              <BarChart
                height={220}
                yfmt={(v) => v.toFixed(1)}
                xTitle="Metric"
                yTitle="Queue Depth"
                bars={[
                  { label: "Requested", a: res.total_oio ?? res.qd * res.threads, tip: `Requested: ${res.total_oio ?? res.qd * res.threads}` },
                  { label: "Device OIO", a: res.qd_device ?? 0, tip: `Device OIO: ${(res.qd_device ?? 0).toFixed(2)}` },
                  { label: "Host-held", a: res.qd_host_held ?? 0, tip: `Host-held: ${(res.qd_host_held ?? 0).toFixed(2)}` },
                ]}
                aColor={accentC}
              />
            </>
          ) : view === "pressure" ? (
            <Suspense fallback={<div className="dim">Loading latency pressure…</div>}>
              <LatencyPressureView run={runA} comparisonRun={runB} onShowTelemetry={() => setView("persec")} />
            </Suspense>
          ) : view === "charts" ? (
            <ErrorBoundary name="3D Results charts">
              <Suspense fallback={<div className="dim" role="status">Loading 3D Results charts…</div>}>
                <ResultCharts results={runA.results} runLabel={`${runA.label} (${runA.drive})`} selectedIndex={testIdx} onSelectIndex={setTestIdx} />
              </Suspense>
            </ErrorBoundary>
          ) : view === "oneresult" ? (
            <Suspense fallback={<div className="dim">Loading charts…</div>}>
              <OneResultViews results={runA.results} runLabel={`${runA.label} (${runA.drive})`} />
            </Suspense>
          ) : view === "persec" ? (
            <Suspense fallback={<div className="dim">Loading charts…</div>}>
              <PerSecondViews source={{ kind: "run", runId: runA.id, files: runA.telemetry_files ?? [], results: runA.results }} />
            </Suspense>
          ) : view === "driveextras" ? (
            <Suspense fallback={<div className="dim">Loading charts…</div>}>
              <DriveExtrasViews run={{ runId: runA.id, results: runA.results }} />
            </Suspense>
          ) : view === "rowdetail" ? (
            <Suspense fallback={<div className="dim">Loading charts…</div>}>
              <RowDetailViews results={runA.results} runLabel={`${runA.label} (${runA.drive})`} run={runA} />
            </Suspense>
          ) : view === "blockheat" ? (
            <>
              <Suspense fallback={<div className="dim">Loading charts…</div>}>
                <BlockAnalysisViews results={runA.results} runLabel={`${runA.label} (${runA.drive})`} />
              </Suspense>
              <RunQdSweep results={runA.results} />
              <RunDriveMap run={runA} />
            </>
          ) : view === "pts" ? (
            <>
              {runA.pts && <PtsReportView rep={runA.pts} />}
              <IdleWaits waits={runWaits(runA)} />
              <div className="dk-sub">{runA.pts ? `Measurement Window averages (${runA.pts.metric})` : "IOPS matrix and measured steady-state rounds"}</div>
              {ptsMatrix && (
                <MatrixView
                  rowLabels={ptsMatrix.labels}
                  colLabels={ptsMatrix.rds.map((r) => `${r}%`)}
                  cells={ptsMatrix.cells}
                  fmt={(v) => fmtNum(v)}
                />
              )}
              {res.steady_rounds && res.steady_rounds.length > 0 ? (
                <div style={{ marginTop: 12 }}>
                  <div className="small dim">
                    {res.name}: {res.steady_rounds.length} steady-state round{res.steady_rounds.length === 1 ? "" : "s"} ·{" "}
                    {res.steady === true ? `app gate (2% / 1%) settled at ${res.steady_at_s.toFixed(0)} s` : "app gate (2% / 1%) not settled"}
                    {res.pts_steady != null && ` · PTS 2.0.2 (20% / 10%): ${res.pts_steady ? "steady" : "not steady"}`}{res.steady_metric && ` · judged on ${res.steady_metric} (headline stays MB/s)`}
                    {res.steady_range_pct != null && res.steady_slope_pct != null && ` · window range ${res.steady_range_pct.toFixed(1)}%, slope ${res.steady_slope_pct.toFixed(1)}%`}
                  </div>
                  {changeLines(res).map((l) => (
                    <div key={l} className="small dim">
                      {l}
                    </div>
                  ))}
                  <LineChart
                    height={170}
                    stepS={1}
                    yfmt={(v) => fmtRate(v)}
                    series={[
                      { label: "Round mean", color: writeC, values: res.steady_rounds },
                      // The window the headline comes from: the last five rounds (the dashed segment sits over them).
                      ...(res.steady_rounds.length >= 5 && res.mbps > 0
                        ? [{ label: "Steady window mean (last 5)", color: accentC, dashed: true, values: new Array<number>(5).fill(res.mbps) }]
                        : []),
                    ]}
                  />
                  <div className="small dim">
                    Headline {fmtRate(res.mbps)}
                    {res.steady_whole_mbps != null && ` (window mean; whole-run mean was ${fmtRate(res.steady_whole_mbps)})`}. Latency and percentiles: {latencySource(res)}.
                  </div>
                </div>
              ) : (
                <div className="small dim" style={{ marginTop: 12 }}>
                  No steady-state rounds saved for {res.name} (the test did not use the steady-state gate, or the run predates it).
                  Pass speeds are on the "Per-pass spread" view; they are not rounds.
                </div>
              )}
              <div className="small dim" style={{ marginTop: 8 }} hidden={!!runA.pts}>
                SNIA PTS 2.0.2 evaluation: {runA.size_mb >= 1024 ? `${(runA.size_mb / 1024).toFixed(1)} GiB` : `${runA.size_mb} MiB`} active span
                {runA.results.some((r) => r.pre) ? " · WIPC preconditioned" : " · no preconditioning row"} · Export full report via &ldquo;Export PTS HTML&rdquo;.
              </div>
            </>
          ) : (
            <>
              <div className="dk-sub">Compare Run A vs Run B</div>
              {runB && <div className="dim small">Run A engine: {engineUsed(runA)} · Run B engine: {engineUsed(runB)}</div>}
              {!runB ? (
                <div className="dim">Select Run B above to compare.</div>
              ) : (
                <div style={{ overflowX: "auto" }}>
                  {/* Rows are paired by test definition (seq/random, block size, QD, threads, read %), never by name or
                      position; a test with no match in the other run simply has no row. */}
                  {(() => {
                    const pairs = pairResults(runA.results, runB.results);
                    // Same rule as the HTML report: paired by definition, each delta from compareModel and only when the gate allows.
                    const model = compareModel(runA.results, runB.results, comparisonDeltaVisible);
                    const unpaired = model.unpaired;
                    const badge = (v: ReturnType<typeof verdict>, flags?: string[]) => (
                      <span className={"badge " + (badgeLevel(v) === "err" ? "err" : badgeLevel(v) === "warn" ? "warn" : "info")} title={flagLines(flags).join("\n") || v}>
                        {v}
                      </span>
                    );
                    if (model.rows.length === 0) {
                      return (
                        <div className="analysis-run-empty" role="status">
                          No test in Run A has the same definition (block size, queue depth, threads, read share, sequential or random) in Run B, so there is nothing to compare. Choose another Run B above.
                          {unpaired > 0 ? ` ${unpaired} test(s) of Run A are unpaired.` : ""}
                        </div>
                      );
                    }
                    return (
                      <>
                        <table className="be-table mono" style={{ fontSize: "var(--fs-sm)" }}>
                          <thead>
                            <tr>
                              <th>Test</th>
                              <th>Run A</th>
                              <th>Run B</th>
                              <th>Delta %</th>
                              <th>Basis</th>
                              <th>Inside A spread?</th>
                              <th>Validity A / B</th>
                              <th>Engine (A / B)</th>
                              <th>Why flagged</th>
                            </tr>
                          </thead>
                          <tbody>
                            {model.rows.map((row, i) => {
                              const d = row.delta;
                              const noise = row.noisePct;
                              return (
                                <tr key={`${row.name}-${i}`}>
                                  <td>{row.name}{row.nameB ? ` (B: ${row.nameB})` : ""}</td>
                                  <td>{fmtRate(row.aMbps)}</td>
                                  <td>{fmtRate(row.bMbps)}</td>
                                  <td style={{ color: !d || deltaWithinNoise(d.pct, noise) ? mutedC : d.pct > 0 ? readC : writeC }}>
                                    {d ? (row.isTie ? "+0.00% (tie)" : `${d.pct >= 0 ? "+" : ""}${d.pct.toFixed(2)}%`) : "n/a"}
                                  </td>
                                  <td>{d ? `${d.basis}${noise == null ? " · pass CV unknown (one pass)" : ` · pass CV ±${noise.toFixed(1)}%`}` : "not comparable"}</td>
                                  <td>{row.inside == null ? "one pass: unknown" : row.inside ? "yes" : "no"}</td>
                                  <td>
                                    {badge(row.verdictA, row.flagsA)} {badge(row.verdictB, row.flagsB)}
                                  </td>
                                  <td>{row.engineA} / {row.engineB}</td>
                                  <td className="small" style={{ whiteSpace: "normal", minWidth: 240, textAlign: "left" }}>{row.flagReasons.length ? row.flagReasons.join(" ") : "No issues flagged"}</td>
                                </tr>
                              );
                            })}
                          </tbody>
                        </table>
                        {unpaired > 0 && <div className="small dim">{unpaired} test(s) of Run A have no test with the same definition in Run B and are not listed.</div>}
                        {comparisonDeltaVisible && <CompareExtras a={runA.results} b={runB.results} diffs={diffs} pairs={pairs} pairIndex={testIdx} />}
                      </>
                    );
                  })()}
                </div>
              )}
            </>
          )}
        </div>
      </div>
    </div>
  );
}
