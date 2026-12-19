// Device-free checks of the meter input builders in src/readings.ts (physical, aggregate, virtual, Linux).
//   node --test scripts/checks/readings-inputs.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";

const R = await import(new URL("../../src/readings.ts", import.meta.url).href);

const sec = (o = {}) => ({ t: 0, r_iops: 100, w_iops: 100, r_bps: 1000, w_bps: 3000, qd_avg: 2, qd_peak: 4, r_p50: 0, r_p99: 0, w_p50: 0, w_p99: 0, r_avg: 100, w_avg: 300, size_avg: 0, seq_pct: 0, busy: 50, ...o });
const disk = (o = {}) => ({ n: 0, now: sec(), hist: [sec({ r_bps: 2000 }), sec()], busy: 50, health: { temp_c: 40, used_pct: 5, spare_pct: 95, read_bytes: 0, written_bytes: 0, power_on_hours: 0 }, ...o });

test("physical input: every declared signal has a reading; split and scale come from the disk", () => {
  const i = R.physicalInput(disk());
  for (const sg of R.signalsFor("physical")) assert.ok(i.readings[sg], sg);
  assert.equal(i.readings.temp.value, 40);
  assert.equal(i.readings.busy.value, 50);
  assert.deepEqual(i.split.throughput, [1000, 3000]);
  assert.equal(i.scale.throughput, 5000); // the busiest second in the history (2000 + 3000)
});

test("physical input: a drive with no health data shows unavailable temperature, wear and spare", () => {
  const i = R.physicalInput(disk({ health: null }));
  for (const sg of ["temp", "wear", "spare"]) assert.equal(i.readings[sg].state, "unavailable");
  const zeros = R.physicalInput(disk({ health: { temp_c: 0, used_pct: 0, spare_pct: 0 } }));
  for (const sg of ["temp", "wear", "spare"]) assert.equal(zeros.readings[sg].state, "unavailable");
});

test("physical input: an idle second has unavailable latency, not zero; NaN samples are invalid and do not poison the scale", () => {
  const idle = R.physicalInput(disk({ now: sec({ r_iops: 0, w_iops: 0, r_bps: 0, w_bps: 0 }) }));
  assert.equal(idle.readings.latency.state, "unavailable");
  assert.equal(idle.readings.iops.value, 0);
  const bad = R.physicalInput(disk({ now: sec({ r_bps: NaN }), hist: [sec({ r_bps: NaN })] }));
  assert.equal(bad.readings.throughput.state, "invalid");
  assert.ok(Number.isFinite(bad.scale.throughput) && bad.scale.throughput >= 1);
  assert.deepEqual(bad.split.throughput, [0, 3000]);
});

test("aggregate input: sums, worst member, and partial coverage", () => {
  const a = disk({ now: sec({ r_iops: 100, w_iops: 0, r_bps: 1000, w_bps: 0 }), health: { temp_c: 40, used_pct: 5, spare_pct: 95 } });
  const b = disk({ now: sec({ r_iops: 50, w_iops: 50, r_bps: 500, w_bps: 500 }), health: null });
  const i = R.aggregateInput([a, b]);
  assert.equal(i.readings.iops.value, 200);
  assert.equal(i.readings.throughput.value, 2000);
  assert.equal(i.readings.temp.value, 40);
  assert.equal(i.readings.temp.used, 1);
  assert.equal(i.readings.temp.total, 2);
  assert.match(i.readings.temp.reason, /1 of 2/);
  assert.deepEqual(i.split.throughput, [1500, 500]);
});

test("aggregate input: an invalid member is left out of the sum and out of the split", () => {
  const good = disk({ now: sec({ r_bps: 1000, w_bps: 1000 }) });
  const bad = disk({ now: sec({ r_bps: NaN, w_bps: 1000 }) });
  const i = R.aggregateInput([good, bad]);
  assert.equal(i.readings.throughput.value, 2000);
  assert.deepEqual(i.split.throughput, [1000, 1000]);
});

test("aggregate input: no drives means every meter is unavailable", () => {
  const i = R.aggregateInput([]);
  for (const sg of R.signalsFor("aggregate")) assert.equal(i.readings[sg].state, "unavailable", sg);
});

test("volume input (virtual drive): throughput only, from the volume's read and write rate", () => {
  const i = R.volumeInput({ now: { r: 300, w: 100 }, hist: { r: [100, 500], w: [0, 100] } });
  assert.equal(i.readings.throughput.value, 400);
  assert.deepEqual(i.split.throughput, [300, 100]);
  assert.equal(i.scale.throughput, 600);
  assert.deepEqual(Object.keys(i.readings), ["throughput"]);
  assert.equal(R.volumeInput({ now: { r: NaN, w: 1 }, hist: { r: [], w: [] } }).readings.throughput.state, "invalid");
  assert.equal(R.volumeInput({ now: { r: 0, w: 0 }, hist: { r: [], w: [] } }).readings.throughput.value, 0);
});

test("linux input: rates, in-flight queue, and unavailable when there is no usable previous sample", () => {
  const i = R.linuxInput({ reads: 10, writes: 5, readBytes: 4096, writeBytes: 2048 }, 3);
  assert.equal(i.readings.throughput.value, 6144);
  assert.equal(i.readings.iops.value, 15);
  assert.equal(i.readings.queue.value, 3);
  assert.deepEqual(i.split.iops, [10, 5]);
  const first = R.linuxInput(null, 0);
  assert.equal(first.readings.throughput.state, "unavailable");
  assert.equal(first.readings.iops.state, "unavailable");
  assert.equal(first.readings.queue.value, 0); // a real zero in flight is a reading
  assert.equal(first.split, undefined);
  assert.equal(R.linuxInput(null, NaN).readings.queue.state, "invalid");
  assert.equal(R.linuxInput(null, -1).readings.queue.state, "invalid");
});

test("capability map: what each view declares matches what its input supplies", () => {
  const supplied = {
    physical: Object.keys(R.physicalInput(disk()).readings),
    aggregate: Object.keys(R.aggregateInput([disk()]).readings),
    virtual: Object.keys(R.volumeInput({ now: { r: 1, w: 1 }, hist: { r: [], w: [] } }).readings),
    linux: Object.keys(R.linuxInput(null, 0).readings),
  };
  for (const kind of Object.keys(supplied)) {
    assert.deepEqual([...supplied[kind]].sort(), [...R.signalsFor(kind)].sort(), kind);
  }
});
