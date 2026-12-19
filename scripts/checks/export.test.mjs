// Export layer: the Markdown and HTML report builders on the compare fixtures, CSV escaping, file-name and MIME rules,
// the series CSV, and a grep assertion that no call site downloads outside the one save path (src/export/save.ts).
// Run: node --test scripts/checks/export.test.mjs
import "./tsResolve.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync, readdirSync, statSync } from "node:fs";
import { join, relative, sep } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../../", import.meta.url));
const fx = (f) => JSON.parse(readFileSync(new URL("./fixtures/compare/" + f, import.meta.url), "utf8"));

const { buildRunMarkdown, buildRunReportHtml, seriesRows, seriesRowsFull } = await import("../../src/export/runReports.ts");
const { safeExportName, extensionForMime } = await import("../../src/export/save.ts");
const { toCsv } = await import("../../src/exportCsv.ts");

const run = fx("sample-old-08.json");

test("Markdown PTS summary states the scope of the procedure verdict", () => {
  const pts = { standard: "SNIA PTS 2.0.2", class: "PTS-E", test: "IOPS", compliant: false, deviations: ["WIPC incomplete"] };
  const md = buildRunMarkdown({ ...run, pts });
  assert.match(md, /1 recorded departure.*full SNIA report compliance not established/);
  assert.match(md, /HTML report for the PTS sections and departure details/);
});

test("Markdown summary has the run line, method, one row per test and the flags section", () => {
  const md = buildRunMarkdown(run);
  assert.match(md, /^# MapIO benchmark: /);
  assert.match(md, /- Recorded: /);
  for (const build of [buildRunMarkdown, buildRunReportHtml]) {
    const report = build({ ...run, id: 841234567, drive: "/private/test-token" });
    assert.doesNotMatch(report, /841234567|test-token/);
  }
  assert.match(md, /- Headline method: /);
  assert.match(md, /## Results/);
  const tableRows = md.split("\n").filter((l) => l.startsWith("| ") && !l.startsWith("| Test"));
  assert.equal(tableRows.length, run.results.length, "one table row per result");
  for (const r of run.results) assert.ok(md.includes(r.name.replace(/\|/g, "\\|")), `row for ${r.name}`);
  assert.ok(!md.includes("undefined") && !md.includes("NaN"), "no undefined or NaN in the summary");
});

test("Markdown table cells escape pipes so a test name cannot break the table", () => {
  const tricky = { ...run, results: [{ ...run.results[0], name: "a|b" }, ...run.results.slice(1)] };
  const md = buildRunMarkdown(tricky);
  assert.ok(md.includes("a\\|b"));
});

test("HTML report covers a non-PTS run and names every row", () => {
  const html = buildRunReportHtml(run);
  assert.match(html, /<h1>MapIO Benchmark Report/);
  assert.match(html, /not a SNIA PTS 2\.0\.2 result/);
  assert.match(html, /Content-Security-Policy/);
  for (const r of run.results) assert.ok(html.includes(r.name), `row ${r.name}`);
  assert.ok(!html.includes("<h2>Charts"), "no charts section without chart images");
});

test("HTML report embeds chart PNGs inline and accepts only PNG data URLs", () => {
  const png = "data:image/png;base64,iVBORw0KGgo=";
  const html = buildRunReportHtml(run, [
    { title: "Read and write stream", dataUrl: png },
    { title: "Injected", dataUrl: 'x"><script>alert(1)</script>' },
  ]);
  assert.match(html, /<h2>Charts \(2 as shown on screen\)<\/h2>/);
  assert.ok(html.includes(`src="${png}"`));
  assert.ok(!html.includes("<script>alert(1)"), "a non-PNG value is dropped, not embedded");
  assert.match(html, /img-src data:/, "the report's CSP allows data: images");
});

test("series CSV: a pass with a series file is exported in full from it, a pass without one from its inline series", async () => {
  const one = { name: "R", pass_detail: [
    { warmup: false, series: [5e6, 6e6], series_ms: 1000, series_file: "1-0-R.bins.jsonl" },
    { warmup: false, series: [7e6], series_ms: 100, series_ops: [10] },
  ] };
  const asked = [];
  const reader = {
    benchSeries: async (req) => {
      asked.push(req);
      return { file: req.file, kind: "bins", t_s: [0.05, 0.15, 0.25], per_bucket: [1, 1, 1], total_samples: 3, window_samples: 3, notes: [],
        fields: [{ name: "mbps", min: [], max: [], mean: [1, 2, 3] }, { name: "iops", min: [], max: [], mean: [10, 20, 30] }] };
    },
    benchSeriesPath: async () => { throw new Error("not used"); },
  };
  const { headers, rows } = await seriesRowsFull({ id: 9, results: [one] }, reader);
  assert.deepEqual(headers, ["test", "pass", "warmup", "t_ms", "bytes_per_s", "iops", "source"]);
  assert.equal(asked[0].file, "1-0-R.bins.jsonl", "the file is read, not the two-point inline overview");
  assert.deepEqual(rows.slice(0, 3).map((r) => [r[3], r[4], r[5], r[6]]), [[0, 1e6, 10, "file"], [100, 2e6, 20, "file"], [200, 3e6, 30, "file"]]);
  assert.deepEqual(rows[3], ["R", 1, "no", 0, 7e6, 100, "inline"], "a pass without a file keeps its inline series; IOPS from its completions");
  const failing = { benchSeries: async () => { throw new Error("gone"); }, benchSeriesPath: async () => { throw new Error("gone"); } };
  const fallback = await seriesRowsFull({ id: 9, results: [one] }, failing);
  assert.deepEqual(fallback.rows.slice(0, 2).map((r) => [r[3], r[4], r[6]]), [[0, 5e6, "inline"], [1000, 6e6, "inline"]], "an unreadable file falls back to the inline series");
});

test("series CSV: one row per series point with its time in milliseconds", () => {
  const { headers, rows } = seriesRows(run);
  assert.deepEqual(headers, ["test", "pass", "warmup", "t_ms", "bytes_per_s", "iops", "source"]);
  const expected = run.results.reduce((n, r) => n + (r.pass_detail ?? []).reduce((m, p) => m + (p.series ?? []).length, 0), 0);
  assert.equal(rows.length, expected);
  if (rows.length) assert.equal(rows[0][3], 0, "the first point is at time zero");
});

test("CSV escaping: quotes doubled, commas and line breaks quoted, formulas neutralised", () => {
  const csv = toCsv(["a", "b"], [['say "hi", there', "line\nbreak"], ["=SUM(A1)", "-12.50"]]);
  assert.ok(csv.startsWith("﻿"), "UTF-8 byte-order mark for spreadsheets");
  assert.ok(csv.includes('"say ""hi"", there"'));
  assert.ok(csv.includes('"line\nbreak"'));
  assert.ok(csv.includes("'=SUM(A1)"), "a formula cell gets a leading apostrophe");
  assert.ok(csv.includes(",-12.50"), "a plain negative number stays a number");
});

test("file names are sanitized: no separators, reserved device names, trailing dots, length cap", () => {
  assert.equal(safeExportName("run 1/2:x.csv"), "run 1-2-x.csv");
  assert.equal(safeExportName("café µs.csv"), "caf- -s.csv", "non-ASCII becomes '-'");
  assert.equal(safeExportName("...."), "export");
  assert.equal(safeExportName(" .x. "), "x");
  const long = safeExportName("y".repeat(400) + ".png");
  assert.ok(long.length <= 120 && long.endsWith(".png"), "capped at 120 characters, extension kept");
});

test("only known export MIME types map to an extension", () => {
  assert.equal(extensionForMime("text/csv;charset=utf-8"), "csv");
  assert.equal(extensionForMime("image/png"), "png");
  assert.equal(extensionForMime("application/x-msdownload"), null);
});

function walk(dir, out = []) {
  for (const name of readdirSync(dir)) {
    const p = join(dir, name);
    if (statSync(p).isDirectory()) walk(p, out);
    else if (/\.(ts|tsx)$/.test(name)) out.push(p);
  }
  return out;
}

test("grep: no download link is built outside src/export/save.ts", () => {
  const files = walk(join(root, "src"));
  const offenders = [];
  for (const file of files) {
    const rel = relative(root, file).split(sep).join("/");
    if (rel === "src/export/save.ts") continue;
    // The screenshot dialog previews its PNG with an object URL; it does not download anything.
    const previewOnly = rel === "src/components/ScreenshotDialog.tsx";
    const text = readFileSync(file, "utf8");
    text.split("\n").forEach((line, i) => {
      if (/\.download\s*=|\bdownload=\{/.test(line) || (!previewOnly && /createObjectURL\(/.test(line))) offenders.push(`${rel}:${i + 1}`);
    });
  }
  assert.deepEqual(offenders, [], "every download goes through saveFile");
});

test("grep: each migrated call site uses saveFile or the CSV wrapper", () => {
  const sites = [
    "src/components/AnalysisView.tsx",
    "src/components/BenchRunner.tsx",
    "src/components/charts/LatencyPressureView.tsx",
    "src/components/charts/StorageInsightsView.tsx",
    "src/components/DriveProfileView.tsx",
    "src/exportCsv.ts",
  ];
  for (const site of sites) {
    const text = readFileSync(join(root, site), "utf8");
    assert.ok(/saveFile\(|downloadCsv\(/.test(text), `${site} saves through the save path`);
  }
});
test("a series file saved outside the run's folder is read by its full path", async () => {
  const { seriesFileRef } = await import("../../src/charts/rowSeries.ts");
  assert.deepEqual(seriesFileRef(5, { series_file: "a.bins.jsonl" }), { kind: "run", runId: 5, file: "a.bins.jsonl" });
  assert.deepEqual(seriesFileRef(5, { series_file: "a-saved.bins.jsonl", series_file_dir: "/home/u/.local/share/com.eyesonflash.mapio/series" }), { kind: "path", path: "/home/u/.local/share/com.eyesonflash.mapio/series/a-saved.bins.jsonl" });
  assert.deepEqual(seriesFileRef(5, { series_file: "b.bins.jsonl", series_file_dir: "C:\\Users\\u\\AppData\\Local\\com.eyesonflash.mapio\\series" }), { kind: "path", path: "C:\\Users\\u\\AppData\\Local\\com.eyesonflash.mapio\\series\\b.bins.jsonl" });
  assert.equal(seriesFileRef(5, { series: [1] }), null, "no file: the inline series is used");
});
