import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { newRowIds, observeRows, planAutoWorkers, sweepLikeIds } from "../../src/autoWorkers.ts";
import { row, sweep, KB } from "../../src/benchmarks/kit.ts";

const plain = (id, qd, threads) => ({ id, qd, threads });

// Applies a patch list the way the wizard does: updates the rows, then records them as seen by auto workers.
function applyPatches(rows, patches) {
  const byId = new Map(patches.map((p) => [p.id, p]));
  return rows.map((r) => (byId.has(r.id) ? { ...r, qd: byId.get(r.id).qd, threads: byId.get(r.id).threads } : r));
}

test("toggling Auto workers on sets workers on plain rows", () => {
  const rows = [plain("a", 1, 1), plain("b", 8, 1)];
  const patches = planAutoWorkers(rows, { oio: 256, cores: 16, protectedIds: new Set() });
  assert.deepEqual(patches, [
    { id: "a", qd: 16, threads: 16 },
    { id: "b", qd: 16, threads: 16 },
  ]);
  const after = applyPatches(rows, patches);
  assert.deepEqual(planAutoWorkers(after, { oio: 256, cores: 16, protectedIds: new Set() }), []);
});

test("a sweep row's queue depth is never changed", () => {
  const owned = new Set();
  const seen = observeRows(null, owned, [plain("base", 1, 1)]);
  const sweepRows = sweep(row({ seq: false, bs: 4 * KB }), [], [1, 4, 64], [1], [100]);
  const rows = [plain("base", 1, 1), ...sweepRows];
  observeRows(seen, owned, rows);
  for (const s of sweepRows) assert.ok(owned.has(s.id), "sweep rows are protected once they appear");

  const patches = planAutoWorkers(rows, { oio: 256, cores: 16, protectedIds: owned });
  assert.ok(patches.every((p) => !sweepRows.some((s) => s.id === p.id)), "no sweep row is patched");
  assert.deepEqual(patches.map((p) => p.id), ["base"]);
  const after = applyPatches(rows, patches);
  for (const s of sweepRows) {
    const got = after.find((r) => r.id === s.id);
    assert.equal(got.qd, s.qd, "sweep qd kept");
    assert.equal(got.threads, s.threads, "sweep threads kept");
  }
});

test("a manually edited row is never changed by Auto workers", () => {
  const owned = new Set();
  const seen = observeRows(null, owned, [plain("a", 1, 1), plain("b", 1, 1)]);
  // The user sets row a to QD 4. The next observation sees the change and protects it.
  observeRows(seen, owned, [plain("a", 4, 1), plain("b", 1, 1)]);
  assert.ok(owned.has("a"));
  assert.ok(!owned.has("b"));
  const patches = planAutoWorkers([plain("a", 4, 1), plain("b", 1, 1)], { oio: 256, cores: 16, protectedIds: owned });
  assert.deepEqual(patches, [{ id: "b", qd: 16, threads: 16 }]);
});

test("changing a row's qd does not re-apply Auto workers", () => {
  const owned = new Set();
  const rowsBefore = [plain("a", 16, 16), plain("b", 16, 16)];
  let seen = observeRows(null, owned, rowsBefore);
  // A user edit to row b: observation records it, and the planner has nothing left to do for it.
  const rowsAfter = [plain("a", 16, 16), plain("b", 2, 16)];
  seen = observeRows(seen, owned, rowsAfter);
  assert.ok(owned.has("b"));
  // The only trigger that writes is planAutoWorkers, which is only called from explicit events. Same
  // inputs with protected row b: only the untouched row a would ever be considered, and it already matches.
  assert.deepEqual(planAutoWorkers(rowsAfter, { oio: 256, cores: 16, protectedIds: owned }), []);
  // Auto workers' own write does not count as a user edit.
  const seen2 = new Map(seen);
  seen2.set("a", { qd: 4, threads: 4 });
  const reobserved = observeRows(seen2, new Set(), [plain("a", 4, 4), plain("b", 2, 16)]);
  assert.equal(reobserved.get("a").qd, 4);
});

test("a target OIO change re-applies only to untouched rows", () => {
  const owned = new Set(["edited"]);
  const rows = [plain("untouched", 1, 1), plain("edited", 3, 5)];
  const at32 = planAutoWorkers(rows, { oio: 32, cores: 16, protectedIds: owned });
  assert.deepEqual(at32, [{ id: "untouched", qd: 2, threads: 16 }]);
  const at256 = planAutoWorkers(applyPatches(rows, at32), { oio: 256, cores: 16, protectedIds: owned });
  assert.deepEqual(at256, [{ id: "untouched", qd: 16, threads: 16 }]);
  const edited = applyPatches(rows, at256).find((r) => r.id === "edited");
  assert.deepEqual({ qd: edited.qd, threads: edited.threads }, { qd: 3, threads: 5 });
});

test("the wizard applies Auto workers only from its own events, never from a profile-keyed effect", () => {
  const wizard = fs.readFileSync(path.join(process.cwd(), "src/components/BenchSetupWizard.tsx"), "utf8");
  assert.ok(!/\[autoWorkers, running, targetOio, physicalCores, profile, onProfile\]/.test(wizard), "no profile-keyed Auto workers effect");
  assert.match(wizard, /if \(shouldApplyAutoWorkers\(\{ autoWorkers: on, running, cores: physicalCores \}\)\) applyAutoWorkers\(targetOio, physicalCores as number\);/);
  assert.match(wizard, /if \(shouldApplyAutoWorkers\(\{ autoWorkers: true, running, cores: physicalCores \}\)\) applyAutoWorkers\(nextOio, physicalCores as number\);/);
  assert.match(wizard, /\}, \[physicalCores\]\);/);
});

const sig = (id, qd, threads = 1, extra = {}) => ({ id, qd, threads, bs: 4096, seq: false, read: 100, ...extra });

test("a loaded sweep (same signature, different qd) is never touched, even if Auto workers was never toggled", () => {
  const rows = [sig("q1", 1), sig("q4", 4), sig("q16", 16), sig("plain", 1, 1, { bs: 65536, seq: true, read: 0 })];
  const ids = sweepLikeIds(rows);
  assert.deepEqual([...ids].sort(), ["q1", "q16", "q4"]);
  const owned = new Set();
  observeRows(null, owned, rows);
  const patches = planAutoWorkers(rows, { oio: 256, cores: 16, protectedIds: owned });
  assert.deepEqual(patches.map((p) => p.id), ["plain"]);
});

test("two rows with the same signature and the same qd and threads are not a sweep", () => {
  const rows = [sig("a", 4, 2), sig("b", 4, 2)];
  assert.equal(sweepLikeIds(rows).size, 0);
  const patches = planAutoWorkers(rows, { oio: 256, cores: 16, protectedIds: new Set() });
  assert.deepEqual(patches.map((p) => p.id), ["a", "b"]);
});

test("a sweep is also detected when rows differ only in threads", () => {
  const rows = [sig("t1", 4, 1), sig("t8", 4, 8)];
  assert.deepEqual([...sweepLikeIds(rows)].sort(), ["t1", "t8"]);
});

test("a row with a non-empty sweep field is protected on its own", () => {
  const rows = [sig("s", 1, 1, { sweep: { kind: "range" } }), sig("x", 1, 1, { sweep: {} })];
  assert.deepEqual([...sweepLikeIds(rows)], ["s"]);
  const owned = new Set();
  observeRows(null, owned, rows);
  assert.ok(owned.has("s") && !owned.has("x"));
});

test("rows without bs are never grouped as a sweep", () => {
  const rows = [plain("a", 1, 1), plain("b", 8, 1)];
  assert.equal(sweepLikeIds(rows).size, 0);
});

test("a plain row added while Auto is on gets auto workers; a sweep added the same way does not", () => {
  const before = [sig("base", 1, 1, { bs: 65536, seq: true, read: 0 })];
  const owned = new Set();
  const seen = observeRows(null, owned, before);
  const added = [sig("new", 2, 2, { bs: 8192, seq: true, read: 50 })];
  const after = [...before, ...added];
  const newIds = newRowIds(seen, after);
  assert.deepEqual([...newIds], ["new"]);
  observeRows(seen, owned, after);
  assert.ok(!owned.has("new"), "a new plain row is not protected");
  const patches = planAutoWorkers(after, { oio: 256, cores: 16, protectedIds: owned, onlyIds: newIds });
  assert.deepEqual(patches, [{ id: "new", qd: 16, threads: 16 }]);

  const sweepAdded = [sig("s1", 1), sig("s4", 4)];
  const after2 = [...after, ...sweepAdded];
  const newIds2 = newRowIds(observeRows(seen, owned, after), after2);
  assert.deepEqual([...newIds2].sort(), ["s1", "s4"]);
  const patches2 = planAutoWorkers(after2, { oio: 256, cores: 16, protectedIds: owned, onlyIds: newIds2 });
  assert.ok(patches2.every((p) => !["s1", "s4"].includes(p.id)), "sweep-like new rows are never auto-set");
});

test("newRowIds is empty on the first observation, so a mounted profile is not auto-set", () => {
  assert.equal(newRowIds(null, [sig("a", 1)]).size, 0);
});
