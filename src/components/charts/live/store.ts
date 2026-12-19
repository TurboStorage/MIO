// A tiny observable value for the live charts (selection, cursor, sys feed): get, set, subscribe. Pure, no React.
// React reads one with useStoreValue (useSyncExternalStore). Setting an equal value does not notify.
import { useSyncExternalStore } from "react";

export interface Store<T> {
  get(): T;
  set(next: T): void;
  subscribe(cb: () => void): () => void;
}

export function createStore<T>(init: T): Store<T> {
  let value = init;
  const subs = new Set<() => void>();
  return {
    get: () => value,
    set(next: T) {
      if (Object.is(next, value)) return;
      value = next;
      subs.forEach((cb) => cb());
    },
    subscribe(cb) {
      subs.add(cb);
      return () => {
        subs.delete(cb);
      };
    },
  };
}

export function useStoreValue<T>(s: Store<T>): T {
  return useSyncExternalStore(s.subscribe, s.get, s.get);
}
