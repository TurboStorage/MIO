// 3D stage labels: a label box is moved (never resized) so it sits fully inside the stage. Pure geometry, no DOM.
// Run: node --import ./scripts/checks/tsResolve.mjs --test scripts/checks/stage-labels.test.mjs
import "./tsResolve.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";

const G = await import("../../src/components/charts/live/stageLayout.ts");
const box = (x, y, w = 120, h = 14) => ({ x, y, w, h, priority: 2, order: 0 });

test("label clamp: a box past the left or top edge is moved to the margin and keeps its size", () => {
  const r = G.clampLabelRect(box(-30, -5), 400, 300, 4);
  assert.equal(r.x, 4);
  assert.equal(r.y, 4);
  assert.equal(r.w, 120);
  assert.equal(r.h, 14);
});

test("label clamp: a box past the right or bottom edge ends one margin inside the stage", () => {
  const r = G.clampLabelRect(box(390, 290), 400, 300, 4);
  assert.equal(r.x, 400 - 4 - 120);
  assert.equal(r.y, 300 - 4 - 14);
});

test("label clamp: a box already inside is returned unchanged", () => {
  const r = G.clampLabelRect(box(100, 100), 400, 300, 4);
  assert.equal(r.x, 100);
  assert.equal(r.y, 100);
});

test("label clamp: a box wider than the stage is pinned to the left margin, never pushed off it", () => {
  const r = G.clampLabelRect(box(10, 10, 500), 400, 300, 4);
  assert.equal(r.x, 4);
});

test("label clamp: keeps the priority and order the collision pass uses", () => {
  const r = G.clampLabelRect({ ...box(-9, 0), priority: 3, order: 7 }, 400, 300, 4);
  assert.equal(r.priority, 3);
  assert.equal(r.order, 7);
});
