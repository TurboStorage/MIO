import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { resolveAutoWorkers } from "../../src/benchOio.ts";
import { applyAutoWorkerPatches, observeRows, planAutoWorkers, shouldApplyAutoWorkers } from "../../src/autoWorkers.ts";
import { base, row } from "../../src/benchmarks/kit.ts";

const wizardSource = () => fs.readFileSync(path.join(process.cwd(), "src/components/BenchSetupWizard.tsx"), "utf8");

test("resolveAutoWorkers always uses physicalCores and scales QD on top", () => {
  // No 256-thread or 4096-QD cap: a 300-core host and a 100000-deep target are used as they are.
  assert.deepEqual(resolveAutoWorkers(100000, 300), { threads: 300, qd: 334 });
  assert.deepEqual(resolveAutoWorkers(1, 16), { threads: 16, qd: 1 });
  assert.deepEqual(resolveAutoWorkers(16, 16), { threads: 16, qd: 1 });
  assert.deepEqual(resolveAutoWorkers(17, 16), { threads: 16, qd: 2 });
  assert.deepEqual(resolveAutoWorkers(256, 16), { threads: 16, qd: 16 });
  assert.deepEqual(resolveAutoWorkers(0, 0), { threads: 1, qd: 1 });
  assert.deepEqual(resolveAutoWorkers(31, 10.9), { threads: 10, qd: 4 });
});

test("auto workers give threads x qd near target OIO and are labelled as Auto workers", () => {
  const rows = [{ id: "a", qd: 1, threads: 1 }];
  const [p] = planAutoWorkers(rows, { oio: 100, cores: 16, protectedIds: new Set() });
  assert.equal(p.threads, 16);
  assert.ok(Math.abs(p.threads * p.qd - 100) < 16, "threads x qd within one core-width of target OIO");
  const wizard = wizardSource();
  assert.ok(wizard.includes("Auto workers ("), "the checkbox is labelled Auto workers with the core count");
  assert.ok(wizard.includes("Target OIO"), "the target OIO input is labelled");
});

test("built-in benchmark kit leaves affinity to the engine default (auto) and sets loop_mode to lookaside", () => {
  const p = base("Sample", [row()]);
  assert.equal(p.affinity, undefined, "absent = auto: one L3 cache domain when the CPU has several and the row fits");
  assert.equal(p.tuning?.loop_mode, "lookaside");
});

test("BenchSetupWizard exposes TuningControls and Auto workers directly in Benchmark tab", async () => {
  const tuning = fs.readFileSync(path.join(process.cwd(), "src/components/TuningControls.tsx"), "utf8");
  assert.ok(wizardSource().includes("<TuningControls"), "BenchSetupWizard must render TuningControls directly");
  assert.ok(wizardSource().includes("Auto workers"), "BenchSetupWizard must expose Auto workers mode");
  for (const field of ["Affinity", "Engine", "Registered", "Poll", "Submit batch", "Reap min", "Reap max", "Loop", "Stats", "Clock", "Priority", "Open", "Cycles"]) {
    assert.ok(tuning.includes(field), `TuningControls must include ${field}`);
  }
});

test("Auto workers applies only from its own events: toggle on, target OIO change, core count arriving, new plain rows", () => {
  const wizard = wizardSource();
  // No effect keyed on the Auto settings and profile together (the removed overwrite path).
  assert.ok(!/\[autoWorkers, running, targetOio, physicalCores, profile, onProfile\]/.test(wizard), "no profile-keyed Auto workers effect");
  // Toggle on and target OIO change call the same gated helper.
  assert.match(wizard, /if \(shouldApplyAutoWorkers\(\{ autoWorkers: on, running, cores: physicalCores \}\)\) applyAutoWorkers\(targetOio, physicalCores as number\);/);
  assert.match(wizard, /if \(shouldApplyAutoWorkers\(\{ autoWorkers: true, running, cores: physicalCores \}\)\) applyAutoWorkers\(nextOio, physicalCores as number\);/);
  // Core count arriving: keyed on the core count only.
  assert.match(wizard, /\}, \[physicalCores\]\);/);
  // New rows: the observation effect passes only the ids it has not seen before.
  assert.match(wizard, /const added = newRowIds\(seenRows\.current, profile\.rows\);/);
  assert.match(wizard, /applyAutoWorkers\(targetOio, physicalCores as number, added\)/);
});

test("Auto workers never writes during a run or with an unknown core count", () => {
  assert.equal(shouldApplyAutoWorkers({ autoWorkers: true, running: false, cores: 16 }), true);
  assert.equal(shouldApplyAutoWorkers({ autoWorkers: true, running: true, cores: 16 }), false);
  assert.equal(shouldApplyAutoWorkers({ autoWorkers: false, running: false, cores: 16 }), false);
  assert.equal(shouldApplyAutoWorkers({ autoWorkers: true, running: false, cores: null }), false);
  assert.equal(shouldApplyAutoWorkers({ autoWorkers: true, running: false, cores: undefined }), false);
  assert.equal(shouldApplyAutoWorkers({ autoWorkers: true, running: false, cores: 0 }), false);
  const rows = [{ id: "a", qd: 1, threads: 1 }];
  assert.deepEqual(planAutoWorkers(rows, { oio: 256, cores: null, protectedIds: new Set() }), [], "planner never computes from null cores");
  assert.deepEqual(planAutoWorkers(rows, { oio: 256, cores: undefined, protectedIds: new Set() }), []);
});

test("Start is refused while Auto workers is on and the core count is unknown", () => {
  const wizard = wizardSource();
  assert.match(wizard, /const autoWorkersWaiting = autoWorkers && physicalCores == null;/);
  assert.match(wizard, /<fieldset disabled=\{autoWorkersWaiting\}/, "the Start button is disabled through a fieldset while Auto workers is waiting");
  assert.match(wizard, /Auto workers: waiting for the physical core count/);
});

test("applying Auto workers keeps every other field of a row", () => {
  const rows = [
    { id: "a", qd: 1, threads: 1, bs: 4096, seq: false, read: 100, sweep: undefined },
    { id: "b", qd: 3, threads: 5, bs: 8192, seq: true, read: 0 },
  ];
  const patches = planAutoWorkers(rows, { oio: 32, cores: 16, protectedIds: new Set(["b"]) });
  const after = applyAutoWorkerPatches(rows, patches);
  assert.deepEqual(after[0], { id: "a", qd: 2, threads: 16, bs: 4096, seq: false, read: 100, sweep: undefined });
  assert.deepEqual(after[1], rows[1], "protected row is returned unchanged");
});

test("a sweep loaded from a saved profile is protected from the first observation", () => {
  const owned = new Set();
  const rows = [
    { id: "s1", qd: 1, threads: 1, bs: 4096, seq: false, read: 100 },
    { id: "s4", qd: 4, threads: 1, bs: 4096, seq: false, read: 100 },
    { id: "other", qd: 1, threads: 1, bs: 65536, seq: true, read: 0 },
  ];
  observeRows(null, owned, rows);
  assert.ok(owned.has("s1") && owned.has("s4"), "sweep-like rows are owned on mount");
  assert.ok(!owned.has("other"));
  const patches = planAutoWorkers(rows, { oio: 256, cores: 16, protectedIds: owned });
  assert.deepEqual(patches.map((p) => p.id), ["other"]);
});

test("TuningControls lists libaio and preadv2 as Linux only; RWF boxes only for preadv2; nowait needs unbuffered (io_knobs.rs)", () => {
  const tuning = fs.readFileSync(path.join(process.cwd(), "src/components/TuningControls.tsx"), "utf8");
  const types = fs.readFileSync(path.join(process.cwd(), "src/types.ts"), "utf8");
  assert.match(tuning, /<option value="libaio"[^>]*>Libaio \(Linux only\)<\/option>/, "libaio is in the engine picker with a Linux only note");
  assert.match(tuning, /<option value="preadv2"[^>]*>preadv2 \(Linux only\)<\/option>/, "preadv2 is in the engine picker with a Linux only note");
  for (const box of ["RWF hipri", "RWF dsync", "RWF nowait"]) assert.ok(tuning.includes(box), `${box} checkbox exists`);
  // The three boxes sit in one fragment that renders only when the engine is preadv2.
  assert.match(tuning, /profile\.tuning\?\.engine === "preadv2" && \(\s*<>[\s\S]*?RWF hipri[\s\S]*?RWF dsync[\s\S]*?RWF nowait[\s\S]*?<\/>\s*\)/, "RWF boxes gated on preadv2");
  // NOWAIT is disabled on buffered I/O, copied from the Rust refusal; it can still be unchecked.
  assert.match(tuning, /disabled=\{disabled \|\| \(!profile\.unbuffered && !profile\.tuning\?\.rwf_nowait\)\}/, "nowait disabled when buffered and not already on");
  assert.ok(tuning.includes("io_knobs.rs"), "the UI cites the Rust rules it mirrors");
  // Leaving preadv2 clears the RWF flags, because io_knobs.rs refuses them on every other engine.
  assert.match(tuning, /engineProfilePatch\(profile, e\.target\.value as NativeEngine\)/, "engine change goes through engineProfilePatch, which clears the RWF flags (tested in engine-cards.test.mjs)");
  for (const field of ["rwf_hipri?: boolean", "rwf_dsync?: boolean", "rwf_nowait?: boolean", '"libaio" | "preadv2"']) {
    assert.ok(types.includes(field), `types.ts has ${field}`);
  }
});

test("Loop shows the engine default (batch) when a profile does not set it, so the control never shows a loop the run does not use", () => {
  const tuning = fs.readFileSync(path.join(process.cwd(), "src/components/TuningControls.tsx"), "utf8");
  assert.ok(tuning.includes('profile.tuning?.loop_mode ?? "batch"'), "unset loop_mode is shown as batch");
  const spec = fs.readFileSync(path.join(process.cwd(), "src-tauri/src/bench/spec.rs"), "utf8");
  assert.match(spec, /pub enum LoopMode \{\s*#\[default\]\s*Batch,/, "the engine default is still Batch");
});

test("every run-level tuning control names its DiskSpd and fio equivalent, and Prealloc is reachable", () => {
  const tuning = fs.readFileSync(path.join(process.cwd(), "src/components/TuningControls.tsx"), "utf8");
  const titles = [...tuning.matchAll(/<label[^>]*\stitle="([^"]*)"/g)].map((m) => m[1]);
  assert.ok(titles.length >= 20, `found ${titles.length} label titles; the regex must see the tuning rows`);
  for (const title of titles) {
    assert.ok(title.includes("DiskSpd"), `tooltip must name DiskSpd: ${title}`);
    assert.ok(title.includes("fio"), `tooltip must name fio: ${title}`);
  }
  assert.ok(tuning.includes("prealloc"), "TuningControls must expose tuning.prealloc");
});
