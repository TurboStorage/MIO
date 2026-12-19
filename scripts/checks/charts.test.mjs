// Charts checks (no browser, no WebGL): the pure 3D-plot math and the two data builders, run on a real saved Windows fixture result
// (fixtures/sample-win-native-result.json). Run: node --test scripts/checks/charts.test.mjs
import "./tsResolve.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const M = await import("../../src/plot3dMath.ts");
const C = await import("../../src/resultCharts.ts");
const run = JSON.parse(readFileSync(new URL("./fixtures/sample-win-native-result.json", import.meta.url), "utf8"));
const close = (a, b, eps = 1e-9) => assert.ok(Math.abs(a - b) <= eps, `${a} vs ${b}`);

test("linear scale maps min to 0 and max to 1", () => {
  const s = M.makeScale(10, 30, false);
  close(s.frac(10), 0);
  close(s.frac(30), 1);
  close(s.frac(20), 0.5);
  close(s.frac(40), 1.5, 1e-9); // outside the range stays outside (no clamp)
  assert.ok(Number.isNaN(s.frac(NaN)));
});

test("log scale maps by decades and cannot draw zero or negatives", () => {
  const s = M.makeScale(1, 1000, true);
  close(s.frac(1), 0);
  close(s.frac(10), 1 / 3);
  close(s.frac(1000), 1);
  close(s.frac(Math.sqrt(1000)), 0.5);
  assert.ok(Number.isNaN(s.frac(0)), "zero is dropped, not clamped");
  assert.ok(Number.isNaN(s.frac(-5)));
});

test("log axis ticks are powers of ten; a short range gets 1-2-5 marks; many decades thin out", () => {
  assert.deepEqual(M.ticks(M.makeScale(1, 100000, true)), [1, 10, 100, 1000, 10000, 100000]);
  assert.deepEqual(M.ticks(M.makeScale(3, 3000, true)), [10, 100, 1000]);
  assert.deepEqual(M.ticks(M.makeScale(1, 10, true)), [1, 10]);
  assert.deepEqual(M.ticks(M.makeScale(10, 90, true)), [10, 20, 50]);
  const wide = M.ticks(M.makeScale(1, 1e15, true));
  assert.ok(wide.length <= 9 && wide[0] === 1 && wide.every((v) => Math.log10(v) % 1 === 0));
});

test("linear ticks use a 1-2-5 step and stay inside the range without float noise", () => {
  assert.deepEqual(M.ticks(M.makeScale(0, 1, false)), [0, 0.2, 0.4, 0.6, 0.8, 1]);
  const t = M.ticks(M.makeScale(0, 300000, false));
  assert.deepEqual(t, [0, 100000, 200000, 300000]);
  assert.ok(t.every((v) => v >= 0 && v <= 300000));
});

test("autoRange: nice ends; zeros and negatives ignored on a log axis; includeZero pins the floor", () => {
  assert.deepEqual(M.autoRange([1.04, 152000], true), { min: 1, max: 1000000 });
  assert.deepEqual(M.autoRange([0, -3, 70, 190], true), { min: 10, max: 1000 });
  assert.deepEqual(M.autoRange([0, 0], true), { min: 1, max: 10 }, "nothing drawable: a default range");
  const lin = M.autoRange([0.02, 0.37], false, true);
  assert.equal(lin.min, 0);
  assert.ok(lin.max >= 0.37 && lin.max <= 0.5);
  assert.deepEqual(M.autoRange([], false), { min: 0, max: 1 });
});

test("degenerate ranges: equal values sit in the middle, never divide by zero", () => {
  const lin = M.makeScale(5, 5, false);
  assert.ok(lin.min < 5 && lin.max > 5);
  close(lin.frac(5), 0.5);
  const lg = M.makeScale(100, 100, true);
  assert.equal(lg.min, 10);
  assert.equal(lg.max, 1000);
  close(lg.frac(100), 0.5);
  const zero = M.makeScale(0, 0, false);
  close(zero.frac(0), 0.5);
  const a = M.autoRange([7, 7, 7], false);
  assert.ok(a.min < 7 && a.max > 7);
  const b = M.autoRange([100, 100], true);
  assert.deepEqual(b, { min: 10, max: 1000 });
  const c = M.autoRange([42, 42], true);
  assert.ok(c.min < 42 && c.max > 42);
  const bad = M.makeScale(NaN, 5, true);
  assert.ok(Number.isFinite(bad.min) && bad.min > 0);
});

test("log axis whose lower bound is <= 0 takes max/1000", () => {
  const s = M.makeScale(0, 1000, true);
  close(s.min, 1);
  assert.equal(s.max, 1000);
});

test("sceneCoord centres the axis on 0; nearestIndex picks within the radius only", () => {
  assert.equal(M.sceneCoord(0, 10), -5);
  assert.equal(M.sceneCoord(0.5, 10), 0);
  assert.equal(M.sceneCoord(1, 10), 5);
  assert.ok(Number.isNaN(M.sceneCoord(NaN, 10)));
  const pts = [{ sx: 10, sy: 10 }, { sx: 50, sy: 50 }, { sx: NaN, sy: 0 }];
  assert.equal(M.nearestIndex(pts, 48, 52, 10), 1);
  assert.equal(M.nearestIndex(pts, 200, 200, 10), -1);
  assert.equal(M.nearestIndex([], 0, 0, 10), -1);
});

test("formatNumber is short and exact enough for a tick label", () => {
  assert.equal(M.formatNumber(0), "0");
  assert.equal(M.formatNumber(1500), "1.5K");
  assert.equal(M.formatNumber(20000000), "20M");
  assert.equal(M.formatNumber(0.25), "0.25");
  assert.equal(M.formatNumber(NaN), "");
});

test("the fixture is a historical Windows fixture result with three tests that have histograms", () => {
  assert.equal(run.results.length, 3);
  for (const r of run.results) assert.ok(Array.isArray(r.hist) && r.hist.length > 0);
});

test("bucket helpers follow 2^(i/8) .. 2^((i+1)/8) us", () => {
  close(C.bucketMidUs(0), Math.pow(2, 1 / 16));
  assert.equal(C.bucketOf(1, 192), 0);
  assert.equal(C.bucketOf(2, 192), 8);
  assert.equal(C.bucketOf(0, 192), -1);
  assert.equal(C.bucketOf(1e30, 192), 191, "beyond the last bucket lands in the last one");
});

test("ridges on the historical Windows fixture result: 3 ridges, shares sum to 1, p99 marker at the row's p99_us, I/O counts positive", () => {
  const { ridges, skipped } = C.buildRidges(run.results);
  assert.equal(ridges.length, 3);
  assert.deepEqual(skipped, []);
  ridges.forEach((rg, i) => {
    const row = run.results[i];
    close(rg.points.reduce((s, p) => s + p.share, 0), 1, 1e-9);
    assert.equal(rg.p99Us, row.p99_us);
    assert.equal(rg.name, row.name);
    assert.ok(rg.ios > 0);
    assert.equal(rg.ios, row.hist.reduce((a, b) => a + b, 0));
    assert.equal(rg.opsReported, row.ops_r + row.ops_w);
    assert.ok(rg.points.every((p) => p.us > 0 && p.share >= 0));
    assert.ok(rg.points.every((p, k, a) => k === 0 || p.us > a[k - 1].us), "latency grows along the ridge");
    // the p99 marker sits on the bucket that holds p99_us, and 99% of I/Os are at or below that bucket
    const b = C.bucketOf(row.p99_us, row.hist.length);
    close(rg.p99Share, row.hist[b] / rg.ios);
    let cum = 0;
    for (let k = 0; k <= b; k++) cum += row.hist[k];
    assert.ok(cum / rg.ios >= 0.985, `cumulative share up to the p99 bucket is ${cum / rg.ios}`);
  });
});

test("ridges skip a row without a histogram and say so", () => {
  const rows = [{ name: "prefill", hist: [], ops_r: 0, ops_w: 0, p99_us: 0 }, run.results[0]];
  const { ridges, skipped } = C.buildRidges(rows);
  assert.equal(ridges.length, 1);
  assert.equal(ridges[0].row, 1);
  assert.deepEqual(skipped, ["prefill"]);
});

test("CPU / IOPS / p99 points on the historical Windows fixture result: 3 finite points with their table figures", () => {
  const { points, skipped } = C.buildCpuPoints(run.results);
  assert.equal(points.length, 3);
  assert.deepEqual(skipped, []);
  points.forEach((p, i) => {
    const row = run.results[i];
    for (const v of [p.cpuPct, p.iops, p.p99Us, p.ios, p.coresUsed, p.iosPerCoreSecond, p.iopsPerCpuPct]) assert.ok(Number.isFinite(v) && v > 0, JSON.stringify(p));
    assert.equal(p.cpuBasis, "workers");
    assert.equal(p.iops, row.iops);
    assert.equal(p.p99Us, row.p99_us);
    assert.equal(p.ios, row.ops_r + row.ops_w);
    const cpu = row.workers.map((w) => w.cpu_pct);
    close(p.cpuPct, cpu.reduce((a, b) => a + b, 0) / cpu.length);
    close(p.coresUsed, cpu.reduce((a, b) => a + b, 0) / 100);
    close(p.iosPerCoreSecond, row.iops / p.coresUsed, 1e-6);
    close(p.iopsPerCpuPct, row.iops / p.cpuPct, 1e-6);
  });
});

test("CPU points: system CPU is the fallback (no core count); rows with no CPU, IOPS or p99 are listed, not drawn", () => {
  const base = { name: "t", iops: 1000, p99_us: 50, ops_r: 10, ops_w: 0, hist: [] };
  const { points, skipped } = C.buildCpuPoints([
    { ...base, name: "sys", sys_cpu_pct: [10, null, 30] },
    { ...base, name: "none" },
    { ...base, name: "nop99", p99_us: 0, sys_cpu_pct: [5] },
    { ...base, name: "noiops", iops: NaN, workers: [{ cpu_pct: 50 }] },
    { ...base, name: "zerocpu", workers: [{ cpu_pct: 0 }] },
  ]);
  assert.deepEqual(points.map((p) => p.name), ["sys", "zerocpu"]);
  assert.equal(points[0].cpuBasis, "system");
  assert.equal(points[0].cpuPct, 20, "null seconds are not averaged in as zero");
  assert.equal(points[0].coresUsed, null);
  assert.equal(points[0].iosPerCoreSecond, null);
  assert.equal(points[0].iopsPerCpuPct, 50);
  assert.equal(points[1].iosPerCoreSecond, null, "0% CPU: no per-core figure rather than infinity");
  assert.deepEqual(skipped.map((s) => s.name), ["none", "nop99", "noiops"]);
});

test("fmtUsAxis picks us, ms or s", () => {
  assert.equal(C.fmtUsAxis(68.67), "68.7 µs");
  assert.equal(C.fmtUsAxis(1500), "1.5 ms");
  assert.equal(C.fmtUsAxis(2.5e6), "2.5 s");
});

const compare = JSON.parse(readFileSync(new URL("./fixtures/compare/sample-old-04.json", import.meta.url), "utf8"));
const THEME = ["#22d3ee", "#fbb024", "#e3b45a", "#8cb2d2", "#34d399", "#fb7185"];

test("short depth names come from the row fields; full names stay on the ridges", () => {
  const names = compare.results.map((r) => C.shortTestName(r));
  assert.deepEqual(names, ["SEQ1M Q8 R", "SEQ128K Q32 R", "RND4K Q16T16 R", "RND4K Q1 R", "SEQ1M Q8 W", "SEQ128K Q32 W", "RND4K Q16T16 W", "RND4K Q1 W"]);
  assert.equal(C.shortTestName({ name: "odd", bs: 0, qd: 1, threads: 1, seq: true, read_pct: 50 }), "odd", "no block size: keep the name");
  assert.equal(C.shortTestName({ name: "mix", bs: 4096, qd: 4, threads: 1, seq: false, read_pct: 70 }), "RND4K Q4 70R");
});

test("8-test fixture puts reads first, then writes, with one blank slot between the groups; slots are unique", () => {
  const { ridges, skipped, labels } = C.buildRidges(compare.results);
  assert.equal(ridges.length, 8);
  assert.deepEqual(skipped, []);
  assert.deepEqual(labels.slice(0, 4), ["SEQ1M Q8 R", "SEQ128K Q32 R", "RND4K Q16T16 R", "RND4K Q1 R"]);
  assert.equal(labels[4], "", "blank slot between reads and writes");
  assert.deepEqual(labels.slice(5), ["SEQ1M Q8 W", "SEQ128K Q32 W", "RND4K Q16T16 W", "RND4K Q1 W"]);
  ridges.forEach((rg) => assert.equal(labels[rg.slot], rg.short));
  assert.equal(new Set(ridges.map((rg) => rg.slot)).size, 8);
  assert.equal(ridges.filter((rg) => rg.read).length, 4);
});

test("ridge colours: 8 tests get 8 distinct colours, the theme's six first, lighter variants after", () => {
  const cols = C.ridgeColors(8, THEME);
  assert.equal(new Set(cols).size, 8);
  assert.deepEqual(cols.slice(0, 6), THEME);
  assert.ok(cols.slice(6).every((c) => /^#[0-9a-f]{6}$/.test(c)));
  assert.deepEqual(C.ridgeColors(3, THEME), THEME.slice(0, 3));
  assert.deepEqual(C.ridgeColors(2, ["not a colour"]).length, 2, "no usable palette colour: fallback, still n colours");
  assert.equal(C.mixHex("#000000", "#ffffff", 0.5), "#808080");
});

test("fitFactor frames every item with the margin, from any angle", () => {
  // Panel 400 x 300: half sizes 200 and 150 px, shrunk by the 12% margin.
  const hw = 200 / 1.12;
  const hh = 150 / 1.12;
  // A point at the panel edge, with no size, limits the zoom to the margin.
  assert.ok(Math.abs(M.fitFactor([{ dx: 200, dy: 0, hw: 0, hh: 0 }], 400, 300) - hw / 200) < 1e-12);
  // A label that is wide at the edge pulls the zoom in more than the bare point does.
  const k = M.fitFactor([{ dx: 180, dy: 0, hw: 30, hh: 0 }], 400, 300);
  assert.ok(Math.abs(k - (hw - 30) / 180) < 1e-12);
  // The tighter of the two axes wins.
  assert.ok(Math.abs(M.fitFactor([{ dx: 10, dy: 140, hw: 0, hh: 0 }], 400, 300) - hh / 140) < 1e-12);
  // Nothing to fit, or items that cannot be drawn, leave the zoom as it is.
  assert.equal(M.fitFactor([], 400, 300), 1);
  assert.equal(M.fitFactor([{ dx: 0, dy: 0, hw: 0, hh: 0 }, { dx: NaN, dy: 5, hw: 0, hh: 0 }], 400, 300), 1);
  // A label bigger than the panel gives a tiny factor (the caller clamps the zoom), never a negative one.
  assert.ok(M.fitFactor([{ dx: 100, dy: 0, hw: 500, hh: 0 }], 400, 300) > 0);
});
