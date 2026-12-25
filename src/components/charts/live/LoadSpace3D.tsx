// LoadSpace3D: a rotatable live 3D trajectory of the drive in (IOPS, queue depth, mean latency) space. One point per
// recorded second, a fading trail, colored by workload class, the current second highlighted. A Little's-law strip
// under the view compares measured queue depth with IOPS x mean latency. Real values only; a second with a missing
// reading is skipped and the trail breaks there.
import { useEffect, useMemo, useRef, useState } from "react";
import * as THREE from "three";
import type { Sample, Workload } from "../../../bench";
import { formatNumber } from "../../../plot3dMath";
import { Live3DStage, webGL2Supported, type BuildApi } from "./Live3DStage";
import { formatMicros, logTicks, prepLoadSpace, type LoadPoint, type LoadSpaceData } from "./loadSpace";
import { recentRows } from "./series";
import { readLiveTheme, useThemeTick, type LiveTheme } from "./hooks";
import { liveMode } from "./webglMode";
import { lineMaterial, threeColor } from "./threeColor";
import { ChartExport } from "../../ChartExport";
import { csvCell } from "../../../export/chartRows";

const SPAN = { x: 10, y: 5, z: 8 };
const WORKLOAD_LABEL: Record<Workload, string> = { seq: "Sequential", rnd: "Random small", mix: "Mixed" };

export const workloadColor = (w: Workload, t: LiveTheme) => (w === "seq" ? t.seq : w === "rnd" ? t.rnd : t.mix);

/** Where a log10 value sits on its fitted axis, 0 at the low end and 1 at the high end. */
export const axisFrac = (v: number, d: [number, number]) => (v - d[0]) / (d[1] - d[0]);

/**
 * Position in scene units. IOPS and latency sit on the fitted log domains (the same ones the ticks name), queue depth
 * on a linear axis from zero to qdMax.
 */
export function scenePos(p: { x: number; y: number; z: number }, qdMax: number, domain: LoadSpaceData["domain"]): THREE.Vector3 {
  const fx = axisFrac(p.x, domain.x);
  const fz = axisFrac(p.z, domain.z);
  const fy = Math.min(1, p.y / qdMax);
  return new THREE.Vector3((fx - 0.5) * SPAN.x, fy * SPAN.y, (fz - 0.5) * SPAN.z);
}

/** Plain-text summary for screen readers: the current second and the Little's-law check. */
export function summarizeLoadSpace(d: LoadSpaceData): string {
  const c = d.current;
  if (!c || !d.littles) return "Load space: no recorded second with IOPS, queue depth and latency yet.";
  const l = d.littles;
  return (
    `Load space, last ${d.points.length} recorded seconds. Current: ${formatNumber(c.iops)} IOPS, queue depth ${c.qd.toFixed(1)}, ` +
    `mean latency ${formatNumber(c.latencyUs)} µs, ${WORKLOAD_LABEL[c.w]}. Little's law: measured queue depth ${l.measuredQd.toFixed(1)}, ` +
    `IOPS x mean latency ${l.predictedQd.toFixed(2)}.`
  );
}

export function buildLoadSpace(api: BuildApi, d: LoadSpaceData, theme: LiveTheme) {
  const { group, track, label } = api;
  const qdMax = d.qdMax;
  const lo = new THREE.Vector3(-SPAN.x / 2, 0, -SPAN.z / 2);
  const hi = new THREE.Vector3(SPAN.x / 2, SPAN.y, SPAN.z / 2);
  // Box edges on the floor and the two back walls, hairline.
  const edges: THREE.Vector3[] = [];
  const e = (a: THREE.Vector3, b: THREE.Vector3) => edges.push(a, b);
  e(new THREE.Vector3(lo.x, 0, lo.z), new THREE.Vector3(hi.x, 0, lo.z));
  e(new THREE.Vector3(lo.x, 0, hi.z), new THREE.Vector3(hi.x, 0, hi.z));
  e(new THREE.Vector3(lo.x, 0, lo.z), new THREE.Vector3(lo.x, 0, hi.z));
  e(new THREE.Vector3(hi.x, 0, lo.z), new THREE.Vector3(hi.x, 0, hi.z));
  e(new THREE.Vector3(lo.x, 0, lo.z), new THREE.Vector3(lo.x, hi.y, lo.z));
  e(new THREE.Vector3(lo.x, 0, lo.z), new THREE.Vector3(hi.x, 0, lo.z));
  const boxGeo = track(new THREE.BufferGeometry().setFromPoints(edges));
  group.add(new THREE.LineSegments(boxGeo, track(lineMaterial(theme.line, 0.9))));

  // Axis ticks and titles with units. Ticks are the whole decades inside the fitted domain, so each names the value
  // its position really has; nothing is rescaled to fill the box.
  for (const t of logTicks(d.domain.x)) {
    const v = new THREE.Vector3((axisFrac(t.log, d.domain.x) - 0.5) * SPAN.x, 0, hi.z);
    label(formatNumber(t.value), v.clone().add(new THREE.Vector3(0, -0.3, 0.2)), theme.muted, { align: "center", priority: 1 });
  }
  // One title per axis, at the end of that axis: IOPS under its front edge, queue depth above its top tick, latency
  // past the front-right corner. The collision pass in Live3DStage hides any label that still clashes.
  label("IOPS (log10, reads + writes)", new THREE.Vector3(0, -0.75, hi.z + 0.2), theme.text, { bold: true, align: "center", priority: 2 });
  for (const q of [0, qdMax / 2, qdMax]) {
    label(formatNumber(q), new THREE.Vector3(lo.x - 0.3, (q / qdMax) * SPAN.y, lo.z), theme.muted, { align: "center", priority: 1 });
  }
  label("Queue depth (avg)", new THREE.Vector3(lo.x - 0.3, SPAN.y + 1.0, lo.z), theme.text, { bold: true, align: "center", priority: 2 });
  for (const t of logTicks(d.domain.z)) {
    const v = new THREE.Vector3(hi.x + 0.2, 0, (axisFrac(t.log, d.domain.z) - 0.5) * SPAN.z);
    // A value in microseconds, named in the unit that fits it (1 µs, 2 ms, 500 ms, 1 s).
    label(formatMicros(t.value), v, theme.muted, { priority: 1 });
  }
  label("Mean latency (log)", new THREE.Vector3(hi.x + 0.2, 0, hi.z + 0.9), theme.text, { bold: true, priority: 2 });

  if (d.points.length === 0) return;
  // Frame the camera on the data, not on the whole axis cube: the trail is usually a small part of the cube.
  const at = d.points.map((p) => scenePos(p, qdMax, d.domain));
  api.fit(
    new THREE.Vector3(Math.min(...at.map((a) => a.x)), Math.min(...at.map((a) => a.y)), Math.min(...at.map((a) => a.z))),
    new THREE.Vector3(Math.max(...at.map((a) => a.x)), Math.max(...at.map((a) => a.y)), Math.max(...at.map((a) => a.z))),
  );

  // Trail: one segment per consecutive pair that is not broken by a gap. Color fades toward the background with age.
  const pts = d.points;
  const seg: number[] = [];
  const col: number[] = [];
  const n = pts.length;
  const base = new THREE.Color();
  const bg = threeColor(theme.bg).color;
  for (let i = 1; i < n; i++) {
    if (pts[i].breakBefore) continue;
    const a = scenePos(pts[i - 1], qdMax, d.domain);
    const b = scenePos(pts[i], qdMax, d.domain);
    seg.push(a.x, a.y, a.z, b.x, b.y, b.z);
    const f = Math.pow((i + 1) / n, 1.6);
    base.set(workloadColor(pts[i].w, theme));
    const c = bg.clone().lerp(base, 0.15 + 0.85 * f);
    col.push(c.r, c.g, c.b, c.r, c.g, c.b);
  }
  if (seg.length) {
    const g = track(new THREE.BufferGeometry());
    g.setAttribute("position", new THREE.Float32BufferAttribute(seg, 3));
    g.setAttribute("color", new THREE.Float32BufferAttribute(col, 3));
    group.add(new THREE.LineSegments(g, track(new THREE.LineBasicMaterial({ vertexColors: true }))));
  }

  // Drop lines from each point to the floor: the trail's depth reads from its shadow on the floor.
  const cur: LoadPoint = pts[n - 1];
  const cs = scenePos(cur, qdMax, d.domain);
  const drop = track(new THREE.BufferGeometry().setFromPoints([cs, new THREE.Vector3(cs.x, 0, cs.z)]));
  group.add(new THREE.LineSegments(drop, track(lineMaterial(theme.muted, 0.6))));
  const sph = track(new THREE.SphereGeometry(0.16, 20, 14));
  const mat = track(new THREE.MeshBasicMaterial({ color: workloadColor(cur.w, theme) }));
  const mesh = new THREE.Mesh(sph, mat);
  mesh.position.copy(cs);
  group.add(mesh);
  label("now", cs.clone().add(new THREE.Vector3(0, 0.3, 0)), theme.text, { bold: true, align: "center", priority: 3 });
}

export default function LoadSpace3D({ rows, version, height = 420 }: { rows: readonly Sample[]; version: number; height?: number }) {
  const host = useRef<HTMLDivElement>(null);
  const stageRef = useRef<Live3DStage | null>(null);
  const [noGL, setNoGL] = useState(false);
  const themeTick = useThemeTick();
  const data = useMemo(() => prepLoadSpace(recentRows(rows)), [rows, version]);
  const summary = useMemo(() => summarizeLoadSpace(data), [data]);

  useEffect(() => {
    const el = host.current;
    if (!el) return;
    if (liveMode(webGL2Supported(), "Load space").kind !== "3d") {
      setNoGL(true);
      return;
    }
    let stage: Live3DStage;
    try {
      stage = new Live3DStage(el);
    } catch {
      // WebGL exists but the context could not start (driver, GPU reset, context limit): show the message, no crash.
      setNoGL(true);
      return;
    }
    stageRef.current = stage;
    return () => {
      stage.dispose();
      stageRef.current = null;
    };
  }, []);

  useEffect(() => {
    stageRef.current?.rebuild((api) => buildLoadSpace(api, data, readLiveTheme()));
  }, [data, themeTick]);

  return (
    <figure className="live-chart" aria-label="Load space, live 3D" style={{ margin: 0 }}>
      <div className="cb-head"><ChartExport
        title="Load space"
        rows={() => ({
          headers: ["Time (s)", "Workload", "IOPS", "Queue depth (avg)", "Mean latency (µs)"],
          rows: data.points.map((p) => [
            csvCell(p.t),
            WORKLOAD_LABEL[p.w],
            csvCell(p.iops),
            csvCell(p.qd),
            csvCell(p.latencyUs),
          ]),
        })}
      /></div>
      <div ref={host} className="live-3d-box" style={{ position: "relative", height, width: "100%", overflow: "hidden" }} />
      {noGL && <p className="live-fallback">{(liveMode(false, "Load space") as { text: string }).text}</p>}
      <p className="sr-only">{summary}</p>
      <div className="live-legend" aria-hidden="true" style={{ display: "flex", gap: "var(--sp-3)", fontSize: "var(--fs-xs)", marginTop: "var(--sp-1)" }}>
        {(["seq", "rnd", "mix"] as Workload[]).map((w) => (
          <span key={w} style={{ display: "inline-flex", alignItems: "center", gap: "var(--sp-1)" }}>
            <i style={{ width: 9, height: 9, borderRadius: 9, background: workloadColor(w, readLiveTheme()), display: "inline-block" }} />
            {WORKLOAD_LABEL[w]}
          </span>
        ))}
        <span>Drag to rotate, wheel to zoom</span>
      </div>
      {data.littles && (
        <div className="live-littles" style={{ fontSize: "var(--fs-sm)", marginTop: "var(--sp-2)" }}>
          <strong>Little's law, current second</strong>: measured queue depth {data.littles.measuredQd.toFixed(1)} vs IOPS × mean latency{" "}
          {data.littles.predictedQd.toFixed(2)} ({formatNumber(data.littles.iops)} IOPS × {formatNumber(data.littles.latencyUs)} µs)
        </div>
      )}
    </figure>
  );
}
