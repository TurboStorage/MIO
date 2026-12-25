import assert from "node:assert/strict";
import test from "node:test";
import { diskName, rawDiskNumber } from "../../src/hostOs.ts";
import { describeTarget } from "../../src/preRunSummary.ts";

test("a disk is named the way its own system names it", () => {
  assert.equal(diskName(3, false), "PhysicalDrive3");
  assert.equal(diskName(3, true), "/dev/nvme3");
});

test("a raw run names a Linux disk by its controller number, never by the frame's own number", () => {
  assert.equal(rawDiskNumber({ n: 66304, dev: "/dev/nvme2n1" }), 2);
  assert.equal(rawDiskNumber({ n: 5, dev: "/dev/nvme12n1" }), 12);
});

test("a Linux disk that is not a whole NVMe namespace has no raw number", () => {
  for (const dev of ["/dev/sda", "/dev/nvme0n1p1", "/dev/md0"]) assert.equal(rawDiskNumber({ n: 7, dev }), null);
});

test("a Windows disk keeps its own number", () => {
  assert.equal(rawDiskNumber({ n: 4 }), 4);
});

test("the pre-run summary names a raw disk the way its system does", () => {
  const t = { kind: "physical", disk_number: 3, model: "Fixture", serial: "S-1" };
  assert.equal(describeTarget(t, true), "raw disk /dev/nvme3 · Fixture · serial S-1");
  assert.match(describeTarget(t, false), /PhysicalDrive3 · Fixture/);
});
