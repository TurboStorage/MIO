import type { RunDiff } from "./types";

const LABEL: Record<string, string> = {
  drive: "drive letter",
  size_mb: "test file size",
  secs: "seconds per test",
  unbuffered: "unbuffered I/O",
  write_through: "write-through",
  warmup: "warm-up pass",
  gap_ms: "pause between tests",
  pass_gap_ms: "pause between passes",
  repeat: "passes per test",
  headline_policy: "headline method",
  method: "reviewer method",
  pattern: "data pattern",
  affinity: "CPU pinning",
  affinity_start: "pinning start CPU",
  numa: "buffer NUMA placement",
  large_pages: "large-page buffers",
  separate_buffers: "buffer separation",
  drive_telemetry: "drive telemetry (one NVMe log read per second)",
  affinity_list: "CPU list",
  tuning: "engine tuning",
  sync_q1: "blocking Q1 path",
  per_entry_stamp: "latency stamping",
  timing_basis: "timing basis (how burst tests end their clock)",
  drive_model: "drive model",
  drive_revision: "drive firmware / product revision",
  drive_bus: "drive bus",
  drive_serial_hash: "drive unit (serial)",
  app_version: "MapIO version",
  os_build: "OS build",
  "manifest.target_kind": "target type",
  "manifest.fs_type": "filesystem",
  "manifest.target_path_hash": "existing target file",
  "manifest.target_size_bytes": "existing target size",
  "manifest.target_mtime_ms": "existing target write time",
  "manifest.logical_sector": "logical sector size",
  "manifest.physical_sector": "physical sector size",
  "manifest.link_negotiated": "negotiated link",
  "manifest.link_capable": "maximum link",
  "manifest.driver": "storage driver",
  "manifest.driver_version": "storage driver version",
  "manifest.filters": "filter drivers and layers",
  "manifest.power_plan": "power plan",
  "manifest.engine": "I/O engine",
  "manifest.firmware": "firmware",
};

const show = (v: unknown) => (v == null ? "not recorded" : typeof v === "boolean" ? (v ? "on" : "off") : String(v));
/** What the driver of a drive is, apart from the drive itself. */
const DRIVER_FIELDS = ["manifest.driver", "manifest.driver_version", "manifest.filters"];
const kindName = ({ field, kind: k }: RunDiff) => (DRIVER_FIELDS.includes(field) ? "storage drivers" : k === "setting" ? "settings" : k === "drive" ? "drives" : k === "app" ? "app versions" : "OS builds");

export interface DiffChip {
  /** warn = the runs really differ; info = only values an older run did not record; error = could not compare. */
  level: "warn" | "info" | "error";
  short: string;
  lines: string[];
}

/**
 * The chip for two compared runs: null when they match. A value missing from one run ("not recorded", an older
 * run) is kept apart from a value that differs: only real differences make the runs "not like for like".
 */
export function describeDiffs(diffs: RunDiff[] | null): DiffChip | null {
  if (!diffs || diffs.length === 0) return null;
  const differs = diffs.filter((d) => d.a != null && d.b != null);
  const missing = diffs.filter((d) => d.a == null || d.b == null);
  const line = (d: RunDiff) => `${LABEL[d.field] ?? d.field}: ${show(d.a)} vs ${show(d.b)}`;
  const lines = [...differs.map(line), ...missing.map(line)];
  if (differs.length) {
    const kinds = [...new Set(differs.map(kindName))];
    return { level: "warn", short: `Not like for like: ${kinds.join(", ")} differ${missing.length ? "; some values not recorded" : ""}`, lines };
  }
  return { level: "info", short: "Some comparison values not recorded", lines };
}

/** The chip when bench_compare failed: never hidden, so a failed check is not read as "the runs match". */
export function compareFailed(err: unknown): DiffChip {
  return { level: "error", short: "Could not compare these runs", lines: [String(err)] };
}
