import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { runToJson, runToRedactedJson, scrubPlaces } from "../../src/runExport.ts";

// The Rust tool's --redact is tested with the same file (src-tauri/src/redact.rs).
const example = JSON.parse(readFileSync(new URL("./fixtures/redact/run.json", import.meta.url), "utf8"));

test("a redacted run keeps its numbers and loses names, paths, drive letters and serial numbers", () => {
  assert.match(runToJson(example.saved), /Alice Example/);
  const text = runToRedactedJson(example.saved);
  assert.deepEqual(JSON.parse(text), example.shared);
  for (const gone of [/alice/i, /EXAMPLE-SERIAL/, /0011223344556677/, /8f51ea03bb54/, /deadbeef1234/, /pwsh/, /Client Work/, /\b[A-Z]:/]) assert.doesNotMatch(text.replaceAll("https:", ""), gone);
});

test("single texts: paths and drive letters go, disk numbers, addresses and plain words stay", () => {
  for (const [text, want] of Object.entries(example.texts)) assert.equal(scrubPlaces(text), want, text);
});
