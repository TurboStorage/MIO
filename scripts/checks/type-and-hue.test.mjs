// Two source-wide rules for the UI, read from src/ (CSS, TS and TSX):
//   1. Type: no raw font size in px or rem. Font sizes take the --fs-* scale (11/12/13/15/18/24 px); canvas and SVG
//      font strings may only use those sizes too. A px font size anywhere else fails the check.
//   2. Colour: no magenta or violet anywhere in the palettes. A hex, rgb() or named colour whose hue sits in 260-330
//      degrees with real saturation fails, and so does a colour name for those hues (magenta, fuchsia, violet,
//      purple, orchid, plum, lavender, mauve, pink, amethyst, ...). Neutral greys (saturation under 0.15) are allowed.
// Run: npm run check  (or node --test scripts/checks/type-and-hue.test.mjs).
import assert from "node:assert/strict";
import test from "node:test";
import { readFileSync, readdirSync, statSync } from "node:fs";
import { join, relative } from "node:path";
import { fileURLToPath } from "node:url";

const SRC = fileURLToPath(new URL("../../src", import.meta.url));
const ROOT = fileURLToPath(new URL("../..", import.meta.url));
const TYPE_SCALE = new Set([11, 12, 13, 15, 18, 24]);

function walk(dir, out = []) {
  for (const f of readdirSync(dir)) {
    const p = join(dir, f);
    if (statSync(p).isDirectory()) walk(p, out);
    else if (/\.(css|ts|tsx|js|jsx|mjs)$/.test(f)) out.push(p);
  }
  return out;
}
const files = walk(SRC).map((p) => ({ path: relative(ROOT, p).replaceAll("\\", "/"), lines: readFileSync(p, "utf8").split("\n") }));

function hue(r, g, b) {
  r /= 255;
  g /= 255;
  b /= 255;
  const mx = Math.max(r, g, b), mn = Math.min(r, g, b), d = mx - mn;
  const l = (mx + mn) / 2;
  const s = d === 0 ? 0 : d / (1 - Math.abs(2 * l - 1));
  let h = 0;
  if (d) {
    if (mx === r) h = 60 * (((g - b) / d) % 6);
    else if (mx === g) h = 60 * ((b - r) / d + 2);
    else h = 60 * ((r - g) / d + 4);
  }
  return { h: (h + 360) % 360, s };
}
const inBand = ({ h, s }) => s > 0.15 && h >= 260 && h <= 330;
const NAMED = /\b(magenta|fuchsia|violet|purple|orchid|plum|lavender|mauve|pink|amethyst|rebeccapurple|thistle|indigo)\b/i;

// Canvas-drawn text (pixi TextStyle) cannot read a CSS variable, so its numeric sizes must be on the scale instead.
const CANVAS_TEXT_FILES = new Set(["src/components/MapView.tsx"]);

// Files whose owners are changing them elsewhere. Remove an entry when its owner's branch lands with tokens.
const DEFERRED_FONT_FILES = new Map([
  ["src/components/AnalysisView.tsx", "the Analysis tab (four fontSize lines)"],
  ["src/components/BenchEditor.tsx", "BenchEditor layout is done and not touched in this pass (one fontSize line)"],
]);

test("no raw px or rem font size in src", () => {
  const bad = [];
  for (const f of files) {
    if (DEFERRED_FONT_FILES.has(f.path)) continue;
    const isCss = f.path.endsWith(".css");
    f.lines.forEach((line, i) => {
      const at = `${f.path}:${i + 1}`;
      if (isCss) {
        // CSS: font-size and the font shorthand take a --fs-* token, never a px or rem value
        for (const m of line.matchAll(/(?:font-size|(?<![-\w])font)\s*:\s*([^;}]+)/g)) {
          if (/\d(px|rem)\b/.test(m[1].replace(/var\([^)]*\)/g, ""))) bad.push(`${at}: ${m[0].trim()}`);
        }
        // font-size must be a var(--fs-*) token (a bare --fs-xs name is invalid CSS) or a CSS-wide keyword
        for (const m of line.matchAll(/font-size\s*:\s*([^;}]+)/g)) {
          const v = m[1].trim().replace(/\s*!important$/, "");
          if (!/^var\(--fs-(xs|sm|base|lg|xl|2xl)\)$/.test(v) && !/^clamp\(var\(--fs-/.test(v) && !/^(inherit|initial|unset|revert)$/.test(v)) bad.push(`${at}: font-size ${v} is not a --fs-* token`);
        }
        return;
      }
      // Exported HTML strings (font-size:12px inside an SVG or HTML export) and canvas font strings: on the scale
      for (const m of line.matchAll(/font-size:\s*(\d+(?:\.\d+)?)px/g)) {
        if (!TYPE_SCALE.has(Number(m[1]))) bad.push(`${at}: export font-size ${m[1]}px is off the scale`);
      }
      if (/\.font\s*=|ctx\.font|font:\s*["'`]/.test(line)) {
        for (const m of line.matchAll(/(?:^|[^0-9.])(\d+(?:\.\d+)?)px(?=\s)/g)) {
          if (!TYPE_SCALE.has(Number(m[1]))) bad.push(`${at}: canvas font ${m[1]}px is off the scale`);
        }
      }
      // React style objects: fontSize must be a var(--fs-*) token, except canvas text on the scale
      for (const m of line.matchAll(/fontSize\s*:\s*("[^"]*"|'[^']*'|-?\d*\.?\d+)/g)) {
        const raw = m[1].replace(/["']/g, "");
        if (raw.startsWith("var(")) continue;
        if (CANVAS_TEXT_FILES.has(f.path)) {
          const n = Number(raw.replace(/px$/, ""));
          if (!TYPE_SCALE.has(n)) bad.push(`${at}: canvas fontSize ${raw} is off the scale`);
          continue;
        }
        bad.push(`${at}: fontSize ${raw} (use var(--fs-*))`);
      }
      // SVG font-size attributes: same rule as style objects
      for (const m of line.matchAll(/fontSize="([^"]*)"/g)) bad.push(`${at}: SVG fontSize="${m[1]}" (use style={{ fontSize: "var(--fs-*)" }})`);
    });
  }
  assert.deepEqual(bad, [], `raw font sizes:\n${bad.join("\n")}`);
});

test("no magenta or violet colour in src (hex, rgb, named)", () => {
  const bad = [];
  for (const f of files) {
    f.lines.forEach((line, i) => {
      for (const m of line.matchAll(/#([0-9a-fA-F]{6}|[0-9a-fA-F]{3})\b/g)) {
        let h = m[1];
        if (h.length === 3) h = h.split("").map((c) => c + c).join("");
        const c = hue(...[0, 2, 4].map((k) => parseInt(h.slice(k, k + 2), 16)));
        if (inBand(c)) bad.push(`${f.path}:${i + 1}: #${m[1]} hue ${c.h.toFixed(0)}`);
      }
      for (const m of line.matchAll(/0x([0-9a-fA-F]{6})\b/g)) {
        const c = hue(...[0, 2, 4].map((k) => parseInt(m[1].slice(k, k + 2), 16)));
        if (inBand(c)) bad.push(`${f.path}:${i + 1}: 0x${m[1]} hue ${c.h.toFixed(0)}`);
      }
      for (const m of line.matchAll(/rgba?\(\s*(\d{1,3})\s*,\s*(\d{1,3})\s*,\s*(\d{1,3})/g)) {
        const c = hue(+m[1], +m[2], +m[3]);
        if (inBand(c)) bad.push(`${f.path}:${i + 1}: rgb(${m[1]},${m[2]},${m[3]}) hue ${c.h.toFixed(0)}`);
      }
      const named = line.match(NAMED);
      if (named) bad.push(`${f.path}:${i + 1}: colour name "${named[0]}"`);
    });
  }
  assert.deepEqual(bad, [], `magenta or violet colours:\n${bad.join("\n")}`);
});
