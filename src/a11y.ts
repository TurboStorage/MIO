import { useEffect, useRef, useState } from "react";
import type { KeyboardEvent } from "react";

/** Keyboard activation for a clickable table row: Enter or Space runs the row's own click handler. Keys pressed on a control inside the row (a button, a checkbox) are left to that control. */
export function activateRowOnKey(e: KeyboardEvent<HTMLElement>): void {
  if (e.target !== e.currentTarget) return;
  if (e.key !== "Enter" && e.key !== " ") return;
  e.preventDefault();
  e.currentTarget.click();
}

/**
 * Text for a polite live region that changes often (a running benchmark's progress). The shown text updates at once when
 * phaseKey changes (a new row, pass or phase) and otherwise at most once per everyMs, so a screen reader is not read a
 * new figure every second.
 */
export function useThrottledText(text: string, phaseKey: string, everyMs = 5000): string {
  const [shown, setShown] = useState(text);
  const latest = useRef(text);
  const lastShown = useRef(0);
  const lastPhase = useRef(phaseKey);
  const timer = useRef<number | undefined>(undefined);
  useEffect(() => {
    latest.current = text;
    const phaseChanged = lastPhase.current !== phaseKey;
    lastPhase.current = phaseKey;
    const publish = () => {
      timer.current = undefined;
      lastShown.current = Date.now();
      setShown(latest.current);
    };
    if (phaseChanged || Date.now() - lastShown.current >= everyMs) {
      if (timer.current !== undefined) window.clearTimeout(timer.current);
      publish();
    } else if (timer.current === undefined) {
      timer.current = window.setTimeout(publish, everyMs - (Date.now() - lastShown.current));
    }
  }, [text, phaseKey, everyMs]);
  useEffect(() => () => {
    if (timer.current !== undefined) window.clearTimeout(timer.current);
  }, []);
  return shown;
}
