// Data builders for the Compare view (PLAN-result-charts.md, "Compare view (several results)"). Pure: no DOM, no
// three.js, so scripts/checks/charts-compare.test.mjs runs them on real saved results in node.
//
// Rules this module keeps:
//  - Rows are matched across runs by test shape (bs, qd, threads, read %, seq); optionally also by name.
//  - MapIO's own rows and imported rows (fio, DiskSpd, Iometer) are separate series with separate normal zones and
//    separate ranks. Every row carries its tool and version. Nothing from an import enters a MapIO number.
//  - A MapIO run from before a known fix is "void": drawn hollow, labelled void, left out of the zone and the rank.
//    The flag comes from the run's recorded fixes and app version (see KNOWN_FIXES), not from the date alone.
import type { BenchResult, BenchRun } from "../types";
import { median } from "../median";
import {
  LADDER,
  bucketHighUs,
  bucketMidUs,
  histTotal,
  minIosFor,
  percentileFromHist,
  rowIos,
  tailCurve,
  type ComparableRun,
  type ImportedRow,
  type ImportedRun,
  type ComparisonContext,
  type PublicationReference,
  importedRowBytesPerSecond,
  importedRunIdentity,
} from "./contracts";

export const MAPIO_TOOL = "MapIO";

// ---------------------------------------------------------------------------------------------------------------
// Known fixes and void detection
// ---------------------------------------------------------------------------------------------------------------

export interface KnownFix {
  id: string;
  title: string;
  /**
   * When the fix landed (ms since epoch; commit time of the last change of the batch). A run that does not record the
   * fix and was saved before this time is void.
   */
  fixedAtMs: number;
  /** First app version that has the fix, if the version number changed with it. Left out when it did not. */
  fixedInVersion?: string;
  /** True when the saved run itself shows it was made by a build that has the fix. */
  recordedBy: (run: BenchRun) => boolean;
}

/**
 * Fixes after which older results cannot be ranked against newer ones.
 *
 * The engine field marks runs with the timer, measurement-window and write-pattern fixes. The earlier manifest field
 * and the unchanged app version do not distinguish all affected builds.
 *
 * Rule (see voidInfo): recorded -> fine; else app_version known and older than fixedInVersion -> void; else saved
 * before fixedAtMs -> void; else (no marker, saved later) -> "unverified": not void, but the view says it is unproven.
 */
export const KNOWN_FIXES: KnownFix[] = [
  {
    id: "timing-2026-11-24",
    title: "2026-11-24 timing fixes (burst timer, completions after stop, steady window, per-row engine)",
    fixedAtMs: Date.parse("2026-11-24T02:24:56-05:00"),
    recordedBy: (run) => (run.results ?? []).some((r) => typeof r.engine === "string" && r.engine.length > 0),
  },
];

/** Compare dotted version strings ("0.1.0" vs "0.2"); null when either is not a version. */
export function compareVersions(a: string | undefined | null, b: string | undefined | null): number | null {
  const pa = parseVersion(a);
  const pb = parseVersion(b);
  if (!pa || !pb) return null;
  for (let i = 0; i < Math.max(pa.length, pb.length); i++) {
    const d = (pa[i] ?? 0) - (pb[i] ?? 0);
    if (d !== 0) return d < 0 ? -1 : 1;
  }
  return 0;
}
function parseVersion(v: string | undefined | null): number[] | null {
  if (!v) return null;
  const m = /^v?(\d+(?:\.\d+)*)/.exec(v.trim());
  return m ? m[1].split(".").map(Number) : null;
}

export interface VoidInfo {
  void: boolean;
  /** One line per fix this run predates. */
  reasons: string[];
  /** Fixes the run does not record and that cannot be shown to be missing (saved after the fix, no marker). */
  unverified: string[];
}

export function voidInfo(run: BenchRun, fixes: KnownFix[] = KNOWN_FIXES): VoidInfo {
  const reasons: string[] = [];
  const unverified: string[] = [];
  for (const f of fixes) {
    const versionCmp = f.fixedInVersion ? compareVersions(run.app_version, f.fixedInVersion) : null;
    if (f.recordedBy(run) || (versionCmp != null && versionCmp >= 0)) continue;
    if (versionCmp != null && versionCmp < 0) {
      reasons.push(`${f.title}: app ${run.app_version} is older than ${f.fixedInVersion}`);
    } else if (run.when < f.fixedAtMs) {
      reasons.push(`${f.title}: this result does not record the fix and was saved ${new Date(run.when).toISOString().slice(0, 10)}, before it`);
    } else {
      unverified.push(`${f.title}: this result does not record the fix; it was saved after it, so the build is unproven`);
    }
  }
  return { void: reasons.length > 0, reasons, unverified };
}

// ---------------------------------------------------------------------------------------------------------------
// Rows, shapes, matching
// ---------------------------------------------------------------------------------------------------------------

export interface Shape {
  bs: number;
  qd: number;
  threads: number;
  read_pct: number;
  seq: boolean;
}
export const shapeKey = (s: Shape) => `${s.seq ? "seq" : "rnd"}|bs${s.bs}|q${s.qd}|t${s.threads}|r${Math.round(s.read_pct)}`;
const fmtBs = (b: number) => (b >= 1048576 && b % 1048576 === 0 ? `${b / 1048576} MiB` : b >= 1024 && b % 1024 === 0 ? `${b / 1024} KiB` : `${b} B`);
export const shapeLabel = (s: Shape) => `${s.seq ? "SEQ" : "RND"} ${fmtBs(s.bs)} Q${s.qd} T${s.threads} ${Math.round(s.read_pct)}% read`;
const normName = (n: string) => n.trim().toLowerCase().replace(/\s+/g, " ");

export interface CompareRow {
  /** Unique: run key + row index. */
  id: string;
  /** One per run (MapIO run id + when, or the import's source file). */
  runKey: string;
  runLabel: string;
  tool: string;
  version: string;
  imported: boolean;
  drive: string | null;
  when: number | null;
  name: string;
  shape: Shape;
  key: string;
  iops: number;
  mbps: number;
  p50_us: number | null;
  p99_us: number | null;
  p999_us: number | null;
  hist: number[];
  ios: number;
  /** MapIO runs only: the run is from before a known fix. Imported rows are never void. */
  void: boolean;
  voidReasons: string[];
  unverified: string[];
  /** Run-level import validity, or result flags for MapIO, used to keep partial/degraded data out of ranks. */
  validity?: string[];
  /** Explicit MapIO run outcome. Rows remain visible when a run ended early or failed. */
  runOutcome?: string;
  /** The result row (MapIO) kept for the percentile ladder; absent on imports. */
  result?: BenchResult;
  importedRow?: ImportedRow;
  comparison?: ComparisonContext;
  metric?: ImportedRow["metric"];
  publication?: PublicationReference;
}

/** CompareRow.mbps is bytes per second for MapIO rows and imported rows alike (imported rows converted by importedRowBytesPerSecond). */
export function throughputMBps(row: Pick<CompareRow, "mbps">): number {
  return row.mbps / 1e6;
}

const pos = (v: number | undefined | null): number | null => (typeof v === "number" && Number.isFinite(v) && v > 0 ? v : null);

export function rowsOfMapioRun(run: BenchRun, fixes: KnownFix[] = KNOWN_FIXES): CompareRow[] {
  const vi = voidInfo(run, fixes);
  return (run.results ?? []).map((r, i) => {
    const shape: Shape = { bs: r.bs, qd: r.qd, threads: r.threads, read_pct: r.read_pct, seq: !!r.seq };
    return {
      id: `m${run.id}@${run.when}#${i}`,
      runKey: `m${run.id}@${run.when}`,
      runLabel: run.label,
      tool: MAPIO_TOOL,
      version: run.app_version ?? "unknown",
      imported: false,
      drive: run.drive ?? null,
      when: run.when ?? null,
      name: r.name,
      shape,
      key: shapeKey(shape),
      iops: r.iops,
      mbps: r.mbps,
      p50_us: pos(r.p50_us),
      p99_us: pos(r.p99_us),
      p999_us: pos(r.p999_us),
      hist: r.hist ?? [],
      ios: rowIos(r),
      void: vi.void,
      voidReasons: vi.reasons,
      unverified: vi.unverified,
      validity: r.flags ?? [],
      runOutcome: run.outcome ?? (run.error ? "failed" : run.status),
      result: r,
    };
  });
}

export function rowsOfImportedRun(run: ImportedRun): CompareRow[] {
  const importIdentity = importedRunIdentity(run);
  return run.rows.map((r, i) => {
    const shape: Shape = { bs: r.bs, qd: r.qd, threads: r.threads, read_pct: r.read_pct, seq: !!r.seq };
    return {
      id: `i:${importIdentity}#${i}`,
      runKey: `i:${importIdentity}`,
      runLabel: run.label,
      tool: run.tool,
      version: run.version || "unknown",
      imported: true,
      drive: null,
      when: run.when_ms ?? null,
      name: r.name,
      shape,
      key: shapeKey(shape),
      iops: r.iops,
      // Bytes per second, the same unit as MapIO rows (read-time conversion for runs saved before speed_unit).
      mbps: importedRowBytesPerSecond(run, r),
      p50_us: pos(r.p50_us) ?? pos(percentileFromHist(r.hist, 50)),
      p99_us: pos(r.p99_us) ?? pos(percentileFromHist(r.hist, 99)),
      p999_us: pos(r.p999_us) ?? pos(percentileFromHist(r.hist, 99.9)),
      hist: r.hist ?? [],
      ios: r.ios > 0 ? r.ios : histTotal(r.hist ?? []),
      void: false,
      voidReasons: [],
      unverified: [],
      validity: run.evidence?.validity ?? [],
      importedRow: r,
      comparison: r.comparison ?? run.comparison,
      metric: r.metric,
      publication: run.publication,
    };
  });
}

export function rowsOf(items: ComparableRun[], fixes: KnownFix[] = KNOWN_FIXES): CompareRow[] {
  return items.flatMap((c) => (c.kind === "mapio" ? rowsOfMapioRun(c.run, fixes) : rowsOfImportedRun(c.run)));
}

export interface Selection {
  /** MapIO runs on this drive only; null or "" = all drives. Imported runs carry no drive and are not filtered by it. */
  drive?: string | null;
  /** Inclusive bounds in ms; a run with no date (imports may have none) is kept. */
  fromMs?: number | null;
  toMs?: number | null;
  includeImported?: boolean;
  hideVoid?: boolean;
}

export function selectRows(rows: CompareRow[], sel: Selection): CompareRow[] {
  return rows.filter((r) => {
    if (r.imported && sel.includeImported === false) return false;
    if (!r.imported && sel.drive && r.drive !== sel.drive) return false;
    if (r.when != null) {
      if (sel.fromMs != null && r.when < sel.fromMs) return false;
      if (sel.toMs != null && r.when > sel.toMs) return false;
    }
    if (sel.hideVoid && r.void) return false;
    return true;
  });
}

export interface ShapeOption {
  key: string;
  label: string;
  rows: number;
  runs: number;
  tools: string[];
}
/** Test shapes that occur in the rows, most-run first; a shape is worth comparing when `runs` is 2 or more. */
export function listShapes(rows: CompareRow[]): ShapeOption[] {
  const m = new Map<string, { label: string; rows: number; runs: Set<string>; tools: Set<string> }>();
  for (const r of rows) {
    const e = m.get(r.key) ?? { label: shapeLabel(r.shape), rows: 0, runs: new Set(), tools: new Set() };
    e.rows++;
    e.runs.add(r.runKey);
    e.tools.add(r.tool);
    m.set(r.key, e);
  }
  return [...m.entries()]
    .map(([key, e]) => ({ key, label: e.label, rows: e.rows, runs: e.runs.size, tools: [...e.tools].sort() }))
    .sort((a, b) => b.runs - a.runs || a.label.localeCompare(b.label));
}

/** Drives that MapIO rows were measured on, with run counts. */
export function listDrives(rows: CompareRow[]): { drive: string; runs: number }[] {
  const m = new Map<string, Set<string>>();
  for (const r of rows) if (!r.imported && r.drive) (m.get(r.drive) ?? m.set(r.drive, new Set()).get(r.drive)!).add(r.runKey);
  return [...m.entries()].map(([drive, s]) => ({ drive, runs: s.size })).sort((a, b) => b.runs - a.runs || a.drive.localeCompare(b.drive));
}

/** Matching key of a row: its shape, plus the normalized name when `byName` is on. */
export const matchKey = (r: CompareRow, byName = false) => (byName ? `${r.key}|${normName(r.name)}` : r.key);

/** Rows grouped by matching key (insertion order of first appearance). */
export function matchRows(rows: CompareRow[], byName = false): Map<string, CompareRow[]> {
  const m = new Map<string, CompareRow[]>();
  for (const r of rows) {
    const k = matchKey(r, byName);
    const g = m.get(k);
    if (g) g.push(r);
    else m.set(k, [r]);
  }
  return m;
}

/** Rows of one test shape (and name, when byName and `name` are given), oldest first; undated rows last. */
export function rowsOfShape(rows: CompareRow[], key: string, opts: { byName?: boolean; name?: string } = {}): CompareRow[] {
  return rows
    .filter((r) => r.key === key && (!opts.byName || opts.name == null || normName(r.name) === normName(opts.name)))
    .sort((a, b) => (a.when ?? Infinity) - (b.when ?? Infinity) || a.id.localeCompare(b.id));
}

// ---------------------------------------------------------------------------------------------------------------
// Normal zone (median +- 3 x MAD) and outliers
// ---------------------------------------------------------------------------------------------------------------

export const ZONE_MADS = 3;
/** A zone needs at least this many rows (of one tool, one shape); with fewer there is no normal to speak of. */
export const MIN_ZONE_N = 3;

export { median };
/** Median absolute deviation, raw (not scaled by 1.4826): the zone is median +- 3 x this, as the plan says. */
export function mad(v: readonly number[], med = median(v)): number {
  return median(v.map((x) => Math.abs(x - med)));
}

export interface Zone {
  n: number;
  median: number;
  mad: number;
  lo: number;
  hi: number;
}
export function zoneOf(values: readonly number[], mads = ZONE_MADS, minN = MIN_ZONE_N): Zone | null {
  const v = values.filter((x) => Number.isFinite(x));
  if (v.length < minN) return null;
  const med = median(v);
  const d = mad(v, med);
  return { n: v.length, median: med, mad: d, lo: med - mads * d, hi: med + mads * d };
}
/** Outside the zone. With MAD 0 (all equal) any different value is outside. */
export const isOutlier = (x: number, z: Zone | null) => !!z && Number.isFinite(x) && (x < z.lo || x > z.hi);

export type ZoneMetric = "iops" | "p99_us" | "mbps";
export const metricOf = (r: CompareRow, m: ZoneMetric): number | null => {
  if (r.metric) {
    if (r.metric.status !== "drive_limited" || !r.metric.evidence?.trim() || !r.metric.scope || !r.metric.repeats || r.metric.repeats.length < 3) return null;
    if (r.comparison?.metric !== r.metric.key || r.comparison?.unit !== r.metric.unit) return null;
    const key = r.metric.key.toLowerCase();
    if ((m === "iops" && !/iops|qps|ops_per_s/.test(key)) || (m === "mbps" && !/mbps|gbps|throughput/.test(key)) || (m === "p99_us" && !/p99/.test(key))) return null;
    return pos(r.metric.value);
  }
  return m === "iops" ? pos(r.iops) : m === "mbps" ? pos(r.mbps) : r.p99_us;
};

const INCOMPLETE_OUTCOMES = new Set(["partial", "interrupted", "failed", "unknown", "stopped"]);
const PARTIAL_OR_DEGRADED = new Set(["stopped_partial", "partial_stopped", "stopped_early", "partial_fill", "replay_truncated", "errors_tolerated", "fio_job_error"]);
const comparisonRankable = (r: CompareRow): boolean =>
  !(r.imported && r.tool === "mapio") &&
  !INCOMPLETE_OUTCOMES.has((r.runOutcome ?? "").toLowerCase()) && !(r.validity ?? []).some((flag) => PARTIAL_OR_DEGRADED.has(flag));

export interface Eligibility { eligible: boolean; reasons: string[] }
const COMPARE_FIELDS: (keyof ComparisonContext)[] = ["workload", "metric", "unit", "timing_basis", "window_s", "target", "cache_state", "platform", "link"];
const comparisonComplete = (c?: ComparisonContext) => !!c && COMPARE_FIELDS.every((field) => c[field] != null && c[field] !== "");
const comparisonSignature = (c: ComparisonContext) => COMPARE_FIELDS.map((field) => String(c[field])).join("\u001f");
export function comparisonContextMismatches(a?: ComparisonContext, b?: ComparisonContext, fields: (keyof ComparisonContext)[] = COMPARE_FIELDS): string[] {
  const reasons: string[] = [];
  for (const field of fields) {
    const av = a?.[field], bv = b?.[field];
    if (av == null || bv == null || av === "" || bv === "") reasons.push(`${field} evidence missing`);
    else if (av !== bv) reasons.push(`${field} differs (${String(av)} vs ${String(bv)})`);
  }
  return reasons;
}
/** Require both points to identify the conditions that affect interpretation before cross-run deltas are meaningful. */
export function comparisonEligibility(a: CompareRow, b: CompareRow, fields: (keyof ComparisonContext)[] = COMPARE_FIELDS): Eligibility {
  const reasons: string[] = [];
  if (a.void || b.void) reasons.push("one or both runs are void");
  if (!comparisonRankable(a) || !comparisonRankable(b)) reasons.push("one or both rows have incomplete or degraded validity evidence");
  if (a.metric?.status !== "drive_limited" || b.metric?.status !== "drive_limited") {
    if (a.metric || b.metric) reasons.push("one or both AI metrics are not marked drive_limited");
  }
  for (const [name, row] of [["first", a], ["second", b]] as const) {
    if (row.metric?.status === "drive_limited" && !row.metric.evidence?.trim()) reasons.push(name + " AI metric has no bottleneck evidence");
    if (row.metric?.status === "drive_limited" && !row.metric.scope) reasons.push(name + " AI metric has no drive-limited scope");
    if (row.metric?.status === "drive_limited" && (row.metric.repeats?.length ?? 0) < 3) reasons.push(name + " AI metric needs at least 3 per-repeat values");
    if (row.metric && row.comparison?.metric !== row.metric.key) reasons.push(name + " AI metric key differs from comparison context");
    if (row.metric && row.comparison?.unit !== row.metric.unit) reasons.push(name + " AI metric unit differs from comparison context");
  }
  reasons.push(...comparisonContextMismatches(a.comparison, b.comparison, fields));
  if (a.metric && b.metric && a.metric.key !== b.metric.key) reasons.push("metric definitions differ");
  if (a.metric && b.metric && a.metric.unit !== b.metric.unit) reasons.push("metric units differ");
  if (a.metric && b.metric && a.metric.scope !== b.metric.scope) reasons.push("drive-limited scope differs");
  return { eligible: reasons.length === 0, reasons };
}

export interface RowZone {
  zone: Zone | null;
  outlier: boolean;
  /** The zone group: tool, shape (and name). */
  group: string;
}

/**
 * Zones per tool and test shape (and name when byName). Void rows are left out of the zone but still tested against
 * it (they are drawn hollow anyway). Imported tools never share a zone with MapIO or with each other.
 */
export function zonesByRow(rows: CompareRow[], metric: ZoneMetric = "iops", byName = false): Map<string, RowZone> {
  const groups = new Map<string, CompareRow[]>();
  for (const r of rows) {
    if (r.metric && !comparisonComplete(r.comparison)) continue;
    const context = r.metric ? `|${comparisonSignature(r.comparison!)}|scope:${r.metric.scope ?? "missing"}` : "";
    const g = `${r.tool}|${matchKey(r, byName)}${context}`;
    (groups.get(g) ?? groups.set(g, []).get(g)!).push(r);
  }
  const out = new Map<string, RowZone>();
  for (const [g, rs] of groups) {
    const zone = zoneOf(rs.filter((r) => !r.void && comparisonRankable(r)).map((r) => metricOf(r, metric)).filter((x): x is number => x != null));
    for (const r of rs) {
      const x = metricOf(r, metric);
      out.set(r.id, { zone, outlier: comparisonRankable(r) && x != null && isOutlier(x, zone), group: g });
    }
  }
  return out;
}

/** Rank per tool by the metric (iops/mbps high to low, p99 low to high); void rows get no rank. */
export function rankRows(rows: CompareRow[], metric: ZoneMetric = "iops"): Map<string, number | null> {
  const out = new Map<string, number | null>();
  const byTool = new Map<string, CompareRow[]>();
  for (const r of rows) {
    if (r.void || !comparisonRankable(r) || metricOf(r, metric) == null || (r.metric && !comparisonComplete(r.comparison))) out.set(r.id, null);
    else {
      // AI suite rows only rank within the exact same fully described comparison conditions.
      const key = r.metric ? `${r.tool}|${comparisonSignature(r.comparison!)}|scope:${r.metric.scope ?? "missing"}` : r.tool;
      (byTool.get(key) ?? byTool.set(key, []).get(key)!).push(r);
    }
  }
  for (const rs of byTool.values()) {
    if (rs[0]?.metric && rs.length < 2) {
      for (const r of rs) out.set(r.id, null);
      continue;
    }
    rs.sort((a, b) => (metric === "p99_us" ? metricOf(a, metric)! - metricOf(b, metric)! : metricOf(b, metric)! - metricOf(a, metric)!));
    rs.forEach((r, i) => out.set(r.id, i + 1));
  }
  return out;
}

// ---------------------------------------------------------------------------------------------------------------
// Overlays
// ---------------------------------------------------------------------------------------------------------------

// ---------------------------------------------------------------------------------------------------------------
// Colour and line style: one colour per tool, the same in every chart; dash means one thing each
// ---------------------------------------------------------------------------------------------------------------

/**
 * One literal colour per tool (not a theme variable, so the SVG and the 3D plot take it as it is, on dark and light).
 * Keyed by the tool name the rows carry: "MapIO" and the importers' ids.
 */
export const TOOL_COLORS: Record<string, string> = {
  MapIO: "#22d3ee",
  fio: "#fbb024",
  diskspd: "#3b82f6",
  iometer: "#fb7185",
  crystaldiskmark: "#34d399",
  "fio-t-io_uring": "#f97316",
  ioping: "#60a5fa",
  elbencho: "#a3e635",
  ior: "#86efac",
  mdtest: "#2dd4bf",
  db_bench: "#cbd5e1",
  "spdk-perf": "#dc2626",
  xnvme: "#818cf8",
  "ssd-iq": "#facc15",
  dlio: "#94a3b8",
  vdbench: "#65a30d",
  pcmark10: "#fca5a5",
  "3dmark": "#bef264",
};
const FALLBACK_COLORS = ["#38bdf8", "#fb923c", "#4ade80", "#facc15", "#f87171", "#67e8f9"];

/** The colour of a tool's series, from its name only: it does not change with the selection or the row order. */
export function toolColor(tool: string): string {
  const known = TOOL_COLORS[tool];
  if (known) return known;
  let h = 0;
  for (const ch of tool) h = (h * 31 + ch.charCodeAt(0)) >>> 0;
  return FALLBACK_COLORS[h % FALLBACK_COLORS.length];
}

/** SVG dash for a series: dashed = void (made before a fix), dotted = drawn through percentile points, solid otherwise. */
export function lineDash(look: { void: boolean; fromPercentiles?: boolean; fromBuckets?: boolean }): string | undefined {
  return look.void ? "6 4" : look.fromPercentiles ? "1 3" : look.fromBuckets ? "6 2 2 2" : undefined;
}

export interface TailSeries {
  rowId: string;
  tool: string;
  version: string;
  label: string;
  void: boolean;
  ios: number;
  /** True when the row has no histogram: the curve runs through the row's printed percentile points instead. */
  fromPercentiles: boolean;
  /** True when the row has no histogram or percentiles: a step line through its coarse buckets ("from buckets"). */
  fromBuckets: boolean;
  points: { us: number; share: number }[];
}

/**
 * The tail through an imported row's own percentile points: share slower than pN is 1 - N/100. Uses the whole printed
 * list (percentiles) when the row has one, else its p50/p99/p99.9 fields. Only imports: a MapIO row always has its histogram.
 * p 0 and p 100 are left out (share 1 and 0 cannot sit on a log axis).
 */
export function percentileTail(r: CompareRow): { us: number; share: number }[] {
  const own = r.importedRow?.percentiles;
  const known: { p: number; us: number | null }[] = own?.length
    ? own.map((k) => ({ p: k.p, us: pos(k.us) }))
    : [
        { p: 50, us: r.p50_us },
        { p: 99, us: r.p99_us },
        { p: 99.9, us: r.p999_us },
      ];
  return known
    .filter((k): k is { p: number; us: number } => k.us != null && k.p > 0 && k.p < 100)
    .map((k) => ({ us: k.us, share: Number(((100 - k.p) / 100).toPrecision(12)) }))
    .sort((a, b) => a.us - b.us);
}

/**
 * The step tail through coarse buckets (Iometer's 0-50 us, 50-100 us ...): within a bucket the share slower than its
 * lower edge is flat, and it falls at the upper edge. Points run in latency order: [lo, before], [hi, before], [hi, after].
 * An open-ended bucket (hi null) ends with a drop at its lower edge. Share is of all the buckets' I/Os.
 */
export function bucketTail(buckets: { lo_us: number; hi_us: number | null; count: number }[]): { us: number; share: number }[] {
  const sorted = [...buckets].sort((a, b) => a.lo_us - b.lo_us);
  const total = sorted.reduce((s, b) => s + Math.max(0, b.count), 0);
  if (!(total > 0)) return [];
  const pts: { us: number; share: number }[] = [];
  let above = total;
  for (const b of sorted) {
    const before = above / total;
    above -= Math.max(0, b.count);
    const after = Math.max(0, above) / total;
    if (b.lo_us > 0) pts.push({ us: b.lo_us, share: Number(before.toPrecision(12)) });
    if (b.hi_us != null) {
      pts.push({ us: b.hi_us, share: Number(before.toPrecision(12)) });
      pts.push({ us: b.hi_us, share: Number(after.toPrecision(12)) });
    } else pts.push({ us: b.lo_us, share: Number(after.toPrecision(12)) });
  }
  return pts.filter((p) => p.us > 0);
}

/**
 * Tail exceedance curves, one per row that has a histogram; an import with only percentile points gets a curve through
 * them (fromPercentiles). `skipped` lists rows with neither (Iometer keeps only an average).
 */
export function tailOverlay(rows: CompareRow[]): { series: TailSeries[]; skipped: string[] } {
  const series: TailSeries[] = [];
  const skipped: string[] = [];
  for (const r of rows) {
    let points = tailCurve(r.hist);
    let fromPercentiles = false;
    let fromBuckets = false;
    if (!points.length && r.imported) {
      points = percentileTail(r);
      fromPercentiles = points.length > 0;
      if (!points.length && r.importedRow?.buckets?.length) {
        points = bucketTail(r.importedRow.buckets);
        fromBuckets = points.length > 0;
      }
    }
    if (!points.length) {
      skipped.push(`${r.tool} ${r.version} · ${r.runLabel} · ${r.name}`);
      continue;
    }
    series.push({ rowId: r.id, tool: r.tool, version: r.version, label: rowLabel(r), void: r.void, ios: r.ios, fromPercentiles, fromBuckets, points });
  }
  return { series, skipped };
}

export const rowLabel = (r: CompareRow) => `${r.tool} ${r.version} · ${r.runLabel}${r.when != null ? ` · ${new Date(r.when).toISOString().slice(0, 16).replace("T", " ")}` : ""}`;

export interface LadderRung {
  label: string;
  p: number;
  us: number | null;
  /** At least 10 I/Os lie past the rung (minIosFor); a rung with fewer is drawn but not trusted. */
  trusted: boolean;
}
/** The percentile ladder of one row: MapIO rows read the saved fields, imports use their own p50/p99/p99.9 and the histogram for the rest. */
export function ladderOf(r: CompareRow): LadderRung[] {
  return LADDER.map(({ label, p, field }) => {
    let us: number | null = null;
    if (r.result) us = pos(r.result[field] as number);
    else if (r.importedRow) {
      // The row's printed percentile at this rung first (all of them, when the tool printed them), then its p50/p99/p99.9 fields, then the histogram.
      const printed = r.importedRow.percentiles?.find((k) => Math.abs(k.p - p) < 1e-9)?.us;
      const own = printed ?? (p === 50 ? r.importedRow.p50_us : p === 99 ? r.importedRow.p99_us : p === 99.9 ? r.importedRow.p999_us : undefined);
      us = pos(own) ?? pos(percentileFromHist(r.hist, p));
    }
    return { label, p, us, trusted: us != null && r.ios >= minIosFor(p) };
  });
}
export interface LadderSeries {
  rowId: string;
  tool: string;
  version: string;
  label: string;
  void: boolean;
  ios: number;
  rungs: LadderRung[];
}
export function ladderOverlay(rows: CompareRow[]): LadderSeries[] {
  return rows.map((r) => ({ rowId: r.id, tool: r.tool, version: r.version, label: rowLabel(r), void: r.void, ios: r.ios, rungs: ladderOf(r) })).filter((s) => s.rungs.some((g) => g.us != null));
}

/** The direction the tail and ladder show: Total (the row as saved) or one direction's own percentile list. */
export type Direction = "total" | "read" | "write";
export const DIRECTION_LABEL: Record<Direction, string> = { total: "Total", read: "Read", write: "Write" };

/**
 * One row as seen for one direction, or null when the run did not record that direction. Read / Write use the import's
 * percentiles_r / percentiles_w (the printed list of that direction, its p50/p99/p99.9 fields re-read from it). A row
 * that is only one direction (read % 100 for Read, read % 0 for Write) is its own list. Anything else is not recorded:
 * a mixed row with no list for that direction is left out, never drawn as zero.
 */
function directionRow(r: CompareRow, dir: Direction): CompareRow | null {
  if (dir === "total") return r;
  const single = dir === "read" ? r.shape.read_pct >= 100 : r.shape.read_pct <= 0;
  if (!r.importedRow) return single ? r : null; // a MapIO row keeps one histogram: its direction is the whole row
  const list = dir === "read" ? r.importedRow.percentiles_r : r.importedRow.percentiles_w;
  if (!list?.length) return single ? r : null;
  const at = (q: number) => list.find((k) => Math.abs(k.p - q) < 1e-9)?.us;
  return {
    ...r,
    importedRow: { ...r.importedRow, percentiles: list, p50_us: at(50), p99_us: at(99), p999_us: at(99.9) },
    p50_us: pos(at(50)) ?? pos(percentileFromHist(r.hist, 50)),
    p99_us: pos(at(99)) ?? pos(percentileFromHist(r.hist, 99)),
    p999_us: pos(at(99.9)) ?? pos(percentileFromHist(r.hist, 99.9)),
  };
}

/** Rows as seen for one direction (what the tail and the ladder draw) and the rows that did not record it. */
export function directionView(rows: CompareRow[], dir: Direction): { rows: CompareRow[]; missing: string[] } {
  const out: CompareRow[] = [];
  const missing: string[] = [];
  for (const r of rows) {
    const v = directionRow(r, dir);
    if (v) out.push(v);
    else missing.push(`${r.tool} ${r.version} · ${r.runLabel} · ${r.name}`);
  }
  return { rows: out, missing };
}

export interface Ridge {
  rowId: string;
  tool: string;
  version: string;
  label: string;
  when: number | null;
  void: boolean;
  ios: number;
  p99Us: number | null;
  /** One point per bucket from the first to the last non-empty one: latency (bucket middle, us) and share of this row's I/Os. */
  points: { us: number; share: number }[];
  /** Share of the bucket that holds p99Us (marker height); 0 without a p99. */
  p99Share: number;
}
/**
 * The latency landscape across sessions for one test shape and one tool: one ridge per run (oldest first, so the
 * run axis reads as time), x latency (log), z share of that row's I/Os. One tool only: an import is never drawn in
 * the same landscape as MapIO. If a run has several rows of the shape (different names), each row is its own ridge.
 */
export function landscape(rows: CompareRow[], key: string, tool: string): Ridge[] {
  return rowsOfShape(rows, key)
    .filter((r) => r.tool === tool && histTotal(r.hist) > 0)
    .map((r) => {
      const total = histTotal(r.hist);
      const first = r.hist.findIndex((c) => c > 0);
      let last = r.hist.length - 1;
      while (last > first && r.hist[last] === 0) last--;
      const points: { us: number; share: number }[] = [];
      for (let i = first; i <= last; i++) points.push({ us: bucketMidUs(i), share: r.hist[i] / total });
      let p99Share = 0;
      if (r.p99_us != null) {
        const b = r.hist.findIndex((_, i) => bucketHighUs(i) >= r.p99_us! * 0.999999);
        if (b >= 0) p99Share = r.hist[b] / total;
      }
      return { rowId: r.id, tool: r.tool, version: r.version, label: rowLabel(r), when: r.when, void: r.void, ios: r.ios, p99Us: r.p99_us, points, p99Share };
    });
}

/**
 * Sessions (distinct runs) of one test shape that the landscape of one tool can draw: a row with a histogram. The 3D
 * landscape needs 2 or more; with fewer the view shows the 2D tail instead.
 */
export function landscapeSessions(rows: CompareRow[], key: string, tool: string): number {
  return new Set(rowsOfShape(rows, key).filter((r) => r.tool === tool && histTotal(r.hist) > 0).map((r) => r.runKey)).size;
}

/** Tools present in the rows, MapIO first. */
export function toolsOf(rows: CompareRow[]): string[] {
  const s = [...new Set(rows.map((r) => r.tool))];
  return s.sort((a, b) => (a === MAPIO_TOOL ? -1 : b === MAPIO_TOOL ? 1 : a.localeCompare(b)));
}
