// Drive-map volume: QD x read mix x block size as a 3D volume (three.js) with one slicing plane per axis, the 2D
// slice beside it, an iso-latency region (cells at or above a chosen percentile of the measured values), and one
// heatmap per read mix. Only cells MapIO measured carry colour. Missing cells are blank (dashed outline in 3D, a
// labelled gap in 2D) and skipped cells show the planner's reason; neither is drawn as zero.
import { Fragment, useEffect, useMemo, useRef, useState, type RefObject } from "react";
import * as THREE from "three";
import { OrbitControls } from "three/examples/jsm/controls/OrbitControls.js";
import type { BenchResult } from "../../../../types";
import { blockLabel, buildVolume, isoCells, mixMatrices, slice2d, type DriveVolume, type SkippedCell, type SliceAxis, type VolumeCell, type VolumeMetric } from "./driveMapData";
import { VizFrame, cellStyle, hasWebGL2, headStyle, isDarkTheme, seqColor, tableStyle } from "./vizCommon";
import { fmtNum, fmtUs, log2, nLabel } from "./vizMath";

export interface DriveMapVolumeProps {
  rows: BenchResult[] | null | undefined;
  skipped?: SkippedCell[] | null;
  metric?: VolumeMetric;
  title?: string;
  dark?: boolean;
}

const W = 520;
const H = 380;
const AXIS_NAMES: Record<SliceAxis, string> = { qd: "QD", mix: "read %", block: "block" };

/** Short block label for a narrow column: 512, 1K, 64K, 1M. */
function compactBlock(bs: number): string {
  if (bs >= 1 << 20) return `${bs / (1 << 20)}M`;
  if (bs >= 1 << 10) return `${bs / (1 << 10)}K`;
  return String(bs);
}

function cellValueLabel(v: VolumeMetric, x: number | null): string {
  return v === "iops" ? fmtNum(x, 0) : fmtUs(x);
}

function Volume3D({ vol, sliceAxis, sliceIndex, isoThreshold, dark }: { vol: DriveVolume; sliceAxis: SliceAxis; sliceIndex: number; isoThreshold: number | null; dark: boolean }) {
  const host = useRef<HTMLDivElement>(null);
  const [ok] = useState(() => hasWebGL2());
  useEffect(() => {
    const el = host.current;
    if (!el || !ok || vol.counts.total === 0) return;
    const renderer = new THREE.WebGLRenderer({ antialias: true, alpha: true });
    renderer.setPixelRatio(Math.min(window.devicePixelRatio, 2));
    renderer.setSize(W, H);
    el.appendChild(renderer.domElement);
    const scene = new THREE.Scene();
    const nq = Math.max(1, vol.qds.length);
    const nm = Math.max(1, vol.mixes.length);
    const nb = Math.max(1, vol.blocks.length);
    const span = Math.max(nq, nm, nb);
    const camera = new THREE.PerspectiveCamera(35, W / H, 0.1, 200);
    camera.position.set(span * 1.6, span * 1.1, span * 1.6);
    camera.lookAt(0, 0, 0);
    const pos = (a: number, b: number, c: number) => new THREE.Vector3(a - nq / 2 + 0.5, b - nm / 2 + 0.5, c - nb / 2 + 0.5);
    const geoBox = new THREE.BoxGeometry(0.82, 0.82, 0.82);
    const geos: THREE.BufferGeometry[] = [geoBox];
    const mats: THREE.Material[] = [];
    const span01 = (v: number) => {
      const lo = vol.log2Min ?? 0;
      const hi = vol.log2Max ?? 1;
      return hi > lo ? (log2(v) - lo) / (hi - lo) : 0.5;
    };
    vol.cells.forEach((plane, a) => plane.forEach((row, b) => row.forEach((cell, c) => {
      if (cell.status === "ok") {
        const m = new THREE.MeshBasicMaterial({ color: seqColor(span01(cell.value as number), dark), transparent: true, opacity: 0.92 });
        mats.push(m);
        const mesh = new THREE.Mesh(geoBox, m);
        mesh.position.copy(pos(a, b, c));
        scene.add(mesh);
      } else if (cell.status === "missing") {
        // Dashed-look outline for a cell that was not measured: a faint wire box, no fill.
        const edges = new THREE.EdgesGeometry(geoBox);
        const lm = new THREE.LineBasicMaterial({ color: dark ? 0x64748b : 0x94a3b8, transparent: true, opacity: 0.35 });
        geos.push(edges);
        mats.push(lm);
        const line = new THREE.LineSegments(edges, lm);
        line.position.copy(pos(a, b, c));
        scene.add(line);
      }
    })));
    if (isoThreshold != null) {
      for (const it of isoCells(vol, isoThreshold)) {
        const m = new THREE.MeshBasicMaterial({ color: dark ? 0xfcc83c : 0xb45309, transparent: true, opacity: 0.35, depthWrite: false });
        mats.push(m);
        const mesh = new THREE.Mesh(new THREE.BoxGeometry(1.02, 1.02, 1.02), m);
        geos.push(mesh.geometry);
        mesh.position.copy(pos(it.a, it.b, it.c));
        scene.add(mesh);
      }
    }
    // Slicing plane for the chosen axis at its index.
    const planeMat = new THREE.MeshBasicMaterial({ color: dark ? 0x38bdf8 : 0x0369a1, transparent: true, opacity: 0.18, side: THREE.DoubleSide, depthWrite: false });
    mats.push(planeMat);
    const pg = new THREE.PlaneGeometry(span + 1, span + 1);
    geos.push(pg);
    const plane = new THREE.Mesh(pg, planeMat);
    const idx = Math.max(0, sliceIndex);
    if (sliceAxis === "qd") {
      plane.rotation.y = Math.PI / 2;
      plane.position.set(idx - nq / 2 + 0.5, 0, 0);
    } else if (sliceAxis === "mix") {
      plane.rotation.x = Math.PI / 2;
      plane.position.set(0, idx - nm / 2 + 0.5, 0);
    } else {
      plane.position.set(0, 0, idx - nb / 2 + 0.5);
    }
    scene.add(plane);
    const controls = new OrbitControls(camera, renderer.domElement);
    const draw = () => renderer.render(scene, camera);
    controls.addEventListener("change", draw);
    draw();
    return () => {
      controls.dispose();
      geos.forEach((g) => g.dispose());
      mats.forEach((m) => m.dispose());
      renderer.dispose();
      renderer.forceContextLoss();
      renderer.domElement.remove();
    };
  }, [vol, sliceAxis, sliceIndex, isoThreshold, dark, ok]);
  if (!ok) return <p style={{ fontSize: "var(--fs-sm)", color: "var(--muted)" }}>3D volume needs WebGL2; the slice and matrices below show the same cells.</p>;
  return <div ref={host} style={{ width: "100%", maxWidth: W, minHeight: 220 }} aria-hidden="true" />;
}

/** Width of an element in CSS px, kept current by a ResizeObserver (label and layout choices depend on it). */
function useWidth<T extends HTMLElement>(): [RefObject<T | null>, number] {
  const ref = useRef<T | null>(null);
  const [w, setW] = useState(0);
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const ro = new ResizeObserver(([entry]) => setW(entry.contentRect.width));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);
  return [ref, w];
}

/** The 2D slice and the mix heatmaps are HTML grids, not scaled SVG: text stays at the type scale, never shrinks. */
const LABEL_COL = 56;
/** A 2D cell shows its value only when it is at least this wide (px); narrower cells keep the colour and the table has the value. */
const VALUE_MIN_W = 40;

function Slice2D({ vol, axis, index, dark }: { vol: DriveVolume; axis: SliceAxis; index: number; dark: boolean }) {
  const s = slice2d(vol, axis, index);
  const lo = vol.log2Min ?? 0;
  const hi = vol.log2Max ?? 1;
  const [ref, w] = useWidth<HTMLDivElement>();
  const cols = s.cols.length;
  const cellW = w > 0 ? (w - LABEL_COL) / Math.max(1, cols) : 0;
  const rowH = Math.min(40, Math.max(18, Math.floor(336 / Math.max(1, s.rows.length))));
  const colHead = (c: number) => (axis === "block" ? (s.colAxis === "read %" ? `${c}%` : compactBlock(c)) : s.colAxis === "block" ? compactBlock(c) : `${c}%`);
  const rowHead = (r: number) => (axis === "qd" ? `${r}%` : `QD ${r}`);
  const fill = (cell: VolumeCell) => (cell.status === "ok" ? seqColor(hi > lo ? (log2(cell.value as number) - lo) / (hi - lo) : 0.5, dark) : "transparent");
  const tip = (r: number, c: number, cell: VolumeCell) => `${s.rowAxis} ${r}, ${s.colAxis} ${c}: ${cell.status === "ok" ? cellValueLabel(vol.metric, cell.value) : cell.status === "skipped" ? `skipped (${cell.reason})` : "not run"}`;
  return (
    <div ref={ref} role="img" aria-label={`2D slice at ${s.fixed}`} style={{ fontSize: "var(--fs-xs)", color: "var(--text)" }}>
      <div style={{ marginLeft: LABEL_COL, color: "var(--text)" }}>{`${s.fixed}: rows ${s.rowAxis}, columns ${s.colAxis}`}</div>
      <div style={{ display: "grid", gridTemplateColumns: `${LABEL_COL}px repeat(${cols}, minmax(0, 1fr))`, gap: 2, marginTop: "var(--sp-1)" }}>
        <span />
        {s.cols.map((c) => (
          <span key={`c${c}`} style={{ color: "var(--muted)", textAlign: "center", whiteSpace: "nowrap" }}>{colHead(c)}</span>
        ))}
        {s.rows.map((r, i) => (
          <Fragment key={`r${r}`}>
            <span style={{ color: "var(--muted)", textAlign: "right", paddingRight: "var(--sp-1)", alignSelf: "center", whiteSpace: "nowrap" }}>{rowHead(r)}</span>
            {s.cols.map((c, j) => {
              const cell = s.grid[i][j];
              const showValue = cell.status === "ok" && cellW >= VALUE_MIN_W;
              return (
                <div
                  key={`${r}-${c}`}
                  title={tip(r, c, cell)}
                  style={{ height: rowH, background: fill(cell), border: cell.status === "ok" ? "none" : "1px dashed var(--line-strong)", borderRadius: "var(--r-sm)", display: "flex", alignItems: "center", justifyContent: "center", fontFamily: "var(--font-mono)", color: "var(--text)" }}
                >
                  {showValue ? cellValueLabel(vol.metric, cell.value) : null}
                </div>
              );
            })}
          </Fragment>
        ))}
      </div>
    </div>
  );
}

/** Mix heatmaps per row of k: the most that fit at MIX_MIN_W, so a row is never left with a hole. */
const MIX_MIN_W = 180;
const MIX_GAP = 12;
function perRow(n: number, width: number): number {
  for (let k = n; k >= 1; k--) if (k * MIX_MIN_W + (k - 1) * MIX_GAP <= width) return k;
  return 1;
}
function lcm(a: number, b: number): number {
  const gcd = (x: number, y: number): number => (y ? gcd(y, x % y) : x);
  return (a * b) / gcd(a, b);
}

function Matrices({ vol, dark }: { vol: DriveVolume; dark: boolean }) {
  const ms = mixMatrices(vol);
  const lo = vol.log2Min ?? 0;
  const hi = vol.log2Max ?? 1;
  const [ref, w] = useWidth<HTMLDivElement>();
  const n = ms.length;
  const k = w > 0 ? perRow(n, w) : n;
  // Every row spans the same columns: full rows take L / k each, the short last row takes L / r each, so no hole is left.
  const r = n % k || k;
  const L = lcm(k, r);
  return (
    <div ref={ref} style={{ display: "grid", gridTemplateColumns: `repeat(${L}, minmax(0, 1fr))`, gap: "var(--sp-3)" }}>
      {ms.map((m, idx) => {
        const span = idx >= n - r ? L / r : L / k;
        return (
          <div key={m.mix} role="img" aria-label={`read ${m.mix} percent heatmap`} style={{ gridColumn: `span ${span}`, minWidth: 0 }}>
            <div style={{ fontSize: "var(--fs-xs)", color: "var(--text)", marginBottom: "var(--sp-1)" }}>{`read ${m.mix}%`}</div>
            <div style={{ display: "grid", gridTemplateColumns: `28px repeat(${vol.blocks.length}, minmax(0, 1fr))`, gap: 1 }}>
              {m.grid.map((row, i) => (
                <Fragment key={i}>
                  <span style={{ fontSize: "var(--fs-xs)", color: "var(--muted)", textAlign: "right", paddingRight: "var(--sp-1)", lineHeight: "14px" }}>{vol.qds[i]}</span>
                  {row.map((cell, j) => (
                    <div
                      key={j}
                      title={`QD ${vol.qds[i]}, ${blockLabel(vol.blocks[j])}: ${cell.status === "ok" ? cellValueLabel(vol.metric, cell.value) : cell.status === "skipped" ? `skipped (${cell.reason})` : "not run"}`}
                      style={{ height: 14, background: cell.status === "ok" ? seqColor(hi > lo ? (log2(cell.value as number) - lo) / (hi - lo) : 0.5, dark) : "transparent", border: cell.status === "ok" ? "none" : "1px dashed var(--line-strong)", borderRadius: 2 }}
                    />
                  ))}
                </Fragment>
              ))}
            </div>
          </div>
        );
      })}
    </div>
  );
}

export function DriveMapVolume({ rows, skipped, metric = "lat", title = "Drive map volume", dark }: DriveMapVolumeProps) {
  const isDark = dark ?? isDarkTheme();
  const vol = useMemo(() => buildVolume(rows, skipped, { metric, q: 0.99 }), [rows, skipped, metric]);
  const [axis, setAxis] = useState<SliceAxis>("mix");
  const [index, setIndex] = useState(0);
  const [isoPct, setIsoPct] = useState<number | null>(null);
  const values = useMemo(() => vol.cells.flat(2).filter((c) => c.status === "ok").map((c) => c.value as number).sort((a, b) => a - b), [vol]);
  const isoThreshold = isoPct == null || values.length === 0 ? null : values[Math.min(values.length - 1, Math.floor((isoPct / 100) * values.length))];
  const axisLen = axis === "qd" ? vol.qds.length : axis === "mix" ? vol.mixes.length : vol.blocks.length;
  const summary = `${title}: ${vol.takeaway} Higher values are ${metric === "lat" ? "slower latency" : "more IOPS"}.`;
  const exportRows = () => ({
    headers: ["QD", "Read (%)", "Block size (B)", metric === "lat" ? "p99 (µs)" : "IOPS", "Min", "Max", "Repeats", "Status"],
    rows: vol.qds.flatMap((q, a) =>
      vol.mixes.flatMap((m, b) =>
        vol.blocks.map((bs, c) => {
          const cell = vol.cells[a][b][c];
          return [
            q,
            m,
            bs,
            cell.status === "ok" ? (cell.value ?? "") : "",
            cell.status === "ok" && cell.repeats > 1 ? (cell.min ?? "") : "",
            cell.status === "ok" && cell.repeats > 1 ? (cell.max ?? "") : "",
            cell.repeats,
            cell.status === "skipped" ? `skipped: ${cell.reason}` : cell.status,
          ];
        }),
      ),
    ),
  });
  if (vol.counts.total === 0) {
    return <VizFrame title={title} takeaway="No drive-map cells recorded." n={nLabel(0, "cell")} summary={summary} rows={exportRows}>{null}</VizFrame>;
  }
  const table = (
    <table style={{ ...tableStyle, width: "100%" }}>
      <thead>
        <tr>
          <th style={headStyle}>QD</th>
          <th style={headStyle}>read %</th>
          <th style={headStyle}>block</th>
          <th style={cellStyle}>{metric === "lat" ? "p99" : "IOPS"}</th>
          <th style={cellStyle} title="Smallest value over the cell's repeats">min</th>
          <th style={cellStyle} title="Largest value over the cell's repeats">max</th>
          <th style={{ ...cellStyle, textAlign: "left" }}>status</th>
        </tr>
      </thead>
      <tbody>
        {vol.qds.flatMap((q, a) => vol.mixes.flatMap((m, b) => vol.blocks.map((bs, c) => {
          const cell = vol.cells[a][b][c];
          return (
            <tr key={`${q}-${m}-${bs}`}>
              <td style={headStyle}>{q}</td>
              <td style={headStyle}>{m}</td>
              <td style={headStyle}>{blockLabel(bs)}</td>
              <td style={cellStyle}>{cell.status === "ok" ? cellValueLabel(metric, cell.value) : "no data"}</td>
              <td style={cellStyle}>{cell.status === "ok" && cell.repeats > 1 ? cellValueLabel(metric, cell.min) : "-"}</td>
              <td style={cellStyle}>{cell.status === "ok" && cell.repeats > 1 ? cellValueLabel(metric, cell.max) : "-"}</td>
              <td style={{ ...cellStyle, textAlign: "left" }}>{cell.status === "ok" ? `measured${cell.repeats > 1 ? ` (${cell.repeats} runs)` : ""}` : cell.status === "skipped" ? `skipped: ${cell.reason}` : `not run${cell.repeats ? " (no value)" : ""}`}</td>
            </tr>
          );
        })))}
      </tbody>
    </table>
  );
  return (
    <VizFrame
      title={title}
      takeaway={vol.takeaway}
      n={nLabel(vol.counts.ok, "measured cell")}
      caveat={`${metric === "lat" ? "p99 latency from each cell's histogram" : "IOPS"}; ${vol.counts.missing} not run and ${vol.counts.skipped} skipped are blank, not zero`}
      summary={summary}
      table={table}
      rows={exportRows}
    >
      <div style={{ display: "flex", flexWrap: "wrap", gap: "var(--sp-3)", alignItems: "center", fontSize: "var(--fs-sm)", marginBottom: "var(--sp-2)" }}>
        <label>
          Slice axis{" "}
          <select value={axis} onChange={(e) => { setAxis(e.target.value as SliceAxis); setIndex(0); }}>
            {(Object.keys(AXIS_NAMES) as SliceAxis[]).map((a) => <option key={a} value={a}>{AXIS_NAMES[a]}</option>)}
          </select>
        </label>
        <label>
          Position{" "}
          <input type="range" min={0} max={Math.max(0, axisLen - 1)} value={Math.min(index, axisLen - 1)} onChange={(e) => setIndex(Number(e.target.value))} />
        </label>
        <label>
          Iso region (metric at or above){" "}
          <select value={isoPct ?? ""} onChange={(e) => setIsoPct(e.target.value === "" ? null : Number(e.target.value))}>
            <option value="">off</option>
            <option value="50">median and up</option>
            <option value="75">top quarter</option>
            <option value="90">top 10%</option>
          </select>
        </label>
      </div>
      <div style={{ display: "grid", gridTemplateColumns: "minmax(0,1.2fr) minmax(0,1fr)", gap: "var(--sp-3)", alignItems: "start" }}>
        <div>
          <div style={{ fontSize: "var(--fs-xs)", color: "var(--muted)" }}>3D volume (plane = chosen slice{isoThreshold != null ? "; amber = iso region" : ""})</div>
          <Volume3D vol={vol} sliceAxis={axis} sliceIndex={index} isoThreshold={isoThreshold} dark={isDark} />
        </div>
        <div>
          <div style={{ fontSize: "var(--fs-xs)", color: "var(--muted)" }}>2D slice</div>
          <Slice2D vol={vol} axis={axis} index={index} dark={isDark} />
        </div>
      </div>
      <div style={{ fontSize: "var(--fs-xs)", color: "var(--muted)", margin: "var(--sp-3) 0 var(--sp-1)" }}>One heatmap per read mix (rows QD, columns block size)</div>
      <Matrices vol={vol} dark={isDark} />
    </VizFrame>
  );
}
