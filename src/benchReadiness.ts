import type { Profile } from "./benchProfile";

const MIB = 1024 ** 2;

export interface WriteBudget {
  preparationBytes: number;
  knownMeasuredBytes: number;
  measuredUpperBoundBytes: number | null;
  totalUpperBoundBytes: number | null;
  writeRows: number;
  unboundedRows: string[];
}

/**
 * A conservative ceiling for application writes described by a profile. A null ceiling means at least one write
 * source has no finite bound in the profile; it is never replaced by a guessed SSD throughput value.
 */
export function estimateWriteBudget(profile: Profile, target: "file" | "raw"): WriteBudget {
  const sizeMiB = Number.isFinite(profile.size_mb) ? Math.max(0, profile.size_mb) : 0;
  const preparationBytes = target === "file" || (profile.verify != null && profile.verify !== "off")
    ? sizeMiB * MIB
    : 0;
  let unknown = false;
  let writeRows = 0;
  const unboundedRows: string[] = [];

  for (const row of profile.rows) {
    if (row.step_kind === "sprandom") {
      unknown = true;
      writeRows += 1;
      unboundedRows.push(row.name || "SPRandom preconditioning");
      continue;
    }
    if (row.step_kind === "trim" || row.step_kind === "idle") continue;
    if (row.replay_trace) {
      unknown = true;
      writeRows += 1;
      unboundedRows.push(row.name || "Trace replay");
      continue;
    }
    if (!Number.isFinite(row.read)) {
      unknown = true;
      writeRows += 1;
      unboundedRows.push(row.name || "Row with invalid read/write share");
      continue;
    }
    const writeShare = Math.max(0, Math.min(100, 100 - row.read)) / 100;
    if (writeShare <= 0) continue;
    writeRows += 1;

    // Ramp, retries, random mix and drain can exceed the configured measured stop condition.
    unknown = true;
    unboundedRows.push(row.name || "Unnamed write row");
  }

  if (profile.sprandom) {
    unknown = true;
    unboundedRows.push("SPRandom preconditioning");
  }

  return {
    preparationBytes,
    knownMeasuredBytes: 0,
    measuredUpperBoundBytes: unknown ? null : 0,
    totalUpperBoundBytes: unknown ? null : preparationBytes,
    writeRows,
    unboundedRows,
  };
}

export interface PreflightNote {
  level: "info" | "warning" | "blocker";
  title: string;
  detail: string;
}

/** Profile-derived guidance for the review screen; runtime safety checks remain the runner's authority. */
export function profilePreflightNotes(profile: Profile, options: {
  targetSelected: boolean;
  freeBytes?: number | null;
  fixture?: boolean;
  tracking?: boolean;
  telemetry?: boolean;
  notApplied?: string[];
}): PreflightNote[] {
  const notes: PreflightNote[] = [];
  if (!options.targetSelected) notes.push({ level: "blocker", title: "Choose a target", detail: "Select a drive before MapIO can run its target-specific checks." });
  if (options.fixture) notes.push({ level: "warning", title: "Synthetic fixture", detail: "This run validates the event flow only; it does not perform storage I/O or measure performance." });
  if (options.freeBytes != null && profile.size_mb * MIB > options.freeBytes) {
    notes.push({ level: "blocker", title: "Insufficient free space", detail: `The ${profile.size_mb} MiB test span exceeds the target's ${Math.floor(options.freeBytes / MIB)} MiB currently free.` });
  }
  if (options.freeBytes == null && options.targetSelected && !options.fixture) {
    notes.push({ level: "info", title: "Free space not verified here", detail: "The runner performs its authoritative target and capacity checks before preparing the test span." });
  }
  if (options.tracking) notes.push({ level: "warning", title: "File tracking is enabled", detail: "Kernel file tracking can add overhead. Compare this run only with runs captured under the same tracking state." });
  if (options.telemetry) notes.push({ level: "warning", title: "Drive telemetry is enabled", detail: "MapIO will read NVMe telemetry during rows; those queries add activity to the measured system." });
  if (profile.repeat < 3) notes.push({ level: "info", title: "Limited repeat sample", detail: `${profile.repeat} measured pass(es) provide little evidence about run-to-run spread. Treat small differences as exploratory.` });
  if (profile.headline_policy === "peak" && profile.repeat > 1) notes.push({ level: "warning", title: "Peak headline selected", detail: "The headline is the fastest pass. Keep the per-pass spread visible and do not compare it with another tool's median." });
  if (profile.rows.some((row) => row.stop === "steady")) notes.push({ level: "info", title: "Steady-state rows are profile-specific", detail: "MapIO reports its measured steady window and PTS verdict separately. A steady row by itself does not establish full SNIA PTS compliance." });
  if (profile.pattern === "zero" || profile.pattern === "repeat") notes.push({ level: "warning", title: `Write pattern: ${profile.pattern}`, detail: "The payload is compressible or repetitive; some controllers may report unusually high results. Use a matching pattern class for comparisons." });
  if (options.notApplied?.length) notes.push({ level: "warning", title: "Some settings will not run", detail: options.notApplied.join(" ") });
  notes.push({ level: "info", title: "Quiet gate is checked at start", detail: "MapIO rechecks CPU and background disk activity immediately before preparation. This preview cannot promise the machine will still be quiet then." });
  return notes;
}
