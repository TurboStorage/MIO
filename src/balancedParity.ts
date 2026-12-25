// Counterbalanced AB/BA parity protocol, budget guards, and balanced order-weighted statistics (Milestone 2: L107-L109).

export type ParityArm = "A" | "B";

export interface ParityScheduleSlot {
  slotIndex: number;
  block: "baseline_aa" | "baseline_bb" | "forward" | "return";
  pairIndex: number;
  arm: ParityArm;
  workloadOrder: "normal" | "reversed";
}

/**
 * Generates repeated A/A and B/B baseline checks followed by adjacent
 * AB, BA, BA, AB pairs (forward) and BA, AB, AB, BA pairs (return, reversed workload order).
 */
export function buildCounterbalancedSchedule(baselinePairs = 1): ParityScheduleSlot[] {
  const slots: ParityScheduleSlot[] = [];
  let idx = 0;
  const pushPair = (block: ParityScheduleSlot["block"], pairIndex: number, first: ParityArm, second: ParityArm, order: "normal" | "reversed") => {
    slots.push({ slotIndex: idx++, block, pairIndex, arm: first, workloadOrder: order });
    slots.push({ slotIndex: idx++, block, pairIndex, arm: second, workloadOrder: order });
  };

  for (let p = 0; p < Math.max(0, baselinePairs); p++) pushPair("baseline_aa", p, "A", "A", "normal");
  for (let p = 0; p < Math.max(0, baselinePairs); p++) pushPair("baseline_bb", p, "B", "B", "normal");

  const forward: Array<[ParityArm, ParityArm]> = [["A", "B"], ["B", "A"], ["B", "A"], ["A", "B"]];
  forward.forEach(([first, second], p) => pushPair("forward", p, first, second, "normal"));

  const ret: Array<[ParityArm, ParityArm]> = [["B", "A"], ["A", "B"], ["A", "B"], ["B", "A"]];
  ret.forEach(([first, second], p) => pushPair("return", p, first, second, "reversed"));

  return slots;
}

export interface ParityBudget {
  maxElapsedSeconds: number;
  maxRetries: number;
  maxWriteBytes: number;
  cooldownSeconds: number;
}

export interface ParityUsage {
  elapsedSeconds: number;
  retriesUsed: number;
  writeBytesUsed: number;
  preparationBytes: number;
  retryBytes: number;
}

export interface ParityBudgetVerdict {
  allowed: boolean;
  requiresRenewedConsent: boolean;
  reasons: string[];
  totalAccountedWriteBytes: number;
}

export function checkParityBudget(budget: ParityBudget, usage: ParityUsage, plannedAddedWriteBytes = 0): ParityBudgetVerdict {
  const totalAccountedWriteBytes = usage.writeBytesUsed + usage.preparationBytes + usage.retryBytes + plannedAddedWriteBytes;
  const reasons: string[] = [];
  if (usage.elapsedSeconds > budget.maxElapsedSeconds) {
    reasons.push(`Elapsed time ${usage.elapsedSeconds}s exceeds max ${budget.maxElapsedSeconds}s.`);
  }
  if (usage.retriesUsed > budget.maxRetries) {
    reasons.push(`Retries used (${usage.retriesUsed}) exceeds max (${budget.maxRetries}).`);
  }
  if (totalAccountedWriteBytes > budget.maxWriteBytes) {
    reasons.push(`Accounted writes (${totalAccountedWriteBytes} B) exceed budget (${budget.maxWriteBytes} B).`);
  }
  return {
    allowed: reasons.length === 0,
    requiresRenewedConsent: totalAccountedWriteBytes > budget.maxWriteBytes || usage.elapsedSeconds > budget.maxElapsedSeconds,
    reasons,
    totalAccountedWriteBytes,
  };
}

export interface BalancedParityPair {
  pairId: string;
  order: "AB" | "BA";
  mapioRate: number;
  referenceRate: number;
  valid: boolean;
  rejectionReason?: string;
}

export interface BalancedParityResult {
  acceptedPairs: number;
  attemptedPairs: number;
  abCount: number;
  baCount: number;
  abMeanPct: number | null;
  baMeanPct: number | null;
  balancedDeltaPct: number | null;
  balancedDeltaFormatted: string | null;
  dispersionPct: number | null;
  orderReversal: boolean;
  withinBaselineVariability: boolean;
  withheldReason: string | null;
}

const mean = (xs: number[]) => xs.reduce((a, b) => a + b, 0) / xs.length;
const stdDev = (xs: number[]) => {
  if (xs.length < 2) return 0;
  const m = mean(xs);
  return Math.sqrt(xs.reduce((acc, v) => acc + (v - m) ** 2, 0) / (xs.length - 1));
};

/**
 * Equal-weight order-balanced parity delta:
 *   100 * (balanced MapIO rate / balanced reference rate - 1)
 * Uses full floating-point precision internally and rounds once for display.
 * Withholds incomplete blocks (missing either AB or BA order).
 */
export function computeBalancedParity(
  pairs: readonly BalancedParityPair[],
  options: { baselineVariabilityPct?: number; practicalMarginPct?: number } = {},
): BalancedParityResult {
  const accepted = pairs.filter((p) => p.valid && Number.isFinite(p.mapioRate) && Number.isFinite(p.referenceRate) && p.mapioRate >= 0 && p.referenceRate > 0);
  const ab = accepted.filter((p) => p.order === "AB");
  const ba = accepted.filter((p) => p.order === "BA");

  if (ab.length === 0 || ba.length === 0) {
    return {
      acceptedPairs: accepted.length,
      attemptedPairs: pairs.length,
      abCount: ab.length,
      baCount: ba.length,
      abMeanPct: null,
      baMeanPct: null,
      balancedDeltaPct: null,
      balancedDeltaFormatted: null,
      dispersionPct: null,
      orderReversal: false,
      withinBaselineVariability: false,
      withheldReason: "Incomplete balanced block: at least one valid AB and one valid BA pair are required.",
    };
  }

  const abMapio = mean(ab.map((p) => p.mapioRate));
  const abRef = mean(ab.map((p) => p.referenceRate));
  const baMapio = mean(ba.map((p) => p.mapioRate));
  const baRef = mean(ba.map((p) => p.referenceRate));

  const abMeanPct = 100 * (abMapio / abRef - 1);
  const baMeanPct = 100 * (baMapio / baRef - 1);

  const balancedMapio = (abMapio + baMapio) / 2;
  const balancedRef = (abRef + baRef) / 2;
  const balancedDeltaPct = 100 * (balancedMapio / balancedRef - 1);

  const pairDeltas = accepted.map((p) => 100 * (p.mapioRate / p.referenceRate - 1));
  const dispersionPct = stdDev(pairDeltas);
  const orderReversal = (abMeanPct > 0 && baMeanPct < 0) || (abMeanPct < 0 && baMeanPct > 0);
  const baseline = options.baselineVariabilityPct ?? 0;
  const withinBaselineVariability = baseline > 0 && Math.abs(balancedDeltaPct) <= baseline;

  return {
    acceptedPairs: accepted.length,
    attemptedPairs: pairs.length,
    abCount: ab.length,
    baCount: ba.length,
    abMeanPct,
    baMeanPct,
    balancedDeltaPct,
    balancedDeltaFormatted: `${balancedDeltaPct >= 0 ? "+" : ""}${balancedDeltaPct.toFixed(2)}%`,
    dispersionPct,
    orderReversal,
    withinBaselineVariability,
    withheldReason: null,
  };
}
