// SPRandom calculator maths. Pure functions, no React, so scripts/checks can import this file directly.
// Mirrors src-tauri/src/bench/offsets.rs (SprandomState: compute_waf, compute_gc_validity,
// compute_validity_dist, physical_size) and the refusal rules in src-tauri/src/bench/runner.rs.
// Sizes are MiB (1 MiB = 1 << 20 bytes, as cache_mb is in the engine). Percentages are returned as 0..100.

export const SPR_OP_MIN = 0.01;
export const SPR_OP_MAX = 0.99;
export const SPR_QD = 32;            // the SPRandom pass runs at QD32 (offsets.rs run_sprandom_precondition)
export const SPR_ALIGN_BYTES = 4096; // engine align_bs for the 4 KiB precondition writes
export const LITTLE_TOL_PCT = 10;    // measured-QD tolerance used by the check
export const CACHE_EQUAL_EPS = 1e-9; // cache == region is allowed by the engine; the UI warns

export interface SprandomSettings {
  op: number;      // fraction, e.g. 0.07 for 7 % over-provisioning
  regions: number; // integer >= 1
  cacheMb: number; // MiB, 0 = no cache window
}

export interface SprandomIssue {
  level: "error" | "warn";
  code:
    | "op-out-of-range"
    | "regions-not-integer"
    | "regions-below-one"
    | "regions-above-limit"
    | "size-not-positive"
    | "cache-negative"
    | "cache-above-region"
    | "cache-equals-region"
    | "region-below-align"
    | "host-writes-not-positive"
    | "regions-estimated";
  text: string;
}

export interface SprandomReadout {
  clampedOp: number;
  waf: number;                 // model steady-state WAF = 0.5 / op + 0.7 (fio sprandom model)
  gcValidityPct: number;       // (1 - 1 / waf) * 100, the valid-block share of GC victims
  physicalMb: number;          // logical * (1 + clampedOp), MiB, before 4 KiB alignment
  logicalMb: number;
  regionMb: number;            // physicalMb / regions
  regionCount: number;
  overwriteFractionPct: number; // extra writes beyond one logical pass, from re-queued invalid blocks
  passCoveragePct: number;     // share of logical 4 KiB slots written in the base pass (always 100 for a valid run)
  enduranceWriteGb: number | null; // hostWriteGb * waf, null when no host write amount was given
  cacheTooLarge: boolean;      // cache > region: the engine refuses this row
  cacheAtRegion: boolean;      // cache == region: accepted by the engine, warned in the UI
  issues: SprandomIssue[];
  valid: boolean;              // no error-level issue
}

export interface LittleCheck {
  observedQd: number;
  deviationPct: number;
  pass: boolean;
}

/** SanDisk SPRandom model WAF for an over-provisioning fraction (offsets.rs compute_waf). */
export function wafForOp(op: number): number {
  return 0.5 / op + 0.7;
}

/** Valid-block share of GC victims (offsets.rs compute_gc_validity). */
export function gcValidity(waf: number): number {
  return 1 - 1 / waf;
}

export function clampOp(op: number): number {
  if (!Number.isFinite(op)) return SPR_OP_MIN;
  return Math.min(SPR_OP_MAX, Math.max(SPR_OP_MIN, op));
}

/**
 * Port of SprandomState::compute_validity_dist. Returns one value per region (validity in 0..1),
 * index 0 = last region after the reverse() in the engine, so callers only use the mean.
 */
export function validityDist(nRegions: number, op: number): number[] {
  const n = Math.max(1, Math.floor(nRegions));
  const validity = gcValidity(wafForOp(clampOp(op)));
  const vLin: number[] = n === 1
    ? [1.0]
    : Array.from({ length: n }, (_, i) => 1 + (validity - 1) * (i / (n - 1)));
  const acc: number[] = [];
  let sum = 0;
  for (const v of vLin) {
    sum += 1 / Math.max(v, 1e-6);
    acc.push(sum);
  }
  const x0 = acc[0];
  const x1 = acc[n - 1];
  const resampled: number[] = [];
  let pos = 0;
  for (let i = 0; i < n; i++) {
    const nx = n === 1 ? x0 : x0 + (x1 - x0) * (i / (n - 1));
    let y: number;
    if (nx <= acc[0]) {
      y = vLin[0];
    } else if (nx >= acc[n - 1]) {
      y = vLin[n - 1];
    } else {
      // `acc` and `nx` both rise with `i`, so the bracket search walks forward once: O(regions), as offsets.rs does.
      while (pos + 2 < n && nx > acc[pos + 1]) pos++;
      const dx = acc[pos + 1] - acc[pos];
      y = Math.abs(dx) < 1e-9
        ? vLin[pos]
        : vLin[pos] + (vLin[pos + 1] - vLin[pos]) * ((nx - acc[pos]) / dx);
    }
    resampled.push(y);
  }
  return resampled.reverse();
}

/**
 * Expected extra writes from re-queued invalid blocks. Each write is re-queued with probability
 * invalid = round((1 - v) * 10000) / 10000 of its region (offsets.rs add_with_probability), so a slot
 * is written about 1 / (1 - p) times. Mean p over regions; overwrite = p / (1 - p).
 */
export function overwriteFraction(nRegions: number, op: number): number {
  const dist = validityDist(nRegions, op);
  const pMean = dist.reduce((s, v) => s + Math.round((1 - v) * 10000) / 10000, 0) / dist.length;
  if (pMean <= 0) return 0;
  return pMean / (1 - pMean);
}

/** Physical span in MiB, before the engine's 4 KiB alignment (offsets.rs physical_size). */
export function physicalMb(logicalMb: number, clampedOp: number): number {
  return logicalMb * (1 + clampedOp);
}

/** Little's law: observed QD = IOPS x mean latency (s). Measured inputs come from a finished pass. */
export function littlesLaw(iops: number, meanLatencyMs: number, targetQd: number = SPR_QD): LittleCheck {
  const observedQd = (iops * meanLatencyMs) / 1000;
  const deviationPct = ((observedQd - targetQd) / targetQd) * 100;
  return { observedQd, deviationPct, pass: Math.abs(deviationPct) <= LITTLE_TOL_PCT };
}

/**
 * The calculator builds one entry per region for the overwrite fraction. Past this many regions it uses this many: the
 * mean converges as the count grows, and a per-region array of billions would not fit the page. Not a run limit.
 */
export const CALC_REGIONS = 1_000_000;

/** Full readout plus the validation issues the UI and the runner both care about. */
export function computeSprandom(
  sizeMb: number,
  s: SprandomSettings,
  hostWriteGb?: number,
): SprandomReadout {
  const issues: SprandomIssue[] = [];
  const opOk = Number.isFinite(s.op) && s.op >= SPR_OP_MIN && s.op <= SPR_OP_MAX;
  if (!opOk) {
    issues.push({ level: "error", code: "op-out-of-range", text: "OP must be between 1 % and 99 %. The runner refuses this row." });
  }
  const clamped = clampOp(s.op);
  const regionsInt = Number.isInteger(s.regions);
  if (!regionsInt) {
    issues.push({ level: "error", code: "regions-not-integer", text: "Regions must be a whole number." });
  }
  if (!(s.regions >= 1)) {
    issues.push({ level: "error", code: "regions-below-one", text: "Regions must be at least 1. The runner refuses this row." });
  }
  // The engine has no region cap (offsets.rs spr_regions_refusal: at least 1; a pass that does not fit free memory is
  // refused at run time). The count is a u32 there, so only a value past 4294967295 cannot be sent.
  if (s.regions > 4294967295) {
    issues.push({ level: "error", code: "regions-above-limit", text: "Regions cannot exceed 4294967295 (the engine stores the count as a 32-bit number). The runner refuses this row." });
  }
  const regions = Math.min(4294967295, Math.max(1, Math.floor(Number.isFinite(s.regions) ? s.regions : 1)));
  if (!(sizeMb > 0) || !Number.isFinite(sizeMb)) {
    issues.push({ level: "error", code: "size-not-positive", text: "Test file size must be greater than 0 MiB." });
  }
  const logicalMb = Number.isFinite(sizeMb) && sizeMb > 0 ? sizeMb : 0;
  if (s.cacheMb < 0 || !Number.isFinite(s.cacheMb)) {
    issues.push({ level: "error", code: "cache-negative", text: "Cache MiB cannot be negative. Use 0 for no cache window." });
  }
  const cacheMb = Math.max(0, Number.isFinite(s.cacheMb) ? s.cacheMb : 0);

  const pMb = physicalMb(logicalMb, clamped);
  const regionMb = pMb / regions;
  if (regions > CALC_REGIONS) {
    issues.push({ level: "warn", code: "regions-estimated", text: `Overwrite fraction estimated from ${CALC_REGIONS.toLocaleString("en-US")} regions (the run uses all ${regions.toLocaleString("en-US")}; the engine refuses the pass at run time if it does not fit free memory).` });
  }
  const cacheOn = cacheMb > 0;
  const cacheTooLarge = cacheOn && cacheMb > regionMb * (1 + CACHE_EQUAL_EPS);
  const cacheAtRegion = cacheOn && !cacheTooLarge && Math.abs(cacheMb - regionMb) <= regionMb * CACHE_EQUAL_EPS;

  if (cacheTooLarge) {
    issues.push({ level: "error", code: "cache-above-region", text: `Cache (${cacheMb} MiB) is larger than one region (${regionMb.toFixed(1)} MiB). The engine refuses this.` });
  } else if (cacheOn && cacheMb >= regionMb) {
    issues.push({ level: "warn", code: "cache-equals-region", text: `Cache (${cacheMb} MiB) equals one modeled region (${regionMb.toFixed(1)} MiB); the engine accepts this value.` });
  }
  if (logicalMb > 0 && regionMb * 1024 < SPR_ALIGN_BYTES / 1024) {
    issues.push({ level: "warn", code: "region-below-align", text: "A region is smaller than 4 KiB. The engine floors it to one 4 KiB slot." });
  }

  const hasWrite = hostWriteGb !== undefined && hostWriteGb !== null;
  if (hasWrite && !(hostWriteGb! > 0)) {
    issues.push({ level: "warn", code: "host-writes-not-positive", text: "Host writes must be greater than 0 GiB to estimate endurance." });
  }
  const waf = wafForOp(clamped);
  const enduranceWriteGb = hasWrite && hostWriteGb! > 0 ? hostWriteGb! * waf : null;

  return {
    clampedOp: clamped,
    waf,
    gcValidityPct: gcValidity(waf) * 100,
    physicalMb: pMb,
    logicalMb,
    regionMb,
    regionCount: regions,
    overwriteFractionPct: overwriteFraction(Math.min(regions, CALC_REGIONS), clamped) * 100,
    passCoveragePct: logicalMb > 0 ? 100 : 0,
    enduranceWriteGb,
    cacheTooLarge,
    cacheAtRegion,
    issues,
    valid: !issues.some((i) => i.level === "error"),
  };
}

/** Human size: MiB below 1024, GiB above, one decimal. */
export function formatMib(mb: number): string {
  if (!Number.isFinite(mb)) return "-";
  if (Math.abs(mb) >= 1024) return `${(mb / 1024).toFixed(1)} GiB`;
  return `${mb.toFixed(mb >= 100 ? 0 : 1)} MiB`;
}

export interface SprandomPreset {
  id: string;
  label: string;
  op: number;
  note: string;
}

export const SPRANDOM_PRESETS: SprandomPreset[] = [
  { id: "consumer-tlc-7", label: "Consumer TLC 7% OP", op: 0.07, note: "Typical consumer TLC drive with small spare area." },
  { id: "client-15", label: "Client/Prosumer 15% OP", op: 0.15, note: "Client or prosumer drive with a larger spare area." },
  { id: "enterprise-ri-10", label: "Enterprise Read-Intensive 10% OP", op: 0.10, note: "Read-intensive enterprise drive." },
  { id: "enterprise-mu-28", label: "Enterprise Mixed-Use 28% OP", op: 0.28, note: "Mixed-use enterprise drive with the usual 28 % spare area." },
];
