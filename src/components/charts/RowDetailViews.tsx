// Row detail: every saved field of a result row that no other view draws (DATA-CAPTURE-AUDIT.md, "[N]" rows of
// TestResult, WorkerInfo, PassDetail, phases / thermal and the verify, sweep, trim, trim_mix, size_mix, replay,
// failed_requests and error_log records). Data from ../../charts/rowDetail.ts; drawn with MarkChart / CellHeatmap from
// ../AxisChart in the style of OneResultViews. A field the result does not carry reads "not recorded", never 0.
import { useMemo, useState } from "react";
import type { BenchResult, BenchRun } from "../../types";
import { flagLines } from "../../benchValidity";
import { CellHeatmap, cssVar, MarkChart, type MarkBand, type MarkLine, type MarkSeries } from "../AxisChart";
import { ChartExport } from "../ChartExport";
import { benchResultsSummaryRows } from "../../export/chartRows";
import { buildIntegrity, buildPasses, buildPhasesThermal, buildSeries, buildSpec, buildSplit, buildSubmit, buildTiming, buildWorkers, changepointText, fmtBytes, fmtUs, LADDER, PASS_COLUMNS, WORKER_COLUMNS, WORKER_GROUPS, type Field, type TailCurve, type WorkerTable } from "../../charts/rowDetail";
import { ProbeCompare } from "../ProbeView";
import { RowLatencySpectrogram, RowPassDrift, RowWorkerFairness } from "./viz/results/mounts";
import "./oneResult.css";
import "./rowDetail.css";

type Kind = "workers" | "passes" | "submit" | "split" | "series" | "spec" | "integrity" | "thermal" | "timing" | "probe";
const VIEWS: { kind: Kind; label: string }[] = [
  { kind: "workers", label: "Per worker" },
  { kind: "passes", label: "Per pass" },
  { kind: "submit", label: "Submit latency" },
  { kind: "split", label: "Read/write, slat/clat, TRIM" },
  { kind: "series", label: "Series & files" },
  { kind: "spec", label: "Load shaping & test spec" },
  { kind: "integrity", label: "Integrity" },
  { kind: "thermal", label: "Phases & thermal" },
  { kind: "timing", label: "Row timing" },
  { kind: "probe", label: "Probe" },
];
const PALETTE: [string, string][] = [
  ["--read", "#22d3ee"],
  ["--write", "#fbb024"],
  ["--ok", "#34d399"],
  ["--del", "#ff895b"],
  ["--mix", "#8cb2d2"],
  ["--accent", "#e3b45a"],
];
const colorOf = (i: number) => {
  const [v, f] = PALETTE[i % PALETTE.length];
  return cssVar(v, f);
};

type Props = { results: BenchResult[]; runLabel: string; run?: Pick<BenchRun, "error_log" | "preconditioned" | "format_version" | "series_files" | "probe_start" | "probe_end"> | null };

export default function RowDetailViews({ results, runLabel, run }: Props) {
  const [kind, setKind] = useState<Kind>("workers");
  const [row, setRow] = useState(0);
  const r = Math.min(row, Math.max(0, results.length - 1));
  if (!results.length) return <div className="dim">No results in this run.</div>;
  return (
    <div className="orv rdv">
      <div className="cb-head"><div className="dk-sub">Row detail · {runLabel}</div><ChartExport
        scope=".rdv"
        formats={["png"]}
        title={`Row detail · ${runLabel} (${results[r]?.name ?? kind})`}
        rows={() => benchResultsSummaryRows(results[r] ? [results[r]] : [], { runLabel, view: kind })}
      /></div>
      <div className="orv-tabs">
        {VIEWS.map((v) => (
          <button key={v.kind} className={`btn ${kind === v.kind ? "primary" : ""}`} onClick={() => setKind(v.kind)}>
            {v.label}
          </button>
        ))}
      </div>
      <label className="small orv-check">
        Row{" "}
        <select value={r} onChange={(e) => setRow(+e.target.value)}>
          {results.map((x, i) => (
            <option key={i} value={i}>
              {i + 1} · {x.name}
            </option>
          ))}
        </select>
      </label>
      {kind === "workers" && (
        <>
          <RowWorkerFairness row={results[r]} />
          <WorkersView results={results} row={r} runLabel={runLabel} />
        </>
      )}
      {kind === "passes" && (
        <>
          <RowPassDrift row={results[r]} />
          <PassesView results={results} row={r} runLabel={runLabel} />
        </>
      )}
      {kind === "submit" && <SubmitView results={results} row={r} runLabel={runLabel} />}
      {kind === "split" && <SplitView results={results} row={r} runLabel={runLabel} />}
      {kind === "series" && (
        <>
          <RowLatencySpectrogram row={results[r]} />
          <SeriesView results={results} row={r} runLabel={runLabel} run={run} />
        </>
      )}
      {kind === "spec" && <SpecView results={results} row={r} />}
      {kind === "integrity" && <IntegrityView results={results} row={r} run={run} />}
      {kind === "thermal" && <ThermalView results={results} row={r} runLabel={runLabel} />}
      {kind === "timing" && <TimingView results={results} row={r} runLabel={runLabel} />}
      {kind === "probe" && <ProbeCompare start={run?.probe_start} end={run?.probe_end} />}
    </div>
  );
}

function Fields({ items, title }: { items: Field[]; title?: string }) {
  return (
    <div className="rdv-card">
      {title && <div className="rdv-title">{title}</div>}
      <dl className="rdv-kv small">
        {items.map((f, i) => (
          <div key={`${f.label}-${i}`} className={f.missing ? "rdv-nr" : f.warn ? "rdv-warn" : undefined}>
            <dt>{f.label}</dt>
            <dd className="mono">{f.value}</dd>
          </div>
        ))}
      </dl>
    </div>
  );
}

type RowProps = { results: BenchResult[]; row: number; runLabel: string };

function WorkersView({ results, row, runLabel }: RowProps) {
  const t = useMemo(() => buildWorkers(results)[row], [results, row]);
  if (!t.workers.length)
    return (
      <>
        <div className="dim">This row saved no per-worker record (workers: not recorded).</div>
        {t.brief.length > 0 && <BriefTable brief={t.brief} />}
      </>
    );
  const many = t.workers.length > 24;
  const cpuSeries: MarkSeries[] = [
    { name: "user ms", color: colorOf(0), dots: true, noLine: many ? false : true, points: t.workers.filter((w) => w.userMs != null).map((w) => ({ x: w.index + 1, y: w.userMs as number })) },
    { name: "kernel ms", color: colorOf(1), dots: true, noLine: many ? false : true, points: t.workers.filter((w) => w.kernelMs != null).map((w) => ({ x: w.index + 1, y: w.kernelMs as number })) },
  ];
  const qdSeries: MarkSeries[] = [
    { name: "QD asked", color: cssVar("--muted", "#94a3b8"), dashed: true, points: t.workers.filter((w) => w.qd != null).map((w) => ({ x: w.index + 1, y: w.qd as number })) },
    { name: "in flight (MapIO view)", color: colorOf(2), dots: true, points: t.workers.filter((w) => w.qdDevice != null).map((w) => ({ x: w.index + 1, y: w.qdDevice as number })) },
    { name: "host-held", color: colorOf(3), dots: true, points: t.workers.filter((w) => w.qdHostHeld != null).map((w) => ({ x: w.index + 1, y: w.qdHostHeld as number })) },
  ];
  const xMax = Math.max(2, t.workers.length);
  const xf = (x: number) => (Number.isInteger(x) ? `w${x}` : "");
  const migr = t.workers.map((w) => w.migrations);
  return (
    <>
      <Plot series={cpuSeries.filter((s) => s.points.length)} xMin={1} xMax={xMax} yMin={0} xfmt={xf} yfmt={(y) => `${+y.toFixed(0)}`} xTitle="Worker" yTitle="CPU time, ms" title={`Worker CPU time · ${t.name}`} sub={runLabel} height={200} />
      <Plot series={qdSeries.filter((s) => s.points.length)} xMin={1} xMax={xMax} yMin={0} xfmt={xf} yfmt={(y) => `${+y.toFixed(1)}`} xTitle="Worker" yTitle="Requests" title={`Queue depth per worker · ${t.name}`} sub={runLabel} height={200} />
      {t.workers.some((w) => w.mbps != null) ? (
        <Plot series={[{ name: "MB/s", color: colorOf(0), dots: true, noLine: !many, points: t.workers.filter((w) => w.mbps != null).map((w) => ({ x: w.index + 1, y: w.mbps as number })) }]} xMin={1} xMax={xMax} yMin={0} xfmt={xf} yfmt={(y) => `${+y.toFixed(1)}`} xTitle="Worker" yTitle="MB/s" title={`Speed per worker · ${t.name}`} sub={`${runLabel} · bytes ${t.workers.map((w) => `${fmtBytes(w.bytesR ?? 0)} r / ${fmtBytes(w.bytesW ?? 0)} w`).slice(0, 4).join(", ")}${t.workers.length > 4 ? ", ..." : ""}`} height={190} />
      ) : (
        <div className="small rdv-nr">Per-worker MB/s, bytes and latency: not recorded (format 1 result).</div>
      )}
      {t.workers.some((w) => w.lastIoCompletionS != null) && (
        <Plot series={[{ name: "final I/O completion", color: colorOf(2), dots: true, noLine: !many, points: t.workers.filter((w) => w.lastIoCompletionS != null).map((w) => ({ x: w.index + 1, y: w.lastIoCompletionS as number })) }]} xMin={1} xMax={xMax} yMin={0} xfmt={xf} yfmt={(y) => `${y.toFixed(2)} s`} xTitle="Worker" yTitle="Seconds from measured start" title={`Final I/O completion per worker · ${t.name}`} sub={`${runLabel} · last measured completion for each worker; thread teardown time is excluded`} height={190} />
      )}
      {t.workers.some((w) => w.latP99 != null) && (
        <Plot
          series={[
            { name: "avg", color: colorOf(2), dots: true, noLine: !many, points: t.workers.filter((w) => w.latAvg != null).map((w) => ({ x: w.index + 1, y: w.latAvg as number })) },
            { name: "p99", color: colorOf(1), dots: true, noLine: !many, points: t.workers.filter((w) => w.latP99 != null).map((w) => ({ x: w.index + 1, y: w.latP99 as number })) },
            { name: "max", color: colorOf(3), dots: true, noLine: !many, points: t.workers.filter((w) => w.latMax != null).map((w) => ({ x: w.index + 1, y: w.latMax as number })) },
          ]}
          xMin={1}
          xMax={xMax}
          ylog
          xfmt={xf}
          yfmt={fmtUs}
          xTitle="Worker"
          yTitle="Latency (log)"
          title={`Latency per worker · ${t.name}`}
          sub={runLabel}
          height={200}
        />
      )}
      <TailChart curves={t.workers.slice(0, 16).flatMap((w) => (w.latTail ? [w.latTail] : []))} title={`Latency tail per worker${t.workers.length > 16 ? " (first 16)" : ""} · ${t.name}`} sub={runLabel} />
      {migr.some((m) => m != null) && (
        <CellHeatmap rowLabels={["migrations"]} colLabels={t.workers.map((w) => `w${w.index + 1}`)} values={[migr]} fmt={(x) => Math.round(x).toLocaleString("en-US")} tip={(_, c) => `${t.workers[c].ops ?? 0} I/Os`} xTitle="Worker (CPU changes between samples)" />
      )}
      <WorkerTables t={t} />
      {t.brief.length > 0 && <BriefTable brief={t.brief} />}
      <div className="small dim">One line per worker of the row's headline pass. "In flight" is MapIO's own view (Little's law over the measured window), not a reading of the device queue. Seeds above 2^53 are rounded when the file is read.</div>
    </>
  );
}
/** Under four workers: one column per worker, one row per field. Four or more: three narrower tables (placement, CPU and queue, I/O and latency), a row per worker. */
function WorkerTables({ t }: { t: WorkerTable }) {
  const cell = (f: Field) => (f.missing ? "rdv-nr" : undefined);
  if (t.workers.length < 4)
    return (
      <table className="orv-table mono small rdv-wtab">
        <thead>
          <tr>
            <th>Field</th>
            {t.workers.map((w) => (
              <th key={w.index}>w{w.index + 1}</th>
            ))}
          </tr>
        </thead>
        <tbody>
          {WORKER_COLUMNS.map((c, k) => (
            <tr key={c}>
              <td>{c}</td>
              {t.workers.map((w) => (
                <td key={w.index} className={cell(w.fields[k])}>
                  {w.fields[k].value}
                </td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
    );
  return (
    <>
      {WORKER_GROUPS.map((g) => (
        <div key={g.title} className="rdv-card">
          <div className="rdv-title">{g.title}</div>
          <table className="orv-table mono small rdv-wtab">
            <thead>
              <tr>
                <th>Worker</th>
                {g.labels.map((c) => (
                  <th key={c}>{c}</th>
                ))}
              </tr>
            </thead>
            <tbody>
              {t.workers.map((w) => (
                <tr key={w.index}>
                  <td>w{w.index + 1}</td>
                  {g.labels.map((c) => {
                    const f = w.fields[WORKER_COLUMNS.indexOf(c)];
                    return (
                      <td key={c} className={cell(f)}>
                        {f.value}
                      </td>
                    );
                  })}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      ))}
    </>
  );
}

/** The key under a chart: the inline chart has no legend of its own, so every line or bar set is named here. */
function ChartKey({ items }: { items: { label: string; color: string; dashed?: boolean }[] }) {
  if (!items.length) return null;
  return (
    <div className="rdv-key mono small">
      {items.map((it) => (
        <span key={it.label} style={{ color: it.color }}>
          <i style={{ borderTopStyle: it.dashed ? "dashed" : "solid", borderTopColor: it.color }} />
          {it.label}
        </span>
      ))}
    </div>
  );
}

type PlotProps = Parameters<typeof MarkChart>[0];
/** Up to this many x values (workers, passes) a chart draws grouped bars; more, a line or dot chart. */
const BAR_GROUPS_MAX = 4;
/** Grouped bars: one group per x value, one bar per series in its colour, each bar labelled with its value (so a near-zero bar still reads). Fixed-size bars, centred; the SVG scales down on a phone. */
function BarGroups({ series, xfmt, yfmt, height, title, sub }: { series: MarkSeries[]; xfmt: (v: number) => string; yfmt: (v: number) => string; height: number; title?: string; sub?: string }) {
  const xs = [...new Set(series.flatMap((s) => s.points.map((q) => q.x)))].filter(Number.isFinite).sort((a, b) => a - b);
  const top = Math.max(0, ...series.flatMap((s) => s.points.map((q) => q.y)).filter(Number.isFinite));
  const yMax = top > 0 ? top * 1.18 : 1;
  const BAR = 26, GAP = 4, SLOT = 84, L = 46, R = 12, T = 20, B = 30;
  const plotW = Math.max(xs.length * SLOT, 200);
  const W = L + plotW + R;
  const H = height;
  const ph = H - T - B;
  const y = (v: number) => T + ph - (Math.max(0, v) / yMax) * ph;
  const at = (x: number) => L + (plotW - xs.length * SLOT) / 2 + xs.indexOf(x) * SLOT + SLOT / 2;
  const groupW = series.length * BAR + (series.length - 1) * GAP;
  const ticks = [0, yMax / 2, yMax];
  return (
    <div className="rdv-bars">
      {title && <div className="rdv-title small">{title}{sub ? <span className="dim"> · {sub}</span> : null}</div>}
      <svg viewBox={`0 0 ${W} ${H}`} width="100%" style={{ maxWidth: W, display: "block", margin: "0 auto" }} role="img" aria-label={title || "Bar chart"}>
        {ticks.map((v) => (
          <g key={v}>
            <line x1={L} x2={W - R} y1={y(v)} y2={y(v)} stroke="var(--line, rgba(148,163,184,0.2))" />
            <text x={L - 5} y={y(v)} style={{ fontSize: "var(--fs-xs)" }} textAnchor="end" dominantBaseline="middle" fill="var(--muted, #94a3b8)">
              {yfmt(v)}
            </text>
          </g>
        ))}
        {xs.map((x) => (
          <g key={x}>
            {series.map((s, si) => {
              const q = s.points.find((p) => p.x === x);
              if (!q) return null;
              const bx = at(x) - groupW / 2 + si * (BAR + GAP);
              const h = T + ph - y(q.y);
              return (
                <g key={s.name}>
                  <rect x={bx} y={y(q.y)} width={BAR} height={Math.max(0, h)} fill={s.color} rx="2">
                    <title>{`${s.name} · ${yfmt(q.y)}`}</title>
                  </rect>
                  <text x={bx + BAR / 2} y={y(q.y) - 3} style={{ fontSize: "var(--fs-xs)" }} textAnchor="middle" fill={s.color}>
                    {yfmt(q.y)}
                  </text>
                </g>
              );
            })}
            <text x={at(x)} y={H - 10} style={{ fontSize: "var(--fs-xs)" }} textAnchor="middle" fill="var(--muted, #94a3b8)">
              {xfmt(x)}
            </text>
          </g>
        ))}
      </svg>
    </div>
  );
}

/** A line chart with its key. Up to BAR_GROUPS_MAX x values it draws grouped bars (one lone dot on an empty grid is unreadable). */
function Plot(props: PlotProps) {
  const key = props.series.map((s) => ({ label: s.name, color: s.color, dashed: s.dashed }));
  const xs = new Set(props.series.flatMap((s) => s.points.map((q) => q.x)));
  if (xs.size >= 1 && xs.size <= BAR_GROUPS_MAX && props.series.some((s) => s.points.length)) {
    return (
      <>
        <BarGroups series={props.series.filter((s) => s.points.length)} xfmt={props.xfmt} yfmt={props.yfmt} height={props.height ?? 180} title={props.title} sub={props.sub} />
        <ChartKey items={key} />
      </>
    );
  }
  return (
    <>
      <MarkChart {...props} />
      <ChartKey items={key} />
    </>
  );
}

function BriefTable({ brief }: { brief: Field[][] }) {
  return (
    <table className="orv-table mono small">
      <thead>
        <tr>
          <th>Worker (brief)</th>
          {brief[0].map((f) => (
            <th key={f.label}>{f.label}</th>
          ))}
        </tr>
      </thead>
      <tbody>
        {brief.map((b, i) => (
          <tr key={i}>
            <td>w{i + 1}</td>
            {b.map((f) => (
              <td key={f.label} className={f.missing ? "rdv-nr" : undefined}>
                {f.value}
              </td>
            ))}
          </tr>
        ))}
      </tbody>
    </table>
  );
}

function PassesView({ results, row, runLabel }: RowProps) {
  const t = useMemo(() => buildPasses(results)[row], [results, row]);
  if (!t.passes.length)
    return (
      <div className="dim">
        Per-pass detail: not recorded for this row.{t.passMbpsOnly.length ? ` Pass speeds saved on the row: ${t.passMbpsOnly.map((v) => v.toFixed(1)).join(", ")} MB/s.` : ""}
      </div>
    );
  const xs = t.passes.map((_, i) => i + 1);
  const xf = (x: number) => (Number.isInteger(x) && x >= 1 && x <= t.passes.length ? t.passes[x - 1].label : "");
  const mb: MarkSeries = { name: "MB/s", color: colorOf(0), dots: true, points: t.passes.flatMap((p, i) => (p.mbps != null ? [{ x: xs[i], y: p.mbps }] : [])) };
  const p99: MarkSeries = { name: "p99", color: colorOf(1), dots: true, points: t.passes.flatMap((p, i) => (p.p99 != null ? [{ x: xs[i], y: p.p99 }] : [])) };
  const warm: MarkBand[] = t.passes.some((p) => p.warmup) ? [{ axis: "x", from: 0.5, to: t.passes.filter((p) => p.warmup).length + 0.5, color: cssVar("--muted", "#94a3b8"), label: "warm-up (not measured)" }] : [];
  const xMax = Math.max(2, t.passes.length) + 0.5;
  return (
    <>
      <Plot series={[mb]} bands={warm} xMin={0.5} xMax={xMax} yMin={0} xfmt={xf} yfmt={(y) => `${+y.toFixed(1)}`} xTitle="Pass" yTitle="MB/s" title={`Speed per pass · ${t.name}`} sub={runLabel} height={190} />
      {p99.points.length > 0 && <Plot series={[p99]} bands={warm} xMin={0.5} xMax={xMax} ylog xfmt={xf} yfmt={fmtUs} xTitle="Pass" yTitle="p99 (log)" title={`p99 per pass · ${t.name}`} sub={runLabel} height={190} />}
      <TailChart curves={t.passes.flatMap((p) => (p.tail ? [p.tail] : []))} title={`Latency tail, every pass overlaid · ${t.name}`} sub={runLabel} />
      <table className="orv-table mono small">
        <thead>
          <tr>
            <th>Latency ladder</th>
            {t.passes.map((p) => (
              <th key={p.label}>{p.label}</th>
            ))}
          </tr>
        </thead>
        <tbody>
          {LADDER.map((rung, k) => (
            <tr key={rung}>
              <td>{rung}</td>
              {t.passes.map((p) => (
                <td key={p.label} className={p.ladder[k].missing ? "rdv-nr" : undefined}>
                  {p.ladder[k].value}
                </td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
      <table className="orv-table mono small">
        <thead>
          <tr>
            <th>Pass</th>
            {PASS_COLUMNS.map((c) => (
              <th key={c}>{c}</th>
            ))}
          </tr>
        </thead>
        <tbody>
          {t.passes.map((p) => (
            <tr key={p.label} className={p.warmup ? "rdv-nr" : undefined}>
              <td>{p.label}</td>
              {p.fields.map((f) => (
                <td key={f.label} className={f.missing ? "rdv-nr" : undefined}>
                  {f.value}
                </td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
      {t.passes.map((p) => (
        <div key={p.label} className="rdv-card small">
          <div className="rdv-title">{p.label}</div>
          <div>
            Flags: {p.flags.length ? "" : "none"}
            {p.flags.length > 0 && (
              <ul className="orv-warn">
                {p.flags.map((f) => (
                  <li key={f} title={f}>
                    {f}: {flagLines([f])[0]}
                  </li>
                ))}
              </ul>
            )}
          </div>
          <div>Cache drop: {p.cacheDrop ? changepointText(p.cacheDrop) : "none found"}</div>
          <div>Level changes: {p.changepoints.length ? p.changepoints.map(changepointText).join("; ") : "none found"}</div>
          <div>
            {p.submit.label}: <span className={p.submit.missing ? "rdv-nr" : undefined}>{p.submit.value}</span> · {p.seriesFile.label}: <span className={p.seriesFile.missing ? "rdv-nr" : undefined}>{p.seriesFile.value}</span>
          </div>
          <div className="rdv-grid">
            <Fields items={p.read} title="Reads" />
            <Fields items={p.write} title="Writes" />
            <Fields items={p.slat} title="slat" />
            <Fields items={p.clat} title="clat" />
          </div>
          <TailChart curves={p.curves} title={`${p.label}: read / write / slat / clat / submit tails`} sub={t.name} height={200} />
          {p.iops.length > 0 && <Plot series={[{ name: "IOPS (series_ops)", color: colorOf(4), points: p.iops }]} yMin={0} xfmt={(x) => `${+x.toFixed(1)}s`} yfmt={(y) => Math.round(y).toLocaleString("en-US")} xTitle="Seconds into the pass" yTitle="IOPS" title={`${p.label}: IOPS per point`} sub={t.name} height={160} />}
          <div>Workers in this pass: {p.workers.length || "not recorded"}{p.workers.length ? ` · CPU % ${p.workers.map((w) => (w.cpuPct == null ? "n/r" : w.cpuPct.toFixed(1))).join(", ")}` : ""}</div>
        </div>
      ))}
      <div className="small dim">Every pass of the row as saved in pass_detail, the warm-up first. Measured bytes are completions inside the timed window; traffic counts every successful request, ramp-up and drain included.</div>
    </>
  );
}

function SubmitView({ results, row, runLabel }: RowProps) {
  const t = useMemo(() => buildSubmit(results)[row], [results, row]);
  const series: MarkSeries[] = t.curves.map((c, i) => ({ name: `${c.label} · ${c.total.toLocaleString("en-US")} I/Os`, color: colorOf(i), dashed: i === 1, points: c.points }));
  return (
    <>
      {!t.recorded && <div className="dim small">Submit-time latency: not recorded (the row was not paced and had no think time).</div>}
      {series.length > 0 && <Plot series={series} xlog ylog xfmt={fmtUs} yfmt={(y) => `${+(y * 100).toPrecision(2)}%`} xTitle="Latency (log, bucket upper edge)" yTitle="Share of I/Os in the bucket (log)" title={`Latency histograms · ${t.name}`} sub={runLabel} height={240} />}
      <Fields items={t.fields} title="Submit vs completion" />
      <div className="small dim">Completion latency is measured from the intended time (it includes queueing behind a pacing schedule); submit latency is from the actual submit. The 64-per-octave histogram is the exact one the percentiles recompute from.</div>
    </>
  );
}

/** Tail curves (share of I/Os slower than x), log-log; nothing drawn when no curve was recorded. */
function TailChart({ curves, title, sub, height = 230 }: { curves: TailCurve[]; title: string; sub: string; height?: number }) {
  if (!curves.length) return <div className="small rdv-nr">{title}: not recorded.</div>;
  const series: MarkSeries[] = curves.map((c, i) => ({ name: `${c.label} · ${c.total.toLocaleString("en-US")} I/Os`, color: colorOf(i), points: c.points }));
  return <Plot series={series} xlog ylog xfmt={fmtUs} yfmt={(y) => `${+(y * 100).toPrecision(2)}%`} xTitle="Latency (log)" yTitle="Share slower (log)" title={title} sub={sub} height={height} />;
}

function SplitView({ results, row, runLabel }: RowProps) {
  const t = useMemo(() => buildSplit(results)[row], [results, row]);
  return (
    <>
      {!t.format2 && <div className="dim small">This row carries no format 2 latency detail: the ladders below use its flat percentiles where it has them, and "not recorded" where it does not.</div>}
      {t.pure && <div className="dim small">{t.pure === "write" ? "Pure write row: every I/O is a write, so the Writes column is the row's combined latency and Reads has no I/Os." : "Pure read row: every I/O is a read, so the Reads column is the row's combined latency and Writes has no I/Os."}</div>}
      <TailChart curves={t.rwCurves} title={`Read vs write latency tail · ${t.name}`} sub={runLabel} />
      <table className="orv-table mono small">
        <thead>
          <tr>
            <th>Ladder</th>
            <th>Reads (lat_r)</th>
            <th>Writes (lat_w)</th>
            <th>slat</th>
            <th>clat</th>
          </tr>
        </thead>
        <tbody>
          {LADDER.map((rung, k) => (
            <tr key={rung}>
              <td>{rung}</td>
              {[t.read, t.write, t.slat, t.clat].map((col, c) => (
                <td key={c} className={col[k].missing ? "rdv-nr" : undefined}>
                  {col[k].value}
                </td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
      <TailChart curves={t.scCurves} title={`slat vs clat distribution · ${t.name}`} sub={runLabel} />
      <Fields items={t.trim} title="TRIM in the mix" />
      <TailChart curves={t.trimCurve ? [t.trimCurve] : []} title={`TRIM latency tail · ${t.name}`} sub={runLabel} height={190} />
      <div className="small dim">Tails show the share of I/Os slower than each latency: the right end is the worst requests. slat is start to kernel accept, clat accept to completion.</div>
    </>
  );
}

function SeriesView({ results, row, runLabel, run }: RowProps & { run?: Props["run"] }) {
  const v = useMemo(() => buildSeries(results, run), [results, run]);
  const t = v.rows[row];
  return (
    <>
      <div className="rdv-grid">
        <Fields items={v.run} title="Run record" />
        <Fields items={t.fields} title={`Series · ${t.name}`} />
      </div>
      {t.iops.length > 0 ? (
        <Plot series={t.iops.map((s, i) => ({ name: s.label, color: colorOf(i), dashed: i > 0, points: s.points }))} yMin={0} xfmt={(x) => `${+x.toFixed(1)}s`} yfmt={(y) => Math.round(y).toLocaleString("en-US")} xTitle="Seconds into the measured part" yTitle="IOPS" title={`IOPS per point (series_ops) · ${t.name}`} sub={runLabel} height={210} />
      ) : (
        <div className="small rdv-nr">IOPS per point: not recorded (format 1 result).</div>
      )}
      <div className="rdv-card">
        <div className="rdv-title">Series files of the run ({v.files.length})</div>
        {v.files.length ? (
          <ul className="mono small">
            {v.files.map((f) => (
              <li key={f} style={{ overflowWrap: "anywhere" }}>{f}</li>
            ))}
          </ul>
        ) : (
          <div className="small rdv-nr">{v.run[1]?.value ?? "not recorded"}</div>
        )}
      </div>
    </>
  );
}

function SpecView({ results, row }: { results: BenchResult[]; row: number }) {
  const t = useMemo(() => buildSpec(results)[row], [results, row]);
  return (
    <>
      <div className="rdv-grid">
        <Fields items={t.shaping} title="Load shaping" />
        <Fields items={t.trimMix} title="TRIM in the mix" />
        <Fields items={t.sweep} title="Sweep" />
        <Fields items={t.replay} title="Replay" />
        <Fields items={t.affinity} title="Pinning and placement" />
      </div>
      <div className="rdv-card">
        <div className="rdv-title">Block-size mix</div>
        {t.sizeMix.length ? (
          <table className="orv-table mono small">
            <thead>
              <tr>
                <th>Size</th>
                <th>Asked</th>
                <th>Requests done</th>
                <th>Share done</th>
              </tr>
            </thead>
            <tbody>
              {t.sizeMix.map((s, i) => (
                <tr key={i}>
                  <td>{s.bs}</td>
                  <td>{s.pct}</td>
                  <td>{s.ops}</td>
                  <td>
                    <span className="rdv-bar" style={{ width: `${Math.round((s.share ?? 0) * 100)}%` }} /> {s.share == null ? "not recorded" : `${(s.share * 100).toFixed(1)}%`}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        ) : (
          <div className="small">single block size</div>
        )}
      </div>
      {t.spec ? <Fields items={t.spec} title="Test spec as saved (every knob)" /> : <div className="small rdv-nr">Test spec: not recorded (result saved before test_spec existed).</div>}
    </>
  );
}

function IntegrityView({ results, row, run }: { results: BenchResult[]; row: number; run?: Props["run"] }) {
  const v = useMemo(() => buildIntegrity(results, run), [results, run]);
  const t = v.rows[row];
  return (
    <>
      <div className="rdv-grid">
        <Fields items={t.verify} title="Data verification" />
        <Fields items={t.trim} title="TRIM before the pass" />
        <Fields items={t.errors} title="Errors" />
        <Fields items={v.run} title="Run" />
      </div>
      <div className="rdv-card">
        <div className="rdv-title">Failed requests (newest, oldest first)</div>
        {t.failed.length ? (
          <table className="orv-table mono small">
            <thead>
              <tr>
                <th>Op</th>
                <th>Offset</th>
                <th>OS error</th>
              </tr>
            </thead>
            <tbody>
              {t.failed.map((f, i) => (
                <tr key={i} className="orv-few">
                  <td>{f.op}</td>
                  <td>{f.offset}</td>
                  <td>{f.os_error}</td>
                </tr>
              ))}
            </tbody>
          </table>
        ) : (
          <div className="small rdv-nr">not recorded (no request of this row failed)</div>
        )}
      </div>
    </>
  );
}

function ThermalView({ results, row, runLabel }: RowProps) {
  const t = useMemo(() => buildPhasesThermal(results)[row], [results, row]);
  const kindColor: Record<string, [string, string]> = { fast: ["--ok", "#34d399"], reduced: ["--warn", "#fbb024"], stalled: ["--danger", "#e11d48"], erratic: ["--del", "#ff895b"] };
  const bands: MarkBand[] = t.bands.map((b) => {
    const [v, f] = kindColor[b.kind] ?? ["--muted", "#94a3b8"];
    return { axis: "x", from: b.from, to: b.to, color: cssVar(v, f), label: b.kind };
  });
  const lines: MarkLine[] = t.bands.map((b, i) => ({ axis: "y", at: b.mbps, color: colorOf(i), label: `${b.kind} ${b.mbps.toFixed(1)} MB/s`, lane: i, dashed: true }));
  const yMax = Math.max(1, ...t.bands.map((b) => b.mbps * 1.15));
  return (
    <>
      {t.bands.length > 0 && (
        <Plot series={[{ name: "phase level", color: colorOf(0), points: t.bands.flatMap((b) => [{ x: b.from, y: b.mbps }, { x: b.to, y: b.mbps }]) }]} bands={bands} lines={lines} yMin={0} yMax={yMax} xfmt={(x) => `${+x.toFixed(1)}s`} yfmt={(y) => `${+y.toFixed(1)}`} xTitle="Seconds into the measured part" yTitle="MB/s" title={`Phases · ${t.name}`} sub={runLabel} height={180} />
      )}
      <Fields items={t.phases} title="Phases" />
      <div className="rdv-card">
        <div className="rdv-title">Thermal, before the first pass and after the last</div>
        <table className="orv-table mono small">
          <thead>
            <tr>
              <th>Reading</th>
              <th>Start</th>
              <th>End</th>
              <th>Change</th>
            </tr>
          </thead>
          <tbody>
            {t.thermal.map((l) => (
              <tr key={l.label} className={l.missing ? "rdv-nr" : l.warn ? "orv-few" : undefined}>
                <td>{l.label}</td>
                <td>{l.start}</td>
                <td>{l.end}</td>
                <td>{l.delta ?? "-"}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      <div className="small dim">NVMe log 02h as read at the two ends; a reading the drive or platform did not give is "not recorded". A non-zero critical-warning byte or a moved time-at-temperature counter is marked.</div>
    </>
  );
}

function TimingView({ results, row, runLabel }: RowProps) {
  const t = useMemo(() => buildTiming(results)[row], [results, row]);
  return (
    <>
      <Fields items={t.fields} title="Row timing" />
      {t.judged.length > 0 && (
        <Plot series={[{ name: `${t.judgedMetric ?? "judged"} per round`, color: colorOf(0), dots: true, points: t.judged.map((j) => ({ x: j.round, y: j.value })) }]} xMin={1} xMax={Math.max(2, t.judged.length)} xfmt={(x) => (Number.isInteger(x) ? `r${x}` : "")} yfmt={(y) => `${+y.toPrecision(4)}`} xTitle="Steady-state round" yTitle={t.judgedMetric ?? "value"} title={`Steady-state judged rounds · ${t.name}`} sub={runLabel} height={180} />
      )}
      <div className="small dim">Busy time is the union of in-flight intervals inside the measured window (PCMark's definition); busy-time bandwidth is measured bytes over it.</div>
    </>
  );
}
