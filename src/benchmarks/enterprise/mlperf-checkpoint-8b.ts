import { base, row, MB } from "../kit";
import type { Benchmark } from "../kit";

// MLPerf Storage v3.0 checkpointing, Llama-3 8B: 105 GiB total, 8 ranks (ZeRO-3), ~13.1 GiB per rank.
const TOTAL_MIB = 105 * 1024;

export const benchmark: Benchmark = {
  ...base(
    "MLPerf-pattern checkpoint: Llama-3 8B (105 GiB)",
    [
      row({ name: "Save: 8 ranks, 32M sequential writes", seq: true, bs: 32 * MB, qd: 1, threads: 8, read: 0, secs: 1, stop: "bytes", stopVal: TOTAL_MIB, split_bytes: true, cap: 7200 }),
      row({ name: "Restore: 8 ranks x 4 threads (unconfirmed), 64M reads", seq: true, bs: 64 * MB, qd: 1, threads: 32, read: 100, secs: 1, stop: "bytes", stopVal: TOTAL_MIB, split_bytes: true, cap: 7200 }),
    ],
    { size_mb: TOTAL_MIB, repeat: 1 },
  ),
  id: "mlperf-checkpoint-8b",
  lane: "enterprise",
  summary: "Pattern approximation: an MLPerf Storage Llama-3 8B checkpoint disk pattern, represented by 105 GiB written by 8 ranks in 32 MiB sequential chunks, then read back by 4 threads per rank. This is not an MLPerf result; no matching application capture is recorded yet.",
  sources: [
    "Size, 8 ranks, ZeRO-3: mlcommons/storage v3.0 checkpointing/README.md table ('Checkpoint size 105 GB', 'Total Processes 8', 'ZeRO 3'), fetched 2026-12-12",
    "Size decomposition: configs/dlio/workload/llama3_8b_checkpoint.yaml comment, 'fp16 model + fp32 optimizer: 15 GB + 90 GB = 105 GB'. The units are not resolved by the byte count (the DLIO size code was not located). The split matches 8.03B params x (2 + 12) bytes = 104.7 GiB, not 112.4e9 bytes, so 105 GiB is kept (unit unconfirmed).",
    "Write path: 32 MiB write chunks (streaming_checkpoint.py chunk_size default) and a single fsync at the end of the file (storage_writers/file_writer.py). Read path: 128 MiB read chunks (read_chunk_size default) and 8 parallel readers (streaming_checkpoint.py). The '4 threads per rank' restore figure is NOT found in the v3.0 code fetched (unconfirmed; threads 32 kept until confirmed).",
  ],
  caveats: [
    "This reproduces the I/O pattern only. It is not an MLPerf Storage result and cannot be submitted or compared with submitted numbers.",
    "MLPerf README: if the checkpoint data per client node is less than 3x that node's memory, the filesystem cache must be cleared between write and read. 105 GiB is above 3x only up to 35 GiB of RAM; MapIO reads unbuffered, so the page cache does not help here.",
    "fsync per file is not modelled: the engine has an fsync_at_close flag, but the profile does not map it, so MapIO uses write-through instead.",
    "Read blocks are 64 MiB, not the v3.0 streaming read chunk (128 MiB): 128 MiB x 32 threads is 4 GiB of buffers, over the profile validator's 2 GiB budget (block x QD x threads, assistantActions.ts). MapIO's engine limit is 256 MiB (runner.rs).",
    "Needs about 110 GiB free on the target drive and writes all of it.",
  ],
};
