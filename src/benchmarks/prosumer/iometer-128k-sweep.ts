import { base, row, sweep, KB } from "../kit";
import type { Benchmark } from "../kit";

export const benchmark: Benchmark = {
  ...base("128K sequential queue-depth sweep", sweep(row({ seq: true, bs: 128 * KB }), [], [1, 2, 4, 8, 16, 32, 64, 128, 256], [], [0, 50, 100]), { size_mb: 1024, secs: 10 }),
  id: "iometer-128k-sweep",
  lane: "prosumer",
  summary: "Queue-depth sweep of 128K sequential I/O: queue depths 1 to 256 at 0/50/100% read.",
};
