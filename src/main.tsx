import { createRoot } from "react-dom/client";
import ErrorBoundary from "./components/ErrorBoundary";
import { BenchmarkProvider } from "./BenchmarkContext";
import { AssistantProvider } from "./AssistantContext";
import { MainCellHost, DetachedCellHost } from "./CellHost";
import { getCurrentWindow } from "@tauri-apps/api/window";
import "./styles.css";
import { installHScroll } from "./hscroll";
import { reportWindowError } from "./windowErrors";

// Diagnostics: errors and a few early snapshots go to ui.log in the app data folder.
const tauri = "__TAURI_INTERNALS__" in window;
function ulog(kind: string, msg: unknown, notifyUi = false) {
  const line = kind + " " + (typeof msg === "string" ? msg : (() => { try { return JSON.stringify(msg); } catch { return String(msg); } })());
  if (tauri) import("@tauri-apps/api/core").then(({ invoke }) => invoke("ui_log", { line })).catch(() => {});
  if (notifyUi) window.dispatchEvent(new CustomEvent("mapio-error", { detail: line.slice(0, 300) }));
  else console.log("[ulog]", line);
}
window.addEventListener("error", (e) => reportWindowError(e, ulog));
window.addEventListener("unhandledrejection", (e) => ulog("REJECT", String(e.reason?.stack ?? e.reason), true));
document.addEventListener("webglcontextlost", () => ulog("GL", "context lost"), true);
for (const k of ["error", "warn"] as const) {
  const orig = console[k].bind(console);
  console[k] = (...a: unknown[]) => { ulog(k.toUpperCase(), a.map((x) => (x instanceof Error ? x.stack : typeof x === "string" ? x : String(x))).join(" "), false); orig(...a); };
}
let cachedGl: string | null = null;
function probeGl(): string {
  if (cachedGl !== null) return cachedGl;
  try {
    const c = document.createElement("canvas");
    const g = c.getContext("webgl2");
    cachedGl = g ? String(g.getParameter(g.VERSION)) : "no webgl2";
    g?.getExtension("WEBGL_lose_context")?.loseContext();
  } catch {
    cachedGl = "no webgl2";
  }
  return cachedGl;
}
function snap(tag: string) {
  const f = (window as unknown as { __lastFrame?: { p?: unknown; root?: { p?: unknown } } }).__lastFrame;
  const kids = (n: unknown): number => ((n as { c?: unknown[] } | null | undefined)?.c ?? []).reduce<number>((s, c) => s + 1 + kids(c), 0);
  ulog("SNAP", {
    tag,
    win: [innerWidth, innerHeight],
    layout: localStorage.getItem("mapio.layout"),
    canvases: [...document.querySelectorAll("canvas")].map((c) => { const r = c.getBoundingClientRect(); return [c.width, c.height, Math.round(r.width), Math.round(r.height), Math.round(r.x), Math.round(r.y)]; }),
    frame: f ? { p: f.p ?? f.root?.p, keys: Object.keys(f), nodes: kids(f.root ?? f), sample: JSON.stringify(f).slice(0, 600) } : null,
    gl: probeGl(),
  });
}
ulog("START", navigator.userAgent);
[2000, 8000, 20000].forEach((t) => setTimeout(() => snap(t / 1000 + "s"), t));
(window as unknown as Record<string, unknown>).__snap = snap;

installHScroll();

const cellWindow = tauri && getCurrentWindow().label === "cell";
createRoot(document.getElementById("root")!).render(<ErrorBoundary name="MapIO">{cellWindow ? <DetachedCellHost /> : <BenchmarkProvider><AssistantProvider><MainCellHost /></AssistantProvider></BenchmarkProvider>}</ErrorBoundary>);
