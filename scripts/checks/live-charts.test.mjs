// Data prep behind the live charts (src/components/charts/live/*.ts). Pure functions only, no WebGL.
// Rows here are hand-written TEST INPUTS that exercise the rules (gaps, missing readings, empty directions); they are
// not measurements. Run: node --import ./scripts/checks/tsResolve.mjs --test scripts/checks/live-charts.test.mjs
import "./tsResolve.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";

const S = await import("../../src/components/charts/live/series.ts");
const L = await import("../../src/components/charts/live/loadSpace.ts");
const R = await import("../../src/components/charts/live/latencyRidge.ts");
const H = await import("../../src/components/charts/live/heatData.ts");
const W = await import("../../src/components/charts/live/streamData.ts");
const M = await import("../../src/components/charts/live/matrices.ts");

const base = {
  r_iops: 1000, w_iops: 0, r_bps: 4.096e6, w_bps: 0, qd_avg: 8, qd_peak: 16, qd_now: 8,
  r_p50: 200, r_p99: 900, w_p50: 0, w_p99: 0, r_avg: 250, w_avg: 0, size_avg: 4096, seq_pct: 10, busy: 40, w: "rnd",
};
/** A recorded second; `over` replaces fields (a test input, not a measurement). */
const row = (t, over = {}) => ({ ...base, t, ...over });

test("recentRows flags gaps and keeps the last 600 seconds", () => {
  const rows = [row(1), row(2), row(3), row(10), row(11)];
  const p = S.recentRows(rows);
  assert.deepEqual(p.map((x) => x.gapBefore), [true, false, false, true, false]);
  const many = Array.from({ length: 700 }, (_, i) => row(i + 1));
  assert.equal(S.recentRows(many).length, S.MAX_POINTS);
  assert.equal(S.recentRows(many)[0].row.t, 101);
});

test("a direction with no operations has no latency (null), never 0", () => {
  const r = row(1, { w_iops: 0, w_avg: 0, w_p50: 0, w_p99: 0 });
  assert.equal(S.dirLatency(r, "w", "p99"), null);
  assert.equal(S.dirLatency(r, "r", "p99"), 900);
  assert.equal(S.latencyUs(row(1)), (250 * 1000) / 1000);
});

test("latency is null for NaN, negative or non-positive readings", () => {
  assert.equal(S.dirLatency(row(1, { r_p99: Number.NaN }), "r", "p99"), null);
  assert.equal(S.dirLatency(row(1, { r_p99: -5 }), "r", "p99"), null);
  assert.equal(S.dirLatency(row(1, { r_p99: 0 }), "r", "p99"), null);
});

test("load space: invalid seconds are skipped and break the trail; Little's law uses mean latency", () => {
  const rows = [
    row(1, { r_iops: 1000, r_avg: 200 }),
    row(2, { qd_avg: Number.NaN }),
    row(3, { r_iops: 2000, r_avg: 400, qd_avg: 4 }),
  ];
  const d = L.prepLoadSpace(S.recentRows(rows));
  assert.equal(d.points.length, 2);
  assert.equal(d.points[1].breakBefore, true, "the skipped second must break the trail");
  assert.ok(Math.abs(d.points[1].x - Math.log10(2000)) < 1e-12);
  assert.equal(d.current.t, 3);
  // predicted QD = IOPS x mean latency (seconds): 2000 x 400e-6 = 0.8
  assert.ok(Math.abs(d.littles.predictedQd - 0.8) < 1e-9);
  assert.equal(d.littles.measuredQd, 4);
  assert.equal(d.qdMax, 8, "the first second had QD 8, so the axis tops at 8");
});

test("load space: the axis domain is fitted to the data, and every point and tick lies inside it", () => {
  const rows = [row(1, { r_iops: 1000, r_avg: 200 }), row(2, { r_iops: 10000, r_avg: 2000 })];
  const d = L.prepLoadSpace(S.recentRows(rows));
  const [x0, x1] = d.domain.x;
  const [z0, z1] = d.domain.z;
  for (const p of d.points) {
    assert.ok(p.x >= x0 && p.x <= x1, "an IOPS point outside the fitted axis");
    assert.ok(p.z >= z0 && p.z <= z1, "a latency point outside the fitted axis");
  }
  assert.ok(x1 - x0 < 7, "the fitted IOPS axis is narrower than the old fixed 0 to 7 cube");
  for (const t of L.logTicks(d.domain.x)) assert.ok(t.log >= x0 && t.log <= x1, `IOPS tick ${t.value} outside the axis`);
  for (const t of L.logTicks(d.domain.z)) assert.ok(t.log >= z0 && t.log <= z1, `latency tick ${t.value} outside the axis`);
});

test("log ticks: whole decades on a wide axis; a narrow axis adds 2x and 5x so it keeps at least three labels", () => {
  const wide = L.logTicks([0, 3]);
  assert.deepEqual(wide.map((t) => t.value), [1, 10, 100, 1000], "a two-decade-plus axis keeps whole decades only");
  // Every fitted axis is at least one decade wide, so the 1-2-5 pattern (three ticks per decade) always gives three.
  for (const d of [[2.5, 3.5], [3.05, 4.05], [2.95, 3.95], [0.7, 1.7], [2, 3.99], [0.4, 1.4]]) {
    const ticks = L.logTicks(d);
    assert.ok(ticks.length >= 3, `domain ${d} gives ${ticks.length} ticks`);
    for (const t of ticks) {
      assert.ok(t.log >= d[0] && t.log <= d[1], `tick ${t.value} outside ${d}`);
      assert.ok(Math.abs(Math.log10(t.value) - t.log) < 1e-9, "each tick names the value at its position");
    }
  }
  const one = L.logTicks([2.5, 3.5]);
  assert.deepEqual(one.map((t) => t.value), [500, 1000, 2000], "the 2x and 5x steps that fall inside the axis, with the whole decade");
});

test("load space: a flat trail still gets at least one decade of axis, centred on the data", () => {
  const d = L.prepLoadSpace(S.recentRows([row(1, { r_iops: 1000, r_avg: 200 })]));
  const [x0, x1] = d.domain.x;
  assert.ok(x1 - x0 >= 1 - 1e-12, "a single value must not collapse the axis");
  assert.ok(Math.abs((x0 + x1) / 2 - 3) < 1e-9, "centred on log10(1000)");
});

test("load space: latency ticks read in µs, ms and s with the value that the tick names", () => {
  assert.equal(L.formatMicros(1), "1 µs");
  assert.equal(L.formatMicros(100), "100 µs");
  assert.equal(L.formatMicros(1000), "1 ms");
  assert.equal(L.formatMicros(1e6), "1 s");
  assert.equal(L.formatMicros(1e8), "100 s");
});

test("load space: the workload class is carried, and an empty window gives no current point", () => {
  const d = L.prepLoadSpace(S.recentRows([row(1, { w: "seq" })]));
  assert.equal(d.points[0].w, "seq");
  const e = L.prepLoadSpace([]);
  assert.equal(e.current, null);
  assert.equal(e.littles, null);
});

test("latency ridge: lanes without a direction are null; domain is a power of ten around the data", () => {
  const rows = [row(1, { r_p50: 80, r_avg: 120, r_p99: 900 }), row(2, { w_iops: 500, w_p50: 150, w_avg: 300, w_p99: 3000, r_iops: 0, r_p50: 0, r_avg: 0, r_p99: 0 })];
  const d = R.prepRidge(S.recentRows(rows));
  assert.equal(d.cols.length, 2);
  assert.deepEqual(d.cols[0].v.slice(0, 3), [80, 120, 900]);
  assert.deepEqual(d.cols[0].v.slice(3), [null, null, null]);
  assert.deepEqual(d.cols[1].v.slice(0, 3), [null, null, null]);
  assert.equal(d.lo, 10);
  assert.equal(d.hi, 10000);
  assert.equal(d.maxP99, 3000);
});

test("size heat: each second lights its size row for the directions that moved bytes", () => {
  const rows = [row(1, { size_avg: 4096, r_bps: 4e6, w_iops: 100, w_bps: 4e5, w_p50: 1, w_p99: 2, w_avg: 1 }), row(2, { size_avg: 0 })];
  const d = H.prepSizeHeat(S.recentRows(rows));
  assert.equal(d.cols[1].valid, false, "invalid size_avg is a gap column");
  const bins = d.cells.map((c) => [c.col, c.bin, c.dir]);
  assert.deepEqual(bins, [[0, 3, "r"], [0, 3, "w"]]);
  assert.equal(H.sizeBin(512), 0);
  assert.equal(H.sizeBin(4096), 3);
  assert.equal(H.sizeBin(1e9), 15);
  assert.equal(d.cells[0].norm, 1);
});

test("stream: a second with an invalid byte count breaks the stream; seq_pct is kept only when valid", () => {
  const rows = [row(1, { w_bps: 1e6, w_iops: 10 }), row(2, { r_bps: Number.NaN }), row(3, { seq_pct: 150 })];
  const d = W.prepStream(S.recentRows(rows));
  assert.equal(d.cols[1].r, null);
  assert.equal(d.cols[2].breakBefore, true);
  assert.equal(d.cols[2].seq, null);
  assert.equal(d.maxBps, 4.096e6);
});

test("correlation: Spearman on ranks, pairwise-complete n and excluded counts", () => {
  const a = { key: "a", label: "a", values: [1, 2, 3, 4, 5, null] };
  const b = { key: "b", label: "b", values: [10, 20, 30, 40, 50, 60] };
  const m = M.correlationMatrix([a, b]);
  assert.ok(Math.abs(m[0][1].rho - 1) < 1e-12);
  assert.equal(m[0][1].n, 5);
  assert.equal(m[0][1].excluded, 1);
  const flat = { key: "c", label: "c", values: [5, 5, 5, 5, 5, 5] };
  assert.equal(M.correlationMatrix([a, flat])[0][1].rho, null, "a constant metric has no correlation");
  assert.deepEqual(M.ranks([3, 1, 3]), [2.5, 1, 2.5]);
});

test("qd x size matrix: medians and counts per cell; empty cells stay empty", () => {
  const rows = [
    row(1, { qd_avg: 1, size_avg: 4096, r_iops: 100, w_iops: 0, r_bps: 4e5, w_bps: 0 }),
    row(2, { qd_avg: 1, size_avg: 4096, r_iops: 300, w_iops: 0, r_bps: 1.2e6, w_bps: 0 }),
    row(3, { qd_avg: 1, size_avg: 4096, r_iops: 500, w_iops: 0, r_bps: 2e6, w_bps: 0 }),
  ];
  const m = M.qdSizeMatrix(rows, "iops");
  assert.equal(m[0][0].n, 3);
  assert.equal(m[0][0].median, 300);
  assert.equal(m[6][5].n, 0);
  assert.equal(m[6][5].median, null);
  assert.equal(M.qdSizeMatrix(rows, "mbps")[0][0].median, 1.2);
});

test("p99 caption is null with too few seconds, and reports the ratio when there are enough", () => {
  const few = [row(1, { qd_avg: 4 })];
  assert.equal(M.p99VsQdCaption(few), null);
  const lo = Array.from({ length: 5 }, (_, i) => row(i + 1, { qd_avg: 4, r_p99: 100 }));
  const hi = Array.from({ length: 5 }, (_, i) => row(i + 10, { qd_avg: 40, r_p99: 400 }));
  const text = M.p99VsQdCaption([...lo, ...hi]);
  assert.match(text, /p99 rose 4\.0x/);
});

test("metric series: every metric has one value per second, null where missing", () => {
  const ms = M.metricSeries([row(1), row(2, { size_avg: 0 })]);
  for (const m of ms) assert.equal(m.values.length, 2);
  assert.equal(ms.find((m) => m.key === "size").values[1], null);
});
