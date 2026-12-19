/** RFC 4180 CSV builder. The download goes through the one save path (src/export/save.ts). */
import { saveFile } from "./export/save";

function esc(v: unknown): string {
  if (v == null) return "";
  let s = String(v);
  // A cell a spreadsheet would run as a formula (run and test names are user text) gets a leading apostrophe.
  // Plain numbers such as "-12.50" are not formulas and stay as they are.
  if (typeof v === "string" && /^[=+\-@＠\t\r]/.test(s) && !/^[+-]?(\d[\d,]*\.?\d*|\.\d+)(e[+-]?\d+)?$/i.test(s)) s = "'" + s;
  return /[",\r\n]/.test(s) ? `"${s.replace(/"/g, '""')}"` : s;
}

export function toCsv(headers: string[], rows: unknown[][]): string {
  const lines = [headers.map(esc).join(",")];
  for (const r of rows) lines.push(r.map(esc).join(","));
  return "\uFEFF" + lines.join("\r\n") + "\r\n";
}

/** Saves the rows as a CSV file through the save path (a Save dialog in the app). Errors are logged, never thrown into the UI. */
export function downloadCsv(filename: string, headers: string[], rows: unknown[][]): void {
  const stamp = new Date().toISOString().replace(/[:.]/g, "-").slice(0, 19);
  const name = filename.toLowerCase().endsWith(".csv") ? filename : `${filename}-${stamp}.csv`;
  saveFile(name, toCsv(headers, rows), "text/csv;charset=utf-8").catch((error: unknown) => console.error("CSV export failed", error));
}
