import { base, row, MB } from "../kit";
import type { Benchmark } from "../kit";

export const benchmark: Benchmark = {
  ...base(
    "Local AI: checkpoint save / restore (4 GiB)",
    [
      row({ name: "Save: 8 writers, 32M sequential writes", seq: true, bs: 32 * MB, qd: 1, threads: 8, read: 0, secs: 1, stop: "bytes", stopVal: 4096, split_bytes: true, cap: 1800 }),
      row({ name: "Restore: 8 readers, 128M sequential reads", seq: true, bs: 128 * MB, qd: 1, threads: 8, read: 100, secs: 1, stop: "bytes", stopVal: 4096, split_bytes: true, cap: 1800 }),
    ],
    { size_mb: 4096 },
  ),
  id: "ai-checkpoint-small",
  lane: "prosumer",
  summary: "Pattern approximation: a small-model training checkpoint with several writers streaming big sequential chunks, then reading the same data back. No matching application capture is recorded yet.",
  sources: [
    "Save: 32 MiB write chunks (chunk_size default) in mlcommons/storage v3.0 mlpstorage_py/checkpointing/streaming_checkpoint.py; one fsync at the end of the file (single os.fsync, mlpstorage_py/checkpointing/storage_writers/file_writer.py), fetched 2026-12-12",
    "Restore: 128 MiB read chunks (read_chunk_size default = 4 x chunk_size) and 8 parallel readers (num_parallel_readers default 8), same streaming_checkpoint.py, v3.0. The v3.0 code fetched does not show '4 threads per file' for the file path, so the 8 readers are kept, not 32 (unconfirmed for the file path).",
    "PyTorch DCP defaults (torch/distributed/checkpoint/filesystem.py): NOT fetched in this pass; not used to set any value here.",
  ],
  caveats: [
    "The fsync at the end of each file is not modelled: the engine has an fsync_at_close flag (runner.rs), but the profile does not map it, so write-through is on instead, which is stricter per write but not the same shape.",
    "4 GiB is a small model. The full MLPerf-scale pattern (105 GiB for Llama-3 8B) is in the enterprise lane.",
  ],
};
