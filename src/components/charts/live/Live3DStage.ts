// One three.js stage for a live 3D chart: renderer, orbit camera, a content group that is rebuilt when the data
// changes, DOM labels projected from 3D points, and the lifecycle the live charts need.
//  - renders on demand only (a frame when the view, the size or the data changes; no idle animation loop);
//  - draws nothing while the chart is off screen or the tab is hidden (IntersectionObserver + visibilitychange);
//  - resizes with its box (ResizeObserver);
//  - dispose() cancels the frame, removes observers and listeners, disposes every tracked GPU object, and releases
//    the WebGL context (forceContextLoss), so unmounting a chart frees its GPU memory.
import { fsPx } from "../../../uiTokens";
import * as THREE from "three";
import { OrbitControls } from "three/examples/jsm/controls/OrbitControls.js";
import { clampLabelRect, fitView, layoutLabels, type LabelRect } from "./stageLayout";

export interface Disposable {
  dispose(): void;
}

export interface LabelOpts {
  bold?: boolean;
  align?: "left" | "center";
  /** Collision priority: titles 2, the current-second label 3, tick labels 1 (default 0). Lower loses a clash. */
  priority?: number;
}

interface LabelEntry {
  el: HTMLElement;
  pos: THREE.Vector3;
  align: "left" | "center";
  priority: number;
  order: number;
}

export interface BuildApi {
  /** Add to the content group; everything added is disposed on the next rebuild or on dispose(). */
  group: THREE.Group;
  track<T extends Disposable>(o: T): T;
  /** A DOM label pinned to a 3D position. Labels that would overlap a higher-priority label are hidden each frame. */
  label(text: string, pos: THREE.Vector3, color: string, opts?: LabelOpts): void;
  /** Frame the camera on this data box (min and max corners in scene units). Keeps the user's view once it is framed. */
  fit(min: THREE.Vector3, max: THREE.Vector3): void;
}

export function webGL2Supported(): boolean {
  if (typeof WebGL2RenderingContext === "undefined") return false;
  try {
    const c = document.createElement("canvas");
    return !!c.getContext("webgl2");
  } catch {
    return false;
  }
}

export class Live3DStage {
  readonly renderer: THREE.WebGLRenderer;
  readonly scene = new THREE.Scene();
  readonly camera = new THREE.PerspectiveCamera(40, 1, 0.1, 200);
  readonly controls: OrbitControls;
  /** Time the last frame took to render (ms). Measured, not estimated; the harness reads it. */
  lastFrameMs = 0;
  private readonly content = new THREE.Group();
  private readonly overlay: HTMLDivElement;
  private labels: LabelEntry[] = [];
  /** Last framed box (centre and radius), so a rebuild does not reset the view unless the data moved a lot. */
  private fitted: { c: THREE.Vector3; r: number } | null = null;
  private tracked: Disposable[] = [];
  private raf = 0;
  private dirty = true;
  private visible = true;
  private disposed = false;
  private width = 1;
  private height = 1;
  private readonly ro: ResizeObserver;
  private readonly io: IntersectionObserver;
  private readonly onVis = () => this.invalidate();

  constructor(private readonly host: HTMLElement) {
    this.renderer = new THREE.WebGLRenderer({ antialias: true, alpha: true, preserveDrawingBuffer: true });
    this.renderer.setPixelRatio(Math.min(window.devicePixelRatio || 1, 2));
    this.renderer.domElement.style.display = "block";
    this.renderer.domElement.style.touchAction = "none";
    this.renderer.domElement.style.width = "100%";
    this.renderer.domElement.style.height = "100%";
    host.appendChild(this.renderer.domElement);
    this.overlay = document.createElement("div");
    this.overlay.style.cssText = `position:absolute;inset:0;pointer-events:none;overflow:hidden;font:${fsPx("xs")}px var(--font-ui, sans-serif)`;
    host.appendChild(this.overlay);
    this.scene.add(this.content);
    this.camera.position.set(-7.5, 6, 11.5);
    this.controls = new OrbitControls(this.camera, this.renderer.domElement);
    // Aim at the middle of the scene (the 3D charts are about 5 units tall), so the view fills the box.
    this.controls.target.set(0, 1.6, 0);
    this.controls.enableDamping = false;
    this.controls.addEventListener("change", () => this.invalidate());
    this.ro = new ResizeObserver(() => this.resize());
    this.ro.observe(host);
    this.io = new IntersectionObserver((es) => {
      this.visible = es.some((e) => e.isIntersecting);
      if (this.visible) this.invalidate();
    });
    this.io.observe(host);
    document.addEventListener("visibilitychange", this.onVis);
    this.resize();
  }

  /** Replace the content: old objects are disposed, then `build` adds the new ones. */
  rebuild(build: (api: BuildApi) => void) {
    if (this.disposed) return;
    this.clearContent();
    const api: BuildApi = {
      group: this.content,
      track: (o) => {
        this.tracked.push(o);
        return o;
      },
      label: (text, pos, color, opts = {}) => {
        const el = document.createElement("span");
        el.textContent = text;
        el.style.cssText = `position:absolute;left:0;top:0;white-space:nowrap;color:${color};${opts.bold ? "font-weight:600;" : ""}text-shadow:0 0 3px var(--bg-solid, #000)`;
        this.overlay.appendChild(el);
        this.labels.push({ el, pos, align: opts.align ?? "left", priority: opts.priority ?? 0, order: this.labels.length });
      },
      fit: (min, max) => this.fit(min, max),
    };
    build(api);
    this.invalidate();
  }

  /**
   * Aim the camera at the centre of a data box and back it off until the box's sphere fits. The first fit always runs;
   * later fits run only when the centre moved by half the radius or the radius changed by a quarter, so the user's
   * rotation and zoom survive the once-a-second rebuilds.
   */
  private fit(min: THREE.Vector3, max: THREE.Vector3) {
    const v = fitView([min.x, min.y, min.z], [max.x, max.y, max.z], this.camera.fov);
    const c = new THREE.Vector3(...v.target);
    const prev = this.fitted;
    if (prev && Math.abs(prev.r - v.radius) / prev.r < 0.25 && c.distanceTo(prev.c) < 0.5 * prev.r) return;
    this.fitted = { c, r: v.radius };
    const dir = this.camera.position.clone().sub(this.controls.target);
    if (dir.lengthSq() < 1e-9) dir.set(-0.6, 0.45, 0.85);
    dir.normalize().multiplyScalar(v.distance);
    this.controls.target.copy(c);
    this.camera.position.copy(c).add(dir);
    this.camera.near = Math.max(0.01, v.distance / 200);
    this.camera.far = Math.max(200, v.distance * 10);
    this.camera.updateProjectionMatrix();
    this.controls.update();
  }

  invalidate() {
    if (this.disposed) return;
    this.dirty = true;
    this.schedule();
  }

  dispose() {
    if (this.disposed) return;
    this.disposed = true;
    cancelAnimationFrame(this.raf);
    this.ro.disconnect();
    this.io.disconnect();
    document.removeEventListener("visibilitychange", this.onVis);
    this.controls.dispose();
    this.clearContent();
    this.renderer.dispose();
    this.renderer.forceContextLoss();
    this.renderer.domElement.remove();
    this.overlay.remove();
  }

  private clearContent() {
    for (const o of this.tracked) o.dispose();
    this.tracked = [];
    this.content.clear();
    this.labels = [];
    this.overlay.replaceChildren();
  }

  private resize() {
    if (this.disposed) return;
    const w = Math.max(1, this.host.clientWidth);
    const h = Math.max(1, this.host.clientHeight);
    if (w === this.width && h === this.height) return;
    this.width = w;
    this.height = h;
    this.renderer.setSize(w, h, false);
    this.camera.aspect = w / h;
    this.camera.updateProjectionMatrix();
    this.invalidate();
  }

  private schedule() {
    if (this.raf || !this.dirty || !this.visible || document.hidden || this.disposed) return;
    this.raf = requestAnimationFrame(() => {
      this.raf = 0;
      this.draw();
    });
  }

  private draw() {
    if (this.disposed || !this.dirty || !this.visible || document.hidden) return;
    this.dirty = false;
    const t0 = performance.now();
    this.controls.update();
    this.renderer.render(this.scene, this.camera);
    // Project each label, then drop any that would sit on another label (screen-space collision pass, by priority).
    const v = new THREE.Vector3();
    const cand: { l: LabelEntry; rect: LabelRect }[] = [];
    for (const l of this.labels) {
      v.copy(l.pos).project(this.camera);
      const inView = v.z < 1 && Math.abs(v.x) < 1.2 && Math.abs(v.y) < 1.2;
      if (!inView) {
        l.el.style.display = "none";
        continue;
      }
      const x = ((v.x + 1) / 2) * this.width;
      const y = ((1 - v.y) / 2) * this.height;
      // A hidden label measures 0 x 0, so show it (at its last place) before reading its size.
      l.el.style.display = "";
      const w = l.el.offsetWidth;
      const h = l.el.offsetHeight;
      const x0 = l.align === "center" ? x - w / 2 : x;
      // Titles are kept fully inside the stage (moved, never cut): a title past an edge is pulled back to the margin.
      cand.push({ l, rect: clampLabelRect({ x: x0, y: y - h / 2, w, h, priority: l.priority, order: l.order }, this.width, this.height) });
    }
    const shown = layoutLabels(cand.map((c) => c.rect));
    cand.forEach((c, i) => {
      if (!shown[i]) {
        c.l.el.style.display = "none";
        return;
      }
      c.l.el.style.display = "";
      c.l.el.style.transform = `translate(${c.rect.x.toFixed(1)}px, ${c.rect.y.toFixed(1)}px)`;
    });
    this.lastFrameMs = performance.now() - t0;
  }
}
