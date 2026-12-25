import { reportFields, evidenceGaps } from "./ptsCompliance";
import type { PtsReport } from "./types";
import { ptsChartsHtml } from "./ptsCharts";

export const bsLabel = (b: number) => (b >= 1024 * 1024 ? `${b / (1024 * 1024)}MiB` : b >= 1024 ? `${b / 1024}KiB` : `${b / 1024}KiB`);
export const num = (v: number) => (Math.abs(v) >= 100 ? Math.round(v).toLocaleString() : v.toFixed(2));

/** The engine records procedure departures; it does not establish completeness of the full SNIA report. */
export function ptsVerdict(rep: PtsReport): string {
  const departures = rep.deviations.length;
  const status = departures ? `${departures} recorded departure${departures === 1 ? "" : "s"}` : "no recorded procedure departures";
  return `${rep.standard} ${rep.class} ${rep.test} procedure (${status}); full SNIA report compliance not established`;
}

/** Plain HTML for the exported report. */
/** The OS cache line: a report saved before these fields existed reads as not recorded, never as a departure. */
export function ptsOsCacheText(rep: Pick<PtsReport, "unbuffered" | "write_through">): string {
  const cache = rep.unbuffered == null ? "not recorded on this report" : rep.unbuffered ? "bypassed (unbuffered)" : "not bypassed (a departure)";
  return cache + (rep.write_through == null ? "" : rep.write_through ? "; write-through on" : "; write-through off");
}

/** A missing cache observation is unknown, including on older saved reports. */
export function ptsWriteCacheText(rep: Pick<PtsReport, "write_cache_enabled" | "sweep_cache_disabled">): string {
  if (rep.sweep_cache_disabled) return "enabled during preconditioning, disabled for the DIRTH sweep";
  return rep.write_cache_enabled == null ? "not recorded" : rep.write_cache_enabled ? "enabled" : "disabled";
}

export function ptsReportHtml(rep: PtsReport, esc: (v: unknown) => string): string {
  const tracked = rep.tracked
    .map((t) => `<tr><td>${esc(t.name)}</td><td>${t.rounds.map(num).join(", ")}</td><td>${t.window ? `${num(t.window.mean)} (rounds ${t.window.first_round}-${t.window.last_round})` : "–"}</td><td>${t.window ? t.window.range_pct.toFixed(1) + "%" : "–"}</td><td>${t.window ? t.window.slope_pct.toFixed(1) + "%" : "–"}</td><td>${t.window?.correlation == null ? "–" : t.window.correlation.toFixed(3)}</td><td>${t.window?.steady ? "yes" : "no"}</td></tr>`)
    .join("");
  const win = rep.measurement_window ? rep.rounds.slice(rep.measurement_window[0] - 1, rep.measurement_window[1]) : [];
  const cells = win[0]?.map((c, i) => {
    const avg = (f: (x: (typeof c)) => number) => win.reduce((a, r) => a + f(r[i]), 0) / win.length;
    return `<tr><td>${esc(c.name)}</td><td>${num(avg((x) => x.iops))}</td><td>${num(avg((x) => x.mb_s / 1e6))}</td><td>${num(avg((x) => x.avg_latency_us))}</td></tr>`;
  }).join("") ?? "";
  return `<h2>${esc(ptsVerdict(rep))}</h2>
<p>${rep.strict ? "Strict preflight" : "Custom / legacy"} · ${evidenceGaps(rep).length} evidence gaps or departures. Review all required plots before publication.</p>
${rep.report_fields ? "<h3>Section 5 · Operator-supplied details</h3><dl>" + Object.entries(reportFields).map(([key, label]) => "<dt>" + label + "</dt><dd>" + esc(rep.report_fields?.[key] || "—") + "</dd>").join("") + "</dl>" : ""}
${(rep.series ?? []).filter(s => s.samples.some(m => m.sys_cpu_pct != null)).map(s => '<details><summary>' + esc(s.name) + ' · CPU and response time</summary><table><thead><tr><th>Elapsed s</th><th>IOPS</th><th>Mean µs</th><th>Max µs</th><th>SYS_CPU %</th></tr></thead><tbody>' + s.samples.map(m => '<tr>' + [m.elapsed_s,m.iops,m.avg_latency_us,m.max_latency_us,m.sys_cpu_pct].map(v => '<td>' + (v == null ? '—' : esc(num(v))) + '</td>').join('') + '</tr>').join('') + '</tbody></table></details>').join('')}
<p>QD ${rep.qd}, TC ${rep.threads}, ActiveRange ${rep.active_range_pct}%, user capacity ${esc(rep.user_capacity_bytes)} bytes, WIPC wrote ${esc(rep.wipc_bytes_written)} bytes, ${rep.cell_secs} s per cell, tracking ${esc(rep.metric)}.
Steady state: ${rep.steady_round ? `Round ${rep.steady_round}` : "not reached"}${rep.measurement_window ? `; Measurement Window Rounds ${Number(rep.measurement_window[0])}-${Number(rep.measurement_window[1])}` : ""}.</p>
${rep.purge ? `<p>Purge: ${esc(rep.purge.method)}; ${esc(rep.purge.model)}, Identify serial ${esc(rep.purge.identify_serial)}, firmware ${esc(rep.purge.firmware)}, ${rep.purge.seconds.toFixed(1)} s.${rep.purge.experimental ? ` ${esc(rep.purge.experimental)}.` : ""}</p>` : ""}
${rep.deviations.length ? `<p><b>Departures from the standard:</b></p><ul>${rep.deviations.map((d) => `<li>${esc(d)}</li>`).join("")}</ul>` : ""}
${rep.not_run.length ? `<p><b>Not run on this target:</b></p><ul>${rep.not_run.map((d) => `<li>${esc(d)}</li>`).join("")}</ul>` : ""}
<p>Volatile write cache during the test: ${ptsWriteCacheText(rep)}. OS cache: ${ptsOsCacheText(rep)}.</p>
<table><thead><tr><th>Tracking variable</th><th>Per round</th><th>Window mean</th><th>Range</th><th>Slope</th><th>Correlation r</th><th>Steady</th></tr></thead><tbody>${tracked}</tbody></table>
${cells ? `<h3>Measurement Window averages</h3><table><thead><tr><th>Cell</th><th>IOPS</th><th>MB/s</th><th>Avg latency (µs)</th></tr></thead><tbody>${cells}</tbody></table>` : ""}
${rep.confidence ? `<p>20-minute RND 4KiB write (response time confidence): average ${num(rep.confidence.avg_latency_us)} µs, five nines ${rep.confidence_p99999_us != null ? num(rep.confidence_p99999_us) : "–"} µs, max ${num(rep.confidence.max_latency_us)} µs, ${num(rep.confidence.iops)} IOPS.</p>` : ""}
${ptsChartsHtml(rep)}
${rep.health_before && rep.health_after ? `<p>NVMe health log: ${num((rep.health_after.data_written_bytes - rep.health_before.data_written_bytes) / 1e9)} GB written during the run, media errors ${rep.health_before.media_errors} → ${rep.health_after.media_errors}, temperature ${rep.health_before.temperature_c.toFixed(0)} → ${rep.health_after.temperature_c.toFixed(0)} °C, throttle events (light/heavy) ${rep.health_before.thermal_throttle_events.join("/")} → ${rep.health_after.thermal_throttle_events.join("/")}.</p>` : ""}
${rep.wsat_minutes.length ? `<p>WSAT: ${rep.wsat_minutes.length} minutes, ${esc(rep.wsat_bytes_written)} bytes written, stopped at ${esc(rep.wsat_stop ?? "–")}. IOPS per minute: ${rep.wsat_minutes.map(num).join(", ")}</p>` : ""}`;
}
