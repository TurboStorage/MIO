# Chart standard

This file describes how charts are built now. Each rule names its source file. Where the code does not follow a rule, the
Gaps section says so.

## Card and title row

- **ChartBox** (`src/components/ChartBox.tsx`) renders `<section class="dk-box cb-box">`. The card has a title row and then
  the chart. Props: `title`, `ariaLabel`, `rows` (optional CSV source), and the chart as children.
- The title row is `.cb-head` (`src/components/ChartBox.css`): a flex row, `align-items: center`,
  `justify-content: space-between`, `gap: var(--sp-2)`, `margin-bottom: var(--sp-1)`.
  - Left: the title in `.dk-sub` (`<div className="dk-sub">`).
  - Right: `ChartExport`, which renders the Export button.
- The card box is `.dk-box` (`src/styles.css` line 2535): `background: var(--glass-hi)`, `border-radius: 10px`,
  `padding: var(--sp-2) var(--sp-3)`.
- Title text in a card: `.dk-box .dk-sub` is `font-size: var(--fs-xs)`, `color: var(--muted)`, `margin-bottom: var(--sp-1)`
  (`src/styles.css` line 2543). Inside `.cb-head` the margin is set to 0 (`src/components/ChartBox.css`).
- Charts that sit in a card of their own (not ChartBox) put `ChartExport` in their own title row. The chart-export check
  accepts any `section` or `figure` that holds `ChartExport`, `ChartBox` or `ExportMenu`.

## Export

Three components make up the export path.

- **ExportMenu** (`src/components/ExportMenu.tsx`, `ExportMenu.css`): one button with `label` (default "Export") and the
  `DownloadIcon`. The button has class `btn xm-trigger`. Clicking it opens a popover of items. Each item has `id`,
  `label`, optional `title` and `disabled`, and `onSelect`. A failed item shows its error next to the button
  (`.xm-note`, floating, so the row's height does not change) until the next pick. Escape and an outside click close the
  popover.
- **ChartExport** (`src/components/ChartExport.tsx`): wraps ExportMenu for a chart card. Without `items` it builds:
  - "Chart as PNG image": `captureElement(card, 2)`, a 2x PNG of the card.
  - "Chart as SVG": the largest SVG in the card (`chartSvgWithin`). A card with no SVG gets the error "This chart draws
    no SVG; use the PNG."
  - "Chart data as CSV": only when the caller passes `rows`.
  - With `items`, it uses the caller's items and adds no CSV. The Analysis tab uses this (`src/components/AnalysisView.tsx`).
- The card is found from the DOM position of the anchor: the nearest `section`, `figure` or `.dk-box`. No ref is needed.
  The file name is the `title` prop, or the card's own `.dk-sub`, `h3`, `h4` or `figcaption` text, through
  `safeExportName`.
- **Save path:** every file goes through `saveFile` in `src/export/save.ts`. CSV is built by `toCsv` in
  `src/exportCsv.ts`. PNG capture is `src/export/screenshot.ts`. SVG is `src/export/svgExport.ts`.
- **WebGL:** `src/export/webglPreserve.ts` patches `HTMLCanvasElement.prototype.getContext` so every WebGL context gets
  `preserveDrawingBuffer: true`, so a capture is not blank. `screenshot.ts` imports it. `Live3DStage.ts` and `Plot3D.tsx`
  also pass the flag directly.

Check: `scripts/checks/chart-export.test.mjs` fails on a chart card with no Export menu. Its allowlist has two entries:
`src/App.tsx` (the view shell, which hosts whole views) and `src/components/AnalysisView.tsx` (its charts are canvases,
not cards).

## Analysis tab export

`src/components/AnalysisView.tsx` renders `<ChartExport title={exportBase} items={analysisExportItems} />` inside
`.analysis-export-slot`. The items, in order:

1. "Chart as PNG image": the chart canvas through `toBlob`, saved as PNG. Disabled when there is no chart yet.
2. "Chart as PNG in SVG (not vector)": the canvas PNG wrapped in an SVG file with a caption (`buildSvgWithCaption`).
   Disabled when there is no chart yet.
3. "Analysis HTML report": `buildAnalysisReportHtml` (`src/export/analysisReport.ts`), one self-contained HTML file.
4. "PTS HTML report": `buildPtsHtml` for a SNIA PTS run. Disabled when the run is not PTS.

The Analysis export button sits in the result toolbar, not in a card title row, so it uses the default `.btn` size.

## Frame and body

- **Body wrapper:** `.axc` is `position: relative; width: 100%` (`src/styles.css` line 2811). Canvas and SVG fill it at
  `width: 100%; height: 100%` (line 2815).
- **Body height:** each chart takes a `height` prop in pixels. Defaults in `src/components/AxisChart.tsx`: `LineChartInner`
  110 (line 248), `ScatterInner` 150 (line 530), `BarInner` 120 (line 733), `HeatmapChart` 220 (line 841),
  `MarkChartInner` 180 (line 1086). Views pass their own values; the most common are 130, 170, 150, 190 and 230 px (counted
  across `src/components` and `src/charts`). Heights from 115 to 480 px are used.
- **Full screen:** `AxisChart` adds a `.axc-full` button (`src/styles.css` line 3220) that opens a modal at
  `max(360, 62% of window height)` px. The modal has a header: title in `<b>` at `--fs-base` and sub text at `--fs-sm`.
  The legend sits in that header only (`src/components/AxisChart.tsx`, the `Expandable` component).
- **Legend:** `AxisChart` passes a legend list to the wrapper as `data-chart-legend`, used by the SVG export. The legend is
  drawn in the full-screen header only. Inline charts draw no legend of their own.
- **Takeaway:** only the flow views have a takeaway line: `<p className="viz-flow-take">`, styled in
  `src/components/charts/viz/flow/flow.css` line 21. Other views write their own caption text.
- **Meta line:** there is no shared meta-line component or class. Views write their own sub-line text.

## Type

- Chart text uses the scale in `src/styles.css`: `--fs-xs` (11px) for card titles, `--fs-sm` (12px) for sub text and the
  canvas axis text, `--fs-base` (13px) for the full-screen title. `scripts/checks/type-and-hue.test.mjs` enforces the tokens.
- Canvas text cannot read a CSS variable. `AXIS_FONT_PX = 12` (`src/charts/oneResult.ts` line 326) is written as a number.
  The type check requires canvas and exported-HTML font sizes to be on the scale.
- Numbers use `.mono` (`src/styles.css` line 240): `font-family: var(--font-mono)` and `font-variant-numeric: tabular-nums`.

## Ticks and axes

- **Linear ticks:** `niceTicks(lo, hi, n = 4)` in `src/components/AxisChart.tsx` line 54, and `niceTicks(lo, hi, count = 5)`
  in `src/charts/perSecond.ts` line 663. Two implementations exist.
- **Log ticks:** `logTicks125` in `src/charts/oneResult.ts` line 340 (1, 2, 5 steps).
- **Time labels:** seconds from the run's zero, as the `-4s`, `-2s` and `now` labels in the Analysis throughput chart show.

## Formatters

- **Bytes and rates:** `fmtBytes` and `fmtRate` in `src/format.ts` (lines 1 and 23). Also defined in
  `src/components/charts/viz/flow/shared.ts` (lines 93 and 106) and `fmtBytes` in `src/charts/rowDetail.ts` (line 16),
  which rounds differently.
- **Numbers:** `fmtNum` is defined in `src/components/charts/viz/results/vizMath.ts` (line 100, with a digits argument),
  `src/components/disks/units.ts` (line 8) and `src/ptsCharts.ts` (line 25). Each rounds differently.
- **Microseconds:** `fmtUs` in `src/charts/rowDetail.ts` line 14.

## Colour

Chart code takes colour from CSS variables. The only literals are the tool colours and the canvas defaults.

- **Direction:** `--read` and `--write`. Dark theme `--read: #38e0f8`, `--write: #fcc83c` (`src/styles.css` lines 62-63).
- **Workload categories:** `--cat-consumer` `#338ced`, `--cat-prosumer` `#f59e0b`, `--cat-enterprise` `#0aac23`,
  `--cat-pts` `#2dd4bf`, `--cat-custom` `#94a3b8` (`src/styles.css` lines 37-41).
- **Tools:** `TOOL_COLORS` in `src/charts/compare.ts` (line 470). `toolColor()` (line 493) gives an unknown tool a colour
  from its name.
- **Forbidden hues:** no magenta or violet. `scripts/checks/type-and-hue.test.mjs` checks hex, rgb and colour names.
- **Contrast:** `scripts/checks/contrast.mjs` checks, in all five themes, text colours at 4.5:1 and workload colours at
  3:1 on every surface. The multiverse theme may have a white popup; the script exempts it (its header comment).

## Checks

- `scripts/checks/type-and-hue.test.mjs`: font sizes and hues.
- `scripts/checks/chart-export.test.mjs`: every chart card has an Export menu.
- `scripts/checks/contrast.mjs`: colour contrast in all themes.
- `scripts/checks/theme-tokens.test.mjs`: theme token sets.
- `scripts/checks/analysis-report.test.mjs`: the Analysis view uses `ChartExport` and no ad hoc download.

## Files

- `src/components/ChartBox.tsx`, `ChartBox.css`: the card and its title row.
- `src/components/ChartExport.tsx`: the Export wrapper for a card, or for a view with its own items.
- `src/components/ExportMenu.tsx`, `ExportMenu.css`: the menu.
- `src/components/AxisChart.tsx`: `LineChart`, `ScatterChart`, `BarChart`, `MatrixView`, the full-screen wrapper,
  `niceTicks`, `cssVar`.
- `src/components/AnalysisView.tsx`: the Analysis tab and its export items.
- `src/charts/`: tick, series and data code. `src/charts/compare.ts`: `TOOL_COLORS`.
- `src/export/`: `save.ts`, `screenshot.ts`, `svgExport.ts`, `webglPreserve.ts`, `analysisReport.ts`. `src/exportCsv.ts`: CSV.

## Gaps

- Live drive charts, recovery timelines, temperature and drive profile charts supply CSV rows. Other cards can be image-only. In Analysis, export row totals or selected samples and passes separately.
- The Analysis charts are canvases, so their PNG is the canvas alone, not the card. Its SVG is a PNG wrapped in SVG, not a
  vector drawing.
- The `App.tsx` view shell is allowlisted, so the view containers it hosts are not checked for an Export menu.
- Formatters and `niceTicks` are defined in more than one module (see Formatters and Ticks).
- Chart body heights have no tier tokens. Each view passes its own pixel height.
- There is no shared meta-line or takeaway component.
