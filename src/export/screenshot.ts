// Screenshots of the current view (full page, including content scrolled out of sight) and of one chart frame.
// Library: modern-screenshot (maintained; html-to-image 1.11 is the older project and does not handle the cases below as
// well). domToBlob clones the DOM with computed styles and copies canvases (2D and WebGL) as pixels, so three.js charts
// come out as drawn. Those charts must keep their drawing buffer (see webglPreserve.ts), or their pixels are gone by the
// time the capture runs.
import { domToBlob } from "modern-screenshot";

const CAP_ATTR = "data-mapio-cap";

/** The page background at capture time, so a transparent page does not export as a transparent PNG. */
function backgroundOf(el: Element): string {
  for (let node: Element | null = el; node; node = node.parentElement) {
    const bg = getComputedStyle(node).backgroundColor;
    if (bg && bg !== "rgba(0, 0, 0, 0)" && bg !== "transparent") return bg;
  }
  return getComputedStyle(document.body).backgroundColor || "#ffffff";
}

interface FullViewPlan {
  width: number;
  height: number;
  /** Heights of the elements that clip or scroll, keyed by their capture index. */
  heights: number[];
  cleanup: () => void;
}

/**
 * Prepares the view for a full-page capture: every element that scrolls or clips (and every ancestor of one) is given
 * its full content height, so the clone lays out at its full length. The live DOM is restored by cleanup().
 */
function planFullView(root: HTMLElement): FullViewPlan {
  const flagged = new Set<HTMLElement>();
  for (const el of [root, ...Array.from(root.querySelectorAll<HTMLElement>("*"))]) {
    if (el.scrollHeight > el.clientHeight + 1 || el.scrollWidth > el.clientWidth + 1) {
      for (let node: HTMLElement | null = el; node && root.contains(node); node = node.parentElement) flagged.add(node);
    }
  }
  flagged.add(root);
  const heights: number[] = [];
  const marked: HTMLElement[] = [];
  let index = 0;
  for (const el of flagged) {
    el.setAttribute(CAP_ATTR, String(index));
    heights[index] = Math.max(el.scrollHeight, el.clientHeight);
    marked.push(el);
    index += 1;
  }
  return {
    width: Math.max(root.clientWidth, root.scrollWidth),
    height: heights[Number(root.getAttribute(CAP_ATTR))] ?? root.scrollHeight,
    heights,
    cleanup: () => marked.forEach((el) => el.removeAttribute(CAP_ATTR)),
  };
}

/** The app's root element (the view), or the body when the root is missing. */
export function viewRoot(): HTMLElement {
  return (document.getElementById("root") as HTMLElement | null) ?? document.body;
}

/** Full-page PNG of the current view. Light and dark themes come out as shown (computed styles are copied). */
export async function captureFullView(scale = 1): Promise<Blob> {
  const root = viewRoot();
  const plan = planFullView(root);
  try {
    return await domToBlob(root, {
      type: "image/png",
      scale,
      width: plan.width,
      height: plan.height,
      backgroundColor: backgroundOf(root),
      onCloneEachNode: (cloned) => {
        if (!(cloned instanceof HTMLElement)) return;
        const idx = cloned.getAttribute(CAP_ATTR);
        if (idx == null) return;
        const h = plan.heights[Number(idx)];
        cloned.style.height = `${h}px`;
        cloned.style.maxHeight = "none";
        cloned.style.overflow = "visible";
      },
    }).then((blob) => {
      if (!blob) throw new Error("The view could not be captured.");
      return blob;
    });
  } finally {
    plan.cleanup();
  }
}

/** PNG of one chart frame at the given scale (2 = double resolution). */
export async function captureElement(el: HTMLElement, scale = 2): Promise<Blob> {
  const blob = await domToBlob(el, { type: "image/png", scale, backgroundColor: backgroundOf(el) });
  if (!blob) throw new Error("The chart could not be captured.");
  return blob;
}

/** Puts a PNG on the clipboard. WebKitGTK (Linux) may refuse; the caller shows that and offers Save. */
export async function copyPngToClipboard(blob: Blob): Promise<void> {
  if (typeof ClipboardItem === "undefined" || !navigator.clipboard?.write) throw new Error("Clipboard images are not available here.");
  await navigator.clipboard.write([new ClipboardItem({ "image/png": blob })]);
}
