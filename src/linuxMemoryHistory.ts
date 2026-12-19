import type { LinuxMemoryFrame } from "./types";

export type LinuxMemorySample = {
  available: number | null;
  cached: number | null;
  swapUsed: number | null;
  pageInKiBPerSecond: number | null;
  pageOutKiBPerSecond: number | null;
  faultsPerSecond: number | null;
};

export const LINUX_MEMORY_HISTORY_LIMIT = 60;

export function appendLinuxMemorySample(history: LinuxMemorySample[], frame: LinuxMemoryFrame): LinuxMemorySample[] {
  const { memory, vmstat } = frame;
  const sample: LinuxMemorySample = {
    available: memory.available,
    cached: memory.cached,
    swapUsed: memory.swap_total == null || memory.swap_free == null ? null : Math.max(0, memory.swap_total - memory.swap_free),
    pageInKiBPerSecond: vmstat.page_in_kib_per_second,
    pageOutKiBPerSecond: vmstat.page_out_kib_per_second,
    faultsPerSecond: vmstat.faults_per_second,
  };
  return [...history, sample].slice(-LINUX_MEMORY_HISTORY_LIMIT);
}

/** LineChart uses NaN to leave a visible gap where Linux reports no reading. */
export function linuxMemorySeries(history: LinuxMemorySample[], key: keyof LinuxMemorySample): number[] {
  return history.map((sample) => sample[key] ?? Number.NaN);
}
