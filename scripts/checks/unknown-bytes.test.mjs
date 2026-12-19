// Unknown fanotify bytes are shown as unknown, never as 0 B or 0 B/s.
// Run: node --import ./scripts/checks/tsResolve.mjs --test scripts/checks/unknown-bytes.test.mjs
import assert from "node:assert/strict";
import test from "node:test";
import { BYTES_UNKNOWN_LABEL, feedBytesText, rankBytesText, topValueText, unknownOpsText } from "../../src/unknownBytes.ts";

test("a feed row with unknown bytes shows the label, never 0 B", () => {
  assert.equal(feedBytesText({ b: 0, bytes_unknown: true }), "bytes unknown (fanotify)");
  assert.equal(BYTES_UNKNOWN_LABEL, "bytes unknown (fanotify)");
  assert.equal(feedBytesText({ b: 0 }), "", "a known zero keeps its old blank cell");
  assert.notEqual(feedBytesText({ b: 0, bytes_unknown: true }), "0 B");
});

test("a feed row with known bytes shows the size", () => {
  assert.equal(feedBytesText({ b: 4096 }), "4.1 KB");
});

test("a top row with only unknown-size operations shows the label instead of 0 B/s", () => {
  assert.equal(topValueText({ hr: 0, hw: 0, rb: 0, wb: 0, uo: 3 }), "bytes unknown (fanotify)");
  assert.notEqual(topValueText({ hr: 0, hw: 0, rb: 0, wb: 0, uo: 3 }), "0 B");
});

test("a top row with known bytes keeps its value even when some ops are unknown", () => {
  assert.equal(topValueText({ hr: 0, hw: 0, rb: 2048, wb: 0, uo: 3 }), "2.0 KB");
});

test("a top row with a live rate shows the rate", () => {
  assert.equal(topValueText({ hr: 5000, hw: 0, rb: 0, wb: 0, uo: 3 }), "5.0 KB/s");
});

test("a row without unknown ops is unchanged", () => {
  assert.equal(topValueText({ hr: 0, hw: 0, rb: 0, wb: 0 }), "0 B");
  assert.equal(unknownOpsText(undefined), "");
  assert.equal(unknownOpsText(0), "");
  assert.equal(unknownOpsText(12), "12 ops, bytes unknown (fanotify)");
});

test("a ranking row with only unknown-size operations shows the label, not 0 B", () => {
  assert.equal(rankBytesText({ rb: 0, wb: 0, uo: 4 }), "bytes unknown (fanotify)");
  assert.equal(rankBytesText({ rb: 0, wb: 0 }), "0 B");
  assert.equal(rankBytesText({ rb: 1000, wb: 0, uo: 4 }), "1.0 KB");
});
