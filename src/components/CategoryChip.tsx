import { CATEGORY_BY_ID, type BenchCategory, type CategoryId } from "../benchmarks/categories";
import "./BenchCategory.css";

/**
 * A workload category as a chip: a coloured glyph and the category label. The glyph is decorative (aria-hidden) and the
 * label is the text a reader and a screen reader get, so the colour is never the only signal.
 */
export function CategoryChip({ id, title }: { id: CategoryId; title?: string }) {
  const c: BenchCategory = CATEGORY_BY_ID[id];
  return (
    <span className={`cat-chip cat-${c.id}`} title={title ?? c.blurb}>
      <span className="cat-chip-glyph" aria-hidden="true">{c.glyph}</span>
      <span>{c.label}</span>
    </span>
  );
}
