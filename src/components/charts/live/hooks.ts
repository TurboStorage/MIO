// Shared React hooks for the live charts: theme colors (read from the app's CSS variables, re-read when the theme
// changes), in-view and tab-visibility state (charts draw only while they can be seen), and a 2D canvas that redraws
// on data, size, theme or visibility change.
import { useEffect, useRef, useState, type RefObject } from "react";

export interface LiveTheme {
  read: string;
  write: string;
  text: string;
  muted: string;
  line: string;
  bg: string;
  /** Categorical hues for workload class (seq / rnd / mix). Kept apart from read and write so colour means one thing. */
  seq: string;
  rnd: string;
  mix: string;
  /** Sequential ramp for magnitude (blue, from palette.md). */
  ramp: string[];
  /** Diverging poles for signed values (blue <-> red, gray midpoint, palette.md). */
  divNeg: string;
  divPos: string;
  divMid: string;
}

export function cssVar(name: string, fallback: string): string {
  if (typeof document === "undefined") return fallback;
  const v = getComputedStyle(document.documentElement).getPropertyValue(name).trim();
  return v || fallback;
}

/** Read the theme now. Safe without a DOM (node tests never call it). */
export function readLiveTheme(): LiveTheme {
  const dark = typeof document !== "undefined" && (document.documentElement.dataset.theme ?? "dark") !== "light";
  return {
    read: cssVar("--read", "#22d3ee"),
    write: cssVar("--write", "#fbb024"),
    text: cssVar("--text", "#f1f3f8"),
    muted: cssVar("--muted", "#9aa1b5"),
    line: cssVar("--line", "rgba(127,127,127,0.25)"),
    bg: cssVar("--bg-solid", dark ? "#0b0d12" : "#ffffff"),
    seq: cssVar("--accent", "#e3b45a"),
    rnd: cssVar("--ok", "#34d399"),
    mix: cssVar("--mix", "#8cb2d2"),
    ramp: dark ? ["#1757ac", "#2370cd", "#338ced", "#519ced", "#84b9f3", "#cce3fd"] : ["#0e3d7e", "#1b64be", "#257de0", "#519ced", "#84b9f3", "#cce3fd"],
    divNeg: dark ? "#eb6263" : "#ec4647",
    divPos: dark ? "#338ced" : "#257de0",
    divMid: dark ? "#383838" : "#efefef",
  };
}

/** A counter that changes when the app's theme changes (data-theme / class / style on <html>). */
export function useThemeTick(): number {
  const [tick, setTick] = useState(0);
  useEffect(() => {
    const mo = new MutationObserver(() => setTick((t) => t + 1));
    mo.observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme", "class", "style"] });
    return () => mo.disconnect();
  }, []);
  return tick;
}

/** True while the element is on screen AND the tab is visible. Drawing stops otherwise. */
export function useActive(ref: RefObject<HTMLElement | null>): boolean {
  const [inView, setInView] = useState(true);
  const [pageVisible, setPageVisible] = useState(() => typeof document === "undefined" || !document.hidden);
  useEffect(() => {
    const el = ref.current;
    if (!el || typeof IntersectionObserver === "undefined") return;
    const io = new IntersectionObserver((es) => setInView(es.some((e) => e.isIntersecting)));
    io.observe(el);
    return () => io.disconnect();
  }, [ref]);
  useEffect(() => {
    const onVis = () => setPageVisible(!document.hidden);
    document.addEventListener("visibilitychange", onVis);
    return () => document.removeEventListener("visibilitychange", onVis);
  }, []);
  return inView && pageVisible;
}

/**
 * Draw on a 2D canvas whenever `draw` (its deps) changes, the size changes, or the chart becomes active. Nothing is
 * drawn while the chart is off screen or the tab is hidden. Returns the element refs and the last drawn size.
 */
export function useCanvas2D(draw: (ctx: CanvasRenderingContext2D, w: number, h: number, theme: LiveTheme) => void, deps: unknown[]) {
  const boxRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const [size, setSize] = useState({ w: 0, h: 0 });
  const active = useActive(boxRef);
  const themeTick = useThemeTick();
  useEffect(() => {
    const box = boxRef.current;
    if (!box || typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(() => setSize({ w: Math.floor(box.clientWidth), h: Math.floor(box.clientHeight) }));
    ro.observe(box);
    return () => ro.disconnect();
  }, []);
  useEffect(() => {
    const c = canvasRef.current;
    if (!c || !active || size.w <= 0 || size.h <= 0) return;
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    c.width = Math.floor(size.w * dpr);
    c.height = Math.floor(size.h * dpr);
    c.style.width = `${size.w}px`;
    c.style.height = `${size.h}px`;
    const ctx = c.getContext("2d");
    if (!ctx) return;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, size.w, size.h);
    draw(ctx, size.w, size.h, readLiveTheme());
    // `draw` is the caller's closure over its data; the caller lists its data in deps.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [active, size.w, size.h, themeTick, ...deps]);
  return { boxRef, canvasRef, size };
}
