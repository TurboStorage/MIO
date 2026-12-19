import { base, row, KB } from "../kit";
import type { Benchmark } from "../kit";

// Span 256 GiB (lane rule: large spans, kit.ts; the same span as the other enterprise presets). The PTS write-saturation
// test (WSAT, §10.2) is the closest PTS test: purge, then continuous RND 4 KiB writes. It has no pre-conditioning step
// other than the purge, which a file target cannot run, so the row starts from the file's current state.
const SPAN_MIB = 262144;

export const benchmark: Benchmark = {
  ...base("Enterprise: steady-state random write", [
    row({ name: "Steady-state 4K random write, Q256", bs: 4 * KB, qd: 256, read: 0, secs: 60, stop: "steady", stopVal: 10, cap: 1800 }),
  ], { size_mb: SPAN_MIB }),
  id: "steady-state-random-write",
  lane: "enterprise",
  summary: "4K Q256 random writes from the file's current state, held until MapIO's strict steady-state rule holds. Not a PTS purge-then-WSAT run.",
  sources: [
    "SNIA PTS 2.0.2 §10.1-10.2 WSAT (write saturation): purge, then RND 4 KiB writes until 4X user capacity is written, 6 hours, or a five-round steady state (§10.3.2): spec\\SNIA-SSS-PTS-2.0.2.txt p.48 (checked in round 2)",
    "SNIA PTS 2.0.2 §2.1.24 Steady State: range at most 20 % of the average and best-fit slope excursion at most 10 % of the average, over the measurement window (checked in round 2)",
    "MapIO steady rule: src/benchmarks/kit.ts row stop 'steady' (stopVal = round seconds); engine verdict string in src-tauri/src/bench/runner.rs (five consecutive rounds, range at most 2 %, linear trend at most 1 %)",
    "Lane rules (large spans; tails and spread): src/benchmarks/kit.ts LANES 'enterprise'",
  ],
  caveats: [
    "Round 2: the round-1 precondition (2x span of 4K random writes at QD256) is removed. PTS WSAT has no workload-independent precondition; the only prior step is the purge.",
    "Not run from a purge: a file target cannot be purged, so the row starts from the file's current state. Read the first rounds as transient, not PTS FOB behaviour.",
    "The PTS limits (4X user capacity or 6 hours, whichever first) are not applied. The run ends at MapIO's steady rule or the 1800 s cap; the cap is a MapIO limit, not a PTS one.",
    "The steady rule here is MapIO's own strict check (2 % range, 1 % trend over five rounds). PTS 2.1.24 is looser (20 % range, 10 % slope). The verdicts differ; both are not reported as one.",
    "Queue depth 256 is MapIO's choice. PTS recommends QD32 with TC4 for PTS-E (§10.2 step 2.1.2-2.1.3) and leaves the values to the test operator.",
    "Needs about 256 GiB free on the target.",
  ],
};
