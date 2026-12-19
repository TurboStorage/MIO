// No sideways scroll bars: the wheel/drag logic in src/hscroll.ts and the CSS that hides the bars.
import "./tsResolve.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";

const H = await import("../../src/hscroll.ts");

// A box: w/h = content size, cw/ch = visible size, ox/oy = overflow styles.
const box = (o, parent = null) => ({ scrollLeft: 0, scrollTop: 0, scrollWidth: o.w ?? 100, clientWidth: o.cw ?? 100, scrollHeight: o.h ?? 100, clientHeight: o.ch ?? 100, ox: o.ox ?? "visible", oy: o.oy ?? "visible", parentElement: parent });
const ov = (el) => ({ x: el.ox, y: el.oy });

test("plain wheel over a sideways-only overflow scrolls it sideways", () => {
  const strip = box({ w: 900, cw: 300, ch: 40, ox: "auto" });
  const cell = box({}, strip);
  assert.equal(H.wheelTarget(cell, 0, 100, false, ov), strip);
});

test("a strip inside a scrolling page takes the plain wheel; a tall wide table leaves it to the page", () => {
  const page = box({ h: 2000, ch: 500, oy: "auto" });
  const tabs = box({ w: 900, cw: 300, ch: 36, ox: "auto" }, page);
  assert.equal(H.wheelTarget(box({}, tabs), 0, 100, false, ov), tabs);
  const table = box({ w: 900, cw: 300, h: 400, ch: 400, ox: "auto" }, page);
  assert.equal(H.wheelTarget(box({}, table), 0, 100, false, ov), null, "the page scrolls down first");
  page.scrollTop = 1500; // page at its end: nothing scrolls vertically, so the table moves sideways
  assert.equal(H.wheelTarget(box({}, table), 0, 100, false, ov), table);
  assert.equal(H.wheelTarget(box({}, table), 0, 100, true, ov), table, "shift+wheel always moves it");
  const both = box({ w: 900, cw: 300, h: 900, ch: 300, ox: "auto", oy: "auto" });
  assert.equal(H.wheelTarget(box({}, both), 0, 100, false, ov), null, "a box that scrolls vertically keeps the plain wheel");
});

test("a vertical scroller inside the sideways strip keeps the wheel", () => {
  const strip = box({ w: 900, cw: 300, ox: "auto" });
  const list = box({ h: 900, ch: 200, oy: "auto" }, strip);
  assert.equal(H.wheelTarget(box({}, list), 0, 100, false, ov), null);
});

test("shift+wheel always goes sideways, and stops at the end", () => {
  const both = box({ w: 900, cw: 300, h: 900, ch: 300, ox: "auto", oy: "auto" });
  assert.equal(H.wheelTarget(box({}, both), 0, 100, true, ov), both);
  both.scrollLeft = 600;
  assert.equal(H.wheelTarget(box({}, both), 0, 100, true, ov), null, "at the right end, nothing left to move");
  assert.equal(H.wheelTarget(box({}, both), 0, -100, true, ov), both);
});

test("a trackpad's sideways swipe is left to the browser", () => {
  const strip = box({ w: 900, cw: 300, ox: "auto" });
  assert.equal(H.wheelTarget(box({}, strip), 80, 5, false, ov), null);
});

test("overflow hidden or no overflow is never scrolled", () => {
  assert.equal(H.wheelTarget(box({}, box({ w: 900, cw: 300, ox: "hidden" })), 0, 100, true, ov), null);
  assert.equal(H.dragTarget(box({}, box({ w: 300, cw: 300, ox: "auto" })), ov), null);
});

test("drag finds the nearest sideways overflow", () => {
  const outer = box({ w: 900, cw: 300, ox: "auto" });
  const inner = box({ w: 500, cw: 200, ox: "scroll" }, outer);
  assert.equal(H.dragTarget(box({}, inner), ov), inner);
});

test("drag leaves inputs, buttons, links and charts alone", () => {
  for (const s of ["input", "textarea", "select", "button", "a", "canvas", "svg", "[contenteditable]"]) assert.ok(H.NO_DRAG.includes(s), s);
});

test("CSS hides every horizontal bar and nothing switches the rule off", () => {
  const css = fs.readFileSync(new URL("../../src/styles.css", import.meta.url), "utf8");
  assert.match(css, /::-webkit-scrollbar:horizontal\s*\{[^}]*height:\s*0/);
  assert.match(css, /::-webkit-scrollbar\s*\{[^}]*height:\s*0/);
  const stripped = css.replace(/\/\*[\s\S]*?\*\//g, "");
  assert.doesNotMatch(stripped, /scrollbar-width:\s*(thin|auto)/, "scrollbar-width other than none turns the webkit rules off in Chromium");
  assert.doesNotMatch(stripped, /scrollbar-color:/, "scrollbar-color turns the webkit rules off in Chromium");
  // Every stylesheet and component under src, chart views in subfolders included.
  const walk = (dir) => fs.readdirSync(dir, { withFileTypes: true }).flatMap((e) => (e.isDirectory() ? walk(new URL(e.name + "/", dir)) : [new URL(e.name, dir)]));
  for (const f of walk(new URL("../../src/", import.meta.url))) {
    if (!/\.(css|tsx|ts)$/.test(f.pathname)) continue;
    const t = fs.readFileSync(f, "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
    assert.doesNotMatch(t, /scrollbarWidth|scrollbarColor/, f.pathname);
    if (f.pathname.endsWith(".css")) {
      assert.doesNotMatch(t, /scrollbar-width:\s*(thin|auto)/, f.pathname);
      assert.doesNotMatch(t, /scrollbar-color:/, f.pathname);
      assert.doesNotMatch(t, /overflow-x:\s*scroll/, f.pathname);
    }
  }
});

test("Linux memory stat groups wrap on narrow layouts", () => {
  const css = fs.readFileSync(new URL("../../src/styles.css", import.meta.url), "utf8");
  assert.match(css, /\.linux-memory-stats\s*\{[^}]*flex-wrap:\s*wrap/);
  const view = fs.readFileSync(new URL("../../src/components/LinuxMemoryView.tsx", import.meta.url), "utf8");
  assert.equal((view.match(/className="stats linux-memory-stats"/g) ?? []).length, 2);
});

test("the handler is installed at startup", () => {
  const main = fs.readFileSync(new URL("../../src/main.tsx", import.meta.url), "utf8");
  assert.match(main, /installHScroll\(\)/);
});
