import { test } from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { fmtTemp, getTempUnit, setTempUnit, subscribeTempUnit } from "../../src/format.ts";

test("fmtTemp formats at most two decimals and converts between C and F", () => {
  assert.equal(fmtTemp(42, "C"), "42°C");
  assert.equal(fmtTemp(42.5, "C"), "42.5°C");
  assert.equal(fmtTemp(42.3456, "C"), "42.35°C");
  assert.equal(fmtTemp(0, "F"), "32°F");
  assert.equal(fmtTemp(37.777, "F"), "100°F");
  assert.equal(fmtTemp(41.123, "F"), "106.02°F");
  assert.equal(fmtTemp(Number.NaN, "C"), "–");
});

test("setTempUnit updates current unit and notifies subscribers", () => {
  const prev = getTempUnit();
  let calls = 0;
  const unsub = subscribeTempUnit(() => {
    calls++;
  });
  try {
    setTempUnit("F");
    assert.equal(getTempUnit(), "F");
    assert.equal(fmtTemp(25), "77°F");
    setTempUnit("C");
    assert.equal(getTempUnit(), "C");
    assert.equal(fmtTemp(25), "25°C");
    assert.ok(calls >= 1);
  } finally {
    unsub();
    setTempUnit(prev);
  }
});

test("DisksView unifies live charts across AllDisksDetail and DiskDetail with temp toggle", async () => {
  const src = await readFile(new URL("../../src/components/disks/shared.tsx", import.meta.url), "utf8");
  assert.match(src, /function DriveLiveCharts\(/);
  const usages = src.match(/<DriveLiveCharts\b/g) ?? [];
  assert.equal(usages.length, 2, "DriveLiveCharts should be used in both DiskDetail and AllDisksDetail");
  const toggles = src.match(/<TempUnitToggle\b/g) ?? [];
  assert.equal(toggles.length, 2, "TempUnitToggle should be rendered in both DiskDetail and AllDisksDetail");
  assert.match(src, /<ScatterChart\b/);
  assert.match(src, /Latency vs\. queue depth/);
  assert.match(src, /Busy &amp; sequential/);
  assert.doesNotMatch(src, /\$\{d\.health\.temp_c\}°C/);
  assert.doesNotMatch(src, /Math\.round\(d\.health\.temp_c\)/);
});
