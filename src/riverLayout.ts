/**
 * Pure layout math for the River view (ranked small multiples, one row per folder).
 * No canvas, no DOM: FlowView measures text and feeds the widths in; these functions say where things go.
 */

/** Minimum height of one folder row in CSS px: two text lines (name, totals) need this. */
export const RIVER_MIN_ROW = 28;
/** Tallest a folder row may grow. Rows share the panel height, so a few folders fill it instead of leaving a dead lower half. */
export const RIVER_MAX_ROW = 160;
/** Height of the thin "All folders" summary row. */
export const RIVER_SUMMARY_H = 30;
/** Space between the summary row and the first folder row, and between the last row and the time axis. */
export const RIVER_BLOCK_GAP = 8;
/** Left and right inset of every lane (the same on both sides). */
export const RIVER_INSET = 16;
/** Gap between neighbouring lanes. */
export const RIVER_LANE_GAP = 12;

export interface RiverLane {
  x: number;
  w: number;
}

export interface RiverLanes {
  label: RiverLane;
  plot: RiverLane;
  value: RiverLane;
}

export interface RiverPlan {
  /** Folder rows that fit (never more than wanted, never a row shorter than minRowH). */
  rows: number;
  /** Height of each folder row; 0 when no row fits. */
  rowH: number;
  /** Top of the first folder row (below the summary row). */
  rowsTop: number;
  /** Bottom of the last folder row. */
  rowsEnd: number;
  /** y of the time axis line, directly under the last row. */
  axisY: number;
}

/** A contiguous run of buckets that all have a value (indices, inclusive). */
export interface RiverRun {
  from: number;
  to: number;
}

/**
 * Sort rows by total bytes moved in the window, biggest first. Ties keep name order.
 * The "other folders" aggregate (its path starts with an ellipsis) always goes last.
 */
export function rankRows<T extends { p: string; total: number }>(rows: readonly T[]): T[] {
  const isOther = (p: string) => p.startsWith("…");
  return [...rows].sort((a, b) => {
    const oa = isOther(a.p) ? 1 : 0;
    const ob = isOther(b.p) ? 1 : 0;
    if (oa !== ob) return oa - ob;
    if (b.total !== a.total) return b.total - a.total;
    return a.p < b.p ? -1 : a.p > b.p ? 1 : 0;
  });
}

/**
 * Lay out the summary row and as many folder rows as fit between `top` and `bottom`.
 * The count comes from the height: floor(available / minRowH), capped at `wanted`. Rows then share the
 * available height, but never grow past maxRowH (then the block stops and the axis follows it), and never
 * shrink below minRowH. The block never passes `bottom`.
 */
export function planRows(opts: { top: number; bottom: number; wanted: number; summaryH?: number; minRowH?: number; maxRowH?: number }): RiverPlan {
  const summaryH = opts.summaryH ?? RIVER_SUMMARY_H;
  const minRowH = opts.minRowH ?? RIVER_MIN_ROW;
  const maxRowH = Math.max(minRowH, opts.maxRowH ?? RIVER_MAX_ROW);
  const rowsTop = opts.top + summaryH + RIVER_BLOCK_GAP;
  const avail = Math.max(0, opts.bottom - rowsTop);
  const fit = Math.floor(avail / minRowH);
  const rows = Math.max(0, Math.min(Math.max(0, Math.floor(opts.wanted)), fit));
  const rowH = rows > 0 ? Math.min(maxRowH, Math.floor(avail / rows)) : 0;
  const rowsEnd = rowsTop + rows * rowH;
  return { rows, rowH, rowsTop, rowsEnd, axisY: rowsEnd + RIVER_BLOCK_GAP };
}

/** Top and bottom of row `i` in a plan (index 0 is the biggest folder). */
export function rowBox(plan: RiverPlan, i: number): { top: number; mid: number; bottom: number } {
  const top = plan.rowsTop + i * plan.rowH;
  return { top, mid: top + plan.rowH / 2, bottom: top + plan.rowH };
}

/**
 * One y scale shared by every row: the largest finite value across all of them, never below `floor`.
 * Gaps (null, NaN, infinity) do not count.
 */
export function sharedScale(lists: Iterable<ArrayLike<number | null>>, floor = 1): number {
  let m = floor;
  for (const list of lists) {
    for (let i = 0; i < list.length; i++) {
      const v = list[i];
      if (v != null && Number.isFinite(v) && v > m) m = v;
    }
  }
  return m;
}

/**
 * Bucket values as bytes so far: a running sum of value * step. A gap stays a gap (null), and the sum
 * carries on across it, so the line resumes at the right height.
 */
export function cumulate(values: ArrayLike<number | null>, step: number): (number | null)[] {
  let acc = 0;
  const out: (number | null)[] = [];
  for (let i = 0; i < values.length; i++) {
    const v = values[i];
    if (v == null || !Number.isFinite(v)) {
      out.push(null);
    } else {
      acc += v * step;
      out.push(acc);
    }
  }
  return out;
}

/**
 * Mark buckets that have not happened yet (their start is after `nowS`) and non-finite values as gaps.
 * The history backend writes zeros for buckets with no record, so a zero stays a zero: only time that is
 * not yet observed, or a value that cannot be read, becomes a gap.
 */
export function markGaps(values: ArrayLike<number>, from: number, step: number, nowS: number): (number | null)[] {
  const out: (number | null)[] = [];
  for (let i = 0; i < values.length; i++) {
    const v = values[i];
    const start = from + i * step;
    out.push(start > nowS || !Number.isFinite(v) ? null : v);
  }
  return out;
}

/** Split buckets into runs of consecutive non-gap values. A gap breaks the run, so the path never bridges it. */
export function runs(values: ArrayLike<number | null | undefined>): RiverRun[] {
  const out: RiverRun[] = [];
  let start = -1;
  for (let i = 0; i <= values.length; i++) {
    const v = i < values.length ? values[i] : null;
    const ok = v != null && Number.isFinite(v);
    if (ok && start < 0) start = i;
    if (!ok && start >= 0) {
      out.push({ from: start, to: i - 1 });
      start = -1;
    }
  }
  return out;
}

/**
 * Lanes across one row: a label lane on the left, the plot in the middle, a value lane on the right.
 * Left and right insets are equal; the value lane is right-aligned to the far inset.
 */
export function lanes(opts: { width: number; labelW: number; valueW: number; inset?: number; gap?: number }): RiverLanes {
  const inset = opts.inset ?? RIVER_INSET;
  const gap = opts.gap ?? RIVER_LANE_GAP;
  const left = inset;
  const right = Math.max(inset, opts.width - inset);
  const avail = right - left;
  // Narrow windows give the value lane its width first, then the label lane; the plot takes what is left.
  const valueW = Math.max(0, Math.min(opts.valueW, avail - 2 * gap));
  const labelW = Math.max(0, Math.min(opts.labelW, avail - valueW - 2 * gap));
  const label = { x: left, w: labelW };
  const value = { x: right - valueW, w: valueW };
  const plotX = label.x + label.w + gap;
  const plot = { x: plotX, w: Math.max(0, value.x - gap - plotX) };
  return { label, plot, value };
}

/** x of bucket `i` of `n` across the plot lane: the first bucket at its left edge, the last at its right edge. */
export function xAt(i: number, n: number, plot: RiverLane): number {
  if (n <= 1) return plot.x + plot.w / 2;
  return plot.x + (i / (n - 1)) * plot.w;
}

/** x of a time (seconds) in a window that starts at `from` with buckets of `step` seconds. */
export function xForTime(t: number, from: number, step: number, n: number, plot: RiverLane): number {
  return xAt((t - from) / Math.max(1e-9, step), n, plot);
}

/** The bucket index under x (clamped to the window). */
export function indexAt(x: number, n: number, plot: RiverLane): number {
  if (n <= 1 || plot.w <= 0) return 0;
  const i = Math.round(((x - plot.x) / plot.w) * (n - 1));
  return Math.max(0, Math.min(n - 1, i));
}

/** Height in px of value `v` on the shared scale, linear, clamped to [0, halfH]. */
export function heightOf(v: number, scale: number, halfH: number): number {
  if (!Number.isFinite(v) || v <= 0) return 0;
  return Math.min(halfH, (v / Math.max(1e-9, scale)) * halfH);
}

/**
 * Horizontal extent of bucket `i` when drawn as an area: from the middle of the step before to the
 * middle of the step after, so an isolated bucket still has width. Clamped to the plot lane.
 */
export function bucketSpan(i: number, n: number, plot: RiverLane): { x0: number; x1: number } {
  const x = xAt(i, n, plot);
  const half = n > 1 ? plot.w / (n - 1) / 2 : plot.w / 2;
  return { x0: Math.max(plot.x, x - half), x1: Math.min(plot.x + plot.w, x + half) };
}
