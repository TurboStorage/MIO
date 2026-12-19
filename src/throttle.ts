/**
 * A leading-edge throttle gate: `gate(now)` is true at most once per `ms` (the first call always passes).
 * Pure (the caller passes the clock), so it can be checked in Node without a DOM.
 */
export function makeThrottle(ms: number): (now: number) => boolean {
  let last = -Infinity;
  return (now: number) => {
    if (now - last >= ms) {
      last = now;
      return true;
    }
    return false;
  };
}

/** The timer functions a trailing throttle uses (window.setTimeout/clearTimeout in the app, a fake clock in tests). */
export interface Timers {
  set(fn: () => void, ms: number): unknown;
  clear(handle: unknown): void;
}

/**
 * Leading and trailing throttle that always delivers the latest value: the first push is delivered at once, pushes
 * inside the next `ms` only replace a pending value, and that pending value is delivered when the window ends, so the
 * final frame of a burst is never lost. `cancel()` clears the timer (call it in the effect cleanup).
 */
export function throttleLatest<T>(ms: number, deliver: (v: T) => void, now: () => number, timers: Timers): { push(v: T): void; cancel(): void } {
  let last = -Infinity;
  let handle: unknown = null;
  let pending: { v: T } | null = null;
  const fire = () => {
    handle = null;
    if (!pending) return;
    const { v } = pending;
    pending = null;
    last = now();
    deliver(v);
  };
  return {
    push(v: T) {
      const t = now();
      if (handle == null && t - last >= ms) {
        last = t;
        deliver(v);
        return;
      }
      pending = { v };
      if (handle == null) handle = timers.set(fire, Math.max(0, last + ms - t));
    },
    cancel() {
      if (handle != null) timers.clear(handle);
      handle = null;
      pending = null;
    },
  };
}
