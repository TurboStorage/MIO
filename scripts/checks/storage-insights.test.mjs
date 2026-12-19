import test from "node:test";
import assert from "node:assert/strict";
import { diagnoseRun, driveFingerprint, driftAssessment, profileFidelity, reproductionCapsule } from "../../src/storageInsights.ts";

function result(overrides = {}) {
  return {
    name: "4K random read", bs: 4096, qd: 8, threads: 1, seq: false, read_pct: 100,
    secs: 10, bytes_r: 0, bytes_w: 0, ops_r: 1000, ops_w: 0, mbps: 100,
    iops: 1000, lat_avg_us: 10, p50_us: 8, p95_us: 18, p99_us: 30, p999_us: 60,
    p9999_us: 100, p99999_us: 150, p999999_us: 200, p9999999_us: 250,
    p99999999_us: 300, p999999999_us: 350, max_us: 400, pre: false, slowest_pct: null,
    retested: false, steady: null, steady_at_s: 0, passes: 3, pass_mbps: [100, 101, 99],
    hist: [], series: [], test_spec: { name: "4K random read", bs: 4096, qd: 8, threads: 1, seq: false, read_pct: 100 }, ...overrides,
  };
}

function run(id, row = result(), overrides = {}) {
  return {
    id, label: "Read profile", drive: "test-target", when: id, size_mb: 1024, secs: 10,
    drive_model: "Example NVMe", drive_bus: "PCIe", drive_serial_hash: "012345abcdef",
    manifest: { schema: 3, fs_type: { value: "NTFS", reason: null } },
    results: [row], ...overrides,
  };
}

test("diagnosis explains queue underfill and keeps host-held evidence visible", () => {
  const findings = diagnoseRun(run(1, result({ total_oio: 16, qd_device: 4, qd_host_held: 2 })));
  const queue = findings.find((finding) => finding.id === "queue-underfill");
  assert.ok(queue);
  assert.match(queue.evidence.join(" "), /requested 16, achieved 4/);
  assert.match(queue.counterEvidence.join(" "), /host-held/);
});

test("thermal counter increase is detected, while lifetime counter alone is not", () => {
  const row = result({ thermal_start: { tmt1_count: 8 }, thermal_end: { tmt1_count: 8 } });
  assert.equal(diagnoseRun(run(1, row)).some((finding) => finding.id === "thermal"), false);
  row.thermal_end = { tmt1_count: 9 };
  assert.equal(diagnoseRun(run(1, row)).some((finding) => finding.id === "thermal"), true);
  assert.equal(diagnoseRun(run(1, result({ thermal_end: { tmt1_count: 8 } }))).some((finding) => finding.id === "thermal"), false);
});

test("fingerprint reports observed coverage without inventing a composite score", () => {
  const selected = run(1);
  const fingerprint = driveFingerprint(selected, [selected]);
  assert.equal(fingerprint.find((item) => item.id === "burst")?.covered, true);
  assert.equal(fingerprint.find((item) => item.id === "locality")?.covered, false);
  assert.ok(fingerprint.every((item) => !("score" in item)));
});

test("profile fidelity provides ranked pattern matches and explicit unknown dimensions", () => {
  const matches = profileFidelity(result());
  assert.ok(matches.length > 0);
  assert.ok(matches[0].score >= matches.at(-1).score);
  assert.ok(Array.isArray(matches[0].unknown));
});

test("drift needs three matching prior runs and then flags material change", () => {
  const selected = run(4, result({ median_mbps: 70 }));
  const history = [selected, ...[1, 2, 3].map((id) => run(id, result({ median_mbps: 100 })))];
  const drift = driftAssessment(selected, selected.results[0], history);
  assert.equal(drift.status, "changed");
  assert.equal(drift.sampleCount, 3);
  assert.equal(drift.deltaPct, -30);
  assert.equal(driftAssessment(selected, selected.results[0], history.slice(0, 3)).status, "insufficient");
  const invalid = run(2, result({ median_mbps: 100, flags: ["quiet_gate_failed"] }));
  const future = run(5, result({ median_mbps: 100 }));
  assert.equal(driftAssessment(selected, selected.results[0], [selected, history[1], invalid, future]).status, "insufficient");
  assert.equal(driftAssessment({ ...selected, drive_serial_hash: "unavailable" }, selected.results[0], history).status, "unavailable");
  assert.equal(driftAssessment(selected, result({ median_mbps: 70, flags: ["errors_tolerated"] }), history).status, "unavailable");
});

test("capsule omits local paths and raw serial while retaining safe workload and evidence", () => {
  const selected = run(1, result({ test_spec: { bs: 4096, replay_trace: "C:\\private\\trace.bin" }, telemetry: { file: "C:\\private\\telemetry.jsonl", file_error: "C:\\private\\error", preview: [{ at_ms: 1, t_s: 0, read_error: "C:\\private\\probe" }] }, verify: { mode: "read", blocks_checked: 20, mismatches: 0 } }), { drive: "C:\\private\\disk", drive_serial: "raw-serial-value" });
  const capsule = reproductionCapsule(selected);
  const serialized = JSON.stringify(capsule);
  assert.doesNotMatch(serialized, /C:\\private/);
  assert.doesNotMatch(serialized, /raw-serial-value/);
  assert.equal(capsule.run.rows[0].verification.blocks_checked, 20);
  assert.equal(capsule.run.target.serial_hash, selected.drive_serial_hash);
  assert.equal(capsule.run.rows[0].telemetry.file, undefined);
  assert.equal(capsule.run.rows[0].telemetry.preview[0].read_error, undefined);
});
