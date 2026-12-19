// Checks for the row detail views (src/charts/rowDetail.ts) on REAL saved results:
//   sample-win-pt2-result.json                  Windows fixture Windows pass-through, 1 / 4 / 32 workers
//   compare/sample-old-20261123-203639    Windows fixture 8 rows, warm-up + 2 measured passes, pinned workers
//   compare/sample-linux-ver-result.json    Linux fixture Linux, verify on (write then read)
//   tel-result.json                    Linux fixture Linux, telemetry, phases, thermal_start/end, hist64
// Fields absent from those runs (sweep, trim, trim_mix, size_mix, replay, failed_requests, submit_*) are checked on a copy
// of a real row with the field added, and on the real rows for "not recorded".
// Run: node --test scripts/checks/charts-row-detail.test.mjs
import "./tsResolve.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const D = await import("../../src/charts/rowDetail.ts");
const V = await import("../../src/benchValidity.ts");
const load = (f) => JSON.parse(readFileSync(new URL(`./fixtures/${f}`, import.meta.url), "utf8"));
const pt = load("sample-win-pt2-result.json").results;
const g8 = load("compare/sample-old-04.json").results;
const ver = load("compare/sample-linux-ver-result.json").results;
const tel = load("tel-result.json").results;
const NR = D.NR;
const byLabel = (fs, l) => fs.find((f) => f.label === l);
const clone = (x) => JSON.parse(JSON.stringify(x));

test("fixtures are the runs we think", () => {
  assert.deepEqual(pt.map((r) => r.workers.length), [1, 4, 32]);
  assert.equal(g8.length, 8);
  assert.ok(g8.every((r) => r.pass_detail.length === 3 && r.pass_detail[0].warmup));
  assert.ok(ver[0].verify && ver[0].verify.mode === "on_read");
});

test("latency detail percentiles are hidden when their own sample count is insufficient", () => {
  const low = D.flatLadder({ ops: 999, p50_us: 4, p95_us: 6, p99_us: 8, p999_us: 9 });
  assert.equal(byLabel(low, "p50").value, D.fmtUs(4));
  assert.equal(byLabel(low, "p95").value, D.fmtUs(6));
  assert.equal(byLabel(low, "p99").value, "n/a (too few I/Os)");
  assert.equal(byLabel(low, "p99").warn, true);

  const enough = D.flatLadder({ ops: 1000, p99_us: 8 });
  assert.equal(byLabel(enough, "p99").value, D.fmtUs(8));

  const unknown = D.flatLadder({ p99_us: 8 });
  assert.equal(byLabel(unknown, "p99").value, "n/a (I/O count unavailable)");

  const split = D.latLadder({ ops: 100, avg_us: 5, p50_us: 4, p95_us: 6, p99_us: 8 }, "not saved");
  assert.equal(byLabel(split, "p50").value, D.fmtUs(4));
  assert.equal(byLabel(split, "p95").value, "n/a (too few I/Os)");
  assert.equal(byLabel(split, "p99").value, "n/a (too few I/Os)");
});

// ---------------------------------------------------------------- per worker
test("workers (Windows fixture pt2): one line per worker with every WorkerInfo column; absent fields read not recorded", () => {
  const t = D.buildWorkers(pt);
  assert.deepEqual(t.map((x) => x.workers.length), [1, 4, 32]);
  for (const [i, row] of t.entries())
    row.workers.forEach((w, k) => {
      assert.equal(w.fields.length, D.WORKER_COLUMNS.length);
      assert.deepEqual(w.fields.map((f) => f.label), D.WORKER_COLUMNS);
      assert.ok(D.allFields(w.fields));
      const src = pt[i].workers[k];
      assert.equal(w.ops, src.ops);
      assert.equal(w.migrations, src.migrations);
      assert.equal(w.qd, src.qd);
      // not pinned, no numa / perf class / cycles in these runs: never shown as 0
      assert.equal(byLabel(w.fields, "pinned").value, "not pinned");
      assert.ok(byLabel(w.fields, "NUMA node").missing);
      assert.equal(byLabel(w.fields, "cycles").value, "off");
      if (src.flushes == null) assert.ok(byLabel(w.fields, "flushes").value.startsWith(NR));
    });
});

test("workers: the three split tables together hold every worker column, each once", () => {
  assert.deepEqual(D.WORKER_GROUPS.flatMap((g) => g.labels).sort(), [...D.WORKER_COLUMNS].sort());
});

test("workers (Windows fixture 8-row run): pinned CPU shown; u64 seed past 2^53 is marked as rounded", () => {
  const t = D.buildWorkers(g8);
  const w = t[2].workers;
  assert.equal(w.length, 16);
  assert.ok(w.every((x) => !byLabel(x.fields, "pinned").missing && /^\d+:\d+$/.test(byLabel(x.fields, "pinned").value)));
  const big = D.buildWorkers(ver)[0].workers[0];
  assert.ok(ver[0].workers[0].seed > Number.MAX_SAFE_INTEGER);
  assert.match(byLabel(big.fields, "seed").value, /rounded by JSON/);
});

test("workers: a synthetic numa / perf_class / cycles / flushes worker shows the values; worker_brief kept", () => {
  const r = clone(pt[1]);
  Object.assign(r.workers[0], { numa_node: 1, perf_class: 2, cycles: 123456, flushes: 0 });
  const w = D.buildWorkers([r])[0].workers[0];
  assert.equal(byLabel(w.fields, "NUMA node").value, "1");
  assert.equal(byLabel(w.fields, "perf class").value, "2");
  assert.equal(byLabel(w.fields, "cycles").value, "123,456");
  assert.equal(byLabel(w.fields, "flushes").value, "0", "an explicit 0 is a value");
  assert.equal(D.buildWorkers(pt)[1].brief.length, pt[1].worker_brief.length);
});

// ---------------------------------------------------------------- per pass
test("passes (Windows fixture 8-row run): warm-up then pass 1, pass 2; every PassDetail column; MB/s and p99 per pass", () => {
  const t = D.buildPasses(g8);
  t.forEach((row, i) => {
    assert.deepEqual(row.passes.map((p) => p.label), ["warm-up", "pass 1", "pass 2"]);
    row.passes.forEach((p, k) => {
      const src = g8[i].pass_detail[k];
      assert.equal(p.fields.length, D.PASS_COLUMNS.length);
      assert.ok(D.allFields(p.fields));
      assert.equal(p.mbps, src.mbps / 1e6);
      assert.equal(p.p99, src.p99_us);
      assert.equal(p.workers.length, (src.workers ?? []).length);
      assert.deepEqual(p.flags, src.flags ?? []);
      assert.equal(p.seriesPoints, src.series.length);
    });
  });
});

test("passes (Windows fixture native): changepoints and the cache drop of the pass are carried", () => {
  const g = load("sample-win-native-result.json").results;
  const t = D.buildPasses(g);
  t.forEach((row, i) => assert.equal(row.passes[0].changepoints.length, (g[i].pass_detail[0].changepoints ?? []).length));
  assert.ok(t.some((r) => r.passes[0].changepoints.length > 0));
  assert.match(D.changepointText(t.find((r) => r.passes[0].changepoints.length).passes[0].changepoints[0]), /s: .* MB\/s → .* MB\/s/);
});

test("passes: a row without pass_detail falls back to pass_mbps and draws no invented pass", () => {
  const r = clone(pt[0]);
  delete r.pass_detail;
  r.pass_mbps = [1e8, 2e8];
  const t = D.buildPasses([r])[0];
  assert.equal(t.passes.length, 0);
  assert.deepEqual(t.passMbpsOnly, [100, 200]);
});

// ---------------------------------------------------------------- submit latency
test("submit (Linux fixture tel): not recorded on an unpaced row; completion hist and hist64 curves sum to 1", () => {
  const s = D.buildSubmit(tel)[0];
  assert.equal(s.recorded, false);
  for (const l of ["submit p50", "submit p95", "submit p99.9", "submit max", "submit histogram"]) assert.ok(byLabel(s.fields, l).value.startsWith(NR), l);
  assert.equal(s.curves.length, 2, "hist + hist64");
  for (const c of s.curves) {
    const sum = c.points.reduce((a, p) => a + p.y, 0);
    assert.ok(Math.abs(sum - 1) < 1e-9, `${c.label} sums to ${sum}`);
    for (let k = 1; k < c.points.length; k++) assert.ok(c.points[k].x > c.points[k - 1].x);
  }
  assert.equal(s.curves[0].total, s.curves[1].total, "hist and hist64 count the same I/Os");
});

test("submit: a paced copy of a real row shows submit p50/p95/p99.9/max and a third curve", () => {
  const r = clone(tel[0]);
  Object.assign(r, { submit_lat_avg_us: 50, submit_p50_us: 40, submit_p95_us: 90, submit_p999_us: 400, submit_max_us: 900, submit_hist: r.hist.map((c) => Math.round(c / 2)) });
  const s = D.buildSubmit([r])[0];
  assert.equal(s.recorded, true);
  assert.equal(byLabel(s.fields, "submit p95").value, "90 µs");
  assert.equal(byLabel(s.fields, "submit max").value, "900 µs");
  assert.equal(s.curves.length, 3);
});

// ---------------------------------------------------------------- load shaping and spec
test("spec (Linux fixture verify): test_spec echoed key by key; a knob left at its default reads as that default, never 0 or not recorded", () => {
  const s = D.buildSpec(ver)[0];
  assert.equal(s.spec.length, Object.keys(ver[0].test_spec).length);
  assert.equal(byLabel(s.spec, "bs").value, "4096");
  assert.ok(byLabel(s.spec, "rate_iops").value.startsWith(NR));
  const shown = Object.fromEntries(s.shaping.map((f) => [f.label, f.value]));
  assert.deepEqual(shown, {
    burst: "off",
    "delay after burst": "off",
    "rate cap": "not paced",
    "rate cap (MB/s)": "not paced",
    arrival: "not paced",
    refill: "buffer filled once",
    "think time": "none",
    "flush per write": "no",
    "delay before": "none",
    "warm source": NR,
  });
  // The warm-source flag is recorded from 2026-12-14 on; this older result predates it, so it reads not recorded, not "no".
  assert.ok(s.shaping.every((f) => !f.missing || f.label === "warm source"), "every default is recorded, none is missing");
  assert.equal(D.buildSpec([{ ...ver[0], warm_source: false }])[0].shaping.find((f) => f.label === "warm source").value, "no");
  assert.equal(s.trimMix[0].value, "none");
  assert.equal(s.sweep[0].value, "not part of a sweep");
  assert.equal(s.replay[0].value, "not a replay row");
  assert.equal(byLabel(s.affinity, "start CPU").value, "not pinned");
  assert.equal(s.sizeMix.length, 0);
  assert.ok(D.allFields([...s.shaping, ...s.spec, ...s.affinity]));
});

test("spec: a row with no test_spec (older result) leaves its shaping knobs not recorded", () => {
  const r = clone(pt[0]);
  delete r.test_spec;
  const s = D.buildSpec([r])[0];
  for (const l of ["burst", "rate cap", "think time", "arrival"]) assert.ok(byLabel(s.shaping, l).missing && byLabel(s.shaping, l).value.startsWith(NR), l);
  assert.equal(s.spec, null);
});

test("spec: synthetic trim_mix, size_mix, sweep, replay, burst and rate on a real row", () => {
  const r = clone(ver[1]);
  Object.assign(r, {
    burst: 8, burst_delay_us: 500, rate_iops: 2000, arrival: "poisson", refill_pct: 10, think_us: 20,
    trim_mix: { share_pct: 5, ops: 1200, avg_us: 300, max_us: 9000, method: "fstrim", reads_of_trimmed: 7, map_unit: 4096, earlier_rows_trimmed: true },
    size_mix: [{ bs: 4096, pct: 75, ops: 300 }, { bs: 131072, pct: 25, ops: 100 }],
    sweep: { id: "s1", index: 3, role: "final", axis: "qd", value: 16, outcome: "met at QD16" },
    replay: { format: "fio iolog v2", timed: false, traced_ops: 1000, issued_ops: 900 },
  });
  const s = D.buildSpec([r])[0];
  assert.equal(byLabel(s.shaping, "burst").value, "8 requests");
  assert.equal(byLabel(s.shaping, "arrival").value, "poisson");
  assert.equal(byLabel(s.trimMix, "reads of trimmed blocks").value, "7");
  assert.equal(byLabel(s.trimMix, "earlier rows trimmed").value, "yes");
  assert.deepEqual(s.sizeMix.map((x) => [x.bs, x.share]), [["4 KiB", 0.75], ["128 KiB", 0.25]]);
  assert.equal(byLabel(s.sweep, "outcome").value, "met at QD16");
  assert.ok(byLabel(s.replay, "issued requests").warn, "fewer issued than traced is marked");
});

// ---------------------------------------------------------------- integrity
test("integrity (Linux fixture verify): the verify record, no trim, no failures; run fields from the run record", () => {
  const run = load("compare/sample-linux-ver-result.json");
  const v = D.buildIntegrity(ver, run);
  ver.forEach((r, i) => {
    assert.equal(byLabel(v.rows[i].verify, "mode").value, r.verify.mode);
    assert.equal(byLabel(v.rows[i].verify, "mismatches").value, String(r.verify.mismatches));
    assert.ok(v.rows[i].trim[0].missing);
    assert.ok(byLabel(v.rows[i].errors, "errors tolerated").value.startsWith(NR));
    assert.equal(v.rows[i].failed.length, 0);
  });
  assert.equal(byLabel(v.run, "SPRandom preconditioned").value, run.preconditioned ? "yes" : "no");
  assert.ok(byLabel(v.run, "run error log").missing);
  assert.ok(D.buildIntegrity(pt).rows.every((r) => r.verify[0].value.startsWith(NR)));
});

test("integrity: tolerated errors, failed requests, trim and the run error log on a copy of a real row", () => {
  const r = clone(pt[0]);
  Object.assign(r, { error_budget: 10, errors_tolerated: 2, error_log_file: "errors.jsonl", failed_requests: [{ op: "read", offset: 8192, os_error: "The device is not ready. (os error 21)" }], trim: { pct: 50, bytes_requested: 1e9, method: "FSCTL_FILE_LEVEL_TRIM", ranges_processed: 1 } });
  const v = D.buildIntegrity([r], { error_log: { file: "errors.jsonl", records: 2 }, preconditioned: true });
  assert.ok(byLabel(v.rows[0].errors, "errors tolerated").warn);
  assert.equal(v.rows[0].failed[0].os_error, "The device is not ready. (os error 21)");
  assert.equal(byLabel(v.rows[0].trim, "ranges processed").value, "1");
  assert.equal(byLabel(v.run, "records in it").value, "2");
  assert.equal(byLabel(v.run, "SPRandom preconditioned").value, "yes");
});

// ---------------------------------------------------------------- phases and thermal
test("phases and thermal (Linux fixture tel): phase fields, every ThermalSnapshot key; unread keys are not recorded", () => {
  const p = D.buildPhasesThermal(tel)[0];
  assert.equal(byLabel(p.phases, "shape").value, tel[0].phases.shape);
  assert.equal(p.bands.length, tel[0].phases.phases.length);
  assert.equal(p.thermal.length, D.THERMAL_KEYS.length);
  for (const l of p.thermal) {
    const k = D.THERMAL_KEYS.find((x) => x.label === l.label).key;
    if (tel[0].thermal_start?.[k] == null) assert.equal(l.start, NR, l.label);
    if (tel[0].thermal_end?.[k] == null) assert.equal(l.end, NR, l.label);
  }
  const t = p.thermal.find((l) => l.label === "temperature");
  if (tel[0].thermal_start?.temp_k != null) assert.match(t.start, /°C/);
});

test("thermal: a moved warning-time counter and a set critical-warning byte are marked", () => {
  const r = clone(tel[0]);
  r.thermal_start = { temp_k: 320, wctt_min: 4, critical_warning: 0 };
  r.thermal_end = { temp_k: 350, wctt_min: 6, critical_warning: 2 };
  const p = D.buildPhasesThermal([r])[0];
  const by = (l) => p.thermal.find((x) => x.label === l);
  assert.equal(by("minutes ≥ warning").delta, "+2");
  assert.ok(by("minutes ≥ warning").warn);
  assert.ok(by("critical warning bits").warn);
  assert.equal(by("critical warning bits").end, "0x02");
  assert.ok(by("TMT1 seconds").missing);
});

// ---------------------------------------------------------------- row timing
test("timing (all real fixtures): start/end, lat_stamp, busy time, avg access; steady rounds not recorded", () => {
  for (const rows of [pt, g8, ver, tel]) {
    D.buildTiming(rows).forEach((t, i) => {
      const r = rows[i];
      assert.ok(D.allFields(t.fields));
      assert.equal(byLabel(t.fields, "start").missing, r.start_ms == null);
      assert.equal(byLabel(t.fields, "busy time").missing, r.busy_s == null);
      assert.equal(byLabel(t.fields, "average access time").missing, r.avg_access_us == null);
      if (r.lat_stamp) assert.equal(byLabel(t.fields, "latency stamp").value, r.lat_stamp);
      assert.ok(byLabel(t.fields, "judged rounds").value.startsWith(NR));
    });
  }
  const r = clone(tel[0]);
  r.steady_metric = "iops";
  r.steady_judged_rounds = [10, 11, 12];
  r.steady_rule = "metric=iops; round_seconds=360; required_consecutive_rounds=5; range_pct_max=2; linear_trend_pct_max=1; cutoff_seconds=10800";
  assert.equal(byLabel(D.buildTiming([r])[0].fields, "convergence rule").value, r.steady_rule);
  assert.deepEqual(D.buildTiming([r])[0].judged.map((j) => j.value), [10, 11, 12]);
});

// ---------------------------------------------------------------- flag text
test("every flag the engine can raise has text (none falls back to 'Flag: <id>')", () => {
  const ids = ["drain_timeout", "errors_tolerated", "partial_fill", "qd_not_applied", "replay_truncated", "replay_untimed", "single_pass_exploratory", "state_declared", "state_unknown", "stopped_early", "thermal_unavailable", "trim_failed", "trim_unsynced", "write_bytes_mismatch"];
  for (const id of ids) assert.doesNotMatch(V.flagLines([id])[0], /^Flag: /, id);
  const real = new Set([pt, g8, ver, tel].flat().flatMap((r) => [...(r.flags ?? []), ...(r.pass_detail ?? []).flatMap((p) => p.flags ?? [])]));
  for (const id of real) assert.doesNotMatch(V.flagLines([id])[0], /^Flag: /, id);
});

// ---------------------------------------------------------------- format 2 fields (result format 2)
// A LatDetail built by hand: `ops` completions, every rung `base` µs times a fixed factor, an 8-per-octave hist and a
// sparse 64-per-octave hist64 (both sum to ops).
const hist8 = (pairs) => {
  const h = new Array(192).fill(0);
  for (const [i, c] of pairs) h[i] = c;
  return h;
};
const lat = (ops, base) => {
  const a = Math.round(ops * 0.6);
  return {
    ops,
    avg_us: base,
    stddev_us: base / 4,
    max_us: base * 50,
    p50_us: base,
    p95_us: base * 2,
    p99_us: base * 3,
    p999_us: base * 5,
    p9999_us: base * 8,
    p99999_us: base * 12,
    p999999_us: base * 20,
    hist: hist8([[40, a], [60, ops - a]]),
    hist64: [[300, a], [480, ops - a]],
  };
};
const val = (fs, l) => byLabel(fs, l)?.value;
const isNR = (fs, l) => byLabel(fs, l)?.value.startsWith(NR);

test("format 2 read/write split: lat_r / lat_w ladders and hist_r / hist_w tails on a mixed row; a format 1 row reads not recorded", () => {
  const r = clone(tel[0]);
  r.read_pct = 70;
  r.lat_r = lat(700, 200);
  r.lat_w = lat(300, 400);
  r.hist_r = hist8([[40, 400], [42, 300]]);
  r.hist_w = hist8([[50, 100], [52, 200]]);
  const s = D.buildSplit([r])[0];
  assert.equal(s.format2, true);
  assert.equal(val(s.read, "p99"), "n/a (too few I/Os)");
  assert.equal(val(s.write, "p99"), "n/a (too few I/Os)");
  assert.equal(s.read.length, D.LADDER.length);
  assert.ok(D.allFields(s.read) && D.allFields(s.write));
  const labels = s.rwCurves.map((c) => c.label);
  assert.ok(labels.includes("read (hist_r)") && labels.includes("write (hist_w)"));
  // without hist_r the read curve falls back to lat_r's own histogram
  const r2 = clone(r);
  delete r2.hist_r;
  assert.ok(D.buildSplit([r2])[0].rwCurves.some((c) => c.label === "read (lat_r)"));

  // pt[0] is a pure read row (format 1): the read ladder is its combined latency from the flat fields, the write side has no I/Os
  const old = D.buildSplit([pt[0]])[0];
  assert.equal(old.format2, false);
  assert.equal(old.pure, "read");
  assert.equal(val(old.read, "I/Os"), pt[0].ops_r.toLocaleString("en-US"));
  assert.equal(val(old.read, "avg"), D.fmtUs(pt[0].lat_avg_us));
  assert.equal(val(old.read, "p99"), D.fmtUs(pt[0].p99_us));
  assert.ok(isNR(old.read, "stddev"), "stddev is never in a format 1 row");
  assert.ok(old.write.slice(1).every((f) => f.value === "n/a") && old.write[0].value === "0 (pure read row)");
  assert.equal(old.rwCurves.filter((c) => /^(read|write) \(/.test(c.label)).length, 0);

  // a mixed format 1 row (none in the fixtures): neither side is a pure row, so both read not recorded with the format note
  const mixed = clone(pt[0]);
  mixed.read_pct = 50;
  const m = D.buildSplit([mixed])[0];
  assert.equal(m.pure, null);
  assert.ok(m.read.every((f) => f.missing && f.value.startsWith(NR)), "mixed format 1 read ladder: every rung not recorded");
  assert.ok(m.write.every((f) => f.missing));
});

test("split: a pure write row (Linux fixture verify) fills Writes from its combined latency and says Reads has no I/Os", () => {
  const s = D.buildSplit(ver)[0];
  assert.equal(s.pure, "write");
  assert.equal(val(s.write, "I/Os"), ver[0].ops_w.toLocaleString("en-US"));
  assert.equal(val(s.write, "avg"), D.fmtUs(ver[0].lat_avg_us));
  assert.equal(val(s.write, "max"), D.fmtUs(ver[0].max_us));
  assert.equal(val(s.write, "p95"), D.fmtUs(ver[0].p95_us));
  assert.equal(val(s.write, "p99.9"), D.fmtUs(ver[0].p999_us), "the row keeps p99.9 (passes do not)");
  assert.ok(isNR(s.write, "8/octave buckets") && isNR(s.write, "stddev"));
  assert.equal(val(s.read, "I/Os"), "0 (pure write row)");
  assert.equal(s.read[1].value, "n/a");
  // slat / clat: the row's averages and maxima, the distribution rungs not recorded
  assert.equal(val(s.slat, "avg"), D.fmtUs(ver[0].slat_avg_us));
  assert.equal(val(s.slat, "max"), D.fmtUs(ver[0].slat_max_us));
  assert.ok(isNR(s.slat, "p50") && isNR(s.clat, "p99"));
  assert.equal(val(s.clat, "avg"), D.fmtUs(ver[0].clat_avg_us));
});

test("passes (Linux fixture verify, one pass): the ladder comes from pass_detail's flat fields; p95 and p99.9 stay not recorded", () => {
  const p = D.buildPasses(ver)[0].passes[0];
  assert.equal(p.label, "pass 1");
  assert.equal(val(p.ladder, "avg"), D.fmtUs(ver[0].pass_detail[0].lat_avg_us));
  assert.equal(val(p.ladder, "p50"), D.fmtUs(ver[0].pass_detail[0].p50_us));
  assert.equal(val(p.ladder, "p99.99"), "n/a (too few I/Os)");
  assert.equal(val(p.ladder, "max"), D.fmtUs(ver[0].pass_detail[0].max_us));
  assert.ok(isNR(p.ladder, "p95") && isNR(p.ladder, "p99.9"));
  assert.equal(val(p.write, "avg"), D.fmtUs(ver[0].pass_detail[0].lat_avg_us), "pure write pass: the write side is the combined latency");
  assert.equal(val(p.read, "I/Os"), "0 (pure write row)");
});

test("series (Linux fixture verify): point width from pass_detail series_ms; the row's 200-point series counted", () => {
  const v = D.buildSeries(ver, null);
  assert.equal(val(v.rows[0].fields, "point width"), "100 ms");
  assert.equal(val(v.rows[0].fields, "points in the series"), "200");
  assert.equal(v.rows[0].fields.find((f) => f.label === "point width").missing, false);
  const none = clone(ver[0]);
  delete none.pass_detail[0].series_ms;
  assert.ok(D.buildSeries([none], null).rows[0].fields.find((f) => f.label === "point width").value.startsWith(NR), "neither the row nor a pass has it");
});

test("format 2 slat / clat ladders and the TRIM-mix histogram tail; absent TRIM mix reads not recorded", () => {
  const r = clone(tel[0]);
  r.slat = lat(1000, 5);
  r.clat = lat(1000, 95);
  r.trim_mix = { share_pct: 1, ops: 10, avg_us: 300, max_us: 900, method: "discard", hist: hist8([[50, 6], [60, 4]]) };
  const s = D.buildSplit([r])[0];
  assert.equal(val(s.slat, "avg"), "5 µs");
  assert.equal(val(s.clat, "max"), "4.75 ms");
  assert.deepEqual(s.scCurves.map((c) => c.label), ["slat (start to kernel accept)", "clat (accept to completion)"]);
  assert.equal(val(s.trim, "histogram"), "10 TRIMs");
  assert.equal(s.trimCurve.label, "TRIM (trim_mix.hist)");
  assert.equal(s.trimCurve.total, 10);
  assert.ok(Math.abs(s.trimCurve.points[0].y - 0.4) < 1e-9, "6 of 10 TRIMs are in the first bucket: 4 of 10 are slower");

  const none = D.buildSplit([pt[0]])[0];
  assert.equal(isNR(none.trim, "TRIM in the mix"), true);
  assert.equal(none.trimCurve, null);
});

test("per-worker format 2: bytes, MB/s and latency; bytes absent beside a recorded MB/s is 0, no MB/s is not recorded", () => {
  const w = clone(pt[0].workers[0]);
  w.last_io_completion_s = 12.3456;
  w.mbps = 123.4e6;
  w.bytes_r = 5e9;
  delete w.bytes_w;
  w.lat = lat(1000, 100);
  const row = D.workerRow(w, 0);
  assert.equal(val(row.fields, "MB/s"), "123.4");
  assert.equal(val(row.fields, "bytes read"), "5 GB");
  assert.equal(val(row.fields, "bytes written"), "0 B", "format 2 leaves bytes_w out when it is 0");
  assert.equal(val(row.fields, "lat p99"), "300 µs");
  assert.equal(row.mbps, 123.4);
  assert.equal(row.latAvg, 100);
  assert.equal(row.lastIoCompletionS, 12.3456);
  assert.equal(val(row.fields, "last I/O completion (s)"), "12.346");
  assert.ok(row.latTail && row.latTail.points.length > 0);

  const bare = clone(pt[0].workers[0]);
  delete bare.mbps;
  delete bare.bytes_r;
  delete bare.lat;
  const b = D.workerRow(bare, 0);
  assert.equal(b.mbps, null);
  assert.equal(b.bytesR, null);
  assert.equal(b.latTail, null);
  assert.equal(isNR(b.fields, "MB/s"), true);
  assert.equal(isNR(b.fields, "bytes read"), true);
  assert.equal(isNR(b.fields, "lat avg"), true);
  assert.equal(isNR(b.fields, "last I/O completion (s)"), true);
});

test("per-pass format 2: lat, lat_r / lat_w, slat / clat, submit_hist, series_ops as IOPS and series_file", () => {
  const p = clone(g8[0].pass_detail[1]);
  p.lat = lat(1000, 100);
  p.lat_r = lat(600, 90);
  p.lat_w = lat(400, 120);
  p.slat = lat(1000, 5);
  p.clat = lat(1000, 95);
  p.submit_hist = hist8([[30, 400], [31, 600]]);
  p.series_ops = [100, 200, 300];
  p.series_ms = 100;
  p.series_file = "pass1.bins.jsonl";
  const row = D.passRow(p, 1);
  assert.equal(row.label, "pass 1");
  assert.equal(row.ladder.length, D.LADDER.length);
  assert.equal(isNR(row.read, "p99"), false);
  assert.equal(val(row.slat, "avg"), "5 µs");
  assert.deepEqual(row.curves.map((c) => c.label), ["read", "write", "slat", "clat", "submit (submit_hist)"]);
  assert.equal(row.submit.missing, false);
  assert.match(row.submit.value, /1,?000 I\/Os$/);
  assert.deepEqual(row.iops.map((q) => Math.round(q.y)), [1000, 2000, 3000]);
  assert.ok(row.iops.every((q, i) => Math.abs(q.x - (i + 1) / 10) < 1e-9), "x = seconds at each point's end");
  assert.equal(row.seriesFile.value, "pass1.bins.jsonl");

  const old = D.passRow(g8[0].pass_detail[1], 1);
  assert.ok(old.read.every((f) => f.value.startsWith(NR)));
  assert.ok(old.slat.every((f) => f.value.startsWith(NR)));
  assert.equal(old.iops.length, 0);
  assert.equal(old.curves.length, 0);
  assert.equal(old.submit.value.startsWith(NR), true);
});

test("series: series_file_bins / series_file_secs, format_version and series_files; a run without format_version reads 1 as saved by format 1", () => {
  const r = clone(tel[0]);
  r.series_file_bins = 320;
  r.series_file_secs = 32;
  const v2 = D.buildSeries([r], { format_version: 2, series_files: ["a.jsonl", "b.jsonl"] });
  assert.equal(val(v2.rows[0].fields, "100 ms bins in the file"), "320");
  assert.equal(val(v2.rows[0].fields, "one-second lines in the file"), "32");
  assert.equal(val(v2.run, "result format"), "2");
  assert.equal(val(v2.run, "series files listed"), "2");
  assert.deepEqual(v2.files, ["a.jsonl", "b.jsonl"]);

  const v1 = D.buildSeries([pt[0]], { series_files: [] });
  assert.equal(val(v1.run, "result format"), "1 (no format_version saved)");
  assert.equal(val(v1.run, "series files listed"), `${NR} (format 1 result)`);
  assert.equal(isNR(v1.rows[0].fields, "100 ms bins in the file"), true);
  assert.equal(isNR(v1.rows[0].fields, "one-second lines in the file"), true);

  const none = D.buildSeries([pt[0]], null);
  assert.equal(none.run[0].missing, true);
});
