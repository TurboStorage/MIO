import { base, row, KB, MB } from "../kit";
import type { Benchmark } from "../kit";

const seqRead = (name: string, bs: number, qd: number, threads: number, mib = 8192) =>
  row({ name, seq: true, bs, qd, threads, read: 100, secs: 1, stop: "bytes", stopVal: mib, split_bytes: threads > 1, cap: 900 });

export const benchmark: Benchmark = {
  ...base(
    "Local AI: model loader read patterns",
    [
      seqRead("llama.cpp mmap: 4K page faults, 8 threads", 4 * KB, 1, 8, 1024),
      seqRead("ZeRO-Inference aio: 1M, QD8, 1 thread", MB, 8, 1),
      seqRead("vLLM prefetch: 16M, 8 threads", 16 * MB, 1, 8),
      seqRead("Run:ai streamer: 2M, QD64", 2 * MB, 64, 1),
      seqRead("ServerlessLLM ceiling: 4M, QD32", 4 * MB, 32, 1),
    ],
    { size_mb: 8192 },
  ),
  id: "loader-comparison",
  lane: "prosumer",
  summary: "Pattern approximation: read patterns inspired by real model loaders on one file, so you can see which loader style your drive rewards. No matching application capture is recorded yet.",
  sources: [
    "vLLM prefetch (weight_utils.py _prefetch_checkpoint reads in blocks of DEFAULT_SAFETENSORS_PREFETCH_BLOCK_SIZE, with DEFAULT_SAFETENSORS_PREFETCH_NUM_THREADS): main branch, fetched 2026-12-12. UNCONFIRMED: the two constants' values (the 16 MiB and 8 threads in the old note) are defined in a module not located in this pass, so they are not re-checked.",
    "Run:ai Model Streamer: 2 MiB chunks and filesystem queue depth 64: NOT FOUND in round 2 (env-vars.md returned 404 at the URLs tried); unconfirmed, values kept as MapIO's choice.",
    "ServerlessLLM: arXiv 2401.14351 (16 MB chunks; fio ceiling bs=4M iodepth=32 direct=1)",
    "ZeRO-Inference aio defaults: block_size 1048576, queue_depth 8, thread_count 1 (DeepSpeed docs)",
    "llama.cpp mmap: Linux POSIX_FADV_SEQUENTIAL, Windows PrefetchVirtualMemory (src/llama-mmap.cpp); 112K page faults for a cold Llama-2-7B load (ServerlessLLM)",
  ],
  caveats: [
    "MapIO has no memory-mapped read mode yet. The 4K-page-fault row only imitates the request size; real mmap also gets kernel readahead, which can turn it into much larger reads.",
    "vLLM's prefetch and mmap are buffered reads. MapIO reads unbuffered here, so those rows show the drive, not the page cache.",
  ],
};
