import { createContext, useCallback, useContext, useEffect, useState, type ReactNode } from "react";
import { api, type RawTargetCfg } from "./api";
import { BUILTIN, type Profile } from "./benchProfile";
import { applyBenchEvent, emptyLive, type Live } from "./benchState";
import type { ImportedRun } from "./charts/contracts";
import type { DpEvent, DpResult, DpSample, DpSettings } from "./driveProfile";
import type { BenchEvent, BenchRun } from "./types";
import { initialPurgeConfirm, type PurgeConfirmState } from "./purgeConfirm";
import { loadBaselines, type WorkloadBaseline } from "./workloadCapture";
import { addBenchSaveError, emptyBenchSaveErrors } from "./benchSaveErrors";

export interface FinishedJobNotice {
  kind: "benchmark" | "drive_profile";
  outcome: "Complete" | "Partial" | "Interrupted" | "Failed";
  runId: number | null;
  label: string;
  target: string;
  reason?: string;
}

function sortedRuns(runs: BenchRun[]) {
  return [...runs].sort((a, b) => b.when - a.when || b.id - a.id);
}

function upsertRun(list: BenchRun[], run: BenchRun): BenchRun[] {
  return sortedRuns([run, ...list.filter((item) => item.id !== run.id)]);
}

function useBenchmarkOwner() {
  const [activeTab, setActiveTab] = useState("unknown");
  const [targetState, setTargetState] = useState<{ drive: string | null; raw: { disk_number: number; model: string; serial: string } | null; revision: number }>({ drive: null, raw: null, revision: 0 });
  const benchDrive = targetState.drive;
  const rawTarget = targetState.raw;
  const targetRevision = targetState.revision;
  const setBenchDrive = useCallback((drive: string | null) => setTargetState((old) => drive === old.drive ? old : { ...old, drive, revision: old.revision + 1 }), []);
  const setRawTarget = useCallback((raw: typeof targetState.raw) => setTargetState((old) => ({ ...old, raw, revision: old.revision + 1 })), []);
  const [runDrive, setRunDrive] = useState<string | null>(null);
  const [rawConfirm, setRawConfirm] = useState<PurgeConfirmState>(initialPurgeConfirm);
  const [profileState, setProfileState] = useState<{ value: Profile; revision: number }>(() => {
    try {
      const value = JSON.parse(localStorage.getItem("mapio.profile.current") ?? "null");
      if (value && Array.isArray(value.rows)) return { value: value as Profile, revision: 0 };
    } catch { /* use default */ }
    return { value: BUILTIN[0], revision: 0 };
  });
  const profile = profileState.value;
  const profileRevision = profileState.revision;
  const setProfile = useCallback((value: Profile) => setProfileState((old) => ({ value, revision: old.revision + 1 })), []);
  const [jobId, setJobId] = useState<string | null>(null);
  const [jobStartedAt, setJobStartedAt] = useState<number | null>(null);
  const [stopRequested, setStopRequested] = useState(false);
  const [stopError, setStopError] = useState<string | null>(null);
  const [lastFinishedJob, setLastFinishedJob] = useState<FinishedJobNotice | null>(null);
  const [startReview, setStartReview] = useState<{ profileRevision: number; targetRevision: number; target: string | null; rawSignature: string | null; targetIdentity?: string; driveSig?: string } | null>(null);
  const [label, setLabel] = useState("");
  const [baseline, setBaseline] = useState<WorkloadBaseline | null>(() => loadBaselines().find((b) => b.profile.name === profile.name) ?? null);
  const [live, setLive] = useState<Live | null>(null);
  const [running, setRunning] = useState(false);
  const [dpRunning, setDpRunning] = useState(false);
  const [dpTarget, setDpTarget] = useState<string | null>(null);
  const [dpStartedAt, setDpStartedAt] = useState<number | null>(null);
  const [dpLive, setDpLive] = useState<DpSample[]>([]);
  const [dpResult, setDpResult] = useState<DpResult | null>(null);
  const [dpMarkdown, setDpMarkdown] = useState<string | null>(null);
  const [dpNote, setDpNote] = useState<string | null>(null);
  const [history, setHistory] = useState<BenchRun[]>([]);
  const [importedRuns, setImportedRuns] = useState<ImportedRun[]>([]);
  const [selectedRunId, setSelectedRunId] = useState<number | null>(null);
  const [viewId, setViewId] = useState<number | "live" | null>(null);
  const [cmpId, setCmpId] = useState<number | null>(null);
  const [selTest, setSelTest] = useState(0);

  const [olderCursor, setOlderCursor] = useState<number | null>(null);
  const [historyError, setHistoryError] = useState<string | null>(null);
  const [benchSaveErrors, setBenchSaveErrors] = useState(emptyBenchSaveErrors);
  const readPage = useCallback((before?: number) => {
    const pageSize = 20;
    return api.benchHistory(before, pageSize + 1).then((page) => {
      setHistoryError(null);
      const saved = page.slice(0, pageSize);
      setOlderCursor((current) => {
        if (before == null && current != null && current < (saved.at(-1)?.id ?? 0)) return current;
        return page.length > pageSize ? saved[pageSize - 1].id : null;
      });
      setHistory((current) => {
        const byId = new Map(current.map((run) => [run.id, run]));
        for (const run of saved) byId.set(run.id, run);
        const next = sortedRuns([...byId.values()]);
        setSelectedRunId((old) => old ?? next[0]?.id ?? null);
        return next;
      });
    }).catch((e) => setHistoryError(String(e)));
  }, []);
  const refreshHistory = useCallback(() => readPage(), [readPage]);
  const loadOlder = olderCursor != null ? () => readPage(olderCursor) : null;

  const requestStop = useCallback(async () => {
    if (stopRequested) return;
    setStopRequested(true);
    setStopError(null);
    try {
      await api.benchStop();
    } catch (error) {
      setStopRequested(false);
      setStopError(String(error));
    }
  }, [stopRequested]);

  useEffect(() => {
    const onLoad = (e: Event) => {
      const b = (e as CustomEvent<WorkloadBaseline>).detail;
      if (!b?.profile) return;
      setProfile(b.profile); setLabel(b.name); setBaseline(b);
    };
    window.addEventListener("mapio-load-profile", onLoad);
    return () => window.removeEventListener("mapio-load-profile", onLoad);
  }, [setProfile]);
  useEffect(() => { try { localStorage.setItem("mapio.profile.current", JSON.stringify(profile)); } catch { /* unavailable */ } }, [profile]);
  useEffect(() => {
    if (running) {
      setJobStartedAt((old) => old ?? Date.now());
      setLastFinishedJob(null);
      setStopError(null);
    } else {
      setRunDrive(null);
      setJobStartedAt(null);
    }
  }, [running]);
  useEffect(() => { void refreshHistory(); }, [refreshHistory]);

  const onEvent = useCallback((e: BenchEvent) => {
    const inner = e.kind === "Group" ? e.event : e;
    setLive((cur) => applyBenchEvent(cur ?? emptyLive(), inner));
    if (inner.kind === "Done" || inner.kind === "Failed" || inner.kind === "Stopped") {
      const run = inner.run;
      const saved = inner.kind === "Done" || (run.total_bytes_r ?? 0) > 0 || (run.total_bytes_w ?? 0) > 0 || run.results.length > 0 || !!run.disk_left_offline;
      if (saved) {
        setHistory((h) => upsertRun(h, run));
        setViewId(run.id);
        setSelectedRunId(run.id);
      }
      const isLastInGroup = e.kind !== "Group" || inner.kind === "Stopped" || (run.group && !run.group.parallel && run.group.index === e.count - 1);
      if (isLastInGroup) {
        setRunning(false);
        setJobId(null);
        setStopRequested(false);
        if (inner.kind === "Done") setLive(null);
        const outcome: FinishedJobNotice["outcome"] = inner.kind === "Done"
          ? "Complete"
          : inner.kind === "Stopped"
            ? "Partial"
            : (run.outcome?.toLowerCase().includes("interrupted") || run.status?.toLowerCase().includes("interrupted"))
              ? "Interrupted"
              : "Failed";
        setLastFinishedJob({
          kind: "benchmark",
          outcome,
          runId: saved ? run.id : null,
          label: run.label || "Benchmark run",
          target: run.drive || "target",
          reason: inner.kind === "Failed" ? inner.error : !saved ? "No measured rows were recorded before stopping." : undefined,
        });
        void refreshHistory();
      }
    }
  }, [refreshHistory]);

  const onDpEvent = useCallback((e: DpEvent) => {
    if (e.kind === "sample") {
      setDpLive((l) => [...l, e.sample]);
    } else if (e.kind === "done") {
      setDpRunning(false);
      setDpStartedAt(null);
      setStopRequested(false);
      setDpResult(e.result);
      setDpMarkdown(e.markdown);
      setDpNote(e.saved ? `Saved to ${e.saved}` : e.save_error ? `Could not save the results: ${e.save_error}` : null);
      setLastFinishedJob({
        kind: "drive_profile",
        outcome: e.result.end_reason === "completed" && !e.result.partial_fill ? "Complete" : "Partial",
        runId: null,
        label: "Drive profile",
        target: dpTarget || e.result.identity?.target || "drive",
        reason: e.saved ? `Saved to ${e.saved}` : e.save_error ?? undefined,
      });
    } else {
      setDpRunning(false);
      setDpStartedAt(null);
      setStopRequested(false);
      setDpNote(`The run failed: ${e.error}`);
      setLastFinishedJob({
        kind: "drive_profile",
        outcome: "Failed",
        runId: null,
        label: "Drive profile",
        target: dpTarget || "drive",
        reason: e.error,
      });
    }
  }, [dpTarget]);

  const startDriveProfile = useCallback((target: string, fills: number, startState: string | null, token: string, recovery = false, qd1Probe = false, powerLog: string | null = null, raw: RawTargetCfg | null = null, settings: DpSettings | null = null) => {
    setDpLive([]);
    setDpResult(null);
    setDpMarkdown(null);
    setDpNote(null);
    setDpTarget(target);
    setDpStartedAt(Date.now());
    setDpRunning(true);
    setLastFinishedJob(null);
    setStopRequested(false);
    setStopError(null);
    api.driveProfileStart(target, fills, startState, true, token, recovery, qd1Probe, powerLog, raw, settings).catch((e) => {
      setDpRunning(false);
      setDpStartedAt(null);
      setDpNote(`Could not start: ${String(e)}`);
    });
  }, []);

  useEffect(() => { const un = api.onBench(onEvent); return () => { void un.then((f) => f()); }; }, [onEvent]);
  useEffect(() => { const un = api.onBenchSaveError((error) => setBenchSaveErrors((current) => addBenchSaveError(current, error))); return () => { void un.then((f) => f()); }; }, []);
  useEffect(() => { const un = api.onDriveProfile(onDpEvent); return () => { void un.then((f) => f()); }; }, [onDpEvent]);

  return {
    activeTab, setActiveTab, benchDrive, setBenchDrive, targetRevision, runDrive, setRunDrive, rawTarget, setRawTarget, rawConfirm, setRawConfirm,
    profile, setProfile, profileRevision, jobId, setJobId, jobStartedAt, stopRequested, setStopRequested, stopError, requestStop,
    lastFinishedJob, dismissFinishedJob: () => setLastFinishedJob(null),
    startReview, setStartReview, label, setLabel, baseline, setBaseline, live, setLive, running, setRunning,
    dpRunning, dpTarget, dpStartedAt, dpLive, dpResult, dpMarkdown, dpNote, startDriveProfile,
    history, setHistory, refreshHistory, loadOlder, historyError, benchSaveErrors, dismissBenchSaveErrors: () => setBenchSaveErrors(emptyBenchSaveErrors()), importedRuns, setImportedRuns, selectedRunId, setSelectedRunId,
    viewId, setViewId, cmpId, setCmpId, selTest, setSelTest,
  };
}

const BenchmarkContext = createContext<ReturnType<typeof useBenchmarkOwner> | null>(null);
export function BenchmarkProvider({ children }: { children: ReactNode }) {
  const value = useBenchmarkOwner();
  return <BenchmarkContext.Provider value={value}>{children}</BenchmarkContext.Provider>;
}
export function useBenchmark() {
  const value = useContext(BenchmarkContext);
  if (!value) throw new Error("BenchmarkProvider is missing");
  return value;
}

