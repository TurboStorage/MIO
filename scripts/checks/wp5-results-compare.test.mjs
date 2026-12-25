import "./tsResolve.mjs";
import test from "node:test";
import assert from "node:assert/strict";
import { passBreakdown, engineVersionLabel } from "../../src/resultTrust.ts";
import { bucketHighUs, poolCompatibleHistograms, percentileFromHist } from "../../src/charts/contracts.ts";
import { checkOrderReversal, compareModel } from "../../src/analysisModel.ts";
import { buildAnalysisReportHtml } from "../../src/export/analysisReport.ts";
import { buildRunMarkdown } from "../../src/export/runReports.ts";
import { compareGate } from "../../src/compareGate.ts";

function row(over = {}) {
  return {
    name: "RND 4K Q32",
    engine: "iocp",
    seq: false,
    bs: 4096,
    qd: 32,
    threads: 4,
    read_pct: 100,
    secs: 10,
    bytes_r: 1e10,
    bytes_w: 0,
    ops_r: 2441406,
    ops_w: 0,
    mbps: 1.5e9,
    median_mbps: 1.48e9,
    min_mbps: 1.44e9,
    max_mbps: 1.5e9,
    passes: 3,
    pass_mbps: [1.44e9, 1.48e9, 1.5e9],
    pass_cv: 0.02,
    headline_policy: "median",
    iops: 366210,
    lat_avg_us: 340,
    p50_us: 300,
    p95_us: 500,
    p99_us: 700,
    p999_us: 1200,
    p9999_us: 2500,
    p99999_us: 0,
    p999999_us: 0,
    p9999999_us: 0,
    p99999999_us: 0,
    p999999999_us: 0,
    max_us: 5000,
    pre: false,
    slowest_pct: null,
    retested: false,
    steady: true,
    steady_at_s: 0,
    hist: [],
    series: [],
    flags: [],
    ...over,
  };
}

test("passBreakdown exposes each pass, representative, best, worst, spread, and outlier detection", () => {
  const clean = passBreakdown(row());
  assert.equal(clean.representative, 1.48e9);
  assert.equal(clean.representativeLabel, "median");
  assert.equal(clean.best, 1.5e9);
  assert.equal(clean.worst, 1.44e9);
  assert.ok(clean.spreadPct != null && Math.abs(clean.spreadPct - 4.0) < 0.01);
  assert.equal(clean.passes.length, 3);
  assert.equal(clean.passes[0].isWorst, true);
  assert.equal(clean.passes[1].isRepresentative, true);
  assert.equal(clean.passes[2].isBest, true);
  assert.equal(clean.outlierDetected, false);

  const outlier = passBreakdown(
    row({
      passes: 3,
      pass_mbps: [1.0e9, 2.0e9, 2.02e9],
      median_mbps: 2.0e9,
      min_mbps: 1.0e9,
      max_mbps: 2.02e9,
    }),
  );
  assert.equal(outlier.outlierDetected, true);
});

test("poolCompatibleHistograms pools compatible histograms without averaging percentiles and refuses mismatches", () => {
  const h1 = new Array(192).fill(0);
  const h2 = new Array(192).fill(0);
  // Pass 1: 100 fast IOs at bucket 40, Pass 2: 900 slow IOs at bucket 80
  h1[40] = 100;
  h2[80] = 900;

  const p1 = percentileFromHist(h1, 50);
  const p2 = percentileFromHist(h2, 50);
  const naiveAverage = (p1 + p2) / 2;

  const pooled = poolCompatibleHistograms([
    { hist: h1, latStamp: "per_entry", engine: "iocp" },
    { hist: h2, latStamp: "per_entry", engine: "iocp" },
  ]);
  assert.equal(pooled.ok, true);
  assert.equal(pooled.pooled?.ops, 1000);
  assert.equal(pooled.pooled?.p50_us, bucketHighUs(80));
  assert.notEqual(pooled.pooled?.p50_us, naiveAverage, "weighted pooled distribution must not average percentiles");
  assert.equal(pooled.pooled?.p99_us, bucketHighUs(80));
  assert.equal(pooled.pooled?.p999_us, null, "1000 IOs cannot back p99.9 (needs 10000)");

  assert.equal(
    poolCompatibleHistograms([
      { hist: h1, latStamp: "per_entry", engine: "iocp" },
      { hist: h2, latStamp: "turnaround", engine: "iocp" },
    ]).ok,
    false,
  );
  assert.equal(
    poolCompatibleHistograms([
      { hist: h1, latStamp: "per_entry", engine: "iocp" },
      { hist: h2, latStamp: "per_entry", engine: "io_uring" },
    ]).ok,
    false,
  );
  assert.equal(
    poolCompatibleHistograms([
      { hist: h1, latStamp: "per_entry", engine: "iocp" },
      { hist: [10, 20], latStamp: "per_entry", engine: "iocp" },
    ]).ok,
    false,
  );
});

test("compareModel handles ties, missing data, outliers, flag explanations, and reversed test orders", () => {
  const tieModel = compareModel([row()], [row()], true);
  assert.equal(tieModel.rows[0].isTie, true);
  assert.equal(tieModel.rows[0].delta?.pct, 0);
  assert.ok(tieModel.rows[0].flagReasons.some((r) => r.includes("Exact tie")));

  const flaggedModel = compareModel(
    [row({ engine: "iocp", flags: ["passes_over_5pct_apart"] })],
    [row({ engine: "fio-windowsaio", pass_mbps: [1.0e9, 2.0e9, 2.05e9], median_mbps: 2.0e9, min_mbps: 1.0e9, max_mbps: 2.05e9, passes: 3 })],
    true,
  );
  assert.ok(flaggedModel.rows[0].flagReasons.some((r) => r.includes("outlier")));
  assert.ok(flaggedModel.rows[0].flagReasons.some((r) => r.includes("Engine differs")));

  const reversal = checkOrderReversal([
    { order: "AB", aValue: 1500, bValue: 1400 },
    { order: "BA", aValue: 1380, bValue: 1520 },
  ]);
  assert.equal(reversal.reversed, true);
  assert.match(reversal.summary, /Order-dependent lead reversal/);

  const consistent = checkOrderReversal([
    { order: "ABA-1", aValue: 1500, bValue: 1400 },
    { order: "ABA-2", aValue: 1490, bValue: 1410 },
  ]);
  assert.equal(consistent.reversed, false);
});

test("older saved results and external engines preserve real engine, version, and units without fabricating missing metrics", () => {
  const legacyRow = row({
    engine: undefined,
    passes: 1,
    pass_mbps: undefined,
    median_mbps: undefined,
    min_mbps: undefined,
    max_mbps: undefined,
    pass_cv: undefined,
    p999_us: 0,
    total_oio: undefined,
    workers: undefined,
  });
  assert.match(engineVersionLabel(legacyRow, undefined, "0.0.9"), /engine not recorded \(older result · MapIO 0\.0\.9\)/);

  const extRow = row({
    engine: "fio-windowsaio",
    external_passes: [{ tool: "fio", engine: "fio-windowsaio", version: "fio-3.43" }],
  });
  assert.equal(engineVersionLabel(extRow), "fio-windowsaio (fio-3.43)");

  const run = {
    id: 99,
    label: "Engine & older test",
    drive: "D:",
    when: Date.UTC(2026, 11, 18, 3, 0, 0),
    size_mb: 512,
    secs: 10,
    app_version: "0.1.1",
    os_build: "Windows 11",
    results: [legacyRow, extRow],
  };

  const md = buildRunMarkdown(run);
  assert.match(md, /fio-windowsaio \(fio-3\.43\)/);
  assert.match(md, /engine not recorded \(older result · MapIO 0\.1\.1\)/);
  assert.match(md, /MB\/s/);
  assert.match(md, /\| – \| – \|/);

  const html = buildAnalysisReportHtml({
    runA: { ...run, results: [extRow] },
    runB: { ...run, id: 100, results: [extRow] },
    res: extRow,
    gate: compareGate({ sameRun: false, pending: false, failed: false, diffs: [] }),
    deltasVisible: true,
    generatedAt: "2026-12-18T03:00:00.000Z",
  });
  assert.match(html, /fio-windowsaio \(fio-3\.43\)/);
  assert.match(html, /Why flagged/);
  assert.match(html, /0\.00% \(tie\)/);
  assert.ok(!html.includes("NaN") && !html.includes("undefined"));
});
