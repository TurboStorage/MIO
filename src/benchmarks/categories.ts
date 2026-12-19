// The workload categories of the Benchmark view, in picker order. One source for the picker tabs, the workload cards,
// the preset list, the saved-runs list and the results header. Each category has a text label and a glyph, so colour
// is never the only signal; the colour itself lives in src/styles.css as --cat-<id> (dark and light themes).
import { LANES, type Benchmark, type Lane } from "./kit";
import { BENCHMARKS } from "./index";

export type CategoryId = Lane | "pts";

export interface BenchCategory {
  id: CategoryId;
  /** Tab, card and list label. */
  label: string;
  /** One-line audience, shown as the tab tooltip. */
  blurb: string;
  /** Shape glyph, aria-hidden; distinct per category so the chip reads without colour. */
  glyph: string;
}

export const CATEGORIES: BenchCategory[] = [
  { id: "consumer", label: "Consumer", blurb: "Short runs, what the drive feels like day to day", glyph: "●" },
  { id: "prosumer", label: "Prosumer", blurb: "Sustained writes, recovery and application patterns", glyph: "▲" },
  { id: "enterprise", label: "Enterprise", blurb: "Steady state, tails, large spans, published suites", glyph: "■" },
  { id: "pts", label: "SNIA PTS 2.0.2", blurb: "Official PTS tests and MapIO profiles; needs a raw drive for a PTS result", glyph: "◆" },
  { id: "custom", label: "Custom", blurb: "Your own tests and the empty template", glyph: "○" },
];

export const CATEGORY_BY_ID: Record<CategoryId, BenchCategory> = Object.fromEntries(CATEGORIES.map((c) => [c.id, c])) as Record<CategoryId, BenchCategory>;

/** The category a built-in benchmark belongs to: PTS presets carry their own tab, everything else follows its lane. */
export function categoryOf(b: Pick<Benchmark, "lane" | "pts">): BenchCategory {
  return b.pts ? CATEGORY_BY_ID.pts : CATEGORY_BY_ID[b.lane];
}

/**
 * The category of a saved run. A run that stores its category (`category`, set at run start from the profile's lane)
 * uses it. Older runs do not store it, so their label is matched to a built-in benchmark name; anything else
 * (renamed or your own profile) is Custom.
 */
export function categoryForRun(run: { category?: string; label?: string }, benchmarks: Benchmark[] = BENCHMARKS): BenchCategory {
  const stored = run.category && CATEGORIES.find((c) => c.id === run.category);
  if (stored) return stored;
  const hit = run.label ? benchmarks.find((b) => b.name === run.label) : undefined;
  return hit ? categoryOf(hit) : CATEGORY_BY_ID.custom;
}

/** The category id a profile is saved under at run start: PTS profiles are "pts", others follow their lane, else custom. */
export function categoryIdOfProfile(profile: { lane?: string; pts?: unknown }): CategoryId {
  if (profile.pts) return "pts";
  const hit = CATEGORIES.find((c) => c.id === profile.lane);
  return hit ? hit.id : "custom";
}

/** Lane titles the editor's preset list uses, with the category glyph in front. */
export function laneTitleWithGlyph(lane: Lane): string {
  const title = LANES.find((l) => l.id === lane)?.title ?? lane;
  return `${CATEGORY_BY_ID[lane].glyph} ${title}`;
}
