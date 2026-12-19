import assert from "node:assert/strict";
import test from "node:test";
import { buildCpuPoints, buildRidges } from "../../src/resultCharts.ts";
import { pairResults } from "../../src/benchValidity.ts";
import fs from "node:fs";
import path from "node:path";

const rows = [
  { name: "read row", seq: true, bs: 4096, qd: 1, threads: 1, read_pct: 100, hist: [0, 2], p99_us: 2, iops: 100, workers: [{ cpu_pct: 12 }], ops_r: 2, ops_w: 0 },
  { name: "write row", seq: false, bs: 4096, qd: 4, threads: 2, read_pct: 0, hist: [0, 1, 3], p99_us: 4, iops: 200, workers: [{ cpu_pct: 20 }], ops_r: 0, ops_w: 4 },
];

test("row pairing uses workload shape and recorded range rather than matching labels", () => {
  const a = [{ ...rows[0], name: "same", test_spec: { range_mb: 64 } }];
  const wrong = { ...rows[0], name: "same", test_spec: { range_mb: 256 } };
  const right = { ...rows[0], name: "renamed", test_spec: { range_mb: 64 } };
  assert.equal(pairResults(a, [wrong, right])[0].b, right);
  assert.equal(pairResults(a, [wrong]).length, 0);
  assert.equal(pairResults(a, [rows[0]]).length, 0);
});

test("3D chart data retains source row indices for linked selection", () => {
  assert.deepEqual(buildRidges(rows).ridges.map((ridge) => ridge.row), [0, 1]);
  assert.deepEqual(buildCpuPoints(rows).points.map((point) => point.row), [0, 1]);
});

test("3D result charts expose selection callbacks for their plots and evidence tables", () => {
  const root = process.cwd();
  const chart = fs.readFileSync(path.join(root, "src/components/ResultCharts.tsx"), "utf8");
  const plot = fs.readFileSync(path.join(root, "src/components/Plot3D.tsx"), "utf8");
  assert.match(chart, /onSelectIndex/);
  assert.match(chart, /aria-pressed/);
  assert.match(plot, /onPointSelect/);
});
