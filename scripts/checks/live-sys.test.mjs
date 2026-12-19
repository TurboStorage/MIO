// Per-second CPU and process signals for the live charts (sysSignals.ts, splomData.ts, selection and feed stores,
// WebGL fallback choice, ridge caption). Rows and frames here are hand-written TEST INPUTS that exercise the rules
// (gaps, missing readings, the join tolerance); they are not measurements.
// Run: node --import ./scripts/checks/tsResolve.mjs --test scripts/checks/live-sys.test.mjs
import "./tsResolve.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";

const SG = await import("../../src/components/charts/live/sysSignals.ts");
const SP = await import("../../src/components/charts/live/splomData.ts");
const SEL = await import("../../src/components/charts/live/selection.ts");
const FEED = await import("../../src/components/charts/live/sysFeed.ts");
const WG = await import("../../src/components/charts/live/webglMode.ts");
const LR = await import("../../src/components/charts/live/latencyRidge.ts");
const CAT = await import("../../src/components/charts/live/categorical.ts");

const base = {
  r_iops: 1000, w_iops: 0, r_bps: 1e9, w_bps: 0, qd_avg: 8, qd_peak: 16, qd_now: 8,
  r_p50: 200, r_p99: 900, w_p50: 0, w_p99: 0, r_avg: 250, w_avg: 0, size_avg: 4096, seq_pct: 10, busy: 40, w: "rnd",
};
/** A recorded second (test input). */
const row = (t, over = {}) => ({ ...base, t, ...over });
/** A system frame at second t (SysFrame.t is epoch ms). */
const frame = (t, cpu, proc_io = []) => ({ t: t * 1000, ram: {}, procs: [], gpus: [], cpu, proc_io });
const cpu = (total, kernel, cores = 16) => ({ total_pct: total, kernel_pct: kernel, user_pct: total == null ? null : total - kernel, cores });
const proc = (pid, name, rb, wb, pct) => ({ pid, name, r_bps: rb, w_bps: wb, r_ops: 1, w_ops: 1, cpu_pct: pct, scope: "windows-transfer" });

test("a system frame joins a second only within 0.5 s; otherwise the second has no CPU (a gap)", () => {
  const rows = [row(10), row(11), row(14)];
  const frames = [frame(10.2, cpu(30, 10)), frame(13, cpu(50, 20))];
  const j = SG.joinSys(rows, frames);
  assert.equal(j[0].cpuTotal, 30, "10.2 s is within tolerance of second 10");
  assert.equal(j[1].cpuTotal, null, "nothing within 0.5 s of second 11");
  assert.equal(j[2].cpuTotal, null, "13 s is 1 s from 14: outside tolerance");
  assert.equal(j[0].cores, 16);
});

test("a null CPU value in a frame stays null, and an out-of-range value is rejected", () => {
  const j = SG.joinSys([row(5), row(6)], [frame(5, cpu(null, null)), frame(6, cpu(140, 10))]);
  assert.equal(j[0].cpuTotal, null);
  assert.equal(j[1].cpuTotal, null, "above 100 is not a percentage");
});

test("CPU ms per GB: busy logical processors x 1000 ms over GB per second", () => {
  // 50% of 16 processors = 8 busy processors = 8000 CPU-ms per second; 1e9 bytes/s = 1 GB/s -> 8000 ms per GB.
  assert.equal(SG.cpuMsPerGb(50, 16, 1e9), 8000);
  assert.equal(SG.cpuMsPerGb(50, 16, 0), null, "no bytes moved: the cost is not defined");
  assert.equal(SG.cpuMsPerGb(null, 16, 1e9), null, "no CPU reading: null, not zero");
  assert.equal(SG.cpuMsPerGb(50, null, 1e9), null);
});

test("cost points keep IOPS, kernel CPU and CPU ms per GB, with nulls where a reading is missing", () => {
  const rows = [row(1), row(2, { r_iops: 0, w_iops: 0 }), row(3)];
  const j = SG.joinSys(rows, [frame(1, cpu(40, 10)), frame(3, cpu(null, null))]);
  const pts = SG.costPoints(rows, j);
  assert.equal(pts[0].iops, 1000);
  assert.equal(pts[0].kernel, 10);
  assert.ok(pts[0].msPerGb > 0);
  assert.equal(pts[2].kernel, null);
  assert.equal(pts[2].msPerGb, null);
});

test("cost caption states n and gaps; with no plotted second it says n = 0", () => {
  const rows = [row(1), row(2), row(3)];
  const j = SG.joinSys(rows, [frame(1, cpu(40, 10)), frame(2, cpu(60, 30))]);
  const s = SG.summarizeCost(SG.costPoints(rows, j));
  assert.equal(s.n, 2);
  assert.equal(s.gaps, 1, "second 3 has no CPU reading: a gap");
  assert.match(SG.costCaption(s), /n = 2 seconds, gaps = 1/);
  const none = SG.summarizeCost(SG.costPoints([row(1)], SG.joinSys([row(1)], [])));
  assert.match(SG.costCaption(none), /n = 0/);
});

test("brushing selects the seconds inside the box on both signals; a gap is never selected", () => {
  const ts = [1, 2, 3, 4];
  const xs = [1, 2, null, 4];
  const ys = [10, 20, 30, 40];
  const box = { x0: 1.5, x1: 4.5, y0: 15, y1: 35 };
  assert.deepEqual([...SG.brushSeconds(ts, xs, ys, box)].sort(), [2], "second 3 has no x value; second 1 is outside the x range");
  const reversed = SG.brushSeconds(ts, xs, ys, { x0: 4.5, x1: 1.5, y0: 35, y1: 15 });
  assert.deepEqual([...reversed].sort(), [2], "a box dragged the other way selects the same seconds");
});

test("per-process totals list the busiest processes and how many seconds each was listed", () => {
  const rows = [row(1), row(2), row(3)];
  const j = SG.joinSys(rows, [
    frame(1, cpu(10, 2), [proc(7, "a.exe", 1e6, 0, 5), proc(8, "b.exe", 3e6, 0, 1)]),
    frame(2, cpu(10, 2), [proc(7, "a.exe", 1e6, 0, 5)]),
    frame(3, cpu(10, 2), []),
  ]);
  const top = SG.topProcesses(j, 6);
  assert.deepEqual(top.map((t) => t.name), ["b.exe", "a.exe"]);
  assert.equal(top[1].listedSeconds, 2);
  assert.equal(top[1].bytes, 2e6);
});

test("who-loads caption names the scope and counts seconds with a process list", () => {
  const rows = [row(1), row(2)];
  // second 2 has no system frame at all: a gap, not an empty list
  const j = SG.joinSys(rows, [frame(1, cpu(10, 2), [proc(7, "a.exe", 1e6, 0, 5)])]);
  const s = SG.summarizeWho(rows, j);
  assert.equal(s.n, 1);
  assert.equal(s.gaps, 1);
  const cap = SG.whoCaption(s);
  assert.match(cap, /n = 1 seconds with a process list, gaps = 1/);
  assert.match(cap, /Windows I\/O transfer counts/, "the scope is stated, so bytes are not read as drive bytes");
});

test("SPLOM: complete-case n counts only seconds where every signal exists; log signals drop zero", () => {
  const rows = [row(1), row(2), row(3, { r_iops: 0, w_iops: 0, r_bps: 0 })];
  const j = SG.joinSys(rows, [frame(1, cpu(10, 2)), frame(2, cpu(12, 3)), frame(3, cpu(11, 2))]);
  const d = SP.prepSplom(rows, j);
  assert.equal(d.ts.length, 3);
  assert.equal(d.complete, 2, "seconds 1 and 2 have every signal; second 3 has zero IOPS, which is not a log value");
  const iopsIdx = 0;
  assert.equal(d.values[iopsIdx][2], null, "IOPS of 0 is not a log value");
  assert.ok(d.domain.every((dm) => dm.hi > dm.lo));
});

test("the selection store notifies subscribers once per change and clears on an empty set", () => {
  let calls = 0;
  const off = SEL.selectionStore.subscribe(() => calls++);
  SEL.setSelection(new Set([3, 4]), "splom-0-1");
  assert.equal(SEL.selectionStore.get().seconds.size, 2);
  assert.equal(SEL.selectionStore.get().source, "splom-0-1");
  assert.equal(calls, 1, "one brush notifies once");
  SEL.setSelection(new Set(), "x");
  assert.equal(SEL.selectionStore.get().seconds, null, "an empty brush is no selection");
  off();
  SEL.setSelection(null, "");
});

test("the system feed keeps at most 600 frames and the newest last", () => {
  for (let i = 0; i < 605; i++) FEED.pushSysFrame(frame(i, cpu(1, 0)));
  const got = FEED.sysFramesNow();
  assert.equal(got.length, 600);
  assert.equal(got[599].t, 604000);
  assert.equal(got[0].t, 5000, "the five oldest frames were dropped");
});

test("WebGL fallback: 3D when WebGL2 is there; a named 2D message when it is not", () => {
  assert.deepEqual(WG.liveMode(true, "Load space"), { kind: "3d" });
  const m = WG.liveMode(false, "Load space");
  assert.equal(m.kind, "message");
  assert.match(m.text, /Load space: the 3D view needs WebGL2/);
  assert.match(m.text, /2D summary and the numbers/);
});

test("latency ridge caption: worst p99 with honest n and gaps; n = 0 when no second has a latency", () => {
  const cols = [
    { t: 1, breakBefore: false, v: [null, null, null, null, null, null] },
    { t: 2, breakBefore: false, v: [100, 100, 900, null, null, null] },
    { t: 3, breakBefore: false, v: [null, null, null, null, null, null] },
  ];
  const d = { cols, lo: 10, hi: 1e4, maxP99: 900 };
  const cap = LR.ridgeCaption(d);
  assert.match(cap, /n = 1 seconds with a latency; gaps = 2/);
  assert.match(cap, /Worst p99 900 µs/);
  assert.match(LR.ridgeCaption({ cols: [], lo: 1, hi: 10, maxP99: 0 }), /n = 0/);
});

test("categorical slots are fixed: a slot always maps to the same hue, and overflow clamps (never generated)", () => {
  assert.equal(CAT.catHue(0, true), CAT.CAT_DARK[0]);
  assert.equal(CAT.catHue(5, false), CAT.CAT_LIGHT[5]);
  assert.equal(CAT.catHue(40, false), CAT.CAT_LIGHT[5], "past the palette the last slot is reused, not a new hue");
  assert.equal(CAT.CAT_LIGHT.length, 6);
});

// ---- round 3: CPU cost, SparkGrid readouts, label collisions, camera fit, Splom geometry (hand-computed numbers) ----
const SL = await import("../../src/components/charts/live/stageLayout.ts");

test("CPU ms per GB, hand-computed: 4% of 16 processors is 640 CPU-ms per second; at 2.5 GB/s that is 256 ms per GB", () => {
  assert.equal(SG.cpuMsPerGb(4, 16, 2.5e9), 256);
  // 1 GB/s at 100% of 2 processors: 2000 CPU-ms per second over 1 GB/s = 2000 ms per GB.
  assert.equal(SG.cpuMsPerGb(100, 2, 1e9), 2000);
});

test("SparkGrid readout shows the RAW value at a second, not the log10 axis value (3 IOPS was log10 of 1000)", () => {
  const rows = [row(1, { r_iops: 1000, w_iops: 0, r_bps: 1e9, w_bps: 0, r_p99: 900 })];
  const j = SG.joinSys(rows, [frame(1, cpu(50, 10, 16))]);
  const get = (key) => SG.readoutAt(rows, j, 0).find((x) => x.key === key).text;
  assert.equal(get("iops"), "1.0k IOPS", "1000 IOPS, not 3 IOPS");
  assert.equal(get("p99"), "900 µs");
  assert.equal(get("mbps"), "1000 MB/s", "1e9 bytes/s is 1000 MB/s (1e6 bytes per MB)");
  assert.equal(get("cost"), "8000 ms/GB", "50% of 16 processors at 1 GB/s is 8000 ms per GB");
  assert.equal(SG.fmtSignal(SG.SPARK_SIGNALS.find((s) => s.key === "iops"), null), "no reading");
});

test("the CPU cost tile and the CPU cost caption use one formula: the same second gives the same number", () => {
  const rows = [row(1, { r_bps: 1e9 }), row(2, { r_bps: 2e9 }), row(3, { r_bps: 4e9 })];
  const j = SG.joinSys(rows, [frame(1, cpu(50, 10, 16)), frame(2, cpu(50, 10, 16)), frame(3, cpu(50, 10, 16))]);
  const pts = SG.costPoints(rows, j);
  // Hand-computed: 8000, 4000, 2000 ms per GB; median 4000.
  assert.deepEqual(pts.map((p) => p.msPerGb), [8000, 4000, 2000]);
  const s = SG.summarizeCost(pts);
  assert.equal(s.msPerGbMedian, 4000);
  assert.match(SG.costCaption(s), /median CPU cost 4000 ms per GB/);
  assert.equal(SG.readoutAt(rows, j, 0).find((x) => x.key === "cost").text, "8000 ms/GB");
  assert.equal(SG.readoutAt(rows, j, 2).find((x) => x.key === "cost").text, "2000 ms/GB");
});

test("label collision pass: a lower-priority label that overlaps a placed one is hidden; a clear one stays", () => {
  const box = (x, y, priority, order) => ({ x, y, w: 40, h: 12, priority, order });
  // Title (priority 2) and tick (priority 1) at the same spot: the title wins. A far label is kept.
  assert.deepEqual(SL.layoutLabels([box(10, 10, 1, 0), box(12, 11, 2, 1), box(200, 200, 0, 2)]), [false, true, true]);
  // Equal priority: the earlier label wins.
  assert.deepEqual(SL.layoutLabels([box(10, 10, 0, 0), box(10, 10, 0, 1)]), [true, false]);
  // Touching within the pad counts as a clash (3 px default): 10 + 40 + 2 = 52 is inside 52 + 3.
  assert.deepEqual(SL.layoutLabels([box(10, 10, 0, 0), box(52, 10, 0, 1)]), [true, false]);
  assert.deepEqual(SL.layoutLabels([box(10, 10, 0, 0), box(60, 10, 0, 1)]), [true, true]);
});

test("camera fit: centre of the data box and a distance that keeps its sphere in a 40 degree field of view", () => {
  // Box from (0,0,0) to (2,0,0): centre (1,0,0), half-diagonal 1. distance = 1 / sin(20 deg) x 1.15.
  const v = SL.fitView([0, 0, 0], [2, 0, 0], 40);
  assert.deepEqual(v.target, [1, 0, 0]);
  assert.equal(v.radius, 1);
  assert.ok(Math.abs(v.distance - 1 / Math.sin((20 * Math.PI) / 180) * 1.15) < 1e-9);
  // A single point still gets a sensible minimum radius (0.5), not zero.
  assert.equal(SL.fitView([3, 3, 3], [3, 3, 3], 40).radius, 0.5);
});

test("Splom: IOPS x kernel CPU is the cell that points at CpuCostTrail, in either order; other pairs are plotted", () => {
  assert.equal(SP.isCostTrailPair("iops", "kern"), true);
  assert.equal(SP.isCostTrailPair("kern", "iops"), true);
  assert.equal(SP.isCostTrailPair("iops", "mbps"), false);
  assert.equal(SP.isCostTrailPair("busy", "kern"), false);
});

test("Splom plot mapping, hand-computed: a 200 x 118 cell has a 160 x 90 plot at (30, 12)", () => {
  const r = SP.plotRect(200, 118);
  assert.deepEqual([r.x0, r.y0, r.pw, r.ph], [30, 12, 160, 90]);
  assert.equal(SP.xToDomain(110, r.x0, r.pw, 0, 7), 3.5, "the middle pixel of the plot is the middle of the domain");
  assert.equal(SP.yToDomain(57, r.y0, r.ph, 0, 100), 50, "the middle row is 50 percent");
  assert.equal(SP.yToDomain(12, r.y0, r.ph, 0, 100), 100, "the top row is the domain's high end");
});
