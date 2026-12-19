import { test } from "node:test";
import * as THREE from "three";
import assert from "node:assert/strict";
import { hierarchy, treemap, treemapSquarify } from "d3-hierarchy";
import {
  LABEL_CAP,
  LABEL_GAP_MS,
  TREE_PX,
  arcPoints,
  contentOpacity,
  contentsShown,
  easeOpen,
  fitText,
  folderThickness,
  FOLDER_TAB,
  LID_TOP,
  STAND_FILL,
  STAND_CHILD_FILL,
  contentsRange,
  mapContentsDepth,
  smallestFittingScale,
  STAND_ASPECT,
  STAND_MAX_H,
  folderStance,
  LID_OPEN_RAD,
  lidAlpha,
  homeScale,
  statFrontHeight,
  INK_ON_DARK,
  INK_ON_LIGHT,
  contrastRatio,
  fitStat,
  folderParts,
  inkFor,
  labelDue,
  layoutTree,
  PAD_RATE_MS,
  pickLabels,
  pickVisibleLabels,
  LABEL_COVER_MAX,
  LABEL_GAP_PX,
  rollingRate,
  pushSample,
  ribbonWidth,
  ribbonStrip,
  weightOf,
  ownerOf,
  planBuckets,
  doubleClickAction,
  activateKind,
} from "../../src/components/folder3d.ts";
import { MAP_HEADER, MAP_PAD, MAP_RATIO, floorShares } from "../../src/components/treemapLayout.ts";

const inside = (r, w, h) => r.x0 >= -1e-6 && r.y0 >= -1e-6 && r.x1 <= w + 1e-6 && r.y1 <= h + 1e-6;
const leaf = (p, a) => ({ p, n: p.split("\\").pop(), f: true, a, hr: 0, hw: 0, rb: 0, wb: 0, ro: 0, wo: 0, dl: 0, rn: 0, lt: 0, pr: [] });
const folder = (p, c) => ({ p, n: p.split("\\").pop(), f: false, a: 0, c, hr: 0, hw: 0, rb: 0, wb: 0, ro: 0, wo: 0, dl: 0, rn: 0, lt: 0, pr: [] });
const sample = () =>
  folder("E:\\x", [
    folder("E:\\x\\big", [leaf("E:\\x\\big\\a", 500), leaf("E:\\x\\big\\b", 300), leaf("E:\\x\\big\\c", 40), leaf("E:\\x\\big\\d", 10)]),
    folder("E:\\x\\mid", [leaf("E:\\x\\mid\\e", 200), leaf("E:\\x\\mid\\f", 150)]),
    leaf("E:\\x\\small", 60),
    leaf("E:\\x\\tiny", 3),
    leaf("E:\\x\\none", 0),
  ]);

/** The 2D Map laid out with its own settings (MapView: squarify 1.25, pads 4, header 20 on top tiles, rounded). */
function mapLayout(root, W, H) {
  const h = hierarchy(root, (d) => (d.c && d.c.length ? d.c : undefined))
    .sum((d) => (d.c && d.c.length ? 0 : Math.max(d.a || 0, 0)))
    .sort((a, b) => (b.value ?? 0) - (a.value ?? 0));
  return treemap()
    .size([W, H])
    .tile(treemapSquarify.ratio(1.25))
    .paddingInner(4)
    .paddingOuter(4)
    .paddingTop((d) => (d.depth === 1 && d.children ? 20 : 4))
    .round(true)(h);
}

test("the shared treemap settings are the 2D Map's numbers", () => {
  assert.equal(MAP_RATIO, 1.25);
  assert.equal(MAP_PAD, 4);
  assert.equal(MAP_HEADER, 20);
});

test("3D layout matches the 2D Map's tiles on the same canvas, node for node", () => {
  const root = sample();
  const W = 72 * TREE_PX;
  const H = 52 * TREE_PX;
  const got = layoutTree(root, W, H);
  const want = mapLayout(root, W, H);
  let checked = 0;
  want.each((d) => {
    if (d.depth === 0 && d.children) return;
    if (!(d.value > 0)) return;
    const r = got.get(d.data);
    assert.ok(r, `no 3D rect for ${d.data.p}`);
    for (const [a, b] of [[r.x0, d.x0], [r.y0, d.y0], [r.x1, d.x1], [r.y1, d.y1]]) {
      assert.ok(Math.abs(a - b) < 1e-9, `${d.data.p}: 3D ${a} vs 2D ${b}`);
    }
    checked++;
  });
  assert.ok(checked >= 8, `only ${checked} nodes compared`);
});

test("top-level plots tile the board: each inside it, none overlapping, a zero-byte folder gets no plot", () => {
  const root = sample();
  const W = 72 * TREE_PX;
  const H = 52 * TREE_PX;
  const rects = layoutTree(root, W, H);
  const tops = root.c.filter((n) => rects.has(n)).map((n) => rects.get(n));
  assert.equal(rects.has(root.c[4]), false, "a zero-byte item outside a This PC drive list gets no plot");
  for (const r of tops) assert.ok(inside(r, W, H), "plot leaves the board");
  for (let i = 0; i < tops.length; i++) {
    for (let j = i + 1; j < tops.length; j++) {
      const a = tops[i];
      const b = tops[j];
      const apart = a.x1 <= b.x0 + 1e-6 || b.x1 <= a.x0 + 1e-6 || a.y1 <= b.y0 + 1e-6 || b.y1 <= a.y0 + 1e-6;
      assert.ok(apart, "two plots overlap");
    }
  }
});

test("a larger value gets a larger plot (same as the 2D Map's size rule)", () => {
  const root = folder("E:\\two", [leaf("E:\\two\\a", 800), leaf("E:\\two\\b", 100)]);
  const rects = layoutTree(root, 400, 300);
  const area = (r) => (r.x1 - r.x0) * (r.y1 - r.y0);
  assert.ok(area(rects.get(root.c[0])) > area(rects.get(root.c[1])) * 4);
});

test("children sit inside their folder's plot, below the header strip on top-level tiles", () => {
  const root = sample();
  const rects = layoutTree(root, 720, 520);
  const big = root.c[0];
  const outer = rects.get(big);
  for (const k of big.c) {
    const r = rects.get(k);
    if (!r) continue;
    assert.ok(r.x0 >= outer.x0 - 1e-6 && r.x1 <= outer.x1 + 1e-6, "child x leaves its folder");
    assert.ok(r.y0 >= outer.y0 + MAP_HEADER - 1e-6, "child starts inside the header strip");
    assert.ok(r.y1 <= outer.y1 + 1e-6, "child y leaves its folder");
  }
});

test("This PC floor lifts a quiet drive to a readable share and keeps the order", () => {
  const out = floorShares([1000, 900, 2], 0.15);
  const total = out.reduce((a, b) => a + b, 0);
  assert.ok(out[2] >= 0.14 * total, `quiet drive share ${out[2] / total}`);
  assert.ok(out[0] > out[1] && out[1] > out[2], "order kept");
  assert.deepEqual(floorShares([5]), [5], "a single value is left alone");
  const drives = folder("", [leaf("C:", 1000), leaf("D:", 900), leaf("E:", 0)]);
  const rects = layoutTree(drives, 720, 520);
  assert.ok(rects.has(drives.c[2]), "at This PC a zero-byte drive keeps a tile");
});

test("contents fade with the open amount: 0 closed, 1 open, nested folders multiply", () => {
  assert.equal(contentOpacity(0), 0);
  assert.equal(contentOpacity(1), 1);
  assert.equal(contentOpacity(0.5), 0.5);
  assert.equal(contentOpacity(0.5, 0.5), 0.25, "a folder inside a half-open folder fades with both");
  assert.equal(contentOpacity(2), 1, "open amount is clamped");
  let prev = -1;
  for (let v = 0; v <= 1.0001; v += 0.05) {
    const o = contentOpacity(v);
    assert.ok(o >= prev - 1e-12, "opacity must not fall while opening");
    prev = o;
  }
});

test("closed folder contents are hidden; any opening shows them", () => {
  assert.equal(contentsShown(0), false);
  assert.equal(contentsShown(0.01), false);
  assert.equal(contentsShown(0.3), true);
  assert.equal(contentsShown(1), true);
});

test("label redraw: first draw is immediate, same text never redraws, a change waits one second", () => {
  assert.equal(LABEL_GAP_MS, 1000);
  const fresh = { text: null, at: 0 };
  assert.equal(labelDue(fresh, "12 GB", 5000), true, "first draw is immediate");
  const drawn = { text: "12 GB", at: 5000 };
  assert.equal(labelDue(drawn, "12 GB", 9000), false, "unchanged text is never redrawn");
  assert.equal(labelDue(drawn, "13 GB", 5400), false, "a change inside one second waits");
  assert.equal(labelDue(drawn, "13 GB", 5999), false);
  assert.equal(labelDue(drawn, "13 GB", 6000), true, "a change after one second is drawn");
});

test("long label text is cut with an ellipsis until it fits; an ellipsis that cannot fit gives nothing", () => {
  const measure = (s) => s.length * 10;
  assert.equal(fitText("short", 100, measure), "short");
  const cut = fitText("a very long folder name", 100, measure);
  assert.ok(cut.endsWith("\u2026"), cut);
  assert.ok(measure(cut) <= 100, "cut text fits");
  assert.equal(fitText("abc", 5, measure), "", "not even the ellipsis fits");
});

test("easing opens toward the target, monotonic, and lands exactly on it", () => {
  let v = 0;
  let prev = v;
  for (let i = 0; i < 400; i++) {
    v = easeOpen(v, 1, 1 / 60);
    assert.ok(v >= prev - 1e-12, "open amount went backwards");
    assert.ok(v <= 1 + 1e-12);
    prev = v;
  }
  assert.equal(v, 1, "should settle on exactly 1");
  let c = 1;
  for (let i = 0; i < 400; i++) c = easeOpen(c, 0, 1 / 60);
  assert.equal(c, 0, "should settle on exactly 0");
  assert.equal(easeOpen(0.5, 0.5, 1), 0.5, "already at target stays put");
  assert.equal(easeOpen(0, 7, 0.1) <= 1, true, "targets are clamped to 0..1");
});

test("easing is frame-rate independent (one second at 60 fps and at 10 fps land close)", () => {
  let a = 0;
  for (let i = 0; i < 60; i++) a = easeOpen(a, 1, 1 / 60);
  let b = 0;
  for (let i = 0; i < 10; i++) b = easeOpen(b, 1, 1 / 10);
  assert.ok(Math.abs(a - b) < 0.02, `60fps ${a} vs 10fps ${b}`);
});

test("labels are capped at about 150 and go to the largest folders", () => {
  assert.equal(LABEL_CAP, 150);
  const sizes = Array.from({ length: 400 }, (_, i) => 400 - i);
  const picked = pickLabels(sizes);
  assert.equal(picked.size, 150);
  assert.ok(picked.has(0) && picked.has(149) && !picked.has(150), "largest 150 are the ones kept");
  assert.equal(pickLabels([0, 0, 5]).size, 1, "zero-size folders never get a label");
});

test("folder weight is the sum of its leaves", () => {
  const n = { p: "E:\\x", n: "x", f: false, a: 0, hr: 0, hw: 0, rb: 0, wb: 0, ro: 0, wo: 0, dl: 0, rn: 0, lt: 0, pr: [],
    c: [{ p: "E:\\x\\a", n: "a", f: true, a: 30, hr: 0, hw: 0, rb: 0, wb: 0, ro: 0, wo: 0, dl: 0, rn: 0, lt: 0, pr: [] },
        { p: "E:\\x\\b", n: "b", f: true, a: 70, hr: 0, hw: 0, rb: 0, wb: 0, ro: 0, wo: 0, dl: 0, rn: 0, lt: 0, pr: [] }] };
  assert.equal(weightOf(n), 100);
});

test("folder thickness grows with data and stays within its cap", () => {
  const small = folderThickness(10, 1e9, 10, 8);
  const big = folderThickness(1e9, 1e9, 10, 8);
  assert.ok(big > small, "more data moved, thicker paper");
  assert.ok(big <= 0.09 * 8 + 1e-9, "capped to a tenth of the folder's short side");
  assert.ok(folderThickness(0, 1e9, 10, 8) > 0, "an empty folder still has a cover-width stack");
});

test("folder thickness is monotonic in size and never exceeds the cap", () => {
  let prev = -1;
  for (const s of [0, 1, 10, 1e3, 1e5, 1e7, 1e9]) {
    const t = folderThickness(s, 1e9, 6, 4);
    assert.ok(t >= prev - 1e-12, `size ${s} is not thinner than the one before`);
    assert.ok(t <= 0.09 * 4 + 1e-9, `size ${s} stays under the cap`);
    prev = t;
  }
  assert.ok(folderThickness(1, 1, 1000, 1000) <= 0.09 * 1000 + 1e-9);
});


test("ribbon strip has two vertices per point and two triangles per segment", () => {
  const pts = arcPoints({ x: 0, y: 1, z: 0 }, { x: 10, y: 0, z: 4 }, 3, 12);
  assert.equal(pts.length, 12);
  const { positions, indices } = ribbonStrip(pts, new Array(12).fill(0.5));
  assert.equal(positions.length, 12 * 6);
  assert.equal(indices.length, 11 * 6);
  assert.ok(Array.from(indices).every((i) => i < 24));
  assert.equal(ribbonStrip([pts[0]], [1]).indices.length, 0, "one point makes no ribbon");
});

test("arc starts and ends on its two anchors", () => {
  const a = { x: -4, y: 0.5, z: 2 };
  const b = { x: 6, y: 0.3, z: -3 };
  const pts = arcPoints(a, b, 2, 9);
  assert.deepEqual(pts[0], a);
  assert.deepEqual(pts[8], b);
  assert.ok(pts[4].y > Math.max(a.y, b.y), "the middle is lifted above both ends");
});

test("folder geometry: an upright cover with its tab on the left top, a lid hinged on its bottom edge, a sheet of paper on the floor", () => {
  const p = folderParts();
  assert.equal(folderParts(), p, "geometry is built once and shared");
  p.cover.computeBoundingBox();
  const c = p.cover.boundingBox;
  assert.ok(Math.abs(c.min.x + 0.5) < 1e-6 && Math.abs(c.max.x - 0.5) < 1e-6, "cover is one tile width wide");
  assert.ok(Math.abs(c.min.y) < 1e-6 && Math.abs(c.max.y - 1) < 1e-6, "cover stands from y=0 to the tab top (y=1)");
  assert.ok(Math.abs(c.min.z) < 1e-6 && Math.abs(c.max.z - 1) < 1e-6, "cover is one unit thick, towards the front");
  p.lid.computeBoundingBox();
  const l = p.lid.boundingBox;
  assert.ok(Math.abs(l.min.y) < 1e-6, "lid starts at its hinge (y=0, the bottom edge)");
  assert.ok(Math.abs(l.max.y - LID_TOP) < 1e-6, "lid stops short of the tab");
  assert.ok(l.max.x < 0.5 && l.min.x > -0.5, "lid is inset from the cover's sides, so the cover shows as a margin");
  assert.ok(FOLDER_TAB > 0 && LID_TOP < 1 && LID_TOP > 0.5, "the tab rises above the lid");
  p.sheet.computeBoundingBox();
  assert.ok(Math.abs(p.sheet.boundingBox.min.y) < 1e-6 && Math.abs(p.sheet.boundingBox.max.y - 1) < 1e-6, "a sheet of paper is one unit thick, on y=0");
});

test("labels: the busiest win, overlapping ones are hidden, labels behind the camera never show", () => {
  const box = (x, y, prio, front = true) => ({ x, y, w: 120, h: 30, prio, front });
  const items = [box(100, 100, 5), box(110, 105, 9), box(500, 100, 1), box(100, 100, 7, false), box(300, 100, 3)];
  const shown = pickVisibleLabels(items);
  assert.ok(shown.has(1), "the busiest of the overlapping pair is kept");
  assert.ok(!shown.has(0), "the overlapping quieter label is hidden");
  assert.ok(shown.has(2) && shown.has(4), "separated labels are kept");
  assert.ok(!shown.has(3), "a label behind the camera is never shown");
  const kept = [...shown].map((i) => items[i]);
  for (let i = 0; i < kept.length; i++) {
    for (let j = i + 1; j < kept.length; j++) {
      const a = kept[i];
      const b = kept[j];
      const clash = Math.abs(a.x - b.x) < (a.w + b.w) / 2 && Math.abs(a.y - b.y) < (a.h + b.h) / 2;
      assert.ok(!clash, "two shown labels overlap");
    }
  }
});



test("label ink meets 4.5:1 on the palette panels in both themes", () => {
  // Panel colours are stops of the speed ramp in src/format.ts (RAMP_DARK / RAMP_LIGHT).
  const panels = {
    darkTeal: [6, 182, 212],
    darkRed: [239, 68, 68],
    darkYellow: [250, 204, 21],
    lightTeal: [8, 145, 178],
    lightRed: [220, 38, 38],
    lightYellow: [202, 138, 4],
  };
  for (const [name, c] of Object.entries(panels)) {
    const { ink, ratio } = inkFor(c);
    assert.ok(ratio >= 4.5, `${name} ink ratio ${ratio.toFixed(2)} is under 4.5`);
    assert.ok(ink === INK_ON_DARK || ink === INK_ON_LIGHT, `${name} ink is one of the app text tokens`);
  }
});

test("contrast ratio follows WCAG (black on white is 21)", () => {
  assert.ok(Math.abs(contrastRatio([0, 0, 0], [255, 255, 255]) - 21) < 1e-9);
  assert.ok(Math.abs(contrastRatio([10, 20, 30], [10, 20, 30]) - 1) < 1e-9);
});

test("3D top-level folders have equal back and side insets (the 2D header band is not used in 3D)", () => {
  const root = folder("E:\\x", [
    folder("E:\\x\\big", [leaf("a", 500), leaf("b", 300), leaf("c", 40), leaf("d", 10)]),
    folder("E:\\x\\mid", [leaf("e", 200), leaf("f", 150)]),
    folder("E:\\x\\small", [leaf("g", 60), leaf("h", 30), leaf("i", 5)]),
  ]);
  const m = layoutTree(root, 300, 200, MAP_PAD);
  for (const f of root.c) {
    const fr = m.get(f);
    const kids = f.c.map((k) => m.get(k));
    const back = Math.min(...kids.map((k) => k.y0)) - fr.y0;
    const left = Math.min(...kids.map((k) => k.x0)) - fr.x0;
    const right = fr.x1 - Math.max(...kids.map((k) => k.x1));
    assert.ok(Math.abs(back - left) < 1e-6 && Math.abs(back - right) < 1e-6, `${f.p}: back ${back} left ${left} right ${right}`);
  }
});

test("a number label is never cut: the font shrinks first, then the unit goes, never an ellipsis", () => {
  // Every character is 10 px at scale 1; the font scales the width with it.
  const measureAt = (scale) => (t) => t.length * 10 * scale;
  const scales = [1, 0.9, 0.8, 0.7, 0.6];
  const cands = ["410 MB/s", "410 MB"];
  // Fits whole at a smaller size: the unit stays, the font shrinks.
  const shrunk = fitStat(cands, 60, measureAt, scales);
  assert.equal(shrunk.text, "410 MB/s");
  assert.ok(shrunk.scale < 1 && shrunk.scale >= 0.6, "font shrank but not below the floor");
  // Too narrow for the full form even at the floor: the shorter form, whole.
  const dropped = fitStat(cands, 40, measureAt, scales);
  assert.equal(dropped.text, "410 MB");
  assert.ok(!dropped.text.includes("…"));
  // Nothing fits: left off entirely rather than cut.
  const none = fitStat(["12345678901234567890"], 30, measureAt, scales);
  assert.equal(none.text, "");
});

test("fitStat never returns a cut number: the result is always one of the candidates, whole", () => {
  const measureAt = (scale) => (t) => t.length * 9 * scale;
  const values = ["3.4 MB", "410 MB", "1.7 GB", "12.3 KB", "999 B"];
  for (const v of values) {
    for (let w = 5; w <= 120; w += 3) {
      const r = fitStat([v + "/s", v], w, measureAt, [1, 0.9, 0.8, 0.7, 0.6]);
      assert.ok(r.text === "" || r.text === v || r.text === v + "/s", `${v} at ${w}: got "${r.text}"`);
      assert.ok(!r.text.includes("…"), `${v} at ${w} ellipsized`);
    }
  }
});

test("an open lid swings to 110 degrees about its bottom hinge and fades out from 60 degrees, hidden at open", () => {
  assert.ok(Math.abs(LID_OPEN_RAD - (110 * Math.PI) / 180) < 1e-9, "open: 110 degrees");
  // A unit lid standing on its hinge: its top edge sits at (0, cos, sin) after a rotation of `angle` about x.
  const tip = (a) => ({ y: Math.cos(a), z: Math.sin(a) });
  assert.ok(Math.abs(tip(0).y - 1) < 1e-9 && Math.abs(tip(0).z) < 1e-9, "closed: standing upright");
  assert.ok(tip(LID_OPEN_RAD).z > 0, "open: the lid leans toward the viewer (front, +z)");
  assert.equal(lidAlpha(0), 1, "closed: fully drawn");
  assert.equal(lidAlpha(60 / 110), 1, "60 degrees: still fully drawn");
  assert.ok(Math.abs(lidAlpha(85 / 110) - 0.5) < 0.01, "85 degrees: halfway");
  assert.equal(lidAlpha(1), 0, "open: not drawn");
  let prev = 1;
  for (let i = 1; i <= 20; i++) {
    const a = lidAlpha(i / 20);
    assert.ok(a <= prev + 1e-12, "the fade never goes back up as the lid opens");
    prev = a;
  }
});

test("upright stance: the back cover stands inside its tile, the stack stays inside the depth, and taller plates are capped", () => {
  for (const [w, d] of [[10, 6], [4, 9], [30, 20], [1.2, 0.8], [72, 52]]) {
    for (const paper of [0, 0.05, 0.2]) {
      const st = folderStance(w, d, paper);
      assert.ok(st.plateW > 0 && st.plateW <= w, `plate ${st.plateW} fits width ${w}`);
      assert.ok(st.plateH > 0 && st.plateH <= STAND_MAX_H + 1e-9, `plate height ${st.plateH} is capped`);
      assert.ok(st.plateW <= STAND_ASPECT * st.plateH + 1e-9, "a standing folder is never wider than its aspect allows (no strips)");
      assert.ok(st.plateH <= STAND_FILL * Math.min(w, d) + 1e-9, "plate is no taller than the tile's short side allows");
      assert.ok(st.plateZ >= -d / 2 && st.lidZ + st.cover <= d / 2, `the stack (${st.plateZ} to ${st.lidZ + st.cover}) stays in depth ${d}`);
    }
  }
  const a = folderStance(10, 10, 0.1);
  const b = folderStance(20, 20, 0.1);
  assert.ok(b.plateH >= a.plateH, "a bigger tile stands a taller folder, up to the cap");
  assert.equal(folderStance(40, 40, 0).plateH, STAND_MAX_H, "very big tiles stop at the cap");
});

test("the front stat is at most 40% of the lid's short side", () => {
  for (const sh of [0.5, 2, 8]) {
    const h = statFrontHeight(sh);
    assert.ok(h * 0.6 <= 0.4 * sh + 1e-9, `stat em ${h * 0.6} is at most 40% of short side ${sh}`);
    assert.ok(h > 0);
  }
});

test("the home camera backs off just enough that every footprint, with its margin, fits", () => {
  assert.equal(homeScale(10, 10, 20, 20), 1, "inside the base view: no change");
  assert.equal(homeScale(40, 10, 20, 20), 2, "wider than the base: scale by the wider ratio");
  assert.equal(homeScale(10, 50, 20, 20), 2.5, "deeper than the base: scale by the deeper ratio");
  assert.equal(homeScale(10, 10, 0, 0), 1, "no base: no change, never a divide by zero");
});

test("instance buckets: hidden instances are in neither, faded ones apart, instance order kept", () => {
  const p = planBuckets([
    { visible: true, sticky: false },
    { visible: false, sticky: true },
    { visible: true, sticky: true },
    { visible: true, sticky: false },
  ]);
  assert.deepEqual(p.opaque, [0, 3]);
  assert.deepEqual(p.faded, [2]);
});

test("instance buckets: an instance at fade 0 is not drawn, even when it is sticky", () => {
  const p = planBuckets([
    { visible: true, sticky: true, fade: 0 },
    { visible: true, sticky: true, fade: 0.5 },
    { visible: true, sticky: false, fade: 1 },
  ]);
  assert.deepEqual(p.opaque, [2]);
  assert.deepEqual(p.faded, [1]);
});

test("picking an instance returns the folder that owns its slot, and a hidden instance is not hit", () => {
  // Four instances along x at 0, 3, 6, 9. Instance 1 is hidden; instance 2 has faded.
  const states = [
    { visible: true, sticky: false },
    { visible: false, sticky: false },
    { visible: true, sticky: true },
    { visible: true, sticky: false },
  ];
  const names = ["A", "B", "C", "D"];
  const plan = planBuckets(states);
  const geo = new THREE.BoxGeometry(1, 1, 1);
  const opaque = new THREE.InstancedMesh(geo, new THREE.MeshBasicMaterial(), states.length);
  const faded = new THREE.InstancedMesh(geo, new THREE.MeshBasicMaterial(), states.length);
  const owners = new Map([
    [opaque, []],
    [faded, []],
  ]);
  const fill = (mesh, slots, list) => {
    slots.forEach((i, k) => {
      mesh.setMatrixAt(k, new THREE.Matrix4().makeTranslation(i * 3, 0, 0));
      list[k] = names[i];
    });
    mesh.count = slots.length;
    mesh.boundingSphere = new THREE.Sphere(new THREE.Vector3(), 1e9);
  };
  fill(opaque, plan.opaque, owners.get(opaque));
  fill(faded, plan.faded, owners.get(faded));
  const ray = new THREE.Raycaster();
  const at = (x) => {
    ray.set(new THREE.Vector3(x, 0, 5), new THREE.Vector3(0, 0, -1));
    // A box face is two triangles, so a hit can repeat: the owners are compared as a set.
    return [...new Set(ray.intersectObjects([opaque, faded], false).map((h) => ownerOf(h, owners)))];
  };
  assert.deepEqual(at(0), ["A"]);
  assert.deepEqual(at(3), []);
  assert.deepEqual(at(6), ["C"]);
  assert.deepEqual(at(9), ["D"]);
  assert.equal(ownerOf({ object: opaque }, owners), undefined);
});

test("double-click on the 3D map: a folder goes in, a file opens, the floor or the viewed folder goes up, a pad does nothing", () => {
  const folderRec = { rec: { node: { p: "C:\\ProgramData", f: false } } };
  const fileRec = { rec: { node: { p: "C:\\a.txt", f: true } } };
  // The pick's path is the rec's node path: the folder entered is the one under the pointer.
  assert.deepEqual(doubleClickAction(folderRec, "C:"), { kind: "enter", path: "C:\\ProgramData" });
  assert.deepEqual(doubleClickAction(fileRec, "C:"), { kind: "open", path: "C:\\a.txt" });
  assert.deepEqual(doubleClickAction(null, "C:"), { kind: "up" });
  assert.deepEqual(doubleClickAction({ pad: "CPU" }, "C:"), { kind: "none" });
  // Double-clicking the folder already in view goes up, as the 2D map does.
  assert.deepEqual(doubleClickAction({ rec: { node: { p: "C:", f: false } } }, "C:"), { kind: "up" });
});

test("activation: Enter and double-click use the same kind (a file opens, a folder goes in)", () => {
  assert.equal(activateKind({ f: true }), "open");
  assert.equal(activateKind({ f: false }), "enter");
});

test("program speed is the bytes of the last window over its length; a sample at the window's edge is out", () => {
  assert.equal(PAD_RATE_MS, 5000);
  const now = 100_000;
  const samples = [
    { t: now - 6000, b: 1e9 }, // older than the window: ignored
    { t: now - 5000, b: 1e9 }, // exactly the window's age: out
    { t: now - 4000, b: 500_000 },
    { t: now - 1000, b: 1_500_000 },
  ];
  assert.equal(rollingRate(samples, now), 2_000_000 / 5);
  assert.equal(rollingRate([], now), 0);
  assert.equal(rollingRate(samples, now, 2000), 1_500_000 / 2);
  assert.equal(rollingRate(samples, now, 0), 0);
});

test("pushSample keeps the window: samples a window old or more are dropped, the new one is last", () => {
  const now = 50_000;
  const out = pushSample([{ t: now - 5000, b: 1 }, { t: now - 4000, b: 2 }], 3, now);
  assert.deepEqual(out, [{ t: now - 4000, b: 2 }, { t: now, b: 3 }]);
});

test("a ribbon shows speed when its pair is active, and stays thin when quiet", () => {
  // Fastest active pair is the widest; the range is 0.08 to 0.5.
  assert.ok(Math.abs(ribbonWidth(1e6, 1e6, 0, 1) - 0.5) < 1e-9);
  assert.ok(ribbonWidth(1, 1e6, 0, 1) >= 0.08 && ribbonWidth(1, 1e6, 0, 1) < 0.11);
  // A quiet pair (no speed) is thin: 0.03 to 0.1, sized by what it moved.
  assert.equal(ribbonWidth(0, 1e6, 0, 100), 0.03);
  assert.ok(Math.abs(ribbonWidth(0, 1e6, 100, 100) - 0.1) < 1e-9);
  // Active pairs are wider than any quiet one.
  assert.ok(ribbonWidth(1, 1e6, 0, 1) > ribbonWidth(0, 1e6, 100, 100));
  // Monotonic in speed.
  assert.ok(ribbonWidth(1e5, 1e6, 0, 1) < ribbonWidth(5e5, 1e6, 0, 1));
});

test("contents range: children sit in front of the back cover, inside the depth, and keep their order", () => {
  for (const [w, d] of [[40, 30], [12, 60], [3, 3]]) {
    const st = folderStance(w, d, 0.1, STAND_CHILD_FILL);
    const range = contentsRange(st, d);
    assert.ok(range.from >= st.lidZ + st.cover - 1e-9, "contents start after the lid and cover");
    assert.ok(range.to <= d / 2, "contents stay inside the folder's front edge");
    assert.ok(range.to >= range.from, "range is not inverted");
    // Three children in sequence, fractions 0..0.3, 0.3..0.7, 0.7..1.
    const spans = [[0, 0.3], [0.3, 0.7], [0.7, 1]].map(([a, b]) => mapContentsDepth(a, b, range));
    let prevEnd = range.from;
    for (const z of spans) {
      const start = z.centre - z.depth / 2;
      assert.ok(Math.abs(start - prevEnd) < 1e-9, "children are placed one after another with no gap");
      assert.ok(z.depth >= 0);
      prevEnd = start + z.depth;
    }
    assert.ok(Math.abs(prevEnd - range.to) < 1e-9, "the depths add up to the whole range");
  }
});

test("contents range: a clamped fraction stays inside the range", () => {
  const range = { from: 1, to: 5 };
  const z = mapContentsDepth(-2, 3, range);
  assert.ok(Math.abs(z.centre - 3) < 1e-9 && Math.abs(z.depth - 4) < 1e-9);
});

test("home fit: the bisection returns the smallest scale that fits, within tolerance", () => {
  for (const limit of [0.7, 1.3, 2.9]) {
    const fits = (k) => k >= limit;
    const k = smallestFittingScale(fits, 0.25, 4);
    assert.ok(k >= limit && k - limit < 1e-4, `limit ${limit} gave ${k}`);
  }
  // Already fits at the low end: that low end is returned. Never fits: the high end is returned.
  assert.equal(smallestFittingScale(() => true, 0.5, 2), 0.5);
  assert.equal(smallestFittingScale(() => false, 0.5, 2), 2);
});

test("label de-collision: no two shown pills come within the 4 px gap, the budget holds, a hovered pill always shows", () => {
  // Seeded pseudo-random boxes, 200 labels on a 1280x800-like stage: the placed set must be gap-clear and within budget.
  let seed = 7;
  const rnd = () => ((seed = (seed * 1103515245 + 12345) % 2147483648) / 2147483648);
  for (let trial = 0; trial < 5; trial++) {
    const items = Array.from({ length: 200 }, () => ({
      x: rnd() * 800, y: rnd() * 360, w: 60 + rnd() * 120, h: 28 + rnd() * 12, prio: rnd() * 1000, front: rnd() > 0.1, force: false,
    }));
    const bandArea = 784 * 359;
    const shown = pickVisibleLabels(items, { cover: LABEL_COVER_MAX, bandArea });
    const kept = [...shown].map((i) => items[i]);
    for (let i = 0; i < kept.length; i++) {
      for (let j = i + 1; j < kept.length; j++) {
        const a = kept[i], b = kept[j];
        const clear = Math.abs(a.x - b.x) >= (a.w + b.w) / 2 + LABEL_GAP_PX || Math.abs(a.y - b.y) >= (a.h + b.h) / 2 + LABEL_GAP_PX;
        assert.ok(clear, "two shown pills overlap or sit closer than the gap");
      }
    }
    const area = kept.reduce((s, b) => s + b.w * b.h, 0);
    assert.ok(area <= LABEL_COVER_MAX * bandArea + 1e-6, "shown pills stay within the coverage budget");
    for (const i of shown) assert.ok(items[i].front, "a label behind the camera is never shown");
  }
  // A hovered pill is shown even when it clashes and the budget is spent; the rank order still decides the rest.
  const crowd = [
    { x: 100, y: 100, w: 120, h: 30, prio: 1, front: true, force: false },
    { x: 100, y: 100, w: 120, h: 30, prio: 9, front: true, force: false },
    { x: 100, y: 100, w: 120, h: 30, prio: 0, front: true, force: true },
  ];
  const s2 = pickVisibleLabels(crowd, { cover: 0.0001, bandArea: 1000 });
  assert.ok(s2.has(2), "the hovered pill is shown");
  assert.ok(!s2.has(1) && !s2.has(0), "the clashing pills are hidden");
});
