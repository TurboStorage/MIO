import type { Profile, Row } from "./benchProfile";
import { row } from "./benchmarks/kit";
import type { BenchConfig, BenchTest, MethodInfo } from "./types";

/** The profile variants each reviewer method offers (passed to bench_method_config). Methods not listed have none. */
const ENGINE_PROFILES = ["rnd4k-q32", "seq1m-q8", "rnd4k-q1"];

export const METHOD_PROFILES: Record<string, string[]> = {
  "cdm-9.0.3": ["default", "nvme"],
  "atto-4.01": ["qd1"],
  "as-ssd-2.0.7316": ["1gb"],
  "anvil-1.1.0": ["incompressible", "0-fill"],
  "fio-3.43": ENGINE_PROFILES,
  "diskspd-2.3": ENGINE_PROFILES,
  "iometer-1.1": ENGINE_PROFILES,
  "elbencho-3.x": ENGINE_PROFILES,
  "vdbench-5.04": ENGINE_PROFILES,
  "spdk-perf": ENGINE_PROFILES,
  "drive-map": ["full", "coarse"],
};

export const BURST_CHOICE_LABEL = "MapIO burst (default)";

/** The method select: MapIO's own burst method first (value ""), then each method the backend lists. */
export function methodChoices(methods: MethodInfo[]): { value: string; label: string }[] {
  return [{ value: "", label: BURST_CHOICE_LABEL }, ...methods.map((m) => ({ value: m.id, label: `${m.tool} ${m.tool_version}` }))];
}

export function methodProfiles(id: string): string[] {
  return METHOD_PROFILES[id] ?? [];
}

/** What a method's run is: MapIO's engine copying it, or the tool's own program running it (the backend's `kind`). */
export function methodKindLabel(kind: MethodInfo["kind"]): string {
  return kind === "External" ? "Run by the tool's own program" : "MapIO approximation of the tool's method";
}

/** The headline sentence for a headline policy: what the run's headline number is (the word comes from the policy). */
export function methodHeadlineLabel(policy: MethodInfo["headline_policy"]): string {
  return policy === "peak" ? "The headline is the best pass, as the tool reports it." : "MapIO's headline is the median of its passes.";
}

/**
 * The one-line label for a run's settings: the method it copied, or "" for a run with no method (a burst run or a run
 * recorded before methods existed, which keeps its old display). The headline sentence follows the method's policy;
 * an id the backend does not list says no more than the id.
 */
export function methodRunLabel(id: string | undefined, methods: MethodInfo[]): string {
  if (!id) return "";
  const m = methods.find((x) => x.id === id);
  if (!m) return `This run used the ${id} method.`;
  return `This run used the ${m.tool} ${m.tool_version} method. ${methodHeadlineLabel(m.headline_policy)}`;
}

/**
 * The file span a method is built at: the one span the tool fixes (ATTO's 256 MiB, AS SSD's 1 GB), or the profile's own
 * span when the method takes any. Choosing the method then never fails on the span from a default profile.
 */
export function methodSizeMb(id: string, methods: MethodInfo[], profileSizeMb: number): number {
  return methods.find((m) => m.id === id)?.file_mb ?? profileSizeMb;
}

/**
 * True when the editor's profile has edits nobody has saved or applied: it is not the profile last applied from a
 * method, and it is not the stored profile of the same name (a built-in or a saved one).
 */
export function hasUnsavedEdits(profile: Profile, known: Profile[], appliedJson: string | null): boolean {
  const json = JSON.stringify(profile);
  if (appliedJson !== null && json === appliedJson) return false;
  const match = known.find((p) => p.name === profile.name);
  if (!match) return true;
  return JSON.stringify(match) !== json;
}

const MB = 1024 * 1024;

/** One engine test as an editor row. Only the fields a method config sets are mapped (no DirectStorage or replay fields). */
export function rowFromTest(t: BenchTest): Row {
  const r = row({ name: t.name, seq: t.seq, bs: t.bs, read: t.read_pct, qd: t.qd, threads: t.threads ?? 1 });
  if (t.secs != null) r.secs = t.secs;
  if (t.ramp != null) r.ramp = t.ramp;
  if (t.min_ops != null) {
    r.stop = "ops";
    r.stopVal = t.min_ops;
  } else if (t.min_bytes != null) {
    r.stop = "bytes";
    r.stopVal = Math.round(t.min_bytes / MB);
  } else if (t.steady != null) {
    r.stop = "steady";
    r.stopVal = t.steady;
    if (t.steady_metric) r.steady_metric = t.steady_metric;
  }
  if (t.cap != null) r.cap = t.cap;
  if (t.pre) r.pre = true;
  if (t.delay_s != null) r.delay_s = t.delay_s;
  if (t.flush) r.flush = true;
  if (t.no_repeat) r.no_repeat = true;
  if (t.disable_slat) r.disable_slat = true;
  if (t.rate_iops != null) r.rate_iops = t.rate_iops;
  if (t.rate_mbps != null) r.rate_mbps = t.rate_mbps;
  if (t.arrival) r.arrival = t.arrival;
  if (t.align != null) r.align = t.align;
  if (t.dist) r.dist = t.dist;
  if (t.offset_mb != null) r.offset_mb = t.offset_mb;
  if (t.range_mb != null) r.range_mb = t.range_mb;
  if (t.latency_target_us != null) r.latency_target_us = t.latency_target_us;
  return r;
}

/**
 * The editor profile a method config gives: its tests, timing, pinning and data pattern. The method id is kept on the
 * profile so the run record carries it (toConfig sends it as `method`).
 */
export function profileFromMethodConfig(cfg: BenchConfig, methodId: string, variant?: string): Profile {
  const p: Profile = {
    name: cfg.label,
    summary: cfg.label,
    method: cfg.method ?? methodId,
    headline_policy: cfg.headline_policy ?? "median",
    size_mb: cfg.size_mb,
    secs: cfg.secs,
    repeat: cfg.repeat ?? 1,
    gap_ms: cfg.gap_ms ?? 0,
    unbuffered: cfg.unbuffered ?? true,
    write_through: cfg.write_through ?? true,
    pattern: cfg.pattern ?? "random",
    rows: cfg.tests.map(rowFromTest),
  };
  // The burst protocol and the drive map's TRIM opt-in travel with the method: without them a drive map
  // from the editor ran with no write budget or recovery gaps.
  if (cfg.burst_protocol) p.burst_protocol = true;
  if (cfg.burst_settings) p.burst_settings = { ...cfg.burst_settings };
  if (cfg.drive_map_trim_opt_in) p.drive_map_trim_opt_in = true;
  if (cfg.drive_map_repeats && cfg.drive_map_repeats > 1) p.drive_map_repeats = cfg.drive_map_repeats;
  if (cfg.drive_map_rotate) p.drive_map_rotate = true;
  if (cfg.skip_sub_sector_rows) p.skip_sub_sector_rows = true;
  if (variant) p.method_profile = variant;
  if (cfg.pass_gap_ms != null) p.pass_gap_ms = cfg.pass_gap_ms;
  if (cfg.warmup) p.warmup = true;
  if (cfg.no_retest) p.no_retest = true;
  if (cfg.affinity) p.affinity = cfg.affinity;
  if (cfg.affinity_start) p.affinity_start = cfg.affinity_start;
  if (cfg.affinity_list?.length) p.affinity_list = cfg.affinity_list;
  if (cfg.numa) p.numa = cfg.numa;
  if (cfg.large_pages) p.large_pages = true;
  if (cfg.separate_buffers) p.separate_buffers = true;
  if (cfg.sync_q1) p.sync_q1 = true;
  if (cfg.per_entry_stamp) p.per_entry_stamp = true;
  if (cfg.seed != null) p.seed = cfg.seed;
  if (cfg.tuning) p.tuning = cfg.tuning;
  return p;
}
