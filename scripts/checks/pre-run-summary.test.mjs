// Device-free checks of src/preRunSummary.ts and of the guarantee that the summary never touches the start gates.
//   node --test scripts/checks/pre-run-summary.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const S = await import(new URL("../../src/preRunSummary.ts", import.meta.url).href);
const src = (rel) => readFileSync(new URL(rel, import.meta.url), "utf8").replace(/\r\n/g, "\n");

const MB = 1048576;
const row = (o = {}) => ({ seq: false, bs: 4096, read: 100, qd: 1, threads: 1, stop: "time", ...o });
const prof = (o = {}) => ({ name: "Test", size_mb: 1024, secs: 5, repeat: 1, unbuffered: true, write_through: true, pattern: "random", rows: [row()], ...o });
const file = { kind: "file", drive: "R:", fs: "NTFS", freeBytes: 500e9 };
const raw = { kind: "physical", disk_number: 3, model: "Test SSD", serial: "ABC123" };
const sum = (profile, target = file, extra = {}) => S.summarize({ profile, target, ...extra });

test("raw SPRandom steps are reported as writes regardless of their ignored read share", () => {
  const result = sum(prof({ rows: [row({ step_kind: "sprandom", read: 100 })] }), raw);
  assert.equal(result.writes.writes, true);
  assert.match(result.writes.basis, /preconditioning writes are not counted/);
  assert.ok(result.notes.some((note) => /raw disk destroy/i.test(note)));
});

test("phase steps are listed as phases rather than measured workloads", () => {
  const w = S.describeWorkload([row(), row({ step_kind: "idle" }), row({ step_kind: "sprandom" })]);
  assert.match(w, /1 test/);
  assert.match(w, /2 phase steps/);
});

// ---------------------------------------------------------------------------------------------------------------
// Words
// ---------------------------------------------------------------------------------------------------------------

test("workload: counts, block, queue, threads and read mix as ranges, or one value when equal", () => {
  const w = S.describeWorkload([row({ seq: true, bs: MB, qd: 8, read: 100 }), row({ bs: 4096, qd: 32, threads: 4, read: 0 })]);
  assert.match(w, /2 tests \(1 sequential, 1 random\)/);
  assert.match(w, /block 4K–1M/);
  assert.match(w, /queue depth 8–32/);
  assert.match(w, /threads 1–4/);
  assert.match(w, /0–100% read/);
  assert.match(S.describeWorkload([row({ qd: 4 }), row({ qd: 4 })]), /queue depth 4 ·/);
  assert.equal(S.describeWorkload([]), "no tests selected");
  assert.match(S.describeWorkload([row()]), /^1 test \(/);
});

test("passes: measured passes, warm-up and tests that run once", () => {
  assert.equal(S.describePasses(prof({ repeat: 1 })), "1 measured pass per test");
  assert.equal(S.describePasses(prof({ repeat: 5, warmup: true })), "5 measured passes per test, plus a discarded warm-up pass");
  assert.match(S.describePasses(prof({ rows: [row({ delay_s: 20 }), row()] })), /1 single-shot test/);
});

test("cache mode: unbuffered and write-through each stated, buffered warns", () => {
  assert.equal(S.describeCache(prof({ write_through: true })), "unbuffered (OS cache bypassed) · write-through (Linux: every write with FUA; Windows: flag only, no FUA seen on NVMe)");
  assert.match(S.describeCache(prof({ unbuffered: false, write_through: false })), /^buffered \(OS cache used: results can reflect RAM, not the drive\) · no write-through$/);
});

test("affinity: auto by default, none, a policy, a start CPU, an explicit list", () => {
  assert.match(S.describeAffinity(prof()), /^auto \(one L3 cache domain/, "absent = the engine default, auto");
  assert.match(S.describeAffinity(prof({ affinity: "auto" })), /^auto/);
  assert.match(S.describeAffinity(prof({ affinity: "none" })), /^none/);
  assert.equal(S.describeAffinity(prof({ affinity: "round_robin" })), "round robin");
  assert.equal(S.describeAffinity(prof({ affinity: "spread_cores", affinity_start: 2 })), "spread cores · starting at CPU 2");
  assert.equal(S.describeAffinity(prof({ affinity: "round_robin", affinity_list: [0, 2, 4] })), "CPUs 0, 2, 4 (explicit list)");
  assert.equal(S.describeAffinity(prof({ affinity: "none", affinity_list: [0, 2] })), "CPUs 0, 2 (explicit list)");
});

test("engine: platform default, requested loop and blocking Q1 path, and the reminder that the result records what ran", () => {
  assert.match(S.describeEngine(prof()), /^MapIO's default engine for this platform\./);
  assert.match(S.describeEngine(prof(), "linux"), /^io_uring \(falls back to pread\/pwrite/);
  assert.match(S.describeEngine(prof({ tuning: { loop_mode: "batch" }, sync_q1: true }), "windows"), /batch loop requested; blocking path for queue-depth-1 tests/);
  assert.match(S.describeEngine(prof()), /actually ran is recorded with the result/);
});

test("target: a drive with file system and free space, a raw disk with its serial, or none", () => {
  assert.equal(S.describeTarget(file), "R: · NTFS · 500.0 GB free");
  assert.equal(S.describeTarget(null), "none picked yet");
  assert.match(S.describeTarget(raw), /PhysicalDrive3 · Test SSD · serial ABC123/);
  assert.match(S.describeTarget({ kind: "physical", disk_number: 1 }), /serial not entered/);
});

// ---------------------------------------------------------------------------------------------------------------
// Write volume
// ---------------------------------------------------------------------------------------------------------------

test("a read-only profile on a drive still writes the temporary test file", () => {
  const w = S.estimateWrites({ profile: prof(), target: file });
  assert.equal(w.writes, true);
  assert.equal(w.fileBytes, 1024 * MB);
  assert.equal(w.timedWriteSeconds, 0);
  assert.equal(w.totalBytes, 1024 * MB);
  assert.match(w.basis, /test file/);
  assert.match(S.writeLine(w), /^about 1\.07 GB$/);
});

test("a read-only profile on a raw disk writes nothing", () => {
  const w = S.estimateWrites({ profile: prof(), target: raw });
  assert.equal(w.writes, false);
  assert.equal(w.totalBytes, 0);
  assert.equal(S.writeLine(w), "none");
  assert.match(w.basis, /^No writes/);
});

test("time-bounded writes without a known speed: no invented number, the seconds of writing instead", () => {
  const w = S.estimateWrites({ profile: prof({ repeat: 2, rows: [row({ read: 0, secs: 5 })] }), target: file });
  assert.equal(w.timedWriteSeconds, 10); // 5 s x 2 passes
  assert.equal(w.totalBytes, null);
  assert.equal(w.refWriteBps, null);
  assert.match(S.writeLine(w), /^unknown · 10 s of writing \+ 1\.07 GB estimated from file and targets$/);
  assert.match(w.basis, /depends on the drive's speed/);
  assert.ok(sum(prof({ rows: [row({ read: 0 })] })).notes.some((n) => /cannot be estimated yet/.test(n)));
});

test("time-bounded writes with a reference speed: file + seconds x speed, and it says where the speed came from", () => {
  const w = S.estimateWrites({ profile: prof({ repeat: 2, rows: [row({ seq: true, bs: MB, read: 0, secs: 5 })] }), target: file, refWriteBps: 1e9 });
  assert.equal(w.timedWriteSeconds, 10);
  assert.equal(w.totalBytes, 1024 * MB + 10 * 1e9);
  assert.match(w.basis, /10 s of writing at 1\.00 GB\/s \(the fastest write measured on this drive\)/);
  assert.match(S.writeLine(w), /^about 11\.1 GB$/);
  // A zero, negative or non-numeric speed is ignored.
  for (const bad of [0, -5, NaN, null, undefined]) assert.equal(S.estimateWrites({ profile: prof({ rows: [row({ read: 0 })] }), target: file, refWriteBps: bad }).totalBytes, null);
});

test("a mixed test counts only its write share; a read-only test adds nothing", () => {
  const mixed = S.estimateWrites({ profile: prof({ rows: [row({ read: 70, secs: 10 })] }), target: raw, refWriteBps: 1e9 });
  assert.ok(Math.abs(mixed.timedWriteSeconds - 3) < 1e-9); // 10 s x 30%
  assert.ok(Math.abs(mixed.totalBytes - 3e9) < 1);
  assert.equal(S.estimateWrites({ profile: prof({ rows: [row({ read: 100, secs: 10 })] }), target: raw }).timedWriteSeconds, 0);
});

test("ramp time writes too", () => {
  assert.equal(S.estimateWrites({ profile: prof({ rows: [row({ read: 0, secs: 5, ramp: 2 })] }), target: raw }).timedWriteSeconds, 7);
});

test("tests that stop after N requests or N MB give a known minimum, marked as a lower bound", () => {
  const ops = S.estimateWrites({ profile: prof({ rows: [row({ read: 0, bs: 4096, stop: "ops", stopVal: 1000000 })] }), target: raw });
  assert.equal(ops.minBytes, 1000000 * 4096);
  assert.equal(ops.totalBytes, 1000000 * 4096);
  assert.equal(ops.lowerBound, false);
  assert.match(S.writeLine(ops), /^about /);
  assert.match(ops.basis, /target.*time cap/i);
  const bytes = S.estimateWrites({ profile: prof({ repeat: 3, rows: [row({ read: 0, stop: "bytes", stopVal: 512 })] }), target: raw });
  assert.equal(bytes.minBytes, 512 * MB);
  // Read-only ops tests write nothing.
  assert.equal(S.estimateWrites({ profile: prof({ rows: [row({ read: 100, stop: "ops", stopVal: 1000000 })] }), target: raw }).minBytes, 0);
});

test("a warm-up pass counts as one more pass; a test with a set pause runs once", () => {
  const w = S.estimateWrites({ profile: prof({ repeat: 2, warmup: true, rows: [row({ read: 0, secs: 5 })] }), target: raw });
  assert.equal(w.timedWriteSeconds, 15); // 5 s x (2 + warm-up)
  const once = S.estimateWrites({ profile: prof({ repeat: 4, rows: [row({ read: 0, secs: 5, delay_s: 30 })] }), target: raw });
  assert.equal(once.timedWriteSeconds, 5);
});

test("single-shot and preparation rows follow the engine pass plan", () => {
  for (const r of [row({read: 0, stop: "ops", stopVal: 10}), row({read: 0, stop: "bytes", stopVal: 1})]) {
    const w = S.estimateWrites({profile: prof({repeat: 4, warmup: true, rows: [r]}), target: raw});
    assert.equal(w.minBytes, r.stop === "ops" ? 10 * 4096 : MB);
  }
  for (const r of [row({read: 0, delay_s: 0}), row({read: 0, pre: true}), row({read: 0, split_bytes: true})]) {
    const w = S.estimateWrites({profile: prof({repeat: 4, warmup: true, rows: [r]}), target: raw});
    assert.equal(w.timedWriteSeconds, r.delay_s != null ? 5 : 20);
  }
  assert.doesNotMatch(S.describePasses(prof({warmup: true, rows: [row({stop: "ops", stopVal: 10})]})), /warm-up pass/);
});

test("an empty request or byte target uses timed pass behavior", () => {
  for (const stop of ["ops", "bytes"]) {
    const w = S.estimateWrites({profile: prof({repeat: 2, warmup: true, rows: [row({read: 0, stop})]}), target: raw});
    assert.equal(w.timedWriteSeconds, 15);
  }
});

test("timed passes have no repeat limit: every requested pass is counted", () => {
  const p = prof({repeat: 99, warmup: true, rows: [row({read: 0, secs: 5})]});
  assert.equal(S.estimateWrites({profile: p, target: raw}).timedWriteSeconds, 500);
  assert.match(S.describePasses(p), /^99 measured passes/);
});

test("a steady-state test is counted as one long run of about five minutes, as the time estimate does", () => {
  assert.equal(S.estimateWrites({ profile: prof({ repeat: 3, rows: [row({ read: 0, stop: "steady", stopVal: 60 })] }), target: raw }).timedWriteSeconds, 300);
});

test("preconditioning writes are not counted, and the figure is marked a lower bound", () => {
  const w = S.estimateWrites({ profile: prof({ sprandom: true, rows: [row()] }), target: raw });
  assert.equal(w.writes, true);
  assert.equal(w.lowerBound, true);
  assert.match(w.basis, /preconditioning writes are not counted/);
});

// ---------------------------------------------------------------------------------------------------------------
// Notes
// ---------------------------------------------------------------------------------------------------------------

test("notes: raw writes destroy data, and the ERASE confirmation is still required", () => {
  const n = sum(prof({ rows: [row({ read: 0 })] }), raw, { refWriteBps: 1e9 }).notes;
  assert.ok(n.some((x) => /destroy all data on PhysicalDrive3/.test(x) && /ERASE confirmation/.test(x)));
  assert.ok(!sum(prof(), raw).notes.some((x) => /destroy/.test(x)), "a read-only raw run does not claim to destroy data");
});

test("notes: not enough free space, not NTFS, buffered I/O, no tests", () => {
  assert.ok(sum(prof({ size_mb: 4096 }), { ...file, freeBytes: 1e9 }).notes.some((x) => /needs 4\.29 GB but R: has 1\.00 GB free/.test(x)));
  assert.ok(sum(prof(), { ...file, fs: "exFAT" }).notes.some((x) => /exFAT, not NTFS/.test(x)));
  assert.ok(sum(prof({ unbuffered: false })).notes.some((x) => /Buffered I\/O/.test(x)));
  assert.ok(sum(prof({ rows: [] })).notes.some((x) => /No tests are selected/.test(x)));
  assert.deepEqual(sum(prof()).notes, [], "a plain read-only run on NTFS has nothing to warn about");
});

test("summary: every field the plan names is present", () => {
  const s = sum(prof({ name: "Quick check", repeat: 3, affinity: "round_robin", headline_policy: "peak" }));
  for (const k of ["target", "engine", "workload", "writes", "cache", "affinity", "passes", "headline", "pattern", "profileName", "notes"]) assert.ok(k in s, k);
  assert.equal(s.profileName, "Quick check");
  assert.match(s.headline, /fastest pass/);
  assert.equal(sum(prof()).headline, "median of the passes");
});

// ---------------------------------------------------------------------------------------------------------------
// The summary must not weaken the start gates. These read the real source, so a change to a gate fails here.
// ---------------------------------------------------------------------------------------------------------------

const runner = src("../../src/components/BenchRunner.tsx");
const setup = src("../../src/components/BenchSetupWizard.tsx");
const summaryTsx = src("../../src/components/PreRunSummary.tsx");
const bench = src("../../src-tauri/src/bench/runner.rs") + src("../../src-tauri/src/bench/checks.rs");

test("gate (frontend): raw writes need the ERASE lock complete, not a typed serial", () => {
  const lines = [
    'r.step_kind === "sprandom"',
    "const rawSerialOk = !rawWrites || confirmEnabled(rawConfirm);",
    "const canStart = profileValid && !!chosen.length && (rawTarget ? rawSerialOk && eraseOk : !!drive) && !traceBlock && extraProfilesOk;",
    "if (rawWrites) cfg.confirm_token = confirmToken(rawConfirm) ?? undefined;",
    '<button className="btn primary" onClick={start} disabled={!canStart || startReview.profileRevision',
    "DESTROYS ALL DATA on {diskName(",
    "Type ERASE and slide to the end to unlock writes.",
  ];
  for (const l of lines) assert.ok(runner.includes(l), `BenchRunner.tsx no longer contains: ${l}`);
});

test("gate (frontend): a run can only start through start(), which is only reachable from the gated button", () => {
  // Two call sites: start() (the gated button) and the --run-config launch, whose file is the approved test (it carries
  // its own serial confirmation, which the engine's raw gate checks like any run) and is read once at app start.
  assert.equal((runner.match(/api\.benchStart\(/g) ?? []).length, 2, "benchStart must have exactly two call sites");
  // The launch request lives in benchLaunch.ts (so App does not load the runner); the runner's launch effect takes it from there.
  const launch = runner.slice(runner.indexOf("const cfg = takePendingLaunch();"), runner.indexOf("const [charts3d") > -1 ? undefined : undefined);
  const launchSrc = src("../../src/benchLaunch.ts");
  assert.ok(launch.includes("api.benchStart(cfg)") && launchSrc.includes("let pendingLaunch"), "the second call lives in the launch effect fed by pendingLaunch");
  assert.equal((runner.match(/api\.benchStartMulti\(/g) ?? []).length, 1, "benchStartMulti must have exactly one call site");
  assert.equal((runner.match(/onClick=\{start\}/g) ?? []).length, 1);
  assert.ok(setup.includes("onClick={onReviewStart}"), "the setup start button must open review");
  const startFn = runner.slice(runner.indexOf("const start = async () => {"), runner.indexOf("const [charts3d"));
  assert.ok(startFn.includes("api.benchStart(cfg, reviewedProfile)"), "a benchStart call lives in start() and passes the reviewed profile");
  assert.ok(startFn.includes("api.benchStartMulti(cfg"), "the multi-drive path stays inside the same checked start function");
});

test("gate (backend): the raw-disk gate still checks the ERASE confirmation before a write run", () => {
  assert.ok(bench.includes("fn check_raw_gate("));
  assert.ok(bench.includes("check_raw_gate(&info, writable, serial, cfg.confirm_token.as_deref())"), "the run start no longer calls check_raw_gate with the typed serial");
  assert.ok(bench.includes('"missing ERASE confirmation refused"'), "the backend test for a missing serial was removed");
  assert.ok(bench.includes('"wrong ERASE confirmation refused"'), "the backend test for a wrong serial was removed");
});

test("the summary component is display only: no inputs, buttons, handlers, api calls or gate state", () => {
  for (const banned of ["onClick", "onChange", "onSubmit", "<button", "<input", "<select", "api.", "benchStart", "canStart", "rawSerialOk", "confirmSerial", "setConfirmSerial", "rawWrites"]) {
    assert.ok(!summaryTsx.includes(banned), `PreRunSummary.tsx must not contain ${banned}`);
  }
});

test("the summary receives data only: no function props and no gate state", () => {
  assert.equal((setup.match(/<PreRunSummary/g) ?? []).length, 1, "exactly one use of the summary, and none in comments");
  const at = setup.indexOf("<PreRunSummary");
  assert.ok(at >= 0, "BenchSetupWizard.tsx does not render the summary");
  const tag = setup.slice(at, setup.indexOf("/>", at) + 2);
  const props = tag.replace("<PreRunSummary", "");
  assert.ok(!props.includes("=>"), `the summary tag passes a function: ${tag}`);
  assert.ok(!props.includes("function"), `the summary tag passes a function: ${tag}`);
  for (const word of ["start", "canStart", "confirm", "rawSerialOk", "rawWrites", "setRawTarget", "setConfirmSerial", "api"]) {
    assert.ok(!new RegExp(`\\b${word}`, "i").test(props), `the summary tag mentions ${word}: ${tag}`);
  }
});

test("the summary is placed before the Start button and the write confirmation", () => {
  const sumAt = setup.indexOf("<PreRunSummary");
  assert.ok(sumAt > 0);
  assert.ok(sumAt < setup.indexOf('<button className="btn primary bw-start-btn" disabled={!canStart}'), "the summary must come before the Start button");
  assert.ok(sumAt < setup.indexOf("{children}"), "the summary must come before the write confirmation inside the detailed editor");
});

test("reference write speed: the fastest pure-write result, using the peak when stored, skipping what must not be quoted", () => {
  const r = (o) => ({ read_pct: 0, mbps: 1e9, ...o });
  assert.equal(S.fastestWrite([]), null);
  assert.equal(S.fastestWrite([{ results: [r({ read_pct: 100 }), r({ read_pct: 70 })] }]), null, "reads and mixes are not write speeds");
  assert.equal(S.fastestWrite([{ results: [r({ mbps: 2e9 })] }, { results: [r({ mbps: 3e9 }), r({ mbps: 1e9, max_mbps: 4e9 })] }]), 4e9);
  assert.equal(S.fastestWrite([{ results: [r({ mbps: 5e9, flags: ["throttled"] }), r({ mbps: 1e9 })] }], (x) => !(x.flags ?? []).includes("throttled")), 1e9);
  assert.equal(S.fastestWrite([{ results: [r({ mbps: NaN }), r({ mbps: -5 }), r({ mbps: 0 })] }]), null);
});

test("the reference speed feeds the estimate: more writing time means a bigger figure", () => {
  const ref = S.fastestWrite([{ results: [{ read_pct: 0, mbps: 2e9 }] }]);
  const a = S.estimateWrites({ profile: prof({ rows: [row({ read: 0, secs: 5 })] }), target: raw, refWriteBps: ref });
  const b = S.estimateWrites({ profile: prof({ rows: [row({ read: 0, secs: 10 })] }), target: raw, refWriteBps: ref });
  assert.equal(a.totalBytes, 5 * 2e9);
  assert.equal(b.totalBytes, 10 * 2e9);
});
