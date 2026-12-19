/**
 * Which frames of a sliding window are new since `last` (the last frame ingested), by position, not by time stamp,
 * so a clock step back cannot stop ingestion. `reset` = `last` is no longer in the window (it slid past it, or the
 * window was replaced): start over from the whole window.
 */
export function framesAfter<T>(frames: readonly T[], last: T | null): { from: number; reset: boolean } {
  if (last == null) return { from: 0, reset: false };
  const i = frames.lastIndexOf(last);
  return i >= 0 ? { from: i + 1, reset: false } : { from: 0, reset: true };
}

/**
 * Rolling per-key history with a fixed capacity: one typed ring per key, all keys advanced together one column per
 * push. A push costs O(keys) and allocates nothing for known keys; reading a series copies only that key.
 * Keys not seen for a whole capacity of pushes are dropped, so memory stays bounded as processes come and go.
 */
export class KeyedRing {
  readonly cap: number;
  private rings = new Map<string, { data: Float64Array; lastSeen: number }>();
  /** Number of columns pushed so far (the next column goes to `count % cap`). */
  count = 0;
  /** Time stamp of the last column pushed (for incremental ingestion). */
  lastT = -Infinity;

  constructor(cap: number) {
    this.cap = Math.max(1, Math.floor(cap));
  }

  /** Appends one column at time `t`: keys in `values` get their value, every other known key gets 0. */
  push(t: number, values: Map<string, number>): void {
    const col = this.count % this.cap;
    for (const [k, v] of values) {
      let r = this.rings.get(k);
      if (!r) {
        r = { data: new Float64Array(this.cap), lastSeen: this.count };
        this.rings.set(k, r);
      }
      r.data[col] = v;
      r.lastSeen = this.count;
    }
    for (const [k, r] of this.rings) {
      if (values.has(k)) continue;
      if (this.count - r.lastSeen >= this.cap) this.rings.delete(k);
      else r.data[col] = 0;
    }
    this.count++;
    this.lastT = t;
  }

  /** The last `n` values of `key`, oldest first (zeros before the key existed); length min(n, count, cap). */
  series(key: string, n: number = this.cap): number[] {
    const len = Math.min(Math.max(0, Math.floor(n)), this.count, this.cap);
    const out = new Array<number>(len).fill(0);
    const r = this.rings.get(key);
    if (!r) return out;
    for (let i = 0; i < len; i++) {
      const col = (this.count - len + i) % this.cap;
      out[i] = r.data[col];
    }
    return out;
  }

  keys(): number {
    return this.rings.size;
  }

  clear(): void {
    this.rings.clear();
    this.count = 0;
    this.lastT = -Infinity;
  }
}
