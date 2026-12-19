import type { Scope } from "./types";
import type { Layout as Layout2D } from "./components/MapView";
import type { FlowMode } from "./components/FlowView";
import type { Mode3D } from "./components/ThreeView";
import { APP_VIEWS } from "./navigation";

export type Layout = Layout2D | Mode3D | FlowMode | "visualizer" | "live_drives" | "replay" | "rankings" | "feed" | "flow" | "disks" | "files" | "bench" | "analysis" | "tuning" | "memory" | "gpu";
export const isFlow = (l: Layout): l is FlowMode => l === "routes" || l === "river";
export const LAYOUTS: readonly string[] = APP_VIEWS;
export const is3D = (l: Layout): l is Mode3D => l === "map3d";
export const SCOPES: [Scope, string][] = [
  ["live", "Live"],
  ["5m", "5 min"],
  ["1h", "1 hour"],
  ["session", "Session"],
  ["24h", "24 h"],
];