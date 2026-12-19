import { test } from "node:test";
import assert from "node:assert/strict";
import { driveCapacity } from "../../src/driveCapacity.ts";

// A "1 TB" drive is 1,000,204,886,016 bytes. Explorer's This PC shows it as 931 GB, which is 931 GiB (1024^3 bytes each).
test("drive capacity shows binary units the way Explorer does", () => {
  const c = driveCapacity({ total: 1_000_204_886_016, free: 536_870_912_000 });
  assert.equal(c.totalText, "931 GiB");
  assert.equal(c.freeText, "500 GiB");
  assert.equal(c.usedText, "431 GiB");
  assert.equal(c.used, 1_000_204_886_016 - 536_870_912_000);
  assert.ok(Math.abs(c.usedPct - (c.used / c.total) * 100) < 1e-9);
  assert.ok(!/TB|GB/.test(c.totalText + c.freeText + c.usedText), "no decimal GB or TB label");
});

test("used is total minus the bytes this user can write, never negative", () => {
  assert.equal(driveCapacity({ total: 100, free: 150 }).used, 0, "free above total is clamped");
  assert.equal(driveCapacity({ total: 0, free: 0 }).usedPct, 0);
  assert.equal(driveCapacity({ total: 1024, free: 0 }).usedPct, 100);
});
