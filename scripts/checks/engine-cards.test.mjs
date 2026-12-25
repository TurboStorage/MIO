import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { ENGINE_LIMITS, engineProfilePatch, engineTuningPatch, nativeEngineCards, nativeEngineKey } from "../../src/benchProfile.ts";

const read = (rel) => fs.readFileSync(path.join(process.cwd(), rel), "utf8");

const rwfTuning = { engine: "preadv2", rwf_hipri: true, rwf_dsync: true, rwf_nowait: true, registered: false };

test("a libaio or preadv2 profile maps to its own card, not native", () => {
  assert.equal(nativeEngineKey("libaio"), "libaio");
  assert.equal(nativeEngineKey("preadv2"), "preadv2");
  assert.equal(nativeEngineKey("ioring"), "ioring");
  assert.equal(nativeEngineKey("passthrough"), "passthrough");
  assert.equal(nativeEngineKey("native"), "native");
  assert.equal(nativeEngineKey("default"), "native", "legacy records saved with default read as native");
  assert.equal(nativeEngineKey(undefined), "native");
});

test("libaio and preadv2 cards show only on Linux, or when the profile already selects one", () => {
  assert.deepEqual(nativeEngineCards("linux", "native"), ["native", "ioring", "passthrough", "libaio", "preadv2"]);
  assert.deepEqual(nativeEngineCards("windows", "native"), ["native", "ioring", "passthrough"]);
  assert.deepEqual(nativeEngineCards("macos", "native"), ["native", "ioring", "passthrough"]);
  assert.deepEqual(nativeEngineCards(null, "native"), ["native", "ioring", "passthrough"]);
  // A non-Linux profile that somehow has libaio set keeps that card, so it shows as selected rather than native.
  assert.deepEqual(nativeEngineCards("windows", "libaio"), ["native", "ioring", "passthrough", "libaio"]);
  assert.deepEqual(nativeEngineCards("windows", "preadv2"), ["native", "ioring", "passthrough", "preadv2"]);
  assert.deepEqual(nativeEngineCards("windows", "fio"), ["native", "ioring", "passthrough"], "an external tool key adds no card");
});

test("leaving preadv2 clears the RWF flags; staying on preadv2 keeps them", () => {
  for (const next of ["native", "ioring", "passthrough", "libaio"]) {
    const t = engineTuningPatch(rwfTuning, next);
    assert.equal(t.engine, next);
    assert.equal(t.rwf_hipri, undefined, `rwf_hipri cleared on ${next}`);
    assert.equal(t.rwf_dsync, undefined, `rwf_dsync cleared on ${next}`);
    assert.equal(t.rwf_nowait, undefined, `rwf_nowait cleared on ${next}`);
    assert.equal(t.registered, false, "other tuning fields are kept");
  }
  const kept = engineTuningPatch(rwfTuning, "preadv2");
  assert.deepEqual(kept, rwfTuning);
  assert.equal(engineTuningPatch(undefined, "libaio").engine, "libaio");
});

test("choosing preadv2 turns Sync Q1 on (io_knobs.rs refuses preadv2 off the blocking QD1 path); other engines leave it as set", () => {
  const off = { name: "p", sync_q1: false, tuning: { engine: "native" } };
  const on = engineProfilePatch(off, "preadv2");
  assert.equal(on.sync_q1, true);
  assert.equal(on.tuning.engine, "preadv2");
  assert.equal(off.sync_q1, false, "the input profile is not mutated");
  assert.equal(engineProfilePatch({ name: "p", tuning: {} }, "preadv2").sync_q1, true, "unset Sync Q1 is turned on too");
  assert.equal(on.sync_q1_auto, true, "preadv2 records that it turned Sync Q1 on");
  for (const eng of ["native", "ioring", "passthrough", "libaio"]) {
    assert.equal(engineProfilePatch(off, eng).sync_q1, false, `${eng} keeps Sync Q1 off`);
    assert.equal(engineProfilePatch({ ...off, sync_q1: true }, eng).sync_q1, true, `${eng} keeps Sync Q1 on`);
    const back = engineProfilePatch(on, eng);
    assert.equal(back.sync_q1, false, `leaving preadv2 for ${eng} turns off the Sync Q1 preadv2 turned on`);
    assert.equal("sync_q1_auto" in back, false, "the marker is dropped");
  }
  const userOn = engineProfilePatch({ ...off, sync_q1: true }, "preadv2");
  assert.equal(userOn.sync_q1_auto, undefined, "a Sync Q1 the user set is not marked");
  assert.equal(engineProfilePatch(userOn, "native").sync_q1, true, "and stays on after leaving preadv2");
  const leaving = engineProfilePatch({ name: "p", sync_q1: true, tuning: { engine: "preadv2", rwf_hipri: true } }, "native");
  assert.equal(leaving.tuning.rwf_hipri, undefined, "RWF flags still cleared on leaving preadv2");
});

test("engine limits state the io_knobs.rs rules", () => {
  assert.match(ENGINE_LIMITS.libaio, /queue depth 2 or more/);
  assert.match(ENGINE_LIMITS.libaio, /unbuffered \(direct\) I\/O/);
  assert.match(ENGINE_LIMITS.preadv2, /queue depth 1/);
  assert.match(ENGINE_LIMITS.preadv2, /hipri, dsync and nowait/);
  const knobs = read("src-tauri/src/bench/io_knobs.rs");
  assert.match(knobs, /Engine = libaio needs a queue/);
  assert.match(knobs, /Engine = libaio needs unbuffered/);
  assert.match(knobs, /Engine = preadv2 is the blocking path/);
});

test("wizard shows the Linux engine cards through the shared helpers and clears RWF flags on every engine change", () => {
  const wizard = read("src/components/BenchSetupWizard.tsx");
  assert.match(wizard, /nativeEngineCards\(currentFioOs\(\), activeEngineKey\)/);
  assert.match(wizard, /nativeCards\.map\(\(key\)/);
  assert.match(wizard, /nativeEngineKey\(profile\.tuning\?\.engine\)/);
  assert.match(wizard, /const selectNativeEngine = \(eng: NativeEngine\) => \{[\s\S]*?engineProfilePatch\(profile, eng\)/);
  assert.match(wizard, /engineTuningPatch\(profile\.tuning, "native"\)/, "external tool selection also leaves preadv2");
  assert.match(wizard, /selectedNativeEngine=\{activeEngineKey as NativeEngine\}/);
});

test("TuningControls widens the selectedNativeEngine type and keeps the RWF checkboxes outside the hidden picker", () => {
  const tuning = read("src/components/TuningControls.tsx");
  assert.match(tuning, /selectedNativeEngine\?: NativeEngine;/);
  assert.match(tuning, /engineProfilePatch\(profile, e\.target\.value as NativeEngine\)/);
  // The RWF block is gated on the engine only, not on the picker, so it stays visible when the wizard hides the picker.
  assert.match(tuning, /const activeEngine = selectedNativeEngine \?\? /);
  assert.match(tuning, /const isPreadv2 = activeEngine === "preadv2";/);
  assert.match(tuning, /\{isPreadv2 && \(/);
  assert.doesNotMatch(tuning, /selectedNativeEngine\s*&&\s*profile\.tuning\?\.engine === "preadv2"/);
  assert.match(tuning, /set\(\{ sync_q1: e\.target\.checked, sync_q1_auto: undefined \}\)/, "a manual Sync Q1 change clears the preadv2 marker");
});

test("a saved profile can be opened again from the profile tools", async () => {
  const { readFileSync } = await import("node:fs");
  const editor = readFileSync(new URL("../../src/components/BenchEditor.tsx", import.meta.url), "utf8");
  assert.match(editor, /Open a saved profile…/);
  assert.match(editor, /loadSaved\(\)\.find\(\(x\) => x\.name === e\.target\.value\)/);
});

test("a profile can still be run after any engine was picked by hand", async () => {
  const P = await import(new URL("../../src/benchProfile.ts", import.meta.url).href);
  const A = await import(new URL("../../src/assistantActions.ts", import.meta.url).href);
  const full = P.BUILTIN[0];
  for (const from of ["native", "ioring", "passthrough", "libaio", "preadv2"]) for (const to of ["native", "ioring", "passthrough", "libaio", "preadv2"]) {
    const p = P.engineProfilePatch(P.engineProfilePatch(full, from), to);
    assert.equal(A.validProfile(p, { allowSteps: true }), true, `${from} to ${to}`);
    if (to !== "preadv2") assert.equal("rwf_hipri" in p.tuning, false);
  }
  const flags = { ...full, tuning: { ...full.tuning, engine: "preadv2", rwf_hipri: true, rwf_dsync: undefined } };
  assert.equal(A.validProfile(flags), true, "the preadv2 options can be used, and one switched off again is no unknown setting");
  assert.equal(A.validProfile({ ...full, tuning: { ...full.tuning, rwf_hipri: "yes" } }), false);
  assert.equal(A.validProfile({ ...full, tuning: { ...full.tuning, unknown: 1 } }), false, "an unknown setting is still refused");
});

test("every setting a profile can hold is known to the check before a start", async () => {
  const { readFileSync } = await import("node:fs");
  const read = (f) => readFileSync(new URL(`../../src/${f}`, import.meta.url), "utf8").replaceAll("\r\n", "\n");
  const check = read("assistantActions.ts"), profiles = read("benchProfile.ts");
  for (const name of ["Profile", "Row"]) {
    const at = profiles.indexOf(`export interface ${name} `);
    const fields = [...profiles.slice(at, profiles.indexOf("\n}", at)).matchAll(/^ {2}(\w+)\??:/gm)].map((m) => m[1]);
    assert.ok(fields.length > 30, name);
    // The latency target is retired: the page offers a button that takes it out, and refuses to start with it.
    assert.deepEqual(fields.filter((f) => f !== "latency_target_us" && !check.includes(`"${f}"`)), [], name);
  }
});

test("the page takes its own drive map TRIM opt-in, start signal and archive path; an import or a proposal never does", async () => {
  const P = await import(new URL("../../src/benchProfile.ts", import.meta.url).href);
  const A = await import(new URL("../../src/assistantActions.ts", import.meta.url).href);
  const full = structuredClone(P.BUILTIN[0]);
  const game = { ...full, rows: [{ ...full.rows[0], read: 100, stop: "time", engine: "dstorage", ds_archive_path: "D:/a.bin" }] };
  for (const p of [{ ...full, drive_map_trim_opt_in: true }, { ...full, start_control: { name: "go", dir: undefined, wait_limit_s: 60 } }, game]) {
    assert.equal(A.validProfile(p, { allowSteps: true, own: true }), true);
    assert.equal(A.validProfile(p, { allowSteps: true }), false, "a file is not trusted with it");
    assert.equal(A.validProfile(p), false, "a proposal is not trusted with it");
  }
  assert.equal(A.validProfile({ ...full, start_control: { name: "go", extra: 1 } }, { allowSteps: true, own: true }), false);
  assert.equal(A.validProfile({ ...full, drive_map_trim_opt_in: "yes" }, { allowSteps: true, own: true }), false);
});
