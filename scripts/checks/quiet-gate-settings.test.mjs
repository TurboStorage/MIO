// Quiet gate and test-size settings: a profile that carries them stays valid (an invalid profile disables Run), and the
// validator no longer caps the drive under test. Run: node --import ./scripts/checks/tsResolve.mjs --test scripts/checks/quiet-gate-settings.test.mjs
import assert from "node:assert/strict";
import test from "node:test";
import { validProfile } from "../../src/assistantActions.ts";
import { BUILTIN } from "../../src/benchmarks/index.ts";
import { DEFAULT_QUIET_GATE } from "../../src/types.ts";

const plain = () => structuredClone(BUILTIN.find((profile) => !profile.pts));

test("a profile with a quiet gate setting stays valid, and the defaults are the old limits", () => {
  assert.deepEqual(DEFAULT_QUIET_GATE, { cpu_max_pct: 10, disk_max_mbps: 10, disk_max_iops: 200, refuse: false });
  assert.equal(validProfile({ ...plain(), quiet_gate: { cpu_max_pct: 25, refuse: true } }, { allowSteps: true }), true);
  assert.equal(validProfile({ ...plain(), quiet_gate: DEFAULT_QUIET_GATE }, { allowSteps: true }), true);
});

test("a quiet gate setting with a negative, non-finite or unknown field is refused", () => {
  assert.equal(validProfile({ ...plain(), quiet_gate: { cpu_max_pct: -1 } }, { allowSteps: true }), false);
  assert.equal(validProfile({ ...plain(), quiet_gate: { disk_max_mbps: Number.NaN } }, { allowSteps: true }), false);
  assert.equal(validProfile({ ...plain(), quiet_gate: { cpu: 5 } }, { allowSteps: true }), false);
  assert.equal(validProfile({ ...plain(), quiet_gate: { refuse: "yes" } }, { allowSteps: true }), false);
});

test("the test size is not capped by the validator: a 2 TB whole-drive size is valid, and so is a small one", () => {
  assert.equal(validProfile({ ...plain(), size_mb: 2_000_000 }, { allowSteps: true }), true, "2 TB in MB");
  assert.equal(validProfile({ ...plain(), size_mb: 32 }, { allowSteps: true }), true, "32 MB");
});
