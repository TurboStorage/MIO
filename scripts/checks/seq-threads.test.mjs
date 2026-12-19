import assert from "node:assert/strict";
import test from "node:test";
import { row, KB, MB } from "../../src/benchmarks/kit.ts";
import { seqThreadsWarning } from "../../src/benchProfile.ts";

// Sequential rows scale queue depth, not workers . A sequential row with threads above 1 gets a warning and a
// one-click fix: the same outstanding I/Os as queue depth x threads, with threads 1.
test("a sequential row with threads above 1 gets the fix that keeps its outstanding I/Os", () => {
  const w = seqThreadsWarning(row({ seq: true, bs: 128 * KB, qd: 32, threads: 4 }));
  assert.ok(w, "warned");
  assert.deepEqual(w.fix, { qd: 128, threads: 1 });
  assert.match(w.text, /queue depth, not workers/);
  assert.match(w.text, /128 outstanding/);
});

test("no warning for a random row, a sequential row with one thread, or a row that names no threads", () => {
  assert.equal(seqThreadsWarning(row({ seq: false, qd: 32, threads: 4 })), null, "random rows may use threads");
  assert.equal(seqThreadsWarning(row({ seq: true, qd: 32, threads: 1 })), null);
  assert.equal(seqThreadsWarning(row({ seq: true, bs: MB, qd: 8, threads: undefined })), null);
});

test("rows that use threads on purpose are not warned: split-bytes checkpoints, DirectStorage, trace rows, step rows", () => {
  assert.equal(seqThreadsWarning(row({ seq: true, qd: 4, threads: 8, split_bytes: true })), null, "AI checkpoint mode splits MB across threads");
  assert.equal(seqThreadsWarning(row({ seq: true, qd: 32, threads: 4, engine: "dstorage" })), null);
  assert.equal(seqThreadsWarning(row({ seq: true, qd: 32, threads: 4, replay_trace: "x.trace" })), null);
  assert.equal(seqThreadsWarning(row({ seq: true, qd: 32, threads: 4, record_trace: "x.trace" })), null);
  assert.equal(seqThreadsWarning(row({ seq: true, qd: 32, threads: 4, step_kind: "trim" })), null);
});

test("a fix that would pass the 65536 queue-depth limit (NVMe per-queue max) is not offered; the warning stays", () => {
  const offered = seqThreadsWarning(row({ seq: true, qd: 8192, threads: 8 }));
  assert.deepEqual(offered.fix, { qd: 65536, threads: 1 }, "65536 is allowed");
  const w = seqThreadsWarning(row({ seq: true, qd: 16384, threads: 8 }));
  assert.ok(w, "still warned");
  assert.equal(w.fix, null);
  assert.match(w.text, /65536/);
});
