/** Durable reviewer workflow snapshots. Each stage boundary replaces one complete attempt record in one IDB transaction. */

export const REVIEWER_ATTEMPT_SCHEMA_VERSION = 1;
const DB_NAME = "mapio-reviewer-workflows";
const DB_VERSION = 1;
const STORE_NAME = "attempts";

export type ReviewerAttemptStatus = "in_progress" | "stopped" | "completed" | "blocked";
export type ReviewerStageStatus = "completed" | "imported" | "failed" | "stopped" | "skipped";

export interface ReviewerStageDescriptor {
  id: string;
  optional?: boolean;
  /** Evidence keys that rerunning this stage can establish, such as `scratch` or `prep:random`. */
  establishesEvidence?: string[];
}

export interface ReviewerStageAttempt {
  stageId: string;
  attempt: number;
  status: ReviewerStageStatus;
  startedAt: number;
  finishedAt: number;
  /** Keep partial and failed measurements for audit; never replace them with an empty retry. */
  result?: unknown;
  actualWritesBytes: number;
  stopReason?: string;
}

export interface ReviewerWorkflowAttempt {
  schemaVersion: number;
  id: string;
  workflowId: string;
  workflowVersion: number;
  status: ReviewerAttemptStatus;
  createdAt: number;
  updatedAt: number;
  targetIdentity: string;
  /** Fingerprints/tokens captured from target, scratch data, and preparation evidence. */
  evidence: Record<string, string>;
  stageAttempts: ReviewerStageAttempt[];
  actualWritesBytes: number;
  stopReason?: string;
}

export interface ReviewerAttemptStore {
  get(id: string): Promise<ReviewerWorkflowAttempt | null>;
  /** Must atomically replace one entire snapshot, or reject without claiming it was saved. */
  putAtomic(attempt: ReviewerWorkflowAttempt): Promise<void>;
}

export interface ResumeBlocker {
  code: "schema_version" | "workflow_version" | "target_changed" | "evidence_missing" | "evidence_changed" | "no_reestablish_stage" | "import_artifact_missing" | "import_artifact_invalid";
  message: string;
  evidenceKey?: string;
  reestablishStageId?: string;
}

export interface ResumeValidation {
  canResume: boolean;
  blockers: ResumeBlocker[];
  nextStageId: string | null;
}

export function createReviewerAttempt(input: {
  id: string;
  workflowId: string;
  workflowVersion: number;
  targetIdentity: string;
  evidence: Record<string, string>;
  now?: number;
}): ReviewerWorkflowAttempt {
  if (!input.id.trim() || !input.workflowId.trim() || !input.targetIdentity.trim()) {
    throw new Error("Attempt id, workflow id, and target identity are required.");
  }
  if (!Number.isInteger(input.workflowVersion) || input.workflowVersion < 1) throw new Error("Workflow version must be a positive integer.");
  const now = input.now ?? Date.now();
  return {
    schemaVersion: REVIEWER_ATTEMPT_SCHEMA_VERSION,
    id: input.id,
    workflowId: input.workflowId,
    workflowVersion: input.workflowVersion,
    status: "in_progress",
    createdAt: now,
    updatedAt: now,
    targetIdentity: input.targetIdentity,
    evidence: { ...input.evidence },
    stageAttempts: [],
    actualWritesBytes: 0,
  };
}

/** Commit a stage boundary as a whole-record transaction, retaining its partial result and actual writes. */
export async function commitReviewerStage(
  store: ReviewerAttemptStore,
  attempt: ReviewerWorkflowAttempt,
  stage: Omit<ReviewerStageAttempt, "attempt"> & { attempt?: number; evidenceDelta?: Record<string, string> },
): Promise<ReviewerWorkflowAttempt> {
  if (!attempt.stageAttempts.some((x) => x.stageId === stage.stageId) && stage.attempt != null && stage.attempt !== 1) {
    throw new Error("First stage attempt must be numbered 1.");
  }
  const prior = attempt.stageAttempts.filter((x) => x.stageId === stage.stageId).reduce((n, x) => Math.max(n, x.attempt), 0);
  const { evidenceDelta, ...stageFields } = stage;
  if (evidenceDelta && Object.entries(evidenceDelta).some(([key, value]) => !key.trim() || typeof value !== "string")) throw new Error("Stage evidence delta must contain named string values.");
  const stageAttempt: ReviewerStageAttempt = { ...stageFields, attempt: stage.attempt ?? prior + 1 };
  validateStageAttempt(stageAttempt);
  const next: ReviewerWorkflowAttempt = {
    ...attempt,
    updatedAt: stage.finishedAt,
    evidence: { ...attempt.evidence, ...(evidenceDelta ?? {}) },
    actualWritesBytes: attempt.actualWritesBytes + stage.actualWritesBytes,
    stageAttempts: [...attempt.stageAttempts, stageAttempt],
    status: stage.status === "stopped" ? "stopped" : "in_progress",
    stopReason: stage.status === "stopped" ? stage.stopReason : undefined,
  };
  validateAttempt(next);
  await store.putAtomic(next);
  return next;
}

export async function markReviewerAttemptBlocked(store: ReviewerAttemptStore, attempt: ReviewerWorkflowAttempt, reason: string, now = Date.now()): Promise<ReviewerWorkflowAttempt> {
  const next = { ...attempt, status: "blocked" as const, stopReason: reason, updatedAt: now };
  validateAttempt(next);
  await store.putAtomic(next);
  return next;
}

export async function markReviewerAttemptStopped(
  store: ReviewerAttemptStore,
  attempt: ReviewerWorkflowAttempt,
  reason: string,
  now = Date.now(),
): Promise<ReviewerWorkflowAttempt> {
  const next = { ...attempt, status: "stopped" as const, stopReason: reason, updatedAt: now };
  validateAttempt(next);
  await store.putAtomic(next);
  return next;
}

/** Complete only after all required stages ended successfully; partial/failed stages remain in the record. */
export async function markReviewerAttemptCompleted(
  store: ReviewerAttemptStore,
  attempt: ReviewerWorkflowAttempt,
  requiredStageIds: readonly string[],
  now = Date.now(),
): Promise<ReviewerWorkflowAttempt> {
  const finished = new Set(attempt.stageAttempts.filter((x) => x.status === "completed" || x.status === "imported" || x.status === "skipped").map((x) => x.stageId));
  const missing = requiredStageIds.filter((id) => !finished.has(id));
  if (missing.length) throw new Error(`Cannot complete workflow; required stages are unfinished: ${missing.join(", ")}`);
  const next = { ...attempt, status: "completed" as const, updatedAt: now, stopReason: undefined };
  validateAttempt(next);
  await store.putAtomic(next);
  return next;
}

/** Revalidate version, device identity, and every captured evidence token before offering resume. */
export function validateReviewerResume(
  attempt: ReviewerWorkflowAttempt,
  input: {
    workflowVersion: number;
    targetIdentity: string;
    evidence: Record<string, string | null | undefined>;
    stages: readonly ReviewerStageDescriptor[];
  },
): ResumeValidation {
  const blockers: ResumeBlocker[] = [];
  if (attempt.schemaVersion !== REVIEWER_ATTEMPT_SCHEMA_VERSION) {
    blockers.push({ code: "schema_version", message: `Attempt schema ${attempt.schemaVersion} is unsupported; create a new attempt.` });
  }
  if (attempt.workflowVersion !== input.workflowVersion) {
    blockers.push({ code: "workflow_version", message: `Workflow version changed from ${attempt.workflowVersion} to ${input.workflowVersion}; restart this workflow.` });
  }
  if (!attempt.targetIdentity || !input.targetIdentity || attempt.targetIdentity !== input.targetIdentity) {
    blockers.push({ code: "target_changed", message: "Target identity is missing or changed; this attempt cannot resume on the selected target." });
  }
  // Validate every token already captured, and require tokens only from preparation stages whose latest
  // attempt actually completed. Future preparation must not prevent the workflow from reaching that stage.
  const latestStatus = new Map<string, ReviewerStageAttempt>();
  for (const stageAttempt of attempt.stageAttempts) {
    const prior = latestStatus.get(stageAttempt.stageId);
    if (!prior || stageAttempt.attempt >= prior.attempt) latestStatus.set(stageAttempt.stageId, stageAttempt);
  }
  const requiredEvidence = new Set(Object.keys(attempt.evidence));
  for (const stage of input.stages) {
    if (latestStatus.get(stage.id)?.status === "completed") for (const key of stage.establishesEvidence ?? []) requiredEvidence.add(key);
  }
  for (const key of requiredEvidence) {
    const expected = attempt.evidence[key];
    const current = input.evidence[key];
    if (expected == null || expected === "" || current == null || current === "") {
      const stage = input.stages.find((candidate) => candidate.establishesEvidence?.includes(key));
      blockers.push({
        code: "evidence_missing",
        evidenceKey: key,
        message: `Required ${key} evidence is missing; ${stage ? `rerun “${stage.id}” to establish it.` : "a new attempt is required."}`,
        ...(stage ? { reestablishStageId: stage.id } : {}),
      });
      if (!stage) blockers.push({ code: "no_reestablish_stage", evidenceKey: key, message: `No workflow stage can re-establish required evidence “${key}”.` });
    } else if (expected !== current) {
      const stage = input.stages.find((candidate) => candidate.establishesEvidence?.includes(key));
      blockers.push({
        code: "evidence_changed",
        evidenceKey: key,
        message: `Required ${key} evidence changed; ${stage ? `rerun “${stage.id}” to establish it.` : "a new attempt is required."}`,
        ...(stage ? { reestablishStageId: stage.id } : {}),
      });
      if (!stage) blockers.push({ code: "no_reestablish_stage", evidenceKey: key, message: `No workflow stage can re-establish changed evidence “${key}”.` });
    }
  }
  const stageDone = new Set(attempt.stageAttempts
    .filter((x) => x.status === "completed" || x.status === "imported" || x.status === "skipped")
    .map((x) => x.stageId));
  const nextStageId = input.stages.find((stage) => !stageDone.has(stage.id))?.id ?? null;
  return { canResume: blockers.length === 0, blockers, nextStageId };
}

export function validateAttempt(attempt: ReviewerWorkflowAttempt): void {
  if (!attempt.id || !attempt.workflowId || !attempt.targetIdentity) throw new Error("Attempt identity fields must be present.");
  if (!Number.isInteger(attempt.workflowVersion) || attempt.workflowVersion < 1) throw new Error("Attempt workflow version is invalid.");
  if (!Number.isFinite(attempt.createdAt) || !Number.isFinite(attempt.updatedAt)) throw new Error("Attempt timestamps are invalid.");
  if (!attempt.evidence || typeof attempt.evidence !== "object" || Array.isArray(attempt.evidence)) throw new Error("Attempt evidence must be an object.");
  if (!Array.isArray(attempt.stageAttempts) || !Number.isFinite(attempt.actualWritesBytes) || attempt.actualWritesBytes < 0) throw new Error("Attempt stage history or write total is invalid.");
  for (const stage of attempt.stageAttempts) validateStageAttempt(stage);
}

function validateStageAttempt(stage: ReviewerStageAttempt): void {
  if (!stage.stageId || !Number.isInteger(stage.attempt) || stage.attempt < 1) throw new Error("Stage identity and attempt number are required.");
  if (!Number.isFinite(stage.startedAt) || !Number.isFinite(stage.finishedAt) || stage.finishedAt < stage.startedAt) throw new Error("Stage timestamps are invalid.");
  if (!Number.isFinite(stage.actualWritesBytes) || stage.actualWritesBytes < 0) throw new Error("Stage write count is invalid.");
}

export function openReviewerAttemptStore(): Promise<ReviewerAttemptStore> {
  if (typeof indexedDB === "undefined") return Promise.reject(new Error("Durable reviewer workflow storage requires IndexedDB."));
  return new Promise((resolve, reject) => {
    const request = indexedDB.open(DB_NAME, DB_VERSION);
    request.onupgradeneeded = () => {
      if (!request.result.objectStoreNames.contains(STORE_NAME)) request.result.createObjectStore(STORE_NAME, { keyPath: "id" });
    };
    request.onerror = () => reject(request.error ?? new Error("Could not open reviewer workflow storage."));
    request.onblocked = () => reject(new Error("Reviewer workflow storage upgrade is blocked by another open app window."));
    request.onsuccess = () => resolve(new IndexedDbReviewerAttemptStore(request.result));
  });
}

class IndexedDbReviewerAttemptStore implements ReviewerAttemptStore {
  private readonly db: IDBDatabase;

  constructor(db: IDBDatabase) { this.db = db; }

  async get(id: string): Promise<ReviewerWorkflowAttempt | null> {
    return new Promise((resolve, reject) => {
      const tx = this.db.transaction(STORE_NAME, "readonly");
      const request = tx.objectStore(STORE_NAME).get(id);
      request.onsuccess = () => resolve(request.result ?? null);
      request.onerror = () => reject(request.error ?? new Error("Could not read reviewer workflow attempt."));
      tx.onabort = () => reject(tx.error ?? new Error("Reviewer workflow read was aborted."));
    });
  }

  async putAtomic(attempt: ReviewerWorkflowAttempt): Promise<void> {
    validateAttempt(attempt);
    await new Promise<void>((resolve, reject) => {
      const tx = this.db.transaction(STORE_NAME, "readwrite");
      tx.objectStore(STORE_NAME).put(attempt);
      tx.oncomplete = () => resolve();
      tx.onerror = () => reject(tx.error ?? new Error("Could not save reviewer workflow attempt."));
      tx.onabort = () => reject(tx.error ?? new Error("Reviewer workflow save was aborted."));
    });
  }
}
