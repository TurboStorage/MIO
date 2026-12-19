import type { PressurePoint } from "./components/LiveDrivePressure";

export type LinuxDiskSample = PressurePoint & {
  readIops: number | null;
  writeIops: number | null;
  inFlight: number | null;
};

export const LINUX_DISK_HISTORY_LIMIT = 60;

export function linuxDiskHistorySample(
  rates: { reads: number; writes: number; readBytes: number; writeBytes: number } | null,
  inFlight: number,
): LinuxDiskSample {
  const queue = Number.isSafeInteger(inFlight) && inFlight >= 0 ? inFlight : null;
  return {
    read: rates?.readBytes ?? Number.NaN,
    write: rates?.writeBytes ?? Number.NaN,
    readIops: rates?.reads ?? null,
    writeIops: rates?.writes ?? null,
    pressure: queue ?? undefined,
    inFlight: queue,
  };
}

export function appendLinuxDiskSample(history: LinuxDiskSample[], sample: LinuxDiskSample): LinuxDiskSample[] {
  return [...history, sample].slice(-LINUX_DISK_HISTORY_LIMIT);
}

export function linuxDiskSeries(history: LinuxDiskSample[], key: keyof LinuxDiskSample): number[] {
  return history.map((sample) => sample[key] ?? Number.NaN);
}
