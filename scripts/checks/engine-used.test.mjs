import { test } from "node:test";
import assert from "node:assert/strict";
import "./tsResolve.mjs";

const { engineUsed } = await import("../../src/engineUsed.ts");
const { buildRunMarkdown } = await import("../../src/export/runReports.ts");
const { buildAnalysisReportHtml } = await import("../../src/export/analysisReport.ts");
const { passRows, PASS_CSV_HEADERS } = await import("../../src/runExport.ts");
const { buildPtsHtml } = await import("../../src/resultProvenance.ts");
const { driftAssessment, reproductionCapsule } = await import("../../src/storageInsights.ts");

const pass = { warmup: false, start_ms: 0, end_ms: 1000, secs: 1, mbps: 1, iops: 1, bytes_r: 1, bytes_w: 0, traffic_r: 1, traffic_w: 0, ops_r: 1, ops_w: 0, lat_avg_us: 1, p50_us: 1, p99_us: 1, p9999_us: 1, p99999_us: 1, max_us: 1, flags: [], series_ms: 100, series: [] };
const row = (engine) => ({ name: `row ${engine}`, bs: 4096, qd: 32, threads: 1, seq: false, read_pct: 100, mbps: 1, iops: 1, lat_avg_us: 1, p99_us: 1, p999_us: 1, p9999_us: 1, max_us: 1, ops_r: 1, ops_w: 0, flags: [], engine, pass_detail: [pass] });
// The run asked for one engine; its rows say what really ran, one of them after a fallback.
const run = { label: "r", drive: "X:", when: 1, size_mb: 1, secs: 1, status: "completed", io_engine: "io_uring", results: [row("pread_fallback"), row("sync")], manifest: { schema: 3, engine: { value: "pread_fallback, sync", reason: null } } };

test("the engine named is the one that ran, fallbacks included", () => {
  assert.equal(engineUsed(run), "pread_fallback, sync");
  assert.equal(engineUsed({ results: [], manifest: run.manifest }), "pread_fallback, sync");
  assert.equal(engineUsed({ results: [] }), "not recorded");
});

test("both reports and the pass table name it", () => {
  const md = buildRunMarkdown(run);
  assert.match(md, /I\/O engine used: pread_fallback, sync/);
  assert.match(md, /\| row pread_fallback \| pread_fallback \|/);
  const html = buildAnalysisReportHtml({ runA: run, runB: { ...run, results: [row("iocp")] }, res: null, gate: { status: "match", mustAcknowledge: false, title: "", summary: "", blocking: [], unverified: [], context: [] }, deltasVisible: false, generatedAt: "t" });
  assert.match(html, /<th>I\/O engine used<\/th><td>pread_fallback, sync<\/td>/);
  assert.match(html, /<th>I\/O engine used<\/th><td>iocp<\/td>/);
  assert.equal(PASS_CSV_HEADERS.at(-1), "engine");
  assert.equal(passRows(run)[0].at(-1), "pread_fallback");
});

const word = (value) => ({ value, reason: null });
const recorded = { ...run, manifest: { ...run.manifest, driver: word("StorNVMe, classic"), driver_version: word("10.0.1.2"), filters: word("volsnap (backup)") } };

test("the PTS report and the analysis report carry the engine, driver, version and filters", () => {
  const pts = buildPtsHtml(recorded);
  assert.match(pts, /<b>I\/O engine used:<\/b> pread_fallback, sync/);
  assert.match(pts, /<td>row sync<\/td><td>sync<\/td>/);
  const analysis = buildAnalysisReportHtml({ runA: recorded, runB: null, res: null, gate: { status: "match", mustAcknowledge: false, title: "", summary: "", blocking: [], unverified: [], context: [] }, deltasVisible: false, generatedAt: "t" });
  for (const html of [pts, analysis]) for (const word of ["StorNVMe, classic", "10.0.1.2", "volsnap (backup)"]) assert.ok(html.includes(word), word);
  assert.match(buildPtsHtml(run), /<b>Storage driver:<\/b> not recorded/);
});

test("the capsule and the drift history go by the engine that ran, not the one asked for", () => {
  assert.equal(reproductionCapsule(run).run.settings.engine, "pread_fallback, sync");
  const at = (when, engine) => ({ ...run, id: `run${when}`, when, drive_serial_hash: "0123456789ab", manifest: { fs_type: word("NTFS") }, results: [{ ...row(engine), name: "same", test_spec: { name: "same" } }] });
  const history = [at(1, "pread_fallback"), at(2, "pread_fallback"), at(3, "pread_fallback")];
  const ran = at(4, "io_uring");
  assert.equal(driftAssessment(ran, ran.results[0], history).sampleCount, 0);
  const same = at(5, "pread_fallback");
  assert.equal(driftAssessment(same, same.results[0], history).sampleCount, 3);
});

test("the comparison on screen names the engine of each run", async () => {
  const { readFile } = await import("node:fs/promises");
  const view = await readFile(new URL("../../src/components/AnalysisView.tsx", import.meta.url), "utf8");
  assert.match(view, /Run A engine: \{engineUsed\(runA\)\} · Run B engine: \{engineUsed\(runB\)\}/);
});
