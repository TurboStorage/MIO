// SessionHeatCalendar: session activity by minute (columns) x drive (rows). Each cell is split: read bytes in the top
// half (--read ramp), write bytes in the bottom half (--write ramp). Opacity is sqrt of bytes over the window's busiest
// minute, so a light cell is little, never a dark cell scaled by a guess. Gaps (before the session) are hatched; a
// minute with no rows is shown as "no events recorded", not as zero bytes measured.
import { useMemo } from "react";
import "./flow.css";
import type { ActivityRow } from "./sessionCalendarData";
import { csvCell } from "../../../../export/chartRows";
import { calendarCells, calendarTakeaway, CAL_MINUTES } from "./sessionCalendarData";
import { fmtBytes, isUnresolvedGroup } from "./shared";
import { ChartExport } from "../../../ChartExport";

const CELL_W = 14;
const CELL_H = 26;
const LEFT = 70;
const TOP = 24;

export function SessionHeatCalendar({ rows, drives, endT, since }: { rows: ActivityRow[]; drives: string[]; endT: number; since: number }) {
  const cal = useMemo(() => calendarCells(rows, drives, endT, since, CAL_MINUTES), [rows, drives, endT, since]);
  const W = LEFT + CAL_MINUTES * CELL_W + 12;
  const H = TOP + Math.max(1, drives.length) * CELL_H + 30;
  const alpha = (v: number) => (cal.maxBytes > 0 ? Math.sqrt(v / cal.maxBytes) : 0);
  const opacityPct = (v: number) => Math.round(Math.min(1, alpha(v)) * 100);

  return (
    <figure className="viz-flow-fig" aria-label="Session activity calendar">
      <div className="cb-head">
        <figcaption className="viz-flow-cap">
          <strong>Session activity by minute</strong> <span className="viz-flow-unit">read top, write bottom; color = bytes (sqrt scale, max {fmtBytes(cal.maxBytes)})</span>
          <p className="viz-flow-take">{calendarTakeaway(cal.cells, cal.totalUnknown)}</p>
        </figcaption>
        <ChartExport
          title="Session activity calendar"
          rows={() => ({
            headers: ["Drive", "Minute timestamp (ISO)", "Status", "Read (B)", "Write (B)", "Unknown ops"],
            rows: cal.cells.map((c) => [
              c.drive,
              new Date(c.t).toISOString(),
              c.status,
              csvCell(c.read),
              csvCell(c.write),
              csvCell(c.unknown),
            ]),
          })}
        />
      </div>
      <ul className="viz-flow-legend" aria-label="Activity calendar legend">
        <li><i style={{ background: "var(--read)" }} />Read (top half)</li>
        <li><i style={{ background: "var(--write)" }} />Write (bottom half)</li>
        <li><i style={{ background: "linear-gradient(90deg, rgba(128,128,128,0.12), var(--read))", width: 28 }} />0 → {fmtBytes(cal.maxBytes)}</li>
        <li><i style={{ border: "1px dashed var(--muted)", background: "transparent" }} />Unknown bytes</li>
      </ul>
      <div className="viz-flow-box">
        <svg viewBox={`0 0 ${W} ${H}`} width="100%" role="img" aria-label="Session activity heat calendar; the table below gives the same values" aria-describedby="viz-flow-cal-table">
          <defs>
            <pattern id="viz-flow-gap" width="6" height="6" patternUnits="userSpaceOnUse" patternTransform="rotate(45)">
              <line x1="0" y1="0" x2="0" y2="6" style={{ stroke: "var(--muted)" }} strokeWidth="1.5" />
            </pattern>
          </defs>
          {drives.map((d, r) => (
            <text key={d} x={LEFT - 8} y={TOP + r * CELL_H + CELL_H / 2 + 4} textAnchor="end" className="viz-flow-label" style={isUnresolvedGroup(d) ? { fill: "var(--muted)" } : undefined}>
              {d}
            </text>
          ))}
          {cal.cells.map((c) => {
            const x = LEFT + c.col * CELL_W;
            const y = TOP + c.row * CELL_H;
            const tip = `${c.drive} ${new Date(c.t).toTimeString().slice(0, 5)}: ${c.status === "before" ? "before session start" : c.status === "none" ? "no events recorded" : `${fmtBytes(c.read)} read, ${fmtBytes(c.write)} written${c.unknown ? `, ${c.unknown} unknown-byte ops` : ""}`}`;
            if (c.status === "before") {
              return (
                <rect key={`${c.row}-${c.col}`} x={x} y={y} width={CELL_W - 1} height={CELL_H - 1} fill="url(#viz-flow-gap)" opacity={0.35}>
                  <title>{tip}</title>
                </rect>
              );
            }
            return (
              <g key={`${c.row}-${c.col}`}>
                <rect x={x} y={y} width={CELL_W - 1} height={CELL_H / 2 - 0.5} style={{ fill: isUnresolvedGroup(c.drive) ? "var(--muted)" : "var(--read)", opacity: c.read > 0 ? Math.max(0.12, alpha(c.read)) : 0.06 }}>
                  <title>{tip}</title>
                </rect>
                <rect x={x} y={y + CELL_H / 2} width={CELL_W - 1} height={CELL_H / 2 - 1} style={{ fill: isUnresolvedGroup(c.drive) ? "var(--muted)" : "var(--write)", opacity: c.write > 0 ? Math.max(0.12, alpha(c.write)) : 0.06 }}>
                  <title>{tip}</title>
                </rect>
                {c.unknown > 0 && (
                  <rect x={x + 0.5} y={y + 0.5} width={CELL_W - 2} height={CELL_H - 2} fill="none" style={{ stroke: "var(--text)" }} strokeDasharray="2 2" strokeWidth={1} />
                )}
              </g>
            );
          })}
          {Array.from({ length: CAL_MINUTES }, (_, i) => i)
            .filter((i) => i % 10 === 0)
            .map((i) => {
              const t = cal.starts[i];
              return (
                <text key={i} x={LEFT + i * CELL_W} y={H - 8} className="viz-flow-axis">
                  {new Date(t).toTimeString().slice(0, 5)}
                </text>
              );
            })}
        </svg>
      </div>
      <p className="viz-flow-note">
        n = {rows.length} activity rows over {CAL_MINUTES} minutes. Hatched = before the session started. Dashed outline = unknown-byte ops. Busiest minute sets the full color.
        Hour-by-day view needs history beyond the session; not shown.
      </p>
      <table id="viz-flow-cal-table" className="viz-flow-table viz-flow-sr">
        <caption>Bytes per drive per minute (last hour)</caption>
        <thead>
          <tr><th>Drive</th><th>Minute</th><th>Read</th><th>Written</th><th>Unknown ops</th><th>Status</th></tr>
        </thead>
        <tbody>
          {cal.cells
            .filter((c) => c.status === "data")
            .map((c) => (
              <tr key={`${c.row}-${c.col}`}>
                <td>{c.drive}</td>
                <td>{new Date(c.t).toTimeString().slice(0, 5)}</td>
                <td>{fmtBytes(c.read)}</td>
                <td>{fmtBytes(c.write)}</td>
                <td>{c.unknown}</td>
                <td>{opacityPct(c.read + c.write)}% of busiest</td>
              </tr>
            ))}
        </tbody>
      </table>
    </figure>
  );
}
