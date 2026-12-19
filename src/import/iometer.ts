// Iometer results CSV importer (pure: no DOM). Takes the 'ALL' result row of each access specification.
import type { ImportedRow, ImportedRun } from "../charts/contracts";
import { BYTES_PER_MB } from "./common";

function splitCsv(line: string): string[] {
  const out: string[] = [];
  let cur = "";
  let q = false;
  for (let i = 0; i < line.length; i++) {
    const c = line[i];
    if (q) {
      if (c === '"' && line[i + 1] === '"') { cur += '"'; i++; }
      else if (c === '"') q = false;
      else cur += c;
    } else if (c === '"') q = true;
    else if (c === ",") { out.push(cur); cur = ""; }
    else cur += c;
  }
  out.push(cur);
  return out;
}

interface Spec { bs: number; readPct: number; randPct: number }

export function parseIometer(text: string, fileName: string): ImportedRun {
  const lines = text.replace(/^\ufeff/, "").split(/\r?\n/);
  if (!lines.some((l) => l.startsWith("'Results")) || !lines.some((l) => l.startsWith("'Version")))
    throw new Error(`${fileName}: not an Iometer results CSV (no 'Version / 'Results sections)`);
  const after = (tag: string) => {
    const i = lines.findIndex((l) => l.startsWith(tag));
    return i >= 0 ? (lines[i + 1] ?? "").trim() : "";
  };
  const version = after("'Version") || "unknown";
  const stamp = after("'Time Stamp");
  let when_ms: number | undefined;
  const sm = /^(\d{4})-(\d\d)-(\d\d) (\d\d):(\d\d):(\d\d)/.exec(stamp);
  if (sm) when_ms = new Date(+sm[1], +sm[2] - 1, +sm[3], +sm[4], +sm[5], +sm[6]).getTime();

  // Iometer repeats a complete Access specifications + Results block for every pass in a multi-pass CSV.
  const specs = new Map<string, Spec>();
  for (let a0 = 0; a0 < lines.length; a0++) {
    if (!lines[a0].startsWith("'Access specifications")) continue;
    const a1 = lines.findIndex((l, i) => i > a0 && l.startsWith("'End access specifications"));
    if (a1 <= a0) continue;
    for (let i = a0 + 1; i < a1; i++) {
      if (lines[i].startsWith("'Access specification name")) {
        const name = splitCsv(lines[i + 1] ?? "")[0];
        let j = i + 3; // skip the 'size,... header
        let w = 0, bsw = 0, rd = 0, rnd = 0;
        for (; j < a1 && lines[j] && !lines[j].startsWith("'"); j++) {
          const c = splitCsv(lines[j]).map(Number);
          const share = c[1] || 0;
          w += share;
          bsw += (c[0] || 0) * share;
          rd += (c[2] || 0) * share;
          rnd += (c[3] || 0) * share;
        }
        if (w > 0) specs.set(name, { bs: Math.round(bsw / w), readPct: rd / w, randPct: rnd / w });
      }
    }
  }

  const rows: ImportedRow[] = [];
  const resultStarts = lines.flatMap((line, i) => line.startsWith("'Results") ? [i] : []);
  if (!resultStarts.length) throw new Error(`${fileName}: Iometer CSV has no results section`);
  let sectionsRead = 0;
  for (const r0 of resultStarts) {
    const hi = lines.findIndex((l, i) => i > r0 && l.startsWith("'Target Type"));
    if (hi < 0) throw new Error(`${fileName}: Iometer CSV has no results header after section ${sectionsRead + 1}`);
    const head = splitCsv(lines[hi].slice(1));
    const col = (n: string) => head.indexOf(n);
    for (const n of ["IOps", "MBps (Decimal)", "Average Response Time"])
      if (col(n) < 0) throw new Error(`${fileName}: Iometer CSV is missing column "${n}"`);
    const num = (c: string[], n: string) => {
      const i = col(n);
      const v = i >= 0 ? parseFloat(c[i]) : NaN;
      return Number.isFinite(v) ? v : 0;
    };

    // Coarse response-time buckets: "0 to 50 uS", "0.5 to 1 mS", "1 to 2 s", ">= 10 s" (open-ended).
    const UNIT: Record<string, number> = { uS: 1, mS: 1000, s: 1e6, S: 1e6 };
    const bucketCols: { i: number; lo_us: number; hi_us: number | null }[] = [];
    head.forEach((h, i) => {
      const n = h.trim();
      const open = /^>=\s*([\d.]+)\s*(uS|mS|s|S)$/.exec(n);
      if (open) return void bucketCols.push({ i, lo_us: parseFloat(open[1]) * UNIT[open[2]], hi_us: null });
      const m = /^([\d.]+)\s+to\s+([\d.]+)\s*(uS|mS|s|S)$/.exec(n);
      if (m) bucketCols.push({ i, lo_us: parseFloat(m[1]) * UNIT[m[3]], hi_us: parseFloat(m[2]) * UNIT[m[3]] });
    });
    const nextSection = lines.findIndex((line, i) => i > hi && /^'(?:Time Stamp|Access specifications|Results|End Test)\b/.test(line));
    const sectionEnd = nextSection < 0 ? lines.length : nextSection;
    for (let i = hi + 1; i < sectionEnd; i++) {
      if (!lines[i] || lines[i].startsWith("'")) continue;
      const c = splitCsv(lines[i]);
      if (c[0] !== "ALL") continue;
      const name = c[col("Access Specification Name")] ?? "";
      const spec = specs.get(name);
      const readIops = num(c, "Read IOps");
      const writeIops = num(c, "Write IOps");
      const buckets = bucketCols.map((b) => ({ lo_us: b.lo_us, hi_us: b.hi_us, count: parseFloat(c[b.i]) || 0 }));
      rows.push({
        ...(buckets.length ? { buckets } : {}),
        name: `${name} [result section ${sectionsRead + 1}]`,
        bs: spec?.bs ?? 0,
        qd: Math.max(1, num(c, "Queue Depth")),
        threads: Math.max(1, num(c, "# Workers")),
        read_pct: spec ? spec.readPct : readIops + writeIops > 0 ? (100 * readIops) / (readIops + writeIops) : 0,
        seq: spec ? spec.randPct < 50 : false,
        iops: num(c, "IOps"),
        mbps: num(c, "MBps (Decimal)") * BYTES_PER_MB,
        hist: [],
        lat_avg_us: num(c, "Average Response Time") * 1000,
        ios: num(c, "Read I/Os") + num(c, "Write I/Os"),
      });
    }
    sectionsRead++;
  }
  if (!rows.length) throw new Error(`${fileName}: Iometer CSV has no 'ALL' result rows`);
  const notes = [
    `Taken from the 'ALL' result rows in all ${sectionsRead} result section${sectionsRead === 1 ? "" : "s"} (MANAGER, WORKER and PROCESSOR rows are skipped).`,
    "Iometer saves average and maximum response time and coarse latency buckets (0-50 us, 50-100 us, ...), not a fine distribution: the histogram is empty and no percentiles are shown (spreading coarse buckets over MapIO's grid would invent a shape). The buckets are kept as printed (buckets field); their counts sum to the I/O count.",
    "Response times are in ms in the CSV, shown here in us. MBps is the decimal column (1e6 bytes).",
    "Queue depth is Iometer's per-worker outstanding I/Os; threads is its worker count.",
  ];
  return { tool: "iometer", speed_unit: "bytes_per_second", version, source_file: fileName, label: `Iometer ${version} - ${fileName}`, ...(when_ms != null ? { when_ms } : {}), rows, notes };
}
