import { base, row, KB } from "../kit";
import type { Benchmark } from "../kit";

export const benchmark: Benchmark = {
  ...base(
  "Tom's: write-to-read recovery",
  [
    row({ name: "Write burst (4K Q256)", bs: 4 * KB, qd: 256, threads: 1, read: 0, secs: 60, pre: true }),
    row({ name: "4K Q1 read recovery (4 min)", bs: 4 * KB, qd: 1, threads: 1, read: 100, secs: 240, delay_s: 0 }),
  ],
  { size_mb: 4096, gap_ms: 0 },
),
  id: "write-to-read-recovery",
  lane: "prosumer",
  summary: "A hard write burst, then 4 minutes of 4K Q1 reads: does read latency recover after the drive was busy writing.",
  sources: [
    "SNIA PTS 2.0.2 §12 Cross Stimulus Recovery (spec/SNIA-SSS-PTS-2.0.2.txt, pp.61-62, checked round 2): purge, then access groups of 100 % write stimuli of 8 h, 6 h and 8 h, with recovery measured between groups. Not this preset.",
    "The 60 s 4K Q256 write burst and the 240 s 4K Q1 read window are MapIO's own choice; no source is cited for them.",
  ],
  caveats: [
    "Not the PTS XSR test: no purge, no steady-state check, and minute-scale stimuli where PTS uses multi-hour access groups.",
    "The write burst is a pre row, shown and left out of the curves.",
  ],
};
