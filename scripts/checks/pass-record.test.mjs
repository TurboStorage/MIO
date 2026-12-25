import assert from "node:assert/strict";
import test from "node:test";
import { PASS_RECORD_SCHEMA_VERSION, assessValidityAndRepeatability, buildVersionedPassRecord } from "../../src/passRecord.ts";

test("buildVersionedPassRecord preserves legacy bytes-per-second semantics and explicit units", () => {
  const rec = buildVersionedPassRecord(
    {
      size_mb: 16,
      io_engine: "iocp",
      engine_version: "0.1.1",
      timing_basis: "last_completion",
      affinity: "auto",
      unbuffered: true,
      write_through: true,
      seed: 42,
    },
    { engine: "iocp", bs: 4096, qd: 16, threads: 16, seq: false, read_pct: 100, qd_achieved: 250.2, ramp_s: 2, drain_ms: 50 },
    {
      warmup: false,
      start_ms: 2000,
      end_ms: 12000,
      secs: 10,
      mbps: 3_800_000_000,
      iops: 927_734,
      bytes_r: 38_000_000_000,
      bytes_w: 0,
      traffic_r: 38_000_000_000,
      traffic_w: 0,
      ops_r: 9_277_340,
      ops_w: 0,
      lat_avg_us: 269.1,
      p50_us: 250,
      p99_us: 410,
      p9999_us: 800,
      p99999_us: 1200,
      max_us: 2500,
      slowest_pct: null,
      flags: [],
      series_ms: 1000,
      series: [],
    },
    0,
  );
  assert.equal(rec.schemaVersion, PASS_RECORD_SCHEMA_VERSION);
  assert.equal(rec.throughputBps, 3_800_000_000);
  assert.equal(rec.units.throughput, "bytes_per_second");
  assert.equal(rec.boundaries.rampStartMs, 0);
  assert.equal(rec.boundaries.measureStartMs, 2000);
  assert.equal(rec.boundaries.measureEndMs, 12000);
  assert.equal(rec.boundaries.drainEndMs, 12050);
  assert.equal(rec.requestedDepth, 256);
  assert.equal(rec.achievedDepth, 250.2);
  assert.equal(rec.submitClockBasis, "monotonic_ns");
  assert.equal(rec.completionClockBasis, "last_completion");
  assert.equal(rec.seed, 42);
});

test("assessValidityAndRepeatability reports validity and repeatability separately", () => {
  const report = assessValidityAndRepeatability({
    mbps: 1_000_000_000,
    ops_r: 50,
    ops_w: 0,
    flags: ["quiet_gate_failed", "engine_fallback"],
    pass_mbps: [990_000_000, 1_000_000_000, 1_010_000_000],
    p99_us: 500,
    p9999_us: 900,
  });
  assert.equal(report.validity.valid, false);
  const codes = report.validity.issues.map((i) => i.code);
  assert.ok(codes.includes("contamination"));
  assert.ok(codes.includes("unsupported_settings"));
  assert.ok(codes.includes("inadequate_tail_samples"));
  assert.equal(report.repeatability.measurable, true);
  assert.equal(report.repeatability.passCount, 3);
  assert.ok(report.repeatability.cvPct != null && report.repeatability.cvPct > 0 && report.repeatability.cvPct < 2);
});

test("missing data and single-pass repeatability are surfaced explicitly without arbitrary confidence score", () => {
  const report = assessValidityAndRepeatability({
    mbps: 0,
    ops_r: 0,
    ops_w: 0,
    flags: [],
    pass_mbps: [1_000_000_000],
    p99_us: 0,
    p9999_us: 0,
  });
  assert.equal(report.validity.valid, false);
  assert.equal(report.validity.issues[0].code, "missing_data");
  assert.equal(report.repeatability.measurable, false);
  assert.equal(report.repeatability.cvPct, null);
  assert.equal("confidenceScore" in report, false);
});
