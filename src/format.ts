export function fmtBytes(b: number): string {
  if (!isFinite(b) || b <= 0) return "0 B";
  const u = ["B", "KB", "MB", "GB", "TB", "PB"];
  let i = 0;
  while (b >= 1000 && i < u.length - 1) {
    b /= 1000;
    i++;
  }
  return `${b >= 100 || i === 0 ? b.toFixed(0) : b.toFixed(1)} ${u[i]}`;
}

export function fmtBinBytes(b: number): string {
  if (!isFinite(b) || b <= 0) return "0 B";
  const u = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
  let i = 0;
  while (b >= 1024 && i < u.length - 1) {
    b /= 1024;
    i++;
  }
  return `${b >= 100 || i === 0 ? b.toFixed(0) : b.toFixed(1)} ${u[i]}`;
}

export function fmtRate(b: number): string {
  return `${fmtBytes(b)}/s`;
}

export type TempUnit = "C" | "F";

const TEMP_UNIT_KEY = "mapio.tempUnit";
let currentTempUnit: TempUnit = (() => {
  try {
    return typeof localStorage !== "undefined" && localStorage.getItem(TEMP_UNIT_KEY) === "F" ? "F" : "C";
  } catch {
    return "C";
  }
})();
const tempUnitListeners = new Set<() => void>();

export function getTempUnit(): TempUnit {
  return currentTempUnit;
}

export function setTempUnit(unit: TempUnit): void {
  if (currentTempUnit === unit) return;
  currentTempUnit = unit;
  try {
    if (typeof localStorage !== "undefined") localStorage.setItem(TEMP_UNIT_KEY, unit);
  } catch {
    /* storage unavailable */
  }
  for (const fn of tempUnitListeners) fn();
}

export function subscribeTempUnit(fn: () => void): () => void {
  tempUnitListeners.add(fn);
  return () => {
    tempUnitListeners.delete(fn);
  };
}

export function convertTemp(tempC: number, unit: TempUnit = currentTempUnit): number {
  return unit === "F" ? (tempC * 9) / 5 + 32 : tempC;
}

export function fmtTemp(tempC: number, unit: TempUnit = currentTempUnit): string {
  if (!Number.isFinite(tempC)) return "–";
  const converted = convertTemp(tempC, unit);
  const rounded = Number(converted.toFixed(2)) || 0;
  return `${rounded}°${unit}`;
}

export function fmtCount(n: number): string {
  if (n >= 1e9) return (n / 1e9).toFixed(1) + "B";
  if (n >= 1e6) return (n / 1e6).toFixed(1) + "M";
  if (n >= 1e4) return (n / 1e3).toFixed(0) + "K";
  if (n >= 1e3) return (n / 1e3).toFixed(1) + "K";
  return Math.round(n).toString();
}

export function fmtTime(ms: number): string {
  if (!ms) return "never";
  const d = new Date(ms);
  return d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit", hour12: false });
}

export function fmtAgo(ms: number, now = Date.now()): string {
  if (!ms) return "never";
  const s = Math.max(0, (now - ms) / 1000);
  if (s < 2) return "just now";
  if (s < 60) return `${Math.round(s)} s ago`;
  if (s < 3600) return `${Math.round(s / 60)} min ago`;
  return `${(s / 3600).toFixed(1)} h ago`;
}

export function baseName(p: string): string {
  const i = p.startsWith("/") ? p.lastIndexOf("/") : p.lastIndexOf("\\");
  return i >= 0 ? p.slice(i + 1) : p;
}

export function parentPath(p: string): string {
  const linux = p.startsWith("/");
  const i = p.lastIndexOf(linux ? "/" : "\\");
  return linux && i === 0 ? "/" : i >= 0 ? p.slice(0, i) : "";
}

export function isAbsolutePath(p: string): boolean {
  return p.startsWith("/") || /^\\\\[^\\]+\\[^\\]+/.test(p) || /^[A-Za-z]:(?:\\|$)/.test(p);
}

export function isOpenable(p: string): boolean {
  return !!p && !p.startsWith("Unresolved") && !p.endsWith("…") && !/^HarddiskVolume/i.test(p);
}

// ---------- heat color ----------

export type RGB = [number, number, number];

export interface Palette {
  read: RGB;
  mix: RGB;
  write: RGB;
  idle: RGB;
  idleAlpha: number;
  edge: RGB;
  edgeAlpha: number;
  text: RGB;
  textDim: RGB;
  accent: RGB;
  additive: boolean;
}

export const DARK: Palette = {
  read: [34, 211, 238],
  mix: [140, 178, 210],
  write: [251, 176, 36],
  idle: [120, 140, 180],
  idleAlpha: 0.07,
  edge: [148, 163, 184],
  edgeAlpha: 0.28,
  text: [241, 243, 248],
  textDim: [165, 176, 198],
  accent: [116, 167, 255],
  additive: true,
};

export const LIGHT: Palette = {
  read: [8, 145, 178],
  mix: [71, 85, 105],
  write: [217, 119, 6],
  idle: [70, 85, 120],
  idleAlpha: 0.07,
  edge: [71, 85, 105],
  edgeAlpha: 0.24,
  text: [18, 22, 34],
  textDim: [55, 65, 88],
  accent: [40, 95, 199],
  additive: false,
};

const lerp = (a: number, b: number, t: number) => a + (b - a) * t;
export function mixRGB(a: RGB, b: RGB, t: number): RGB {
  return [lerp(a[0], b[0], t), lerp(a[1], b[1], t), lerp(a[2], b[2], t)];
}

/** 0 at 1 KB/s, 1 at 1 GB/s (log scale). */
export function heatLevel(rate: number): number {
  if (rate <= 0) return 0;
  return Math.max(0, Math.min(1, (Math.log10(rate) - 3) / 6));
}

export type ColorMode = "speed" | "rw";
let colorMode: ColorMode = "speed";
export function setColorMode(m: ColorMode) {
  colorMode = m;
}
export function getColorMode(): ColorMode {
  return colorMode;
}

// Slow to fast: deep blue, cyan, green, yellow, orange, red.
const RAMP_DARK: [number, RGB][] = [
  [0, [37, 99, 235]],
  [0.22, [6, 182, 212]],
  [0.45, [34, 197, 94]],
  [0.65, [250, 204, 21]],
  [0.82, [249, 115, 22]],
  [1, [239, 68, 68]],
];
const RAMP_LIGHT: [number, RGB][] = [
  [0, [29, 78, 216]],
  [0.22, [8, 145, 178]],
  [0.45, [22, 163, 74]],
  [0.65, [202, 138, 4]],
  [0.82, [234, 88, 12]],
  [1, [220, 38, 38]],
];
export function speedColor(pal: Palette, lvl: number): RGB {
  const ramp = pal.additive ? RAMP_DARK : RAMP_LIGHT;
  const t = Math.max(0, Math.min(1, lvl));
  for (let i = 1; i < ramp.length; i++) {
    if (t <= ramp[i][0]) {
      const [a, ca] = ramp[i - 1];
      const [b, cb] = ramp[i];
      return mixRGB(ca, cb, (t - a) / (b - a));
    }
  }
  return ramp[ramp.length - 1][1];
}

// Auto range: red = fastest item on screen, blue = 10,000x slower.
let speedMax = 1e6;
const SPAN_DECADES = 4;
export function setSpeedMax(v: number) {
  // Rise at once, fall slowly so colours don't flicker.
  speedMax = Math.max(64 * 1024, v, speedMax * 0.985);
}
export function getSpeedRange(): [number, number] {
  return [speedMax / Math.pow(10, SPAN_DECADES), speedMax];
}
export function speedLevel(rate: number): number {
  if (rate <= 0) return 0;
  return Math.max(0, Math.min(1, (Math.log10(rate) - Math.log10(speedMax) + SPAN_DECADES) / SPAN_DECADES));
}

/** Tile colour from its current rate (bytes/s): speed ramp (default) or read/write mix. */
export function heatColor(pal: Palette, writeFrac: number, rate: number): RGB {
  return colorMode === "speed" ? speedColor(pal, speedLevel(rate)) : heatHue(pal, writeFrac);
}

/** Inverse of heatLevel: level 0..1 back to bytes/s. */
export function levelRate(lvl: number): number {
  return lvl <= 0 ? 0 : Math.pow(10, 3 + lvl * 6);
}

/** Hue for a read/write mix: 0 = all reads (cyan), 1 = all writes (amber). */
export function heatHue(pal: Palette, writeFrac: number): RGB {
  return writeFrac < 0.5 ? mixRGB(pal.read, pal.mix, writeFrac * 2) : mixRGB(pal.mix, pal.write, (writeFrac - 0.5) * 2);
}

export function rgbNum(c: RGB): number {
  return ((Math.round(c[0]) & 255) << 16) | ((Math.round(c[1]) & 255) << 8) | (Math.round(c[2]) & 255);
}

export function rgbCss(c: RGB, a = 1): string {
  return `rgba(${Math.round(c[0])},${Math.round(c[1])},${Math.round(c[2])},${a})`;
}
