// EventRain data: each live feed event is one falling mark. Pure: no canvas, no React.
// A feed row with bytes_unknown is an operation whose byte count is not measured (fanotify): it is drawn as an outlined
// mark at the minimum size, and its b value is never used as a size. Create, delete and rename have no byte count in the
// feed either, so they draw as neutral shapes at the minimum size too.
import type { FeedEv } from "../../../../types";
import { dirOf, groupKeyOf, isUnresolvedGroup, isUnresolvedPath, OTHER, unresolvedGroupLabel, unresolvedProgramOf } from "./shared";

/** True for a neutral process → volume lane (no volume read): drawn in the muted token, never as a read or write color. */
export function isNeutralLane(lane: string): boolean {
  return isUnresolvedGroup(lane);
}

export const RAIN_SPAN_MS = 60_000;
export const RAIN_KEEP_MS = 2 * RAIN_SPAN_MS;
export const RAIN_MAX_LANES = 6;
export const RAIN_MAX_MARKS = 4000;

export type RainOp = "read" | "write" | "create" | "delete" | "rename";
export type LaneBy = "drive" | "folder";

export interface RainMark {
  t: number;
  lane: string;
  op: RainOp;
  /** Measured bytes, or null when the row's bytes are unknown or the op has no byte count. */
  bytes: number | null;
  unknown: boolean;
}

/** The op as a rain color/shape key. Unknown op strings return null and the row is skipped, never mislabeled. */
export function rainOp(ev: Pick<FeedEv, "op" | "category">): RainOp | null {
  const d = dirOf(ev.op, ev.category);
  if (d === "r") return "read";
  if (d === "w") return "write";
  if (ev.op === "create" || ev.op === "delete" || ev.op === "rename") return ev.op;
  return null;
}

/** Folder of a path: everything but the last segment ("E:\\Data\\a.bin" -> "E:\\Data"). Paths without a separator are their own folder. */
export function parentFolder(path: string): string {
  const i = Math.max(path.lastIndexOf("\\"), path.lastIndexOf("/"));
  return i > 0 ? path.slice(0, i) : path || "(no path)";
}

/**
 * Lane key for a row. By drive: the drive letter, or "other". By folder: the parent folder, with the busiest
 * RAIN_MAX_LANES folders kept and the rest folded into OTHER (so a 7th folder never gets a generated lane).
 */
export function laneKeys(feed: readonly Pick<FeedEv, "p">[], by: LaneBy): Map<string, string> {
  const out = new Map<string, string>();
  if (by === "drive") {
    for (const ev of feed) out.set(ev.p, groupKeyOf(ev.p));
    return out;
  }
  // Unresolved rows have no folder: each process gets one neutral lane, and it does not use up a busy-folder slot.
  const counts = new Map<string, number>();
  for (const ev of feed) {
    if (isUnresolvedPath(ev.p)) continue;
    const f = parentFolder(ev.p);
    counts.set(f, (counts.get(f) ?? 0) + 1);
  }
  const keep = new Set([...counts.entries()].sort((a, b) => b[1] - a[1]).slice(0, RAIN_MAX_LANES).map(([f]) => f));
  for (const ev of feed) {
    if (isUnresolvedPath(ev.p)) {
      out.set(ev.p, unresolvedGroupLabel(unresolvedProgramOf(ev.p)));
      continue;
    }
    const f = parentFolder(ev.p);
    out.set(ev.p, keep.has(f) ? f : OTHER);
  }
  return out;
}

/** Converts feed rows to marks. Rows with an unknown op are dropped (they cannot be colored honestly). */
export function toMarks(feed: readonly FeedEv[], by: LaneBy): RainMark[] {
  const lanes = laneKeys(feed, by);
  const marks: RainMark[] = [];
  for (const ev of feed) {
    const op = rainOp(ev);
    if (!op) continue;
    const unknown = ev.bytes_unknown === true;
    const hasBytes = (op === "read" || op === "write") && !unknown && typeof ev.b === "number" && Number.isFinite(ev.b) && ev.b >= 0;
    marks.push({ t: ev.t, lane: lanes.get(ev.p) ?? "other", op, bytes: hasBytes ? ev.b : null, unknown });
  }
  return marks;
}

/** Mark radius in px from measured bytes on a log scale (1.5 to 7). Unknown or byte-less marks use the minimum. */
export function markRadius(bytes: number | null): number {
  if (bytes == null || !(bytes > 0)) return 1.5;
  const r = 1.5 + Math.log10(bytes + 1) * 1.1;
  return Math.min(7, Math.max(1.5, r));
}

/** The time window shown when the rain ends at `endT`: the last RAIN_SPAN_MS. */
export function windowRange(endT: number): [number, number] {
  return [endT - RAIN_SPAN_MS, endT];
}

/** Marks inside the window ending at endT. Pure filter; the canvas only draws what this returns. */
export function visibleMarks(marks: readonly RainMark[], endT: number): RainMark[] {
  const [a, b] = windowRange(endT);
  return marks.filter((m) => m.t >= a && m.t <= b);
}

/** Keeps the last RAIN_KEEP_MS of marks ending at nowT, capped at RAIN_MAX_MARKS (newest kept). */
export function trimRing(marks: readonly RainMark[], nowT: number): RainMark[] {
  const cut = nowT - RAIN_KEEP_MS;
  const kept = marks.filter((m) => m.t >= cut);
  return kept.length > RAIN_MAX_MARKS ? kept.slice(kept.length - RAIN_MAX_MARKS) : kept;
}

/** Vertical position fraction (0 top .. 1 bottom) of a mark in the window: time runs downward, so marks fall. */
export function fallY(t: number, endT: number): number {
  const [a, b] = windowRange(endT);
  return (t - a) / (b - a);
}

/** Summary counts for the caption: how many rows are measured bytes, unknown bytes, or byte-less ops. */
export function rainCounts(marks: readonly RainMark[]): { measured: number; unknown: number; noBytes: number } {
  let measured = 0;
  let unknown = 0;
  let noBytes = 0;
  for (const m of marks) {
    if (m.unknown) unknown++;
    else if (m.bytes != null) measured++;
    else noBytes++;
  }
  return { measured, unknown, noBytes };
}
