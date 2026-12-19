import test from "node:test";
import assert from "node:assert/strict";
import { createReviewerAttempt, commitReviewerStage } from "../../src/benchmarks/reviewer-attempt-store.ts";
import { REVIEWER_WORKFLOWS } from "../../src/benchmarks/reviewer-workflows.ts";
import { makeReviewerImportReference, reviewerImportCandidates, reviewerImportLinkBlockers, reviewerImportMatch } from "../../src/benchmarks/reviewer-imports.ts";
import { importedRunIdentity } from "../../src/charts/contracts.ts";
import { normalizedRunFingerprint } from "../../src/benchmarks/reviewer-imports.ts";
import { parseAiSuiteExport } from "../../src/import/aiSuite.ts";

class MemoryStore {
  saved = null;
  async putAtomic(attempt) { this.saved = structuredClone(attempt); }
}

const consumer = REVIEWER_WORKFLOWS.find((workflow) => workflow.id === "toms-consumer");
const enterprise = REVIEWER_WORKFLOWS.find((workflow) => workflow.id === "toms-enterprise-full");
const checkpointBaseline = enterprise.stages.find((stage) => stage.id === "checkpoint-baseline-read");
const checkpointConcurrent = enterprise.stages.find((stage) => stage.id === "checkpoint-concurrent-write");

const context = { workload: "paced-randread-4k", metric: "iops", unit: "IOPS", timing_basis: "intended_time", window_s: 60, target: "serial:disk-a", cache_state: "direct-io", platform: "bench-a", link: "pcie-gen4-x4", offered_iops: 50000 };
const run = (tool = "fio", sourceDigest = "sha256:original", rows = [{ name: "read4k", seq: false, bs: 4096, read_pct: 100, qd: 32, threads: 4, iops: 50000, mbps: 0, hist: [], ios: 1000 }], comparison = context) => ({
  tool, version: "3.41", source_file: "pilot.json", source_digest: sourceDigest, source_status: "available_verified", label: "Imported pilot", when_ms: 10, rows, notes: [], comparison,
});

test("import matching requires the stage's exact app tool and workload-compatible checkpoint phase", () => {
  const pcmarkStage = consumer.stages.find((stage) => stage.id === "consumer-pcmark10");
  assert.equal(reviewerImportMatch(pcmarkStage, run("pcmark10")).eligible, true);
  assert.match(reviewerImportMatch(pcmarkStage, run("3dmark")).reasons.join(" "), /requires pcmark10/);
  assert.equal(reviewerImportMatch(checkpointBaseline, run("fio")).eligible, true);
  assert.equal(reviewerImportMatch(checkpointBaseline, run("fio", "sha256:write", [{ name: "write", seq: false, bs: 4096, read_pct: 0, qd: 32, threads: 4, iops: 100, mbps: 0, hist: [], ios: 100 }])).eligible, false);
  assert.equal(reviewerImportMatch(checkpointConcurrent, run("fio")).eligible, false, "concurrent phase requires both foreground reads and write-bearing rows");
  const mixed = run("fio", "sha256:mixed", [
    { name: "foreground read", seq: false, bs: 4096, read_pct: 100, qd: 32, threads: 4, iops: 50000, mbps: 0, hist: [], ios: 1000 },
    { name: "checkpoint writes", seq: false, bs: 4096, read_pct: 0, qd: 32, threads: 4, iops: 10000, mbps: 0, hist: [], ios: 1000 },
  ]);
  assert.equal(reviewerImportMatch(checkpointConcurrent, mixed).eligible, true);
  assert.throws(() => makeReviewerImportReference(checkpointBaseline, run("fio"), ""), /phase evidence/);
});

test("canonical artifact identity is linked atomically and resolves only while the artifact remains available", async () => {
  const imported = run("fio");
  const reference = makeReviewerImportReference(checkpointBaseline, imported, "Baseline paced reads alone, 60 seconds, same target and engine", 100);
  assert.equal(reference.artifactIdentity, importedRunIdentity(imported));
  const store = new MemoryStore();
  const attempt = createReviewerAttempt({ id: "attempt-import", workflowId: enterprise.id, workflowVersion: enterprise.version, targetIdentity: "serial:disk-a", evidence: {} });
  const committed = await commitReviewerStage(store, attempt, { stageId: checkpointBaseline.id, status: "imported", startedAt: 100, finishedAt: 100, result: reference, actualWritesBytes: 0 });
  assert.equal(store.saved.stageAttempts[0].status, "imported");
  assert.equal(store.saved.stageAttempts[0].result.artifactIdentity, importedRunIdentity(imported));
  assert.deepEqual(reviewerImportLinkBlockers(committed, [imported], enterprise.stages), []);
  assert.ok(reviewerImportLinkBlockers(committed, [], enterprise.stages).some((blocker) => blocker.code === "import_artifact_missing"));
  const staleCompleted = { ...committed, status: "completed" };
  assert.ok(reviewerImportLinkBlockers(staleCompleted, [], enterprise.stages).some((blocker) => blocker.code === "import_artifact_missing"), "completed does not erase a missing import blocker");
  const replacedContent = { ...imported, source_digest: "sha256:changed-content" };
  assert.ok(reviewerImportLinkBlockers(committed, [replacedContent], enterprise.stages).some((blocker) => blocker.code === "import_artifact_missing"));
  const changedRows = { ...imported, rows: imported.rows.map((row) => ({ ...row, iops: row.iops + 1 })) };
  assert.notEqual(normalizedRunFingerprint(imported), normalizedRunFingerprint(changedRows));
  assert.ok(reviewerImportLinkBlockers(committed, [changedRows], enterprise.stages).some((blocker) => blocker.code === "import_artifact_invalid"));
  assert.ok(reviewerImportLinkBlockers(committed, [{ ...imported, source_status: "unavailable" }], enterprise.stages).some((blocker) => blocker.code === "import_artifact_invalid"));
});

test("checkpoint phase choices must use the baseline's same foreground read shape", async () => {
  const baseline = run("fio", "sha256:baseline");
  const ref = makeReviewerImportReference(checkpointBaseline, baseline, "Baseline reads alone", 101);
  const attempt = createReviewerAttempt({ id: "attempt-phases", workflowId: enterprise.id, workflowVersion: enterprise.version, targetIdentity: "serial:disk-a", evidence: {} });
  const withBaseline = await commitReviewerStage(new MemoryStore(), attempt, { stageId: checkpointBaseline.id, status: "imported", startedAt: 101, finishedAt: 101, result: ref, actualWritesBytes: 0 });
  const matching = run("fio", "sha256:concurrent", [
    { name: "foreground read", seq: false, bs: 4096, read_pct: 100, qd: 32, threads: 4, iops: 50000, mbps: 0, hist: [], ios: 1000 },
    { name: "checkpoint writes", seq: false, bs: 4096, read_pct: 0, qd: 32, threads: 4, iops: 10000, mbps: 0, hist: [], ios: 1000 },
  ]);
  const mismatched = run("fio", "sha256:wrong-workload", [
    { name: "foreground read", seq: false, bs: 8192, read_pct: 100, qd: 32, threads: 4, iops: 25000, mbps: 0, hist: [], ios: 1000 },
    { name: "checkpoint writes", seq: false, bs: 4096, read_pct: 0, qd: 32, threads: 4, iops: 10000, mbps: 0, hist: [], ios: 1000 },
  ]);
  assert.deepEqual(reviewerImportCandidates(checkpointConcurrent, [matching, mismatched], withBaseline, enterprise.stages).map(importedRunIdentity), [importedRunIdentity(matching)]);
});

test("checkpoint phase matching fails closed on missing or mismatched structured context", () => {
  const missing = run("fio", "sha256:missing-context", [{ name: "read", seq: false, bs: 4096, read_pct: 100, qd: 32, threads: 4, iops: 50_000, mbps: 0, hist: [], ios: 1000 }], { workload: "paced-randread-4k" });
  assert.equal(reviewerImportMatch(checkpointBaseline, missing).eligible, false);
  assert.match(reviewerImportMatch(checkpointBaseline, missing).reasons.join(" "), /structured offered IOPS.*Operator notes alone/);
  const mismatchedOffer = run("fio", "sha256:other-rate", [{ name: "read", seq: false, bs: 4096, read_pct: 100, qd: 32, threads: 4, iops: 25_000, mbps: 0, hist: [], ios: 1000 }], { ...context, offered_iops: 25_000 });
  const otherTarget = run("fio", "sha256:other-target", undefined, { ...context, target: "serial:disk-b" });
  const baseline = run("fio", "sha256:baseline-context");
  const ref = makeReviewerImportReference(checkpointBaseline, baseline, "operator note", 101);
  const attempt = createReviewerAttempt({ id: "attempt-context", workflowId: enterprise.id, workflowVersion: enterprise.version, targetIdentity: "serial:disk-a", evidence: {} });
  const withBaseline = { ...attempt, stageAttempts: [{ stageId: checkpointBaseline.id, attempt: 1, status: "imported", startedAt: 101, finishedAt: 101, result: ref, actualWritesBytes: 0 }] };
  assert.equal(reviewerImportCandidates(checkpointConcurrent, [mismatchedOffer], withBaseline, enterprise.stages).length, 0);
  assert.equal(reviewerImportCandidates(checkpointConcurrent, [otherTarget], withBaseline, enterprise.stages).length, 0);
});

test("normalized AI imports preserve a declared offered IOPS condition", () => {
  const imported = parseAiSuiteExport(JSON.stringify({
    schema_version: 1, suite: "AI suite", suite_version: "1", platform: "bench-a", link: "pcie-gen4-x4",
    metrics: [{ name: "paced read", key: "iops", value: 50_000, unit: "IOPS", status: "informational", workload: "paced-randread-4k", timing_basis: "intended_time", window_s: 60, target: "serial:disk-a", cache_state: "direct-io", offered_iops: 50_000 }],
  }), "paced.json");
  assert.equal(imported.rows[0].comparison.offered_iops, 50_000);
  assert.throws(() => parseAiSuiteExport(JSON.stringify({
    schema_version: 1, suite: "AI suite", suite_version: "1", metrics: [{ name: "bad", key: "iops", value: 1, unit: "IOPS", status: "informational", workload: "test", offered_iops: 0 }],
  }), "bad.json"), /offered_iops must be positive/);
});

test("all Consumer external app results are explicitly optional, including unsupported adapters", () => {
  const consumerImports = consumer.stages.filter((stage) => stage.action === "import");
  assert.deepEqual(consumerImports.map((stage) => [stage.id, stage.optional, stage.importTools.length > 0]), [
    ["consumer-pcmark10", true, true], ["consumer-3dmark", true, true], ["consumer-atto", true, false],
    ["consumer-cdm", true, true], ["consumer-diskbench", true, false], ["consumer-power-ps5", true, false],
  ]);
});
