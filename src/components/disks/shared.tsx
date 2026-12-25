import { activateRowOnKey } from "../../a11y";
import { useEffect, useRef, useState } from "react";
import { api, type BlockDisk, type PhysicalDiskInfo } from "../../api";
import type { DiskFrame, DiskSec, DriveInfo, DriveTick, FeedEv } from "../../types";
import { driverLine } from "../../driverLine";
import { driverShort } from "../../driveWays";
import { DriveStackPanel } from "../DriveStackPanel";
import { ON_LINUX } from "../../hostOs";
import { fmtBinBytes, fmtBytes, fmtRate, fmtTemp, getTempUnit, setTempUnit, subscribeTempUnit, type TempUnit } from "../../format";
import { downloadCsv } from "../../exportCsv";
import { driveCapacity } from "../../driveCapacity";
import { SectorSizePanel } from "../SectorSizePanel";
import { BarChart, LineChart, ScatterChart, cssVar, type Dot } from "../AxisChart";
import { DriveMeters, aggregateInput, physicalInput, volumeInput } from "../DriveMeters";
import { useSeenAge } from "../../useFrameAge";
import { STALE_ACTIVITY_MS } from "../../readings";
import { normDrive, onDrive } from "../../drivePick";
import { diskKey } from "../../diskTarget";
import { DriveProbe } from "../ProbeView";
import LiveDrivePressure from "../LiveDrivePressure";
import { bareBlockProbes, NOT_RECORDED } from "../../probe";
import { ChartExport } from "../ChartExport";
import { csvCell, diskHistoryRows, lineSeriesRows, livePressureRows } from "../../export/chartRows";
import { fmtUs, fmtNum, fmtSize } from "./units";


export function niceMax(v: number): number {
  for (const m of [4, 8, 16, 32, 64, 128, 256, 512, 1024]) if (v <= m) return m;
  return Math.ceil(v / 1024) * 1024;
}

export const fmtQdAvg = (v: number) => (v <= 0 ? "0" : v < 0.01 ? "<0.01" : v < 10 ? v.toFixed(2) : v.toFixed(1));

export function QdGauge({ now, avg, peak, hist }: { now: number; avg: number; peak: number; hist: DiskSec[] }) {
  const live = Math.max(peak, now);
  const maxSeen = Math.max(live, ...hist.map((h) => h.qd_peak), 1);
  const max = niceMax(maxSeen * 1.1);
  const R = 56;
  const cx = 80;
  const cy = 70;
  const a0 = Math.PI * 0.8;
  const a1 = Math.PI * 2.2;
  const ang = (v: number) => a0 + (a1 - a0) * Math.min(1, Math.max(0, v / max));
  const pt = (a: number, r: number) => [cx + Math.cos(a) * r, cy + Math.sin(a) * r];
  const arc = (from: number, to: number, r: number) => {
    const [x0, y0] = pt(from, r);
    const [x1, y1] = pt(to, r);
    return `M ${x0} ${y0} A ${r} ${r} 0 ${to - from > Math.PI ? 1 : 0} 1 ${x1} ${y1}`;
  };
  const tick = (v: number, cls: string) => {
    const [x0, y0] = pt(ang(v), R - 9);
    const [x1, y1] = pt(ang(v), R + 7);
    return <line className={cls} x1={x0} y1={y0} x2={x1} y2={y1} />;
  };
  const level = live / max;
  const big = live >= 1 ? String(Math.round(live)) : live > 0 ? live.toFixed(2) : "0";
  return (
    <svg className="qd-gauge" viewBox="0 0 160 122" role="img" aria-label={`Peak queue depth ${Math.round(peak)}, average ${fmtQdAvg(avg)}`}>
      <path className="qd-track" d={arc(a0, a1, R)} />
      {live > 0 && <path className={"qd-fill" + (level > 0.75 ? " hot" : level > 0.4 ? " warm" : "")} d={arc(a0, ang(live), R)} />}
      {tick(avg, "qd-avg")}
      {tick(peak, "qd-peak")}
      <text x={cx} y={cy - 2} className="qd-big">
        {big}
      </text>
      <text x={cx} y={cy + 13} className="qd-cap">
        peak QD
      </text>
      <text x={cx - R + 4} y={cy + 48} className="qd-scale">
        0
      </text>
      <text x={cx + R - 4} y={cy + 48} className="qd-scale" textAnchor="end">
        {max}
      </text>
    </svg>
  );
}

export function Tile({ k, a, b, cls, sub }: { k: string; a: string; b?: string; cls?: [string, string]; sub?: string }) {
  return (
    <div className="dk-tile">
      <span className="k">{k}</span>
      <div className="v">
        <b className={cls?.[0]}>{a}</b>
        {b != null && <b className={cls?.[1]}>{b}</b>}
      </div>
      {sub && <span className="s">{sub}</span>}
    </div>
  );
}

export function LatHist({ r, w }: { r: number[]; w: number[] }) {
  const from = 2;
  const to = 22;
  const rr = r.slice(from, to + 1);
  const ww = w.slice(from, to + 1);
  const labels: Record<number, string> = { 3: "10µs", 7: "100µs", 10: "1ms", 13: "10ms", 17: "100ms", 20: "1s" };
  return (
    <BarChart
      bars={rr.map((v, i) => ({
        label: labels[i + from] ?? "",
        a: v,
        b: ww[i],
        tip: `${fmtUs(Math.pow(2, i + from))} – ${fmtUs(Math.pow(2, i + from + 1))}: ${v} reads, ${ww[i]} writes`,
      }))}
      yfmt={fmtNum}
      aColor={cssVar("--read", "#22d3ee")}
      bColor={cssVar("--write", "#fbb024")}
      xTitle="request latency"
      yTitle="requests"
    />
  );
}

export function SizeHist({ sizes }: { sizes: number[] }) {
  const label = (i: number) => {
    const b = 512 << i;
    return b < 1024 ? `${b}B` : b < 1 << 20 ? `${b / 1024}K` : `${b >> 20}M`;
  };
  return (
    <BarChart
      bars={sizes.map((v, i) => ({ label: i % 3 === 0 ? label(i) : "", a: v, tip: `${label(i)}: ${v} requests` }))}
      yfmt={fmtNum}
      aColor={cssVar("--accent", "#7dd3fc")}
      xTitle="request size"
      yTitle="requests"
    />
  );
}

/** Queue depth spread: how many active seconds sat at each queue depth, average and peak, in power-of-two bands. */
export const QD_BANDS = [0, 1, 2, 4, 8, 16, 32, 64, 128, 256];
export function qdBand(q: number): number {
  let i = 0;
  while (i + 1 < QD_BANDS.length && q >= QD_BANDS[i + 1]) i++;
  return i;
}
export function QdHist({ hist }: { hist: DiskSec[] }) {
  const avg = new Array<number>(QD_BANDS.length).fill(0);
  const peak = new Array<number>(QD_BANDS.length).fill(0);
  for (const x of hist) {
    if (x.r_iops + x.w_iops <= 0) continue;
    avg[qdBand(x.qd_avg)]++;
    peak[qdBand(x.qd_peak)]++;
  }
  const name = (i: number) => (i + 1 < QD_BANDS.length ? `${QD_BANDS[i]}–${QD_BANDS[i + 1]}` : `${QD_BANDS[i]}+`);
  return (
    <BarChart
      bars={avg.map((v, i) => ({ label: name(i), a: v, b: peak[i], tip: `QD ${name(i)}: ${v} s at this average, ${peak[i]} s peaked here` }))}
      yfmt={fmtNum}
      aColor={cssVar("--accent", "#7dd3fc")}
      bColor={cssVar("--write", "#fbb024")}
      xTitle="queue depth (blue avg, amber peak)"
      yTitle="seconds"
    />
  );
}

export function useTempUnit(): TempUnit {
  const [unit, setUnit] = useState<TempUnit>(getTempUnit);
  useEffect(() => subscribeTempUnit(() => setUnit(getTempUnit())), []);
  return unit;
}

export function TempUnitToggle({ unit }: { unit: TempUnit }) {
  return (
    <div className="seg" role="group" aria-label="Temperature unit">
      <button type="button" className={unit === "C" ? "on" : ""} onClick={() => setTempUnit("C")} title="Show temperatures in Celsius">
        °C
      </button>
      <button type="button" className={unit === "F" ? "on" : ""} onClick={() => setTempUnit("F")} title="Show temperatures in Fahrenheit">
        °F
      </button>
    </div>
  );
}

export const DRV_COLS = [
  () => cssVar("--read", "#22d3ee"),
  () => cssVar("--write", "#fbb024"),
  () => cssVar("--accent", "#e3b45a"),
  () => cssVar("--ok", "#34d399"),
  () => cssVar("--del", "#ff895b"),
  () => cssVar("--muted", "#9aa1b5"),
];

export function buildPerDriveSeries(disks: DiskFrame[], maxLen: number) {
  const cols = DRV_COLS.map((fn) => fn());
  return disks.map((drv, di) => {
    const arr = new Array<number>(maxLen).fill(0);
    const off = Math.max(0, maxLen - drv.hist.length);
    for (let i = 0; i < drv.hist.length && off + i < maxLen; i++) {
      const sec = drv.hist[i];
      arr[off + i] = sec.r_bps + sec.w_bps;
    }
    return { values: arr, color: cols[di % cols.length], label: drv.letters[0] || `Drive ${drv.n}` };
  });
}

export function sumBuckets(arrays: number[][]): number[] {
  const len = Math.max(0, ...arrays.map((a) => a.length));
  const out = new Array<number>(len).fill(0);
  for (const a of arrays) {
    for (let i = 0; i < a.length; i++) out[i] += a[i] ?? 0;
  }
  return out;
}

/** Block-trace loss line (Linux): shown only when the kernel dropped events or requests did not match in the window. */
export function traceNote(lost: number, unmatched: number): string | null {
  if (lost <= 0 && unmatched <= 0) return null;
  return `Block trace, last 10 s: ${lost.toLocaleString()} events lost by the kernel, ${unmatched.toLocaleString()} requests unmatched.`;
}

export function DriveLiveCharts({
  hist,
  latR,
  latW,
  sizes,
  perDriveSeries,
  scopeLabel,
  traceLine,
}: {
  hist: DiskSec[];
  latR: number[];
  latW: number[];
  sizes: number[];
  perDriveSeries: { values: number[]; color: string; label: string }[];
  scopeLabel: string;
  /** Block-trace counts for the window (traceNote), or null. */
  traceLine?: string | null;
}) {
  const read = cssVar("--read", "#22d3ee");
  const write = cssVar("--write", "#fbb024");
  const accent = cssVar("--accent", "#7dd3fc");
  const ok = cssVar("--ok", "#34d399");
  const col = (k: keyof DiskSec) => hist.map((x) => x[k] as number);
  const scatterDots: Dot[] = [];
  for (let i = 0; i < hist.length; i++) {
    const x = hist[i];
    const age = hist.length - 1 - i;
    if (x.r_iops > 0 && x.r_avg > 0) {
      scatterDots.push({ x: x.qd_avg, y: x.r_avg, color: read, label: `-${age}s read · QD ${fmtQdAvg(x.qd_avg)} · ${fmtUs(x.r_avg)}` });
    }
    if (x.w_iops > 0 && x.w_avg > 0) {
      scatterDots.push({ x: x.qd_avg, y: x.w_avg, color: write, label: `-${age}s write · QD ${fmtQdAvg(x.qd_avg)} · ${fmtUs(x.w_avg)}` });
    }
  }
  return (
    <div className="dk-grid dk-grid-tops">
      <section className="dk-box">
        <div className="cb-head"><div className="dk-sub">Throughput · last 2 min</div><ChartExport title={`Throughput (${scopeLabel})`} rows={() => diskHistoryRows(hist, scopeLabel, "throughput")} /></div>
        <LineChart title="Throughput" sub={scopeLabel} yfmt={fmtRate} series={[{ values: col("r_bps"), color: read, label: "read" }, { values: col("w_bps"), color: write, label: "write" }]} />
      </section>
      <section className="dk-box">
        <div className="cb-head"><div className="dk-sub">Per-drive throughput · last 2 min</div><ChartExport title={`Per-drive throughput (${scopeLabel})`} rows={() => lineSeriesRows({ stepS: 1, unitLabel: "B/s", filterLabel: scopeLabel, series: perDriveSeries })} /></div>
        <LineChart title="Per-drive throughput" sub={`Combined R+W per drive · ${scopeLabel}`} yfmt={fmtRate} series={perDriveSeries} />
      </section>
      <section className="dk-box">
        <div className="cb-head"><div className="dk-sub">IOPS · last 2 min</div><ChartExport title={`IOPS (${scopeLabel})`} rows={() => diskHistoryRows(hist, scopeLabel, "iops")} /></div>
        <LineChart title="IOPS" sub={scopeLabel} yfmt={fmtNum} series={[{ values: col("r_iops"), color: read, label: "read" }, { values: col("w_iops"), color: write, label: "write" }]} />
      </section>
      <section className="dk-box">
        <div className="cb-head"><div className="dk-sub">Latency · solid p50, dashed p99</div><ChartExport title={`Latency (${scopeLabel})`} rows={() => diskHistoryRows(hist, scopeLabel, "latency")} /></div>
        <LineChart
          title="Latency"
          sub={`solid p50, dashed p99 · ${scopeLabel}`}
          yfmt={(v) => (v <= 0 ? "0" : fmtUs(v))}
          series={[
            { values: col("r_p50"), color: read, label: "read p50" },
            { values: col("w_p50"), color: write, label: "write p50" },
            { values: col("r_p99"), color: read, dashed: true, label: "read p99" },
            { values: col("w_p99"), color: write, dashed: true, label: "write p99" },
          ]}
        />
      </section>
      <section className="dk-box">
        <div className="cb-head"><div className="dk-sub">Queue depth · solid avg, dashed peak</div><ChartExport title={`Queue depth (${scopeLabel})`} rows={() => diskHistoryRows(hist, scopeLabel, "qd")} /></div>
        <LineChart
          title="Queue depth"
          sub={`solid avg, dashed peak · ${scopeLabel}`}
          yfmt={(v) => v.toFixed(v < 10 ? 1 : 0)}
          series={[
            { values: col("qd_avg"), color: accent, label: "avg" },
            { values: col("qd_peak"), color: write, dashed: true, label: "peak" },
          ]}
        />
      </section>
      <section className="dk-box">
        <div className="cb-head"><div className="dk-sub">Busy &amp; sequential · last 2 min</div><ChartExport title={`Busy and sequential (${scopeLabel})`} rows={() => diskHistoryRows(hist, scopeLabel, "busy")} /></div>
        <LineChart
          title="Busy & sequential"
          sub={scopeLabel}
          yfmt={(v) => `${Math.round(v)}%`}
          series={[
            { values: col("busy"), color: accent, label: "busy %" },
            { values: col("seq_pct"), color: ok, dashed: true, label: "sequential %" },
          ]}
        />
      </section>
      <section className="dk-box">
        <div className="cb-head"><div className="dk-sub">Latency vs. queue depth · last 2 min</div><ChartExport title={`Latency vs queue depth (${scopeLabel})`} rows={() => diskHistoryRows(hist, scopeLabel, "qd_vs_latency")} /></div>
        <ScatterChart
          title="Latency vs. queue depth"
          sub={`read & write avg latency by load · ${scopeLabel}`}
          dots={scatterDots}
          xfmt={fmtQdAvg}
          yfmt={(v) => (v <= 0 ? "0" : fmtUs(v))}
          ylog
          xTitle="avg queue depth"
          yTitle="avg latency"
        />
      </section>
      <section className="dk-box">
        <div className="dk-sub">Latency spread · last 10 s</div>
        {latR.length === 0 && latW.length === 0 ? <div className="dk-na">No per-request samples in the last 10 s: the block trace is not running or nothing completed.</div> : <LatHist r={latR} w={latW} />}
        {traceLine ? <div className="dk-na">{traceLine}</div> : null}
      </section>
      <section className="dk-box">
        <div className="dk-sub">Request sizes · last 10 s</div>
        {sizes.length === 0 ? <div className="dk-na">No per-request samples in the last 10 s: the block trace is not running or nothing completed.</div> : <SizeHist sizes={sizes} />}
      </section>
      <section className="dk-box">
        <div className="dk-sub">Queue depth spread · last 2 min</div>
        <QdHist hist={hist} />
      </section>
    </div>
  );
}

export function DiskDetail({ d, allDisks, onUseInBenchmark, ageMs }: { d: DiskFrame; allDisks?: DiskFrame[]; onUseInBenchmark?: (target: string) => void; ageMs?: number }) {
  const tempUnit = useTempUnit();
  const [bypassio, setBypassio] = useState<string | null>(null);
  const primaryLetter = d.letters[0] ?? "";
  useEffect(() => {
    setBypassio(null);
    if (!primaryLetter) return;
    let alive = true;
    api.bypassioState(primaryLetter).then((s) => alive && setBypassio(s)).catch(() => {});
    return () => { alive = false; };
  }, [primaryLetter]);
  const h = d.hist;
  const s = d.now;
  const perDriveSeries = buildPerDriveSeries(allDisks?.length ? allDisks : [d], h.length);
  const ops = s.r_iops + s.w_iops;
  const lat = ops > 0 ? (s.r_avg * s.r_iops + s.w_avg * s.w_iops) / ops : 0;
  const RW: [string, string] = ["read", "write"];
  return (
    <div className="dk-detail">
      <SectorSizePanel d={d} />
      <header className="dk-head">
        <div className="dk-title">
          <b>{d.letters.length ? d.letters.join(" ") : `Drive ${d.n}`}</b>
          <span>{d.model}</span>
          <span className="dk-tag">{d.protocol || d.bus || "?"}</span>
          {d.link && <span className="dk-tag">{d.link}</span>}
          {bypassio && (
            <span
              className={"dk-tag " + (/partially|not supported|disabled/i.test(bypassio) ? "warn" : /is supported/i.test(bypassio) ? "ok" : "")}
              title={`fsutil bypassio state ${primaryLetter}: ${bypassio}`}
            >
              BypassIO: {/is supported/i.test(bypassio) ? "Supported" : /partially/i.test(bypassio) ? "Partial" : /not supported|disabled/i.test(bypassio) ? "Off" : "Unknown"}
            </span>
          )}
          {d.size > 0 && <span className="dim">{fmtBytes(d.size)} raw ({fmtBinBytes(d.size)})</span>}
          <span className="dim">drive {d.n}</span>
          {d.serial && <span className="dim mono">{d.serial}</span>}
          {d.driver && <span className="dim">{driverLine(d.driver)}</span>}
        </div>
        <div style={{ display: "flex", gap: "var(--sp-2)", marginLeft: "auto", alignItems: "center" }}>
          <TempUnitToggle unit={tempUnit} />
          {onUseInBenchmark && (
            <button
              className="btn primary"
              title="Stage this drive in Benchmark setup without starting a test"
              onClick={() => onUseInBenchmark(d.letters[0] ?? diskKey(d.n))}
            >
              Use in Benchmark
            </button>
          )}
          <button
            className="btn"
            title="Export to CSV"
            disabled={h.length === 0}
            onClick={() =>
              downloadCsv(
                `mapio-disk-${d.letters.length ? d.letters.join("").replace(/:/g, "") : `disk${d.n}`}`,
                ["offset_s", "read_bps", "write_bps", "read_iops", "write_iops", "qd_avg", "qd_peak", "read_avg_us", "write_avg_us", "read_p99_us", "write_p99_us", "busy_pct"],
                h.map((x, i) => [
                  -(h.length - 1 - i),
                  Math.round(x.r_bps),
                  Math.round(x.w_bps),
                  x.r_iops.toFixed(1),
                  x.w_iops.toFixed(1),
                  x.qd_avg.toFixed(2),
                  x.qd_peak,
                  x.r_avg.toFixed(1),
                  x.w_avg.toFixed(1),
                  x.r_p99.toFixed(1),
                  x.w_p99.toFixed(1),
                  x.busy.toFixed(1),
                ]),
              )
            }
          >
            Export CSV
          </button>
        </div>
      </header>

      <DriveMeters kind="physical" input={physicalInput(d, ageMs)} />
      <DriveStackPanel target={ON_LINUX ? d.dev ?? "" : String(d.n)} model={d.model} serial={d.serial} />

      <div className="dk-top">
        <div className="dk-gauge-box">
          <QdGauge now={d.qd_now} avg={s.qd_avg} peak={s.qd_peak} hist={h} />
          <div className="dk-qd-legend">
            <span>
              <i className="qd-avg-k" /> avg {fmtQdAvg(s.qd_avg)}
            </span>
            <span>
              <i className="qd-peak-k" /> peak {Math.round(s.qd_peak)}
            </span>
          </div>
        </div>
        <div className="dk-tiles">
          <Tile k="Read / write speed" a={fmtRate(s.r_bps)} b={fmtRate(s.w_bps)} cls={RW} sub={`total ${fmtRate(s.r_bps + s.w_bps)}`} />
          <Tile k="Read / write IOPS" a={fmtNum(s.r_iops)} b={fmtNum(s.w_iops)} cls={RW} sub={`total ${fmtNum(ops)}/s`} />
          <Tile k="Avg latency r / w" a={fmtUs(s.r_avg)} b={fmtUs(s.w_avg)} cls={RW} sub={`blended ${fmtUs(lat)}`} />
          <Tile k="Read p50 · p95 · p99" a={`${fmtUs(s.r_p50)} · ${fmtUs(d.r_p95)} · ${fmtUs(s.r_p99)}`} cls={["read", ""]} />
          <Tile k="Write p50 · p95 · p99" a={`${fmtUs(s.w_p50)} · ${fmtUs(d.w_p95)} · ${fmtUs(s.w_p99)}`} cls={["write", ""]} />
          <Tile k="Busy" a={`${Math.round(d.busy)}%`} sub={`peak QD ${Math.round(s.qd_peak)} · avg ${fmtQdAvg(s.qd_avg)}`} />
          <Tile k="Avg request size" a={fmtSize(s.size_avg)} sub={`${Math.round(s.seq_pct)}% sequential`} />
          <Tile k="Split I/O" a={`${fmtNum(d.split_iops)}/s`} sub="requests cut in two" />
          {d.hw_queues != null && <Tile k="Hardware queues" a={String(d.hw_queues)} sub={d.nr_requests != null ? `${d.nr_requests} requests each` : "blk-mq"} />}
        </div>
        {d.health ? (
          <div className="dk-hlth">
            <div className="cb-head">
              <div className="dk-sub">Drive health</div>
              <ChartExport
                title={`Drive ${d.n} health`}
                rows={() => ({
                  headers: ["Drive", "Model", "Written (B)", "Read (B)", "Power-on (hours)", "Temperature (°C)"],
                  rows: [[d.letters.join(" ") || `Drive ${d.n}`, d.model, csvCell(d.health?.written_bytes), csvCell(d.health?.read_bytes), csvCell(d.health?.power_on_hours), csvCell(d.health?.temp_c)]],
                })}
              />
            </div>
            {d.health.written_bytes > 0 && (
              <div>
                <span className="k">Written</span>
                <b>{fmtBytes(d.health.written_bytes)}</b>
              </div>
            )}
            {d.health.read_bytes > 0 && (
              <div>
                <span className="k">Read</span>
                <b>{fmtBytes(d.health.read_bytes)}</b>
              </div>
            )}
            {d.health.power_on_hours > 0 && (
              <div>
                <span className="k">Power on</span>
                <b>{Math.round(d.health.power_on_hours).toLocaleString()} h</b>
              </div>
            )}
          </div>
        ) : (
          <div className="dk-hlth dim">
            <div className="cb-head">
              <div className="dk-sub">Drive health</div>
              <ChartExport
                title={`Drive ${d.n} health`}
                rows={() => ({
                  headers: ["Drive", "Model", "Health status"],
                  rows: [[d.letters.join(" ") || `Drive ${d.n}`, d.model, d.health_note ?? "No health data for this drive."]],
                })}
              />
            </div>
            <div>{d.health_note ?? "No health data for this drive."}</div>
          </div>
        )}
      </div>

      <section className="dk-box"><div className="cb-head"><div className="dk-sub">Live I/O pressure · throughput vs queue depth · last 60 samples</div><ChartExport title={`Drive ${d.n} live IO pressure`} rows={() => livePressureRows(h.map((sample) => ({ read: sample.r_bps, write: sample.w_bps, pressure: sample.qd_avg })), d.letters.join(" ") || `Drive ${d.n}`)} /></div><LiveDrivePressure points={h.map((sample) => ({ read: sample.r_bps, write: sample.w_bps, pressure: sample.qd_avg }))} /></section>
      <DriveLiveCharts hist={h} latR={d.lat_r} latW={d.lat_w} sizes={d.sizes} perDriveSeries={perDriveSeries} scopeLabel="last 2 min" traceLine={traceNote(d.hist_lost ?? 0, d.hist_unmatched ?? 0)} />
      <div className="dk-grid dk-grid-tops">
        <section className="dk-box dk-who">
          <div className="dk-sub">Programs hitting this drive · last 10 s</div>
          <table>
            <thead>
              <tr>
                <th>program</th>
                <th>req/s</th>
                <th>data</th>
              </tr>
            </thead>
            <tbody>
              {d.top_procs.slice(0, 6).map(([name, o, bytes]) => (
                <tr key={"p" + name}>
                  <td className="nm">{name.replace(/\.exe$/i, "")}</td>
                  <td className="mono">{fmtNum(o / 10)}</td>
                  <td className="mono">{fmtBytes(bytes)}</td>
                </tr>
              ))}
              {!d.top_procs.length && (
                <tr>
                  <td colSpan={3} className="dim">nothing right now</td>
                </tr>
              )}
            </tbody>
          </table>
        </section>
        <section className="dk-box dk-who">
          <div className="dk-sub">Files hitting this drive · last 10 s</div>
          <table>
            <thead>
              <tr>
                <th>file</th>
                <th>req/s</th>
                <th>data</th>
              </tr>
            </thead>
            <tbody>
              {d.top_files.slice(0, 6).map(([path, o, bytes]) => (
                <tr key={"f" + path} title={path}>
                  <td className="nm">{path.split(path.startsWith("/") ? "/" : "\\").slice(-2).join(path.startsWith("/") ? "/" : "\\")}</td>
                  <td className="mono">{fmtNum(o / 10)}</td>
                  <td className="mono">{fmtBytes(bytes)}</td>
                </tr>
              ))}
              {!d.top_files.length && (
                <tr>
                  <td colSpan={3} className="dim">nothing right now</td>
                </tr>
              )}
            </tbody>
          </table>
        </section>
      </div>
    </div>
  );
}

/** The rail: one chip per disk, with its live speed and busy bar. */
export function DiskRail({ disks, sel, onSel, vols = [], volSel = null, onVol }: { disks: DiskFrame[]; sel: number; onSel: (n: number) => void; vols?: Vol[]; volSel?: string | null; onVol?: (d: string) => void }) {
  const tempUnit = useTempUnit();
  const max = Math.max(1, ...disks.map((d) => d.now.r_bps + d.now.w_bps));
  return (
    <nav className="dk-rail" aria-label="Drives">
      {disks.map((d) => (
        <button key={d.n} className={"dk-chip" + (d.n === sel && !volSel ? " on" : "")} onClick={() => onSel(d.n)}>
          <b>
            {d.letters.length ? d.letters.join(" ") : `Drive ${d.n}`}
            {(d.link || d.bus || (d.health && d.health.temp_c > 0)) && (
              <span className="dim small mono" style={{ fontWeight: 400, marginLeft: "var(--sp-2)" }}>
                {[d.link || d.bus, d.health && d.health.temp_c > 0 ? fmtTemp(d.health.temp_c, tempUnit) : ""].filter(Boolean).join(" · ")}
              </span>
            )}
          </b>
          <span className="dk-chip-m">{d.model}</span>
          <span className="dk-chip-s mono">
            <span className="read">↓{fmtRate(d.now.r_bps)}</span>
            <span className="write">↑{fmtRate(d.now.w_bps)}</span>
          </span>
          <span className="dk-chip-bar" title={`${Math.round(d.busy)}% busy`}>
            <i style={{ width: `${Math.min(100, d.busy)}%` }} />
          </span>
          <span className="dk-chip-bar thin" title="Share of the fastest drive right now">
            <i style={{ width: `${((d.now.r_bps + d.now.w_bps) / max) * 100}%` }} />
          </span>
        </button>
      ))}
      {vols.map((v) => (
        <button key={v.info.d} className={"dk-chip virt" + (volSel === v.info.d ? " on" : "")} onClick={() => onVol?.(v.info.d)} title="No physical drive behind this volume: Windows gives no drive-request data for it">
          <b>{v.info.d}</b>
          <span className="dk-chip-m">{v.info.label || "Virtual drive"} · virtual</span>
          <span className="dk-chip-s mono">
            <span className="read">↓{fmtRate(v.now.r)}</span>
            <span className="write">↑{fmtRate(v.now.w)}</span>
          </span>
          <span className="dk-chip-bar" title="How full">
            <i style={{ width: `${v.info.total ? ((v.info.total - v.info.free) / v.info.total) * 100 : 0}%` }} />
          </span>
        </button>
      ))}
    </nav>
  );
}

/** A drive letter that no physical disk backs (a RAM disk, a mounted image, a network drive): volume-level speed only. */
export interface Vol {
  info: DriveInfo;
  tickVersion: number;
  tickAt: number | null;
  now: { r: number; w: number };
  hist: { r: number[]; w: number[] };
  total: { r: number; w: number };
}

export type VolHistMap = Map<string, { r: number[]; w: number[]; tr: number; tw: number }>;

export function useVolumes(
  disks: DiskFrame[],
  subscribeTicks: (cb: (t: [number, DriveTick[]][]) => void) => () => void,
  initialHist?: VolHistMap,
): Vol[] {
  const [drives, setDrives] = useState<DriveInfo[]>([]);
  const store = useRef<VolHistMap>(new Map());
  const seeded = useRef(false);
  if (!seeded.current && initialHist) {
    seeded.current = true;
    for (const [k, v] of initialHist) {
      store.current.set(k, { r: [...v.r], w: [...v.w], tr: v.tr, tw: v.tw });
    }
  }
  const [tick, setTick] = useState<{ version: number; at: number | null }>({ version: 0, at: null });
  useEffect(() => {
    let live = true;
    const load = () => api.drives().then((d) => live && setDrives(d)).catch(() => {});
    load();
    const id = setInterval(load, 5000);
    return () => {
      live = false;
      clearInterval(id);
    };
  }, []);
  useEffect(
    () =>
      subscribeTicks((ticks) => {
        for (const [, per] of ticks) {
          const seen = new Set<string>();
          for (const t of per) {
            const k = normDrive(t.d);
            seen.add(k);
            const e = store.current.get(k) ?? { r: [], w: [], tr: 0, tw: 0 };
            e.r.push(t.r);
            e.w.push(t.w);
            e.tr += t.r;
            e.tw += t.w;
            if (e.r.length > 600) { e.r.shift(); e.w.shift(); }
            store.current.set(k, e);
          }
          for (const [k, e] of store.current) {
            if (!seen.has(k)) {
              e.r.push(0);
              e.w.push(0);
              if (e.r.length > 600) { e.r.shift(); e.w.shift(); }
            }
          }
        }
        const at = performance.now();
        setTick((x) => ({ version: x.version + 1, at }));
      }),
    [subscribeTicks],
  );
  const covered = new Set(disks.flatMap((d) => d.letters.map(normDrive)));
  return drives
    .filter((d) => !covered.has(normDrive(d.d)))
    .map((d) => {
      const e = store.current.get(normDrive(d.d)) ?? { r: [], w: [], tr: 0, tw: 0 };
      return { info: d, tickVersion: tick.version, tickAt: tick.at, now: { r: e.r[e.r.length - 1] ?? 0, w: e.w[e.w.length - 1] ?? 0 }, hist: { r: e.r, w: e.w }, total: { r: e.tr, w: e.tw } };
    });
}

/** One volume without drive-request data. `disk`: the physical drive behind it, when live drive data is off (no administrator rights). */
export function VolumeDetail({ v, disk, subscribeFeed }: { v: Vol; disk?: PhysicalDiskInfo; subscribeFeed?: (cb: (evs: FeedEv[]) => void) => () => void }) {
  const ageMs = useSeenAge(v.tickVersion, STALE_ACTIVITY_MS, v.tickAt);
  const read = cssVar("--read", "#22d3ee");
  const write = cssVar("--write", "#fbb024");
  const cap = driveCapacity(v.info);
  const usedPct = cap.usedPct;
  // A real drive with no traffic seen has no live data to show, so no zeros are drawn for it.
  const active = !disk || v.hist.r.length > 0;

  const [who, setWho] = useState<{ procs: [string, [number, number]][]; files: [string, [number, number]][] }>({ procs: [], files: [] });
  useEffect(() => {
    if (!subscribeFeed) return;
    const procs = new Map<string, [number, number]>();
    const files = new Map<string, [number, number]>();
    let lastTick = Date.now();
    const unsub = subscribeFeed((evs) => {
      for (const e of evs) {
        if (!onDrive(e.p, v.info.d)) continue;
        const p = procs.get(e.pr) ?? [0, 0];
        if (e.op === "read") p[0] += e.b;
        else if (e.op === "write") p[1] += e.b;
        procs.set(e.pr, p);
        const f = files.get(e.p) ?? [0, 0];
        if (e.op === "read") f[0] += e.b;
        else if (e.op === "write") f[1] += e.b;
        files.set(e.p, f);
      }
    });
    const id = setInterval(() => {
      const now = Date.now();
      const dt = Math.max(0.2, (now - lastTick) / 1000);
      lastTick = now;
      const topP = [...procs.entries()]
        .map(([k, [r, w]]): [string, [number, number]] => [k, [r / dt, w / dt]])
        .sort((a, b) => b[1][0] + b[1][1] - (a[1][0] + a[1][1]))
        .slice(0, 10);
      const topF = [...files.entries()]
        .map(([k, [r, w]]): [string, [number, number]] => [k, [r / dt, w / dt]])
        .sort((a, b) => b[1][0] + b[1][1] - (a[1][0] + a[1][1]))
        .slice(0, 10);
      setWho({ procs: topP, files: topF });
      procs.clear();
      files.clear();
    }, 1000);
    return () => {
      unsub();
      clearInterval(id);
    };
  }, [subscribeFeed, v.info.d]);

  // Pad short startup history to at least 30 samples so the chart renders full-width immediately.
  const minPts = 30;
  const padCount = Math.max(0, minPts - v.hist.r.length);
  const rSeries = padCount > 0 ? [...new Array(padCount).fill(0), ...v.hist.r] : v.hist.r;
  const wSeries = padCount > 0 ? [...new Array(padCount).fill(0), ...v.hist.w] : v.hist.w;
  const mins = Math.max(0.5, Math.round((rSeries.length / 60) * 10) / 10);

  return (
    <div className="dk-detail">
      <header className="dk-head">
        <div className="dk-title">
          <b>{v.info.d}</b>
          <span>{disk?.model || v.info.label || "Virtual drive"}</span>
          <span className="dk-tag">{disk ? disk.protocol || disk.bus || "?" : v.info.iface || "VIRTUAL"}</span>
          {(disk?.link || v.info.link) && <span className="dk-tag">{disk?.link || v.info.link}</span>}
          <span className="dim">{v.info.virtual_mount === null ? `${cap.usedText} used / ${cap.totalText} mount capacity; physical backing unknown` : v.info.virtual_mount ? "Backed by host drive (not additive)" : `${cap.usedText} used / ${cap.totalText} raw`}</span>
          {disk && <span className="dim">drive {disk.n}</span>}
          {disk?.serial && <span className="dim mono">{disk.serial}</span>}
          {disk?.driver && <span className="dim">{driverLine(disk.driver)}</span>}
        </div>
      </header>
      {disk ? <div className="dk-box dim vol-note">
        Live speed, latency, queue depth and request sizes need MapIO running as administrator. The Probe tab shows what can be read without it.
      </div> : <div className="dk-box dim vol-note">
        No physical drive sits behind {v.info.d} (a RAM drive, mounted image or network drive), so Windows sends no drive-request events for it. Latency, queue depth and request sizes are not available; speed below is what programs read and wrote on the drive.
      </div>}
      {active && <DriveMeters kind="virtual" input={volumeInput(v, ageMs)} />}
      <div className="dk-tiles vol-tiles">
        {active && <Tile k="Moved since MapIO started" a={fmtBytes(v.total.r)} b={fmtBytes(v.total.w)} cls={["read", "write"]} sub="read / written" />}
        <Tile k="Used" a={`${Math.round(usedPct)}%`} sub={`${cap.usedText} of ${cap.totalText}`} />
        <Tile k="Free" a={cap.freeText} />
      </div>
      {v.info.total > 0 && (
        <section className="dk-box">
          <div className="dk-sub">
            Capacity · {cap.usedText} used ({usedPct.toFixed(1)}%) · {cap.freeText} free
          </div>
          <div className="mem-bar" style={{ height: 12 }}>
            <i style={{ width: `${usedPct}%`, background: usedPct > 90 ? "var(--del)" : usedPct > 75 ? "var(--write)" : "var(--read)" }} />
          </div>
        </section>
      )}
      {disk && <DriveStackPanel target={String(disk.n)} model={disk.model} serial={disk.serial} />}
      {active && <><div className="dk-grid one">
        <section className="dk-box">
          <div className="cb-head"><div className="dk-sub">Speed on this drive · last {mins} min</div><ChartExport title={`${v.info.d} speed`} rows={() => lineSeriesRows({ stepS: 1, unitLabel: "B/s", filterLabel: `${v.info.d} · last ${mins} min`, series: [{ label: "Read", values: rSeries }, { label: "Write", values: wSeries }] })} /></div>
          <LineChart height={150} yfmt={fmtRate} series={[{ values: rSeries, color: read, label: "read" }, { values: wSeries, color: write, label: "write" }]} />
        </section>
      </div>
      <section className="dk-box"><div className="cb-head"><div className="dk-sub">Live activity · throughput vs read share · last 60 samples</div><ChartExport title={`${v.info.d} live activity`} rows={() => livePressureRows(v.hist.r.map((r, index) => ({ read: r, write: v.hist.w[index] ?? 0, pressure: r + (v.hist.w[index] ?? 0) > 0 ? (r / (r + (v.hist.w[index] ?? 0))) * 100 : null })), v.info.d, "Read share (%)")} /></div><LiveDrivePressure points={v.hist.r.map((r, index) => ({ read: r, write: v.hist.w[index] ?? 0 }))} /></section>
      <div className="dk-grid dk-grid-tops">
        <section className="dk-box">
          <div className="dk-sub">Programs hitting {v.info.d} right now</div>
          <table className="dk-tbl">
            <tbody>
              {who.procs.map(([name, [r, w]]) => (
                <tr key={name}>
                  <td className="t-name">{name}</td>
                  <td className="mono read">{r > 0 ? `↓${fmtRate(r)}` : ""}</td>
                  <td className="mono write">{w > 0 ? `↑${fmtRate(w)}` : ""}</td>
                </tr>
              ))}
              {!who.procs.length && (
                <tr>
                  <td colSpan={3} className="dim">nothing right now</td>
                </tr>
              )}
            </tbody>
          </table>
        </section>
        <section className="dk-box">
          <div className="dk-sub">Files being hit on {v.info.d} right now</div>
          <table className="dk-tbl">
            <tbody>
              {who.files.map(([p, [r, w]]) => (
                <tr key={p}>
                  <td className="t-name mono" title={p}>{p}</td>
                  <td className="mono read">{r > 0 ? `↓${fmtRate(r)}` : ""}</td>
                  <td className="mono write">{w > 0 ? `↑${fmtRate(w)}` : ""}</td>
                </tr>
              ))}
              {!who.files.length && (
                <tr>
                  <td colSpan={3} className="dim">nothing right now</td>
                </tr>
              )}
            </tbody>
          </table>
        </section>
      </div></>}
    </div>
  );
}

export function useDiskSel(disks: DiskFrame[]): [number, (n: number) => void] {
  const [sel, setSel] = useState<number>(() => {
    try {
      return Number(localStorage.getItem("mapio.disk") ?? "-1");
    } catch {
      return -1;
    }
  });
  const cur = disks.some((d) => d.n === sel) ? sel : (disks[0]?.n ?? -1);
  useEffect(() => {
    try {
      localStorage.setItem("mapio.disk", String(cur));
    } catch {
      /* storage unavailable */
    }
  }, [cur]);
  return [cur, setSel];
}

/** Disks with no drive letter cannot be picked in the drive strip, so they get a small row of their own. */
export function LetterlessDisks({ disks, sel, onSel }: { disks: DiskFrame[]; sel: number | null; onSel: (n: number) => void }) {
  const lone = disks.filter((d) => !d.letters.length);
  if (!lone.length) return null;
  return (
    <div className="dk-lone">
      {lone.map((d) => (
        <button key={d.n} className={"btn" + (sel === d.n ? " active" : "")} onClick={() => onSel(d.n)}>
          Drive {d.n} · {d.model}
        </button>
      ))}
    </div>
  );
}

export function AllDisksDetail({ disks, replay, onPick, ageMs }: { disks: DiskFrame[]; replay?: number | null; onPick?: (drive: string) => void; ageMs?: number }) {
  const tempUnit = useTempUnit();

  const totalRaw = disks.reduce((a, d) => a + d.size, 0);
  const rBps = disks.reduce((a, d) => a + d.now.r_bps, 0);
  const wBps = disks.reduce((a, d) => a + d.now.w_bps, 0);
  const rIops = disks.reduce((a, d) => a + d.now.r_iops, 0);
  const wIops = disks.reduce((a, d) => a + d.now.w_iops, 0);
  const totalIops = rIops + wIops;
  const qdAvg = disks.reduce((a, d) => a + d.now.qd_avg, 0);
  const qdPeak = disks.reduce((a, d) => a + d.now.qd_peak, 0);
  const qdNow = disks.reduce((a, d) => a + d.qd_now, 0);
  const splitIops = disks.reduce((a, d) => a + d.split_iops, 0);
  const rAvgLat = rIops > 0 ? disks.reduce((a, d) => a + d.now.r_avg * d.now.r_iops, 0) / rIops : 0;
  const wAvgLat = wIops > 0 ? disks.reduce((a, d) => a + d.now.w_avg * d.now.w_iops, 0) / wIops : 0;
  const blendLat = totalIops > 0 ? (rAvgLat * rIops + wAvgLat * wIops) / totalIops : 0;
  const avgSize = totalIops > 0 ? disks.reduce((a, d) => a + d.now.size_avg * (d.now.r_iops + d.now.w_iops), 0) / totalIops : 0;
  const seqPct = totalIops > 0 ? disks.reduce((a, d) => a + d.now.seq_pct * (d.now.r_iops + d.now.w_iops), 0) / totalIops : 0;
  const busiest = disks.reduce<DiskFrame | null>((best, d) => (!best || d.now.r_bps + d.now.w_bps > best.now.r_bps + best.now.w_bps ? d : best), null);

  const maxLen = Math.max(0, ...disks.map((d) => d.hist.length));
  const hCombined: DiskSec[] = Array.from({ length: maxLen }, (_, t) => ({
    t,
    r_iops: 0,
    w_iops: 0,
    r_bps: 0,
    w_bps: 0,
    qd_avg: 0,
    qd_peak: 0,
    r_p50: 0,
    r_p99: 0,
    w_p50: 0,
    w_p99: 0,
    r_avg: 0,
    w_avg: 0,
    size_avg: 0,
    seq_pct: 0,
    busy: 0,
  }));
  const hSeqWeighted = new Array<number>(maxLen).fill(0);
  const hSizeWeighted = new Array<number>(maxLen).fill(0);
  const hRAvgWeighted = new Array<number>(maxLen).fill(0);
  const hWAvgWeighted = new Array<number>(maxLen).fill(0);
  const hRP50Weighted = new Array<number>(maxLen).fill(0);
  const hWP50Weighted = new Array<number>(maxLen).fill(0);

  for (const d of disks) {
    const off = maxLen - d.hist.length;
    for (let i = 0; i < d.hist.length; i++) {
      const s = d.hist[i];
      const idx = off + i;
      const c = hCombined[idx];
      const ops = s.r_iops + s.w_iops;
      c.r_bps += s.r_bps;
      c.w_bps += s.w_bps;
      c.r_iops += s.r_iops;
      c.w_iops += s.w_iops;
      c.qd_avg += s.qd_avg;
      c.qd_peak += s.qd_peak;
      c.busy = Math.max(c.busy, s.busy);
      if (s.r_iops > 0) c.r_p99 = Math.max(c.r_p99, s.r_p99);
      if (s.w_iops > 0) c.w_p99 = Math.max(c.w_p99, s.w_p99);
      hRAvgWeighted[idx] += s.r_avg * s.r_iops;
      hWAvgWeighted[idx] += s.w_avg * s.w_iops;
      hRP50Weighted[idx] += s.r_p50 * s.r_iops;
      hWP50Weighted[idx] += s.w_p50 * s.w_iops;
      hSeqWeighted[idx] += s.seq_pct * ops;
      hSizeWeighted[idx] += s.size_avg * ops;
    }
  }
  for (let i = 0; i < maxLen; i++) {
    const c = hCombined[i];
    const ops = c.r_iops + c.w_iops;
    if (c.r_iops > 0) {
      c.r_avg = hRAvgWeighted[i] / c.r_iops;
      c.r_p50 = hRP50Weighted[i] / c.r_iops;
    }
    if (c.w_iops > 0) {
      c.w_avg = hWAvgWeighted[i] / c.w_iops;
      c.w_p50 = hWP50Weighted[i] / c.w_iops;
    }
    if (ops > 0) {
      c.seq_pct = hSeqWeighted[i] / ops;
      c.size_avg = hSizeWeighted[i] / ops;
    }
  }
  const perDriveSeries = buildPerDriveSeries(disks, maxLen);
  const latR = sumBuckets(disks.map((d) => d.lat_r));
  const latW = sumBuckets(disks.map((d) => d.lat_w));
  const sizesAll = sumBuckets(disks.map((d) => d.sizes));

  const procAgg = new Map<string, [number, number]>();
  const fileAgg = new Map<string, [number, number]>();
  for (const d of disks) {
    for (const [n, r, w] of d.top_procs) {
      const c = procAgg.get(n) ?? [0, 0];
      c[0] += r;
      c[1] += w;
      procAgg.set(n, c);
    }
    for (const [p, r, w] of d.top_files) {
      const c = fileAgg.get(p) ?? [0, 0];
      c[0] += r;
      c[1] += w;
      fileAgg.set(p, c);
    }
  }
  const topProcs = [...procAgg.entries()].sort((a, b) => b[1][0] + b[1][1] - (a[1][0] + a[1][1])).slice(0, 10);
  const topFiles = [...fileAgg.entries()].sort((a, b) => b[1][0] + b[1][1] - (a[1][0] + a[1][1])).slice(0, 10);

  return (
    <div className="dk-detail">
      <header className="dk-head">
        <div className="dk-title">
          <b>All Drives</b>
          <span className="dk-tag">{disks.length} physical drives</span>
          <span className="dim">
            {fmtBytes(totalRaw)} total raw ({fmtBinBytes(totalRaw)})
          </span>
          {replay != null && <span className="badge warn">replay · {new Date(replay).toLocaleTimeString()}</span>}
        </div>
        <div style={{ display: "flex", gap: "var(--sp-2)", marginLeft: "auto", alignItems: "center" }}>
          <TempUnitToggle unit={tempUnit} />
          <button
            className="btn"
            title="Export combined 2-minute telemetry to CSV"
            disabled={!maxLen}
            onClick={() =>
              downloadCsv(
                "mapio-all-drives-telemetry",
                ["offset_s", "read_bps", "write_bps", "read_iops", "write_iops", "qd_avg", "qd_peak", "read_avg_us", "write_avg_us", "read_p99_us", "write_p99_us", "busy_pct"],
                hCombined.map((c, i) => [
                  i - (maxLen - 1),
                  Math.round(c.r_bps),
                  Math.round(c.w_bps),
                  Math.round(c.r_iops),
                  Math.round(c.w_iops),
                  c.qd_avg.toFixed(2),
                  c.qd_peak.toFixed(2),
                  c.r_avg.toFixed(1),
                  c.w_avg.toFixed(1),
                  c.r_p99.toFixed(1),
                  c.w_p99.toFixed(1),
                  c.busy.toFixed(1),
                ]),
              )
            }
          >
            Export CSV
          </button>
        </div>
      </header>

      <DriveMeters kind="aggregate" input={aggregateInput(disks, ageMs)} />

      <div className="dk-top">
        <div className="dk-gauge-box">
          <QdGauge now={qdNow} avg={qdAvg} peak={qdPeak} hist={hCombined} />
          <div className="dk-qd-legend">
            <span><i className="qd-avg-k" />avg {fmtQdAvg(qdAvg)}</span>
            <span><i className="qd-peak-k" />peak {Math.round(qdPeak)}</span>
          </div>
        </div>
        <div className="dk-tiles dk-tiles-3">
          <Tile k="Total read / write" a={fmtRate(rBps)} b={fmtRate(wBps)} cls={["read", "write"]} sub={`combined ${fmtRate(rBps + wBps)}`} />
          <Tile k="Total IOPS R / W" a={fmtNum(rIops)} b={fmtNum(wIops)} cls={["read", "write"]} sub={`total ${fmtNum(totalIops)}/s`} />
          <Tile k="Blended latency R / W" a={fmtUs(rAvgLat)} b={fmtUs(wAvgLat)} cls={["read", "write"]} sub={`overall ${fmtUs(blendLat)}`} />
          <Tile k="Avg request size" a={avgSize ? fmtBytes(avgSize) : "–"} sub={`${Math.round(seqPct)}% sequential`} />
          <Tile k="Split I/O" a={`${splitIops.toFixed(1)}/s`} sub="across all drives" />
          <Tile
            k="Busiest drive"
            a={busiest ? busiest.letters.join(" ") || `Drive ${busiest.n}` : "–"}
            sub={busiest ? `${fmtRate(busiest.now.r_bps + busiest.now.w_bps)} · ${busiest.link || busiest.bus}` : ""}
          />
        </div>
      </div>

      <section className="dk-box bn-tablebox">
        <div className="dk-sub">All physical drives · click any drive to inspect in detail</div>
        <table className="bn-table">
          <thead>
            <tr>
              <th className="l">Drive</th>
              <th className="l">Model</th>
              <th className="l">Link</th>
              <th className="l">Driver</th>
              <th>Read</th>
              <th>Write</th>
              <th>IOPS</th>
              <th>QD</th>
              <th>Latency</th>
              <th>Busy</th>
              <th>Temp</th>
            </tr>
          </thead>
          <tbody>
            {disks.map((d) => {
              const ops = d.now.r_iops + d.now.w_iops;
              const lat = ops > 0 ? (d.now.r_avg * d.now.r_iops + d.now.w_avg * d.now.w_iops) / ops : 0;
              const letter = d.letters[0];
              return (
                <tr tabIndex={0} onKeyDown={activateRowOnKey} key={d.n} className="br-tr" onClick={() => letter && onPick?.(letter)}>
                  <td className="l"><b>{d.letters.join(" ") || `Drive ${d.n}`}</b></td>
                  <td className="l">{d.model}</td>
                  <td className="l mono">{d.link || d.bus}</td>
                  <td className="l">{driverShort(d.driver)}</td>
                  <td className="mono read">{fmtRate(d.now.r_bps)}</td>
                  <td className="mono write">{fmtRate(d.now.w_bps)}</td>
                  <td className="mono">{fmtNum(ops)}</td>
                  <td className="mono" title={`peak ${Math.round(d.now.qd_peak)} · avg ${fmtQdAvg(d.now.qd_avg)}`}>{Math.round(d.now.qd_peak)}</td>
                  <td className="mono">{fmtUs(lat)}</td>
                  <td className="mono">{Math.round(d.busy)}%</td>
                  <td className="mono">{d.health?.temp_c ? fmtTemp(d.health.temp_c, tempUnit) : "–"}</td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </section>

      <section className="dk-box"><div className="cb-head"><div className="dk-sub">Live I/O pressure · throughput vs queue depth · last 60 samples</div><ChartExport title="All drives live IO pressure" rows={() => livePressureRows(hCombined.map((c) => ({ read: c.r_bps, write: c.w_bps, pressure: c.qd_avg })), "All drives")} /></div><LiveDrivePressure points={hCombined.map((c) => ({ read: c.r_bps, write: c.w_bps, pressure: c.qd_avg }))} /></section>
      <DriveLiveCharts hist={hCombined} latR={latR} latW={latW} sizes={sizesAll} perDriveSeries={perDriveSeries} scopeLabel="All drives · last 2 min" traceLine={traceNote(Math.max(0, ...disks.map((x) => x.hist_lost ?? 0)), Math.max(0, ...disks.map((x) => x.hist_unmatched ?? 0)))} />

      <div className="dk-grid dk-grid-tops">
        <section className="dk-box">
          <div className="dk-sub">Programs hitting drives right now</div>
          <table className="dk-tbl">
            <tbody>
              {topProcs.map(([name, [r, w]]) => (
                <tr key={name}>
                  <td className="t-name">{name}</td>
                  <td className="mono read">{r > 0 ? `↓${fmtRate(r)}` : ""}</td>
                  <td className="mono write">{w > 0 ? `↑${fmtRate(w)}` : ""}</td>
                </tr>
              ))}
              {!topProcs.length && (
                <tr>
                  <td colSpan={3} className="dim">nothing right now</td>
                </tr>
              )}
            </tbody>
          </table>
        </section>
        <section className="dk-box">
          <div className="dk-sub">Files being hit right now</div>
          <table className="dk-tbl">
            <tbody>
              {topFiles.map(([p, [r, w]]) => (
                <tr key={p}>
                  <td className="t-name mono" title={p}>{p}</td>
                  <td className="mono read">{r > 0 ? `↓${fmtRate(r)}` : ""}</td>
                  <td className="mono write">{w > 0 ? `↑${fmtRate(w)}` : ""}</td>
                </tr>
              ))}
              {!topFiles.length && (
                <tr>
                  <td colSpan={3} className="dim">nothing right now</td>
                </tr>
              )}
            </tbody>
          </table>
        </section>
      </div>
    </div>
  );
}

/**
 * Linux with no disk frames: the whole disks from /sys/block, one row each. Selecting a row probes that disk by its
 * /dev path (no volume needed).
 */
export function BlockDiskList({ blocks }: { blocks: BlockDisk[] }) {
  const [sel, setSel] = useState<string | null>(blocks[0]?.dev ?? null);
  const cur = blocks.find((b) => b.dev === sel) ?? blocks[0];
  return (
    <div className="dk-view solo" role="region" aria-label="Drives">
      <div className="dk-main">
        <section className="dk-box bn-tablebox">
          <div className="dk-sub">Disks · click a disk to probe it</div>
          <table className="bn-table">
            <thead>
              <tr>
                <th className="l">Disk</th>
                <th className="l">Model</th>
                <th className="l">Driver</th>
                <th>Size</th>
              </tr>
            </thead>
            <tbody>
              {blocks.map((b) => (
                <tr tabIndex={0} onKeyDown={activateRowOnKey} key={b.dev} className="br-tr" aria-selected={cur?.dev === b.dev} onClick={() => setSel(b.dev)}>
                  <td className="l mono"><b>{b.dev}</b></td>
                  <td className="l">{b.model || NOT_RECORDED}</td>
                  <td className="l">{driverShort(b.driver)}</td>
                  <td className="mono">{b.size > 0 ? fmtBytes(b.size) : NOT_RECORDED}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </section>
        {cur && <DriveStackPanel target={cur.dev} model={cur.model} serial={cur.serial ?? ""} />}
        {cur && bareBlockProbes([], [cur]).map((p) => <DriveProbe key={p.disk} target={p.target} disk={p.disk} />)}
      </div>
    </div>
  );
}
