import { useEffect, useState } from "react";
import { msSinceDiskFrame } from "./diskClock";
import { STALE_ACTIVITY_MS } from "./readings";

/**
 * The age the meters judge staleness by. Nothing re-renders while frames keep arriving (each frame re-renders the view anyway);
 * a single timer fires just after the newest frame would become stale, then once a second so the "N s old" text keeps counting.
 * A new frame replaces the timer.
 */
function useRecheck(frame: unknown, live: boolean, staleAfterMs: number, age: () => number | null): void {
  const [, bump] = useState(0);
  useEffect(() => {
    if (!live) return;
    let every: number | undefined;
    const wait = Math.max(0, staleAfterMs - (age() ?? 0)) + 100;
    const once = window.setTimeout(() => {
      bump((n) => n + 1);
      every = window.setInterval(() => bump((n) => n + 1), 1000);
    }, wait);
    return () => {
      window.clearTimeout(once);
      if (every !== undefined) window.clearInterval(every);
    };
    // `age` is read once per frame, on purpose.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [frame, live, staleAfterMs]);
}

/**
 * Milliseconds since the newest live disk frame arrived (Windows). undefined when not live (a replay shows the past on purpose,
 * so nothing is stale) or when no frame has arrived yet.
 */
export function useDiskFrameAge(disks: unknown, live: boolean): number | undefined {
  useRecheck(disks, live, STALE_ACTIVITY_MS, msSinceDiskFrame);
  return live ? (msSinceDiskFrame() ?? undefined) : undefined;
}

/** Milliseconds since `frame` last changed identity (for polled data such as the Linux counters). */
export function useSeenAge(frame: unknown, staleAfterMs: number, seenAt?: number | null): number {
  const [seen, setSeen] = useState<{ frame: unknown; ageMs: number }>(() => ({ frame, ageMs: 0 }));
  useEffect(() => {
    const startedAt = seenAt ?? performance.now();
    const age = () => Math.max(0, performance.now() - startedAt);
    setSeen({ frame, ageMs: age() });
    let every: number | undefined;
    const update = () => setSeen({ frame, ageMs: age() });
    const wait = Math.max(0, staleAfterMs - age()) + 100;
    const once = window.setTimeout(() => {
      update();
      every = window.setInterval(update, 1000);
    }, wait);
    return () => {
      window.clearTimeout(once);
      if (every !== undefined) window.clearInterval(every);
    };
  }, [frame, seenAt, staleAfterMs]);
  // A changed frame is fresh immediately; the effect reads its timestamp after commit, never during render.
  return seen.frame === frame ? seen.ageMs : 0;
}
