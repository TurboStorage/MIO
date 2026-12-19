import { base } from "../kit";
import type { Benchmark } from "../kit";

export const benchmark: Benchmark = {
  ...base("Empty (build your own)", []),
  id: "empty",
  lane: "custom",
  summary: "No tests. Start here to build your own.",
};
