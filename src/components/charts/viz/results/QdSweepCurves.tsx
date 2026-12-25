// QD sweep curves: two stacked panels sharing one outstanding-I/O axis (log2), never dual-axis.
// Top: IOPS measured (solid) and Little's-law prediction outstanding / latency (dashed), host-limited points shaded.
// Bottom: mean latency. Knee marker (rule in qdSweepData.ts) drawn on both panels.
import type { BenchResult } from "../../../../types";
import { csvCell } from "../../../../export/chartRows";
import { HOST_LIMIT_RATIO, qdSweep, type QdPoint } from "./qdSweepData";
import { VizFrame, cellStyle, headStyle, tableStyle } from "./vizCommon";
import { fmtNum, fmtUs, nLabel } from "./vizMath";

const W = 640;
const PANEL_H = 150;
const L = 70;
const R = 16;
const GAP = 34;

function scaleLog(v: number, lo: number, hi: number, a: number, b: number): number {
  return a + ((Math.log(v) - Math.log(lo)) / (Math.log(hi) - Math.log(lo) || 1)) * (b - a);
}

export function QdSweepCurves({ rows, title = "QD sweep", }: { rows: BenchResult[] | null | undefined; title?: string }) {
  const s = qdSweep(rows);
  const pts = s.points;
  const summary = `${title}: ${s.takeaway}`;
  const height = PANEL_H * 2 + GAP + 26;
  const xs = pts.map((p) => p.outstanding);
  const xlo = xs.length ? Math.min(...xs) : 1;
  const xhi = xs.length ? Math.max(...xs) : 2;
  const xpos = (v: number) => scaleLog(v, xlo, xhi, L, W - R);
  const iopsVals = pts.flatMap((p) => [p.iops, p.littleIops]).filter((v): v is number => v != null && v > 0);
  const latVals = pts.map((p) => p.latUs).filter((v): v is number => v != null && v > 0);
  const ilo = iopsVals.length ? Math.min(...iopsVals) * 0.8 : 1;
  const ihi = iopsVals.length ? Math.max(...iopsVals) * 1.2 : 2;
  const llo = latVals.length ? Math.min(...latVals) * 0.8 : 1;
  const lhi = latVals.length ? Math.max(...latVals) * 1.2 : 2;
  const yi = (v: number) => 0 + (1 - (Math.log(v) - Math.log(ilo)) / (Math.log(ihi) - Math.log(ilo) || 1)) * (PANEL_H - 16) + 8;
  const yl = (v: number) => PANEL_H + GAP + (1 - (Math.log(v) - Math.log(llo)) / (Math.log(lhi) - Math.log(llo) || 1)) * (PANEL_H - 16) + 8;
  const knee: QdPoint | null = s.kneeIndex != null ? pts[s.kneeIndex] : null;
  const iopsPath = pts.filter((p) => p.iops != null).map((p, i) => `${i === 0 ? "M" : "L"}${xpos(p.outstanding).toFixed(1)},${yi(p.iops as number).toFixed(1)}`).join(" ");
  const littlePath = pts.filter((p) => p.littleIops != null).map((p, i) => `${i === 0 ? "M" : "L"}${xpos(p.outstanding).toFixed(1)},${yi(p.littleIops as number).toFixed(1)}`).join(" ");
  const latPath = pts.filter((p) => p.latUs != null).map((p, i) => `${i === 0 ? "M" : "L"}${xpos(p.outstanding).toFixed(1)},${yl(p.latUs as number).toFixed(1)}`).join(" ");
  const table = (
    <table style={tableStyle}>
      <thead>
        <tr>
          <th style={headStyle}>row</th>
          <th style={cellStyle}>outstanding</th>
          <th style={cellStyle}>IOPS</th>
          <th style={cellStyle}>Little IOPS</th>
          <th style={cellStyle}>mean latency</th>
          <th style={cellStyle}>host-limited</th>
        </tr>
      </thead>
      <tbody>
        {pts.map((p) => (
          <tr key={p.name}>
            <td style={headStyle}>{p.name}</td>
            <td style={cellStyle}>{p.outstanding}</td>
            <td style={cellStyle}>{fmtNum(p.iops, 0)}</td>
            <td style={cellStyle}>{fmtNum(p.littleIops, 0)}</td>
            <td style={cellStyle}>{fmtUs(p.latUs)}</td>
            <td style={cellStyle}>{p.littleRatio == null ? "no data" : p.hostLimited ? "yes" : "no"}</td>
          </tr>
        ))}
      </tbody>
    </table>
  );
  const exportRows = () => ({
    headers: ["Row", "Outstanding (QD x threads)", "IOPS", "Little prediction (IOPS)", "Mean latency (µs)", "Host-limited"],
    rows: pts.map((p) => [
      p.name,
      p.outstanding,
      csvCell(p.iops),
      csvCell(p.littleIops),
      csvCell(p.latUs),
      p.littleRatio == null ? "" : p.hostLimited ? "yes" : "no",
    ]),
  });
  if (pts.length === 0) {
    return <VizFrame title={title} takeaway={s.takeaway} n={nLabel(0, "point")} summary={summary} rows={exportRows}>{null}</VizFrame>;
  }
  return (
    <VizFrame
      title={title}
      takeaway={s.takeaway}
      n={nLabel(pts.length, "point")}
      caveat="outstanding = QD x threads (log2 axis); Little's overlay = outstanding / mean latency; shaded = host-limited"
      summary={summary}
      table={table}
      rows={exportRows}
    >
      <svg viewBox={`0 0 ${W} ${height}`} width="100%" role="img" aria-label={summary} style={{ display: "block", maxWidth: W, height: "auto" }}>
        {/* host-limited band: each shaded point owns the x-span up to its neighbours' midpoints, over both panels only */}
        {pts.map((p, i) => {
          if (!p.hostLimited) return null;
          const x = xpos(p.outstanding);
          const left = i > 0 ? (x + xpos(pts[i - 1].outstanding)) / 2 : L;
          const right = i < pts.length - 1 ? (x + xpos(pts[i + 1].outstanding)) / 2 : W - R;
          return (
            <g key={`h${p.name}`}>
              <rect x={left} width={right - left} y={0} height={PANEL_H * 2 + GAP} style={{ fill: "var(--muted)", fillOpacity: 0.14 }}>
                <title>{`${p.name}: measured IOPS below ${Math.round(HOST_LIMIT_RATIO * 100)}% of Little's prediction`}</title>
              </rect>
              <text x={x > W - 70 ? x - 4 : x} y={PANEL_H * 2 + GAP - 4} textAnchor={x > W - 70 ? "end" : "middle"} style={{ fill: "var(--muted)", fontSize: "var(--fs-xs)" }}>host-limited</text>
            </g>
          );
        })}
        <text x={L} y={12} style={{ fill: "var(--muted)", fontSize: "var(--fs-xs)" }}>IOPS (solid) and Little's law (dashed), log</text>
        <path d={littlePath} style={{ fill: "none", stroke: "var(--muted)", strokeWidth: 1.5, strokeDasharray: "4 3" }} />
        <path d={iopsPath} style={{ fill: "none", stroke: "var(--read)", strokeWidth: 2 }} />
        {pts.map((p) =>
          p.iops == null ? null : (
            <circle key={`i${p.name}`} cx={xpos(p.outstanding)} cy={yi(p.iops)} r={4} style={{ fill: "var(--read)" }}>
              <title>{`${p.name}: ${fmtNum(p.iops, 0)} IOPS at ${p.outstanding} outstanding`}</title>
            </circle>
          ),
        )}
        <text x={L} y={PANEL_H + GAP - 6} style={{ fill: "var(--muted)", fontSize: "var(--fs-xs)" }}>mean latency, log</text>
        <path d={latPath} style={{ fill: "none", stroke: "var(--write)", strokeWidth: 2 }} />
        {pts.map((p) =>
          p.latUs == null ? null : (
            <circle key={`l${p.name}`} cx={xpos(p.outstanding)} cy={yl(p.latUs)} r={4} style={{ fill: "var(--write)" }}>
              <title>{`${p.name}: mean ${fmtUs(p.latUs)} at ${p.outstanding} outstanding`}</title>
            </circle>
          ),
        )}
        {knee ? (
          <g>
            <line x1={xpos(knee.outstanding)} x2={xpos(knee.outstanding)} y1={8} y2={PANEL_H + GAP + PANEL_H - 8} style={{ stroke: "var(--text)", strokeDasharray: "2 3" }} />
            <text x={xpos(knee.outstanding) + 4} y={PANEL_H + GAP - 2} style={{ fill: "var(--text)", fontSize: "var(--fs-xs)" }}>knee</text>
          </g>
        ) : null}
        {pts.map((p) => (
          <text key={`x${p.name}`} x={xpos(p.outstanding)} y={height - 6} textAnchor="middle" style={{ fill: "var(--muted)", fontSize: "var(--fs-xs)" }}>
            {p.outstanding}
          </text>
        ))}
      </svg>
    </VizFrame>
  );
}
