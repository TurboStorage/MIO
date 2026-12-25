import type { Profile } from "./benchProfile";

/** App-owned navigation IDs. These are layout names, never URLs or paths. */
export const MAPIO_TAB_IDS = [
  "visualizer", "live_drives", "replay", "treemap", "sunburst", "routes", "river", "map3d", "files",
  "rankings", "feed", "flow", "disks", "bench", "analysis", "tuning", "memory", "gpu",
] as const;
export type MapioTab = typeof MAPIO_TAB_IDS[number];
export const isMapioTab = (value: unknown): value is MapioTab => typeof value === "string" && (MAPIO_TAB_IDS as readonly string[]).includes(value);

export type AssistantAction =
  | { version: 1; kind: "propose_profile"; base_revision: number; profile: Profile }
  | { version: 1; kind: "request_start" }
  | { version: 1; kind: "request_stop"; job_id: string }
  | { version: 1; kind: "select_result"; result_id: number }
  | { version: 1; kind: "navigate_tab"; tab: MapioTab };

/** Compare the reviewed action with the backend-issued action independent of object key order. */
export function sameAssistantAction(a: AssistantAction, b: AssistantAction): boolean {
  const canonical = (value: AssistantAction) => JSON.stringify(value, (_key, item: unknown) => {
    if (!item || typeof item !== "object" || Array.isArray(item)) return item;
    return Object.fromEntries(Object.entries(item).sort(([left], [right]) => left.localeCompare(right)));
  });
  return canonical(a) === canonical(b);
}

/** Gate every side effect on the backend returning the exact reviewed action. */
export async function dispatchApprovedAction(
  reviewed: AssistantAction,
  backendValue: unknown,
  isCurrent: () => boolean,
  apply: (action: AssistantAction) => void | Promise<void>,
): Promise<boolean> {
  let encoded = "";
  try { encoded = JSON.stringify(backendValue) ?? ""; } catch { /* non-serializable response */ }
  const action = parseAssistantAction(encoded);
  if (!action || !sameAssistantAction(reviewed, action) || !isCurrent()) return false;
  await apply(action);
  return true;
}

const object = (v: unknown): v is Record<string, unknown> => !!v && typeof v === "object" && !Array.isArray(v);
/** Only known keys. A key set to undefined (a control that was switched off) is not there: saving drops it too. */
const keys = (v: Record<string, unknown>, allowed: string[]) => Object.keys(v).every((k) => v[k] === undefined || allowed.includes(k));
const integer = (v: unknown, min: number, max: number) => typeof v === "number" && Number.isSafeInteger(v) && v >= min && v <= max;
const optional = (v: unknown, check: (x: unknown) => boolean) => v === undefined || check(v);
const bool = (v: unknown) => typeof v === "boolean";
const choice = (values: string[]) => (v: unknown) => typeof v === "string" && values.includes(v);
const uint = (max = Number.MAX_SAFE_INTEGER) => (v: unknown) => integer(v, 0, max);

/**
 * `allowSteps` is set only by the user-file importer (parseProfileJson). The assistant path and every other caller keep
 * the original rules: no phase steps, and TRIM percent stays 0. A step row is accepted only with allowSteps.
 */
/** The one built-in preset whose validator allows a TRIM step row without the PTS plan (see its preset file). */
export const FRESH_TRIM_PRESET = "fresh-vs-used";

/** The quiet gate's limits (Rust `QuietGateCfg`): finite, not negative, and the refuse switch. */
const validQuietGate = (v: unknown) => {
  if (!object(v) || !keys(v, ["cpu_max_pct", "disk_max_mbps", "disk_max_iops", "refuse"])) return false;
  const finite = (x: unknown) => typeof x === "number" && Number.isFinite(x) && x >= 0;
  return optional(v.cpu_max_pct, finite) && optional(v.disk_max_mbps, finite) && optional(v.disk_max_iops, finite) && optional(v.refuse, bool);
};

/** Settings only the person at the setup page can make: `own` is for the profile on that page, never for an import or a proposal. */
const OWN_KEYS = ["drive_map_trim_opt_in", "start_control"];

export function validProfile(value: unknown, options: { allowSteps?: boolean; own?: boolean } = {}): value is Profile {
  const allowSteps = options.allowSteps === true;
  const own = options.own === true;
  if (!object(value) || !keys(value, ["id", "lane", "summary", "sources", "caveats", "verify", "verify_algo", "verify_ram_pct", "flush_timeout_s", "sync_q1_auto", "numa", "large_pages", "separate_buffers", "trim_prealloc_opt_in", "skip_sub_sector_rows", "name", "headline_policy", "size_mb", "secs", "repeat", "gap_ms", "pass_gap_ms", "warmup", "no_retest", "unbuffered", "method", "method_profile", "drive_map_repeats", "drive_map_rotate", "write_through", "pattern", "affinity", "affinity_start", "affinity_list", "sync_q1", "per_entry_stamp", "seed", "tuning", "sprandom", "spr_op", "spr_num_regions", "spr_cache_mb", "allow_busy_drive", "ds_standard_id", "pts", "dev_skip_quiet_gate", "quiet_gate", "burst_protocol", "burst_settings", "sweep", "rows", ...(own ? OWN_KEYS : [])])) return false;
  if (own) {
    if (!optional(value.drive_map_trim_opt_in, bool)) return false;
    const start = value.start_control;
    if (start !== undefined && (!object(start) || !keys(start, ["name", "dir", "wait_limit_s"]) || typeof start.name !== "string" || !optional(start.dir, (x) => typeof x === "string") || !optional(start.wait_limit_s, (x) => typeof x === "number" && Number.isFinite(x) && x > 0))) return false;
  }
  if (!optional(value.id, (x) => typeof x === "string" && /^[a-zA-Z0-9-]{1,80}$/.test(x)) || !optional(value.lane, choice(["consumer", "prosumer", "enterprise", "custom"])) || !optional(value.summary, (x) => typeof x === "string" && x.length <= 2000) || !optional(value.sources, (x) => Array.isArray(x) && x.length <= 100 && x.every((u) => typeof u === "string" && u.length <= 2000)) || !optional(value.caveats, (x) => Array.isArray(x) && x.length <= 100 && x.every((u) => typeof u === "string" && u.length <= 2000))) return false;
  // A fullness sweep writes ballast files into the test volume (engine filler.rs): only the editor and the file importer
  // (allowSteps) take it, never the assistant. No other sweep kind is accepted here.
  if (value.sweep !== undefined) {
    const sw = value.sweep as Record<string, unknown>;
    if (!allowSteps || !object(sw) || !keys(sw, ["kind", "levels_pct", "max_fill_gib"]) || sw.kind !== "fullness") return false;
    if (!Array.isArray(sw.levels_pct) || sw.levels_pct.length < 1 || !sw.levels_pct.every((x) => integer(x, 0, 100))) return false;
    if (!optional(sw.max_fill_gib, (x) => integer(x, 1, Number.MAX_SAFE_INTEGER))) return false;
  }
  if (value.quiet_gate !== undefined && !validQuietGate(value.quiet_gate)) return false;
  // The drive map (method "drive-map") is the only reviewer method a proposal may name. Its operator-only TRIM opt-in is not a
  // key here: only the editor sets it. Repeats are 1 to 10 (drive_map::MAX_REPEATS) and rotation is a boolean.
  if (value.method !== undefined && value.method !== "drive-map") return false;
  if (value.method_profile !== undefined && !(value.method === "drive-map" && (value.method_profile === "full" || value.method_profile === "coarse"))) return false;
  if (value.drive_map_repeats !== undefined && !(value.method === "drive-map" && integer(value.drive_map_repeats, 1, 10))) return false;
  if (value.drive_map_rotate !== undefined && !(value.method === "drive-map" && typeof value.drive_map_rotate === "boolean")) return false;
  // Burst protocol (Rust BurstSettings): the switch, and any subset of its numbers; the engine refuses nonsense values
  // (validate) with the field named, so here only the shape is checked: known keys, finite, not negative, whole where Rust
  // holds an integer.
  if (!optional(value.burst_protocol, bool)) return false;
  if (value.burst_settings !== undefined) {
    const b = value.burst_settings as Record<string, unknown>;
    const whole = ["min_ramp_secs", "max_ramp_secs", "settle_bins", "min_window_secs", "cliff_confirm_ms", "cliff_smooth_bins", "recovery_after_write_secs", "recovery_idle_s", "cliff_recovery_gap_ms"];
    const frac = ["settle_trend_tol", "settle_bin_tol", "cliff_share", "not_recovered_share", "backstop_factor", "host_stall_cpu_pct"];
    if (!object(b) || !keys(b, [...whole, ...frac])) return false;
    if (!whole.every((k) => optional(b[k], uint())) || !frac.every((k) => optional(b[k], (x) => typeof x === "number" && Number.isFinite(x) && x >= 0))) return false;
  }
  if (typeof value.name !== "string" || !integer(value.size_mb, 1, Number.MAX_SAFE_INTEGER) || !integer(value.secs, 1, Number.MAX_SAFE_INTEGER) || !integer(value.repeat, 1, Number.MAX_SAFE_INTEGER) || !integer(value.gap_ms, 0, Number.MAX_SAFE_INTEGER) || !bool(value.unbuffered) || !bool(value.write_through) || !choice(["random", "zero", "repeat", "unique", "cdm_z"])(value.pattern)) return false;
  if (!optional(value.verify, choice(["off", "on_read", "write_then_verify"])) || !optional(value.verify_algo, choice(["crc32c", "xxhash64", "sha256"])) || !optional(value.verify_ram_pct, (x) => typeof x === "number" && Number.isInteger(x) && x >= 0 && x <= 100) || !optional(value.flush_timeout_s, uint()) || !optional(value.numa, (x) => typeof x === "string" && x.length <= 40 && /^(none|local|node:[0-9]{1,3})$/.test(x)) || !["large_pages", "separate_buffers", "trim_prealloc_opt_in", "skip_sub_sector_rows"].every((k) => optional(value[k], bool))) return false;
  if (!optional(value.headline_policy, choice(["median", "peak"])) || !optional(value.affinity, choice(["auto", "none", "round_robin", "spread_cores", "l3_local", "p_first", "e_first", "groups"])) || !optional(value.pass_gap_ms, uint()) || !optional(value.affinity_start, uint(255)) || !optional(value.seed, uint()) || !optional(value.spr_num_regions, uint(1000000)) || !optional(value.spr_cache_mb, uint(1 << 20))) return false;
  // A SNIA PTS plan purges the drive, so only the user-file importer and the built-in catalog may carry one: an assistant
  // proposal never can (and never turns the quiet gate off).
  if (value.pts !== undefined || value.dev_skip_quiet_gate !== undefined) {
    if (!allowSteps) return false;
    const p = value.pts;
    if (p !== undefined && (!object(p) || !keys(p, ["test", "class", "strict", "report_fields", "wsat_max_hours", "wipc_cap_secs", "access_bs", "access_read_pct", "qd", "threads", "continue_past_max", "cell_secs", "active_range_gib"]) || !choice(["iops", "throughput_128k", "throughput_1024k", "latency", "wsat", "host_idle_recovery", "cross_stimulus_recovery", "composite_block_size", "dirth"])(p.test) || !optional(p.class, choice(["enterprise", "client"])) || !optional(p.qd, (x) => integer(x, 1, 1024)) || !optional(p.threads, (x) => integer(x, 1, 256)) || !optional(p.continue_past_max, bool) || !optional(p.cell_secs, (x) => integer(x, 1, Number.MAX_SAFE_INTEGER)) || !optional(p.active_range_gib, (x) => typeof x === "number" && Number.isFinite(x) && x > 0))) return false;
    if (p !== undefined && (!optional(p.strict, bool) || !optional(p.report_fields, fields => object(fields) && Object.entries(fields).every(([k,v]) => /^[a-z_]{1,40}$/.test(k) && typeof v === "string" && v.length <= 256))
      || !["wsat_max_hours","wipc_cap_secs","access_bs"].every(key => optional(p[key], n => integer(n,1,Number.MAX_SAFE_INTEGER)))
      || !optional(p.access_read_pct, uint(100)))) return false;
    if (!optional(value.dev_skip_quiet_gate, bool) || (value.dev_skip_quiet_gate !== undefined && p === undefined)) return false;
  }
  if (!["no_retest", "warmup", "sync_q1", "sync_q1_auto", "per_entry_stamp", "sprandom"].every((k) => optional(value[k], bool))) return false;
  if (!optional(value.affinity_list, (x) => Array.isArray(x) && x.every(uint(4294967295)))) return false;
  if (!optional(value.spr_op, (x) => typeof x === "number" && Number.isFinite(x) && x >= .01 && x <= .99)) return false;
  if (!optional(value.allow_busy_drive, bool) || !optional(value.ds_standard_id, choice(["MapIO-DS-v1-8G", "MapIO-DS-v1-32G"]))) return false;
  if (value.tuning !== undefined) {
    if (!object(value.tuning) || !keys(value.tuning, ["loop_mode", "stats", "clock", "priority", "open", "prealloc", "cycles", "engine", "registered", "poll", "submit_batch", "reap_min", "reap_max", "rwf_hipri", "rwf_dsync", "rwf_nowait"])) return false;
    const t = value.tuning;
    if (!optional(t.loop_mode, choice(["batch", "lookaside"])) || !optional(t.stats, choice(["full", "lean"])) || !optional(t.clock, choice(["submit", "batch"])) || !optional(t.priority, choice(["normal", "above_normal", "highest"])) || !optional(t.open, choice(["mapio", "diskspd"])) || !optional(t.prealloc, bool) || !optional(t.cycles, bool) || !["rwf_hipri", "rwf_dsync", "rwf_nowait"].every((k) => optional(t[k], bool))) return false;
  }
  if (!Array.isArray(value.rows)) return false;
  if (new Set(value.rows.map((r: unknown) => object(r) ? r.id : undefined)).size !== value.rows.length) return false;
  const rowsValid = value.rows.every((r: unknown) => {
    if (!object(r) || !keys(r, ["id", "streams", "cipher", "shared_qd", "flush_bytes", "flush_ms", "name", "seq", "bs", "read", "qd", "threads", "secs", "ramp", "stop", "stopVal", "cap", "pre", "delay_s", "flush", "split_bytes", "offset_mb", "range_mb", "align", "dist", "no_repeat", "disable_slat", "norandommap", "rate_iops", "rate_mbps", "steady_metric", "arrival", "refill_pct", "warm_source", "trim_mix_pct", "trim_opt_in", "size_mix", "burst", "burst_delay_us", "error_budget", "replay_trace", "replay_scale", "replay_idle_cap_ms", "record_trace", "trace_pending", "compress_pct", "dedupe_pct", "trim_pct", "think_us", "fsync_every", "fsync_at_close", "file_count", "repeat", "engine", "ds_format", "ds_destination", "ds_staging_mb", "ds_batch_size", "ds_queue_capacity", "ds_cpu_threads", "ds_sustained", "ds_submit_threads", "ds_access_pattern", "ds_compress_preset", "ds_workload_mode", "ds_vram_ring_mb", "ds_validate_spot_chunks", "step_kind", "spr_op", "spr_num_regions", "spr_cache_mb", ...(own ? ["ds_archive_path"] : [])])) return false;
    if (own && !optional(r.ds_archive_path, (x) => typeof x === "string" && (x === "" || r.engine === "dstorage"))) return false;
    const stepKind = r.step_kind;
    // The fresh-vs-used preset may carry its own TRIM step and no other kind (its TRIM opt-in is still needed on the row).
    if (stepKind !== undefined && (!(allowSteps || (value.id === FRESH_TRIM_PRESET && stepKind === "trim")) || !choice(["workload", "sprandom", "trim", "idle"])(stepKind))) return false;
    const stepRow = stepKind !== undefined && stepKind !== "workload";
    if (r.cipher !== undefined && (stepRow || !choice(["xts128","xts256","gcm128","gcm256","cha_cha20_poly1305"])(r.cipher)
      || r.read !== 0 || r.qd !== 1 || r.threads !== 1 || !value.sync_q1 || !value.unbuffered || value.pattern !== "random"
      || r.engine === "dstorage" || Number(r.bs) % 4096 !== 0 || r.streams || r.size_mix || r.replay_trace || r.trim_pct || r.trim_mix_pct)) return false;
    if (!["shared_qd","flush_bytes","flush_ms"].every(key => optional(r[key], n => !stepRow && integer(n,1,Number.MAX_SAFE_INTEGER)))) return false;
    if (r.flush_ms != null && r.flush_bytes != null) return false;
    if (r.streams !== undefined) {
      if (stepRow || r.engine === "dstorage" || r.size_mix || r.split_bytes || r.replay_trace || !Array.isArray(r.streams) || !r.streams.length) return false;
      if (r.read === 100 && r.streams.some(st => !object(st) || st.read_pct !== 100)) return false;
      if (!r.streams.every(st => object(st) && keys(st, ["name", "seq", "read_pct", "bs", "threads", "qd", "rate_mbps"])
        && typeof st.name === "string" && bool(st.seq) && integer(st.read_pct, 0, 100)
        && integer(st.bs, 512, Number(value.size_mb) * 1048576) && Number(st.bs) % 512 === 0
        && integer(st.qd, 1, 65536) && integer(st.threads, 1, 65536)
        && optional(st.rate_mbps, n => typeof n === "number" && n > 0 && n <= 1e9))) return false;
    }
    if (stepKind !== "sprandom" && (r.spr_op !== undefined || r.spr_num_regions !== undefined || r.spr_cache_mb !== undefined)) return false;
    // A step runs as its own engine entry: never on an external engine, never with stop rules, and never with verify for
    // SPRandom or TRIM (the same gates as stepRefusal in benchProfile.ts).
    if (stepRow && (r.engine === "dstorage" || r.stop !== "time" || ((stepKind === "sprandom" || stepKind === "trim") && value.verify !== undefined && value.verify !== "off"))) return false;
    if (!optional(r.spr_op, (x) => typeof x === "number" && Number.isFinite(x) && x >= .01 && x <= .99) || !optional(r.spr_num_regions, uint(1000000)) || !optional(r.spr_cache_mb, uint(1 << 20))) return false;
    if (typeof r.id !== "string" || !r.id || typeof r.name !== "string" || !bool(r.seq) || !integer(r.bs, 512, value.size_mb as number * 1048576) || (r.bs as number) % 512 !== 0 || !integer(r.read, 0, 100) || !integer(r.qd, 1, 65536) || !integer(r.threads, 1, Number.MAX_SAFE_INTEGER) || !choice(["time", "ops", "bytes", "steady"])(r.stop)) return false;
    if (!optional(r.secs, (x) => integer(x, 1, Number.MAX_SAFE_INTEGER)) || !optional(r.ramp, uint()) || !optional(r.cap, (x) => integer(x, 1, Number.MAX_SAFE_INTEGER)) || !optional(r.stopVal, (x) => typeof x === "number" && Number.isFinite(x) && x > 0) || !optional(r.delay_s, stepKind === "idle" ? (x) => integer(x, 1, Number.MAX_SAFE_INTEGER) : uint()) || !optional(r.repeat, uint())) return false;
    if (stepKind === "idle" && !integer(r.delay_s, 1, Number.MAX_SAFE_INTEGER)) return false;
    if ((r.stop === "ops" || r.stop === "bytes") && r.stopVal === undefined) return false;
    if (r.stop === "ops" && !integer(r.stopVal, 1, Number.MAX_SAFE_INTEGER)) return false;
    if (r.stop === "steady" && r.stopVal !== undefined && !integer(r.stopVal, 1, Number.MAX_SAFE_INTEGER)) return false;
    if (r.stop === "bytes" && (typeof r.stopVal !== "number" || !Number.isSafeInteger(r.stopVal * 1048576))) return false;
    if (!["pre", "flush", "split_bytes", "no_repeat", "norandommap", "disable_slat", "trace_pending", "fsync_at_close", "warm_source"].every((k) => optional(r[k], bool))) return false;
    if (!optional(r.file_count, (x) => integer(x, 1, 0xFFFF_FFFF))) return false;
    if (!optional(r.steady_metric, choice(["mbps", "iops", "lat_mean", "lat_p99"])) || !optional(r.arrival, choice(["poisson", "fixed"])) || !optional(r.refill_pct, (x) => typeof x === "number" && Number.isFinite(x) && x >= 0 && x <= 100) || !["trim_opt_in"].every((k) => optional(r[k], bool))) return false;
    if (!["burst", "burst_delay_us", "error_budget"].every((k) => optional(r[k], uint()))) return false;
    if (!optional(r.trim_mix_pct, (x) => typeof x === "number" && Number.isFinite(x) && x >= 0 && x <= 100) || !optional(r.replay_trace, (x) => typeof x === "string" && x.length <= 200) || !optional(r.record_trace, (x) => typeof x === "string" && x.length <= 200) || !optional(r.replay_scale, (x) => typeof x === "number" && Number.isFinite(x) && x > 0 && x <= 100) || !optional(r.replay_idle_cap_ms, uint())) return false;
    if (!optional(r.size_mix, (x) => Array.isArray(x) && x.every((v) => object(v) && keys(v, ["bs", "pct"]) && integer(v.bs, 512, Number.MAX_SAFE_INTEGER) && integer(v.pct, 0, 100)))) return false;
    if (!["offset_mb", "range_mb", "align", "rate_iops", "latency_target_us", "think_us", "fsync_every"].every((k) => optional(r[k], uint()))) return false;
    const offset = typeof r.offset_mb === "number" ? r.offset_mb : 0;
    const sizeBytes = (value.size_mb as number) * 1048576;
    const offsetBytes = offset * 1048576;
    const align = typeof r.align === "number" ? r.align : r.bs as number;
    if (align < 512 || align % 512 !== 0 || offsetBytes > sizeBytes - (r.bs as number) || offsetBytes % align !== 0) return false;
    if (typeof r.range_mb === "number" && (r.range_mb * 1048576 < (r.bs as number) || r.range_mb * 1048576 > sizeBytes - offsetBytes)) return false;
    if (!["compress_pct", "dedupe_pct"].every((k) => optional(r[k], uint(100))) || !optional(r.trim_pct, (x) => (stepKind === "trim" ? integer(x, 1, 100) : allowSteps && (r.trim_opt_in === true || value.trim_prealloc_opt_in === true) ? integer(x, 0, 100) : x === 0))) return false;
    if (!optional(r.rate_mbps, (x) => typeof x === "number" && Number.isFinite(x) && x >= 0)) return false;
    if (!optional(r.dist, (x) => typeof x === "string" && /^(uniform|paired-copy|(?:shuffle|chunk):[1-9]\d{0,9}|sequential:(?:[1-9]\d?|100)|(?:zipf|pareto|normal):(?:\d+\.?\d*|\.\d+)|zoned:\d{1,2}\/\d{1,2}(?::\d{1,2}\/\d{1,2}){0,7})$/.test(x))) return false;
    if (!optional(r.engine, choice(["win32", "dstorage"])) || !optional(r.ds_format, choice(["uncompressed", "gpugdeflate", "cpugdeflate", "gpuzstd", "cpuzstd", "gpugacl", "cpugacl"])) || !optional(r.ds_destination, choice(["memory", "gpu"])) || !optional(r.ds_staging_mb, uint(4294967295)) || !optional(r.ds_batch_size, uint(4294967295)) || !optional(r.ds_queue_capacity, uint(65535)) || !optional(r.ds_cpu_threads, uint()) || !optional(r.ds_sustained, bool) || !optional(r.ds_submit_threads, uint()) || !optional(r.ds_access_pattern, choice(["sequential", "random", "mixed_game"])) || !optional(r.ds_compress_preset, choice(["raw_assets", "game_mix", "high_entropy"])) || !optional(r.ds_workload_mode, choice(["sustained", "level_load", "open_world_random", "sustained_thermal"])) || !optional(r.ds_vram_ring_mb, uint(4294967295)) || !optional(r.ds_validate_spot_chunks, uint())) return false;
    const dsFields = ["ds_format", "ds_destination", "ds_staging_mb", "ds_batch_size", "ds_queue_capacity", "ds_cpu_threads", "ds_sustained", "ds_submit_threads", "ds_access_pattern", "ds_compress_preset", "ds_workload_mode", "ds_vram_ring_mb", "ds_validate_spot_chunks"];
    if (dsFields.some((k) => r[k] !== undefined) && r.engine !== "dstorage") return false;
    if (r.engine === "dstorage" && (r.read !== 100 || r.stop !== "time")) return false;
    return !(typeof r.fsync_every === "number" && r.fsync_every > 0 && (!value.sync_q1 || r.qd !== 1));
  });
  if (!rowsValid) return false;
  if (value.ds_standard_id !== undefined && ((value.ds_standard_id === "MapIO-DS-v1-8G" && value.size_mb !== 8192) || (value.ds_standard_id === "MapIO-DS-v1-32G" && value.size_mb !== 32768) || value.rows.some((r: unknown) => !object(r) || r.engine !== "dstorage"))) return false;
  return true;
}

/** Only completed structured arguments enter this parser; ordinary prose is never an action. */
export function parseAssistantAction(text: string): AssistantAction | null {
  try {
    const value: unknown = JSON.parse(text);
    if (!object(value) || value.version !== 1 || typeof value.kind !== "string") return null;
    if (value.kind === "request_start" && keys(value, ["version", "kind"])) return value as AssistantAction;
    if (value.kind === "request_stop" && keys(value, ["version", "kind", "job_id"]) && typeof value.job_id === "string" && /^[a-zA-Z0-9-]{1,64}$/.test(value.job_id)) return value as AssistantAction;
    if (value.kind === "select_result" && keys(value, ["version", "kind", "result_id"]) && integer(value.result_id, 1, Number.MAX_SAFE_INTEGER)) return value as AssistantAction;
    if (value.kind === "navigate_tab" && keys(value, ["version", "kind", "tab"]) && isMapioTab(value.tab)) return value as AssistantAction;
    if (value.kind === "propose_profile" && keys(value, ["version", "kind", "base_revision", "profile"]) && integer(value.base_revision, 0, Number.MAX_SAFE_INTEGER) && validProfile(value.profile) && value.profile.rows.length > 0) return value as AssistantAction;
  } catch { /* malformed or unfinished tool arguments */ }
  return null;
}
