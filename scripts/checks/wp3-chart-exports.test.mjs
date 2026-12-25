import "./tsResolve.mjs";
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync, readdirSync, statSync } from "node:fs";
import { join, relative } from "node:path";
import { fileURLToPath } from "node:url";

import {
  barBinRows,
  benchResultsSummaryRows,
  csvCell,
  diskHistoryRows,
  dpExtrasRows,
  lineSeriesRows,
  livePressureRows,
  liveRunMetricRows,
  ptsReportRows,
  scatterDotRows,
  treemapMemoryRows,
} from "../../src/export/chartRows.ts";
import { toCsv } from "../../src/exportCsv.ts";
import { runToJson } from "../../src/runExport.ts";

const SRC = fileURLToPath(new URL("../../src", import.meta.url));
const ROOT = fileURLToPath(new URL("../..", import.meta.url));

function walkTsx(dir, out = []) {
  for (const name of readdirSync(dir)) {
    const full = join(dir, name);
    if (statSync(full).isDirectory()) walkTsx(full, out);
    else if (name.endsWith(".tsx")) out.push(full);
  }
  return out;
}

function extractTag(text, startIdx) {
  let braceDepth = 0;
  let quote = null;
  for (let i = startIdx; i < text.length; i++) {
    const ch = text[i];
    if (quote) {
      if (ch === "\\" && quote !== "`") {
        i += 1;
        continue;
      }
      if (ch === quote) quote = null;
      continue;
    }
    if (ch === '"' || ch === "'" || ch === "`") {
      quote = ch;
      continue;
    }
    if (ch === "{") braceDepth += 1;
    else if (ch === "}") braceDepth = Math.max(0, braceDepth - 1);
    else if (ch === ">" && braceDepth === 0) return text.slice(startIdx, i + 1);
  }
  return text.slice(startIdx);
}

test("every ChartExport, ChartBox and VizFrame caller supplies structured rows or custom export items", () => {
  const missing = [];
  const skipChartExport = new Set([
    "src/components/ChartExport.tsx",
    "src/components/ChartBox.tsx",
    "src/components/charts/viz/results/vizCommon.tsx",
    "src/components/charts/viz/results/preview.tsx",
  ]);
  for (const file of walkTsx(SRC)) {
    const rel = relative(ROOT, file).replaceAll("\\", "/");
    const text = readFileSync(file, "utf8");
    const re = /<(ChartExport|ChartBox|VizFrame)\b/g;
    let m;
    while ((m = re.exec(text)) !== null) {
      const kind = m[1];
      if (kind === "ChartExport" && skipChartExport.has(rel)) continue;
      if (kind === "ChartBox" && rel === "src/components/ChartBox.tsx") continue;
      if (kind === "VizFrame" && rel === "src/components/charts/viz/results/vizCommon.tsx") continue;
      const tag = extractTag(text, m.index);
      const hasData = /\brows=/.test(tag) || (kind === "ChartExport" && /\bitems=/.test(tag));
      if (!hasData) {
        const line = text.slice(0, m.index).split("\n").length;
        missing.push(`${rel}:${line} <${kind}> missing rows=/items=`);
      }
    }
  }
  assert.deepEqual(missing, [], `Unwired chart exports:\n${missing.join("\n")}`);
});

test("csvCell converts missing and non-finite numbers to blank rather than zero or NaN", () => {
  assert.equal(csvCell(null), "");
  assert.equal(csvCell(undefined), "");
  assert.equal(csvCell(Number.NaN), "");
  assert.equal(csvCell(Number.POSITIVE_INFINITY), "");
  assert.equal(csvCell(Number.NEGATIVE_INFINITY), "");
  assert.equal(csvCell(0), 0);
  assert.equal(csvCell(-12.5), -12.5);
  assert.equal(csvCell(true), "true");
});

test("lineSeriesRows, diskHistoryRows, and livePressureRows preserve units, filters, and blank gaps", () => {
  const line = lineSeriesRows({
    stepS: 0.5,
    unitLabel: "B/s",
    filterLabel: "D: · 1 hour",
    series: [
      { label: "Read", values: [1000, null, Number.NaN] },
      { label: "Write", values: [500, 750] },
    ],
  });
  assert.deepEqual(line.headers, ["Sample index", "Elapsed (s)", "Filter / Scope", "Read (B/s)", "Write (B/s)"]);
  assert.deepEqual(line.rows[0], [0, 0, "D: · 1 hour", 1000, 500]);
  assert.deepEqual(line.rows[1], [1, 0.5, "D: · 1 hour", "", 750]);
  assert.deepEqual(line.rows[2], [2, 1, "D: · 1 hour", "", ""]);

  const disk = diskHistoryRows(
    [
      {
        r_bps: 2e9,
        w_bps: 1e9,
        r_iops: 50000,
        w_iops: 25000,
        r_p50: 80,
        w_p50: 120,
        r_p99: 350,
        w_p99: 900,
        r_avg: 95,
        w_avg: 160,
        qd_avg: 16,
        qd_peak: 32,
        busy: 85,
        seq_pct: 60,
      },
    ],
    "All drives",
    "qd_vs_latency",
  );
  assert.deepEqual(disk.headers, ["Relative time (s)", "Scope", "Direction", "Queue depth", "Avg latency (µs)"]);
  assert.equal(disk.rows.length, 2);

  const pressure = livePressureRows([{ read: 100, write: 200, pressure: null }], "NVMe0");
  assert.deepEqual(pressure.headers, ["Sample index", "Scope", "Read (B/s)", "Write (B/s)", "Queue depth"]);
  assert.deepEqual(pressure.rows[0], [0, "NVMe0", 100, 200, ""]);
});

test("benchResultsSummaryRows preserves ISO timestamps, units, filters, pass provenance, and omits unrecorded percentiles", () => {
  const when = Date.UTC(2026, 11, 18, 2, 30, 0);
  const { headers, rows } = benchResultsSummaryRows(
    [
      {
        name: "RND 4K Q32",
        engine: "fio-windowsaio",
        external_passes: [{ tool: "fio", engine: "fio-windowsaio", version: "fio-3.43" }],
        seq: false,
        read_pct: 100,
        bs: 4096,
        qd: 32,
        threads: 4,
        passes: 3,
        headline_policy: "median",
        mbps: 1.5e9,
        median_mbps: 1.5e9,
        min_mbps: 1.45e9,
        max_mbps: 1.55e9,
        pass_mbps: [1.45e9, 1.5e9, 1.55e9],
        pass_cv: 0.033,
        iops: 366210,
        lat_avg_us: 349.1,
        p50_us: 310,
        p95_us: 450,
        p99_us: 620,
        p999_us: 0,
        p9999_us: 0,
        p99999_us: 0,
        p999999_us: 0,
        p9999999_us: 0,
        p99999999_us: 0,
        p999999999_us: 0,
        max_us: 1200,
        pre: false,
        slowest_pct: null,
        retested: false,
        steady: null,
        steady_at_s: 0,
        secs: 10,
        bytes_r: 15e9,
        bytes_w: 0,
        ops_r: 3662100,
        ops_w: 0,
        latency_source: "external_tool",
        flags: ["host_limited"],
      },
    ],
    { runLabel: "=SUM(A1:A2)", when, drive: "D:", view: "ResultCharts", filter: "Read-only" },
  );

  assert.ok(headers.includes("Timestamp (UTC ms)"));
  assert.ok(headers.includes("Timestamp (UTC ISO)"));
  assert.ok(headers.includes("Engine version"));
  assert.ok(headers.includes("Pass throughput (B/s)"));
  assert.ok(headers.includes("Pass CV"));
  assert.ok(headers.includes("Throughput (B/s)"));

  const row = rows[0];
  assert.equal(row[headers.indexOf("Timestamp (UTC ISO)")], "2026-12-18T02:30:00.000Z");
  assert.equal(row[headers.indexOf("Engine")], "fio-windowsaio");
  assert.equal(row[headers.indexOf("Engine version")], "fio-3.43");
  assert.equal(row[headers.indexOf("Pass throughput (B/s)")], "1450000000 | 1500000000 | 1550000000");
  assert.equal(row[headers.indexOf("Pass CV")], 0.033);
  assert.equal(row[headers.indexOf("p99.9 (µs)")], "", "0 p99.9 must export blank, not 0");

  const csv = toCsv(headers, rows);
  assert.ok(csv.startsWith("\uFEFF"), "CSV has UTF-8 BOM");
  assert.ok(csv.includes("\r\n"), "CSV uses CRLF");
  assert.ok(csv.includes("'=SUM(A1:A2)"), "formula cell is neutralized");
  assert.ok(!csv.includes("NaN"), "CSV never emits NaN");
});

test("other chart row helpers and toCsv escape formulas without corrupting negative numbers", () => {
  const sc = scatterDotRows("Block size (B)", "Throughput (B/s)", [{ x: 4096, y: 1e8, label: "4K" }], "Test run");
  assert.deepEqual(sc.headers, ["Context", "Series / Label", "Block size (B)", "Throughput (B/s)"]);
  const bars = barBinRows([{ label: "64-128 µs", a: 42, b: 19 }], "Run A", "Run B");
  assert.deepEqual(bars.rows[0], ["64-128 µs", 42, 19]);
  const tree = treemapMemoryRows([{ key: "1", label: "app", bytes: 1024, sub: "1 KB" }], "VRAM");
  assert.deepEqual(tree.rows[0], ["VRAM", "app", 1024, "1 KB"]);
  const live = liveRunMetricRows([1000, 2000], [100], 0.1, "SEQ 1M");
  assert.deepEqual(live.rows[1], [1, 0.1, "SEQ 1M", 2000, ""]);

  const pts = ptsReportRows({
    test: "IOPS",
    metric: "IOPS",
    rounds: [],
    tracked: [{ name: "RND 4K 100R", read_pct: 100, bs: 4096, rounds: [90000], window: { first_round: 1, last_round: 5, mean: 90000, range_pct: 1, slope_pct: 0.5, steady: true } }],
    wsat_minutes: [80000],
    wsat_stop: "reached",
    not_run: [],
  });
  assert.equal(pts.rows.length, 2);

  const dp = dpExtrasRows({
    schema: 1,
    label: "Profile test",
    fills: [],
    behavior_limits: [],
    flags: [],
    end_reason: "completed",
    samples: [{ t_s: 1, fill: 1, burst: 0, bytes_cum: 1e6, mbps: 5000, iops: 5000, avg_lat_us: 200, temp_c: Number.NaN, watts: null, io_error: null }],
  });
  assert.equal(dp.rows[0][6], "", "NaN temp_c exports blank");
  assert.equal(dp.rows[0][7], "", "null watts exports blank");

  const csv = toCsv(["label", "delta"], [
    ["+CMD|calc", -12.5],
    ["-SUM(A1)", -0.25],
    ["@host", Number.NaN],
  ]);
  assert.ok(csv.includes("'+CMD|calc,-12.5"));
  assert.ok(csv.includes("'-SUM(A1),-0.25"));
  assert.ok(csv.includes("'@host,"));
});

test("runToJson preserves complete BenchRun records and provenance across round-trips", () => {
  const sampleRun = {
    id: 42,
    label: "Synthetic round-trip run",
    drive: "D:",
    when: 1797561000000,
    size_mb: 512,
    secs: 5,
    status: "completed",
    storage_fault: null,
    cell: { host: 1001, member: 1002, launch_ms: 1797561000050 },
    total_bytes_r: 5e9,
    total_bytes_w: 0,
    results: [
      {
        name: "RND 4K Q32",
        engine: "iocp",
        tool_version: "0.1.1",
        bs: 4096,
        qd: 32,
        threads: 4,
        passes: 2,
        pass_mbps: [1e9, 1.04e9],
        pass_cv: 0.02,
        seq: false,
        read_pct: 100,
        secs: 5,
        bytes_r: 5e9,
        bytes_w: 0,
        ops_r: 1220703,
        ops_w: 0,
        mbps: 1.04e9,
        median_mbps: 1.02e9,
        iops: 244140,
        lat_avg_us: 520,
        p50_us: 400,
        p95_us: 800,
        p99_us: 1200,
        p999_us: 2400,
        p9999_us: 5000,
        p99999_us: 0,
        p999999_us: 0,
        p9999999_us: 0,
        p99999999_us: 0,
        p999999999_us: 0,
        max_us: 9100,
        pre: false,
        slowest_pct: null,
        retested: false,
        steady: null,
        steady_at_s: 0,
        too_few_ios: ["p99.999"],
        flags: [],
      },
    ],
  };

  const parsed = JSON.parse(runToJson(sampleRun));
  assert.deepEqual(parsed, sampleRun);
});
