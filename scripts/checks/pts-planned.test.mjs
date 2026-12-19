import assert from "node:assert/strict";
import test from "node:test";
import { readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import path from "node:path";
import { PTS_BENCHMARKS, PTS_PROFILES, PTS_NOT_RUNNABLE } from "../../src/benchmarks/pts-standard.ts";

// No PTS test is planned-only any more. Clause 13 (CBW) and clause 14 (DIRTH) run through the engine and are presets; PTS_NOT_RUNNABLE lists nothing the engine cannot run.
const here = path.dirname(fileURLToPath(import.meta.url));

test("no clause is listed as not runnable, and DIRTH is a preset, not a listed gap", async () => {
  assert.deepEqual(PTS_NOT_RUNNABLE, []);
  const dirth = PTS_BENCHMARKS.find((b) => b.id === "pts-demand-intensity");
  assert.ok(dirth, "the DIRTH preset exists (pts-demand-intensity)");
  assert.equal(dirth.name, "Demand Intensity / Response Time Histogram (DIRTH) Test: SNIA PTS 2.0.2 (Enterprise)");
  assert.ok(PTS_BENCHMARKS.some((b) => b.id === "pts-demand-intensity-client"), "and its Client preset");
});

test("the Rust side runs DIRTH through execute, and no planned-only refusal is left", async () => {
  const src = await readFile(path.resolve(here, "../../src-tauri/src/pts.rs"), "utf8");
  assert.doesNotMatch(src, /is_planned_only|PLANNED_ONLY/, "the planned-only set and its refusal are gone");
  assert.match(src, /if plan\.test == PtsTest::Dirth \{\s*return execute_dirth\(/, "execute hands DIRTH to execute_dirth");
});

test("the DIRTH preset carries the long-run warning and no drive is refused by serial", () => {
  const b = PTS_BENCHMARKS.find((x) => x.id === "pts-demand-intensity");
  assert.ok(b.caveats.some((c) => c.startsWith("Long run:")), "DIRTH carries the long-run warning");
  assert.ok(!b.caveats.some((c) => /burst only|test drive/i.test(c)), "no caveat names special drives");
});

test("the timed tests (clauses 11 to 13) are presets with the long-run warning", () => {
  for (const id of ["pts-host-idle-recovery", "pts-host-idle-recovery-client", "pts-cross-stimulus-recovery", "pts-cross-stimulus-recovery-client", "pts-calibrated-blend-workload"]) {
    const b = PTS_BENCHMARKS.find((x) => x.id === id);
    assert.ok(b, `preset ${id} exists`);
    assert.ok(b.caveats.some((c) => c.startsWith("Long run:")), `${id} carries the long-run warning`);
    assert.ok(!b.caveats.some((c) => /burst only|test drive/i.test(c)), `${id} names no special drives`);
  }
  assert.equal(PTS_PROFILES.length, 18, "nine tests, Enterprise and Client");
  assert.equal(PTS_BENCHMARKS.length, 18, "nine tests, Enterprise and Client");
});

test("the engine has no serial-based PTS refusal", async () => {
  const pts = await readFile(path.resolve(here, "../../src-tauri/src/pts.rs"), "utf8");
  const runner = await readFile(path.resolve(here, "../../src-tauri/src/bench/runner.rs"), "utf8");
  assert.doesNotMatch(pts + runner, /burst_only_refusal|ALLOWED_SERIALS/);
});
