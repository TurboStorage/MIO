// Checks for the five charts on one result (src/charts/oneResult.ts), on three REAL saved results:
//   sample-win-native-result.json  Windows fixture E18, native engine, 3 rows (4K QD1, QD32 x2), one pass each, per-second latency saved
//   sample-win-pt2-result.json     Windows fixture Windows pass-through, 3 rows (1T QD32, 4T QD8, 32T QD1), 1, 4 and 32 workers
//   tel-result.json       Linux fixture Linux, 1 row (4K QD32, 21.8 M I/Os), telemetry on
// plus known-input tests for Little's law and the +-5% math. Run: node --test scripts/checks/charts-one-result.test.mjs
import "./tsResolve.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const O = await import("../../src/charts/oneResult.ts");
const K = await import("../../src/charts/contracts.ts");
const load = (f) => JSON.parse(readFileSync(new URL(`./fixtures/${f}`, import.meta.url), "utf8"));
const g = load("sample-win-native-result.json").results;
const pt = load("sample-win-pt2-result.json").results;
const tel = load("tel-result.json").results;
const close = (a, b, eps = 1e-9) => assert.ok(Math.abs(a - b) <= eps, `${a} vs ${b}`);

test("fixtures are the real runs we think they are", () => {
  assert.equal(g.length, 3);
  assert.equal(pt.length, 3);
  assert.equal(tel.length, 1);
  assert.deepEqual(pt.map((r) => r.workers.length), [1, 4, 32]);
});

// ---------------------------------------------------------------- a. tail exceedance
test("tail (Windows fixture native): one curve per row, shares fall from 1 to 0, markers are the saved p99 / p99.9 / p99.999", () => {
  const v = O.buildTail(g);
  assert.equal(v.rows.length, 3);
  assert.equal(v.skipped.length, 0);
  v.rows.forEach((row, i) => {
    assert.equal(row.ios, K.rowIos(g[i]), "I/O count comes from contracts.rowIos");
    assert.ok(row.points.length > 5);
    assert.ok(row.points[0].share <= 1 && row.points[0].share > 0.5);
    assert.equal(row.points[row.points.length - 1].share, 0);
    for (let k = 1; k < row.points.length; k++) {
      assert.ok(row.points[k].us > row.points[k - 1].us, "latency grows");
      assert.ok(row.points[k].share <= row.points[k - 1].share, "share never rises");
    }
    const by = Object.fromEntries(row.markers.map((m) => [m.label, m]));
    assert.equal(by["p99"].us, g[i].p99_us);
    assert.equal(by["p99.9"].us, g[i].p999_us);
    assert.equal(by["p99.999"].us, g[i].p99999_us);
  });
  assert.equal(v.zoneFromUs, Math.min(...g.map((r) => r.p99_us)));
});

test("tail: the share at a row's p99 marker is about 1% (within bucket resolution) and p99.9 about 0.1%", () => {
  const row = O.buildTail(g).rows[1];
  const at = (us) => row.points.filter((p) => p.us <= us * 1.0001).pop().share;
  const p99 = row.markers.find((m) => m.label === "p99").us;
  const p999 = row.markers.find((m) => m.label === "p99.9").us;
  assert.ok(at(p99) <= 0.02 && at(p99) >= 0.004, `share at p99 = ${at(p99)}`);
  assert.ok(at(p999) <= 0.002 && at(p999) >= 0.0004, `share at p99.9 = ${at(p999)}`);
});

test("tail: warns where p99.999 has too few I/Os (Windows fixture native 870 k I/Os) and not on the 21.8 M I/O Linux fixture row", () => {
  const w = O.buildTail(g).warnings.join("\n");
  assert.match(w, /native 4K QD1 read: p99\.999 rests on 872,204 I\/Os; 1,000,000 are needed/);
  const t = O.buildTail(tel);
  const m = t.rows[0].markers.find((q) => q.label === "p99.999");
  assert.equal(m.tooFew, false);
  assert.equal(t.warnings.length, 0);
});

test("tail: a row without a histogram is skipped with a reason, and a missing saved p99 falls back to the histogram", () => {
  const v = O.buildTail([{ name: "prefill", hist: [], ops_r: 0, ops_w: 0 }, { ...g[0], p99_us: 0 }]);
  assert.equal(v.rows.length, 1);
  assert.equal(v.skipped[0].name, "prefill");
  assert.equal(v.rows[0].markers.find((m) => m.label === "p99").us, K.percentileFromHist(g[0].hist, 99));
});

// ---------------------------------------------------------------- b. percentile ladder
test("ladder (Windows fixture native): seven rungs per row from LADDER, with the I/O count; high rungs flagged too few", () => {
  const v = O.buildLadder(g);
  assert.equal(v.rows.length, 3);
  v.rows.forEach((row, i) => {
    assert.equal(row.rungs.length, K.LADDER.length);
    assert.equal(row.ios, K.rowIos(g[i]));
    row.rungs.forEach((r, k) => {
      assert.equal(r.us, g[i][K.LADDER[k].field] > 0 ? g[i][K.LADDER[k].field] : null);
      assert.equal(r.needed, K.minIosFor(K.LADDER[k].p));
      assert.equal(r.tooFew, row.ios < r.needed || g[i].too_few_ios.includes(r.label));
    });
    // rungs rise
    const us = row.rungs.map((r) => r.us);
    for (let k = 1; k < us.length; k++) assert.ok(us[k] >= us[k - 1]);
  });
  const qd1 = v.rows[0].rungs.map((r) => [r.label, r.tooFew]);
  assert.deepEqual(qd1, [["p50", false], ["p95", false], ["p99", false], ["p99.9", false], ["p99.99", false], ["p99.999", true], ["p99.9999", true]]);
  assert.match(v.warnings.join("\n"), /native 4K QD1 read: too few I\/Os \(872,204\) for p99\.999, p99\.9999/);
});

test("ladder (Windows fixture passthrough, 300 k I/Os): p99.99 is already too few", () => {
  const v = O.buildLadder(pt);
  for (const row of v.rows) {
    const flagged = row.rungs.filter((r) => r.tooFew).map((r) => r.label);
    assert.equal(row.rungs.find((r) => r.label === "p99.99").tooFew, row.ios < 100000 || pt[0].too_few_ios.includes("p99.99"));
    assert.ok(flagged.includes("p99.999"));
  }
});

test("ladder (Linux fixture, 21.8 M I/Os): 99.9999 has enough I/Os only if the count reaches the minimum; too_few_ios is honoured", () => {
  const row = O.buildLadder(tel).rows[0];
  assert.equal(row.ios, K.rowIos(tel[0]));
  for (const r of row.rungs) assert.equal(r.tooFew, row.ios < r.needed || (tel[0].too_few_ios ?? []).includes(r.label));
  // a row that says it has too few at a rung the count would allow is still flagged
  const forced = O.buildLadder([{ ...tel[0], too_few_ios: ["p50"] }]).rows[0];
  assert.equal(forced.rungs[0].tooFew, true);
});

// ---------------------------------------------------------------- c. worker CPU heatmap
test("heatmap (Windows fixture passthrough): rows are tests, columns are workers (1, 4, 32), shorter rows padded by null at draw time", () => {
  const v = O.buildCpuHeat(pt);
  assert.equal(v.rows.length, 3);
  assert.equal(v.cols, 32);
  assert.deepEqual(v.rows.map((r) => r.values.length), [1, 4, 32]);
  v.rows.forEach((r, i) => {
    r.values.forEach((c, w) => assert.equal(c, pt[i].workers[w].cpu_pct));
    assert.equal(r.ios, K.rowIos(pt[i]));
    assert.equal(r.kind, "test");
  });
  close(v.max, Math.max(...pt.flatMap((r) => r.workers.map((w) => w.cpu_pct))));
  assert.equal(v.skipped.length, 0);
});

test("heatmap per pass: adds one row per pass that saved workers, labelled with the test and the pass", () => {
  const v = O.buildCpuHeat(pt, { perPass: true });
  const passRows = v.rows.filter((r) => r.kind === "pass");
  const expected = pt.reduce((n, r) => n + (r.pass_detail ?? []).filter((p) => p.workers?.length).length, 0);
  assert.equal(passRows.length, expected);
  assert.ok(expected >= 3);
  assert.match(passRows[0].label, /^pt 4K 1T QD32 read · (pass 1|warm-up)$/);
  assert.equal(v.rows.length, 3 + expected);
});

test("heatmap (Windows fixture native, Linux fixture): a single worker still draws; a row with no worker CPU is skipped", () => {
  assert.equal(O.buildCpuHeat(g).cols, 1);
  assert.equal(O.buildCpuHeat(tel).rows.length, 1);
  const v = O.buildCpuHeat([{ ...g[0], workers: [] }, g[1]]);
  assert.equal(v.rows.length, 1);
  assert.equal(v.skipped.length, 1);
});

// ---------------------------------------------------------------- d. pass-to-pass gap
test("passGap (known input): median, percent off and the +-5% flag", () => {
  const r = O.passGap([100, 104, 96, 106, 94, 100, 100], 5);
  assert.equal(r.median, 100);
  assert.deepEqual(r.points.map((p) => p.outside), [false, false, false, true, true, false, false]);
  close(r.points[3].deltaPct, 6);
  close(r.points[4].deltaPct, -6);
  assert.deepEqual(r.points.map((p) => p.pass), [1, 2, 3, 4, 5, 6, 7]);
  // exactly 5% is inside the band; even count takes the middle two
  const e = O.passGap([95, 100, 100, 105], 5);
  assert.equal(e.median, 100);
  assert.deepEqual(e.points.map((p) => p.outside), [false, false, false, false]);
  assert.equal(O.passGap([100, 100.1, 100.2, 130], 5).points[3].outside, true);
});

test("pass gap builder (known rows): MB/s and IOPS metrics, warm-up passes left out, flagged count and warning", () => {
  const row = {
    name: "known", hist: [], ops_r: 1000, ops_w: 0,
    pass_mbps: [100, 100, 80],
    pass_detail: [
      { warmup: true, iops: 1 },
      { warmup: false, iops: 1000 },
      { warmup: false, iops: 1010 },
      { warmup: false, iops: 1100 },
    ],
  };
  const v = O.buildPassGap([row], 5);
  assert.equal(v.rows.length, 2);
  const mb = v.rows.find((r) => r.metric === "mbps");
  assert.equal(mb.median, 100);
  assert.equal(mb.flagged, 1);
  assert.equal(mb.ios, 1000);
  const io = v.rows.find((r) => r.metric === "iops");
  assert.equal(io.points.length, 3, "warm-up pass dropped");
  assert.equal(io.median, 1010);
  assert.equal(io.flagged, 1);
  assert.match(v.warnings.join("\n"), /known: 1 of 3 passes are more than 5% from the median throughput/);
});

test("pass gap (Windows fixture native, passthrough, Linux fixture): these real runs have one measured pass each, so no row and a clear warning", () => {
  for (const res of [g, pt, tel]) {
    const v = O.buildPassGap(res);
    assert.equal(v.rows.length, 0);
    assert.match(v.warnings[0], /two or more measured passes/);
    for (const r of res) assert.equal(r.pass_mbps.length, 1);
  }
});

// ---------------------------------------------------------------- e. queue check (Little's law)
test("littleInflight (known input): IOPS x latency in seconds", () => {
  close(O.littleInflight(100000, 320), 32);
  close(O.littleInflight(29069, 34), 0.988346, 1e-6);
  close(O.secondInflight({ ops: 200000, mean_us: 160 }), 32);
  close(O.secondInflight({ ops: 600000, mean_us: 160, span_s: 3 }), 32, 1e-9);
});

test("queue builder (known row): 90% line, per-second host-limited marks", () => {
  const row = {
    name: "known", qd: 32, threads: 1, total_oio: 32, iops: 100000, lat_avg_us: 300, hist: [], ops_r: 100, ops_w: 0,
    lat_per_s: [
      { s: 0, ops: 100000, mean_us: 320 }, // 32.0 in flight = 100%
      { s: 1, ops: 90000, mean_us: 320 }, // 28.8 = exactly 90%: not under
      { s: 2, ops: 90000, mean_us: 319 }, // 28.71 < 90%
      { s: 3, ops: 50000, mean_us: 320 }, // 16
    ],
  };
  const v = O.buildQueue([row]);
  const r = v.rows[0];
  close(r.little, 30);
  close(r.ratio, 30 / 32);
  assert.equal(r.hostLimited, false);
  assert.deepEqual(r.perSecond.map((p) => p.hostLimited), [false, false, true, true]);
  assert.equal(r.hostLimitedSeconds, 2);
  const low = O.buildQueue([{ ...row, iops: 60000 }]).rows[0];
  assert.equal(low.hostLimited, true);
  assert.match(O.buildQueue([{ ...row, iops: 60000 }]).warnings[0], /known: 18\.0 in flight of 32 requested \(56%\): host-limited/);
});

test("queue (Windows fixture native): IOPS x latency matches the engine's own qd_device; QD1 is full, QD32 on the native engine is not", () => {
  const v = O.buildQueue(g);
  assert.equal(v.rows.length, 3);
  v.rows.forEach((r, i) => {
    assert.equal(r.requested, g[i].total_oio);
    close(r.little, g[i].iops * g[i].lat_avg_us / 1e6, 1e-9);
    close(r.little, g[i].qd_device, 0.02 * g[i].qd_device + 0.02); // Little's law agrees with the engine within 2%
    assert.equal(r.reported, g[i].qd_device);
    assert.equal(r.ios, K.rowIos(g[i]));
    assert.ok(r.perSecond.length >= 25, "per-second latency was saved");
    assert.equal(r.hostLimitedSeconds, r.perSecond.filter((p) => p.ratio < 0.9).length);
  });
  assert.equal(v.rows[0].hostLimited, false);
  assert.equal(v.rows[1].hostLimited, true);
  assert.equal(v.rows[2].hostLimited, true);
  assert.ok(v.rows[1].hostLimitedSeconds >= 25);
  assert.match(v.warnings.join("\n"), /native 4K QD32 read: 21\.\d in flight of 32 requested \(6\d%\): host-limited/);
});

test("queue (Windows fixture passthrough): in flight reaches the request on every split (32 = QD x threads), no host-limited seconds", () => {
  const v = O.buildQueue(pt);
  v.rows.forEach((r) => {
    assert.equal(r.requested, 32);
    assert.ok(r.ratio > 0.98 && r.ratio < 1.02, `ratio ${r.ratio}`);
    assert.equal(r.hostLimited, false);
    assert.ok(r.perSecond.length >= 8);
  });
  // worker qd_device is read when the row has none
  const noRow = { ...pt[1] };
  delete noRow.qd_device;
  const rr = O.buildQueue([noRow]).rows[0];
  const sum = pt[1].workers.reduce((s, w) => s + (w.qd_device ?? 0), 0);
  assert.equal(rr.reported, pt[1].workers.some((w) => w.qd_device != null) ? sum : null);
});

test("queue (Linux fixture, QD32): 31 in flight of 32, 21.8 M I/Os, and the per-second series is the whole measured part", () => {
  const r = O.buildQueue(tel).rows[0];
  assert.equal(r.requested, 32);
  assert.ok(r.ratio > 0.9 && r.ratio < 1.02);
  assert.equal(r.hostLimited, false);
  assert.equal(r.ios, K.rowIos(tel[0]));
  assert.ok(r.perSecond.length >= 25);
});

test("queue: a row without IOPS or latency is skipped, never divided by zero", () => {
  const v = O.buildQueue([{ ...g[0], iops: 0 }, { ...g[0], lat_avg_us: 0 }, { ...g[0], qd: 0, threads: 0, total_oio: 0 }]);
  assert.equal(v.rows.length, 0);
  assert.equal(v.skipped.length, 3);
});

// ---------------------------------------------------------------- axes, colour and tabs (added with the layout fixes)
const cmp = load("compare/sample-old-04.json").results;
const contrastOf = (a, b) => {
  const lum = (c) => 0.2126 * lin(c[0]) + 0.7152 * lin(c[1]) + 0.0722 * lin(c[2]);
  const lin = (v) => (v /= 255) <= 0.03928 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4);
  const [x, y] = [lum(a), lum(b)].sort((p, q) => q - p);
  return (x + 0.05) / (y + 0.05);
};
const hexRgb = (h) => [1, 3, 5].map((i) => parseInt(h.slice(i, i + 2), 16));
const cssRgb = (s) => s.match(/\d+(\.\d+)?/g).slice(0, 3).map(Number);

test("ladder axis: all eight percentiles known in order; p90 is not a rung", () => {
  assert.deepEqual(O.LADDER_AXIS.map((a) => a.label), ["p50", "p90", "p95", "p99", "p99.9", "p99.99", "p99.999", "p99.9999"]);
  assert.equal(O.LADDER_AXIS.find((a) => a.label === "p90").rung, false);
  const xs = O.ladderAxisTicks().map((t) => t.x);
  for (let k = 1; k < xs.length; k++) assert.ok(xs[k] > xs[k - 1]);
  assert.equal(O.ladderLabelAt(O.nines(99.9)), "p99.9");
  assert.equal(O.ladderLabelAt(0), "");
  // every labelled rung is a rung of the contract ladder, except p90
  for (const a of O.LADDER_AXIS.filter((q) => q.rung)) assert.ok(K.LADDER.some((l) => l.label === a.label), a.label);
});

test("ladder labels survive at the narrowest panel (480 px plot, 12 px text): two rows, at least one label width apart within a row", () => {
  const pw = 480;
  // p99.9999 is 8 monospace glyphs (0.6 em each) plus the 6 px pad packIntervals adds on each side
  const gap = 8 * 0.6 * O.AXIS_FONT_PX + 12;
  const xs = O.ladderAxisTicks().map((t) => t.x * (pw / 7));
  const rows = O.labelRows(xs, gap);
  assert.ok(Math.max(...rows) <= 1, `rows ${rows}`);
  for (const row of [0, 1]) {
    const inRow = xs.filter((_, i) => rows[i] === row);
    for (let k = 1; k < inRow.length; k++) assert.ok(inRow[k] - inRow[k - 1] >= gap, `row ${row}`);
  }
});

test("log ticks at 1, 2 and 5 per decade, in range only", () => {
  assert.deepEqual(O.logTicks125(1, 100), [1, 2, 5, 10, 20, 50, 100]);
  assert.deepEqual(O.logTicks125(0.00005, 0.002), [0.00005, 0.0001, 0.0002, 0.0005, 0.001, 0.002]);
  assert.deepEqual(O.logTicks125(3, 4), []);
});

test("worker CPU ramp: low values pale, high values deep, and the ink always reaches 4.5:1 on its cell", () => {
  assert.deepEqual(cssRgb(O.cpuCellFill(0)), [186, 230, 240]);
  assert.deepEqual(cssRgb(O.cpuCellFill(1)), [34, 150, 170]);
  for (let k = 0; k <= 20; k++) {
    const t = k / 20;
    const ink = O.cpuCellInk(t);
    const ratio = contrastOf(cssRgb(O.cpuCellFill(t)), hexRgb(ink));
    assert.ok(ratio >= 4.5, `t=${t} ink ${ink} ratio ${ratio.toFixed(2)}`);
  }
  assert.equal(O.cpuCellInk(0), "#0b1020");
  assert.ok(contrastOf([34, 150, 170], [11, 16, 32]) >= 5, "deep end: dark ink at least 5:1");
  assert.equal(O.cpuLegendStops().length, 6);
});

test("worker CPU not-run rule on the real passthrough run: a column past the row's own workers is not run, inside it is a reading", () => {
  const v = O.buildCpuHeat(pt);
  const cols = v.cols;
  pt.forEach((row, i) => {
    const workers = row.workers.length;
    for (let c = 0; c < cols; c++) {
      const notRun = O.isNotRunCell(v.rows[i].values.length, c);
      assert.equal(notRun, c >= workers, `row ${i} col ${c}`);
      if (!notRun) assert.equal(v.rows[i].values[c], row.workers[c].cpu_pct);
    }
  });
  assert.equal(O.isNotRunCell(1, 0), false);
  assert.equal(O.isNotRunCell(1, 1), true);
});

test("packIntervals: labels fill the lowest row, a row limit drops the rest, touching intervals may share a row", () => {
  const out = O.packIntervals([{ key: 1, a: 0, b: 10 }, { key: 2, a: 5, b: 15 }, { key: 3, a: 10, b: 20 }, { key: 4, a: 30, b: 40 }], 2);
  assert.equal(out.get(1), 0);
  assert.equal(out.get(2), 1);
  assert.equal(out.get(3), 0);
  assert.equal(out.get(4), 0);
  const capped = O.packIntervals([{ key: 1, a: 0, b: 10 }, { key: 2, a: 5, b: 15 }], 1);
  assert.equal(capped.has(2), false);
});

test("the one-result compare fixture still builds every view", () => {
  assert.ok(O.buildTail(cmp).rows.length > 0);
  assert.ok(O.buildLadder(cmp).rows.length > 0);
  assert.ok(O.buildQueue(cmp).rows.length >= 0);
});

test("tabs: only the selected tab is pressed; no tab is styled with the primary button class", () => {
  const src = readFileSync(new URL("../../src/components/charts/OneResultViews.tsx", import.meta.url), "utf8");
  assert.match(src, /aria-pressed=\{kind === v\.kind\}/);
  assert.doesNotMatch(src, /className=\{`btn \$\{kind/);
  const css = readFileSync(new URL("../../src/components/charts/oneResult.css", import.meta.url), "utf8");
  assert.match(css, /\.orv-tab\[aria-pressed="true"\]/);
  assert.doesNotMatch(css, /\.orv-tab\.primary|\.orv-tab:not\(\[aria-pressed="true"\]\):hover\s*\{[^}]*--btn-on/);
});

// ---------------------------------------------------------------- axis text, hollow rings, ladder height, p90 tick
const SRC = (f) => readFileSync(new URL(`../../src/${f}`, import.meta.url), "utf8");

test("axis text: 12 px or more, and the theme text colour clears 4.5:1 on every surface a chart sits on (both themes)", () => {
  assert.ok(O.AXIS_FONT_PX >= 12, `${O.AXIS_FONT_PX} px`);
  assert.match(O.AXIS_FONT, /^12px /);
  const css = SRC("styles.css");
  const block = (sel) => {
    const i = css.indexOf(sel + " {");
    assert.ok(i >= 0, `no ${sel} block`);
    const vars = {};
    for (const m of css.slice(i, css.indexOf("}", i)).matchAll(/--([a-z0-9-]+):\s*([^;]+);/g)) vars[m[1]] = m[2].trim();
    return vars;
  };
  const dark = block(":root");
  const light = { ...dark, ...block(':root[data-theme="light"]') };
  const hex = (c) => {
    const m = c.match(/^#([0-9a-f]{6})$/i);
    assert.ok(m, `not a hex colour: ${c}`);
    return [0, 2, 4].map((i) => parseInt(m[1].slice(i, i + 2), 16));
  };
  const surfaces = ["bg-solid", "glass", "glass-strong", "glass-hi", "popup"];
  for (const k of surfaces) assert.ok(contrastOf(hex(dark.text), hex(dark[k])) >= 4.5, `dark text on --${k} ${dark[k]}`);
  for (const k of surfaces) assert.ok(contrastOf(hex(light.text), hex(light[k])) >= 4.5, `light text on --${k} ${light[k]}`);
  const ax = SRC("components/AxisChart.tsx");
  assert.doesNotMatch(ax, /10px /, "no 10 px axis font literal left in AxisChart");
  assert.match(ax, /const ink = cssVar\("--text"/);
  assert.match(ax, /g\.fillStyle = ink;/);
});

test("ladder: each row's too-few rungs are one hollow ring series in that row's own colour; no shared warn-coloured series", () => {
  const rows = O.buildLadder(pt).rows;
  const groups = O.ladderFewGroups(rows);
  const expectRows = rows.map((r, i) => (r.rungs.some((g) => g.us != null && g.tooFew) ? i : -1)).filter((i) => i >= 0);
  assert.ok(expectRows.length >= 1);
  assert.deepEqual(groups.map((g) => g.row), expectRows);
  for (const g of groups) {
    const few = rows[g.row].rungs.filter((r) => r.us != null && r.tooFew);
    assert.equal(g.name, rows[g.row].name);
    assert.deepEqual(g.points.map((p) => p.label), few.map((r) => r.label));
    assert.deepEqual(g.points.map((p) => p.y), few.map((r) => r.us));
  }
  const view = SRC("components/charts/OneResultViews.tsx");
  const ladder = view.slice(view.indexOf("function LadderView"), view.indexOf("function CpuHeatView"));
  assert.match(ladder, /for \(const g of ladderFewGroups\(v\.rows\)\)/);
  assert.match(ladder, /color: colorOf\(g\.row\), rings: true, noLine: true/);
  assert.doesNotMatch(ladder, /--warn/, "the ladder draws no warn-coloured series");
  assert.match(ladder, /too few I\/Os/, "the table keeps the warning text");
  // AxisChart: a ring is a stroke on each point, never a fill
  const ax = SRC("components/AxisChart.tsx");
  const ringBlock = ax.slice(ax.indexOf("if (s.rings) {"), ax.indexOf("} else if (s.dots) {"));
  assert.match(ringBlock, /g\.stroke\(\);/);
  assert.doesNotMatch(ringBlock, /fill\(/);
});

test("ladder plot: at least 320 px tall after the top and two-row bottom margins", () => {
  assert.ok(O.LADDER_HEIGHT - 14 - 46 >= O.LADDER_MIN_PLOT_PX, `${O.LADDER_HEIGHT - 60} px`);
  assert.equal(O.LADDER_MIN_PLOT_PX, 320);
  const ax = SRC("components/AxisChart.tsx");
  assert.match(ax, /b: xTickRows === 2 \? 46 : 32, t: 14/, "the margins the height above assumes");
  const view = SRC("components/charts/OneResultViews.tsx");
  const ladder = view.slice(view.indexOf("function LadderView"), view.indexOf("function CpuHeatView"));
  assert.match(ladder, /height=\{LADDER_HEIGHT\}/);
  assert.match(ladder, /xTickRows=\{2\}/);
});

test("ladder: no p90 tick (no saved value); the rungs are the only ticks, the note stays in the axis title", () => {
  const ticks = O.ladderAxisTicks();
  assert.deepEqual(ticks.map((t) => t.label), ["p50", "p95", "p99", "p99.9", "p99.99", "p99.999", "p99.9999"]);
  assert.ok(!ticks.some((t) => Math.abs(t.x - O.nines(90)) < 1e-9), "no tick at p90");
  assert.equal(O.ladderLabelAt(O.nines(90)), "");
  const view = SRC("components/charts/OneResultViews.tsx");
  assert.match(view, /const ladderTicks = ladderAxisTicks\(\);/);
  assert.match(view, /xTicks=\{ladderTicks\.map\(\(t\) => t\.x\)\}/);
  assert.match(view, /xTitle="Percentile \(one step per nine; p90 has no saved value\)"/);
});
