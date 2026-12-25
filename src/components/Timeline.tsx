import { fsPx } from "../uiTokens";
import { useEffect, useRef, useState } from "react";
import { api } from "../api";
import type { DriveTick } from "../types";
import { fmtRate, rgbCss, type Palette } from "../format";
import { ChartExport } from "./ChartExport";
import { csvCell } from "../export/chartRows";

const RANGES: { label: string; sec: number; step: number }[] = [
  { label: "5 min", sec: 300, step: 1 },
  { label: "1 hour", sec: 3600, step: 6 },
  { label: "24 hours", sec: 86400, step: 120 },
];

interface Props {
  pal: Palette;
  playhead: number | null;
  onScrub: (ms: number) => void;
  onLive: () => void;
  subscribeTicks: (cb: (t: [number, DriveTick[]][]) => void) => () => void;
}

export default function Timeline({ pal, playhead, onScrub, onLive, subscribeTicks }: Props) {
  const [range, setRange] = useState(0);
  const cv = useRef<HTMLCanvasElement>(null);
  const wrap = useRef<HTMLDivElement>(null);
  const live = useRef(new Map<number, DriveTick[]>());
  const hist = useRef(new Map<string, Map<number, { r: number; w: number }>>());
  const histStep = useRef(1);
  const dirty = useRef(true);
  const dragging = useRef(false);
  const ph = useRef(playhead);
  ph.current = playhead;
  const [hoverInfo, setHoverInfo] = useState<string>("");

  useEffect(() => {
    return subscribeTicks((ticks) => {
      for (const [sec, list] of ticks) live.current.set(sec, list);
      const cutoff = Date.now() / 1000 - 86400;
      if (live.current.size > 90000) for (const k of live.current.keys()) if (k < cutoff) live.current.delete(k);
      dirty.current = true;
    });
  }, [subscribeTicks]);

  useEffect(() => {
    let cancelled = false;
    const r = RANGES[range];
    const to = Math.floor(Date.now() / 1000);
    api
      .timeline(to - r.sec, to, r.step)
      .then((res) => {
        if (cancelled) return;
        const m = new Map<string, Map<number, { r: number; w: number }>>();
        for (const p of res.points) {
          if (!m.has(p.d)) m.set(p.d, new Map());
          m.get(p.d)!.set(p.t, { r: p.r, w: p.w });
        }
        hist.current = m;
        histStep.current = r.step;
        dirty.current = true;
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [range]);

  useEffect(() => {
    dirty.current = true;
  }, [playhead, pal]);

  const drawRef = useRef<() => void>(() => {});
  const binsCache = useRef<{ at: number; range: number; res: ReturnType<typeof bins> } | null>(null);

  useEffect(() => {
    let raf = 0;
    let lastDraw = 0;
    const loop = (t: number) => {
      raf = requestAnimationFrame(loop);
      if (!dirty.current && t - lastDraw < 1000) return;
      lastDraw = t;
      dirty.current = false;
      drawRef.current();
    };
    raf = requestAnimationFrame(loop);
    const ro = new ResizeObserver(() => (dirty.current = true));
    if (wrap.current) ro.observe(wrap.current);
    return () => {
      cancelAnimationFrame(raf);
      ro.disconnect();
    };
  }, []);

  function bins() {
    const r = RANGES[range];
    const step = r.step;
    const now = Math.floor(Date.now() / 1000);
    const start = now - r.sec;
    const n = Math.ceil(r.sec / step);
    const drives = new Map<string, { r: Float64Array; w: Float64Array; total: number }>();
    const get = (d: string) => {
      let v = drives.get(d);
      if (!v) {
        v = { r: new Float64Array(n), w: new Float64Array(n), total: 0 };
        drives.set(d, v);
      }
      return v;
    };
    const liveMin = live.current.size ? Math.min(...live.current.keys()) : Infinity;
    for (const [d, m] of hist.current) {
      for (const [t, v] of m) {
        if (t + histStep.current > liveMin) continue;
        const i = Math.floor((t - start) / step);
        if (i < 0 || i >= n) continue;
        const g = get(d);
        g.r[i] += v.r / step;
        g.w[i] += v.w / step;
        g.total += v.r + v.w;
      }
    }
    for (const [sec, list] of live.current) {
      const i = Math.floor((sec - start) / step);
      if (i < 0 || i >= n) continue;
      for (const x of list) {
        const g = get(x.d);
        g.r[i] += x.r / step;
        g.w[i] += x.w / step;
        g.total += x.r + x.w;
      }
    }
    const list = [...drives.entries()].sort((a, b) => b[1].total - a[1].total).slice(0, 4);
    list.sort((a, b) => a[0].localeCompare(b[0]));
    return { list, start, n, step, now };
  }

  function draw() {
    const c = cv.current;
    const w = wrap.current;
    if (!c || !w) return;
    const dpr = window.devicePixelRatio || 1;
    const W = w.clientWidth;
    const H = w.clientHeight;
    if (c.width !== Math.round(W * dpr) || c.height !== Math.round(H * dpr)) {
      c.width = Math.round(W * dpr);
      c.height = Math.round(H * dpr);
      c.style.width = W + "px";
      c.style.height = H + "px";
    }
    const g = c.getContext("2d")!;
    g.setTransform(dpr, 0, 0, dpr, 0, 0);
    g.clearRect(0, 0, W, H);
    const { list, start, n, step } = bins();
    const labelW = 34;
    const plotW = W - labelW - 6;
    const rows = Math.max(1, list.length);
    const rowH = (H - 4) / rows;
    g.font = `600 ${fsPx("xs")}px Segoe UI Variable Text, Segoe UI, system-ui`;
    if (!list.length) {
      g.fillStyle = rgbCss(pal.textDim, 0.8);
      g.fillText("Throughput appears here as the drive is used.", labelW, H / 2 + 4);
    }
    list.forEach(([d, v], ri) => {
      const top = 2 + ri * rowH;
      const mid = top + rowH / 2;
      let max = 1;
      for (let i = 0; i < n; i++) max = Math.max(max, v.r[i], v.w[i]);
      const sc = (x: number) => (Math.sqrt(x) / Math.sqrt(max)) * (rowH / 2 - 2);
      g.fillStyle = rgbCss(pal.textDim, 0.9);
      g.fillText(d, 4, mid + 4);
      g.strokeStyle = rgbCss(pal.textDim, 0.15);
      g.beginPath();
      g.moveTo(labelW, mid + 0.5);
      g.lineTo(labelW + plotW, mid + 0.5);
      g.stroke();
      const series = (arr: Float64Array, dir: number, col: typeof pal.read) => {
        const grad = g.createLinearGradient(0, mid, 0, mid + dir * (rowH / 2));
        grad.addColorStop(0, rgbCss(col, 0.15));
        grad.addColorStop(1, rgbCss(col, 0.75));
        g.fillStyle = grad;
        g.beginPath();
        g.moveTo(labelW, mid);
        for (let i = 0; i < n; i++) {
          const x = labelW + ((i + 0.5) / n) * plotW;
          g.lineTo(x, mid + dir * sc(arr[i]));
        }
        g.lineTo(labelW + plotW, mid);
        g.closePath();
        g.fill();
      };
      series(v.r, -1, pal.read);
      series(v.w, 1, pal.write);
    });
    const p = ph.current;
    if (p != null) {
      const rawX = labelW + ((p / 1000 - start) / (n * step)) * plotW;
      const x = Math.max(labelW, Math.min(labelW + plotW, rawX));
      g.strokeStyle = rgbCss(pal.accent, 0.95);
      g.lineWidth = 2;
      g.beginPath();
      g.moveTo(x, 0);
      g.lineTo(x, H);
      g.stroke();
      g.lineWidth = 1;
      g.fillStyle = rgbCss(pal.accent, 1);
      g.beginPath();
      g.arc(x, 4, 4, 0, Math.PI * 2);
      g.fill();
    }
  }
  drawRef.current = draw;

  function timeAt(clientX: number) {
    const w = wrap.current!;
    const r = w.getBoundingClientRect();
    const labelW = 34;
    const plotW = r.width - labelW - 6;
    const f = Math.max(0, Math.min(1, (clientX - r.left - labelW) / plotW));
    const rr = RANGES[range];
    const now = Date.now();
    return now - rr.sec * 1000 + f * rr.sec * 1000;
  }

  function info(clientX: number) {
    const t = timeAt(clientX);
    const nowMs = Date.now();
    if (!binsCache.current || binsCache.current.range !== range || nowMs - binsCache.current.at > 400) {
      binsCache.current = { at: nowMs, range, res: bins() };
    }
    const { list, start, step } = binsCache.current.res;
    const i = Math.floor((t / 1000 - start) / step);
    let r = 0;
    let w = 0;
    for (const [, v] of list) {
      r += v.r[i] ?? 0;
      w += v.w[i] ?? 0;
    }
    return `${new Date(t).toLocaleTimeString()} · read ${fmtRate(r)} · write ${fmtRate(w)}`;
  }

  return (
    <section className="timeline glass" aria-label="Throughput timeline">
      <header className="tl-head">
        <span className="panel-title">Timeline</span>
        <div className="seg" role="group" aria-label="Time range">
          {RANGES.map((r, i) => (
            <button key={r.label} className={i === range ? "on" : ""} onClick={() => setRange(i)}>
              {r.label}
            </button>
          ))}
        </div>
        <span className="tl-info mono">{hoverInfo || (playhead != null ? `Replaying ${new Date(playhead).toLocaleTimeString()}` : "Drag to replay")}</span>
        <button className={"live-btn" + (playhead == null ? " on" : "")} onClick={onLive} aria-pressed={playhead == null}>
          <span className="dot" /> Live
        </button>
        <ChartExport
          title="Throughput timeline"
          rows={() => {
            const { list, start, step } = bins();
            const len = list[0]?.[1].r.length ?? 0;
            const out: unknown[][] = [];
            for (let i = 0; i < len; i++) {
              const iso = new Date((start + i * step) * 1000).toISOString();
              for (const [drive, v] of list) {
                const r = v.r[i] ?? 0;
                const w = v.w[i] ?? 0;
                if (r > 0 || w > 0) {
                  out.push([iso, RANGES[range].label, drive, csvCell(r), csvCell(w)]);
                }
              }
            }
            return {
              headers: ["Timestamp (ISO)", "Range", "Drive", "Read (B/s)", "Write (B/s)"],
              rows: out,
            };
          }}
        />
      </header>
      <div
        className="tl-plot"
        ref={wrap}
        role="slider"
        aria-label="Replay position"
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={
          playhead == null
            ? 100
            : Math.round(Math.max(0, Math.min(100, ((playhead - (Date.now() - RANGES[range].sec * 1000)) / (RANGES[range].sec * 1000)) * 100)))
        }
        aria-valuetext={playhead == null ? "Live" : `Replaying ${new Date(playhead).toLocaleTimeString()}`}
        tabIndex={0}
        onKeyDown={(e) => {
          const spanMs = RANGES[range].sec * 1000;
          const stepMs = RANGES[range].sec * 10;
          const minMs = Date.now() - spanMs;
          if (e.key === "ArrowLeft") {
            e.preventDefault();
            onScrub(Math.max(minMs, (ph.current ?? Date.now()) - stepMs));
          } else if (e.key === "ArrowRight") {
            e.preventDefault();
            const next = (ph.current ?? Date.now()) + stepMs;
            if (next >= Date.now()) onLive();
            else onScrub(next);
          } else if (e.key === "End") {
            e.preventDefault();
            onLive();
          }
        }}
        onPointerDown={(e) => {
          dragging.current = true;
          (e.target as HTMLElement).setPointerCapture(e.pointerId);
          onScrub(timeAt(e.clientX));
        }}
        onPointerMove={(e) => {
          setHoverInfo(info(e.clientX));
          if (dragging.current) onScrub(timeAt(e.clientX));
        }}
        onPointerUp={() => (dragging.current = false)}
        onPointerCancel={() => (dragging.current = false)}
        onPointerLeave={() => setHoverInfo("")}
      >
        <canvas ref={cv} aria-hidden="true" />
      </div>
    </section>
  );
}
