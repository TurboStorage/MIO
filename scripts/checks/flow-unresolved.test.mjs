// Unresolved I/O in the flow views: a path the capture could not resolve is never dropped, its bytes are in every total,
// and it is labelled by its process and volume ("chrome.exe → volume not read"). The word "unresolved" is never shown
// to the user. Internal names may keep it.
// Run: node --import ./scripts/checks/tsResolve.mjs --test scripts/checks/flow-unresolved.test.mjs
import assert from "node:assert/strict";
import test from "node:test";
import { readFileSync } from "node:fs";
import { buildSankey } from "../../src/components/charts/viz/flow/sankeyData.ts";
import {
  groupKeyOf, isUnresolvedGroup, isUnresolvedPath, isUnresolvedProgram, isUnresolvedProgramLabel, MUTED_HEX,
  programLabel, unresolvedGroupLabel, unresolvedNodeLabel, unresolvedProgramOf, UNRESOLVED_REASON, UNRESOLVED_ROOT,
  VOLUME_NOT_READ,
} from "../../src/components/charts/viz/flow/shared.ts";
import { laneKeys, isNeutralLane } from "../../src/components/charts/viz/flow/eventRainData.ts";

const LABEL = "chrome.exe → volume not read";

const treeWin = {
  n: "", p: "", c: [
    { n: "E:", p: "E:\\", c: [{ n: "data", p: "E:\\data", hr: 100, hw: 50, uo: 0, pr: [["a.exe", 100, 50]] }] },
    { n: "Unresolved", p: "Unresolved", c: [{ n: "chrome.exe", p: "Unresolved\\chrome.exe", hr: 30, hw: 0, uo: 2, pr: [["chrome.exe", 30, 0]] }] },
  ],
};

// The engine's shapes: Windows splits the path on "\\", so the unresolved program is a leaf under the Unresolved root;
// Linux splits on "/", so "Unresolved\\<program>" is one root-level leaf. Both must reach the flow.
const treeLinux = {
  n: "", p: "", c: [
    { n: "E:", p: "E:\\", c: [{ n: "data", p: "E:\\data", hr: 100, hw: 50, uo: 0, pr: [["a.exe", 100, 50]] }] },
    { n: "Unresolved\\chrome.exe", p: "Unresolved\\chrome.exe", f: true, hr: 30, hw: 0, uo: 2, pr: [["chrome.exe", 30, 0]] },
  ],
};

test("a leaf unresolved program is kept in both tree shapes (frontier drops leaf files otherwise)", () => {
  for (const tree of [treeWin, treeLinux]) {
    const m = buildSankey(tree);
    const into = m.links.filter((l) => l.to === "d:" + LABEL);
    assert.equal(into.reduce((s, l) => s + l.bps, 0), 30, "the unresolved 30 bytes/s reach the chrome.exe volume column");
    assert.ok(m.nodes.some((n) => n.col === 1 && n.label === "chrome.exe"), "the folder column names the program");
  }
});

test("an unresolved I/O is labelled process → volume, and the volume is named as not read", () => {
  assert.equal(VOLUME_NOT_READ, "volume not read");
  assert.equal(unresolvedGroupLabel("chrome.exe"), LABEL);
  assert.equal(unresolvedGroupLabel(""), "unknown process → volume not read");
  assert.equal(unresolvedProgramOf("Unresolved\\chrome.exe"), "chrome.exe");
  assert.equal(unresolvedProgramOf("Unresolved/firefox"), "firefox");
  assert.equal(groupKeyOf("Unresolved\\chrome.exe"), LABEL);
  assert.equal(groupKeyOf("Unresolved\\firefox"), "firefox → volume not read");
  assert.equal(isUnresolvedGroup(LABEL), true);
  assert.equal(isUnresolvedGroup("E:"), false);
});

test("the Sankey draws each unresolved process in its own volume column, labelled process → volume", () => {
  const m = buildSankey(treeWin);
  const drive = m.nodes.find((n) => n.col === 2 && n.label === LABEL);
  assert.ok(drive, "a volume-column node labelled process → volume");
  const into = m.links.filter((l) => l.to === drive.id);
  assert.equal(into.length, 1);
  assert.equal(into[0].dir, "r");
  assert.equal(into[0].bps, 30);
});

test("the totals include the unresolved bytes: every volume column sums to the whole flow", () => {
  const m = buildSankey(treeWin);
  const toDrives = m.links.filter((l) => l.to.startsWith("d:")).reduce((s, l) => s + l.bps, 0);
  assert.equal(toDrives, 100 + 50 + 30, "E: 150 and the unresolved 30 bytes/s");
});

test("the reason is said once, on the unresolved column, and only the data's own fact is stated", () => {
  assert.match(UNRESOLVED_REASON, /could not read a file path for this I\/O/);
  const src = readFileSync(new URL("../../src/components/charts/viz/flow/IoFlowSankey.tsx", import.meta.url), "utf8");
  assert.match(src, /isUnresolvedGroup\(n\.label\) && <title>\{UNRESOLVED_REASON\}<\/title>/);
});

test("folder-mode rain lanes put each unresolved process in its process → volume lane, outside the busy-folder slots", () => {
  const feed = [
    { p: "E:\\data\\a.bin" }, { p: "E:\\data\\b.bin" }, { p: "Unresolved\\chrome.exe" }, { p: "Unresolved\\pid 4312" },
  ];
  const lanes = laneKeys(feed, "folder");
  assert.equal(lanes.get("Unresolved\\chrome.exe"), LABEL);
  assert.equal(lanes.get("Unresolved\\pid 4312"), "pid 4312 → volume not read");
  assert.equal(lanes.get("E:\\data\\a.bin"), "E:\\data");
  assert.ok(isNeutralLane(LABEL));
  assert.ok(!isNeutralLane("E:"));
});

test("drive-mode rain lanes name the unresolved lane the same as the flow views", () => {
  const lanes = laneKeys([{ p: "Unresolved\\svchost.exe" }, { p: "D:\\x" }], "drive");
  assert.equal(lanes.get("Unresolved\\svchost.exe"), "svchost.exe → volume not read");
  assert.equal(lanes.get("D:\\x"), "D:");
});

test("the unresolved folder reads process → volume in 2D and 3D labels, other folders keep their name", () => {
  assert.equal(unresolvedNodeLabel("chrome.exe", "Unresolved\\chrome.exe"), LABEL);
  assert.equal(unresolvedNodeLabel("data", "E:\\data"), "data");
});

test("an unresolved program (pid N) is labelled by its pid, and the neutral colors are the muted tokens", () => {
  assert.equal(isUnresolvedProgram("pid 4312"), true);
  assert.equal(programLabel("pid 4312"), "pid 4312 (image not read)");
  assert.ok(isUnresolvedProgramLabel(programLabel("pid 4312")));
  assert.ok(!isUnresolvedProgramLabel(programLabel("svchost.exe")));
  assert.equal(programLabel("svchost.exe"), "svchost.exe");
  assert.equal(programLabel(""), "not attributed");
  assert.equal(MUTED_HEX.dark, "#b0b8c8");
  assert.equal(MUTED_HEX.light, "#4b546b");
  assert.ok(isUnresolvedPath("Unresolved"));
  assert.equal(UNRESOLVED_ROOT, "Unresolved");
});

test("no label a flow view can draw contains the word 'unresolved'", () => {
  const drawn = [
    LABEL, unresolvedGroupLabel(""), unresolvedNodeLabel("chrome.exe", "Unresolved\\chrome.exe"), unresolvedNodeLabel("Unresolved", "Unresolved"),
    programLabel("pid 1"), programLabel("chrome.exe"), groupKeyOf("Unresolved\\x"), UNRESOLVED_REASON,
    ...buildSankey(treeWin).nodes.map((n) => n.label), ...buildSankey(treeLinux).nodes.map((n) => n.label),
  ];
  for (const s of drawn) assert.doesNotMatch(s, /unresolved/i, `visible label "${s}" must not say unresolved`);
});

test("no visible view source shows the word 'unresolved' in JSX text, titles or labels", () => {
  const files = [
    "src/components/FlowView.tsx", "src/components/MapView.tsx", "src/components/ThreeView.tsx",
    "src/components/Panels.tsx", "src/components/FilesView.tsx", "src/components/rankings/shared.tsx", "src/App.tsx",
    "src/components/charts/viz/flow/IoFlowSankey.tsx", "src/components/charts/viz/flow/SessionHeatCalendar.tsx",
    "src/components/charts/viz/flow/LoadShareStack.tsx", "src/components/charts/viz/flow/eventRainData.ts",
    "src/components/charts/viz/flow/sankeyData.ts", "src/components/charts/viz/flow/shared.ts",
  ];
  for (const f of files) {
    const text = readFileSync(new URL("../../" + f, import.meta.url), "utf8");
    for (const [i, line] of text.split("\n").entries()) {
      if (!/unresolved/i.test(line)) continue;
      // Code identifiers, CSS class names, engine path literals and comments are internal; anything else is visible text.
      if (/^\s*(\/\/|\/\*|\*)/.test(line) || /className|classList|class=|id=|isUnresolved|UNRESOLVED_ROOT|Unresolved[\\/]|\bunresolved[A-Za-z]*\b\s*[:=(]|\.unresolved|unresolved_|\bunresolved\b:\s*number/.test(line)) continue;
      const literals = line.match(/"[^"]*"|`[^`]*`|>[^<{]*</g) ?? [];
      const visible = literals.filter((s) => /unresolved/i.test(s) && !/Unresolved[\\/]/.test(s));
      assert.deepEqual(visible, [], `${f}:${i + 1} shows the word in visible text: ${line.trim()}`);
    }
  }
});
