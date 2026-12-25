import assert from "node:assert/strict";
import test from "node:test";
import { buildCounterbalancedSchedule, checkParityBudget, computeBalancedParity } from "../../src/balancedParity.ts";

test("buildCounterbalancedSchedule produces A/A, B/B, forward AB/BA/BA/AB and reversed return BA/AB/AB/BA", () => {
  const slots = buildCounterbalancedSchedule(1);
  assert.equal(slots.length, 20);
  const seq = (block) => slots.filter((s) => s.block === block).map((s) => s.arm).join("");
  assert.equal(seq("baseline_aa"), "AA");
  assert.equal(seq("baseline_bb"), "BB");
  assert.equal(seq("forward"), "ABBA" + "BAAB");
  assert.equal(seq("return"), "BAAB" + "ABBA");
  assert.ok(slots.filter((s) => s.block === "return").every((s) => s.workloadOrder === "reversed"));
});

test("checkParityBudget accounts for preparation and retries and demands renewed consent when exceeded", () => {
  const ok = checkParityBudget(
    { maxElapsedSeconds: 600, maxRetries: 2, maxWriteBytes: 1000, cooldownSeconds: 20 },
    { elapsedSeconds: 300, retriesUsed: 1, writeBytesUsed: 400, preparationBytes: 300, retryBytes: 200 },
    50,
  );
  assert.equal(ok.allowed, true);
  assert.equal(ok.requiresRenewedConsent, false);
  assert.equal(ok.totalAccountedWriteBytes, 950);

  const over = checkParityBudget(
    { maxElapsedSeconds: 600, maxRetries: 2, maxWriteBytes: 1000, cooldownSeconds: 20 },
    { elapsedSeconds: 300, retriesUsed: 1, writeBytesUsed: 400, preparationBytes: 300, retryBytes: 200 },
    200,
  );
  assert.equal(over.allowed, false);
  assert.equal(over.requiresRenewedConsent, true);
});

test("computeBalancedParity gives equal weight to AB and BA, flags reversals and withholds incomplete blocks", () => {
  const incomplete = computeBalancedParity([
    { pairId: "p1", order: "AB", mapioRate: 100, referenceRate: 99, valid: true },
  ]);
  assert.equal(incomplete.balancedDeltaPct, null);
  assert.match(incomplete.withheldReason ?? "", /Incomplete balanced block/);

  const balanced = computeBalancedParity([
    { pairId: "p1", order: "AB", mapioRate: 102, referenceRate: 100, valid: true },
    { pairId: "p2", order: "AB", mapioRate: 102, referenceRate: 100, valid: true },
    { pairId: "p3", order: "BA", mapioRate: 98, referenceRate: 100, valid: true },
    { pairId: "bad", order: "BA", mapioRate: 0, referenceRate: 0, valid: false, rejectionReason: "zero rate" },
  ], { baselineVariabilityPct: 1.5 });
  assert.equal(balanced.attemptedPairs, 4);
  assert.equal(balanced.acceptedPairs, 3);
  assert.equal(balanced.abCount, 2);
  assert.equal(balanced.baCount, 1);
  assert.equal(balanced.orderReversal, true);
  assert.equal(balanced.withinBaselineVariability, true);
  assert.equal(balanced.balancedDeltaFormatted, "+0.00%");
});
