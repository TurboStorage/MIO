import { activateRowOnKey } from "../a11y";
import { CloseIcon } from "./Icons";
import { useEffect, useMemo, useState } from "react";
import { api } from "../api";
import type { Gpu, SysFrame, SysHistPoint, SysProcHistPoint } from "../types";
import { fmtBytes } from "../format";
import { downloadCsv } from "../exportCsv";
import { LineChart, cssVar } from "./AxisChart";
import Treemap, { heatColor100, type TreeItem } from "./Treemap";
import { Tile } from "./disks/shared";
import EndDialog, { type Victim } from "./EndProcess";
import { SysTopBar, usePinned } from "./SysControls";
import { SYS_RANGES, type SysRange } from "../sysPrefs";
import { ChartExport } from "./ChartExport";
import { csvCell, lineSeriesRows, treemapMemoryRows } from "../export/chartRows";

/**
 * GPU: how full video memory is, what is using it, and how busy each engine is. Works for every adapter
 * Windows lists (NVIDIA, AMD, Intel) from the Windows GPU counters; NVIDIA cards add temperature, power,
 * clocks and fan from nvidia-smi.
 */

const GB = (b: number) => fmtBytes(b);
/** Per-process VRAM swatch hue. A 47-degree step lands on 265 and 312 degrees; those move 110 degrees down into the green-teal range. */
const vramHue = (i: number): string => {
  const h = (i * 47 + 30) % 360;
  return `hsl(${h >= 260 && h <= 330 ? h - 110 : h} 45% 52%)`;
};
const ENGINE_NAMES: Record<string, string> = { "3D": "3D / graphics", Compute_0: "Compute 0", Compute_1: "Compute 1", Cuda: "CUDA", Copy: "Copy", VideoDecode: "Video decode", VideoEncode: "Video encode", VideoProcessing: "Video processing", LegacyOverlay: "Overlay", OFA_0: "Optical flow", VR: "VR", Security: "Security", Security_1: "Security 1", Graphics_1: "Graphics 1" };
const engName = (k: string) => ENGINE_NAMES[k] ?? k;

type Sort = "vram" | "util" | "shared" | "name";

export default function GpuView({ sys }: { sys: SysFrame[] }) {
  const last = sys[sys.length - 1];
  const [pick, setPick] = useState(0);
  const [q, setQ] = useState("");
  const [sort, setSort] = useState<Sort>("vram");
  const [idle, setIdle] = useState(false);
  const [onlyPinned, setOnlyPinned] = useState(false);
  const [sel, setSel] = useState<string | null>(null);
  const [ending, setEnding] = useState<Victim[] | null>(null);
  const [range, setRange] = useState<SysRange>("10m");
  const [dbHist, setDbHist] = useState<SysHistPoint[] | null>(null);
  const [procDbHist, setProcDbHist] = useState<SysProcHistPoint[] | null>(null);
  const { pinned, toggle: togglePin } = usePinned();
  const pinnedSet = useMemo(() => new Set(pinned), [pinned]);
  const isDbRange = range === "1h" || range === "6h" || range === "24h";
  const rangeSecs = SYS_RANGES.find(([k]) => k === range)?.[2] ?? 600;

  useEffect(() => {
    if (!isDbRange) {
      setDbHist(null);
      return;
    }
    let alive = true;
    const load = () => {
      const to = Math.floor(Date.now() / 1000);
      api.sysHistory(to - rangeSecs, to).then((rows) => alive && setDbHist(rows)).catch(() => {});
    };
    load();
    const id = setInterval(load, 15_000);
    return () => {
      alive = false;
      clearInterval(id);
    };
  }, [isDbRange, rangeSecs]);

  const gpus = last?.gpus ?? [];
  const gi = Math.min(pick, Math.max(0, gpus.length - 1));
  const g: Gpu | undefined = gpus[gi];
  const liveSlice = useMemo(() => (range === "10m" ? sys.slice(-600) : sys), [sys, range]);
  const hist = useMemo(() => liveSlice.map((s) => s.gpus[gi]).filter(Boolean) as Gpu[], [liveSlice, gi]);
  const selProc = g?.procs.find((p) => String(p.pid) === sel);

  useEffect(() => {
    if (!isDbRange || !selProc) {
      setProcDbHist(null);
      return;
    }
    let alive = true;
    const load = () => {
      const to = Math.floor(Date.now() / 1000);
      api.sysProcHistory(selProc.name, to - rangeSecs, to).then((rows) => alive && setProcDbHist(rows)).catch(() => {});
    };
    load();
    const id = setInterval(load, 15_000);
    return () => {
      alive = false;
      clearInterval(id);
    };
  }, [isDbRange, rangeSecs, selProc?.name]);

  // The scroller shows a cue while content is hidden below its bottom edge (the charts are cut at the panel edge otherwise).
  const [scrollEl, setScrollEl] = useState<HTMLDivElement | null>(null);
  const [moreBelow, setMoreBelow] = useState(false);
  useEffect(() => {
    const el = scrollEl;
    if (!el) return;
    const check = () => setMoreBelow(el.scrollHeight - el.clientHeight - el.scrollTop > 4);
    check();
    el.addEventListener("scroll", check, { passive: true });
    const ro = new ResizeObserver(check);
    ro.observe(el);
    return () => {
      el.removeEventListener("scroll", check);
      ro.disconnect();
    };
  }, [scrollEl]);
  if (!last) return <div className="dk-empty"><p>Reading GPU data…</p></div>;
  if (!g) return <div className="dk-empty"><p>No GPU found.</p><p className="dim">Windows reports no graphics adapter.</p></div>;

  const useDb = isDbRange && dbHist && dbHist.length > 1;
  const dbGpu = useDb ? dbHist.map((h) => h.gpus.find((x) => x.luid === g.luid) ?? h.gpus[gi]).filter(Boolean) : [];
  const stepS = useDb ? Math.max(1, (dbHist[dbHist.length - 1].sec - dbHist[0].sec) / Math.max(1, dbHist.length - 1)) : 1;

  const read = cssVar("--read", "#22d3ee");
  const write = cssVar("--write", "#fbb024");
  const accent = cssVar("--accent", "#e3b45a");
  const del = cssVar("--del", "#ff895b");
  const vramPct = g.vram_total ? (g.dedicated_used / g.vram_total) * 100 : 0;
  const engSeries = (kind: string) => hist.map((h) => h.engines.find((e) => e.kind === kind)?.util ?? 0);
  const eng3d = engSeries("3D");
  const engCompute0 = engSeries("Compute_0");
  const engCuda = engSeries("Cuda");
  const engCompute = engCompute0.map((v, i) => Math.max(v, engCuda[i] ?? 0));
  const engCopy = engSeries("Copy");
  const engVdec = engSeries("VideoDecode");
  const engVenc = engSeries("VideoEncode");
  const engVideo = engVdec.map((v, i) => Math.max(v, engVenc[i] ?? 0));
  const everBusy = new Set<string>();
  for (const h of hist.slice(-120)) for (const e of h.engines) if (e.util > 0.5) everBusy.add(e.kind);
  const engines = g.engines.filter((e) => idle || e.util > 0.05 || everBusy.has(e.kind));
  const top = g.engines.find((e) => e.kind === "3D") ?? g.engines[0];

  const ql = q.trim().toLowerCase();
  const procs = g.procs
    .filter((p) => (!onlyPinned || pinnedSet.has(p.name)) && (!ql || p.name.toLowerCase().includes(ql) || String(p.pid) === ql))
    .sort((a, b) => (sort === "util" ? b.util - a.util : sort === "shared" ? b.shared - a.shared : sort === "name" ? a.name.localeCompare(b.name) : b.dedicated - a.dedicated));
  const pinnedGpuProcs = g.procs.filter((p) => pinnedSet.has(p.name));
  const vramProcs = procs.filter((p) => p.dedicated > 0);
  const vramAttrSum = vramProcs.reduce((a, p) => a + p.dedicated, 0) || 1;
  const majorVram = vramProcs.filter((p, i) => i < 18 && p.dedicated / vramAttrSum >= 0.004);
  const minorVram = vramProcs.filter((p, i) => i >= 18 || p.dedicated / vramAttrSum < 0.004);
  const items: TreeItem[] = majorVram.map((p) => ({
    key: String(p.pid),
    label: p.name.replace(/\.exe/i, ""),
    value: p.dedicated,
    color: heatColor100(p.util * 2),
    sub: `${GB(p.dedicated)}${p.util >= 1 ? ` · ${p.util.toFixed(0)}%` : ""}`,
    title: `${p.name} (pid ${p.pid})\n${GB(p.dedicated)} video memory, ${GB(p.shared)} shared\n${p.util.toFixed(1)}% busy on ${engName(p.engine)}`,
  }));
  if (minorVram.length > 0) {
    const minorSum = minorVram.reduce((a, p) => a + p.dedicated, 0);
    const maxUtil = minorVram.reduce((a, p) => Math.max(a, p.util), 0);
    items.push({
      key: "__other__",
      label: `Other (${minorVram.length})`,
      value: minorSum,
      color: heatColor100(maxUtil * 2),
      sub: GB(minorSum),
      title: `${minorVram.length} smaller GPU processes: ${GB(minorSum)} total`,
    });
  }
  const vramSorted = [...g.procs].filter((p) => p.dedicated > 0).sort((a, b) => b.dedicated - a.dedicated);
  const vramTop = vramSorted.slice(0, 12);
  const vramOtherProcs = vramSorted.slice(12).reduce((a, p) => a + p.dedicated, 0);
  const accounted = g.procs.reduce((a, p) => a + p.dedicated, 0);
  const unattributed = Math.max(0, g.dedicated_used - accounted);
  const vramFree = Math.max(0, g.vram_total - g.dedicated_used);
  const tiles: [string, string, string?][] = [
    ["Video memory", `${GB(g.dedicated_used)}`, `${vramPct.toFixed(0)}% of ${GB(g.vram_total)}`],
    ["Shared memory", GB(g.shared_used), `of ${GB(g.shared_total)} system RAM it may borrow`],
    ["Busiest engine", top ? `${top.util.toFixed(0)}%` : "–", top ? engName(top.kind) : ""],
  ];
  if (g.temp_c != null) tiles.push(["Temperature", `${g.temp_c.toFixed(0)}°C`, g.fan_pct != null ? `fan ${g.fan_pct.toFixed(0)}%` : ""]);
  if (g.power_w != null) tiles.push(["Power", `${g.power_w.toFixed(0)} W`, g.power_limit_w ? `limit ${g.power_limit_w.toFixed(0)} W · ${((g.power_w / g.power_limit_w) * 100).toFixed(0)}%` : ""]);
  if (g.clock_mhz != null) tiles.push(["Core clock", `${g.clock_mhz.toFixed(0)} MHz`, g.clock_max_mhz ? `max ${g.clock_max_mhz.toFixed(0)} MHz` : ""]);
  if (g.mem_clock_mhz != null) tiles.push(["Memory clock", `${g.mem_clock_mhz.toFixed(0)} MHz`, g.pstate ?? ""]);
  if (g.pcie_link) tiles.push(["PCIe link", g.pcie_link, g.pcie_max && g.pcie_max !== g.pcie_link ? `max ${g.pcie_max}` : g.pcie_max ? "at max link" : ""]);

  return (
    <div className="mem-view" role="region" aria-label="GPU">
      <div className="dk-main" ref={setScrollEl}>
        <SysTopBar sys={sys} range={range} onRange={setRange} mode="gpu" />
        <header className="dk-head">
          <div className="dk-title">
            <b>{g.name}</b>
            <span className="dk-tag">{g.vendor}</span>
            {g.pcie_link && (
              <span className="dk-tag" title={g.pcie_max ? `Max capable: ${g.pcie_max}` : undefined}>
                {g.pcie_link}
                {g.pcie_max && g.pcie_max !== g.pcie_link ? ` (max ${g.pcie_max})` : ""}
              </span>
            )}
            <span className="dim">{GB(g.vram_total)} video memory</span>
          </div>
          {gpus.length > 1 && (
            <div className="seg" role="group" aria-label="Graphics adapter">
              {gpus.map((x, i) => (
                <button key={x.luid} className={i === gi ? "on" : ""} onClick={() => (setPick(i), setSel(null))}>
                  {x.name.replace(/\(R\)|\(TM\)|NVIDIA |GeForce /g, "").trim()}
                </button>
              ))}
            </div>
          )}
        </header>

        <div className="dk-tiles gpu-tiles">
          {tiles.map(([k, a, s]) => (
            <Tile key={k} k={k} a={a} sub={s} />
          ))}
        </div>

        <section className="dk-box">
          <div className="dk-sub">
            Video memory · {GB(g.dedicated_used)} of {GB(g.vram_total)} ({vramPct.toFixed(0)}%) · {GB(unattributed)} not attributed to a listed process
          </div>
          <div className="mem-bar gpu-bar" role="img" aria-label="Video memory use">
            {vramTop.map((p, i) => (
              <i
                key={p.pid}
                style={{ width: `${(p.dedicated / Math.max(1, g.vram_total)) * 100}%`, background: vramHue(i) }}
                title={`${p.name} (pid ${p.pid}): ${GB(p.dedicated)}`}
              />
            ))}
            {vramOtherProcs > 0 && (
              <i
                style={{ width: `${(vramOtherProcs / Math.max(1, g.vram_total)) * 100}%`, background: "#7c8599" }}
                title={`Other processes: ${GB(vramOtherProcs)}`}
              />
            )}
            {unattributed > 0 && (
              <i
                style={{ width: `${(unattributed / Math.max(1, g.vram_total)) * 100}%`, background: "#566074" }}
                title={`Unattributed (driver / system): ${GB(unattributed)}`}
              />
            )}
          </div>
          <div className="mem-key">
            {vramTop.slice(0, 6).map((p, i) => (
              <span key={p.pid} title={`${p.name} (pid ${p.pid}): ${GB(p.dedicated)}`}>
                <i style={{ background: vramHue(i) }} /> {p.name.replace(/\.exe$/i, "")} <b className="mono">{GB(p.dedicated)}</b>
              </span>
            ))}
            {vramTop.length > 6 && (
              <span title="Remaining listed processes">
                <i style={{ background: "#7c8599" }} /> Other <b className="mono">{GB(vramTop.slice(6).reduce((a, p) => a + p.dedicated, 0) + vramOtherProcs)}</b>
              </span>
            )}
            {unattributed > 0 && (
              <span title="Driver, OS, or unlisted allocations">
                <i style={{ background: "#566074" }} /> Unattributed <b className="mono">{GB(unattributed)}</b>
              </span>
            )}
            <span title="Free dedicated video memory">
              <i style={{ background: "var(--line)" }} /> Free <b className="mono">{GB(vramFree)}</b>
            </span>
          </div>
        </section>

        <section className="dk-box">
          <div className="dk-sub">
            Engines · how busy each part of the GPU is
            <label className="ft-chk gpu-idle">
              <input type="checkbox" checked={idle} onChange={(e) => setIdle(e.target.checked)} /> show idle engines
            </label>
          </div>
          <div className="gpu-engines">
            {engines.map((e) => (
              <div key={e.kind} className="gpu-eng" title={`${engName(e.kind)}: ${e.util.toFixed(1)}%`}>
                <span>{engName(e.kind)}</span>
                <span className="gpu-meter">
                  <i style={{ width: `${e.util}%`, background: heatColor100(e.util) }} />
                </span>
                <b className="mono">{e.util.toFixed(0)}%</b>
              </div>
            ))}
            {!engines.length && <span className="dim">All engines idle.</span>}
          </div>
        </section>

        <div className="dk-grid">
          <section className="dk-box">
            <div className="cb-head">
              <div className="dk-sub">Engine load over time · {range}</div>
              <ChartExport
                title={`Engine load over time (${range})`}
                rows={() =>
                  lineSeriesRows({
                    stepS,
                    unitLabel: "%",
                    filterLabel: `${g.name} · ${range}`,
                    series: useDb && dbGpu.length > 1
                      ? [{ label: "Peak engine", values: dbGpu.map((h) => h.util) }]
                      : [
                          { label: "3D", values: eng3d },
                          { label: "Compute", values: engCompute },
                          { label: "Copy", values: engCopy },
                          { label: "Video", values: engVideo },
                        ],
                  })
                }
              />
            </div>
            <LineChart
              title="Engine load over time"
              sub={range}
              height={140}
              stepS={stepS}
              yMax={100}
              yfmt={(v) => `${v.toFixed(0)}%`}
              series={
                useDb && dbGpu.length > 1
                  ? [{ values: dbGpu.map((h) => h.util), color: accent, label: "peak engine" }]
                  : [
                      { values: eng3d, color: accent, label: "3D" },
                      { values: engCompute, color: read, label: "compute", noFill: true },
                      { values: engCopy, color: write, label: "copy", noFill: true },
                      { values: engVideo, color: del, label: "video", noFill: true },
                    ]
              }
            />
          </section>
          <section className="dk-box">
            <div className="cb-head">
              <div className="dk-sub">Video memory over time · {range}</div>
              <ChartExport
                title={`Video memory over time (${range})`}
                rows={() =>
                  lineSeriesRows({
                    stepS,
                    unitLabel: "B",
                    filterLabel: `${g.name} · ${range}`,
                    series: useDb && dbGpu.length > 1
                      ? [
                          { label: "Dedicated used", values: dbGpu.map((h) => h.dedicated_used) },
                          { label: "Shared used", values: dbGpu.map((h) => h.shared_used) },
                          { label: "VRAM total", values: dbGpu.map((h) => h.vram_total) },
                        ]
                      : [
                          { label: "Dedicated used", values: hist.map((h) => h.dedicated_used) },
                          { label: "Shared used", values: hist.map((h) => h.shared_used) },
                          { label: "VRAM total", values: hist.map((h) => h.vram_total) },
                        ],
                  })
                }
              />
            </div>
            <LineChart
              title="Video memory over time"
              sub={range}
              height={140}
              stepS={stepS}
              yfmt={GB}
              series={
                useDb && dbGpu.length > 1
                  ? [
                      { values: dbGpu.map((h) => h.dedicated_used), color: accent, label: "used" },
                      { values: dbGpu.map((h) => h.shared_used), color: read, label: "shared", noFill: true },
                      { values: dbGpu.map((h) => h.vram_total), color: del, dashed: true, label: "total" },
                    ]
                  : [
                      { values: hist.map((h) => h.dedicated_used), color: accent, label: "used" },
                      { values: hist.map((h) => h.shared_used), color: read, label: "shared", noFill: true },
                      { values: hist.map((h) => h.vram_total), color: del, dashed: true, label: "total" },
                    ]
              }
            />
          </section>
          {g.temp_c != null && (
            <section className="dk-box">
              <div className="cb-head">
                <div className="dk-sub">{useDb && dbGpu.length > 1 ? `Temperature · ${range}` : `Temperature and fan · ${range}`}</div>
                <ChartExport
                  title={useDb && dbGpu.length > 1 ? `Temperature (${range})` : `Temperature and fan (${range})`}
                  rows={() => {
                    const dbMode = useDb && dbGpu.length > 1;
                    return {
                      headers: dbMode
                        ? ["Sample index", "Elapsed (s)", "GPU / Range", "Temperature (°C)"]
                        : ["Sample index", "Elapsed (s)", "GPU / Range", "Temperature (°C)", "Fan (%)"],
                      rows: dbMode
                        ? dbGpu.map((h, i) => [i, Number((i * stepS).toFixed(3)), `${g.name} · ${range}`, csvCell(h.temp_c)])
                        : hist.map((h, i) => [i, Number((i * stepS).toFixed(3)), `${g.name} · ${range}`, csvCell(h.temp_c), csvCell(h.fan_pct)]),
                    };
                  }}
                />
              </div>
              <LineChart
                title={useDb && dbGpu.length > 1 ? "Temperature" : "Temperature and fan"}
                sub={range}
                height={130}
                stepS={stepS}
                yTitle={useDb && dbGpu.length > 1 ? undefined : "°C / %"}
                yfmt={useDb && dbGpu.length > 1 ? (v) => `${v.toFixed(0)}°C` : (v) => `${v.toFixed(0)}`}
                series={
                  useDb && dbGpu.length > 1
                    ? [{ values: dbGpu.map((h) => h.temp_c ?? 0), color: del, label: "°C" }]
                    : [
                        { values: hist.map((h) => h.temp_c ?? 0), color: del, label: "°C" },
                        { values: hist.map((h) => h.fan_pct ?? 0), color: read, label: "fan %", noFill: true },
                      ]
                }
              />
            </section>
          )}
          {g.power_w != null && (
            <section className="dk-box">
              <div className="cb-head">
                <div className="dk-sub">{useDb && dbGpu.length > 1 ? `Power · ${range}` : `Power and clock · ${range}`}</div>
                <ChartExport
                  title={useDb && dbGpu.length > 1 ? `Power (${range})` : `Power and clock (${range})`}
                  rows={() => {
                    const dbMode = useDb && dbGpu.length > 1;
                    return {
                      headers: dbMode
                        ? ["Sample index", "Elapsed (s)", "GPU / Range", "Power (W)"]
                        : ["Sample index", "Elapsed (s)", "GPU / Range", "Power (W)", "Clock (MHz)"],
                      rows: dbMode
                        ? dbGpu.map((h, i) => [i, Number((i * stepS).toFixed(3)), `${g.name} · ${range}`, csvCell(h.power_w)])
                        : hist.map((h, i) => [i, Number((i * stepS).toFixed(3)), `${g.name} · ${range}`, csvCell(h.power_w), csvCell(h.clock_mhz)]),
                    };
                  }}
                />
              </div>
              <LineChart
                title={useDb && dbGpu.length > 1 ? "Power" : "Power and clock"}
                sub={range}
                height={130}
                stepS={stepS}
                yTitle={useDb && dbGpu.length > 1 ? undefined : "W / 10 MHz"}
                yfmt={useDb && dbGpu.length > 1 ? (v) => `${v.toFixed(0)} W` : (v) => `${v.toFixed(0)}`}
                series={
                  useDb && dbGpu.length > 1
                    ? [{ values: dbGpu.map((h) => h.power_w ?? 0), color: write, label: "watts" }]
                    : [
                        { values: hist.map((h) => h.power_w ?? 0), color: write, label: "watts" },
                        { values: hist.map((h) => (h.clock_mhz ?? 0) / 10), color: accent, label: "clock ÷10 MHz", noFill: true },
                      ]
                }
              />
            </section>
          )}
        </div>

        {pinnedGpuProcs.length > 0 && (
          <section className="dk-box pin-strip" aria-label="Pinned GPU programs">
            <div className="dk-sub">Pinned programs on this GPU · click to inspect history</div>
            <div className="pin-cards">
              {pinnedGpuProcs.map((p) => (
                <div
                  key={p.pid}
                  role="button"
                  tabIndex={0}
                  className={"pin-card" + (sel === String(p.pid) ? " on" : "")}
                  onClick={() => setSel(sel === String(p.pid) ? null : String(p.pid))}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" || e.key === " ") {
                      e.preventDefault();
                      setSel(sel === String(p.pid) ? null : String(p.pid));
                    }
                  }}
                >
                  <div className="pin-head">
                    <b>{p.name}</b>
                    <button className="pin-x" title="Unpin" onClick={(e) => (e.stopPropagation(), togglePin(p.name))}>
                      <CloseIcon />
                    </button>
                  </div>
                  <div className="mono">{GB(p.dedicated)} VRAM</div>
                  <div className="dim mono">{p.util >= 0.5 ? `${p.util.toFixed(0)}% ${engName(p.engine)}` : "idle"}</div>
                </div>
              ))}
            </div>
          </section>
        )}

        <div className="mem-tools">
          <input className="ft-q" placeholder="Filter programs…" value={q} onChange={(e) => setQ(e.target.value)} aria-label="Filter programs" />
          <label className="ft-sort">
            Sort
            <select value={sort} onChange={(e) => setSort(e.target.value as Sort)}>
              <option value="vram">Video memory</option>
              <option value="util">Busiest</option>
              <option value="shared">Shared memory</option>
              <option value="name">Name</option>
            </select>
          </label>
          <label className="ft-chk">
            <input type="checkbox" checked={onlyPinned} onChange={(e) => setOnlyPinned(e.target.checked)} /> Pinned only{pinned.length ? ` (${pinned.length})` : ""}
          </label>
          <span className="dim mem-legend">tile size = video memory · colour = how busy that program keeps the GPU</span>
          <button
            className="btn"
            title="Export to CSV"
            disabled={procs.length === 0}
            onClick={() =>
              downloadCsv(
                `mapio-gpu-${g.name}`,
                ["name", "pid", "gpu_util_pct", "engine", "dedicated_vram_bytes", "shared_mem_bytes"],
                procs.map((p) => [p.name, p.pid, p.util.toFixed(1), engName(p.engine), p.dedicated, p.shared]),
              )
            }
          >
            Export CSV
          </button>
        </div>

        <section className="dk-box">
          <div className="cb-head">
            <div className="dk-sub">Video memory by process</div>
            <ChartExport
              title="Video memory by process"
              rows={() =>
                treemapMemoryRows(
                  items.map((it) => ({ key: it.key, label: it.label, bytes: it.value, sub: it.sub })),
                  `${g.name} · sort=${sort}${ql ? ` · filter=${ql}` : ""}`,
                )
              }
            />
          </div>
          <Treemap items={items} selected={sel} onSelect={(k) => setSel(sel === k ? null : k)} height={220} />
        </section>

        {selProc && (
          <section className="dk-box gpu-sel">
            <div className="cb-head">
              <div className="dk-sub">
                <b>{selProc.name}</b> (pid {selProc.pid}) · {GB(selProc.dedicated)} video memory · {GB(selProc.shared)} shared · {selProc.util.toFixed(1)}% on {engName(selProc.engine)}
              </div>
              <ChartExport
                title={`${selProc.name} (pid ${selProc.pid})`}
                rows={() => {
                  const dbProc = isDbRange && procDbHist && procDbHist.length > 1;
                  const procStepS = dbProc ? Math.max(1, (procDbHist[procDbHist.length - 1].sec - procDbHist[0].sec) / Math.max(1, procDbHist.length - 1)) : 1;
                  return {
                    headers: ["Sample index", "Elapsed (s)", "Process", "VRAM (B)", "GPU utilization (%)"],
                    rows: dbProc
                      ? procDbHist.map((p, i) => [i, Number((i * procStepS).toFixed(3)), `${selProc.name} (${range})`, csvCell(p.vram), csvCell(p.gpu_util)])
                      : hist.map((h, i) => {
                          const found = h.procs.find((x) => x.pid === selProc.pid);
                          return [i, i, `${selProc.name} (pid ${selProc.pid})`, csvCell(found?.dedicated ?? null), csvCell(found?.util ?? null)];
                        }),
                  };
                }}
              />
            </div>
            <div className="end-row">
              <button className="btn" onClick={() => togglePin(selProc.name)}>
                {pinnedSet.has(selProc.name) ? "★ Pinned" : "☆ Pin program"}
              </button>
              <button className="btn end-btn" onClick={() => setEnding([{ pid: selProc.pid, name: selProc.name, mem: selProc.dedicated }])}>
                End this process…
              </button>
              {g.procs.filter((p) => p.name === selProc.name).length > 1 && (
                <button className="btn end-btn" onClick={() => setEnding(g.procs.filter((p) => p.name === selProc.name).map((p) => ({ pid: p.pid, name: p.name, mem: p.dedicated })))}>
                  End all {g.procs.filter((p) => p.name === selProc.name).length} {selProc.name} using this GPU…
                </button>
              )}
              <span className="dim">Frees its video memory by ending it. Unsaved work in it is lost.</span>
            </div>
            <div className="dk-grid">
              <LineChart
                title={`${selProc.name} VRAM`}
                sub={isDbRange && procDbHist && procDbHist.length > 1 ? `all ${selProc.name} · ${range}` : `pid ${selProc.pid} · ${range}`}
                height={115}
                stepS={isDbRange && procDbHist && procDbHist.length > 1 ? Math.max(1, (procDbHist[procDbHist.length - 1].sec - procDbHist[0].sec) / Math.max(1, procDbHist.length - 1)) : 1}
                yfmt={GB}
                series={[
                  {
                    values:
                      isDbRange && procDbHist && procDbHist.length > 1
                        ? procDbHist.map((p) => p.vram)
                        : hist.map((h) => h.procs.find((x) => x.pid === selProc.pid)?.dedicated ?? 0),
                    color: accent,
                    label: isDbRange && procDbHist && procDbHist.length > 1 ? `VRAM all (${range})` : `VRAM pid ${selProc.pid}`,
                  },
                ]}
              />
              <LineChart
                title={`${selProc.name} GPU %`}
                sub={isDbRange && procDbHist && procDbHist.length > 1 ? `all ${selProc.name} · ${range}` : `pid ${selProc.pid} · ${range}`}
                height={115}
                stepS={isDbRange && procDbHist && procDbHist.length > 1 ? Math.max(1, (procDbHist[procDbHist.length - 1].sec - procDbHist[0].sec) / Math.max(1, procDbHist.length - 1)) : 1}
                yfmt={(v) => `${v.toFixed(0)}%`}
                series={[
                  {
                    values:
                      isDbRange && procDbHist && procDbHist.length > 1
                        ? procDbHist.map((p) => p.gpu_util)
                        : hist.map((h) => h.procs.find((x) => x.pid === selProc.pid)?.util ?? 0),
                    color: read,
                    label: isDbRange && procDbHist && procDbHist.length > 1 ? `GPU % all (${range})` : `GPU % pid ${selProc.pid}`,
                  },
                ]}
              />
            </div>
          </section>
        )}
        {ending && <EndDialog victims={ending} what="video memory" onClose={() => (setEnding(null), setSel(null))} />}

        <section className="dk-box bn-tablebox">
          <div className="dk-sub">{procs.length} programs using this GPU · click a row for history</div>
          <table className="bn-table">
            <thead>
              <tr>
                <th><span className="sr-only">Pin</span></th>
                <th className="l">program</th>
                <th>pid</th>
                <th>busy</th>
                <th className="l">engine</th>
                <th>video memory</th>
                <th>shared</th>
                <th><span className="sr-only">End</span></th>
              </tr>
            </thead>
            <tbody>
              {procs.map((p) => {
                const isPin = pinnedSet.has(p.name);
                return (
                  <tr tabIndex={0} onKeyDown={activateRowOnKey} key={p.pid} className={"br-tr" + (sel === String(p.pid) ? " sel" : "")} onClick={() => setSel(sel === String(p.pid) ? null : String(p.pid))}>
                    <td>
                      <button className={"pin-btn" + (isPin ? " on" : "")} title={isPin ? "Unpin program" : "Pin program"} aria-label={isPin ? "Unpin program" : "Pin program"} onClick={(e) => (e.stopPropagation(), togglePin(p.name))}>
                        {isPin ? "★" : "☆"}
                      </button>
                    </td>
                    <td className="l">
                      <b>{p.name}</b>
                    </td>
                    <td className="mono">{p.pid}</td>
                    <td className="mono">{p.util >= 0.5 ? `${p.util.toFixed(0)}%` : ""}</td>
                    <td className="l">{p.util >= 0.5 ? engName(p.engine) : ""}</td>
                    <td className="mono">{p.dedicated ? GB(p.dedicated) : ""}</td>
                    <td className="mono">{p.shared ? GB(p.shared) : ""}</td>
                    <td>
                      <button className="btn end-mini" title={`End ${p.name} to free its video memory`} onClick={(e) => (e.stopPropagation(), setEnding([{ pid: p.pid, name: p.name, mem: p.dedicated }]))}>
                        End…
                      </button>
                    </td>
                  </tr>
                );
              })}
              {!procs.length && (
                <tr>
                  <td colSpan={8} className="dim" style={{ textAlign: "center", padding: "var(--sp-3) var(--sp-2)" }}>
                    No matching GPU processes
                  </td>
                </tr>
              )}
            </tbody>
          </table>
        </section>
        {moreBelow && <div className="scroll-cue" aria-hidden>More below</div>}
      </div>
    </div>
  );
}
