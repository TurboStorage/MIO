import { driverShort } from "./driveWays";
import type { DriveDriver } from "./types";

/** "Intel RST 19.2.0.1003 · read through Intel RST pass-through · PCIe link hidden by this driver" */
export function driverLine(d: DriveDriver): string {
  const parts = [driverShort(d)];
  if (d.route) parts.push(`read through ${d.route}${d.experimental ? " (experimental: not yet proven on real hardware)" : ""}`);
  else if (d.note) parts.push(d.note.replace(/\.$/, ""));
  if (d.hides_drive) parts.push("PCIe link hidden by this driver");
  return parts.join(" · ");
}
