// SizeTimeHeat: 2D heat strip, time (columns) x request size (log rows, 512 B to 16 MB), colored by bytes moved. Each
// size row has a read half (--read) and a write half (--write); the darker the cell, the more bytes. A column whose
// size was not recorded is a gap (no fill). See heatData.ts for why one size per second is all the data there is.
import { fsPx } from "../../../uiTokens";
import { useMemo } from "react";
import type { Sample } from "../../../bench";
import { clockLabel, mbps, recentRows, sizeLabel } from "./series";
import { HEAT_BINS, binBytes, prepSizeHeat, type SizeHeatData } from "./heatData";
import { useCanvas2D } from "./hooks";
import { useSelection } from "./selection";
import { withAlpha } from "./color";
import { ChartExport } from "../../ChartExport";
import { csvCell } from "../../../export/chartRows";

const M = { l: 62, r: 8, t: 6, b: 20 };

/** Screen-reader summary of the strip. */
export function summarizeHeat(d: SizeHeatData): string {
  if (!d.cells.length) return "Size by time: no recorded second with bytes moved and a size yet.";
  const top = d.cells.reduce((a, b) => (b.bytes > a.bytes ? b : a));
  const dirTxt = top.dir === "r" ? "reads" : "writes";
  return (
    `Size by time over ${d.cols.length} recorded seconds, ${d.validCount} with a size. Largest bytes: ${mbps(top.bytes)} of ${dirTxt} ` +
    `at about ${sizeLabel(binBytes(top.bin))} requests (second ${Math.round(d.cols[top.col].t)}). Gaps are seconds without a size.`
  );
}

/** One-line caption: the size row that moved the most bytes, read and write. */
export function heatCaption(d: SizeHeatData): string | null {
  if (!d.cells.length) return null;
  const byBin = new Map<number, number>();
  for (const c of d.cells) byBin.set(c.bin, (byBin.get(c.bin) ?? 0) + c.bytes);
  let best = -1;
  let bestBytes = 0;
  for (const [b, v] of byBin) if (v > bestBytes) [best, bestBytes] = [b, v];
  return `Most bytes moved at about ${sizeLabel(binBytes(best))} requests (${mbps(bestBytes)} summed over the window)`;
}

export default function SizeTimeHeat({ rows, version }: { rows: readonly Sample[]; version: number }) {
  const data = useMemo(() => prepSizeHeat(recentRows(rows)), [rows, version]);
  const summary = useMemo(() => summarizeHeat(data), [data]);
  const caption = useMemo(() => heatCaption(data), [data]);
  const sel = useSelection();
  const { boxRef, canvasRef } = useCanvas2D(
    (ctx, w, h, th) => {
      const pw = w - M.l - M.r;
      const ph = h - M.t - M.b;
      const n = data.cols.length;
      if (n === 0 || pw <= 0 || ph <= 0) return;
      const cw = pw / Math.max(1, n);
      const rowH = ph / HEAT_BINS;
      // Size rows, labelled every other row so the labels fit.
      ctx.font = `${fsPx("xs")}px var(--font-ui, sans-serif)`;
      ctx.textBaseline = "middle";
      for (let i = 0; i < HEAT_BINS; i++) {
        const y = M.t + (HEAT_BINS - 1 - i) * rowH;
        if (i % 2 === 0) {
          ctx.fillStyle = th.muted;
          ctx.textAlign = "right";
          ctx.fillText(sizeLabel(binBytes(i)), M.l - 6, y + rowH / 2);
        }
      }
      // Cells: read in the upper half of the row, write in the lower half.
      for (const c of data.cells) {
        const x = M.l + c.col * cw;
        const yRow = M.t + (HEAT_BINS - 1 - c.bin) * rowH;
        const half = rowH / 2;
        const y = c.dir === "r" ? yRow : yRow + half;
        ctx.fillStyle = withAlpha(c.dir === "r" ? th.read : th.write, 0.12 + 0.88 * c.norm);
        ctx.fillRect(x, y, Math.max(1, cw), Math.max(1, half - 0.5));
      }
      // Selected seconds (brushed in the scatterplot matrix): an outline column across the strip.
      if (sel.seconds) {
        data.cols.forEach((col, j) => {
          if (!sel.seconds?.has(col.t)) return;
          ctx.strokeStyle = th.text;
          ctx.lineWidth = 1;
          ctx.strokeRect(M.l + j * cw + 0.5, M.t + 0.5, Math.max(1, cw) - 1, ph - 1);
        });
      }
      // Gaps: a thin muted tick on the time axis where a second has no size.
      ctx.fillStyle = th.muted;
      data.cols.forEach((col, j) => {
        if (!col.valid) ctx.fillRect(M.l + j * cw, M.t + ph + 2, Math.max(1, cw), 2);
      });
      // Time axis: first and last second.
      ctx.textAlign = "left";
      ctx.fillStyle = th.muted;
      ctx.fillText(clockLabel(data.cols[0].t), M.l, h - 8);
      ctx.textAlign = "right";
      ctx.fillText(clockLabel(data.cols[n - 1].t), w - M.r, h - 8);
    },
    [data, sel],
  );
  return (
    <figure className="live-chart" aria-label="Size by time heat strip" style={{ margin: 0 }}>
      <div ref={boxRef} style={{ position: "relative", height: 240, width: "100%" }}>
        <canvas ref={canvasRef} role="img" aria-label={summary} style={{ position: "absolute", inset: 0 }} />
      </div>
      <p className="sr-only">{summary}</p>
      {caption && <div className="cb-head"><figcaption style={{ fontSize: "var(--fs-sm)", marginTop: "var(--sp-1)" }}>{caption}</figcaption><ChartExport
        title="Size by time heat strip"
        rows={() => ({
          headers: ["Time (s)", "Request size (B)", "Direction", "Bytes (B)"],
          rows: data.cells.map((c) => [
            csvCell(data.cols[c.col]?.t),
            binBytes(c.bin),
            c.dir === "r" ? "read" : "write",
            csvCell(c.bytes),
          ]),
        })}
      /></div>}
      <div aria-hidden="true" style={{ fontSize: "var(--fs-xs)", marginTop: "var(--sp-1)" }}>
        Upper half of each row: reads (--read). Lower half: writes (--write). Darker = more bytes (log scale).
      </div>
    </figure>
  );
}
