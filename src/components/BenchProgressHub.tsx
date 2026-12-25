import { CloseIcon, GripIcon, MoveDownIcon, MoveUpIcon } from "./Icons";
import { useEffect, useState } from "react";
import type { DragEvent } from "react";
import { isDriveWork, type Live } from "../benchState";
import type { Profile, Row } from "../benchProfile";
import { estimateSecs } from "../benchProfile";
import { flagLines } from "../benchValidity";
import { row as makeRow, idleStep, precondStep, sprandomStep, trimStep } from "../benchmarks/kit";
import { BENCH_ROW_MIME, BENCH_STEP_MIME, clearActiveBenchDrag, getActiveBenchDrag, isStepKind, moveRow, setActiveBenchDrag, stepKindOf } from "../benchStepDnd";
import type { StepKind } from "../benchStepDnd";
import { fmtNum } from "./disks/units";
import { useThrottledText } from "../a11y";
import { LineChart } from "./AxisChart";
import { ChartExport } from "./ChartExport";
import { liveRunMetricRows } from "../export/chartRows";
import { InfoTip } from "./InfoTip";
import { CategoryChip } from "./CategoryChip";
import { categoryIdOfProfile } from "../benchmarks/categories";
import { BENCH_HELP } from "../benchHelp/benchHelp";

const MIB = 1024 * 1024;

function fmtClock(sec: number): string {
  const s = Math.max(0, Math.round(sec));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const r = s % 60;
  if (h > 0) return `${h}h ${String(m).padStart(2, "0")}m ${String(r).padStart(2, "0")}s`;
  return `${m}:${String(r).padStart(2, "0")}`;
}

function rowPlanSeconds(profile: Profile, row: Profile["rows"][number]): number {
  // A phase step has its own duration estimate, not the workload pass/repeat rules.
  if (stepKindOf(row) === "idle") return Math.max(0, row.delay_s ?? 0);
  if (stepKindOf(row) === "trim") return 5;
  if (stepKindOf(row) === "sprandom") return ((profile.size_mb * (1 + (row.spr_op ?? 0.15))) / 1500) * 4;
  const wait = row.delay_s ?? 0;
  if (row.stop === "ops") return wait + Math.max(row.secs ?? profile.secs, 60);
  if (row.stop === "steady") return wait + 300;
  if (row.stop === "bytes") return wait + ((row.stopVal ?? profile.size_mb) / 1500) * 4;
  const repeats = row.delay_s != null ? 1 : profile.repeat;
  return wait + ((row.secs ?? profile.secs) + (row.ramp ?? 0)) * repeats + Math.max(0, repeats - 1) * profile.gap_ms / 1000;
}

/** Label shown on a step card. Legacy workload rows keep their original wording. */
function kindLabel(r: Row): string {
  switch (stepKindOf(r)) {
    case "precond": return "Precondition";
    case "sprandom": return "SPRandom pass";
    case "trim": return "TRIM block";
    case "idle": return "Idle block";
    default:
      return (r.trim_pct ?? 0) > 0 ? `Workload · ${r.trim_pct}% pre-pass TRIM`
        : (r.delay_s ?? 0) > 0 ? `Workload · ${r.delay_s}s idle first`
        : "Workload";
  }
}

/** Factory for a step dropped from "+ Add Step". Kit helpers own the defaults. */
function makeStep(kind: StepKind): Row {
  switch (kind) {
    case "precond": return precondStep();
    case "sprandom": return sprandomStep();
    case "trim": return trimStep();
    case "idle": return idleStep();
    default: return makeRow({ name: "" });
  }
}

type StageId = "quiet" | "prepare" | "precond" | "measure" | "finish";
/** Editor sections the blueprint can bring into view. Matched by data-bench-section in the DOM. */
export type FocusSection = "quiet" | "prepare" | "verify";

const STAGES: { id: StageId; label: string; sub: string }[] = [
  { id: "quiet", label: "Quiet Check", sub: "Verify idle CPU & disk" },
  { id: "prepare", label: "Prepare File", sub: "Allocate & fill span" },
  { id: "precond", label: "Precondition", sub: "WIPC / SPRandom / Warmup" },
  { id: "measure", label: "Measure", sub: "100ms IOPS & tail latency" },
  { id: "finish", label: "Verify & Save", sub: "Record JSON + charts" },
];

const STAGE_FOCUS: Partial<Record<StageId, FocusSection>> = {
  quiet: "quiet",
  prepare: "prepare",
  finish: "verify",
};

function activeStage(live: Live, profile: Profile): { stage: StageId; title: string; guide: string } {
  const phaseStage: Record<NonNullable<Live["phase"]>, StageId> = {
    quiet: "quiet", prepare: "prepare", precondition: "precond", warmup: "precond",
    measurement: "measure", retest: "measure", cleanup: "finish", idle: "quiet",
  };
  if (isDriveWork(live.name)) {
    return live.idle
      ? { stage: "quiet", title: live.name, guide: "A drive can go on working after an erase or TRIM. MapIO reads a few blocks and the drive's logs every 10 s and goes on once it has seen no sign of work for long enough. At the time limit it goes on and marks the results." }
      : { stage: "prepare", title: live.name, guide: "The erase runs inside the drive and cannot be stopped. Keep the PC on. The end is read from the drive's own log." };
  }
  const row = profile.rows[live.index];
  const workload = row
    ? `${row.seq ? "Sequential" : "Random"} ${row.bs >= 1024 * 1024 ? `${(row.bs / (1024 * 1024)).toFixed(row.bs % (1024 * 1024) ? 1 : 0)} MiB` : `${Math.round(row.bs / 1024)} KiB`} · ${row.read}% read / ${100 - row.read}% write · QD${row.qd} × ${row.threads} thread${row.threads === 1 ? "" : "s"}`
    : "the configured workload";
  if (live.phase) {
    const stage = phaseStage[live.phase];
    const titles: Record<NonNullable<Live["phase"]>, string> = {
      quiet: "Checking host and disk activity",
      prepare: "Preparing the test span",
      precondition: `Preconditioning ${live.name || "the target"}`,
      warmup: `Warming up ${live.name || "the workload"}`,
      measurement: `Measuring ${live.name || "the workload"}`,
      retest: `Checking a suspected stall in ${live.name || "the workload"}`,
      cleanup: "Saving results and restoring the target",
      idle: "Waiting between workload steps",
    };
    const guides: Record<NonNullable<Live["phase"]>, string> = {
      quiet: "The runner is checking the current CPU and background disk activity. A quiet preview cannot guarantee the host will still be idle at this point.",
      prepare: "This is test-file preparation I/O, reported separately from measured workload traffic.",
      precondition: "This is setup traffic, not a measured result. The runner keeps its progress and records the phase in the run.",
      warmup: "Warm-up traffic is excluded from the measured pass headline; it is still visible in run accounting.",
      measurement: `${workload}. Live throughput samples and the configured latency timing basis are being collected.`,
      retest: "A suspected slow window is being checked with a retest; the retest remains visible and flagged in the saved result.",
      cleanup: "The run record, telemetry, and any partial results are being finalized.",
      idle: "This planned wait is part of the sequence; the next workload has not started yet.",
    };
    if (live.phase === "measurement" && row && ((row.rate_iops ?? 0) > 0 || (row.rate_mbps ?? 0) > 0 || (row.think_us ?? 0) > 0)) {
      guides.measurement += " Pacing is enabled: MapIO records intended-time latency alongside submit-time latency.";
    }
    return { stage, title: titles[live.phase], guide: guides[live.phase] };
  }
  if (live.prepare != null) {
    return {
      stage: "prepare",
      title: `Allocating & filling ${profile.size_mb} MiB test span (${Math.round(live.prepare)}%)`,
      guide: "Writing the test file ensures read workloads hit actual NAND flash / controller mapping rather than unallocated sparse blocks.",
    };
  }
  if (live.idle != null) {
    return {
      stage: "quiet",
      title: `Cooldown / quiet wait before test ${live.index + 1} (${live.idle.remaining_s}s left)`,
      guide: "Giving the SSD controller and thermal envelope a brief idle window so background garbage collection settles before measurement.",
    };
  }
  const rp = (live.rowPhase || "").toLowerCase();
  if (rp.includes("precond")) {
    return {
      stage: "precond",
      title: `Preconditioning (${live.name})`,
      guide: "Sustained writes fill SLC/pseudo-SLC cache and drive the controller toward steady-state garbage collection before measured passes.",
    };
  }
  if (live.pass?.warmup || rp.includes("warm")) {
    return {
      stage: "precond",
      title: `Warm-up pass (${live.name})`,
      guide: "Stabilizing queue depth, host CPU caches, and drive thermals. Warm-up samples are discarded from final headlines.",
    };
  }
  if (rp.includes("retest")) {
    return {
      stage: "measure",
      title: `Stall retest (${live.name})`,
      guide: "A 100 ms window dipped below 70% of row average; MapIO is running one automatic verification pass to confirm stability.",
    };
  }
  return {
    stage: "measure",
    title: `Measuring ${live.name} (${live.index + 1} of ${Math.max(1, live.total)})`,
    guide: "Sampling 100 ms throughput, IOPS, and per-I/O latency percentiles (p50 through p99.99) directly from the active engine.",
  };
}

/** Polite live region for the running progress; the text is throttled (see useThrottledText). */
function ProgressAnnouncer({ text, phaseKey }: { text: string; phaseKey: string }) {
  const announced = useThrottledText(text, phaseKey);
  return <div className="sr-only" aria-live="polite">{announced}</div>;
}

export function BenchProgressHub({
  live,
  profile,
  onProfileChange,
  running,
  spd,
  readColor,
  writeColor,
  onFocusSection,
}: {
  live: Live | null;
  profile: Profile;
  onProfileChange: (profile: Profile) => void;
  running: boolean;
  spd: (bps: number) => string;
  readColor: string;
  writeColor: string;
  /** Optional: the parent scrolls to / highlights an editor section. Falls back to a DOM lookup. */
  onFocusSection?: (section: FocusSection) => void;
}) {
  const [startMs, setStartMs] = useState<number | null>(null);
  const [nowMs, setNowMs] = useState<number>(() => Date.now());
  const [cockpit, setCockpit] = useState(false);
  /** Insertion index currently hovered by a drag (rows.length = end of track). */
  const [dropAt, setDropAt] = useState<number | null>(null);
  const [draggingId, setDraggingId] = useState<string | null>(null);

  useEffect(() => {
    if (running || live) {
      setStartMs((prev) => prev ?? Date.now());
      const id = setInterval(() => setNowMs(Date.now()), 500);
      return () => clearInterval(id);
    }
    setStartMs(null);
  }, [running, !!live]);

  const estTotal = Math.max(1, estimateSecs(profile));
  const hasPrecond = !!(profile.sprandom || profile.warmup
    || profile.rows.some((r) => stepKindOf(r) === "precond" || stepKindOf(r) === "sprandom"));
  const rowPlan = profile.rows.map((row) => rowPlanSeconds(profile, row));
  const rowPlanTotal = rowPlan.reduce((sum, seconds) => sum + seconds, 0);

  const focusRow = (id: string) => {
    // Editor rows carry data-bench-row-id; blueprint cards use data-bph-row-id so they never match.
    const row = Array.from(document.querySelectorAll<HTMLElement>("[data-bench-row-id]"))
      .find((element) => element.dataset.benchRowId === id);
    if (!row) return;
    row.scrollIntoView({ behavior: "smooth", block: "center", inline: "nearest" });
    row.classList.remove("bph-row-focus");
    window.requestAnimationFrame(() => row.classList.add("bph-row-focus"));
    window.setTimeout(() => row.classList.remove("bph-row-focus"), 1800);
  };

  const focusSection = (section: FocusSection) => {
    if (onFocusSection) { onFocusSection(section); return; }
    const el = document.querySelector<HTMLElement>(`[data-bench-section="${section}"]`);
    if (!el) return;
    el.scrollIntoView({ behavior: "smooth", block: "center", inline: "nearest" });
    el.classList.remove("bph-section-focus");
    window.requestAnimationFrame(() => el.classList.add("bph-section-focus"));
    window.setTimeout(() => el.classList.remove("bph-section-focus"), 1800);
  };

  const isBenchDrag = (e: DragEvent<HTMLElement>) => {
    if (getActiveBenchDrag()) return true;
    const types = Array.from(e.dataTransfer.types);
    return types.includes(BENCH_ROW_MIME) || types.includes(BENCH_STEP_MIME);
  };

  /** Accepts a drag and marks insertion index `at`. Only the types are readable during dragover. */
  const acceptDrag = (e: DragEvent<HTMLElement>, at: number) => {
    if (running || !isBenchDrag(e)) return;
    e.preventDefault();
    const active = getActiveBenchDrag();
    const isRow = active ? active.kind === "row" : Array.from(e.dataTransfer.types).includes(BENCH_ROW_MIME);
    e.dataTransfer.dropEffect = isRow ? "move" : "copy";
    setDropAt((prev) => (prev === at ? prev : at));
  };

  /** Card hover: left half inserts before the card, right half after it. */
  const hoverCard = (e: DragEvent<HTMLElement>, index: number) => {
    const rect = e.currentTarget.getBoundingClientRect();
    acceptDrag(e, e.clientX < rect.left + rect.width / 2 ? index : index + 1);
  };

  const dropOn = (e: DragEvent<HTMLElement>, at: number) => {
    if (running || !isBenchDrag(e)) return;
    e.preventDefault();
    const active = getActiveBenchDrag();
    clearActiveBenchDrag();
    setDropAt(null);
    setDraggingId(null);
    const rowId = e.dataTransfer.getData(BENCH_ROW_MIME) || (active?.kind === "row" ? active.id : "");
    if (rowId) {
      const from = profile.rows.findIndex((r) => r.id === rowId);
      if (from < 0) return;
      const rows = moveRow(profile.rows, from, at);
      if (rows.some((r, i) => r !== profile.rows[i])) onProfileChange({ ...profile, rows });
      return;
    }
    const kind = e.dataTransfer.getData(BENCH_STEP_MIME) || (active?.kind === "step" ? active.step : "");
    if (!isStepKind(kind)) return;
    const rows = profile.rows.slice();
    rows.splice(at, 0, makeStep(kind));
    onProfileChange({ ...profile, rows });
  };

  const dropCard = (e: DragEvent<HTMLElement>, index: number) => {
    const rect = e.currentTarget.getBoundingClientRect();
    dropOn(e, e.clientX < rect.left + rect.width / 2 ? index : index + 1);
  };

  /** Keyboard reorder: moves one step up (-1) or down (+1). */
  const moveBy = (index: number, delta: -1 | 1) => {
    const to = index + delta;
    if (to < 0 || to >= profile.rows.length) return;
    onProfileChange({ ...profile, rows: moveRow(profile.rows, index, delta > 0 ? to + 1 : to) });
  };

  const renderCard = (r: Row, index: number) => {
    const kind = stepKindOf(r);
    const isIdle = kind === "idle";
    const title = r.name || (kind === "idle" ? "Idle" : kind === "sprandom" ? "SPRandom" : kind === "trim" ? "TRIM" : `${r.seq ? "Sequential" : "Random"} ${Math.max(1, Math.round(r.bs / 1024))} KiB`);
    const outstanding = Math.max(1, r.qd * r.threads);
    const queueLoad = Math.min(100, Math.log2(outstanding + 1) / 12 * 100);
    const sizeText = r.bs >= MIB ? `${(r.bs / MIB).toFixed(r.bs % MIB ? 1 : 0)} MiB` : `${Math.max(1, Math.round(r.bs / 1024))} KiB`;
    const cls = [
      "bph-seq-step",
      draggingId === r.id ? "dragging" : "",
      dropAt === index ? "drop-before" : "",
      dropAt === index + 1 ? "drop-after" : "",
    ].filter(Boolean).join(" ");
    return (
      <div
        className={cls}
        key={r.id}
        data-bph-row-id={r.id}
        draggable={!running}
        onDragStart={(e) => {
          setActiveBenchDrag({ kind: "row", id: r.id });
          e.dataTransfer.setData(BENCH_ROW_MIME, r.id);
          e.dataTransfer.setData("text/plain", r.id);
          e.dataTransfer.effectAllowed = "move";
          setDraggingId(r.id);
        }}
        onDragEnd={() => { clearActiveBenchDrag(); setDraggingId(null); setDropAt(null); }}
        onDragOver={(e) => hoverCard(e, index)}
        onDrop={(e) => dropCard(e, index)}
      >
        <button className="bph-seq-focus" onClick={() => focusRow(r.id)} title={`Locate ${title} in the job creator`}>
          <span className={`bph-seq-index${r.pre ? " pre" : ""}`}>{index + 1}</span>
          <span className="bph-seq-content">
            <span className="bph-seq-copy">
              <b>{title}</b>
              <small className="dim">{kindLabel(r)} · {isIdle ? "no I/O" : `${r.seq ? "Sequential" : "Random"} · ${sizeText}`}</small>
            </span>
            {isIdle ? (
              <span className="bph-seq-foot"><small>Planned pause</small><b>~{fmtClock(rowPlan[index])}</b></span>
            ) : (
              <>
                <span className="bph-mix-head"><small>Read / write mix</small><b>{r.read}% / {100 - r.read}%</b></span>
                <span className="bph-mix-bar" role="img" aria-label={`${r.read}% read, ${100 - r.read}% write`}><i className="read" style={{ width: `${r.read}%` }} /><i className="write" style={{ width: `${100 - r.read}%` }} /></span>
                <span className="bph-seq-foot"><small>QD {r.qd} × {r.threads} threads · {outstanding.toLocaleString()} max outstanding</small><b>~{fmtClock(rowPlan[index])}</b></span>
                <span className="bph-queue-meter" role="img" aria-label={`${outstanding} configured outstanding requests, logarithmic visual scale`}><i style={{ width: `${queueLoad}%` }} /></span>
              </>
            )}
          </span>
          <span aria-hidden="true">↗</span>
        </button>
        {!running && (
          <span className="bph-seq-tools">
            <button type="button" className="btn bph-move" aria-label={`Move ${title} up`} title="Move up" disabled={index === 0} onClick={() => moveBy(index, -1)}><MoveUpIcon /></button>
            <button type="button" className="btn bph-move" aria-label={`Move ${title} down`} title="Move down" disabled={index === profile.rows.length - 1} onClick={() => moveBy(index, 1)}><MoveDownIcon /></button>
            <span className="bph-drag-handle" aria-hidden="true" title="Drag to reorder"><GripIcon /></span>
            <button type="button" className="btn bph-seq-remove" aria-label={`Remove ${title}`} title={`Remove ${title}`} onClick={() => onProfileChange({ ...profile, rows: profile.rows.filter((item) => item.id !== r.id) })}><CloseIcon /></button>
          </span>
        )}
      </div>
    );
  };

  if (!live) {
    return (
      <div className="bph-blueprint dk-box" role="region" aria-label="Benchmark execution blueprint">
        <div className="bph-bp-head">
          <div>
            <strong>Execution Blueprint &amp; Visual Guide</strong> <CategoryChip id={categoryIdOfProfile(profile)} />
            <span className="dim small"> · {profile.rows.length} {profile.rows.length === 1 ? "test" : "tests"} · {profile.size_mb} MiB span · Est. {fmtClock(estTotal)}</span>
          </div>
          <div className="bph-bp-pills">
            {profile.rows.some((r) => (r.trim_pct ?? 0) > 0) && <span className="bw-pill ok">TRIM enabled</span>}
            {profile.sprandom && <span className="bw-pill ok">SPRandom</span>}
            {profile.warmup && <span className="bw-pill">Warm-up</span>}
            {profile.verify && profile.verify !== "off" && <span className="bw-pill">Verify: {profile.verify}</span>}
          </div>
        </div>
        <div className="bph-pipeline">
          {STAGES.map((st, i) => {
            const dimmed = st.id === "precond" && !hasPrecond;
            const target = STAGE_FOCUS[st.id];
            const inner = (
              <>
                <span className="bph-stage-num">{i + 1}</span>
                <div>
                  <div className="bph-stage-lbl">{st.label}</div>
                  <div className="bph-stage-sub dim">{dimmed ? "Not enabled" : st.sub}</div>
                </div>
              </>
            );
            return target ? (
              <button type="button" key={st.id} className={`bph-stage bph-stage-btn${dimmed ? " skipped" : ""}`} onClick={() => focusSection(target)} title={`Show the ${st.label} settings in the editor`}>
                {inner}
              </button>
            ) : (
              <div key={st.id} className={`bph-stage${dimmed ? " skipped" : ""}`}>{inner}</div>
            );
          })}
        </div>
        <div className="bph-stage-help dim small">
          Quiet check <InfoTip {...BENCH_HELP.quietCheck} />
          {" · "}Prepare file <InfoTip title="Prepare file" text="A temporary file target is prepared before the measured workload rows." />
          {" · "}Precondition <InfoTip {...BENCH_HELP.stepSprandom} />
          {" · "}Measure <InfoTip title="Measurement" text="Measured workload rows record results separately from conditioning, TRIM and idle steps." />
          {" · "}Verify and save <InfoTip {...BENCH_HELP.verifySave} />
        </div>
        <div className="bph-seq-track" role="group" aria-label="Configured test sequence" onDragLeave={(e) => { if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setDropAt(null); }}>
          <div className="bph-seq-head"><div><b>Workload map</b><span className="dim"> · Each tile is a visual fingerprint of the request mix and queue load. Drag tiles to reorder; drag a step from + Add Step to insert it.</span></div><span className="dim">Planned row time is approximate; variable stop rules can change it.</span></div>
          {!profile.rows.length ? (
            <div className="bph-empty-drop dim small" onDragOver={(e) => acceptDrag(e, 0)} onDrop={(e) => dropOn(e, 0)}>No steps yet. Drag a step from + Add Step here, or add one in the job creator.</div>
          ) : (
            <>
              <div className="bph-plan-ruler" role="group" aria-label="Workload row time distribution">
                {profile.rows.map((row, index) => {
                  const share = rowPlanTotal > 0 ? rowPlan[index] / rowPlanTotal * 100 : 100 / profile.rows.length;
                  return <button key={row.id} className={`bph-plan-segment${row.pre ? " pre" : ""}`} style={{ flexGrow: Math.max(0.15, share), flexBasis: 0, background: `linear-gradient(90deg, var(--read) 0 ${row.read}%, var(--write) ${row.read}% 100%)` }} onClick={() => focusRow(row.id)} title={`${row.name || `Step ${index + 1}`}: about ${fmtClock(rowPlan[index])}; ${share.toFixed(1)}% of estimated workload time`} aria-label={`Locate step ${index + 1}, estimated ${fmtClock(rowPlan[index])}`} />;
                })}
              </div>
              <div className="bph-seq-grid">
                {profile.rows.map((r, index) => renderCard(r, index))}
              </div>
              <div className={`bph-end-drop${dropAt === profile.rows.length ? " on" : ""}`} onDragOver={(e) => acceptDrag(e, profile.rows.length)} onDrop={(e) => dropOn(e, profile.rows.length)}>
                Drop here to add at the end
              </div>
            </>
          )}
        </div>
      </div>
    );
  }

  const elapsedSec = startMs ? Math.max(0, (nowMs - startMs) / 1000) : 0;
  const completedRows = Math.min(live.total, live.results.length);
  const estLeft = Math.max(0, Math.round(estTotal - elapsedSec));
  const variableDuration = profile.sprandom || profile.rows.some((row) => row.stop !== "time" || !!row.replay_trace);
  const phaseProgress = live.prepare != null
    ? { label: "File preparation", pct: Math.max(0, Math.min(100, live.prepare)) }
    : live.idle
      ? { label: isDriveWork(live.name) ? "Quiet so far" : "Planned idle", pct: Math.max(0, Math.min(100, (1 - live.idle.remaining_s / Math.max(1, live.idle.total_s)) * 100)) }
      : live.pass && live.pass.secs > 0 && live.elapsedS != null
        ? { label: live.pass.warmup ? "Warm-up pass" : "Current pass", pct: Math.max(0, Math.min(99, live.elapsedS / live.pass.secs * 100)) }
        : null;
  const info = activeStage(live, profile);
  const stageIdx = STAGES.findIndex((s) => s.id === info.stage);
  const activeRow = profile.rows[live.index];

  // Read-only step strip. Uses the engine's own row statuses when present, else the run index.
  const liveItems = live.rows?.length
    ? live.rows.map((lr, i) => ({
      key: `live-${i}`,
      name: lr.name,
      state: lr.status === "running" ? "active" : lr.status === "queued" ? "pending" : "done",
      status: lr.status,
      eta: rowPlan[i] !== undefined ? `~${fmtClock(rowPlan[i])}` : "",
    }))
    : profile.rows.map((r, i) => ({
      key: r.id,
      name: r.name || kindLabel(r),
      state: i < live.index ? "done" : i === live.index ? "active" : "pending",
      status: "",
      eta: `~${fmtClock(rowPlan[i])}`,
    }));

  const progressText = `${completedRows} of ${Math.max(1, live.total)} rows have results; row ${Math.min(live.index + 1, Math.max(1, live.total))} of ${Math.max(1, live.total)}; ${phaseProgress ? `${phaseProgress.label} ${Math.round(phaseProgress.pct)} percent` : "phase progress is not reported"}`;
  const progressPhase = `${live.index}|${phaseProgress?.label ?? ""}|${live.pass?.pass ?? ""}`;
  return (
    <div className={`bph-hub dk-box${cockpit ? " cockpit" : ""}`} role="region" aria-label="Live benchmark progress">
      {live.fixtureOnly ? (
        <div className="br-err" role="status">FIXTURE ONLY — synthetic zero values; no storage I/O or performance measurements.</div>
      ) : null}

      <ProgressAnnouncer text={progressText} phaseKey={progressPhase} />
      <div className="bph-top">
        <div className="bph-pct-block">
          <div className="bph-pct">{completedRows}/{Math.max(1, live.total)}</div>
          <div className="dim small">Rows with results</div>
          <button className="btn bph-cockpit-toggle" aria-pressed={cockpit} onClick={() => setCockpit((value) => !value)}>{cockpit ? "Exit cockpit" : "Cockpit view"}</button>
        </div>
        <div className="bph-meta">
          <div className="bph-title">{live.error ? "Benchmark stopped with error" : info.title}</div>
          <div className="bph-times mono small">
            <span>Elapsed: <b>{fmtClock(elapsedSec)}</b></span>
            <span>Rough ETA: <b>{elapsedSec > estTotal ? "longer than estimate" : variableDuration ? `~${fmtClock(estLeft)}; variable` : `~${fmtClock(estLeft)}`}</b></span>
            <span>Plan estimate: <b>{fmtClock(estTotal)}</b></span>
            <span>Row: <b>{Math.min(live.index + 1, Math.max(1, live.total))}/{Math.max(1, live.total)}</b></span>
            {live.pass && <span>Pass: <b>{live.pass.warmup ? "Warmup" : `${live.pass.pass}/${live.pass.passes}`}</b></span>}
          </div>
          <div className="br-bar bph-bar" aria-label={phaseProgress ? `${phaseProgress.label} ${Math.round(phaseProgress.pct)}%` : `${info.title}; phase progress unavailable`}>
            {phaseProgress ? <i style={{ width: `${phaseProgress.pct}%` }} /> : <i className="bph-indeterminate" />}
          </div>
          <div className="small dim">{phaseProgress ? `${phaseProgress.label}: ${Math.round(phaseProgress.pct)}% ·` : "Phase progress is not reported ·"} elapsed time uses the live run clock; the ETA is an estimate and can change substantially for capped, steady-state, replay, or preconditioning work.</div>
        </div>
      </div>

      {cockpit && activeRow && <button className="bph-active-focus" onClick={() => focusRow(activeRow.id)} title="Locate the active row in the job creator">
        <span><small>ACTIVE WORKLOAD · ROW {live.index + 1}</small><b>{activeRow.name || `${activeRow.seq ? "Sequential" : "Random"} ${activeRow.bs >= 1024 * 1024 ? `${(activeRow.bs / (1024 * 1024)).toFixed(0)} MiB` : `${Math.round(activeRow.bs / 1024)} KiB`}`}</b></span>
        <span>{activeRow.read}% read · {100 - activeRow.read}% write</span>
        <span>{activeRow.seq ? "Sequential" : "Random"} · QD {activeRow.qd} × {activeRow.threads} · {activeRow.qd * activeRow.threads} requested OIO</span>
        <i role="img" aria-label={`${activeRow.read}% read mix and ${100 - activeRow.read}% write mix`}><em style={{ width: `${activeRow.read}%` }} /><strong style={{ width: `${100 - activeRow.read}%` }} /></i>
        <small className="dim">Settings snapshot · click to locate in the editor</small>
      </button>}

      <div className="bph-pipeline">
        {STAGES.map((st, i) => {
          const state = i < stageIdx ? "done" : i === stageIdx ? "active" : st.id === "precond" && !hasPrecond ? "skipped" : "pending";
          return (
            <div key={st.id} className={`bph-stage ${state}`}>
              <span className="bph-stage-num">{i < stageIdx ? "✓" : i + 1}</span>
              <div>
                <div className="bph-stage-lbl">{st.label}</div>
                <div className="bph-stage-sub dim">{st.sub}</div>
              </div>
            </div>
          );
        })}
      </div>

      <ol className="bph-live-track" aria-label="Step progress">
        {liveItems.map((item, i) => (
          <li key={item.key} className={`bph-live-step ${item.state}${item.status ? ` ${item.status}` : ""}`} aria-current={item.state === "active" ? "step" : undefined}>
            <span className="bph-live-index">{item.state === "done" ? "✓" : i + 1}</span>
            <b>{item.name}</b>
            <small className="dim">{item.status || (item.state === "active" ? "running" : item.state === "pending" ? "queued" : "done")}{item.eta ? ` · ETA ${item.eta}` : ""}</small>
          </li>
        ))}
      </ol>

      <div className="bph-guide">
        <span className="bw-pill ok">Live Guidance</span>
        <span>{live.error ? live.error : info.guide}</span>
        {live.rows?.[live.index]?.flags?.length ? <ul>{flagLines(live.rows[live.index].flags).map((line) => <li key={line}>{line}</li>)}</ul> : null}
      </div>

      {!live.error && live.prepare == null && live.idle == null && (
        <div className="br-live-block">
          <div className="cb-head"><div className="dk-sub">Live speed and IOPS</div><ChartExport
            scope=".br-live-block"
            formats={["png"]}
            title="Live benchmark throughput and IOPS"
            rows={() => liveRunMetricRows(live.bps, live.iops, 0.1, activeRow?.name ?? live.name ?? live.phase ?? "")}
          /></div>
          <div className="dk-grid br-live">
            <LineChart height={cockpit ? 190 : 110} stepS={0.1} yfmt={spd} series={[{ values: live.bps, color: readColor, label: "speed" }]} />
            <LineChart height={cockpit ? 190 : 110} stepS={0.1} yfmt={fmtNum} series={[{ values: live.iops, color: writeColor, label: "IOPS" }]} />
          </div>
        </div>
      )}

      {live.rows?.length ? (
        <div className="br-runs" style={{ display: "grid", gap: "var(--sp-1)", marginTop: "var(--sp-2)" }}>
          {live.rows.map((row, i) => (
            <div key={i} className="dim small">
              <b>{row.status}</b> · {row.name}
              {row.reason ? ` · ${row.reason}` : ""}
              {row.flags?.length ? ` · ${row.flags.join(", ")}` : ""}
            </div>
          ))}
        </div>
      ) : null}
    </div>
  );
}
