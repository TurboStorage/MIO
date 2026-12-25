import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { estimateWriteBudget, profilePreflightNotes } from "../../src/benchReadiness.ts";
import { applyBenchEvent, emptyLive } from "../../src/benchState.ts";

const profile = (rows, extra = {}) => ({
  name: "budget test", size_mb: 100, secs: 10, repeat: 2, gap_ms: 0,
  unbuffered: true, write_through: true, pattern: "random", rows, ...extra,
});

test("write budget does not claim a ceiling for mixed byte-stop rows", () => {
  const result = estimateWriteBudget(profile([{ name: "half write", stop: "bytes", stopVal: 50, bs: 4096, read: 50 }]), "file");
  assert.equal(result.preparationBytes, 100 * 1024 ** 2);
  assert.equal(result.measuredUpperBoundBytes, null);
  assert.equal(result.totalUpperBoundBytes, null);
  assert.deepEqual(result.unboundedRows, ["half write"]);
});

test("ops and offered rates do not imply a hard write ceiling", () => {
  const result = estimateWriteBudget(profile([
    { name: "ops", stop: "ops", stopVal: 1000, bs: 4096, read: 70 },
    { name: "paced", stop: "time", secs: 10, bs: 4096, read: 0, rate_iops: 1000, threads: 4 },
  ]), "file");
  assert.equal(result.measuredUpperBoundBytes, null);
  assert.equal(result.totalUpperBoundBytes, null);
});

test("replay may write even if the row specifies 100 percent reads", () => {
  const result = estimateWriteBudget(profile([{ name: "replay", stop: "time", bs: 4096, read: 100, replay_trace: "trace" }]), "file");
  assert.equal(result.totalUpperBoundBytes, null);
});

test("uncapped writes and SPRandom make the total ceiling explicitly unknown", () => {
  const result = estimateWriteBudget(profile([
    { name: "uncapped", stop: "time", secs: 10, bs: 4096, read: 0 },
  ], { sprandom: true }), "file");
  assert.equal(result.totalUpperBoundBytes, null);
  assert.deepEqual(result.unboundedRows, ["uncapped", "SPRandom preconditioning"]);
});

test("raw read-only runs have no file preparation writes", () => {
  const result = estimateWriteBudget(profile([{ name: "read", stop: "time", secs: 10, bs: 4096, read: 100 }]), "raw");
  assert.equal(result.preparationBytes, 0);
  assert.equal(result.totalUpperBoundBytes, 0);
});

test("a raw SPRandom phase does not claim a zero write ceiling", () => {
  const result = estimateWriteBudget(profile([{ name: "conditioning", step_kind: "sprandom", stop: "time", bs: 4096, read: 100 }]), "raw");
  assert.equal(result.totalUpperBoundBytes, null);
  assert.ok(result.unboundedRows.includes("conditioning"));
});

test("preflight names tracking, telemetry, dropped settings, and the start-time quiet recheck", () => {
  const notes = profilePreflightNotes(profile([{ name: "read", stop: "time", secs: 10, bs: 4096, read: 100 }]), {
    targetSelected: true, tracking: true, telemetry: true, notApplied: ["Fsync is not applied."],
  });
  assert.ok(notes.some((item) => /File tracking/.test(item.title)));
  assert.ok(notes.some((item) => /Drive telemetry/.test(item.title)));
  assert.ok(notes.some((item) => item.detail.includes("Fsync is not applied.")));
  assert.ok(notes.some((item) => /checked at start/.test(item.title)));
});

test("new benchmark setup keeps the full detail editor visible beside drag-and-drop", () => {
  const source = fs.readFileSync(path.join(process.cwd(), "src/components/BenchSetupWizard.tsx"), "utf8");
  assert.ok(source.includes('<div id="bench-editor" className="bw-adv-body"') && source.includes("{children}") && source.includes("<PreRunSummary summary={beforeStartSummary} />"));
  assert.ok(!source.includes("showAdvancedRows"));
  assert.ok(!source.includes("WORKLOAD_BLOCKS") && !source.includes("bw-seq-list"));
  assert.ok(fs.readFileSync(path.join(process.cwd(), "src/components/BenchEditor.tsx"), "utf8").includes("draggable:"));
});

test("progress starts a fresh elapsed clock for each pass event", () => {
  let live = applyBenchEvent(emptyLive(), { kind: "Start", index: 0, total: 1, name: "row" });
  live = applyBenchEvent(live, { kind: "Tick", index: 0, t: 9, bps: 1, iops: 1 });
  live = applyBenchEvent(live, { kind: "Pass", index: 0, pass: 2, passes: 3, warmup: false, secs: 10 });
  assert.equal(live.elapsedS, 0);
});
