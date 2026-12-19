// App-wide sideways scrolling without a horizontal scroll bar (no sideways scroll bars
// anywhere). styles.css hides every horizontal bar; this file makes every area that overflows sideways scroll with the
// mouse wheel, shift+wheel and click-drag. It is installed once from main.tsx and needs nothing from each view.

/** The few element fields the logic reads, so tests can pass plain objects. */
export interface ScrollBox {
  scrollLeft: number;
  scrollTop: number;
  scrollWidth: number;
  clientWidth: number;
  scrollHeight: number;
  clientHeight: number;
  parentElement: ScrollBox | null;
}

type Overflow = (el: ScrollBox) => { x: string; y: string };

/** Areas this tall or shorter count as strips: a plain wheel over them scrolls them sideways. */
export const STRIP_MAX_PX = 120;

const scrolls = (v: string) => v === "auto" || v === "scroll" || v === "overlay";

/** True when the box can move sideways in the direction of `delta` (any direction when delta is 0). */
export function canScrollX(el: ScrollBox, ov: Overflow, delta = 0): boolean {
  if (!scrolls(ov(el).x) || el.scrollWidth <= el.clientWidth + 1) return false;
  if (delta < 0) return el.scrollLeft > 0;
  if (delta > 0) return el.scrollLeft + el.clientWidth < el.scrollWidth - 1;
  return true;
}

/** True when the box can move up or down in the direction of `delta`. */
export function canScrollY(el: ScrollBox, ov: Overflow, delta: number): boolean {
  if (!scrolls(ov(el).y) || el.scrollHeight <= el.clientHeight + 1) return false;
  if (delta < 0) return el.scrollTop > 0;
  if (delta > 0) return el.scrollTop + el.clientHeight < el.scrollHeight - 1;
  return false;
}

/**
 * The box a wheel turn should move sideways, or null to leave the turn to the browser.
 * Shift+wheel: the nearest box that can still move sideways that way.
 * Plain wheel: a short strip (tab bar, chip row, timeline) under the pointer moves sideways; a tall area (a wide table)
 * moves sideways only when nothing around it can move vertically that way, so the page always scrolls first.
 */
export function wheelTarget(start: ScrollBox | null, dx: number, dy: number, shift: boolean, ov: Overflow): ScrollBox | null {
  if (!shift && Math.abs(dx) > Math.abs(dy)) return null; // a trackpad's own sideways swipe already works
  const sideways = shift ? dy || dx : dy;
  if (sideways === 0) return null;
  let found: ScrollBox | null = null;
  for (let el = start; el; el = el.parentElement) {
    if (shift) {
      if (canScrollX(el, ov, sideways)) return el;
      continue;
    }
    if (canScrollY(el, ov, dy)) return null; // the page or a list moves vertically first
    if (!found && canScrollX(el, ov, sideways)) {
      if (el.clientHeight <= STRIP_MAX_PX) return el; // a tab strip or chip row: the wheel moves it sideways
      found = el; // a tall area (a wide table): sideways only when nothing around it scrolls vertically
    }
  }
  return found;
}

/** The nearest box that overflows sideways, for click-drag. */
export function dragTarget(start: ScrollBox | null, ov: Overflow): ScrollBox | null {
  for (let el = start; el; el = el.parentElement) if (canScrollX(el, ov)) return el;
  return null;
}

/** Elements a press must keep for themselves (typing, clicking, selecting, charts with their own drag). */
export const NO_DRAG = "input, textarea, select, button, a, label, summary, [contenteditable], [draggable='true'], canvas, svg, [role='slider'], [role='button'], [role='tab'], .no-drag-scroll";

const DRAG_START_PX = 5;

export function installHScroll(win: Window = window): () => void {
  const ov: Overflow = (el) => {
    const s = win.getComputedStyle(el as unknown as Element);
    return { x: s.overflowX, y: s.overflowY };
  };
  const onWheel = (e: WheelEvent) => {
    if (e.defaultPrevented || e.ctrlKey) return; // a view zooms with ctrl+wheel or handles the wheel itself
    const px = e.deltaMode === 1 ? 40 : e.deltaMode === 2 ? 400 : 1;
    const el = wheelTarget(e.target as unknown as ScrollBox, e.deltaX, e.deltaY, e.shiftKey, ov);
    if (!el) return;
    const d = (e.shiftKey ? e.deltaY || e.deltaX : e.deltaY) * px;
    el.scrollLeft += d;
    e.preventDefault();
  };

  let drag: { el: ScrollBox; x: number; left: number; moved: boolean; id: number } | null = null;
  const onDown = (e: PointerEvent) => {
    if (e.button !== 0 || e.pointerType === "touch") return; // touch already pans natively
    const t = e.target as Element | null;
    if (!t || t.closest?.(NO_DRAG)) return;
    const el = dragTarget(t as unknown as ScrollBox, ov);
    if (el) drag = { el, x: e.clientX, left: el.scrollLeft, moved: false, id: e.pointerId };
  };
  const onMove = (e: PointerEvent) => {
    if (!drag || e.pointerId !== drag.id) return;
    const dx = e.clientX - drag.x;
    if (!drag.moved && Math.abs(dx) < DRAG_START_PX) return;
    if (!drag.moved) {
      drag.moved = true;
      win.document.body.classList.add("hscroll-dragging");
      win.getSelection?.()?.removeAllRanges();
    }
    drag.el.scrollLeft = drag.left - dx;
    e.preventDefault();
  };
  const onUp = (e: PointerEvent) => {
    if (!drag || e.pointerId !== drag.id) return;
    if (drag.moved) {
      // The press that dragged must not also click the row it started on.
      const eat = (c: MouseEvent) => { c.stopPropagation(); c.preventDefault(); };
      win.addEventListener("click", eat, { capture: true, once: true });
      win.setTimeout(() => win.removeEventListener("click", eat, { capture: true }), 0);
    }
    win.document.body.classList.remove("hscroll-dragging");
    drag = null;
  };

  win.addEventListener("wheel", onWheel, { passive: false });
  win.addEventListener("pointerdown", onDown);
  win.addEventListener("pointermove", onMove);
  win.addEventListener("pointerup", onUp);
  win.addEventListener("pointercancel", onUp);
  return () => {
    win.removeEventListener("wheel", onWheel);
    win.removeEventListener("pointerdown", onDown);
    win.removeEventListener("pointermove", onMove);
    win.removeEventListener("pointerup", onUp);
    win.removeEventListener("pointercancel", onUp);
  };
}
