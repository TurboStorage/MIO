import type { BenchResult } from "./types";

/**
 * Outstanding I/Os (OIOs) of a result: requested = queue depth x threads, achieved = the engine's Little's-law
 * figure (`qd_device`). Results saved before `total_oio` existed: requested is derived from qd x threads, achieved
 * is unavailable (null). Also null when the engine did not judge it (per-entry stamping, split-bytes tests).
 */
export function oioPair(r: Pick<BenchResult, "qd" | "threads" | "total_oio" | "qd_device">): { requested: number; achieved: number | null } {
  const requested = r.total_oio ?? Math.max(1, r.qd) * Math.max(1, r.threads);
  return { requested, achieved: typeof r.qd_device === "number" ? r.qd_device : null };
}

/** "256 / 255.8", or "256 / –" when the achieved figure is unavailable. */
export function oioText(r: Pick<BenchResult, "qd" | "threads" | "total_oio" | "qd_device">): string {
  const { requested, achieved } = oioPair(r);
  return `${requested} / ${achieved == null ? "–" : achieved.toFixed(1)}`;
}

/** Total outstanding I/Os a test setup asks for (queue depth x threads). */
export const outstanding = (qd: number, threads: number): number => Math.max(1, qd) * Math.max(1, threads);

/**
 * Resolves `(threads, qd)` for "Auto workers (physical cores)" mode: always uses `physicalCores`
 * workers (at least 1, no upper cap) and distributes `targetOio` across them with `qd >= 1`.
 */
export function resolveAutoWorkers(targetOio: number, physicalCores: number): { threads: number; qd: number } {
  const threads = Math.max(1, Math.floor(physicalCores) || 1);
  const oio = Math.max(1, Math.floor(targetOio) || 1);
  const qd = Math.max(1, Math.ceil(oio / threads));
  return { threads, qd };
}
