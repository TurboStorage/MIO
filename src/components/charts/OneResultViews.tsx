// The five charts on one saved result (PLAN-result-charts.md, "Charts on one result"): tail exceedance, percentile
// ladder, worker CPU heatmap, pass-to-pass gap, queue check. Data from ../../charts/oneResult.ts; drawn with
// MarkChart / CellHeatmap from ../AxisChart. Every chart carries the I/O count (or the source run) of its numbers.
import { useMemo, useState } from "react";
import type { BenchResult } from "../../types";
import { CellHeatmap, cssVar, MarkChart, type MarkBand, type MarkLine, type MarkSeries } from "../AxisChart";
import { ChartExport } from "../ChartExport";
import { benchResultsSummaryRows } from "../../export/chartRows";
import {
  buildCpuHeat,
  buildLadder,
  buildPassGap,
  buildQueue,
  buildTail,
  cpuCellFill,
  cpuCellInk,
  cpuLegendStops,
  HOST_LIMITED_BELOW,
  isNotRunCell,
  ladderAxisTicks,
  ladderFewGroups,
  ladderLabelAt,
  LADDER_HEIGHT,
  nines,
} from "../../charts/oneResult";
import "./oneResult.css";

type Kind = "tail" | "ladder" | "cpu" | "gap" | "queue";
const VIEWS: { kind: Kind; label: string }[] = [
  { kind: "tail", label: "Tail exceedance" },
  { kind: "ladder", label: "Percentile ladder" },
  { kind: "cpu", label: "Worker CPU heatmap" },
  { kind: "gap", label: "Pass-to-pass gap" },
  { kind: "queue", label: "Queue check" },
];

const n0 = (v: number) => Math.round(v).toLocaleString("en-US");
const fmtUs = (v: number) => (v >= 1e6 ? `${+(v / 1e6).toPrecision(3)} s` : v >= 1e3 ? `${+(v / 1e3).toPrecision(3)} ms` : `${+v.toPrecision(3)} µs`);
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

export default function OneResultViews({ results, runLabel }: { results: BenchResult[]; runLabel: string }) {
  const [kind, setKind] = useState<Kind>("tail");
  return (
    <div className="orv">
      <div className="cb-head"><div className="dk-sub">Charts on one result · {runLabel}</div><ChartExport
        scope=".orv"
        title={`Charts on one result · ${runLabel} (${kind})`}
        rows={() => benchResultsSummaryRows(results, { runLabel, view: kind })}
      /></div>
      <div className="orv-tabs" role="group" aria-label="Chart on this result">
        {VIEWS.map((v) => (
          <button key={v.kind} type="button" className="orv-tab" aria-pressed={kind === v.kind} onClick={() => setKind(v.kind)}>
            {v.label}
          </button>
        ))}
      </div>
      {kind === "tail" && <TailView results={results} runLabel={runLabel} />}
      {kind === "ladder" && <LadderView results={results} runLabel={runLabel} />}
      {kind === "cpu" && <CpuHeatView results={results} runLabel={runLabel} />}
      {kind === "gap" && <GapView results={results} runLabel={runLabel} />}
      {kind === "queue" && <QueueView results={results} runLabel={runLabel} />}
    </div>
  );
}

function Warnings({ items }: { items: string[] }) {
  if (!items.length) return null;
  return (
    <ul className="orv-warn small">
      {items.map((w, i) => (
        <li key={i}>{w}</li>
      ))}
    </ul>
  );
}
function Skipped({ items }: { items: { name: string; reason: string }[] }) {
  if (!items.length) return null;
  return <div className="small dim">Not drawn: {items.map((s) => `${s.name} (${s.reason})`).join("; ")}.</div>;
}

function TailView({ results, runLabel }: { results: BenchResult[]; runLabel: string }) {
  const v = useMemo(() => buildTail(results), [results]);
  if (!v.rows.length) return <div className="dim">No test in this result has a latency histogram.<Skipped items={v.skipped} /></div>;
  const series: MarkSeries[] = v.rows.map((r, i) => ({
    name: `${r.name} · ${n0(r.ios)} I/Os`,
    color: colorOf(i),
    points: r.points.filter((p) => p.share > 0).map((p) => ({ x: p.us, y: p.share })),
  }));
  const multi = v.rows.length > 1;
  const lines: MarkLine[] = v.rows.flatMap((r, i) =>
    r.markers.map((m) => ({ axis: "x" as const, at: m.us, color: colorOf(i), label: `${multi ? `${i + 1} ` : ""}${m.label}${m.tooFew ? " (few I/Os)" : ""}`, lane: i })),
  );
  const bands: MarkBand[] = v.zoneFromUs != null ? [{ axis: "x", from: v.zoneFromUs, color: cssVar("--danger", "#e11d48"), label: "tail zone: slower than p99" }] : [];
  return (
    <>
      <MarkChart series={series} lines={lines} bands={bands} xlog ylog ticks125 labelStagger maxLabelLanes={4} xfmt={fmtUs} yfmt={fmtShare} xTitle="Latency (log)" yTitle="Share of I/Os slower (log)" title="Tail exceedance" sub={runLabel} height={320} />
      <table className="orv-table mono small">
        <thead>
          <tr>
            <th>Test</th>
            <th>I/Os</th>
            <th>p99</th>
            <th>p99.9</th>
            <th>p99.999</th>
          </tr>
        </thead>
        <tbody>
          {v.rows.map((r, i) => (
            <tr key={`${r.name}-${i}`}>
              <td style={{ color: colorOf(i) }}>{multi ? `${i + 1} · ` : ""}{r.name}</td>
              <td>{n0(r.ios)}</td>
              {r.markers.length ? (
                ["p99", "p99.9", "p99.999"].map((l) => {
                  const m = r.markers.find((q) => q.label === l);
                  return (
                    <td key={l} className={m?.tooFew ? "orv-few" : undefined}>
                      {m ? fmtUs(m.us) : "n/a"}
                      {m?.tooFew ? ` · needs ${n0(m.needed)} I/Os` : ""}
                    </td>
                  );
                })
              ) : (
                <td colSpan={3}>n/a</td>
              )}
            </tr>
          ))}
        </tbody>
      </table>
      <div className="small dim">
        Each curve is the share of that test's I/Os slower than the latency on the bottom axis, from its latency histogram (8 buckets per octave, so a marker is the bucket's upper edge). Dashed lines are the p99, p99.9 and p99.999 saved with the result; the shaded zone starts at the lowest p99. Marker labels stack in up to four lines; where more would overprint, the line stays and its value is in the table above.
      </div>
      <Warnings items={v.warnings} />
      <Skipped items={v.skipped} />
    </>
  );
}

const ladderTicks = ladderAxisTicks();

function LadderView({ results, runLabel }: { results: BenchResult[]; runLabel: string }) {
  const v = useMemo(() => buildLadder(results), [results]);
  if (!v.rows.length) return <div className="dim">No results.</div>;
  const series: MarkSeries[] = [];
  v.rows.forEach((r, i) => {
    series.push({ name: `${r.name} · ${n0(r.ios)} I/Os`, color: colorOf(i), dots: true, points: r.rungs.filter((g) => g.us != null && !g.tooFew).map((g) => ({ x: nines(g.p), y: g.us as number })) });
  });
  // rungs with too few I/Os: a hollow ring in the test's own colour, not joined to the line
  for (const g of ladderFewGroups(v.rows)) series.push({ name: `${g.name} · too few I/Os (hollow ring)`, color: colorOf(g.row), rings: true, noLine: true, points: g.points });
  const rungs = v.rows[0].rungs;
  return (
    <>
      <MarkChart series={series} ylog ticks125 xMin={0} xMax={7} xTicks={ladderTicks.map((t) => t.x)} xTickRows={2} xfmt={ladderLabelAt} yfmt={fmtUs} xTitle="Percentile (one step per nine; p90 has no saved value)" yTitle="Latency (log)" title="Percentile ladder" sub={runLabel} height={LADDER_HEIGHT} />
      <table className="orv-table mono small">
        <thead>
          <tr>
            <th>Test</th>
            <th>I/Os</th>
            {rungs.map((g) => (
              <th key={g.label}>{g.label}</th>
            ))}
          </tr>
        </thead>
        <tbody>
          {v.rows.map((r, i) => (
            <tr key={`${r.name}-${i}`}>
              <td style={{ color: colorOf(i) }}>{r.name}</td>
              <td>{n0(r.ios)}</td>
              {r.rungs.map((g) => (
                <td key={g.label} className={g.tooFew ? "orv-few" : undefined} title={g.tooFew ? `needs ${n0(g.needed)} I/Os, has ${n0(g.ios)}` : undefined}>
                  {g.us == null ? "n/a" : fmtUs(g.us)}
                  {g.tooFew && g.us != null ? " ⚠ too few I/Os" : ""}
                </td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
      <div className="small dim">A percentile needs at least 10 I/Os beyond it; where the test ran fewer I/Os than that, the rung is marked "too few I/Os" in the table and drawn as a hollow ring in that test's colour, not joined to the line.</div>
      <Warnings items={v.warnings} />
    </>
  );
}

function CpuHeatView({ results, runLabel }: { results: BenchResult[]; runLabel: string }) {
  const [perPass, setPerPass] = useState(false);
  const v = useMemo(() => buildCpuHeat(results, { perPass }), [results, perPass]);
  if (!v.rows.length) return <div className="dim">No test in this result saved worker CPU.<Skipped items={v.skipped} /></div>;
  const manyCols = v.cols > 16;
  return (
    <>
      <label className="small orv-check">
        <input type="checkbox" checked={perPass} onChange={(e) => setPerPass(e.target.checked)} /> One row per pass as well
      </label>
      <div className="dk-sub">Worker CPU · {runLabel}</div>
      <div className="orv-scale small mono" aria-label={`Colour scale: 0% to ${Math.max(100, v.max).toFixed(0)}%`}>
        <span>0%</span>
        <span className="orv-ramp" style={{ background: `linear-gradient(to right, ${cpuLegendStops().join(", ")})` }} />
        <span>{Math.max(100, v.max).toFixed(0)}%</span>
        <span className="dim">– = not run (this row had no such worker)</span>
      </div>
      <CellHeatmap
        rowLabels={v.rows.map((r) => r.label)}
        colLabels={Array.from({ length: v.cols }, (_, i) => `w${i + 1}`)}
        values={v.rows.map((r) => Array.from({ length: v.cols }, (_, c) => r.values[c] ?? null))}
        max={Math.max(100, v.max)}
        fmt={(x) => `${x.toFixed(manyCols ? 0 : 1)}%`}
        tip={(r) => `${n0(v.rows[r].ios)} I/Os`}
        xTitle="Worker (100% = one core)"
        fill={cpuCellFill}
        ink={cpuCellInk}
        fitText
        nullCell={(r, c) =>
          isNotRunCell(v.rows[r].values.length, c) ? { mark: "–", label: "not run (this row had " + v.rows[r].values.length + " workers)" } : { mark: "", label: "no reading" }
        }
      />
      <table className="orv-table mono small">
        <thead>
          <tr>
            <th>Row</th>
            <th>Workers</th>
            <th>Mean CPU %</th>
            <th>Busiest</th>
            <th>I/Os</th>
          </tr>
        </thead>
        <tbody>
          {v.rows.map((r, i) => {
            const vals = r.values.filter((x): x is number => x != null);
            return (
              <tr key={`${r.label}-${i}`}>
                <td>{r.label}</td>
                <td>{vals.length}</td>
                <td>{(vals.reduce((s, x) => s + x, 0) / Math.max(1, vals.length)).toFixed(1)}</td>
                <td>{Math.max(...vals).toFixed(1)}</td>
                <td>{n0(r.ios)}</td>
              </tr>
            );
          })}
        </tbody>
      </table>
      <div className="small dim">Each cell is one worker's own CPU time as a share of one core. A worker near 100% means the host side, not the drive, is what that row measured.</div>
      <Warnings items={v.warnings} />
      <Skipped items={v.skipped} />
    </>
  );
}

function GapView({ results, runLabel }: { results: BenchResult[]; runLabel: string }) {
  const v = useMemo(() => buildPassGap(results, 5), [results]);
  if (!v.rows.length) return <div className="dim">{v.warnings[0] ?? "No results."}</div>;
  const series: MarkSeries[] = v.rows.map((r, i) => ({
    name: `${r.name} · ${r.metric === "mbps" ? "MB/s" : "IOPS"} · ${n0(r.ios)} I/Os`,
    color: colorOf(i),
    dots: true,
    dashed: r.metric === "iops",
    points: r.points.map((p) => ({ x: p.pass, y: p.deltaPct })),
  }));
  const maxPass = Math.max(...v.rows.map((r) => r.points.length));
  const lines: MarkLine[] = [{ axis: "y", at: 0, color: cssVar("--muted", "#94a3b8"), label: "median", dashed: false }];
  const bands: MarkBand[] = [{ axis: "y", from: -v.bandPct, to: v.bandPct, color: cssVar("--ok", "#34d399"), label: `±${v.bandPct}% band` }];
  return (
    <>
      <MarkChart series={series} lines={lines} bands={bands} xMin={1} xMax={Math.max(2, maxPass)} yMin={-Math.max(10, v.bandPct * 2)} yMax={Math.max(10, v.bandPct * 2)} xfmt={(x) => (Number.isInteger(x) ? `pass ${x}` : "")} yfmt={(y) => `${y > 0 ? "+" : ""}${+y.toFixed(1)}%`} xTitle="Measured pass" yTitle="Off the row median" title="Pass-to-pass gap" sub={runLabel} height={230} />
      <table className="orv-table mono small">
        <thead>
          <tr>
            <th>Test</th>
            <th>Metric</th>
            <th>Median</th>
            <th>Passes</th>
            <th>Outside ±{v.bandPct}%</th>
            <th>Row I/Os</th>
          </tr>
        </thead>
        <tbody>
          {v.rows.map((r, i) => (
            <tr key={`${r.name}-${r.metric}-${i}`} className={r.flagged ? "orv-few" : undefined}>
              <td style={{ color: colorOf(i) }}>{r.name}</td>
              <td>{r.metric === "mbps" ? "MB/s" : "IOPS"}</td>
              <td>{r.metric === "mbps" ? (r.median / 1e6).toFixed(1) : n0(r.median)}</td>
              <td>{r.points.map((p) => `${p.deltaPct > 0 ? "+" : ""}${p.deltaPct.toFixed(1)}%${p.outside ? " ⚠" : ""}`).join(", ")}</td>
              <td>{r.flagged}</td>
              <td>{n0(r.ios)}</td>
            </tr>
          ))}
        </tbody>
      </table>
      <div className="small dim">Each measured pass against the median of that row's passes. Warm-up passes are left out. A pass outside the band means the row's headline number moves from run to run by more than the band.</div>
      <Warnings items={v.warnings} />
    </>
  );
}

function QueueView({ results, runLabel }: { results: BenchResult[]; runLabel: string }) {
  const v = useMemo(() => buildQueue(results), [results]);
  if (!v.rows.length) return <div className="dim">No test has the IOPS, latency and queue depth for this check.<Skipped items={v.skipped} /></div>;
  return (
    <>
      <table className="orv-table mono small">
        <thead>
          <tr>
            <th>Test</th>
            <th>Requested (QD × threads)</th>
            <th>IOPS</th>
            <th>Avg latency</th>
            <th>In flight (IOPS × latency)</th>
            <th>Of requested</th>
            <th>Seconds host-limited</th>
            <th>I/Os</th>
          </tr>
        </thead>
        <tbody>
          {v.rows.map((r, i) => (
            <tr key={`${r.name}-${i}`} className={r.hostLimited ? "orv-few" : undefined}>
              <td style={{ color: colorOf(i) }}>{r.name}</td>
              <td>{r.requested}</td>
              <td>{n0(r.iops)}</td>
              <td>{fmtUs(r.latAvgUs)}</td>
              <td>{r.little.toFixed(1)}</td>
              <td>{(r.ratio * 100).toFixed(0)}%{r.hostLimited ? " ⚠ host-limited" : ""}</td>
              <td>{r.perSecond.length ? `${r.hostLimitedSeconds} of ${r.perSecond.length}` : "n/a"}</td>
              <td>{n0(r.ios)}</td>
            </tr>
          ))}
        </tbody>
      </table>
      {v.rows.map((r, i) =>
        r.perSecond.length >= 2 ? (
          <MarkChart
            key={`${r.name}-${i}`}
            series={[{ name: `${r.name} · in flight per second · ${n0(r.ios)} I/Os`, color: colorOf(i), dots: r.perSecond.length < 40, points: r.perSecond.map((p) => ({ x: p.s, y: p.inflight })) }]}
            lines={[{ axis: "y", at: r.requested, color: cssVar("--text", "#e8eef9"), label: `requested ${r.requested}` }]}
            bands={[{ axis: "y", from: 0, to: r.requested * HOST_LIMITED_BELOW, color: cssVar("--warn", "#fbb024"), label: "host-limited (under 90%)" }]}
            yMin={0}
            yMax={Math.max(r.requested * 1.1, ...r.perSecond.map((p) => p.inflight * 1.05))}
            xfmt={(x) => `${x}s`}
            yfmt={(y) => +y.toFixed(1) + ""}
            xTitle="Seconds into the measured part"
            yTitle="Requests in flight"
            title={`Queue check · ${r.name}`}
            sub={runLabel}
            height={150}
          />
        ) : null,
      )}
      {v.rows.some((r) => r.notes.length) && (
        <ul className="orv-warn small">
          {v.rows.flatMap((r) => r.notes.map((n, k) => <li key={`${r.name}-${k}`}>{r.name}: {n}.</li>))}
        </ul>
      )}
      <div className="small dim">Little's law: requests in flight = IOPS × average latency in seconds. Under 90% of what was asked for means the host did not keep the queue full (a second marked host-limited, or the whole row).</div>
      <Warnings items={v.warnings} />
      <Skipped items={v.skipped} />
    </>
  );
}
