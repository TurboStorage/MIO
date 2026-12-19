// Place as scripts/checks/sprandom-calc.test.mjs and add it to the "check" script list in package.json.
// Run (not run by the author; scratch only): node --import ./scripts/checks/tsResolve.mjs --test scripts/checks/sprandom-calc.test.mjs
import assert from "node:assert/strict";
import test from "node:test";
import {
  SPRANDOM_PRESETS,
  clampOp,
  computeSprandom,
  formatMib,
  gcValidity,
  littlesLaw,
  overwriteFraction,
  validityDist,
  wafForOp,
} from "../../src/sprandomMath.ts";

const close = (a, b, eps = 1e-6) => assert.ok(Math.abs(a - b) <= eps, `expected ${a} to be within ${eps} of ${b}`);

test("WAF and GC validity match offsets.rs at hand-checked points", () => {
  close(wafForOp(0.5), 1.7);
  close(wafForOp(0.25), 2.7);
  close(wafForOp(0.07), 0.5 / 0.07 + 0.7);
  close(gcValidity(1.7) * 100, 41.176470588, 1e-6);
  close(gcValidity(2.7) * 100, 62.962962963, 1e-6);
});

test("OP is clamped to the engine range 0.01..0.99", () => {
  assert.equal(clampOp(0), 0.01);
  assert.equal(clampOp(1.5), 0.99);
  assert.equal(clampOp(0.28), 0.28);
  assert.equal(clampOp(Number.NaN), 0.01);
});

test("physical span, region size and the cache-vs-region edge", () => {
  const r = computeSprandom(1000, { op: 0.28, regions: 4, cacheMb: 0 });
  close(r.physicalMb, 1280);
  close(r.regionMb, 320);
  assert.equal(r.valid, true);

  const equal = computeSprandom(1000, { op: 0.28, regions: 4, cacheMb: 320 });
  assert.equal(equal.cacheAtRegion, true);
  assert.equal(equal.cacheTooLarge, false);
  assert.equal(equal.valid, true);
  assert.ok(equal.issues.some((i) => i.code === "cache-equals-region" && i.level === "warn"));

  const over = computeSprandom(1000, { op: 0.28, regions: 4, cacheMb: 321 });
  assert.equal(over.cacheTooLarge, true);
  assert.equal(over.valid, false);
  assert.ok(over.issues.some((i) => i.code === "cache-above-region" && i.level === "error"));
});

test("runner refusals are errors in the readout", () => {
  assert.ok(computeSprandom(1000, { op: 0, regions: 4, cacheMb: 0 }).issues.some((i) => i.code === "op-out-of-range"));
  assert.ok(computeSprandom(1000, { op: 1, regions: 4, cacheMb: 0 }).issues.some((i) => i.code === "op-out-of-range"));
  assert.ok(computeSprandom(1000, { op: 0.07, regions: 0, cacheMb: 0 }).issues.some((i) => i.code === "regions-below-one"));
  assert.ok(computeSprandom(1000, { op: 0.07, regions: 1.5, cacheMb: 0 }).issues.some((i) => i.code === "regions-not-integer"));
  assert.ok(computeSprandom(1000, { op: 0.07, regions: 4, cacheMb: -1 }).issues.some((i) => i.code === "cache-negative"));
  assert.equal(computeSprandom(0, { op: 0.07, regions: 4, cacheMb: 0 }).valid, false);
});

test("no region cap below the engine's u32: huge counts are estimated and warned, not refused, without unbounded allocation", () => {
  // No 4096 cap (the engine has none): 4097 regions is a valid plan; only a count past u32 is refused.
  assert.ok(!computeSprandom(1000, { op: 0.15, regions: 4097, cacheMb: 0 }).issues.some((i) => i.code === "regions-above-limit"));
  assert.ok(computeSprandom(1000, { op: 0.15, regions: 4294967295 + 1, cacheMb: 0 }).issues.some((i) => i.code === "regions-above-limit"));
  const big = computeSprandom(1000, { op: 0.15, regions: 5_000_000, cacheMb: 0 });
  const ref = computeSprandom(1000, { op: 0.15, regions: 1_000_000, cacheMb: 0 });
  assert.ok(big.issues.some((i) => i.code === "regions-estimated" && i.level === "warn"), "a huge count is estimated, not refused");
  assert.ok(Math.abs(big.overwriteFractionPct - ref.overwriteFractionPct) < 1e-9 && big.regionCount === 5_000_000);
  // A billion regions on 1000 MiB: valid (the engine floors each region to one 4 KiB slot), warned twice, computed fast.
  const huge = computeSprandom(1000, { op: 0.15, regions: 1000000000, cacheMb: 0 });
  assert.equal(huge.valid, true);
  assert.deepEqual(huge.issues.map((i) => i.code).sort(), ["region-below-align", "regions-estimated"]);
});

test("one region has no rewrite gradient and no overwrite", () => {
  assert.deepEqual(validityDist(1, 0.28), [1]);
  assert.equal(overwriteFraction(1, 0.28), 0);
});

test("validity distribution has one value per region and stays within [validity, 1]", () => {
  for (const op of [0.01, 0.07, 0.15, 0.28, 0.5, 0.99]) {
    for (const n of [2, 4, 16, 64]) {
      const dist = validityDist(n, op);
      assert.equal(dist.length, n);
      const floor = gcValidity(wafForOp(clampOp(op)));
      for (const v of dist) assert.ok(v >= floor - 1e-9 && v <= 1 + 1e-9, `v=${v} outside [${floor}, 1] at op=${op}, n=${n}`);
    }
  }
});

test("overwrite fraction is non-negative, finite, and grows with OP (higher OP = lower validity = more re-queues)", () => {
  const lo = overwriteFraction(8, 0.07);
  const hi = overwriteFraction(8, 0.28);
  assert.ok(Number.isFinite(lo) && lo >= 0);
  assert.ok(Number.isFinite(hi) && hi >= 0);
  assert.ok(hi > lo, `expected overwrite at 28 % OP (${hi}) above 7 % OP (${lo})`);
});

test("endurance write is host writes times WAF, blank without host writes", () => {
  close(computeSprandom(1000, { op: 0.5, regions: 4, cacheMb: 0 }, 100).enduranceWriteGb, 170);
  assert.equal(computeSprandom(1000, { op: 0.5, regions: 4, cacheMb: 0 }).enduranceWriteGb, null);
});

test("Little's law: IOPS x latency against QD32", () => {
  const pass = littlesLaw(32000, 1, 32);
  close(pass.observedQd, 32);
  assert.equal(pass.pass, true);
  const fail = littlesLaw(10000, 1, 32);
  close(fail.observedQd, 10);
  assert.equal(fail.pass, false);
});

test("size formatting uses MiB below 1024 and GiB above", () => {
  assert.equal(formatMib(1024), "1.0 GiB");
  assert.equal(formatMib(50), "50.0 MiB");
  assert.equal(formatMib(1280), "1.3 GiB");
});

test("presets contain the four drive classes", () => {
  assert.deepEqual(SPRANDOM_PRESETS.map((p) => p.op), [0.07, 0.15, 0.10, 0.28]);
});
