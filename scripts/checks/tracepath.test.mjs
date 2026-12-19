// Trace name checks (device-free): the editor refuses the same trace names as the engine (trace_path.rs), read from the
// shared case file. Run: node --test scripts/checks/tracepath.test.mjs (also imported by frontend.test.mjs).
import "./tsResolve.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";

const BP = await import("../../src/benchProfile.ts");
const { cases } = JSON.parse(await readFile(new URL("./trace-path-cases.json", import.meta.url), "utf8"));

test("every shared trace name case gets the engine's code", () => {
  assert.ok(cases.length > 40);
  for (const c of cases) {
    assert.equal(BP.traceNameCode(c.name), c.code, `name ${JSON.stringify(c.name)}`);
    assert.equal(BP.traceNameProblem(c.name) != null, c.code != null, `name ${JSON.stringify(c.name)}`);
  }
});

test("a non-string trace name is refused, never coerced", () => {
  for (const v of [null, undefined, 3, {}, ["t.iolog"]]) assert.equal(BP.traceNameCode(v), "empty");
});

test("a row with a refused trace name blocks the start and says why", () => {
  const p = BP.base("t", [BP.row({ read: 0 }), BP.row({ name: "bad", read: 0, replay_trace: "C:\\Windows\\win.ini" })], { size_mb: 64, secs: 1 });
  const why = BP.traceStartBlock(p);
  assert.match(why, /^Row "bad": Replay trace: .*full path/);
  const ok = BP.base("t", [BP.row({ read: 0, replay_trace: "sub/t.iolog", record_trace: "out.iolog" })], { size_mb: 64, secs: 1 });
  assert.equal(BP.traceStartBlock(ok), null);
  const rec = BP.base("t", [BP.row({ name: "r", read: 0, record_trace: "../x.iolog" })], { size_mb: 64, secs: 1 });
  assert.match(BP.traceStartBlock(rec), /^Row "r": Recording: /);
});

test("an imported profile marks every row with a trace name as pending, whatever its JSON says", () => {
  const text = JSON.stringify({
    name: "x",
    rows: [
      { read: 0, replay_trace: "t.iolog", trace_pending: false },
      { read: 0, record_trace: "o.iolog" },
      { read: 0, trace_pending: true },
    ],
  });
  const p = BP.parseProfileJson(text);
  assert.equal(p.rows[0].trace_pending, true);
  assert.equal(p.rows[1].trace_pending, true);
  assert.equal(p.rows[2].trace_pending, undefined, "a row without a trace has nothing to confirm");
  // A pending row blocks the start and says so; the path itself is kept (it is shown for the user to confirm).
  assert.match(BP.traceStartBlock(p), /imported.*confirm/i);
  assert.equal(p.rows[0].replay_trace, "t.iolog");
  const cfg = BP.toConfig(p, "G:", "l");
  assert.equal(cfg.tests[0].replay_trace, "t.iolog", "toConfig does not strip the path");
  assert.ok(!("trace_pending" in cfg.tests[0]), "the marker never reaches the engine");
  // Confirming clears the marker; so does editing the name.
  const confirmed = { ...p, rows: p.rows.map(BP.confirmTraces) };
  assert.equal(BP.traceStartBlock(confirmed), null);
  assert.equal(BP.editTrace(p.rows[0], { replay_trace: "u.iolog" }).trace_pending, undefined);
  assert.equal(BP.editTrace(p.rows[0], { replay_trace: "u.iolog" }).replay_trace, "u.iolog");
});
