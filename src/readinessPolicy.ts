// Readiness policies and reviewer idle-recovery gate (Milestone 2: L104, L105).
// Missing monitoring is reported as "unknown" (never silently passed). Idle CPU never establishes cache recovery.

export type ReadinessPolicyName = "quick" | "standard" | "reviewer" | "custom";

export interface ReadinessPolicy {
  name: ReadinessPolicyName;
  minRecoverySeconds: number;
  qualifyingWindowSeconds: number;
  maxCpuPct: number;
  maxMedianCpuPct: number;
  maxBgMBps: number;
  maxBgIops: number;
  timeoutSeconds: number;
}

export const READINESS_POLICIES: Record<Exclude<ReadinessPolicyName, "custom">, ReadinessPolicy> = {
  quick: {
    name: "quick",
    minRecoverySeconds: 0,
    qualifyingWindowSeconds: 3,
    maxCpuPct: 40,
    maxMedianCpuPct: 30,
    maxBgMBps: 50,
    maxBgIops: 1000,
    timeoutSeconds: 30,
  },
  standard: {
    name: "standard",
    minRecoverySeconds: 10,
    qualifyingWindowSeconds: 5,
    maxCpuPct: 20,
    maxMedianCpuPct: 15,
    maxBgMBps: 20,
    maxBgIops: 500,
    timeoutSeconds: 90,
  },
  reviewer: {
    name: "reviewer",
    minRecoverySeconds: 20,
    qualifyingWindowSeconds: 10,
    maxCpuPct: 10,
    maxMedianCpuPct: 8,
    maxBgMBps: 10,
    maxBgIops: 200,
    timeoutSeconds: 180,
  },
};

export interface ReadinessSample {
  /** Monotonic sample timestamp in seconds. */
  tSec: number;
  /** System CPU utilization (0–100), or null if monitoring is unavailable. */
  cpuPct: number | null;
  /** Total observed disk throughput in MB/s, or null if unavailable. */
  totalDiskMBps: number | null;
  /** Benchmark's own throughput in MB/s (subtracted to isolate competing traffic). */
  ownMBps?: number;
  /** Total observed disk IOPS, or null if unavailable. */
  totalDiskIops: number | null;
  /** Benchmark's own IOPS (subtracted to isolate competing traffic). */
  ownIops?: number;
}

export interface TargetStateSnapshot {
  temperatureC: number | null;
  priorWritesBytes: number | null;
  fillPct: number | null;
  recoverySeconds: number | null;
}

export interface ReadinessVerdict {
  policy: ReadinessPolicyName;
  status: "ready" | "waiting" | "unknown" | "timed_out" | "canceled";
  delays: string[];
  remainingWaitSeconds: number;
  observed: {
    elapsedRecoverySeconds: number;
    consecutiveFreshSamples: number;
    maxCpuPct: number | null;
    medianCpuPct: number | null;
    maxCompetingMBps: number | null;
    maxCompetingIops: number | null;
  };
  /** Idle CPU alone never establishes cache recovery. */
  cacheRecoveryEstablished: false;
  targetStateDiffs: string[];
  autoTerminatedAnyProcess: false;
  autoRelaxedLimits: false;
}

function median(values: number[]): number {
  const sorted = [...values].sort((a, b) => a - b);
  const mid = Math.floor(sorted.length / 2);
  return sorted.length % 2 === 1 ? sorted[mid] : (sorted[mid - 1] + sorted[mid]) / 2;
}

export function evaluateReadiness(
  policy: ReadinessPolicy,
  samples: readonly ReadinessSample[],
  options: {
    elapsedRecoverySeconds: number;
    canceled?: boolean;
    baselineState?: TargetStateSnapshot;
    currentState?: TargetStateSnapshot;
  },
): ReadinessVerdict {
  const delays: string[] = [];
  const targetStateDiffs: string[] = [];
  const baseVerdict = {
    policy: policy.name,
    cacheRecoveryEstablished: false as const,
    autoTerminatedAnyProcess: false as const,
    autoRelaxedLimits: false as const,
  };

  if (options.baselineState && options.currentState) {
    const b = options.baselineState;
    const c = options.currentState;
    if (b.temperatureC != null && c.temperatureC != null && Math.abs(c.temperatureC - b.temperatureC) > 5) {
      targetStateDiffs.push(`temperature shifted ${b.temperatureC.toFixed(1)} °C → ${c.temperatureC.toFixed(1)} °C`);
    }
    if (b.priorWritesBytes != null && c.priorWritesBytes != null && b.priorWritesBytes !== c.priorWritesBytes) {
      targetStateDiffs.push(`prior writes differ (${b.priorWritesBytes} vs ${c.priorWritesBytes} B)`);
    }
    if (b.fillPct != null && c.fillPct != null && Math.abs(c.fillPct - b.fillPct) > 2) {
      targetStateDiffs.push(`fill shifted ${b.fillPct.toFixed(1)}% → ${c.fillPct.toFixed(1)}%`);
    }
  }

  if (options.canceled) {
    return {
      ...baseVerdict,
      status: "canceled",
      delays: ["Readiness wait canceled by user."],
      remainingWaitSeconds: 0,
      observed: {
        elapsedRecoverySeconds: options.elapsedRecoverySeconds,
        consecutiveFreshSamples: 0,
        maxCpuPct: null,
        medianCpuPct: null,
        maxCompetingMBps: null,
        maxCompetingIops: null,
      },
      targetStateDiffs,
    };
  }

  if (samples.length === 0) {
    return {
      ...baseVerdict,
      status: "unknown",
      delays: ["System monitoring samples unavailable."],
      remainingWaitSeconds: Math.max(0, policy.minRecoverySeconds - options.elapsedRecoverySeconds),
      observed: {
        elapsedRecoverySeconds: options.elapsedRecoverySeconds,
        consecutiveFreshSamples: 0,
        maxCpuPct: null,
        medianCpuPct: null,
        maxCompetingMBps: null,
        maxCompetingIops: null,
      },
      targetStateDiffs,
    };
  }

  const tail = samples.slice(-policy.qualifyingWindowSeconds);
  let freshCount = tail.length > 0 ? 1 : 0;
  let staleGap = false;
  for (let i = 1; i < tail.length; i++) {
    const dt = tail[i].tSec - tail[i - 1].tSec;
    if (dt > 0.5 && dt <= 1.5) freshCount += 1;
    else staleGap = true;
  }

  const hasMissingMetric = tail.some((s) => s.cpuPct == null || s.totalDiskMBps == null || s.totalDiskIops == null);
  const cpus = tail.map((s) => s.cpuPct).filter((v): v is number => v != null && Number.isFinite(v));
  const bgMBps = tail
    .filter((s) => s.totalDiskMBps != null)
    .map((s) => Math.max(0, (s.totalDiskMBps as number) - (s.ownMBps ?? 0)));
  const bgIops = tail
    .filter((s) => s.totalDiskIops != null)
    .map((s) => Math.max(0, (s.totalDiskIops as number) - (s.ownIops ?? 0)));

  const maxCpuPct = cpus.length ? Math.max(...cpus) : null;
  const medianCpuPct = cpus.length ? median(cpus) : null;
  const maxCompetingMBps = bgMBps.length ? Math.max(...bgMBps) : null;
  const maxCompetingIops = bgIops.length ? Math.max(...bgIops) : null;

  if (options.elapsedRecoverySeconds < policy.minRecoverySeconds) {
    delays.push(`Recovery wait ${options.elapsedRecoverySeconds.toFixed(0)}s / ${policy.minRecoverySeconds}s required.`);
  }
  if (tail.length < policy.qualifyingWindowSeconds) {
    delays.push(`Need ${policy.qualifyingWindowSeconds} consecutive 1s samples (have ${tail.length}).`);
  }
  if (staleGap) {
    delays.push("Sampling gap detected; continuous fresh 1s samples are required.");
  }
  if (hasMissingMetric) {
    delays.push("Missing CPU or disk monitoring telemetry (reported as unknown).");
  }
  if (maxCpuPct != null && maxCpuPct >= policy.maxCpuPct) {
    delays.push(`CPU ${maxCpuPct.toFixed(1)}% >= ${policy.maxCpuPct}% limit.`);
  }
  if (medianCpuPct != null && medianCpuPct >= policy.maxMedianCpuPct) {
    delays.push(`Median CPU ${medianCpuPct.toFixed(1)}% >= ${policy.maxMedianCpuPct}% limit.`);
  }
  if (maxCompetingMBps != null && maxCompetingMBps >= policy.maxBgMBps) {
    delays.push(`Competing traffic ${maxCompetingMBps.toFixed(1)} MB/s >= ${policy.maxBgMBps} MB/s limit.`);
  }
  if (maxCompetingIops != null && maxCompetingIops >= policy.maxBgIops) {
    delays.push(`Competing traffic ${maxCompetingIops.toFixed(0)} IOPS >= ${policy.maxBgIops} IOPS limit.`);
  }

  const remainingRecovery = Math.max(0, policy.minRecoverySeconds - options.elapsedRecoverySeconds);
  const remainingSamples = Math.max(0, policy.qualifyingWindowSeconds - freshCount);
  const remainingWaitSeconds = Math.max(remainingRecovery, remainingSamples);

  const status: ReadinessVerdict["status"] =
    options.elapsedRecoverySeconds >= policy.timeoutSeconds && delays.length > 0
      ? "timed_out"
      : hasMissingMetric
        ? "unknown"
        : delays.length === 0
          ? "ready"
          : "waiting";

  return {
    ...baseVerdict,
    status,
    delays,
    remainingWaitSeconds,
    observed: {
      elapsedRecoverySeconds: options.elapsedRecoverySeconds,
      consecutiveFreshSamples: freshCount,
      maxCpuPct,
      medianCpuPct,
      maxCompetingMBps,
      maxCompetingIops,
    },
    targetStateDiffs,
  };
}
