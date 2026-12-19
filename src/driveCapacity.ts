const UNITS = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];

/** Binary units, truncated like Explorer ("931 GB" for 931.5 GiB), so the numbers read the same as This PC. */
export function fmtCapacity(b: number): string {
  if (!isFinite(b) || b <= 0) return "0 B";
  let v = b;
  let i = 0;
  while (v >= 1024 && i < UNITS.length - 1) {
    v /= 1024;
    i++;
  }
  if (i === 0 || v >= 100) return `${Math.floor(v)} ${UNITS[i]}`;
  return `${(Math.floor(v * 10) / 10).toFixed(1)} ${UNITS[i]}`;
}

/**
 * A drive's capacity as Windows Explorer's "This PC" shows it.
 * - total: the volume's size in bytes.
 * - free: the bytes this user can write (GetDiskFreeSpaceEx's first output on Windows, statvfs f_bavail on Linux).
 * - used: total minus free.
 * Units are binary (1 GiB = 1024^3 bytes). Explorer labels these figures "GB", but they are GiB, so the text says GiB.
 */
export function driveCapacity(info: { total: number; free: number }) {
  const total = Math.max(0, info.total);
  const free = Math.min(Math.max(0, info.free), total);
  const used = total - free;
  return {
    total,
    free,
    used,
    usedPct: total > 0 ? (used / total) * 100 : 0,
    totalText: fmtCapacity(total),
    freeText: fmtCapacity(free),
    usedText: fmtCapacity(used),
  };
}
