// Pure math behind Plot3D.tsx (no three.js, no DOM), so node tests can cover it without WebGL: axis scaling (linear and
// log), tick generation, data -> scene coordinates, and the nearest-point pick in projected (screen) space.
//
// Rules, all covered by scripts/checks/charts.test.mjs:
// - A log axis cannot draw zero or a negative value: `frac` returns NaN for it and `autoRange` ignores it, so such a
//   point is dropped from the drawing (never clamped to the axis edge, which would show a wrong number).
// - A range with no width (every value equal) is widened so the value sits in the middle: +-|v| (or +-1 for 0) on a
//   linear axis, a factor of 10 each way on a log axis.
// - A log axis with a lower bound <= 0 takes max / 1000 as its lower bound.

export interface Scale {
  log: boolean;
  min: number;
  max: number;
  /** Position of `v` along the axis: 0 at min, 1 at max (values outside the range land outside 0..1). NaN when `v` cannot be drawn (not finite, or <= 0 on a log axis). */
  frac(v: number): number;
}

const finite = (v: number) => typeof v === "number" && Number.isFinite(v);

export function makeScale(min: number, max: number, log: boolean): Scale {
  let lo = min;
  let hi = max;
  if (!finite(lo) || !finite(hi)) {
    lo = log ? 1 : 0;
    hi = log ? 10 : 1;
  }
  if (lo > hi) [lo, hi] = [hi, lo];
  if (log) {
    if (hi <= 0) {
      lo = 1;
      hi = 10;
    } else if (lo <= 0) lo = hi / 1000;
    if (hi <= lo) {
      const c = lo;
      lo = c / 10;
      hi = c * 10;
    }
  } else if (hi <= lo) {
    const pad = Math.abs(lo) || 1;
    const c = lo;
    lo = c - pad;
    hi = c + pad;
  }
  const a = log ? Math.log10(lo) : lo;
  const span = (log ? Math.log10(hi) : hi) - a;
  return {
    log,
    min: lo,
    max: hi,
    frac(v: number) {
      if (!finite(v) || (log && v <= 0)) return NaN;
      return ((log ? Math.log10(v) : v) - a) / span;
    },
  };
}

/** 1, 2, 5 times a power of ten that is >= x (used for linear tick steps). */
function niceStep(x: number): number {
  if (!(x > 0)) return 1;
  const p = Math.pow(10, Math.floor(Math.log10(x)));
  const m = x / p;
  return (m <= 1 ? 1 : m <= 2 ? 2 : m <= 5 ? 5 : 10) * p;
}

/** Round a linear tick to the step's own decimals so 0.1 + 0.2 never shows as 0.30000000000000004. */
function tidy(v: number, step: number): number {
  const d = Math.max(0, 1 - Math.floor(Math.log10(step)));
  return Number(v.toFixed(Math.min(d, 12)));
}

/**
 * The axis range for a set of values: the finite ones (and, on a log axis, the positive ones; zeros and negatives are
 * ignored), widened outward to tick marks (decades on a log axis, a 1-2-5 step on a linear one). `includeZero` pins a
 * linear axis's lower end to 0 when every value is positive (shares, counts).
 */
export function autoRange(values: number[], log: boolean, includeZero = false): { min: number; max: number } {
  const v = values.filter((x) => finite(x) && (!log || x > 0));
  if (!v.length) return log ? { min: 1, max: 10 } : { min: 0, max: 1 };
  let lo = Math.min(...v);
  const hi = Math.max(...v);
  if (log) {
    let a = Math.floor(Math.log10(lo) + 1e-9);
    // (a and b are exponents)
    let b = Math.ceil(Math.log10(hi) - 1e-9);
    if (b <= a) {
      // the value is an exact power of ten (or everything is equal to one): one decade each way
      a -= 1;
      b += 1;
    }
    return { min: Math.pow(10, a), max: Math.pow(10, b) };
  }
  if (includeZero && lo > 0) lo = 0;
  if (hi === lo) {
    const pad = Math.abs(lo) || 1;
    return { min: lo - pad, max: lo + pad };
  }
  const step = niceStep((hi - lo) / 5);
  return { min: tidy(Math.floor(lo / step + 1e-9) * step, step), max: tidy(Math.ceil(hi / step - 1e-9) * step, step) };
}

/**
 * Tick values inside the scale. Log axes: powers of 10 (every k-th one when there are more than 8 decades); a range
 * under two decades adds the 2 and 5 steps so the axis still has marks. Linear axes: a 1-2-5 step giving about
 * `target` ticks.
 */
export function ticks(scale: Scale, target = 5): number[] {
  const { min, max, log } = scale;
  if (log) {
    const a = Math.ceil(Math.log10(min) - 1e-9);
    const b = Math.floor(Math.log10(max) + 1e-9);
    const out: number[] = [];
    if (b - a + 1 >= 2) {
      const k = Math.max(1, Math.ceil((b - a + 1) / 8));
      for (let e = a; e <= b; e += k) out.push(Math.pow(10, e));
      return out;
    }
    for (let e = Math.floor(Math.log10(min)) - 1; e <= Math.ceil(Math.log10(max)) + 1; e++) {
      for (const m of [1, 2, 5]) {
        const t = m * Math.pow(10, e);
        if (t >= min * (1 - 1e-9) && t <= max * (1 + 1e-9)) out.push(t);
      }
    }
    return out.length >= 2 ? out : [min, max];
  }
  const step = niceStep((max - min) / Math.max(1, target));
  const out: number[] = [];
  for (let i = Math.ceil(min / step - 1e-9); i * step <= max + step * 1e-9; i++) out.push(tidy(i * step, step));
  return out;
}

/** Scene coordinate along an axis of length `size`, centred on 0 (NaN stays NaN). */
export const sceneCoord = (frac: number, size: number): number => (frac - 0.5) * size;

/** A short tick label: 1.5K, 20M, 0.25. */
export function formatNumber(v: number): string {
  if (!finite(v)) return "";
  const a = Math.abs(v);
  const t = (n: number) => String(Number(n.toPrecision(3)));
  if (a >= 1e9) return t(v / 1e9) + "G";
  if (a >= 1e6) return t(v / 1e6) + "M";
  if (a >= 1e3) return t(v / 1e3) + "K";
  if (a === 0) return "0";
  if (a < 1) return t(v);
  return t(v);
}

/** Index of the point nearest to (mx, my) within `maxPx` pixels, or -1. Points with a NaN coordinate are skipped. */
export function nearestIndex(pts: { sx: number; sy: number }[], mx: number, my: number, maxPx: number): number {
  let best = -1;
  let bd = maxPx * maxPx;
  for (let i = 0; i < pts.length; i++) {
    const dx = pts[i].sx - mx;
    const dy = pts[i].sy - my;
    const d = dx * dx + dy * dy;
    if (d <= bd) {
      bd = d;
      best = i;
    }
  }
  return best;
}

/** One thing the fit must keep on screen: its offset from the panel centre in px, and its half width / height in px (0 for a bare point). */
export interface FitItem {
  dx: number;
  dy: number;
  hw: number;
  hh: number;
}

/**
 * The factor to multiply the camera zoom by so every item fits in a w x h panel with `margin` to spare (0.12 = 12%).
 * Zoom scales every offset from the centre in proportion and leaves the item sizes alone, so the limit is exact:
 * each item needs |d| * k + half size <= (panel half size) / (1 + margin). Returns 1 when nothing constrains it.
 */
export function fitFactor(items: FitItem[], w: number, h: number, margin = 0.12): number {
  const hw = w / 2 / (1 + margin);
  const hh = h / 2 / (1 + margin);
  let k = Infinity;
  for (const it of items) {
    if (![it.dx, it.dy, it.hw, it.hh].every(Number.isFinite)) continue;
    if (Math.abs(it.dx) > 1e-9) k = Math.min(k, (hw - it.hw) / Math.abs(it.dx));
    if (Math.abs(it.dy) > 1e-9) k = Math.min(k, (hh - it.hh) / Math.abs(it.dy));
  }
  if (!Number.isFinite(k)) return 1;
  return Math.max(k, 1e-3);
}
