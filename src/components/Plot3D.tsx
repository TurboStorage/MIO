// One small shared 3D plot (PLAN-result-charts.md): orbit (drag) and wheel zoom, log or linear axes, axis lines with
// tick labels and titles, line / points / ridge marks, a hover read-out of the nearest point, theme colors from the
// CSS variables, and no auto-rotate when the user asks for reduced motion. The math lives in ../plot3dMath.ts.
// The canvas sits in a `.no-drag-scroll` box (hscroll.ts must not turn a drag into a sideways scroll); nothing here
// scrolls sideways.
import { fsPx } from "../uiTokens";
import { useEffect, useRef, useState } from "react";
import * as THREE from "three";
import { OrbitControls } from "three/examples/jsm/controls/OrbitControls.js";
import { autoRange, fitFactor, formatNumber, makeScale, nearestIndex, sceneCoord, ticks, type FitItem, type Scale } from "../plot3dMath";

export interface P3 {
  x: number;
  y: number;
  z: number;
  /** Shown next to the point (points marks) and in the read-out. */
  label?: string;
  /** Original result row index for charts that link a plotted point back to its row. */
  selectId?: number;
}
export type Plot3DMark =
  | { kind: "line"; name: string; points: P3[]; color?: string; dashed?: boolean; legend?: string }
  | { kind: "points"; name: string; points: P3[]; color?: string; legend?: string }
  /** A filled ridge: the polyline of `points` with the area under it (down to the floor of the z axis) filled. */
  | { kind: "ridge"; name: string; points: P3[]; color?: string; legend?: string };

export interface Plot3DAxis {
  title: string;
  log?: boolean;
  /** Fixed ends; either one left out is taken from the data. A log axis ignores values <= 0 (those points are not drawn). */
  min?: number;
  max?: number;
  fmt?: (v: number) => string;
  /** Tick values to draw (only those inside the axis range); left out, the ticks are picked from the range. */
  ticks?: number[];
  /** A name axis: values are slot numbers 0..n-1 and the tick labels are these names. */
  categories?: string[];
}

export interface Plot3DProps {
  x: Plot3DAxis;
  y: Plot3DAxis;
  z: Plot3DAxis;
  marks: Plot3DMark[];
  height?: number;
  /** Slow turn-table spin; ignored when the user prefers reduced motion. */
  autoRotate?: boolean;
  ariaLabel?: string;
  /** Opt-in: zoom the camera so the scene fills the panel width and height (default: fixed framing). */
  fit?: boolean;
  /** Called when the user clicks a plotted point; drag gestures continue to orbit the plot. */
  onPointSelect?: (id: number) => void;
}

interface CameraActions {
  rotate: (azimuth: number, elevation: number) => void;
  zoom: (factor: number) => void;
  reset: () => void;
}

const SIZE = { x: 10, y: 6, up: 5 }; // scene lengths: data x, data y (depth, scene z), data z (up, scene y)

interface Theme {
  text: string;
  muted: string;
  line: string;
  lineStrong: string;
  palette: string[];
}
function cssVar(name: string, fallback: string): string {
  const v = getComputedStyle(document.documentElement).getPropertyValue(name).trim();
  return v || fallback;
}
function readTheme(): Theme {
  return {
    text: cssVar("--text", "#f1f3f8"),
    muted: cssVar("--muted", "#9aa1b5"),
    line: cssVar("--line", "rgba(255,255,255,0.12)"),
    lineStrong: cssVar("--line-strong", "rgba(255,255,255,0.22)"),
    palette: [cssVar("--read", "#22d3ee"), cssVar("--write", "#fbb024"), cssVar("--accent", "#e3b45a"), cssVar("--mix", "#8cb2d2"), cssVar("--ok", "#34d399"), cssVar("--del", "#ff895b")],
  };
}
/** three.js ignores (and warns about) an rgba() alpha: split it into a plain color and an opacity. */
function parseCss(c: string): { color: THREE.Color; alpha: number } {
  const m = c.match(/rgba?\(([^)]+)\)/);
  if (m) {
    const p = m[1].split(/[\s,/]+/).filter(Boolean).map(Number);
    return { color: new THREE.Color(`rgb(${p[0] | 0},${p[1] | 0},${p[2] | 0})`), alpha: p.length > 3 && Number.isFinite(p[3]) ? p[3] : 1 };
  }
  try {
    return { color: new THREE.Color(c), alpha: 1 };
  } catch {
    return { color: new THREE.Color("#888888"), alpha: 1 };
  }
}
const markColor = (m: Plot3DMark, i: number, t: Theme) => m.color ?? t.palette[i % t.palette.length];

function axisScale(a: Plot3DAxis, values: number[]): Scale {
  if (a.categories) return makeScale(-0.5, Math.max(0.5, a.categories.length - 0.5), false);
  const auto = autoRange(values, !!a.log, a.min === 0);
  // Explicit ends win. Without an explicit min, a linear axis whose data is all >= 0 starts at 0, never below it.
  const nonNeg = !a.log && values.length > 0 && values.every((v) => !(v < 0));
  let lo = a.min ?? auto.min;
  if (a.min == null && nonNeg && lo < 0) lo = 0;
  return makeScale(lo, a.max ?? auto.max, !!a.log);
}

export default function Plot3D({ x, y, z, marks, height = 380, autoRotate = false, ariaLabel, fit = false, onPointSelect }: Plot3DProps) {
  const hostRef = useRef<HTMLDivElement>(null);
  const cameraActionsRef = useRef<CameraActions | null>(null);
  const [failed, setFailed] = useState<string | null>(null);
  const [theme, setTheme] = useState<Theme>(readTheme);

  // Follow the app's theme switch (data-theme / class on <html>).
  useEffect(() => {
    const mo = new MutationObserver(() => setTheme(readTheme()));
    mo.observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme", "class", "style"] });
    return () => mo.disconnect();
  }, []);

  useEffect(() => {
    const host = hostRef.current;
    if (!host) return;
    if (typeof WebGL2RenderingContext === "undefined") {
      setFailed("This browser has no WebGL2.");
      return;
    }
    let renderer: THREE.WebGLRenderer;
    try {
      renderer = new THREE.WebGLRenderer({ antialias: true, alpha: true, preserveDrawingBuffer: true });
    } catch {
      setFailed("WebGL2 could not start on this machine.");
      return;
    }
    setFailed(null);
    const disposables: { dispose(): void }[] = [];
    const track = <T extends { dispose(): void }>(o: T): T => (disposables.push(o), o);

    const sx = axisScale(x, marks.flatMap((m) => m.points.map((p) => p.x)));
    const sy = axisScale(y, marks.flatMap((m) => m.points.map((p) => p.y)));
    const sz = axisScale(z, marks.flatMap((m) => m.points.map((p) => p.z)));
    // A named depth axis gets more length per name, so the names do not sit on top of each other.
    const DEPTH = y.categories ? Math.min(12, Math.max(SIZE.y, 1.2 * y.categories.length)) : SIZE.y;
    const nameStride = y.categories ? Math.max(1, Math.ceil(y.categories.length / 12)) : 1;
    const toScene = (p: { x: number; y: number; z: number }) =>
      new THREE.Vector3(sceneCoord(sx.frac(p.x), SIZE.x), sceneCoord(sz.frac(p.z), SIZE.up), sceneCoord(sy.frac(p.y), DEPTH));
    const ok = (v: THREE.Vector3) => Number.isFinite(v.x) && Number.isFinite(v.y) && Number.isFinite(v.z);

    const scene = new THREE.Scene();
    const camera = new THREE.PerspectiveCamera(40, 1, 0.1, 200);
    camera.position.set(-9, 8, 15);
    renderer.setPixelRatio(Math.min(window.devicePixelRatio || 1, 2));
    renderer.domElement.style.display = "block";
    renderer.domElement.style.touchAction = "none";
    host.appendChild(renderer.domElement);

    const overlay = document.createElement("div");
    overlay.style.cssText = `position:absolute;inset:0;pointer-events:none;overflow:hidden;font:${fsPx("xs")}px var(--font-ui, sans-serif)`;
    host.appendChild(overlay);
    const labels: { el: HTMLElement; pos: THREE.Vector3 }[] = [];
    const addLabel = (text: string, pos: THREE.Vector3, color: string, bold = false) => {
      const el = document.createElement("span");
      el.textContent = text;
      el.style.cssText = `position:absolute;left:0;top:0;white-space:nowrap;color:${color};${bold ? "font-weight:600;" : ""}text-shadow:0 0 3px var(--bg-solid, #000)`;
      overlay.appendChild(el);
      labels.push({ el, pos });
    };

    const line = (pts: THREE.Vector3[], color: string, opacity = 1, dashed = false) => {
      const c = parseCss(color);
      const arr: number[] = [];
      for (let i = 0; i + 1 < pts.length; i++) if (ok(pts[i]) && ok(pts[i + 1])) arr.push(pts[i].x, pts[i].y, pts[i].z, pts[i + 1].x, pts[i + 1].y, pts[i + 1].z);
      const g = track(new THREE.BufferGeometry());
      g.setAttribute("position", new THREE.Float32BufferAttribute(arr, 3));
      const mat = track(dashed ? new THREE.LineDashedMaterial({ color: c.color, dashSize: 0.25, gapSize: 0.15, transparent: true, opacity: opacity * c.alpha }) : new THREE.LineBasicMaterial({ color: c.color, transparent: true, opacity: opacity * c.alpha }));
      const l = new THREE.LineSegments(g, mat);
      if (dashed) l.computeLineDistances();
      scene.add(l);
    };

    // Axes, floor grid and ticks. Data x runs along the front edge, data y (depth) up the left edge, data z up.
    const lo = { x: -SIZE.x / 2, y: -SIZE.up / 2, z: -DEPTH / 2 };
    const hi = { x: SIZE.x / 2, y: SIZE.up / 2, z: DEPTH / 2 };
    const V = (a: number, b: number, c: number) => new THREE.Vector3(a, b, c);
    line([V(lo.x, lo.y, hi.z), V(hi.x, lo.y, hi.z)], theme.text);
    line([V(lo.x, lo.y, lo.z), V(lo.x, lo.y, hi.z)], theme.text);
    line([V(lo.x, lo.y, lo.z), V(lo.x, hi.y, lo.z)], theme.text);
    // Caller ticks (x.ticks etc.) are kept to the axis range; otherwise the ticks come from the range.
    const pickTicks = (a: Plot3DAxis, s: Scale) => (a.ticks ? a.ticks.filter((t) => t >= s.min * (1 - 1e-9) && t <= s.max * (1 + 1e-9)) : ticks(s));
    const tx = pickTicks(x, sx);
    const ty = y.categories ? y.categories.map((_, i) => i) : pickTicks(y, sy);
    const tz = pickTicks(z, sz);
    const fx = x.fmt ?? formatNumber;
    const fz = z.fmt ?? formatNumber;
    const fy = y.fmt ?? formatNumber;
    for (const t of tx) {
      const a = sceneCoord(sx.frac(t), SIZE.x);
      if (!Number.isFinite(a)) continue;
      line([V(a, lo.y, lo.z), V(a, lo.y, hi.z)], theme.line);
      line([V(a, lo.y, hi.z), V(a, lo.y - 0.15, hi.z + 0.15)], theme.text);
      addLabel(fx(t), V(a, lo.y - 0.1, hi.z + 0.55), theme.muted);
    }
    ty.forEach((t, i) => {
      const a = sceneCoord(sy.frac(t), DEPTH);
      if (!Number.isFinite(a)) return;
      line([V(lo.x, lo.y, a), V(hi.x, lo.y, a)], theme.line);
      if (i % nameStride !== 0) return;
      const name = y.categories ? y.categories[i] : fy(t);
      addLabel(name.length > 24 ? name.slice(0, 23) + "…" : name, V(lo.x - 0.2, lo.y, a), theme.muted);
    });
    for (const t of tz) {
      const a = sceneCoord(sz.frac(t), SIZE.up);
      if (!Number.isFinite(a)) continue;
      line([V(lo.x, a, lo.z), V(hi.x, a, lo.z)], theme.line);
      line([V(lo.x, a, lo.z), V(lo.x, a, hi.z)], theme.line);
      addLabel(fz(t), V(lo.x - 0.2, a, lo.z), theme.muted);
    }
    // Axis titles sit clear of the tick labels: the y title further left than the depth labels, the z title above the top tick.
    // With `fit`, each title sits at the end of its own axis (x past the last x tick, y past the near end of the depth axis),
    // outside the box, so the fit can frame it. Without `fit` the framing is unchanged.
    if (fit) {
      addLabel(x.title, V(hi.x + 0.8, lo.y - 0.1, hi.z + 0.55), theme.text, true);
      addLabel(y.title, V(lo.x - 1, lo.y, hi.z + 0.9), theme.text, true);
    } else {
      addLabel(x.title, V(0, lo.y - 0.1, hi.z + 2.1), theme.text, true);
      addLabel(y.title, V(lo.x - 2, lo.y, 0), theme.text, true);
    }
    addLabel(z.title, V(lo.x - 0.2, hi.y + 0.6, lo.z), theme.text, true);
    // The eight corners of the plot box: with the labels, what the fit must keep on screen.
    const boxCorners = [lo.x, hi.x].flatMap((cx) => [lo.y, hi.y].flatMap((cy) => [lo.z, hi.z].map((cz) => V(cx, cy, cz))));

    // Marks, and the list of points the hover read-out can land on.
    const picks: { pos: THREE.Vector3; mark: Plot3DMark; p: P3; sx: number; sy: number }[] = [];
    marks.forEach((m, mi) => {
      const col = markColor(m, mi, theme);
      const pts = m.points.map(toScene);
      if (m.kind === "points") {
        const good = pts.filter(ok);
        const g = track(new THREE.BufferGeometry());
        g.setAttribute("position", new THREE.Float32BufferAttribute(good.flatMap((v) => [v.x, v.y, v.z]), 3));
        const c = parseCss(col);
        scene.add(new THREE.Points(g, track(new THREE.PointsMaterial({ color: c.color, size: 9, sizeAttenuation: false, transparent: true, opacity: c.alpha }))));
        m.points.forEach((p, i) => {
          if (p.label && ok(pts[i])) addLabel(p.label, pts[i].clone().add(V(0, 0.3, 0)), theme.text);
        });
      } else {
        line(pts, col, 1, m.kind === "line" && !!m.dashed);
        if (m.kind === "ridge") {
          const floor = sceneCoord(sz.frac(Math.max(sz.min, 0)), SIZE.up);
          const tri: number[] = [];
          for (let i = 0; i + 1 < pts.length; i++) {
            const a = pts[i];
            const b = pts[i + 1];
            if (!ok(a) || !ok(b)) continue;
            tri.push(a.x, floor, a.z, a.x, a.y, a.z, b.x, b.y, b.z, a.x, floor, a.z, b.x, b.y, b.z, b.x, floor, b.z);
          }
          const g = track(new THREE.BufferGeometry());
          g.setAttribute("position", new THREE.Float32BufferAttribute(tri, 3));
          const c = parseCss(col);
          scene.add(new THREE.Mesh(g, track(new THREE.MeshBasicMaterial({ color: c.color, transparent: true, opacity: 0.3 * c.alpha, side: THREE.DoubleSide, depthWrite: false }))));
        }
      }
      m.points.forEach((p, i) => {
        if (ok(pts[i])) picks.push({ pos: pts[i], mark: m, p, sx: NaN, sy: NaN });
      });
    });

    const tip = document.createElement("div");
    tip.style.cssText = `position:absolute;display:none;pointer-events:none;padding:4px 8px;border-radius:4px;font:${fsPx("xs")}px var(--font-mono, monospace);white-space:nowrap;background:var(--popup, #222);color:var(--text, #fff);border:1px solid var(--line-strong, #555);z-index:3`;
    host.appendChild(tip);
    const ring = document.createElement("div");
    ring.style.cssText = `position:absolute;display:none;pointer-events:none;width:${fsPx("sm")}px;height:${fsPx("sm")}px;margin:-6px 0 0 -6px;border-radius:50%;border:2px solid var(--text, #fff)`;
    host.appendChild(ring);

    const controls = new OrbitControls(camera, renderer.domElement);
    controls.enablePan = false;
    controls.minDistance = 6;
    controls.maxDistance = 60;
    controls.target.set(0, 0, 0);
    const initialPosition = camera.position.clone();
    const cameraActions: CameraActions = {
      rotate: (azimuth, elevation) => {
        const spherical = new THREE.Spherical().setFromVector3(camera.position.clone().sub(controls.target));
        spherical.theta += azimuth;
        spherical.phi = THREE.MathUtils.clamp(spherical.phi + elevation, 0.08, Math.PI - 0.08);
        camera.position.copy(controls.target).add(new THREE.Vector3().setFromSpherical(spherical));
        controls.update();
      },
      zoom: (factor) => {
        const offset = camera.position.clone().sub(controls.target);
        const distance = THREE.MathUtils.clamp(offset.length() * factor, controls.minDistance, controls.maxDistance);
        camera.position.copy(controls.target).add(offset.setLength(distance));
        controls.update();
      },
      reset: () => {
        camera.position.copy(initialPosition);
        camera.zoom = 1;
        camera.updateProjectionMatrix();
        controls.target.set(0, 0, 0);
        controls.update();
      },
    };
    cameraActionsRef.current = cameraActions;
    const reduced = typeof window.matchMedia === "function" && window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    controls.autoRotate = autoRotate && !reduced;
    controls.autoRotateSpeed = 1;

    let w = 1;
    let h = 1;
    const tmp = new THREE.Vector3();
    const project = (v: THREE.Vector3) => {
      tmp.copy(v).project(camera);
      return { sx: ((tmp.x + 1) / 2) * w, sy: ((1 - tmp.y) / 2) * h, behind: tmp.z > 1 };
    };
    // fit: zoom so the plot box and every label (tick and axis titles, with their own size) sit inside the panel with a
    // 12% margin, from whatever angle the orbit is at. Zoom scales the offsets from the panel centre but not the labels'
    // pixel size, so one step lands exactly. Skipped for a frame when a box corner is behind the camera.
    const fitCamera = () => {
      camera.updateMatrixWorld();
      const items: FitItem[] = [];
      const cx = w / 2;
      const cy = h / 2;
      for (const c of boxCorners) {
        const p = project(c);
        if (p.behind) return;
        items.push({ dx: p.sx - cx, dy: p.sy - cy, hw: 0, hh: 0 });
      }
      for (const l of labels) {
        const p = project(l.pos);
        if (p.behind) continue;
        items.push({ dx: p.sx - cx, dy: p.sy - cy, hw: l.el.offsetWidth / 2, hh: l.el.offsetHeight / 2 });
      }
      const zoom = Math.max(0.5, camera.zoom * fitFactor(items, w, h, 0.12));
      if (Math.abs(camera.zoom - zoom) > 1e-6) {
        camera.zoom = zoom;
        camera.updateProjectionMatrix();
      }
    };
    const render = () => {
      if (fit) fitCamera();
      renderer.render(scene, camera);
      for (const l of labels) {
        const p = project(l.pos);
        l.el.style.display = p.behind ? "none" : "";
        l.el.style.transform = `translate(${p.sx.toFixed(1)}px,${p.sy.toFixed(1)}px) translate(-50%,-50%)`;
      }
      for (const k of picks) {
        const p = project(k.pos);
        k.sx = p.behind ? NaN : p.sx;
        k.sy = p.sy;
      }
    };
    const resize = () => {
      w = Math.max(1, host.clientWidth);
      h = Math.max(1, host.clientHeight);
      renderer.setSize(w, h);
      camera.aspect = w / h;
      camera.updateProjectionMatrix();
      render();
    };
    const ro = new ResizeObserver(resize);
    ro.observe(host);

    let dragging = false;
    const onStart = () => {
      dragging = true;
      tip.style.display = ring.style.display = "none";
    };
    const onEnd = () => {
      dragging = false;
    };
    controls.addEventListener("change", render);
    controls.addEventListener("start", onStart);
    controls.addEventListener("end", onEnd);

    const axisLine = (a: Plot3DAxis, v: number, f: (n: number) => string) => {
      if (a.categories) return `${a.title}: ${a.categories[Math.round(v)] ?? ""}`;
      return `${a.title}: ${f(v)}`;
    };
    const onMove = (e: PointerEvent) => {
      if (dragging) return;
      const r = renderer.domElement.getBoundingClientRect();
      const mx = e.clientX - r.left;
      const my = e.clientY - r.top;
      const i = nearestIndex(picks, mx, my, 16);
      if (i < 0) {
        tip.style.display = ring.style.display = "none";
        return;
      }
      const k = picks[i];
      const head = k.p.label ? `${k.mark.name} · ${k.p.label}` : k.mark.name;
      tip.replaceChildren();
      for (const t of [head, axisLine(x, k.p.x, fx), axisLine(y, k.p.y, fy), axisLine(z, k.p.z, fz)]) {
        const d = document.createElement("div");
        d.textContent = t;
        tip.appendChild(d);
      }
      tip.style.display = "";
      ring.style.display = "";
      ring.style.left = `${k.sx}px`;
      ring.style.top = `${k.sy}px`;
      tip.style.left = `${Math.min(k.sx + 12, Math.max(0, w - tip.offsetWidth - 4))}px`;
      tip.style.top = `${Math.max(0, Math.min(k.sy + 12, h - tip.offsetHeight - 4))}px`;
    };
    let pointerDown: { x: number; y: number } | null = null;
    const onPointerDown = (e: PointerEvent) => {
      pointerDown = e.button === 0 ? { x: e.clientX, y: e.clientY } : null;
    };
    const onPointerUp = (e: PointerEvent) => {
      const down = pointerDown;
      pointerDown = null;
      if (!down || Math.hypot(e.clientX - down.x, e.clientY - down.y) > 5 || !onPointSelect) return;
      const r = renderer.domElement.getBoundingClientRect();
      const i = nearestIndex(picks, e.clientX - r.left, e.clientY - r.top, 16);
      if (i >= 0 && picks[i].p.selectId != null) onPointSelect(picks[i].p.selectId);
    };
    const onLeave = () => {
      tip.style.display = ring.style.display = "none";
    };
    renderer.domElement.addEventListener("pointermove", onMove);
    renderer.domElement.addEventListener("pointerleave", onLeave);
    renderer.domElement.addEventListener("pointerdown", onPointerDown);
    renderer.domElement.addEventListener("pointerup", onPointerUp);

    let raf = 0;
    if (controls.autoRotate) {
      const tick = () => {
        controls.update();
        raf = requestAnimationFrame(tick);
      };
      raf = requestAnimationFrame(tick);
    }
    controls.update();
    resize();

    return () => {
      cancelAnimationFrame(raf);
      ro.disconnect();
      renderer.domElement.removeEventListener("pointermove", onMove);
      renderer.domElement.removeEventListener("pointerleave", onLeave);
      renderer.domElement.removeEventListener("pointerdown", onPointerDown);
      renderer.domElement.removeEventListener("pointerup", onPointerUp);
      controls.removeEventListener("change", render);
      controls.removeEventListener("start", onStart);
      controls.removeEventListener("end", onEnd);
      controls.dispose();
      if (cameraActionsRef.current === cameraActions) cameraActionsRef.current = null;
      disposables.forEach((d) => d.dispose());
      renderer.dispose();
      renderer.forceContextLoss();
      host.replaceChildren();
    };
  }, [x, y, z, marks, theme, autoRotate, fit, onPointSelect]);

  const legend = marks.map((m, i) => ({ text: m.legend, color: markColor(m, i, theme) })).filter((l) => l.text);
  return (
    <div className="plot3d">
      {failed && (
        <div className="dim small" role="status">
          3D drawing unavailable: {failed} The data table below lists the values that could be drawn.
        </div>
      )}
      {!failed && (
        <div role="group" aria-label="3D chart camera controls" style={{ display: "flex", flexWrap: "wrap", gap: "var(--sp-1)", marginBottom: "var(--sp-2)" }}>
          <button type="button" className="btn" aria-label="Rotate chart left" title="Rotate chart left" onClick={() => cameraActionsRef.current?.rotate(-Math.PI / 12, 0)}>↶</button>
          <button type="button" className="btn" aria-label="Rotate chart right" title="Rotate chart right" onClick={() => cameraActionsRef.current?.rotate(Math.PI / 12, 0)}>↷</button>
          <button type="button" className="btn" aria-label="Tilt chart up" title="Tilt chart up" onClick={() => cameraActionsRef.current?.rotate(0, -Math.PI / 24)}>↑</button>
          <button type="button" className="btn" aria-label="Tilt chart down" title="Tilt chart down" onClick={() => cameraActionsRef.current?.rotate(0, Math.PI / 24)}>↓</button>
          <button type="button" className="btn" aria-label="Zoom chart in" title="Zoom chart in" onClick={() => cameraActionsRef.current?.zoom(0.8)}>+</button>
          <button type="button" className="btn" aria-label="Zoom chart out" title="Zoom chart out" onClick={() => cameraActionsRef.current?.zoom(1.25)}>−</button>
          <button type="button" className="btn" onClick={() => cameraActionsRef.current?.reset()}>Reset view</button>
        </div>
      )}
      <div className="no-drag-scroll" ref={hostRef} role="img" aria-label={ariaLabel ?? `${x.title} by ${y.title} by ${z.title}`} style={{ position: "relative", width: "100%", height, overflow: "hidden", display: failed ? "none" : "block" }} />
      {legend.length > 0 && (
        <div className="small" style={{ display: "flex", flexWrap: "wrap", gap: "var(--sp-1) var(--sp-4)", marginTop: "var(--sp-2)" }}>
          {legend.map((l, i) => (
            <span key={i} className="mono">
              <span style={{ display: "inline-block", width: 10, height: 10, background: l.color, borderRadius: 2, marginRight: "var(--sp-1)" }} />
              {l.text}
            </span>
          ))}
        </div>
      )}
    </div>
  );
}
