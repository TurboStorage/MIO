import { test } from "node:test";
import assert from "node:assert/strict";
import { readdir, readFile } from "node:fs/promises";

/** Every source file of the screens, with its text. */
async function sources(folder) {
  const found = [];
  for (const entry of await readdir(folder, { withFileTypes: true })) {
    const at = new URL(entry.name + (entry.isDirectory() ? "/" : ""), folder);
    if (entry.isDirectory()) found.push(...(await sources(at)));
    else if (/\.tsx?$/.test(entry.name)) found.push([entry.name, await readFile(at, "utf8")]);
  }
  return found;
}

test("no screen picks an engine by itself from the Windows version", async () => {
  const all = await sources(new URL("../../src/", import.meta.url));
  for (const [name, text] of all) {
    if (name !== "api.ts") assert.doesNotMatch(text, /benchIsWin11Plus/, name);
    assert.doesNotMatch(text, /engineProfilePatch\([^)]*["']ioring["']/, name);
  }
});

test("the engine changes only when one is picked, and IoRing can be picked", async () => {
  const wizard = await readFile(new URL("../../src/components/BenchSetupWizard.tsx", import.meta.url), "utf8");
  const picks = wizard.match(/engineProfilePatch\(/g) ?? [];
  assert.equal(picks.length, 1, "the one call is the engine card the user clicks");
  assert.match(wizard, /onProfile\(engineProfilePatch\(profile, eng\)\)/);
  assert.match(wizard, /ioring: \{\s*group: "native",\s*title: "MapIO IoRing/);
});

test("the code that resolves a run's engine never asks which Windows it is", async () => {
  for (const name of ["bench/engines.rs", "bench/runner.rs", "bench/spec.rs"]) {
    const text = await readFile(new URL(`../../src-tauri/src/${name}`, import.meta.url), "utf8");
    assert.doesNotMatch(text, /is_win11_plus|windows_build/, name);
  }
});
