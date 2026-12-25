// WhoLoads: "Who loads the drive". A stacked area of the busiest processes' bytes per second over the recorded
// seconds (one band per process, fixed hue per slot), with the drive's own bytes per second as a dotted line on the
// same axis (both are bytes per second). Below, a lane of CPU % dots per process on its own 0..100 axis, so CPU and
// bytes are never on one scale.
// Honesty rules: a process not in the backend's top list in a second is not drawn in that second (its band is a gap,
// not zero); a second with no system frame is a gap column. Windows process bytes are I/O transfer counts (files,
// pipes, sockets), so they can exceed the drive's bytes; the caption says so.
import { fsPx } from "../../../uiTokens";
import { useMemo } from "react";
import type { Sample } from "../../../bench";
import type { SysFrame } from "../../../types";
import { GAP_S } from "./series";
import { useCanvas2D, useThemeTick, type LiveTheme } from "./hooks";
import { catHue } from "./categorical";
import { joinSys, topProcesses, totalBytes, summarizeWho, whoCaption, WHO_TOP } from "./sysSignals";
import { mbps } from "./series";
import { ChartExport } from "../../ChartExport";
import { csvCell } from "../../../export/chartRows";

const M = { l: 62, r: 10, t: 8, b: 22 };
/** The CPU lane: at least 80 px tall, so its dots read. */
const LANE_H = 80;
/** Own line for the lane title, between the bands' baseline and the lane (title 14 px + 10 px gap). */
const TITLE_BLOCK_H = 24;

export default function WhoLoads({ rows, frames, version }: { rows: readonly Sample[]; frames: readonly SysFrame[]; version: number }) {
  const themeTick = useThemeTick();
  const dark = typeof document === "undefined" || (document.documentElement.dataset.theme ?? "dark") !== "light";
  const joined = useMemo(() => joinSys(rows, frames), [rows, frames, version]);
  const top = useMemo(() => topProcesses(joined, WHO_TOP), [joined]);
  const summary = useMemo(() => summarizeWho(rows, joined), [rows, joined]);
  const caption = whoCaption(summary);

  const { boxRef, canvasRef } = useCanvas2D(
    (ctx, w, h, th: LiveTheme) => {
      const n = rows.length;
      const pw = w - M.l - M.r;
      const ph = h - M.t - M.b - LANE_H - TITLE_BLOCK_H;
      if (n === 0 || pw <= 0 || ph <= 0) return;
      const xOf = (j: number) => M.l + (n <= 1 ? pw / 2 : (j / (n - 1)) * pw);
      // Stack per second: the bands of listed processes, bottom up, in the order of `top` (fixed slot per process).
      const stacks = joined.map((j, k) => {
        if (!j.procs) return null;
        let acc = 0;
        return top.map((t) => {
          const p = j.procs?.find((q) => q.pid === t.pid);
          if (!p) return null;
          const b = p.r_bps + p.w_bps;
          const bottom = acc;
          acc += b;
          return { bottom, top: acc, k };
        });
      });
      let yMax = 1;
      joined.forEach((_j, k) => {
        const b = totalBytes(rows[k]);
        if (b != null) yMax = Math.max(yMax, b);
        const s = stacks[k];
        if (s) {
          const last = [...s].reverse().find((x) => x != null);
          if (last) yMax = Math.max(yMax, last.top);
        }
      });
      const yOf = (v: number) => M.t + ph - (v / yMax) * ph;
      ctx.font = `${fsPx("xs")}px var(--font-ui, sans-serif)`;
      ctx.fillStyle = th.muted;
      ctx.textAlign = "right";
      ctx.textBaseline = "middle";
      ctx.fillText(mbps(yMax), M.l - 6, M.t + 6);
      ctx.fillText("0", M.l - 6, M.t + ph);
      ctx.strokeStyle = th.line;
      ctx.beginPath();
      ctx.moveTo(M.l, M.t + ph + 0.5);
      ctx.lineTo(M.l + pw, M.t + ph + 0.5);
      ctx.stroke();

      // Bands: one polygon per process over each run of seconds where that process is listed and the frame joined.
      top.forEach((_t, slot) => {
        const hue = catHue(slot, dark);
        let run: { x: number; lo: number; hi: number }[] = [];
        const flush = () => {
          if (run.length >= 1) {
            ctx.beginPath();
            run.forEach((pt, q) => (q === 0 ? ctx.moveTo(pt.x, yOf(pt.lo)) : ctx.lineTo(pt.x, yOf(pt.lo))));
            for (let q = run.length - 1; q >= 0; q--) ctx.lineTo(run[q].x, yOf(run[q].hi));
            ctx.closePath();
            ctx.globalAlpha = 0.55;
            ctx.fillStyle = hue;
            ctx.fill();
            ctx.globalAlpha = 1;
          }
          run = [];
        };
        rows.forEach((_r, k) => {
          const s = stacks[k];
          const cell = s ? s[slot] : null;
          const gap = k > 0 && rows[k].t - rows[k - 1].t > GAP_S;
          if (!cell || gap) flush();
          if (cell) run.push({ x: xOf(k), lo: cell.bottom, hi: cell.top });
        });
        flush();
      });
      // Drive bytes per second: a dotted line on the same axis (both are bytes per second).
      ctx.setLineDash([3, 3]);
      ctx.strokeStyle = th.text;
      ctx.lineWidth = 1.5;
      ctx.beginPath();
      let pen = false;
      rows.forEach((r, k) => {
        const b = totalBytes(r);
        const gap = k > 0 && rows[k].t - rows[k - 1].t > GAP_S;
        if (b == null || gap) {
          pen = false;
          return;
        }
        if (!pen) ctx.moveTo(xOf(k), yOf(b));
        else ctx.lineTo(xOf(k), yOf(b));
        pen = true;
      });
      ctx.stroke();
      ctx.setLineDash([]);

      // CPU lane: one dot per process per second on its own 0..100 axis.
      // Title line sits just under the bands' baseline; the lane starts below it.
      const laneTop = M.t + ph + TITLE_BLOCK_H;
      ctx.strokeStyle = th.line;
      ctx.beginPath();
      ctx.moveTo(M.l, laneTop + LANE_H + 0.5);
      ctx.lineTo(M.l + pw, laneTop + LANE_H + 0.5);
      ctx.stroke();
      ctx.fillStyle = th.muted;
      ctx.textAlign = "right";
      ctx.fillText("100%", M.l - 6, laneTop + 6);
      ctx.fillText("0", M.l - 6, laneTop + LANE_H);
      top.forEach((t, slot) => {
        ctx.fillStyle = catHue(slot, dark);
        joined.forEach((j, k) => {
          const p = j.procs?.find((q) => q.pid === t.pid);
          if (!p || p.cpu_pct == null) return;
          const y = laneTop + LANE_H - (Math.min(100, Math.max(0, p.cpu_pct)) / 100) * LANE_H;
          ctx.beginPath();
          ctx.arc(xOf(k), y, 2.5, 0, Math.PI * 2);
          ctx.fill();
        });
      });
      ctx.fillStyle = th.muted;
      ctx.textAlign = "left";
      ctx.textBaseline = "top";
      ctx.fillText("CPU % of machine, per process", M.l, M.t + ph + 4);
    },
    [rows, joined, top, dark, themeTick],
  );

  return (
    <figure className="live-chart" aria-label="Who loads the drive, per process" style={{ margin: 0 }}>
      <div ref={boxRef} style={{ position: "relative", height: 320, width: "100%" }}>
        <canvas ref={canvasRef} role="img" aria-label={caption} style={{ position: "absolute", inset: 0 }} />
      </div>
      <p className="sr-only">{caption}</p>
      <div className="cb-head"><figcaption style={{ fontSize: "var(--fs-sm)", marginTop: "var(--sp-1)" }}>{caption}</figcaption><ChartExport
        title="Who loads the drive"
        rows={() => ({
          headers: [
            "Time (s)",
            "Drive total (B/s)",
            ...top.flatMap((t) => [`${t.name} (pid ${t.pid}) I/O (B/s)`, `${t.name} (pid ${t.pid}) CPU (%)`]),
          ],
          rows: rows.map((r, k) => [
            csvCell(r.t),
            csvCell(totalBytes(r)),
            ...top.flatMap((t) => {
              const p = joined[k]?.procs?.find((q) => q.pid === t.pid);
              return p ? [csvCell(p.r_bps + p.w_bps), csvCell(p.cpu_pct)] : ["", ""];
            }),
          ]),
        })}
      /></div>
      <div aria-hidden="true" style={{ fontSize: "var(--fs-xs)", marginTop: "var(--sp-1)", display: "flex", flexWrap: "wrap", gap: "var(--sp-3)" }}>
        {top.map((t, slot) => (
          <span key={t.pid} style={{ display: "inline-flex", alignItems: "center", gap: "var(--sp-1)" }}>
            <i style={{ width: 9, height: 9, borderRadius: 9, background: catHue(slot, dark), display: "inline-block" }} />
            {t.name} ({t.listedSeconds} s listed)
          </span>
        ))}
        <span>Dotted line: the drive's bytes per second</span>
      </div>
    </figure>
  );
}
