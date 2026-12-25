import { useEffect, useId, useMemo, useRef, useState, type ReactNode } from "react";
import { useTabList } from "../useTabList";
import { BENCHMARKS, LANES, byLane, type Lane } from "../benchmarks/index";
import { api } from "../api";
import { resolveAutoWorkers } from "../benchOio";
import { applyAutoWorkerPatches, newRowIds, observeRows, planAutoWorkers, shouldApplyAutoWorkers, type SeenRows } from "../autoWorkers";
import { droppedKnobs, ENGINE_LIMITS, currentFioOs, engineProfilePatch, engineTuningPatch, estimateSecs, nativeEngineCards, nativeEngineKey, type NativeEngine, type Profile } from "../benchProfile";
import { estimateWriteBudget, profilePreflightNotes } from "../benchReadiness";
import type { DriveInfo, EngineStatus, RawIdentity } from "../types";
import { fmtBytes } from "../format";
import { normDrive } from "../drivePick";
import { summarize, type SummaryProfile, type SummaryTarget } from "../preRunSummary";
import { InfoTip } from "./InfoTip";
import { CategoryChip } from "./CategoryChip";
import { CATEGORY_BY_ID, categoryOf } from "../benchmarks/categories";
import { REVIEWER_WORKFLOWS } from "../benchmarks/reviewer-workflows";
import { shortFileReadProfile, unavailableEngineNames } from "../firstRun";
import { PreRunSummary } from "./PreRunSummary";
import { DrivePrepPanel } from "./DrivePrepPanel";
import { diskName } from "../hostOs";

/** The Benchmark page sections. Only one is shown at a time; the others stay mounted (hidden), so no state is lost. */
export type BenchSection = "setup" | "workloads" | "reviewer" | "compare" | "results";

/** The section each setup anchor lives in, so a jump opens the right screen first. */
export const SECTION_OF_ANCHOR: Record<string, BenchSection> = {
  "bench-target": "setup",
  "bench-engine": "setup",
  "bench-sequence": "setup",
  "bench-review": "setup",
  "bench-workload": "workloads",
  "bench-editor": "workloads",
  "bench-comparison": "compare",
};
import { DownloadIcon } from "./Icons";
import TuningControls from "./TuningControls";

const ENGINE_GUIDE: Record<string, { group: "native" | "external"; title: string; license: string; summary: string; detail: string; url?: string; limits?: string }> = {
  native: {
    group: "native",
    title: "MapIO Native (IOCP / io_uring)",
    license: "Built-in",
    summary: "MapIO's own high-precision async engine: uses Windows I/O Completion Ports (IOCP) on Windows and io_uring on Linux.",
    detail: "Full per-I/O latency histograms (p50–p99.99) and 100 ms throughput traces for detailed analysis.",
  },
  ioring: {
    group: "native",
    title: "MapIO IoRing (Windows 11+)",
    license: "Built-in",
    summary: "Uses Windows kernel submission/completion ring buffers instead of per-request IOCP syscalls.",
    detail: "Reduces CPU overhead at very high 4K IOPS and supports registered buffers/files. Requires Windows 11 22H2+.",
  },
  passthrough: {
    group: "native",
    title: "MapIO NVMe Passthrough (Raw)",
    license: "Built-in",
    summary: "Issues NVMe commands directly to the controller, bypassing the OS filesystem and storage filter stack.",
    detail: "Requires a raw physical target (no mounted volume). Useful for isolating raw controller behavior from NTFS/filter overhead.",
  },
  dstorage: {
    group: "external",
    title: "DirectStorage 1.4 (Windows)",
    license: "Microsoft runtime",
    summary: "Runs read workloads through Microsoft DirectStorage 1.4 (GPU GDeflate / Zstd / GACL / uncompressed).",
    detail: "External Microsoft runtime. Applies DirectStorage to read rows in the Tests table (#5), where you can tune format, destination, staging MiB, and batch size per row alongside block I/O rows.",
  },
  libaio: {
    group: "native",
    title: "MapIO libaio (Linux native AIO)",
    license: "Linux only",
    summary: "Linux kernel native AIO (io_submit / io_getevents), unbuffered I/O with a queue.",
    detail: "Use it to compare queued kernel AIO with io_uring on the same Linux drive.",
    limits: ENGINE_LIMITS.libaio,
  },
  preadv2: {
    group: "native",
    title: "MapIO preadv2 (Linux blocking)",
    license: "Linux only",
    summary: "Linux blocking preadv2/pwritev2 with the RWF flags (hipri, dsync, nowait).",
    detail: "Use it to see the cost of one blocking request at a time and of each RWF flag.",
    limits: ENGINE_LIMITS.preadv2,
  },
  diskspd: {
    group: "external",
    title: "Microsoft DiskSpd",
    license: "MIT License",
    summary: "Microsoft's open-source Windows storage benchmark for unbuffered, write-through, and BypassIO (-SY) validation.",
    detail: "Ideal for verifying MapIO parity on Windows or running full BypassIO comparisons. Open-source under MIT.",
    url: "https://github.com/microsoft/diskspd/releases",
  },
  fio: {
    group: "external",
    title: "fio (Flexible I/O Tester)",
    license: "GPLv2",
    summary: "Industry-standard open-source storage benchmark across Windows and Linux.",
    detail: "Useful for verifying MapIO parity against standard fio job files. Open-source under GPLv2.",
    url: "https://github.com/axboe/fio/releases",
  },
  iometer: {
    group: "external",
    title: "Iometer",
    license: "Intel / GPLv2",
    summary: "Classic open-source storage I/O characterization tool for Windows and Linux.",
    detail: "Useful for cross-checking legacy Iometer CSV/worker profiles and importing results into MapIO Results. Windows may show a UAC prompt on first launch; verify the downloaded file came from the official Iometer package before approving. MapIO imports Iometer output but does not launch or elevate Iometer.",
    url: "https://sourceforge.net/projects/iometer/files/",
  },
  elbencho: {
    group: "external",
    title: "elbencho",
    license: "GPLv3",
    summary: "Open-source multi-threaded storage & AI/ML workload benchmark for local and distributed filesystems.",
    detail: "Suited for multi-file and parallel throughput validation. Open-source under GPLv3.",
    url: "https://github.com/breuner/elbencho/releases",
  },
};

/** The system volume by its name, until the drive check answers: C: on Windows, the root or boot mount on Linux. */
const holdsSystem = (volumes: string[]) => volumes.some((v) => /^C:/i.test(v) || / on \/(boot(\/efi)?)?$/.test(v));

export function BenchSetupWizard({
  drive,
  drives,
  onSelectDrive,
  extraDrives,
  onExtraDrives,
  perDriveMode,
  onPerDriveMode,
  driveProfiles,
  configDrive,
  onConfigDrive,
  onCopyFromPrimary,
  onCopyToAll,
  parallel,
  onParallel,
  rawTarget,
  onRawTarget,
  onConfirmReset,
  rawLock,
  rawIdentity,
  profile,
  onProfile,
  label,
  onLabel,
  unit,
  onUnit,
  engineStatuses,
  selectedEngine,
  onSelectEngine,
  toolPaths,
  onToolPaths,
  keepTracking,
  onKeepTracking,
  driveTelemetry,
  onDriveTelemetry,
  running,
  canStart,
  stopRequested,
  onReviewStart,
  onStop,
  traceBlock,
  section,
  onSection,
  children,
}: {
  drive: string;
  drives: DriveInfo[];
  onSelectDrive: (d: string) => void;
  extraDrives: string[];
  onExtraDrives: (list: string[]) => void;
  perDriveMode: boolean;
  onPerDriveMode: (v: boolean) => void;
  driveProfiles: Record<string, Profile>;
  configDrive: string;
  onConfigDrive: (d: string) => void;
  onCopyFromPrimary: () => void;
  onCopyToAll: () => void;
  parallel: boolean;
  onParallel: (v: boolean) => void;
  rawTarget: { disk_number: number; model: string; serial: string } | null;
  onRawTarget: (v: { disk_number: number; model: string; serial: string } | null) => void;
  onConfirmReset: () => void;
  /** The ERASE lock for a raw write run; it sits right above Start so the run is confirmed where it is launched. */
  rawLock?: ReactNode;
  /** The drive's identity once the read-only query returns for the typed number; null until then. */
  rawIdentity?: RawIdentity | null;
  profile: Profile;
  onProfile: (p: Profile) => void;
  label: string;
  onLabel: (s: string) => void;
  unit: "MB/s" | "MiB/s" | "auto";
  onUnit: (u: "MB/s" | "MiB/s" | "auto") => void;
  engineStatuses: EngineStatus[];
  selectedEngine: string;
  onSelectEngine: (e: string) => void;
  toolPaths: Record<string, string>;
  onToolPaths: (next: Record<string, string>) => void;
  keepTracking: boolean;
  onKeepTracking: (v: boolean) => void;
  driveTelemetry: boolean;
  onDriveTelemetry: (v: boolean) => void;
  running: boolean;
  canStart: boolean;
  stopRequested: boolean;
  onReviewStart: () => void;
  onStop: () => void;
  traceBlock: string | null;
  section: BenchSection;
  onSection: (next: BenchSection) => void;
  children: React.ReactNode;
}) {
  const runNameId = useId();
  const speedUnitId = useId();
  const initialLane = (profile.lane as Lane) || "consumer";
  const [activeLane, setActiveLane] = useState<Lane | "pts" | "reviewer">(LANES.some((l) => l.id === initialLane) ? initialLane : "consumer");
  const [showAllWorkloads, setShowAllWorkloads] = useState(false);
  const [installPrompt, setInstallPrompt] = useState<string | null>(null);
  const [installingTool, setInstallingTool] = useState<string | null>(null);
  const [installMessage, setInstallMessage] = useState<string | null>(null);
  const [physicalCores, setPhysicalCores] = useState<number | null>(null);
  const [autoWorkers, setAutoWorkers] = useState(false);
  const [targetOio, setTargetOio] = useState<number>(256);
  const [showRawDrives, setShowRawDrives] = useState(!!rawTarget);
  const [physicalList, setPhysicalList] = useState<{ n: number; model: string; serial: string; bus?: string; size: number; letters: string[] }[]>([]);
  const [physicalOsMap, setPhysicalOsMap] = useState<Record<number, boolean>>({});
  const [physicalLoading, setPhysicalLoading] = useState(false);

  useEffect(() => {
    if (rawTarget) setShowRawDrives(true);
  }, [rawTarget]);

  useEffect(() => {
    if (!showRawDrives) return;
    let active = true;
    setPhysicalLoading(true);
    void api.physicalDisks()
      .then((list) => {
        if (!active) return;
        setPhysicalList(list);
        void Promise.all(
          list.map((d) =>
            api.drivePrepInfo(d.n, d.serial ?? "")
              .then((info) => [d.n, info.is_boot_system_paging] as const)
              .catch(() => [d.n, holdsSystem(d.letters)] as const),
          ),
        ).then((pairs) => {
          if (!active) return;
          const map: Record<number, boolean> = {};
          for (const [n, isOs] of pairs) map[n] = isOs;
          setPhysicalOsMap(map);
        });
      })
      .catch(() => { if (active) setPhysicalList([]); })
      .finally(() => { if (active) setPhysicalLoading(false); });
    return () => { active = false; };
  }, [showRawDrives]);

  useEffect(() => {
    void api.benchPhysicalCores().then((n) => {
      if (Number.isFinite(n) && n >= 1) setPhysicalCores(Math.floor(n));
    }).catch(() => {});
  }, []);

  // Rows the user edited, and rows that came from a sweep or were added after mount. Auto workers never touches them.
  const ownedRowIds = useRef<Set<string>>(new Set());
  const seenRows = useRef<SeenRows | null>(null);
  // Record what the profile's rows look like. This only observes; it writes nothing except the one case below.
  // A row that is new to the wizard while Auto workers is on (not a sweep, not user-edited) gets auto workers.
  useEffect(() => {
    const added = newRowIds(seenRows.current, profile.rows);
    seenRows.current = observeRows(seenRows.current, ownedRowIds.current, profile.rows);
    if (added.size && shouldApplyAutoWorkers({ autoWorkers, running, cores: physicalCores })) {
      applyAutoWorkers(targetOio, physicalCores as number, added);
    }
  }, [profile.rows]);

  // Auto workers writes only from its own events: toggling it on, changing target OIO, the core count arriving,
  // or a new plain row appearing while it is on. Never writes while a run is active, never from a null core count.
  const applyAutoWorkers = (oio: number, cores: number, onlyIds?: ReadonlySet<string>) => {
    const patches = planAutoWorkers(profile.rows, { oio, cores, protectedIds: ownedRowIds.current, onlyIds });
    if (!patches.length) return;
    const seen = new Map(seenRows.current ?? []);
    for (const p of patches) seen.set(p.id, { qd: p.qd, threads: p.threads });
    seenRows.current = seen;
    onProfile({ ...profile, rows: applyAutoWorkerPatches(profile.rows, patches) });
  };

  // The core-count request can finish after Auto workers was enabled: apply once it arrives. Keyed on the
  // core count only, so profile edits never re-run it.
  useEffect(() => {
    if (!shouldApplyAutoWorkers({ autoWorkers, running, cores: physicalCores })) return;
    applyAutoWorkers(targetOio, physicalCores as number);
  }, [physicalCores]);

  // Auto workers is on but the core count is unknown: Start stays disabled so no run uses a wrong worker count.
  const autoWorkersWaiting = autoWorkers && physicalCores == null;

  const laneBenchmarks = useMemo(
    () => activeLane === "reviewer"
      ? []
      : activeLane === "pts"
      ? BENCHMARKS.filter((b) => b.id.startsWith("pts-") || b.id === "mapio-service-class-mixed" || b.id === "steady-state-random-write" || b.id === "tail-latency")
      : byLane(activeLane),
    [activeLane],
  );
  const activeEngineKey = useMemo(() => {
    const ext = (selectedEngine || "").toLowerCase();
    if (ext.includes("diskspd")) return "diskspd";
    if (ext.includes("fio")) return "fio";
    if (ext.includes("iometer")) return "iometer";
    if (ext.includes("elbencho")) return "elbencho";
    return nativeEngineKey(profile.tuning?.engine);
  }, [selectedEngine, profile.tuning?.engine]);
  const nativeCards = useMemo(() => nativeEngineCards(currentFioOs(), activeEngineKey), [activeEngineKey]);

  const externalStatus = (tool: "diskspd" | "fio" | "iometer" | "elbencho") =>
    engineStatuses.find((s) => s.name.toLowerCase().includes(tool));
  const unavailableEngines = useMemo(
    () => unavailableEngineNames(engineStatuses, toolPaths),
    [engineStatuses, toolPaths],
  );
  const selectedEngineAvailable = useMemo(() => {
    if (activeEngineKey === "diskspd" || activeEngineKey === "fio" || activeEngineKey === "iometer" || activeEngineKey === "elbencho") {
      return !!externalStatus(activeEngineKey)?.available || !!(toolPaths[activeEngineKey]?.trim());
    }
    return true;
  }, [activeEngineKey, engineStatuses, toolPaths]);

  const toggleExtraDrive = (d: string) => {
    if (extraDrives.includes(d)) onExtraDrives(extraDrives.filter((x) => x !== d));
    else onExtraDrives([...extraDrives, d]);
  };

  const hasWrites = profile.rows.some((r) => r.read < 100);
  const estSecs = Math.ceil(estimateSecs(profile));
  // A PTS preset's time without a measured rate is a lower bound (five rounds): shown as "at least", never as "~".
  const estFmt = estSecs < 90 ? `${estSecs} s` : `${Math.round(estSecs / 60)} min`;
  const approx = profile.pts ? "at least " : "~";
  const allTargets = rawTarget
    ? [diskName(rawTarget.disk_number)]
    : drive
      ? [drive, ...extraDrives.filter((d) => normDrive(d) !== normDrive(drive))]
      : [];
  const selectedDriveInfo = drives.find((d) => normDrive(d.d) === normDrive(drive));
  const writeBudget = estimateWriteBudget(profile, rawTarget ? "raw" : "file");
  const readiness = profilePreflightNotes(profile, {
    targetSelected: allTargets.length > 0,
    freeBytes: rawTarget ? null : selectedDriveInfo?.free ?? null,
    fixture: selectedDriveInfo?.label === "Synthetic fixture target (no disk I/O)",
    tracking: keepTracking,
    telemetry: driveTelemetry,
    notApplied: droppedKnobs(profile),
  });
  const writeSummary = writeBudget.totalUpperBoundBytes == null
    ? `${fmtBytes(writeBudget.preparationBytes)} test-span preparation + no finite workload-write ceiling (${writeBudget.unboundedRows.length} unbounded source${writeBudget.unboundedRows.length === 1 ? "" : "s"})`
    : `≤ ${fmtBytes(writeBudget.totalUpperBoundBytes)} total application writes, including preparation`;
  const beforeStartSummary = useMemo(() => {
    const summaryProfile: SummaryProfile = {
      name: profile.name, headline_policy: profile.headline_policy, size_mb: profile.size_mb, secs: profile.secs,
      repeat: profile.repeat, warmup: profile.warmup, unbuffered: profile.unbuffered, write_through: profile.write_through,
      pattern: profile.pattern, affinity: profile.affinity, affinity_start: profile.affinity_start, affinity_list: profile.affinity_list,
      sync_q1: profile.sync_q1, tuning: profile.tuning, sprandom: profile.sprandom,
      rows: profile.rows.map((row) => ({ seq: row.seq, bs: row.bs, read: row.read, qd: row.qd, threads: row.threads, secs: row.secs, ramp: row.ramp, stop: row.stop, stopVal: row.stopVal, delay_s: row.delay_s, pre: row.pre, split_bytes: row.split_bytes })),
    };
    const target: SummaryTarget | null = rawTarget
      ? { kind: "physical", disk_number: rawTarget.disk_number, model: rawTarget.model, serial: rawTarget.serial }
      : selectedDriveInfo
        ? { kind: "file", drive, fs: selectedDriveInfo.fs, freeBytes: selectedDriveInfo.free }
        : null;
    return summarize({
      profile: summaryProfile,
      target,
      unavailableEngines,
      selectedEngineName: ENGINE_GUIDE[activeEngineKey]?.title ?? selectedEngine,
      selectedEngineAvailable,
      estimatedSecs: estSecs,
    });
  }, [profile, rawTarget, selectedDriveInfo, drive, unavailableEngines, activeEngineKey, selectedEngine, selectedEngineAvailable, estSecs]);

  const selectNativeEngine = (eng: NativeEngine) => {
    onSelectEngine("");
    onProfile(engineProfilePatch(profile, eng));
  };

  /** Open the section that holds an anchor, then scroll to it once it is shown. */
  const goTo = (id: string) => {
    const next = SECTION_OF_ANCHOR[id];
    if (next && next !== section) onSection(next);
    window.setTimeout(() => document.getElementById(id)?.scrollIntoView({ behavior: "smooth", block: "start" }), 0);
  };

  const driveTabs = useTabList({
    count: allTargets.length,
    selected: allTargets.findIndex((t) => normDrive(t) === configDrive),
    disabled: () => running,
    onSelect: (i) => onConfigDrive(allTargets[i]),
  });
  const laneIdx = activeLane === "pts" ? LANES.length : LANES.findIndex((l) => l.id === activeLane);
  const laneTabs = useTabList({
    count: LANES.length + 1,
    selected: laneIdx,
    disabled: () => running,
    onSelect: (i) => setActiveLane(i < LANES.length ? LANES[i].id : "pts"),
  });

  return (
    <div className="bw-shell">
      <nav className="bw-jumpbar" aria-label="Jump to a benchmark setup section" hidden={section !== "setup" && section !== "workloads"}>
        <span className="dim small">Jump to</span>
        {[["bench-target", "Target"], ["bench-workload", "Workload"], ["bench-engine", "Engine"], ["bench-sequence", "Job creator"], ["bench-comparison", "A/B plan"], ["bench-review", "Review & start"]].map(([id, label]) => (
          <button key={id} type="button" className="btn" onClick={() => goTo(id)}>{label}</button>
        ))}
      </nav>
      <section className="bw-card dk-box bw-quickstart" aria-label="First-run quick start" hidden={section !== "setup"}>
        <div className="bw-card-head">
          <div className="bw-step-title">
            <span className="bw-step-num">★</span>
            <div>
              <strong>First-run quick start: Short file-read check</strong>
              <span className="dim small">
                Pick a target drive below, then run a ~6 s read-only check (256 MiB temporary test file written once and deleted afterward; standard user permissions).
                {unavailableEngines.length > 0 ? ` Unavailable external tools: ${unavailableEngines.join(", ")}.` : ""}
              </span>
            </div>
          </div>
          <button
            type="button"
            className="btn"
            disabled={running}
            onClick={() => {
              onSelectEngine("");
              onProfile(shortFileReadProfile(profile.tuning));
              onLabel("Short file-read check");
            }}
          >
            Use short file-read check
          </button>
        </div>
      </section>
      {/* Step 1: Target & Multi-Drive */}
      <section id="bench-target" className="bw-card dk-box" hidden={section !== "setup"}>
        <div className="bw-card-head">
          <div className="bw-step-title">
            <span className="bw-step-num">1</span>
            <div>
              <strong>Choose Target Drive(s)</strong>
              <span className="dim small">Pick one drive for an isolated test, or add extra drives for sequential/parallel multi-drive testing.</span>
            </div>
          </div>
          <label className="be-chk bw-raw-toggle">
            <input
              type="checkbox"
              checked={showRawDrives}
              disabled={running}
              onChange={(e) => {
                const next = e.target.checked;
                setShowRawDrives(next);
                if (!next && rawTarget) {
                  onRawTarget(null);
                  onConfirmReset();
                }
              }}
            />
            Raw disk
            <InfoTip
              title="Raw Physical Disk Mode"
              text="Shows physical disks (\\.\PhysicalDriveN on Windows, /dev/nvmeNn1 on Linux) alongside formatted volumes. Targets the whole disk without a filesystem — required for NVMe passthrough. Destructive if writes are enabled (requires the ERASE confirmation)."
            />
          </label>
        </div>

        <div className="bw-drive-grid" role="group" aria-label="Target drives">
          {drives.map((d) => {
            const isPrimary = !rawTarget && normDrive(d.d) === normDrive(drive);
            const isExtra = !rawTarget && extraDrives.some((x) => normDrive(x) === normDrive(d.d));
            return (
              <div key={d.d} className={`bw-drive-card${isPrimary ? " primary" : isExtra ? " extra" : ""}`}>
                <button
                  type="button"
                  className="bw-drive-main"
                  disabled={running}
                  onClick={() => {
                    if (rawTarget) {
                      onRawTarget(null);
                      onConfirmReset();
                    }
                    onSelectDrive(d.d);
                  }}
                >
                  <div className="bw-drive-top">
                    <strong className="mono">{d.d}</strong>
                    <span className="bw-drive-fs">{d.fs || "Volume"}</span>
                    {isPrimary && <span className="bw-pill accent">Primary</span>}
                    {isExtra && <span className="bw-pill">+{extraDrives.indexOf(d.d) + 2}</span>}
                  </div>
                  <span className="bw-drive-label">{d.label || "Local volume"}</span>
                  <span className="dim small mono">{fmtBytes(d.free)} free / {fmtBytes(d.total)}</span>
                </button>
                {drive && !rawTarget && !isPrimary && (
                  <button
                    type="button"
                    className={`bw-add-btn${isExtra ? " on" : ""}`}
                    disabled={running}
                    onClick={() => toggleExtraDrive(d.d)}
                    title={isExtra ? "Remove from multi-drive group" : "Add to multi-drive test group"}
                  >
                    {isExtra ? "✓ Added" : "+ Add to group"}
                  </button>
                )}
              </div>
            );
          })}
          {!drives.length && <div className="dim small">No mounted volumes detected yet.</div>}
        </div>

        {showRawDrives && (
          <div className="bw-raw-section" role="region" aria-label="Physical raw disks">
            <div className="bw-raw-head">
              <strong>Physical Disks (Raw / Direct Access)</strong>
              <div className="bw-raw-legend">
                <span><i style={{ background: "#ef4444" }} />OS / System drive</span>
                <span><i style={{ background: "#eab308" }} />Data drive (formatted)</span>
                <span><i style={{ background: "#22c55e" }} />RAW / Unformatted</span>
              </div>
            </div>
            <div className="bw-drive-grid" role="group" aria-label="Physical raw disks">
              {physicalList.map((disk) => {
                const isSelected = rawTarget?.disk_number === disk.n;
                const isOs = physicalOsMap[disk.n] ?? holdsSystem(disk.letters);
                const hasVols = disk.letters.length > 0;
                const roleClass = isOs ? "raw-os" : hasVols ? "raw-data" : "raw-free";
                const roleLabel = isOs ? "OS Drive" : hasVols ? "Data (Formatted)" : "RAW";
                const pillClass = isOs ? "os" : hasVols ? "data" : "raw-ok";
                const volText = hasVols ? `Volumes: ${disk.letters.join(", ")}` : "Unformatted / no letter";
                return (
                  <div key={`raw-${disk.n}`} className={`bw-drive-card ${roleClass}${isSelected ? " primary" : ""}`}>
                    <button
                      type="button"
                      className="bw-drive-main"
                      disabled={running}
                      onClick={() => {
                        onRawTarget({ disk_number: disk.n, model: disk.model || diskName(disk.n), serial: disk.serial || "" });
                        onConfirmReset();
                      }}
                    >
                      <div className="bw-drive-top">
                        <strong className="mono">{diskName(disk.n)}</strong>
                        <span className={`bw-pill ${pillClass}`}>{roleLabel}</span>
                        {isSelected && <span className="bw-pill accent">Selected</span>}
                      </div>
                      <span className="bw-drive-label">{disk.model || `Disk ${disk.n}`}{disk.bus ? ` · ${disk.bus}` : ""}</span>
                      <span className="dim small mono">{disk.size ? fmtBytes(disk.size) : "Size unknown"} · {volText}</span>
                    </button>
                  </div>
                );
              })}
              {physicalLoading && !physicalList.length && <div className="dim small">Reading physical disks…</div>}
              {!physicalLoading && !physicalList.length && <div className="dim small">No physical disks detected.</div>}
            </div>
          </div>
        )}

        {showRawDrives && rawTarget && (
          <DrivePrepPanel
            diskNumber={rawTarget.disk_number}
            diskModel={rawIdentity?.model || rawTarget.model}
            diskSerial={rawTarget.serial || rawIdentity?.serial || ""}
            diskSize={rawIdentity?.size}
            disabled={running}
            onDone={(assignedLetter) => {
              void api.physicalDisks().then((list) => setPhysicalList(list)).catch(() => {});
              if (assignedLetter) {
                onRawTarget(null);
                onConfirmReset();
                onSelectDrive(assignedLetter);
              }
            }}
          />
        )}

        {!rawTarget && (
          <>

            {drive && extraDrives.length > 0 && (
              <div className="bw-multi-wrap">
                <div className="bw-multi-bar">
                  <span className="small">
                    <strong>Multi-drive group ({allTargets.length} drives):</strong>{" "}
                    <span className="mono">{allTargets.join(" · ")}</span>
                  </span>
                  <div className="bw-multi-mode">
                    <div className="seg" role="group" aria-label="Multi-drive workload assignment">
                      <button type="button" className={!perDriveMode ? "on" : ""} disabled={running} onClick={() => { onPerDriveMode(false); onConfigDrive(drive); }}>
                        Same workload
                      </button>
                      <button type="button" className={perDriveMode ? "on" : ""} disabled={running} onClick={() => onPerDriveMode(true)}>
                        Per-drive workloads
                      </button>
                    </div>
                    <InfoTip
                      title="Per-Drive Workload Assignment"
                      text="Run the same workload on every selected drive for apples-to-apples comparison, or assign a different workload to each drive (e.g. sequential on one, random 4K on another) to test mixed-load contention."
                    />
                    <div className="seg" role="group" aria-label="Multi-drive execution mode">
                      <button type="button" className={!parallel ? "on" : ""} disabled={running} onClick={() => onParallel(false)}>
                        Sequential
                      </button>
                      <button type="button" className={parallel ? "on" : ""} disabled={running} onClick={() => onParallel(true)}>
                        Parallel
                      </button>
                    </div>
                    <InfoTip
                      title="Sequential vs. Parallel Multi-Drive"
                      text="Sequential tests one drive at a time so each drive gets full bus/CPU headroom. Parallel runs all selected drives simultaneously to test PCIe lane contention, shared controllers, and aggregate throughput."
                    />
                  </div>
                </div>
                {perDriveMode && (
                  <div className="bw-drive-tabs" role="tablist" aria-label="Drive configuration tabs">
                    {allTargets.map((targetDrive, i) => {
                      const key = normDrive(targetDrive);
                      const on = key === configDrive;
                      return (
                        <button key={targetDrive} type="button" role="tab" {...driveTabs.tab(i)} aria-selected={on} className={`bw-drive-tab${on ? " on" : ""}`} disabled={running} onClick={() => onConfigDrive(targetDrive)}>
                          <span className="mono">{targetDrive}</span>
                          {key !== normDrive(drive) && driveProfiles[key] && <span className="bw-pill">Own profile</span>}
                        </button>
                      );
                    })}
                    <div className="bw-drive-tab-actions">
                      <button type="button" className="btn ghost" disabled={running || configDrive === normDrive(drive)} onClick={onCopyFromPrimary}>Copy from Primary</button>
                      <button type="button" className="btn ghost" disabled={running} onClick={onCopyToAll}>Copy to All Drives</button>
                    </div>
                    <span className="dim small">Editing <span className="mono">{allTargets.find((t) => normDrive(t) === configDrive) ?? drive}</span> in the Run configuration below.</span>
                  </div>
                )}
              </div>
            )}
          </>
        )}
      </section>

      {/* Step 2: Test Type & Workload Selection */}
      <section id="bench-workload" className="bw-card dk-box" hidden={section !== "setup" && section !== "workloads"}>
        <div className="bw-card-head">
          <div className="bw-step-title">
            <span className="bw-step-num">2</span>
            <div>
              <strong>Select Test Type &amp; Workload</strong>
              <span className="dim small">Choose a category that matches your storage goal, then pick a preset or customize rows in Step 3.</span>
            </div>
          </div>
          <div className="seg bw-lane-tabs" role="tablist" aria-label="Workload categories">
            {LANES.map((lane, i) => (
              <button
                key={lane.id}
                type="button"
                role="tab"
                aria-controls="bench-workload"
                {...laneTabs.tab(i)}
                aria-selected={activeLane === lane.id}
                className={`cat-tab cat-${lane.id}${activeLane === lane.id ? " on" : ""}`}
                title={CATEGORY_BY_ID[lane.id].blurb}
                disabled={running}
                onClick={() => setActiveLane(lane.id)}
              >
                <span className="cat-chip-glyph" aria-hidden="true">{CATEGORY_BY_ID[lane.id].glyph}</span> {lane.title}
              </button>
            ))}
            <button
              type="button"
              role="tab"
              aria-controls="bench-workload"
              {...laneTabs.tab(LANES.length)}
              aria-selected={activeLane === "pts"}
              className={`cat-tab cat-pts${activeLane === "pts" ? " on" : ""}`}
              title={CATEGORY_BY_ID.pts.blurb}
              disabled={running}
              onClick={() => setActiveLane("pts")}
            >
              <span className="cat-chip-glyph" aria-hidden="true">{CATEGORY_BY_ID.pts.glyph}</span> SNIA PTS 2.0.2 tests &amp; MapIO profiles
            </button>
            <button
              type="button"
              role="tab"
              aria-controls="bench-workload"
              aria-selected={activeLane === "reviewer"}
              className={`cat-tab${activeLane === "reviewer" ? " on" : ""}`}
              title="Published reviewer workflows and staged methods"
              disabled={running}
              onClick={() => setActiveLane("reviewer")}
            >
              Reviewer
            </button>
            {activeLane !== "reviewer" && (
              <button
                type="button"
                className="btn ghost"
                style={{ marginLeft: "auto", fontSize: "var(--fs-xs)" }}
                onClick={() => setShowAllWorkloads((v) => !v)}
              >
                {showAllWorkloads ? "Compact (2 rows)" : "Expand all"}
              </button>
            )}
          </div>
        </div>
        {activeLane === "pts" && (
          <div className="bw-pts-note small">
            <strong>SNIA PTS 2.0.2 tests and MapIO profiles:</strong> Include WIPC preconditioning and steady-state convergence windows. Results populate the <strong>PTS report</strong> chart suite and HTML report export in Results. The report lists recorded procedure departures; full SNIA report compliance is not established.
          </div>
        )}

        {activeLane === "reviewer" ? (
          <div className={`bw-workload-grid${showAllWorkloads ? "" : " compact"}`}>
            {REVIEWER_WORKFLOWS.map((wf) => (
              <div key={wf.id} className="bw-workload-card">
                <div className="bw-wl-top">
                  <span className="bw-pill accent">Reviewer</span>
                  <span className="bw-pill mono">{wf.stages.length} stages</span>
                </div>
                <strong className="bw-wl-title">{wf.name}</strong>
                <span className="bw-wl-desc">{wf.summary}</span>
                <div className="bw-wl-foot">
                  <span className="dim small">Staged workflow · {wf.stages.length} steps</span>
                  <button
                    type="button"
                    className="btn bw-wl-add"
                    onClick={() => onSection("reviewer")}
                    title="Open full staged workflow view"
                  >
                    Open stages →
                  </button>
                </div>
              </div>
            ))}
          </div>
        ) : (
        <div className={`bw-workload-grid${showAllWorkloads ? "" : " compact"}`}>
          {laneBenchmarks.map((b) => {
            const active = profile.name === b.name;
            const secs = Math.ceil(estimateSecs(b));
            const hasWrite = b.rows.some((r) => r.read < 100);
            const hasRead = b.rows.some((r) => r.read > 0);
            const rwTag = hasRead && hasWrite ? "Read/Write" : hasWrite ? "Write" : "Read-only";
            const maxQd = Math.max(...b.rows.map((r) => r.qd * r.threads));
            return (
              <div
                key={b.id}
                className={`bw-workload-card cat-card cat-${categoryOf(b).id}${active ? " active" : ""}`}
              >
                <button
                  type="button"
                  className="bw-workload-select"
                  disabled={running}
                  onClick={() => {
                    onProfile({ ...b, tuning: profile.tuning });
                    if (!label.trim() || BENCHMARKS.some((x) => x.name === label)) onLabel(b.name);
                  }}
                >
                  <div className="bw-wl-top">
                    <CategoryChip id={categoryOf(b).id} />
                    <span className="bw-pill mono">{b.rows.length} {b.rows.length === 1 ? "row" : "rows"} · {b.pts ? "at least " : "~"}{secs < 90 ? `${secs}s` : `${Math.round(secs / 60)}m`}</span>
                  </div>
                  <strong className="bw-wl-title">{b.name}</strong>
                  <span className="bw-wl-desc">{b.summary || "Configurable storage workload."}</span>
                </button>
                <div className="bw-wl-foot">
                  <div className="bw-wl-meta mono">
                    <span>{rwTag}</span>
                    <span>QD{maxQd}</span>
                    <span>{b.size_mb >= 1024 ? `${(b.size_mb / 1024).toFixed(0)} GiB` : `${b.size_mb} MiB`}</span>
                  </div>
                  <button
                    type="button"
                    className="btn bw-wl-add"
                    disabled={running}
                    title={`Append all ${b.rows.length} row(s) from "${b.name}" onto the current test flow`}
                    onClick={() => {
                      const appended = b.rows.map((r) => ({ ...r, id: `${r.id}-${crypto.randomUUID().slice(0, 6)}` }));
                      onProfile({
                        ...profile,
                        name: profile.rows.length ? `${profile.name} + ${b.name}` : b.name,
                        rows: [...profile.rows, ...appended],
                      });
                    }}
                  >
                    + Add to flow
                  </button>
                </div>
              </div>
            );
          })}
        </div>
        )}

        <div id="bench-editor" className="bw-adv-body" style={{ marginTop: "var(--sp-3)", paddingTop: "var(--sp-3)", borderTop: "1px solid var(--line)" }}>
          <PreRunSummary summary={beforeStartSummary} />
          {children}
        </div>
      </section>

      {/* Step 3: I/O Engine & Configuration */}
      <section id="bench-engine" className="bw-card dk-box" hidden={section !== "setup"}>
        <div className="bw-card-head">
          <div className="bw-step-title">
            <span className="bw-step-num">3</span>
            <div>
              <strong>Configure I/O Engine &amp; Parameters</strong>
              <span className="dim small">Select MapIO&apos;s native engine or an external reference tool, then tune file size, passes, and caching.</span>
            </div>
          </div>
          <span className="bw-pill accent mono">
            {ENGINE_GUIDE[activeEngineKey]?.title ?? selectedEngine}
          </span>
        </div>

        {/* Progressive I/O Engine & Core Config */}
        <div className="bw-config-split">
          <div className="bw-subpanel">
            <div className="bw-subhead">
              <strong>I/O Engine</strong>
              <InfoTip
                title="MapIO Native vs. External Engines"
                text="MapIO Native uses IOCP (Windows) or io_uring (Linux) directly in Rust for full per-I/O latency histograms and 100 ms traces. External engines can provide independent comparison runs."
              />
            </div>
            <div className="bw-engine-groups">
              <div className="bw-engine-group">
                <span className="bw-group-lbl">MapIO Native (Built-in)</span>
                <div className="bw-engine-list">
                  {nativeCards.map((key) => {
                    const meta = ENGINE_GUIDE[key];
                    const selected = activeEngineKey === key;
                    const linuxOnly = key === "libaio" || key === "preadv2";
                    return (
                      <div key={key} className={`bw-engine-item${selected ? " on" : ""}`}>
                        <button type="button" className="bw-engine-pick" disabled={running} onClick={() => selectNativeEngine(key)}>
                          <span>{meta.title}</span>
                          <span className={`bw-pill ${linuxOnly ? "" : "ok"}`}>{linuxOnly ? "Linux only" : "Built-in"}</span>
                        </button>
                        <InfoTip title={meta.title} text={meta.summary} detail={meta.detail} align="right" />
                        {meta.limits && <span className="bw-engine-limits dim small">{meta.limits}</span>}
                      </div>
                    );
                  })}
                </div>
              </div>
              <div className="bw-engine-group">
                <span className="bw-group-lbl">External Reference Tools</span>
                <div className="bw-engine-list">
                  {(() => {
                    const meta = ENGINE_GUIDE.dstorage;
                    const anyDs = profile.rows.some((r) => r.engine === "dstorage");
                    return (
                      <div key="dstorage" className={`bw-engine-item${anyDs ? " on" : ""}`}>
                        <button
                          type="button"
                          className="bw-engine-pick"
                          disabled={running}
                          onClick={() => {
                            onSelectEngine("");
                            onProfile({
                              ...profile,
                              rows: profile.rows.map((r) =>
                                (!r.step_kind || r.step_kind === "workload") && r.read === 100 && r.stop === "time"
                                  ? {
                                      ...r,
                                      engine: "dstorage",
                                      ds_format: r.ds_format ?? "uncompressed",
                                      ds_destination: r.ds_destination ?? "gpu",
                                      ds_staging_mb: r.ds_staging_mb ?? 128,
                                      ds_batch_size: r.ds_batch_size ?? 32,
                                      ds_sustained: r.ds_sustained ?? true,
                                    }
                                  : r,
                              ),
                            });
                          }}
                        >
                          <span>{meta.title}</span>
                          <span className={`bw-pill ${anyDs ? "ok" : ""}`}>{anyDs ? "Active" : meta.license}</span>
                        </button>
                        <InfoTip title={`${meta.title} (${meta.license})`} text={meta.summary} detail={meta.detail} align="right" />
                      </div>
                    );
                  })()}
                  {(["diskspd", "fio", "iometer", "elbencho"] as const).map((key) => {
                    const meta = ENGINE_GUIDE[key];
                    const st = externalStatus(key);
                    const hasCustomPath = !!(toolPaths[key]?.trim());
                    const available = !!st?.available || hasCustomPath;
                    const selected = activeEngineKey === key;
                    return (
                      <div key={key} className={`bw-engine-item${selected ? " on" : ""}`}>
                        <button
                          type="button"
                          className="bw-engine-pick"
                          disabled={running}
                          onClick={() => {
                            if (available) {
                              onProfile({ ...profile, tuning: engineTuningPatch(profile.tuning, "native") });
                              onSelectEngine(st?.name ?? key);
                            } else {
                              setInstallPrompt(installPrompt === key ? null : key);
                            }
                          }}
                        >
                          <span>{meta.title}</span>
                          <span className={`bw-pill ${available ? "ok" : ""}`}>{available ? "Installed" : meta.license}</span>
                        </button>
                        {!available && (
                          <button
                            type="button"
                            className="bw-dl-btn"
                            title={`Download or configure ${meta.title} (${meta.license})`}
                            onClick={() => setInstallPrompt(installPrompt === key ? null : key)}
                          >
                            <DownloadIcon /> Install
                          </button>
                        )}
                        <InfoTip title={`${meta.title} (${meta.license})`} text={meta.summary} detail={meta.detail} align="right" />
                      </div>
                    );
                  })}
                </div>
              </div>
            </div>

            {installPrompt && ENGINE_GUIDE[installPrompt] && (
              <div className="bw-install-box" role="region" aria-label="External tool setup">
                <div className="bw-install-top">
                  <strong>{ENGINE_GUIDE[installPrompt].title} · {ENGINE_GUIDE[installPrompt].license}</strong>
                  <button type="button" className="btn ghost" onClick={() => { setInstallPrompt(null); setInstallMessage(null); }}>Close</button>
                </div>
                <p className="dim small">
                  {ENGINE_GUIDE[installPrompt].title} is open-source ({ENGINE_GUIDE[installPrompt].license}). Download the official release into MapIO&apos;s local tools folder (keeping its license notice) or set a local path below:
                </p>
                <div className="bw-install-row">
                  <button
                    type="button"
                    className="btn primary"
                    disabled={installingTool === installPrompt}
                    onClick={() => {
                      const id = installPrompt;
                      if (id === "directstorage") {
                        setInstallMessage("DirectStorage must be installed from the DirectStorage panel, where you accept its licence.");
                        return;
                      }
                      setInstallingTool(id);
                      setInstallMessage(`Downloading ${ENGINE_GUIDE[id].title}…`);
                      void api.benchInstallTool(id, true)
                        .then((res) => {
                          onToolPaths({ ...toolPaths, [id]: res.executable_path });
                          setInstallMessage(`Installed to ${res.executable_path} (${res.license}).`);
                        })
                        .catch((err) => setInstallMessage(String(err)))
                        .finally(() => setInstallingTool(null));
                    }}
                  >
                    <DownloadIcon /> {installingTool === installPrompt ? "Downloading…" : `Accept ${ENGINE_GUIDE[installPrompt].license} & Download`}
                  </button>
                  <input
                    className="be-in grow"
                    placeholder={`Or paste local path to ${installPrompt} executable`}
                    value={toolPaths[installPrompt] ?? ""}
                    onChange={(e) => onToolPaths({ ...toolPaths, [installPrompt]: e.target.value })}
                  />
                </div>
                {installMessage && <div className="small dim" role="status">{installMessage}</div>}
              </div>
            )}
          </div>

          <div className="bw-subpanel">
            <div className="bw-subhead">
              <strong>Core I/O Parameters</strong>
              <InfoTip
                title="Core Parameters"
                text="Run label, units and options below apply to this run. Edit profile settings in the detailed workload editor."
              />
            </div>
            <div className="bw-params-grid">
              <label className="bw-field" htmlFor={runNameId}>
                <span className="bw-lbl">Run name <InfoTip text="Optional label saved in Results so you can identify this run later." /></span>
                <input id={runNameId} className="be-in" value={label} onChange={(e) => onLabel(e.target.value)} placeholder={profile.name} disabled={running} />
              </label>
              <label className="bw-field" htmlFor={speedUnitId}>
                <span className="bw-lbl">Speed unit <InfoTip text="Decimal MB/s (1000²) matches drive spec sheets. Binary MiB/s (1024²) matches OS file sizes." /></span>
                <select id={speedUnitId} className="be-in" value={unit} onChange={(e) => onUnit(e.target.value as "MB/s" | "MiB/s" | "auto")}>
                  <option value="MB/s">MB/s (decimal, 1000²)</option>
                  <option value="MiB/s">MiB/s (binary, 1024²)</option>
                  <option value="auto">Automatic</option>
                </select>
              </label>
              <label className="bw-field">
                <span className="bw-lbl">Pre-pass TRIM <InfoTip title="TRIM / Deallocate Before Pass" text="Deallocates the selected share (0–100%) of the test file before each pass (FSCTL_FILE_LEVEL_TRIM / punch-hole) so the SSD controller sees fresh trimmed blocks." /></span>
                <select
                  className="be-in"
                  aria-label="Pre-pass TRIM"
                  disabled={running}
                  value={profile.trim_prealloc_opt_in ? String(profile.rows.find((r) => !r.step_kind || r.step_kind === "workload")?.trim_pct ?? 100) : "0"}
                  onChange={(e) => {
                    const pct = Number(e.target.value) || 0;
                    onProfile({
                      ...profile,
                      trim_prealloc_opt_in: pct > 0,
                      rows: profile.rows.map((r) => r.step_kind && r.step_kind !== "workload" ? r : ({ ...r, trim_pct: pct > 0 ? pct : undefined })),
                    });
                  }}
                >
                  <option value="0">Off (no TRIM)</option>
                  <option value="25">25% of test file</option>
                  <option value="50">50% of test file</option>
                  <option value="100">100% of test file</option>
                </select>
              </label>
            </div>
            <div className="bw-checks-row">
              <label className="be-chk">
                <input type="checkbox" checked={!!profile.no_retest} disabled={running} onChange={(e) => onProfile({ ...profile, no_retest: e.target.checked })} />
                Skip stall retest
                <InfoTip text="Prevents MapIO from automatically retesting a row whose slowest 100 ms window dips below 70% of average." />
              </label>
              <label className="be-chk">
                <input type="checkbox" checked={keepTracking} disabled={running} onChange={(e) => onKeepTracking(e.target.checked)} />
                Keep live tracking
                <InfoTip text="Normally paused during benchmarks to avoid measurement interference. Turning this on marks the run." />
              </label>
              <label className="be-chk">
                <input type="checkbox" checked={driveTelemetry} disabled={running} onChange={(e) => onDriveTelemetry(e.target.checked)} />
                Drive telemetry
                <InfoTip text="Polls NVMe SMART/OCP health logs (temperature, throttling, write amplification) once per second during the run." />
              </label>
            </div>

            <div className="bw-engine-options">
            <div className="bw-subhead"><strong>{ENGINE_GUIDE[activeEngineKey]?.title ?? selectedEngine} options</strong></div>
            <details key={activeEngineKey} className="bw-engine-advanced">
              <summary>Unlock advanced options for {ENGINE_GUIDE[activeEngineKey]?.title ?? selectedEngine}</summary>
              {ENGINE_GUIDE[activeEngineKey]?.group === "external" ? (
                <div className="be-row" style={{ paddingTop: "var(--sp-3)" }}>
                  <label>Executable path <input className="be-in" style={{ width: 320, maxWidth: "100%" }} disabled={running} placeholder="Search PATH" value={toolPaths[activeEngineKey] ?? ""} onChange={(e) => onToolPaths({ ...toolPaths, [activeEngineKey]: e.target.value })} /></label>
                  <span className="dim small">MapIO records the selected tool and its run settings with the result.</span>
                </div>
              ) : <>
            <div className="be-row" style={{ flexWrap: "wrap", gap: "var(--sp-3)", marginBottom: "var(--sp-2)" }}>
              <label className="be-chk" title="Always scale workers to all physical cores first, then distribute target OIO into per-worker QD (threads = physical_cores, qd = max(1, ceil(OIO / physical_cores)))">
                <input
                  type="checkbox"
                  checked={autoWorkers}
                  disabled={running}
                  onChange={(e) => {
                    const on = e.target.checked;
                    setAutoWorkers(on);
                    if (shouldApplyAutoWorkers({ autoWorkers: on, running, cores: physicalCores })) applyAutoWorkers(targetOio, physicalCores as number);
                  }}
                />
                Auto workers ({physicalCores ?? "detecting…"} physical cores)
              </label>
              {autoWorkers && (
                <label title="Target aggregate outstanding I/Os (threads × QD)">
                  Target OIO
                  <input
                    className="be-in mono"
                    style={{ width: 68 }}
                    type="number"
                    min={1}
                    disabled={running}
                    value={targetOio}
                    onChange={(e) => {
                      const nextOio = Math.max(1, Number(e.target.value) || 1);
                      setTargetOio(nextOio);
                      if (shouldApplyAutoWorkers({ autoWorkers: true, running, cores: physicalCores })) applyAutoWorkers(nextOio, physicalCores as number);
                    }}
                  />
                  <span className="dim small mono" style={{ marginLeft: "var(--sp-2)" }}>
                    {physicalCores == null
                      ? "→ detecting physical cores…"
                      : `→ ${resolveAutoWorkers(targetOio, physicalCores).threads} workers × QD${resolveAutoWorkers(targetOio, physicalCores).qd}`}
                  </span>
                </label>
              )}
            </div>
            <TuningControls profile={profile} onChange={onProfile} disabled={running} selectedNativeEngine={activeEngineKey as NativeEngine} />
              </>}
            </details>
            </div>
          </div>

        </div>

      </section>

      {/* Always-Visible Review & Start Bar */}
      <section id="bench-review" className="bw-launch-bar dk-box" hidden={section !== "setup" && section !== "workloads"}>
        <div className="bw-launch-summary">
          <div className="bw-sum-item">
            <span className="bw-sum-k">Target</span>
            <strong className="mono">{allTargets.length ? `${allTargets.join(", ")}${allTargets.length > 1 ? ` (${parallel ? "parallel" : "sequential"})` : ""}` : "Not selected"}</strong>
          </div>
          <div className="bw-sum-item">
            <span className="bw-sum-k">Workload</span>
            <strong>{profile.name} · {profile.rows.length} rows · {approx}{estFmt}</strong>
          </div>
          <div className="bw-sum-item">
            <span className="bw-sum-k">Engine</span>
            <strong>{ENGINE_GUIDE[activeEngineKey]?.title ?? selectedEngine}</strong>
          </div>
          <div className="bw-sum-item">
            <span className="bw-sum-k">Write estimate</span>
            <strong className={hasWrites ? "write" : ""}>
              {writeSummary}
            </strong>
          </div>
          <div className="bw-sum-item">
            <span className="bw-sum-k">Duration &amp; permissions</span>
            <strong>{approx}{estFmt} · {beforeStartSummary.permissions}</strong>
          </div>
          {unavailableEngines.length > 0 && (
            <div className="bw-sum-item">
              <span className="bw-sum-k">Unavailable engines</span>
              <strong className="dim">{unavailableEngines.join(", ")}</strong>
            </div>
          )}
        </div>
        <div className="bw-readiness" role="region" aria-label="Run readiness and effects">
          <strong>Before you start</strong>
          <ul>
            {readiness.map((item, index) => (
              <li key={`${item.title}-${index}`} className={`bw-readiness-${item.level}`}>
                <b>{item.title}:</b> {item.detail}
              </li>
            ))}
          </ul>
        </div>
        <div className="bw-launch-cta">
          {!running && !allTargets.length && <span className="br-target need">Select a target drive in Step 1</span>}
          {!running && traceBlock && <span className="br-target need" role="alert">{traceBlock}</span>}
          {!running && rawLock}
          {running ? (
            <button className="btn danger" disabled={stopRequested} onClick={onStop}>
              {stopRequested ? "Stop requested…" : "Stop benchmark"}
            </button>
          ) : (
            <fieldset disabled={autoWorkersWaiting} style={{ border: 0, padding: 0, margin: 0, minWidth: 0, display: "contents" }}>
              {autoWorkersWaiting && <span className="br-target need" role="alert">Auto workers: waiting for the physical core count. Start is off until it is known.</span>}
              <button className="btn primary bw-start-btn" disabled={!canStart} onClick={onReviewStart}>
                Review &amp; Start · {profile.rows.length} tests ({approx}{estFmt})
              </button>
            </fieldset>
          )}
        </div>
      </section>
    </div>
  );
}
