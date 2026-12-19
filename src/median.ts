// The one median the front end uses for scores and spreads (pass headlines, block-size points, matrix cells, zones,
// drive map columns). The middle value, or the mean of the two middle ones for an even count; NaN when empty, so a
// caller that needs a number checks the length first. Pure, no DOM.

export function median(xs: readonly number[]): number {
  if (!xs.length) return NaN;
  const s = [...xs].sort((a, b) => a - b);
  const m = s.length >> 1;
  return s.length % 2 ? s[m] : (s[m - 1] + s[m]) / 2;
}
