/**
 * The Analysis tab's HTML report: Run A's rows, the compare deltas (only when the comparison gate allows them), the
 * per-pass and per-second latency grids and the IOPS matrix. One self-contained file: inline CSS, no remote assets,
 * no scripts. Every string goes through escapeHtml, including labels, drive names, flags and gate items.
 * Pure string building, so the node checks can read the output.
 */
import type { BenchResult, BenchRun } from "../types";
import type { Gate, GateItem } from "../compareGate";
import { fmtRate } from "../format";
import { engineUsed } from "../engineUsed";
import { runCondition } from "../runCondition";
import { escapeHtml, headlineBasis, latencySource, pooledLatencyLine } from "../resultProvenance";
import { engineVersionLabel, passBreakdown } from "../resultTrust";
import {
  compareModel,
  outcomeOf,
  fmtMicros,
  heatAlpha,
  iopsMatrix,
  passLatencyGrid,
  runFacts,
  secondLatencyGrid,
  type LatencyGrid,
} from "../analysisModel";

export interface AnalysisReportInput {
  runA: BenchRun;
  /** Run B for compare; null when the report is for one run. */
  runB: BenchRun | null;
  /** The test row the latency grids and the headline come from (the one selected on screen). */
  res: BenchResult | null;
  gate: Gate;
  /** The gate's delta is shown: deltaAllowed(gate, acknowledged). The report never computes a withheld delta. */
  deltasVisible: boolean;
  /** Fixed date text for the footer; the caller passes it so the output is repeatable in tests. */
  generatedAt: string;
}

const STYLE = `
:root { color-scheme: light dark; --fg: #111827; --muted: #4b5563; --line: #d1d5db; --accent: #0e7490; --warn: #b45309; --bad: #b91c1c; --ok: #15803d; }
@media (prefers-color-scheme: dark) { :root { --fg: #e5e7eb; --muted: #9ca3af; --line: #374151; --accent: #67e8f9; --warn: #fbbf24; --bad: #f87171; --ok: #4ade80; } }
* { box-sizing: border-box; }
body { margin: 0; padding: 24px; font: 13px/1.5 system-ui, "Segoe UI", sans-serif; color: var(--fg); background: transparent; }
main { max-width: 1040px; margin: 0 auto; }
h1 { font-size: 18px; font-weight: 600; margin: 0 0 4px; }
h2 { font-size: 15px; font-weight: 600; margin: 24px 0 8px; padding-bottom: 4px; border-bottom: 1px solid var(--line); }
p { margin: 4px 0; }
.muted { color: var(--muted); }
.mono { font-family: ui-monospace, "Cascadia Mono", Consolas, monospace; font-variant-numeric: tabular-nums; }
table { border-collapse: collapse; width: 100%; margin: 8px 0; }
th, td { text-align: left; padding: 4px 8px; border-bottom: 1px solid var(--line); vertical-align: top; }
th { font-weight: 600; color: var(--muted); }
td.num, th.num { text-align: right; }
.warn { color: var(--warn); }
.bad { color: var(--bad); }
.ok { color: var(--ok); }
.grid td { text-align: right; min-width: 56px; }
.grid th { text-align: right; }
.caption { font-size: 12px; color: var(--muted); margin: 4px 0 8px; }
.notice { border: 1px solid var(--line); border-left: 3px solid var(--warn); padding: 8px 12px; margin: 8px 0; }
footer { margin-top: 24px; font-size: 12px; color: var(--muted); }
`;

const cell = (v: string | number | null | undefined) => escapeHtml(v == null ? "" : String(v));

function gateItemRows(items: GateItem[]): string {
  return items
    .map((i) => `<tr><td>${cell(i.label)}</td><td class="mono">${cell(i.a)}</td><td class="mono">${cell(i.b)}</td><td>${cell(i.hint ?? "")}</td></tr>`)
    .join("");
}

function gateBlock(gate: Gate, deltasVisible: boolean): string {
  const lines: string[] = [`<p><strong>${cell(gate.title)}</strong></p>`];
  if (gate.summary) lines.push(`<p class="muted">${cell(gate.summary)}</p>`);
  if (gate.error) lines.push(`<p class="bad">${cell(gate.error)}</p>`);
  const groups: [string, GateItem[]][] = [
    ["Settings that differ", gate.blocking],
    ["Settings not recorded in one or both runs", gate.unverified],
    ["Other details that differ", gate.context],
  ];
  for (const [title, items] of groups) {
    if (!items.length) continue;
    lines.push(`<table><thead><tr><th>${cell(title)}</th><th>Run A</th><th>Run B</th><th>Why it matters</th></tr></thead><tbody>${gateItemRows(items)}</tbody></table>`);
  }
  if (gate.mustAcknowledge && !deltasVisible) {
    lines.push(`<div class="notice">Deltas are withheld: this pair is not like for like and the reader has not acknowledged it.</div>`);
  }
  return lines.join("\n");
}

function runBlock(run: BenchRun, heading: string): string {
  const f = runFacts(run);
  return `<h2>${cell(heading)}</h2>
<table><tbody>
<tr><th>Run</th><td>${cell(f.label)}</td></tr>
<tr><th>Outcome</th><td>${cell(outcomeOf(run))}${run.fixture_only ? " · synthetic fixture" : " · MapIO"}</td></tr>
<tr><th>Target model</th><td>${cell(f.model)}</td></tr>
<tr><th>App and OS</th><td>MapIO ${cell(f.app)} · ${cell(f.os)}</td></tr>
<tr><th>I/O engine used</th><td>${cell(engineUsed(run))}</td></tr>
<tr><th>Storage driver</th><td>${cell(runCondition(run, "driver"))}</td></tr>
<tr><th>Driver version</th><td>${cell(runCondition(run, "driver_version"))}</td></tr>
<tr><th>Filter drivers and layers</th><td>${cell(runCondition(run, "filters"))}</td></tr>
<tr><th>Recorded</th><td class="mono">${cell(f.when)}</td></tr>
<tr><th>Rows</th><td>${cell(run.results.length)} · ${cell(run.secs)} s per row</td></tr>
</tbody></table>`;
}

function resultsTable(run: BenchRun): string {
  const body = run.results
    .map((r) => {
      const v = r.flags ? (r.flags.length ? r.flags.join(", ") : "none") : "none";
      const bd = passBreakdown(r);
      const passes = bd.passes.length ? bd.passes.map((p) => `${p.label}: ${fmtRate(p.bps)}`).join("; ") : "–";
      const bestWorst = bd.best != null && bd.worst != null ? `${fmtRate(bd.best)} / ${fmtRate(bd.worst)}` : "–";
      const spread = bd.spreadPct != null ? `${bd.spreadPct.toFixed(1)}%` : "–";
      return `<tr><td>${cell(r.name)}</td><td>${cell(engineVersionLabel(r, run.io_engine, run.app_version))}</td><td class="num mono">${cell(r.bs)}</td><td class="num mono">${cell(r.qd)}</td><td class="num mono">${cell(Math.max(1, r.threads))}</td><td class="num mono">${cell(r.read_pct)}%</td><td class="num mono">${cell(fmtRate(r.mbps))} (${cell(bd.representativeLabel)})</td><td class="num mono">${cell(bestWorst)}</td><td class="num mono">${cell(spread)}</td><td class="small">${cell(passes)}</td><td class="num mono">${cell(fmtMicros(r.p99_us))}</td><td class="num mono">${cell(fmtMicros(r.p999_us))}</td><td>${cell(v)}</td></tr>`;
    })
    .join("");
  return `<table><thead><tr><th>Test</th><th>Engine / version</th><th class="num">Block (B)</th><th class="num">QD</th><th class="num">Threads</th><th class="num">Read</th><th class="num">Representative</th><th class="num">Best / Worst</th><th class="num">Spread</th><th>Passes</th><th class="num">p99</th><th class="num">p99.9</th><th>Flags</th></tr></thead><tbody>${body}</tbody></table>`;
}

function compareTable(a: BenchResult[], b: BenchResult[], deltasVisible: boolean): string {
  const model = compareModel(a, b, deltasVisible);
  const rows = model.rows
    .map((r) => {
      const d = r.delta;
      const deltaText = d ? (r.isTie ? "+0.00% (tie)" : `${d.pct >= 0 ? "+" : ""}${d.pct.toFixed(2)}% (${d.basis})`) : deltasVisible ? "not comparable" : "withheld";
      const tone = !d ? "muted" : Math.abs(d.pct) < (r.noisePct ?? 0) ? "muted" : d.pct > 0 ? "ok" : "bad";
      const noise = r.noisePct == null ? "pass CV unknown" : `pass CV ±${r.noisePct.toFixed(1)}%`;
      const why = r.flagReasons.length ? r.flagReasons.join(" ") : "No issues flagged";
      return `<tr><td>${cell(r.name)}${r.nameB ? ` <span class="muted">(B: ${cell(r.nameB)})</span>` : ""}</td><td class="num mono">${cell(fmtRate(r.aMbps))}</td><td class="num mono">${cell(fmtRate(r.bMbps))}</td><td class="num mono ${tone}">${cell(deltaText)}</td><td>${cell(noise)}</td><td>${r.inside == null ? "one pass: unknown" : r.inside ? "yes" : "no"}</td><td>${cell(r.verdictA)} / ${cell(r.verdictB)}</td><td>${cell(why)}</td></tr>`;
    })
    .join("");
  const note = model.unpaired > 0 ? `<p class="caption">${cell(model.unpaired)} test(s) of Run A have no test with the same definition in Run B and are not listed.</p>` : "";
  return `<table><thead><tr><th>Test (paired by definition)</th><th class="num">Run A</th><th class="num">Run B</th><th class="num">Delta B vs A</th><th>Noise</th><th>Inside A spread?</th><th>Validity A / B</th><th>Why flagged</th></tr></thead><tbody>${rows || `<tr><td colspan="8" class="muted">No test has the same definition in both runs.</td></tr>`}</tbody></table>${note}`;
}

function gridTable(grid: LatencyGrid, heading: string): string {
  const max = Math.max(0, ...grid.values.flat().filter((v): v is number => v != null));
  const head = grid.colLabels.map((c) => `<th class="num">${cell(c)}</th>`).join("");
  const body = grid.rowLabels
    .map((rl, r) => {
      const cells = grid.colLabels
        .map((_c, c) => {
          const v = grid.values[r]?.[c] ?? null;
          const a = heatAlpha(v, max);
          const bg = v == null ? "" : ` style="background: rgba(14, 116, 144, ${(0.08 + a * 0.5).toFixed(3)})"`;
          return `<td class="mono"${bg}>${cell(fmtMicros(v))}</td>`;
        })
        .join("");
      return `<tr><th>${cell(rl)}</th>${cells}</tr>`;
    })
    .join("");
  return `<h2>${cell(heading)}</h2><p class="caption">${cell(grid.basis)} Darker is slower. Empty cells were not recorded.</p><div style="overflow-x: auto"><table class="grid"><thead><tr><th></th>${head}</tr></thead><tbody>${body}</tbody></table></div>`;
}

function matrixTable(results: BenchResult[]): string {
  const m = iopsMatrix(results);
  if (!m.labels.length) return "";
  const max = Math.max(0, ...m.cells.flat().filter((v): v is number => v != null));
  const head = m.rds.map((r) => `<th class="num">${cell(r)}%</th>`).join("");
  const body = m.labels
    .map((label, r) => {
      const cells = m.rds
        .map((_rd, c) => {
          const v = m.cells[r]?.[c] ?? null;
          const bg = v == null ? "" : ` style="background: rgba(14, 116, 144, ${(0.08 + heatAlpha(v, max) * 0.5).toFixed(3)})"`;
          return `<td class="num mono"${bg}>${cell(v == null ? "–" : Math.round(v).toLocaleString("en-US"))}</td>`;
        })
        .join("");
      return `<tr><th>${cell(label)}</th>${cells}</tr>`;
    })
    .join("");
  return `<h2>IOPS matrix</h2><p class="caption">Block size and queue depth (rows) by read share (columns), IOPS as saved. Empty cells were not run.</p><div style="overflow-x: auto"><table class="grid"><thead><tr><th>Test \\ Read %</th>${head}</tr></thead><tbody>${body}</tbody></table></div>`;
}

/** Builds the whole report. Returns one HTML document; the caller saves it through saveFile. */
export function buildAnalysisReportHtml(input: AnalysisReportInput): string {
  const { runA, runB, res, gate, deltasVisible, generatedAt } = input;
  const parts: string[] = [];
  parts.push(`<h1>MapIO Analysis report</h1>`);
  parts.push(`<p class="muted">Generated ${cell(generatedAt)} from saved results. No benchmark was run to make this report.</p>`);
  parts.push(runBlock(runA, "Run A"));
  if (runB) parts.push(runBlock(runB, "Run B"));

  if (runB) {
    parts.push(`<h2>Comparison</h2>`);
    parts.push(gateBlock(gate, deltasVisible));
    parts.push(compareTable(runA.results, runB.results, deltasVisible));
  }

  parts.push(`<h2>Results of Run A</h2>`);
  if (res) {
    parts.push(`<p class="caption">Selected row: ${cell(res.name)}. Engine ${cell(engineVersionLabel(res, runA.io_engine, runA.app_version))}. Headline ${cell(fmtRate(res.mbps))} from ${cell(headlineBasis(res))}. Latency from ${cell(latencySource(res))}.</p>`);
    if (res.pooled_lat) parts.push(`<p class="caption">${cell(pooledLatencyLine(res.pooled_lat))}</p>`);
  }
  parts.push(resultsTable(runA));

  const perPass = passLatencyGrid(res);
  if (perPass) parts.push(gridTable(perPass, `Latency per pass${res ? `: ${res.name}` : ""}`));
  const perSecond = secondLatencyGrid(res);
  if (perSecond) parts.push(gridTable(perSecond, `Latency per second${res ? `: ${res.name}` : ""}`));
  parts.push(matrixTable(runA.results));

  parts.push(`<footer>MapIO Analysis report · ${cell(runA.results.length)} rows in Run A${runB ? ` · ${cell(runB.results.length)} in Run B` : ""}. Values are as saved; a withheld delta is shown as withheld.</footer>`);

  return `<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>${cell(`MapIO Analysis: ${runFacts(runA).label}${runB ? ` vs ${runFacts(runB).label}` : ""}`)}</title>
<style>${STYLE}</style>
</head>
<body>
<main>
${parts.join("\n")}
</main>
</body>
</html>
`;
}

