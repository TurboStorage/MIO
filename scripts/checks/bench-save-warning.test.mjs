import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { addBenchSaveError, emptyBenchSaveErrors } from "../../src/benchSaveErrors.ts";

const source = (path) => readFileSync(path, "utf8");

test("each desktop benchmark save failure reaches the in-app event channel", () => {
  for (const file of ["src-tauri/src/lib.rs", "src-tauri/src/linux_gui.rs"]) {
    const code = source(file);
    for (const failure of ["recorder.on_event", "bench_group::save_terminal"]) {
      const start = code.indexOf(failure);
      assert.notEqual(start, -1, `${file}: missing ${failure}`);
      assert.match(code.slice(start, start + 350), /app\.emit\("bench-save-error",/);
    }
  }
  assert.match(source("src/api.ts"), /listen<string>\("bench-save-error"/);
});

test("distinct save errors are retained with a bounded overflow indication", () => {
  let state = emptyBenchSaveErrors();
  for (const message of ["one", "two", "one", "three", "four", "five", "six"]) state = addBenchSaveError(state, message);
  assert.deepEqual(state, { messages: ["one", "two", "three", "four", "five"], more: true });
  assert.deepEqual(addBenchSaveError(emptyBenchSaveErrors(), "later"), { messages: ["later"], more: false });
});
