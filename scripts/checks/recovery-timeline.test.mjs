import "./tsResolve.mjs";
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
import { resolve } from "node:path";
import ts from "typescript";

// Exercise the real pure helpers without importing React or the component's CSS side effect.
const component = readFileSync(new URL("../../src/components/charts/RecoveryTimeline.tsx", import.meta.url), "utf8");
const helpers = component.slice(component.indexOf("type Loaded ="), component.indexOf("export default function RecoveryTimeline("));
const perSecondUrl = pathToFileURL(resolve("src/charts/perSecond.ts")).href;
const contractsUrl = pathToFileURL(resolve("src/charts/contracts.ts")).href;
const transpiled = ts.transpileModule(
  `import { getField, iopsSeries, throughputSeries, valueAt } from ${JSON.stringify(perSecondUrl)};\n` +
  `import type { SeriesResponse } from ${JSON.stringify(contractsUrl)};\n` +
  helpers,
  { compilerOptions: { module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ES2022 } },
).outputText;
const helpersUrl = `data:text/javascript;base64,${Buffer.from(transpiled).toString("base64")}`;
const { alignTelemetryTemperature, recoverySeries } = await import(helpersUrl);

function response(kind, t_s, fields, per_bucket = t_s.map(() => 1)) {
  return {
    file: "fixture",
    kind,
    t_s,
    per_bucket,
    total_samples: per_bucket.reduce((sum, n) => sum + n, 0),
    window_samples: per_bucket.reduce((sum, n) => sum + n, 0),
    fields: Object.entries(fields).map(([name, values]) => ({ name, mean: values, min: values, max: values })),
    notes: [],
  };
}

test("sparse telemetry only fills bins within half a sample interval", () => {
  const values = alignTelemetryTemperature(
    [0, 0.5, 1, 4.9, 5, 5.1, 9.5, 10, 10.6],
    { t_s: [0, 10], temp_c: [30, 40], per_bucket: [1, 1] },
    { measurementStartMs: 1_000_000, telemetryStartMs: 1_000_000, intervalMs: 1000 },
  );
  assert.deepEqual(values, [30, 30, null, null, null, null, 40, 40, null]);
});

test("temperature aligns to measured and telemetry wall-clock starts, including small clock-rate skew", () => {
  const values = alignTelemetryTemperature(
    [0, 0.5, 5, 10.501, 11.1],
    { t_s: [0.5, 10.5], temp_c: [31, 39], per_bucket: [1, 1] },
    {
      measurementStartMs: 1_000_000,
      telemetryStartMs: 990_000,
      intervalMs: 1000,
      first: { t_s: 0.5, at_ms: 1_000_500 },
      last: { t_s: 10.5, at_ms: 1_010_501 },
    },
  );
  assert.deepEqual(values, [31, 31, null, 39, null]);
});

test("early-ending telemetry becomes a gap instead of repeating its last temperature", () => {
  const values = alignTelemetryTemperature(
    [0, 1, 2, 2.6, 3],
    { t_s: [0, 1], temp_c: [35, 36], per_bucket: [1, 1] },
    { measurementStartMs: 5_000_000, telemetryStartMs: 5_000_000, intervalMs: 1000 },
  );
  assert.deepEqual(values, [35, 36, null, null, null]);
});

test("missing start anchors do not imply that two independent series share a clock", () => {
  const values = alignTelemetryTemperature(
    [0, 1],
    { t_s: [0, 1], temp_c: [30, 31], per_bucket: [1, 1] },
    { intervalMs: 1000 },
  );
  assert.deepEqual(values, [null, null]);
});

test("mixed-row write bytes reconstruct from total minus reads; missing totals remain a gap", () => {
  const bins = response("bins", [0, 0.1, 0.2, 0.3, 0.4], {
    ops: [10, 20, 30, 40, 50],
    bytes: [1000, 2000, null, 4000, 1000],
    bytes_r: [600, 800, 100, 4000, 1000],
  }, [1, 2, 1, 1, 1]);
  const chart = recoverySeries({ bins, latency: null, telemetry: null }, 50);
  assert.deepEqual(chart.gbWritten, [4e-7, 2.8e-6, null, 2.8e-6, 2.8e-6]);
});

test("all-read and all-write row definitions reconstruct without a read split", () => {
  const bins = response("bins", [0, 0.1], { ops: [10, 20], bytes: [1000, 2000] }, [1, 2]);
  const reads = recoverySeries({ bins, latency: null, telemetry: null }, 100);
  const writes = recoverySeries({ bins, latency: null, telemetry: null }, 0);
  assert.deepEqual(reads.gbWritten, [0, 0]);
  assert.deepEqual(writes.gbWritten, [1e-6, 5e-6]);
});
