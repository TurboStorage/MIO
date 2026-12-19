// Checks for the block-size / QD / latency analysis (src/charts/blockAnalysis.ts) on REAL saved results:
//   sample-win-native-result.json  Windows fixture E18 native, 3 rows of 4K rand read (QD1, QD32 twice)
//   sample-win-pt2-result.json     Windows fixture pass-through, 4K at 1T QD32, 4T QD8, 32T QD1
//   tel-result.json       Linux fixture Linux, 1 row 4K QD32, 21.8 M I/Os
//   compare/sample-old-04.json  Windows fixture 8 rows: seq 1M Q8, seq 128K Q32, rand 4K Q16T16 and Q1, read and write
//   compare/sample-linux-ver-result.json       Linux fixture 4K QD16 randwrite + randread verify
// Run: node --test scripts/checks/charts-block.test.mjs
import "./tsResolve.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const B = await import("../../src/charts/blockAnalysis.ts");
const K = await import("../../src/charts/contracts.ts");
const load = (f) => JSON.parse(readFileSync(new URL(`./fixtures/${f}`, import.meta.url), "utf8")).results;
const g = load("sample-win-native-result.json");
const pt = load("sample-win-pt2-result.json");
const tel = load("tel-result.json");
const mix = load("compare/sample-old-04.json");
const ver = load("compare/sample-linux-ver-result.json");
const close = (a, b, eps = 1e-9) => assert.ok(Math.abs(a - b) <= eps, `${a} vs ${b}`);

test("fixtures are the runs we think they are", () => {
  assert.equal(g.length, 3);
  assert.equal(pt.length, 3);
  assert.equal(tel.length, 1);
  assert.equal(mix.length, 8);
  assert.deepEqual([...new Set(mix.map((r) => r.bs))].sort((a, b) => a - b), [4096, 131072, 1048576]);
});

// ---------------------------------------------------------------- 1. 3D latency scatter
test("scatter (Windows fixture pt2): depth is QD x threads, values are the saved p50 / p99 / p99.9, I/O count from rowIos", () => {
  const v = B.buildLatencyScatter(pt);
  assert.deepEqual(v.series.map((s) => s.label), ["p50", "p99", "p99.9"]);
  assert.deepEqual(v.series[0].points.map((p) => p.depth), [32, 32, 32], "1x32, 4x8, 32x1 all have 32 in flight");
  v.series.forEach((s, k) => s.points.forEach((p, i) => {
    assert.equal(p.us, pt[i][B.SCATTER_MARKS[k].field]);
    assert.equal(p.ios, K.rowIos(pt[i]));
    assert.equal(p.bs, 4096);
  }));
  assert.equal(v.skipped.length, 0);
});

test("scatter (Windows fixture 8-row mix): three block sizes, every percentile trusted on million-I/O rows", () => {
  const v = B.buildLatencyScatter(mix);
  assert.equal(v.series[2].points.length, 8);
  assert.deepEqual([...new Set(v.series[0].points.map((p) => p.bs))].sort((a, b) => a - b), [4096, 131072, 1048576]);
  for (const s of v.series) for (const p of s.points) assert.equal(p.tooFew, p.ios < K.minIosFor(s.p));
});

test("scatter greys a percentile with too few I/Os (minIosFor)", () => {
  const few = { ...tel[0], hist: tel[0].hist.map((c, i) => (i === 40 ? 500 : 0)), ops_r: 500, ops_w: 0 };
  const v = B.buildLatencyScatter([few]);
  const by = Object.fromEntries(v.series.map((s) => [s.label, s.points[0]]));
  assert.equal(by.p50.tooFew, false, "500 >= 20");
  assert.equal(by.p99.tooFew, true, "500 < 1000");
  assert.equal(by["p99.9"].needed, K.minIosFor(99.9));
  assert.equal(by["p99.9"].tooFew, true);
});

// ---------------------------------------------------------------- 2. latency cloud
test("cloud (Linux fixture tel + Windows fixture native): every non-empty bucket is one point, shares sum to 1 per test", () => {
  for (const rs of [tel, g]) {
    const v = B.buildLatencyCloud(rs);
    assert.equal(v.tests.length, rs.length);
    v.tests.forEach((t, row) => {
      const pts = v.classes.flatMap((c) => c.points.filter((p) => p.row === row));
      assert.equal(pts.length, rs[row].hist.filter((c) => c > 0).length);
      close(pts.reduce((s, p) => s + p.share, 0), 1, 1e-9);
      assert.equal(pts.reduce((s, p) => s + p.count, 0), t.ios);
    });
    for (const c of v.classes) for (const p of c.points) {
      assert.ok(p.count >= c.min);
      const cls = B.CLOUD_CLASSES.find((k) => p.count >= k.min);
      assert.equal(cls.min, c.min, "a point sits in the biggest class it reaches");
    }
  }
});

test("cloud skips a row without a histogram, never draws it as 0", () => {
  const v = B.buildLatencyCloud([{ ...g[0], hist: undefined }, g[1]]);
  assert.equal(v.tests.length, 1);
  assert.equal(v.skipped.length, 1);
});

// ---------------------------------------------------------------- 3. block-size speed
test("knee math: gain per doubling and the first step under 10%", () => {
  close(B.gainPerDoubling(4096, 100, 8192, 120), 0.2);
  close(B.gainPerDoubling(4096, 100, 16384, 121), 0.1);
  const k = B.findKnee([{ bs: 4096, mbps: 100 }, { bs: 8192, mbps: 200 }, { bs: 16384, mbps: 215 }, { bs: 32768, mbps: 220 }]);
  assert.equal(k.kneeBs, 8192);
  assert.equal(B.findKnee([{ bs: 4096, mbps: 100 }, { bs: 8192, mbps: 200 }]).kneeBs, null, "still gaining");
  assert.equal(B.findKnee([{ bs: 4096, mbps: 100 }]).kneeBs, null);
});

test("speed (Windows fixture 8-row mix): rows split by seq/rand x read/write and depth; MB/s = bytes/1e6; table fields", () => {
  const v = B.buildBlockSpeed(mix);
  assert.equal(v.rows.length, 8);
  assert.deepEqual([...new Set(v.rows.map((r) => r.kind))].sort(), ["rand read", "rand write", "seq read", "seq write"]);
  v.rows.forEach((r, i) => {
    close(r.mbps, mix[i].mbps / 1e6);
    assert.equal(r.iops, mix[i].iops);
    assert.equal(r.p99, mix[i].p99_us);
    const cpu = mix[i].workers.reduce((s, w) => s + w.cpu_pct, 0);
    close(r.cpuPct, cpu, 1e-6);
    close(r.mbpsPerCpu, r.mbps / cpu, 1e-9);
  });
  // seq 1M Q8 and seq 128K Q32 differ in depth, so they are separate one-point curves, never a fake block-size line
  for (const c of v.curves) assert.equal(c.points.length, 1);
  assert.ok(v.curves.every((c) => c.kneeBs == null));
});

test("speed (Windows fixture native): a size run twice at one depth gives its median and the run count", () => {
  const v = B.buildBlockSpeed(g);
  const q32 = v.curves.find((c) => c.depth === "QD32");
  assert.equal(q32.points[0].runs, 2);
  close(q32.points[0].mbps, (g[1].mbps + g[2].mbps) / 2e6, 1e-6);
});

test("speed: a block-size sweep built from real rows finds its knee", () => {
  // Same Windows fixture seq read row at four sizes; MB/s shaped like a real sweep (scaled from the saved 128K and 1M rows).
  const base = mix.find((r) => r.seq && r.read_pct === 100 && r.bs === 131072);
  const mk = (bs, mbps) => ({ ...base, bs, mbps });
  const v = B.buildBlockSpeed([mk(32768, 3.0e9), mk(65536, 5.2e9), mk(131072, base.mbps), mk(262144, base.mbps * 1.03)]);
  assert.equal(v.curves.length, 1);
  assert.equal(v.curves[0].kneeBs, 131072);
});

// ---------------------------------------------------------------- 4. heat maps
test("bs x QD grid (Windows fixture 8-row mix): one grid per kind, missing cells null with a 'not run' entry", () => {
  const grids = B.buildBsQdGrids(mix, "mbps");
  assert.equal(grids.length, 4);
  const rr = grids.find((x) => x.kind === "rand read");
  assert.deepEqual(rr.rowLabels, ["4K"]);
  assert.deepEqual(rr.colLabels, ["QD1", "QD16×16T"]);
  assert.ok(rr.values[0].every((v) => v != null && v > 0));
  const sr = grids.find((x) => x.kind === "seq read");
  assert.deepEqual(sr.rowLabels, ["128K", "1M"]);
  assert.deepEqual(sr.colLabels, ["QD8", "QD32"]);
  assert.equal(sr.values[0][0], null, "128K at QD8 was not run");
  assert.equal(sr.values[1][1], null, "1M at QD32 was not run");
  assert.deepEqual(sr.notRun.sort(), ["128K × QD8", "1M × QD32"].sort());
  for (const gr of grids) for (const row of gr.values) for (const v of row) assert.ok(v === null || v > 0, "never a 0 cell");
});

test("bs x QD p99 grid (Windows fixture pt2 + Linux fixture verify): values are saved p99, depths sorted by in-flight", () => {
  const pg = B.buildBsQdGrids(pt, "p99");
  assert.equal(pg.length, 1);
  assert.deepEqual(pg[0].colLabels, ["QD1×32T", "QD8×4T", "QD32"]);
  assert.equal(pg[0].values[0][2], pt[0].p99_us);
  const vg = B.buildBsQdGrids(ver, "p99");
  assert.deepEqual(vg.map((x) => x.kind).sort(), ["rand read", "rand write"]);
});

test("hist heat map (Linux fixture tel + Windows fixture native): shares match the histogram, empty buckets null, log colour round-trips", () => {
  for (const rs of [tel, g]) {
    const h = B.buildHistHeat(rs);
    assert.equal(h.rowLabels.length, rs.length);
    h.shares.forEach((row, r) => {
      const n = K.histTotal(rs[r].hist);
      row.forEach((s, c) => {
        const cnt = rs[r].hist[h.buckets[c]];
        if (cnt > 0) close(s, cnt / n);
        else assert.equal(s, null);
      });
      close(row.reduce((a, s) => a + (s ?? 0), 0), 1, 1e-9);
    });
    h.logValues.forEach((row, r) => row.forEach((v, c) => {
      if (v == null) return assert.equal(h.shares[r][c], null);
      assert.ok(v >= B.LOG_FLOOR - 1e-9 && v <= 1 + 1e-9);
      close(B.shareFromLog(v, h.minShare), h.shares[r][c], 1e-9);
    }));
  }
});

// ---------------------------------------------------------------- axis names, ticks and labels
test("block sizes are named as the tests name them: 512, 4K ... 512K, 1M, 2M", () => {
  assert.deepEqual([512, 4096, 8192, 16384, 32768, 65536, 131072, 262144, 524288, 1048576, 2097152].map(B.bsLabel), ["512", "4K", "8K", "16K", "32K", "64K", "128K", "256K", "512K", "1M", "2M"]);
});

test("bsAxis: ticks at the sizes present and every binary size between them, never decades", () => {
  const ax = B.bsAxis([4096, 131072, 1048576]);
  assert.equal(ax.min, 4096);
  assert.equal(ax.max, 1048576);
  assert.deepEqual(ax.ticks, [4096, 8192, 16384, 32768, 65536, 131072, 262144, 524288, 1048576]);
  assert.deepEqual(ax.ticks.map(B.bsLabel), ["4K", "8K", "16K", "32K", "64K", "128K", "256K", "512K", "1M"]);
  assert.ok(!ax.ticks.includes(10000) && !ax.ticks.includes(1000), "no decade ticks");
  const one = B.bsAxis([4096]);
  assert.ok(one.min < 4096 && one.max > 4096 && one.ticks.includes(4096), "a single size still gets an axis around it");
  assert.equal(B.bsAxis([]), null);
});

test("short test names: kind, block size, depth and read / write", () => {
  assert.equal(B.shortTest({ seq: true, read_pct: 100, bs: 1048576, qd: 8, threads: 1 }), "SEQ1M QD8 R");
  assert.equal(B.shortTest({ seq: false, read_pct: 0, bs: 4096, qd: 16, threads: 16 }), "RND4K QD16×16T W");
  assert.equal(B.shortTest({ seq: false, read_pct: 70, bs: 4096, qd: 1, threads: 1 }), "RND4K QD1 70%R");
});

test("scatter and cloud carry a row index and a short label per test; full names stay", () => {
  const v = B.buildLatencyScatter(mix);
  assert.deepEqual([...new Set(v.series[0].points.map((p) => p.row))].sort((a, b) => a - b), [0, 1, 2, 3, 4, 5, 6, 7]);
  for (const p of v.series[0].points) assert.ok(p.short.length > 0 && p.short.includes("QD"));
  const c = B.buildLatencyCloud(tel);
  assert.equal(c.tests[0].name, tel[0].name || "test 1");
  assert.ok(c.tests[0].short.startsWith(tel[0].seq ? "SEQ" : "RND"));
});
