// Shared frame and colour helpers for the results views. Every chart here carries: a title that says what it shows,
// one computed takeaway line, n, units in the labels, a text summary for screen readers, and a table view.
import type { CSSProperties, ReactNode } from "react";
import { ChartExport, type ChartRows } from "../../../ChartExport";

export interface FrameProps {
  title: string;
  takeaway: string;
  n: string;
  caveat?: string;
  /** Text summary for assistive tech (also the figure label). */
  summary: string;
  children: ReactNode;
  table?: ReactNode;
  className?: string;
  rows?: () => ChartRows | null;
}

/** Figure shell: title, takeaway, n and caveat around the plot, with the table view folded below it. */
export function VizFrame({ title, takeaway, n, caveat, summary, children, table, className, rows }: FrameProps) {
  return (
    <figure className={`vizr-frame ${className ?? ""}`} aria-label={title} style={frameStyle}>
      <figcaption style={{ display: "grid", gap: "var(--sp-1)", marginBottom: "var(--sp-2)" }}>
        <span style={{ display: "flex", alignItems: "flex-start", justifyContent: "space-between", gap: "var(--sp-2)" }}>
          <span style={{ fontSize: "var(--fs-base)", fontWeight: 600, color: "var(--text)" }}>{title}</span>
          <ChartExport title={title} rows={rows} />
        </span>
        <span style={{ fontSize: "var(--fs-sm)", color: "var(--text)" }}>{takeaway}</span>
        <span style={{ fontSize: "var(--fs-xs)", color: "var(--muted)" }}>
          {n}
          {caveat ? ` - ${caveat}` : ""}
        </span>
      </figcaption>
      <p className="sr-only" style={srOnly}>{summary}</p>
      {children}
      {table ? (
        <details style={{ marginTop: "var(--sp-2)", fontSize: "var(--fs-xs)", color: "var(--muted)" }}>
          <summary>Table view</summary>
          {table}
        </details>
      ) : null}
    </figure>
  );
}

export const frameStyle: CSSProperties = {
  margin: 0,
  padding: "var(--sp-2)",
  border: "1px solid var(--line)",
  borderRadius: "var(--r-md)",
  background: "var(--glass)",
  color: "var(--text)",
  fontFamily: "var(--font-ui)",
  minWidth: 0,
};

export const srOnly: CSSProperties = {
  position: "absolute",
  width: 1,
  height: 1,
  padding: 0,
  margin: -1,
  overflow: "hidden",
  clip: "rect(0 0 0 0)",
  whiteSpace: "nowrap",
  border: 0,
};

export const tableStyle: CSSProperties = { borderCollapse: "collapse", fontFamily: "var(--font-mono)", fontSize: "var(--fs-xs)" };
export const cellStyle: CSSProperties = { padding: "var(--sp-1) var(--sp-2)", borderBottom: "1px solid var(--line)", textAlign: "right" };
export const headStyle: CSSProperties = { ...cellStyle, textAlign: "left", color: "var(--muted)", fontWeight: 500 };

// Sequential magnitude: one hue, light to dark, interpolated in sRGB between fixed anchors (validated by eye at
// 1600x1000 in both themes; not a categorical palette, so validate_palette does not apply to it).
const SEQ_DARK: [number, number, number][] = [
  [11, 29, 42],
  [14, 58, 87],
  [15, 91, 133],
  [18, 125, 180],
  [31, 160, 220],
  [56, 189, 248],
  [159, 227, 251],
];
const SEQ_LIGHT: [number, number, number][] = [
  [241, 248, 252],
  [207, 233, 247],
  [157, 211, 240],
  [90, 182, 230],
  [31, 142, 206],
  [11, 100, 163],
  [6, 61, 102],
];

function ramp(stops: [number, number, number][], t: number): string {
  const x = Math.max(0, Math.min(1, t)) * (stops.length - 1);
  const i = Math.min(stops.length - 2, Math.floor(x));
  const f = x - i;
  const c = stops[i].map((v, k) => Math.round(v + (stops[i + 1][k] - v) * f));
  return `rgb(${c[0]},${c[1]},${c[2]})`;
}

/** Magnitude colour, t in 0..1 (0 = smallest). Theme-aware through the `dark` flag. */
export function seqColor(t: number, dark: boolean): string {
  return ramp(dark ? SEQ_DARK : SEQ_LIGHT, t);
}

// Diverging difference: cool = lower (B faster), warm = higher (B slower), neutral grey at zero. Never a hue at 0.
// Pole steps are per mode, validated with scripts/validate_palette.js (dark L band tops out at 0.70, so the dark
// orange is one step deeper than the light one, and the dark blue is lighter than the light blue).
const DIV_NEG_LIGHT = [37, 99, 235]; // #2563eb
const DIV_POS_LIGHT = [234, 88, 12]; // #ea580c
const DIV_NEG_DARK = [59, 130, 246]; // #3b82f6
const DIV_POS_DARK = [234, 88, 12]; // #ea580c
const DIV_MID_DARK = [107, 115, 133];
const DIV_MID_LIGHT = [226, 229, 236];

/** Diverging colour for v in -1..1 (sign = direction, magnitude = size). */
export function divColor(v: number, dark: boolean): string {
  const t = Math.max(-1, Math.min(1, v));
  const mid = dark ? DIV_MID_DARK : DIV_MID_LIGHT;
  const end = t < 0 ? (dark ? DIV_NEG_DARK : DIV_NEG_LIGHT) : dark ? DIV_POS_DARK : DIV_POS_LIGHT;
  const f = Math.abs(t);
  const c = mid.map((m, k) => Math.round(m + (end[k] - m) * f));
  return `rgb(${c[0]},${c[1]},${c[2]})`;
}

/** Whether the document is in dark mode (the app sets data-theme on the root element). */
export function isDarkTheme(): boolean {
  if (typeof document === "undefined") return true;
  const t = document.documentElement.getAttribute("data-theme");
  return t ? t !== "light" : true;
}

/** WebGL2 availability; the 3D views show a text fallback when false. */
export function hasWebGL2(): boolean {
  try {
    const c = document.createElement("canvas");
    return !!c.getContext("webgl2");
  } catch {
    return false;
  }
}
