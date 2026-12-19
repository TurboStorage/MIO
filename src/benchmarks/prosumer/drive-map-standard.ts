import { base, row, KB, MB } from "../kit";
import type { Benchmark } from "../kit";
import type { Row } from "../../benchProfile";

// The drive map, coarse profile: the engine's own matrix (src-tauri/src/bench/drive_map.rs, COARSE_*), one pass, rotation off,
// the burst protocol on, its default ramp and window. The row names and order are the engine's, so a run from this preset
// and a run from the method picker are the same cells. A test (scripts/checks/drive-map-standard.test.mjs) checks the axes
// against the Rust constants.
const QDS = [1, 4, 16, 64, 256];
const READ_PCTS = [0, 50, 100];
const BLOCKS = [4 * KB, 16 * KB, 64 * KB, 256 * KB, 1 * MB, 4 * MB];

const label = (bs: number) => (bs >= MB ? `${bs / MB}MiB` : bs >= KB ? `${bs / KB}KiB` : `${bs}B`);

/** The engine's run order for a matrix: read-only cells first, then write cells by bytes in flight ascending, ties by QD, then read share descending. Shared with drive-map-fine.ts. */
export function driveMapRows(qds: number[], readPcts: number[], blocks: number[]): Row[] {
  const cells: { bs: number; qd: number; read: number }[] = [];
  for (const bs of blocks) for (const qd of qds) for (const read of readPcts) cells.push({ bs, qd, read });
  cells.sort((a, b) => {
    const wa = a.read < 100 ? 1 : 0;
    const wb = b.read < 100 ? 1 : 0;
    if (wa !== wb) return wa - wb;
    const fa = a.bs * a.qd;
    const fb = b.bs * b.qd;
    if (fa !== fb) return fa - fb;
    if (a.qd !== b.qd) return a.qd - b.qd;
    return b.read - a.read;
  });
  return cells.map((c) =>
    row({ name: `RND ${label(c.bs)} Q${c.qd} R${c.read}%`, seq: false, bs: c.bs, qd: c.qd, threads: 1, read: c.read }),
  );
}

export const benchmark: Benchmark = {
  ...base("Drive map · QD 1–256 × read 0/50/100 % × 4 KiB–4 MiB", driveMapRows(QDS, READ_PCTS, BLOCKS), {
    size_mb: 256,
    // The engine's drive map config (method.rs drive_map_config): 5 s between cells, pinned to none (burst_affinity(1)), the
    // Submit clock, and the median headline. The window and ramp come from the burst settings, not from a row field.
    gap_ms: 5000,
    repeat: 1,
    secs: 5,
    method: "drive-map",
    method_profile: "coarse",
    burst_protocol: true,
    headline_policy: "median",
    affinity: "none",
    tuning: { clock: "submit" },
  }),
  id: "drive-map-standard",
  lane: "prosumer",
  summary:
    "MapIO's drive map, coarse: 90 burst rows (5 queue depths x 3 read shares x 6 block sizes), one pass. Measures how latency and IOPS change with queue depth, block size and write share, and where the fast write cache gives out.",
  sources: [
    "MapIO's own matrix : src-tauri/src/bench/drive_map.rs, profile coarse. Not a copy of a published test.",
    "Burst rows: the ramp and window are MapIO's burst settings (src-tauri/src/bench/burst_protocol.rs), not a published test's steady-state window.",
  ],
  caveats: [
    "Recovery TRIM: after 60 s of planned write time the drive map inserts an idle and a TRIM of its test file. The TRIM refuses the run until 'Allow the recovery TRIM' is ticked. Nothing ticks it for you.",
    "One pass only: a single pass can differ from the next (see Repeats in the drive map settings). Rotation and repeats are off in this preset.",
    "Random offsets within a 256 MiB file span, one thread per cell, MapIO's Submit clock. Not comparable to fio or CrystalDiskMark rows without the same span, clock and engine.",
    "Write cells consume write cycles on the drive: 60 write cells at up to 4 MiB x Q256 in flight.",
  ],
};
