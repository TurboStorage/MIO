import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { check, commands, oneSided } from "./os-parity.mjs";

const app = (...names) => `.invoke_handler(tauri::generate_handler![\n            ${names.join(",\n            ")},\n        ])`;
const row = (id, w, l) => `| Inventory ID | Feature | Windows | Linux |\n| --- | --- | --- | --- |\n| ${id} | a \\| b | ${w} | ${l} |\n`;
const run = (over) => check({ windows: app("a", "b"), linux: app("a", "b"), matrix: row("CAP-1", "done", "partial"), known: { gaps: {} }, limit: 1, ...over });

test("a command or a feature on one system only fails, in either direction", () => {
  assert.deepEqual(run({}), []);
  assert.match(run({ linux: app("a") })[0], /command b is registered on Windows only/);
  assert.match(run({ windows: app("a") })[0], /command b is registered on Linux only/);
  assert.match(run({ matrix: row("CAP-1", "partial", "missing") })[0], /CAP-1 is partial on Windows and missing on Linux/);
  assert.match(run({ matrix: row("CAP-1", "n.a.", "done") })[0], /CAP-1/);
  assert.deepEqual(run({ matrix: null }), [], "the public copy has no matrix");
});

test("the known list needs a reason, loses closed gaps and never grows", () => {
  assert.deepEqual(run({ linux: app("a"), known: { gaps: { b: "why" } } }), []);
  assert.match(run({ linux: app("a"), known: { gaps: { b: " " } } })[0], /without a reason/);
  assert.match(run({ known: { gaps: { b: "why" } } })[0], /no longer one-sided/);
  assert.match(run({ linux: app("a"), matrix: row("CAP-1", "done", "missing"), known: { gaps: { b: "x", "CAP-1": "y" } } })[0], /only gets shorter/);
  assert.deepEqual(run({ linux: app("a", "b", "l"), known: { sameFeature: { l: "a" }, gaps: {} } }), [], "one feature under two names");
});

test("the readers see names behind a path, comments and cfg lines", () => {
  assert.deepEqual([...commands(app("crate::x::a", "// note\n b", "#[cfg(windows)]\n c"))], ["a", "b", "c"]);
  assert.deepEqual(oneSided("no table\n| CAP-9 | x | done | missing |"), []);
});

test("both apps can save an export and a per-second CSV, with the Save window behind it", () => {
  for (const file of ["lib.rs", "linux_gui.rs"]) {
    const source = readFileSync(new URL(`../../src-tauri/src/${file}`, import.meta.url), "utf8");
    for (const name of ["save_export", "save_series_csv"]) assert.ok(commands(source).has(name), `${file} does not register ${name}`);
    assert.match(source, /\.plugin\(tauri_plugin_dialog::init\(\)\)/, `${file} does not start the Save window`);
  }
});
