// The fine drive-map preset: the full matrix in the bench editor's preset list, its cells and order matching the engine
// (drive_map.rs FULL_* and order()), three repeats with rotation, the burst protocol on, burst rows only (no sustained, byte-capped or
// step rows), and no TRIM opt-in set (only the operator sets it).
// Run: node --import ./scripts/checks/tsResolve.mjs --test scripts/checks/drive-map-fine.test.mjs
import assert from "node:assert/strict";
import test from "node:test";
import { readFileSync } from "node:fs";
import { BENCHMARKS } from "../../src/benchmarks/index.ts";
import { toConfig } from "../../src/benchProfile.ts";
import { benchmark } from "../../src/benchmarks/prosumer/drive-map-fine.ts";

const rust = readFileSync(new URL("../../src-tauri/src/bench/drive_map.rs", import.meta.url), "utf8");
const nums = (name) => {
  const m = rust.match(new RegExp(`pub const ${name}: \\[[^=]*= \\[([^\\]]*)\\]`));
  assert.ok(m, `${name} in drive_map.rs`);
  // Entries are plain numbers or shifts ("1 << 10"), so each is evaluated as a left shift.
  return m[1].split(",").map((x) => x.trim()).filter(Boolean).map((x) => {
    const sh = x.split("<<").map((t) => Number(t.trim()));
    return sh.length === 2 ? sh[0] * 2 ** sh[1] : sh[0];
  });
};

test("the preset is in the bench editor's list, with a unique id, in the prosumer lane", () => {
  const found = BENCHMARKS.filter((b) => b.id === "drive-map-fine");
  assert.equal(found.length, 1);
  assert.equal(found[0].lane, "prosumer");
  assert.match(found[0].name, /Drive map fine/);
});

test("the preset is the engine's full drive map: 10 x 5 x 15 = 750 rows, three repeats with rotation, burst protocol on, method drive-map", () => {
  assert.equal(benchmark.rows.length, 750);
  assert.equal(benchmark.method, "drive-map");
  assert.equal(benchmark.method_profile, "full");
  assert.equal(benchmark.burst_protocol, true);
  assert.equal(benchmark.repeat, 1, "repeat is passes per row, not the drive map's whole-matrix repeats");
  assert.equal(benchmark.drive_map_repeats, 3, "three whole-matrix repeats by default");
  assert.equal(benchmark.drive_map_rotate, true, "rotation on by default");
  assert.ok(!benchmark.drive_map_trim_opt_in, "the TRIM opt-in is never set by a preset");
});

test("the preset loads with its repeats and rotation: the bench editor copies the preset and toConfig sends both to the engine", () => {
  // BenchSetupWizard's workload card calls onProfile({ ...b, tuning }): the same spread, then toConfig.
  const loaded = { ...benchmark, tuning: benchmark.tuning };
  const c = toConfig(loaded, "G:", "Drive map (fine)");
  assert.equal(c.drive_map_repeats, 3);
  assert.equal(c.drive_map_rotate, true);
  assert.equal(c.drive_map_trim_opt_in, undefined, "the TRIM opt-in stays unset until the operator sets it");
  assert.equal(c.method, "drive-map");
});

test("burst rows only: every row is time-based, with no byte cap, no sustained step, no precondition and no trim or idle step", () => {
  for (const r of benchmark.rows) {
    assert.equal(r.stop, "time", `${r.name} is time-based`);
    assert.equal(r.max_bytes, undefined, `${r.name} has no byte cap`);
    assert.equal(r.step_kind, undefined, `${r.name} is a workload row, not a step`);
    assert.ok(!r.pre, `${r.name} is not a precondition`);
  }
});

test("the axes are the engine's FULL constants", () => {
  const qds = [...new Set(benchmark.rows.map((r) => r.qd))].sort((a, b) => a - b);
  const reads = [...new Set(benchmark.rows.map((r) => r.read))].sort((a, b) => a - b);
  const blocks = [...new Set(benchmark.rows.map((r) => r.bs))].sort((a, b) => a - b);
  assert.deepEqual(qds, nums("FULL_QDS"));
  assert.deepEqual(reads, nums("FULL_READ_PCTS"));
  assert.deepEqual(blocks, nums("FULL_BLOCKS"));
});

test("every (QD, read, block) cell is present exactly once, and names are unique", () => {
  const keys = new Set(benchmark.rows.map((r) => `${r.qd}|${r.read}|${r.bs}`));
  assert.equal(keys.size, 750);
  assert.equal(new Set(benchmark.rows.map((r) => r.name)).size, 750);
});

test("read-only cells run first, then write-containing cells by bytes in flight ascending", () => {
  const firstWrite = benchmark.rows.findIndex((r) => r.read < 100);
  assert.ok(benchmark.rows.slice(0, firstWrite).every((r) => r.read === 100), "read-only first");
  const writes = benchmark.rows.slice(firstWrite);
  for (let i = 1; i < writes.length; i++) assert.ok(writes[i - 1].bs * writes[i - 1].qd <= writes[i].bs * writes[i].qd, "bytes in flight ascend");
  assert.deepEqual(benchmark.rows.at(-1) && [benchmark.rows.at(-1).bs, benchmark.rows.at(-1).qd], [8 << 20, 512], "the largest write cell runs last");
});
