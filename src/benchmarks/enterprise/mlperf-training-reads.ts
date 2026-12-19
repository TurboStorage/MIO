import { base, row, KB, MB } from "../kit";
import type { Benchmark } from "../kit";

export const benchmark: Benchmark = {
  ...base(
    "MLPerf-pattern training reads (unet3d, retinanet)",
    [
      row({ name: "unet3d b200: ~140 MiB files, 1M reads, 4 threads, QD16", bs: MB, qd: 16, threads: 4, read: 100, secs: 120, ramp: 10 }),
      row({ name: "unet3d h100: same, 4 threads, QD16 (half the demand)", bs: MB, qd: 16, threads: 4, read: 100, secs: 120, ramp: 10, rate_mbps: 3300 }),
      row({ name: "retinanet: 316 KiB JPEG reads (nearest 4 KiB multiple of the 322,957 B average), 8 threads, QD8", bs: 316 * KB, qd: 8, threads: 8, read: 100, secs: 120, ramp: 10 }),
    ],
    { size_mb: 262144 },
  ),
  id: "mlperf-training-reads",
  lane: "enterprise",
  summary: "Pattern approximation: the read side of two MLPerf Storage training workloads, unet3d (huge files, ~6 GB/s demand per accelerator) and retinanet (a million small JPEGs). This is not an MLPerf result; no matching application capture is recorded yet.",
  sources: [
    "unet3d: 7,200 npz files, 146.6 MB average, batch 7, 4 reader threads, 0.162 s compute (b200) / 0.323 s (h100): mlcommons/storage v3.0 configs/dlio/workload/unet3d_*.yaml, 2026-09-17",
    "retinanet: 1,170,301 JPEGs, record_length_bytes 322957 (average), batch 24, read_threads 8, computation_time 0.04755 s: mlcommons/storage v3.0 configs/dlio/workload/retinanet_b200.yaml, fetched 2026-12-12. MapIO's block must be a multiple of 4 KiB, so 316 KiB (323,584 B) is used, the nearest 4 KiB multiple.",
    "Reader: windows of 256 files, whole-file reads with up to 64 in flight, shuffled every epoch: reader/_local_fs_iterable_mixin.py",
    "Pass rule 3.3.2: round 2 NOT FOUND. Rules.md v3.0 3.3.2 says only that accelerator utilisation should meet the minimum; no 90% (unet3d) or 85% (retinanet) threshold appears. The thresholds are MapIO's own, not a rule.",
  ],
  caveats: [
    "MapIO has one test file, so per-file open/close cost (the main cost for retinanet's million files) is not reproduced. This measures data reads only.",
    "Whole-file reads of ~140 MiB are modelled as 1 MiB random reads, not sequential 140 MiB extents in random file order.",
    "MLPerf's own pass/fail is accelerator utilisation, which needs compute emulation. This reports throughput and latency only; the demand is 6.3 GB/s (unet3d b200), 3.2 GB/s (h100), ~163 MB/s per accelerator (retinanet).",
    "The h100 row caps the rate at 3,300 MB/s to imitate its lower demand; check that rate_mbps is honoured by the engine build you run.",
    "Real dataset rule: at least 5x the host RAM. 256 GiB is only 4x for 64 GB of RAM, but MapIO reads unbuffered.",
    "Not an MLPerf result.",
  ],
};
