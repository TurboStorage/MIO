import type { PtsReport } from "./types";
import { formatBs, hirCurves, iops3DPlot, isoBox, isoProject, oioCurve, wsatIopsVsWritten, xsrTimeline } from "./components/charts/viz/pts/ptsVizData";
import type { IopsCube } from "./components/charts/viz/pts/ptsVizData";

/**
 * The plots a SNIA PTS report shows, as plain SVG strings: the same markup goes into the app's report panel and into the
 * exported HTML report. Colours are CSS variables with fallbacks, so the export (no app stylesheet) still renders.
 * Every point carries a <title>, which browsers show on hover.
 */

const W = 640;
const H = 220;
const M = { l: 58, r: 14, t: 14, b: 34 };
const C = {
  line: "var(--read, #22d3ee)",
  fit: "var(--write, #fbb024)",
  mean: "var(--muted, #9aa1b5)",
  band: "var(--read, #22d3ee)",
  temp: "var(--mix, #8cb2d2)",
  grid: "var(--line, rgba(255,255,255,0.12))",
  text: "var(--muted, #9aa1b5)",
};

const esc = (s: string) => s.replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]!);
export const fmtNum = (v: number) => (Number.isInteger(v) || Math.abs(v) >= 1000 ? Math.round(v).toLocaleString("en-US") : Math.abs(v) >= 100 ? v.toFixed(0) : Math.abs(v) >= 10 ? v.toFixed(1) : v.toFixed(2));

/** About n round tick values covering lo..hi. */
export function ticks(lo: number, hi: number, n = 4): number[] {
  if (!(hi > lo)) return [lo];
  const raw = (hi - lo) / n;
  const mag = Math.pow(10, Math.floor(Math.log10(raw)));
  const f = raw / mag;
  const step = (f < 1.5 ? 1 : f < 3.5 ? 2 : f < 7.5 ? 5 : 10) * mag;
  const out: number[] = [];
  for (let v = Math.ceil(lo / step) * step; v <= hi + step * 1e-6; v += step) out.push(Math.round(v / step) * step);
  return out;
}

/** Least-squares line through (x, y): [slope, intercept]. */
export function fitLine(xs: number[], ys: number[]): [number, number] {
  const n = xs.length;
  const mx = xs.reduce((a, b) => a + b, 0) / n;
  const my = ys.reduce((a, b) => a + b, 0) / n;
  let sxy = 0;
  let sxx = 0;
  for (let i = 0; i < n; i++) {
    sxy += (xs[i] - mx) * (ys[i] - my);
    sxx += (xs[i] - mx) ** 2;
  }
  const m = sxx ? sxy / sxx : 0;
  return [m, my - m * mx];
}

interface Frame {
  x: (v: number) => number;
  y: (v: number) => number;
  svg: string[];
}

/** Axes, grid and labels for x in [x0, x1] and y in [y0, y1]; returns the scales and the markup so far. */
function frame(x0: number, x1: number, y0: number, y1: number, xLabel: string, yLabel: string, xTicks: number[], yFmt: (v: number) => string = fmtNum): Frame {
  const pw = W - M.l - M.r;
  const ph = H - M.t - M.b;
  const x = (v: number) => M.l + (x1 > x0 ? ((v - x0) / (x1 - x0)) * pw : pw / 2);
  const y = (v: number) => M.t + ph - (y1 > y0 ? ((v - y0) / (y1 - y0)) * ph : ph / 2);
  const svg: string[] = [];
  for (const t of ticks(y0, y1)) {
    svg.push(`<line x1="${M.l}" x2="${W - M.r}" y1="${y(t)}" y2="${y(t)}" stroke="${C.grid}" stroke-width="1"/>`);
    svg.push(`<text x="${M.l - 6}" y="${y(t) + 3.5}" text-anchor="end" font-size="11" fill="${C.text}">${yFmt(t)}</text>`);
  }
  for (const t of xTicks) svg.push(`<text x="${x(t)}" y="${H - M.b + 14}" text-anchor="middle" font-size="11" fill="${C.text}">${fmtNum(t)}</text>`);
  svg.push(`<text x="${M.l + pw / 2}" y="${H - 4}" text-anchor="middle" font-size="11" fill="${C.text}">${esc(xLabel)}</text>`);
  svg.push(`<text transform="translate(12 ${M.t + ph / 2}) rotate(-90)" text-anchor="middle" font-size="11" fill="${C.text}">${esc(yLabel)}</text>`);
  return { x, y, svg };
}

const wrap = (title: string, body: string[], legend: [string, string, boolean?][] = [], table = "") =>
  `<figure style="margin:12px 0"><figcaption style="font-size:12px;font-weight:600;margin-bottom:2px">${esc(title)}</figcaption>` +
  (legend.length
    ? `<div style="font-size:11px;color:${C.text};display:flex;gap:16px;flex-wrap:wrap">${legend
        .map(([l, c, dashed]) => `<span><svg width="18" height="8"><line x1="0" x2="18" y1="4" y2="4" stroke="${c}" stroke-width="2"${dashed ? ' stroke-dasharray="4 3"' : ""}/></svg> ${esc(l)}</span>`)
        .join("")}</div>`
    : "") +
  `<svg viewBox="0 0 ${W} ${H}" width="100%" style="max-width:${W}px;display:block" role="img" aria-label="${esc(title)}">${body.join("")}</svg>${table}</figure>`;

/** A plot the report cannot draw: the same frame with the missing input named where the plot would be. A gap is never drawn as zero. */
const gapFigure = (title: string, reason: string) => wrap(title, [`<text x="${M.l + 6}" y="${M.t + 12}" font-size="11" fill="${C.text}">${esc(reason)}</text>`]);

/** The data table under a plot, in the figure: the same cell style for every plot. */
const dataTable = (head: string[], rows: string[][]) => {
  const cell = `text-align:left;padding:4px 8px;border-bottom:1px solid ${C.grid};font-variant-numeric:tabular-nums`;
  return `<table style="width:100%;max-width:${W}px;border-collapse:collapse;font-size:12px;margin-top:8px"><thead><tr>${head.map((h) => `<th style="${cell}">${esc(h)}</th>`).join("")}</tr></thead><tbody>${rows
    .map((r) => `<tr>${r.map((c) => `<td style="${cell}">${esc(c)}</td>`).join("")}</tr>`)
    .join("")}</tbody></table>`;
};

const roundTicks = (n: number) => (n <= 12 ? Array.from({ length: n }, (_, i) => i + 1) : ticks(1, n, 6).filter((t) => t >= 1 && Number.isInteger(t)));

/** Steady state plot for one tracking variable: the per-round values, the window mean, ±10% of it (the 20% range limit) and the best-fit line. */
export function steadyStateSvg(rep: PtsReport, t: PtsReport["tracked"][number]): string {
  const n = t.rounds.length;
  if (!n) return "";
  const w = t.window;
  const vals = [...t.rounds, ...(w ? [w.mean * 0.9, w.mean * 1.1] : [])];
  let lo = Math.min(...vals);
  let hi = Math.max(...vals);
  const pad = (hi - lo || hi || 1) * 0.15;
  lo = Math.max(0, lo - pad);
  hi += pad;
  const f = frame(0.7, n + 0.3, lo, hi, "Round", rep.metric, roundTicks(n));
  const b = f.svg;
  if (w) {
    const xa = f.x(w.first_round - 0.3);
    const xb = f.x(w.last_round + 0.3);
    b.push(`<rect x="${xa}" y="${f.y(w.mean * 1.1)}" width="${xb - xa}" height="${f.y(w.mean * 0.9) - f.y(w.mean * 1.1)}" fill="${C.band}" opacity="0.12"/>`);
    b.push(`<line x1="${xa}" x2="${xb}" y1="${f.y(w.mean)}" y2="${f.y(w.mean)}" stroke="${C.mean}" stroke-width="1.5"/>`);
    const xs = Array.from({ length: w.last_round - w.first_round + 1 }, (_, i) => w.first_round + i);
    const [m, c] = fitLine(xs, xs.map((r) => t.rounds[r - 1]));
    b.push(`<line x1="${f.x(w.first_round)}" x2="${f.x(w.last_round)}" y1="${f.y(m * w.first_round + c)}" y2="${f.y(m * w.last_round + c)}" stroke="${C.fit}" stroke-width="2" stroke-dasharray="5 4"/>`);
  }
  b.push(`<polyline fill="none" stroke="${C.line}" stroke-width="2" points="${t.rounds.map((v, i) => `${f.x(i + 1)},${f.y(v)}`).join(" ")}"/>`);
  t.rounds.forEach((v, i) => b.push(`<circle cx="${f.x(i + 1)}" cy="${f.y(v)}" r="4" fill="${C.line}" stroke="var(--glass, #151720)" stroke-width="2"><title>Round ${i + 1}: ${fmtNum(v)} ${esc(rep.metric)}</title></circle>`));
  // r is the Pearson correlation of round against value over the window (2.1.24 record); null for a flat window.
  const r = w ? `, r ${w.correlation == null ? "undefined (flat window)" : w.correlation.toFixed(3)}` : "";
  const note = w ? `Rounds ${w.first_round}–${w.last_round}: range ${w.range_pct.toFixed(1)}% (limit 20%), slope ${w.slope_pct.toFixed(1)}% (limit 10%)${r}, ${w.steady ? "steady" : "not steady"}` : "Fewer than 5 rounds: no measurement window";
  b.push(`<text x="${M.l + 6}" y="${M.t + 12}" font-size="11" fill="${C.text}">${esc(note)}</text>`);
  return wrap(`Steady state: ${t.name}`, b, w ? [[t.name, C.line], ["window mean", C.mean], ["best-fit line", C.fit, true]] : []);
}

/** What each cell is measured by: latency tests by average response time, throughput tests by MB/s, the rest by IOPS. */
export function cellMetric(rep: PtsReport): { label: string; of: (c: PtsReport["rounds"][number][number]) => number } {
  if (rep.test.toLowerCase().includes("latency")) return { label: "Average response time (µs)", of: (c) => c.avg_latency_us };
  if (rep.test.toLowerCase().includes("throughput")) return { label: "MB/s", of: (c) => c.mb_s / 1e6 };
  return { label: "IOPS", of: (c) => c.iops };
}

/** Measurement Window averages, one horizontal bar per cell. */
export function windowBarsSvg(rep: PtsReport): string {
  const mw = rep.measurement_window;
  const win = mw ? rep.rounds.slice(mw[0] - 1, mw[1]) : rep.rounds.slice(-1);
  if (!win.length || !win[0].length) return "";
  const { label, of } = cellMetric(rep);
  const cells = win[0].map((c, i) => ({ name: c.name.replace(/^PTS \w+ /, ""), v: win.reduce((a, r) => a + of(r[i]), 0) / win.length }));
  const rowH = 18;
  const lw = 150;
  const h = cells.length * rowH + 30;
  const max = Math.max(...cells.map((c) => c.v)) || 1;
  const pw = W - lw - 70;
  const body = cells.map((c, i) => {
    const y = 6 + i * rowH;
    const bw = Math.max(2, (c.v / max) * pw);
    return `<text x="${lw - 6}" y="${y + 12}" text-anchor="end" font-size="11" fill="${C.text}">${esc(c.name)}</text>` +
      `<rect x="${lw}" y="${y + 2}" width="${bw}" height="${rowH - 6}" rx="2" fill="${C.line}"><title>${esc(c.name)}: ${fmtNum(c.v)} ${esc(label)}</title></rect>` +
      `<text x="${lw + bw + 6}" y="${y + 12}" font-size="11" fill="var(--text, #e2e8f0)">${fmtNum(c.v)}</text>`;
  });
  body.push(`<text x="${lw}" y="${h - 6}" font-size="11" fill="${C.text}">${esc(label)}${mw ? `, average of Rounds ${Number(mw[0])}–${Number(mw[1])}` : ", last round (no measurement window)"}</text>`);
  return `<figure style="margin:12px 0"><figcaption style="font-size:12px;font-weight:600;margin-bottom:2px">Measurement Window averages per cell</figcaption><svg viewBox="0 0 ${W} ${h}" width="100%" style="max-width:${W}px;display:block" role="img" aria-label="Measurement Window averages per cell">${body.join("")}</svg></figure>`;
}

/** Drive temperature (NVMe health log) after every step. */
export function temperatureSvg(rep: PtsReport): string {
  const temps = rep.step_temps_c ?? [];
  if (temps.length < 2) return "";
  const vs = temps.map(([, t]) => t);
  const lo = Math.floor(Math.min(...vs) - 2);
  const hi = Math.ceil(Math.max(...vs) + 2);
  const f = frame(1, temps.length, lo, hi, "Step (pre-fill, then every cell in order)", "Temperature (°C)", ticks(1, temps.length, 6).filter((t) => t >= 1 && Number.isInteger(t)));
  const b = f.svg;
  b.push(`<polyline fill="none" stroke="${C.temp}" stroke-width="2" points="${vs.map((v, i) => `${f.x(i + 1)},${f.y(v)}`).join(" ")}"/>`);
  temps.forEach(([name, v], i) => b.push(`<circle cx="${f.x(i + 1)}" cy="${f.y(v)}" r="6" fill="transparent"><title>${esc(name)}: ${v.toFixed(0)} °C</title></circle>`));
  const hb = rep.health_before;
  const ha = rep.health_after;
  if (hb && ha) {
    const d = ha.thermal_throttle_events[0] - hb.thermal_throttle_events[0] + ha.thermal_throttle_events[1] - hb.thermal_throttle_events[1];
    b.push(`<text x="${M.l + 6}" y="${M.t + 12}" font-size="11" fill="${C.text}">${d ? `${d} thermal throttle event(s) during the run` : "No thermal throttling during the run"}</text>`);
  }
  return wrap("Drive temperature after every step", b);
}

/** WSAT: IOPS per minute of continuous writing. */
export function wsatSvg(rep: PtsReport): string {
  const m = rep.wsat_minutes;
  if (m.length < 2) return "";
  const f = frame(1, m.length, 0, Math.max(...m) * 1.1, "Minute", "IOPS", ticks(1, m.length, 6).filter((t) => t >= 1 && Number.isInteger(t)));
  f.svg.push(`<polyline fill="none" stroke="${C.line}" stroke-width="2" points="${m.map((v, i) => `${f.x(i + 1)},${f.y(v)}`).join(" ")}"/>`);
  return wrap("Write Saturation: IOPS per minute", f.svg);
}

/** WSAT: IOPS against total gigabytes written (plot 10-2, "tgbw") or total drive writes (plot 10-3, "drive_writes"). */
export function wsatWrittenSvg(rep: PtsReport, axis: "tgbw" | "drive_writes"): string {
  const d = wsatIopsVsWritten(rep, axis);
  if (d.status === "gap" || d.data.length < 2) return "";
  const pts = d.data;
  const xMax = pts[pts.length - 1].x;
  const iopsMax = Math.max(...pts.map((p) => p.iops)) * 1.1;
  const xLabel = axis === "tgbw" ? "Total gigabytes written (GB)" : "Total drive writes";
  const f = frame(0, xMax, 0, iopsMax, xLabel, "IOPS", ticks(0, xMax, 6));
  f.svg.push(`<polyline fill="none" stroke="${C.line}" stroke-width="2" points="${pts.map((p) => `${f.x(p.x)},${f.y(p.iops)}`).join(" ")}"/>`);
  return wrap(axis === "tgbw" ? "Write Saturation: IOPS v total GB written (10-2)" : "Write Saturation: IOPS v total drive writes (10-3)", f.svg);
}

/**
 * Plot 7-5 (IOPS 3D, 7.3.6.3): block size (x) by R/W mix (y), the height of each bar is its IOPS over the measurement
 * window. Isometric bars, drawn back to front; a cell with no measurement is a dashed outline on the base. IOPS test only.
 */
export function iops3DSvg(rep: PtsReport): string {
  if (!/^IOPS\b/.test(rep.test)) return ""; // the engine writes "IOPS"; a longer label such as "IOPS (clause 7.3.6)" is the same test
  const d = iops3DPlot(rep);
  if (d.status === "gap") return "";
  return cubeSvg(d.data, d.takeaway, false);
}

function cubeSvg(cube: IopsCube, takeaway: string, cpu: boolean): string {
  const unit = cpu ? "% CPU" : "IOPS";
  const caption = cpu ? "System CPU utilization by worker count and queue depth" : "IOPS 3D: block size x R/W mix x IOPS (7-5)";
  // The cube is about as tall as it is wide, so the frame is near square and the drawing is centred in it. Axis labels sit
  // on the two front edges (y = nY for block size, x = nX for the mix), outside the bars, never behind them.
  const VW = 640;
  const VH = 440;
  const padX = 72; // room for the longest edge label ("1024 KiB", "100% R")
  const padTop = 36; // the takeaway line
  const padBottom = 40; // the axis caption
  const nX = cube.sizes.length;
  const nY = cube.mixes.length;
  const H = Math.max(nX, nY) * 0.75;
  const LABEL_OUT = 0.45; // label anchors this far outside the front edges, in cell units
  const extent: { x: number; y: number }[] = [];
  for (const x of [0, nX]) for (const y of [0, nY]) for (const z of [0, H]) extent.push(isoProject(x, y, z));
  extent.push(isoProject(0, nY + LABEL_OUT, 0), isoProject(nX + LABEL_OUT, 0, 0), isoProject(nX + LABEL_OUT, nY + LABEL_OUT, 0));
  const x0 = Math.min(...extent.map((p) => p.x));
  const x1 = Math.max(...extent.map((p) => p.x));
  const y0 = Math.min(...extent.map((p) => p.y));
  const y1 = Math.max(...extent.map((p) => p.y));
  const s = Math.min((VW - 2 * padX) / (x1 - x0), (VH - padTop - padBottom) / (y1 - y0));
  const ox = (VW - (x1 - x0) * s) / 2;
  const oy = padTop + (VH - padTop - padBottom - (y1 - y0) * s) / 2;
  const T = (p: { x: number; y: number }) => ({ x: ox + (p.x - x0) * s, y: oy + (p.y - y0) * s });
  const poly = (pts: { x: number; y: number }[]) => pts.map((p) => `${T(p).x.toFixed(1)},${T(p).y.toFixed(1)}`).join(" ");
  const order = cube.cells
    .map((c) => ({ c, ix: cube.sizes.indexOf(c.bs), iy: cube.mixes.indexOf(c.read_pct) }))
    .sort((a, b) => a.ix + a.iy - (b.ix + b.iy));
  const b: string[] = [];
  for (const { c, ix, iy } of order) {
    const label = cpu ? `TC${c.bs}, QD${c.read_pct}` : `${formatBs(c.bs)}, ${c.read_pct}% read`;
    if (c.iops === null) {
      const base = isoBox(ix + 0.1, ix + 0.9, iy + 0.1, iy + 0.9, 0, 0);
      b.push(`<polygon points="${poly(base.top)}" fill="none" stroke="${C.grid}" stroke-dasharray="3 3"><title>${esc(label)}: not measured in the window (gap)</title></polygon>`);
      continue;
    }
    const frac = cube.maxIops > 0 ? c.iops / cube.maxIops : 0;
    const box = isoBox(ix + 0.1, ix + 0.9, iy + 0.1, iy + 0.9, 0, frac * H);
    b.push(
      `<g><title>${esc(label)}: ${fmtNum(c.iops)} ${unit}</title>` +
        `<polygon points="${poly(box.sideX)}" fill="${C.band}" fill-opacity="0.35"/>` +
        `<polygon points="${poly(box.sideY)}" fill="${C.band}" fill-opacity="0.6"/>` +
        `<polygon points="${poly(box.top)}" fill="${C.line}" fill-opacity="${(0.35 + 0.65 * frac).toFixed(2)}"/></g>`,
    );
  }
  cube.sizes.forEach((sz, ix) => {
    const p = T(isoProject(ix + 0.5, nY + LABEL_OUT, 0));
    b.push(`<text x="${p.x.toFixed(1)}" y="${(p.y + 4).toFixed(1)}" text-anchor="end" font-size="11" fill="${C.text}">${cpu ? "TC" + Number(sz) : esc(formatBs(sz))}</text>`);
  });
  cube.mixes.forEach((m, iy) => {
    const p = T(isoProject(nX + LABEL_OUT, iy + 0.5, 0));
    b.push(`<text x="${p.x.toFixed(1)}" y="${(p.y + 4).toFixed(1)}" text-anchor="start" font-size="11" fill="${C.text}">${cpu ? "QD" + Number(m) : Number(m) + "% R"}</text>`);
  });
  b.push(`<text x="${VW / 2}" y="16" text-anchor="middle" font-size="11" fill="${C.text}">${esc(takeaway)}</text>`);
  b.push(`<text x="${VW / 2}" y="${VH - 12}" text-anchor="middle" font-size="11" fill="${C.text}">${cpu ? "TC (left), QD (right), system CPU % (height)" : "block size (left edge), R/W mix (right edge), IOPS (height, peak " + fmtNum(cube.maxIops) + ")"}</text>`);
  return (
    `<figure style="margin:12px 0"><figcaption style="font-size:12px;font-weight:600;margin-bottom:2px">${caption}</figcaption>` +
    `<svg viewBox="0 0 ${VW} ${VH}" width="100%" style="max-width:${VW}px;display:block" role="img" aria-label="${cpu ? caption : "IOPS 3D plot: block size by read mix"}, peak ${fmtNum(cube.maxIops)} ${unit}">${b.join("")}</svg></figure>`
  );
}

/** Every plot this report has, in report order. */
/**
 * CBW / DIRTH: IOPS v total OIO over the measurement window (plots 13-18, 14-x), with the MaxIOPS, MidIOPS and MinIOPS
 * points the histograms were taken at. Empty when the run recorded no sweep.
 */
export function oioCurveSvg(rep: PtsReport): string {
  const d = oioCurve(rep);
  const sweep = /^(DIRTH|Composite Block Size)\b/.test(rep.test);
  if (d.status === "gap") return sweep ? gapFigure("IOPS v total OIO (13-18)", d.reason) : "";
  if (d.data.points.length < 2) return sweep ? gapFigure("IOPS v total OIO (13-18)", "The sweep recorded fewer than two points.") : "";
  const pts = d.data.points;
  // TOIO runs from 1 to 1024 in doubling steps, so the axis is log2: every sweep point gets its own room.
  const lx = (o: number) => Math.log2(Math.max(1, o));
  const xLo = lx(Math.min(...pts.map((p) => p.oio)));
  const xHi = Math.max(xLo + 1, lx(Math.max(...pts.map((p) => p.oio))));
  const yMax = Math.max(...pts.map((p) => p.iops)) * 1.15;
  const f = frame(xLo, xHi, 0, yMax, "Total outstanding I/O (TC x QD, log scale)", "IOPS", []);
  for (let e = Math.ceil(xLo); e <= Math.floor(xHi); e++) f.svg.push(`<text x="${f.x(e).toFixed(1)}" y="${H - M.b + 14}" text-anchor="middle" font-size="11" fill="${C.text}">${fmtNum(2 ** e)}</text>`);
  f.svg.push(`<polyline fill="none" stroke="${C.line}" stroke-width="2" points="${pts.map((p) => `${f.x(lx(p.oio)).toFixed(1)},${f.y(p.iops).toFixed(1)}`).join(" ")}"/>`);
  for (const p of pts) f.svg.push(`<circle cx="${f.x(lx(p.oio)).toFixed(1)}" cy="${f.y(p.iops).toFixed(1)}" r="2.5" fill="${C.line}"><title>TOIO ${p.oio}: ${fmtNum(p.iops)} IOPS</title></circle>`);
  for (const m of d.data.markers) {
    const x = f.x(lx(m.oio));
    const y = f.y(m.iops);
    f.svg.push(`<circle cx="${x.toFixed(1)}" cy="${y.toFixed(1)}" r="5" fill="none" stroke="${C.fit}" stroke-width="2"><title>${esc(m.name)}: TOIO ${m.oio}, ${fmtNum(m.iops)} IOPS</title></circle>`);
    const anchor = x > W - M.r - 40 ? "end" : x < M.l + 40 ? "start" : "middle";
    f.svg.push(`<text x="${x.toFixed(1)}" y="${(y - 9).toFixed(1)}" text-anchor="${anchor}" font-size="11" fill="${C.text}">${esc(m.name)}</text>`);
  }
  return wrap(`IOPS v total OIO: ${d.takeaway}`, f.svg, [["IOPS per TC x QD cell", C.line], ["MaxIOPS / MidIOPS / MinIOPS points", C.fit]]);
}

/**
 * Response-time histograms (plots 9-4, 13-13, 14-11): one plot per histogram the run recorded, under the engine's own
 * name (point, TC, QD, TOIO and maximum response time). Bins are log-spaced, so the time axis is logarithmic.
 */
export function responseHistogramSvgs(rep: PtsReport): string[] {
  return (rep.pts_histograms ?? []).map((h) => {
    const bins = h.bins.filter((b) => b.hi_us > b.lo_us && b.lo_us > 0);
    if (bins.length === 0) return "";
    const lo = Math.log10(bins[0].lo_us);
    const hi = Math.log10(bins[bins.length - 1].hi_us);
    const maxCount = Math.max(...bins.map((b) => b.count));
    const decades: number[] = [];
    for (let e = Math.ceil(lo); e <= Math.floor(hi); e++) decades.push(e);
    const compactCount = (v: number) => (v >= 1e6 ? `${+(v / 1e6).toFixed(1)}M` : v >= 1e3 ? `${Math.round(v / 1e3)}k` : fmtNum(v));
    const f = frame(lo, hi, 0, maxCount * 1.1, "Response time (µs, log scale)", "I/O count", [], compactCount);
    for (const e of decades) f.svg.push(`<text x="${f.x(e).toFixed(1)}" y="${H - M.b + 14}" text-anchor="middle" font-size="11" fill="${C.text}">${fmtNum(10 ** e)}</text>`);
    for (const b of bins) {
      if (b.count === 0) continue;
      const x0 = f.x(Math.log10(b.lo_us));
      const x1 = f.x(Math.log10(b.hi_us));
      const y = f.y(b.count);
      f.svg.push(`<rect x="${x0.toFixed(1)}" y="${y.toFixed(1)}" width="${Math.max(0.5, x1 - x0).toFixed(1)}" height="${(f.y(0) - y).toFixed(1)}" fill="${C.band}" fill-opacity="0.7"><title>${b.lo_us.toFixed(1)}-${b.hi_us.toFixed(1)} µs: ${fmtNum(b.count)}</title></rect>`);
    }
    const n = bins.reduce((a, b) => a + b.count, 0);
    return wrap(`Response time histogram: ${h.name} (${fmtNum(n)} I/Os)`, f.svg);
  });
}

/** The dashed baseline (pre-conditioning steady-state mean) across a HIR plot. */
const hirBaseline = (f: Frame, baselineMean: number | null) =>
  baselineMean === null
    ? []
    : [`<line x1="${M.l}" x2="${W - M.r}" y1="${f.y(baselineMean).toFixed(1)}" y2="${f.y(baselineMean).toFixed(1)}" stroke="${C.mean}" stroke-width="1.5" stroke-dasharray="4 3"><title>Baseline: pre-conditioning steady-state mean ${fmtNum(baselineMean)} IOPS</title></line>`];

/**
 * HIR, clause 11.3.2.1 (plot 11-1): pre-conditioning IOPS v time, with the steady-state baseline. Plot 11-2 (the
 * steady-state measurement) is the tracked-variable plot drawn from rep.tracked. Only the Host Idle Recovery test draws it.
 */
export function hirPreconditioningSvg(rep: PtsReport): string {
  if (!/^Host Idle Recovery\b/.test(rep.test)) return "";
  const title = "HIR pre-conditioning IOPS v time (plot 11-1)";
  const d = hirCurves(rep);
  if (d.status === "gap") return gapFigure(title, d.reason);
  const { pre, baselineMean } = d.data;
  if (pre.length < 2) return gapFigure(title, "The HIR pre-conditioning series holds fewer than two samples.");
  const tMin = pre[0].t;
  const tMax = pre[pre.length - 1].t;
  const yMax = Math.max(...pre.map((p) => p.iops), baselineMean ?? 0) * 1.1;
  const f = frame(tMin, tMax, 0, yMax, "Test time (s)", "IOPS", ticks(tMin, tMax));
  const b = [...f.svg, ...hirBaseline(f, baselineMean)];
  b.push(`<polyline fill="none" stroke="${C.line}" stroke-width="2" points="${pre.map((p) => `${f.x(p.t).toFixed(1)},${f.y(p.iops).toFixed(1)}`).join(" ")}"/>`);
  return wrap(title, b, [["Pre-conditioning IOPS", C.line], ...(baselineMean !== null ? ([["Baseline (steady-state mean)", C.mean, true]] as [string, string, boolean][]) : [])]);
}

/**
 * HIR, clause 11.3.2.3 (plot 11-3): IOPS v time for all wait states, each with its return to baseline, against the
 * pre-conditioning baseline. The table's means are MapIO's summary of the same samples. Only Host Idle Recovery draws it.
 */
export function hirCurvesSvg(rep: PtsReport): string {
  if (!/^Host Idle Recovery\b/.test(rep.test)) return "";
  const title = "HIR IOPS v time, all wait states (plot 11-3)";
  const d = hirCurves(rep);
  if (d.status === "gap") return gapFigure(title, d.reason);
  const { curves, baselineMean } = d.data;
  const all = curves.flatMap((c) => c.points);
  if (all.length === 0) return gapFigure(title, "The HIR wait-state series hold no samples.");
  const tMin = Math.min(...all.map((p) => p.t));
  const tMax = Math.max(...all.map((p) => p.t));
  const yMax = Math.max(...all.map((p) => p.iops), baselineMean ?? 0) * 1.1;
  const f = frame(tMin, tMax, 0, yMax, "Test time (s)", "IOPS", ticks(tMin, tMax));
  const b = [...f.svg, ...hirBaseline(f, baselineMean)];
  for (const c of curves) {
    if (c.points.length === 0) continue;
    b.push(`<g><title>${esc(c.name)}</title><polyline fill="none" stroke="${C.fit}" stroke-width="2" points="${c.points.map((p) => `${f.x(p.t).toFixed(1)},${f.y(p.iops).toFixed(1)}`).join(" ")}"/></g>`);
    const first = c.points[0];
    b.push(`<text x="${f.x(first.t).toFixed(1)}" y="${(f.y(first.iops) - 6).toFixed(1)}" font-size="11" fill="${C.text}">${esc(c.name)}</text>`);
  }
  const pct = (v: number | null) => (v === null || baselineMean === null ? "gap" : `${Math.round((v / baselineMean) * 100)}%`);
  const table = dataTable(
    ["Wait state", "Burst IOPS, mean", "vs baseline", "Return-to-baseline IOPS, mean", "vs baseline"],
    curves.map((c) => [c.name, c.burstMeanIops === null ? "gap" : fmtNum(c.burstMeanIops), pct(c.burstMeanIops), c.returnMeanIops === null ? "gap" : fmtNum(c.returnMeanIops), pct(c.returnMeanIops)]),
  );
  return wrap(`${title}: ${d.takeaway}`, b, [["Wait state: bursts, then return to baseline", C.fit], ...(baselineMean !== null ? ([["Baseline (steady-state mean)", C.mean, true]] as [string, string, boolean][]) : [])], table);
}

/**
 * XSR, clause 12.3 (plots 12-1 to 12-3): the segments laid end to end by their minutes, the bandwidth-recovery marker
 * (segment two's end plus the recovery time) and the segment table. Only the Cross Stimulus Recovery test draws it;
 * any other test returns "".
 */
export function xsrTimelineSvg(rep: PtsReport): string {
  if (!/^Cross Stimulus Recovery\b/.test(rep.test)) return "";
  const title = "XSR timeline (12.3)";
  const d = xsrTimeline(rep);
  if (d.status === "gap") return gapFigure(title, d.reason);
  const { segments, bwRecovery, series } = d.data;
  const total = segments[segments.length - 1].endMin;
  // Plots 12-1 to 12-3 are bandwidth and latency over time: the measured MB/s per minute is the line, the segments are the bands behind it.
  const pts = series.flatMap((x) => x.points);
  const yMax = Math.max(...pts.map((p) => p.mbS), ...segments.map((x) => x.peakMbS), 1) * 1.1;
  const f = frame(0, total, 0, yMax, "Test time (min)", "MB/s", [0, ...segments.map((x) => x.endMin)]);
  const fills = [C.mean, C.band, C.fit];
  const b: string[] = [];
  const top = M.t;
  const bottom = H - M.b;
  segments.forEach((x, i) => {
    const x0 = f.x(x.startMin);
    const x1 = f.x(x.endMin);
    b.push(`<rect x="${x0.toFixed(1)}" y="${top}" width="${Math.max(0, x1 - x0).toFixed(1)}" height="${bottom - top}" fill="${fills[i % 3]}" opacity="0.10"><title>${esc(x.name)}: peak ${fmtNum(x.peakMbS)} MB/s, peak average ${fmtNum(x.peakAvgUs)} µs, peak max ${fmtNum(x.peakMaxUs)} µs</title></rect>`);
    b.push(`<text x="${((x0 + x1) / 2).toFixed(1)}" y="${top + 12}" text-anchor="middle" font-size="11" fill="${C.text}">${esc(x.name)}</text>`);
  });
  b.push(...f.svg);
  for (const x of series) {
    if (x.points.length < 2) continue;
    b.push(`<g><title>${esc(x.name)}</title><polyline fill="none" stroke="${C.line}" stroke-width="2" points="${x.points.map((p) => `${f.x(p.min).toFixed(1)},${f.y(p.mbS).toFixed(1)}`).join(" ")}"/></g>`);
  }
  if (pts.length < 2) b.push(`<text x="${M.l + 6}" y="${top + 28}" font-size="11" fill="${C.text}">No per-minute XSR samples in this report: segment peaks are in the table.</text>`);
  if (bwRecovery) {
    const bx = f.x(bwRecovery.atMin).toFixed(1);
    b.push(`<line x1="${bx}" x2="${bx}" y1="${top}" y2="${bottom}" stroke="${C.fit}" stroke-width="2" stroke-dasharray="4 3"><title>BW recovered ${fmtNum(bwRecovery.secs)} s after segment two ends</title></line>`);
  }
  const table = dataTable(
    ["Segment", "Peak MB/s", "Peak avg latency (µs)", "Peak max latency (µs)"],
    [
      ...segments.map((s) => [s.name, fmtNum(s.peakMbS), fmtNum(s.peakAvgUs), fmtNum(s.peakMaxUs)]),
      ["BW recovery (segment 2 end to segment 3 peak), s", bwRecovery ? fmtNum(bwRecovery.secs) : "gap", "", ""],
    ],
  );
  return wrap(`${title}: ${d.takeaway}`, b, [["MB/s per minute", C.line], ...(bwRecovery ? ([["BW recovered", C.fit, true]] as [string, string, boolean][]) : [])], table);
}

type XY = { x: number; y: number; label?: string };
function demandLines(title: string, xLabel: string, yLabel: string, groups: [string, XY[]][]): string {
  const colors = [C.line,C.fit,C.temp,"#16a34a","#e34d4d","#f97316","#64748b"];
  const points = groups.flatMap(([, data]) => data);
  if (!points.length) return "";
  const maxX = points.reduce((v,p) => Math.max(v,p.x),1);
  const maxY = points.reduce((v,p) => Math.max(v,p.y),1);
  const f = frame(0,maxX,0,maxY*1.12,xLabel,yLabel,ticks(0,maxX,6));
  groups.forEach(([,data],i) => {
    const color = colors[i % colors.length];
    f.svg.push(`<polyline fill="none" stroke="${color}" stroke-width="1.6" points="${data.map(p=>f.x(p.x)+","+f.y(p.y)).join(" ")}"/>`);
    for (const p of data) {
      const x = f.x(p.x), y = f.y(p.y);
      f.svg.push(`<circle cx="${x}" cy="${y}" r="2.2" fill="${color}"><title>${fmtNum(p.x)}, ${fmtNum(p.y)}</title></circle>`);
      if (p.label) f.svg.push(`<text x="${x}" y="${y-6}" fill="${C.text}" font-size="10" text-anchor="${p.x > maxX/2 ? "end" : "start"}">${esc(p.label)}</text>`);
    }
  });
  return wrap(title, f.svg, groups.map(([name],i) => [name,colors[i%colors.length]]));
}

/** The report and the engine keep sweep cells in the same descending TOIO order. */
export function demandPlots(rep: PtsReport): string[] {
  const points = rep.pts_oio_curve;
  if (!points || points.length !== 49) return [];
  const levels = [1,2,4,6,8,16,32];
  const groups = levels.map(tc => points.filter(p => p.tc === tc).sort((a,b) => a.qd-b.qd));
  if (groups.some(g => g.length !== levels.length || g.some((p,i) => p.qd !== levels[i]))) return [gapFigure("Demand sweep","Incomplete TC/QD matrix")];
  const out: string[] = [];
  for (const s of rep.series ?? []) {
    if (!/pre-conditioning|pre-write/i.test(s.name)) continue;
    out.push(demandLines(s.name,"Elapsed seconds","IOPS",[["IOPS",s.samples.map(p=>({x:p.elapsed_s,y:p.iops}))]]));
  }
  const rounds = rep.rounds ?? [];
  if (rounds.length && rounds.every(r => r.length === 49)) {
    out.push(demandLines("Demand variation at TC32","Round","IOPS",groups[6].map(p => {
      const index = points.indexOf(p);
      return ["QD"+p.qd,rounds.map((r,i) => ({x:i+1,y:r[index].iops}))];
    })));
  }
  out.push(demandLines("Demand variation","Queue depth","IOPS",groups.map((g,i) => ["TC"+levels[i],g.map(p => ({x:p.qd,y:p.iops}))])));
  out.push(demandLines("Demand intensity","IOPS","Mean ms",groups.map((g,i) => ["TC"+levels[i],g.map(p => ({
    x:p.iops,y:p.art_us/1000,label:rep.pts_iops_markers?.filter(m => m.toio === p.toio && m.iops === p.iops).map(m=>m.name).join(", ")
  }))])));
  const window = rep.measurement_window;
  if (!window) return [...out,gapFigure("System CPU utilization","No measurement window")];
  const range = rounds.slice(window[0]-1,window[1]);
  const cells = points.map((p,i) => {
    const values = range.map(r => r[i]?.sys_cpu_pct).filter((v): v is number => v != null && Number.isFinite(v));
    const pct = values.length === 5 && range.length === 5 ? values.reduce((a,b) => a+b,0)/5 : null;
    return {bs:p.tc, read_pct:p.qd, iops:pct, mb_s:null, avg_latency_us:null, max_latency_us:null, rounds:values.length};
  });
  if (cells.every(c => c.iops == null)) out.push(gapFigure("System CPU utilization","No complete five-round CPU series"));
  else out.push(cubeSvg({cells,window,mixes:levels,sizes:levels,maxIops:100},"Measurement window · SYS_CPU · missing cells outlined",true));
  return out;
}

export function ptsChartsHtml(rep: PtsReport): string {
  return [
    ...rep.tracked.map((t) => steadyStateSvg(rep, t)),
    windowBarsSvg(rep),
    iops3DSvg(rep),
    wsatSvg(rep),
    wsatWrittenSvg(rep, "tgbw"),
    wsatWrittenSvg(rep, "drive_writes"),
    oioCurveSvg(rep),
    ...demandPlots(rep),
    hirPreconditioningSvg(rep),
    hirCurvesSvg(rep),
    xsrTimelineSvg(rep),
    ...responseHistogramSvgs(rep),
    temperatureSvg(rep),
  ]
    .filter(Boolean)
    .join("");
}
