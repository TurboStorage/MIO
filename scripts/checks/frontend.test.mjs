// Device-free checks of the pure frontend helpers (throttle, ring buffer, health strip, settings fields, drive
// picking, compare chip), run on the real src/*.ts files with Node's type stripping (no vitest):
//   npm run check      or      node --test scripts/checks/frontend.test.mjs
import "./tsResolve.mjs"; // the sources import each other without file extensions
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const load = (f) => import(new URL(`../../src/${f}`, import.meta.url).href);
const { makeThrottle, throttleLatest } = await load("throttle.ts");
const { KeyedRing, framesAfter } = await load("ringStore.ts");
const H = await load("health.ts");
const { describeDiffs, compareFailed } = await load("runDiff.ts");
const S = await load("settingsDraft.ts");
const D = await load("drivePick.ts");
const F = await load("format.ts");
const C = await load("capabilities.ts");
const LD = await load("linuxDiskRates.ts");
const LH = await load("linuxMemoryHistory.ts");
const LG = await load("linuxGpuHistory.ts");
const LDH = await load("linuxDiskHistory.ts");
const BP = await load("benchProfile.ts");
const { lttbIndices, thinnedRuns } = await load("lttb.ts");
const RX = await load("runExport.ts");
const RP = await load("resultProvenance.ts");
const PA = await load("paths.ts");
const TV = await load("benchValidity.ts");
const RW = await load("benchmarks/reviewer-workflows.ts");
const RWP = await load("benchmarks/reviewer-profiles.ts");
const DB = await load("benchmarks/prosumer/database-patterns.ts");

test("a burst row below its floor is partial and unranked, and a run with one says so", () => {
  assert.equal(TV.verdict(["floor_not_reached"]), "partial");
  assert.equal(TV.rankable(TV.verdict(["floor_not_reached"])), false);
  assert.ok(TV.flagLines(["floor_not_reached"])[0].includes("run is marked partial"));
  assert.equal(TV.runPartialNote({}), "");
  assert.equal(TV.runPartialNote({ partial_rows: [] }), "");
  const one = TV.runPartialNote({ partial_rows: ["RND 4KiB Q32 T1 write"] });
  assert.ok(one.startsWith("Partial run: 1 test (RND 4KiB Q32 T1 write)"), one);
  assert.ok(TV.runPartialNote({ partial_rows: ["a", "b", "c", "d", "e"] }).includes("and 2 more"));
});

test("reviewer workflows name every stage's method and expose editable MapIO profiles", () => {
  assert.deepEqual(RW.REVIEWER_WORKFLOWS.map((workflow) => workflow.id), [
    "toms-enterprise-express",
    "toms-enterprise-full",
    "toms-consumer",
    "pcper-paced-qos",
  ]);
  for (const workflow of RW.REVIEWER_WORKFLOWS) {
    assert.ok(workflow.source.startsWith("https://"));
    assert.ok(workflow.stages.length > 0);
    for (const stage of workflow.stages) {
      assert.ok(["run", "import", "prepared"].includes(stage.action));
      assert.ok(stage.name && stage.description);
      assert.equal(stage.action === "run", stage.profile != null, `${workflow.id}/${stage.id}`);
    }
    assert.equal(new Set(workflow.stages.map((stage) => stage.id)).size, workflow.stages.length, `${workflow.id} stage IDs must be unique`);
  }
  assert.equal(RW.reviewerWorkflow("toms-enterprise-full"), RW.REVIEWER_WORKFLOWS[1]);
  assert.equal(RW.reviewerWorkflow("missing"), undefined);
});

test("Linux memory charts preserve unavailable readings as gaps and keep only one minute", () => {
  const frame = (available, pageIn, swapTotal = 100, swapFree = 40) => ({
    memory: { total: 1000, available, free: 300, cached: 200, dirty: 0, writeback: 0, swap_total: swapTotal, swap_free: swapFree },
    vmstat: { page_in_kib_per_second: pageIn, page_out_kib_per_second: 2, faults_per_second: 3, major_faults_per_second: 1 },
  });
  const one = LH.appendLinuxMemorySample([], frame(500, 0));
  const two = LH.appendLinuxMemorySample(one, frame(null, null, null, 20));
  assert.deepEqual(LH.linuxMemorySeries(two, "available").slice(0, 1), [500]);
  assert.ok(Number.isNaN(LH.linuxMemorySeries(two, "available")[1]));
  assert.ok(Number.isNaN(LH.linuxMemorySeries(two, "pageInKiBPerSecond")[1]));
  assert.equal(two[1].swapUsed, null);
  const bounded = Array.from({ length: 70 }, (_, i) => frame(i, i)).reduce((history, current) => LH.appendLinuxMemorySample(history, current), []);
  assert.equal(bounded.length, LH.LINUX_MEMORY_HISTORY_LIMIT);
  assert.equal(LH.linuxMemorySeries(bounded, "available")[0], 10);
});

test("Linux GPU activity charts use real counter deltas and leave resets or new clients blank", () => {
  const frame = (engine, pid = 7) => ({ clients: [{ pid, device: "card0", client: { driver: "i915", pci_device: null, client_id: pid, engines_ns: { render: engine }, capacities: {}, memory_bytes: {} } }], inaccessible_processes: 0, inaccessible_descriptors: 0, unidentifiable_clients: 0 });
  const before = frame(1_000_000_000);
  const sample = LG.linuxGpuActivitySample(before, frame(3_000_000_000), 2);
  const key = Object.keys(sample)[0];
  assert.equal(sample[key], 1);
  const newClient = LG.linuxGpuActivitySample(before, frame(3_000_000_000, 8), 2);
  assert.ok(Number.isNaN(newClient[key]));
  const reset = LG.linuxGpuActivitySample(frame(4_000_000_000), frame(1), 2);
  assert.ok(Number.isNaN(reset[key]));
});

test("Linux disk history keeps missing rate samples as gaps and is bounded", () => {
  const samples = Array.from({ length: 70 }, (_, i) => ({ readBytes: i === 69 ? null : i, writeBytes: i, readIops: null, writeIops: i / 2, inFlight: i }));
  const history = samples.reduce((rows, sample) => LDH.appendLinuxDiskSample(rows, sample), []);
  assert.equal(history.length, LDH.LINUX_DISK_HISTORY_LIMIT);
  assert.equal(LDH.linuxDiskSeries(history, "writeBytes")[0], 10);
  assert.ok(Number.isNaN(LDH.linuxDiskSeries(history, "readBytes").at(-1)));
  assert.ok(Number.isNaN(LDH.linuxDiskSeries(history, "readIops").at(-1)));
});

test("reviewer publication stages use the promised workload matrices and durations", () => {
  const full = RW.reviewerWorkflow("toms-enterprise-full");
  const consumer = RW.reviewerWorkflow("toms-consumer");
  assert.deepEqual(full.stages.map((stage) => stage.id), [
    "erase-precondition", "steady-state", "four-corners", "mixed-sweep", "block-size-sweep", "block-size-sweep-total-qd32", "tail-latency",
    "random-recheck", "sequential-precondition", "sequential-sweep", "sustained-random-write", "write-read-recovery", "idle-recovery-0s", "idle-recovery-5s", "idle-recovery-15s", "idle-recovery-60s", "idle-recovery-300s", "database-patterns",
    "checkpoint", "review-checkpoint-pilot", "review-checkpoint-8b", "review-checkpoint-70b", "checkpoint-baseline-read", "checkpoint-concurrent-write", "checkpoint-post-write-recovery",
  ]);
  const checkpointPilot = full.stages.find((stage) => stage.id === "review-checkpoint-pilot");
  assert.equal(checkpointPilot.profile.size_mb, 4096);
  assert.deepEqual(checkpointPilot.profile.rows.map((row) => [row.bs, row.threads, row.qd, row.read, row.stopVal]), [
    [1048576, 8, 1, 0, 4096], [1048576, 8, 1, 100, 4096],
  ]);
  assert.match(checkpointPilot.description, /scales down its 105 GiB dataset/);
  for (const [stageId, totalMiB, workers] of [["review-checkpoint-8b", 105 * 1024, 8], ["review-checkpoint-70b", 912 * 1024, 64]]) {
    const stage = full.stages.find((item) => item.id === stageId);
    assert.equal(stage.profile.size_mb, totalMiB);
    assert.deepEqual(stage.profile.rows.map((row) => [row.bs, row.threads, row.qd, row.read, row.stopVal, row.split_bytes]), [
      [1048576, workers, 1, 0, totalMiB, true], [1048576, workers, stageId === "review-checkpoint-70b" ? 8 : 1, 100, totalMiB, true],
    ]);
    assert.match(stage.description, /twice the file size in free space/);
    assert.match(stage.profile.caveats.join(" "), stageId === "review-checkpoint-8b" ? /restore depth is not stated/ : /512 1 MB reads in flight/);
  }
  assert.ok(RW.reviewerRuntimeEstimateSecs([
    full.stages.find((stage) => stage.id === "review-checkpoint-70b").profile,
  ]) > 60 * 60, "the 912 GiB stage preview must not claim the one-second row setting as its runtime");
  const corner = full.stages.find((stage) => stage.id === "four-corners").profile;
  assert.equal(corner.rows.length, 6, "four-corner suite includes the second sequential transfer size");
  assert.deepEqual(corner.rows.map((row) => [row.bs, row.read, row.seq]), [
    [4096, 100, false], [4096, 0, false], [131072, 100, true], [131072, 0, true], [1048576, 100, true], [1048576, 0, true],
  ]);
  const steady = full.stages.find((stage) => stage.id === "steady-state").profile.rows[0];
  assert.deepEqual([steady.qd, steady.threads, steady.stop, steady.stopVal, steady.cap], [256, 1, "steady", 360, 10800]);
  assert.equal(full.stages.find((stage) => stage.id === "mixed-sweep").profile.rows.length, 156);
  assert.equal(full.stages.find((stage) => stage.id === "block-size-sweep").profile.rows.length, 25, "512 B to 1M, each read and write, plus the 512 B total QD256 read");
  assert.equal(full.stages.find((stage) => stage.id === "block-size-sweep-total-qd32").profile.rows.every((row) => row.qd === 32 && row.threads === 1), true);
  for (const id of ["block-size-sweep", "block-size-sweep-total-qd32"]) {
    const stage = full.stages.find((s) => s.id === id);
    assert.equal(stage.sourceOnlyNotes, undefined, `${id}: Tom's 512 B to 2 KiB rows run (or are skipped by the engine with a reason), not left source-only`);
    assert.deepEqual(stage.profile.rows.slice(0, 6).map((r) => r.bs), [512, 512, 1024, 1024, 2048, 2048]);
    assert.equal(BP.toConfig(stage.profile, "G:", id).skip_sub_sector_rows, true, `${id} sends the skip switch`);
  }
  assert.equal(full.stages.find((stage) => stage.id === "tail-latency").profile.rows[0].secs, 120);
  assert.equal(full.stages.find((stage) => stage.id === "sequential-sweep").profile.rows.length, 52);
  assert.equal(full.stages.find((stage) => stage.id === "sustained-random-write").profile.rows[0].secs, 3600);
  const writeReadRecovery = full.stages.find((stage) => stage.id === "write-read-recovery").profile;
  assert.equal(writeReadRecovery.rows[0].ramp, 30);
  assert.equal(writeReadRecovery.rows[0].secs, 120);
  assert.equal(writeReadRecovery.rows[1].secs, 240);
  const enterpriseRecovery = full.stages.filter((stage) => stage.id.startsWith("idle-recovery-"));
  assert.equal(enterpriseRecovery.length, 5);
  for (const stage of enterpriseRecovery) {
    const gap = Number(stage.id.match(/(\d+)s$/)[1]);
    assert.equal(stage.profile.rows[0].pre, true, "each recovery interval is independently reconditioned");
    assert.equal(stage.profile.rows[1].delay_s, gap, "the configured idle gap is from the last independent conditioning pass");
  }
  assert.equal(full.stages.find((stage) => stage.id === "random-recheck").profile.rows[0].delay_s, 3600);
  assert.equal(consumer.stages.find((stage) => stage.id === "consumer-transfer").profile.rows.length, 10);
  const consumerRecovery = consumer.stages.filter((stage) => stage.id.startsWith("consumer-write-recovery-"));
  assert.equal(consumerRecovery.length, 5);
  for (const stage of consumerRecovery) {
    const gap = Number(stage.id.match(/(\d+)s$/)[1]);
    assert.equal(stage.profile.rows[0].secs, 900);
    assert.equal(stage.profile.rows[1].read, 100, "recovery is measured with reads after the sequential write");
    assert.equal(stage.profile.rows[1].delay_s, gap);
  }
  assert.equal(consumer.stages.filter((stage) => stage.id === "consumer-cdm-native" || stage.id === "consumer-cdm").length, 2);
  assert.deepEqual(RWP.REVIEWER_PROFILE_DEFAULTS.strictSteadyState, {
    qd: 256, threads: 1, roundSeconds: 360, requiredRounds: 5, maxRangePct: 2, maxTrendPct: 1, cutoffSeconds: 10800,
  });
});

test("database log workload is sequential 4K QD1 with a sync after every write", () => {
  const log = DB.benchmark.rows[0];
  assert.deepEqual([log.seq, log.bs, log.qd, log.threads, log.read, log.flush], [true, 4096, 1, 1, 0, true]);
});

test("reviewer workflow write rows have finite engine-enforced cumulative budgets", () => {
  for (const workflow of RW.REVIEWER_WORKFLOWS) {
    const profiles = workflow.stages.filter((stage) => stage.action === "run").map((stage) => stage.profile);
    for (const profile of profiles) {
      for (const row of profile.rows) {
        if (row.read >= 100 || row.stop === "bytes" || row.rate_iops != null) continue;
        assert.equal(row.rate_mbps, RWP.REVIEWER_WRITE_RATE_CAP_MBPS, `${workflow.id}/${profile.name}/${row.name}`);
      }
    }
    const budget = RW.reviewerWriteBudgetBytes(profiles);
    assert.ok(Number.isFinite(budget) && budget > 0, `${workflow.id} must expose a finite cumulative budget`);
  }
  const steady = RW.reviewerWorkflow("toms-enterprise-full").stages.find((stage) => stage.id === "steady-state").profile.rows[0];
  assert.equal(steady.rate_mbps, RWP.REVIEWER_WRITE_RATE_CAP_MBPS);
  assert.ok(RW.reviewerWriteBudgetBytes([{ name: "unknown", size_mb: 1, secs: 1, repeat: 1, gap_ms: 0, unbuffered: true, write_through: true, pattern: "random", rows: [{ id: "w", name: "write", seq: false, bs: 4096, read: 0, qd: 1, threads: 1, stop: "time" }] }]) === null);
  assert.equal(RW.reviewerWriteBudgetBytes([]), null, "an unexpanded Paced QoS matrix is not a zero-write plan");
});

test("Linux without a collector exposes only supported limited views", () => {
  assert.equal(C.isLimitedLinux("linux_collector_unavailable", true), true);
  assert.equal(C.isLimitedLinux("linux_collector_unavailable", false), false);
  assert.equal(C.isLimitedLinux("needs_admin", true), false);
  for (const view of ["files", "memory", "gpu", "disks", "tuning", "bench", "analysis"]) assert.equal(C.limitedViewAvailable(view), true);
  for (const view of ["visualizer", "feed", "flow"]) assert.equal(C.limitedViewAvailable(view), false);
  const overlay = readFileSync(new URL("../../src/components/Overlays.tsx", import.meta.url), "utf8");
  assert.ok(overlay.includes("sign out of the entire Linux desktop session and back in"));
});

test("fixture mode does not present as a capture startup failure", () => {
  assert.equal(H.shouldShowCaptureStartupAlert({ capturing: false, error: "fixture_mode" }, false), false);
  assert.equal(H.shouldShowCaptureStartupAlert({ capturing: false, error: "needs_admin" }, false), true);
  assert.equal(H.shouldShowCaptureStartupAlert({ capturing: true, error: "needs_admin" }, false), false);
  assert.equal(H.shouldShowCaptureStartupAlert({ capturing: false, error: "linux_collector_unavailable" }, true), false);
  assert.equal(H.captureItem(null, { capturing: false }, 0, "fixture_mode").value, "fixture mode");
});

test("ReplayView clears its previous snapshot when a playhead request fails", () => {
  const replay = readFileSync(new URL("../../src/components/ReplayView.tsx", import.meta.url), "utf8");
  assert.match(replay, /\.catch\(\(e\) => \{\s*if \(!cancelled\) \{\s*setSnap\(null\);\s*setSnapError\(String\(e\)\);\s*setSnapLoading\(false\);\s*\}\s*\}\)/);
  assert.match(replay, /setSnapError\(String\(e\)\)/);
  assert.match(replay, /snapError && <div[^>]*>Could not load activity at playhead: \{snapError\}<\/div>/);
});

test("Linux disk rates reject resets, identity changes and unsafe counters", () => {
  const a = { major: 8, minor: 1, name: "sda1", reads: 10, writes: 20, read_sectors: 30, write_sectors: 40 };
  const b = { ...a, reads: 14, writes: 22, read_sectors: 38, write_sectors: 44 };
  assert.deepEqual(LD.linuxDiskRates(a, b, 2), { reads: 2, writes: 1, readBytes: 2048, writeBytes: 1024 });
  assert.equal(LD.linuxDiskRates(b, a, 2), null);
  assert.equal(LD.linuxDiskRates(a, { ...b, minor: 2 }, 2), null);
  assert.equal(LD.linuxDiskRates(a, { ...b, reads: Number.MAX_SAFE_INTEGER + 1 }, 2), null);
  assert.equal(LD.linuxDiskRates(a, b, 0), null);
});

test("Linux drive view hides loop devices by default and can show them", () => {
  assert.equal(typeof LD.visibleLinuxDisks, "function");
  const devices = [{ major: 7, name: "loop0" }, { major: 259, name: "nvme0n1" }, { major: 253, name: "dm-0" }];
  assert.deepEqual(LD.visibleLinuxDisks(devices, false).map((d) => d.name), ["nvme0n1", "dm-0"]);
  assert.deepEqual(LD.visibleLinuxDisks(devices, true), devices);
});

test("benchmark profiles choose an explicit median or peak headline", () => {
  const cdm = BP.BUILTIN.find((profile) => profile.name === "Standard SSD Suite (read/write)");
  const quick = BP.BUILTIN.find((profile) => profile.name === "Quick check");
  assert.equal(BP.toConfig(cdm, "/dev/shm", "cdm").headline_policy, "median");
  assert.equal(BP.toConfig(quick, "/dev/shm", "quick").headline_policy, "median");
  assert.equal(BP.toConfig({ ...quick, headline_policy: "peak" }, "/dev/shm", "custom").headline_policy, "peak");
});

test("the 7, 8 and 9 nines need 10 / (1 - q) I/Os, the same integers as stats.rs PCT_NEEDS", () => {
  assert.deepEqual(
    TV.DEEP_TAILS.map((t) => [t.name, t.q, t.field]),
    [
      ["p99.99999", 0.9999999, "p9999999_us"],
      ["p99.999999", 0.99999999, "p99999999_us"],
      ["p99.9999999", 0.999999999, "p999999999_us"],
    ],
  );
  assert.equal(TV.tailNeed(0.9999999), 1e8);
  assert.equal(TV.tailNeed(0.99999999), 1e9);
  assert.equal(TV.tailNeed(0.999999999), 1e10);
  assert.equal(TV.tailNeed(0.999999), 1e7, "the existing 6-nines rule is unchanged");
  assert.equal(TV.tailValid(99_999_999, 0.9999999), false);
  assert.equal(TV.tailValid(100_000_000, 0.9999999), true);
  assert.equal(TV.tailValid(999_999_999, 0.99999999), false);
  assert.equal(TV.tailValid(1_000_000_000, 0.99999999), true);
  assert.equal(TV.tailValid(9_999_999_999, 0.999999999), false);
  assert.equal(TV.tailValid(10_000_000_000, 0.999999999), true);
});

test("the results table and CSV export carry the 7, 8 and 9 nines next to p99.9999", () => {
  const src = readFileSync(new URL("../../src/components/BenchRunner.tsx", import.meta.url), "utf8");
  for (const field of ["p9999999_us", "p99999999_us", "p999999999_us"]) {
    assert.equal(src.split(field).length - 1 >= 3, true, `${field} shown in the table, the CSV header and the CSV cells`);
  }
  assert.match(src, /<th>p99\.9999999<\/th>/, "table header");
  assert.match(src, /"p99999_us", "p999999_us", "p9999999_us", "p99999999_us", "p999999999_us"/, "CSV header order");
});

test("a row refused for a latency target can be cleared in the editor, and then is sent without it", () => {
  const row = BP.row({ seq: false, bs: 4096, read: 100, qd: 1, threads: 1, latency_target_us: 500 });
  assert.equal(BP.latencyTargetRefusal(row), "latency target 500 us", "the refusal is visible on the row, with its value");
  const cleared = BP.clearLatencyTarget(row);
  assert.equal("latency_target_us" in cleared, false, "the key is gone, not set to undefined in a saved profile");
  assert.equal(JSON.stringify(cleared).includes("latency_target_us"), false);
  assert.equal(BP.latencyTargetRefusal(cleared), null);
  assert.equal(cleared.bs, row.bs, "the other fields are kept");
  assert.equal(BP.toTest(cleared).latency_target_us, undefined, "a cleared row is not sent with a latency target");
  assert.equal(BP.clearLatencyTarget(BP.row({ seq: false, bs: 4096, read: 100, qd: 1, threads: 1 })).latency_target_us, undefined);
});

test("path labels handle Linux absolute paths without changing Windows paths", () => {
  assert.equal(F.baseName("/home/user/data.bin"), "data.bin");
  assert.equal(F.parentPath("/home/user/data.bin"), "/home/user");
  assert.equal(F.parentPath("/data.bin"), "/");
  assert.equal(F.baseName("C:\\Users\\user\\data.bin"), "data.bin");
  assert.equal(F.parentPath("C:\\Users\\user\\data.bin"), "C:\\Users\\user");
  assert.equal(typeof F.isAbsolutePath, "function");
  assert.equal(F.isAbsolutePath("/home/user"), true);
  assert.equal(F.isAbsolutePath("C:\\Users\\user"), true);
  assert.equal(F.isAbsolutePath("C:"), true);
  assert.equal(F.isAbsolutePath("\\\\server\\share"), true);
  assert.equal(F.isAbsolutePath("C:relative"), false);
  assert.equal(F.isAbsolutePath("relative/path"), false);
});

test("drive selection accepts Linux mount points with case-sensitive boundaries", () => {
  const drives = [{ d: "/" }, { d: "/mnt/Data" }];
  assert.equal(D.validDrive("/mnt/Data/", drives), "/mnt/Data");
  assert.equal(D.validDrive("/mnt/data", drives), "ALL");
  assert.equal(D.onDrive("/mnt/Data/file", "/mnt/Data"), true);
  assert.equal(D.onDrive("/mnt/Database/file", "/mnt/Data"), false);
  assert.equal(D.onDrive("/mnt/data/file", "/mnt/Data"), false);
  assert.equal(D.onDrive("/home/a", "/"), true);
  assert.equal(D.captureRefusal("/mnt/Data", [{ letters: ["/mnt/Data"] }]), null);
  assert.equal(D.onDrive("C:\\Users\\file", "c:"), true);
  assert.equal(D.onDrive("C:relative", "C:"), false);
});

test("active file paths preserve Linux roots and Windows drive boundaries", () => {
  assert.equal(typeof D.activePathParts, "function");
  assert.deepEqual(D.activePathParts("/home/user/file", "/"), ["home", "user", "file"]);
  assert.deepEqual(D.activePathParts("/mnt/Data/file", "/mnt/Data"), ["file"]);
  assert.deepEqual(D.activePathParts("/mnt/Database/file", "/mnt/Data"), []);
  assert.deepEqual(D.activePathParts("/mnt/data/file", "/mnt/Data"), []);
  assert.deepEqual(D.activePathParts("C:\\Users\\File", "c:\\users"), ["File"]);
  assert.deepEqual(D.activePathParts("C:\\Users2\\File", "C:\\Users"), []);
  assert.equal(D.joinActivePath("/", "home"), "/home");
  assert.equal(D.joinActivePath("C:", "Users"), "C:\\Users");
});

test("path navigation keeps Linux case and mount boundaries", () => {
  assert.equal(typeof D.pathContains, "function");
  assert.equal(D.pathContains("/mnt/Data", "/mnt/Data/a"), true);
  assert.equal(D.pathContains("/mnt/Data", "/mnt/data/a"), false);
  assert.equal(D.pathContains("/mnt/Data", "/mnt/Database"), false);
  assert.equal(D.pathContains("/", "/home"), true);
  assert.equal(D.pathContains("C:\\Users", "c:\\users\\a"), true);
  assert.deepEqual(D.pathCrumbs("/home/user"), [
    { label: "/", path: "/" }, { label: "home", path: "/home" }, { label: "user", path: "/home/user" },
  ]);
  assert.deepEqual(D.pathCrumbs("C:\\Users"), [
    { label: "C:", path: "C:" }, { label: "Users", path: "C:\\Users" },
  ]);
  assert.equal(D.containingDrive("/mnt/Data/f", [{ d: "/" }, { d: "/mnt/Data" }]), "/mnt/Data");
  assert.equal(D.containingDrive("/mnt/data/f", [{ d: "/" }, { d: "/mnt/Data" }]), "/");
});

test("throttle: at most once per 500 ms, first call passes", () => {
  const g = makeThrottle(500);
  const passed = [0, 30, 60, 499, 500, 530, 999, 1000, 1700].filter((t) => g(t));
  assert.deepEqual(passed, [0, 500, 1000, 1700]);
  const g2 = makeThrottle(500);
  let n = 0;
  for (let t = 0; t < 10000; t += 33) if (g2(t)) n++;
  assert.ok(n <= 20, `${n} reports in 10 s`);
});

/** A fake clock with timers, for the trailing throttle. */
function fakeClock() {
  let now = 0;
  let timers = [];
  let id = 0;
  return {
    now: () => now,
    timers: {
      set: (fn, ms) => (timers.push({ id: ++id, at: now + ms, fn }), id),
      clear: (h) => (timers = timers.filter((t) => t.id !== h)),
    },
    advance(ms) {
      const end = now + ms;
      for (;;) {
        timers.sort((a, b) => a.at - b.at);
        const t = timers[0];
        if (!t || t.at > end) break;
        timers.shift();
        now = t.at;
        t.fn();
      }
      now = end;
    },
    pending: () => timers.length,
  };
}

test("throttle (trailing): the final frame of a burst is delivered", () => {
  const c = fakeClock();
  const got = [];
  const th = throttleLatest(500, (v) => got.push([c.now(), v]), c.now, c.timers);
  for (let i = 0; i < 30; i++) {
    th.push(i);
    c.advance(33);
  }
  c.advance(1000);
  assert.equal(got[0][1], 0, "leading edge delivers at once");
  assert.equal(got.at(-1)[1], 29, "the last frame arrives");
  for (let i = 1; i < got.length; i++) assert.ok(got[i][0] - got[i - 1][0] >= 500, "at most once per 500 ms");
  assert.equal(c.pending(), 0);
});

test("throttle (trailing): cancel clears the timer and drops the pending frame", () => {
  const c = fakeClock();
  const got = [];
  const th = throttleLatest(500, (v) => got.push(v), c.now, c.timers);
  th.push("a");
  th.push("b");
  assert.equal(c.pending(), 1);
  th.cancel();
  assert.equal(c.pending(), 0);
  c.advance(2000);
  assert.deepEqual(got, ["a"]);
});

test("ring: series in order, zeros before a key existed, capacity respected", () => {
  const r = new KeyedRing(4);
  r.push(1, new Map([["a", 1]]));
  r.push(2, new Map([["a", 2], ["b", 20]]));
  r.push(3, new Map([["b", 30]]));
  assert.deepEqual(r.series("a"), [1, 2, 0]);
  assert.deepEqual(r.series("b"), [0, 20, 30]);
  r.push(4, new Map([["a", 4]]));
  r.push(5, new Map([["a", 5]]));
  assert.deepEqual(r.series("a"), [2, 0, 4, 5], "wrapped: the oldest column is gone");
  assert.deepEqual(r.series("a", 2), [4, 5]);
  assert.deepEqual(r.series("nobody", 3), [0, 0, 0]);
});

test("ring: keys unseen for a whole capacity are dropped (bounded memory)", () => {
  const r = new KeyedRing(3);
  r.push(1, new Map([["gone", 1]]));
  for (let t = 2; t <= 5; t++) r.push(t, new Map([["stay", t]]));
  assert.equal(r.keys(), 1);
  assert.deepEqual(r.series("stay"), [3, 4, 5]);
});

test("ring: matches the old full rebuild on a random stream", () => {
  const cap = 50, frames = [];
  let x = 12345;
  const rnd = () => ((x = (x * 1103515245 + 12345) % 2147483648) / 2147483648);
  const r = new KeyedRing(cap);
  for (let t = 0; t < 130; t++) {
    const m = new Map();
    for (const k of ["p1", "p2", "p3", "p4"]) if (rnd() < 0.7) m.set(k, Math.floor(rnd() * 1000));
    frames.push(m);
    if (frames.length > cap) frames.shift();
    r.push(t, m);
    for (const k of ["p1", "p2", "p3", "p4"]) assert.deepEqual(r.series(k), frames.map((f) => f.get(k) ?? 0), `t=${t} ${k}`);
  }
});

test("ring ingestion: by position, so a clock step back does not stop it", () => {
  // The app's sliding window of sys frames (600 max), with the clock stepping back at frame 4.
  const mk = (t) => ({ t });
  let win = [mk(100), mk(101), mk(102)];
  const r = new KeyedRing(10);
  let last = null;
  const ingest = () => {
    const n = framesAfter(win, last);
    if (n.reset) r.clear();
    for (let i = n.from; i < win.length; i++) r.push(win[i].t, new Map([["p", win[i].t]]));
    last = win.at(-1);
  };
  ingest();
  assert.equal(r.count, 3);
  ingest();
  assert.equal(r.count, 3, "same window: nothing new");
  win = [...win, mk(50), mk(51)]; // clock stepped back
  ingest();
  assert.equal(r.count, 5, "frames after a step back are still ingested");
  assert.deepEqual(r.series("p", 2), [50, 51]);
  win = [...win.slice(1), mk(52)]; // window slides
  ingest();
  assert.equal(r.count, 6);
  win = [mk(1), mk(2)]; // window replaced (last frame gone): start over
  ingest();
  assert.equal(r.count, 2);
});

const counters = (o = {}) => ({ capturing: true, events: 0, dropped: 0, unresolved: 0, late_drops: 0, etw_lost: null, ...o });

test("health: capture rate, off (admin or other error), dropped", () => {
  assert.equal(H.captureItem(counters({ events: 1000 }), counters({ events: 3000 }), 1000).value, "2,000 ev/s");
  const off = H.captureItem(counters(), counters({ capturing: false }), 1000, "needs_admin");
  assert.equal(off.level, "bad");
  assert.match(off.title, /administrator/);
  const err = H.captureItem(counters(), counters({ capturing: false }), 1000, "StartTrace failed: 0x800700b7");
  assert.match(err.title, /StartTrace failed/);
  assert.doesNotMatch(err.title, /administrator/);
  assert.equal(H.captureItem(counters({ dropped: 5 }), counters({ dropped: 9 }), 1000).level, "warn");
  assert.equal(H.captureItem(null, null, 0).level, "na");
});

test("health: ETW lost is not available until the backend reports it", () => {
  assert.equal(H.etwLostItem(counters()).level, "na");
  assert.equal(H.etwLostItem(counters({ etw_lost: 3 })).level, "warn");
  assert.equal(H.etwLostItem(counters({ etw_lost: 0 })).level, "ok");
});

test("health: late drops warn while they grow; flushes named", () => {
  assert.equal(H.lateDropsItem(counters({ late_drops: 10 }), counters({ late_drops: 10 })).level, "ok");
  const w = H.lateDropsItem(counters({ late_drops: 10 }), counters({ late_drops: 25 }));
  assert.equal(w.level, "warn");
  assert.match(w.title, /flush/);
  assert.equal(H.lateDropsItem(null, counters({ late_drops: null })).level, "na");
});

test("health: Collector lost warns while the kernel ring overflows, else ok", () => {
  const w = H.collectorLostItem(counters({ collector_lost: 10 }), counters({ collector_lost: 25 }));
  assert.equal(w.level, "warn");
  assert.equal(w.label, "Collector lost");
  assert.equal(w.value, "15 new (25 total)");
  assert.match(w.title, /ring buffer/);
  const ok = H.collectorLostItem(counters({ collector_lost: 25 }), counters({ collector_lost: 25 }));
  assert.deepEqual([ok.level, ok.value], ["ok", "25"]);
  assert.equal(H.collectorLostItem(null, counters({ collector_lost: 0 })).level, "ok", "the first poll has no earlier one: nothing is new");
  assert.equal(H.collectorLostItem(counters({ collector_lost: 9 }), counters({ collector_lost: 2 })).level, "ok", "a counter that went backwards (collector restarted) is not loss");
  assert.equal(H.collectorLostItem(null, counters()).level, "na", "no collector counters: not available");
});

test("health: a slow desktop is reported apart from ring overflow, and only once it has happened", () => {
  assert.equal(H.collectorDroppedItem(counters({ collector_dropped: 0 }), counters({ collector_dropped: 0 })), null);
  assert.equal(H.collectorDroppedItem(null, counters()), null);
  const w = H.collectorDroppedItem(counters({ collector_dropped: 4 }), counters({ collector_dropped: 9 }));
  assert.deepEqual([w.id, w.label, w.value, w.level], ["collector-slow", "Collector queue", "5 new (9 total)", "warn"]);
  assert.equal(H.collectorDroppedItem(counters({ collector_dropped: 9 }), counters({ collector_dropped: 9 })).level, "ok");
});

test("health: the strip shows collector loss where ETW lost sits, and ETW only when the collector reports nothing", () => {
  const linux = H.lossItems("linux", null, counters({ collector_lost: 0 }));
  assert.deepEqual(linux.map((i) => i.id), ["collector"]);
  assert.deepEqual(H.lossItems("linux", counters({ collector_dropped: 1 }), counters({ collector_lost: 0, collector_dropped: 3 })).map((i) => i.id), ["collector", "collector-slow"]);
  assert.deepEqual(H.lossItems("windows", null, counters()).map((i) => i.id), ["etw"]);
  assert.deepEqual(H.lossItems("windows", null, counters({ etw_lost: 2 })).map((i) => i.id), ["etw"]);
  assert.deepEqual(H.lossItems("linux", null, counters()).map((i) => i.id), [], "Linux without collector counters: no ETW item");
  assert.deepEqual(H.lossItems("linux", null, counters({ etw_lost: 1, collector_lost: 5 })).map((i) => i.id), ["etw"], "a real ETW count wins the slot");
});

const MiB = 1048576;
const hist = (o = {}) => ({ status: "ok", size_bytes: 1e9, data_bytes: 900 * MiB, cap_bytes: 2048 * MiB, pruned_rows: 0, failed_writes: 0, dropped_msgs: 0, convertible: false, maintenance_pending: false, ...o });

test("health: history states", () => {
  assert.equal(H.historyItem(hist()).level, "ok");
  assert.match(H.historyItem(hist()).value, /900 \/ 2,048 MiB/);
  assert.equal(H.historyItem(hist({ status: "off", error: "the data folder is a link" })).level, "bad");
  assert.match(H.historyItem(hist({ status: "off", error: "the data folder is a link" })).title, /link/);
  assert.equal(H.historyItem(hist({ status: "recovered", bad_file: "x.bad-1" })).level, "warn");
  assert.equal(H.historyItem(hist({ dropped_msgs: 3 })).level, "warn");
  assert.match(H.historyItem(hist({ convertible: true })).value, /compacted/);
  assert.match(H.historyItem(hist({ convertible: true, compacting: true })).value, /compacting/);
  assert.equal(H.historyItem(null).level, "na");
});

test("health: near the limit compares data in use (MiB) with the cap, not the file", () => {
  // A big file with little data in use (an old database before compaction) is not near the limit.
  assert.equal(H.historyItem(hist({ size_bytes: 2.5 * 2 ** 30, data_bytes: 600 * MiB })).level, "ok");
  assert.equal(H.historyItem(hist({ size_bytes: 1e9, data_bytes: 2000 * MiB })).level, "warn", "near the limit");
  // After a compaction the data in use drops and the warning clears.
  assert.equal(H.historyItem(hist({ data_bytes: 1200 * MiB })).level, "ok");
});

test("health: bench errors; a missing status is unknown, not ok", () => {
  assert.equal(H.benchItem([]).level, "na");
  const run = (when, status, error) => ({ id: when, label: "r", drive: "M:", when, size_mb: 1, secs: 1, status, error, results: [] });
  assert.equal(H.benchItem([run(1, "completed"), run(2, "failed", "M: is not a drive")]).level, "bad");
  assert.match(H.benchItem([run(2, "failed", "M: is not a drive")]).title, /not a drive/);
  assert.equal(H.benchItem([run(2, "stopped")]).level, "warn");
  assert.equal(H.benchItem([run(3, "completed"), run(2, "failed")]).level, "ok", "only the newest run counts");
  const u = H.benchItem([run(3, undefined)]);
  assert.equal(u.level, "na");
  assert.match(u.value, /unknown/);
});

test("settings notice and saving blocked", () => {
  assert.equal(H.settingsNoticeText({ status: "ok" }), null);
  assert.equal(H.settingsNoticeText({ status: "missing" }), null);
  assert.equal(H.settingsNoticeText(undefined), null);
  assert.match(H.settingsNoticeText({ status: "unreadable", error: "Access is denied." }), /not saved.*not overwritten/);
  assert.match(H.settingsNoticeText({ status: "recovered", bad_file: "C:/x/settings.json.bad" }), /kept as C:\/x\/settings.json.bad/);
  assert.match(H.settingsNoticeText({ status: "recovered" }), /could not be set aside/);
  assert.equal(H.settingsBlocked({ status: "unreadable" }), true);
  assert.equal(H.settingsBlocked({ status: "recovered" }), true);
  assert.equal(H.settingsBlocked({ status: "recovered", bad_file: "x.bad" }), false);
  assert.equal(H.settingsBlocked({ status: "ok" }), false);
  assert.equal(H.settingsBlocked(undefined), false);
});

test("compaction record and messages: readable dates and sizes", () => {
  assert.equal(H.humanizeBytes("needs 2265676800 bytes free (2.2x the 1029853184-byte history), the volume has 524288000 bytes free"), "needs 2.27 GB free (2.2x the 1.03 GB history), the volume has 524 MB free");
  const t = H.compactRecordText("1763900000000 ok: 1029853184 -> 640000000 bytes; the old file is kept as history.db.pre-compact until the next start");
  assert.match(t, /compacted, 1029853184 -> 640 MB/);
  assert.ok(t.startsWith(new Date(1763900000000).toLocaleString()));
  assert.match(H.compactRecordText("1763900000000 failed: needs 5000000000 bytes free"), /failed, needs 5.00 GB free/);
  assert.equal(H.compactRecordText(undefined), null);
});

test("settings fields: whole numbers in range only, never clamped", () => {
  assert.equal(S.parseBounded("24", 1, 720), 24);
  assert.equal(S.parseBounded(" 720 ", 1, 720), 720);
  for (const bad of ["", " ", "0", "721", "1.5", "-3", "abc", "1e3", "12abc"]) assert.equal(S.parseBounded(bad, 1, 720), null, JSON.stringify(bad));
  assert.equal(S.parseBounded("63", 64, 65536), null, "below the minimum is rejected, not raised to 64");
});

test("settings fields: a change that deletes data names what goes", () => {
  const now = 1_000_000;
  const h = hist({ oldest_sec: now - 72 * 3600, data_bytes: 1500 * MiB });
  assert.equal(S.retentionLoss(168, h, now), null, "longer than what is held: nothing deleted");
  assert.match(S.retentionLoss(24, h, now), /older than 24 hours.*3\.0 days/);
  assert.equal(S.retentionLoss(24, hist({ oldest_sec: undefined }), now), null, "age unknown: no claim");
  assert.equal(S.capLoss(2048, h), null);
  assert.match(S.capLoss(1024, h), /about 499 MB of the oldest history/);
  assert.equal(S.capLoss(1024, null), null);
});

test("drive picking: remembered letters checked, case-insensitive matching, capture refusal", () => {
  const drives = [{ d: "C:" }, { d: "M:" }];
  assert.equal(D.validDrive("m:", drives), "M:");
  assert.equal(D.validDrive("Z:", drives), "ALL", "a letter that is gone is ignored");
  assert.equal(D.validDrive("", drives), "ALL");
  assert.equal(D.validDrive("ALL", drives), "ALL");
  assert.ok(D.onDrive("c:\\Users\\x", "C:"));
  assert.ok(D.onDrive("C:\\Users\\x", "c:\\"));
  assert.ok(!D.onDrive("D:\\x", "C:"));
  assert.ok(D.onDrive("D:\\x", "ALL"));
  const disks = [{ letters: ["C:", "D:"] }];
  assert.equal(D.captureRefusal("ALL", disks), null);
  assert.equal(D.captureRefusal("d:", disks), null);
  assert.match(D.captureRefusal("R:", disks), /not on a physical drive/);
  assert.match(D.captureRefusal("ALL", []), /No physical drive/);
});

test("polling: out-of-order replies are ignored", () => {
  const g = D.latestOnly();
  const a = g.begin();
  const b = g.begin();
  assert.equal(g.accept(b), true);
  assert.equal(g.accept(a), false, "the older reply arrives late and is dropped");
  assert.equal(g.accept(g.begin()), true);
});

test("compare chip: differs vs not recorded vs could not compare", () => {
  assert.equal(describeDiffs([]), null);
  assert.equal(describeDiffs(null), null);
  const d = describeDiffs([
    { field: "write_through", kind: "setting", a: false, b: true },
    { field: "drive_revision", kind: "drive", a: "TEST1.0", b: "EIFZ31.7" },
    { field: "app_version", kind: "app", a: "0.1.0", b: null },
    { field: "os_build", kind: "os", a: "10.0.26300.1", b: "10.0.26300.2" },
  ]);
  assert.equal(d.level, "warn");
  assert.equal(d.short, "Not like for like: settings, drives, OS builds differ; some values not recorded");
  assert.equal(describeDiffs([{ field: "manifest.driver_version", kind: "drive", a: "1", b: "2" }]).short, "Not like for like: storage drivers differ");
  assert.deepEqual(d.lines, ["write-through: off vs on", "drive firmware / product revision: TEST1.0 vs EIFZ31.7", "OS build: 10.0.26300.1 vs 10.0.26300.2", "MapIO version: 0.1.0 vs not recorded"]);
  const linux = describeDiffs([{ field: "manifest.engine", kind: "setting", a: "io_uring", b: "pread_fallback" }]);
  assert.deepEqual(linux.lines, ["I/O engine: io_uring vs pread_fallback"]);
  const old = describeDiffs([{ field: "affinity_start", kind: "setting", a: null, b: 2 }]);
  assert.equal(old.level, "info");
  assert.equal(old.short, "Some comparison values not recorded");
  const f = compareFailed("run 7 is gone");
  assert.equal(f.level, "error");
  assert.match(f.short, /Could not compare/);
});

// Results checks (fio export, provenance in exports, old records): their own file, run with this one.
await import("./p3results.test.mjs");
// Drive profile helpers: their own file, run with this one.
await import("./driveprofile.test.mjs");
// Trace names: the editor refuses what the engine refuses (shared cases with trace_path.rs).
await import("./tracepath.test.mjs");

test("health: a disk-left-offline warning is dropped only by a resolved notice for that disk dated after the run", () => {
  const run = { id: 1, when: 1000, status: "completed", label: "r", results: [], disk_left_offline: true, drive_serial_hash: "aaaa", error: "left offline" };
  const note = (over) => ({ level: "info", text: "t", serial_hash: "aaaa", resolved: true, at_ms: 2000, ...over });
  assert.equal(H.benchItem([run], []).level, "warn", "no notice: still warned");
  assert.equal(H.benchItem([run], [note({})]).value, "ok", "resolved after the run: fine");
  assert.equal(H.benchItem([run], [note({ at_ms: 900 })]).level, "warn", "resolved BEFORE the run: says nothing about it");
  assert.equal(H.benchItem([run], [note({ serial_hash: "bbbb" })]).level, "warn", "another disk's notice does not clear it");
  assert.equal(H.benchItem([run], [note({ resolved: false })]).level, "warn", "an open notice does not clear it");
  assert.equal(H.diskRecovered(run, [note({ at_ms: 1000 })]), false, "dated exactly when the run was saved: not after");
});

test("health: the disks item warns while a warning is open and says 'cannot check' without alarm", () => {
  assert.equal(H.offlineItem(null), null);
  assert.equal(H.offlineItem([{ level: "info", text: "x", serial_hash: "", resolved: true, at_ms: 1 }]), null);
  const warn = H.offlineItem([{ level: "warn", text: "may still be offline", serial_hash: "a", resolved: false, at_ms: 1 }]);
  assert.equal(warn.level, "warn");
  assert.equal(H.offlineItem([{ level: "warn", text: "w", serial_hash: "a", resolved: true, at_ms: 2 }]), null, "resolved: gone");
  const na = H.offlineItem([{ level: "na", text: "cannot check", serial_hash: "", resolved: false, at_ms: 1 }]);
  assert.equal(na.level, "na");
  assert.match(na.value, /cannot check/);
  assert.equal(H.offlineItem([{ level: "na", text: "n", serial_hash: "", resolved: false, at_ms: 1 }, { level: "warn", text: "w", serial_hash: "a", resolved: false, at_ms: 1 }]).level, "warn", "a real warning wins");
});

test("the drive profile panel stays mounted after its first visit (review DP Medium 5)", async () => {
  // Switching tabs used to unmount DriveProfilePanel, losing Stop and the result of a running profile.
  const { readFile } = await import("node:fs/promises");
  const src = await readFile(new URL("../../src/components/BenchView.tsx", import.meta.url), "utf8");
  assert.ok(!/mode === "profile" && <DriveProfilePanel/.test(src), "the panel must not unmount when another tab is picked");
  assert.match(src, /profileSeen && \(\s*<div style=\{\{ display: mode === "profile" \? undefined : "none" \}\}>\s*\{rawDrive && !rawDisk \? <div className="dk-empty static">[\s\S]*? : <DriveProfilePanel target=\{rawDrive \? "" : drive \?\? ""\} disk=\{rawDisk\} active=\{mode === "profile"\} \/>\}/, "mounted on first visit, a raw disk with no volume opens the raw whole-disk mode, never unmounted");
  const panel = await readFile(new URL("../../src/components/DriveProfilePanel.tsx", import.meta.url), "utf8");
  assert.match(panel, /if \(\(!target && !rawOn\) \|\| running \|\| !active \|\| rawIncomplete\) return;/, "a hidden panel sends no plan (health) query");
});

// Read-back verification (build-list item 1): the setting reaches the engine config only when it is on, and the fio job
// export carries verify=crc32c on write rows and a comment (never a key) on read rows.
test("verify: off is not sent; on is sent; the fio job carries verify=crc32c on write rows only", () => {
  const profile = (over = {}, rowOver = {}) => ({
    ...BP.base("v", [BP.row({ seq: false, bs: 4096, read: 0, qd: 4, threads: 1, ...rowOver })], { size_mb: 64, secs: 2 }),
    ...over,
  });
  assert.equal(BP.toConfig(profile({ verify: "off" }), "/x", "v").verify, undefined, "off is not sent to the engine");
  assert.equal(BP.toConfig(profile({ verify: "on_read" }), "/x", "v").verify, "on_read", "on is sent to the engine");
  const writes = BP.exportFio(profile({ verify: "write_then_verify" }), "/x", "linux");
  assert.match(writes, /^verify=crc32c$/m, "a write row carries fio's verify header");
  const reads = BP.exportFio(profile({ verify: "on_read" }, { read: 100 }), "/x", "linux");
  assert.doesNotMatch(reads, /^verify=/m, "a read row gets a comment, not a fio verify key");
  assert.match(reads, /checks every read against the header/, "and says why");
  assert.doesNotMatch(BP.exportFio(profile({}), "/x", "linux"), /verify/, "off writes nothing about verify");
});

test("verify digest: crc32c is not sent; xxhash64 and sha256 are sent and map to fio's verify names; unknown text is crc32c", () => {
  const profile = (over = {}) => ({
    ...BP.base("v", [BP.row({ seq: false, bs: 4096, read: 0, qd: 4, threads: 1 })], { size_mb: 64, secs: 2 }),
    verify: "on_read",
    ...over,
  });
  assert.equal(BP.toConfig(profile(), "/x", "v").verify_algo, undefined, "the default digest is not sent");
  assert.equal(BP.toConfig(profile({ verify_algo: "crc32c" }), "/x", "v").verify_algo, undefined);
  assert.equal(BP.toConfig(profile({ verify_algo: "xxhash64" }), "/x", "v").verify_algo, "xxhash64");
  assert.equal(BP.toConfig(profile({ verify_algo: "sha256" }), "/x", "v").verify_algo, "sha256");
  assert.equal(BP.toConfig(profile({ verify: "off", verify_algo: "sha256" }), "/x", "v").verify_algo, undefined, "no digest without verify");
  assert.equal(BP.toConfig(profile({ verify_algo: "md5\nexec_prerun=x" }), "/x", "v").verify_algo, undefined, "unknown text is crc32c");
  assert.match(BP.exportFio(profile({ verify_algo: "xxhash64" }), "/x", "linux"), /^verify=xxhash$/m);
  assert.match(BP.exportFio(profile({ verify_algo: "sha256" }), "/x", "linux"), /^verify=sha256$/m);
  const evil = BP.exportFio(profile({ verify_algo: "sha256\nexec_prerun=calc.exe" }), "/x", "linux");
  assert.match(evil, /^verify=crc32c$/m);
  assert.doesNotMatch(evil, /^exec_prerun/m, "no injected job line");
  const parsed = BP.parseProfileJson(JSON.stringify({ name: "i", rows: [{}], verify: "on_read", verify_algo: "bogus" }));
  assert.equal(parsed.verify_algo, "crc32c", "an imported unknown digest is crc32c");
});

test("disable_slat: off is not sent; on is sent to the engine and written as fio's disable_slat=1; imports keep only a boolean", () => {
  const profile = (rowOver = {}) => BP.base("s", [BP.row({ seq: false, bs: 4096, read: 100, qd: 4, threads: 1, ...rowOver })], { size_mb: 64, secs: 2 });
  assert.equal(BP.toConfig(profile(), "/x", "s").tests[0].disable_slat, undefined, "off is not sent");
  assert.equal(BP.toConfig(profile({ disable_slat: true }), "/x", "s").tests[0].disable_slat, true);
  assert.match(BP.exportFio(profile({ disable_slat: true }), "/x", "linux"), /^disable_slat=1$/m);
  assert.doesNotMatch(BP.exportFio(profile(), "/x", "linux"), /disable_slat/);
  assert.notEqual(BP.parseProfileJson(JSON.stringify({ name: "i", rows: [{ disable_slat: true }] })), null, "a boolean imports");
  assert.equal(BP.parseProfileJson(JSON.stringify({ name: "i", rows: [{ disable_slat: "1\nexec_prerun=x" }] })), null, "a non-boolean is refused");
});

test("verify: only the known modes reach the engine or the fio job; injected text never adds a job line", () => {
  const evil = "on_read\nexec_prerun=calc.exe";
  const p = { ...BP.base("v\nexec_prerun=x", [BP.row({ seq: false, bs: 4096, read: 100, qd: 4, threads: 1 }), BP.row({ seq: false, bs: 4096, read: 0, qd: 4, threads: 1 })], { size_mb: 64, secs: 2 }), verify: evil };
  const job = BP.exportFio(p, "/x", "linux");
  assert.doesNotMatch(job, /^exec_prerun/m, "no injected job line");
  assert.doesNotMatch(job, /^verify=/m, "an unknown mode is off");
  assert.equal(BP.toConfig(p, "/x", "v").verify, undefined, "an unknown mode is not sent");
  const parsed = BP.parseProfileJson(JSON.stringify({ name: "i", rows: [{}], verify: evil }));
  assert.equal(parsed.verify, undefined, "import drops an unknown mode");
  assert.equal(BP.parseProfileJson(JSON.stringify({ name: "i", rows: [{}], verify: "on_read" })).verify, "on_read");
});

test("fio export: steady and tuning values from a crafted profile never add a job line", () => {
  const bad = "x\nexec_prerun=calc.exe";
  const p = { ...BP.base("s", [BP.row({ seq: false, bs: 4096, read: 0, qd: 8, threads: 1, stop: "steady", stopVal: bad, steady_metric: bad })], { size_mb: 64, secs: 2 }), tuning: { submit_batch: bad, reap_max: bad, reap_min: bad } };
  const job = BP.exportFio(p, "/x", "linux");
  assert.doesNotMatch(job, /^exec_prerun/m);
  assert.match(job, /^steadystate=bw_slope:1%$/m, "an unknown metric is mbps");
  assert.match(job, /^steadystate_duration=50s$/m, "a non-number round length is 10 s");
  assert.match(job, /^iodepth_batch_submit=8$/m);
});

test("fio export: sweep values from a crafted profile never add a job line", () => {
  const bad = "99\nexec_prerun=calc.exe";
  const rows = [BP.row({ seq: false, bs: 4096, read: 100, qd: 4, threads: 1 })];
  const search = { ...BP.base("s", rows, { size_mb: 64, secs: 2 }), sweep: { kind: "latency_search", target_us: bad, percentile: bad, max_qd: 64 } };
  const job = BP.exportFio(search, "/x", "linux");
  assert.doesNotMatch(job, /^exec_prerun/m, "no injected job line");
  assert.doesNotMatch(job, /^latency_(target|percentile)=/m, "a non-number target or percentile writes no latency line");
  const other = { ...BP.base("s", rows, { size_mb: 64, secs: 2 }), sweep: { kind: "range\nexec_prerun=calc.exe", axis: "qd", from: 1, to: 8, doubling: true } };
  const job2 = BP.exportFio(other, "/x", "linux");
  assert.doesNotMatch(job2, /^exec_prerun/m);
  assert.match(job2, /^; MapIO sweep \(unknown\)/m, "an unknown kind is named unknown");
  const good = { ...BP.base("s", rows, { size_mb: 64, secs: 2 }), sweep: { kind: "latency_search", target_us: 500, percentile: 99, max_qd: 64 } };
  assert.match(BP.exportFio(good, "/x", "linux"), /^latency_target=500$/m);
});

test("a row's own TRIM opt-in sends its TRIM; without any opt-in it is dropped with the reason", () => {
  const r = BP.row({ seq: false, bs: 4096, read: 50, qd: 1, threads: 1, trim_mix_pct: 10 });
  const p = { ...BP.base("t", [r], { size_mb: 64, secs: 1 }), sync_q1: true, tuning: { prealloc: true } };
  assert.equal(BP.toConfig(p, "X:", "l").tests[0].trim_mix_pct, undefined, "no opt-in, no TRIM sent");
  assert.match(BP.trimRefusal(r, p), /opt-in/);
  const on = { ...r, trim_opt_in: true };
  const pOn = { ...p, rows: [on] };
  const cfg = BP.toConfig(pOn, "X:", "l");
  assert.equal(cfg.tests[0].trim_mix_pct, 10);
  assert.equal(cfg.tests[0].trim_opt_in, true, "the engine gets the row's opt-in");
  assert.equal(cfg.tuning?.prealloc, undefined, "a row's TRIM opt-in never turns on preallocation");
  assert.ok(!BP.droppedKnobs(pOn).some((t) => /trim in the mix/.test(t)), "an opted-in row's TRIM is not listed as dropped");
  assert.equal(BP.trimRefusal(on, pOn), null, "a mixed blocking QD1 row may trim");
  // The engine's refusals, shown on the row before a run.
  assert.match(BP.trimRefusal({ ...on, read: 100 }, pOn), /all-read/);
  assert.match(BP.trimRefusal({ ...on, qd: 4 }, pOn), /QD1/);
  assert.match(BP.trimRefusal(on, { ...pOn, sync_q1: false }), /QD1/);
  assert.match(BP.trimRefusal({ ...on, rate_iops: 100 }, pOn), /paced/);
  assert.match(BP.trimRefusal({ ...on, think_us: 5 }, pOn), /paced/);
  assert.match(BP.trimRefusal({ ...on, burst: 4, burst_delay_us: 10 }, pOn), /paced/);
  assert.match(BP.trimRefusal({ ...on, trim_mix_pct: 100 }, pOn), /every turn/);
  assert.match(BP.trimRefusal({ ...on, trim_mix_pct: undefined, trim_pct: 101 }, pOn), /above 100/);
  assert.equal(BP.trimRefusal({ ...on, trim_mix_pct: undefined, trim_pct: 10, read: 100, qd: 32 }, pOn), null, "TRIM percent runs on any loop");
  assert.equal(BP.trimRefusal({ ...on, trim_mix_pct: undefined }, pOn), null, "an opt-in with no TRIM share sends nothing and is not refused");
  assert.equal(BP.toConfig({ ...pOn, rows: [{ ...on, trim_mix_pct: undefined }] }, "X:", "l").tests[0].trim_opt_in, undefined, "no TRIM share, no opt-in sent");
  // A saved or copied profile keeps the row's opt-in when it is read back.
  assert.equal(BP.parseProfileJson(JSON.stringify(pOn)).rows[0].trim_opt_in, true);
  // The profile's opt-in still covers every row.
  assert.equal(BP.trimRefusal(r, { ...p, trim_prealloc_opt_in: true }), null);
  assert.equal(BP.toConfig({ ...p, trim_prealloc_opt_in: true }, "X:", "l").tests[0].trim_opt_in, true);
});

test("the bench editor has the per-row TRIM opt-in and shows the TRIM refusal", async () => {
  const { readFile } = await import("node:fs/promises");
  const src = await readFile(new URL("../../src/components/BenchEditor.tsx", import.meta.url), "utf8");
  assert.match(src, /checked=\{!!r\.trim_opt_in\} onChange=\{\(e\) => setRow\(r\.id, \{ trim_opt_in: e\.target\.checked \|\| undefined \}\)\}/, "a checkbox sets the row's opt-in");
  assert.match(src, /trimRefusal\(r, profile\)/, "the row shows the TRIM refusal");
});

test("SNIA PTS 2.0.2 presets use the official test names and no PTS-like label", () => {
  assert.equal(BP.BUILTIN.some((p) => /PTS-like/.test(p.name)), false, "no PTS-like presets remain");
  const pts = BP.BUILTIN.filter((p) => p.pts);
  assert.equal(pts.length, 18, "nine tests, Enterprise and Client");
  const iops = pts.find((p) => p.name === "IOPS Test: SNIA PTS 2.0.2 (Enterprise)");
  const cfg = BP.toConfig(iops, "PhysicalDrive9", "x");
  assert.deepEqual(cfg.pts, { test: "iops", class: "enterprise" });
  assert.equal(iops.rows.length, 56);
  // Outer loop R/W mix, inner loop block size 1024K..0.5K, random, QD32 TC4.
  assert.deepEqual([iops.rows[0].read, iops.rows[0].bs], [100, 1024 * 1024]);
  assert.deepEqual([iops.rows[7].read, iops.rows[7].bs], [100, 512]);
  assert.deepEqual([iops.rows[55].read, iops.rows[55].bs], [0, 512]);
  assert.ok(iops.rows.every((r) => !r.seq && r.qd === 32 && r.threads === 4 && r.secs === 60));
  const client = pts.find((p) => p.name === "IOPS Test: SNIA PTS 2.0.2 (Client)");
  assert.ok(client.rows.every((r) => r.qd === 16 && r.threads === 2));
  const lat = pts.find((p) => p.name === "Latency Test: SNIA PTS 2.0.2 (Enterprise)");
  assert.deepEqual(lat.rows.map((r) => [r.read, r.bs]), [[100, 8192], [100, 4096], [100, 512], [65, 8192], [65, 4096], [65, 512], [0, 8192], [0, 4096], [0, 512]]);
  assert.ok(lat.rows.every((r) => r.qd === 1 && r.threads === 1));
  const tp = pts.find((p) => p.name === "Throughput Test 1024 KiB: SNIA PTS 2.0.2 (Enterprise)");
  assert.deepEqual(tp.rows.map((r) => [r.seq, r.read, r.bs, r.qd, r.threads]), [[true, 100, 1048576, 32, 1], [true, 0, 1048576, 32, 1]]);
  const wsat = pts.find((p) => p.name === "Write Saturation Test: SNIA PTS 2.0.2 (Enterprise)");
  assert.equal(BP.estimateSecs(wsat), 125 * 60 + 1200, "without a rate the WSAT lower bound is steady state (125 one-minute cells, 10.3.2) plus the 20-minute step; was 1200 before WSAT stopped at steady state");
  assert.ok(pts.every((p) => p.pattern === "random" && p.gap_ms === 0));
});

test("LTTB keeps the ends, the count and a lone spike", () => {
  const v = Array.from({ length: 10_000 }, (_, i) => (i === 4321 ? 1000 : 10 + (i % 7)));
  const k = lttbIndices(v, 200);
  assert.equal(k.length, 200);
  assert.equal(k[0], 0);
  assert.equal(k[k.length - 1], 9999);
  assert.ok(k.includes(4321), "the spike survives thinning");
  assert.ok(k.every((x, i) => i === 0 || x > k[i - 1]), "indices rise");
  assert.equal(lttbIndices([1, 2, 3], 10).length, 3, "fewer points than the limit: all kept");
  assert.deepEqual(lttbIndices([5, NaN, 7, 1], 3).length, 3);
});

test("thinnedRuns keeps a NaN gap as a gap and never thins a short run", () => {
  const v = Array.from({ length: 3000 }, (_, i) => (i >= 1000 && i < 1100 ? NaN : 10 + (i % 5)));
  const runs = thinnedRuns(v, 200);
  assert.equal(runs.length, 2, "the NaN block splits the series into two runs");
  for (const run of runs) {
    for (const i of run) assert.ok(Number.isFinite(v[i]), "no NaN index is drawn");
  }
  assert.equal(runs[0][0], 0);
  assert.equal(runs[0][runs[0].length - 1], 999, "the first run ends where the gap starts");
  assert.equal(runs[1][0], 1100, "the second run starts where the gap ends");
  assert.ok(runs[0].length <= 200 && runs[1].length <= 200, "long runs are thinned");
  assert.deepEqual(thinnedRuns([1, 2, NaN, 3], 10), [[0, 1], [3]], "short runs keep every point");
  assert.equal(v.filter((x) => Number.isNaN(x)).length, 100, "the data itself is untouched");
});

test("run export: full JSON is lossless, pass rows keep the warm-up, refused and empty runs are recognised", () => {
  const pd = (warmup) => ({ warmup, start_ms: 1, end_ms: 2, secs: 1, mbps: 2e6, iops: 5, bytes_r: 1, bytes_w: 0, traffic_r: 1, traffic_w: 0, ops_r: 1, ops_w: 0, lat_avg_us: 1, p50_us: 1, p99_us: 1, p9999_us: 1, p99999_us: 1, max_us: 1, slowest_pct: null, series: [1, 2, 3], series_ms: 100 });
  const run = { id: 7, label: "x", drive: "R:", when: 1, size_mb: 1, secs: 1, status: "completed", total_bytes_r: 1, total_bytes_w: 0, results: [{ name: "t", pass_detail: [pd(true), pd(false)], fine_hist: [[1, 2]] }] };
  assert.deepEqual(JSON.parse(RX.runToJson(run)), run);
  const rows = RX.passRows(run);
  assert.equal(rows.length, 2);
  assert.equal(rows[0][2], "yes");
  assert.equal(rows[1][23], 3);
  assert.equal(rows[0].length, RX.PASS_CSV_HEADERS.length);
  assert.equal(RX.isEmptyRun({ status: "refused: no volume match", results: [] }), true);
  assert.equal(RX.isEmptyRun({ status: "failed", total_bytes_r: 0, total_bytes_w: 0, results: [] }), true);
  assert.equal(RX.isEmptyRun({ status: "stopped", total_bytes_r: 0, total_bytes_w: 4096, results: [] }), false);
  assert.equal(RX.isEmptyRun({ status: "completed", total_bytes_r: 0, total_bytes_w: 0, results: [{ name: "t" }] }), false);
});

test("PTS HTML escapes every value taken from a saved run, including the per-pass table", () => {
  const evil = `<img src=x onerror="alert(1)">`;
  const pd = { warmup: false, start_ms: 1, end_ms: 2, secs: 1, mbps: 2e6, iops: 5, bytes_r: 1, bytes_w: 0, traffic_r: 1, traffic_w: 0, ops_r: 1, ops_w: 0, lat_avg_us: 1, p50_us: 1, p99_us: 1, p9999_us: 1, p99999_us: 1, max_us: 1, slowest_pct: null, flags: [evil], series: [1], series_ms: 100 };
  const run = { id: 9, label: evil, drive: evil, when: 1, size_mb: 1, secs: 1, status: "completed", total_bytes_r: 1, total_bytes_w: 0, drive_model: evil, notes: evil, results: [{ name: evil, bs: 4096, qd: 1, threads: 1, read_pct: 100, mbps: 2e6, iops: 5, lat_avg_us: 1, p99_us: 1, p9999_us: 1, p99999_us: 1, p999999_us: 1, p9999999_us: 1, p99999999_us: 1, p999999999_us: 1, max_us: 1, flags: [evil], pass_detail: [pd] }] };
  const html = RP.buildPtsHtml(run);
  assert.equal(html.includes("<img"), false, "no raw markup from a saved run reaches the report");
  assert.ok(html.includes("&lt;img src=x"), "the escaped text is present");
  assert.ok(html.includes("<h2>Every pass</h2>"), "the per-pass table is written when a pass was saved");
});

test("paths keep Linux case and separators and Windows case-insensitivity", () => {
  const W = (s) => s.replaceAll("|", String.fromCharCode(92)); // | stands for a backslash
  assert.equal(PA.isLinuxPath("/home/u"), true);
  assert.equal(PA.isLinuxPath(W("C:|Users")), false);
  assert.equal(PA.samePath("/Home/u", "/home/u"), false);
  assert.equal(PA.samePath(W("C:|Users|user"), W("c:|users|user|")), true);
  assert.equal(PA.samePath("/data/", "/data"), true);
  assert.equal(PA.baseName("/a/b/c.txt"), "c.txt");
  assert.equal(PA.baseName(W("C:|a|b.txt")), "b.txt");
  assert.equal(PA.baseName("/"), "/");
  assert.equal(PA.parentPath("/a/b/c"), "/a/b");
  assert.equal(PA.parentPath("/a"), "/");
  assert.equal(PA.parentPath("/"), "/");
  assert.equal(PA.parentPath(W("C:|a|b")), W("C:|a"));
  assert.equal(PA.parentPath(W("C:|a")), W("C:|"));
  assert.equal(PA.tailPath("/a/b/c/d.txt", 2), "c/d.txt");
  assert.equal(PA.tailPath(W("C:|a|b|c.txt"), 2), W("b|c.txt"));
  assert.deepEqual(PA.crumbs("/mnt/data/x").map((c) => c.path), ["/", "/mnt", "/mnt/data", "/mnt/data/x"]);
  assert.deepEqual(PA.crumbs(W("C:|a|b")).map((c) => c.label), ["C:", "a", "b"]);
  assert.deepEqual(PA.crumbs(W("C:|a|b")).map((c) => c.path), [W("C:|"), W("C:|a"), W("C:|a|b")]);
  assert.equal(PA.mountLabel("/"), "/ (root)");
  assert.equal(PA.mountLabel("/mnt/data"), "/mnt/data");
  assert.equal(PA.mountLabel("D:"), "D:");
});

// fio bssplit at queue depth: a mixed-size row at QD8 reaches the engine and the fio job with its depth and its sizes.
test("size mix at QD8: sent to the engine with its depth, and the fio job carries bssplit and iodepth=8", () => {
  const mix = [{ bs: 4096, pct: 70 }, { bs: 16384, pct: 20 }, { bs: 65536, pct: 10 }];
  const p = BP.base("m", [BP.row({ seq: false, bs: 65536, read: 50, qd: 8, threads: 1, size_mix: mix })], { size_mb: 64, secs: 2 });
  const t = BP.toConfig(p, "/x", "m").tests[0];
  assert.equal(t.qd, 8);
  assert.deepEqual(t.size_mix, mix, "the mix is sent at QD8");
  const job = BP.exportFio(p, "/x", "linux");
  assert.match(job, /^bssplit=4k\/70:16k\/20:64k\/10$/m);
  assert.match(job, /^iodepth=8$/m);
});

// JESD219 enterprise workload: twelve sizes (seven below 4 KiB), three address zones, exported as fio writes them.
test("the JESD219 enterprise preset carries all twelve sizes and the three zones, and exports the fio example's bssplit and zones", async () => {
  const { benchmark } = await import(new URL("../../src/benchmarks/prosumer/jesd219-enterprise.ts", import.meta.url).href);
  const r = benchmark.rows[0];
  assert.deepEqual(r.size_mix.map((l) => l.bs), [512, 1024, 1536, 2048, 2560, 3072, 3584, 4096, 8192, 16384, 32768, 65536]);
  assert.deepEqual(r.size_mix.map((l) => l.pct), [4, 1, 1, 1, 1, 1, 1, 67, 10, 7, 3, 3]);
  assert.equal(r.size_mix.reduce((t, l) => t + l.pct, 0), 100);
  assert.equal(r.bs, 65536, "the row's block size is the largest line");
  assert.equal(r.read, 40);
  const cfg = BP.toConfig(benchmark, "/x", "m").tests[0];
  assert.equal(cfg.size_mix.length, 12, "the engine gets every line");
  assert.equal(cfg.dist, "zoned:50/5:30/15:20/80");
  const job = BP.exportFio(benchmark, "/x", "linux");
  assert.match(job, /^bssplit=512\/4:1k\/1:1536\/1:2k\/1:2560\/1:3k\/1:3584\/1:4k\/67:8k\/10:16k\/7:32k\/3:64k\/3$/m);
  assert.match(job, /^random_distribution=zoned:50\/5:30\/15:20\/80$/m);
  assert.match(job, /^rwmixread=40$/m);
  // The size table and zones were checked against JESD219A.01 clause 4; the read/write mix comes from the slides and the fio example.
  assert.match(benchmark.summary, /match JESD219A\.01 clause 4/);
  assert.match(benchmark.summary, /40\/60 read\/write mix is from the JC-64\.8 slides/);
});

test("fioDistValue takes fio's multi-zone form only when each column adds up to 100", () => {
  assert.equal(BP.fioDistValue("zoned:50/5:30/15:20/80"), "zoned:50/5:30/15:20/80");
  assert.equal(BP.fioDistValue("zoned:80/20"), "zoned:80/20");
  for (const bad of ["zoned:50/5:30/15", "zoned:50/5:30/15:20/79", "zoned:50/5:0/15:50/80", "zoned:50/5::50/95", "zoned:50/5:30/x:20/80"]) assert.equal(BP.fioDistValue(bad), null, bad);
});

test("latencyStampLabel distinguishes submit-to-completion from request-to-completion turnaround", () => {
  assert.equal(RP.latencyStampLabel("batch"), "submit-to-completion (batch stamp)");
  assert.equal(RP.latencyStampLabel("per_entry"), "submit-to-completion (per-entry stamp)");
  assert.equal(RP.latencyStampLabel("sync"), "submit-to-completion (blocking)");
  assert.equal(RP.latencyStampLabel("turnaround"), "request-to-completion (turnaround, includes host wait)");
  assert.equal(RP.latencyStampLabel("none"), "none (lean stats)");
  assert.equal(RP.latencyStampLabel(undefined), null);
});

