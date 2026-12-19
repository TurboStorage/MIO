// Focus trap for modal dialogs: the pure next-target rule and the topmost pick (src/focusTrap.ts), and a grep check that
// App.tsx installs the one document-level trap instead of its own, narrower effect.
// Run: node --import ./scripts/checks/tsResolve.mjs --test scripts/checks/focus-trap.test.mjs
import "./tsResolve.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { nextFocusTarget, pickTopmost } from "../../src/focusTrap.ts";

const read = (rel) => readFileSync(new URL(rel, import.meta.url), "utf8");

test("Tab on the last item wraps to the first, Shift+Tab on the first wraps to the last", () => {
  assert.equal(nextFocusTarget(3, 2, false), 0);
  assert.equal(nextFocusTarget(3, 0, true), 2);
});

test("Tab between inner items is left to the browser (null)", () => {
  assert.equal(nextFocusTarget(3, 0, false), null);
  assert.equal(nextFocusTarget(3, 1, false), null);
  assert.equal(nextFocusTarget(3, 1, true), null);
});

test("focus outside the dialog is pulled in: first item for Tab, last for Shift+Tab", () => {
  assert.equal(nextFocusTarget(3, -1, false), 0);
  assert.equal(nextFocusTarget(3, -1, true), 2);
});

test("a dialog with nothing focusable returns null (the caller keeps focus on the dialog)", () => {
  assert.equal(nextFocusTarget(0, -1, false), null);
  assert.equal(nextFocusTarget(0, -1, true), null);
});

test("the topmost modal is the last one in document order; none gives undefined", () => {
  assert.equal(pickTopmost(["settings", "end-process", "review"]), "review");
  assert.equal(pickTopmost([]), undefined);
});

test("App.tsx installs the shared trap and no longer carries its own dialog-only effect", () => {
  const app = read("../../src/App.tsx");
  assert.match(app, /installFocusTrap\(/, "App.tsx calls installFocusTrap");
  assert.doesNotMatch(app, /querySelector<HTMLElement>\("\[role=dialog\]\[aria-modal=true\]"\)/, "the old role=dialog effect is gone");
});

test("the trap selects every aria-modal dialog (alertdialog included), so no dialog needs its own wiring", () => {
  const src = read("../../src/focusTrap.ts");
  assert.match(src, /\[aria-modal="true"\]/);
  assert.doesNotMatch(src, /role=dialog/);
});
