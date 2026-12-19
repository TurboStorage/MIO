// Device-free checks of meter staleness: the limits, which signals go stale when, aggregates, the Linux poll, the frame clock,
// and guards on the assumptions the limits rest on.
//   node --test scripts/checks/readings-stale.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const R = await import(new URL("../../src/readings.ts", import.meta.url).href);
const C = await import(new URL("../../src/diskClock.ts", import.meta.url).href);
const src = (rel) => readFileSync(new URL(rel, import.meta.url), "utf8").replace(/\r\n/g, "\n");

const sec = (o = {}) => ({ t: 0, r_iops: 100, w_iops: 100, r_bps: 1000, w_bps: 3000, qd_avg: 2, qd_peak: 4, r_avg: 100, w_avg: 300, busy: 50, ...o });
const disk = (o = {}) => ({ n: 0, now: sec(), hist: [sec(), sec()], busy: 50, health: { temp_c: 40, used_pct: 5, spare_pct: 95 }, ...o });
const ACTIVITY = ["busy", "throughput", "iops", "latency", "queue"];
const HEALTH = ["temp", "wear", "spare"];
const states = (input, signals) => signals.map((s) => input.readings[s].state);
const all = (arr, v) => arr.every((x) => x === v);

test("a reading past its limit is stale: its value is kept and its reason says how old", () => {
  const r = R.reading("busy", 40, { ageMs: 5000, staleAfterMs: 3000 });
  assert.equal(r.state, "stale");
  assert.equal(r.value, 40);
  assert.equal(r.reason, "Stale: 5 s old (expected within 3 s)");
  assert.match(R.readingText(r, "Busy time"), /\(stale\)$/);
});

test("the limit itself is not stale; one millisecond past it is", () => {
  assert.equal(R.reading("busy", 40, { ageMs: 3000, staleAfterMs: 3000 }).state, "ok");
  assert.equal(R.reading("busy", 40, { ageMs: 3001, staleAfterMs: 3000 }).state, "stale");
  assert.equal(R.reading("busy", 40, { ageMs: 99999 }).state, "ok", "no limit given: never stale");
});

test("an invalid or missing value is never relabelled stale", () => {
  assert.equal(R.reading("busy", NaN, { ageMs: 99999, staleAfterMs: 3000 }).state, "invalid");
  assert.equal(R.reading("busy", null, { ageMs: 99999, staleAfterMs: 3000 }).state, "unavailable");
  assert.equal(R.reading("busy", 250, { ageMs: 99999, staleAfterMs: 3000 }).state, "invalid");
});

test("limits: activity is three missed one-second frames; health is three of the 15 s refreshes; Linux is three 2 s polls", () => {
  assert.equal(R.STALE_ACTIVITY_MS, 3000);
  assert.equal(R.STALE_HEALTH_MS, 45000);
  assert.equal(R.STALE_LINUX_MS, 6000);
});

test("physical disk: activity goes stale at 4 s, health only at 46 s, and with no age nothing is ever stale", () => {
  const fresh = R.physicalInput(disk(), 2000);
  assert.ok(all(states(fresh, [...ACTIVITY, ...HEALTH]), "ok"));
  const mid = R.physicalInput(disk(), 4000);
  assert.ok(all(states(mid, ACTIVITY), "stale"), "activity stale");
  assert.ok(all(states(mid, HEALTH), "ok"), "health is refreshed only every 15 s: still fine at 4 s");
  const old = R.physicalInput(disk(), 46000);
  assert.ok(all(states(old, [...ACTIVITY, ...HEALTH]), "stale"));
  const replay = R.physicalInput(disk());
  assert.ok(all(states(replay, [...ACTIVITY, ...HEALTH]), "ok"), "no age (a replay): never stale");
});

test("stale readings keep their numbers, so the screen can show the last value marked as old", () => {
  const mid = R.physicalInput(disk(), 4000);
  assert.equal(mid.readings.throughput.value, 4000);
  assert.equal(mid.readings.iops.value, 200);
  assert.equal(mid.readings.latency.value, 200);
  assert.deepEqual(mid.split.throughput, [1000, 3000]);
});

test("a stale second with no I/O still has unavailable latency, not a stale zero", () => {
  const idle = R.physicalInput(disk({ now: sec({ r_iops: 0, w_iops: 0 }) }), 9000);
  assert.equal(idle.readings.latency.state, "unavailable");
  assert.equal(idle.readings.iops.state, "stale");
});

test("a drive with no health data stays unavailable however old the frame is", () => {
  const i = R.physicalInput(disk({ health: null }), 99999);
  assert.ok(all(states(i, HEALTH), "unavailable"));
});

test("aggregate of stale members is stale, computed from their values and never called unavailable", () => {
  const a = R.aggregate("iops", [R.reading("iops", 100, { ageMs: 9000, staleAfterMs: 3000 }), R.reading("iops", 300, { ageMs: 9000, staleAfterMs: 3000 })]);
  assert.equal(a.state, "stale");
  assert.equal(a.value, 400);
  assert.match(a.reason, /^Stale: 9 s old/);
  assert.equal(a.total, 2);
});

test("aggregate with a fresh member and a stale one uses the fresh one only, and says so", () => {
  const a = R.aggregate("iops", [R.reading("iops", 100), R.reading("iops", 50, { ageMs: 9000, staleAfterMs: 3000 })]);
  assert.equal(a.state, "ok");
  assert.equal(a.value, 100);
  assert.equal(a.reason, "1 of 2 members reporting");
});

test("aggregate: stale beats unavailable, but not an ok member", () => {
  const stale = R.reading("temp", 55, { ageMs: 9000, staleAfterMs: 3000 });
  const a = R.aggregate("temp", [stale, R.unavailable("temp")]);
  assert.equal(a.state, "stale");
  assert.equal(a.value, 55);
  assert.equal(R.aggregate("temp", [R.unavailable("temp"), R.unavailable("temp")]).state, "unavailable");
});

test("aggregate input: every disk of one frame shares its age, so the whole row goes stale together and the split follows", () => {
  const two = [disk(), disk({ n: 1 })];
  const mid = R.aggregateInput(two, 4000);
  assert.ok(all(states(mid, ACTIVITY), "stale"));
  assert.ok(all(states(mid, HEALTH), "ok"));
  assert.equal(mid.readings.iops.value, 400);
  assert.equal(mid.readings.throughput.value, 8000);
  assert.deepEqual(mid.split.throughput, [2000, 6000], "the split uses the same (stale) members as the total");
  const fresh = R.aggregateInput(two);
  assert.ok(all(states(fresh, [...ACTIVITY, ...HEALTH]), "ok"));
  assert.deepEqual(fresh.split.throughput, [2000, 6000]);
});

test("aggregate input never hands a disk's index to physicalInput as its age", () => {
  const code = src("../../src/readings.ts");
  assert.ok(!code.includes("disks.map(physicalInput)"), "disks.map(physicalInput) passes each index as ageMs");
  assert.ok(code.includes("disks.map((d) => physicalInput(d, ageMs))"));
});

test("linux: stale after three missed 2 s polls; a missing previous sample stays unavailable, a bad count stays invalid", () => {
  const rates = { reads: 10, writes: 5, readBytes: 4096, writeBytes: 2048 };
  assert.equal(R.linuxInput(rates, 3, 6000).readings.throughput.state, "ok");
  const old = R.linuxInput(rates, 3, 7000);
  assert.ok(all(states(old, ["throughput", "iops", "queue"]), "stale"));
  assert.equal(old.readings.throughput.value, 6144);
  assert.equal(R.linuxInput(rates, 3).readings.queue.state, "ok");
  assert.equal(R.linuxInput(null, 3, 99999).readings.throughput.state, "unavailable");
  assert.equal(R.linuxInput(null, NaN, 99999).readings.queue.state, "invalid");
});

test("virtual volume activity becomes stale when its tick feed stops", () => {
  const volume = { now: { r: 300, w: 100 }, hist: { r: [100, 500], w: [0, 100] } };
  assert.equal(R.volumeInput(volume, 2000).readings.throughput.state, "ok");
  const old = R.volumeInput(volume, 4000).readings.throughput;
  assert.equal(old.state, "stale");
  assert.equal(old.value, 400);
  assert.match(old.reason, /Stale: 4 s old/);
});

test("frame clock: unknown before the first frame, then milliseconds since it, never negative", () => {
  C.resetDiskFrameClock();
  assert.equal(C.msSinceDiskFrame(5000), null, "no frame yet: nothing is judged stale");
  C.markDiskFrame(1000);
  assert.equal(C.msSinceDiskFrame(1500), 500);
  assert.equal(C.msSinceDiskFrame(900), 0);
  C.markDiskFrame(2000);
  assert.equal(C.msSinceDiskFrame(2100), 100);
  C.resetDiskFrameClock();
  assert.equal(C.msSinceDiskFrame(2100), null);
});

// ---------------------------------------------------------------------------------------------------------------
// The limits rest on facts about other code. These read that code, so a change there fails here instead of silently
// making the meters cry stale (or never).
// ---------------------------------------------------------------------------------------------------------------

test("assumption: the backend sends a disks frame every second, busy or idle", () => {
  const lib = src("../../src-tauri/src/lib.rs");
  assert.ok(lib.includes("last_slow.elapsed() >= Duration::from_millis(1000)"), "the 1 s loop changed: revisit STALE_ACTIVITY_MS");
  assert.ok(lib.includes('app.emit("disks", d.frames())'), "the disks event changed: revisit the frame clock");
  assert.ok(R.STALE_ACTIVITY_MS >= 2 * 1000, "the limit must allow at least two missed frames");
});

test("assumption: drive health is refreshed every 15 s, so its limit is at least two refreshes", () => {
  const disk = src("../../src-tauri/src/disk.rs");
  assert.ok(disk.includes("last_health.elapsed() > Duration::from_secs(15)"), "the health refresh interval changed: revisit STALE_HEALTH_MS");
  assert.ok(R.STALE_HEALTH_MS >= 2 * 15000);
});

test("assumption: only live frames mark the clock (a replay is skipped before recordDisks)", () => {
  const app = src("../../src/App.tsx");
  const at = app.indexOf("api.onDisks((d) => {");
  assert.ok(at >= 0, "App.tsx no longer subscribes to disks this way");
  const body = app.slice(at, at + 600);
  const skip = body.indexOf("if (playRef.current != null) return;");
  const rec = body.indexOf("recordDisks(d);");
  assert.ok(skip >= 0 && rec > skip, "recordDisks must come after the replay check");
  const bench = src("../../src/bench.ts");
  assert.ok(bench.includes("export function recordDisks(frames: DiskFrame[]) {\n  markDiskFrame();"), "recordDisks no longer marks the frame clock first");
});

test("wiring: the Disks view judges age only while live and passes it to both views that use meters", () => {
  const v = src("../../src/components/DisksView.tsx") + src("../../src/components/disks/shared.tsx");
  assert.ok(v.includes("useDiskFrameAge(disks, replay == null)"));
  assert.ok(v.includes("physicalInput(d, ageMs)"));
  assert.ok(v.includes("aggregateInput(disks, ageMs)"));
  assert.match(v, /<DiskDetail key=\{d\.n\} d=\{d\}[^>]*ageMs=\{ageMs\}[^>]*\/>/);
  assert.ok(v.includes("ageMs={ageMs} />"), "AllDisksDetail receives the age");
  assert.ok(v.includes("useSeenAge(v.tickVersion, STALE_ACTIVITY_MS, v.tickAt)"), "virtual volume meters must use the feed's actual timestamp");
  assert.ok(v.includes("volumeInput(v, ageMs)"), "virtual meters must receive the tick age");
  assert.ok(v.includes("const vols = replay == null ? liveVols : []"), "live virtual activity must not appear in replay");
  assert.ok(v.includes("const d = replayVolumeSelected ? undefined :"), "a selected live-only virtual drive must not fall through to a physical disk");
  const hook = v.indexOf("useDiskFrameAge(disks, replay == null)");
  const early = v.indexOf("if (!disks.length && !vols.length)");
  assert.ok(hook > 0 && early > hook, "the hook must run before the early return (hook order)");
});

test("wiring: the Linux view passes the poll's age and the hook runs before its early returns", () => {
  const v = src("../../src/components/LinuxDiskView.tsx");
  assert.ok(v.includes("useSeenAge(rows, STALE_LINUX_MS)"));
  assert.ok(v.includes("linuxInput(chosen.rates, chosen.counter.in_flight, ageMs)"));
  assert.ok(v.indexOf("useSeenAge(rows, STALE_LINUX_MS)") < v.indexOf("if (error) return"));
});

test("meter: a stale value is never drawn as an alarm, and its reason is shown", () => {
  const m = src("../../src/components/DriveMeters.tsx");
  assert.ok(m.includes('const hot = reading.state === "ok" &&'));
  assert.ok(m.includes("const note = reading.reason;"));
  assert.ok(m.includes('sg === "latency" ? "Worst drive latency"'));
  assert.ok(m.includes('sg === "queue" ? "Combined queue depth"'));
});
