// Percentile skyline: p50 .. p99.9999 as a stepped silhouette on a log latency axis. Up to two runs overlaid
// (run A = --read, run B = --write). A missing rung breaks the step line; it is never drawn as zero.
import { useMemo } from "react";
import { csvCell } from "../../../../export/chartRows";
import { SKYLINE_RUNG_LABELS, logUs, skylineSteps, skylineTakeaway, type SkylineRun } from "./skylineData";
import { VizFrame, cellStyle, headStyle, tableStyle } from "./vizCommon";
import { fmtUs, nLabel } from "./vizMath";

export interface PercentileSkylineProps {
  runs: SkylineRun[];
  title?: string;
}

const W = 640;
const H = 300;
const L = 58;
const R = 16;
const T = 14;
const B = 36;
const SERIES = ["var(--read)", "var(--write)"];

export function PercentileSkyline({ runs, title = "Percentile skyline" }: PercentileSkylineProps) {
  const shown = runs.slice(0, 2);
  const takeaway = skylineTakeaway(shown);
  const all = shown.flatMap((r) => r.points.map((p) => logUs(p.us)).filter((v): v is number => v != null));
  const lo = all.length ? Math.floor(Math.min(...all)) : 0;
  const hi = all.length ? Math.ceil(Math.max(...all)) : 1;
  const span = Math.max(1, hi - lo);
  const n = SKYLINE_RUNG_LABELS.length;
  const x = (i: number) => L + (i / (n - 1)) * (W - L - R);
  const y = (v: number) => T + (1 - (v - lo) / span) * (H - T - B);
  const paths = useMemo(
    () =>
      shown.map((r) =>
        skylineSteps(r.points).map((seg) => {
          // Stepped outline: each plateau, then a vertical step to the next plateau.
          const pts = seg.map((s) => {
            const yy = y(s.y);
            return { a: `${x(s.x0).toFixed(1)},${yy.toFixed(1)}`, b: `${x(s.x1).toFixed(1)},${yy.toFixed(1)}` };
          });
          const d = pts.map((p, k) => (k === 0 ? `M${p.a} L${p.b}` : `L${p.a} L${p.b}`)).join(" ");
          const base = `${x(seg[seg.length - 1].x1).toFixed(1)},${y(lo).toFixed(1)} ${x(seg[0].x0).toFixed(1)},${y(lo).toFixed(1)}`;
          return { d, fill: `${d} L${base} Z` };
        }),
      ),
    [shown, lo, span],
  );
  const ticks: number[] = [];
  for (let v = lo; v <= hi; v++) ticks.push(v);
  const summary = `${title}: ${shown.map((r) => r.name).join(" and ")}. ${takeaway}`;
  const table = (
    <table style={tableStyle}>
      <thead>
        <tr>
          <th style={headStyle}>rung</th>
          {shown.map((r) => (
            <th key={r.name} style={cellStyle}>{r.name}</th>
          ))}
        </tr>
      </thead>
      <tbody>
        {SKYLINE_RUNG_LABELS.map((lab, i) => (
          <tr key={lab}>
            <td style={headStyle}>{lab}</td>
            {shown.map((r) => (
              <td key={r.name} style={cellStyle}>{fmtUs(r.points[i]?.us)}</td>
            ))}
          </tr>
        ))}
      </tbody>
    </table>
  );
  const nRows = shown.length;
  return (
    <VizFrame
      title={title}
      takeaway={takeaway}
      n={nLabel(nRows, "run")}
      caveat="rungs are equally spaced, not to scale in percent; value axis is log10 of latency"
      summary={summary}
      table={table}
      rows={() => ({
        headers: ["Rung", ...shown.map((r) => `${r.name} (µs)`)],
        rows: SKYLINE_RUNG_LABELS.map((lab, i) => [lab, ...shown.map((r) => csvCell(r.points[i]?.us))]),
      })}
    >
      <svg viewBox={`0 0 ${W} ${H}`} width="100%" role="img" aria-label={summary} style={{ display: "block", maxWidth: W, height: "auto" }}>
        {ticks.map((v) => (
          <g key={v}>
            <line x1={L} x2={W - R} y1={y(v)} y2={y(v)} style={{ stroke: "var(--line)" }} />
            <text x={L - 6} y={y(v) + 4} textAnchor="end" style={{ fill: "var(--muted)", fontSize: "var(--fs-xs)", fontFamily: "var(--font-mono)" }}>
              {fmtUs(Math.pow(10, v))}
            </text>
          </g>
        ))}
        {SKYLINE_RUNG_LABELS.map((lab, i) => (
          <text key={lab} x={x(i)} y={H - 14} textAnchor="middle" style={{ fill: "var(--muted)", fontSize: "var(--fs-xs)" }}>
            {lab}
          </text>
        ))}
        {paths.map((segs, r) =>
          segs.map((s, k) => (
            <g key={`${r}-${k}`}>
              <path d={s.fill} style={{ fill: SERIES[r], fillOpacity: 0.14, stroke: "none" }} />
              <path d={s.d} style={{ fill: "none", stroke: SERIES[r], strokeWidth: 2 }} />
            </g>
          )),
        )}
        {shown.map((r, ri) =>
          r.points.map((p, i) =>
            p.us == null ? null : (
              <circle key={`${ri}-${i}`} cx={x(i)} cy={y(Math.log10(p.us))} r={4} style={{ fill: SERIES[ri] }}>
                <title>{`${r.name} ${p.label}: ${fmtUs(p.us)}`}</title>
              </circle>
            ),
          ),
        )}
      </svg>
      <div style={{ display: "flex", gap: "var(--sp-3)", fontSize: "var(--fs-xs)", color: "var(--muted)", marginTop: "var(--sp-1)" }}>
        {shown.map((r, ri) => (
          <span key={r.name}>
            <span style={{ display: "inline-block", width: 10, height: 10, background: SERIES[ri], marginRight: "var(--sp-1)", borderRadius: 2 }} />
            {r.name}
          </span>
        ))}
      </div>
    </VizFrame>
  );
}
