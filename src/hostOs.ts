import type { DiskFrame } from "./types";

/** Whether the app runs on Linux. The desktop app's web view names its system in the user agent. */
export const ON_LINUX = typeof navigator !== "undefined" && /Linux/.test(navigator.userAgent) && !/Android/.test(navigator.userAgent);

/** What the system calls the disk with this number: \\.\PhysicalDrive3 on Windows, /dev/nvme3 on Linux. */
export function diskName(diskNumber: number | string, linux = ON_LINUX): string {
  return linux ? `/dev/nvme${diskNumber}` : `PhysicalDrive${diskNumber}`;
}

/** The number a raw run names this disk by. On Linux it is the N of /dev/nvmeNn1, not the frame's own device number. */
export function rawDiskNumber(d: Pick<DiskFrame, "n" | "dev">): number | null {
  if (!d.dev) return d.n;
  const m = /\/nvme(\d+)n\d+$/.exec(d.dev);
  return m ? Number(m[1]) : null;
}
