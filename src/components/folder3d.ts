import * as THREE from "three";
import { hierarchy } from "d3-hierarchy";
import type { FNode } from "../types";
import { MAP_HEADER, floorTopLevel, mapTreemap } from "./treemapLayout";

/**
 * Pure helpers and folder geometry for the 3D Map.
 * The pure functions take plain numbers so the node checks can import this file without a browser.
 * Geometry is built lazily (no DOM, no canvas at module load).
 */

/** Most folder labels drawn at once. */
export const LABEL_CAP = 150;

/** Layout canvas scale: pixels per world unit. The 2D Map is laid out in pixels, so the 3D one is too. */
export const TREE_PX = 14;

/** A label's canvas is redrawn at most this often (milliseconds). */
export const LABEL_GAP_MS = 1000;

export interface Rect {
  x0: number;
  y0: number;
  x1: number;
  y1: number;
}

export interface Pt {
  x: number;
  y: number;
  z: number;
}

/** Data moved by a node. A folder's total is the sum of its leaves (same rule as the 2D Map). */
export function weightOf(n: FNode): number {
  if (n.c && n.c.length) {
    let s = 0;
    for (const k of n.c) s += weightOf(k);
    return s;
  }
  return Math.max(0, n.a || 0);
}

/**
 * Lays out a whole folder tree with the 2D Map's treemap (same settings, same This PC floor), on a
 * w x h pixel canvas. Returns each drawn node's rect in canvas pixels, keyed by the node object.
 * Nodes with no data get no rect. A root with no children gets its own rect.
 */
export function layoutTree(root: FNode, w: number, h: number, header = MAP_HEADER): Map<FNode, Rect> {
  const out = new Map<FNode, Rect>();
  if (!(w > 0 && h > 0)) return out;
  const hier = hierarchy<FNode>(root, (d) => (d.c && d.c.length ? d.c : undefined)).sum((d) =>
    d.c && d.c.length ? 0 : Math.max(0, d.a || 0),
  );
  if (root.p === "" && hier.children && hier.children.length > 1) floorTopLevel(hier);
  hier.sort((a, b) => (b.value ?? 0) - (a.value ?? 0));
  const lay = mapTreemap<FNode>(w, h, header)(hier);
  lay.each((d) => {
    if (!(d.value && d.value > 0)) return;
    if (d.depth === 0 && d.children) return;
    if (d.x1 - d.x0 <= 0 || d.y1 - d.y0 <= 0) return;
    out.set(d.data, { x0: d.x0, y0: d.y0, x1: d.x1, y1: d.y1 });
  });
  return out;
}

/**
 * Opacity of a folder's contents: its eased open amount times the fade it sits in (its parent's
 * contents fade). A top-level folder has parentFade 1, so its contents follow its open amount alone.
 */
export function contentOpacity(open: number, parentFade = 1): number {
  return clamp01(open) * clamp01(parentFade);
}

/** Contents are drawn and pickable only while they show at all (a closed folder hides them). */
export function contentsShown(open: number): boolean {
  return open > 0.02;
}

/** An sRGB color, 0 to 255 per channel. */
export type Rgb3 = [number, number, number];

/** The app's two text tokens (light theme --text and dark theme --text): the only label inks. */
export const INK_ON_LIGHT: Rgb3 = [0x14, 0x17, 0x22];
export const INK_ON_DARK: Rgb3 = [0xf8, 0xfa, 0xfc];

/** WCAG relative luminance of an sRGB color. */
export function relLuminance(c: Rgb3): number {
  const lin = (v: number) => {
    const s = v / 255;
    return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * lin(c[0]) + 0.7152 * lin(c[1]) + 0.0722 * lin(c[2]);
}

/** WCAG contrast ratio between two sRGB colors (1 to 21). */
export function contrastRatio(a: Rgb3, b: Rgb3): number {
  const la = relLuminance(a);
  const lb = relLuminance(b);
  return (Math.max(la, lb) + 0.05) / (Math.min(la, lb) + 0.05);
}

/** The label ink (dark on light panels, light on dark) with the higher contrast against the panel, and that ratio. */
export function inkFor(panel: Rgb3): { ink: Rgb3; ratio: number } {
  const dark = contrastRatio(panel, INK_ON_LIGHT);
  const light = contrastRatio(panel, INK_ON_DARK);
  return dark >= light ? { ink: INK_ON_LIGHT, ratio: dark } : { ink: INK_ON_DARK, ratio: light };
}

function clamp01(v: number): number {
  return v < 0 ? 0 : v > 1 ? 1 : v;
}

/** What a label canvas last showed, and when (milliseconds). `text` is null before the first draw. */
export interface LabelDraw {
  text: string | null;
  at: number;
}

/**
 * True when a label should be redrawn now: its wanted text differs from the drawn text, and the first
 * draw is immediate, later ones wait `gapMs` since the last. A blocked change stays due and is
 * drawn by a later call, so stale text cannot stick once rebuilds stop.
 */
export function labelDue(drawn: LabelDraw, want: string, now: number, gapMs = LABEL_GAP_MS): boolean {
  if (want === drawn.text) return false;
  return drawn.text === null || now - drawn.at >= gapMs;
}

/** Shortens `text` with an ellipsis until `measure` says it fits `maxW`. Empty when even the ellipsis does not fit. */
export function fitText(text: string, maxW: number, measure: (s: string) => number): string {
  if (measure(text) <= maxW) return text;
  const ell = "…";
  let lo = 0;
  let hi = text.length;
  while (lo < hi) {
    const mid = Math.ceil((lo + hi) / 2);
    if (measure(text.slice(0, mid) + ell) <= maxW) lo = mid;
    else hi = mid - 1;
  }
  if (lo > 0) return text.slice(0, lo) + ell;
  return measure(ell) <= maxW ? ell : "";
}

/**
 * Fits a number label without ever cutting it. Candidates run from the most detailed to the shortest
 * (for example "410 MB/s", then "410 MB"). The full candidate is tried at every size in `scales` (largest
 * first) before a shorter form is tried at all: the font shrinks before the text loses its unit.
 * Returns an empty text when nothing fits even at the smallest scale: the label is left off, never cut.
 */
export function fitStat(
  candidates: readonly string[],
  maxW: number,
  measureAt: (scale: number) => (s: string) => number,
  scales: readonly number[],
): { text: string; scale: number } {
  for (const c of candidates) {
    if (!c) continue;
    for (const scale of scales) if (measureAt(scale)(c) <= maxW) return { text: c, scale };
  }
  return { text: "", scale: scales.length ? scales[scales.length - 1] : 1 };
}

/** Eased open amount, 0 (closed) to 1 (open). Frame-rate independent exponential approach. */
export function easeOpen(cur: number, target: number, dt: number, rate = 6): number {
  const t = target < 0 ? 0 : target > 1 ? 1 : target;
  const k = 1 - Math.exp(-Math.max(0, dt) * rate);
  const next = cur + (t - cur) * k;
  return Math.abs(t - next) < 0.002 ? t : next;
}

/** Window (milliseconds) a program pad's speed is averaged over. */
export const PAD_RATE_MS = 5000;

/** Bytes a feed batch carried for one program, at the time it arrived (ms since the epoch). */
export interface RateSample {
  t: number;
  b: number;
}

/**
 * Bytes per second over the last `windowMs` before `now`: the samples inside the window, divided by the window length.
 * A sample exactly `windowMs` old is outside it. No samples gives 0.
 */
export function rollingRate(samples: ReadonlyArray<RateSample>, now: number, windowMs = PAD_RATE_MS): number {
  if (!(windowMs > 0)) return 0;
  let sum = 0;
  for (const s of samples) if (s.t > now - windowMs && s.t <= now) sum += s.b;
  return sum / (windowMs / 1000);
}

/** Adds a batch's bytes at `now` and drops samples that are `windowMs` old or more. Returns the new list (oldest first). */
export function pushSample(samples: ReadonlyArray<RateSample>, b: number, now: number, windowMs = PAD_RATE_MS): RateSample[] {
  const kept = samples.filter((x) => now - x.t < windowMs);
  kept.push({ t: now, b });
  return kept;
}

/**
 * Flow ribbon width (world units). A pair with live speed is drawn by that speed (0.08 to 0.5, log scale against the
 * fastest pair); a quiet pair keeps a thin ribbon (0.03 to 0.1) sized by what it moved in the window.
 */
export function ribbonWidth(speed: number, maxSpeed: number, bytes: number, maxBytes: number): number {
  const lg = (x: number, m: number): number => (m > 0 && x > 0 ? Math.min(1, Math.log10(1 + x) / Math.log10(1 + m)) : 0);
  if (speed > 0) return 0.08 + 0.42 * lg(speed, maxSpeed);
  return 0.03 + 0.07 * lg(bytes, maxBytes);
}

/** Indices of the largest `cap` items with a positive size (ties keep the earlier index). */
export function pickLabels(sizes: number[], cap = LABEL_CAP): Set<number> {
  const order = sizes
    .map((_, i) => i)
    .filter((i) => sizes[i] > 0)
    .sort((a, b) => sizes[b] - sizes[a] || a - b);
  return new Set(order.slice(0, Math.max(0, cap)));
}

/** Tab depth as a share of the folder's depth (the tab is on the back edge, inside the tile). */
export const FOLDER_TAB = 0.2;
/** The front cover (lid) stops short of the top: the back cover's tab rises above it. */
export const LID_TOP = 1 - FOLDER_TAB - 0.02;

/**
 * How far an open lid swings on its front fold, in radians: 110 degrees. Past 60 degrees the lid fades (see
 * lidAlpha) and at 110 it is not drawn at all, so an open folder is its back cover, tab and contents.
 */
export const LID_OPEN_RAD = (110 * Math.PI) / 180;

/**
 * The lid's opacity for an open amount (0 closed to 1 open): full up to 60 degrees, fading to nothing at 110.
 * A lid at zero opacity is hidden (no draw call).
 */
export function lidAlpha(open: number): number {
  const o = Math.min(1, Math.max(0, open));
  const t = Math.min(1, Math.max(0, (o * 110 - 60) / 50));
  return 1 - t * t * (3 - 2 * t);
}

/** Upright folders: the largest a closed folder stands (world units), and its share of the tile's short side. */
export const STAND_MAX_H = 4.5;
export const STAND_FILL = 0.8;
/** A standing folder is this many times as wide as it is tall (a letter folder, about 3:4), never a strip. */
export const STAND_ASPECT = 0.8;
/** The back cover's share of the tile width (the rest is the gap to the next folder). */
export const STAND_WIDTH = 0.88;
/** Inset of the back cover from the tile's back edge, as a share of the tile depth. */
export const STAND_BACK = 0.06;

/**
 * Where an upright folder stands on its tile (world units, relative to the tile centre, on the floor).
 * The back cover is a vertical plate of plateW x plateH; its back face is plateZ, and the cover, the paper
 * and the front cover (lid) stack towards the front: lidZ is the lid's back face. Every value stays inside the tile.
 */
export interface Stance {
  plateW: number;
  plateH: number;
  plateZ: number;
  cover: number;
  paper: number;
  lidZ: number;
}

/** Folders inside another folder stand lower: a taller one would hide its neighbours behind it. */
export const STAND_CHILD_FILL = 0.5;

export function folderStance(w: number, d: number, paper: number, fill = STAND_FILL): Stance {
  const plateH = Math.max(0, Math.min(fill * Math.min(w, d), STAND_MAX_H));
  const plateW = Math.max(0, Math.min(STAND_WIDTH * w, STAND_ASPECT * plateH));
  const cover = Math.max(0.04, 0.012 * Math.min(w, d));
  const plateZ = -d / 2 + STAND_BACK * d;
  const lidZ = plateZ + cover + paper;
  return { plateW, plateH, plateZ, cover, paper, lidZ };
}

/**
 * Height of the front stat's label (world units) for a lid of the given short side. The text is 60% of the label
 * height, so the text's em is 40% of the short side at most, and the stat stays a label, not a headline.
 */
export function statFrontHeight(short: number): number {
  return Math.max(0, (0.4 * short) / 0.6);
}

/**
 * Closed thickness of a folder (the papers inside), in world units. It grows with data moved (log scale
 * against the largest sibling) from a thin stack to a capped one, and never exceeds a quarter of the
 * folder's short side (about 2 to 9 percent of it), so a folder reads as a stack of paper and not a brick.
 */
export function folderThickness(size: number, maxSize: number, w: number, d: number): number {
  const short = Math.max(0, Math.min(w, d));
  const norm = maxSize > 0 ? Math.log10(1 + Math.max(0, size)) / Math.log10(1 + maxSize) : 0;
  const t = short * (0.02 + 0.06 * clamp01(norm));
  return Math.min(0.09 * short, t);
}

/** A label box on screen (pixels, centre x/y) with a priority; `front` is false when behind the camera or off screen. */
export interface LabelBox {
  x: number;
  y: number;
  w: number;
  h: number;
  prio: number;
  front: boolean;
  /** A hovered label: shown first and whatever the budget says. */
  force?: boolean;
}

/** Clear space kept between two shown labels (px). */
export const LABEL_GAP_PX = 4;
/** Share of the free band the shown labels may cover (their boxes, summed). */
export const LABEL_COVER_MAX = 0.15;

/**
 * Greedy label placement on screen: a hovered label first, then highest priority. A label is shown only if its box,
 * grown by `gap` on every side, clears every label already shown, and (unless forced) the shown boxes stay within
 * `cover` of `bandArea`. Returns the indices of the labels to show.
 */
export function pickVisibleLabels(
  items: ReadonlyArray<LabelBox>,
  opts: { gap?: number; cover?: number; bandArea?: number } = {},
): Set<number> {
  const gap = opts.gap ?? LABEL_GAP_PX;
  const budget = opts.cover !== undefined && opts.bandArea !== undefined ? opts.cover * opts.bandArea : Infinity;
  const order = items
    .map((_, i) => i)
    .filter((i) => items[i].front)
    .sort((a, b) => (items[b].force ? 1 : 0) - (items[a].force ? 1 : 0) || items[b].prio - items[a].prio || a - b);
  const kept: LabelBox[] = [];
  const out = new Set<number>();
  let used = 0;
  for (const i of order) {
    const b = items[i];
    const clash = kept.some((k) => Math.abs(k.x - b.x) < (k.w + b.w) / 2 + gap && Math.abs(k.y - b.y) < (k.h + b.h) / 2 + gap);
    if (clash) continue;
    if (!b.force && used + b.w * b.h > budget) continue;
    kept.push(b);
    used += b.w * b.h;
    out.add(i);
  }
  return out;
}

/**
 * Triangle strip for a flat ribbon that follows `points`, lying in the floor plane (x,z).
 * `widths[i]` is the full width at point i. Output: 2 vertices per point, 2 triangles per segment.
 */
export function ribbonStrip(points: ReadonlyArray<Pt>, widths: ReadonlyArray<number>): { positions: Float32Array; indices: Uint32Array } {
  const n = points.length;
  if (n < 2) return { positions: new Float32Array(0), indices: new Uint32Array(0) };
  const positions = new Float32Array(n * 6);
  for (let i = 0; i < n; i++) {
    const prev = points[Math.max(0, i - 1)];
    const next = points[Math.min(n - 1, i + 1)];
    const tx = next.x - prev.x;
    const tz = next.z - prev.z;
    const len = Math.hypot(tx, tz) || 1;
    const px = -tz / len;
    const pz = tx / len;
    const half = (widths[i] ?? widths[widths.length - 1] ?? 0) / 2;
    const p = points[i];
    const o = i * 6;
    positions[o] = p.x + px * half;
    positions[o + 1] = p.y;
    positions[o + 2] = p.z + pz * half;
    positions[o + 3] = p.x - px * half;
    positions[o + 4] = p.y;
    positions[o + 5] = p.z - pz * half;
  }
  const indices = new Uint32Array((n - 1) * 6);
  for (let i = 0; i < n - 1; i++) {
    const a = i * 2;
    const b = a + 1;
    const c = a + 2;
    const d = a + 3;
    const o = i * 6;
    indices[o] = a;
    indices[o + 1] = b;
    indices[o + 2] = c;
    indices[o + 3] = b;
    indices[o + 4] = d;
    indices[o + 5] = c;
  }
  return { positions, indices };
}

/** Quadratic arc from a to b with its middle lifted by `lift`, sampled as `n` points. */
export function arcPoints(a: Pt, b: Pt, lift: number, n: number): Pt[] {
  const mx = (a.x + b.x) / 2;
  const mz = (a.z + b.z) / 2;
  const my = Math.max(a.y, b.y) + lift;
  const out: Pt[] = [];
  for (let i = 0; i < n; i++) {
    const t = n === 1 ? 0 : i / (n - 1);
    const u = 1 - t;
    out.push({
      x: u * u * a.x + 2 * u * t * mx + t * t * b.x,
      y: u * u * a.y + 2 * u * t * my + t * t * b.y,
      z: u * u * a.z + 2 * u * t * mz + t * t * b.z,
    });
  }
  return out;
}

// ---------------------------------------------------------------------------
// Geometry (built on first use, shared by every folder)
// ---------------------------------------------------------------------------

export interface FolderParts {
  /**
   * Back cover, upright: unit size in x (-0.5..0.5), y (0..1, the height) and z (0..1, the thickness, towards the
   * front). The tab rises above the body on the left third (y from 1 - FOLDER_TAB to 1).
   */
  cover: THREE.BufferGeometry;
  /**
   * Front cover (lid), upright and hinged on its bottom front edge: the origin is the hinge, y runs up to LID_TOP,
   * z (0..1) is the thickness towards the front. Opening rotates it forward about x.
   */
  lid: THREE.BufferGeometry;
  /** A sheet of paper lying on y=0: unit square, rounded corners, one unit thick. */
  sheet: THREE.BufferGeometry;
  /** Unit box: x -0.5..0.5, y 0..1 (bottom at 0), z 0..1 (thickness towards the front). */
  box: THREE.BufferGeometry;
}

let parts: FolderParts | null = null;

/** Flat extruded shape of unit thickness, lying in the floor plane (shape y becomes -z, the extrusion becomes +y). */
function flatShape(shape: THREE.Shape): THREE.BufferGeometry {
  const geo = new THREE.ExtrudeGeometry(shape, { depth: 1, bevelEnabled: false, steps: 1, curveSegments: 4 });
  geo.rotateX(-Math.PI / 2);
  return geo;
}

/** Upright extruded shape: the shape lies in the xy plane and the extrusion runs from z=0 to z=1 (towards the front). */
function uprightShape(shape: THREE.Shape): THREE.BufferGeometry {
  return new THREE.ExtrudeGeometry(shape, { depth: 1, bevelEnabled: false, steps: 1, curveSegments: 4 });
}

export function folderParts(): FolderParts {
  if (parts) return parts;
  const R = 0.05;
  // Back cover: the body fills 0..(1 - FOLDER_TAB) and the tab rises to 1 on the left third.
  const cover = new THREE.Shape();
  const top = 1 - FOLDER_TAB;
  cover.moveTo(-0.5, 0);
  cover.lineTo(0.5, 0);
  cover.lineTo(0.5, top);
  cover.lineTo(-0.14, top);
  cover.lineTo(-0.14, 1);
  cover.lineTo(-0.5, 1);
  cover.closePath();

  // Lid: inset 0.04 from each side, from the hinge at y=0 up to LID_TOP, with rounded top corners.
  const lid = new THREE.Shape();
  const lx = 0.46;
  lid.moveTo(-lx, 0);
  lid.lineTo(lx, 0);
  lid.lineTo(lx, LID_TOP - R);
  lid.quadraticCurveTo(lx, LID_TOP, lx - R, LID_TOP);
  lid.lineTo(-lx + R, LID_TOP);
  lid.quadraticCurveTo(-lx, LID_TOP, -lx, LID_TOP - R);
  lid.closePath();

  const sheetShape = new THREE.Shape();
  const sr = 0.12;
  sheetShape.moveTo(-0.5 + sr, -0.5);
  sheetShape.lineTo(0.5 - sr, -0.5);
  sheetShape.quadraticCurveTo(0.5, -0.5, 0.5, -0.5 + sr);
  sheetShape.lineTo(0.5, 0.5 - sr);
  sheetShape.quadraticCurveTo(0.5, 0.5, 0.5 - sr, 0.5);
  sheetShape.lineTo(-0.5 + sr, 0.5);
  sheetShape.quadraticCurveTo(-0.5, 0.5, -0.5, 0.5 - sr);
  sheetShape.lineTo(-0.5, -0.5 + sr);
  sheetShape.quadraticCurveTo(-0.5, -0.5, -0.5 + sr, -0.5);
  sheetShape.closePath();

  const box = new THREE.BoxGeometry(1, 1, 1);
  box.translate(0, 0.5, 0.5);

  parts = { cover: uprightShape(cover), lid: uprightShape(lid), sheet: flatShape(sheetShape), box };
  return parts;
}

/**
 * Where a folder's contents stand, in world units from the tile centre (along depth): in front of the back cover and
 * the papers, short of the tile's front edge. A child's share of its parent's depth is laid out inside this range, so
 * no child stands behind the parent's upright cover (where the cover would hide it).
 */
export function contentsRange(st: Stance, d: number): { from: number; to: number } {
  const from = st.lidZ + st.cover;
  const to = d / 2 - 0.02 * d;
  return { from: Math.min(from, to), to };
}

/**
 * Maps a child's span (fractions 0..1 of its parent's depth, from the back edge) into the contents range.
 * Returns the child's centre and depth in world units, relative to the tile centre.
 */
export function mapContentsDepth(f0: number, f1: number, range: { from: number; to: number }): { centre: number; depth: number } {
  const span = range.to - range.from;
  const z0 = range.from + clamp01(f0) * span;
  const z1 = range.from + clamp01(f1) * span;
  return { centre: (z0 + z1) / 2, depth: Math.max(0, z1 - z0) };
}

/**
 * Camera scale for the home view: 1 when the footprints (with their margin) fit the base view, otherwise the larger of
 * the two overrun ratios, so the camera backs off until nothing clips.
 */
export function homeScale(extentX: number, extentZ: number, baseX: number, baseZ: number): number {
  const kx = baseX > 0 ? extentX / baseX : 1;
  const kz = baseZ > 0 ? extentZ / baseZ : 1;
  return Math.max(1, kx, kz);
}

// ---------------------------------------------------------------------------
// Instancing: which instances are drawn, and which bucket each one sits in
// ---------------------------------------------------------------------------

/** One instance's state for a frame: whether it is drawn at all, and whether its opacity has ever dropped below 1. */
export interface InstanceState {
  visible: boolean;
  /** Faded now (its opacity is below 1): drawn in the transparent bucket. */
  sticky: boolean;
  /** The instance's opacity (0 to 1); an instance at 0 is not drawn. Defaults to 1. */
  fade?: number;
}

/**
 * Splits the drawn instances into two buckets, each in instance order: opaque (at full opacity) and faded (below full
 * opacity now). The faded bucket is the transparent one, as a material the fade made transparent
 * is in the baseline. Hidden instances, and those at fade 0, are in neither. Bucket slot k holds the instance at index bucket[k].
 */
export function planBuckets(states: ReadonlyArray<InstanceState>): { opaque: number[]; faded: number[] } {
  const opaque: number[] = [];
  const faded: number[] = [];
  for (let i = 0; i < states.length; i++) {
    const s = states[i];
    if (!s.visible || (s.fade ?? 1) <= 0) continue;
    if (s.sticky) faded.push(i);
    else opaque.push(i);
  }
  return { opaque, faded };
}

/**
 * The owner of a picked instance. `owners` maps each InstancedMesh to its slot → owner list; the hit's instanceId is the
 * slot. Undefined when the hit is not an instance, or the mesh has no owner list.
 */
export function ownerOf<T>(hit: { object: object; instanceId?: number }, owners: ReadonlyMap<object, readonly T[]>): T | undefined {
  if (hit.instanceId === undefined) return undefined;
  return owners.get(hit.object)?.[hit.instanceId];
}

/** What a folder or file is activated as: a file opens, a folder goes in. The 2D map's Enter and double-click use this too. */
export function activateKind(node: { f: boolean }): "open" | "enter" {
  return node.f ? "open" : "enter";
}

/** What a double-click on the 3D map does. A miss (floor) or the folder being viewed goes up; a program pad does nothing. */
export type DoubleClickAction = { kind: "up" } | { kind: "none" } | { kind: "open"; path: string } | { kind: "enter"; path: string };

/** The double-click mapping: the target the pick found, and the folder being viewed (focus). */
export function doubleClickAction(
  target: { rec: { node: { p: string; f: boolean } } } | { pad: string } | null,
  focus: string,
): DoubleClickAction {
  if (!target) return { kind: "up" };
  if ("pad" in target) return { kind: "none" };
  const n = target.rec.node;
  if (n.p === focus) return { kind: "up" };
  return { kind: activateKind(n), path: n.p };
}

/**
 * The smallest scale in [lo, hi] for which `fits` holds, found by bisection. `fits` must hold at hi (if it does not, hi is
 * returned), and a scale that already fits at lo is returned as lo. Assumes a larger scale (a camera further back) fits
 * whenever a smaller one does.
 */
export function smallestFittingScale(fits: (k: number) => boolean, lo: number, hi: number, iters = 24): number {
  if (fits(lo)) return lo;
  if (!fits(hi)) return hi;
  let a = lo;
  let b = hi;
  for (let i = 0; i < iters; i++) {
    const mid = (a + b) / 2;
    if (fits(mid)) b = mid;
    else a = mid;
  }
  return b;
}
