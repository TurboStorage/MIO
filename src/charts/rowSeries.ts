// A row's (or pass's) throughput series for the saved-run charts: read from its full 100 ms series file when the run
// wrote one, else the series kept inline in the record (runs saved before series files, or `series_not_saved`).
// The inline series is an overview only (coarser points on long passes); the file holds every 100 ms bin.
import type { SeriesResponse } from "./contracts";

/** The fields a result row and a pass share for their series. */
export interface SeriesOwner {
  series?: number[];
  series_ms?: number;
  series_file?: string | null;
  series_file_dir?: string | null;
  sys_cpu_pct?: (number | null)[];
  series_ops?: number[];
}

/** Where a series file is: a bare name in the run's series folder, or a full path when the engine saved it elsewhere. */
export type SeriesFileRef = { kind: "run"; runId: number; file: string } | { kind: "path"; path: string };

/** The series file, or null when it has none. `series_file_dir` (a fallback folder) gives a full path. */
export function seriesFileRef(runId: number | null | undefined, o: SeriesOwner): SeriesFileRef | null {
  const file = o.series_file;
  if (!file) return null;
  const dir = o.series_file_dir;
  if (dir) {
    const sep = dir.includes("\\") && !dir.includes("/") ? "\\" : "/";
    return { kind: "path", path: dir.endsWith(sep) ? dir + file : dir + sep + file };
  }
  return runId != null ? { kind: "run", runId, file } : null;
}

/** Throughput values (bytes per second) at one step, and where they came from. */
export interface ThroughputSeries {
  values: number[];
  /** System CPU % at the same points, when recorded. */
  cpu?: (number | null)[];
  /** IOPS at the same points (completions per point over its length), when recorded. */
  iops?: (number | null)[];
  stepMs: number;
  source: "file" | "inline";
}

/** The inline series as the record keeps it. */
export function inlineThroughput(o: SeriesOwner): ThroughputSeries {
  const stepMs = o.series_ms || 100;
  return { values: o.series ?? [], cpu: o.sys_cpu_pct, iops: o.series_ops?.map((n) => n * 1000 / stepMs), stepMs, source: "inline" };
}

/** Means per bucket of a bins read, in bytes per second, with the bucket width. Null when the reply has no mbps field. */
export function throughputFromBins(r: SeriesResponse): ThroughputSeries | null {
  const f = r.fields.find((x) => x.name === "mbps");
  if (!f || r.kind !== "bins") return null;
  const per = Math.max(1, ...r.per_bucket);
  const cpu = r.fields.find((x) => x.name === "sys_cpu")?.mean;
  const iops = r.fields.find((x) => x.name === "iops")?.mean;
  return { values: f.mean.map((v) => (v == null ? 0 : v * 1e6)), cpu, iops, stepMs: 100 * per, source: "file" };
}

/** Reader for a series file (the app's `api.benchSeries` / `api.benchSeriesPath`). */
export interface SeriesReader {
  benchSeries(req: { runId: number; file: string; maxPoints?: number }): Promise<SeriesResponse>;
  benchSeriesPath(path: string, fromS?: number, toS?: number, maxPoints?: number): Promise<SeriesResponse>;
}

/** Most points asked of the file for one chart: every bin of a pass up to this, else equal buckets (mean per bucket). */
export const CHART_POINTS = 20_000;

/** The throughput from its file, or the inline series when there is no file or it cannot be read. */
export async function loadThroughput(reader: SeriesReader, runId: number | null | undefined, o: SeriesOwner, maxPoints = CHART_POINTS): Promise<ThroughputSeries> {
  const ref = seriesFileRef(runId, o);
  if (!ref) return inlineThroughput(o);
  try {
    const r = ref.kind === "run" ? await reader.benchSeries({ runId: ref.runId, file: ref.file, maxPoints }) : await reader.benchSeriesPath(ref.path, undefined, undefined, maxPoints);
    return throughputFromBins(r) ?? inlineThroughput(o);
  } catch {
    return inlineThroughput(o);
  }
}

/** `s` at the step `stepMs` (a whole multiple of its own step: means of each group), so two runs overlay on one time axis. */
export function atStep(s: ThroughputSeries, stepMs: number): number[] {
  const k = Math.round(stepMs / s.stepMs);
  if (k <= 1) return s.values;
  const out: number[] = [];
  for (let i = 0; i < s.values.length; i += k) {
    const g = s.values.slice(i, i + k);
    out.push(g.reduce((a, b) => a + b, 0) / g.length);
  }
  return out;
}
