import type { BenchRun } from "./types";

/**
 * The engine or engines that did a run's I/O, as its rows recorded them, so a fallback shows under its own name. A run
 * with no such row falls back to the run's manifest.
 */
export function engineUsed(run: Pick<BenchRun, "results" | "manifest">): string {
  const rows = [...new Set((run.results ?? []).flatMap((r) => (r.engine ? [r.engine] : [])))].sort();
  if (rows.length) return rows.join(", ");
  const field = run.manifest?.engine as { value?: unknown } | undefined;
  return typeof field?.value === "string" && field.value ? field.value : "not recorded";
}
