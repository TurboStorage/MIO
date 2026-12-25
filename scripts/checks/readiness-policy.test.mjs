import assert from "node:assert/strict";
import test from "node:test";
import { READINESS_POLICIES, evaluateReadiness } from "../../src/readinessPolicy.ts";

const makeQuietSamples = (count = 10, start = 10) =>
  Array.from({ length: count }, (_, i) => ({
    tSec: start + i,
    cpuPct: 5,
    totalDiskMBps: 102,
    ownMBps: 100, // competing = 2 MB/s < 10
    totalDiskIops: 150,
    ownIops: 100, // competing = 50 IOPS < 200
  }));

test("reviewer policy passes only with >=20s recovery and 10 consecutive quiet 1s samples; cache recovery stays false", () => {
  const waiting = evaluateReadiness(READINESS_POLICIES.reviewer, makeQuietSamples(10), { elapsedRecoverySeconds: 15 });
  assert.equal(waiting.status, "waiting");
  assert.equal(waiting.cacheRecoveryEstablished, false);

  const ready = evaluateReadiness(READINESS_POLICIES.reviewer, makeQuietSamples(10), { elapsedRecoverySeconds: 20 });
  assert.equal(ready.status, "ready");
  assert.equal(ready.cacheRecoveryEstablished, false);
  assert.equal(ready.autoTerminatedAnyProcess, false);
  assert.equal(ready.autoRelaxedLimits, false);
  assert.equal(ready.observed.maxCompetingMBps, 2);
  assert.equal(ready.observed.maxCompetingIops, 50);
});

test("missing monitoring telemetry reports unknown (never ready) and stale gaps delay start", () => {
  const noSamples = evaluateReadiness(READINESS_POLICIES.quick, [], { elapsedRecoverySeconds: 0 });
  assert.equal(noSamples.status, "unknown");

  const missingMetric = makeQuietSamples(10);
  missingMetric[4].cpuPct = null;
  assert.equal(evaluateReadiness(READINESS_POLICIES.reviewer, missingMetric, { elapsedRecoverySeconds: 25 }).status, "unknown");

  const gapped = makeQuietSamples(10);
  gapped[5].tSec += 5;
  const gappedVerdict = evaluateReadiness(READINESS_POLICIES.reviewer, gapped, { elapsedRecoverySeconds: 25 });
  assert.equal(gappedVerdict.status, "waiting");
  assert.ok(gappedVerdict.delays.some((d) => /gap/i.test(d)));
});

test("timeout, cancel, and target state shift are reported explicitly", () => {
  const canceled = evaluateReadiness(READINESS_POLICIES.standard, makeQuietSamples(5), { elapsedRecoverySeconds: 5, canceled: true });
  assert.equal(canceled.status, "canceled");

  const noisy = makeQuietSamples(10).map((s) => ({ ...s, cpuPct: 25 }));
  const timedOut = evaluateReadiness(READINESS_POLICIES.reviewer, noisy, {
    elapsedRecoverySeconds: 180,
    baselineState: { temperatureC: 28, priorWritesBytes: 0, fillPct: 10, recoverySeconds: 20 },
    currentState: { temperatureC: 40, priorWritesBytes: 1024, fillPct: 15, recoverySeconds: 20 },
  });
  assert.equal(timedOut.status, "timed_out");
  assert.equal(timedOut.targetStateDiffs.length, 3);
});
