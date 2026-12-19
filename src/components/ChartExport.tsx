// The Export menu for one chart card. Drop it in the card's title row: it finds its card from its own position in the DOM
// (the nearest section, figure or .dk-box), so no card needs a ref. PNG of the card, SVG of its chart, and CSV when the
// caller passes the rows the chart draws. Items run through the one save path. The file name is the title prop, or the
// card's own title line when no title is passed.
import { useRef } from "react";
import { ExportMenu, type ExportMenuItem } from "./ExportMenu";
import { captureElement } from "../export/screenshot";
import { chartSvgWithin, serializeSvg } from "../export/svgExport";
import { saveFile, safeExportName } from "../export/save";
import { toCsv } from "../exportCsv";
import "./ChartBox.css";

export interface ChartRows {
  headers: string[];
  rows: unknown[][];
}

/** `items` replaces the card formats for a view whose charts are not in a card (the Analysis tab); the menu and its save path stay the same.
 *  `formats` limits the card formats: a canvas view has no SVG to save, so it passes ["png"].
 *  `scope` is a CSS selector for the ancestor that holds the chart when it is not a section, figure or .dk-box (a tabbed view). */
export function ChartExport({ title, rows, items: customItems, label = "Export", formats = ["png", "svg"], scope }: { title?: string; rows?: () => ChartRows | null; items?: ExportMenuItem[]; label?: string; formats?: ("png" | "svg")[]; scope?: string }) {
  const anchor = useRef<HTMLSpanElement>(null);
  const card = (): HTMLElement | null => anchor.current?.closest<HTMLElement>(scope ?? "section, figure, .dk-box") ?? null;
  const baseName = (): string => {
    const own = card()?.querySelector<HTMLElement>(".dk-sub, h3, h4, figcaption")?.textContent ?? "chart";
    return safeExportName(title ?? own);
  };
  const cardItems: ExportMenuItem[] = [
    {
      id: "png",
      label: "Chart as PNG image",
      onSelect: async () => {
        const el = card();
        if (!el) throw new Error("The chart card is not on screen.");
        const blob = await captureElement(el, 2);
        await saveFile(`${baseName()}.png`, new Uint8Array(await blob.arrayBuffer()), "image/png");
      },
    },
    {
      id: "svg",
      label: "Chart as SVG",
      onSelect: async () => {
        const svg = chartSvgWithin(card());
        if (!svg) throw new Error("This chart draws no SVG; use the PNG.");
        await saveFile(`${baseName()}.svg`, serializeSvg(svg), "image/svg+xml");
      },
    },
  ].filter((item) => formats.includes(item.id as "png" | "svg"));
  const items: ExportMenuItem[] = customItems ?? cardItems;
  if (rows && !customItems) {
    items.push({
      id: "csv",
      label: "Chart data as CSV",
      onSelect: async () => {
        const data = rows();
        if (!data || data.rows.length === 0) throw new Error("This chart has no data to export yet.");
        await saveFile(`${baseName()}.csv`, toCsv(data.headers, data.rows), "text/csv;charset=utf-8");
      },
    });
  }
  return (
    <span className="cx-anchor" ref={anchor}>
      <ExportMenu label={label} items={items} />
    </span>
  );
}
