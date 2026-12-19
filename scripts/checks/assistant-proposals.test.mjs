import { test } from "node:test";
import assert from "node:assert/strict";
import { createProposal, approveProposal } from "../../src/assistantProposals.ts";

const state = { profileRevision: 2, targetRevision: 3, target: "/mnt/test", raw: false, jobId: null, resultIds: [12] };
test("file-start proposals require the same selected target at approval", () => {
  const proposal = createProposal({ version: 1, kind: "request_start" }, "issued-id", state);
  assert.ok(proposal);
  assert.equal(approveProposal(proposal, { ...state, target: "/mnt/other" }), null);
  assert.equal(approveProposal(proposal, state), null);
  const reviewedAgain = createProposal({ version: 1, kind: "request_start" }, "new-id", state);
  assert.equal(approveProposal(reviewedAgain, state)?.kind, "request_start");
});
test("switching away and back still invalidates a target review", () => {
  const proposal = createProposal({ version: 1, kind: "request_start" }, "issued", state);
  assert.equal(approveProposal(proposal, { ...state, targetRevision: state.targetRevision + 2 }), null);
});
test("raw starts and fabricated job or result identifiers are refused", () => {
  assert.equal(createProposal({ version: 1, kind: "request_start" }, "issued", { ...state, raw: true }), null);
  assert.equal(createProposal({ version: 1, kind: "request_stop", job_id: "invented" }, "issued", state), null);
  assert.equal(createProposal({ version: 1, kind: "select_result", result_id: 99 }, "issued", state), null);
});
test("navigation proposals are app-owned and reviewed exactly once", () => {
  const proposal = createProposal({ version: 1, kind: "navigate_tab", tab: "bench" }, "issued", state);
  assert.ok(proposal);
  assert.equal(approveProposal(proposal, state)?.tab, "bench");
  assert.equal(approveProposal(proposal, state), null);
  assert.equal(createProposal({ version: 1, kind: "navigate_tab", tab: "https://example.test" }, "other", state), null);
});
test("approval cannot be repeated after the proposal was consumed", () => {
  const proposal = createProposal({ version: 1, kind: "select_result", result_id: 12 }, "issued", state);
  assert.ok(approveProposal(proposal, state));
  assert.equal(approveProposal(proposal, state), null);
});
