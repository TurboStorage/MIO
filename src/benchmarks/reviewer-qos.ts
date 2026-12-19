import type { BenchRun } from "../types";
import type { Profile } from "../benchProfile";

export const REVIEWER_QOS_DEFAULTS = { qd: 32, threads: 4, secs: 30, ramp: 5 } as const;
export const REVIEWER_QOS_VARIANTS = [
  { id: "qos-4k-mix", bs: 4096, read: 70, label: "4K random 70/30" },
  { id: "qos-4k-write", bs: 4096, read: 0, label: "4K random write-only" },
  { id: "qos-8k-mix", bs: 8192, read: 70, label: "8K random 70/30" },
  { id: "qos-8k-write", bs: 8192, read: 0, label: "8K random write-only" },
] as const;

export interface QosPilotSeed {
  runId: number;
  label: string;
  ceilingIops: number;
  variantPeaks: Record<string, number>;
  rates: number[];
}

/** Use only unpaced pilot rows that match all four agreed QoS workload shapes and depth defaults. */
export function qosPilotSeed(run: BenchRun): QosPilotSeed | null {
  const variantPeaks: Record<string, number> = {};
  for (const variant of REVIEWER_QOS_VARIANTS) {
    const matching = run.results.filter((result) => {
      const spec = result.test_spec;
      const rate = spec?.rate_iops;
      return result.seq === false && result.bs === variant.bs && result.read_pct === variant.read &&
        result.qd === REVIEWER_QOS_DEFAULTS.qd && result.threads === REVIEWER_QOS_DEFAULTS.threads &&
        result.iops > 0 && (rate == null || rate === 0) && (result.rate_iops == null || result.rate_iops === 0);
    });
    const peak = matching.reduce((maximum, result) => Math.max(maximum, result.iops), 0);
    if (!(peak > 0)) return null;
    variantPeaks[variant.id] = peak;
  }
  const ceilingIops = Math.floor(Math.min(...Object.values(variantPeaks)));
  if (ceilingIops < 4) return null;
  const rates = [...new Set([0.25, 0.5, 0.75, 1].map((fraction) => Math.max(1, Math.floor(ceilingIops * fraction))))].sort((a, b) => a - b);
  return { runId: run.id, label: run.label, ceilingIops, variantPeaks, rates };
}

/** Returns a valid absolute ladder only; duplicated and empty tokens are removed. */
export function parseQosLadder(value: string): number[] | null {
  const tokens = value.split(/[\s,;]+/).map((part) => part.trim()).filter(Boolean);
  if (!tokens.length || tokens.length > 16 || tokens.some((part) => !/^\d+$/.test(part))) return null;
  const rates = [...new Set(tokens.map(Number))].sort((a, b) => a - b);
  return rates.length && rates.every((rate) => Number.isSafeInteger(rate) && rate > 0) ? rates : null;
}

export function encodeQosLadderEvidence(seed: QosPilotSeed, rates: number[]): string {
  return JSON.stringify({ schema: 1, pilotRunId: seed.runId, pilotLabel: seed.label, seedCeilingIops: seed.ceilingIops, rates });
}

export function decodeQosLadderEvidence(value: string | undefined): { rates: number[]; pilotRunId: number; pilotLabel: string; seedCeilingIops: number } | null {
  if (!value) return null;
  try {
    const item = JSON.parse(value) as { schema?: number; rates?: unknown; pilotRunId?: unknown; pilotLabel?: unknown; seedCeilingIops?: unknown };
    if (item.schema !== 1 || !Array.isArray(item.rates) || !Number.isSafeInteger(item.pilotRunId) || typeof item.pilotLabel !== "string" || !Number.isSafeInteger(item.seedCeilingIops)) return null;
    const rates = item.rates.map(Number);
    if (!rates.length || rates.length > 16 || rates.some((rate) => !Number.isSafeInteger(rate) || rate <= 0) || rates.some((rate, index) => index > 0 && rate <= rates[index - 1])) return null;
    return { rates, pilotRunId: Number(item.pilotRunId), pilotLabel: item.pilotLabel, seedCeilingIops: Number(item.seedCeilingIops) };
  } catch { return null; }
}

/** Expand the selected workload across one frozen ladder; each stage keeps the same MapIO pacing defaults. */
export function buildPacedQosProfile(template: Profile, stageId: string, rates: number[]): Profile {
  const variant = REVIEWER_QOS_VARIANTS.find((candidate) => candidate.id === stageId);
  if (!variant) throw new Error(`Unknown paced QoS stage: ${stageId}`);
  if (!rates.length || rates.some((rate) => !Number.isSafeInteger(rate) || rate <= 0)) throw new Error("A frozen positive integer IOPS ladder is required.");
  const base = template.rows[0];
  if (!base) throw new Error("The shared MapIO defaults profile has no base row.");
  return {
    ...template,
    name: `PC Perspective paced QoS · ${variant.label}`,
    summary: `MapIO fixed-arrival adaptation. QD${REVIEWER_QOS_DEFAULTS.qd} × ${REVIEWER_QOS_DEFAULTS.threads}, ${REVIEWER_QOS_DEFAULTS.secs}s, ${REVIEWER_QOS_DEFAULTS.ramp}s ramp; shared offered-load ladder ${rates.join(", ")} IOPS.`,
    secs: REVIEWER_QOS_DEFAULTS.secs,
    repeat: 1,
    rows: rates.map((rate, index) => ({
      ...base,
      id: `${stageId}-${rate}-${index + 1}`,
      name: `${variant.label} · offered ${rate} IOPS`,
      seq: false,
      bs: variant.bs,
      read: variant.read,
      qd: REVIEWER_QOS_DEFAULTS.qd,
      threads: REVIEWER_QOS_DEFAULTS.threads,
      secs: REVIEWER_QOS_DEFAULTS.secs,
      ramp: REVIEWER_QOS_DEFAULTS.ramp,
      stop: "time",
      stopVal: undefined,
      rate_iops: rate,
      arrival: "fixed",
    })),
  };
}
