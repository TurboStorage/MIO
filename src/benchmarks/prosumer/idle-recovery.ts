import { base, row, KB } from "../kit";
import type { Benchmark } from "../kit";

export const benchmark: Benchmark = {
  ...base(
  "Tom's: idle recovery (0s–300s gaps)",
  [
    row({ name: "Precondition write burst", bs: 4 * KB, qd: 256, threads: 1, read: 0, secs: 30, pre: true }),
    ...[0, 5, 15, 60, 300].map((d) => row({ name: `10s burst after ${d}s idle`, bs: 4 * KB, qd: 256, threads: 1, read: 0, secs: 10, delay_s: d })),
  ],
  { size_mb: 4096, gap_ms: 0 },
),
  id: "idle-recovery",
  lane: "prosumer",
  summary: "Burst writes after 0 s to 300 s idle gaps: how fast the drive frees its cache and recovers.",
  sources: [
    "SNIA PTS 2.0.2 §11 Host Idle Recovery (spec/SNIA-SSS-PTS-2.0.2.txt, pp.54-60, checked round 2): purge, pre-conditioning to steady state (4K 100 % random writes, at most 25 rounds), then idle gaps of 5, 10, 15, 25 and 50 s, each after 5 s of access, then 1800 s of re-establishing access.",
    "The 0, 5, 15, 60 and 300 s gaps and the 30 s precondition are MapIO's own choice; no source is cited for them.",
  ],
  caveats: [
    "This is not the PTS HIR test: it has no purge, no steady-state check, and gaps of 0 to 300 s where PTS uses 5 to 50 s.",
    "The precondition write is a pre row, shown and left out of the curves.",
  ],
};
