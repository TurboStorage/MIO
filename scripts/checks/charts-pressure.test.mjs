import "./tsResolve.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import ts from "typescript";
import { latencyBudgetCompliance, latencyPressurePoints, matchPressureCurves } from "../../src/charts/pressure.ts";

async function loadPressureViewHelpers(...names) {
  const source = await readFile(new URL("../../src/components/charts/LatencyPressureView.tsx", import.meta.url), "utf8");
  const file = ts.createSourceFile("LatencyPressureView.tsx", source, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
  const declarations = file.statements.filter((node) =>
    (ts.isFunctionDeclaration(node) && node.name && names.includes(node.name.text))
      || (ts.isVariableStatement(node) && node.declarationList.declarations.some((decl) => ts.isIdentifier(decl.name) && decl.name.text === "PERCENTILE_LABELS")));
  const output = ts.transpileModule(declarations.map((node) => node.getText(file)).join("\n"), {
    compilerOptions: { module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ES2022 },
  }).outputText;
  return import(`data:text/javascript;charset=utf-8,${encodeURIComponent(output)}`);
}

const row = (name, values = {}) => ({
  name, pre: false, iops: 700, ops_r: 600, ops_w: 100, qd_device: 3.5,
  p50_us: 20, p99_us: 100, p999_us: 250,
  ...values,
});

test("paced points use offered load and retain the pressure accounting basis", () => {
  const [point] = latencyPressurePoints([row("paced", {
    pressure: {
      offered_iops: 1000, arrivals_scheduled: 1100, arrivals_attempted: 1080, arrivals_issued: 1050,
      completions: 1000, failures: 3, late: 40, unserved: 10,
      achieved_iops: 910, latency_basis: "intended_time",
    },
  })]);
  assert.equal(point.x, 1000);
  assert.equal(point.offered, 1000);
  assert.equal(point.achieved, 910);
  assert.equal(point.completed, 1000);
  assert.equal(point.scheduled, 1100);
  assert.equal(point.issued, 1050);
  assert.equal(point.attempted, 1080);
  assert.equal(point.late, 40);
  assert.equal(point.unserved, 10);
  assert.equal(point.failures, 3);
  assert.equal(point.inflight, 3.5);
  assert.equal(point.latencyBasis, "intended_time");
});

test("uncapped rows use achieved IOPS and legacy rows have no fabricated arrival accounting", () => {
  const [point] = latencyPressurePoints([row("sweep", { pressure: { achieved_iops: 650, latency_basis: "submit_time" } })]);
  assert.equal(point.x, 650);
  assert.equal(point.offered, null);
  assert.equal(point.scheduled, null);
  assert.equal(point.latencyBasis, "submit_time");
});

test("preparation rows are excluded and points sort by measured load", () => {
  const points = latencyPressurePoints([
    row("high", { pressure: { offered_iops: 2000 } }),
    row("prepare", { pre: true, pressure: { offered_iops: 1 } }),
    row("low", { pressure: { offered_iops: 1000 } }),
  ]);
  assert.deepEqual(points.map((point) => point.result.name), ["low", "high"]);
});

test("pass pressure uses same-pass latency and never pairs a pass with row-median latency", () => {
  const [point] = latencyPressurePoints([row("repeat", {
    p50_us: 900, p99_us: 1900, p999_us: 2900,
    pass_detail: [
      { warmup: true, iops: 999, p50_us: 1, p99_us: 2, p999_us: 3, pressure: { offered_iops: 5000 } },
      { warmup: false, iops: 450, p50_us: 40, p99_us: 120, p999_us: 300, ops_r: 11000, ops_w: 1000, qd_device: 2.25, pressure: { offered_iops: 600, completions: 12000, arrivals_scheduled: 12100, arrivals_attempted: 12090, arrivals_issued: 12080, late: 15, unserved: 10, latency_basis: "submit_time" } },
    ],
  })]);
  assert.equal(point.label, "repeat · pass 1");
  assert.equal(point.x, 600);
  assert.equal(point.achieved, 450);
  assert.equal(point.p50, 40);
  assert.equal(point.p99, 120);
  assert.equal(point.p999, 300);
  assert.equal(point.completed, 12000);
  assert.equal(point.inflight, 2.25);
  assert.equal(point.latencyBasis, "submit_time");
});

test("latency budget uses due-window completions and all scheduled arrivals as denominator", () => {
  const [point] = latencyPressurePoints([row("paced budget", {
    pressure: {
      offered_iops: 1000, arrivals_scheduled: 10000, arrivals_attempted: 10000,
      arrivals_issued: 10000, arrival_completions: 10000,
      arrival_latency: { ops: 10000, hist64: [[32, 9900], [64, 100]] },
      achieved_iops: 900, latency_basis: "intended_time",
    },
  })]);
  assert.equal(latencyBudgetCompliance(point, 2)?.scheduled, 10000);
  assert.equal(point.hist[4], 9900, "64-per-octave histogram is folded into the displayed 8-per-octave grid by bucket index");
  assert.equal(latencyBudgetCompliance(point, 2)?.fraction, 0.99);
  assert.equal(latencyBudgetCompliance(point, 2)?.sampleSufficient, true);
  assert.equal(latencyBudgetCompliance(point, 2)?.meets, false);
  assert.equal(latencyBudgetCompliance(point, 2.1)?.fraction, 1);
  assert.equal(latencyBudgetCompliance(point, 2.1)?.meets, true);
  const [samplePoor] = latencyPressurePoints([row("sample poor", { pressure: { offered_iops: 1000, arrivals_scheduled: 9000, arrival_latency: { ops: 9000, hist64: [[32, 9000]] } } })]);
  assert.equal(latencyBudgetCompliance(samplePoor, 2.1)?.sampleSufficient, false);
  assert.equal(latencyBudgetCompliance(samplePoor, 2.1)?.meets, false);
});

test("pressure view percentiles extend to p99.99 and p99.999 only when tail sample counts support them", () => {
  const [poor] = latencyPressurePoints([row("poor tail", { ops_r: 99999, ops_w: 0, pass_detail: [{ warmup: false, iops: 700, p50_us: 20, p99_us: 100, p999_us: 250, p9999_us: 40, p99999_us: 50, ops_r: 99999, pressure: { offered_iops: 1000, completions: 99999, arrival_latency: { ops: 99999, hist64: [[12, 99999]] } } }] })]);
  assert.equal(poor.p9999, 0);
  assert.equal(poor.p99999, 0);
  const [deep] = latencyPressurePoints([row("deep tail", { ops_r: 1_000_000, ops_w: 0, pass_detail: [{ warmup: false, iops: 700, p50_us: 20, p99_us: 100, p999_us: 250, ops_r: 1_000_000, pressure: { offered_iops: 1000, completions: 1_000_000, arrival_latency: { ops: 1_000_000, hist64: [[12, 999_999], [18, 1]] } } }] })]);
  assert.ok(deep.p9999 > 0);
  assert.ok(deep.p99999 > 0);
  assert.ok(deep.p99999 >= deep.p9999);
});

test("two-run pressure overlays keep only matched workload, offered load, timing basis, and actual window duration", () => {
  const makeRun = (name, rows) => rows.map(({ offered, basis = "intended_time", duration = 30000 }) => ({
    ...row(name, { seq: false, bs: 4096, read_pct: 70, qd: 32, threads: 4 }),
    pass_detail: [{ warmup: false, iops: offered * 0.9, p50_us: 30, p99_us: 100, p999_us: 250, start_ms: 1000, end_ms: 1000 + duration,
      pressure: { offered_iops: offered, arrivals_scheduled: 30000, achieved_iops: offered * 0.9, latency_basis: basis } }],
  }));
  const a = latencyPressurePoints(makeRun("A", [{ offered: 1000 }, { offered: 2000 }]));
  const b = latencyPressurePoints(makeRun("B", [{ offered: 1000, duration: 29900 }, { offered: 2000, duration: 32000 }, { offered: 3000, basis: "submit_time" }]));
  const key = a[0].workloadKey;
  const matched = matchPressureCurves(a, b, key);
  assert.deepEqual(matched.matchedLoads, [1000]);
  assert.deepEqual(matched.excludedLoads, [2000]);
  assert.deepEqual(matched.a.map((point) => point.x), [1000]);
  assert.deepEqual(matched.b.map((point) => point.x), [1000]);
});

test("comparison enables deep percentile series when only run B has enough tail samples", async () => {
  const { pressurePercentileFields } = await loadPressureViewHelpers("pressurePercentileFields");
  const fields = pressurePercentileFields(
    [{ p9999: 0, p99999: 0 }],
    [{ p9999: 12_000, p99999: 14_000 }],
  );
  assert.deepEqual(fields, ["p50", "p99", "p999", "p9999", "p99999"]);
  assert.deepEqual(pressurePercentileFields([{ p9999: 0, p99999: 0 }], []), ["p50", "p99", "p999"]);
});

test("SVG legend and provenance include percentile keys, A/B styles, budget, units and source run context", async () => {
  const { pressureExportLegend, pressureExportProvenance } = await loadPressureViewHelpers("pressureExportLegend", "pressureExportProvenance");
  const legend = pressureExportLegend(["p50", "p99", "p999", "p9999"], "A <drive>", "B & drive", 250, { p50: "#00ffff", _text: "#141722" });
  assert.match(legend, /Latency percentiles \(µs\)/);
  assert.match(legend, />p99\.99</);
  assert.match(legend, /stroke="#00ffff"/);
  assert.match(legend, /A solid · A &lt;drive&gt;/);
  assert.match(legend, /stroke-dasharray="5 3"/);
  assert.match(legend, /B dashed · B &amp; drive/);
  assert.match(legend, /Selected arrival budget: 250 µs/);
  assert.match(legend, /fill="#141722"/);

  const run = { id: 12, label: "MapIO run", drive: "E18 serial-123", app_version: "0.1.0", when: Date.UTC(2026, 11, 4) };
  const comparisonRun = { ...run, id: 13, label: "DiskSpd run", drive: "E18 serial-456" };
  const provenance = pressureExportProvenance(run, "RND 4K QD32 T4 70% read", comparisonRun, 250, 800_000);
  assert.match(provenance.title, /run 12.*E18 serial-123.*0\.1\.0.*2026-12-04/);
  assert.match(provenance.title, /compared with run 13.*DiskSpd run.*E18 serial-456/);
  assert.match(provenance.description, /offered IOPS.*achieved IOPS.*microseconds/);
  assert.match(provenance.description, /RND 4K QD32 T4 70% read/);
  assert.match(provenance.description, /Selected budget: 250 microseconds/);
  assert.match(provenance.description, /highest observed passing load 800,000 IOPS/);
});

test("Latency Pressure component wires comparison fields and composed SVG export metadata", async () => {
  const source = await readFile(new URL("../../src/components/charts/LatencyPressureView.tsx", import.meta.url), "utf8");
  assert.match(source, /pressurePercentileFields\(plotPoints, comparisonPlotPoints\)/);
  assert.match(source, /pressureExportProvenance\(run, workloadLabel, comparisonRun, budgetUs, highestPassingLoad\)/);
  assert.match(source, /pressureExportLegend\(percentileFields,[\s\S]*?budgetUs, colors\)/);
  assert.match(source, /serialized\.replace\("<\/svg>"/);
  assert.match(source, /lpv-export-background/);
  assert.match(source, /stroke-dasharray="5 3"/);
});

test("a row without a result is no point of the latency pressure chart", () => {
  const good = row("sweep", { pressure: { achieved_iops: 650, latency_basis: "submit_time" } });
  assert.equal(latencyPressurePoints([good]).length, 1);
  assert.equal(latencyPressurePoints([good, { ...good, flags: ["no_io_completed"] }]).length, 1);
});
