// RwStream: live mirrored stream of read bytes (above the baseline, --read) and write bytes (below, --write) per
// second, with the sequential share (seq_pct) as a band along the bottom. A second with an invalid byte count breaks
// the stream there; a direction with no operations is drawn as a measured zero.
import { fsPx } from "../../../uiTokens";
import { useMemo } from "react";
import type { Sample } from "../../../bench";
import { clockLabel, mbps, recentRows, sizeLabel } from "./series";
import { prepStream, type StreamData } from "./streamData";
import { useCanvas2D } from "./hooks";
import { useSelection } from "./selection";
import { withAlpha } from "./color";
import { ChartExport } from "../../ChartExport";
import { csvCell } from "../../../export/chartRows";

const M = { l: 62, r: 10, t: 8, b: 24 };
const SEQ_BAND = 10;

export function summarizeStream(d: StreamData): string {
  const last = [...d.cols].reverse().find((c) => c.r != null && c.w != null);
  if (!last) return "Read and write stream: no recorded second with byte counts yet.";
  return (
    `Read and write bytes over ${d.cols.length} recorded seconds: reads ${sizeLabel(d.readBytes)}, writes ${sizeLabel(d.writeBytes)}. ` +
    `Latest second: read ${mbps(last.r as number)}, write ${mbps(last.w as number)}` +
    (last.seq != null ? `, sequential ${Math.round(last.seq)}%.` : ", sequential share not recorded.")
  );
}

/** One-line caption: which direction moved more bytes over the window, and the sequential share now. */
export function streamCaption(d: StreamData): string | null {
  if (d.readBytes + d.writeBytes <= 0) return null;
  const more = d.readBytes >= d.writeBytes ? "Reads" : "Writes";
  const share = d.readBytes + d.writeBytes > 0 ? Math.round((100 * Math.max(d.readBytes, d.writeBytes)) / (d.readBytes + d.writeBytes)) : 0;
  const seqs = d.cols.filter((c) => c.seq != null);
  const seqNow = seqs.length ? Math.round(seqs[seqs.length - 1].seq as number) : null;
  return `${more} moved ${share}% of the bytes${seqNow != null ? `; sequential share now ${seqNow}%` : ""}`;
}

export default function RwStream({ rows, version }: { rows: readonly Sample[]; version: number }) {
  const data = useMemo(() => prepStream(recentRows(rows)), [rows, version]);
  const summary = useMemo(() => summarizeStream(data), [data]);
  const caption = useMemo(() => streamCaption(data), [data]);
  const sel = useSelection();
  const { boxRef, canvasRef } = useCanvas2D(
    (ctx, w, h, th) => {
      const n = data.cols.length;
      const pw = w - M.l - M.r;
      const ph = h - M.t - M.b - SEQ_BAND - 4;
      if (n === 0 || pw <= 0 || ph <= 0) return;
      const mid = M.t + ph / 2;
      const half = ph / 2 - 2;
      const xOf = (j: number) => M.l + (n <= 1 ? pw / 2 : (j / (n - 1)) * pw);
      ctx.font = `${fsPx("xs")}px var(--font-ui, sans-serif)`;
      ctx.fillStyle = th.muted;
      ctx.textAlign = "right";
      ctx.textBaseline = "middle";
      ctx.fillText(mbps(data.maxBps), M.l - 6, M.t + 6);
      ctx.fillText("0", M.l - 6, mid);
      ctx.fillText(mbps(data.maxBps), M.l - 6, M.t + ph - 6);
      // Baseline hairline.
      ctx.strokeStyle = th.line;
      ctx.lineWidth = 1;
      ctx.beginPath();
      ctx.moveTo(M.l, mid + 0.5);
      ctx.lineTo(M.l + pw, mid + 0.5);
      ctx.stroke();
      // Selected seconds (brushed in the scatterplot matrix): a band behind the stream, same seconds as the other charts.
      if (sel.seconds) {
        const cwS = pw / Math.max(1, n);
        data.cols.forEach((c, j) => {
          if (!sel.seconds?.has(c.t)) return;
          ctx.fillStyle = withAlpha(th.text, 0.14);
          ctx.fillRect(M.l + j * cwS - cwS / 2, M.t, Math.max(1, cwS), ph);
        });
      }
      // Runs of consecutive drawn seconds (a gap or a missing byte count ends a run).
      let run: number[] = [];
      const flush = () => {
        if (run.length < 1) return;
        for (const dir of ["r", "w"] as const) {
          const sign = dir === "r" ? -1 : 1;
          ctx.beginPath();
          run.forEach((j, k) => {
            const c = data.cols[j];
            const v = dir === "r" ? (c.r as number) : (c.w as number);
            const y = mid + sign * (v / Math.max(1, data.maxBps)) * half;
            if (k === 0) ctx.moveTo(xOf(j), mid);
            ctx.lineTo(xOf(j), y);
          });
          for (let k = run.length - 1; k >= 0; k--) ctx.lineTo(xOf(run[k]), mid);
          ctx.closePath();
          ctx.fillStyle = withAlpha(dir === "r" ? th.read : th.write, 0.28);
          ctx.fill();
          ctx.strokeStyle = dir === "r" ? th.read : th.write;
          ctx.lineWidth = 2;
          ctx.beginPath();
          run.forEach((j, k) => {
            const c = data.cols[j];
            const v = dir === "r" ? (c.r as number) : (c.w as number);
            const y = mid + sign * (v / Math.max(1, data.maxBps)) * half;
            if (k === 0) ctx.moveTo(xOf(j), y);
            else ctx.lineTo(xOf(j), y);
          });
          ctx.stroke();
        }
        run = [];
      };
      data.cols.forEach((c, j) => {
        if (c.r == null || c.w == null || c.breakBefore) flush();
        if (c.r != null && c.w != null) run.push(j);
      });
      flush();
      // Sequential band along the bottom: one cell per second, opacity = seq_pct.
      const yb = M.t + ph + 4;
      const cw = pw / Math.max(1, n);
      data.cols.forEach((c, j) => {
        if (c.seq == null) return;
        ctx.fillStyle = withAlpha(th.muted, 0.12 + 0.75 * (c.seq / 100));
        ctx.fillRect(M.l + j * cw, yb, Math.max(1, cw), SEQ_BAND);
      });
      ctx.fillStyle = th.muted;
      ctx.textAlign = "left";
      ctx.fillText("sequential share", M.l, yb + SEQ_BAND + 9);
      ctx.textAlign = "right";
      ctx.fillText(clockLabel(data.cols[n - 1].t), w - M.r, yb + SEQ_BAND + 9);
    },
    [data, sel],
  );
  return (
    <figure className="live-chart" aria-label="Read and write stream" style={{ margin: 0 }}>
      <div ref={boxRef} style={{ position: "relative", height: 240, width: "100%" }}>
        <canvas ref={canvasRef} role="img" aria-label={summary} style={{ position: "absolute", inset: 0 }} />
      </div>
      <p className="sr-only">{summary}</p>
      {caption && <div className="cb-head"><figcaption style={{ fontSize: "var(--fs-sm)", marginTop: "var(--sp-1)" }}>{caption}</figcaption><ChartExport
        title="Read and write stream"
        rows={() => ({
          headers: ["Time (s)", "Read (B/s)", "Write (B/s)", "Sequential share (%)"],
          rows: data.cols.map((c) => [csvCell(c.t), csvCell(c.r), csvCell(c.w), csvCell(c.seq)]),
        })}
      /></div>}
      <div aria-hidden="true" style={{ fontSize: "var(--fs-xs)", marginTop: "var(--sp-1)" }}>
        Reads above the line (--read), writes below (--write), same scale. Bottom band: sequential share (darker = more sequential).
      </div>
    </figure>
  );
}
