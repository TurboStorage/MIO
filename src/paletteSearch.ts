import type { BenchRun, DriveInfo } from "./types";
import type { LaneDefinition } from "./navigation";

export type PaletteItem =
  | { kind: "lane"; v: string; label: string }
  | { kind: "view"; v: string; label: string }
  | { kind: "drive"; v: string; label: string }
  | { kind: "run"; v: string; label: string; meta: string }
  | { kind: "proc"; v: string; label?: string }
  | { kind: "path"; v: string; label?: string };

export function runOutcomeLabel(run: Pick<BenchRun, "outcome" | "status" | "error">): string {
  const value = `${run.outcome ?? ""} ${run.status ?? ""}`.toLowerCase();
  if (value.includes("interrupted")) return "Interrupted";
  if (value.includes("failed") || run.error) return "Failed";
  if (value.includes("partial") || value.includes("stopped")) return "Partial";
  if (value.includes("complete") || value.includes("done")) return "Complete";
  return "Unknown";
}

export function searchPaletteItems(
  rawQuery: string,
  sources: {
    lanes: readonly LaneDefinition[];
    drives: readonly DriveInfo[];
    runs: readonly BenchRun[];
    paths: readonly string[];
    procs: readonly string[];
  },
): PaletteItem[] {
  const query = rawQuery.trim().toLocaleLowerCase();
  const localRoutes: PaletteItem[] = sources.lanes
    .flatMap((lane) => [
      { kind: "lane" as const, v: lane.id, label: `Open ${lane.label} · ${lane.views[0].label}` },
      ...lane.views.map((view) => ({ kind: "view" as const, v: view.id, label: `${lane.label} · ${view.label}` })),
    ])
    .filter((item) => !query || `${item.label} ${item.v}`.toLocaleLowerCase().includes(query));

  const localDrives: PaletteItem[] = sources.drives
    .map((drive) => ({ kind: "drive" as const, v: drive.d, label: `${drive.label || "Local volume"} · ${drive.d}` }))
    .filter((item) => !query || `${item.label} ${item.v}`.toLocaleLowerCase().includes(query));

  const localRuns: PaletteItem[] = sources.runs
    .map((run) => {
      const outcome = runOutcomeLabel(run);
      const source = run.fixture_only ? "Fixture" : "MapIO";
      const when = Number.isFinite(run.when) && run.when > 0
        ? new Date(run.when).toISOString().slice(0, 10)
        : "";
      const rowNames = run.results?.map((r) => r.name).join(" ") ?? "";
      const haystack = `${run.id} ${run.label} ${run.drive} ${run.drive_model ?? ""} ${outcome} ${source} ${when} ${rowNames}`.toLocaleLowerCase();
      return {
        haystack,
        item: {
          kind: "run" as const,
          v: String(run.id),
          label: `${run.label || `Run #${run.id}`} · ${run.drive}`,
          meta: `${outcome} · ${source}${when ? ` · ${when}` : ""}`,
        },
      };
    })
    .filter((entry) => !query || entry.haystack.includes(query))
    .slice(0, 12)
    .map((entry) => entry.item);

  return [
    ...localRoutes,
    ...localDrives,
    ...localRuns,
    ...sources.procs.map((v) => ({ kind: "proc" as const, v })),
    ...sources.paths.map((v) => ({ kind: "path" as const, v })),
  ];
}
