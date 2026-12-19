// Linked highlighting across the live charts. A brush in one chart sets the set of recorded seconds (keyed by the
// second's `t`) that every chart highlights. `source` names the chart that made the brush, so it can show its own box.
import { createStore, useStoreValue } from "./store";

export interface Selection {
  /** Seconds (Sample.t) that are selected, or null when nothing is brushed. */
  seconds: ReadonlySet<number> | null;
  source: string;
}

export const selectionStore = createStore<Selection>({ seconds: null, source: "" });

export function setSelection(seconds: ReadonlySet<number> | null, source: string): void {
  selectionStore.set({ seconds: seconds && seconds.size > 0 ? seconds : null, source });
}

export function useSelection(): Selection {
  return useStoreValue(selectionStore);
}
