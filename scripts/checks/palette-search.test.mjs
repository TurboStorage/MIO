import assert from "node:assert/strict";
import test from "node:test";
import { LANES } from "../../src/navigation.ts";
import { searchPaletteItems } from "../../src/paletteSearch.ts";

const sampleRuns = [
  {
    id: 101,
    when: Date.UTC(2026, 11, 3, 18, 0, 0),
    drive: "G:",
    drive_model: "Phison E18 B47R",
    label: "Post-filter baseline C1-C4",
    size_mb: 1024,
    secs: 15,
    status: "completed",
    outcome: "complete",
    fixture_only: false,
    results: [{ name: "SEQ 1M Q8 read" }],
  },
  {
    id: 102,
    when: Date.UTC(2026, 11, 2, 12, 0, 0),
    drive: "C:",
    drive_model: "Samsung 990 PRO",
    label: "IOPS Test: SNIA PTS 2.0.2 (Enterprise)",
    size_mb: 1024,
    secs: 60,
    status: "stopped",
    outcome: "partial",
    fixture_only: false,
    results: [{ name: "RND 4K Q32 T4" }],
  },
  {
    id: 103,
    when: Date.UTC(2026, 11, 1, 9, 0, 0),
    drive: "M:",
    label: "Fixture smoke check",
    size_mb: 64,
    secs: 1,
    status: "interrupted",
    outcome: "interrupted",
    fixture_only: true,
    results: [],
  },
];

test("palette searches saved run metadata by label, drive, model, outcome, and row name", () => {
  const byModel = searchPaletteItems("Phison E18", { lanes: LANES, drives: [], runs: sampleRuns, paths: [], procs: [] });
  assert.equal(byModel.filter((i) => i.kind === "run").length, 1);
  assert.equal(byModel.find((i) => i.kind === "run")?.v, "101");

  const byOutcome = searchPaletteItems("partial", { lanes: LANES, drives: [], runs: sampleRuns, paths: [], procs: [] });
  assert.deepEqual(byOutcome.filter((i) => i.kind === "run").map((i) => i.v), ["102"]);

  const byRow = searchPaletteItems("SEQ 1M Q8", { lanes: LANES, drives: [], runs: sampleRuns, paths: [], procs: [] });
  assert.deepEqual(byRow.filter((i) => i.kind === "run").map((i) => i.v), ["101"]);

  const bySource = searchPaletteItems("fixture", { lanes: LANES, drives: [], runs: sampleRuns, paths: [], procs: [] });
  assert.deepEqual(bySource.filter((i) => i.kind === "run").map((i) => i.v), ["103"]);
});

test("palette returns lanes, drives, saved runs, processes, and paths together", () => {
  const all = searchPaletteItems("", {
    lanes: LANES,
    drives: [{ d: "G:", label: "Test NVMe", total: 1000, free: 500, fs: "NTFS" }],
    runs: sampleRuns,
    paths: ["G:\\bench\\run1.json"],
    procs: ["fio.exe"],
  });
  assert.ok(all.some((i) => i.kind === "lane" && i.v === "results"));
  assert.ok(all.some((i) => i.kind === "drive" && i.v === "G:"));
  assert.ok(all.some((i) => i.kind === "run" && i.v === "101"));
  assert.ok(all.some((i) => i.kind === "proc" && i.v === "fio.exe"));
  assert.ok(all.some((i) => i.kind === "path" && i.v === "G:\\bench\\run1.json"));
});
