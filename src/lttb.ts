/**
 * Largest-Triangle-Three-Buckets downsampling (Steinarsson 2013): picks at most `threshold` of the points so a line
 * drawn through them keeps the peaks and dips a plain average or stride would hide. Returns the kept indices in order;
 * the first and last point are always kept. Fewer points than `threshold` (or a threshold under 3) returns every index.
 * Non-finite values count as 0; use `thinnedRuns` for a series that has gaps.
 */
export function lttbIndices(values: ArrayLike<number>, threshold: number): number[] {
  const n = values.length;
  const all = () => Array.from({ length: n }, (_, i) => i);
  if (threshold >= n || threshold < 3) return all();
  const v = (i: number) => (Number.isFinite(values[i]) ? values[i] : 0);
  const out: number[] = [0];
  const every = (n - 2) / (threshold - 2);
  let a = 0;
  for (let i = 0; i < threshold - 2; i++) {
    // The average of the next bucket is the third corner of the triangle.
    const nStart = Math.floor((i + 1) * every) + 1;
    const nEnd = Math.min(Math.floor((i + 2) * every) + 1, n);
    let ax = 0;
    let ay = 0;
    for (let j = nStart; j < nEnd; j++) {
      ax += j;
      ay += v(j);
    }
    const cnt = Math.max(1, nEnd - nStart);
    ax /= cnt;
    ay /= cnt;
    const start = Math.floor(i * every) + 1;
    const end = Math.floor((i + 1) * every) + 1;
    let best = -1;
    let pick = start;
    for (let j = start; j < end; j++) {
      const area = Math.abs((a - ax) * (v(j) - v(a)) - (a - j) * (ay - v(a)));
      if (area > best) {
        best = area;
        pick = j;
      }
    }
    out.push(pick);
    a = pick;
  }
  out.push(n - 1);
  return out;
}

/**
 * Splits a series into runs of finite samples (a non-finite value ends a run, so a gap stays a gap) and thins each run
 * longer than `limit` with `lttbIndices`. Returns the indices to draw, run by run, in the original series' numbering.
 * The values themselves are never changed.
 */
export function thinnedRuns(values: ArrayLike<number>, limit: number): number[][] {
  const runs: number[][] = [];
  let cur: number[] = [];
  for (let i = 0; i < values.length; i++) {
    if (Number.isFinite(values[i])) {
      cur.push(i);
    } else if (cur.length) {
      runs.push(cur);
      cur = [];
    }
  }
  if (cur.length) runs.push(cur);
  return runs.map((run) => {
    if (run.length <= limit) return run;
    const local = run.map((i) => values[i]);
    return lttbIndices(local, limit).map((k) => run[k]);
  });
}
