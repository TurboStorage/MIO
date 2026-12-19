// Device-free checks of src/readings.ts (meter readings, validation, capability map, aggregate rules).
//   node --test scripts/checks/readings.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";

const R = await import(new URL("../../src/readings.ts", import.meta.url).href);

test("missing readings are unavailable, never zero", () => {
  for (const raw of [null, undefined]) {
    const r = R.reading("busy", raw);
    assert.equal(r.state, "unavailable");
    assert.equal(r.value, null);
  }
});

test("NaN, Infinity, negative and out-of-range readings are invalid", () => {
  for (const raw of [NaN, Infinity, -Infinity]) assert.equal(R.reading("iops", raw).state, "invalid");
  assert.equal(R.reading("throughput", -1).state, "invalid");
  assert.equal(R.reading("busy", 100.5).state, "invalid");
  assert.equal(R.reading("temp", 151).state, "invalid");
  assert.equal(R.reading("temp", -51).state, "invalid");
  assert.equal(R.reading("busy", 100).state, "ok");
  assert.equal(R.reading("busy", 0).state, "ok");
  assert.equal(R.reading("busy", 0).value, 0);
  assert.equal(R.reading("busy", 150).value, null);
});

test("readings older than the limit are stale and keep their value", () => {
  const r = R.reading("busy", 40, { ageMs: 5000, staleAfterMs: 3000 });
  assert.equal(r.state, "stale");
  assert.equal(r.value, 40);
  assert.equal(R.reading("busy", 40, { ageMs: 1000, staleAfterMs: 3000 }).state, "ok");
  assert.equal(R.reading("busy", 40, { ageMs: 5000 }).state, "ok"); // no limit given
});

test("backend zero means unknown for temperature, wear and spare", () => {
  const unknown = { temp_c: 0, used_pct: 0, spare_pct: 0 };
  assert.equal(R.tempReading(unknown).state, "unavailable");
  assert.equal(R.wearReading(unknown).state, "unavailable");
  assert.equal(R.spareReading(unknown).state, "unavailable");
  assert.equal(R.tempReading(null).state, "unavailable");
  // A new drive: 0% used with a real spare is a true zero.
  const fresh = { temp_c: 38, used_pct: 0, spare_pct: 100 };
  assert.equal(R.wearReading(fresh).state, "ok");
  assert.equal(R.wearReading(fresh).value, 0);
  assert.equal(R.spareReading(fresh).value, 100);
  // Spare exhausted at full wear is a true zero.
  assert.equal(R.spareReading({ temp_c: 50, used_pct: 100, spare_pct: 0 }).state, "ok");
  // WMI fallback: wear known, spare unknown.
  assert.equal(R.spareReading({ temp_c: 40, used_pct: 12, spare_pct: 0 }).state, "unavailable");
});

const sec = (o = {}) => ({ r_iops: 100, w_iops: 100, r_bps: 1000, w_bps: 3000, qd_avg: 2, r_avg: 100, w_avg: 300, busy: 50, ...o });

test("activity readings from one second of samples", () => {
  assert.equal(R.throughputReading(sec()).value, 4000);
  assert.equal(R.iopsReading(sec()).value, 200);
  assert.equal(R.latencyReading(sec()).value, 200); // (100*100 + 300*100) / 200
  assert.equal(R.busyReading(sec()).value, 50);
  assert.equal(R.queueReading(sec()).value, 2);
  assert.equal(R.busyReading(null).state, "unavailable");
});

test("latency with no I/O is unavailable, not zero; non-finite is invalid", () => {
  assert.equal(R.latencyReading(sec({ r_iops: 0, w_iops: 0 })).state, "unavailable");
  assert.equal(R.latencyReading(sec({ r_avg: NaN })).state, "invalid");
  assert.equal(R.iopsReading(sec({ r_iops: NaN })).state, "invalid");
  assert.equal(R.throughputReading(sec({ w_bps: Infinity })).state, "invalid");
});

test("latency weights reads and writes by their IOPS", () => {
  assert.equal(R.latencyReading(sec({ r_iops: 300, w_iops: 100, r_avg: 100, w_avg: 500 })).value, 200);
  assert.equal(R.latencyReading(sec({ r_iops: 100, w_iops: 0, r_avg: 80, w_avg: 0 })).value, 80);
  assert.equal(R.latencyReading(sec({ r_iops: 0, w_iops: 100, r_avg: NaN, w_avg: 500 })).value, 500, "an unused direction's latency is irrelevant");
  assert.equal(R.latencyReading(sec({ r_iops: -1, w_iops: 2 })).state, "invalid", "negative I/O counts are corrupt");
});

test("counter delta: rollback is invalid, not zero", () => {
  assert.equal(R.counterDelta("errors", 5, 8).value, 3);
  assert.equal(R.counterDelta("errors", 5, 5).value, 0);
  assert.equal(R.counterDelta("errors", 8, 5).state, "invalid");
  assert.equal(R.counterDelta("errors", null, 5).state, "unavailable");
  assert.equal(R.counterDelta("errors", 5, NaN).state, "invalid");
});

test("capability map: virtual drives never declare health signals; errors are not declared yet", () => {
  for (const kind of ["virtual", "linux"]) {
    const l = R.meterLayout(kind);
    assert.deepEqual(l.health, []);
    assert.ok(l.activity.length > 0);
  }
  const p = R.meterLayout("physical");
  assert.deepEqual(p.health, ["temp", "wear", "spare"]);
  assert.deepEqual(p.activity, ["busy", "throughput", "iops", "latency", "queue"]);
  for (const kind of ["physical", "aggregate", "virtual", "linux"]) assert.equal(R.supports(kind, "errors"), false);
  // signalsFor returns a copy.
  R.signalsFor("physical").push("errors");
  assert.equal(R.supports("physical", "errors"), false);
});

test("aggregate rules: sum, max, mean, and partial coverage", () => {
  const ok = (v) => R.reading("iops", v);
  const a = R.aggregate("iops", [ok(100), ok(250)]);
  assert.equal(a.value, 350);
  assert.equal(a.reason, undefined);
  assert.equal(R.aggregate("temp", [R.reading("temp", 40), R.reading("temp", 55)]).value, 55);
  assert.equal(R.aggregate("busy", [R.reading("busy", 20), R.reading("busy", 60)]).value, 40);
  assert.equal(R.aggregate("spare", [R.reading("spare", 90), R.reading("spare", 40)]).value, 40);
  assert.equal(R.aggregate("iops", [R.reading("iops", Number.MAX_SAFE_INTEGER), R.reading("iops", Number.MAX_SAFE_INTEGER)]).state, "invalid", "an overflowing combined rate is not reported as valid");
  const partial = R.aggregate("temp", [R.reading("temp", 40), R.unavailable("temp")]);
  assert.equal(partial.value, 40);
  assert.equal(partial.used, 1);
  assert.equal(partial.total, 2);
  assert.match(partial.reason, /1 of 2/);
});

test("aggregate with no usable member is unavailable, or invalid when a member was invalid", () => {
  assert.equal(R.aggregate("temp", [R.unavailable("temp"), R.unavailable("temp")]).state, "unavailable");
  assert.equal(R.aggregate("temp", [R.unavailable("temp"), R.reading("temp", NaN)]).state, "invalid");
  assert.equal(R.aggregate("temp", []).state, "unavailable");
  // Invalid and stale members never contribute a value.
  const mixed = R.aggregate("iops", [R.reading("iops", 100), R.reading("iops", NaN), R.reading("iops", 50, { ageMs: 9, staleAfterMs: 1 })]);
  assert.equal(mixed.value, 100);
  assert.equal(mixed.used, 1);
  assert.equal(mixed.total, 3);
});

test("readingText exposes unavailable and invalid states to screen readers", () => {
  assert.equal(R.readingText(R.reading("temp", 41), "Temperature"), "Temperature: 41 °C");
  assert.match(R.readingText(R.unavailable("temp"), "Temperature"), /unavailable/);
  assert.match(R.readingText(R.reading("busy", 250), "Busy time"), /invalid/);
  assert.match(R.readingText(R.reading("busy", 5, { ageMs: 9, staleAfterMs: 1 }), "Busy time"), /stale/);
});
