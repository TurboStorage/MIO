// How the computer reaches a drive, in words: its drivers, what sits on it, the computer memory it borrows and each link on
// its own. A fact that was not reported reads as not reported, never as no.
import type { DriveCable, DriveDriver, DriveLayer, DriveStack } from "./types";

/** What the filter list of a drive never holds. */
export const NOT_IN_FILTER_LIST = "Virus scanners and many backup filters sit at the file system and are not in this list.";

const number = (value: number) => Number(value.toFixed(1)).toLocaleString("en-US");
const size = (kib: number) => (kib >= 1024 ? `${number(kib / 1024)} MB` : `${kib} KB`);
const file = (service: string) => (/^(disk|nvmedisk)$/i.test(service) ? `${service.toLowerCase()}.sys` : service);

/** The driver in a few words with its version: the disk driver's where that is the one named (native NVMe). */
export function driverShort(d: DriveDriver | null | undefined): string {
  if (!d) return "not reported";
  const version = /^nvmedisk$/i.test(d.disk_service ?? "") ? d.disk_version : d.version;
  return [d.short || d.name, version].filter(Boolean).join(" ");
}

/** The controller's driver and the disk's, each with version and maker. */
export function driverParts(d: DriveDriver): string {
  if (!d.service) return "Not reported.";
  const said = (service: string, version?: string, maker?: string) => [file(service), version || "version not reported"].join(" ") + (maker ? `, ${maker}` : "");
  const controller = `Controller: ${said(d.service, d.version, d.maker)}.`;
  if (d.disk_service === d.service) return `${controller} It serves the disk too.`;
  return `${controller} ${d.disk_service ? `Disk: ${said(d.disk_service, d.disk_version, d.disk_maker)}.` : "Disk: no driver listed."}`;
}

/** Every filter or layer with what it is, its maker and version. */
export function layerList(list: DriveLayer[] | undefined): string {
  if (!list) return "Not reported. The system did not list what sits on this drive.";
  if (!list.length) return "None found.";
  return list
    .map((f) => {
      const about = [f.description, f.maker, f.version].filter(Boolean).join(", ");
      return about ? `${f.service} (${about})` : f.service;
    })
    .join("; ");
}

export function hostMemory(stack: DriveStack): { name: string; detail: string } {
  const m = stack.host_memory;
  if (!m) return { name: "Not used by this kind of drive", detail: "Only NVMe drives can borrow computer memory." };
  if (m.wanted_kib === 0) return { name: "Not used", detail: "The drive asks for no computer memory." };
  const asks =
    m.wanted_kib == null
      ? "How much it asks for is not reported."
      : `Asks for ${size(m.wanted_kib)}${m.least_kib ? (m.least_kib === m.wanted_kib ? " and needs all of it." : `, needs at least ${size(m.least_kib)}.`) : "."}`;
  const why = m.reason ? ` ${m.reason}` : "";
  const usb = stack.usb ? " Over USB a drive has no way to the computer's memory." : "";
  if (m.on === true) {
    const got = m.got_kib
      ? `It got ${size(m.got_kib)}${(m.pieces ?? 0) > 1 ? ` in ${m.pieces} pieces` : ""}, by the drive's own answer.`
      : m.source === "system"
        ? "Linux says the drive took it, but not how much."
        : "The drive did not say how much it got.";
    return { name: m.got_kib ? `On, ${size(m.got_kib)}` : "On", detail: `${asks} ${got}${why}` };
  }
  if (m.on === false) {
    const said = m.source === "system" ? "Linux did not switch it on." : "The drive says it is off.";
    return { name: "Off", detail: `${asks} ${said}${why}${usb}` };
  }
  return { name: "Not reported", detail: `${asks} Whether it is switched on is not reported.${why}${usb}` };
}

/** The cable to an external drive: its name, the rate on the wire and the lanes, or what is not reported. */
export function cableText(cable: DriveCable, system: string): string {
  const far = cable.port && cable.port !== cable.enclosure ? `, plugged into ${cable.port}` : "";
  const total = (cable.lane_mbps ?? 0) * (cable.lanes ?? 0);
  if (total) {
    const rate = total >= 1000 ? `${number(total / 1000)} Gb/s` : `${total} Mb/s`;
    return `${cable.name}, ${rate}, ${cable.lanes} ${cable.lanes === 1 ? "lane" : "lanes"}${far}`;
  }
  const why = cable.several ? `${system} does not say which of several Thunderbolt devices holds this drive.` : `${system} does not report the speed of this cable.`;
  return `${cable.name}${far}. Speed not reported: ${why}`;
}

/** The PCIe link of the drive itself, now and at most. */
export function pcieText(stack: DriveStack): string {
  const link = stack.pcie;
  const now = link?.speed && link.width ? `PCIe ${link.speed}.0 x${link.width}` : null;
  if (!now) return `Not reported. ${stack.pcie_reason ?? "The system did not report it."}`;
  if (!link?.max_speed || !link.max_width) return `${now} now, the most it can do is not reported`;
  const most = `PCIe ${link.max_speed}.0 x${link.max_width}`;
  return most === now ? `${now}, the most this drive can do` : `${now} now, ${most} at most`;
}

/** The rows of a drive's details, in order. A cable row is there only for an external drive. */
export function stackRows(stack: DriveStack): [string, string][] {
  const memory = hostMemory(stack);
  // Layers on Linux, and what is read of external drives on both systems, have been checked against made-up answers only.
  const experimental = " (experimental: not yet proven on real hardware)";
  const untried = stack.system === "Linux" ? experimental : "";
  const rows: [string, string][] = [
    ["Storage driver", driverShort(stack.driver)],
    ["Way to the drive", stack.driver.path || "Not reported."],
    ["Driver versions", driverParts(stack.driver)],
    [stack.system === "Linux" ? `Layers on the disk${untried}` : "Filters on the disk", layerList(stack.filters?.disk)],
    [stack.system === "Linux" ? `Layers on its partitions${untried}` : "Filters on its volumes", layerList(stack.filters?.volumes)],
    [`Host memory${stack.host_memory?.experimental ? " (experimental: not yet proven on real hardware)" : ""}`, `${memory.name}. ${memory.detail}`],
  ];
  if (stack.cable) rows.push([`${stack.cable.kind} link${experimental}`, cableText(stack.cable, stack.system)]);
  else if (stack.usb) rows.push([`USB link${experimental}`, "Not reported."]);
  rows.push(["PCIe link", pcieText(stack)]);
  return rows;
}
