import { evidenceGaps } from "../ptsCompliance";
import type { PtsReport } from "../types";
import { ptsChartsHtml } from "../ptsCharts";
import { ChartExport } from "./ChartExport";
import { ptsReportRows } from "../export/chartRows";
import { bsLabel, num, ptsOsCacheText, ptsVerdict, ptsWriteCacheText } from "../ptsReport";

export function PtsReportView({ rep }: { rep: PtsReport }) {
  return (
    <div style={{ marginBottom: "var(--sp-3)" }}>
      <div className="dk-sub">{ptsVerdict(rep)}</div>
      <details><summary>{rep.strict ? "Strict preflight" : "Custom / legacy"} · {evidenceGaps(rep).length} evidence gaps or departures</summary>
        <ul>{evidenceGaps(rep).map((issue,i) => <li key={i}>{issue}</li>)}</ul>
        <p>Check the report header, test-specific measurements and plots before publication.</p>
      </details>
      <div className="small dim">
        QD {rep.qd}, TC {rep.threads}, ActiveRange {rep.active_range_pct}% · steady state {rep.steady_round ? `at Round ${rep.steady_round}` : "not reached"}
        {rep.measurement_window && ` · Measurement Window Rounds ${rep.measurement_window[0]}–${rep.measurement_window[1]}`}
      </div>
      {rep.tracked.map((t) => (
        <div key={t.name} className="small">
          {t.name}: {t.window ? `${num(t.window.mean)} ${rep.metric}, range ${t.window.range_pct.toFixed(1)}%, slope ${t.window.slope_pct.toFixed(1)}%, r ${t.window.correlation == null ? "undefined (flat window)" : t.window.correlation.toFixed(3)}, ${t.window.steady ? "steady" : "not steady"}` : `${t.rounds.length} round(s), window not full`}
        </div>
      ))}
      <div className="small">Volatile write cache during the test: {ptsWriteCacheText(rep)}</div>
      <div className="small">OS cache: {ptsOsCacheText(rep)}</div>
      {rep.purge && <div className="small">Purge: {rep.purge.method} ({rep.purge.seconds.toFixed(1)} s){rep.purge.experimental ? `. ${rep.purge.experimental}` : ""}</div>}
      {rep.wsat_minutes.length > 0 && <div className="small">WSAT: {rep.wsat_minutes.length} minutes, stopped at {rep.wsat_stop}</div>}
      {rep.confidence && (
        <div className="small">
          20-minute RND 4KiB write: avg {num(rep.confidence.avg_latency_us)} µs · five nines {rep.confidence_p99999_us != null ? num(rep.confidence_p99999_us) : "–"} µs · max {num(rep.confidence.max_latency_us)} µs
        </div>
      )}
      {rep.deviations.length > 0 && (
        <ul className="small" style={{ margin: "var(--sp-2) 0 0 var(--sp-4)" }}>
          {rep.deviations.map((d) => (
            <li key={d}>{d}</li>
          ))}
        </ul>
      )}
      {rep.health_before && rep.health_after && (
        <div className="small">
          NVMe health log: {num((rep.health_after.data_written_bytes - rep.health_before.data_written_bytes) / 1e9)} GB written · media errors {rep.health_before.media_errors} → {rep.health_after.media_errors} · {rep.health_before.temperature_c.toFixed(0)} → {rep.health_after.temperature_c.toFixed(0)} °C
        </div>
      )}
      {/* SVG built from numbers and escaped names only (ptsCharts.ts), shared with the exported report. */}
      <div className="pts-chart-block">
        <div className="cb-head"><div className="dk-sub">PTS charts</div><ChartExport scope=".pts-chart-block" formats={["png"]} title={`PTS charts · ${rep.test}`} rows={() => ptsReportRows(rep)} /></div>
        <div className="pts-charts" dangerouslySetInnerHTML={{ __html: ptsChartsHtml(rep) }} />
      </div>
      {rep.not_run.length > 0 && <div className="small dim">Not run, no pass: {rep.not_run.length} cell(s) below the drive’s LBA size (e.g. {rep.not_run[0]}).</div>}
    </div>
  );
}

export { bsLabel as ptsBsLabel };
