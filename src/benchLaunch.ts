import type { BenchConfig } from "./types";

// The command-line launch request lives apart from BenchRunner, so the app shell can call it without loading the runner.

/** A run handed over on the command line (App reads it at start-up and opens Benchmark); started once on mount. */
let pendingLaunch: BenchConfig | null = null;
/** Set while a BenchRunner is mounted: a config that arrives after it mounted (Benchmark was already the open layout) starts at once. */
let launchHook: (() => void) | null = null;

export function setPendingLaunch(cfg: BenchConfig | null) {
  pendingLaunch = cfg;
  if (cfg && launchHook) launchHook();
}

/** Returns the waiting config once and clears it. */
export function takePendingLaunch(): BenchConfig | null {
  const cfg = pendingLaunch;
  pendingLaunch = null;
  return cfg;
}

export function setLaunchHook(hook: () => void) {
  launchHook = hook;
}

export function clearLaunchHook(hook: () => void) {
  if (launchHook === hook) launchHook = null;
}
