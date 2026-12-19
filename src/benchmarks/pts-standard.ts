import type { PtsPlan } from "../types";
import type { Profile, Row } from "../benchProfile";
import { base, row, KB, MB } from "./kit.ts";
import type { Benchmark } from "./kit.ts";

// ---------------------------------------------------------------- SNIA PTS 2.0.2

/** The standard's matrices, in its loop order (pseudo code 7.2, 8.2, 9.2, 10.2). The engine (pts.rs) runs them. */
export const PTS_IOPS_RW = [100, 95, 65, 50, 35, 5, 0];
export const PTS_IOPS_BS = [1024 * KB, 128 * KB, 64 * KB, 32 * KB, 16 * KB, 8 * KB, 4 * KB, 512];
export const PTS_LAT_RW = [100, 65, 0];
export const PTS_LAT_BS = [8 * KB, 4 * KB, 512];

export function ptsQdTc(plan: PtsPlan): [number, number] {
  const ent = (plan.class ?? "enterprise") === "enterprise";
  if (plan.test === "iops" || plan.test === "wsat") return [plan.qd ?? (ent ? 32 : 16), plan.threads ?? (ent ? 4 : 2)];
  if (plan.test === "host_idle_recovery") return [plan.qd ?? (ent ? 32 : 16), plan.threads ?? (ent ? 4 : 2)];
  // CBW (13.2 3.1.2 and 3.1.3) and DIRTH (14.2 step 2.1, 14.3 2.1.2): QD 32, TC 32 for the pre-conditioning and the pre-writes.
  if (plan.test === "composite_block_size" || plan.test === "dirth") return [plan.qd ?? 32, plan.threads ?? 32];
  if (plan.test === "latency") return [1, 1];
  return [plan.qd ?? 32, 1];
}

/** Clause 11 wait states (name, idle seconds after each 5 s write burst) and clause 12 segments (sequential, block size, minimum hours). */
export const PTS_HIR_STATES: [string, number][] = [["WS1", 5], ["WS2", 10], ["WS3", 15], ["WS5", 25], ["WS10", 50]];
export const PTS_XSR_SEGMENTS: { name: string; seq: boolean; bs: number; hours: number }[] = [
  { name: "Group 1 SEQ 1024 KiB W", seq: true, bs: MB, hours: 8 },
  { name: "Group 2 RND 8 KiB W", seq: false, bs: 8 * KB, hours: 6 },
  { name: "Group 3 SEQ 1024 KiB W", seq: true, bs: MB, hours: 8 },
];

/** One round of the test as display rows (the engine builds the real steps; these show the matrix). */
export function ptsRoundRows(plan: PtsPlan): Row[] {
  const [qd, threads] = ptsQdTc(plan);
  const r = (seq: boolean, bs: number, read: number) => row({ seq, bs, read, qd, threads, secs: 60 });
  switch (plan.test) {
    case "iops":
      return PTS_IOPS_RW.flatMap((rw) => PTS_IOPS_BS.map((bs) => r(false, bs, rw)));
    case "throughput_128k":
      return [100, 0].map((rw) => r(true, 128 * KB, rw));
    case "throughput_1024k":
      return [100, 0].map((rw) => r(true, MB, rw));
    case "latency":
      return PTS_LAT_RW.flatMap((rw) => PTS_LAT_BS.map((bs) => r(false, bs, rw)));
    case "wsat":
      return [r(false, 4 * KB, 0)];
    // The display rows of the timed tests are the unit each step runs, not the whole schedule (the engine builds the steps,
    // and the wait-state and segment lengths are in the preset text): one 5 s write burst per wait-state cycle, and one
    // 1-minute logged cell per XSR segment.
    case "host_idle_recovery":
      return PTS_HIR_STATES.map(() => row({ seq: false, bs: 4 * KB, read: 0, qd, threads, secs: 5 }));
    case "cross_stimulus_recovery":
      return PTS_XSR_SEGMENTS.map((s) => row({ seq: s.seq, bs: s.bs, read: 0, qd, threads, secs: 60 }));
    // CBW (13.2 4.3.1): the 49 TC x QD cells in decreasing TOIO, equal TOIO with the higher TC first; each is 40/60 with the
    // Table 13-1 size mix (the row size is its largest size, 64 KiB). The pre-writes and histograms are the engine's steps.
    case "composite_block_size":
      return ptsSweepOrder().map(([tc, q]) => row({ seq: false, bs: 64 * KB, read: 40, qd: q, threads: tc, secs: 60 }));
    // DIRTH (14.3 3.3.1): the same 49 cells in the same order, each one access pattern (14.2 step 2.2; default RND 8 KiB RW65).
    case "dirth": {
      const bs = plan.access_bs ?? 8 * KB;
      const read = plan.access_read_pct ?? 65;
      return ptsSweepOrder().map(([tc, q]) => row({ seq: false, bs, read, qd: q, threads: tc, secs: 60 }));
    }
  }
}

/** The TC x QD sweep order of CBW (13.2 4.3.1) and DIRTH (14.3 3.3.1): decreasing TOIO, equal TOIO with the higher TC first. */
export function ptsSweepOrder(): [number, number][] {
  const vals = [32, 16, 8, 6, 4, 2, 1];
  return vals.flatMap((tc) => vals.map((q) => [tc, q] as [number, number])).sort((a, b) => b[0] * b[1] - a[0] * a[1] || b[0] - a[0]);
}

/** The official test name, its clause in the standard, and the test's own departures (report B.2 and B.3). */
const PTS_TESTS: { test: PtsPlan["test"]; title: string; clause: string; departures: string[] }[] = [
  {
    test: "iops",
    title: "IOPS Test",
    clause: "7",
    departures: ["7.3.6.3: no 3D IOPS plot."],
  },
  {
    test: "throughput_128k",
    title: "Throughput Test 128 KiB",
    clause: "8",
    departures: [],
  },
  {
    test: "throughput_1024k",
    title: "Throughput Test 1024 KiB",
    clause: "8",
    departures: [],
  },
  {
    test: "latency",
    title: "Latency Test",
    clause: "9",
    departures: [],
  },
  {
    test: "host_idle_recovery",
    title: "Host Idle Recovery Test",
    clause: "11",
    departures: [],
  },
  {
    test: "cross_stimulus_recovery",
    title: "Cross Stimulus Recovery Test",
    clause: "12",
    departures: [],
  },
  {
    test: "composite_block_size",
    title: "Composite Block Size Workload Test",
    clause: "13",
    departures: [],
  },
  {
    test: "dirth",
    title: "Demand Intensity / Response Time Histogram (DIRTH) Test",
    clause: "14",
    departures: [],
  },
  {
    test: "wsat",
    title: "Write Saturation Test",
    clause: "10",
    departures: ["10.3.3: no IOPS v TGBW and no IOPS v drive-writes plots."],
  },
];

/** The preset name: the official test name, then the standard and the class. */
export function ptsPresetName(title: string, cls: "enterprise" | "client"): string {
  return `${title}: SNIA PTS 2.0.2 (${cls === "enterprise" ? "Enterprise" : "Client"})`;
}

/** SNIA PTS 2.0.2 tests, Enterprise (write cache disabled, ActiveRange 100%) and Client (write cache enabled, 75%).
 * Meant for a raw drive (whole user capacity); on a file the run is recorded with that and every other departure
 * from the standard listed, and is not labelled a PTS result. */
export const PTS_PROFILES: Profile[] = (["enterprise", "client"] as const).flatMap((cls) =>
  PTS_TESTS.map(({ test, title }) => {
    const plan: PtsPlan = { test, class: cls };
    return base(ptsPresetName(title, cls), ptsRoundRows(plan), { pts: plan, secs: 60, gap_ms: 0, repeat: 1, pattern: "random", unbuffered: true, write_through: true });
  }),
);

const PTS_IDS: Record<PtsPlan["test"], string> = {
  iops: "pts-iops",
  throughput_128k: "pts-throughput-128k",
  throughput_1024k: "pts-throughput-1024k",
  latency: "pts-latency",
  wsat: "pts-write-saturation",
  host_idle_recovery: "pts-host-idle-recovery",
  cross_stimulus_recovery: "pts-cross-stimulus-recovery",
  // The id the plan asked for; the official title is "Composite Block Size Workload Test" (clause 13).
  composite_block_size: "pts-calibrated-blend-workload",
  dirth: "pts-demand-intensity",
};

/** The tests that run hours of sustained writes (clauses 11, 12, 13 and 14). */
const TIMED_TESTS: PtsPlan["test"][] = ["host_idle_recovery", "cross_stimulus_recovery", "composite_block_size", "dirth"];

/** The ten SNIA PTS 2.0.2 presets as catalog entries: ids pts-iops, pts-latency, ... for Enterprise; the same with -client for Client. */
export const PTS_BENCHMARKS: Benchmark[] = PTS_PROFILES.map((p) => {
  const plan = p.pts as PtsPlan;
  const client = plan.class === "client";
  const meta = PTS_TESTS.find((t) => t.test === plan.test)!;
  const classText = client ? "Client: write cache on, ActiveRange 75%" : "Enterprise: write cache off, ActiveRange 100%";
  const action = plan.test === "wsat"
    ? "The engine purges the drive, then writes 4 KiB random writes until 4x user capacity or 6 hours (no WIPC)."
    : plan.test === "host_idle_recovery"
      ? "The engine purges the drive, pre-conditions with RND 4 KiB writes over the ActiveRange, logged every minute, until the tracking rounds (the first minute, then one every 30 minutes) reach steady state or Round 25 stops the test (clause 11.2 step 3), then runs five wait states: 360 cycles of a 5 s write burst and an idle of 5, 10, 15, 25 or 50 s, each followed by 1800 s of writes back to baseline."
      : plan.test === "cross_stimulus_recovery"
        ? "The engine purges the drive, then runs three sustained segments: 8 h SEQ 1024 KiB writes, 6 h RND 8 KiB writes, 8 h SEQ 1024 KiB writes, logged every minute."
        : plan.test === "composite_block_size"
          ? "The engine purges the drive, writes WIPC, pre-conditions at R/W 0/100 to steady state, then runs the 49-cell TC x QD sweep (decreasing TOIO) with a pre-write before each round, to steady state. It then takes the MaxIOPS, MidIOPS and MinIOPS points and a 60-minute pre-write and 10-minute response-time histogram at each."
          : plan.test === "dirth"
            ? "The engine purges the drive, writes WIPC, pre-conditions at the access pattern (R/W 0/100) to steady state, then runs the 49-cell TC x QD sweep (decreasing TOIO) at the access pattern with a pre-write before each round, to steady state. It then takes the MaxIOPS, MinIOPS and MidIOPS points and a 60-minute pre-write and 10-minute response-time histogram at each."
            : "The engine purges the drive, writes WIPC, then runs rounds to steady state and reports the Measurement Window.";
  const timed = TIMED_TESTS.includes(plan.test);
  return {
    ...p,
    id: PTS_IDS[plan.test] + (client ? "-client" : ""),
    lane: "enterprise" as const,
    summary: `${meta.title}, clause ${meta.clause} of SNIA PTS 2.0.2 (${classText}). ${action}`,
    sources: ["SNIA SSS PTS 2.0.2: https://www.snia.org/sites/default/files/2025-02/SNIA-SSS-PTS-2.0.2.pdf"],
    caveats: [
      "Meant for a raw drive (the whole user capacity): the run purges it (destroys all data) and needs the ERASE confirmation. On a file the run is recorded and not labelled a PTS result.",
      ...(timed ? [`Long run: ${plan.test === "host_idle_recovery" ? "about 17.5 to 27.5 hours (pre-conditioning to steady state, then 15.5 hours of wait states)" : plan.test === "composite_block_size" || plan.test === "dirth" ? "at least about 10 hours after the WIPC (pre-conditioning, five rounds with pre-writes, three histograms), more up to the 25-round limit" : "22 hours minimum (8 h + 6 h + 8 h)"} of sustained writes.`] : []),
      "Every departure from the standard (small range, short cells, a purge that could not run, quiet gate skipped) is listed in the report.",
      ...meta.departures.map((d) => `Departs from PTS 2.0.2: ${d}`),
    ],
  };
});

/** SNIA PTS 2.0.2 tests the engine cannot execute. Empty: every clause MapIO lists runs through the engine (clause 14, DIRTH,
 * is a preset since `execute_dirth` in pts.rs runs it). A future clause the engine cannot run is listed here, not as a preset. */
export const PTS_NOT_RUNNABLE: { title: string; clause: string; status: "needs the engine to execute"; reason: string }[] = [];
