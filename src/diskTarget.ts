import type { DiskFrame, DriveInfo } from "./types";
import { normDrive } from "./drivePick";

export interface VolumeTarget {
  info: DriveInfo;
  now: { r: number; w: number };
  hist: { r: number[]; w: number[] };
  total: { r: number; w: number };
}

/** Stable selection key for a physical disk without a mounted drive letter. */
export const diskKey = (number: number) => `DISK:${number}`;

/** Resolve a drive-strip choice. An expired physical-disk key never falls back to a different target. */
export function pickTarget(disks: DiskFrame[], volumes: VolumeTarget[], drive: string | null): { disk?: DiskFrame; vol?: VolumeTarget } {
  if (drive) {
    const match = /^DISK:(\d+)$/.exec(drive);
    if (match) {
      const disk = disks.find((item) => item.n === Number(match[1]));
      return disk ? { disk } : {};
    }
    const disk = disks.find((item) => item.letters.some((letter) => normDrive(letter) === normDrive(drive)));
    if (disk) return { disk };
    const volume = volumes.find((item) => normDrive(item.info.d) === normDrive(drive));
    if (volume) return { vol: volume };
  }
  return disks[0] ? { disk: disks[0] } : volumes[0] ? { vol: volumes[0] } : {};
}
