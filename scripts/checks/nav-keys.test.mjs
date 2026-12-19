// One Backspace goes up one level, even when the focused map has already handled it (
// Backspace on the map went up two levels because the map and the window both acted on the same key).
import "./tsResolve.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";

const K = await import("../../src/keyNav.ts");

const ev = (key, o = {}) => ({ key, altKey: !!o.alt, defaultPrevented: !!o.prevented });

test("Backspace on the page goes up once", () => {
  assert.equal(K.windowNavAction(ev("Backspace"), false), "up");
});

test("Backspace already handled by a focused view does not go up a second time", () => {
  assert.equal(K.windowNavAction(ev("Backspace", { prevented: true }), false), null);
});

test("Alt+Up goes up, and not again when a view has handled it", () => {
  assert.equal(K.windowNavAction(ev("ArrowUp", { alt: true }), false), "up");
  assert.equal(K.windowNavAction(ev("ArrowUp", { alt: true, prevented: true }), false), null);
});

test("Alt+Left and Alt+Right still go back and forward", () => {
  assert.equal(K.windowNavAction(ev("ArrowLeft", { alt: true }), false), "back");
  assert.equal(K.windowNavAction(ev("ArrowRight", { alt: true }), false), "forward");
});

test("typing in a field never navigates", () => {
  assert.equal(K.windowNavAction(ev("Backspace"), true), null);
  assert.equal(K.windowNavAction(ev("ArrowLeft", { alt: true }), true), null);
});

test("other keys do nothing", () => {
  assert.equal(K.windowNavAction(ev("a"), false), null);
  assert.equal(K.windowNavAction(ev("ArrowLeft"), false), null);
});
