// Splom: a scatterplot matrix of the per-second signals (IOPS, MB/s, average size, queue depth, p99, busy %, kernel
// CPU %). Diagonal cells name the signal; each off-diagonal cell plots one pair, one point per recorded second.
// Ticks: the bottom row carries the x-axis min and max of its column's signal, and the left column carries the y-axis
// min and max of its row's signal; inner cells have no ticks. IOPS against kernel CPU is not plotted here: CpuCostTrail
// already draws that pair, so its two cells point there.
// Brushing: drag a box in any cell. The seconds inside it (on that cell's two signals) become the shared selection,
// so the same seconds highlight in every SPLOM cell and in RwStream, SizeTimeHeat and LatencyRidge3D.
// A second where either signal is missing is not plotted in that cell (a gap, counted in the caption).
import { fsPx } from "../../../uiTokens";
import { useMemo, useRef, useState, type PointerEvent as RPointerEvent } from "react";
import type { Sample } from "../../../bench";
import type { SysFrame } from "../../../types";
import { formatNumber } from "../../../plot3dMath";
import { useCanvas2D, useThemeTick, type LiveTheme } from "./hooks";
import { SPLOM_SIGNALS } from "./sysSignals";
import { joinSys, brushSeconds, type JoinedSec } from "./sysSignals";
import { isCostTrailPair, plotRect, prepSplom, xToDomain, yToDomain, type SplomData } from "./splomData";
import { setSelection, useSelection } from "./selection";
import { withAlpha } from "./color";
import { ChartExport } from "../../ChartExport";
import { csvCell } from "../../../export/chartRows";

const CELL_H = 118;

/** A domain value (log10 for log signals) as the raw number a tick shows. */
export const rawFromDomain = (v: number, log: boolean): number => (log ? Math.pow(10, v) : v);

export function splomCaption(d: SplomData): string {
  if (d.ts.length === 0) return "Scatterplot matrix: no recorded second yet (n = 0).";
  const gaps = d.perSignal.map((p, i) => `${SPLOM_SIGNALS[i].label} ${p.gaps}`).join(", ");
  return `Scatterplot matrix over ${d.ts.length} recorded seconds; ${d.complete} have every signal. Gaps per signal: ${gaps}. Drag in any cell to select seconds everywhere.`;
}

export default function Splom({ rows, frames, version }: { rows: readonly Sample[]; frames: readonly SysFrame[]; version: number }) {
  const joined: JoinedSec[] = useMemo(() => joinSys(rows, frames), [rows, frames, version]);
  const data = useMemo(() => prepSplom(rows, joined), [rows, joined]);
  const caption = splomCaption(data);
  const sel = useSelection();
  const k = SPLOM_SIGNALS.length;
  return (
    <figure className="live-chart" aria-label="Scatterplot matrix with brushing" style={{ margin: 0 }}>
      <div style={{ display: "grid", gridTemplateColumns: `repeat(${k}, minmax(0, 1fr))`, gap: "var(--sp-1)" }}>
        {SPLOM_SIGNALS.flatMap((_ri, i) =>
          SPLOM_SIGNALS.map((ci, j) => {
            const key = `${i}-${j}`;
            if (i === j) {
              return (
                <div key={key} style={{ height: CELL_H, display: "flex", alignItems: "flex-end", padding: "var(--sp-2)", fontSize: "var(--fs-sm)", fontWeight: 600, border: "1px solid var(--line)", borderRadius: 4 }}>
                  {ci.label}
                  <span style={{ marginLeft: "var(--sp-1)", fontWeight: 400, color: "var(--muted)", fontSize: "var(--fs-xs)" }}>n {data.perSignal[i].n}</span>
                </div>
              );
            }
            if (isCostTrailPair(SPLOM_SIGNALS[i].key, SPLOM_SIGNALS[j].key)) {
              return (
                <div key={key} style={{ height: CELL_H, display: "flex", alignItems: "center", justifyContent: "center", padding: "var(--sp-2)", fontSize: "var(--fs-xs)", textAlign: "center", color: "var(--muted)", border: "1px dashed var(--line)", borderRadius: 4 }}>
                  IOPS x Kernel CPU is the CPU cost trail above
                </div>
              );
            }
            return <SplomCell key={key} id={`splom-${i}-${j}`} data={data} xi={j} yi={i} sel={sel} version={version} showX={i === k - 1} showY={j === 0} />;
          }),
        )}
      </div>
      <p className="sr-only">{caption}</p>
      <div className="cb-head">
        <figcaption style={{ fontSize: "var(--fs-sm)", marginTop: "var(--sp-2)" }}>{caption}</figcaption>
        <ChartExport
          title="Scatterplot matrix"
          rows={() => ({
            headers: [
              "Time (s)",
              ...SPLOM_SIGNALS.map((s) => (s.unit ? `${s.label} (${s.unit})` : s.label)),
            ],
            rows: rows.map((r, idx) => [
              csvCell(r.t),
              ...SPLOM_SIGNALS.map((s) => csvCell(s.get(r, joined[idx]))),
            ]),
          })}
        />
      </div>
      <div aria-hidden="true" style={{ fontSize: "var(--fs-xs)", marginTop: "var(--sp-1)", display: "flex", gap: "var(--sp-3)", alignItems: "center" }}>
        <span>Highlighted: selected seconds. Log axes for IOPS, MB/s, size, queue depth and p99. Ticks show each signal's min and max.</span>
        <button type="button" onClick={() => setSelection(null, "splom")} style={{ fontSize: "var(--fs-xs)" }}>
          Clear selection
        </button>
      </div>
    </figure>
  );
}

function SplomCell({
  id,
  data,
  xi,
  yi,
  sel,
  version,
  showX,
  showY,
}: {
  id: string;
  data: SplomData;
  xi: number;
  yi: number;
  sel: { seconds: ReadonlySet<number> | null; source: string };
  version: number;
  /** Bottom row: draw this column's x-axis min and max. */
  showX: boolean;
  /** Left column: draw this row's y-axis min and max. */
  showY: boolean;
}) {
  const [drag, setDrag] = useState<{ x0: number; y0: number; x1: number; y1: number } | null>(null);
  const start = useRef<{ x: number; y: number } | null>(null);
  const themeTick = useThemeTick();
  const xs = data.values[xi];
  const ys = data.values[yi];
  const dx = data.domain[xi];
  const dy = data.domain[yi];
  const xLog = SPLOM_SIGNALS[xi].log;
  const yLog = SPLOM_SIGNALS[yi].log;

  const { boxRef, canvasRef, size } = useCanvas2D(
    (ctx, w, h, th: LiveTheme) => {
      const { x0, y0, pw, ph } = plotRect(w, h);
      if (pw <= 0 || ph <= 0) return;
      const px = (v: number) => x0 + ((v - dx.lo) / (dx.hi - dx.lo)) * pw;
      const py = (v: number) => y0 + ph - ((v - dy.lo) / (dy.hi - dy.lo)) * ph;
      ctx.strokeStyle = th.line;
      ctx.lineWidth = 1;
      ctx.strokeRect(x0 + 0.5, y0 + 0.5, pw, ph);
      // Min and max ticks on the outer row (x) and outer column (y) only.
      ctx.font = `${fsPx("xs")}px var(--font-ui, sans-serif)`;
      ctx.fillStyle = th.muted;
      if (showY) {
        ctx.textAlign = "right";
        ctx.textBaseline = "top";
        ctx.fillText(formatNumber(rawFromDomain(dy.hi, yLog)), x0 - 3, y0);
        ctx.textBaseline = "bottom";
        ctx.fillText(formatNumber(rawFromDomain(dy.lo, yLog)), x0 - 3, y0 + ph);
      }
      if (showX) {
        ctx.textBaseline = "top";
        ctx.textAlign = "left";
        ctx.fillText(formatNumber(rawFromDomain(dx.lo, xLog)), x0, y0 + ph + 2);
        ctx.textAlign = "right";
        ctx.fillText(formatNumber(rawFromDomain(dx.hi, xLog)), x0 + pw, y0 + ph + 2);
      }
      const selected = sel.seconds;
      // Unselected first, then selected on top, so the highlight is never hidden.
      for (const pass of [false, true]) {
        for (let r = 0; r < data.ts.length; r++) {
          const x = xs[r];
          const y = ys[r];
          if (x == null || y == null) continue;
          const isSel = !!selected && selected.has(data.ts[r]);
          if (isSel !== pass) continue;
          ctx.beginPath();
          ctx.arc(px(x), py(y), isSel ? 2.8 : 1.6, 0, Math.PI * 2);
          ctx.fillStyle = isSel ? th.text : withAlpha(th.muted, selected ? 0.25 : 0.6);
          ctx.fill();
        }
      }
      if (drag) {
        const bx0 = Math.min(drag.x0, drag.x1);
        const bx1 = Math.max(drag.x0, drag.x1);
        const by0 = Math.min(drag.y0, drag.y1);
        const by1 = Math.max(drag.y0, drag.y1);
        ctx.fillStyle = withAlpha(th.read, 0.12);
        ctx.fillRect(bx0, by0, bx1 - bx0, by1 - by0);
        ctx.strokeStyle = th.read;
        ctx.strokeRect(bx0 + 0.5, by0 + 0.5, bx1 - bx0, by1 - by0);
      }
    },
    [data, xi, yi, sel, drag, themeTick, version, showX, showY],
  );

  const localXY = (e: RPointerEvent<HTMLCanvasElement>) => {
    const r = e.currentTarget.getBoundingClientRect();
    return { x: e.clientX - r.left, y: e.clientY - r.top };
  };
  const onDown = (e: RPointerEvent<HTMLCanvasElement>) => {
    const p = localXY(e);
    start.current = p;
    e.currentTarget.setPointerCapture(e.pointerId);
    setDrag({ x0: p.x, y0: p.y, x1: p.x, y1: p.y });
  };
  const onMove = (e: RPointerEvent<HTMLCanvasElement>) => {
    if (!start.current) return;
    const p = localXY(e);
    setDrag({ x0: start.current.x, y0: start.current.y, x1: p.x, y1: p.y });
  };
  const onUp = (e: RPointerEvent<HTMLCanvasElement>) => {
    const s = start.current;
    start.current = null;
    setDrag(null);
    if (!s) return;
    const p = localXY(e);
    const w = size.w || e.currentTarget.clientWidth;
    const h = size.h || e.currentTarget.clientHeight;
    if (Math.abs(p.x - s.x) < 4 && Math.abs(p.y - s.y) < 4) {
      setSelection(null, id);
      return;
    }
    const r = plotRect(w, h);
    const box = {
      x0: xToDomain(Math.min(s.x, p.x), r.x0, r.pw, dx.lo, dx.hi),
      x1: xToDomain(Math.max(s.x, p.x), r.x0, r.pw, dx.lo, dx.hi),
      y0: yToDomain(Math.max(s.y, p.y), r.y0, r.ph, dy.lo, dy.hi),
      y1: yToDomain(Math.min(s.y, p.y), r.y0, r.ph, dy.lo, dy.hi),
    };
    setSelection(brushSeconds(data.ts, xs, ys, box), id);
  };

  return (
    <div ref={boxRef} style={{ position: "relative", height: CELL_H, border: "1px solid var(--line)", borderRadius: 4 }}>
      <canvas
        ref={canvasRef}
        role="img"
        aria-label={`${SPLOM_SIGNALS[yi].label} against ${SPLOM_SIGNALS[xi].label}`}
        style={{ position: "absolute", inset: 0, touchAction: "none", cursor: "crosshair" }}
        onPointerDown={onDown}
        onPointerMove={onMove}
        onPointerUp={onUp}
        onPointerCancel={() => {
          start.current = null;
          setDrag(null);
        }}
      />
      <span style={{ position: "absolute", right: 4, top: 2, fontSize: "var(--fs-xs)", color: "var(--muted)", pointerEvents: "none" }}>
        {SPLOM_SIGNALS[xi].label} x {SPLOM_SIGNALS[yi].label}
      </span>
    </div>
  );
}
