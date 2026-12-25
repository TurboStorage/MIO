// A/B difference ridge: rows matched by name (y), latency rungs (x), diverging colour = log2(B/A) clamped at +-2
// octaves (blue = B faster, orange = B slower, grey = no change). Cells with a missing side are blank with a reason.
import type { BenchResult, RunDiff } from "../../../../types";
import { csvCell } from "../../../../export/chartRows";
import { abRidge, runDiffCounts } from "./abRidgeData";
import { VizFrame, cellStyle, divColor, headStyle, isDarkTheme, tableStyle } from "./vizCommon";
import { fmtUs, nLabel } from "./vizMath";

const CELL_W = 58;
const ROW_H = 26;
const LEFT = 220;
const TOP = 26;

export function AbDiffRidge({ a, b, diffs, title = "A/B difference ridge", dark }: { a: BenchResult[] | null | undefined; b: BenchResult[] | null | undefined; diffs?: RunDiff[] | null; title?: string; dark?: boolean }) {
  const isDark = dark ?? isDarkTheme();
  const r = abRidge(a, b);
  const counts = runDiffCounts(diffs);
  const diffNote = diffs && diffs.length
    ? `${diffs.length} setting or environment difference${diffs.length === 1 ? "" : "s"} (${counts.setting} setting, ${counts.drive} drive, ${counts.app} app, ${counts.os} OS)`
    : "no setting differences recorded";
  const summary = `${title}: ${r.takeaway} ${diffNote}.`;
  const rungLabels = r.rows[0]?.rungs.map((g) => g.label) ?? [];
  const width = LEFT + rungLabels.length * CELL_W + 12;
  const height = TOP + r.rows.length * ROW_H + 8;
  const table = (
    <table style={tableStyle}>
      <thead>
        <tr>
          <th style={headStyle}>row</th>
          {rungLabels.map((l) => (
            <th key={l} style={cellStyle}>{l} (A / B)</th>
          ))}
        </tr>
      </thead>
      <tbody>
        {r.rows.map((row) => (
          <tr key={row.name}>
            <td style={{ ...headStyle, whiteSpace: "nowrap" }}>{row.name}</td>
            {row.rungs.map((g) => (
              <td key={g.label} style={cellStyle}>{`${fmtUs(g.a)} / ${fmtUs(g.b)}`}</td>
            ))}
          </tr>
        ))}
      </tbody>
    </table>
  );
  const exportRows = () => ({
    headers: ["Row", ...rungLabels.flatMap((l) => [`${l} A (µs)`, `${l} B (µs)`, `${l} log2(B/A)`])],
    rows: r.rows.map((row) => [
      row.name,
      ...row.rungs.flatMap((g) => [csvCell(g.a), csvCell(g.b), csvCell(g.log2Ratio)]),
    ]),
  });
  if (r.rows.length === 0) {
    return (
      <VizFrame title={title} takeaway={r.takeaway} n={nLabel(0, "matched row")} summary={summary} table={table} rows={exportRows}>
        <p style={{ fontSize: "var(--fs-sm)", color: "var(--muted)" }}>
          No row name matches between the two runs. Unmatched in A: {r.unmatchedA.length}; in B: {r.unmatchedB.length}.
        </p>
      </VizFrame>
    );
  }
  return (
    <VizFrame
      title={title}
      takeaway={r.takeaway}
      n={nLabel(r.rows.length, "matched row")}
      caveat={`${diffNote}; unmatched in A: ${r.unmatchedA.length}, in B: ${r.unmatchedB.length}`}
      summary={summary}
      table={table}
      rows={exportRows}
    >
      <svg viewBox={`0 0 ${width} ${height}`} width="100%" role="img" aria-label={summary} style={{ display: "block", maxWidth: width, height: "auto" }}>
        {rungLabels.map((l, i) => (
          <text key={l} x={LEFT + i * CELL_W + CELL_W / 2} y={TOP - 10} textAnchor="middle" style={{ fill: "var(--muted)", fontSize: "var(--fs-xs)" }}>
            {l}
          </text>
        ))}
        {r.rows.map((row, ri) => (
          <g key={row.name} transform={`translate(0 ${TOP + ri * ROW_H})`}>
            <text x={LEFT - 8} y={ROW_H / 2 + 4} textAnchor="end" style={{ fill: "var(--text)", fontSize: "var(--fs-xs)" }}>
              {row.name.length > 30 ? row.name.slice(0, 29) + "…" : row.name}
            </text>
            {row.rungs.map((g, ci) => {
              const x = LEFT + ci * CELL_W;
              if (g.log2Ratio == null) {
                return (
                  <g key={g.label}>
                    <rect x={x + 1} y={2} width={CELL_W - 2} height={ROW_H - 4} rx={3} style={{ fill: "none", stroke: "var(--line-strong)", strokeDasharray: "2 2" }} />
                    <title>{`${row.name} ${g.label}: no value on one side (gap)`}</title>
                  </g>
                );
              }
              const pct = (Math.pow(2, g.log2Ratio) - 1) * 100;
              return (
                <g key={g.label}>
                  <rect x={x + 1} y={2} width={CELL_W - 2} height={ROW_H - 4} rx={3} style={{ fill: divColor(g.log2Ratio / 2, isDark) }} />
                  <text x={x + CELL_W / 2} y={ROW_H / 2 + 4} textAnchor="middle" style={{ fill: "#fff", fontSize: "var(--fs-xs)", fontFamily: "var(--font-mono)" }}>
                    {`${pct >= 0 ? "+" : ""}${pct.toFixed(0)}%`}
                  </text>
                  <title>{`${row.name} ${g.label}: ${fmtUs(g.a)} to ${fmtUs(g.b)} (${g.deltaUs! >= 0 ? "+" : ""}${fmtUs(Math.abs(g.deltaUs!))} ${g.deltaUs! >= 0 ? "slower" : "faster"} in B)`}</title>
                </g>
              );
            })}
          </g>
        ))}
      </svg>
    </VizFrame>
  );
}
