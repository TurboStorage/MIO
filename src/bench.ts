import type { DiskFrame, DiskSec } from "./types";
import { markDiskFrame } from "./diskClock";

/**
 * Benchmark record: every live second of every disk is kept (up to an hour) and sorted into the workload
 * it looked like, so the Benchmark tab can show real best / typical numbers per workload without
 * running a synthetic test. Nothing here is stored on disk; it lasts until MapIO closes or is reset.
 */

export type Workload = "seq" | "rnd" | "mix";
export const WORKLOADS: { id: Workload; label: string; rule: string }[] = [
  { id: "seq", label: "Sequential", rule: "requests ≥ 64 KB and ≥ 70% sequential" },
  { id: "rnd", label: "Random small", rule: "requests ≤ 16 KB and ≤ 50% sequential" },
  { id: "mix", label: "Mixed", rule: "everything in between" },
];

export interface Sample extends DiskSec {
  w: Workload;
  qd_now: number;
}

const MAX = 3600;
const store = new Map<number, { info: { n: number; model: string; letters: string[]; bus: string; size: number }; rows: Sample[]; last: number; since: number }>();
const subs = new Set<() => void>();

export function classify(s: DiskSec): Workload {
  if (s.size_avg >= 65536 && s.seq_pct >= 70) return "seq";
  if (s.size_avg > 0 && s.size_avg <= 16384 && s.seq_pct <= 50) return "rnd";
  return "mix";
}

export function recordDisks(frames: DiskFrame[]) {
  markDiskFrame();
  const now = Date.now();
  for (const f of frames) {
    let e = store.get(f.n);
    if (!e) {
      e = { info: { n: f.n, model: f.model, letters: f.letters, bus: f.bus, size: f.size }, rows: [], last: 0, since: now };
      store.set(f.n, e);
    }
    e.info = { n: f.n, model: f.model, letters: f.letters, bus: f.bus, size: f.size };
    const s = f.now;
    if (!s.t || s.t === e.last) continue;
    e.last = s.t;
    if (s.r_iops + s.w_iops <= 0) continue;
    e.rows.push({ ...s, w: classify(s), qd_now: f.qd_now });
    if (e.rows.length > MAX) e.rows.splice(0, e.rows.length - MAX);
  }
  subs.forEach((cb) => cb());
}

export function benchFor(n: number) {
  return store.get(n);
}
export function resetBench() {
  store.clear();
  subs.forEach((cb) => cb());
}
export function subscribeBench(cb: () => void) {
  subs.add(cb);
  return () => void subs.delete(cb);
}

export function pctl(v: number[], p: number): number {
  if (!v.length) return 0;
  const a = [...v].sort((x, y) => x - y);
  return a[Math.min(a.length - 1, Math.floor((p / 100) * a.length))];
}
