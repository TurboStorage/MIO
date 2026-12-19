import { base, row, KB } from "../kit";
import type { Benchmark } from "../kit";

// MapIO's own mixed service-class profile. The SNIA management API defines no test procedure, so this
// profile carries no SNIA label (its tiers, its 2x preconditioning and its steady-state rule are MapIO's choices).
export const benchmark: Benchmark = {
  ...base(
    "MapIO Mixed Service-Class Profile (32 GiB span)",
    [
      row({ name: "Preconditioning: 2x 128K sequential writes", seq: true, bs: 128 * KB, read: 0, qd: 32, threads: 1, stop: "bytes", stopVal: 65536, cap: 3600, pre: true }),
      row({ name: "OLTP 8K 70/30 random steady", seq: false, bs: 8 * KB, read: 70, qd: 16, threads: 4, stop: "steady", stopVal: 60, cap: 1500 }),
      row({ name: "Metadata 4K 50/50 random steady", seq: false, bs: 4 * KB, read: 50, qd: 8, threads: 4, stop: "steady", stopVal: 60, cap: 1500 }),
      row({ name: "VDI / Boot 16K 80/20 random steady", seq: false, bs: 16 * KB, read: 80, qd: 16, threads: 2, stop: "steady", stopVal: 60, cap: 1500 }),
      row({ name: "Streaming 128K 80/20 seq steady", seq: true, bs: 128 * KB, read: 80, qd: 32, threads: 2, stop: "steady", stopVal: 60, cap: 1500 }),
    ],
    { size_mb: 32768, secs: 60, gap_ms: 0, repeat: 1, headline_policy: "median" },
  ),
  id: "mapio-service-class-mixed",
  lane: "enterprise",
  summary: "MapIO's own mixed service-class profile (32 GiB span), not a SNIA test: 2x 128K preconditioning, then steady-state OLTP, Metadata, VDI and Streaming tiers.",
  caveats: [
    "Not a SNIA or PTS test: the tiers, the 2x preconditioning and the steady-state rule are MapIO's own.",
    "The tier time caps (1500 s and 3600 s) are MapIO safety stops, not in any spec.",
  ],
};
