// Data prep for SizeTimeHeat: time (columns) x request size (log2 rows, 512 B to 16 MB), colored by bytes moved.
// Pure. The recorder keeps ONE size per second (size_avg) with no read/write split of size, so each second lights
// the size row that size_avg falls in, once for reads (bytes = r_bps, if reads happened) and once for writes
// (bytes = w_bps). No value is spread into neighbouring rows.
import { dirBytes, isPos, isNonNeg, type Pt } from "./series";

export const HEAT_BINS = 16;
/** Row i is the size 512 B << i (row 0 = 512 B, row 15 = 16 MB). Sizes below 512 B fall in row 0, above 16 MB in row 15. */
export const binBytes = (i: number): number => 512 * Math.pow(2, i);

export function sizeBin(size: number): number {
  return Math.max(0, Math.min(HEAT_BINS - 1, Math.floor(Math.log2(size / 512))));
}

export interface HeatCell {
  /** Column (index into cols). */
  col: number;
  bin: number;
  dir: "r" | "w";
  bytes: number;
  /** 0..1 on a log scale of bytes, relative to the largest cell in the window. */
  norm: number;
}

export interface HeatColumn {
  t: number;
  breakBefore: boolean;
  /** False when size_avg was invalid for the second: the whole column is a gap. */
  valid: boolean;
}

export interface SizeHeatData {
  cols: HeatColumn[];
  cells: HeatCell[];
  maxBytes: number;
  /** Seconds with a valid size (the others are gaps). */
  validCount: number;
}

export function prepSizeHeat(pts: readonly Pt[]): SizeHeatData {
  const cols: HeatColumn[] = [];
  const raw: { col: number; bin: number; dir: "r" | "w"; bytes: number }[] = [];
  let maxBytes = 0;
  let validCount = 0;
  let pending = false;
  for (const p of pts) {
    const size = p.row.size_avg;
    const valid = isPos(size);
    const col = cols.length;
    cols.push({ t: p.row.t, breakBefore: p.gapBefore || pending, valid });
    pending = !valid;
    if (!valid) continue;
    validCount++;
    const bin = sizeBin(size);
    for (const dir of ["r", "w"] as const) {
      const ops = dir === "r" ? p.row.r_iops : p.row.w_iops;
      const bytes = dirBytes(p.row, dir);
      if (!isNonNeg(ops) || ops <= 0 || bytes == null || bytes <= 0) continue;
      raw.push({ col, bin, dir, bytes });
      if (bytes > maxBytes) maxBytes = bytes;
    }
  }
  const denom = Math.log10(1 + maxBytes);
  const cells: HeatCell[] = raw.map((c) => ({ ...c, norm: denom > 0 ? Math.log10(1 + c.bytes) / denom : 0 }));
  return { cols, cells, maxBytes, validCount };
}
