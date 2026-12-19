// Data prep for RwStream: read and write bytes per second as a mirrored stream (reads above the baseline, writes below),
// with the sequential share (seq_pct) as a band along the bottom. Pure.
// A second with an invalid byte count is a gap (the stream breaks there). A direction with no operations this second
// is a measured zero of bytes (not a gap). seq_pct is drawn only where valid.
import { dirBytes, seqPct, type Pt } from "./series";

export interface StreamColumn {
  t: number;
  breakBefore: boolean;
  /** Bytes per second read, or null (gap). */
  r: number | null;
  /** Bytes per second written, or null (gap). */
  w: number | null;
  /** Sequential share 0..100, or null (gap). */
  seq: number | null;
}

export interface StreamData {
  cols: StreamColumn[];
  /** Largest of read or write bytes in the window (0 when none), for the vertical scale. */
  maxBps: number;
  /** Read and write byte totals over the drawn seconds that have both values (for the caption). */
  readBytes: number;
  writeBytes: number;
}

export function prepStream(pts: readonly Pt[]): StreamData {
  const cols: StreamColumn[] = [];
  let maxBps = 0;
  let readBytes = 0;
  let writeBytes = 0;
  let pending = false;
  for (const p of pts) {
    const r = dirBytes(p.row, "r");
    const w = dirBytes(p.row, "w");
    const seq = seqPct(p.row);
    const broken = r == null || w == null;
    cols.push({ t: p.row.t, breakBefore: p.gapBefore || pending, r, w, seq });
    pending = broken;
    if (broken) continue;
    readBytes += r;
    writeBytes += w;
    if (r > maxBps) maxBps = r;
    if (w > maxBps) maxBps = w;
  }
  return { cols, maxBps, readBytes, writeBytes };
}
