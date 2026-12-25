import assert from "node:assert/strict";
import test from "node:test";
import { readFileSync } from "node:fs";
import { CATEGORIES, CATEGORY_BY_ID, categoryForRun, categoryIdOfProfile, categoryOf } from "../../src/benchmarks/categories.ts";
import { BENCHMARKS } from "../../src/benchmarks/index.ts";
import { LANES } from "../../src/benchmarks/kit.ts";

const css = readFileSync(new URL("../../src/styles.css", import.meta.url), "utf8");

/** The custom-property values of the first block that starts with `selector {` (dark :root or light). */
function block(selector) {
  const i = css.indexOf(selector + " {");
  assert.ok(i >= 0, `no ${selector} block`);
  const body = css.slice(i, css.indexOf("}", i));
  const vars = {};
  for (const m of body.matchAll(/--([a-z0-9-]+):\s*([^;]+);/g)) vars[m[1]] = m[2].trim();
  return vars;
}
const dark = block(":root");
const light = { ...dark, ...block(':root[data-theme="light"]') };

test("every workload category has a label, a blurb and a distinct glyph", () => {
  const labels = new Set();
  const glyphs = new Set();
  for (const c of CATEGORIES) {
    assert.ok(c.label.trim(), `${c.id} needs a label`);
    assert.ok(c.blurb.trim(), `${c.id} needs a blurb`);
    assert.ok(c.glyph.trim(), `${c.id} needs a glyph (colour is never the only signal)`);
    assert.equal(labels.has(c.label), false, `label ${c.label} repeats`);
    assert.equal(glyphs.has(c.glyph), false, `glyph ${c.glyph} repeats`);
    labels.add(c.label);
    glyphs.add(c.glyph);
  }
  assert.equal(CATEGORIES.length, 5, "four lanes plus PTS");
});

test("every lane and every built-in benchmark resolves to a category", () => {
  for (const lane of LANES) assert.ok(CATEGORY_BY_ID[lane.id], `lane ${lane.id} has no category`);
  for (const b of BENCHMARKS) assert.ok(categoryOf(b), `${b.id} has no category`);
  const pts = BENCHMARKS.find((b) => b.pts);
  if (pts) assert.equal(categoryOf(pts).id, "pts", "PTS presets carry the PTS category, not their lane's");
});

test("each category has its own colour token in both themes, and no two categories collide", () => {
  for (const [name, vars] of [["dark", dark], ["light", light]]) {
    const seen = new Map();
    for (const c of CATEGORIES) {
      const v = vars[`cat-${c.id}`];
      assert.ok(v, `--cat-${c.id} missing in ${name} theme`);
      assert.equal(seen.has(v.toLowerCase()), false, `${name}: ${c.id} colour ${v} collides with ${seen.get(v.toLowerCase())}`);
      seen.set(v.toLowerCase(), c.id);
    }
  }
});

test("saved runs find their category by the built-in name they came from; anything else is Custom", () => {
  const first = BENCHMARKS.find((b) => !b.pts && b.lane === "consumer");
  if (first) assert.equal(categoryForRun({ label: first.name }).id, "consumer");
  assert.equal(categoryForRun({ label: "My renamed profile" }).id, "custom");
  assert.equal(categoryForRun({ label: undefined }).id, "custom");
});

test("a stored run category wins over the label; the profile's lane sets it at start", () => {
  assert.equal(categoryForRun({ label: "My renamed profile", category: "enterprise" }).id, "enterprise");
  assert.equal(categoryForRun({ label: "x", category: "bogus" }).id, "custom");
  assert.equal(categoryIdOfProfile({ lane: "prosumer" }), "prosumer");
  assert.equal(categoryIdOfProfile({ lane: "consumer", pts: {} }), "pts");
  assert.equal(categoryIdOfProfile({ lane: "nonsense" }), "custom");
});

test("the Benchmark view: one speed-vs-size chart, a live 3D slot, one scatter per signal (no toggle), a queue-depth chart", () => {
  const view = readFileSync(new URL("../../src/components/BenchView.tsx", import.meta.url), "utf8");
  assert.equal(view.split("Speed vs request size").length - 1, 1, "the size chart appears once");
  assert.match(view, /className="dk-live3d"/);
  assert.match(view, /Queue depth since start/);
  assert.doesNotMatch(view, /Vertical signal of the scatter plot/, "the scatter toggle is gone");
});

test("the Benchmark page: the pre-run refusal gates Start and the sections are hidden, not unmounted", () => {
  const runner = readFileSync(new URL("../../src/components/BenchRunner.tsx", import.meta.url), "utf8");
  assert.doesNotMatch(runner, /ptsSerialRefusal|ptsRefusal/, "no serial-based PTS refusal: every drive is treated the same");
  const wiz = readFileSync(new URL("../../src/components/BenchSetupWizard.tsx", import.meta.url), "utf8");
  assert.match(wiz, /id="bench-workload"[^>]*hidden=\{section !== "setup" && section !== "workloads"\}>[\s\S]*?id="bench-editor"[\s\S]*?<\/section>/);
});

test("a saved run from the removed cache-probe preset still opens in history: its label falls back to Custom, no throw", () => {
  const old = "Drive cache & recovery (use Drive profile)";
  assert.equal(categoryForRun({ label: old }).id, "custom");
  assert.equal(categoryForRun({ label: old, category: "consumer" }).id, "consumer", "a stored category wins");
  assert.equal(categoryForRun({}).id, "custom");
});
