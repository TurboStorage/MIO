import type { BenchEvent } from "./types";
import type { DpEvent } from "./driveProfile";

export interface FinishedJobNotice {
  kind: "benchmark" | "drive_profile";
  outcome: "Complete" | "Partial" | "Interrupted" | "Failed" | "Not saved";
  runId: number | null;
  label: string;
  target: string;
  reason?: string;
}

type BenchmarkTerminal = Extract<BenchEvent, { kind: "Done" | "Failed" | "Stopped" }>;
type DriveProfileDone = Extract<DpEvent, { kind: "done" }>;

/**
 * Classifies a terminal benchmark event into save status and completion bar state.
 * A storage fault emitted on the terminal payload means persistence failed and the
 * run must not be treated as saved or complete.
 */
export function resolveBenchmarkTerminal(inner: BenchmarkTerminal): {
  saved: boolean;
  notice: FinishedJobNotice;
} {
  const run = inner.run;
  const fault = run.storage_fault?.trim() || null;
  if (fault) {
    return {
      saved: false,
      notice: {
        kind: "benchmark",
        outcome: "Not saved",
        runId: null,
        label: run.label || "Benchmark run",
        target: run.drive || "target",
        reason: fault,
      },
    };
  }
  const saved =
    inner.kind === "Done" ||
    (run.total_bytes_r ?? 0) > 0 ||
    (run.total_bytes_w ?? 0) > 0 ||
    run.results.length > 0 ||
    !!run.disk_left_offline;
  const outcome: FinishedJobNotice["outcome"] =
    inner.kind === "Done"
      ? "Complete"
      : inner.kind === "Stopped"
        ? "Partial"
        : run.outcome?.toLowerCase().includes("interrupted") || run.status?.toLowerCase().includes("interrupted")
          ? "Interrupted"
          : "Failed";
  return {
    saved,
    notice: {
      kind: "benchmark",
      outcome,
      runId: saved ? run.id : null,
      label: run.label || "Benchmark run",
      target: run.drive || "target",
      reason:
        inner.kind === "Failed"
          ? inner.error
          : !saved
            ? "No measured rows were recorded before stopping."
            : undefined,
    },
  };
}

/**
 * Classifies a terminal drive-profile event into a save note and completion notice.
 */
export function resolveDriveProfileTerminal(
  e: DriveProfileDone,
  dpTarget: string,
): {
  note: string | null;
  notice: FinishedJobNotice;
} {
  if (!e.saved && e.save_error) {
    const reason = `Could not save the results: ${e.save_error}`;
    return {
      note: reason,
      notice: {
        kind: "drive_profile",
        outcome: "Not saved",
        runId: null,
        label: "Drive profile",
        target: dpTarget || e.result.identity?.target || "drive",
        reason: e.save_error,
      },
    };
  }
  return {
    note: e.saved ? `Saved to ${e.saved}` : e.save_error ? `Could not save the results: ${e.save_error}` : null,
    notice: {
      kind: "drive_profile",
      outcome: e.result.end_reason === "completed" && !e.result.partial_fill ? "Complete" : "Partial",
      runId: null,
      label: "Drive profile",
      target: dpTarget || e.result.identity?.target || "drive",
      reason: e.saved ? `Saved to ${e.saved}` : e.save_error ?? undefined,
    },
  };
}
