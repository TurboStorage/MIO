import { base, row, KB } from "../kit";
import type { Benchmark } from "../kit";

export const benchmark: Benchmark = {
  ...base("4K random 70/30 (fio parameters)", [row({ bs: 4 * KB, qd: 32, threads: 4, read: 70, secs: 30, ramp: 5 })], { size_mb: 4096 }),
  id: "fio-randrw-70-30",
  lane: "prosumer",
  summary: "4K random 70/30 mix, Q32 x 4 threads, with fio's parameters so the two can be cross-checked.",
};
