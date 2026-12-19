export const APP_VIEWS = [
  "visualizer", "live_drives", "replay", "treemap", "sunburst", "routes", "river", "rankings", "feed", "flow", "disks", "files", "bench", "analysis", "memory", "gpu", "tuning", "map3d",
] as const;

export type AppView = (typeof APP_VIEWS)[number];
export type LaneId = "live" | "files" | "drives" | "benchmark" | "results";

export interface LaneDefinition {
  id: LaneId;
  label: string;
  icon: string;
  landing: AppView;
  views: readonly { id: AppView; label: string }[];
}

export const LANES: readonly LaneDefinition[] = [
  {
    id: "live", label: "Live", icon: "◉", landing: "visualizer",
    views: [
      { id: "visualizer", label: "Overview" }, { id: "live_drives", label: "All drives" }, { id: "feed", label: "Live feed" }, { id: "flow", label: "Flow" }, { id: "memory", label: "Memory" },
      { id: "gpu", label: "GPU" },
    ],
  },
  {
    id: "files", label: "Files", icon: "▤", landing: "files",
    views: [
      { id: "files", label: "File tree" }, { id: "rankings", label: "Rankings" }, { id: "treemap", label: "Map" },
      { id: "routes", label: "Routes" }, { id: "river", label: "River" }, { id: "map3d", label: "3D Map" },
    ],
  },
  {
    id: "drives", label: "Drives", icon: "▰", landing: "disks",
    views: [{ id: "disks", label: "Drive detail" }, { id: "tuning", label: "Tuning" }],
  },
  {
    id: "benchmark", label: "Benchmark", icon: "▥", landing: "bench",
    views: [{ id: "bench", label: "Setup and run" }],
  },
  {
    id: "results", label: "Results", icon: "◫", landing: "analysis",
    views: [{ id: "analysis", label: "Run library and charts" }, { id: "replay", label: "Replay activity" }],
  },
];

export type AppRoute = {
  lane: LaneId;
  view: AppView;
  context?: { path?: string; deviceId?: string; runId?: string };
};

const VIEW_TO_LANE: Record<AppView, LaneId> = {
  visualizer: "live", live_drives: "live", feed: "live", flow: "live", memory: "live", gpu: "live",
  files: "files", rankings: "files", treemap: "files", sunburst: "files", routes: "files", river: "files", map3d: "files",
  disks: "drives", tuning: "drives", bench: "benchmark", analysis: "results", replay: "results",
};

const LEGACY_VIEW: Record<string, AppView> = {
  // Keep persisted IDs stable. These names still render their existing views.
  system: "visualizer", live: "visualizer", explorer: "files", drives: "disks", benchmark: "bench", results: "analysis",
};

export function isAppView(value: string): value is AppView {
  return (APP_VIEWS as readonly string[]).includes(value);
}

export function laneForView(value: string): LaneId | null {
  const view = isAppView(value) ? value : LEGACY_VIEW[value];
  return view ? VIEW_TO_LANE[view] : null;
}

export function resolveRoute(target: string | { lane?: string; view?: string; context?: AppRoute["context"] }): AppRoute | null {
  if (typeof target !== "string") {
    const withContext = (route: AppRoute): AppRoute => target.context ? { ...route, context: target.context } : route;
    if (target.view) {
      const route = resolveRoute(target.view);
      return route ? withContext(route) : null;
    }
    const lane = LANES.find((item) => item.id === target.lane);
    if (lane) return withContext({ lane: lane.id, view: lane.landing });
    if (target.context?.runId) return withContext({ lane: "results", view: "analysis" });
    if (target.context?.deviceId) return withContext({ lane: "drives", view: "disks" });
    if (target.context?.path !== undefined) return withContext({ lane: "files", view: "files" });
    return null;
  }
  const view = isAppView(target) ? target : LEGACY_VIEW[target];
  if (view) return { lane: VIEW_TO_LANE[view], view };
  const lane = LANES.find((item) => item.id === target);
  if (lane) return { lane: lane.id, view: lane.landing };
  return null;
}
