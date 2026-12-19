// Pure data-prep for the SNIA PTS 2.0.2 report plots (clauses 7.3.6.3, 10.3.3, 2.1.24 steady state, 11.3, 12.3, 13.3,
// 14.4). No React, no DOM: every function takes a PtsReport (read-only, from src/types.ts) and returns either the plot
// data or a gap with its reason. A missing reading is a gap, never zero.
//
// Fields the engine does not record in PtsReport yet are declared in PtsVizExtras with the shape this module expects.
// When the engine adds them, the plot fills in with no change here. Until then the plot says which input is missing.
import type { PtsCellValue, PtsReport } from "../../../../types";

/** Inputs the PTS plots need that PtsReport does not carry yet. Optional: absent = the plot shows its gap. */
/** The engine's PtsReport now carries wsat_minute_bytes, pts_histograms, pts_oio_curve and pts_iops_markers. */
export type PtsVizReport = PtsReport;

export type PlotData<T> = { status: "ok"; data: T; takeaway: string } | { status: "gap"; reason: string };

export const STEADY_WINDOW_ROUNDS = 5;
/** 2.1.24 a): Max(y) - Min(y) within the window is no more than 20% of Ave(y). */
export const STEADY_RANGE_LIMIT_PCT = 20;
/** 2.1.24 b): the best-fit line's Max(y) - Min(y) within the window is within 10% of Ave(y). */
export const STEADY_SLOPE_LIMIT_PCT = 10;
/** Share of the mean that the range band draws on each side (20% total width). */
const BAND_HALF_PCT = STEADY_RANGE_LIMIT_PCT / 2;
const GB_DECIMAL = 1e9;

const gap = (reason: string): { status: "gap"; reason: string } => ({ status: "gap", reason });

// ---------------------------------------------------------------- 7.3.6.3 IOPS 3D and 7.3.6.2 2D table

export interface IopsCell {
  read_pct: number;
  bs: number;
  /** Average over the measurement window's rounds; null when the cell was never measured in the window (a gap). */
  iops: number | null;
  mb_s: number | null;
  avg_latency_us: number | null;
  max_latency_us: number | null;
  rounds: number;
}
export interface IopsCube {
  /** R/W mix values (read %), ascending. Y axis. */
  mixes: number[];
  /** Block sizes in bytes, ascending. X axis. */
  sizes: number[];
  /** One entry per (mix, size) element of the grid, row-major by mix then size. */
  cells: IopsCell[];
  window: [number, number];
  maxIops: number;
}

const mean = (xs: number[]): number => xs.reduce((a, b) => a + b, 0) / xs.length;

/** Rounds 1-based in measurement_window; rounds[] is zero-based. Returns the window's rounds or null. */
function windowRounds(r: PtsReport): { first: number; last: number; rounds: PtsCellValue[][] } | null {
  const w = r.measurement_window;
  if (!w) return null;
  const [first, last] = w;
  const rounds = r.rounds.slice(Math.max(0, first - 1), last);
  if (rounds.length === 0) return null;
  return { first, last, rounds };
}

/**
 * Plot 7-5 (3D) and Plot 7-3/7-4 (2D table): each element is the average of the cell over the five rounds of the
 * steady-state measurement window (7.3.6.1). Cells are keyed by (read %, block size).
 */
export function iops3DPlot(r: PtsReport): PlotData<IopsCube> {
  const w = windowRounds(r);
  if (!w) return gap("No steady-state measurement window in this report (measurement_window is null).");
  const acc = new Map<string, { read_pct: number; bs: number; n: number; iops: number; mb: number; avg: number; max: number }>();
  for (const round of w.rounds) {
    for (const c of round) {
      const k = `${c.read_pct}/${c.bs}`;
      const a = acc.get(k) ?? { read_pct: c.read_pct, bs: c.bs, n: 0, iops: 0, mb: 0, avg: 0, max: 0 };
      a.n += 1;
      a.iops += c.iops;
      a.mb += c.mb_s / 1e6; // the engine's mb_s is bytes per second
      a.avg += c.avg_latency_us;
      a.max = Math.max(a.max, c.max_latency_us);
      acc.set(k, a);
    }
  }
  if (acc.size === 0) return gap("The measurement window holds no cell values.");
  const all = [...acc.values()];
  const mixes = [...new Set(all.map((a) => a.read_pct))].sort((x, y) => x - y);
  const sizes = [...new Set(all.map((a) => a.bs))].sort((x, y) => x - y);
  const cells: IopsCell[] = [];
  for (const m of mixes) {
    for (const s of sizes) {
      const a = acc.get(`${m}/${s}`);
      cells.push(
        a
          ? { read_pct: m, bs: s, iops: a.iops / a.n, mb_s: a.mb / a.n, avg_latency_us: a.avg / a.n, max_latency_us: a.max, rounds: a.n }
          : { read_pct: m, bs: s, iops: null, mb_s: null, avg_latency_us: null, max_latency_us: null, rounds: 0 },
      );
    }
  }
  const measured = cells.filter((c) => c.iops !== null);
  const top = measured.reduce((best, c) => ((c.iops ?? 0) > (best.iops ?? 0) ? c : best), measured[0]);
  const maxIops = top.iops ?? 0;
  const missing = cells.length - measured.length;
  return {
    status: "ok",
    data: { mixes, sizes, cells, window: [w.first, w.last], maxIops },
    takeaway: `Peak ${Math.round(maxIops).toLocaleString("en-US")} IOPS at ${formatBs(top.bs)} ${top.read_pct}% read; ${measured.length} of ${cells.length} elements measured${missing ? ` (${missing} gaps)` : ""}`,
  };
}

/** Block size label: 512 B, 4 KiB, 128 KiB, 1 MiB. */
export function formatBs(bytes: number): string {
  if (bytes >= 1024 * 1024 && bytes % (1024 * 1024) === 0) return `${bytes / (1024 * 1024)} MiB`;
  if (bytes >= 1024 && bytes % 1024 === 0) return `${bytes / 1024} KiB`;
  return `${bytes} B`;
}

export interface IsoPoint {
  x: number;
  y: number;
}
export interface IsoBox {
  top: IsoPoint[];
  /** Face toward +x (the block-size side). */
  sideX: IsoPoint[];
  /** Face toward +y (the mix side). */
  sideY: IsoPoint[];
}
const COS30 = Math.cos(Math.PI / 6);
/** Oblique-isometric projection of world (x, y, z) with z up. Screen y grows downward. */
export function isoProject(x: number, y: number, z: number): IsoPoint {
  return { x: (x - y) * COS30, y: (x + y) * 0.5 - z };
}
/** Visible faces of the box [x0,x1]x[y0,y1]x[z0,z1] under isoProject. */
export function isoBox(x0: number, x1: number, y0: number, y1: number, z0: number, z1: number): IsoBox {
  const p = isoProject;
  return {
    top: [p(x0, y0, z1), p(x1, y0, z1), p(x1, y1, z1), p(x0, y1, z1)],
    sideX: [p(x1, y0, z0), p(x1, y1, z0), p(x1, y1, z1), p(x1, y0, z1)],
    sideY: [p(x0, y1, z0), p(x1, y1, z0), p(x1, y1, z1), p(x0, y1, z1)],
  };
}

// ---------------------------------------------------------------- 10.3.3 WSAT plots

export interface WsatPoint {
  x: number;
  iops: number;
}
/** Plot 10-1: IOPS v Time. wsat_minutes holds every stimulus minute and measured round, in order; minute = index + 1. */
export function wsatIopsVsTime(r: PtsReport): PlotData<WsatPoint[]> {
  if (r.wsat_minutes.length === 0) return gap("No WSAT minutes were recorded (wsat_minutes is empty).");
  const pts = r.wsat_minutes.map((iops, i) => ({ x: i + 1, iops }));
  const peak = Math.max(...r.wsat_minutes);
  return {
    status: "ok",
    data: pts,
    takeaway: `${r.wsat_minutes.length} one-minute IOPS values; peak ${Math.round(peak).toLocaleString("en-US")}, last ${Math.round(r.wsat_minutes[r.wsat_minutes.length - 1]).toLocaleString("en-US")}`,
  };
}

/**
 * Plots 10-2 (IOPS v TGBW, x = total gigabytes written, decimal GB) and 10-3 (IOPS v Total Drive Writes, x = bytes
 * written / user capacity). Both need wsat_minute_bytes, which PtsReport does not carry yet.
 */
export function wsatIopsVsWritten(r: PtsVizReport, axis: "tgbw" | "drive_writes"): PlotData<WsatPoint[]> {
  if (r.wsat_minutes.length === 0) return gap("No WSAT minutes were recorded (wsat_minutes is empty).");
  if (!r.wsat_minute_bytes) {
    return gap(`Needs wsat_minute_bytes (cumulative bytes written per WSAT minute): this report was saved before MapIO recorded it.`);
  }
  if (r.wsat_minute_bytes.length !== r.wsat_minutes.length) {
    return gap(`wsat_minute_bytes has ${r.wsat_minute_bytes.length} entries for ${r.wsat_minutes.length} WSAT minutes.`);
  }
  if (axis === "drive_writes" && !(r.user_capacity_bytes > 0)) return gap("User capacity is unknown, so drive writes cannot be computed.");
  const div = axis === "tgbw" ? GB_DECIMAL : r.user_capacity_bytes;
  const pts = r.wsat_minutes.map((iops, i) => ({ x: r.wsat_minute_bytes![i] / div, iops }));
  const last = pts[pts.length - 1];
  const unit = axis === "tgbw" ? "TGBW" : "drive writes";
  return {
    status: "ok",
    data: pts,
    takeaway: `${last.x.toFixed(axis === "tgbw" ? 0 : 2)} ${unit} written in ${pts.length} minutes; IOPS ${Math.round(last.iops).toLocaleString("en-US")} at the end`,
  };
}

// ---------------------------------------------------------------- 2.1.24 steady-state window (Plot 7-1, 8-3, 9-2, 13-8, 14-6)

export interface SteadyWindowStats {
  mean: number;
  rangePct: number;
  slopePct: number;
  rangePass: boolean;
  slopePass: boolean;
  steady: boolean;
  /** Least-squares fit y = intercept + slope * i over the window, i = 0..n-1. */
  slope: number;
  intercept: number;
  correlation: number | null;
}

/** Window statistics on the last `window` values, as 2.1.24 defines them. Mirrors stats.rs window_stats. */
export function steadyWindowStats(values: number[], window = STEADY_WINDOW_ROUNDS): SteadyWindowStats | null {
  if (window < 2 || values.length < window) return null;
  const w = values.slice(values.length - window);
  const m = mean(w);
  if (!(m > 0)) return null;
  const xm = (window - 1) / 2;
  const sxx = w.reduce((a, _, i) => a + (i - xm) ** 2, 0);
  const sxy = w.reduce((a, v, i) => a + (i - xm) * (v - m), 0);
  const slope = sxy / sxx;
  const intercept = m - slope * xm;
  const rangePct = ((Math.max(...w) - Math.min(...w)) / m) * 100;
  const slopePct = (Math.abs(slope * (window - 1)) / m) * 100;
  const syy = w.reduce((a, v) => a + (v - m) ** 2, 0);
  const correlation = syy > Number.EPSILON * m * m * window ? Math.max(-1, Math.min(1, sxy / Math.sqrt(sxx * syy))) : null;
  const rangePass = rangePct <= STEADY_RANGE_LIMIT_PCT;
  const slopePass = slopePct <= STEADY_SLOPE_LIMIT_PCT;
  return { mean: m, rangePct, slopePct, rangePass, slopePass, steady: rangePass && slopePass, slope, intercept, correlation };
}

export interface SteadyStateView {
  name: string;
  /** Every round of the tracking variable: round number (1-based) and value. */
  rounds: { round: number; value: number }[];
  windowFirst: number;
  windowLast: number;
  mean: number;
  /** Range band: mean -/+ 10% (total 20% of mean). */
  band: { lo: number; hi: number };
  /** Best-fit line across the window, in round coordinates. */
  fit: { x0: number; y0: number; x1: number; y1: number };
  rangePct: number;
  slopePct: number;
  correlation: number | null;
  rangePass: boolean;
  slopePass: boolean;
  steady: boolean;
  /** The engine's own verdict in the report; consistent is false if it disagrees with the recomputed one. */
  reportSteady: boolean | null;
  consistent: boolean;
}

/** Steady-state plot for one tracking variable (default: the first). Pass/fail per 2.1.24. */
export function steadyStatePlot(r: PtsReport, trackedIndex = 0): PlotData<SteadyStateView> {
  const t = r.tracked[trackedIndex];
  if (!t) return gap("No tracking variable in this report.");
  if (t.rounds.length < STEADY_WINDOW_ROUNDS) {
    return gap(`${t.rounds.length} rounds recorded; the steady-state window needs ${STEADY_WINDOW_ROUNDS}.`);
  }
  const s = steadyWindowStats(t.rounds);
  if (!s) return gap("Window mean is not positive, so the percentages cannot be computed.");
  const n = t.rounds.length;
  const first = n - STEADY_WINDOW_ROUNDS + 1;
  const reportSteady = t.window ? t.window.steady : null;
  const view: SteadyStateView = {
    name: t.name,
    rounds: t.rounds.map((value, i) => ({ round: i + 1, value })),
    windowFirst: first,
    windowLast: n,
    mean: s.mean,
    band: { lo: s.mean * (1 - BAND_HALF_PCT / 100), hi: s.mean * (1 + BAND_HALF_PCT / 100) },
    // Window index i = 0 is round `first`; index 4 is round n. The fit line runs across the window only.
    fit: { x0: first, y0: s.intercept, x1: n, y1: s.intercept + s.slope * (STEADY_WINDOW_ROUNDS - 1) },
    rangePct: s.rangePct,
    slopePct: s.slopePct,
    correlation: s.correlation,
    rangePass: s.rangePass,
    slopePass: s.slopePass,
    steady: s.steady,
    reportSteady,
    consistent: reportSteady === null || reportSteady === s.steady,
  };
  return {
    status: "ok",
    data: view,
    takeaway: `Rounds ${first}-${n}: range ${s.rangePct.toFixed(1)}% (limit 20%), slope ${s.slopePct.toFixed(1)}% (limit 10%): ${s.steady ? "steady" : "not steady"}`,
  };
}

// ---------------------------------------------------------------- 11.3 HIR wait-state recovery

export interface HirCurve {
  name: string;
  points: { t: number; iops: number }[];
  /** Mean IOPS of the wait state's write bursts (MapIO's summary; 11.3 asks for the plot, not a number). */
  burstMeanIops: number | null;
  /** Mean IOPS of the return-to-baseline bursts that follow it. */
  returnMeanIops: number | null;
}
export interface HirPlot {
  curves: HirCurve[];
  /** Pre-conditioning steady-state window mean (11.2 step 3); null when no window was reached. */
  baselineMean: number | null;
  /** Pre-conditioning IOPS v time (plot 11-1). */
  pre: { t: number; iops: number }[];
}
export function hirCurves(r: PtsVizReport): PlotData<HirPlot> {
  // SNIA PTS 2.0.2 11.3.2: plots of pre-conditioning IOPS v time (11-1), its steady-state measurement (11-2) and IOPS v
  // time for every wait state with its return to baseline (11-3). No return-time metric is defined. The engine (pts.rs
  // run_hir) records "HIR pre-conditioning", then per wait state "<WS> write bursts" and "<WS> return to baseline".
  const all = r.series ?? [];
  const states = all.filter((s) => / write bursts$/.test(s.name)).map((s) => s.name.replace(/ write bursts$/, ""));
  if (states.length === 0) return gap("No HIR wait-state series in this report (no \"<state> write bursts\" series).");
  const sorted = (name: string) => [...(all.find((s) => s.name === name)?.samples ?? [])].sort((x, y) => x.elapsed_s - y.elapsed_s);
  const avg = (xs: { iops: number }[]) => (xs.length ? mean(xs.map((x) => x.iops)) : null);
  const win = r.tracked?.[0]?.window;
  const baselineMean = win && Number.isFinite(win.mean) && win.mean > 0 ? win.mean : null;
  const curves: HirCurve[] = states.map((ws) => {
    const bursts = sorted(`${ws} write bursts`);
    const back = sorted(`${ws} return to baseline`);
    return { name: ws, points: [...bursts, ...back].map((x) => ({ t: x.elapsed_s, iops: x.iops })), burstMeanIops: avg(bursts), returnMeanIops: avg(back) };
  });
  const pre = sorted("HIR pre-conditioning").map((x) => ({ t: x.elapsed_s, iops: x.iops }));
  const ratios = curves.filter((c) => c.burstMeanIops !== null).map((c) => ({ name: c.name, pct: baselineMean ? (c.burstMeanIops! / baselineMean) * 100 : null }));
  const lo = ratios.reduce((m, x) => (m === null || (x.pct ?? Infinity) < (m.pct ?? Infinity) ? x : m), null as (typeof ratios)[number] | null);
  const hi = ratios.reduce((m, x) => (m === null || (x.pct ?? -Infinity) > (m.pct ?? -Infinity) ? x : m), null as (typeof ratios)[number] | null);
  return {
    status: "ok",
    data: { curves, baselineMean, pre },
    takeaway:
      baselineMean === null || !lo || !hi || lo.pct === null || hi.pct === null
        ? `${curves.length} wait states; pre-conditioning reached no steady-state window, so there is no baseline`
        : `wait-state burst IOPS ${Math.round(lo.pct)}% (${lo.name}) to ${Math.round(hi.pct)}% (${hi.name}) of the baseline (${Math.round(baselineMean).toLocaleString("en-US")} IOPS)`,
  };
}

// ---------------------------------------------------------------- 12.3 XSR timeline

export interface XsrSpan {
  name: string;
  startMin: number;
  endMin: number;
  peakAvgUs: number;
  peakMaxUs: number;
  peakMbS: number;
}
export interface XsrTimeline {
  segments: XsrSpan[];
  /** Plot 12-1/12-2: seconds from the end of segment two to the peak bandwidth of segment three, as a marker. */
  bwRecovery: { atMin: number; secs: number } | null;
  series: { name: string; points: { min: number; mbS: number; avgUs: number }[] }[];
}

/** Segments laid end to end by their minutes (12.3.2.3 table); the BW-recovery marker sits at segment two's end plus the recovery time. */
export function xsrTimeline(r: PtsVizReport): PlotData<XsrTimeline> {
  const segs = r.xsr_segments ?? [];
  if (segs.length === 0) return gap("No XSR segments in this report (xsr_segments is empty).");
  let t = 0;
  const spans: XsrSpan[] = segs.map((s) => {
    const span = { name: s.name, startMin: t, endMin: t + s.minutes, peakAvgUs: s.peak_avg_latency_us, peakMaxUs: s.peak_max_latency_us, peakMbS: s.peak_mb_s / 1e6 };
    t += s.minutes;
    return span;
  });
  const bwRecovery =
    r.bw_recovery_secs != null && spans.length >= 2 ? { atMin: spans[1].endMin + r.bw_recovery_secs / 60, secs: r.bw_recovery_secs } : null;
  const series = (r.series ?? [])
    .filter((s) => segs.some((g) => g.name === s.name)) // the engine names each XSR series after its segment (pts.rs push_sample)
    .map((s) => ({ name: s.name, points: [...s.samples].sort((a, b) => a.elapsed_s - b.elapsed_s).map((x) => ({ min: x.elapsed_s / 60, mbS: x.mb_s / 1e6, avgUs: x.avg_latency_us })) }));
  const total = spans[spans.length - 1].endMin;
  return {
    status: "ok",
    data: { segments: spans, bwRecovery, series },
    takeaway:
      bwRecovery === null
        ? `${spans.length} XSR segments over ${total} min; BW recovery time not recorded`
        : `BW recovers ${r.bw_recovery_secs} s after segment two ends (segment three peak ${spans[2]?.peakMbS.toFixed(0) ?? "n/a"} MB/s)`,
  };
}

// ---------------------------------------------------------------- 13.3 / 14.4 CBW and DIRTH

export interface HistogramBin {
  loUs: number;
  hiUs: number;
  count: number;
}
/** Plots 9-4 / 13-13 / 14-11 response-time histograms: count v time bins. */
export function responseHistogram(r: PtsVizReport, name: string): PlotData<{ bins: HistogramBin[]; n: number; maxCount: number }> {
  // The engine names a histogram "<point> TC<n> QD<n> (TOIO n), MRT n us"; a bare point name such as "MaxIOPS" finds it.
  const h = (r.pts_histograms ?? []).find((x) => x.name === name || x.name.startsWith(name + " "));
  if (!h) return gap(`Needs pts_histograms for "${name}": the engine does not record this histogram in PtsReport yet.`);
  if (h.bins.length === 0) return gap(`"${name}" has no bins.`);
  const bins = h.bins.map((b) => ({ loUs: b.lo_us, hiUs: b.hi_us, count: b.count }));
  const n = bins.reduce((a, b) => a + b.count, 0);
  const maxCount = Math.max(...bins.map((b) => b.count));
  const peak = bins.reduce((best, b) => (b.count > best.count ? b : best), bins[0]);
  return {
    status: "ok",
    data: { bins, n, maxCount },
    takeaway: `${n.toLocaleString("en-US")} I/Os; most in ${peak.loUs}-${peak.hiUs} µs`,
  };
}

/** Plots 13-18 / 14-x: IOPS (and optional BW) v total OIO, with MaxIOPS / MidIOPS / MinIOPS markers. */
export function oioCurve(r: PtsVizReport): PlotData<{ points: { oio: number; iops: number; mbS: number | null }[]; markers: { name: string; oio: number; iops: number }[] }> {
  const curve = r.pts_oio_curve ?? [];
  if (curve.length === 0) return gap("Needs pts_oio_curve (IOPS per total OIO): this run did not record the CBW or DIRTH sweep.");
  const points = [...curve].sort((a, b) => a.toio - b.toio).map((p) => ({ oio: p.toio, iops: p.iops, mbS: null }));
  const markers = (r.pts_iops_markers ?? []).map((m) => ({ name: m.name, oio: m.toio, iops: m.iops }));
  const top = points.reduce((best, p) => (p.iops > best.iops ? p : best), points[0]);
  return {
    status: "ok",
    data: { points, markers },
    takeaway: `Peak ${Math.round(top.iops).toLocaleString("en-US")} IOPS at total OIO ${top.oio}`,
  };
}
