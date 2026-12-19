import { base, cdmRows } from "../kit";
import type { Benchmark } from "../kit";

export const benchmark: Benchmark = {
  ...base("Standard SSD Suite (read/write)", cdmRows([100, 0]), { size_mb: 1024, repeat: 3, gap_ms: 1000, headline_policy: "median", affinity: "none" }),
  id: "cdm-read-write",
  lane: "consumer",
  summary: "Standard 4-corner suite: SEQ 1M Q8, SEQ 128K Q32, RND 4K Q16T16, RND 4K Q1, read then write.",
};
