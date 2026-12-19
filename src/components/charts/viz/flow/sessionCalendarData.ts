// SessionHeatCalendar data: session activity by minute x drive. Pure.
// Input rows come from the live feed (kept client-side for the session) or from the native event-activity samples when
// the collector supplies them. A minute before the session started is a gap (no data), not zero. A minute inside the
// session with no rows is shown as "no events recorded", and unknown-byte ops are counted apart from the bytes.
import type { EventActivityPoint, FeedEv } from "../../../../types";
import { dirOf, fmtBytes, groupKeyOf, nonNeg } from "./shared";

export const CAL_MINUTES = 60;

export interface ActivityRow {
  t: number;
  drive: string;
  read: number;
  write: number;
  unknown: number;
}

export interface CalCell {
  col: number;
  row: number;
  drive: string;
  /** Start of this minute, ms. */
  t: number;
  read: number;
  write: number;
  unknown: number;
  status: "before" | "none" | "data";
}

/** Feed rows to activity rows. Only read and write carry bytes; create, delete and rename are not counted here. */
export function rowsFromFeed(feed: readonly FeedEv[]): ActivityRow[] {
  const out: ActivityRow[] = [];
  for (const ev of feed) {
    const d = dirOf(ev.op, ev.category);
    if (!d) continue;
    const drive = groupKeyOf(ev.p);
    if (ev.bytes_unknown) out.push({ t: ev.t, drive, read: 0, write: 0, unknown: 1 });
    else out.push({ t: ev.t, drive, read: d === "r" ? nonNeg(ev.b) : 0, write: d === "w" ? nonNeg(ev.b) : 0, unknown: 0 });
  }
  return out;
}

/** Native event-activity samples to activity rows. `sec` is epoch seconds. */
export function rowsFromActivity(samples: readonly EventActivityPoint[]): ActivityRow[] {
  return samples.map((s) => {
    const isRead = s.category.endsWith("_read");
    const isWrite = s.category.endsWith("_write");
    return {
      t: s.sec * 1000,
      drive: groupKeyOf(s.path),
      read: isRead ? nonNeg(s.bytes) : 0,
      write: isWrite ? nonNeg(s.bytes) : 0,
      unknown: nonNeg(s.unknown_ops),
    };
  });
}

/**
 * Cells for the last `minutes` minutes ending at endT, one row per drive. `since` is the session start (ms): minutes that end
 * before it are status "before" (a gap). Values are read and write bytes summed per cell.
 */
export function calendarCells(rows: readonly ActivityRow[], drives: readonly string[], endT: number, since: number, minutes = CAL_MINUTES): {
  starts: number[];
  cells: CalCell[];
  maxBytes: number;
  totalUnknown: number;
} {
  const last = Math.floor(endT / 60000) * 60000;
  const starts = Array.from({ length: minutes }, (_, i) => last - (minutes - 1 - i) * 60000);
  const idx = new Map(drives.map((d, i) => [d, i]));
  const sums = new Map<string, { read: number; write: number; unknown: number; any: boolean }>();
  for (const r of rows) {
    if (!idx.has(r.drive)) continue;
    const m = Math.floor(r.t / 60000) * 60000;
    if (m < starts[0] || m > last) continue;
    const key = `${r.drive}|${m}`;
    const s = sums.get(key) ?? { read: 0, write: 0, unknown: 0, any: false };
    s.read += r.read;
    s.write += r.write;
    s.unknown += r.unknown;
    s.any = true;
    sums.set(key, s);
  }
  const cells: CalCell[] = [];
  let maxBytes = 0;
  let totalUnknown = 0;
  drives.forEach((drive, row) => {
    starts.forEach((t, col) => {
      const s = sums.get(`${drive}|${t}`);
      const status: CalCell["status"] = t + 60000 <= since ? "before" : s?.any ? "data" : "none";
      const cell: CalCell = { col, row, drive, t, read: s?.read ?? 0, write: s?.write ?? 0, unknown: s?.unknown ?? 0, status };
      cells.push(cell);
      if (status === "data") maxBytes = Math.max(maxBytes, cell.read + cell.write);
      totalUnknown += cell.unknown;
    });
  });
  return { starts, cells, maxBytes, totalUnknown };
}

/** Caption: the busiest minute in the window, with its bytes split read and write. Says so when nothing is measured. */
export function calendarTakeaway(cells: readonly CalCell[], unknown: number): string {
  const best = cells.filter((c) => c.status === "data").sort((a, b) => b.read + b.write - (a.read + a.write))[0];
  if (!best || best.read + best.write <= 0) {
    return unknown > 0 ? `No measured bytes in this window; ${unknown} unknown-byte ops` : "No measured bytes in this window";
  }
  const d = new Date(best.t);
  const hh = String(d.getHours()).padStart(2, "0");
  const mm = String(d.getMinutes()).padStart(2, "0");
  return `Busiest minute: ${hh}:${mm} on ${best.drive}, ${fmtBytes(best.read)} read / ${fmtBytes(best.write)} written${unknown ? `; ${unknown} unknown-byte ops not in the bytes` : ""}`;
}
