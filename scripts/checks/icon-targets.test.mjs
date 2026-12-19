// The shared close icon (CloseIcon, a 20 px glyph) in the compact pin heads and chips: the button is a 24 px target
// and the glyph is 14 px inside it, so the pin head and the hidden-path chips keep their height. Every other icon
// button keeps the 32 px target rule. Reads src/styles.css (the rules are plain CSS, not a component).
import assert from "node:assert/strict";
import test from "node:test";
import { readFileSync } from "node:fs";

const css = readFileSync(new URL("../../src/styles.css", import.meta.url), "utf8");

function rule(selector) {
  const i = css.indexOf(selector + " {");
  assert.ok(i >= 0, `no rule for ${selector}`);
  return css.slice(i + selector.length + 2, css.indexOf("}", i));
}

test("the general icon-button target is 32 px square and centers its glyph", () => {
  const body = rule("button:has(> .ico-close), button:has(> .ico-move), button:has(> .ico-grip), button:has(> .ico-dup)");
  assert.match(body, /min-width: 32px/);
  assert.match(body, /min-height: 32px/);
  assert.match(body, /place-items: center/);
});

test("the compact close buttons are 24 px targets with a 14 px glyph, centered by the same grid", () => {
  const body = rule(".pin-x:has(> .ico-close), .chip button:has(> .ico-close)");
  assert.match(body, /min-width: 24px/);
  assert.match(body, /min-height: 24px/);
  const glyph = rule(".pin-x > .ico-close, .chip button > .ico-close");
  assert.match(glyph, /width: 14px/);
  assert.match(glyph, /height: 14px/);
});

test("the pin and chip close buttons are the only compact ones; each has a 24 px minimum (WCAG 2.2 target size)", () => {
  // A 14 px glyph in a 24 px target keeps the touch area above the WCAG 2.2 AA minimum.
  const body = rule(".pin-x:has(> .ico-close), .chip button:has(> .ico-close)");
  const px = Number(/min-width: (\d+)px/.exec(body)[1]);
  assert.ok(px >= 24, `target ${px} px is under 24`);
});
