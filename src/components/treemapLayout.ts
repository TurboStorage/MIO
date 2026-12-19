import { treemap, treemapSquarify, type HierarchyNode } from "d3-hierarchy";

/**
 * The 2D Map's treemap settings, in one place. MapView and the 3D Map both lay out with these,
 * so the same data gives the same tiles in both views. Pure: no DOM, so node checks can load it.
 */

/** Header strip reserved at the top of a top-level tile (its label row on the 2D Map). */
export const MAP_HEADER = 20;
/** Gap between siblings, and the outer margin of the whole layout (pixels). */
export const MAP_PAD = 4;
/** Target aspect ratio of squarified tiles. */
export const MAP_RATIO = 1.25;

/** A treemap builder with the 2D Map's settings; the caller gives the pixel size and the root. */
export function mapTreemap<T>(w: number, h: number, header = MAP_HEADER) {
  return treemap<T>()
    .size([w, h])
    .tile(treemapSquarify.ratio(MAP_RATIO))
    .paddingInner(MAP_PAD)
    .paddingOuter(MAP_PAD)
    .paddingTop((d) => (d.depth === 1 && d.children ? header : MAP_PAD))
    .round(true);
}

/**
 * This PC keeps a readable share for every drive, even a quiet one. Values below `f` of the total
 * are lifted to a floor; repeated 3 times. Returns new values; the input is not changed.
 */
export function floorShares(values: number[], f = 0.15): number[] {
  const out = values.map((v) => Math.max(0, v));
  if (out.length < 2) return out;
  const fr = Math.min(f, 0.8 / out.length);
  for (let pass = 0; pass < 3; pass++) {
    const total = out.reduce((a, b) => a + b, 0);
    if (total <= 0) break;
    const small: number[] = [];
    out.forEach((v, i) => {
      if (v < fr * total * 0.999) small.push(i);
    });
    if (!small.length) break;
    const big = out.reduce((a, v, i) => (small.includes(i) ? a : a + v), 0);
    const floor = big > 0 ? (fr * big) / (1 - fr * small.length) : 1;
    for (const i of small) out[i] = floor;
  }
  return out;
}

/**
 * Applies the This PC floor to a hierarchy's top level, in place: each top-level subtree is scaled
 * so its total is its floored share. Callers check that this is the drive list (root path "").
 */
export function floorTopLevel<T>(h: HierarchyNode<T>): void {
  const kids = h.children;
  if (!kids || kids.length < 2) return;
  const before = kids.map((k) => k.value ?? 0);
  const floored = floorShares(before, Math.min(0.15, 0.8 / kids.length));
  // d3 types the value as read-only; the floor is the one place that rewrites it (same as MapView did).
  const setValue = (n: HierarchyNode<T>, v: number) => ((n as { value: number }).value = v);
  kids.forEach((k, i) => {
    const v = before[i];
    if (v > 0) k.each((n) => setValue(n, (n.value ?? 0) * (floored[i] / v)));
    else setValue(k, floored[i]);
  });
  setValue(h, kids.reduce((a, k) => a + (k.value ?? 0), 0));
}
