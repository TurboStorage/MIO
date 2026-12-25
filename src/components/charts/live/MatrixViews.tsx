// Two matrix views as real tables (screen readers and copy-paste read them; the colour is a second channel):
//  - CorrelationMatrix: Spearman rho between per-second metrics. Diverging scale (blue positive, red negative, gray
//    at zero), each cell shows rho and its n; gaps are excluded per pair and the excluded count is in the cell title.
//  - QdSizeMatrix: median IOPS or MB/s by queue depth (rows) and request size (columns), from recorded seconds.
//    Sequential blue ramp; an empty cell is blank with its n = 0; the toggle switches the metric.
import { useMemo, useState } from "react";
import type { Sample } from "../../../bench";
import { formatNumber } from "../../../plot3dMath";
import { correlationMatrix, metricSeries, p99VsQdCaption, qdSizeMatrix, QD_BINS, SIZE_MATRIX_BINS, type MatrixMetric } from "./matrices";
import { mixHex, luminance, rampAt } from "./color";
import { readLiveTheme, useThemeTick } from "./hooks";
import { recentRows } from "./series";
import { ChartExport } from "../../ChartExport";
import { csvCell } from "../../../export/chartRows";

const DIV_MID = "#efefef";
const DIV_POS = "#257de0";
const DIV_NEG = "#ec4647";
const RAMP_LIGHT = ["#cce3fd", "#9dc8f7", "#6aabf1", "#2370cd", "#1757ac", "#0e3d7e"];

export default function CorrelationMatrix({ rows, version }: { rows: readonly Sample[]; version: number }) {
  const themeTick = useThemeTick();
  const data = useMemo(() => {
    const ms = metricSeries(recentRows(rows).map((p) => p.row));
    return { ms, cells: correlationMatrix(ms) };
  }, [rows, version]);
  const caption = useMemo(() => {
    let best: { a: string; b: string; rho: number; n: number } | null = null;
    data.ms.forEach((a, i) =>
      data.ms.forEach((b, j) => {
        if (j <= i) return;
        const c = data.cells[i][j];
        if (c.rho == null || c.n < 10) return;
        if (!best || Math.abs(c.rho) > Math.abs(best.rho)) best = { a: a.label, b: b.label, rho: c.rho, n: c.n };
      }),
    );
    if (!best) return "No metric pair has enough complete seconds for a correlation yet.";
    const b = best as { a: string; b: string; rho: number; n: number };
    return `Strongest pair: ${b.a} vs ${b.b}, rho ${b.rho.toFixed(2)} over ${b.n} seconds`;
  }, [data]);
  const th = useMemo(() => readLiveTheme(), [themeTick]);
  return (
    <figure className="live-chart" aria-label="Correlation matrix, Spearman" style={{ margin: 0, overflowX: "auto" }}>
      <table style={{ borderCollapse: "collapse", fontSize: "var(--fs-sm)" }}>
        <caption style={{ textAlign: "left", fontSize: "var(--fs-sm)", paddingBottom: "var(--sp-1)" }}>Spearman correlation between seconds (blue positive, red negative)</caption>
        <thead>
          <tr>
            <th scope="col" />
            {data.ms.map((m) => (
              <th key={m.key} scope="col" style={{ padding: "var(--sp-1) var(--sp-1)", fontWeight: 500, color: th.muted }}>
                {m.label}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {data.ms.map((a, i) => (
            <tr key={a.key}>
              <th scope="row" style={{ textAlign: "left", padding: "var(--sp-1) var(--sp-2)", fontWeight: 500, color: th.muted }}>
                {a.label}
              </th>
              {data.ms.map((b, j) => {
                const c = data.cells[i][j];
                const t = c.rho == null ? null : Math.abs(c.rho);
                const bg = c.rho == null ? "transparent" : mixHex(DIV_MID, c.rho >= 0 ? DIV_POS : DIV_NEG, t as number);
                const txt = c.rho == null ? "no data" : c.rho.toFixed(2);
                return (
                  <td
                    key={b.key}
                    title={`${a.label} vs ${b.label}: n=${c.n} complete seconds, ${c.excluded} seconds excluded (a reading missing)`}
                    style={{ width: 64, height: 36, textAlign: "center", background: bg, color: t != null && t > 0.6 ? (luminance(bg) > 0.4 ? "#191919" : "#ffffff") : "#191919", border: `1px solid ${th.bg}` }}
                  >
                    <div>{txt}</div>
                    <div style={{ fontSize: "var(--fs-xs)", opacity: 0.8 }}>n={c.n}</div>
                  </td>
                );
              })}
            </tr>
          ))}
        </tbody>
      </table>
      <div className="cb-head">
        <figcaption style={{ fontSize: "var(--fs-sm)", marginTop: "var(--sp-1)" }}>{caption}</figcaption>
        <ChartExport
          title="Spearman correlation matrix"
          rows={() => ({
            headers: ["Row metric", "Column metric", "Spearman rho", "Complete seconds (n)", "Excluded seconds"],
            rows: data.ms.flatMap((a, i) =>
              data.ms.map((b, j) => {
                const c = data.cells[i][j];
                return [a.label, b.label, csvCell(c.rho), c.n, c.excluded];
              }),
            ),
          })}
        />
      </div>
    </figure>
  );
}

export function QdSizeMatrix({ rows, version }: { rows: readonly Sample[]; version: number }) {
  const [metric, setMetric] = useState<MatrixMetric>("iops");
  const themeTick = useThemeTick();
  const cells = useMemo(() => qdSizeMatrix(rows, metric), [rows, version, metric]);
  const flat = cells.flat();
  const maxMed = Math.max(0, ...flat.map((c) => c.median ?? 0));
  const seconds = flat.reduce((a, c) => a + c.n, 0);
  const cellsUsed = flat.filter((c) => c.n > 0).length;
  const caption = useMemo(() => p99VsQdCaption(rows) ?? `${seconds} seconds in ${cellsUsed} cells; cells with fewer than 5 seconds are still shown with their n`, [rows, version, seconds, cellsUsed]);
  const th = useMemo(() => readLiveTheme(), [themeTick]);
  const unit = metric === "iops" ? "IOPS" : "MB/s";
  return (
    <figure className="live-chart" aria-label="Queue depth by request size matrix" style={{ margin: 0, overflowX: "auto" }}>
      <div role="group" aria-label="Metric" style={{ display: "flex", gap: "var(--sp-2)", marginBottom: "var(--sp-1)", fontSize: "var(--fs-sm)" }}>
        {(["iops", "mbps"] as MatrixMetric[]).map((m) => (
          <button key={m} type="button" aria-pressed={metric === m} onClick={() => setMetric(m)} style={{ fontSize: "var(--fs-sm)", padding: "var(--sp-1) var(--sp-2)" }}>
            {m === "iops" ? "IOPS" : "MB/s"}
          </button>
        ))}
      </div>
      <table style={{ borderCollapse: "collapse", fontSize: "var(--fs-sm)" }}>
        <caption style={{ textAlign: "left", fontSize: "var(--fs-sm)", paddingBottom: "var(--sp-1)" }}>
          Median {unit} by queue depth (rows) and request size (columns), recorded seconds
        </caption>
        <thead>
          <tr>
            <th scope="col" style={{ fontWeight: 500, color: th.muted, padding: "var(--sp-1) var(--sp-2)" }}>QD \ size</th>
            {SIZE_MATRIX_BINS.map((b) => (
              <th key={b.label} scope="col" style={{ fontWeight: 500, color: th.muted, padding: "var(--sp-1) var(--sp-1)" }}>
                {b.label}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {QD_BINS.map((q, i) => (
            <tr key={q.label}>
              <th scope="row" style={{ textAlign: "left", fontWeight: 500, color: th.muted, padding: "var(--sp-1) var(--sp-2)" }}>
                {q.label}
              </th>
              {SIZE_MATRIX_BINS.map((_, j) => {
                const c = cells[i][j];
                if (c.median == null) {
                  return <td key={j} aria-label="no seconds" style={{ width: 80, height: 36, border: `1px solid ${th.line}` }} />;
                }
                const bg = rampAt(RAMP_LIGHT, maxMed > 0 ? c.median / maxMed : 0);
                const ink = luminance(bg) > 0.4 ? "#191919" : "#ffffff";
                return (
                  <td key={j} title={`n=${c.n} seconds`} style={{ width: 80, height: 36, textAlign: "center", background: bg, color: ink, border: `1px solid ${th.bg}` }}>
                    <div>{formatNumber(c.median)}</div>
                    <div style={{ fontSize: "var(--fs-xs)", opacity: 0.85 }}>n={c.n}</div>
                  </td>
                );
              })}
            </tr>
          ))}
        </tbody>
      </table>
      <div className="cb-head">
        <figcaption style={{ fontSize: "var(--fs-sm)", marginTop: "var(--sp-1)" }}>{caption}</figcaption>
        <ChartExport
          title={`Queue depth x size (${unit})`}
          rows={() => ({
            headers: ["Queue depth bin", "Request size bin", `Median (${unit})`, "Seconds (n)"],
            rows: QD_BINS.flatMap((q, i) =>
              SIZE_MATRIX_BINS.map((sz, j) => {
                const c = cells[i][j];
                return [q.label, sz.label, csvCell(c.median), c.n];
              }),
            ),
          })}
        />
      </div>
    </figure>
  );
}
