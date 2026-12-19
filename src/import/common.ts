// Helpers shared by the importers (pure, no DOM). New file added next to the parsers named in the brief.
import { bucketOf, type ImportedRow, type ImportedRun } from "../charts/contracts";

/** The tool names ImportedRun["tool"] must allow (contracts.ts currently allows only the first three). */
export type ImportTool = string;

export const IMPORT_TOOLS = [
  "fio", "diskspd", "iometer", "crystaldiskmark", "fio-t-io_uring", "ioping", "elbencho", "ior", "mdtest",
  "db_bench", "spdk-perf", "xnvme", "ssd-iq", "dlio", "vdbench", "pcmark10", "3dmark",
] as const;

/** Builds an ImportedRun with a tool name that may be wider than the union in contracts.ts. */
export function mkRun(
  tool: ImportTool, version: string, file: string, rows: ImportedRow[], notes: string[], when_ms?: number, label?: string,
): ImportedRun {
  if (!rows.length) throw new Error(`${file}: no result rows found`);
  return {
    tool: tool as ImportedRun["tool"],
    version,
    source_file: file,
    speed_unit: "bytes_per_second",
    label: label ?? `${tool} ${version} - ${file}`,
    ...(when_ms != null && Number.isFinite(when_ms) ? { when_ms } : {}),
    rows,
    notes,
  };
}

export function mkRow(p: Partial<ImportedRow> & { name: string }): ImportedRow {
  return { bs: 0, qd: 1, threads: 1, read_pct: 100, seq: false, iops: 0, mbps: 0, hist: [], ios: 0, ...p };
}

export const num = (v: unknown): number => {
  const n = typeof v === "number" ? v : parseFloat(String(v ?? "").replace(/,/g, ""));
  return Number.isFinite(n) ? n : 0;
};

/** Imported rows carry mbps in BYTES PER SECOND (the MapIO convention, see charts/contracts.ts speed_unit). */
export const BYTES_PER_MIB = 1048576;
export const BYTES_PER_MB = 1e6;
export const MIB = 1.048576; // MiB -> MB (decimal), for the few non-speed fields that still need it

/** Spread-free mapping of coarse ranges [loUs, hiUs, count]: the count goes to the bucket of the range's midpoint. */
export function histFromRanges(ranges: [number, number, number][]): number[] {
  const h: number[] = new Array(192).fill(0);
  for (const [lo, hi, c] of ranges) if (c > 0) h[bucketOf((lo + hi) / 2)] += c;
  return h;
}

/** Histogram from individual latencies in µs. */
export function histFromValues(us: number[]): number[] {
  const h: number[] = new Array(192).fill(0);
  for (const v of us) h[bucketOf(v)]++;
  return h;
}

export function percentile(sorted: number[], p: number): number | undefined {
  if (!sorted.length) return undefined;
  const i = Math.min(sorted.length - 1, Math.max(0, Math.ceil((p / 100) * sorted.length) - 1));
  return sorted[i];
}

/** "1.5k" / "2.3M" / "800" -> number (IOPS style suffixes). */
export function parseSi(v: string, unit = ""): number {
  const m = /^([0-9]*\.?[0-9]+)\s*([kKmMgG]?)/.exec(v.trim());
  if (!m) return 0;
  const f: Record<string, number> = { "": 1, k: 1e3, m: 1e6, g: 1e9 };
  void unit;
  return parseFloat(m[1]) * f[m[2].toLowerCase()];
}

// ---- tiny XML reader (DiskSpd, PCMark): elements, attributes and text; no DTD, no entities beyond the basic five ----
export interface XNode { name: string; attrs: Record<string, string>; children: XNode[]; text: string }

export function parseXml(src: string): XNode {
  const root: XNode = { name: "#root", attrs: {}, children: [], text: "" };
  const stack: XNode[] = [root];
  const re = /<!--[\s\S]*?-->|<\?[\s\S]*?\?>|<!\[CDATA\[([\s\S]*?)\]\]>|<(\/)?([A-Za-z_][\w:.-]*)((?:\s+[\w:.-]+\s*=\s*(?:"[^"]*"|'[^']*'))*)\s*(\/)?>|([^<]+)/g;
  const dec = (s: string) => s.replace(/&lt;/g, "<").replace(/&gt;/g, ">").replace(/&quot;/g, '"').replace(/&apos;/g, "'").replace(/&amp;/g, "&");
  let m: RegExpExecArray | null;
  while ((m = re.exec(src))) {
    if (m[1] != null) stack[stack.length - 1].text += m[1];
    else if (m[3]) {
      if (m[2]) {
        if (stack.length > 1) stack.pop();
      } else {
        const attrs: Record<string, string> = {};
        for (const a of m[4].matchAll(/([\w:.-]+)\s*=\s*(?:"([^"]*)"|'([^']*)')/g)) attrs[a[1]] = dec(a[2] ?? a[3] ?? "");
        const n: XNode = { name: m[3], attrs, children: [], text: "" };
        stack[stack.length - 1].children.push(n);
        if (!m[5]) stack.push(n);
      }
    } else if (m[6] != null) stack[stack.length - 1].text += dec(m[6]);
  }
  if (!root.children.length) throw new Error("not XML");
  return root.children[0];
}
export const xkids = (n: XNode, name: string) => n.children.filter((c) => c.name === name);
export const xfirst = (n: XNode | undefined, name: string) => n?.children.find((c) => c.name === name);
export const xtext = (n: XNode | undefined, name: string) => xfirst(n, name)?.text.trim() ?? "";
export function xall(n: XNode, name: string, out: XNode[] = []): XNode[] {
  if (n.name === name) out.push(n);
  for (const c of n.children) xall(c, name, out);
  return out;
}
