import type { HistoryState } from "./types";

/**
 * A whole number typed into a settings field, or null when it is empty, not a whole number, or outside [min, max].
 * No max means no ceiling (the largest safe integer is the only width limit). Never clamps: an out-of-range value is
 * rejected, not changed into another one.
 */
export function parseBounded(text: string, min: number, max: number = Number.MAX_SAFE_INTEGER): number | null {
  const t = text.trim();
  if (!/^\d+$/.test(t)) return null;
  const v = Number(t);
  return Number.isSafeInteger(v) && v >= min && v <= max ? v : null;
}

const MIB = 1048576;
const size = (b: number) => (b >= 1e9 ? `${(b / 1e9).toFixed(2)} GB` : `${Math.max(1, Math.round(b / 1e6))} MB`);

/**
 * What a shorter retention would delete: null when nothing (the data held is younger than `hours`, or the age is
 * unknown); otherwise the sentence for the confirmation.
 */
export function retentionLoss(hours: number, h: HistoryState | null, nowSec: number): string | null {
  if (!h || h.oldest_sec == null || !(hours > 0)) return null;
  const heldS = nowSec - h.oldest_sec;
  if (heldS <= hours * 3600) return null;
  const heldH = heldS / 3600;
  const held = heldH >= 48 ? `${(heldH / 24).toFixed(1)} days` : `${heldH.toFixed(1)} hours`;
  return `This removes history older than ${hours} hour${hours === 1 ? "" : "s"} (history now goes back ${held}).`;
}

/** What a smaller data limit would delete: null when the data in use fits under `capMiB`. */
export function capLoss(capMiB: number, h: HistoryState | null): string | null {
  if (!h || typeof h.data_bytes !== "number") return null;
  const over = h.data_bytes - capMiB * MIB;
  if (over <= 0) return null;
  return `This removes about ${size(over)} of the oldest history (${size(h.data_bytes)} in use, new limit ${capMiB.toLocaleString()} MiB).`;
}
