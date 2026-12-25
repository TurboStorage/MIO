// Drive profile panel settings: the seeds match the Rust DEFAULT_* values, and the parser refuses what cannot run without clamping.
// Run: node --import ./scripts/checks/tsResolve.mjs --test scripts/checks/drive-profile-settings.test.mjs
import assert from "node:assert/strict";
import test from "node:test";
import { DEFAULT_LOW_SECS, DEFAULT_MIN_MBPS, DEFAULT_RECOVERY_GAPS_S, parseDpSettings, parseDpWriteSettings } from "../../src/driveProfile.ts";

test("the seeds are the old fixed numbers (Rust profile::DEFAULT_RECOVERY_GAPS_S, DEFAULT_MIN_MBPS, DEFAULT_LOW_SECS)", () => {
  assert.deepEqual(DEFAULT_RECOVERY_GAPS_S, [30, 60, 300, 1800]);
  assert.equal(DEFAULT_MIN_MBPS, 5);
  assert.equal(DEFAULT_LOW_SECS, 60);
});

test("the seeded fields parse to the settings a run receives", () => {
  const r = parseDpSettings("30, 60, 300, 1800", "5", "60");
  assert.equal(r.error, null);
  assert.deepEqual(r.settings, { recovery_gaps_s: [30, 60, 300, 1800], min_mbps: 5, low_secs: 60 });
});

test("an empty gap list is accepted (recovery then has no idle phase)", () => {
  assert.deepEqual(parseDpSettings("", "5", "60").settings.recovery_gaps_s, []);
});

test("gaps that are not whole seconds, negative, or past the u32 width are refused, not changed; no one-day ceiling", () => {
  for (const bad of ["30, abc", "-5", "1.5", "4294967296", "30;60"]) {
    const r = parseDpSettings(bad, "5", "60");
    assert.ok(r.error, `refused: ${bad}`);
    assert.deepEqual(r.settings, {}, `no settings sent for ${bad}`);
  }
  assert.equal(parseDpSettings("86401", "5", "60").error, null, "past a day is allowed");
  assert.equal(parseDpSettings("4294967295", "5", "60").error, null, "the u32 width is the limit");
});

test("a stall speed must be a number above zero; a large one is taken as typed (no 50 MB/s bar, no clamp)", () => {
  for (const bad of ["0", "-1", "", "NaN", "abc"]) {
    assert.ok(parseDpSettings("30", bad, "60").error, `refused speed: ${JSON.stringify(bad)}`);
  }
  assert.equal(parseDpSettings("30", "9000", "60").settings.min_mbps, 9000);
  assert.equal(parseDpSettings("30", "0.5", "60").settings.min_mbps, 0.5);
});

test("a stall window is whole seconds from 1 to the u32 width, no one-day ceiling", () => {
  for (const bad of ["0", "4294967296", "1.5", "", "-3"]) {
    assert.ok(parseDpSettings("30", "5", bad).error, `refused window: ${JSON.stringify(bad)}`);
  }
  assert.equal(parseDpSettings("30", "5", "1").settings.low_secs, 1);
  assert.equal(parseDpSettings("30", "5", "90000").settings.low_secs, 90000);
});

test("the write-past-capacity and settle fields parse to the settings a run receives; out of range is refused, not clamped", () => {
  const ok = parseDpWriteSettings("25", "120");
  assert.equal(ok.error, null);
  assert.deepEqual(ok.settings, { fill_overrun_pct: 25, settle_after_purge_s: 120 });
  assert.deepEqual(parseDpWriteSettings("0", "30").settings, { fill_overrun_pct: 0, settle_after_purge_s: 30 });
  assert.deepEqual(parseDpWriteSettings("100", "3600").settings, { fill_overrun_pct: 100, settle_after_purge_s: 3600 });
  // Fractions of one pass are allowed.
  assert.equal(parseDpWriteSettings("12.5", null).settings.fill_overrun_pct, 12.5);
  assert.equal(parseDpWriteSettings("1/8", null).settings.fill_overrun_pct, 12.5);
  assert.equal(parseDpWriteSettings("1/16", null).settings.fill_overrun_pct, 6.25);
  assert.equal(parseDpWriteSettings("25%", null).settings.fill_overrun_pct, 25);
  for (const bad of ["101", "-1", "100.5", "3/2", "1/0", "", "abc"]) {
    const r = parseDpWriteSettings(bad, "120");
    assert.ok(r.error, `refused overrun: ${JSON.stringify(bad)}`);
    assert.deepEqual(r.settings, {}, "no settings sent when refused");
  }
  for (const bad of ["3601", "29", "0", "-5", "2.5", ""]) {
    assert.ok(parseDpWriteSettings("0", bad).error, `refused settle: ${JSON.stringify(bad)}`);
  }
});

test("a settle that is not shown (no secure erase) is not validated and not sent", () => {
  const r = parseDpWriteSettings("10", null);
  assert.equal(r.error, null);
  assert.deepEqual(r.settings, { fill_overrun_pct: 10 });
});

test("the write and rest fields are trimmed; 1e2, +5 and hex are refused; a refused rest sends no settings at all", () => {
  assert.deepEqual(parseDpWriteSettings(" 25 ", " 120 ").settings, { fill_overrun_pct: 25, settle_after_purge_s: 120 });
  for (const bad of ["1e2", "+5", "0x10"]) assert.ok(parseDpWriteSettings(bad, "0").error, `refused overrun: ${bad}`);
  const r = parseDpWriteSettings("25", "3601");
  assert.ok(r.error, "a rest past the maximum is refused");
  assert.deepEqual(r.settings, {}, "the overrun is not sent alone when the rest is refused");
});
