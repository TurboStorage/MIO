// Benchmark-results visualization data prep (src/components/charts/viz/results/) on REAL fixtures:
//  - scripts/checks/fixtures/compare/sample-win-native-result.json (3 rows with hist64, lat_per_s, workers)
//  - scripts/checks/fixtures/compare/sample-old-*.json (16 or 8 workers, 4 or 8 passes with pass_detail)
// Hand-written numbers appear only in the knee-rule test, which checks the rule itself, not a shipped view.
// Run: node --test scripts/checks/viz-results.test.mjs
import "./tsResolve.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const dir = "../../src/components/charts/viz/results/";
const V = await import(dir + "vizMath.ts");
const S = await import(dir + "spectrogramData.ts");
const K = await import(dir + "skylineData.ts");
const F = await import(dir + "fairnessData.ts");
const A = await import(dir + "abRidgeData.ts");
const Q = await import(dir + "qdSweepData.ts");
const P = await import(dir + "fingerprintData.ts");
const D = await import(dir + "driveMapData.ts");

const fx = (f) => JSON.parse(readFileSync(new URL("./fixtures/compare/" + f, import.meta.url), "utf8"));
const native = fx("sample-win-native-result.json");
const rowsN = native.results;
const mapioA = fx("sample-old-01.json");
fx("sample-old-07.json");
const near = (a, b, eps = 1e-9) => assert.ok(Math.abs(a - b) <= eps, `${a} vs ${b}`);

test("fixture carries the fields the views need", () => {
  assert.equal(rowsN.length, 3);
  assert.ok(rowsN.every((r) => r.hist64 && r.hist64.length > 0));
  assert.ok(rowsN.every((r) => Array.isArray(r.lat_per_s) && r.lat_per_s.length > 0));
  assert.ok(mapioA.results[0].workers.length >= 2);
});

test("vizMath: hist64 bucket centre and percentile follow stats.rs", () => {
  near(V.hist64BucketUs(0), 2 ** (0.5 / 64));
  // 10 samples in bucket 64 (2 us), 90 in bucket 128 (4 us): p50 = bucket 128's centre? want = ceil(100*0.5)=50 -> bucket 128 (run 10 < 50, run 100 >= 50)
  const h = [[64, 10], [128, 90]];
  near(V.histPercentileUs(h, 0.05), V.hist64BucketUs(64));
  near(V.histPercentileUs(h, 0.5), V.hist64BucketUs(128));
  assert.equal(V.histPercentileUs([], 0.5), null);
});

test("vizMath: missing rungs stay null (a gap, never zero)", () => {
  const pts = V.ladderOf({ p50_us: 10, p99_us: 100 });
  assert.equal(pts[0].us, 10);
  assert.equal(pts[1].us, null);
  assert.equal(pts[6].us, null);
  assert.equal(V.fmtUs(null), "no data");
  assert.equal(V.fmtUs(12.34), "12.3 us");
  assert.equal(V.fmtUs(2500), "2.50 ms");
});

test("vizMath: slope and percent change", () => {
  near(V.slope([0, 1, 2], [1, 3, 5]), 2);
  assert.equal(V.slope([1], [1]), null);
  near(V.pctChange(100, 110), 10);
  assert.equal(V.pctChange(0, 5), null);
});

test("spectrogram: per-second source keeps every second and conserves ops", () => {
  const lps = rowsN[0].lat_per_s;
  const sp = S.spectrogramFromSeconds(lps);
  assert.equal(sp.source, "per_second");
  assert.equal(sp.columns.length, lps.length);
  const totalOps = lps.reduce((a, s) => a + s.ops, 0);
  near(sp.plottedOps + sp.unplottedOps, totalOps, totalOps * 1e-9);
  assert.ok(sp.maxMass > 0);
  for (const c of sp.columns) {
    if (c.ops > 0) assert.ok(c.mass.reduce((a, b) => a + b, 0) <= c.ops + 1e-6);
  }
  assert.match(sp.takeaway, /Slowest second/);
});

test("spectrogram: histogram fallback counts every completion once", () => {
  const h = rowsN[1].hist64;
  const sp = S.spectrogramFromHist(h);
  assert.equal(sp.source, "row_hist");
  assert.equal(sp.columns.length, 1);
  const total = h.reduce((a, [, c]) => a + c, 0);
  near(sp.plottedOps, total);
  near(sp.columns[0].mass.reduce((a, b) => a + b, 0), total);
});

test("spectrogram: empty input is a labelled gap", () => {
  assert.equal(S.spectrogramFromSeconds([]).source, "none");
  assert.equal(S.spectrogramFromHist(undefined).source, "none");
});

test("skyline: steps break at gaps and carry log10 values", () => {
  const pts = V.ladderOf({ p50_us: 10, p95_us: 20, p99_us: 40, p999_us: 80, p9999_us: 160, p99999_us: 320, p999999_us: 640 });
  const runs = K.skylineSteps(pts);
  assert.equal(runs.length, 1);
  assert.equal(runs[0].length, 7);
  near(runs[0][0].y, Math.log10(10));
  const gapped = K.skylineSteps(V.ladderOf({ p50_us: 10, p99_us: 40 }));
  assert.equal(gapped.length, 2, "a null rung splits the path");
});

test("skyline: two-run takeaway compares the medians and the tails", () => {
  const a = K.runFromHist("A", rowsN[0].hist64);
  const b = K.runFromHist("B", rowsN[0].hist64);
  const t = K.skylineTakeaway([a, b]);
  assert.match(t, /^B p50 1\.00x of A/);
  assert.match(K.skylineTakeaway([a]), /p50/);
});

test("fairness: shares average to one and the spread is computed from real workers", () => {
  const w = F.workerFairness(mapioA.results[0].workers);
  assert.equal(w.n, mapioA.results[0].workers.length);
  const withOps = w.cells.filter((c) => c.share != null);
  near(withOps.reduce((a, c) => a + c.share, 0) / withOps.length, 1, 1e-9);
  for (const c of withOps) assert.ok(c.position >= -1 && c.position <= 1);
  assert.ok(w.spreadPct >= 0);
  assert.match(w.takeaway, /differ by/);
});

test("fairness: no workers is a labelled gap", () => {
  const w = F.workerFairness([]);
  assert.equal(w.n, 0);
  assert.match(w.takeaway, /No per-worker/);
});

test("pass drift: warm-up passes are excluded from the band", () => {
  const passes = mapioA.results[0].pass_detail;
  const d = F.passDrift(passes, "mbps");
  const measured = passes.filter((p) => !p.warmup).map((p) => p.mbps);
  near(d.min, Math.min(...measured), 1e-9);
  near(d.max, Math.max(...measured), 1e-9);
  assert.equal(d.passes.length, passes.length);
});

test("A/B ridge: a run against itself has no shift; unmatched rows are listed", () => {
  const same = A.abRidge(rowsN, rowsN);
  assert.equal(same.rows.length, 3);
  assert.equal(same.maxAbsLog2, 0);
  assert.match(same.takeaway, /^No difference/, "equal values are not called slower");
  const renamed = rowsN.map((r, i) => (i === 0 ? { ...r, name: "renamed" } : r));
  const x = A.abRidge(rowsN, renamed);
  assert.deepEqual(x.unmatchedA, [rowsN[0].name]);
  assert.deepEqual(x.unmatchedB, ["renamed"]);
});

test("A/B ridge: B slower on a row shows a positive log2 ratio and a signed delta", () => {
  const slower = rowsN.map((r) => ({ ...r, hist64: r.hist64.map(([i, c]) => [Math.min(i + 64, 2000), c]) }));
  const d = A.abRidge(rowsN, slower);
  const g = d.rows[0].rungs.find((x) => x.log2Ratio != null);
  assert.ok(g.log2Ratio > 0);
  assert.ok(g.deltaUs > 0);
});

test("QD sweep: points sort by outstanding I/O and Little's check uses qd x threads", () => {
  const pts = Q.qdPoints(rowsN);
  for (let i = 1; i < pts.length; i++) assert.ok(pts[i].outstanding >= pts[i - 1].outstanding);
  for (const p of pts) {
    if (p.littleIops != null) near(p.littleIops, p.outstanding / (p.latUs / 1e6), 1e-6);
  }
});

test("QD sweep knee rule: first step with IOPS gain under 5% and latency gain over 20%", () => {
  // Hand-written numbers that check the rule only (not a shipped view).
  const mk = (o, iops, lat) => ({ name: `q${o}`, qd: o, threads: 1, outstanding: o, iops, latUs: lat, littleIops: null, littleRatio: null, hostLimited: false });
  const knee = [mk(1, 100, 10), mk(2, 150, 13), mk(4, 152, 20), mk(8, 152.5, 40)];
  assert.equal(Q.findKnee(knee), 2);
  const none = [mk(1, 100, 10), mk(2, 190, 10.5), mk(4, 370, 11)];
  assert.equal(Q.findKnee(none), null);
  const gap = [mk(1, 100, null), mk(2, 101, 50)];
  assert.equal(Q.findKnee(gap), null, "a missing latency is skipped, never counted");
});

test("fingerprint: eight spokes, fixed scales, gaps for missing rungs", () => {
  const f = P.fingerprint(rowsN[0]);
  assert.equal(f.total, 8);
  assert.equal(f.spokes[7].label, "IOPS");
  for (const s of f.spokes) if (s.r != null) assert.ok(s.r >= 0 && s.r <= 1);
  const gapRow = { ...rowsN[0], hist64: undefined, pooled_lat: { p50_us: 9 } };
  const g = P.fingerprint(gapRow);
  assert.equal(g.spokes[0].r != null, true);
  assert.equal(g.spokes[1].r, null);
  assert.equal(P.glyphPath(f.spokes, 50, 50, 40).length, 8);
});

test("drive map: counts add up, skipped cells keep their reason, missing cells are not zero", () => {
  const skipped = [{ qd: 999, read_pct: 0, bs: 4096, reason: "test skip" }];
  const v = D.buildVolume(rowsN, skipped, { metric: "lat", q: 0.99 });
  assert.equal(v.counts.ok + v.counts.missing + v.counts.skipped, v.counts.total);
  const cell = v.cells[0][0][0];
  assert.ok(["ok", "missing", "skipped"].includes(cell.status));
  const sk = v.cells.flat(2).find((c) => c.status === "skipped");
  assert.equal(sk.reason, "test skip");
  const miss = v.cells.flat(2).find((c) => c.status === "missing");
  assert.ok(miss.value === null);
});

test("drive map: slices and matrices have the right shape", () => {
  const v = D.buildVolume(rowsN, [], { metric: "iops" });
  const s = D.slice2d(v, "qd", 0);
  assert.equal(s.grid.length, v.mixes.length);
  assert.equal(s.grid[0].length, v.blocks.length);
  const s2 = D.slice2d(v, "block", 0);
  assert.equal(s2.grid.length, v.qds.length);
  assert.equal(D.mixMatrices(v).length, v.mixes.length);
  const all = D.isoCells(v, 0);
  assert.equal(all.length, v.counts.ok);
  assert.equal(D.isoCells(v, Infinity).length, 0);
});

test("drive map: repeated runs of one cell use the median and keep the count", () => {
  const r = rowsN[1];
  const v = D.buildVolume([r, { ...r }, { ...r, hist64: r.hist64.map(([i, c]) => [i + 8, c]) }], [], { metric: "iops" });
  const cell = v.cells[v.qds.indexOf(r.qd)][v.mixes.indexOf(r.read_pct)][v.blocks.indexOf(r.bs)];
  assert.equal(cell.repeats, 3);
  assert.equal(D.blockLabel(4096), "4 KiB");
  assert.equal(D.blockLabel(8 << 20), "8 MiB");
});

test("drive map: a cell with repeats shows its min, median and max over the repeats", () => {
  const r = rowsN[0];
  const v = D.buildVolume([{ ...r, iops: 300 }, { ...r, iops: 100 }, { ...r, iops: 200 }], [], { metric: "iops" });
  const cell = v.cells[v.qds.indexOf(r.qd)][v.mixes.indexOf(r.read_pct)][v.blocks.indexOf(r.bs)];
  assert.equal(cell.repeats, 3);
  assert.equal(cell.min, 100);
  assert.equal(cell.value, 200, "median");
  assert.equal(cell.max, 300);
  const one = D.buildVolume([{ ...r, iops: 250 }], [], { metric: "iops" });
  const single = one.cells[one.qds.indexOf(r.qd)][one.mixes.indexOf(r.read_pct)][one.blocks.indexOf(r.bs)];
  assert.equal(single.min, 250);
  assert.equal(single.max, 250);
  const gap = D.buildVolume([{ ...r, iops: 1 }, { ...r, qd: r.qd * 2, read_pct: (r.read_pct + 50) % 100, bs: r.bs * 2, iops: 1 }], [], { metric: "iops" });
  const empty = gap.cells.flat(2).find((c) => c.status === "missing");
  assert.ok(empty, "a cross-product cell with no row");
  assert.equal(empty.min, null);
  assert.equal(empty.max, null);
});

test("runDiff counts by kind", () => {
  const c = A.runDiffCounts([{ field: "a", kind: "setting", a: 1, b: 2 }, { field: "b", kind: "os", a: 1, b: 2 }]);
  assert.equal(c.setting, 1);
  assert.equal(c.os, 1);
  assert.equal(c.drive, 0);
});

test("fingerprint: faster latency sits further out (outward = better)", () => {
  const fast = { ...rowsN[0], hist64: rowsN[0].hist64.map(([i, c]) => [Math.max(0, i - 128), c]) };
  const slow = { ...rowsN[0], hist64: rowsN[0].hist64.map(([i, c]) => [i + 128, c]) };
  const f = P.fingerprint(fast).spokes[2].r;
  const s = P.fingerprint(slow).spokes[2].r;
  assert.ok(f > s, `fast ${f} should exceed slow ${s}`);
});

test("a row without a result is no point of the QD sweep", () => {
  const r = { name: "x", bs: 4096, threads: 1, seq: false, read_pct: 100 };
  const rows = [{ ...r, qd: 1, iops: 0, flags: ["no_io_completed"] }, { ...r, qd: 8, iops: 100000, flags: [] }];
  assert.deepEqual(Q.qdPoints(rows).map((p) => p.qd), [8]);
});
