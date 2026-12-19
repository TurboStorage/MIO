import assert from "node:assert/strict";
import test from "node:test";
import { base, row } from "../../src/benchmarks/kit.ts";
import { makeComparisonPlan, parseComparisonPlan, recordComparisonRun } from "../../src/benchComparison.ts";
import { toConfig } from "../../src/benchProfile.ts";

const profile = base("same workload", [row({ name: "random read", bs: 4096, qd: 4, threads: 2, read: 100, secs: 3 })], { size_mb: 64, secs: 3, repeat: 2 });
const arm = (id, engine) => ({ id, profile, engine, toolPaths: {} });
const run = (id, label = "A stage", tweaks = {}) => {
  const config = toConfig(profile, "R:", label);
  return {
    id, label, drive: "R:", when: id, size_mb: config.size_mb, secs: config.secs,
    repeat: config.repeat, gap_ms: config.gap_ms, headline_policy: config.headline_policy,
    unbuffered: config.unbuffered, write_through: config.write_through, warmup: config.warmup, no_retest: config.no_retest,
    pass_gap_ms: config.pass_gap_ms, pattern: config.pattern, affinity: config.affinity, affinity_start: config.affinity_start,
    affinity_list: config.affinity_list, numa: config.numa, large_pages: config.large_pages, separate_buffers: config.separate_buffers,
    sync_q1: config.sync_q1, per_entry_stamp: config.per_entry_stamp, seed: config.seed, sprandom: config.sprandom,
    allow_busy_drive: config.allow_busy_drive, ds_standard_id: config.ds_standard_id,
    io_engine: "DiskSpd", drive_model: "Device model", drive_revision: "1", drive_bus: "NVMe",
    drive_serial_hash: "abc123abcdef", results: config.tests.map((test) => ({ name: test.name, test_spec: test })),
    ...tweaks,
  };
};

test("comparison plan builds an interleaved A/B/A schedule", () => {
  const plan = makeComparisonPlan("R:", arm("A", "DiskSpd"), arm("B", "fio"), "ABA");
  assert.deepEqual(plan.order, ["A", "B", "A"]);
  assert.equal(plan.nextIndex, 0);
});

test("a complete stage advances only after target, label, engine, and row settings match", () => {
  const plan = makeComparisonPlan("R:", arm("A", "DiskSpd"), arm("B", "fio"), "ABA");
  const advanced = recordComparisonRun(plan, 0, run(1, "A stage"), "completed", "A stage");
  assert.equal(advanced.nextIndex, 1, advanced.blocker);
  assert.equal(advanced.records[0].runId, 1);
  assert.equal(advanced.targetIdentity, "Device model|1|NVMe|abc123abcdef");
});

test("Rust nulls, default booleans and field ordering do not block a matching row", () => {
  const plan = makeComparisonPlan("R:", arm("A", "DiskSpd"), arm("B", "fio"), "AB");
  const observed = run(11, "A stage");
  observed.results[0].test_spec = { ramp: null, pre: false, flush: false, split_bytes: false, norandommap: false, ...observed.results[0].test_spec };
  assert.equal(recordComparisonRun(plan, 0, observed, "completed", "A stage").nextIndex, 1);
  observed.results[0].test_spec.flush = true;
  assert.match(recordComparisonRun(plan, 0, observed, "completed", "A stage").blocker, /row settings/);
});

test("partial or setting-mismatched runs are retained and do not advance", () => {
  const plan = makeComparisonPlan("R:", arm("A", "DiskSpd"), arm("B", "fio"), "AB");
  const partial = recordComparisonRun(plan, 0, run(2, "A stage", { outcome: "partial" }), "stopped", "A stage");
  assert.equal(partial.nextIndex, 0);
  assert.equal(partial.records[0].status, "stopped");
  const mismatch = recordComparisonRun(plan, 0, run(3, "A stage", { io_engine: "fio" }), "completed", "A stage");
  assert.equal(mismatch.nextIndex, 0);
  assert.match(mismatch.blocker, /engine/i);
});

test("a changed target identity blocks the next comparison stage", () => {
  const plan = makeComparisonPlan("R:", arm("A", "DiskSpd"), arm("B", "fio"), "AB");
  const first = recordComparisonRun(plan, 0, run(4, "A stage"), "completed", "A stage");
  const second = recordComparisonRun(first, 1, run(5, "B stage", { drive_serial_hash: "123456abcdef" }), "completed", "B stage");
  assert.equal(second.nextIndex, 1);
  assert.match(second.blocker, /identity/i);
});

test("unavailable device identity cannot establish a comparison cohort", () => {
  const plan = makeComparisonPlan("R:", arm("A", "DiskSpd"), arm("B", "fio"), "AB");
  const result = recordComparisonRun(plan, 0, run(12, "A stage", { drive_serial_hash: "unavailable" }), "completed", "A stage");
  assert.equal(result.nextIndex, 0);
  assert.match(result.blocker, /identity/i);
});

test("fixture and contaminated results remain recorded but cannot advance", () => {
  const plan = makeComparisonPlan("R:", arm("A", "DiskSpd"), arm("B", "fio"), "AB");
  const fixture = recordComparisonRun(plan, 0, run(6, "A stage", { fixture_only: true }), "completed", "A stage");
  assert.equal(fixture.nextIndex, 0);
  assert.match(fixture.blocker, /fixture/i);
  const contaminated = recordComparisonRun(plan, 0, run(7, "A stage", { results: run(7).results.map((result) => ({ ...result, flags: ["quiet_gate_failed"] })) }), "completed", "A stage");
  assert.equal(contaminated.nextIndex, 0);
  assert.match(contaminated.blocker, /quiet_gate_failed/i);
});

test("a Windows pass-through row at queue depth above 1 (passthrough_not_overlapped) cannot advance a comparison stage", () => {
  const plan = makeComparisonPlan("R:", arm("A", "DiskSpd"), arm("B", "fio"), "AB");
  const flagged = recordComparisonRun(plan, 0, run(8, "A stage", { results: run(8).results.map((result) => ({ ...result, flags: ["passthrough_not_overlapped"] })) }), "completed", "A stage");
  assert.equal(flagged.nextIndex, 0);
  assert.match(flagged.blocker, /passthrough_not_overlapped/);
});

test("tracking and telemetry must match the captured comparison arm", () => {
  const trackedArm = { ...arm("A", "DiskSpd"), tracking: true };
  const plan = makeComparisonPlan("R:", trackedArm, arm("B", "fio"), "AB");
  const mismatch = recordComparisonRun(plan, 0, run(8, "A stage"), "completed", "A stage");
  assert.equal(mismatch.nextIndex, 0);
  assert.match(mismatch.blocker, /tracking or telemetry/i);
});

test("malformed persisted plans are ignored safely", () => {
  assert.equal(parseComparisonPlan("{not json"), null);
  assert.equal(parseComparisonPlan(JSON.stringify({ target: "R:", order: ["A", "B"], nextIndex: 0 })), null);
});

test("affinity: absent and auto send nothing (the engine default is auto), an explicit none is sent so the OS places the workers", () => {
  assert.equal(toConfig(profile, "R:", "x").affinity, undefined);
  assert.equal(toConfig({ ...profile, affinity: "auto" }, "R:", "x").affinity, undefined);
  assert.equal(toConfig({ ...profile, affinity: "none" }, "R:", "x").affinity, "none");
  assert.equal(toConfig({ ...profile, affinity: "l3_local" }, "R:", "x").affinity, "l3_local");
});
