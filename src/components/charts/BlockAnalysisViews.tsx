// Block size, queue depth and latency analysis of one saved result: 3D latency scatter (p50 / p99 / p99.9, one column
// per test), 3D per-bucket latency cloud, MB/s and IOPS against block size with the knee, and heat maps (block size x QD
// -> MB/s and p99, test x latency bucket -> share). Data from ../../charts/blockAnalysis.ts; drawn with Plot3D,
// CellHeatmap and a small SVG curve chart. Cells and points never run stay empty and are listed as "not run", never 0.
import { lazy, Suspense, useMemo, useState } from "react";
import type { BenchResult } from "../../types";
import { CellHeatmap, cssVar } from "../AxisChart";
import type { Plot3DMark } from "../Plot3D";
import { bsAxis, bsLabel, buildBlockSpeed, buildBsQdGrids, buildHistHeat, buildLatencyCloud, buildLatencyScatter, KNEE_GAIN, shareFromLog, type BlockCurve, type ScatterPoint } from "../../charts/blockAnalysis";
import "./blockAnalysis.css";
import { ChartExport } from "../ChartExport";
import { benchResultsSummaryRows } from "../../export/chartRows";

const Plot3D = lazy(() => import("../Plot3D"));

type Kind = "scatter" | "cloud" | "speed" | "heat";
const VIEWS: { kind: Kind; label: string }[] = [
  { kind: "scatter", label: "3D latency scatter" },
  { kind: "cloud", label: "3D latency cloud" },
  { kind: "speed", label: "Block-size speed" },
  { kind: "heat", label: "Heat maps" },
];

const n0 = (v: number) => Math.round(v).toLocaleString("en-US");
const fmtUs = (v: number) => (v >= 1e6 ? `${+(v / 1e6).toPrecision(3)} s` : v >= 1e3 ? `${+(v / 1e3).toPrecision(3)} ms` : `${+v.toPrecision(3)} µs`);
const fmtMB = (v: number) => (v >= 100 ? n0(v) : `${+v.toPrecision(3)}`);
const fmtShare = (v: number) => `${+(v * 100).toPrecision(2)}%`;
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
const grey = () => cssVar("--muted", "#94a3b8");

export default function BlockAnalysisViews({ results, runLabel }: { results: BenchResult[]; runLabel: string }) {
  const [kind, setKind] = useState<Kind>("scatter");
  return (
    <div className="bav">
      <div className="cb-head"><div className="dk-sub">Block size, QD and latency analysis · {runLabel}</div><ChartExport
        title={`Block analysis · ${runLabel} (${kind})`}
        rows={() => benchResultsSummaryRows(results, { runLabel, view: kind })}
      /></div>
      <div className="bav-tabs">
        {VIEWS.map((v) => (
          <button key={v.kind} className={`btn ${kind === v.kind ? "primary" : ""}`} onClick={() => setKind(v.kind)}>
            {v.label}
          </button>
        ))}
      </div>
      {kind === "scatter" && <ScatterView results={results} runLabel={runLabel} />}
      {kind === "cloud" && <CloudView results={results} runLabel={runLabel} />}
      {kind === "speed" && <SpeedView results={results} runLabel={runLabel} />}
      {kind === "heat" && <HeatView results={results} runLabel={runLabel} />}
    </div>
  );
}

function Skipped({ items }: { items: { name: string; reason: string }[] }) {
  if (!items.length) return null;
  return <div className="small dim">Not drawn: {items.map((s) => `${s.name} (${s.reason})`).join("; ")}.</div>;
}
const loading3d = <div className="dim small">Loading 3D view…</div>;

function ScatterView({ results, runLabel }: { results: BenchResult[]; runLabel: string }) {
  const v = useMemo(() => buildLatencyScatter(results), [results]);
  const pts = v.series.flatMap((s) => s.points);
  if (!pts.length) return <div className="dim">No test in this result has saved latency percentiles.<Skipped items={v.skipped} /></div>;
  const ax = bsAxis(pts.map((p) => p.bs))!;
  const depths = [...new Set(pts.map((p) => p.depth))].sort((a, b) => a - b);
  // One labelled dot per test and percentile (the hover names the test and its I/O count; legend once per percentile).
  const dots: Plot3DMark[] = v.series.flatMap((s, k) =>
    s.points.map((p, j) => ({
      kind: "points" as const,
      name: `${s.label} · ${p.name} · ${n0(p.ios)} I/Os${p.tooFew ? ` (few: needs ${n0(p.needed)})` : ""}`,
      color: p.tooFew ? grey() : colorOf(k),
      legend: j === 0 ? s.label : undefined,
      points: [{ x: p.bs, y: p.depth, z: p.us, label: p.short }],
    })),
  );
  // One column per test: its p50, p99 and p99.9 joined by a thin line.
  const byRow = new Map<number, ScatterPoint[]>();
  v.series.forEach((s) => s.points.forEach((p) => byRow.set(p.row, [...(byRow.get(p.row) ?? []), p])));
  const columns: Plot3DMark[] = [...byRow.values()]
    .filter((ps) => ps.length >= 2)
    .map((ps) => ({ kind: "line" as const, name: ps[0].name, color: grey(), points: ps.map((p) => ({ x: p.bs, y: p.depth, z: p.us })) }));
  // Columns first, dots after: on a hover tie (nearestIndex keeps the later point) the dot, with its percentile, wins.
  const marks = [...columns, ...dots];
  const few = pts.filter((p) => p.tooFew);
  const rowIds = [...byRow.keys()];
  return (
    <>
      <Suspense fallback={loading3d}>
        <Plot3D
          x={{ title: "Block size (log)", log: true, min: ax.min, max: ax.max, ticks: ax.ticks, fmt: bsLabel }}
          y={{ title: "QD × threads (log)", log: true, ticks: depths, fmt: (n) => `${+n.toPrecision(3)}` }}
          z={{ title: "Latency (log)", log: true, fmt: fmtUs }}
          marks={marks}
          height={480}
          fit
          ariaLabel={`3D latency scatter, ${runLabel}`}
        />
      </Suspense>
      <table className="bav-table mono small">
        <thead>
          <tr>
            <th>Test</th>
            <th>Block</th>
            <th>QD × threads</th>
            <th>I/Os</th>
            {v.series.map((s) => (
              <th key={s.label}>{s.label}</th>
            ))}
          </tr>
        </thead>
        <tbody>
          {rowIds.map((id) => {
            const p0 = byRow.get(id)![0];
            return (
              <tr key={id}>
                <td>{p0.name}</td>
                <td>{bsLabel(p0.bs)}</td>
                <td>{p0.depth}</td>
                <td>{n0(p0.ios)}</td>
                {v.series.map((s) => {
                  const p = s.points.find((q) => q.row === id);
                  return (
                    <td key={s.label} className={p?.tooFew ? "bav-few" : undefined}>
                      {p ? fmtUs(p.us) : "n/a"}
                      {p?.tooFew ? ` · needs ${n0(p.needed)} I/Os` : ""}
                    </td>
                  );
                })}
              </tr>
            );
          })}
        </tbody>
      </table>
      <div className="small dim">
        One column per test: its p50, p99 and p99.9 dots are joined by a thin line. Across is block size, depth is QD × threads, up is latency (all log). Each dot is labelled with its test; drag to turn, wheel to zoom, hover for the full test name and I/O count.
        {few.length > 0 && ` Grey dots have fewer I/Os than that percentile needs (10 past the rung): ${few.map((p) => `${p.name} (needs ${n0(p.needed)})`).join("; ")}.`}
      </div>
      <Skipped items={v.skipped} />
    </>
  );
}

function CloudView({ results, runLabel }: { results: BenchResult[]; runLabel: string }) {
  const v = useMemo(() => buildLatencyCloud(results), [results]);
  if (!v.tests.length) return <div className="dim">No test in this result has a latency histogram.<Skipped items={v.skipped} /></div>;
  // One mark per test and count class, so the hover names the test and its total I/Os; legend once per class.
  const marks: Plot3DMark[] = [];
  v.classes.forEach((c, k) => {
    let first = true;
    v.tests.forEach((t, row) => {
      const ps = c.points.filter((p) => p.row === row);
      if (!ps.length) return;
      marks.push({ kind: "points", name: `${t.name} · ${n0(t.ios)} I/Os · bucket holds ${c.label.replace(" in bucket", "")}`, color: k === 3 ? grey() : colorOf(k), legend: first ? c.label : undefined, points: ps.map((p) => ({ x: p.us, y: p.row, z: p.share })) });
      first = false;
    });
  });
  return (
    <>
      <Suspense fallback={loading3d}>
        <Plot3D
          x={{ title: "Latency bucket (log)", log: true, fmt: fmtUs }}
          y={{ title: "Test", categories: v.tests.map((t) => t.short) }}
          z={{ title: "Share of the test's I/Os (log)", log: true, fmt: fmtShare }}
          marks={marks}
          ariaLabel={`3D latency cloud, ${runLabel}`}
        />
      </Suspense>
      <div className="small dim">
        Every latency bucket that caught at least one I/O is a dot: across is the bucket's middle (8 buckets per octave), depth is the test, up is the share of that test's I/Os in it. Colour gives the bucket's I/O count; grey dots hold fewer than 10 I/Os, so their height is noise.
        Tests: {v.tests.map((t) => `${t.short} = ${t.name} (${n0(t.ios)} I/Os)`).join("; ")}.
      </div>
      <Skipped items={v.skipped} />
    </>
  );
}

/** Block-size curves drawn as SVG (log block size across, log MB/s or IOPS up): one dot per point labelled with its depth. */
function BsCurveChart({ curves, field, title, unit, fmt, kindColor }: { curves: BlockCurve[]; field: "mbps" | "iops"; title: string; unit: string; fmt: (v: number) => string; kindColor: (kind: string) => string }) {
  const pts = curves.flatMap((c) => c.points.filter((p) => p[field] > 0));
  const ax = bsAxis(pts.map((p) => p.bs));
  if (!ax) return null;
  const vals = pts.map((p) => p[field]);
  const e0 = Math.floor(Math.log10(Math.min(...vals)));
  let e1 = Math.ceil(Math.log10(Math.max(...vals)));
  if (e1 === e0) e1 = e0 + 1;
  const W = 720;
  const H = 260;
  const L = 70;
  const R = 16;
  const T = 16;
  const B = 42;
  const X = (bs: number) => L + ((Math.log2(bs) - Math.log2(ax.min)) / (Math.log2(ax.max) - Math.log2(ax.min))) * (W - L - R);
  const Y = (v: number) => T + (1 - (Math.log10(v) - e0) / (e1 - e0)) * (H - T - B);
  const yTicks: number[] = [];
  for (let e = e0; e <= e1; e++)
    for (const m of [1, 2, 5]) {
      const t = m * 10 ** e;
      if (t >= 10 ** e0 && t <= 10 ** e1) yTicks.push(t);
    }
  const knees = curves.filter((c) => c.kneeBs != null);
  return (
    <>
      <div className="bav-h">{title}</div>
      <svg className="bav-svg" viewBox={`0 0 ${W} ${H}`} role="img" aria-label={`${title}, ${curves.length} curves`}>
        {ax.ticks.map((b) => (
          <g key={`x${b}`}>
            <line x1={X(b)} x2={X(b)} y1={T} y2={H - B} className="bav-grid" />
            <text x={X(b)} y={H - B + 14} textAnchor="middle" className="bav-tx">
              {bsLabel(b)}
            </text>
          </g>
        ))}
        {yTicks.map((t) => (
          <g key={`y${t}`}>
            <line x1={L} x2={W - R} y1={Y(t)} y2={Y(t)} className="bav-grid" />
            <text x={L - 6} y={Y(t) + 4} textAnchor="end" className="bav-tx">
              {fmt(t)}
            </text>
          </g>
        ))}
        <line x1={L} x2={L} y1={T} y2={H - B} className="bav-axis" />
        <line x1={L} x2={W - R} y1={H - B} y2={H - B} className="bav-axis" />
        <text x={L} y={T - 4} className="bav-tx">
          {unit} (log)
        </text>
        <text x={W - R} y={H - 6} textAnchor="end" className="bav-tx">
          Block size (log)
        </text>
        {knees.map((c, i) => (
          <g key={`k${c.key}`}>
            <line x1={X(c.kneeBs!)} x2={X(c.kneeBs!)} y1={T} y2={H - B} stroke={kindColor(c.kind)} className="bav-knee" />
            <text x={X(c.kneeBs!) + 4} y={T + 10 + 12 * i} className="bav-tx" style={{ fill: kindColor(c.kind) }}>
              knee {bsLabel(c.kneeBs!)}
            </text>
          </g>
        ))}
        {curves.map((c) => {
          const col = kindColor(c.kind);
          const ps = c.points.filter((p) => p[field] > 0);
          return (
            <g key={c.key}>
              {ps.length > 1 && <polyline points={ps.map((p) => `${X(p.bs)},${Y(p[field])}`).join(" ")} fill="none" stroke={col} strokeWidth={1.5} />}
              {ps.map((p) => {
                // Labels left of a dot near the right edge, so they stay inside the viewBox.
                const left = X(p.bs) > W - 60;
                return (
                  <g key={p.bs}>
                    <circle cx={X(p.bs)} cy={Y(p[field])} r={4.5} fill={col}>
                      <title>{`${c.key} · ${bsLabel(p.bs)} · ${fmt(p[field])} ${unit}${p.runs > 1 ? ` (median of ${p.runs})` : ""}`}</title>
                    </circle>
                    <text x={X(p.bs) + (left ? -7 : 7)} y={Y(p[field]) - 7} textAnchor={left ? "end" : "start"} className="bav-tx" style={{ fill: col }}>
                      {c.depth}
                    </text>
                  </g>
                );
              })}
            </g>
          );
        })}
      </svg>
    </>
  );
}

function SpeedView({ results, runLabel }: { results: BenchResult[]; runLabel: string }) {
  const v = useMemo(() => buildBlockSpeed(results), [results]);
  if (!v.rows.length) return <div className="dim">No test in this result has a block size and speed.<Skipped items={v.skipped} /></div>;
  const multi = v.curves.filter((c) => c.points.length >= 2);
  const kinds = [...new Set(v.curves.map((c) => c.kind))];
  const kindColor = (k: string) => colorOf(kinds.indexOf(k));
  return (
    <>
      <div className="bav-legend small">
        {kinds.map((k) => (
          <span key={k} className="bav-key mono">
            <i style={{ background: kindColor(k) }} />
            {k}
          </span>
        ))}
        <span className="dim">Dot label = QD × threads. Dashed line = knee.</span>
      </div>
      <BsCurveChart curves={v.curves} field="mbps" title={`MB/s by block size · ${runLabel}`} unit="MB/s" fmt={fmtMB} kindColor={kindColor} />
      <BsCurveChart curves={v.curves} field="iops" title={`IOPS by block size · ${runLabel}`} unit="IOPS" fmt={(n) => n0(n)} kindColor={kindColor} />
      <div className="small dim">
        One line per kind (seq / rand × read / write) at one QD × threads, so only block size changes along it. The knee is the size after which MB/s gains less than {KNEE_GAIN * 100}% per doubling.
        {multi.length === 0
          ? " No kind in this result ran at two or more block sizes at the same depth, so there is no curve and no knee."
          : ` ${multi.map((c) => `${c.key}: ${c.kneeBs != null ? `knee at ${bsLabel(c.kneeBs)}` : "still gaining ≥10% per doubling at the largest size"}`).join("; ")}.`}
      </div>
      <div className="bav-wide">
        <table className="bav-table mono small">
          <thead>
            <tr>
              <th>Test</th>
              <th>Kind</th>
              <th>Block</th>
              <th>Depth</th>
              <th>MB/s</th>
              <th>IOPS</th>
              <th>p99</th>
              <th>I/Os</th>
              <th>CPU %</th>
              <th>MB/s per CPU %</th>
            </tr>
          </thead>
          <tbody>
            {v.rows.map((r, i) => (
              <tr key={`${r.name}-${i}`}>
                <td>{r.name}</td>
                <td>{r.kind}</td>
                <td>{bsLabel(r.bs)}</td>
                <td>{r.depth}</td>
                <td>{fmtMB(r.mbps)}</td>
                <td>{n0(r.iops)}</td>
                <td>{r.p99 != null ? fmtUs(r.p99) : "n/a"}</td>
                <td>{n0(r.ios)}</td>
                <td>{r.cpuPct != null ? `${+r.cpuPct.toPrecision(3)}` : "not saved"}</td>
                <td>{r.mbpsPerCpu != null ? `${+r.mbpsPerCpu.toPrecision(3)}` : "n/a"}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      <div className="small dim">CPU % is the workers' CPU summed (100 = one full core). MB/s is 10⁶ bytes per second.</div>
      <Skipped items={v.skipped} />
    </>
  );
}

function HeatView({ results, runLabel }: { results: BenchResult[]; runLabel: string }) {
  const mb = useMemo(() => buildBsQdGrids(results, "mbps"), [results]);
  const p99 = useMemo(() => buildBsQdGrids(results, "p99"), [results]);
  const hh = useMemo(() => buildHistHeat(results, fmtUs), [results]);
  const tipOf = (g: (typeof mb)[number]) => (r: number, c: number) => (g.values[r][c] == null ? "not run" : `${n0(g.ios[r][c] ?? 0)} I/Os`);
  return (
    <>
      <div className="bav-h">Block size × QD → MB/s · {runLabel}</div>
      {mb.map((g) => (
        <div key={`mb-${g.kind}`}>
          <div className="small">{g.kind}</div>
          <CellHeatmap rowLabels={g.rowLabels} colLabels={g.colLabels} values={g.values} fmt={fmtMB} tip={tipOf(g)} xTitle="QD × threads" />
          {g.notRun.length > 0 && <div className="small dim">Not run (empty cells): {g.notRun.join(", ")}.</div>}
        </div>
      ))}
      <div className="bav-h">Block size × QD → p99 latency · {runLabel}</div>
      {p99.map((g) => (
        <div key={`p99-${g.kind}`}>
          <div className="small">{g.kind}</div>
          <CellHeatmap rowLabels={g.rowLabels} colLabels={g.colLabels} values={g.values} fmt={fmtUs} tip={tipOf(g)} xTitle="QD × threads" color="251, 113, 133" />
          {g.notRun.length > 0 && <div className="small dim">Not run (empty cells): {g.notRun.join(", ")}.</div>}
        </div>
      ))}
      <div className="bav-h">Test × latency bucket → share of I/Os (log colour) · {runLabel}</div>
      {hh.rowLabels.length ? (
        <>
          <CellHeatmap
            rowLabels={hh.rowLabels}
            colLabels={hh.colLabels}
            values={hh.logValues}
            max={1}
            fmt={(v) => fmtShare(shareFromLog(v, hh.minShare))}
            tip={(r, c) => (hh.shares[r][c] == null ? `no I/O in this bucket · ${n0(hh.ios[r])} I/Os in test` : `${n0((hh.shares[r][c] ?? 0) * hh.ios[r])} of ${n0(hh.ios[r])} I/Os`)}
            xTitle="Latency bucket middle (8 per octave)"
            color="34, 211, 238"
          />
          <div className="small dim">
            Colour is log10 of the share, from {fmtShare(hh.minShare)} (faint) to 100% (full). An empty cell caught no I/O in that test; it is not a zero reading of a bucket that was measured differently.
          </div>
        </>
      ) : (
        <div className="dim">No test in this result has a latency histogram.</div>
      )}
      <Skipped items={hh.skipped} />
      <div className="small dim">Each grid holds one kind (seq / rand × read / write), so a cell compares only like with like; a cell run more than once shows its median.</div>
    </>
  );
}
