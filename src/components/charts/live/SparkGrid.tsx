// SparkGrid: small multiples of every live signal (SPARK_SIGNALS), one sparkline each, on its own scale, with one
// shared cursor. Hovering any sparkline moves the cursor to that second in every tile and shows each tile's value
// there. A second with no reading is a gap in the line (never zero). Each tile states its own n and gaps.
import { useMemo } from "react";
import type { Sample } from "../../../bench";
import type { SysFrame } from "../../../types";
import { createStore, useStoreValue } from "./store";
import { fmtSignal, joinSys, sparkRuns, sparkSeries } from "./sysSignals";
import { ChartExport } from "../../ChartExport";
import { csvCell } from "../../../export/chartRows";

export { fmtSignal };

/** Index into the rows of the second under the shared cursor, or null. Shared by every sparkline and any chart that reads it. */
export const cursorStore = createStore<number | null>(null);


const W = 240;
const H = 46;

export default function SparkGrid({ rows, frames, version }: { rows: readonly Sample[]; frames: readonly SysFrame[]; version: number }) {
  const joined = useMemo(() => joinSys(rows, frames), [rows, frames, version]);
  const series = useMemo(() => sparkSeries(rows, joined), [rows, joined]);
  const cursor = useStoreValue(cursorStore);
  const lastIdx = rows.length - 1;
  const at = cursor != null && cursor >= 0 && cursor < rows.length ? cursor : lastIdx;
  const totalGaps = series.reduce((a, s) => a + s.cov.gaps, 0);

  return (
    <figure className="live-chart spark-grid" aria-label="Small multiples of every live signal" style={{ margin: 0 }}>
      <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fill, minmax(220px, 1fr))", gap: "var(--sp-3)" }}>
        {series.map(({ signal, values, cov }) => {
          const valid = values.filter((v): v is number => v != null);
          const lo = valid.length ? Math.min(...valid) : 0;
          const hi = valid.length ? Math.max(...valid) : 1;
          // values are already in the axis domain (log10 for log signals), so the bounds are used as they are.
          const runs = sparkRuns(rows, values, lo, hi);
          // The readout is the RAW value of this second (signal.get), never values[at]: that is log10 for log signals.
          const shown = at >= 0 && at < rows.length ? signal.get(rows[at], joined[at]) : null;
          const t = rows[at]?.t;
          return (
            <div key={signal.key} className="spark-tile" style={{ border: "1px solid var(--line)", borderRadius: 6, padding: "var(--sp-2) var(--sp-2)" }}>
              <div style={{ display: "flex", justifyContent: "space-between", fontSize: "var(--fs-xs)", gap: "var(--sp-2)" }}>
                <strong style={{ fontWeight: 600 }}>{signal.label}</strong>
                <span style={{ color: "var(--muted)", whiteSpace: "nowrap" }} title={cursor == null ? "Value of the latest recorded second" : `Value at the cursor's second`}>
                  {cursor == null ? "now: " : "at cursor: "}
                  {fmtSignal(signal, shown)}
                </span>
              </div>
              <svg
                viewBox={`0 0 ${W} ${H}`}
                preserveAspectRatio="none"
                width="100%"
                height={H}
                role="img"
                aria-label={`${signal.label}: ${cov.n} seconds with a value, ${cov.gaps} gaps`}
                onPointerMove={(e) => {
                  const r = e.currentTarget.getBoundingClientRect();
                  const f = Math.max(0, Math.min(1, (e.clientX - r.left) / Math.max(1, r.width)));
                  cursorStore.set(Math.round(f * (rows.length - 1)));
                }}
                onPointerLeave={() => cursorStore.set(null)}
                style={{ display: "block", touchAction: "none" }}
              >
                {runs.map((pts, k) => (
                  <polyline key={k} points={pts} fill="none" stroke="var(--read)" strokeWidth={1.6} vectorEffect="non-scaling-stroke" />
                ))}
                {at >= 0 && rows.length > 1 && (
                  <line x1={(at / (rows.length - 1)) * W} x2={(at / (rows.length - 1)) * W} y1={0} y2={H} stroke="var(--text)" strokeWidth={1} vectorEffect="non-scaling-stroke" />
                )}
              </svg>
              <div style={{ fontSize: "var(--fs-xs)", color: "var(--muted)", display: "flex", justifyContent: "space-between" }}>
                <span>
                  n = {cov.n}, gaps = {cov.gaps}
                </span>
                <span>{t != null ? `second ${Math.round(t)}` : ""}</span>
              </div>
            </div>
          );
        })}
      </div>
      <p className="sr-only">Small multiples: {series.length} signals, {rows.length} recorded seconds, {totalGaps} gaps across signals.</p>
      <div className="cb-head">
        <figcaption style={{ fontSize: "var(--fs-sm)", marginTop: "var(--sp-1)" }}>
          Every tile uses its own scale. Hover any tile: the cursor moves in all of them. Gaps are breaks in the line, not zeros. Total gaps across tiles: {totalGaps}.
        </figcaption>
        <ChartExport
          title="Live signals (small multiples)"
          rows={() => ({
            headers: ["Time (s)", ...series.map((s) => s.signal.label)],
            rows: rows.map((r, i) => [
              csvCell(r.t),
              ...series.map((s) => csvCell(s.signal.get(r, joined[i]))),
            ]),
          })}
        />
      </div>
    </figure>
  );
}
