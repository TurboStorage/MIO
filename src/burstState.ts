// Burst run state text for the Markdown summary (PLAN-burst-time-limits item 3). A cache cliff is never shown without the
// conditions it happened under, and a field the run did not record says "not recorded" rather than being left out or guessed.
// Pure: no I/O. The JSON export is the run itself, so the new fields travel there unchanged (runExport.runToJson).
import type { BenchResult, BenchRun, BurstActual, BurstRowState, BurstRunState } from "./types";

const num = (v: unknown): v is number => typeof v === "number" && Number.isFinite(v);
const gb = (v: number) => `${(v / 1e9).toFixed(1)} GB`;
const trim1 = (v: number) => String(Number(v.toFixed(1)));
const rate = (v: number) => (v >= 1e9 ? `${(v / 1e9).toFixed(1)} GB/s` : `${(v / 1e6).toFixed(1)} MB/s`);

/** The run's starting conditions on one line; null when the run recorded none. */
export function runStateLine(s: BurstRunState | null | undefined): string | null {
  if (!s) return null;
  const parts: string[] = [];
  if (num(s.volume_total_bytes)) {
    let v = `volume ${gb(s.volume_total_bytes)}`;
    if (num(s.fill_pct)) v += `, ${trim1(s.fill_pct)}% full`;
    if (num(s.volume_free_bytes)) v += num(s.fill_pct) ? ` (${gb(s.volume_free_bytes)} free)` : `, ${gb(s.volume_free_bytes)} free`;
    parts.push(v);
  } else if (num(s.fill_pct)) parts.push(`${trim1(s.fill_pct)}% full`);
  if (num(s.disk_bytes)) parts.push(`disk ${gb(s.disk_bytes)}`);
  if (typeof s.trim_ran === "boolean") parts.push(s.trim_ran ? "TRIM ran" : "TRIM off");
  if (num(s.temp_c_start) && num(s.temp_c_end)) parts.push(`drive ${s.temp_c_start.toFixed(1)} to ${s.temp_c_end.toFixed(1)} C`);
  else if (num(s.temp_c_start)) parts.push(`drive ${s.temp_c_start.toFixed(1)} C at start`);
  else if (num(s.temp_c_end)) parts.push(`drive ${s.temp_c_end.toFixed(1)} C at end`);
  return parts.length ? parts.join(", ") : null;
}

/**
 * One row's cache-cliff result with its state, or null when the cliff detector did not watch the row (the runner sets
 * `burst_row_state` only on watched write rows). The cliff itself comes from `actual.cache_cliff`, its one record.
 * `rowNumber` is the row's 1-based position in the run.
 */
export function cliffLine(
  _name: string,
  rowNumber: number,
  row: BurstRowState | null | undefined,
  state: BurstRunState | null | undefined,
  actual: Pick<BurstActual, "ramp_secs" | "window_secs" | "cache_cliff"> | null | undefined,
): string | null {
  if (!row) return null;
  const c = actual?.cache_cliff;
  if (!c) {
    const secs = (num(actual?.ramp_secs) ? actual.ramp_secs : 0) + (num(actual?.window_secs) ? actual.window_secs : 0);
    return secs > 0 ? `no cliff seen in ${secs.toFixed(1)} s of writing` : "no cliff seen";
  }
  const at = num(c.run_bytes) ? gb(c.run_bytes) : "an unrecorded amount";
  const inRow = num(c.row_bytes) ? `: ${gb(c.row_bytes)}` : "";
  const fill = num(state?.fill_pct) ? `${trim1(state.fill_pct)}% full` : "fill not recorded";
  const idle = num(row.idle_secs_before_row) ? `${trim1(row.idle_secs_before_row)} s idle before` : "idle not recorded";
  const trim = typeof state?.trim_ran === "boolean" ? (state.trim_ran ? "TRIM ran" : "TRIM off") : "TRIM not recorded";
  const post = num(c.post_cliff_bytes_per_sec) ? `post-cache ${rate(c.post_cliff_bytes_per_sec)}` : "post-cache rate not recorded";
  const cause = c.cause ? `; cause: ${CLIFF_CAUSE[c.cause] ?? c.cause}${c.heat_checked === false ? " (heat not ruled out)" : ""}` : "";
  return `cliff at ${at} written (row ${rowNumber}${inRow}) at ${fill}, ${idle}, ${trim}; ${post}${cause}`;
}

/** Plain names for bench/burst_protocol.rs `name_cliff_causes`. */
export const CLIFF_CAUSE: Record<string, string> = {
  heat: "heat (thermal throttling)",
  cache_not_refilled: "fast cache not emptied since the last cliff (folding or garbage collection still running)",
  near_full: "nearly full drive (small fast cache, garbage collection)",
  fast_cache_full: "fast (SLC) cache full; the rate after it is the direct native-NAND (TLC/QLC) write rate",
};

/** The burst state as plain lines (run view): the run's starting conditions, then each watched write row's cliff result
 * and the evidence behind a named cause (indented). Empty for a run with no burst state. */
export function burstStateLines(run: BenchRun): string[] {
  const rows: BenchResult[] = run.results ?? [];
  const state = rows.map((r) => r.burst_run_state).find((s) => runStateLine(s));
  const out: string[] = [];
  rows.forEach((r, i) => {
    const l = cliffLine(r.name, i + 1, r.burst_row_state, r.burst_run_state ?? state, r.burst_run?.actual);
    if (l) out.push(`${r.name.replace(/\r?\n/g, " ")}: ${l}`);
    if (l) for (const e of r.burst_run?.actual?.cache_cliff?.cause_evidence ?? []) out.push(`  ${e.replace(/\r?\n/g, " ")}`);
  });
  const stateLine = runStateLine(state);
  if (!out.length && !stateLine) return [];
  return [...(stateLine ? [`Run state: ${stateLine}`] : []), ...out];
}

/** Markdown lines for the "Burst cache state" section; empty for a run with no burst state or no cliff result. */
export function burstStateMarkdown(run: BenchRun): string[] {
  const lines = burstStateLines(run);
  if (!lines.length) return [];
  return ["", "## Burst cache state", "", ...lines.map((l) => (l.startsWith("  ") ? `  - ${l.slice(2)}` : `- ${l}`))];
}
