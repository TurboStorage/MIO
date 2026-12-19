// Serializes a live <svg> to a standalone file: every element's resolved style (colours, strokes, fonts) is written as an
// attribute, so the file looks the same outside the app (CSS variables and theme classes do not travel with it).
const COPIED = ["fill", "fill-opacity", "stroke", "stroke-opacity", "stroke-width", "stroke-dasharray", "opacity", "font-family", "font-size", "font-weight", "text-anchor", "dominant-baseline"];
const SVG_NS = "http://www.w3.org/2000/svg";

export function serializeSvg(svg: SVGSVGElement): string {
  const copy = svg.cloneNode(true) as SVGSVGElement;
  copy.setAttribute("xmlns", SVG_NS);
  const sources: Element[] = [svg, ...Array.from(svg.querySelectorAll("*"))];
  const targets: Element[] = [copy, ...Array.from(copy.querySelectorAll("*"))];
  sources.forEach((src, i) => {
    const target = targets[i];
    if (!target) return;
    const style = getComputedStyle(src);
    for (const prop of COPIED) {
      const value = style.getPropertyValue(prop).trim();
      if (value && value !== "none" && value !== "normal") target.setAttribute(prop, value);
    }
    target.removeAttribute("class");
  });
  if (!copy.hasAttribute("width") || !copy.hasAttribute("height")) {
    const box = svg.getBoundingClientRect();
    copy.setAttribute("width", String(Math.round(box.width)));
    copy.setAttribute("height", String(Math.round(box.height)));
  }
  return '<?xml version="1.0" encoding="UTF-8"?>\n' + new XMLSerializer().serializeToString(copy);
}

/** The largest <svg> inside an element (the chart itself, not an icon), or null when the element draws no SVG. */
export function chartSvgWithin(el: Element | null): SVGSVGElement | null {
  if (!el) return null;
  let best: SVGSVGElement | null = null;
  let bestArea = 0;
  for (const svg of Array.from(el.querySelectorAll("svg"))) {
    if (svg.closest(".ck-title, .ck-controls, .ck-legend, button")) continue;
    const box = svg.getBoundingClientRect();
    const area = box.width * box.height;
    if (area > bestArea) {
      best = svg as SVGSVGElement;
      bestArea = area;
    }
  }
  return best;
}

export { SVG_NS };
