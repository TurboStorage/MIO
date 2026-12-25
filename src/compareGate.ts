/**
 * Comparison gate: decides whether the headline difference between two runs may be shown, and says why not.
 * Pure, no React and no runtime imports (one type-only import), so `scripts/checks/compare-gate.test.mjs` can test it with plain node.
 *
 * Input is the backend's field-by-field diff (`bench_compare`, see runDiff.ts). A difference in a setting that changes what is
 * measured or how it is timed is "blocking": the delta stays withheld until the reader acknowledges it, and the warning stays
 * attached to the delta afterwards. A setting one run never recorded is "unverified" and treated the same way, so an older
 * result is never read as a match. Drive identity, app version and OS are context. Unrecognized settings fail closed.
 *
 * Block size, queue depth, read mix, threads and sequential/random are not diff fields: rows are paired on them
 * (benchValidity.pairResults), so a paired row already matches on its workload definition.
 */

import type { RunDiff } from "./types";

interface FieldRule {
  label: string;
  group: string;
  /** One line shown with the field in the banner: why a difference or a missing value matters. */
  hint?: string;
}

/** Fields of the backend diff that change what is measured or how it is timed. Keep each key in runDiff.ts's LABEL (a test checks). */
const NUMBER_FIELDS: Record<string, FieldRule> = {
  "manifest.engine": { label: "I/O engine", group: "I/O engine and target" },
  "manifest.target_kind": { label: "target type", group: "I/O engine and target" },
  sync_q1: { label: "blocking Q1 path", group: "I/O engine and target" },
  unbuffered: { label: "unbuffered I/O", group: "cache mode" },
  write_through: { label: "write-through", group: "cache mode" },
  affinity: { label: "CPU pinning", group: "CPU pinning" },
  affinity_start: { label: "pinning start CPU", group: "CPU pinning" },
  affinity_list: { label: "CPU list", group: "CPU pinning" },
  tuning: { label: "engine tuning", group: "I/O engine and target" },
  pattern: { label: "data pattern", group: "workload" },
  size_mb: { label: "test file size", group: "workload" },
  repeat: { label: "passes per test", group: "passes and timing" },
  warmup: { label: "warm-up pass", group: "passes and timing" },
  secs: { label: "seconds per test", group: "passes and timing" },
  headline_policy: { label: "headline method", group: "passes and timing" },
  per_entry_stamp: { label: "latency stamping", group: "passes and timing" },
  timing_basis: { label: "timing basis", group: "timing basis", hint: "Runs saved before 2026-11-24 ended the clock of split-bytes (burst) tests at the next 50 ms poll, so their speeds for those tests are not reliable. Runs without a recorded timing basis may be such runs." },
};

export const BLOCKING_FIELDS: string[] = Object.keys(NUMBER_FIELDS);

export interface GateItem {
  field: string;
  label: string;
  group: string;
  a: string;
  b: string;
  /** Why this field matters, when the field has an explanation. */
  hint?: string;
}

export type GateStatus = "same" | "pending" | "failed" | "match" | "context" | "unverified" | "mismatch";

export interface Gate {
  status: GateStatus;
  /** The delta stays withheld until the reader acknowledges. */
  mustAcknowledge: boolean;
  title: string;
  /** One line naming what differs, for the delta's tooltip. */
  summary: string;
  /** Settings that differ in value. */
  blocking: GateItem[];
  /** Number-affecting settings one run did not record. */
  unverified: GateItem[];
  /** Other comparison context, including drive, app version, OS and link. */
  context: GateItem[];
  error?: string;
}

const show = (v: unknown): string => (v == null ? "not recorded" : typeof v === "boolean" ? (v ? "on" : "off") : typeof v === "object" ? JSON.stringify(v) : String(v));
const humanize = (f: string): string => f.replace(/^manifest\./, "").replace(/_/g, " ");
const groupsOf = (items: GateItem[]): string[] => [...new Set(items.map((i) => i.group))];

const empty = { blocking: [] as GateItem[], unverified: [] as GateItem[], context: [] as GateItem[] };

export interface GateInput {
  /** Both sides are the same run: nothing to compare. */
  sameRun: boolean;
  /** The check has not come back yet. */
  pending: boolean;
  /** The check failed (or came back with no result): fail closed. */
  failed: boolean;
  error?: string;
  /** How many tests of the two runs have the same definition. 0: nothing says that the settings are the same. */
  pairs?: number;
  diffs: RunDiff[] | null;
}

/** Compare the saved definitions of already paired result rows; names are labels, not workload settings. */
export function compareTestSpecs(a: { test_spec?: object | null }[], b: { test_spec?: object | null }[]): RunDiff[] {
  const diffs: RunDiff[] = [];
  for (let i = 0; i < Math.min(a.length, b.length); i++) {
    const left = a[i].test_spec as Record<string, unknown> | null | undefined;
    const right = b[i].test_spec as Record<string, unknown> | null | undefined;
    if (!left || !right) {
      diffs.push({field: `test ${i + 1}: definition`, kind: "setting", a: left ?? null, b: right ?? null});
      continue;
    }
    for (const key of new Set([...Object.keys(left), ...Object.keys(right)])) {
      if (key === "name") continue;
      const av = left[key] ?? null;
      const bv = right[key] ?? null;
      if (JSON.stringify(av) !== JSON.stringify(bv)) diffs.push({field: `test ${i + 1}: ${key}`, kind: "setting", a: av, b: bv});
    }
  }
  return diffs;
}

export function compareGate(input: GateInput): Gate {
  if (input.sameRun) return { status: "same", mustAcknowledge: false, title: "The same run on both sides", summary: "", ...empty };
  if (input.pending) return { status: "pending", mustAcknowledge: false, title: "Checking whether these runs match…", summary: "", ...empty };
  if (input.failed || input.diffs == null) {
    return { status: "failed", mustAcknowledge: true, title: "Could not check whether these runs match", summary: "The settings check failed", error: input.error, ...empty };
  }

  const blocking: GateItem[] = [];
  const unverified: GateItem[] = [];
  const context: GateItem[] = [];
  for (const d of input.diffs) {
    if (d.a == null && d.b == null && !/^test \d+: definition$/.test(d.field)) continue;
    if (d.a != null && d.b != null && show(d.a) === show(d.b)) continue;
    const rule = NUMBER_FIELDS[d.field] ?? (d.kind === "setting" && d.field !== "drive" ? { label: humanize(d.field), group: "other settings" } : undefined);
    const item: GateItem = { field: d.field, label: rule?.label ?? humanize(d.field), group: rule?.group ?? "context", a: show(d.a), b: show(d.b), hint: rule?.hint };
    if (!rule) context.push(item);
    else if (d.a == null || d.b == null) unverified.push(item);
    else blocking.push(item);
  }

  const parts: string[] = [];
  if (blocking.length) parts.push(`differs in ${groupsOf(blocking).join(", ")}`);
  if (unverified.length) parts.push(`not recorded in one or both runs: ${groupsOf(unverified).join(", ")}`);
  const summary = parts.length ? parts.join("; ").replace(/^./, (c) => c.toUpperCase()) : "";

  if (blocking.length) return { status: "mismatch", mustAcknowledge: true, title: "Not like for like: the measurement settings differ", summary, blocking, unverified, context };
  if (unverified.length) return { status: "unverified", mustAcknowledge: true, title: "Cannot confirm these runs match: some settings were not recorded", summary, blocking, unverified, context };
  if (input.pairs === 0) return { status: "context", mustAcknowledge: false, title: "No test is in both runs: nothing to compare", summary: "", blocking, unverified, context };
  if (context.length) return { status: "context", mustAcknowledge: false, title: "Same measurement settings; other details differ", summary: "", blocking, unverified, context };
  return { status: "match", mustAcknowledge: false, title: "Same measurement settings", summary: "", ...empty };
}

/** May the delta be shown now? Pending never; a mismatch, an unverifiable pair or a failed check only once acknowledged. */
export function deltaAllowed(gate: Gate, acknowledged: boolean): boolean {
  if (gate.status === "pending") return false;
  return gate.mustAcknowledge ? acknowledged : true;
}

// ---------------------------------------------------------------------------------------------------------------
// One row: the delta, on one basis, with the values that actually produce it.
// ---------------------------------------------------------------------------------------------------------------

export interface RowSide {
  /** Headline speed in bytes/s: the median or the fastest pass, depending on `headline_policy`. */
  mbps: number;
  median_mbps?: number;
  headline_policy?: "median" | "peak";
  passes?: number;
}

export interface RowCompare {
  pct: number;
  /** "median": both runs have a median of their passes. "headline": at least one has none, so both headline speeds are compared. */
  basis: "median" | "headline";
  /** The two values the delta is computed from (show these, not another figure). */
  aValue: number;
  bValue: number;
  /** Things that make the number less comparable. Empty when nothing is off. */
  notes: string[];
}

const fin = (x: number | undefined): x is number => typeof x === "number" && Number.isFinite(x);
const policyOf = (p: RowSide["headline_policy"]): "median" | "fastest pass" => (p === "median" ? "median" : "fastest pass");

/** Percent change of B against A on one stated basis. null when A is not a positive speed or a value is not a number. */
export function compareRow(a: RowSide, b: RowSide): RowCompare | null {
  const both = fin(a.median_mbps) && fin(b.median_mbps);
  const aValue = both ? (a.median_mbps as number) : a.mbps;
  const bValue = both ? (b.median_mbps as number) : b.mbps;
  if (!fin(aValue) || !fin(bValue) || !(aValue > 0)) return null;
  const basis = both ? "median" : "headline";

  const notes: string[] = [];
  const aPasses = a.passes ?? 1;
  const bPasses = b.passes ?? 1;
  if (basis === "headline") {
    if (fin(a.median_mbps) !== fin(b.median_mbps)) notes.push("Only one run has a median of its passes, so both headline speeds are compared.");
    if ((aPasses > 1 || bPasses > 1) && policyOf(a.headline_policy) !== policyOf(b.headline_policy)) notes.push(`The headline is the ${policyOf(a.headline_policy)} in A and the ${policyOf(b.headline_policy)} in B.`);
  }
  if (aPasses !== bPasses) notes.push(`A has ${aPasses} pass${aPasses === 1 ? "" : "es"}, B has ${bPasses}.`);
  return { pct: ((bValue - aValue) / aValue) * 100, basis, aValue, bValue, notes };
}

/** Whether the B value used by the delta lies inside A's measured pass range. */
export function withinSpread(row: RowCompare | null, passes: number[]): boolean | null {
  const valid = passes.filter(Number.isFinite);
  if (!row || valid.length < 2) return null;
  return row.bValue >= Math.min(...valid) && row.bValue <= Math.max(...valid);
}
