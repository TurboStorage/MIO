import { useEffect, useMemo, useRef, useState } from "react";
import { hierarchy, treemap, treemapSquarify } from "d3-hierarchy";

/**
 * "What is where": a squarified treemap. Area is the amount; colour is whatever the caller says (growth,
 * activity). Click to select. Labels appear only where the tile is big enough to read them.
 */

export interface TreeItem {
  key: string;
  label: string;
  value: number;
  /** CSS colour of the tile. */
  color: string;
  /** Second line (e.g. the size) */
  sub: string;
  /** Hover text */
  title?: string;
}

/** The sub-line that fits a tile: the full text, else its leading figure, else nothing (the full text stays in the tooltip). */
function shownSub(text: string, tileW: number): string {
  const room = tileW - 16; // tile padding on both sides
  const fits = (s: string) => s.length * 6.6 <= room; // 11 px monospace advance
  if (fits(text)) return text;
  const first = text.split(" · ")[0];
  return fits(first) ? first : "";
}

function tileColors(color: string) {
  const m = /rgba?\(\s*([\d.]+)\s*,\s*([\d.]+)\s*,\s*([\d.]+)/i.exec(color);
  if (!m) return { background: "var(--popup)", foreground: "var(--text)" };
  const lin = (c: number) => {
    const s = c / 255;
    return s <= 0.04045 ? s / 12.92 : Math.pow((s + 0.055) / 1.055, 2.4);
  };
  const lum = 0.2126 * lin(Number(m[1])) + 0.7152 * lin(Number(m[2])) + 0.0722 * lin(Number(m[3]));
  // Use a solid tile so the measured contrast does not depend on the panel beneath it.
  const blackContrast = (lum + 0.05) / 0.05;
  const whiteContrast = 1.05 / (lum + 0.05);
  return { background: `rgb(${m[1]}, ${m[2]}, ${m[3]})`, foreground: blackContrast >= whiteContrast ? "#000" : "#fff" };
}

export default function Treemap({ items, selected, onSelect, height = 260 }: { items: TreeItem[]; selected?: string | null; onSelect?: (key: string) => void; height?: number }) {
  const box = useRef<HTMLDivElement>(null);
  const [w, setW] = useState(600);
  useEffect(() => {
    const el = box.current;
    if (!el) return;
    const ro = new ResizeObserver(() => setW(el.clientWidth));
    ro.observe(el);
    setW(el.clientWidth);
    return () => ro.disconnect();
  }, []);
  const tiles = useMemo(() => {
    const data = items.filter((i) => i.value > 0);
    if (!data.length || w < 20) return [];
    type N = { kids?: N[]; item?: TreeItem };
    const root = hierarchy<N>({ kids: data.map((item) => ({ item })) }, (d) => d.kids)
      .sum((d) => d.item?.value ?? 0)
      .sort((a, b) => (b.value ?? 0) - (a.value ?? 0));
    const laid = treemap<N>().tile(treemapSquarify.ratio(1.2)).size([w, height]).paddingInner(2)(root);
    return laid
      .leaves()
      .map((l) => {
        const x = Math.max(0, Math.min(w, l.x0));
        const y = Math.max(0, Math.min(height, l.y0));
        const tw = Math.max(0, Math.min(w - x, l.x1 - l.x0));
        const th = Math.max(0, Math.min(height - y, l.y1 - l.y0));
        return { ...(l.data.item as TreeItem), x, y, w: tw, h: th };
      })
      .filter((t) => t.w >= 2 && t.h >= 2);
  }, [items, w, height]);
  return (
    <div className="tm" ref={box} style={{ height }}>
      {tiles.map((t) => {
        const { background, foreground } = tileColors(t.color);
        const tiny = t.w < 20 || t.h < 14;
        // A tile with visible text is named by that text (axe: visible text must be in the name); the full size and count go in the description.
        const showText = t.w > 54 && t.h > 28;
        return (
          <button
            key={t.key}
            className={"tm-tile" + (tiny ? " tiny" : "") + (selected === t.key ? " sel" : "")}
            style={{
              left: t.x,
              top: t.y,
              width: t.w,
              height: t.h,
              background,
              color: foreground,
              textShadow: "none",
            }}
            title={t.title ?? `${t.label}: ${t.sub}`}
            aria-label={showText ? undefined : `${t.label}: ${t.sub}`}
            aria-description={showText ? t.sub : undefined}
            onClick={() => onSelect?.(t.key)}
          >
            {showText && (
              <>
                <b>{t.label}</b>
                {t.h > 44 && shownSub(t.sub, t.w) && (
                  <span style={{ whiteSpace: "nowrap", overflow: "hidden", textOverflow: "ellipsis" }}>
                    {shownSub(t.sub, t.w)}
                  </span>
                )}
              </>
            )}
          </button>
        );
      })}
      {!tiles.length && <div className="dim tm-empty">Nothing to show yet.</div>}
    </div>
  );
}

/** Green (shrinking) through grey (steady) to amber and red (growing). `g` is the change as a fraction of the size. */
export function growthColor(g: number, dark = true): string {
  const a = Math.max(-1, Math.min(1, g * 6));
  if (!dark) {
    if (Math.abs(a) < 0.05) return "rgba(203, 210, 224, 0.96)";
    if (a < 0) return `rgba(${Math.round(166 + a * 32)}, ${Math.round(218 + a * 12)}, ${Math.round(212 + a * 10)}, 0.96)`;
    return `rgba(${Math.round(240 + a * 10)}, ${Math.round(206 - a * 48)}, ${Math.round(170 - a * 44)}, 0.96)`;
  }
  if (Math.abs(a) < 0.05) return "rgba(74, 80, 98, 0.92)";
  if (a < 0) return `rgba(${Math.round(60 - a * 10)}, ${Math.round(120 - a * 60)}, ${Math.round(100 - a * 20)}, 0.92)`;
  return `rgba(${Math.round(120 + a * 110)}, ${Math.round(100 - a * 40)}, ${Math.round(70 - a * 30)}, 0.94)`;
}
/** Cool to warm for activity 0..100 (% busy). */
export function heatColor100(p: number): string {
  const t = Math.max(0, Math.min(1, p / 100));
  return `rgba(${Math.round(70 + t * 170)}, ${Math.round(100 + t * 40 - t * t * 50)}, ${Math.round(130 - t * 90)}, 0.94)`;
}
