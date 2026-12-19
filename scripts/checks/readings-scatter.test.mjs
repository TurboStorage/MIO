// Device-free checks of the scatter-signal logic in src/readings.ts (selector support, exclusion count, fallback).
//   node --test scripts/checks/readings-scatter.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";

const R = await import(new URL("../../src/readings.ts", import.meta.url).href);

const sec = (o = {}) => ({ r_iops: 100, w_iops: 100, r_bps: 1000, w_bps: 3000, qd_avg: 2, r_avg: 100, w_avg: 300, busy: 50, ...o });
const good = (n, o = {}) => Array.from({ length: n }, (_, i) => sec({ r_iops: 100 + i, ...o }));

test("the horizontal signal is IOPS, or queue depth when IOPS is the vertical one", () => {
  assert.equal(R.scatterX("latency"), "iops");
  assert.equal(R.scatterX("queue"), "iops");
  assert.equal(R.scatterX("busy"), "iops");
  assert.equal(R.scatterX("iops"), "queue");
});

test("every signal is supported with enough valid seconds, and plots every row", () => {
  const rows = good(5);
  const sup = R.scatterSupport(rows);
  for (const sg of R.SCATTER_SIGNALS) assert.equal(sup[sg].ok, true, sg);
  const d = R.scatterData(rows, "latency");
  assert.equal(d.points.length, 5);
  assert.equal(d.excluded, 0);
  assert.equal(d.points[0].x, 200); // IOPS = 100 + 100
  assert.equal(d.points[0].i, 0);
});

test("idle seconds have no latency: excluded and counted, not plotted as zero", () => {
  const rows = [...good(3), sec({ r_iops: 0, w_iops: 0 }), sec({ r_iops: 0, w_iops: 0 })];
  const d = R.scatterData(rows, "latency");
  assert.equal(d.points.length, 3);
  assert.equal(d.excluded, 2);
  // Busy time does not need I/O: an idle second is a real 0 IOPS reading, so those seconds stay in the busy plot.
  const b = R.scatterData(rows, "busy");
  assert.equal(b.points.length, 5);
  assert.equal(b.excluded, 0);
});

test("NaN, negative and out-of-range samples are excluded", () => {
  const rows = [...good(3), sec({ busy: 250 }), sec({ busy: NaN }), sec({ qd_avg: -1 }), sec({ r_iops: NaN })];
  // Vertical busy (x = IOPS): excluded are busy 250, busy NaN and the NaN IOPS row. The qd_avg -1 row is fine here.
  assert.equal(R.scatterData(rows, "busy").points.length, 4);
  assert.equal(R.scatterData(rows, "busy").excluded, 3);
  // Vertical queue depth (x = IOPS): excluded are qd_avg -1 and the NaN IOPS row. Bad busy values do not matter here.
  assert.equal(R.scatterData(rows, "queue").points.length, 5);
  assert.equal(R.scatterData(rows, "queue").excluded, 2);
  // Vertical IOPS (x = queue depth): excluded are the same two rows, qd_avg -1 as x and the NaN IOPS as y.
  assert.equal(R.scatterData(rows, "iops").points.length, 5);
  assert.equal(R.scatterData(rows, "iops").excluded, 2);
});

test("a signal with fewer than the minimum valid seconds is disabled, with a reason", () => {
  const rows = [sec(), sec({ busy: NaN }), sec({ busy: NaN })];
  const sup = R.scatterSupport(rows);
  assert.equal(sup.busy.ok, false);
  assert.equal(sup.busy.valid, 1);
  assert.match(sup.busy.why, /Busy time/);
  assert.equal(sup.latency.ok, true);
  const none = R.scatterSupport([]);
  for (const sg of R.SCATTER_SIGNALS) assert.equal(none[sg].ok, false);
});

test("resolve: keeps a supported pick, resets an unsupported one with a notice", () => {
  const rows = [sec(), sec({ busy: NaN }), sec({ busy: NaN })];
  const sup = R.scatterSupport(rows);
  const keep = R.resolveScatterSignal("latency", sup);
  assert.equal(keep.signal, "latency");
  assert.equal(keep.notice, undefined);
  const reset = R.resolveScatterSignal("busy", sup);
  assert.equal(reset.signal, "latency"); // first fallback
  assert.match(reset.notice, /Busy time is not available/);
  assert.match(reset.notice, /showing Latency/);
});

test("resolve: when nothing is supported the signal is null and a notice says why", () => {
  const r = R.resolveScatterSignal("queue", R.scatterSupport([]));
  assert.equal(r.signal, null);
  assert.match(r.notice, /Not enough valid seconds/);
});

test("resolve: falls back past an unsupported first fallback", () => {
  // Every row idle: latency unavailable, busy/queue/iops fine.
  const rows = Array.from({ length: 4 }, () => sec({ r_iops: 0, w_iops: 0 }));
  const sup = R.scatterSupport(rows);
  assert.equal(sup.latency.ok, false);
  assert.equal(R.resolveScatterSignal("latency", sup).signal, "iops");
});

test("the drive view's scatter pairs never repeat a pair with its axes swapped, and fill an even grid", () => {
  const keys = R.SCATTER_PAIRS.map((p) => [p.y, p.x].sort().join("|"));
  assert.equal(new Set(keys).size, keys.length);
  assert.ok(R.SCATTER_PAIRS.every((p) => p.x !== p.y));
  assert.ok(R.SCATTER_PAIRS.some((p) => p.y === "latency" && p.x === "queue"), "latency vs queue depth (the queueing knee) is drawn");
});

test("scatterPair uses only seconds where both readings are valid", () => {
  const d = R.scatterPair([...good(3), sec({ qd_avg: Number.NaN })], "latency", "queue");
  assert.equal(d.points.length, 3);
  assert.equal(d.excluded, 1);
});
