import assert from "node:assert/strict";
import test from "node:test";
import { buildSankey, layoutSankey, stepTween, NOT_ATTRIBUTED } from "../../src/components/charts/viz/flow/sankeyData.ts";
import { appendWindow, capTop, driveOf, dirOf, fmtRate, OTHER } from "../../src/components/charts/viz/flow/shared.ts";
import { laneKeys, markRadius, rainCounts, rainOp, toMarks, trimRing, visibleMarks, fallY, RAIN_MAX_LANES, RAIN_SPAN_MS } from "../../src/components/charts/viz/flow/eventRainData.ts";
import { calendarCells, calendarTakeaway, rowsFromActivity, rowsFromFeed } from "../../src/components/charts/viz/flow/sessionCalendarData.ts";
import { loadShare } from "../../src/components/charts/viz/flow/loadShareData.ts";

const folder = (p, n, hr, hw, pr = [], uo) => ({ p, n, f: false, a: 1, hr, hw, rb: 0, wb: 0, ro: 0, wo: 0, dl: 0, rn: 0, lt: 0, pr, ...(uo ? { uo } : {}) });
const drive = (letter, kids) => ({ p: letter, n: letter, f: false, a: 1, hr: 0, hw: 0, rb: 0, wb: 0, ro: 0, wo: 0, dl: 0, rn: 0, lt: 0, pr: [], c: kids });
const root = (drives) => ({ p: "", n: "This PC", f: false, a: 1, hr: 0, hw: 0, rb: 0, wb: 0, ro: 0, wo: 0, dl: 0, rn: 0, lt: 0, pr: [], c: drives });

test("drive letter, direction and rate text helpers", () => {
  assert.equal(driveOf("e:\\Data\\a.bin"), "E:");
  assert.equal(driveOf("\\\\server\\share"), null);
  assert.equal(dirOf("read"), "r");
  assert.equal(dirOf("write", "async_write"), "w");
  assert.equal(dirOf("create"), null);
  assert.equal(fmtRate(Number.NaN), "n/a");
  assert.equal(fmtRate(1500), "1.5 KB/s");
});

test("capTop keeps the top N and folds the rest into one bucket", () => {
  const out = capTop([5, 1, 9, 3], (x) => x, 2, (rest) => rest.reduce((a, b) => a + b, 0));
  assert.deepEqual(out, [9, 5, 4]);
  assert.deepEqual(capTop([1, 2], (x) => x, 3, () => -1), [2, 1]);
});

test("sankey conserves rates: each folder's read and write split sums to its heat", () => {
  const tree = root([
    drive("E:", [
      folder("E:\\A", "A", 100, 40, [["x", 300, 0], ["y", 100, 0]]),
      folder("E:\\B", "B", 0, 50, []),
    ]),
  ]);
  const m = buildSankey(tree);
  const into = (id, dir) => m.links.filter((l) => l.to === id && l.dir === dir).reduce((s, l) => s + l.bps, 0);
  assert.ok(Math.abs(into("f:E:\\A", "r") - 100) < 1e-9);
  const px = m.links.find((l) => l.from === "p:x" && l.to === "f:E:\\A" && l.dir === "r");
  assert.ok(Math.abs(px.bps - 75) < 1e-9, "x gets 3/4 of the read rate by its recorded bytes");
  assert.ok(m.links.some((l) => l.from === `p:${NOT_ATTRIBUTED}` && l.to === "f:E:\\B" && l.dir === "w" && l.bps === 50), "rate with no attributed bytes goes to not attributed");
  assert.match(m.takeaway, /E:/);
});

test("sankey caps folders to N with an Other bucket per drive and keeps unknown ops out of widths", () => {
  const kids = [];
  for (let i = 0; i < 8; i++) kids.push(folder(`E:\\F${i}`, `F${i}`, 10 + i, 0, [["p", 10 + i, 0]], i === 0 ? 3 : 0));
  const m = buildSankey(root([drive("E:", kids)]), { folders: 6 });
  const folders = m.nodes.filter((n) => n.col === 1);
  assert.equal(folders.length, 7);
  assert.ok(folders.some((n) => n.label.startsWith(OTHER)));
  assert.equal(m.unknownOps, 3);
  const widths = m.links.filter((l) => l.to === "d:E:").reduce((s, l) => s + l.bps, 0);
  assert.equal(widths, kids.reduce((s, f) => s + f.hr + f.hw, 0), "unknown ops add nothing to the width");
});

test("sankey layout: one scale for all columns, read above write, nodes inside the box", () => {
  const m = buildSankey(root([drive("E:", [folder("E:\\A", "A", 100, 40, [["x", 1, 1]])])]));
  const g = layoutSankey(m, 1000, 500);
  assert.ok(g.scale > 0);
  for (const n of g.nodes) assert.ok(n.y >= 0 && n.y + n.h <= 500 + 1e-6, `${n.id} inside`);
  for (const l of g.links) assert.ok(Math.abs(l.w - l.bps * g.scale) < 1e-9);
  assert.match(g.links[0].d, /^M/);
});

test("stepTween moves toward targets and settles exactly", () => {
  let s = new Map([["a", 0]]);
  let moving = true;
  let guard = 0;
  while (moving && guard++ < 200) ({ next: s, moving } = stepTween(s, new Map([["a", 100]]), 0.25));
  assert.equal(s.get("a"), 100);
  assert.equal(moving, false);
});

test("rain: unknown-byte rows are outlined (no bytes), log radius, unknown ops skipped", () => {
  const feed = [
    { t: 1000, pr: "a", op: "read", p: "E:\\x\\f1", b: 4096 },
    { t: 1100, pr: "a", op: "write", p: "E:\\x\\f2", b: 0, bytes_unknown: true },
    { t: 1200, pr: "a", op: "create", p: "E:\\x\\f3", b: 0 },
    { t: 1300, pr: "a", op: "mystery", p: "E:\\x\\f4", b: 9 },
  ];
  const marks = toMarks(feed, "drive");
  assert.equal(marks.length, 3, "unrecognised op is dropped");
  assert.equal(marks[0].bytes, 4096);
  assert.equal(marks[1].unknown, true);
  assert.equal(marks[1].bytes, null, "unknown bytes are never a measured size");
  assert.deepEqual(rainCounts(marks), { measured: 1, unknown: 1, noBytes: 1 });
  assert.ok(markRadius(1e9) > markRadius(4096));
  assert.equal(markRadius(null), 1.5);
  assert.equal(rainOp({ op: "delete" }), "delete");
});

test("rain: window is the last 60 s; ring keeps 2 min; folder lanes capped", () => {
  const marks = [{ t: 0, lane: "a", op: "read", bytes: 1, unknown: false }, { t: 50_000, lane: "a", op: "read", bytes: 1, unknown: false }];
  assert.equal(visibleMarks(marks, 45_000).length, 1);
  assert.equal(visibleMarks(marks, 60_000).length, 2);
  assert.equal(fallY(60_000 - RAIN_SPAN_MS, 60_000), 0);
  assert.equal(trimRing(marks, 200_000).length, 0);
  const feed = [];
  for (let i = 0; i < RAIN_MAX_LANES + 2; i++) feed.push({ t: i, pr: "a", op: "read", p: `E:\\d${i}\\f` });
  const lanes = new Set(laneKeys(feed, "folder").values());
  assert.ok(lanes.size <= RAIN_MAX_LANES + 1);
  assert.ok(lanes.has(OTHER));
});

test("calendar: before the session is a gap; unknown ops counted apart from bytes", () => {
  const rows = [
    { t: 5 * 60_000 + 1000, drive: "E:", read: 500, write: 0, unknown: 0 },
    { t: 5 * 60_000 + 2000, drive: "E:", read: 0, write: 0, unknown: 2 },
  ];
  const endT = 10 * 60_000;
  const { cells, maxBytes, totalUnknown, starts } = calendarCells(rows, ["E:"], endT, 3 * 60_000, 60);
  assert.equal(starts.length, 60);
  const before = cells.find((c) => c.t === starts[0]);
  assert.equal(before.status, "before");
  const hit = cells.find((c) => c.t === 5 * 60_000);
  assert.equal(hit.status, "data");
  assert.equal(hit.read, 500);
  assert.equal(maxBytes, 500);
  assert.equal(totalUnknown, 2);
  assert.match(calendarTakeaway(cells, totalUnknown), /Busiest minute/);
});

test("calendar rows from feed and activity", () => {
  const r = rowsFromFeed([{ t: 1, pr: "a", op: "read", p: "E:\\a", b: 10 }, { t: 2, pr: "a", op: "write", p: "E:\\a", b: 0, bytes_unknown: true }, { t: 3, pr: "a", op: "rename", p: "E:\\a", b: 0 }]);
  assert.equal(r.length, 2);
  assert.equal(r[0].read, 10);
  assert.equal(r[1].unknown, 1);
  const a = rowsFromActivity([{ sec: 2, path: "D:\\x", proc_name: "p", category: "mmap_write", source: "fanotify", bytes: 8, ops: 1, unknown_ops: 0 }]);
  assert.equal(a[0].t, 2000);
  assert.equal(a[0].write, 8);
});

test("load share: gaps are null, unknown-only buckets have no shares, shares sum to 1", () => {
  const s = [
    { t: 0, drive: "E:", prog: "a", bytes: 300, unknown: false },
    { t: 10, drive: "E:", prog: "b", bytes: 100, unknown: false },
    { t: 1500, drive: "E:", prog: "a", bytes: null, unknown: true },
  ];
  const out = loadShare(s, "E:", 0, 3000, 1000, 6);
  assert.equal(out.buckets[2], null, "empty second is a gap");
  assert.equal(out.buckets[0].parts[0].prog, "a");
  assert.ok(Math.abs(out.buckets[0].parts.reduce((x, p) => x + p.share, 0) - 1) < 1e-9);
  assert.equal(out.buckets[1].known, 0);
  assert.equal(out.buckets[1].unknownOps, 1);
  assert.match(out.takeaway, /a is 75%/);
});

test("live rolling window drops rows older than the window and keeps the boundary row", () => {
  const now = 1_000_000;
  const keep = 10_000;
  const prev = [{ t: now - 20_000, n: "old" }, { t: now - 9_000, n: "kept" }];
  const fresh = [{ t: now - keep, n: "boundary" }, { t: now, n: "new" }, { t: now - keep - 1, n: "stale" }];
  const out = appendWindow(prev, fresh, now, keep);
  assert.deepEqual(out.map((r) => r.n), ["kept", "boundary", "new"]);
  assert.deepEqual(appendWindow([], [], now, keep), []);
  // A window that has aged out completely leaves nothing behind, even with no fresh rows.
  assert.deepEqual(appendWindow(prev, [], now + 60_000, keep), []);
});

// The drawing height follows the node count: many programs grow the height (no squeezed nodes, nothing outside the
// drawing), and a few keep the requested height.
test("the sankey height grows with the node count and every column fits inside it", () => {
  const prog = (i) => ({ id: `p:prog${i}`, label: `prog${i}.exe`, col: 0, bps: 0 });
  const mk = (n) => {
    const nodes = [...Array.from({ length: n }, (_, i) => prog(i)), { id: "f:E:\\data", label: "data", col: 1, bps: 0 }, { id: "d:E:", label: "E:", col: 2, bps: 0 }];
    const links = [];
    for (let i = 0; i < n; i++) {
      links.push({ id: `l${i}`, from: `p:prog${i}`, to: "f:E:\\data", bps: 100 + i, dir: "r" });
    }
    links.push({ id: "lf", from: "f:E:\\data", to: "d:E:", bps: 5000, dir: "r" });
    return { nodes, links, unknownOps: 0, folderCount: 1, takeaway: "" };
  };
  const few = layoutSankey(mk(4), 1000, 520);
  assert.equal(few.height, 520, "a few nodes keep the requested height");
  const many = layoutSankey(mk(40), 1000, 520);
  assert.ok(many.height > 520, `40 programs grow the drawing (height ${many.height})`);
  const col0 = many.nodes.filter((n) => n.col === 0).sort((a, b) => a.y - b.y);
  for (const n of col0) assert.ok(n.h >= 12 - 1e-9, "every drawn node is at least 12 px tall");
  for (let i = 1; i < col0.length; i++) assert.ok(col0[i].y >= col0[i - 1].y + col0[i - 1].h - 1e-6, "column nodes do not overlap");
  const last = col0[col0.length - 1];
  assert.ok(last.y + last.h <= many.height + 1e-6, "the last node is inside the drawing");
});
