// The Benchmark editor's pre-flight (BypassIO, DirectStorage runtime, official standard) and advanced / SPRandom panel
// are cards like the others (.be-card with a numbered head), and the card numbers follow the order on screen.
import assert from "node:assert/strict";
import test from "node:test";
import { readFileSync } from "node:fs";

const src = readFileSync(new URL("../../src/components/BenchEditor.tsx", import.meta.url), "utf8");
const css = readFileSync(new URL("../../src/components/BenchCategory.css", import.meta.url), "utf8");

test("the pre-flight box is a card: .be-card with a numbered head and the rows inside", () => {
  const i = src.indexOf('className="be-card be-card-preflight"');
  assert.ok(i > 0, "no pre-flight card");
  const head = src.slice(i, src.indexOf("</section>", i));
  assert.match(head, /be-card-num">\{preNum\}</);
  assert.match(head, /<dl className="be-kv">/);
  assert.match(head, /BypassIO<\/dt>/);
  assert.match(head, /DirectStorage runtime<\/dt>/);
  assert.doesNotMatch(head, /className="dk-box"/, "the pre-flight rows no longer use the dk-box surface");
});

test("the advanced and SPRandom panel is a card with a numbered head, not a bare sweep box", () => {
  const i = src.indexOf('className="be-card be-card-advanced"');
  assert.ok(i > 0, "no advanced card");
  const body = src.slice(i, src.indexOf("</section>", i));
  assert.match(body, /be-card-num">\{advNum\}</);
  assert.doesNotMatch(body, /be-sweep/);
});

test("the Tests card number follows the cards before it (no hard-coded 5 after the pre-flight card)", () => {
  assert.match(src, /be-card-num">\{testsNum\}</);
  assert.match(src, /let nextNum = profile\.pts \? 5 : 4;/);
});

test("pre-flight rows are a two-lane label/value grid in the bench stylesheet", () => {
  assert.match(css, /\.be-kv \{/);
  assert.match(css, /grid-template-columns: var\(--be-label-col\) minmax/);
});

test("the advanced panel is four labelled groups on one grid: Engine and SPRandom span, Start signal and Sweep share a row", () => {
  for (const g of ["Engine", "Start signal", "Sweep", "SPRandom preconditioning"]) {
    assert.match(src, new RegExp(`aria-label="${g}"`), `no ${g} group`);
  }
  assert.match(css, /\.be-adv-groups \{[^}]*repeat\(2, minmax\(0, 1fr\)\)/);
  assert.match(css, /\.be-adv-engine, \.be-adv-sprandom \{ grid-column: 1 \/ -1; \}/);
  assert.match(css, /\.be \.be-adv-fields > label, \.be \.be-adv-field \{[^}]*grid-template-columns: max-content max-content/);
  assert.match(css, /\.be \.be-adv-field > :not\(input\[type="checkbox"\]\):not\(\.info-tip-wrap\) \{ grid-column: 1 \/ -1/);
});

test("the advanced grid drops to one column below 1100 px", () => {
  assert.match(css, /@media \(max-width: 1100px\) \{\s*\.be-adv-groups \{ grid-template-columns: minmax\(0, 1fr\); \}/);
});

test("the test-file size chips sit in the same cell as the input, not on their own row", () => {
  assert.match(src, /<div className="be-size-cell">/);
  assert.match(src, /be-size-chips/);
  assert.match(css, /\.be-size-cell \{[^}]*align-items: flex-end/);
});

test("table rows show the real name as text (the placeholder is only for an empty row)", () => {
  assert.match(src, /value=\{r\.name \|\| rowName\(\{ \.\.\.r, name: "" \}\)\}/);
});

test("row action icons share one lane: a flex lane with 28 px squares and a 4 px gap (--sp-1); the knobs button uses an SVG", () => {
  assert.match(src, /<div className="be-act-lane">/);
  assert.match(src, /<GearIcon \/>/);
  assert.match(css, /\.be-table \.be-act \.be-ic \{[^}]*width: 28px/);
  assert.match(css, /\.be-act-lane \{[^}]*gap: var\(--sp-1\)/);
});

test("the Tests table headers and cells share one padding and numeric columns are right-aligned", () => {
  assert.match(css, /\.be-table th, \.be-table td \{ padding: var\(--sp-1\) var\(--sp-2\); \}/);
  assert.match(css, /nth-child\(n \+ 5\):nth-child\(-n \+ 12\), \.be-table td:nth-child\(n \+ 5\):nth-child\(-n \+ 12\) \{ text-align: right; \}/);
});

test("the run settings cells fill the card in columns of the shared label width", () => {
  assert.match(css, /\.be-card \.be-global\[data-bench-section="prepare"\] \{[^}]*repeat\(auto-fill, minmax\(var\(--be-label-col\), 1fr\)\)/);
});
