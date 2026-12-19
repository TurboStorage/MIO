import { base, row, KB, MB } from "../kit";
import type { Benchmark } from "../kit";

export const benchmark: Benchmark = {
  ...base(
  "Quick check",
  [row({ seq: true, bs: MB, qd: 8, read: 100 }), row({ seq: true, bs: MB, qd: 8, read: 0 }), row({ bs: 4 * KB, qd: 32, read: 100 }), row({ bs: 4 * KB, qd: 1, read: 100 })],
  { secs: 3 },
),
  id: "quick-check",
  lane: "consumer",
  summary: "Four 3-second tests for a first look: sequential read/write and 4K random Q32 and Q1.",
};
