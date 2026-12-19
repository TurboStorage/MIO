import { test } from "node:test";
import assert from "node:assert/strict";
import { applyBenchEvent, emptyLive, skippedRows } from "../../src/benchState.ts";
import { BENCHMARKS } from "../../src/benchmarks/index.ts";
import { BUILTIN, exportFio, importFio, toConfig, toTest } from "../../src/benchProfile.ts";
import { validProfile } from "../../src/assistantActions.ts";

test("uncalibrated AI workload profiles visibly disclose pattern approximation", () => {
  const ids = [
    "llm-load-cold", "ai-checkpoint-small", "loader-comparison", "kv-cache-spill", "moe-streaming",
    "vector-db-diskann", "mlperf-checkpoint-8b", "tom-checkpoint-pilot", "tom-checkpoint-8b", "tom-checkpoint-70b", "mlperf-kv-cache", "mlperf-training-reads",
  ];
  for (const id of ids) {
    const profile = BENCHMARKS.find((b) => b.id === id);
    assert.ok(profile, `missing AI workload profile ${id}`);
    assert.match(profile.summary, /^Pattern approximation:/, `${id} must remain labelled until matched to a capture`);
  }
});

test("fixture event marks the live run synthetic", () => {
  const state = applyBenchEvent(emptyLive(), { kind: "FixtureOnly" });
  assert.equal(state.fixtureOnly, true);
  assert.match(state.name, /not measured/i);
});

test("fixture progress preserves completed rows through a stop", () => {
  const row = { name: "fixture row", ops_r: 12, ops_w: 0 };
  let state = emptyLive();
  state = applyBenchEvent(state, { kind: "Start", total: 1, index: 0, name: "fixture row" });
  state = applyBenchEvent(state, { kind: "Result", result: row });
  state = applyBenchEvent(state, { kind: "Stopped", run: { results: [row] } });
  assert.deepEqual(state.results, [row]);
  assert.equal(state.error, "Stopped");
});

test("phase transitions clear stale progress and keep completed rows", () => {
  let state = applyBenchEvent(emptyLive(), { kind: "Phase", phase: "prepare" });
  state = applyBenchEvent(state, { kind: "Prepare", pct: 100 });
  state = applyBenchEvent(state, { kind: "Phase", phase: "precondition" });
  assert.equal(state.phase, "precondition");
  assert.equal(state.prepare, null);
  state = applyBenchEvent(state, { kind: "Result", result: { name: "fixture" } });
  state = applyBenchEvent(state, { kind: "Phase", phase: "cleanup" });
  assert.equal(state.phase, "cleanup");
  assert.equal(state.results.length, 1);
});

test("a phase step finishes when the following row starts without inventing a result", () => {
  let state = emptyLive([{ name: "Idle", status: "queued" }, { name: "Read", status: "queued" }]);
  state = applyBenchEvent(state, { kind: "Start", total: 2, index: 0, name: "Idle" });
  state = applyBenchEvent(state, { kind: "Idle", total: 2, index: 0, name: "Idle", remaining_s: 1, total_s: 1 });
  state = applyBenchEvent(state, { kind: "Start", total: 2, index: 1, name: "Read" });
  assert.equal(state.rows[0].status, "passed");
  assert.equal(state.rows[1].status, "running");
  assert.equal(state.results.length, 0);
  assert.equal(state.phase, "measurement");
});

test("SPRandom row phase is shown as preconditioning", () => {
  let state = applyBenchEvent(emptyLive(), { kind: "Start", total: 1, index: 0, name: "SPRandom" });
  state = applyBenchEvent(state, { kind: "RowPhase", index: 0, phase: "precondition" });
  assert.equal(state.phase, "precondition");
});

// Round 2 knobs: the no_repeat fio mapping in both directions, fsync_at_close and file_count (engine, fio, back), and the one preset allowed a TRIM step row without the PTS plan.
const kbProfile = (rows, extra = {}) => ({ name: "knobs", size_mb: 1024, secs: 10, repeat: 1, gap_ms: 0, unbuffered: true, write_through: false, pattern: "random", rows, ...extra });
const kbRow = (o) => ({ id: `k${Math.random().toString(36).slice(2, 8)}`, name: "row", seq: false, bs: 4096, read: 0, qd: 1, threads: 1, stop: "time", ...o });

test("fio export: a repeating random row sends norandommap=1 and a no_repeat row sends no flag", () => {
  const repeat = exportFio(kbProfile([kbRow({ name: "rep" })]), "knobs.fio", "linux");
  const once = exportFio(kbProfile([kbRow({ name: "once", no_repeat: true })]), "knobs.fio", "linux");
  assert.match(repeat, /^norandommap=1$/m);
  assert.doesNotMatch(once, /^norandommap=/m);
  const back = importFio("[once]\nrw=randwrite\nbs=4k\niodepth=1\n");
  assert.equal(back.rows[0].no_repeat, true, "a fio job without norandommap is a no-repeat row");
  const backRepeat = importFio("[rep]\nrw=randwrite\nbs=4k\niodepth=1\nnorandommap=1\n");
  assert.notEqual(backRepeat.rows[0].no_repeat, true, "norandommap=1 in fio is a repeating row");
});

test("fsync_at_close and file_count reach the engine test, the fio export and back", () => {
  const p = kbProfile([kbRow({ name: "w", fsync_at_close: true, file_count: 4 }), kbRow({ name: "rd", read: 100, fsync_at_close: true })]);
  assert.equal(toTest(p.rows[0]).fsync_at_close, true);
  assert.equal(toTest(p.rows[0]).file_count, 4);
  const c = toConfig(p, "G:", "knobs");
  assert.equal(c.tests[0].fsync_at_close, true, "the engine applies fsync_at_close, so it is sent");
  assert.equal(c.tests[0].file_count, 4, "the engine applies file_count, so it is sent");
  assert.equal(c.tests[1].fsync_at_close, undefined, "an all-read row has no close fsync (the engine refuses it)");
  assert.ok(!(c.not_applied ?? []).some((s) => /test files not sent/.test(s)), (c.not_applied ?? []).join(" | "));
  assert.equal(toConfig(kbProfile([kbRow({ name: "one", file_count: 1 })]), "G:", "one").tests[0].file_count, undefined, "one file is the default: not sent");
  const fio = exportFio(p, "knobs.fio", "linux");
  assert.match(fio, /^end_fsync=1$/m);
  assert.match(fio, /^nrfiles=4$/m);
  const back = importFio(fio);
  assert.equal(back.rows[0].fsync_at_close, true);
  assert.equal(back.rows[0].file_count, 4);
});

test("fill_pct is gone: a profile that still carries it is not valid and nothing sends it to the engine", () => {
  const c = toConfig({ ...kbProfile([kbRow({})]), fill_pct: 50 }, "G:", "fill");
  assert.equal(c.fill_pct, undefined);
  assert.ok(!(c.not_applied ?? []).some((s) => /Fill level/.test(s)));
  assert.equal(validProfile({ ...structuredClone(BUILTIN.find((profile) => !profile.pts)), fill_pct: 50 }), false);
});

test("the validator takes the new row and profile keys within their ranges and refuses outside them", () => {
  const base = structuredClone(BUILTIN.find((profile) => !profile.pts));
  const withRow = (o) => ({ ...structuredClone(base), rows: [{ ...structuredClone(base.rows[0]), ...o }] });
  assert.equal(validProfile(withRow({ fsync_at_close: true, file_count: 4 })), true);
  assert.equal(validProfile(withRow({ file_count: 0 })), false);
  assert.equal(validProfile(withRow({ file_count: 65 })), true, "no file-count ceiling (device-agnostic-no-caps)");
});

test("only the fresh-vs-used preset may carry a TRIM step row without the PTS plan", () => {
  const fresh = structuredClone(BENCHMARKS.find((b) => b.id === "fresh-vs-used"));
  assert.ok(fresh.rows.some((r) => r.step_kind === "trim"), "fresh-vs-used has its TRIM step");
  assert.equal(validProfile(fresh), true);
  assert.equal(validProfile({ ...structuredClone(fresh), id: "other-preset" }), false, "the same rows under another id are refused");
});

test("TRIM is opt-in and off in every built-in profile and in the config a profile makes", () => {
  for (const p of [...BENCHMARKS, ...BUILTIN]) {
    assert.ok(p.trim_prealloc_opt_in !== true && p.drive_map_trim_opt_in !== true, `${p.id ?? p.name}: profile opt-in is off`);
    for (const r of p.rows) assert.ok(r.trim_opt_in !== true, `${p.id ?? p.name} / ${r.name}: row opt-in is off`);
    const c = toConfig(p, "G:", "x");
    assert.ok(c.drive_map_trim_opt_in !== true, `${p.id ?? p.name}: config sends no drive map TRIM`);
    assert.ok(!c.tests.some((t) => t.trim_opt_in === true), `${p.id ?? p.name}: no row of the config carries the opt-in`);
  }
});
test("rows a run skipped are read from the run record, once each, in the order saved", () => {
  const why = "512 B write: block size 512 bytes is smaller than or not a multiple of the volume's 4096-byte logical sector, which unbuffered I/O needs; not run";
  const other = "512 B read: block size 512 bytes is smaller than or not a multiple of the volume's 4096-byte logical sector, which unbuffered I/O needs; not run";
  assert.deepEqual(skippedRows({ skipped_cells: [why, other, why] }), [why, other]);
  assert.deepEqual(skippedRows({}), []);
});
test("skipped-row notes read the run record, where the engine saves them (never the rows)", async () => {
  const { readFileSync } = await import("node:fs");
  const runner = readFileSync(new URL("../../src/components/BenchRunner.tsx", import.meta.url), "utf8");
  const mounts = readFileSync(new URL("../../src/components/charts/viz/results/mounts.tsx", import.meta.url), "utf8");
  assert.match(runner, /skippedRows\(shown\)/);
  assert.match(mounts, /run\.skipped_cells \?\? \[\]/);
  assert.doesNotMatch(runner + mounts, /results\.flatMap\(\(r\) => r\.skipped_cells/);
});
