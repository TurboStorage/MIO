# Layout standard

This file describes what the code does now. Each value names its source. If the code changes, change this file in the same
commit.

## Tokens

All tokens are in `:root` in `src/styles.css`.

**Spacing** (`src/styles.css` lines 46-51):

| Token | Value |
|---|---|
| `--sp-1` | 4px |
| `--sp-2` | 8px |
| `--sp-3` | 12px |
| `--sp-4` | 16px |
| `--sp-5` | 24px |
| `--sp-6` | 32px |

**Type** (`src/styles.css` lines 54-59):

| Token | Value |
|---|---|
| `--fs-xs` | 11px |
| `--fs-sm` | 12px |
| `--fs-base` | 13px |
| `--fs-lg` | 15px |
| `--fs-xl` | 18px |
| `--fs-2xl` | 24px |

The smallest font size is 11px. `scripts/checks/type-and-hue.test.mjs` fails on a raw px or rem font size in CSS or React
styles, and on a `font-size` that is not a `var(--fs-*)` token.

**Radius** (`src/styles.css` lines 7-11):

| Token | Value |
|---|---|
| `--r-sm` | 6px |
| `--r-md` | 8px |
| `--r-lg` | 12px (also `--radius`) |
| `--r-pill` | 999px |

Exceptions in use:

- `.dk-box` sets `border-radius: 10px` (`src/styles.css` line 2537). This is a literal, not a token.
- In the multiverse theme all three radius tokens are 0 (`src/styles.css` lines 207-209).

**Colour** is set per theme. Dark is the `:root` base; light, glacier, quartz and multiverse have their own blocks
(`src/styles.css`, `:root[data-theme=...]`). Role tokens include `--text`, `--muted`, `--line`, `--line-strong`,
`--glass`, `--glass-strong`, `--glass-hi`, `--btn`, `--btn-hover`, `--accent`, `--read`, `--write`, `--del` and the
`--cat-*` workload colours (`src/styles.css` lines 16-80).

## Spacing use

- Padding, gap and margin values in `src/styles.css` are the `--sp-*` tokens. A grep for a padding value that starts with a
  px number finds none.
- The card (`.dk-box`) padding is `var(--sp-2) var(--sp-3)`: 8px top and bottom, 12px left and right
  (`src/styles.css` lines 2535-2541).
- The parent sets spacing with `gap`. Examples: `.dk-grid` (`gap: var(--sp-2)`, `src/styles.css` line 2528 onward);
  `.cb-head` (`gap: var(--sp-2)`, `src/components/ChartBox.css`); `.analysis-layout` (`gap: var(--sp-3)`,
  `src/styles.css` line 2548 onward).
- Known exception: `[id^="bench-"] { scroll-margin-top: 78px; }` (`src/styles.css` line 4693). It is a header offset, not a
  spacing token.

## Controls

- Buttons (`.btn`, `.icon-btn`) have no shared height. Their height comes from their padding (`var(--sp-1) var(--sp-3)`,
  `src/styles.css` lines 604-616) and their text.
- Some controls have a 32px minimum height where their own rule sets it, for example the sidebar buttons in
  `src/styles.css` line 2580 and the close button in `src/styles.css` line 3235.
- Icon-only buttons get a 32px square only in the rules that name them: `button:has(> .ico-close)` and similar
  (`src/styles.css` line 3238), `.axc-close` (line 3235), `.be-ic:has(> svg)` (line 3242).
- The `.xm-trigger` in a chart card title row uses `padding: var(--sp-1) var(--sp-2)`, `font-size: var(--fs-xs)` and
  `min-height: 0` (`src/components/ChartBox.css`).

## Grid and lanes

- `.dk-grid`: two equal columns, `repeat(2, minmax(0, 1fr))`, `gap: var(--sp-2)` (`src/styles.css` line 2528).
  `.dk-grid.one` is one column (line 3510). `.dk-grid.dk-grid-tops` aligns card tops (line 2534).
- `.analysis-layout`: a fixed side column `minmax(236px, 266px)` and a fluid column `minmax(0, 1fr)` (`src/styles.css`
  line 2548 onward).
- Chart title rows: `.cb-head` is `display: flex; align-items: center; justify-content: space-between; gap: var(--sp-2);`
  (`src/components/ChartBox.css`). The title is on the left and the Export menu on the right. `ChartBox` uses this row.
- Analysis toolbar: `.analysis-result-toolbar` is a flex row with `gap: var(--sp-3)` (inline style in
  `src/components/AnalysisView.tsx`). The export slot sits at the right end with `margin-left: auto`
  (`.analysis-export-slot`, `src/styles.css`).

Not enforced: equal gaps between siblings in a row, and equal top and bottom insets. No test measures them. The file
`scripts/layoutCheck.mjs` checks overflow, clipped text and content leaving its container at several widths in both
themes. It does not check symmetry.

## Breakpoints

Breakpoints are not one set. These `max-width` or `min-width` values appear in `src/styles.css`: 620, 640, 720, 760, 820,
900, 960, 1020, 1050, 1100, 1280 and 1360 px. Component files add 520 px (`src/components/charts/latencyPressure.css`),
620 px (`src/components/charts/compare.css`), 640 px (`src/components/ProbeView.css`) and 720 px
(`src/components/charts/import.css`). The 1100 px breakpoint is the common one: it drops `.dk-grid` to one column
(`src/styles.css` line 2872 onward) and changes the main body grid (line 1598).

One set has not been adopted. Moving every media query to one set is future work.

## Checks

- `npm run check` runs `scripts/checks/type-and-hue.test.mjs` (font sizes; no magenta or violet colours),
  `scripts/checks/chart-export.test.mjs` (every chart card has an Export menu) and `scripts/checks/contrast.mjs` (text
  at 4.5:1 and workload colours at 3:1 on each surface, in all five themes).
- `scripts/checks/theme-tokens.test.mjs` checks the theme token sets.
- `npm run layout` runs `scripts/layoutCheck.mjs` (overflow and clipping only).
- Spacing, control heights and symmetry are not measured by a test. The DOM symmetry check in the pro-ui-layout skill is
  run by hand.
