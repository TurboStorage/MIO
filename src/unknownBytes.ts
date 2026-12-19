import { fmtBytes, fmtCount, fmtRate } from "./format";

/** Shown wherever the producer gave an operation but no byte count (fanotify). Never shown as 0 B. */
export const BYTES_UNKNOWN_LABEL = "bytes unknown (fanotify)";

/** A feed row: the label when the producer had no byte count, otherwise the size (blank for 0 bytes, as before). */
export function feedBytesText(e: { b: number; bytes_unknown?: boolean }): string {
  if (e.bytes_unknown) return BYTES_UNKNOWN_LABEL;
  return e.b ? fmtBytes(e.b) : "";
}

/**
 * A top-list value. Known rates win. A row with only unknown-size operations and no known bytes shows the label
 * instead of 0 B; any other row shows its known bytes as before.
 */
export function topValueText(it: { hr: number; hw: number; rb: number; wb: number; uo?: number }): string {
  if (it.hr + it.hw > 1) return fmtRate(it.hr + it.hw);
  if ((it.uo ?? 0) > 0 && it.rb + it.wb === 0) return BYTES_UNKNOWN_LABEL;
  return fmtBytes(it.rb + it.wb);
}

/** A ranking row's byte figure: the label when it has only unknown-size operations, otherwise its known bytes. */
export function rankBytesText(r: { rb: number; wb: number; uo?: number }): string {
  if (r.rb + r.wb === 0 && (r.uo ?? 0) > 0) return BYTES_UNKNOWN_LABEL;
  return fmtBytes(r.rb + r.wb);
}

/** Tooltip/detail line for operations whose byte count is unknown; empty string when there are none. */
export function unknownOpsText(uo: number | undefined): string {
  return uo && uo > 0 ? `${fmtCount(uo)} ops, ${BYTES_UNKNOWN_LABEL}` : "";
}
