import { invoke } from "@tauri-apps/api/core";
import type { DpEvent, DpPlan, DpSettings } from "./driveProfile";
import type { ProbeSnapshot } from "./probe";
import type { DriveDriver, DriveStack, RawIdentity } from "./types";
import linuxE18Probe from "../scripts/checks/fixtures/probe/sample-linux-probe.json" with { type: "json" };
import gProbe from "../scripts/checks/fixtures/probe/sample-win-probe.json" with { type: "json" };
import previewNative from "../scripts/checks/fixtures/compare/sample-win-native-result.json" with { type: "json" };
import previewMapA from "../scripts/checks/fixtures/compare/sample-old-01.json" with { type: "json" };
import previewBurst from "../scripts/checks/fixtures/burst/sample-burst.json" with { type: "json" };
import previewMapB from "../scripts/checks/fixtures/compare/sample-old-07.json" with { type: "json" };

/** A whole block disk from Linux /sys/block: `dev` is the probe's disk argument (/dev/nvme0n1). */
export interface BlockDisk {
  name: string;
  dev: string;
  model: string;
  size: number;
  serial?: string;
  bus?: string;
  link_speed?: string;
  removable?: boolean;
  driver?: DriveDriver;
}
/** A Windows physical disk returned by `physical_disks` (disk::identify_fast). */
export interface PhysicalDiskInfo {
  n: number;
  model: string;
  serial: string;
  fw?: string;
  bus: string;
  link: string;
  protocol: string;
  size: number;
  letters: string[];
  driver?: DriveDriver;
}
export interface DrivePrepInfo {
  disk_number: number;
  model: string;
  serial: string;
  size: number;
  is_boot_system_paging: boolean;
  has_formatted_volume: boolean;
}
export interface DrivePrepResult {
  disk_number: number;
  action: string;
  assigned_letter: string | null;
  message: string;
}
import type { SeriesRequest, SeriesResponse } from "./charts/contracts";
import type { LinuxDiskCounters, LinuxGpuAdapters, LinuxGpuFrame, LinuxMemoryFrame } from "./types";
import { listen } from "@tauri-apps/api/event";
import type {
  Alert,
  DriveTick,
  FNode,
  FeedEv,
  Frame,
  HistoryFrame,
  PresetInfo,
  Settings,
  Status,
  TpPoint,
  Tops,
  ViewFilters,
  SeriesSet,
  Session,
  Scope,
  RankKind,
  Rankings,
  ChildInfo,
  DriveInfo,
  DiskFrame,
  DiskHistoryResult,
  DiskSec,
  BenchConfig,
  BenchEvent,
  EngineStatus,
  BenchRun,
  MethodInfo,
  BenchRunSummary,
  BenchResult,
  TuningItem,
  SysAlerts,
  SysFrame,
  SysHistPoint,
  SysProcHistPoint,
  FsEntry,
  DirSize,
} from "./types";
import { DEFAULT_FILTERS } from "./types";
import type { HealthCounters, HistoryState, OfflineNotice, RunDiff, DsProbe, FormatMarker, SectorChangeReport, SectorState, TrimEffectResult } from "./types";

export const inTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

type Unlisten = () => void;

/** Preview only: one allowed Phison drive (the capture drive's Identify) and a synthetic info page, no real bytes. */
const PHISON_PREVIEW_DISK = 1;
const phisonPreviewProbe = { ...linuxE18Probe, disk_number: PHISON_PREVIEW_DISK, identify: { ...linuxE18Probe.identify, vid: 0x1987, model: "E18 B47R Fortis", firmware: "EIFM31.2" } };
function phisonPreviewReport(disk: number): PhisonInfoReport {
  // A short excerpt of the 4096-byte page (the real page is longer): enough to show the layout.
  const page = new Uint8Array(448);
  const put = (at: number, text: string) => [...text].forEach((ch, i) => { page[at + i] = ch.charCodeAt(0); });
  put(396, "PS5018-E18");
  put(410, "EIFM31.200");
  page[377] = 2;
  page[378] = 1;
  const raw_hex = [...page].map((v) => v.toString(16).padStart(2, "0")).join("");
  return {
    platform: "windows",
    disk,
    identify: { vid: 0x1987, serial: "preview", model: "E18 B47R Fortis", firmware: "EIFM31.2" },
    exchanges: [
      { step: "check", direction: "out", spsp: "C0h", length: 64, timeout_s: 2 },
      { step: "check", direction: "out", spsp: "C1h", length: 512, timeout_s: 2 },
      { step: "check", direction: "in", spsp: "C3h", length: 16, timeout_s: 2 },
      { step: "info", direction: "out", spsp: "C0h", length: 64, timeout_s: 30 },
      { step: "info", direction: "in", spsp: "C2h", length: 4096, timeout_s: 30 },
      { step: "info", direction: "in", spsp: "C3h", length: 16, timeout_s: 30 },
    ],
    info: {
      controller_part: "PS5018-E18",
      firmware: "EIFM31.2",
      security_level: 2,
      security_level_name: "Default",
      protection_state: 1,
      protection_state_name: "Default",
      raw_hex,
    },
    not_sent: ["MemRead (subcommand A0h)", "Identify-style D2h read with CDW12 06FFh", "any write, Format, sanitize, firmware or lock command", "close or lock-back step"],
  };
}

/** Raw whole-disk target of a drive profile (Windows). The disk is found by serial; the ERASE confirmation (exact text) confirms the erase. */
/** Rust `purge::EraseChoice`: the NVMe command behind one erase. */
export type EraseChoice = "format" | "format_crypto" | "sanitize_block" | "sanitize_crypto";
/** Rust `purge::EraseOption`: one erase the drive offers. `experimental` is set until it is proven on a real drive on this system. */
export interface EraseOption { id: EraseChoice; label: string; command: string; estimate_s?: number | null; experimental?: string | null }
/** Rust `purge::EraseOptions`: what the drive offers, and why the rest is not offered. */
export interface EraseOptions { model: string; serial: string; firmware: string; options: EraseOption[]; not_offered: string[] }
/** Rust `secure_erase::EraseReport`. */
export interface EraseReport { label: string; seconds: number; details: string[]; experimental?: string | null }
export interface RawTargetCfg { disk_number: number; serial: string; confirm_token?: string | null; purge_first: boolean; erase?: EraseChoice }

/** Phison E18 info read (src-tauri probe/phison_info.rs). Read only; fixed bytes only. */
export interface PhisonInfoReport {
  platform: string;
  disk: number;
  identify: { vid: number; serial: string; model: string; firmware: string };
  exchanges: { step: string; direction: string; spsp: string; length: number; timeout_s: number }[];
  info: {
    controller_part: string | null;
    firmware: string | null;
    /** Byte 377; null when the page is too short. */
    security_level: number | null;
    /** Name of security_level for a known value; null for any other value. */
    security_level_name: string | null;
    /** Byte 378; null when the page is too short. */
    protection_state: number | null;
    /** Name of protection_state for a known value; null for any other value. */
    protection_state_name: string | null;
    raw_hex: string;
  };
  not_sent: string[];
}

export interface Api {
  status(): Promise<Status>;
  setView(focus: string, depth?: number): Promise<void>;
  getSettings(): Promise<Settings>;
  setSettings(s: Settings): Promise<boolean>;
  noisePresets(): Promise<PresetInfo[]>;
  getFilters(): Promise<ViewFilters>;
  setFilters(f: ViewFilters): Promise<void>;
  historyFrame(t: number, focus: string): Promise<HistoryFrame>;
  timeline(from: number, to: number, step: number): Promise<{ points: TpPoint[]; oldest: number | null }>;
  /** growth: each bin becomes the bytes moved up to and including it (running totals). */
  series(focus: string, from: number, to: number, step: number, top?: number, growth?: boolean): Promise<SeriesSet>;
  search(q: string): Promise<{ paths: string[]; procs: string[] }>;
  openPath(p: string): Promise<void>;
  revealPath(p: string): Promise<void>;
  showProperties(p: string): Promise<void>;
  procIcon(name: string, exe?: string | null): Promise<string | null>;
  relaunchAdmin(): Promise<boolean>;
  resetSession(): Promise<void>;
  setScope(scope: Scope): Promise<void>;
  rankings(scope: Scope, kind: RankKind, focus: string, n?: number): Promise<Rankings>;
  rankingsAll(scope: Scope, focus: string, n?: number): Promise<{ folders: Rankings; files: Rankings; procs: Rankings; drives: Rankings }>;
  children(path: string): Promise<ChildInfo[]>;
  drives(): Promise<DriveInfo[]>;
  onFrame(cb: (f: Frame) => void): Promise<Unlisten>;
  onTops(cb: (t: Tops) => void): Promise<Unlisten>;
  onTicks(cb: (t: [number, DriveTick[]][]) => void): Promise<Unlisten>;
  onAlert(cb: (a: Alert) => void): Promise<Unlisten>;
  onDisks(cb: (d: DiskFrame[]) => void): Promise<Unlisten>;
  /** The Disks view as it was at `t` (ms), for timeline replay. */
  diskHistory(t: number): Promise<DiskHistoryResult>;
  tuningReport(): Promise<TuningItem[]>;
  endProcess(pid: number, name: string): Promise<void>;
  /** Process names the backend refuses to end (lower case, e.g. "svchost.exe"). */
  protectedProcesses(): Promise<string[]>;
  notify(title: string, body: string): Promise<void>;
  /** What must keep its pace while the window cannot be seen: a workload recording, and the memory and graphics alerts. */
  setBackgroundNeeds(recording: boolean, alerts: SysAlerts): Promise<void>;
  /** Memory and graphics alerts judged by the backend while the window cannot be seen. */
  onSysAlerts(cb: (active: { id: string; text: string }[]) => void): Promise<Unlisten>;
  sysHistory(fromSec: number, toSec: number): Promise<SysHistPoint[]>;
  sysProcHistory(name: string, fromSec: number, toSec: number): Promise<SysProcHistPoint[]>;
  fsList(path: string): Promise<FsEntry[]>;
  fsDirSizes(path: string): Promise<DirSize[]>;
  linuxMemorySnapshot(): Promise<LinuxMemoryFrame>;
  linuxGpuClients(): Promise<LinuxGpuFrame>;
  linuxGpuAdapters(): Promise<LinuxGpuAdapters>;
  /** /proc/diskstats rows for the Linux Disks view (linux_disk_snapshot). */
  linuxDiskSnapshot(): Promise<LinuxDiskCounters[]>;
  displayAutostartGet(): Promise<boolean>;
  displayAutostartSet(enabled: boolean): Promise<boolean>;
  onSys(cb: (f: SysFrame) => void): Promise<Unlisten>;
  benchEngineStatus(toolPaths?: Record<string, string>): Promise<EngineStatus[]>;
  benchPhysicalCores(): Promise<number>;
  benchIsWin11Plus(): Promise<boolean>;
  /** Read-only identity (model, serial, size) of a physical drive number, for the raw-target lock. Opens nothing for writing. */
  benchRawIdentity(diskNumber: number): Promise<RawIdentity>;
  /** Read-only list of all physical disks independent of live ETW capture. */
  physicalDisks(): Promise<PhysicalDiskInfo[]>;
  drivePrepInfo(diskNumber: number, serial: string): Promise<DrivePrepInfo>;
  drivePrepClean(diskNumber: number, serial: string, confirmToken: string): Promise<DrivePrepResult>;
  drivePrepFormat(diskNumber: number, serial: string, fs: string, label: string, letter: string | null, confirmToken: string): Promise<DrivePrepResult>;
  benchInstallTool(tool: string, acceptLicense: boolean): Promise<{ tool: string; executable_path: string; license: string; notice_path: string }>;
  benchStart(config: BenchConfig, reviewedProfile?: unknown): Promise<void>;
  /** The reviewer methods MapIO can copy (CrystalDiskMark, ATTO, AS SSD, Anvil ...). */
  benchMethods(): Promise<MethodInfo[]>;
  /** The run config a reviewer method gives for a drive and profile; the editor takes its tests and settings from it. */
  benchMethodConfig(id: string, drive: string, sizeMb: number, profile: string): Promise<BenchConfig>;
  /** The opt-in TRIM-effect check on a folder (never started by anything but an explicit Run in the panel). */
  benchTrimEffect(folder: string, sizeBytes: number, delayS?: number): Promise<TrimEffectResult>;
  /** The same profile on several drives (mounted drives or folders): one after another, or all at the same time. */
  benchStartMulti(config: BenchConfig, drives: string[], parallel: boolean, expectedTargetIdentities?: Record<string, string>, perDriveConfigs?: Record<string, BenchConfig>): Promise<void>;
  /** The run given on the command line (mapio.exe --run-config <file>), once; null when none. */
  benchLaunchConfig(): Promise<BenchConfig | null>;
  benchStop(): Promise<void>;
  /** Drive profile: what a run would write (byte budget, time, wear), or the reason it is refused. Writes nothing. */
  driveProfilePlan(target: string, fills: number, recovery?: boolean, raw?: RawTargetCfg | null, settings?: DpSettings | null): Promise<DpPlan>;
  /** Starts the profile; call only after the user confirmed the plan. Progress arrives on onDriveProfile. */
  driveProfileStart(target: string, fills: number, startState: string | null, confirmed: boolean, token: string, recovery?: boolean, qd1Probe?: boolean, powerLog?: string | null, raw?: RawTargetCfg | null, settings?: DpSettings | null): Promise<void>;
  onDriveProfile(cb: (e: DpEvent) => void): Promise<Unlisten>;
  archivePercentileReport(paths: string[]): Promise<unknown>;
  compareFreshVsUsed(freshPath: string, usedPath: string): Promise<unknown>;
  benchHistory(before?: number, count?: number): Promise<BenchRun[]>;
  /** The run list without the runs' bodies (status, label, size...): cheap to poll. */
  benchSummaries(): Promise<BenchRunSummary[]>;
  /** One whole saved run, or null when it is not stored. */
  benchRun(id: number): Promise<BenchRun | null>;
  /** A run's series file (telemetry, bins or persec.csv) cut to a window and split into at most maxPoints buckets, never capped. */
  benchSeries(req: SeriesRequest): Promise<SeriesResponse>;
  /** The same for a .jsonl/.csv file at an absolute path the user picked. */
  benchSeriesPath(path: string, fromS?: number, toS?: number, maxPoints?: number, lines?: "bins" | "sec"): Promise<SeriesResponse>;
  benchDelete(id: number): Promise<BenchRun[]>;
  onBench(cb: (e: BenchEvent) => void): Promise<Unlisten>;
  onBenchSaveError(cb: (error: string) => void): Promise<Unlisten>;
  installPawnio(): Promise<string>;
  /** Capture and disk-session counters for the health strip. */
  health(): Promise<HealthCounters>;
  historyState(): Promise<HistoryState>;
  /** What the look at start found about disks MapIO may have left offline (it never brings a disk online). */
  offlineNotices(): Promise<OfflineNotice[]>;
  formatMarkers(): Promise<FormatMarker[]>;
  verifyAndBringOnline(serial: string): Promise<string>;
  /** The secure erases the drive offers. Read only. */
  eraseOptions(diskNumber: number, serial: string): Promise<EraseOptions>;
  /** Erases the whole drive; returns when the drive's own log says it is done. */
  secureErase(diskNumber: number, serial: string, erase: EraseChoice, confirmToken: string): Promise<EraseReport>;
  onSecureErase(cb: (text: string) => void): Promise<Unlisten>;
  sectorChangeState(diskNumber: number, serial: string): Promise<SectorState | null>;
  changeSectorSize(diskNumber: number, serial: string, confirmToken: string, targetLbaf: number): Promise<SectorChangeReport>;
  /** Manual history compaction; resolves with a summary, rejects with the reason. */
  historyCompact(): Promise<string>;
  /** Differences between two saved runs (by id) that make them not comparable. */
  benchCompare(a: number, b: number): Promise<RunDiff[]>;
  /** Probe DirectStorage 1.4 availability, D3D12 adapters, and optional BypassIO state. */
  dsProbe(drive?: string): Promise<DsProbe>;
  /** Query Windows BypassIO state for a drive letter (e.g. "G:"). */
  bypassioState(drive: string): Promise<string>;
  /**
   * Read-only drive snapshot (Identify, SMART, features) for a drive letter or NVMe name. A bare disk with no volume
   * passes `disk` instead: a Windows disk number, or /dev/nvmeXnY on Linux. Never writes.
   */
  probeDrive(target: string, disk?: string): Promise<ProbeSnapshot>;
  /** Guarded NVMe Format / Sanitize preflight check (evaluates authorize() gates without sending). */
  probePurgePreflight(req: PurgePreflightInput): Promise<PurgePreflightResult>;
  /** Advanced, read only: Phison E18 info page through the vendor tunnel. Refused unless `optIn` is true. */
  phisonInfoRead(disk: number, optIn: boolean): Promise<PhisonInfoReport>;
  /** Linux: the whole disks in /sys/block (no volume needed). Empty or an error on Windows. */
  blockDisks(): Promise<BlockDisk[]>;
  /** Filters, host memory and links of one drive: its disk number on Windows, its /dev name on Linux. */
  driveStack(target: string, model: string, serial: string): Promise<DriveStack>;
}

export type PurgePreflightInput = {
  device_serial: string;
  device_model: string;
  /** The confirmation word the user typed: exactly "ERASE". The backend refuses any other value. */
  confirm_token: string;
  method: "sanitize_block" | "sanitize_crypto" | "sanitize_overwrite" | "format_user_data" | "format_crypto";
  nsid: number;
  lbaf?: number;
  passes?: number;
  pattern?: number;
  sanicap: number;
  fna: number;
  oacs: number;
  nn: number;
  flbas_index: number;
  ms: number;
  pi_enabled: boolean;
  not_system_disk: boolean;
  no_mounted_volumes: boolean;
};

export type PurgePreflightResult = {
  authorized: boolean;
  reason: string;
  opcode?: number | null;
  nsid?: number | null;
  cdw10?: number | null;
  cdw11?: number | null;
  note: string;
};

const tauriApi: Api = {
  status: () => invoke("status"),
  setView: (focus, depth) => invoke("set_view", { focus, depth }),
  getSettings: () => invoke("get_settings"),
  setSettings: (settings) => invoke("set_settings", { settings }),
  noisePresets: () => invoke("noise_presets"),
  getFilters: () => invoke("get_filters"),
  setFilters: (filters) => invoke("set_filters", { filters }),
  historyFrame: (t, focus) => invoke("history_frame", { t, focus }),
  timeline: (from, to, step) => invoke("timeline", { from, to, step }),
  series: (focus, from, to, step, top, growth) => invoke("series", { focus, from, to, step, top: top ?? null, growth: growth ?? false }),
  search: (q) => invoke("search", { q }),
  openPath: (path) => invoke("open_path", { path }),
  revealPath: (path) => invoke("reveal_path", { path }),
  showProperties: (path) => invoke("show_properties", { path }),
  procIcon: (name, exe) => invoke("proc_icon", { name, exe: exe ?? null }),
  relaunchAdmin: () => invoke("relaunch_admin"),
  resetSession: () => invoke("reset_session"),
  setScope: (scope) => invoke("set_scope", { scope }),
  rankings: (scope, kind, focus, n) => invoke("rankings", { scope, kind, focus, n: n ?? null }),
  rankingsAll: (scope, focus, n) => invoke("rankings_all", { scope, focus, n: n ?? null }),
  children: (path) => invoke("children", { path }),
  drives: () => invoke("drives"),
  onFrame: (cb) => listen<Frame>("frame", (e) => { (window as unknown as Record<string, unknown>).__lastFrame = e.payload; cb(e.payload); }),
  onTops: (cb) => listen<Tops>("tops", (e) => cb(e.payload)),
  onTicks: (cb) => listen<[number, DriveTick[]][]>("ticks", (e) => cb(e.payload)),
  onAlert: (cb) => listen<Alert>("alert", (e) => cb(e.payload)),
  onDisks: (cb) => listen<DiskFrame[]>("disks", (e) => cb(e.payload)),
  diskHistory: (t) => invoke<DiskHistoryResult>("disk_history", { t }),
  tuningReport: () => invoke("tuning_report"),
  endProcess: (pid, name) => invoke("end_process", { pid, name }),
  protectedProcesses: () => invoke("protected_processes"),
  notify: (title, body) => invoke("notify", { title, body }),
  setBackgroundNeeds: (recording, alerts) => invoke("set_background_needs", { recording, alerts }),
  onSysAlerts: (cb) => listen<{ id: string; text: string }[]>("sys-alerts", (e) => cb(e.payload)),
  sysHistory: (from, to) => invoke("sys_history", { from, to }),
  sysProcHistory: (name, from, to) => invoke("sys_proc_history", { name, from, to }),
  fsList: (path) => invoke("fs_list", { path }),
  fsDirSizes: (path) => invoke("fs_dir_sizes", { path }),
  linuxMemorySnapshot: () => invoke("linux_memory_snapshot"),
  linuxGpuClients: () => invoke("linux_gpu_snapshot"),
  linuxGpuAdapters: () => invoke("linux_gpu_adapters"),
  linuxDiskSnapshot: () => invoke<LinuxDiskCounters[]>("linux_disk_snapshot"),
  displayAutostartGet: () => invoke("display_autostart_get"),
  displayAutostartSet: (enabled) => invoke("display_autostart_set", { enabled }),
  onSys: (cb) => listen<SysFrame>("sys", (e) => cb(e.payload)),
  benchEngineStatus: (toolPaths = {}) => invoke("bench_engine_status", { toolPaths }),
  benchPhysicalCores: () => invoke("bench_physical_cores"),
  benchIsWin11Plus: () => invoke<boolean>("bench_is_win11_plus"),
  benchRawIdentity: (diskNumber: number) => invoke("bench_raw_identity", { diskNumber }),
  benchInstallTool: (tool, acceptLicense) => invoke("bench_install_tool", { tool, acceptLicense }),
  // reviewedProfile: the profile an assistant-reviewed start was reviewed with; the backend checks it again before it starts.
  benchStart: (config, reviewedProfile) => invoke("bench_start", { config, reviewedProfile: reviewedProfile ?? null }),
  benchMethods: () => invoke("bench_methods"),
  benchMethodConfig: (id, drive, sizeMb, profile) => invoke("bench_method_config", { id, drive, sizeMb, profile }),
  benchTrimEffect: (folder, sizeBytes, delayS) => invoke("bench_trim_effect", { folder, sizeBytes, delayS }),
  benchStartMulti: (config, drives, parallel, expectedTargetIdentities, perDriveConfigs) =>
    invoke("bench_start_multi", {
      config,
      drives,
      parallel,
      expectedTargetIdentities: expectedTargetIdentities ?? null,
      perDriveConfigs: perDriveConfigs ?? null,
    }),
  benchLaunchConfig: () => invoke("bench_launch_config"),
  benchStop: () => invoke("bench_stop"),
  driveProfilePlan: (target, fills, recovery = false, raw = null, settings = null) => invoke("drive_profile_plan", { target, fills, recovery, raw, settings }),
  driveProfileStart: (target, fills, startState, confirmed, token, recovery = false, qd1Probe = false, powerLog = null, raw = null, settings = null) =>
    invoke("drive_profile_start", { target, fills, recovery, settings, qd1Probe, powerLog, raw, startState, confirmed, token }),
  onDriveProfile: (cb) => listen<DpEvent>("drive_profile", (e) => cb(e.payload)),
  archivePercentileReport: (paths) => invoke("archive_percentile_report", { paths }),
  compareFreshVsUsed: (freshPath, usedPath) => invoke("compare_fresh_vs_used", { freshPath, usedPath }),
  benchHistory: (before, count) => invoke("bench_history", { before, count }),
  benchSummaries: () => invoke("bench_summaries"),
  benchRun: (id) => invoke("bench_run", { id }),
  benchSeries: (req) => invoke("bench_series", { runId: req.runId, file: req.file, fromS: req.fromS ?? null, toS: req.toS ?? null, maxPoints: req.maxPoints ?? null, lines: req.lines ?? null }),
  benchSeriesPath: (path, fromS, toS, maxPoints, lines) => invoke("bench_series_path", { path, fromS: fromS ?? null, toS: toS ?? null, maxPoints: maxPoints ?? null, lines: lines ?? null }),
  benchDelete: (id) => invoke("bench_delete", { id }),
  onBench: (cb) => listen<BenchEvent>("bench", (e) => cb(e.payload)),
  onBenchSaveError: (cb) => listen<string>("bench-save-error", (e) => cb(e.payload)),
  installPawnio: () => invoke("install_pawnio"),
  health: () => invoke("health"),
  historyState: () => invoke("history_state"),
  offlineNotices: () => invoke("offline_notices"),
  formatMarkers: () => invoke("format_markers"),
  verifyAndBringOnline: (serial) => invoke("verify_and_bring_online", { serial }),
  eraseOptions: (diskNumber, serial) => invoke("erase_options", { diskNumber, serial }),
  secureErase: (diskNumber, serial, erase, confirmToken) => invoke("secure_erase", { diskNumber, serial, erase, confirmToken }),
  onSecureErase: (cb) => listen<string>("secure_erase_progress", (e) => cb(e.payload)),
  sectorChangeState: (diskNumber, serial) => invoke("sector_change_state", { diskNumber, serial }),
  changeSectorSize: (diskNumber, serial, confirmToken, targetLbaf) => invoke("change_sector_size", { diskNumber, serial, confirmToken, targetLbaf }),
  historyCompact: () => invoke("history_compact"),
  benchCompare: (a, b) => invoke("bench_compare", { a, b }),
  dsProbe: (drive) => invoke("ds_probe", { drive: drive ?? null }),
  bypassioState: (drive) => invoke("bypassio_state", { drive }),
  probeDrive: (target, disk) => invoke("probe_drive", { target, disk: disk ?? null }),
  probePurgePreflight: (req) => invoke("probe_purge_preflight", { req }),
  phisonInfoRead: (disk, optIn) => invoke<PhisonInfoReport>("phison_info_read", { disk, optIn }),
  blockDisks: () => invoke<BlockDisk[]>("block_disks"),
  driveStack: (target, model, serial) => invoke<DriveStack>("drive_stack", { target, model, serial }),
  physicalDisks: () => invoke<PhysicalDiskInfo[]>("physical_disks"),
  drivePrepInfo: (diskNumber: number, serial: string) => invoke<DrivePrepInfo>("drive_prep_info", { diskNumber, serial }),
  drivePrepClean: (diskNumber: number, serial: string, confirmToken: string) => invoke<DrivePrepResult>("drive_prep_clean", { diskNumber, serial, confirmToken }),
  drivePrepFormat: (diskNumber: number, serial: string, fs: string, label: string, letter: string | null, confirmToken: string) => invoke<DrivePrepResult>("drive_prep_format", { diskNumber, serial, fs, label, letter, confirmToken }),
};

// ---------------------------------------------------------------------------
// Browser preview only: a synthetic feed so the UI can be developed and checked
// outside the desktop app. The desktop build never uses this.
// ---------------------------------------------------------------------------

interface MNode {
  name: string;
  kids?: Map<string, MNode>;
  hr: number;
  hw: number;
  m: number;
  rb: number;
  wb: number;
  ro: number;
  wo: number;
  lt: number;
  pr: Map<string, [number, number, number]>; // weight, read, written
}

let benchStopped = false;
let benchRuns: BenchRun[] = [];
const benchSubs = new Set<(e: BenchEvent) => void>();
/** Mirrors sysmon::PROTECTED for the browser preview. */
const MOCK_PROTECTED = ["system", "registry", "csrss.exe", "lsass.exe", "svchost.exe", "explorer.exe", "dwm.exe", "mapio.exe"];

/** Browser preview only: a drive profile plan for the setup panel. Writes nothing; the overrun and the rest are the typed settings. */
function previewDpPlan(fills: number, raw: RawTargetCfg | null | undefined, settings: DpSettings | null | undefined): DpPlan {
  const pass = 1.8e12;
  const pct = settings?.fill_overrun_pct ?? 0;
  const overrun = Math.floor((pass * pct) / 100 / 1048576) * 1048576;
  const purged = !!raw?.purge_first;
  const settle = purged ? settings?.settle_after_purge_s ?? 0 : 0;
  const planned = pass * fills + overrun;
  return {
    fills,
    bytes_per_fill: pass,
    byte_budget: pass * fills,
    planned_bytes: planned,
    overrun_bytes: overrun,
    settle_after_purge_s: settle,
    raw: !!raw,
    purge_first: purged,
    token: "preview-plan",
    identity: { target: "preview", disk: "PhysicalDrive1", model: "E18 B47R Fortis", serial: "preview", firmware: "EIFM31.2", size_bytes: 2e12 },
    est_secs_fast: planned / 3e9,
    est_secs_slow: planned / 5e8,
    thermal_stop_active: false,
    wear_note: "Preview plan: nothing is written.",
    lane_note: "",
  } as DpPlan;
}

/** Browser preview: `?mock=errors` shows the error paths (not admin, unreadable settings, history off, failed bench). */
const mockErrors = typeof location !== "undefined" && new URLSearchParams(location.search).get("mock") === "errors";
/** The mount points that stand for the preview's drive letters on Linux. */
const LINUX_MOUNTS: Record<string, string> = { "C:": "/", "D:": "/home", "E:": "/mnt/data" };

/** Browser preview only: `?mock=linux` reports a Linux platform so the Linux memory, GPU and settings views render. */
const mockLinux = typeof location !== "undefined" && new URLSearchParams(location.search).get("mock") === "linux";
/** Browser preview: `?mock=unresolved` adds I/O the capture could not resolve to a path ("Unresolved\\<program>"), so the unresolved group renders. */
const mockUnresolved = typeof location !== "undefined" && new URLSearchParams(location.search).get("mock") === "unresolved";
/** Browser preview: `?mock=bigtree` is a fixed 420-folder tree for the 3D Map's performance check (see the tree below). */
const mockBigtree = typeof location !== "undefined" && new URLSearchParams(location.search).get("mock") === "bigtree";
/** Browser preview: `?freeze=1` (and bigtree) stops the feed after a fixed warm-up, so two runs draw the same scene. */
const mockFreeze = typeof location !== "undefined" && (mockBigtree || new URLSearchParams(location.search).get("freeze") === "1");
/** Browser preview: the `?mock=linux` disks as /proc/diskstats lists them (loop devices are major 7 and hidden by default). */
const MOCK_LINUX_DISKS = [
  { major: 259, minor: 0, name: "nvme0n1", reads: 85, writes: 240, readMiBs: 48, writeMiBs: 96 },
  { major: 259, minor: 1, name: "nvme0n1p1", reads: 2, writes: 6, readMiBs: 0.4, writeMiBs: 1.2 },
  { major: 8, minor: 0, name: "sda", reads: 12, writes: 30, readMiBs: 3, writeMiBs: 9 },
  { major: 7, minor: 0, name: "loop0", reads: 0, writes: 1, readMiBs: 0, writeMiBs: 0.1 },
];
const mockLinuxDiskStart = typeof performance !== "undefined" ? performance.now() : 0;
/** Counters grow from page load at the rates above. The wave term keeps them non-decreasing, as the kernel's counters are. */
function mockLinuxDiskSnapshot(): LinuxDiskCounters[] {
  const t = (performance.now() - mockLinuxDiskStart) / 1000;
  return MOCK_LINUX_DISKS.map((d, i) => {
    const grow = (rate: number, offset: number) => Math.round(offset + rate * (t + 2 * Math.sin(t / 5 + i)));
    const reads = grow(d.reads, 412_000 * (i + 1));
    const writes = grow(d.writes, 905_000 * (i + 1));
    const busy = Math.min(900, 40 + d.reads + d.writes);
    const inFlight = Math.max(0, Math.round(1.5 * (1 + Math.sin(t / 3 + i))));
    return {
      major: d.major, minor: d.minor, name: d.name,
      reads, read_sectors: grow(d.readMiBs * 2048, 7_300_000 * (i + 1)), read_ms: grow(d.reads * 0.08, 61_000 * (i + 1)),
      writes, write_sectors: grow(d.writeMiBs * 2048, 14_100_000 * (i + 1)), write_ms: grow(d.writes * 0.12, 188_000 * (i + 1)),
      in_flight: inFlight, io_ms: grow(busy, 2_400_000 * (i + 1)), weighted_io_ms: grow(busy * (1 + inFlight), 6_900_000 * (i + 1)),
    };
  });
}
/** Programs the preview's unresolved I/O is attributed to: a name, or "pid N" when the process image could not be read. */
const MOCK_UNRESOLVED_PROGRAMS = ["svchost.exe", "pid 4312", "pid 9087"];

function mockApi(): Api {
  let mockEvents = 0;
  if (mockErrors && benchRuns.length === 0) {
    // A failure the backend can produce: the run prepared its file and wrote for a while, then a write failed.
    benchRuns = [
      {
        id: 1,
        label: "Failed run (preview)",
        drive: "E:",
        when: Date.now() - 60_000,
        size_mb: 1024,
        secs: 5,
        status: "failed",
        error: "test 2 (SEQ1M Q8T1 write): WriteFile failed: The device is not ready. (os error 21)",
        prepare_bytes_w: 1_073_741_824,
        total_bytes_r: 6_442_450_944,
        total_bytes_w: 2_147_483_648,
        results: [],
      },
    ];
  }
  if (!mockErrors && benchRuns.length === 0) {
    // Preview: historical measurements with identifying details replaced, so the Results views have per-second rows, histograms, per-worker
    // and per-pass records, a QD sweep, and an A/B pair. The drive-map entry reuses a run under the drive-map
    // method, so its volume shows only the cells the fixture ran.
    const asRun = (f: unknown, id: number, label: string): BenchRun => ({ ...(f as BenchRun), id, label, app_version: "preview" });
    benchRuns = [
      asRun(previewNative, 101, "Native 4K sweep (preview)"),
      asRun(previewMapA, 102, "MapIO random mix A (preview)"),
      asRun(previewMapB, 103, "MapIO random mix B (preview)"),
      { ...asRun(previewMapA, 104, "MapIO drive map (preview)"), method: "drive-map" },
      asRun(previewBurst, 105, "Burst protocol, RND4K Q32T16 write (preview)"),
    ];
  }
  let mockHist: HistoryState = mockErrors
    ? { status: "off", size_bytes: 0, data_bytes: 0, cap_bytes: 2 * 2 ** 30, error: "the data folder C:\\Users\\me\\AppData\\Local\\com.eyesonflash.mapio is a link or junction; history and settings are not written", pruned_rows: 0, failed_writes: 0, dropped_msgs: 12, convertible: false, maintenance_pending: false }
    : { status: "ok", size_bytes: 1_029_853_184, data_bytes: 1_610_612_736, oldest_sec: Math.floor(Date.now() / 1000) - 5 * 86400, cap_bytes: 2 * 2 ** 30, pruned_rows: 0, failed_writes: 0, dropped_msgs: 0, convertible: true, maintenance_pending: false };
  const HL = 5000;
  const HM = 600000;
  const root: MNode = { name: "", kids: new Map(), hr: 0, hw: 0, m: 0, rb: 0, wb: 0, ro: 0, wo: 0, lt: 0, pr: new Map() };
  const MOCK_TREE_CAP = 4000;
  let mockTreeSize = 0;
  let last = Date.now();
  let focus = "";
  let depth = 2;
  let frozenResend = true;
  let settings: Settings = {
    heat_half_life_s: 5,
    mass_half_life_s: 600,
    retention_hours: 24,
    area_mode: "speed",
    noise: { pagefile: true, ntfs: true, browser: true, defender: true, indexer: true, svi: true, prefetch: false, logs: false },
    hidden_paths: [],
    watch: [],
    alerts: true,
    theme: "system",
    close_to_tray: true,
  };
  let filters: ViewFilters = DEFAULT_FILTERS;
  let scope: Scope = "session";
  const feed: FeedEv[] = [];
  let feedTotal = 0;
  let feedSent = 0;
  const ticks: [number, DriveTick[]][] = [];
  let lastTick: DriveTick[] = [];
  const tpHist: TpPoint[] = [];
  let secAcc = new Map<string, { r: number; w: number }>();
  const ioHist: { sec: number; p: string; r: number; w: number }[] = [];
  let sess: Session = { since: Date.now(), rb: 0, wb: 0, ro: 0, wo: 0, dl: 0, rn: 0, drives: [] };
  const sessDrives = new Map<string, { rb: number; wb: number }>();
  let curSec = Math.floor(Date.now() / 1000);

  const sources: [string, string, number, number][] = [
    ["C:\\Users\\user\\Projects\\mapio\\node_modules\\.vite\\deps", "node.exe", 0.2, 4],
    ["C:\\Users\\user\\Projects\\mapio\\src-tauri\\target\\debug\\deps", "cargo.exe", 0.85, 6],
    ["C:\\Users\\user\\AppData\\Local\\Microsoft\\Edge\\User Data\\Default", "msedge.exe", 0.6, 3],
    ["C:\\Windows\\System32", "svchost.exe", 0.05, 3],
    ["C:\\Program Files\\Adobe\\Lightroom", "Lightroom.exe", 0.1, 2],
    ["D:\\Games\\SteamLibrary\\steamapps\\common\\Cyber\\archive\\pc\\content", "Game.exe", 0.02, 5],
    ["D:\\Games\\SteamLibrary\\steamapps\\downloading\\1091500", "steam.exe", 0.97, 4],
    ["E:\\Photos\\2026\\Raw", "Lightroom.exe", 0.15, 3],
    ["E:\\Backups\\Weekly", "robocopy.exe", 0.92, 2],
    ["C:\\ProgramData\\Microsoft\\Windows\\WER", "WerFault.exe", 0.9, 1],
  ];
  const exts = [".dll", ".js", ".rlib", ".dat", ".log", ".json", ".pak", ".arw", ".bin", ".sqlite"];
  let burst = 0;

  function decay(v: number, dt: number, hl: number) {
    return v * Math.exp((-dt * Math.LN2) / hl);
  }
  function walk(n: MNode, dt: number) {
    n.hr = decay(n.hr, dt, HL);
    n.hw = decay(n.hw, dt, HL);
    n.m = decay(n.m, dt, HM);
    n.kids?.forEach((k) => walk(k, dt));
  }
  function apply(path: string, proc: string, write: boolean, bytes: number, ts: number) {
    const w = bytes + 4096;
    const touch = (n: MNode) => {
      if (write) {
        n.hw += w;
        n.wb += bytes;
        n.wo++;
      } else {
        n.hr += w;
        n.rb += bytes;
        n.ro++;
      }
      n.m += w;
      n.lt = ts;
      const e = n.pr.get(proc) ?? [0, 0, 0];
      e[0] += w;
      if (write) e[2] += bytes;
      else e[1] += bytes;
      n.pr.set(proc, e);
    };
    touch(root);
    let cur = root;
    for (const c of path.split("\\")) {
      cur.kids ??= new Map();
      let k = cur.kids.get(c);
      if (!k) {
        // The mock's random paths would grow this tree for as long as the page stays open (about 2 MB a minute of heap).
        // Past the cap it keeps counting the nodes it already has and stops adding new ones.
        if (mockTreeSize >= MOCK_TREE_CAP) break;
        k = { name: c, hr: 0, hw: 0, m: 0, rb: 0, wb: 0, ro: 0, wo: 0, lt: 0, pr: new Map() };
        cur.kids.set(c, k);
        mockTreeSize += 1;
      }
      touch(k);
      cur = k;
    }
  }
  const passesFilter = (p: string, proc: string, op: "read" | "write", bytes: number) => {
    const lowP = p.toLowerCase();
    if (settings.hidden_paths.some((h) => h && lowP.startsWith(h.toLowerCase()))) return false;
    if (filters.pattern && !lowP.includes(filters.pattern.toLowerCase())) return false;
    if (filters.procs.length && !filters.procs.some((pr) => proc.toLowerCase().includes(pr.toLowerCase()))) return false;
    if (!filters.ops[op]) return false;
    if (filters.exts.length) {
      const dot = lowP.lastIndexOf(".");
      const ext = dot >= 0 ? lowP.slice(dot + 1) : "";
      if (!filters.exts.some((ex) => ex.replace(/^\./, "").toLowerCase() === ext)) return false;
    }
    if (filters.min_io > 0 && bytes < filters.min_io) return false;
    return true;
  };
  function step() {
    const now = Date.now();
    const dt = now - last;
    last = now;
    walk(root, dt);
    if (Math.random() < 0.01) burst = 40 + Math.random() * 60;
    burst = Math.max(0, burst - 1);
    const n = 30 + Math.floor(Math.random() * 40) + burst * 4;
    if (mockUnresolved) {
      for (let i = 0; i < 8; i++) {
        const name = MOCK_UNRESOLVED_PROGRAMS[i % MOCK_UNRESOLVED_PROGRAMS.length];
        const write = i % 3 === 0;
        const bytes = Math.floor((2 + Math.random() * 6) * 1e6);
        const p = "Unresolved\\" + name;
        apply(p, name, write, bytes, now);
        feed.push({ t: now, pr: name, op: write ? "write" : "read", p, b: bytes });
        ioHist.push({ sec: Math.floor(now / 1000), p, r: write ? 0 : bytes, w: write ? bytes : 0 });
        if (write) sess.wb += bytes;
        else sess.rb += bytes;
      }
    }
    for (let i = 0; i < n; i++) {
      const s = sources[Math.floor(Math.pow(Math.random(), burst > 0 ? 0.6 : 1.4) * sources.length)];
      const write = Math.random() < s[2];
      const depth = Math.floor(Math.random() * 3);
      let p = s[0];
      for (let d = 0; d < depth; d++) p += "\\" + ["cache", "data", "v2", "assets", "lib"][Math.floor(Math.random() * 5)];
      p += "\\" + ["index", "chunk", "blob", "frame", "part"][Math.floor(Math.random() * 5)] + Math.floor(Math.random() * s[3] * 6) + exts[Math.floor(Math.random() * exts.length)];
      const scale = Math.pow(10, (sources.indexOf(s) % 5) - 3);
      const bytes = Math.floor(Math.pow(Math.random(), 3) * (burst > 0 ? 6e5 : 6e4) * scale);
      if (!passesFilter(p, s[1], write ? "write" : "read", bytes)) continue;
      apply(p, s[1], write, bytes, now);
      feed.push({ t: now, pr: s[1], op: write ? "write" : "read", p, b: bytes });
      ioHist.push({ sec: Math.floor(now / 1000), p, r: write ? 0 : bytes, w: write ? bytes : 0 });
      {
        const dv = sessDrives.get(p.slice(0, 2)) ?? { rb: 0, wb: 0 };
        if (write) {
          sess.wb += bytes;
          sess.wo++;
          dv.wb += bytes;
        } else {
          sess.rb += bytes;
          sess.ro++;
          dv.rb += bytes;
        }
        sessDrives.set(p.slice(0, 2), dv);
      }
      if (ioHist.length > 60000) ioHist.splice(0, 20000);
      feedTotal++;
      const drive = p.slice(0, 2);
      const a = secAcc.get(drive) ?? { r: 0, w: 0 };
      if (write) a.w += bytes;
      else a.r += bytes;
      secAcc.set(drive, a);
    }
    if (feed.length > 400) feed.splice(0, feed.length - 400);
    const sec = Math.floor(now / 1000);
    if (sec > curSec) {
      const list = [...secAcc.entries()].map(([d, v]) => ({ d, r: v.r, w: v.w }));
      ticks.push([curSec, list]);
      lastTick = list;
      list.forEach((x) => tpHist.push({ t: curSec, d: x.d, r: x.r, w: x.w }));
      // One hour of three drives at one sample a second; older points are dropped so the preview heap stays flat.
      if (tpHist.length > 12000) tpHist.splice(0, tpHist.length - 12000);
      secAcc = new Map();
      curSec = sec;
    }
  }
  // Seed some history so the timeline has shape.
  const startSec = Math.floor(Date.now() / 1000);
  for (let s = startSec - 7200; s < startSec; s += 2) {
    sources.forEach(([dir, , wf, wt], i) => {
      const wave = Math.max(0, Math.sin(s / (60 + i * 23) + i) * 0.7 + 0.3);
      if (Math.random() > 0.6) return;
      const b = wave * wt * 3e6 * Math.random();
      ioHist.push({ sec: s, p: dir + "\\f" + (i % 3) + ".bin", r: b * (1 - wf), w: b * wf });
    });
  }
  for (let s = startSec - 3600; s < startSec; s++) {
    const wave = Math.sin(s / 90) * 0.5 + 0.6;
    for (const d of ["C:", "D:", "E:"]) {
      tpHist.push({ t: s, d, r: Math.max(0, wave * 4e7 * Math.random() * (d === "C:" ? 1.4 : 0.6)), w: Math.max(0, wave * 2e7 * Math.random() * (d === "E:" ? 1.6 : 0.5)) });
    }
  }

  function findNode(path: string): MNode | null {
    let cur: MNode | undefined = root;
    if (!path) return root;
    for (const c of path.split("\\")) {
      cur = cur?.kids?.get(c);
      if (!cur) return null;
    }
    return cur;
  }
  function toF(n: MNode, p: string, depth: number, caps: number[]): FNode {
    const rate = (v: number) => (v * Math.LN2) / (HL / 1000);
    const f: FNode = {
      p,
      n: p === "" ? rootLabel.name : n.name,
      f: !n.kids,
      a: scope !== "live" ? n.rb + n.wb + (n.ro + n.wo) * 512 : settings.area_mode === "ops" ? n.ro + n.wo : settings.area_mode === "bytes" ? n.m : n.hr + n.hw + n.m * 0.02,
      hr: rate(n.hr),
      hw: rate(n.hw),
      rb: n.rb,
      wb: n.wb,
      ro: n.ro,
      wo: n.wo,
      dl: 0,
      rn: 0,
      lt: n.lt,
      pr: [...n.pr.entries()].sort((a, b) => b[1][0] - a[1][0]).slice(0, 4).map(([k, v]) => [k, v[1], v[2]] as [string, number, number]),
    };
    if (depth > 0 && n.kids) {
      const list = [...n.kids.values()].sort((a, b) => b.m - a.m);
      const cap = caps[0] ?? 40;
      f.c = list.slice(0, cap).map((k) => toF(k, p ? `${p}\\${k.name}` : k.name, depth - 1, caps.slice(1)));
      const rest = list.slice(cap);
      if (rest.length) {
        f.c.push({ p: `${p}\\\u2026`, n: `${rest.length} more`, f: true, o: true, a: rest.reduce((s, k) => s + k.m, 0), hr: 0, hw: 0, rb: 0, wb: 0, ro: 0, wo: 0, dl: 0, rn: 0, lt: 0, pr: [] });
      }
    }
    return f;
  }
  function topsNow(): Tops {
    const files: { p: string; n: MNode }[] = [];
    const dirs: { p: string; n: MNode }[] = [];
    const rec = (n: MNode, p: string, d: number) => {
      n.kids?.forEach((k) => {
        const kp = p ? `${p}\\${k.name}` : k.name;
        if (k.kids) {
          if (d >= 1) dirs.push({ p: kp, n: k });
          rec(k, kp, d + 1);
        } else files.push({ p: kp, n: k });
      });
    };
    rec(root, "", 0);
    const conv = (l: { p: string; n: MNode }[]) =>
      l
        .sort((a, b) => b.n.hr + b.n.hw - (a.n.hr + a.n.hw))
        .slice(0, 15)
        .map(({ p, n }) => ({ p, hr: (n.hr * Math.LN2) / 5, hw: (n.hw * Math.LN2) / 5, rb: n.rb, wb: n.wb, ops: n.ro + n.wo, lt: n.lt }));
    const procs = new Map<string, number>();
    root.pr.forEach((v, k) => procs.set(k, v[0]));
    return {
      files: conv(files),
      folders: conv(dirs),
      procs: [...procs.entries()].sort((a, b) => b[1] - a[1]).map(([name, v]) => ({ name, exe: null, hr: v / 1000, hw: v / 3000, rb: v, wb: v / 2, ops: Math.round(v / 4096) })),
    };
  }

  // `?mock=bigtree`: a fixed tree of 420 folders the 3D Map draws (28 folders at the top, 10 under each, and 112 of
  // those hold one more folder). The view's caps are 28, 10 and 6 children per level, so all of them are sent.
  if (mockBigtree) {
    let seed = 7;
    const rnd = () => {
      seed = (seed * 1664525 + 1013904223) >>> 0;
      return seed / 4294967296;
    };
    const two = (i: number) => String(i).padStart(2, "0");
    for (let t = 0; t < 28; t++) {
      for (let s = 0; s < 10; s++) {
        const k = t * 10 + s;
        const base = `T${two(t)}\\S${two(s)}`;
        const proc = `proc${(t + s) % 6}.exe`;
        if (k < 112) apply(`${base}\\N00\\data.bin`, proc, rnd() < 0.4, Math.floor(Math.pow(rnd(), 2) * 4e8) + 1e6, 0);
        apply(`${base}\\data.bin`, proc, rnd() < 0.4, Math.floor(Math.pow(rnd(), 2) * 4e8) + 1e6, 0);
      }
    }
  } else if (mockFreeze) {
    // Frozen normal mock: a fixed warm-up of the same feed, then no more feed, so two runs draw the same scene.
    for (let i = 0; i < 240; i++) step();
  }

  return {
    status: async () =>
      mockErrors
        ? { elevated: false, capturing: false, error: "needs_admin", db: "(browser preview)", settings: { status: "unreadable", error: "Access is denied. (os error 5)" } }
        : { elevated: true, capturing: true, error: null, db: "(browser preview)", settings: { status: "ok" }, ...(mockLinux ? { platform: "linux" as const } : {}) },
    health: async () => {
      mockEvents += 1800 + Math.floor(Math.random() * 400);
      return mockErrors ? { capturing: false, events: 0, dropped: 0, unresolved: 0, late_drops: null, etw_lost: null } : { capturing: true, events: mockEvents, dropped: 0, unresolved: 0, late_drops: 3, etw_lost: null };
    },
    historyState: async () => mockHist,
    offlineNotices: async () => [],
    physicalDisks: async () => [],
    benchIsWin11Plus: async () => false,
    drivePrepInfo: async () => { throw new Error("Drive prep is available in the desktop app."); },
    drivePrepClean: async () => { throw new Error("Drive prep is available in the desktop app."); },
    drivePrepFormat: async () => { throw new Error("Drive prep is available in the desktop app."); },
    formatMarkers: async () => [],
    verifyAndBringOnline: async () => "",
    eraseOptions: async () => { throw new Error("The erase is available in the desktop app."); },
    secureErase: async () => { throw new Error("The erase is available in the desktop app."); },
    onSecureErase: async () => () => {},
    sectorChangeState: async () => null,
    changeSectorSize: async () => { throw new Error("not available"); },
    historyCompact: async () => {
      // Mirrors history::request_compact: one at a time, refused when off; takes a few seconds.
      if (mockHist.compacting) throw "compaction already running";
      if (mockHist.status === "off") throw `history is off: ${mockHist.error ?? ""}`;
      if (!mockHist.convertible) throw "a compaction already ran; its kept copy (history.db.pre-compact) is removed at the next start, compact again after that";
      const before = mockHist.size_bytes;
      mockHist = { ...mockHist, compacting: true };
      await new Promise((r) => setTimeout(r, 4000));
      const after = Math.round(before * 0.62);
      const msg = `${before} -> ${after} bytes; the old file is kept as history.db.pre-compact until the next start`;
      mockHist = { ...mockHist, compacting: false, convertible: false, size_bytes: after, compact: `${Date.now()} ok: ${msg}` };
      return msg;
    },
    // Preview: a volume gets the volume fixture; a bare disk gets the block-device fixture.
    probeDrive: async (target, disk) =>
      /^[A-Za-z]:/.test(target)
        ? (gProbe as unknown as ProbeSnapshot)
        : disk != null
          ? (phisonPreviewProbe as unknown as ProbeSnapshot)
          : ({} as ProbeSnapshot),
    // Preview: no device here, so the read is refused the way the real one refuses without the opt-in.
    phisonInfoRead: async (disk, optIn) => {
      if (!optIn) throw "refused: the vendor command read is off by default; tick the opt-in first";
      if (disk !== PHISON_PREVIEW_DISK) throw "refused: preview has one allowed drive (disk 1)";
      return phisonPreviewReport(disk);
    },
    probePurgePreflight: async (req) => ({
      authorized: false,
      reason: `Preflight blocked in browser preview: MAPIO_PURGE_ENABLE=1 and MAPIO_PURGE_ALLOWLIST are required (${req.method} on NSID ${req.nsid}).`,
      opcode: null,
      nsid: null,
      cdw10: null,
      cdw11: null,
      note: "Purge is a device erase: requires MAPIO_PURGE_ENABLE=1, allowlist match, the ERASE confirmation, non-system disk, and no mounted volumes.",
    }),
    // Preview: one bare Linux block device without partitions.
    driveStack: async () => ({
      driver: { name: "Linux's NVMe driver", short: "nvme", path: "NVMe: the kernel sends NVMe commands, with no SCSI in between.", service: "nvme", version: "kernel 6.8.0", disk_service: "nvme", disk_version: "kernel 6.8.0", route: null, experimental: false, note: null, hides_drive: false },
      system: "Linux",
      filters: { disk: [], volumes: [] },
      host_memory: { wanted_kib: 65536, least_kib: 2048, on: true, got_kib: 65536, pieces: 1, source: "drive", reason: null },
      usb: false,
      cable: null,
      pcie: { speed: 4, width: 4, max_speed: 4, max_width: 4 },
      pcie_reason: null,
    }),
    blockDisks: async () => [{ name: "nvme0n1", dev: "/dev/nvme0n1", model: linuxE18Probe.identify?.model ?? "", size: 2000398934016 }],
    benchCompare: async (a, b) => {
      const ra = benchRuns.find((r) => r.id === a), rb = benchRuns.find((r) => r.id === b);
      if (!ra || !rb) throw `run ${!ra ? a : b} is not in history`;
      if (mockErrors) throw "bench.json could not be read";
      const out: RunDiff[] = [];
      if (ra.drive !== rb.drive) out.push({ field: "drive", kind: "setting", a: ra.drive, b: rb.drive });
      // The preview pretends the second run used another app version and firmware, to show the warning.
      out.push({ field: "drive_revision", kind: "drive", a: "TEST1.0", b: "EIFZ31.7" }, { field: "app_version", kind: "app", a: "0.1.0", b: null });
      return out;
    },
    setView: async (f, d) => {
      focus = f;
      depth = d ?? 2;
      // Frozen: the next frame carries the tree again, at the new depth.
      frozenResend = true;
    },
    getSettings: async () => settings,
    setSettings: async (s) => {
      if (mockErrors) throw "Settings are not saved: settings.json could not be read (Access is denied. (os error 5)). Fix or remove the file and restart MapIO.";
      const reset = JSON.stringify(s.noise) !== JSON.stringify(settings.noise) || JSON.stringify(s.hidden_paths) !== JSON.stringify(settings.hidden_paths);
      settings = s;
      return reset;
    },
    noisePresets: async () => [
      { id: "pagefile", label: "Page, swap and hibernation files", desc: "pagefile.sys, swapfile.sys, hiberfil.sys" },
      { id: "ntfs", label: "NTFS metadata ($MFT, $LogFile, $Extend)", desc: "Any path part starting with $" },
      { id: "browser", label: "Browser caches", desc: "Cache folders under AppData" },
      { id: "defender", label: "Microsoft Defender", desc: "MsMpEng.exe and Defender folders" },
      { id: "indexer", label: "Windows Search indexer", desc: "SearchIndexer.exe and the index data" },
      { id: "svi", label: "System Volume Information", desc: "Restore points and shadow data" },
      { id: "prefetch", label: "Windows Prefetch", desc: "C:\\Windows\\Prefetch" },
      { id: "logs", label: "Windows event and system logs", desc: "winevt\\Logs and friends" },
    ],
    getFilters: async () => filters,
    setFilters: async (f) => {
      filters = f;
      root.kids?.clear();
      root.rb = 0;
      root.wb = 0;
      root.ro = 0;
      root.wo = 0;
      root.hr = 0;
      root.hw = 0;
      feed.length = 0;
      for (let i = 0; i < 4; i++) step();
    },
    historyFrame: async (t, f) => {
      const n = findNode(f) ?? root;
      return { t, root: toF(n, f, depth, depth >= 3 ? [28, 10, 6] : [48, 14]), feed: feed.slice(-40).reverse(), activity: { status: "unsupported", reason: "Event history requires the native collector." }, tops: topsNow(), rows: 1234, total_rows: 1234, truncated: false };
    },
    timeline: async (from, to, step) => {
      const m = new Map<string, TpPoint>();
      for (const p of tpHist) {
        if (p.t < from || p.t > to) continue;
        const b = Math.floor(p.t / step) * step;
        const k = `${b}|${p.d}`;
        const e = m.get(k) ?? { t: b, d: p.d, r: 0, w: 0 };
        e.r += p.r;
        e.w += p.w;
        m.set(k, e);
      }
      return { points: [...m.values()].sort((a, b) => a.t - b.t), oldest: tpHist[0]?.t ?? null };
    },
    series: async (f, from, to, step, top = 14, growth = false) => {
      const n = Math.floor((to - from) / step) + 1;
      const m = new Map<string, { r: number[]; w: number[]; total: number }>();
      const childOf = (path: string): string | null => {
        if (!f) return path.split("\\")[0];
        if (!path.toLowerCase().startsWith(f.toLowerCase() + "\\")) return null;
        const j = path.indexOf("\\", f.length + 1);
        return j < 0 ? path : path.slice(0, j);
      };
      for (const e of ioHist) {
        if (e.sec < from || e.sec > to) continue;
        const c = childOf(e.p);
        if (!c) continue;
        const i = Math.floor((e.sec - from) / step);
        const x = m.get(c) ?? { r: new Array(n).fill(0), w: new Array(n).fill(0), total: 0 };
        x.r[i] += e.r / step;
        x.w[i] += e.w / step;
        x.total += e.r + e.w;
        m.set(c, x);
      }
      const series = [...m.entries()].map(([p, v]) => ({ p, ...v })).sort((a, b) => b.total - a.total);
      if (series.length > top) {
        const rest = series.splice(top);
        const o = { p: "\u2026other", r: new Array(n).fill(0), w: new Array(n).fill(0), total: 0 };
        for (const s of rest) for (let i = 0; i < n; i++) { o.r[i] += s.r[i]; o.w[i] += s.w[i]; o.total += 0; }
        o.total = rest.reduce((a, s) => a + s.total, 0);
        series.push(o);
      }
      if (growth) {
        for (const s of series) {
          let r = 0;
          let w = 0;
          s.r = s.r.map((v) => (r += v * step));
          s.w = s.w.map((v) => (w += v * step));
        }
      }
      return { from, step, n, series, truncated: false };
    },
    search: async (q) => {
      const out: string[] = [];
      const ql = q.toLowerCase();
      const rec = (n: MNode, p: string) => n.kids?.forEach((k) => {
        const kp = p ? `${p}\\${k.name}` : k.name;
        if (kp.toLowerCase().includes(ql) && out.length < 25) out.push(kp);
        rec(k, kp);
      });
      if (q) rec(root, "");
      return { paths: out, procs: [...root.pr.keys()].filter((p) => p.toLowerCase().includes(ql)) };
    },
    openPath: async () => {},
    revealPath: async () => {},
    showProperties: async () => {},
    procIcon: async () => null,
    relaunchAdmin: async () => false,
    setScope: async (s) => {
      scope = s;
    },
    rankings: async (sc, kind, f, n = 25) => {
      const now = Math.floor(Date.now() / 1000);
      const span = sc === "live" ? 60 : sc === "5m" ? 300 : sc === "1h" ? 3600 : sc === "24h" ? 86400 : Math.max(60, now - Math.floor(sess.since / 1000));
      const from = now - span;
      const B = 24;
      const step = Math.max(1, Math.floor(span / B));
      const key = (p: string) => {
        if (kind === "folders") return p.slice(0, p.lastIndexOf("\\"));
        if (kind === "drives") return p.split("\\")[0];
        if (kind === "procs") return sources.find((s) => p.startsWith(s[0]))?.[1] ?? "System";
        return p;
      };
      const tally = (a: number, b: number) => {
        const m = new Map<string, { rb: number; wb: number; ops: number; trend: number[] }>();
        for (const e of ioHist) {
          if (e.sec < a || e.sec > b) continue;
          if (f && !e.p.toLowerCase().startsWith(f.toLowerCase() + "\\")) continue;
          const proc = sources.find((s) => e.p.startsWith(s[0]))?.[1] ?? "System";
          const rVal = filters.ops.read ? e.r : 0;
          const wVal = filters.ops.write ? e.w : 0;
          if (rVal + wVal <= 0) continue;
          if (!passesFilter(e.p, proc, wVal > 0 && rVal === 0 ? "write" : "read", rVal + wVal)) continue;
          const k = key(e.p);
          const x = m.get(k) ?? { rb: 0, wb: 0, ops: 0, trend: new Array(B).fill(0) };
          x.rb += rVal;
          x.wb += wVal;
          x.ops++;
          x.trend[Math.min(B - 1, Math.floor((e.sec - a) / step))] += (rVal + wVal) / step;
          m.set(k, x);
        }
        return [...m.entries()].sort((p, q) => q[1].rb + q[1].wb - (p[1].rb + p[1].wb));
      };
      const cur = tally(from, now);
      const prevList = sc === "24h" ? null : tally(from - span, from - 1);
      const prev = prevList ? new Map(prevList.map(([k], i) => [k, i + 1])) : null;
      const live = (k: string) => {
        const nd = kind === "procs" ? null : findNode(k);
        const rate = (v: number) => (v * Math.LN2) / (HL / 1000);
        return nd ? [rate(nd.hr), rate(nd.hw)] : [0, 0];
      };
      return {
        kind,
        from,
        to: now,
        step,
        has_prev: !!prev,
        rows: cur.slice(0, n).map(([k, v], i) => {
          const [hr, hw] = live(k);
          return { k, rank: i + 1, prev: prev?.get(k) ?? null, rb: v.rb, wb: v.wb, ops: v.ops, hr, hw, trend: v.trend };
        }),
      };
    },
    rankingsAll: async (sc, f, n = 25) => {
      const [folders, files, procs, drives] = await Promise.all([
        api.rankings(sc, "folders", f, n),
        api.rankings(sc, "files", f, n),
        api.rankings(sc, "procs", f, n),
        api.rankings(sc, "drives", f, n),
      ]);
      return { folders, files, procs, drives };
    },
    children: async (path) => {
      const n = findNode(path);
      if (!n?.kids) return [];
      const rate = (v: number) => (v * Math.LN2) / (HL / 1000);
      return [...n.kids.values()]
        .filter((k) => k.kids)
        .map((k) => ({ p: path ? `${path}\\${k.name}` : k.name, n: k.name, total: k.rb + k.wb, rate: rate(k.hr + k.hw) }))
        .sort((a, b) => b.total - a.total);
    },
    drives: async () => [
      { d: "C:", label: "Example system", total: 2e12, free: 6.1e11, removable: false, fs: "NTFS" },
      { d: "D:", label: "Example games", total: 4e12, free: 1.2e12, removable: false, fs: "NTFS" },
      { d: "E:", label: "Example data", total: 8e12, free: 5.5e12, removable: false, fs: "exFAT" },
      { d: "M:", label: "Example RAM", total: 1.6e10, free: 1.5e10, removable: false, fs: "NTFS", virtual_mount: false, iface: "RAM Disk" },
    ],
    resetSession: async () => {
      sess = { since: Date.now(), rb: 0, wb: 0, ro: 0, wo: 0, dl: 0, rn: 0, drives: [] };
      sessDrives.clear();
    },
    onFrame: async (cb) => {
      // Frozen: the tree is sent once and not again, so the 3D Map is not rebuilt during a measurement.
      const id = setInterval(() => {
        if (mockFreeze) {
          if (!frozenResend) return;
          frozenResend = false;
        } else step();
        const n = findNode(focus);
        const fresh = Math.min(60, feedTotal - feedSent, feed.length);
        const newFeed = fresh > 0 ? feed.slice(-fresh) : [];
        feedSent = feedTotal;
        const last = lastTick;
        cb({
          t: Date.now(),
          focus,
          root: n ? toF(n, focus, depth, depth >= 3 ? [28, 10, 6] : [48, 14]) : null,
          feed: newFeed,
          totals: {
            session: { ...sess, drives: [...sessDrives.entries()].map(([d, v]) => ({ d: mockLinux ? LINUX_MOUNTS[d] ?? d : d, ...v })).sort((a, b) => b.rb + b.wb - (a.rb + a.wb)) },
            r_bps: last.reduce((s, x) => s + x.r, 0),
            w_bps: last.reduce((s, x) => s + x.w, 0),
            eps: 1500 + Math.random() * 400,
            dropped: 0,
            sampling: false,
            unresolved_pct: 1.2,
            nodes: 0,
          },
        });
      }, 33);
      return () => clearInterval(id);
    },
    onTops: async (cb) => {
      const id = setInterval(() => cb(topsNow()), 1000);
      return () => clearInterval(id);
    },
    onTicks: async (cb) => {
      const id = setInterval(() => {
        if (ticks.length) cb(ticks.splice(0, ticks.length));
      }, 1000);
      return () => clearInterval(id);
    },
    onAlert: async () => () => {},
    diskHistory: async () => ({ status: "unsupported", reason: "Disk history requires the desktop app." }),
    benchStartMulti: async () => { throw new Error("Multi-drive runs need the desktop app."); },
    // Preview plan: echoes the write-past-capacity and rest settings so the setup and confirm text can be checked in a browser.
    driveProfilePlan: async (_target, fills, _recovery, raw, settings) => previewDpPlan(fills, raw, settings),
    driveProfileStart: async () => { throw new Error("The drive profile needs the desktop app."); },
    onDriveProfile: async () => () => {},
    archivePercentileReport: async () => { throw new Error("Archive reports need the desktop app."); },
    compareFreshVsUsed: async () => { throw new Error("Fresh vs used comparison needs the desktop app."); },
    benchEngineStatus: async () => [],
    benchPhysicalCores: async () => (typeof navigator !== "undefined" && navigator.hardwareConcurrency > 0 ? Math.max(1, Math.floor(navigator.hardwareConcurrency / 2)) : 16),
    benchRawIdentity: async (diskNumber: number) => ({ disk_number: diskNumber, model: "Mock drive (no desktop app)", serial: "MOCK-SERIAL", size: 0 }),
    benchInstallTool: async () => { throw new Error("Installing external benchmark engines requires the desktop app."); },
    benchLaunchConfig: async () => null,
    benchMethods: async () => [],
    benchMethodConfig: async () => { throw new Error("Reviewer methods need the desktop app."); },
    benchTrimEffect: async () => { throw new Error("The TRIM-effect check needs the desktop app."); },
    benchStart: async (cfg) => {
      benchStopped = false;
      const total = cfg.tests.length;
      const emit = (e: BenchEvent) => benchSubs.forEach((cb) => cb(e));
      const results: BenchResult[] = [];
      const run = async () => {
        for (let p = 0; p <= 100 && !benchStopped; p += 20) {
          emit({ kind: "Prepare", pct: p });
          await new Promise((r) => setTimeout(r, 120));
        }
        for (let i = 0; i < total && !benchStopped; i++) {
          const t = cfg.tests[i];
          emit({ kind: "Start", index: i, total, name: t.name });
          // Phase steps (SPRandom, TRIM, idle) emit a phase or idle event and no result, as the engine does (no BenchResult).
          if (t.step_kind && t.step_kind !== "workload") {
            if (t.step_kind === "idle") emit({ kind: "Idle", index: i, total, name: t.name, remaining_s: t.secs ?? 0, total_s: t.secs ?? 0 });
            else emit({ kind: "RowPhase", index: i, phase: t.step_kind });
            await new Promise((r) => setTimeout(r, 120));
            continue;
          }
          // A made-up NVMe: 7 GB/s ceiling, 1.1M IOPS ceiling, latency rises with queue depth.
          const iopsMax = 1.1e6 * (t.read_pct / 100 * 1 + (1 - t.read_pct / 100) * 0.8) * (t.seq ? 0.4 : 1);
          const iops = Math.min(iopsMax, (7e9 * (t.read_pct > 50 ? 1 : 0.8)) / t.bs, (t.qd / (t.qd <= 1 ? 1 : 1)) * (t.bs <= 4096 ? 14000 : 3000) * Math.min(t.qd, 64) ** 0.6);
          const bps = iops * t.bs;
          const lat = (t.qd / Math.max(1, iops)) * 1e6;
          const series: number[] = [];
          for (let k = 0; k < Math.min(40, cfg.secs * 10); k++) {
            const v = bps * (0.92 + Math.random() * 0.16);
            series.push(v);
            emit({ kind: "Tick", index: i, t: k / 10, bps: v, iops: v / t.bs });
            await new Promise((r) => setTimeout(r, 25));
          }
          const hist = new Array(192).fill(0);
          const centre = Math.log2(Math.max(1, lat)) * 8;
          for (let b = 0; b < 192; b++) hist[b] = Math.round(1e5 * Math.exp(-((b - centre) ** 2) / (2 * 20)) * (b > centre ? 1.4 : 1));
          const res: BenchResult = t.engine === "dstorage"
            ? (() => {
                const fmt = t.ds_format ?? "uncompressed";
                const isComp = fmt !== "uncompressed";
                const ratio = !isComp ? 1.0 : t.ds_compress_preset === "high_entropy" ? 0.98 : t.ds_compress_preset === "game_mix" ? 0.75 : 0.50;
                const diskMbS = fmt === "uncompressed" ? 7350 : 7100;
                const outMbS = diskMbS / ratio;
                const outBps = outMbS * 1e6;
                const ttl = t.ds_workload_mode === "level_load" ? (cfg.size_mb * 1024 * 1024) / (diskMbS * 1e6 / ratio) : undefined;
                return {
                  name: t.name, bs: t.bs, qd: t.qd, threads: t.threads ?? 1, passes: 1, pass_mbps: [outBps], seq: t.seq, read_pct: 100, secs: ttl ?? cfg.secs,
                  bytes_r: diskMbS * 1e6 * (ttl ?? cfg.secs), bytes_w: 0,
                  ops_r: Math.round((outBps / t.bs) * (ttl ?? cfg.secs)), ops_w: 0,
                  mbps: outBps, iops: outBps / t.bs, lat_avg_us: 0, p50_us: 0, p95_us: 0, p99_us: 0, p999_us: 0, p9999_us: 0, p99999_us: 0, p999999_us: 0, p9999999_us: 0, p99999999_us: 0, p999999999_us: 0, max_us: 0,
                  pre: !!t.pre, slowest_pct: null, retested: false, steady: null, steady_at_s: 0, hist: [], series: series.map((v) => v * (outBps / Math.max(1, bps))),
                  engine: "dstorage", ds_format: fmt,
                  ds_decomp_path: fmt === "uncompressed" ? "NONE" : fmt.startsWith("cpu") ? "CPU_FALLBACK" : fmt.includes("zstd") ? "GPU_FALLBACK" : "GPU_OPTIMIZED",
                  disk_mb_s: diskMbS, output_mb_s: outMbS, ratio, cpu_ms_per_gb: fmt.startsWith("cpu") ? 185 : 42,
                  bypassio: `BypassIo on "${cfg.drive}\\" is currently supported | Storage Type: NVMe`,
                  staging_mb: t.ds_staging_mb ?? 256, vram_ring_mb: t.ds_vram_ring_mb ?? 256,
                  adapter: "NVIDIA GeForce RTX 4090",
                  batch_lat_avg_us: 1450, batch_lat_p50_us: 1380, batch_lat_p99_us: 2850, batch_lat_max_us: 4100, ds_batches: 240,
                  time_to_load_s: ttl, ds_access_pattern: t.ds_access_pattern, ds_compress_preset: t.ds_compress_preset, ds_workload_mode: t.ds_workload_mode,
                };
              })()
            : {
                name: t.name, bs: t.bs, qd: t.qd, threads: t.threads ?? 1, passes: 1, pass_mbps: [bps], seq: t.seq, read_pct: t.read_pct, secs: cfg.secs,
                bytes_r: bps * cfg.secs * (t.read_pct / 100), bytes_w: bps * cfg.secs * (1 - t.read_pct / 100),
                ops_r: iops * cfg.secs * (t.read_pct / 100), ops_w: iops * cfg.secs * (1 - t.read_pct / 100),
                mbps: bps, iops, lat_avg_us: lat, p50_us: lat * 0.9, p95_us: lat * 1.6, p99_us: lat * 2.4, p999_us: lat * 5, p9999_us: lat * 12, p99999_us: lat * 25, p999999_us: lat * 60, p9999999_us: lat * 90, p99999999_us: lat * 120, p999999999_us: lat * 150, max_us: lat * 40, pre: !!t.pre, slowest_pct: 92, retested: false, steady: t.steady ? true : null, steady_at_s: 40,
                hist, series,
              };
          results.push(res);
          emit({ kind: "Result", index: i, result: res });
        }
        const tr = results.reduce((n, x) => n + x.bytes_r, 0), tw = results.reduce((n, x) => n + x.bytes_w, 0);
        const r: BenchRun = { id: Date.now(), label: cfg.label, drive: cfg.drive, when: Date.now(), size_mb: cfg.size_mb, secs: cfg.secs, app_version: "Browser preview (synthetic)", fixture_only: true, prepare_bytes_w: cfg.size_mb * 1048576, total_bytes_r: tr, total_bytes_w: tw + cfg.size_mb * 1048576, status: benchStopped ? "stopped" : "completed", results: results.map((x) => ({ ...x, traffic_r: x.bytes_r, traffic_w: x.bytes_w })) };
        if (benchStopped) return emit({ kind: "Stopped", run: r });
        benchRuns = [r, ...benchRuns];
        emit({ kind: "Done", run: r });
      };
      void run();
    },
    benchStop: async () => {
      benchStopped = true;
    },
    dsProbe: async (drive) => ({
      available: true,
      version: "1.4.0",
      dll_path: "tools/directstorage/dstorage.dll",
      adapters: [
        { index: 0, name: "NVIDIA GeForce RTX 4090", is_warp: false, vram_bytes: 24 * 1024 ** 3, gdeflate_path: "GPU_OPTIMIZED", zstd_path: "GPU_FALLBACK", gacl_supported: true },
        { index: 1, name: "Microsoft Basic Render Driver", is_warp: true, vram_bytes: 0, gdeflate_path: "CPU_FALLBACK", zstd_path: "CPU_FALLBACK", gacl_supported: false },
      ],
      bypassio: drive ? `BypassIo on "${drive}\\" is supported | Storage Type: NVMe` : null,
      error: null,
    }),
    bypassioState: async (drive) =>
      `BypassIo on "${drive}\\" is currently supported | BypassIo compatible | Storage Type: NVMe`,
    tuningReport: async () => [
      { id: "nvme-driver", group: "Storage stack", title: "NVMe driver in use", value: "Standard NVM Express Controller: Microsoft 10.0.26100 (stornvme.inf)", status: "ok", why: "The in-box driver and a vendor driver can differ in IOPS and CPU use.", read: "Device Manager > Storage controllers", set: "" },
      { id: "write-cache.0", group: "Storage stack", title: "Write cache: Example NVMe SSD A", value: "Device cache: on\nPower-loss protection: no\nFlush setting: not set (Windows default)", status: "ok", why: "The drive's own write cache makes small writes look faster. Turning off Windows' buffer flushing makes sync-heavy results look faster and risks data on power loss unless the drive has power-loss protection.", read: "Get-PhysicalDisk | Get-StorageAdvancedProperty (IsDeviceCacheEnabled, IsPowerProtected)", set: "Device Manager > Disk drives > the disk > Properties > Policies (only change this on a drive with power-loss protection)" },
      { id: "write-cache.1", group: "Storage stack", title: "Write cache: Example NVMe SSD B", value: "Unknown: Windows did not report the cache state\nPower-loss protection: not reported\nFlush setting: not set (Windows default)", status: "unknown", why: "The drive's own write cache makes small writes look faster. Turning off Windows' buffer flushing makes sync-heavy results look faster and risks data on power loss unless the drive has power-loss protection.", read: "Get-PhysicalDisk | Get-StorageAdvancedProperty (IsDeviceCacheEnabled, IsPowerProtected)", set: "" },
      { id: "power-plan", group: "Power", title: "Active power plan", value: "Balanced (381b4222-f694-41f0-9685-ff5bb260df2e)", status: "note", why: "Balanced plans let CPU cores and the PCIe link idle deeper, which adds wake-up delay to the first request after a pause. It shows up as higher queue-depth-1 latency.", read: "powercfg /getactivescheme", set: "powercfg /setactive 8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c   (High performance; costs power and heat)" },
      { id: "aspm", group: "Power", title: "PCIe link state power management", value: "Moderate power savings (plugged in)", status: "note", why: "Link power saving puts the PCIe link to sleep between requests. Turning it off removes that wake-up latency (no measured Windows number found; Tom's Hardware turns drive power states off for its Linux tests).", read: "powercfg /query SCHEME_CURRENT SUB_PCIEXPRESS ASPM", set: "powercfg /setacvalueindex SCHEME_CURRENT SUB_PCIEXPRESS ASPM 0 ; powercfg /setactive SCHEME_CURRENT   (admin)" },
      { id: "trim", group: "File system", title: "TRIM (delete notifications)", value: "Enabled", status: "ok", why: "TRIM keeps long-run write speed consistent.", read: "fsutil behavior query DisableDeleteNotify", set: "fsutil behavior set DisableDeleteNotify 0" },
      { id: "lastaccess", group: "File system", title: "NTFS last-access updates", value: "Current NTFS last access update behavior for all volumes is System Managed (2)", status: "info", why: "Updating a \"last accessed\" time on every read adds small writes. Modern Windows manages this itself; the effect on SSD speed is small.", read: "fsutil behavior query disablelastaccess", set: "fsutil behavior set disablelastaccess 1   (admin; Microsoft says restart). Some backup tools use last-access times." },
      { id: "dot3", group: "File system", title: "8.3 short file names", value: "Current 8dot3 name creation state for all volumes is: Disabled (1)", status: "info", why: "A second directory entry per file. Matters only for folders with huge numbers of files.", read: "fsutil behavior query disable8dot3", set: "fsutil behavior set disable8dot3 1   (admin; applies to new files; very old installers may rely on short names)" },
      { id: "volumes", group: "File system", title: "File systems, cluster size, alignment", value: "C NTFS, 4 KB clusters\nG NTFS, 4 KB clusters", status: "ok", why: "File-based tests depend on cluster size; a partition that does not start on a 1 MiB boundary can cost speed. Windows aligns new partitions correctly.", read: "Get-Volume; Get-Partition | Select DriveLetter,Offset", set: "Cluster size is fixed when a volume is formatted." },
      { id: "devdrive", group: "File system", title: "Dev Drive", value: "Dev Drive is not available on this volume", status: "info", why: "A Dev Drive is a ReFS volume that Defender can scan more lightly. It helps developer builds, not raw SSD speed.", read: "fsutil devdrv query", set: "Needs a reformat of a volume (50 GB or more): Format-Volume -DriveLetter X -DevDrive. Not changed by MapIO." },
      { id: "bypassio", group: "File system", title: "BypassIO by volume", value: "C: on\nG: off. Vetoed by: wof.sys. Reason: The specified minifilter does not support bypass IO.", status: "note", why: "BypassIO lets reads skip filter drivers. A filter that does not support it (antivirus, backup, encryption) keeps every read on the slow path, which lowers DirectStorage and large-read results.", read: "fsutil bypassio state <letter> (for each volume)", set: "" },
      { id: "search-service", group: "Background work", title: "Windows Search service", value: "Running, startup Automatic", status: "note", why: "Windows Search indexes files in the background. Indexing reads and writes during a run, so results on an indexed drive can dip.", read: "Get-Service WSearch", set: "services.msc > Windows Search > Startup type (text only; MapIO does not change services)" },
      { id: "search-index", group: "Background work", title: "Search indexing by volume", value: "C: indexed\nG: not indexed", status: "note", why: "An indexed drive is scanned by the indexer while the test runs. Exclude the test folder or turn indexing off for that drive.", read: "Get-CimInstance Win32_Volume (IndexingEnabled)", set: "Drive Properties > General > Index this drive for faster searching (text only)" },
      { id: "optimize-drives", group: "Background work", title: "Scheduled Optimize Drives", value: "Disabled", status: "ok", why: "Scheduled Optimize Drives runs on a timer and can write a lot to the drive. On an SSD it retrims rather than defragments, but a run that starts during a test skews it.", read: "Get-ScheduledTask -TaskPath '\\Microsoft\\Windows\\Defrag\\' -TaskName ScheduledDefrag", set: "" },
      { id: "storage-sense", group: "Background work", title: "Storage Sense", value: "On", status: "note", why: "Storage Sense deletes temporary files and can empty the Recycle Bin on its own schedule. A cleanup that starts during a run adds writes and deletes to the drive.", read: "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\StorageSense\\Parameters\\StoragePolicy, value 01", set: "Settings > System > Storage > Storage Sense (text only)" },
      { id: "defender", group: "Antivirus", title: "Defender real-time protection", value: "On", status: "note", why: "File-based tests pay for real-time scanning.", read: "Get-MpComputerStatus", set: "Add-MpPreference -ExclusionPath <folder>" },
    ],
    endProcess: async (_pid, name) => {
      if (MOCK_PROTECTED.includes(name.toLowerCase())) throw new Error(`${name} is part of Windows or MapIO itself; ending it could crash Windows or log you out.`);
    },
    protectedProcesses: async () => MOCK_PROTECTED,
    notify: async () => {},
    setBackgroundNeeds: async () => {},
    onSysAlerts: async () => () => {},
    sysHistory: async (fromSec, toSec) => {
      const G = 1e9;
      const n = 180;
      const span = Math.max(10, toSec - fromSec);
      const step = Math.max(1, Math.floor(span / n));
      const out: SysHistPoint[] = [];
      for (let i = 0; i < n; i++) {
        const sec = fromSec + i * step;
        const w = Math.sin(i / 18) * 0.5 + 0.5;
        const used = (22 + 8 * w + 2 * Math.sin(i / 5)) * G;
        out.push({
          sec,
          ram_used: used,
          ram_total: 64 * G,
          ram_commit: used * 1.35,
          ram_standby: (22 - 4 * w) * G,
          pages_s: 80 + 90 * w,
          faults_s: 32000 + 12000 * w,
          gpus: [{
            luid: "luid_0x0_0x1",
            name: "NVIDIA GeForce RTX 4090",
            dedicated_used: (8 + 5 * w) * G,
            vram_total: 24 * G,
            shared_used: 0.4 * G,
            util: 30 + 50 * w,
            temp_c: 48 + 16 * w,
            power_w: 140 + 180 * w,
          }],
        });
      }
      return out;
    },
    sysProcHistory: async (name, fromSec, toSec) => {
      const G = 1e9;
      const n = 120;
      const span = Math.max(10, toSec - fromSec);
      const step = Math.max(1, Math.floor(span / n));
      const seed = [...name].reduce((a, c) => a + c.charCodeAt(0), 0);
      const baseWs = (0.4 + (seed % 7) * 0.45) * G;
      const hasVram = /game|python|chrome|ollama|explorer/i.test(name);
      const out: SysProcHistPoint[] = [];
      for (let i = 0; i < n; i++) {
        const w = Math.sin(i / 14 + seed) * 0.5 + 0.5;
        const ws = baseWs * (0.85 + 0.3 * w);
        out.push({
          sec: fromSec + i * step,
          ws,
          priv_b: ws * 1.1,
          vram: hasVram ? (0.8 + 4 * w) * G : 0,
          gpu_util: hasVram ? 10 + 45 * w : 0,
        });
      }
      return out;
    },
    linuxMemorySnapshot: async () => ({
      memory: { total: 33_554_432_000, available: 21_474_836_480, free: 2_147_483_648, cached: 11_811_160_064, dirty: 1_048_576, writeback: 0, swap_total: 8_589_934_592, swap_free: 8_053_063_680, slab: 1_610_612_736, committed: 14_495_514_624, commit_limit: 25_165_824_000 },
      vmstat: { page_in_kib_per_second: 12.5, page_out_kib_per_second: 0, faults_per_second: 840, major_faults_per_second: 0.5 },
      vmstat_error: null,
      processes: { unavailable: 2, processes: [
        { pid: 2411, name: "firefox", resident: 1_610_612_736, anonymous_and_shmem: 1_073_741_824, peak: 1_879_048_192 },
        { pid: 1873, name: "gnome-shell", resident: 620_756_992, anonymous_and_shmem: 402_653_184, peak: 655_360_000 },
        { pid: 3390, name: "mapio", resident: 245_366_784, anonymous_and_shmem: 150_994_944, peak: 268_435_456 },
        { pid: 2770, name: "code", resident: 512_000_000, anonymous_and_shmem: 300_000_000, peak: 530_000_000 },
        { pid: 1201, name: "Xorg", resident: 183_500_800, anonymous_and_shmem: 62_914_560, peak: 190_000_000 },
      ] },
      process_error: null,
    }),
    linuxGpuClients: async () => ({
      clients: [{ pid: 3390, device: "card0", client: { driver: "i915", pci_device: "0000:00:02.0", client_id: 17, engines_ns: { render: 2_400_000_000, copy: 120_000_000 }, capacities: {}, memory_bytes: { system: 268_435_456 } } }],
      inaccessible_processes: 0, inaccessible_descriptors: 0, unidentifiable_clients: 0,
    }),
    linuxGpuAdapters: async () => ({
      adapters: [
        { card: "card0", util: 35, vram_used: null, vram_total: null, temp_c: 58, freq_mhz: 350, power_w: 12.5 },
        { card: "card1", util: null, vram_used: null, vram_total: null, temp_c: 61, freq_mhz: 1200, power_w: null },
      ],
      nvidia: [],
    }),
    linuxDiskSnapshot: async () => mockLinuxDiskSnapshot(),
    displayAutostartGet: async () => false,
    displayAutostartSet: async (enabled) => enabled,
    fsList: async (path) => {
      const G = 1e9;
      if (!path) {
        return [
          { path: "C:", name: "C: (Windows)", is_dir: true, size: 1390 * G, total: 2000 * G, modified_ms: 0, rb: 42e8, wb: 18e8, ops: 9400, hr: 1.8e7, hw: 6e6 },
          { path: "D:", name: "D: (Games)", is_dir: true, size: 2800 * G, total: 4000 * G, modified_ms: 0, rb: 9e8, wb: 3e8, ops: 1200, hr: 1.2e6, hw: 0 },
          { path: "E:", name: "E: (Data)", is_dir: true, size: 2500 * G, total: 8000 * G, modified_ms: 0, rb: 11e8, wb: 5e8, ops: 2100, hr: 0, hw: 4.5e6 },
        ];
      }
      const base = path.replace(/\\+$/, "");
      return [
        { path: `${base}\\Program Files`, name: "Program Files", is_dir: true, size: 0, total: 0, modified_ms: Date.now() - 86400e3, rb: 3e8, wb: 0, ops: 420, hr: 0, hw: 0 },
        { path: `${base}\\Users`, name: "Users", is_dir: true, size: 0, total: 0, modified_ms: Date.now() - 3600e3, rb: 21e8, wb: 9e8, ops: 5100, hr: 8e6, hw: 3e6 },
        { path: `${base}\\Windows`, name: "Windows", is_dir: true, size: 0, total: 0, modified_ms: Date.now() - 7200e3, rb: 12e8, wb: 4e8, ops: 2800, hr: 2e6, hw: 1e6 },
        { path: `${base}\\pagefile.sys`, name: "pagefile.sys", is_dir: false, size: 16 * G, total: 0, modified_ms: Date.now() - 600e3, rb: 0, wb: 0, ops: 0, hr: 0, hw: 0 },
      ];
    },
    fsDirSizes: async (path) => {
      const G = 1e9;
      const base = path.replace(/\\+$/, "");
      return [
        { path: `${base}\\Program Files`, size: 142 * G, files: 84200, folders: 9100 },
        { path: `${base}\\Users`, size: 618 * G, files: 312000, folders: 28400 },
        { path: `${base}\\Windows`, size: 38 * G, files: 196000, folders: 41000 },
      ];
    },
    onSys: async (cb) => {
      const G = 1e9;
      const names = ["chrome.exe", "Code.exe", "python.exe", "Lightroom.exe", "msedge.exe", "steam.exe", "explorer.exe", "svchost.exe", "Photoshop.exe"];
      const base = names.map((_n, i) => 2.6e9 / (i + 1) ** 0.9 + 2e8);
      let k = 0;
      const id = setInterval(() => {
        k++;
        const procs = names.flatMap((n, i) => Array.from({ length: i === 0 ? 6 : i < 3 ? 3 : 1 }, (_, j) => {
          const ws = (base[i] / (i === 0 ? 6 : i < 3 ? 3 : 1)) * (1 + 0.05 * Math.sin(k / 9 + i + j)) + (n === "python.exe" ? Math.min(k, 80) * 4e6 : 0);
          return { pid: 1000 + i * 10 + j, name: n, working_set: ws, private: ws * 1.1, peak: ws * 1.2 };
        }));
        const inUse = procs.reduce((a, p) => a + p.working_set, 0) + 9 * G;
        const ram = { total: 64 * G, available: 64 * G - inUse, standby: 20 * G, modified: 0.4 * G, free: 2 * G, in_use: inUse, commit: inUse * 1.4, commit_limit: 120 * G, commit_peak: inUse * 1.5, kernel_paged: 1.8 * G, kernel_nonpaged: 1.9 * G, system_cache: 3.4 * G, compressed: 1.1 * G, pages_per_s: 120 + 80 * Math.sin(k / 5), faults_per_s: 40000 + 9000 * Math.sin(k / 7), processes: 480, threads: 9800, handles: 210000 };
        const eng = (kind: string, u: number) => ({ kind, util: Math.max(0, Math.min(100, u)) });
        const gpus = [{
          luid: "luid_0x0_0x1", name: "NVIDIA GeForce RTX 4090", vendor: "NVIDIA", vram_total: 24 * G, shared_total: 32 * G, dedicated_used: (9 + 3 * Math.sin(k / 20)) * G, shared_used: 0.4 * G,
          engines: [eng("3D", 55 + 35 * Math.sin(k / 6)), eng("Copy", 6 + 5 * Math.sin(k / 3)), eng("VideoDecode", k % 40 < 10 ? 30 : 0), eng("Cuda", 12), eng("VideoEncode", 0)],
          procs: [{ pid: 2624, name: "Game.exe", util: 55, dedicated: 9 * G, shared: 0.1 * G, engine: "3D" }, { pid: 1000, name: "chrome.exe", util: 4, dedicated: 1.2 * G, shared: 0.1 * G, engine: "3D" }, { pid: 1021, name: "python.exe", util: 12, dedicated: 0.9 * G, shared: 0.3 * G, engine: "Cuda" }, { pid: 1050, name: "explorer.exe", util: 0.3, dedicated: 0.4 * G, shared: 0, engine: "3D" }],
          temp_c: 52 + 8 * Math.sin(k / 12), power_w: 180 + 120 * Math.sin(k / 6), power_limit_w: 450, clock_mhz: 2400 + 300 * Math.sin(k / 6), clock_max_mhz: 3105, mem_clock_mhz: 10501, fan_pct: 40, pstate: "P2",
          pcie_link: "PCIe 4.0 ×16", pcie_max: "PCIe 4.0 ×16",
        }];
        // Preview CPU: a slow sine for the split, and the busiest mock processes doing a share of the disk bytes.
        const cpuTotal = 22 + 14 * Math.sin(k / 9) + 6 * Math.sin(k / 2.3);
        const kern = cpuTotal * (0.35 + 0.1 * Math.sin(k / 5));
        const cpu = { total_pct: cpuTotal, kernel_pct: kern, user_pct: cpuTotal - kern, cores: 16 };
        const proc_io = names.slice(0, 5).map((n, i) => ({
          pid: 1000 + i * 17, name: n, r_bps: (i === 2 ? 0 : 14e6 / (i + 1)) * (1 + 0.3 * Math.sin(k / 4 + i)), w_bps: (i === 2 ? 22e6 : 3e6 / (i + 1)) * (1 + 0.2 * Math.cos(k / 3 + i)),
          r_ops: 200 / (i + 1), w_ops: 60 / (i + 1), cpu_pct: Math.max(0, 9 / (i + 1) + 2 * Math.sin(k / 6 + i)), scope: "windows-transfer",
        }));
        cb({ t: Date.now(), ram, procs, gpus, cpu, proc_io });
      }, 1000);
      return () => clearInterval(id);
    },
    benchHistory: async (before, count) => benchRuns.filter(r => before == null || r.id < before).sort((a, b) => b.id - a.id).slice(0, count),
    benchSummaries: async () => benchRuns,
    benchRun: async (id) => benchRuns.find((r) => r.id === id) ?? null,
    // Browser preview: no files to read; a test page can set window.__mapioSeriesFixture to answer instead.
    benchSeries: async (req) => {
      const fx = (window as unknown as { __mapioSeriesFixture?: unknown }).__mapioSeriesFixture;
      if (typeof fx === "function") return fx(req);
      throw new Error("needs the desktop app");
    },
    benchSeriesPath: async (path, fromS, toS, maxPoints, lines) => {
      const fx = (window as unknown as { __mapioSeriesFixture?: unknown }).__mapioSeriesFixture;
      if (typeof fx === "function") return fx({ path, fromS, toS, maxPoints, lines });
      throw new Error("needs the desktop app");
    },
    benchDelete: async (id) => (benchRuns = benchRuns.filter((r) => r.id !== id)),
    onBench: async (cb) => {
      benchSubs.add(cb);
      return () => void benchSubs.delete(cb);
    },
    onBenchSaveError: async () => () => {},
    onDisks: async (cb) => {
      // Preview: three disks with believable queue depth, latency and size mixes.
      const specs = [
        { n: 0, model: "Example NVMe SSD A", bus: "NVMe", link: "PCIe 4.0 ×4", protocol: "NVMe (stornvme)", size: 2e12, letters: ["C:"], base: 900, lat: 70, qd: 2.2 },
        { n: 1, model: "Example NVMe SSD B", bus: "NVMe", link: "PCIe 4.0 ×4", protocol: "NVMe (stornvme)", size: 4e12, letters: ["D:"], base: 300, lat: 90, qd: 1.1 },
        { n: 2, model: "Example hard drive C", bus: "SATA", link: "SATA", protocol: "AHCI (storahci)", size: 8e12, letters: ["E:"], base: 60, lat: 6500, qd: 3.5 },
      ];
      const hist = new Map<number, DiskSec[]>();
      const lb = (us: number) => Math.max(0, Math.min(24, Math.floor(Math.log2(Math.max(1, us)))));
      const sample = (mean: number) => mean * Math.exp((Math.random() + Math.random() + Math.random() - 1.5) * 0.9);
      const id = setInterval(() => {
        const t = Math.floor(Date.now() / 1000);
        const out: DiskFrame[] = specs.map((d) => {
          const wave = 0.6 + 0.5 * Math.sin(t / 9 + d.n) + (Math.random() < 0.1 ? 1.5 : 0);
          const iops = Math.max(0, d.base * wave * (0.8 + Math.random() * 0.4));
          const rFrac = 0.55 + 0.2 * Math.sin(t / 13 + d.n);
          const lat_r = new Array(25).fill(0);
          const lat_w = new Array(25).fill(0);
          const sizes = new Array(16).fill(0);
          const rs: number[] = [];
          const ws: number[] = [];
          for (let i = 0; i < 400; i++) {
            const isR = Math.random() < rFrac;
            const us = sample(d.lat * (1 + wave * 0.3));
            (isR ? rs : ws).push(us);
            (isR ? lat_r : lat_w)[lb(us)]++;
            sizes[Math.min(15, Math.floor(Math.random() < 0.6 ? 3 : 3 + Math.random() * 9))]++;
          }
          const pct = (a: number[], q: number) => (a.length ? [...a].sort((x, y) => x - y)[Math.floor(q * (a.length - 1))] : 0);
          const size_avg = 4096 * (1 + Math.random() * 8);
          const sec: DiskSec = {
            t,
            r_iops: iops * rFrac,
            w_iops: iops * (1 - rFrac),
            r_bps: iops * rFrac * size_avg,
            w_bps: iops * (1 - rFrac) * size_avg,
            qd_avg: d.qd * wave,
            qd_peak: Math.ceil(d.qd * wave * (1.5 + Math.random() * 2)),
            r_p50: pct(rs, 0.5),
            r_p99: pct(rs, 0.99),
            w_p50: pct(ws, 0.5),
            w_p99: pct(ws, 0.99),
            r_avg: rs.reduce((a, b) => a + b, 0) / Math.max(1, rs.length),
            w_avg: ws.reduce((a, b) => a + b, 0) / Math.max(1, ws.length),
            size_avg,
            seq_pct: d.bus === "SATA" ? 70 : 25 + Math.random() * 20,
            busy: Math.min(100, d.qd * wave * 30),
          };
          const h = hist.get(d.n) ?? [];
          h.push(sec);
          if (h.length > 120) h.shift();
          hist.set(d.n, h);
          return {
            n: d.n,
            model: d.model,
            serial: "PREVIEW",
            bus: d.bus,
            link: d.link,
            protocol: d.protocol,
            driver: d.bus === "SATA"
              ? { name: "Microsoft's SATA driver", short: "StorAHCI, SATA", service: "storahci", version: "", route: null, experimental: false, note: null, hides_drive: false }
              : { name: "Microsoft's StorNVMe driver", short: "StorNVMe, classic", service: "stornvme", version: "", route: null, experimental: false, note: null, hides_drive: false },
            size: d.size,
            letters: d.letters,
            now: sec,
            qd_now: Math.round(d.qd * wave),
            pdh_qd: Math.round(d.qd * wave),
            busy: sec.busy,
            split_iops: Math.random() * 3,
            hist: [...h],
            lat_r,
            lat_w,
            sizes,
            r_p95: pct(rs, 0.95),
            w_p95: pct(ws, 0.95),
            top_procs: [["chrome.exe", 4200, 5.1e8], ["System", 2300, 3.2e8], ["Code.exe", 900, 4.4e7], ["svchost.exe", 300, 1.2e7]],
            top_files: [["C:\\pagefile.sys", 1800, 2.2e8], ["C:\\Users\\user\\AppData\\Local\\Google\\Chrome\\User Data\\Default\\History", 700, 2.9e7], ["(file system metadata)", 600, 9e6]],
            health: d.bus === "NVMe" ? { temp_c: 41 + d.n * 4, used_pct: 3 + d.n * 2, read_bytes: 4.1e13, written_bytes: 2.7e13, power_on_hours: 5210, spare_pct: 100 } : null,
          };
        });
        cb(out);
      }, 1000);
      return () => clearInterval(id);
    },
    installPawnio: async () => "Mock preview: PawnIO installed.",
  };
}

/** Name shown for the top of the tree; set from the platform at startup. */
export const rootLabel = { name: "This PC" };
export const api: Api = inTauri ? tauriApi : mockApi();

const iconCache = new Map<string, Promise<string | null>>();
export function procIcon(name: string, exe?: string | null): Promise<string | null> {
  let p = iconCache.get(name);
  if (!p) {
    p = api.procIcon(name, exe).catch(() => null);
    iconCache.set(name, p);
  }
  return p;
}
