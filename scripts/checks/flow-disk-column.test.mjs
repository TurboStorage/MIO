// Overview storage column: the disk boxes share the column height with equal gaps and equal top and bottom insets.
// Pure layout math (stageLayout.ts), no canvas. Run: node --import ./scripts/checks/tsResolve.mjs --test scripts/checks/flow-disk-column.test.mjs
import "./tsResolve.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";

const L = await import("../../src/components/charts/live/stageLayout.ts");

test("disk column: the stack is centred, so the top and bottom insets are equal for every disk count", () => {
  for (const count of [1, 2, 3, 4, 5, 6]) {
    const l = L.diskColumnLayout(532, count, 10, 150);
    const bottomInset = 532 - l.top - l.total;
    assert.ok(Math.abs(l.top - bottomInset) < 1e-9, `count ${count}: top ${l.top} vs bottom ${bottomInset}`);
    assert.ok(l.total <= 532 + 1e-9, `count ${count} overflows`);
  }
});

test("disk column: three disks in a tall column take the box maximum and are centred", () => {
  const l = L.diskColumnLayout(532, 3, 10, 150);
  assert.equal(l.h, 150);
  assert.equal(l.total, 3 * 150 + 2 * 10);
  assert.equal(l.top, (532 - l.total) / 2);
});

test("disk column: six disks in a short column shrink to share the height and never overflow", () => {
  const l = L.diskColumnLayout(400, 6, 10, 150);
  assert.ok(l.h < 150, "boxes shrink below the maximum");
  assert.ok(Math.abs(l.total - 400) < 1e-9, "the stack fills the column when it is full");
  assert.equal(l.top, 0);
});

test("disk column: no disks gives an empty stack", () => {
  const l = L.diskColumnLayout(532, 0, 10, 150);
  assert.equal(l.total, 0);
});
