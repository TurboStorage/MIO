import { useMemo, useState } from "react";
import type { ReviewerWorkflow, ReviewerWorkflowStage } from "../benchmarks/reviewer-workflows";
import { estimateSecs, type Profile } from "../benchProfile";
import type { BenchRun } from "../types";
import { importedRunIdentity, type ImportedRun } from "../charts/contracts";
import type { ResumeBlocker, ReviewerWorkflowAttempt } from "../benchmarks/reviewer-attempt-store";
import { buildPacedQosProfile, decodeQosLadderEvidence, encodeQosLadderEvidence, parseQosLadder, qosPilotSeed, REVIEWER_QOS_DEFAULTS, type QosPilotSeed } from "../benchmarks/reviewer-qos";
import { latestImportedReference, reviewerImportCandidates } from "../benchmarks/reviewer-imports";
import { boundReviewerWriteRate } from "../benchmarks/reviewer-profiles";
import { reviewerRuntimeEstimateSecs, reviewerWriteBudgetBytes } from "../benchmarks/reviewer-workflows";
import "./reviewerWorkflow.css";

const actionName: Record<ReviewerWorkflowStage["action"], string> = {
  run: "Run in MapIO",
  import: "Import external result",
  prepared: "Requires prepared target",
};

const fmtBytes = (bytes: number) => bytes >= 1024 ** 3 ? `${(bytes / 1024 ** 3).toFixed(1)} GiB` : `${(bytes / 1024 ** 2).toFixed(0)} MiB`;

export default function ReviewerWorkflowPanel({
  workflows, selectedId, onSelect, onLoadStage, targetIdentity, targetLocator, freeSpaceBytes, ioEngine,
  attempt, storageError, runError, onMarkStage, onResumeStage, evidenceValues, onEvidenceChange,
  resumeBlockers, resumeStageId, loadedStageId, identityReady, identityMessage, onNewAttempt, hydrated,
  pilotRuns, onPersistQosLadder, importedRuns, importsLoading, importsError, onAttachImport, onSkipOptional, disabled = false,
}: {
  workflows: ReviewerWorkflow[];
  selectedId: string;
  onSelect: (id: string) => void;
  onLoadStage: (profile: Profile, stage: ReviewerWorkflowStage) => void;
  targetIdentity: string;
  targetLocator: string;
  freeSpaceBytes: number | null;
  ioEngine: string;
  attempt: ReviewerWorkflowAttempt | null;
  storageError: boolean;
  runError: string | null;
  onMarkStage: (stageId: string, evidenceKey: string, evidenceValue: string) => void;
  onResumeStage: (stage: ReviewerWorkflowStage) => void;
  evidenceValues: Record<string, string>;
  onEvidenceChange: (key: string, value: string) => void;
  resumeBlockers: ResumeBlocker[];
  resumeStageId: string | null;
  loadedStageId: string | null;
  identityReady: boolean;
  identityMessage: string;
  onNewAttempt: () => void;
  hydrated: boolean;
  pilotRuns: BenchRun[];
  onPersistQosLadder: (value: string) => void;
  importedRuns: ImportedRun[];
  importsLoading: boolean;
  importsError: string | null;
  onAttachImport: (stage: ReviewerWorkflowStage, run: ImportedRun, phaseEvidence: string) => void;
  onSkipOptional: (stage: ReviewerWorkflowStage) => void;
  disabled?: boolean;
}) {
  const [selectedPilotId, setSelectedPilotId] = useState<number | null>(() => {
    try { return decodeQosLadderEvidence(localStorage.getItem("mapio.reviewer.qos.ladder.v1") ?? undefined)?.pilotRunId ?? null; } catch { return null; }
  });
  const [editedQosLadder, setEditedQosLadder] = useState<string | null>(() => {
    try { return decodeQosLadderEvidence(localStorage.getItem("mapio.reviewer.qos.ladder.v1") ?? undefined)?.rates.join(", ") ?? null; } catch { return null; }
  });
  const [selectedImportIdentities, setSelectedImportIdentities] = useState<Record<string, string>>({});
  const [importPhaseEvidence, setImportPhaseEvidence] = useState<Record<string, string>>({});
  const workflow = workflows.find((item) => item.id === selectedId) ?? workflows[0];
  const currentAttempt = workflow && attempt?.workflowId === workflow.id ? attempt : null;
  const savedQos = decodeQosLadderEvidence(currentAttempt?.evidence["prep:qos-ladder"]);
  const pilotCandidates = useMemo(() => pilotRuns.map(qosPilotSeed).filter((seed): seed is QosPilotSeed => seed != null).sort((a, b) => a.ceilingIops - b.ceilingIops || a.runId - b.runId), [pilotRuns]);
  if (!workflow) return null;
  const selectedPilot = pilotCandidates.find((seed) => seed.runId === selectedPilotId) ?? pilotCandidates.find((seed) => seed.runId === savedQos?.pilotRunId) ?? pilotCandidates[0] ?? null;
  const slowestPilot = pilotCandidates[0] ?? null;
  const selectedIsSlowestPilot = !!selectedPilot && selectedPilot.runId === slowestPilot?.runId;
  const qosLadderInput = editedQosLadder ?? savedQos?.rates.join(", ") ?? selectedPilot?.rates.join(", ") ?? "";
  const qosLadder = parseQosLadder(qosLadderInput);
  const qosTemplate = workflow.stages.find((stage) => stage.id === "qos-4k-mix")?.profile;
  const targetChanged = !!currentAttempt && currentAttempt.targetIdentity !== targetIdentity;
  const resumeStage = workflow.stages.find((stage) => stage.id === resumeStageId);
  const profiles = workflow.stages.flatMap((stage) => {
    if (!stage.profile) return [];
    if (workflow.id === "pcper-paced-qos" && stage.id.startsWith("qos-")) return qosTemplate && savedQos ? [{ stage, profile: boundReviewerWriteRate(buildPacedQosProfile(qosTemplate, stage.id, savedQos.rates)) }] : [];
    return [{ stage, profile: stage.profile }];
  });
  const runnableProfiles = profiles;
  const estimate = reviewerRuntimeEstimateSecs(runnableProfiles.map((item) => item.profile));
  const writes = runnableProfiles.reduce((bytes, item) => bytes + item.profile.rows.reduce((sum, row) => sum + (row.read < 100 ? Math.max(0, row.range_mb ?? item.profile.size_mb) * 1024 ** 2 * Math.max(1, item.profile.repeat) : 0), 0), 0);
  const writeBudget = reviewerWriteBudgetBytes(runnableProfiles.map((item) => item.profile));
  const lastStage = (id: string) => currentAttempt?.stageAttempts.filter((entry) => entry.stageId === id).at(-1);

  return (
    <section className="rw-panel" aria-label="Reviewer workflows">
      <div className="rw-head">
        <div><h2>Reviewer workflows</h2><p>Published test methods with MapIO stages, external results, and preparation evidence.</p></div>
        <label>Workflow<select className="be-in" value={workflow.id} disabled={disabled} onChange={(event) => onSelect(event.target.value)}>
          {workflows.map((item) => <option key={item.id} value={item.id}>{item.name}</option>)}
        </select></label>
      </div>
      <p className="rw-summary">{workflow.summary}</p>
      <div className="rw-preflight" aria-label="Workflow estimate">
        <span>{runnableProfiles.length} MapIO stages with a connected profile</span>
        <span>Configured runtime about {estimate < 60 ? `${Math.round(estimate)} s` : `${(estimate / 60).toFixed(1)} min`}</span>
        <span>Aggregate active-range volume for write-containing rows: {fmtBytes(writes)} across configured repeats (not estimated host writes)</span>
        <span>{!runnableProfiles.length && workflow.id === "pcper-paced-qos" ? "Upper write budget pending: expand the shared paced IOPS ladder first." : writeBudget == null ? "Upper write budget: unknown because a write row has no enforceable finite ceiling." : `Upper host-write budget: ${fmtBytes(writeBudget)} including one test-file preparation fill per stage, configured repeats, warmup, one possible retest, and in-flight writes. Timed write rows enforce a 25,000 MB/s aggregate ceiling.`}</span>
        <span>Cumulative actual writes are recorded after each stage; operator preparation and external results are separate.</span>
        <span>Target: {identityReady ? targetIdentity : "stable device identity unavailable"}</span>
        <span>Current target locator: {targetLocator || "not selected"}</span>
        <span>Free space: {freeSpaceBytes == null ? "unavailable" : fmtBytes(freeSpaceBytes)}</span>
        <span>I/O engine: {ioEngine || "default / unavailable"}</span>
      </div>
      <div className="rw-resume" role="status">
        {runError && <span className="danger-text">{runError}</span>}
        {!hydrated && <span>Loading saved workflow progress… Controls stay disabled until that record is read.</span>}
        {!identityReady && <span className="danger-text">{identityMessage}</span>}
        {storageError && <span className="danger-text">Workflow progress could not be saved in durable app storage; no stage run starts until storage is available.</span>}
        {targetChanged ? <><span className="danger-text">Saved progress belongs to a different device serial/model/namespace. Resume is blocked. The saved attempt remains intact.</span><button className="btn" disabled={disabled || !identityReady || storageError} onClick={onNewAttempt}>Start a new attempt on this target</button></> : currentAttempt ? <><span>Attempt {currentAttempt.status} · {currentAttempt.id} · {currentAttempt.stageAttempts.length} saved stage attempt(s) · {currentAttempt.actualWritesBytes.toLocaleString()} bytes written</span><button className="btn" disabled={disabled || !identityReady || storageError} onClick={onNewAttempt}>Start a new attempt; keep this record</button></> : <span>No saved attempt for this workflow.</span>}
        {resumeBlockers.map((blocker, i) => <span key={`${blocker.code}-${i}`} className="danger-text">{blocker.message}</span>)}
        {resumeStage && currentAttempt && !targetChanged && !resumeBlockers.length && <button className="btn" disabled={disabled || storageError || importsLoading || !!importsError} onClick={() => onResumeStage(resumeStage)}>{resumeStage.action === "import" ? `Continue at import stage: ${resumeStage.name}` : `Resume at ${resumeStage.name}`}</button>}
      </div>
      <div className="rw-stages">
        {workflow.stages.map((stage, index) => {
            const saved = targetChanged ? undefined : lastStage(stage.id);
          const prerequisitesDone = workflow.stages.slice(0, index).every((prior) => {
            const priorSaved = targetChanged ? undefined : lastStage(prior.id);
            return priorSaved?.status === "completed" || priorSaved?.status === "imported" || (prior.optional === true && priorSaved?.status === "skipped");
          });
          const isQosRun = workflow.id === "pcper-paced-qos" && stage.id.startsWith("qos-");
          const qosReady = !!savedQos?.rates.length && !!qosTemplate;
          const effectiveProfile = isQosRun ? qosReady ? buildPacedQosProfile(qosTemplate!, stage.id, savedQos!.rates) : null : stage.profile;
          const evidenceKey = stage.establishesEvidence?.[0];
          const evidenceValue = evidenceKey ? evidenceValues[evidenceKey] ?? "" : "";
          const importCandidates = stage.action === "import" ? reviewerImportCandidates(stage, importedRuns, currentAttempt, workflow.stages) : [];
          const selectedImportIdentity = selectedImportIdentities[stage.id] ?? (importCandidates[0] ? importedRunIdentity(importCandidates[0]) : undefined);
          const selectedImport = importCandidates.find((run) => importedRunIdentity(run) === selectedImportIdentity) ?? importCandidates[0] ?? null;
          const linkedImport = latestImportedReference(currentAttempt, stage.id);
          const linkedImportPresent = linkedImport ? importedRuns.some((run) => importedRunIdentity(run) === linkedImport.artifactIdentity) : false;
          const configRows = effectiveProfile?.rows ?? [];
          const rowLabel = (row: typeof configRows[number]) => {
            const stop = row.stop === "bytes"
              ? `${fmtBytes((row.stopVal ?? effectiveProfile?.size_mb ?? 0) * 1024 ** 2)} total`
              : row.stop === "ops"
                ? `${(row.stopVal ?? 0).toLocaleString()} I/Os`
                : row.stop === "steady"
                  ? `steady ${row.stopVal ?? 10}s`
                  : `${row.secs ?? effectiveProfile?.secs}s`;
            const cap = row.stop !== "time" && row.cap ? ` · cap ${row.cap}s` : "";
            return `${row.seq ? "seq" : "rand"} ${row.bs >= 1024 ** 2 ? `${row.bs / 1024 ** 2}M` : `${row.bs / 1024}K`} QD${row.qd} ×${row.threads} ${row.read}% read · ${stop}${cap}${row.rate_iops ? ` · ${row.rate_iops} offered IOPS · ${row.arrival ?? "fixed"}` : ""}`;
          };
          return (
            <article key={stage.id} id={`reviewer-stage-${stage.id}`} className="rw-stage">
              <div className="rw-stage-top"><span className="rw-stage-num">{index + 1}</span><h3>{stage.name}</h3><span className={`rw-action ${stage.action}`}>{actionName[stage.action]}</span>{stage.optional && <span className="rw-optional">Optional</span>}</div>
              {saved && <span className={`rw-stage-status ${saved.status}`}>{saved.status}{saved.result != null ? " · partial/result saved" : ""}{saved.actualWritesBytes ? ` · ${fmtBytes(saved.actualWritesBytes)} writes` : ""}</span>}
              <p>{stage.description}</p>
              {stage.sourceOnlyNotes?.map((note, noteIndex) => <span className="rw-not-ready" role="note" key={noteIndex}>{note}</span>)}
              {effectiveProfile && <div className="rw-config" aria-label="Effective stage configuration">
                <span>{effectiveProfile.rows.length} row{effectiveProfile.rows.length === 1 ? "" : "s"}</span>
                <span>{effectiveProfile.size_mb.toLocaleString()} MiB file</span>
                <span>{effectiveProfile.repeat} configured pass{effectiveProfile.repeat === 1 ? "" : "es"} · est. {Math.ceil(estimateSecs(effectiveProfile)) < 60 ? `${Math.ceil(estimateSecs(effectiveProfile))} s` : `${(estimateSecs(effectiveProfile) / 60).toFixed(1)} min`}</span>
                <span>{effectiveProfile.unbuffered ? "Unbuffered" : "Buffered"}</span>
                <span>{configRows.slice(0, 6).map(rowLabel).join(" · ")}{configRows.length > 6 && " · …"}</span>
                {configRows.length > 6 && <details><summary>Preview all {configRows.length} effective rows</summary><ol>{configRows.map((row, rowIndex) => <li key={`${row.id}-${rowIndex}`}>{rowLabel(row)}</li>)}</ol></details>}
              </div>}
              {isQosRun && !qosReady && <span className="rw-not-ready">MapIO defaults: random, QD32 × 4, 30s, 5s ramp. Effective rate rows and resource estimates appear after the pilot ladder is frozen.</span>}
              {effectiveProfile && <button className="btn" disabled={disabled || storageError || !prerequisitesDone || targetChanged} title={targetChanged ? "Start a new attempt on this target first." : !prerequisitesDone ? "Complete each preceding workflow stage first." : undefined} onClick={() => onLoadStage(effectiveProfile, stage)}>{loadedStageId === stage.id ? "Stage loaded into Benchmark" : "Load stage into Benchmark"}</button>}
              {isQosRun && <div className="rw-qos-preview">{qosReady ? <>Frozen shared ladder: <b>{savedQos.rates.join(", ")} IOPS</b>. Fixed arrivals · QD{REVIEWER_QOS_DEFAULTS.qd} × {REVIEWER_QOS_DEFAULTS.threads} threads · {REVIEWER_QOS_DEFAULTS.secs}s · {REVIEWER_QOS_DEFAULTS.ramp}s ramp.</> : "Save the pilot-derived ladder before loading a paced stage."}</div>}
              {stage.action === "prepared" && stage.id === "qos-pilot" && <div className="rw-evidence rw-qos">
                {pilotCandidates.length ? <>
                  <label>Unpaced pilot run · slowest available first<select className="be-in" value={selectedPilot?.runId ?? ""} onChange={(event) => { const seed = pilotCandidates.find((item) => item.runId === Number(event.target.value)); setSelectedPilotId(seed?.runId ?? null); setEditedQosLadder(seed?.rates.join(", ") ?? ""); }}>
                    {pilotCandidates.map((seed) => <option key={seed.runId} value={seed.runId}>{seed.label} · limiting measured ceiling {seed.ceilingIops.toLocaleString()} IOPS</option>)}
                  </select></label>
                  {selectedPilot && <p>MapIO ladder-spacing default: the publication leaves rung spacing open. Take the minimum of the four matching unpaced pilot peaks (4K/8K at 70/30 and write-only), then seed editable rungs at 25%, 50%, 75%, and 100% of that measured ceiling. Selected pilot ceiling: {selectedPilot.ceilingIops.toLocaleString()} IOPS. Offered rates are derived from this selected slowest pilot; no independent benchmark rate is invented.</p>}
                  <label>Absolute offered IOPS ladder<input className="be-in" value={qosLadderInput} onChange={(event) => setEditedQosLadder(event.target.value)} placeholder="Select a pilot run to seed this ladder" /></label>
                  <span className="rw-source">The frozen rates are saved in this attempt and reused across drives. Edit the ladder before saving; a changed ladder starts a new attempt so prior stage results remain preserved.</span>
                  <button className="btn" disabled={disabled || targetChanged || !selectedPilot || !selectedIsSlowestPilot || !qosLadder} onClick={() => {
                    if (!selectedPilot || !qosLadder) return;
                    const value = encodeQosLadderEvidence(selectedPilot, qosLadder);
                    onPersistQosLadder(value);
                    onMarkStage(stage.id, "prep:qos-ladder", value);
                  }}>Freeze shared ladder from pilot</button>
                  {!selectedIsSlowestPilot && <span className="rw-not-ready">Select the slowest available pilot result before freezing the shared ladder.</span>}
                  {!qosLadder && <span className="rw-not-ready">Enter 1 to 16 unique positive integer rates separated by commas.</span>}
                </> : <span className="rw-not-ready">No saved unpaced pilot run contains all four required workload shapes at QD32 × 4. Run the four pilot shapes in Benchmark, then select the slowest saved pilot result here; no rates are guessed.</span>}
              </div>}
              {stage.action === "prepared" && stage.id !== "qos-pilot" && <div className="rw-evidence"><label>Operator assertion · preparation evidence token<input className="be-in" value={evidenceValue} onChange={(event) => evidenceKey && onEvidenceChange(evidenceKey, event.target.value)} placeholder="Enter a preparation record or fingerprint" /></label><span className="rw-source">MapIO stores this token but does not independently verify the preparation.</span><button className="btn" disabled={disabled || targetChanged || !evidenceKey || !evidenceValue.trim()} onClick={() => evidenceKey && onMarkStage(stage.id, evidenceKey, evidenceValue.trim())}>Save operator assertion</button></div>}
              {stage.action === "import" && <div className="rw-import-link">
                {linkedImport && <div className={linkedImportPresent ? "rw-linked" : "rw-not-ready"} role="status">{linkedImportPresent ? "Attached canonical import" : "Linked import missing"}: {linkedImport.tool} {linkedImport.version} · {linkedImport.sourceFile} · {linkedImport.artifactIdentity}{linkedImport.phase !== "application-result" ? ` · phase ${linkedImport.phase}` : ""}</div>}
                {importsError && <span className="rw-not-ready">Canonical imported evidence could not be read: {importsError}</span>}
                {!importsError && importsLoading && <span>Loading canonical imported evidence…</span>}
                {stage.importTools?.length ? <>
                  <label>Existing imported artifact<select className="be-in" value={selectedImport ? importedRunIdentity(selectedImport) : ""} disabled={disabled || importsLoading || targetChanged || !prerequisitesDone} onChange={(event) => setSelectedImportIdentities((current) => ({ ...current, [stage.id]: event.target.value }))}>
                    <option value="">Select evidence by content identity</option>
                    {importCandidates.map((run) => <option key={importedRunIdentity(run)} value={importedRunIdentity(run)}>{run.tool} · {run.version} · {run.source_file} · {importedRunIdentity(run)}</option>)}
                  </select></label>
                  {!importCandidates.length && !importsLoading && !importsError && <span className="rw-not-ready">No saved import matches this stage’s tool, row, source-retention, and structured-context requirements. Add it in Compare results → Import; raw import records remain in the canonical evidence store. Checkpoint phases require structured offered IOPS, timing/window, target, cache, platform, link, workload, metric, and unit context. The current storage-tool adapters do not provide that context, so operator notes alone cannot establish checkpoint phase parity.</span>}
                  <label>Operator phase / method evidence<input className="be-in" value={importPhaseEvidence[stage.id] ?? ""} disabled={disabled || targetChanged || !prerequisitesDone} onChange={(event) => setImportPhaseEvidence((current) => ({ ...current, [stage.id]: event.target.value }))} placeholder={stage.importPhase ? `Describe ${stage.importPhase.replaceAll("-", " ")} conditions and source locator` : "Describe tool preset, run settings and source locator"} /></label>
                  <span className="rw-source">The artifact must be a persisted import with the expected tool and workload. This note records operator-supplied test/phase context; MapIO does not independently verify external execution or treat the note as structured phase-comparison evidence.</span>
                  <button className="btn" disabled={disabled || storageError || importsLoading || !!importsError || targetChanged || !prerequisitesDone || !selectedImport || !importPhaseEvidence[stage.id]?.trim()} onClick={() => selectedImport && onAttachImport(stage, selectedImport, importPhaseEvidence[stage.id] ?? "")}>Attach artifact and commit import stage</button>
                </> : <span className="rw-not-ready">No verified adapter is registered for this stage. {stage.optional ? "Skip it as optional." : "This required stage needs a supported import format before the workflow can complete."}</span>}
                {stage.optional && <button className="btn" disabled={disabled || storageError || targetChanged || !prerequisitesDone} onClick={() => onSkipOptional(stage)}>Skip optional result</button>}
              </div>}
            </article>
          );
        })}
      </div>
      <div className="rw-source">Source method: <a href={workflow.source} target="_blank" rel="noreferrer">Open methodology</a>. Runtime and write estimates are approximate, cover connected profile stages only, and exclude dynamic prep and external work. Progress is stored atomically, and resume checks the workflow version, selected target, and re-entered evidence tokens.</div>
    </section>
  );
}
