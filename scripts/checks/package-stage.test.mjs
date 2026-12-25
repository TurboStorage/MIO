import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

test("the package build copies every local crate the app depends on", () => {
  const script = readFileSync("scripts/package-desktop.mjs", "utf8");
  const crates = [...readFileSync("src-tauri/Cargo.toml", "utf8").matchAll(/^[\w-]+\s*=\s*\{[^}\n]*\bpath\s*=\s*"([^"]+)"/gm)].map(m => m[1]);
  assert.ok(crates.length, "No local crate found: this check reads the manifest wrongly");
  for (const crate of crates) assert.ok(script.includes(JSON.stringify(crate)), `package-desktop.mjs does not copy src-tauri/${crate}`);
});
