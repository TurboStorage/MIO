// Latency spectrogram: time x latency-bucket heatmap (2D canvas) beside its 3D waterfall (three.js, same grid).
// Source: per-second rows (LatSecond) when recorded, else the row's whole hist64. See spectrogramData.ts for the rule.
import { fsPx } from "../../../../uiTokens";
import { useEffect, useMemo, useRef, useState } from "react";
import * as THREE from "three";
import { OrbitControls } from "three/examples/jsm/controls/OrbitControls.js";
import type { LatSecond } from "../../../../types";
import { SPEC_BIN_COUNT, binEdgeUs, normalisedColumn, spectrogramFromHist, spectrogramFromSeconds, type Spectrogram } from "./spectrogramData";
import { VizFrame, cellStyle, headStyle, hasWebGL2, isDarkTheme, seqColor, tableStyle } from "./vizCommon";
import { fmtUs, nLabel } from "./vizMath";

export interface LatencySpectrogramProps {
  lps?: LatSecond[] | null;
  hist?: [number, number][] | null;
  title?: string;
  dark?: boolean;
}

const W = 640;
const H = 300;
const PAD_L = 64;
const PAD_B = 34;

function fmtEdgeLabel(us: number): string {
  return us >= 1000 ? `${(us / 1000).toFixed(us >= 10000 ? 0 : 1)} ms` : `${us.toFixed(us >= 10 ? 0 : 1)} us`;
}

function Heatmap({ sp, dark }: { sp: Spectrogram; dark: boolean }) {
  const ref = useRef<HTMLCanvasElement>(null);
  useEffect(() => {
    const c = ref.current;
    if (!c || sp.columns.length === 0) return;
    const ctx = c.getContext("2d");
    if (!ctx) return;
    const plotW = W - PAD_L - 8;
    const plotH = H - PAD_B - 8;
    ctx.clearRect(0, 0, W, H);
    const cw = plotW / sp.columns.length;
    const bh = plotH / SPEC_BIN_COUNT;
    const logMax = Math.log1p(sp.maxMass || 1);
    sp.columns.forEach((col, x) => {
      for (let b = 0; b < SPEC_BIN_COUNT; b++) {
        const m = col.mass[b];
        // Empty bins stay blank (no mass is not zero latency; a column with no ops shows as a gap).
        if (!(m > 0)) continue;
        const t = Math.log1p(m) / logMax;
        ctx.fillStyle = seqColor(t, dark);
        // Low latency at the bottom: bin 0 drawn last row.
        ctx.fillRect(PAD_L + x * cw, 4 + plotH - (b + 1) * bh, Math.max(1, cw - 0.5), Math.max(1, bh - 0.5));
      }
    });
    ctx.fillStyle = dark ? "#b0b8c8" : "#4b546b";
    ctx.font = `${fsPx("xs")}px Consolas, monospace`;
    ctx.textAlign = "right";
    for (let b = 0; b <= SPEC_BIN_COUNT; b += 4) {
      const y = 4 + plotH - b * bh;
      ctx.fillText(fmtEdgeLabel(binEdgeUs(b)), PAD_L - 6, y + 3);
    }
    ctx.textAlign = "center";
    const ticks = Math.min(sp.columns.length, 8);
    for (let k = 0; k <= ticks; k++) {
      const i = Math.min(sp.columns.length - 1, Math.round((k / ticks) * (sp.columns.length - 1)));
      ctx.fillText(`${sp.columns[i].t}s`, PAD_L + i * cw + cw / 2, H - 12);
    }
    ctx.fillText("time (s from measured start)", PAD_L + plotW / 2, H - 1);
  }, [sp, dark]);
  return <canvas ref={ref} width={W} height={H} style={{ width: "100%", maxWidth: W, height: "auto", display: "block" }} aria-hidden="true" />;
}

function Waterfall({ sp, dark }: { sp: Spectrogram; dark: boolean }) {
  const host = useRef<HTMLDivElement>(null);
  const [ok] = useState(() => hasWebGL2());
  useEffect(() => {
    const el = host.current;
    if (!el || !ok || sp.columns.length === 0) return;
    const nx = sp.columns.length;
    const nz = SPEC_BIN_COUNT;
    const renderer = new THREE.WebGLRenderer({ antialias: true, alpha: true });
    renderer.setPixelRatio(Math.min(window.devicePixelRatio, 2));
    renderer.setSize(W, H);
    el.appendChild(renderer.domElement);
    const scene = new THREE.Scene();
    const camera = new THREE.PerspectiveCamera(35, W / H, 0.1, 100);
    // The camera frames the ridge block; the mesh is centred on the origin and its height is a fraction of its width.
    const ridgeH = Math.min(nx, 40) * 0.3;
    camera.position.set(nx * 0.5, nx * 0.42 + ridgeH, nz * 0.95);
    camera.lookAt(0, ridgeH / 3, 0);
    // Heights and colour share one log scale of each second's own distribution (share of its mass), so a slow tail
    // that a linear height hides still shows as a ridge at the back. Zero cells stay on the floor and draw nothing.
    const verts = new Float32Array(nx * nz * 3);
    const cols = new Float32Array(nx * nz * 3);
    const norm = sp.columns.map((c) => normalisedColumn(c));
    let peak = 0;
    norm.forEach((n) => n.forEach((v) => (peak = Math.max(peak, v))));
    const sx = (nx - 1) || 1;
    for (let x = 0; x < nx; x++) {
      for (let z = 0; z < nz; z++) {
        const i = (x * nz + z) * 3;
        const t = peak > 0 ? Math.log1p((norm[x][z] / peak) * 100) / Math.log1p(100) : 0;
        verts[i] = (x - sx / 2);
        verts[i + 1] = t * ridgeH;
        verts[i + 2] = z - nz / 2;
        const rgb = seqColor(t, dark).match(/\d+/g)!.map(Number);
        cols[i] = rgb[0] / 255;
        cols[i + 1] = rgb[1] / 255;
        cols[i + 2] = rgb[2] / 255;
      }
    }
    const idx: number[] = [];
    // Quads with every corner on the floor are left out: the flat slab under the ridges was the rough edge.
    const lift = (i: number) => verts[i * 3 + 1] > 0;
    for (let x = 0; x < nx - 1; x++) {
      for (let z = 0; z < nz - 1; z++) {
        const a = x * nz + z;
        const b = (x + 1) * nz + z;
        if (!(lift(a) || lift(a + 1) || lift(b) || lift(b + 1))) continue;
        idx.push(a, b, a + 1, b, b + 1, a + 1);
      }
    }
    const g = new THREE.BufferGeometry();
    g.setAttribute("position", new THREE.BufferAttribute(verts, 3));
    g.setAttribute("color", new THREE.BufferAttribute(cols, 3));
    g.setIndex(idx);
    g.computeVertexNormals();
    const mat = new THREE.MeshBasicMaterial({ vertexColors: true, side: THREE.DoubleSide });
    const mesh = new THREE.Mesh(g, mat);
    scene.add(mesh);
    const controls = new OrbitControls(camera, renderer.domElement);
    controls.enableDamping = false;
    const draw = () => renderer.render(scene, camera);
    controls.addEventListener("change", draw);
    draw();
    return () => {
      controls.dispose();
      g.dispose();
      mat.dispose();
      renderer.dispose();
      renderer.forceContextLoss();
      renderer.domElement.remove();
    };
  }, [sp, dark, ok]);
  if (!ok) return <p style={{ fontSize: "var(--fs-sm)", color: "var(--muted)" }}>3D waterfall needs WebGL2; the heatmap above shows the same grid.</p>;
  return <div ref={host} style={{ width: "100%", maxWidth: W, height: "auto", minHeight: 200 }} aria-hidden="true" />;
}

export function LatencySpectrogram({ lps, hist, title = "Latency spectrogram", dark }: LatencySpectrogramProps) {
  const isDark = dark ?? isDarkTheme();
  const sp = useMemo(() => (lps && lps.length ? spectrogramFromSeconds(lps) : hist && hist.length ? spectrogramFromHist(hist) : spectrogramFromSeconds(null)), [lps, hist]);
  const summary = sp.source === "none"
    ? "No latency data recorded for this row."
    : `${title}: ${sp.columns.length} column${sp.columns.length === 1 ? "" : "s"}, ${sp.plottedOps.toLocaleString("en-US")} ops drawn, ${sp.unplottedOps.toLocaleString("en-US")} above p99.9 not drawn. ${sp.takeaway}`;
  const exportRows = () => ({
    headers: ["Second (s)", "Source", "Ops", "Drawn ops"],
    rows: sp.columns.map((c) => {
      let drawn = 0;
      for (const v of c.mass) drawn += v;
      return [c.t, sp.source, c.ops, Math.round(drawn)];
    }),
  });
  if (sp.source === "none") {
    return <VizFrame title={title} takeaway={sp.takeaway} n={nLabel(0, "second")} summary={summary} rows={exportRows}>{null}</VizFrame>;
  }
  const table = (
    <table style={tableStyle}>
      <thead>
        <tr>
          <th style={headStyle}>second</th>
          <th style={cellStyle}>ops</th>
          <th style={cellStyle}>drawn ops</th>
        </tr>
      </thead>
      <tbody>
        {sp.columns.map((c) => {
          let drawn = 0;
          for (const v of c.mass) drawn += v;
          return (
            <tr key={c.t}>
              <td style={headStyle}>{c.t}</td>
              <td style={cellStyle}>{c.ops.toLocaleString("en-US")}</td>
              <td style={cellStyle}>{Math.round(drawn).toLocaleString("en-US")}</td>
            </tr>
          );
        })}
      </tbody>
    </table>
  );
  return (
    <VizFrame
      title={title}
      takeaway={sp.takeaway}
      n={nLabel(sp.columns.length, sp.source === "per_second" ? "second" : "row")}
      caveat={sp.caption}
      summary={summary}
      table={table}
      rows={exportRows}
    >
      <div style={{ display: "grid", gridTemplateColumns: "minmax(0,1.1fr) minmax(0,1fr)", gap: "var(--sp-3)", alignItems: "start" }}>
        <div>
          <div style={{ fontSize: "var(--fs-xs)", color: "var(--muted)" }}>Heatmap (log count, latency bucket against time)</div>
          <Heatmap sp={sp} dark={isDark} />
        </div>
        <div>
          <div style={{ fontSize: "var(--fs-xs)", color: "var(--muted)" }}>3D waterfall (each second's own shape)</div>
          <Waterfall sp={sp} dark={isDark} />
        </div>
      </div>
      <div style={{ fontSize: "var(--fs-xs)", color: "var(--muted)", marginTop: "var(--sp-1)" }}>
        Ops outside the fixed range {fmtUs(1)} to {fmtUs(2 ** 24)} (clamped to the edge bins): {Math.round(sp.clampedOps).toLocaleString("en-US")}.
      </div>
    </VizFrame>
  );
}
