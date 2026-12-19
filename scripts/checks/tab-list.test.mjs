// ARIA tabs keyboard pattern (src/useTabList.ts): the pure next-tab rule, and a guard that every role="tablist" in the app
// uses the shared hook with a tab(i) spread on each tab.
// Run: node --import ./scripts/checks/tsResolve.mjs --test scripts/checks/tab-list.test.mjs
import "./tsResolve.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { nextTabIndex } from "../../src/useTabList.ts";

const read = (rel) => readFileSync(new URL(rel, import.meta.url), "utf8");
const none = () => false;

test("Right and Left move one tab and wrap at the ends", () => {
  assert.equal(nextTabIndex(3, 0, "ArrowRight", none), 1);
  assert.equal(nextTabIndex(3, 2, "ArrowRight", none), 0);
  assert.equal(nextTabIndex(3, 0, "ArrowLeft", none), 2);
  assert.equal(nextTabIndex(3, 1, "ArrowLeft", none), 0);
});

test("Home goes to the first tab and End to the last", () => {
  assert.equal(nextTabIndex(4, 2, "Home", none), 0);
  assert.equal(nextTabIndex(4, 1, "End", none), 3);
});

test("disabled tabs are skipped by arrows and by Home and End", () => {
  const off = (i) => i === 1 || i === 3;
  assert.equal(nextTabIndex(5, 0, "ArrowRight", off), 2);
  assert.equal(nextTabIndex(5, 2, "ArrowLeft", off), 0);
  assert.equal(nextTabIndex(5, 2, "Home", (i) => i === 0), 1);
  assert.equal(nextTabIndex(5, 0, "End", (i) => i === 4), 3);
});

test("with no other enabled tab the focus stays where it is", () => {
  assert.equal(nextTabIndex(3, 1, "ArrowRight", (i) => i !== 1), 1);
  assert.equal(nextTabIndex(0, 0, "ArrowRight", none), null);
});

test("other keys are not tab navigation", () => {
  assert.equal(nextTabIndex(3, 0, "Enter", none), null);
  assert.equal(nextTabIndex(3, 0, "Tab", none), null);
  assert.equal(nextTabIndex(3, 0, "ArrowUp", none), null);
});

const FILES = [
  "src/App.tsx",
  "src/components/BenchSetupWizard.tsx",
  "src/components/DisksView.tsx",
  "src/components/Panels.tsx",
  "src/components/rankings/shared.tsx",
];

test("every file with a role=tablist uses useTabList and spreads tab(i) on its tabs", () => {
  for (const f of FILES) {
    const src = read(`../../${f}`);
    if (!src.includes('role="tablist"')) continue;
    assert.ok(src.includes("useTabList("), `${f} has a tablist but no useTabList call`);
    assert.ok(src.includes("import { useTabList"), `${f} does not import useTabList`);
    const tabs = (src.match(/role="tab"/g) || []).length;
    const spreads = (src.match(/\{\.\.\.[A-Za-z]+\.tab\(/g) || []).length;
    assert.ok(spreads >= 1 && tabs >= spreads, `${f}: ${tabs} role=tab, ${spreads} tab(i) spreads`);
  }
});

test("the lane view tablist and the Hottest and ranking tablists point aria-controls at a panel id", () => {
  assert.match(read("../../src/App.tsx"), /<main id="view-panel"/);
  assert.match(read("../../src/App.tsx"), /aria-controls="view-panel"/);
  assert.match(read("../../src/components/Panels.tsx"), /aria-controls=\{listId\}/);
  assert.match(read("../../src/components/rankings/shared.tsx"), /aria-controls=\{listId\}/);
});
