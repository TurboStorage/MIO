import type { BenchRun, PtsPlan } from "./types";

// Cost and time estimate for the SNIA PTS 2.0.2 presets (pure: no DOM, no I/O).
// Formulas: audit Part C.2. C = user capacity in bytes; R_seq = measured sequential write rate (bytes/s);
// R_4k = measured 4 KiB random write rate (IOPS). The standard gives no purge time, so purge is never counted.

const GIB = 1024 ** 3;
const SEQ_MIN_BS = 128 * 1024;
const CONFIDENCE_BS = 4096;
const WIPC_MULTIPLE = 2; // 2x user capacity (pts.rs wipc_target_bytes)
const WSAT_MULTIPLE = 4; // WSAT stops at 4x user capacity (pts.rs WSAT_CAPACITY_MULTIPLE)
// The WSAT time bound of the standard (clause 10.2 step 2.2). It is only the default: the user's wsat_max_hours replaces it.
const WSAT_STANDARD_HOURS = 6;
// WSAT steady state (10.3.2): five 1-minute rounds 30 minutes apart. Round 5 is minute 1 + 4 x 31 = 125 (pts.rs run_wsat).
export const WSAT_STEADY_CELLS = 125;
const CONFIDENCE_SECS = 20 * 60; // 20-minute 4 KiB random write step (clause 9.2 3.3.1)

export const PTS_MIN_ROUNDS = 5; // the five-round measurement window (clause 2.1.13)
export const PTS_MAX_ROUNDS = 25; // the round limit (clause 4)
/** Cells per round, as the engine builds them (matches ptsRoundRows in benchmarks/pts-standard.ts). */
export const PTS_CELLS: Record<PtsPlan["test"], number> = { iops: 56, throughput_128k: 2, throughput_1024k: 2, latency: 9, wsat: 1, host_idle_recovery: 5, cross_stimulus_recovery: 3, composite_block_size: 49, dirth: 49 };
/** CBW (13.2) runs a 49-cell sweep per round, with a pre-write before each round and three histogram points, so its size
 * depends on the steady state. Its floor is the work every run does (pts.rs CBW_SPEC): pre-conditioning to Round 5 (minute 121,
 * 7 260 s), five rounds of a 300 s pre-write and 49 one-minute cells (16 200 s), and three points of a 3 600 s pre-write and a
 * 600 s capture (12 600 s). WIPC (2x capacity) is not counted, as for the other tests. */
export const PTS_CBW_FLOOR_SECS = 7260 + 5 * (300 + 49 * 60) + 3 * (3600 + 600);
export const PTS_NOT_ESTIMATED_CBW = "not estimated: the sweep runs up to 25 rounds, each with a pre-write, so its length depends on the steady state (the preset text gives the floor)";
/** DIRTH (14.3) has the same sweep, pre-writes and steady-state rounds as CBW, plus its own three points (60-minute pre-write and
 * 10-minute capture each). Its length depends on the steady state, so it is refused as CBW is, with or without a rate. */
export const PTS_NOT_ESTIMATED_DIRTH = "not estimated: the sweep runs up to 25 rounds, each with a pre-write, and then three points, so its length depends on the steady state (the preset text gives the floor)";
/** Clauses 11 and 12 run a fixed schedule, not rounds (5 wait states, 3 segments): not estimated (PTS_TIMED_TESTS). */
export const PTS_TIMED_TESTS: PtsPlan["test"][] = ["host_idle_recovery", "cross_stimulus_recovery"];
/** Minimum seconds of a timed test. HIR: pre-conditioning to Round 5 (minute 121, 7 260 s) plus the wait states (55 800 s).
 * XSR: 8 h + 6 h + 8 h. */
export const PTS_TIMED_MIN_SECS: Partial<Record<PtsPlan["test"], number>> = { host_idle_recovery: 7260 + 55800, cross_stimulus_recovery: 22 * 3600 };
export const PTS_NOT_ESTIMATED_TIMED = "not estimated: this test runs a fixed schedule of hours of writes (the preset text gives its length)";
export const PTS_NEEDS_RATE = "needs a rate: run the speed check first";
export const PTS_NEEDS_CAPACITY = "needs the drive's capacity: select the drive";

export interface PtsRates {
  /** Measured sequential write rate at 128 KiB or larger, bytes per second. */
  seqBps: number | null;
  /** Measured 4 KiB random write rate, IOPS. */
  rand4kIops: number | null;
  /** Where each rate was measured (run label and date), for the UI. */
  seqSource: string | null;
  randSource: string | null;
}

export const NO_PTS_RATES: PtsRates = { seqBps: null, rand4kIops: null, seqSource: null, randSource: null };

/** Seconds of 4 KiB random writes after the round loop: the 20-minute step, or one cell when the step length is changed. */
export function confidenceStepSecs(plan: PtsPlan): number {
  if (plan.test !== "latency" && plan.test !== "wsat") return 0;
  return plan.cell_secs && plan.cell_secs !== 60 ? plan.cell_secs : CONFIDENCE_SECS;
}

/** Lower bound with no rate and no capacity: the cells of the minimum five rounds plus the confidence step. */
export function ptsFloorSecs(plan: PtsPlan): number {
  if (PTS_TIMED_TESTS.includes(plan.test)) return PTS_TIMED_MIN_SECS[plan.test] ?? 0;
  // DIRTH's schedule is CBW's (pts.rs DIRTH_SPEC): the same pre-conditioning, pre-writes, cells and three points.
  if (plan.test === "composite_block_size" || plan.test === "dirth") return PTS_CBW_FLOOR_SECS;
  if (plan.test === "wsat") return WSAT_STEADY_CELLS * (plan.cell_secs ?? 60) + confidenceStepSecs(plan);
  return PTS_MIN_ROUNDS * PTS_CELLS[plan.test] * (plan.cell_secs ?? 60) + confidenceStepSecs(plan);
}

export interface PtsRange {
  min: number;
  max: number;
}

export type PtsEstimate = { ok: true; wipcBytes: number; bytes: PtsRange; hours: PtsRange; basis: string[] } | { ok: false; reason: string };

const gib = (bytes: number) => `${(bytes / GIB).toFixed(1)} GiB`;

/** Bytes written and hours for one preset on one drive. Refuses (never invents) when a capacity or a measured rate is missing. */
export function ptsEstimate(plan: PtsPlan, userCapacityBytes: number | null | undefined, rates: PtsRates): PtsEstimate {
  if (PTS_TIMED_TESTS.includes(plan.test)) return { ok: false, reason: PTS_NOT_ESTIMATED_TIMED };
  if (plan.test === "composite_block_size") return { ok: false, reason: PTS_NOT_ESTIMATED_CBW };
  if (plan.test === "dirth") return { ok: false, reason: PTS_NOT_ESTIMATED_DIRTH };
  if (!(userCapacityBytes && userCapacityBytes > 0)) return { ok: false, reason: PTS_NEEDS_CAPACITY };
  const wsat = plan.test === "wsat";
  // The IOPS and latency matrices run 4 KiB random cells, so they need the random rate too (it bounds the maximum).
  const needsRand = wsat || plan.test === "latency" || plan.test === "iops";
  if (!wsat && !(rates.seqBps && rates.seqBps > 0)) return { ok: false, reason: PTS_NEEDS_RATE };
  if (needsRand && !(rates.rand4kIops && rates.rand4kIops > 0)) return { ok: false, reason: PTS_NEEDS_RATE };

  const basis: string[] = [];
  const span = plan.active_range_gib ? Math.min(userCapacityBytes, plan.active_range_gib * GIB) : userCapacityBytes;
  if (plan.active_range_gib) basis.push(`small range of ${gib(span)}, not a PTS result (the standard uses the whole user capacity)`);
  const confSecs = confidenceStepSecs(plan);
  const cell = plan.cell_secs ?? 60;
  if (needsRand && confSecs) basis.push(`${confSecs === CONFIDENCE_SECS ? "20-minute" : `${confSecs} s`} 4 KiB random write step at ${Math.round(rates.rand4kIops!)} IOPS (${rates.randSource})`);
  if (needsRand && !wsat) basis.push(`random cells counted at 4 KiB x ${Math.round(rates.rand4kIops!)} IOPS (${rates.randSource})`);
  basis.push("purge time not included: the standard gives none");

  if (wsat) {
    const rand = rates.rand4kIops!;
    // The stop is steady state (the earliest, at 125 minutes), 4x user capacity, or 6 hours, whichever comes first.
    const wsatMaxSecs = (plan.wsat_max_hours ?? WSAT_STANDARD_HOURS) * 3600;
    const capSecs = Math.min((WSAT_MULTIPLE * userCapacityBytes) / (rand * CONFIDENCE_BS), wsatMaxSecs);
    const steadySecs = WSAT_STEADY_CELLS * (plan.cell_secs ?? 60);
    const minSecs = Math.min(steadySecs, capSecs);
    const bytesAt = (secs: number) => secs * rand * CONFIDENCE_BS + confSecs * rand * CONFIDENCE_BS;
    basis.push(`writes stop at steady state (five 1-minute rounds 30 minutes apart), at 4x user capacity, or at 6 hours, whichever comes first, at ${Math.round(rand)} IOPS`);
    return { ok: true, wipcBytes: 0, bytes: { min: bytesAt(minSecs), max: bytesAt(capSecs) }, hours: { min: (minSecs + confSecs) / 3600, max: (capSecs + confSecs) / 3600 }, basis };
  }

  const seq = rates.seqBps!;
  // A WIPC cap the user set (wipc_cap_secs; empty = no cap, as the standard has) stops WIPC after that many seconds, so the
  // estimate counts only the bytes written by then. The run lists the cap as a departure.
  const wipcCap = plan.wipc_cap_secs && plan.wipc_cap_secs > 0 ? plan.wipc_cap_secs : undefined;
  const wipcBytes = wipcCap === undefined ? WIPC_MULTIPLE * span : Math.min(WIPC_MULTIPLE * span, wipcCap * seq);
  const wipcSecs = wipcBytes / seq;
  const roundSecs = PTS_CELLS[plan.test] * cell;
  // Per cell, the faster of the sequential rate and the 4 KiB random rate in bytes per second. Not a hard bound: a random
  // cell above 4 KiB can move more than either measured rate, so the maximum is an estimate.
  const randBps = needsRand ? rates.rand4kIops! * CONFIDENCE_BS : 0;
  const roundBytesMax = roundSecs * Math.max(seq, randBps);
  const confBytes = needsRand ? confSecs * rates.rand4kIops! * CONFIDENCE_BS : 0;
  const hoursAt = (rounds: number) => (wipcSecs + rounds * roundSecs + confSecs) / 3600;
  const bytesMax = wipcBytes + PTS_MAX_ROUNDS * roundBytesMax + confBytes;
  basis.push(`preconditioning (WIPC) writes ${gib(wipcBytes)} (2x ${plan.active_range_gib ? "small range" : "user capacity"}) at ${gib(seq)}/s (${rates.seqSource})`);
  basis.push(`${PTS_MIN_ROUNDS} to ${PTS_MAX_ROUNDS} rounds of ${PTS_CELLS[plan.test]} cells of ${cell} s`);
  basis.push("matrix bytes are not known before a round runs: the minimum counts preconditioning only; the maximum counts every cell at the faster measured rate (an estimate, not a hard bound)");
  return {
    ok: true,
    wipcBytes,
    bytes: { min: wipcBytes + confBytes, max: bytesMax },
    hours: { min: hoursAt(PTS_MIN_ROUNDS), max: hoursAt(PTS_MAX_ROUNDS) },
    basis,
  };
}

/**
 * The newest measured rates for one target. `sameTarget` decides whether a saved run's drive is that target
 * (a drive letter, or PhysicalDriveN for a raw disk). Fixture runs never count.
 */
export function measuredRates(runs: readonly BenchRun[], sameTarget: (runDrive: string) => boolean): PtsRates {
  const out: PtsRates = { ...NO_PTS_RATES };
  const newest = runs.filter((run) => !run.fixture_only && sameTarget(run.drive)).sort((a, b) => b.when - a.when);
  for (const run of newest) {
    const when = `${run.label}, ${new Date(run.when).toLocaleDateString()}`;
    for (const r of run.results ?? []) {
      const bps = r.median_mbps ?? r.mbps;
      if (out.seqBps == null && r.seq && r.read_pct === 0 && r.bs >= SEQ_MIN_BS && bps > 0) {
        out.seqBps = bps;
        out.seqSource = when;
      }
      if (out.rand4kIops == null && !r.seq && r.read_pct === 0 && r.bs === CONFIDENCE_BS && r.iops > 0) {
        out.rand4kIops = r.iops;
        out.randSource = when;
      }
    }
  }
  return out;
}
