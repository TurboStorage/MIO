// Drive extras: what the run recorded about the drive itself that no other view shows (DATA-CAPTURE-AUDIT groups
// Telemetry, Series files and Drive profile). For a benchmark run: the drive's own read/write command rates, the
// Critical Warning timeline, the WCTT/CCTT minutes and the log 02h first/last diff, per row. For a drive profile: the
// per-second error/integrity timeline, the tier table with means, fill summaries, the first-step comparison, cleanup,
// health before/after, the settings and the drive state.
// Pure builders live in ../../charts/driveExtras.ts (tested on real files in scripts/checks/charts-drive-extras.test.mjs).
import { useEffect, useMemo, useState } from "react";
import { api } from "../../api";
import type { SeriesResponse } from "../../charts/contracts";
import {
  cleanupCard,
  cmdRates,
  configCard,
  critTimeline,
  dpErrorLanes,
  driveStateRows,
  fillCard,
  firstSteps,
  healthHexDiff,
  healthRows,
  smartExtras,
  type SmartLine,
  thermalMinutes,
  tierRows,
  type CardLine,
} from "../../charts/driveExtras";
import type { DpResult } from "../../driveProfile";
import type { BenchResult } from "../../types";
import SeriesChart from "./SeriesChart";
import "./perSecond.css";
import "./driveExtras.css";
import { ChartExport } from "../ChartExport";

const C_READ = "#22d3ee", C_WRITE = "#fbb024", C_WARN = "#e11d48", C_CRIT = "#ff895b";

export default function DriveExtrasViews(props: { run?: { runId: number; results: BenchResult[] } | null; profile?: DpResult | null }) {
  return (
    <div className="dx-views">
      {props.run && <TelemetryExtras runId={props.run.runId} results={props.run.results} />}
      {props.profile && <ProfileExtras r={props.profile} />}
      {!props.run && !props.profile && <div className="ps-note">Nothing to show: no run and no drive profile.</div>}
    </div>
  );
}

// ---------------------------------------------------------------------------------------------------------------
// Benchmark run: telemetry extras

function TelemetryExtras({ runId, results }: { runId: number; results: BenchResult[] }) {
  const rows = results.map((r, i) => ({ r, i })).filter(({ r }) => r.telemetry);
  const [pick, setPick] = useState(rows[0]?.i ?? -1);
  const row = results[pick];
  const tel = row?.telemetry;
  const [resp, setResp] = useState<SeriesResponse | null>(null);
  const [err, setErr] = useState<string | null>(null);
  useEffect(() => {
    setResp(null);
    setErr(null);
    if (!tel?.file) return;
    let live = true;
    api.benchSeries({ runId, file: tel.file, maxPoints: 2000 }).then((r) => live && setResp(r)).catch((e) => live && setErr(String(e)));
    return () => { live = false; };
  }, [runId, tel?.file]);
  if (!rows.length) return <div className="ps-note">No row of this run recorded drive telemetry.</div>;
  const diff = healthHexDiff(tel?.health_first_hex, tel?.health_last_hex);
  return (
    <section className="dx-section">
      <h4>Drive telemetry extras</h4>
      <div className="ps-bar">
        <select value={pick} onChange={(e) => setPick(Number(e.target.value))} aria-label="Row">
          {rows.map(({ r, i }) => <option key={i} value={i}>{r.name}</option>)}
        </select>
        {tel && <span className="ps-note">{tel.status}{tel.file ? ` · ${tel.file}` : ""}</span>}
      </div>
      {!tel?.file && <div className="ps-note">This row saved no telemetry series file{tel?.file_error ? `: ${tel.file_error}` : ""}; the charts need it.</div>}
      {err && <div className="ps-warn">Could not read the telemetry series: {err}</div>}
      {resp && <TelemetryCharts resp={resp} />}
      {resp && <SmartCharts resp={resp} />}
      <HexDiffTable diff={diff} />
    </section>
  );
}

function TelemetryCharts({ resp }: { resp: SeriesResponse }) {
  const rates = useMemo(() => cmdRates(resp), [resp]);
  const crit = useMemo(() => critTimeline(resp), [resp]);
  const th = useMemo(() => thermalMinutes(resp), [resp]);
  const range: [number, number] = resp.t_s.length ? [resp.t_s[0], resp.t_s[resp.t_s.length - 1]] : [0, 1];
  const hasRates = [...rates.read_per_s, ...rates.write_per_s].some((v) => v !== null);
  const hasTh = [...th.wctt, ...th.cctt].some((v) => v !== null);
  const fmtN = (v: number | null) => (v === null ? "not read" : Math.round(v).toLocaleString());
  return (
    <>
      <h5>Host commands per second (the drive's own counters)</h5>
      <div className="ps-facts">
        <span>Read commands over the row <b>{fmtN(rates.read_total)}</b></span>
        <span>Write commands over the row <b>{fmtN(rates.write_total)}</b></span>
      </div>
      {hasRates ? (
        <SeriesChart
          t_s={rates.t_s}
          series={[
            { name: "read cmds/s", color: C_READ, mean: rates.read_per_s },
            { name: "write cmds/s", color: C_WRITE, mean: rates.write_per_s },
          ]}
          leftLabel="commands / s"
          range={range}
          height={220}
          fmtLeft={(v) => Math.round(v).toLocaleString()}
        />
      ) : (
        <div className="ps-note">The file has no host command counters: nothing to draw.</div>
      )}
      <h5>Critical Warning</h5>
      <div className="ps-facts">
        <span>Readings <b>{crit.read}</b> of {crit.t_s.length}</span>
        {crit.read > 0 && !crit.events.length && <span>No warning in any reading</span>}
        {crit.events.map((e) => (
          <span key={e.from_s} className="dx-bad">{e.from_s.toFixed(1)}–{e.to_s.toFixed(1)} s: <b>0x{e.value.toString(16)}</b> {e.text}</span>
        ))}
      </div>
      {crit.read > 0 && <SeriesChart t_s={crit.t_s} series={[{ name: "Critical Warning", color: C_WARN, mean: crit.value }]} leftLabel="warning byte" range={range} height={140} />}
      <h5>Thermal throttle time (WCTT / CCTT, minutes)</h5>
      <div className="ps-facts">
        <span>Warning-temperature minutes added <b>{th.wctt_delta === null ? "not read" : th.wctt_delta}</b></span>
        <span>Critical-temperature minutes added <b>{th.cctt_delta === null ? "not read" : th.cctt_delta}</b></span>
      </div>
      {hasTh && (
        <SeriesChart
          t_s={th.t_s}
          series={[
            { name: "WCTT min", color: C_WRITE, mean: th.wctt },
            { name: "CCTT min", color: C_CRIT, mean: th.cctt },
          ]}
          leftLabel="minutes (cumulative)"
          range={range}
          height={160}
        />
      )}
    </>
  );
}

const TEMP_COLORS = ["#22d3ee", "#fbb024", "#34d399", "#ff895b", "#8cb2d2", "#e3b45a", "#a3e635", "#fb923c"];
const fmtLine = (l: SmartLine) => (l.recorded ? `${Math.round(l.first as number).toLocaleString()} → ${Math.round(l.last as number).toLocaleString()} (${(l.delta as number) >= 0 ? "+" : ""}${Math.round(l.delta as number).toLocaleString()})` : "not recorded");

function SmartCharts({ resp }: { resp: SeriesResponse }) {
  const x = useMemo(() => smartExtras(resp), [resp]);
  const range: [number, number] = resp.t_s.length ? [resp.t_s[0], resp.t_s[resp.t_s.length - 1]] : [0, 1];
  if (!x.any) return <div className="ps-note">SMART extras (spare, wear, busy time, power, unsafe shutdowns, error log, sensors 1-8): not recorded in this file (older result format).</div>;
  const temps = x.temps.filter((t) => t.recorded);
  return (
    <>
      <h5>Spare and wear</h5>
      <div className="ps-facts">
        <span>{x.spare.label} <b>{fmtLine(x.spare)}</b></span>
        <span>{x.spareThreshold.label} <b>{fmtLine(x.spareThreshold)}</b></span>
        <span>{x.percentUsed.label} <b>{fmtLine(x.percentUsed)}</b></span>
        {x.spareLow > 0 && <span className="dx-bad">Spare at or below threshold in <b>{x.spareLow}</b> readings</span>}
      </div>
      {(x.spare.recorded || x.spareThreshold.recorded || x.percentUsed.recorded) && (
        <SeriesChart
          t_s={x.t_s}
          series={[
            { name: "available spare %", color: C_READ, mean: x.spare.values },
            { name: "spare threshold %", color: C_WARN, mean: x.spareThreshold.values },
            { name: "percentage used", color: C_WRITE, mean: x.percentUsed.values },
          ]}
          leftLabel="%"
          range={range}
          height={170}
        />
      )}
      <h5>Drive counters (busy time, power, unsafe shutdowns, error log)</h5>
      <div className="ps-facts">
        {x.counters.map((c) => (
          <span key={c.key}>{c.label} <b>{fmtLine(c)}</b></span>
        ))}
      </div>
      {x.counters.filter((c) => c.recorded).map((c, i) => (
        <SeriesChart key={c.key} t_s={x.t_s} series={[{ name: c.label, color: TEMP_COLORS[i % 8], mean: c.values }]} leftLabel={c.label} range={range} height={120} fmtLeft={(v) => Math.round(v).toLocaleString()} />
      ))}
      <h5>Temperature sensors 1-8</h5>
      <div className="ps-facts">
        {x.temps.map((t) => (
          <span key={t.key}>{t.label} <b>{t.recorded ? `${(t.first as number).toFixed(1)} → ${(t.last as number).toFixed(1)} °C` : "not recorded"}</b></span>
        ))}
      </div>
      {temps.length > 0 && <SeriesChart t_s={x.t_s} series={temps.map((t) => ({ name: t.label, color: TEMP_COLORS[+t.key.slice(4, 5) - 1], mean: t.values }))} leftLabel="°C" range={range} height={180} fmtLeft={(v) => v.toFixed(1)} />}
    </>
  );
}

function HexDiffTable({ diff }: { diff: ReturnType<typeof healthHexDiff> }) {
  return (
    <>
      <h5>Log 02h: first vs last reading of the row</h5>
      {diff.status !== "ok" ? (
        <div className="ps-note">Log 02h hex {diff.status}{diff.note ? `: ${diff.note}` : ""}.</div>
      ) : (
        <>
          <div className="ps-note">
            {diff.changed.length} field{diff.changed.length === 1 ? "" : "s"} changed, {diff.unchanged} unchanged
            {diff.otherBytes.length ? ` · ${diff.otherBytes.length} byte(s) outside the named fields changed (offsets ${diff.otherBytes.slice(0, 12).join(", ")}${diff.otherBytes.length > 12 ? ", …" : ""})` : " · no other byte changed"}
          </div>
          {diff.changed.length > 0 && (
            <table className="dx-table">
              <thead><tr><th>Field</th><th>First</th><th>Last</th><th>Change</th></tr></thead>
              <tbody>
                {diff.changed.map((c) => (
                  <tr key={c.name}><td>{c.name}</td><td>{c.before}</td><td>{c.after}</td><td>{c.delta}</td></tr>
                ))}
              </tbody>
            </table>
          )}
        </>
      )}
    </>
  );
}

// ---------------------------------------------------------------------------------------------------------------
// Drive profile extras

function Card({ title, lines }: { title: string; lines: CardLine[] }) {
  return (
    <div className="dx-card">
      <h5>{title}</h5>
      <dl>
        {lines.map((l) => (
          <div key={l.label}><dt>{l.label}</dt><dd>{l.value}</dd></div>
        ))}
      </dl>
    </div>
  );
}

function ProfileExtras({ r }: { r: DpResult }) {
  const lanes = useMemo(() => dpErrorLanes(r.samples), [r.samples]);
  const tiers = useMemo(() => tierRows(r.fills), [r.fills]);
  const steps = firstSteps(r.comparison);
  const health = healthRows(r.health_before, r.health_after);
  const state = driveStateRows(r.drive_state);
  const t0 = r.samples.length ? r.samples[0].t_s : 0, t1 = r.samples.length ? r.samples[r.samples.length - 1].t_s : 1;
  const tspan = t1 - t0 || 1;
  const f = (v: number | null | undefined, d = 0) => (v === null || v === undefined ? "–" : v.toFixed(d));
  return (
    <section className="dx-section">
      <div className="cb-head"><h4>Drive profile extras</h4><ChartExport
        title="Drive profile extras"
        rows={() => ({
          headers: ["Time (s)", "Fill", "Bytes written (B)", "Speed (MB/s)", "IOPS", "Avg latency (µs)", "Temp (°C)", "Power (W)", "Error"],
          rows: r.samples.map((s) => [
            s.t_s,
            s.fill,
            s.bytes_cum,
            s.mbps,
            s.iops ?? "",
            s.avg_lat_us ?? "",
            s.temp_c ?? "",
            s.watts ?? "",
            s.io_error ?? "",
          ]),
        })}
      /></div>

      <h5>Errors and integrity, per second</h5>
      <svg className="dx-lanes" viewBox={`0 0 1000 ${lanes.length * 22 + 18}`} preserveAspectRatio="none" role="img" aria-label="Per-second error and integrity timeline">
        {lanes.map((l, k) => (
          <g key={l.key} transform={`translate(0 ${k * 22})`}>
            <rect x={0} y={4} width={1000} height={16} className={l.read ? "dx-lane" : "dx-lane-gap"} />
            {l.hits.map((h, j) => (
              <rect key={j} x={((h.t_s - t0) / tspan) * 996} y={4} width={4} height={16} className="dx-hit"><title>{`${l.label} at ${h.t_s.toFixed(0)} s (fill ${h.fill}): ${h.text}`}</title></rect>
            ))}
          </g>
        ))}
      </svg>
      <ul className="dx-lane-list">
        {lanes.map((l) => (
          <li key={l.key}>
            <b>{l.label}</b>:{" "}
            {l.read === 0
              ? "not in this record (gap)"
              : l.hits.length
                ? <span className="dx-bad">{l.hits.length} second{l.hits.length > 1 ? "s" : ""} (first at {l.hits[0].t_s.toFixed(0)} s: {l.hits[0].text})</span>
                : `none in ${l.read.toLocaleString()} reading${l.read > 1 ? "s" : ""}`}
          </li>
        ))}
      </ul>

      <h5>Levels (tiers) with mean and median</h5>
      {tiers.length ? (
        <table className="dx-table">
          <thead><tr><th>Fill</th><th>Level</th><th>From</th><th>Seconds</th><th>Mean MB/s</th><th>Median MB/s</th><th>Mean ÷ median</th><th>°C start → end</th><th>Settle s</th></tr></thead>
          <tbody>
            {tiers.map((t) => (
              <tr key={`${t.fill}-${t.start_s}`}>
                <td>{t.fill}</td><td>{t.kind}</td><td>{t.start_gb.toFixed(1)} GB</td><td>{Math.round(t.seconds)}</td>
                <td>{Math.round(t.mean_mbps).toLocaleString()}</td><td>{Math.round(t.median_mbps).toLocaleString()}</td>
                <td>{t.mean_over_median === null ? "–" : t.mean_over_median.toFixed(3)}</td>
                <td>{f(t.temp_start_c)} → {f(t.temp_end_c)}</td><td>{f(t.settle_s)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      ) : <div className="ps-note">No levels in this record.</div>}

      <div className="dx-cards">
        {r.fills.map((fl) => <Card key={fl.fill} title={`Fill ${fl.fill}`} lines={fillCard(fl)} />)}
        {steps && (
          <Card
            title="First step down, fill 1 vs fill 2"
            lines={[...steps.rows.map((s) => ({ label: `Fill ${s.fill}`, value: s.text })), { label: "Reading", value: steps.note }]}
          />
        )}
        {r.transition && <Card title="Fill switch" lines={[{ label: "Fill 2 settles after", value: r.transition.fill_switch_settle_s == null ? "not found" : `${r.transition.fill_switch_settle_s.toFixed(0)} s` }]} />}
        {r.working_window && (
          <Card
            title="Working window"
            lines={[
              { label: "Fill", value: String(r.working_window.fill) },
              { label: "Seconds", value: `${r.working_window.start_s.toFixed(0)} → ${r.working_window.end_s === undefined ? "end not recorded" : r.working_window.end_s.toFixed(0)}` },
              { label: "Median (p1 / p99)", value: `${Math.round(r.working_window.median_mbps)} MB/s (${Math.round(r.working_window.p1_mbps)} / ${Math.round(r.working_window.p99_mbps)})` },
            ]}
          />
        )}
        <Card title="Cleanup" lines={cleanupCard(r.cleanup)} />
        {r.byte_check && (
          <Card
            title="Byte check (drive counter vs bytes issued)"
            lines={[
              { label: "Issued", value: `${r.byte_check.issued_bytes.toLocaleString()} bytes` },
              { label: "Drive counter", value: r.byte_check.drive_delta_bytes == null ? "unavailable" : `${r.byte_check.drive_delta_bytes.toLocaleString()} bytes` },
              { label: "Ratio", value: r.byte_check.ratio == null ? "–" : r.byte_check.ratio.toFixed(4) },
              { label: "Judged", value: r.byte_check.judged ? "yes" : "no (too little written, or no counter)" },
              { label: "Note", value: r.byte_check.note },
            ]}
          />
        )}
        <Card title="Settings of the run" lines={configCard(r.config)} />
      </div>

      <h5>Drive health before → after</h5>
      {health ? (
        <table className="dx-table">
          <thead><tr><th>Field</th><th>Before</th><th>After</th><th>Change</th></tr></thead>
          <tbody>{health.map((h) => <tr key={h.label}><td>{h.label}</td><td>{h.before}</td><td>{h.after}</td><td>{h.delta}</td></tr>)}</tbody>
        </table>
      ) : <div className="ps-note">No health reading before or after the run in this record.</div>}

      <h5>Drive state</h5>
      {state ? (
        <table className="dx-table">
          <thead><tr><th>Field</th><th>Value</th></tr></thead>
          <tbody>
            {state.map((s) => (
              <tr key={s.key}>
                <td>{s.label}</td>
                <td className={s.status === "known" ? "" : "dx-dim"}>{s.status === "known" ? s.value : s.status === "unknown" ? `not measured (${s.reason})` : "not recorded"}</td>
              </tr>
            ))}
          </tbody>
        </table>
      ) : <div className="ps-note">This record has no drive state (written before manifest schema 3).</div>}
    </section>
  );
}
