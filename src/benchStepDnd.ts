// Shared drag-and-drop contract for benchmark steps (Task 7 blueprint + Task 5 editor).
// NEW FILE: src/benchStepDnd.ts
import type { Row } from "./benchProfile";

/** dataTransfer type carrying an existing row id (reorder inside the sequence). */
export const BENCH_ROW_MIME = "application/x-mapio-bench-row";
/** dataTransfer type carrying a new step kind from the "+ Add Step" bar. */
export const BENCH_STEP_MIME = "application/x-mapio-bench-step";

export type ActiveBenchDrag = { kind: "row"; id: string } | { kind: "step"; step: StepKind } | null;

/** Module-level fallback drag state so HTML5 dragover/drop always responds in WebView2/Chromium. */
let activeDrag: ActiveBenchDrag = null;
export function setActiveBenchDrag(drag: ActiveBenchDrag): void { activeDrag = drag; }
export function getActiveBenchDrag(): ActiveBenchDrag { return activeDrag; }
export function clearActiveBenchDrag(): void { activeDrag = null; }

export type StepKind = "workload" | "precond" | "sprandom" | "trim" | "idle";

export const STEP_KINDS: readonly StepKind[] = ["workload", "precond", "sprandom", "trim", "idle"];

export function isStepKind(value: string): value is StepKind {
  return (STEP_KINDS as readonly string[]).includes(value);
}

/**
 * Classifies a row. Phase steps use step_kind (Task 2/3 fields); legacy rows fall back to
 * the pre flag, so older saved profiles classify exactly as before.
 */
export function stepKindOf(r: Row): StepKind {
  if (r.step_kind === "sprandom" || r.step_kind === "trim" || r.step_kind === "idle") return r.step_kind;
  return r.pre ? "precond" : "workload";
}

/**
 * Pure move. `insertAt` is an insertion index in the ORIGINAL array (0..length):
 * the item lands immediately before the original item at that index.
 */
export function moveRow<T>(items: readonly T[], from: number, insertAt: number): T[] {
  if (from < 0 || from >= items.length) return items.slice();
  const next = items.slice();
  const [moved] = next.splice(from, 1);
  const to = insertAt > from ? insertAt - 1 : insertAt;
  next.splice(Math.max(0, Math.min(next.length, to)), 0, moved);
  return next;
}
