// The per-second system frames (SysFrame: whole-machine CPU and per-process I/O) for the live charts. App.tsx pushes
// every frame it receives from the backend's "sys" event; LiveCharts reads them. Keeps the last 600 seconds.
import type { SysFrame } from "../../../types";
import { createStore, useStoreValue } from "./store";

const MAX = 600;
const frames = createStore<readonly SysFrame[]>([]);

export function pushSysFrame(f: SysFrame): void {
  const prev = frames.get();
  frames.set(prev.length >= MAX ? [...prev.slice(prev.length - MAX + 1), f] : [...prev, f]);
}

/** The current frames without a hook (for tests and non-React readers). */
export function sysFramesNow(): readonly SysFrame[] {
  return frames.get();
}

export function useSysFrames(): readonly SysFrame[] {
  return useStoreValue(frames);
}
