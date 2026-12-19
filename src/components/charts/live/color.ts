// Colour helpers for the live charts (pure). Inputs are #rrggbb strings, which is what palette.md and the app's CSS
// variables use for the charts. Anything else falls back to mid gray rather than throwing.
const parse = (hex: string): [number, number, number] => {
  const m = /^#?([0-9a-f]{6})$/i.exec(hex.trim());
  if (!m) return [128, 128, 128];
  const n = parseInt(m[1], 16);
  return [(n >> 16) & 255, (n >> 8) & 255, n & 255];
};

/** Linear mix of two colours: t = 0 gives a, t = 1 gives b. */
export function mixHex(a: string, b: string, t: number): string {
  const k = Math.max(0, Math.min(1, t));
  const pa = parse(a);
  const pb = parse(b);
  const c = pa.map((v, i) => Math.round(v + (pb[i] - v) * k));
  return `#${c.map((v) => v.toString(16).padStart(2, "0")).join("")}`;
}

/** rgba() string with the colour at the given opacity (0..1). */
export function withAlpha(hex: string, a: number): string {
  const [r, g, b] = parse(hex);
  return `rgba(${r},${g},${b},${Math.max(0, Math.min(1, a)).toFixed(3)})`;
}

/**
 * A CSS colour as a #rrggbb hex plus its alpha (0..1), so a three.js material can take the colour and the opacity
 * separately (THREE.Color ignores an alpha channel). Accepts #rgb, #rrggbb, rgb() and rgba() (comma or space form,
 * alpha as a number or a percentage, clamped). Any other form falls back to opaque mid gray, as parse() does.
 */
export function cssColor(css: string): { hex: string; alpha: number } {
  const s = css.trim();
  const short = /^#([0-9a-f])([0-9a-f])([0-9a-f])$/i.exec(s);
  if (short) return { hex: `#${short[1]}${short[1]}${short[2]}${short[2]}${short[3]}${short[3]}`.toLowerCase(), alpha: 1 };
  if (/^#[0-9a-f]{6}$/i.test(s)) return { hex: s.toLowerCase(), alpha: 1 };
  const m = /^rgba?\(\s*([\d.]+)[\s,]+([\d.]+)[\s,]+([\d.]+)\s*(?:[,/]\s*([\d.]+%?)\s*)?\)$/i.exec(s);
  if (m) {
    const ch = [m[1], m[2], m[3]].map((v) => Math.max(0, Math.min(255, Math.round(Number(v)))));
    const a = m[4] === undefined ? 1 : m[4].endsWith("%") ? Number.parseFloat(m[4]) / 100 : Number(m[4]);
    const hex = `#${ch.map((v) => v.toString(16).padStart(2, "0")).join("")}`;
    return { hex, alpha: Math.max(0, Math.min(1, a)) };
  }
  return { hex: "#808080", alpha: 1 };
}

/** Pick the ramp step for a 0..1 value (ramp is ordered light to dark). */
export function rampAt(ramp: string[], t: number): string {
  if (ramp.length === 0) return "#808080";
  const i = Math.round(Math.max(0, Math.min(1, t)) * (ramp.length - 1));
  return ramp[i];
}

/** Relative luminance (WCAG), 0..1. Used to choose black or white text on a fill. */
export function luminance(hex: string): number {
  const lin = (v: number) => {
    const c = v / 255;
    return c <= 0.03928 ? c / 12.92 : Math.pow((c + 0.055) / 1.055, 2.4);
  };
  const [r, g, b] = parse(hex);
  return 0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b);
}
