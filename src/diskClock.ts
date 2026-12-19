/**
 * When the newest live disk frame arrived in the app. Frames come once a second (lib.rs emits "disks" every second whether or not
 * the drives are busy), so a clock that stops is the one case the meters cannot see by themselves: the screen keeps the last
 * frame and looks current. Only live frames mark it (App.tsx skips onDisks while a replay is playing).
 * No React and no imports, so it can be tested with plain node.
 */

let lastFrameAt: number | null = null;

const clock = (): number => (typeof performance !== "undefined" ? performance.now() : Date.now());

/** Call for every live frame batch. */
export function markDiskFrame(now: number = clock()): void {
  lastFrameAt = now;
}

/** Milliseconds since the newest live frame, or null when none has arrived yet (nothing is judged stale then). */
export function msSinceDiskFrame(now: number = clock()): number | null {
  return lastFrameAt == null ? null : Math.max(0, now - lastFrameAt);
}

/** For tests: forget every frame. */
export function resetDiskFrameClock(): void {
  lastFrameAt = null;
}
