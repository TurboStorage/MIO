// Canvas time-series chart for the per-second views: min/max envelope + mean line per series, a second y axis,
// nulls drawn as gaps, zones, level-change markers and an optional top axis (e.g. GB written). Wheel zooms and drag
// pans the time axis; after a zoom or pan settles, `onWindow(from, to, maxPoints)` asks the parent for that window
// at the canvas width, so a zoomed view shows full detail. The canvas sits in a `.no-drag-scroll` wrapper (the
// app-wide hscroll handler leaves it alone); nothing here scrolls sideways.
import { fsPx } from "../../uiTokens";
import { useEffect, useMemo, useRef, useState } from "react";
import { niceTicks, panWindow, runsOf, zoomWindow, type Num, type Zone } from "../../charts/perSecond";
import "./perSecond.css";

export interface ChartSeries {
  name: string;
  color: string;
  mean: Num[];
  min?: Num[];
  max?: Num[];
  axis?: "left" | "right";
}
export interface ChartMarker {
  t_s: number;
  label: string;
  color?: string;
}
export interface SeriesChartProps {
  t_s: number[];
  series: ChartSeries[];
  leftLabel: string;
  rightLabel?: string;
  /** Labels along the top for a time (e.g. GB written at that second); null = no label there. */
  topLabel?: string;
  topAt?: (t: number) => string | null;
  zones?: Zone[];
  markers?: ChartMarker[];
  /** Shown across the plot when there is nothing to draw (e.g. "WA not available (OCP C0h not advertised)"). */
  gapLabel?: string | null;
  /** Whole series range in seconds (zoom and pan stay inside it). */
  range: [number, number];
  onWindow?: (fromS: number, toS: number, maxPoints: number) => void;
  height?: number;
  fmtLeft?: (v: number) => string;
  fmtRight?: (v: number) => string;
}

const PAD = { l: 58, r: 58, t: 26, b: 28 };
const css = (name: string, fb: string) => {
  if (typeof window === "undefined") return fb;
  const v = getComputedStyle(document.documentElement).getPropertyValue(name).trim();
  return v || fb;
};
const fmtDefault = (v: number) => (Math.abs(v) >= 100 ? Math.round(v).toLocaleString() : (+v.toPrecision(3)).toString());

function extent(series: ChartSeries[], axis: "left" | "right"): [number, number] | null {
  let lo = Infinity, hi = -Infinity;
  for (const s of series) {
    if ((s.axis ?? "left") !== axis) continue;
    for (const arr of [s.mean, s.min, s.max])
      for (const v of arr ?? []) if (v !== null && Number.isFinite(v)) { lo = Math.min(lo, v); hi = Math.max(hi, v); }
  }
  if (!(hi >= lo)) return null;
  if (axis === "left") lo = Math.min(0, lo);
  if (hi === lo) hi = lo + 1;
  return [lo, hi + (hi - lo) * 0.06];
}

export default function SeriesChart(p: SeriesChartProps) {
  const wrap = useRef<HTMLDivElement>(null);
  const canvas = useRef<HTMLCanvasElement>(null);
  const [width, setWidth] = useState(600);
  const [win, setWin] = useState<[number, number]>(p.range);
  const [hover, setHover] = useState<{ x: number; i: number } | null>(null);
  const drag = useRef<{ x: number; win: [number, number] } | null>(null);
  const height = p.height ?? 300;

  // A new range (another file) resets the window.
  useEffect(() => setWin(p.range), [p.range[0], p.range[1]]);

  useEffect(() => {
    const el = wrap.current;
    if (!el) return;
    const ro = new ResizeObserver(() => setWidth(Math.max(200, Math.floor(el.clientWidth))));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  // Ask for the window at the canvas width once a zoom/pan settles.
  const onWindow = p.onWindow;
  useEffect(() => {
    if (!onWindow) return;
    const id = setTimeout(() => onWindow(win[0], win[1], Math.max(50, width - PAD.l - PAD.r)), 180);
    return () => clearTimeout(id);
  }, [win[0], win[1], width, onWindow]);

  const yl = useMemo(() => extent(p.series, "left"), [p.series]);
  const yr = useMemo(() => extent(p.series, "right"), [p.series]);
  const plotW = width - PAD.l - PAD.r;
  const plotH = height - PAD.t - PAD.b;
  const xOf = (t: number) => PAD.l + ((t - win[0]) / (win[1] - win[0] || 1)) * plotW;
  const tOf = (x: number) => win[0] + ((x - PAD.l) / plotW) * (win[1] - win[0]);

  useEffect(() => {
    const c = canvas.current;
    if (!c) return;
    const dpr = window.devicePixelRatio || 1;
    c.width = Math.floor(width * dpr);
    c.height = Math.floor(height * dpr);
    const g = c.getContext("2d");
    if (!g) return;
    g.setTransform(dpr, 0, 0, dpr, 0, 0);
    g.clearRect(0, 0, width, height);
    const muted = css("--muted", "#9aa1b5"), line = css("--line", "rgba(255,255,255,0.12)"), text = css("--text", "#f1f3f8");
    g.font = `${fsPx("xs")}px ` + css("--font-ui", "system-ui");
    const yOf = (v: number, ax: [number, number]) => PAD.t + plotH - ((v - ax[0]) / (ax[1] - ax[0])) * plotH;

    // zones
    (p.zones ?? []).forEach((z, k) => {
      const a = Math.max(PAD.l, xOf(z.start_s)), b = Math.min(PAD.l + plotW, xOf(z.end_s));
      if (b <= a) return;
      g.fillStyle = k % 2 ? "rgba(140,178,210,0.07)" : "rgba(227,180,90,0.06)";
      g.fillRect(a, PAD.t, b - a, plotH);
      g.fillStyle = muted;
      g.textAlign = "left";
      if (b - a > 40) g.fillText(z.label, a + 4, PAD.t + plotH - 6, b - a - 8);
    });

    // grid + axes
    g.strokeStyle = line;
    g.lineWidth = 1;
    g.fillStyle = muted;
    if (yl) {
      g.textAlign = "right";
      for (const v of niceTicks(yl[0], yl[1], 5)) {
        const y = yOf(v, yl);
        g.beginPath(); g.moveTo(PAD.l, y); g.lineTo(PAD.l + plotW, y); g.stroke();
        g.fillText((p.fmtLeft ?? fmtDefault)(v), PAD.l - 6, y + 4);
      }
    }
    if (yr) {
      g.textAlign = "left";
      for (const v of niceTicks(yr[0], yr[1], 5)) g.fillText((p.fmtRight ?? fmtDefault)(v), PAD.l + plotW + 6, yOf(v, yr) + 4);
    }
    g.textAlign = "center";
    for (const t of niceTicks(win[0], win[1], Math.max(2, Math.floor(plotW / 90)))) {
      const x = xOf(t);
      g.fillText(`${+t.toPrecision(6)} s`, x, PAD.t + plotH + 16);
      if (p.topAt) {
        const s = p.topAt(t);
        if (s) g.fillText(s, x, PAD.t - 8);
      }
    }
    g.save();
    g.translate(12, PAD.t + plotH / 2); g.rotate(-Math.PI / 2); g.fillText(p.leftLabel, 0, 0);
    g.restore();
    if (p.rightLabel && yr) {
      g.save();
      g.translate(width - 10, PAD.t + plotH / 2); g.rotate(Math.PI / 2); g.fillText(p.rightLabel, 0, 0);
      g.restore();
    }
    if (p.topLabel && p.topAt) { g.textAlign = "left"; g.fillText(p.topLabel, PAD.l, 11); }

    // series
    g.save();
    g.beginPath(); g.rect(PAD.l, PAD.t, plotW, plotH); g.clip();
    for (const s of p.series) {
      const ax = (s.axis ?? "left") === "left" ? yl : yr;
      if (!ax) continue;
      if (s.min && s.max) {
        g.fillStyle = s.color; g.globalAlpha = 0.18;
        const env: Num[] = s.min.map((v, i) => (v === null || s.max![i] === null ? null : v));
        for (const [a, b] of runsOf(env)) {
          g.beginPath();
          for (let i = a; i <= b; i++) g.lineTo(xOf(p.t_s[i]), yOf(s.max[i] as number, ax));
          for (let i = b; i >= a; i--) g.lineTo(xOf(p.t_s[i]), yOf(s.min[i] as number, ax));
          g.closePath(); g.fill();
        }
        g.globalAlpha = 1;
      }
      g.strokeStyle = s.color; g.lineWidth = 1.6;
      for (const [a, b] of runsOf(s.mean)) {
        g.beginPath();
        if (a === b) { g.arc(xOf(p.t_s[a]), yOf(s.mean[a] as number, ax), 2, 0, Math.PI * 2); g.fillStyle = s.color; g.fill(); continue; }
        for (let i = a; i <= b; i++) g.lineTo(xOf(p.t_s[i]), yOf(s.mean[i] as number, ax));
        g.stroke();
      }
    }
    // markers
    for (const m of p.markers ?? []) {
      const x = xOf(m.t_s);
      if (x < PAD.l || x > PAD.l + plotW) continue;
      g.strokeStyle = m.color ?? "#e11d48"; g.setLineDash([4, 3]);
      g.beginPath(); g.moveTo(x, PAD.t); g.lineTo(x, PAD.t + plotH); g.stroke();
      g.setLineDash([]);
      g.fillStyle = text; g.textAlign = x > PAD.l + plotW * 0.7 ? "right" : "left";
      g.fillText(m.label, x + (g.textAlign === "right" ? -4 : 4), PAD.t + 12);
    }
    g.restore();
    if (p.gapLabel) {
      g.fillStyle = muted; g.textAlign = "center";
      g.font = `${fsPx("base")}px ` + css("--font-ui", "system-ui");
      g.fillText(p.gapLabel, PAD.l + plotW / 2, PAD.t + plotH / 2);
    }
    if (hover) {
      g.strokeStyle = muted; g.beginPath(); g.moveTo(hover.x, PAD.t); g.lineTo(hover.x, PAD.t + plotH); g.stroke();
    }
  }, [p, width, height, win, hover, yl, yr]);

  const nearest = (t: number) => {
    let best = -1, bd = Infinity;
    p.t_s.forEach((v, i) => { const d = Math.abs(v - t); if (d < bd) { bd = d; best = i; } });
    return best;
  };
  // Native non-passive wheel listener so the page does not scroll while zooming.
  const wheelRef = useRef<(e: WheelEvent) => void>(() => {});
  wheelRef.current = (e: WheelEvent) => {
    e.preventDefault();
    const rect = canvas.current!.getBoundingClientRect();
    const at = tOf(e.clientX - rect.left);
    setWin((w) => zoomWindow(w, at, e.deltaY > 0 ? 1.25 : 0.8, p.range[0], p.range[1], Math.max(0.2, (p.range[1] - p.range[0]) / 1e5)));
  };
  useEffect(() => {
    const c = canvas.current;
    if (!c) return;
    const h = (e: WheelEvent) => wheelRef.current(e);
    c.addEventListener("wheel", h, { passive: false });
    return () => c.removeEventListener("wheel", h);
  }, []);
  const onDown = (e: React.PointerEvent) => {
    drag.current = { x: e.clientX, win };
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
  };
  const onMove = (e: React.PointerEvent) => {
    const rect = (e.currentTarget as HTMLElement).getBoundingClientRect();
    if (drag.current) {
      const dt = -((e.clientX - drag.current.x) / plotW) * (drag.current.win[1] - drag.current.win[0]);
      setWin(panWindow(drag.current.win, dt, p.range[0], p.range[1]));
      return;
    }
    const x = e.clientX - rect.left;
    if (x < PAD.l || x > PAD.l + plotW) return setHover(null);
    setHover({ x, i: nearest(tOf(x)) });
  };
  const hi = hover?.i ?? -1;
  const zoomed = win[0] > p.range[0] || win[1] < p.range[1];

  return (
    <div className="ps-chart">
      <div className="ps-legend">
        {p.series.map((s) => (
          <span key={s.name}><i style={{ background: s.color }} />{s.name}</span>
        ))}
        {zoomed && (
          <button className="btn" onClick={() => setWin(p.range)}>Reset zoom</button>
        )}
        <span className="ps-hint">wheel: zoom · drag: pan</span>
      </div>
      <div className="no-drag-scroll ps-canvas-wrap" ref={wrap} style={{ height }}>
        <canvas
          ref={canvas}
          style={{ width, height }}
          onPointerDown={onDown}
          onPointerMove={onMove}
          onPointerUp={() => (drag.current = null)}
          onPointerLeave={() => { drag.current = null; setHover(null); }}
          aria-label={`${p.leftLabel} over time`}
          role="img"
        />
        {hi >= 0 && (
          <div className="ps-tip" style={{ left: Math.min(hover!.x + 10, width - 190) }}>
            <b>{p.t_s[hi].toFixed(2)} s</b>
            {p.series.map((s) => (
              <div key={s.name}>
                {s.name}: {s.mean[hi] === null ? "no reading" : fmtDefault(s.mean[hi] as number)}
                {s.min && s.max && s.min[hi] !== null && s.max[hi] !== null && s.min[hi] !== s.max[hi]
                  ? ` (${fmtDefault(s.min[hi] as number)}–${fmtDefault(s.max[hi] as number)})`
                  : ""}
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  );
}
