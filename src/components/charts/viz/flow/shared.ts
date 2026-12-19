// Shared, pure helpers for the file/process flow views (source 2 in VISION-io-viz.md).
// No React, DOM or three.js imports, so node tests can run them. A missing reading stays missing: unknown byte
// counts (fanotify, bytes_unknown) are counted separately and never added into a byte total.

/** Categorical slots for process, folder or drive identity. Fixed order, never cycled; extras fold into "Other". */
export const CATEGORICAL_DARK = ["#338ced", "#e76624", "#00a888", "#d28e05", "#8b98a9", "#0aac23", "#f87171"] as const;
/** Light-surface slots (dataviz palette). Its contrast check WARNs below 3:1, so these need visible labels. */
export const CATEGORICAL_LIGHT = ["#257de0", "#f47230", "#00b894", "#f2a600", "#5b6b82", "#008a17", "#b42318"] as const;
export const MAX_CATEGORIES = 7;
export const OTHER = "Other";
/** Label for a row whose program name is empty: its bytes are real, the process just was not named. */
export const NOT_ATTRIBUTED_LABEL = "not attributed";

export type Dir = "r" | "w";

/** Drive letter of a MapIO path ("E:\\Data" -> "E:"), or null when the path has none (UNC, empty). */
export function driveOf(path: string): string | null {
  const m = /^([A-Za-z]:)/.exec(path ?? "");
  return m ? m[1].toUpperCase() : null;
}

/** The root the engine writes for an I/O whose file path the capture could not resolve ("Unresolved\\<program>"). Internal. */
export const UNRESOLVED_ROOT = "Unresolved";
/** What a flow shows for its volume when the capture did not read one: the flow reads "<process> → volume not read". */
export const VOLUME_NOT_READ = "volume not read";
/** Why the flow has no volume, as far as the data says: the capture did not resolve the path. Its bytes stay in every total. */
export const UNRESOLVED_REASON = "The capture could not read a file path for this I/O, so no volume is known for it. Its bytes are counted in the totals.";

/** True for a path the engine wrote for an I/O with no resolved path ("Unresolved\\<program>"), or the bare root. */
export function isUnresolvedPath(path: string): boolean {
  const p = path ?? "";
  return p === UNRESOLVED_ROOT || p.startsWith(UNRESOLVED_ROOT + "\\") || p.startsWith(UNRESOLVED_ROOT + "/");
}

/** True for a program name the engine writes when the process image could not be read ("pid 1234"): an unresolved program. */
export function isUnresolvedProgram(name: string): boolean {
  return /^pid \d+$/.test(name ?? "");
}

/** The label a program column shows: an empty name is "not attributed"; a pid name says the image was not read. */
export function programLabel(name: string): string {
  if (!name) return NOT_ATTRIBUTED_LABEL;
  return isUnresolvedProgram(name) ? `${name} (image not read)` : name;
}

/** The program an unresolved path belongs to ("Unresolved\\chrome.exe" -> "chrome.exe"); "" for the bare root. */
export function unresolvedProgramOf(path: string): string {
  return (path ?? "").replace(/^Unresolved[\\/]/, "").replace(/^Unresolved$/, "");
}

/** The label of an unresolved flow: its process and the volume it could not be read to, e.g. "chrome.exe → volume not read". */
export function unresolvedGroupLabel(program: string): string {
  return `${program || "unknown process"} → ${VOLUME_NOT_READ}`;
}

/** True for a group key made by unresolvedGroupLabel(): the flow has no volume. */
export function isUnresolvedGroup(key: string): boolean {
  return key.endsWith(` → ${VOLUME_NOT_READ}`);
}

/** The name a folder node shows in a 2D or 3D view: an unresolved folder reads as its process → volume. */
export function unresolvedNodeLabel(name: string, path?: string): string {
  if (isUnresolvedPath(path ?? "") || name === UNRESOLVED_ROOT) {
    const program = unresolvedProgramOf(path ?? "") || (name === UNRESOLVED_ROOT ? "" : name);
    return program ? unresolvedGroupLabel(program) : VOLUME_NOT_READ;
  }
  return name;
}

/** The neutral ink for unresolved items: the theme's --muted token, as a hex for canvas and WebGL (matches styles.css). */
export const MUTED_HEX = { dark: "#b0b8c8", light: "#4b546b" } as const;

/** True for a label programLabel() made for an unresolved program (the drawn text, not the raw name). */
export function isUnresolvedProgramLabel(label: string): boolean {
  return label.endsWith(" (image not read)");
}

/** The group a path belongs to in the flow views: its drive letter, "<process> → volume not read" for an unresolved path, or "other". */
export function groupKeyOf(path: string): string {
  if (isUnresolvedPath(path)) return unresolvedGroupLabel(unresolvedProgramOf(path));
  return driveOf(path) ?? "other";
}

/** Read or write direction of a feed row, or null for create, delete, rename and anything unrecognised. */
export function dirOf(op: string, category?: string): Dir | null {
  if (category) {
    if (category.endsWith("_read")) return "r";
    if (category.endsWith("_write")) return "w";
  }
  if (op === "read") return "r";
  if (op === "write") return "w";
  return null;
}

/** A finite, non-negative number, else 0. Only for values that are truly measured zero-or-more; never for a missing reading. */
export function nonNeg(v: unknown): number {
  return typeof v === "number" && Number.isFinite(v) && v >= 0 ? v : 0;
}

/**
 * Keep the top `n` items by key (descending). The rest are folded into one bucket built by `makeOther`.
 * Returns at most n + 1 items; the bucket is only added when something was folded.
 */
export function capTop<T>(items: readonly T[], key: (t: T) => number, n: number, makeOther: (rest: T[]) => T): T[] {
  const sorted = [...items].sort((a, b) => key(b) - key(a));
  if (sorted.length <= n) return sorted;
  return [...sorted.slice(0, n), makeOther(sorted.slice(n))];
}

/** Bytes per second as text with a unit. Non-finite input renders as "n/a", never as 0. */
export function fmtRate(bps: number): string {
  if (!Number.isFinite(bps)) return "n/a";
  const units = ["B/s", "KB/s", "MB/s", "GB/s", "TB/s"];
  let v = Math.max(0, bps);
  let i = 0;
  while (v >= 1000 && i < units.length - 1) {
    v /= 1000;
    i++;
  }
  return `${v >= 100 || i === 0 ? v.toFixed(0) : v.toFixed(1)} ${units[i]}`;
}

/** Bytes as text. Non-finite input renders as "n/a". */
export function fmtBytes(b: number): string {
  if (!Number.isFinite(b)) return "n/a";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let v = Math.max(0, b);
  let i = 0;
  while (v >= 1000 && i < units.length - 1) {
    v /= 1000;
    i++;
  }
  return `${v >= 100 || i === 0 ? v.toFixed(0) : v.toFixed(1)} ${units[i]}`;
}

/** Theme-aware categorical colors. Reads the app's data-theme attribute at call time; dark is the default. */
export function categoricalPalette(theme: string | null | undefined): readonly string[] {
  return theme === "light" ? CATEGORICAL_LIGHT : CATEGORICAL_DARK;
}

/** Slot color for index i; indexes past the last slot return the last-resort neutral (the caller folds them into Other). */
export function slotColor(i: number, theme: string | null | undefined): string {
  const p = categoricalPalette(theme);
  return i < p.length ? p[i] : "currentColor";
}

/**
 * Rolling window for live rows: keep the rows already held plus the fresh ones whose time `t` is within `keepMs`
 * of `now` (t >= now - keepMs). Rows older than the window are dropped; nothing is added or changed in place.
 */
export function appendWindow<T extends { t: number }>(prev: readonly T[], fresh: readonly T[], now: number, keepMs: number): T[] {
  const cutoff = now - keepMs;
  return [...prev, ...fresh].filter((r) => r.t >= cutoff);
}
