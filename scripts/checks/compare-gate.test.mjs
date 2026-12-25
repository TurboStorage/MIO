// Device-free checks of src/compareGate.ts: when the headline delta may be shown, and on which basis.
//   node --test scripts/checks/compare-gate.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const G = await import(new URL("../../src/compareGate.ts", import.meta.url).href);

const d = (field, a, b, kind = "setting") => ({ field, kind, a, b });
const gate = (diffs, o = {}) => G.compareGate({ sameRun: false, pending: false, failed: false, diffs, ...o });

test("CPU lists and tuning differences withhold the delta", () => {
  for (const diff of [d("affinity_list", [0, 1], [2, 3]), d("tuning", { loop_mode: "batch" }, { loop_mode: "lookaside" })]) {
    assert.equal(G.deltaAllowed(gate([diff]), false), false);
  }
});

test("no differences: same settings, delta allowed without acknowledgement", () => {
  const g = gate([]);
  assert.equal(g.status, "match");
  assert.equal(g.mustAcknowledge, false);
  assert.equal(G.deltaAllowed(g, false), true);
});

test("the same run on both sides, and a check still pending", () => {
  assert.equal(G.compareGate({ sameRun: true, pending: false, failed: false, diffs: null }).status, "same");
  const p = G.compareGate({ sameRun: false, pending: true, failed: false, diffs: null });
  assert.equal(p.status, "pending");
  assert.equal(G.deltaAllowed(p, false), false);
  assert.equal(G.deltaAllowed(p, true), false, "acknowledging cannot show a delta before the check is back");
});

test("a failed check fails closed: withheld until acknowledged", () => {
  for (const g of [gate(null, { failed: true, error: "boom" }), gate(null)]) {
    assert.equal(g.status, "failed");
    assert.equal(g.mustAcknowledge, true);
    assert.equal(G.deltaAllowed(g, false), false);
    assert.equal(G.deltaAllowed(g, true), true);
  }
  assert.equal(gate(null, { failed: true, error: "boom" }).error, "boom");
});

test("each measurement setting that differs blocks, with its group named", () => {
  const cases = [
    ["manifest.engine", "iocp", "lookaside", "I/O engine and target"],
    ["unbuffered", true, false, "cache mode"],
    ["write_through", true, false, "cache mode"],
    ["affinity", "none", "round_robin", "CPU pinning"],
    ["repeat", 1, 5, "passes and timing"],
    ["headline_policy", "median", "peak", "passes and timing"],
    ["secs", 5, 10, "passes and timing"],
    ["pattern", "random", "zeros", "workload"],
  ];
  for (const [field, a, b, group] of cases) {
    const g = gate([d(field, a, b)]);
    assert.equal(g.status, "mismatch", field);
    assert.equal(g.mustAcknowledge, true, field);
    assert.equal(g.blocking[0].group, group, field);
    assert.equal(G.deltaAllowed(g, false), false, field);
    assert.equal(G.deltaAllowed(g, true), true, field);
  }
});

test("the summary names the groups once and the booleans read on/off", () => {
  const g = gate([d("unbuffered", true, false), d("write_through", true, false), d("affinity", "none", "round_robin")]);
  assert.equal(g.summary, "Differs in cache mode, CPU pinning");
  assert.deepEqual([g.blocking[0].a, g.blocking[0].b], ["on", "off"]);
});

test("a setting only one run recorded is unverified: withheld until acknowledged, never read as a match", () => {
  const g = gate([d("manifest.engine", null, "iocp")]);
  assert.equal(g.status, "unverified");
  assert.equal(g.mustAcknowledge, true);
  assert.equal(g.unverified[0].a, "not recorded");
  assert.match(g.summary, /^Not recorded in one or both runs: I\/O engine and target$/);
  assert.equal(G.deltaAllowed(g, false), false);
});

test("a real difference outranks an unrecorded one, and both are reported", () => {
  const g = gate([d("repeat", 1, 5), d("manifest.engine", null, "iocp")]);
  assert.equal(g.status, "mismatch");
  assert.equal(g.blocking.length, 1);
  assert.equal(g.unverified.length, 1);
  assert.match(g.summary, /Differs in passes and timing; not recorded in one or both runs: I\/O engine and target/);
});

test("context differences (drive, app, OS and links) never block", () => {
  const g = gate([d("drive_model", "A", "B", "drive"), d("app_version", "1", "2", "app"), d("os_build", "1", "2", "os"), d("manifest.link_negotiated", "x", "y", "drive")]);
  assert.equal(g.status, "context");
  assert.equal(g.mustAcknowledge, false);
  assert.equal(g.context.length, 4);
  assert.equal(G.deltaAllowed(g, false), true);
  assert.equal(g.context.find((i) => i.field === "manifest.link_negotiated").label, "link negotiated");
});

test("measurement settings and future unknown settings fail closed", () => {
  for (const field of ["seed", "sprandom", "gap_ms", "pass_gap_ms", "manifest.fs_type", "manifest.power_plan", "future_setting"]) {
    const g = gate([d(field, 1, 2)]);
    assert.equal(G.deltaAllowed(g, false), false, field);
  }
});

test("per-test settings differences and missing definitions withhold the delta", () => {
  const a = { name: "A", bs: 4096, qd: 1, threads: 1, seq: false, read_pct: 100, secs: 5, ramp: 0 };
  const b = { ...a, name: "B", secs: 30 };
  const changes = G.compareTestSpecs([{test_spec: a}, {test_spec: a}], [{test_spec: b}, {test_spec: a}]);
  assert.equal(G.deltaAllowed(gate(changes), false), false);
  assert.ok(changes.some((x) => x.field.includes("secs")));
  assert.equal(G.compareTestSpecs([{test_spec: a}], [{test_spec: {...a, name: "renamed"}}]).length, 0);
  assert.equal(G.deltaAllowed(gate(G.compareTestSpecs([{}], [{}])), false), false);
});

test("BenchRunner gates every chart overlay and pairs selected rows by workload, not display name", () => {
  const runner = readFileSync(new URL("../../src/components/BenchRunner.tsx", import.meta.url), "utf8");
  assert.ok(runner.includes("deltaAllowed(comparisonGate, comparisonAcknowledged)"));
  assert.ok(runner.includes("<CompareGateBanner gate={comparisonGate}"));
  assert.ok(runner.includes('what="chart overlay"'));
  assert.ok(runner.includes('pairResults(results, cmpOverlay.results).find((pair) => pair.a === sel)?.b'));
  assert.ok(!runner.includes('cmp.results.find((r) => r.name === sel.name)'), "names are presentation labels, not pairing keys");
  assert.ok(runner.includes('field: "chart overlay workload rows"'), "unpaired workloads must block overlays");
});

test("context values missing on one side are still context, and never unverified", () => {
  const g = gate([d("drive_revision", null, "1.0", "drive")]);
  assert.equal(g.status, "context");
});

test("an entry where both sides are unrecorded or equal is ignored", () => {
  assert.equal(gate([d("repeat", null, null)]).status, "match");
  assert.equal(gate([d("repeat", 3, "3")]).status, "match");
});

test("every blocking field exists in runDiff.ts's list of compared fields", () => {
  const src = readFileSync(new URL("../../src/runDiff.ts", import.meta.url), "utf8");
  for (const f of G.BLOCKING_FIELDS) {
    assert.ok(src.includes(`  ${f}:`) || src.includes(`  "${f}":`), `runDiff.ts has no field ${f}: the name is wrong or the field was removed`);
  }
});

const side = (mbps, o = {}) => ({ mbps, passes: 3, headline_policy: "median", ...o });

test("row delta on medians when both runs have one, showing the medians", () => {
  const r = G.compareRow(side(300, { median_mbps: 200 }), side(500, { median_mbps: 220 }));
  assert.equal(r.basis, "median");
  assert.equal(r.aValue, 200);
  assert.equal(r.bValue, 220);
  assert.ok(Math.abs(r.pct - 10) < 1e-9);
  assert.deepEqual(r.notes, []);
});

test("spread compares the same B value used for the delta", () => {
  const d = G.compareRow(side(105, {median_mbps: 100}), side(120, {median_mbps: 100}));
  assert.equal(G.withinSpread(d, [90, 110]), true);
  assert.equal(G.withinSpread(d, [90]), null);
  assert.equal(G.withinSpread(null, [90, 110]), null);
});

test("row delta falls back to headline for BOTH sides when only one has a median, and says so", () => {
  const r = G.compareRow(side(300, { median_mbps: 200 }), side(330));
  assert.equal(r.basis, "headline");
  assert.equal(r.aValue, 300, "the value shown for A is the headline, not its median");
  assert.equal(r.bValue, 330);
  assert.ok(Math.abs(r.pct - 10) < 1e-9);
  assert.ok(r.notes.some((n) => /Only one run has a median/.test(n)));
});

test("a headline that is the median in one run and the fastest pass in the other is flagged", () => {
  const r = G.compareRow(side(100, { headline_policy: "median" }), side(100, { headline_policy: "peak" }));
  assert.equal(r.basis, "headline");
  assert.ok(r.notes.some((n) => /median in A and the fastest pass in B/.test(n)));
  // A legacy result without a policy counts as the fastest pass.
  assert.ok(G.compareRow(side(100, { headline_policy: "median" }), side(100, { headline_policy: undefined })).notes.some((n) => /fastest pass in B/.test(n)));
  // One pass each: the policy makes no difference, so no note.
  assert.deepEqual(G.compareRow(side(100, { passes: 1, headline_policy: "median" }), side(100, { passes: 1, headline_policy: "peak" })).notes, []);
});

test("different pass counts are noted on either basis", () => {
  const r = G.compareRow(side(300, { median_mbps: 200, passes: 1 }), side(330, { median_mbps: 220, passes: 5 }));
  assert.equal(r.basis, "median");
  assert.ok(r.notes.some((n) => /A has 1 pass, B has 5/.test(n)));
});

test("row delta is not computed from a missing, zero or non-numeric A, or a non-numeric B", () => {
  assert.equal(G.compareRow(side(0), side(100)), null);
  assert.equal(G.compareRow(side(NaN), side(100)), null);
  assert.equal(G.compareRow(side(100), side(NaN)), null);
  assert.equal(G.compareRow(side(100, { median_mbps: 0 }), side(100, { median_mbps: 50 })), null);
});

test("row delta direction: B slower than A is negative", () => {
  assert.ok(Math.abs(G.compareRow(side(200), side(150)).pct + 25) < 1e-9);
});

test("timing basis: an older run without a value against a current run is unverified, with the reason", () => {
  const g = gate([d("timing_basis", null, "last_completion")]);
  assert.equal(g.status, "unverified");
  assert.equal(g.mustAcknowledge, true);
  assert.equal(G.deltaAllowed(g, false), false);
  assert.equal(g.unverified[0].group, "timing basis");
  assert.equal(g.unverified[0].a, "not recorded");
  assert.match(g.unverified[0].hint, /50 ms/);
  assert.match(g.summary, /^Not recorded in one or both runs: timing basis$/);
});

test("timing basis: two current runs match, two old runs are not flagged, and a changed basis blocks", () => {
  assert.equal(gate([d("timing_basis", "last_completion", "last_completion")]).status, "match");
  assert.equal(gate([d("timing_basis", null, null)]).status, "match");
  const g = gate([d("timing_basis", "last_completion", "poll_50ms")]);
  assert.equal(g.status, "mismatch");
  assert.equal(g.blocking[0].group, "timing basis");
});

test("timing basis: the backend records it and compares it under the same names", () => {
  const rs = readFileSync(new URL("../../src-tauri/src/bench/result.rs", import.meta.url), "utf8") + readFileSync(new URL("../../src-tauri/src/bench/runner.rs", import.meta.url), "utf8");
  assert.ok(rs.includes('TIMING_BASIS: &str = "last_completion";'));
  assert.ok(rs.includes("timing_basis: TIMING_BASIS.to_string(),"), "a run no longer records its timing basis");
  assert.ok(rs.includes('("timing_basis", "setting")'), "bench_compare no longer reports the timing basis");
  assert.ok(G.BLOCKING_FIELDS.includes("timing_basis"));
});

test("a field without an explanation carries no hint", () => {
  assert.equal(gate([d("repeat", 1, 5)]).blocking[0].hint, undefined);
});

test("two runs without a test in common are not said to have the same settings", () => {
  const version = { field: "manifest.driver_version", kind: "drive", a: "10.0.26100.1", b: "10.0.26100.9" };
  for (const diffs of [[], [version]]) {
    const none = gate(diffs, { pairs: 0 });
    assert.equal(none.title, "No test is in both runs: nothing to compare");
    assert.equal(none.context.length, diffs.length, "what differs is still listed");
    assert.match(gate(diffs, { pairs: 1 }).title, /^Same measurement settings/);
  }
});
