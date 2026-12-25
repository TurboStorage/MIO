// Device-free checks of src/resultTrust.ts: median and spread, instability, requested vs achieved load, missing telemetry.
//   node --test scripts/checks/result-trust.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const T = await import(new URL("../../src/resultTrust.ts", import.meta.url).href);
const M = await import(new URL("../../src/median.ts", import.meta.url).href);

test("shared median: odd, even, empty (NaN), and the front end modules re-export this one", async () => {
  assert.equal(M.median([3, 1, 2]), 2);
  assert.equal(M.median([4, 1, 3, 2]), 2.5);
  assert.ok(Number.isNaN(M.median([])));
  const CT = await import(new URL("../../src/charts/compare.ts", import.meta.url).href);
  const OR = await import(new URL("../../src/charts/oneResult.ts", import.meta.url).href);
  assert.equal(CT.median, M.median, "compare.ts uses the shared median");
  assert.equal(OR.median, M.median, "oneResult.ts uses the shared median");
});
const near = (a, b, eps = 1e-9) => assert.ok(Math.abs(a - b) < eps, `${a} vs ${b}`);

test("pass stats: odd count, even count, identical values, one pass, none", () => {
  const odd = T.passStats([300, 100, 200]);
  assert.equal(odd.median, 200);
  assert.equal(odd.min, 100);
  assert.equal(odd.max, 300);
  near(odd.spreadPct, (200 / 300) * 100);
  const even = T.passStats([200, 100, 400, 300]);
  assert.equal(even.median, 250);
  const same = T.passStats([100, 100, 100]);
  assert.equal(same.spreadPct, 0);
  assert.equal(same.medianDevPct, 0);
  const one = T.passStats([500]);
  assert.equal(one.median, 500);
  assert.equal(one.spreadPct, null);
  assert.equal(one.medianDevPct, null);
  assert.equal(T.passStats([]), null);
  assert.equal(T.passStats(undefined), null);
});

test("pass stats: non-finite passes are ignored; an all-zero set has no spread", () => {
  assert.equal(T.passStats([NaN, Infinity, 100, 200]).passes, 2);
  assert.equal(T.passStats([0, 0]).spreadPct, null);
});

test("median deviation is the largest distance from the median", () => {
  const s = T.passStats([90, 100, 130]);
  near(s.medianDevPct, 30); // 130 is 30% above the median 100
});

test("instability: strictly more than 5% apart, as (fastest - slowest) / fastest", () => {
  assert.equal(T.INSTABILITY_PCT, 5);
  assert.equal(T.isApart(95, 100), false); // exactly 5%: stable, like the backend's `> 0.05`
  assert.equal(T.isApart(94, 100), true);
  assert.equal(T.isApart(null, 100), false);
  assert.equal(T.isApart(100, 100), false);
  assert.equal(T.isApart(0, 0), false); // max not positive
});

test("the spread rule matches the backend's code, not just its comment", () => {
  const rs = readFileSync(new URL("../../src-tauri/src/bench/result.rs", import.meta.url), "utf8") + readFileSync(new URL("../../src-tauri/src/bench/runner.rs", import.meta.url), "utf8");
  assert.ok(rs.includes('const FLAG_PASSES_APART: &str = "passes_over_5pct_apart";'));
  assert.ok(rs.includes("apart: max > 0.0 && (max - min) / max > 0.05"), "the Rust rule changed: update INSTABILITY_PCT, isApart and this test together");
});

test("headline: median policy leads with the median; peak and legacy lead with the fastest pass but still carry the median", () => {
  const base = { passes: 3, pass_mbps: [100, 200, 300], median_mbps: 200, min_mbps: 100, max_mbps: 300, mbps: 300 };
  const med = T.headline({ ...base, headline_policy: "median" });
  assert.equal(med.basis, "median");
  assert.equal(med.value, 200);
  const peak = T.headline({ ...base, headline_policy: "peak" });
  assert.equal(peak.basis, "fastest");
  assert.equal(peak.value, 300);
  assert.equal(peak.median, 200);
  const legacy = T.headline(base);
  assert.equal(legacy.basis, "fastest");
  assert.equal(legacy.median, 200);
  near(legacy.spreadPct, (200 / 300) * 100);
});

test("headline: a single pass has no median or spread", () => {
  const h = T.headline({ passes: 1, pass_mbps: [500], mbps: 500 });
  assert.equal(h.basis, "single");
  assert.equal(h.value, 500);
  assert.equal(h.median, null);
  assert.equal(h.spreadPct, null);
});

test("headline: without the backend median it is computed from the passes", () => {
  const h = T.headline({ passes: 2, pass_mbps: [100, 200], mbps: 200, headline_policy: "median" });
  assert.equal(h.median, 150);
  assert.equal(h.min, 100);
  assert.equal(h.max, 200);
});

const ids = (r) => T.trustFlags(r).map((f) => f.id);
const full = { passes: 3, pass_mbps: [100, 102, 101], mbps: 102, total_oio: 32, qd_device: 31.6, workers: [{}], flags: [], steady: true };

test("a clean run: stable, load met, nothing to warn about", () => {
  const f = T.trustFlags(full);
  assert.deepEqual(f.map((x) => x.id), ["load"]);
  assert.equal(f[0].level, "ok");
  assert.equal(T.worstLevel(f), "ok");
});

test("unstable passes are flagged with the measured spread", () => {
  const f = T.trustFlags({ ...full, pass_mbps: [100, 150, 120] });
  assert.equal(f[0].id, "unstable");
  assert.equal(f[0].level, "warn");
  assert.match(f[0].text, /33\.3%/);
  // The backend flag alone is enough when the passes are not in the record.
  assert.ok(ids({ ...full, pass_mbps: undefined, flags: ["passes_over_5pct_apart"], passes: 3 }).includes("unstable"));
});

test("a single pass says no spread can be judged, not that it is stable", () => {
  const f = T.trustFlags({ ...full, passes: 1, pass_mbps: [100] });
  assert.ok(f.some((x) => x.id === "single-pass" && x.level === "info"));
  assert.ok(!ids({ ...full, passes: 1, pass_mbps: [100] }).includes("unstable"));
});

test("requested vs achieved load: held back, met, not judged, not recorded", () => {
  const held = T.trustFlags({ ...full, qd_device: 20, flags: ["host_limited"] }).find((x) => x.id === "load");
  assert.equal(held.level, "warn");
  assert.match(held.text, /requested 32, achieved 20 \(63%\)/);
  assert.equal(T.trustFlags({ ...full, flags: ["worker_host_limited"] }).find((x) => x.id === "load").level, "warn");
  assert.equal(T.trustFlags(full).find((x) => x.id === "load").level, "ok");
  assert.ok(ids({ ...full, flags: ["qd_not_evaluated"] }).includes("load-not-judged"));
  assert.ok(ids({ ...full, qd_device: undefined }).includes("load-not-judged"));
  const old = T.trustFlags({ ...full, total_oio: undefined, qd_device: undefined });
  assert.ok(old.some((x) => x.id === "load-not-recorded" && x.level === "info"));
});

test("achieved load is not judged by a ratio here: only the backend's flags decide", () => {
  // 50% achieved but no backend flag: shown as the numbers, not escalated to a warning.
  const f = T.trustFlags({ ...full, qd_device: 16 }).find((x) => x.id === "load");
  assert.equal(f.level, "ok");
  assert.match(f.text, /\(50%\)/);
});

test("missing telemetry: CPU not measured warns; an older result without worker data says not recorded", () => {
  assert.equal(T.trustFlags({ ...full, flags: ["cpu_not_measured"] }).find((x) => x.id === "cpu-not-measured").level, "warn");
  const old = T.trustFlags({ ...full, workers: undefined });
  assert.ok(old.some((x) => x.id === "telemetry-not-recorded" && x.level === "info"));
  assert.ok(!ids(full).includes("telemetry-not-recorded"));
});

test("too few I/Os and not settling", () => {
  assert.ok(ids({ ...full, flags: ["too_few_ios"] }).includes("too-few-ios"));
  assert.ok(ids({ ...full, too_few_ios: ["p99.99"] }).includes("too-few-ios"));
  const ns = T.trustFlags({ ...full, steady: false }).find((x) => x.id === "not-steady");
  assert.equal(ns.level, "warn");
  assert.ok(!ids({ ...full, steady: null }).includes("not-steady"));
});

test("flags are ordered worst first and worstLevel reports the worst", () => {
  const f = T.trustFlags({ ...full, pass_mbps: [100, 150], steady: false, workers: undefined });
  const levels = f.map((x) => x.level);
  assert.deepEqual(levels, [...levels].sort((a, b) => ["err", "warn", "info", "ok"].indexOf(a) - ["err", "warn", "info", "ok"].indexOf(b)));
  assert.equal(T.worstLevel(f), "warn");
  assert.equal(T.worstLevel([]), "ok");
});

test("a result saved before any of these fields existed is never reported as clean", () => {
  const f = T.trustFlags({ mbps: 100 });
  assert.ok(f.some((x) => x.level === "info"));
  assert.notEqual(T.worstLevel(f), "ok");
});

test("validity: each serious flag gets its own line with its full text, worst first; harmless flags add none", () => {
  const ids = (flags) => T.trustFlags({ mbps: 1, passes: 1, total_oio: 1, qd_device: 1, workers: [], flags }).filter((f) => f.id.startsWith("flag:"));
  assert.deepEqual(ids(["buffered_io"]).map((f) => [f.short, f.level]), [["buffered", "warn"]]);
  assert.match(ids(["buffered_io"])[0].text, /file cache/);
  assert.deepEqual(ids(["quiet_gate_unchecked", "buffered_io", "no_io_completed"]).map((f) => f.short), ["no result", "quiet unchecked", "buffered"]);
  for (const f of ["throttled", "drive_not_quiet", "engine_fallback", "errors_tolerated", "stopped_partial"]) assert.equal(ids([f]).length, 1, f);
  assert.deepEqual(ids(["throttled", "throttled"]).length, 1, "a repeated flag is said once");
  assert.deepEqual(ids(["host_limited", "too_few_ios", "cpu_not_measured", "single_pass_exploratory"]), []);
});

test("read and written GB: a dash when no request completed, whatever the byte count says", async () => {
  const { trafficGb } = await import(new URL("../../src/benchValidity.ts", import.meta.url).href);
  const row = { flags: [], ops_r: 10, ops_w: 0, mbps: 5 };
  assert.equal(trafficGb(56.26e9, row), "56.260");
  assert.equal(trafficGb(0, row), "0.000", "a read row wrote nothing: that is a measured zero");
  assert.equal(trafficGb(undefined, row), "–");
  assert.equal(trafficGb(56.26e9, { ...row, flags: ["no_io_completed"] }), "–");
  assert.equal(trafficGb(56.26e9, { flags: undefined, ops_r: 0, ops_w: 0, mbps: 0 }), "–", "an older row without the flag");
  assert.equal(trafficGb(2e9, { flags: [], ops_r: 0, ops_w: 0, mbps: 5 }), "2.000", "a tool that reports a speed but no request count");
});

test("processor load is drawn on its own percent axis, and an empty row gets no speed or latency chart", () => {
  const src = (f) => readFileSync(new URL(`../../src/components/${f}`, import.meta.url), "utf8").replaceAll("\r\n", "\n");
  const view = src("AnalysisView.tsx");
  assert.doesNotMatch(view, /CPU % \(scaled\)/);
  assert.match(view, /label: "Processor load"[^\n]*percent: true/);
  assert.equal(view.split("No speed was measured.").length, 3, "time view and per-pass view");
  assert.match(view, /No latency was measured\./);
  const runner = src("BenchRunner.tsx");
  assert.match(runner, /\{sel && hasResult\(sel\.flags\) && \(/);
  assert.match(runner, /<div className="dim">No result<\/div>/);
});

test("results table: a percentile that was not saved is a plain dash, and a request count is a whole number", async () => {
  const { percentileText } = await import(new URL("../../src/benchValidity.ts", import.meta.url).href);
  const { fmtCount } = await import(new URL("../../src/components/disks/units.ts", import.meta.url).href);
  const fmt = (us) => `${us} us`;
  for (const ops of [0, 1e9]) for (const us of [undefined, null, 0, NaN]) assert.equal(percentileText(us, ops, 0.999999, fmt), "–");
  assert.equal(percentileText(12, 1e9, 0.99, fmt), "12 us");
  assert.equal(percentileText(12, 100, 0.9999, fmt), "~12 us", "too few requests beyond it");
  assert.deepEqual([0, 7, 42, 4606209].map(fmtCount), ["0", "7", "42", "4606.2k"]);
  const view = readFileSync(new URL("../../src/components/AnalysisView.tsx", import.meta.url), "utf8");
  assert.match(view, /bPercentTitle="Processor load"/, "per-worker processor load has its own axis");
});
