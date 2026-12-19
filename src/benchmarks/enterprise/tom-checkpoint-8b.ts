import { base, row, MB } from "../kit";
import type { Benchmark } from "../kit";

const TOTAL_MIB = 105 * 1024;
const WORKERS = 8;

export const benchmark: Benchmark = {
  ...base(
    "Tom's review-shaped checkpoint · 8B class (105 GiB)",
    [
      row({ name: "Save: 8 writers, sequential 1M I/O", seq: true, bs: MB, qd: 1, threads: WORKERS, read: 0, secs: 1, stop: "bytes", stopVal: TOTAL_MIB, split_bytes: true, cap: 7200 }),
      row({ name: "Restore: 8 readers assumed, sequential 1M I/O", seq: true, bs: MB, qd: 1, threads: WORKERS, read: 100, secs: 1, stop: "bytes", stopVal: TOTAL_MIB, split_bytes: true, cap: 7200 }),
    ],
    { size_mb: TOTAL_MIB },
  ),
  id: "tom-checkpoint-8b",
  lane: "enterprise",
  summary: "Pattern approximation: article-sized 8B-class save and restore volume, with eight workers and 1 MiB transfers over 105 GiB. MapIO uses one file with disjoint worker ranges; the review's exact fio job files and restore concurrency are not published.",
  sources: [
    "Tom's Hardware, Kioxia CD9P-R 7.68TB SSD Review, 'AI Storage — Checkpoint Save and Restore' (fetched 2026-12-12): '8B-class model, with 105GiB split across eight writers', '1MB transfers', read back for the restore. (The article's '512 1MB reads in flight' sentence is in its large-model restore discussion, not this one.) https://www.tomshardware.com/pc-components/ssds/kioxia-cd9p-r-7-68tb-ssd-review/2",
    "Article's test preparation (not reproduced here): 'we erase the drive and write it end to end with 128K sequential writes' before the tests.",
  ],
  caveats: [
    "Data volume (105 GiB, GiB as the article writes it), eight save writers, sequential access and 1 MiB transfers follow the review. The benchmark is a disk-pattern approximation, not an application checkpoint or an MLPerf result.",
    "Restore: the article's 512-in-flight figure belongs to its large (70B-class) restore; the 8B restore depth is not stated, so QD1 with 8 readers is kept and unconfirmed. Save queue depth is also not stated: QD1 is kept and unconfirmed.",
    "The article erases and writes the whole drive before its tests; this file-backed preset does not do that, so the drive state is whatever the test file leaves.",
    "MapIO divides one file into worker ranges. Independent checkpoint files, exact fio engine/settings, rank completion behavior and close/fsync-per-file are not reproduced.",
    "The runner requires free space of at least twice the 105 GiB test span before it starts.",
  ],
};
