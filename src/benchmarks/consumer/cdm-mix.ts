import { base, cdmRows } from "../kit";
import type { Benchmark } from "../kit";

export const benchmark: Benchmark = {
  ...base("Standard SSD Suite (mix 70/30)", cdmRows([70]), { size_mb: 1024, repeat: 3, gap_ms: 1000, headline_policy: "median", affinity: "none" }),
  id: "cdm-mix",
  lane: "consumer",
  summary: "Same four standard rows at a 70/30 read/write mix.",
};
