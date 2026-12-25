// Drive fingerprint: one compact radial glyph per run/drive, on fixed scales so a grid compares at a glance.
// Spokes: p50 .. p99.9999 (log latency, clockwise) and IOPS (log). A gap is a dashed spoke, never a zero.
import type { BenchResult } from "../../../../types";
import { csvCell } from "../../../../export/chartRows";
import { fingerprint, glyphPath } from "./fingerprintData";
import { VizFrame, isDarkTheme, tableStyle, cellStyle, headStyle } from "./vizCommon";
import { fmtNum, fmtUs, nLabel } from "./vizMath";
import { ChartExport } from "../../../ChartExport";

const S = 132;
const R = 50;

function Glyph({ rows, idx, title, dark }: { rows: BenchResult; idx: number; title: string; dark: boolean }) {
  const f = fingerprint(rows);
  const cx = S / 2;
  const cy = S / 2;
  const n = f.spokes.length;
  const pts = glyphPath(f.spokes, cx, cy, R);
  const ring = (k: number) => f.spokes.map((_, i) => {
    const a = -Math.PI / 2 + (i / n) * Math.PI * 2;
    return `${(cx + Math.cos(a) * R * k).toFixed(1)},${(cy + Math.sin(a) * R * k).toFixed(1)}`;
  }).join(" ");
  const ink = dark ? "rgba(255,255,255,0.12)" : "rgba(15,23,42,0.14)";
  return (
    <figure style={{ margin: 0, display: "grid", gap: "var(--sp-1)", justifyItems: "center", minWidth: 0 }} aria-label={`${title}: ${f.complete} of ${f.total} measures`}>
      <svg viewBox={`0 0 ${S} ${S}`} width={S} height={S} role="img" aria-label={`${title}: ${f.complete} of ${f.total} measures present`}>
        {[0.33, 0.66, 1].map((k) => (
          <polygon key={k} points={ring(k)} style={{ fill: "none", stroke: ink }} />
        ))}
        {f.spokes.map((s, i) => {
          const a = -Math.PI / 2 + (i / n) * Math.PI * 2;
          return (
            <line key={s.label} x1={cx} y1={cy} x2={cx + Math.cos(a) * R} y2={cy + Math.sin(a) * R} style={{ stroke: ink, strokeDasharray: s.r == null ? "2 2" : undefined }}>
              <title>{`${s.label}: ${s.raw == null ? "no data" : s.label === "IOPS" ? fmtNum(s.raw, 0) : fmtUs(s.raw)}`}</title>
            </line>
          );
        })}
        {f.complete >= 2 ? <polygon points={pts.join(" ")} style={{ fill: "var(--read)", fillOpacity: 0.22, stroke: "var(--read)", strokeWidth: 1.5 }} /> : null}
        {f.spokes.map((s, i) => {
          const a = -Math.PI / 2 + (i / n) * Math.PI * 2;
          const lx = cx + Math.cos(a) * (R + 9);
          const ly = cy + Math.sin(a) * (R + 9) + 3;
          return (
            <text key={`t${s.label}`} x={lx} y={ly} textAnchor="middle" style={{ fill: "var(--muted)", fontSize: "var(--fs-xs)" }}>
              {s.label}
            </text>
          );
        })}
      </svg>
      <div className="cb-head">
        <figcaption style={{ fontSize: "var(--fs-xs)", color: "var(--text)", textAlign: "center", maxWidth: S }}>
          {rows.name.length > 26 ? rows.name.slice(0, 25) + "…" : rows.name}
          <br />
          <span style={{ color: "var(--muted)" }}>{`${f.complete}/${f.total} measures  #${idx + 1}`}</span>
        </figcaption>
        <ChartExport
          title={`Fingerprint · ${title}`}
          rows={() => ({
            headers: ["Run", "Rank", "Measure", "Value", "Unit", "Normalized radius (0..1)"],
            rows: f.spokes.map((s) => [
              rows.name,
              idx + 1,
              s.label,
              csvCell(s.raw),
              s.label === "IOPS" ? "IOPS" : "µs",
              csvCell(s.r),
            ]),
          })}
        />
      </div>
    </figure>
  );
}

export function DriveFingerprint({ rows, title = "Drive fingerprint", dark }: { rows: BenchResult[] | null | undefined; title?: string; dark?: boolean }) {
  const isDark = dark ?? isDarkTheme();
  const list = rows ?? [];
  const complete = list.map((r) => fingerprint(r).complete);
  const full = complete.filter((c) => c === 8).length;
  const takeaway = list.length === 0
    ? "No runs to compare."
    : `${full} of ${list.length} runs have every measure; glyphs share one fixed scale, outward is better on every spoke.`;
  const summary = `${title}: ${list.length} glyph${list.length === 1 ? "" : "s"}. ${takeaway}`;
  const table = (
    <table style={tableStyle}>
      <thead>
        <tr>
          <th style={headStyle}>run</th>
          <th style={cellStyle}>measures</th>
          <th style={cellStyle}>IOPS</th>
          <th style={cellStyle}>p50</th>
          <th style={cellStyle}>p99</th>
          <th style={cellStyle}>p99.9999</th>
        </tr>
      </thead>
      <tbody>
        {list.map((r) => {
          const f = fingerprint(r);
          return (
            <tr key={r.name}>
              <td style={headStyle}>{r.name}</td>
              <td style={cellStyle}>{`${f.complete}/${f.total}`}</td>
              <td style={cellStyle}>{fmtNum((r as unknown as { iops?: number }).iops, 0)}</td>
              <td style={cellStyle}>{fmtUs(f.spokes[0].raw)}</td>
              <td style={cellStyle}>{fmtUs(f.spokes[2].raw)}</td>
              <td style={cellStyle}>{fmtUs(f.spokes[6].raw)}</td>
            </tr>
          );
        })}
      </tbody>
    </table>
  );
  return (
    <VizFrame
      title={title}
      takeaway={takeaway}
      n={nLabel(list.length, "run")}
      caveat="fixed scales, outward = better on every spoke: latency log10 us over 1 us to 10 s (inverted); IOPS log10 over 100 to 10 million"
      summary={summary}
      table={table}
      rows={() => ({
        headers: ["Run", "Measures complete", "Measures total", "IOPS", "p50 (µs)", "p99 (µs)", "p99.9999 (µs)"],
        rows: list.map((r) => {
          const gf = fingerprint(r);
          return [
            r.name,
            gf.complete,
            gf.total,
            csvCell((r as unknown as { iops?: number }).iops),
            csvCell(gf.spokes[0]?.raw),
            csvCell(gf.spokes[2]?.raw),
            csvCell(gf.spokes[6]?.raw),
          ];
        }),
      })}
    >
      <div style={{ display: "grid", gridTemplateColumns: `repeat(auto-fill, minmax(${S + 12}px, 1fr))`, gap: "var(--sp-2)" }}>
        {list.map((r, i) => (
          <Glyph key={`${r.name}-${i}`} rows={r} idx={i} title={r.name} dark={isDark} />
        ))}
      </div>
    </VizFrame>
  );
}
