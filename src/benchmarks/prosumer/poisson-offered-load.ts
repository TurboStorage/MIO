import { base, row, KB } from "../kit";
import type { Benchmark } from "../kit";

export const benchmark: Benchmark = {
  ...base(
    "Poisson offered load · 4K random 70/30",
    [row({
      name: "Poisson arrivals · 10,000 offered IOPS · 4K random 70/30",
      bs: 4 * KB,
      read: 70,
      qd: 32,
      threads: 4,
      secs: 120,
      ramp: 30,
      rate_iops: 10_000,
      arrival: "poisson",
    })],
    { size_mb: 4096, repeat: 3, headline_policy: "median" },
  ),
  id: "poisson-offered-load",
  lane: "prosumer",
  summary: "A bounded Poisson-arrival 4K random 70/30 workload. The configured IOPS value is total offered load divided across four workers; compare with the fixed-arrival profile at the same rate to study arrival-pattern sensitivity.",
  sources: [
    "fio 3.43 rate_process=poisson option: https://github.com/axboe/fio/blob/fio-3.43/HOWTO.rst (rate_process, line 3721 in the fetched file, fetched 2026-12-12): poisson submits at a Poisson process, lambda = 10^6 / IOPS. The old line range #L4109-L4116 was wrong.",
    "MapIO pacer and intended-arrival accounting: src-tauri/src/bench/worker.rs",
  ],
  caveats: [
    "10,000 IOPS is a starting point, not a universal safe or saturating rate; select a shared absolute rate from a measured unpaced pilot before comparing drives.",
    "This is one paced stream. MapIO does not yet launch an interfering writer concurrently against the same target for latency-under-load QoS.",
    "Poisson pacing and fio's rate_process=poisson are conceptually related but are not claimed to be bit-for-bit scheduler or result parity.",
  ],
};
