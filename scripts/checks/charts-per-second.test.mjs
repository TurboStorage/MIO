// Per-second chart builders (src/charts/perSecond.ts) on REAL files in fixtures/persec/:
//  - Linux fixture telemetry (1796177665126-row00-try1.jsonl, 32 one-second samples of a 4K QD32 read row)
//  - the same row's 100 ms series (…telemetry_4K_QD32_read.bins.jsonl, 301 bins + 31 one-second latency lines)
//  - the historical drive-profile persec.csv (3 write seconds) and its summary.json
// A node-side reader turns each file into a SeriesResponse the way the bench_series contract describes.
// Run: node --test scripts/checks/charts-per-second.test.mjs
import "./tsResolve.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const P = await import("../../src/charts/perSecond.ts");
const dir = new URL("./fixtures/persec/", import.meta.url);
const TEL = "1796177665126-row00-try1.jsonl";
const BINS = "1796177667088-0-telemetry_4K_QD32_read.bins.jsonl";
const CSV = "persec.csv";
const close = (a, b, eps = 1e-6) => assert.ok(Math.abs(a - b) <= eps, `${a} vs ${b}`);

function readRows(file) {
  const text = readFileSync(new URL(file, dir), "utf8");
  if (file.endsWith(".csv")) {
    const [head, ...lines] = text.trim().split(/\r?\n/);
    const cols = head.split(",");
    return { kind: "csv", rows: lines.map((l) => Object.fromEntries(l.split(",").map((v, i) => [cols[i], cols[i] === "phase" || cols[i] === "note" ? v : v === "" ? null : Number(v)]))) };
  }
  const objs = text.trim().split(/\r?\n/).map((l) => JSON.parse(l));
  // A .bins.jsonl file interleaves 100 ms {"bin",...} lines with one-second {"sec","ops","ns","buckets"} latency
  // lines; the bins series is the bin lines only.
  if (file.endsWith(".bins.jsonl")) return { kind: "bins", rows: objs.filter((o) => "bin" in o).map((o) => ({ t_s: o.bin * P.BIN_S, ...o })), sec: objs.filter((o) => "sec" in o) };
  return { kind: "telemetry", rows: objs.map(({ at_ms, ...o }) => o) };
}
// lines:"sec" the way the contract describes: ops, lat_mean_us = ns/ops/1000, inflight = ns/1e9; the partial last
// second (ops under half the median) gets inflight null, as the backend notes it.
function secSeries(file, opts) {
  const { sec } = readRows(file);
  const ops = sec.map((l) => l.ops).sort((a, b) => a - b);
  const med = ops[Math.floor(ops.length / 2)];
  const rows = sec.map((l, i) => ({ t_s: l.sec, ops: l.ops, lat_mean_us: l.ns / l.ops / 1000, inflight: i === sec.length - 1 && l.ops < med / 2 ? null : l.ns / 1e9 }));
  return P.bucketRows(rows, "sec", file, opts);
}
const series = (file, opts) => {
  const { kind, rows } = readRows(file);
  return P.bucketRows(rows, kind, file, opts);
};

test("reader: real files bucket per the contract (counts, full detail, min<=mean<=max)", () => {
  const t = series(TEL);
  assert.equal(t.kind, "telemetry");
  assert.equal(t.total_samples, 32);
  assert.ok(t.per_bucket.every((n) => n === 1));
  const b = series(BINS, { maxPoints: 50 });
  assert.equal(b.total_samples, 301);
  assert.equal(b.t_s.length, 50);
  assert.equal(b.per_bucket.reduce((s, n) => s + n, 0), 301);
  const f = P.getField(b, "bytes");
  f.mean.forEach((m, i) => assert.ok(f.min[i] <= m && m <= f.max[i]));
  const c = series(CSV);
  assert.equal(c.total_samples, 3);
  assert.deepEqual(c.notes, [{ i: 0, field: "phase", text: "write" }]);
  assert.ok(P.getField(c, "avg_lat_us").mean.every((v) => v === null), "empty csv cells are gaps, not zero");
});

test("window: fromS/toS keep only that window", () => {
  const b = series(BINS, { fromS: 10, toS: 12, maxPoints: 2000 });
  assert.equal(b.window_samples, 21);
  assert.ok(b.t_s[0] >= 10 && b.t_s.at(-1) <= 12);
});

test("view 1 on Windows fixture persec.csv: MB/s, GB written and peak temperature are the file's numbers", () => {
  const s = P.throughputSeries(series(CSV));
  assert.deepEqual(s.mbps.mean, [330.768, 375.787, 384.332]);
  close(s.gb[2], 1073741824 / 1e9);
  assert.equal(s.gbLabel, "written");
  assert.deepEqual(s.peakTemp, { t_s: 1.014, c: 28 });
});

test("view 1 on E18 bins: 100 ms bytes become MB/s; bucket mean x count keeps the total bytes", () => {
  const { rows } = readRows(BINS);
  const total = rows.reduce((a, r) => a + r.bytes, 0);
  const full = P.throughputSeries(series(BINS));
  close(full.mbps.mean[0], 199729152 / 0.1 / 1e6);
  const coarse = P.throughputSeries(series(BINS, { maxPoints: 40 }));
  close(coarse.gb.at(-1), total / 1e9, 1e-6);
  close(full.gb.at(-1), total / 1e9, 1e-6);
});

test("view 1 on E18 telemetry: read row -> MB/s from data_units_read deltas, temperature 25.85 -> 36.85 °C", () => {
  const s = P.throughputSeries(series(TEL));
  assert.equal(s.gbLabel, "read");
  assert.equal(s.mbps.mean[0], null, "first bucket has no delta: a gap");
  // second 1: (1668542876 - 1668538871) data units over ~0.997 s
  close(s.mbps.mean[1], ((1668542876 - 1668538871) * 512000) / 1e6 / (1.000059758 - 0.002636513), 1e-6);
  close(s.peakTemp.c, 36.85, 1e-9);
  // bins of the same row moved ~2 GB/s; telemetry agrees within 15%
  const b = P.throughputSeries(series(BINS));
  const avgBins = b.mbps.mean.reduce((a, v) => a + v, 0) / b.mbps.mean.length;
  const tm = s.mbps.mean.slice(2, -2);
  const avgTel = tm.reduce((a, v) => a + v, 0) / tm.length;
  assert.ok(Math.abs(avgTel - avgBins) / avgBins < 0.15, `${avgTel} vs ${avgBins}`);
});

test("zones: profile tiers are used as given; labels read from→to MB/s at °C", () => {
  const s = P.throughputSeries(series(CSV));
  const tiers = [
    { kind: "initial", start_s: 0, end_s: 2, start_gb: 0, mean_mbps: 350, median_mbps: 353.3, temp_start_c: 28 },
    { kind: "step", start_s: 2, end_s: 3, start_gb: 0.738, mean_mbps: 384, median_mbps: 384.3 },
  ];
  const { zones, changes } = P.zonesAndChanges(s, { tiers });
  assert.equal(zones.length, 2);
  assert.equal(changes.length, 1);
  assert.equal(changes[0].label, "353→384 MB/s at 28 °C", "temperature looked up from the series at the tier start");
  close(changes[0].gb, 0.738);
});

test("zones: a run's changepoints and cache_drop (deduplicated) give markers and zones", () => {
  const s = P.throughputSeries(series(BINS));
  const cp = { at_s: 15, before_bps: 2.0e9, after_bps: 1.2e9, bytes_before: 30e9 };
  const { zones, changes } = P.zonesAndChanges(s, { changepoints: [cp], cacheDrop: { ...cp } });
  assert.equal(changes.length, 1);
  assert.equal(changes[0].label, "2,000→1,200 MB/s", "no temperature in a bins series: no °C invented");
  assert.equal(zones.length, 2);
  close(zones[1].end_s, s.t_s.at(-1));
});

test("view 2: 3D path uses GB × °C × MB/s and drops buckets missing any reading", () => {
  const segs = P.pathSegments(P.throughputSeries(series(CSV)));
  assert.equal(segs.length, 1);
  assert.deepEqual(segs[0].map((p) => p.z), [330.768, 375.787, 384.332]);
  assert.ok(segs[0].every((p) => p.y === 28));
  const tel = P.pathSegments(P.throughputSeries(series(TEL)));
  assert.equal(tel.flat().length, 31, "first telemetry second has no MB/s");
  const bands = P.pathByTemperature(tel, 4);
  assert.equal(bands.length, 4);
  close(bands[0].lo, 25.85, 1e-9);
  close(bands[3].hi, 36.85, 1e-9);
});

test("view 3: density columns sum to 1, empty columns are null, full-detail samples land in one bin", () => {
  const resp = series(BINS);
  const d = P.densityGrid(P.throughputSeries(resp), resp.per_bucket, { cols: 33, rows: 20 });
  assert.equal(d.share.length, 33);
  for (const col of d.share) close(col.reduce((a, v) => a + v, 0), 1, 1e-9);
  const coarse = series(BINS, { maxPoints: 20 });
  const dc = P.densityGrid(P.throughputSeries(coarse), coarse.per_bucket, { cols: 20, rows: 20 });
  for (const col of dc.share) close(col.reduce((a, v) => a + v, 0), 1, 1e-9);
  assert.ok(dc.share.some((col) => col.filter((v) => v > 0).length > 1), "a min..max bucket spreads over rows");
  const gap = P.densityGrid({ t_s: [0, 1, 2], mbps: { min: [1, null, 3], max: [1, null, 3], mean: [1, null, 3] } }, [1, 1, 1], { cols: 3, rows: 4 });
  assert.ok(gap.share[1].every((v) => v === null));
});

test("view 4: Windows fixture csv has no latency columns filled -> no points (not zeros); run rows use Little's law", () => {
  assert.deepEqual(P.latPointsFromCsv(series(CSV)), []);
  const temp = P.throughputSeries(series(TEL));
  const pts = P.latPointsFromRun([{ s: 3, ops: 500000, mean_us: 64 }, { s: 4, ops: 0, mean_us: 0 }], 4096, temp);
  assert.equal(pts.length, 1);
  close(pts[0].in_flight, 32);
  close(pts[0].mbps, 2048);
  assert.ok(pts[0].temp_c > 25);
});

test("view 4 on the E18 .bins.jsonl sec lines: in-flight = summed latency per second ~ QD32", () => {
  const { sec } = readRows(BINS);
  assert.equal(sec.length, 31);
  const temp = P.throughputSeries(series(TEL));
  const pts = P.latPointsFromSecLines(sec, 4096, temp);
  // the last line is a partial second (16 706 ops, length not recorded): left out rather than drawn as QD 0.7
  assert.equal(pts.length, 30);
  // a full second of QD32: ns summed over the second / 1e9 is close to 32
  assert.ok(pts.every((p) => p.in_flight > 30 && p.in_flight <= 32.5), pts.map((p) => p.in_flight.toFixed(2)).join(","));
  close(pts[3].lat_us, 31033591436 / 745975 / 1000, 1e-9);
  close(pts[3].mbps, (745975 * 4096) / 1e6, 1e-9);
  assert.ok(pts.every((p) => p.temp_c !== null));
});

test("view 5: E18 telemetry has no OCP counter -> labelled gap, every value null, never 0", () => {
  const w = P.waSeries(series(TEL), "not advertised");
  assert.equal(w.source, "none");
  assert.ok(w.wa.every((v) => v === null));
  assert.match(w.gapLabel, /not advertised/);
});

test("view 5: counters path computes physical/host per bucket; wa_interval wins when present", () => {
  const rows = [0, 1, 2, 3].map((t) => ({ t_s: t, data_units_written: 1000 + t * 10, physical_written: t === 2 ? null : 1e9 + t * 10 * 512000 * 2.5 }));
  const w = P.waSeries(P.bucketRows(rows, "telemetry", "x"), "advertised");
  assert.equal(w.source, "counters");
  assert.equal(w.wa[0], null);
  close(w.wa[1], 2.5);
  assert.equal(w.wa[2], null, "a missing reading is a gap");
  assert.equal(w.wa[3], null);
  const wi = P.waSeries(P.bucketRows([{ t_s: 0, wa_interval: 1.8 }, { t_s: 1 }], "telemetry", "y"), "advertised");
  assert.deepEqual(wi.wa, [1.8, null]);
});

test("zoom/pan helpers stay inside the series and keep the cursor point fixed", () => {
  const z = P.zoomWindow([0, 100], 25, 0.5, 0, 100);
  close(z[1] - z[0], 50);
  close((25 - z[0]) / 50, 0.25);
  assert.deepEqual(P.panWindow([0, 50], -10, 0, 100), [0, 50]);
  assert.deepEqual(P.panWindow([0, 50], 80, 0, 100), [50, 100]);
  assert.deepEqual(P.runsOf([1, null, 2, 3, null]), [[0, 0], [2, 3]]);
  assert.deepEqual(P.niceTicks(0, 33.2, 4), [0, 10, 20, 30]);
});

test("view 4 from lines:\"sec\" + 100 ms bins (E18): 31 sec lines, partial last dropped, MB/s from bins per second", () => {
  const sec = secSeries(BINS);
  assert.equal(sec.kind, "sec");
  assert.equal(sec.total_samples, 31);
  assert.equal(P.getField(sec, "inflight").mean.at(-1), null);
  const { rows } = readRows(BINS);
  const pts = P.latPointsFromSecSeries(sec, series(BINS), 4096, P.throughputSeries(series(TEL)));
  assert.equal(pts.length, 30);
  assert.ok(pts.every((p) => p.in_flight > 30 && p.in_flight <= 32.5));
  close(pts[3].lat_us, 31033591436 / 745975 / 1000, 1e-9);
  const b3 = rows.filter((r) => r.bin >= 30 && r.bin < 40).reduce((a, r) => a + r.bytes, 0);
  close(pts[3].mbps, b3 / 1e6, 1e-6);
  // bins MB/s agrees with ops x 4 KiB for that second within 5%
  assert.ok(Math.abs(pts[3].mbps - (745975 * 4096) / 1e6) / pts[3].mbps < 0.05);
  assert.ok(pts.every((p) => p.temp_c !== null));
  // no bins: falls back to ops x bs
  const nb = P.latPointsFromSecSeries(sec, null, 4096);
  close(nb[3].mbps, (745975 * 4096) / 1e6, 1e-9);
});
test("view 4: persec.csv as the Rust writer writes it (no in_flight column) -> in-flight from iops × avg_lat_us (G2b)", () => {
  // Rows 1-3 of the Windows fixture G2b persec.csv (historical-profile-example), projected onto profile.rs per_second_csv's columns.
  const text = "t_s,fill,mbps,bytes_cum,temp_c,iops,avg_lat_us,crit_warn,media_errors_new\n1.002,1,6546.217,6560940032,28,6243.957,1215.357,0,\n2.018,1,6909.131,13582204928,27,6588.077,1208.734,0,\n3.022,1,6896.213,,27,,,0,\n";
  const [head, ...lines] = text.trim().split("\n");
  const cols = head.split(",");
  const resp = P.bucketRows(lines.map((l) => Object.fromEntries(l.split(",").map((v, i) => [cols[i], v === "" ? null : Number(v)]))), "csv", "persec.csv");
  const pts = P.latPointsFromCsv(resp);
  assert.equal(pts.length, 2, "the second without iops/latency is left out, not drawn at 0");
  close(pts[0].in_flight, (6243.957 * 1215.357) / 1e6);
  assert.ok(Math.abs(pts[0].in_flight - 7.587) < 0.01, "matches the in_flight the original file recorded");
  assert.equal(P.iopsSeries(resp).iops.mean[2], null);
});

// ---- Per-second view fixes (Linux fixture real run: tel-result.json row, its telemetry and .bins.jsonl) -------------
// Axis ends hug the data: its min..max with at most 5% of the span (plus float slack) on each side.
const hugs = (ext, values) => {
  const lo = Math.min(...values), hi = Math.max(...values), span = hi - lo;
  assert.ok(ext.min <= lo && ext.max >= hi, `${ext.min}..${ext.max} does not cover ${lo}..${hi}`);
  assert.ok(lo - ext.min <= 0.051 * span + 1e-9 && ext.max - hi <= 0.051 * span + 1e-9, `${ext.min}..${ext.max} pads more than 5% of ${lo}..${hi}`);
};
const ALLOWED = ["src/charts/perSecond.ts", "src/components/charts/PerSecondViews.tsx", "src/components/charts/SeriesChart.tsx", "src/components/charts/perSecond.css"];

test("IOPS over time: the row's .bins.jsonl gives ops / 0.1 s; a telemetry file has no IOPS of its own", () => {
  const b = P.iopsSeries(series(BINS));
  assert.equal(b.source, "bins_ops");
  close(b.iops.mean[0], 48762 / 0.1, 1e-6);
  assert.equal(P.iopsSeries(series(TEL)).source, "none");
});

test("latency vs in-flight vs MB/s: each one-second line sits at sec+0.5 and takes the mean MB/s of its ten 100 ms bins (real file 2000-4000)", () => {
  const sec = secSeries(BINS);
  const pts = P.latPointsFromSecSeries(sec, series(BINS), 4096, P.throughputSeries(series(TEL)));
  assert.equal(pts.length, 30);
  pts.forEach((p, i) => close(p.t_s, sec.t_s[i] - ((sec.t_s[i] % 1) || 0) + 0.5, 1e-9));
  assert.ok(pts.every((p) => p.mbps >= 2000 && p.mbps <= 4000), pts.map((p) => p.mbps.toFixed(0)).join(","));
  const { rows } = readRows(BINS);
  pts.forEach((p) => {
    const s0 = Math.floor(p.t_s);
    const bins = rows.filter((r) => r.t_s >= s0 - 1e-9 && r.t_s < s0 + 1 - 1e-9);
    assert.equal(bins.length, 10, `ten bins in second ${s0}`);
    close(p.mbps, bins.reduce((a, r) => a + r.bytes, 0) / 10 / 0.1 / 1e6, 1e-6);
  });
  hugs(P.axisExtent(pts.map((p) => p.mbps), { pad: 0.05 }), pts.map((p) => p.mbps));
});

test("3D axes from the data: °C axis on the real telemetry is 25..37 and never below 20; log latency axis spans decades", () => {
  const s = P.throughputSeries(series(TEL));
  const temps = P.pathSegments(s).flat().map((p) => p.y);
  const ey = P.axisExtent(temps, { pad: 0.05 });
  assert.ok(ey.min >= 20, `°C axis min ${ey.min}`);
  hugs(ey, temps);
  const sec = secSeries(BINS);
  const lat = P.latPointsFromSecSeries(sec, series(BINS), 4096, s).map((p) => p.lat_us);
  const ez = P.axisExtent(lat, { log: true });
  assert.ok(ez.min <= Math.min(...lat) && ez.max >= Math.max(...lat));
  assert.ok(Math.log10(ez.min) % 1 === 0 && Math.log10(ez.max) % 1 === 0, "whole decades");
});

test("latency buckets heat map: y ticks are 10, 20, 50 ... 500 µs, 1 ms and so on (not bucket indices)", () => {
  assert.deepEqual(P.latTicksUs(Math.log2(8) * 8, Math.log2(1100) * 8), [10, 20, 50, 100, 200, 500, 1000]);
  assert.equal(P.latTickLabel(10), "10 µs");
  assert.equal(P.latTickLabel(1000), "1 ms");
  assert.equal(P.latTickLabel(50000), "50 ms");
  const h = P.latHeat(P.secLinesFromText(readFileSync(new URL(BINS, dir), "utf8")));
  const ticks = P.latTicksUs(h.rows[0], h.rows.at(-1) + 1);
  assert.ok(ticks.length >= 2 && ticks.every((us) => P.LAT_TICKS_US.includes(us)), ticks.join(","));
  assert.ok(!ticks.includes(38) && !ticks.includes(140) && !ticks.includes(512));
});

test("no sideways scroll bar in the per-second views: no scrollbar-width, scrollbar-color or overflow-x: scroll", () => {
  for (const f of ALLOWED) {
    const text = readFileSync(new URL(`../../${f}`, import.meta.url), "utf8");
    assert.doesNotMatch(text, /scrollbar-width|scrollbar-color/, f);
    assert.doesNotMatch(text, /overflow-x:\s*scroll/, f);
  }
});

test("tab buttons: exactly one is pressed (aria-pressed) and the active style is keyed on it, not on the primary class", () => {
  const tsx = readFileSync(new URL("../../src/components/charts/PerSecondViews.tsx", import.meta.url), "utf8");
  assert.match(tsx, /aria-pressed=\{view === v\.id\}/);
  assert.doesNotMatch(tsx, /"primary" : ""/);
  const css = readFileSync(new URL("../../src/components/charts/perSecond.css", import.meta.url), "utf8");
  assert.match(css, /\.ps-tab\[aria-pressed="true"\]/);
});

test("3D axis ranges hug the real fixture: MB/s, in-flight, latency and °C within the data plus 5% padding", () => {
  const sec = secSeries(BINS);
  const s = P.throughputSeries(series(TEL));
  const pts = P.latPointsFromSecSeries(sec, series(BINS), 4096, s);
  hugs(P.axisExtent(pts.map((p) => p.mbps), { pad: 0.05 }), pts.map((p) => p.mbps));
  hugs(P.axisExtent(pts.map((p) => p.in_flight), { pad: 0.05 }), pts.map((p) => p.in_flight));
  const ez = P.axisExtent(pts.map((p) => p.lat_us), { log: true, pad: 0.05 });
  assert.ok(ez.min <= Math.min(...pts.map((p) => p.lat_us)) && ez.max >= Math.max(...pts.map((p) => p.lat_us)));
  const seg = P.pathSegments(s).flat();
  hugs(P.axisExtent(seg.map((p) => p.y), { pad: 0.05 }), seg.map((p) => p.y));
  assert.ok(P.axisExtent(seg.map((p) => p.y), { pad: 0.05 }).min >= 20);
});
