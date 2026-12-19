import type { DriveTick, FeedEv, FNode } from "./types";

export type RootCb = (root: FNode | null) => void;
export type TickCb = (t: [number, DriveTick[]][]) => void;
export type FeedCb = (evs: FeedEv[]) => void;

export interface Toast {
  id: number;
  text: string;
  kind: "info" | "warn" | "error";
}

export type DiskReplayPresentation =
  | { status: "idle" }
  | { status: "loading" }
  | { status: "unsupported"; reason: string }
  | { status: "empty"; source: string; unavailableMetrics: string[] }
  | { status: "samples"; count: number; source: string; unavailableMetrics: string[] }
  | { status: "error"; source: "disk" | "history"; message: string };
