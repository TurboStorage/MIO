// WCAG 2.x contrast of MapIO's colours against the surfaces they sit on, read from src/styles.css for all five themes
// (dark, light, glacier, quartz, multiverse), applied the way the app applies them: the extra themes start from the dark
// base, the light block is not applied to multiverse. Checked per theme: read/write, small red text (--danger-text),
// the health strip's label/value colours, muted and body text (4.5:1 as text), and the workload category colours
// (3:1 as non-text marks). Run: npm run check  (or node scripts/checks/contrast.mjs).
// Exits 1 if a checked colour is under its minimum on any surface, or if a theme's popup is white (multiverse is the
// print theme: its white popup is the design, so it is exempt from that rule only).
import { readFileSync } from "node:fs";

const css = readFileSync(new URL("../../src/styles.css", import.meta.url), "utf8");

function block(selector) {
  const i = css.indexOf(selector + " {");
  if (i < 0) throw new Error(`no ${selector} block`);
  const body = css.slice(i, css.indexOf("}", i));
  const vars = {};
  for (const m of body.matchAll(/--([a-z0-9-]+):\s*([^;]+);/g)) vars[m[1]] = m[2].trim();
  return vars;
}
const base = block(":root");
const themes = {
  dark: base,
  light: { ...base, ...block(':root[data-theme="light"]') },
  glacier: { ...base, ...block(':root[data-theme="glacier"]') },
  quartz: { ...base, ...block(':root[data-theme="quartz"]') },
  multiverse: { ...base, ...block(':root[data-theme="multiverse"]') },
};

function rgb(c) {
  c = c.trim();
  let m = c.match(/^#([0-9a-f]{6})$/i);
  if (m) return [0, 2, 4].map((i) => parseInt(m[1].slice(i, i + 2), 16));
  m = c.match(/^rgba?\(([^)]+)\)$/i);
  if (m) return m[1].split(",").slice(0, 3).map((x) => parseFloat(x));
  throw new Error(`cannot parse color ${c}`);
}
const lin = (v) => ((v /= 255) <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4);
const lum = ([r, g, b]) => 0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b);
const ratio = (a, b) => {
  const [x, y] = [lum(a), lum(b)].sort((p, q) => q - p);
  return (x + 0.05) / (y + 0.05);
};
const mix = (a, b, t) => a.map((v, i) => v * t + b[i] * (1 - t)); // color-mix(in srgb, a t, b)

// Text colours that must reach 4.5:1 (small text), and where they are used.
const CHECKED_TEXT = {
  read: "read speeds, chips",
  write: "write speeds, chips",
  "danger-text": "small red text: health strip 'bad' values, error lines",
  muted: "health strip labels and n/a values, secondary text",
  text: "health strip values, body text",
};
// Workload category colours: non-text marks (edges, glyphs, swatches), 3:1 on the surfaces.
const CHECKED_MARKS = {
  "cat-consumer": "category blue",
  "cat-prosumer": "category amber",
  "cat-enterprise": "category green",
  "cat-pts": "category teal",
};

let failed = 0;
for (const [name, v] of Object.entries(themes)) {
  const surf = {
    glass: rgb(v.glass),
    "glass-strong": rgb(v["glass-strong"]),
    "glass-hi": rgb(v["glass-hi"]),
    btn: rgb(v.btn),
    popup: rgb(v.popup),
    "bg-solid": rgb(v["bg-solid"]),
    // The settings notice bar: a 12% warn tint over glass-strong.
    "notice bar": mix(rgb(v.warn), rgb(v["glass-strong"]), 0.12),
  };
  console.log(`\n${name} theme`);
  for (const fg of Object.keys(CHECKED_TEXT)) {
    const c = rgb(v[fg]);
    const row = Object.entries(surf).map(([k, s]) => [k, ratio(c, s)]);
    // Chips: text in the colour on a 13% tint of it over the glass (.chip.read / .chip.write rules).
    row.push(["13% tint on glass", ratio(c, mix(c, surf.glass, 0.13))]);
    const min = Math.min(...row.map((r) => r[1]));
    console.log(`  --${fg} ${v[fg]}: ` + row.map(([k, r]) => `${k} ${r.toFixed(2)}`).join(", ") + `  (min ${min.toFixed(2)})`);
    if (min < 4.5) {
      failed++;
      console.log(`  FAIL: --${fg} (${CHECKED_TEXT[fg]}) is under 4.5:1 on some surface`);
    }
  }
  for (const fg of Object.keys(CHECKED_MARKS)) {
    const c = rgb(v[fg]);
    const min = Math.min(...Object.values(surf).map((s) => ratio(c, s)));
    console.log(`  --${fg} ${v[fg]}: min ${min.toFixed(2)} as a mark on the surfaces (${CHECKED_MARKS[fg]})`);
    if (min < 3) {
      failed++;
      console.log(`  FAIL: --${fg} (${CHECKED_MARKS[fg]}) is under 3:1 on some surface`);
    }
  }
  // --danger itself is a fill (buttons with white text), reported for reference.
  const dg = rgb(v.danger);
  console.log(`  --danger ${v.danger} (fill): white text on it ${ratio([255, 255, 255], dg).toFixed(2)}, as text on glass ${ratio(dg, surf.glass).toFixed(2)} (text uses --danger-text)`);
  const whitePopup = v.popup.toLowerCase() === "#ffffff";
  if (name === "multiverse") {
    console.log(`  popup ${v.popup}: white by design in the print theme (exempt from the white-popup rule)`);
  } else {
    console.log(`  popup ${v.popup}: ${whitePopup ? "WHITE (against the rule)" : "not white"}`);
    if (whitePopup) failed++;
  }
}
process.exit(failed ? 1 : 0);
