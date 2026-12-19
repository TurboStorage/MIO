// Drive-map volume: the QD x read-mix x block-size grid of drive_map.rs as a 3D volume, slices, an iso-latency
// region and per-mix heatmap matrices. Only cells MapIO really ran carry a value. A cell with no row is "missing"
// and a cell the planner skipped is "skipped" with its reason. Neither is drawn as zero.
//
// Value per cell: the row's p-th percentile latency from its hist64 (metric "lat"), or its IOPS (metric "iops").
// Repeated runs of one cell: the median of their values, with the min and max of the same values and the repeat count kept.

import type { BenchResult } from "../../../../types";
import { histPercentileUs, log2 } from "./vizMath";
import { median } from "../../../../median";

export type VolumeMetric = "lat" | "iops";
export type CellStatus = "ok" | "missing" | "skipped";

export interface SkippedCell {
  qd: number;
  read_pct: number;
  bs: number;
  reason: string;
}

export interface VolumeCell {
  status: CellStatus;
  /** Microseconds (lat) or IOPS. Null unless status is ok. */
  value: number | null;
  /** Smallest and largest value over the cell's repeats (null unless status is ok). Same units as value. */
  min: number | null;
  max: number | null;
  /** Runs that landed in this cell. */
  repeats: number;
  reason: string | null;
}

export interface DriveVolume {
  qds: number[];
  mixes: number[];
  blocks: number[];
  metric: VolumeMetric;
  /** Indexed [qi][mi][bi]. */
  cells: VolumeCell[][][];
  counts: { ok: number; missing: number; skipped: number; total: number };
  /** Min and max of log2(value) over ok cells (the colour scale), null when none. */
  log2Min: number | null;
  log2Max: number | null;
  takeaway: string;
}


function valueOf(r: BenchResult, metric: VolumeMetric, q: number): number | null {
  if (metric === "iops") {
    const v = (r as unknown as { iops?: unknown }).iops;
    return typeof v === "number" && v > 0 ? v : null;
  }
  if (!r.hist64 || r.hist64.length === 0) return null;
  return histPercentileUs(r.hist64 as [number, number][], q);
}

/**
 * Build the volume. Axes come from the planner's axes when given (so an absent cell is still on the grid),
 * otherwise from the rows. `q` is the percentile for metric "lat" (0.99 = p99).
 */
export function buildVolume(
  rows: BenchResult[] | null | undefined,
  skipped: SkippedCell[] | null | undefined,
  opts: { metric?: VolumeMetric; q?: number; axes?: { qds: number[]; mixes: number[]; blocks: number[] } } = {},
): DriveVolume {
  const metric = opts.metric ?? "lat";
  const q = opts.q ?? 0.99;
  const rs = rows ?? [];
  const sk = skipped ?? [];
  const uniq = (xs: number[]) => [...new Set(xs)].sort((a, b) => a - b);
  const qds = uniq(opts.axes?.qds ?? rs.map((r) => r.qd).concat(sk.map((s) => s.qd)));
  const mixes = uniq(opts.axes?.mixes ?? rs.map((r) => r.read_pct).concat(sk.map((s) => s.read_pct)));
  const blocks = uniq(opts.axes?.blocks ?? rs.map((r) => r.bs).concat(sk.map((s) => s.bs)));
  const qi = new Map(qds.map((v, i) => [v, i]));
  const mi = new Map(mixes.map((v, i) => [v, i]));
  const bi = new Map(blocks.map((v, i) => [v, i]));
  const buckets: number[][][][] = qds.map(() => mixes.map(() => blocks.map(() => [] as number[])));
  const repeats: number[][][] = qds.map(() => mixes.map(() => blocks.map(() => 0)));
  for (const r of rs) {
    const a = qi.get(r.qd);
    const b = mi.get(r.read_pct);
    const c = bi.get(r.bs);
    if (a == null || b == null || c == null) continue;
    repeats[a][b][c] += 1;
    const v = valueOf(r, metric, q);
    if (v != null) buckets[a][b][c].push(v);
  }
  const skipReason = new Map<string, string>();
  for (const s of sk) skipReason.set(`${s.qd}|${s.read_pct}|${s.bs}`, s.reason);
  const cells: VolumeCell[][][] = qds.map((qd, a) =>
    mixes.map((mix, b) =>
      blocks.map((bs, c) => {
        const vals = buckets[a][b][c];
        if (vals.length) return { status: "ok" as const, value: median(vals), min: Math.min(...vals), max: Math.max(...vals), repeats: repeats[a][b][c], reason: null };
        const reason = skipReason.get(`${qd}|${mix}|${bs}`);
        if (reason) return { status: "skipped" as const, value: null, min: null, max: null, repeats: 0, reason };
        return { status: "missing" as const, value: null, min: null, max: null, repeats: repeats[a][b][c], reason: repeats[a][b][c] ? "ran, no value recorded" : "not run" };
      }),
    ),
  );
  let ok = 0;
  let missing = 0;
  let skippedN = 0;
  let lo: number | null = null;
  let hi: number | null = null;
  for (const plane of cells) for (const row of plane) for (const cell of row) {
    if (cell.status === "ok") {
      ok++;
      const l = log2(cell.value as number);
      lo = lo == null ? l : Math.min(lo, l);
      hi = hi == null ? l : Math.max(hi, l);
    } else if (cell.status === "skipped") skippedN++;
    else missing++;
  }
  const total = qds.length * mixes.length * blocks.length;
  const takeaway = ok === 0
    ? "No drive-map cell has a value yet."
    : `${ok} of ${total} cells measured; ${skippedN} skipped and ${missing} not run.`;
  return { qds, mixes, blocks, metric, cells, counts: { ok, missing, skipped: skippedN, total }, log2Min: lo, log2Max: hi, takeaway };
}

/** A 2D slice with one axis fixed: returns the grid of the other two axes (rows x cols) and the axis labels. */
export type SliceAxis = "qd" | "mix" | "block";

export function slice2d(v: DriveVolume, axis: SliceAxis, index: number): { rows: number[]; cols: number[]; grid: VolumeCell[][]; rowAxis: string; colAxis: string; fixed: string } {
  if (axis === "qd") {
    return { rows: v.mixes, cols: v.blocks, grid: v.cells[index].map((m) => m.map((c) => c)), rowAxis: "read %", colAxis: "block", fixed: `QD ${v.qds[index]}` };
  }
  if (axis === "mix") {
    return { rows: v.qds, cols: v.blocks, grid: v.qds.map((_, a) => v.cells[a][index]), rowAxis: "QD", colAxis: "block", fixed: `read ${v.mixes[index]}%` };
  }
  return { rows: v.qds, cols: v.mixes, grid: v.qds.map((_, a) => v.mixes.map((_m, b) => v.cells[a][b][index])), rowAxis: "QD", colAxis: "read %", fixed: `block ${v.blocks[index]} B` };
}

/** Cells at or above a threshold (in the volume's own units). Iso-region for the 3D view. Only ok cells can qualify. */
export function isoCells(v: DriveVolume, threshold: number): { a: number; b: number; c: number; value: number }[] {
  const out: { a: number; b: number; c: number; value: number }[] = [];
  v.cells.forEach((plane, a) => plane.forEach((row, b) => row.forEach((cell, c) => {
    if (cell.status === "ok" && (cell.value as number) >= threshold) out.push({ a, b, c, value: cell.value as number });
  })));
  return out;
}

/** One heatmap per read mix: QD rows x block columns. */
export function mixMatrices(v: DriveVolume): { mix: number; grid: VolumeCell[][] }[] {
  return v.mixes.map((mix, b) => ({ mix, grid: v.qds.map((_, a) => v.blocks.map((_bs, c) => v.cells[a][b][c])) }));
}

/** Block size label, e.g. "512 B", "4 KiB", "8 MiB". */
export function blockLabel(bs: number): string {
  if (bs >= 1 << 20) return `${bs / (1 << 20)} MiB`;
  if (bs >= 1 << 10) return `${bs / (1 << 10)} KiB`;
  return `${bs} B`;
}
