import { base, row, KB } from "../kit";
import type { Benchmark } from "../kit";

/** Reproduces one SSD-iq workload dimension only; not an SSD-iq benchmark result. */
export const benchmark: Benchmark = {
  ...base(
    "SSD-iq Zipf write adaptation",
    [row({
      name: "4K random write · Zipf 0.8 · QD128 × 4",
      bs: 4 * KB,
      read: 0,
      qd: 128,
      threads: 4,
      secs: 120,
      ramp: 30,
      dist: "zipf:0.8",
    })],
    { size_mb: 32768, repeat: 3, headline_policy: "median" },
  ),
  id: "ssdiq-zipf-write",
  lane: "prosumer",
  summary: "A source-backed 4K Zipf-skewed write pattern inspired by SSD-iq. It covers the address-skew dimension only and does not reproduce SSD-iq's full method or report.",
  sources: [
    "SSD-iq paper, PVLDB 18 (2025): https://www.vldb.org/pvldb/vol18/p4295-haas.pdf",
    "SSD-iq tool study: docs/engine-study/tools/ssd-iq.md",
  ],
  caveats: [
    "The paper's two-zone 80/20 mix, device conditioning, OCP write amplification accounting, and dedicated concurrent QD1 probe are not implemented by this profile.",
    "The exponent and test span are kept explicit so this row can be inspected independently; they do not establish comparable results to SSD-iq or another tool.",
    "MapIO does not yet coordinate an independently configured foreground probe and background writer against the same target.",
  ],
};
