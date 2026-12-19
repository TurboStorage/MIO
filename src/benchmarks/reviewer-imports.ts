import { importedRunIdentity, type ImportedRun } from "../charts/contracts";
import type { ReviewerStageAttempt, ReviewerWorkflowAttempt, ResumeBlocker } from "./reviewer-attempt-store";
import type { ReviewerWorkflowStage } from "./reviewer-workflows";

export interface ReviewerImportReference {
  kind: "import_reference";
  artifactIdentity: string;
  normalizedFingerprint: string;
  tool: ImportedRun["tool"];
  version: string;
  sourceFile: string;
  phase: string;
  operatorEvidence: string;
  workloadSignature: string | null;
  phaseContextSignature: string | null;
  linkedAt: number;
}

function isCheckpointPhase(phase: string | undefined): boolean {
  return phase === "baseline-read-alone" || phase === "concurrent-checkpoint-write" || phase === "post-write-read-recovery";
}

export function normalizedRunFingerprint(run: ImportedRun): string {
  const content = JSON.stringify({ tool: run.tool, version: run.version, rows: run.rows, comparison: run.comparison, evidence: run.evidence });
  let a = 0x811c9dc5, b = 0x9e3779b9;
  for (let i = 0; i < content.length; i++) { const c = content.charCodeAt(i); a = Math.imul(a ^ c, 0x01000193) >>> 0; b = Math.imul(b ^ (c + i), 0x85ebca6b) >>> 0; }
  return `norm-${content.length.toString(36)}-${a.toString(16)}${b.toString(16)}`;
}

const CHECKPOINT_CONTEXT_FIELDS = ["workload", "metric", "unit", "timing_basis", "window_s", "target", "cache_state", "platform", "link", "offered_iops"] as const;

function checkpointReadShapeSignature(run: ImportedRun): string | null {
  const shapes = run.rows.filter((row) => row.read_pct === 100).map((row) => `${row.seq ? "seq" : "rand"}|${row.bs}|${row.qd}|${row.threads}|${row.read_pct}`).sort();
  return shapes.length ? [...new Set(shapes)].join(";") : null;
}

function checkpointContextSignature(run: ImportedRun): string | null {
  const readRows = run.rows.filter((row) => row.read_pct === 100);
  if (!readRows.length) return null;
  const signatures = readRows.map((row) => {
    const context = row.comparison ?? run.comparison;
    if (!context || CHECKPOINT_CONTEXT_FIELDS.some((field) => context[field] == null || context[field] === "")) return null;
    if (typeof context.window_s !== "number" || context.window_s <= 0 || typeof context.offered_iops !== "number" || context.offered_iops <= 0) return null;
    return CHECKPOINT_CONTEXT_FIELDS.map((field) => String(context[field])).join("\u001f");
  });
  if (signatures.some((signature) => signature == null) || new Set(signatures).size !== 1) return null;
  return `${checkpointReadShapeSignature(run)}\u001e${signatures[0]}`;
}

function checkpointContextTargets(run: ImportedRun, targetIdentity: string): boolean {
  const rows = run.rows.filter((row) => row.read_pct === 100);
  return rows.length > 0 && rows.every((row) => (row.comparison ?? run.comparison)?.target === targetIdentity);
}

export function reviewerImportMatch(stage: ReviewerWorkflowStage, run: ImportedRun): { eligible: boolean; reasons: string[] } {
  const reasons: string[] = [];
  if (stage.action !== "import") reasons.push("Workflow stage does not accept an imported artifact.");
  if (!stage.importTools?.length) reasons.push("No importer is registered for this workflow stage.");
  else if (!stage.importTools.includes(run.tool)) reasons.push(`This stage requires ${stage.importTools.join(" or ")}; artifact tool is ${run.tool}.`);
  if (!run.rows.length) reasons.push("Imported artifact has no normalized result rows.");
  if (run.source_status !== "available_verified") reasons.push("The original source is unavailable or unverified; reimport the source file before attaching it to a reviewer workflow.");
  if (stage.importPhase === "baseline-read-alone" || stage.importPhase === "post-write-read-recovery") {
    if (!run.rows.some((row) => row.read_pct === 100)) reasons.push("This phase needs at least one read-only result row.");
  }
  if (stage.importPhase === "concurrent-checkpoint-write") {
    if (!run.rows.some((row) => row.read_pct === 100)) reasons.push("This phase needs the foreground read result recorded during checkpoint writes.");
    if (!run.rows.some((row) => row.read_pct < 100)) reasons.push("This phase needs a write-bearing result row for the checkpoint workload.");
  }
  if (isCheckpointPhase(stage.importPhase) && !checkpointContextSignature(run)) reasons.push("Checkpoint phase evidence is missing compatible structured offered IOPS, timing, window, target, cache, platform, link, workload, metric, or unit context. Operator notes alone do not establish phase parity.");
  return { eligible: reasons.length === 0, reasons };
}

export function makeReviewerImportReference(stage: ReviewerWorkflowStage, run: ImportedRun, phaseEvidence: string, now = Date.now(), targetIdentity?: string): ReviewerImportReference {
  const match = reviewerImportMatch(stage, run);
  if (!match.eligible) throw new Error(match.reasons.join(" "));
  if (stage.importPhase && !phaseEvidence.trim()) throw new Error("Add operator phase evidence before attaching this result.");
  if (isCheckpointPhase(stage.importPhase) && targetIdentity && !checkpointContextTargets(run, targetIdentity)) throw new Error("Checkpoint import target context must match the selected device's stable identity.");
  const workloadSignature = isCheckpointPhase(stage.importPhase) ? checkpointReadShapeSignature(run) : null;
  return {
    kind: "import_reference",
    artifactIdentity: importedRunIdentity(run),
    normalizedFingerprint: normalizedRunFingerprint(run),
    tool: run.tool,
    version: run.version,
    sourceFile: run.source_file,
    phase: stage.importPhase ?? "application-result",
    operatorEvidence: phaseEvidence.trim(),
    workloadSignature,
    phaseContextSignature: isCheckpointPhase(stage.importPhase) ? checkpointContextSignature(run) : null,
    linkedAt: now,
  };
}

export function isReviewerImportReference(value: unknown): value is ReviewerImportReference {
  if (!value || typeof value !== "object") return false;
  const ref = value as Record<string, unknown>;
  return ref.kind === "import_reference" && typeof ref.artifactIdentity === "string" && !!ref.artifactIdentity && typeof ref.normalizedFingerprint === "string" && !!ref.normalizedFingerprint &&
    typeof ref.tool === "string" && typeof ref.version === "string" && typeof ref.sourceFile === "string" &&
    typeof ref.phase === "string" && typeof ref.operatorEvidence === "string" && !!ref.operatorEvidence.trim() &&
    (ref.workloadSignature === null || typeof ref.workloadSignature === "string") &&
    (ref.phaseContextSignature === null || typeof ref.phaseContextSignature === "string") &&
    typeof ref.linkedAt === "number" && Number.isFinite(ref.linkedAt);
}

function latestStageAttempt(attempt: ReviewerWorkflowAttempt, stageId: string): ReviewerStageAttempt | undefined {
  return attempt.stageAttempts.filter((saved) => saved.stageId === stageId).at(-1);
}

/** Resolve durable links against the canonical imported-run list; missing or changed artifacts block resume. */
export function reviewerImportLinkBlockers(attempt: ReviewerWorkflowAttempt | null, available: ImportedRun[], stages: readonly ReviewerWorkflowStage[]): ResumeBlocker[] {
  if (!attempt) return [];
  const byIdentity = new Map(available.map((run) => [importedRunIdentity(run), run]));
  const blockers: ResumeBlocker[] = [];
  const linkedByStage = new Map<string, { ref: ReviewerImportReference; run: ImportedRun }>();
  for (const stage of stages.filter((candidate) => candidate.action === "import")) {
    const saved = latestStageAttempt(attempt, stage.id);
    if (!saved || saved.status !== "imported") continue;
    if (!isReviewerImportReference(saved.result)) {
      blockers.push({ code: "import_artifact_invalid", evidenceKey: `import:${stage.id}`, message: `Saved import stage “${stage.name}” has no valid durable artifact reference; attach the evidence again or restart this workflow.` });
      continue;
    }
    const ref = saved.result;
    const artifact = byIdentity.get(ref.artifactIdentity);
    if (!artifact) {
      blockers.push({ code: "import_artifact_missing", evidenceKey: `import:${stage.id}`, message: `Linked artifact “${ref.sourceFile}” (${ref.artifactIdentity}) was removed from imported evidence; restore the same artifact or restart this workflow.` });
      continue;
    }
    const match = reviewerImportMatch(stage, artifact);
    if (!match.eligible || ref.tool !== artifact.tool || ref.version !== artifact.version || ref.sourceFile !== artifact.source_file || ref.normalizedFingerprint !== normalizedRunFingerprint(artifact) || !ref.operatorEvidence.trim() || (stage.importPhase && ref.phase !== stage.importPhase)) {
      blockers.push({ code: "import_artifact_invalid", evidenceKey: `import:${stage.id}`, message: `Linked artifact for “${stage.name}” no longer satisfies its tool, phase, or evidence requirements${match.reasons.length ? `: ${match.reasons.join(" ")}` : "."}` });
      continue;
    }
    if (isCheckpointPhase(stage.importPhase) && !checkpointContextTargets(artifact, attempt.targetIdentity)) {
      blockers.push({ code: "import_artifact_invalid", evidenceKey: `import:${stage.id}`, message: `Checkpoint phase “${stage.name}” target context does not match the attempt’s stable target identity.` });
      continue;
    }
    linkedByStage.set(stage.id, { ref, run: artifact });
  }
  const checkpointLinks = [...linkedByStage].filter(([id]) => ["checkpoint-baseline-read", "checkpoint-concurrent-write", "checkpoint-post-write-recovery"].includes(id));
  const referenceSignature = checkpointLinks[0]?.[1].ref.phaseContextSignature;
  if (referenceSignature) for (const [id, link] of checkpointLinks) {
    if (link.ref.phaseContextSignature !== referenceSignature) blockers.push({ code: "import_artifact_invalid", evidenceKey: `import:${id}`, message: `Linked checkpoint phase “${id}” differs in foreground workload, offered rate, timing, window, target, cache, platform, or link context.` });
  }
  return blockers;
}

export function reviewerImportCandidates(stage: ReviewerWorkflowStage, available: ImportedRun[], attempt: ReviewerWorkflowAttempt | null, stages: readonly ReviewerWorkflowStage[]): ImportedRun[] {
  const matches = available.filter((run) => reviewerImportMatch(stage, run).eligible && (!isCheckpointPhase(stage.importPhase) || !attempt || checkpointContextTargets(run, attempt.targetIdentity)));
  if (!isCheckpointPhase(stage.importPhase) || !attempt) return matches;
  const stageAttempts = stages.flatMap((candidate) => {
    const latest = latestStageAttempt(attempt, candidate.id);
    return latest?.status === "imported" && isReviewerImportReference(latest.result) ? [{ stageId: candidate.id, ref: latest.result }] : [];
  });
  const relevant = stageAttempts.filter((item) => ["checkpoint-baseline-read", "checkpoint-concurrent-write", "checkpoint-post-write-recovery"].includes(item.stageId) && item.stageId !== stage.id);
  if (!relevant.length) return matches;
  const signatures = relevant.map((item) => item.ref.phaseContextSignature).filter((signature): signature is string => !!signature);
  if (!signatures.length) return matches;
  return matches.filter((run) => {
    const signature = checkpointContextSignature(run);
    return signature != null && signatures.every((existing) => existing === signature);
  });
}

export function latestImportedReference(attempt: ReviewerWorkflowAttempt | null, stageId: string): ReviewerImportReference | null {
  const saved = attempt ? latestStageAttempt(attempt, stageId) : undefined;
  return saved?.status === "imported" && isReviewerImportReference(saved.result) ? saved.result : null;
}
