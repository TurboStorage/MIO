import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { requiresNewReviewerAttempt, reviewerRawTargetIdentity, reviewerVolumeIdentity } from "../../src/benchmarks/reviewer-target.ts";
import { buildPacedQosProfile, qosPilotSeed, REVIEWER_QOS_VARIANTS, parseQosLadder } from "../../src/benchmarks/reviewer-qos.ts";
import { REVIEWER_WORKFLOWS } from "../../src/benchmarks/reviewer-workflows.ts";
import { validateReviewerResume, createReviewerAttempt } from "../../src/benchmarks/reviewer-attempt-store.ts";
import { toConfig } from "../../src/benchProfile.ts";
const gProbe = JSON.parse(readFileSync(new URL("./fixtures/probe/sample-win-probe.json", import.meta.url), "utf8"));

test("volume attempt identity uses probed serial, model and namespace rather than matching drive metadata", () => {
  const snapshot = structuredClone(gProbe);
  snapshot.namespace_name = "nvme0n1";
  const first = reviewerVolumeIdentity("G:", snapshot);
  assert.ok(first.identity);
  assert.match(first.identity.identity, /serial:fixture-serial-01/);
  assert.match(first.identity.identity, /model:mapio test ssd/);
  assert.match(first.identity.identity, /namespace:nvme0n1/);
  const changed = reviewerVolumeIdentity("G:", { ...snapshot, identify: { ...snapshot.identify, serial: "OTHER-SERIAL" } });
  assert.ok(changed.identity);
  assert.notEqual(first.identity.identity, changed.identity.identity);
});

test("missing stable serial blocks resume even when the volume label, capacity, model and letter look unchanged", () => {
  const missing = reviewerVolumeIdentity("G:", { target: "G:", identify: { serial: "  ", model: "same model" } });
  assert.equal(missing.identity, null);
  assert.match(missing.reason, /stable device identity/i);
  const prior = createReviewerAttempt({ id: "old", workflowId: "toms-enterprise-express", workflowVersion: 1, targetIdentity: "volume:g:|serial:known|model:same model|namespace:unknown", evidence: {} });
  const result = validateReviewerResume(prior, { workflowVersion: 1, targetIdentity: missing.identity?.identity ?? "", evidence: {}, stages: [] });
  assert.equal(result.canResume, false);
  assert.ok(result.blockers.some((item) => item.code === "target_changed"));
});

test("Windows storage serial is a fallback and raw disk identity keeps the explicit serial", () => {
  const win = reviewerVolumeIdentity("G:", { windows_serial: "WIN-ABC", identify: { serial: "", model: "Drive Model" }, namespace_id: 2 });
  assert.equal(win.identity?.source, "windows_serial");
  assert.match(win.identity?.identity ?? "", /serial:win-abc/);
  assert.match(win.identity?.identity ?? "", /namespace:id:2/);
  const raw = reviewerRawTargetIdentity(4, "Raw Model", "RAW-44");
  assert.equal(raw.identity?.identity, "raw|serial:raw-44|model:raw model|namespace:unknown");
  assert.equal(raw.identity?.locator, "PhysicalDrive4");
  assert.equal(reviewerRawTargetIdentity(4, "Raw Model", "").identity, null);
});

test("changed preparation evidence creates a fresh attempt instead of leaving downstream stages completed", () => {
  const prior = createReviewerAttempt({ id: "old", workflowId: "toms-enterprise-full", workflowVersion: 1, targetIdentity: "serial:drive-a", evidence: { "prep:random": "prepared-v1" } });
  prior.stageAttempts.push({ stageId: "steady-state", attempt: 1, status: "completed", startedAt: 1, finishedAt: 2, actualWritesBytes: 64 });
  assert.equal(requiresNewReviewerAttempt(prior, "serial:drive-a", "prep:random", "prepared-v2"), true);
  assert.equal(requiresNewReviewerAttempt(prior, "serial:drive-a", "prep:random", "prepared-v1"), false);
  assert.equal(requiresNewReviewerAttempt({ ...prior, evidence: { "prep:random": "" } }, "serial:drive-a", "prep:random", "prepared-v1"), true, "a cleared captured token invalidates dependent results");
  const removed = { ...prior, evidence: {} };
  removed.stageAttempts.push({ stageId: "random-prep", attempt: 1, status: "completed", startedAt: 3, finishedAt: 4, actualWritesBytes: 0, result: { kind: "operator_evidence", key: "prep:random", value: "prepared-v1" } });
  assert.equal(requiresNewReviewerAttempt(removed, "serial:drive-a", "prep:random", "prepared-v1"), false, "unchanged evidence can be recovered from its durable stage result");
  assert.equal(requiresNewReviewerAttempt(removed, "serial:drive-a", "prep:random", "prepared-v2"), true, "removing the snapshot token cannot hide a changed preparation");
  assert.equal(requiresNewReviewerAttempt(prior, "serial:drive-b", "prep:random", "prepared-v1"), true);
  assert.equal(prior.stageAttempts[0].status, "completed", "the old evidence record remains intact for audit");
});

const pilotRun = {
  id: 17, label: "Slow pilot", results: REVIEWER_QOS_VARIANTS.map((variant, index) => ({
    seq: false, bs: variant.bs, read_pct: variant.read, qd: 32, threads: 4,
    iops: [40000, 32000, 28000, 20000][index], test_spec: { rate_iops: null },
  })),
};

test("QoS ladder is seeded only from a four-shape pilot and all variants use identical fixed-arrival rates", () => {
  const seed = qosPilotSeed(pilotRun);
  assert.ok(seed);
  assert.equal(seed.ceilingIops, 20000);
  assert.deepEqual(seed.rates, [5000, 10000, 15000, 20000]);
  assert.deepEqual(parseQosLadder("5000, 10000; 15000 20000"), seed.rates);
  assert.equal(qosPilotSeed({ ...pilotRun, results: pilotRun.results.slice(0, 3) }), null);

  const template = REVIEWER_WORKFLOWS.find((workflow) => workflow.id === "pcper-paced-qos").stages.find((stage) => stage.id === "qos-4k-mix").profile;
  for (const variant of REVIEWER_QOS_VARIANTS) {
    const profile = buildPacedQosProfile(template, variant.id, seed.rates);
    assert.deepEqual(profile.rows.map((row) => row.rate_iops), seed.rates);
    assert.ok(profile.rows.every((row) => row.arrival === "fixed" && row.bs === variant.bs && row.read === variant.read && row.qd === 32 && row.threads === 4 && row.secs === 30 && row.ramp === 5));
    assert.ok(profile.rows.every((row) => row.stop === "time" && row.stopVal == null), "paced rows must not inherit the template's steady-state stop rule");
    const config = toConfig(profile, "G:", "paced QoS stage");
    assert.deepEqual(config.tests.map((row) => row.rate_iops), seed.rates, "offered IOPS reaches the reviewed engine config");
    assert.ok(config.tests.every((row) => row.arrival === "fixed" && row.bs === variant.bs && row.read_pct === variant.read && row.qd === 32 && row.threads === 4 && row.secs === 30 && row.ramp === 5));
    assert.ok(config.tests.every((row) => row.steady == null), "fixed-window paced loads must reach the engine without an inherited steady-state stop");
  }
});
