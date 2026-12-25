// Shared contracts for the result charts (PLAN-result-charts.md). Several builders work on these files in parallel,
// each in its own files; this module is the agreed interface between them. Change it only together with every user.

import type { BenchResult, BenchRun } from "../types";

/** MapIO's latency grid: bucket i spans 2^(i/8) .. 2^((i+1)/8) µs (8 per octave), 192 buckets. */
export const HIST_PER_OCTAVE = 8;
export const bucketLowUs = (i: number) => Math.pow(2, i / HIST_PER_OCTAVE);
export const bucketHighUs = (i: number) => Math.pow(2, (i + 1) / HIST_PER_OCTAVE);
export const bucketMidUs = (i: number) => Math.pow(2, (i + 0.5) / HIST_PER_OCTAVE);
/** The bucket a latency in µs falls in (clamped to 0..n-1). */
export function bucketOf(us: number, n = 192): number {
  if (!(us > 0)) return 0;
  return Math.max(0, Math.min(n - 1, Math.floor(Math.log2(us) * HIST_PER_OCTAVE)));
}

export const histTotal = (hist: readonly number[]) => hist.reduce((s, c) => s + c, 0);

/** Tail exceedance: for each bucket's upper edge, the share of I/Os slower than it (0..1). Points with share 0 end the curve. */
export function tailCurve(hist: readonly number[]): { us: number; share: number }[] {
  const n = histTotal(hist);
  if (!(n > 0)) return [];
  const out: { us: number; share: number }[] = [];
  let above = n;
  for (let i = 0; i < hist.length; i++) {
    above -= hist[i];
    if (hist[i] === 0 && out.length === 0) continue;
    out.push({ us: bucketHighUs(i), share: Math.max(0, above) / n });
    if (above <= 0) break;
  }
  return out;
}

/** Percentile p (0..100) from the 8-per-octave histogram: the upper edge of the bucket that reaches p. */
export function percentileFromHist(hist: readonly number[], p: number): number | null {
  const n = histTotal(hist);
  if (!(n > 0)) return null;
  const want = (p / 100) * n;
  let acc = 0;
  for (let i = 0; i < hist.length; i++) {
    acc += hist[i];
    if (acc >= want) return bucketHighUs(i);
  }
  return bucketHighUs(hist.length - 1);
}

/** The rungs of the percentile ladder, with the field each one reads from a result row. */
export const LADDER: { label: string; p: number; field: keyof BenchResult }[] = [
  { label: "p50", p: 50, field: "p50_us" as keyof BenchResult },
  { label: "p95", p: 95, field: "p95_us" as keyof BenchResult },
  { label: "p99", p: 99, field: "p99_us" as keyof BenchResult },
  { label: "p99.9", p: 99.9, field: "p999_us" as keyof BenchResult },
  { label: "p99.99", p: 99.99, field: "p9999_us" as keyof BenchResult },
  { label: "p99.999", p: 99.999, field: "p99999_us" as keyof BenchResult },
  { label: "p99.9999", p: 99.9999, field: "p999999_us" as keyof BenchResult },
];

/** A percentile needs at least this many I/Os in the tail beyond it to be trusted (10 samples past the rung). */
export const minIosFor = (p: number) => Math.ceil(10 / (1 - p / 100));

/** Count of I/Os behind a row's latency figures. */
export function rowIos(r: Pick<BenchResult, "hist"> & { ops_r?: number; ops_w?: number }): number {
  const h = r.hist ? histTotal(r.hist) : 0;
  return h > 0 ? h : (r.ops_r ?? 0) + (r.ops_w ?? 0);
}

/**
 * Per-second series read from the run's series files, never capped: the backend reads the whole file and returns at
 * most `maxPoints` buckets for the asked window, each with min, max and mean, so a zoom asks again for full detail.
 * Implemented by `api.benchSeries` (backend command `bench_series`).
 */
export interface SeriesRequest {
  /** The run's id (BenchRun.id), so the backend finds the run's own telemetry folder. */
  runId: number;
  /** A bare file name from BenchRun.telemetry_files, a row's telemetry.file or series_file. Never a path. */
  file: string;
  /** Window in seconds from the series start; omitted = whole file. */
  fromS?: number;
  toS?: number;
  /** Buckets wanted (default 2000). The window's samples are split evenly into at most this many buckets. */
  maxPoints?: number;
  /** For a .bins.jsonl file: "bins" = the 100 ms throughput lines (default), "sec" = the one-second latency lines
   * ({"sec","ops","ns","buckets"}): fields ops, lat_mean_us (ns/ops/1000) and inflight (ns/1e9). */
  lines?: "bins" | "sec";
}
/** One numeric field across the window. Missing readings stay null: a gap, never zero. */
export interface SeriesField {
  name: string;
  min: (number | null)[];
  max: (number | null)[];
  mean: (number | null)[];
}
export interface SeriesResponse {
  file: string;
  /** "telemetry" (TelemetrySample lines), "bins" (100 ms .bins.jsonl lines) or "csv" (drive-profile persec.csv). */
  kind: "telemetry" | "bins" | "sec" | "csv";
  /** Seconds from the series start at each bucket's middle. */
  t_s: number[];
  /** Samples per bucket (1 = full detail). */
  per_bucket: number[];
  /** Total samples in the whole file and in the window. */
  total_samples: number;
  window_samples: number;
  fields: SeriesField[];
  /** Text fields seen in the window (e.g. read_error, phase, note) with the bucket index they first appear in. */
  notes: { i: number; field: string; text: string }[];
}

/** A run imported from another tool: its own name and version stay on every point; never mixed into MapIO's results. */
export interface ImportedRow {
  name: string;
  bs: number;
  qd: number;
  threads: number;
  read_pct: number;
  seq: boolean;
  iops: number;
  mbps: number;
  /** Mapped onto MapIO's 8-per-octave grid (bucketOf). Empty when the tool saved no latency distribution. */
  hist: number[];
  p50_us?: number;
  p99_us?: number;
  p999_us?: number;
  /** Every percentile the tool printed (p in percent, us in microseconds), ascending by p. Absent when none was printed. */
  percentiles?: { p: number; us: number }[];
  /** Mixed read+write runs: the read and write percentile lists, each as printed (percentiles is then Total or the one direction). */
  percentiles_r?: { p: number; us: number }[];
  percentiles_w?: { p: number; us: number }[];
  /** Coarse latency buckets the tool printed (e.g. Iometer's 0-50 us, 50-100 us ...), counts of I/Os. hi_us null = open-ended. */
  buckets?: { lo_us: number; hi_us: number | null; count: number }[];
  lat_avg_us?: number;
  ios: number;
  /** Semantic metric for non-I/O application benchmarks such as AI workloads. */
  metric?: { key: string; value?: number; unit: string; status: "drive_limited" | "informational" | "unverified" | "failed"; evidence?: string; scope?: "single_rig" | "confirmed_across_drives"; failures?: string[]; repeats?: number[] };
  /** Conditions required to decide whether this point can be compared with another result. */
  comparison?: ComparisonContext;
}
export interface ComparisonContext {
  workload?: string;
  metric?: string;
  unit?: string;
  timing_basis?: string;
  window_s?: number;
  target?: string;
  cache_state?: string;
  platform?: string;
  link?: string;
  /** Fixed offered rate for paced pressure evidence. */
  offered_iops?: number;
}
export interface PublicationReference {
  url: string;
  locator?: string;
  publication?: string;
  /** Published measurements stay reference-only unless a later matched-run comparison proves full equivalence. */
  points?: PublicationReferencePoint[];
}
export interface PublicationReferencePoint {
  name: string;
  key: string;
  value: number;
  unit: string;
  locator?: string;
  comparison?: ComparisonContext;
}
/** Validate references from either a new import or older persisted records before creating a clickable link. */
export function isSafePublicationUrl(value: unknown): value is string {
  if (typeof value !== "string" || !value.trim() || value.length > 2_048) return false;
  try {
    const url = new URL(value);
    return url.protocol === "https:" && !!url.hostname && !url.username && !url.password;
  } catch {
    return false;
  }
}
export interface ImportedRun {
  /** Whitelisted group identity and row timings. No device or executable paths. */
  group?: import("../groupEvidence").GroupRecord;
  tool: "mapio" | "fio" | "diskspd" | "iometer" | "crystaldiskmark" | "fio-t-io_uring" | "ioping" | "elbencho" | "ior" | "mdtest" | "db_bench" | "spdk-perf" | "xnvme" | "ssd-iq" | "dlio" | "vdbench" | "pcmark10" | "3dmark" | "ai-benchmark-suite" | "normalized-run";
  version: string;
  source_file: string;
  /** Stable digest of the original file contents, used to identify duplicate imports and distinct same-name runs. */
  source_digest?: string;
  /** Transient storage status added when loading from canonical evidence; never persisted in normalized rows. */
  source_status?: "available_verified" | "unavailable";
  label: string;
  when_ms?: number;
  rows: ImportedRow[];
  /** Unit of every row's mbps: "bytes_per_second" on runs saved with this tag. Older runs carry no tag; read them with importedRowBytesPerSecond. */
  speed_unit?: "bytes_per_second";
  /** What the mapping lost (e.g. "fio clat bins merged from 64 per octave to 8"). */
  notes: string[];
  /** Detailed method and publication provenance, retained with the imported evidence. */
  comparison?: ComparisonContext;
  publication?: PublicationReference;
  evidence?: { schema_version: number; original_json?: string; validity?: string[] };
}

/** Stable identity for imported evidence; old saved rows use a deterministic fallback fingerprint. */
export function importedRunFingerprint(run: ImportedRun): string {
  const content = JSON.stringify({ tool: run.tool, version: run.version, source_file: run.source_file, when_ms: run.when_ms, rows: run.rows, comparison: run.comparison, publication: run.publication, evidence: run.evidence });
  let a = 0x811c9dc5;
  let b = 0x9e3779b9;
  for (let i = 0; i < content.length; i++) {
    const c = content.charCodeAt(i);
    a = Math.imul(a ^ c, 0x01000193) >>> 0;
    b = Math.imul(b ^ (c + i), 0x85ebca6b) >>> 0;
  }
  return `${run.tool}:legacy-${content.length.toString(36)}-${a.toString(16)}${b.toString(16)}`;
}

export function importedRunIdentity(run: ImportedRun): string {
  return run.source_digest ? `${run.tool}:${run.source_digest}` : importedRunFingerprint(run);
}

/**
 * Bytes per second for one imported row, whatever the run was saved with. Runs saved with speed_unit are already bytes per
 * second. Older saved runs have no tag: every adapter wrote decimal MB/s then, so those rows are multiplied by 1e6; a
 * normalized-run file was read as bytes per second then, so it is not. Converting at read time keeps the saved rows (and
 * the fingerprints that link reviewer evidence to them) exactly as they were stored.
 */
export function importedRowBytesPerSecond(run: Pick<ImportedRun, "tool" | "speed_unit">, row: Pick<ImportedRow, "mbps">): number {
  if (run.speed_unit === "bytes_per_second" || run.tool === "normalized-run") return row.mbps;
  return row.mbps * 1e6;
}

/** Partition new imports against saved and same-batch evidence without counting duplicates as extra runs. */
export function uniqueImportedRuns(existing: ImportedRun[], incoming: ImportedRun[]): { added: ImportedRun[]; duplicates: ImportedRun[] } {
  const digests = new Set(existing.flatMap((run) => run.source_digest ? [run.source_digest] : []));
  const legacyFingerprints = new Set(existing.filter((run) => !run.source_digest).map(importedRunFingerprint));
  const added: ImportedRun[] = [];
  const duplicates: ImportedRun[] = [];
  for (const run of incoming) {
    const fingerprint = importedRunFingerprint(run);
    if (run.source_digest ? digests.has(run.source_digest) || legacyFingerprints.has(fingerprint) : legacyFingerprints.has(fingerprint)) {
      duplicates.push(run);
      continue;
    }
    added.push(run);
    if (run.source_digest) digests.add(run.source_digest);
    else legacyFingerprints.add(fingerprint);
  }
  return { added, duplicates };
}

/** A present durable array, even empty, is authoritative over the legacy localStorage cache. */
export const restoredImportedRuns = (durable: ImportedRun[] | null, legacy: ImportedRun[]): ImportedRun[] => durable ?? legacy;

/** Anything a compare view can draw: a MapIO run or an imported one. */
export type ComparableRun = { kind: "mapio"; run: BenchRun } | { kind: "imported"; run: ImportedRun };

export interface PooledHistogramSource {
  hist: readonly number[];
  perOctave?: number;
  latStamp?: string | null;
  engine?: string | null;
}

export interface PooledHistogramResult {
  ok: boolean;
  reason: string | null;
  pooled: {
    hist: number[];
    ops: number;
    p50_us: number | null;
    p95_us: number | null;
    p99_us: number | null;
    p999_us: number | null;
    p9999_us: number | null;
  } | null;
}

/**
 * Pools latency ONLY by summing compatible bucket-aligned histograms and deriving percentiles from the summed counts.
 * Refuses to pool when bucket counts, octave density, stamping basis, or engine differ. Never averages percentiles.
 */
export function poolCompatibleHistograms(sources: readonly PooledHistogramSource[]): PooledHistogramResult {
  if (sources.length < 2) {
    return { ok: false, reason: "Need at least two compatible passes or runs to pool histograms.", pooled: null };
  }
  const first = sources[0];
  const len = first.hist.length;
  if (len === 0) {
    return { ok: false, reason: "Histogram data is empty; percentiles are never averaged.", pooled: null };
  }
  const baseOctave = first.perOctave ?? HIST_PER_OCTAVE;
  const baseStamp = first.latStamp ?? "";
  const baseEngine = first.engine ?? "";
  const sum = new Array<number>(len).fill(0);
  for (const s of sources) {
    if (s.hist.length !== len) {
      return { ok: false, reason: "Incompatible histogram bucket counts; percentiles are never averaged.", pooled: null };
    }
    if ((s.perOctave ?? HIST_PER_OCTAVE) !== baseOctave) {
      return { ok: false, reason: "Incompatible histogram resolution (buckets per octave).", pooled: null };
    }
    if (baseStamp && s.latStamp && s.latStamp !== baseStamp) {
      return { ok: false, reason: `Incompatible latency stamping (${baseStamp} vs ${s.latStamp}).`, pooled: null };
    }
    if (baseEngine && s.engine && s.engine !== baseEngine) {
      return { ok: false, reason: `Incompatible engines (${baseEngine} vs ${s.engine}).`, pooled: null };
    }
    for (let i = 0; i < len; i++) {
      const c = s.hist[i];
      if (!Number.isFinite(c) || c < 0) {
        return { ok: false, reason: "Histogram contains invalid counts.", pooled: null };
      }
      sum[i] += c;
    }
  }
  const ops = histTotal(sum);
  if (!(ops > 0)) {
    return { ok: false, reason: "Pooled histogram has zero operations.", pooled: null };
  }
  const validTail = (p: number) => ops >= Math.round(10 / Number((1 - p / 100).toPrecision(6)));
  return {
    ok: true,
    reason: null,
    pooled: {
      hist: sum,
      ops,
      p50_us: percentileFromHist(sum, 50),
      p95_us: validTail(95) ? percentileFromHist(sum, 95) : null,
      p99_us: validTail(99) ? percentileFromHist(sum, 99) : null,
      p999_us: validTail(99.9) ? percentileFromHist(sum, 99.9) : null,
      p9999_us: validTail(99.99) ? percentileFromHist(sum, 99.99) : null,
    },
  };
}
