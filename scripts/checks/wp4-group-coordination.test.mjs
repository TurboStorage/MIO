import "./tsResolve.mjs";
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { groupPlan, rememberPeer, selectedPeer } from "../../src/groupPlan.ts";
import { groupWindows } from "../../src/groupEvidence.ts";
import { parseMapio } from "../../src/import/mapio.ts";
import { benchmark } from "../../src/benchmarks/prosumer/locality-response-fingerprint.ts";

const src = (rel) => readFileSync(new URL(`../../src/${rel}`, import.meta.url), "utf8");

function makeMember(member, startMs, endMs, overrides = {}) {
  return {
    cell: { host: 42, member, launch_ms: startMs - 25 },
    status: "completed",
    durable_outcome: "complete",
    results: [
      {
        name: "RND 4K Q32",
        bs: 4096,
        threads: 4,
        qd: 8,
        seq: false,
        read_pct: 100,
        start_ms: startMs,
        end_ms: endMs,
        secs: (endMs - startMs) / 1000,
        mbps: 1.5e9,
        iops: 366210,
      },
    ],
    ...overrides,
  };
}

test("groupWindows accepts exact 100 ms start or end edge differences and flags 101 ms on either edge", () => {
  const a = makeMember(1, 10_000, 20_000);
  // Start edge: 100 ms passes, 101 ms flags
  assert.deepEqual(groupWindows(a, makeMember(2, 10_100, 20_000))[0], {
    index: 1,
    gap: 100,
    overlap: 9900,
    issue: "",
  });
  assert.equal(groupWindows(a, makeMember(2, 10_101, 20_000))[0].issue, "Different windows");

  // End edge: 100 ms passes, 101 ms flags
  assert.deepEqual(groupWindows(a, makeMember(2, 10_000, 20_100))[0], {
    index: 1,
    gap: 0,
    overlap: 10000,
    issue: "",
  });
  assert.equal(groupWindows(a, makeMember(2, 10_000, 20_101))[0].issue, "Different windows");

  // Both edges within 100 ms in opposite directions
  assert.equal(groupWindows(a, makeMember(2, 9_900, 20_100))[0].issue, "");
});

test("groupWindows rejects incomplete outcomes, clock drift, zero overlap, mismatched workloads, and missing rows", () => {
  const a = makeMember(1, 10_000, 20_000);
  assert.equal(groupWindows(a, makeMember(2, 10_000, 20_000, { status: "stopped" }))[0].issue, "Incomplete run");
  assert.equal(groupWindows(a, makeMember(2, 10_000, 20_000, { durable_outcome: "partial" }))[0].issue, "Incomplete run");
  assert.equal(groupWindows(a, makeMember(2, 20_000, 30_000))[0].issue, "No overlap");
  assert.equal(
    groupWindows(a, {
      ...makeMember(2, 10_000, 20_000),
      results: [{ ...makeMember(2, 10_000, 20_000).results[0], end_ms: 20_250, secs: 10 }],
    })[0].issue,
    "Check clock or duration",
  );
  assert.equal(
    groupWindows(a, {
      ...makeMember(2, 10_000, 20_000),
      results: [{ ...makeMember(2, 10_000, 20_000).results[0], bs: 8192 }],
    })[0].issue,
    "Different workloads",
  );
  assert.equal(groupWindows(a, makeMember(2, 10_000, 20_000, { results: [] }))[0].issue, "Missing row");
  assert.equal(groupWindows(a, makeMember(1, 10_000, 20_000))[0].issue, "Same device");
  assert.equal(groupWindows(a, makeMember(2, 10_000, 20_000, { cell: { host: 99, member: 2, launch_ms: 1 } }))[0].issue, "Unrelated sessions");
});

test("groupPlan rejects invalid/non-native engines and write-capable settings, and rememberPeer validates 12-hex IDs", () => {
  assert.ok(groupPlan(benchmark, ""));
  assert.ok(groupPlan(benchmark, "io_uring"));
  assert.equal(groupPlan(benchmark, "diskspd"), "");
  assert.equal(groupPlan({ ...benchmark, sprandom: true }), "");
  assert.equal(groupPlan({ ...benchmark, verify: "on_read" }), "");

  assert.equal(rememberPeer("not-hex"), false);
  assert.equal(rememberPeer("aabbccddeeff"), false);
  assert.equal(rememberPeer("AABBCCDDEEFF"), true);
  assert.equal(selectedPeer(), "AABBCCDDEEFF");
});

test("parseMapio rejects incomplete/truncated JSON and strips target/path fields from imported group runs", () => {
  assert.throws(() => parseMapio('{"label":"half', "truncated.json"));
  assert.throws(() => parseMapio(JSON.stringify({ label: "no results" }), "missing-results.json"));
  const clean = parseMapio(
    JSON.stringify({
      label: "Peer B",
      app_version: "0.1.1",
      when: 1797561000000,
      schema_version: 3,
      format_version: 2,
      drive: "E:\\secret-path",
      tool_paths: ["C:\\secret\\fio.exe"],
      status: "completed",
      durable_outcome: "complete",
      cell: { host: 42, member: 2, launch_ms: 9975 },
      results: [
        {
          name: "RND 4K Q32",
          bs: 4096,
          threads: 4,
          qd: 8,
          seq: false,
          read_pct: 100,
          mbps: 1.4e9,
          iops: 341796,
          ops_r: 3417960,
          ops_w: 0,
          start_ms: 10_050,
          end_ms: 20_050,
          secs: 10,
          hist: [10],
          test_spec: { path: "E:\\secret-file.bin" },
        },
      ],
    }),
    "peer-b.json",
  );
  assert.equal(clean.group?.cell?.host, 42);
  assert.ok(!JSON.stringify(clean).includes("secret"));
  assert.equal(groupWindows(makeMember(1, 10_000, 20_000), clean.group)[0].issue, "");
});

test("coordination UI preserves local target confirmation, cancellation cleanup, and never sums host rates", () => {
  const cellStart = src("components/CellStart.tsx");
  const cellDiscovery = src("components/CellDiscovery.tsx");
  const groupPairs = src("components/GroupPairs.tsx");
  const benchRunner = src("components/BenchRunner.tsx");

  assert.match(cellStart, /Each device uses its own reviewed target/);
  assert.match(cellStart, /void send\("close",""\)/);
  assert.match(cellStart, /version\.current\+\+/);
  assert.match(cellStart, /Some hosts did not acknowledge/);
  assert.match(cellDiscovery, /Choose your local file target in Benchmark/);
  assert.match(groupPairs, /never summed across hosts/);
  assert.match(benchRunner, /!extraDrives\.length \? groupPlan\(profile, selectedEngine\) : ""/);
});
