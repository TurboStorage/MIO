// Drive profile UI helpers (pure): validity labels, confirm text, start gate, chart points.
// Run: node --test scripts/checks/driveprofile.test.mjs (also run by frontend.test.mjs)
import "./tsResolve.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";

const DP = await import("../../src/driveProfile.ts");
await import("../../src/components/RunManifest.tsx").catch(() => null);

const plan = { fills: 2, bytes_per_fill: 1.8e12, byte_budget: 3.6e12, planned_bytes: 3.6e12, partial_fill: false, token: "tok-1", identity: { target: "G:\\", model: "E18", serial: "FIXTURE-DRIVE-01", firmware: "FW", disk: "PhysicalDrive1", size_bytes: 2e12 }, wear: { cap_bytes: 50e12, cap_source: "default", ledger_total_bytes: 4.6e12, planned_bytes: 3.6e12, ledger_path: "l.json", cap_note: "cap 50 TB is the stated default: the drive reports no endurance estimate (no groups)" }, est_secs_fast: 1200, est_secs_slow: 7200, thermal_stop_active: false, wear_note: "Writes 3600.0 GB in total.", lane_note: "" };

test("every validity flag has plain text and unknown flags are not hidden", () => {
  for (const f of ["single_pass_exploratory", "thermal_unavailable", "stopped_early", "write_bytes_mismatch", "qd_not_applied", "state_unknown", "state_declared", "partial_fill", "drain_timeout", "trim_failed", "trim_unsynced", "collector_interference"]) assert.ok(DP.flagText(f).length > 20, f);
  assert.match(DP.flagText("single_pass_exploratory"), /exploratory/);
  assert.equal(DP.flagText("some_new_flag"), "some new flag");
});

test("the confirm text states bytes, time, wear and the inactive heat stop", () => {
  const t = DP.confirmLines(plan).join("\n");
  assert.match(t, /3600\.0 GB in total \(2 passes of 1800\.0 GB\); the cap is 3600\.0 GB/);
  assert.match(t, /E18 \(serial FIXTURE-DRIVE-01, firmware FW\)/);
  assert.match(t, /4\.60 TB already written of a 50 TB cap \(stated default/);
  assert.match(t, /cap 50 TB is the stated default/);
  const ee = { ...plan, wear: { ...plan.wear, cap_source: "endurance_estimate", cap_bytes: 600e12, cap_note: "cap 600 TB: the drive's own endurance estimate" } };
  assert.match(DP.confirmLines(ee).join("\n"), /of a 600 TB cap \(the drive's own endurance estimate\)/);
  assert.doesNotMatch(DP.confirmLines(ee).join("\n"), /stated default/);
  assert.match(DP.capSourceText("ledger"), /wear ledger/);
  assert.match(DP.confirmLines({ ...plan, thermal_stop_active: true, stop_temp_c: 70, min_mbps: 5, low_secs: 60 }).join("\n"), /stops at 70 °C, on a Critical Warning, on new Media Errors.*or under 5 MB\/s for more than 60 s\./);
  assert.match(DP.confirmLines({ ...plan, min_mbps: 7.5, low_secs: 90 }).join("\n"), /on a Critical Warning.*or under 7\.5 MB\/s for more than 90 s\. The drive temperature cannot be read/, "no heat reading: the other stops are still listed");
  assert.doesNotMatch(DP.confirmLines(plan).join("\n"), /50 MB\/s|31 s/, "no fixed stop numbers");
  assert.match(DP.confirmLines({ ...plan, recovery_bursts: 4 }).join("\n"), /Writes up to 3600\.0 GB in total: 2 fill passes of 1800\.0 GB \(capped at 3600\.0 GB.*then 4 cache recovery rounds/);
  assert.match(t, /next start of the app or the next mapio-bench drive-profile run/);
  assert.match(t, /ReTrim, needs an elevated MapIO/);
  assert.match(t, /20 min to 2\.0 h/);
  assert.match(t, /cannot stop on heat/);
  assert.match(t, /deleted/);
});

test("start needs a plan and a confirmation for that very plan (its token)", () => {
  assert.equal(DP.canStart(null, "tok-1"), false);
  assert.equal(DP.canStart(plan, null), false);
  assert.equal(DP.canStart(plan, "tok-1"), true);
  assert.equal(DP.canStart(plan, "tok-0"), false, "a tick for another plan does not count");
  assert.equal(DP.canStart({ ...plan, token: null }, null), false, "a plan without a token cannot start");
  assert.equal(DP.canStart({ ...plan, token: "tok-2" }, "tok-1"), false, "the plan changed: the tick is gone");
});

test("the cleanup line tells what happened to the file and the trim", () => {
  const r = { cleanup: { deleted: true }, trim: { method: "retrim_volume", attempted: true, ok: true, detail: "" } };
  assert.match(DP.cleanupLine(r), /test file deleted; retrim volume done/);
  assert.match(DP.cleanupLine({ cleanup: { deleted: false } }), /NOT DELETED/);
  assert.match(DP.cleanupLine({ cleanup: { deleted: true }, trim: { method: "retrim_volume", attempted: true, ok: false, detail: "not elevated" } }), /failed \(not elevated\)/);
  assert.match(DP.cleanupLine({}), /not reported/);
});

test("chart points are GB written inside each fill", () => {
  const s = [1, 2, 3].map((i) => ({ t_s: i, fill: 1, bytes_cum: i * 1e9, mbps: 1000 })).concat([4, 5].map((i) => ({ t_s: i, fill: 2, bytes_cum: 3e9 + (i - 3) * 1e9, mbps: 500 })));
  assert.deepEqual(DP.fillPoints(s, 1).map((p) => p.x), [1, 2, 3]);
  assert.deepEqual(DP.fillPoints(s, 2).map((p) => p.x), [1, 2]);
  assert.deepEqual(DP.fillPoints(s, 3), []);
  const b = s.concat([
    { t_s: 6, fill: 0, burst: 1, idle: true, bytes_cum: 5e9, mbps: 0 },
    { t_s: 7, fill: 0, burst: 1, bytes_cum: 7e9, mbps: 2000 },
    { t_s: 8, fill: 0, burst: 2, bytes_cum: 8e9, mbps: 1000 },
  ]);
  assert.deepEqual(DP.burstPoints(b, 1).map((p) => p.x), [2], "burst 1 starts from the end of the fills, not 0");
  assert.deepEqual(DP.burstPoints(b, 2).map((p) => p.x), [1], "burst 2 starts from the end of burst 1");
});

test("export names mark an exploratory profile", () => {
  assert.match(DP.exportName("exploratory (single pass)", "json"), /^drive-profile-exploratory-\d{4}-\d{2}-\d{2}\.json$/);
  assert.match(DP.exportName("profile", "md"), /^drive-profile-\d{4}-\d{2}-\d{2}\.md$/);
});

test("drive state rows show a measured value, or the reason it is not measured", () => {
  const lines = DP.stateLines({
    fill_logical_pct: { value: 75.5, reason: null },
    drive_state: { value: null, reason: "declared by the user, not measured: trimmed_empty" },
    host_written_delta_bytes: { value: null, reason: "unavailable: no host-written counter readable on this platform or drive" },
  });
  assert.match(lines.find((l) => l.startsWith("Fill before")), /: 75\.5$/);
  assert.match(lines.find((l) => l.startsWith("Drive state before")), /not measured \(declared by the user/);
  assert.match(lines.find((l) => l.startsWith("Host writes")), /not measured \(unavailable/);
  assert.match(lines.find((l) => l.startsWith("Trim covered")), /not recorded$/, "a field the record lacks is named, not hidden");
  assert.equal(DP.stateLines(undefined).length, 0);
});

test("the confirm text states the overrun GB only when it is above 0, and says where it goes", () => {
  assert.doesNotMatch(DP.confirmLines(plan).join("\n"), /past the/, "no overrun, no line");
  assert.doesNotMatch(DP.confirmLines({ ...plan, overrun_bytes: 0 }).join("\n"), /past the/, "a zero overrun is no line");
  const raw = DP.confirmLines({ ...plan, raw: true, overrun_bytes: 500e9, fill_overrun_pct: 25 }).join("\n");
  assert.match(raw, /Writes 500\.0 GB past the drive's user capacity on the last fill, starting again at the beginning/);
  const file = DP.confirmLines({ ...plan, overrun_bytes: 500e9, fill_overrun_pct: 25 }).join("\n");
  assert.match(file, /Writes 500\.0 GB past the end of the test file on the last fill, starting again at its beginning/);
});

test("the confirm text says MapIO waits for a quiet drive after the secure erase only when a settle was planned", () => {
  assert.doesNotMatch(DP.confirmLines(plan).join("\n"), /shows no work/, "no settle, no line");
  assert.match(DP.confirmLines({ ...plan, settle_after_purge_s: 120 }).join("\n"), /After the erase MapIO waits until the drive shows no work for 120 s, 30 minutes at most, before the first fill starts/);
  assert.match(DP.confirmLines({ ...plan, settle_after_purge_s: 3600 }).join("\n"), /120 minutes at most/, "the limit grows with the quiet time");
});

test("a rest of 0 adds no line, and on a raw plan the overrun and rest lines come before the time estimate", () => {
  assert.doesNotMatch(DP.confirmLines({ ...plan, settle_after_purge_s: 0 }).join("\n"), /shows no work/, "a zero rest is no line");
  const lines = DP.confirmLines({ ...plan, raw: true, overrun_bytes: 500e9, fill_overrun_pct: 25, settle_after_purge_s: 120 });
  const over = lines.findIndex((l) => /past the drive's user capacity/.test(l));
  const rest = lines.findIndex((l) => /shows no work for 120 s/.test(l));
  const est = lines.findIndex((l) => l.startsWith("Estimated time"));
  assert.ok(over >= 0 && rest >= 0 && est >= 0, lines.join("\n"));
  assert.ok(over < est && rest < est, `overrun and rest come before the estimate:\n${lines.join("\n")}`);
});
