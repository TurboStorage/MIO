import type { LinuxGpuFrame } from "./types";

export const LINUX_GPU_HISTORY_LIMIT = 30;

type ClientCounter = { pid: number; device: string; driver: string; clientId: number; engines: Record<string, number> };
const clientKey = (client: ClientCounter) => JSON.stringify([client.device, client.driver, client.pid, client.clientId]);
const seriesKey = (device: string, driver: string, engine: string) => JSON.stringify([device, driver, engine]);

function counters(frame: LinuxGpuFrame): ClientCounter[] {
  return frame.clients.map(({ pid, device, client }) => ({ pid, device, driver: client.driver, clientId: client.client_id, engines: client.engines_ns }));
}

/** Engine-time delta divided by elapsed wall time; reported as engine-seconds per second, not percent. */
export function linuxGpuActivitySample(previous: LinuxGpuFrame | null, current: LinuxGpuFrame, elapsedSeconds: number): Record<string, number> {
  const now = counters(current);
  const before = new Map((previous ? counters(previous) : []).map((client) => [clientKey(client), client]));
  const groups = new Map<string, ClientCounter[]>();
  for (const client of now) {
    for (const engine of Object.keys(client.engines)) {
      const key = seriesKey(client.device, client.driver, engine);
      const rows = groups.get(key) ?? [];
      if (!rows.some((row) => clientKey(row) === clientKey(client))) rows.push(client);
      groups.set(key, rows);
    }
  }
  const sample: Record<string, number> = {};
  for (const [key, clients] of groups) {
    if (!(elapsedSeconds > 0) || !Number.isFinite(elapsedSeconds)) { sample[key] = Number.NaN; continue; }
    let total = 0;
    let valid = true;
    for (const client of clients) {
      const prior = before.get(clientKey(client))?.engines;
      for (const engine of Object.keys(client.engines)) {
        const oldValue = prior?.[engine];
        const value = client.engines[engine];
        if (oldValue == null || value < oldValue) { valid = false; break; }
        total += value - oldValue;
      }
      if (!valid) break;
    }
    sample[key] = valid ? total / 1e9 / elapsedSeconds : Number.NaN;
  }
  return sample;
}

export function appendLinuxGpuSample(history: Record<string, number>[], sample: Record<string, number>): Record<string, number>[] {
  return [...history, sample].slice(-LINUX_GPU_HISTORY_LIMIT);
}

export function linuxGpuSeriesLabel(key: string): string {
  try {
    const [device, driver, engine] = JSON.parse(key) as [string, string, string];
    return `${device} · ${driver} · ${engine}`;
  } catch {
    return key;
  }
}
