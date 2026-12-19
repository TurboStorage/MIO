import { base, row, MB } from "../kit";
import type { Benchmark } from "../kit";

// The review's 8B-class test is 105 GiB across eight 1 MiB writers. This 4 GiB
// pilot keeps the transfer size and writer count while scaling the data volume.
const TOTAL_MIB = 4096;

export const benchmark: Benchmark = {
  ...base(
    "Tom's review-shaped checkpoint pilot (4 GiB)",
    [
      row({ name: "Save: 8 writers, 1M transfers", seq: true, bs: MB, qd: 1, threads: 8, read: 0, secs: 1, stop: "bytes", stopVal: TOTAL_MIB, split_bytes: true, cap: 1800 }),
      row({ name: "Restore: 8 readers, 1M transfers", seq: true, bs: MB, qd: 1, threads: 8, read: 100, secs: 1, stop: "bytes", stopVal: TOTAL_MIB, split_bytes: true, cap: 1800 }),
    ],
    { size_mb: TOTAL_MIB },
  ),
  id: "tom-checkpoint-pilot",
  lane: "enterprise",
  summary: "Pattern approximation: scaled MapIO pilot of Tom's 8B-class checkpoint save and restore, with eight workers issuing sequential 1 MiB I/O over 4 GiB. It preserves worker count and transfer size but is not the 105 GiB source workload or an MLPerf result.",
  sources: [
    "Tom's Hardware, Kioxia CD9P-R 7.68TB SSD Review, AI Storage — Checkpoint Save and Restore: 8B-class 105 GiB across eight writers, 1 MiB transfers, followed by reading the data back. https://www.tomshardware.com/pc-components/ssds/kioxia-cd9p-r-7-68tb-ssd-review/2",
  ],
  caveats: [
    "This is a 4 GiB pilot that preserves transfer size and worker count; it does not reproduce the 105 GiB 8B-class or 912 GiB 70B-class data volume.",
    "MapIO issues one file-backed range split among workers, not eight independently created checkpoint files. Per-file close/fsync behavior is not represented.",
    "This is a disk-pattern approximation, not a model checkpoint, application result, or MLPerf result.",
  ],
};
