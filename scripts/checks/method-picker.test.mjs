import assert from "node:assert/strict";
import test from "node:test";
import { readFileSync } from "node:fs";
import { BURST_CHOICE_LABEL, METHOD_PROFILES, hasUnsavedEdits, methodChoices, methodHeadlineLabel, methodKindLabel, methodProfiles, methodRunLabel, methodSizeMb, profileFromMethodConfig } from "../../src/methodPicker.ts";
import { toConfig } from "../../src/benchProfile.ts";

// Fixture ids: scripts/checks/method-ids.json lists the backend's method ids. A Rust test (method.rs, fixture_id_tests)
// pins that file to the backend list, so this test cannot drift from the Rust ids.
const FIXTURE_IDS = JSON.parse(readFileSync(new URL("./method-ids.json", import.meta.url), "utf8"));

const cdm = {
  id: "cdm-9.0.3",
  tool: "CrystalDiskMark",
  tool_version: "9.0.3",
  title: "CrystalDiskMark 9.0.3 default",
  copies: "The test list, 5 s timing and 5 s interval.",
  differs: "MapIO reports the median, not the tool's mean.",
  statistic: "Mean of passes (CDM label: Read / Write)",
  kind: "Native",
  headline_policy: "peak",
  file_mb: null,
};
const anvil = { ...cdm, id: "anvil-1.1.0", tool: "Anvil", tool_version: "1.1.0", kind: "External", headline_policy: "median" };
const methods = [cdm, anvil];

test("the method select lists MapIO's burst method first, then each backend method once", () => {
  const choices = methodChoices(methods);
  assert.deepEqual(choices[0], { value: "", label: BURST_CHOICE_LABEL });
  assert.equal(BURST_CHOICE_LABEL, "MapIO burst (default)");
  assert.deepEqual(choices.slice(1), [
    { value: "cdm-9.0.3", label: "CrystalDiskMark 9.0.3" },
    { value: "anvil-1.1.0", label: "Anvil 1.1.0" },
  ]);
  assert.equal(new Set(choices.map((c) => c.value)).size, choices.length, "values are unique");
  assert.equal(methodChoices([]).length, 1, "with no methods the select still offers the burst method");
});

test("the profile map has a non-empty, duplicate-free list for every fixture method, and no other keys", () => {
  assert.deepEqual(Object.keys(METHOD_PROFILES).sort(), [...FIXTURE_IDS].sort());
  for (const id of FIXTURE_IDS) {
    const list = METHOD_PROFILES[id];
    assert.ok(Array.isArray(list) && list.length > 0, `${id} has profiles`);
    assert.equal(new Set(list).size, list.length, `${id} profiles are unique`);
    assert.deepEqual(methodProfiles(id), list);
  }
  assert.deepEqual(METHOD_PROFILES["cdm-9.0.3"], ["default", "nvme"]);
  assert.deepEqual(METHOD_PROFILES["atto-4.01"], ["qd1"]);
  assert.deepEqual(METHOD_PROFILES["as-ssd-2.0.7316"], ["1gb"]);
  assert.deepEqual(METHOD_PROFILES["anvil-1.1.0"], ["incompressible", "0-fill"]);
  assert.deepEqual(METHOD_PROFILES["drive-map"], ["full", "coarse"]);
  assert.deepEqual(methodProfiles("nope"), [], "an unknown method has no profiles");
});

test("the run label names the method and words its headline from the method's policy", () => {
  assert.equal(
    methodRunLabel("cdm-9.0.3", methods),
    "This run used the CrystalDiskMark 9.0.3 method. The headline is the best pass, as the tool reports it.",
  );
  assert.equal(
    methodRunLabel("anvil-1.1.0", [{ ...anvil, id: "anvil-1.1.0" }]),
    "This run used the Anvil 1.1.0 method. MapIO's headline is the median of its passes.",
  );
  assert.equal(methodRunLabel(undefined, methods), "", "an old run or a burst run has no method label");
  assert.equal(methodRunLabel("", methods), "");
  assert.equal(methodRunLabel("ssd-9.9", methods), "This run used the ssd-9.9 method.", "an unlisted id is shown as its id, with no headline claim");
  assert.ok(!methodRunLabel("cdm-9.0.3", methods).includes("median"), "a best-run method never says median");
});

test("the headline sentence follows the policy for each method kind", () => {
  assert.equal(methodHeadlineLabel("peak"), "The headline is the best pass, as the tool reports it.");
  assert.equal(methodHeadlineLabel("median"), "MapIO's headline is the median of its passes.");
});

test("a method with a fixed file span is built at that span, from any profile's span", () => {
  const atto = { ...cdm, id: "atto-4.01", file_mb: 256 };
  const listed = [cdm, anvil, atto];
  assert.equal(methodSizeMb("atto-4.01", listed, 1024), 256, "ATTO needs its 256 MiB file whatever the default profile says");
  assert.equal(methodSizeMb("anvil-1.1.0", listed, 1024), 1024, "a method with no fixed span keeps the profile's span");
  assert.equal(methodSizeMb("nope", listed, 512), 512, "an unlisted method keeps the profile's span");
});

test("a drive map from the editor keeps its burst protocol and TRIM opt-in through toConfig (round trip)", () => {
  const cfg = {
    drive: "G:",
    label: "Drive map (coarse)",
    size_mb: 256,
    secs: 5,
    repeat: 1,
    gap_ms: 5000,
    unbuffered: true,
    write_through: false,
    pattern: "random",
    tests: [{ name: "RND 4KiB Q1 T1 read", bs: 4096, qd: 1, threads: 1, seq: false, read_pct: 100, secs: 5, ramp: 2, min_ops: 1000000 }],
    method: "drive-map",
    burst_protocol: true,
    drive_map_trim_opt_in: true,
    headline_policy: "median",
  };
  const p = profileFromMethodConfig(cfg, "drive-map", "coarse");
  assert.equal(p.burst_protocol, true, "the editor profile carries the burst protocol");
  assert.equal(p.drive_map_trim_opt_in, true, "the editor profile carries the TRIM opt-in");
  const sent = toConfig(p, "G:", "Drive map (coarse)");
  assert.equal(sent.burst_protocol, true, "the run config sends burst_protocol");
  assert.equal(sent.drive_map_trim_opt_in, true, "the run config sends drive_map_trim_opt_in");
  assert.equal(sent.method, "drive-map");
  const off = toConfig(profileFromMethodConfig({ ...cfg, burst_protocol: false, drive_map_trim_opt_in: false }, "drive-map"), "G:", "x");
  assert.equal(off.burst_protocol, undefined, "a burst-off config sends nothing extra");
  assert.equal(off.drive_map_trim_opt_in, undefined);
});

test("the method variant is kept on the profile so a reload shows it, and is never sent to the engine", () => {
  const cfg = { drive: "G:", label: "CrystalDiskMark best run, nvme", size_mb: 1024, secs: 5, repeat: 3, gap_ms: 5000, tests: [], method: "cdm-9.0.3", headline_policy: "peak" };
  const p = profileFromMethodConfig(cfg, "cdm-9.0.3", "nvme");
  assert.equal(p.method_profile, "nvme");
  assert.equal(toConfig(p, "G:", p.name).method_profile, undefined, "the variant is a picker field, not an engine field");
  assert.equal(profileFromMethodConfig(cfg, "cdm-9.0.3").method_profile, undefined, "no variant when none is given");
});

test("the kind note says whether the tool's own program ran the method", () => {
  assert.equal(methodKindLabel("External"), "Run by the tool's own program");
  assert.equal(methodKindLabel("Native"), "MapIO approximation of the tool's method");
});

test("a method config becomes the editor profile, with its tests as rows and the method id kept", () => {
  const cfg = {
    drive: "G:",
    label: "CrystalDiskMark 9.0.3 default",
    size_mb: 1024,
    secs: 5,
    repeat: 1,
    gap_ms: 5000,
    unbuffered: true,
    write_through: false,
    pattern: "cdm_z",
    affinity: "none",
    tests: [
      { name: "Seq1M Q8T1", bs: 1048576, qd: 8, threads: 1, seq: true, read_pct: 100, secs: 5, ramp: 5 },
      { name: "RND4K Q1T1", bs: 4096, qd: 1, threads: 1, seq: false, read_pct: 0, min_bytes: 2097152, cap: 1800 },
    ],
    method: "cdm-9.0.3",
  };
  const p = profileFromMethodConfig(cfg, "cdm-9.0.3");
  assert.equal(p.method, "cdm-9.0.3");
  assert.equal(p.name, cfg.label);
  assert.equal(p.size_mb, 1024);
  assert.equal(p.gap_ms, 5000);
  assert.equal(p.pattern, "cdm_z");
  assert.equal(p.rows.length, 2);
  assert.equal(p.rows[0].bs, 1048576);
  assert.equal(p.rows[0].qd, 8);
  assert.equal(p.rows[0].read, 100);
  assert.equal(p.rows[0].secs, 5);
  assert.equal(p.rows[0].ramp, 5);
  assert.equal(p.rows[1].stop, "bytes");
  assert.equal(p.rows[1].stopVal, 2, "min_bytes is read back in MB");
  assert.equal(p.rows[1].cap, 1800);
  assert.equal(p.rows[1].read, 0);
  assert.equal(new Set(p.rows.map((r) => r.id)).size, 2, "each row gets its own id");
  const noId = profileFromMethodConfig({ ...cfg, method: undefined }, "anvil-1.1.0");
  assert.equal(noId.method, "anvil-1.1.0", "without a method in the config, the chosen id is kept");
});

test("unsaved edits are detected against the applied method and the stored profile of the same name", () => {
  const stored = { name: "Mine", size_mb: 1024, secs: 5, repeat: 1, gap_ms: 300, unbuffered: true, write_through: true, pattern: "random", rows: [] };
  const copy = structuredClone(stored);
  assert.equal(hasUnsavedEdits(copy, [stored], null), false, "a copy of the stored profile has no edits");
  assert.equal(hasUnsavedEdits({ ...copy, secs: 9 }, [stored], null), true, "a changed setting is an edit");
  assert.equal(hasUnsavedEdits({ ...copy, name: "New" }, [stored], null), true, "a profile name with no stored match is an edit");
  const applied = JSON.stringify({ ...copy, name: "CDM", method: "cdm-9.0.3" });
  assert.equal(hasUnsavedEdits({ ...copy, name: "CDM", method: "cdm-9.0.3" }, [stored], applied), false, "the profile just applied from a method is clean");
  assert.equal(hasUnsavedEdits({ ...copy, name: "CDM", method: "cdm-9.0.3", secs: 7 }, [stored], applied), true, "an edit after applying is unsaved");
});
