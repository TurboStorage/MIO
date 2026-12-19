import { base, row, precondStep, trimStep, KB, MB } from "../kit";
import type { Benchmark } from "../kit";

// Span 16 GiB. Checked against SNIA PTS 2.0.2 (spec\SNIA-SSS-PTS-2.0.2.txt, round 2):
// - FRESH: the PTS purge (§3.2) is a whole-device erase or format. A file target cannot be purged, so the fresh row is
//   preceded by a TRIM step that deallocates only this preset's test span. That is a stand-in, not a PTS purge.
// - USED: PTS workload-independent pre-conditioning (§7.2 step 2.2, §9.2 step 2.2) writes 2X user capacity with 128 KiB
//   sequential writes. The 16 GiB span stands in for user capacity. The round-1 "2x span of 4K random writes at Q256" was
//   not a PTS step and is removed.
const SPAN_MIB = 16384;

export const benchmark: Benchmark = {
  ...base(
    "Fresh vs used drive comparison",
    [
      trimStep({ name: "Fresh state: TRIM the 16 GiB test span (file-level stand-in for a PTS purge)" }),
      row({ name: "Fresh-state 1M sequential write (byte-bounded)", seq: true, bs: MB, qd: 32, threads: 1, read: 0, secs: 5, stop: "bytes", stopVal: 32768 }),
      precondStep({ name: "Used state: PTS 2X span of 128K sequential writes, QD32 x 4 threads", seq: true, bs: 128 * KB, qd: 32, threads: 4, read: 0, stop: "bytes", stopVal: 2 * SPAN_MIB, secs: 1, cap: 14400 }),
      row({ name: "Used-state 4K random write (byte-bounded)", seq: false, bs: 4 * KB, qd: 32, threads: 1, read: 0, secs: 5, stop: "bytes", stopVal: 16384 }),
    ],
    { size_mb: SPAN_MIB, gap_ms: 0, repeat: 1 },
  ),
  id: "fresh-vs-used",
  lane: "prosumer",
  summary: "Sequential and 4K random writes, bounded by bytes, run first on a file TRIMmed to a fresh-equivalent state and then after a PTS-shaped 2X-span sequential precondition (used).",
  sources: [
    "SNIA PTS 2.0.2 §3.2 Purge (methods: ATA SECURITY ERASE / SANITIZE, SCSI FORMAT UNIT, NVMe FORMAT, vendor): spec\\SNIA-SSS-PTS-2.0.2.txt p.20. Not run here: a file target cannot be purged; the TRIM row is the stand-in.",
    "SNIA PTS 2.0.2 §7.2 step 2.2 (IOPS) and §9.2 step 2.2 (LAT): workload-independent pre-conditioning = write 2X user capacity with 128 KiB SEQ writes over the whole ActiveRange; OIO/thread QD32 and TC4 are the recommended PTS-E values (§7.2 step 2.1.2-2.1.3, Test Operator choice).",
    "State builders: src/benchmarks/kit.ts trimStep (TRIM step row) and precondStep (pre row, shown but left out of the curves).",
    "Step rows: src/assistantActions.ts validProfile accepts a TRIM step only in the PTS plan and in this preset (FRESH_TRIM_PRESET); the engine still checks the TRIM opt-in and the system-drive refusal.",
  ],
  caveats: [
    "FRESH is a file-level TRIM of the 16 GiB span, not a PTS purge. A PTS purge erases or formats the whole device (§3.2); whether a TRIMmed file span reads back like a fresh drive depends on the drive.",
    "The fresh row's TRIM is off until its TRIM opt-in is ticked (the engine's default for every TRIM row). With it off the run refuses at that row. Tick it to run the preset as designed.",
    "USED uses the PTS shape (2X of 128 KiB sequential writes). 2X is taken over the 16 GiB span, not the drive's user capacity, because the span stands in for user capacity.",
    "Queue depth 32 and 4 threads are the PTS recommended values, a Test Operator choice (§7.2), not requirements.",
    "No steady-state check: the rows are byte-bounded, so the preset does not verify PTS steady state (§2.1.24) before it measures.",
  ],
};
