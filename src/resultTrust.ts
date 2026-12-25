/**
 * Result trust: the headline (median and pass-to-pass spread) and the flags a reader should see before quoting a number.
 * Pure, no React; it imports only the shared median (./median) and the validity rules (./benchValidity), so `scripts/checks/result-trust.test.mjs` tests it through the TS loader.
 *
 * The backend (src-tauri/src/bench.rs combine_passes) already computes median/min/max for two or more passes and sets the flags
 * `passes_over_5pct_apart`, `host_limited`, `worker_host_limited`, `cpu_not_measured`, `qd_not_evaluated` and `too_few_ios`.
 * This module only presents them. It judges nothing the backend judges, so the two cannot disagree, except for the spread
 * threshold, which is mirrored below and guarded by a test that reads bench.rs.
 */

import { badgeLevel, flagLines, verdict, type Verdict } from "./benchValidity";
import { median as medianOf } from "./median";

/**
 * A run is unstable when its measured passes are more than this percent apart, as (fastest - slowest) / fastest.
 * Mirrors FLAG_PASSES_APART in bench.rs; change both together (a test fails if the Rust rule changes).
 */
export const INSTABILITY_PCT = 5;

export interface PassStats {
  passes: number;
  median: number;
  min: number;
  max: number;
  /** (max - min) / max as a percent; null for a single pass (no spread can be judged) or a non-positive max. */
  spreadPct: number | null;
  /** Largest distance of any pass from the median, as a percent of the median; null when it cannot be computed. */
  medianDevPct: number | null;
}

const finiteList = (v: number[] | undefined): number[] => (v ?? []).filter((x) => typeof x === "number" && Number.isFinite(x));
const fin = (x: number | undefined): x is number => typeof x === "number" && Number.isFinite(x);

/** Median, range and spread of the measured passes (bytes/s). null when there is no usable pass. */
export function passStats(passMbps: number[] | undefined): PassStats | null {
  const v = finiteList(passMbps).sort((a, b) => a - b);
  if (v.length === 0) return null;
  const min = v[0];
  const max = v[v.length - 1];
  const median = medianOf(v);
  const spreadPct = v.length >= 2 && max > 0 ? ((max - min) / max) * 100 : null;
  const medianDevPct = v.length >= 2 && median > 0 ? (Math.max(max - median, median - min) / median) * 100 : null;
  return { passes: v.length, median, min, max, spreadPct, medianDevPct };
}

/**
 * The backend's rule, on the raw fraction exactly as bench.rs writes it: `max > 0 && (max - min) / max > 0.05`.
 * Exactly at the limit is stable. Missing values are never "apart".
 */
export const isApart = (min: number | null, max: number | null): boolean => min != null && max != null && max > 0 && (max - min) / max > INSTABILITY_PCT / 100;

export type HeadlineBasis = "median" | "fastest" | "single";

export interface TrustInput {
  passes?: number;
  pass_mbps?: number[];
  mbps?: number;
  median_mbps?: number;
  min_mbps?: number;
  max_mbps?: number;
  headline_policy?: "median" | "peak";
  flags?: string[];
  too_few_ios?: string[];
  steady?: boolean | null;
  /** Requested outstanding I/Os (queue x threads); absent in results saved before it existed. */
  total_oio?: number;
  /** Achieved outstanding I/Os; absent when not judged or in older results. */
  qd_device?: number;
  /** Per-worker telemetry; absent in results saved before it existed. */
  workers?: unknown[];
}

export interface Headline {
  /** What `value` is: the median of the passes, the fastest pass (the legacy and "peak" headline), or the only pass. */
  basis: HeadlineBasis;
  value: number | null;
  median: number | null;
  min: number | null;
  max: number | null;
  spreadPct: number | null;
  medianDevPct: number | null;
  passes: number;
}

/**
 * The headline to show first. With two or more passes the median and spread are always available, whatever the stored
 * headline policy was, so a "fastest pass" headline never hides them. The backend's own median/min/max win when present.
 */
export function headline(r: TrustInput): Headline {
  const stats = passStats(r.pass_mbps);
  const passes = stats?.passes ?? Math.max(0, r.passes ?? 0);
  const median = fin(r.median_mbps) ? r.median_mbps : stats && stats.passes >= 2 ? stats.median : null;
  const min = fin(r.min_mbps) ? r.min_mbps : stats && stats.passes >= 2 ? stats.min : null;
  const max = fin(r.max_mbps) ? r.max_mbps : stats && stats.passes >= 2 ? stats.max : null;
  const spreadPct = min != null && max != null && max > 0 && passes >= 2 ? ((max - min) / max) * 100 : null;
  const medianDevPct = stats?.medianDevPct ?? null;
  if (passes < 2 || median == null) return { basis: "single", value: fin(r.mbps) ? r.mbps : null, median: null, min: null, max: null, spreadPct: null, medianDevPct: null, passes };
  const onMedian = r.headline_policy === "median";
  return { basis: onMedian ? "median" : "fastest", value: onMedian ? median : fin(r.mbps) ? r.mbps : null, median, min, max, spreadPct, medianDevPct, passes };
}

export type TrustLevel = "err" | "warn" | "info" | "ok";

export interface TrustFlag {
  id: "unstable" | "single-pass" | "load" | "load-not-recorded" | "load-not-judged" | "cpu-not-measured" | "telemetry-not-recorded" | "too-few-ios" | "not-steady" | `flag:${string}`;
  level: TrustLevel;
  short: string;
  text: string;
}

const has = (flags: string[] | undefined, f: string) => (flags ?? []).includes(f);
const pct1 = (n: number) => `${n.toFixed(1)}%`;
const oio = (n: number) => (Number.isInteger(n) ? String(n) : n.toFixed(1));
/** Verdicts that change how the numbers may be read, and that no other line of this block says. */
const SAID_HERE: ReadonlySet<Verdict> = new Set<Verdict>(["no-result", "contaminated", "throttled", "degraded", "partial", "buffered", "engine-fallback", "quiet-unchecked"]);
const LEVEL_RANK: Record<TrustLevel, number> = { err: 0, warn: 1, info: 2, ok: 3 };

/**
 * The flags to show with a result: instability, requested vs achieved I/O load, missing telemetry and steady state.
 * A value the older result never recorded is reported as "not recorded" (info), never as clean.
 */
export function trustFlags(r: TrustInput): TrustFlag[] {
  const out: TrustFlag[] = [];
  const h = headline(r);

  // Validity: one line for each recorded flag that says what the numbers are not.
  for (const f of new Set(r.flags ?? [])) {
    const v = verdict([f]), level = badgeLevel(v);
    if (SAID_HERE.has(v) && level !== "ok") out.push({ id: `flag:${f}`, level, short: v.replaceAll("-", " "), text: flagLines([f])[0] ?? f });
  }

  // Instability: the computed spread, or the backend's own flag when the passes are not in the record.
  if (h.passes >= 2) {
    const spread = h.spreadPct;
    if (isApart(h.min, h.max) || has(r.flags, "passes_over_5pct_apart")) {
      out.push({ id: "unstable", level: "warn", short: "unstable", text: spread != null ? `Unstable: the fastest and slowest passes are ${pct1(spread)} apart (limit ${INSTABILITY_PCT}%). Compare the passes, not one number.` : `Unstable: passes are more than ${INSTABILITY_PCT}% apart.` });
    }
  } else if (h.passes === 1) {
    out.push({ id: "single-pass", level: "info", short: "single pass", text: "One measured pass: no pass-to-pass spread can be judged." });
  }

  // Requested vs achieved I/O load. The backend judges "held back" (host_limited flags); the numbers are for display.
  if (has(r.flags, "qd_not_evaluated")) {
    out.push({ id: "load-not-judged", level: "info", short: "load not judged", text: "Outstanding I/Os were not judged for this test type." });
  } else if (r.total_oio == null) {
    out.push({ id: "load-not-recorded", level: "info", short: "load not recorded", text: "Requested and achieved I/O load were not recorded (older result)." });
  } else if (!fin(r.qd_device)) {
    out.push({ id: "load-not-judged", level: "info", short: "load not judged", text: `Requested ${oio(r.total_oio)} outstanding I/Os; the achieved load was not measured.` });
  } else {
    const ratio = r.total_oio > 0 ? (r.qd_device / r.total_oio) * 100 : null;
    const held = has(r.flags, "host_limited") || has(r.flags, "worker_host_limited");
    const nums = `requested ${oio(r.total_oio)}, achieved ${oio(r.qd_device)}${ratio != null ? ` (${Math.round(ratio)}%)` : ""}`;
    out.push(held ? { id: "load", level: "warn", short: "load not reached", text: `Outstanding I/Os: ${nums}. The host side held requests back, so the drive was not driven as hard as asked.` } : { id: "load", level: "ok", short: "load met", text: `Outstanding I/Os: ${nums}.` });
  }

  // Missing telemetry.
  if (has(r.flags, "cpu_not_measured")) out.push({ id: "cpu-not-measured", level: "warn", short: "CPU not measured", text: "Worker CPU time could not be read, so a CPU-bound run cannot be ruled out." });
  if (r.workers === undefined) out.push({ id: "telemetry-not-recorded", level: "info", short: "telemetry not recorded", text: "Per-worker telemetry was not recorded (older result)." });
  if (has(r.flags, "too_few_ios") || (r.too_few_ios ?? []).length > 0) out.push({ id: "too-few-ios", level: "info", short: "tail not valid", text: "Some percentiles have too few I/Os to be meaningful and are not shown." });

  // Steady state.
  if (r.steady === false) out.push({ id: "not-steady", level: "warn", short: "did not settle", text: "The run did not reach steady state; early rounds may differ from later ones." });

  return out.sort((a, b) => LEVEL_RANK[a.level] - LEVEL_RANK[b.level]);
}

/** The worst level among the flags, for a single badge. */
export function worstLevel(flags: TrustFlag[]): TrustLevel {
  return flags.reduce<TrustLevel>((w, f) => (LEVEL_RANK[f.level] < LEVEL_RANK[w] ? f.level : w), "ok");
}

export interface PassRateItem {
  pass: number;
  label: string;
  bps: number;
  isBest: boolean;
  isWorst: boolean;
  isRepresentative: boolean;
}

export interface PassBreakdown {
  representative: number | null;
  representativeLabel: string;
  best: number | null;
  worst: number | null;
  spreadPct: number | null;
  passes: PassRateItem[];
  outlierDetected: boolean;
}

/** Exposes representative, best, worst, spread %, each individual pass, and outlier status (>15% deviation from median with >=3 passes). */
export function passBreakdown(r: TrustInput): PassBreakdown {
  const h = headline(r);
  const finite = (r.pass_mbps ?? []).filter((v): v is number => typeof v === "number" && Number.isFinite(v));
  const best = h.max ?? (finite.length ? Math.max(...finite) : null);
  const worst = h.min ?? (finite.length ? Math.min(...finite) : null);
  const representative = h.value ?? h.median ?? best;
  const representativeLabel = h.basis === "median" ? "median" : h.basis === "fastest" ? "fastest pass" : "single pass";
  const passes: PassRateItem[] = finite.map((bps, idx) => ({
    pass: idx + 1,
    label: `P${idx + 1}`,
    bps,
    isBest: best != null && bps === best,
    isWorst: worst != null && bps === worst,
    isRepresentative: representative != null && bps === representative,
  }));
  const outlierDetected =
    finite.length >= 3 &&
    h.median != null &&
    h.median > 0 &&
    best != null &&
    worst != null &&
    Math.max(Math.abs(best - h.median), Math.abs(h.median - worst)) / h.median > 0.15;
  return {
    representative,
    representativeLabel,
    best,
    worst,
    spreadPct: h.spreadPct,
    passes,
    outlierDetected,
  };
}

/** Formats recorded engine + version without inventing missing metadata on older saved results. */
export function engineVersionLabel(
  r: { engine?: string | null; external_passes?: Array<{ version?: string | null }> } | null | undefined,
  runEngine?: string | null,
  appVersion?: string | null,
): string {
  const eng = r?.engine || runEngine || "";
  const extVer = [...new Set((r?.external_passes ?? []).map((p) => p.version).filter((v): v is string => !!v))].join(", ");
  if (!eng) return appVersion ? `engine not recorded (older result · MapIO ${appVersion})` : "engine not recorded (older result)";
  if (extVer) return `${eng} (${extVer})`;
  return appVersion ? `${eng} (MapIO ${appVersion})` : eng;
}
