// One Export menu for a view: a single button in the lane, the formats in a popover. Items run through the save path.
import { useEffect, useRef, useState } from "react";
import { DownloadIcon } from "./Icons";
import "./ExportMenu.css";

export interface ExportMenuItem {
  id: string;
  label: string;
  /** Shown as the tooltip; say why an item is disabled here. */
  title?: string;
  disabled?: boolean;
  onSelect: () => void | Promise<void>;
}

export function ExportMenu({ items, label = "Export" }: { items: ExportMenuItem[]; label?: string }) {
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const rootRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent) => {
      if (!rootRef.current?.contains(e.target as Node)) setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [open]);

  const pick = async (item: ExportMenuItem) => {
    setOpen(false);
    setError(null);
    setBusy(item.id);
    try {
      await item.onSelect();
    } catch (e) {
      setError(`${item.label} failed: ${e instanceof Error ? e.message : String(e)}`);
    } finally {
      setBusy(null);
    }
  };

  return (
    <div className="xm-root" ref={rootRef}>
      <button type="button" className="btn xm-trigger" aria-haspopup="menu" aria-expanded={open} onClick={() => setOpen((o) => !o)}>
        <DownloadIcon size={14} />
        {busy ? "Exporting…" : label}
      </button>
      {open && (
        <div className="xm-menu" role="menu" aria-label={`${label} formats`}>
          {items.map((item) => (
            <button key={item.id} type="button" role="menuitem" disabled={item.disabled} title={item.title} onClick={() => void pick(item)}>
              {item.label}
            </button>
          ))}
        </div>
      )}
      {error && !open && <span className="xm-note" role="alert">{error}</span>}
    </div>
  );
}
