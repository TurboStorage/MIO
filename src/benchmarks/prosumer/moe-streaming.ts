import { base, row, KB, MB } from "../kit";
import type { Benchmark } from "../kit";

// Expert sizes: Qwen3-30B-A3B ~3 MB per expert per tensor; ~2.0-4.9 MB for the large 512-expert models (derived from the HF blog).
export const benchmark: Benchmark = {
  ...base(
    "Local AI: MoE expert streaming",
    [
      row({ name: "Experts 2M, uniform, Q16", bs: 2 * MB, qd: 16, threads: 1, read: 100, secs: 45, ramp: 5 }),
      row({ name: "Experts 4M, uniform, Q16", bs: 4 * MB, qd: 16, threads: 1, read: 100, secs: 45, ramp: 5 }),
      row({ name: "Experts 4M, hot set (zipf 1.2, assumed), Q16", bs: 4 * MB, qd: 16, threads: 1, read: 100, secs: 45, ramp: 5, dist: "zipf:1.2" }),
      row({ name: "Sparse rows 32K, 32 threads (LLM in a flash)", bs: 32 * KB, qd: 1, threads: 32, read: 100, secs: 30, ramp: 3 }),
      row({ name: "Contrast: dense sequential 1M, Q8", seq: true, bs: MB, qd: 8, threads: 1, read: 100, secs: 1, stop: "bytes", stopVal: 8192, cap: 900 }),
    ],
    { size_mb: 16384 },
  ),
  id: "moe-streaming",
  lane: "prosumer",
  summary: "Pattern approximation: reading mixture-of-experts weights using expert-sized random reads, with and without a hot set, against plain sequential. No matching application capture is recorded yet.",
  sources: [
    "Round 2: NOT FOUND. Expert size ~3 MB per tensor and 8 active experts for Qwen3-30B-A3B are attributed to llama.cpp discussion #27149; the page body did not load, so these values are unconfirmed.",
    "Round 2: NOT FOUND. Expert sizes of ~4.9 MB (FP8) and ~2.0 MB (3-bit) are not in the Hugging Face blog text checked; unconfirmed.",
    "One aligned read per expert, batched: CONFIRMED, arXiv 2609.18110 (one aligned, directly accessible block per expert). Round 2 CORRECTED: Hugging Face Transformers PR #50717 prepare_experts_offload defaults io_threads to 4, not 8 (docstring: 'io_threads (int, defaults to 4)'); one contiguous read per expert holds only on the quantized or expert_source path.",
    "32 KiB+ random reads on 32 threads: LLM in a flash, arXiv 2312.11514",
  ],
  caveats: [
    "Expert skew is not established. MoE-Infinity found skew within one request but uniform use across many requests. The zipf 1.2 row is an assumption; the uniform rows are the safer reading.",
    "Strata (Niko1221/Strata) keeps experts in RAM and VRAM and reads the SSD only in its Unsloth Q4 mode, so it is not a pure SSD-expert workload.",
    "A real hot set shifts with the prompt. A fixed zipf distribution overstates how cacheable it is.",
  ],
};
