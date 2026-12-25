import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { evidenceRows, summaryRows } from "../../src/groupEvidence.ts";
import { benchResultsSummaryRows } from "../../src/export/chartRows.ts";
import { parseDiskspdText, parseDiskspdXml } from "../../src/import/diskspd.ts";
import { parseElbencho } from "../../src/import/elbencho.ts";
import { ioCountLine, latencySource } from "../../src/resultProvenance.ts";

const root = path.resolve(import.meta.dirname, "../..");
const read = (rel) => fs.readFileSync(path.join(root, rel), "utf8");

test("evidenceRows records batch_lat_avg_us when present and omits absent metrics instead of coercing to zero", () => {
  const present = evidenceRows({
    name: "DS Compressed",
    engine: "dstorage",
    ds_batches: 12,
    disk_mb_s: 3200,
    output_mb_s: 6400,
    batch_lat_avg_us: 420.5,
    batch_lat_p50_us: 390,
    batch_lat_p99_us: 880,
    batch_lat_max_us: 1200,
  });
  const avgRow = present.rows.find((row) => row[3] === "batch_lat_avg_us");
  assert.ok(avgRow, "batch_lat_avg_us must be captured in evidenceRows");
  assert.equal(avgRow[5], 420.5);

  const absent = evidenceRows({
    name: "DS Partial",
    engine: "dstorage",
    ds_batches: 4,
  });
  for (const field of ["batch_lat_avg_us", "batch_lat_p50_us", "batch_lat_p99_us", "batch_lat_max_us"]) {
    assert.equal(
      absent.rows.find((row) => row[3] === field),
      undefined,
      `absent ${field} must stay absent, never zero`,
    );
  }
});

test("DirectStorage UI components render absent batch latencies as en dash instead of zero", () => {
  for (const rel of ["src/components/AnalysisView.tsx", "src/components/BenchRunner.tsx"]) {
    const src = read(rel);
    assert.equal(
      /batch_lat_(?:avg|p50|p99|max)_us\s*\?\?\s*0\b/.test(src),
      false,
      `${rel} must not coerce absent DirectStorage batch latency to 0`,
    );
  }
});

test("resultProvenance preserves external_tool latency basis and too_few_ios warning details", () => {
  assert.equal(latencySource({ latency_source: "external_tool", passes: 1 }), "external tool summary");
  assert.equal(latencySource({ latency_source: "external_tool", passes: 3 }), "external tool (fastest pass)");
  const line = ioCountLine({ ops_r: 500, ops_w: 0, too_few_ios: ["p99", "p99.9"] });
  assert.match(line, /500 requests/);
  assert.match(line, /p99, p99\.9/);
});

test("DiskSpd XML & text importers keep absent latency undefined rather than zero", () => {
  const xml = `<?xml version="1.0" encoding="utf-8"?>
<Results>
  <System><Tool><Version>2.1.0</Version></Tool><RunTime>2026-12-18T00:00:00Z</RunTime></System>
  <Profile><TimeSpan><Targets><Target><Path>T:\\test.bin</Path><BlockSize>4096</BlockSize><RequestCount>8</RequestCount><ThreadsPerFile>1</ThreadsPerFile><Random/></Target></Targets></TimeSpan></Profile>
  <TimeSpan>
    <TestTimeSeconds>2.0</TestTimeSeconds>
    <ThreadCount>1</ThreadCount>
    <Thread><Target><Path>T:\\test.bin</Path><BytesCount>409600</BytesCount><ReadBytes>409600</ReadBytes><WriteBytes>0</WriteBytes><IOCount>100</IOCount><ReadCount>100</ReadCount><WriteCount>0</WriteCount></Target></Thread>
  </TimeSpan>
</Results>`;
  const parsedXml = parseDiskspdXml(xml, "diskspd-no-lat.xml");
  assert.equal(parsedXml.rows.length, 1);
  assert.equal(parsedXml.rows[0].ios, 100);
  assert.equal(parsedXml.rows[0].qd, 8);
  assert.equal(parsedXml.rows[0].lat_avg_us, undefined);
  assert.equal(parsedXml.rows[0].p50_us, undefined);
  assert.equal(parsedXml.rows[0].p99_us, undefined);
  assert.equal(parsedXml.rows[0].p999_us, undefined);

  const txt = `Command Line: diskspd -b4K -t1 -o4 -r -d2 T:\\test.bin
Input parameters:
\tblock size: 4096
\tusing random I/O
\tperforming read test
\toutstanding I/O operations per thread: 4
\tthreads per file: 1

Results for timespan 1:
actual test time: 2.00s
thread count: 1
Total IO
total: 409600 | 100 | 50.00 | 0.20 | 0.000`;
  const parsedTxt = parseDiskspdText(txt, "diskspd-no-pct.txt");
  assert.equal(parsedTxt.rows.length, 1);
  assert.equal(parsedTxt.rows[0].qd, 4);
  assert.equal(parsedTxt.rows[0].p50_us, undefined);
  assert.equal(parsedTxt.rows[0].p99_us, undefined);
});

test("elbencho JSON and CSV importers keep absent latency undefined and preserve I/O counts", () => {
  const jsonNoLat = JSON.stringify([
    {
      phase_type: "READ",
      config: { version: "3.2", block_size: "4K", io_depth: 16, threads: 2, random_offsets: true },
      last_done: { iops: 12000, "bytes/s": 49152000, bytes: 98304000 },
    },
  ]);
  const jRun = parseElbencho(jsonNoLat, "elbencho-nolat.json");
  assert.equal(jRun.rows.length, 1);
  assert.equal(jRun.rows[0].ios, 24000);
  assert.equal(jRun.rows[0].qd, 16);
  assert.equal(jRun.rows[0].lat_avg_us, undefined);
  assert.equal(jRun.rows[0].p50_us, undefined);
  assert.equal(jRun.rows[0].p99_us, undefined);

  const csvNoLat = [
    "operation,block size,IO depth,threads,random,IOPS [last],MiB/s [last],entries [last],IO lat us [50%]",
    "READ,4096,8,1,1,1000,4.0,200,",
  ].join("\n");
  const cRun = parseElbencho(csvNoLat, "elbencho-nolat.csv");
  assert.equal(cRun.rows.length, 1);
  assert.equal(cRun.rows[0].ios, 200);
  assert.equal(cRun.rows[0].lat_avg_us, undefined);
  assert.equal(cRun.rows[0].p50_us, undefined);
  assert.equal(cRun.rows[0].p99_us, undefined);
});

test("completed ops/bytes reconcile across series bins, tail buckets, evidenceRows, and summary CSV export", () => {
  const binS = 0.2;
  const row = {
    name: "RND 4K Q32 T1 read",
    bs: 4096,
    qd: 32,
    threads: 1,
    total_oio: 32,
    qd_device: 24.5,
    seq: false,
    read_pct: 100,
    passes: 3,
    pass_mbps: [380e6, 400e6, 450e6],
    pass_cv: 8.4,
    secs: 0.5,
    bytes_r: 204800,
    bytes_w: 0,
    ops_r: 50,
    ops_w: 0,
    mbps: 400e6,
    iops: 100,
    lat_avg_us: 320,
    p50_us: 300,
    p95_us: 450,
    p99_us: 600,
    p999_us: 0,
    p9999_us: 0,
    p99999_us: 0,
    p999999_us: 0,
    p9999999_us: 0,
    p99999999_us: 0,
    p999999999_us: 0,
    max_us: 900,
    pre: false,
    slowest_pct: null,
    retested: false,
    steady: null,
    steady_at_s: 0,
    hist: [],
    series: [409600, 409600],
    series_bin_s: binS,
    series_tail_bytes: 40960,
    series_ops: [20, 20],
    series_tail_ops: 10,
    latency_source: "external_tool",
    too_few_ios: ["p99", "p99.9"],
    flags: [],
  };

  const totalOps = row.ops_r + row.ops_w;
  const totalBytes = row.bytes_r + row.bytes_w;
  const seriesOpsTotal = row.series_ops.reduce((a, b) => a + b, 0) + (row.series_tail_ops ?? 0);
  const seriesBytesTotal = Math.round(row.series.reduce((a, bps) => a + bps * binS, 0)) + (row.series_tail_bytes ?? 0);
  assert.equal(seriesOpsTotal, totalOps);
  assert.equal(seriesBytesTotal, totalBytes);
  assert.equal(row.mbps, 400e6, "median pass throughput preserved instead of peak 450e6");
  assert.ok(row.qd_device < row.total_oio, "achieved device depth kept distinct from target OIO");

  const summary = benchResultsSummaryRows([row], { runLabel: "Synthetic", when: 1700000000, drive: "S:" });
  assert.equal(summary.rows.length, 1);
  const col = (h) => summary.headers.indexOf(h);
  assert.equal(summary.rows[0][col("Throughput (B/s)")], 400000000);
  assert.equal(summary.rows[0][col("IOPS")], 100);
  assert.equal(summary.rows[0][col("Latency source")], "external_tool");

  const ev = evidenceRows(row);
  const sumEvidenceSeries = (metric) => ev.rows.filter((r) => r[3] === metric).reduce((s, r) => s + Number(r[5]), 0);
  const tailVal = (metric) => ev.rows.find((r) => r[3] === metric)?.[5];
  assert.equal(sumEvidenceSeries("series_ops") + Number(tailVal("series_tail_ops")), totalOps);
  assert.equal(tailVal("series_tail_bytes"), 40960);

  const grpSummary = summaryRows({
    id: 1,
    when: 1700000000,
    drive: "S:",
    label: "Synthetic",
    size_mb: 256,
    secs: 0.5,
    status: "completed",
    total_bytes_r: 204800,
    total_bytes_w: 0,
    results: [row],
  });
  const gCol = (h) => grpSummary.headers.indexOf(h);
  assert.equal(grpSummary.rows[0][gCol("Read ops")], 50);
  assert.equal(grpSummary.rows[0][gCol("Bytes read")], 204800);
  assert.equal(grpSummary.rows[0][gCol("Latency source")], "external_tool");
});
