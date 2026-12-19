import { base, row, MB } from "../kit";
import type { Benchmark } from "../kit";

// File sizes from the Hugging Face API (Llama-3.1-8B): Q4_K_M 4.92 GB, Q8_0 8.54 GB, BF16 16.06 GB.
// stopVal is MiB: 4.92e9 / 2^20 = 4692, 8.54e9 / 2^20 = 8144, 16.06e9 / 2^20 = 15316.
const load = (name: string, mib: number) =>
  row({ name, seq: true, bs: 2 * MB, qd: 32, threads: 1, read: 100, secs: 1, stop: "bytes", stopVal: mib, cap: 900 });

export const benchmark: Benchmark = {
  ...base(
    "Local AI: cold model load (8B Q4 / Q8 / BF16)",
    [
      load("Llama-3.1-8B Q4_K_M (4.9 GB)", 4692),
      load("Llama-3.1-8B Q8_0 (8.5 GB)", 8144),
      load("Llama-3.1-8B BF16 (16.1 GB)", 15316),
    ],
    { size_mb: 16384 },
  ),
  id: "llm-load-cold",
  lane: "consumer",
  summary: "Pattern approximation: time to read a model file cold from the drive, representing the disk part of starting Ollama / llama.cpp / vLLM with a local model. No matching application capture is recorded yet.",
  sources: [
    "Model file sizes: Hugging Face API, Llama-3.1-8B GGUF/safetensors, checked 2026-11-29",
    "Large sequential reads (2-16 MB, deep queue) are what fast loaders use: ServerlessLLM arXiv 2401.14351 (fio ceiling bs=4M iodepth=32 direct), Run:ai streamer docs (2 MiB chunks, queue depth 64), fastsafetensors arXiv 2505.23072",
  ],
  caveats: [
    "Loading a model is read + deserialize + copy to the GPU. This reads the file only, so it is the drive's share of the load time, not the whole time.",
    "Stock llama.cpp and safetensors use mmap, whose pattern is page faults with readahead, not 2 MiB reads. See the prosumer loader comparison for that.",
    "Only cold if the file is not already in RAM. MapIO reads unbuffered, so the page cache does not flatter it; a real warm start will be much faster.",
  ],
};
