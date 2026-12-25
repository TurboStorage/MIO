// Per-second views of one run's series files or of a file picked from disk (PLAN-result-charts.md, "Charts with
// per-second data"). Data comes from the backend bench_series command (api.benchSeries / api.benchSeriesPath), which
// reads the whole file (no cap) and returns at most maxPoints min/max/mean buckets; a zoom asks again for the window.
// Pure builders live in ../../charts/perSecond.ts (tested on real files in scripts/checks/charts-per-second.test.mjs).
import { fsPx } from "../../uiTokens";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api } from "../../api";
import type { SeriesResponse } from "../../charts/contracts";
import {
  axisExtent,
  densityGrid,
  iopsSeries,
  latHeat,
  latTickLabel,
  latTicksUs,
  secLinesFromSeries,
  latPointsFromCsv,
  latPointsFromRun,
  latPointsFromSecSeries,
  pathByTemperature,
  pathSegments,
  throughputSeries,
  valueAt,
  waSeries,
  zonesAndChanges,
  type Density,
  type LatHeat,
  type LatPoint,
  type PathPoint,
  type ThroughputSeries,
} from "../../charts/perSecond";
import type { BenchResult } from "../../types";
import type { DpTier } from "../../driveProfile";
import Plot3D, { type Plot3DMark } from "../Plot3D";
import SeriesChart from "./SeriesChart";
import { ChartExport } from "../ChartExport";
import { csvCell } from "../../export/chartRows";
import "./perSecond.css";

export type PerSecondSource =
  | { kind: "run"; runId: number; files: string[]; results: BenchResult[] }
  | { kind: "path"; path: string };

type View = "throughput" | "iops" | "path3d" | "density" | "lat3d" | "latheat" | "wa";
const VIEWS: { id: View; label: string }[] = [
  { id: "throughput", label: "Throughput, zones and temperature" },
  { id: "iops", label: "IOPS over time" },
  { id: "path3d", label: "GB × °C × MB/s (3D)" },
  { id: "density", label: "Throughput density" },
  { id: "lat3d", label: "Latency vs in-flight vs MB/s (3D)" },
  { id: "latheat", label: "Latency buckets per second" },
  { id: "wa", label: "Write amplification" },
];
const C_MBPS = "#22d3ee", C_TEMP = "#ff895b", C_WA = "#fbb024", C_MARK = "#e11d48", C_IOPS = "#a3e635";

/** Cool (blue) to hot (red) for a 0..1 position. */
export function heat(f: number): string {
  const x = Math.max(0, Math.min(1, f));
  const h = 220 - 220 * x;
  return `hsl(${h.toFixed(0)}, 80%, ${(55 - 8 * x).toFixed(0)}%)`;
}

const fetchSeries = (src: PerSecondSource, file: string, fromS?: number, toS?: number, maxPoints?: number): Promise<SeriesResponse> =>
  src.kind === "run" ? api.benchSeries({ runId: src.runId, file, fromS, toS, maxPoints }) : api.benchSeriesPath(src.path, fromS, toS, maxPoints);

const isBins = (f: string) => /\.bins\.jsonl$/i.test(f);
const isCsv = (f: string) => /\.csv$/i.test(f);

// Tick labels for the 3D axes (Plot3D's fmt): units on every axis.
const fmtMbps = (v: number) => `${Math.round(v).toLocaleString("en-US")} MB/s`;
const fmtC = (v: number) => `${Math.round(v)} °C`;
const fmtGb = (v: number) => `${Math.round(v).toLocaleString("en-US")} GB`;
const fmtLatUs = (v: number) => (v >= 1000 ? `${+(v / 1000).toPrecision(3)} ms` : `${+v.toPrecision(3)} µs`);
const fmtPlain = (v: number) => `${+v.toPrecision(3)}`;

/** Indices whose labels are drawn on a 3D view: the first, the last and the hottest point. The rest read on hover. */
function labelledIdx(temps: (number | null)[]): Set<number> {
  const idx = new Set<number>();
  if (!temps.length) return idx;
  idx.add(0);
  idx.add(temps.length - 1);
  let hot = -1;
  temps.forEach((t, i) => { if (t !== null && (hot < 0 || t > (temps[hot] as number))) hot = i; });
  if (hot >= 0) idx.add(hot);
  return idx;
}

/** Path segments with their labels kept only on the labelled points (the others are copied without a label). */
function thinPathLabels(segs: PathPoint[][]): PathPoint[][] {
  const keep = labelledIdx(segs.flat().map((q) => q.y));
  let k = 0;
  return segs.map((seg) => seg.map((q) => (keep.has(k++) ? q : { x: q.x, y: q.y, z: q.z })));
}

/** The result row a series file belongs to (its telemetry file or its 100 ms series file). */
function rowFor(results: BenchResult[], file: string): BenchResult | undefined {
  return results.find((r) => r.telemetry?.file === file || r.series_file === file);
}

export default function PerSecondViews(props: { source: PerSecondSource; tiers?: DpTier[] | null }) {
  const src = props.source;
  const files = src.kind === "run" ? src.files : [src.path];
  const [file, setFile] = useState(() => files.find(isBins) ?? files[0] ?? "");
  const [view, setView] = useState<View>("throughput");
  const [whole, setWhole] = useState<SeriesResponse | null>(null);
  const [win, setWinResp] = useState<SeriesResponse | null>(null);
  const [temp, setTemp] = useState<SeriesResponse | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const reqId = useRef(0);

  useEffect(() => {
    if (!files.includes(file)) setFile(files.find(isBins) ?? files[0] ?? "");
  }, [files.join("\n")]);

  const row = src.kind === "run" ? rowFor(src.results, file) : undefined;
  // IOPS always comes from a 100 ms .bins.jsonl (its ops column) or a drive-profile csv: a telemetry file picks its
  // row's bins file automatically, so there is no choice to make there.
  const iopsFile = isBins(file) || isCsv(file) ? file : row?.series_file ?? null;
  // The file picker is shown only for views where the file changes what is drawn.
  const pickerViews: View[] = ["throughput", "path3d", "density", "wa"];

  // Whole file (for the range, the 3D views and density), then the row's telemetry file for °C when the series has none.
  useEffect(() => {
    if (!file) return;
    let live = true;
    setWhole(null); setWinResp(null); setTemp(null); setErr(null);
    fetchSeries(src, file, undefined, undefined, 2000)
      .then((r) => { if (live) { setWhole(r); setWinResp(r); } })
      .catch((e) => live && setErr(String(e)));
    const tf = row?.telemetry?.file;
    if (src.kind === "run" && tf && tf !== file)
      fetchSeries(src, tf, undefined, undefined, 2000).then((r) => live && setTemp(r)).catch(() => {});
    return () => { live = false; };
  }, [src.kind === "run" ? `${src.runId}` : src.path, file]);

  const range = useMemo<[number, number]>(() => (whole && whole.t_s.length ? [whole.t_s[0], whole.t_s[whole.t_s.length - 1]] : [0, 1]), [whole]);
  const onWindow = useCallback(
    (fromS: number, toS: number, maxPoints: number) => {
      if (!whole || !file) return;
      const id = ++reqId.current;
      fetchSeries(src, file, fromS, toS, Math.round(maxPoints))
        .then((r) => { if (id === reqId.current) setWinResp(r); })
        .catch((e) => setErr(String(e)));
    },
    [whole, file],
  );

  const wholeT = useMemo(() => (whole ? withTemp(throughputSeries(whole), temp) : null), [whole, temp]);
  const winT = useMemo(() => (win ? withTemp(throughputSeries(win), temp) : null), [win, temp]);

  return (
    <div className="ps-views">
      <div className="ps-bar">
        {src.kind === "run" && files.length > 1 && pickerViews.includes(view) && (
          <select value={file} onChange={(e) => setFile(e.target.value)} aria-label="Series file">
            {files.map((f) => <option key={f} value={f}>{f}</option>)}
          </select>
        )}
        {VIEWS.map((v) => (
          <button key={v.id} type="button" className="btn ps-tab" aria-pressed={view === v.id} onClick={() => setView(v.id)}>{v.label}</button>
        ))}
        <ChartExport
          scope=".ps-views"
          title={`Per-second chart · ${view}`}
          rows={() => {
            if (!win) return { headers: ["Time (s)"], rows: [] };
            const fields = win.fields.filter((f) => f.mean.length > 0);
            return {
              headers: ["Time (s)", "File", "View", ...fields.map((f) => f.name)],
              rows: win.t_s.map((t, i) => [
                csvCell(t),
                win.file,
                view,
                ...fields.map((f) => csvCell(f.mean[i])),
              ]),
            };
          }}
        />
      </div>
      {err && <div className="ps-warn">Could not read the series: {err}</div>}
      {!err && !whole && file && <div className="ps-note">Reading {file}…</div>}
      {!file && <div className="ps-note">This run saved no per-second series files.</div>}
      {whole && wholeT && winT && win && (
        <>
          <div className="ps-note">
            {whole.file} · {whole.kind} · {whole.total_samples.toLocaleString()} samples
            {win.per_bucket.some((n) => n > 1) ? ` · drawn as ${win.t_s.length.toLocaleString()} buckets (zoom for full detail)` : " · full detail"}
          </div>
          {view === "throughput" && <ThroughputView s={winT} whole={wholeT} range={range} onWindow={onWindow} row={row} tiers={props.tiers} />}
          {view === "iops" && <IopsView src={src} file={iopsFile} row={row} />}
          {view === "latheat" && <LatHeatView src={src} file={file} row={row} />}
          {view === "path3d" && <Path3DView s={wholeT} row={row} tiers={props.tiers} />}
          {view === "density" && <DensityView s={wholeT} perBucket={whole.per_bucket} />}
          {view === "lat3d" && <Lat3DView src={src} file={file} resp={whole} row={row} s={wholeT} />}
          {view === "wa" && <WaView resp={win.kind === "telemetry" ? win : temp} range={range} onWindow={win.kind === "telemetry" ? onWindow : undefined} row={row} />}
        </>
      )}
    </div>
  );
}

/** Fill °C from the row's telemetry series when the drawn series has none (a .bins.jsonl file). */
function withTemp(s: ThroughputSeries, tel: SeriesResponse | null): ThroughputSeries {
  if (!tel || s.temp_c.some((v) => v !== null)) return s;
  const ts = throughputSeries(tel);
  // telemetry t_s is seconds from the row start like the bins; good enough to colour by
  const temp_c = s.t_s.map((t) => valueAt(ts.t_s, ts.temp_c, t));
  return { ...s, temp_c, peakTemp: ts.peakTemp };
}

function zoneSource(row: BenchResult | undefined, tiers?: DpTier[] | null) {
  return { tiers: tiers ?? null, changepoints: row?.changepoints ?? null, cacheDrop: row?.cache_drop ?? null };
}

function ThroughputView(p: { s: ThroughputSeries; whole: ThroughputSeries; range: [number, number]; onWindow: (a: number, b: number, n: number) => void; row?: BenchResult; tiers?: DpTier[] | null }) {
  const { zones, changes } = useMemo(() => zonesAndChanges(p.whole, zoneSource(p.row, p.tiers)), [p.whole, p.row, p.tiers]);
  const hasTemp = p.s.temp_c.some((v) => v !== null);
  const topAt = useCallback((t: number) => {
    const g = valueAt(p.whole.t_s, p.whole.gb, t);
    return g === null ? null : `${g >= 100 ? Math.round(g) : g.toFixed(1)} GB`;
  }, [p.whole]);
  const markers = changes.map((c) => ({ t_s: c.t_s, label: c.label, color: C_MARK }));
  if (p.whole.peakTemp) markers.push({ t_s: p.whole.peakTemp.t_s, label: `peak ${p.whole.peakTemp.c.toFixed(1)} °C`, color: C_TEMP });
  return (
    <>
      <div className="ps-facts">
        {p.whole.peakTemp && <span>Peak temperature <b>{p.whole.peakTemp.c.toFixed(1)} °C</b> at {p.whole.peakTemp.t_s.toFixed(1)} s</span>}
        <span>Level changes <b>{changes.length}</b></span>
        {changes.map((c) => <span key={c.t_s}>{c.t_s.toFixed(1)} s{c.gb !== null ? ` (${c.gb.toFixed(1)} GB)` : ""}: <b>{c.label}</b></span>)}
        {!zones.length && <span>No zones: {p.tiers ? "the profile found one level" : "this row has no changepoints or cache drop"}</span>}
      </div>
      <SeriesChart
        t_s={p.s.t_s}
        series={[
          { name: "MB/s", color: C_MBPS, mean: p.s.mbps.mean, min: p.s.mbps.min, max: p.s.mbps.max },
          ...(hasTemp ? [{ name: "°C", color: C_TEMP, mean: p.s.temp_c, axis: "right" as const }] : []),
        ]}
        leftLabel="MB/s"
        rightLabel={hasTemp ? "°C" : undefined}
        topLabel={`GB ${p.whole.gbLabel}`}
        topAt={topAt}
        zones={zones}
        markers={markers}
        range={p.range}
        onWindow={p.onWindow}
      />
    </>
  );
}

function Path3DView(p: { s: ThroughputSeries; row?: BenchResult; tiers?: DpTier[] | null }) {
  const segs = useMemo(() => thinPathLabels(pathSegments(p.s)), [p.s]);
  const bands = useMemo(() => pathByTemperature(segs, 6), [segs]);
  const { changes } = useMemo(() => zonesAndChanges(p.s, zoneSource(p.row, p.tiers)), [p.s, p.row, p.tiers]);
  if (!segs.length)
    return <div className="ps-note">No second has GB, °C and MB/s together{p.s.temp_c.every((v) => v === null) ? " (this series has no temperature)" : ""}.</div>;
  const marks: Plot3DMark[] = [];
  bands.forEach((b, k) =>
    b.segs.forEach((seg, j) => marks.push({ kind: "line", name: `${b.lo.toFixed(1)}–${b.hi.toFixed(1)} °C #${j}`, points: seg, color: heat(bands.length > 1 ? k / (bands.length - 1) : 0.5), legend: j === 0 ? `${b.lo.toFixed(1)}–${b.hi.toFixed(1)} °C` : undefined })),
  );
  const cps = changes
    .map((c) => {
      const g = valueAt(p.s.t_s, p.s.gb, c.t_s), t = valueAt(p.s.t_s, p.s.temp_c, c.t_s);
      return g === null || t === null ? null : { x: g, y: t, z: c.to_mbps, label: c.label };
    })
    .filter((v): v is { x: number; y: number; z: number; label: string } => v !== null);
  if (cps.length) marks.push({ kind: "points", name: "Level changes", points: cps, color: C_MARK, legend: "Level changes" });
  const all = segs.flat();
  const ex = axisExtent(all.map((q) => q.x), { pad: 0.05 });
  const ey = axisExtent(all.map((q) => q.y), { pad: 0.05 });
  const ez = axisExtent(all.map((q) => q.z), { pad: 0.05 });
  return (
    <Plot3D
      x={{ title: `GB ${p.s.gbLabel}`, min: ex.min, max: ex.max, fmt: fmtGb }}
      y={{ title: "°C", min: ey.min, max: ey.max, fmt: fmtC }}
      z={{ title: "MB/s", min: ez.min, max: ez.max, fmt: fmtMbps }}
      marks={marks}
      height={480}
      fit
      ariaLabel="Path through GB, temperature and throughput"
    />
  );
}

function DensityView(p: { s: ThroughputSeries; perBucket: number[] }) {
  const wrap = useRef<HTMLDivElement>(null);
  const canvas = useRef<HTMLCanvasElement>(null);
  const [width, setWidth] = useState(600);
  const height = 280;
  useEffect(() => {
    const el = wrap.current;
    if (!el) return;
    const ro = new ResizeObserver(() => setWidth(Math.max(200, el.clientWidth)));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);
  const d: Density = useMemo(() => densityGrid(p.s, p.perBucket, { cols: Math.max(10, Math.floor((width - 70) / 4)), rows: 48 }), [p.s, p.perBucket, width]);
  useEffect(() => {
    const c = canvas.current;
    if (!c) return;
    const dpr = window.devicePixelRatio || 1;
    c.width = width * dpr; c.height = height * dpr;
    const g = c.getContext("2d")!;
    g.setTransform(dpr, 0, 0, dpr, 0, 0);
    g.clearRect(0, 0, width, height);
    const L = 58, T = 8, W = width - L - 10, H = height - T - 26;
    const cols = d.share.length, rows = d.yEdges.length - 1;
    let maxShare = 0;
    d.share.forEach((col) => col.forEach((v) => { if (v !== null) maxShare = Math.max(maxShare, v); }));
    d.share.forEach((col, ci) => col.forEach((v, ri) => {
      if (v === null || v <= 0) return;
      g.fillStyle = heat(Math.sqrt(v / (maxShare || 1)));
      g.fillRect(L + (ci * W) / cols, T + H - ((ri + 1) * H) / rows, W / cols + 0.5, H / rows + 0.5);
    }));
    g.fillStyle = getComputedStyle(document.documentElement).getPropertyValue("--muted").trim() || "#9aa1b5";
    g.font = `${fsPx("xs")}px system-ui`;
    g.textAlign = "right";
    const yMax = d.yEdges[rows];
    for (let k = 0; k <= 4; k++) g.fillText(Math.round((yMax * k) / 4).toLocaleString(), L - 6, T + H - (H * k) / 4 + 4);
    g.textAlign = "center";
    const t0 = d.tEdges[0], t1 = d.tEdges[cols];
    for (let k = 0; k <= 5; k++) g.fillText(`${(t0 + ((t1 - t0) * k) / 5).toFixed(1)} s`, L + (W * k) / 5, T + H + 16);
    g.save(); g.translate(12, T + H / 2); g.rotate(-Math.PI / 2); g.fillText("MB/s", 0, 0); g.restore();
  }, [d, width]);
  const spread = p.perBucket.some((n) => n > 1);
  return (
    <>
      <div className="ps-scale">
        Share of the column's samples: low <span className="grad" style={{ background: `linear-gradient(90deg, ${heat(0)}, ${heat(0.5)}, ${heat(1)})` }} /> high
        {spread && <span>· buckets of several samples are spread evenly between their min and max</span>}
      </div>
      <div className="no-drag-scroll ps-canvas-wrap" ref={wrap} style={{ height }}>
        <canvas ref={canvas} style={{ width, height }} role="img" aria-label="Throughput density over time" />
      </div>
    </>
  );
}

function Lat3DView(p: { src: PerSecondSource; file: string; resp: SeriesResponse; row?: BenchResult; s: ThroughputSeries }) {
  // A run's .bins.jsonl: the one-second latency lines (lines:"sec") paired with the 100 ms bins at full detail.
  const binsFile = p.src.kind === "run" ? (isBins(p.file) ? p.file : p.row?.series_file) : undefined;
  const [sec, setSec] = useState<{ sec: SeriesResponse; bins: SeriesResponse | null } | null>(null);
  const [secState, setSecState] = useState<"idle" | "loading" | "none">("idle");
  const [partial, setPartial] = useState(false);
  useEffect(() => {
    setSec(null);
    if (p.src.kind !== "run" || !binsFile) return setSecState("none");
    let live = true;
    setSecState("loading");
    const runId = p.src.runId;
    Promise.all([
      api.benchSeries({ runId, file: binsFile, lines: "sec", maxPoints: 1_000_000 }),
      api.benchSeries({ runId, file: binsFile, lines: "bins", maxPoints: 1_000_000 }).catch(() => null),
    ])
      .then(([s, b]) => { if (!live) return; if (s.t_s.length) { setSec({ sec: s, bins: b }); setSecState("idle"); } else setSecState("none"); })
      .catch(() => live && setSecState("none"));
    return () => { live = false; };
  }, [p.src.kind === "run" ? p.src.runId : -1, binsFile]);
  const pts: LatPoint[] = useMemo(() => {
    if (p.resp.kind === "csv") return latPointsFromCsv(p.resp);
    const temp = { t_s: p.s.t_s, temp_c: p.s.temp_c };
    if (sec) {
      const fromSec = latPointsFromSecSeries(sec.sec, sec.bins, p.row?.bs ?? 0, temp);
      if (fromSec.length) return fromSec;
    }
    if (p.row?.lat_per_s?.length) return latPointsFromRun(p.row.lat_per_s, p.row.bs, temp);
    return [];
  }, [p.resp, p.row, p.s, sec]);
  if (secState === "loading" && !pts.length) return <div className="ps-note">Reading the one-second latency lines…</div>;
  if (!pts.length)
    return (
      <div className="ps-note">
        {p.resp.kind === "csv"
          ? "This profile file has no second with avg_lat_us and either iops or in_flight filled: nothing to draw."
          : "No per-second latency for this file: pick a row whose result carries lat_per_s."}
      </div>
    );
  // The first and last second are partial (the window's edges) and squash the cluster: left out unless asked for.
  const firstT = Math.min(...pts.map((q) => q.t_s)), lastT = Math.max(...pts.map((q) => q.t_s));
  const data = partial || pts.length <= 2 ? pts : pts.filter((q) => q.t_s !== firstT && q.t_s !== lastT);
  const labelled = new Set(Array.from(labelledIdx(data.map((q) => q.temp_c))).map((i) => data[i]));
  const ex = axisExtent(data.map((q) => q.in_flight), { pad: 0.05 });
  const ey = axisExtent(data.map((q) => q.mbps), { pad: 0.05 });
  const ez = axisExtent(data.map((q) => q.lat_us), { log: true, pad: 0.05 });
  const temps = data.map((q) => q.temp_c).filter((v): v is number => v !== null);
  const lo = temps.length ? Math.min(...temps) : 0, hi = temps.length ? Math.max(...temps) : 0;
  const bands = 6;
  const lbl = (q: LatPoint, text: string) => (labelled.has(q) ? text : undefined);
  const marks: Plot3DMark[] = [];
  if (!temps.length) marks.push({ kind: "points", name: "Seconds (no °C)", points: data.map((q) => ({ x: q.in_flight, y: q.mbps, z: q.lat_us, label: lbl(q, `${q.t_s} s`) })), color: C_MBPS, legend: "Seconds (no °C)" });
  else
    for (let b = 0; b < bands; b++) {
      const a = lo + ((hi - lo) * b) / bands, z = lo + ((hi - lo) * (b + 1)) / bands;
      const sel = data.filter((q) => q.temp_c !== null && (q.temp_c >= a && (q.temp_c < z || b === bands - 1)));
      if (sel.length)
        marks.push({ kind: "points", name: `${a.toFixed(1)}–${z.toFixed(1)} °C`, color: heat(b / (bands - 1)), legend: `${a.toFixed(1)}–${z.toFixed(1)} °C`, points: sel.map((q) => ({ x: q.in_flight, y: q.mbps, z: q.lat_us, label: lbl(q, `${q.t_s} s · ${q.temp_c?.toFixed(1)} °C`) })) });
    }
  return (
    <>
      <label className="ps-check">
        <input type="checkbox" checked={partial} onChange={(e) => setPartial(e.target.checked)} /> include partial first/last second
      </label>
      <div className="ps-note">{sec ? "In-flight is the summed latency of each second's I/Os (the run's one-second lines); MB/s is that second's 100 ms bins." : p.resp.kind === "csv" ? "Latency is the profile file's avg_lat_us; in-flight is its in_flight column when present, else Little's law (iops × avg_lat_us)." : "In-flight is Little's law (I/Os per second × mean latency) from the row's lat_per_s (this file has no one-second lines)."}</div>
      <Plot3D
        x={{ title: "In flight", min: ex.min, max: ex.max, fmt: fmtPlain }}
        y={{ title: "MB/s", min: ey.min, max: ey.max, fmt: fmtMbps }}
        z={{ title: "Mean latency µs", log: true, min: ez.min, max: ez.max, fmt: fmtLatUs }}
        marks={marks}
        height={480}
        fit
        ariaLabel="Latency against in-flight I/Os and throughput"
      />
    </>
  );
}

function WaView(p: { resp: SeriesResponse | null; range: [number, number]; onWindow?: (a: number, b: number, n: number) => void; row?: BenchResult }) {
  const ocp = p.row?.telemetry?.ocp ?? null;
  if (!p.resp) return <div className="ps-note">Write amplification needs the drive telemetry file (.jsonl); this row has none.</div>;
  const w = waSeries(p.resp, ocp);
  const wr: [number, number] = w.t_s.length ? [w.t_s[0], w.t_s[w.t_s.length - 1]] : [0, 1];
  return (
    <>
      <div className="ps-facts">
        {ocp && <span>OCP C0h: <b>{ocp}</b></span>}
        {p.row?.telemetry?.wa_row != null && <span>Row WA <b>{p.row.telemetry.wa_row.toFixed(2)}</b></span>}
        {p.row?.telemetry?.wa_note && <span>{p.row.telemetry.wa_note}</span>}
        <span>Source: {w.source === "wa_interval" ? "the drive's per-interval WA" : w.source === "counters" ? "physical bytes ÷ host bytes written per bucket" : "none"}</span>
      </div>
      <SeriesChart t_s={w.t_s} series={[{ name: "WA", color: C_WA, mean: w.wa }]} leftLabel="Write amplification" gapLabel={w.gapLabel} range={p.onWindow ? p.range : wr} onWindow={p.onWindow} height={240} />
    </>
  );
}

/** IOPS over time from the row's .bins.jsonl (or a profile csv). It fetches its own file, so a telemetry selection still draws. */
function IopsView(p: { src: PerSecondSource; file: string | null; row?: BenchResult }) {
  const [whole, setWhole] = useState<SeriesResponse | null>(null);
  const [win, setWin] = useState<SeriesResponse | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const reqId = useRef(0);
  useEffect(() => {
    setWhole(null); setWin(null); setErr(null);
    if (!p.file) return;
    let live = true;
    fetchSeries(p.src, p.file, undefined, undefined, 2000)
      .then((r) => { if (live) { setWhole(r); setWin(r); } })
      .catch((e) => live && setErr(String(e)));
    return () => { live = false; };
  }, [p.src.kind === "run" ? `${p.src.runId}` : p.src.path, p.file]);
  const range = useMemo<[number, number]>(() => (whole && whole.t_s.length ? [whole.t_s[0], whole.t_s[whole.t_s.length - 1]] : [0, 1]), [whole]);
  const onWindow = useCallback(
    (fromS: number, toS: number, maxPoints: number) => {
      if (!whole || !p.file) return;
      const id = ++reqId.current;
      fetchSeries(p.src, p.file, fromS, toS, Math.round(maxPoints))
        .then((r) => { if (id === reqId.current) setWin(r); })
        .catch((e) => setErr(String(e)));
    },
    [whole, p.file, p.src],
  );
  const s = useMemo(() => (win ? iopsSeries(win) : null), [win]);
  if (err) return <div className="ps-warn">Could not read the IOPS series: {err}</div>;
  if (!p.file)
    return <div className="ps-note">This run has no 100 ms series file (.bins.jsonl) to take IOPS from. The drive's own command counters are in the Drive extras view.</div>;
  if (!win || !s) return <div className="ps-note">Reading {p.file}…</div>;
  if (s.source === "none") return <div className="ps-note">This file has no ops / iops column filled: nothing to draw.</div>;
  const vals = s.iops.mean.filter((v): v is number => v !== null);
  const avg = vals.length ? vals.reduce((a, b) => a + b, 0) / vals.length : null;
  return (
    <>
      <div className="ps-facts">
        <span>Source: {s.source === "bins_ops" ? "requests completed per 100 ms ÷ 0.1 s" : "the profile file's iops column"} ({p.file})</span>
        {avg !== null && <span>Mean of the drawn buckets <b>{Math.round(avg).toLocaleString()} IOPS</b></span>}
        {p.row?.iops != null && <span>Row IOPS <b>{Math.round(p.row.iops).toLocaleString()}</b></span>}
      </div>
      <SeriesChart t_s={s.t_s} series={[{ name: "IOPS", color: C_IOPS, mean: s.iops.mean, min: s.iops.min, max: s.iops.max }]} leftLabel="IOPS" range={range} onWindow={onWindow} fmtLeft={(v) => Math.round(v).toLocaleString()} />
    </>
  );
}

function LatHeatView(p: { src: PerSecondSource; file: string; row?: BenchResult }) {
  const binsFile = p.src.kind === "run" ? (isBins(p.file) ? p.file : p.row?.series_file) : isBins(p.file) ? p.file : undefined;
  const [h, setH] = useState<LatHeat | null>(null);
  const [state, setState] = useState<"loading" | "none" | "nobuckets" | "ok" | "err">("loading");
  const [msg, setMsg] = useState("");
  useEffect(() => {
    setH(null);
    if (!binsFile) return setState("none");
    let live = true;
    setState("loading");
    const req =
      p.src.kind === "run"
        ? api.benchSeries({ runId: p.src.runId, file: binsFile, lines: "sec", maxPoints: 1_000_000 })
        : api.benchSeriesPath(binsFile, undefined, undefined, 1_000_000, "sec");
    req
      .then((r) => {
        if (!live) return;
        const lines = secLinesFromSeries(r);
        if (!lines) return setState("nobuckets");
        const hm = latHeat(lines);
        setH(hm);
        setState(hm.rows.length ? "ok" : "none");
      })
      .catch((e) => {
        if (live) { setMsg(String(e)); setState("err"); }
      });
    return () => { live = false; };
  }, [p.src.kind === "run" ? p.src.runId : p.src.path, binsFile]);
  if (state === "loading") return <div className="ps-note">Reading the one-second latency lines…</div>;
  if (state === "err") return <div className="ps-warn">Could not read the one-second lines: {msg}</div>;
  if (state === "none") return <div className="ps-note">No one-second latency lines for this file (they are in a run's .bins.jsonl file).</div>;
  if (state === "nobuckets")
    return (
      <div className="ps-warn">
        The file holds a latency bucket count for every second, but the backend's one-second reply (lines: "sec") does not pass the bucket counts on yet (only ops, mean latency and in-flight). Nothing is drawn rather than a stand-in.
      </div>
    );
  return h ? <LatHeatCanvas h={h} /> : null;
}

function LatHeatCanvas({ h }: { h: LatHeat }) {
  const wrap = useRef<HTMLDivElement>(null);
  const canvas = useRef<HTMLCanvasElement>(null);
  const [width, setWidth] = useState(600);
  const height = 300;
  useEffect(() => {
    const el = wrap.current;
    if (!el) return;
    const ro = new ResizeObserver(() => setWidth(Math.max(200, el.clientWidth)));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);
  useEffect(() => {
    const c = canvas.current;
    if (!c || !h.rows.length) return;
    const dpr = window.devicePixelRatio || 1;
    c.width = width * dpr; c.height = height * dpr;
    const g = c.getContext("2d")!;
    g.setTransform(dpr, 0, 0, dpr, 0, 0);
    g.clearRect(0, 0, width, height);
    const L = 64, T = 8, W = width - L - 10, H = height - T - 26;
    const cols = h.secs.length, rows = h.rows.length;
    const s0 = h.secs[0], span = h.secs[cols - 1] + 1 - s0 || 1;
    const x = (sec: number) => L + ((sec - s0) / span) * W;
    const lo = h.rows[0], hi = h.rows[rows - 1] + 1;
    const y = (edge: number) => T + H - ((edge - lo) / (hi - lo)) * H;
    h.share.forEach((col, ci) =>
      col.forEach((v, ri) => {
        if (v === null || v <= 0) return;
        g.fillStyle = heat(Math.sqrt(v));
        g.fillRect(x(h.secs[ci]), y(h.rows[ri] + 1), W / span + 0.5, H / rows + 0.5);
      }),
    );
    const line = (vals: (number | null)[], color: string) => {
      g.strokeStyle = color; g.lineWidth = 1.5; g.beginPath();
      let on = false;
      vals.forEach((us, i) => {
        if (us === null) { on = false; return; }
        const yy = y(Math.log2(us) * 8), xx = x(h.secs[i] + 0.5);
        if (on) g.lineTo(xx, yy); else g.moveTo(xx, yy);
        on = true;
      });
      g.stroke();
    };
    line(h.p50_us, "#f1f3f8");
    line(h.p99_us, C_MARK);
    g.fillStyle = getComputedStyle(document.documentElement).getPropertyValue("--muted").trim() || "#9aa1b5";
    g.font = `${fsPx("xs")}px system-ui`;
    g.textAlign = "right";
    for (const us of latTicksUs(lo, hi)) g.fillText(latTickLabel(us), L - 6, y(Math.log2(us) * 8) + 4);
    g.textAlign = "center";
    for (let k = 0; k <= 5; k++) g.fillText(`${(s0 + (span * k) / 5).toFixed(0)} s`, L + (W * k) / 5, T + H + 16);
  }, [h, width]);
  return (
    <>
      <div className="ps-scale">
        Share of the second's I/Os: low <span className="grad" style={{ background: `linear-gradient(90deg, ${heat(0)}, ${heat(0.5)}, ${heat(1)})` }} /> high · white line p50, red line p99 (from the same counts, upper bucket edge)
      </div>
      <div className="no-drag-scroll ps-canvas-wrap" ref={wrap} style={{ height }}>
        <canvas ref={canvas} style={{ width, height }} role="img" aria-label="Latency bucket share per second" />
      </div>
      <div className="ps-note">
        {h.secs.length} seconds · {h.ops.reduce((a, b) => a + b, 0).toLocaleString()} I/Os · bucket i spans 2^(i/8) to 2^((i+1)/8) µs
      </div>
    </>
  );
}
