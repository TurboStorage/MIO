import { GroupPairs } from "../GroupPairs";
// Compare view (PLAN-result-charts.md, "Compare view (several results)"): pick saved results by drive, test shape and
// date; overlay tail curves and percentile ladders; a latency landscape across sessions (3D ridges); a per-tool normal
// zone (median +- 3 x MAD) with outliers; results from before a known fix drawn hollow and labelled void. The data
// rules live in ../../charts/compare.ts. Imported runs (fio, DiskSpd, Iometer) are separate series with their own
// zone and rank and keep their tool name and version on every row; they are never mixed into MapIO's numbers.
// Colour is per tool (toolColor), the same in every chart; dash means one thing each (void = dashed, from percentiles
// = dotted).
import { Suspense, lazy, useMemo, useState, type ReactNode } from "react";
import type { BenchRun } from "../../types";
import { isSafePublicationUrl, type ImportedRun } from "../../charts/contracts";
import {
  KNOWN_FIXES,
  MAPIO_TOOL,
  comparisonContextMismatches,
  comparisonEligibility,
  landscape,
  landscapeSessions,
  DIRECTION_LABEL,
  directionView,
  ladderOverlay,
  lineDash,
  listDrives,
  listShapes,
  metricOf,
  rankRows,
  rowLabel,
  rowsOf,
  rowsOfShape,
  selectRows,
  tailOverlay,
  throughputMBps,
  toolColor,
  toolsOf,
  zonesByRow,
  type CompareRow,
  type Direction,
  type LadderSeries,
  type TailSeries,
  type ZoneMetric,
} from "../../charts/compare";
import { autoRange, formatNumber, makeScale, ticks } from "../../plot3dMath";
import { fmtUsAxis } from "../../resultCharts";
import { ChartExport } from "../ChartExport";
import { csvCell } from "../../export/chartRows";
import type { Plot3DAxis, Plot3DMark } from "../Plot3D";
import "./compare.css";

const Plot3D = lazy(() => import("../Plot3D"));

const MAX_DRAWN = 24;
const n0 = (v: number) => Math.round(v).toLocaleString();
const fmtUs = (v: number | null) => (v == null ? "n/a" : fmtUsAxis(v));
const fmtDate = (ms: number | null) => (ms == null ? "no date" : new Date(ms).toISOString().slice(0, 16).replace("T", " "));
const dayStart = (s: string) => (s ? new Date(`${s}T00:00:00`).getTime() : null);
const dayEnd = (s: string) => (s ? new Date(`${s}T23:59:59.999`).getTime() : null);
const METRICS: { id: ZoneMetric; label: string }[] = [
  { id: "iops", label: "IOPS" },
  { id: "p99_us", label: "p99 latency" },
  { id: "mbps", label: "Throughput" },
];

export default function CompareView({ runs, imported, importSlot, onOpenBenchmark }: { runs: BenchRun[]; imported: ImportedRun[]; importSlot?: ReactNode; onOpenBenchmark?: () => void }) {
  const [drive, setDrive] = useState<string | null>(null); // null = the drive with most runs
  const [shape, setShape] = useState<string | null>(null);
  const [name, setName] = useState("");
  const [from, setFrom] = useState("");
  const [to, setTo] = useState("");
  const [includeImported, setIncludeImported] = useState(true);
  const [hideVoid, setHideVoid] = useState(false);
  const [metric, setMetric] = useState<ZoneMetric>("iops");
  const [landTool, setLandTool] = useState<string | null>(null);
  const [dir, setDir] = useState<Direction>("total"); // which direction the tail and ladder show (default Total)

  const allRows = useMemo(() => rowsOf([...runs.map((run) => ({ kind: "mapio" as const, run })), ...imported.map((run) => ({ kind: "imported" as const, run }))]), [runs, imported]);
  const drives = useMemo(() => listDrives(allRows), [allRows]);
  const driveSel = drive === "" ? "" : drive && drives.some((d) => d.drive === drive) ? drive : drives[0]?.drive ?? "";

  const pool = useMemo(() => selectRows(allRows, { drive: driveSel || null, fromMs: dayStart(from), toMs: dayEnd(to), includeImported, hideVoid }), [allRows, driveSel, from, to, includeImported, hideVoid]);
  const shapes = useMemo(() => listShapes(pool), [pool]);
  const shapeSel = shape && shapes.some((s) => s.key === shape) ? shape : shapes[0]?.key ?? null;
  const names = useMemo(() => (shapeSel ? [...new Set(rowsOfShape(pool, shapeSel).map((r) => r.name))] : []), [pool, shapeSel]);
  const nameSel = names.includes(name) ? name : "";
  const rows = useMemo(() => (shapeSel ? rowsOfShape(pool, shapeSel, { byName: !!nameSel, name: nameSel }) : []), [pool, shapeSel, nameSel]);

  const metricEligibility = useMemo(() => {
    const peers = rows.filter((row) => !row.imported);
    return new Map(rows.filter((row) => row.imported && row.metric).map((row) => {
      const candidates = peers.filter((peer) => peer.key === row.key);
      if (!candidates.length) return [row.id, "Reference only: no MapIO row with the same workload shape."] as const;
      const checks = candidates.map((peer) => ({ peer, result: comparisonEligibility(row, peer) }));
      const eligible = checks.find((check) => check.result.eligible);
      if (eligible) return [row.id, `Eligible against ${eligible.peer.runLabel}; deltas and ranks require matching metric definitions and units.`] as const;
      const closest = checks.sort((a, b) => a.result.reasons.length - b.result.reasons.length)[0];
      return [row.id, `Not eligible against ${closest.peer.runLabel}: ${closest.result.reasons.join("; ")}.`] as const;
    }));
  }, [rows]);
  const zones = useMemo(() => zonesByRow(rows, metric, !!nameSel), [rows, metric, nameSel]);
  const ranks = useMemo(() => {
    const next = rankRows(rows, metric);
    for (const row of rows) if (row.imported && row.metric && !metricEligibility.get(row.id)?.startsWith("Eligible against ")) next.set(row.id, null);
    return next;
  }, [rows, metric, metricEligibility]);
  const outlierIds = useMemo(() => new Set(rows.filter((r) => zones.get(r.id)?.outlier).map((r) => r.id)), [rows, zones]);
  const drawn = useMemo(() => rows.slice(-MAX_DRAWN), [rows]);

  // The tail and the ladder show the chosen direction; a row that did not record it is listed as not recorded, never drawn as zero.
  const dirView = useMemo(() => directionView(drawn, dir), [drawn, dir]);
  const tail = useMemo(() => tailOverlay(dirView.rows), [dirView]);
  const ladder = useMemo(() => ladderOverlay(dirView.rows), [dirView]);
  const tools = useMemo(() => toolsOf(rows), [rows]);
  const landToolSel = landTool && tools.includes(landTool) ? landTool : tools[0] ?? MAPIO_TOOL;
  const sessions = useMemo(() => (shapeSel ? landscapeSessions(rows, shapeSel, landToolSel) : 0), [rows, shapeSel, landToolSel]);
  const ridges = useMemo(() => (shapeSel && sessions >= 2 ? landscape(rows, shapeSel, landToolSel) : []), [rows, shapeSel, landToolSel, sessions]);
  // Fewer than 2 sessions: the 2D tail of this tool's rows stands in for the landscape.
  const landTail = useMemo(() => (sessions < 2 ? tailOverlay(directionView(rows.filter((r) => r.tool === landToolSel), dir).rows) : null), [rows, sessions, landToolSel, dir]);

  const voidCount = rows.filter((r) => r.void).length;
  return (
    <div className="cmp">
      <div className="cb-head">
        <div className="dk-sub">Compare results</div>
        <ChartExport
          title="Compare results"
          scope=".cmp"
          formats={["png"]}
          rows={() => ({
            headers: [
              "Tool",
              "Version",
              "Run label",
              "Drive",
              "Timestamp (UTC ISO)",
              "Test",
              "Block size (B)",
              "QD",
              "Threads",
              "Read (%)",
              "Access",
              "Metric",
              "Throughput (MB/s)",
              "Throughput (B/s)",
              "IOPS",
              "p50 (µs)",
              "p99 (µs)",
              "p99.9 (µs)",
              "I/Os",
              "Void",
              "Filter (drive)",
              "Filter (shape)",
              "Filter (name)",
              "Filter (direction)",
            ],
            rows: rows.map((r) => [
              r.tool,
              r.version,
              r.runLabel,
              r.drive ?? "",
              r.when != null && Number.isFinite(r.when) ? new Date(r.when).toISOString() : "",
              r.name,
              csvCell(r.shape.bs),
              csvCell(r.shape.qd),
              csvCell(r.shape.threads),
              csvCell(r.shape.read_pct),
              r.shape.seq ? "sequential" : "random",
              metric,
              csvCell(throughputMBps(r)),
              csvCell(r.mbps),
              csvCell(r.iops),
              csvCell(r.p50_us),
              csvCell(r.p99_us),
              csvCell(r.p999_us),
              csvCell(r.ios),
              r.void ? "yes" : "no",
              driveSel || "All drives",
              shapeSel ?? "",
              nameSel || "All names",
              dir,
            ]),
          })}
        />
      </div>
      {importSlot}
      {includeImported && <GroupPairs runs={runs} imported={imported} />}
      <div className="cmp-pickers">
        <label>
          Drive
          <select value={driveSel} onChange={(e) => setDrive(e.target.value)}>
            {drives.length === 0 && <option value="">(no saved runs)</option>}
            {drives.map((d) => (
              <option key={d.drive} value={d.drive}>
                {d.drive} ({d.runs} run{d.runs === 1 ? "" : "s"})
              </option>
            ))}
          </select>
        </label>
        <label>
          Test shape (block size, queue depth, threads, read %, seq/rnd)
          <select value={shapeSel ?? ""} onChange={(e) => setShape(e.target.value)}>
            {shapes.length === 0 && <option value="">(none)</option>}
            {shapes.map((s) => (
              <option key={s.key} value={s.key}>
                {s.label} · {s.runs} run{s.runs === 1 ? "" : "s"} · {s.tools.join(", ")}
              </option>
            ))}
          </select>
        </label>
        <label>
          Test name
          <select value={nameSel} onChange={(e) => setName(e.target.value)}>
            <option value="">Any name</option>
            {names.map((n) => (
              <option key={n} value={n}>
                {n}
              </option>
            ))}
          </select>
        </label>
        <label>
          From
          <input type="date" value={from} onChange={(e) => setFrom(e.target.value)} />
        </label>
        <label>
          To
          <input type="date" value={to} onChange={(e) => setTo(e.target.value)} />
        </label>
        <label>
          Tail and ladder show
          <select value={dir} onChange={(e) => setDir(e.target.value as Direction)}>
            {(["total", "read", "write"] as const).map((d) => (
              <option key={d} value={d}>
                {DIRECTION_LABEL[d]}
              </option>
            ))}
          </select>
        </label>
        <label>
          Zone and rank by
          <select value={metric} onChange={(e) => setMetric(e.target.value as ZoneMetric)}>
            {METRICS.map((m) => (
              <option key={m.id} value={m.id}>
                {m.label}
              </option>
            ))}
          </select>
        </label>
        <label className="cmp-check">
          <input type="checkbox" checked={includeImported} onChange={(e) => setIncludeImported(e.target.checked)} />
          Include imported runs ({imported.length})
        </label>
        <label className="cmp-check">
          <input type="checkbox" checked={hideVoid} onChange={(e) => setHideVoid(e.target.checked)} />
          Hide void runs
        </label>
      </div>

      {rows.length === 0 ? (
        allRows.length === 0 ? (
          <section className="cmp-empty-state" aria-label="Start a comparison">
            <div className="cmp-empty-intro">
              <strong>No comparable results yet</strong>
              <span>Choose an output file above or make a local run. Once results are available, this view lines up matching test shapes and keeps each tool separate.</span>
            </div>
            <div className="cmp-empty-cards">
              <div><b>Import a result</b><span>Load a supported benchmark output above to compare it with this run.</span></div>
              <div><b>Save a MapIO run</b><span>Local runs appear in the Run library automatically.</span>{onOpenBenchmark && <button type="button" className="btn" onClick={onOpenBenchmark}>Open Benchmark setup</button>}</div>
              <div><b>Compare like for like</b><span>Match block size, depth, worker count, direction, test name, and date range.</span></div>
            </div>
          </section>
        ) : <div className="cmp-note">No result matches this drive, test shape and date range. Widen the filters above.</div>
      ) : (
        <>
          <div className="cmp-note">
            {rows.length} row{rows.length === 1 ? "" : "s"} of this test from {new Set(rows.map((r) => r.runKey)).size} run{new Set(rows.map((r) => r.runKey)).size === 1 ? "" : "s"}
            {tools.length > 1 ? `; ${tools.join(", ")} are separate series (own zone, own rank)` : ""}.
            {voidCount > 0 && ` ${voidCount} void (dashed, hollow markers): made before a known fix, not ranked and not in the normal zone. Known fix: ${KNOWN_FIXES.map((f) => f.title).join("; ")}.`}
            {rows.length > MAX_DRAWN && ` Only the newest ${MAX_DRAWN} of ${rows.length} rows are drawn; narrow the dates to see the rest (the table lists all).`}
          </div>

          <div className="cmp-h">Tail: share of I/Os slower than a latency (log both ways)</div>
          <TailChart series={tail.series} outlierIds={outlierIds} />
          <TailLegend series={tail.series} outlierIds={outlierIds} />
          {tail.series.some((s) => s.fromPercentiles) && (
            <div className="cmp-note">Dotted lines run through a tool&apos;s printed percentile points because the tool saved no histogram: from percentiles.</div>
          )}
          {tail.series.some((s) => s.fromBuckets) && (
            <div className="cmp-note">Dashed step lines run through a tool&apos;s coarse latency buckets because it saved no histogram or percentiles: from buckets.</div>
          )}
          {tail.skipped.length > 0 && <div className="cmp-note">Not drawn (no histogram, percentile points or buckets): {tail.skipped.join("; ")}.</div>}
          {dir !== "total" && dirView.missing.length > 0 && (
            <div className="cmp-note">
              Not recorded for {DIRECTION_LABEL[dir]} (left out, not drawn as zero): {dirView.missing.join("; ")}.
            </div>
          )}

          <div className="cmp-h">Percentile ladder (log latency)</div>
          <LadderChart series={ladder} outlierIds={outlierIds} />
          <div className="cmp-note">A rung with fewer than 10 I/Os beyond it is drawn as a small dot: the number is not trusted.</div>

          <Legend rows={dirView.rows} ranks={ranks} outlierIds={outlierIds} />

          <div className="cmp-h">Latency landscape across sessions</div>
          {tools.length > 1 && (
            <div className="cmp-pickers">
              <label>
                Tool (one tool per landscape; imports are never drawn with MapIO)
                <select value={landToolSel} onChange={(e) => setLandTool(e.target.value)}>
                  {tools.map((t) => (
                    <option key={t} value={t}>
                      {t}
                    </option>
                  ))}
                </select>
              </label>
            </div>
          )}
          {sessions >= 2 ? (
            <Landscape ridges={ridges} />
          ) : (
            <>
              <div className="cmp-note">
                The landscape needs 2+ sessions of the same test; this test has {sessions} session{sessions === 1 ? "" : "s"} for {landToolSel}. Showing its 2D tail instead.
              </div>
              <TailChart series={landTail?.series ?? []} outlierIds={outlierIds} />
              <TailLegend series={landTail?.series ?? []} outlierIds={outlierIds} />
            </>
          )}

          <div className="cmp-h">Matched rows</div>
          <ZoneLines rows={rows} zones={zones} metric={metric} />
          <RowTable rows={rows} ranks={ranks} zones={zones} metric={metric} metricEligibility={metricEligibility} />
        </>
      )}
    </div>
  );
}

// ---- 2D charts -------------------------------------------------------------------------------------------------

const W = 720;
const H = 300;
const M = { l: 58, r: 14, t: 10, b: 36 };

function Marker({ x, y, color, hollow, diamond, small }: { x: number; y: number; color: string; hollow: boolean; diamond: boolean; small?: boolean }) {
  const r = small ? 2 : 4;
  const common = { style: { stroke: color, fill: hollow ? "var(--bg-solid)" : color }, strokeWidth: 1.6 };
  return diamond ? <rect x={x - r} y={y - r} width={2 * r} height={2 * r} transform={`rotate(45 ${x} ${y})`} {...common} /> : <circle cx={x} cy={y} r={r} {...common} />;
}

function Frame({ xs, ys, xTicks, yTicks, yFmt, xTitle, yTitle, children }: {
  xs: { frac(v: number): number };
  ys: { frac(v: number): number };
  xTicks: { v: number; label: string }[];
  yTicks: number[];
  yFmt: (v: number) => string;
  xTitle: string;
  yTitle: string;
  children: ReactNode;
}) {
  const px = (v: number) => M.l + xs.frac(v) * (W - M.l - M.r);
  const py = (v: number) => H - M.b - ys.frac(v) * (H - M.t - M.b);
  return (
    <svg viewBox={`0 0 ${W} ${H}`} role="img" aria-label={`${yTitle} against ${xTitle}`}>
      {yTicks.map((v) => (
        <g key={`y${v}`}>
          <line className="cmp-grid" x1={M.l} x2={W - M.r} y1={py(v)} y2={py(v)} />
          <text className="cmp-tick" x={M.l - 5} y={py(v) + 3} textAnchor="end">
            {yFmt(v)}
          </text>
        </g>
      ))}
      {xTicks.map((t) => (
        <g key={`x${t.v}`}>
          <line className="cmp-grid" x1={px(t.v)} x2={px(t.v)} y1={M.t} y2={H - M.b} />
          <text className="cmp-tick" x={px(t.v)} y={H - M.b + 13} textAnchor="middle">
            {t.label}
          </text>
        </g>
      ))}
      <path className="cmp-axis" d={`M${M.l},${M.t} V${H - M.b} H${W - M.r}`} />
      <text className="cmp-title" x={(M.l + W - M.r) / 2} y={H - 4} textAnchor="middle">
        {xTitle}
      </text>
      <text className="cmp-title" transform={`translate(12 ${(M.t + H - M.b) / 2}) rotate(-90)`} textAnchor="middle">
        {yTitle}
      </text>
      {children}
    </svg>
  );
}

function TailChart({ series, outlierIds }: { series: TailSeries[]; outlierIds: Set<string> }) {
  const g = useMemo(() => {
    const us = series.flatMap((s) => s.points.map((p) => p.us));
    const sh = series.flatMap((s) => s.points.map((p) => p.share));
    if (!us.length) return null;
    const xr = autoRange(us, true);
    const yr = autoRange(sh, true);
    const xs = makeScale(xr.min, xr.max, true);
    const ys = makeScale(yr.min, yr.max, true);
    return { xs, ys, xt: ticks(xs).map((v) => ({ v, label: fmtUsAxis(v) })), yt: ticks(ys) };
  }, [series]);
  if (!g) return <div className="dim">No row here has a latency histogram or percentile points.</div>;
  const px = (v: number) => M.l + g.xs.frac(v) * (W - M.l - M.r);
  const py = (v: number) => H - M.b - g.ys.frac(v) * (H - M.t - M.b);
  return (
    <div className="cmp-chart">
      <Frame xs={g.xs} ys={g.ys} xTicks={g.xt} yTicks={g.yt} yFmt={(v) => `${formatNumber(v * 100)}%`} xTitle="Latency (log)" yTitle="Share of I/Os slower (log)">
        {series.map((s) => {
          const color = toolColor(s.tool);
          const pts = s.points.filter((p) => Number.isFinite(g.xs.frac(p.us)) && Number.isFinite(g.ys.frac(p.share)));
          const d = pts.map((p, i) => `${i ? "L" : "M"}${px(p.us).toFixed(1)},${py(p.share).toFixed(1)}`).join(" ");
          const marks = s.fromPercentiles ? pts : pts.slice(-1);
          return (
            <g key={s.rowId} opacity={s.void ? 0.65 : 1}>
              <path d={d} fill="none" strokeWidth={1.6} strokeDasharray={lineDash(s)} strokeLinecap={s.fromPercentiles ? "round" : undefined} strokeLinejoin={s.fromBuckets ? "miter" : undefined} style={{ stroke: color }} />
              {marks.map((p, i) => (
                <Marker key={i} x={px(p.us)} y={py(p.share)} color={color} hollow={s.void} diamond={outlierIds.has(s.rowId) && i === marks.length - 1} small={s.fromPercentiles} />
              ))}
              {pts.length > 0 && (
                <title>{`${s.label}${s.void ? " (void)" : ""}${s.fromPercentiles ? " (from percentiles)" : ""}${s.fromBuckets ? " (from buckets)" : ""}: ${n0(s.ios)} I/Os`}</title>
              )}
            </g>
          );
        })}
      </Frame>
    </div>
  );
}

/** Tail legend: one colour chip per tool, then one line per series with its dash and its flags. */
function TailLegend({ series, outlierIds }: { series: TailSeries[]; outlierIds: Set<string> }) {
  if (!series.length) return null;
  const toolNames = [...new Set(series.map((s) => s.tool))];
  return (
    <div className="cmp-legend">
      <div className="cmp-tool-key">
        {toolNames.map((t) => (
          <span key={t} className="cmp-tool-chip">
            <i style={{ background: toolColor(t) }} />
            {t}
          </span>
        ))}
      </div>
      {series.map((s) => (
        <div key={s.rowId} className="cmp-legend-item">
          <svg viewBox="0 0 34 12" aria-hidden="true">
            <line x1="1" x2="33" y1="6" y2="6" strokeWidth="1.6" strokeLinecap={s.fromPercentiles ? "round" : undefined} strokeDasharray={lineDash(s)} style={{ stroke: toolColor(s.tool) }} />
          </svg>
          <span>
            {s.label} · {n0(s.ios)} I/Os
            {s.void && <span className="cmp-badge void">void</span>}
            {s.fromPercentiles && <span className="cmp-badge pct">from percentiles</span>}
            {s.fromBuckets && <span className="cmp-badge pct">from buckets</span>}
            {outlierIds.has(s.rowId) && <span className="cmp-badge out">outlier</span>}
          </span>
        </div>
      ))}
    </div>
  );
}

function LadderChart({ series, outlierIds }: { series: LadderSeries[]; outlierIds: Set<string> }) {
  const g = useMemo(() => {
    const vals = series.flatMap((s) => s.rungs.map((r) => r.us).filter((v): v is number => v != null));
    if (!vals.length || !series.length) return null;
    const n = series[0].rungs.length;
    const yr = autoRange(vals, true);
    const xs = makeScale(-0.5, n - 0.5, false);
    const ys = makeScale(yr.min, yr.max, true);
    return { xs, ys, xt: series[0].rungs.map((r, i) => ({ v: i, label: r.label })), yt: ticks(ys) };
  }, [series]);
  if (!g) return <div className="dim">No row here has percentile figures.</div>;
  const px = (v: number) => M.l + g.xs.frac(v) * (W - M.l - M.r);
  const py = (v: number) => H - M.b - g.ys.frac(v) * (H - M.t - M.b);
  return (
    <div className="cmp-chart">
      <Frame xs={g.xs} ys={g.ys} xTicks={g.xt} yTicks={g.yt} yFmt={fmtUsAxis} xTitle="Percentile" yTitle="Latency (log)">
        {series.map((s) => {
          const color = toolColor(s.tool);
          const pts = s.rungs.map((r, i) => ({ r, i })).filter((p) => p.r.us != null);
          const d = pts.map((p, k) => `${k ? "L" : "M"}${px(p.i).toFixed(1)},${py(p.r.us!).toFixed(1)}`).join(" ");
          return (
            <g key={s.rowId} opacity={s.void ? 0.65 : 1}>
              <path d={d} fill="none" strokeWidth={1.6} strokeDasharray={lineDash({ void: s.void })} style={{ stroke: color }} />
              {pts.map((p) => (
                <Marker key={p.i} x={px(p.i)} y={py(p.r.us!)} color={color} hollow={s.void || !p.r.trusted} diamond={outlierIds.has(s.rowId)} small={!p.r.trusted} />
              ))}
              <title>{`${s.label}${s.void ? " (void)" : ""}: ${n0(s.ios)} I/Os; ${pts.map((p) => `${p.r.label} ${fmtUs(p.r.us)}${p.r.trusted ? "" : " (too few I/Os)"}`).join(", ")}`}</title>
            </g>
          );
        })}
      </Frame>
    </div>
  );
}

function Legend({ rows, ranks, outlierIds }: { rows: CompareRow[]; ranks: Map<string, number | null>; outlierIds: Set<string> }) {
  return (
    <div className="cmp-legend">
      {rows.map((r) => (
        <div key={r.id} className="cmp-legend-item">
          <svg viewBox="0 0 34 12" aria-hidden="true">
            <line x1="1" x2="33" y1="6" y2="6" strokeWidth="1.6" strokeDasharray={lineDash({ void: r.void })} style={{ stroke: toolColor(r.tool) }} />
            <Marker x={17} y={6} color={toolColor(r.tool)} hollow={r.void} diamond={outlierIds.has(r.id)} />
          </svg>
          <span>
            {rowLabel(r)} · {r.name} · {n0(r.ios)} I/Os
            {r.void && <span className="cmp-badge void" title={r.voidReasons.join("\n")}>void</span>}
            {outlierIds.has(r.id) && <span className="cmp-badge out">outlier</span>}
            {ranks.get(r.id) != null && <span className="cmp-badge">#{ranks.get(r.id)}</span>}
          </span>
        </div>
      ))}
    </div>
  );
}

// ---- Landscape (3D) --------------------------------------------------------------------------------------------

function Landscape({ ridges }: { ridges: ReturnType<typeof landscape> }) {
  const { marks, axes } = useMemo(() => {
    const marks: Plot3DMark[] = [];
    ridges.forEach((r, i) => {
      const pts = r.points.map((p) => ({ x: p.us, y: i, z: p.share }));
      const legend = `${r.label}${r.void ? " (void)" : ""}: ${n0(r.ios)} I/Os`;
      const color = toolColor(r.tool);
      if (r.void) marks.push({ kind: "line", name: `${r.label} (void)`, points: pts, color, dashed: true, legend });
      else marks.push({ kind: "ridge", name: r.label, points: pts, color, legend });
      if (r.p99Us != null) {
        marks.push({ kind: "points", name: `${r.tool} ${r.version} p99 (${n0(r.ios)} I/Os)`, points: [{ x: r.p99Us, y: i, z: r.p99Share, label: `p99 ${fmtUsAxis(r.p99Us)}` }], color });
      }
    });
    const axes = {
      x: { title: "Latency (log)", log: true, fmt: fmtUsAxis } as Plot3DAxis,
      y: { title: "Session (oldest first)", categories: ridges.map((r, i) => `${i + 1}. ${fmtDate(r.when).slice(0, 16)}${r.void ? " void" : ""}`) } as Plot3DAxis,
      z: { title: "Share of the row's I/Os per 1/8-octave bucket", min: 0, fmt: (v: number) => `${formatNumber(v * 100)}%` } as Plot3DAxis,
    };
    return { marks, axes };
  }, [ridges]);
  if (!ridges.length) return <div className="dim">No row of this test and tool has a latency histogram.</div>;
  return (
    <>
      <Suspense fallback={<div className="dim">Loading the 3D plot...</div>}>
        <Plot3D x={axes.x} y={axes.y} z={axes.z} marks={marks} ariaLabel="Latency landscape across sessions" />
      </Suspense>
      <div className="cmp-note">
        One ridge per session of this test, oldest first, each as a share of its own I/Os (so ridges are comparable whatever their I/O count). Each tool has its own colour; dashed grey lines are void runs; the marker is the row&apos;s p99. Drag to rotate, wheel to zoom.
      </div>
    </>
  );
}

// ---- Zone line and table ---------------------------------------------------------------------------------------

const metricText = (metric: ZoneMetric, v: number, row: CompareRow) => (metric === "p99_us" ? fmtUsAxis(v) : metric === "iops" ? n0(v) : `${throughputMBps({ ...row, mbps: v }).toFixed(1)} MB/s`);

function ZoneLines({ rows, zones, metric }: { rows: CompareRow[]; zones: ReturnType<typeof zonesByRow>; metric: ZoneMetric }) {
  const seen = new Set<string>();
  const lines: ReactNode[] = [];
  for (const r of rows) {
    const z = zones.get(r.id);
    if (!z || seen.has(z.group)) continue;
    seen.add(z.group);
    const label = METRICS.find((m) => m.id === metric)!.label;
    lines.push(
      <div key={z.group} className="cmp-zone-line">
        <b>{r.tool}</b>:{" "}
        {z.zone
          ? `normal ${label} ${metricText(metric, Math.max(0, z.zone.lo), r)} to ${metricText(metric, z.zone.hi, r)} (median ${metricText(metric, z.zone.median, r)} ± 3 × MAD ${metricText(metric, z.zone.mad, r)}, ${z.zone.n} non-void rows)`
          : `no normal zone: fewer than 3 non-void rows`}
      </div>,
    );
  }
  return <>{lines}</>;
}

function RowTable({ rows, ranks, zones, metric, metricEligibility }: { rows: CompareRow[]; ranks: Map<string, number | null>; zones: ReturnType<typeof zonesByRow>; metric: ZoneMetric; metricEligibility: Map<string, string> }) {
  return (
    <table className="cmp-table mono">
      <thead>
        <tr>
          <th className="num">Rank</th>
          <th>Tool and version</th>
          <th>Run</th>
          <th>Test</th>
          <th>Application metric</th>
          <th className="num">IOPS</th>
          <th className="num">MB/s</th>
          <th className="num">p50</th>
          <th className="num">p99</th>
          <th className="num">p99.9</th>
          <th className="num">I/Os</th>
          <th>Publication reference</th>
          <th>Flags</th>
        </tr>
      </thead>
      <tbody>
        {rows.map((r) => {
          const z = zones.get(r.id);
          const val = metricOf(r, metric);
          const publicationPoints = r.publication?.points ?? [];
          return (
            <tr key={r.id} className={r.void ? "cmp-void" : undefined}>
              <td className="num">{ranks.get(r.id) ?? "–"}</td>
              <td>
                {r.tool} {r.version}
                {r.imported && <span className="cmp-badge">imported</span>}
              </td>
              <td>
                {r.runLabel}
                <br />
                {fmtDate(r.when)}
                {r.drive ? ` · ${r.drive}` : ""}
              </td>
              <td>{r.name}</td>
              <td>{r.metric ? <>{r.metric.key}: {r.metric.value == null ? "n/a" : r.metric.value.toLocaleString()} {r.metric.unit}<br /><span className="cmp-badge">{r.metric.status}</span></> : "–"}</td>
              <td className="num">{r.metric ? "–" : n0(r.iops)}</td>
              <td className="num">{r.metric ? "–" : throughputMBps(r).toFixed(1)}</td>
              <td className="num">{fmtUs(r.p50_us)}</td>
              <td className="num">{fmtUs(r.p99_us)}</td>
              <td className="num">{fmtUs(r.p999_us)}</td>
              <td className="num">{n0(r.ios)}</td>
              <td>
                {r.publication && <details className="cmp-publication">
                  <summary>{publicationPoints.length ? `${publicationPoints.length} point(s)` : "Source"}</summary>
                  {isSafePublicationUrl(r.publication.url)
                    ? <a href={r.publication.url} target="_blank" rel="noreferrer">{r.publication.publication ?? "Open publication"}</a>
                    : <span>Unsafe or unavailable publication URL</span>}
                  {r.publication.locator && <div>{r.publication.locator}</div>}
                  {publicationPoints.map((point, index) => {
                    const mismatches = comparisonContextMismatches(r.comparison, point.comparison);
                    return <div className="cmp-publication-point" key={`${point.key}-${index}`}>
                      <b>{point.name}</b><br />{point.value.toLocaleString()} {point.unit}{point.locator && <><br />{point.locator}</>}
                      <div className="cmp-note">Reference only; no delta or rank. {mismatches.length ? `Mismatch or missing evidence: ${mismatches.join("; ")}.` : "Conditions match; this publication point remains a reference until a matched comparison is explicitly selected."}</div>
                    </div>;
                  })}
                </details>}
              </td>
              <td>
                {r.void && (
                  <span className="cmp-badge void" title={r.voidReasons.join("\n")}>
                    void
                  </span>
                )}
                {z?.outlier && val != null && (
                  <span className="cmp-badge out" title={z.zone ? `outside ${metricText(metric, Math.max(0, z.zone.lo), r)} to ${metricText(metric, z.zone.hi, r)}` : ""}>
                    outlier
                  </span>
                )}
                {metricEligibility.has(r.id) && <span className={`cmp-badge ${ranks.get(r.id) == null ? "void" : ""}`} title={metricEligibility.get(r.id)}>{ranks.get(r.id) == null ? "not rankable" : "metric eligible"}</span>}
                {metricEligibility.has(r.id) && <span className="cmp-eligibility" title={metricEligibility.get(r.id)}>{metricEligibility.get(r.id)}</span>}
                {r.unverified.length > 0 && (
                  <span className="cmp-badge" title={r.unverified.join("\n")}>
                    unproven build
                  </span>
                )}
                {r.void && <div className="cmp-note">{r.voidReasons.join(" ")}</div>}
              </td>
            </tr>
          );
        })}
      </tbody>
    </table>
  );
}
