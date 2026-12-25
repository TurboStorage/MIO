import { activateRowOnKey } from "../a11y";
import { useEffect, useMemo, useRef, useState } from "react";
import { api } from "../api";
import type { HistoryFrame, SysHistPoint, TpPoint } from "../types";
import { fmtBytes, fmtCount, fmtRate, fmtTime } from "../format";
import { downloadCsv } from "../exportCsv";
import { LineChart } from "./AxisChart";
import { normDrive, onDrive } from "../drivePick";
import { ChartExport } from "./ChartExport";
import { csvCell, lineSeriesRows } from "../export/chartRows";

const RANGES: { id: string; label: string; sec: number; step: number }[] = [
  { id: "5m", label: "5 min", sec: 300, step: 2 },
  { id: "1h", label: "1 hour", sec: 3600, step: 15 },
  { id: "6h", label: "6 hours", sec: 21600, step: 60 },
  { id: "24h", label: "24 hours", sec: 86400, step: 180 },
];

type Mode = "grouped" | "stacked";

function cssVar(name: string, fallback: string) {
  if (typeof document === "undefined") return fallback;
  return getComputedStyle(document.documentElement).getPropertyValue(name).trim() || fallback;
}

const GB = (b: number) => (b >= 1e9 ? `${(b / 1e9).toFixed(1)} GB` : fmtBytes(b));

export default function ReplayView({
  drive = "ALL",
  playhead,
  onScrub,
  onJumpPath,
}: {
  /** The drive picked in the app's drive strip ("ALL" = all drives): the strip is the only drive picker. */
  drive?: string;
  playhead: number | null;
  onScrub: (ms: number) => void;
  onJumpPath: (p: string, isFile: boolean) => void;
}) {
  const [rangeIdx, setRangeIdx] = useState(1); // default 1 hour
  const [mode, setMode] = useState<Mode>("grouped");
  const [playing, setPlaying] = useState(false);
  const [loading, setLoading] = useState(true);
  const [err, setErr] = useState<string | null>(null);
  const [tp, setTp] = useState<TpPoint[]>([]);
  const [sysHist, setSysHist] = useState<SysHistPoint[]>([]);
  const [windowBounds, setWindowBounds] = useState<{ from: number; to: number }>({ from: 0, to: 0 });
  const [cursorMs, setCursorMs] = useState<number>(() => playhead ?? Date.now() - 60_000);
  const [snap, setSnap] = useState<HistoryFrame | null>(null);
  const [snapLoading, setSnapLoading] = useState(false);
  const [snapError, setSnapError] = useState<string | null>(null);
  const driveFilter = normDrive(drive) || "all";

  const rng = RANGES[rangeIdx];
  const activityStatus = snapError
    ? `Typed activity query failed: ${snapError}`
    : !snap
    ? "Typed collector activity is loading."
    : snap.activity.status === "unsupported"
      ? snap.activity.reason
      : snap.activity.status === "error"
        ? `Typed activity query failed: ${snap.activity.reason}`
        : snap.activity.status === "empty"
          ? `No typed events in this interval · ${snap.activity.source}`
          : `${snap.activity.samples.length} typed events · ${snap.activity.source} · ${snap.activity.coverage.events.filter((e) => e.state === "supported").length} event categories supported`;

  // Sync external timeline scrub into ReplayView cursor
  useEffect(() => {
    if (playhead != null) setCursorMs(playhead);
  }, [playhead]);

  // Fetch synchronized disk timeline + system (RAM/GPU) history for the chosen window
  const loadWindow = () => {
    const to = Math.floor(Date.now() / 1000);
    const from = to - rng.sec;
    setWindowBounds({ from, to });
    setLoading(true);
    setErr(null);
    let cancelled = false;
    Promise.all([api.timeline(from, to, rng.step), api.sysHistory(from, to)])
      .then(([tl, sh]) => {
        if (cancelled) return;
        setTp(tl.points);
        setSysHist(sh);
        setLoading(false);
        setCursorMs((prev) => {
          const minMs = from * 1000;
          const maxMs = to * 1000;
          if (prev < minMs || prev > maxMs) return maxMs - Math.round(rng.sec * 250);
          return prev;
        });
      })
      .catch((e) => {
        if (cancelled) return;
        setErr(String(e));
        setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  };

  useEffect(() => {
    return loadWindow();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [rangeIdx]);

  // Playback timer
  const boundsRef = useRef(windowBounds);
  boundsRef.current = windowBounds;
  useEffect(() => {
    if (!playing) return;
    const stepMs = Math.max(1000, rng.step * 1000);
    const id = window.setInterval(() => {
      setCursorMs((cur) => {
        const { from, to } = boundsRef.current;
        const next = cur + stepMs;
        if (next >= to * 1000) {
          setPlaying(false);
          return to * 1000;
        }
        return Math.max(from * 1000, next);
      });
    }, 650);
    return () => clearInterval(id);
  }, [playing, rng.step]);

  // Fetch moment snapshot at cursorMs (debounced)
  useEffect(() => {
    let cancelled = false;
    setSnapError(null);
    setSnapLoading(true);
    const id = window.setTimeout(() => {
      api
        .historyFrame(Math.round(cursorMs), "")
        .then((h) => {
          if (!cancelled) {
            setSnap(h);
            setSnapLoading(false);
          }
        })
        .catch((e) => {
          if (!cancelled) {
            setSnap(null);
            setSnapError(String(e));
            setSnapLoading(false);
          }
        });
    }, 260);
    return () => {
      cancelled = true;
      clearTimeout(id);
    };
  }, [cursorMs]);

  // Bucket disk throughput across the window
  const diskData = useMemo(() => {
    const { from, to } = windowBounds;
    if (to <= from) return { drives: [] as string[], read: [] as number[], write: [] as number[], perDrive: new Map<string, number[]>(), step: rng.step };
    const n = Math.max(2, Math.ceil((to - from) / rng.step));
    const read = new Array<number>(n).fill(0);
    const write = new Array<number>(n).fill(0);
    const perDrive = new Map<string, number[]>();
    const driveSet = new Set<string>();
    for (const p of tp) {
      driveSet.add(p.d);
      const idx = Math.floor((p.t - from) / rng.step);
      if (idx < 0 || idx >= n) continue;
      if (driveFilter === "all" || onDrive(p.d, driveFilter)) {
        read[idx] += p.r / rng.step;
        write[idx] += p.w / rng.step;
      }
      let arr = perDrive.get(p.d);
      if (!arr) {
        arr = new Array<number>(n).fill(0);
        perDrive.set(p.d, arr);
      }
      arr[idx] += (p.r + p.w) / rng.step;
    }
    const drives = [...driveSet].sort();
    return { drives, read, write, perDrive, step: rng.step };
  }, [tp, windowBounds, rng.step, driveFilter]);

  const sysStep = useMemo(() => {
    if (sysHist.length < 2) return 10;
    return Math.max(1, (sysHist[sysHist.length - 1].sec - sysHist[0].sec) / (sysHist.length - 1));
  }, [sysHist]);

  const ramInUse = useMemo(() => sysHist.map((s) => s.ram_used), [sysHist]);
  const ramStandby = useMemo(() => sysHist.map((s) => s.ram_standby), [sysHist]);
  const ramCommit = useMemo(() => sysHist.map((s) => s.ram_commit), [sysHist]);
  const gpuUtil = useMemo(() => sysHist.map((s) => s.gpus[0]?.util ?? 0), [sysHist]);
  const gpuVram = useMemo(() => sysHist.map((s) => s.gpus[0]?.dedicated_used ?? 0), [sysHist]);
  const gpuTemp = useMemo(() => sysHist.map((s) => s.gpus[0]?.temp_c ?? 0), [sysHist]);
  const gpuPower = useMemo(() => sysHist.map((s) => s.gpus[0]?.power_w ?? 0), [sysHist]);
  const gpuName = sysHist[sysHist.length - 1]?.gpus[0]?.name ?? "GPU";

  const readCol = cssVar("--read", "#22d3ee");
  const writeCol = cssVar("--write", "#fbb024");
  const accentCol = cssVar("--accent", "#e3b45a");
  const okCol = cssVar("--ok", "#34d399");
  const delCol = cssVar("--del", "#ff895b");
  const mutedCol = cssVar("--muted", "#9aa1b5");
  const driveColors = [readCol, writeCol, accentCol, okCol, delCol, mutedCol];

  const pctPos = useMemo(() => {
    const { from, to } = windowBounds;
    if (to <= from) return 100;
    return Math.max(0, Math.min(100, ((cursorMs / 1000 - from) / (to - from)) * 100));
  }, [cursorMs, windowBounds]);

  const exportWindowCsv = () => {
    const { from } = windowBounds;
    const n = diskData.read.length;
    const sysBySec = new Map<number, SysHistPoint>();
    for (const s of sysHist) sysBySec.set(Math.round(s.sec / rng.step) * rng.step, s);
    const headers = [
      "timestamp_iso",
      "disk_read_bps",
      "disk_write_bps",
      "ram_in_use_bytes",
      "ram_standby_bytes",
      "ram_commit_bytes",
      "gpu_util_pct",
      "gpu_vram_bytes",
      "gpu_temp_c",
      "gpu_power_w",
    ];
    const rows: unknown[][] = [];
    for (let i = 0; i < n; i++) {
      const sec = from + i * rng.step;
      const sh = sysBySec.get(Math.round(sec / rng.step) * rng.step) ?? sysHist[Math.min(sysHist.length - 1, Math.floor((i / Math.max(1, n - 1)) * sysHist.length))];
      const g = sh?.gpus[0];
      rows.push([
        new Date(sec * 1000).toISOString(),
        Math.round(diskData.read[i] ?? 0),
        Math.round(diskData.write[i] ?? 0),
        sh?.ram_used ?? "",
        sh?.ram_standby ?? "",
        sh?.ram_commit ?? "",
        g ? g.util.toFixed(1) : "",
        g?.dedicated_used ?? "",
        g?.temp_c != null ? g.temp_c.toFixed(1) : "",
        g?.power_w != null ? g.power_w.toFixed(1) : "",
      ]);
    }
    downloadCsv(`mapio-replay-${rng.id}`, headers, rows);
  };

  const chartH = mode === "stacked" ? 170 : 135;

  return (
    <div className="mem-view" role="region" aria-label="Replay dashboard">
      <div className="dk-main">
        <div className="rp-bar">
          <div className="seg" role="group" aria-label="Replay time window">
            {RANGES.map((r, i) => (
              <button key={r.id} className={rangeIdx === i ? "on" : ""} onClick={() => setRangeIdx(i)}>
                {r.label}
              </button>
            ))}
          </div>
          <div className="seg" role="group" aria-label="Graph layout">
            <button className={mode === "grouped" ? "on" : ""} onClick={() => setMode("grouped")}>
              Grouped
            </button>
            <button className={mode === "stacked" ? "on" : ""} onClick={() => setMode("stacked")}>
              Graph by graph
            </button>
          </div>
          <div className="rp-actions">
            <button className="btn" onClick={() => loadWindow()} disabled={loading}>
              Refresh
            </button>
            <button className="btn primary" onClick={exportWindowCsv} disabled={!diskData.read.length}>
              Export CSV
            </button>
          </div>
        </div>

        <section className="dk-box rp-scrub">
          <div className="rp-scrub-head">
            <div className="rp-play">
              <button
                className="icon-btn"
                title="Step back"
                onClick={() => {
                  const next = Math.max(windowBounds.from * 1000, cursorMs - rng.step * 1000);
                  setCursorMs(next);
                  onScrub(next);
                }}
              >
                ⏮
              </button>
              <button className={"btn" + (playing ? " active" : "")} onClick={() => setPlaying((p) => !p)}>
                {playing ? "❚❚ Pause" : "▶ Play"}
              </button>
              <button
                className="icon-btn"
                title="Step forward"
                onClick={() => {
                  const next = Math.min(windowBounds.to * 1000, cursorMs + rng.step * 1000);
                  setCursorMs(next);
                  onScrub(next);
                }}
              >
                ⏭
              </button>
            </div>
            <span className="mono rp-time">
              Playhead: <b>{new Date(cursorMs).toLocaleTimeString()}</b>{" "}
              <span className="dim">
                ({windowBounds.from ? `${new Date(windowBounds.from * 1000).toLocaleTimeString()} – ${new Date(windowBounds.to * 1000).toLocaleTimeString()}` : ""})
              </span>
            </span>
          </div>
          <input
            type="range"
            className="rp-slider"
            min={0}
            max={1000}
            value={Math.round(pctPos * 10)}
            aria-label="Replay playhead"
            onChange={(e) => {
              const frac = Number(e.target.value) / 1000;
              const ms = windowBounds.from * 1000 + frac * (windowBounds.to - windowBounds.from) * 1000;
              setCursorMs(ms);
              onScrub(ms);
            }}
          />
        </section>

        {err && <div className="sys-alert-item">{err}</div>}
        {snapError && <div className="sys-alert-item" role="alert">Could not load activity at playhead: {snapError}</div>}

        <div className={mode === "grouped" ? "dk-grid" : "dk-grid one"}>
          <section className="dk-box">
            <div className="cb-head">
              <div className="dk-sub">
                Drive throughput · {driveFilter === "all" ? "All drives" : driveFilter} · {rng.label}
              </div>
              <ChartExport
                title={`Drive throughput (${driveFilter === "all" ? "All drives" : driveFilter})`}
                rows={() =>
                  lineSeriesRows({
                    stepS: diskData.step,
                    unitLabel: "B/s",
                    filterLabel: `${driveFilter === "all" ? "All drives" : driveFilter} · ${rng.label}`,
                    series: [
                      { label: "Read", values: diskData.read },
                      { label: "Write", values: diskData.write },
                    ],
                  })
                }
              />
            </div>
            <LineChart
              title={`Drive throughput (${driveFilter === "all" ? "All drives" : driveFilter})`}
              sub={rng.label}
              height={chartH}
              stepS={diskData.step}
              yfmt={fmtRate}
              series={[
                { values: diskData.read, color: readCol, label: "Read" },
                { values: diskData.write, color: writeCol, label: "Write" },
              ]}
            />
          </section>

          <section className="dk-box">
            <div className="cb-head">
              <div className="dk-sub">Per-drive combined throughput · {rng.label}</div>
              <ChartExport
                title="Per-drive combined throughput"
                rows={() =>
                  lineSeriesRows({
                    stepS: diskData.step,
                    unitLabel: "B/s",
                    filterLabel: rng.label,
                    series: diskData.drives.map((d) => ({
                      label: d,
                      values: diskData.perDrive.get(d) ?? [],
                    })),
                  })
                }
              />
            </div>
            <LineChart
              title="Per-drive throughput"
              sub={rng.label}
              height={chartH}
              stepS={diskData.step}
              yfmt={fmtRate}
              series={diskData.drives.map((d, i) => ({
                values: diskData.perDrive.get(d) ?? [],
                color: driveColors[i % driveColors.length],
                label: d,
              }))}
            />
          </section>

          <section className="dk-box">
            <div className="cb-head">
              <div className="dk-sub">System memory · In use, standby &amp; commit · {rng.label}</div>
              <ChartExport
                title="System memory replay"
                rows={() =>
                  lineSeriesRows({
                    stepS: sysStep,
                    unitLabel: "B",
                    filterLabel: rng.label,
                    series: [
                      { label: "In use", values: ramInUse },
                      { label: "Standby", values: ramStandby },
                      { label: "Committed", values: ramCommit },
                    ],
                  })
                }
              />
            </div>
            <LineChart
              title="System memory"
              sub={rng.label}
              height={chartH}
              stepS={sysStep}
              yfmt={GB}
              series={[
                { values: ramInUse, color: accentCol, label: "In use" },
                { values: ramStandby, color: readCol, label: "Standby" },
                { values: ramCommit, color: writeCol, label: "Committed", dashed: true },
              ]}
            />
          </section>

          <section className="dk-box">
            <div className="cb-head">
              <div className="dk-sub">
                {gpuName} · Engine load &amp; VRAM · {rng.label}
              </div>
              <ChartExport
                title={`${gpuName} VRAM (${rng.label})`}
                rows={() =>
                  lineSeriesRows({
                    stepS: sysStep,
                    unitLabel: "B",
                    filterLabel: `${gpuName} · ${rng.label}`,
                    series: [{ label: "VRAM used", values: gpuVram }],
                  })
                }
              />
            </div>
            <LineChart
              title={`${gpuName} VRAM`}
              sub={rng.label}
              height={chartH}
              stepS={sysStep}
              yfmt={GB}
              series={[{ values: gpuVram, color: accentCol, label: "VRAM used" }]}
            />
          </section>

          <section className="dk-box">
            <div className="cb-head">
              <div className="dk-sub">
                {gpuName} · Engine utilization % · {rng.label}
              </div>
              <ChartExport
                title={`${gpuName} Engine utilization (${rng.label})`}
                rows={() =>
                  lineSeriesRows({
                    stepS: sysStep,
                    unitLabel: "%",
                    filterLabel: `${gpuName} · ${rng.label}`,
                    series: [{ label: "Busiest engine", values: gpuUtil }],
                  })
                }
              />
            </div>
            <LineChart
              title={`${gpuName} Engine %`}
              sub={rng.label}
              height={chartH}
              stepS={sysStep}
              yMax={100}
              yfmt={(v) => `${v.toFixed(0)}%`}
              series={[{ values: gpuUtil, color: readCol, label: "Busiest engine" }]}
            />
          </section>

          <section className="dk-box">
            <div className="cb-head">
              <div className="dk-sub">
                {gpuName} · Temperature (°C) &amp; Power (W) · {rng.label}
              </div>
              <ChartExport
                title={`${gpuName} Temperature and Power (${rng.label})`}
                rows={() => ({
                  headers: ["Sample index", "Elapsed (s)", "GPU / Range", "Temperature (°C)", "Power (W)"],
                  rows: Array.from({ length: Math.max(gpuTemp.length, gpuPower.length) }, (_, i) => [
                    i,
                    Number((i * sysStep).toFixed(3)),
                    `${gpuName} · ${rng.label}`,
                    csvCell(gpuTemp[i]),
                    csvCell(gpuPower[i]),
                  ]),
                })}
              />
            </div>
            <LineChart
              title={`${gpuName} Thermals & Power`}
              sub={rng.label}
              height={chartH}
              stepS={sysStep}
              yfmt={(v) => `${v.toFixed(0)}`}
              series={[
                { values: gpuTemp, color: delCol, label: "Temp °C" },
                { values: gpuPower, color: writeCol, label: "Power W", dashed: true },
              ]}
            />
          </section>
        </div>

        <section className="dk-box bn-tablebox">
          <div className="dk-sub">
            Activity at playhead ({new Date(cursorMs).toLocaleTimeString()}) {snapLoading ? "· loading…" : snap ? `· ${snap.feed.length} events` : ""}
          </div>
          <div className="dk-sub">Typed collector: {activityStatus}</div>
          {snap?.activity.status === "data" && (
            <div className="dk-sub" style={{ display: "flex", flexWrap: "wrap", gap: "var(--sp-2)", marginTop: "var(--sp-2)" }}>
              {snap.activity.samples.slice(0, 12).map((e, i) => (
                <span key={`${e.sec}:${e.path}:${e.category}:${i}`} className="mono dim" title={`${e.path} · ${e.proc_name}`}>
                  {e.category}/{e.source} · {fmtCount(e.ops)} ops · {fmtBytes(e.bytes)}
                </span>
              ))}
            </div>
          )}
          <table className="bn-table">
            <thead>
              <tr>
                <th className="l">Time</th>
                <th className="l">Op</th>
                <th className="l">Process</th>
                <th className="l">Path</th>
                <th>Size</th>
              </tr>
            </thead>
            <tbody>
              {(snap?.feed ?? []).slice(0, 40).map((e, i) => (
                <tr tabIndex={0} onKeyDown={activateRowOnKey} key={e.t + e.p + i} className="br-tr" onClick={() => onJumpPath(e.p, true)}>
                  <td className="l mono dim">{fmtTime(e.t)}</td>
                  <td className="l">
                    <span className={"op " + e.op}>{e.op}</span>
                  </td>
                  <td className="l mono">{e.pr}</td>
                  <td className="l mono" style={{ maxWidth: 520, overflow: "hidden", textOverflow: "ellipsis" }} title={e.p}>
                    {e.p}
                  </td>
                  <td className="mono">{e.b ? fmtBytes(e.b) : "–"}</td>
                </tr>
              ))}
              {(!snap || !snap.feed.length) && (
                <tr>
                  <td colSpan={5} className="dim" style={{ textAlign: "center", padding: "var(--sp-3) var(--sp-2)" }}>
                    {snapLoading ? "Loading snapshot…" : "No recorded file events at this playhead moment."}
                  </td>
                </tr>
              )}
            </tbody>
          </table>
          {snap?.root?.c && snap.root.c.length > 0 && (
            <div className="rp-snap-drives">
              {snap.root.c.slice(0, 6).map((c) => (
                <button key={c.p} className="btn" onClick={() => onJumpPath(c.p, false)}>
                  <b>{c.n}</b> <span className="mono read">↓{fmtBytes(c.rb)}</span> <span className="mono write">↑{fmtBytes(c.wb)}</span>{" "}
                  <span className="dim mono">{fmtCount(c.ro + c.wo)} ops</span>
                </button>
              ))}
            </div>
          )}
        </section>
      </div>
    </div>
  );
}
