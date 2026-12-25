import { DEFAULT_BURST_SETTINGS, DEFAULT_QUIET_GATE, type BenchConfig, type BurstSettings, type BenchStartControl, type BenchSweep, type BenchTest, type BenchTuning, type PtsPlan, type QuietGateSettings } from "./types";
import { validProfile } from "./assistantActions";
import { KB, MB, base, row, sweep, rid } from "./benchmarks/kit.ts";
import { BUILTIN as CatalogBuiltin, BENCHMARKS, LANES } from "./benchmarks/index.ts";
import { ptsFloorSecs } from "./ptsEstimate.ts";
export { PTS_PROFILES, PTS_IOPS_RW, PTS_IOPS_BS, PTS_LAT_RW, PTS_LAT_BS, ptsQdTc, ptsRoundRows } from "./benchmarks/pts-standard.ts";
export { ptsEstimate, ptsFloorSecs, measuredRates, NO_PTS_RATES, PTS_NEEDS_RATE, PTS_NEEDS_CAPACITY } from "./ptsEstimate.ts";
export type { PtsEstimate, PtsRates } from "./ptsEstimate.ts";

/**
 * A benchmark profile: global settings plus an editable list of tests. Built-in profiles are only starting
 * points; every field can be changed, rows can be added, copied, reordered, and whole sweeps generated.
 * fio job files can be imported, and any profile can be exported as a fio job for cross-checking.
 */

export interface Row {
  cipher?: BenchTest["cipher"];
  streams?: BenchTest["streams"];
  id: string;
  name: string; // empty = generated from the other fields
  seq: boolean;
  bs: number; // bytes
  read: number; // 0..100
  qd: number; // requests in flight per thread
  threads: number;
  secs?: number; // empty = the profile's default
  ramp?: number;
  stop: "time" | "ops" | "bytes" | "steady";
  stopVal?: number; // ops: requests; bytes: MB; steady: round seconds
  steady_metric?: string; // steady: what the rule judges (mbps, iops, lat_mean, lat_p99); empty = mbps
  cap?: number;
  pre?: boolean;
  delay_s?: number; // idle pause before this test (seconds)
  flush?: boolean; // FlushFileBuffers after every write
  split_bytes?: boolean; // split stopVal MB across threads; finish on slowest worker
  offset_mb?: number;
  range_mb?: number;
  align?: number;
  dist?: string;
  no_repeat?: boolean;
  /** Legacy alias for `no_repeat` in older saved profiles. */
  norandommap?: boolean;
  /** fio disable_slat=1: skip the accept-time clock read; the row reports no slat/clat split. */
  disable_slat?: boolean;
  rate_iops?: number;
  rate_mbps?: number;
  arrival?: string;
  refill_pct?: number;
  /** spec.rs TestSpec::warm_source: touch each write's source before the send. Absent = the OS default (Linux on, Windows on from 1 MiB). */
  warm_source?: boolean;
  trim_mix_pct?: number;
  /** This row's own TRIM opt-in (the editor's checkbox): its TRIM percent and TRIM in the mix are sent. Never preallocation. */
  trim_opt_in?: boolean;
  /**
   * Phase step kind. Absent or "workload" = an ordinary timed row. "sprandom" = SPRandom pass (a write op, raw-disk gate),
   * "trim" = TRIM block (its own trim_opt_in is required; the profile opt-in does not apply), "idle" = pause of `delay_s`.
   * Step rows are sent to the engine as their own TestSpec entries (see toTest / stepRefusal).
   */
  step_kind?: "workload" | "sprandom" | "trim" | "idle";
  spr_op?: number; // sprandom step: over-provisioning ratio, 0.01..0.99 (engine default 0.15)
  spr_num_regions?: number; // sprandom step: region count, >= 1 (engine default 100)
  spr_cache_mb?: number; // sprandom step: cache MiB, 0 = off; must not exceed the region size
  size_mix?: { bs: number; pct: number }[];
  burst?: number;
  burst_delay_us?: number;
  latency_target_us?: number;
  compress_pct?: number;
  dedupe_pct?: number;
  trim_pct?: number;
  think_us?: number;
  fsync_every?: number;
  shared_qd?: number;
  flush_ms?: number;
  flush_bytes?: number;
  /** Flush/fsync the test file at the close of each write pass (engine fsync_at_close; fio end_fsync). Writes only. */
  fsync_at_close?: boolean;
  /** Number of test files for a row (engine file_count; fio nrfiles): the test size is split over this many files and worker i uses file i mod count. Created test files only. */
  file_count?: number;
  engine?: "win32" | "dstorage";
  ds_format?: "uncompressed" | "gpugdeflate" | "cpugdeflate" | "gpuzstd" | "cpuzstd" | "gpugacl" | "cpugacl";
  ds_destination?: "memory" | "gpu";
  ds_staging_mb?: number;
  ds_batch_size?: number;
  ds_queue_capacity?: number;
  ds_cpu_threads?: number;
  ds_sustained?: boolean;
  ds_archive_path?: string;
  ds_submit_threads?: number;
  ds_access_pattern?: "sequential" | "random" | "mixed_game";
  ds_compress_preset?: "raw_assets" | "game_mix" | "high_entropy";
  ds_workload_mode?: "sustained" | "level_load" | "open_world_random" | "sustained_thermal";
  ds_vram_ring_mb?: number;
  ds_validate_spot_chunks?: number;
  repeat?: number;
  error_budget?: number; // failed requests tolerated before the test stops (flagged, never a headline)
  /** Trace replay and recording; the engine refuses a bad combination with a reason. */
  replay_trace?: string;
  replay_scale?: number;
  replay_idle_cap_ms?: number;
  record_trace?: string;
  /**
   * Set on every imported row that names a trace (whatever the imported JSON says), saved with the profile, and cleared
   * only by the user confirming the names or editing one. A run does not start while any row has it. Never sent to the
   * engine.
   */
  trace_pending?: boolean;
}

export interface Profile {
  lane?: string;
  summary?: string;
  sources?: string[];
  caveats?: string[];
  name: string;
  /** Development runs: skip the CPU/disk quiet gate. */
  dev_skip_quiet_gate?: boolean;
  /** The quiet gate's limits and refuse switch; absent = the defaults (warn). */
  quiet_gate?: QuietGateSettings;
  headline_policy?: "median" | "peak";
  /** The reviewer method this profile was taken from (see methodPicker.ts); sent as BenchConfig.method. */
  method?: string;
  /** The method's profile variant (e.g. CDM "nvme"); kept so the picker shows it again after a reload. Not sent. */
  method_profile?: string;
  /** The burst protocol, carried from a method config (a drive map needs it); sent as BenchConfig.burst_protocol. */
  burst_protocol?: boolean;
  /** The burst protocol's numbers the user changed (BenchConfig.burst_settings); a missing one is the engine default. */
  burst_settings?: Partial<BurstSettings>;
  /** The operator's drive map TRIM opt-in, carried from a method config; sent as BenchConfig.drive_map_trim_opt_in. */
  drive_map_trim_opt_in?: boolean;
  /** Drive map: whole-matrix repeats (1 = one pass, the default); sent as BenchConfig.drive_map_repeats when above 1. */
  drive_map_repeats?: number;
  /** Drive map: rotate the cell order between repeats; sent as BenchConfig.drive_map_rotate when on. */
  drive_map_rotate?: boolean;
  size_mb: number;
  secs: number;
  repeat: number;
  gap_ms: number;
  pass_gap_ms?: number;
  warmup?: boolean;
  no_retest?: boolean;
  unbuffered: boolean;
  write_through: boolean;
  pattern: "random" | "zero" | "repeat" | "unique" | "cdm_z";
  affinity?: "auto" | "none" | "round_robin" | "spread_cores" | "l3_local" | "p_first" | "e_first" | "groups";
  affinity_start?: number;
  affinity_list?: number[];
  /** Buffer NUMA placement: "none", "local" (the drive's node) or "node:N". */
  numa?: string;
  large_pages?: boolean;
  separate_buffers?: boolean;
  sync_q1?: boolean;
  /** Sizes the volume's logical sector cannot take unbuffered are skipped and named, not refused; sent as BenchConfig.skip_sub_sector_rows. */
  skip_sub_sector_rows?: boolean;
  /** Front-end only: Sync Q1 was turned on by choosing preadv2, so leaving preadv2 turns it back off. Rust ignores it. */
  sync_q1_auto?: boolean;
  ds_standard_id?: string;
  per_entry_stamp?: boolean;
  seed?: number;
  tuning?: BenchTuning;
  /**
   * Set only by an explicit opt-in to TRIM percent and preallocation mode (both change the test file and, for TRIM, send a
   * TRIM command to the drive). A profile saved before the engine applied them has no opt-in, so those settings are not
   * sent and the run lists them as dropped, exactly as before.
   */
  trim_prealloc_opt_in?: boolean;
  sprandom?: boolean;
  spr_op?: number;
  spr_num_regions?: number;
  spr_cache_mb?: number;
  allow_busy_drive?: boolean;
  /** Read-back data verification (see BenchConfig.verify). Off when missing. */
  verify?: "off" | "on_read" | "write_then_verify";
  /** Payload digest the verify header carries (BenchConfig.verify_algo). CRC32C when missing. */
  verify_algo?: VerifyAlgo;
  /** Share (0 to 100 %) of the memory free at the start the verify map may use; a larger map goes to a file (BenchConfig.verify_ram_pct). 50 when missing. */
  verify_ram_pct?: number;
  /** Fsync limit in seconds (BenchConfig.flush_timeout_s): missing = the 600 s default, 0 = no limit. */
  flush_timeout_s?: number;
  /** A sweep over the first row (the engine takes exactly one base row). */
  sweep?: BenchSweep;
  /** Outside start and stop signals; a name turns them on. */
  start_control?: BenchStartControl;
  /** A SNIA PTS 2.0.2 test: the engine builds every step from the standard and ignores `rows`. */
  pts?: PtsPlan;
  rows: Row[];
}


/** The burst numbers worth sending: finite, non-negative values of known keys only (the engine validates the ranges and
 * fills the rest with its defaults). None set: undefined. */
export function burstSettingsToSend(s: Partial<BurstSettings> | undefined): Partial<BurstSettings> | undefined {
  if (!s) return undefined;
  const out: Partial<BurstSettings> = {};
  for (const k of Object.keys(DEFAULT_BURST_SETTINGS) as (keyof BurstSettings)[]) {
    const v = s[k];
    if (typeof v === "number" && Number.isFinite(v) && v >= 0) out[k] = v;
  }
  return Object.keys(out).length ? out : undefined;
}

export function bsName(b: number): string {
  if (b >= MB && b % MB === 0) return `${b / MB}M`;
  if (b >= KB && b % KB === 0) return `${b / KB}K`;
  return `${b}`;
}

/** "4K", "128k", "1M", "4096", "1MiB" -> bytes (K = 1024, as CrystalDiskMark and fio do). */
export function parseSize(t: string): number | null {
  const m = /^\s*([0-9]*\.?[0-9]+)\s*([kmgt]?)(?:i?b)?\s*$/i.exec(t);
  if (!m) return null;
  const n = parseFloat(m[1]);
  const u = { "": 1, k: KB, m: MB, g: MB * KB, t: MB * MB }[m[2].toLowerCase() as "" | "k" | "m" | "g" | "t"];
  const v = Math.round(n * u);
  return v > 0 ? v : null;
}
export function parseList(t: string): number[] {
  return t
    .split(/[,\s]+/)
    .map((x) => x.trim())
    .filter(Boolean)
    .map((x) => parseSize(x))
    .filter((x): x is number => x != null);
}
export function parseNums(t: string): number[] {
  return t
    .split(/[,\s]+/)
    .map((x) => x.trim())
    .filter(Boolean)
    .map((x) => Number(x))
    .filter((x) => Number.isFinite(x) && x >= 0);
}

export function rowName(r: Row): string {
  if (r.name.trim()) return r.name.trim();
  if (r.step_kind === "sprandom") return `SPRandom pass OP ${Math.round((r.spr_op ?? 0.15) * 100)}%`;
  if (r.step_kind === "trim") return `TRIM ${r.trim_pct ?? 0}%`;
  if (r.step_kind === "idle") return `Idle ${r.delay_s ?? 0} s`;
  if (r.engine === "dstorage") {
    const fmt = r.ds_format ?? "uncompressed";
    const dst = r.ds_destination ?? "gpu";
    const stg = r.ds_staging_mb ?? 128;
    return `DS ${fmt} ${bsName(r.bs)} B${r.ds_batch_size ?? r.qd} ${dst} ${stg}M`;
  }
  const rw = r.read >= 100 ? "read" : r.read <= 0 ? "write" : `${r.read}% read`;
  return `${r.seq ? "SEQ" : "RND"} ${bsName(r.bs)} Q${r.qd}${r.threads > 1 ? ` T${r.threads}` : ""} ${rw}`;
}

// ---------------------------------------------------------------- trace names

/**
 * The first problem with a trace name (replay_trace, record_trace) as a stable code, or null when it is accepted. A trace
 * name is a plain name inside MapIO's trace folder. Same rules as the engine (src-tauri/src/bench/trace_path.rs); both
 * are checked against scripts/checks/trace-path-cases.json. The engine is the enforcement point; this mirrors it so the
 * editor can say why before a run starts.
 */
export function traceNameCode(name: unknown): string | null {
  if (typeof name !== "string" || name === "") return "empty";
  if (name.length > 200) return "too_long";
  if (name.startsWith("/") || name.startsWith("\\")) return "leading_separator";
  if (name.includes(":")) return "colon";
  if (!/^[A-Za-z0-9._\-/\\]+$/.test(name)) return "bad_char";
  for (const seg of name.split(/[/\\]/)) {
    if (seg === "") return "empty_segment";
    if (seg === "." || seg === "..") return "dot_segment";
    if (seg.endsWith(".")) return "trailing_dot";
    if (seg.startsWith("-")) return "leading_dash";
    const stem = seg.split(".")[0].toUpperCase();
    if (/^(CON|PRN|AUX|NUL|CONIN\$|CONOUT\$|COM[0-9]|LPT[0-9])$/.test(stem)) return "reserved";
  }
  return null;
}

const TRACE_NAME_MSG: Record<string, string> = {
  empty: "the trace name is empty",
  too_long: "the trace name is longer than 200 characters",
  leading_separator: "the trace name starts with a slash; give a name inside the trace folder, not a full path",
  colon: "the trace name has a colon; give a name inside the trace folder, not a drive or a full path",
  bad_char: "the trace name may only use letters A-Z, digits, '.', '_', '-' and '/' or '\\' between folder names",
  empty_segment: "the trace name has an empty folder name (two slashes in a row, or a slash at the end)",
  dot_segment: "the trace name may not use '.' or '..' as a folder name",
  trailing_dot: "a name in the trace path ends with '.', which Windows drops",
  leading_dash: "a name in the trace path starts with '-'",
  reserved: "the trace name uses a reserved device name (CON, PRN, AUX, NUL, COM0-9, LPT0-9)",
};

/** The problem with a trace name as a message, or null when it is accepted. */
export function traceNameProblem(name: unknown): string | null {
  const c = traceNameCode(name);
  return c == null ? null : TRACE_NAME_MSG[c] ?? "the trace name is not accepted";
}

/** True when a row names a trace (replay or recording). */
export function hasTrace(r: Partial<Row>): boolean {
  return r.replay_trace != null || r.record_trace != null;
}

/** The row with its imported trace names confirmed by the user. */
export function confirmTraces(r: Row): Row {
  const o = { ...r };
  delete o.trace_pending;
  return o;
}

/** A change to a row's trace fields made by the user: it also confirms the row's trace names. */
export function editTrace(r: Row, patch: Partial<Row>): Row {
  return confirmTraces({ ...r, ...patch });
}

/** Why a row's trace settings stop a run from starting, or null. */
export function rowTraceBlock(r: Row): string | null {
  if (r.trace_pending && hasTrace(r)) return "Trace names came with an imported profile; confirm them (or edit them) before the run.";
  for (const [field, label] of [["replay_trace", "Replay trace"], ["record_trace", "Recording"]] as const) {
    const v = r[field];
    if (v == null) continue;
    const p = traceNameProblem(v);
    if (p) return `${label}: ${p}.`;
  }
  return null;
}

/** Why a profile cannot start because of a trace setting (first row that has one), or null. */
export function traceStartBlock(p: Profile): string | null {
  for (const r of p.rows) {
    const b = rowTraceBlock(r);
    if (b) return `Row "${rowName(r)}": ${b}`;
  }
  return null;
}

/** True for a phase step (sprandom, trim, idle); false for an ordinary workload row. */
export const isStepRow = (r: Row): boolean => r.step_kind != null && r.step_kind !== "workload";

/**
 * A phase step as its own engine TestSpec: only the fields its kind reads (no workload knobs, so the engine's knob checks see
 * nothing it would refuse). Trim opt-in is the row's own; the profile's opt-in never grants a TRIM step.
 */
function stepTest(r: Row): BenchTest {
  const kind = r.step_kind as "sprandom" | "trim" | "idle";
  const t: BenchTest = { name: rowName(r), bs: 0, qd: 1, threads: 1, seq: false, read_pct: kind === "idle" ? 100 : 0, step_kind: kind };
  if (kind === "sprandom") {
    t.spr_op = r.spr_op ?? 0.15;
    t.spr_num_regions = r.spr_num_regions ?? 100;
    t.spr_cache_mb = r.spr_cache_mb ?? 0;
  } else if (kind === "trim") {
    if (r.trim_pct != null) t.trim_pct = r.trim_pct;
    if (r.trim_opt_in === true) t.trim_opt_in = true;
  } else {
    t.delay_s = r.delay_s ?? 0;
  }
  return t;
}

/**
 * Why a phase step cannot run, or null. Mirrors the engine gates so the editor can refuse before Start;
 * the engine still refuses on its own. Workload rows always return null. The SPRandom cache rule is the engine's
 * (offsets.rs SprandomState::new): an error only when cache > region size, so cache equal to the region is accepted.
 */
export function stepRefusal(r: Row, p: Profile): string | null {
  if (!isStepRow(r)) return null;
  const kind = r.step_kind as "sprandom" | "trim" | "idle";
  const n = rowName(r);
  if (r.engine === "dstorage") return `${n}: ${kind} steps run only on the built-in engine, not DirectStorage`;
  if (kind !== "idle" && verifyMode(p.verify)) return `${n}: ${kind} steps cannot run with read-back verify on; turn verify off`;
  if (kind === "idle") {
    const s = r.delay_s ?? 0;
    if (!Number.isInteger(s) || s < 1) return `${n}: idle must be a whole number of seconds, 1 or more`;
    return null;
  }
  if (kind === "sprandom") {
    const op = r.spr_op ?? 0.15;
    if (!(op >= 0.01 && op <= 0.99)) return `${n}: SPRandom OP must be between 0.01 and 0.99`;
    const regions = r.spr_num_regions ?? 100;
    if (!Number.isInteger(regions) || regions < 1 || regions > 4294967295) return `${n}: SPRandom regions must be a whole number of at least 1`;
    const cache = r.spr_cache_mb ?? 0;
    const regionMb = (p.size_mb * (1 + op)) / regions;
    if (cache < 0 || cache > regionMb) return `${n}: SPRandom cache ${cache} MiB is larger than the region size ${regionMb.toFixed(1)} MiB`;
    return null;
  }
  const pct = r.trim_pct ?? 0;
  if (!Number.isInteger(pct) || pct < 1 || pct > 100) return `${n}: TRIM share must be a whole number from 1 to 100 %`;
  if (r.trim_opt_in !== true) return `${n}: TRIM needs this row's TRIM opt-in (tick TRIM opt-in on the row); the profile opt-in does not apply to a TRIM step`;
  return null;
}

export function toTest(r: Row): BenchTest {
  if (isStepRow(r)) return stepTest(r);
  const t: BenchTest = { name: rowName(r), bs: r.bs, qd: Math.max(1, r.qd), threads: Math.max(1, r.threads), seq: r.seq, read_pct: Math.min(100, Math.max(0, r.read)) };
  if (r.streams) t.streams = r.streams;
  if (r.cipher) t.cipher = r.cipher;
  if (r.secs) t.secs = r.secs;
  if (r.ramp) t.ramp = r.ramp;
  if (r.stop === "ops" && r.stopVal) t.min_ops = r.stopVal;
  if (r.stop === "bytes" && r.stopVal) t.min_bytes = r.stopVal * MB;
  if (r.stop === "steady") t.steady = r.stopVal || 10;
  if (r.stop === "steady" && r.steady_metric) t.steady_metric = r.steady_metric;
  // No default cap: a row that names none runs until its own target is met or Stop.
  if (r.stop !== "time" && r.cap) t.cap = r.cap;
  if (r.pre) t.pre = true;
  if (r.delay_s != null) t.delay_s = r.delay_s;
  if (r.flush) t.flush = true;
  if (r.split_bytes) t.split_bytes = true;
  if (r.offset_mb != null) t.offset_mb = r.offset_mb;
  if (r.range_mb != null) t.range_mb = r.range_mb;
  if (r.align != null) t.align = r.align;
  if (r.dist) t.dist = r.dist;
  if (r.no_repeat ?? r.norandommap) t.no_repeat = true;
  if (r.disable_slat === true) t.disable_slat = true;
  if (r.rate_iops != null) t.rate_iops = r.rate_iops;
  if (r.rate_mbps != null) t.rate_mbps = r.rate_mbps;
  if (r.arrival === "poisson" || r.arrival === "fixed") t.arrival = r.arrival;
  if (r.refill_pct != null) t.refill_pct = r.refill_pct;
  if (typeof r.warm_source === "boolean") t.warm_source = r.warm_source;
  if (r.trim_mix_pct != null) t.trim_mix_pct = r.trim_mix_pct;
  if (r.size_mix && r.size_mix.length) t.size_mix = r.size_mix;
  if (r.burst != null) t.burst = r.burst;
  if (r.burst_delay_us != null) t.burst_delay_us = r.burst_delay_us;
  if (r.latency_target_us != null) t.latency_target_us = r.latency_target_us;
  if (r.compress_pct != null) t.compress_pct = r.compress_pct;
  if (r.dedupe_pct != null) t.dedupe_pct = r.dedupe_pct;
  if (r.think_us != null) t.think_us = r.think_us;
  if (r.fsync_every != null) t.fsync_every = r.fsync_every;
  if (r.flush_ms != null) t.flush_ms = r.flush_ms;
  if (r.flush_bytes != null) t.flush_bytes = r.flush_bytes;
  if (r.shared_qd != null) t.shared_qd = r.shared_qd;
  if (r.fsync_at_close === true) t.fsync_at_close = true;
  if (r.file_count != null) t.file_count = r.file_count;
  if (r.engine && r.engine !== "win32") t.engine = r.engine;
  if (r.ds_format) t.ds_format = r.ds_format;
  if (r.ds_destination) t.ds_destination = r.ds_destination;
  if (r.ds_staging_mb != null) t.ds_staging_mb = r.ds_staging_mb;
  if (r.ds_batch_size != null) t.ds_batch_size = r.ds_batch_size;
  if (r.ds_queue_capacity != null) t.ds_queue_capacity = r.ds_queue_capacity;
  if (r.ds_cpu_threads != null) t.ds_cpu_threads = r.ds_cpu_threads;
  if (r.ds_sustained != null) t.ds_sustained = r.ds_sustained;
  if (r.ds_archive_path) t.ds_archive_path = r.ds_archive_path;
  if (r.ds_submit_threads != null) t.ds_submit_threads = r.ds_submit_threads;
  if (r.ds_access_pattern) t.ds_access_pattern = r.ds_access_pattern;
  if (r.ds_compress_preset) t.ds_compress_preset = r.ds_compress_preset;
  if (r.ds_workload_mode) t.ds_workload_mode = r.ds_workload_mode;
  if (r.ds_vram_ring_mb != null) t.ds_vram_ring_mb = r.ds_vram_ring_mb;
  if (r.ds_validate_spot_chunks != null) t.ds_validate_spot_chunks = r.ds_validate_spot_chunks;
  if (r.repeat != null) t.repeat = r.repeat;
  // Trace fields go to the engine only as a string or a finite number (the engine checks the names again).
  if (typeof r.replay_trace === "string" && r.replay_trace) t.replay_trace = r.replay_trace;
  if (fioNum(r.replay_scale) != null) t.replay_scale = r.replay_scale;
  if (fioNum(r.replay_idle_cap_ms) != null) t.replay_idle_cap_ms = r.replay_idle_cap_ms;
  if (typeof r.record_trace === "string" && r.record_trace) t.record_trace = r.record_trace;
  if (r.trim_pct != null) t.trim_pct = r.trim_pct;
  if (r.error_budget) t.error_budget = r.error_budget;
  return t;
}

/** The queue-depth ceiling the editor and the assistant accept (assistantActions: qd 1..4096). */
const MAX_QD = 65536;

/**
 * A sequential row with threads above 1 , or null. `fix` is
 * the same outstanding I/Os on one thread (qd x threads, threads 1), or null when that would pass the queue-depth ceiling.
 * Rows that use threads on purpose are never warned: split-bytes checkpoints, DirectStorage, trace rows and step rows.
 */
export function seqThreadsWarning(r: Row): { text: string; fix: { qd: number; threads: number } | null } | null {
  const threads = r.threads ?? 1;
  if (!r.seq || threads <= 1) return null;
  if (isStepRow(r) || r.split_bytes || r.engine === "dstorage" || r.replay_trace || r.record_trace) return null;
  const qd = Math.max(1, r.qd);
  const oio = qd * threads;
  if (oio > MAX_QD) {
    return { text: `Sequential row: ${threads} threads of queue depth ${qd} give ${oio} outstanding I/Os, over the ${MAX_QD} limit. Sequential rows scale queue depth, not workers: lower the threads by hand.`, fix: null };
  }
  return { text: `Sequential row: ${threads} threads keep ${oio} I/Os in flight. Sequential rows scale queue depth, not workers, so set queue depth ${oio} and threads 1 (the same ${oio} outstanding).`, fix: { qd: oio, threads: 1 } };
}

/**
 * Settings in a profile that the run does not apply, each with the reason. The engine refuses a periodic fsync outside the
 * blocking queue-depth-1 path, so `toConfig` does not send it (profiles saved with it ran before and must keep running).
 * The runner shows this list so the drop is never silent. TRIM percent and preallocation mode are sent only with the profile's
 * explicit opt-in (`trim_prealloc_opt_in`); without it they are listed here, as they were before they were applied.
 */
/**
 * Why the engine refuses this row's TRIM, or null: the same checks as the engine's `check_knobs` (TRIM needs an opt-in;
 * TRIM in the mix needs a blocking QD1 row with writes and no pacing). The system-drive refusal needs the run's drive and
 * is given by the engine when the run starts.
 */
export function trimRefusal(r: Row, p: Profile): string | null {
  const pct = r.trim_pct ?? 0;
  const mix = r.trim_mix_pct ?? 0;
  if (pct <= 0 && mix <= 0) return null;
  if (p.trim_prealloc_opt_in !== true && r.trim_opt_in !== true) return "TRIM needs the TRIM opt-in on this row; without it no TRIM is sent";
  if (pct > 100) return `TRIM share ${pct}% is above 100`;
  if (mix <= 0) return null;
  if (mix >= 100) return `TRIM in the mix ${mix}% would make every turn a trim: the row does no I/O`;
  if (r.read >= 100) return "TRIM in the mix on an all-read row: the test file is opened read-only, so it cannot trim; give the row a write share";
  if (r.rate_iops != null || r.rate_mbps != null || (r.think_us ?? 0) > 0 || r.burst != null) return "TRIM in the mix on a paced, think-time or burst row would count host time in intended-time latency; use an unpaced row";
  if (!p.sync_q1 || r.qd !== 1) return "TRIM in the mix runs on the blocking QD1 path only (queue depth 1 with the profile's sync Q1 switch on)";
  return null;
}

/** The refusal the engine gives a row with a latency target (runner refuses it before any I/O), or null. Shown on the row. */
export function latencyTargetRefusal(r: Row): string | null {
  return r.latency_target_us != null ? `latency target ${r.latency_target_us} us` : null;
}

/** A copy of the row without its latency target, so a saved profile no longer carries the refused key. */
export function clearLatencyTarget(r: Row): Row {
  const next: Row = { ...r };
  delete next.latency_target_us;
  return next;
}

export function droppedKnobs(p: Profile): string[] {
  const out: string[] = [];
  if (p.sprandom && p.rows.some((r) => r.step_kind === "sprandom")) out.push("Profile-level SPRandom is not sent: this profile has SPRandom steps, which run in their place.");
  for (const r of p.rows) {
    if (isStepRow(r)) continue; // phase steps are refused or run as themselves (stepRefusal), never listed as dropped knobs
    const n = rowName(r);
    const optIn = p.trim_prealloc_opt_in === true || r.trim_opt_in === true;
    if ((r.flush || (r.fsync_every ?? 0) > 0) && r.read >= 100) out.push(`${n}: flush / fsync on an all-read row does nothing and the engine refuses it, so it is not sent.`);
    else if ((r.fsync_every ?? 0) > 0 && (!p.sync_q1 || r.qd !== 1)) out.push(`${n}: Fsync N=${r.fsync_every} needs the blocking path (profile option "sync Q1" on, queue depth 1); it is not sent and no periodic fsync is done.`);
    if (!optIn && (r.trim_pct ?? 0) > 0) out.push(`${n}: trim ${r.trim_pct}% is not sent: neither this row nor the profile has the TRIM opt-in (tick TRIM opt-in in the row's knobs), so no TRIM is done and the test file is not trimmed.`);
    if (!optIn && (r.trim_mix_pct ?? 0) > 0) out.push(`${n}: trim in the mix ${r.trim_mix_pct}% is not sent: neither this row nor the profile has the TRIM opt-in (tick TRIM opt-in in the row's knobs), so no TRIM is done and the test file is not trimmed.`);
  }
  if (p.trim_prealloc_opt_in !== true && p.tuning?.prealloc) out.push("Preallocation mode is not sent: this profile has no TRIM / preallocation opt-in, so the test file is sized and filled as before.");
  return out;
}

export function toConfig(p: Profile, drive: string, label: string): BenchConfig {
  const c: BenchConfig = { drive, headline_policy: p.headline_policy ?? "median", size_mb: p.size_mb, secs: p.secs, tests: p.rows.map(r => {
    // Phase steps carry only their own fields; the profile-level TRIM opt-in never applies to them.
    if (isStepRow(r)) return toTest(r);
    const t = toTest(r);
    if (!p.sync_q1 || r.qd !== 1) delete t.fsync_every;
    // The engine refuses a flush or fsync on an all-read test; a saved profile that carries one keeps running without it.
    if (r.read >= 100) { delete t.flush; delete t.fsync_every; delete t.fsync_at_close; }
    // One file is the engine's default: a count of 1 is not sent.
    if ((t.file_count ?? 1) <= 1) delete t.file_count;
    // TRIM is sent with the profile's opt-in or the row's own; preallocation only with the profile's (below).
    const trimOptIn = p.trim_prealloc_opt_in === true || r.trim_opt_in === true;
    if (!trimOptIn) delete t.trim_pct;
    if (!trimOptIn) delete t.trim_mix_pct;
    // The engine refuses a TRIM row without its own opt-in field, so the opt-in is carried onto each TRIM row it covers.
    if (trimOptIn && ((t.trim_pct ?? 0) > 0 || (t.trim_mix_pct ?? 0) > 0)) t.trim_opt_in = true;
    return t;
  }), label, repeat: p.repeat, gap_ms: p.gap_ms, unbuffered: p.unbuffered, write_through: p.write_through, pattern: p.pattern };
  const notApplied = droppedKnobs(p);
  if (notApplied.length) c.not_applied = notApplied;
  if (p.pass_gap_ms != null) c.pass_gap_ms = p.pass_gap_ms;
  if (p.warmup) c.warmup = true;
  if (p.no_retest) c.no_retest = true;
  // "auto" is the engine default (absent = auto); an explicit "none" is sent so the OS places the workers.
  if (p.affinity && p.affinity !== "auto") c.affinity = p.affinity;
  if (p.affinity_start) c.affinity_start = p.affinity_start;
  if (p.affinity_list?.length) c.affinity_list = p.affinity_list;
  if (p.numa && p.numa !== "none") c.numa = p.numa;
  if (p.large_pages) c.large_pages = true;
  if (p.separate_buffers) c.separate_buffers = true;
  if (p.sync_q1) c.sync_q1 = true;
  if (p.skip_sub_sector_rows) c.skip_sub_sector_rows = true;
  if (p.per_entry_stamp) c.per_entry_stamp = true;
  if (p.seed != null) c.seed = p.seed;
  if (p.tuning) {
    // Preallocation mode is sent only with the opt-in; a saved profile without it runs as before.
    if (p.trim_prealloc_opt_in === true) c.tuning = p.tuning;
    else { const { prealloc: _unused, ...effective } = p.tuning; c.tuning = effective; }
  }
  { const vm = verifyMode(p.verify); if (vm) { c.verify = vm; const va = verifyAlgo(p.verify_algo); if (va !== "crc32c") c.verify_algo = va; if (typeof p.verify_ram_pct === "number" && Number.isFinite(p.verify_ram_pct)) c.verify_ram_pct = Math.min(100, Math.max(0, Math.round(p.verify_ram_pct))); } }
  if (typeof p.flush_timeout_s === "number" && Number.isSafeInteger(p.flush_timeout_s) && p.flush_timeout_s >= 0) c.flush_timeout_s = p.flush_timeout_s;
  if (p.method) c.method = p.method;
  // Dropping these here was a drive map from the editor ran 750 cells with no write budget or recovery.
  if (p.burst_protocol) {
    c.burst_protocol = true;
    const bs = burstSettingsToSend(p.burst_settings);
    if (bs) c.burst_settings = bs;
  }
  if (p.drive_map_trim_opt_in) c.drive_map_trim_opt_in = true;
  if (typeof p.drive_map_repeats === "number" && Number.isSafeInteger(p.drive_map_repeats) && p.drive_map_repeats > 1) c.drive_map_repeats = p.drive_map_repeats;
  if (p.drive_map_rotate) c.drive_map_rotate = true;
  if (p.allow_busy_drive) c.allow_busy_drive = true;
  if (p.ds_standard_id) c.ds_standard_id = p.ds_standard_id;
  if (p.pts) c.pts = p.pts;
  if (p.dev_skip_quiet_gate) c.dev_skip_quiet_gate = true;
  c.quiet_gate = { ...DEFAULT_QUIET_GATE, ...(p.quiet_gate ?? {}) };
  // The legacy profile-level SPRandom pass runs only when no SPRandom step exists (the engine runs it once, as a step).
  if (p.sprandom && !p.rows.some((r) => r.step_kind === "sprandom")) {
    c.sprandom = true;
    if (p.spr_op != null) c.spr_op = p.spr_op;
    if (p.spr_num_regions != null) c.spr_num_regions = p.spr_num_regions;
    if (p.spr_cache_mb != null) c.spr_cache_mb = p.spr_cache_mb;
  }
  if (p.sweep) c.sweep = p.sweep;
  if (p.start_control?.name) c.start_control = p.start_control;
  return c;
}

export function estimateSecs(p: Profile): number {
  // A PTS preset's time depends on the drive's capacity and measured rates (ptsEstimate); here only the lower bound
  // without them: five rounds of cells plus the confidence step.
  if (p.pts) return ptsFloorSecs(p.pts);
  const per = p.rows.reduce((a, r) => {
    const wait = r.delay_s ?? 0;
    // Step estimates: an idle step is its pause; a TRIM step is short (a flat allowance); a SPRandom pass writes about
    // size x (1 + OP) at the same rough rate the byte-count rule assumes.
    if (r.step_kind === "idle") return a + (r.delay_s ?? 0);
    if (r.step_kind === "trim") return a + 5;
    if (r.step_kind === "sprandom") return a + ((p.size_mb * (1 + (r.spr_op ?? 0.15))) / 1500) * 4;
    if (r.stop === "ops") return a + wait + Math.max(r.secs ?? p.secs, 60);
    if (r.stop === "steady") return a + wait + 300;
    if (r.stop === "bytes") return a + wait + ((r.stopVal ?? p.size_mb) / 1500) * 4;
    const reps = r.delay_s != null ? 1 : p.repeat;
    return a + wait + ((r.secs ?? p.secs) + (r.ramp ?? 0)) * reps + (reps - 1) * (p.gap_ms / 1000);
  }, 0);
  const once = per + p.rows.length * (p.gap_ms / 1000) + (p.size_mb / 1500) * 2;
  // A drive map repeat runs the whole schedule again (drive_map_repeats; one pass when absent).
  const repeats = p.method === "drive-map" && (p.drive_map_repeats ?? 1) > 1 ? p.drive_map_repeats ?? 1 : 1;
  return once * repeats;
}

const cdmRows = (read: number[]): Row[] => read.flatMap((r) => [row({ seq: true, bs: MB, qd: 8, threads: 1, read: r }), row({ seq: true, bs: 128 * KB, qd: 32, threads: 1, read: r }), row({ seq: false, bs: 4 * KB, qd: 16, threads: 16, read: r }), row({ seq: false, bs: 4 * KB, qd: 1, threads: 1, read: r })]);
const legacyBuiltin: Profile[] = [
  base("Standard SSD Suite (read/write)", cdmRows([100, 0]), { size_mb: 1024, repeat: 3, gap_ms: 1000, headline_policy: "median" }),
  base("Standard SSD Suite (mix 70/30)", cdmRows([70]), { size_mb: 1024, repeat: 3, gap_ms: 1000, headline_policy: "median" }),
  base(
    "Quick check",
    [row({ seq: true, bs: MB, qd: 8, read: 100 }), row({ seq: true, bs: MB, qd: 8, read: 0 }), row({ bs: 4 * KB, qd: 32, read: 100 }), row({ bs: 4 * KB, qd: 1, read: 100 })],
    { secs: 3 },
  ),
  base("4K random queue-depth sweep", sweep(row({ bs: 4 * KB }), [], [1, 4, 16, 64, 256], [], [0, 10, 20, 30, 40, 50, 60, 70, 80, 90, 100]), { size_mb: 1024, secs: 10 }),
  base("128K sequential queue-depth sweep", sweep(row({ seq: true, bs: 128 * KB }), [], [1, 2, 4, 8, 16, 32, 64, 128, 256], [], [0, 50, 100]), { size_mb: 1024, secs: 10 }),
  base("4K random 70/30 (fio parameters)", [row({ bs: 4 * KB, qd: 32, threads: 4, read: 70, secs: 30, ramp: 5 })], { size_mb: 4096 }),
  base(
    "Enterprise: tail latency (five nines)",
    [4, 8].flatMap((k) => [1, 4, 16].flatMap((q) => [100, 0].map((r) => row({ bs: k * KB, qd: q, read: r, secs: 1, stop: "ops" as const, stopVal: 1_000_000 })))),
  ),
  base("Enterprise: steady-state random write", [row({ bs: 4 * KB, qd: 256, read: 0, secs: 60, stop: "steady", stopVal: 10, cap: 1800 })], { size_mb: 4096 }),
  base(
    "Tom's: write-to-read recovery",
    [
      row({ name: "Write burst (4K Q256)", bs: 4 * KB, qd: 256, threads: 1, read: 0, secs: 60, pre: true }),
      row({ name: "4K Q1 read recovery (4 min)", bs: 4 * KB, qd: 1, threads: 1, read: 100, secs: 240, delay_s: 0 }),
    ],
    { size_mb: 4096, gap_ms: 0 },
  ),
  base(
    "Tom's: idle recovery (0s–300s gaps)",
    [
      row({ name: "Precondition write burst", bs: 4 * KB, qd: 256, threads: 1, read: 0, secs: 30, pre: true }),
      ...[0, 5, 15, 60, 300].map((d) => row({ name: `10s burst after ${d}s idle`, bs: 4 * KB, qd: 256, threads: 1, read: 0, secs: 10, delay_s: d })),
    ],
    { size_mb: 4096, gap_ms: 0 },
  ),
  base(
    "Tom's: database patterns",
    [
      row({ name: "DB log write (4K Q1 sync)", bs: 4 * KB, qd: 1, threads: 1, read: 0, secs: 30, flush: true }),
      row({ name: "DB OLTP (8K 70/30 Q16)", bs: 8 * KB, qd: 16, threads: 1, read: 70, secs: 60 }),
      row({ name: "DB table scan (256K seq read)", seq: true, bs: 256 * KB, qd: 8, threads: 1, read: 100, secs: 30 }),
    ],
    { size_mb: 4096 },
  ),
  base(
    "Tom's: AI checkpoint save/restore",
    [
      row({ name: "AI checkpoint save (8 writers)", seq: true, bs: MB, qd: 4, threads: 8, read: 0, secs: 1, stop: "bytes", stopVal: 4096, split_bytes: true, cap: 1800 }),
      row({ name: "AI checkpoint restore (8 readers)", seq: true, bs: MB, qd: 4, threads: 8, read: 100, secs: 1, stop: "bytes", stopVal: 4096, split_bytes: true, cap: 1800 }),
    ],
    { size_mb: 4096 },
  ),
  base("Official: MapIO-DS-v1 (8 GiB Standard)", [
    row({ name: "Level Load · GPU GDeflate (raw_assets ~0.50x)", seq: true, bs: 256 * KB, read: 100, qd: 64, threads: 1, secs: 60, repeat: 3, engine: "dstorage", ds_format: "gpugdeflate", ds_destination: "gpu", ds_staging_mb: 256, ds_vram_ring_mb: 256, ds_batch_size: 64, ds_sustained: true, ds_workload_mode: "level_load", ds_access_pattern: "sequential", ds_compress_preset: "raw_assets", ds_validate_spot_chunks: 16 }),
    row({ name: "Level Load · GPU GDeflate (game_mix ~0.75x)", seq: true, bs: 256 * KB, read: 100, qd: 64, threads: 1, secs: 60, repeat: 3, engine: "dstorage", ds_format: "gpugdeflate", ds_destination: "gpu", ds_staging_mb: 256, ds_vram_ring_mb: 256, ds_batch_size: 64, ds_sustained: true, ds_workload_mode: "level_load", ds_access_pattern: "sequential", ds_compress_preset: "game_mix" }),
    row({ name: "Level Load · Uncompressed (high_entropy ~0.98x)", seq: true, bs: 256 * KB, read: 100, qd: 64, threads: 1, secs: 60, repeat: 3, engine: "dstorage", ds_format: "uncompressed", ds_destination: "gpu", ds_staging_mb: 256, ds_vram_ring_mb: 256, ds_batch_size: 64, ds_sustained: true, ds_workload_mode: "level_load", ds_access_pattern: "sequential", ds_compress_preset: "high_entropy" }),
    row({ name: "Open-World Mixed 64K–4M · GPU GDeflate (game_mix)", seq: false, bs: 256 * KB, read: 100, qd: 64, threads: 1, secs: 15, repeat: 3, engine: "dstorage", ds_format: "gpugdeflate", ds_destination: "gpu", ds_staging_mb: 256, ds_vram_ring_mb: 256, ds_batch_size: 64, ds_sustained: true, ds_workload_mode: "open_world_random", ds_access_pattern: "mixed_game", ds_compress_preset: "game_mix" }),
    row({ name: "Sustained Thermal 60s · GPU GDeflate (game_mix)", seq: true, bs: 256 * KB, read: 100, qd: 64, threads: 1, secs: 60, repeat: 1, engine: "dstorage", ds_format: "gpugdeflate", ds_destination: "gpu", ds_staging_mb: 256, ds_vram_ring_mb: 256, ds_batch_size: 64, ds_sustained: true, ds_workload_mode: "sustained_thermal", ds_access_pattern: "sequential", ds_compress_preset: "game_mix" }),
  ], { size_mb: 8192, secs: 60, repeat: 1, ds_standard_id: "MapIO-DS-v1-8G" }),
  base("Official: MapIO-DS-v1 (32 GiB Enthusiast)", [
    row({ name: "Level Load · GPU GDeflate (raw_assets ~0.50x)", seq: true, bs: 256 * KB, read: 100, qd: 64, threads: 1, secs: 120, repeat: 3, engine: "dstorage", ds_format: "gpugdeflate", ds_destination: "gpu", ds_staging_mb: 256, ds_vram_ring_mb: 256, ds_batch_size: 64, ds_sustained: true, ds_workload_mode: "level_load", ds_access_pattern: "sequential", ds_compress_preset: "raw_assets", ds_validate_spot_chunks: 16 }),
    row({ name: "Level Load · GPU GDeflate (game_mix ~0.75x)", seq: true, bs: 256 * KB, read: 100, qd: 64, threads: 1, secs: 120, repeat: 3, engine: "dstorage", ds_format: "gpugdeflate", ds_destination: "gpu", ds_staging_mb: 256, ds_vram_ring_mb: 256, ds_batch_size: 64, ds_sustained: true, ds_workload_mode: "level_load", ds_access_pattern: "sequential", ds_compress_preset: "game_mix" }),
    row({ name: "Level Load · Uncompressed (high_entropy ~0.98x)", seq: true, bs: 256 * KB, read: 100, qd: 64, threads: 1, secs: 120, repeat: 3, engine: "dstorage", ds_format: "uncompressed", ds_destination: "gpu", ds_staging_mb: 256, ds_vram_ring_mb: 256, ds_batch_size: 64, ds_sustained: true, ds_workload_mode: "level_load", ds_access_pattern: "sequential", ds_compress_preset: "high_entropy" }),
    row({ name: "Open-World Mixed 64K–4M · GPU GDeflate (game_mix)", seq: false, bs: 256 * KB, read: 100, qd: 64, threads: 1, secs: 15, repeat: 3, engine: "dstorage", ds_format: "gpugdeflate", ds_destination: "gpu", ds_staging_mb: 256, ds_vram_ring_mb: 256, ds_batch_size: 64, ds_sustained: true, ds_workload_mode: "open_world_random", ds_access_pattern: "mixed_game", ds_compress_preset: "game_mix" }),
    row({ name: "Sustained Thermal 60s · GPU GDeflate (game_mix)", seq: true, bs: 256 * KB, read: 100, qd: 64, threads: 1, secs: 60, repeat: 1, engine: "dstorage", ds_format: "gpugdeflate", ds_destination: "gpu", ds_staging_mb: 256, ds_vram_ring_mb: 256, ds_batch_size: 64, ds_sustained: true, ds_workload_mode: "sustained_thermal", ds_access_pattern: "sequential", ds_compress_preset: "game_mix" }),
  ], { size_mb: 32768, secs: 60, repeat: 1, ds_standard_id: "MapIO-DS-v1-32G" }),
  base("DS Level Load 8 GiB (Time-to-Load)", [
    row({ name: "Level Load · GPU GDeflate (raw_assets ~0.50x)", seq: true, bs: 256 * KB, read: 100, qd: 64, threads: 1, secs: 60, engine: "dstorage", ds_format: "gpugdeflate", ds_destination: "gpu", ds_staging_mb: 256, ds_vram_ring_mb: 256, ds_batch_size: 64, ds_sustained: true, ds_workload_mode: "level_load", ds_access_pattern: "sequential", ds_compress_preset: "raw_assets" }),
    row({ name: "Level Load · GPU GDeflate (game_mix ~0.75x)", seq: true, bs: 256 * KB, read: 100, qd: 64, threads: 1, secs: 60, engine: "dstorage", ds_format: "gpugdeflate", ds_destination: "gpu", ds_staging_mb: 256, ds_vram_ring_mb: 256, ds_batch_size: 64, ds_sustained: true, ds_workload_mode: "level_load", ds_access_pattern: "sequential", ds_compress_preset: "game_mix" }),
    row({ name: "Level Load · GPU Zstd (game_mix ~0.75x)", seq: true, bs: 256 * KB, read: 100, qd: 64, threads: 1, secs: 60, engine: "dstorage", ds_format: "gpuzstd", ds_destination: "gpu", ds_staging_mb: 256, ds_vram_ring_mb: 256, ds_batch_size: 64, ds_sustained: true, ds_workload_mode: "level_load", ds_access_pattern: "sequential", ds_compress_preset: "game_mix" }),
    row({ name: "Level Load · Uncompressed (high_entropy ~0.98x)", seq: true, bs: 256 * KB, read: 100, qd: 64, threads: 1, secs: 60, engine: "dstorage", ds_format: "uncompressed", ds_destination: "gpu", ds_staging_mb: 256, ds_vram_ring_mb: 256, ds_batch_size: 64, ds_sustained: true, ds_workload_mode: "level_load", ds_access_pattern: "sequential", ds_compress_preset: "high_entropy" }),
  ], { size_mb: 8192, secs: 60 }),
  base("DS Open-World Random Streaming (64K–4M, 8 GiB)", [
    row({ name: "Open-World Mixed 64K–4M · GPU GDeflate (game_mix)", seq: false, bs: 256 * KB, read: 100, qd: 64, threads: 1, secs: 15, engine: "dstorage", ds_format: "gpugdeflate", ds_destination: "gpu", ds_staging_mb: 256, ds_vram_ring_mb: 256, ds_batch_size: 64, ds_sustained: true, ds_workload_mode: "open_world_random", ds_access_pattern: "mixed_game", ds_compress_preset: "game_mix" }),
    row({ name: "Open-World Mixed 64K–4M · GPU Zstd (game_mix)", seq: false, bs: 256 * KB, read: 100, qd: 64, threads: 1, secs: 15, engine: "dstorage", ds_format: "gpuzstd", ds_destination: "gpu", ds_staging_mb: 256, ds_vram_ring_mb: 256, ds_batch_size: 64, ds_sustained: true, ds_workload_mode: "open_world_random", ds_access_pattern: "mixed_game", ds_compress_preset: "game_mix" }),
  ], { size_mb: 8192, secs: 15 }),
  base("DS Sustained Thermal 60 s (8 GiB)", [
    row({ name: "Sustained Thermal 60s · GPU GDeflate (game_mix)", seq: true, bs: 256 * KB, read: 100, qd: 64, threads: 1, secs: 60, engine: "dstorage", ds_format: "gpugdeflate", ds_destination: "gpu", ds_staging_mb: 256, ds_vram_ring_mb: 256, ds_batch_size: 64, ds_sustained: true, ds_workload_mode: "sustained_thermal", ds_access_pattern: "sequential", ds_compress_preset: "game_mix" }),
    row({ name: "Sustained Thermal 60s · Uncompressed", seq: true, bs: 256 * KB, read: 100, qd: 64, threads: 1, secs: 60, engine: "dstorage", ds_format: "uncompressed", ds_destination: "gpu", ds_staging_mb: 256, ds_vram_ring_mb: 256, ds_batch_size: 64, ds_sustained: true, ds_workload_mode: "sustained_thermal", ds_access_pattern: "sequential" }),
  ], { size_mb: 8192, secs: 60 }),
  base("DS vs Win32 & Codec Shootout (8 GiB, same request size & backlog)", [
    row({ name: "Win32 IOCP 64K (backlog 32)", seq: true, bs: 64 * KB, read: 100, qd: 32, threads: 1, engine: "win32" }),
    row({ name: "DS Uncompressed 64K (backlog 32)", seq: true, bs: 64 * KB, read: 100, qd: 32, threads: 1, engine: "dstorage", ds_format: "uncompressed", ds_destination: "memory", ds_staging_mb: 128, ds_batch_size: 32, ds_sustained: true, ds_access_pattern: "sequential" }),
    row({ name: "Win32 IOCP 256K (backlog 32)", seq: true, bs: 256 * KB, read: 100, qd: 32, threads: 1, engine: "win32" }),
    row({ name: "DS Uncompressed 256K (backlog 32)", seq: true, bs: 256 * KB, read: 100, qd: 32, threads: 1, engine: "dstorage", ds_format: "uncompressed", ds_destination: "memory", ds_staging_mb: 128, ds_batch_size: 32, ds_sustained: true, ds_access_pattern: "sequential" }),
    row({ name: "Win32 IOCP 1M (backlog 16)", seq: true, bs: MB, read: 100, qd: 16, threads: 1, engine: "win32" }),
    row({ name: "DS Uncompressed 1M (backlog 16)", seq: true, bs: MB, read: 100, qd: 16, threads: 1, engine: "dstorage", ds_format: "uncompressed", ds_destination: "memory", ds_staging_mb: 128, ds_batch_size: 16, ds_sustained: true, ds_access_pattern: "sequential" }),
    row({ name: "DS GPU GDeflate 256K (game_mix)", seq: true, bs: 256 * KB, read: 100, qd: 64, threads: 1, engine: "dstorage", ds_format: "gpugdeflate", ds_destination: "gpu", ds_staging_mb: 256, ds_vram_ring_mb: 256, ds_batch_size: 64, ds_sustained: true, ds_compress_preset: "game_mix" }),
    row({ name: "DS CPU GDeflate 256K (game_mix)", seq: true, bs: 256 * KB, read: 100, qd: 64, threads: 1, engine: "dstorage", ds_format: "cpugdeflate", ds_destination: "gpu", ds_staging_mb: 256, ds_vram_ring_mb: 256, ds_batch_size: 64, ds_sustained: true, ds_compress_preset: "game_mix" }),
    row({ name: "DS GPU Zstd 256K (game_mix)", seq: true, bs: 256 * KB, read: 100, qd: 64, threads: 1, engine: "dstorage", ds_format: "gpuzstd", ds_destination: "gpu", ds_staging_mb: 256, ds_vram_ring_mb: 256, ds_batch_size: 64, ds_sustained: true, ds_compress_preset: "game_mix" }),
    row({ name: "DS CPU Zstd 256K (game_mix)", seq: true, bs: 256 * KB, read: 100, qd: 64, threads: 1, engine: "dstorage", ds_format: "cpuzstd", ds_destination: "gpu", ds_staging_mb: 256, ds_vram_ring_mb: 256, ds_batch_size: 64, ds_sustained: true, ds_compress_preset: "game_mix" }),
  ], { size_mb: 8192, secs: 10 }),
  base("Empty (build your own)", []),
];
export const BUILTIN: Profile[] = [
  ...CatalogBuiltin,
  ...legacyBuiltin.filter((p) => p.ds_standard_id || p.rows.some((r) => r.engine === "dstorage")).filter((p) => !CatalogBuiltin.some((catalog) => catalog.name === p.name)),
];
export { row, rid, sweep, base, BENCHMARKS, LANES };

// ---------------------------------------------------------------- fio

const fioSize = (t: string): number | null => parseSize(t.replace(/\s/g, ""));
const fioTime = (t: string): number => {
  const m = /^([0-9.]+)\s*([smh]?)/i.exec(t.trim());
  if (!m) return 0;
  return parseFloat(m[1]) * ({ "": 1, s: 1, m: 60, h: 3600 }[m[2].toLowerCase() as "" | "s" | "m" | "h"] ?? 1);
};

/** Reads a fio job file. Supports rw, rwmixread, bs, iodepth, numjobs, runtime, ramp_time, size, direct and name. */
export function importFio(text: string): Profile | null {
  const jobs: Record<string, string>[] = [];
  const glob: Record<string, string> = {};
  let cur: Record<string, string> | null = null;
  let isGlobal: boolean;
  for (const raw of text.split(/\r?\n/)) {
    const line = raw.replace(/[;#].*$/, "").trim();
    if (!line) continue;
    const h = /^\[(.+)\]$/.exec(line);
    if (h) {
      isGlobal = h[1].toLowerCase() === "global";
      cur = isGlobal ? glob : { name: h[1] };
      if (!isGlobal) jobs.push(cur);
      continue;
    }
    const kv = /^([^=\s]+)(?:\s*=\s*(.*))?$/.exec(line);
    if (kv && cur) cur[kv[1].toLowerCase()] = (kv[2] ?? "1").trim();
  }
  if (!jobs.length) return null;
  let size_mb = glob.size ? Math.max(64, Math.round((fioSize(glob.size) ?? 1024 * MB) / MB)) : 1024;
  let secs = glob.runtime ? fioTime(glob.runtime) || 10 : 10;
  let unbuffered = glob.direct ? glob.direct !== "0" : true;
  const rows = jobs.map((j) => {
    const o = { ...glob, ...j };
    const rw = (o.rw ?? o.readwrite ?? "read").toLowerCase();
    const seq = !rw.startsWith("rand");
    const parsedMix = Number(o.rwmixread);
    const read = rw.endsWith("write") && !rw.includes("rw") ? 0 : rw.endsWith("read") ? 100 : Number.isFinite(parsedMix) ? Math.max(0, Math.min(100, parsedMix)) : 50;
    if (!glob.size && o.size) size_mb = Math.max(64, Math.round((fioSize(o.size) ?? size_mb * MB) / MB));
    if (!glob.direct && o.direct) unbuffered = o.direct !== "0";
    if (!glob.runtime && o.runtime) secs = fioTime(o.runtime) || secs;
    return row({
      name: j.name && j.name !== "job" ? j.name : "",
      seq,
      bs: fioSize((o.bs ?? o.blocksize ?? "4k").split(",")[0]) ?? 4 * KB,
      read,
      qd: Number(o.iodepth ?? 1) || 1,
      threads: Number(o.numjobs ?? 1) || 1,
      // fio tracks offsets unless norandommap is set; MapIO's repeating default is fio's norandommap=1, so a job
      // without it is MapIO's no-repeat map (its `no_repeat` field).
      ...(!seq && !/^(1|true|yes|on)$/i.test(o.norandommap ?? "0") ? { no_repeat: true } : {}),
      // end_fsync syncs each write stage (MapIO fsync_at_close); nrfiles is the file count.
      ...(/^(1|true|yes|on)$/i.test(o.end_fsync ?? "0") && read < 100 ? { fsync_at_close: true } : {}),
      ...(Number(o.nrfiles) > 1 ? { file_count: Math.round(Number(o.nrfiles)) } : {}),
      secs: o.runtime ? fioTime(o.runtime) : undefined,
      ramp: o.ramp_time ? fioTime(o.ramp_time) : undefined,
    });
  });
  return base("Imported fio job", rows, { size_mb, secs, unbuffered });
}

export type FioOs = "windows" | "linux" | "macos";

/** The OS the app runs on, for the fio engine name; null when the platform string says nothing useful. */
export function currentFioOs(): FioOs | null {
  const nav = typeof navigator === "undefined" ? "" : `${navigator.platform ?? ""} ${navigator.userAgent ?? ""}`;
  if (/darwin|mac/i.test(nav)) return "macos";
  if (/win/i.test(nav)) return "windows";
  if (/linux|x11|cros/i.test(nav)) return "linux";
  return null;
}

/** Engines the wizard can pick as MapIO's own engines. libaio and preadv2 are Linux only. */
export type NativeEngine = "native" | "ioring" | "passthrough" | "libaio" | "preadv2";

/** Short limits per Linux-only engine. Mirrors the refusals in src-tauri/src/bench/io_knobs.rs (read only). */
export const ENGINE_LIMITS: Record<"libaio" | "preadv2", string> = {
  libaio: "Linux only. Needs queue depth 2 or more and unbuffered (direct) I/O. Sync Q1, registered buffers and io_uring polling are refused with it.",
  preadv2: "Linux only. Blocking path at queue depth 1; choosing it turns Sync Q1 on. RWF hipri, dsync and nowait are optional; nowait needs unbuffered I/O.",
};

/** The MapIO engine a profile uses; anything unrecognised (including the legacy "default") reads as native. */
export function nativeEngineKey(engine: string | undefined): NativeEngine {
  const e = (engine || "native").toLowerCase();
  if (e === "ioring" || e === "passthrough" || e === "libaio" || e === "preadv2") return e;
  return "native";
}

/**
 * The tuning to store when the engine changes. Leaving preadv2 clears its RWF flags: io_knobs.rs refuses them
 * on every other engine ("The RWF flags ... belong to Engine = preadv2").
 */
export function engineTuningPatch(tuning: Profile["tuning"], engine: NativeEngine): NonNullable<Profile["tuning"]> {
  const next = { ...(tuning ?? {}), engine };
  if (engine === "preadv2") return next;
  // Taken out, not set to undefined: a key without a value still counts as an unknown setting, and the profile could not run.
  delete next.rwf_hipri;
  delete next.rwf_dsync;
  delete next.rwf_nowait;
  return next;
}

/**
 * The profile to store when the engine changes: engineTuningPatch for the tuning, and Sync Q1 turned on when the
 * engine becomes preadv2, because io_knobs.rs refuses preadv2 off the blocking QD1 path ("Engine = preadv2 is the
 * blocking path ... Set queue depth 1 (with the blocking QD1 path on)"). Leaving preadv2 turns it back off only when
 * preadv2 turned it on.
 */
export function engineProfilePatch(profile: Profile, engine: NativeEngine): Profile {
  const next: Profile = { ...profile, tuning: engineTuningPatch(profile.tuning, engine) };
  if (engine === "preadv2") {
    if (!profile.sync_q1) { next.sync_q1 = true; next.sync_q1_auto = true; }
    return next;
  }
  // Leaving preadv2 undoes only what choosing it did: a Sync Q1 the user set stays on, and native QD1 rows do not
  // silently move to the blocking path because preadv2 was tried once.
  if (profile.sync_q1_auto) next.sync_q1 = false;
  delete next.sync_q1_auto;
  return next;
}

/**
 * The MapIO engine cards to show. libaio and preadv2 appear on Linux only; on other systems they still appear
 * when the profile already selects one, so that card is shown as selected instead of silently showing native.
 */
export function nativeEngineCards(os: FioOs | null, selected: string): NativeEngine[] {
  const linuxOnly: NativeEngine[] = ["libaio", "preadv2"];
  return [
    "native",
    "ioring",
    "passthrough",
    ...linuxOnly.filter((e) => os === "linux" || selected === e),
  ] as NativeEngine[];
}

/** One line of text for a job file: line breaks removed, so a value can never start a new key. */
/** The read-back verification mode, only if it is one MapIO knows; anything else (a crafted import) is off. */
export const verifyMode = (v: unknown): "on_read" | "write_then_verify" | undefined =>
  v === "on_read" || v === "write_then_verify" ? v : undefined;
export type VerifyAlgo = "crc32c" | "xxhash64" | "sha256";
/** The verify digest; anything unknown is CRC32C (the engine default). */
export const verifyAlgo = (v: unknown): VerifyAlgo => (v === "xxhash64" || v === "sha256" ? v : "crc32c");
/** fio's verify= name for each MapIO digest. */
export const FIO_VERIFY: Record<VerifyAlgo, string> = { crc32c: "crc32c", xxhash64: "xxhash", sha256: "sha256" };

const fioText = (v: unknown): string => String(v ?? "").trim().replace(/\s+/g, " ");
/** A finite number, or null: a saved or imported profile can hold any JSON in a numeric field. */
const fioNum = (v: unknown): number | null => (typeof v === "number" && Number.isFinite(v) ? v : null);
/** The sweep kinds MapIO knows; any other text from a crafted profile is written as "unknown". */
const FIO_SWEEP_KINDS = new Set<string>(["range", "list", "rate_curve", "latency_search", "fullness"]);
/** The parameter range each non-uniform distribution takes in the run (offsets.rs check_dist). */
const FIO_DIST_RANGE = new Map<string, [number, number]>([["zipf", [0.01, 10]], ["pareto", [0.1, 10]], ["normal", [0.01, 1]]]);
/** Plain decimal only (digits with at most one point), the syntax the run reads. */
const PLAIN_DECIMAL = /^(\d+\.?\d*|\.\d+)$/;

/**
 * The distribution as fio's random_distribution value, when the run accepts it: zipf:<theta> (0.01 to 10),
 * pareto:<h> (0.1 to 10) or normal:<sigma> (0.01 to 1). Anything else (uniform, a missing or out-of-range value,
 * exponent notation, a sign) is null, because the run refuses it or does nothing with it.
 */
export function fioDistValue(raw: unknown): string | null {
  if (typeof raw !== "string") return null;
  const t = raw.trim();
  const i = t.indexOf(":");
  if (i < 0) return null;
  const kind = t.slice(0, i).trim().toLowerCase();
  const arg = t.slice(i + 1).trim();
  if (kind === "zoned" && arg.includes(":")) {
    // fio's multi-zone form (offsets.rs parse_zones): 2 to 8 <access>/<space> pairs of 1 to 99, each column adding up to 100.
    const zones = arg.split(":").map((z) => /^(\d{1,2})\/(\d{1,2})$/.exec(z.trim()));
    if (zones.length < 2 || zones.length > 8 || zones.some((m) => !m)) return null;
    const pairs = zones.map((m) => [Number(m![1]), Number(m![2])]);
    if (pairs.some(([a, s]) => a < 1 || a > 99 || s < 1 || s > 99)) return null;
    const sum = (i: number) => pairs.reduce((t, p) => t + p[i], 0);
    return sum(0) === 100 && sum(1) === 100 ? `zoned:${pairs.map(([a, s]) => `${a}/${s}`).join(":")}` : null;
  }
  if (kind === "zoned") {
    const m = /^(\d{1,2})\/(\d{1,2})$/.exec(arg);
    if (!m) return null;
    const hot = Number(m[1]);
    const zone = Number(m[2]);
    return hot >= 1 && hot <= 99 && zone >= 1 && zone <= 99 ? `zoned:${hot}/${zone}` : null;
  }
  const range = FIO_DIST_RANGE.get(kind);
  if (!range || !PLAIN_DECIMAL.test(arg)) return null;
  const v = Number(arg);
  return v >= range[0] && v <= range[1] ? `${kind}:${arg}` : null;
}

/** A file name for the exported job that suits `os`: a path on the drive on Windows, in the directory elsewhere. */
export function fioDefaultPath(drive: string, os: FioOs | null): string {
  const d = (drive || "").trim();
  if (os === "windows" || os === null) return `${d || "X:"}\\fio-test.bin`;
  if (!d.startsWith("/")) return "/tmp/fio-test.bin";
  return `${d.replace(/\/+$/, "")}/fio-test.bin`;
}

const FIO_ENGINE: Record<FioOs, string> = { windows: "windowsaio", linux: "io_uring", macos: "posixaio" };

/** fio's steadystate= criterion for each MapIO steady metric (build list 17); null where fio has none (p99 latency). */
const FIO_STEADY: Record<string, string | null> = { mbps: "bw_slope", iops: "iops_slope", lat_mean: "lat_slope", lat_p99: null };

/** One line naming the passthrough route a result ran on, or "" for every other engine. */
export function passthroughEngineLine(engine: string | null | undefined): string {
  if (!engine) return "";
  const lookaside = engine.startsWith("lookaside+") ? "; lookaside loop" : "";
  const base = engine.replace(/^lookaside\+/, "");
  if (base === "io_uring_cmd") return `Engine: NVMe passthrough (io_uring_cmd, Linux${lookaside})`;
  if (base === "scsi_passthrough") return `Engine: NVMe passthrough (SCSI READ(16)/WRITE(16) through StorNVMe, Windows${lookaside})`;
  return "";
}

/**
 * The same tests as a fio job file, for cross-checking with fio itself. The engine is the one MapIO uses on `os`
 * (windowsaio / io_uring / posixaio; an unknown OS throws, never leaves fio to pick a synchronous engine). Never writes
 * `refill_buffers` (it made fio about 23% slower than MapIO in the parity runs, and MapIO does not refill).
 * Offsets: MapIO's default random offsets repeat, which is fio's `norandommap=1`; MapIO's `norandommap` (a no-repeat
 * map) is fio's default tracking, so it writes no key. Per-job fio rates are MapIO's totals divided by the thread count.
 * `latency_target_us` is not exported: fio's `latency_target` changes the queue depth, MapIO's only flags the run.
 */
export function exportFio(p: Profile, filename: string, os: FioOs | null = currentFioOs()): string {
  if (p.rows.some(r => r.cipher)) throw new Error("Encryption transforms are native only. Save a MapIO JSON profile.");
  if (p.rows.some(r => r.shared_qd || r.flush_ms || r.flush_bytes)) throw new Error("Shared queue depth and periodic byte/time flushes require the native engine. Save as JSON.");
  if (p.rows.some(r => r.streams || r.dist === "paired-copy" || /^(shuffle|chunk|sequential):/.test(r.dist ?? ""))) throw new Error("Concurrent streams and locality patterns require MapIO. Save as profile JSON.");
  // fio's default engine is psync on Linux: it ignores iodepth, so a missing engine would run every row at QD1 silently.
  if (!os) throw new Error("Cannot export a fio job: unknown OS, so the ioengine (windowsaio, io_uring or posixaio) cannot be named and fio would run at queue depth 1.");
  const lines = ["; Exported by MapIO. Random offsets: MapIO's default repeats (fio norandommap=1); its no-repeat map is fio's default."];
  if (p.pattern === "unique" || p.pattern === "repeat" || p.pattern === "cdm_z") lines.push(`; Data pattern "${p.pattern}" has no fio equivalent: this job uses fio's default random buffers.`);
  if ((fioNum(p.repeat) ?? 1) > 1) lines.push(`; MapIO runs each row ${fioNum(p.repeat)} times (pass count; headline = median or fastest pass). This job runs each row once: repeat it and compare the same statistic.`);
  const affinity = p.affinity ?? "auto";
  if (affinity === "auto") lines.push("; MapIO keeps a row's workers in one L3 cache domain when the CPU has several and they fit (affinity auto); this job does not pin: add cpus_allowed to match on such a CPU.");
  else if (affinity !== "none") lines.push(`; MapIO pins workers (affinity ${fioText(affinity)}); this job does not: add cpus_allowed / cpus_allowed_policy to match.`);
  // Buffer placement. fio's numa_mem_policy (bind:N) is Linux-only: on Windows it is a comment. `local` resolves to a node at
  // run time (the drive's node), so no fio policy is written for it. Large pages: fio's huge-page memory modes need a
  // hugetlbfs file or SysV shared memory, not anonymous MAP_HUGETLB memory, so no equivalent line is written. Separation
  // (DiskSpd -bs) has no fio equivalent.
  const numaText = p.numa && p.numa !== "none" ? fioText(p.numa) : "";
  const nodeMatch = /^node:(\d+)$/.exec(numaText);
  const bufferGlobal: string[] = [];
  if (nodeMatch && os !== "windows") bufferGlobal.push(`numa_mem_policy=bind:${nodeMatch[1]}`);
  else if (numaText === "local") lines.push("; MapIO numa=local: buffers go on the drive's NUMA node (resolved at run time); fio has no such policy, so none is written.");
  else if (nodeMatch) lines.push(`; MapIO numa=${numaText}: fio's numa_mem_policy is Linux-only; not written on Windows.`);
  if (p.large_pages) lines.push("; MapIO large_pages: not written; fio's huge-page memory modes need hugetlbfs or SysV shared memory, not the anonymous MAP_HUGETLB MapIO uses.");
  if (p.separate_buffers) lines.push("; MapIO separate_buffers (DiskSpd -bs): not written; fio has no buffer-separation option.");
  lines.push("; group_reporting merges the jobs of a row: for a per-job Little's-law check, run fio with --output-format=json+ and read each job.");
  // Item 24 and item 23 have no fio equivalent to export: the job says so, so nobody reads them as set.
  if (p.start_control?.name) lines.push("; MapIO waits at an outside start signal (and honors a stop signal); fio starts at once. No fio equivalent.");
  if (p.rows.some((r) => (r.error_budget ?? 0) > 0)) lines.push("; MapIO's error budget counts failed requests up to a number, then stops; fio's continue_on_error has no count, so it is not set here.");
  // The passthrough engine (MapIO Tuning engine = passthrough) is fio's io_uring_cmd with cmd_type=nvme on Linux. Windows
  // fio has no NVMe passthrough engine, so that job stays on windowsaio and says it is a different path.
  const passthrough = p.tuning?.engine === "passthrough";
  const ptLinux = passthrough && os === "linux";
  if (ptLinux) lines.push("; MapIO ran the NVMe passthrough engine: filename must be the target namespace's generic character device, /dev/ngXnY (not /dev/nvmeXnY).");
  else if (passthrough) lines.push(`; MapIO ran the NVMe passthrough engine (${os === "windows" ? "SCSI READ(16)/WRITE(16) through StorNVMe" : "not available on this OS"}); fio has no ${os === "windows" ? "Windows" : "macOS"} NVMe passthrough engine, so this job uses ${FIO_ENGINE[os]} on the raw disk and is a different path. Compare with the Linux export (ioengine=io_uring_cmd, cmd_type=nvme).`);
  // Linux native AIO (MapIO engine libaio) is fio's libaio; preadv2 is fio's pvsync2 (blocking, queue depth 1). Both are
  // Linux only (io_knobs.rs refuses them elsewhere), so off Linux the job keeps the OS engine and says it is a different path.
  const tuneEngine = p.tuning?.engine;
  const linuxAio = os === "linux" && tuneEngine === "libaio" ? "libaio" : null;
  const linuxPreadv2 = os === "linux" && tuneEngine === "preadv2" ? "pvsync2" : null;
  if ((tuneEngine === "libaio" || tuneEngine === "preadv2") && os !== "linux") lines.push(`; MapIO ran the ${tuneEngine} engine, which is Linux only: this job uses ${FIO_ENGINE[os]} and is a different path.`);
  const fioEngine = ptLinux ? "io_uring_cmd" : (linuxAio ?? linuxPreadv2 ?? FIO_ENGINE[os]);
  lines.push("[global]", `ioengine=${fioEngine}`);
  if (ptLinux) lines.push("cmd_type=nvme");
  if (p.sweep?.kind === "latency_search") {
    // Both search for the highest queue depth whose percentile meets the target; fio's documentation does not give its
    // schedule, so the goal is shared and the schedules are not shown to match. The window is the row's seconds in us.
    lines.push("; The same goal as MapIO's latency search (the highest queue depth whose percentile meets the target); the schedules differ, so the results are not comparable until both are run.");
    // A crafted profile can hold any JSON here: only finite numbers are written, so no value can add a job line.
    const target = fioNum(p.sweep.target_us);
    const pct = fioNum(p.sweep.percentile);
    if (target != null && pct != null) lines.push(`latency_target=${Math.round(target)}`, `latency_percentile=${pct}`, `latency_window=${(fioNum(p.secs) ?? 10) * 1000000}`);
    else lines.push("; MapIO latency search: its target or percentile is not a number, so no fio latency lines are written.");
  } else if (p.sweep) {
    const kind = typeof p.sweep.kind === "string" && FIO_SWEEP_KINDS.has(p.sweep.kind) ? p.sweep.kind : "unknown";
    lines.push(`; MapIO sweep (${kind}): fio has no sweep inside one job; run one job per value.`);
  }
  if (!ptLinux) lines.push(`direct=${p.unbuffered ? 1 : 0}`);
  lines.push(`size=${fioNum(p.size_mb) ?? 1024}m`, `filename=${fioText(filename).replace(/:/g, "\\:")}`, "thread", "time_based", "group_reporting", "randrepeat=0", `runtime=${fioNum(p.secs) ?? 10}`, ...bufferGlobal);
  // MapIO's write-through (FILE_FLAG_WRITE_THROUGH on Windows) is fio's sync=1 (O_SYNC for most engines).
  // fio documents sync=1 as O_SYNC; MapIO opens with O_DSYNC on Linux, which is sync=dsync. The passthrough engine sends
  // no FUA and refuses write-through on writing rows, so its job has no sync key.
  if (p.write_through && !ptLinux) lines.push(os === "linux" ? "sync=dsync" : "sync=1");
  if (p.pattern === "zero") lines.push("zero_buffers=1");
  if (verifyMode(p.verify)) lines.push(`; MapIO verifies its own data headers (${verifyAlgo(p.verify_algo)}, offset, generation). fio's verify=${FIO_VERIFY[verifyAlgo(p.verify_algo)]} is the nearest equivalent: it is set on the write rows below. Read rows get a comment, not a line.`);
  lines.push("");
  // Profile JSON can be imported from anywhere: every value is a finite number or one line of text, so a field can
  // never add a key of its own (exec_prerun and the like) to the job file the user then runs.
  for (const r of p.rows) {
    // fio has no job for a phase step: each one is written as a comment so the job file never runs a different test silently.
    if (isStepRow(r)) {
      lines.push(`; MapIO ${r.step_kind} step "${fioText(rowName(r)).replace(/[[\]]/g, "")}" has no fio job equivalent here: not exported.`);
      continue;
    }
    const rw = r.seq ?(r.read >= 100 ? "read" : r.read <= 0 ? "write" : "rw") : r.read >= 100 ? "randread" : r.read <= 0 ? "randwrite" : "randrw";
    const threads = Math.max(1, fioNum(r.threads) ?? 1);
    const num = (key: string, v: unknown, f: (n: number) => string = String) => {
      const n = fioNum(v);
      if (n != null && n > 0) lines.push(`${key}=${f(n)}`);
    };
    lines.push(`[${fioText(rowName(r)).replace(/[[\]]/g, "")}]`, "stonewall", `rw=${rw}`, `bs=${fioText(bsName(fioNum(r.bs) ?? 4096)).toLowerCase()}`, `iodepth=${fioNum(r.qd) ?? 1}`, `numjobs=${threads}`);
    if (rw === "rw" || rw === "randrw") lines.push(`rwmixread=${fioNum(r.read) ?? 50}`);
    if (!r.seq && !(r.no_repeat ?? r.norandommap)) lines.push("norandommap=1");
    if (r.disable_slat === true) lines.push("disable_slat=1");
    const qdN = Math.max(1, fioNum(r.qd) ?? 1);
    const name = fioText(rowName(r)).replace(/[[\]]/g, "");
    if (r.stop === "steady") {
      // fio ends a job when its steadystate criterion is met, the same kind of stop MapIO makes; the criteria differ.
      const metric = typeof r.steady_metric === "string" && Object.hasOwn(FIO_STEADY, r.steady_metric) ? r.steady_metric : "mbps";
      const crit = FIO_STEADY[metric];
      const rounds = (fioNum(r.stopVal) ?? 0) > 0 ? fioNum(r.stopVal)! : 10;
      // fio's steadystate_duration defaults to 0, which disables detection, so the window is written too: MapIO's
      // window is its last five rounds, each stopVal seconds long.
      const window = 5 * rounds;
      if (crit) lines.push(`steadystate=${crit}:1%`, `steadystate_duration=${window}s`, `; Row "${name}": MapIO judges ${metric} over ${rounds} s rounds (last five: range 2%, trend 1%). fio runs it time-based (runtime is its cap) and steadystate= ends it when the ${crit} trend holds over a ${window} s window (steadystate_duration): compare the time each settles, not the figures.`);
      else lines.push(`; Row "${name}": MapIO judges p99 latency; fio's steadystate= has no tail-latency criterion (it judges mean latency), so this job runs its time limit.`);
    } else if (r.stop && r.stop !== "time") lines.push(`; Row "${name}": MapIO stops on ${r.stop === "ops" ? "an operation count" : "a byte count"}; fio runs it as a plain time-based row (runtime), which is a different test.`);
    const cpct = fioNum(r.compress_pct);
    if ((cpct != null && cpct !== 100) || (fioNum(r.dedupe_pct) ?? 0) > 0) lines.push(`; Row "${name}": buffer_compress_percentage / dedupe_percentage make fio refill_buffers on every write, a CPU cost MapIO does not pay (about 23% in the parity runs).`);
    const capped = (fioNum(r.rate_iops) ?? 0) > 0 || (fioNum(r.rate_mbps) ?? 0) > 0;
    if (capped && (rw === "rw" || rw === "randrw")) lines.push(`; Row "${name}": fio applies the rate to reads and writes separately; MapIO caps the total. fio can exceed MapIO's rate on this mixed row.`);
    const thinks = (fioNum(r.think_us) ?? 0) > 0;
    if (thinks) lines.push(`; Row "${name}": MapIO's think time is per request slot and keeps the queue depth; thinktime_blocks=${qdN} makes fio think once per ${qdN} requests.`);
    // The io knobs (Tuning): fio's batch options take the MapIO values when set; registration and polling map to io_uring's
    // options on Linux. fio has no IoRing engine and no spin option, and its Windows engine has no registration, so those
    // are written as comments, not as options fio would reject.
    const tune = p.tuning ?? {};
    const subBatch = (fioNum(tune.submit_batch) ?? 0) > 0 ? fioNum(tune.submit_batch)! : qdN;
    const reapMax = (fioNum(tune.reap_max) ?? 0) > 0 ? fioNum(tune.reap_max)! : qdN;
    if (qdN > 1 && !capped && !thinks) {
      lines.push(`iodepth_batch_submit=${subBatch}`, `iodepth_batch_complete_max=${reapMax}`);
      if ((fioNum(tune.reap_min) ?? 0) > 0) lines.push(`iodepth_batch_complete_min=${fioNum(tune.reap_min)}`);
    }
    if (tune.engine === "ioring") lines.push(`; Row "${name}": MapIO's IoRing engine has no fio equivalent (DiskSpd -u is the closest tool); this job runs fio's own engine.`);
    // preadv2 RWF flags. fio's pvsync2 hipri=1 sets RWF_HIPRI and nowait=1 sets RWF_NOWAIT (fio HOWTO, pvsync2 options).
    // RWF_DSYNC is per request; fio's sync=dsync opens the file O_DSYNC instead, so it is not translated (commented, never
    // silently dropped). Flags set on any other engine are refused by the run, so they are commented here too.
    const rwfSet = !!(tune.rwf_hipri || tune.rwf_dsync || tune.rwf_nowait);
    if (linuxPreadv2) {
      if (tune.rwf_hipri && tune.poll !== "iopoll") lines.push("hipri=1");
      if (tune.rwf_nowait) lines.push("nowait=1");
      if (tune.rwf_dsync) lines.push(`; Row "${name}": RWF_DSYNC (per-request data sync) is not translated: fio's sync=dsync opens the file O_DSYNC, a different thing.`);
    } else if (rwfSet) lines.push(`; Row "${name}": the RWF flags (hipri, dsync, nowait) belong to Engine = preadv2; this job runs ${fioEngine} and none is translated.`);
    if (tune.registered) {
      if (os === "linux") lines.push("fixedbufs=1", "registerfiles=1");
      else lines.push(`; Row "${name}": registered buffers have no fio option on Windows (fio's windowsaio does not register); none is set.`);
    }
    if (tune.poll === "iopoll") lines.push(os === "linux" ? "hipri=1" : `; Row "${name}": IOPOLL is Linux io_uring only; fio's Windows engine is not polled.`);
    if (tune.poll === "sqpoll") lines.push(os === "linux" ? "sqthread_poll=1" : `; Row "${name}": SQPOLL is Linux io_uring only; fio's Windows engine has no kernel submit thread.`);
    if (tune.poll === "spin") lines.push(`; Row "${name}": spin polling (MapIO busy-polls the completion port) has no fio option.`);
    const vm = verifyMode(p.verify);
    if (vm) {
      if ((fioNum(r.read) ?? 0) <= 0) lines.push(`verify=${FIO_VERIFY[verifyAlgo(p.verify_algo)]}`);
      else lines.push(`; Row "${name}": MapIO's ${vm} checks every read against the header it wrote; fio's verify= only checks blocks this job writes, so no verify line is generated for this row.`);
    }
    num("runtime", r.secs);
    num("ramp_time", r.ramp);
    // MapIO flushes after every write: FlushFileBuffers on Windows, fdatasync on Linux (so the Linux job uses fdatasync).
    if (r.flush) lines.push(os === "linux" ? "fdatasync=1" : "fsync=1");
    // fsync_at_close: fio's end_fsync syncs a write stage when it completes, which is the close of a write pass.
    if (r.fsync_at_close === true && r.read < 100) lines.push("end_fsync=1");
    // file_count: fio's nrfiles is the number of files the job uses.
    if ((fioNum(r.file_count) ?? 1) > 1) lines.push(`nrfiles=${fioNum(r.file_count)}`);
    // The periodic flush is fdatasync on Linux (what MapIO's flush does there), fsync elsewhere.
    else num(os === "linux" ? "fdatasync" : "fsync", r.fsync_every);
    num("startdelay", r.delay_s);
    // Trace replay and recording: read_iolog and write_iolog. MapIO's speed factor (2 = twice as fast) is fio's
    // replay_time_scale, a whole percent of the original rate (fio 3.43 HOWTO: 50 is half speed, 200 is double). fio's
    // replay_scale is NOT the speed: it divides byte offsets by an integer, so it is never exported.
    // A trace name is written only when it is a string the engine accepts (a plain name inside MapIO's trace folder, so
    // it cannot carry a line break, a key or a path); anything else gets a comment that does not repeat the value.
    const replayOk = typeof r.replay_trace === "string" && traceNameProblem(r.replay_trace) == null;
    const recordOk = typeof r.record_trace === "string" && traceNameProblem(r.record_trace) == null;
    if (replayOk || recordOk) lines.push(`; Row "${name}": trace names are inside MapIO's trace folder; run fio from that folder so read_iolog / write_iolog name the same files.`);
    if (replayOk) lines.push(`read_iolog=${r.replay_trace}`);
    else if (r.replay_trace != null) lines.push(`; Row "${name}": the replay trace name is not a trace-folder name, so read_iolog is not exported.`);
    const speed = fioNum(r.replay_scale);
    if (replayOk && speed != null && speed !== 1) {
      const pct = speed * 100;
      if (Math.abs(pct - Math.round(pct)) < 1e-9) lines.push(`replay_time_scale=${Math.round(pct)}`);
      else lines.push(`; Row "${name}": replay speed ${speed} is not a whole percent, so it is not exported (fio's replay_time_scale is an integer percent).`);
    }
    if (recordOk) lines.push(`write_iolog=${r.record_trace}`);
    else if (r.record_trace != null) lines.push(`; Row "${name}": the recording name is not a trace-folder name, so write_iolog is not exported.`);
    if ((fioNum(r.replay_idle_cap_ms) ?? 0) > 0) lines.push(`; Row "${name}": replay_idle_cap_ms has no fio equivalent and is not exported.`);
    num("offset", r.offset_mb, (n) => `${n}m`);
    num("size", r.range_mb, (n) => `${n}m`);
    num("blockalign", r.align);
    // The run refuses a distribution on a sequential row or with no_repeat, so the job file does not carry it there.
    const dist = fioDistValue(r.dist);
    const distText = typeof r.dist === "string" ? fioText(r.dist) : "";
    if (dist && !r.seq && !(r.no_repeat ?? r.norandommap)) lines.push(`random_distribution=${dist}`);
    else if (distText && distText.toLowerCase() !== "uniform") lines.push(`; Row "${name}": distribution "${distText}" is not written: MapIO refuses it on a sequential row, with norandommap, or for a value outside fio's syntax or range.`);
    num("rate_iops", r.rate_iops, (n) => String(Math.max(1, Math.ceil(n / threads))));
    num("rate", r.rate_mbps, (n) => String(Math.max(1, Math.round((n * 1e6) / threads))));
    // Poisson arrivals (exponential gaps, same mean): fio's rate_process. The run refuses poisson without a rate cap.
    if (r.arrival === "poisson" && capped) lines.push("rate_process=poisson");
    num("thinktime", r.think_us);
    if (thinks) lines.push(`thinktime_blocks=${qdN}`);
    // Size mix: fio bssplit (sizes with a k suffix, shares in percent). fio's bssplit overrides bs.
    if (r.size_mix && r.size_mix.length) lines.push(`bssplit=${r.size_mix.map((l) => `${bsName(l.bs).toLowerCase()}/${l.pct}`).join(":")}`);
    // Burst: fio thinktime with thinktime_blocks is a pause after every N blocks, the same shape as MapIO's burst and delay.
    if ((fioNum(r.burst) ?? 0) > 0 && (fioNum(r.burst_delay_us) ?? 0) > 0 && !thinks) lines.push(`thinktime=${fioNum(r.burst_delay_us)}`, `thinktime_blocks=${fioNum(r.burst)}`);
    else if ((fioNum(r.burst) ?? 0) > 0 && thinks) lines.push(`; Row "${name}": burst is not exported with think time set: fio's thinktime_blocks is one value for both.`);
    const cp = fioNum(r.compress_pct);
    if (cp != null) lines.push(`buffer_compress_percentage=${Math.min(100, Math.max(0, cp))}`);
    num("dedupe_percentage", r.dedupe_pct);
    // Fresh data per write. fio's refill_buffers is all or nothing, so only a 100% share has an exact fio form.
    // TRIM in the mix: MapIO's trims are extra turns between requests. fio's trim_percentage is the number of verify blocks to
    // discard in its trim workloads (HOWTO), not a per-turn share, so there is no exact fio form and nothing is exported.
    if ((fioNum(r.trim_mix_pct) ?? 0) > 0) lines.push(`; Row "${name}": trim in the mix (${fioNum(r.trim_mix_pct)}%) is not exported: fio's trim_percentage counts verify blocks to discard, not a share of turns.`);
    const refill = fioNum(r.refill_pct) ?? 0;
    if (refill >= 100) lines.push("refill_buffers=1");
    else if (refill > 0) lines.push(`; Row "${name}": refill ${refill}% is not written: fio refill_buffers is all or nothing, and MapIO refills ${refill}% of each write's words.`);
    lines.push("");
  }
  return lines.join("\n");
}

// ---------------------------------------------------------------- saved profiles

const KEY = "mapio.profiles";
export function loadSaved(): Profile[] {
  try {
    const v = JSON.parse(localStorage.getItem(KEY) ?? "[]");
    return Array.isArray(v) ? v : [];
  } catch {
    return [];
  }
}
export function saveProfiles(list: Profile[]) {
  try {
    localStorage.setItem(KEY, JSON.stringify(list));
  } catch {
    /* storage unavailable */
  }
}
/** Accepts MapIO profile JSON; returns null if it is not one. */
/** An imported row keeps its trace fields only as a string (names) or a finite number (speed, idle cap). */
function cleanTraceFields(r: Partial<Row>): Partial<Row> {
  const o: Partial<Row> = { ...r };
  if (typeof o.replay_trace !== "string") delete o.replay_trace;
  if (typeof o.record_trace !== "string") delete o.record_trace;
  if (fioNum(o.replay_scale) == null) delete o.replay_scale;
  if (fioNum(o.replay_idle_cap_ms) == null) delete o.replay_idle_cap_ms;
  // Malformed optional knobs are discarded; required row values such as QD still fail validation.
  for (const k of ["align", "offset_mb", "range_mb", "rate_iops", "rate_mbps", "latency_target_us", "think_us", "fsync_every", "file_count", "compress_pct", "dedupe_pct", "trim_pct", "trim_mix_pct", "burst", "burst_delay_us", "error_budget", "refill_pct", "replay_scale", "replay_idle_cap_ms"] as const) {
    const n = fioNum(o[k]); if (n == null || n < 0) delete o[k]; else (o as Record<string, unknown>)[k] = n;
  }
  if (typeof o.dist === "string" && o.dist !== "uniform" && o.dist !== "paired-copy" && !fioDistValue(o.dist) && !/^(shuffle|chunk|sequential):\d+$/.test(o.dist)) delete o.dist;
  if (o.size_mix !== undefined && (!Array.isArray(o.size_mix) || o.size_mix.some((x) => !x || fioNum(x.bs) == null || fioNum(x.pct) == null))) delete o.size_mix;
  // An imported trace name waits for the user's confirmation, whatever the JSON says about it.
  delete o.trace_pending;
  if (hasTrace(o)) o.trace_pending = true;
  return o;
}

export function parseProfileJson(text: string): Profile | null {
  try {
    const v = JSON.parse(text);
    if (!v || !Array.isArray(v.rows)) return null;
    const profile = { ...base(String(v.name ?? "Imported"), []), ...v, verify: verifyMode(v.verify), verify_algo: v.verify_algo === undefined ? undefined : verifyAlgo(v.verify_algo), rows: v.rows.map((r: Partial<Row>) => row(cleanTraceFields(r))) };
    // Imported files may carry phase steps (the user is loading them from a file they chose); assistant actions may not.
    return validProfile(profile, { allowSteps: true }) ? profile : null;
  } catch {
    return null;
  }
}

export function officialDsDeviation(p: Profile): string | null {
  if (!p.ds_standard_id) return null;
  const expectedSize = p.ds_standard_id === "MapIO-DS-v1-32G" ? 32768 : 8192;
  if (p.size_mb !== expectedSize) return `Span ${p.size_mb} MiB != locked ${expectedSize} MiB`;
  if (p.allow_busy_drive) return "Allow busy OS drive enabled";
  if (p.rows.length !== 5) return `Expected 5 stages, got ${p.rows.length}`;
  for (let i = 0; i < p.rows.length; i++) {
    const r = p.rows[i];
    if (r.engine !== "dstorage") return `Stage ${i + 1} is not dstorage`;
    if ((r.ds_vram_ring_mb ?? 256) !== 256) return `Stage ${i + 1} VRAM ring != 256 MiB`;
    if ((r.ds_staging_mb ?? 256) !== 256) return `Stage ${i + 1} staging != 256 MiB`;
    const expPasses = i < 4 ? 3 : 1;
    if ((r.repeat ?? p.repeat) !== expPasses) return `Stage ${i + 1} passes != ${expPasses}`;
  }
  return null;
}

export function getOfficialDsPreset(standardId: string): Profile | null {
  return BUILTIN.find((p) => p.ds_standard_id === standardId) ?? null;
}
/** Parses a size mix such as "4k:70,64k:30" (sizes in bytes, or with a k or m suffix). A line that does not parse becomes
 *  bs 0 and pct 0, which the engine refuses by name, so a typo cannot silently drop a size. */
export function parseSizeMix(text: string): { bs: number; pct: number }[] | undefined {
  const parts = text.split(",").map((s) => s.trim()).filter(Boolean);
  if (!parts.length) return undefined;
  return parts.map((part) => {
    const m = /^([0-9]+(?:\.[0-9]+)?)\s*([kKmM]?)\s*:\s*([0-9]+(?:\.[0-9]+)?)$/.exec(part);
    if (!m) return { bs: 0, pct: 0 };
    const unit = m[2].toLowerCase();
    const mult = unit === "m" ? 1 << 20 : unit === "k" ? 1 << 10 : 1;
    return { bs: Math.round(Number(m[1]) * mult), pct: Number(m[3]) };
  });
}

/** Text form of a size mix, the inverse of parseSizeMix (sizes that are whole MiB or KiB use the suffix). */
export function sizeMixText(mix?: { bs: number; pct: number }[]): string {
  if (!mix || !mix.length) return "";
  return mix
    .map((l) => {
      const size = l.bs % (1 << 20) === 0 ? `${l.bs / (1 << 20)}m` : l.bs % 1024 === 0 ? `${l.bs / 1024}k` : String(l.bs);
      return `${size}:${l.pct}`;
    })
    .join(",");
}
