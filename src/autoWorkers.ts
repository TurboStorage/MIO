import { resolveAutoWorkers } from "./benchOio";

/** The queue-depth and thread values a row had when the wizard last saw it. */
export interface RowWorkers {
  qd: number;
  threads: number;
}

/** The fields Auto workers reads from a profile row. The signature fields are optional: a row without `bs` is never grouped. */
export interface WorkerRow {
  id: string;
  qd: number;
  threads: number;
  bs?: number;
  seq?: boolean;
  read?: number;
  engine?: string;
  step_kind?: string;
  sweep?: unknown;
}

export interface AutoWorkersPatch {
  id: string;
  qd: number;
  threads: number;
}

/**
 * Rows the wizard has seen, keyed by id, with the workers each had at that observation.
 * `null` means nothing has been observed yet (first render).
 */
export type SeenRows = ReadonlyMap<string, RowWorkers>;

function hasSweepField(r: WorkerRow): boolean {
  const s = r.sweep;
  if (s == null || s === "" || s === false) return false;
  if (typeof s === "object" && Object.keys(s as object).length === 0) return false;
  return true;
}

/** Rows that belong to a sweep: a non-empty `sweep` field, or two or more rows with the same signature but different qd or threads. */
export function sweepLikeIds(rows: readonly WorkerRow[]): Set<string> {
  const ids = new Set<string>();
  const groups = new Map<string, WorkerRow[]>();
  for (const r of rows) {
    if (hasSweepField(r)) ids.add(r.id);
    if (typeof r.bs !== "number") continue;
    const sig = [r.bs, r.seq ? "seq" : "rand", r.read ?? "", r.engine ?? "", r.step_kind ?? ""].join("|");
    const g = groups.get(sig);
    if (g) g.push(r);
    else groups.set(sig, [r]);
  }
  for (const g of groups.values()) {
    if (g.length < 2) continue;
    const differs = g.some((a) => g.some((b) => a.qd !== b.qd || a.threads !== b.threads));
    if (differs) for (const r of g) ids.add(r.id);
  }
  return ids;
}

/** Ids in `rows` that the wizard has not seen before. Empty on the first observation. */
export function newRowIds(seen: SeenRows | null, rows: readonly { id: string }[]): Set<string> {
  const out = new Set<string>();
  if (seen === null) return out;
  for (const r of rows) if (!seen.has(r.id)) out.add(r.id);
  return out;
}

/**
 * Records what the wizard saw in the profile's rows and returns the new seen map. Marks a row protected
 * (adds its id to `owned`, mutating it) when:
 *  - it is sweep-like (see sweepLikeIds), including on the first observation, so a sweep loaded from a saved profile is protected; or
 *  - its qd or threads changed since the last observation (a user edit; the wizard's own auto writes
 *    update the seen map before they are sent, so they do not count as edits).
 * A plain row that appears later is not protected: Auto workers may fill it in while Auto is on.
 * Protected rows are never touched by planAutoWorkers.
 */
export function observeRows(
  seen: SeenRows | null,
  owned: Set<string>,
  rows: readonly WorkerRow[],
): Map<string, RowWorkers> {
  const next = new Map<string, RowWorkers>();
  const sweepIds = sweepLikeIds(rows);
  for (const r of rows) {
    const prev = seen?.get(r.id);
    if (sweepIds.has(r.id)) owned.add(r.id);
    else if (prev && (prev.qd !== r.qd || prev.threads !== r.threads)) owned.add(r.id);
    next.set(r.id, { qd: r.qd, threads: r.threads });
  }
  for (const id of [...owned]) if (!next.has(id)) owned.delete(id);
  return next;
}

/** Auto workers writes only when Auto is on, no run is active, and the physical core count is known. */
export function shouldApplyAutoWorkers(s: { autoWorkers: boolean; running: boolean; cores: number | null | undefined }): boolean {
  return s.autoWorkers && !s.running && Number.isFinite(s.cores) && (s.cores as number) >= 1;
}

/**
 * The auto-worker patch list for `rows`: threads = physical cores, qd = ceil(target OIO / cores). Only rows
 * that are not protected, not sweep-like, (when `onlyIds` is given) listed in it, and whose workers differ
 * from the target are returned. Empty when the core count is unknown or nothing changes.
 */
export function planAutoWorkers(
  rows: readonly WorkerRow[],
  opts: { oio: number; cores: number | null | undefined; protectedIds: ReadonlySet<string>; onlyIds?: ReadonlySet<string> },
): AutoWorkersPatch[] {
  if (!Number.isFinite(opts.cores) || (opts.cores as number) < 1) return [];
  const { threads, qd } = resolveAutoWorkers(opts.oio, opts.cores as number);
  const sweepIds = sweepLikeIds(rows);
  return rows
    .filter(
      (r) =>
        !opts.protectedIds.has(r.id) &&
        !sweepIds.has(r.id) &&
        (!opts.onlyIds || opts.onlyIds.has(r.id)) &&
        (r.qd !== qd || r.threads !== threads),
    )
    .map((r) => ({ id: r.id, qd, threads }));
}

/** Returns `rows` with each patched row's qd and threads replaced; every other field is kept as it was. */
export function applyAutoWorkerPatches<T extends WorkerRow>(rows: readonly T[], patches: readonly AutoWorkersPatch[]): T[] {
  const byId = new Map(patches.map((p) => [p.id, p]));
  return rows.map((r) => {
    const p = byId.get(r.id);
    return p ? { ...r, qd: p.qd, threads: p.threads } : r;
  });
}
