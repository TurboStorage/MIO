import "./tsResolve.mjs";
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { shortFileReadProfile, unavailableEngineNames } from "../../src/firstRun.ts";
import { summarize } from "../../src/preRunSummary.ts";
import { validProfile } from "../../src/assistantActions.ts";

const src = (rel) => readFileSync(new URL(`../../src/${rel}`, import.meta.url), "utf8").replace(/\r\n/g, "\n");

test("shortFileReadProfile builds a short, unbuffered read-only native file profile", () => {
  const p = shortFileReadProfile({ engine: "preadv2", rwf_hipri: true });
  assert.equal(p.name, "Short file-read check");
  assert.equal(p.size_mb, 256);
  assert.equal(p.secs, 3);
  assert.equal(p.repeat, 1);
  assert.equal(p.unbuffered, true);
  assert.equal(p.tuning?.engine, "native");
  assert.equal(p.tuning?.rwf_hipri, undefined);
  assert.equal(p.rows.length, 2);
  assert.ok(p.rows.every((r) => r.read === 100 && !r.pre));
  assert.equal(validProfile(p, { allowSteps: true }), true);
});

test("unavailableEngineNames lists tools missing both PATH detection and custom paths", () => {
  const missing = unavailableEngineNames(
    [
      { name: "fio", available: true, version: "3.43", path: "fio" },
      { name: "diskspd", available: false, version: null, path: null },
    ],
    { iometer: "C:\\tools\\iometer.exe" },
  );
  assert.deepEqual(missing, ["Microsoft DiskSpd", "elbencho"]);
});

test("summarize populates duration, setupWrites, permissions, and unavailableEngines while keeping plain NTFS notes empty", () => {
  const p = shortFileReadProfile();
  const plain = summarize({
    profile: p,
    target: { kind: "file", drive: "D:", fs: "NTFS", freeBytes: 200e9 },
    unavailableEngines: ["Microsoft DiskSpd", "fio"],
    estimatedSecs: 6,
  });
  assert.equal(plain.duration, "~6 s");
  assert.match(plain.setupWrites, /268 MB temporary test file on D:/);
  assert.match(plain.permissions, /Standard user permissions/);
  assert.equal(plain.unavailableEngines, "Microsoft DiskSpd, fio");
  assert.deepEqual(plain.notes, []);

  const missingEngine = summarize({
    profile: p,
    target: { kind: "physical", disk_number: 2, model: "NVMe", serial: "S1" },
    selectedEngineName: "fio",
    selectedEngineAvailable: false,
    estimatedSecs: 6,
  });
  assert.match(missingEngine.permissions, /Administrator \/ root/);
  assert.ok(missingEngine.notes.some((n) => /unavailable/i.test(n)));
});

test("BenchSetupWizard and BenchRunner wire first-run quick start, focus restoration, alert announcements, and saved-result reopening", () => {
  const wizard = src("components/BenchSetupWizard.tsx");
  const runner = src("components/BenchRunner.tsx");
  const summary = src("components/PreRunSummary.tsx");

  assert.match(wizard, /First-run quick start: Short file-read check/);
  assert.match(wizard, /Use short file-read check/);
  assert.match(wizard, /Duration &amp; permissions/);
  assert.match(wizard, /Unavailable engines/);

  assert.match(summary, /\["Duration", summary\.duration\]/);
  assert.match(summary, /\["Setup writes", summary\.setupWrites\]/);
  assert.match(summary, /\["Permissions", summary\.permissions\]/);
  assert.match(summary, /\["Unavailable engines", summary\.unavailableEngines\]/);

  assert.match(runner, /reviewReturnFocusRef\.current\?\.focus\(\)/);
  assert.match(runner, /role="alert">\{deleteRunError\}/);
  assert.match(runner, /role="alert">The target or profile changed/);
  assert.match(runner, /setViewId\(r\.id\);\s*setSelTest\(0\);\s*setBenchSection\("results"\);\s*setRunsOpen\(false\);/);
});
