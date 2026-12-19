// The theme token sets: multiverse, glacier and quartz each define the tokens they need, body text reaches 4.5:1 on
// every surface in all five themes, the text-coloured tokens reach 4.5:1 in the three extra themes, and the workload
// category colours reach 3:1 as non-text marks. Reads src/styles.css, the way the app applies the themes (App.tsx sets
// data-theme to light, dark, glacier, quartz or multiverse; the light block is not applied to multiverse).
import assert from "node:assert/strict";
import test from "node:test";
import { readFileSync } from "node:fs";

const css = readFileSync(new URL("../../src/styles.css", import.meta.url), "utf8");
const bench = readFileSync(new URL("../../src/components/BenchCategory.css", import.meta.url), "utf8");

function block(selector) {
  const i = css.indexOf(selector + " {");
  assert.ok(i >= 0, `no ${selector} block`);
  const body = css.slice(i, css.indexOf("}", i));
  const vars = {};
  for (const m of body.matchAll(/--([a-z0-9-]+):\s*([^;]+);/g)) vars[m[1]] = m[2].trim();
  return vars;
}
const base = block(":root");
const light = block(':root[data-theme="light"]');
const glacier = block(':root[data-theme="glacier"]');
const quartz = block(':root[data-theme="quartz"]');
const multiverse = block(':root[data-theme="multiverse"]');
// As applied: the extra themes start from the dark base; light and dark start from their own base.
const themes = {
  dark: base,
  light: { ...base, ...light },
  glacier: { ...base, ...glacier },
  quartz: { ...base, ...quartz },
  multiverse, // App.tsx sets data-theme="multiverse", so no light or dark value leaks into it
};

function rgb(c) {
  const t = c.trim();
  let m = t.match(/^#([0-9a-f]{6})$/i);
  if (m) return [0, 2, 4].map((i) => parseInt(m[1].slice(i, i + 2), 16));
  m = t.match(/^rgba?\(([^)]+)\)$/i);
  if (m) return m[1].split(",").slice(0, 3).map((x) => parseFloat(x));
  throw new Error(`cannot parse ${c}`);
}
const lin = (v) => ((v /= 255) <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4);
const lum = ([r, g, b]) => 0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b);
function ratio(a, b) {
  const [x, y] = [lum(a), lum(b)].sort((p, q) => q - p);
  return (x + 0.05) / (y + 0.05);
}
/** The surfaces a token sits on in the app (rgba surfaces are composited over the page background; the alpha is ignored here, which is the worst case for text). */
function surfaces(v) {
  return ["glass", "glass-strong", "glass-hi", "btn", "popup", "bg-solid"].map((k) => [k, rgb(v[k])]);
}
function minRatio(color, v) {
  return Math.min(...surfaces(v).map(([, s]) => ratio(color, s)));
}

test("multiverse defines every token the light set defines, so no dark value leaks into it", () => {
  const missing = Object.keys(light).filter((k) => !(k in multiverse));
  assert.deepEqual(missing, [], `multiverse block is missing: ${missing.join(", ")}`);
});

test("every workload category colour is defined in multiverse, glacier and quartz", () => {
  for (const name of ["multiverse", "glacier", "quartz"]) {
    const v = themes[name];
    for (const c of ["cat-consumer", "cat-prosumer", "cat-enterprise", "cat-pts", "cat-custom"]) {
      assert.ok(c in v, `${name} has no --${c} (it would inherit the dark colour)`);
    }
  }
});

test("body text (text and muted) reaches 4.5:1 on every surface in all five themes", () => {
  for (const [name, v] of Object.entries(themes)) {
    for (const t of ["text", "muted"]) {
      const r = minRatio(rgb(v[t]), v);
      assert.ok(r >= 4.5, `${name} --${t} ${v[t]} is ${r.toFixed(2)}:1 on its darkest surface`);
    }
  }
});

test("the text-coloured tokens reach 4.5:1 on every surface in all five themes", () => {
  // read, write, gold, accent, warn and danger-text are read as text (chips, speeds, links, notices, errors).
  const TEXT = ["read", "write", "mix", "ren", "ok", "warn", "del", "danger-text", "accent", "gold"];
  for (const name of Object.keys(themes)) {
    const v = themes[name];
    for (const t of TEXT) {
      const r = minRatio(rgb(v[t]), v);
      assert.ok(r >= 4.5, `${name} --${t} ${v[t]} is ${r.toFixed(2)}:1 on its darkest surface (text needs 4.5)`);
    }
  }
});

test("category colours reach 3:1 as non-text marks in multiverse, glacier and quartz", () => {
  for (const name of ["multiverse", "glacier", "quartz"]) {
    const v = themes[name];
    for (const c of ["cat-consumer", "cat-prosumer", "cat-enterprise", "cat-pts", "cat-custom"]) {
      const r = minRatio(rgb(v[c]), v);
      assert.ok(r >= 3, `${name} --${c} ${v[c]} is ${r.toFixed(2)}:1 (non-text needs 3)`);
    }
  }
});

test("every var(--token) used by the bench stylesheet and the global stylesheet is defined in a theme block", () => {
  const defined = new Set(Object.keys(base).concat(Object.keys(light), Object.keys(glacier), Object.keys(quartz), Object.keys(multiverse)));
  // Names a stylesheet declares on its own element (.cat-* sets --cat) are defined there, not by a theme.
  for (const src of [css, bench]) for (const m of src.matchAll(/--([a-z0-9-]+)\s*:/g)) defined.add(m[1]);
  const used = new Set();
  for (const src of [css, bench]) {
    for (const m of src.matchAll(/var\(--([a-z0-9-]+)(,[^)]*)?\)/g)) if (!m[2]) used.add(m[1]);
  }
  const undefinedTokens = [...used].filter((t) => !defined.has(t));
  assert.deepEqual(undefinedTokens, [], `tokens used but never defined: ${undefinedTokens.join(", ")}`);
});

test("App.tsx applies multiverse as its own data-theme, so its token block is the one in effect", () => {
  const app = readFileSync(new URL("../../src/App.tsx", import.meta.url), "utf8");
  const line = app.split("\n").find((l) => l.includes("const rootTheme ="));
  assert.ok(line, "no rootTheme line");
  assert.match(line, /"multiverse"/, "rootTheme must include multiverse");
});
