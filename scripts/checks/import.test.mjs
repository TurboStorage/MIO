// Import checks (no browser): every parser and the content sniffer in src/import, run on files in fixtures/import.
// REAL files: fio JSON on the Linux fixture (sample-linux-fio-*.json, fio 3.41 io_uring_cmd), fio JSON+ with clat_ns.bins on Windows fixture (g-fio-*),
// Iometer CSV on Windows fixture (g-iometer-*), DiskSpd text report on R: (r-diskspd-text-*), CrystalDiskMark engine text (g-/r-cdm-engine).
// More REAL files: DiskSpd 2.3 XML/text and 3DMark storage Result.xml on Windows fixture (g-diskspd-*, g-3dmark-*); on the Linux fixture
// (raw, read-only): ioping, t/io_uring, elbencho (CSV/JSON/text), xnvme perf, SSD-iq iob (sample-linux-*); db_bench, IOR, mdtest on Linux fixture
// tmpfs (linux-tmpfs-*).
// SYNTHETIC files (named synthetic-*) remain only for tools with no real file on either machine: SPDK perf, DLIO, Vdbench, PCMark 10.
// They check the parser logic only.
// Run: node --test scripts/checks/import.test.mjs
import "./tsResolve.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const I = await import("../../src/import/index.ts");
const { histTotal, uniqueImportedRuns, restoredImportedRuns, isSafePublicationUrl } = await import("../../src/charts/contracts.ts");
const fx = (n) => readFileSync(new URL(`./fixtures/import/${n}`, import.meta.url), "utf8");
const imp = (n) => I.importFile(n, fx(n));
const near = (a, b, rel = 0.01) => assert.ok(Math.abs(a - b) <= Math.abs(b) * rel + 1e-9, `${a} vs ${b}`);

function common(run, tool) {
  assert.equal(run.tool, tool);
  assert.ok(run.version.length > 0);
  assert.ok(run.rows.length > 0);
  assert.ok(run.notes.length > 0);
  for (const r of run.rows) {
    assert.ok(Number.isFinite(r.iops) && Number.isFinite(r.mbps));
    assert.ok(r.hist.length === 0 || r.hist.length === 192);
  }
}

// ---- real: fio ----
test("fio Linux fixture QD32 (real): 806k IOPS, version 3.41, no bins, fio percentiles", () => {
  const run = imp("sample-linux-fio-qd32.json");
  common(run, "fio");
  assert.equal(run.version, "fio-3.41");
  assert.equal(run.rows.length, 1);
  const r = run.rows[0];
  near(r.iops, 806499, 0.001);
  near(r.iops, 806000, 0.01); // the known ~806k
  assert.equal(r.qd, 32);
  assert.equal(r.bs, 4096);
  assert.equal(r.seq, false);
  assert.equal(r.read_pct, 100);
  assert.equal(r.hist.length, 0);
  near(r.mbps, (3225996 * 1024 / 1e6) * 1e6, 0.001);
  near(r.p50_us, 38.144, 1e-6);
  near(r.p99_us, 59.136, 1e-6);
  near(r.p999_us, 92.672, 1e-6);
  assert.equal(r.ios, 24195781);
  assert.ok(run.notes.some((n) => /plain JSON/.test(n)));
  assert.ok(run.notes.some((n) => /io_uring_cmd/.test(n)));
});

test("normalized AI suite v1 keeps metric values, validity evidence, and comparison context", () => {
  const run = imp("ai-suite-v1.json");
  assert.equal(run.tool, "ai-benchmark-suite");
  assert.equal(run.evidence.schema_version, 1);
  assert.equal(run.evidence.validity.length, 2);
  assert.equal(run.publication.locator, "Performance Results · 4K 70/30 mix · QD128");
  assert.equal(run.publication.points[0].value, 1_250_000);
  assert.equal(run.publication.points[0].comparison.link, "PCIe Gen5 x4");
  assert.equal(run.rows.length, 2);
  assert.equal(run.rows[0].metric.value, 281);
  assert.equal(run.rows[0].metric.status, "unverified", "development PDF does not provide sufficient per-metric bottleneck evidence");
  assert.equal(run.rows[0].metric.scope, undefined);
  assert.equal(run.rows[0].metric.repeats, undefined, "summary gives 3/3 but does not include repeat values");
  assert.equal(run.rows[0].comparison.timing_basis, undefined, "PDF summary does not specify a latency timing basis");
  assert.equal(run.rows[1].metric.status, "informational");
  assert.equal(run.rows[0].comparison.platform, "Z790 development rig");
  assert.throws(() => I.importFile("bad.json", JSON.stringify({ schema_version: 2, suite: "x", suite_version: "1", metrics: [{ key: "x" }] })), /unsupported AI export schema_version/);
  assert.throws(() => I.importFile("bad.json", JSON.stringify({ schema_version: 1, suite: "x", suite_version: "1", metrics: [{ name: "x", key: "iops", value: 1, unit: "IOPS", status: "drive_limited" }] })), /workload/);
});

test("normalized external result v1 retains publication evidence and satisfies structured checkpoint matching", async () => {
  const data = JSON.parse(fx("normalized-checkpoint.json"));
  data.publication = { url: "https://www.tomshardware.com/pc-components/ssds/phison-pascari-x201p-15-36tb-ssd-review/2", locator: "Checkpoint interference chart", publication: "Tom's Hardware", points: [{ name: "Published 4K 70/30 peak", key: "iops", value: 1_250_000, unit: "IOPS", locator: "Performance Results · QD128", comparison: { workload: "4 KiB random 70/30 at QD128", platform: "Tom's bench", link: "PCIe Gen5 x4" } }] };
  const run = I.importFile("normalized-checkpoint.json", JSON.stringify(data));
  assert.equal(run.tool, "normalized-run");
  assert.equal(run.evidence.schema_version, 1);
  assert.equal(run.rows[0].comparison.offered_iops, 20000);
  assert.match(run.evidence.original_json, /fixture-x201p/);
  assert.equal(run.publication.locator, "Checkpoint interference chart");
  assert.equal(run.publication.points[0].value, 1_250_000);
  const W = await import("../../src/benchmarks/reviewer-workflows.ts");
  const M = await import("../../src/benchmarks/reviewer-imports.ts");
  const baseline = W.reviewerWorkflow("toms-enterprise-full").stages.find((stage) => stage.id === "checkpoint-baseline-read");
  run.source_status = "available_verified";
  assert.equal(M.reviewerImportMatch(baseline, run).eligible, true);
  const malformed = structuredClone(data);
  delete malformed.rows[0].comparison.link;
  const incomplete = I.importFile("malformed.json", JSON.stringify(malformed));
  incomplete.source_status = "available_verified";
  assert.equal(M.reviewerImportMatch(baseline, incomplete).eligible, false, "missing PCIe link context blocks checkpoint phase attachment");
  const invalidPublication = structuredClone(data);
  invalidPublication.publication.points[0].comparison = [];
  assert.throws(() => I.importFile("bad-publication.json", JSON.stringify(invalidPublication)), /publication point 1.comparison must be an object/);
});

test("AI exports require bottleneck evidence and scope before a drive-limited claim", () => {
  const original = JSON.parse(fx("ai-suite-v1.json"));
  original.metrics[0].status = "drive_limited";
  original.metrics[0].scope = "single_rig";
  original.metrics[0].evidence = "drive busy 100%; CPU 22%";
  const noEvidence = structuredClone(original);
  delete noEvidence.metrics[0].evidence;
  assert.throws(() => I.parseAiSuiteExport(JSON.stringify(noEvidence), "no-evidence.json"), /needs bottleneck evidence and scope/);
  const noScope = structuredClone(original);
  delete noScope.metrics[0].scope;
  assert.throws(() => I.parseAiSuiteExport(JSON.stringify(noScope), "no-scope.json"), /needs bottleneck evidence and scope/);
});

test("AI exports retain failed metrics without inventing a numeric value", async () => {
  const data = JSON.parse(fx("ai-suite-v1.json"));
  data.metrics.push({ name: "failed run", key: "latency_p99", unit: "ms", status: "failed", failures: ["runner exited with code 7"], workload: "cold load" });
  const run = I.parseAiSuiteExport(JSON.stringify(data), "failed.json");
  const failed = run.rows.at(-1).metric;
  assert.equal(failed.status, "failed");
  assert.equal(failed.value, undefined);
  assert.deepEqual(failed.failures, ["runner exited with code 7"]);
  const C = await import("../../src/charts/compare.ts");
  assert.equal(C.metricOf(C.rowsOfImportedRun(run).at(-1), "iops"), null, "failed metrics are never ranked as measurements");
});

test("AI exports validate safe URLs and bounded optional values", () => {
  const original = JSON.parse(fx("ai-suite-v1.json"));
  const jsUrl = structuredClone(original);
  jsUrl.publication.url = "javascript:alert(1)";
  assert.throws(() => I.parseAiSuiteExport(JSON.stringify(jsUrl), "unsafe-url.json"), /safe HTTPS URL/);
  const badWindow = structuredClone(original);
  badWindow.metrics[0].window_s = -1;
  assert.throws(() => I.parseAiSuiteExport(JSON.stringify(badWindow), "bad-window.json"), /window_s must be between 0 and one year/);
  const badLink = structuredClone(original);
  badLink.link = 4;
  assert.throws(() => I.parseAiSuiteExport(JSON.stringify(badLink), "bad-link.json"), /link must be a non-empty string/);
  const badReference = structuredClone(original);
  badReference.publication.points[0].comparison.platform = [];
  assert.throws(() => I.parseAiSuiteExport(JSON.stringify(badReference), "bad-reference-context.json"), /publication point 1 comparison.platform/);
  const invalidReferenceValue = structuredClone(original);
  invalidReferenceValue.publication.points[0].value = "1.25M";
  assert.throws(() => I.parseAiSuiteExport(JSON.stringify(invalidReferenceValue), "bad-reference-value.json"), /needs a bounded name/);
  const longRepeats = structuredClone(original);
  longRepeats.metrics[0].repeats = new Array(1001).fill(1);
  assert.throws(() => I.parseAiSuiteExport(JSON.stringify(longRepeats), "many-repeats.json"), /repeats must be at most/);
  assert.throws(() => I.parseAiSuiteExport(" ".repeat(10 * 1024 * 1024 + 1), "oversize.json"), /exceeds/);
});

test("normalized AI and external imports reject malformed nested evidence instead of accepting it as comparable", () => {
  const ai = JSON.parse(fx("ai-suite-v1.json"));
  const badFailures = structuredClone(ai);
  badFailures.metrics[1].failures = ["", 4];
  assert.throws(() => I.parseAiSuiteExport(JSON.stringify(badFailures), "bad-failures.json"), /failures must be an array/);
  const failedWithValue = structuredClone(ai);
  failedWithValue.metrics.push({ name: "contradictory failure", key: "score", value: 0, unit: "points", status: "failed", workload: "load", failures: ["runner exited"] });
  assert.throws(() => I.parseAiSuiteExport(JSON.stringify(failedWithValue), "failed-with-value.json"), /cannot include a value/);
  const invalidRepeat = structuredClone(ai);
  invalidRepeat.metrics[0].repeats = [1, -2, 3];
  assert.throws(() => I.parseAiSuiteExport(JSON.stringify(invalidRepeat), "negative-repeat.json"), /non-negative finite numbers/);

  const normalized = JSON.parse(fx("normalized-checkpoint.json"));
  const badMetric = structuredClone(normalized);
  badMetric.rows[0].metric = { key: "score", value: 2, unit: "points", status: "drive_limited" };
  assert.throws(() => I.importFile("bad-metric.json", JSON.stringify(badMetric)), /needs bottleneck evidence and scope/);
  const arrayContext = structuredClone(normalized);
  arrayContext.rows[0].comparison = [];
  assert.throws(() => I.importFile("array-context.json", JSON.stringify(arrayContext)), /comparison must be an object/);
  const invalidPercentile = structuredClone(normalized);
  invalidPercentile.rows[0].p99_us = "fast";
  assert.throws(() => I.importFile("invalid-percentile.json", JSON.stringify(invalidPercentile)), /p99_us must be a non-negative finite number/);
  const malformedNotes = structuredClone(normalized);
  malformedNotes.notes = ["ok", null];
  assert.throws(() => I.importFile("malformed-notes.json", JSON.stringify(malformedNotes)), /notes must be an array/);
});

test("unsafe publication URLs from older stored imports are never linkable", () => {
  const run = imp("ai-suite-v1.json");
  const stored = { ...run, publication: { ...run.publication, url: "javascript:alert(1)" } };
  assert.equal(isSafePublicationUrl(stored.publication.url), false);
  stored.publication.url = "https://user:password@example.com/review";
  assert.equal(isSafePublicationUrl(stored.publication.url), false);
  stored.publication.url = "https://example.com/review";
  assert.equal(isSafePublicationUrl(stored.publication.url), true);
});

test("import identity prevents duplicate evidence but keeps distinct same-name files", () => {
  const run = imp("ai-suite-v1.json");
  const duplicate = { ...run, source_digest: "sha256:abc" };
  const sameBytesAgain = { ...run, source_file: "renamed.json", source_digest: "sha256:abc" };
  const differentSameName = { ...run, source_digest: "sha256:def" };
  const result = uniqueImportedRuns([duplicate], [sameBytesAgain, differentSameName]);
  assert.equal(result.duplicates.length, 1);
  assert.equal(result.added.length, 1);
  const legacyDuplicates = uniqueImportedRuns([], [run, { ...run }]);
  assert.equal(legacyDuplicates.added.length, 1);
  assert.equal(legacyDuplicates.duplicates.length, 1, "older imports without digests are deduplicated by normalized evidence fingerprint");
  assert.deepEqual(restoredImportedRuns([], [run]), [], "an empty durable list is authoritative over stale local data");
  assert.equal(restoredImportedRuns(null, [run]).length, 1, "no durable value falls back to legacy data");
});

test("fio Linux fixture QD1 (real): 74.6k IOPS", () => {
  const run = imp("sample-linux-fio-qd1.json");
  const r = run.rows[0];
  near(r.iops, 74553, 0.001);
  near(r.iops, 74600, 0.01);
  assert.equal(r.qd, 1);
  assert.equal(r.ios, 2236670);
});

test("fio JSON+ on Windows fixture (real): bins merge into 8 per octave and keep the total", () => {
  // The Q16/T16 file has one entry per clone (16 jobs, no group_reporting): they are summed into one row.
  for (const [n, qd, thr, jobs] of [
    ["sample-win-fio-rnd4k-q1-read.json", 1, 1, 1],
    ["sample-win-fio-rnd4k-q16t16-read.json", 16, 16, 16],
  ]) {
    const run = imp(n);
    common(run, "fio");
    assert.equal(run.version, "fio-3.43");
    assert.equal(run.rows.length, 1);
    const r = run.rows[0];
    const j = JSON.parse(fx(n));
    assert.equal(j.jobs.length, jobs);
    const total = j.jobs.reduce((s, x) => s + Object.values(x.read.clat_ns.bins).reduce((a, c) => a + c, 0), 0);
    assert.equal(total, j.jobs.reduce((s, x) => s + x.read.total_ios, 0));
    assert.equal(r.hist.length, 192);
    assert.equal(histTotal(r.hist), total);
    assert.equal(r.ios, total);
    assert.equal(r.qd, qd);
    assert.equal(r.threads, thr);
    near(r.iops, j.jobs.reduce((s, x) => s + x.read.iops, 0), 1e-9);
    // p50 from fio's list lands inside the bucket the histogram puts its median in
    let acc = 0, med = -1;
    for (let i = 0; i < 192; i++) { acc += r.hist[i]; if (acc >= total / 2) { med = i; break; } }
    assert.ok(Math.abs(Math.log2(r.p50_us) * 8 - med) < 9, `p50 ${r.p50_us} vs bucket ${med}`);
    assert.ok(run.notes.some((x) => /64 bins per octave/.test(x) && /8-per-octave/.test(x)));
    assert.ok(run.notes.some((x) => /clat_ns/.test(x)));
  }
});

test("fio: errors are clear", () => {
  assert.throws(() => I.importFile("x.json", '{"a":1}'), /not recognised/);
  assert.throws(() => I.parseFio("{bad", "x.json"), /does not parse/);
  assert.throws(() => I.parseFio('{"fio version":"fio-3","jobs":[]}', "x.json"), /no job/);
});

// ---- real: Iometer ----
test("Iometer CSV on Windows fixture (real)", () => {
  const q1 = imp("sample-win-iometer-rnd4k-q1-read.csv");
  common(q1, "iometer");
  assert.equal(q1.version, "1.1.0");
  assert.equal(q1.rows.length, 3, "the complete three-pass Iometer export is retained");
  const r = q1.rows[0];
  near(r.iops, 18998.792356, 1e-9);
  near(r.mbps, (77.819053) * 1e6, 1e-9);
  near(r.lat_avg_us, 52.534, 1e-6);
  assert.equal(r.bs, 4096);
  assert.equal(r.read_pct, 100);
  assert.equal(r.seq, false);
  assert.equal(r.ios, 95280);
  assert.equal(r.hist.length, 0);
  const q16 = imp("sample-win-iometer-rnd4k-q16t16-read.csv");
  assert.equal(q16.rows.length, 3, "all repeated Iometer result sections/passes are retained");
  assert.deepEqual(q16.rows.map((row) => row.iops), [924805.262034, 924240.643257, 873477.425531]);
  assert.ok(q16.rows.every((row, index) => row.name.endsWith(`[result section ${index + 1}]`)));
  assert.ok(q16.rows.every((row) => row.threads === 16 && row.qd === 16 && row.bs === 4096 && row.read_pct === 100));
  assert.ok(q16.notes.some((x) => /all 3 result sections/.test(x)));
  assert.throws(() => I.parseIometer("nothing", "a.csv"), /not an Iometer/);
});

// ---- real: DiskSpd text, CrystalDiskMark ----
test("DiskSpd text report on R: (real)", () => {
  const run = imp("r-diskspd-text-4k-q1-read.txt");
  common(run, "diskspd");
  assert.match(run.version, /unknown/);
  assert.equal(run.rows.length, 1);
  const r = run.rows[0];
  assert.equal(r.ios, 248624);
  assert.equal(r.bs, 4096);
  assert.equal(r.qd, 1);
  assert.equal(r.threads, 1);
  assert.equal(r.seq, false);
  near(r.iops, 49605.85, 0.01);
  near(r.mbps, (1018363904 / 1e6 / 5.01) * 1e6, 0.001);
  near(r.lat_avg_us, 20, 1e-9);
  near(r.p50_us, 16, 1e-9);
  near(r.p99_us, 63, 1e-9);
  near(r.p999_us, 252, 1e-9);
  assert.equal(r.hist.length, 0);
  assert.ok(run.when_ms > 0);
});

test("CrystalDiskMark engine text on Windows fixture and R: (real)", () => {
  const g = imp("sample-win-cdm-engine.txt");
  common(g, "crystaldiskmark");
  assert.equal(g.version, "9.0.3 x64");
  assert.equal(g.rows.length, 8);
  const r0 = g.rows[0];
  assert.equal(r0.bs, 1048576);
  assert.equal(r0.qd, 8);
  assert.equal(r0.seq, true);
  near(r0.mbps, (7361.538 ) * 1e6, 1e-9);
  near(r0.iops, 7020.5, 1e-9);
  near(r0.lat_avg_us, 1139, 1e-9);
  assert.equal(r0.read_pct, 100);
  const w = g.rows[4];
  assert.equal(w.read_pct, 0);
  assert.equal(w.bs, 1048576);
  const rnd = g.rows.find((r) => r.threads === 16 && r.read_pct === 100);
  assert.equal(rnd.bs, 4096);
  near(rnd.iops, 930281.0, 1e-9);
  const rr = imp("r-cdm-engine.txt");
  assert.ok(rr.rows.length >= 2);
  near(rr.rows[0].iops, 261068.8, 1e-9);
});

// ---- real: DiskSpd 2.3 XML and text, 3DMark storage Result.xml on Windows fixture (serial FIXTURE-RAW-SERIAL-01.) ----
test("DiskSpd 2.3 XML on Windows fixture (real): QD1 and QD32 4k random read, counts and the percentile table", () => {
  const a = imp("sample-win-diskspd-xml-rnd4k-q1-read.xml");
  common(a, "diskspd");
  assert.equal(a.version, "2.3.0");
  assert.equal(a.rows.length, 1);
  const r = a.rows[0];
  assert.equal(r.ios, 180925); // <IOCount>
  near(r.iops, 18092.5, 1e-9); // 180925 / TestTimeSeconds 10.00
  near(r.mbps, (741068800 / 1e6 / 10.0) * 1e6, 1e-9); // <BytesCount>
  assert.equal(r.bs, 4096);
  assert.equal(r.qd, 1);
  assert.equal(r.threads, 1);
  assert.equal(r.seq, false);
  assert.equal(r.read_pct, 100);
  near(r.lat_avg_us, 55, 1e-9); // <AverageReadLatencyMilliseconds>0.055
  near(r.p50_us, 48, 1e-9);
  near(r.p99_us, 122, 1e-9);
  near(r.p999_us, 1491, 1e-9);
  assert.equal(r.hist.length, 0);
  const b = imp("sample-win-diskspd-xml-rnd4k-q32-read.xml");
  assert.equal(b.rows[0].qd, 32);
  assert.equal(b.rows[0].ios, 2015575);
  near(b.rows[0].p999_us, 130, 1e-9);
  assert.ok(a.notes.some((n) => /percentile curve/.test(n)));
  assert.throws(() => I.parseDiskspdXml("<a/>", "a.xml"), /not DiskSpd/);
});

test("DiskSpd text on Windows fixture (real): importer vs the tool's own total line (18168.51 IOPS, 70.97 MiB/s)", () => {
  const run = imp("sample-win-diskspd-text-rnd4k-q1-read.txt");
  common(run, "diskspd");
  const r = run.rows[0];
  assert.equal(r.ios, 181794);
  near(r.iops, 18168.51, 0.001); // the tool divides by its own elapsed time; the importer by the printed test time
  near(r.mbps, (70.97 * 1.048576) * 1e6, 0.001);
  assert.equal(r.bs, 4096);
  assert.equal(r.qd, 1);
  assert.equal(r.name.startsWith("-b4K"), true); // flags only, not the exe path with spaces
});

test("3DMark Storage Result.xml on Windows fixture (real): overall bandwidth and access time win over the first per-test element", () => {
  const run = imp("sample-win-3dmark-storage-Result.xml");
  assert.equal(run.tool, "3dmark");
  assert.equal(run.rows.length, 8); // overall + 7 trace tests
  const o = run.rows[0];
  assert.match(o.name, /score 2705/);
  near(o.mbps, (460.86) * 1e6, 1e-9); // StorageBandwidthOverall (not StorageOwBandwidth 371.46)
  near(o.lat_avg_us, 66, 1e-9); // StorageAverageAccessTimeOverall (not StorageCsAverageAccessTime 108)
  const cs = run.rows.find((r) => /test Cs$/.test(r.name));
  near(cs.mbps, (2431.74) * 1e6, 1e-9);
  near(cs.lat_avg_us, 108, 1e-9);
});

// ---- real: ioping, t/io_uring, elbencho, xnvme perf, SSD-iq iob on the Linux fixture (read-only raw runs, serial FIXTURE-SERIAL-02) ----
test("ioping text (real, Linux fixture raw, -D 4k random read): warm-up request dropped, tool's own 20.4 k iops / 49.0 us avg", () => {
  const t = imp("sample-linux-ioping-rnd4k-direct.txt");
  common(t, "ioping");
  const r = t.rows[0];
  assert.equal(r.bs, 4096);
  assert.equal(r.qd, 1);
  assert.equal(histTotal(r.hist), 1999); // 2000 requests, the first is "(warmup)"
  near(r.iops, 20400, 1e-9); // "2.00 k requests completed ... 20.4 k iops"
  near(r.mbps, (79.7 * 1.048576) * 1e6, 1e-9); // "79.7 MiB/s"
  near(r.lat_avg_us, 49.0, 1e-9); // min/avg/max/mdev = 40.6 us / 49.0 us / 168.4 us
  near(r.p50_us, 43.4, 0.05);
  assert.ok(r.p99_us > r.p50_us && r.p99_us < 168.4 + 1e-9);
  assert.equal(r.p999_us, 167.1); // 1999 requests: just above the 1000 needed for p99.9
});

test("ioping -J (real, Linux fixture): per-request io objects and the stat object, times in ns", () => {
  const j = imp("sample-linux-ioping-rnd4k-direct.json");
  common(j, "ioping");
  const r = j.rows[0];
  assert.equal(r.bs, 4096);
  assert.equal(histTotal(r.hist), 1999);
  near(r.iops, 22888.758755, 1e-9); // stat.iops
  near(r.mbps, (93.752356) * 1e6, 1e-9); // stat.bps 93752356
  near(r.lat_avg_us, 43.69, 1e-9); // stat.avg 43690 ns
  assert.ok(r.p50_us > 40 && r.p50_us < 46);
});

test("ioping -R rapid mode (real, Linux fixture): summary only, block size derived from bytes / requests", () => {
  const run = imp("sample-linux-ioping-rapid.txt");
  common(run, "ioping");
  const r = run.rows[0];
  assert.equal(r.bs, 4096);
  assert.equal(r.ios, 70100);
  near(r.iops, 23500, 1e-9);
  near(r.mbps, (92.0 * 1.048576) * 1e6, 1e-9);
  near(r.lat_avg_us, 42.5, 1e-9);
  assert.equal(histTotal(r.hist), 0);
  assert.equal(r.p50_us, undefined);
});

test("t/io_uring (real, Linux fixture raw, sudo read-only open): QD1 and QD32 means of the one-second lines", () => {
  const a = imp("sample-linux-t-io_uring-qd1.txt");
  common(a, "fio-t-io_uring");
  assert.equal(a.rows[0].qd, 1);
  assert.equal(a.rows[0].bs, 4096);
  near(a.rows[0].iops, 81839.11, 1e-6); // mean of 9 lines; the tool's own "Maximum IOPS=94820" is not used
  assert.equal(a.rows[0].hist.length, 0);
  const b = imp("sample-linux-t-io_uring-qd32.txt");
  assert.equal(b.rows[0].qd, 32);
  near(b.rows[0].iops, 461243.33, 1e-6); // lines are "363.36K" ... "505.18K"
  near(b.rows[0].mbps, 1888.95 * 1e6, 1e-3);
});

test("elbencho (real, Linux fixture raw -r --rand --direct): JSON, CSV and console text agree", () => {
  const j = imp("sample-linux-elbencho-qd32.json");
  common(j, "elbencho");
  assert.equal(j.version, "3.4-1");
  const r = j.rows[0];
  assert.equal(r.qd, 32);
  assert.equal(r.bs, 4096);
  assert.equal(r.seq, false);
  assert.equal(r.read_pct, 100);
  near(r.iops, 788007, 1e-9);
  near(r.mbps, (3227.679877) * 1e6, 1e-9); // bytes/s 3227679877
  near(r.lat_avg_us, 38, 1e-9);
  near(r.p50_us, 39, 1e-9);
  near(r.p99_us, 84, 1e-9);
  assert.equal(r.ios, 7881144); // bytes 32281165824 / 4096
  assert.equal(histTotal(r.hist), r.ios); // the --lathisto buckets count every I/O
  const c = imp("sample-linux-elbencho-qd32.csv");
  common(c, "elbencho");
  near(c.rows[0].iops, 788007, 1e-9);
  near(c.rows[0].mbps, (3078 * 1.048576) * 1e6, 1e-9); // the CSV carries whole MiB/s
  assert.equal(c.rows[0].qd, 32);
  near(c.rows[0].lat_avg_us, 38, 1e-9);
  const t = imp("sample-linux-elbencho-qd32.txt");
  common(t, "elbencho");
  near(t.rows[0].iops, 788007, 1e-9);
  near(t.rows[0].p99_us, 84, 1e-9);
  assert.equal(histTotal(t.rows[0].hist), 7881144);
  const q1 = imp("sample-linux-elbencho-qd1.json");
  assert.equal(q1.rows[0].qd, 1);
  near(q1.rows[0].iops, 77119, 1e-9);
  assert.equal(histTotal(q1.rows[0].hist), q1.rows[0].ios);
});

test("xnvme perf run (real, Linux fixture /dev/ng0n1 as root, read-only): table and argument echo", () => {
  const a = imp("sample-linux-xnvmeperf-qd1.txt");
  common(a, "xnvme");
  assert.equal(a.version, "0.8.1");
  const r = a.rows[0];
  assert.equal(r.name, "/dev/ng0n1");
  near(r.iops, 84959.48, 1e-9);
  near(r.mbps, (331.87 * 1.048576) * 1e6, 1e-9);
  assert.equal(r.bs, 4096);
  assert.equal(r.qd, 1);
  assert.equal(r.seq, false);
  assert.equal(r.ios, Math.round(84959.48 * 10));
  const b = imp("sample-linux-xnvmeperf-qd32.txt");
  assert.equal(b.rows[0].qd, 32);
  near(b.rows[0].iops, 83013.46, 1e-9);
});

test("SSD-iq iob (real, Linux fixture raw, --rw=0): summary line and latency line", () => {
  const a = imp("sample-linux-ssd-iq-qd32.txt");
  common(a, "ssd-iq");
  assert.equal(a.rows.length, 2); // total and read; no all-zero write row
  near(a.rows[0].iops, 676900, 1e-9); // 0.6769 MIOPS
  near(a.rows[0].mbps, (2.582 * 1.073741824 * 1000) * 1e6, 1e-9); // 2.582 GiB/s
  const r = a.rows.find((x) => x.name === "iob read");
  near(r.lat_avg_us, 57.73, 1e-9);
  near(r.p50_us, 55, 1e-9);
  near(r.p99_us, 87, 1e-9);
  near(r.p999_us, 113, 1e-9);
  assert.equal(r.bs, 4096);
  assert.equal(r.qd, 32);
  assert.equal(a.rows[0].read_pct, 100);
  const b = imp("sample-linux-ssd-iq-qd1.txt");
  near(b.rows[0].iops, 98180, 1e-9);
  assert.equal(b.rows.find((x) => x.name === "iob read").qd, 1);
});

// ---- historical db_bench, IOR and mdtest results from tmpfs (/dev/shm) ----
test("db_bench (real, tmpfs): --histogram block under every benchmark row; ranges starting with '(' are counted", () => {
  const run = imp("linux-tmpfs-db_bench.txt");
  common(run, "db_bench");
  assert.equal(run.version, "11.13.2");
  assert.equal(run.rows.length, 2);
  const [fill, read] = run.rows;
  assert.equal(fill.name, "fillseq");
  assert.equal(read.name, "readrandom");
  assert.equal(read.read_pct, 100);
  assert.equal(histTotal(read.hist), 500000); // "Count: 500000"
  assert.equal(histTotal(fill.hist), 500000);
  assert.equal(read.ios, 500000);
  near(read.p50_us, 1.34, 1e-9);
  near(read.p99_us, 5.95, 1e-9);
  near(read.p999_us, 9.77, 1e-9);
  near(read.iops, 456141, 1e-9);
  near(read.lat_avg_us, 2.192, 1e-9);
  near(read.mbps, (50.5 * 1.048576) * 1e6, 0.06); // "50.5 MB/s" (MiB), rounded by the tool
  assert.equal(read.bs, 100);
});

test("IOR 4.0.0 text and JSON, mdtest 4.0.0 (real, tmpfs)", () => {
  const t = imp("linux-tmpfs-ior.txt");
  common(t, "ior");
  assert.equal(t.version, "IOR-4.0.0");
  assert.equal(t.rows.length, 2);
  assert.equal(t.rows[0].bs, 4096);
  assert.equal(t.rows[0].seq, true);
  near(t.rows[0].mbps, (3637 * 1.048576) * 1e6, 1e-9);
  near(t.rows[0].iops, 931357, 1e-9);
  assert.equal(t.rows[0].ios, 65536); // aggregate filesize 256 MiB / 4 KiB
  assert.equal(t.rows[1].read_pct, 100);
  near(t.rows[1].iops, 1436189, 1e-9);
  const j = imp("linux-tmpfs-ior.json");
  common(j, "ior");
  assert.equal(j.version, "4.0.0");
  assert.equal(j.rows.length, 2);
  assert.equal(j.rows[0].bs, 1048576);
  near(j.rows[0].mbps, (4648.4745 * 1.048576) * 1e6, 1e-9);
  near(j.rows[1].iops, 8370.298, 1e-9);
  const m = imp("linux-tmpfs-mdtest.txt");
  common(m, "mdtest");
  assert.equal(m.version, "mdtest-4.0.0");
  assert.equal(m.rows.length, 10); // padded names, no colon in 4.x
  const st = m.rows.find((r) => r.name === "File stat");
  near(st.iops, 1982185.255, 1e-9);
  assert.equal(m.rows[0].name, "Directory creation");
  assert.equal(m.rows[0].threads, 1);
});

// ---- synthetic (documented formats): tools with no real file on any machine ----
test("SPDK perf (synthetic): table, -L summary, -LL histogram", () => {
  const run = imp("synthetic-spdk-perf.txt");
  common(run, "spdk-perf");
  assert.equal(run.version, "24.05");
  assert.equal(run.rows.length, 1);
  const r = run.rows[0];
  near(r.iops, 806499.15, 1e-9);
  near(r.mbps, (3150.39 * 1.048576) * 1e6, 1e-9);
  near(r.lat_avg_us, 39.52, 1e-9);
  near(r.p50_us, 38.144, 1e-9);
  near(r.p99_us, 59.136, 1e-9);
  near(r.p999_us, 92.672, 1e-9);
  assert.equal(histTotal(r.hist), 1000000);
});

test("DLIO, Vdbench, PCMark (synthetic)", () => {
  const d = imp("synthetic-dlio-summary.json");
  common(d, "dlio");
  near(d.rows[0].iops, 210.5, 1e-9);
  near(d.rows[0].mbps, (42.1 * 1.048576) * 1e6, 1e-9);
  const v = imp("synthetic-vdbench-summary.html");
  common(v, "vdbench");
  assert.equal(v.rows.length, 1);
  assert.equal(v.rows[0].name, "rd1");
  near(v.rows[0].iops, 808000, 1e-9); // the avg_ line wins over the first interval
  near(v.rows[0].lat_avg_us, 40, 1e-9);
  assert.equal(v.rows[0].bs, 4096);
  assert.equal(v.rows[0].qd, 32);
  const p = imp("synthetic-pcmark10-Result.xml");
  common(p, "pcmark10");
  near(p.rows[0].mbps, (251.83) * 1e6, 1e-9);
  near(p.rows[0].lat_avg_us, 109, 1e-9);
});

test("every row of every fixture keeps its tool name and version on the run", () => {
  for (const n of ["linux-tmpfs-ior.txt", "synthetic-spdk-perf.txt", "sample-win-cdm-engine.txt", "sample-win-iometer-rnd4k-q1-read.csv"]) {
    const r = imp(n);
    assert.ok(r.tool && r.version && r.source_file === n && r.label.includes(n));
  }
});

// ---- every percentile and bucket a tool printed is kept (percentiles / buckets fields; nothing thrown away) ----
const sumCounts = (bs) => bs.reduce((s, b) => s + b.count, 0);

test("DiskSpd XML (real Windows fixture): the whole percentile table (108 rows, 0 to 100 and the 9s) is kept, not just p50/p99/p99.9", () => {
  const r = imp("sample-win-diskspd-xml-rnd4k-q1-read.xml").rows[0];
  assert.equal(r.percentiles.length, 108);
  assert.equal(r.percentiles[0].p, 0);
  assert.equal(r.percentiles.at(-1).p, 100);
  assert.ok(r.percentiles.some((x) => x.p === 99.9999999));
  for (let i = 1; i < r.percentiles.length; i++) assert.ok(r.percentiles[i].p > r.percentiles[i - 1].p, "ascending by p");
  assert.equal(r.percentiles.find((x) => x.p === 50).us, r.p50_us);
  assert.equal(r.percentiles.find((x) => x.p === 99.9).us, r.p999_us);
});

test("DiskSpd text (real R:): the Total column's 15 rows (min, 25th ... 9-nines, max) are kept", () => {
  const r = imp("r-diskspd-text-4k-q1-read.txt").rows[0];
  assert.equal(r.percentiles.length, 15);
  assert.deepEqual(r.percentiles.slice(0, 4).map((x) => x.p), [0, 25, 50, 75]);
  assert.ok(Math.abs(r.percentiles.find((x) => x.p === 99.9).us - 252) < 1e-6, "3-nines 0.252 ms");
  assert.ok(Math.abs(r.percentiles.find((x) => x.p === 99.9999).us - 9101) < 1e-6, "6-nines 9.101 ms");
  assert.equal(r.percentiles.at(-1).p, 100);
  assert.equal(r.p999_us, r.percentiles.find((x) => x.p === 99.9).us);
});

test("fio (real Linux fixture): the whole clat percentile list is kept (17 printed points, 1 to 99.99)", () => {
  const r = imp("sample-linux-fio-qd32.json").rows[0];
  assert.equal(r.percentiles.length, 17);
  assert.equal(r.percentiles[0].p, 1);
  assert.equal(r.percentiles.at(-1).p, 99.99);
  for (let i = 1; i < r.percentiles.length; i++) assert.ok(r.percentiles[i].p > r.percentiles[i - 1].p);
  assert.equal(r.percentiles.find((x) => x.p === 99).us, r.p99_us);
});

for (const f of ["sample-win-iometer-rnd4k-q1-read.csv", "sample-win-iometer-rnd4k-q16t16-read.csv"]) {
  test(`Iometer (historical Windows fixture) ${f}: all 21 coarse buckets are kept and their counts sum to the I/O count`, () => {
    const run = imp(f);
    for (const r of run.rows) {
      assert.equal(r.buckets.length, 21);
      assert.equal(sumCounts(r.buckets), r.ios, "bucket counts sum to Read + Write I/Os");
      assert.equal(r.hist.length, 0, "still no fine histogram");
    }
    const first = run.rows[0].buckets[0];
    assert.deepEqual([first.lo_us, first.hi_us], [0, 50]);
    const last = run.rows[0].buckets.at(-1);
    assert.deepEqual([last.lo_us, last.hi_us], [1e7, null]);
    assert.ok(run.rows[0].buckets.some((b) => b.lo_us === 500 && b.hi_us === 1000), "0.5 to 1 mS");
  });
}

test("elbencho JSON (real Linux fixture): every --latpercent value (1, 50, 75, 99) and every histogram range is kept", () => {
  const r = imp("sample-linux-elbencho-qd1.json").rows[0];
  assert.deepEqual(r.percentiles.map((x) => x.p), [1, 50, 75, 99]);
  assert.equal(r.percentiles.find((x) => x.p === 75).us, 13);
  assert.ok(r.buckets.length > 100);
  assert.equal(sumCounts(r.buckets), histTotal(r.hist), "ranges sum to the histogram");
  assert.deepEqual([r.buckets[0].lo_us, r.buckets[0].hi_us], [6, 7]);
});

test("SPDK (synthetic, parser logic only): every -L percentile line and every -LL range is kept", () => {
  const r = imp("synthetic-spdk-perf.txt").rows[0];
  assert.deepEqual(r.percentiles.map((x) => x.p), [1, 50, 99, 99.9]);
  assert.equal(r.buckets.length, 4);
  assert.equal(sumCounts(r.buckets), r.ios);
});

test("SSD-iq (real Linux fixture): the read row keeps its printed 50p, 99p and 99.9p as percentiles", () => {
  const rd = imp("sample-linux-ssd-iq-qd1.txt").rows.find((x) => x.name === "iob read");
  assert.deepEqual(rd.percentiles.map((x) => x.p), [50, 99, 99.9]);
  assert.equal(rd.percentiles[0].us, rd.p50_us);
});

test("db_bench (real Linux fixture tmpfs): every printed percentile (P50, P75, P99, P99.9, P99.99) is kept", () => {
  const r = imp("linux-tmpfs-db_bench.txt").rows.find((x) => x.percentiles);
  assert.deepEqual(r.percentiles.map((x) => x.p), [50, 75, 99, 99.9, 99.99]);
  assert.equal(r.percentiles.find((x) => x.p === 99).us, r.p99_us);
});

// ---- mixed read+write runs keep each direction's list (percentiles_r / percentiles_w). fio has a REAL mixed file (fio-mixed-g.json,
// Windows fixture, 2026-12-02); the DiskSpd mixed inputs are inline and labelled synthetic (no real DiskSpd mixed file yet): parser logic only.
const MIXED_XML = `<?xml version="1.0"?><Results><System><Tool><Version>2.3</Version></Tool><RunTime>2026-12-02T10:00:00</RunTime></System><TimeSpan><TestTimeSeconds>10</TestTimeSeconds><ThreadCount>1</ThreadCount><Thread><Target><Path>T.dat</Path><BytesCount>8192000</BytesCount><ReadBytes>5734400</ReadBytes><WriteBytes>2457600</WriteBytes><IOCount>2000</IOCount><ReadCount>1400</ReadCount><WriteCount>600</WriteCount></Target></Thread><Latency><Bucket><Percentile>50</Percentile><ReadMilliseconds>0.02</ReadMilliseconds><WriteMilliseconds>0.05</WriteMilliseconds><TotalMilliseconds>0.03</TotalMilliseconds></Bucket><Bucket><Percentile>99</Percentile><ReadMilliseconds>0.1</ReadMilliseconds><WriteMilliseconds>0.4</WriteMilliseconds><TotalMilliseconds>0.2</TotalMilliseconds></Bucket></Latency></TimeSpan></Results>`;

test("DiskSpd XML mixed (synthetic): read and write percentile lists are kept beside the Total list", () => {
  const r = I.importFile("mixed-diskspd.xml", MIXED_XML).rows[0];
  assert.deepEqual(r.percentiles, [{ p: 50, us: 30 }, { p: 99, us: 200 }]);
  assert.deepEqual(r.percentiles_r, [{ p: 50, us: 20 }, { p: 99, us: 100 }]);
  assert.deepEqual(r.percentiles_w, [{ p: 50, us: 50 }, { p: 99, us: 400 }]);
});

const MIXED_TXT = `DISKSPD synthetic mixed report
Command Line: diskspd -r4k -w30 -t1 T.dat
Input parameters:
  block size: 4096
  outstanding I/O operations per thread: 1
  threads per file: 1
  write ratio: 30

Results for timespan 1:
actual test time: 10.00s
Total IO
  thread |       bytes |     I/Os |     MiB/s |  I/O per s |  AvgLat
---------------------------------------------------------------------
total:  8192000 |  2000 | 0.78 | 200.0 | 0.200

Total latency distribution:
  %-ile |  Read (ms) | Write (ms) | Total (ms)
----------------------------------------------
   50th |      0.020 |      0.050 |      0.030
   99th |      0.100 |      0.400 |      0.200
`;

test("DiskSpd text mixed (synthetic): the Read and Write columns of the latency table are kept", () => {
  const r = I.importFile("mixed-diskspd.txt", MIXED_TXT).rows[0];
  assert.deepEqual(r.percentiles, [{ p: 50, us: 30 }, { p: 99, us: 200 }]);
  assert.deepEqual(r.percentiles_r, [{ p: 50, us: 20 }, { p: 99, us: 100 }]);
  assert.deepEqual(r.percentiles_w, [{ p: 50, us: 50 }, { p: 99, us: 400 }]);
});

test("DiskSpd text read-only (real R:): no write column, so no percentiles_r / percentiles_w", () => {
  const r = imp("r-diskspd-text-4k-q1-read.txt").rows[0];
  assert.equal(r.percentiles_r, undefined);
  assert.equal(r.percentiles_w, undefined);
});

test("fio mixed (real Windows fixture, fio-mixed-g.json: randrw 70/30 QD16): each direction keeps its own clat percentile list, in us, as percentiles_r / percentiles_w and percentiles; histograms present", () => {
  const raw = fx("fio-mixed-g.json");
  const job = JSON.parse(raw).jobs[0];
  const run = I.importFile("fio-mixed-g.json", raw);
  assert.deepEqual(run.rows.map((r) => r.name), ["mixed7030 read", "mixed7030 write"]);
  const [rd, wr] = run.rows;
  const want = (d) => Object.entries(job[d].clat_ns.percentile).map(([k, v]) => ({ p: parseFloat(k), us: Number(v) / 1000 })).sort((a, b) => a.p - b.p);
  assert.equal(want("read").length, 17);
  assert.deepEqual(rd.percentiles_r, want("read"));
  assert.deepEqual(rd.percentiles, want("read"));
  assert.deepEqual(wr.percentiles_w, want("write"));
  assert.deepEqual(wr.percentiles, want("write"));
  assert.equal(rd.percentiles_w, undefined, "a read row has no write list");
  assert.equal(wr.percentiles_r, undefined, "a write row has no read list");
  assert.equal(rd.percentiles.find((x) => x.p === 99).us, rd.p99_us);
  assert.equal(rd.ios, job.read.total_ios);
  assert.equal(wr.ios, job.write.total_ios);
  assert.equal(histTotal(rd.hist), job.read.total_ios, "read bins sum to the read I/Os");
  assert.equal(histTotal(wr.hist), job.write.total_ios, "write bins sum to the write I/Os");
});

test("fio mixed (synthetic, parser logic only): a direction without clat percentiles keeps no list (absent, not empty)", () => {
  const job = { jobname: "mix", "job options": { rw: "randrw", rwmixread: "70", bs: "4k", iodepth: "1", ioengine: "libaio" },
    read: { total_ios: 700, iops: 700, bw_bytes: 2867200, clat_ns: { N: 700, mean: 20000, percentile: { "50.000000": 18000 } } },
    write: { total_ios: 300, iops: 300, bw_bytes: 1228800, clat_ns: { N: 300, mean: 30000 } } };
  const run = I.importFile("mixed-fio.json", JSON.stringify({ "fio version": "fio-3.41", jobs: [job] }));
  const [rd, wr] = run.rows;
  assert.deepEqual(rd.percentiles_r, [{ p: 50, us: 18 }]);
  assert.equal(wr.percentiles_w, undefined);
  assert.equal(wr.percentiles, undefined, "no printed list is not an empty list");
});

test("fio nonzero job error is preserved as a visible run validity warning", () => {
  const run = I.importFile("errored-fio.json", JSON.stringify({ "fio version": "fio-3.43", jobs: [
    { jobname: "read", error: 5, "job options": { rw: "randread", bs: "4k", iodepth: "8", ioengine: "windowsaio" },
      read: { total_ios: 100, iops: 10, bw_bytes: 40960, clat_ns: { N: 100, mean: 10000 } }, write: { total_ios: 0, iops: 0 } },
  ] }));
  assert.ok(run.notes.some((note) => /fio reported.*error/i.test(note)));
  assert.ok(run.evidence.validity.some((flag) => flag === "fio_job_error"));
  assert.match(run.notes.join(" "), /read.*5/);
});

test("fio job failure with no completed I/O still imports its error evidence", () => {
  const run = I.importFile("failed-fio.json", JSON.stringify({ "fio version": "fio-3.43", jobs: [
    { jobname: "read", error: 5, "job options": { rw: "randread", bs: "4k", iodepth: "8" }, read: { total_ios: 0, iops: 0 } },
  ] }));
  assert.equal(run.rows.length, 0);
  assert.ok(run.evidence.validity.includes("fio_job_error"));
  assert.ok(run.notes.some((note) => /read.*5/.test(note)));
});
