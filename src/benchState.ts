import type { BenchEvent, BenchResult, BenchRun } from "./types";

/** Rows the run skipped before any I/O (a size smaller than the volume's logical sector, for example), as the run saved
 * them on its record, each reason once. */
export function skippedRows(run: Pick<BenchRun, "skipped_cells">): string[] {
  return [...new Set(run.skipped_cells ?? [])];
}

/** Whether an event's name says what the drive does between tests: an erase, or the wait for a quiet drive after an erase or TRIM. */
export const isDriveWork = (name: string): boolean => /^(Sanitize \(|NVMe secure erase|Waiting for the drive to go quiet)/.test(name);

export type LiveRowStatus = "queued" | "running" | "passed" | "flagged" | "failed";
export interface LiveRow { name: string; status: LiveRowStatus; reason?: string; flags?: string[]; }

export interface Live {
  total: number;
  index: number;
  name: string;
  prepare: number | null;
  idle: { remaining_s: number; total_s: number } | null;
  phase?: Extract<BenchEvent, { kind: "Phase" }>["phase"] | "idle";
  pass?: { pass: number; passes: number; warmup: boolean; secs: number };
  rowPhase?: string;
  elapsedS?: number;
  bps: number[];
  iops: number[];
  results: BenchResult[];
  rows?: LiveRow[];
  error?: string;
  fixtureOnly?: boolean;
}

export function emptyLive(rows: LiveRow[] = []): Live {
  return { total: rows.length, index: 0, name: "", prepare: null, idle: null, bps: [], iops: [], results: [], rows };
}

/** Retain completed rows when a run ends early. */
export function applyBenchEvent(cur: Live, e: BenchEvent): Live {
  switch (e.kind) {
    case "FixtureOnly": return { ...cur, fixtureOnly: true, name: "Synthetic fixture progress (not measured)" };
    case "Phase": return { ...cur, phase: e.phase, prepare: null, idle: null };
    case "Pass": return { ...cur, pass: { pass: e.pass, passes: e.passes, warmup: e.warmup, secs: e.secs }, elapsedS: 0 };
    case "RowPhase": return { ...cur, rowPhase: e.phase, phase: e.phase === "precondition" || e.phase === "trim" ? "precondition" : e.phase === "warmup" ? "warmup" : e.phase === "measure" ? "measurement" : cur.phase };
    case "ExternalProgress": return { ...cur, elapsedS: e.elapsed_s };
    case "Prepare": return { ...cur, phase: cur.phase === "precondition" ? "precondition" : "prepare", prepare: e.pct, idle: null };
    case "Idle": return { ...cur, phase: "idle", prepare: null, total: e.total, index: e.index, name: e.name, idle: { remaining_s: e.remaining_s, total_s: e.total_s } };
    case "Start": return {
      ...cur,
      phase: "measurement",
      prepare: null,
      idle: null,
      total: e.total,
      index: e.index,
      name: e.name,
      bps: [],
      iops: [],
      elapsedS: 0,
      pass: undefined,
      rowPhase: undefined,
      rows: isDriveWork(e.name) ? cur.rows : cur.rows?.map((row, i) => i === e.index ? { ...row, name: e.name, status: "running", reason: undefined, flags: undefined } : i < e.index && row.status === "running" ? { ...row, status: "passed" } : row),
    };
    case "Tick": return { ...cur, elapsedS: e.t, bps: [...cur.bps.slice(-2999), e.bps], iops: [...cur.iops.slice(-2999), e.iops] };
    case "Result": return {
      ...cur,
      results: [...cur.results, e.result],
      rows: cur.rows?.map((row, i) => i === e.index ? { ...row, status: (e.result.flags ?? []).length ? "flagged" : "passed", flags: e.result.flags } : row),
    };
    case "Failed": return { ...cur, prepare: null, idle: null, error: e.error, rows: cur.rows?.map((row, i) => i === cur.index ? { ...row, status: "failed", reason: e.error } : row) };
    case "Stopped": return { ...cur, prepare: null, idle: null, error: "Stopped", rows: cur.rows?.map((row, i) => i === cur.index && row.status === "running" ? { ...row, status: "failed", reason: "Stopped" } : row) };
    default: return cur;
  }
}
