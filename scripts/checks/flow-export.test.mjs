// The two full-bleed flow canvases carry the shared ChartExport in their own toolbar or control lane: the River and Routes
// canvas (FlowView) and the System data-flow diagram (SystemFlowView). Both are canvases, so the menu offers PNG only.
// Run: node --test scripts/checks/flow-export.test.mjs
import assert from "node:assert/strict";
import test from "node:test";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

const read = (rel) => readFileSync(fileURLToPath(new URL(`../../src/components/${rel}`, import.meta.url)), "utf8");

for (const file of ["FlowView.tsx", "SystemFlowView.tsx"]) {
  test(`${file} imports and renders ChartExport`, () => {
    const src = read(file);
    assert.match(src, /import \{ ChartExport \} from "\.\/ChartExport";/, `${file} must import ChartExport`);
    assert.match(src, /<ChartExport\b/, `${file} must render <ChartExport>`);
  });
  test(`${file} offers PNG only (a canvas has no SVG to save)`, () => {
    assert.match(read(file), /<ChartExport[^>]*formats=\{\["png"\]\}/, `${file} must pass formats={["png"]}`);
  });
}
