import "./tsResolve.mjs";
import assert from "node:assert/strict";
import test from "node:test";
import { readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import path from "node:path";
import { pathToFileURL } from "node:url";

// Data-prep for the PTS report plots (src/components/charts/viz/pts/ptsVizData.ts): each plot is built from report
// fields only, a missing input is a gap (never zero), and the steady-state verdict follows SNIA PTS 2.0.2 clause 2.1.24.
const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, "../../src/components/charts/viz/pts");
const v = await import(pathToFileURL(path.resolve(root, "ptsVizData.ts")).href);
const fixture = JSON.parse(await readFile(path.resolve(root, "fixtures/pts-report.fixture.json"), "utf8"));

const bare = (r) => {
  const { wsat_minute_bytes, pts_histograms, pts_oio_curve, pts_iops_markers, ...rest } = r;
  return rest;
};

// Engine-shaped HIR and XSR reports: the series names pts.rs run_hir and run_xsr record.
const samples = (rows) => rows.map(([elapsed_s, iops, mb_s = 0]) => ({ elapsed_s, iops, mb_s, avg_latency_us: 100, max_latency_us: 900 }));
const hirReport = (window = { first_round: 1, last_round: 5, mean: 50000, range_pct: 0, slope_pct: 0, steady: true }) => ({
  ...bare(fixture),
  test: "Host Idle Recovery",
  tracked: [{ name: "HIR pre-conditioning", read_pct: 0, bs: 4096, rounds: [50000, 50000, 50000, 50000, 50000], window }],
  series: [
    { name: "HIR pre-conditioning", samples: samples([[60, 50000], [120, 50000]]) },
    { name: "WS1 write bursts", samples: samples([[125, 55000], [135, 56000], [145, 57000]]) },
    { name: "WS1 return to baseline", samples: samples([[150, 54000], [155, 51000], [160, 50000], [165, 50000]]) },
    { name: "WS2 write bursts", samples: samples([[200, 70000], [215, 72000]]) },
    { name: "WS2 return to baseline", samples: samples([[220, 60000], [225, 50000]]) },
  ],
});
const xsrReport = () => ({
  ...bare(fixture),
  test: "Cross Stimulus Recovery",
  series: fixture.xsr_segments.map((g, i) => ({
    name: g.name,
    samples: samples(Array.from({ length: g.minutes }, (_, m) => [(i * 10 + m + 1) * 60, 0, g.peak_mb_s - (g.minutes - 1 - m) * 10])),
  })),
});

test("steady-state window statistics match the hand computation and the stats.rs rule", () => {
  // Five values with mean 100, range 4 (4%), exact slope 1 per round: fit span 4 over mean 100 = 4%.
  const s = v.steadyWindowStats([98, 99, 100, 101, 102]);
  assert.ok(Math.abs(s.mean - 100) < 1e-9);
  assert.ok(Math.abs(s.rangePct - 4) < 1e-9);
  assert.ok(Math.abs(s.slopePct - 4) < 1e-9);
  assert.equal(s.steady, true);
  assert.ok(Math.abs(s.correlation - 1) < 1e-9);
  // A 25% swing fails the 20% range limit; a 15% trend fails the 10% slope limit.
  assert.equal(v.steadyWindowStats([80, 100, 120, 100, 100]).rangePass, false);
  const trend = v.steadyWindowStats([100, 107.5, 115, 122.5, 130]);
  assert.equal(trend.slopePass, false);
  assert.equal(trend.steady, false);
  // Only the last five values count: earlier rounds do not change the verdict.
  assert.equal(v.steadyWindowStats([1, 500, 98, 99, 100, 101, 102]).steady, true);
  assert.equal(v.steadyWindowStats([1, 2, 3]), null);
});

test("steady-state plot: band is 20% of the mean, fit line spans the window, verdict agrees with the report", () => {
  const r = { ...bare(fixture), tracked: [{ name: "t", read_pct: 0, bs: 4096, rounds: [1, 2, 98, 99, 100, 101, 102], window: { first_round: 3, last_round: 7, mean: 100, range_pct: 4, slope_pct: 4, steady: true } }] };
  const p = v.steadyStatePlot(r);
  assert.equal(p.status, "ok");
  assert.equal(p.data.windowFirst, 3);
  assert.equal(p.data.windowLast, 7);
  assert.ok(Math.abs(p.data.band.hi - 110) < 1e-9 && Math.abs(p.data.band.lo - 90) < 1e-9);
  assert.equal(p.data.rounds.length, 7);
  assert.equal(p.data.consistent, true);
  assert.equal(p.data.steady, true);
  // A disagreement with the engine's own verdict is flagged, not hidden.
  r.tracked[0].window.steady = false;
  assert.equal(v.steadyStatePlot(r).data.consistent, false);
});

test("steady-state plot is a gap with fewer than five rounds", () => {
  const r = { ...bare(fixture), tracked: [{ name: "t", read_pct: 0, bs: 4096, rounds: [1, 2, 3], window: null }] };
  const p = v.steadyStatePlot(r);
  assert.equal(p.status, "gap");
  assert.match(p.reason, /needs 5/);
});

test("IOPS 3D: each element is the average of the window's five rounds; unmeasured elements are gaps", () => {
  const p = v.iops3DPlot(bare(fixture));
  assert.equal(p.status, "ok");
  assert.deepEqual(p.data.mixes, [0, 70, 100]);
  assert.deepEqual(p.data.sizes, [4096, 131072, 1048576]);
  assert.equal(p.data.window[0], 4);
  assert.equal(p.data.window[1], 8);
  const c = p.data.cells.find((x) => x.read_pct === 70 && x.bs === 131072);
  const expected = fixture.rounds.slice(3, 8).reduce((a, round) => a + round.find((x) => x.read_pct === 70 && x.bs === 131072).iops, 0) / 5;
  assert.ok(Math.abs(c.iops - expected) < 1e-9);
  assert.equal(c.rounds, 5);
  // Drop one element from every window round: that element becomes a gap, not zero.
  const holed = { ...bare(fixture), rounds: fixture.rounds.map((round) => round.filter((x) => !(x.read_pct === 70 && x.bs === 131072))) };
  const h = v.iops3DPlot(holed).data.cells.find((x) => x.read_pct === 70 && x.bs === 131072);
  assert.equal(h.iops, null);
  assert.equal(h.rounds, 0);
});

test("IOPS 3D without a measurement window is a gap", () => {
  assert.equal(v.iops3DPlot({ ...bare(fixture), measurement_window: null }).status, "gap");
});

test("isometric box: top face has four corners at the top height; visible faces are three", () => {
  const b = v.isoBox(0, 1, 0, 1, 0, 2);
  assert.equal(b.top.length, 4);
  // Top corners in order (x0,y0), (x1,y0), (x1,y1), (x0,y1), all at z = 2.
  const expectTop = [v.isoProject(0, 0, 2), v.isoProject(1, 0, 2), v.isoProject(1, 1, 2), v.isoProject(0, 1, 2)];
  b.top.forEach((p, i) => {
    assert.ok(Math.abs(p.x - expectTop[i].x) < 1e-9 && Math.abs(p.y - expectTop[i].y) < 1e-9);
  });
  // Lifting by z moves a point straight up the screen by the same amount.
  assert.ok(Math.abs(v.isoProject(1, 1, 2).y - v.isoProject(1, 1, 0).y + 2) < 1e-9);
  assert.equal(b.sideX.length, 4);
  assert.equal(b.sideY.length, 4);
});

test("WSAT IOPS v Time uses every logged minute; TGBW and drive writes need wsat_minute_bytes", () => {
  const t = v.wsatIopsVsTime(fixture);
  assert.equal(t.status, "ok");
  assert.equal(t.data.length, fixture.wsat_minutes.length);
  assert.equal(t.data[0].x, 1);
  const none = v.wsatIopsVsWritten(bare(fixture), "tgbw");
  assert.equal(none.status, "gap");
  assert.match(none.reason, /wsat_minute_bytes/);
  const tgbw = v.wsatIopsVsWritten(fixture, "tgbw");
  assert.equal(tgbw.status, "ok");
  assert.ok(Math.abs(tgbw.data[tgbw.data.length - 1].x - fixture.wsat_minute_bytes.at(-1) / 1e9) < 1e-9);
  const dw = v.wsatIopsVsWritten(fixture, "drive_writes");
  assert.ok(Math.abs(dw.data[0].x - fixture.wsat_minute_bytes[0] / fixture.user_capacity_bytes) < 1e-12);
  const mismatch = v.wsatIopsVsWritten({ ...fixture, wsat_minute_bytes: [1, 2] }, "tgbw");
  assert.equal(mismatch.status, "gap");
});

test("HIR curves: one per wait state from the engine's series, burst and return means against the baseline", () => {
  const p = v.hirCurves(hirReport());
  assert.equal(p.status, "ok");
  assert.equal(p.data.baselineMean, 50000, "the pre-conditioning steady-state window mean");
  assert.deepEqual(p.data.curves.map((c) => c.name), ["WS1", "WS2"], "pre-conditioning is not a wait-state curve");
  assert.equal(p.data.curves[0].points.length, 7, "bursts, then the return-to-baseline bursts");
  assert.equal(p.data.curves[0].burstMeanIops, 56000);
  assert.equal(p.data.curves[0].returnMeanIops, 51250);
  assert.equal(p.data.curves[1].burstMeanIops, 71000, "longer idle, faster bursts");
  assert.equal(p.data.pre.length, 2, "pre-conditioning samples for plot 11-1");
  assert.match(p.takeaway, /112% \(WS1\) to 142% \(WS2\) of the baseline/);
  assert.equal(v.hirCurves(fixture).status, "gap", "a report with no wait-state series is a gap");
});

test("HIR without a steady-state window has curves and means but no baseline", () => {
  const p = v.hirCurves(hirReport(null));
  assert.equal(p.data.baselineMean, null);
  assert.equal(p.data.curves[0].burstMeanIops, 56000);
  assert.match(p.takeaway, /no baseline/);
});

test("XSR timeline lays segments end to end and places the BW-recovery marker after segment two", () => {
  const p = v.xsrTimeline(xsrReport());
  assert.equal(p.status, "ok");
  assert.deepEqual(p.data.segments.map((s) => [s.startMin, s.endMin]), [[0, 10], [10, 20], [20, 30]]);
  assert.ok(Math.abs(p.data.bwRecovery.atMin - (20 + 212 / 60)) < 1e-9);
  assert.deepEqual(p.data.series.map((s) => s.name), fixture.xsr_segments.map((g) => g.name), "the engine names each series after its segment");
  assert.equal(v.xsrTimeline(fixture).data.series.length, 0, "a series that is not a segment is not drawn");
  const noRec = v.xsrTimeline({ ...bare(fixture), bw_recovery_secs: null });
  assert.equal(noRec.data.bwRecovery, null);
});

test("PTS speeds are bytes per second in the engine report and the XSR plot shows MB/s", () => {
  const rep = xsrReport();
  const p = v.xsrTimeline(rep);
  assert.equal(p.data.segments[0].peakMbS, fixture.xsr_segments[0].peak_mb_s / 1e6, "peak_mb_s is bytes per second");
  const sorted = [...rep.series[0].samples].sort((a, b) => a.elapsed_s - b.elapsed_s);
  assert.deepEqual(p.data.series[0].points.map((x) => x.mbS), sorted.map((x) => x.mb_s / 1e6), "each sample is converted once");
  assert.ok(p.data.segments[0].peakMbS > 1, "a real speed is hundreds of MB/s, not raw bytes");
});

test("response histograms and the OIO curve are gaps until the engine records them, and plot when present", () => {
  assert.equal(v.responseHistogram(bare(fixture), "MaxIOPS 4KiB").status, "gap");
  const h = v.responseHistogram(fixture, "MaxIOPS 4KiB");
  assert.equal(h.status, "ok");
  assert.equal(h.data.bins.length, 24);
  assert.equal(h.data.n, fixture.pts_histograms[0].bins.reduce((a, b) => a + b.count, 0));
  assert.equal(v.oioCurve(bare(fixture)).status, "gap");
  const o = v.oioCurve(fixture);
  assert.equal(o.status, "ok");
  assert.deepEqual(o.data.points.map((p) => p.oio), [1, 2, 4, 8, 16, 32, 64, 128, 256]);
  assert.deepEqual(o.data.markers.map((m) => m.name), ["MaxIOPS", "MidIOPS", "MinIOPS"]);
});

test("every plot builds from the fixture report without a gap except the documented engine inputs", () => {
  const r = fixture;
  assert.equal(v.iops3DPlot(r).status, "ok");
  assert.equal(v.wsatIopsVsTime(r).status, "ok");
  assert.equal(v.wsatIopsVsWritten(r, "tgbw").status, "ok");
  assert.equal(v.wsatIopsVsWritten(r, "drive_writes").status, "ok");
  assert.equal(v.steadyStatePlot(r).status, "ok");
  assert.equal(v.hirCurves(hirReport()).status, "ok");
  assert.equal(v.xsrTimeline(r).status, "ok");
  assert.equal(v.responseHistogram(r, "MaxIOPS 4KiB").status, "ok");
  assert.equal(v.oioCurve(r).status, "ok");
  for (const p of [v.iops3DPlot(r), v.steadyStatePlot(r), v.xsrTimeline(r)]) assert.ok(p.takeaway.length > 0);
});

test("block size labels", () => {
  assert.equal(v.formatBs(4096), "4 KiB");
  assert.equal(v.formatBs(1048576), "1 MiB");
  assert.equal(v.formatBs(512), "512 B");
});

// OS cache line on the PTS report: a report saved before unbuffered/write_through existed reads as not recorded.
const rpt = await import(pathToFileURL(path.resolve(here, "../../src/ptsReport.ts")).href);
test("PTS verdict distinguishes recorded procedure departures from full report compliance", () => {
  const clean = { ...fixture, compliant: true, deviations: [] };
  assert.match(rpt.ptsVerdict(clean), /no recorded procedure departures.*full SNIA report compliance not established/);
  const departed = { ...clean, compliant: false, deviations: ["WIPC incomplete"] };
  assert.match(rpt.ptsVerdict(departed), /1 recorded departure.*full SNIA report compliance not established/);
  assert.match(rpt.ptsReportHtml(departed, String), /WIPC incomplete/);
});
test("PTS report exports the observed volatile write-cache state or says it was not recorded", () => {
  for (const [write_cache_enabled, expected] of [[true, "enabled"], [false, "disabled"], [null, "not recorded"], [undefined, "not recorded"]]) {
    const rep = { ...fixture, write_cache_enabled };
    assert.equal(rpt.ptsWriteCacheText(rep), expected);
    assert.ok(rpt.ptsReportHtml(rep, String).includes(`Volatile write cache during the test: ${expected}.`));
  }
});
test("OS cache line: old reports are not recorded, unbuffered is the bypass, write-through is stated only when known", () => {
  assert.equal(rpt.ptsOsCacheText({}), "not recorded on this report");
  assert.equal(rpt.ptsOsCacheText({ unbuffered: null, write_through: null }), "not recorded on this report");
  assert.equal(rpt.ptsOsCacheText({ unbuffered: true, write_through: false }), "bypassed (unbuffered); write-through off");
  assert.equal(rpt.ptsOsCacheText({ unbuffered: true, write_through: true }), "bypassed (unbuffered); write-through on");
  assert.equal(rpt.ptsOsCacheText({ unbuffered: false, write_through: false }), "not bypassed (a departure); write-through off");
  assert.match(rpt.ptsReportHtml({ ...fixture, unbuffered: true, write_through: false }, String), /OS cache: bypassed \(unbuffered\); write-through off\./);
});

// PTS report plots added with the WIPC cap field: 3D IOPS (7-5), WSAT v written (10-2, 10-3), correlation r on the steady note.
const charts = await import(pathToFileURL(path.resolve(here, "../../src/ptsCharts.ts")).href);
const est = await import(pathToFileURL(path.resolve(here, "../../src/ptsEstimate.ts")).href);

test("IOPS 3D plot draws one bar per measured cell and a dashed gap for an unmeasured one, IOPS reports only", () => {
  const svg = charts.iops3DSvg(fixture);
  assert.match(svg, /IOPS 3D: block size x R\/W mix x IOPS \(7-5\)/);
  assert.ok((svg.match(/<g><title>/g) ?? []).length > 0, "measured cells are bars");
  assert.equal(charts.iops3DSvg({ ...fixture, test: "Throughput (clause 8)" }), "", "not drawn for other tests");
});

test("WSAT v written plots need one cumulative byte count per minute and are a gap otherwise", () => {
  const wsat = { ...fixture, wsat_minutes: [1000, 900, 800], wsat_minute_bytes: [1e9, 2e9, 3e9], user_capacity_bytes: 1e9 };
  assert.match(charts.wsatWrittenSvg(wsat, "tgbw"), /IOPS v total GB written \(10-2\)/);
  assert.match(charts.wsatWrittenSvg(wsat, "drive_writes"), /IOPS v total drive writes \(10-3\)/);
  assert.equal(charts.wsatWrittenSvg({ ...wsat, wsat_minute_bytes: undefined }, "tgbw"), "", "an old report without the bytes draws nothing");
  assert.equal(charts.wsatWrittenSvg({ ...wsat, wsat_minute_bytes: [1e9, 2e9] }, "tgbw"), "", "a length mismatch draws nothing");
  assert.equal(charts.wsatWrittenSvg({ ...wsat, user_capacity_bytes: 0 }, "drive_writes"), "", "drive writes need the capacity");
});

test("the WIPC cap the user sets shortens the estimate; empty or 0 is no cap", () => {
  const rates = { seqBps: 1e9, rand4kIops: 1000, seqSource: "run A", randSource: "run A" };
  const plan = { test: "iops", class: "enterprise" };
  const base = est.ptsEstimate(plan, 1e12, rates);
  assert.ok(base.ok);
  assert.deepEqual(est.ptsEstimate({ ...plan, wipc_cap_secs: 0 }, 1e12, rates), base, "0 is no cap");
  const capped = est.ptsEstimate({ ...plan, wipc_cap_secs: 60 }, 1e12, rates);
  assert.equal(base.wipcBytes, 2 * 1e12, "no cap: WIPC writes 2x user capacity");
  assert.ok(capped.ok && capped.wipcBytes === 60 * 1e9, `60 s at 1 GB/s: ${capped.wipcBytes}`);
});

// DIRTH / CBW in the live report: the engine names histograms "<point> TC<n> QD<n> (TOIO n), MRT n us" (pts.rs
// dirth_point_histogram, cbw_point_histogram). The report must draw the OIO curve with its markers and every histogram.
test("DIRTH report: OIO curve with Max/Mid/Min markers and the engine-named histograms are drawn; a bare point name finds its histogram", () => {
  const bins = [{ lo_us: 50, hi_us: 55, count: 10 }, { lo_us: 55, hi_us: 60, count: 40 }, { lo_us: 900, hi_us: 1000, count: 2 }];
  const rep = {
    ...fixture,
    test: "DIRTH / TC-QD sweep",
    pts_oio_curve: [1, 4, 16, 64, 256, 1024].map((toio) => ({ tc: 1, qd: toio, toio, iops: 1000 * Math.sqrt(toio), art_us: 100 })),
    pts_iops_markers: [{ name: "MaxIOPS", toio: 1024, iops: 32000 }, { name: "MidIOPS", toio: 64, iops: 8000 }, { name: "MinIOPS", toio: 1, iops: 1000 }],
    pts_histograms: ["MaxIOPS TC32 QD32 (TOIO 1024), MRT 1000 us", "MinIOPS TC1 QD1 (TOIO 1), MRT 900 us", "MidIOPS TC8 QD8 (TOIO 64), MRT 950 us"].map((name) => ({ name, bins })),
  };
  const html = charts.ptsChartsHtml(rep);
  assert.match(html, /IOPS v total OIO/);
  for (const m of ["MaxIOPS", "MidIOPS", "MinIOPS"]) assert.ok(html.includes(`>${m}</text>`), `${m} marker labelled`);
  assert.equal((html.match(/<figcaption[^>]*>Response time histogram: /g) ?? []).length, 3, "one plot per recorded histogram");
  assert.match(html, /Response time histogram: MaxIOPS TC32 QD32 \(TOIO 1024\), MRT 1000 us \(52 I\/Os\)/);
  assert.equal(v.responseHistogram(rep, "MaxIOPS").status, "ok", "the bare point name matches the engine's longer name");
  assert.equal(v.responseHistogram(rep, "Max").status, "gap", "a partial word does not match");
  assert.equal(charts.oioCurveSvg({ ...fixture, pts_oio_curve: [] }), "", "not a sweep test: no OIO figure");
  assert.deepEqual(charts.responseHistogramSvgs({ ...rep, pts_histograms: undefined }), [], "an old report has no histograms");
});

// HIR (11.3) and XSR (12.3) in the live report: drawn by ptsCharts.ts, the one plot implementation.
test("HIR report draws plot 11-1 (pre-conditioning) and plot 11-3 (all wait states) with the baseline and the means table", () => {
  const rep = hirReport();
  const svg = charts.hirCurvesSvg(rep);
  assert.match(svg, /HIR IOPS v time, all wait states \(plot 11-3\)/);
  assert.equal((svg.match(/<polyline /g) ?? []).length, 2, "one polyline per wait state");
  assert.match(svg, /<title>Baseline: pre-conditioning steady-state mean 50,000 IOPS<\/title>/);
  assert.match(svg, /<td style="[^"]*">WS1<\/td><td style="[^"]*">56,000<\/td><td style="[^"]*">112%<\/td>/);
  assert.match(svg, /<td style="[^"]*">WS2<\/td><td style="[^"]*">71,000<\/td><td style="[^"]*">142%<\/td>/);
  assert.doesNotMatch(svg, /90%|<circle /, "no invented return threshold");
  const pre = charts.hirPreconditioningSvg(rep);
  assert.match(pre, /HIR pre-conditioning IOPS v time \(plot 11-1\)/);
  assert.equal((pre.match(/<polyline /g) ?? []).length, 1);
  const html = charts.ptsChartsHtml(rep);
  assert.ok(html.indexOf("plot 11-1") < html.indexOf("plot 11-3"), "both wired into the live report, 11-1 first");
});

test("XSR report draws the timeline with one band per segment, the BW-recovery marker and the segment table", () => {
  const rep = { ...fixture, test: "Cross Stimulus Recovery" };
  const svg = charts.xsrTimelineSvg(rep);
  assert.match(svg, /XSR timeline \(12\.3\)/);
  assert.equal((charts.xsrTimelineSvg(xsrReport()).match(/<polyline /g) ?? []).length, 3, "the measured MB/s per minute, one line per segment");
  assert.equal((svg.match(/<rect x=/g) ?? []).length, fixture.xsr_segments.length, "one band per segment");
  assert.match(svg, /BW recovered 212 s/);
  for (const s of fixture.xsr_segments) assert.match(svg, new RegExp(`<td style="[^"]*">${s.name}</td>`));
  assert.match(charts.ptsChartsHtml(rep), /XSR timeline \(12\.3\)/, "wired into the live report");
});

test("a report that is neither HIR nor XSR draws neither figure", () => {
  assert.equal(charts.hirCurvesSvg(fixture), "", "IOPS report: no HIR figure");
  assert.equal(charts.xsrTimelineSvg(fixture), "", "IOPS report: no XSR figure");
  const html = charts.ptsChartsHtml(fixture);
  assert.equal(charts.hirPreconditioningSvg(fixture), "", "IOPS report: no HIR pre-conditioning figure");
  assert.doesNotMatch(html, /HIR IOPS v time|HIR pre-conditioning|XSR timeline/);
});

test("a HIR or XSR report with the input missing shows the gap text, never a zero-valued plot", () => {
  const hirGap = charts.hirCurvesSvg({ ...fixture, test: "Host Idle Recovery", series: [] });
  assert.match(hirGap, /No HIR wait-state series in this report/);
  assert.doesNotMatch(hirGap, /<polyline/);
  assert.match(charts.oioCurveSvg({ ...fixture, test: "DIRTH / TC-QD sweep", pts_oio_curve: [] }), /IOPS v total OIO \(13-18\)/, "a DIRTH report with no sweep shows the gap figure");
  const xsrGap = charts.xsrTimelineSvg({ ...fixture, test: "Cross Stimulus Recovery", xsr_segments: [] });
  assert.match(xsrGap, /No XSR segments in this report/);
  assert.doesNotMatch(xsrGap, /<rect x=/);
  assert.match(charts.xsrTimelineSvg({ ...fixture, test: "Cross Stimulus Recovery", bw_recovery_secs: null }), />gap</, "no BW recovery time is a gap in the table");
});
