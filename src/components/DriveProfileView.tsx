import { useMemo, useState } from "react";
import { saveFile } from "../export/save";
import DriveExtrasViews from "./charts/DriveExtrasViews";
import { ChartBox } from "./ChartBox";
import IdleWaits from "./IdleWaits";
import { RecoveryChart } from "./ConsumerResults";
import { burstPoints, canStart, cleanupLine, confirmLines, exportName, fillPoints, flagText, fmtDuration, fmtGB, stateLines, tierLabel, type DpPlan, type DpResult, type DpSample } from "../driveProfile";

/**
 * Drive profile: two full fills of the target's free space, logged per second. Shows live throughput and
 * temperature, the detected tiers, the validity labels and exports `profile.md` / JSON.
 * Presentation only: the run engine feeds `live`, `plan` and `result` (or a saved JSON is opened with "Open saved profile").
 */

interface Props {
  target: string;
  /** False when this build has no run engine for the profile yet: the view still opens and shows saved profiles. */
  engineAvailable: boolean;
  plan?: DpPlan | null;
  live?: DpSample[];
  /** What the run does while there is no speed to show: the erase and the wait after it. */
  status?: string | null;
  running?: boolean;
  result?: DpResult | null;
  markdown?: string | null;
  onStart?: (token: string) => void;
  /** False while the raw ERASE lock is not complete: Start stays off until both steps are done. */
  startReady?: boolean;
  onStop?: () => void;
}

const W = 640;
const H = 170;
const COLORS = ["var(--accent, #4aa3ff)", "#e0a030", "#7bc47f", "#f87171"];

function download(name: string, text: string, mime: string) {
  saveFile(name, text, mime).catch((error: unknown) => console.error("Export failed", error));
}

function Chart({ samples, tiers, mode = "fill" }: { samples: DpSample[]; tiers: { x: number; label: string }[]; mode?: "fill" | "burst" }) {
  const keys = mode === "burst"
    ? [...new Set(samples.filter((s) => s.burst && !s.idle).map((s) => s.burst as number))]
    : [...new Set(samples.filter((s) => !s.burst && !s.idle).map((s) => s.fill))];
  const series = keys.map((k) => (mode === "burst" ? burstPoints(samples, k) : fillPoints(samples, k)));
  const xMax = Math.max(1, ...series.flat().map((p) => p.x));
  const yMax = Math.max(1, ...series.flat().map((p) => p.y)) * 1.08;
  const temps = samples.filter((s) => (mode === "burst" ? s.burst && !s.idle : !s.burst && !s.idle) && s.temp_c != null);
  const tMax = Math.max(80, ...temps.map((s) => s.temp_c as number));
  const sx = (x: number) => 36 + (x / xMax) * (W - 46);
  const sy = (y: number) => H - 18 - (y / yMax) * (H - 28);
  const path = (pts: { x: number; y: number }[]) => pts.map((p, i) => `${i ? "L" : "M"}${sx(p.x).toFixed(1)} ${sy(p.y).toFixed(1)}`).join("");
  const xLabel = `${xMax < 10 ? xMax.toFixed(1) : xMax.toFixed(0)} GB written in the ${mode === "burst" ? "recovery write" : "fill"}`;
  return (
    <svg viewBox={`0 0 ${W} ${H}`} width="100%" role="img" aria-label={mode === "burst" ? "Write throughput per second for each recovery round, with temperature" : "Write throughput per second for each fill, with temperature"}>
      <text x="2" y="12" style={{ fontSize: "var(--fs-xs)" }} fill="currentColor">{`${Math.round(yMax)} MB/s`}</text>
      <text x={W - 4} y={H - 4} style={{ fontSize: "var(--fs-xs)" }} textAnchor="end" fill="currentColor">{xLabel}</text>
      <line x1="36" y1={H - 18} x2={W - 10} y2={H - 18} stroke="currentColor" opacity="0.3" />
      {series.map((pts, i) => (
        <path key={keys[i]} d={path(pts)} fill="none" stroke={COLORS[i % COLORS.length]} strokeWidth="1.5" />
      ))}
      {tiers.map((t, i) => (
        <g key={i}>
          <line x1={sx(t.x)} x2={sx(t.x)} y1="14" y2={H - 18} stroke="currentColor" strokeDasharray="3 3" opacity="0.5" />
          <text x={sx(t.x) + 2} y="22" style={{ fontSize: "var(--fs-xs)" }} fill="currentColor">{t.label}</text>
        </g>
      ))}
      {keys.map((k, ki) => {
        const ownSamples = samples.filter((s) => (mode === "burst" ? s.burst === k && !s.idle : !s.burst && !s.idle && s.fill === k));
        const pts = series[ki];
        const tempPts = ownSamples
          .map((s, idx) => (s.temp_c != null && pts[idx] ? `${sx(pts[idx].x).toFixed(1)},${(H - 18 - (s.temp_c / tMax) * (H - 28)).toFixed(1)}` : null))
          .filter((p): p is string => p !== null);
        return tempPts.length > 1 ? <polyline key={`t-${k}`} fill="none" stroke="#d9534f" strokeWidth="1" opacity="0.8" points={tempPts.join(" ")} /> : null;
      })}
    </svg>
  );
}

export default function DriveProfileView({ target, engineAvailable, plan, live = [], status, running, result: initial, markdown, onStart, onStop, startReady = true }: Props) {
  // The tick is for one plan (its token): a new drive, folder, fills or budget makes a new token and the tick is gone.
  const [confirmedFor, setConfirmedFor] = useState<string | null>(null);
  const [saved, setSaved] = useState<DpResult | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const result = saved ?? initial ?? null;
  const samples = result?.samples?.length ? result.samples : live;
  const tierMarks = useMemo(
    () => (result?.fills ?? []).filter((f) => f.fill === 1).flatMap((f) => f.tiers.slice(1).map((t) => ({ x: t.start_gb, label: `${(t.median_mbps / 1000).toFixed(1)} GB/s` }))),
    [result],
  );
  const open = async (file?: File | null) => {
    if (!file) return;
    try {
      const j = JSON.parse(await file.text()) as DpResult;
      if (!Array.isArray(j.fills) || !Array.isArray(j.flags)) throw new Error("not a drive profile file");
      setSaved(j);
      setErr(null);
    } catch (e) {
      setErr(`Could not open that file: ${e instanceof Error ? e.message : String(e)}`);
    }
  };
  return (
    <div className="dk-box drive-profile" role="region" aria-label="Drive profile">
      <h3>Drive profile{result ? ` · ${result.label}` : ""}</h3>
      <p className="dim">
        Writes one new file on {target || "the chosen drive"} until the drive is full, then writes it again (two fills), once per second logged: where the write speed steps down, every speed tier, heat. The file is deleted at the end.
      </p>
      {!engineAvailable && !result && <p className="dk-sub">This build has no run engine for the drive profile yet. You can open a saved profile below.</p>}
      {engineAvailable && !running && !result && (
        <div className="dp-confirm">
          {plan ? (
            <>
              <ul>{confirmLines(plan).map((l) => <li key={l}>{l}</li>)}</ul>
              <label>
                <input type="checkbox" checked={!!plan.token && confirmedFor === plan.token} onChange={(e) => setConfirmedFor(e.target.checked ? plan.token ?? null : null)} /> I understand this writes {fmtGB(plan.planned_bytes ?? plan.byte_budget)} to {plan.identity ? `${plan.identity.model} (${plan.identity.serial})` : "the drive"}
              </label>{" "}
              <button disabled={!startReady || !canStart(plan, confirmedFor)} onClick={() => plan.token && onStart?.(plan.token)}>Start drive profile</button>
            </>
          ) : (
            <p className="dim">Checking the drive's free space…</p>
          )}
        </div>
      )}
      {running && (
        <p>
          Running: {status ? status : live.length ? (live[live.length - 1].idle ? `${fmtDuration(live[live.length - 1].t_s)} · ${live[live.length - 1].burst ? `idle before recovery round ${live[live.length - 1].burst}` : "waiting for a quiet drive after the secure erase"}${live[live.length - 1].temp_c != null ? ` · ${live[live.length - 1].temp_c} °C` : ""}` : `${fmtDuration(live[live.length - 1].t_s)} · ${Math.round(live[live.length - 1].mbps)} MB/s${live[live.length - 1].temp_c != null ? ` · ${live[live.length - 1].temp_c} °C` : " · temperature unavailable"}`) : "starting"}{" "}
          <button onClick={onStop}>Stop</button>
        </p>
      )}
      {samples.some((s) => !s.burst && !s.idle) && <ChartBox title="Write speed while filling" rows={() => ({headers:["Elapsed (s)","Fill","Recovery round","Cumulative bytes","MB/s","IOPS","Mean latency (µs)","Temperature (°C)"],rows:samples.filter(s=>!s.burst && !s.idle).map(s=>[s.t_s,s.fill,s.burst,s.bytes_cum,s.mbps,s.iops,s.avg_lat_us,s.temp_c])})}><Chart samples={samples} tiers={tierMarks} mode="fill" /></ChartBox>}
      {samples.some((s) => s.burst && !s.idle) && (
        <>
          <p className="dim">Cache recovery rounds (one line per round: after its idle gap the round writes until the speed is back at the low sustained speed):</p>
          <ChartBox title="Cache recovery rounds" rows={() => ({headers:["Elapsed (s)","Fill","Recovery round","Cumulative bytes","MB/s","IOPS","Mean latency (µs)","Temperature (°C)"],rows:samples.filter(s=>s.burst && !s.idle).map(s=>[s.t_s,s.fill,s.burst,s.bytes_cum,s.mbps,s.iops,s.avg_lat_us,s.temp_c])})}><Chart samples={samples} tiers={[]} mode="burst" /></ChartBox>
        </>
      )}
      {running && live.length > 0 && live[live.length - 1].idle && live[live.length - 1].burst != null && <p className="dim">Idle before recovery round {live[live.length - 1].burst}: nothing is written; the drive is left to recover.</p>}
      {running && live.length > 0 && live[live.length - 1].idle && live[live.length - 1].burst == null && <p className="dim">Waiting for a quiet drive after the erase: nothing is written, a few blocks are read every 10 s.</p>}
      {result && (
        <>
          {result.identity && <p className="dim">Drive: {result.identity.model} · serial {result.identity.serial} · firmware {result.identity.firmware || "unknown"} · {result.identity.target}</p>}
          {result.flags.length > 0 && (
            <ul className="dp-flags" aria-label="Validity labels">
              {result.flags.map((f) => <li key={f}>{flagText(f)}</li>)}
            </ul>
          )}
          <IdleWaits waits={[result.settle?.wait]} />
          {result.fills.map((f) => (
            <table key={f.fill} className="bn-table">
              <caption>Fill {f.fill}: {fmtDuration(f.seconds)}, {fmtGB(f.bytes)}, median {Math.round(f.median_mbps)} MB/s (p1 {Math.round(f.p1_mbps)}, p99 {Math.round(f.p99_mbps)})</caption>
              <thead><tr><th>Tier</th><th>Kind</th><th>From</th><th>Median MB/s</th><th>Temp °C</th><th>Slope °C/min</th></tr></thead>
              <tbody>
                {f.tiers.map((t, i) => (
                  <tr key={i}>
                    <td>{i + 1}</td>
                    <td>{tierLabel(t)}</td>
                    <td>{fmtDuration(t.start_s)} · {t.start_gb.toFixed(0)} GB</td>
                    <td>{Math.round(t.median_mbps)}</td>
                    <td>{t.temp_start_c != null ? `${t.temp_start_c}→${t.temp_end_c ?? "?"}` : "unavailable"}</td>
                    <td>{t.temp_slope_c_per_min != null ? t.temp_slope_c_per_min.toFixed(1) : "unavailable"}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          ))}
          {!!result.recovery?.length && <RecoveryChart bursts={result.recovery} fullPass={result.config?.recovery_full_pass}/>}
          {result.recovery && result.recovery.length > 0 && (
            <table className="bn-table">
              <caption>Cache recovery · {result.config?.recovery_full_pass ? "full passes between gaps" : "each round ends at the sustained floor or pass limit"}. A round that starts at the floor reports no observed recovery.</caption>
              <thead><tr><th>Idle</th><th>Result</th><th>Start speed</th><th>vs fill 1</th><th>Post-cache</th><th>Drop line</th><th>Tier line</th><th>Cache that came back</th><th>Written to floor</th><th>vs fill 1 cache</th><th>Thermal dips</th><th>Heat-limited</th><th>Written</th><th>Seconds</th></tr></thead>
              <tbody>
                {result.recovery.map((b) => (
                  <tr key={b.burst}>
                    <td>{fmtDuration(b.idle_s)}</td>
                    <td>{b.outcome === "recovered_then_dropped" ? "recovered, dropped, back to floor" : b.outcome === "partly_recovered_then_dropped" ? "middle tier, dropped, back to floor" : b.outcome === "not_recovered" ? "not recovered (10 s probe)" : b.outcome === "thermal_limited" ? `heat-limited at ${b.thermal_at_bytes != null ? fmtGB(b.thermal_at_bytes) : "?"} (drive throttled)` : b.outcome === "no_drop_in_pass" ? "no drop in a whole pass" : "stopped"}</td>
                    <td>{Math.round(b.start_mbps)} MB/s</td>
                    <td>{b.start_vs_fill != null ? `${Math.round(b.start_vs_fill * 100)}%` : "-"}</td>
                    <td>{Math.round(b.post_cache_mbps)} MB/s</td>
                    <td>{Math.round(b.drop_line_mbps)} MB/s</td>
                    <td>{b.burst_line_mbps ? `${Math.round(b.burst_line_mbps)} MB/s` : "-"}</td>
                    <td>{b.recovered_bytes != null ? fmtGB(b.recovered_bytes) : "-"}</td>
                    <td>{b.back_at_floor_bytes != null ? fmtGB(b.back_at_floor_bytes) : "-"}</td>
                    <td>{b.recovered_vs_fill_cache != null ? `${Math.round(b.recovered_vs_fill_cache * 100)}%` : "-"}</td>
                    <td>{b.thermal_dips}</td>
                    <td>{b.hot_s ? `${b.hot_s} s` : "-"}</td>
                    <td>{fmtGB(b.bytes)}</td>
                    <td>{Math.round(b.seconds)} s</td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
          {result.power_split && (
            <table className="bn-table">
              <caption>MB/s per watt split at the first drop{result.power_split.power_source ? ` (${result.power_split.power_source})` : ""}</caption>
              <thead><tr><th>Stage</th><th>Mean MB/s</th><th>Mean W</th><th>MB/s per Watt</th><th>J/GiB</th></tr></thead>
              <tbody>
                <tr>
                  <td>Pre-drop (cache)</td>
                  <td>{Math.round(result.power_split.pre_drop_mbps)}</td>
                  <td>{result.power_split.pre_drop_watts != null ? result.power_split.pre_drop_watts.toFixed(2) : "unavailable"}</td>
                  <td>{result.power_split.pre_drop_mbps_per_watt != null ? result.power_split.pre_drop_mbps_per_watt.toFixed(1) : "-"}</td>
                  <td>{(result.power_split.pre_drop_mbps_per_watt ?? 0) > 0 ? (1073.741824 / result.power_split.pre_drop_mbps_per_watt!).toFixed(2) : "—"}</td>
                </tr>
                <tr>
                  <td>Post-drop</td>
                  <td>{result.power_split.post_drop_mbps != null ? Math.round(result.power_split.post_drop_mbps) : "-"}</td>
                  <td>{result.power_split.post_drop_watts != null ? result.power_split.post_drop_watts.toFixed(2) : "unavailable"}</td>
                  <td>{result.power_split.post_drop_mbps_per_watt != null ? result.power_split.post_drop_mbps_per_watt.toFixed(1) : "-"}</td>
                  <td>{(result.power_split.post_drop_mbps_per_watt ?? 0) > 0 ? (1073.741824 / result.power_split.post_drop_mbps_per_watt!).toFixed(2) : "—"}</td>
                </tr>
              </tbody>
            </table>
          )}
          {result.drop_thermals && result.drop_thermals.length > 0 && (
            <table className="bn-table">
              <caption>Heat vs cache drop: temperature slope around each drop</caption>
              <thead><tr><th>Fill / Tier</th><th>At</th><th>Temp at drop</th><th>Pre slope °C/min</th><th>Drop ±30s °C/min</th><th>Post slope °C/min</th><th>Thermal mgmt Δ (transitions · s)</th><th>Attribution</th></tr></thead>
              <tbody>
                {result.drop_thermals.map((d) => (
                  <tr key={`${d.fill}-${d.tier_index}`}>
                    <td>F{d.fill} T{d.tier_index}</td>
                    <td>{d.at_gb.toFixed(0)} GB</td>
                    <td>{d.temp_at_drop_c != null ? `${d.temp_at_drop_c.toFixed(0)} °C` : "unavailable"}</td>
                    <td>{d.pre_slope_c_per_min != null ? d.pre_slope_c_per_min.toFixed(1) : "-"}</td>
                    <td>{d.drop_window_slope_c_per_min != null ? d.drop_window_slope_c_per_min.toFixed(1) : "-"}</td>
                    <td>{d.post_slope_c_per_min != null ? d.post_slope_c_per_min.toFixed(1) : "-"}</td>
                    <td>{`TMT1 ${d.tmt1_delta ?? "-"} · ${d.tmt1_time_delta_s ?? "-"} s; TMT2 ${d.tmt2_delta ?? "-"} · ${d.tmt2_time_delta_s ?? "-"} s`}</td>
                    <td>{d.attribution}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
          {result.qd1_fill && (
            <table className="bn-table">
              <caption>QD1 4 KiB random-read latency during the fill (reads bounded to written bytes)</caption>
              <thead><tr><th>Stage</th><th>Read ops</th><th>p50 (µs)</th><th>p99 (µs)</th><th>Max (µs)</th></tr></thead>
              <tbody>
                {result.qd1_fill.pre_drop && (
                  <tr>
                    <td>Pre-drop</td>
                    <td>{result.qd1_fill.pre_drop.ops.toLocaleString()}</td>
                    <td>{result.qd1_fill.pre_drop.p50_us.toFixed(1)}</td>
                    <td>{result.qd1_fill.pre_drop.p99_us.toFixed(1)}</td>
                    <td>{result.qd1_fill.pre_drop.max_us.toFixed(1)}</td>
                  </tr>
                )}
                {result.qd1_fill.post_drop && (
                  <tr>
                    <td>Post-drop</td>
                    <td>{result.qd1_fill.post_drop.ops.toLocaleString()}</td>
                    <td>{result.qd1_fill.post_drop.p50_us.toFixed(1)}</td>
                    <td>{result.qd1_fill.post_drop.p99_us.toFixed(1)}</td>
                    <td>{result.qd1_fill.post_drop.max_us.toFixed(1)}</td>
                  </tr>
                )}
              </tbody>
            </table>
          )}
          {result.comparison && <p>Fill 2 versus fill 1: median ×{result.comparison.median_ratio.toFixed(2)}, burst ×{result.comparison.burst_ratio.toFixed(2)}. {result.comparison.verdict}.</p>}
          {result.working_window && <p>Working window: from {fmtDuration(result.working_window.start_s)} ({result.working_window.start_gb.toFixed(0)} GB) about {Math.round(result.working_window.median_mbps)} MB/s.</p>}
          {result.interpretation && result.interpretation.length > 0 && (
            <ul className="dim" aria-label="What these numbers do not say">{result.interpretation.map((l) => <li key={l}>{l}</li>)}</ul>
          )}
          {result.health_before && result.health_after && (
            <p className="dim">Drive health before → after: Percentage Used {result.health_before.percentage_used} → {result.health_after.percentage_used}; Data Units Written {result.health_before.data_units_written} → {result.health_after.data_units_written}; Media Errors {result.health_before.media_errors} → {result.health_after.media_errors}.</p>
          )}
          {result.probe_diff && (
            <p className="dim">
              Drive collection dump (before → after): {result.probe_diff.ok ? "OK" : "ANOMALY"}
              {result.probe_diff.media_errors_delta != null ? ` · Media errors Δ ${result.probe_diff.media_errors_delta}` : ""}
              {result.probe_diff.error_log_entries_delta != null ? ` · Error log Δ ${result.probe_diff.error_log_entries_delta}` : ""}
              {result.probe_diff.tmt1_time_delta_s != null ? ` · TMT1 time Δ ${result.probe_diff.tmt1_time_delta_s} s (transitions Δ ${result.probe_diff.tmt1_delta ?? "-"})` : ""}
              {result.probe_diff.tmt2_time_delta_s != null ? ` · TMT2 time Δ ${result.probe_diff.tmt2_time_delta_s} s (transitions Δ ${result.probe_diff.tmt2_delta ?? "-"})` : ""}
              {result.probe_diff.warnings.length > 0 ? ` · ${result.probe_diff.warnings.join("; ")}` : ""}
            </p>
          )}
          <p className="dim">End: {result.end_reason}</p>
          <p className="dim">Cleanup: {cleanupLine(result)}</p>
          {result.drive_state && (
            <ul className="dim" aria-label="Drive state">{stateLines(result.drive_state).map((l) => <li key={l}>{l}</li>)}</ul>
          )}
          <DriveExtrasViews profile={result} />
          <button onClick={() => download(exportName(result.label, "json"), JSON.stringify(result, null, 2), "application/json")}>Export JSON</button>{" "}
          {(markdown || saved) && markdown && <button onClick={() => download(exportName(result.label, "md"), markdown, "text/markdown")}>Export profile.md</button>}
        </>
      )}
      <p>
        <label>
          Open saved profile: <input type="file" accept="application/json,.json" onChange={(e) => open(e.target.files?.[0])} />
        </label>
      </p>
      {err && <p role="alert">{err}</p>}
    </div>
  );
}
