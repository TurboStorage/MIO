import {slices, sliceRows} from "../meterSlices";
import { useEffect, useMemo, useReducer, useState } from "react";
import BenchRunner from "./BenchRunner";
import TrimEffectPanel from "./TrimEffectPanel";
import { ChartBox } from "./ChartBox";
import DriveProfilePanel from "./DriveProfilePanel";
import LiveCharts from "./charts/live/LiveCharts";
import type { DiskFrame, DriveInfo } from "../types";
import { fmtBytes, fmtRate } from "../format";
import { LineChart, ScatterChart, cssVar, type Dot } from "./AxisChart";
import { fmtNum, fmtSize, fmtUs } from "./disks/units";
import { useVolumes } from "./disks/shared";
import { diskKey, pickTarget } from "../diskTarget";
import { rawDiskNumber } from "../hostOs";
import type { DriveTick } from "../types";
import { WORKLOADS, benchFor, pctl, resetBench, subscribeBench, type Sample } from "../bench";
import { SCATTER_LABEL, SCATTER_MIN_POINTS, SCATTER_PAIRS, scatterPair, type ScatterSignal } from "../readings";
import { ChartExport } from "./ChartExport";

/**
 * Benchmark: what each disk has really done since MapIO started, sorted by the kind of work it was doing.
 * Not a synthetic test: these are the best and typical numbers your own programs pulled from the disk,
 * with every second plotted on labelled axes.
 */

const max = (v: number[]) => v.reduce((a, b) => Math.max(a, b), 0);
const med = (v: number[]) => pctl(v.filter((x) => x > 0), 50);

const qdFmt = (v: number) => v.toFixed(v < 10 ? 1 : 0);
const SCATTER_FMT: Record<ScatterSignal, (v: number) => string> = { queue: qdFmt, latency: fmtUs, busy: (v) => `${Math.round(v)}%`, iops: fmtNum };

function fmtDur(s: number): string {
  if (s < 90) return `${Math.round(s)} s`;
  if (s < 5400) return `${Math.round(s / 60)} min`;
  return `${(s / 3600).toFixed(1)} h`;
}

function BenchDetail({ d }: { d: DiskFrame }) {
  const e = benchFor(d.n);
  const rows = e?.rows ?? [];
  const read = cssVar("--read", "#22d3ee");
  const write = cssVar("--write", "#fbb024");
  const accent = cssVar("--accent", "#7dd3fc");
  const dim = cssVar("--muted", "#94a3b8");

  const table = useMemo(() => {
    const groups = [...WORKLOADS.map((w) => ({ id: w.id as string, label: w.label, rule: w.rule, rows: rows.filter((r) => r.w === w.id) })), { id: "all", label: "All activity", rule: "every second with I/O", rows }];
    return groups.map((g) => {
      const r = g.rows;
      const n = r.length;
      const aggregate = (f: (s: Sample) => number) => r.map(f);
      return {
        ...g,
        n,
        bestR: max(aggregate((s) => s.r_bps)),
        bestW: max(aggregate((s) => s.w_bps)),
        medR: med(aggregate((s) => s.r_bps)),
        medW: med(aggregate((s) => s.w_bps)),
        iopsR: max(aggregate((s) => s.r_iops)),
        iopsW: max(aggregate((s) => s.w_iops)),
        latR: med(aggregate((s) => s.r_p50)),
        latW: med(aggregate((s) => s.w_p50)),
        p99R: max(aggregate((s) => s.r_p99)),
        p99W: max(aggregate((s) => s.w_p99)),
        qdAvg: n ? aggregate((s) => s.qd_avg).reduce((a, b) => a + b, 0) / n : 0,
        qdPeak: max(aggregate((s) => s.qd_peak)),
        size: n ? aggregate((s) => s.size_avg).reduce((a, b) => a + b, 0) / n : 0,
        moved: r.reduce((a, s) => a + s.r_bps + s.w_bps, 0),
      };
    });
  }, [rows]);

  const { thr, thw, ior, iow, lat, latw, qda, qdp } = useMemo(
    () => ({
      thr: slices(rows, (s) => s.r_bps),
      thw: slices(rows, (s) => s.w_bps),
      ior: slices(rows, (s) => s.r_iops),
      iow: slices(rows, (s) => s.w_iops),
      lat: slices(rows, (s) => s.r_iops > 0 ? s.r_p99 : NaN),
      latw: slices(rows, (s) => s.w_iops > 0 ? s.w_p99 : NaN),
      qda: slices(rows, (s) => s.qd_avg,"mean"),
      qdp: slices(rows, (s) => s.qd_peak),
    }),
    [rows],
  );

  const wcol = (w: string) => (w === "seq" ? accent : w === "rnd" ? write : dim);
  const sizeDots: Dot[] = useMemo(
    () =>
      rows.flatMap((s) => [
        ...(s.r_bps > 0 ? [{ x: s.size_avg, y: s.r_bps, color: read, label: "read" }] : []),
        ...(s.w_bps > 0 ? [{ x: s.size_avg, y: s.w_bps, color: write, label: "write" }] : []),
      ]),
    [rows, read, write],
  );
  // One scatter per pair in SCATTER_PAIRS (each pair once, never transposed). Seconds whose readings are unavailable or
  // invalid are left out and counted per chart; a pair the samples do not support shows its reason in its own box.
  const scatters = useMemo(
    () =>
      SCATTER_PAIRS.map(({ y, x }) => {
        const data = scatterPair(rows, y, x);
        const ok = data.points.length >= SCATTER_MIN_POINTS;
        const why = `${SCATTER_LABEL[y]} vs ${SCATTER_LABEL[x]} needs at least ${SCATTER_MIN_POINTS} seconds with both readings valid; this drive has ${data.points.length}`;
        return { y, x, data: ok ? data : null, why };
      }),
    [rows],
  );
  const spanS = rows.length ? rows[rows.length - 1].t - rows[0].t + 1 : 0;

  return (
    <div className="dk-detail">
      <header className="dk-head">
        <div className="dk-title">
          <b>{d.letters.length ? d.letters.join(" ") : `Drive ${d.n}`}</b>
          <span>{d.model}</span>
          <span className="dk-tag">{d.bus || "?"}</span>
          {d.size > 0 && <span className="dim">{fmtBytes(d.size)}</span>}
        </div>
        <div className="bn-meta">
          <span className="dim">
            {rows.length} active seconds recorded over {fmtDur(spanS)} · {fmtBytes(table[3].moved)} moved
          </span>
          <button className="btn" onClick={resetBench} title="Forget everything recorded so far">
            Reset
          </button>
        </div>
      </header>

      <div className="dk-box bn-tablebox">
        <div className="cb-head"><div className="dk-sub">Results by kind of work · best = highest single second, typical = median of active seconds</div><ChartExport
          title="Results by kind of work"
          rows={() => ({
            headers: [
              "Workload",
              "Rule",
              "Seconds",
              "Best read (B/s)",
              "Best write (B/s)",
              "Typical read (B/s)",
              "Typical write (B/s)",
              "Peak read IOPS",
              "Peak write IOPS",
              "Median read p50 (µs)",
              "Median write p50 (µs)",
              "Max read p99 (µs)",
              "Max write p99 (µs)",
              "Avg queue depth",
              "Peak queue depth",
              "Avg size (B)",
              "Moved (B)",
            ],
            rows: table.map((row) => [
              row.label,
              row.rule,
              row.n,
              row.bestR,
              row.bestW,
              row.medR,
              row.medW,
              row.iopsR,
              row.iopsW,
              row.latR,
              row.latW,
              row.p99R,
              row.p99W,
              row.qdAvg,
              row.qdPeak,
              row.size,
              row.moved,
            ]),
          })}
        /></div>
        <table className="bn-table">
          <thead>
            <tr>
              <th className="l">Workload</th>
              <th>seconds</th>
              <th className="read">best read</th>
              <th className="write">best write</th>
              <th className="read">typ. read</th>
              <th className="write">typ. write</th>
              <th className="read">peak r IOPS</th>
              <th className="write">peak w IOPS</th>
              <th className="read">p50 read</th>
              <th className="write">p50 write</th>
              <th>worst p99</th>
              <th>queue avg / peak</th>
              <th>avg size</th>
            </tr>
          </thead>
          <tbody>
            {table.map((g) => (
              <tr key={g.id} className={g.id === "all" ? "tot" : ""} title={g.rule}>
                <td className="l">
                  <b>{g.label}</b>
                  <small>{g.rule}</small>
                </td>
                <td className="mono">{g.n}</td>
                <td className="mono read">{g.n ? fmtRate(g.bestR) : "–"}</td>
                <td className="mono write">{g.n ? fmtRate(g.bestW) : "–"}</td>
                <td className="mono read">{g.medR ? fmtRate(g.medR) : "–"}</td>
                <td className="mono write">{g.medW ? fmtRate(g.medW) : "–"}</td>
                <td className="mono read">{g.iopsR ? fmtNum(g.iopsR) : "–"}</td>
                <td className="mono write">{g.iopsW ? fmtNum(g.iopsW) : "–"}</td>
                <td className="mono read">{fmtUs(g.latR)}</td>
                <td className="mono write">{fmtUs(g.latW)}</td>
                <td className="mono">{g.n ? fmtUs(Math.max(g.p99R, g.p99W)) : "–"}</td>
                <td className="mono">{g.n ? `${g.qdAvg.toFixed(1)} / ${g.qdPeak}` : "–"}</td>
                <td className="mono">{g.n ? fmtSize(g.size) : "–"}</td>
              </tr>
            ))}
          </tbody>
        </table>
        {rows.length === 0 && <div className="dim bn-note">Nothing recorded yet. Use the drive (copy a big file, open a game) and the rows fill in.</div>}
      </div>

      <p className="small dim">Charts use retained active seconds. Gaps have no readings. Export a chart to inspect its samples.</p>
      <div className="dk-grid">
        <div className="dk-live3d" aria-label="Live drive charts">
          <LiveCharts n={d.n} />
        </div>
        <ChartBox title="Throughput · peak per slice" rows={() => sliceRows(thr, thw, "Peak read (B/s)", "Peak write (B/s)")}>
          <LineChart height={130} stepS={thr.step} yfmt={fmtRate} series={[{ values: thr.v, color: read, label: "read" }, { values: thw.v, color: write, label: "write" }]} />
        </ChartBox>
        <ChartBox title="IOPS · peak per slice" rows={() => sliceRows(ior, iow, "Peak read IOPS", "Peak write IOPS")}>
          <LineChart height={130} stepS={ior.step} yfmt={fmtNum} series={[{ values: ior.v, color: read, label: "read" }, { values: iow.v, color: write, label: "write" }]} />
        </ChartBox>
        <ChartBox title="Latency · highest one-second p99 per slice" rows={() => sliceRows(lat, latw, "Read p99 (µs)", "Write p99 (µs)")}>
          <LineChart height={130} stepS={lat.step} yfmt={(v) => (v <= 0 ? "0" : fmtUs(v))} series={[{ values: lat.v, color: read, label: "read p99" }, { values: latw.v, color: write, label: "write p99" }]} />
        </ChartBox>
        <ChartBox title="Speed vs request size · each dot is one second" rows={() => ({headers:["Direction","Request bytes","Bytes/s"],rows:sizeDots.map(d=>[d.label,d.x,d.y])})}>
          <ScatterChart height={150} dots={sizeDots} xlog xfmt={fmtSize} yfmt={fmtRate} xTitle="average request size" yTitle="speed" />
        </ChartBox>
        <ChartBox title="Queue depth since start of window · active mean and peak" rows={() => sliceRows(qda, qdp, "Mean queue depth", "Peak queue depth")}>
          <LineChart height={130} stepS={qda.step} yfmt={qdFmt} series={[{ values: qda.v, color: accent, label: "average queue depth" }, { values: qdp.v, color: accent, label: "peak queue depth", dashed: true }]} />
          <div className="dim small">A gap is a second with no valid queue-depth reading; it is not drawn as zero.</div>
        </ChartBox>
        {scatters.map(({ y, x, data, why }) => {
          if (!data) {
            return (
              <section className="dk-box" key={`${y}-${x}`} aria-label={`${SCATTER_LABEL[y]} vs ${SCATTER_LABEL[x]} plot (not available)`}>
                <div className="dk-sub">{SCATTER_LABEL[y]} vs {SCATTER_LABEL[x]} · not available for this drive</div>
                <div className="dim" role="status">{why}</div>
              </section>
            );
          }
          const dots: Dot[] = data.points.map((p) => ({ x: p.x, y: p.y, color: wcol(rows[p.i].w), label: rows[p.i].w }));
          return (
            <ChartBox rows={() => ({headers:["Workload",SCATTER_LABEL[data.x],SCATTER_LABEL[data.y]],rows:dots.map(d=>[d.label,d.x,d.y])})} key={`${y}-${x}`} title={`${SCATTER_LABEL[data.y]} vs ${SCATTER_LABEL[data.x]} · each dot is one second`} ariaLabel={`${SCATTER_LABEL[data.y]} vs ${SCATTER_LABEL[data.x]} scatter`}>
              <ScatterChart height={150} dots={dots} xlog={data.x === "iops" && data.y === "latency"} ylog={data.y === "latency"} xfmt={SCATTER_FMT[data.x]} yfmt={SCATTER_FMT[data.y]} xTitle={SCATTER_LABEL[data.x]} yTitle={SCATTER_LABEL[data.y]} />
              {data.excluded > 0 && <div className="dim">{data.excluded} {data.excluded === 1 ? "second" : "seconds"} excluded (a reading was unavailable or invalid)</div>}
              <div className="bn-key">
                <span style={{ color: accent }}>● sequential</span>
                <span style={{ color: write }}>● random small</span>
                <span style={{ color: dim }}>● mixed</span>
              </div>
            </ChartBox>
          );
        })}
      </div>
    </div>
  );
}

export default function BenchView({
  disks,
  drive,
  drives,
  subscribeTicks,
}: {
  disks: DiskFrame[];
  /** The target picked in the drive strip in this session (null = none picked yet). */
  drive: string | null;
  drives: DriveInfo[];
  subscribeTicks: (cb: (t: [number, DriveTick[]][]) => void) => () => void;
}) {
  const [, bump] = useReducer((x: number) => x + 1, 0);
  useEffect(() => subscribeBench(bump), []);
  const vols = useVolumes(disks, subscribeTicks);
  const [mode, setMode] = useState<"run" | "seen" | "profile">(() => {
    try {
      return (["seen", "profile"] as const).find((m) => m === localStorage.getItem("mapio.benchmode")) ?? "run";
    } catch {
      return "run";
    }
  });
  // Mounted on its first visit and then only hidden: unmounting it lost Stop and the result of a running profile.
  const [profileSeen, setProfileSeen] = useState(mode === "profile");
  const pick = (m: "run" | "seen" | "profile") => {
    setMode(m);
    if (m === "profile") setProfileSeen(true);
    try {
      localStorage.setItem("mapio.benchmode", m);
    } catch {
      /* storage unavailable */
    }
  };
  useEffect(() => {
    const showRunner = () => { setMode("run"); try { localStorage.setItem("mapio.benchmode", "run"); } catch { /* unavailable */ } };
    const showProfile = () => pick("profile");
    window.addEventListener("mapio-bench-run", showRunner);
    window.addEventListener("mapio-bench-profile", showProfile);
    return () => {
      window.removeEventListener("mapio-bench-run", showRunner);
      window.removeEventListener("mapio-bench-profile", showProfile);
    };
  }, []);
  const tabs = (
    <div className="seg bn-mode" role="group" aria-label="Benchmark mode">
      <button className={mode === "run" ? "on" : ""} onClick={() => pick("run")}>
        Run a test
      </button>
      <button className={mode === "seen" ? "on" : ""} onClick={() => pick("seen")}>
        Seen this session
      </button>
    </div>
  );
  const t = pickTarget(disks, vols, drive);
  const d = t.disk;
  const rawDrive = !!drive?.startsWith("DISK:");
  const rawNumber = d ? rawDiskNumber(d) : null;
  const rawDisk = d && rawNumber != null && drive === diskKey(d.n) && d.letters.length === 0 ? { disk_number: rawNumber, model: d.model, serial: d.serial, bytes: d.size } : undefined;
  return (
    <div className="dk-view solo" role="region" aria-label="Benchmark">
      <div className="dk-main">
        {tabs}
        <div style={{ display: mode === "run" ? undefined : "none" }}>
          <BenchRunner target={rawDrive ? null : drive} drives={drives} rawDisk={rawDisk} />
          <details style={{ marginTop: "var(--sp-3)" }}>
            <summary>Opt-in: TRIM-effect check (not part of any run)</summary>
            <TrimEffectPanel />
          </details>
        </div>
        {profileSeen && (
          <div style={{ display: mode === "profile" ? undefined : "none" }}>
            {rawDrive && !rawDisk ? <div className="dk-empty static">Drive profiles need a mounted volume. This selected disk has no drive letter.</div> : <DriveProfilePanel target={rawDrive ? "" : drive ?? ""} disk={rawDisk} active={mode === "profile"} />}
          </div>
        )}
        {mode === "seen" &&
          (!disks.length ? (
            <div className="dk-empty static">
              <p>Waiting for drive activity…</p>
              <p className="dim">Drive-level data needs MapIO running as administrator.</p>
            </div>
          ) : (
            <>
              {d ? (
                <BenchDetail key={d.n} d={d} />
              ) : (
                <div className="dk-box dim">{t.vol ? `${t.vol.info.d} is a virtual drive: nothing was recorded for it here. Use Run a test to measure it.` : "Nothing recorded yet."}</div>
              )}
            </>
          ))}
      </div>
    </div>
  );
}
