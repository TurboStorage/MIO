import test from "node:test";
import assert from "node:assert/strict";
import {
  commitReviewerStage,
  createReviewerAttempt,
  markReviewerAttemptStopped,
  markReviewerAttemptBlocked,
  validateReviewerResume,
} from "../../src/benchmarks/reviewer-attempt-store.ts";

class MemoryStore {
  saved = null;
  saves = 0;
  fail = false;
  async get() { return this.saved ? structuredClone(this.saved) : null; }
  async putAtomic(value) {
    this.saves++;
    if (this.fail) throw new Error("disk full");
    this.saved = structuredClone(value);
  }
}

const start = () => createReviewerAttempt({
  id: "attempt-1",
  workflowId: "toms-enterprise-express",
  workflowVersion: 3,
  targetIdentity: "serial:ABC123",
  evidence: { scratch: "sha256:111", "prep:random": "prep-v4" },
  now: 100,
});

test("stage boundary writes one complete snapshot and keeps stopped partial evidence", async () => {
  const store = new MemoryStore();
  const partial = { row: "four-corners/read-4k", completedOps: 320, p99Us: 830 };
  const withStage = await commitReviewerStage(store, start(), {
    stageId: "four-corners", status: "stopped", startedAt: 120, finishedAt: 155,
    result: partial, actualWritesBytes: 4096, stopReason: "user requested stop",
  });
  const stopped = await markReviewerAttemptStopped(store, withStage, "user requested stop", 156);
  assert.equal(store.saves, 2);
  assert.deepEqual(stopped.stageAttempts[0].result, partial);
  assert.equal(stopped.stageAttempts[0].actualWritesBytes, 4096);
  assert.equal(stopped.actualWritesBytes, 4096);
  assert.equal((await store.get("attempt-1")).status, "stopped");
});

test("persistence failure is surfaced and is not treated as a successful stage commit", async () => {
  const store = new MemoryStore();
  store.fail = true;
  await assert.rejects(commitReviewerStage(store, start(), {
    stageId: "four-corners", status: "completed", startedAt: 120, finishedAt: 155,
    actualWritesBytes: 4096,
  }), /disk full/);
  assert.equal(store.saved, null);
});

test("stage evidence delta and imported result share one atomic attempt snapshot", async () => {
  const store = new MemoryStore();
  const prior = start();
  const next = await commitReviewerStage(store, prior, {
    stageId: "external-result", status: "imported", startedAt: 120, finishedAt: 155,
    result: { artifactIdentity: "fio:sha256:a" }, actualWritesBytes: 0,
    evidenceDelta: { "import:external-result": "fio:sha256:a" },
  });
  assert.equal(store.saves, 1);
  assert.equal(next.evidence["import:external-result"], "fio:sha256:a");
  assert.equal(store.saved.stageAttempts[0].status, "imported");
  store.fail = true;
  const previous = structuredClone(store.saved);
  await assert.rejects(commitReviewerStage(store, next, {
    stageId: "external-result", status: "imported", startedAt: 156, finishedAt: 157,
    result: { artifactIdentity: "fio:sha256:b" }, actualWritesBytes: 0,
    evidenceDelta: { "import:external-result": "fio:sha256:b" },
  }), /disk full/);
  assert.deepEqual(store.saved, previous, "failed transaction leaves last complete snapshot untouched");
});

test("invalidated completed attempts can be durably marked blocked", async () => {
  const store = new MemoryStore();
  const completed = { ...start(), status: "completed" };
  const blocked = await markReviewerAttemptBlocked(store, completed, "linked artifact missing", 200);
  assert.equal(blocked.status, "blocked");
  assert.equal(blocked.stopReason, "linked artifact missing");
  assert.equal((await store.get(completed.id)).status, "blocked");
});

test("resume rejects a changed target identity", () => {
  const verdict = validateReviewerResume(start(), {
    workflowVersion: 3,
    targetIdentity: "serial:OTHER",
    evidence: { scratch: "sha256:111", "prep:random": "prep-v4" },
    stages: [],
  });
  assert.equal(verdict.canResume, false);
  assert.equal(verdict.blockers[0].code, "target_changed");
});

test("changed scratch and prep evidence require the stages that can re-establish them", () => {
  const verdict = validateReviewerResume(start(), {
    workflowVersion: 3,
    targetIdentity: "serial:ABC123",
    evidence: { scratch: "sha256:222", "prep:random": "prep-v5" },
    stages: [
      { id: "scratch-setup", establishesEvidence: ["scratch"] },
      { id: "random-prep", establishesEvidence: ["prep:random"] },
      { id: "four-corners" },
    ],
  });
  assert.equal(verdict.canResume, false);
  assert.deepEqual(verdict.blockers.filter((b) => b.code === "evidence_changed").map((b) => b.reestablishStageId), ["scratch-setup", "random-prep"]);
});

test("missing evidence and changed workflow version remain explicit blockers", () => {
  const verdict = validateReviewerResume(start(), {
    workflowVersion: 4,
    targetIdentity: "serial:ABC123",
    evidence: { scratch: null },
    stages: [{ id: "scratch-setup", establishesEvidence: ["scratch"] }],
  });
  assert.equal(verdict.canResume, false);
  assert.ok(verdict.blockers.some((b) => b.code === "workflow_version"));
  assert.ok(verdict.blockers.some((b) => b.code === "evidence_missing" && b.reestablishStageId === "scratch-setup"));
});

test("resume does not require evidence from future preparation stages", () => {
  const incomplete = { ...start(), evidence: { scratch: "sha256:111" } };
  const verdict = validateReviewerResume(incomplete, {
    workflowVersion: 3,
    targetIdentity: "serial:ABC123",
    evidence: { scratch: "sha256:111", "prep:random": "prep-v4" },
    stages: [{ id: "random-prep", establishesEvidence: ["prep:random"] }],
  });
  assert.equal(verdict.canResume, true);
  assert.equal(verdict.nextStageId, "random-prep");
});

test("resume requires evidence for completed preparation stages even if its saved token was removed", () => {
  const completedPrep = { ...start(), evidence: { scratch: "sha256:111" }, stageAttempts: [
    { stageId: "random-prep", attempt: 1, status: "completed", startedAt: 100, finishedAt: 101, actualWritesBytes: 0 },
  ] };
  const verdict = validateReviewerResume(completedPrep, {
    workflowVersion: 3,
    targetIdentity: "serial:ABC123",
    evidence: { scratch: "sha256:111", "prep:random": "prep-v4" },
    stages: [{ id: "random-prep", establishesEvidence: ["prep:random"] }],
  });
  assert.ok(verdict.blockers.some((b) => b.code === "evidence_missing" && b.evidenceKey === "prep:random"));
});

test("workflow resume refuses missing evidence that no stage can re-establish", () => {
  const verdict = validateReviewerResume(start(), {
    workflowVersion: 3,
    targetIdentity: "serial:ABC123",
    evidence: { scratch: "sha256:111" },
    stages: [{ id: "four-corners" }],
  });
  assert.ok(verdict.blockers.some((b) => b.code === "evidence_missing"));
  assert.ok(verdict.blockers.some((b) => b.code === "no_reestablish_stage"));
});
