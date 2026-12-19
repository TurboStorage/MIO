// Compare view checks (no browser, no WebGL): the data builders in src/charts/compare.ts on known inputs and on real
// saved historical MapIO results from before and after the timing fixes. Run: node --test scripts/checks/charts-compare.test.mjs
import "./tsResolve.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";

const C = await import("../../src/charts/compare.ts");
const K = await import("../../src/charts/contracts.ts");
const DIR = new URL("./fixtures/compare/", import.meta.url);
const load = (f) => JSON.parse(readFileSync(new URL(f, DIR), "utf8"));
const files = readdirSync(DIR).filter((f) => f.endsWith(".json")).sort();
const runs = files.map((f) => ({ f, run: load(f) }));
const OLD = runs.filter((x) => x.f.startsWith("sample-old-"));
const NEW = runs.filter((x) => !x.f.startsWith("sample-old-"));
const close = (a, b, eps = 1e-9) => assert.ok(Math.abs(a - b) <= eps, `${a} vs ${b}`);
const rowsOfRuns = (list) => C.rowsOf(list.map((x) => ({ kind: "mapio", run: x.run })));
// Independent median (not the module's).
const med = (v) => {
  const s = [...v].sort((a, b) => a - b);
  return s.length % 2 ? s[(s.length - 1) / 2] : (s[s.length / 2 - 1] + s[s.length / 2]) / 2;
};
const Q32 = "rnd|bs4096|q32|t1|r100";
const Q16T16 = "rnd|bs4096|q16|t16|r100";

test("fixtures: 8 results from before the timing fixes and 7 from after, all real", () => {
  assert.equal(OLD.length, 8);
  assert.equal(NEW.length, 7);
  for (const x of OLD) assert.ok(x.run.when < Date.parse("2026-11-24T08:00:00Z"), x.f);
  for (const x of NEW) assert.ok(x.run.when > Date.parse("2026-12-01T00:00:00Z"), x.f);
});

// ---- math on known inputs ----------------------------------------------------------------------------------------

test("median and MAD: odd, even, and raw (unscaled) MAD", () => {
  assert.equal(C.median([5, 1, 3]), 3);
  assert.equal(C.median([4, 1, 3, 2]), 2.5);
  assert.ok(Number.isNaN(C.median([])));
  // 10 12 11 13 100: median 12, deviations 2 0 1 1 88 -> sorted 0 1 1 2 88 -> MAD 1
  assert.equal(C.mad([10, 12, 11, 13, 100]), 1);
  assert.equal(C.mad([1, 1, 1, 1]), 0);
});

test("zone is median +- 3 x MAD; the outlier is outside it; the edges are inside", () => {
  const z = C.zoneOf([10, 12, 11, 13, 100]);
  assert.deepEqual({ n: z.n, median: z.median, mad: z.mad, lo: z.lo, hi: z.hi }, { n: 5, median: 12, mad: 1, lo: 9, hi: 15 });
  assert.equal(C.isOutlier(100, z), true);
  assert.equal(C.isOutlier(15, z), false, "exactly 3 MAD out is still normal");
  assert.equal(C.isOutlier(15.0001, z), true);
  assert.equal(C.isOutlier(9, z), false);
  assert.equal(C.isOutlier(8.9, z), true);
  const flat = C.zoneOf([7, 7, 7, 7]);
  assert.equal(flat.mad, 0);
  assert.equal(C.isOutlier(7, flat), false);
  assert.equal(C.isOutlier(7.1, flat), true, "MAD 0: any different value is outside");
});

test("fewer than 3 rows: no zone, nothing is flagged; non-finite values ignored", () => {
  assert.equal(C.zoneOf([1, 2]), null);
  assert.equal(C.isOutlier(1e9, null), false);
  assert.equal(C.zoneOf([1, 2, NaN, Infinity]), null);
  assert.equal(C.zoneOf([1, 2, NaN, 3]).n, 3);
});

test("compareVersions", () => {
  assert.equal(C.compareVersions("0.1.0", "0.1.0"), 0);
  assert.equal(C.compareVersions("0.1.0", "0.2.0"), -1);
  assert.equal(C.compareVersions("1.0", "0.9.9"), 1);
  assert.equal(C.compareVersions("0.1", "0.1.0"), 0);
  assert.equal(C.compareVersions("v0.3.1-beta", "0.3.0"), 1);
  assert.equal(C.compareVersions(undefined, "0.1.0"), null);
  assert.equal(C.compareVersions("dev", "0.1.0"), null);
});

// ---- void rules --------------------------------------------------------------------------------------------------

const fix = C.KNOWN_FIXES[0];
const synth = (when, engine, app_version = "0.1.0") => ({
  id: 1, label: "s", drive: "X:", when, app_version,
  results: [{ name: "a", bs: 4096, qd: 1, threads: 1, read_pct: 100, seq: false, iops: 1, mbps: 1, hist: [], ops_r: 0, ops_w: 0, ...(engine ? { engine } : {}) }],
});

test("void: no recorded fix and saved before it; recorded fix wins over the date", () => {
  assert.ok(Number.isFinite(fix.fixedAtMs));
  const before = fix.fixedAtMs - 3600e3;
  const after = fix.fixedAtMs + 3600e3;
  const a = C.voidInfo(synth(before, null));
  assert.equal(a.void, true);
  assert.equal(a.reasons.length, 1);
  assert.match(a.reasons[0], /2026-11-24 timing fixes/);
  // A run dated before the cutoff that records the fix (engine on its rows) is not void: the date alone does not decide.
  assert.equal(C.voidInfo(synth(before, "iocp")).void, false);
  // After the cutoff without a marker: not void, but unproven.
  const c = C.voidInfo(synth(after, null));
  assert.equal(c.void, false);
  assert.equal(c.unverified.length, 1);
  assert.equal(C.voidInfo(synth(after, "iocp")).unverified.length, 0);
});

test("void by app version when a fix is tied to one; the app version beats the date", () => {
  const fixes = [{ id: "v", title: "needs 0.2", fixedAtMs: 1000, fixedInVersion: "0.2.0", recordedBy: () => false }];
  assert.equal(C.voidInfo(synth(5000, null, "0.1.0"), fixes).void, true, "older version is void even after the date");
  assert.equal(C.voidInfo(synth(5000, null, "0.2.0"), fixes).void, false);
  assert.equal(C.voidInfo(synth(1, null, "0.2.1"), fixes).void, false, "new enough version is fine even before the date");
  assert.equal(C.voidInfo(synth(500, null, "unknown"), fixes).void, true, "unknown version falls back to the date");
});

test("real results: all 8 Windows fixture results from before the fixes are void; all 7 from 2026-12 are not", () => {
  for (const x of OLD) {
    assert.equal(C.voidInfo(x.run).void, true, x.f);
    assert.ok(x.run.results.every((r) => !r.engine), x.f);
  }
  for (const x of NEW) {
    const v = C.voidInfo(x.run);
    assert.equal(v.void, false, x.f);
    assert.equal(v.unverified.length, 0, x.f);
  }
  // Two historical runs near the timing boundary still predate the fix.
  const near = OLD.filter((x) => ["sample-old-07.json", "sample-old-08.json"].includes(x.f));
  assert.equal(near.length, 2);
  assert.ok(near.every((x) => C.voidInfo(x.run).void));
});

test("not the date alone: a real pre-fix result given engine fields is not void; a real new result stripped of them is void before the cutoff and unproven after", () => {
  const old = structuredClone(OLD[0].run);
  for (const r of old.results) r.engine = "iocp";
  assert.equal(C.voidInfo(old).void, false);
  const nu = structuredClone(NEW[0].run);
  for (const r of nu.results) delete r.engine;
  nu.when = fix.fixedAtMs - 1000;
  assert.equal(C.voidInfo(nu).void, true);
  nu.when = fix.fixedAtMs + 1000;
  const v = C.voidInfo(nu);
  assert.equal(v.void, false);
  assert.equal(v.unverified.length, 1);
});

// ---- rows, matching, selection ------------------------------------------------------------------------------------

test("rows carry tool and version; shape key and label", () => {
  const rows = rowsOfRuns(runs);
  assert.equal(rows.length, runs.reduce((s, x) => s + x.run.results.length, 0));
  for (const r of rows) {
    assert.equal(r.tool, "MapIO");
    assert.equal(r.version, "0.1.0");
    assert.equal(r.imported, false);
  }
  assert.equal(new Set(rows.map((r) => r.id)).size, rows.length, "ids are unique");
  const r0 = rows.find((r) => r.name === "RND 4KiB Q16 T16 read");
  assert.equal(r0.key, Q16T16);
  assert.equal(C.shapeLabel(r0.shape), "RND 4 KiB Q16 T16 100% read");
  assert.equal(C.shapeLabel({ bs: 1048576, qd: 8, threads: 1, read_pct: 0, seq: true }), "SEQ 1 MiB Q8 T1 0% read");
});

test("matching across runs: by shape, and by shape plus name", () => {
  const rows = rowsOfRuns(runs);
  const byShape = C.matchRows(rows);
  const expectQ32 = rows.filter((r) => r.shape.bs === 4096 && r.shape.qd === 32 && r.shape.threads === 1 && r.shape.read_pct === 100 && !r.shape.seq).length;
  assert.equal(byShape.get(Q32).length, expectQ32);
  // Windows fixture native 2 + pt 2 + pt2 1 ("1T QD32") + tel 1, Linux fixture pt 1 + tel 1 = 8 rows from 6 runs
  assert.equal(expectQ32, 8);
  assert.equal(new Set(byShape.get(Q32).map((r) => r.runKey)).size, 6);
  const byName = C.matchRows(rows, true);
  assert.ok(byName.size > byShape.size, "names split a shape into groups");
  assert.equal(byName.get(`${Q32}|native 4k qd32 read`).length, 1);
  assert.equal(C.matchKey({ key: "k", name: "  A  b " }, true), "k|a b");
  assert.equal(C.matchKey({ key: "k", name: "A" }, false), "k");
  // the same name in several runs matches across them
  const q16 = byName.get(`${Q16T16}|rnd 4kib q16 t16 read`);
  assert.equal(q16.length, byShape.get(Q16T16).length);
  assert.ok(q16.length >= 7);
});

test("selection: drive, date range, hide void; shapes and drives listed", () => {
  const rows = rowsOfRuns(runs);
  const g = C.selectRows(rows, { drive: "G:" });
  assert.ok(g.length > 0 && g.every((r) => r.drive === "G:"));
  assert.equal(C.selectRows(rows, { drive: "" }).length, rows.length, "an empty drive means all");
  assert.equal(C.selectRows(rows, { fromMs: Date.parse("2026-12-01T00:00:00Z") }).length, rowsOfRuns(NEW).length);
  assert.equal(C.selectRows(rows, { toMs: Date.parse("2026-11-30T00:00:00Z") }).length, rowsOfRuns(OLD).length);
  assert.equal(C.selectRows(rows, { hideVoid: true }).length, rowsOfRuns(NEW).length);
  assert.deepEqual(C.listDrives(rows).map((d) => d.drive), ["G:"], "the Linux fixtures record no drive letter");
  const shapes = C.listShapes(rows);
  assert.ok(shapes[0].runs >= 7);
  for (let i = 1; i < shapes.length; i++) assert.ok(shapes[i].runs <= shapes[i - 1].runs, "most-run shape first");
  assert.ok(shapes.some((s) => s.key === Q16T16 && s.runs >= 7));
});

// ---- zone, outliers, rank on real results -------------------------------------------------------------------------

test("zone on the real Windows fixture results of one shape: all are void, so no zone and no rank", () => {
  const rows = C.rowsOfShape(C.selectRows(rowsOfRuns(runs), { drive: "G:" }), Q16T16);
  assert.ok(rows.length >= 7);
  assert.ok(rows.every((r) => r.void), "every Q16 T16 read on G: is from before the fixes");
  const zones = C.zonesByRow(rows, "iops");
  const ranks = C.rankRows(rows, "iops");
  for (const r of rows) {
    assert.equal(zones.get(r.id).zone, null, "no non-void row: no zone");
    assert.equal(ranks.get(r.id), null);
  }
});

test("zone and outliers on real non-void results (QD32 4K reads on Windows fixture through two paths) match an independent calculation", () => {
  const rows = C.rowsOfShape(C.selectRows(rowsOfRuns(runs), { drive: "G:" }), Q32);
  assert.equal(rows.length, 6);
  assert.ok(rows.every((r) => !r.void));
  const iops = rows.map((r) => r.iops);
  const m = med(iops);
  const d = med(iops.map((x) => Math.abs(x - m)));
  const zones = C.zonesByRow(rows, "iops");
  const z = zones.get(rows[0].id).zone;
  close(z.median, m, 1e-6);
  close(z.mad, d, 1e-6);
  close(z.lo, m - 3 * d, 1e-6);
  close(z.hi, m + 3 * d, 1e-6);
  for (const r of rows) assert.equal(zones.get(r.id).outlier, r.iops < m - 3 * d || r.iops > m + 3 * d, r.name);
  // Ranks: 1 = most IOPS.
  const ranks = C.rankRows(rows, "iops");
  const order = [...rows].sort((a, b) => ranks.get(a.id) - ranks.get(b.id)).map((r) => r.iops);
  assert.deepEqual(order, [...iops].sort((a, b) => b - a));
  // p99 is ranked low to high.
  const rp = C.rankRows(rows, "p99_us");
  assert.equal(rows.find((r) => rp.get(r.id) === 1).p99_us, Math.min(...rows.map((r) => r.p99_us)));
});

test("mixed void and non-void in one group: only non-void rows make the zone, void rows are still tested against it", () => {
  const nonVoid = C.rowsOfShape(C.selectRows(rowsOfRuns(NEW), { drive: "G:" }), Q32);
  const old = rowsOfRuns(OLD).find((r) => r.key === Q16T16);
  // Give one old void row the Q32 key (a copy: its numbers stay real, only the key is moved).
  const moved = { ...old, key: Q32, shape: { ...old.shape, qd: 32, threads: 1 } };
  const rows = [...nonVoid, moved];
  const zones = C.zonesByRow(rows, "iops");
  assert.equal(zones.get(moved.id).zone.n, nonVoid.length, "the void row is not counted");
  assert.equal(zones.get(moved.id).outlier, true, "910k IOPS is far outside the zone of the 26k..360k non-void rows");
  assert.equal(C.rankRows(rows, "iops").get(moved.id), null);
});

// ---- overlays on real data ----------------------------------------------------------------------------------------

test("tail overlay: one curve per row with a histogram, falling to zero, matching the contract's tailCurve", () => {
  const rows = C.rowsOfShape(C.selectRows(rowsOfRuns(runs), { drive: "G:" }), Q16T16);
  const { series, skipped } = C.tailOverlay(rows);
  assert.equal(skipped.length, 0);
  assert.equal(series.length, rows.length);
  for (const s of series) {
    assert.ok(s.points.length > 10);
    for (let i = 1; i < s.points.length; i++) assert.ok(s.points[i].share <= s.points[i - 1].share);
    assert.equal(s.points[s.points.length - 1].share, 0);
    assert.ok(s.void);
    assert.equal(s.tool, "MapIO");
    assert.equal(s.version, "0.1.0");
  }
  assert.deepEqual(series[0].points, K.tailCurve(rows[0].hist));
  const t2 = C.tailOverlay([{ ...rows[0], id: "x", hist: [] }]);
  assert.equal(t2.series.length, 0);
  assert.equal(t2.skipped.length, 1);
});

test("ladder overlay on a real row: rungs are the saved percentile fields; rungs with too few I/Os are untrusted", () => {
  const row = C.rowsOfShape(C.selectRows(rowsOfRuns(NEW), { drive: "G:" }), Q32).find((r) => r.name === "native 4K QD32 read");
  const rungs = C.ladderOf(row);
  assert.deepEqual(rungs.map((g) => g.label), K.LADDER.map((g) => g.label));
  assert.equal(rungs[0].us, row.result.p50_us);
  assert.equal(rungs[2].us, row.result.p99_us);
  assert.equal(rungs[2].trusted, true, "8.4M I/Os is plenty for p99");
  const p9999 = rungs.find((g) => g.label === "p99.9999");
  assert.equal(p9999.trusted, row.ios >= K.minIosFor(99.9999));
  assert.equal(p9999.trusted, false, "8.4M I/Os is under the 10M a 6-nines rung needs");
  const lad = C.ladderOverlay([row]);
  assert.equal(lad.length, 1);
  assert.equal(lad[0].ios, K.rowIos(row.result));
});

test("landscape: oldest first, one ridge per run of the shape, shares sum to 1, void flagged, one tool only", () => {
  const rows = C.selectRows(rowsOfRuns(runs), { drive: "G:" });
  const ridges = C.landscape(rows, Q16T16, "MapIO");
  assert.ok(ridges.length >= 7);
  for (let i = 1; i < ridges.length; i++) assert.ok(ridges[i].when >= ridges[i - 1].when, "oldest first");
  for (const r of ridges) {
    close(r.points.reduce((s, p) => s + p.share, 0), 1, 1e-9);
    assert.equal(r.void, true);
    assert.ok(r.p99Us > 0 && r.p99Share > 0 && r.p99Share <= 1);
    assert.ok(r.points.every((p, i, a) => i === 0 || p.us > a[i - 1].us));
  }
  assert.deepEqual(C.landscape(rows, Q16T16, "fio"), [], "no fio rows: nothing is borrowed from MapIO");
  const q1 = C.landscape(rowsOfRuns(runs), "rnd|bs4096|q1|t1|r100", "MapIO");
  assert.ok(q1.some((r) => r.void) && q1.some((r) => !r.void), "QD1 reads exist from before and after the fixes");
  assert.ok(q1.findIndex((r) => !r.void) > q1.map((r) => r.void).lastIndexOf(true), "old (void) ridges come first");
  const q32 = C.landscape(rowsOfRuns(runs), Q32, "MapIO");
  assert.ok(q32.length >= 8 && q32.every((r) => !r.void));
});

// ---- imported runs stay separate -----------------------------------------------------------------------------------

// Synthetic import (no real fio file in the fixtures): built from a real MapIO histogram so the shape and counts are real.
function fakeImport(tool, version, row, iopsScale, whenMs) {
  return {
    tool, version, source_file: `${tool}-test.json`, label: `${tool} test import`, when_ms: whenMs, notes: [],
    rows: [1, 2, 3].map((k) => ({
      name: `${tool} job ${k}`,
      bs: row.bs, qd: row.qd, threads: row.threads, read_pct: row.read_pct, seq: row.seq,
      iops: row.iops * iopsScale * (k === 3 ? 5 : 1),
      mbps: row.mbps * iopsScale,
      hist: row.hist,
      ios: K.histTotal(row.hist),
    })),
  };
}

test("imported rows: own tool and version on every row, never void, own zone and rank, never in MapIO's landscape", () => {
  const base = NEW.find((x) => x.f === "sample-win-native-result.json").run.results[2];
  const fio = fakeImport("fio", "3.37", base, 0.9, Date.parse("2026-11-01T00:00:00Z"));
  const all = [...rowsOfRuns(NEW), ...C.rowsOf([{ kind: "imported", run: fio }])];
  const imp = all.filter((r) => r.imported);
  assert.equal(imp.length, 3);
  for (const r of imp) {
    assert.equal(r.tool, "fio");
    assert.equal(r.version, "3.37");
    assert.equal(r.void, false, "an import dated before the MapIO fixes is not void");
    assert.equal(r.drive, null);
    assert.ok(r.p99_us > 0, "p99 derived from the mapped histogram");
  }
  const rows = C.rowsOfShape(all, Q32);
  const zones = C.zonesByRow(rows, "iops");
  const fioZone = zones.get(imp[0].id);
  assert.ok(fioZone.group.startsWith("fio|"));
  assert.equal(fioZone.zone.n, 3);
  const mapio = rows.filter((r) => !r.imported);
  assert.deepEqual([...new Set(mapio.map((r) => zones.get(r.id).group))], [`MapIO|${Q32}`]);
  assert.equal(zones.get(mapio[0].id).zone.n, mapio.length, "the fio rows never enter the MapIO zone");
  const ranks = C.rankRows(rows, "iops");
  assert.equal(rows.filter((r) => r.imported && ranks.get(r.id) === 1).length, 1, "each tool has its own rank 1");
  assert.equal(mapio.filter((r) => ranks.get(r.id) === 1).length, 1);
  assert.ok(C.landscape(rows, Q32, "MapIO").every((r) => r.tool === "MapIO"));
  assert.equal(C.landscape(rows, Q32, "MapIO").length, mapio.length);
  assert.ok(C.landscape(rows, Q32, "fio").every((r) => r.tool === "fio" && r.version === "3.37"));
  assert.deepEqual(C.toolsOf(rows), ["MapIO", "fio"]);
  assert.equal(C.selectRows(all, { includeImported: false }).some((r) => r.imported), false);
  assert.equal(C.selectRows(all, { drive: "G:" }).filter((r) => r.imported).length, 3, "the drive filter does not touch imports");
  const lad = C.ladderOverlay(imp.slice(0, 1))[0];
  assert.equal(lad.tool, "fio");
  assert.ok(lad.rungs[2].us > 0);
});

test("imported row with its own p99 keeps it; with no histogram its tail runs through its percentile points", () => {
  const run = { tool: "diskspd", version: "2.2", source_file: "d.xml", label: "d", notes: [], rows: [{ name: "x", bs: 4096, qd: 1, threads: 1, read_pct: 100, seq: false, iops: 10, mbps: 1, hist: [], ios: 1000, p99_us: 123, p50_us: 50 }] };
  const [r] = C.rowsOfImportedRun(run);
  assert.equal(r.p99_us, 123);
  assert.equal(r.p999_us, null);
  const t = C.tailOverlay([r]);
  assert.equal(t.series.length, 1);
  assert.equal(t.series[0].fromPercentiles, true);
  assert.deepEqual(t.series[0].points, [{ us: 50, share: 0.5 }, { us: 123, share: 0.01 }]);
  const g = C.ladderOf(r);
  assert.equal(g[0].us, 50);
  assert.equal(g[2].us, 123);
  assert.equal(g[3].us, null);
});

test("AI suite eligibility requires matched evidence and ranks only complete matching conditions", async () => {
  const I = await import("../../src/import/index.ts");
  const fixture = readFileSync(new URL("./fixtures/import/ai-suite-v1.json", import.meta.url), "utf8");
  const run = I.importFile("ai-suite-v1.json", fixture);
  const [suitePoint, informational] = C.rowsOfImportedRun(run);
  const eligible = {
    ...suitePoint,
    metric: { ...suitePoint.metric, status: "drive_limited", scope: "single_rig", evidence: "drive busy 100%; CPU 22%", repeats: [270, 281, 290] },
    comparison: {
      ...suitePoint.comparison,
      metric: "qps", unit: "queries/s", timing_basis: "fixed 60 second query window", window_s: 60,
      cache_state: "cold", platform: "Z790 development rig", link: "PCIe Gen4 x4",
    },
  };
  assert.equal(run.publication.publication, "Tom's Hardware");
  assert.equal(run.publication.points.length, 1);
  const toms = run.publication.points[0];
  assert.equal(toms.value, 1_250_000);
  assert.equal(toms.unit, "IOPS");
  const referenceReasons = C.comparisonContextMismatches(eligible.comparison, toms.comparison);
  assert.ok(referenceReasons.some((x) => /workload differs/.test(x)));
  assert.ok(referenceReasons.some((x) => /metric differs/.test(x)));
  assert.ok(referenceReasons.some((x) => /unit differs/.test(x)));
  assert.ok(referenceReasons.some((x) => /platform differs/.test(x)));
  const peerRun = I.importFile("peer.json", fixture.replace("session.json", "peer.json").replace('"value": 281', '"value": 290'));
  const [peerSource] = C.rowsOfImportedRun(peerRun);
  const peer = { ...peerSource, metric: { ...eligible.metric, value: 290 }, comparison: { ...eligible.comparison } };
  assert.equal(C.comparisonEligibility(eligible, peer).eligible, true);
  assert.equal(C.comparisonEligibility(eligible, informational).eligible, false);
  assert.ok(C.comparisonEligibility(eligible, informational).reasons.some((x) => /workload differs/.test(x)));
  assert.equal(C.rankRows([eligible], "iops").get(eligible.id), null, "a lone point has no cross-run rank");
  assert.equal(C.rankRows([eligible, peer], "iops").get(eligible.id), 2);
  const mismatched = { ...peer, comparison: { ...peer.comparison, cache_state: "warm" } };
  const ranks = C.rankRows([eligible, mismatched], "iops");
  assert.equal(ranks.get(eligible.id), null, "condition mismatch produces no rank");
  assert.equal(ranks.get(mismatched.id), null, "condition mismatch produces no rank");
  const missing = { ...eligible, id: "missing-context", comparison: { ...eligible.comparison, target: undefined } };
  assert.equal(C.rankRows([eligible, missing], "iops").get(missing.id), null, "incomplete evidence cannot rank");
  const noRepeats = { ...eligible, id: "no-repeats", metric: { ...eligible.metric, repeats: undefined } };
  assert.equal(C.rankRows([noRepeats, peer], "iops").get(noRepeats.id), null, "AI metric without per-repeat values cannot rank");
  assert.ok(C.comparisonEligibility(noRepeats, peer).reasons.some((x) => /at least 3 per-repeat values/.test(x)));
  const inconsistentUnit = { ...eligible, id: "inconsistent-unit", comparison: { ...eligible.comparison, unit: "MB/s" } };
  assert.equal(C.rankRows([inconsistentUnit, peer], "iops").get(inconsistentUnit.id), null, "metric unit must match comparison context");
  assert.ok(C.comparisonEligibility(inconsistentUnit, peer).reasons.some((x) => /unit differs from comparison context/.test(x)));
  const twoRepeats = { ...eligible, id: "two-repeats", metric: { ...eligible.metric, repeats: [270, 281] } };
  assert.equal(C.rankRows([twoRepeats, peer], "iops").get(twoRepeats.id), null, "two per-repeat values are incomplete");
  const inconsistentKey = { ...eligible, id: "inconsistent-key", comparison: { ...eligible.comparison, metric: "iops" } };
  assert.equal(C.rankRows([inconsistentKey, peer], "iops").get(inconsistentKey.id), null, "metric key must match comparison context");
  assert.ok(C.comparisonEligibility(inconsistentKey, peer).reasons.some((x) => /key differs from comparison context/.test(x)));
  const noBottleneck = { ...eligible, id: "no-bottleneck", metric: { ...eligible.metric, evidence: undefined } };
  assert.equal(C.rankRows([noBottleneck, peer], "iops").get(noBottleneck.id), null, "a drive-limited label without bottleneck evidence cannot rank");
  assert.ok(C.comparisonEligibility(noBottleneck, peer).reasons.some((x) => /no bottleneck evidence/.test(x)));
  const otherScope = { ...peer, metric: { ...peer.metric, scope: "confirmed_across_drives" } };
  assert.equal(C.comparisonEligibility(eligible, otherScope).eligible, false, "single-rig and cross-drive evidence cannot compare directly");
  assert.ok(C.comparisonEligibility(eligible, otherScope).reasons.some((x) => /scope differs/.test(x)));
});

test("import row identities distinguish same-name evidence and remain stable for identical content", async () => {
  const I = await import("../../src/import/index.ts");
  const fixture = readFileSync(new URL("./fixtures/import/ai-suite-v1.json", import.meta.url), "utf8");
  const first = { ...I.importFile("same.json", fixture), source_digest: "sha256:a" };
  const duplicate = { ...first };
  const different = { ...first, source_digest: "sha256:b" };
  const firstIds = C.rowsOfImportedRun(first).map((r) => r.id);
  assert.deepEqual(C.rowsOfImportedRun(duplicate).map((r) => r.id), firstIds);
  assert.notDeepEqual(C.rowsOfImportedRun(different).map((r) => r.id), firstIds);
});

test("a MapIO row with no histogram is not given a percentile tail (only imports are)", () => {
  const rows = rowsOfRuns(NEW);
  const bare = { ...rows[0], hist: [] };
  assert.equal(C.tailOverlay([bare]).series.length, 0);
  assert.equal(C.tailOverlay([bare]).skipped.length, 1);
});

// ---- colour, dash, and the landscape's session count --------------------------------------------------------------

test("each tool has its own colour, the same on every call; MapIO, fio, Iometer and DiskSpd are all distinct", () => {
  const four = ["MapIO", "fio", "iometer", "diskspd"].map((t) => C.toolColor(t));
  assert.equal(new Set(four).size, 4, four.join(" "));
  for (const c of four) assert.match(c, /^#[0-9a-f]{6}$/i, "literal hex, so the 3D plot and SVG both take it");
  assert.equal(C.toolColor("fio"), C.toolColor("fio"));
  assert.equal(new Set(Object.values(C.TOOL_COLORS)).size, Object.keys(C.TOOL_COLORS).length, "no two known tools share a colour");
  // An unknown tool still gets a colour, from its name.
  assert.match(C.toolColor("some-new-tool"), /^#[0-9a-f]{6}$/i);
});

test("line dash: void is dashed, from percentiles is dotted, otherwise solid", () => {
  assert.equal(C.lineDash({ void: true }), "6 4");
  assert.equal(C.lineDash({ void: false, fromPercentiles: true }), "1 3");
  assert.equal(C.lineDash({ void: false }), undefined);
});

// ---- the real import files, through importFile ----------------------------------------------------------------------

const I = await import("../../src/import/index.ts");
const IMP = new URL("./fixtures/import/", import.meta.url);
const imp = (f) => I.importFile(f, readFileSync(new URL(f, IMP), "utf8"));

test("real DiskSpd XML: no histogram, so the tail is drawn through its p50, p99, p99.9 (dotted, labelled from percentiles)", () => {
  const run = imp("sample-win-diskspd-xml-rnd4k-q1-read.xml");
  assert.equal(run.tool, "diskspd");
  const rows = C.rowsOfImportedRun(run);
  const { series, skipped } = C.tailOverlay(rows);
  assert.equal(skipped.length, 0);
  assert.equal(series.length, rows.length);
  const s = series[0];
  assert.equal(s.fromPercentiles, true);
  // The tail runs through the whole printed table (108 rows), minus min (0) and max (100), which sit off a log axis.
  assert.equal(s.points.length, rows[0].importedRow.percentiles.length - 2, "every printed percentile between min and max");
  assert.ok(s.points.length > 3, "more than p50, p99, p99.9");
  assert.equal(s.points.find((p) => p.us === rows[0].p50_us).share, 0.5);
  assert.equal(s.points.find((p) => p.us === rows[0].p99_us).share, 0.01);
  assert.equal(s.points.find((p) => p.us === rows[0].p999_us).share, 0.001);
  for (let i = 1; i < s.points.length; i++) assert.ok(s.points[i].us >= s.points[i - 1].us && s.points[i].share <= s.points[i - 1].share, "latency rises as the share falls");
  assert.equal(C.lineDash(s), "1 3");
  assert.match(s.label, /^diskspd 2\.3\.0/);
});

test("real Iometer CSV: no histogram or percentiles, but its coarse buckets draw a step tail labelled from buckets", () => {
  const rows = C.rowsOfImportedRun(imp("sample-win-iometer-rnd4k-q1-read.csv"));
  const { series, skipped } = C.tailOverlay(rows);
  assert.equal(skipped.length, 0);
  assert.equal(series.length, rows.length);
  const s = series[0];
  assert.equal(s.fromBuckets, true);
  assert.equal(s.fromPercentiles, false);
  assert.equal(C.lineDash(s), "6 2 2 2");
  // 0-50 us holds 39659 of 95280 I/Os, so the share slower than 50 us is 1 - 39659/95280
  const at50 = s.points.filter((p) => p.us === 50);
  assert.ok(at50.length >= 1);
  assert.equal(at50[0].share, Number((1).toPrecision(12)));
  assert.equal(at50[at50.length - 1].share, Number(((95280 - 39659) / 95280).toPrecision(12)));
  assert.ok(s.points.every((p) => p.us > 0 && p.share >= 0 && p.share <= 1));
});

test("Iometer and DiskSpd imports compare as separate tools and display their reported MB/s", () => {
  const [iometer] = C.rowsOfImportedRun(imp("sample-win-iometer-rnd4k-q1-read.csv"));
  const [diskspd] = C.rowsOfImportedRun(imp("sample-win-diskspd-xml-rnd4k-q1-read.xml"));
  assert.equal(iometer.key, diskspd.key, "the real inputs have the same 4 KiB QD1 read shape");
  assert.equal(iometer.tool, "iometer");
  assert.equal(diskspd.tool, "diskspd");
  assert.ok(iometer.importedRow.buckets.length > 0, "Iometer coarse response-time evidence remains attached");
  assert.ok(diskspd.importedRow.percentiles.length > 0, "DiskSpd printed percentile evidence remains attached");
  assert.ok(C.tailOverlay([iometer]).series.length > 0, "Iometer's coarse buckets remain usable as a latency curve");
  assert.ok(C.tailOverlay([diskspd]).series.length > 0, "DiskSpd's printed percentiles remain usable as a latency curve");
  assert.equal(C.throughputMBps(iometer), iometer.mbps / 1e6, "imported rows are bytes per second; the view shows MB/s");
  assert.equal(C.throughputMBps(diskspd), diskspd.mbps / 1e6, "DiskSpd import is bytes per second like every adapter");

  const repeated = [iometer, diskspd].flatMap((row) => [1, 2, 3].map((factor, index) => ({
    ...row,
    id: `${row.tool}-${index}`,
    runKey: `${row.tool}-run-${index}`,
    iops: row.iops * factor,
    mbps: row.mbps * factor,
  })));
  const zones = C.zonesByRow(repeated, "iops");
  const ranks = C.rankRows(repeated, "iops");
  for (const tool of ["iometer", "diskspd"]) {
    const series = repeated.filter((row) => row.tool === tool);
    assert.deepEqual(series.map((row) => ranks.get(row.id)), [3, 2, 1], `${tool} ranks only against its own runs`);
    assert.equal(zones.get(series[0].id).zone.n, 3, `${tool} has its own zone`);
    assert.ok(zones.get(series[0].id).group.startsWith(`${tool}|`));
    assert.equal(C.landscapeSessions(repeated, series[0].key, tool), 0, `${tool} lacks histograms for the 3D view`);
    assert.equal(C.landscape(repeated, series[0].key, tool).length, 0, `${tool} falls back to its own 2D latency curve`);
  }
  assert.equal(C.toolsOf(repeated).sort().join(","), "diskspd,iometer");
});

test("three-pass Iometer comparison keeps every pass as a distinct imported point", () => {
  const rows = C.rowsOfImportedRun(imp("sample-win-iometer-rnd4k-q16t16-read.csv"));
  assert.equal(rows.length, 3);
  assert.equal(new Set(rows.map((row) => row.id)).size, 3);
  assert.deepEqual(rows.map((row) => row.iops), [924805.262034, 924240.643257, 873477.425531]);
  assert.ok(rows.every((row) => row.tool === "iometer" && row.importedRow.qd === 16 && row.importedRow.threads === 16));
});

test("bucketTail: a flat share within each bucket, dropping at its upper edge; open-ended last bucket drops at its lower edge", () => {
  const pts = C.bucketTail([{ lo_us: 0, hi_us: 50, count: 50 }, { lo_us: 50, hi_us: 100, count: 30 }, { lo_us: 100, hi_us: null, count: 20 }]);
  assert.deepEqual(pts, [
    { us: 50, share: 1 },
    { us: 50, share: 0.5 },
    { us: 50, share: 0.5 },
    { us: 100, share: 0.5 },
    { us: 100, share: 0.2 },
    { us: 100, share: 0.2 },
    { us: 100, share: 0 },
  ]);
  assert.deepEqual(C.bucketTail([{ lo_us: 0, hi_us: 50, count: 0 }]), []);
});

test("a row with percentiles uses them for the ladder: p95 and p99.99 come from the printed list", () => {
  const [r] = C.rowsOfImportedRun(imp("sample-linux-fio-qd32.json"));
  const g = C.ladderOf(r);
  assert.equal(g[1].label, "p95");
  assert.equal(g[1].us, r.importedRow.percentiles.find((k) => k.p === 95).us);
  assert.equal(g[4].label, "p99.99");
  assert.equal(g[4].us, r.importedRow.percentiles.find((k) => Math.abs(k.p - 99.99) < 1e-9).us);
});

test("real fio files: one with a histogram is drawn as a curve; the Linux fixture one with percentiles only is dotted", () => {
  const withHist = C.tailOverlay(C.rowsOfImportedRun(imp("sample-win-fio-rnd4k-q1-read.json")));
  assert.equal(withHist.series[0].fromPercentiles, false);
  assert.equal(C.lineDash(withHist.series[0]), undefined);
  const pctOnly = C.tailOverlay(C.rowsOfImportedRun(imp("sample-linux-fio-qd32.json")));
  assert.equal(pctOnly.series.length, 1);
  assert.equal(pctOnly.series[0].fromPercentiles, true);
  assert.equal(pctOnly.series[0].points.length, C.rowsOfImportedRun(imp("sample-linux-fio-qd32.json"))[0].importedRow.percentiles.length, "every fio percentile (none is 0 or 100)");
  assert.ok(pctOnly.series[0].points.length > 3);
});

test("the four tools on real files each get their own colour in one comparison, and the colour does not depend on row order", () => {
  const mapio = rowsOfRuns(runs.filter((x) => x.f === "sample-old-04.json"));
  const all = [...mapio, ...C.rowsOfImportedRun(imp("sample-win-fio-rnd4k-q1-read.json")), ...C.rowsOfImportedRun(imp("sample-win-diskspd-xml-rnd4k-q1-read.xml")), ...C.rowsOfImportedRun(imp("sample-win-iometer-rnd4k-q1-read.csv"))];
  const colours = new Map(all.map((r) => [r.tool, C.toolColor(r.tool)]));
  assert.equal(colours.size, 4);
  assert.equal(new Set(colours.values()).size, 4);
  const reversed = [...all].reverse();
  for (const r of reversed) assert.equal(C.toolColor(r.tool), colours.get(r.tool));
});

test("landscape sessions: one session of a test gives 1 (the view then shows the 2D tail); the Windows fixture QD32 test has 6", () => {
  const linuxhost = rowsOfRuns(runs.filter((x) => x.f === "sample-linux-ver-result.json"));
  const key = linuxhost[0].key;
  assert.equal(C.landscapeSessions(linuxhost, key, "MapIO"), 1);
  assert.equal(C.landscapeSessions(rowsOfRuns(runs), key, "MapIO"), 1, "no other run has this test shape");
  assert.equal(C.landscapeSessions(rowsOfRuns(runs), Q32, "MapIO"), 6);
  assert.equal(C.landscapeSessions(rowsOfRuns(runs), Q32, "fio"), 0, "no fio rows: no session");
});

// ---- direction: Read / Write / Total for the tail and the ladder (CompareView's selector) ----------------------------
// A row that did not record the chosen direction is left out and listed as not recorded; it is never drawn as zero.
const IMPORTS = await import("../../src/import/index.ts");
const IMPORT_DIR = new URL("./fixtures/import/", import.meta.url);
const importRows = (f) => C.rowsOfImportedRun(IMPORTS.importFile(f, readFileSync(new URL(f, IMPORT_DIR), "utf8")));
const dirLabel = (r) => `${r.tool} ${r.version} · ${r.runLabel} · ${r.name}`;

test("direction Total is the row as saved (the default: nothing changes)", () => {
  const rows = importRows("fio-mixed-g.json");
  const v = C.directionView(rows, "total");
  assert.equal(v.missing.length, 0);
  assert.equal(v.rows.length, rows.length);
  v.rows.forEach((r, i) => assert.equal(r, rows[i]));
});

test("real fio mixed (Windows fixture): Read shows the read row's own list, Write the write row's; the other row is not recorded, not zero", () => {
  const rows = importRows("fio-mixed-g.json");
  assert.deepEqual(rows.map((r) => r.name), ["mixed7030 read", "mixed7030 write"]);
  const [rd, wr] = rows;
  const rv = C.directionView(rows, "read");
  assert.equal(rv.rows.length, 1);
  assert.equal(rv.rows[0].name, "mixed7030 read");
  assert.deepEqual(rv.missing, [dirLabel(wr)], "the write row has no read list: not recorded for Read");
  assert.equal(rv.rows[0].importedRow.p99_us, 218.112, "p99 of the read list, us (218112 ns)");
  assert.equal(C.ladderOf(rv.rows[0]).find((g) => g.p === 99).us, 218.112);
  assert.equal(rv.rows[0].p99_us, 218.112);
  const wv = C.directionView(rows, "write");
  assert.equal(wv.rows.length, 1);
  assert.equal(wv.rows[0].name, "mixed7030 write");
  assert.deepEqual(wv.missing, [dirLabel(rd)]);
  assert.equal(C.ladderOf(wv.rows[0]).find((g) => g.p === 99).us, 101.888, "p99 of the write list, us (101888 ns)");
  // the tail of each direction is drawn from its own histogram (bins), and only the recorded rows are in it
  assert.equal(C.tailOverlay(rv.rows).series.length, 1);
  assert.equal(C.tailOverlay(wv.rows).series.length, 1);
  assert.equal(C.tailOverlay(rv.rows).series[0].ios, 2533921);
  assert.equal(C.tailOverlay(wv.rows).series[0].ios, 1086490);
});

test("real DiskSpd read-only (R:): Read keeps the row as it is; Write leaves it out (no zero write list)", () => {
  const rows = importRows("r-diskspd-text-4k-q1-read.txt");
  assert.ok(rows.length >= 1);
  const rv = C.directionView(rows, "read");
  assert.equal(rv.missing.length, 0);
  rv.rows.forEach((r, i) => {
    assert.equal(r.importedRow.p99_us, rows[i].importedRow.p99_us);
    assert.equal(r.p99_us, rows[i].p99_us);
  });
  const wv = C.directionView(rows, "write");
  assert.equal(wv.rows.length, 0);
  assert.equal(wv.missing.length, rows.length);
  assert.equal(C.tailOverlay(wv.rows).series.length, 0, "nothing drawn for Write, no zero curve");
});

const mixedImport = {
  tool: "diskspd", version: "2.3", source_file: "mixed.xml", label: "mixed", when_ms: null, notes: [],
  rows: [{ name: "mix", bs: 4096, qd: 1, threads: 1, read_pct: 70, seq: false, iops: 1, mbps: 1, hist: [], ios: 2000,
    percentiles: [{ p: 50, us: 30 }, { p: 99, us: 200 }], percentiles_r: [{ p: 50, us: 20 }, { p: 99, us: 100 }], percentiles_w: [{ p: 50, us: 50 }, { p: 99, us: 400 }],
    p50_us: 30, p99_us: 200 }],
};

test("synthetic DiskSpd mixed: Read and Write use their own lists for the ladder and the dotted tail; Total is the Total list", () => {
  const rows = C.rowsOfImportedRun(mixedImport);
  const p99 = (r) => C.ladderOf(r).find((g) => g.p === 99).us;
  assert.equal(p99(C.directionView(rows, "total").rows[0]), 200);
  const rd = C.directionView(rows, "read").rows[0];
  assert.equal(p99(rd), 100);
  assert.equal(rd.p99_us, 100);
  const wr = C.directionView(rows, "write").rows[0];
  assert.equal(p99(wr), 400);
  assert.equal(wr.p50_us, 50);
  const t = C.tailOverlay([wr]).series[0];
  assert.equal(t.fromPercentiles, true);
  assert.deepEqual(t.points, [{ us: 50, share: 0.5 }, { us: 400, share: 0.01 }]);
});

test("MapIO rows: Read keeps a read-only row, a row with no read share is not recorded", () => {
  const mapio = rowsOfRuns(NEW);
  const rv = C.directionView(mapio, "read");
  const readOnly = mapio.filter((r) => r.shape.read_pct >= 100);
  assert.equal(rv.rows.length, readOnly.length);
  assert.equal(rv.missing.length, mapio.length - readOnly.length);
  const wv = C.directionView(mapio, "write");
  assert.equal(wv.rows.length + wv.missing.length, mapio.length);
  assert.ok(wv.rows.every((r) => r.shape.read_pct <= 0));
});

test("CompareView wires the selector to directionView and says what is not recorded", () => {
  const src = readFileSync(new URL("../../src/components/charts/CompareView.tsx", import.meta.url), "utf8");
  assert.match(src, /Tail and ladder show/);
  assert.match(src, /directionView\(drawn, dir\)/);
  assert.match(src, /Not recorded for \{DIRECTION_LABEL\[dir\]\}/);
  assert.match(src, /useState<Direction>\("total"\)/);
  assert.match(src, /Application metric/);
  assert.match(src, /Publication reference/);
  assert.match(src, /Mismatch or missing evidence/);
});

test("partial and errored rows are excluded from comparison ranks and zones", () => {
  const partialRun = { ...synth(fix.fixedAtMs + 1000, "iocp"), id: 100, results: [
    { ...synth(fix.fixedAtMs + 1000, "iocp").results[0], flags: ["stopped_partial"], iops: 900 },
  ] };
  const completeRun = { ...synth(fix.fixedAtMs + 1000, "iocp"), id: 101, results: [
    { ...synth(fix.fixedAtMs + 1000, "iocp").results[0], iops: 100 },
  ] };
  const rows = [...C.rowsOfMapioRun(partialRun), ...C.rowsOfMapioRun(completeRun)];
  const ranks = C.rankRows(rows, "iops");
  assert.equal(ranks.get(rows[0].id), null, "partial result has no rank");
  assert.equal(ranks.get(rows[1].id), 1, "complete result ranks among eligible results");
  const zones = C.zonesByRow(rows, "iops");
  assert.equal(zones.get(rows[0].id).zone, null, "partial result does not create a comparison zone");
  assert.equal(zones.get(rows[1].id).zone, null, "one eligible run is below the zone minimum");

  const failedWithCompletedRow = { ...synth(fix.fixedAtMs + 1000, "iocp"), id: 102, outcome: "failed", results: [
    { ...synth(fix.fixedAtMs + 1000, "iocp").results[0], iops: 800 },
  ] };
  const retained = C.rowsOfMapioRun(failedWithCompletedRow);
  assert.equal(retained.length, 1, "completed result remains available to inspect after a later run failure");
  assert.equal(retained[0].iops, 800);
  assert.equal(C.rankRows(retained, "iops").get(retained[0].id), null, "failed run outcome is not rankable");
  assert.equal(C.zonesByRow(retained, "iops").get(retained[0].id).zone, null, "failed run outcome does not seed a zone");
  const stopped = C.rowsOfMapioRun({ ...failedWithCompletedRow, id: 103, outcome: undefined, status: "stopped" });
  assert.equal(stopped.length, 1, "stopped run's measured row remains inspectable");
  assert.equal(C.rankRows(stopped, "iops").get(stopped[0].id), null, "legacy stopped status is incomplete even without an outcome field");

  const imported = (validity, id, iops) => C.rowsOfImportedRun({
    tool: "fio", version: "fio-3.43", source_file: `${id}.json`, source_digest: id, label: id,
    rows: [{ name: "read", bs: 4096, qd: 8, threads: 1, read_pct: 100, seq: false, iops, mbps: iops * 4096, hist: [], ios: 100 }], notes: [],
    ...(validity ? { evidence: { schema_version: 1, validity } } : {}),
  })[0];
  const fioRows = [imported(["fio_job_error"], "errored", 900), imported(undefined, "complete", 100)];
  assert.equal(C.rankRows(fioRows, "iops").get(fioRows[0].id), null, "fio job error is excluded from ranks");
  assert.equal(C.rankRows(fioRows, "iops").get(fioRows[1].id), 1, "complete fio result still ranks");
  const fioZoneRows = [100, 110, 120].map((iops, i) => imported(undefined, `valid-${i}`, iops));
  const errored = imported(["fio_job_error"], "high-error", 10000);
  const fioZones = C.zonesByRow([...fioZoneRows, errored], "iops");
  assert.equal(fioZones.get(errored.id).zone.n, 3, "errored import does not affect the zone sample");
  assert.equal(fioZones.get(errored.id).outlier, false, "errored import is not classified against the valid zone");
  assert.equal(fioZones.get(fioZoneRows[0].id).zone.n, 3);
});

// Imported rows are bytes per second (every adapter), and the compare view shows MB/s. One known fixture per tool, with the
// MB/s value the tool printed (or, for the synthetic fio, bw_bytes / 1e6 by hand).
test("compare view shows each import adapter's throughput in MB/s (bytes per second stored)", async () => {
  const I = await import("../../src/import/index.ts");
  const view = (file, text = readFileSync(new URL(`./fixtures/import/${file}`, import.meta.url), "utf8")) => {
    const run = I.importFile(file, text);
    return { run, shown: C.rowsOfImportedRun(run).map((r) => C.throughputMBps(r)) };
  };
  const near = (a, b, rel = 1e-6) => assert.ok(Math.abs(a - b) <= Math.abs(b) * rel + 1e-9, `${a} vs ${b}`);
  // fio: the synthetic bw_bytes 7006000000 (a fio JSON job) shows 7006 MB/s.
  const fio = JSON.stringify({ "fio version": "fio-3.41", jobs: [{ jobname: "rr", "job options": { rw: "randread", bs: "4096", iodepth: "1", numjobs: "1" }, read: { bw_bytes: 7006000000, bw: 6841797, iops: 1710449.2, runtime: 10000, total_ios: 17104492, io_bytes: 70060000000, clat_ns: { percentile: { "50.000000": 500, "99.000000": 900 }, mean: 550, min: 400, max: 2000, stddev: 40 } }, write: {}, usr_cpu: 1, sys_cpu: 1 }] });
  const f = view("syn-fio.json", fio);
  assert.equal(f.run.speed_unit, "bytes_per_second");
  assert.equal(f.run.rows[0].mbps, 7006000000);
  near(f.shown[0], 7006);
  // fio, Linux fixture QD32 (real): 3225996 KiB/s -> 3303.42 MB/s.
  near(view("sample-linux-fio-qd32.json").shown[0], 3225996 * 1024 / 1e6);
  // Iometer CSV on Windows fixture "MBps (Decimal)" 77.819053 -> 77.819053 MB/s.
  near(view("sample-win-iometer-rnd4k-q1-read.csv").shown[0], 77.819053);
  // DiskSpd text on R: 1018363904 bytes over 5.01 s -> 203.266 MB/s.
  near(view("r-diskspd-text-4k-q1-read.txt").shown[0], 1018363904 / 1e6 / 5.01);
  // DiskSpd XML on Windows fixture BytesCount 741068800 over 10 s -> 74.10688 MB/s.
  near(view("sample-win-diskspd-xml-rnd4k-q1-read.xml").shown[0], 741068800 / 1e6 / 10);
  // CrystalDiskMark engine text on Windows fixture SEQ 1MiB Q8T1 read printed 7361.538 MB/s.
  near(view("sample-win-cdm-engine.txt").shown[0], 7361.538);
  // ioping text (Linux fixture): "79.7 MiB/s" -> 83.5718 MB/s.
  near(view("sample-linux-ioping-rnd4k-direct.txt").shown[0], 79.7 * 1.048576);
  // elbencho JSON (Linux fixture, QD32): bytes/s 3227679877 -> 3227.679877 MB/s.
  near(view("sample-linux-elbencho-qd32.json").shown[0], 3227.679877);
});

test("saved imports from before speed_unit keep their meaning: adapter rows are MB/s, normalized-run rows were bytes/s", async () => {
  const legacyFio = { tool: "fio", version: "3.41", source_file: "x.json", label: "x", notes: [], rows: [{ name: "r", bs: 4096, qd: 1, threads: 1, read_pct: 100, seq: false, iops: 1, mbps: 7006, hist: [], ios: 1 }] };
  const tagged = { ...legacyFio, speed_unit: "bytes_per_second", rows: [{ ...legacyFio.rows[0], mbps: 7006000000 }] };
  const normalized = { ...legacyFio, tool: "normalized-run", rows: [{ ...legacyFio.rows[0], mbps: 7006000000 }] };
  assert.equal(C.rowsOfImportedRun(legacyFio)[0].mbps, 7006000000, "a saved fio row of 7006 MB/s is shown as bytes per second");
  assert.equal(C.throughputMBps(C.rowsOfImportedRun(legacyFio)[0]), 7006);
  assert.equal(C.throughputMBps(C.rowsOfImportedRun(tagged)[0]), 7006);
  assert.equal(C.throughputMBps(C.rowsOfImportedRun(normalized)[0]), 7006, "a normalized-run file was always bytes per second");
  assert.equal(legacyFio.rows[0].mbps, 7006, "the stored row is not rewritten, so the saved identity does not change");
  const { importedRunIdentity } = await import("../../src/charts/contracts.ts");
  assert.equal(importedRunIdentity(legacyFio), importedRunIdentity({ ...legacyFio, rows: [...legacyFio.rows] }));
});
