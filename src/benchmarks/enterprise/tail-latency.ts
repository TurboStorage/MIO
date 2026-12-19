import { base, row, precondStep, KB } from "../kit";
import type { Benchmark } from "../kit";

// Span 256 GiB (lane rule). Each run is stopped by its op count (1,000,000 I/Os) and bounded by cap 14400 s (the
// assistant schema's maximum). secs: 1 is only the minimum run length: stop "ops" ends the run at max(1 s, 1M ops).
// The row sets its own cap so a slow drive cannot run the 1M ops for longer than the preset intends (no default cap applies).
// Precondition: SNIA PTS 2.0.2 §9.2 (LAT) step 2.1-2.2: OIO/thread 1, TC 1, then 2X user capacity of sequential writes
// (128 KiB or 1024 KiB, the spec allows either; 128 KiB is chosen here). The span stands in for user capacity.
const SPAN_MIB = 262144;

export const benchmark: Benchmark = {
  ...base(
  "Enterprise: tail latency (five nines)",
  [
    precondStep({ name: "Precondition: PTS LAT 2X span of 128K sequential writes, QD1 x 1 thread", seq: true, bs: 128 * KB, qd: 1, threads: 1, read: 0, stop: "bytes", stopVal: 2 * SPAN_MIB, secs: 1, cap: 14400 }),
    ...[4, 8].flatMap((k) => [1, 4, 16].flatMap((q) => [100, 0].map((r) => row({ bs: k * KB, qd: q, read: r, secs: 1, stop: "ops" as const, stopVal: 1_000_000, cap: 14400 })))),
  ],
  { size_mb: SPAN_MIB },
),
  id: "tail-latency",
  lane: "enterprise",
  summary: "Five-nines latency: 4K and 8K at Q1/4/16, one million operations each, after the PTS latency test's workload-independent precondition (2X span of 128K sequential writes at QD1).",
  sources: [
    "SNIA PTS 2.0.2 §9.2 LAT pseudo code, steps 1-2 (purge, then 2.1 OIO/thread 1 and TC 1, 2.2 2X user capacity of 128 KiB or 1024 KiB SEQ writes): spec\\SNIA-SSS-PTS-2.0.2.txt p.42 (checked in round 2)",
    "SNIA PTS 2.0.2 §9.2 step 3: workload-dependent pre-conditioning loop (1-minute rounds per R/W mix and block size, until steady state, at most 25 rounds): NOT reproduced, see caveats",
    "Lane rules (tails p99 to p99.99, large spans): src/benchmarks/kit.ts LANES 'enterprise'",
    "Stop and cap mapping: src/benchProfile.ts toTest (stop 'ops' sets min_ops; no cap means no time limit); runner.rs run loop (secs and min_ops must both hold, or the cap ends the run)",
  ],
  caveats: [
    "A run that hits its cap ends early with no separate flag in the result; check the recorded op count is 1,000,000 before reading the tail.",
    "PTS §9.2 runs its workload-dependent loop until steady state before it measures. These rows measure directly after the 2X precondition, so they are not PTS-steady-state measurements.",
    "Purge (§9.2 step 1) is not run: a file target cannot be purged. The 2X precondition is the only state step.",
    "The span (256 GiB) stands in for the drive's user capacity, so 2X is over the span.",
    "The five-nines tails are MapIO's choice of percentiles and op counts (PTS does not set them for this preset).",
  ],
};
