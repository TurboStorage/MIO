import type { BenchRun } from "./types";

/** One text condition of the run's manifest, or "not recorded". */
export function runCondition(run: Pick<BenchRun, "manifest">, key: string): string {
  const field = run.manifest?.[key] as { value?: unknown } | undefined;
  return typeof field?.value === "string" && field.value ? field.value : "not recorded";
}
