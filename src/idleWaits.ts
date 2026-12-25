import type { BenchRun, IdleWait } from "./types";

/** How a wait for a quiet drive ended, in a few words. */
export const WAIT_ENDED: Record<IdleWait["outcome"], string> = {
  work_ended: "went quiet",
  none_seen: "showed no work",
  time_limit: "not quiet at the time limit",
  not_measured: "could not be checked",
  stopped: "stopped by you",
};

/** Every wait of a run: the ones between steps, then the ones after a test's own TRIM. */
export function runWaits(run: Pick<BenchRun, "idle_waits" | "results">): IdleWait[] {
  return [...(run.idle_waits ?? []), ...run.results.map((r) => r.trim?.idle_wait)].filter((w): w is IdleWait => !!w);
}

/** The waits as report lines. */
export function idleWaitLines(run: Pick<BenchRun, "idle_waits" | "results">): string[] {
  return runWaits(run).map((w) => `Wait for a quiet drive after ${w.after}: ${w.waited_s} s, ${WAIT_ENDED[w.outcome] ?? w.outcome}. ${w.reason}`);
}
