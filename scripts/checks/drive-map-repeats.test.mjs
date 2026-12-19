// Drive map repeats and rotation, as the editor sends them: default one pass (nothing sent), repeats and rotation carried
// from the method config to the profile and on to the run config, and the DriveMapFields labels.
// Run: node --import ./scripts/checks/tsResolve.mjs --test scripts/checks/drive-map-repeats.test.mjs
import assert from "node:assert/strict";
import test from "node:test";
import { readFileSync } from "node:fs";
import { toConfig } from "../../src/benchProfile.ts";
import { profileFromMethodConfig } from "../../src/methodPicker.ts";

const driveMapProfile = (extra = {}) => ({
  name: "Drive map (coarse)", summary: "", method: "drive-map", size_mb: 256, secs: 5, repeat: 1, gap_ms: 0,
  burst_protocol: true, rows: [], ...extra,
});

test("the default drive map sends no repeat fields: one pass, as today", () => {
  const c = toConfig(driveMapProfile(), "G:", "Drive map");
  assert.equal(c.drive_map_repeats, undefined);
  assert.equal(c.drive_map_rotate, undefined);
});

test("repeats above one and rotation are sent to the engine", () => {
  const c = toConfig(driveMapProfile({ drive_map_repeats: 3, drive_map_rotate: true }), "G:", "Drive map");
  assert.equal(c.drive_map_repeats, 3);
  assert.equal(c.drive_map_rotate, true);
});

test("a repeat of one is not sent (it is the default), and a non-integer count is not sent", () => {
  assert.equal(toConfig(driveMapProfile({ drive_map_repeats: 1 }), "G:", "x").drive_map_repeats, undefined);
  assert.equal(toConfig(driveMapProfile({ drive_map_repeats: 2.5 }), "G:", "x").drive_map_repeats, undefined);
});

test("a method config's repeats and rotation travel into the editor profile", () => {
  const cfg = { label: "Drive map (coarse)", method: "drive-map", size_mb: 256, secs: 5, repeat: 1, gap_ms: 0, tests: [], burst_protocol: true, drive_map_repeats: 4, drive_map_rotate: true };
  const p = profileFromMethodConfig(cfg, "drive-map", "coarse");
  assert.equal(p.drive_map_repeats, 4);
  assert.equal(p.drive_map_rotate, true);
  const plain = profileFromMethodConfig({ ...cfg, drive_map_repeats: 1, drive_map_rotate: false }, "drive-map", "coarse");
  assert.equal(plain.drive_map_repeats, undefined, "one pass is not carried");
  assert.equal(plain.drive_map_rotate, undefined);
});

test("the drive map controls are labelled with InfoTips and only the drive map shows them", () => {
  const src = readFileSync(new URL("../../src/components/BenchEditorFields.tsx", import.meta.url), "utf8");
  const block = src.slice(src.indexOf("export function DriveMapFields"), src.indexOf("export function SweepSettings"));
  assert.match(block, /Rotate order between repeats/);
  assert.match(block, /Math\.min\(10, Math\.max\(1/, "the editor clamps repeats to 1 to 10");
  assert.equal((block.match(/<InfoTip/g) || []).length, 3, "each control has an InfoTip");
  assert.match(block, /Allow the recovery TRIM/, "the operator sets the TRIM opt-in here (the engine refuses the recovery TRIM without it)");
  assert.match(block, /onTrimOptIn\(e\.target\.checked \|\| undefined\)/, "the box sets the opt-in only when ticked");
  const editor = readFileSync(new URL("../../src/components/BenchEditor.tsx", import.meta.url), "utf8");
  assert.match(editor, /profile\.method === "drive-map" && <DriveMapFields/);
  assert.match(editor, /onTrimOptIn=\{\(on\) => set\(\{ drive_map_trim_opt_in: on \}\)\}/);
});
