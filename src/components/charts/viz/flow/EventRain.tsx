// EventRain: each live feed event is a falling mark. Lane (x) = drive or busiest folder; height (y) = time, so marks
// fall. Color = op (read, write); create, delete and rename are neutral shapes. Size = bytes on a log scale. Unknown-byte
// rows are outlined. Pause and scrub reach back over the last 60 s; the canvas draws only what the data supports.
import { fsPx } from "../../../../uiTokens";
import { useEffect, useMemo, useRef, useState } from "react";
import "./flow.css";
import type { FeedEv } from "../../../../types";
import { csvCell } from "../../../../export/chartRows";
import { fallY, isNeutralLane, markRadius, RAIN_SPAN_MS, rainCounts, toMarks, trimRing, visibleMarks, type LaneBy, type RainMark } from "./eventRainData";
import { ChartExport } from "../../../ChartExport";

function cssVar(el: Element, name: string, fallback: string): string {
  if (typeof document === "undefined") return fallback;
  const v = getComputedStyle(el).getPropertyValue(name).trim();
  return v || fallback;
}

/** Feed rows from one frame (or history) appended to a ring, trimmed to 2 minutes. Exported for the preview. */
export function useRainRing(feed: FeedEv[], now: number, by: LaneBy) {
  const ringRef = useRef<RainMark[]>([]);
  const byRef = useRef<LaneBy>(by);
  const [version, setVersion] = useState(0);
  useEffect(() => {
    // Lanes are fixed when a mark is stored, so changing the lane mode starts a new ring rather than mixing lanes.
    if (byRef.current !== by) {
      byRef.current = by;
      ringRef.current = [];
    }
    if (feed.length === 0) {
      ringRef.current = trimRing(ringRef.current, now);
      return;
    }
    ringRef.current = trimRing([...ringRef.current, ...toMarks(feed, by)], now);
    setVersion((v) => v + 1);
  }, [feed, now, by]);
  return { marks: ringRef.current, version };
}

export function EventRain({ feed, now, by = "drive" }: { feed: FeedEv[]; now: number; by?: LaneBy }) {
  const [laneBy, setLaneBy] = useState<LaneBy>(by);
  const [frozenAt, setFrozenAt] = useState<number | null>(null);
  const [back, setBack] = useState(0);
  const { marks, version } = useRainRing(feed, now, laneBy);
  const endT = (frozenAt ?? now) - back;
  const shown = useMemo(() => visibleMarks(marks, endT), [marks, endT, version]);
  const counts = rainCounts(shown);
  const lanes = useMemo(() => [...new Set(shown.map((m) => m.lane))].sort(), [shown]);

  const canvasRef = useRef<HTMLCanvasElement>(null);
  const boxRef = useRef<HTMLDivElement>(null);
  const visible = useRef(true);
  const drawRef = useRef<() => void>(() => {});
  drawRef.current = () => {
    const c = canvasRef.current;
    const box = boxRef.current;
    if (!c || !box) return;
    const dpr = window.devicePixelRatio || 1;
    const w = box.clientWidth;
    const h = box.clientHeight;
    if (c.width !== Math.round(w * dpr) || c.height !== Math.round(h * dpr)) {
      c.width = Math.round(w * dpr);
      c.height = Math.round(h * dpr);
    }
    const ctx = c.getContext("2d");
    if (!ctx) return;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, w, h);
    const read = cssVar(c, "--read", "#38e0f8");
    const write = cssVar(c, "--write", "#fcc83c");
    const muted = cssVar(c, "--muted", "#b0b8c8");
    const ink = cssVar(c, "--text", "#f8fafc");
    const LEFT = 46;
    const TOP = 28;
    const BOT = 10;
    const plotW = Math.max(1, w - LEFT);
    const plotH = Math.max(1, h - TOP - BOT);
    const laneW = lanes.length ? plotW / lanes.length : plotW;
    ctx.font = `${fsPx("xs")}px system-ui, sans-serif`;
    // Horizontal time gridlines and Y-axis tick labels.
    [0, 15, 30, 45, 60].forEach((sec) => {
      const y = TOP + (sec / (RAIN_SPAN_MS / 1000)) * plotH;
      ctx.strokeStyle = muted;
      ctx.globalAlpha = 0.22;
      ctx.lineWidth = 1;
      ctx.beginPath();
      ctx.moveTo(LEFT, y);
      ctx.lineTo(w, y);
      ctx.stroke();
      ctx.globalAlpha = 1;
      ctx.fillStyle = muted;
      ctx.textAlign = "right";
      ctx.fillText(sec === 0 ? "now" : `-${sec}s`, LEFT - 6, y + 3);
    });
    ctx.textAlign = "left";
    ctx.font = `${fsPx("sm")}px system-ui, sans-serif`;
    ctx.strokeStyle = muted;
    ctx.lineWidth = 1;
    lanes.forEach((lane, i) => {
      const x0 = LEFT + i * laneW;
      ctx.globalAlpha = 0.35;
      ctx.beginPath();
      ctx.moveTo(x0, 0);
      ctx.lineTo(x0, h);
      ctx.stroke();
      ctx.globalAlpha = 1;
      ctx.fillStyle = isNeutralLane(lane) ? muted : ink;
      const maxChars = Math.max(4, Math.floor((laneW - 10) / 7));
      ctx.fillText(lane.length > maxChars ? `${lane.slice(0, maxChars - 1)}…` : lane, x0 + 6, 17);
    });
    ctx.strokeStyle = muted;
    ctx.globalAlpha = 0.4;
    ctx.beginPath();
    ctx.moveTo(LEFT, TOP);
    ctx.lineTo(w, TOP);
    ctx.stroke();
    ctx.globalAlpha = 1;
    shown.forEach((m) => {
      const li = lanes.indexOf(m.lane);
      if (li < 0) return;
      const jitter = ((Math.floor(m.t) * 7919) % 100) / 100 - 0.5;
      const x = LEFT + li * laneW + laneW / 2 + jitter * laneW * 0.6;
      const y = TOP + fallY(m.t, endT) * plotH;
      const r = markRadius(m.bytes);
      const color = isNeutralLane(m.lane) ? muted : m.op === "read" ? read : m.op === "write" ? write : muted;
      ctx.beginPath();
      if (m.op === "create") ctx.rect(x - r, y - r, 2 * r, 2 * r);
      else if (m.op === "rename") {
        ctx.moveTo(x, y - r);
        ctx.lineTo(x + r, y);
        ctx.lineTo(x, y + r);
        ctx.lineTo(x - r, y);
        ctx.closePath();
      } else if (m.op === "delete") {
        ctx.moveTo(x - r, y - r);
        ctx.lineTo(x + r, y + r);
        ctx.moveTo(x + r, y - r);
        ctx.lineTo(x - r, y + r);
      } else ctx.arc(x, y, r, 0, Math.PI * 2);
      if (m.unknown) {
        ctx.strokeStyle = color;
        ctx.lineWidth = 1.2;
        ctx.stroke();
      } else if (m.op === "delete") {
        ctx.strokeStyle = color;
        ctx.lineWidth = 1.5;
        ctx.stroke();
      } else {
        ctx.fillStyle = color;
        ctx.fill();
      }
    });
  };

  useEffect(() => {
    let raf = 0;
    const loop = () => {
      if (visible.current) drawRef.current();
      raf = requestAnimationFrame(loop);
    };
    raf = requestAnimationFrame(loop);
    const io = new IntersectionObserver(([e]) => {
      visible.current = e.isIntersecting;
    });
    if (boxRef.current) io.observe(boxRef.current);
    return () => {
      cancelAnimationFrame(raf);
      io.disconnect();
    };
  }, []);

  const takeaway = counts.unknown > 0
    ? `${counts.unknown} rows have unknown bytes (outlined); ${counts.measured} have measured bytes`
    : `${counts.measured} rows with measured bytes in the last ${RAIN_SPAN_MS / 1000} s`;

  return (
    <figure className="viz-flow-fig" aria-label="File event rain">
      <div className="cb-head">
        <figcaption className="viz-flow-cap">
          <strong>Event rain</strong> <span className="viz-flow-unit">lanes = {laneBy}; Y axis = time ago; radius = log bytes</span>
          <p className="viz-flow-take">{takeaway}</p>
        </figcaption>
        <ChartExport
          title={`Event rain (${laneBy})`}
          rows={() => ({
            headers: ["Timestamp (ISO)", "Lane mode", "Lane", "Operation", "Bytes (B)", "Unknown bytes", "Scrub back (s)"],
            rows: shown.map((m) => [
              new Date(m.t).toISOString(),
              laneBy,
              m.lane,
              m.op,
              csvCell(m.unknown ? null : m.bytes),
              m.unknown ? "true" : "false",
              Math.round(back / 1000),
            ]),
          })}
        />
      </div>
      <ul className="viz-flow-legend" aria-label="Event rain legend">
        <li><i style={{ background: "var(--read)", borderRadius: "50%" }} />Read</li>
        <li><i style={{ background: "var(--write)", borderRadius: "50%" }} />Write</li>
        <li><i style={{ background: "var(--muted)" }} />Create (square) / Rename (diamond) / Delete (X)</li>
        <li><i style={{ border: "1.5px solid var(--muted)", background: "transparent", borderRadius: "50%" }} />Unknown bytes (outlined)</li>
      </ul>
      <div className="viz-flow-controls">
        <button type="button" className="btn" aria-pressed={laneBy === "drive"} onClick={() => setLaneBy("drive")}>By drive</button>
        <button type="button" className="btn" aria-pressed={laneBy === "folder"} onClick={() => setLaneBy("folder")}>By folder</button>
        <button
          type="button"
          className="btn"
          onClick={() => {
            if (frozenAt == null) setFrozenAt(now);
            else {
              setFrozenAt(null);
              setBack(0);
            }
          }}
        >
          {frozenAt == null ? "Pause" : "Live"}
        </button>
        <label>
          Scrub back {Math.round(back / 1000)} s
          <input
            type="range"
            min={0}
            max={RAIN_SPAN_MS}
            step={500}
            value={back}
            onChange={(e) => {
              const v = Number(e.target.value);
              setBack(v);
              if (frozenAt == null && v > 0) setFrozenAt(now);
            }}
          />
        </label>
      </div>
      <div ref={boxRef} className="viz-flow-box viz-flow-rain" role="img" aria-label={`Event rain, ${shown.length} marks in window`}>
        <canvas ref={canvasRef} style={{ width: "100%", height: "100%", display: "block" }} />
      </div>
      <p className="viz-flow-note">n = {shown.length} rows in the window ({counts.measured} measured, {counts.unknown} unknown bytes, {counts.noBytes} with no byte count).</p>
    </figure>
  );
}
