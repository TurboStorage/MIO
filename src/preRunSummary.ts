/**
 * Pre-run summary: what a benchmark is about to do, in words, before the reader reaches Start and the safety gates.
 * Pure and no React, so `scripts/checks/pre-run-summary.test.mjs` can test it with plain node.
 *
 * DISPLAY ONLY. Nothing here decides whether a run may start: the write confirmation (ERASE confirmation), the Start button's
 * `canStart` and the backend's `check_raw_gate` stay exactly as they are in BenchRunner.tsx and bench.rs, and a test fails if
 * they change. The summary never receives a callback or the gate state.
 *
 * The write-volume figure is an estimate and says what it is built from. Three kinds of write are told apart:
 *   - the temporary test file, written once to create it (file targets only, even for a read-only profile);
 *   - writes estimated from request or byte targets, which may stop early at a time cap;
 *   - writes bounded by time only, whose volume is the drive's speed times the time. These need a speed, so the figure
 *     is given only when a reference speed is known (the fastest write the same app has measured on this drive); otherwise
 *     the summary says so and shows the seconds of writing instead of inventing a number.
 */
import { ON_LINUX, diskName } from "./hostOs";

const KB = 1024;
const MB = 1024 * KB;

export interface SummaryRow {
  step_kind?: "workload" | "sprandom" | "trim" | "idle";
  seq: boolean;
  bs: number;
  /** 0..100 */
  read: number;
  qd: number;
  threads: number;
  secs?: number;
  ramp?: number;
  stop: "time" | "ops" | "bytes" | "steady";
  /** ops: requests; bytes: MB; steady: round seconds */
  stopVal?: number;
  delay_s?: number;
  pre?: boolean;
  split_bytes?: boolean;
}

export interface SummaryProfile {
  name: string;
  headline_policy?: "median" | "peak";
  size_mb: number;
  secs: number;
  repeat: number;
  warmup?: boolean;
  unbuffered: boolean;
  write_through: boolean;
  pattern: string;
  affinity?: string;
  affinity_start?: number;
  affinity_list?: number[];
  sync_q1?: boolean;
  tuning?: { loop_mode?: string };
  sprandom?: boolean;
  rows: SummaryRow[];
}

export type SummaryTarget =
  | { kind: "file"; drive: string; fs?: string; freeBytes?: number }
  | { kind: "physical"; disk_number: number; model?: string; serial?: string };

export interface SummaryInput {
  profile: SummaryProfile;
  target: SummaryTarget | null;
  platform?: "windows" | "linux";
  /** Fastest write speed (bytes/s) this app has measured on the target, when known. */
  refWriteBps?: number | null;
  unavailableEngines?: string[];
  selectedEngineName?: string;
  selectedEngineAvailable?: boolean;
  estimatedSecs?: number;
}

export interface WriteEstimate {
  /** Does the run write to the target at all? */
  writes: boolean;
  /** The temporary test file, written once to create it (file targets only). */
  fileBytes: number;
  /** Estimated write share of request or byte targets; a time cap can stop a test early. */
  minBytes: number;
  /** Seconds of writing in time-bounded tests (read share excluded): their volume is speed times this. */
  timedWriteSeconds: number;
  /** The speed used for the timed part, or null when none is known. */
  refWriteBps: number | null;
  /** fileBytes + minBytes + timed part; null when the timed part has no speed to be computed from. */
  totalBytes: number | null;
  /** True only when the known portion excludes preconditioning and contains no estimated test writes. */
  lowerBound: boolean;
  /** One line saying what the figure is built from. */
  basis: string;
}

export interface PreRunSummary {
  target: string;
  engine: string;
  workload: string;
  profileName: string;
  writes: WriteEstimate;
  cache: string;
  affinity: string;
  passes: string;
  headline: string;
  pattern: string;
  duration: string;
  setupWrites: string;
  permissions: string;
  unavailableEngines: string;
  /** Things to read before starting. Not a gate: Start stays governed by the existing checks. */
  notes: string[];
}

const clamp = (n: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, n));
const isNum = (n: unknown): n is number => typeof n === "number" && Number.isFinite(n);

export function fmtBytesDec(b: number): string {
  if (!isNum(b) || b < 0) return "unknown";
  if (b >= 1e12) return `${(b / 1e12).toFixed(2)} TB`;
  if (b >= 1e9) return `${(b / 1e9).toFixed(b >= 1e10 ? 1 : 2)} GB`;
  if (b >= 1e6) return `${Math.round(b / 1e6)} MB`;
  if (b >= 1e3) return `${Math.round(b / 1e3)} KB`;
  return `${Math.round(b)} B`;
}

const fmtSecs = (s: number): string => (s < 90 ? `${Math.round(s)} s` : s < 5400 ? `${Math.round(s / 60)} min` : `${(s / 3600).toFixed(1)} h`);
const fmtRateBps = (b: number): string => `${fmtBytesDec(b)}/s`;

function bsName(b: number): string {
  if (b >= MB && b % MB === 0) return `${b / MB}M`;
  if (b >= KB && b % KB === 0) return `${b / KB}K`;
  return `${b}`;
}

/** A range as "a" when equal, else "a–b". */
const range = (lo: string, hi: string, same: boolean) => (same ? lo : `${lo}–${hi}`);

export function describeWorkload(rows: SummaryRow[]): string {
  if (rows.length === 0) return "no tests selected";
  const phaseCount = rows.filter((r) => r.step_kind && r.step_kind !== "workload").length;
  if (phaseCount) {
    const workloads = rows.filter((r) => !r.step_kind || r.step_kind === "workload");
    return `${workloads.length ? describeWorkload(workloads) : "no measured tests"} · ${phaseCount} phase step${phaseCount === 1 ? "" : "s"}`;
  }
  const seq = rows.filter((r) => r.seq).length;
  const rnd = rows.length - seq;
  const kinds = [seq ? `${seq} sequential` : "", rnd ? `${rnd} random` : ""].filter(Boolean).join(", ");
  const bs = rows.map((r) => r.bs);
  const qd = rows.map((r) => Math.max(1, r.qd));
  const th = rows.map((r) => Math.max(1, r.threads));
  const rd = rows.map((r) => clamp(r.read, 0, 100));
  const lo = (v: number[]) => Math.min(...v);
  const hi = (v: number[]) => Math.max(...v);
  const parts = [
    `${rows.length} test${rows.length === 1 ? "" : "s"} (${kinds})`,
    `block ${range(bsName(lo(bs)), bsName(hi(bs)), lo(bs) === hi(bs))}`,
    `queue depth ${range(String(lo(qd)), String(hi(qd)), lo(qd) === hi(qd))}`,
    `threads ${range(String(lo(th)), String(hi(th)), lo(th) === hi(th))}`,
    `${range(String(lo(rd)), String(hi(rd)), lo(rd) === hi(rd))}% read`,
  ];
  return parts.join(" · ");
}

/** Measured passes per test, and what else adds a pass. */
const singleShot = (r: SummaryRow) => r.delay_s != null || r.stop === "steady" || ((r.stop === "ops" || r.stop === "bytes") && !!r.stopVal);
const warmupFor = (p: SummaryProfile, r: SummaryRow) => !!p.warmup && !singleShot(r) && !r.pre && !r.split_bytes;
export function describePasses(p: SummaryProfile): string {
  const measured = p.rows.filter((r) => !r.step_kind || r.step_kind === "workload");
  if (measured.length !== p.rows.length) return measured.length ? `${describePasses({ ...p, rows: measured })}; phase steps run once` : "phase steps run once; no measured tests";
  const reps = Math.max(1, Math.round(p.repeat || 1));
  const singles = p.rows.filter(singleShot).length;
  const regular = p.rows.length - singles;
  const parts = [regular ? `${reps} measured pass${reps === 1 ? "" : "es"} per test` : "single-shot tests run once"];
  const warm = p.rows.filter((r) => warmupFor(p, r)).length;
  if (warm) parts.push(warm === p.rows.length ? "plus a discarded warm-up pass" : `plus a discarded warm-up pass for ${warm} test${warm === 1 ? "" : "s"}`);
  if (singles && regular) parts.push(`${singles} single-shot test${singles === 1 ? "" : "s"} run once without warm-up`);
  return parts.join(", ");
}

export function describeEngine(p: SummaryProfile, platform?: "windows" | "linux"): string {
  const base = platform === "linux" ? "io_uring (falls back to pread/pwrite when it is unavailable)" : platform === "windows" ? "Windows asynchronous I/O (IOCP, batch or lookaside loop)" : "MapIO's default engine for this platform";
  const extra: string[] = [];
  if (p.tuning?.loop_mode) extra.push(`${p.tuning.loop_mode} loop requested`);
  if (p.sync_q1) extra.push("blocking path for queue-depth-1 tests");
  return `${base}${extra.length ? `; ${extra.join("; ")}` : ""}. The engine that actually ran is recorded with the result.`;
}

export function describeCache(p: SummaryProfile): string {
  return `${p.unbuffered ? "unbuffered (OS cache bypassed)" : "buffered (OS cache used: results can reflect RAM, not the drive)"} · ${p.write_through ? "write-through (Linux: every write with FUA; Windows: flag only, no FUA seen on NVMe)" : "no write-through"}`;
}

export function describeAffinity(p: SummaryProfile): string {
  if (p.affinity_list && p.affinity_list.length > 0) return `CPUs ${p.affinity_list.join(", ")} (explicit list)`;
  const a = p.affinity ?? "auto";
  if (a === "none") return "none (the OS schedules the threads)";
  if (a === "auto") return "auto (one L3 cache domain when the CPU has several and the workers fit; otherwise the OS schedules the threads)";
  const bits = [a.replace(/_/g, " ")];
  if (p.affinity_start) bits.push(`starting at CPU ${p.affinity_start}`);
  return bits.join(" · ");
}

export function estimateWrites(input: SummaryInput): WriteEstimate {
  const { profile: p, target } = input;
  const isFile = target?.kind === "file";
  const fileBytes = isFile ? Math.max(0, p.size_mb) * MB : 0;
  const repsOf = (r: SummaryRow) => (singleShot(r) ? 1 : Math.max(1, Math.round(p.repeat || 1))) + (warmupFor(p, r) ? 1 : 0);

  let minBytes = 0;
  let timed = 0;
  let anyRowWrites = false;
  for (const r of p.rows) {
    if (r.step_kind && r.step_kind !== "workload") continue;
    const share = (100 - clamp(r.read, 0, 100)) / 100;
    if (share <= 0) continue;
    anyRowWrites = true;
    if (r.stop === "bytes" && isNum(r.stopVal) && r.stopVal !== 0) minBytes += r.stopVal * MB * share * repsOf(r);
    else if (r.stop === "ops" && isNum(r.stopVal) && r.stopVal !== 0) minBytes += r.stopVal * r.bs * share * repsOf(r);
    else if (r.stop === "steady") timed += 300 * share; // as in estimateSecs: one long run, about 300 s
    else timed += ((r.secs ?? p.secs) + (r.ramp ?? 0)) * share * repsOf(r);
  }

  const sprandomWrites = !!p.sprandom || p.rows.some((r) => r.step_kind === "sprandom");
  const writes = isFile || anyRowWrites || sprandomWrites;
  const ref = isNum(input.refWriteBps) && input.refWriteBps > 0 ? input.refWriteBps : null;
  const timedBytes = ref != null ? timed * ref : 0;
  const knownTotal = fileBytes + minBytes + timedBytes;
  const total = timed > 0 && ref == null ? null : knownTotal;
  // An estimate based on speed or a target is not a guaranteed lower bound.
  const lowerBound = sprandomWrites && timed === 0 && minBytes === 0;

  const basisParts: string[] = [];
  if (isFile) basisParts.push(`test file ${fmtBytesDec(fileBytes)} written once`);
  if (minBytes > 0) basisParts.push(`${fmtBytesDec(minBytes)} based on request or byte targets; a time cap can stop a test early and mixed I/O varies`);
  if (timed > 0) basisParts.push(ref != null ? `${fmtSecs(timed)} of writing at ${fmtRateBps(ref)} (the fastest write measured on this drive)` : `${fmtSecs(timed)} of writing: the volume depends on the drive's speed, which is not known yet`);
  if (sprandomWrites) basisParts.push("preconditioning writes are not counted (they depend on the drive's capacity)");
  const basis = writes ? `Estimate: ${basisParts.join(" + ") || "no writes"}.` : "No writes: the profile only reads, and the target is a raw disk.";

  return { writes, fileBytes, minBytes, timedWriteSeconds: timed, refWriteBps: ref, totalBytes: total, lowerBound, basis };
}

export function describeTarget(t: SummaryTarget | null, linux = ON_LINUX): string {
  if (!t) return "none picked yet";
  if (t.kind === "physical") return `raw disk ${linux ? "" : "\\\\.\\"}${diskName(t.disk_number, linux)}${t.model ? ` · ${t.model}` : ""}${t.serial ? ` · serial ${t.serial}` : " · serial not entered"}`;
  return `${t.drive}${t.fs ? ` · ${t.fs}` : ""}${isNum(t.freeBytes) ? ` · ${fmtBytesDec(t.freeBytes)} free` : ""}`;
}

export function summarize(input: SummaryInput): PreRunSummary {
  const { profile: p, target } = input;
  const writes = estimateWrites(input);
  const notes: string[] = [];

  if (target?.kind === "physical" && writes.writes) notes.push(`Writes to a raw disk destroy all data on ${diskName(target.disk_number)}. Starting still requires the ERASE confirmation below.`);
  if (target?.kind === "file" && isNum(target.freeBytes) && p.size_mb * MB > target.freeBytes) notes.push(`The test file needs ${fmtBytesDec(p.size_mb * MB)} but ${target.drive} has ${fmtBytesDec(target.freeBytes)} free.`);
  if (target?.kind === "file" && target.fs && target.fs !== "NTFS") notes.push(`${target.drive} is ${target.fs}, not NTFS: results can differ from an NTFS volume of the same drive.`);
  if (!p.unbuffered) notes.push("Buffered I/O: reads may come from RAM, so the numbers may not describe the drive.");
  if (p.rows.length === 0) notes.push("No tests are selected.");
  if (writes.writes && writes.totalBytes == null) notes.push("The write volume cannot be estimated yet: run a short write test on this drive first, or read the seconds of writing above.");
  if (input.selectedEngineAvailable === false) {
    notes.push(`Selected engine ${input.selectedEngineName || "external tool"} is unavailable; install it or choose MapIO Native.`);
  }

  const measuredSecs = p.rows.reduce((acc, r) => acc + (r.step_kind && r.step_kind !== "workload" ? 0 : (r.secs ?? p.secs) * Math.max(1, Math.round(p.repeat || 1))), 0);
  const estSecs = isNum(input.estimatedSecs) && input.estimatedSecs > 0 ? input.estimatedSecs : measuredSecs;
  const duration = estSecs > 0 ? `${p.rows.some((r) => r.stop === "steady") ? "at least " : "~"}${fmtSecs(estSecs)}` : "0 s";
  const setupWrites = target?.kind === "file"
    ? `${fmtBytesDec(writes.fileBytes)} temporary test file on ${target.drive} (written once, deleted after the run)`
    : target?.kind === "physical"
      ? (writes.writes ? "Direct writes to raw physical disk" : "None (read-only raw disk)")
      : "Temporary test file on the chosen drive (size set by profile)";
  const permissions = target?.kind === "physical"
    ? "Administrator / root raw-disk privileges required"
    : "Standard user permissions on your chosen folder or drive";
  const unavailableEngines = input.unavailableEngines?.length
    ? input.unavailableEngines.join(", ")
    : "None";

  return {
    target: describeTarget(target),
    engine: describeEngine(p, input.platform),
    workload: describeWorkload(p.rows),
    profileName: p.name,
    writes,
    cache: describeCache(p),
    affinity: describeAffinity(p),
    passes: describePasses(p),
    headline: p.headline_policy === "peak" ? "fastest pass (the median and spread are still stored)" : "median of the passes",
    pattern: p.pattern,
    duration,
    setupWrites,
    permissions,
    unavailableEngines,
    notes,
  };
}

/** The one line shown for the write volume. */
export function writeLine(w: WriteEstimate): string {
  if (!w.writes) return "none";
  if (w.totalBytes == null) return `unknown · ${fmtSecs(w.timedWriteSeconds)} of writing + ${fmtBytesDec(w.fileBytes + w.minBytes)} estimated from file and targets`;
  return `${w.lowerBound ? "at least " : "about "}${fmtBytesDec(w.totalBytes)}`;
}

export interface PastResult {
  read_pct: number;
  /** Bytes per second (the headline). */
  mbps: number;
  max_mbps?: number;
  flags?: string[];
  steady?: boolean | null;
}

/**
 * The fastest pure-write speed (bytes/s) among saved results on one target, or null when there is none. `usable` lets the
 * caller drop results that must not be quoted (contaminated or throttled); with no predicate every finite result counts.
 */
export function fastestWrite(runs: { results: PastResult[] }[], usable?: (r: PastResult) => boolean): number | null {
  let best: number | null = null;
  for (const run of runs) {
    for (const r of run.results) {
      if (r.read_pct !== 0 || (usable && !usable(r))) continue;
      const v = isNum(r.max_mbps) ? Math.max(r.max_mbps, r.mbps) : r.mbps;
      if (isNum(v) && v > 0 && (best == null || v > best)) best = v;
    }
  }
  return best;
}
