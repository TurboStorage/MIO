import "./tsResolve.mjs";
import test from "node:test";
import assert from "node:assert/strict";
const { importFile } = await import("../../src/import/index.ts");
const { rankRows, rowsOfImportedRun } = await import("../../src/charts/compare.ts");
const { buildAnalysisReportHtml } = await import("../../src/export/analysisReport.ts");
const row = { name: "Read", bs: 4096, qd: 1, threads: 1, seq: true, read_pct: 100, iops: 100, mbps: 409600, ops_r: 100, ops_w: 0, hist: [0,100], p99_us: 3, flags: ["host_limited"] };
const run = { schema_version: 3, format_version: 2, id: 87654321, when: 1700000000000, drive: "/private/path-token", drive_model: "Example", label: "Read", app_version: "0.1.1", status: "completed", results: [row] };
const read = x => importFile("saved.json", JSON.stringify(x));
test("native JSON retains bytes per second, units, flags and measured counts", () => {
  const result = read(run);
  assert.equal(result.tool, "mapio");
  assert.equal(result.speed_unit, "bytes_per_second");
  assert.equal(result.rows[0].mbps, 409600);
  assert.equal(result.rows[0].ios, 100);
  assert.equal(result.rows[0].p99_us, 3);
  assert.deepEqual([...rankRows(rowsOfImportedRun(result)).values()], [null]);
  assert.match(result.notes.join(" "), /host_limited/);
  assert.doesNotMatch(JSON.stringify(result), /path-token/);
});
test("unsupported, empty or malformed native results fail with a named error", () => {
  for (const patch of [{schema_version:4},{format_version:3},{results:[]},{results:[null]},{results:[{...row,qd:-1}]},{results:[{...row,hist:["1"]}]}]) {
    assert.throws(() => read({...run,...patch}), /saved.json/);
  }
});
test("analysis report omits the run identifier and target path", () => {
  const html = buildAnalysisReportHtml({runA:run,runB:null,res:null,generatedAt:"test"});
  assert.doesNotMatch(html,/path-token|87654321/);
  assert.match(html,/Example/);
});
