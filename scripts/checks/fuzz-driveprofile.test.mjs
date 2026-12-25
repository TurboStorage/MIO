// Seeded fuzz (property) checks for the drive profile write settings parser: random text never throws,
// and every answer is either a settings object inside the documented ranges or a named error with no settings.
// Deterministic: mulberry32 with a fixed seed, 2000 cases. Run: node --test scripts/checks/fuzz-driveprofile.test.mjs
import "./tsResolve.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";

const DP = await import("../../src/driveProfile.ts");

function mulberry32(seed) {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

const CASES = 2000;
const ALPHABET = "0123456789 .-+eExX%\t\nabcNaNInfinity,_";
const FILL_MAX = DP.FILL_OVERRUN_MAX_PCT ?? 100;
const SETTLE_MAX = DP.SETTLE_MAX_S ?? 3600;
const SETTLE_MIN = DP.SETTLE_MIN_S;

function randomText(rnd) {
  const len = Math.floor(rnd() * 12);
  let s = "";
  for (let i = 0; i < len; i++) s += ALPHABET[Math.floor(rnd() * ALPHABET.length)];
  return s;
}

function assertWellFormed(result, overrun, settle) {
  assert.ok(result && typeof result === "object", "result is an object");
  assert.ok(result.settings && typeof result.settings === "object", "settings is an object");
  if (result.error !== null) {
    assert.equal(typeof result.error, "string");
    assert.deepEqual(result.settings, {}, "no settings are sent with an error");
    return;
  }
  const pct = result.settings.fill_overrun_pct;
  assert.ok(Number.isFinite(pct) && pct >= 0 && pct <= FILL_MAX, `overrun ${pct} in 0..${FILL_MAX} for ${JSON.stringify(overrun)}`);
  if (settle === null) {
    assert.equal(result.settings.settle_after_purge_s, undefined);
  } else {
    const s = result.settings.settle_after_purge_s;
    assert.ok(Number.isInteger(s) && s >= SETTLE_MIN && s <= SETTLE_MAX, `settle ${s} in ${SETTLE_MIN}..${SETTLE_MAX} for ${JSON.stringify(settle)}`);
  }
}

test("parseDpWriteSettings: random text never throws and each answer is in range or a named error", () => {
  const rnd = mulberry32(0x5eed0001);
  for (let i = 0; i < CASES; i++) {
    const overrun = randomText(rnd);
    const settle = rnd() < 0.3 ? null : randomText(rnd);
    const result = DP.parseDpWriteSettings(overrun, settle);
    assertWellFormed(result, overrun, settle);
  }
});

test("parseDpWriteSettings: every whole value inside the range is accepted with exactly that value", () => {
  const rnd = mulberry32(0x5eed0002);
  for (let i = 0; i < CASES; i++) {
    const pct = Math.floor(rnd() * (FILL_MAX + 1));
    const secs = SETTLE_MIN + Math.floor(rnd() * (SETTLE_MAX - SETTLE_MIN + 1));
    const pad = rnd() < 0.5 ? " " : "";
    const r = DP.parseDpWriteSettings(`${pad}${pct}${pad}`, `${secs}`);
    assert.equal(r.error, null, `accepts ${pct} / ${secs}`);
    assert.equal(r.settings.fill_overrun_pct, pct);
    assert.equal(r.settings.settle_after_purge_s, secs);
  }
});

test("parseDpWriteSettings: values just past a bound are refused, never clamped", () => {
  const rnd = mulberry32(0x5eed0003);
  for (let i = 0; i < CASES; i++) {
    const over = FILL_MAX + 1 + Math.floor(rnd() * 100000);
    const r = DP.parseDpWriteSettings(String(over), null);
    assert.notEqual(r.error, null, `refuses overrun ${over}`);
    assert.deepEqual(r.settings, {});
    const late = SETTLE_MAX + 1 + Math.floor(rnd() * 100000);
    const r2 = DP.parseDpWriteSettings("0", String(late));
    assert.notEqual(r2.error, null, `refuses settle ${late}`);
    assert.deepEqual(r2.settings, {});
  }
});
