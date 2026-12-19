// Windows pass-through at queue depth above 1 is flagged passthrough_not_overlapped: the UI says why,
// the verdict is contaminated (no rank), and a compare gives it no delta. Linux io_uring_cmd rows carry no such flag.
//   node --test scripts/checks/passthrough-overlap.test.mjs
import "./tsResolve.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";

const BV = await import("../../src/benchValidity.ts");
const M = await import("../../src/analysisModel.ts");

const FLAG = "passthrough_not_overlapped";
const WORDING = "Pass-through I/O is not overlapped on Windows: more than one outstanding I/O runs one at a time";

const row = (over = {}) => ({
  name: "rnd 4K Q32 T1 read",
  seq: false,
  bs: 4096,
  qd: 32,
  threads: 1,
  read_pct: 100,
  mbps: 100e6,
  median_mbps: 100e6,
  passes: 3,
  pass_cv: 1,
  pass_mbps: [99e6, 100e6, 101e6],
  min_mbps: 99e6,
  max_mbps: 101e6,
  iops: 25000,
  p99_us: 200,
  p999_us: 400,
  flags: [],
  steady: null,
  ...over,
});

test("the flag shows the exact wording the UI owes the owner, not the generic fallback", () => {
  assert.deepEqual(BV.flagLines([FLAG]), [WORDING]);
});

test("a flagged row is contaminated: never ranked, so no best-of and no rank", () => {
  assert.equal(BV.verdict([FLAG], true), "contaminated");
  assert.equal(BV.rankable(BV.verdict([FLAG], true)), false);
});

test("a Linux pass-through row without the flag stays ranked and keeps its verdict", () => {
  assert.equal(BV.verdict([], true), "valid");
  assert.equal(BV.rankable(BV.verdict([], true)), true);
});

test("a flagged row on either side of a compare gets no delta, and the other side is not penalised", () => {
  const flagged = M.compareModel([row({ flags: [FLAG] })], [row()], true);
  assert.equal(flagged.rows[0].delta, null, "flagged side A: no delta");
  const other = M.compareModel([row()], [row({ flags: [FLAG] })], true);
  assert.equal(other.rows[0].delta, null, "flagged side B: no delta");
  const clean = M.compareModel([row()], [row()], true);
  assert.notEqual(clean.rows[0].delta, null, "unflagged rows still get a delta");
});
