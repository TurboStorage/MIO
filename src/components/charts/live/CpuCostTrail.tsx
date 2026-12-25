// CpuCostTrail: "CPU cost of I/O". A phase plot of every recorded second: x = IOPS (log), y = kernel CPU % of the
// whole machine. The points are joined in time order into one trail, colored from old (light) to new (dark), so the
// operator sees when kernel CPU rises with IOPS and when it stops following them (CPU becomes the limit).
// A second with no IOPS or no system frame is a gap: the trail breaks there and the gap is counted in the caption.
import { fsPx } from "../../../uiTokens";
import { useMemo } from "react";
import type { Sample } from "../../../bench";
import type { SysFrame } from "../../../types";
import { GAP_S } from "./series";
import { useCanvas2D, type LiveTheme } from "./hooks";
import { rampAt } from "./color";
import { costPoints, joinSys, summarizeCost, costCaption } from "./sysSignals";
import { setSelection, useSelection } from "./selection";
import { ChartExport } from "../../ChartExport";
import { csvCell } from "../../../export/chartRows";

const M = { l: 48, r: 14, t: 10, b: 30 };
const X_LO = 0;
const X_HI = 7;

export default function CpuCostTrail({ rows, frames, version }: { rows: readonly Sample[]; frames: readonly SysFrame[]; version: number }) {
  const joined = useMemo(() => joinSys(rows, frames), [rows, frames, version]);
  const points = useMemo(() => costPoints(rows, joined), [rows, joined]);
  const summary = useMemo(() => summarizeCost(points), [points]);
  const caption = costCaption(summary);
  const sel = useSelection();

  const { boxRef, canvasRef } = useCanvas2D(
    (ctx, w, h, th: LiveTheme) => {
      const pw = w - M.l - M.r;
      const ph = h - M.t - M.b;
      if (pw <= 0 || ph <= 0) return;
      const xOf = (iops: number) => M.l + ((Math.log10(Math.max(1, iops)) - X_LO) / (X_HI - X_LO)) * pw;
      const yOf = (k: number) => M.t + ph - (Math.max(0, Math.min(100, k)) / 100) * ph;
      ctx.font = `${fsPx("xs")}px var(--font-ui, sans-serif)`;
      // Grid: kernel CPU guides and decade lines (recessive).
      ctx.strokeStyle = th.line;
      ctx.lineWidth = 1;
      ctx.fillStyle = th.muted;
      ctx.textBaseline = "middle";
      ctx.textAlign = "right";
      for (const k of [0, 25, 50, 75, 100]) {
        ctx.beginPath();
        ctx.moveTo(M.l, yOf(k) + 0.5);
        ctx.lineTo(M.l + pw, yOf(k) + 0.5);
        ctx.stroke();
        ctx.fillText(`${k}%`, M.l - 6, yOf(k));
      }
      ctx.textAlign = "center";
      ctx.textBaseline = "top";
      for (let p = X_LO; p <= X_HI; p++) {
        const x = M.l + ((p - X_LO) / (X_HI - X_LO)) * pw;
        ctx.beginPath();
        ctx.moveTo(x + 0.5, M.t);
        ctx.lineTo(x + 0.5, M.t + ph);
        ctx.stroke();
        const tick: Record<number, string> = { 0: "1", 2: "100", 4: "10k", 6: "1M" };
        if (tick[p]) ctx.fillText(tick[p], x, M.t + ph + 6);
      }
      ctx.fillText("IOPS (log10)", M.l + pw / 2, h - 14);
      ctx.save();
      ctx.translate(12, M.t + ph / 2);
      ctx.rotate(-Math.PI / 2);
      ctx.textAlign = "center";
      ctx.fillText("kernel CPU %", 0, 0);
      ctx.restore();

      // Trail: consecutive plotted seconds, broken by a gap (a second more than GAP_S after the previous recorded one).
      const plotted = points.map((p, i) => ({ p, i })).filter(({ p }) => p.iops != null && p.kernel != null);
      const n = plotted.length;
      ctx.lineWidth = 2;
      plotted.forEach(({ p, i }, k) => {
        if (k === 0) return;
        const prev = plotted[k - 1];
        if (rows[i].t - rows[prev.i].t > GAP_S) return;
        const age = n <= 1 ? 1 : k / (n - 1);
        ctx.strokeStyle = rampAt(th.ramp, 0.15 + 0.85 * age);
        ctx.beginPath();
        ctx.moveTo(xOf(prev.p.iops as number), yOf(prev.p.kernel as number));
        ctx.lineTo(xOf(p.iops as number), yOf(p.kernel as number));
        ctx.stroke();
      });
      // Dots at each plotted second (>= 8 px hit area is the tooltip layer's job; the dot is 4 px here).
      plotted.forEach(({ p, i }, k) => {
        const age = n <= 1 ? 1 : k / (n - 1);
        ctx.fillStyle = rampAt(th.ramp, 0.15 + 0.85 * age);
        ctx.beginPath();
        ctx.arc(xOf(p.iops as number), yOf(p.kernel as number), sel.seconds?.has(rows[i].t) ? 4.5 : 2.5, 0, Math.PI * 2);
        ctx.fill();
        if (sel.seconds?.has(rows[i].t)) {
          ctx.strokeStyle = th.text;
          ctx.lineWidth = 1.5;
          ctx.stroke();
        }
      });
      // Current second.
      const cur = plotted[n - 1];
      if (cur) {
        const x = xOf(cur.p.iops as number);
        const y = yOf(cur.p.kernel as number);
        ctx.strokeStyle = th.text;
        ctx.lineWidth = 2;
        ctx.beginPath();
        ctx.arc(x, y, 6, 0, Math.PI * 2);
        ctx.stroke();
        ctx.fillStyle = th.text;
        ctx.textAlign = "left";
        ctx.textBaseline = "bottom";
        ctx.fillText("now", x + 8, y - 4);
      }
    },
    [points, sel, rows],
  );

  return (
    <figure className="live-chart" aria-label="CPU cost of I/O, phase plot" style={{ margin: 0 }}>
      <div ref={boxRef} style={{ position: "relative", height: 260, width: "100%" }}>
        <canvas ref={canvasRef} role="img" aria-label={caption} style={{ position: "absolute", inset: 0 }} />
      </div>
      <p className="sr-only">{caption}</p>
      <div className="cb-head"><figcaption style={{ fontSize: "var(--fs-sm)", marginTop: "var(--sp-1)" }}>{caption}</figcaption><ChartExport
        title="CPU cost trail"
        rows={() => ({
          headers: ["Time (s)", "IOPS", "Kernel CPU (%)", "Total CPU (%)", "CPU cost (ms/GB)"],
          rows: points.map((p) => [
            csvCell(p.t),
            csvCell(p.iops),
            csvCell(p.kernel),
            csvCell(p.cpuTotal),
            csvCell(p.msPerGb),
          ]),
        })}
      /></div>
      <div aria-hidden="true" style={{ fontSize: "var(--fs-xs)", marginTop: "var(--sp-1)" }}>
        Each dot is one recorded second. Light to dark = old to new. Kernel CPU rising steeply with IOPS means the I/O path costs CPU.{" "}
        <button type="button" onClick={() => setSelection(null, "cost")} style={{ fontSize: "var(--fs-xs)" }}>
          Clear selection
        </button>
      </div>
    </figure>
  );
}
