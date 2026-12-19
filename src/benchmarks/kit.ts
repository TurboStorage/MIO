import type { Profile, Row } from "../benchProfile";

/** The three lanes every built-in benchmark belongs to, plus "custom" for the empty template. */
export type Lane = "consumer" | "prosumer" | "enterprise" | "custom";

/** A built-in benchmark: one module per benchmark under src/benchmarks/<lane>/. */
export interface Benchmark extends Profile {
  id: string;
  lane: Lane;
  /** One or two sentences: what it measures and who it is for. */
  summary: string;
  /** Where the pattern comes from (URL + version/date). Empty only for classic references (CDM and similar). */
  sources?: string[];
  /** Things that make the result not comparable to the real workload or to other tools. */
  caveats?: string[];
}

export const LANES: { id: Lane; title: string; audience: string; rules: string[] }[] = [
  {
    id: "consumer",
    title: "Consumer",
    audience: "Desktop and laptop users, gamers, local AI users: what the drive feels like day to day.",
    rules: ["Short runs (seconds to a few minutes)", "Fresh or lightly used drive; results depend on cache state, so say which", "Queue depth 1 to 32, small spans"],
  },
  {
    id: "prosumer",
    title: "Prosumer / workstation",
    audience: "Creators, developers and local-AI builders: sustained writes, recovery behaviour, real application patterns at single-machine scale.",
    rules: ["Minutes to an hour", "Report what happens after the cache is full and after idle", "Application patterns (database, model load, checkpoint, KV, experts) at the size one workstation uses"],
  },
  {
    id: "enterprise",
    title: "Enterprise / data center",
    audience: "Servers and data-center fleets: steady state, tails, large spans, workloads from published suites.",
    rules: ["Precondition, then measure steady state; no result from a fresh drive", "Report tails (p99 to p99.99) and run-to-run spread, not just a peak", "Large spans (hundreds of GB on big drives), long runs (hours)"],
  },
  {
    id: "custom",
    title: "Custom",
    audience: "Your own tests.",
    rules: [],
  },
];

export const KB = 1024;
export const MB = 1024 * KB;
let seed = 1;
export const rid = () => `r${Date.now().toString(36)}${(seed++).toString(36)}`;

export const row = (o: Partial<Row> = {}): Row => ({ id: rid(), name: "", seq: false, bs: 4 * KB, read: 100, qd: 1, threads: 1, stop: "time", ...o });

export const base = (name: string, rows: Row[], o: Partial<Profile> = {}): Profile => ({
  name,
  size_mb: 8192,
  secs: 5,
  repeat: 1,
  gap_ms: 300,
  unbuffered: true,
  // Off: on Linux write-through is FUA on every write, on Windows the flag did not reach NVMe as FUA (benchHelp writeThrough).
  write_through: false,
  pattern: "random",
  // No affinity: the engine default "auto" (one L3 cache domain when the CPU has several and the row's workers fit; else
  // the OS). round_robin was the default before 2026-12-14; it pinned rows wider than one CCD across both dies.
  rows,
  ...o,
  tuning: { loop_mode: "lookaside", ...(o.tuning ?? {}) },
});

export const cdmRows = (read: number[]): Row[] => read.flatMap((r) => [row({ seq: true, bs: MB, qd: 8, threads: 1, read: r }), row({ seq: true, bs: 128 * KB, qd: 32, threads: 1, read: r }), row({ seq: false, bs: 4 * KB, qd: 16, threads: 16, read: r }), row({ seq: false, bs: 4 * KB, qd: 1, threads: 1, read: r })]);

/** Cartesian product: every combination of the given lists (an empty list uses the single base value). */
export function sweep(b: Row, sizes: number[], qds: number[], threads: number[], reads: number[]): Row[] {
  const S = sizes.length ? sizes : [b.bs];
  const Q = qds.length ? qds : [b.qd];
  const T = threads.length ? threads : [b.threads];
  const R = reads.length ? reads : [b.read];
  const out: Row[] = [];
  for (const s of S) for (const t of T) for (const q of Q) for (const r of R) out.push({ ...b, id: rid(), name: "", bs: s, qd: q, threads: t, read: r });
  return out;
}

/*
 * Phase-step builders (Task 3). Each returns a plain Row; its step_kind tells the engine what to do with it. Defaults are set
 * so no workload knob leaks in: read 0 for the write-side steps (kit's row() default is read 100, which would read as a read),
 * 4 KiB block size (ignored by the engine for these steps). The TRIM opt-in is off until the user ticks it.
 */
/** SPRandom pass (a write operation: raw-disk serial gate, refused on existing files, verify and external engines). */
export const sprandomStep = (o: Partial<Row> = {}): Row => row({ step_kind: "sprandom", read: 0, bs: 4 * KB, qd: 1, threads: 1, spr_op: 0.15, spr_num_regions: 100, spr_cache_mb: 0, ...o });
/** TRIM block: needs this row's own trim_opt_in and a TRIM share of 1..100 %. */
export const trimStep = (o: Partial<Row> = {}): Row => row({ step_kind: "trim", read: 0, bs: 4 * KB, qd: 1, threads: 1, trim_pct: 100, trim_opt_in: false, ...o });
/** Idle pause of `delay_s` seconds (1..86400). */
export const idleStep = (o: Partial<Row> = {}): Row => row({ step_kind: "idle", read: 100, bs: 4 * KB, qd: 1, threads: 1, delay_s: 30, ...o });
/** Precondition write burst: an ordinary workload row flagged `pre` (no step_kind), 4 KiB random writes at QD256. */
export const precondStep = (o: Partial<Row> = {}): Row => row({ pre: true, read: 0, bs: 4 * KB, qd: 256, threads: 1, secs: 30, ...o });

