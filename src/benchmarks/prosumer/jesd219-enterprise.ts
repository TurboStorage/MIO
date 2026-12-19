import { base, row, KB } from "../kit";
import type { Benchmark } from "../kit";

/**
 * The JESD219 enterprise endurance workload's transfer-size table, all twelve lines. The seven sub-4K lines are the
 * "random runt" transfers (0.5 to 3.5 KiB, 10% together); the engine takes any whole multiple of 512 bytes.
 */
export const JESD219_ENTERPRISE_SIZES: { bs: number; pct: number }[] = [
  { bs: 512, pct: 4 },
  { bs: 1024, pct: 1 },
  { bs: 1536, pct: 1 },
  { bs: 2048, pct: 1 },
  { bs: 2560, pct: 1 },
  { bs: 3072, pct: 1 },
  { bs: 3584, pct: 1 },
  { bs: 4 * KB, pct: 67 },
  { bs: 8 * KB, pct: 10 },
  { bs: 16 * KB, pct: 7 },
  { bs: 32 * KB, pct: 3 },
  { bs: 64 * KB, pct: 3 },
];

/** Offsets: 50% of accesses to the first 5% of the space, 30% to the next 15%, 20% to the rest (fio random_distribution syntax). */
export const JESD219_ENTERPRISE_DIST = "zoned:50/5:30/15:20/80";

export const benchmark: Benchmark = {
  ...base(
    "JESD219 enterprise endurance workload (transfer sizes and address zones)",
    [row({
      name: "Random 40/60 · 512 B to 64K, 12 sizes · 3 address zones · QD256 × 4 jobs",
      bs: 64 * KB,
      read: 40,
      qd: 256,
      threads: 4,
      align: 4096,
      dist: JESD219_ENTERPRISE_DIST,
      secs: 120,
      ramp: 30,
      size_mix: JESD219_ENTERPRISE_SIZES,
    })],
    { size_mb: 4096, repeat: 3, headline_policy: "median" },
  ),
  id: "jesd219-enterprise",
  lane: "prosumer",
  summary: "The JESD219 enterprise endurance workload's request mix as a file-target burst: 40% reads and 60% writes, random, twelve transfer sizes from 512 B to 64 KiB (the seven sub-4K sizes included), and the three address zones (50% of accesses to the first 5% of the space, 30% to the next 15%, 20% to the rest). The size table and zones match JESD219A.01 clause 4 (a) and (c), read from the standard itself; the 40/60 read/write mix is from the JC-64.8 slides and the fio example, because the standard's clause 4 describes the write payloads only. It follows the fio 3.43 example's queue depth and job count (QD256 × 4). It is the workload pattern only; it is not an endurance verification.",
  sources: [
    "JEDEC JESD219 Solid State Drive (SSD) Endurance Workloads: listed as September 2010 (GlobalSpec), JESD219A July 2012, current edition JESD219A.01 June 2022 (Eyes On Flash timeline). Clause 4 (a) payload sizes, (b) 4 KiB alignment and (c) the 50/5, 30/15, 20/remainder zones were checked against the standard's text (JESD219A.01, via the Flash Library copy), and match this preset.",
    "Read/write mix and the slides the table was first taken from (JC-64.8 chair): A. Cox (Seagate), \"JEDEC SSD Specifications Explained\", jedec.org/sites/default/files/Alvin_Cox [Compatibility Mode]_0.pdf, \"Enterprise workload\" slides: 4K-aligned, all random, 60% writes and 40% reads, 10% runt transfers of 0.5 to 3.5 KiB (4% at 0.5K, 1% each at 1K to 3.5K), then 4K 67%, 8K 10%, 16K 7%, 32K 3%, 64K 3%; 50% of accesses to the first 5% of the LBA space, 30% to the next 15%, 20% to the rest; full-random data.",
    "fio 3.43 examples/jesd219.fio (tag fio-3.43, fetched 2026-12-12): ioengine=libaio, direct=1, rw=randrw, rwmixread=40, iodepth=256, numjobs=4, blockalign=4k, norandommap, bssplit=512/4:1024/1:1536/1:2048/1:2560/1:3072/1:3584/1:4k/67:8k/10:16k/7:32k/3:64k/3, random_distribution=zoned:50/5:30/15:20/80",
  ],
  caveats: [
    "Client workload: JESD219's client workload is trace-based, not a size table, so there is no client preset. This one is the enterprise workload only.",
    "Sector size: the sub-4K sizes are 512 B multiples. On a volume with 4096-byte logical sectors an unbuffered 512 B request cannot be sent; the run refuses before any I/O and names the volume sector.",
    "Offsets: every request starts on a 4 KiB boundary (fio blockalign=4k). MapIO's repeating random map is the default, the same as fio's norandommap. The standard offsets the zones between drives under test; this single-file row uses the first zone placement.",
    "Data: the write pattern is random. The standard calls for full-random (encryption-like) payloads.",
    "A JESD219 endurance run writes the whole user capacity for hundreds of hours; this is a 120 s burst on a test file and says nothing about endurance or TBW.",
  ],
};
