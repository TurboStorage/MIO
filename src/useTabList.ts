// ARIA tabs keyboard pattern for role="tablist": roving tabindex (selected tab 0, others -1), Left and Right move and wrap,
// Home and End go to the first and last enabled tab, and activation follows focus. Disabled tabs are skipped.
import { useRef, type KeyboardEvent as ReactKeyboardEvent } from "react";

// The index a key moves focus to, or null when the key is not a tab-navigation key. When no other tab is enabled, returns current.
export function nextTabIndex(count: number, current: number, key: string, disabled: (i: number) => boolean = () => false): number | null {
  if (count <= 0) return null;
  const step = (dir: 1 | -1): number => {
    for (let n = 1; n <= count; n++) {
      const i = (((current + dir * n) % count) + count) % count;
      if (!disabled(i)) return i;
    }
    return current;
  };
  switch (key) {
    case "ArrowRight":
      return step(1);
    case "ArrowLeft":
      return step(-1);
    case "Home":
      for (let i = 0; i < count; i++) if (!disabled(i)) return i;
      return current;
    case "End":
      for (let i = count - 1; i >= 0; i--) if (!disabled(i)) return i;
      return current;
    default:
      return null;
  }
}

export interface TabListOptions {
  count: number;
  // index of the selected tab; it gets tabIndex 0. Out of range falls back to the first tab so the list stays reachable.
  selected: number;
  disabled?: (i: number) => boolean;
  onSelect: (i: number) => void;
}

// Spread tab(i) onto the i-th tab element. Focus moves and onSelect runs together for Arrow, Home and End.
export function useTabList({ count, selected, disabled, onSelect }: TabListOptions) {
  const refs = useRef<(HTMLElement | null)[]>([]);
  const roving = selected >= 0 && selected < count ? selected : 0;
  const tab = (i: number) => ({
    ref: (el: HTMLElement | null) => {
      refs.current[i] = el;
    },
    tabIndex: i === roving ? 0 : -1,
    onKeyDown: (e: ReactKeyboardEvent<HTMLElement>) => {
      const next = nextTabIndex(count, i, e.key, disabled);
      if (next === null) return;
      e.preventDefault();
      refs.current[next]?.focus();
      if (next !== selected) onSelect(next);
    },
  });
  return { tab };
}
