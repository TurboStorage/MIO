import { test } from "node:test";
import assert from "node:assert/strict";
import {
  PURGE_CONFIRM_WORD,
  PURGE_SLIDER_MAX,
  initialPurgeConfirm,
  typePurgeWord,
  slidePurgeConfirm,
  wordTyped,
  slideDone,
  confirmEnabled,
} from "../../src/purgeConfirm.ts";

test("the confirm word is ERASE", () => {
  assert.equal(PURGE_CONFIRM_WORD, "ERASE");
});

test("Confirm stays disabled until the word and the full slide are both done", () => {
  let s = initialPurgeConfirm;
  assert.equal(confirmEnabled(s), false, "nothing done");
  s = typePurgeWord(s, "ERASE");
  assert.equal(wordTyped(s), true);
  assert.equal(confirmEnabled(s), false, "word typed but slider at start");
  s = slidePurgeConfirm(s, PURGE_SLIDER_MAX - 1);
  assert.equal(slideDone(s), false, "one step short of the end is not done");
  assert.equal(confirmEnabled(s), false);
  s = slidePurgeConfirm(s, PURGE_SLIDER_MAX);
  assert.equal(confirmEnabled(s), true, "word and full slide");
});

test("the slide alone does not enable Confirm", () => {
  const s = slidePurgeConfirm(initialPurgeConfirm, PURGE_SLIDER_MAX);
  assert.equal(slideDone(s), true);
  assert.equal(confirmEnabled(s), false);
});

test("the word is case-sensitive and not trimmed", () => {
  for (const typed of ["erase", "Erase", "ERASE ", " ERASE", "ERAS", "", "S4X1NX01"]) {
    const s = slidePurgeConfirm(typePurgeWord(initialPurgeConfirm, typed), PURGE_SLIDER_MAX);
    assert.equal(wordTyped(s), false, `${JSON.stringify(typed)} must not count`);
    assert.equal(confirmEnabled(s), false, `${JSON.stringify(typed)} must not enable Confirm`);
  }
});

test("changing the text resets the slider to its start", () => {
  let s = slidePurgeConfirm(typePurgeWord(initialPurgeConfirm, "ERASE"), PURGE_SLIDER_MAX);
  assert.equal(confirmEnabled(s), true);
  s = typePurgeWord(s, "ERASE!");
  assert.equal(s.slid, 0, "slider back at the start");
  assert.equal(confirmEnabled(s), false);
  s = typePurgeWord(s, "ERASE");
  assert.equal(s.slid, 0, "typing the word again still needs a fresh slide");
  assert.equal(confirmEnabled(s), false);
});

test("typing the same text again keeps the slide", () => {
  const s = slidePurgeConfirm(typePurgeWord(initialPurgeConfirm, "ERASE"), PURGE_SLIDER_MAX);
  assert.equal(typePurgeWord(s, "ERASE").slid, PURGE_SLIDER_MAX);
});

test("slider values are clamped to the range and rounded", () => {
  assert.equal(slidePurgeConfirm(initialPurgeConfirm, -5).slid, 0);
  assert.equal(slidePurgeConfirm(initialPurgeConfirm, 500).slid, PURGE_SLIDER_MAX);
  assert.equal(slidePurgeConfirm(initialPurgeConfirm, 49.6).slid, 50);
  assert.equal(slidePurgeConfirm(initialPurgeConfirm, Number.NaN).slid, 0);
});
