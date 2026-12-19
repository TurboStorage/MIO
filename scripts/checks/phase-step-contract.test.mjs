import { test } from "node:test";
import assert from "node:assert/strict";
import { toTest, stepRefusal } from "../../src/benchProfile.ts";
import { base, row, idleStep, sprandomStep, trimStep } from "../../src/benchmarks/kit.ts";
import { validProfile } from "../../src/assistantActions.ts";
import { moveRow, stepKindOf } from "../../src/benchStepDnd.ts";

test("phase steps serialize only fields the Rust engine accepts", () => {
  const idle = toTest(idleStep({ delay_s: 30 }));
  assert.equal(idle.step_kind, "idle");
  assert.equal(idle.bs, 0);
  assert.equal(idle.delay_s, 30);
  assert.equal(idle.secs, undefined);
  for (const row of [sprandomStep(), trimStep({ trim_opt_in: true })]) {
    const sent = toTest(row);
    assert.equal(sent.bs, 0);
    assert.equal(sent.secs, undefined);
    assert.ok(sent.step_kind);
  }
});

test("user profiles accept phase steps but assistant proposals do not", () => {
  const profile = base("steps", [sprandomStep(), trimStep({ trim_opt_in: true }), idleStep()]);
  assert.equal(validProfile(profile, { allowSteps: true }), true);
  assert.equal(validProfile(profile), false);
});

test("an explicitly opted-in workload can retain its pre-pass TRIM in a user profile", () => {
  const profile = base("pretrim", [row({ read: 0, trim_pct: 50, trim_opt_in: true })]);
  assert.equal(validProfile(profile, { allowSteps: true }), true);
  assert.equal(validProfile(profile), false);
});

test("SPRandom settings cannot be silently attached to another row kind", () => {
  const profile = base("bad", [row({ spr_op: 0.2 })]);
  assert.equal(validProfile(profile, { allowSteps: true }), false);
  assert.equal(validProfile(profile), false);
});

test("idle steps reject zero or fractional seconds and have no upper limit", () => {
  for (const duration of [0, 0.5]) {
    assert.ok(stepRefusal(idleStep({ delay_s: duration }), {}));
  }
  assert.equal(stepRefusal(idleStep({ delay_s: 1 }), {}), null);
  assert.equal(stepRefusal(idleStep({ delay_s: 86400 }), {}), null);
  assert.equal(stepRefusal(idleStep({ delay_s: 31536000 }), {}), null, "a 365-day idle step is accepted");
});

test("blueprint row moves use insertion positions from the original sequence", () => {
  assert.deepEqual(moveRow(["a", "b", "c"], 0, 3), ["b", "c", "a"]);
  assert.deepEqual(moveRow(["a", "b", "c"], 2, 0), ["c", "a", "b"]);
  assert.equal(stepKindOf(idleStep()), "idle");
});
