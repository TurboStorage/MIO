/**
 * The numbers behind the Analysis tab and its HTML report, in one place: the compare rows (paired by test definition,
 * each delta gated by the comparison gate), the latency grids (per pass and per second) and the IOPS matrix.
 * Pure, no React and no runtime imports beyond other pure modules, so `scripts/checks/analysis-report.test.mjs` runs
 * under plain node. The view and the HTML report both call these, so a delta means the same in both.
 */
import type { BenchResult, BenchRun } from "./types";
import { deltaNoisePct, deltaPct, deltaWithinNoise, flagLines, hasResult, pairResults, rankable, verdict, type Verdict } from "./benchValidity";
import { insideASpread } from "./resultProvenance";
import { engineVersionLabel, passBreakdown } from "./resultTrust";

export type Cell = number | null;

/** One paired row of the compare table. A delta is null when it is withheld (gate, or a row that is not rankable). */
export interface CompareRow {
  /** Test name on Run A; Run B's name is added when it differs. */
  name: string;
  nameB: string | null;
  /** Run A and Run B values on the basis the delta uses (median when both have one, else the headline). */
  aMbps: number;
  bMbps: number;
  delta: { pct: number; basis: "median" | "headline" } | null;
  /** Pass CV in percent, or null when unknown (one pass). */
  noisePct: number | null;
  /** Is Run B's headline inside Run A's pass spread? null when unknown. */
  inside: boolean | null;
  verdictA: Verdict;
  verdictB: Verdict;
  flagsA: string[];
  flagsB: string[];
  isTie: boolean;
  aBest: number | null;
  aWorst: number | null;
  aSpreadPct: number | null;
  aPasses: number[];
  bBest: number | null;
  bWorst: number | null;
  bSpreadPct: number | null;
  bPasses: number[];
  engineA: string;
  engineB: string;
  flagReasons: string[];
}

export interface CompareModel {
  rows: CompareRow[];
  /** Run A rows with no same-definition row in Run B; they are not listed. */
  unpaired: number;
  /** The delta column is withheld for every row (gate not acknowledged, or gate pending). */
  deltasWithheld: boolean;
}

/** Paired compare rows. `deltasVisible` is the output of deltaAllowed(gate, acknowledged); with false, no delta is computed. */
export function compareModel(a: BenchResult[], b: BenchResult[], deltasVisible: boolean): CompareModel {
  const pairs = pairResults(a, b);
  const rows = pairs.map(({ a: ra, b: rb }): CompareRow => {
    const va = verdict(ra.flags, ra.steady);
    const vb = verdict(rb.flags, rb.steady);
    const onMedian = ra.median_mbps != null && rb.median_mbps != null;
    const aMbps = onMedian ? (ra.median_mbps as number) : ra.mbps;
    const bMbps = onMedian ? (rb.median_mbps as number) : rb.mbps;
    const d = deltasVisible && rankable(va) && rankable(vb) ? deltaPct(ra, rb) : null;
    const noisePct = deltaNoisePct(ra, rb);
    const inside = insideASpread(ra, rb);
    const bdA = passBreakdown(ra);
    const bdB = passBreakdown(rb);
    const engineA = engineVersionLabel(ra);
    const engineB = engineVersionLabel(rb);
    const isTie = d != null && Math.abs(d.pct) < 1e-6;
    const flagReasons: string[] = [];
    if (!deltasVisible) flagReasons.push("Withheld by comparison gate until acknowledged.");
    if (!rankable(va)) flagReasons.push(`Run A ${va}: ${flagLines(ra.flags).join("; ") || va}`);
    if (!rankable(vb)) flagReasons.push(`Run B ${vb}: ${flagLines(rb.flags).join("; ") || vb}`);
    if (d && isTie) flagReasons.push("Exact tie (0.00% difference).");
    else if (d && deltaWithinNoise(d.pct, noisePct)) flagReasons.push(`Delta is within measured pass CV (±${noisePct!.toFixed(1)}%).`);
    if (inside === true) flagReasons.push("B falls inside A's pass-to-pass min/max range.");
    if (bdA.outlierDetected) flagReasons.push("Run A has a pass outlier (>15% from median).");
    if (bdB.outlierDetected) flagReasons.push("Run B has a pass outlier (>15% from median).");
    if ((ra.engine || "") !== (rb.engine || "")) flagReasons.push(`Engine differs (${engineA} vs ${engineB}).`);
    if (noisePct == null) flagReasons.push("Pass CV not recorded (single-pass or older result).");
    return {
      name: ra.name,
      nameB: rb.name !== ra.name ? ra.name : null,
      aMbps,
      bMbps,
      delta: d,
      noisePct,
      inside,
      verdictA: va,
      verdictB: vb,
      flagsA: ra.flags ?? [],
      flagsB: rb.flags ?? [],
      isTie,
      aBest: bdA.best,
      aWorst: bdA.worst,
      aSpreadPct: bdA.spreadPct,
      aPasses: bdA.passes.map((p) => p.bps),
      bBest: bdB.best,
      bWorst: bdB.worst,
      bSpreadPct: bdB.spreadPct,
      bPasses: bdB.passes.map((p) => p.bps),
      engineA,
      engineB,
      flagReasons,
    };
  });
  return { rows, unpaired: a.length - pairs.length, deltasWithheld: !deltasVisible };
}

export interface OrderStageComparison {
  order: string;
  aValue: number;
  bValue: number;
}

export function checkOrderReversal(stages: readonly OrderStageComparison[]): {
  reversed: boolean;
  leaders: Array<{ order: string; leader: "A" | "B" | "tie" }>;
  summary: string;
} {
  const leaders = stages
    .filter((s) => Number.isFinite(s.aValue) && Number.isFinite(s.bValue))
    .map((s) => {
      const leader: "A" | "B" | "tie" = Math.abs(s.aValue - s.bValue) <= 1e-9 ? "tie" : s.bValue > s.aValue ? "B" : "A";
      return { order: s.order, leader };
    });
  const nonTie = new Set(leaders.map((l) => l.leader).filter((l) => l !== "tie"));
  const reversed = nonTie.size > 1;
  const summary = reversed
    ? `Order-dependent lead reversal across ${leaders.map((l) => `${l.order}: ${l.leader}`).join(", ")}. Do not declare a winner.`
    : leaders.length
      ? `Consistent leader across ${leaders.map((l) => `${l.order}: ${l.leader}`).join(", ")}.`
      : "No finite stages to evaluate test order.";
  return { reversed, leaders, summary };
}

/** A grid of latency values in microseconds: rows are percentiles, columns are passes or seconds. null = not recorded. */
export interface LatencyGrid {
  rowLabels: string[];
  colLabels: string[];
  values: Cell[][];
  /** What the cells are, for the caption: per-pass percentiles, not a histogram of counts. */
  basis: string;
}

/** Per-pass latency percentiles from `pass_detail` (saved per pass, so no pass is split from a whole-run histogram). */
export function passLatencyGrid(res: BenchResult | null | undefined): LatencyGrid | null {
  const passes = res?.pass_detail;
  if (!passes || passes.length === 0) return null;
  const rows: [string, (p: NonNullable<typeof passes>[number]) => number][] = [
    ["p50", (p) => p.p50_us],
    ["p99", (p) => p.p99_us],
    ["p99.99", (p) => p.p9999_us],
    ["max", (p) => p.max_us],
  ];
  return {
    rowLabels: rows.map((r) => r[0]),
    colLabels: passes.map((p, i) => (p.warmup ? "Warm-up" : `P${i + 1 - (passes[0]?.warmup ? 1 : 0)}`)),
    values: rows.map(([, f]) => passes.map((p) => finiteOrNull(f(p)))),
    basis: "Each pass's own percentiles (per-pass series). A pass with no reading is left empty.",
  };
}

/** Per-second latency percentiles from `lat_per_s` (8 buckets per octave). Percentiles over time, not counts. */
export function secondLatencyGrid(res: BenchResult | null | undefined, maxSeconds = 600): LatencyGrid | null {
  const seconds = (res?.lat_per_s ?? []).slice(0, maxSeconds);
  if (seconds.length === 0) return null;
  const rows: [string, (s: (typeof seconds)[number]) => number][] = [
    ["p50", (s) => s.p50_us],
    ["p99", (s) => s.p99_us],
    ["p99.9", (s) => s.p999_us],
  ];
  return {
    rowLabels: rows.map((r) => r[0]),
    colLabels: seconds.map((s) => `${s.s}`),
    values: rows.map(([, f]) => seconds.map((s) => finiteOrNull(f(s)))),
    basis: "Percentiles of each second's requests (8 buckets per octave). Not a count histogram.",
  };
}

/** IOPS by block size (rows) and read share (columns) for the non-PTS matrix; a row is a test definition. */
export function iopsMatrix(results: BenchResult[]): { labels: string[]; rds: number[]; cells: Cell[][] } {
  const rows = results.filter((r) => !r.pre);
  const defKey = (r: BenchResult) => `${r.seq ? "seq" : "rnd"}|${r.bs}|${r.qd}|${Math.max(1, r.threads)}`;
  const defs = [...new Map(rows.map((r) => [defKey(r), r] as const)).values()].sort(
    (x, y) => Number(x.seq) - Number(y.seq) || x.bs - y.bs || x.qd - y.qd || x.threads - y.threads,
  );
  const rds = [...new Set(rows.map((r) => r.read_pct))].sort((x, y) => y - x);
  const labels = defs.map((d) => `${d.seq ? "seq" : "rnd"} ${blockLabel(d.bs)} Q${d.qd} T${Math.max(1, d.threads)}`);
  const cells = defs.map((d) => rds.map((rd) => finiteOrNull(rows.find((r) => defKey(r) === defKey(d) && r.read_pct === rd && hasResult(r.flags))?.iops ?? null)));
  return { labels, rds, cells };
}

export function blockLabel(b: number): string {
  return b >= 1048576 ? `${b / 1048576}M` : b >= 1024 ? `${b / 1024}K` : `${b}B`;
}

/** Microseconds as text; 0 or missing is an en dash (not run), never 0 µs. Same rule as the Disks view. */
export function fmtMicros(us: number | null | undefined): string {
  if (us == null || !Number.isFinite(us) || us <= 0) return "–";
  if (us < 1000) return `${us < 10 ? us.toFixed(1) : Math.round(us)} µs`;
  if (us < 1e6) return `${(us / 1000).toFixed(us < 1e4 ? 2 : 1)} ms`;
  return `${(us / 1e6).toFixed(2)} s`;
}

/** Outcome of a saved run as the Analysis tab words it. */
export function outcomeOf(run: Pick<BenchRun, "outcome" | "status" | "error">): "Complete" | "Partial" | "Interrupted" | "Failed" | "Unknown" {
  const value = `${run.outcome ?? ""} ${run.status ?? ""}`.toLowerCase();
  if (value.includes("interrupted")) return "Interrupted";
  if (value.includes("failed") || run.error) return "Failed";
  if (value.includes("partial") || value.includes("stopped")) return "Partial";
  if (value.includes("complete") || value.includes("done")) return "Complete";
  return "Unknown";
}

/** A run's identity line for the report: outcome-free facts saved with the run. Values are raw; callers escape them. */
export function runFacts(run: BenchRun): { label: string; drive: string; model: string; app: string; os: string; when: string } {
  const when = Number.isFinite(run.when) && run.when > 0 ? new Date(run.when).toISOString() : "time not recorded";
  return {
    label: run.label || "Unnamed run",
    drive: run.drive || "target not recorded",
    model: run.drive_model ?? "model not recorded",
    app: run.app_version ?? "not recorded",
    os: run.os_build ?? "not recorded",
    when,
  };
}

/** Maps a 0..1 share to an rgba background; used for both the report and the on-screen cells. */
export function heatAlpha(value: number | null, max: number): number {
  if (value == null || !(max > 0)) return 0;
  return Math.min(1, Math.max(0, value / max));
}

function finiteOrNull(v: number | null | undefined): Cell {
  return v != null && Number.isFinite(v) && v > 0 ? v : null;
}
