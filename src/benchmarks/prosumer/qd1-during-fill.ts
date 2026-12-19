import { base, row, KB, MB } from "../kit";
import type { Benchmark } from "../kit";

export const benchmark: Benchmark = {
  ...base(
    "QD1 4K read latency during sequential write fill",
    [
      row({ name: "1M sequential write fill (byte-bounded)", seq: true, bs: MB, qd: 32, threads: 1, read: 0, secs: 5, stop: "bytes", stopVal: 32768 }),
      row({ name: "QD1 4K random read on written region (op-bounded)", seq: false, bs: 4 * KB, qd: 1, threads: 1, read: 100, secs: 5, stop: "ops", stopVal: 100000 }),
    ],
    { size_mb: 16384, gap_ms: 0, repeat: 1 },
  ),
  id: "qd1-during-fill",
  lane: "prosumer",
  summary: "Measures QD1 4 KiB random-read tail latency alongside and after heavy sequential writes, bounded strictly by bytes/ops and written LBAs.",
};
