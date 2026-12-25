import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { resolveBenchmarkTerminal, resolveDriveProfileTerminal } from "../../src/benchSaveState.ts";
import { applyBenchEvent, emptyLive } from "../../src/benchState.ts";

const root = path.resolve(import.meta.dirname, "../..");
const read = (rel) => fs.readFileSync(path.join(root, rel), "utf8");

test("terminal Done with storage_fault reports Not saved, never enters saved history, and hides runId", () => {
  const { saved, notice } = resolveBenchmarkTerminal({
    kind: "Done",
    run: {
      id: 42,
      label: "4K Q32",
      drive: "F:",
      when: 1700000000,
      size_mb: 1024,
      secs: 5,
      results: [{ name: "4K read" } ],
      total_bytes_r: 1024,
      storage_fault: "Could not save run #42 (disk full)",
    },
  });
  assert.equal(saved, false);
  assert.equal(notice.outcome, "Not saved");
  assert.equal(notice.runId, null);
  assert.match(notice.reason ?? "", /disk full/);
});

test("terminal Stopped and Failed with storage_fault report Not saved instead of Partial or Failed", () => {
  for (const kind of ["Stopped", "Failed"]) {
    const base = {
      id: 9,
      label: "Mix",
      drive: "/tmp/t",
      when: 1700000001,
      size_mb: 512,
      secs: 2,
      results: [],
      storage_fault: "permission denied",
    };
    const ev = kind === "Failed" ? { kind: "Failed", error: "aborted", run: base } : { kind: "Stopped", run: base };
    const { saved, notice } = resolveBenchmarkTerminal(ev);
    assert.equal(saved, false);
    assert.equal(notice.outcome, "Not saved");
    assert.equal(notice.runId, null);
    assert.equal(notice.reason, "permission denied");
  }
});

test("clean terminal Done without storage_fault reports Complete with runId for saved navigation", () => {
  const { saved, notice } = resolveBenchmarkTerminal({
    kind: "Done",
    run: {
      id: 77,
      label: "Clean run",
      drive: "G:",
      when: 1700000002,
      size_mb: 256,
      secs: 1,
      results: [],
    },
  });
  assert.equal(saved, true);
  assert.equal(notice.outcome, "Complete");
  assert.equal(notice.runId, 77);
});

test("drive profile save failure sets Not saved outcome and error note", () => {
  const { note, notice } = resolveDriveProfileTerminal(
    {
      kind: "done",
      result: { end_reason: "completed", partial_fill: false, fills: [], samples: [] },
      markdown: "# Report",
      saved: null,
      save_error: "read-only filesystem",
    },
    "F:",
  );
  assert.equal(notice.outcome, "Not saved");
  assert.equal(notice.runId, null);
  assert.equal(notice.reason, "read-only filesystem");
  assert.match(note ?? "", /Could not save the results: read-only filesystem/);
});

test("both GUI entrypoints attach save faults before emitting terminal bench events", () => {
  for (const rel of ["src-tauri/src/lib.rs", "src-tauri/src/linux_gui.rs"]) {
    const src = read(rel);
    const hits = src.match(/bench_store::attach_save_fault\s*\(/g) ?? [];
    assert.equal(hits.length, 3, `${rel} must call attach_save_fault on all 3 bench emitters`);
  }
});

test("App job bar renders error pill and never ok pill when Not saved or Failed", () => {
  const app = read("src/App.tsx");
  assert.match(app, /lastFinishedJob\.outcome === "Not saved" \|\| lastFinishedJob\.outcome === "Failed" \? "err"/);
  assert.match(app, /lastFinishedJob\.runId != null &&/);
});

test("cancelling via Stopped in every benchmark phase retains completed rows and clears active progress", () => {
  const phases = ["quiet", "prepare", "precondition", "warmup", "measurement", "retest", "cleanup"];
  const completedRow = { name: "SEQ 1M Q8 T1", bs: 1048576, qd: 8, threads: 1, seq: true, read_pct: 100, secs: 2, bytes_r: 1e6, bytes_w: 0, ops_r: 100, ops_w: 0, mbps: 5e5, iops: 50, lat_avg_us: 1000, p50_us: 950, p95_us: 1100, p99_us: 1200, p999_us: 0, p9999_us: 0, p99999_us: 0, p999999_us: 0, p9999999_us: 0, p99999999_us: 0, p999999999_us: 0, max_us: 1500, pre: false, slowest_pct: null, retested: false, steady: null, steady_at_s: 0, hist: [], series: [] };

  for (const phase of phases) {
    let state = emptyLive([
      { name: "SEQ 1M Q8 T1", status: "queued" },
      { name: "RND 4K Q1 T1", status: "queued" },
    ]);
    state = applyBenchEvent(state, { kind: "Start", total: 2, index: 0, name: "SEQ 1M Q8 T1" });
    state = applyBenchEvent(state, { kind: "Result", index: 0, result: completedRow });
    state = applyBenchEvent(state, { kind: "Start", total: 2, index: 1, name: "RND 4K Q1 T1" });
    state = applyBenchEvent(state, { kind: "Phase", phase });
    if (phase === "prepare" || phase === "precondition") {
      state = applyBenchEvent(state, { kind: "Prepare", pct: 45 });
    }
    state = applyBenchEvent(state, { kind: "Idle", total: 2, index: 1, name: "RND 4K Q1 T1", remaining_s: 3, total_s: 5 });
    state = applyBenchEvent(state, { kind: "Phase", phase });

    const stopped = applyBenchEvent(state, { kind: "Stopped" });
    assert.equal(stopped.error, "Stopped", `phase=${phase} must record Stopped`);
    assert.equal(stopped.prepare, null, `phase=${phase} must clear prepare`);
    assert.equal(stopped.idle, null, `phase=${phase} must clear idle`);
    assert.equal(stopped.results.length, 1, `phase=${phase} must keep completed row`);
    assert.equal(stopped.rows?.[0]?.status, "passed");
    assert.equal(stopped.rows?.[1]?.status, "failed");
    assert.equal(stopped.rows?.[1]?.reason, "Stopped");
  }
});

test("BenchRunner blocks review confirmation and aborts start() when target or profile revision changes", () => {
  const runner = read("src/components/BenchRunner.tsx");
  assert.match(runner, /startReview\.target !== target/);
  assert.match(runner, /startReview\.targetRevision !== targetRevision/);
  assert.match(runner, /startReview\.profileRevision !== profileRevision/);
  assert.match(runner, /startReview\.rawSignature !== rawSignature/);
  assert.match(runner, /if \(!canStart \|\| !startReview \|\| startReview\.profileRevision !== profileRevision \|\| startReview\.targetRevision !== targetRevision \|\| startReview\.target !== target/);
});
