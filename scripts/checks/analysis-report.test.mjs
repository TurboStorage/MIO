// Device-free checks of the Analysis tab's model and its HTML report (src/analysisModel.ts, src/export/analysisReport.ts).
//   node --test scripts/checks/analysis-report.test.mjs
// Covers: compare rows paired by definition with deltas gated by compareGate; latency grids with no 0 for "not recorded";
// the report is one self-contained file with every string escaped (hostile labels in every field); and the view saves
// through the shared ChartExport (ExportMenu underneath) and the one save path.
import "./tsResolve.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

const M = await import("../../src/analysisModel.ts");
const G = await import("../../src/compareGate.ts");
const R = await import("../../src/export/analysisReport.ts");
const P = await import("../../src/resultProvenance.ts");

const fixture = (f) => JSON.parse(readFileSync(new URL("./fixtures/compare/" + f, import.meta.url), "utf8"));
const runA = fixture("sample-old-08.json");
const runB = fixture("sample-old-07.json");
const root = fileURLToPath(new URL("../../", import.meta.url));

const HOSTILE = `<script>alert("x")</script>"><img src=x onerror=alert(1)>`;

const gateFor = (diffs) => G.compareGate({ sameRun: false, pending: false, failed: false, diffs });
const sameDefinitionGate = gateFor([]);

// A result with the fields the model reads; values are chosen so a delta is easy to check.
const row = (over = {}) => ({
  name: "rnd 4K Q1 T1 read",
  seq: false,
  bs: 4096,
  qd: 1,
  threads: 1,
  read_pct: 100,
  mbps: 100e6,
  median_mbps: 100e6,
  passes: 3,
  pass_cv: 1,
  pass_mbps: [99e6, 100e6, 101e6],
  min_mbps: 99e6,
  max_mbps: 101e6,
  iops: 25000,
  p99_us: 200,
  p999_us: 400,
  flags: [],
  steady: null,
  ...over,
});

test("compare rows pair on definition and withhold deltas when the gate does not allow them", () => {
  const a = [row(), row({ name: "seq 128K Q8 T1 read", seq: true, bs: 131072, qd: 8 })];
  const b = [row({ mbps: 110e6, median_mbps: 110e6, pass_mbps: [109e6, 110e6, 111e6], min_mbps: 109e6, max_mbps: 111e6 })];
  const shown = M.compareModel(a, b, true);
  assert.equal(shown.rows.length, 1, "only the 4K Q1 test has a same-definition row in B");
  assert.equal(shown.unpaired, 1, "the 128K row is counted as unpaired");
  assert.ok(shown.rows[0].delta, "delta visible when allowed");
  assert.equal(shown.rows[0].delta.basis, "median");
  assert.ok(Math.abs(shown.rows[0].delta.pct - 10) < 1e-9, "10% faster B");
  const hidden = M.compareModel(a, b, false);
  assert.equal(hidden.rows[0].delta, null, "no delta is computed when withheld");
  assert.equal(hidden.deltasWithheld, true);
});

test("a row flagged contaminated on either side never gets a delta", () => {
  const a = [row({ flags: ["cached_open_suspected"] })];
  const b = [row()];
  const model = M.compareModel(a, b, true);
  assert.equal(model.rows[0].delta, null);
});

test("latency grids: per-pass percentiles label the warm-up and leave unrecorded cells empty, never 0", () => {
  const res = row({
    pass_detail: [
      { warmup: true, p50_us: 80, p99_us: 0, p9999_us: 0, max_us: 900 },
      { warmup: false, p50_us: 90, p99_us: 210, p9999_us: 0, max_us: 1200 },
      { warmup: false, p50_us: 95, p99_us: 220, p9999_us: 900, max_us: 1500 },
    ],
  });
  const g = M.passLatencyGrid(res);
  assert.deepEqual(g.colLabels, ["Warm-up", "P1", "P2"]);
  assert.equal(g.rowLabels[0], "p50");
  assert.equal(g.values[1][0], null, "p99 of the warm-up was not recorded: empty, not 0");
  assert.equal(g.values[2][0], null, "p99.99 of the warm-up was not recorded: empty");
  assert.equal(g.values[3][0], 900, "max of the warm-up is kept");
  assert.equal(M.passLatencyGrid(row()), null, "no pass detail: no grid");
});

test("per-second grid is percentiles over time, empty when no per-second data was saved", () => {
  const res = row({ lat_per_s: [{ s: 0, ops: 10, mean_us: 100, p50_us: 90, p99_us: 300, p999_us: 0 }, { s: 1, ops: 12, mean_us: 110, p50_us: 95, p99_us: 310, p999_us: 500 }] });
  const g = M.secondLatencyGrid(res);
  assert.deepEqual(g.colLabels, ["0", "1"]);
  assert.deepEqual(g.rowLabels, ["p50", "p99", "p99.9"]);
  assert.equal(g.values[2][0], null);
  assert.equal(M.secondLatencyGrid(row()), null);
});

test("IOPS matrix has block-size rows, read-share columns, and an empty cell where a test was not run", () => {
  const rows = [row({ iops: 1000 }), row({ read_pct: 0, iops: 500 }), row({ bs: 8192, iops: 700, read_pct: 100 })];
  const m = M.iopsMatrix(rows);
  assert.deepEqual(m.rds, [100, 0]);
  assert.equal(m.labels.length, 2);
  assert.equal(m.cells[1][0], 700);
  assert.equal(m.cells[1][1], null, "8K at 0% read was not run");
});

test("microseconds: zero or missing is an en dash, never 0 µs", () => {
  assert.equal(M.fmtMicros(0), "–");
  assert.equal(M.fmtMicros(null), "–");
  assert.equal(M.fmtMicros(1500), "1.50 ms");
});

test("report for one run is one self-contained document: inline style, no remote asset, no script", () => {
  const html = R.buildAnalysisReportHtml({ runA, runB: null, res: null, gate: sameDefinitionGate, deltasVisible: false, generatedAt: "2026-12-15T00:00:00.000Z" });
  assert.match(html, /^<!DOCTYPE html>/);
  assert.match(html, /<style>/);
  assert.ok(!/<link\b/i.test(html), "no link element");
  assert.ok(!/<script\b/i.test(html), "no script");
  assert.ok(!/src=["']?https?:/i.test(html), "no remote src");
  assert.ok(!/https?:\/\//i.test(html), "no remote URL anywhere");
  assert.ok(!html.includes("undefined") && !html.includes("NaN"), "no undefined or NaN");
  for (const r of runA.results) assert.ok(html.includes(P.escapeHtml(r.name)), `row ${r.name} is named`);
});

test("hostile strings in every field the report renders are escaped, never raw", () => {
  const evil = JSON.parse(JSON.stringify(runA));
  evil.label = HOSTILE;
  evil.drive = HOSTILE;
  evil.drive_model = HOSTILE;
  evil.app_version = HOSTILE;
  evil.os_build = HOSTILE;
  evil.results[0].name = HOSTILE;
  evil.results[0].flags = [HOSTILE];
  const bEvil = JSON.parse(JSON.stringify(runB));
  bEvil.results[0].name = HOSTILE;
  const hostileGate = gateFor([{ field: HOSTILE, kind: "setting", a: HOSTILE, b: "other" }]);
  const html = R.buildAnalysisReportHtml({ runA: evil, runB: bEvil, res: evil.results[0], gate: hostileGate, deltasVisible: false, generatedAt: HOSTILE });
  assert.ok(!html.includes("<script>alert"), "script tag never raw");
  assert.ok(!html.includes("<img src=x"), "img tag never raw");
  assert.ok(!html.includes('"><img'), "attribute break never raw");
  assert.ok(html.includes("&lt;script&gt;alert"), "script tag shows escaped");
});

test("withheld deltas are said so in the report, and a visible delta is never shown as withheld", () => {
  const withheld = R.buildAnalysisReportHtml({ runA, runB, res: null, gate: sameDefinitionGate, deltasVisible: false, generatedAt: "t" });
  assert.ok(withheld.includes("withheld"));
  const gate = gateFor([{ field: "pattern", kind: "setting", a: "random", b: "zero" }]);
  const mismatch = R.buildAnalysisReportHtml({ runA, runB, res: null, gate, deltasVisible: false, generatedAt: "t" });
  assert.ok(mismatch.includes("Not like for like"), "gate title shown");
  assert.ok(mismatch.includes("Deltas are withheld"), "the gate notice is shown");
  const allowed = R.buildAnalysisReportHtml({ runA, runB, res: null, gate: sameDefinitionGate, deltasVisible: true, generatedAt: "t" });
  assert.ok(!allowed.includes("Deltas are withheld"));
});

test("the view and the report read the same compare model; the view uses the shared ChartExport and no ad hoc download", () => {
  const view = readFileSync(root + "src/components/AnalysisView.tsx", "utf8");
  assert.match(view, /import \{ ChartExport \} from "\.\/ChartExport"/, "shared ChartExport imported");
  assert.match(view, /<ChartExport title=\{exportBase\} items=\{analysisExportItems\}/, "export block renders the shared ChartExport with the Analysis formats");
  assert.ok(!/<ExportMenu\b/.test(view), "the view does not build its own ExportMenu");
  assert.ok(!/Export PNG-in-SVG<\/button>|>\s*Export PNG\s*<\/button>/.test(view), "no bare export buttons remain");
  assert.ok(!view.includes("downloadBlob"), "no local download helper");
  assert.match(view, /compareModel\(runA\.results, runB\.results/, "compare table reads compareModel");
  assert.match(view, /buildAnalysisReportHtml\(/, "HTML report built from the view");
});

test("a row without a result is an empty cell of the IOPS matrix, not zero", () => {
  const r = { name: "x", bs: 4096, qd: 1, threads: 1, seq: false, read_pct: 100, flags: [] };
  const m = M.iopsMatrix([{ ...r, iops: 0, flags: ["no_io_completed"] }, { ...r, bs: 8192, iops: 500 }]);
  assert.deepEqual(m.cells, [[null], [500]]);
});
