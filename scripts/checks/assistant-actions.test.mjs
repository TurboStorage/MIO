import { test } from "node:test";
import assert from "node:assert/strict";
import { BUILTIN, parseProfileJson, toTest } from "../../src/benchProfile.ts";
import { dispatchApprovedAction, parseAssistantAction, validProfile, sameAssistantAction } from "../../src/assistantActions.ts";

test("approval matches the action shown for review, independent of JSON key order", () => {
  const reviewed = { version: 1, kind: "request_start" };
  assert.equal(sameAssistantAction(reviewed, { kind: "request_start", version: 1 }), true);
  assert.equal(sameAssistantAction(reviewed, { version: 1, kind: "select_result", result_id: 7 }), false);
});

test("no action side effect runs before exact backend approval and current-state revalidation", async () => {
  const actions = [
    { version: 1, kind: "propose_profile", base_revision: 3, profile: structuredClone(BUILTIN[0]) },
    { version: 1, kind: "request_start" },
    { version: 1, kind: "request_stop", job_id: "job-1" },
    { version: 1, kind: "select_result", result_id: 7 },
  ];
  for (const [index, reviewed] of actions.entries()) {
    const changed = actions[(index + 1) % actions.length];
    let effects = 0;
    const apply = async () => { effects++; };
    assert.equal(await dispatchApprovedAction(reviewed, changed, () => true, apply), false);
    assert.equal(effects, 0, `${reviewed.kind} mismatch caused an effect`);
    assert.equal(await dispatchApprovedAction(reviewed, reviewed, () => false, apply), false);
    assert.equal(effects, 0, `${reviewed.kind} stale state caused an effect`);
    assert.equal(await dispatchApprovedAction(reviewed, reviewed, () => true, apply), true);
    assert.equal(effects, 1, `${reviewed.kind} confirmed action was not applied exactly once`);
  }
});

test("built-in profiles remain valid without newly added optional fields", () => {
  // A sweep profile (the fullness sweep writes ballast files into the test volume) is not one the assistant may propose.
  for (const profile of BUILTIN.filter((p) => !p.sweep)) assert.equal(validProfile(profile, { allowSteps: !!profile.pts }), true, profile.name);
  for (const profile of BUILTIN.filter((p) => p.sweep)) {
    assert.equal(validProfile(profile), false, `${profile.name}: the assistant never proposes a sweep`);
    assert.equal(validProfile(profile, { allowSteps: true }), true, `${profile.name}: the editor and the file importer take it`);
    assert.equal(validProfile({ ...profile, sweep: { ...profile.sweep, levels_pct: [0, 101] } }, { allowSteps: true }), false, "a level above 100% is refused");
    assert.equal(validProfile({ ...profile, sweep: { ...profile.sweep, kind: "latency_search" } }, { allowSteps: true }), false, "no other sweep kind");
    assert.equal(validProfile({ ...profile, sweep: { ...profile.sweep, extra: 1 } }, { allowSteps: true }), false, "no unknown sweep keys");
  }
  // A PTS plan purges the drive: the assistant path never accepts one, nor the quiet-gate switch.
  const pts = BUILTIN.find((profile) => profile.pts);
  assert.ok(pts);
  assert.equal(validProfile(pts), false);
  assert.equal(validProfile({ ...structuredClone(BUILTIN.find((profile) => !profile.pts)), dev_skip_quiet_gate: true }, { allowSteps: true }), false, "the dev switch needs a pts plan");
});

test("DirectStorage profiles are accepted but assistant proposals cannot name external archive paths", () => {
  const profile = structuredClone(BUILTIN.find((candidate) => candidate.name === "Official: MapIO-DS-v1 (8 GiB Standard)"));
  assert.ok(profile);
  assert.equal(validProfile(profile), true);
  profile.rows[0].ds_archive_path = "C:\\private\\data.mds";
  assert.equal(validProfile(profile), false);
});

test("start requests cannot name a target or supply a run configuration", () => {
  assert.deepEqual(parseAssistantAction('{"version":1,"kind":"request_start"}'), { version: 1, kind: "request_start" });
  assert.equal(parseAssistantAction('{"version":1,"kind":"request_start","target":"PhysicalDrive1"}'), null);
});

test("navigation actions accept only app-owned tab IDs", () => {
  assert.deepEqual(parseAssistantAction('{"version":1,"kind":"navigate_tab","tab":"bench"}'), { version: 1, kind: "navigate_tab", tab: "bench" });
  assert.equal(parseAssistantAction('{"version":1,"kind":"navigate_tab","tab":"https://example.test"}'), null);
  assert.equal(parseAssistantAction('{"version":1,"kind":"navigate_tab","tab":"bench","url":"https://example.test"}'), null);
});

test("profiles reject extra fields and invalid values without clamping", () => {
  const p = structuredClone(BUILTIN[0]);
  assert.ok(parseAssistantAction(JSON.stringify({ version: 1, kind: "propose_profile", base_revision: 3, profile: p })));
  p.rows[0].qd = 0;
  assert.equal(parseAssistantAction(JSON.stringify({ version: 1, kind: "propose_profile", base_revision: 3, profile: p })), null);
  p.rows[0].qd = 1;
  p.rows[0].path = "C:\\";
  assert.equal(parseAssistantAction(JSON.stringify({ version: 1, kind: "propose_profile", base_revision: 3, profile: p })), null);
});

test("a proposed run length has no upper cap; zero, fractions and negatives are still refused", () => {
  const p = structuredClone(BUILTIN[0]);
  const row = p.rows[0];
  row.stop = "time";
  for (const secs of [7201, 86401, 10 ** 9]) {
    p.secs = secs; row.secs = secs;
    assert.equal(validProfile(p), true, `run length ${secs} s`);
  }
  for (const secs of [0, -1, 1.5, Number.NaN, Number.POSITIVE_INFINITY]) {
    p.secs = secs; row.secs = 10;
    assert.equal(validProfile(p), false, `profile run length ${secs}`);
    p.secs = 10; row.secs = secs;
    assert.equal(validProfile(p), false, `row run length ${secs}`);
  }
});

test("30-day and 365-day runs pass validation on a row and on the profile; no row gets a default cap", () => {
  for (const RUN_S of [30 * 24 * 3600, 365 * 24 * 3600]) {
  const p = structuredClone(BUILTIN[0]);
  p.secs = RUN_S;
  for (const stop of ["time", "ops", "bytes", "steady"]) {
    const row = p.rows[0];
    row.stop = stop; row.secs = RUN_S; row.stopVal = stop === "time" ? undefined : 10; delete row.cap;
    assert.equal(validProfile(p), true, `${RUN_S} s row, stop ${stop}`);
    const t = toTest(row);
    assert.equal(t.secs, RUN_S);
    assert.equal(t.cap, undefined, `stop ${stop} names no cap, so it gets none`);
  }
  }
});

test("no run-time ceiling refuses a large value; finite, non-negative and whole-number checks stay", () => {
  const p = structuredClone(BUILTIN[0]);
  const row = p.rows[0];
  row.stop = "time";
  const huge = 10 ** 9;
  // Ceilings that were removed: each large value is accepted.
  row.cap = huge; assert.equal(validProfile(p), true, "row cap");
  row.ramp = huge; assert.equal(validProfile(p), true, "ramp");
  row.stop = "steady"; row.stopVal = huge; assert.equal(validProfile(p), true, "steady stopVal");
  row.stop = "ops"; row.stopVal = huge; assert.equal(validProfile(p), true, "ops stopVal on a non-time stop");
  row.stop = "time";
  row.delay_s = huge; assert.equal(validProfile(p), true, "delay_s");
  row.repeat = huge; assert.equal(validProfile(p), true, "row repeat");
  delete row.repeat; delete row.ramp; delete row.cap;
  p.repeat = huge; assert.equal(validProfile(p), true, "profile repeat");
  p.gap_ms = huge; assert.equal(validProfile(p), true, "profile gap_ms");
  p.pass_gap_ms = huge; assert.equal(validProfile(p), true, "pass_gap_ms");
  delete p.gap_ms; delete p.pass_gap_ms; delete p.repeat;
  // Validity checks that stay.
  for (const [field, bad] of [["ramp", -1], ["ramp", 1.5], ["ramp", Number.NaN], ["cap", -5], ["cap", 0], ["delay_s", 1.5], ["delay_s", -1], ["repeat", 0], ["repeat", 2.5]]) {
    const saved = row[field];
    row[field] = bad;
    assert.equal(validProfile(p), false, `${field} = ${bad} must be refused`);
    row[field] = saved;
    if (saved === undefined) delete row[field];
  }
  for (const [field, bad] of [["repeat", 0], ["repeat", 1.5], ["gap_ms", -1], ["pass_gap_ms", -1]]) {
    const saved = p[field];
    p[field] = bad;
    assert.equal(validProfile(p), false, `profile ${field} = ${bad} must be refused`);
    p[field] = saved;
  }
  row.stop = "steady"; row.stopVal = Number.POSITIVE_INFINITY;
  assert.equal(validProfile(p), false, "stopVal must be finite");
  row.stop = "time"; row.stopVal = 0;
  assert.equal(validProfile(p), false, "a stopVal of zero is meaningless and refused");
});

test("queue depth, threads, block product, size and row count have only the real limits", () => {
  const p = structuredClone(BUILTIN[0]);
  const row = p.rows[0];
  row.stop = "time";
  p.size_mb = 1;
  row.bs = 512; row.qd = 1; row.threads = 1;
  assert.equal(validProfile(p), true, "a 1 MB profile is a valid size");
  p.size_mb = 4194304;
  row.bs = 1 << 20; row.qd = 1024; row.threads = 256;
  assert.equal(validProfile(p), true, "QD 1024 x 256 threads x 1 MiB is accepted");
  row.qd = 65536; assert.equal(validProfile(p), true, "NVMe QD 65536 per queue");
  row.qd = 65537; assert.equal(validProfile(p), false, "above 65536 per queue is refused");
  row.qd = 1; row.threads = 1000; assert.equal(validProfile(p), true, "1000 threads");
  row.threads = 0; assert.equal(validProfile(p), false, "threads must be at least 1");
  row.threads = 1; row.bs = 513; assert.equal(validProfile(p), false, "block size must be a multiple of 512");
  row.bs = 1 << 20;
  p.rows = Array.from({ length: 1001 }, (_, i) => ({ ...structuredClone(row), id: `row-${i}` }));
  assert.equal(validProfile(p), true, "1001 rows: the row count is not a cap");
  row.engine = "dstorage"; row.read = 100; row.bs = 4096; p.rows = [row];
  row.ds_cpu_threads = 1000; row.ds_submit_threads = 1000;
  assert.equal(validProfile(p), true, "DirectStorage thread counts are not capped at 256");
});

test("stop limits must translate to whole engine units without silent clamping", () => {
  const p = structuredClone(BUILTIN[0]);
  const row = p.rows[0];
  row.stop = "ops"; row.stopVal = 1.5;
  assert.equal(validProfile(p), false);
  row.stopVal = 10; row.cap = 1; row.secs = 10;
  assert.equal(validProfile(p), true, "a stated cap smaller than the run no longer refuses it");
  row.cap = 1.5; assert.equal(validProfile(p), false, "cap is a whole number");
  row.cap = 0; assert.equal(validProfile(p), false, "cap must be positive");
  delete row.cap; assert.equal(validProfile(p), true);
  row.stop = "bytes"; row.stopVal = 0.1;
  assert.equal(validProfile(p), false);
  row.stopVal = 0.5; assert.equal(validProfile(p), true);
  row.stop = "steady"; row.stopVal = 0.5;
  assert.equal(validProfile(p), false);
});

test("proposed ranges and row identifiers do not silently change in the engine", () => {
  const p = structuredClone(BUILTIN[0]);
  const row = p.rows[0];
  row.offset_mb = p.size_mb; assert.equal(validProfile(p), false);
  row.offset_mb = 0; row.range_mb = 0; assert.equal(validProfile(p), false);
  row.range_mb = p.size_mb + 1; assert.equal(validProfile(p), false);
  delete row.range_mb; row.align = 1; assert.equal(validProfile(p), false);
  row.align = 512; assert.equal(validProfile(p), true);
  p.rows.push({ ...row }); assert.equal(validProfile(p), false);
});

test("incomplete JSON and unknown action kinds cannot create a proposal", () => {
  assert.equal(parseAssistantAction('{"version":1,"kind":"request_start"'), null);
  assert.equal(parseAssistantAction('{"version":1,"kind":"execute_shell"}'), null);
});

test("profile import rejects invalid data instead of silently clamping it", () => {
  const profile = structuredClone(BUILTIN[0]);
  assert.ok(parseProfileJson(JSON.stringify(profile)));
  profile.rows[0].qd = 0;
  assert.equal(parseProfileJson(JSON.stringify(profile)), null);
});

test("a profile with the burst protocol on and its numbers set is valid, and bad numbers are refused", () => {
  const base = structuredClone(BUILTIN.find((p) => !p.sweep && !p.pts));
  assert.equal(validProfile({ ...base, burst_protocol: true }, { allowSteps: true }), true, "the switch alone");
  assert.equal(validProfile({ ...base, burst_protocol: true, burst_settings: { cliff_share: 0.6, cliff_confirm_ms: 3000, settle_bins: 12 } }, { allowSteps: true }), true, "with numbers");
  assert.equal(validProfile({ ...base, burst_protocol: true, burst_settings: { cliff_share: 0.6 } }), true, "the assistant may propose it too");
  assert.equal(validProfile({ ...base, burst_protocol: "yes" }, { allowSteps: true }), false, "the switch is a boolean");
  assert.equal(validProfile({ ...base, burst_protocol: true, burst_settings: { nonsense: 1 } }, { allowSteps: true }), false, "no unknown burst keys");
  assert.equal(validProfile({ ...base, burst_protocol: true, burst_settings: { cliff_share: -1 } }, { allowSteps: true }), false, "no negative numbers");
  assert.equal(validProfile({ ...base, burst_protocol: true, burst_settings: { cliff_share: Number.NaN } }, { allowSteps: true }), false, "no NaN");
  assert.equal(validProfile({ ...base, burst_protocol: true, burst_settings: { settle_bins: 2.5 } }, { allowSteps: true }), false, "whole-number fields stay whole");
});

test("a saved profile file keeps the burst protocol and its numbers", () => {
  const base = structuredClone(BUILTIN.find((p) => !p.sweep && !p.pts));
  const parsed = parseProfileJson(JSON.stringify({ ...base, burst_protocol: true, burst_settings: { cliff_share: 0.6 } }));
  const p = parsed?.profile ?? parsed;
  assert.ok(p, "the importer takes it");
  assert.equal(p.burst_protocol, true);
  assert.deepEqual(p.burst_settings, { cliff_share: 0.6 });
});

test("a row's warm-source setting is a boolean, reaches the engine row, and is absent when left at the OS default", () => {
  const base = structuredClone(BUILTIN.find((p) => !p.sweep && !p.pts));
  const on = { ...base, rows: base.rows.map((r) => ({ ...r, warm_source: true })) };
  const off = { ...base, rows: base.rows.map((r) => ({ ...r, warm_source: false })) };
  assert.equal(validProfile(on, { allowSteps: true }), true, "on");
  assert.equal(validProfile(off, { allowSteps: true }), true, "off");
  assert.equal(validProfile({ ...base, rows: base.rows.map((r) => ({ ...r, warm_source: "on" })) }, { allowSteps: true }), false, "a boolean only");
  assert.equal(toTest(off.rows[0]).warm_source, false, "off is sent, so Linux can turn it off");
  assert.equal(toTest(on.rows[0]).warm_source, true);
  assert.equal("warm_source" in toTest(base.rows[0]), false, "absent = the engine's OS default");
});
