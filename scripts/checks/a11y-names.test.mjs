// Source-level guards for the accessibility pass: accessible names, valid ARIA roles on lists and options.
//   node --test scripts/checks/a11y-names.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const src = (rel) => readFileSync(new URL(`../../${rel}`, import.meta.url), "utf8").replace(/\r\n/g, "\n");

test("benchmark review names the dialog, closes on Escape and keeps a distinct Cancel action", () => {
  const dialog = src("src/components/BenchRunner.tsx").split('aria-labelledby="bench-review-title"')[1]?.split("document.body")[0];
  assert.ok(dialog);
  assert.match(dialog, /event\.key !== "Escape"[\s\S]*?setStartReview\(null\)/);
  assert.match(dialog, /onClick=\{\(\) => setStartReview\(null\)\}>Cancel<\/button>/);
});

test("benchmark form names TRIM directly and keeps the write notes as a list", () => {
  assert.match(src("src/components/BenchSetupWizard.tsx"), /<select\s+className="be-in"\s+aria-label="Pre-pass TRIM"/);
  assert.match(src("src/components/PreRunSummary.tsx"), /<ul className="prs-notes">/);
});

test("command palette: the listbox is named and buttons carry role=option, not nested under a role=option li", () => {
  const s = src("src/components/Overlays.tsx");
  assert.match(s, /<ul id=\{listId\} role="listbox" aria-label="Matches">/);
  assert.match(s, /<li key=\{it\.kind \+ it\.v\} role="none">/);
  assert.match(s, /<button id=\{optId\(i\)\} tabIndex=\{-1\} role="option" aria-selected=\{i === idx\}/);
  assert.match(s, /role="combobox"[\s\S]*aria-activedescendant=\{items\.length \? optId\(idx\) : undefined\}/);
  assert.doesNotMatch(s, /<li key=\{it\.kind \+ it\.v\} role="option"/);
});

test("drive strips: buttons are not given role=listitem inside the list container", () => {
  const s = src("src/components/rankings/shared.tsx");
  assert.doesNotMatch(s, /<button[^>]*role="listitem"/);
  assert.doesNotMatch(s, /^\s*role="listitem"$/m);
  assert.match(s, /className="drive-strip"\s*\n\s*role="group"/);
});

test("saved runs in Results: run buttons are not role=listitem (they carry aria-pressed)", () => {
  const s = src("src/components/AnalysisView.tsx");
  assert.doesNotMatch(s, /<button[^>]*role="listitem"/);
  assert.match(s, /className="analysis-run-list" role="group" aria-label="Saved runs"/);
});

test("flow charts: each svg with role=img has an accessible name", () => {
  for (const rel of [
    "src/components/charts/viz/flow/IoFlowSankey.tsx",
    "src/components/charts/viz/flow/LoadShareStack.tsx",
    "src/components/charts/viz/flow/SessionHeatCalendar.tsx",
  ]) {
    const s = src(rel);
    const svgs = s.match(/<svg[^>]*role="img"[^>]*>/g) ?? [];
    assert.ok(svgs.length > 0, rel);
    for (const tag of svgs) assert.match(tag, /aria-label="/, `${rel}: ${tag.slice(0, 80)}`);
  }
});

test("pin toggles in GPU and Memory tables are named, and their header cell is labelled", () => {
  for (const rel of ["src/components/GpuView.tsx", "src/components/MemoryView.tsx"]) {
    const s = src(rel);
    assert.match(s, /className=\{"pin-btn"[^}]*\}\s*title=\{isPin \? "Unpin program" : "Pin program"\} aria-label=\{isPin \? "Unpin program" : "Pin program"\}/, rel);
    assert.match(s, /<th><span className="sr-only">Pin<\/span><\/th>/, rel);
  }
});

test("clickable table rows are keyboard reachable and run their own click handler on Enter or Space", () => {
  for (const rel of ["src/components/BenchRunner.tsx", "src/components/disks/shared.tsx", "src/components/GpuView.tsx", "src/components/MemoryView.tsx", "src/components/ReplayView.tsx"]) {
    const s = src(rel);
    const rows = s.split("\n").filter((l) => l.includes("<tr ") && l.includes("br-tr") && l.includes("onClick"));
    assert.ok(rows.length > 0, rel);
    for (const r of rows) assert.match(r, /tabIndex=\{0\} onKeyDown=\{activateRowOnKey\}/, `${rel}: ${r.trim().slice(0, 80)}`);
  }
  const a11y = src("src/a11y.ts");
  assert.match(a11y, /e\.target !== e\.currentTarget\) return;/);
  assert.match(a11y, /e\.currentTarget\.click\(\)/);
  assert.match(src("src/styles.css"), /\.br-tr:focus-visible \{ outline: 2px solid var\(--accent\)/);
});

test("landmarks: the health strip is a named section and the run library is a named aside and the analysis views are a named nav; the top bar has one view heading", () => {
  assert.match(src("src/components/HealthStrip.tsx"), /<section className="health-strip" aria-label="Capture and bench status">/);
  assert.match(src("src/components/AnalysisView.tsx"), /<aside className="dk-box analysis-nav" aria-label="Run library">[\s\S]*<nav className="analysis-views" aria-label="Analysis views">/);
  assert.match(src("src/App.tsx"), /<header className="topbar glass">\n\s*<h1 className="sr-only">\{activeLane\.label\}: /);
});

test("chart canvases have a text alternative: a summary through aria-describedby, and named heat maps", () => {
  const s = src("src/components/AxisChart.tsx");
  assert.match(s, /export const ChartDescribedBy = createContext/);
  assert.match(s, /<ChartDescribedBy\.Provider value=\{summaryId\}>\{children\}<\/ChartDescribedBy\.Provider>/);
  assert.match(s, /\{summary && <p id=\{summaryId\} className="sr-only">\{summary\}<\/p>\}/);
  assert.equal((s.match(/<canvas role="img" aria-describedby=\{describedBy\} /g) ?? []).length, 4);
  assert.match(s, /aria-label=\{`Heat map, \$\{rows\} rows by \$\{cols\} columns/);
  assert.match(s, /aria-label=\{`Cell heat map, /);
});

test("bench progress: a polite live region with a throttled announcement (every 5 s, or at once on a phase change)", () => {
  const hub = src("src/components/BenchProgressHub.tsx");
  assert.match(hub, /function ProgressAnnouncer\(/);
  assert.match(hub, /<div className="sr-only" aria-live="polite">\{announced\}<\/div>/);
  assert.match(hub, /<ProgressAnnouncer text=\{progressText\} phaseKey=\{progressPhase\} \/>/);
  assert.match(hub, /const announced = useThrottledText\(text, phaseKey\)/);
  const a11y = src("src/a11y.ts");
  assert.match(a11y, /export function useThrottledText\(text: string, phaseKey: string, everyMs = 5000\)/);
  assert.match(a11y, /phaseChanged \|\| Date\.now\(\) - lastShown\.current >= everyMs/);
});

test("the two BenchEditor headers that were empty are named", () => {
  const s = src("src/components/BenchEditor.tsx");
  assert.match(s, /<th><span className="sr-only">Stop value<\/span><\/th>/);
  assert.match(s, /<th><span className="sr-only">Actions<\/span><\/th>/);
});

test("system flow canvas is a named image; timeline slider reports its position in words and its canvas is hidden", () => {
  const flow = src("src/components/SystemFlowView.tsx");
  assert.match(flow, /<canvas\s+ref=\{cvRef\}\s+role="img"\s+aria-label="System data flow:/);
  const tl = src("src/components/Timeline.tsx");
  assert.match(tl, /aria-valuetext=\{playhead == null \? "Live"/);
  assert.match(tl, /<canvas ref=\{cv\} aria-hidden="true" \/>/);
});
