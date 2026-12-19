// The drive-map preset: the coarse matrix in the bench editor's preset list, its cells and order matching the engine
// (drive_map.rs COARSE_* and order()), one pass, the burst protocol on, and no TRIM opt-in set (only the operator sets it).
// Run: node --import ./scripts/checks/tsResolve.mjs --test scripts/checks/drive-map-standard.test.mjs
import assert from "node:assert/strict";
import test from "node:test";
import { readFileSync } from "node:fs";
import { BENCHMARKS } from "../../src/benchmarks/index.ts";
import { benchmark } from "../../src/benchmarks/prosumer/drive-map-standard.ts";

const rust = readFileSync(new URL("../../src-tauri/src/bench/drive_map.rs", import.meta.url), "utf8");
const nums = (name) => {
  const m = rust.match(new RegExp(`pub const ${name}: \\[[^=]*= \\[([^\\]]*)\\]`));
  assert.ok(m, `${name} in drive_map.rs`);
  return m[1].split(",").map((x) => x.trim()).filter(Boolean);
};

test("the preset is in the bench editor's list, with a unique id, in the prosumer lane", () => {
  const found = BENCHMARKS.filter((b) => b.id === "drive-map-standard");
  assert.equal(found.length, 1);
  assert.equal(found[0].lane, "prosumer");
  assert.match(found[0].name, /Drive map/);
});

test("the preset is the engine's coarse drive map: 5 x 3 x 6 = 90 rows, one pass, burst protocol on, method drive-map", () => {
  assert.equal(benchmark.rows.length, 90);
  assert.equal(benchmark.method, "drive-map");
  assert.equal(benchmark.method_profile, "coarse");
  assert.equal(benchmark.burst_protocol, true);
  assert.equal(benchmark.repeat, 1);
  assert.ok(!benchmark.drive_map_rotate, "rotation off");
  assert.equal(benchmark.drive_map_repeats, undefined, "one pass (the default)");
  assert.ok(!benchmark.drive_map_trim_opt_in, "the TRIM opt-in is never set by a preset");
});

test("the axes are the engine's COARSE constants", () => {
  const qds = [...new Set(benchmark.rows.map((r) => r.qd))].sort((a, b) => a - b);
  const reads = [...new Set(benchmark.rows.map((r) => r.read))].sort((a, b) => a - b);
  const blocks = [...new Set(benchmark.rows.map((r) => r.bs))].sort((a, b) => a - b);
  assert.deepEqual(qds, nums("COARSE_QDS").map(Number));
  assert.deepEqual(reads, nums("COARSE_READ_PCTS").map(Number));
  // Rust writes each block as "N << K" (or a plain number); evaluate it the same way.
  const rustBlocks = nums("COARSE_BLOCKS").map((x) => {
    const m = x.replace(/\s/g, "").match(/^(\d+)(?:<<(\d+))?$/);
    assert.ok(m, `a COARSE_BLOCKS entry reads as a number: ${x}`);
    return Number(m[1]) * 2 ** Number(m[2] ?? 0);
  });
  assert.equal(rustBlocks.length, 6);
  assert.deepEqual(blocks, rustBlocks);
});

test("names match the engine's cell names and the order is read-only first, then writes by bytes in flight", () => {
  for (const r of benchmark.rows) assert.match(r.name, /^RND (4KiB|16KiB|64KiB|256KiB|1MiB|4MiB) Q(1|4|16|64|256) R(0|50|100)%$/, r.name);
  assert.equal(new Set(benchmark.rows.map((r) => r.name)).size, 90, "every cell is unique");
  const firstWrite = benchmark.rows.findIndex((r) => r.read < 100);
  assert.ok(benchmark.rows.slice(0, firstWrite).every((r) => r.read === 100), "reads first");
  assert.ok(benchmark.rows.slice(firstWrite).every((r) => r.read < 100), "writes after");
  const flight = benchmark.rows.slice(firstWrite).map((r) => r.bs * r.qd);
  assert.ok(flight.every((f, i) => i === 0 || flight[i - 1] <= f), "writes in bytes-in-flight order");
  assert.equal(benchmark.rows[benchmark.rows.length - 1].name, "RND 4MiB Q256 R0%", "the largest in-flight write runs last");
});

test("the preset's run fields are the engine's drive map config: 5 s gap, no pinning, Submit clock, median, rows with no window", () => {
  const rustMethod = readFileSync(new URL("../../src-tauri/src/bench/method.rs", import.meta.url), "utf8");
  const gap = rustMethod.match(/const BURST_GAP_MS: u64 = (\d+);/);
  assert.ok(gap, "BURST_GAP_MS in method.rs");
  assert.equal(benchmark.gap_ms, Number(gap[1]));
  assert.equal(benchmark.affinity, "none", "burst_affinity(1) is Affinity::None");
  assert.equal(benchmark.tuning?.clock, "submit", "the drive map uses MapIO's Submit clock");
  assert.equal(benchmark.headline_policy, "median");
  assert.equal(benchmark.pattern, "random");
  assert.equal(benchmark.secs, 5, "the engine's default window (DEFAULT_MIN_WINDOW_SECS)");
  assert.ok(benchmark.rows.every((r) => r.secs === undefined), "the planner gives each row its window");
});

test("the name says what it measures and the caveats name the recovery TRIM", () => {
  assert.match(benchmark.name, /QD 1–256/);
  assert.match(benchmark.name, /4 KiB–4 MiB/);
  assert.ok(benchmark.caveats.some((c) => /Recovery TRIM/.test(c) && /Allow the recovery TRIM/.test(c)));
});

test("the assistant's profile check takes the preset, refuses the TRIM opt-in, and names no other method", async () => {
  const { validProfile } = await import("../../src/assistantActions.ts");
  assert.equal(validProfile(benchmark), true, "the preset is a valid proposal");
  assert.equal(validProfile({ ...benchmark, drive_map_trim_opt_in: true }), false, "the TRIM opt-in is operator-only");
  assert.equal(validProfile({ ...benchmark, method: "cdm-8.0.4" }), false, "only the drive map is a method a proposal may name");
  assert.equal(validProfile({ ...benchmark, drive_map_repeats: 11 }), false, "repeats above 10 are refused");
  assert.equal(validProfile({ ...benchmark, drive_map_repeats: 3, drive_map_rotate: true }), true);
});
