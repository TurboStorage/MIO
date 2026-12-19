export interface LinuxDiskCounter {
  major: number; minor: number; name: string; reads: number; writes: number; read_sectors: number; write_sectors: number;
}

/** Major 7 is Linux's loop block-device driver; keep other virtual and physical devices visible. */
export function visibleLinuxDisks<T extends { major: number }>(devices: T[], showLoops: boolean): T[] {
  return showLoops ? devices : devices.filter((device) => device.major !== 7);
}

/** Linux diskstats sectors are 512 bytes, independent of a device's logical sector size. */
export function linuxDiskRates(before: LinuxDiskCounter, after: LinuxDiskCounter, seconds: number) {
  if (!Number.isFinite(seconds) || seconds <= 0 || before.major !== after.major || before.minor !== after.minor || before.name !== after.name) return null;
  const values = [before.reads, before.writes, before.read_sectors, before.write_sectors, after.reads, after.writes, after.read_sectors, after.write_sectors];
  if (values.some((v) => !Number.isSafeInteger(v) || v < 0)) return null;
  const delta = [after.reads - before.reads, after.writes - before.writes, after.read_sectors - before.read_sectors, after.write_sectors - before.write_sectors];
  if (delta.some((v) => v < 0)) return null;
  return { reads: delta[0] / seconds, writes: delta[1] / seconds, readBytes: delta[2] * 512 / seconds, writeBytes: delta[3] * 512 / seconds };
}
