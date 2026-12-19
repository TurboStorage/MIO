// Colour checks for the live charts, read from src/styles.css for both themes (the same approach as contrast.mjs).
//  - read, write, mix, accent and ok marks (non-text graphics, WCAG 1.4.11) reach 3:1 on the chart surface;
//  - the categorical slots used by WhoLoads reach 3:1 on the surface of their theme;
//  - read and write are different hues (at least 60 degrees apart), so colour never carries direction alone.
// Run: node --import ./scripts/checks/tsResolve.mjs --test scripts/checks/live-colors.test.mjs
import "./tsResolve.mjs";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import assert from "node:assert/strict";

const css = readFileSync(new URL("../../src/styles.css", import.meta.url), "utf8");
const CAT = await import("../../src/components/charts/live/categorical.ts");

function block(selector) {
  const i = css.indexOf(selector + " {");
  if (i < 0) throw new Error(`no ${selector} block`);
  const body = css.slice(i, css.indexOf("}", i));
  const vars = {};
  for (const m of body.matchAll(/--([a-z0-9-]+):\s*([^;]+);/g)) vars[m[1]] = m[2].trim();
  return vars;
}
const dark = block(":root");
const light = { ...dark, ...block(':root[data-theme="light"]') };

function rgb(c) {
  const m = c.trim().match(/^#([0-9a-f]{6})$/i);
  if (!m) throw new Error(`cannot parse colour ${c}`);
  return [0, 2, 4].map((i) => parseInt(m[1].slice(i, i + 2), 16));
}
const lin = (v) => ((v /= 255) <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4);
const lum = (c) => {
  const [r, g, b] = rgb(c);
  return 0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b);
};
const ratio = (a, b) => {
  const [x, y] = [lum(a), lum(b)].sort((p, q) => q - p);
  return (x + 0.05) / (y + 0.05);
};
function hue(c) {
  const [r, g, b] = rgb(c).map((v) => v / 255);
  const max = Math.max(r, g, b);
  const min = Math.min(r, g, b);
  const d = max - min;
  if (d === 0) return 0;
  let h;
  if (max === r) h = ((g - b) / d) % 6;
  else if (max === g) h = (b - r) / d + 2;
  else h = (r - g) / d + 4;
  return (h * 60 + 360) % 360;
}
const hueGap = (a, b) => {
  const d = Math.abs(hue(a) - hue(b));
  return Math.min(d, 360 - d);
};

const MARKS = ["read", "write", "mix", "accent", "ok"];
const themes = [
  ["dark", dark, dark["bg-solid"], CAT.CAT_DARK],
  ["light", light, light["bg-solid"], CAT.CAT_LIGHT],
];

for (const [name, vars, surface, cats] of themes) {
  test(`${name} theme: mark colours reach 3:1 on the chart surface`, () => {
    for (const k of MARKS) {
      const c = vars[k];
      assert.ok(c, `--${k} is defined in ${name}`);
      assert.ok(ratio(c, surface) >= 3, `--${k} ${c} on ${surface} is ${ratio(c, surface).toFixed(2)}:1, under 3:1`);
    }
  });

  test(`${name} theme: categorical slots reach 3:1 on the chart surface`, () => {
    cats.forEach((c, i) => {
      assert.ok(ratio(c, surface) >= 3, `categorical slot ${i + 1} ${c} on ${surface} is ${ratio(c, surface).toFixed(2)}:1, under 3:1`);
    });
  });

  test(`${name} theme: read and write are different hues`, () => {
    assert.ok(hueGap(vars.read, vars.write) >= 60, `read ${vars.read} and write ${vars.write} are ${hueGap(vars.read, vars.write).toFixed(0)} degrees apart`);
  });
}
