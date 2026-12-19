import { test } from "node:test";
import assert from "node:assert/strict";
import { assignLanes, laneCountFor } from "../../src/tuningLanes.ts";

// Card counts as the Windows preview lists them: storage 3, power 2, file system 7, background 5, antivirus 1.
const WINDOWS = [
  { name: "Storage stack", cards: 3 },
  { name: "Power", cards: 2 },
  { name: "File system", cards: 7 },
  { name: "Background work", cards: 5 },
  { name: "Antivirus", cards: 1 },
];

test("three lanes: the largest group stands alone and the lanes read in the fixed order", () => {
  assert.deepEqual(assignLanes(WINDOWS, 3), [["Storage stack", "Power"], ["File system"], ["Background work", "Antivirus"]]);
});

test("two lanes balance the card counts and every group appears exactly once", () => {
  const lanes = assignLanes(WINDOWS, 2);
  assert.deepEqual(lanes, [["Storage stack", "Background work", "Antivirus"], ["Power", "File system"]]);
  assert.equal(lanes.flat().length, WINDOWS.length);
});

test("one lane keeps the fixed reading order, and a group it does not know goes last", () => {
  const lanes = assignLanes([...WINDOWS, { name: "Block device nvme0n1", cards: 4 }, { name: "Mounts", cards: 1 }], 1);
  assert.deepEqual(lanes, [["Storage stack", "Power", "File system", "Mounts", "Background work", "Antivirus", "Block device nvme0n1"]]);
});

test("the lane count follows the list width: three from 1200 px, two from 820 px, one below", () => {
  assert.equal(laneCountFor(1484), 3);
  assert.equal(laneCountFor(1200), 3);
  assert.equal(laneCountFor(1199), 2);
  assert.equal(laneCountFor(820), 2);
  assert.equal(laneCountFor(819), 1);
  assert.equal(laneCountFor(0), 1);
});

test("no groups means no lanes, and a zero lane count still gives one lane", () => {
  assert.deepEqual(assignLanes([], 3), []);
  assert.deepEqual(assignLanes(WINDOWS, 0), [["Storage stack", "Power", "File system", "Background work", "Antivirus"]]);
});
