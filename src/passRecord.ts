// Versioned per-pass record and separate validity vs repeatability evaluation (Milestone 1: L93, L96).
// Preserves legacy bytes-per-second JSON semantics; never emits an arbitrary confidence score.
import type { BenchResult, BenchRun, PassDetail } from "./types";
import { tailValid } from "./benchValidity";

export const PASS_RECORD_SCHEMA_VERSION = 1;

export interface PassBoundaryMs {
  rampStartMs: number;
  measureStartMs: number;
  measureEndMs: number;
  drainEndMs: number;
}

export interface VersionedPassRecord {
  schemaVersion: 1;
  passIndex: number;
  warmup: boolean;
  effectiveEngine: string;
  effectiveEngineVersion: string;
  submitClockBasis: "monotonic_ns" | "unavailable";
  completionClockBasis: "last_completion" | "per_entry" | "unavailable";
  boundaries: PassBoundaryMs;
  requestedDepth: number;
  achievedDepth: number | null;
  opsRead: number;
  opsWrite: number;
  bytesRead: number;
  bytesWrite: number;
  trafficRead: number;
  trafficWrite: number;
  /** Legacy bytes-per-second throughput semantics preserved unchanged. */
  throughputBps: number;
  iops: number;
  units: {
    throughput: "bytes_per_second";
    latency: "microseconds";
    bytes: "bytes";
    duration: "seconds";
  };
  flags: string[];
  fileLayout: { sizeBytes: number; blockBytes: number; seq: boolean; readPct: number };
  affinity: string;
  cachePolicy: { unbuffered: boolean; writeThrough: boolean };
  seed: number | null;
}

export type ValidityReasonCode =
  | "missing_data"
  | "unsupported_settings"
  | "contamination"
  | "inadequate_tail_samples";

export interface ValidityIssue {
  code: ValidityReasonCode;
  metric: string;
  reason: string;
}

export interface ValidityAssessment {
  valid: boolean;
  issues: ValidityIssue[];
}

export interface RepeatabilityAssessment {
  measurable: boolean;
  passCount: number;
  cvPct: number | null;
  spreadPct: number | null;
  minBps: number | null;
  maxBps: number | null;
  reason: string | null;
}

export interface SeparateQualityReport {
  validity: ValidityAssessment;
  repeatability: RepeatabilityAssessment;
}

const CONTAMINATION_FLAGS = new Set([
  "quiet_gate_failed",
  "collector_interference",
  "throttled",
  "link_downtrained",
  "above_link_ceiling",
  "cached_open_suspected",
]);

const UNSUPPORTED_SETTING_FLAGS = new Set([
  "engine_fallback",
  "ds_cpu_fallback",
  "passthrough_not_overlapped",
  "unsupported_setting",
]);

export function buildVersionedPassRecord(
  run: Pick<BenchRun, "size_mb" | "io_engine" | "affinity" | "unbuffered" | "write_through" | "seed"> & {
    engine_version?: string | null;
    timing_basis?: string | null;
  },
  result: Pick<BenchResult, "engine" | "bs" | "qd" | "threads" | "seq" | "read_pct"> & {
    qd_achieved?: number | null;
    ramp_s?: number | null;
    drain_ms?: number | null;
  },
  pass: PassDetail,
  passIndex: number,
): VersionedPassRecord {
  const rampMs = Math.max(0, Math.round((result.ramp_s ?? 0) * 1000));
  const drainMs = Math.max(0, Math.round(result.drain_ms ?? 0));
  const measureStartMs = pass.start_ms;
  const measureEndMs = pass.end_ms;
  const submitClockBasis = run.timing_basis === "last_completion" || run.timing_basis === "per_entry" ? "monotonic_ns" : "unavailable";
  const completionClockBasis =
    run.timing_basis === "last_completion" || run.timing_basis === "per_entry" ? run.timing_basis : "unavailable";

  return {
    schemaVersion: PASS_RECORD_SCHEMA_VERSION,
    passIndex,
    warmup: !!pass.warmup,
    effectiveEngine: result.engine || run.io_engine || "unknown",
    effectiveEngineVersion: run.engine_version || "unavailable",
    submitClockBasis,
    completionClockBasis,
    boundaries: {
      rampStartMs: Math.max(0, measureStartMs - rampMs),
      measureStartMs,
      measureEndMs,
      drainEndMs: measureEndMs + drainMs,
    },
    requestedDepth: Math.max(1, result.qd * Math.max(1, result.threads)),
    achievedDepth: typeof result.qd_achieved === "number" && Number.isFinite(result.qd_achieved) ? result.qd_achieved : null,
    opsRead: pass.ops_r,
    opsWrite: pass.ops_w,
    bytesRead: pass.bytes_r,
    bytesWrite: pass.bytes_w,
    trafficRead: pass.traffic_r,
    trafficWrite: pass.traffic_w,
    throughputBps: pass.mbps,
    iops: pass.iops,
    units: {
      throughput: "bytes_per_second",
      latency: "microseconds",
      bytes: "bytes",
      duration: "seconds",
    },
    flags: [...(pass.flags ?? [])],
    fileLayout: {
      sizeBytes: Math.max(0, Math.round((run.size_mb ?? 0) * 1024 * 1024)),
      blockBytes: result.bs,
      seq: !!result.seq,
      readPct: result.read_pct,
    },
    affinity: run.affinity ?? "auto",
    cachePolicy: {
      unbuffered: run.unbuffered ?? false,
      writeThrough: run.write_through ?? false,
    },
    seed: run.seed ?? null,
  };
}

/**
 * Evaluates validity and repeatability strictly separately (never combined into a confidence score).
 * Shared across JSON, CSV, UI and printed report views so all four surfaces agree.
 */
export function assessValidityAndRepeatability(
  result: Pick<BenchResult, "mbps" | "ops_r" | "ops_w" | "flags" | "pass_mbps" | "p99_us" | "p9999_us">,
): SeparateQualityReport {
  const issues: ValidityIssue[] = [];
  const flags = result.flags ?? [];
  const totalOps = (result.ops_r ?? 0) + (result.ops_w ?? 0);

  if (!Number.isFinite(result.mbps) || result.mbps <= 0 || totalOps <= 0) {
    issues.push({
      code: "missing_data",
      metric: "throughput",
      reason: "Completed operations or throughput data are missing or zero.",
    });
  }

  for (const flag of flags) {
    if (CONTAMINATION_FLAGS.has(flag)) {
      issues.push({
        code: "contamination",
        metric: "throughput,latency",
        reason: `Measurement flagged with ${flag}.`,
      });
    } else if (UNSUPPORTED_SETTING_FLAGS.has(flag)) {
      issues.push({
        code: "unsupported_settings",
        metric: "engine",
        reason: `Requested setting was not honored (${flag}).`,
      });
    }
  }

  if (result.p99_us > 0 && !tailValid(totalOps, 0.99)) {
    issues.push({
      code: "inadequate_tail_samples",
      metric: "p99_us",
      reason: `Only ${totalOps} I/Os recorded; insufficient for a stable p99 tail percentile.`,
    });
  }
  if (result.p9999_us > 0 && !tailValid(totalOps, 0.9999)) {
    issues.push({
      code: "inadequate_tail_samples",
      metric: "p9999_us",
      reason: `Only ${totalOps} I/Os recorded; insufficient for a stable p99.99 tail percentile.`,
    });
  }

  const samples = (result.pass_mbps ?? []).filter((v) => Number.isFinite(v) && v > 0);
  if (samples.length < 2) {
    return {
      validity: { valid: issues.length === 0, issues },
      repeatability: {
        measurable: false,
        passCount: samples.length,
        cvPct: null,
        spreadPct: null,
        minBps: samples.length === 1 ? samples[0] : null,
        maxBps: samples.length === 1 ? samples[0] : null,
        reason: samples.length === 0 ? "No valid pass throughput samples recorded." : "At least two passes are required to measure repeatability.",
      },
    };
  }

  const mean = samples.reduce((a, b) => a + b, 0) / samples.length;
  const variance = samples.reduce((acc, v) => acc + (v - mean) ** 2, 0) / (samples.length - 1);
  const stdDev = Math.sqrt(variance);
  const minBps = Math.min(...samples);
  const maxBps = Math.max(...samples);

  return {
    validity: { valid: issues.length === 0, issues },
    repeatability: {
      measurable: true,
      passCount: samples.length,
      cvPct: mean > 0 ? (stdDev / mean) * 100 : null,
      spreadPct: mean > 0 ? ((maxBps - minBps) / mean) * 100 : null,
      minBps,
      maxBps,
      reason: null,
    },
  };
}
