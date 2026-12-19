// Results checks (device-free): fio export per OS, provenance in the table text, CSV, HTML and SVG exports,
// old-format records, and the comparison chips. Run: node --test scripts/checks/p3results.test.mjs
import "./tsResolve.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";

const BP = await import("../../src/benchProfile.ts");
const RP = await import("../../src/resultProvenance.ts");
const BV = await import("../../src/benchValidity.ts");

const profile = (over = {}, rowOver = {}) => ({
  ...BP.base("t", [BP.row({ seq: false, bs: 4096, read: 100, qd: 32, threads: 1, ...rowOver })], { size_mb: 1024, secs: 10 }),
  ...over,
});

test("replay speed exports as fio's replay_time_scale percent, never as replay_scale (offset divisor)", () => {
  const fast = BP.exportFio(profile({}, { replay_trace: "t.iolog", replay_scale: 2 }), "/x", "linux");
  assert.doesNotMatch(fast, /^replay_scale=/m, "fio's replay_scale divides byte offsets by an integer");
  assert.match(fast, /^read_iolog=t\.iolog$/m);
  assert.match(fast, /^replay_time_scale=200$/m, "fio: 200 means twice the original rate");
  assert.match(BP.exportFio(profile({}, { replay_trace: "t.iolog", replay_scale: 0.5 }), "/x", "linux"), /^replay_time_scale=50$/m);
  const odd = BP.exportFio(profile({}, { replay_trace: "t.iolog", replay_scale: 1.234 }), "/x", "linux");
  assert.doesNotMatch(odd, /^replay_time_scale=/m, "a speed that is not a whole percent is not exported as a rounded value");
  assert.match(odd, /^; Row "[^"]*": replay speed 1\.234 is not a whole percent/m);
});

test("fio export writes read_iolog / write_iolog only for an accepted trace name and never echoes a refused one", () => {
  const bad = [
    "/x/t.iolog",
    "C:\\Windows\\t.iolog",
    "t.iolog\nexec_prerun=calc.exe",
    "\\\\server\\share\\t.iolog",
    "../t.iolog",
  ];
  for (const name of bad) {
    const job = BP.exportFio(profile({}, { replay_trace: name, record_trace: name }), "/x", "linux");
    assert.doesNotMatch(job, /^(read|write)_iolog=/m, JSON.stringify(name));
    assert.doesNotMatch(job, /^exec_/m);
    assert.ok(!job.includes(name.split("\n")[0]), `the refused name ${JSON.stringify(name)} is not echoed`);
    assert.match(job, /^; Row "[^"]*": the replay trace name is not a trace-folder name/m);
    assert.match(job, /^; Row "[^"]*": the recording name is not a trace-folder name/m);
  }
  for (const v of [5, { a: 1 }, ["t.iolog"], true]) {
    const job = BP.exportFio(profile({}, { replay_trace: v, record_trace: v }), "/x", "linux");
    assert.doesNotMatch(job, /^(read|write)_iolog=/m, JSON.stringify(v));
  }
  const ok = BP.exportFio(profile({}, { replay_trace: "sub/t.iolog", record_trace: "out.iolog" }), "/x", "linux");
  assert.match(ok, /^read_iolog=sub\/t\.iolog$/m);
  assert.match(ok, /^write_iolog=out\.iolog$/m);
});

test("fio export takes the replay speed only as a finite number and never echoes another value", () => {
  for (const v of ["2", "1.5\nexec_prerun=calc.exe", NaN, Infinity, { x: 1 }, null]) {
    const job = BP.exportFio(profile({}, { replay_trace: "t.iolog", replay_scale: v }), "/x", "linux");
    assert.doesNotMatch(job, /^replay_time_scale=/m, String(v));
    assert.doesNotMatch(job, /exec_prerun/);
    assert.doesNotMatch(job, /replay speed/, "no comment about a speed that is not a number");
  }
});

test("an imported profile keeps the trace fields only as a string or a finite number", () => {
  const text = JSON.stringify({
    name: "x",
    rows: [
      { read: 0, replay_trace: 5, record_trace: { a: 1 }, replay_scale: "2", replay_idle_cap_ms: "9" },
      { read: 0, replay_trace: "t.iolog", record_trace: "o.iolog", replay_scale: 2, replay_idle_cap_ms: 50 },
    ],
  });
  const p = BP.parseProfileJson(text);
  const [a, b] = p.rows;
  for (const k of ["replay_trace", "record_trace", "replay_scale", "replay_idle_cap_ms"]) assert.equal(a[k], undefined, k);
  assert.deepEqual([b.replay_trace, b.record_trace, b.replay_scale, b.replay_idle_cap_ms], ["t.iolog", "o.iolog", 2, 50]);
  const t = BP.toTest({ ...BP.row({ read: 0 }), replay_trace: 7, record_trace: ["x"], replay_scale: "3", replay_idle_cap_ms: NaN });
  for (const k of ["replay_trace", "record_trace", "replay_scale", "replay_idle_cap_ms"]) assert.equal(t[k], undefined, k);
});

test("fio export names the engine of the OS it runs on and never refills buffers", () => {
  const p = profile();
  const win = BP.exportFio(p, "T:\\f.bin", "windows");
  const lin = BP.exportFio(p, "/dev/shm/f.bin", "linux");
  assert.match(win, /^ioengine=windowsaio$/m);
  assert.match(lin, /^ioengine=io_uring$/m);
  assert.doesNotMatch(lin, /windowsaio/);
  for (const t of [win, lin, BP.exportFio(profile({ pattern: "zero" }), "/x", "linux")]) assert.doesNotMatch(t, /refill_buffers/, "refill_buffers=1 cost 23% in the parity runs");
  assert.match(BP.exportFio(profile({ pattern: "zero" }), "/x", "linux"), /^zero_buffers=1$/m);
  assert.match(BP.exportFio(p, "/x", "macos"), /^ioengine=posixaio$/m);
});

test("norandommap keeps MapIO's meaning: MapIO's default samples with replacement, which is fio's norandommap=1", () => {
  const dflt = BP.exportFio(profile(), "/x", "linux");
  assert.match(dflt, /^norandommap=1$/m, "default random offsets repeat, as in fio with norandommap=1");
  const noRepeat = BP.exportFio(profile({}, { no_repeat: true }), "/x", "linux");
  assert.doesNotMatch(noRepeat, /^norandommap/m, "MapIO's no-repeat map is fio's default tracking: no key");
  const legacyNoRepeat = BP.exportFio(profile({}, { norandommap: true }), "/x", "linux");
  assert.doesNotMatch(legacyNoRepeat, /^norandommap/m, "legacy norandommap alias still maps to no_repeat");
  assert.equal(BP.toConfig(profile({}, { norandommap: true }), "E:", "legacy").tests[0].no_repeat, true);
  assert.doesNotMatch(BP.exportFio(profile({}, { seq: true }), "/x", "linux"), /^norandommap=/m, "sequential rows have no random map");
});

test("fio export of a latency search claims the goal it shares with fio, not an identical schedule", () => {
  const p = { ...profile(), sweep: { kind: "latency_search", target_us: 500, percentile: 99, max_qd: 256 } };
  const t = BP.exportFio(p, "/x", "linux");
  assert.match(t, /^latency_target=500$/m, "the target and percentile carry over");
  assert.match(t, /^latency_percentile=99$/m);
  assert.doesNotMatch(t, /same search/, "fio's documented search schedule is not shown to be MapIO's");
  assert.match(t, /^; .*same goal.*schedules? .*not comparable until both are run/m, "the comment says the goal matches and the results are not comparable yet");
});

test("the start wait limit is carried to the engine and set in the editor; empty means no limit", async () => {
  const limited = BP.toConfig(profile({ start_control: { name: "g1", wait_limit_s: 90 } }), "G:", "t");
  assert.equal(limited.start_control?.wait_limit_s, 90, "the limit reaches the engine, which checks it before any I/O");
  const open = BP.toConfig(profile({ start_control: { name: "g1" } }), "G:", "t");
  assert.equal(open.start_control?.wait_limit_s, undefined, "no limit: the run waits indefinitely");
  const { readFile } = await import("node:fs/promises");
  const src = await readFile(new URL("../../src/components/BenchEditor.tsx", import.meta.url), "utf8");
  assert.match(src, /Start wait limit/, "the editor shows the setting");
  assert.match(src, /wait_limit_s: n/, "the editor sets the limit from its number field");
});

test("fio export carries the knobs fio can express, per thread where fio is per job", () => {
  const t = BP.exportFio(profile({}, { threads: 4, rate_iops: 4000, think_us: 50, align: 8192, dist: "zipf:1.1", compress_pct: 50, dedupe_pct: 30, fsync_every: 8 }), "/x", "linux");
  for (const re of [/^rate_iops=1000$/m, /^thinktime=50$/m, /^blockalign=8192$/m, /^random_distribution=zipf:1.1$/m, /^buffer_compress_percentage=50$/m, /^dedupe_percentage=30$/m, /^fdatasync=8$/m]) assert.match(t, re);
  assert.doesNotMatch(BP.exportFio(profile({}, { latency_target_us: 500 }), "/x", "linux"), /latency_target=/, "fio's latency_target changes the depth; MapIO's only flags: not exported");
});

const old = {
  name: "RND 4K Q32 read", bs: 4096, qd: 32, threads: 1, seq: false, read_pct: 100, pre: false, passes: 1, pass_mbps: [3.1e9],
  secs: 5, bytes_r: 1e10, bytes_w: 0, ops_r: 2441406, ops_w: 0, mbps: 3.1e9, iops: 760000, lat_avg_us: 40, p50_us: 38, p95_us: 60, p99_us: 80,
  p999_us: 120, p9999_us: 300, p99999_us: 900, p999999_us: 1000, max_us: 1500, slowest_pct: 90, retested: false, steady: null, steady_at_s: 0, hist: [], series: [],
};
const modern = {
  ...old, name: "RND 4K Q1 read", passes: 3, headline_policy: "median", pass_mbps: [3.0e9, 3.1e9, 3.3e9], mbps: 3.1e9, median_mbps: 3.1e9, min_mbps: 3.0e9, max_mbps: 3.3e9,
  pass_cv: 0.047, median_ci_low: undefined, ops_r: 500, too_few_ios: ["p99.9", "p99.99", "p99.999", "p99.9999"], flags: ["too_few_ios", "passes_over_5pct_apart"], latency_source: "fastest_pass",
};

test("headline basis and latency source are stated for every kind of record", () => {
  assert.equal(RP.headlineBasis(old), "single pass");
  assert.equal(RP.headlineBasis(modern), "median of 3 passes");
  assert.equal(RP.headlineBasis({ ...modern, headline_policy: "peak" }), "fastest of 3 passes (peak)");
  assert.match(RP.headlineBasis({ ...old, steady_whole_mbps: 4e9 }), /last 5 steady-state rounds/);
  assert.equal(RP.latencySource(modern), "fastest pass");
  assert.match(RP.latencySource({ ...modern, latency_source: undefined }), /older record/);
  assert.equal(RP.latencySource({ ...old, latency_source: undefined }), "the one measured pass");
  assert.match(RP.latencySource({ ...old, latency_source: "fastest_pass_whole_run" }), /whole measurement/);
});

test("spread, I/O count and provenance lines show median, min, max, CV and the starved percentiles", () => {
  const s = RP.spreadLine(modern);
  assert.match(s, /median 3100\.00 MB\/s/);
  assert.match(s, /range 3000\.00 MB\/s to 3300\.00 MB\/s/);
  assert.match(s, /CV 4\.7%/);
  assert.match(s, /95% median interval not reached/);
  assert.equal(RP.spreadLine(old), "", "one pass has no spread to show");
  assert.match(RP.ioCountLine(modern), /500 requests · too few I\/Os for p99\.9, p99\.99/);
  assert.equal(RP.ioCountLine(old), "2,441,406 requests");
  const lines = RP.provenanceLines(modern).join("\n");
  assert.match(lines, /Speed \/ IOPS: median of 3 passes/);
  assert.match(lines, /Latency, percentiles, histogram and trace: fastest pass/);
});

test("passthrough_issue: the note reaches the provenance lines and the CSV; a row without it stays blank", () => {
  const note = "Windows SCSI pass-through serializes these commands: not of the drive or MapIO; the 30k IOPS cap is the path.";
  const pt = { ...modern, passthrough_issue: { pending: 1000, done_in_call: 0, note } };
  const lines = RP.provenanceLines(pt);
  assert.ok(lines.includes(note), "the note is its own line");
  assert.ok(lines.includes("Passthrough: 1000 calls pending, 0 finished inside the call."));
  assert.doesNotMatch(RP.provenanceLines(modern).join("\n"), /Passthrough/);
  const headers = [...BV.CSV_VALIDITY_HEADERS, ...RP.CSV_PROVENANCE_HEADERS];
  const cells = [...BV.csvValidityCells(pt), ...RP.csvProvenanceCells(pt)];
  assert.equal(cells.length, headers.length, "one cell per header");
  const m = Object.fromEntries(headers.map((h, i) => [h, cells[i]]));
  assert.equal(m.passthrough_pending, 1000);
  assert.equal(m.passthrough_done_in_call, 0);
  assert.equal(m.passthrough_note, note);
  const plain = [...BV.csvValidityCells(modern), ...RP.csvProvenanceCells(modern)];
  assert.equal(plain.length, headers.length);
  const pm = Object.fromEntries(headers.map((h, i) => [h, plain[i]]));
  assert.equal(pm.passthrough_pending, "");
  assert.equal(pm.passthrough_note, "");
});

test("the CSV carries validity, I/O counts, spread and provenance for new and old records", () => {
  const headers = [...BV.CSV_VALIDITY_HEADERS, ...RP.CSV_PROVENANCE_HEADERS];
  for (const r of [old, modern]) {
    const cells = [...BV.csvValidityCells(r), ...RP.csvProvenanceCells(r)];
    assert.equal(cells.length, headers.length, "one cell per header");
    assert.ok(cells.every((c) => !/undefined|NaN/.test(String(c))), JSON.stringify(cells));
  }
  const m = Object.fromEntries(headers.map((h, i) => [h, [...BV.csvValidityCells(modern), ...RP.csvProvenanceCells(modern)][i]]));
  assert.equal(m.headline_basis, "median of 3 passes");
  assert.equal(m.latency_source, "fastest pass");
  assert.equal(m.too_few_ios, "p99.9;p99.99;p99.999;p99.9999");
  assert.equal(m.median_MBps, "3100.00");
  assert.equal(m.pass_cv_pct, "4.70");
  assert.equal(m.verdict, "too-few-ios");
});

const run = (results) => ({ id: 7, label: "run <b>1</b>", drive: "T:", when: 1, size_mb: 1024, secs: 5, results });

test("the HTML report states basis, spread, I/O count, latency source, flags and escapes names", () => {
  const html = RP.buildPtsHtml(run([old, { ...modern, name: "<script>x</script>" }]));
  assert.doesNotMatch(html, /<script>x/);
  assert.match(html, /&lt;script&gt;x/);
  assert.match(html, /median of 3 passes/);
  assert.match(html, /fastest pass/);
  assert.match(html, /too few I\/Os for p99\.9/);
  assert.match(html, /passes_over_5pct_apart/);
  assert.match(html, /n\/a \(too few I\/Os\)/, "p99.99 is withheld for a 500-request row");
  assert.match(html, /older record|the one measured pass/);
  assert.doesNotMatch(html, /undefined|NaN/);
  assert.match(html, /Median of passes/);
});

test("the SVG export names the row, its verdict, flags, I/O count and provenance beside the picture", () => {
  const svg = RP.buildSvgWithCaption("data:image/png;base64,AAAA", 800, 300, modern, [
    { label: "MapIO read <pass>", color: "#4ade80" },
    { label: "Reference", color: "#38bdf8", dashed: true },
  ]);
  assert.match(svg, /<image /);
  assert.match(svg, /MapIO read &lt;pass&gt;/);
  assert.match(svg, /Reference/);
  assert.match(svg, /stroke-dasharray="4 3"/);
  assert.match(svg, /verdict too-few-ios/);
  assert.match(svg, /flags: too_few_ios, passes_over_5pct_apart/);
  assert.match(svg, /median of 3 passes/);
  assert.match(svg, /too few I\/Os for p99\.9/);
  assert.match(svg, /legend and provenance; not a vector drawing/);
  assert.doesNotMatch(RP.buildSvgWithCaption("data:image/png;base64,AAAA", 800, 300, null), /undefined/);
});

test("synthetic preview SVG is marked as unmeasured and omits fake I/O counts", () => {
  const svg = RP.buildSvgWithCaption("data:image/png;base64,AAAA", 800, 300, modern, [], {
    fixtureOnly: true,
    provenance: ["Source: synthetic fixture · App: Browser preview (synthetic)"],
  });
  assert.match(svg, /synthetic fixture/);
  assert.match(svg, /no storage I\/O or performance measurements/);
  assert.doesNotMatch(svg, /I\/O count:/);
});

test("comparison chips render a label and a detail, and a failed comparison is an error chip", () => {
  const diffs = [{ field: "write_through", kind: "setting", a: true, b: false }, { field: "app_version", kind: "app", a: null, b: "0.9" }];
  const chips = RP.diffChipViews(diffs, false);
  assert.equal(chips.length, 1);
  assert.match(chips[0].label, /Not like for like/);
  assert.match(chips[0].detail, /write-through: on vs off/);
  assert.equal(RP.diffChipViews([], false).length, 0);
  assert.equal(RP.diffChipViews(null, true)[0].level, "error");
});

test("an imported profile cannot inject fio keys through the exported job file", () => {
  const evil = "zipf:1.1\nexec_prerun=calc.exe";
  const p = BP.parseProfileJson(JSON.stringify({ name: "x\nexec_prerun=calc", rows: [{ name: "a]\nexec_prerun=calc.exe", seq: false, bs: 4096, read: 100, qd: 1, threads: 1, dist: evil, align: "8192\nexec_postrun=x", think_us: "5\nx=1", offset_mb: "1\nx=2", rate_iops: "9\nx=3", compress_pct: "1\nx=4", fsync_every: "2\nx=5" }] }));
  const t = BP.exportFio(p, "/x\nexec_prerun=calc.exe", "linux");
  assert.doesNotMatch(t, /^exec_/m, "no line of the job file starts with an injected key");
  assert.doesNotMatch(t, /x=[1-5]/, "numeric fields that are not finite numbers are not written");
  assert.doesNotMatch(t, /random_distribution=zipf:1.1\s*exec/, "a distribution outside fio's syntax is not written");
  assert.match(BP.exportFio(BP.parseProfileJson(JSON.stringify({ rows: [{ seq: false, bs: 4096, read: 100, qd: 1, threads: 1, dist: "zipf:1.2" }] })), "/x", "linux"), /^random_distribution=zipf:1.2$/m, "a real distribution still exports");
});

test("fio random_distribution is written only where the run accepts it", () => {
  const dist = (r) => BP.exportFio(BP.parseProfileJson(JSON.stringify({ rows: [{ seq: false, bs: 4096, read: 100, qd: 1, threads: 1, ...r }] })), "/x", "linux");
  for (const ok of ["zipf:1.2", "zipf:.5", "zipf:1.", "zipf:0.01", "zipf:10", "pareto:0.1", "pareto:10", "normal:0.01", "normal:1"]) {
    assert.match(dist({ dist: ok }), new RegExp(`^random_distribution=${ok.replace(/\./g, "\\.")}$`, "m"), `${ok} is in the run's range and syntax`);
  }
  for (const bad of ["zipf", "zipf:", "zipf:50", "zipf:0", "pareto:0.05", "pareto:11", "normal:5", "zipf:1e0", "zipf:+1", "zipf:1.2.3", "gauss:1", "uniform"]) {
    assert.doesNotMatch(dist({ dist: bad }), /^random_distribution=/m, `${bad} is refused or a no-op in the run, so it is not written`);
  }
  assert.doesNotMatch(dist({ dist: "zipf:1.2", seq: true }), /^random_distribution=/m, "the run refuses a distribution on a sequential row");
  assert.doesNotMatch(dist({ dist: "zipf:1.2", norandommap: true }), /^random_distribution=/m, "the run refuses a distribution with norandommap");
});

// ---- result checks ----
const EC = await import("../../src/exportCsv.ts");

test("Inside A spread? tests B on the same basis as the table and delta (median), not B's peak", () => {
  const a = { pass_mbps: [3.0e9, 3.1e9, 3.3e9], min_mbps: 3.0e9, max_mbps: 3.3e9, median_mbps: 3.1e9, mbps: 3.3e9 };
  const bPeakInside = { pass_mbps: [2.8e9, 2.9e9, 3.3e9], median_mbps: 2.9e9, mbps: 3.3e9 };
  assert.equal(RP.insideASpread(a, bPeakInside), false, "B's median 2.9 GB/s is below A's range; its peak must not decide");
  assert.equal(RP.insideASpread(a, { ...bPeakInside, median_mbps: 3.2e9 }), true);
  assert.equal(RP.insideASpread(a, { mbps: 3.1e9 }), true, "no medians on B: both columns fall back to headline");
  assert.equal(RP.insideASpread({ pass_mbps: [3e9], mbps: 3e9 }, { mbps: 3e9 }), null, "one pass: unknown");
});

test("fio export: an unknown OS refuses instead of letting fio pick a sync engine that ignores iodepth", () => {
  assert.throws(() => BP.exportFio(profile(), "/x", null), /unknown OS|ioengine/i);
});

test("fio export escapes the Windows drive colon, writes sync=1 for write-through, and lists patterns fio cannot express", () => {
  assert.match(BP.exportFio(profile(), "T:\\fio-test.bin", "windows"), /^filename=T\\:\\fio-test\.bin$/m);
  assert.match(BP.exportFio(profile(), "/dev/shm/a:b", "linux"), /^filename=\/dev\/shm\/a\\:b$/m);
  assert.match(BP.exportFio(profile({ write_through: true }), "T:/x", "windows"), /^sync=1$/m);
  assert.doesNotMatch(BP.exportFio(profile({ write_through: false }), "/x", "linux"), /^sync=/m);
  for (const pat of ["unique", "repeat", "cdm_z"]) {
    const t = BP.exportFio(profile({ pattern: pat }), "/x", "linux");
    assert.match(t, new RegExp(`^; .*${pat}.*no fio equivalent`, "m"));
    assert.doesNotMatch(t, /zero_buffers/);
  }
  assert.doesNotMatch(BP.exportFio(profile({ pattern: "random" }), "/x", "linux"), /no fio equivalent/);
});

test("the default fio file name fits the OS: a drive path on Windows, a directory path elsewhere", () => {
  assert.equal(BP.fioDefaultPath("T:", "windows"), "T:\\fio-test.bin");
  assert.equal(BP.fioDefaultPath("", "windows"), "X:\\fio-test.bin");
  assert.equal(BP.fioDefaultPath("/mnt/nvme/", "linux"), "/mnt/nvme/fio-test.bin");
  assert.equal(BP.fioDefaultPath("T:", "linux"), "/tmp/fio-test.bin", "a Windows drive letter means nothing on Linux");
});

test("importFio reads norandommap the way fio does: absent means offsets are tracked (MapIO no_repeat)", () => {
  const imp = (extra) => BP.importFio(`[global]\nioengine=io_uring\n[j]\nrw=randread\nbs=4k\n${extra}`);
  assert.equal(imp("").rows[0].no_repeat, true);
  assert.ok(!imp("norandommap=1").rows[0].no_repeat);
  assert.ok(!imp("norandommap").rows[0].no_repeat, "a bare key is on in fio");
  assert.ok(!BP.importFio("[j]\nrw=read\nbs=1m").rows[0].no_repeat, "sequential rows carry no map");
});

test("an unknown latency_source is shown as unknown, not as an older record", () => {
  const s = RP.latencySource({ passes: 3, latency_source: "pooled_passes" });
  assert.match(s, /unknown/i);
  assert.match(s, /pooled_passes/);
  assert.doesNotMatch(s, /older record/);
});

test("CSV cells that a spreadsheet would run as a formula get a leading apostrophe; numbers stay numbers", () => {
  const out = EC.toCsv(["n"], [['=HYPERLINK("x")'], ["+1+1"], ["-cmd"], ["@SUM(A1)"], ["-12.50"], [-3], ["3100.00"], ["plain"], ["\t=x"]]);
  const cells = out.replace("\uFEFF", "").split("\r\n").slice(1, -1);
  assert.equal(cells[0], `"'=HYPERLINK(""x"")"`);
  assert.equal(cells[1], "'+1+1");
  assert.equal(cells[2], "'-cmd");
  assert.equal(cells[3], "'@SUM(A1)");
  assert.equal(cells[4], "-12.50", "a signed number string is not a formula");
  assert.equal(cells[5], "-3");
  assert.equal(cells[6], "3100.00");
  assert.equal(cells[7], "plain");
  assert.match(cells[8], /^'/);
});

test("the SVG caption wraps long lines to the picture width instead of clipping", () => {
  const svg = RP.buildSvgWithCaption("data:image/png;base64,AAAA", 360, 200, modern);
  const texts = [...svg.matchAll(/<text [^>]*>([^<]*)<\/text>/g)].map((m) => m[1]);
  assert.ok(texts.length > 3);
  assert.ok(texts.every((t) => t.length <= Math.floor((360 - 16) / 6.6)), JSON.stringify(texts.map((t) => t.length)));
  assert.match(texts.join(" "), /median of 3 passes/);
  const h = Number(/<svg [^>]*height="(\d+)"/.exec(svg)[1]);
  assert.ok(h >= 200 + texts.length * 16, "the band grows with the wrapped lines");
});

test("fio export: Linux write-through is O_DSYNC (sync=dsync); other OSes keep sync=1", () => {
  assert.match(BP.exportFio(profile({ write_through: true }), "/x", "linux"), /^sync=dsync$/m);
  assert.match(BP.exportFio(profile({ write_through: true }), "T:/x", "windows"), /^sync=1$/m);
});

test("fio export warns where fio would not match MapIO: refill cost, think time, per-direction rate, stop rule, repeat and affinity", () => {
  const warn = (rowOver, over = {}) => BP.exportFio(profile(over, rowOver), "/x", "linux");
  assert.match(warn({ compress_pct: 50 }), /^; .*refill_buffers/m, "compress/dedupe make fio refill every write");
  assert.match(warn({ dedupe_pct: 30 }), /^; .*refill_buffers/m);
  assert.doesNotMatch(warn({}), /refill_buffers/);
  assert.match(warn({ qd: 8, think_us: 50 }), /^thinktime_blocks=8$/m, "MapIO thinks per slot and keeps the depth; fio's default blocks=1 collapses it to QD1");
  assert.match(warn({ read: 70, rate_iops: 1000 }), /^; .*rate.*separately/im, "fio applies one rate to reads and writes separately");
  for (const k of [{ stop: "steady", stopVal: 5 }, { stop: "ops", stopVal: 100000 }, { stop: "bytes", stopVal: 1024 }]) assert.match(warn(k), /^; .*time-based/m, "the stop rule is not exported");
  assert.doesNotMatch(warn({}), /^; .*stop rule/m);
  assert.match(warn({}), /^randrepeat=0$/m, "fio repeats one offset sequence by default; MapIO seeds fresh");
  const rep = warn({}, { repeat: 3, affinity: "round_robin" });
  assert.match(rep, /^; .*repeat/m);
  assert.match(rep, /^; .*affinity/m);
  const batched = warn({ qd: 32 });
  assert.match(batched, /^iodepth_batch_submit=32$/m);
  assert.match(batched, /^iodepth_batch_complete_max=32$/m);
  assert.doesNotMatch(warn({ qd: 1 }), /iodepth_batch/);
});

test("compare pairs only rows of the same definition, including paced, flushed, steady-state and clock", () => {
  const b = { seq: false, bs: 4096, qd: 1, threads: 1, read_pct: 100 };
  assert.equal(BV.pairKey(b), "rnd|4096|1|1|100");
  const keys = new Set([BV.pairKey(b), BV.pairKey({ ...b, flush: true }), BV.pairKey({ ...b, steady: true }), BV.pairKey({ ...b, submit_lat_avg_us: 20 }), BV.pairKey({ ...b, lat_stamp: "turnaround" })]);
  assert.equal(keys.size, 5, "each difference separates the pair");
  assert.equal(BV.pairKey({ ...b, flush: false, steady: null, submit_lat_avg_us: null, lat_stamp: "batch" }), BV.pairKey(b), "plain rows still pair");
});

test("the delta is muted at the measured run-to-run noise, not a fixed 2%", () => {
  const r = (cv, passes = 3) => ({ pass_cv: cv, passes });
  assert.equal(BV.deltaNoisePct(r(0.1), r(0.02)), 10, "the larger pass CV, as a percent");
  assert.equal(BV.deltaNoisePct(r(undefined, 1), r(undefined, 1)), null, "one pass each: noise unknown, nothing is muted");
  assert.equal(BV.deltaNoisePct(r(0.03), r(undefined, 1)), 3);
  assert.equal(BV.deltaWithinNoise(5, 10), true);
  assert.equal(BV.deltaWithinNoise(12, 10), false);
  assert.equal(BV.deltaWithinNoise(1, null), false, "no measured noise: even 1% is shown as a change");
});

test("fio export: header notes built from imported affinity or repeat cannot start a new line or key", () => {
  const evil = BP.exportFio(profile({ affinity: "x\nexec_prerun=calc", repeat: "3\nexec_postrun=calc" }), "/x", "linux");
  assert.doesNotMatch(evil, /^exec_p/m);
  for (const l of evil.split("\n")) assert.ok(l === "" || /^[;[]|^[a-z_]+(=|$)/.test(l), `unexpected line: ${l}`);
});

test("compare pairs only rows with the same rate and think time", () => {
  const b = { seq: false, bs: 4096, qd: 1, threads: 1, read_pct: 100 };
  const keys = new Set([BV.pairKey({ ...b, rate_iops: 100 }), BV.pairKey({ ...b, rate_iops: 200 }), BV.pairKey({ ...b, rate_mbps: 5 }), BV.pairKey({ ...b, think_us: 50 }), BV.pairKey({ ...b, think_us: 80 }), BV.pairKey(b)]);
  assert.equal(keys.size, 6);
  assert.equal(BV.pairKey({ ...b, think_us: 0, rate_iops: 0 }), BV.pairKey(b), "zero is no pacing");
});

test("fio export: a flush row is fdatasync on Linux (what MapIO's flush does there) and fsync elsewhere", () => {
  assert.match(BP.exportFio(profile({}, { read: 0, flush: true }), "/x", "linux"), /^fdatasync=1$/m);
  assert.doesNotMatch(BP.exportFio(profile({}, { read: 0, flush: true }), "/x", "linux"), /^fsync=1$/m);
  assert.match(BP.exportFio(profile({}, { read: 0, flush: true }), "T:/x", "windows"), /^fsync=1$/m);
});

test("fio export: a periodic fsync row is fdatasync=N on Linux and fsync=N elsewhere", () => {
  const p = profile({}, { read: 0, fsync_every: 8 });
  assert.match(BP.exportFio(p, "/x", "linux"), /^fdatasync=8$/m);
  assert.doesNotMatch(BP.exportFio(p, "/x", "linux"), /^fsync=8$/m);
  assert.match(BP.exportFio(p, "T:/x", "windows"), /^fsync=8$/m);
  assert.doesNotMatch(BP.exportFio(p, "T:/x", "windows"), /fdatasync/);
});

test("a stopped run that kept buffers shows the restart note from its own field; a failed run is not told twice", () => {
  assert.equal(BV.leakNote({ buffers_leaked: false }), "");
  assert.equal(BV.leakNote(undefined), "");
  assert.match(BV.leakNote({ buffers_leaked: true, error: null }), /restart MapIO/, "a stopped run has no error text");
  assert.match(BV.leakNote({ buffers_leaked: true }), /restart MapIO/);
  assert.equal(BV.leakNote({ buffers_leaked: true, error: "x: 1 I/O request failed. A worker's I/O buffers were kept; restart MapIO to get that memory back." }), "", "the engine already put it in the error");
});

test("settings the run does not apply are listed with the reason, never dropped silently", () => {
  const rows = [BP.row({ seq: false, bs: 4096, read: 0, qd: 4, threads: 1, trim_pct: 10, fsync_every: 4 }), BP.row({ seq: false, bs: 4096, read: 0, qd: 1, threads: 1, fsync_every: 2 })];
  const p = { ...BP.base("t", rows, { size_mb: 64, secs: 1 }), tuning: { prealloc: true } };
  // A profile saved before the engine applied TRIM percent and preallocation has no opt-in: both are dropped with a reason.
  const old = BP.droppedKnobs({ ...p, sync_q1: true });
  assert.ok(old.some((t) => /trim 10%/.test(t)), "without the opt-in the trim is listed as not sent");
  assert.ok(old.some((t) => /Fsync N=4/.test(t)), "QD4 cannot use the blocking path");
  assert.ok(!old.some((t) => /Fsync N=2/.test(t)), "QD1 with sync Q1 is sent to the engine, not dropped");
  assert.ok(old.some((t) => /Preallocation/.test(t)), "without the opt-in preallocation is listed as not sent");
  assert.ok(BP.droppedKnobs({ ...p, sync_q1: false }).some((t) => /Fsync N=2/.test(t)), "without sync Q1 even the QD1 row is dropped");
  assert.deepEqual(BP.droppedKnobs(BP.base("t", [BP.row({ seq: false, bs: 4096, read: 100, qd: 1, threads: 1 })], { size_mb: 64, secs: 1 })), []);
  // toConfig: a profile without the opt-in keeps running exactly as before (no trim, no preallocation sent).
  const cfg = BP.toConfig({ ...p, sync_q1: true }, "X:", "l");
  assert.equal(cfg.tests[0].fsync_every, undefined);
  assert.equal(cfg.tests[1].fsync_every, 2);
  assert.equal(cfg.tuning?.prealloc, undefined, "without the opt-in preallocation is not sent");
  assert.equal(cfg.tests[0].trim_pct, undefined, "without the opt-in the row is not trimmed");
  // With the explicit opt-in both reach the engine and neither is listed as dropped.
  const on = { ...p, sync_q1: true, trim_prealloc_opt_in: true };
  const onList = BP.droppedKnobs(on);
  assert.ok(!onList.some((t) => /trim 10%/.test(t)), "with the opt-in the trim is sent, so not listed");
  assert.ok(!onList.some((t) => /Preallocation/.test(t)), "with the opt-in preallocation is sent, so not listed");
  const onCfg = BP.toConfig(on, "X:", "l");
  assert.equal(onCfg.tuning?.prealloc, true, "preallocation mode reaches the engine");
  assert.equal(onCfg.tests[0].trim_pct, 10, "TRIM percent reaches the engine on its row");
});

test("every flag the engine can put on a row has its own label, never the fallback", () => {
  for (const f of ["exclusive_is_lock_state", "raw_read_volumes_unchecked", "existing_file_fill_unverified", "existing_file_sparse_or_compressed", "existing_file_valid_data_short", "existing_file_valid_data_unknown", "existing_file_changed_during_run", "file_preconditioned", "buffers_leaked", "throttle_unchecked", "throttled", "link_downtrained", "link_below_capable", "reads_of_trimmed_blocks", "earlier_trims_untracked"]) {
    const [line] = BV.flagLines([f]);
    assert.ok(line && !line.startsWith("Flag:"), `${f} has a label`);
  }
  assert.match(BV.flagLines(["no_such_flag_yet"])[0], /^Flag: no_such_flag_yet$/, "an unknown flag is shown by name, never dropped");
});

test("the settings a profile did not send travel in the config, so the run record can carry them", () => {
  const rows = [BP.row({ seq: false, bs: 4096, read: 0, qd: 4, threads: 1, fsync_every: 4 })];
  const p = BP.base("t", rows, { size_mb: 64, secs: 1 });
  assert.equal(BP.toConfig(p, "X:", "l").not_applied?.length, 1);
  assert.equal(BP.toConfig(BP.base("t", [BP.row({ seq: false, bs: 4096, read: 100, qd: 1, threads: 1 })], { size_mb: 64, secs: 1 }), "X:", "l").not_applied, undefined);
});

test("a flush or fsync on an all-read row is not sent and is listed, so a saved profile keeps running", () => {
  const rows = [BP.row({ seq: false, bs: 4096, read: 100, qd: 1, threads: 1, flush: true }), BP.row({ seq: false, bs: 4096, read: 100, qd: 1, threads: 1, fsync_every: 4 }), BP.row({ seq: false, bs: 4096, read: 0, qd: 1, threads: 1, flush: true })];
  const p = { ...BP.base("t", rows, { size_mb: 64, secs: 1 }), sync_q1: true };
  const cfg = BP.toConfig(p, "X:", "l");
  assert.equal(cfg.tests[0].flush, undefined);
  assert.equal(cfg.tests[1].fsync_every, undefined);
  assert.equal(cfg.tests[2].flush, true, "a write row still flushes");
  assert.equal(cfg.not_applied.filter((t) => /all-read/.test(t)).length, 2);
});

test("5.9: steady window, state, cache drop and level shifts reach the CSV and the provenance lines", () => {
  const ss = { ...modern, steady: false, steady_state: "not_reached", steady_window_s: [120, 420], cache_drop: { at_s: 80, before_bps: 3.0e9, after_bps: 1.4e9, bytes_before: 225.6e9 }, changepoints: [{ at_s: 80, before_bps: 3.0e9, after_bps: 1.4e9, bytes_before: 225.6e9 }, { at_s: 300, before_bps: 1.4e9, after_bps: 2.7e9, bytes_before: 5.3e11 }] };
  const headers = [...BV.CSV_VALIDITY_HEADERS, ...RP.CSV_PROVENANCE_HEADERS];
  const cells = [...BV.csvValidityCells(ss), ...RP.csvProvenanceCells(ss)];
  assert.equal(cells.length, headers.length);
  const m = Object.fromEntries(headers.map((h, i) => [h, cells[i]]));
  assert.equal(m.steady_state, "not_reached");
  assert.equal(m.steady_window_s, "120-420");
  assert.equal(m.cache_drop_s, 80);
  assert.equal(m.cache_drop_GB, "225.60");
  assert.equal(m.changepoints_s, "80;300");
  const oldCells = Object.fromEntries(headers.map((h, i) => [h, [...BV.csvValidityCells(old), ...RP.csvProvenanceCells(old)][i]]));
  assert.equal(oldCells.steady_state, "");
  assert.equal(oldCells.changepoints_s, "");
  const lines = RP.provenanceLines(ss).join("\n");
  assert.match(lines, /PTS 2\.0\.2 window: not reached \(window 120-420 s\)/);
  assert.match(lines, /First sustained drop at 80 s after 225\.60 GB/);
  assert.match(lines, /Level changes at 80 s \(-53%\), 300 s \(\+93%\)/);
  assert.doesNotMatch(RP.provenanceLines(old).join("\n"), /PTS 2\.0\.2 window|drop|Level changes/);
  // The PTS window line never reads as the app's own settle gate.
  assert.doesNotMatch(RP.changeLines({ ...ss, steady_state: "reached" }).join("\n"), /Steady state: reached/);
  // An early drop says its baseline was shorter than 10 s.
  assert.match(RP.changeLines({ ...ss, cache_drop: { ...ss.cache_drop, at_s: 4, early_baseline: true } }).join("\n"), /baseline under 10 s/);
});

test("RC-1 / M24: thermal snapshots reach the CSV and a row line; a row with none stays blank", () => {
  const th = { ...modern, flags: ["throttled"], thermal_start: { temp_k: 313, warn_temp_k: 343, wctt_min: 10, cctt_min: 0, tmt1_count: 0, tmt2_count: 0, tmt1_s: 0, tmt2_s: 0, link: "PCIe 4.0 ×4", link_below_capable: false }, thermal_end: { temp_k: 343, warn_temp_k: 343, wctt_min: 11, cctt_min: 0, tmt1_count: 2, tmt2_count: 0, tmt1_s: 5, tmt2_s: 0, link: "PCIe 4.0 ×4", link_below_capable: false } };
  const headers = [...BV.CSV_VALIDITY_HEADERS, ...RP.CSV_PROVENANCE_HEADERS];
  const row = (r) => Object.fromEntries(headers.map((h, i) => [h, [...BV.csvValidityCells(r), ...RP.csvProvenanceCells(r)][i]]));
  const m = row(th);
  assert.equal(m.verdict, "throttled");
  assert.equal(m.drive_temp_start_C, "40");
  assert.equal(m.drive_temp_end_C, "70");
  assert.equal(m.warn_temp_C, "70");
  assert.equal(m.wctt_delta_min, 1);
  assert.equal(m.cctt_delta_min, 0);
  assert.equal(m.tmt_transitions_delta, 2);
  assert.equal(m.link, "PCIe 4.0 ×4");
  const o = row(old);
  assert.equal(o.wctt_delta_min, "");
  assert.equal(o.link, "");
  assert.match(RP.thermalLine(th), /WCTT \+1 min.*2 thermal-management transitions.*\+5 s.*40 to 70 C.*warning threshold 70 C/);
  // A row flagged only by TMT seconds or by temperature names that reason.
  const secsOnly = { ...th, thermal_end: { ...th.thermal_start, tmt1_s: 5 } };
  assert.match(RP.thermalLine(secsOnly), /\+5 s/);
  const hotOnly = { ...th, thermal_end: { ...th.thermal_start, temp_k: 345 } };
  assert.match(RP.thermalLine(hotOnly), /reached the warning threshold/);
  assert.equal(RP.thermalLine(old), "");
  const unknownCounter = {
    ...th,
    thermal_start: { ...th.thermal_start, wctt_min: 0xffff_ffff, tmt1_count: 0xffff_ffff, tmt1_s: 0xffff_ffff },
    thermal_end: { ...th.thermal_end, wctt_min: 0xffff_ffff, cctt_min: 0xffff_ffff, tmt1_count: 0xffff_ffff, tmt1_s: 0xffff_ffff },
  };
  const unknownCells = row(unknownCounter);
  assert.equal(unknownCells.wctt_delta_min, "", "NVMe saturated counters cannot report a complete delta");
  assert.equal(unknownCells.cctt_delta_min, "", "a saturated critical-temperature counter has no complete delta");
  assert.equal(unknownCells.tmt_transitions_delta, "", "saturated transition counters stay blank");
  assert.doesNotMatch(RP.thermalLine(unknownCounter), /4294967295/);
  assert.match(RP.thermalLine(unknownCounter), /counter saturated/);
  const partialThermal = {
    ...th,
    thermal_start: { ...th.thermal_start, tmt1_count: undefined, tmt2_s: undefined },
    thermal_end: { ...th.thermal_end, tmt1_count: undefined, tmt2_s: undefined },
  };
  assert.equal(row(partialThermal).tmt_transitions_delta, "", "a combined count stays unknown when one counter was not recorded");
  assert.match(RP.thermalLine(partialThermal), /transitions unavailable \(not recorded\).*duration unavailable: not recorded/);
  assert.equal(BV.verdict(["link_downtrained"]), "throttled");
  assert.equal(BV.verdict(["throttle_unchecked"]), "valid-with-notes");
  assert.equal(BV.verdict(["link_below_capable"]), "valid-with-notes", "a slot limit is a note, not a throttle");
});

test("thermal reporting never turns missing counters into measured zeroes", () => {
  const partial = { ...modern, thermal_start: { temp_k: 313 }, thermal_end: { temp_k: 323 } };
  const line = RP.thermalLine(partial);
  assert.match(line, /40 to 50 C/);
  assert.doesNotMatch(line, /WCTT \+0|CCTT \+0|0 thermal-management transitions/);
  const oneCounter = { ...modern, thermal_start: { tmt1_count: 2 }, thermal_end: { tmt1_count: 3 } };
  assert.match(RP.thermalLine(oneCounter), /TMT1 \+1 transition/);
  assert.doesNotMatch(RP.thermalLine(oneCounter), /\+0 s|WCTT|CCTT/);
  const cells = Object.fromEntries(RP.CSV_PROVENANCE_HEADERS.map((h, i) => [h, RP.csvProvenanceCells(oneCounter)[i]]));
  assert.equal(cells.tmt_transitions_delta, "", "a partial count cannot represent both thermal levels");
  const oneTime = { ...modern, thermal_start: { tmt1_s: 2 }, thermal_end: { tmt1_s: 7 } };
  assert.match(RP.thermalLine(oneTime), /TMT1 \+5 s/);
});

test("pooled tail summaries use their own request count", () => {
  const pooled = { passes: 2, ops: 100, avg_us: 5, p50_us: 4, p99_us: 8, p999_us: 9, p9999_us: 10 };
  const small = RP.pooledLatencyLine(pooled);
  assert.match(small, /p99 n\/a \(too few I\/Os\)/);
  assert.match(small, /p99\.99 n\/a \(too few I\/Os\)/);
  const enough = RP.pooledLatencyLine({ ...pooled, ops: 1_000_000 });
  assert.match(enough, /p99\.99 10\.0/);
});

test("paced-pressure CSV preserves arrival cohorts and gates tails by arrival I/O count", () => {
  const pressure = {
    offered_iops: 1000, arrivals_scheduled: 100, arrivals_attempted: 95, arrivals_issued: 90,
    arrival_completions: 80, arrival_latency: { ops: 80, avg_us: 5, max_us: 20, p50_us: 4, p95_us: 7, p99_us: 8, p999_us: 9, p9999_us: 10, p99999_us: 11, hist: [80] },
    completions: 75, failures: 2, late: 5, unserved: 5, achieved_iops: 750, latency_basis: "intended_time",
  };
  const passPressure = { ...pressure, arrivals_scheduled: 101, arrival_latency: { ...pressure.arrival_latency, ops: 81, hist64: [[10, 81]] } };
  const row = { ...modern, pressure, pass_detail: [{ warmup: false, pressure: passPressure }] };
  const cells = Object.fromEntries(RP.CSV_PRESSURE_HEADERS.map((h, i) => [h, RP.csvPressureCells(row)[i]]));
  assert.equal(RP.CSV_PRESSURE_HEADERS.length, RP.csvPressureCells(row).length);
  assert.equal(cells.pressure_offered_iops, 1000);
  assert.equal(cells.pressure_arrivals_scheduled, 100);
  assert.equal(cells.pressure_arrivals_attempted, 95);
  assert.equal(cells.pressure_arrivals_issued, 90);
  assert.equal(cells.pressure_arrival_completions, 80);
  assert.equal(cells.pressure_completions_window, 75);
  assert.equal(cells.pressure_failures, 2);
  assert.equal(cells.pressure_late, 5);
  assert.equal(cells.pressure_unserved, 5);
  assert.equal(cells.pressure_achieved_iops, "750.0");
  assert.equal(cells.pressure_latency_basis, "intended_time");
  assert.equal(cells.pressure_arrival_latency_ops, 80);
  assert.equal(cells.pressure_arrival_p50_us, "4.0");
  assert.equal(cells.pressure_arrival_p99_us, "");
  assert.equal(cells.pressure_arrival_too_few_ios, "p99;p99.9;p99.99;p99.999");
  assert.equal(JSON.parse(cells.pressure_json).arrivals_scheduled, 100);
  const passes = JSON.parse(cells.pressure_passes_json);
  assert.equal(passes[0].pass, 1);
  assert.equal(passes[0].warmup, false);
  assert.equal(passes[0].arrival_latency.hist64[0][1], 81);

  const blank = Object.fromEntries(RP.CSV_PRESSURE_HEADERS.map((h, i) => [h, RP.csvPressureCells(old)[i]]));
  assert.equal(blank.pressure_arrivals_scheduled, "");
  assert.equal(blank.pressure_json, "");
  assert.equal(blank.pressure_passes_json, "");
});

test("database log profile uses sequential 4K writes and a sync", () => {
  const p = BP.BUILTIN.find((item) => item.name === "Tom's: database patterns");
  const log = p.rows[0];
  assert.equal(log.seq, true);
  assert.equal(log.bs, 4096);
  assert.equal(log.qd, 1);
  assert.equal(log.read, 0);
  assert.equal(log.flush, true);
});

test("a drop in a pass that is not the headline pass is listed", () => {
  const drop = { at_s: 80, before_bps: 3.0e9, after_bps: 1.4e9, bytes_before: 2.4e11 };
  const r = { ...modern, cache_drop: null, pass_detail: [{ warmup: true, cache_drop: { ...drop, at_s: 5 } }, { warmup: false }, { warmup: false, cache_drop: drop }] };
  const lines = RP.changeLines(r).join("\n");
  assert.match(lines, /Pass 2: first sustained drop at 80 s after 240\.00 GB/);
  assert.doesNotMatch(lines, /at 5 s/, "the warm-up pass is not listed");
  assert.equal(RP.changeLines({ ...modern, pass_detail: [{ warmup: false }] }).length, 0);
});

test("a steady row exports fio's window too: steadystate= alone never ends the job (steadystate_duration defaults to 0)", () => {
  const job = BP.exportFio(profile({}, { stop: "steady", stopVal: 10, steady_metric: "mbps" }), "/x", "linux");
  assert.match(job, /^steadystate=bw_slope:1%$/m);
  assert.match(job, /^steadystate_duration=50s$/m, "MapIO's window is five rounds of 10 s");
  assert.doesNotMatch(job, /steadystate_duration=0/);
  const iops = BP.exportFio(profile({}, { stop: "steady", stopVal: 4, steady_metric: "iops" }), "/x", "linux");
  assert.match(iops, /^steadystate_duration=20s$/m, "five rounds of 4 s");
  const p99 = BP.exportFio(profile({}, { stop: "steady", stopVal: 10, steady_metric: "lat_p99" }), "/x", "linux");
  assert.doesNotMatch(p99, /^steadystate/m, "fio has no p99 criterion, so no window either");
});

test("buffer placement reaches the run config, and the fio export writes only what fio has", () => {
  const p = profile({ numa: "node:1", large_pages: true, separate_buffers: true, affinity: "p_first" });
  const lin = BP.exportFio(p, "/dev/shm/f.bin", "linux");
  assert.match(lin, /^numa_mem_policy=bind:1$/m, "fio's Linux placement for node:N");
  assert.match(lin, /^; MapIO large_pages: not written/m, "large pages: a comment with the reason");
  assert.match(lin, /^; MapIO separate_buffers \(DiskSpd -bs\): not written/m, "separation: a comment, fio has no option");
  const win = BP.exportFio(p, "T:\\f.bin", "windows");
  assert.doesNotMatch(win, /^numa_mem_policy=/m, "numa_mem_policy is Linux-only in fio");
  const local = BP.exportFio(profile({ numa: "local" }), "/dev/shm/f.bin", "linux");
  assert.doesNotMatch(local, /^numa_mem_policy=/m, "local resolves at run time: no fio policy is written");
  assert.match(local, /drive's NUMA node/);
});

test("separation is reported as applied only when a result records it, and large pages turn it off", () => {
  assert.equal(RP.separationText({ separate_buffers: false, results: [] }), "no");
  assert.equal(RP.separationText({ separate_buffers: true, results: [] }), "requested");
  assert.equal(RP.separationText({ separate_buffers: true, large_pages: true, results: [{ buffer_placement: "large" }] }), "requested, not applied (large pages)");
  assert.equal(RP.separationText({ separate_buffers: true, results: [{ buffer_placement: "node:0 (preferred), separated" }] }), "yes (applied)");
  assert.equal(RP.separationText({ separate_buffers: true, results: [{ buffer_placement: "node:0" }] }), "requested, not applied");
  assert.equal(RP.appliedPlacementText({ results: [{ buffer_placement: "node:1 (preferred)" }, { buffer_placement: "node:1 (preferred)" }] }), "node:1 (preferred)", "the applied placement, once");
  assert.equal(RP.appliedPlacementText({ results: [{}] }), "none recorded");
});

test("passthrough engine exports to fio io_uring_cmd with cmd_type=nvme on Linux and says why on Windows", () => {
  const pt = profile({ tuning: { engine: "passthrough" }, write_through: false });
  const lin = BP.exportFio(pt, "/dev/ng0n1", "linux");
  assert.match(lin, /^ioengine=io_uring_cmd$/m);
  assert.match(lin, /^cmd_type=nvme$/m);
  assert.doesNotMatch(lin, /^ioengine=io_uring$/m, "never the file engine");
  assert.doesNotMatch(lin, /^direct=/m, "the char device has no cache to bypass");
  assert.doesNotMatch(lin, /^sync=/m);
  assert.match(lin, /\/dev\/ngXnY/, "the job says the filename must be the generic character device");
  const win = BP.exportFio(pt, "\\\\.\\PhysicalDrive9", "windows");
  assert.doesNotMatch(win, /^ioengine=io_uring_cmd$|^cmd_type=/m, "Windows fio has no io_uring_cmd engine");
  assert.match(win, /^; .*passthrough.*no Windows/im, "the Windows job says it is not the passthrough path");
  assert.match(win, /^ioengine=windowsaio$/m);
  const dflt = BP.exportFio(profile({ tuning: { engine: "default" } }), "/x", "linux");
  assert.match(dflt, /^ioengine=io_uring$/m, "the default engine is unchanged");
  assert.doesNotMatch(dflt, /cmd_type/);
});

test("the passthrough engine setting reaches the run config and its result is labelled", () => {
  const c = BP.toConfig(profile({ tuning: { engine: "passthrough" } }), "X:", "t");
  assert.equal(c.tuning?.engine, "passthrough");
  assert.equal(BP.toConfig(profile(), "X:", "t").tuning?.loop_mode, "lookaside", "kit base defaults to lookaside");
  assert.equal(BP.toConfig({ ...profile(), tuning: undefined }, "X:", "t").tuning, undefined, "no tuning, no key");
  assert.equal(BP.passthroughEngineLine("io_uring_cmd"), "Engine: NVMe passthrough (io_uring_cmd, Linux)");
  assert.equal(BP.passthroughEngineLine("lookaside+scsi_passthrough"), "Engine: NVMe passthrough (SCSI READ(16)/WRITE(16) through StorNVMe, Windows; lookaside loop)");
  assert.equal(BP.passthroughEngineLine("iocp"), "");
  assert.equal(BP.passthroughEngineLine(undefined), "");
});

test("libaio exports to fio ioengine=libaio on Linux and says it is a different path elsewhere", () => {
  const lib = profile({ tuning: { engine: "libaio" }, unbuffered: true, write_through: false });
  const lin = BP.exportFio(lib, "/mnt/x/t", "linux");
  assert.match(lin, /^ioengine=libaio$/m);
  assert.doesNotMatch(lin, /^ioengine=io_uring$/m, "never the io_uring engine");
  assert.match(lin, /^direct=1$/m, "unbuffered, as the run needs");
  const win = BP.exportFio(lib, "X:\\t", "windows");
  assert.doesNotMatch(win, /^ioengine=libaio$/m, "Windows fio has no libaio");
  assert.match(win, /^ioengine=windowsaio$/m);
  assert.match(win, /^; .*libaio.*Linux only/im, "the Windows job says it is not the libaio path");
});

test("preadv2 exports to fio pvsync2: hipri and nowait translate, dsync is commented, flags off preadv2 are commented", () => {
  const pv = (tuning) => profile({ tuning: { engine: "preadv2", ...tuning }, unbuffered: true, write_through: false }, { qd: 1, threads: 1 });
  const all = BP.exportFio(pv({ rwf_hipri: true, rwf_dsync: true, rwf_nowait: true }), "/mnt/x/t", "linux");
  assert.match(all, /^ioengine=pvsync2$/m);
  assert.match(all, /^hipri=1$/m, "RWF_HIPRI is fio's pvsync2 hipri=1");
  assert.match(all, /^nowait=1$/m, "RWF_NOWAIT is fio's pvsync2 nowait=1");
  assert.doesNotMatch(all, /^sync=dsync$/m, "RWF_DSYNC is per request: fio's sync=dsync is an open flag, so it is not written");
  assert.match(all, /^; .*RWF_DSYNC.*not translated/im, "the dsync flag is commented, not dropped");
  const none = BP.exportFio(pv({}), "/mnt/x/t", "linux");
  assert.doesNotMatch(none, /^hipri=|^nowait=/m, "no flags, no fio lines");
  const off = BP.exportFio(profile({ tuning: { engine: "native", rwf_hipri: true } }, { qd: 1 }), "/x", "linux");
  assert.doesNotMatch(off, /^hipri=1$/m, "a flag off preadv2 is never translated");
  assert.match(off, /^; .*RWF flags.*preadv2/im, "and says why");
  const win = BP.exportFio(pv({ rwf_hipri: true }), "X:\\t", "windows");
  assert.doesNotMatch(win, /^ioengine=pvsync2$/m);
});
