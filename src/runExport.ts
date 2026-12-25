import type { BenchRun } from "./types";

/** The whole saved run as JSON, exactly as stored (every field, histogram and series): nothing is dropped or rounded. */
export function runToJson(run: BenchRun): string {
  return JSON.stringify(run, null, 2);
}

/** Fields left out of a redacted run. The same list and rules are in `src-tauri/src/redact.rs`; one fixture tests both. */
const REMOVED_KEYS = new Set(["journal_file", "series_file_dir", "drive_serial_hash", "target_path_hash", "launched_from", "parent_process", "start_control"]);
/** Fields that name one drive, volume or person: the field stays, its value goes. */
const HIDDEN_KEYS = new Set(["started_by", "serial_number", "unique_id", "eui64", "nguid", "wwn", "uuid", "volume_label", "blockers", "lock_blockers"]);
const isHidden = (key: string | undefined): boolean => key !== undefined && (HIDDEN_KEYS.has(key) || key.endsWith("serial"));
const HIDDEN = "[redacted]";
/** Names under /dev that are only a number of a disk. Everything else under /dev can hold a name or a serial number. */
const PLAIN_DEVICE = /^\/dev\/(?:nvme|sd|hd|vd|xvd|mmcblk|md|loop|sr|sg|ng|zram)[a-z0-9]*(?![A-Za-z0-9_/.-])/;

/** "explorer.exe (pid 4120)" becomes "[program] (pid 4120)". */
function scrubPrograms(text: string): string {
  const parts = text.split(" (pid ");
  for (let i = 0; i < parts.length - 1; i++) {
    let from = parts[i].length;
    while (from > 0 && !"\n(,:;".includes(parts[i][from - 1])) from -= 1;
    parts[i] = `${parts[i].slice(0, from)}${parts[i][from] === " " ? " " : ""}[program]`;
  }
  return parts.join(" (pid ");
}

/**
 * Replaces folder, file and device paths with [path], drive letters with [drive] and the names of running programs with
 * [program]. Disk numbers (PhysicalDrive1, /dev/nvme0n1) stay. A file name can hold commas, brackets and apostrophes, so a
 * path runs to its closing quote, or else to the next ": " or the end of the line: rather too much goes than too little.
 */
export function scrubPlaces(original: string): string {
  const text = scrubPrograms(original);
  if (/^[A-Za-z]:$/.test(text)) return "[drive]";
  const word = (c: string | undefined) => c !== undefined && /[A-Za-z0-9_]/.test(c);
  let out = "";
  for (let i = 0; i < text.length; ) {
    const prev = text[i - 1], c = text[i], next = text[i + 1], after = text[i + 2];
    const letter = !word(prev) && /[A-Za-z]/.test(c) && next === ":";
    if (letter && c <= "Z" && (after === undefined || " \t)'\",.;]".includes(after))) {
      out += "[drive]";
      i += 2;
      continue;
    }
    const windows = letter && (after === "\\" || after === "/");
    // \\server\share, \\?\Volume{...}, \Device\HarddiskVolume5\..., \??\C:\...; not \\.\PhysicalDrive1
    const named = c === "\\" && prev !== "\\" && next !== undefined && !/^\\\\[.?]\\PhysicalDrive\d+(?![A-Za-z0-9_\\])/i.test(text.slice(i, i + 40)) && /^(?:\\{2,}[^\\\s]|\\Device\\|\\\?\?\\)/i.test(text.slice(i));
    // /home/..., //server/share, file:///home/...; not the slashes of a web address
    const unix = c === "/" && (prev === undefined || " \t\r\n\"'`(=[<>,;:|~".includes(prev)) && /^\/+[^/\s]/.test(text.slice(i)) && !(next === "/" && /(?<![A-Za-z0-9+.-])https?:$/i.test(text.slice(Math.max(0, i - 10), i))) && !PLAIN_DEVICE.test(text.slice(i, i + 40));
    if (!windows && !named && !unix) {
      out += c;
      i += 1;
      continue;
    }
    const quote = prev === '"' || prev === "'" ? prev : undefined;
    i += 1;
    while (i < text.length && text[i] !== "\n" && text[i] !== "\r") {
      if (quote ? text[i] === quote && !word(text[i + 1]) : text[i] === ":" && text[i + 1] === " ") break;
      i += 1;
    }
    out += "[path]";
  }
  return out;
}

/** The values of the hidden fields, so that they also go where a text repeats them. */
function hiddenValues(value: unknown, key: string | undefined, into: Set<string>): void {
  if (typeof value === "string") {
    if (isHidden(key) && value.trim().length >= 5) into.add(value.trim());
  } else if (Array.isArray(value)) {
    for (const v of value) hiddenValues(v, key, into);
  } else if (value && typeof value === "object") {
    for (const [k, v] of Object.entries(value)) hiddenValues(v, k === "value" || isHidden(key) ? key : k, into);
  }
}

function redactValue(value: unknown, key: string | undefined, hidden: string[]): unknown {
  if (typeof value === "string") {
    if (isHidden(key)) return HIDDEN;
    let text = value;
    for (const h of hidden) text = text.split(h).join(HIDDEN);
    return scrubPlaces(text);
  }
  if (Array.isArray(value)) return value.map((v) => redactValue(v, key, hidden));
  if (value && typeof value === "object") {
    const out: Record<string, unknown> = {};
    for (const [k, v] of Object.entries(value)) if (!REMOVED_KEYS.has(k)) out[k] = redactValue(v, k === "value" || isHidden(key) ? key : k, hidden);
    return out;
  }
  return value;
}

/**
 * Shareable copy of a saved run: user names, folder and file paths, drive letters, serial numbers and other drive IDs, and the
 * program that started the run are gone. The numbers, the drive's model and firmware and the name you gave the run stay.
 */
export function runToRedactedJson(run: BenchRun): string {
  const hidden = new Set<string>();
  hiddenValues(run, undefined, hidden);
  return JSON.stringify(redactValue(run, undefined, [...hidden].sort((x, y) => y.length - x.length || (x < y ? -1 : 1))), null, 2);
}

export const PASS_CSV_HEADERS = ["test", "pass", "warmup", "start_ms", "end_ms", "secs", "throughput_MBps", "iops", "bytes_read", "bytes_written", "traffic_read", "traffic_written", "ops_read", "ops_written", "lat_avg_us", "p50_us", "p99_us", "p9999_us", "p99999_us", "max_us", "slowest_second_pct", "flags", "series_ms", "series_points", "engine"];

/** One row per pass of every test (the discarded warm-up included, marked), with the pass's whole series point count. */
export function passRows(run: BenchRun): unknown[][] {
  const out: unknown[][] = [];
  for (const r of run.results) {
    (r.pass_detail ?? []).forEach((p, i) => {
      out.push([r.name, i, p.warmup ? "yes" : "no", p.start_ms, p.end_ms, p.secs.toFixed(3), (p.mbps / 1e6).toFixed(3), p.iops.toFixed(1), p.bytes_r, p.bytes_w, p.traffic_r, p.traffic_w, p.ops_r, p.ops_w, p.lat_avg_us.toFixed(1), p.p50_us.toFixed(1), p.p99_us.toFixed(1), p.p9999_us.toFixed(1), p.p99999_us.toFixed(1), p.max_us.toFixed(1), p.slowest_pct ?? "", (p.flags ?? []).join(" | "), p.series_ms, p.series.length, r.engine ?? ""]);
    });
  }
  return out;
}

/** A run that was refused, or that moved no data and measured nothing: kept on disk, hidden from the list by default. */
export function isEmptyRun(run: Pick<BenchRun, "status" | "total_bytes_r" | "total_bytes_w" | "results">): boolean {
  if ((run.status ?? "").startsWith("refused")) return true;
  return (run.total_bytes_r ?? 0) + (run.total_bytes_w ?? 0) === 0 && (run.results?.length ?? 0) === 0;
}
