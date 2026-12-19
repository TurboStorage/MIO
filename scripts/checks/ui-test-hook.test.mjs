// The ui-cmd.txt test hook: the UI listens for "ui_cmd" only in a dev build or with VITE_UI_TEST_HOOK=1. The Rust side
// reads the file only with the `ui-test-hook` feature (src-tauri/src/lib.rs, checked by its own unit test).
// Run: node --test scripts/checks/ui-test-hook.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const app = readFileSync(new URL("../../src/App.tsx", import.meta.url), "utf8");

test("the ui_cmd listener sits inside a block gated by DEV or VITE_UI_TEST_HOOK", () => {
  const listen = app.indexOf('listen<string>("ui_cmd"');
  assert.ok(listen > 0, "the listener is present");
  const gate = app.lastIndexOf("if (inTauri", listen);
  assert.ok(gate > 0 && listen - gate < 400, "the listener is in the inTauri block");
  assert.match(app.slice(gate, listen), /import\.meta\.env\.DEV[\s\S]*VITE_UI_TEST_HOOK === "1"/, "the block is gated by DEV or VITE_UI_TEST_HOOK");
});
