import { base, row, KB } from "../kit";
import type { Benchmark } from "../kit";

const spansMb = [64, 256, 1024, 4096];

/** Maps response changes over active address span; it does not identify which cache layer caused them. */
export const benchmark: Benchmark = {
  ...base(
    "Locality response fingerprint · 4K random reads",
    spansMb.flatMap((rangeMb) => [
      row({ name: `4K random read · ${rangeMb} MiB active range · QD1`, bs: 4 * KB, read: 100, qd: 1, threads: 1, secs: 30, ramp: 5, range_mb: rangeMb }),
      row({ name: `4K random read · ${rangeMb} MiB active range · QD32`, bs: 4 * KB, read: 100, qd: 32, threads: 1, secs: 30, ramp: 5, range_mb: rangeMb }),
    ]),
    { size_mb: 4096, repeat: 3, headline_policy: "median", seed: 8675309 },
  ),
  id: "locality-response-fingerprint",
  lane: "prosumer",
  summary: "Maps throughput and latency as a uniform random-read working set grows from 64 MiB to 4 GiB, at QD1 and QD32. A change point is a locality response, not proof of a particular cache size.",
  sources: [
    "MapIO active-range controls: src-tauri/src/bench/spec.rs and src-tauri/src/bench/offsets.rs",
    "MapIO per-second latency and throughput series: src-tauri/src/bench/result.rs",
  ],
  caveats: [
    "The 4 GiB test file is prepared before measurement; use an allocated, validated target and keep the target class consistent across runs.",
    "Unbuffered file I/O reduces OS page-cache effects but does not bypass controller, device, mapping, or firmware caches. A knee cannot be attributed to NAND, SLC, DRAM, or FTL without independent evidence.",
    "The fixed seed makes the address sequence repeatable, but repeat with multiple seeds to avoid overfitting to one address order. Randomize row order when comparing cohorts to reduce run-order and thermal bias.",
    "Run long enough to stabilize each point and inspect per-second telemetry, temperature, and host limits; these short rows are a diagnostic sweep, not an endurance or steady-state result.",
  ],
};
