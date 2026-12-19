// One chart card: a title row with the shared Export menu (PNG of the card, SVG of the chart, CSV when rows are given),
// then the chart. Charts that already sit in a card of their own use ChartExport in their title row instead.
import type { ReactNode } from "react";
import { ChartExport, type ChartRows } from "./ChartExport";
import "./ChartBox.css";

export function ChartBox({ title, ariaLabel, rows, children }: { title: string; ariaLabel?: string; rows?: () => ChartRows | null; children: ReactNode }) {
  return (
    <section className="dk-box cb-box" aria-label={ariaLabel}>
      <div className="cb-head">
        <div className="dk-sub">{title}</div>
        <ChartExport title={title} rows={rows} />
      </div>
      {children}
    </section>
  );
}
