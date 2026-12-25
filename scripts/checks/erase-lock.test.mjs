// The one ERASE confirmation (type ERASE, slide to the end, then the action) for every whole-drive write:
// purge preflight (ProbeView), raw benchmark writes (BenchRunner), drive profile fill (DriveProfilePanel) and the
// sector-size change (SectorSizePanel). Pure rule checks plus a source check that each consumer uses the shared lock
// and gates its action on it. The backend keeps its own identity and serial guards.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync, readdirSync, statSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { chosenErase, experimentalNote, KEEP_POWERED } from "../../src/eraseChoice.ts";
import { isDriveWork } from "../../src/benchState.ts";
import { PURGE_CONFIRM_WORD, PURGE_SLIDER_MAX, confirmEnabled, confirmToken, initialPurgeConfirm, slidePurgeConfirm, typePurgeWord } from "../../src/purgeConfirm.ts";

const src = (rel) => readFileSync(fileURLToPath(new URL(`../../${rel}`, import.meta.url)), "utf8");

test("the word is ERASE and the slider runs to 100", () => {
  assert.equal(PURGE_CONFIRM_WORD, "ERASE");
  assert.equal(PURGE_SLIDER_MAX, 100);
});

test("the token is ERASE only when the word is typed and the slide is at its end", () => {
  assert.equal(confirmToken(initialPurgeConfirm), null);
  const typed = typePurgeWord(initialPurgeConfirm, "ERASE");
  assert.equal(confirmToken(typed), null, "the word alone does not confirm");
  assert.equal(confirmToken(slidePurgeConfirm(initialPurgeConfirm, 100)), null, "the slide alone does not confirm");
  assert.equal(confirmToken(slidePurgeConfirm(typed, 100)), "ERASE");
  assert.equal(confirmToken(slidePurgeConfirm(typed, 99)), null, "one step short is not the end");
});

test("the word is exact: case, spaces and other text never confirm, even with the slide at its end", () => {
  for (const text of ["erase", "Erase", "ERASE ", " ERASE", "", "S4X1NX01"]) {
    const s = slidePurgeConfirm(typePurgeWord(initialPurgeConfirm, text), 100);
    assert.equal(confirmToken(s), null, `${JSON.stringify(text)} must not confirm`);
    assert.equal(confirmEnabled(s), false);
  }
});

test("changing the text sends the slide back to its start; the same text keeps it", () => {
  const done = slidePurgeConfirm(typePurgeWord(initialPurgeConfirm, "ERASE"), 100);
  assert.equal(confirmToken(typePurgeWord(done, "ERASEx")), null, "a changed text resets the slide");
  assert.equal(typePurgeWord(done, "ERASE"), done, "the same text keeps the slide");
});

test("the slider values are clamped and rounded", () => {
  assert.equal(slidePurgeConfirm(initialPurgeConfirm, 250).slid, 100);
  assert.equal(slidePurgeConfirm(initialPurgeConfirm, -4).slid, 0);
  assert.equal(slidePurgeConfirm(initialPurgeConfirm, Number.NaN).slid, 0);
  assert.equal(slidePurgeConfirm(initialPurgeConfirm, 99.6).slid, 100);
});

// ---- each panel's gating, read from its source ----

test("the shared component renders the two steps, a keyboard slider with aria values, and a status line", () => {
  const lock = src("src/components/EraseConfirmLock.tsx");
  assert.match(lock, /role="group"/);
  assert.match(lock, /type="range"/);
  assert.match(lock, /aria-valuenow=\{value\.slid\}/);
  assert.match(lock, /disabled=\{disabled \|\| !typed\}/, "the slider stays locked until the word is typed");
  assert.match(lock, /aria-live="polite"/);
  assert.match(lock, /PURGE_CONFIRM_WORD/);
});

test("BenchRunner (raw benchmark writes): the lock is shown, and Start needs it complete", () => {
  const r = src("src/components/BenchRunner.tsx");
  assert.match(r, /import EraseConfirmLock from "\.\/EraseConfirmLock";/);
  assert.match(r, /const rawSerialOk = !rawWrites \|\| confirmEnabled\(rawConfirm\);/);
  assert.match(r, /rawLock=\{rawLock\}/, "the lock is handed to the launch bar, right above Start");
  const wiz = src("src/components/BenchSetupWizard.tsx");
  assert.match(wiz, /\{!running && rawLock\}/);
  assert.doesNotMatch(wiz, /Expected serial number/, "no typed serial field is left in the raw target row");
  assert.match(r, /if \(rawWrites\) cfg\.confirm_token = confirmToken\(rawConfirm\) \?\? undefined;/);
  assert.match(r, /<EraseConfirmLock id="bench-raw"/);
});

test("DriveProfileView Start is held by the raw ERASE lock too", () => {
  const v = src("src/components/DriveProfileView.tsx");
  const p = src("src/components/DriveProfilePanel.tsx");
  assert.match(v, /startReady = true/);
  assert.match(v, /disabled=\{!startReady \|\| !canStart\(plan, confirmedFor\)\}/);
  assert.match(p, /startReady=\{!rawOn \|\| \(confirmEnabled\(rawConfirm\) && !eraseMissing\)\}/);
});

test("DriveProfilePanel (drive profile fill): the token is sent only when the lock is complete, and the lock shows only for a raw run", () => {
  const p = src("src/components/DriveProfilePanel.tsx");
  assert.match(p, /const rawToken = confirmToken\(rawConfirm\);/);
  assert.match(p, /confirm_token: rawToken,/);
  assert.match(p, /\{rawOn && !running && !result && \(\s*<EraseConfirmLock/);
});

test("SectorSizePanel (sector-size change): Format now needs the lock complete and sends ERASE with the drive serial", () => {
  const s = src("src/components/SectorSizePanel.tsx");
  assert.match(s, /disabled=\{busy \|\| !confirmEnabled\(erase\)\}/);
  assert.match(s, /\.changeSectorSize\(d\.n, d\.serial, PURGE_CONFIRM_WORD, lbaf\)/);
  assert.match(s, /<EraseConfirmLock id="sector-size"/);
});

test("DrivePrepPanel (secure erase): the action needs the lock and an erase the drive offers", () => {
  const p = src("src/components/DrivePrepPanel.tsx");
  assert.match(p, /\(mode !== "erase" \|\| !!erase\)/);
  assert.match(p, /api\.secureErase\(diskNumber, effectiveSerial, choice, token\)/);
  assert.match(p, /const token = confirmToken\(confirm\);/);
});

test("a finished erase asks to keep the drive powered for five minutes, and says why", () => {
  assert.match(KEEP_POWERED, /at least five minutes: one drive worked on for 55 seconds after it had reported done/);
  assert.match(src("src/components/DrivePrepPanel.tsx"), /finished in \$\{fmtDuration\(done\.seconds\)\}\. \$\{KEEP_POWERED\}/);
  assert.match(src("src/components/SectorSizePanel.tsx"), /verified and online\. \{KEEP_POWERED\}/);
});

test("the erase that runs is one the drive offers, never the picked one when the drive does not offer it", () => {
  const offer = { model: "", serial: "", firmware: "", not_offered: [], options: [{ id: "sanitize_block", label: "a", command: "b" }, { id: "sanitize_crypto", label: "c", command: "d" }] };
  assert.equal(chosenErase(offer, "sanitize_crypto"), "sanitize_crypto");
  assert.equal(chosenErase(offer, "format"), "sanitize_block");
  assert.equal(chosenErase({ ...offer, options: [] }, "sanitize_block"), null);
  assert.equal(chosenErase(null, "sanitize_block"), null);
  const label = "Experimental: not yet proven on a real drive";
  const unproven = { ...offer, options: [{ ...offer.options[0], experimental: label }, offer.options[1]] };
  assert.equal(experimentalNote(unproven, "sanitize_block"), label);
  assert.equal(experimentalNote(unproven, "sanitize_crypto"), null, "each erase has its own label");
});

test("the erase is chosen with each confirmation: a new choice resets the lock, and the saved profile never holds it", () => {
  assert.match(src("src/components/BenchRunner.tsx"), /setPickedErase\(next\); setRawConfirm\(initialPurgeConfirm\)/);
  assert.match(src("src/components/DriveProfilePanel.tsx"), /\[rawDisk, rawIdent\?\.serial, pickedErase\]/);
  assert.doesNotMatch(src("src/benchProfile.ts"), /erase\?:/);
  assert.match(src("src-tauri/src/bench/spec.rs"), /#\[serde\(default, skip_serializing\)\]\s*pub erase: crate::purge::EraseChoice/);
});

test("an unproven erase is labelled on the choice, the confirmation and the report, and stays enabled", () => {
  assert.match(src("src-tauri/src/purge.rs"), /"Experimental: not yet proven on a real drive"/);
  assert.match(src("src/components/ErasePicker.tsx"), /\{experimental && <p className="erase-experimental">/);
  assert.doesNotMatch(src("src/components/EraseConfirmLock.tsx"), /xperimental/, "the confirmation sits under the choice, which carries the one label");
  for (const f of ["DrivePrepPanel", "DriveProfilePanel", "BenchRunner"]) assert.match(src(`src/components/${f}.tsx`), /<ErasePicker [\s\S]*<EraseConfirmLock[^>]*/);
  assert.match(src("src/components/DrivePrepPanel.tsx"), /status\?\.note && !\(mode === "erase" && experimentalNote\(erases\.offer, erase\)\) && <p className="erase-experimental">/);
  assert.match(src("src/ptsReport.ts"), /rep\.purge\.experimental/);
  assert.doesNotMatch(src("src/components/DrivePrepPanel.tsx"), /disabled=\{[^}]*xperimental/);
});

test("no screen calls an erase a format", () => {
  for (const f of ["src/components/ErasePicker.tsx", "src/components/SectorSizePanel.tsx", "src/components/ProbeView.tsx", "src/benchValidity.ts"])
    for (const line of src(f).split("\n").filter((l) => !/^\s*(\/\/|\/?\*)/.test(l)))
      assert.doesNotMatch(line.replace(/LBA format/g, ""), /\bFormat\b/, `${f}: ${line.trim().slice(0, 120)}`);
});

test("the live names of an erase and of a wait start the way the engine writes them", () => {
  assert.ok(isDriveWork("Sanitize (crypto): 40 s, the drive reports 60%") && isDriveWork("NVMe secure erase (user data) started"));
  assert.ok(isDriveWork("Waiting for the drive to go quiet after TRIM: no sign of work so far"));
  assert.ok(!isDriveWork("RND4K Q1T1"));
  assert.match(src("src-tauri/src/bench/idle_wait.rs"), /format!\("Waiting for the drive to go quiet after /);
  assert.match(src("src-tauri/src/purge/sanitize.rs"), /=> "Sanitize \(crypto\)"/);
});

test("ProbeView (purge preflight): Confirm needs the lock complete and uses the shared component", () => {
  const p = src("src/components/ProbeView.tsx");
  assert.match(p, /<EraseConfirmLock id="probe-purge"/);
  assert.match(p, /disabled=\{checking \|\| !confirmEnabled\(confirm\)\}/);
});

test("no typed-serial confirmation is left in the app or the backend", () => {
  const files = [];
  const walk = (dir) => {
    for (const name of readdirSync(dir)) {
      const p = join(dir, name);
      if (statSync(p).isDirectory()) walk(p);
      else if (/\.(ts|tsx|rs)$/.test(name)) files.push(p);
    }
  };
  walk(fileURLToPath(new URL("../../src/", import.meta.url)));
  walk(fileURLToPath(new URL("../../src-tauri/src/", import.meta.url)));
  const banned = /confirm_serial|confirmSerial|typed serial|serial typed|typing serial|Type serial/;
  const hits = files.filter((f) => banned.test(readFileSync(f, "utf8")));
  assert.deepEqual(hits, [], `old typed-serial confirmation still in: ${hits.join(", ")}`);
});

test("raw identity: bench and drive profile read the typed number's identity before a run, and the profile has no typed serial", () => {
  const bench = src("src/components/BenchRunner.tsx");
  const profile = src("src/components/DriveProfilePanel.tsx");
  const wiz = src("src/components/BenchSetupWizard.tsx");
  const hook = src("src/useRawIdentity.ts");
  assert.match(hook, /api\.benchRawIdentity\(diskNumber\)/);
  assert.match(hook, /RAW_IDENTITY_SETTLE_MS/);
  assert.match(bench, /useRawIdentity\(rawTarget\?\.disk_number\)/);
  assert.match(wiz, /rawIdentity\?: RawIdentity \| null/);
  assert.match(profile, /useRawIdentity\(rawOn \? diskNo : null\)/);
  assert.doesNotMatch(profile, /placeholder="disk serial"|setRawSerial|rawSerial/, "the drive profile has no typed serial field");
  assert.match(profile, /serial: rawIdent\?\.serial \?\? "", confirm_token: rawToken/);
  assert.match(profile, /const eraseMissing = rawOn && rawPurge && !erase;/, "no start before the drive's erases are read");
  assert.match(bench, /const eraseOk = \(!rawWrites \|\| !!\(rawTarget\?\.serial \|\| rawIdent\?\.serial\)\) && \(!erasesFirst \|\| \(!!erase && !!rawIdent\)\);/);
});

test("Unix telemetry path: the serial comes from the same live-serial rule as the gates, never the empty configured one", () => {
  const runner = src("src-tauri/src/bench/runner.rs");
  assert.match(runner, /let live = sys::physical_info\(\*disk_number\)\.map\(\|i\| i\.serial\)\.unwrap_or_default\(\);/);
  assert.match(runner, /sys::physical_dev_path\(\*disk_number, &telemetry_device_serial\(serial, &live\)\)/);
});
