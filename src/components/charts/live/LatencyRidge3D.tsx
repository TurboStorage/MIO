// LatencyRidge3D: live 3D ridgeline of latency. Time runs along the depth axis, the six latency statistics (read and
// write, each p50 / avg / p99) are six ribbons side by side, and height is latency on a log scale, so a tail spike
// stands out as a tall ridge in its own lane. A ribbon segment is drawn only between two seconds that both have the
// value and are not split by a gap.
import { useEffect, useMemo, useRef, useState } from "react";
import * as THREE from "three";
import type { Sample } from "../../../bench";
import { formatNumber } from "../../../plot3dMath";
import { Live3DStage, webGL2Supported, type BuildApi } from "./Live3DStage";
import { prepRidge, RIDGE_LANES, ridgeCaption, type RidgeData } from "./latencyRidge";
import { clockLabel, recentRows } from "./series";
import { readLiveTheme, useThemeTick, type LiveTheme } from "./hooks";
import { useSelection } from "./selection";
import { liveMode } from "./webglMode";
import { lineMaterial } from "./threeColor";
import { ChartExport } from "../../ChartExport";
import { csvCell } from "../../../export/chartRows";

const SPAN = { x: 10, y: 5, z: 8 };
const LANE_X = (i: number) => -4 + i * 1.6;
const STAT_OPACITY = { p50: 0.3, avg: 0.55, p99: 0.92 } as const;

/** Height in scene units for a latency in microseconds on the data's log domain. */
export function ridgeHeight(v: number, d: RidgeData): number {
  const f = (Math.log10(v) - Math.log10(d.lo)) / (Math.log10(d.hi) - Math.log10(d.lo));
  return Math.max(0, Math.min(1, f)) * SPAN.y;
}

/** Screen-reader summary: the window, and the worst p99 with its second. Null values never appear as numbers. */
export function summarizeRidge(d: RidgeData): string {
  if (!d.cols.length) return "Latency ribbons: no recorded second with a latency value yet.";
  let worst = { v: -1, t: 0, lane: "" };
  for (const c of d.cols) {
    c.v.forEach((v, i) => {
      if (v != null && RIDGE_LANES[i].stat === "p99" && v > worst.v) worst = { v, t: c.t, lane: RIDGE_LANES[i].label };
    });
  }
  const last = d.cols[d.cols.length - 1];
  const lastTxt = RIDGE_LANES.map((l, i) => (last.v[i] == null ? null : `${l.label} ${formatNumber(last.v[i] as number)} µs`)).filter(Boolean).join(", ");
  return (
    `Latency ribbons over ${d.cols.length} recorded seconds. Worst p99: ${formatNumber(worst.v)} µs, ${worst.lane}, at second ${Math.round(worst.t)}. ` +
    `Latest: ${lastTxt || "no value"}.`
  );
}

export function buildRidge(api: BuildApi, d: RidgeData, theme: LiveTheme, selected: ReadonlySet<number> | null = null) {
  const { group, track, label } = api;
  const n = d.cols.length;
  const zOf = (j: number) => (n <= 1 ? 0 : (j / (n - 1) - 0.5) * SPAN.z);
  // Floor and time axis.
  const floor = track(new THREE.BufferGeometry().setFromPoints([new THREE.Vector3(-5, 0, -SPAN.z / 2), new THREE.Vector3(5, 0, -SPAN.z / 2), new THREE.Vector3(-5, 0, SPAN.z / 2), new THREE.Vector3(5, 0, SPAN.z / 2)]));
  group.add(new THREE.LineSegments(floor, track(lineMaterial(theme.line, 0.9))));
  if (n === 0) return;
  // Time-axis ends: the first and the current second, as wall-clock time. Each sits at one end of the depth axis only.
  label(`first ${clockLabel(d.cols[0].t)}`, new THREE.Vector3(-5.3, 0, -SPAN.z / 2), theme.muted, { priority: 1 });
  label(`now ${clockLabel(d.cols[n - 1].t)}`, new THREE.Vector3(-5.3, 0, SPAN.z / 2), theme.text, { bold: true, priority: 3 });
  // Height ticks on the right wall: the log decades of the domain. Collisions with other labels are dropped by the stage.
  for (let p = Math.log10(d.lo); p <= Math.log10(d.hi) + 1e-9; p++) {
    const v = Math.pow(10, p);
    label(`${formatNumber(v)} µs`, new THREE.Vector3(5.2, ridgeHeight(v, d), SPAN.z / 2), theme.muted, { priority: 1 });
  }
  RIDGE_LANES.forEach((lane, i) => {
    const color = lane.dir === "r" ? theme.read : theme.write;
    const x = LANE_X(i);
    const pos: number[] = [];
    const top: THREE.Vector3[] = [];
    for (let j = 0; j + 1 < n; j++) {
      const a = d.cols[j].v[i];
      const b = d.cols[j + 1].v[i];
      if (a == null || b == null || d.cols[j + 1].breakBefore) continue;
      const z0 = zOf(j);
      const z1 = zOf(j + 1);
      const h0 = ridgeHeight(a, d);
      const h1 = ridgeHeight(b, d);
      // Two triangles: the wall from the floor up to the value, one segment of the ribbon.
      pos.push(x, 0, z0, x, h0, z0, x, h1, z1, x, 0, z0, x, h1, z1, x, 0, z1);
      top.push(new THREE.Vector3(x, h0, z0), new THREE.Vector3(x, h1, z1));
    }
    label(lane.label, new THREE.Vector3(x, -0.35, -SPAN.z / 2 - 0.25), color, { align: "center", bold: lane.stat === "p99", priority: 2 });
    if (!pos.length) return;
    const g = track(new THREE.BufferGeometry());
    g.setAttribute("position", new THREE.Float32BufferAttribute(pos, 3));
    const mat = track(new THREE.MeshBasicMaterial({ color, transparent: true, opacity: STAT_OPACITY[lane.stat], side: THREE.DoubleSide, depthWrite: false }));
    group.add(new THREE.Mesh(g, mat));
    const tg = track(new THREE.BufferGeometry().setFromPoints(top));
    group.add(new THREE.LineSegments(tg, track(new THREE.LineBasicMaterial({ color }))));
  });
  // Selected seconds (brushed in the scatterplot matrix): a bar across the floor at that second's depth.
  if (selected && selected.size) {
    const sp: THREE.Vector3[] = [];
    d.cols.forEach((c, j) => {
      if (!selected.has(c.t)) return;
      sp.push(new THREE.Vector3(-5, 0.02, zOf(j)), new THREE.Vector3(5, 0.02, zOf(j)));
    });
    if (sp.length) group.add(new THREE.LineSegments(track(new THREE.BufferGeometry().setFromPoints(sp)), track(new THREE.LineBasicMaterial({ color: theme.text }))));
  }
}

export default function LatencyRidge3D({ rows, version, height = 420 }: { rows: readonly Sample[]; version: number; height?: number }) {
  const host = useRef<HTMLDivElement>(null);
  const stageRef = useRef<Live3DStage | null>(null);
  const [noGL, setNoGL] = useState(false);
  const themeTick = useThemeTick();
  const data = useMemo(() => prepRidge(recentRows(rows)), [rows, version]);
  const summary = useMemo(() => summarizeRidge(data), [data]);
  const caption = useMemo(() => ridgeCaption(data), [data]);
  const sel = useSelection();

  useEffect(() => {
    const el = host.current;
    if (!el) return;
    if (liveMode(webGL2Supported(), "Latency ribbons").kind !== "3d") {
      setNoGL(true);
      return;
    }
    let stage: Live3DStage;
    try {
      stage = new Live3DStage(el);
    } catch {
      // WebGL exists but the context could not start: show the message, no crash.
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
    stageRef.current?.rebuild((api) => buildRidge(api, data, readLiveTheme(), sel.seconds));
  }, [data, themeTick, sel]);

  return (
    <figure className="live-chart" aria-label="Latency ribbons, live 3D" style={{ margin: 0 }}>
      <div ref={host} className="live-3d-box" style={{ position: "relative", height, width: "100%", overflow: "hidden" }} />
      {noGL && <p className="live-fallback">{(liveMode(false, "Latency ribbons") as { text: string }).text}</p>}
      <p className="sr-only">{summary}</p>
      <div className="cb-head">
        <figcaption style={{ fontSize: "var(--fs-sm)", marginTop: "var(--sp-1)" }}>{caption}</figcaption>
        <ChartExport
          title="Latency ribbons"
          rows={() => ({
            headers: ["Time (s)", ...RIDGE_LANES.map((l) => `${l.label} (µs)`)],
            rows: data.cols.map((c) => [csvCell(c.t), ...RIDGE_LANES.map((_, i) => csvCell(c.v[i]))]),
          })}
        />
      </div>
      <div aria-hidden="true" style={{ fontSize: "var(--fs-xs)", marginTop: "var(--sp-1)" }}>
        Height is latency on a log scale (µs). Read lanes and write lanes; within each, p50 is faintest and p99 is solid. Drag to rotate.
      </div>
    </figure>
  );
}
