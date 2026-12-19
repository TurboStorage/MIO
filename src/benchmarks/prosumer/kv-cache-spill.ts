import { base, row, MB } from "../kit";
import type { Benchmark } from "../kit";

// KV bytes per token for Llama-3.1-8B = 131,072 (MLPerf kv_cache_benchmark DESIGN.md).
// 16-token block = 2 MiB; llm-d default 256 tokens per file = 32 MiB; a ~2,000-token chat entry = ~250 MiB.
const kv = (name: string, bs: number, threads: number) =>
  row({ name, bs, qd: 1, threads, read: 80, secs: 60, ramp: 5 });

export const benchmark: Benchmark = {
  ...base(
    "Local AI: KV cache offload to SSD (Llama-3.1-8B sizes)",
    [
      kv("vLLM block chunk: 2M, 8 threads", 2 * MB, 8),
      kv("llm-d file chunk: 32M, 16 threads", 32 * MB, 16),
      kv("whole chat entry: 64M, 8 threads", 64 * MB, 8),
    ],
    { size_mb: 16384 },
  ),
  id: "kv-cache-spill",
  lane: "prosumer",
  summary: "Pattern approximation: random reads and writes at chunk sizes intended to represent KV-cache offload for an 8B model. The friend’s KV-suite details and a matching capture are not available yet.",
  sources: [
    "Bytes per token 131,072 for Llama-3.1-8B: MLPerf Storage v3.0 kv_cache_benchmark DESIGN.md (tag v3.0, 2026-09-17)",
    "vLLM tiered offload: one chunk per GPU block, filesystem tier (vllm.ai blog 2026-09-10); 16-token block of 8B = 2 MiB (derived)",
    "llm-d filesystem backend: 256 tokens per file default, 64 threads per GPU in the example (derived 32 MiB at 8B)",
  ],
  caveats: [
    "The 80% read share is a guess inside the 70-90% range seen in the MLPerf example; no source fixes it.",
    "Real engines always have DRAM as the first tier, so the SSD sees only what falls out of RAM. Treat this as the SSD's side of the traffic.",
    "Largest chunk here is 64M because MapIO caps one block at 64 MiB.",
  ],
};
