import { useEffect, useRef, useState } from "react";
import * as THREE from "three";
import { OrbitControls } from "three/examples/jsm/controls/OrbitControls.js";
import { CSS2DObject, CSS2DRenderer } from "three/examples/jsm/renderers/CSS2DRenderer.js";
import type { DiskFrame, FeedEv, FNode } from "../types";
import { DARK, LIGHT, fmtBytes, fmtRate, heatColor, speedLevel, type RGB } from "../format";
import {
  LABEL_CAP,
  TREE_PX,
  inkFor,
  arcPoints,
  contentOpacity,
  contentsShown,
  easeOpen,
  fitStat,
  FOLDER_TAB,
  LID_OPEN_RAD,
  lidAlpha,
  folderParts,
  folderStance,
  STAND_FILL,
  STAND_CHILD_FILL,
  contentsRange,
  mapContentsDepth,
  LID_TOP,
  doubleClickAction,
  ownerOf,
  planBuckets,
  statFrontHeight,
  folderThickness,
  homeScale,
  labelDue,
  layoutTree,
  pickLabels,
  pushSample,
  ribbonWidth,
  rollingRate,
  type RateSample,
  pickVisibleLabels,
  LABEL_COVER_MAX,
  ribbonStrip,
  weightOf,
  type LabelDraw,
  type Pt,
  type Rect,
  type Rgb3,
  smallestFittingScale,
} from "./folder3d";
import { MAP_PAD } from "./treemapLayout";
import { isUnresolvedPath, isUnresolvedProgram, MUTED_HEX, programLabel, UNRESOLVED_ROOT, unresolvedNodeLabel } from "./charts/viz/flow/shared";

/**
 * 3D Map: the 2D Map's treemap rendered as real 3D folders on a plain floor.
 * - Each folder is a closed folder lying on its 2D Map tile (same layout): a back cover with its tab, a paper stack
 *   between the covers, and a lid hinged on the front edge. Hover it or fly close and the lid lifts, showing its contents.
 * - Program pads sit along the back edge. Reads (cyan) flow folder to program, writes (amber) program to folder.
 * - No stars, dust or void: the floor, background and fog share the app's panel colour.
 */
export type Mode3D = "map3d";

export interface ThreeProps {
  mode: Mode3D;
  theme: "dark" | "light";
  reducedMotion: boolean;
  focus: string;
  selected: string | null;
  /** Path of the accessible tile with keyboard focus; its folder's name pill is shown, as on hover. */
  focusPath?: string | null;
  subscribe: (cb: (root: FNode | null) => void) => () => void;
  subscribeFeed: (cb: (evs: FeedEv[]) => void) => () => void;
  onProc: (name: string) => void;
  onHover: (n: FNode | null, x: number, y: number) => void;
  onSelect: (n: FNode | null) => void;
  onActivate: (n: FNode) => void;
  onOpen: (n: FNode) => void;
  onContext: (n: FNode, x: number, y: number) => void;
  onEmptyContext: (x: number, y: number) => void;
  onUp: () => void;
  onTiles: (tiles: FNode[]) => void;
  disks?: DiskFrame[];
  /** The one key for the view (App's speed key is hidden on the 3D Map): what size and colour mean, and the speed ramp. */
  keyInfo: MapKeyInfo;
}

/** The key's text and ramp, from the App's scope and colour mode. */
export interface MapKeyInfo {
  sizeText: string;
  colorMode: "speed" | "rw";
  range: [number, number];
}

type HeightMetric = "io" | "wear" | "flat";
type CameraPreset = "spatial" | "top";

interface ProgAgg {
  name: string;
  r: number;
  w: number;
  lastMs: number;
  targets: Map<string, { r: number; w: number; samples: RateSample[] }>;
  /** Bytes per feed batch, newest last, kept for PAD_RATE_MS: the pad's speed is their sum over that window. */
  samples: RateSample[];
}

/** A label's place in its parent frame: centre x/y/z and the plane size (world units). */
interface LabelSpot {
  x: number;
  y: number;
  z: number;
  w: number;
  h: number;
}

/** A material whose opacity the contents fade sets. */
type FadeMat = THREE.MeshStandardMaterial | THREE.MeshBasicMaterial;

/**
 * One drawn part of a folder (back cover, lid, paper stack) or one sheet, as an instance of its part's InstancedMesh.
 * Its state is set each frame: whether it is drawn, its fade (opacity) and, for a lid, its open amount.
 */
interface Inst {
  rec: Rec;
  role: "back" | "lid" | "paper" | "sheet";
  /** The rest matrix. A lid has none: its matrix is its hinge pose, composed whenever it is written. */
  m: THREE.Matrix4 | null;
  hinge: THREE.Vector3 | null;
  scale: THREE.Vector3 | null;
  color: THREE.Color;
  emis: THREE.Color;
  visible: boolean;
  fade: number;
  /** Set once the fade has been below 1: from then on the instance sits in the faded (transparent) bucket. */
  sticky: boolean;
  open: number;
  /** What the buckets were last written with, so a frame with no change writes nothing. */
  seen: { visible: boolean; sticky: boolean; open: number; fade: number };
}

/** One InstancedMesh holding a part's visible instances in slots 0..count-1. owners[slot] is the instance's rec. */
interface Bucket {
  mesh: THREE.InstancedMesh;
  fade: THREE.InstancedBufferAttribute;
  emis: THREE.InstancedBufferAttribute;
  owners: Rec[];
}

/** A part's instances, split into the opaque and the faded bucket (see planBuckets). */
interface Part {
  insts: Inst[];
  buckets: [Bucket, Bucket];
}

/** One drawn folder or sheet. Folders open and close; sheets are files standing in a folder. */
interface Rec {
  key: string;
  node: FNode;
  depth: number;
  isFile: boolean;
  /** Key of the folder that opens when this object is hovered or picked (own key for folders, parent for sheets). */
  owner: string;
  /** Key of the folder whose contents hold this object (null at the top level). */
  fadeParent: string | null;
  /** Label materials that follow the contents fade (the tab's name). */
  fadeMats: FadeMat[];
  /** The drawn parts of this folder or sheet (instances). */
  insts: Inst[];
  pivot: THREE.Group | null;
  contents: THREE.Group | null;
  /** Unscaled group that copies the back panel's position and tilt, so the tab label tilts with it. */
  tabAnchor: THREE.Group | null;
  tabSpot: LabelSpot | null;
  frontSpot: LabelSpot | null;
  /** The front stat's label material: it fades with the lid, not with the contents. */
  lidMats: FadeMat[];
  /** The stat line on the DOM name pill: shown while the folder is open. */
  statLine: HTMLElement | null;
  hb: number;
  size: number;
  /** A point on the back cover's front where the body shows (folders only): the probe picks it. */
  body: THREE.Vector3 | null;
  /** A point inside the tab (folders only): the probe checks the tab can be picked. */
  tabPt: THREE.Vector3 | null;
  /** The back cover's four corners at the floor and at the top (folders only): what the home view centres on. */
  extent: THREE.Vector3[];
  /** World position of the tab top, or the sheet top: where data dots and ribbons attach. */
  top: THREE.Vector3;
  /** Panel colors the labels are inked against (sRGB, the palette color the panel is painted with). */
  frontPanel?: Rgb3;
}

/** One canvas-texture label face: the front panel's stat (total or speed). Tab names are DOM pills (see the rebuild). */
interface LabelFace {
  canvas: HTMLCanvasElement;
  tex: THREE.CanvasTexture;
  mat: THREE.MeshBasicMaterial;
  mesh: THREE.Mesh;
  /** Text and ink the label shows now (set on each rebuild). `sig` identifies both: the canvas redraws when it changes. */
  text: string;
  /** Shorter forms of a number, tried in turn when the full text does not fit (front faces only). */
  alts: string[];
  ink: Rgb3;
  sig: string;
  drawn: LabelDraw;
}

interface FolderLabel {
  front: LabelFace;
}

/** Label canvas at 2x: the front panel is 128 x 40 units of layout. */
const FRONT_CANVAS = { w: 256, h: 80 };

interface Dot {
  curve: THREE.QuadraticBezierCurve3;
  t: number;
  speed: number;
  write: boolean;
  col: RGB;
}

const BOARD_W = 72;
const BOARD_D = 52;
/** Layout canvas in pixels: the board at TREE_PX pixels per unit, so the 3D tiles use the 2D Map's settings. */
const LAYOUT_W = BOARD_W * TREE_PX;
const LAYOUT_D = BOARD_D * TREE_PX;
const PAD_Z = -BOARD_D / 2 - 5;
const PAD_Y = 0.35;
const MAX_TOP = 96;
const MAX_PROGS = 12;
const CHILD_CAP = 14;
const MAX_DEPTH = 3;
const MAX_DOTS = 180;
const OPEN_RANGE = 24;
/** Inset of the paper stack from the cover edges, as a share of the tile. */
const PAPER_INSET = 0.08;
/** How far an open folder's front panel falls forward (radians, about 32 degrees). */
const CAM_HOME = new THREE.Vector3(26, 92, 44);
const TGT_HOME = new THREE.Vector3(0, 0, 4);
/** The home camera at a scale: backs off from the target so the footprints (open lids included) fit. */
function homeCam(k: number): THREE.Vector3 {
  return TGT_HOME.clone().add(CAM_HOME.clone().sub(TGT_HOME).multiplyScalar(k));
}
/**
 * Projects the footprint corners through the home camera and backs it off until all of them sit inside the
 * stage (NDC, with a 6% margin per side). The linear scale in homeScale ignores perspective, so this is the check.
 */
function fitHomeK(liveCam: THREE.PerspectiveCamera, halfX: number, halfZ: number, start: number): number {
  const cam = liveCam.clone();
  const corners = [
    [-halfX, 0, -halfZ], [halfX, 0, -halfZ], [-halfX, 0, halfZ], [halfX, 0, halfZ],
    [-halfX, 0.5, -halfZ], [halfX, 0.5, -halfZ], [-halfX, 0.5, halfZ], [halfX, 0.5, halfZ],
  ];
  const fits = (k: number): boolean => {
    cam.position.copy(homeCam(k));
    cam.lookAt(TGT_HOME);
    cam.updateMatrixWorld();
    return corners.every(([x, y, z]) => {
      const p = new THREE.Vector3(x, y, z).project(cam);
      return Math.abs(p.x) <= 0.94 && Math.abs(p.y) <= 0.94;
    });
  };
  // Grow until everything fits, then bisect down to the smallest scale that still does.
  let hi = Math.max(1, start);
  for (let i = 0; i < 60 && !fits(hi); i++) hi *= 1.1;
  if (fits(1)) return 1;
  let lo = 1;
  for (let i = 0; i < 30; i++) {
    const mid = (lo + hi) / 2;
    if (fits(mid)) hi = mid;
    else lo = mid;
  }
  return hi;
}
/**
 * Moves the home target (in the camera's plane) until the given points sit centred in the stage, so the folders are
 * not pushed to one side (the treemap is not symmetric). Each pass measures the points' NDC box and moves the target
 * by its offset; a few passes converge. The camera offset from the target is kept, so the framing is unchanged.
 */
/** Screen-space band (NDC y, top > bottom) the scene may use: below the top overlays, above the key lane. */
interface Band { top: number; bottom: number }

/** Gap kept between the scene and an overlay (the stage inset, var(--sp-3)). */
const BAND_GAP = 12;
/** Stage height under which the key is one line. */
const SHORT_STAGE_PX = 600;
/** Headroom above the back row for its name pill (the pill sits above the folder, about 48 px tall with its gap). */
const PILL_HEADROOM = 48;
/** Allowance above the key for a front folder's pill, which can hang below its body (about half a pill and its gap). */
const PILL_FOOT = 24;

/** Vertical band (px, stage top = 0) the pills may use: under the top overlays, above the key, 12 px clear of each. */
function labelBandPx(wrap: HTMLElement | null, H: number): { t: number; b: number } {
  if (!wrap) return { t: 0, b: H };
  const sr = wrap.getBoundingClientRect();
  let t = 0;
  let b = H;
  for (const el of wrap.querySelectorAll<HTMLElement>(".m3d-hint, .m3d-hud")) {
    const r = el.getBoundingClientRect();
    if (r.height > 0) t = Math.max(t, r.bottom - sr.top + BAND_GAP);
  }
  const key = wrap.querySelector<HTMLElement>(".m3d-key");
  if (key && key.getBoundingClientRect().height > 0) b = Math.min(b, key.getBoundingClientRect().top - sr.top - BAND_GAP);
  return { t, b };
}

/**
 * A pill's box in px. Measured while it shows; while it is hidden (display none reads 0) a copy is measured off-screen,
 * cached by its text, so a hidden pill is placed with its real size.
 */
const labelSizes = new WeakMap<HTMLElement, { key: string; w: number; h: number }>();
function labelSize(el: HTMLElement, wrap: HTMLElement | null): { w: number; h: number } {
  const key = el.textContent ?? "";
  // Fractional box sizes (offsetWidth rounds, and rounding a rounded value up can leave a gap under the 4 px minimum).
  const box = el.getBoundingClientRect();
  if (box.width > 0) {
    const m = { key, w: box.width, h: box.height };
    labelSizes.set(el, m);
    return m;
  }
  const cached = labelSizes.get(el);
  if (cached && cached.key === key) return cached;
  if (!wrap) return { w: 120, h: 34 };
  const c = el.cloneNode(true) as HTMLElement;
  c.style.cssText = "position:absolute;left:0;top:0;display:block;visibility:hidden;";
  wrap.appendChild(c);
  const cb = c.getBoundingClientRect();
  const m = { key, w: cb.width, h: cb.height };
  c.remove();
  labelSizes.set(el, m);
  return m;
}

/**
 * The part of the stage the home view may use: under the hint and HUD (both sit at the top) and above the key
 * (at the bottom). Without overlays it is the whole stage, so the view is unchanged there.
 */
function freeBand(wrap: HTMLElement | null): Band {
  if (!wrap) return { top: 1, bottom: -1 };
  const sr = wrap.getBoundingClientRect();
  const h = Math.max(1, sr.height);
  let topPx = 0;
  for (const el of wrap.querySelectorAll<HTMLElement>(".m3d-hint, .m3d-hud")) {
    if (el.getBoundingClientRect().height === 0) continue;
    topPx = Math.max(topPx, el.getBoundingClientRect().bottom - sr.top + BAND_GAP + PILL_HEADROOM);
  }
  let bottomPx = h;
  const key = wrap.querySelector<HTMLElement>(".m3d-key");
  if (key && key.getBoundingClientRect().height > 0) bottomPx = Math.min(h, key.getBoundingClientRect().top - sr.top - BAND_GAP - PILL_FOOT);
  return { top: 1 - (2 * topPx) / h, bottom: 1 - (2 * bottomPx) / h };
}

/** The last home fit, for the probe: the projected extents and the limits they had to fit (NDC). */
let lastFit = { w: 0, h: 0, maxW: 2, maxH: 2, behind: false, k: 0 };

/**
 * Fits the home camera to the projected screen box of the folders: the smallest scale whose box fits the free band
 * (height) and the stage width less a 12 px margin on each side. The camera is left at that scale, centred in the band.
 */
function fitBand(liveCam: THREE.PerspectiveCamera, pts: THREE.Vector3[], k0: number, band: Band, stageW: number): number {
  const cam = liveCam.clone();
  const maxW = Math.max(0, 2 - 48 / Math.max(1, stageW));
  const maxH = Math.max(0, band.top - band.bottom);
  const t0 = TGT_HOME.clone();
  // The box's size barely depends on where the target is, so the bisection sizes the box at the footprint centre; the
  // centring afterwards moves it into the band, and a scale that the shift pushes over the limit is backed off by 1%.
  const fits = (k: number): boolean => {
    TGT_HOME.copy(t0);
    cam.position.copy(homeCam(k));
    cam.lookAt(TGT_HOME);
    cam.updateMatrixWorld();
    const e = projectExtent(cam, pts);
    return !e.behind && e.w <= maxW + 1e-9 && e.h <= maxH + 1e-9;
  };
  let k = smallestFittingScale(fits, k0 * 0.02, k0);
  let ext = { w: 0, h: 0, behind: true };
  for (let i = 0; i < 40; i++) {
    TGT_HOME.copy(t0);
    ext = centreOnStage(cam, pts, k, band);
    if (!ext.behind && ext.w <= maxW + 1e-9 && ext.h <= maxH + 1e-9) break;
    k *= 1.01;
  }
  lastFit = { w: ext.w, h: ext.h, maxW, maxH, behind: ext.behind, k };
  return k;
}

/** The screen box of the points through a positioned camera (NDC), and whether any point is behind it. */
function projectExtent(cam: THREE.PerspectiveCamera, pts: THREE.Vector3[]): { w: number; h: number; behind: boolean } {
  let x0 = Infinity, x1 = -Infinity, y0 = Infinity, y1 = -Infinity;
  let behind = false;
  for (const p of pts) {
    const v = p.clone().project(cam);
    if (p.clone().applyMatrix4(cam.matrixWorldInverse).z > -cam.near) behind = true;
    x0 = Math.min(x0, v.x); x1 = Math.max(x1, v.x);
    y0 = Math.min(y0, v.y); y1 = Math.max(y1, v.y);
  }
  return { w: x1 - x0, h: y1 - y0, behind };
}

/** Centres the footprints on the band's middle; returns their NDC extents. */
function centreOnStage(cam: THREE.PerspectiveCamera, pts: THREE.Vector3[], k: number, band: Band = { top: 1, bottom: -1 }): { w: number; h: number; behind: boolean } {
  const yMid = (band.top + band.bottom) / 2;
  let ext = { w: 0, h: 0, behind: false };
  for (let it = 0; it < 16; it++) {
    cam.position.copy(homeCam(k));
    cam.lookAt(TGT_HOME);
    cam.updateMatrixWorld();
    let x0 = Infinity, x1 = -Infinity, y0 = Infinity, y1 = -Infinity;
    let behind = false;
    for (const p of pts) {
      const v = p.clone().project(cam);
      if (p.clone().applyMatrix4(cam.matrixWorldInverse).z > -cam.near) behind = true;
      x0 = Math.min(x0, v.x); x1 = Math.max(x1, v.x);
      y0 = Math.min(y0, v.y); y1 = Math.max(y1, v.y);
    }
    ext = { w: x1 - x0, h: y1 - y0, behind };
    const cx = (x0 + x1) / 2;
    const cy = (y0 + y1) / 2 - yMid;
    if (Math.abs(cx) < 0.003 && Math.abs(cy) < 0.003) break;
    const dist = cam.position.distanceTo(TGT_HOME);
    const halfH = dist * Math.tan(THREE.MathUtils.degToRad(cam.fov / 2));
    const halfW = halfH * cam.aspect;
    const right = new THREE.Vector3().setFromMatrixColumn(cam.matrixWorld, 0);
    const up = new THREE.Vector3().setFromMatrixColumn(cam.matrixWorld, 1);
    TGT_HOME.addScaledVector(right, cx * halfW).addScaledVector(up, cy * halfH);
  }
  cam.position.copy(homeCam(k));
  cam.lookAt(TGT_HOME);
  cam.updateMatrixWorld();
  return ext;
}

/** Margin the home view keeps around every footprint (world units; the stage inset is 12 px). */
const HOME_MARGIN = 2;
const ZERO = new THREE.Vector3(0, 0, 0);

function normPathKey(p: string): string {
  return p.replace(/[\\/]+$/, "").toLowerCase();
}

/** The path's key and each ancestor's key, longest first. */
function ancestorKeys(path: string): string[] {
  const k = normPathKey(path);
  const out = [k];
  for (let i = k.length - 1; i > 0; i--) {
    const c = k[i];
    if (c === "\\" || c === "/") out.push(k.slice(0, i));
  }
  return out;
}

function toColor(c: RGB): THREE.Color {
  return new THREE.Color(c[0] / 255, c[1] / 255, c[2] / 255);
}

/** The app's panel colour, so the floor and background match the rest of the UI in every theme. */
function panelColor(dark: boolean): THREE.Color {
  const css = getComputedStyle(document.documentElement).getPropertyValue("--bg-solid").trim();
  return new THREE.Color(/^#[0-9a-f]{6}$/i.test(css) ? css : dark ? "#0b0c10" : "#e7e9ef");
}

function sumWrites(n: FNode): number {
  if (n.c && n.c.length) {
    let s = 0;
    for (const k of n.c) s += sumWrites(k);
    return s;
  }
  return Math.max(0, n.wb || 0);
}

function heightSize(n: FNode, metric: HeightMetric, maxSize: number): number {
  if (metric === "flat") return maxSize;
  if (metric === "wear") return sumWrites(n);
  return weightOf(n);
}

/** Shorter forms of the stat, tried after the full one: a rate drops its "/s" before it is ever cut. */
function statParts(n: FNode, metric: HeightMetric): string[] {
  const full = statOf(n, metric);
  const short = full.replace(/\/s$/, "");
  return short === full ? [full] : [full, short];
}

/** Font scales tried for a front stat, largest first (the floor is 60% of the tab-sized font). */
const FRONT_SCALES = [1, 0.9, 0.8, 0.7, 0.6];

function statOf(n: FNode, metric: HeightMetric): string {
  const rate = (n.hr || 0) + (n.hw || 0);
  if (rate > 1024) return fmtRate(rate);
  return metric === "wear" ? fmtBytes(n.wb || 0) : fmtBytes(weightOf(n));
}

/**
 * Adds two per-instance values to a standard material: the instance's fade (it multiplies the alpha) and its emissive
 * (it adds to the material's). One InstancedMesh then holds every folder's part, each with its own state.
 */
function shadeInstanced(m: THREE.MeshStandardMaterial): void {
  m.customProgramCacheKey = () => "mapio-instanced-part";
  m.onBeforeCompile = (sh) => {
    sh.vertexShader = sh.vertexShader
      .replace("#include <common>", "#include <common>\nattribute float instFade;\nattribute vec3 instEmis;\nvarying float vInstFade;\nvarying vec3 vInstEmis;")
      .replace("#include <begin_vertex>", "#include <begin_vertex>\nvInstFade = instFade;\nvInstEmis = instEmis;");
    sh.fragmentShader = sh.fragmentShader
      .replace("#include <common>", "#include <common>\nvarying float vInstFade;\nvarying vec3 vInstEmis;")
      .replace("#include <alphatest_fragment>", "#include <alphatest_fragment>\ndiffuseColor.a *= vInstFade;")
      .replace("#include <emissivemap_fragment>", "#include <emissivemap_fragment>\ntotalEmissiveRadiance += vInstEmis;");
  };
}

export default function ThreeView(props: ThreeProps) {
  const {
    theme,
    reducedMotion,
    focus,
    selected,
    focusPath = null,
    subscribe,
    subscribeFeed,
    onProc,
    onHover,
    onSelect,
    onActivate,
    onOpen,
    onContext,
    onEmptyContext,
    onUp,
    onTiles,
    keyInfo,
  } = props;

  const hostRef = useRef<HTMLDivElement>(null);
  const [heightMetric, setHeightMetric] = useState<HeightMetric>("io");
  const [showFlow, setShowFlow] = useState(true);
  const [camPreset, setCamPreset] = useState<CameraPreset>("spatial");
  const [counts, setCounts] = useState({ tiles: 0, progs: 0, ribbons: 0 });

  const metricRef = useRef<HeightMetric>(heightMetric);
  metricRef.current = heightMetric;
  const showFlowRef = useRef<boolean>(showFlow);
  showFlowRef.current = showFlow;
  const reducedMotionRef = useRef<boolean>(reducedMotion);
  reducedMotionRef.current = reducedMotion;
  const selectedRef = useRef<string | null>(selected);
  const focusKeyRef = useRef<string | null>(null);
  focusKeyRef.current = focusPath ? normPathKey(focusPath) : null;
  selectedRef.current = selected;
  const focusRef = useRef<string>(focus);
  focusRef.current = focus;
  const cbRef = useRef({ onProc, onHover, onSelect, onActivate, onOpen, onContext, onEmptyContext, onUp, onTiles });
  cbRef.current = { onProc, onHover, onSelect, onActivate, onOpen, onContext, onEmptyContext, onUp, onTiles };

  // State that must survive scene rebuilds (rebuilds run every feed tick and every theme change).
  const cameraRef = useRef<THREE.PerspectiveCamera | null>(null);
  /** The home camera's scale (see homeScale): grows when open lids reach past the board. */
  const homeKRef = useRef(1);
  const homeBaseKRef = useRef(1);
  const controlsRef = useRef<OrbitControls | null>(null);
  const rebuildRef = useRef<((root: FNode | null) => void) | null>(null);
  const spawnRef = useRef<((evs: FeedEv[]) => void) | null>(null);
  const lastRootRef = useRef<FNode | null>(null);
  const progsRef = useRef<Map<string, ProgAgg>>(new Map());
  const openMapRef = useRef<Map<string, number>>(new Map());
  const slotRef = useRef<Map<string, number>>(new Map());
  const hoverKeyRef = useRef<string | null>(null);

  const applyCamera = (preset: CameraPreset) => {
    setCamPreset(preset);
    const cam = cameraRef.current;
    const ctrl = controlsRef.current;
    if (!cam || !ctrl) return;
    ctrl.target.copy(TGT_HOME);
    if (preset === "top") cam.position.set(0, 92, 0.01);
    else cam.position.copy(homeCam(homeKRef.current));
    ctrl.update();
  };

  useEffect(() => {
    if (rebuildRef.current) rebuildRef.current(lastRootRef.current);
  }, [heightMetric, showFlow, selected]);

  // Program totals from the live feed (drives the pads and the flow ribbons). Dots are spawned by the scene.
  useEffect(() => {
    let lastFeedRebuild = 0;
    const unsub = subscribeFeed((evs) => {
      if (!evs?.length) return;
      const now = Date.now();
      const map = progsRef.current;
      const prevSize = map.size;
      // Bytes this batch carried, per program and then per target (folder or file), for the speed samples below.
      const batch = new Map<string, Map<string, number>>();
      for (const ev of evs) {
        const proc = (ev.pr || "").trim();
        if (!proc || !ev.p) continue;
        let agg = map.get(proc);
        if (!agg) {
          agg = { name: proc, r: 0, w: 0, lastMs: now, targets: new Map(), samples: [] };
          map.set(proc, agg);
        }
        agg.lastMs = now;
        const b = Math.max(4096, ev.b || 0);
        const isWrite = ev.op === "write" || ev.op === "create" || ev.op === "delete";
        if (isWrite) agg.w += b;
        else agg.r += b;
        const pKey = normPathKey(ev.p);
        const cur = agg.targets.get(pKey) || { r: 0, w: 0, samples: [] };
        if (isWrite) cur.w += b;
        else cur.r += b;
        agg.targets.set(pKey, cur);
        const bp = batch.get(proc) ?? new Map<string, number>();
        bp.set(pKey, (bp.get(pKey) || 0) + b);
        batch.set(proc, bp);
      }
      for (const [proc, tmap] of batch) {
        const agg = map.get(proc);
        if (!agg) continue;
        let procBytes = 0;
        for (const [pKey, b] of tmap) {
          procBytes += b;
          const t = agg.targets.get(pKey);
          if (t) t.samples = pushSample(t.samples, b, now);
        }
        agg.samples = pushSample(agg.samples, procBytes, now);
      }
      if (map.size > 24) {
        for (const [k, v] of map) {
          if (now - v.lastMs > 45_000) map.delete(k);
        }
      }
      spawnRef.current?.(evs);
      if ((prevSize === 0 && map.size > 0) || now - lastFeedRebuild > 2000) {
        lastFeedRebuild = now;
        if (lastRootRef.current && rebuildRef.current) rebuildRef.current(lastRootRef.current);
      }
    });
    return unsub;
  }, [subscribeFeed]);

  useEffect(() => {
    const host = hostRef.current;
    if (!host) return;
    const dark = theme === "dark";
    const pal = dark ? DARK : LIGHT;

    const scene = new THREE.Scene();
    const bg = panelColor(dark);
    scene.background = bg;
    scene.fog = new THREE.Fog(bg, 110, 240);

    const w0 = Math.max(1, host.clientWidth);
    const h0 = Math.max(1, host.clientHeight);
    const camera = new THREE.PerspectiveCamera(42, w0 / h0, 0.1, 520);
    camera.position.copy(CAM_HOME);
    cameraRef.current = camera;

    const renderer = new THREE.WebGLRenderer({ antialias: true, powerPreference: "high-performance" });
    renderer.setPixelRatio(Math.min(window.devicePixelRatio || 1, 2));
    renderer.setSize(w0, h0);
    renderer.setClearColor(bg, 1);
    renderer.toneMapping = THREE.ACESFilmicToneMapping;
    renderer.toneMappingExposure = dark ? 1.15 : 1.02;
    host.appendChild(renderer.domElement);

    const labelRenderer = new CSS2DRenderer();
    labelRenderer.setSize(w0, h0);
    labelRenderer.domElement.style.position = "absolute";
    labelRenderer.domElement.style.inset = "0";
    labelRenderer.domElement.style.pointerEvents = "none";
    host.appendChild(labelRenderer.domElement);

    const controls = new OrbitControls(camera, renderer.domElement);
    controls.enableDamping = true;
    controls.dampingFactor = 0.08;
    controls.autoRotate = false;
    controls.maxPolarAngle = Math.PI * 0.49;
    controls.minDistance = 6;
    controls.maxDistance = 120;
    controls.target.copy(TGT_HOME);
    controls.update();
    controlsRef.current = controls;

    scene.add(new THREE.HemisphereLight(dark ? 0xe0f2fe : 0xffffff, dark ? 0x101726 : 0xcbd5e1, dark ? 1.05 : 1.12));
    const keyLight = new THREE.DirectionalLight(0xffffff, dark ? 1.3 : 1.0);
    keyLight.position.set(16, 26, 18);
    scene.add(keyLight);
    const rimLight = new THREE.DirectionalLight(dark ? 0x38bdf8 : 0x93c5fd, dark ? 0.65 : 0.35);
    rimLight.position.set(-18, 14, -14);
    scene.add(rimLight);

    // Floor in the panel colour: the same colour as the background and the fog, so there is no void.
    const floorGeo = new THREE.PlaneGeometry(420, 420);
    const floorMat = new THREE.MeshStandardMaterial({ color: bg, roughness: 1, metalness: 0 });
    const floor = new THREE.Mesh(floorGeo, floorMat);
    floor.rotation.x = -Math.PI / 2;
    floor.position.y = -0.02;
    scene.add(floor);

    const contentGroup = new THREE.Group();
    scene.add(contentGroup);

    const P = folderParts();
    const padGeo = new THREE.CylinderGeometry(1.1, 1.25, 0.6, 10);
    const padLit = dark ? "#1e293b" : "#f1f5f9";

    // Data dots: one Points object with a fixed pool, drawn above the floor.
    const dotCanvas = document.createElement("canvas");
    dotCanvas.width = 64;
    dotCanvas.height = 64;
    const dg = dotCanvas.getContext("2d");
    if (dg) {
      const grd = dg.createRadialGradient(32, 32, 0, 32, 32, 32);
      grd.addColorStop(0, "rgba(255,255,255,1)");
      grd.addColorStop(0.35, "rgba(255,255,255,0.9)");
      grd.addColorStop(1, "rgba(255,255,255,0)");
      dg.fillStyle = grd;
      dg.fillRect(0, 0, 64, 64);
    }
    const dotTex = new THREE.CanvasTexture(dotCanvas);
    const dotPos = new Float32Array(MAX_DOTS * 3).fill(0);
    for (let i = 0; i < MAX_DOTS; i++) dotPos[i * 3 + 1] = -1000;
    const dotCol = new Float32Array(MAX_DOTS * 3);
    const dotGeo = new THREE.BufferGeometry();
    const dotPosAttr = new THREE.BufferAttribute(dotPos, 3);
    dotPosAttr.setUsage(THREE.DynamicDrawUsage);
    const dotColAttr = new THREE.BufferAttribute(dotCol, 3);
    dotColAttr.setUsage(THREE.DynamicDrawUsage);
    dotGeo.setAttribute("position", dotPosAttr);
    dotGeo.setAttribute("color", dotColAttr);
    const dotMat = new THREE.PointsMaterial({
      size: 0.9,
      map: dotTex,
      vertexColors: true,
      transparent: true,
      depthWrite: false,
      sizeAttenuation: true,
      blending: dark ? THREE.AdditiveBlending : THREE.NormalBlending,
    });
    const dotPoints = new THREE.Points(dotGeo, dotMat);
    dotPoints.frustumCulled = false;
    scene.add(dotPoints);
    const dots: Dot[] = [];

    // Everything created for the current scene goes here and is disposed on rebuild.
    const disposables: Array<{ dispose(): void }> = [];
    const mat = <T extends THREE.Material>(m: T): T => {
      disposables.push(m);
      return m;
    };
    const recs: Rec[] = [];
    const anchorByKey = new Map<string, Rec>();
    const pickables: THREE.Object3D[] = [];
    /** Owner list of each pickable InstancedMesh (its slots). A hit's instanceId indexes it. */
    const ownersByMesh = new Map<THREE.Object3D, Rec[]>();
    /** Instances built for the current tree, by part. */
    let bodyInsts: Record<Inst["role"], Inst[]> = { back: [], lid: [], paper: [], sheet: [] };
    let parts: Part[] = [];
    const padNameByObj = new Map<THREE.Object3D, string>();
    // Program pads keep DOM labels. Each has its priority (busier first); the overlap pass decides which show.
    const labelObjs: CSS2DObject[] = [];
    const labelEntries: Array<{ obj: CSS2DObject; prio: number; owner?: string }> = [];
    // Set by a rebuild: new labels start hidden and the overlap pass runs on the next frame, so they never flash on top of each other.
    let labelsDirty = false;

    // Folder stats are canvas textures printed on the front panel. They live outside
    // `disposables` so a rebuild reuses them (no redraw unless the text changed) and only a label that
    // is no longer picked is disposed. The colors and fonts are read once per theme (this effect).
    const cs = getComputedStyle(document.documentElement);
    const cssVar = (name: string, fb: string) => cs.getPropertyValue(name).trim() || fb;
    const fontMono = cssVar("--font-mono", "monospace");
    const labelPlane = new THREE.PlaneGeometry(1, 1);
    const folderLabels = new Map<string, FolderLabel>();
    const makeFace = (): LabelFace => {
      const sz = FRONT_CANVAS;
      const canvas = document.createElement("canvas");
      canvas.width = sz.w;
      canvas.height = sz.h;
      const tex = new THREE.CanvasTexture(canvas);
      tex.colorSpace = THREE.SRGBColorSpace;
      tex.anisotropy = 4;
      const mat = new THREE.MeshBasicMaterial({
        map: tex,
        transparent: true,
        depthWrite: false,
        toneMapped: false,
        polygonOffset: true,
        polygonOffsetFactor: -2,
        polygonOffsetUnits: -2,
      });
      return { canvas, tex, mat, mesh: new THREE.Mesh(labelPlane, mat), text: "", alts: [], ink: [0, 0, 0], sig: "", drawn: { text: null, at: 0 } };
    };
    /** Draws a face: the text fills 60% of its height, and the inset at the top, bottom and sides is the same (20% of the height). */
    const drawFace = (f: LabelFace) => {
      const ctx = f.canvas.getContext("2d");
      if (!ctx) return;
      const W = f.canvas.width;
      const H = f.canvas.height;
      const inset = H * 0.2;
      ctx.clearRect(0, 0, W, H);
      const maxW = W - 2 * inset;
      // A number is never cut: the font shrinks (to 60% of its size) before the text drops to its shorter form.
      const fit = fitStat(
        [f.text, ...f.alts],
        maxW,
        (scale) => {
          ctx.font = `600 ${H * 0.6 * scale}px ${fontMono}`;
          return (t) => ctx.measureText(t).width;
        },
        FRONT_SCALES,
      );
      ctx.font = `600 ${H * 0.6 * fit.scale}px ${fontMono}`;
      const text = fit.text;
      ctx.textAlign = "center";
      ctx.textBaseline = "middle";
      ctx.fillStyle = `rgb(${f.ink[0]},${f.ink[1]},${f.ink[2]})`;
      ctx.fillText(text, W / 2, H / 2);
      f.tex.needsUpdate = true;
    };
    const disposeFolderLabel = (L: FolderLabel) => {
      const f = L.front;
      f.mesh.removeFromParent();
      f.tex.dispose();
      f.mat.dispose();
    };

    const clearContent = () => {
      for (const d of disposables) d.dispose();
      disposables.length = 0;
      while (contentGroup.children.length > 0) contentGroup.remove(contentGroup.children[0]);
      for (const l of labelObjs) l.element.remove();
      labelObjs.length = 0;
      labelEntries.length = 0;
      recs.length = 0;
      anchorByKey.clear();
      pickables.length = 0;
      ownersByMesh.clear();
      bodyInsts = { back: [], lid: [], paper: [], sheet: [] };
      parts = [];
      padNameByObj.clear();
    };

    /** Program pad position from its fixed slot; null when the program has no slot. */
    const padFor = (name: string): THREE.Vector3 | null => {
      let slot = slotRef.current.get(name);
      if (slot === undefined) {
        if (slotRef.current.size >= MAX_PROGS) return null;
        slot = slotRef.current.size;
        slotRef.current.set(name, slot);
      }
      const x = -BOARD_W / 2 + (slot + 0.5) * (BOARD_W / MAX_PROGS);
      return new THREE.Vector3(x, PAD_Y, PAD_Z);
    };

    /** Folder or sheet that a feed path lies in, deepest first. */
    const anchorRec = (path: string): Rec | null => {
      for (const k of ancestorKeys(path)) {
        const r = anchorByKey.get(k);
        if (r) return r;
      }
      return null;
    };

    /** Adds an instance to its part and to the rec that owns it. */
    const newInst = (rec: Rec, role: Inst["role"], m: THREE.Matrix4 | null, hinge: THREE.Vector3 | null, scale: THREE.Vector3 | null, color: THREE.Color, emis: THREE.Color): Inst => {
      const ins: Inst = { rec, role, m, hinge, scale, color, emis, visible: false, fade: 1, sticky: false, open: 0, seen: { visible: false, sticky: false, open: -1, fade: -1 } };
      bodyInsts[role].push(ins);
      rec.insts.push(ins);
      return ins;
    };

    const buildSheet = (
      parentWorld: THREE.Vector3,
      parentKey: string,
      node: FNode,
      cx: number,
      cz: number,
      rw: number,
      rd: number,
      maxSize: number,
      cap: number,
      depth: number,
      sel: string | null,
    ) => {
      // A file is a sheet of paper lying on the floor (or on a back cover): thin, with rounded corners. Its
      // thickness is a small stack that grows with data moved and with speed, capped.
      const size = weightOf(node);
      const rate = (node.hr || 0) + (node.hw || 0);
      const norm = maxSize > 0 ? Math.log10(1 + size) / Math.log10(1 + maxSize) : 0;
      const h = Math.max(0.02, Math.min(cap, 0.02 + 0.05 * norm + 0.04 * speedLevel(rate)));
      const tot = (node.rb || 0) + (node.wb || 0);
      const wf = tot > 0 ? (node.wb || 0) / tot : 0.5;
      const col = tot > 0 || rate > 0 ? toColor(heatColor(pal, wf, rate)) : toColor(pal.idle);
      const isSel = sel === node.p;
      const emis = isSel ? new THREE.Color(0.35, 0.35, 0.4) : col.clone().multiplyScalar(0.12 + 0.5 * speedLevel(rate));
      const at = new THREE.Vector3(parentWorld.x + cx, parentWorld.y, parentWorld.z + cz);
      const scale = new THREE.Vector3(Math.max(0.14, rw * 0.84), h, Math.max(0.05, rd * 0.84));
      const key = normPathKey(node.p);
      const rec: Rec = {
        key,
        node,
        depth,
        isFile: true,
        owner: parentKey,
        fadeParent: parentKey || null,
        fadeMats: [],
        insts: [],
        pivot: null,
        contents: null,
        tabAnchor: null,
        tabSpot: null,
        frontSpot: null,
        lidMats: [],
        statLine: null,
        hb: h,
        size,
        top: parentWorld.clone().add(new THREE.Vector3(cx, h, cz)),
        body: null,
        tabPt: null,
        extent: [],
      };
      newInst(rec, "sheet", new THREE.Matrix4().compose(at, new THREE.Quaternion(), scale), null, null, col, emis);
      recs.push(rec);
      anchorByKey.set(rec.key, rec);
    };

    const buildFolder = (
      parent: THREE.Object3D,
      parentWorld: THREE.Vector3,
      parentKey: string,
      node: FNode,
      lx: number,
      lz: number,
      w: number,
      d: number,
      depth: number,
      maxSize: number,
      metric: HeightMetric,
      sel: string | null,
      tree: Map<FNode, Rect>,
    ) => {
      // A closed folder stands upright on its tile, like a folder in a filing drawer: a back cover (a vertical plate
      // with its tab on the left third), the papers inside, and a front cover (the lid) hinged on its bottom edge.
      // Open, the lid swings forward and fades, and the contents lie on the floor in front of the back cover.
      // The covers and the paper are instances of their parts; the group tree stays, for the labels and the contents.
      const size = heightSize(node, metric, maxSize);
      const paper = folderThickness(size, maxSize, w, d);
      const st = folderStance(w, d, paper, depth === 1 ? STAND_FILL : STAND_CHILD_FILL);
      const { plateW, plateH, plateZ, cover: ct, lidZ } = st;
      const key = normPathKey(node.p);
      const rate = (node.hr || 0) + (node.hw || 0);
      const tot = (node.rb || 0) + (node.wb || 0);
      const wf = tot > 0 ? (node.wb || 0) / tot : 0.5;
      const fillRgb = tot > 0 || rate > 0 ? heatColor(pal, wf, rate) : pal.idle;
      const fill = toColor(fillRgb);
      const isSel = sel === node.p;
      const emissive = isSel ? new THREE.Color(0.22, 0.24, 0.3) : new THREE.Color(0, 0, 0);
      // The papers inside: manila lightened a little by the folder's colour, so the data still shows through.
      const paperColor = new THREE.Color(0xe6d6ae).lerp(fill, 0.25);

      const group = new THREE.Group();
      group.position.set(lx, 0, lz);
      parent.add(group);
      const world = parentWorld.clone().add(new THREE.Vector3(lx, 0, lz));
      // The tab is the plate's top-left corner (its centre sits at -0.32 of the plate width).
      const tabX = -0.32 * plateW;
      const tabTop = plateH;

      const rec: Rec = {
        key,
        node,
        depth,
        isFile: false,
        owner: key,
        fadeParent: parentKey || null,
        fadeMats: [],
        insts: [],
        pivot: null,
        contents: null,
        tabAnchor: null,
        tabSpot: null,
        frontSpot: null,
        lidMats: [],
        statLine: null,
        hb: plateH,
        size,
        top: world.clone().add(new THREE.Vector3(tabX, tabTop + 0.3, plateZ + ct / 2)),
        body: null,
        tabPt: null,
        extent: [],
      };
      recs.push(rec);
      anchorByKey.set(key, rec);

      // Back cover: a vertical plate standing on the tile's back part, the tab included.
      const plateWorldZ = world.z + plateZ;
      newInst(rec, "back", new THREE.Matrix4().compose(new THREE.Vector3(world.x, world.y, plateWorldZ), new THREE.Quaternion(), new THREE.Vector3(plateW, plateH, ct)), null, null, fill.clone().multiplyScalar(0.92), emissive);

      // Paper stack: between the covers, inset on the sides and the top, so both covers overhang it.
      const paperH = plateH * (1 - FOLDER_TAB - 0.04);
      const paperAt = new THREE.Vector3(world.x, world.y + plateH * 0.02, plateWorldZ + ct);
      const paperScale = new THREE.Vector3(plateW * (1 - 2 * PAPER_INSET), paperH, paper);
      newInst(rec, "paper", new THREE.Matrix4().compose(paperAt, new THREE.Quaternion(), paperScale), null, null, paperColor, new THREE.Color(0, 0, 0));

      // Front cover (lid): hinged on its bottom edge at the front of the papers; its instance is posed by the hinge each frame.
      const hinge = new THREE.Vector3(world.x, world.y, world.z + lidZ);
      newInst(rec, "lid", null, hinge, new THREE.Vector3(plateW, plateH, ct), fill, emissive);

      // The pivot is the lid's hinge for the labels (the front stat rides on it). It holds no mesh.
      const pivot = new THREE.Group();
      pivot.position.set(0, 0, lidZ);
      group.add(pivot);

      // Tab name: the DOM pill sits above the tab (its anchor is the group, so it is not tilted).
      const tabAnchor = new THREE.Group();
      group.add(tabAnchor);
      rec.tabAnchor = tabAnchor;
      rec.tabSpot = { x: tabX, y: tabTop + 0.02, z: plateZ + ct / 2, w: 0.36 * plateW, h: FOLDER_TAB * plateH };
      // Stat: printed on the lid's front face, centred on the lid. It is seen when the lid is closed (it faces the viewer).
      const lidH = plateH * LID_TOP;
      const frontH = Math.min(statFrontHeight(Math.min(plateW, lidH)), (0.8 * plateW * FRONT_CANVAS.h) / FRONT_CANVAS.w);
      const frontW = Math.min(0.8 * plateW, frontH * (FRONT_CANVAS.w / FRONT_CANVAS.h));
      rec.frontPanel = [fillRgb[0], fillRgb[1], fillRgb[2]];
      rec.frontSpot = { x: 0, y: lidH / 2, z: ct + 0.01, w: frontW, h: frontH };

      rec.pivot = pivot;
      // A point on the front of the back cover, where the folder's body shows: the probe checks it can be picked.
      rec.body = new THREE.Vector3(world.x, world.y + plateH * 0.4, plateWorldZ + ct);
      const hx = plateW / 2;
      rec.extent = [-hx, hx].flatMap((dx) => [0, plateH + 0.3].map((dy) => new THREE.Vector3(world.x + dx, world.y + dy, plateWorldZ)));
      rec.tabPt = new THREE.Vector3(world.x + tabX, world.y + tabTop - FOLDER_TAB * plateH / 2, plateWorldZ + ct / 2);

      if (depth < MAX_DEPTH && node.c && node.c.length) {
        const contents = new THREE.Group();
        // Contents lie on the floor, in front of the back cover and under the lid.
        contents.position.set(0, 0.005, 0);
        group.add(contents);
        rec.contents = contents;
        // Shown or hidden from the start, at the open amount the frame loop will carry on from.
        contents.visible = contentsShown(openMapRef.current.get(key) ?? (depth === 1 ? 1 : 0));
        const contentsWorld = world.clone().add(new THREE.Vector3(0, 0.005, 0));
        // Children keep the 2D Map's tiles: their rects come from the same layout, nothing is shrunk to fit.
        const kids = node.c
          .filter((k) => tree.has(k))
          .map((k) => ({ k, v: weightOf(k) }))
          .sort((a, b) => b.v - a.v)
          .slice(0, CHILD_CAP);
        const kidMax = Math.max(1, ...kids.map((x) => x.v));
        // Children keep their rows across the folder (x), but their depth is laid out in front of the back cover.
        const pr = tree.get(node);
        const range = contentsRange(st, d);
        for (const x of kids) {
          const r = tree.get(x.k);
          if (!r) continue;
          const cw = (r.x1 - r.x0) / TREE_PX;
          const f0 = pr ? (r.y0 - pr.y0) / Math.max(1, pr.y1 - pr.y0) : 0;
          const f1 = pr ? (r.y1 - pr.y0) / Math.max(1, pr.y1 - pr.y0) : 1;
          const zm = mapContentsDepth(f0, f1, range);
          const cd = zm.depth;
          // Canvas pixels to world, centred on the board, then relative to the folder (contents origin).
          const ax = (r.x0 + r.x1) / 2 / TREE_PX - BOARD_W / 2;
          const cx = ax - contentsWorld.x;
          const cz = zm.centre;
          if (x.k.f) {
            buildSheet(contentsWorld, key, x.k, cx, cz, cw, cd, kidMax, 0.3, depth + 1, sel);
          } else {
            buildFolder(contents, contentsWorld, key, x.k, cx, cz, cw, cd, depth + 1, kidMax, metric, sel, tree);
          }
        }
      }
    };

    const placeFace = (f: LabelFace, parent: THREE.Object3D, spot: LabelSpot) => {
      parent.add(f.mesh);
      f.mesh.position.set(spot.x, spot.y, spot.z);
      f.mesh.rotation.set(0, 0, 0);
      f.mesh.scale.set(spot.w, spot.h, 1);
    };

    /** A part as two InstancedMeshes (opaque, faded), each with its own per-instance fade and emissive attributes. */
    const makePart = (insts: Inst[], src: THREE.BufferGeometry, rough: number, metal: number, pickable: boolean, side: THREE.Side = THREE.FrontSide): Part => {
      const n = Math.max(1, insts.length);
      const made: Bucket[] = [];
      for (const faded of [false, true]) {
        const geo = src.clone();
        const fade = new THREE.InstancedBufferAttribute(new Float32Array(n), 1);
        const emis = new THREE.InstancedBufferAttribute(new Float32Array(n * 3), 3);
        fade.setUsage(THREE.DynamicDrawUsage);
        emis.setUsage(THREE.DynamicDrawUsage);
        geo.setAttribute("instFade", fade);
        geo.setAttribute("instEmis", emis);
        disposables.push(geo);
        // The faded bucket is transparent with no depth write, as a material the fade made transparent is.
        const m = mat(new THREE.MeshStandardMaterial({ color: 0xffffff, roughness: rough, metalness: metal, transparent: faded, depthWrite: !faded, side }));
        shadeInstanced(m);
        const mesh = new THREE.InstancedMesh(geo, m, n);
        mesh.instanceMatrix.setUsage(THREE.DynamicDrawUsage);
        // Instances move with the lid and the open amounts, so the sphere is not used to cull: it is never the limit.
        mesh.frustumCulled = false;
        mesh.boundingSphere = new THREE.Sphere(new THREE.Vector3(), 1e9);
        mesh.count = 0;
        mesh.visible = false;
        contentGroup.add(mesh);
        const owners: Rec[] = [];
        if (pickable) {
          pickables.push(mesh);
          ownersByMesh.set(mesh, owners);
        }
        made.push({ mesh, fade, emis, owners });
      }
      return { insts, buckets: [made[0], made[1]] };
    };

    /** Set once stepFolders exists (after the buffer writers); rebuild fills the picks through it. */
    const stepRef: { current: ((dt: number) => void) | null } = { current: null };
    /** The points the home view centres on (set by each rebuild, reused when the stage is resized). */
    let homePts: THREE.Vector3[] = [];
    const rebuild = (root: FNode | null) => {
      const firstRoot = lastRootRef.current === null && root !== null;
      lastRootRef.current = root;
      clearContent();
      if (!root) {
        setCounts({ tiles: 0, progs: 0, ribbons: 0 });
        cbRef.current.onTiles([]);
        return;
      }
      const metric = metricRef.current;
      const sel = selectedRef.current;

      // 1. Top-level folders on the 2D Map's treemap: one layout of the whole tree with the same settings and
      //    This PC's floor (a quiet drive keeps its tile). Each tile is the folder's footprint.
      // 3D keeps the 2D Map's pads between tiles but not its header band: the folder's label is on its tab.
      const tree = layoutTree(root, LAYOUT_W, LAYOUT_D, MAP_PAD);
      const area = (n: FNode) => {
        const r = tree.get(n);
        return r ? (r.x1 - r.x0) * (r.y1 - r.y0) : 0;
      };
      const top = (root.c && root.c.length ? root.c : [root])
        .filter((n) => tree.has(n))
        .sort((a, b) => area(b) - area(a))
        .slice(0, MAX_TOP);
      const maxSize = Math.max(1, ...top.map((n) => weightOf(n)));
      // Footprint of every tile (an open folder is its tile): its box centre is the home target.
      let minX = Infinity, maxX = -Infinity, minZ = Infinity, maxZ = -Infinity;
      for (const n of top) {
        const r = tree.get(n);
        if (!r) continue;
        const cx = (r.x0 + r.x1) / 2 / TREE_PX - BOARD_W / 2;
        const cz = (r.y0 + r.y1) / 2 / TREE_PX - BOARD_D / 2;
        const w = (r.x1 - r.x0) / TREE_PX;
        const d = (r.y1 - r.y0) / TREE_PX;
        minX = Math.min(minX, cx - w / 2); maxX = Math.max(maxX, cx + w / 2);
        minZ = Math.min(minZ, cz - d / 2); maxZ = Math.max(maxZ, cz + d / 2);
        if (n.f) buildSheet(ZERO, "", n, cx, cz, w, d, maxSize, 0.3, 1, sel);
        else buildFolder(contentGroup, ZERO, "", n, cx, cz, w, d, 1, maxSize, metric, sel, tree);
      }
      if (!Number.isFinite(minX)) { minX = maxX = minZ = maxZ = 0; }
      TGT_HOME.set((minX + maxX) / 2, 0, (minZ + maxZ) / 2);
      // The home view centres on what is drawn: the back covers of the folders shown at the top two levels.
      homePts = recs.filter((r) => !r.isFile && r.depth <= 2).flatMap((r) => r.extent);
      const extX = (maxX - minX) / 2;
      const extZ = (maxZ - minZ) / 2;
      // The parts: one InstancedMesh per part and bucket, built now that every instance of the tree is known.
      parts = [
        makePart(bodyInsts.back, P.cover, dark ? 0.8 : 0.85, 0.02, true),
        // The lid is double-sided because the diff against the baseline is smaller this way (front faces only: 0.07-0.18%
        // of pixels, on the stat text on the lid tops; double-sided: 0-0.03%). The winding of the lid is correct (see the report).
        makePart(bodyInsts.lid, P.lid, dark ? 0.8 : 0.85, 0.02, true, THREE.DoubleSide),
        makePart(bodyInsts.paper, P.box, 0.95, 0, false),
        makePart(bodyInsts.sheet, P.sheet, 0.9, 0.02, true),
      ];
      // Fill the new parts' instance state now (not at the next frame), so a click before that frame still picks.
      stepRef.current?.(0);
      homeKRef.current = homeScale(extX + HOME_MARGIN, extZ + HOME_MARGIN, BOARD_W / 2, BOARD_D / 2);
      if (cameraRef.current) {
        homeKRef.current = fitHomeK(cameraRef.current, extX + HOME_MARGIN, extZ + HOME_MARGIN, homeKRef.current);
        homeBaseKRef.current = homeKRef.current;
        homeKRef.current = fitBand(cameraRef.current, homePts, homeKRef.current, freeBand(hostRef.current?.closest<HTMLElement>(".m3d-wrap") ?? null), hostRef.current?.clientWidth ?? 1);
      }
      // The orbit limit must reach the home distance, or the controls pull the camera in and the footprints clip.
      // The haze and the far plane follow the home distance too, or a backed-off view fades into the background.
      const homeDist = homeCam(homeKRef.current).distanceTo(TGT_HOME);
      if (controlsRef.current) controlsRef.current.maxDistance = Math.max(120, homeDist * 1.25);
      if (cameraRef.current) {
        cameraRef.current.far = Math.max(520, homeDist * 3);
        cameraRef.current.updateProjectionMatrix();
      }
      if (scene.fog instanceof THREE.Fog) {
        scene.fog.near = Math.max(110, homeDist);
        scene.fog.far = Math.max(240, homeDist * 2.2);
      }
      if (firstRoot && cameraRef.current && controlsRef.current) {
        cameraRef.current.position.copy(homeCam(homeKRef.current));
        controlsRef.current.target.copy(TGT_HOME);
        controlsRef.current.update();
      }

      // 2. Folder labels on the tab and front panel: the largest folders (depth 1 and 2), capped. A label is
      //    reused across rebuilds; one no longer picked is disposed.
      const cands = recs.filter((r) => !r.isFile && r.depth <= 2);
      const picked = pickLabels(cands.map((r) => r.size), LABEL_CAP);
      const labelled = new Set<string>();
      cands.forEach((r, i) => {
        if (!picked.has(i)) return;
        labelled.add(r.key);
        let L = folderLabels.get(r.key);
        if (!L) {
          L = { front: makeFace() };
          folderLabels.set(r.key, L);
        }
        // Folder names on the tabs are DOM pills (upright, on a theme surface, so they read on any background): the drive tabs and the big folders inside them.
        const stats = statParts(r.node, metric);
        L.front.text = stats[0];
        L.front.alts = stats.slice(1);
        L.front.ink = inkFor(r.frontPanel ?? [0, 0, 0]).ink;
        L.front.sig = L.front.text + "|" + L.front.alts.join("/") + "|" + L.front.ink.join(",");
                if (r.tabAnchor && r.tabSpot) {
          const nameEl = document.createElement("div");
          const unresolvedFolder = isUnresolvedPath(r.node.p ?? "") || r.node.n === UNRESOLVED_ROOT;
          nameEl.className = unresolvedFolder ? "m3d-lbl m3d-top m3d-unresolved" : "m3d-lbl m3d-top";
          const nameText = document.createElement("span");
          nameText.textContent = unresolvedNodeLabel(r.node.n || r.node.p, r.node.p);
          nameEl.appendChild(nameText);
          // An open folder's speed: a second line on its name pill (its front stat lies under the lid).
          const statLine = document.createElement("span");
          statLine.className = "m3d-stat-line";
          statLine.textContent = statParts(r.node, metric)[0] ?? "";
          statLine.style.display = "none";
          nameEl.appendChild(statLine);
          r.statLine = statLine;
          const nameObj = new CSS2DObject(nameEl);
          nameObj.position.set(r.tabSpot.x, r.tabSpot.y + 0.3, r.tabSpot.z);
          r.tabAnchor.add(nameObj);
          labelObjs.push(nameObj);
          nameObj.visible = false;
          // Above every program label in the overlap pass: a folder name is never hidden by a program.
          labelEntries.push({ obj: nameObj, prio: 1e18 + (r.size || 0), owner: r.owner });
          labelsDirty = true;
        }
        if (r.pivot && r.frontSpot) placeFace(L.front, r.pivot, r.frontSpot);
        r.lidMats.push(L.front.mat);
      });
      for (const [k, L] of folderLabels) {
        if (labelled.has(k)) continue;
        disposeFolderLabel(L);
        folderLabels.delete(k);
      }

      // 3. Program pads along the back edge.
      const progs = [...progsRef.current.values()]
        .sort((a, b) => b.r + b.w - (a.r + a.w))
        .slice(0, MAX_PROGS);
      const padPos = new Map<string, THREE.Vector3>();
      for (const pr of progs) {
        const pos = padFor(pr.name);
        if (!pos) continue;
        padPos.set(pr.name, pos);
        const isW = pr.w > pr.r;
        const hex = isW ? (dark ? "#fcc83c" : "#d97706") : dark ? "#38e0f8" : "#0891b2";
        const padMesh = new THREE.Mesh(
          padGeo,
          mat(new THREE.MeshStandardMaterial({ color: padLit, emissive: new THREE.Color(hex).multiplyScalar(dark ? 0.25 : 0.1), roughness: 0.3, metalness: 0.35 })),
        );
        padMesh.position.copy(pos);
        contentGroup.add(padMesh);
        pickables.push(padMesh);
        padNameByObj.set(padMesh, pr.name);
        const pel = document.createElement("div");
        pel.className = isUnresolvedProgram(pr.name) ? "m3d-lbl m3d-prog m3d-unresolved" : "m3d-lbl m3d-prog";
        const pname = document.createElement("span");
        pname.className = "m3d-name";
        pname.textContent = programLabel(pr.name);
        const pstat = document.createElement("span");
        pstat.className = "m3d-stat";
        // Name plus one figure: the program's speed now (its bytes over the last PAD_RATE_MS).
        pstat.textContent = fmtRate(rollingRate(pr.samples, Date.now()));
        pel.append(pname, pstat);
        const plbl = new CSS2DObject(pel);
        plbl.position.set(pos.x, pos.y + 1.2, pos.z);
        contentGroup.add(plbl);
        labelObjs.push(plbl);
        plbl.visible = false;
        labelEntries.push({ obj: plbl, prio: pr.r + pr.w + 1 });
        labelsDirty = true;
      }

      // 4. Flow ribbons: one per folder-and-program pair (window bytes from node.pr, plus live feed bytes).
      let ribbonCount = 0;
      if (showFlowRef.current) {
        // A pair's bytes are what it moved in the window (node.pr); its speed is the live rate of its feed targets.
        const pairs = new Map<string, { rec: Rec; prog: string; bytes: number; speed: number }>();
        const addPair = (rec: Rec, prog: string, bytes: number, speed: number) => {
          const k = rec.key + "|" + prog;
          const cur = pairs.get(k) ?? { rec, prog, bytes: 0, speed: 0 };
          cur.bytes += bytes;
          cur.speed += speed;
          pairs.set(k, cur);
        };
        for (const rec of recs) {
          if (rec.isFile) continue;
          for (const [prog, r, wv] of rec.node.pr || []) {
            if (padPos.has(prog)) addPair(rec, prog, r + wv, 0);
          }
        }
        for (const pr of progsRef.current.values()) {
          if (!padPos.has(pr.name)) continue;
          for (const [tk, st] of pr.targets) {
            const hit = ancestorKeys(tk)
              .map((k) => anchorByKey.get(k))
              .find((r) => r && !r.isFile);
            if (hit) addPair(hit, pr.name, 0, rollingRate(st.samples, Date.now()));
          }
        }
        const maxBytes = Math.max(1, ...[...pairs.values()].map((p) => p.bytes));
        const maxSpeed = Math.max(1, ...[...pairs.values()].map((p) => p.speed));
        for (const p of pairs.values()) {
          const pos = padPos.get(p.prog);
          if (!pos) continue;
          if (p.bytes + p.speed <= 0) continue;
          const width = ribbonWidth(p.speed, maxSpeed, p.bytes, maxBytes);
          const pts: Pt[] = arcPoints(
            { x: p.rec.top.x, y: p.rec.top.y, z: p.rec.top.z },
            { x: pos.x, y: pos.y, z: pos.z },
            2.5 + Math.hypot(pos.x - p.rec.top.x, pos.z - p.rec.top.z) * 0.08,
            24,
          );
          const strip = ribbonStrip(pts, new Array(pts.length).fill(width));
          const geo = new THREE.BufferGeometry();
          geo.setAttribute("position", new THREE.BufferAttribute(strip.positions, 3));
          geo.setIndex(new THREE.BufferAttribute(strip.indices, 1));
          disposables.push(geo);
          const isW = (p.rec.node.wb || 0) > (p.rec.node.rb || 0);
          // Unresolved folder or program: neutral (the muted token), never a read or write color.
          const neutral = isUnresolvedPath(p.rec.node.p ?? "") || isUnresolvedProgram(p.prog);
          const hex = neutral ? (dark ? MUTED_HEX.dark : MUTED_HEX.light) : isW ? (dark ? "#fcc83c" : "#d97706") : dark ? "#38e0f8" : "#0891b2";
          const liveRate = p.speed;
          const ribbon = new THREE.Mesh(
            geo,
            mat(
              new THREE.MeshBasicMaterial({
                color: hex,
                transparent: true,
                opacity: 0.14 + 0.45 * speedLevel(liveRate),
                side: THREE.DoubleSide,
                depthWrite: false,
              }),
            ),
          );
          contentGroup.add(ribbon);
          ribbonCount++;
        }
      }

      cbRef.current.onTiles(recs.filter((r) => !r.isFile).map((r) => r.node));
      setCounts({ tiles: recs.filter((r) => !r.isFile).length, progs: padPos.size, ribbons: ribbonCount });
    };
    rebuildRef.current = rebuild;

    // Dots: spawned from feed events, from the folder or file to its program pad (reads) or back (writes).
    const spawn = (evs: FeedEv[]) => {
      if (reducedMotionRef.current || !showFlowRef.current) return;
      let budget = 28;
      for (const ev of evs) {
        if (budget <= 0 || dots.length >= MAX_DOTS) break;
        if (!ev.p || !ev.pr) continue;
        const name = ev.pr.trim();
        const anchor = anchorRec(ev.p);
        if (!anchor) continue;
        const pos = padFor(name);
        if (!pos) continue;
        if (Math.random() > 0.5) continue;
        const a = anchor.top;
        const mid = a.clone().lerp(pos, 0.5);
        mid.y += 2.5 + a.distanceTo(pos) * 0.1;
        const write = ev.op === "write" || ev.op === "create" || ev.op === "delete";
        const col: RGB = write ? (dark ? [251, 176, 36] : [217, 119, 6]) : dark ? [34, 211, 238] : [8, 145, 178];
        dots.push({
          curve: new THREE.QuadraticBezierCurve3(a.clone(), mid, pos.clone()),
          t: 0,
          speed: 0.55 + Math.random() * 0.45,
          write,
          col,
        });
        budget--;
      }
    };
    spawnRef.current = spawn;

    // Calm rebuild throttle so folders stay steady while the feed runs.
    let pendingRoot: FNode | null = null;
    let lastBuildAt = 0;
    let buildTimer: ReturnType<typeof setTimeout> | null = null;
    const unsub = subscribe((root) => {
      pendingRoot = root;
      const now = performance.now();
      if (now - lastBuildAt >= 1400 || !lastRootRef.current) {
        lastBuildAt = now;
        rebuild(root);
      } else if (!buildTimer) {
        buildTimer = setTimeout(() => {
          buildTimer = null;
          lastBuildAt = performance.now();
          rebuild(pendingRoot);
        }, 1400 - (now - lastBuildAt));
      }
    });

    // Flights: a smooth move of the camera and its target (double-click a folder, Home or R).
    let flight: { t: number; dur: number; fromCam: THREE.Vector3; toCam: THREE.Vector3; fromTgt: THREE.Vector3; toTgt: THREE.Vector3 } | null = null;
    const flyTo = (target: THREE.Vector3, camDist?: number) => {
      const off = camera.position.clone().sub(controls.target);
      const dist = camDist ?? Math.min(Math.max(off.length(), 8), 20);
      if (off.lengthSq() < 1e-6) off.set(0, 0.5, 1);
      const toCam = target.clone().add(off.normalize().multiplyScalar(dist));
      flight = { t: 0, dur: 0.9, fromCam: camera.position.clone(), toCam, fromTgt: controls.target.clone(), toTgt: target.clone() };
    };
    const flyHome = () => {
      flight = { t: 0, dur: 0.9, fromCam: camera.position.clone(), toCam: homeCam(homeKRef.current), fromTgt: controls.target.clone(), toTgt: TGT_HOME.clone() };
    };

    const raycaster = new THREE.Raycaster();
    const pointer = new THREE.Vector2();
    const visibleChain = (o: THREE.Object3D): boolean => {
      for (let c: THREE.Object3D | null = o; c && c !== contentGroup; c = c.parent) {
        if (!c.visible) return false;
      }
      return true;
    };
    /** What is under the pointer: a folder or sheet (its rec), or a program pad (its name). */
    type Target = { rec: Rec } | { pad: string };
    const pickAt = (clientX: number, clientY: number): Target | null => {
      const rect = renderer.domElement.getBoundingClientRect();
      if (!rect.width || !rect.height) return null;
      pointer.x = ((clientX - rect.left) / rect.width) * 2 - 1;
      pointer.y = -((clientY - rect.top) / rect.height) * 2 + 1;
      raycaster.setFromCamera(pointer, camera);
      const hits = raycaster.intersectObjects(pickables, false);
      for (const h of hits) {
        // A folder part is an instance: its owner is the rec in the slot the hit instance sits in.
        const rec = ownerOf(h, ownersByMesh);
        if (rec) return { rec };
        const pad = padNameByObj.get(h.object);
        if (pad !== undefined && visibleChain(h.object)) return { pad };
      }
      return null;
    };
    let downPos = { x: 0, y: 0 };
    // Test hook (read by the performance and reachability checks): for every folder, the screen point of its tab and of
    // its body, whether that point is in the stage, and whether a pick there returns that folder.
    const probeFolders = () => {
      const rect = renderer.domElement.getBoundingClientRect();
      const out: Array<{ key: string; kind: "tab" | "body"; x: number; y: number; inStage: boolean; picked: boolean }> = [];
      for (const r of recs) {
        // Only folders that are drawn now: a folder inside a closed one is hidden and has nothing to pick.
        if (r.isFile || !r.insts.some((i) => i.visible)) continue;
        for (const [kind, p] of [["tab", r.tabPt], ["body", r.body]] as const) {
          if (!p) continue;
          const v = p.clone().project(camera);
          const x = rect.left + ((v.x + 1) / 2) * rect.width;
          const y = rect.top + ((1 - v.y) / 2) * rect.height;
          const inStage = v.z < 1 && Math.abs(v.x) <= 1 && Math.abs(v.y) <= 1;
          const hit = inStage ? pickAt(x, y) : null;
          out.push({ key: r.key, kind, x: x - rect.left, y: y - rect.top, inStage, picked: !!hit && "rec" in hit && hit.rec.key === r.key });
        }
      }
      return out;
    };
    (window as unknown as { __map3dProbe?: () => unknown }).__map3dProbe = () => ({ folders: probeFolders(), stage: { w: renderer.domElement.clientWidth, h: renderer.domElement.clientHeight }, camAspect: camera.aspect, homeK: homeKRef.current, fit: lastFit, target: [TGT_HOME.x, TGT_HOME.z] });

    const onPointerDown = (e: PointerEvent) => {
      downPos = { x: e.clientX, y: e.clientY };
    };
    const onPointerMove = (e: PointerEvent) => {
      const t = pickAt(e.clientX, e.clientY);
      const rec = t && "rec" in t ? t.rec : null;
      if (hoverKeyRef.current !== (rec ? rec.owner : null)) labelsDirty = true;
      hoverKeyRef.current = rec ? rec.owner : null;
      renderer.domElement.style.cursor = t ? "pointer" : "grab";
      cbRef.current.onHover(rec ? rec.node : null, e.clientX, e.clientY);
    };
    const onPointerLeave = () => {
      if (hoverKeyRef.current !== null) labelsDirty = true;
      hoverKeyRef.current = null;
      cbRef.current.onHover(null, 0, 0);
    };
    const onClick = (e: MouseEvent) => {
      if (Math.hypot(e.clientX - downPos.x, e.clientY - downPos.y) > 6) return;
      const t = pickAt(e.clientX, e.clientY);
      if (!t) {
        cbRef.current.onSelect(null);
        return;
      }
      if ("pad" in t) {
        cbRef.current.onProc(t.pad);
        return;
      }
      cbRef.current.onSelect(t.rec.node);
    };
    const onDblClick = (e: MouseEvent) => {
      const t = pickAt(e.clientX, e.clientY);
      const act = doubleClickAction(t, focusRef.current);
      if (act.kind === "up") {
        // Double-click on the floor, or on the folder being viewed, goes back out a level.
        cbRef.current.onUp();
        return;
      }
      if (act.kind === "none" || !t || !("rec" in t)) return;
      if (act.kind === "open") {
        cbRef.current.onOpen(t.rec.node);
        return;
      }
      flyTo(t.rec.top);
      cbRef.current.onActivate(t.rec.node);
    };
    const onCtx = (e: MouseEvent) => {
      e.preventDefault();
      if (lookMoved) {
        lookMoved = false;
        return;
      }
      const t = pickAt(e.clientX, e.clientY);
      if (t && "rec" in t) cbRef.current.onContext(t.rec.node, e.clientX, e.clientY);
      else cbRef.current.onEmptyContext(e.clientX, e.clientY);
    };

    // Right-drag look: turns the view in place from the camera (yaw and a limited tilt).
    // Right-drag no longer pans (OrbitControls right button is off). A right click without a drag still opens the menu.
    let lookFrom: { x: number; y: number } | null = null;
    let lookMoved = false;
    controls.mouseButtons.RIGHT = null;
    const onLookDown = (e: PointerEvent) => {
      if (e.button === 2) {
        lookFrom = { x: e.clientX, y: e.clientY };
        lookMoved = false;
      }
    };
    const onLookMove = (e: PointerEvent) => {
      if (!lookFrom) return;
      const dx = e.clientX - lookFrom.x;
      const dy = e.clientY - lookFrom.y;
      lookFrom = { x: e.clientX, y: e.clientY };
      if (Math.hypot(dx, dy) > 3) lookMoved = true;
      const up = new THREE.Vector3(0, 1, 0);
      const dir = controls.target.clone().sub(camera.position);
      dir.applyAxisAngle(up, -dx * 0.004);
      const side = new THREE.Vector3().crossVectors(dir, up).normalize();
      const tilt = dir.clone().applyAxisAngle(side, -dy * 0.004);
      if (Math.abs(tilt.clone().normalize().y) < 0.95) dir.copy(tilt);
      controls.target.copy(camera.position).add(dir);
      controls.update();
    };
    const onLookUp = (e: PointerEvent) => {
      if (e.button === 2) lookFrom = null;
    };

    const dom = renderer.domElement;
    dom.addEventListener("pointerdown", onLookDown);
    dom.addEventListener("pointermove", onLookMove);
    window.addEventListener("pointerup", onLookUp);
    dom.addEventListener("pointerdown", onPointerDown);
    dom.addEventListener("pointermove", onPointerMove);
    dom.addEventListener("pointerleave", onPointerLeave);
    dom.addEventListener("click", onClick);
    dom.addEventListener("dblclick", onDblClick);
    dom.addEventListener("contextmenu", onCtx);

    // Keys: WASD move on the floor, Q/E down and up, Shift for speed, Home or R to reset.
    // Ignored while typing in a field. Backspace is handled once, in App.tsx (go up a level).
    const keys = new Set<string>();
    const onKeyDown = (e: KeyboardEvent) => {
      const t = e.target as HTMLElement | null;
      if (t && (t.tagName === "INPUT" || t.tagName === "TEXTAREA" || t.tagName === "SELECT" || t.isContentEditable)) return;
      if (e.altKey || e.ctrlKey || e.metaKey) return;
      const k = e.key.toLowerCase();
      if (k === "home" || k === "r") {
        e.preventDefault();
        flyHome();
        return;
      }
      if (k === "shift") keys.add("shift");
      else if (k.length === 1 && "wasdqe".includes(k)) keys.add(k);
    };
    const onKeyUp = (e: KeyboardEvent) => {
      const k = e.key.toLowerCase();
      keys.delete(k);
      if (k === "shift") keys.delete("shift");
    };
    const onBlur = () => keys.clear();
    window.addEventListener("keydown", onKeyDown);
    window.addEventListener("keyup", onKeyUp);
    window.addEventListener("blur", onBlur);

    const onResize = () => {
      const w = Math.max(1, host.clientWidth);
      const h = Math.max(1, host.clientHeight);
      camera.aspect = w / h;
      camera.updateProjectionMatrix();
      // A short stage (under 600 px) puts the key on one line; the flag lets the CSS do that.
      const wrapEl = host.closest<HTMLElement>(".m3d-wrap");
      if (wrapEl) {
        if (h < SHORT_STAGE_PX) wrapEl.dataset.short = "";
        else delete wrapEl.dataset.short;
      }
      renderer.setSize(w, h);
      labelRenderer.setSize(w, h);
      // Recompute the home fit scale for the new aspect/overlays using a cloned camera,
      // without resetting the user's current orbit position or target.
      if (homePts.length) {
        homeKRef.current = fitBand(camera, homePts, homeBaseKRef.current, freeBand(host.closest<HTMLElement>(".m3d-wrap")), w);
      }
    };
    // Deferred to the next frame: the handler can change the overlays' sizes (the short key), and resizing an observed
    // element inside its own callback makes the browser report a ResizeObserver loop.
    let roFrame = 0;
    const ro = new ResizeObserver(() => {
      cancelAnimationFrame(roFrame);
      roFrame = requestAnimationFrame(onResize);
    });
    ro.observe(host);
    // The home view depends on the overlays' sizes too (the band they leave free). They can change size, or get
    // their size after the first build (the view may start hidden), so they are observed as well.
    host.closest<HTMLElement>(".m3d-wrap")?.querySelectorAll<HTMLElement>(".m3d-hint, .m3d-hud, .m3d-key").forEach((el) => ro.observe(el));

    /** Sets a material's opacity for a fade. Transparency is switched on once, when a fade below 1 first needs it. */
    const setFade = (m: FadeMat, a: number) => {
      if (m.opacity === a) return;
      m.opacity = a;
      if (a < 1 && !m.transparent) {
        m.transparent = true;
        m.depthWrite = false;
        m.needsUpdate = true;
      }
    };

    const _m = new THREE.Matrix4();
    const _q = new THREE.Quaternion();
    const _hingeAxis = new THREE.Vector3(1, 0, 0);
    /** Writes a bucket's slots: slot k is the instance at index slots[k]. */
    const writeBucket = (b: Bucket, slots: number[], insts: Inst[]) => {
      const mesh = b.mesh;
      mesh.count = slots.length;
      mesh.visible = slots.length > 0;
      b.owners.length = 0;
      slots.forEach((ii, k) => {
        const ins = insts[ii];
        if (ins.hinge && ins.scale) _m.compose(ins.hinge, _q.setFromAxisAngle(_hingeAxis, ins.open * LID_OPEN_RAD), ins.scale);
        else if (ins.m) _m.copy(ins.m);
        mesh.setMatrixAt(k, _m);
        mesh.setColorAt(k, ins.color);
        b.fade.setX(k, ins.fade);
        b.emis.setXYZ(k, ins.emis.r, ins.emis.g, ins.emis.b);
        b.owners[k] = ins.rec;
      });
      mesh.instanceMatrix.needsUpdate = true;
      if (mesh.instanceColor) mesh.instanceColor.needsUpdate = true;
      b.fade.needsUpdate = true;
      b.emis.needsUpdate = true;
    };
    /** Rewrites a part's buckets only when an instance's state changed this frame. */
    const syncPart = (p: Part) => {
      const dirty = p.insts.some((ins) => ins.visible !== ins.seen.visible || ins.sticky !== ins.seen.sticky || ins.open !== ins.seen.open || ins.fade !== ins.seen.fade);
      if (!dirty) return;
      const plan = planBuckets(p.insts);
      writeBucket(p.buckets[0], plan.opaque, p.insts);
      writeBucket(p.buckets[1], plan.faded, p.insts);
      for (const ins of p.insts) ins.seen = { visible: ins.visible, sticky: ins.sticky, open: ins.open, fade: ins.fade };
    };

    let raf = 0;
    let labelTimer = 0;
    // This effect runs before App sets the document's theme, so the panel color read above can be the previous
    // theme's. The first frame runs after that, so the floor, background and fog take the current theme here.
    let themeChecked = false;
    const tmpV = new THREE.Vector3();
    /** Per-frame folder state: open amounts, lids, fades and visibility of every instance, then the buffers. */
    const stepFolders = (dt: number) => {
    // Folders open and close: closed until hovered or flown close (so each reads as a folder); the lid lifts when open.
    // A folder's contents fade with its open amount (times the fade it sits in). Recs are built parents first.
    if (openMapRef.current.size > 4000) openMapRef.current.clear();
    const contentFade = new Map<string, number>();
    // Whether a folder's parts are drawn: its parent's parts are drawn and the parent's contents are shown.
    const bodyOn = new Map<string, boolean>();
    const contentsOn = new Map<string, boolean>();
    for (const r of recs) {
      const pf = r.fadeParent ? contentFade.get(r.fadeParent) ?? 1 : 1;
      const on = r.fadeParent ? (bodyOn.get(r.fadeParent) ?? true) && (contentsOn.get(r.fadeParent) ?? true) : true;
      if (r.pivot) {
        const near = camera.position.distanceTo(r.top) < OPEN_RANGE;
        const hovered = hoverKeyRef.current === r.owner;
        const target = r.depth === 1 ? 1 : hovered || near ? 1 : 0;
        const cur = openMapRef.current.get(r.key) ?? (r.depth === 1 ? 1 : 0);
        const next = easeOpen(cur, target, dt);
        openMapRef.current.set(r.key, next);
        // The lid swings up on its front fold; it fades from 60 degrees and is not drawn at open.
        r.pivot.rotation.x = next * LID_OPEN_RAD;
        const la = lidAlpha(next);
        for (const m of r.lidMats) setFade(m, pf * la);
        if (r.statLine) r.statLine.style.display = next > 0.5 ? "" : "none";
        if (r.contents) r.contents.visible = contentsShown(next);
        contentFade.set(r.key, contentOpacity(next, pf));
        bodyOn.set(r.key, on);
        contentsOn.set(r.key, contentsShown(next));
        for (const ins of r.insts) {
          if (ins.role === "lid") {
            // The lid also fades out as it lifts, and is not drawn when open.
            ins.visible = on && la > 0;
            ins.fade = pf * la;
            ins.open = next;
          } else if (ins.role === "paper") {
            // The paper stack fades out as the contents fade in.
            ins.visible = on;
            ins.fade = (1 - next) * pf;
          } else {
            ins.visible = on;
            ins.fade = pf;
          }
        }
      } else {
        for (const ins of r.insts) {
          ins.visible = on;
          ins.fade = pf;
        }
      }
      for (const m of r.fadeMats) setFade(m, pf);
      // Faded now: drawn in the transparent bucket (no depth write, drawn after the opaque ones). Back at full opacity, opaque again.
      for (const ins of r.insts) ins.sticky = ins.fade < 1;
    }
    for (const p of parts) syncPart(p);
    };
    stepRef.current = stepFolders;

    let prevT = performance.now();
    const renderLoop = (now: number) => {
      raf = requestAnimationFrame(renderLoop);
      const dt = Math.min(0.1, (now - prevT) / 1000);
      prevT = now;
      if (!themeChecked) {
        themeChecked = true;
        const c = panelColor(dark);
        floorMat.color.copy(c);
        scene.background = c;
        { const hd = homeCam(homeKRef.current).distanceTo(TGT_HOME); scene.fog = new THREE.Fog(c, Math.max(110, hd), Math.max(240, hd * 2.2)); }
      }

      if (flight) {
        flight.t = Math.min(1, flight.t + dt / flight.dur);
        const u = flight.t * flight.t * (3 - 2 * flight.t);
        camera.position.lerpVectors(flight.fromCam, flight.toCam, u);
        controls.target.lerpVectors(flight.fromTgt, flight.toTgt, u);
        if (flight.t >= 1) flight = null;
      } else if (keys.size) {
        const dist = Math.max(1, camera.position.distanceTo(controls.target));
        const fwd = controls.target.clone().sub(camera.position);
        fwd.y = 0;
        if (fwd.lengthSq() < 1e-6) fwd.set(0, 0, -1);
        fwd.normalize();
        const right = new THREE.Vector3().crossVectors(fwd, new THREE.Vector3(0, 1, 0)).normalize();
        const mv = new THREE.Vector3();
        if (keys.has("w")) mv.add(fwd);
        if (keys.has("s")) mv.sub(fwd);
        if (keys.has("d")) mv.add(right);
        if (keys.has("a")) mv.sub(right);
        if (keys.has("e")) mv.y += 1;
        if (keys.has("q")) mv.y -= 1;
        if (mv.lengthSq() > 0) {
          mv.normalize().multiplyScalar((0.55 * dist + 4) * (keys.has("shift") ? 2.5 : 1) * dt);
          camera.position.add(mv);
          controls.target.add(mv);
        }
      }

      stepFolders(dt);

      // Folder labels: redrawn at most once a second, and only when the text they show has changed.
      for (const L of folderLabels.values()) {
        const f = L.front;
        if (labelDue(f.drawn, f.sig, now)) {
          f.drawn = { text: f.sig, at: now };
          drawFace(f);
        }
      }

      // Program pad labels (DOM): hide any that would overlap a busier one on screen. Checked about 5 times a second.
      labelTimer += dt;
      if (labelTimer > 0.2 || labelsDirty) {
        labelTimer = 0;
        labelsDirty = false;
        const W = Math.max(1, host.clientWidth);
        const H = Math.max(1, host.clientHeight);
        const wrapEl = host.closest<HTMLElement>(".m3d-wrap");
        const band = labelBandPx(wrapEl, H);
        const bandArea = W * Math.max(0, band.b - band.t);
        const hovered = hoverKeyRef.current;
        const focused = focusKeyRef.current;
        const items = labelEntries.map((e) => {
          const p = e.obj.getWorldPosition(tmpV).project(camera);
          const size = labelSize(e.obj.element as HTMLElement, wrapEl);
          return {
            x: ((p.x + 1) / 2) * W,
            y: ((1 - p.y) / 2) * H,
            // Rounded up, so the gap is measured between the drawn edges (never under the 4 px gap).
            w: Math.ceil(size.w),
            h: Math.ceil(size.h),
            prio: e.prio,
            // The hovered folder's pill is shown first, whatever the budget says.
            force: (hovered !== null && e.owner === hovered) || (focused !== null && e.owner === focused),
            // The label's own visibility is what this pass sets, so only its parents decide whether it can show.
            front: p.z > -1 && p.z < 1 && (!e.obj.parent || visibleChain(e.obj.parent)),
          };
        });
        const shown = pickVisibleLabels(items, { cover: LABEL_COVER_MAX, bandArea });
        labelEntries.forEach((e, i) => {
          e.obj.visible = shown.has(i);
        });
      }

      // Data dots move from the folder to the program (reads) or back (writes).
      for (let i = dots.length - 1; i >= 0; i--) {
        dots[i].t += dt * dots[i].speed;
        if (dots[i].t >= 1) dots.splice(i, 1);
      }
      for (let i = 0; i < MAX_DOTS; i++) {
        if (i < dots.length) {
          const d = dots[i];
          const p = d.curve.getPoint(d.write ? 1 - d.t : d.t);
          dotPos[i * 3] = p.x;
          dotPos[i * 3 + 1] = p.y;
          dotPos[i * 3 + 2] = p.z;
          dotCol[i * 3] = d.col[0] / 255;
          dotCol[i * 3 + 1] = d.col[1] / 255;
          dotCol[i * 3 + 2] = d.col[2] / 255;
        } else {
          dotPos[i * 3 + 1] = -1000;
        }
      }
      dotPosAttr.needsUpdate = true;
      dotColAttr.needsUpdate = true;

      controls.update();
      renderer.render(scene, camera);
      // The WebGL draw calls of the last frame (renderer.info), read by the performance checks.
      (window as unknown as { __map3dCalls?: number }).__map3dCalls = renderer.info.render.calls;
      labelRenderer.render(scene, camera);
    };
    raf = requestAnimationFrame(renderLoop);

    return () => {
      cancelAnimationFrame(raf);
      if (buildTimer) clearTimeout(buildTimer);
      unsub();
      spawnRef.current = null;
      ro.disconnect();
      cancelAnimationFrame(roFrame);
      dom.removeEventListener("pointerdown", onLookDown);
      dom.removeEventListener("pointermove", onLookMove);
      window.removeEventListener("pointerup", onLookUp);
      dom.removeEventListener("pointerdown", onPointerDown);
      dom.removeEventListener("pointermove", onPointerMove);
      dom.removeEventListener("pointerleave", onPointerLeave);
      dom.removeEventListener("click", onClick);
      dom.removeEventListener("dblclick", onDblClick);
      dom.removeEventListener("contextmenu", onCtx);
      window.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("keyup", onKeyUp);
      window.removeEventListener("blur", onBlur);
      clearContent();
      for (const L of folderLabels.values()) disposeFolderLabel(L);
      folderLabels.clear();
      labelPlane.dispose();
      floorGeo.dispose();
      floorMat.dispose();
      padGeo.dispose();
      dotGeo.dispose();
      dotMat.dispose();
      dotTex.dispose();
      controls.dispose();
      renderer.dispose();
      // dispose() frees buffers but keeps the WebGL context alive until GC; a view switch leaked one per visit.
      renderer.forceContextLoss();
      renderer.domElement.remove();
      labelRenderer.domElement.remove();
      rebuildRef.current = null;
    };
  }, [theme, subscribe]);

  return (
    <div className="m3d-wrap" role="region" aria-label="3D map of folders and data flow">
      <div className="m3d-canvas" ref={hostRef} />
      <div className="m3d-toprow">
      <div className="m3d-hint" title="Double-click a folder to go in. Backspace or double-click the floor to go out.">Double-click to go in · Backspace out</div>
      <div className="m3d-hud">
        <div className="m3d-hud-group">
          <span className="m3d-hud-lbl">Folder height</span>
          <div className="seg small" role="group" aria-label="3D folder height">
            <button type="button" className={heightMetric === "io" ? "on" : ""} onClick={() => setHeightMetric("io")}>I/O</button>
            <button type="button" className={heightMetric === "wear" ? "on" : ""} onClick={() => setHeightMetric("wear")}>Wear</button>
            <button type="button" className={heightMetric === "flat" ? "on" : ""} onClick={() => setHeightMetric("flat")}>Flat</button>
          </div>
        </div>
        <button type="button" className={"btn" + (showFlow ? " active" : "")} onClick={() => setShowFlow((v) => !v)}>
          Data flow {showFlow ? "On" : "Off"}
        </button>
        <div className="m3d-hud-group">
          <span className="m3d-hud-lbl">Camera</span>
          <div className="seg small" role="group" aria-label="3D camera preset">
            <button type="button" className={camPreset === "spatial" ? "on" : ""} onClick={() => applyCamera("spatial")}>Spatial 3D</button>
            <button type="button" className={camPreset === "top" ? "on" : ""} onClick={() => applyCamera("top")}>Top-down</button>
          </div>
        </div>
        {focus && (
          <button type="button" className="btn" onClick={onUp}>↑ Up</button>
        )}
      </div>
      </div>
      <div className="m3d-key" role="group" aria-label="3D map key">
        <div className="m3d-key-sec">
          <span className="m3d-key-title">Flow</span>
          <span><i className="m3d-dot read" />Read<span className="m3d-key-long"> (folder to program)</span></span>
          <span><i className="m3d-dot write" />Write<span className="m3d-key-long"> (program to folder)</span></span>
        </div>
        <div className="m3d-key-sec" title={`size: ${keyInfo.sizeText}; colour: ${keyInfo.colorMode === "rw" ? "reads vs writes" : "speed now"}`}>
          <span className="m3d-key-title">Folders</span>
          <span className="dim m3d-key-long">{keyInfo.sizeText}</span>
          <span className="dim m3d-key-long">colour: {keyInfo.colorMode === "rw" ? "reads vs writes" : "speed now"}</span>
          {keyInfo.colorMode === "speed" ? (
            <>
              <span className="mono">{fmtRate(keyInfo.range[0])}</span>
              <span className="lg-bar speed" />
              <span className="mono">{fmtRate(keyInfo.range[1])}</span>
            </>
          ) : (
            <>
              <span className="read">reads</span>
              <span className="lg-bar" />
              <span className="write">writes</span>
            </>
          )}
        </div>
        <span className="m3d-key-count dim">
          {counts.tiles} folders · {counts.progs} programs · {counts.ribbons} ribbons
        </span>
      </div>
    </div>
  );
}
