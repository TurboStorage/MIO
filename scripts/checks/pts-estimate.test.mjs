import assert from "node:assert/strict";
import test from "node:test";
import { ptsEstimate, ptsFloorSecs, measuredRates, NO_PTS_RATES, PTS_CELLS, PTS_NEEDS_RATE, PTS_NEEDS_CAPACITY } from "../../src/ptsEstimate.ts";
import { PTS_BENCHMARKS, PTS_PROFILES, ptsRoundRows } from "../../src/benchmarks/pts-standard.ts";

const GIB = 1024 ** 3;
const C = 1e12; // user capacity, bytes
const close = (actual, expected, msg) => assert.ok(Math.abs(actual - expected) < 1e-6 * Math.max(1, Math.abs(expected)), `${msg}: ${actual} != ${expected}`);
const rates = { seqBps: 1e9, rand4kIops: 1000, seqSource: "run A", randSource: "run A" };

test("cell counts match the matrices the engine builds", () => {
  for (const test of Object.keys(PTS_CELLS)) {
    assert.equal(PTS_CELLS[test], ptsRoundRows({ test }).length, `${test} cells`);
  }
});

test("DIRTH is not estimated, with or without a measured rate, and its floor is the CBW schedule", () => {
  const dirth = { test: "dirth", class: "enterprise" };
  for (const r of [rates, NO_PTS_RATES]) {
    const est = ptsEstimate(dirth, C, r);
    assert.equal(est.ok, false);
    assert.match(est.reason, /^not estimated: /, "the refusal says not estimated, as CBW does");
  }
  assert.equal(ptsEstimate(dirth, null, NO_PTS_RATES).ok, false, "no capacity is refused too");
  // 7 260 s pre-conditioning to Round 5, five rounds of (300 s pre-write + 49 x 60 s), three points of (3 600 s + 600 s).
  assert.equal(ptsFloorSecs(dirth), 7260 + 5 * (300 + 49 * 60) + 3 * (3600 + 600));
  assert.equal(PTS_CELLS.dirth, 49, "the 49-cell sweep");
  assert.equal(ptsRoundRows(dirth).length, 49);
});

test("DIRTH's display cells follow the sweep order at the access pattern (default RND 8 KiB RW65)", () => {
  const rows = ptsRoundRows({ test: "dirth" });
  assert.deepEqual(rows.slice(0, 3).map((r) => [r.threads, r.qd]), [[32, 32], [32, 16], [16, 32]], "decreasing TOIO, higher TC first");
  assert.deepEqual(rows.slice(-1).map((r) => [r.threads, r.qd]), [[1, 1]], "the last cell is TC1 QD1");
  assert.ok(rows.every((r) => r.bs === 8 * 1024 && r.read === 65 && r.secs === 60), "one access pattern, one minute a cell");
  const custom = ptsRoundRows({ test: "dirth", access_bs: 4096, access_read_pct: 100 });
  assert.ok(custom.every((r) => r.bs === 4096 && r.read === 100), "the access pattern is the plan's choice");
  assert.deepEqual(ptsRoundRows({ test: "composite_block_size" }).slice(0, 3).map((r) => [r.threads, r.qd]), [[32, 32], [32, 16], [16, 32]], "the CBW sweep is the same order");
});

test("IOPS: WIPC is 2x capacity at the measured rate; rounds run 5 to 25 of 56 one-minute cells", () => {
  const est = ptsEstimate({ test: "iops", class: "enterprise" }, C, rates);
  assert.equal(est.ok, true);
  close(est.wipcBytes, 2e12, "WIPC bytes");
  // Hours: (2000 s WIPC + rounds x 3360 s) / 3600.
  close(est.hours.min, (2000 + 5 * 3360) / 3600, "hours at 5 rounds");
  close(est.hours.max, (2000 + 25 * 3360) / 3600, "hours at 25 rounds");
  // Bytes: minimum counts WIPC only; maximum adds 25 rounds at the faster measured rate (an estimate, not a hard bound).
  close(est.bytes.min, 2e12, "bytes minimum is WIPC");
  close(est.bytes.max, 2e12 + 25 * 3360 * 1e9, "bytes maximum");
  assert.ok(est.basis.some((line) => line.includes("purge time not included")));
});

test("IOPS maximum uses the faster of the sequential and 4 KiB random rates per cell", () => {
  // 50,000 IOPS at 4 KiB is 204.8 MB/s, faster than the 100 MB/s sequential rate: the sequential rate alone understated it.
  const fast4k = { seqBps: 1e8, rand4kIops: 50000, seqSource: "run A", randSource: "run A" };
  const est = ptsEstimate({ test: "iops", class: "enterprise" }, C, fast4k);
  assert.equal(est.ok, true);
  close(est.bytes.max, 2e12 + 25 * 3360 * 50000 * 4096, "bytes maximum at the 4 KiB rate");
  // And when the sequential rate is the faster one, it still sets the maximum.
  const seqFast = ptsEstimate({ test: "iops", class: "enterprise" }, C, { ...rates, seqBps: 1e9 });
  close(seqFast.bytes.max, 2e12 + 25 * 3360 * 1e9, "bytes maximum at the sequential rate");
});

test("IOPS needs the 4 KiB random rate as well, since its cells are random", () => {
  const noRand = ptsEstimate({ test: "iops", class: "enterprise" }, C, { ...rates, rand4kIops: null });
  assert.deepEqual(noRand, { ok: false, reason: PTS_NEEDS_RATE });
});

test("Client keeps WIPC at 2x user capacity (the 75% ActiveRange does not shrink it)", () => {
  const est = ptsEstimate({ test: "iops", class: "client" }, C, rates);
  close(est.wipcBytes, 2e12, "client WIPC");
});

test("throughput: two cells per round at the sequential rate", () => {
  const est = ptsEstimate({ test: "throughput_1024k", class: "enterprise" }, C, rates);
  close(est.hours.min, (2000 + 5 * 120) / 3600, "throughput hours at 5 rounds");
  close(est.hours.max, (2000 + 25 * 120) / 3600, "throughput hours at 25 rounds");
});

test("latency: nine cells, plus the 20-minute 4 KiB write step (time and bytes)", () => {
  const est = ptsEstimate({ test: "latency", class: "enterprise" }, C, rates);
  const conf = 1200 * 1000 * 4096;
  close(est.hours.min, (2000 + 5 * 540 + 1200) / 3600, "latency hours at 5 rounds");
  close(est.hours.max, (2000 + 25 * 540 + 1200) / 3600, "latency hours at 25 rounds");
  close(est.bytes.min, 2e12 + conf, "latency bytes minimum");
  close(est.bytes.max, 2e12 + 25 * 540 * 1e9 + conf, "latency bytes maximum");
});

test("a WSAT time bound the user sets replaces the 6 hour standard value; the standard value is only the default", () => {
  // Same drive as above at 10 IOPS: the 6 hour standard cap is the latest stop by default.
  const dflt = ptsEstimate({ test: "wsat", class: "enterprise" }, C, { ...rates, rand4kIops: 10 });
  close(dflt.hours.max, (21600 + 1200) / 3600, "default latest stop is the 6 hour standard");
  // The user sets 30 hours: the latest stop moves to 30 hours, and no value is refused.
  const longer = ptsEstimate({ test: "wsat", class: "enterprise", wsat_max_hours: 30 }, C, { ...rates, rand4kIops: 10 });
  close(longer.hours.max, (30 * 3600 + 1200) / 3600, "the user's 30 hour bound is the latest stop");
  // A 1 hour bound shortens it.
  const shorter = ptsEstimate({ test: "wsat", class: "enterprise", wsat_max_hours: 1 }, C, { ...rates, rand4kIops: 10 });
  close(shorter.hours.max, (3600 + 1200) / 3600, "the user's 1 hour bound is the latest stop");
});

test("write saturation: steady state (125 minutes at the earliest), else 4x user capacity or 6 hours; the 20-minute step follows", () => {
  // 4x a 1 TB drive at 100,000 IOPS of 4 KiB is about 9,766 s: later than the 7,500 s steady state, under the 6 hour cap.
  const under = ptsEstimate({ test: "wsat", class: "enterprise" }, C, { ...rates, rand4kIops: 100000 });
  const capSecs = (4 * C) / (100000 * 4096);
  close(under.hours.min, (125 * 60 + 1200) / 3600, "WSAT earliest stop is steady state at minute 125");
  close(under.hours.max, (capSecs + 1200) / 3600, "WSAT latest stop is 4x capacity");
  close(under.bytes.min, 125 * 60 * 100000 * 4096 + 1200 * 100000 * 4096, "WSAT bytes at steady state");

  // At 10 IOPS, 4x capacity is far beyond the 6 hour cap: steady state can still stop the run at 125 minutes, and the cap is the latest stop.
  const capped = ptsEstimate({ test: "wsat", class: "enterprise" }, C, { ...rates, rand4kIops: 10 });
  close(capped.hours.min, (125 * 60 + 1200) / 3600, "WSAT earliest stop is still steady state");
  close(capped.hours.max, (21600 + 1200) / 3600, "WSAT latest stop is the 6 hour cap");
  close(capped.bytes.max, 21600 * 10 * 4096 + 1200 * 10 * 4096, "WSAT bytes at the 6 hour cap");
});

test("write saturation needs only the 4 KiB rate, not the sequential rate", () => {
  const est = ptsEstimate({ test: "wsat", class: "enterprise" }, C, { ...NO_PTS_RATES, rand4kIops: 1000 });
  assert.equal(est.ok, true);
});

test("a missing rate or capacity is refused with the needed-input text, never invented", () => {
  const noRate = ptsEstimate({ test: "iops", class: "enterprise" }, C, NO_PTS_RATES);
  assert.deepEqual(noRate, { ok: false, reason: PTS_NEEDS_RATE });
  assert.equal(PTS_NEEDS_RATE, "needs a rate: run the speed check first");
  const noRand = ptsEstimate({ test: "latency", class: "enterprise" }, C, { ...rates, rand4kIops: null });
  assert.deepEqual(noRand, { ok: false, reason: PTS_NEEDS_RATE });
  const noWsatRate = ptsEstimate({ test: "wsat", class: "enterprise" }, C, { ...NO_PTS_RATES, seqBps: 1e9 });
  assert.deepEqual(noWsatRate, { ok: false, reason: PTS_NEEDS_RATE });
  assert.deepEqual(ptsEstimate({ test: "iops", class: "enterprise" }, null, rates), { ok: false, reason: PTS_NEEDS_CAPACITY });
  assert.deepEqual(ptsEstimate({ test: "iops", class: "enterprise" }, 0, rates), { ok: false, reason: PTS_NEEDS_CAPACITY });
});

test("a small range sets the span: WIPC is 2x that range and the result says it is not a PTS result", () => {
  const est = ptsEstimate({ test: "latency", class: "enterprise", active_range_gib: 64 }, C, rates);
  close(est.wipcBytes, 2 * 64 * GIB, "small-range WIPC");
  assert.ok(est.basis.some((line) => line.includes("not a PTS result")));
});

test("a changed cell length changes the round time and the latency step is one cell", () => {
  const est = ptsEstimate({ test: "iops", class: "enterprise", cell_secs: 30 }, C, rates);
  close(est.hours.min, (2000 + 5 * 56 * 30) / 3600, "30 s cells");
  const lat = ptsEstimate({ test: "latency", class: "enterprise", cell_secs: 30 }, C, rates);
  close(lat.bytes.min, 2e12 + 30 * 1000 * 4096, "one 30 s cell for the latency step");
});

test("ptsFloorSecs is the lower bound without rates: five rounds of cells plus the step", () => {
  assert.equal(ptsFloorSecs({ test: "iops" }), 5 * 56 * 60);
  assert.equal(ptsFloorSecs({ test: "throughput_128k" }), 5 * 2 * 60);
  assert.equal(ptsFloorSecs({ test: "latency" }), 5 * 9 * 60 + 1200);
  assert.equal(ptsFloorSecs({ test: "wsat" }), 125 * 60 + 1200);
  assert.equal(ptsFloorSecs({ test: "iops", cell_secs: 30 }), 5 * 56 * 30);
});

test("measured rates come from the newest saved run on the same target, never fixtures or other drives", () => {
  const runs = [
    { id: 1, when: 1000, label: "old", drive: "G:", fixture_only: false, results: [{ seq: true, read_pct: 0, bs: 131072, mbps: 5e8, iops: 10 }] },
    { id: 2, when: 2000, label: "new", drive: "G:", fixture_only: false, results: [{ seq: true, read_pct: 0, bs: 1048576, mbps: 9e8, iops: 100 }, { seq: false, read_pct: 0, bs: 4096, mbps: 4e6, iops: 15000 }] },
    { id: 3, when: 3000, label: "fixture", drive: "G:", fixture_only: true, results: [{ seq: true, read_pct: 0, bs: 1048576, mbps: 1e12, iops: 1 }] },
    { id: 4, when: 2500, label: "other", drive: "C:", fixture_only: false, results: [{ seq: true, read_pct: 0, bs: 1048576, mbps: 2e9, iops: 1 }] },
  ];
  const g = measuredRates(runs, (drive) => drive === "G:");
  assert.equal(g.seqBps, 9e8);
  assert.match(g.seqSource, /^new, /);
  assert.equal(g.rand4kIops, 15000);
  const c = measuredRates(runs, (drive) => drive === "C:");
  assert.equal(c.seqBps, 2e9);
  assert.equal(c.rand4kIops, null);
  assert.equal(measuredRates([], () => true).seqBps, null);
});

test("preset names: the official test name and the standard, Enterprise or Client; the ids are unchanged", () => {
  const names = PTS_PROFILES.map((p) => p.name).sort();
  assert.deepEqual(names, [
    "Composite Block Size Workload Test: SNIA PTS 2.0.2 (Client)",
    "Composite Block Size Workload Test: SNIA PTS 2.0.2 (Enterprise)",
    "Cross Stimulus Recovery Test: SNIA PTS 2.0.2 (Client)",
    "Cross Stimulus Recovery Test: SNIA PTS 2.0.2 (Enterprise)",
    "Demand Intensity / Response Time Histogram (DIRTH) Test: SNIA PTS 2.0.2 (Client)",
    "Demand Intensity / Response Time Histogram (DIRTH) Test: SNIA PTS 2.0.2 (Enterprise)",
    "Host Idle Recovery Test: SNIA PTS 2.0.2 (Client)",
    "Host Idle Recovery Test: SNIA PTS 2.0.2 (Enterprise)",
    "IOPS Test: SNIA PTS 2.0.2 (Client)",
    "IOPS Test: SNIA PTS 2.0.2 (Enterprise)",
    "Latency Test: SNIA PTS 2.0.2 (Client)",
    "Latency Test: SNIA PTS 2.0.2 (Enterprise)",
    "Throughput Test 1024 KiB: SNIA PTS 2.0.2 (Client)",
    "Throughput Test 1024 KiB: SNIA PTS 2.0.2 (Enterprise)",
    "Throughput Test 128 KiB: SNIA PTS 2.0.2 (Client)",
    "Throughput Test 128 KiB: SNIA PTS 2.0.2 (Enterprise)",
    "Write Saturation Test: SNIA PTS 2.0.2 (Client)",
    "Write Saturation Test: SNIA PTS 2.0.2 (Enterprise)",
  ]);
  assert.deepEqual(PTS_BENCHMARKS.map((b) => b.id).sort(), [
    "pts-calibrated-blend-workload", "pts-calibrated-blend-workload-client", "pts-cross-stimulus-recovery", "pts-cross-stimulus-recovery-client", "pts-demand-intensity", "pts-demand-intensity-client",
    "pts-host-idle-recovery", "pts-host-idle-recovery-client",
    "pts-iops", "pts-iops-client", "pts-latency", "pts-latency-client", "pts-throughput-1024k", "pts-throughput-1024k-client",
    "pts-throughput-128k", "pts-throughput-128k-client", "pts-write-saturation", "pts-write-saturation-client",
  ]);
});

test("departures are listed as 'Departs from PTS 2.0.2', and no WIPC time cap is listed (the standard has none)", () => {
  const iops = PTS_BENCHMARKS.find((b) => b.id === "pts-iops");
  assert.ok(!iops.caveats.some((line) => line.includes("correlation coefficient")), "the correlation coefficient is now computed");
  assert.ok(iops.caveats.includes("Departs from PTS 2.0.2: 7.3.6.3: no 3D IOPS plot."));
  assert.ok(!iops.caveats.some((line) => line.includes("safety stop")), "the WIPC runs with no time cap, so no safety-stop caveat");
  const wsat = PTS_BENCHMARKS.find((b) => b.id === "pts-write-saturation");
  assert.ok(wsat.caveats.includes("Departs from PTS 2.0.2: 10.3.3: no IOPS v TGBW and no IOPS v drive-writes plots."));
  assert.ok(!wsat.caveats.some((line) => line.includes("safety stop")), "WSAT has no WIPC");
  assert.ok(iops.summary.includes("clause 7"));
});
