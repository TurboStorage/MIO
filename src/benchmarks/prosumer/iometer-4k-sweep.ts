import { base, row, sweep, KB } from "../kit";
import type { Benchmark } from "../kit";

export const benchmark: Benchmark = {
  ...base("4K random queue-depth sweep", sweep(row({ bs: 4 * KB }), [], [1, 4, 16, 64, 256], [], [0, 10, 20, 30, 40, 50, 60, 70, 80, 90, 100]), { size_mb: 1024, secs: 10 }),
  id: "iometer-4k-sweep",
  lane: "prosumer",
  summary: "Queue-depth sweep of 4K random I/O: queue depths 1 to 256 against read mixes 0 to 100%.",
};
