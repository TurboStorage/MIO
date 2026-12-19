// Seeded fuzz (property) checks for the saved-report readers: arbitrary JSON-ish text never escapes as an unlabeled
// exception. parseNormalizedRun may throw, but only an Error whose message names the file; parseProfileJson returns
// a profile or null. Deterministic: mulberry32, fixed seed, 2000 cases.
// Run: node --test scripts/checks/fuzz-report-json.test.mjs
import "./tsResolve.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";

const { parseNormalizedRun } = await import("../../src/import/normalizedRun.ts");
const { parseProfileJson } = await import("../../src/benchProfile.ts");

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
const FILE = "fuzz-report.json";
const TOKENS = ['{', '}', '[', ']', ':', ',', '"', 'null', 'true', 'false', '0', '-1', '1e308', '"x"', '"normalized-run"', '"mapio_schema"', '"schema_version"', '1', ' ', '\\', 'rows', '"rows"', '[]', '{}', '"tool_version"', '"verify"', '"verify_algo"', 'NaN'];

function randomJsonish(rnd) {
  const n = Math.floor(rnd() * 30);
  let s = "";
  for (let i = 0; i < n; i++) s += TOKENS[Math.floor(rnd() * TOKENS.length)];
  return s;
}

function randomValue(rnd, depth = 0) {
  const k = Math.floor(rnd() * (depth > 2 ? 4 : 7));
  switch (k) {
    case 0: return null;
    case 1: return rnd() < 0.5;
    case 2: return Math.floor(rnd() * 2000) - 1000;
    case 3: return ["x", "", "normalized-run", "tokens"][Math.floor(rnd() * 4)];
    case 4: return Array.from({ length: Math.floor(rnd() * 4) }, () => randomValue(rnd, depth + 1));
    default: {
      const o = {};
      for (let i = 0; i < Math.floor(rnd() * 5); i++) o[["rows", "name", "verify", "verify_algo", "fills", "tool_version", "label", "x"][Math.floor(rnd() * 8)]] = randomValue(rnd, depth + 1);
      return o;
    }
  }
}

function assertLabelledOrReturns(fn) {
  try {
    fn();
  } catch (e) {
    assert.ok(e instanceof Error, `non-Error thrown: ${String(e)}`);
    assert.ok(e.message.startsWith(`${FILE}`), `unlabelled error: ${e.message}`);
  }
}

test("parseNormalizedRun: arbitrary JSON-ish text only throws labelled Errors", () => {
  const rnd = mulberry32(0x5eed1001);
  for (let i = 0; i < CASES; i++) {
    assertLabelledOrReturns(() => parseNormalizedRun(randomJsonish(rnd), FILE));
  }
});

test("parseNormalizedRun: objects with the schema header and random fields only throw labelled Errors", () => {
  const rnd = mulberry32(0x5eed1002);
  for (let i = 0; i < CASES; i++) {
    const obj = { mapio_schema: "normalized-run", schema_version: 1 };
    for (let k = 0; k < 1 + Math.floor(rnd() * 8); k++) obj[["tool_version", "rows", "metrics", "source", "label", "unit", "value", "tier"][Math.floor(rnd() * 8)]] = randomValue(rnd);
    assertLabelledOrReturns(() => parseNormalizedRun(JSON.stringify(obj), FILE));
  }
});

test("parseProfileJson: arbitrary JSON-ish text returns a profile or null and never throws", () => {
  const rnd = mulberry32(0x5eed1003);
  for (let i = 0; i < CASES; i++) {
    const r = parseProfileJson(randomJsonish(rnd));
    assert.ok(r === null || (typeof r === "object" && Array.isArray(r.rows)), "profile or null");
  }
});
