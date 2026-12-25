/**
 * what a result's numbers are made of, in one place, so the results table, the Analysis view, the CSV and
 * the HTML/SVG exports all say the same thing (headline basis, latency source, pass spread, I/O counts, validity).
 * Pure, no React; its imports are erased types and other pure modules. Old records (no `latency_source`,
 * no flags, no spread fields) must give sensible text, never "undefined" or "NaN".
 */
import { engineUsed } from "./engineUsed";
import { runCondition } from "./runCondition";
import { idleWaitLines } from "./idleWaits";
import type { BenchResult, BenchRun, Changepoint, RunDiff, PooledLat } from "./types";
import { describeDiffs, compareFailed } from "./runDiff";
import { ptsReportHtml } from "./ptsReport";
import { flagLines, hasResult, tailValid, verdict } from "./benchValidity";

const mbs = (v: number) => `${(v / 1e6).toFixed(2)} MB/s`;
const ops = (r: Pick<BenchResult, "ops_r" | "ops_w">) => (r.ops_r ?? 0) + (r.ops_w ?? 0);

/** What `mbps` and `iops` are: one pass, the fastest of several, the median of several, or the steady window. */
export function headlineBasis(r: Pick<BenchResult, "passes" | "headline_policy" | "steady_whole_mbps" | "steady_rounds">): string {
  if (r.steady_whole_mbps != null) return `mean of the last 5 steady-state rounds (whole-run mean ${mbs(r.steady_whole_mbps)})`;
  const n = r.passes ?? 1;
  if (n > 1) return r.headline_policy === "median" ? `median of ${n} passes` : `fastest of ${n} passes (peak)`;
  return "single pass";
}

/** Which measurement latency, percentiles, the histogram, max and the 100 ms trace describe. */
export function latencySource(r: Pick<BenchResult, "latency_source" | "passes">): string {
  if (r.latency_source === "fastest_pass_whole_run") return "whole measurement of the fastest pass";
  if (r.latency_source === "fastest_pass") return (r.passes ?? 1) > 1 ? "fastest pass" : "the one measured pass";
  if (r.latency_source === "external_tool") return (r.passes ?? 1) > 1 ? "external tool (fastest pass)" : "external tool summary";
  if (r.latency_source) return `unknown latency source "${r.latency_source}" (written by a newer MapIO?)`;
  return (r.passes ?? 1) > 1 ? "fastest pass (older record: not stored, assumed)" : "the one measured pass";
}

/** How each request's latency was stamped (`lat_stamp`): submit-to-completion vs request-to-completion (turnaround). */
export function latencyStampLabel(latStamp?: string): string | null {
  switch (latStamp) {
    case "batch": return "submit-to-completion (batch stamp)";
    case "per_entry": return "submit-to-completion (per-entry stamp)";
    case "sync": return "submit-to-completion (blocking)";
    case "turnaround": return "request-to-completion (turnaround, includes host wait)";
    case "none": return "none (lean stats)";
    default: return null;
  }
}

/** Pooled percentiles are backed by the pooled request count, not the selected pass count. */
export function pooledLatencyLine(p: PooledLat): string {
  const value = (us: number) => `${us.toFixed(1)} µs`;
  const tail = (label: string, q: number, us: number) => `${label} ${tailValid(p.ops, q) ? value(us) : "n/a (too few I/Os)"}`;
  return `Pooled over ${p.passes} passes (${p.ops.toLocaleString()} requests): mean ${value(p.avg_us)}${p.stddev_us != null ? `, stddev ${value(p.stddev_us)}` : ""}, p50 ${value(p.p50_us)}, ${tail("p99", 0.99, p.p99_us)}, ${tail("p99.9", 0.999, p.p999_us)}, ${tail("p99.99", 0.9999, p.p9999_us)}.`;
}

/**
 * Compare table: is B inside A's pass-to-pass range? Same basis as the table columns and the delta: B's median when
 * both runs have one, else B's headline. null when A has one pass (no spread to be inside of).
 */
export function insideASpread(
  a: Pick<BenchResult, "pass_mbps" | "min_mbps" | "max_mbps" | "median_mbps" | "mbps">,
  b: Pick<BenchResult, "median_mbps" | "mbps">,
): boolean | null {
  const passes = a.pass_mbps ?? [];
  if (passes.length < 2) return null;
  const lo = a.min_mbps ?? Math.min(...passes);
  const hi = a.max_mbps ?? Math.max(...passes);
  const v = a.median_mbps != null && b.median_mbps != null ? b.median_mbps : b.mbps;
  return v >= lo && v <= hi;
}

/** Median / min / max, spread and the median interval, or the reason there is none. Empty for a single pass. */
export function spreadLine(r: Pick<BenchResult, "passes" | "pass_mbps" | "median_mbps" | "min_mbps" | "max_mbps" | "pass_cv" | "median_ci_low" | "median_ci_high" | "median_ci_confidence">): string {
  if ((r.passes ?? 1) < 2 && !(r.pass_mbps && r.pass_mbps.length > 1)) return "";
  const parts: string[] = [];
  if (r.median_mbps != null) parts.push(`median ${mbs(r.median_mbps)}`);
  if (r.min_mbps != null && r.max_mbps != null) parts.push(`range ${mbs(r.min_mbps)} to ${mbs(r.max_mbps)}`);
  if (r.pass_cv != null) parts.push(`CV ${(r.pass_cv * 100).toFixed(1)}%`);
  if (r.median_ci_low != null && r.median_ci_high != null && r.median_ci_confidence != null) {
    parts.push(`median interval ${mbs(r.median_ci_low)} to ${mbs(r.median_ci_high)} (${(r.median_ci_confidence * 100).toFixed(1)}% confidence)`);
  } else if (r.pass_cv != null) {
    parts.push("95% median interval not reached with this many passes");
  }
  return parts.join(" · ");
}

/** Request count and the percentiles that count cannot back. */
export function ioCountLine(r: Pick<BenchResult, "ops_r" | "ops_w" | "too_few_ios">): string {
  const n = ops(r);
  const few = r.too_few_ios ?? [];
  return few.length ? `${n.toLocaleString("en-US")} requests · too few I/Os for ${few.join(", ")}` : `${n.toLocaleString("en-US")} requests`;
}

/** The provenance block shown under a result everywhere: one short line each. */
export function provenanceLines(r: BenchResult): string[] {
  const lines = [`Speed / IOPS: ${headlineBasis(r)}`, `Latency, percentiles, histogram and trace: ${latencySource(r)}`];
  const spread = spreadLine(r);
  if (spread) lines.push(`Passes: ${spread}`);
  lines.push(`I/O count: ${ioCountLine(r)}`);
  if (r.submit_lat_avg_us != null) lines.push("Latency is intended-time (from when the paced request was due); the submit-time view is listed beside it.");
  lines.push(...changeLines(r));
  const th = thermalLine(r);
  if (th) lines.push(th);
  if (r.passthrough_issue) {
    const pi = r.passthrough_issue;
    lines.push(`Passthrough: ${pi.pending} calls pending, ${pi.done_in_call} finished inside the call.`);
    if (pi.note) lines.push(pi.note);
  }
  return lines;
}

const windowText = (w: [number, number] | null | undefined) => (w ? `${w[0].toFixed(0)}-${w[1].toFixed(0)}` : "");
const shiftPct = (c: Changepoint) => (c.before_bps > 0 ? `${c.after_bps >= c.before_bps ? "+" : "-"}${Math.round((Math.abs(c.after_bps - c.before_bps) / c.before_bps) * 100)}%` : "");

const kToC = (k: number | undefined) => (typeof k === "number" && k > 0 ? (k - 273.15).toFixed(0) : "");
type Counter = "wctt_min" | "cctt_min" | "tmt1_count" | "tmt2_count";
const saturatedNvmeCounter = (value: number | undefined): boolean => value === 0xffff_ffff;
const delta = (r: BenchResult, f: Counter): number | "" => {
  const a = r.thermal_start?.[f];
  const b = r.thermal_end?.[f];
  // NVMe thermal counters saturate at all ones and do not wrap; after saturation the interval delta is unknowable.
  return typeof a === "number" && typeof b === "number" && !saturatedNvmeCounter(a) && !saturatedNvmeCounter(b) ? Math.max(0, b - a) : "";
};
const tmtDelta = (r: BenchResult): number | "" => {
  const a = delta(r, "tmt1_count");
  const b = delta(r, "tmt2_count");
  return a === "" || b === "" ? "" : a + b;
};

const timeDelta = (r: BenchResult, f: "tmt1_s" | "tmt2_s"): number | "" => {
    const a = r.thermal_start?.[f];
    const b = r.thermal_end?.[f];
    return typeof a === "number" && typeof b === "number" && !saturatedNvmeCounter(a) && !saturatedNvmeCounter(b) ? Math.max(0, b - a) : "";
};
const secsDelta = (r: BenchResult): number | "" => {
  const a = timeDelta(r, "tmt1_s");
  const b = timeDelta(r, "tmt2_s");
  return a === "" || b === "" ? "" : a + b;
};

/** M24 / RC-1: one line on the drive's thermal counters and temperature across the row (every reason the `throttled`
 * flag can come from); empty when nothing was read. */
export function thermalLine(r: BenchResult): string {
  const w = delta(r, "wctt_min");
  const c = delta(r, "cctt_min");
  const t = tmtDelta(r);
  const ts = secsDelta(r);
  const t0 = kToC(r.thermal_start?.temp_k);
  const t1 = kToC(r.thermal_end?.temp_k);
  const t1Count = delta(r, "tmt1_count");
  const t2Count = delta(r, "tmt2_count");
  const t1Secs = timeDelta(r, "tmt1_s");
  const t2Secs = timeDelta(r, "tmt2_s");
  if (w === "" && c === "" && t1Count === "" && t2Count === "" && t1Secs === "" && t2Secs === "" && !t0 && !t1) return "";
  const warnK = r.thermal_end?.warn_temp_k ?? r.thermal_start?.warn_temp_k;
  const warn = kToC(warnK);
  const peakK = Math.max(r.thermal_start?.temp_k ?? 0, r.thermal_end?.temp_k ?? 0);
  const parts: string[] = [];
  const saturated = (values: (number | undefined)[]) => values.some(saturatedNvmeCounter);
  if (w !== "") parts.push(`WCTT +${w} min`);
  else if (saturated([r.thermal_start?.wctt_min, r.thermal_end?.wctt_min])) parts.push("WCTT delta unavailable (counter saturated)");
  if (c !== "") parts.push(`CCTT +${c} min`);
  else if (saturated([r.thermal_start?.cctt_min, r.thermal_end?.cctt_min])) parts.push("CCTT delta unavailable (counter saturated)");
  if (t !== "") parts.push(`${t} thermal-management transitions${ts !== "" ? ` (+${ts} s)` : ""}`);
  else {
    if (t1Count !== "") parts.push(`TMT1 +${t1Count} transition(s)`);
    if (t2Count !== "") parts.push(`TMT2 +${t2Count} transition(s)`);
    if (ts !== "") parts.push(`thermal-management time +${ts} s`);
  }
  if (ts === "") {
    if (t1Secs !== "") parts.push(`TMT1 +${t1Secs} s`);
    if (t2Secs !== "") parts.push(`TMT2 +${t2Secs} s`);
  }
  // A combined transitions or duration figure that cannot be formed is disclosed, never silently dropped or zeroed.
  const gapState = (values: (number | undefined)[]) => (saturated(values) ? "counter saturated" : "not recorded");
  if (t === "") parts.push(`thermal-management transitions unavailable (${gapState([r.thermal_start?.tmt1_count, r.thermal_end?.tmt1_count, r.thermal_start?.tmt2_count, r.thermal_end?.tmt2_count])})`);
  if (ts === "") parts.push(`thermal-management duration unavailable: ${gapState([r.thermal_start?.tmt1_s, r.thermal_end?.tmt1_s, r.thermal_start?.tmt2_s, r.thermal_end?.tmt2_s])}`);
  const temps = t0 || t1 ? `${parts.length ? "; " : ""}drive ${t0 || "?"} to ${t1 || "?"} C` : "";
  const reached = warnK && peakK >= warnK ? " (reached the warning threshold)" : "";
  return `Thermal counters across the measured passes: ${parts.join(", ")}${temps}${warn ? `; warning threshold ${warn} C${reached}` : ""}. Minute counters miss throttles shorter than a minute or below the warning threshold.`;
}

/** 5.9 lines: the steady window and state, the G2 drop, and the level changes. None for rows that have none. */
export function changeLines(r: BenchResult): string[] {
  const out: string[] = [];
  // "PTS 2.0.2 window" (20% / 10%), kept apart from the app's own 2% / 1% settle gate (`steady`), which can disagree.
  if (r.steady_state) out.push(`PTS 2.0.2 window: ${r.steady_state === "reached" ? "reached" : "not reached"}${r.steady_window_s ? ` (window ${windowText(r.steady_window_s)} s)` : " (fewer than five rounds)"}.`);
  if (r.cache_drop) out.push(`First sustained drop at ${r.cache_drop.at_s} s after ${(r.cache_drop.bytes_before / 1e9).toFixed(2)} GB (${(r.cache_drop.before_bps / 1e6).toFixed(0)} to ${(r.cache_drop.after_bps / 1e6).toFixed(0)} MB/s)${r.cache_drop.early_baseline ? ", baseline under 10 s" : ""}; the cause is not shown by throughput alone.`);
  if (r.changepoints?.length) out.push(`Level changes at ${r.changepoints.map((c) => `${c.at_s} s (${shiftPct(c)})`).join(", ")}.`);
  // a drop in a measured pass other than the one the row reports (the warm-up is not listed).
  let n = 0;
  for (const p of r.pass_detail ?? []) {
    if (p.warmup) continue;
    n += 1;
    const c = p.cache_drop;
    if (c && !(r.cache_drop && r.cache_drop.at_s === c.at_s && r.cache_drop.bytes_before === c.bytes_before)) out.push(`Pass ${n}: first sustained drop at ${c.at_s} s after ${(c.bytes_before / 1e9).toFixed(2)} GB${c.early_baseline ? ", baseline under 10 s" : ""}.`);
  }
  return out;
}

/** Extra CSV columns beyond `CSV_VALIDITY_HEADERS` (which already carries verdict, flags, passes, median/min/max, too_few_ios). */
export const CSV_PROVENANCE_HEADERS = ["headline_basis", "latency_source", "pass_cv_pct", "median_ci_low_MBps", "median_ci_high_MBps", "median_ci_confidence_pct", "steady_whole_MBps", "steady_range_pct", "steady_slope_pct", "pts_steady", "lat_avg_us", "submit_avg_us", "submit_p99_us", "steady_state", "steady_window_s", "cache_drop_s", "cache_drop_GB", "changepoints_s", "drive_temp_start_C", "drive_temp_end_C", "warn_temp_C", "wctt_delta_min", "cctt_delta_min", "tmt_transitions_delta", "link", "passthrough_pending", "passthrough_done_in_call", "passthrough_note"];
/** Paced arrival cohorts exported separately from completion-window totals; JSON columns retain full histograms per pass. */
export const CSV_PRESSURE_HEADERS = ["pressure_offered_iops", "pressure_arrivals_scheduled", "pressure_arrivals_attempted", "pressure_arrivals_issued", "pressure_arrival_completions", "pressure_completions_window", "pressure_failures", "pressure_late", "pressure_unserved", "pressure_achieved_iops", "pressure_latency_basis", "pressure_arrival_latency_ops", "pressure_arrival_p50_us", "pressure_arrival_p99_us", "pressure_arrival_p999_us", "pressure_arrival_p9999_us", "pressure_arrival_p99999_us", "pressure_arrival_too_few_ios", "pressure_json", "pressure_passes_json"];

const f1 = (v: number | null | undefined, k = 1) => (typeof v === "number" && Number.isFinite(v) ? v.toFixed(k) : "");
const fm = (v: number | null | undefined) => (typeof v === "number" && Number.isFinite(v) ? (v / 1e6).toFixed(2) : "");

export function csvProvenanceCells(r: BenchResult): (string | number)[] {
  return [
    headlineBasis(r),
    latencySource(r),
    r.pass_cv != null ? (r.pass_cv * 100).toFixed(2) : "",
    fm(r.median_ci_low),
    fm(r.median_ci_high),
    r.median_ci_confidence != null ? (r.median_ci_confidence * 100).toFixed(1) : "",
    fm(r.steady_whole_mbps),
    f1(r.steady_range_pct, 2),
    f1(r.steady_slope_pct, 2),
    r.pts_steady == null ? "" : r.pts_steady ? "yes" : "no",
    f1(r.lat_avg_us),
    f1(r.submit_lat_avg_us),
    f1(r.submit_p99_us),
    r.steady_state ?? "",
    windowText(r.steady_window_s),
    r.cache_drop ? r.cache_drop.at_s : "",
    r.cache_drop ? (r.cache_drop.bytes_before / 1e9).toFixed(2) : "",
    (r.changepoints ?? []).map((c) => c.at_s).join(";"),
    kToC(r.thermal_start?.temp_k),
    kToC(r.thermal_end?.temp_k),
    kToC(r.thermal_end?.warn_temp_k ?? r.thermal_start?.warn_temp_k),
    delta(r, "wctt_min"),
    delta(r, "cctt_min"),
    tmtDelta(r),
    r.thermal_end?.link ?? r.thermal_start?.link ?? "",
    r.passthrough_issue?.pending ?? "",
    r.passthrough_issue?.done_in_call ?? "",
    r.passthrough_issue?.note ?? "",
  ];
}

/** CSV projection of paced arrivals; percentile support is checked against the arrival-latency cohort's own I/O count. */
export function csvPressureCells(r: BenchResult): (string | number)[] {
  const p = r.pressure;
  const lat = p?.arrival_latency;
  const percentile = (key: "p50_us" | "p99_us" | "p999_us" | "p9999_us" | "p99999_us", q: number) =>
    typeof lat?.[key] === "number" && tailValid(lat.ops, q) ? f1(lat[key]) : "";
  const tooFew = lat
    ? ([
        ["p50", "p50_us", 0.5],
        ["p99", "p99_us", 0.99],
        ["p99.9", "p999_us", 0.999],
        ["p99.99", "p9999_us", 0.9999],
        ["p99.999", "p99999_us", 0.99999],
      ] as const).filter(([, key, q]) => typeof lat[key] === "number" && !tailValid(lat.ops, q)).map(([label]) => label).join(";")
    : "";
  const pressurePasses = (r.pass_detail ?? []).flatMap((pass, index) => pass.pressure ? [{ pass: index + 1, warmup: pass.warmup, ...pass.pressure }] : []);
  return [
    p?.offered_iops ?? "",
    p?.arrivals_scheduled ?? "",
    p?.arrivals_attempted ?? "",
    p?.arrivals_issued ?? "",
    p?.arrival_completions ?? "",
    p?.completions ?? "",
    p?.failures ?? "",
    p?.late ?? "",
    p?.unserved ?? "",
    f1(p?.achieved_iops),
    p?.latency_basis ?? "",
    lat?.ops ?? "",
    percentile("p50_us", 0.5),
    percentile("p99_us", 0.99),
    percentile("p999_us", 0.999),
    percentile("p9999_us", 0.9999),
    percentile("p99999_us", 0.99999),
    tooFew,
    p ? JSON.stringify(p) : "",
    pressurePasses.length ? JSON.stringify(pressurePasses) : "",
  ];
}

/** Escapes text for HTML and SVG: run labels, test names and drive strings are user- or drive-supplied. */
export function escapeHtml(s: unknown): string {
  return String(s ?? "")
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

const bsLabel = (b: number) => (b >= 1048576 ? `${b / 1048576}M` : b >= 1024 ? `${b / 1024}K` : `${b}B`);

/** A tail percentile only when the request count backs it (n >= 10 / (1 - q)); otherwise the reason. */
/** Too few I/Os names the cell; a value of 0 (not measured, e.g. a record from before the deep tails) is "–", never "0.0 µs". */
const tailCell = (r: BenchResult, us: number | undefined, q: number) => (tailValid(ops(r), q) ? (typeof us === "number" && us > 0 ? `${us.toFixed(1)} µs` : "–") : "n/a (too few I/Os)");

/** The benchmark HTML report as a string (the screen downloads it). Every number carries its basis; nothing is dropped. */
/**
 * Buffer separation as the run applied it. A request is "applied" only when a result's recorded placement says so: large
 * pages turn separation off (each huge page already has its own page-directory entry), so a requested run with large
 * pages reads "not applied" with the reason.
 */
export function separationText(run: Pick<BenchRun, "separate_buffers" | "large_pages" | "results">): string {
  if (!run.separate_buffers) return "no";
  const results = run.results ?? [];
  if (results.length === 0) return "requested";
  if (results.some((r) => (r.buffer_placement ?? "").split(", ").includes("separated"))) return "yes (applied)";
  return run.large_pages ? "requested, not applied (large pages)" : "requested, not applied";
}

/** The placements the results recorded, once each ("node:1 (preferred)" on Windows, "node:1" on Linux): the applied state. */
export function appliedPlacementText(run: Pick<BenchRun, "results">): string {
  const seen = [...new Set((run.results ?? []).map((r) => r.buffer_placement ?? "").filter((p) => p !== ""))];
  return seen.length === 0 ? "none recorded" : seen.join("; ");
}

export function buildPtsHtml(run: BenchRun): string {
  const rows = run.results
    .map((r) => {
      const spread = spreadLine(r);
      return `<tr><td>${escapeHtml(r.name)}</td><td>${escapeHtml(r.engine ?? "not recorded")}</td><td>${bsLabel(r.bs)}</td><td>Q${r.qd} T${Math.max(1, r.threads)}</td><td>${r.read_pct}%</td><td>${hasResult(r.flags) ? mbs(r.mbps) : "no result"}</td><td>${escapeHtml(headlineBasis(r))}</td><td>${r.median_mbps != null ? mbs(r.median_mbps) : "–"}</td><td>${r.min_mbps != null && r.max_mbps != null ? `${mbs(r.min_mbps)} to ${mbs(r.max_mbps)}` : "–"}</td><td>${escapeHtml(spread || "–")}</td><td>${hasResult(r.flags) ? Math.round(r.iops) : "–"}</td><td>${escapeHtml(ioCountLine(r))}</td><td>${hasResult(r.flags) ? `${r.lat_avg_us.toFixed(1)} µs` : "–"}</td><td>${tailCell(r, r.p99_us, 0.99)}</td><td>${tailCell(r, r.p9999_us, 0.9999)}</td><td>${tailCell(r, r.p99999_us, 0.99999)}</td><td>${tailCell(r, r.p999999_us, 0.999999)}</td><td>${tailCell(r, r.p9999999_us, 0.9999999)}</td><td>${tailCell(r, r.p99999999_us, 0.99999999)}</td><td>${tailCell(r, r.p999999999_us, 0.999999999)}</td><td>${hasResult(r.flags) ? `${r.max_us.toFixed(1)} µs` : "–"}</td><td>${escapeHtml(latencySource(r))}</td><td>${r.submit_lat_avg_us != null ? `avg ${r.submit_lat_avg_us.toFixed(1)} µs${r.submit_p99_us != null ? `, p99 ${r.submit_p99_us.toFixed(1)} µs` : ""}` : "–"}</td><td>${escapeHtml(verdict(r.flags, r.steady))}</td><td>${escapeHtml((r.flags ?? []).join(", ") || "–")}</td></tr>`;
    })
    .join("");
  // Every pass of every test (the discarded warm-up marked), so the report holds what the run measured, not only headlines.
  const passRowsHtml = run.results
    .flatMap((r) =>
      (r.pass_detail ?? []).map(
        (p, i) => `<tr><td>${escapeHtml(r.name)}</td><td>${i}</td><td>${p.warmup ? "yes" : "no"}</td><td>${mbs(p.mbps)}</td><td>${Math.round(p.iops)}</td><td>${p.lat_avg_us.toFixed(1)} µs</td><td>${p.p99_us.toFixed(1)} µs</td><td>${p.max_us.toFixed(1)} µs</td><td>${p.slowest_pct != null ? `${p.slowest_pct.toFixed(0)}%` : "–"}</td><td>${escapeHtml((p.flags ?? []).join(", ") || "–")}</td></tr>`,
      ),
    )
    .join("");
  const passTable = passRowsHtml
    ? `<h2>Every pass</h2><table><thead><tr><th>Test</th><th>Pass</th><th>Warm-up</th><th>Speed</th><th>IOPS</th><th>Avg latency</th><th>p99</th><th>Max</th><th>Slowest second</th><th>Flags</th></tr></thead><tbody>${passRowsHtml}</tbody></table>`
    : "";
  return `<!doctype html><html><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; img-src data:"><title>MapIO PTS Report - ${escapeHtml(run.label)}</title>
<style>body{font-family:system-ui,sans-serif;background:#0b1220;color:#e2e8f0;padding:24px}table{border-collapse:collapse;width:100%;margin-top:16px}th,td{border:1px solid #334155;padding:8px 12px;text-align:left}th{background:#1e293b}</style>
</head><body><h1>MapIO Benchmark Report${run.pts ? "" : " (file run, not a SNIA PTS 2.0.2 result)"}</h1>
${run.pts ? ptsReportHtml(run.pts, escapeHtml) : ""}
<p${run.pts ? ' hidden' : ''}><b>Omitted compared with SNIA PTS 2.0.2:</b> purge, 2x-capacity 128 KiB preconditioning, the 25-round steady-state loop (rounds here are single-shot rows), three tracked variables, an active range of 75-100% of the device. Span here: ${escapeHtml(run.size_mb)} MB.</p>
<p><b>Run:</b> ${escapeHtml(run.label)} · <b>File:</b> ${escapeHtml(run.size_mb)} MiB · <b>Model:</b> ${escapeHtml(run.drive_model ?? "unavailable")} · <b>Rev:</b> ${escapeHtml(run.drive_revision ?? "–")} · <b>Bus:</b> ${escapeHtml(run.drive_bus ?? "–")}</p>
<p><b>Settings:</b> unbuffered=${String(run.unbuffered ?? true)}, write_through=${String(run.write_through ?? true)}, affinity=${escapeHtml(run.affinity ?? "none")}, buffer NUMA=${escapeHtml(run.numa ?? "none")} (applied: ${escapeHtml(appliedPlacementText(run))}), large pages=${String(!!run.large_pages)}, separated buffers=${escapeHtml(separationText(run))}, pattern=${escapeHtml(run.pattern ?? "random")}, passes per test=${escapeHtml(run.repeat ?? 1)}, os=${escapeHtml(run.os_build ?? "–")}, app=${escapeHtml(run.app_version ?? "–")}</p>
<p><b>I/O engine used:</b> ${escapeHtml(engineUsed(run))} · <b>Storage driver:</b> ${escapeHtml(runCondition(run, "driver"))} · <b>Version:</b> ${escapeHtml(runCondition(run, "driver_version"))}</p>
<p><b>Filter drivers and layers:</b> ${escapeHtml(runCondition(run, "filters"))} (virus scanners and many backup filters sit at the file system and are not listed)</p>
${idleWaitLines(run).map((l) => `<p>${escapeHtml(l)}</p>`).join("")}
<p>Headline method: ${escapeHtml(run.headline_policy ?? "peak (legacy)")}. The "Headline basis" and "Latency source" columns say which pass or window each row's speed and latency come from; latency is never a pooled median of passes.</p>
<table><thead><tr><th>Test</th><th>Engine</th><th>Block</th><th>QD/T</th><th>Read %</th><th>Speed (headline)</th><th>Headline basis</th><th>Median of passes</th><th>Slowest to fastest pass</th><th>Spread</th><th>IOPS</th><th>I/O count</th><th>Avg latency</th><th>p99</th><th>p99.99</th><th>p99.999</th><th>p99.9999</th><th>p99.99999</th><th>p99.999999</th><th>p99.9999999</th><th>Max</th><th>Latency source</th><th>Submit-time view</th><th>Verdict</th><th>Flags</th></tr></thead><tbody>${rows}</tbody></table>${passTable}
<ul>${run.results.flatMap((r) => flagLines(r.flags).map((l) => `<li>${escapeHtml(r.name)}: ${escapeHtml(l)}</li>`)).join("")}</ul>
</body></html>`;
}

/** Break `s` at spaces into pieces of at most `max` characters (a word longer than `max` is cut). */
function wrapText(s: string, max: number): string[] {
  const out: string[] = [];
  let cur = "";
  for (const word of s.split(" ")) {
    let w = word;
    while (w.length > max) {
      if (cur) {
        out.push(cur);
        cur = "";
      }
      out.push(w.slice(0, max));
      w = w.slice(max);
    }
    if (!cur) cur = w;
    else if (cur.length + 1 + w.length <= max) cur += " " + w;
    else {
      out.push(cur);
      cur = w;
    }
  }
  if (cur) out.push(cur);
  return out;
}

/** The "PNG in SVG" file: the chart's PNG, its series legend, and a caption band naming the row, verdict, flags, I/O count and provenance. */
export function buildSvgWithCaption(
  dataUrl: string,
  width: number,
  height: number,
  r: BenchResult | null,
  legend: readonly { label: string; color: string; dashed?: boolean }[] = [],
  context?: { provenance?: string[]; fixtureOnly?: boolean },
): string {
  const lines = r
    ? [
        ...(context?.provenance ?? []),
        `${r.name} · verdict ${verdict(r.flags, r.steady)}${r.flags?.length ? ` · flags: ${r.flags.join(", ")}` : ""}`,
        ...(context?.fixtureOnly ? ["Synthetic preview data · no storage I/O or performance measurements"] : provenanceLines(r)),
      ]
    : [];
  // 12 px sans-serif is about 6.6 px per character; wrap each caption line to the picture width so none is clipped.
  const perLine = Math.max(20, Math.floor((width - 16) / 6.6));
  const wrapped = lines.flatMap((l) => wrapText(l, perLine));
  const legendLines = legend.flatMap((item) => wrapText(item.label, perLine - 5).map((label, i) => ({ ...item, label, continuation: i > 0 })));
  const legendHeight = legendLines.length * 18;
  const band = legendHeight + wrapped.length * 16 + 10;
  const legendSvg = legendLines.map((item, i) => {
    const y = height + 16 + i * 18;
    const swatch = item.continuation ? "" : `<line x1="8" y1="${y - 4}" x2="20" y2="${y - 4}" stroke="${escapeHtml(item.color)}" stroke-width="2"${item.dashed ? ' stroke-dasharray="4 3"' : ""}/>`;
    return `${swatch}<text x="24" y="${y}" font-family="sans-serif" font-size="12" fill="${escapeHtml(item.color)}">${escapeHtml(item.label)}</text>`;
  }).join("");
  const text = wrapped.map((l, i) => `<text x="8" y="${height + 16 + legendHeight + i * 16}" font-family="sans-serif" font-size="12" fill="#e2e8f0">${escapeHtml(l)}</text>`).join("");
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height + band}"><title>${escapeHtml(r?.name ?? "MapIO chart")} (PNG image with legend and provenance; not a vector drawing)</title><rect width="${width}" height="${height + band}" fill="#0b1220"/><image href="${escapeHtml(dataUrl)}" width="${width}" height="${height}"/>${legendSvg}${text}</svg>`;
}

export interface DiffChipView {
  label: string;
  detail: string;
  level: "warn" | "info" | "error";
}

/** The chips the Analysis view shows when two runs are compared; a failed comparison is a visible error chip, never "no differences". */
export function diffChipViews(diffs: RunDiff[] | null, failed: boolean): DiffChipView[] {
  const chip = failed ? compareFailed("Could not compare runs") : describeDiffs(diffs);
  return chip ? [{ label: chip.short, detail: chip.lines.join("\n"), level: chip.level }] : [];
}
