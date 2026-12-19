// Every chart card carries the shared Export menu. A card is a <section> or <figure> that draws a chart (an SVG, a canvas,
// or one of the chart components) and holds no ChartExport, ChartBox or ExportMenu. Static and approximate: a nested
// card counts with its outer container, so an outer container that only wraps cards is allowlisted by name.
// Allowlist entries name a view container, not a chart, or a file another worker owns; remove an entry when it is fixed.
// Run: npm run check  (or node --test scripts/checks/chart-export.test.mjs).
import assert from "node:assert/strict";
import test from "node:test";
import { readFileSync, readdirSync, statSync } from "node:fs";
import { join, relative } from "node:path";
import { fileURLToPath } from "node:url";

const SRC = fileURLToPath(new URL("../../src", import.meta.url));
const ROOT = fileURLToPath(new URL("../..", import.meta.url));

const ALLOW = new Map([
  ["src/App.tsx", "the view shell that hosts whole views (SystemFlowView and the others), not a chart card"],
  ["src/components/AnalysisView.tsx", "the Analysis tab, owned by another worker"],
]);

const CHART = /<svg|<canvas|<(LineChart|BarChart|ScatterChart|MatrixView|Plot3D|SeriesChart|Treemap|LiveCharts|LiveDrivePressure|Splom|SparkGrid|WhoLoads|RwStream|SizeTimeHeat|CpuCostTrail|LoadSpace3D|LatencyRidge3D|MatrixViews|RecoveryTimeline|PercentileSkyline|LatencySpectrogram|AbDiffRidge|DriveFingerprint|DriveMapVolume|QdSweepCurves|WorkerFairness|IoFlowSankey|EventRain|LoadShareStack|SessionHeatCalendar|DriveExtrasViews|PerSecondViews|OneResultViews|BlockAnalysisViews|CompareView|RowDetailViews|LatencyPressureView|Ridge|Spectrogram)\b/;

function walk(dir, out = []) {
  for (const f of readdirSync(dir)) {
    const p = join(dir, f);
    if (statSync(p).isDirectory()) walk(p, out);
    else if (f.endsWith(".tsx")) out.push(p);
  }
  return out;
}

test("every chart card has the shared Export menu", () => {
  const missing = [];
  for (const p of walk(SRC)) {
    const rel = relative(ROOT, p).replaceAll("\\", "/");
    if (ALLOW.has(rel) || /ThreeView|folder3d/.test(rel)) continue;
    const lines = readFileSync(p, "utf8").split("\n");
    lines.forEach((line, i) => {
      const tag = line.match(/<(section|figure)\b/)?.[1];
      if (!tag) return;
      let depth = 0, end = i;
      for (let j = i; j < lines.length; j++) {
        depth += (lines[j].match(new RegExp(`<${tag}\\b`, "g")) || []).length - (lines[j].match(new RegExp(`</${tag}>`, "g")) || []).length;
        if (depth <= 0) { end = j; break; }
      }
      const block = lines.slice(i, end + 1).join("\n");
      if (!CHART.test(block)) return;
      if (/ChartExport|ChartBox|ExportMenu/.test(block)) return;
      missing.push(`${rel}:${i + 1} <${tag}>`);
    });
  }
  assert.deepEqual(missing, [], `chart cards without the Export menu:\n${missing.join("\n")}`);
});
