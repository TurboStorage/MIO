import { base, KB, MB } from "../kit";
import type { Benchmark } from "../kit";
import { driveMapRows } from "./drive-map-standard";

// The drive map, fine profile: the engine's full matrix (src-tauri/src/bench/drive_map.rs, FULL_*), three repeats of the whole
// matrix with rotation on (the operator can set repeats 1 to 10 and rotation off in the editor),
// the burst protocol on, its default ramp and window. Burst rows only: no sustained row, no byte or time cap on any row.
// The row names and order are the engine's, so a run from this preset and a run from the method picker are the same cells.
// A test (scripts/checks/drive-map-fine.test.mjs) checks the axes against the Rust constants.
const QDS = [1, 2, 4, 8, 16, 32, 64, 128, 256, 512];
const READ_PCTS = [0, 25, 50, 75, 100];
const BLOCKS = [512, 1 * KB, 2 * KB, 4 * KB, 8 * KB, 16 * KB, 32 * KB, 64 * KB, 128 * KB, 256 * KB, 512 * KB, 1 * MB, 2 * MB, 4 * MB, 8 * MB];

export const benchmark: Benchmark = {
  ...base("Drive map fine · QD 1–512 × read 0–100 % × 512 B–8 MiB", driveMapRows(QDS, READ_PCTS, BLOCKS), {
    size_mb: 256,
    // The engine's drive map config (method.rs drive_map_config): 5 s between cells, pinned to none (burst_affinity(1)), the
    // Submit clock, and the median headline. The window and ramp come from the burst settings, not from a row field.
    gap_ms: 5000,
    repeat: 1,
    // Whole-matrix repeats (BenchConfig.drive_map_repeats) and the order rotation between them (drive_map_rotate).
    drive_map_repeats: 3,
    drive_map_rotate: true,
    secs: 5,
    method: "drive-map",
    method_profile: "full",
    burst_protocol: true,
    headline_policy: "median",
    affinity: "none",
    tuning: { clock: "submit" },
  }),
  id: "drive-map-fine",
  lane: "prosumer",
  summary:
    "MapIO's drive map, fine: 750 burst rows (10 queue depths x 5 read shares x 15 block sizes from 512 B to 8 MiB), three repeats with rotation. The same measurement as the coarse drive map at every step, for where a curve bends.",
  sources: [
    "MapIO's own matrix : src-tauri/src/bench/drive_map.rs, profile full. Not a copy of a published test.",
    "Burst rows: the ramp and window are MapIO's burst settings (src-tauri/src/bench/burst_protocol.rs), not a published test's steady-state window.",
  ],
  caveats: [
    "Recovery TRIM: after 60 s of planned write time the drive map inserts an idle and a TRIM of its test file. The TRIM refuses the run until 'Allow the recovery TRIM' is ticked. Nothing ticks it for you.",
    "Three repeats of the whole matrix: 2,250 cells and about three times the write cycles of one pass, several hours on a large drive. Each cell is shown as min, median and max over its repeats. Set Repeats to 1 in the drive map settings for one pass.",
    "Random offsets within a 256 MiB file span, one thread per cell, MapIO's Submit clock. Not comparable to fio or CrystalDiskMark rows without the same span, clock and engine.",
    "Write cells consume write cycles on the drive: 375 write cells, up to 8 MiB x Q512 in flight (4 GiB of buffers for the largest cell). Nothing caps them.",
  ],
};
