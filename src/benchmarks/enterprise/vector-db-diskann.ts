import { base, row, KB, MB } from "../kit";
import type { Benchmark } from "../kit";

const gib = (n: number) => n * 1024; // MiB

export const benchmark: Benchmark = {
  ...base(
    "Vector DB: DiskANN / SPANN search reads (128 GiB index)",
    [
      row({ name: "Fill span (sequential write)", seq: true, bs: MB, qd: 32, threads: 1, read: 0, secs: 1, stop: "bytes", stopVal: gib(128), pre: true, cap: 3600 }),
      ...[2, 4, 8].map((w) => row({ name: `DiskANN 4K random read, 16 threads, beam ${w}`, bs: 4 * KB, qd: w, threads: 16, read: 100, secs: 60, ramp: 5 })),
      row({ name: "DiskANN 8K node (1536-d), 16 threads, beam 4", bs: 8 * KB, qd: 4, threads: 16, read: 100, secs: 60, ramp: 5 }),
      row({ name: "SPANN posting list 12K (byte vectors), 8 threads", bs: 12 * KB, qd: 4, threads: 8, read: 100, secs: 60, ramp: 5 }),
      row({ name: "SPANN posting list 48K (float vectors), 8 threads", bs: 48 * KB, qd: 4, threads: 8, read: 100, secs: 60, ramp: 5 }),
    ],
    { size_mb: gib(128) },
  ),
  id: "vector-db-diskann",
  lane: "enterprise",
  summary: "Pattern approximation: the search phase of disk-based vector indexes (DiskANN, Milvus DISKANN, SPANN), represented by 4K-aligned random reads from many threads at low queue depth over an index much bigger than RAM. No matching application capture is recorded yet.",
  sources: [
    "DiskANN: 4096-byte sectors, O_DIRECT, round-2 check: the NeurIPS 2019 paper (section 3.3) gives beam widths W = 2, 4, 8 as values to try; it does not call W=2 a default. Its 16 search threads (section 4.3) are an experiment setting, not a default. The 4096-byte sector default is NOT FOUND as stated: the paper says '4KB-aligned disk address' (section 3.5). The cited C++ paths are absent from microsoft/DiskANN main, and diskann/src/graph/config/defaults.rs has no beam or thread default. The W and thread values are MapIO's choices; no default is claimed.",
    "Milvus DISKANN: 100% 4 KB reads at 100M vectors, queue depth peaks 7 (one process) and 15 (64 processes): Micron blog 2025-09-01 summarising an FMS talk (secondary source)",
    "SPANN: posting lists capped at 12 KB (byte) / 48 KB (float): arXiv 2111.08566",
  ],
  caveats: [
    "128 GiB is far below the real index sizes (348 GB for SIFT1B). On a drive with a large SLC/DRAM cache, raise the span to several times that cache.",
    "Offsets are uniform on purpose: hot graph nodes are cached in RAM, so they do not reach the drive.",
    "Build/ingest writes were not found in any published trace; only the search reads are modelled.",
    "SPANN reads per query are not documented; the posting-list rows only set the block size.",
    "The fill step writes 128 GiB; check free space first.",
  ],
};
