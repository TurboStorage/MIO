import { base, row, KB } from "../kit";
import type { Benchmark } from "../kit";


export const benchmark: Benchmark = {
  ...base(
    "Fullness sweep (0% / 50% / 90% used)",
    [
      row({ name: "4K random mixed 70/30 (byte-bounded)", seq: false, bs: 4 * KB, qd: 32, threads: 1, read: 70, secs: 5, stop: "bytes", stopVal: 4096 }),
    ],
    { size_mb: 16384, gap_ms: 0, repeat: 1, sweep: { kind: "fullness", levels_pct: [0, 50, 90] } },
  ),
  id: "fullness-sweep",
  lane: "prosumer",
  summary: "Runs one 4K random mixed row at 0%, 50% and 90% of the test volume used. Before each row MapIO writes random-data ballast files into its own test folder until the volume reads that level, then removes them when the run ends. Byte-bounded rows, not clocks. No TRIM or settle between fullness levels: the volume is not trimmed and no idle wait is added when the level changes.",
  sources: [
    "SNIA PTS 2.0.2 §3.4 ActiveRange and §7.2 step 2.1: AR=100 for PTS-E and AR=75 for PTS-C, the share of LBA space the workload addresses. It is not a fill level; PTS defines no fullness sweep (spec\\SNIA-SSS-PTS-2.0.2.txt, checked round 2).",
    "Engine: src-tauri/src/bench/filler.rs (ballast files, planning and refusals), runner.rs (fill before each fullness row), sweep.rs SweepPlan::Fullness.",
    "No source names a fill-level method for this preset; the levels are the preset's own choice and are not a standard.",
  ],
  caveats: [
    "Level means the volume's used share (total minus free space as the file system reports it), not NAND utilization and not the drive's SLC cache state. Each row records the level read back after its fill; if the volume already holds more than a level asks for, nothing is written and the row records the higher level it actually ran at.",
    "Ballast is random data in files of at most 1 GiB inside the run's own test folder; it is removed when the run ends, stops or fails. Nothing outside that folder is written.",
    "Write budget: none by default, so the sweep reaches 50% and 90% on any volume size. An optional ballast budget (Ballast budget, max_fill_gib on the sweep) can be set in the editor. A level that would leave less than the larger of 1 GiB and 2% of the volume free is refused, checked for every level before the first byte is written.",
    "Files only: it does not run on a raw device or an existing file. The volume is not trimmed or settled between levels, so a lower level after a higher one runs on a drive that still holds the deleted ballast's cells.",
    "Each run is byte-bounded (4096 MiB), not time-bounded.",
  ],
};
