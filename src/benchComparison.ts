import type { Profile } from "./benchProfile";
import { toConfig } from "./benchProfile";
import type { BenchRun } from "./types";

export type ComparisonOrder = "AB" | "ABA" | "ABBA";
export interface ComparisonArm { id: "A" | "B"; profile: Profile; engine: string; toolPaths: Record<string, string>; tracking?: boolean; telemetry?: boolean }
export interface ComparisonPlan {
  target: string; targetIdentity: string; order: Array<"A" | "B">; arms: Record<"A" | "B", ComparisonArm>;
  nextIndex: number; records: Array<{ stage: "A" | "B"; runId: number; status: string }>;
  blocker?: string;
}

export function makeComparisonPlan(target: string, a: ComparisonArm, b: ComparisonArm, order: ComparisonOrder, targetIdentity = ""): ComparisonPlan {
  return { target, targetIdentity, order: order.split("") as Array<"A" | "B">, arms: { A: a, B: b }, nextIndex: 0, records: [] };
}

/** Treat localStorage as untrusted and discard malformed/stale plans instead of letting them break the setup screen. */
export function parseComparisonPlan(raw: string | null): ComparisonPlan | null {
  if (!raw) return null;
  try {
    const value = JSON.parse(raw) as Partial<ComparisonPlan>;
    const validOrder = (Array.isArray(value.order) && ["AB", "ABA", "ABBA"].includes(value.order.join("")));
    const validArm = (arm: unknown, id: string) => {
      const a = arm as Partial<ComparisonArm> | null;
      return !!a && a.id === id && !!a.profile && Array.isArray(a.profile.rows) && typeof a.engine === "string" && !!a.toolPaths && typeof a.toolPaths === "object";
    };
    if (typeof value.target !== "string" || typeof value.targetIdentity !== "string" || !validOrder || !validArm(value.arms?.A, "A") || !validArm(value.arms?.B, "B") || !Number.isInteger(value.nextIndex) || (value.nextIndex as number) < 0 || (value.nextIndex as number) > value.order!.length || !Array.isArray(value.records)) return null;
    if (!value.records.every((record) => record && (record.stage === "A" || record.stage === "B") && Number.isFinite(record.runId) && typeof record.status === "string")) return null;
    return value as ComparisonPlan;
  } catch { return null; }
}

export function comparisonLabel(plan: ComparisonPlan, index = plan.nextIndex): string {
  return `Comparison ${plan.order[index]} · ${plan.order.slice(0, index + 1).join("/")}`;
}

/** Rust serializes optional fields as null and default booleans as false; key order has no meaning. */
function sameSpec(actual: unknown, expected: unknown): boolean {
  const boolDefaults = new Set(["pre", "flush", "split_bytes", "no_repeat", "norandommap"]);
  const equal = (a: unknown, b: unknown, key = ""): boolean => {
    if (a == null && b == null) return true;
    if (boolDefaults.has(key) && (a == null || a === false) && (b == null || b === false)) return true;
    if (Array.isArray(a) || Array.isArray(b)) return Array.isArray(a) && Array.isArray(b) && a.length === b.length && a.every((v, i) => equal(v, b[i]));
    if (a && b && typeof a === "object" && typeof b === "object") {
      const left = a as Record<string, unknown>, right = b as Record<string, unknown>;
      return [...new Set([...Object.keys(left), ...Object.keys(right)])].every((k) => equal(left[k], right[k], k));
    }
    return a === b;
  };
  return equal(actual, expected);
}

export function recordComparisonRun(plan: ComparisonPlan, index: number, run: BenchRun, status: string, expectedLabel: string): ComparisonPlan {
  const stage = plan.order[index];
  const records = [...plan.records, { stage, runId: run.id, status }];
  const fail = (blocker: string): ComparisonPlan => ({ ...plan, records, blocker });
  if (!stage || index !== plan.nextIndex) return fail("Comparison stage order is out of date.");
  if (status !== "completed" || run.outcome && run.outcome !== "complete") return fail("Only a completed run can advance the comparison.");
  if (run.fixture_only) return fail("Synthetic fixture runs cannot be used as benchmark comparison evidence.");
  if (run.label !== expectedLabel) return fail("Run label does not match this comparison stage.");
  const arm = plan.arms[stage];
  if (run.drive !== plan.target) return fail("Run target does not match the comparison target.");
  const identity = [run.drive_model, run.drive_revision, run.drive_bus, run.drive_serial_hash].join("|");
  if (!run.drive_model || run.drive_model === "unavailable" || !/^[0-9a-f]{12}$/i.test(run.drive_serial_hash ?? "")) return fail("Stable target identity is missing from the run.");
  if (plan.targetIdentity && identity !== plan.targetIdentity) return fail("Target identity changed during the comparison.");
  if (!plan.targetIdentity) plan = { ...plan, targetIdentity: identity };
  if ((run.io_engine ?? "") !== arm.engine) return fail("Run engine does not match the comparison arm.");
  if (!!run.tracking_active !== !!arm.tracking || !!run.drive_telemetry !== !!arm.telemetry) return fail("Tracking or telemetry state does not match this comparison arm.");
  if (!run.results || run.results.length !== arm.profile.rows.length || run.results.some((result) => !result.test_spec)) return fail("Run is missing complete recorded row settings.");
  const disqualifyingFlags = new Set(["cached_open_suspected", "quiet_gate_failed", "drive_not_quiet", "reads_may_be_synthetic", "collector_interference", "throttled", "link_downtrained", "above_link_ceiling", "engine_fallback", "ds_cpu_fallback", "stopped_partial", "partial_stopped", "errors_tolerated", "passthrough_not_overlapped"]);
  const invalidFlags = [...new Set(run.results.flatMap((result) => result.flags ?? []).filter((flag) => disqualifyingFlags.has(flag)))];
  if (invalidFlags.length) return fail(`Run has comparison-disqualifying validity flags: ${invalidFlags.join(", ")}.`);
  const cfg = toConfig(arm.profile, plan.target, expectedLabel);
  if (run.size_mb !== cfg.size_mb || run.secs !== cfg.secs || (run.repeat ?? 1) !== (cfg.repeat ?? 1) || (run.gap_ms ?? 0) !== (cfg.gap_ms ?? 0) || run.headline_policy !== cfg.headline_policy) return fail("Run profile settings do not match this comparison arm.");
  const runSettings: Array<[keyof typeof run, unknown, unknown]> = [
    ["unbuffered", run.unbuffered ?? false, cfg.unbuffered ?? false], ["write_through", run.write_through ?? false, cfg.write_through ?? false],
    ["warmup", run.warmup ?? false, cfg.warmup ?? false], ["no_retest", run.no_retest ?? false, cfg.no_retest ?? false],
    ["pass_gap_ms", run.pass_gap_ms ?? 0, cfg.pass_gap_ms ?? 0], ["pattern", run.pattern ?? "random", cfg.pattern ?? "random"],
    ["affinity", run.affinity ?? "auto", cfg.affinity ?? "auto"], ["affinity_start", run.affinity_start ?? 0, cfg.affinity_start ?? 0],
    ["affinity_list", run.affinity_list ?? [], cfg.affinity_list ?? []], ["numa", run.numa ?? "none", cfg.numa ?? "none"],
    ["large_pages", run.large_pages ?? false, cfg.large_pages ?? false], ["separate_buffers", run.separate_buffers ?? false, cfg.separate_buffers ?? false],
    ["sync_q1", run.sync_q1 ?? false, cfg.sync_q1 ?? false], ["per_entry_stamp", run.per_entry_stamp ?? false, cfg.per_entry_stamp ?? false],
    ["seed", run.seed ?? null, cfg.seed ?? null], ["sprandom", run.sprandom ?? false, cfg.sprandom ?? false],
    ["allow_busy_drive", run.allow_busy_drive ?? false, cfg.allow_busy_drive ?? false], ["ds_standard_id", run.ds_standard_id ?? "", cfg.ds_standard_id ?? ""],
  ];
  const settingMismatch = runSettings.find(([, actual, expected]) => JSON.stringify(actual) !== JSON.stringify(expected));
  if (settingMismatch) return fail(`Run-level setting ${settingMismatch[0]} does not match this comparison arm.`);
  if (run.results.some((result, i) => !sameSpec(result.test_spec, cfg.tests[i]))) return fail("Run row settings do not match this comparison arm.");
  return { ...plan, records, nextIndex: index + 1, blocker: undefined };
}
