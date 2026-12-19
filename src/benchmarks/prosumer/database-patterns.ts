import { base, row, KB } from "../kit";
import type { Benchmark } from "../kit";

export const benchmark: Benchmark = {
  ...base(
  "Tom's: database patterns",
  [
    row({ name: "DB log write (4K Q1 sync)", seq: true, bs: 4 * KB, qd: 1, threads: 1, read: 0, secs: 30, flush: true }),
    row({ name: "DB OLTP (8K 70/30 Q16)", bs: 8 * KB, qd: 16, threads: 1, read: 70, secs: 60 }),
    row({ name: "DB table scan (256K seq read)", seq: true, bs: 256 * KB, qd: 8, threads: 1, read: 100, secs: 30 }),
  ],
  { size_mb: 4096 },
),
  id: "database-patterns",
  lane: "prosumer",
  summary: "DB log write (4K Q1 sync), OLTP (8K 70/30 Q16), table scan (256K sequential).",
  sources: [
    "MapIO's own profile. No source is cited for these numbers: the round-1 audit names the 'Tom's' family only, and no article value was located for these rows (round 2).",
    "Flush row: src/benchmarks/kit.ts row option flush (FlushFileBuffers after each write), engine behaviour in src-tauri/src/bench/runner.rs",
  ],
  caveats: [
    "Values are MapIO's choice for the three shapes in the summary: 4K sync log writes at QD1, 8K 70/30 at QD16, 256K sequential reads at QD8. They are not a measured database workload.",
    "The 4 GiB test file is MapIO's size, not a database size.",
  ],
};
