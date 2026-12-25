import { groupPlan } from "../groupPlan";
import CellStart from "./CellStart";
import { activateRowOnKey } from "../a11y";
import { clearLaunchHook, setLaunchHook, takePendingLaunch } from "../benchLaunch";
import { CategoryChip } from "./CategoryChip";
import { saveFile } from "../export/save";
import { exportRunHtml, exportRunMarkdown, exportRunSeries, hasSeries } from "../export/runReports";
import { ExportMenu } from "./ExportMenu";
import { categoryForRun, categoryIdOfProfile } from "../benchmarks/categories";
import { CloseIcon } from "./Icons";
import { Suspense, lazy, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";

const ResultCharts = lazy(() => import("./ResultCharts"));
import { api, type EraseChoice } from "../api";
import type { BenchEvent, BenchResult, BenchRun, DriveInfo, EngineStatus, RunDiff, TelemetrySample } from "../types";
import { compareFailed, describeDiffs, type DiffChip } from "../runDiff";
import { compareGate, compareTestSpecs, deltaAllowed, type Gate } from "../compareGate";
import { droppedKnobs, estimateSecs, passthroughEngineLine, stepRefusal, toConfig, traceStartBlock, verifyMode, type Profile } from "../benchProfile";
import { useBenchmark } from "../BenchmarkContext";
import { applyBenchEvent, emptyLive, isDriveWork, skippedRows } from "../benchState";
import { useThroughput } from "../charts/useRowSeries";
import { atStep } from "../charts/rowSeries";
import { validProfile } from "../assistantActions";
import { EncryptionReport } from "./EncryptionReport";
import { ConsumerResults } from "./ConsumerResults";
import BenchEditor from "./BenchEditor";
import { BenchSetupWizard, type BenchSection } from "./BenchSetupWizard";
import { comparisonLabel, makeComparisonPlan, parseComparisonPlan, recordComparisonRun, type ComparisonOrder, type ComparisonPlan } from "../benchComparison";
import { BenchProgressHub } from "./BenchProgressHub";
import DriveTelemetry, { LiveTelemetry } from "./DriveTelemetry";
import RunManifest from "./RunManifest";
import IdleWaits from "./IdleWaits";
import { runWaits } from "../idleWaits";
import { RunReplay } from "./RunReplay";
import { fmtBytes, fmtRate } from "../format";
import { downloadCsv } from "../exportCsv";
import { PASS_CSV_HEADERS, isEmptyRun, passRows, runToJson, runToRedactedJson } from "../runExport";
import { oioPair, oioText } from "../benchOio";
import { BarChart, LineChart, ScatterChart, cssVar, type Dot } from "./AxisChart";
import { fmtCount, fmtNum, fmtUs } from "./disks/units";
import { burstStateLines } from "../burstState";
import { CSV_VALIDITY_HEADERS, badgeLevel, csvValidityCells, flagLines, hasResult, percentileText, trafficGb, leakNote, loadPct, pairKey, pairResults, runPartialNote, tailValid, verdict } from "../benchValidity";
import { CSV_PRESSURE_HEADERS, CSV_PROVENANCE_HEADERS, changeLines, csvPressureCells, csvProvenanceCells, headlineBasis, thermalLine, ioCountLine, latencySource, latencyStampLabel, spreadLine } from "../resultProvenance";
import { normDrive } from "../drivePick";
import { measuredRates } from "../ptsEstimate";
import { GroupLive, GroupSummary, type GroupMember } from "./BenchGroup";
import ReviewerWorkflowPanel from "./ReviewerWorkflowPanel";
import { REVIEWER_WORKFLOWS, type ReviewerWorkflowStage } from "../benchmarks/reviewer-workflows";
import { commitReviewerStage, createReviewerAttempt, markReviewerAttemptBlocked, markReviewerAttemptCompleted, openReviewerAttemptStore, validateReviewerResume, type ReviewerWorkflowAttempt, type ReviewerAttemptStore } from "../benchmarks/reviewer-attempt-store";
import { requiresNewReviewerAttempt, reviewerRawTargetIdentity, reviewerVolumeIdentity } from "../benchmarks/reviewer-target";
import { importedRunIdentity, type ImportedRun } from "../charts/contracts";
import { loadImportedEvidence, subscribeImportedEvidenceChanged } from "../charts/imported-evidence-store";
import { makeReviewerImportReference, reviewerImportLinkBlockers } from "../benchmarks/reviewer-imports";
import { CompareGateBanner } from "./CompareGate";
import { useReviewerMethods } from "./MethodPicker";
import { methodRunLabel } from "../methodPicker";
import { ChartExport } from "./ChartExport";
import { barBinRows, lineSeriesRows, scatterDotRows } from "../export/chartRows";
import EraseConfirmLock from "./EraseConfirmLock";
import ErasePicker from "./ErasePicker";
import { chosenErase } from "../eraseChoice";
import { useEraseOptions } from "../useEraseOptions";
import { diskName } from "../hostOs";
import { useRawIdentity } from "../useRawIdentity";
import { confirmEnabled, confirmToken, initialPurgeConfirm } from "../purgeConfirm";

/**
 * Run a real test: unbuffered, write-through I/O on a temp file on the chosen drive (native, in Rust).
 * Groups of tests sweep block size, queue depth and read/write mix; every request is timed, so the
 * results include p99.9 / p99.99 latency, a full latency histogram and a 100 ms throughput trace.
 */

const KB = 1024;
const MB = 1024 * KB;
const bsName = (b: number) => (b >= MB ? `${b / MB}M` : b >= KB ? `${b / KB}K` : `${b}`);

function fmtTime(s: number): string {
  return s < 90 ? `${Math.round(s)} s` : `${Math.round(s / 60)} min`;
}

const LIVE_TELEMETRY = 300;
/** A tail value is only meaningful with at least ten requests beyond it. */
function tail(us: number | undefined, r: BenchResult, q: number): string {
  return percentileText(us, r.ops_r + r.ops_w, q, fmtUs);
}

/** CSV cell for a latency in microseconds; a record saved before the field existed (0) stays blank, not "0.0". */
const csvUs = (v: number): string => (v > 0 ? v.toFixed(1) : "");

/**
 * `target` comes from the app's drive strip and is only set by an explicit pick in this session (no default, no
 * remembered drive): Start stays disabled until then.
 */
export { setPendingLaunch } from "../benchLaunch";

const BENCH_SECTIONS: { id: BenchSection; label: string; hint: string }[] = [
  { id: "setup", label: "Build & Run", hint: "Target, workload, engine, builder, start" },
  { id: "reviewer", label: "Reviewer workflows", hint: "Staged methods" },
  { id: "compare", label: "A/B compare", hint: "Two-arm plan" },
  { id: "results", label: "Results and saved runs", hint: "Charts, rows, replay" },
];

export default function BenchRunner({ target, drives, rawDisk }: { target: string | null; drives: DriveInfo[]; rawDisk?: { disk_number: number; model: string; serial: string; bytes?: number } }) {
  const reviewerMethods = useReviewerMethods();
  const { setBenchDrive, runDrive, setRunDrive, rawTarget, setRawTarget, rawConfirm, setRawConfirm,
    profile, setProfile, profileRevision, targetRevision, setJobId, stopRequested, setStopRequested, startReview, setStartReview, label, setLabel, baseline, setBaseline, live, setLive, running, setRunning,
    history, setHistory, loadOlder, historyError, viewId, setViewId, cmpId, setCmpId, selTest, setSelTest } = useBenchmark();
  const drive = rawDisk ? "" : running ? runDrive ?? target ?? "" : target ?? "";
  const targetInfo = drives.find((d) => normDrive(d.d) === normDrive(drive));
  const [reviewerProbeState, setReviewerProbeState] = useState<{ target: string; snapshot: import("../probe").ProbeSnapshot | null; loading: boolean; error: string | null }>({ target: "", snapshot: null, loading: false, error: null });
  const reviewerIdentityCheck = rawTarget
    ? reviewerRawTargetIdentity(rawTarget.disk_number, rawTarget.model, rawTarget.serial)
    : reviewerProbeState.target === drive && !reviewerProbeState.loading && !reviewerProbeState.error
      ? reviewerVolumeIdentity(drive, reviewerProbeState.snapshot)
      : { identity: null, reason: reviewerProbeState.error ?? (reviewerProbeState.loading ? `Reading stable identity for ${drive || "the selected target"}…` : `Waiting for the read-only identity probe for ${drive || "the selected target"}.`) };
  const reviewerTargetIdentity = reviewerIdentityCheck.identity?.identity ?? "";
  const fixtureTarget = targetInfo?.label === "Synthetic fixture target (no disk I/O)";
  const [keepTracking, setKeepTracking] = useState(false);
  const [driveTelemetry, setDriveTelemetry] = useState(false);
  const [replayOpen, setReplayOpen] = useState(false);
  const [runsOpen, setRunsOpen] = useState(false);
  const [pendingDelete, setPendingDelete] = useState<{ id: number; label: string } | null>(null);
  const deleteDialog = useRef<HTMLDialogElement>(null);
  const reviewReturnFocusRef = useRef<HTMLElement | null>(null);
  const wasReviewOpenRef = useRef(false);
  useEffect(() => {
    if (pendingDelete) deleteDialog.current?.showModal();
  }, [pendingDelete]);
  useEffect(() => {
    if (wasReviewOpenRef.current && !startReview) {
      reviewReturnFocusRef.current?.focus();
    }
    wasReviewOpenRef.current = !!startReview;
  }, [startReview]);
  const [runsFilter, setRunsFilter] = useState("");
  // Refused and empty runs stay on disk; they are listed only when this is on.
  const [showEmptyRuns, setShowEmptyRuns] = useState(false);
  const filteredHistory = useMemo(() => {
    const visible = showEmptyRuns ? history : history.filter((run) => !isEmptyRun(run));
    const query = runsFilter.trim().toLocaleLowerCase();
    if (!query) return visible;
    return visible.filter((run) => [run.label, run.drive, run.status ?? "completed", new Date(run.when).toLocaleString()]
      .some((value) => value.toLocaleLowerCase().includes(query)));
  }, [history, runsFilter, showEmptyRuns]);
  const [toolPaths, setToolPaths] = useState<Record<string, string>>(() => {
    try { const v = JSON.parse(localStorage.getItem("mapio.bench.toolPaths") || "{}"); return v && typeof v === "object" ? v : {}; } catch { return {}; }
  });
  const [engineStatuses, setEngineStatuses] = useState<EngineStatus[]>([]);
  const [ioEngine, setIoEngine] = useState("");
  const [comparisonOrder, setComparisonOrder] = useState<ComparisonOrder>("ABA");
  const [comparisonArms, setComparisonArms] = useState<{ A?: { profile: typeof profile; engine: string; toolPaths: Record<string, string> }; B?: { profile: typeof profile; engine: string; toolPaths: Record<string, string> } }>({});
  const [comparisonPlan, setComparisonPlan] = useState<ComparisonPlan | null>(() => { try { return parseComparisonPlan(localStorage.getItem("mapio.bench.comparison.v1")); } catch { return null; } });
  const comparisonPlanRef = useRef(comparisonPlan);
  const comparisonPendingRef = useRef<{ index: number; label: string } | null>(null);
  useEffect(() => { comparisonPlanRef.current = comparisonPlan; try { if (comparisonPlan) localStorage.setItem("mapio.bench.comparison.v1", JSON.stringify(comparisonPlan)); else localStorage.removeItem("mapio.bench.comparison.v1"); } catch { /* local comparison state is best effort */ } }, [comparisonPlan]);
  useEffect(() => {
    if (!runsOpen) return;
    const closeOnEscape = (event: KeyboardEvent) => { if (!deleteDialog.current?.open && event.key === "Escape") setRunsOpen(false); };
    window.addEventListener("keydown", closeOnEscape);
    return () => window.removeEventListener("keydown", closeOnEscape);
  }, [runsOpen]);
  const [extraDrives, setExtraDrives] = useState<string[]>([]);
  // Task 6: per-drive full configurations. The primary drive keeps editing the shared context `profile`; each extra
  // drive owns a complete Profile in driveProfiles, keyed by normDrive(drive). Honoured only in Per-drive mode.
  const [driveProfiles, setDriveProfiles] = useState<Record<string, Profile>>({});
  const [perDriveMode, setPerDriveMode] = useState(false);
  const [activeConfigDrive, setActiveConfigDrive] = useState("");
  const primaryKey = normDrive(drive);
  const editDrive = perDriveMode && activeConfigDrive && activeConfigDrive !== primaryKey && extraDrives.some((d) => normDrive(d) === activeConfigDrive) ? activeConfigDrive : primaryKey;
  const editingPrimary = editDrive === primaryKey;
  const editDriveRaw = editingPrimary ? drive : (extraDrives.find((d) => normDrive(d) === editDrive) ?? drive);
  // The PTS estimate's inputs for the profile being edited: the target's capacity (the raw disk's size, or the volume's
  // total) and the rates measured in saved runs on that same target. Nothing here is invented: missing means "needs".
  const editCapacity = rawDisk?.bytes ?? drives.find((d) => normDrive(d.d) === normDrive(editDriveRaw))?.total ?? null;
  const editRates = useMemo(() => measuredRates(history, (runDrive) => (rawDisk ? runDrive === diskName(rawDisk.disk_number) : normDrive(runDrive) === normDrive(editDriveRaw))), [history, rawDisk?.disk_number, editDriveRaw]);
  const editedProfile: Profile = editingPrimary ? profile : (driveProfiles[editDrive] ?? profile);
  const setEditedProfile = (next: Profile) => {
    if (editingPrimary) setProfile(next);
    else setDriveProfiles((m) => ({ ...m, [editDrive]: next }));
  };
  const selectConfigDrive = (d: string) => {
    const key = normDrive(d);
    setActiveConfigDrive(key);
    if (key !== primaryKey) setDriveProfiles((m) => (m[key] ? m : { ...m, [key]: structuredClone(profile) }));
  };
  const copyPrimaryToEdited = () => {
    if (!editingPrimary) setDriveProfiles((m) => ({ ...m, [editDrive]: structuredClone(profile) }));
  };
  const copyEditedToAll = () => {
    const source = structuredClone(editedProfile);
    if (!editingPrimary) setProfile(structuredClone(source));
    setDriveProfiles((m) => {
      const next = { ...m };
      for (const d of extraDrives) {
        const k = normDrive(d);
        if (k !== editDrive) next[k] = structuredClone(source);
      }
      return next;
    });
  };
  useEffect(() => {
    const keep = new Set(extraDrives.map(normDrive));
    setDriveProfiles((m) => (Object.keys(m).every((k) => keep.has(k)) ? m : Object.fromEntries(Object.entries(m).filter(([k]) => keep.has(k)))));
  }, [extraDrives]);
  const [parallel, setParallel] = useState(false);
  const driveSig = JSON.stringify({ perDriveMode, extraDrives, parallel, driveProfiles: perDriveMode ? driveProfiles : {} });
  const [reviewerWorkflowId, setReviewerWorkflowId] = useState(REVIEWER_WORKFLOWS[0]?.id ?? "");
  const [reviewerAttempt, setReviewerAttempt] = useState<ReviewerWorkflowAttempt | null>(null);
  const [reviewerStorageError, setReviewerStorageError] = useState(false);
  const [reviewerRunError, setReviewerRunError] = useState<string | null>(null);
  const [deleteRunError, setDeleteRunError] = useState<string | null>(null);
  const [reviewerEvidence, setReviewerEvidence] = useState<Record<string, string>>({});
  const [reviewerAttemptHydratedFor, setReviewerAttemptHydratedFor] = useState<string | null>(null);
  const [reviewerImportedRuns, setReviewerImportedRuns] = useState<ImportedRun[]>([]);
  const [reviewerImportsLoading, setReviewerImportsLoading] = useState(true);
  const [reviewerImportsError, setReviewerImportsError] = useState<string | null>(null);
  const [pendingReviewerStage, setPendingReviewerStage] = useState<{ workflowId: string; workflowVersion: number; stageId: string; targetIdentity: string } | null>(null);
  const reviewerStoreRef = useRef<ReviewerAttemptStore | null>(null);
  const reviewerAttemptRef = useRef<ReviewerWorkflowAttempt | null>(null);
  const reviewerStageRef = useRef<{ workflowId: string; stageId: string; targetIdentity: string; startedAt: number } | null>(null);
  const [reviewerStoreReady, setReviewerStoreReady] = useState(false);
  const [members, setMembers] = useState<Record<number, GroupMember> | null>(null);
  const [groupCount, setGroupCount] = useState(0);
  const [liveTelemetry, setLiveTelemetry] = useState<TelemetrySample[]>([]);
  const [unit, setUnit] = useState<"MB/s" | "MiB/s" | "auto">(() => {
    try {
      const v = localStorage.getItem("mapio.unit");
      if (v === "MB/s" || v === "MiB/s" || v === "auto") return v;
    } catch {
      /* storage unavailable */
    }
    return "MB/s";
  });
  const autoRawDisk = useRef(false);
  useEffect(() => {
    let active = true;
    openReviewerAttemptStore().then((store) => {
      if (!active) return;
      reviewerStoreRef.current = store;
      setReviewerStoreReady(true);
      setReviewerStorageError(false);
    }).catch(() => {
      if (active) { setReviewerStorageError(true); setReviewerStoreReady(false); }
    });
    return () => { active = false; };
  }, []);
  useEffect(() => {
    let active = true;
    if (rawTarget) {
      setReviewerProbeState({ target: "", snapshot: null, loading: false, error: null });
      return () => { active = false; };
    }
    if (!drive) {
      setReviewerProbeState({ target: "", snapshot: null, loading: false, error: null });
      return () => { active = false; };
    }
    const requestedTarget = drive;
    setReviewerProbeState({ target: requestedTarget, snapshot: null, loading: true, error: null });
    void api.probeDrive(requestedTarget).then((snapshot) => {
      if (active) setReviewerProbeState({ target: requestedTarget, snapshot, loading: false, error: null });
    }).catch((error) => {
      if (active) setReviewerProbeState({ target: requestedTarget, snapshot: null, loading: false, error: `Read-only target identity probe failed: ${String(error)}` });
    });
    return () => { active = false; };
  }, [drive, rawTarget?.disk_number, rawTarget?.serial, rawTarget?.model]);
  useEffect(() => {
    const store = reviewerStoreRef.current;
    if (!reviewerStoreReady || !store || !reviewerWorkflowId) return;
    let active = true;
    setReviewerAttemptHydratedFor(null);
    const key = `mapio.reviewer.latest.${reviewerWorkflowId}`;
    try {
      const id = localStorage.getItem(key);
      if (!id) { setReviewerAttempt(null); reviewerAttemptRef.current = null; setReviewerStorageError(false); setReviewerAttemptHydratedFor(reviewerWorkflowId); return; }
      void store.get(id).then((attempt) => {
        if (!active) return;
        const workflow = REVIEWER_WORKFLOWS.find((item) => item.id === reviewerWorkflowId);
        const verify = async () => {
          let hydrated = attempt;
          if (attempt && attempt.status === "completed" && attempt.stageAttempts.some((stage) => stage.status === "imported") && workflow) {
            try {
              const runs = await loadImportedEvidence();
              const blockers = reviewerImportLinkBlockers(attempt, runs, workflow.stages);
              if (blockers.length) hydrated = await markReviewerAttemptBlocked(store, attempt, blockers.map((blocker) => blocker.message).join(" "));
            } catch (error) {
              hydrated = await markReviewerAttemptBlocked(store, attempt, `Canonical imported evidence could not be verified: ${String(error)}`);
            }
          }
          if (!active) return;
          setReviewerAttempt(hydrated);
          reviewerAttemptRef.current = hydrated;
          setReviewerAttemptHydratedFor(reviewerWorkflowId);
        };
        void verify().catch(() => { if (active) setReviewerStorageError(true); });
      }).catch(() => { if (active) setReviewerStorageError(true); });
    } catch { setReviewerStorageError(true); }
    return () => { active = false; };
  }, [reviewerStoreReady, reviewerWorkflowId]);
  useEffect(() => {
    let active = true;
    const refresh = () => {
      setReviewerImportsLoading(true);
      void loadImportedEvidence().then((runs) => {
        if (!active) return;
        setReviewerImportedRuns(runs);
        setReviewerImportsError(null);
        setReviewerImportsLoading(false);
      }).catch((error) => {
        if (!active) return;
        setReviewerImportsError(error instanceof Error ? error.message : String(error));
        setReviewerImportsLoading(false);
      });
    };
    refresh();
    const unsubscribe = subscribeImportedEvidenceChanged(refresh);
    return () => { active = false; unsubscribe(); };
  }, []);
  useEffect(() => {
    if (rawDisk) {
      setRawTarget(rawDisk);
      autoRawDisk.current = true;
    } else if (autoRawDisk.current) {
      setRawTarget(null);
      autoRawDisk.current = false;
    }
  }, [rawDisk?.disk_number, rawDisk?.model, rawDisk?.serial]);
  useEffect(() => {
    let active = true;
    void api.benchEngineStatus(toolPaths).then((statuses) => { if (active) setEngineStatuses(statuses); }).catch(() => { if (active) setEngineStatuses([]); });
    try { localStorage.setItem("mapio.bench.toolPaths", JSON.stringify(toolPaths)); } catch { /* storage unavailable */ }
    return () => { active = false; };
  }, [toolPaths]);
  const defaultEngine = engineStatuses.find((status) => status.default)?.name ?? "";
  const selectedEngine = ioEngine || defaultEngine;
  const activeReviewerWorkflow = REVIEWER_WORKFLOWS.find((workflow) => workflow.id === reviewerWorkflowId) ?? REVIEWER_WORKFLOWS[0];
  const activeAttempt = reviewerAttempt?.workflowId === reviewerWorkflowId ? reviewerAttempt : null;
  const resumeValidation = activeAttempt && activeReviewerWorkflow ? validateReviewerResume(activeAttempt, {
    workflowVersion: activeReviewerWorkflow.version,
    targetIdentity: reviewerTargetIdentity,
    evidence: reviewerEvidence,
    stages: activeReviewerWorkflow.stages.map((stage) => ({ id: stage.id, establishesEvidence: stage.establishesEvidence, optional: stage.optional })),
  }) : null;
  const reviewerArtifactBlockers = reviewerImportLinkBlockers(activeAttempt, reviewerImportedRuns, activeReviewerWorkflow?.stages ?? []);
  const importedResumeBlockers = activeAttempt?.stageAttempts.some((stage) => stage.status === "imported") && reviewerImportsLoading
    ? [{ code: "import_artifact_invalid" as const, message: "Checking linked imports in canonical storage…" }]
    : reviewerImportsError && activeAttempt?.stageAttempts.some((stage) => stage.status === "imported")
      ? [{ code: "import_artifact_invalid" as const, message: `Canonical imported evidence is unavailable: ${reviewerImportsError}` }]
      : [];
  const allResumeBlockers = [...(resumeValidation?.blockers ?? []), ...reviewerArtifactBlockers, ...importedResumeBlockers];
  const importBlockerSignature = [...reviewerArtifactBlockers, ...importedResumeBlockers].map((blocker) => `${blocker.code}:${"evidenceKey" in blocker ? blocker.evidenceKey ?? "" : ""}:${blocker.message}`).join("|");
  useEffect(() => {
    const store = reviewerStoreRef.current;
    if (!activeAttempt || activeAttempt.status !== "completed" || !importBlockerSignature || reviewerImportsLoading || !store) return;
    void markReviewerAttemptBlocked(store, activeAttempt, importBlockerSignature).then((blocked) => {
      reviewerAttemptRef.current = blocked;
      setReviewerAttempt(blocked);
    }).catch(() => setReviewerStorageError(true));
  }, [activeAttempt?.id, activeAttempt?.status, importBlockerSignature, reviewerImportsLoading, reviewerImportsError]);
  const persistReviewerAttempt = async (attempt: ReviewerWorkflowAttempt) => {
    const store = reviewerStoreRef.current;
    if (!store) throw new Error("Durable workflow storage is unavailable.");
    try {
      await store.putAtomic(attempt);
      localStorage.setItem(`mapio.reviewer.latest.${attempt.workflowId}`, attempt.id);
      reviewerAttemptRef.current = attempt;
      setReviewerAttempt(attempt);
      setReviewerAttemptHydratedFor(attempt.workflowId);
      setReviewerStorageError(false);
    } catch (error) {
      setReviewerStorageError(true);
      throw error;
    }
  };
  const completeReviewerAttemptIfReady = async (store: ReviewerAttemptStore, attempt: ReviewerWorkflowAttempt, stages: readonly ReviewerWorkflowStage[]) => {
    const required = stages.filter((stage) => !stage.optional).map((stage) => stage.id);
    const latestStatuses = new Map<string, string>();
    for (const saved of attempt.stageAttempts) latestStatuses.set(saved.stageId, saved.status);
    if (!required.length || required.some((id) => latestStatuses.get(id) !== "completed" && latestStatuses.get(id) !== "imported")) return attempt;
    if (attempt.stageAttempts.some((saved) => saved.status === "imported")) {
      const latestImports = await loadImportedEvidence();
      setReviewerImportedRuns(latestImports);
      const blockers = reviewerImportLinkBlockers(attempt, latestImports, stages);
      if (blockers.length) {
        const reason = blockers.map((blocker) => blocker.message).join(" ");
        if (attempt.status === "completed") {
          const blocked = await markReviewerAttemptBlocked(store, attempt, reason);
          reviewerAttemptRef.current = blocked;
          setReviewerAttempt(blocked);
        }
        throw new Error(`Workflow completion is blocked by imported evidence: ${reason}`);
      }
    }
    return markReviewerAttemptCompleted(store, attempt, required);
  };
  const finishReviewerStage = async (run: BenchRun, status: "completed" | "failed" | "stopped") => {
    const stage = reviewerStageRef.current;
    const prior = reviewerAttemptRef.current;
    const store = reviewerStoreRef.current;
    if (!stage || !prior || !store) return;
    const writes = run.total_bytes_w ?? run.results.reduce((sum, result) => sum + (result.bytes_w ?? 0), 0);
    try {
      let next = await commitReviewerStage(store, prior, {
        stageId: stage.stageId, status, startedAt: stage.startedAt, finishedAt: Date.now(), result: run,
        actualWritesBytes: Math.max(0, writes), ...(status === "stopped" ? { stopReason: "User stopped the MapIO stage" } : {}),
      });
      const workflow = REVIEWER_WORKFLOWS.find((item) => item.id === stage.workflowId);
      if (status === "completed" && workflow) next = await completeReviewerAttemptIfReady(store, next, workflow.stages);
      reviewerAttemptRef.current = next;
      setReviewerAttempt(next);
      setReviewerStorageError(false);
    } catch (error) {
      setReviewerRunError(error instanceof Error ? error.message : String(error));
    } finally {
      reviewerStageRef.current = null;
      setPendingReviewerStage(null);
    }
  };
  const sizeMb = profile.size_mb;
  const secs = profile.secs;
  /** Speed in the chosen unit. CrystalDiskMark prints decimal MB/s. */
  const spd = (bps: number) => (unit === "auto" ? fmtRate(bps) : unit === "MB/s" ? `${(bps / 1e6).toLocaleString(undefined, { maximumFractionDigits: 1, minimumFractionDigits: 1 })} MB/s` : `${(bps / 1048576).toLocaleString(undefined, { maximumFractionDigits: 1, minimumFractionDigits: 1 })} MiB/s`);
  const onEvent = useCallback((e: BenchEvent) => {
    const inner = e.kind === "Group" ? e.event : e;
    if (inner.kind === "Telemetry") {
      setLiveTelemetry((samples) => samples.length >= LIVE_TELEMETRY
        ? [...samples.slice(samples.length - LIVE_TELEMETRY + 1), inner.sample]
        : [...samples, inner.sample]);
    }
    if (e.kind !== "Group") return;

    setGroupCount(e.count);
    setMembers((current) => {
      const next: Record<number, GroupMember> = { ...(current ?? {}) };
      const member: GroupMember = next[e.index] ?? { drive: e.drive, step: "starting", ended: false };
      let { step, ended, error } = member;
      switch (inner.kind) {
        case "Prepare": step = "preparing the test file " + Math.round(inner.pct) + "%"; break;
        case "Idle": step = isDriveWork(inner.name) ? inner.name : "idle " + inner.remaining_s + "s before the next test"; break;
        case "Start": step = "test " + (inner.index + 1) + " of " + inner.total + ": " + inner.name; break;
        case "Done": step = "done"; ended = true; break;
        case "Failed": step = "failed: " + inner.error; ended = true; error = inner.error; break;
        case "Stopped": step = "stopped"; ended = true; break;
        default: break;
      }
      next[e.index] = { drive: e.drive, step, ended, error };
      return next;
    });
    setLive((current) => applyBenchEvent(current ?? emptyLive(), inner));

    if (inner.kind === "Done" || inner.kind === "Failed" || inner.kind === "Stopped") {
      const run = inner.run;
      const pendingComparison = comparisonPendingRef.current;
      const plan = comparisonPlanRef.current;
      if (pendingComparison && plan) {
        const next = recordComparisonRun(plan, pendingComparison.index, run, inner.kind === "Done" ? "completed" : inner.kind === "Failed" ? "failed" : "stopped", pendingComparison.label);
        comparisonPendingRef.current = null;
        comparisonPlanRef.current = next;
        setComparisonPlan(next);
      }
      if (reviewerStageRef.current) void finishReviewerStage(run, inner.kind === "Done" ? "completed" : inner.kind === "Failed" ? "failed" : "stopped");
      if ((run.total_bytes_r ?? 0) > 0 || (run.total_bytes_w ?? 0) > 0 || run.results.length > 0 || run.disk_left_offline) {
        setHistory((history) => [run, ...history.filter((item) => item.id !== run.id)]);
        setViewId(run.id);
      }
      if (inner.kind === "Stopped" || (run.group && !run.group.parallel && run.group.index === e.count - 1)) {
        setRunning(false);
        setJobId(null);
        setStopRequested(false);
        setLive(null);
      }
    }
  }, []);
  useEffect(() => {
    if (members && groupCount > 0 && Object.keys(members).length === groupCount && Object.values(members).every((member) => member.ended)) {
      setRunning(false);
      setJobId(null);
      setStopRequested(false);
      setLive(null);
    }
  }, [members, groupCount, setJobId, setLive, setRunning, setStopRequested]);
  useEffect(() => {
    const un = api.onBench(onEvent);
    return () => { void un.then((remove) => remove()); };
  }, [onEvent]);
  const chosen = profile.rows;
  const estimate = estimateSecs(profile);
  // Verify on a raw disk first writes a stamped fill over the whole test range, so it is a write run like a write row.
  const rawVerifyFill = !!rawTarget && !!verifyMode(profile.verify);
  const rawWrites = !!rawTarget && (!!profile.sprandom || rawVerifyFill || chosen.some((r) => r.step_kind === "sprandom" || ((!r.step_kind || r.step_kind === "workload") && r.read < 100)));
  // The drive's model and serial, read as soon as the typed number settles (read-only), so the lock names the drive before a run.
  const rawIdent = useRawIdentity(rawTarget?.disk_number);
  const rawSerialOk = !rawWrites || confirmEnabled(rawConfirm);
  // A PTS run on a raw disk starts with a secure erase. Only the vendor route can change the sector size with it.
  const erasesFirst = rawWrites && !!profile.pts;
  const erasesRead = useEraseOptions(erasesFirst && !running ? rawTarget?.disk_number : null, rawIdent?.serial);
  const erases = profile.pts?.lba_format === undefined || !erasesRead.offer ? erasesRead
    : { ...erasesRead, offer: { ...erasesRead.offer, options: erasesRead.offer.options.filter((o) => o.id === "format"), not_offered: [...erasesRead.offer.not_offered, "A new sector size needs the vendor route."] } };
  const [pickedErase, setPickedErase] = useState<EraseChoice | null>(null);
  const erase = chosenErase(erases.offer, pickedErase);
  const eraseOk = (!rawWrites || !!(rawTarget?.serial || rawIdent?.serial)) && (!erasesFirst || (!!erase && !!rawIdent));
  // The one ERASE lock for a raw write run. It is rendered in the launch bar, right above Start (see BenchSetupWizard).
  const rawLock = rawWrites && rawTarget ? (
    <div style={{ flex: "1 1 100%", marginBottom: "var(--sp-2)", display: "flex", flexDirection: "column", gap: "var(--sp-2)" }}>
      <span className="br-err">
        DESTROYS ALL DATA on {diskName(rawTarget.disk_number)} ({rawIdent ? `${rawIdent.model}, serial ${rawIdent.serial}` : rawTarget.model || "raw disk"}). Type ERASE and slide to the end to unlock writes. MapIO checks the drive's own serial again before it writes.
      </span>
      {erasesFirst && <ErasePicker id="bench-raw" value={erases} picked={pickedErase} onPick={(next) => { setPickedErase(next); setRawConfirm(initialPurgeConfirm); }} disabled={running} />}
      <EraseConfirmLock id="bench-raw" value={rawConfirm} onChange={setRawConfirm} disabled={running} drive={`${diskName(rawTarget.disk_number)}${rawIdent ? ` (${rawIdent.model}, serial ${rawIdent.serial})` : ""}`} />
    </div>
  ) : null;
  const profileValid = validProfile(profile, { allowSteps: true, own: true }) && profile.rows.every((r) => !stepRefusal(r, profile));
  const traceBlock = traceStartBlock(profile);
  const extraDriveProfiles = perDriveMode ? extraDrives.map((d) => driveProfiles[normDrive(d)]).filter((p): p is Profile => !!p) : [];
  const extraProfilesOk = extraDriveProfiles.every((p) => validProfile(p, { allowSteps: true, own: true }) && !traceStartBlock(p) && p.rows.every((r) => !stepRefusal(r, p)));
  const canStart = profileValid && !!chosen.length && (rawTarget ? rawSerialOk && eraseOk : !!drive) && !traceBlock && extraProfilesOk;
  const [benchSection, setBenchSection] = useState<BenchSection>("setup");

  // A changed raw target starts the lock again: one confirmation is for one drive.
  useEffect(() => {
    setRawConfirm(initialPurgeConfirm);
  }, [rawTarget?.disk_number, rawTarget?.serial, setRawConfirm]);
  const rawSignature = rawTarget ? `${rawTarget.disk_number}:${rawTarget.serial}:${confirmEnabled(rawConfirm)}:${erasesFirst ? erase : ""}` : null;
  const groupIdentity = useRef<import("../types").CellRun | null>(null);
  const start = async () => {
    const identity=groupIdentity.current;
    groupIdentity.current=null;
    if(identity && (fixtureTarget || rawTarget || extraDrives.length || pendingReviewerStage ||
       comparisonPlanRef.current || !groupPlan(profile, selectedEngine))) return;
    if (!canStart || !startReview || startReview.profileRevision !== profileRevision || startReview.targetRevision !== targetRevision || startReview.target !== target || startReview.rawSignature !== rawSignature || (startReview.driveSig ?? "") !== driveSig || traceStartBlock(profile)) {
      setStartReview(null);
      return;
    }
    setStartReview(null);
    if (pendingReviewerStage && !rawTarget && extraDrives.length > 0) {
      setReviewerRunError("Reviewer workflow stages run against one target at a time. Remove the extra selected drives before starting this stage.");
      return;
    }
    let confirmedReviewerIdentity: string | null = null;
    if (pendingReviewerStage) {
      const freshCheck = rawTarget
        ? reviewerRawTargetIdentity(rawTarget.disk_number, rawTarget.model, rawTarget.serial)
        : await api.probeDrive(drive).then((snapshot) => reviewerVolumeIdentity(drive, snapshot)).catch((error) => ({ identity: null, reason: `The fresh read-only target identity probe failed: ${String(error)}` }));
      if (!freshCheck.identity) {
        setReviewerRunError(`Workflow stage blocked before I/O: ${freshCheck.reason}`);
        return;
      }
      if (freshCheck.identity.identity !== pendingReviewerStage.targetIdentity) {
        setReviewerRunError("Workflow stage blocked before I/O: the selected device serial, model, namespace, or raw-device identity changed after the stage was loaded. Revalidate the target and start a new attempt.");
        return;
      }
      confirmedReviewerIdentity = freshCheck.identity.identity;
      const attempt = reviewerAttemptRef.current;
      if (attempt?.stageAttempts.some((saved) => saved.status === "imported")) {
        try {
          const latestImports = await loadImportedEvidence();
          setReviewerImportedRuns(latestImports);
          setReviewerImportsError(null);
          const workflow = REVIEWER_WORKFLOWS.find((item) => item.id === pendingReviewerStage.workflowId);
          const blockers = reviewerImportLinkBlockers(attempt, latestImports, workflow?.stages ?? []);
          if (blockers.length) {
            setReviewerRunError(`Workflow stage blocked before I/O: ${blockers.map((blocker) => blocker.message).join(" ")}`);
            return;
          }
        } catch (error) {
          setReviewerImportsError(String(error));
          setReviewerRunError(`Workflow stage blocked before I/O: linked imported evidence could not be revalidated in canonical storage. ${String(error)}`);
          return;
        }
      }
    }
    const tgtLabel = rawTarget ? diskName(rawTarget.disk_number) : drive;
    const comparison = comparisonPlanRef.current;
    if (comparison && comparison.nextIndex < comparison.order.length) {
      const arm = comparison.arms[comparison.order[comparison.nextIndex]];
      const expectedLabel = comparisonLabel(comparison);
      if (tgtLabel !== comparison.target || label !== expectedLabel || selectedEngine !== arm.engine || JSON.stringify(profile) !== JSON.stringify(arm.profile) || JSON.stringify(toolPaths) !== JSON.stringify(arm.toolPaths)) {
        setReviewerRunError("Comparison start blocked: load the current saved arm again before review, then retry.");
        return;
      }
      if (extraDrives.length > 0 || keepTracking !== !!arm.tracking || driveTelemetry !== !!arm.telemetry) {
        setReviewerRunError("Comparison start blocked: remove extra drives and keep tracking and telemetry in the states captured for this arm.");
        return;
      }
      comparisonPendingRef.current = { index: comparison.nextIndex, label: expectedLabel };
    }
    setRunDrive(tgtLabel);
    const cfg = toConfig(profile, rawTarget ? diskName(rawTarget.disk_number) : drive, label.trim() || profile.name + " · " + tgtLabel + " · " + new Date().toLocaleString());
    cfg.category = categoryIdOfProfile(profile);
    if (pendingReviewerStage) {
      const stageNeedsThermalTelemetry = ["sustained-random-write", "write-read-recovery"].includes(pendingReviewerStage.stageId) || pendingReviewerStage.stageId.startsWith("idle-recovery-") || pendingReviewerStage.stageId.startsWith("consumer-write-recovery-");
      if (stageNeedsThermalTelemetry) {
        cfg.drive_telemetry = true;
      }
      try {
        if (!reviewerStoreReady || !reviewerStoreRef.current) throw new Error("Durable workflow storage is unavailable. Benchmark did not start.");
        let attempt = reviewerAttemptRef.current;
        if (!attempt || attempt.workflowId !== pendingReviewerStage.workflowId || attempt.targetIdentity !== pendingReviewerStage.targetIdentity) {
          attempt = createReviewerAttempt({ id: `${pendingReviewerStage.workflowId}:${crypto.randomUUID()}`, workflowId: pendingReviewerStage.workflowId, workflowVersion: pendingReviewerStage.workflowVersion, targetIdentity: confirmedReviewerIdentity!, evidence: Object.fromEntries(Object.entries(reviewerEvidence).filter(([, value]) => value.trim())) });
        } else {
          const workflow = REVIEWER_WORKFLOWS.find((item) => item.id === attempt!.workflowId)!;
          const checked = validateReviewerResume(attempt, { workflowVersion: workflow.version, targetIdentity: confirmedReviewerIdentity!, evidence: reviewerEvidence, stages: workflow.stages.map((stage) => ({ id: stage.id, establishesEvidence: stage.establishesEvidence, optional: stage.optional })) });
          if (!checked.canResume || checked.nextStageId !== pendingReviewerStage.stageId) throw new Error(checked.blockers.map((item) => item.message).join(" ") || `Next required stage is ${checked.nextStageId ?? "none"}.`);
          attempt = { ...attempt, evidence: { ...attempt.evidence, ...reviewerEvidence } };
        }
        await persistReviewerAttempt(attempt);
        reviewerStageRef.current = { ...pendingReviewerStage, startedAt: Date.now() };
      } catch (error) {
        setReviewerRunError(`Workflow stage blocked: ${String(error)}`);
        return;
      }
    }
    if (identity) cfg.cell=identity;
    if (startReview.targetIdentity) cfg.expected_target_identity = startReview.targetIdentity;
    // An assistant-reviewed start carries the profile it was reviewed with; the backend refuses it if that profile no longer validates.
    const reviewedProfile = startReview.targetIdentity ? profile : undefined;
    if (keepTracking) cfg.tracking_active = true;
    if (driveTelemetry) cfg.drive_telemetry = true;
    if (selectedEngine) cfg.io_engine = selectedEngine;
    if (Object.values(toolPaths).some((value) => value.trim())) cfg.tool_paths = toolPaths;
    if (rawTarget) {
      cfg.target = { kind: "physical", disk_number: rawTarget.disk_number, serial: rawTarget.serial || rawIdent?.serial || "" };
      if (rawWrites) cfg.confirm_token = confirmToken(rawConfirm) ?? undefined;
      if (erasesFirst && erase) cfg.erase = erase;
    }
    const multi = !rawTarget && extraDrives.length > 0;
    setMembers(null);
    setGroupCount(multi ? extraDrives.length + 1 : 0);
    setLive(multi ? null : { total: chosen.length, index: 0, name: "", prepare: null, idle: null, bps: [], iops: [], results: [], rows: chosen.map((row, i) => ({ name: row.name || `Row ${i + 1}`, status: "queued" as const })) });
    setLiveTelemetry([]);
    setViewId("live");
    setSelTest(0);
    setStopRequested(false);
    setRunning(true);
    setJobId(crypto.randomUUID());
    const perDriveConfigs: Record<string, ReturnType<typeof toConfig>> = {};
    if (multi && perDriveMode) {
      // The primary drive runs `cfg` (built from the shared profile); each extra drive runs its own full Profile.
      for (const targetDrive of extraDrives) {
        const ownProfile = driveProfiles[normDrive(targetDrive)];
        if (!ownProfile) continue;
        const memberCfg = toConfig(ownProfile, targetDrive, ownProfile.name);
        memberCfg.category = categoryIdOfProfile(ownProfile);
        if (keepTracking) memberCfg.tracking_active = true;
        if (driveTelemetry) memberCfg.drive_telemetry = true;
        if (selectedEngine) memberCfg.io_engine = selectedEngine;
        if (Object.values(toolPaths).some((value) => value.trim())) memberCfg.tool_paths = toolPaths;
        perDriveConfigs[targetDrive] = memberCfg;
      }
    }
    const started = multi
      ? api.benchStartMulti(cfg, [drive, ...extraDrives], parallel, undefined, Object.keys(perDriveConfigs).length ? perDriveConfigs : undefined)
      : api.benchStart(cfg, reviewedProfile);
    started.catch((err) => {
      comparisonPendingRef.current = null;
      const stage = reviewerStageRef.current;
      const attempt = reviewerAttemptRef.current;
      const store = reviewerStoreRef.current;
      if (stage && attempt && store) void commitReviewerStage(store, attempt, { stageId: stage.stageId, status: "failed", startedAt: stage.startedAt, finishedAt: Date.now(), result: { error: String(err) }, actualWritesBytes: 0 }).then((next) => { reviewerAttemptRef.current = next; setReviewerAttempt(next); }).catch(() => setReviewerStorageError(true)).finally(() => { reviewerStageRef.current = null; setPendingReviewerStage(null); });
      setRunning(false);
      setJobId(null);
      if (multi) setMembers({ 0: { drive, step: "could not start: " + String(err), ended: true, error: String(err) } });
      setLive((current) => current ? { ...current, error: String(err) } : current);
    });
  };

  const [charts3d, setCharts3d] = useState(false);

  useEffect(() => {
   const launch = () => {
    const cfg = takePendingLaunch();
    if (!cfg) return;
    const tgt = cfg.target?.kind === "physical" ? diskName(cfg.target.disk_number) : cfg.drive;
    setRunDrive(tgt);
    setLive({ total: cfg.tests.length, index: 0, name: "", prepare: 0, idle: null, bps: [], iops: [], results: [] });
    setViewId("live");
    setSelTest(0);
    setRunning(true);
    console.warn(`launch run: started from the command line on ${tgt}`);
    // The quiet gate refuses while the app's own start-up work settles: wait and retry (never bypassed), as a person would.
    let tries = 1;
    let mine = true; // false once the launch run has ended or another run took over
    const begin = () =>
      api.benchStart(cfg).catch((err) => {
        console.warn(`launch run: not started: ${String(err)}`);
        if (/already running/i.test(String(err))) {
          mine = false; // someone started a run by hand: leave their display alone
          return;
        }
        setRunning(false);
        setLive((l) => (l ? { ...l, error: String(err) } : l));
      });
    const un = api.onBench((e) => {
      if (!mine) return;
      if (e.kind === "Failed" && /quiet gate/i.test(e.error) && tries < 20) {
        tries += 1;
        console.warn(`launch run: quiet gate refused (try ${tries - 1}); retrying in 20 s`);
        setTimeout(() => {
          if (!mine) return;
          setLive({ total: cfg.tests.length, index: 0, name: "", prepare: 0, idle: null, bps: [], iops: [], results: [] });
          setRunning(true);
          void begin();
        }, 20000);
        return;
      }
      // The app log records how a command-line run ended, so it can be read without the window.
      if (e.kind === "Failed") console.warn(`launch run: failed: ${e.error}`);
      else if (e.kind === "Done" || e.kind === "Stopped") console.warn(`launch run: ${e.kind.toLowerCase()} (run ${e.run.id})`);
      if (e.kind === "Failed" || e.kind === "Done" || e.kind === "Stopped") {
        mine = false;
        void un.then((f) => f());
      }
    });
    void begin();
   };
   setLaunchHook(launch);
   launch();
   return () => clearLaunchHook(launch);
  }, []);

  const shown: BenchRun | null = useMemo(() => {
    if (viewId === "live" && live) return { id: 0, label: "Running…", drive, when: Date.now(), size_mb: sizeMb, secs, results: live.results };
    if (typeof viewId === "number") return history.find((r) => r.id === viewId) ?? null;
    return null;
  }, [viewId, live, history, drive, sizeMb, secs]);
  const cmp = cmpId != null && typeof viewId === "number" && cmpId !== viewId ? history.find((r) => r.id === cmpId) ?? null : null;
  // Differences that make the two compared runs not like for like (bench_compare): settings, drive, firmware, version.
  // A failed comparison shows "could not compare" (never hidden: no chip must mean the runs match).
  const [cmpWarn, setCmpWarn] = useState<DiffChip | null>(null);
  const [cmpChecked, setCmpChecked] = useState(false);
  const cmpRunId = cmp?.id ?? null;
  const cmpKey = `${viewId}:${cmpRunId ?? "none"}`;
  const [cmpCheck, setCmpCheck] = useState<{ key: string; diffs: RunDiff[] | null; error?: string } | null>(null);
  const [cmpAck, setCmpAck] = useState<{ key: string; value: boolean } | null>(null);
  useEffect(() => {
    setCmpWarn(null);
    setCmpChecked(false);
    setCmpCheck(null);
    setCmpAck(null);
    if (cmpRunId == null || typeof viewId !== "number") return;
    let alive = true;
    api
      .benchCompare(viewId, cmpRunId)
      .then((d: RunDiff[]) => { if (alive) { setCmpWarn(describeDiffs(d)); setCmpCheck({ key: cmpKey, diffs: d }); setCmpChecked(true); } })
      .catch((e) => { if (alive) { setCmpWarn(compareFailed(e)); setCmpCheck({ key: cmpKey, diffs: null, error: String(e) }); setCmpChecked(true); } });
    return () => {
      alive = false;
    };
  }, [viewId, cmpRunId, cmpKey]);

  const comparisonGate: Gate = useMemo(() => {
    if (!cmp) return compareGate({ sameRun: true, pending: false, failed: false, diffs: [] });
    if (cmpCheck?.key !== cmpKey) return compareGate({ sameRun: false, pending: true, failed: false, diffs: null });
    if (cmpCheck.diffs == null) return compareGate({ sameRun: false, pending: false, failed: true, error: cmpCheck.error, diffs: null });
    const left = [...(shown?.results ?? [])].sort((a, b) => pairKey(a).localeCompare(pairKey(b)));
    const right = [...cmp.results].sort((a, b) => pairKey(a).localeCompare(pairKey(b)));
    const diffs = [...cmpCheck.diffs, ...compareTestSpecs(left, right)];
    const keysA = left.map(pairKey).join("|");
    const keysB = right.map(pairKey).join("|");
    if (keysA !== keysB) diffs.push({ field: "chart overlay workload rows", kind: "setting", a: keysA || null, b: keysB || null });
    return compareGate({ sameRun: false, pending: false, failed: false, diffs });
  }, [cmp, cmpCheck, cmpKey, shown]);
  const comparisonAcknowledged = cmpAck?.key === cmpKey && cmpAck.value;
  const cmpOverlay = cmp && deltaAllowed(comparisonGate, comparisonAcknowledged) ? cmp : null;

  // Curves — detect sweeps by actual test parameters rather than legacy name prefixes
  const read = cssVar("--read", "#22d3ee");
  const write = cssVar("--write", "#fbb024");
  const cmpRead = cssVar("--accent", "#7dd3fc");
  const cmpWrite = cssVar("--del", "#ff895b");
  const results = shown?.results ?? [];

  const startNewReviewerAttempt = async () => {
    const workflow = REVIEWER_WORKFLOWS.find((item) => item.id === reviewerWorkflowId);
    const store = reviewerStoreRef.current;
    if (!workflow || !store || !reviewerStoreReady || !reviewerIdentityCheck.identity) return;
    try {
      const attempt = createReviewerAttempt({ id: `${workflow.id}:${crypto.randomUUID()}`, workflowId: workflow.id, workflowVersion: workflow.version, targetIdentity: reviewerIdentityCheck.identity.identity, evidence: {} });
      await persistReviewerAttempt(attempt);
      setReviewerEvidence({});
      setPendingReviewerStage(null);
      setReviewerRunError(null);
    } catch (error) { setReviewerRunError(`Could not create a new attempt: ${String(error)}`); }
  };

  const attachReviewerImport = async (stage: ReviewerWorkflowStage, selected: ImportedRun, phaseEvidence: string) => {
    const workflow = REVIEWER_WORKFLOWS.find((item) => item.id === reviewerWorkflowId);
    const store = reviewerStoreRef.current;
    const identity = reviewerIdentityCheck.identity?.identity;
    if (!workflow || stage.action !== "import" || !store || !reviewerStoreReady || !identity) {
      setReviewerRunError("Import stage is blocked: workflow storage or stable target identity is unavailable.");
      return;
    }
    try {
      const canonicalRuns = await loadImportedEvidence();
      setReviewerImportedRuns(canonicalRuns);
      setReviewerImportsError(null);
      const selectedIdentity = importedRunIdentity(selected);
      const canonical = canonicalRuns.find((run) => importedRunIdentity(run) === selectedIdentity);
      if (!canonical) throw new Error("The selected artifact was removed from canonical imported evidence before it could be attached. Reload the list and select an available artifact.");
      const reference = makeReviewerImportReference(stage, canonical, phaseEvidence, Date.now(), identity);
      const evidenceKey = `import:${stage.id}`;
      const evidenceValue = JSON.stringify({ artifactIdentity: reference.artifactIdentity, normalizedFingerprint: reference.normalizedFingerprint, phase: reference.phase, operatorEvidence: reference.operatorEvidence });
      const attempt = reviewerAttemptRef.current;
      if (!attempt || attempt.workflowId !== workflow.id || attempt.targetIdentity !== identity) throw new Error("No matching workflow attempt is active. Start a new attempt and complete preceding stages first.");
      if (attempt.evidence[evidenceKey] && attempt.evidence[evidenceKey] !== evidenceValue) throw new Error("This stage already links different artifact or phase evidence. Start a new attempt to preserve the previous record, then repeat its required earlier stages.");
      const now = Date.now();
      let next = await commitReviewerStage(store, attempt, { stageId: stage.id, status: "imported", startedAt: now, finishedAt: now, result: reference, actualWritesBytes: 0, evidenceDelta: { [evidenceKey]: evidenceValue } });
      next = await completeReviewerAttemptIfReady(store, next, workflow.stages);
      reviewerAttemptRef.current = next;
      setReviewerAttempt(next);
      setReviewerRunError(null);
    } catch (error) {
      setReviewerRunError(`Could not attach imported evidence: ${error instanceof Error ? error.message : String(error)}`);
    }
  };

  const skipReviewerOptionalStage = async (stage: ReviewerWorkflowStage) => {
    const workflow = REVIEWER_WORKFLOWS.find((item) => item.id === reviewerWorkflowId);
    const store = reviewerStoreRef.current;
    const identity = reviewerIdentityCheck.identity?.identity;
    const attempt = reviewerAttemptRef.current;
    if (!workflow || !stage.optional || !store || !attempt || attempt.workflowId !== workflow.id || attempt.targetIdentity !== identity) {
      setReviewerRunError("This optional stage cannot be skipped without a matching saved workflow attempt.");
      return;
    }
    try {
      const now = Date.now();
      let next = await commitReviewerStage(store, attempt, { stageId: stage.id, status: "skipped", startedAt: now, finishedAt: now, result: { kind: "optional_skipped", reason: "Operator chose to omit this optional external result." }, actualWritesBytes: 0 });
      next = await completeReviewerAttemptIfReady(store, next, workflow.stages);
      reviewerAttemptRef.current = next;
      setReviewerAttempt(next);
      setReviewerRunError(null);
    } catch (error) { setReviewerRunError(`Could not record the optional skip: ${String(error)}`); }
  };

  const sweeps = useMemo(() => {
    const nonPre = results.filter((r) => !r.pre && hasResult(r.flags));
    const effQd = (r: BenchResult) => r.qd * Math.max(1, r.threads);

    // Helper: when a sweep group has >2 read_pct values (e.g. IOMeter 0..100%), pick up to one read (>=50) and one write (<50)
    const pickReadPcts = (list: BenchResult[]) => {
      const pcts = [...new Set(list.map((r) => r.read_pct))].sort((a, b) => b - a);
      if (pcts.length <= 2) return new Set(pcts);
      const reads = pcts.filter((p) => p >= 50);
      const writes = pcts.filter((p) => p < 50);
      const picked = new Set<number>();
      if (reads.length) picked.add(reads.includes(100) ? 100 : reads.includes(70) ? 70 : reads[0]);
      if (writes.length) picked.add(writes.includes(0) ? 0 : writes[writes.length - 1]);
      return picked;
    };

    // 1. Block-size sweep: group by (seq, qd, threads), require >=2 distinct bs within at least one read_pct
    type BlockGrp = { seq: boolean; qd: number; threads: number; reads: Set<number>; score: number };
    let blockGrp: BlockGrp | null = null;
    const byBlock = new Map<string, BenchResult[]>();
    for (const r of nonPre) {
      const k = `${r.seq ? 1 : 0}|${r.qd}|${r.threads}`;
      const arr = byBlock.get(k);
      if (arr) arr.push(r);
      else byBlock.set(k, [r]);
    }
    for (const list of byBlock.values()) {
      const byRd = new Map<number, Set<number>>();
      for (const r of list) {
        let s = byRd.get(r.read_pct);
        if (!s) byRd.set(r.read_pct, (s = new Set()));
        s.add(r.bs);
      }
      const maxDistinct = Math.max(0, ...[...byRd.values()].map((s) => s.size));
      if (maxDistinct >= 2 && (!blockGrp || maxDistinct > blockGrp.score)) {
        blockGrp = { seq: list[0].seq, qd: list[0].qd, threads: list[0].threads, reads: pickReadPcts(list), score: maxDistinct };
      }
    }

    // 2. QD saturation sweep: group by (seq, bs), require >=2 distinct (qd * threads) within at least one read_pct
    type QdGrp = { seq: boolean; bs: number; reads: Set<number>; score: number };
    let qdGrp: QdGrp | null = null;
    const byQd = new Map<string, BenchResult[]>();
    for (const r of nonPre) {
      const k = `${r.seq ? 1 : 0}|${r.bs}`;
      const arr = byQd.get(k);
      if (arr) arr.push(r);
      else byQd.set(k, [r]);
    }
    for (const list of byQd.values()) {
      const byRd = new Map<number, Set<number>>();
      for (const r of list) {
        let s = byRd.get(r.read_pct);
        if (!s) byRd.set(r.read_pct, (s = new Set()));
        s.add(effQd(r));
      }
      const maxDistinct = Math.max(0, ...[...byRd.values()].map((s) => s.size));
      if (maxDistinct >= 2 && (!qdGrp || maxDistinct > qdGrp.score)) {
        qdGrp = { seq: list[0].seq, bs: list[0].bs, reads: pickReadPcts(list), score: maxDistinct };
      }
    }

    // 3. Read/Write mix sweep: group by (seq, bs, qd, threads), require >=3 distinct read_pct
    type MixGrp = { seq: boolean; bs: number; qd: number; threads: number; score: number };
    let mixGrp: MixGrp | null = null;
    const byMix = new Map<string, BenchResult[]>();
    for (const r of nonPre) {
      const k = `${r.seq ? 1 : 0}|${r.bs}|${r.qd}|${r.threads}`;
      const arr = byMix.get(k);
      if (arr) arr.push(r);
      else byMix.set(k, [r]);
    }
    for (const list of byMix.values()) {
      const distinct = new Set(list.map((r) => r.read_pct)).size;
      if (distinct >= 3 && (!mixGrp || distinct > mixGrp.score)) {
        mixGrp = { seq: list[0].seq, bs: list[0].bs, qd: list[0].qd, threads: list[0].threads, score: distinct };
      }
    }

    return { blockGrp, qdGrp, mixGrp };
  }, [results]);

  const isBlock = (r: BenchResult) =>
    !r.pre &&
    sweeps.blockGrp != null &&
    r.seq === sweeps.blockGrp.seq &&
    r.qd === sweeps.blockGrp.qd &&
    r.threads === sweeps.blockGrp.threads &&
    sweeps.blockGrp.reads.has(r.read_pct);
  const isQd = (r: BenchResult) =>
    !r.pre &&
    sweeps.qdGrp != null &&
    r.seq === sweeps.qdGrp.seq &&
    r.bs === sweeps.qdGrp.bs &&
    sweeps.qdGrp.reads.has(r.read_pct);
  const isMix = (r: BenchResult) =>
    !r.pre &&
    sweeps.mixGrp != null &&
    r.seq === sweeps.mixGrp.seq &&
    r.bs === sweeps.mixGrp.bs &&
    r.qd === sweeps.mixGrp.qd &&
    r.threads === sweeps.mixGrp.threads;

  const curve = (run: BenchRun | null, pick: (r: BenchResult) => boolean, x: (r: BenchResult) => number, y: (r: BenchResult) => number, cr: string, cw: string, prefix = ""): Dot[] =>
    (run?.results ?? []).filter((r) => hasResult(r.flags) && pick(r)).map((r) => ({ x: x(r), y: y(r), color: r.read_pct >= 50 ? cr : cw, label: prefix ? `${prefix} · ${r.name}` : r.name }));
  const both = (pick: (r: BenchResult) => boolean, x: (r: BenchResult) => number, y: (r: BenchResult) => number) => [
    ...curve(shown, pick, x, y, read, write),
    ...(cmpOverlay ? curve(cmpOverlay, pick, x, y, cmpRead, cmpWrite, cmpOverlay.label) : []),
  ];
  const peakIops = Math.max(1, ...results.filter(isQd).map((r) => r.iops));
  // Each run is scaled by its own peak: a compared run is never rescaled by the shown run's peak.
  const cmpPeakIops = Math.max(1, ...(cmpOverlay?.results ?? []).filter(isQd).map((r) => r.iops));
  const loadCurve = [...curve(shown, isQd, (r) => loadPct(r.iops, peakIops), (r) => r.p99_us, read, write), ...(cmpOverlay ? curve(cmpOverlay, isQd, (r) => loadPct(r.iops, cmpPeakIops), (r) => r.p99_us, cmpRead, cmpWrite, cmpOverlay.label) : [])];

  const sel = results[Math.min(selTest, Math.max(0, results.length - 1))];
  const cmpSel = useMemo(() => {
    if (!cmpOverlay || !sel) return null;
    return pairResults(results, cmpOverlay.results).find((pair) => pair.a === sel)?.b ?? null;
  }, [cmpOverlay, results, sel]);
  // The speed chart reads each row's full series file (the inline series is an overview), at one step for both runs.
  const selSpeed = useThroughput(shown?.id, sel);
  const cmpSpeed = useThroughput(cmpOverlay?.id, cmpSel);
  const speedStepMs = Math.max(selSpeed?.stepMs ?? 100, cmpSpeed?.stepMs ?? 0);
  const speedStep = speedStepMs >= 1000 ? `${speedStepMs / 1000} s` : `${speedStepMs} ms`;

  const toPctDots = (r: BenchResult, color: string, prefix = ""): Dot[] =>
    [[0.5, r.p50_us], [0.95, r.p95_us], [0.99, r.p99_us], [0.999, r.p999_us], [0.9999, r.p9999_us], [0.99999, r.p99999_us], [0.999999, r.p999999_us], [0.9999999, r.p9999999_us], [0.99999999, r.p99999999_us], [0.999999999, r.p999999999_us]]
      .filter(([q, v]) => v > 0 && tailValid(r.ops_r + r.ops_w, q))
      .map(([q, v]) => ({ x: 1 / (1 - q), y: v, color, label: prefix ? `${prefix} · ${r.name}` : r.name }));

  const pctCurve: Dot[] = [
    ...(sel ? toPctDots(sel, sel.read_pct >= 50 ? read : write) : []),
    ...(cmpSel ? toPctDots(cmpSel, cmpSel.read_pct >= 50 ? cmpRead : cmpWrite, cmp?.label ?? "compare") : []),
  ];

  const hist = sel?.hist ?? [];
  const cmpHist = cmpSel?.hist ?? [];
  const histLen = Math.max(hist.length, cmpHist.length);
  const nz: number[] = [];
  for (let i = 0; i < histLen; i++) {
    if ((hist[i] ?? 0) > 0 || (cmpHist[i] ?? 0) > 0) nz.push(i);
  }
  const h0 = nz.length ? Math.max(0, nz[0] - 1) : 0;
  const h1 = nz.length ? Math.min(Math.max(0, histLen - 1), nz[nz.length - 1] + 1) : 0;
  const bars = nz.length
    ? Array.from({ length: h1 - h0 + 1 }, (_, k) => {
        const i = h0 + k;
        const a = hist[i] ?? 0;
        const b = cmpSel ? (cmpHist[i] ?? 0) : undefined;
        const lo = Math.pow(2, i / 8);
        const rangeTxt = `${fmtUs(lo)} – ${fmtUs(Math.pow(2, (i + 1) / 8))}`;
        return {
          label: k % 8 === 0 ? fmtUs(lo) : "",
          a,
          b,
          tip: b != null ? `${rangeTxt}: ${fmtNum(a)} vs ${fmtNum(b)} (${cmp?.label})` : `${rangeTxt}: ${fmtNum(a)} requests`,
        };
      })
    : [];

  return (
    <div className="dk-detail">
      <div className="br-toolbar">
        <strong>Benchmark</strong>
        <button className="btn" aria-expanded={runsOpen} aria-controls="saved-runs-drawer" onClick={() => setRunsOpen((open) => !open)}>
          Saved runs <span className="br-run-count">{history.length}</span>
        </button>
      </div>
      <nav className="br-rail" aria-label="Benchmark sections">
        {BENCH_SECTIONS.map((sec) => (
          <button key={sec.id} type="button" className={"br-rail-btn" + (benchSection === sec.id ? " on" : "")} aria-current={benchSection === sec.id ? "page" : undefined} onClick={() => setBenchSection(sec.id)}>
            <b>{sec.label}</b>
            <span className="dim small">{sec.hint}</span>
            {sec.id === "setup" && running && <span className="badge warn">running</span>}
          </button>
        ))}
      </nav>
      {(benchSection === "reviewer" || benchSection === "compare" || benchSection === "results") && (
        <div className="br-start-strip" role="region" aria-label="Next run">
          <span className="dim small">{running ? "Running" : "Next run"}: <b>{profile.name}</b> on {rawTarget ? diskName(rawTarget.disk_number) : drive || "no target chosen"}</span>
          <button className="btn" onClick={() => setBenchSection("setup")}>{running ? "Show progress in Setup" : "Review and start in Setup"}</button>
        </div>
      )}
      <dialog ref={deleteDialog} className="delete-run-dialog" aria-labelledby="delete-run-title" onClose={() => setPendingDelete(null)}>
        <h2 id="delete-run-title">Delete saved run?</h2>
        <p>This permanently removes “{pendingDelete?.label}” from saved runs.</p>
        <div className="br-row">
          <button className="btn" onClick={() => deleteDialog.current?.close()}>Cancel</button>
          <button className="btn" onClick={() => {
            if (!pendingDelete) return;
            const { id } = pendingDelete;
            deleteDialog.current?.close();
            void api.benchDelete(id).then(() => {
              setDeleteRunError(null);
              setHistory(h => h.filter(item => item.id !== id));
              if (viewId === id) setViewId(null);
              if (cmpId === id) setCmpId(null);
            }).catch(error => setDeleteRunError(`Run ${id} was not deleted: ${String(error)}`));
          }}>Delete permanently</button>
        </div>
      </dialog>
      {runsOpen && <aside id="saved-runs-drawer" className="br-runs-drawer glass strong" aria-label="Saved benchmark runs">
        <div className="br-runs-drawer-head">
          <div><b>Saved runs</b><span className="dim">{history.length} loaded</span></div>
          {deleteRunError && <p className="danger-text" role="alert">{deleteRunError}</p>}
          <button className="btn" onClick={() => setRunsOpen(false)} aria-label="Close saved runs">Close</button>
        </div>
        <label className="br-runs-search">Filter runs
          <input className="be-in" type="search" value={runsFilter} onChange={(event) => setRunsFilter(event.target.value)} placeholder="Name, drive, status…" />
        </label>
        {historyError && <div role="alert">Could not read saved runs. {historyError}</div>}
        {loadOlder && <button type="button" className="btn ghost" onClick={() => void loadOlder()}>Load older runs</button>}
        {history.some(isEmptyRun) && <label className="br-runs-search"><input type="checkbox" checked={showEmptyRuns} onChange={(event) => setShowEmptyRuns(event.target.checked)} /> Show refused and empty runs</label>}
        {!history.length ? <div className="dim br-runs-empty">No saved runs yet. A run is saved when it finishes.</div>
          : !filteredHistory.length ? <div className="dim br-runs-empty">No runs match “{runsFilter}”.</div>
          : <div className="br-runs">
            {filteredHistory.map((r) => (
              <div key={r.id} className={`br-run-card cat-card cat-${categoryForRun(r).id}${viewId === r.id ? " on" : ""}${cmpId === r.id ? " cmp" : ""}`}>
                <button className="br-run-main" onClick={() => { setViewId(r.id); setSelTest(0); setBenchSection("results"); setRunsOpen(false); }} title="Show this run">
                  <CategoryChip id={categoryForRun(r).id} />
                  <b>{r.label}</b>
                  <span className="dim">{r.drive} · {new Date(r.when).toLocaleString()} · {r.status ?? "completed"} · {r.results.length} tests · {fmtBytes(r.size_mb * MB)} file</span>
                </button>
                <div className="br-run-actions">
                  <button className="btn" disabled={viewId === r.id || typeof viewId !== "number"} onClick={() => setCmpId(cmpId === r.id ? null : r.id)} title="Draw this run on the same charts">{cmpId === r.id ? "Comparing" : "Compare"}</button>
                  <button className="btn" onClick={() => setPendingDelete({ id: r.id, label: r.label })} aria-label={`Delete ${r.label}`}>Delete</button>
                </div>
              </div>
            ))}
          </div>}
      </aside>}
      {startReview && createPortal(<div className="axc-modal" onClick={() => setStartReview(null)}>
        <div
          className="axc-modal-in glass strong"
          role="alertdialog"
          aria-modal="true"
          aria-labelledby="bench-review-title"
          onClick={(event) => event.stopPropagation()}
          onKeyDown={(event) => {
            if (event.key !== "Escape") return;
            event.preventDefault();
            event.stopPropagation();
            setStartReview(null);
          }}
        >
          <h2 id="bench-review-title">Confirm benchmark</h2>
          <p>Target: <strong>{rawTarget ? diskName(rawTarget.disk_number) : target}</strong></p>
          <p>Profile: <strong>{profile.name}</strong> · {chosen.length} tests · {profile.pts ? "at least" : "estimated"} {fmtTime(estimate)}{profile.pts ? " (lower bound; the editor shows the drive's estimate)" : ""}</p>
          {!rawTarget && extraDrives.length > 0 && <div><p>Additional targets ({parallel ? "parallel" : "sequential"}):</p><ul>{extraDrives.map((d) => { const p = perDriveMode ? driveProfiles[normDrive(d)] ?? profile : profile; const steps = p.rows.map((r) => r.step_kind && r.step_kind !== "workload" ? `${r.name || r.step_kind} (${r.step_kind})` : `${r.name || "Workload"} (${r.read}% read)`).join(", "); return <li key={d}>{d}: {p.name} · {p.size_mb} MiB file · {steps || "no steps"}</li>; })}</ul></div>}
          <p>{fixtureTarget ? "Fixture mode runs a synthetic mock job only. It does not write to the target or measure SSD performance." : rawTarget ? "This uses the raw-drive workflow and its existing safeguards." : `MapIO prepares a ${profile.size_mb} MiB test file on the selected target. Preparation and write workloads write data.`}</p>
          {(startReview.profileRevision !== profileRevision || startReview.target !== target || startReview.rawSignature !== rawSignature || (startReview.driveSig ?? "") !== driveSig) && <p className="danger-text" role="alert">The target or profile changed. Close this review and start again.</p>}
          <CellStart start={(id)=>{groupIdentity.current=id;void start();}}
            blocked={!canStart || startReview.profileRevision !== profileRevision || startReview.targetRevision !== targetRevision || startReview.target !== target || startReview.rawSignature !== rawSignature || (startReview.driveSig ?? "") !== driveSig}
            plan={!fixtureTarget && !rawTarget && !pendingReviewerStage && !comparisonPlanRef.current && !extraDrives.length ? groupPlan(profile, selectedEngine) : ""}>
            <div className="br-row"><button className="btn" onClick={() => setStartReview(null)}>Cancel</button><button className="btn primary" onClick={start} disabled={!canStart || startReview.profileRevision !== profileRevision || startReview.targetRevision !== targetRevision || startReview.target !== target || startReview.rawSignature !== rawSignature || (startReview.driveSig ?? "") !== driveSig}>Confirm and start</button></div>
          </CellStart>
        </div>
      </div>, document.body)}
      {!profileValid && <div className="notice" role="alert">This profile contains invalid or unsupported settings. Correct them before starting a test.</div>}
      <BenchSetupWizard
        drive={drive}
        drives={drives}
        onSelectDrive={(d) => setBenchDrive(d)}
        extraDrives={extraDrives}
        onExtraDrives={setExtraDrives}
        perDriveMode={perDriveMode}
        onPerDriveMode={setPerDriveMode}
        driveProfiles={driveProfiles}
        configDrive={editDrive}
        onConfigDrive={selectConfigDrive}
        onCopyFromPrimary={copyPrimaryToEdited}
        onCopyToAll={copyEditedToAll}
        parallel={parallel}
        onParallel={setParallel}
        rawTarget={rawTarget}
        onRawTarget={setRawTarget}
        onConfirmReset={() => setRawConfirm(initialPurgeConfirm)}
        rawLock={rawLock}
        rawIdentity={rawIdent}
        profile={editedProfile}
        onProfile={setEditedProfile}
        label={label}
        onLabel={setLabel}
        unit={unit}
        onUnit={(next) => {
          setUnit(next);
          try { localStorage.setItem("mapio.unit", next); } catch { /* storage unavailable */ }
        }}
        engineStatuses={engineStatuses}
        selectedEngine={selectedEngine}
        onSelectEngine={setIoEngine}
        toolPaths={toolPaths}
        onToolPaths={setToolPaths}
        keepTracking={keepTracking}
        onKeepTracking={setKeepTracking}
        driveTelemetry={driveTelemetry}
        onDriveTelemetry={setDriveTelemetry}
        running={running}
        canStart={canStart}
        stopRequested={stopRequested}
        onReviewStart={() => {
          reviewReturnFocusRef.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
          setStartReview({ profileRevision, targetRevision, target, rawSignature, driveSig });
        }}
        onStop={() => { setStopRequested(true); api.benchStop().catch(() => setStopRequested(false)); }}
        traceBlock={traceBlock}
        section={benchSection}
        onSection={setBenchSection}
      >
        {((profile as { id?: string }).id === "cache-probe" || profile.name.startsWith("Drive cache & recovery")) && (
          <div className="br-err" style={{ marginBottom: "var(--sp-2)", display: "flex", flexDirection: "column", gap: "var(--sp-2)" }}>
            <span>
              Cache &amp; recovery testing now runs in Drive profile (whole-drive 1 MiB sequential fills, then 30 s / 1 min / 5 min / 30 min idle + bursts sized by the drive).
            </span>
            <button type="button" className="btn" onClick={() => window.dispatchEvent(new CustomEvent("mapio-bench-profile"))}>
              Open Drive profile
            </button>
          </div>
        )}
        {rawVerifyFill && (
          <div className="br-err" style={{ marginBottom: "var(--sp-2)" }}>
            Verify is on: before the tests, MapIO overwrites the whole test range of this disk with stamped data so it can check every read. This is a write run even if every row only reads.
          </div>
        )}
        {rawWrites && rawTarget && (
          <div className="dim" style={{ marginBottom: "var(--sp-2)" }}>
            Raw writes are refused while any volume on this PC cannot be matched to a disk (for example a RAM disk or a mounted image), because MapIO then cannot prove that volume is not on the target. Unmount it, or run read-only tests.
          </div>
        )}
        {baseline && baseline.profile.name === profile.name && (
          <div className="wl-banner" style={{ marginBottom: "var(--sp-3)" }}>
            <div className="wl-banner-info">
              <b>Captured workload: {baseline.name}</b>
              <span className="mono dim small">
                Captured from: {baseline.sourceDrive === "ALL" ? "All drives" : baseline.sourceDrive} · {baseline.durationS}s · ↓{fmtBytes(baseline.totalRead)} ↑{fmtBytes(baseline.totalWrite)} · avg {fmtRate(baseline.avgBps)} (peak {fmtRate(baseline.peakBps)}) · QD {baseline.avgQd.toFixed(1)} · {Math.round(baseline.avgSeqPct)}% seq
              </span>
            </div>
            <button className="btn end-mini" onClick={() => setBaseline(null)} aria-label="Dismiss baseline info">
              <CloseIcon />
            </button>
          </div>
        )}
        <BenchEditor profile={editedProfile} onChange={(next) => { setEditedProfile(next); setPendingReviewerStage(null); }} drive={editDriveRaw} disabled={running} engineAdvancedEnabled={!/fio|diskspd|iometer|elbencho/i.test(selectedEngine)} capacityBytes={editCapacity} rates={editRates} />
        {droppedKnobs(profile).length > 0 && (
          <div className="dim br-warn" role="note">
            Not applied in this run:
            <ul>{droppedKnobs(profile).map((t, i) => <li key={i}>{t}</li>)}</ul>
          </div>
        )}
        <div className="dim br-warn">
          {fixtureTarget ? "Fixture mode emits synthetic zero-valued progress only. It does not access storage, measure performance, or test SSD endurance." : <>{rawTarget ? "Runs against the selected raw target." : <>Writes a temporary {fmtBytes(sizeMb * MB)} file in a new folder on <span className="mono">{drive || "the selected target"}</span> and deletes it afterwards.</>} A CPU quiet check runs first; a failure is recorded on the run and the run goes on unless Refuse when not quiet is on. Disk activity is checked when counters are available. Close heavy programs first. Write tests use SSD endurance.</>}
        </div>
      </BenchSetupWizard>
      <div className="bench-sec" hidden={benchSection !== "reviewer"}>
        {extraDrives.length > 0 && <div className="notice warn" role="note" style={{ marginTop: "var(--sp-3)" }}>
          Reviewer workflow stages run against one target at a time. Remove extra selected drives before starting a reviewer stage.
        </div>}
        <ReviewerWorkflowPanel
          workflows={REVIEWER_WORKFLOWS}
          selectedId={reviewerWorkflowId}
          onSelect={(id) => { setReviewerWorkflowId(id); setReviewerAttemptHydratedFor(null); setReviewerEvidence({}); setPendingReviewerStage(null); setReviewerRunError(null); }}
          onLoadStage={(nextProfile, stage) => {
            const workflow = REVIEWER_WORKFLOWS.find((item) => item.id === reviewerWorkflowId);
            if (!workflow || !reviewerIdentityCheck.identity) { setReviewerRunError(`Cannot load a reviewer stage: ${reviewerIdentityCheck.reason ?? "stable device identity is unavailable"}`); return; }
            if (reviewerAttemptHydratedFor !== workflow.id) { setReviewerRunError("Cannot load a reviewer stage until the saved attempt has been hydrated."); return; }
            void (async () => {
              const attempt = reviewerAttemptRef.current;
              if (attempt?.workflowId === workflow.id && attempt.stageAttempts.some((saved) => saved.status === "imported")) {
                try {
                  const runs = await loadImportedEvidence();
                  setReviewerImportedRuns(runs);
                  setReviewerImportsError(null);
                  const blockers = reviewerImportLinkBlockers(attempt, runs, workflow.stages);
                  if (blockers.length) {
                    const reason = blockers.map((blocker) => blocker.message).join(" ");
                    if (attempt.status === "completed" && reviewerStoreRef.current) {
                      const blocked = await markReviewerAttemptBlocked(reviewerStoreRef.current, attempt, reason);
                      reviewerAttemptRef.current = blocked;
                      setReviewerAttempt(blocked);
                    }
                    setReviewerRunError(`Cannot load a later workflow stage: ${reason}`);
                    return;
                  }
                } catch (error) {
                  setReviewerImportsError(String(error));
                  setReviewerRunError(`Cannot load a later workflow stage until linked imports are verified: ${String(error)}`);
                  return;
                }
              }
              setProfile(nextProfile); setLabel(`${stage.name} · ${drive || "target"}`); setReviewerRunError(null);
              setPendingReviewerStage({ workflowId: workflow.id, workflowVersion: workflow.version, stageId: stage.id, targetIdentity: reviewerIdentityCheck.identity!.identity });
            })();
          }}
          targetIdentity={reviewerTargetIdentity}
          targetLocator={rawTarget ? diskName(rawTarget.disk_number) : drive}
          identityReady={!!reviewerIdentityCheck.identity}
          identityMessage={reviewerIdentityCheck.reason ?? "Stable device identity is ready."}
          onNewAttempt={() => { void startNewReviewerAttempt(); }}
          hydrated={reviewerAttemptHydratedFor === reviewerWorkflowId}
          pilotRuns={history}
          importedRuns={reviewerImportedRuns}
          importsLoading={reviewerImportsLoading}
          importsError={reviewerImportsError}
          onAttachImport={(stage, run, evidence) => { void attachReviewerImport(stage, run, evidence); }}
          onSkipOptional={(stage) => { void skipReviewerOptionalStage(stage); }}
          onPersistQosLadder={(value) => { try { localStorage.setItem("mapio.reviewer.qos.ladder.v1", value); } catch { setReviewerStorageError(true); } }}
          freeSpaceBytes={rawTarget ? null : targetInfo?.free ?? null}
          ioEngine={selectedEngine || "Default engine"}
          attempt={activeAttempt}
          storageError={reviewerStorageError || !reviewerStoreReady}
          runError={reviewerRunError}
          onMarkStage={(stageId, evidenceKey, evidenceValue) => {
            setReviewerRunError(null);
            const workflow = REVIEWER_WORKFLOWS.find((item) => item.id === reviewerWorkflowId);
            const store = reviewerStoreRef.current;
            if (!workflow || !store || !reviewerStoreReady) { setReviewerStorageError(true); return; }
            void (async () => {
              let prior = reviewerAttemptRef.current;
              if (!reviewerIdentityCheck.identity) throw new Error(reviewerIdentityCheck.reason ?? "Stable device identity is unavailable.");
              if (!prior || prior.workflowId !== workflow.id || requiresNewReviewerAttempt(prior, reviewerIdentityCheck.identity.identity, evidenceKey, evidenceValue)) prior = createReviewerAttempt({ id: `${workflow.id}:${crypto.randomUUID()}`, workflowId: workflow.id, workflowVersion: workflow.version, targetIdentity: reviewerIdentityCheck.identity.identity, evidence: { [evidenceKey]: evidenceValue } });
              else prior = { ...prior, evidence: { ...prior.evidence, [evidenceKey]: evidenceValue } };
              await persistReviewerAttempt(prior);
              const now = Date.now();
              const next = await commitReviewerStage(store, prior, { stageId, status: "completed", startedAt: now, finishedAt: now, result: { kind: "operator_evidence", key: evidenceKey, value: evidenceValue }, actualWritesBytes: 0 });
              await persistReviewerAttempt(next);
            })().catch(() => setReviewerStorageError(true));
          }}
          onResumeStage={(stage) => {
            if (!activeReviewerWorkflow || !reviewerIdentityCheck.identity) return;
            if (stage.action === "import") {
              if (reviewerAttemptRef.current?.stageAttempts.some((saved) => saved.status === "imported")) {
                void loadImportedEvidence().then((runs) => {
                  setReviewerImportedRuns(runs);
                  setReviewerImportsError(null);
                  setReviewerImportsLoading(false);
                  const blockers = reviewerImportLinkBlockers(reviewerAttemptRef.current, runs, activeReviewerWorkflow.stages);
                  if (blockers.length) { setReviewerRunError(blockers.map((blocker) => blocker.message).join(" ")); return; }
                  document.getElementById(`reviewer-stage-${stage.id}`)?.scrollIntoView({ behavior: "smooth", block: "center" });
                  setReviewerRunError(`Next stage: attach existing imported evidence for ${stage.name}.`);
                }).catch((error) => { setReviewerImportsLoading(false); setReviewerImportsError(String(error)); setReviewerRunError(`Could not revalidate linked imported evidence: ${String(error)}`); });
              } else {
                document.getElementById(`reviewer-stage-${stage.id}`)?.scrollIntoView({ behavior: "smooth", block: "center" });
                setReviewerRunError(`Next stage: attach existing imported evidence for ${stage.name}.`);
              }
              return;
            }
            if (!stage.profile) return;
            setProfile(stage.profile);
            setLabel(`${stage.name} · ${drive || "target"}`);
            setPendingReviewerStage({ workflowId: activeReviewerWorkflow.id, workflowVersion: activeReviewerWorkflow.version, stageId: stage.id, targetIdentity: reviewerIdentityCheck.identity.identity });
          }}
          evidenceValues={reviewerEvidence}
          onEvidenceChange={(key, value) => setReviewerEvidence((current) => ({ ...current, [key]: value }))}
          resumeBlockers={allResumeBlockers}
          resumeStageId={resumeValidation?.nextStageId ?? null}
          loadedStageId={pendingReviewerStage?.workflowId === reviewerWorkflowId ? pendingReviewerStage.stageId : null}
          disabled={running || extraDrives.length > 0 || !reviewerStoreReady || reviewerAttemptHydratedFor !== reviewerWorkflowId || !reviewerIdentityCheck.identity}
        />
      </div>
      <div className="bench-sec" hidden={benchSection !== "compare"}>
        <section id="bench-comparison" className="dk-box" aria-label="Repeatable A/B comparison" style={{ margin: "var(--sp-3) 0", padding: "var(--sp-3)" }}>
          <div className="dk-sub">Repeatable A/B comparison</div>
          <p className="dim small">Capture two arms, choose an interleaved order, then load and run each stage through the normal review and start checks. The plan is saved in this browser.</p>
          <div className="br-row" style={{ display: "flex", gap: "var(--sp-2)", flexWrap: "wrap", alignItems: "center" }}>
            {(["A", "B"] as const).map((id) => <button key={id} className="btn" disabled={running || !!comparisonPlan} onClick={() => setComparisonArms((current) => ({ ...current, [id]: { profile: structuredClone(profile), engine: selectedEngine, toolPaths: { ...toolPaths }, tracking: keepTracking, telemetry: driveTelemetry } }))}>Capture arm {id}{comparisonArms[id] ? " ✓" : ""}</button>)}
            <label>Order <select className="be-in" disabled={!!comparisonPlan} value={comparisonOrder} onChange={(event) => setComparisonOrder(event.target.value as ComparisonOrder)}><option value="AB">A / B</option><option value="ABA">A / B / A</option><option value="ABBA">A / B / B / A</option></select></label>
            <button className="btn primary" disabled={running || !!comparisonPlan || !comparisonArms.A || !comparisonArms.B || !drive || !selectedEngine || extraDrives.length > 0} onClick={() => {
              const a = comparisonArms.A!, b = comparisonArms.B!;
              const plan = makeComparisonPlan(rawTarget ? diskName(rawTarget.disk_number) : drive, { id: "A", ...a }, { id: "B", ...b }, comparisonOrder);
              comparisonPendingRef.current = null;
              comparisonPlanRef.current = plan;
              setComparisonPlan(plan);
              setReviewerRunError(null);
            }}>Create comparison</button>
            {comparisonPlan && <button className="btn" disabled={running} onClick={() => { comparisonPendingRef.current = null; comparisonPlanRef.current = null; setComparisonPlan(null); }}>Clear plan</button>}
          </div>
          {comparisonPlan && <div className="notice" role="status" style={{ marginTop: "var(--sp-3)" }}>
            {comparisonPlan.nextIndex >= comparisonPlan.order.length ? <><b>Comparison complete.</b> {comparisonPlan.records.map((record) => `${record.stage} #${record.runId}`).join(" · ")}</> : <>
              <b>Next: {comparisonPlan.order[comparisonPlan.nextIndex]}</b> · {comparisonPlan.nextIndex + 1} of {comparisonPlan.order.length} · {comparisonPlan.records.length} recorded
              <button className="btn" disabled={running || comparisonPlan.target !== (rawTarget ? diskName(rawTarget.disk_number) : drive)} style={{ marginLeft: "var(--sp-2)" }} onClick={() => {
                const nextPlan = comparisonPlan;
                const stage = nextPlan.order[nextPlan.nextIndex];
                const arm = nextPlan.arms[stage];
                const nextLabel = comparisonLabel(nextPlan);
                setProfile(structuredClone(arm.profile)); setIoEngine(arm.engine); setToolPaths({ ...arm.toolPaths }); setKeepTracking(!!arm.tracking); setDriveTelemetry(!!arm.telemetry); setLabel(nextLabel); setPendingReviewerStage(null);
                setReviewerRunError(`Loaded arm ${stage}. Review the preflight and confirm to run this comparison stage.`);
              }}>Load next arm</button>
            </>}
            {comparisonPlan.blocker && <div className="danger-text" role="alert">Stage retained without advancing: {comparisonPlan.blocker} Load the arm again and retry after correcting the issue.</div>}
          </div>}
        </section>
      </div>

      <div className="bench-sec" hidden={benchSection !== "setup"}>
      {members && groupCount > 0 && <GroupLive members={members} count={groupCount} />}
      <BenchProgressHub
        live={live}
        profile={editedProfile}
        onProfileChange={setEditedProfile}
        running={running}
        spd={spd}
        readColor={read}
        writeColor={write}
      />
      {live && liveTelemetry.length > 0 && <LiveTelemetry samples={liveTelemetry} />}
      </div>

      <div className="bench-sec" hidden={benchSection !== "results"}>
        {!shown && (
          <div className="br-empty-results dim">
            No run to show yet. Start one from Setup: its charts, rows and replay appear here.
            <button className="btn" onClick={() => setRunsOpen(true)}>Open saved runs</button>
          </div>
        )}
      {shown && runWaits(shown).length > 0 && <div className="dk-box"><IdleWaits waits={runWaits(shown)} /></div>}
      <RunManifest run={shown} />
      {shown?.group && <GroupSummary shown={shown} history={history} spd={spd} />}
      {shown?.tracking_active && <div className="notice warn" role="note">Live file tracking was on during this run, so its numbers can be lower than a quiet run. Compare it only with runs made the same way.</div>}
      {shown?.drive_telemetry && (
        <div className="notice" role="note">
          Drive telemetry was on: one NVMe log read per second during every row (admin commands to the drive under test).
          {shown.telemetry_files?.length ? " Series files: " + shown.telemetry_files.join(", ") + " (in the bench-telemetry folder beside the run history)." : " No series file was written."}
        </div>
      )}
      {shown?.total_bytes_r != null && shown.total_bytes_w != null && !shown.fixture_only && (
        <div className="dk-box dk-sub">
          {shown.status ?? "completed"}{shown.error ? ` (${shown.error})` : ""}{leakNote(shown) ? ` · ${leakNote(shown)}` : ""}{runPartialNote(shown) ? ` · ${runPartialNote(shown)}` : ""}{shown.not_applied?.length ? ` · not applied: ${shown.not_applied.join(" ")}` : ""} · application I/O (completed requests, incl. ramp-up and all passes, not the drive's host-write counters): total read {(shown.total_bytes_r / 1e9).toFixed(3)} GB · total written {(shown.total_bytes_w / 1e9).toFixed(3)} GB · preparation {((shown.prepare_bytes_w ?? 0) / 1e9).toFixed(3)} GB written{shown.status && shown.status !== "completed" ? " · includes the interrupted test, which has no row" : ""}
        </div>
      )}
      {shown?.method && <div className="dk-sub">{methodRunLabel(shown.method, reviewerMethods)}</div>}
      {shown && burstStateLines(shown).length > 0 && (
        <div className="dk-box dk-sub" role="note" aria-label="Burst state">
          {burstStateLines(shown).map((l, i) => <div key={i} style={l.startsWith("  ") ? { paddingLeft: 16 } : undefined}>{i === 0 && <strong>Burst state · </strong>}{l.trim()}</div>)}
        </div>
      )}
      {shown && shown.method !== "drive-map" && skippedRows(shown).length > 0 && (
        <div className="cb-head">
          <div className="dk-sub" role="note">Not run on this volume: {skippedRows(shown).join("; ")}</div>
          <ChartExport
            title={`Skipped rows - ${shown.label}`}
            rows={() => ({
              headers: ["Drive", "Run label", "Skipped row"],
              rows: skippedRows(shown).map((row) => [shown.drive, shown.label, row]),
            })}
          />
        </div>
      )}
      {shown && results.length > 0 && (
        <>
          {shown.fixture_only || live?.fixtureOnly ? <div className="br-err" role="status">FIXTURE ONLY — synthetic zero values; no storage I/O or performance measurements.</div> : null}
          <div className="br-results-toolbar">
            <div><b>Run fingerprint</b><span className="dim"> · {shown.label} · {shown.drive} · {results.length} rows · {shown.status ?? "in progress"}{shown.fixture_only ? " · fixture only" : ""}</span></div>
            <button className="btn" aria-expanded={replayOpen} onClick={() => setReplayOpen((open) => !open)}>{replayOpen ? "Close replay" : "Replay this run"}</button>
          </div>
          <details className="br-fingerprint-details">
          <summary>Explore result fingerprints · {results.length} rows · click a card to select its charts and replay</summary>
          <div className="br-fingerprint-grid" aria-label="Run result fingerprints">
            {results.map((result, index) => {
              const rowVerdict = verdict(result.flags, result.steady);
              return <button key={`${result.name}-${index}`} className={`br-fingerprint${sel === result ? " selected" : ""}`} onClick={() => setSelTest(index)} aria-pressed={sel === result}>
                <span className="br-fp-top"><b>{result.name}</b><span className="mono">#{index + 1}</span></span>
                <span className="br-fp-track" role="img" aria-label={`${result.read_pct}% read and ${100 - result.read_pct}% write`}><i className="read" style={{ width: `${result.read_pct}%` }} /><i className="write" style={{ width: `${100 - result.read_pct}%` }} /></span>
                <span className="br-fp-values">{hasResult(result.flags) ? <><span>{fmtRate(result.mbps)}</span><span>{fmtNum(result.iops)} IOPS</span><span>p99 {fmtUs(result.p99_us)}</span></> : <span>No result: no I/O completed</span>}</span>
                <span className="br-fp-meta">{result.seq ? "SEQ" : "RND"} · {bsName(result.bs)} · QD {result.qd}×{result.threads}{result.pre ? " · precondition" : ""}</span>
                <span className={`br-fp-verdict${rowVerdict === "valid" ? " good" : " attention"}`}>{rowVerdict}{result.flags?.length ? ` · ${result.flags.length} flags` : ""}</span>
              </button>;
            })}
          </div>
          </details>
          {cmp && <CompareGateBanner gate={comparisonGate} acknowledged={comparisonAcknowledged} onAck={(value) => setCmpAck({ key: cmpKey, value })} what="chart overlay" />}
          {replayOpen && <RunReplay run={shown} results={results} selectedIndex={selTest} onSelectIndex={setSelTest} compareRun={cmpOverlay} compareResult={cmpSel} compareNotes={cmpWarn?.lines ?? []} comparePending={!cmpChecked} />}
          <EncryptionReport results={results}/>
          {sel && <ConsumerResults selected={sel} results={results}/> }
          <div className="dk-box bn-tablebox br-tablebox">
            <div className="dk-sub" style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "var(--sp-2)" }}>
              <span>
                {shown.label} · click a row for its latency spread and 100 ms trace{cmpOverlay ? ` · charts also show ${cmpOverlay.label}` : ""}
                {cmpWarn && (
                  <details className="cmp-chip">
                    <summary className={"badge " + (cmpWarn.level === "warn" ? "warn" : cmpWarn.level === "error" ? "err" : "info")}>{cmpWarn.short}</summary>
                    <ul className="small">
                      {cmpWarn.lines.map((l) => (
                        <li key={l}>{l}</li>
                      ))}
                    </ul>
                  </details>
                )}
              </span>
              <ExportMenu
                items={[
                  {
                    id: "html",
                    label: "HTML report (charts included)",
                    title: "Self-contained HTML: run summary, method and provenance, every row's numbers, and the charts on screen as PNG",
                    disabled: viewId === "live" || results.length === 0,
                    onSelect: () => exportRunHtml(shown),
                  },
                  {
                    id: "markdown",
                    label: "Markdown summary",
                    title: "Run line, method, one row per test with its basis and verdict, and the flags",
                    disabled: viewId === "live" || results.length === 0,
                    onSelect: () => exportRunMarkdown(shown),
                  },
                  {
                    id: "csv",
                    label: "Results CSV",
                    title: "Export to CSV",
                    disabled: results.length === 0,
                    onSelect: () =>
                      downloadCsv(
                    `mapio-bench-${shown.label}`,
                    ["name", "engine", "access", "block_size_bytes", "qd", "threads", "read_pct", "throughput_MBps", "iops", "p50_us", "p95_us", "p99_us", "p999_us", "p9999_us", "p99999_us", "p999999_us", "p9999999_us", "p99999999_us", "p999999999_us", "max_us", "bytes_moved", "ops", "secs", "total_read_bytes", "total_written_bytes", "oio_requested", "oio_achieved", "ds_format", "ds_decomp_path", "disk_GBps", "output_GBps", "ratio", "cpu_ms_per_gb", "time_to_load_s", "batch_lat_avg_us", "batch_lat_p50_us", "batch_lat_p99_us", "bypassio", ...CSV_VALIDITY_HEADERS, ...CSV_PROVENANCE_HEADERS, ...CSV_PRESSURE_HEADERS, "run_buffers_leaked"],
                    results.map((r) => [
                      r.name,
                      r.engine ?? "win32",
                      r.seq ? "sequential" : "random",
                      r.bs,
                      r.qd,
                      r.threads,
                      r.read_pct,
                      hasResult(r.flags) ? (r.mbps / 1e6).toFixed(2) : "",
                      hasResult(r.flags) ? r.iops.toFixed(1) : "",
                      csvUs(r.p50_us),
                      csvUs(r.p95_us),
                      csvUs(r.p99_us),
                      csvUs(r.p999_us),
                      csvUs(r.p9999_us),
                      csvUs(r.p99999_us),
                      csvUs(r.p999999_us),
                      csvUs(r.p9999999_us),
                      csvUs(r.p99999999_us),
                      csvUs(r.p999999999_us),
                      csvUs(r.max_us),
                      r.bytes_r + r.bytes_w,
                      r.ops_r + r.ops_w,
                      r.secs.toFixed(2),
                      r.traffic_r ?? "",
                      r.traffic_w ?? "",
                      oioPair(r).requested,
                      oioPair(r).achieved?.toFixed(1) ?? "",
                      r.ds_format ?? "",
                      r.ds_decomp_path ?? "",
                      r.disk_mb_s != null ? (r.disk_mb_s / 1000).toFixed(3) : "",
                      r.output_mb_s != null ? (r.output_mb_s / 1000).toFixed(3) : "",
                      r.ratio != null ? r.ratio.toFixed(4) : "",
                      r.cpu_ms_per_gb != null ? r.cpu_ms_per_gb.toFixed(1) : "",
                      r.time_to_load_s != null ? r.time_to_load_s.toFixed(3) : "",
                      r.batch_lat_avg_us != null ? r.batch_lat_avg_us.toFixed(1) : "",
                      r.batch_lat_p50_us != null ? r.batch_lat_p50_us.toFixed(1) : "",
                      r.batch_lat_p99_us != null ? r.batch_lat_p99_us.toFixed(1) : "",
                      r.bypassio ?? "",
                      ...csvValidityCells(r),
                      ...csvProvenanceCells(r),
                      ...csvPressureCells(r),
                      shown.buffers_leaked ? "yes" : "no",
                    ]),
                  )
                  },
                  {
                    id: "passes",
                    label: "Passes CSV",
                    title: "Every pass of every test (warm-up marked) with its series length",
                    disabled: viewId === "live" || !passRows(shown).length,
                    onSelect: () => downloadCsv(`mapio-bench-passes-${shown.label}`, PASS_CSV_HEADERS, passRows(shown)),
                  },
                  {
                    id: "series",
                    label: "Per-second rows CSV",
                    title: "Every series point of every pass (the run's own series cadence), when the run recorded series",
                    disabled: viewId === "live" || !hasSeries(shown),
                    onSelect: () => exportRunSeries(shown, api),
                  },
                  {
                    id: "json-redacted",
                    label: "Redacted run JSON",
                    title: "A copy to share: without user names, folder and file paths, drive letters, serial numbers and process names. All numbers, the drive model, the firmware and the name you gave the run stay",
                    disabled: viewId === "live",
                    onSelect: () => saveFile(`mapio-run-${shown.id}-redacted`, runToRedactedJson(shown), "application/json").then(() => undefined),
                  },
                  {
                    id: "json",
                    label: "Full run JSON",
                    title: "The whole saved run as JSON: includes local paths, your user name and drive serial numbers (to share a run, use the redacted one)",
                    disabled: viewId === "live",
                    onSelect: () => saveFile(`mapio-run-${shown.id}`, runToJson(shown), "application/json").then(() => undefined),
                  },
                ]}
              />
              <button className={"btn" + (charts3d ? " on" : "")} title="3D charts of this run: latency ridges per test, and CPU vs IOPS vs p99" disabled={results.length === 0} onClick={() => setCharts3d((v) => !v)}>
                3D charts
              </button>
            </div>
            {charts3d && results.length > 0 && (
              <Suspense fallback={<div className="dk-sub">Loading 3D charts...</div>}>
                <ResultCharts results={results} runLabel={`${shown.label} (${shown.drive})`} selectedIndex={selTest} onSelectIndex={setSelTest} />
              </Suspense>
            )}
            {shown.total_bytes_r != null ? null : <div className="dk-sub">{viewId === "live" ? "Total traffic is available when the run completes." : "Total traffic unavailable for this older run."}</div>}
            <table className="bn-table">
              <thead>
                <tr>
                  <th className="l">Test</th>
                  <th>block</th>
                  <th>queue × threads</th>
                  <th title="Outstanding I/Os: requested (queue × threads) / outstanding as seen by MapIO (Little's law: time requests were in flight in the measured window ÷ its length). This is the app's own view, not a reading of the drive's queue. – = not judged: older run, per-entry stamping, flush (sync) test or split-bytes test (qd_not_evaluated).">OIOs</th>
                  <th>speed</th>
                  <th>IOPS</th>
                  <th>avg</th>
                  <th>p50</th>
                  <th>p95</th>
                  <th>p99</th>
                  <th>p99.9</th>
                  <th>p99.99</th>
                  <th>p99.999</th>
                  <th>p99.9999</th>
                  <th>p99.99999</th>
                  <th>p99.999999</th>
                  <th>p99.9999999</th>
                  <th>max</th>
                  <th>requests</th>
                  <th>read GB</th>
                  <th>written GB</th>
                </tr>
              </thead>
              <tbody>
                {results.map((r, i) => (
                  <tr tabIndex={0} onKeyDown={activateRowOnKey} key={r.name + i} className={"br-tr" + (sel === r ? " sel" : "")} onClick={() => setSelTest(i)}>
                    <td className="l">
                      <b className={r.read_pct >= 50 ? "read" : "write"}>{r.name}</b>
                      {(() => {
                        const v = verdict(r.flags, r.steady);
                        const lvl = badgeLevel(v);
                        return lvl === "ok" ? null : (
                          <span className={"badge " + (lvl === "err" ? "err" : lvl === "warn" ? "warn" : "info")} title={flagLines(r.flags).join("\n") || v} style={{ marginLeft: "var(--sp-2)" }}>
                            {v}
                          </span>
                        );
                      })()}
                      {r.phases && r.phases.shape !== "steady" && r.phases.shape !== "unknown" && r.phases.notes.length > 0 && (
                        <small title={r.phases.phases.map((p) => `${p.start_s.toFixed(1)}-${p.end_s.toFixed(1)} s: ${p.kind} ${spd(p.mbps)}`).join("\n")}>
                          {r.phases.notes.join(" ")}
                        </small>
                      )}
                      {r.temp_c_end != null && <small>drive {r.temp_c_start != null ? `${Math.round(r.temp_c_start)} → ` : ""}{Math.round(r.temp_c_end)} °C</small>}
                      {r.pre && <small>precondition</small>}
                      {r.delay_s != null && <small>after {r.delay_s}s idle</small>}
                      {r.flush && <small>sync flush</small>}
                      {r.slowest_worker_s != null && (
                        <small>
                          slowest worker: {r.slowest_worker_s.toFixed(2)}s{r.slowest_worker_mbps ? ` (${spd(r.slowest_worker_mbps)})` : ""}
                        </small>
                      )}
                      {r.retested && r.slowest_pct != null && <small>re-run: first try had a stall (slowest second {Math.round(r.slowest_pct)}% of average)</small>}
                      {r.steady != null && <small>{r.steady ? `settled after ${fmtTime(r.steady_at_s)}` : "did not settle"}</small>}
                      {(r.steady_whole_mbps != null || r.passes > 1) && <small>Speed / IOPS: {headlineBasis(r)} · latency, percentiles, trace: {latencySource(r)}{latencyStampLabel(r.lat_stamp) ? ` (${latencyStampLabel(r.lat_stamp)})` : ""}</small>}
                      {r.steady_whole_mbps == null && r.passes <= 1 && latencyStampLabel(r.lat_stamp) && <small>Latency: {latencyStampLabel(r.lat_stamp)}</small>}
                      {spreadLine(r) && <small>Passes: {spreadLine(r)}</small>}
                      {thermalLine(r) && <small>{thermalLine(r)}</small>}
                      {(r.thermal_end?.link ?? r.thermal_start?.link) && <small>link {r.thermal_end?.link ?? r.thermal_start?.link}</small>}
                      {r.telemetry && <DriveTelemetry t={r.telemetry} />}
                      {changeLines(r).map((l) => (
                        <small key={l}>{l}</small>
                      ))}
                      {r.passthrough_issue?.note && <small className="br-warn">{r.passthrough_issue.note}</small>}
                      {(r.too_few_ios?.length ?? 0) > 0 && <small>{ioCountLine(r)}</small>}
                      {r.submit_lat_avg_us != null && (
                        <small>
                          Intended-time latency · submit avg {fmtUs(r.submit_lat_avg_us)}
                          {r.submit_p99_us != null ? ` · p99 ${fmtUs(r.submit_p99_us)}` : ""}
                        </small>
                      )}
                      {r.engine === "dstorage" && (
                        <small>
                          DirectStorage 1.4 ({r.ds_format ?? "uncompressed"} · Path: {r.ds_decomp_path ?? "NONE"})
                          {r.time_to_load_s != null ? " · Time-to-Load " + r.time_to_load_s.toFixed(2) + " s" : ""}
                          {r.disk_mb_s != null && r.output_mb_s != null ? " · Disk " + (r.disk_mb_s / 1000).toFixed(2) + " GB/s · Output " + (r.output_mb_s / 1000).toFixed(2) + " GB/s" : ""}
                          {r.ratio != null ? " · Ratio " + r.ratio.toFixed(3) + "×" : ""}
                          {r.cpu_ms_per_gb != null ? " · CPU " + r.cpu_ms_per_gb.toFixed(1) + " ms/GB" : ""}
                          {r.staging_mb != null ? " · staging " + r.staging_mb + " MiB" : ""}
                          {r.vram_ring_mb != null ? " · VRAM ring " + r.vram_ring_mb + " MiB" : ""}
                          {(r.batch_lat_avg_us != null || r.batch_lat_p50_us != null || r.batch_lat_p99_us != null) ? " · Per-batch lat avg " + (r.batch_lat_avg_us != null ? fmtUs(r.batch_lat_avg_us) : "–") + " / p50 " + (r.batch_lat_p50_us != null ? fmtUs(r.batch_lat_p50_us) : "–") + " / p99 " + (r.batch_lat_p99_us != null ? fmtUs(r.batch_lat_p99_us) : "–") + " (separate from Win32 per-I/O)" : ""}
                          {r.bypassio ? " · BypassIO: " + r.bypassio : ""}
                          {" · same request size, same submitted backlog (not QD-equivalent)"}
                        </small>
                      )}
                      {passthroughEngineLine(r.engine) && <small>{passthroughEngineLine(r.engine)}</small>}
                      {r.slat_avg_us != null && r.clat_avg_us != null && (
                        <small>
                          slat avg {fmtUs(r.slat_avg_us)} (max {fmtUs(r.slat_max_us ?? 0)}) · clat avg {fmtUs(r.clat_avg_us)} (max {fmtUs(r.clat_max_us ?? 0)})
                        </small>
                      )}
                    </td>
                    <td className="mono">{r.ds_access_pattern === "mixed_game" ? "64K–4M" : bsName(r.bs)}</td>
                    <td className="mono">{r.engine === "dstorage" ? "B" + r.qd * Math.max(1, r.threads) : r.qd + (r.threads > 1 ? " × " + r.threads : "")}</td>
                    <td className="mono">{r.engine === "dstorage" ? "batch" : oioText(r)}</td>
                    <td className="mono" title={r.engine === "dstorage" && r.disk_mb_s != null && r.output_mb_s != null
                      ? "DirectStorage: Disk " + (r.disk_mb_s / 1000).toFixed(2) + " GB/s | Output " + (r.output_mb_s / 1000).toFixed(2) + " GB/s | Ratio " + (r.ratio ?? 1).toFixed(3) + "× | Path " + (r.ds_decomp_path ?? "NONE")
                      : r.passes > 1 ? "passes: " + r.pass_mbps.map((v) => spd(v)).join(", ") + " · headline = " + (r.headline_policy === "median" ? "median" : "fastest pass") + (r.median_mbps != null ? " · median " + spd(r.median_mbps) : "") : undefined}>
                      {r.engine === "dstorage" && r.disk_mb_s != null && r.output_mb_s != null
                        ? r.time_to_load_s != null
                          ? r.time_to_load_s.toFixed(2) + " s (" + (r.disk_mb_s / 1000).toFixed(2) + " / " + (r.output_mb_s / 1000).toFixed(2) + " GB/s)"
                          : r.ds_format && r.ds_format !== "uncompressed"
                            ? "Disk " + (r.disk_mb_s / 1000).toFixed(2) + " / Out " + (r.output_mb_s / 1000).toFixed(2) + " GB/s"
                            : spd(r.mbps)
                        : hasResult(r.flags) ? spd(r.mbps) : "No result"}
                    </td>
                    <td className="mono">{hasResult(r.flags) ? fmtNum(r.iops) : "–"}</td>
                    <td className="mono" title={r.engine === "dstorage" ? "Per-batch average latency (separate from Win32 per-I/O)" : undefined}>{r.engine === "dstorage" ? (r.batch_lat_avg_us != null ? fmtUs(r.batch_lat_avg_us) : "–") : fmtUs(r.lat_avg_us)}</td>
                    <td className="mono" title={r.engine === "dstorage" ? "Per-batch p50 latency" : undefined}>{r.engine === "dstorage" ? (r.batch_lat_p50_us != null ? fmtUs(r.batch_lat_p50_us) : "–") : tail(r.p50_us, r, 0.5)}</td>
                    <td className="mono">{r.engine === "dstorage" ? "–" : tail(r.p95_us, r, 0.95)}</td>
                    <td className="mono" title={r.engine === "dstorage" ? "Per-batch p99 latency" : undefined}>{r.engine === "dstorage" ? (r.batch_lat_p99_us != null ? fmtUs(r.batch_lat_p99_us) : "–") : tail(r.p99_us, r, 0.99)}</td>
                    <td className="mono">{r.engine === "dstorage" ? "–" : tail(r.p999_us, r, 0.999)}</td>
                    <td className="mono">{r.engine === "dstorage" ? "–" : tail(r.p9999_us, r, 0.9999)}</td>
                    <td className="mono">{r.engine === "dstorage" ? "–" : tail(r.p99999_us, r, 0.99999)}</td>
                    <td className="mono">{r.engine === "dstorage" ? "–" : tail(r.p999999_us, r, 0.999999)}</td>
                    <td className="mono">{r.engine === "dstorage" ? "–" : tail(r.p9999999_us, r, 0.9999999)}</td>
                    <td className="mono">{r.engine === "dstorage" ? "–" : tail(r.p99999999_us, r, 0.99999999)}</td>
                    <td className="mono">{r.engine === "dstorage" ? "–" : tail(r.p999999999_us, r, 0.999999999)}</td>
                    <td className="mono" title={r.engine === "dstorage" ? "Per-batch max latency" : undefined}>{r.engine === "dstorage" ? (r.batch_lat_max_us != null ? fmtUs(r.batch_lat_max_us) : "–") : hasResult(r.flags) ? fmtUs(r.max_us) : "–"}</td>
                    <td className="mono">{fmtCount(r.ops_r + r.ops_w)}</td>
                    <td className="mono">{trafficGb(r.traffic_r, r)}</td>
                    <td className="mono">{trafficGb(r.traffic_w, r)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>

          <div className="dk-grid br-charts">
            {sweeps.blockGrp && (
              <section className="dk-box">
                <div className="cb-head">
                  <div className="dk-sub">
                    Speed vs block size · {sweeps.blockGrp.seq ? "sequential" : "random"}, Q{sweeps.blockGrp.qd}
                    {sweeps.blockGrp.threads > 1 ? ` T${sweeps.blockGrp.threads}` : ""}
                  </div>
                  <ChartExport
                    title={`Speed vs block size - ${shown.label}`}
                    rows={() =>
                      scatterDotRows(
                        "Block size (B)",
                        "Throughput (B/s)",
                        both(isBlock, (r) => r.bs, (r) => r.mbps),
                        `${shown.label} (${shown.drive})`,
                      )
                    }
                  />
                </div>
                <ScatterChart
                  title="Speed vs block size"
                  sub={`${sweeps.blockGrp.seq ? "sequential" : "random"}, Q${sweeps.blockGrp.qd}${sweeps.blockGrp.threads > 1 ? ` T${sweeps.blockGrp.threads}` : ""}`}
                  connect
                  height={170}
                  xlog
                  dots={both(isBlock, (r) => r.bs, (r) => r.mbps)}
                  xfmt={(v) => bsName(v)}
                  yfmt={spd}
                  xTitle="block size"
                  yTitle="speed"
                />
              </section>
            )}
            {sweeps.qdGrp && (
              <>
                <section className="dk-box">
                  <div className="cb-head">
                    <div className="dk-sub">
                      IOPS vs queue depth · {sweeps.qdGrp.seq ? "sequential" : "random"} {bsName(sweeps.qdGrp.bs)}
                    </div>
                    <ChartExport
                      title={`IOPS vs queue depth - ${shown.label}`}
                      rows={() =>
                        scatterDotRows(
                          "Effective queue depth (Q x T)",
                          "IOPS",
                          both(isQd, (r) => r.qd * Math.max(1, r.threads), (r) => r.iops),
                          `${shown.label} (${shown.drive})`,
                        )
                      }
                    />
                  </div>
                  <ScatterChart
                    title="IOPS vs queue depth"
                    sub={`${sweeps.qdGrp.seq ? "sequential" : "random"} ${bsName(sweeps.qdGrp.bs)}`}
                    connect
                    height={170}
                    xlog
                    dots={both(isQd, (r) => r.qd * Math.max(1, r.threads), (r) => r.iops)}
                    xfmt={(v) => String(Math.round(v))}
                    yfmt={fmtNum}
                    xTitle="effective queue depth (Q × T)"
                    yTitle="IOPS"
                  />
                </section>
                <section className="dk-box">
                  <div className="cb-head">
                    <div className="dk-sub">Latency vs load · p99, as a share of the drive's own peak IOPS</div>
                    <ChartExport
                      title={`Latency vs load - ${shown.label}`}
                      rows={() =>
                        scatterDotRows(
                          "Load (% of own peak IOPS)",
                          "p99 latency (µs)",
                          loadCurve,
                          `${shown.label} (${shown.drive})`,
                        )
                      }
                    />
                  </div>
                  <ScatterChart
                    title="Latency vs load"
                    sub="p99, % of peak IOPS"
                    connect
                    height={170}
                    dots={loadCurve}
                    xfmt={(v) => `${Math.round(v)}%`}
                    yfmt={(v) => (v <= 0 ? "0" : fmtUs(v))}
                    xTitle="load, % of peak IOPS"
                    yTitle="p99 latency"
                  />
                </section>
              </>
            )}
            {sweeps.mixGrp && (
              <section className="dk-box">
                <div className="cb-head">
                  <div className="dk-sub">
                    IOPS vs read share · {sweeps.mixGrp.seq ? "sequential" : "random"} {bsName(sweeps.mixGrp.bs)}, Q{sweeps.mixGrp.qd}
                    {sweeps.mixGrp.threads > 1 ? ` T${sweeps.mixGrp.threads}` : ""}
                  </div>
                  <ChartExport
                    title={`IOPS vs read share - ${shown.label}`}
                    rows={() =>
                      scatterDotRows(
                        "Read share (%)",
                        "IOPS",
                        both(isMix, (r) => r.read_pct, (r) => r.iops),
                        `${shown.label} (${shown.drive})`,
                      )
                    }
                  />
                </div>
                <ScatterChart
                  title="IOPS vs read share"
                  sub={`${sweeps.mixGrp.seq ? "sequential" : "random"} ${bsName(sweeps.mixGrp.bs)}, Q${sweeps.mixGrp.qd}`}
                  connect
                  height={170}
                  dots={both(isMix, (r) => r.read_pct, (r) => r.iops)}
                  xfmt={(v) => `${Math.round(v)}%`}
                  yfmt={fmtNum}
                  xTitle="share of requests that are reads"
                  yTitle="IOPS"
                />
              </section>
            )}
            {sel && !hasResult(sel.flags) && (
              <section className="dk-box">
                <div className="dk-sub">Latency and speed · {sel.name}</div>
                <div className="dim">No result</div>
              </section>
            )}
            {sel && hasResult(sel.flags) && (
              <>
                <section className="dk-box">
                  <div className="cb-head">
                    <div className="dk-sub">
                      Latency by percentile · {sel.name} · each nine is ten times rarer
                      {cmpSel ? ` · vs ${cmp!.label}` : ""}
                    </div>
                    <ChartExport
                      title={`Latency by percentile - ${sel.name}`}
                      rows={() =>
                        scatterDotRows(
                          "Tail exceedance reciprocal (1 / (1 - q))",
                          "Latency (µs)",
                          pctCurve,
                          `${shown.label} · ${sel.name}`,
                        )
                      }
                    />
                  </div>
                  <ScatterChart
                    title={`Latency by percentile · ${sel.name}`}
                    connect
                    height={170}
                    xlog
                    dots={pctCurve}
                    xfmt={(v) => `${(100 - 100 / v).toFixed(Math.max(0, Math.round(Math.log10(v)) - 2))}%`}
                    yfmt={(v) => (v <= 0 ? "0" : fmtUs(v))}
                    xTitle="percentile (only those with 10+ requests beyond them)"
                    yTitle="latency"
                  />
                </section>
                <section className="dk-box">
                  <div className="cb-head">
                    <div className="dk-sub">
                      Latency spread · {sel.name}
                      {cmpSel ? ` · vs ${cmp!.label}` : ""}
                    </div>
                    <ChartExport
                      title={`Latency spread - ${sel.name}`}
                      rows={() => barBinRows(bars, `${shown.label} (requests)`, cmpSel ? `${cmp!.label} (requests)` : undefined)}
                    />
                  </div>
                  <BarChart
                    title={`Latency spread · ${sel.name}`}
                    height={170}
                    bars={bars}
                    yfmt={fmtNum}
                    aColor={sel.read_pct >= 50 ? read : write}
                    bColor={cmpSel ? (cmpSel.read_pct >= 50 ? cmpRead : cmpWrite) : undefined}
                    xTitle="request latency"
                    yTitle="requests"
                  />
                </section>
                <section className="dk-box">
                  <div className="cb-head">
                    <div className="dk-sub">
                      Speed every {speedStep} · {sel.name} · wheel to zoom, drag to pan
                      {cmpSel ? ` · dashed: ${cmp!.label}` : ""}
                    </div>
                    <ChartExport
                      title={`Speed every ${speedStep} - ${sel.name}`}
                      rows={() =>
                        lineSeriesRows({
                          stepS: speedStepMs / 1000,
                          unitLabel: "B/s",
                          filterLabel: `${sel.name} · ${shown.drive}`,
                          series: [
                            { label: shown.label, values: selSpeed ? atStep(selSpeed, speedStepMs) : [] },
                            ...(cmpSel && cmpSpeed && cmpSpeed.values.length
                              ? [{ label: cmp!.label, values: atStep(cmpSpeed, speedStepMs) }]
                              : []),
                          ],
                        })
                      }
                    />
                  </div>
                  <LineChart
                    title={`Speed every ${speedStep} · ${sel.name}`}
                    height={170}
                    stepS={speedStepMs / 1000}
                    yfmt={spd}
                    series={[
                      { values: selSpeed ? atStep(selSpeed, speedStepMs) : [], color: sel.read_pct >= 50 ? read : write, label: shown.label },
                      ...(cmpSel && cmpSpeed && cmpSpeed.values.length
                        ? [{ values: atStep(cmpSpeed, speedStepMs), color: cmpSel.read_pct >= 50 ? cmpRead : cmpWrite, dashed: true, label: cmp!.label }]
                        : []),
                    ]}
                  />
                </section>
              </>
            )}
          </div>
        </>
      )}
      </div>
    </div>
  );
}
