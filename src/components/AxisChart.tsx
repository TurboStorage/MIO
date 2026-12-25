import { CloseIcon } from "./Icons";
import { createContext, useContext, useEffect, useId, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { AXIS_FONT, logTicks125 as log125Ticks, packIntervals } from "../charts/oneResult";
import { thinnedRuns } from "../lttb";

/**
 * Charts with real axes: a labelled Y scale with grid, an X scale (time before now, or a number),
 * and a hover read-out. Drawn on a canvas, redrawn on every render (data changes once a second).
 */

export function cssVar(name: string, fallback: string): string {
  const v = getComputedStyle(document.documentElement).getPropertyValue(name).trim();
  return v || fallback;
}

export interface LineSeries {
  values: number[];
  color: string;
  dashed?: boolean;
  label: string;
  /** Hide from the area fill. */
  noFill?: boolean;
  /** Read this line on the percent axis at the right (0 to 100 %), not on the main axis. */
  percent?: boolean;
}

export interface Dot {
  x: number;
  y: number;
  color: string;
  label?: string;
}

export interface ChartLegendItem {
  label: string;
  color: string;
  dashed?: boolean;
}

const BASE_M = { l: 50, r: 10, t: 8, b: 20 };

let measureCtx: CanvasRenderingContext2D | null = null;
/** Left margin wide enough for the widest Y label, so labels never run off the panel. */
function leftMargin(labels: string[]): number {
  if (!measureCtx) measureCtx = document.createElement("canvas").getContext("2d");
  const g = measureCtx;
  if (!g) return BASE_M.l;
  g.font = AXIS_FONT;
  const w = Math.max(0, ...labels.map((t) => g.measureText(t).width));
  return Math.max(BASE_M.l, Math.min(130, Math.ceil(w) + 22));
}
const maxOf = (vals: number[]) => vals.reduce((a, b) => (Number.isFinite(b) && b > a ? b : a), 0);

/** "Nice" tick values between lo and hi, about n of them. */
export function niceTicks(lo: number, hi: number, n = 4): number[] {
  if (!(hi > lo)) return [lo];
  const raw = (hi - lo) / n;
  const mag = Math.pow(10, Math.floor(Math.log10(raw)));
  const f = raw / mag;
  const step = (f < 1.5 ? 1 : f < 3.5 ? 2 : f < 7.5 ? 5 : 10) * mag;
  const out: number[] = [];
  for (let v = Math.ceil(lo / step) * step; v <= hi + step * 1e-6; v += step) out.push(Math.round(v / step) * step);
  return out;
}
/** Nice ticks from 0 that always cover `dataMax` (top tick >= dataMax). */
function niceScaleTicks(dataMax: number, n = 4): number[] {
  if (!(dataMax > 0)) return [0, 1];
  const raw = dataMax / n;
  const mag = Math.pow(10, Math.floor(Math.log10(raw)));
  const f = raw / mag;
  const step = (f < 1.5 ? 1 : f < 3.5 ? 2 : f < 7.5 ? 5 : 10) * mag;
  const top = Math.max(step, Math.ceil(dataMax / step - 1e-9) * step);
  const out: number[] = [];
  for (let v = 0; v <= top + step * 1e-6; v += step) out.push(Number((Math.round(v / step) * step).toPrecision(12)));
  return out;
}
function logTicks(lo: number, hi: number): number[] {
  const out: number[] = [];
  for (let e = Math.floor(Math.log10(lo)); e <= Math.ceil(Math.log10(hi)); e++) out.push(Math.pow(10, e));
  return out;
}
const isDecadeTick = (v: number) => v > 0 && Math.abs(Math.log10(v) - Math.round(Math.log10(v))) < 1e-9;
function pickTickLabels(ticks: number[], pos: (v: number) => number, minGap: number): Set<number> {
  const order = [...ticks].sort((a, b) => Number(isDecadeTick(b)) - Number(isDecadeTick(a)));
  const kept: number[] = [];
  const out = new Set<number>();
  for (const v of order) {
    const p = pos(v);
    if (kept.every((q) => Math.abs(q - p) >= minGap)) {
      kept.push(p);
      out.add(v);
    }
  }
  return out;
}

const TIME_STEPS = [
  0.1, 0.2, 0.5, 1, 2, 5, 10, 15, 20, 30,
  60, 120, 180, 300, 600, 900, 1200, 1800,
  3600, 7200, 10800, 14400, 21600, 43200, 86400,
];

function niceTimeTicks(lo: number, hi: number, n = 4): number[] {
  if (!(hi > lo)) return [lo];
  const span = hi - lo;
  const step = TIME_STEPS.find((s) => span / s <= n + 1);
  if (step == null) return niceTicks(lo, hi, n);
  const out: number[] = [];
  const start = Math.ceil(lo / step - 1e-9) * step;
  for (let v = start; v <= hi + step * 1e-6; v += step) {
    out.push(Math.round(v / step) * step);
  }
  return out.length ? out : [lo];
}

function setup(cv: HTMLCanvasElement) {
  const dpr = window.devicePixelRatio || 1;
  const W = cv.clientWidth;
  const H = cv.clientHeight;
  if (!W || !H) return null;
  cv.width = Math.round(W * dpr);
  cv.height = Math.round(H * dpr);
  const g = cv.getContext("2d")!;
  g.setTransform(dpr, 0, 0, dpr, 0, 0);
  g.clearRect(0, 0, W, H);
  return { g, W, H };
}

/** Axis text: AXIS_FONT (12 px) in the theme's text colour, which clears 4.5:1 on every surface (scripts/checks/charts-one-result.test.mjs). */
function axisStyle(g: CanvasRenderingContext2D) {
  g.font = AXIS_FONT;
  g.fillStyle = cssVar("--text", "#f1f3f8");
}

interface LineProps {
  series: LineSeries[];
  yfmt: (v: number) => string;
  log?: boolean;
  /** Seconds covered by one sample (default 1). */
  stepS?: number;
  height?: number;
  yMax?: number;
  yTitle?: string;
  /** Name on the percent axis, for charts with a `percent` line. */
  percentTitle?: string;
  title?: string;
  sub?: string;
  /** Hide the full-screen button (used by the full-screen copy itself). */
  inner?: boolean;
}
const pctText = (v: number) => `${Math.round(v)}%`;
const percentMargin = (title?: string) => leftMargin([pctText(100)]) + (title ? 12 : 0);
/** The percent axis at the right of a plot, in the colour of what is read on it. `gridFrom`: where its lines start. */
function drawPercentAxis(g: CanvasRenderingContext2D, W: number, right: number, top: number, ph: number, y: (v: number) => number, color: string, line: string, title?: string, gridFrom = W - right) {
  g.save();
  g.fillStyle = color;
  g.strokeStyle = line;
  g.textAlign = "left";
  g.textBaseline = "middle";
  for (const v of [0, 50, 100]) {
    const yy = Math.round(y(v)) + 0.5;
    g.beginPath();
    g.moveTo(gridFrom, yy);
    g.lineTo(W - right + 4, yy);
    g.stroke();
    g.fillText(pctText(v), W - right + 7, yy);
  }
  if (title) {
    g.translate(W - 9, top + ph / 2);
    g.rotate(-Math.PI / 2);
    g.textAlign = "center";
    g.fillText(title, 0, 0);
  }
  g.restore();
}

/** Wraps a chart with a full-screen button (top right, on hover). */
/** Id of the text summary of the chart a canvas belongs to (set by Expandable); canvases point aria-describedby at it. */
export const ChartDescribedBy = createContext<string | undefined>(undefined);

function valueStats(vals: number[]): { min: number; max: number; last: number } | null {
  let min = Infinity;
  let max = -Infinity;
  let last = NaN;
  for (const v of vals) {
    if (!Number.isFinite(v)) continue;
    if (v < min) min = v;
    if (v > max) max = v;
    last = v;
  }
  return Number.isFinite(last) ? { min, max, last } : null;
}
/** Text alternative for one plotted series: its point count, min, max and last value. */
export function describeSeries(name: string, vals: number[], fmt: (v: number) => string): string {
  const s = valueStats(vals);
  return s ? `${name}: ${vals.length} values, min ${fmt(s.min)}, max ${fmt(s.max)}, last ${fmt(s.last)}` : `${name}: no values`;
}
function rangeText(vals: number[], fmt: (v: number) => string): string {
  const s = valueStats(vals);
  return s ? `, values from ${fmt(s.min)} to ${fmt(s.max)}` : "";
}
function barSummary(p: BarsProps): string {
  const out = [describeSeries(`${p.yTitle} first series`, p.bars.map((b) => b.a), p.yfmt)];
  if (p.bColor) out.push(p.bPercentTitle ? describeSeries(p.bPercentTitle, p.bars.map((b) => b.b ?? NaN), pctText) : describeSeries(`${p.yTitle} second series`, p.bars.map((b) => b.b ?? 0), p.yfmt));
  return `${p.bars.length} groups. ` + out.join(". ");
}
function scatterSummary(p: ScatterProps): string {
  const labels = [...new Set(p.dots.map((d) => d.label).filter((l): l is string => !!l))];
  if (labels.length === 0) return describeSeries(p.yTitle, p.dots.map((d) => d.y), p.yfmt);
  return labels.map((l) => describeSeries(l, p.dots.filter((d) => d.label === l).map((d) => d.y), p.yfmt)).join(". ");
}
function Expandable({
  inner,
  title,
  sub,
  legend,
  summary,
  children,
  full,
}: {
  inner?: boolean;
  title?: string;
  sub?: string;
  legend?: ChartLegendItem[];
  /** Text alternative of the plotted values, read by screen readers through aria-describedby. */
  summary?: string;
  children: React.ReactNode;
  full: (height: number) => React.ReactNode;
}) {
  const [open, setOpen] = useState(false);
  const summaryId = useId();
  const [winH, setWinH] = useState(() => window.innerHeight);
  useEffect(() => {
    if (!open) return;
    setWinH(window.innerHeight);
    const k = (e: KeyboardEvent) => e.key === "Escape" && setOpen(false);
    const onResize = () => setWinH(window.innerHeight);
    window.addEventListener("keydown", k);
    window.addEventListener("resize", onResize);
    return () => {
      window.removeEventListener("keydown", k);
      window.removeEventListener("resize", onResize);
    };
  }, [open]);
  const modalH = Math.max(360, Math.round(winH * 0.62));
  const hasHeader = !!(title || sub || (legend && legend.length > 0));
  return (
    <>
      <div className="axc-wrap" data-chart-legend={JSON.stringify(legend ?? [])}>
        <ChartDescribedBy.Provider value={summaryId}>{children}</ChartDescribedBy.Provider>
        {summary && <p id={summaryId} className="sr-only">{summary}</p>}
        {!inner && (
          <button className="axc-full" onClick={() => setOpen(true)} title="Full screen" aria-label="Full screen">
            ⤢
          </button>
        )}
      </div>
      {open &&
        createPortal(
          <div className="axc-modal" onClick={() => setOpen(false)}>
            <div className="axc-modal-in glass strong" role="dialog" aria-modal="true" aria-label={title || "Full screen chart"} onClick={(e) => e.stopPropagation()}>
              <button className="axc-close" onClick={() => setOpen(false)} aria-label="Close">
                <CloseIcon />
              </button>
              {hasHeader && (
                <div style={{ display: "flex", alignItems: "baseline", justifyContent: "space-between", flexWrap: "wrap", gap: "var(--sp-2) var(--sp-4)", paddingRight: "var(--sp-6)", marginBottom: "var(--sp-2)" }}>
                  <div style={{ display: "flex", alignItems: "baseline", gap: "var(--sp-2)", flexWrap: "wrap" }}>
                    {title && <b style={{ fontSize: "var(--fs-base)" }}>{title}</b>}
                    {sub && <span className="dim" style={{ fontSize: "var(--fs-sm)" }}>{sub}</span>}
                  </div>
                  {legend && legend.length > 0 && (
                    <div className="mono" style={{ display: "flex", gap: "var(--sp-3)", flexWrap: "wrap", fontSize: "var(--fs-xs)" }}>
                      {legend.map((item) => (
                        <span key={item.label} style={{ display: "inline-flex", alignItems: "center", gap: "var(--sp-1)", color: item.color }}>
                          <i
                            style={{
                              display: "inline-block",
                              width: 12,
                              height: 0,
                              borderTop: `2px ${item.dashed ? "dashed" : "solid"} ${item.color}`,
                            }}
                          />
                          {item.label}
                        </span>
                      ))}
                    </div>
                  )}
                </div>
              )}
              <ChartDescribedBy.Provider value={`${summaryId}-full`}>{full(modalH)}</ChartDescribedBy.Provider>
              {summary && <p id={`${summaryId}-full`} className="sr-only">{summary}</p>}
            </div>
          </div>,
          document.body
        )}
    </>
  );
}

/** Time series, newest on the right. Wheel zooms the time axis, drag pans, double-click resets. */
export function LineChart(props: LineProps) {
  const legend = props.series.map((s) => ({ label: s.label, color: s.color, dashed: s.dashed }));
  return (
    <Expandable
      inner={props.inner}
      title={props.title ?? props.yTitle}
      sub={props.sub}
      legend={legend}
      summary={props.series.map((s) => describeSeries(s.label, s.values, s.percent ? pctText : props.yfmt)).join(". ")}
      full={(h) => <LineChartInner {...props} inner height={h} />}
    >
      <LineChartInner {...props} />
    </Expandable>
  );
}

function LineChartInner({ series, yfmt, log, stepS = 1, height = 110, yMax, yTitle, percentTitle, inner }: LineProps) {
  const describedBy = useContext(ChartDescribedBy);
  const pctLines = series.filter((s) => s.percent);
  const hasPct = pctLines.length > 0;
  const mainAxis = pctLines.length < series.length || !hasPct;
  const ref = useRef<HTMLCanvasElement>(null);
  const [hover, setHover] = useState<number | null>(null); // samples back from the newest
  const [zoom, setZoom] = useState({ z: 1, pan: 0 }); // pan = samples back of the right edge
  const drag = useRef<{ x: number; pan: number } | null>(null);
  const nAll = Math.max(0, ...series.map((s) => s.values.length));
  const rawTopV = Math.max(0, ...series.filter((s) => !s.percent).map((s) => maxOf(s.values)));
  const topV = Math.max(yMax ?? 0, rawTopV > 0 ? rawTopV : log ? 10 : 1);
  const pctW = percentMargin(percentTitle);
  const M = {
    ...BASE_M,
    l: mainAxis ? leftMargin([yfmt(topV * 1.08), yfmt(topV * 0.5)]) + (yTitle ? 12 : 0) : pctW,
    r: hasPct ? pctW : BASE_M.r,
  };
  const V = Math.max(2, Math.min(nAll, Math.ceil(nAll / zoom.z)));
  const pan = Math.max(0, Math.min(Math.max(0, nAll - V), zoom.pan));
  const draw = () => {
    const cv = ref.current;
    if (!cv) return;
    const s0 = setup(cv);
    if (!s0) return;
    const { g, W, H } = s0;
    const pw = W - M.l - M.r;
    const ph = H - M.t - M.b;
    const vis = series.map((s) => ({ ...s, values: s.values.slice(Math.max(0, s.values.length - pan - V), Math.max(0, s.values.length - pan)) }));
    const all = vis.filter((s) => !s.percent).flatMap((s) => s.values).filter((v) => Number.isFinite(v) && v > 0);
    const noActivity = all.length === 0;
    const dataHi = noActivity ? 0 : Math.max(1e-9, ...all);
    let hi = yMax != null ? Math.max(yMax, dataHi) : noActivity ? (log ? 10 : 1) : dataHi;
    let lo = noActivity && yMax == null ? (log ? 1 : 0) : 0;
    let yt: number[];
    if (noActivity && yMax == null) {
      yt = log ? [1, 10] : [0, 1];
    } else if (log) {
      lo = Math.pow(10, Math.floor(Math.log10(Math.max(1e-9, Math.min(...all, hi)))));
      hi = Math.pow(10, Math.ceil(Math.log10(hi * 1.05)));
      if (hi <= lo) hi = lo * 10;
      yt = logTicks(lo, hi);
    } else {
      yt = niceScaleTicks(hi, 4);
      hi = yt[yt.length - 1] ?? hi;
    }
    const y = (v: number) => {
      const t = log ? (Math.log10(Math.max(v, lo)) - Math.log10(lo)) / Math.max(1e-9, Math.log10(hi) - Math.log10(lo)) : v / hi;
      return M.t + ph - Math.min(1, Math.max(0, t)) * ph;
    };
    const yPct = (v: number) => M.t + ph - (Math.min(100, Math.max(0, v)) / 100) * ph;
    const N = Math.max(V, 2);
    const x = (i: number) => M.l + pw - ((N - 1 - i) / (N - 1)) * pw; // i: 0 = oldest visible
    const line = cssVar("--line", "rgba(148,163,184,0.2)");
    axisStyle(g);
    g.lineWidth = 1;
    g.textAlign = "right";
    g.textBaseline = "middle";
    for (const v of mainAxis ? yt : []) {
      const yy = Math.round(y(v)) + 0.5;
      g.strokeStyle = line;
      g.beginPath();
      g.moveTo(M.l, yy);
      g.lineTo(W - M.r, yy);
      g.stroke();
      g.fillText(yfmt(v), M.l - 5, yy);
    }
    if (hasPct) drawPercentAxis(g, W, M.r, M.t, ph, yPct, pctLines[0].color, line, percentTitle, mainAxis ? undefined : M.l);
    g.textBaseline = "top";
    const s0s = pan * stepS;
    const s1s = (pan + N - 1) * stepS;
    const seenLabels = new Set<string>();
    let lastTickX = Infinity;
    for (const sec of niceTimeTicks(s0s, s1s, 4)) {
      const xx = Math.round(M.l + pw - ((sec - s0s) / Math.max(1e-9, s1s - s0s)) * pw) + 0.5;
      const lbl = sec <= 0 ? "now" : `−${fmtSpan(sec)}`;
      g.strokeStyle = line;
      g.beginPath();
      g.moveTo(xx, M.t);
      g.lineTo(xx, M.t + ph + 3);
      g.stroke();
      if (!seenLabels.has(lbl) && Math.abs(lastTickX - xx) >= 44) {
        seenLabels.add(lbl);
        lastTickX = xx;
        g.textAlign = xx > W - 24 ? "right" : xx < M.l + 12 ? "left" : "center";
        g.fillText(lbl, xx, M.t + ph + 6);
      }
    }
    g.strokeStyle = cssVar("--muted", "#94a3b8");
    g.globalAlpha = 0.55;
    g.beginPath();
    g.moveTo(M.l + 0.5, M.t);
    g.lineTo(M.l + 0.5, M.t + ph + 0.5);
    g.lineTo(W - M.r, M.t + ph + 0.5);
    g.stroke();
    g.globalAlpha = 1;
    if (yTitle && mainAxis) {
      g.save();
      g.translate(9, M.t + ph / 2);
      g.rotate(-Math.PI / 2);
      g.textAlign = "center";
      g.textBaseline = "middle";
      g.fillText(yTitle, 0, 0);
      g.restore();
    }
    if (noActivity && log) {
      g.save();
      axisStyle(g);
      g.globalAlpha = 0.7;
      g.textAlign = "center";
      g.textBaseline = "middle";
      g.fillText("No activity", M.l + pw / 2, M.t + ph / 2);
      g.restore();
    }
    g.save();
    g.beginPath();
    g.rect(M.l, M.t - 2, pw + 2, ph + 4);
    g.clip();
    if (!(noActivity && log)) {
      for (const s of vis) {
        const m = s.values.length;
        if (m < 2) continue;
        const off = N - m;
        const ys = s.percent ? yPct : y;
        g.beginPath();
        // Every sample is kept in the data; only the drawing is thinned, to about two points per pixel, with the
        // peaks and dips kept (LTTB). A NaN still ends the line, so a gap stays a gap.
        for (const run of thinnedRuns(s.values, Math.max(3, Math.floor(pw * 2)))) {
          run.forEach((i, k) => (k ? g.lineTo(x(i + off), ys(s.values[i])) : g.moveTo(x(i + off), ys(s.values[i]))));
        }
        g.strokeStyle = s.color;
        g.lineWidth = s.dashed ? 1.2 : 1.8;
        g.setLineDash(s.dashed ? [4, 3] : []);
        g.stroke();
        if (!s.dashed && !s.noFill && !s.percent && !log) {
          g.lineTo(x(N - 1), M.t + ph);
          g.lineTo(x(off), M.t + ph);
          g.closePath();
          g.globalAlpha = 0.12;
          g.fillStyle = s.color;
          g.fill();
          g.globalAlpha = 1;
        }
      }
    }
    g.setLineDash([]);
    g.restore();
    if (hover != null && hover >= pan && hover < pan + N) {
      const hx = x(N - 1 - (hover - pan)) + 0.5;
      g.strokeStyle = cssVar("--text", "#e8eef9");
      g.globalAlpha = 0.5;
      g.beginPath();
      g.moveTo(hx, M.t);
      g.lineTo(hx, M.t + ph);
      g.stroke();
      g.globalAlpha = 1;
      for (const s of series) {
        const i = s.values.length - 1 - hover;
        if (i < 0 || !Number.isFinite(s.values[i])) continue;
        g.fillStyle = s.color;
        g.beginPath();
        g.arc(hx, (s.percent ? yPct : y)(s.values[i]), 2.6, 0, Math.PI * 2);
        g.fill();
      }
    }
  };
  useEffect(draw);
  const drawRef = useRef(draw);
  drawRef.current = draw;
  useEffect(() => {
    const cv = ref.current;
    if (!cv) return;
    const ro = new ResizeObserver(() => drawRef.current());
    ro.observe(cv);
    return () => ro.disconnect();
  }, []);
  const zr = useRef({ nAll, V, pan, zoom, ml: M.l, mr: M.r });
  zr.current = { nAll, V, pan, zoom, ml: M.l, mr: M.r };
  useEffect(() => {
    const cv = ref.current;
    if (!cv) return;
    const wheel = (e: WheelEvent) => {
      const { nAll: n, V: v, pan: p0, zoom: z0, ml, mr } = zr.current;
      if (n < 8) return;
      e.preventDefault();
      const r = cv.getBoundingClientRect();
      const f = Math.min(1, Math.max(0, (e.clientX - r.left - ml) / (r.width - ml - mr))); // 0 = left (older)
      const z = Math.max(1, Math.min(n / 4, z0.z * (e.deltaY < 0 ? 1.25 : 0.8)));
      const v2 = Math.max(2, Math.min(n, Math.ceil(n / z)));
      const centre = p0 + (1 - f) * (v - 1); // samples back under the cursor
      const pan2 = Math.max(0, Math.min(n - v2, Math.round(centre - (1 - f) * (v2 - 1))));
      setZoom({ z, pan: z <= 1 ? 0 : pan2 });
    };
    cv.addEventListener("wheel", wheel, { passive: false });
    return () => cv.removeEventListener("wheel", wheel);
  }, []);
  const onMove = (e: React.MouseEvent) => {
    const r = ref.current!.getBoundingClientRect();
    const pw = r.width - M.l - M.r;
    if (drag.current) {
      const dx = e.clientX - drag.current.x;
      const per = pw / Math.max(1, V - 1);
      const base = drag.current.pan;
      setZoom((z) => ({ ...z, pan: Math.max(0, Math.min(Math.max(0, nAll - V), Math.round(base + dx / per))) }));
      return;
    }
    const f = (e.clientX - r.left - M.l) / pw;
    if (f < 0 || f > 1 || nAll < 2) return setHover(null);
    setHover(pan + Math.max(0, Math.min(V - 1, Math.round((1 - f) * (V - 1)))));
  };
  const readout =
    hover != null
      ? series
          .map((s) => {
            const v = s.values[s.values.length - 1 - hover];
            return !Number.isFinite(v) ? null : (
              <span key={s.label} style={{ color: s.color }}>
                {s.label} {s.percent ? pctText(v) : yfmt(v)}
              </span>
            );
          })
          .filter(Boolean)
      : null;
  return (
    <div className="axc" style={{ height }}>
      <canvas role="img" aria-describedby={describedBy} aria-label={`${(mainAxis ? yTitle : percentTitle) ?? "Line chart"} over time`}
        ref={ref}
        style={{ cursor: zoom.z > 1 ? "grab" : "default" }}
        onMouseDown={(e) => (drag.current = { x: e.clientX, pan })}
        onMouseUp={() => (drag.current = null)}
        onMouseMove={onMove}
        onMouseLeave={() => {
          drag.current = null;
          setHover(null);
        }}
        onDoubleClick={() => setZoom({ z: 1, pan: 0 })}
      />
      {zoom.z > 1 && <div className="axc-zoom mono">{zoom.z.toFixed(1)}× · double-click to reset</div>}
      {readout && (
        <div className="axc-read mono" style={inner ? undefined : { right: 26 }}>
          <span className="dim">{hover === 0 ? "now" : `−${fmtSpan((hover ?? 0) * stepS)}`}</span>
          {readout}
        </div>
      )}
    </div>
  );
}

export function fmtSpan(sec: number): string {
  if (sec < 10) return `${+sec.toFixed(2)}s`;
  const r = Math.round(sec);
  if (r < 60) return `${r}s`;
  if (r < 3600) {
    const m = Math.floor(r / 60);
    const s = r % 60;
    return s === 0 ? `${m}m` : `${m}m${s}s`;
  }
  const totalM = Math.round(sec / 60);
  const h = Math.floor(totalM / 60);
  const m = totalM % 60;
  if (m === 0 || h >= 10) return `${h}h`;
  return `${h}h${m}m`;
}

interface ScatterProps {
  dots: Dot[];
  xfmt: (v: number) => string;
  yfmt: (v: number) => string;
  xlog?: boolean;
  ylog?: boolean;
  xTitle: string;
  yTitle: string;
  title?: string;
  sub?: string;
  height?: number;
  inner?: boolean;
  /** Join the dots of each colour with a line, left to right (sweeps and curves). */
  connect?: boolean;
}

/** Scatter: every dot is one second of measured activity. Both axes are labelled. */
export function ScatterChart(props: ScatterProps) {
  return (
    <Expandable
      inner={props.inner}
      title={props.title ?? `${props.yTitle} vs ${props.xTitle}`}
      sub={props.sub}
      summary={scatterSummary(props)}
      full={(h) => <ScatterInner {...props} inner height={h} />}
    >
      <ScatterInner {...props} />
    </Expandable>
  );
}

function ScatterInner({ dots, xfmt, yfmt, xlog, ylog, xTitle, yTitle, height = 150, connect, inner }: ScatterProps) {
  const describedBy = useContext(ChartDescribedBy);
  const ref = useRef<HTMLCanvasElement>(null);
  const [hov, setHov] = useState<number | null>(null);
  const ptsRef = useRef<{ idx: number; px: number; py: number }[]>([]);
  const topY = Math.max(1e-9, maxOf(dots.map((d) => d.y)));
  const M = { ...BASE_M, l: leftMargin([yfmt(topY * 1.08), yfmt(topY * 0.5), yfmt(topY * 0.01)]) + 12 };
  const draw = () => {
    const cv = ref.current;
    if (!cv) return;
    const s0 = setup(cv);
    if (!s0) return;
    const { g, W, H } = s0;
    const L = { ...M, b: 32 };
    const pw = W - L.l - L.r;
    const ph = H - L.t - L.b;
    const axis = (vals: number[], log: boolean | undefined) => {
      const v = vals.filter((q) => q > 0);
      let lo = v.length ? Math.min(...v) : 1;
      let hi = v.length ? Math.max(...v) : 10;
      if (log) {
        lo = Math.pow(10, Math.floor(Math.log10(lo)));
        hi = Math.pow(10, Math.ceil(Math.log10(hi * 1.01)));
        if (hi <= lo) hi = lo * 10;
        return { lo, hi, ticks: logTicks(lo, hi) };
      }
      lo = 0;
      const ticks = niceScaleTicks(hi, 4);
      return { lo, hi: ticks[ticks.length - 1] ?? hi, ticks };
    };
    const ax = axis(dots.map((d) => d.x), xlog);
    const ay = axis(dots.map((d) => d.y), ylog);
    const sc = (v: number, a: { lo: number; hi: number }, log?: boolean) =>
      log ? (Math.log10(Math.max(v, a.lo)) - Math.log10(a.lo)) / Math.max(1e-9, Math.log10(a.hi) - Math.log10(a.lo)) : (v - a.lo) / Math.max(1e-9, a.hi - a.lo);
    const px = (v: number) => L.l + Math.min(1, Math.max(0, sc(v, ax, xlog))) * pw;
    const py = (v: number) => L.t + ph - Math.min(1, Math.max(0, sc(v, ay, ylog))) * ph;
    const line = cssVar("--line", "rgba(148,163,184,0.2)");
    axisStyle(g);
    g.lineWidth = 1;
    g.textAlign = "right";
    g.textBaseline = "middle";
    for (const v of ay.ticks) {
      const yy = Math.round(py(v)) + 0.5;
      g.strokeStyle = line;
      g.beginPath();
      g.moveTo(L.l, yy);
      g.lineTo(W - L.r, yy);
      g.stroke();
      g.fillText(yfmt(v), L.l - 5, yy);
    }
    g.textBaseline = "top";
    let lastTickX = -Infinity;
    for (const v of ax.ticks) {
      const xx = Math.round(px(v)) + 0.5;
      g.strokeStyle = line;
      g.beginPath();
      g.moveTo(xx, L.t);
      g.lineTo(xx, L.t + ph + 3);
      g.stroke();
      if (xx - lastTickX >= 44) {
        lastTickX = xx;
        g.textAlign = xx > W - 26 ? "right" : xx < L.l + 14 ? "left" : "center";
        g.fillText(xfmt(v), xx, L.t + ph + 5);
      }
    }
    g.textAlign = "center";
    g.textBaseline = "bottom";
    g.fillText(xTitle, L.l + pw / 2, H - 4);
    g.save();
    g.translate(9, L.t + ph / 2);
    g.rotate(-Math.PI / 2);
    g.textBaseline = "middle";
    g.fillText(yTitle, 0, 0);
    g.restore();
    g.strokeStyle = cssVar("--muted", "#94a3b8");
    g.globalAlpha = 0.55;
    g.beginPath();
    g.moveTo(L.l + 0.5, L.t);
    g.lineTo(L.l + 0.5, L.t + ph + 0.5);
    g.lineTo(W - L.r, L.t + ph + 0.5);
    g.stroke();
    if (connect) {
      const by = new Map<string, Dot[]>();
      for (const d of dots) {
        let arr = by.get(d.color);
        if (!arr) {
          arr = [];
          by.set(d.color, arr);
        }
        arr.push(d);
      }
      g.globalAlpha = 0.9;
      for (const [c, ds] of by) {
        const sorted = ds.filter((d) => (!xlog || d.x > 0) && (!ylog || d.y > 0)).sort((p, q) => p.x - q.x);
        g.beginPath();
        sorted.forEach((d, i) => (i ? g.lineTo(px(d.x), py(d.y)) : g.moveTo(px(d.x), py(d.y))));
        g.strokeStyle = c;
        g.lineWidth = 1.6;
        g.stroke();
      }
    }
    const pts: { idx: number; px: number; py: number }[] = [];
    g.globalAlpha = connect ? 1 : 0.6;
    for (let idx = 0; idx < dots.length; idx++) {
      const d = dots[idx];
      if (d.x <= 0 && xlog) continue;
      if (d.y <= 0 && ylog) continue;
      const dx = px(d.x);
      const dy = py(d.y);
      pts.push({ idx, px: dx, py: dy });
      g.fillStyle = d.color;
      g.beginPath();
      g.arc(dx, dy, 2.2, 0, Math.PI * 2);
      g.fill();
    }
    ptsRef.current = pts;
    if (hov != null && dots[hov]) {
      const d = dots[hov];
      if ((!xlog || d.x > 0) && (!ylog || d.y > 0)) {
        const hx = px(d.x);
        const hy = py(d.y);
        g.globalAlpha = 1;
        g.fillStyle = d.color;
        g.beginPath();
        g.arc(hx, hy, 4, 0, Math.PI * 2);
        g.fill();
        g.strokeStyle = cssVar("--text", "#e8eef9");
        g.lineWidth = 1.4;
        g.beginPath();
        g.arc(hx, hy, 5.5, 0, Math.PI * 2);
        g.stroke();
      }
    }
    g.globalAlpha = 1;
  };
  useEffect(draw);
  const drawRef = useRef(draw);
  drawRef.current = draw;
  useEffect(() => {
    const cv = ref.current;
    if (!cv) return;
    const ro = new ResizeObserver(() => drawRef.current());
    ro.observe(cv);
    return () => ro.disconnect();
  }, []);
  const onMove = (e: React.MouseEvent) => {
    const r = ref.current!.getBoundingClientRect();
    const mx = e.clientX - r.left;
    const my = e.clientY - r.top;
    let best = -1;
    let bestD2 = 22 * 22;
    for (const p of ptsRef.current) {
      const d2 = (p.px - mx) * (p.px - mx) + (p.py - my) * (p.py - my);
      if (d2 < bestD2) {
        bestD2 = d2;
        best = p.idx;
      }
    }
    setHov(best >= 0 ? best : null);
  };
  const hd = hov != null ? dots[hov] : null;
  return (
    <div className="axc" style={{ height }}>
      <canvas role="img" aria-describedby={describedBy} aria-label={`${yTitle ?? "Scatter"} against ${xTitle ?? "x"}`} ref={ref} onMouseMove={onMove} onMouseLeave={() => setHov(null)} />
      {hd && (
        <div className="axc-read mono" style={inner ? undefined : { right: 26 }}>
          {hd.label && <span className="dim">{hd.label}</span>}
          <span style={{ color: hd.color }}>
            {xfmt(hd.x)} · {yfmt(hd.y)}
          </span>
        </div>
      )}
    </div>
  );
}

interface BarsProps {
  /** One group per x bucket: [read, write]. */
  bars: { label: string; a: number; b?: number; tip: string }[];
  yfmt: (v: number) => string;
  aColor: string;
  bColor?: string;
  /** The second bars are percentages: they are read on their own axis at the right (0 to 100 %), which has this name. */
  bPercentTitle?: string;
  xTitle: string;
  yTitle: string;
  title?: string;
  sub?: string;
  height?: number;
  inner?: boolean;
}

/** Histogram with a labelled count axis and one label per bucket. */
export function BarChart(props: BarsProps) {
  return (
    <Expandable
      inner={props.inner}
      title={props.title ?? `${props.yTitle} by ${props.xTitle}`}
      sub={props.sub}
      summary={barSummary(props)}
      full={(h) => <BarInner {...props} inner height={h} />}
    >
      <BarInner {...props} />
    </Expandable>
  );
}

function BarInner({ bars, yfmt, aColor, bColor, bPercentTitle, xTitle, yTitle, height = 120, inner }: BarsProps) {
  const describedBy = useContext(ChartDescribedBy);
  const ref = useRef<HTMLCanvasElement>(null);
  const onMain = (b: BarsProps["bars"][number]) => (bPercentTitle ? b.a : Math.max(b.a, b.b ?? 0));
  const topB = Math.max(1, maxOf(bars.map(onMain)));
  const M = { ...BASE_M, l: leftMargin([yfmt(topB * 1.08), yfmt(topB * 0.5)]) + 12, r: bPercentTitle ? percentMargin(bPercentTitle) : BASE_M.r };
  const [hov, setHov] = useState<number | null>(null);
  const draw = () => {
    const cv = ref.current;
    if (!cv) return;
    const s0 = setup(cv);
    if (!s0) return;
    const { g, W, H } = s0;
    const L = { ...M, b: 34 };
    const pw = W - L.l - L.r;
    const ph = H - L.t - L.b;
    const mx = Math.max(1, ...bars.map(onMain));
    const yt = niceScaleTicks(mx, 3);
    const top = yt[yt.length - 1] ?? mx;
    const y = (v: number) => L.t + ph - (v / top) * ph;
    const yB = bPercentTitle ? (v: number) => L.t + ph - (Math.min(100, Math.max(0, v)) / 100) * ph : y;
    const line = cssVar("--line", "rgba(148,163,184,0.2)");
    axisStyle(g);
    g.textAlign = "right";
    g.textBaseline = "middle";
    for (const v of yt) {
      const yy = Math.round(y(v)) + 0.5;
      g.strokeStyle = line;
      g.beginPath();
      g.moveTo(L.l, yy);
      g.lineTo(W - L.r, yy);
      g.stroke();
      g.fillText(yfmt(v), L.l - 5, yy);
    }
    if (bPercentTitle && bColor) drawPercentAxis(g, W, L.r, L.t, ph, yB, bColor, line, bPercentTitle);
    const bw = pw / Math.max(1, bars.length);
    const two = bColor != null;
    bars.forEach((b, i) => {
      const x0 = L.l + i * bw;
      if (hov === i) {
        g.fillStyle = cssVar("--glass-hi", "rgba(255,255,255,0.06)");
        g.fillRect(x0, L.t, bw, ph);
      }
      const w = two ? (bw - 3) / 2 : bw - 2;
      g.fillStyle = aColor;
      g.fillRect(x0 + 1, y(b.a), w, L.t + ph - y(b.a));
      if (two) {
        g.fillStyle = bColor!;
        g.fillRect(x0 + 1 + w, yB(b.b ?? 0), w, L.t + ph - yB(b.b ?? 0));
      }
      g.fillStyle = cssVar("--muted", "#94a3b8");
      if (b.label) {
        g.textAlign = "center";
        g.textBaseline = "top";
        g.fillText(b.label, x0 + bw / 2, L.t + ph + 4);
      }
    });
    g.textAlign = "center";
    g.textBaseline = "bottom";
    g.fillText(xTitle, L.l + pw / 2, H - 4);
    g.save();
    g.translate(9, L.t + ph / 2);
    g.rotate(-Math.PI / 2);
    g.textBaseline = "middle";
    g.fillText(yTitle, 0, 0);
    g.restore();
    g.strokeStyle = cssVar("--muted", "#94a3b8");
    g.globalAlpha = 0.55;
    g.beginPath();
    g.moveTo(L.l + 0.5, L.t);
    g.lineTo(L.l + 0.5, L.t + ph + 0.5);
    g.lineTo(W - L.r, L.t + ph + 0.5);
    g.stroke();
    g.globalAlpha = 1;
  };
  useEffect(draw);
  const drawRef = useRef(draw);
  drawRef.current = draw;
  useEffect(() => {
    const cv = ref.current;
    if (!cv) return;
    const ro = new ResizeObserver(() => drawRef.current());
    ro.observe(cv);
    return () => ro.disconnect();
  }, []);
  const onMove = (e: React.MouseEvent) => {
    const r = ref.current!.getBoundingClientRect();
    const f = (e.clientX - r.left - M.l) / (r.width - M.l - M.r);
    setHov(f < 0 || f >= 1 ? null : Math.floor(f * bars.length));
  };
  return (
    <div className="axc" style={{ height }}>
      <canvas role="img" aria-describedby={describedBy} aria-label={yTitle ?? "Bar chart"} ref={ref} onMouseMove={onMove} onMouseLeave={() => setHov(null)} />
      {hov != null && bars[hov] && (
        <div className="axc-read mono" style={inner ? undefined : { right: 26 }}>
          {bars[hov].tip}
        </div>
      )}
    </div>
  );
}

/** 2D Heatmap on a canvas (x = columns, y = rows, value = 0..max). */
export function HeatmapChart({
  cols,
  rows,
  values,
  xLabels,
  yLabels,
  xTitle = "",
  yTitle = "",
  fmt = (v: number) => v.toFixed(0),
  height = 220,
}: {
  cols: number;
  rows: number;
  values: number[];
  xLabels: string[];
  yLabels: string[];
  xTitle?: string;
  yTitle?: string;
  fmt?: (v: number) => string;
  height?: number;
}) {
  const ref = useRef<HTMLCanvasElement>(null);
  const [hov, setHov] = useState<{ c: number; r: number } | null>(null);
  const M = { l: 58, r: 12, t: 10, b: 30 };

  const draw = () => {
    const cv = ref.current;
    if (!cv || cols <= 0 || rows <= 0) return;
    const s = setup(cv);
    if (!s) return;
    const { g, W, H } = s;
    const pw = Math.max(10, W - M.l - M.r);
    const ph = Math.max(10, H - M.t - M.b);
    const vmax = Math.max(1e-9, ...values);
    const cw = pw / cols;
    const ch = ph / rows;
    for (let r = 0; r < rows; r++) {
      for (let c = 0; c < cols; c++) {
        const v = values[r * cols + c] ?? 0;
        const t = Math.min(1, Math.max(0, v / vmax));
        g.fillStyle = t <= 0 ? "rgba(148,163,184,0.06)" : `rgba(34, 211, 238, ${(0.14 + t * 0.82).toFixed(3)})`;
        g.fillRect(M.l + c * cw, M.t + (rows - 1 - r) * ch, Math.max(1, cw - 0.5), Math.max(1, ch - 0.5));
      }
    }
    axisStyle(g);
    g.textAlign = "right";
    g.textBaseline = "middle";
    const yStep = Math.max(1, Math.ceil(rows / 5));
    for (let r = 0; r < rows; r += yStep) {
      g.fillText(yLabels[r] ?? "", M.l - 6, M.t + (rows - 1 - r + 0.5) * ch);
    }
    g.textAlign = "center";
    g.textBaseline = "top";
    const xStep = Math.max(1, Math.ceil(cols / 6));
    for (let c = 0; c < cols; c += xStep) {
      g.fillText(xLabels[c] ?? "", M.l + (c + 0.5) * cw, M.t + ph + 4);
    }
    if (xTitle) {
      g.textBaseline = "bottom";
      g.fillText(xTitle, M.l + pw / 2, H - 2);
    }
    if (yTitle) {
      g.save();
      g.translate(10, M.t + ph / 2);
      g.rotate(-Math.PI / 2);
      g.textBaseline = "middle";
      g.fillText(yTitle, 0, 0);
      g.restore();
    }
  };
  useEffect(draw);
  const drawRef = useRef(draw);
  drawRef.current = draw;
  useEffect(() => {
    const cv = ref.current;
    if (!cv) return;
    const ro = new ResizeObserver(() => drawRef.current());
    ro.observe(cv);
    return () => ro.disconnect();
  }, []);
  const onMove = (e: React.MouseEvent) => {
    const rect = ref.current!.getBoundingClientRect();
    const c = Math.floor(((e.clientX - rect.left - M.l) / Math.max(1, rect.width - M.l - M.r)) * cols);
    const r = rows - 1 - Math.floor(((e.clientY - rect.top - M.t) / Math.max(1, rect.height - M.t - M.b)) * rows);
    if (c < 0 || c >= cols || r < 0 || r >= rows) setHov(null);
    else setHov({ c, r });
  };
  const hv = hov ? values[hov.r * cols + hov.c] ?? 0 : 0;
  return (
    <div className="axc" style={{ height }}>
      <canvas role="img" aria-label={`Heat map, ${rows} rows by ${cols} columns${rangeText(values, fmt)}`} ref={ref} onMouseMove={onMove} onMouseLeave={() => setHov(null)} />
      {hov && (
        <div className="axc-read mono">
          {xLabels[hov.c] ?? ""} · {yLabels[hov.r] ?? ""}: {fmt(hv)}
        </div>
      )}
    </div>
  );
}

/** 2D Matrix table with surface-like color cells (e.g., SNIA PTS block size x R/W mix). */
export function MatrixView({
  rowLabels,
  colLabels,
  cells,
  fmt = (v: number) => v.toFixed(0),
  corner = "Block \\ Read %",
  fitContent = false,
}: {
  rowLabels: string[];
  colLabels: string[];
  cells: (number | null)[][];
  fmt?: (v: number) => string;
  /** Header of the first column: what the rows are. */
  corner?: string;
  /** Size the table to its cells instead of the full lane (a few columns). */
  fitContent?: boolean;
}) {
  const flat = cells.flat().filter((v): v is number => v != null && Number.isFinite(v));
  const vmax = Math.max(1e-9, ...flat);
  return (
    <div style={{ overflowX: "auto" }}>
      <table className="be-table mono" style={{ fontSize: "var(--fs-sm)", width: fitContent ? "auto" : undefined }}>
        <thead>
          <tr>
            <th>{corner}</th>
            {colLabels.map((c) => (
              <th key={c}>{c}</th>
            ))}
          </tr>
        </thead>
        <tbody>
          {rowLabels.map((rl, r) => (
            <tr key={rl}>
              <td>{rl}</td>
              {colLabels.map((cl, c) => {
                const v = cells[r]?.[c] ?? null;
                const t = v != null ? Math.min(1, Math.max(0, v / vmax)) : 0;
                return (
                  <td
                    key={cl}
                    style={{
                      background: v == null ? "transparent" : `rgba(34, 211, 238, ${(0.08 + t * 0.45).toFixed(3)})`,
                      textAlign: "right",
                    }}
                  >
                    {v == null ? "–" : fmt(v)}
                  </td>
                );
              })}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

/* ---------- Result charts on one result: log axes, bands, labelled marker lines, cell heatmap ---------- */

export interface MarkSeries {
  name: string;
  color: string;
  points: { x: number; y: number }[];
  dashed?: boolean;
  /** Draw a dot on every point (few points). */
  dots?: boolean;
  /** Dots only, no line between the points. */
  noLine?: boolean;
  /** A hollow ring on every point (stroke only, no fill): a value not trusted, still in this series' colour. */
  rings?: boolean;
}
/** A labelled line across the plot: vertical (axis "x") or horizontal (axis "y"). */
export interface MarkLine {
  axis: "x" | "y";
  at: number;
  color: string;
  label?: string;
  dashed?: boolean;
  /** Stagger index so labels of nearby lines do not print over each other. */
  lane?: number;
}
/** A shaded zone across the plot; `from` / `to` left out run to the plot edge. */
export interface MarkBand {
  axis: "x" | "y";
  from?: number;
  to?: number;
  color: string;
  label?: string;
}
interface MarkChartProps {
  series: MarkSeries[];
  xfmt: (v: number) => string;
  yfmt: (v: number) => string;
  xlog?: boolean;
  ylog?: boolean;
  xTitle: string;
  yTitle: string;
  /** Fixed range ends; otherwise taken from the data, lines and bands. */
  xMin?: number;
  xMax?: number;
  yMin?: number;
  yMax?: number;
  lines?: MarkLine[];
  bands?: MarkBand[];
  title?: string;
  sub?: string;
  height?: number;
  inner?: boolean;
  /** Explicit X tick values (drawn when inside the range); replaces the automatic ticks. */
  xTicks?: number[];
  /** Log axes: 1, 2 and 5 per decade, with crowded labels dropped (decades first). */
  ticks125?: boolean;
  /** Place line labels in the lowest free row, so labels never print over each other. Ignores MarkLine.lane. */
  labelStagger?: boolean;
  /** With labelStagger: how many lanes of text at most; a label past them is left off (its line is still drawn). */
  maxLabelLanes?: number;
  /** X tick labels in 2 rows, alternating, for dense explicit ticks. */
  xTickRows?: 1 | 2;
}

/** Line chart with log or linear axes, shaded bands and labelled marker lines (PLAN-result-charts.md: charts on one result). */
export function MarkChart(props: MarkChartProps) {
  const legend = props.series.map((s) => ({ label: s.name, color: s.color, dashed: s.dashed }));
  return (
    <Expandable
      inner={props.inner}
      title={props.title ?? `${props.yTitle} vs ${props.xTitle}`}
      sub={props.sub}
      legend={legend}
      summary={props.series.map((s) => describeSeries(s.name, s.points.map((q) => q.y), props.yfmt)).join(". ")}
      full={(h) => <MarkChartInner {...props} inner height={h} />}
    >
      <MarkChartInner {...props} />
    </Expandable>
  );
}

/** Range and ticks of one MarkChart axis (pure). A log axis snaps out to whole decades and ignores zero and negatives. */
export function markAxis(vals: number[], log: boolean | undefined, min?: number, max?: number, ticks125 = false): { lo: number; hi: number; ticks: number[] } {
  const v = vals.filter((q) => Number.isFinite(q) && (!log || q > 0));
  let lo = min ?? (v.length ? Math.min(...v) : log ? 1 : 0);
  let hi = max ?? (v.length ? Math.max(...v) : log ? 10 : 1);
  if (log) {
    lo = Math.pow(10, Math.floor(Math.log10(Math.max(lo, 1e-300))));
    hi = Math.pow(10, Math.ceil(Math.log10(Math.max(hi, lo * 1.0001)) - 1e-9));
    if (hi <= lo) hi = lo * 10;
    return { lo, hi, ticks: ticks125 ? log125Ticks(lo, hi) : logTicks(lo, hi) };
  }
  if (min == null) lo = Math.min(0, lo);
  if (max == null) hi = hi + (hi - lo) * 0.05;
  if (!(hi > lo)) hi = lo + 1;
  return { lo, hi, ticks: niceTicks(lo, hi, 4) };
}

function MarkChartInner({ series, xfmt, yfmt, xlog, ylog, xTitle, yTitle, xMin, xMax, yMin, yMax, lines = [], bands = [], height = 180, inner, xTicks, ticks125 = false, labelStagger = false, maxLabelLanes, xTickRows = 1 }: MarkChartProps) {
  const describedBy = useContext(ChartDescribedBy);
  const ref = useRef<HTMLCanvasElement>(null);
  const [hov, setHov] = useState<{ s: number; i: number } | null>(null);
  const ptsRef = useRef<{ s: number; i: number; px: number; py: number }[]>([]);
  const allY = series.flatMap((s) => s.points.map((p) => p.y));
  const M = { ...BASE_M, l: leftMargin([yfmt(Math.max(1e-9, maxOf(allY)) * 1.08), yfmt(maxOf(allY) * 0.5)]) + 12, b: xTickRows === 2 ? 46 : 32, t: 14 };
  const draw = () => {
    const cv = ref.current;
    if (!cv) return;
    const s0 = setup(cv);
    if (!s0) return;
    const { g, W, H } = s0;
    const pw = Math.max(10, W - M.l - M.r);
    const ph = Math.max(10, H - M.t - M.b);
    const edges = (b: MarkBand | MarkLine) => ("at" in b ? [b.at] : [b.from, b.to].filter((q): q is number => q != null));
    const xext = [...series.flatMap((s) => s.points.map((p) => p.x)), ...lines.filter((l) => l.axis === "x").flatMap(edges), ...bands.filter((b) => b.axis === "x").flatMap(edges)];
    const yext = [...allY, ...lines.filter((l) => l.axis === "y").flatMap(edges), ...bands.filter((b) => b.axis === "y").flatMap(edges)];
    const axAuto = markAxis(xext, xlog, xMin, xMax, ticks125);
    const ax = xTicks ? { ...axAuto, ticks: xTicks.filter((v) => v >= axAuto.lo * (1 - 1e-9) && v <= axAuto.hi * (1 + 1e-9)) } : axAuto;
    const ay = markAxis(yext, ylog, yMin, yMax, ticks125);
    const frac = (v: number, a: { lo: number; hi: number }, log?: boolean) =>
      log ? (Math.log10(Math.max(v, a.lo)) - Math.log10(a.lo)) / Math.max(1e-9, Math.log10(a.hi) - Math.log10(a.lo)) : (v - a.lo) / Math.max(1e-9, a.hi - a.lo);
    const clamp = (t: number) => Math.min(1, Math.max(0, t));
    const px = (v: number) => M.l + clamp(frac(v, ax, xlog)) * pw;
    const py = (v: number) => M.t + ph - clamp(frac(v, ay, ylog)) * ph;
    const line = cssVar("--line", "rgba(148,163,184,0.2)");
    const muted = cssVar("--muted", "#94a3b8");
    const ink = cssVar("--text", "#f1f3f8");
    // bands first, under everything
    for (const b of bands) {
      g.globalAlpha = 0.16;
      g.fillStyle = b.color;
      if (b.axis === "x") {
        const x0 = px(b.from ?? ax.lo);
        const x1 = px(b.to ?? ax.hi);
        g.fillRect(Math.min(x0, x1), M.t, Math.abs(x1 - x0), ph);
      } else {
        const y0 = py(b.from ?? ay.lo);
        const y1 = py(b.to ?? ay.hi);
        g.fillRect(M.l, Math.min(y0, y1), pw, Math.abs(y1 - y0));
      }
      g.globalAlpha = 1;
      if (b.label) {
        axisStyle(g);
        g.fillStyle = b.color;
        g.textBaseline = "top";
        if (b.axis === "x") {
          const x1 = px(b.to ?? ax.hi);
          g.textAlign = "right";
          g.fillText(b.label, x1 - 4, M.t + ph - 14);
        } else {
          g.textAlign = "left";
          g.fillText(b.label, M.l + 4, Math.min(py(b.from ?? ay.lo), py(b.to ?? ay.hi)) + 2);
        }
      }
    }
    axisStyle(g);
    g.lineWidth = 1;
    g.textAlign = "right";
    g.textBaseline = "middle";
    const yLabelled = ticks125 ? pickTickLabels(ay.ticks, py, 14) : null;
    for (const v of ay.ticks) {
      const yy = Math.round(py(v)) + 0.5;
      g.strokeStyle = line;
      g.beginPath();
      g.moveTo(M.l, yy);
      g.lineTo(W - M.r, yy);
      g.stroke();
      if (yLabelled && !yLabelled.has(v)) continue;
      g.fillStyle = ink;
      g.fillText(yfmt(v), M.l - 5, yy);
    }
    g.textBaseline = "top";
    // X tick labels: the row each label sits in (absent = not drawn). Default: one row, 44 px apart, as before.
    const xRow = new Map<number, number>();
    if (!ticks125 && xTickRows === 1) {
      let lastTickX = -Infinity;
      for (const v of ax.ticks) {
        const xx = Math.round(px(v)) + 0.5;
        if (xx - lastTickX >= 44) {
          lastTickX = xx;
          xRow.set(v, 0);
        }
      }
    } else {
      axisStyle(g);
      const order = ticks125 ? [...ax.ticks].sort((a, b) => Number(isDecadeTick(b)) - Number(isDecadeTick(a))) : ax.ticks;
      const items = order.map((v) => {
        const xx = px(v);
        const w = g.measureText(xfmt(v)).width;
        return { key: v, a: xx - w / 2 - 6, b: xx + w / 2 + 6 };
      });
      packIntervals(items, xTickRows).forEach((row, v) => xRow.set(v, row));
    }
    for (const v of ax.ticks) {
      const xx = Math.round(px(v)) + 0.5;
      g.strokeStyle = line;
      g.beginPath();
      g.moveTo(xx, M.t);
      g.lineTo(xx, M.t + ph + 3);
      g.stroke();
      const row = xRow.get(v);
      if (row != null) {
        g.fillStyle = ink;
        g.textAlign = xx > W - 26 ? "right" : xx < M.l + 14 ? "left" : "center";
        g.fillText(xfmt(v), xx, M.t + ph + 5 + row * 15);
      }
    }
    g.fillStyle = ink;
    g.textAlign = "center";
    g.textBaseline = "bottom";
    g.fillText(xTitle, M.l + pw / 2, H - 4);
    g.save();
    g.translate(9, M.t + ph / 2);
    g.rotate(-Math.PI / 2);
    g.textBaseline = "middle";
    g.fillText(yTitle, 0, 0);
    g.restore();
    g.strokeStyle = muted;
    g.globalAlpha = 0.55;
    g.beginPath();
    g.moveTo(M.l + 0.5, M.t);
    g.lineTo(M.l + 0.5, M.t + ph + 0.5);
    g.lineTo(W - M.r, M.t + ph + 0.5);
    g.stroke();
    g.globalAlpha = 1;
    // series
    const ok = (p: { x: number; y: number }) => Number.isFinite(p.x) && Number.isFinite(p.y) && (!xlog || p.x > 0) && (!ylog || p.y > 0);
    const pts: { s: number; i: number; px: number; py: number }[] = [];
    series.forEach((s, si) => {
      g.strokeStyle = s.color;
      g.lineWidth = 1.7;
      g.setLineDash(s.dashed ? [5, 4] : []);
      g.beginPath();
      let started = false;
      if (!s.noLine) s.points.forEach((p) => {
        if (!ok(p)) return;
        if (started) g.lineTo(px(p.x), py(p.y));
        else g.moveTo(px(p.x), py(p.y));
        started = true;
      });
      g.stroke();
      g.setLineDash([]);
      s.points.forEach((p, i) => {
        if (!ok(p)) return;
        pts.push({ s: si, i, px: px(p.x), py: py(p.y) });
        if (s.rings) {
          g.strokeStyle = s.color;
          g.lineWidth = 1.6;
          g.beginPath();
          g.arc(px(p.x), py(p.y), 4.5, 0, Math.PI * 2);
          g.stroke();
        } else if (s.dots) {
          g.fillStyle = s.color;
          g.beginPath();
          g.arc(px(p.x), py(p.y), 3, 0, Math.PI * 2);
          g.fill();
        }
      });
    });
    ptsRef.current = pts;
    // marker lines on top, labelled
    // labelStagger: each x label takes the lowest lane whose text does not reach it (measured in px)
    const linePlace = new Map<number, { x: number; y: number; align: CanvasTextAlign }>();
    if (labelStagger) {
      axisStyle(g);
      const meta = lines
        .map((l, idx) => ({ l, idx }))
        .filter(({ l }) => l.axis === "x" && !!l.label && (!xlog || l.at > 0) && l.at >= ax.lo && l.at <= ax.hi)
        .sort((a, b) => px(a.l.at) - px(b.l.at))
        .map(({ l, idx }) => {
          const xx = px(l.at);
          const right = xx > W - 70;
          const w = g.measureText(l.label ?? "").width;
          const x0 = right ? xx - 3 - w : xx + 3;
          return { idx, x: right ? xx - 3 : xx + 3, align: (right ? "right" : "left") as CanvasTextAlign, a: x0 - 4, b: x0 + w + 4 };
        });
      const lanes = packIntervals(meta.map((m) => ({ key: m.idx, a: m.a, b: m.b })), maxLabelLanes ?? Infinity);
      for (const m of meta) {
        const lane = lanes.get(m.idx);
        if (lane != null) linePlace.set(m.idx, { x: m.x, y: M.t + 11 + lane * 14, align: m.align });
      }
    }
    for (const [idx, l] of lines.entries()) {
      const a = l.axis === "x" ? ax : ay;
      const lg = l.axis === "x" ? xlog : ylog;
      if ((lg && !(l.at > 0)) || l.at < a.lo || l.at > a.hi) continue;
      g.strokeStyle = l.color;
      g.lineWidth = 1.3;
      g.setLineDash(l.dashed === false ? [] : [4, 3]);
      g.beginPath();
      if (l.axis === "x") {
        const xx = Math.round(px(l.at)) + 0.5;
        g.moveTo(xx, M.t);
        g.lineTo(xx, M.t + ph);
      } else {
        const yy = Math.round(py(l.at)) + 0.5;
        g.moveTo(M.l, yy);
        g.lineTo(M.l + pw, yy);
      }
      g.stroke();
      g.setLineDash([]);
      if (l.label) {
        axisStyle(g);
        g.fillStyle = l.color;
        g.textBaseline = "bottom";
        if (l.axis === "x") {
          const placed = linePlace.get(idx);
          if (placed) {
            g.textAlign = placed.align;
            g.fillText(l.label, placed.x, placed.y);
          } else if (!labelStagger) {
            const xx = px(l.at);
            const right = xx > W - 70;
            g.textAlign = right ? "right" : "left";
            g.fillText(l.label, xx + (right ? -3 : 3), M.t + 11 + (l.lane ?? 0) * 14);
          }
        } else {
          g.textAlign = "right";
          g.fillText(l.label, W - M.r - 3, py(l.at) - 2 - (l.lane ?? 0) * 14);
        }
      }
    }
    if (hov && series[hov.s]?.points[hov.i]) {
      const p = series[hov.s].points[hov.i];
      g.fillStyle = series[hov.s].color;
      g.beginPath();
      g.arc(px(p.x), py(p.y), 4.5, 0, Math.PI * 2);
      g.fill();
      g.strokeStyle = cssVar("--text", "#e8eef9");
      g.lineWidth = 1.4;
      g.beginPath();
      g.arc(px(p.x), py(p.y), 6, 0, Math.PI * 2);
      g.stroke();
    }
  };
  useEffect(draw);
  const drawRef = useRef(draw);
  drawRef.current = draw;
  useEffect(() => {
    const cv = ref.current;
    if (!cv) return;
    const ro = new ResizeObserver(() => drawRef.current());
    ro.observe(cv);
    return () => ro.disconnect();
  }, []);
  const onMove = (e: React.MouseEvent) => {
    const r = ref.current!.getBoundingClientRect();
    const mx = e.clientX - r.left;
    const my = e.clientY - r.top;
    let best: { s: number; i: number } | null = null;
    let bestD2 = 24 * 24;
    for (const p of ptsRef.current) {
      const d2 = (p.px - mx) * (p.px - mx) + (p.py - my) * (p.py - my);
      if (d2 < bestD2) {
        bestD2 = d2;
        best = { s: p.s, i: p.i };
      }
    }
    setHov(best);
  };
  const hs = hov ? series[hov.s] : null;
  const hp = hs && hov ? hs.points[hov.i] : null;
  return (
    <div className="axc" style={{ height }}>
      <canvas role="img" aria-describedby={describedBy} aria-label={yTitle ?? "Mark chart"} ref={ref} onMouseMove={onMove} onMouseLeave={() => setHov(null)} />
      {hs && hp && (
        <div className="axc-read mono" style={inner ? undefined : { right: 26 }}>
          <span className="dim">{hs.name}</span>
          <span style={{ color: hs.color }}>
            {xfmt(hp.x)} · {yfmt(hp.y)}
          </span>
        </div>
      )}
    </div>
  );
}

/** Heatmap mark: rows x columns of numbers (null = no reading, drawn empty), value printed in the cell when it fits. */
export function CellHeatmap({
  rowLabels,
  colLabels,
  values,
  max,
  fmt = (v: number) => v.toFixed(0),
  tip,
  xTitle = "",
  color = "34, 211, 238",
  height,
  fill,
  ink,
  nullCell,
  fitText = false,
}: {
  rowLabels: string[];
  colLabels: string[];
  /** values[row][col]; null = no reading. */
  values: (number | null)[][];
  /** Value that gets the strongest colour (default: the largest value). */
  max?: number;
  fmt?: (v: number) => string;
  /** Extra text for the hover read-out of a cell (e.g. the I/O count behind the row). */
  tip?: (row: number, col: number) => string;
  xTitle?: string;
  /** r, g, b of the cell colour. */
  color?: string;
  height?: number;
  /** Optional cell fill for a value fraction t in 0..1 (replaces the rgba of `color`). */
  fill?: (t: number) => string;
  /** Optional text colour for a value fraction t in 0..1 (default: the theme text colour). */
  ink?: (t: number) => string;
  /** Optional for null cells: a mark drawn in the cell ("" for none) and the hover label. Without it, null cells are drawn as before. */
  nullCell?: (row: number, col: number) => { mark: string; label: string };
  /** Print the value only when its measured text fits the cell. */
  fitText?: boolean;
}) {
  const ref = useRef<HTMLCanvasElement>(null);
  const [hov, setHov] = useState<{ r: number; c: number } | null>(null);
  const rows = rowLabels.length;
  const cols = colLabels.length;
  const M = { l: Math.min(leftMargin(rowLabels) + 40, 230), r: 10, t: 6, b: xTitle ? 38 : 24 };
  const h = height ?? Math.max(90, rows * 22 + M.t + M.b);
  const flat = values.flat().filter((v): v is number => v != null && Number.isFinite(v));
  const vmax = Math.max(1e-9, max ?? (flat.length ? Math.max(...flat) : 1));
  const draw = () => {
    const cv = ref.current;
    if (!cv || rows <= 0 || cols <= 0) return;
    const s0 = setup(cv);
    if (!s0) return;
    const { g, W, H } = s0;
    const pw = Math.max(10, W - M.l - M.r);
    const ph = Math.max(10, H - M.t - M.b);
    const cw = pw / cols;
    const ch = ph / rows;
    axisStyle(g);
    const textCol = cssVar("--text", "#e8eef9");
    // fitText: all values print or none do, so the widest label decides (not each cell on its own)
    const fitAll = fitText ? flat.reduce((w, v) => Math.max(w, g.measureText(fmt(v)).width), 0) + 4 <= cw : false;
    for (let r = 0; r < rows; r++) {
      for (let c = 0; c < cols; c++) {
        const v = values[r]?.[c] ?? null;
        const x = M.l + c * cw;
        const y = M.t + r * ch;
        if (v == null || !Number.isFinite(v)) {
          if (nullCell) {
            const nc = nullCell(r, c);
            if (nc.mark) {
              g.fillStyle = cssVar("--muted", "#94a3b8");
              g.textAlign = "center";
              g.textBaseline = "middle";
              g.fillText(nc.mark, x + cw / 2, y + ch / 2);
            }
            continue;
          }
          g.fillStyle = "rgba(148,163,184,0.06)";
          g.fillRect(x, y, Math.max(1, cw - 1), Math.max(1, ch - 1));
          continue;
        }
        const t = Math.min(1, Math.max(0, v / vmax));
        g.fillStyle = fill ? fill(t) : `rgba(${color}, ${(0.12 + t * 0.78).toFixed(3)})`;
        g.fillRect(x, y, Math.max(1, cw - 1), Math.max(1, ch - 1));
        const label = fmt(v);
        if (fitText ? fitAll : cw >= 34) {
          g.fillStyle = ink ? ink(t) : textCol;
          g.textAlign = "center";
          g.textBaseline = "middle";
          g.fillText(label, x + cw / 2, y + ch / 2);
        }
      }
    }
    g.fillStyle = cssVar("--text", "#f1f3f8");
    g.textAlign = "right";
    g.textBaseline = "middle";
    for (let r = 0; r < rows; r++) g.fillText(rowLabels[r], M.l - 6, M.t + (r + 0.5) * ch);
    g.textAlign = "center";
    g.textBaseline = "top";
    const step = Math.max(1, Math.ceil(30 / Math.max(1, cw)));
    for (let c = 0; c < cols; c += step) g.fillText(colLabels[c], M.l + (c + 0.5) * cw, M.t + ph + 4);
    if (xTitle) {
      g.textBaseline = "bottom";
      g.fillText(xTitle, M.l + pw / 2, H - 2);
    }
    if (hov && hov.r < rows && hov.c < cols) {
      g.strokeStyle = textCol;
      g.lineWidth = 1.5;
      g.strokeRect(M.l + hov.c * cw + 0.5, M.t + hov.r * ch + 0.5, Math.max(1, cw - 2), Math.max(1, ch - 2));
    }
  };
  useEffect(draw);
  const drawRef = useRef(draw);
  drawRef.current = draw;
  useEffect(() => {
    const cv = ref.current;
    if (!cv) return;
    const ro = new ResizeObserver(() => drawRef.current());
    ro.observe(cv);
    return () => ro.disconnect();
  }, []);
  const onMove = (e: React.MouseEvent) => {
    const rect = ref.current!.getBoundingClientRect();
    const c = Math.floor(((e.clientX - rect.left - M.l) / Math.max(1, rect.width - M.l - M.r)) * cols);
    const r = Math.floor(((e.clientY - rect.top - M.t) / Math.max(1, rect.height - M.t - M.b)) * rows);
    setHov(c < 0 || c >= cols || r < 0 || r >= rows ? null : { r, c });
  };
  const hv = hov ? values[hov.r]?.[hov.c] ?? null : null;
  return (
    <div className="axc" style={{ height: h }}>
      <canvas role="img" aria-label={`Cell heat map, ${rowLabels.length} rows by ${colLabels.length} columns${rangeText(values.flat().filter((v): v is number => v != null), fmt)}`} ref={ref} onMouseMove={onMove} onMouseLeave={() => setHov(null)} />
      {hov && (
        <div className="axc-read mono">
          <span className="dim">
            {rowLabels[hov.r]} · {colLabels[hov.c]}
          </span>
          <span>
            {hv == null ? (nullCell ? nullCell(hov.r, hov.c).label : "no reading") : fmt(hv)}
            {tip ? ` · ${tip(hov.r, hov.c)}` : ""}
          </span>
        </div>
      )}
    </div>
  );
}
