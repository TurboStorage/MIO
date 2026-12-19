// Live-chart time labels and CSS colour parsing for three.js. Pure: node runs it with no WebGL or DOM.
// Run: node --import ./scripts/checks/tsResolve.mjs --test scripts/checks/live-clock-color.test.mjs
import "./tsResolve.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";

const S = await import("../../src/components/charts/live/series.ts");
const C = await import("../../src/components/charts/live/color.ts");

test("clock label: a recorded second reads as local wall-clock HH:MM:SS, never as a raw unix number", () => {
  // Built with the local-time constructor, so the expected text does not depend on the machine's time zone.
  const t = new Date(2026, 11, 13, 9, 5, 7).getTime() / 1000;
  assert.equal(S.clockLabel(t), "09:05:07");
  assert.equal(S.clockLabel(new Date(2026, 0, 1, 23, 59, 0).getTime() / 1000), "23:59:00");
  assert.match(S.clockLabel(1797310927), /^\d{2}:\d{2}:\d{2}$/);
});

test("css colour: rgba() gives the hex colour and its alpha separately, so three.js never sees the alpha", () => {
  assert.deepEqual(C.cssColor("rgba(255, 255, 255, 0.11)"), { hex: "#ffffff", alpha: 0.11 });
  assert.deepEqual(C.cssColor("rgba(15,23,42,0.13)"), { hex: "#0f172a", alpha: 0.13 });
  assert.deepEqual(C.cssColor("rgb(1 2 3 / 50%)"), { hex: "#010203", alpha: 0.5 });
  assert.deepEqual(C.cssColor("rgba(1,2,3,2)"), { hex: "#010203", alpha: 1 }, "alpha is clamped to 0..1");
});

test("css colour: hex forms are opaque and lower-cased; short hex expands", () => {
  assert.deepEqual(C.cssColor("#0B0C10"), { hex: "#0b0c10", alpha: 1 });
  assert.deepEqual(C.cssColor("#abc"), { hex: "#aabbcc", alpha: 1 });
  assert.deepEqual(C.cssColor("  #ffffff  "), { hex: "#ffffff", alpha: 1 });
});

test("css colour: an unknown form falls back to opaque mid gray, as the old parser did", () => {
  assert.deepEqual(C.cssColor("oklch(0.7 0.1 200)"), { hex: "#808080", alpha: 1 });
});
