import type { ProbeSnapshot } from "./probe";

export interface FNode {
  p: string; // full path ("" = This PC)
  n: string; // name
  f: boolean; // leaf (file)
  o?: boolean; // "N more" bucket
  a: number; // area weight
  hr: number; // read heat, bytes/s
  hw: number; // write heat, bytes/s
  rb: number;
  wb: number;
  ro: number;
  wo: number;
  dl: number;
  rn: number;
  /** Operations whose byte count is unknown (fanotify); rb/wb exclude them. Omitted when zero. */
  uo?: number;
  lt: number; // last activity ms
  pr: [string, number, number][]; // [program, bytes read, bytes written]
  c?: FNode[];
}

export interface FeedEv {
  k?: number; // client-side row id
  t: number;
  pr: string;
  op: "read" | "write" | "delete" | "rename" | "create";
  /** Producer event category when the source can identify it; older history and ETW rows omit it. */
  category?: CollectorEventCategory;
  /** Linux collector producer; absent when the producer cannot distinguish its source. */
  source?: CollectorEventSource;
  p: string;
  b: number;
  /** True when the producer gave an operation but no byte count (fanotify): `b` is not a measurement. */
  bytes_unknown?: boolean;
}

export type CollectorEventCategory =
  | "scalar_read" | "scalar_write" | "vectored_read" | "vectored_write"
  | "async_read" | "async_write" | "mmap_read" | "mmap_write"
  | "create" | "delete" | "rename";
export type CollectorEventSource = "bpftrace" | "libbpf_core" | "fanotify";
export interface CollectorCoverage {
  source: CollectorEventSource;
  events: { category: CollectorEventCategory; state: "supported" | "unsupported" }[];
}

export interface Session {
  since: number;
  rb: number;
  wb: number;
  ro: number;
  wo: number;
  dl: number;
  rn: number;
  /** Operations whose byte count is unknown; rb/wb exclude them. */
  uo?: number;
  drives: { d: string; rb: number; wb: number }[];
}

export interface Totals {
  session: Session;
  r_bps: number;
  w_bps: number;
  eps: number;
  dropped: number;
  sampling: boolean;
  unresolved_pct: number;
  nodes: number;
}

export interface Frame {
  t: number;
  focus: string;
  root: FNode | null;
  feed: FeedEv[];
  totals: Totals;
}

export interface TopItem {
  p: string;
  hr: number;
  hw: number;
  rb: number;
  wb: number;
  ops: number;
  /** Operations whose byte count is unknown (fanotify); omitted when zero. */
  uo?: number;
  lt: number;
}

export interface ProcTop {
  name: string;
  exe: string | null;
  hr: number;
  hw: number;
  rb: number;
  wb: number;
  ops: number;
  uo?: number;
}

export interface Tops {
  files: TopItem[];
  folders: TopItem[];
  procs: ProcTop[];
}

export type Scope = "live" | "5m" | "1h" | "session" | "24h";
export type RankKind = "folders" | "files" | "procs" | "drives";

export interface RankRow {
  k: string;
  rank: number;
  prev: number | null;
  rb: number;
  wb: number;
  ops: number;
  /** Operations whose byte count is unknown (fanotify); rb/wb exclude them. Omitted when zero. */
  uo?: number;
  hr: number;
  hw: number;
  trend: number[];
}

export interface Rankings {
  kind: RankKind;
  from: number;
  to: number;
  step: number;
  has_prev: boolean;
  rows: RankRow[];
}

export interface ChildInfo {
  p: string;
  n: string;
  total: number;
  rate: number;
}

export interface DriveInfo {
  d: string;
  label: string;
  total: number;
  free: number;
  removable: boolean | null;
  virtual_mount?: boolean | null;
  iface?: string;
  link?: string;
  /** File system ("NTFS", "ReFS", "exFAT", ...); empty when it could not be read. */
  fs?: string;
}

export interface SeriesSet {
  from: number;
  step: number;
  n: number;
  series: { p: string; r: number[]; w: number[]; total: number }[];
  truncated: boolean;
}

export interface DriveTick {
  d: string;
  r: number;
  w: number;
}

export interface TpPoint {
  t: number;
  d: string;
  r: number;
  w: number;
}

export interface HistoryFrame {
  t: number;
  root: FNode | null;
  feed: FeedEv[];
  activity: EventActivityResult;
  tops: Tops;
  rows: number;
  /** Rows the span holds in all; more than `rows` only when the load was cut at its limit. */
  total_rows?: number;
  truncated: boolean;
}

export interface EventActivityPoint {
  sec: number;
  path: string;
  proc_name: string;
  category: CollectorEventCategory;
  source: CollectorEventSource;
  bytes: number;
  ops: number;
  /** Operations whose byte count is unknown; `bytes` excludes them. */
  unknown_ops: number;
}

export type EventActivityResult =
  | { status: "unsupported"; reason: string }
  | { status: "empty"; source: string; coverage: CollectorCoverage }
  | { status: "data"; samples: EventActivityPoint[]; source: string; coverage: CollectorCoverage }
  | { status: "error"; reason: string };

export interface WatchRule {
  path: string;
  threshold: number;
  window_s: number;
}

export interface Settings {
  heat_half_life_s: number;
  mass_half_life_s: number;
  retention_hours: number;
  /** history.db size cap in MiB (64-65536, default 2048); oldest history is pruned first above it. */
  history_cap_mb?: number;
  area_mode: "speed" | "bytes" | "ops";
  noise: Record<string, boolean>;
  hidden_paths: string[];
  watch: WatchRule[];
  alerts: boolean;
  theme: "system" | "dark" | "light" | "glacier" | "quartz" | "multiverse";
  close_to_tray: boolean;
}

export interface ViewFilters {
  procs: string[];
  ops: { read: boolean; write: boolean; delete: boolean; rename: boolean };
  exts: string[];
  min_io: number;
  pattern: string;
}

export interface PresetInfo {
  id: string;
  label: string;
  desc: string;
}

export interface Status {
  platform?: "linux" | "windows";
  display_mode?: boolean;
  /** Windows: why the sign-in task is unsafe to keep (the program is in a folder non-administrators can change). */
  autostart_warning?: string | null;
  rotation_secs?: number;
  start_view?: string;
  elevated: boolean;
  capturing: boolean;
  /** True while a benchmark runs and capture is stopped on purpose. */
  paused?: boolean;
  error: string | null;
  db: string;
  /** How settings.json was found at startup. When status is "unreadable" (or "recovered" without bad_file),
   * set_settings refuses with a message: show it and do not offer to save. */
  settings?: SettingsLoad;
}

export interface LinuxMemoryFrame {
  memory: { total: number; available: number | null; free: number | null; cached: number | null; dirty: number | null; writeback: number | null; swap_total: number | null; swap_free: number | null; slab: number | null; committed: number | null; commit_limit: number | null };
  vmstat: { page_in_kib_per_second: number | null; page_out_kib_per_second: number | null; faults_per_second: number | null; major_faults_per_second: number | null };
  vmstat_error: string | null;
  processes: { processes: { pid: number; name: string; resident: number | null; anonymous_and_shmem: number | null; peak: number | null }[]; unavailable: number } | null;
  process_error: string | null;
}

/** One /proc/diskstats row (linux_disk_snapshot, Rust linux_disk::DiskCounters): a whole device or partition, counters since boot. */
export interface LinuxDiskCounters {
  major: number; minor: number; name: string;
  reads: number; read_sectors: number; read_ms: number;
  writes: number; write_sectors: number; write_ms: number;
  in_flight: number; io_ms: number; weighted_io_ms: number;
}

/** Device-wide GPU readings (linux_gpu_adapters): sysfs adapters (i915, xe, amdgpu) and nvidia-smi rows. */
export interface LinuxGpuAdapters {
  adapters: { card: string; util: number | null; vram_used: number | null; vram_total: number | null; temp_c: number | null; freq_mhz: number | null; power_w: number | null }[];
  nvidia: { index: number; name: string; util: number | null; vram_used_mib: number | null; vram_total_mib: number | null; temp_c: number | null; power_w: number | null; clock_mhz: number | null; mem_clock_mhz: number | null }[];
}

export interface LinuxGpuFrame {
  clients: { pid: number; device: string; client: { driver: string; pci_device: string | null; client_id: number; engines_ns: Record<string, number>; capacities: Record<string, number>; memory_bytes: Record<string, number> } }[];
  inaccessible_processes: number;
  inaccessible_descriptors: number;
  unidentifiable_clients: number;
}

/** Settings file state at startup: "recovered" = the file was not valid and was kept as bad_file (defaults in use). */
export interface SettingsLoad {
  status: "ok" | "missing" | "recovered" | "unreadable";
  bad_file?: string;
  error?: string;
}

/** health command: capture and disk-session counters (monotone since capture started). */
export interface HealthCounters {
  capturing: boolean;
  events: number;
  dropped: number;
  unresolved: number;
  /** Disk completions that arrived after their second closed; null when the disk session is not running. */
  late_drops: number | null;
  /** ETW buffers lost; null = not available (no backend source yet). */
  etw_lost: number | null;
  /** Linux collector: events the kernel ring buffer dropped before the collector read them, this connection ("Lost N events" for bpftrace). Absent on Windows. */
  collector_lost?: number;
  /** Linux collector: events this desktop was too slow to take, dropped for it alone, this connection. Absent on Windows. */
  collector_dropped?: number;
  /** Linux collector: samples deliberately not reported (sockets, pipes, vanished files). Not a loss. */
  collector_filtered?: number;
  /** Explicit category coverage of the Linux producer, independent of connection state. */
  collector_coverage?: CollectorCoverage;
}

/** history_state command: the history database's state. */
export interface HistoryState {
  status: "starting" | "ok" | "pruned" | "recovered" | "off";
  size_bytes: number;
  cap_bytes: number;
  bad_file?: string;
  error?: string;
  pruned_rows: number;
  failed_writes: number;
  /** Messages dropped because the history queue was full. */
  dropped_msgs?: number;
  /** Seconds parked in the spill file because the writer queue was full (written later, not lost). */
  spilled_msgs?: number;
  replayed_msgs?: number;
  /** An older database: it works, but its file only shrinks after history_compact (manual). */
  convertible?: boolean;
  /** Last manual compaction: "<ms> ok: ..." or "<ms> failed: ..."; never retried automatically. */
  compact?: string;
  /** The last maintenance run hit its time budget; the rest runs at the next one. */
  maintenance_pending?: boolean;
  /** A manual compaction is running (the backend refuses a second one). */
  compacting?: boolean;
  /** Bytes of database pages in use: what the data limit counts (size_bytes is the file plus its log). */
  data_bytes?: number;
  /** Oldest second held, at the last check. */
  oldest_sec?: number;
}

export interface Alert {
  path: string;
  files: number;
  window_s: number;
}

export const DEFAULT_FILTERS: ViewFilters = {
  procs: [],
  ops: { read: true, write: true, delete: true, rename: true },
  exts: [],
  min_io: 0,
  pattern: "",
};

/** One second of one physical disk (from the kernel's disk-request events). Latencies in µs. */
export interface DiskSec {
  t: number;
  r_iops: number;
  w_iops: number;
  r_bps: number;
  w_bps: number;
  qd_avg: number;
  qd_peak: number;
  r_p50: number;
  r_p99: number;
  w_p50: number;
  w_p99: number;
  r_avg: number;
  w_avg: number;
  size_avg: number;
  seq_pct: number;
  busy: number;
}

export interface DiskHealth {
  temp_c: number;
  used_pct: number;
  read_bytes: number;
  written_bytes: number;
  power_on_hours: number;
  spare_pct: number;
}

/** Everything about one physical disk, sent once a second. */
/** A physical drive's identity as the read-only query returns it (the raw-target lock and the Setup row show it before a run). */
export interface RawIdentity {
  disk_number: number;
  model: string;
  serial: string;
  size: number;
}

export interface DiskFrame {
  n: number;
  /** Linux namespace path (/dev/nvme0n1) when the disk has one; the probe of a bare disk is named by it. */
  dev?: string;
  model: string;
  serial: string;
  /** Firmware revision, when the device reports one. */
  fw?: string;
  bus: string;
  link?: string;
  protocol?: string;
  size: number;
  letters: string[];
  now: DiskSec;
  qd_now: number;
  pdh_qd: number;
  busy: number;
  split_iops: number;
  hist: DiskSec[];
  /** Last 10 s: latency histograms (bucket i = 2^i..2^(i+1) µs) and size histogram (512 B << i). */
  lat_r: number[];
  lat_w: number[];
  sizes: number[];
  r_p95: number;
  w_p95: number;
  top_procs: [string, number, number][];
  top_files: [string, number, number][];
  health: DiskHealth | null;
  /** Why there is no health reading (Linux: "requires root/nvme admin access", busy, under test). Shown in place of the strip. */
  health_note?: string | null;
  /** The storage driver that serves the disk and the route its own pages are read through. */
  driver?: DriveDriver | null;
  /** Linux blk-mq hardware dispatch queues and the per-queue request ceiling (queue/nr_requests). Absent on Windows. */
  hw_queues?: number | null;
  nr_requests?: number | null;
  /** Linux block trace: true while lat_r, lat_w and sizes carry the last 10 s; the lost and unmatched counts are collector-wide. */
  hist_active?: boolean;
  hist_lost?: number;
  hist_unmatched?: number;
}

/**
 * History replay result shared by Windows and Linux. `available` with an empty `samples` array means the query
 * succeeded but no disk samples were recorded for that window. `unsupported` means the producer or history storage
 * is unavailable. A failed query rejects the Tauri invocation and is handled separately by the caller.
 */
export type DiskHistoryResult =
  | { status: "unsupported"; reason: string }
  | {
      status: "available";
      samples: DiskFrame[];
      source: string;
      available_metrics: string[];
      unavailable_metrics: string[];
    };

/** Native benchmark (Rust bench.rs). */
/** Rust `QuietGateCfg`: the quiet gate's limits. `DEFAULT_QUIET_GATE` seeds the editor (Rust `DEFAULT_QUIET_*`). */
export interface QuietGateSettings {
  cpu_max_pct: number;
  disk_max_mbps: number;
  disk_max_iops: number;
  refuse: boolean;
}

export const DEFAULT_QUIET_GATE: QuietGateSettings = { cpu_max_pct: 10, disk_max_mbps: 10, disk_max_iops: 200, refuse: false };

/** A sweep over one base row (engine `sweep.rs`). Each step is an ordinary row; the result records the sweep. */
export type BenchSweep =
  | { kind: "range"; axis: "qd" | "threads" | "block_size"; from: number; to: number; doubling: boolean; step?: number }
  | { kind: "list"; axis: "qd" | "threads" | "block_size"; values: number[] }
  | { kind: "rate_curve"; percent: number[]; stop_avg_us?: number }
  | { kind: "latency_search"; target_us: number; percentile: number; max_qd: number }
  /** Volume fullness levels (engine filler.rs): ballast files in MapIO's test folder bring the volume to each level before its row. */
  | { kind: "fullness"; levels_pct: number[]; max_fill_gib?: number };

/** Outside start and stop signals (engine `control.rs`): the run waits at a gate until the start signal. */
export interface BenchStartControl {
  name: string;
  /** Linux only: the folder that holds the signal files (absolute, owned by you, not writable by others). */
  dir?: string;
  /** Longest wait at the gate for the start signal, seconds (1 to 365 days). Absent = wait without a limit. */
  wait_limit_s?: number;
}

export interface WorkloadStream {
  name: string;
  bs: number;
  seq: boolean;
  read_pct: number;
  qd: number;
  threads: number;
  rate_mbps?: number;
}

export type CipherSuite = "xts128" | "xts256" | "gcm128" | "gcm256" | "cha_cha20_poly1305";
export interface BenchTest {
  cipher?: CipherSuite;
  streams?: WorkloadStream[];
  name: string;
  bs: number;
  qd: number;
  /** Threads (CrystalDiskMark's T); requests in flight = qd x threads. */
  threads?: number;
  seq: boolean;
  read_pct: number;
  secs?: number;
  ramp?: number;
  /** Run until this many requests were measured (tail percentiles). */
  min_ops?: number;
  /** Run until this many bytes moved (a fill pass). */
  min_bytes?: number;
  /** Longest it may run while waiting for min_ops / min_bytes / steady state. */
  cap?: number;
  /** Steady-state gate: round length in seconds. */
  steady?: number;
  /** Build list 17: the metric the steady verdict and stop rule read: "mbps" (default), "iops", "lat_mean" or "lat_p99". */
  steady_metric?: string;
  /** A conditioning pass, left out of the curves. */
  pre?: boolean;
  /** Idle pause in seconds before this test starts (overrides gap_ms). */
  delay_s?: number;
  /** FlushFileBuffers after every write (database sync log pattern). */
  flush?: boolean;
  /** Split min_bytes evenly across threads; finishes when slowest worker finishes (AI checkpoint). */
  split_bytes?: boolean;
  offset_mb?: number;
  range_mb?: number;
  align?: number;
  dist?: string;
  no_repeat?: boolean;
  /** Legacy alias for `no_repeat` in older saved results/profiles. */
  norandommap?: boolean;
  /** spec.rs TestSpec::disable_slat: no accept-time clock read, so no slat/clat split. */
  disable_slat?: boolean;
  rate_iops?: number;
  rate_mbps?: number;
  arrival?: string;
  refill_pct?: number;
  /** spec.rs TestSpec::warm_source. Absent = the OS default (Linux on, Windows on from 1 MiB). */
  warm_source?: boolean;
  trim_mix_pct?: number;
  trim_opt_in?: boolean;
  /**
   * Phase-step kind (Task 2 serde name `step_kind` on TestSpec). Absent or "workload" = an ordinary timed row.
   * "sprandom" = SPRandom pass (write op), "trim" = TRIM block (needs trim_opt_in), "idle" = pause for `secs`.
   */
  step_kind?: "workload" | "sprandom" | "trim" | "idle";
  /** SPRandom over-provisioning ratio, 0.01..0.99 (engine default 0.15). Read only when step_kind is "sprandom". */
  spr_op?: number;
  /** SPRandom region count, >= 1 (engine default 100). */
  spr_num_regions?: number;
  /** SPRandom cache size in MiB; 0 or absent = disabled. Must stay below the region size. */
  spr_cache_mb?: number;
  size_mix?: { bs: number; pct: number }[];
  burst?: number;
  burst_delay_us?: number;
  latency_target_us?: number;
  compress_pct?: number;
  dedupe_pct?: number;
  trim_pct?: number;
  think_us?: number;
  fsync_every?: number;
  shared_qd?: number;
  flush_ms?: number;
  flush_bytes?: number;
  /** Flush/fsync the test file at the close of each write pass (writes only). */
  fsync_at_close?: boolean;
  /** Number of test files for a multi-file row, 1..64 (created file targets only). */
  file_count?: number;
  /** I/O engine: "win32" (default) or "dstorage" (DirectStorage 1.4). */
  engine?: "win32" | "dstorage";
  ds_format?: "uncompressed" | "gpugdeflate" | "cpugdeflate" | "gpuzstd" | "cpuzstd" | "gpugacl" | "cpugacl";
  ds_destination?: "memory" | "gpu";
  ds_staging_mb?: number;
  ds_batch_size?: number;
  ds_queue_capacity?: number;
  ds_cpu_threads?: number;
  ds_sustained?: boolean;
  ds_archive_path?: string;
  ds_adapter_index?: number;
  ds_submit_threads?: number;
  ds_access_pattern?: "sequential" | "random" | "mixed_game";
  ds_compress_preset?: "raw_assets" | "game_mix" | "high_entropy";
  ds_workload_mode?: "sustained" | "level_load" | "open_world_random" | "sustained_thermal";
  ds_vram_ring_mb?: number;
  ds_validate_spot_chunks?: number;
  repeat?: number;
  /** Failed requests this test tolerates before it stops (error budget). Absent = stop on the first. Flagged, never a headline. */
  error_budget?: number;
  /** Replay this recorded I/O trace instead of the pattern. Test files only; one thread. */
  replay_trace?: string;
  /** Replay speed factor (2 = twice as fast). Default 1. */
  replay_scale?: number;
  /** Idle compression: no gap between replayed requests is longer than this many ms. */
  replay_idle_cap_ms?: number;
  /** Record every request this pass submits to this fio iolog v3 file. */
  record_trace?: string;
}
export interface BenchTuning {
  loop_mode?: "batch" | "lookaside";
  stats?: "full" | "lean";
  clock?: "submit" | "batch";
  priority?: "normal" | "above_normal" | "highest";
  open?: "mapio" | "diskspd";
  prealloc?: boolean;
  cycles?: boolean;
  /**
   * I/O engine. "native" (default): IOCP on Windows, io_uring on Linux. "ioring": Windows IoRing (Linux refuses it).
   * "passthrough": NVMe commands straight to the driver (io_uring uring_cmd on /dev/ngXnY on Linux, SCSI READ(16)/WRITE(16)
   * through StorNVMe on Windows); raw NVMe targets only, refused with a reason before any I/O otherwise. Records saved
   * with "default" read as "native". "libaio" (Linux native AIO, unbuffered, queue depth 2 and up) and "preadv2" (Linux
   * blocking preadv2/pwritev2 with the rwf_* flags, queue depth 1 only) are Linux only; see src-tauri/src/bench/io_knobs.rs.
   */
  engine?: "native" | "ioring" | "passthrough" | "libaio" | "preadv2";
  /** preadv2 only: RWF_HIPRI (polled completion hint). Ignored by every other engine; the run refuses it there. */
  rwf_hipri?: boolean;
  /** preadv2 only: RWF_DSYNC (per-request data sync). Ignored by every other engine; the run refuses it there. */
  rwf_dsync?: boolean;
  /** preadv2 only: RWF_NOWAIT. Needs unbuffered I/O; the run refuses it on buffered I/O. */
  rwf_nowait?: boolean;
  /** Registered buffers and file (io_uring fixed buffers and files; IoRing registration). Refused on IOCP. */
  registered?: boolean;
  /** Completion polling: spin (both systems), iopoll or sqpoll (Linux io_uring). */
  poll?: "none" | "spin" | "iopoll" | "sqpoll";
  /** Requests per submit call (fio iodepth_batch_submit). 0 or empty = no batching. */
  submit_batch?: number;
  /** Completions a wait must return (fio iodepth_batch_complete_min). 0 or empty = 1. */
  reap_min?: number;
  /** Most completions one wait takes (fio iodepth_batch_complete_max). 0 or empty = 64. */
  reap_max?: number;
}
export type BenchTarget =
  | { kind: "file"; drive: string }
  | { kind: "physical"; disk_number: number; serial: string }
  /** A file MapIO did not create: never created, filled, written or deleted. Read-only: a test that writes is refused. */
  | { kind: "existing_file"; path: string; contents_known_valid?: boolean };
export interface EngineStatus { name: string; label: string; kind: "internal" | "external"; default: boolean; available: boolean; reason: string | null; program: string | null; }
/** A reviewer method (the other tool's test list, timing and statistic, copied by MapIO): from `bench_methods`. */
export interface MethodInfo {
  id: string;
  tool: string;
  tool_version: string;
  title: string;
  /** What the method copies from the tool. */
  copies: string;
  /** How this mode differs from the tool. */
  differs: string;
  /** The statistic the tool reports, and the label it is shown under. */
  statistic: string;
  /** Native: MapIO's engine copies the method. External: the tool's own program runs it. */
  kind: "Native" | "External";
  /** The headline the method's runs report (the UI words its headline from this). */
  headline_policy: "median" | "peak";
  /** The one file span the method accepts, MiB; absent = any. The editor sends it when the method is chosen. */
  file_mb?: number | null;
}

export type CellRun = { host:number; member:number; launch_ms:number };
export interface BenchConfig {
  cell?: CellRun;
  drive: string;
  /** Workload category of the run (consumer, prosumer, enterprise, pts or custom), set at run start from the profile. */
  category?: string;
  /** The reviewer method id this run copies (absent = MapIO's own burst method). */
  method?: string;
  /** The burst protocol (see the engine's BenchConfig); a drive map run is refused without it. */
  burst_protocol?: boolean;
  /** The burst protocol's numbers (bench/burst_protocol.rs BurstSettings). Every field is optional: the engine fills a missing one with its default. */
  burst_settings?: Partial<BurstSettings>;
  /** The operator's TRIM opt-in for a drive map run's recovery gaps; only ever set by the operator. */
  drive_map_trim_opt_in?: boolean;
  /** Drive map: how many times the whole matrix runs (absent = 1). Refused above 10 by the engine. */
  drive_map_repeats?: number;
  /** Drive map: rotate the cell order between repeats (absent = off). */
  drive_map_rotate?: boolean;
  expected_target_identity?: string;
  /** Settings the UI did not send to the engine (saved in the run record). */
  not_applied?: string[];
  /** A sweep over the one base row (see BenchSweep). */
  sweep?: BenchSweep;
  /** Outside start and stop signals (see BenchStartControl). */
  start_control?: BenchStartControl;
  target?: BenchTarget;
  confirm_token?: string;
  /** The secure erase a PTS run on a raw disk starts with; chosen with each confirmation, never saved. */
  erase?: "format" | "format_crypto" | "sanitize_block" | "sanitize_crypto";
  /** Development runs: do not wait for the quiet gate (recorded, and a PTS departure). */
  dev_skip_quiet_gate?: boolean;
  /** The quiet gate's limits and whether a failed gate refuses (Rust `QuietGateCfg`; default warn). */
  quiet_gate?: QuietGateSettings;
  size_mb: number;
  secs: number;
  tests: BenchTest[];
  label: string;
  headline_policy?: "median" | "peak";
  repeat?: number;
  gap_ms?: number;
  pass_gap_ms?: number;
  warmup?: boolean;
  no_retest?: boolean;
  unbuffered?: boolean;
  write_through?: boolean;
  pattern?: "random" | "zero" | "repeat" | "unique" | "cdm_z";
  affinity?: "auto" | "none" | "round_robin" | "spread_cores" | "l3_local" | "p_first" | "e_first" | "groups";
  affinity_start?: number;
  affinity_list?: number[];
  /** Buffer NUMA placement: "none", "local" (the drive's node) or "node:N". */
  numa?: string;
  large_pages?: boolean;
  separate_buffers?: boolean;
  sync_q1?: boolean;
  /** Rows whose block is not a whole number of the volume's logical sectors are skipped and named instead of refusing the run (no sweep plan). */
  skip_sub_sector_rows?: boolean;
  io_engine?: string;
  tool_paths?: Record<string, string>;
  /** Keep live file-activity tracking on during the run (default off: it is paused so it cannot disturb the test). */
  tracking_active?: boolean;
  /** read the drive's NVMe health log (and OCP C0h when present) once a second during every row. Default off. */
  drive_telemetry?: boolean;
  per_entry_stamp?: boolean;
  seed?: number;
  tuning?: BenchTuning;
  sprandom?: boolean;
  spr_op?: number;
  spr_num_regions?: number;
  spr_cache_mb?: number;
  allow_busy_drive?: boolean;
  ds_standard_id?: string;
  /** Read-back data verification: off (default), on_read, or write_then_verify (the engine refuses what it cannot check). */
  verify?: "off" | "on_read" | "write_then_verify";
  /** bench/verify.rs VerifyAlgo: the verify header digest. Not sent for crc32c (the default). */
  verify_algo?: "crc32c" | "xxhash64" | "sha256";
  /** bench/spec.rs BenchConfig::verify_ram_pct: the share (0 to 100 %) of the memory free at the start that the verify map may
   * use; a larger map goes to a file in MapIO's data folder. Empty = 50. */
  verify_ram_pct?: number;
  /** bench/spec.rs BenchConfig::flush_timeout_s: the fsync limit in seconds (Linux io_uring and Windows FlushFileBuffers). Missing = the 600 s default; 0 = no limit. */
  flush_timeout_s?: number;
  /** Run a SNIA PTS 2.0.2 test (the engine builds the steps; `tests` is ignored). */
  pts?: PtsPlan;
}
export interface PtsPlan {
  strict?: boolean;
  report_fields?: Record<string, string>;
  test: "iops" | "throughput_128k" | "throughput_1024k" | "latency" | "wsat" | "host_idle_recovery" | "cross_stimulus_recovery" | "composite_block_size" | "dirth";
  class?: "enterprise" | "client";
  qd?: number;
  threads?: number;
  continue_past_max?: boolean;
  cell_secs?: number;
  active_range_gib?: number;
  /** Format to this LBA format during the purge (E18: 0 = 512 B, 1 = 4096 B); empty keeps the drive's format. */
  lba_format?: number;
  /** DIRTH (14.2 step 2.2): the access pattern's block size in bytes; empty = 8 KiB (the note-7 Mixed/OLTP workload). */
  access_bs?: number;
  /** DIRTH (14.2 step 2.2): the access pattern's read percentage; empty = 65. */
  access_read_pct?: number;
  /** WSAT time bound in whole hours. Empty = the standard's 6 hours (clause 10.2 step 2.2); any other value is a departure and is reported. */
  wsat_max_hours?: number;
  /** WIPC time cap in seconds (SNIA PTS 2.0.2 Figure 4-1 has none). Empty = no cap, WIPC runs until 2x user capacity is written; any set cap is a departure and is reported. */
  wipc_cap_secs?: number;
}
export interface PtsTimeSample {
  sys_cpu_pct?: number | null;
  elapsed_s: number;
  iops: number;
  /** Bytes per second (the name says MB/s; the engine writes bytes per second). */
  mb_s: number;
  avg_latency_us: number;
  max_latency_us: number;
}
export interface PtsSeries {
  name: string;
  samples: PtsTimeSample[];
}
export interface PtsXsrSegment {
  name: string;
  minutes: number;
  peak_avg_latency_us: number;
  peak_max_latency_us: number;
  peak_mb_s: number;
}
export interface PtsCellValue {
  sys_cpu_pct?: number | null;
  name: string;
  read_pct: number;
  bs: number;
  iops: number;
  /** Bytes per second (the name says MB/s; the engine writes bytes per second). */
  mb_s: number;
  avg_latency_us: number;
  max_latency_us: number;
  p99999_latency_us?: number;
}
/** NVMe SMART / Health Information log (02h), as the run read it. */
export interface NvmeHealth {
  critical_warning: number;
  temperature_c: number;
  available_spare_pct: number;
  percent_used: number;
  data_read_bytes: number;
  data_written_bytes: number;
  host_read_commands: number;
  host_write_commands: number;
  media_errors: number;
  error_log_entries: number;
  warning_temp_minutes: number;
  critical_temp_minutes: number;
  thermal_throttle_events: [number, number];
  thermal_throttle_secs: [number, number];
}
/** One bin of a PTS response-time histogram: [lo_us, hi_us) microseconds and the count of I/Os in it (Rust PtsHistBin). */
export interface PtsHistBin {
  lo_us: number;
  hi_us: number;
  count: number;
}
/** A named response-time histogram of one measured point (Rust PtsHistogram). */
export interface PtsHistogram {
  name: string;
  bins: PtsHistBin[];
}
/** One point of the IOPS v total OIO curve, CBW / DIRTH (Rust PtsOioPoint). toio = tc x qd. */
export interface PtsOioPoint {
  tc: number;
  qd: number;
  toio: number;
  iops: number;
  art_us: number;
}
/** A MaxIOPS, MidIOPS or MinIOPS marker on the OIO curve (Rust PtsIopsMarker). */
export interface PtsIopsMarker {
  name: "MaxIOPS" | "MidIOPS" | "MinIOPS";
  toio: number;
  iops: number;
}
export interface PtsReport {
  strict?: boolean;
  sweep_cache_disabled?: boolean;
  report_fields?: Record<string, string>;
  standard: string;
  test: string;
  class: string;
  qd: number;
  threads: number;
  active_range_pct: number;
  user_capacity_bytes: number;
  target_bytes: number;
  cell_secs: number;
  metric: string;
  wipc_bytes_written: number;
  rounds: PtsCellValue[][];
  tracked: { name: string; read_pct: number; bs: number; rounds: number[]; window?: { first_round: number; last_round: number; mean: number; range_pct: number; slope_pct: number; steady: boolean; /** Pearson r of round against value over the window (2.1.24); null for a flat window. */ correlation?: number | null } | null }[];
  /** OS file cache bypass of the run (PTS 2.0.2 clause 1.1): always true on a PTS run. Absent or null on older reports. */
  unbuffered?: boolean | null;
  /** Write-through as the profile set it; not part of the PTS method. Absent or null on older reports. */
  write_through?: boolean | null;
  steady_round?: number | null;
  measurement_window?: [number, number] | null;
  not_run: string[];
  confidence?: PtsCellValue | null;
  confidence_p99999_us?: number | null;
  wsat_minutes: number[];
  wsat_bytes_written: number;
  /** WSAT: cumulative bytes written at the end of each entry of wsat_minutes (same length). Absent on older reports. */
  wsat_minute_bytes?: number[];
  wsat_stop?: string | null;
  /** Response-time histogram per measured point. Empty until the step that measures the point records it. */
  pts_histograms?: PtsHistogram[];
  /** CBW / DIRTH: IOPS and response time at each total OIO. Empty until those steps record it. */
  pts_oio_curve?: PtsOioPoint[];
  /** CBW / DIRTH: MaxIOPS, MidIOPS and MinIOPS markers on pts_oio_curve. */
  pts_iops_markers?: PtsIopsMarker[];
  /** HIR and XSR: every logged series, stamped with the test clock (seconds from the start of the test). */
  series?: PtsSeries[];
  /** XSR table: peak ART, MRT and bandwidth per segment. */
  xsr_segments?: PtsXsrSegment[];
  /** XSR: seconds from the end of segment two to the peak bandwidth of segment three. */
  bw_recovery_secs?: number | null;
  purge?: { method: string; identify_serial: string; model: string; firmware: string; lba_format: number; seconds: number; completions: string[]; experimental?: string | null } | null;
  write_cache_enabled?: boolean | null;
  health_before?: NvmeHealth | null;
  health_after?: NvmeHealth | null;
  /** Drive temperature after every step: [step name, °C]. */
  step_temps_c?: [string, number][];
  deviations: string[];
  compliant: boolean;
}
export interface WorkerInfo {
  /** Split-bytes rows: measured-start to this worker's final I/O completion, seconds. */
  last_io_completion_s?: number | null;
  /** Logical CPU it was pinned to, "group:number"; absent = not pinned. */
  pinned?: string;
  /** NUMA node of the pinned CPU as the layout names it; absent when not pinned or not named. */
  numa_node?: number;
  /** Performance class of the pinned CPU (higher = performance cores); absent when not pinned. */
  perf_class?: number;
  cpus: string[];
  migrations: number;
  last_cpu?: string;
  user_ms?: number;
  kernel_ms?: number;
  cpu_pct?: number;
  qd: number;
  qd_device?: number;
  qd_host_held?: number;
  ops: number;
  /** Initial state of its offset generator: a u64 that can pass 2^53, so JSON.parse may round its last digits. */
  seed: number;
  cycles?: number;
  /** Flushes this worker issued; absent when 0 (skip_serializing_if) or in older results. */
  flushes?: number;
  /** Format 2: bytes this worker moved in the measured window; absent when 0 (format 2) or in format 1 results. */
  bytes_r?: number;
  bytes_w?: number;
  /** Format 2: this worker's measured bytes over the window, bytes/s. Absent in format 1. */
  mbps?: number | null;
  /** Format 2: this worker's own latency (hist64 only, sparse). */
  lat?: LatDetail | null;
}
/** result.rs LatDetail (format 2): one latency distribution with its whole ladder. `hist` is 8 per octave (192
 * buckets), `hist64` sparse [bucket, count] at 64 per octave; either may be absent. */
export interface LatDetail {
  ops: number;
  avg_us: number;
  max_us: number;
  stddev_us?: number | null;
  p50_us: number;
  p95_us: number;
  p99_us: number;
  p999_us: number;
  p9999_us: number;
  p99999_us: number;
  p999999_us: number;
  hist?: number[];
  hist64?: [number, number][];
}
/** result.rs PressureMetrics: paced-arrival populations, separate from completion-time throughput populations. */
export interface PressureMetrics {
  offered_iops?: number;
  arrivals_scheduled?: number;
  arrivals_attempted?: number;
  arrivals_issued?: number;
  arrival_completions?: number;
  arrival_latency?: LatDetail | null;
  completions?: number;
  failures?: number;
  late?: number;
  unserved?: number;
  achieved_iops?: number;
  latency_basis?: string;
}
/** Compact per-worker summary saved beside (or instead of) `workers`. */
export interface WorkerBrief {
  pinned?: string;
  cpu_pct?: number;
  qd_device?: number;
}
/** bench/verify.rs VerifyReport: data verification of one row. */
export interface VerifyReport {
  mode: string;
  /** "crc32c", "xxhash64" or "sha256"; missing or empty in results saved before the choice existed. */
  algo?: string;
  blocks_checked: number;
  mismatches: number;
  first_mismatch?: string | null;
  sweep_ms?: number;
  inline_checks?: number;
}
/**
 * bench/result.rs BurstPlanned: the burst plan of one row as it was set to run (burst protocol). Written by
 * the planner before the row runs; the ramp is a minimum that ends when the rate settles, up to `ramp_cap_secs`.
 */
export interface BurstPlanned {
  /** Shortest ramp, seconds (the 2 s floor). */
  ramp_min_secs: number;
  /** Longest ramp, seconds; equal to `ramp_min_secs` for a fixed ramp. */
  ramp_cap_secs: number;
  /** Measured window, seconds. */
  window_secs: number;
  /** I/O floor of the window (0 when the block size uses the byte floor). */
  min_ops: number;
  /** Byte floor of the window (0 when the block size uses the I/O floor). */
  min_bytes: number;
  /** Legacy, 0 since 2026-12-13 (the old read-calibrated write plan). */
  write_bytes_per_pass: number;
  /** A byte cap given up front; null normally (the runaway backstop is in BurstActual.backstop_bytes). */
  write_byte_cap: number | null;
  /** Legacy, 0 since 2026-12-13 (there is no write budget). */
  write_budget_bytes: number;
  /** Planned write seconds of one pass of a write row: ramp cap plus window (0 for a read row; absent in older runs). */
  write_secs_per_pass?: number;
  /** Passes and idle gap the run uses. */
  passes: number;
  gap_ms: number;
  /** Legacy, 0 since 2026-12-13 (there is no calibration burst). */
  calibration_ops_per_sec: number;
  calibration_bytes_per_sec: number;
  notes: string[];
}
/** The engine's defaults (bench/burst_protocol.rs DEFAULT_*): the run setup shows them as placeholders. */
export const DEFAULT_BURST_SETTINGS: BurstSettings = {
  min_ramp_secs: 2, max_ramp_secs: 10, settle_bins: 10, settle_trend_tol: 0.1, settle_bin_tol: 0.3, min_window_secs: 5,
  cliff_share: 0.7, cliff_confirm_ms: 2000, cliff_smooth_bins: 3, not_recovered_share: 0.7, recovery_after_write_secs: 60,
  recovery_idle_s: 30, cliff_recovery_gap_ms: 120000, backstop_factor: 0, host_stall_cpu_pct: 90,
};
/** bench/burst_protocol.rs BurstSettings: every number of the burst protocol; the DEFAULT_* constants only seed them. */
export interface BurstSettings {
  /** Shortest ramp, seconds (default 2). */
  min_ramp_secs: number;
  /** Settle cap: the longest a settling ramp runs, seconds (10). */
  max_ramp_secs: number;
  /** 100 ms bins in one settle window (10). */
  settle_bins: number;
  /** Settle rule: how far the last window's mean may sit from the one before, fraction (0.10). */
  settle_trend_tol: number;
  /** Settle rule: how far any bin may sit from the window mean, fraction (0.30). */
  settle_bin_tol: number;
  /** Shortest measured window and the default window, seconds (5). */
  min_window_secs: number;
  /** Cache cliff: the rate under this share of the row's best 1 s rate, or of its settled rate once the ramp settles (0.70, calibrated on the E18 runs). */
  cliff_share: number;
  /** Cache cliff: how long the low rate must hold, milliseconds (2000). */
  cliff_confirm_ms: number;
  /** Cache cliff: bins the rate is smoothed over (3). */
  cliff_smooth_bins: number;
  /** A write row whose ramp after a recovery idle is under this share of the earlier settled rate is not recovered (0.70). */
  not_recovered_share: number;
  /** Drive map: planned write seconds after which a recovery idle is inserted (60). */
  recovery_after_write_secs: number;
  /** Drive map: the idle that opens a recovery gap, seconds (30). */
  recovery_idle_s: number;
  /** Idle before the next write row after a cliff, milliseconds (120000). */
  cliff_recovery_gap_ms: number;
  /** Optional runaway backstop, 0 = off (default): this multiple of the ramp's settled write rate times the row's window. */
  backstop_factor: number;
  /** Host stall line, percent of system CPU (90 = default): a 100 ms bin above it is skipped by the cliff detector. */
  host_stall_cpu_pct: number;
}
/** bench/result.rs BurstActual: what one pass of a burst row did. */
export interface BurstActual {
  /** Seconds the ramp ran. */
  ramp_secs: number;
  /** Why it ended: "settled", "cap" (never settled by the cap), "fixed" (a ramp that does not settle), "cliff" (a write row fell off its cache in the ramp) or, in older runs, "byte_cap". */
  ramp_end: string;
  ramp_ops: number;
  ramp_bytes: number;
  /** Bytes per second of each 100 ms ramp bin (the series the settle rule read). */
  ramp_series_bytes_per_s: number[];
  /** Seconds of the measured window. */
  window_secs: number;
  ops: number;
  bytes: number;
  /** "floors_met", "floor_not_reached", "cache_cliff", "write_byte_cap" or "stopped". */
  window_end: string;
  /** A write row's cache cliff, when one ended the row (flag cache_cliff_reached). */
  cache_cliff?: BurstCliff;
  /** The row ramped far under the earlier settled rate of its shape after a recovery idle (flag not_recovered). */
  not_recovered?: boolean;
  /** The rate the ramp settled at, bytes per second. */
  settled_bytes_per_sec?: number;
  /** The runaway backstop a time-only write row ran under, bytes. */
  backstop_bytes?: number;
  /** 100 ms bins the cliff detector skipped because the host was stalled (absent or 0 when none). */
  host_stall_bins?: number;
}
/** bench/result.rs BurstCliff: where a write row's rate fell off and what it fell to (this run's reading, never a model constant). */
export interface BurstCliff {
  /** Seconds after the ramp began at which the low rate began. */
  at_secs: number;
  /** Bytes the row, and the whole run, had written when the cliff began. */
  row_bytes: number;
  run_bytes: number;
  /** The rate over the confirm span after the cliff, bytes per second. */
  post_cliff_bytes_per_sec: number;
  /** The row's best 1 s rate the share was taken of, and the share (BurstSettings.cliff_share). */
  reference_bytes_per_sec: number;
  share: number;
  /** The cause named from the run's readings: "heat", "cache_not_refilled", "near_full" or "fast_cache_full"; absent on runs saved before 2026-12-14. */
  cause?: string;
  /** The readings behind the cause, one sentence each. */
  cause_evidence?: string[];
  /** Whether the throttle counters were read at both ends of the row, so heat could be ruled out. */
  heat_checked?: boolean;
}
/** bench/result.rs BurstRecord: the plan and what the row actually did. Absent on a row outside the burst protocol and on runs saved before it. */
export interface BurstRecord {
  planned: BurstPlanned;
  actual: BurstActual;
}
/** bench/result.rs BurstRunState: the conditions a burst run started under. Every field is optional; absent means "not read", never zero or off. */
export interface BurstRunState {
  volume_total_bytes?: number | null;
  volume_free_bytes?: number | null;
  /** Used share of the volume at the start, percent (0 to 100). */
  fill_pct?: number | null;
  /** The whole physical disk's size, bytes. */
  disk_bytes?: number | null;
  /** Whether a TRIM ran (off by default); absent = not recorded. */
  trim_ran?: boolean | null;
  /** Drive temperature, degrees C, at the start and end of the run. */
  temp_c_start?: number | null;
  temp_c_end?: number | null;
}
/** bench/result.rs BurstRowState: what the run had done before one watched burst write row. The cliff is BurstActual.cache_cliff. */
export interface BurstRowState {
  /** Bytes the run wrote before this row, the test file's prep fill included. */
  bytes_written_before_row?: number | null;
  /** Idle seconds before this row's first I/O. */
  idle_secs_before_row?: number | null;
}
/** bench/sweep.rs SweepRecord: which sweep, which step, and the search outcome on its final row. */
export interface SweepRecord {
  id: string;
  index: number;
  role: string;
  axis: string;
  value: number;
  outcome?: string | null;
  /** Fullness sweep rows: the used share read back after the fill, in tenths of a percent (not the requested level). */
  achieved_permille?: number | null;
}
/** result.rs TrimRecord: TRIM percent before the pass, what the OS was asked and what it reported. */
export interface TrimRecord {
  pct: number;
  bytes_requested: number;
  method: string;
  ranges_processed?: number | null;
  /** The wait for a quiet drive between this TRIM and the test. */
  idle_wait?: IdleWait | null;
}
/** One look at the drive during a wait (bench/idle_wait.rs Look). */
export interface IdleLook { t_s: number; p50_us?: number; max_us?: number; empty_pct?: number; temp_c?: number; busy?: string }
/** The wait after an erase or TRIM until the drive shows no work (bench/idle_wait.rs IdleWait). */
export interface IdleWait {
  after: string;
  outcome: "work_ended" | "none_seen" | "time_limit" | "not_measured" | "stopped";
  waited_s: number;
  quiet_s: number;
  limit_s: number;
  reason: string;
  looks: IdleLook[];
}
/** bench/trace.rs ReplayReport. */
export interface ReplayReport {
  format: string;
  timed: boolean;
  traced_ops: number;
  issued_ops: number;
}
/** result.rs FailedRequest: one failed request of a row that tolerated errors. */
export interface FailedRequest {
  op: string;
  offset: number;
  os_error: string;
}
/** bench/error_log.rs ErrorLogRef: the run's error log file. */
export interface ErrorLogRef {
  file: string;
  records: number;
  write_error?: string | null;
}
export interface PassDetail {
  warmup: boolean;
  start_ms: number;
  end_ms: number;
  secs: number;
  mbps: number;
  iops: number;
  bytes_r: number;
  bytes_w: number;
  traffic_r: number;
  traffic_w: number;
  ops_r: number;
  ops_w: number;
  lat_avg_us: number;
  p50_us: number;
  p99_us: number;
  p9999_us: number;
  p99999_us: number;
  max_us: number;
  slowest_pct: number | null;
  series: number[];
  series_ms: number;
  series_tail_bytes?: number;
  series_last_ms?: number;
  qd_device?: number;
  workers?: WorkerInfo[];
  sys_cpu_pct?: (number | null)[];
  flags?: string[];
  /** Pressure counters use the scheduled-arrival cohort, including drained completions. */
  pressure?: PressureMetrics | null;
  /** 5.9 per pass: this pass's G2 drop and level changes. */
  cache_drop?: Changepoint | null;
  changepoints?: Changepoint[];
  /** Format 2: this pass's whole latency (warm-up included), its read / write split, slat / clat and submit histogram. */
  lat?: LatDetail | null;
  lat_r?: LatDetail | null;
  lat_w?: LatDetail | null;
  hist_r?: number[];
  hist_w?: number[];
  slat?: LatDetail | null;
  clat?: LatDetail | null;
  submit_hist?: number[];
  /** Format 2: completions per series point (same points as `series`). */
  series_ops?: number[];
  /** Format 2: this pass's full 100 ms series file. */
  series_file?: string | null;
  /** The folder of `series_file` when the engine saved it outside the run's series folder (a fallback). */
  series_file_dir?: string | null;
  /** Burst protocol rows: what this pass's ramp and window did. */
  burst_actual?: BurstActual | null;
}
export interface BenchResult {
  cipher_ns?: number | null;
  stall_totals?: [number,number][][] | null;
  stream_results?: { name: string; ops_r: number; ops_w: number; bytes_r: number; bytes_w: number; mbps: number; iops: number; lat?: LatDetail | null }[] | null;
  name: string;
  /** Data verification of this row (absent when verify was off). */
  verify?: VerifyReport | null;
  /** Echo of the test definition the row ran (every knob; null = not set). */
  test_spec?: { [K in keyof BenchTest]?: BenchTest[K] | null } | null;
  /** Burst protocol rows: the plan and what the (best) pass did. */
  burst_run?: BurstRecord | null;
  /** Burst protocol rows: the conditions the run started under (fill, disk size, TRIM, temperature). */
  burst_run_state?: BurstRunState | null;
  /** Burst protocol rows: bytes written and idle time before this row, and the cache-cliff result of a write row. */
  burst_row_state?: BurstRowState | null;
  /** Set on every row a sweep ran. */
  sweep?: SweepRecord | null;
  /** The error budget the row ran under, when one was set. */
  error_budget?: number | null;
  /** Failed requests tolerated within the budget; absent when 0. */
  errors_tolerated?: number;
  /** The newest failed requests of the row (oldest first); every failure is in the run's error log file. */
  failed_requests?: FailedRequest[];
  /** The run's error log file (bare name), when a request of this row failed. */
  error_log_file?: string | null;
  /** Row pressure result; arrival cohort and measured-window completions are intentionally distinct. */
  pressure?: PressureMetrics | null;
  /** Busy time (union of in-flight intervals inside the measured window), s. */
  busy_s?: number | null;
  /** Bytes measured / busy time, BYTES per second (as `mbps`). */
  busy_bps?: number | null;
  /** Average access time, µs (none for a lean row). */
  avg_access_us?: number | null;
  /** Replay rows only: the trace's operations and the ones issued. */
  replay?: ReplayReport | null;
  /** TRIM percent applied before this pass. */
  trim?: TrimRecord | null;
  /** The CPU pinning started at, when pinned. */
  affinity_start?: number | null;
  /** Set when the layout makes the pinning mode mean something else. */
  affinity_note?: string | null;
  /** Without a warm-up, the compact per-worker summary. */
  worker_brief?: WorkerBrief[];
  /** Where this test's buffers were placed as applied: "node:N" (Linux strict bind) or "node:N (preferred)" (Windows), and large, separated. */
  buffer_placement?: string;
  /** Set only on passthrough rows (absent otherwise): calls still pending, calls finished inside the call, and the Rust note. */
  passthrough_issue?: { pending: number; done_in_call: number; note?: string | null } | null;
  headline_policy?: "median" | "peak";
  bs: number;
  qd: number;
  threads: number;
  passes: number;
  pass_mbps: number[];
  pass_slowest_pct?: (number | null)[];
  warmup_mbps?: number;
  start_ms?: number;
  end_ms?: number;
  pass_detail?: PassDetail[];
  workers?: WorkerInfo[];
  sys_cpu_pct?: (number | null)[];
  seq: boolean;
  read_pct: number;
  secs: number;
  bytes_r: number;
  bytes_w: number;
  traffic_r?: number;
  traffic_w?: number;
  ops_r: number;
  ops_w: number;
  mbps: number; // bytes per second
  iops: number;
  lat_avg_us: number;
  p50_us: number;
  p95_us: number;
  p99_us: number;
  p999_us: number;
  p9999_us: number;
  p99999_us: number;
  p999999_us: number;
  /** 7, 8 and 9 nines; 0 on records saved before they existed. */
  p9999999_us: number;
  p99999999_us: number;
  p999999999_us: number;
  max_us: number;
  pre: boolean;
  slowest_pct: number | null;
  retested: boolean;
  steady: boolean | null;
  steady_at_s: number;
  /** Steady rows: per-round mean speed (bytes/s); with 5+ rounds `mbps` is the mean of the last five. */
  steady_rounds?: number[] | null;
  steady_whole_mbps?: number | null;
  steady_range_pct?: number | null;
  steady_slope_pct?: number | null;
  /** SNIA PTS 2.0.2: range <= 20% and slope <= 10% (`steady` is the app's stricter 2% / 1% gate). */
  pts_steady?: boolean | null;
  /** 5.9: "reached" when the reported window (last five rounds) meets PTS, else "not_reached". */
  steady_state?: "reached" | "not_reached" | null;
  /** Start and end of the reported steady window, seconds from the start of the measured part. */
  steady_window_s?: [number, number] | null;
  /** Effective convergence thresholds, round length and cutoff recorded for this steady-state result. */
  steady_rule?: string | null;
  /** First sustained drop (G2 rule: 10 s under 60% of the first-10 s median) and the bytes moved before it. */
  cache_drop?: Changepoint | null;
  /** Every abrupt level change of 15% or more in the per-second series. */
  changepoints?: Changepoint[];
  /**
   * The I/O engine that ran: "iocp", "lookaside", "sync", "io_uring" or "pread_fallback" (flag `engine_fallback`); the
   * passthrough engine records "io_uring_cmd" (Linux) or "scsi_passthrough" (Windows), with "lookaside+" for that loop.
   */
  engine?: string | null;
  external_passes?: Array<{
    tool: string; engine: string; version: string | null; requested_seconds: number;
    secs: number | null; bytes_r: number | null; bytes_w: number | null;
    ops_r: number | null; ops_w: number | null; bytes_per_s: number | null; iops: number | null;
    lat_avg_us: number | null; lat_max_us: number | null; pct_us: [number, number][];
    read_pct_us: [number, number][]; write_pct_us: [number, number][];
    estimated_ops: boolean; user_cpu_pct: number | null; system_cpu_pct: number | null;
    depth_pct: [string, number][];
    read_clat_ns: [number, number][] | null; write_clat_ns: [number, number][] | null;
  }>;
  delay_s?: number | null;
  flush?: boolean;
  rate_iops?: number;
  rate_mbps?: number;
  arrival?: string | null;
  refill_pct?: number | null;
  /** result.rs warm_source: whether this pass's writes warmed their source. Absent on results before 2026-12-14. */
  warm_source?: boolean | null;
  trim_mix?: { share_pct: number; ops: number; avg_us: number; max_us: number; method: string; reads_of_trimmed?: number; map_unit?: number; earlier_rows_trimmed?: boolean; /** Format 2: TRIM latency, 8 per octave. */ hist?: number[] } | null;
  /** Format 2, mixed rows: read and write histograms (8 per octave; hist_r + hist_w = hist) and their ladders. */
  hist_r?: number[];
  hist_w?: number[];
  lat_r?: LatDetail | null;
  lat_w?: LatDetail | null;
  /** Format 2: submit (slat) and completion (clat) distributions beside the slat_avg_us / clat_avg_us averages. */
  slat?: LatDetail | null;
  clat?: LatDetail | null;
  /** Format 2: completions per series point (same points as `series`), and those after the last whole point. */
  series_ops?: number[];
  series_tail_ops?: number | null;
  /** Format 2: 100 ms bins and one-second lines written to the series file. */
  series_file_bins?: number | null;
  series_file_secs?: number | null;
  size_mix?: { bs: number; pct: number; ops: number }[] | null;
  burst?: number | null;
  burst_delay_us?: number | null;
  think_us?: number;
  slowest_worker_s?: number | null;
  slowest_worker_mbps?: number | null;
  hist: number[]; // bucket i = 2^(i/8) .. 2^((i+1)/8) µs
  series: number[]; // bytes/s every 100 ms
  /** The throughput series cut into levels (fast / reduced / stalled / erratic) with a plain-language shape. */
  phases?: PhaseReport | null;
  temp_c_start?: number | null;
  temp_c_end?: number | null;
  /** M24 / RC-1: thermal counters, thresholds and link before the row's first pass and after its last. */
  thermal_start?: ThermalSnapshot | null;
  thermal_end?: ThermalSnapshot | null;
  /** one-second drive telemetry over the row; absent in older results. */
  telemetry?: Telemetry | null;
  /** Requested outstanding I/Os (qd x threads); absent in results saved before it existed. */
  total_oio?: number;
  /** Achieved outstanding I/Os (Little's law); absent when not judged or in older results. */
  qd_device?: number;
  qd_host_held?: number;
  /** "batch" | "per_entry" | "sync"; absent = older result (per-entry stamping). */
  lat_stamp?: string;
  median_mbps?: number;
  min_mbps?: number;
  max_mbps?: number;
  pass_cv?: number;
  median_ci_low?: number;
  median_ci_high?: number;
  median_ci_confidence?: number;
  too_few_ios?: string[];
  flags?: string[];
  affinity?: string;
  pattern?: string;
  series_tail_bytes?: number;
  series_last_ms?: number;
  /** Milliseconds per `series` point when not 100: past about 29 h, with a whole series file, the kept series is an overview (200 ms, 400 ms, ...); the file has every 100 ms bin. */
  series_ms?: number;
  /** The pass's full 100 ms series file (.bins.jsonl) in the run's telemetry folder. */
  series_file?: string;
  /** The folder of `series_file` when the engine saved it outside the run's series folder (a fallback). */
  series_file_dir?: string;
  /** Why no series file was written when the kept series was coarsened (flag series_not_saved). */
  series_not_saved?: string;
  submit_lat_avg_us?: number;
  submit_p50_us?: number;
  submit_p95_us?: number;
  submit_p99_us?: number;
  submit_p999_us?: number;
  submit_max_us?: number;
  submit_hist?: number[];
  /** fio-format split of each accepted request, µs: slat = start to kernel accept, clat = accept to completion. Absent for sync rows. */
  slat_avg_us?: number;
  slat_max_us?: number;
  clat_avg_us?: number;
  clat_max_us?: number;
  /** Which measurement the latency figures and the 100 ms series describe: "fastest_pass" or "fastest_pass_whole_run" (steady rows). Absent in older records (fastest pass). */
  latency_source?: string;
  /** Build list 16: sample standard deviation of the measured latency, µs (absent with fewer than two completions). */
  lat_stddev_us?: number | null;
  /** The full 64-per-octave latency histogram of this pass, sparse: [bucket index, completions]. Percentiles recompute from it. */
  hist64?: [number, number][];
  /** Per-second latency of the measured part (seconds with completions only), at the 8-per-octave grid. */
  lat_per_s?: LatSecond[];
  /** Latency pooled over every measured pass of the row, beside the fastest-pass figures (absent for one pass). */
  pooled_lat?: PooledLat | null;
  /** Build list 18, split rows: when the first worker finished (seconds from the measured start) and the MB/s moved up to then. */
  first_done_s?: number | null;
  first_done_mbps?: number | null;
  /** Build list 17: the metric the steady verdict read: "mbps", "iops", "lat_mean" or "lat_p99". */
  steady_metric?: string | null;
  /** The judged metric's value per round. */
  steady_judged_rounds?: number[] | null;
  // DirectStorage 1.4 result fields (kept separate from Win32 per-I/O percentiles)
  ds_format?: string;
  ds_decomp_path?: string;
  disk_mb_s?: number;
  output_mb_s?: number;
  ratio?: number;
  cpu_ms_per_gb?: number;
  bypassio?: string;
  staging_mb?: number;
  adapter?: string;
  batch_lat_avg_us?: number;
  batch_lat_p50_us?: number;
  batch_lat_p99_us?: number;
  batch_lat_max_us?: number;
  ds_batches?: number;
  time_to_load_s?: number;
  vram_ring_mb?: number;
  ds_access_pattern?: string;
  ds_compress_preset?: string;
  ds_workload_mode?: string;
}

export interface DsAdapterProbe {
  index: number;
  name: string;
  is_warp: boolean;
  vram_bytes: number;
  gdeflate_path: string;
  zstd_path: string;
  gacl_supported: boolean;
}

/** Result of the opt-in TRIM-effect check (src-tauri bench/trim_effect.rs). Counts are blocks read back after the trim. */
export interface TrimEffectResult {
  file: string;
  layer: "os_file_level_trim" | "filesystem_hole_map";
  free_bytes: number;
  requested_bytes: number;
  size_bytes: number;
  block_bytes: number;
  delay_s: number;
  waited_s: number;
  stopped_early: boolean;
  trim_status: "sent" | "not_sent" | "unsupported" | "unconfirmed";
  ranges_processed: number | null;
  counts: { blocks: number; zeros: number; ones: number; original: number; other: number };
  verdict: string;
  note: string;
}

export interface DsProbe {
  available: boolean;
  version: string;
  dll_path?: string | null;
  adapters: DsAdapterProbe[];
  bypassio?: string | null;
  error?: string | null;
}
/** One second of a pass's latency (build list 16). `s` is seconds from the start of the measured part. */
export interface LatSecond {
  s: number;
  /** Seconds this row covers when more than one (passes longer than about 2 h). Absent = 1. */
  span_s?: number;
  ops: number;
  mean_us: number;
  p50_us: number;
  p99_us: number;
  p999_us: number;
}
/** Latency pooled over the passes of a row (build list 16). */
export interface PooledLat {
  passes: number;
  ops: number;
  avg_us: number;
  stddev_us: number | null;
  p50_us: number;
  p95_us: number;
  p99_us: number;
  p999_us: number;
  p9999_us: number;
}
/** A drive MapIO left after a Format or Sanitize that nobody has verified (format_markers command). */
export interface FormatMarker {
  serial: string;
  model: string;
  kind: "format" | "sanitize" | "unknown" | string;
}
export interface SectorState {
  lbaf: number;
  bytes: number;
}
export interface SectorChangeReport {
  serial: string;
  disk_number: number;
  from_bytes: number;
  to_bytes: number;
  log: string[];
}

/** offline_notices command: something to know about a disk MapIO held offline (the look at start, or a run that left one). */
export interface OfflineNotice {
  /** "na" = could not check (e.g. not running as Administrator): not a warning. */
  level: "info" | "warn" | "na";
  text: string;
  /** Same short hash as a saved run's drive_serial_hash ("" when unknown). */
  serial_hash: string;
  /** The disk is back to normal: earlier warnings about it no longer apply. */
  resolved: boolean;
  /** When this was raised or resolved (ms since 1970): a run saved after it was not affected. */
  at_ms: number;
}

/** What the run list keeps of a run (the store's index row): enough for the list and the health strip. */
export type BenchRunSummary = Pick<BenchRun, "id" | "label" | "drive" | "when" | "size_mb" | "secs" | "status" | "error" | "app_version" | "drive_model" | "drive_serial_hash" | "disk_left_offline" | "disk_hold_format" | "disk_hold_sanitize" | "total_bytes_r" | "total_bytes_w" | "headline_policy" | "repeat" | "write_through"> & { schema_version?: number; legacy_downsampled?: boolean; n_results?: number };

export interface BenchRun {
  cell?: CellRun;
  durable_outcome?: "complete" | "failed" | "partial" | string;
  /** Workload category stored at run start; absent on runs saved before categories (the UI falls back to the label). */
  category?: string;
  /** Schema v3: 3 for runs recorded by the per-run store; absent/0 for older runs. */
  schema_version?: number;
  /** The reviewer method id this run copied; absent on runs recorded before methods (read as not recorded). */
  method?: string;
  /** Rows or cells skipped before any I/O (drive map cells, sizes below the volume's logical sector), as the run saved them (free text, shown as recorded). */
  skipped_cells?: string[];
  /** True for runs migrated from legacy bench.json. */
  legacy_downsampled?: boolean;
  /** Isolated debug simulation; never represents storage performance. */
  fixture_only?: boolean;
  /** Result format: 2 for records saved since 2026-12-02; absent = 1. */
  format_version?: number;
  /** Format 2: every series file the run wrote (passes, retests, failed rows). */
  series_files?: string[];
  /** Format 2: read-only drive snapshot before the first pass (absent when not taken). Errors inside are text. */
  probe_start?: ProbeSnapshot;
  /** Format 2: the same snapshot after the last pass (or when the run ended early). */
  probe_end?: ProbeSnapshot;
  headline_policy?: "median" | "peak";
  numa?: string;
  large_pages?: boolean;
  separate_buffers?: boolean;
  manifest?: {
    schema: number;
    /** Manifest schema 3 drive state (absent in schema 2 records): each field is a value or a reason it is unknown. */
    state?: Record<string, { value: string | number | null; reason: string | null }>;
    [key: string]: number | { value: string | number | null; reason: string | null } | Record<string, { value: string | number | null; reason: string | null }> | undefined;
  };
  /** SNIA PTS 2.0.2 run: rounds, tracking variables, verdict and every departure from the standard. */
  pts?: PtsReport;
  id: number;
  label: string;
  drive: string;
  when: number;
  size_mb: number;
  secs: number;
  prepare_bytes_w?: number;
  total_bytes_r?: number;
  /** Burst protocol rows that ended below a floor they named (flag floor_not_reached). Kept, invalid; any entry marks the run partial. */
  partial_rows?: string[];
  total_bytes_w?: number;
  /** A worker's I/O buffers were kept, not freed (restart MapIO to get the memory back); results are unaffected. */
  buffers_leaked?: boolean;
  /** A raw target was held offline and could not be brought back online. */
  disk_left_offline?: boolean;
  /** Every wait for a quiet drive after an erase or a TRIM step, in order. */
  idle_waits?: IdleWait[];
  /** With disk_left_offline: held after a Format that may have changed the sector size, not verified: never tell the user to set it online. */
  disk_hold_format?: boolean;
  /** With disk_left_offline: the command was a Sanitize (never tell the user to set it online). */
  disk_hold_sanitize?: boolean;
  /** An SPRandom pass rewrote the test file before the tests. */
  preconditioned?: boolean;
  /** The run's error log (every failed request); absent when none failed. */
  error_log?: ErrorLogRef | null;
  /** Pinning CPU list, sprandom and experiment switches, saved only when not at their defaults. */
  affinity_list?: number[];
  sprandom?: boolean;
  /** Settings the profile had that the run did not apply, each with the reason. */
  not_applied?: string[];
  status?: string;
  /** Storage persistence fault when saving the run failed. */
  storage_fault?: string | null;
  /** Run-level outcome, separate from fixture provenance and row validity. Older records may omit it. */
  outcome?: "complete" | "partial" | "interrupted" | "failed" | "unknown" | string;
  outcome_reason?: string | null;
  error?: string;
  /** Settings and measurement context (absent in older runs; settings absent at their defaults in newer ones). */
  unbuffered?: boolean;
  write_through?: boolean;
  warmup?: boolean;
  no_retest?: boolean;
  gap_ms?: number;
  pass_gap_ms?: number;
  repeat?: number;
  pattern?: string;
  affinity?: string;
  affinity_note?: string;
  buffer_placement?: string;
  affinity_start?: number;
  sync_q1?: boolean;
  io_engine?: string;
  /** Live tracking was on while this ran; results may be lower than a quiet run. */
  tracking_active?: boolean;
  /** drive telemetry was on (one NVMe log read per second during every row). */
  drive_telemetry?: boolean;
  /** every series file the run wrote in its telemetry folder (stopped rows included). */
  telemetry_files?: string[];
  /** The multi-drive run this result belongs to, if any. */
  group?: BenchGroup | null;
  per_entry_stamp?: boolean;
  app_version?: string;
  os_build?: string;
  /** "unavailable" when not reported or the letter is on no single physical disk (RAM disk). */
  drive_model?: string;
  /** Reported product revision (the firmware revision on NVMe). */
  drive_revision?: string;
  drive_bus?: string;
  /** First 12 hex digits of SHA-256 of the drive's serial number. */
  drive_serial_hash?: string;
  seed?: number;
  allow_busy_drive?: boolean;
  ds_standard_id?: string;
  ds_summary?: DsStandardSummary;
  results: BenchResult[];
}

export interface DsStandardSummary {
  standard_id: string;
  official: boolean;
  disqualify_reasons: string[];
  total_level_load_s: number;
  effective_output_gb_s: number;
  drive_raw_gb_s: number;
  open_world_p99_us: number;
  thermal_disk_gb_s: number;
  thermal_delta_c?: number;
  cpu_ms_per_gb_avg: number;
  decomp_path: string;
  bypassio_active: boolean;
  gpu_adapter?: string;
  dstorage_version: string;
}

/** bench_compare command: one difference between two saved runs; null = not recorded in that run. */
export interface RunDiff {
  field: string;
  kind: "setting" | "drive" | "app" | "os";
  a: unknown;
  b: unknown;
}
export type BenchEvent =
  | { kind: "FixtureOnly" }
  | { kind: "Phase"; phase: "quiet" | "prepare" | "precondition" | "warmup" | "measurement" | "retest" | "cleanup" }
  | { kind: "Pass"; index: number; pass: number; passes: number; warmup: boolean; secs: number }
  | { kind: "RowPhase"; index: number; phase: string }
  | { kind: "ExternalProgress"; index: number; elapsed_s: number }
  | { kind: "Prepare"; pct: number }
  | { kind: "Idle"; index: number; total: number; name: string; remaining_s: number; total_s: number }
  | { kind: "Start"; index: number; total: number; name: string }
  | { kind: "Tick"; index: number; t: number; bps: number; iops: number }
  | { kind: "Telemetry"; index: number; sample: TelemetrySample }
  | { kind: "Result"; index: number; result: BenchResult }
  | { kind: "Done"; run: BenchRun }
  | { kind: "Failed"; error: string; run: BenchRun }
  | { kind: "Stopped"; run: BenchRun }
  | { kind: "Group"; index: number; count: number; drive: string; event: BenchEvent };
/** One read-only Windows setting from the Tuning check. */
export interface TuningItem {
  id: string;
  group: string;
  title: string;
  value: string;
  status: "ok" | "note" | "warn" | "info" | "unknown";
  why: string;
  read: string;
  set: string;
}

/** Memory and GPU, one frame a second (Rust sysmon.rs). */
export interface Ram {
  total: number; available: number; standby: number; modified: number; free: number; in_use: number;
  commit: number; commit_limit: number; commit_peak: number; kernel_paged: number; kernel_nonpaged: number;
  system_cache: number; compressed: number; pages_per_s: number; faults_per_s: number;
  processes: number; threads: number; handles: number;
  temp_c?: number | null;
  dimm_temps?: [string, number][];
}
export interface ProcMem { pid: number; name: string; working_set: number; private: number; peak: number }
export interface GpuEngine { kind: string; util: number }
export interface GpuProc { pid: number; name: string; util: number; dedicated: number; shared: number; engine: string }
export interface Gpu {
  luid: string; name: string; vendor: string; vram_total: number; shared_total: number; dedicated_used: number; shared_used: number;
  engines: GpuEngine[]; procs: GpuProc[];
  temp_c: number | null; power_w: number | null; power_limit_w: number | null; clock_mhz: number | null; clock_max_mhz: number | null;
  mem_clock_mhz: number | null; fan_pct: number | null; pstate: string | null;
  pcie_link?: string | null; pcie_max?: string | null;
}
/** Whole-machine CPU for one second. Each value is null on the first sample and on a gap (never 0 for "unknown"). */
export interface SysCpu { total_pct: number | null; kernel_pct: number | null; user_pct: number | null; cores: number }
/** One process's I/O and CPU for one second. Windows: I/O transfer counts (all kinds). Linux: storage bytes. */
export interface ProcRate { pid: number; name: string; r_bps: number; w_bps: number; r_ops: number; w_ops: number; cpu_pct: number | null; scope: "windows-transfer" | "linux-storage" | string }
export interface SysFrame { t: number; ram: Ram; procs: ProcMem[]; gpus: Gpu[]; cpu: SysCpu; proc_io: ProcRate[] }

export interface SysGpuSnap {
  luid: string;
  name: string;
  dedicated_used: number;
  vram_total: number;
  shared_used: number;
  util: number;
  temp_c: number | null;
  power_w: number | null;
}
export interface SysHistPoint {
  sec: number;
  ram_used: number;
  ram_total: number;
  ram_commit: number;
  ram_standby: number;
  pages_s: number;
  faults_s: number;
  gpus: SysGpuSnap[];
}
export interface SysProcHistPoint {
  sec: number;
  ws: number;
  priv_b: number;
  vram: number;
  gpu_util: number;
}
export interface SysAlerts {
  enabled: boolean;
  toast: boolean;
  ramPct: number;
  vramPct: number;
  gpuTempC: number;
  procGrowthMb: number;
}

export interface FsEntry {
  path: string;
  name: string;
  is_dir: boolean;
  size: number;
  total: number;
  virtual_mount?: boolean;
  modified_ms: number;
  rb: number;
  wb: number;
  ops: number;
  hr: number;
  hw: number;
}
export interface DirSize {
  path: string;
  size: number;
  files: number;
  folders: number;
}

export interface PhaseInfo { start_s: number; end_s: number; mbps: number; bytes: number; kind: "fast" | "reduced" | "stalled" | "erratic"; }
export interface PhaseReport {
  phases: PhaseInfo[];
  shape: "unknown" | "steady" | "fast_then_drop" | "slow_then_fast" | "alternating" | "erratic";
  fast_bytes?: number | null;
  drop_at_s?: number | null;
  after_mbps?: number | null;
  unstable_pct: number;
  notes: string[];
}

export interface BenchGroup { id: string; index: number; drives: string[]; parallel: boolean; }

/** A level change in a test's per-second throughput (bytes per second). */
export interface Changepoint {
  at_s: number;
  before_bps: number;
  after_bps: number;
  bytes_before: number;
  /** G2 drop inside the first 10 s: the baseline is the median of the seconds before it. */
  early_baseline?: boolean;
}

/** NVMe log 02h thermal fields (Kelvin as reported; absent = not read), Identify thresholds and the PCIe link. */
export interface ThermalSnapshot {
  temp_k?: number;
  warn_temp_k?: number;
  crit_temp_k?: number;
  critical_warning?: number;
  wctt_min?: number;
  cctt_min?: number;
  tmt1_count?: number;
  tmt2_count?: number;
  tmt1_s?: number;
  tmt2_s?: number;
  link?: string;
  link_below_capable?: boolean;
}

/** a 128-bit drive counter: a number up to 2^53 - 1, a decimal string above (kept exact). */
export type Counter = number | string;

/** one second of drive telemetry; an absent field was not read (never zero). */
export interface TelemetrySample {
  t_s: number;
  /** Wall clock of the reading, ms since 1970 (lines up with the result's start_ms/end_ms). */
  at_ms: number;
  temp_c?: number;
  critical_warning?: number;
  data_units_read?: Counter;
  data_units_written?: Counter;
  host_read_cmds?: Counter;
  host_write_cmds?: Counter;
  media_errors?: Counter;
  wctt_min?: number;
  cctt_min?: number;
  tmt1_count?: number;
  tmt2_count?: number;
  tmt1_s?: number;
  tmt2_s?: number;
  /** OCP C0h physical media bytes written. */
  physical_written?: Counter;
  wa_interval?: number;
  read_error?: string;
  /** Format 2 SMART extras (log 02h); absent = not read. */
  available_spare?: number;
  available_spare_threshold?: number;
  percentage_used?: number;
  controller_busy_min?: Counter;
  power_cycles?: Counter;
  power_on_hours?: Counter;
  unsafe_shutdowns?: Counter;
  error_log_entries?: Counter;
  /** Temperature sensors 1-8, °C; absent when the sensor reports 0 K (not implemented) or was not read. */
  temp1_c?: number;
  temp2_c?: number;
  temp3_c?: number;
  temp4_c?: number;
  temp5_c?: number;
  temp6_c?: number;
  temp7_c?: number;
  temp8_c?: number;
}

/** the telemetry of one row attempt. The full series is the JSON Lines file `file` in the run's telemetry
 * folder; `preview` holds every `preview_stride`-th sample, at most 512. */
export interface Telemetry {
  /** "sampled" or "unavailable: <reason>". */
  status: string;
  /** "advertised", "not advertised", "C0h present, not OCP format", "present (00h unreadable; ...)", "not read" or "unreadable: ...". */
  ocp: string;
  interval_ms: number;
  start_ms: number;
  samples: number;
  read_errors: number;
  file?: string;
  file_error?: string;
  first?: TelemetrySample;
  last?: TelemetrySample;
  temp_min_c?: number;
  temp_max_c?: number;
  wa_row?: number;
  wa_note: string;
  drive_changed?: boolean;
  health_first_hex?: string;
  health_last_hex?: string;
  preview_stride: number;
  preview: TelemetrySample[];
}

/** A filter driver (Windows) or a layer (Linux, by kind only) on a drive (drive_stack.rs `Layer`). */
export interface DriveLayer {
  service: string;
  description: string;
  maker: string;
  version: string;
  built_in: boolean;
}

export interface DriveHostMemory {
  wanted_kib: number | null;
  least_kib: number | null;
  on: boolean | null;
  got_kib: number | null;
  pieces: number | null;
  source: "drive" | "system" | null;
  reason: string | null;
  experimental?: boolean;
}

export interface DriveCable {
  kind: "USB" | "Thunderbolt";
  name: string;
  lane_mbps: number | null;
  lanes: number | null;
  enclosure: string | null;
  port: string | null;
  several: boolean;
}

/** The details of one drive (drive_stack.rs `DriveStack`). */
export interface DriveStack {
  /** Why what is shown is not all new, or not all there. */
  old_because?: string | null;
  driver: DriveDriver;
  system: "Windows" | "Linux";
  filters: { disk: DriveLayer[]; volumes: DriveLayer[] } | null;
  host_memory: DriveHostMemory | null;
  usb: boolean;
  cable: DriveCable | null;
  pcie: { speed: number | null; width: number | null; max_speed: number | null; max_width: number | null } | null;
  pcie_reason: string | null;
}

/** The storage driver of one disk (drive_query.rs `DriverInfo`). */
export interface DriveDriver {
  name: string;
  /** Two or three words for a list of drives, and the way a read or write takes. */
  short?: string;
  path?: string;
  service: string;
  version: string;
  maker?: string;
  /** The driver on the disk itself. */
  disk_service?: string;
  disk_version?: string;
  disk_maker?: string;
  route: string | null;
  experimental: boolean;
  note: string | null;
  hides_drive: boolean;
}
