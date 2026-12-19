import { test } from "node:test";
import assert from "node:assert/strict";
import {
  RIVER_INSET,
  RIVER_MAX_ROW,
  RIVER_MIN_ROW,
  RIVER_SUMMARY_H,
  RIVER_BLOCK_GAP,
  bucketSpan,
  cumulate,
  heightOf,
  indexAt,
  lanes,
  markGaps,
  planRows,
  rankRows,
  rowBox,
  runs,
  sharedScale,
  xAt,
  xForTime,
} from "../../src/riverLayout.ts";

test("rows are ranked biggest first, ties by name, other folders last", () => {
  const rows = [
    { p: "C:\\b", total: 10 },
    { p: "\u2026other", total: 999 },
    { p: "C:\\a", total: 10 },
    { p: "C:\\c", total: 500 },
  ];
  const sorted = rankRows(rows).map((r) => r.p);
  assert.deepEqual(sorted, ["C:\\c", "C:\\a", "C:\\b", "\u2026other"]);
  assert.equal(rows[0].p, "C:\\b", "input is not reordered");
});

test("the shared scale is the largest finite value over every row, gaps ignored", () => {
  const a = [1, 5, null, 2];
  const b = [NaN, 9, 3, undefined];
  assert.equal(sharedScale([a, b]), 9);
  assert.equal(sharedScale([[0, 0]]), 1, "never below the floor");
  assert.equal(sharedScale([[0, 3]], 10), 10, "floor wins over a smaller maximum");
  assert.equal(sharedScale([[Infinity, 4]]), 4, "infinity is not a scale");
});

test("a missing bucket breaks the path: runs are split at gaps, never bridged", () => {
  assert.deepEqual(runs([1, 2, null, 3, 4]), [
    { from: 0, to: 1 },
    { from: 3, to: 4 },
  ]);
  assert.deepEqual(runs([NaN, 1, 1, NaN]), [{ from: 1, to: 2 }]);
  assert.deepEqual(runs([null, null]), []);
  assert.deepEqual(runs([0, 0, 0]), [{ from: 0, to: 2 }], "a real zero is a value, not a gap");
});

test("buckets that have not happened yet are gaps; zeros stay zeros", () => {
  const v = markGaps([4, 0, 7, 9], 100, 10, 125);
  assert.deepEqual(v, [4, 0, 7, null], "bucket starting at 130 is after now (125)");
  assert.deepEqual(markGaps([1, NaN], 0, 10, 100), [1, null]);
});

test("a gap in the cumulative line stays a gap and the sum carries across it", () => {
  assert.deepEqual(cumulate([2, null, 3], 10), [20, null, 50]);
});

test("a single isolated bucket still has an area width", () => {
  const plot = { x: 100, w: 300 };
  const n = 4;
  const span = bucketSpan(1, n, plot);
  assert.ok(span.x1 - span.x0 > 0, "non-zero width");
  assert.ok(span.x0 >= plot.x && span.x1 <= plot.x + plot.w, "clamped to the plot lane");
});

test("lanes do not overlap and the two outer insets are equal", () => {
  for (const width of [400, 900, 1440]) {
    const L = lanes({ width, labelW: 150, valueW: 90 });
    assert.equal(L.label.x, RIVER_INSET, "label starts at the inset");
    assert.equal(L.value.x + L.value.w, width - RIVER_INSET, "value ends at the far inset");
    assert.ok(L.label.x + L.label.w <= L.plot.x, "label and plot do not overlap");
    assert.ok(L.plot.x + L.plot.w <= L.value.x, "plot and value do not overlap");
    assert.ok(L.plot.w >= 0);
  }
  const narrow = lanes({ width: 120, labelW: 150, valueW: 90 });
  assert.ok(narrow.plot.w >= 0, "a narrow window never yields a negative plot");
  assert.ok(narrow.plot.x + narrow.plot.w <= narrow.value.x + 1e-9, "narrow lanes still do not overlap");
});

test("row count fits the height: rows never exceed the wanted count, rows never shorter than the minimum, block ends above bottom", () => {
  for (const bottom of [120, 200, 400, 720, 900]) {
    for (const wanted of [0, 1, 3, 11, 40]) {
      const plan = planRows({ top: 48, bottom, wanted });
      assert.ok(plan.rows <= wanted, "no more rows than wanted");
      if (plan.rows > 0) {
        assert.ok(plan.rowH >= RIVER_MIN_ROW, `row ${plan.rowH} below ${RIVER_MIN_ROW}`);
        assert.ok(plan.rowsEnd <= bottom + 1e-9, "rows end inside the bottom");
      }
      assert.ok(plan.rows * plan.rowH <= bottom - plan.rowsTop + 1e-9);
      assert.equal(plan.rowsTop, 48 + RIVER_SUMMARY_H + RIVER_BLOCK_GAP);
      assert.equal(plan.axisY, plan.rowsEnd + RIVER_BLOCK_GAP);
    }
  }
  const tall = planRows({ top: 48, bottom: 900, wanted: 11 });
  assert.equal(tall.rows, 11);
  const short = planRows({ top: 48, bottom: 200, wanted: 11 });
  assert.equal(short.rows, Math.floor((200 - (48 + RIVER_SUMMARY_H + RIVER_BLOCK_GAP)) / RIVER_MIN_ROW));
});

test("rows stack without overlap and each row box is inside the plan", () => {
  const plan = planRows({ top: 48, bottom: 700, wanted: 9 });
  for (let i = 0; i < plan.rows; i++) {
    const b = rowBox(plan, i);
    assert.ok(b.top >= plan.rowsTop - 1e-9 && b.bottom <= plan.rowsEnd + 1e-9);
    if (i > 0) assert.ok(b.top >= rowBox(plan, i - 1).bottom - 1e-9, "rows do not overlap");
  }
});

test("x for a time runs from the plot's left edge to its right edge", () => {
  const plot = { x: 200, w: 800 };
  assert.equal(xAt(0, 5, plot), 200);
  assert.equal(xAt(4, 5, plot), 1000);
  assert.equal(xForTime(100, 100, 10, 5, plot), 200);
  assert.equal(xForTime(140, 100, 10, 5, plot), 1000);
  assert.equal(xAt(0, 1, plot), 600, "one bucket sits in the middle");
  assert.equal(indexAt(1000, 5, plot), 4);
  assert.equal(indexAt(-50, 5, plot), 0, "clamped low");
  assert.equal(indexAt(5000, 5, plot), 4, "clamped high");
});

test("height on the shared scale is linear and clamped", () => {
  assert.equal(heightOf(5, 10, 20), 10);
  assert.equal(heightOf(20, 10, 20), 20, "clamped to the half row");
  assert.equal(heightOf(NaN, 10, 20), 0);
  assert.equal(heightOf(-3, 10, 20), 0);
});

test("a folder row never grows past the cap; the axis follows the rows", () => {
  const tall = planRows({ top: 48, bottom: 900, wanted: 3 });
  assert.equal(tall.rows, 3);
  assert.equal(tall.rowH, RIVER_MAX_ROW, "3 folders in a tall panel: rows fill to the cap");
  assert.equal(RIVER_MAX_ROW, 160);
  assert.equal(tall.axisY, tall.rowsEnd + RIVER_BLOCK_GAP, "axis directly under the last row");
  assert.ok(tall.rowsEnd < 900, "the block sits at the top, not stretched");
});

test("many folders shrink the rows to fit, never below the minimum", () => {
  const many = planRows({ top: 48, bottom: 400, wanted: 40 });
  assert.ok(many.rowH >= RIVER_MIN_ROW && many.rowH <= RIVER_MAX_ROW, `row ${many.rowH}`);
  assert.ok(many.rowsEnd <= 400);
  const crowded = planRows({ top: 48, bottom: 200, wanted: 40 });
  assert.ok(crowded.rowH >= RIVER_MIN_ROW, "minimum holds when the panel is short");
});
