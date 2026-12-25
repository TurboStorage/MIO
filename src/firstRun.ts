import { base, KB, MB, row } from "./benchmarks/kit";
import type { Profile } from "./benchProfile";
import type { EngineStatus } from "./types";

const EXTERNAL_LABELS: Array<{ key: "diskspd" | "fio" | "iometer" | "elbencho"; label: string }> = [
  { key: "diskspd", label: "Microsoft DiskSpd" },
  { key: "fio", label: "fio" },
  { key: "iometer", label: "Iometer" },
  { key: "elbencho", label: "elbencho" },
];

/**
 * Short, read-only file benchmark for first-run verification:
 * writes a 256 MiB temporary test file once (deleted after), then runs two 3-second read passes.
 */
export function shortFileReadProfile(baseTuning?: Profile["tuning"]): Profile {
  const { rwf_hipri: _h, rwf_dsync: _d, rwf_nowait: _n, ...cleanTuning } = baseTuning ?? {};
  return base(
    "Short file-read check",
    [
      row({ name: "SEQ 1M Q8 T1 read", seq: true, bs: MB, qd: 8, threads: 1, read: 100, secs: 3 }),
      row({ name: "RND 4K Q1 T1 read", seq: false, bs: 4 * KB, qd: 1, threads: 1, read: 100, secs: 3 }),
    ],
    {
      size_mb: 256,
      secs: 3,
      repeat: 1,
      warmup: false,
      unbuffered: true,
      write_through: true,
      pattern: "random",
      tuning: { ...cleanTuning, engine: "native" },
    },
  );
}

/** Names external reference engines that are neither detected on PATH nor configured with a custom path. */
export function unavailableEngineNames(
  statuses: readonly EngineStatus[],
  toolPaths: Record<string, string>,
): string[] {
  return EXTERNAL_LABELS.filter(({ key }) => {
    const st = statuses.find((s) => s.name.toLowerCase().includes(key));
    const hasCustomPath = !!(toolPaths[key]?.trim());
    return !st?.available && !hasCustomPath;
  }).map(({ label }) => label);
}
