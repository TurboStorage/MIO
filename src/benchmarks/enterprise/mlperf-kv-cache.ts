import { base, row, MB } from "../kit";
import type { Benchmark } from "../kit";

// MLPerf Storage v3.0 KV cache workloads: one file per cache entry (a whole context), 300 s each.
// Entry size = tokens x bytes per token: 8B 131,072 B/token (64 MiB to 3.1 GiB for 512 to 25,000 tokens; round 2: the 512 to 25,000 range is the chatbot and coding persona request sizes in MLPerf kv_cache user_templates, not an entry-size rule), 70B 327,680 B/token.
const kv = (name: string, bs: number, threads: number) =>
  row({ name, bs, qd: 1, threads, read: 87, secs: 300, ramp: 10 });

export const benchmark: Benchmark = {
  ...base(
    "MLPerf-pattern KV cache (3 workloads, 300 s each)",
    [
      kv("W1: 8B, 200 users, 16 concurrent, 64M entries", 64 * MB, 16),
      kv("W2: 8B, 100 users, CPU mem 4 GB, 64M entries", 64 * MB, 16),
      kv("W3: 70B, 70 users, 4 concurrent, 64M blocks", 64 * MB, 4),
    ],
    { size_mb: 262144, repeat: 3 },
  ),
  id: "mlperf-kv-cache",
  lane: "enterprise",
  summary: "Pattern approximation: three MLPerf Storage v3.0 KV cache workloads reduced to a disk pattern of mostly-read whole-context entries and concurrent requests. This is not an MLPerf result; no matching application capture is recorded yet.",
  sources: [
    "Workloads (users, duration 300, max-concurrent-allocs 16 / 16 / 4) and 'Each workload is run three times': mlcommons/storage v3.0 kv_cache_benchmark/README.md WORKLOAD_PARAMS, fetched 2026-12-12",
    "One .npy file per entry with an os.fsync after each save: kv_cache_benchmark/kv_cache/backends.py, v3.0, fetched 2026-12-12",
    "Bytes per token (8B 131,072; 70B 327,680): kv_cache_benchmark/DESIGN.md model table, v3.0, fetched 2026-12-12",
    "87% reads comes from DESIGN.md's example fio file generated from one trace; it is not a defined benchmark parameter",
  ],
  caveats: [
    "Real entries are 64 MiB to 3.1 GiB (8B) or about 160 MiB to 7.6 GiB (70B) written and read whole. MapIO's block limit is 256 MiB (runner.rs), so 64 MiB is kept for the entry size and this issues many 64M requests over a large file, not whole-file I/O.",
    "Repeat is 3 (the README says each workload is run three times); the friend's '3 options' are probably these three workloads (3 x 3 runs x 300 s is about 45 min, matching ~48 min). Unconfirmed.",
    "MLPerf's DESIGN.md (workload 2, --max-concurrent-allocs 0) and README (16) disagree on workload 2's concurrency; the README's 16 is used.",
    "The real tool drops the page cache with posix_fadvise before reads; that call does not exist on Windows. MapIO reads unbuffered, so it does not need it.",
    "Not an MLPerf result.",
  ],
};
