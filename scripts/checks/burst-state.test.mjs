// Burst run state in the Markdown summary and the JSON export (PLAN-burst-time-limits item 3): a cache cliff is always shown
// with its state, a run with no cliff says so, and a run saved before these fields prints nothing extra.
// Run: node --import ./scripts/checks/tsResolve.mjs --test scripts/checks/burst-state.test.mjs
import "./tsResolve.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const { buildRunMarkdown } = await import("../../src/export/runReports.ts");
const { runToJson } = await import("../../src/runExport.ts");
const { cliffLine, runStateLine } = await import("../../src/burstState.ts");

const base = JSON.parse(readFileSync(new URL("./fixtures/compare/sample-old-08.json", import.meta.url), "utf8"));
const GB = 1e9;
const runState = { volume_total_bytes: 2000 * GB, volume_free_bytes: 1760 * GB, fill_pct: 12, disk_bytes: 2000 * GB, trim_ran: false, temp_c_start: 38, temp_c_end: 52.5 };
const cliffRow = { bytes_written_before_row: 179.2 * GB, idle_secs_before_row: 0 };
const cliff = { at_secs: 9, row_bytes: 41.2 * GB, run_bytes: 220.4 * GB, post_cliff_bytes_per_sec: 1.9 * GB, reference_bytes_per_sec: 6.9 * GB, share: 0.7 };
const withRows = (rows) => ({ ...base, results: base.results.map((r, i) => ({ ...r, ...(rows[i] ?? {}) })) });

test("a cliff is shown with row, bytes, fill, idle, TRIM and the post-cache rate", () => {
  assert.equal(
    cliffLine("w", 3, cliffRow, runState, { ramp_secs: 2, window_secs: 5, cache_cliff: cliff }),
    "cliff at 220.4 GB written (row 3: 41.2 GB) at 12% full, 0 s idle before, TRIM off; post-cache 1.9 GB/s",
  );
});

test("no cliff says how long the drive was written", () => {
  assert.equal(
    cliffLine("w", 2, { bytes_written_before_row: 0 }, runState, { ramp_secs: 3.2, window_secs: 5.01 }),
    "no cliff seen in 8.2 s of writing",
  );
});

test("a cliff with missing state says not recorded instead of guessing", () => {
  const t = cliffLine("w", 1, {}, undefined, { ramp_secs: 0, window_secs: 0, cache_cliff: { run_bytes: 10 * GB, row_bytes: 2 * GB } });
  assert.equal(t, "cliff at 10.0 GB written (row 1: 2.0 GB) at fill not recorded, idle not recorded, TRIM not recorded; post-cache rate not recorded");
});

test("a row the detector did not watch prints no cliff line", () => {
  assert.equal(cliffLine("w", 1, undefined, runState, undefined), null);
  assert.equal(cliffLine("w", 1, null, runState, { ramp_secs: 1, window_secs: 5, cache_cliff: cliff }), null);
});

test("the run state line names volume, fill, disk, TRIM and temperatures", () => {
  assert.equal(runStateLine(runState), "volume 2000.0 GB, 12% full (1760.0 GB free), disk 2000.0 GB, TRIM off, drive 38.0 to 52.5 C");
  assert.equal(runStateLine({}), null);
  assert.equal(runStateLine(undefined), null);
});

test("Markdown shows the burst state section for a run that has it", () => {
  const run = withRows([{ burst_run_state: runState, burst_row_state: cliffRow, burst_run: { planned: {}, actual: { ramp_secs: 2, window_secs: 5, cache_cliff: cliff } } }]);
  const md = buildRunMarkdown(run);
  assert.match(md, /## Burst cache state/);
  assert.ok(md.includes("- Run state: volume 2000.0 GB, 12% full"));
  assert.ok(md.includes(`${run.results[0].name}: cliff at 220.4 GB written (row 1: 41.2 GB) at 12% full, 0 s idle before, TRIM off; post-cache 1.9 GB/s`));
});

test("an old run (no burst state fields) prints nothing extra", () => {
  const md = buildRunMarkdown(base);
  assert.ok(!md.includes("Burst cache state") && !md.includes("cliff"));
  assert.equal(buildRunMarkdown(withRows([])), md);
});

test("the JSON export carries the new fields and an old run's JSON has none", () => {
  const run = withRows([{ burst_run_state: runState, burst_row_state: cliffRow }]);
  const back = JSON.parse(runToJson(run));
  assert.deepEqual(back.results[0].burst_run_state, runState);
  assert.deepEqual(back.results[0].burst_row_state, cliffRow);
  assert.ok(!runToJson(base).includes("burst_row_state"));
});

test("a named cliff cause is printed with its readings, and heat not ruled out is said", () => {
  const named = { ...cliff, cause: "fast_cache_full", cause_evidence: ["The fast write cache filled after 41.20 GB in the row."], heat_checked: false };
  const l = cliffLine("w", 1, cliffRow, runState, { ramp_secs: 2, window_secs: 5, cache_cliff: named });
  assert.ok(l.endsWith("; cause: fast (SLC) cache full; the rate after it is the direct native-NAND (TLC/QLC) write rate (heat not ruled out)"), l);
  const md = buildRunMarkdown(withRows([{ burst_run_state: runState, burst_row_state: cliffRow, burst_run: { planned: {}, actual: { ramp_secs: 2, window_secs: 5, cache_cliff: named } } }]));
  assert.ok(md.includes("  - The fast write cache filled after 41.20 GB in the row."), md);
  assert.ok(!cliffLine("w", 1, cliffRow, runState, { ramp_secs: 2, window_secs: 5, cache_cliff: cliff }).includes("cause"), "an old run's cliff names no cause");
});

test("the run view shows the burst state of a real burst run on G: in plain lines", async () => {
  const { burstStateLines } = await import("../../src/burstState.ts");
  const run = JSON.parse(readFileSync(new URL("./fixtures/burst/sample-burst.json", import.meta.url), "utf8"));
  const lines = burstStateLines(run);
  assert.equal(lines[0], "Run state: volume 2000.4 GB, 1.9% full (1962.9 GB free), disk 2000.4 GB, TRIM off, drive 29.9 to 30.9 C");
  assert.match(lines[1], /^rnd4k-q32t16-write: no cliff seen in [0-9.]+ s of writing$/);
  assert.equal(lines.some((l) => l.startsWith("- ") || l.startsWith("#")), false, "no Markdown marks in the view lines");
  assert.deepEqual(burstStateLines({ ...run, results: [] }), [], "a run with no burst state shows nothing");
});
