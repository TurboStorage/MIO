import { base, row, KB } from "../kit";
import type { Benchmark } from "../kit";

/** Isolates write-sync cadence; it does not run SQLite or reproduce WAL checkpointing. */
export const benchmark: Benchmark = {
  ...base(
    "SQLite WAL commit durability adaptation",
    [
      row({ name: "4K write · sync every operation", bs: 4 * KB, qd: 1, threads: 1, read: 0, secs: 60, flush: true }),
      row({ name: "4K write · sync every 10 operations", bs: 4 * KB, qd: 1, threads: 1, read: 0, secs: 60, fsync_every: 10 }),
      row({ name: "4K write · sync every 100 operations", bs: 4 * KB, qd: 1, threads: 1, read: 0, secs: 60, fsync_every: 100 }),
    ],
    { size_mb: 4096, repeat: 3, sync_q1: true, headline_policy: "median" },
  ),
  id: "sqlite-wal-durability",
  lane: "prosumer",
  summary: "Compares QD1 small-write throughput and latency as the durability sync interval changes, inspired by SQLite WAL commit behavior. This is a block-I/O adaptation, not a SQLite benchmark.",
  sources: [
    "SQLite Write-Ahead Logging: https://www.sqlite.org/wal.html",
    "SQLite synchronous and commit guidance: https://developer.android.com/topic/performance/sqlite-performance-best-practices",
    "MapIO periodic sync behavior: src-tauri/src/bench/worker.rs",
  ],
  caveats: [
    "SQLite performs transactions, WAL records, locking, and checkpointing; this profile models only 4K writes and the sync cadence, not database execution or WAL semantics.",
    "A row's fsync_every count is per worker. QD1 × one worker is fixed here to make that count interpretable.",
    "Sync behavior depends on the OS, filesystem, mount options, device cache, and MapIO engine. Compare only rows with their saved applied settings and timing definition.",
  ],
};
