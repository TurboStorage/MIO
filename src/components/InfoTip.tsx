import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { InfoIcon } from "./Icons";

const PAD = 12;
const GAP = 8;

type TipPos = {
  left: number;
  top: number;
  maxHeight: number;
  ready: boolean;
};

export function InfoTip({
  title,
  text,
  detail,
  sources,
  showSources = false,
  align = "center",
}: {
  title?: string;
  text: string;
  detail?: string;
  /** Review metadata: where each claim comes from. Rendered only when showSources is set. */
  sources?: readonly string[];
  showSources?: boolean;
  align?: "left" | "center" | "right";
}) {
  const [open, setOpen] = useState(false);
  const [pinned, setPinned] = useState(false);
  const [pos, setPos] = useState<TipPos>({ left: 0, top: 0, maxHeight: 320, ready: false });
  const id = useId();
  const btnRef = useRef<HTMLButtonElement>(null);
  const popRef = useRef<HTMLSpanElement>(null);

  const measure = useCallback(() => {
    const btn = btnRef.current;
    const pop = popRef.current;
    if (!btn || !pop) return;
    const rect = btn.getBoundingClientRect();
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    const tipW = pop.offsetWidth || Math.min(340, vw - PAD * 2);
    const tipH = pop.offsetHeight || 120;

    let left: number;
    if (align === "left") {
      left = rect.left;
    } else if (align === "right") {
      left = rect.right - tipW;
    } else {
      left = rect.left + rect.width / 2 - tipW / 2;
    }
    left = Math.max(PAD, Math.min(left, vw - tipW - PAD));

    const spaceAbove = rect.top - GAP - PAD;
    const spaceBelow = vh - rect.bottom - GAP - PAD;
    const placeAbove = spaceAbove >= Math.min(tipH, 240) || spaceAbove >= spaceBelow;

    if (placeAbove) {
      const maxHeight = Math.max(80, spaceAbove);
      const renderedH = Math.min(tipH, maxHeight);
      setPos({ left, top: Math.max(PAD, rect.top - GAP - renderedH), maxHeight, ready: true });
    } else {
      const maxHeight = Math.max(80, spaceBelow);
      setPos({ left, top: Math.min(vh - PAD - 40, rect.bottom + GAP), maxHeight, ready: true });
    }
  }, [align]);

  useLayoutEffect(() => {
    if (!open) {
      setPos((p) => (p.ready ? { ...p, ready: false } : p));
      return;
    }
    measure();
  }, [open, measure, title, text, detail, showSources, sources]);

  useEffect(() => {
    if (!open) return;
    const onScrollOrResize = () => measure();
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setOpen(false);
        setPinned(false);
      }
    };
    const onPointerDown = (e: MouseEvent) => {
      if (!pinned) return;
      const target = e.target as Node | null;
      if (btnRef.current?.contains(target) || popRef.current?.contains(target)) return;
      setOpen(false);
      setPinned(false);
    };
    window.addEventListener("scroll", onScrollOrResize, true);
    window.addEventListener("resize", onScrollOrResize);
    window.addEventListener("keydown", onKey);
    document.addEventListener("mousedown", onPointerDown);
    return () => {
      window.removeEventListener("scroll", onScrollOrResize, true);
      window.removeEventListener("resize", onScrollOrResize);
      window.removeEventListener("keydown", onKey);
      document.removeEventListener("mousedown", onPointerDown);
    };
  }, [open, pinned, measure]);

  return (
    <span
      className={`info-tip-wrap align-${align}`}
      onMouseEnter={() => setOpen(true)}
      onMouseLeave={() => { if (!pinned) setOpen(false); }}
    >
      <button
        ref={btnRef}
        type="button"
        className="info-tip-btn"
        aria-label={title ? `Info: ${title}` : "More information"}
        aria-describedby={open ? id : undefined}
        onFocus={() => setOpen(true)}
        onBlur={() => { if (!pinned) setOpen(false); }}
        onClick={(e) => {
          e.preventDefault();
          e.stopPropagation();
          setPinned((p) => {
            const next = !p;
            setOpen(next);
            return next;
          });
        }}
      >
        <InfoIcon />
      </button>
      {open &&
        createPortal(
          <span
            ref={popRef}
            id={id}
            role="tooltip"
            className={`info-tip-pop glass strong${pinned ? " pinned" : ""}`}
            style={{
              left: `${pos.left}px`,
              top: `${pos.top}px`,
              maxHeight: `${pos.maxHeight}px`,
              visibility: pos.ready ? "visible" : "hidden",
            }}
          >
            {title && <strong className="info-tip-title">{title}</strong>}
            <span className="info-tip-body">{text}</span>
            {detail && <span className="info-tip-detail">{detail}</span>}
            {showSources && sources && sources.length > 0 && (
              <span className="info-tip-src">Review: {sources.join("; ")}</span>
            )}
          </span>,
          document.body,
        )}
    </span>
  );
}
