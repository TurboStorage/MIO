import { base, row, KB } from "./kit";
import type { Profile, Row } from "../benchProfile";

/** Hard aggregate ceiling used by reviewer workflows to keep time-based writes finite. */
export const REVIEWER_WRITE_RATE_CAP_MBPS = 25_000;

/** Add an engine-enforced aggregate throughput ceiling to every write-containing reviewer row. */
export function boundReviewerWriteRate(profile: Profile): Profile {
  return {
    ...profile,
    rows: profile.rows.map((r) => r.read < 100 && r.stop !== "bytes" && r.rate_mbps == null && r.rate_iops == null
      ? { ...r, rate_mbps: REVIEWER_WRITE_RATE_CAP_MBPS }
      : r),
  };
}

const matrix = (name: string, rows: Row[], secs: number, size_mb = 4096): Profile => base(name, rows, {
  size_mb,
  secs,
  repeat: 1,
  gap_ms: 0,
  headline_policy: "median",
});

/** Four workload corners; queue settings are MapIO defaults where Tom's method leaves them open. */
export const enterpriseFourCorners = matrix("Tom's Enterprise · four corners (MapIO)", [
  row({ name: "4K random read · total QD256", seq: false, bs: 4 * KB, read: 100, qd: 32, threads: 8 }),
  row({ name: "4K random write · total QD256", seq: false, bs: 4 * KB, read: 0, qd: 32, threads: 8 }),
  ...[128, 1024].flatMap((k) => [100, 0].map((read) =>
    row({ name: `${k === 1024 ? "1M" : "128K"} sequential ${read === 100 ? "read" : "write"} · QD64`, seq: true, bs: k * KB, read, qd: 64, threads: 1 }),
  )),
], 30);

export const enterpriseExpressSweep = matrix("Tom's Enterprise Express · bounded 4K mixed sweep (MapIO)", [
  ...[1, 16, 64, 256].flatMap((qd) => [100, 70, 0].map((read) =>
    row({ name: `4K random ${read}% read · QD${qd}`, seq: false, bs: 4 * KB, read, qd, threads: 1 }),
  )),
], 10);

/** Bounded random/mixed matrix spanning block size, access mix and queue depth. */
export const enterpriseRandomMixedSweep = matrix("Tom's Enterprise · random and mixed sweep (MapIO)", [
  ...[4, 8].flatMap((k) => [1, 2, 4, 8, 16, 32, 64, 128, 256, 512, 1024, 2048, 4096].flatMap((qd) => [95, 90, 70, 50, 10, 5].map((read) =>
    row({ name: `${k}K random ${read}% read · QD${qd}`, seq: false, bs: k * KB, read, qd, threads: 1 }),
  ))),
], 5);

/** Keep the block-size comparison as its own matrix so it can be read independently of queue-depth sweeps. */
/** Tom's block sizes, 512 B to 1 MiB, as the rows name them. */
const TOM_BLOCKS = [512, KB, 2 * KB, 4 * KB, 8 * KB, 16 * KB, 32 * KB, 64 * KB, 128 * KB, 256 * KB, 512 * KB, 1024 * KB];
const blockName = (bs: number) => bs >= 1024 * KB ? "1M" : bs >= KB ? `${bs / KB}K` : `${bs}B`;

/** 512 B to 2 KiB rows run on a volume with 512-byte sectors; on a 4Kn volume they are skipped and named (skip_sub_sector_rows). */
export const enterpriseBlockSizeSweep: Profile = {
  ...matrix("Tom's Enterprise · block-size sweep (MapIO)", [
    ...TOM_BLOCKS.flatMap((bs) => [100, 0].map((read) =>
      row({ name: `${blockName(bs)} random ${read}% read · QD32×4`, seq: false, bs, read, qd: 32, threads: 4 }),
    )),
    row({ name: "512B random 100% read · total QD256", seq: false, bs: 512, read: 100, qd: 32, threads: 8 }),
  ], 5),
  skip_sub_sector_rows: true,
};

/** Article-shaped block sweep: total QD32, explicitly distinct from the existing QD32-per-worker workflow. */
export const enterpriseBlockSizeSweepTotalQd32: Profile = {
  ...matrix("Tom's Enterprise · block-size sweep · total QD32 (MapIO)", [
    ...TOM_BLOCKS.flatMap((bs) => [100, 0].map((read) =>
      row({ name: `${blockName(bs)} random ${read}% read · total QD32`, seq: false, bs, read, qd: 32, threads: 1 }),
    )),
  ], 30),
  skip_sub_sector_rows: true,
};

export const enterpriseStrictSteadyState = matrix("Tom's Enterprise · strict 4K random-write steady state (MapIO)", [
  row({ name: "4K random write · total QD256 · 6-minute rounds", seq: false, bs: 4 * KB, read: 0, qd: 256, threads: 1, secs: 360, stop: "steady", stopVal: 360, cap: 10_800 }),
], 360);

export const enterpriseRandomWriteRecheck = matrix("Tom's Enterprise · long-gap random-write recheck (MapIO)", [
  row({ name: "4K random write · total QD256 · after 1-hour idle gap", seq: false, bs: 4 * KB, read: 0, qd: 32, threads: 8, secs: 30, delay_s: 3600 }),
], 30);

export const enterpriseSequentialSweep = matrix("Tom's Enterprise · sequential sweep (MapIO)", [
  ...[128, 1024].flatMap((k) => [1, 2, 4, 8, 16, 32, 64, 128, 256, 512, 1024, 2048, 4096].flatMap((qd) => [100, 0].map((read) =>
    row({ name: `${k === 1024 ? "1M" : "128K"} sequential ${read === 100 ? "read" : "write"} · QD${qd}`, seq: true, bs: k * KB, read, qd, threads: 1 }),
  ))),
], 30);

export const enterpriseTailLatency = matrix("Tom's Enterprise · tail latency (MapIO)", [
  ...[4, 8].flatMap((k) => [1, 4, 16].flatMap((qd) => [100, 0].map((read) =>
    row({ name: `${k}K random ${read === 100 ? "read" : "write"} · QD${qd} · 2-minute sample`, seq: false, bs: k * KB, read, qd, threads: 1, secs: 120 }),
  ))),
], 120);

export const enterpriseSustainedRandomWrite = matrix("Tom's Enterprise · 1-hour steady 4K random write (MapIO)", [
  row({ name: "4K random write · total QD256 · 1 hour", seq: false, bs: 4 * KB, read: 0, qd: 256, threads: 1, secs: 3600 }),
], 3600);

export const enterpriseWriteReadRecovery = matrix("Tom's Enterprise · write-to-read recovery (MapIO)", [
  row({ name: "4K random write · QD256 · 30s ramp + 2-minute load", seq: false, bs: 4 * KB, read: 0, qd: 256, threads: 1, ramp: 30, secs: 120 }),
  row({ name: "4K random read · QD1 · 4-minute recovery timeline", seq: false, bs: 4 * KB, read: 100, qd: 1, threads: 1, secs: 240 }),
], 240);

export const enterpriseIdleRecoveryForGap = (delay_s: number): Profile => matrix(`Tom's Enterprise · idle recovery after ${delay_s}s (MapIO)`, [
  row({ name: "4K random write · QD256 · 1-minute conditioning", seq: false, bs: 4 * KB, read: 0, qd: 256, threads: 1, secs: 60, pre: true }),
  row({ name: `4K QD256 write burst after ${delay_s}s idle`, seq: false, bs: 4 * KB, read: 0, qd: 256, threads: 1, secs: 10, delay_s }),
], 70);

/** Tom's 15-minute sustained-write window followed by fixed recovery probes in the same run. */
export const sustainedWriteAndRecovery = matrix("Tom's · 15-minute sequential write and recovery (MapIO)", [
  row({ name: "15-minute 128K sequential write", seq: true, bs: 128 * KB, read: 0, qd: 32, threads: 1, secs: 900 }),
  ...[0, 5, 15, 60, 300].map((delay_s) => row({ name: `4K QD1 read recovery after ${delay_s}s idle`, seq: false, bs: 4 * KB, read: 100, qd: 1, threads: 1, secs: 10, delay_s })),
], 900);

export const consumerTransferSweep = matrix("Tom's Consumer · transfer-size sweep (MapIO)", [
  ...[4, 16, 64, 128, 1024].flatMap((k) => [100, 0].map((read) =>
    row({ name: `${k === 1024 ? "1M" : `${k}K`} sequential ${read === 100 ? "read" : "write"} · QD1`, seq: true, bs: k * KB, read, qd: 1, threads: 1 }),
  )),
], 10, 1024);

/** Keep a 15-minute write and the ensuing idle recovery in one saved attempt and time series. */
export const consumerSustainedWriteAndRecoveryForGap = (delay_s: number): Profile => matrix(`Tom's Consumer · 15-minute write and ${delay_s}s idle read recovery (MapIO)`, [
  row({ name: "15-minute 128K sequential write", seq: true, bs: 128 * KB, read: 0, qd: 8, threads: 1, secs: 900 }),
  row({ name: `4K random read · QD1 · recovery after ${delay_s}s idle`, seq: false, bs: 4 * KB, read: 100, qd: 1, threads: 1, secs: 10, delay_s }),
], 910, 1024);

export const REVIEWER_PROFILE_DEFAULTS = {
  strictSteadyState: { qd: 256, threads: 1, roundSeconds: 360, requiredRounds: 5, maxRangePct: 2, maxTrendPct: 1, cutoffSeconds: 10_800 },
  consumerSustainedWriteSeconds: 900,
  /** Existing PTS verdict is retained separately from the stricter MapIO steady-state verdict. */
  strictVerdict: "MapIO 2% range / 1% trend; PTS verdict reported independently",
} as const;
