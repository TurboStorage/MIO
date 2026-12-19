import { test } from "node:test";
import assert from "node:assert/strict";
import { reportWindowError } from "../../src/windowErrors.ts";

test("deferred ResizeObserver notifications are logged without a warning toast", () => {
  const calls = [];
  reportWindowError({ message: "ResizeObserver loop completed with undelivered notifications.", filename: "app", lineno: 2, colno: 3, error: null }, (...args) => calls.push(args));
  assert.deepEqual(calls, [["ERROR", "ResizeObserver loop completed with undelivered notifications. @ app:2:3 ", false]]);
});

test("other window errors remain logged and visible", () => {
  const calls = [];
  reportWindowError({ message: "ResizeObserver failed", filename: "app", lineno: 2, colno: 3, error: { stack: "stack" } }, (...args) => calls.push(args));
  assert.deepEqual(calls, [["ERROR", "ResizeObserver failed @ app:2:3 stack", true]]);
});
