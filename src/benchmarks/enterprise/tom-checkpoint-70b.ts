import { base, row, MB } from "../kit";
import type { Benchmark } from "../kit";

const TOTAL_MIB = 912 * 1024;
const WORKERS = 64;

export const benchmark: Benchmark = {
  ...base(
    "Tom's review-shaped checkpoint · 70B class (912 GiB)",
    [
      row({ name: "Save: 64 writers, sequential 1M I/O", seq: true, bs: MB, qd: 1, threads: WORKERS, read: 0, secs: 1, stop: "bytes", stopVal: TOTAL_MIB, split_bytes: true, cap: 7200 }),
      row({ name: "Restore: 64 readers x QD8 (512 in flight), sequential 1M I/O", seq: true, bs: MB, qd: 8, threads: WORKERS, read: 100, secs: 1, stop: "bytes", stopVal: TOTAL_MIB, split_bytes: true, cap: 7200 }),
    ],
    { size_mb: TOTAL_MIB },
  ),
  id: "tom-checkpoint-70b",
  lane: "enterprise",
  summary: "Pattern approximation: article-sized 70B-class save and restore volume, with 64 workers and 1 MiB transfers over 912 GiB. MapIO uses one file with disjoint worker ranges; the review's exact fio job files and restore concurrency are not published.",
  sources: [
    "Tom's Hardware, Kioxia CD9P-R 7.68TB SSD Review, AI Storage — Checkpoint Save and Restore (fetched 2026-12-12): '70B-class model, with 912GiB across 64' writers, 1MB transfers, read back; the large restore 'keeps 512 1MB reads in flight'. https://www.tomshardware.com/pc-components/ssds/kioxia-cd9p-r-7-68tb-ssd-review/2",
  ],
  caveats: [
    "Data volume (912 GiB), save worker count (64), sequential access and 1 MiB transfers follow the review. The benchmark is a disk-pattern approximation, not an application checkpoint or an MLPerf result.",
    "Restore: the article gives 512 1 MB reads in flight in total for the large restore; the split used here (64 readers x QD8) is this preset's assumption. Save queue depth is not stated (QD1 kept, unconfirmed).",
    "MapIO divides one file into worker ranges. Independent checkpoint files, exact fio engine/settings, rank completion behavior and close/fsync-per-file are not reproduced.",
    "The runner requires free space of at least twice the 912 GiB test span before it starts.",
  ],
};
