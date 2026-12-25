// Number formatters shared by the Disks, Benchmark, Rankings and Analysis views. Moved unchanged from DisksView.tsx.
export function fmtUs(us: number): string {
  if (!us || us <= 0) return "–";
  if (us < 1000) return `${us < 10 ? us.toFixed(1) : Math.round(us)} µs`;
  if (us < 1e6) return `${(us / 1000).toFixed(us < 1e4 ? 2 : 1)} ms`;
  return `${(us / 1e6).toFixed(2)} s`;
}
export const fmtNum = (n: number) => (n >= 10000 ? `${(n / 1000).toFixed(1)}k` : n >= 100 ? Math.round(n).toString() : n.toFixed(n >= 10 ? 0 : 1));
/** A number of things: small counts stay whole numbers. */
export const fmtCount = (n: number) => (n < 10 && Number.isInteger(n) ? String(n) : fmtNum(n));
export const fmtSize = (b: number) => (b <= 0 ? "–" : b < 1024 ? `${Math.round(b)} B` : b < 1048576 ? `${(b / 1024).toFixed(b < 10240 ? 1 : 0)} KB` : `${(b / 1048576).toFixed(1)} MB`);
