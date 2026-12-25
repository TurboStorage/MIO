import { test } from "node:test";
import assert from "node:assert/strict";
import { driverLine } from "../../src/driverLine.ts";
import { cableText, driverParts, driverShort, hostMemory, layerList, pcieText, stackRows } from "../../src/driveWays.ts";

const intel = { name: "Intel's RST driver", service: "iaStorVD", version: "19.2.0.1003", route: "Intel RST pass-through", experimental: false, note: null, hides_drive: true };

test("the driver line names the driver, the route and what the driver hides", () => {
  assert.equal(driverLine(intel), "Intel's RST driver 19.2.0.1003 · read through Intel RST pass-through · PCIe link hidden by this driver");
  assert.equal(driverLine({ ...intel, name: "Samsung's NVMe driver", version: "3.3", route: "Samsung driver pass-through", experimental: true, hides_drive: false }),
    "Samsung's NVMe driver 3.3 · read through Samsung driver pass-through (experimental: not yet proven on real hardware)");
  assert.equal(driverLine({ ...intel, route: null, note: "Intel's RST driver answers this only for an administrator." }),
    "Intel's RST driver 19.2.0.1003 · Intel's RST driver answers this only for an administrator · PCIe link hidden by this driver");
  assert.equal(driverLine({ ...intel, name: "Linux's NVMe driver", version: "", route: null, hides_drive: false }), "Linux's NVMe driver");
});

const classic = { ...intel, name: "Microsoft's StorNVMe driver", short: "StorNVMe, classic", service: "stornvme", version: "10.0.1", disk_service: "disk", disk_version: "10.0.2", hides_drive: false };
const stack = (over) => ({ driver: classic, system: "Windows", filters: null, host_memory: null, usb: false, cable: null, pcie: null, pcie_reason: null, ...over });
const memory = (over) => ({ wanted_kib: 65536, least_kib: 2048, on: null, got_kib: null, pieces: null, source: null, reason: null, ...over });

test("a driver is named with the version of the driver the words are about", () => {
  assert.equal(driverShort(classic), "StorNVMe, classic 10.0.1");
  assert.equal(driverShort({ ...classic, short: "nvmedisk, native NVMe", disk_service: "nvmedisk" }), "nvmedisk, native NVMe 10.0.2");
  assert.equal(driverShort(undefined), "not reported");
  assert.equal(driverParts(classic), "Controller: stornvme 10.0.1. Disk: disk.sys 10.0.2.");
});

test("host memory keeps asked, on and amount apart and says what is not reported", () => {
  assert.deepEqual(hostMemory(stack({ host_memory: memory({ on: true, got_kib: 65536, pieces: 2, source: "drive" }) })), {
    name: "On, 64 MB",
    detail: "Asks for 64 MB, needs at least 2 MB. It got 64 MB in 2 pieces, by the drive's own answer.",
  });
  assert.equal(hostMemory(stack({ host_memory: memory({ reason: "Refused." }) })).name, "Not reported");
  assert.match(hostMemory(stack({ usb: true, host_memory: memory({ on: false, source: "drive" }) })).detail, /says it is off. Over USB/);
  assert.equal(hostMemory(stack({ host_memory: memory({ wanted_kib: 0 }) })).name, "Not used");
  assert.match(hostMemory(stack({ host_memory: memory({ wanted_kib: null, on: true, source: "system" }) })).detail, /not reported. Linux says/);
});

test("filters not listed and filters listed as none read differently", () => {
  assert.match(layerList(undefined), /^Not reported/);
  assert.equal(layerList([]), "None found.");
  assert.equal(layerList([{ service: "fvevol", description: "BitLocker", maker: "Microsoft", version: "10", built_in: true }]), "fvevol (BitLocker, Microsoft, 10)");
});

test("each link stands on its own row and an untold one says so", () => {
  const usb = { kind: "USB", name: "USB 3.2 Gen 2x2", lane_mbps: 10000, lanes: 2, enclosure: null, port: null, several: false };
  assert.equal(cableText(usb, "Windows"), "USB 3.2 Gen 2x2, 20 Gb/s, 2 lanes");
  assert.match(cableText({ ...usb, kind: "Thunderbolt", name: "Thunderbolt 3", lane_mbps: null, lanes: null }, "Windows"), /Speed not reported: Windows/);
  assert.equal(pcieText(stack({ pcie: { speed: 3, width: 4, max_speed: 4, max_width: 4 } })), "PCIe 3.0 x4 now, PCIe 4.0 x4 at most");
  assert.equal(pcieText(stack({ pcie_reason: "The USB adapter hides the drive's own link." })), "Not reported. The USB adapter hides the drive's own link.");
  assert.deepEqual(stackRows(stack({ usb: true, cable: usb })).map(([name]) => name).slice(-2), ["USB link (experimental: not yet proven on real hardware)", "PCIe link"]);
  assert.ok(!stackRows(stack({})).some(([name]) => name.startsWith("USB link")));
  const label = (experimental) => stackRows(stack({ host_memory: memory({ experimental }) })).map(([name]) => name).find((name) => name.startsWith("Host memory"));
  assert.equal(label(false), "Host memory");
  assert.match(label(true), /experimental/);
});

test("the drive chips carry the driver in their tooltip", async () => {
  const { readFile } = await import("node:fs/promises");
  const strip = await readFile(new URL("../../src/components/rankings/shared.tsx", import.meta.url), "utf8");
  assert.match(strip, /Driver: \$\{driverShort\(driver\)\}/);
  assert.match(strip, /\$\{driverTip\(d\.d\)\}/);
  assert.match(strip, /driverShort\(disk\.driver\)/);
});

test("without live drive data a real drive is not called virtual", async () => {
  const { readFile } = await import("node:fs/promises");
  const read = (p) => readFile(new URL(`../../src/components/${p}`, import.meta.url), "utf8");
  const [page, shared, strip] = await Promise.all([read("DisksView.tsx"), read("disks/shared.tsx"), read("rankings/shared.tsx")]);
  assert.match(page, /vol && !disks\.length \? physical\.find/);
  assert.match(page, /<VolumeDetail v=\{vol\} disk=\{behind\}/);
  assert.match(shared, /const active = !disk \|\| v\.hist\.r\.length > 0;/);
  assert.match(shared, /\{disk \? <div className="dk-box dim vol-note">\s*Live speed[^<]*running as administrator/);
  assert.match(strip, /"no live data"/);
});
