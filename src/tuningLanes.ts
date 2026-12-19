/**
 * Lane layout for the Tuning view: which group sits in which lane. Pure functions, so the node check can test them.
 */

/** Groups in a fixed reading order (storage first, background work and antivirus last); any other group keeps its place after them. */
const GROUP_ORDER = ["Storage stack", "Storage", "Power", "CPU and power", "Memory", "File system", "Mounts", "Background work", "Antivirus"];
const rank = (g: string) => {
  const i = GROUP_ORDER.indexOf(g);
  return i === -1 ? GROUP_ORDER.length : i;
};

/** Lane count by the width of the list: three lanes from 1200 px, two from 820 px, one below that. */
export const laneCountFor = (width: number) => (width >= 1200 ? 3 : width >= 820 ? 2 : 1);

/**
 * Puts each group into one lane so the lanes end at about the same height. Groups are placed largest first (by card
 * count) into the least-loaded lane; each lane then lists its groups in reading order, and the lanes read left to
 * right by their first group.
 */
export function assignLanes(groups: { name: string; cards: number }[], lanes: number): string[][] {
  const bins = Array.from({ length: Math.max(1, lanes) }, () => ({ names: [] as string[], load: 0 }));
  const largestFirst = [...groups].sort((a, b) => b.cards - a.cards || rank(a.name) - rank(b.name));
  for (const g of largestFirst) {
    const bin = bins.reduce((best, b) => (b.load < best.load ? b : best));
    bin.names.push(g.name);
    bin.load += g.cards;
  }
  return bins
    .filter((b) => b.names.length > 0)
    .map((b) => [...b.names].sort((x, y) => rank(x) - rank(y)))
    .sort((a, b) => rank(a[0]) - rank(b[0]));
}
