// DiskSpd importer (pure): XML (-Rxml) and the default text report. One row per <Target> per <TimeSpan>.
import type { ImportedRow, ImportedRun } from "../charts/contracts";
import { mkRow, mkRun, num, parseXml, type XNode, xall, xfirst, xkids, xtext } from "./common";
import { parseSize } from "./fio";

const HIST_NOTE =
  "DiskSpd saves a latency percentile curve, not a distribution: the histogram is empty (a curve cannot be turned into counts). p50/p99/p99.9 and the full percentile table come from the percentile table.";

/** Every row of DiskSpd's percentile table (0..100 and the 9s) for one direction, in us, ascending by p. */
function pctFromBuckets(span: XNode, which: "Read" | "Write" | "Total"): { p: number; us: number }[] {
  const out: { p: number; us: number }[] = [];
  const lat = xfirst(span, "Latency");
  if (!lat) return out;
  for (const b of xkids(lat, "Bucket")) {
    const p = parseFloat(xtext(b, "Percentile"));
    const v = xtext(b, `${which}Milliseconds`);
    if (Number.isFinite(p) && v !== "") out.push({ p, us: num(v) * 1000 });
  }
  return out.sort((a, b) => a.p - b.p);
}
const atP = (pc: { p: number; us: number }[], p: number) => pc.find((x) => x.p === p)?.us;

export function parseDiskspdXml(text: string, fileName: string): ImportedRun {
  let root: XNode;
  try {
    root = parseXml(text);
  } catch {
    throw new Error(`${fileName}: DiskSpd XML does not parse`);
  }
  if (root.name !== "Results") throw new Error(`${fileName}: not DiskSpd XML (root element is <${root.name}>, expected <Results>)`);
  const version = xtext(xfirst(xfirst(root, "System"), "Tool"), "Version") || "unknown";
  const when = Date.parse(xtext(xfirst(root, "System"), "RunTime"));
  // Profile targets, by timespan index and path.
  const prof = new Map<string, XNode>();
  const profSpans = xall(xfirst(root, "Profile") ?? root, "TimeSpan").filter((t) => xfirst(t, "Targets"));
  profSpans.forEach((ts, i) => {
    for (const t of xall(ts, "Target")) prof.set(`${i}|${xtext(t, "Path")}`, t);
  });
  const resSpans = xkids(root, "TimeSpan");
  const rows: ImportedRow[] = [];
  let multi = false;
  resSpans.forEach((span, si) => {
    const secs = num(xtext(span, "TestTimeSeconds")) || 1;
    const targets = new Map<string, { bytes: number; rb: number; wb: number; io: number; rio: number; wio: number }>();
    for (const th of xkids(span, "Thread")) {
      for (const t of xkids(th, "Target")) {
        const p = xtext(t, "Path");
        const a = targets.get(p) ?? { bytes: 0, rb: 0, wb: 0, io: 0, rio: 0, wio: 0 };
        a.bytes += num(xtext(t, "BytesCount"));
        a.rb += num(xtext(t, "ReadBytes"));
        a.wb += num(xtext(t, "WriteBytes"));
        a.io += num(xtext(t, "IOCount"));
        a.rio += num(xtext(t, "ReadCount"));
        a.wio += num(xtext(t, "WriteCount"));
        targets.set(p, a);
      }
    }
    if (targets.size > 1) multi = true;
    const dom = [...targets.values()].reduce((s, a) => s + a.rio, 0) >= [...targets.values()].reduce((s, a) => s + a.wio, 0) ? "Read" : "Write";
    const both = [...targets.values()].some((a) => a.rio > 0) && [...targets.values()].some((a) => a.wio > 0);
    const pc = pctFromBuckets(span, both ? "Total" : dom);
    const p50 = atP(pc, 50), p99 = atP(pc, 99), p999 = atP(pc, 99.9);
    const lat = xfirst(span, "Latency");
    const avgMs = num(xtext(lat, both ? "AverageTotalMilliseconds" : `Average${dom}Milliseconds`)) || num(xtext(lat, "AverageTotalMilliseconds"));
    for (const [path, a] of targets) {
      const pt = prof.get(`${si}|${path}`);
      const io = a.io || a.rio + a.wio;
      const bs = pt ? parseSize(xtext(pt, "BlockSize")) || Math.round(a.bytes / Math.max(1, io)) : Math.round(a.bytes / Math.max(1, io));
      const row = mkRow({
        name: `${path} (timespan ${si + 1})`,
        bs,
        qd: pt ? num(xtext(pt, "RequestCount")) || 1 : 1,
        threads: pt ? num(xtext(pt, "ThreadsPerFile")) || num(xtext(span, "ThreadCount")) || 1 : num(xtext(span, "ThreadCount")) || 1,
        read_pct: a.rb + a.wb > 0 ? (100 * a.rb) / (a.rb + a.wb) : 0,
        seq: pt ? !xfirst(pt, "Random") && !xfirst(pt, "RandomAccess") : false,
        iops: io / secs,
        mbps: a.bytes / secs,
        ios: io,
      });
      if (avgMs) row.lat_avg_us = avgMs * 1000;
      if (p50 != null) row.p50_us = p50;
      if (p99 != null) row.p99_us = p99;
      if (p999 != null) row.p999_us = p999;
      if (pc.length) row.percentiles = pc.map((x) => ({ ...x }));
      if (both) {
        const pr = pctFromBuckets(span, "Read"), pw = pctFromBuckets(span, "Write");
        if (pr.length && pw.length) { row.percentiles_r = pr; row.percentiles_w = pw; }
      }
      rows.push(row);
    }
  });
  const notes = [
    HIST_NOTE,
    "Rows are summed over a target's threads; MB/s is decimal (bytes / 1e6).",
    "percentiles: the whole percentile table of the column p50/p99 use (Total for mixed read+write, else the one direction). One list per row: a mixed run's other direction is not kept separately.",
  ];
  if (multi) notes.push("Several targets in one timespan share the timespan's latency figures (DiskSpd reports latency per timespan, not per target).");
  return mkRun("diskspd", version, fileName, rows, notes, when);
}

/** A text-report row label as a percentile: "min" 0, "50th" 50, "3-nines" 99.9, "max" 100; null otherwise. */
function pctLabel(label: string): number | null {
  if (label === "min") return 0;
  if (label === "max") return 100;
  const th = /^(\d+)th$/.exec(label);
  if (th) return Number(th[1]);
  const nines = /^(\d+)-nines$/.exec(label);
  if (nines) return Number((100 - 10 ** (2 - Number(nines[1]))).toFixed(10));
  return null;
}

/** DiskSpd's default (non-XML) report, as printed with -L or -D. The text report has no version line. */
export function parseDiskspdText(textIn: string, fileName: string): ImportedRun {
  const text = textIn.replace(/\r\n/g, "\n");
  const cmd = /Command Line:\s*(.*)/.exec(text)?.[1] ?? "";
  const spans = text.split(/^Results for timespan \d+:/m);
  if (spans.length < 2) throw new Error(`${fileName}: not DiskSpd text output (no "Results for timespan")`);
  const head = spans[0];
  const bsIn = /block size:\s*(\S+)/.exec(head)?.[1] ?? "";
  const qd = num(/outstanding I\/O operations per thread:\s*(\d+)/.exec(head)?.[1] ?? 1) || 1;
  const thr = num(/threads per file:\s*(\d+)/.exec(head)?.[1] ?? 1) || 1;
  const seq = /using sequential I\/O/.test(head) || (!/using random I\/O/.test(head));
  const mix = /write ratio:\s*(\d+)/.exec(head);
  const readPct = mix ? 100 - num(mix[1]) : /performing write test/.test(head) ? 0 : 100;
  const st = /start time:\s*(\d{4})\/(\d\d)\/(\d\d) (\d\d):(\d\d):(\d\d)/.exec(head);
  const when = st ? Date.UTC(+st[1], +st[2] - 1, +st[3], +st[4], +st[5], +st[6]) : undefined;
  const rows: ImportedRow[] = [];
  spans.slice(1).forEach((s, i) => {
    const secs = num(/actual test time:\s*([\d.]+)s/.exec(s)?.[1]) || 1;
    const tot = /Total IO[\s\S]*?\ntotal:\s*(\d+)\s*\|\s*(\d+)\s*\|\s*([\d.]+)\s*\|\s*([\d.]+)\s*\|\s*([\d.]+)/.exec(s);
    if (!tot) return;
    const ios = num(tot[2]);
    const row = mkRow({
      name: `${cmd.split(/\s+/).filter((x) => /^-[A-Za-z]/.test(x)).join(" ") || "diskspd"} (timespan ${i + 1})`,
      bs: parseSize(bsIn) || Math.round(num(tot[1]) / Math.max(1, ios)),
      qd,
      threads: Math.max(thr, num(/thread count:\s*(\d+)/.exec(s)?.[1]) || 1),
      read_pct: readPct,
      seq,
      iops: ios / secs,
      mbps: num(tot[1]) / secs,
      lat_avg_us: num(tot[5]) * 1000,
      ios,
    });
    const lt = /Total latency distribution:[\s\S]*?\n-+\n([\s\S]*?)(?:\n\s*\n|$)/.exec(s)?.[1] ?? "";
    // Total column of the table: min, 25th ... 99th, 3-nines (99.9) ... 9-nines, max. Read and Write columns are not kept (see notes).
    const pct: { p: number; us: number }[] = [];
    const pr: { p: number; us: number }[] = [], pw: { p: number; us: number }[] = [];
    for (const l of lt.split("\n")) {
      const c = l.split("|").map((x) => x.trim());
      const pl = pctLabel(c[0]);
      if (pl == null) continue;
      const v = parseFloat(c[3]);
      if (Number.isFinite(v)) pct.push({ p: pl, us: v * 1000 });
      const rv = parseFloat(c[1]), wv = parseFloat(c[2]);
      if (Number.isFinite(rv)) pr.push({ p: pl, us: rv * 1000 });
      if (Number.isFinite(wv)) pw.push({ p: pl, us: wv * 1000 });
    }
    if (pr.length && pw.length) { row.percentiles_r = pr; row.percentiles_w = pw; }
    if (pct.length) row.percentiles = pct;
    if (atP(pct, 50) != null) row.p50_us = atP(pct, 50);
    if (atP(pct, 99) != null) row.p99_us = atP(pct, 99);
    if (atP(pct, 99.9) != null) row.p999_us = atP(pct, 99.9);
    rows.push(row);
  });
  const notes = [
    HIST_NOTE,
    "Text report: DiskSpd prints no version, so the version is unknown. Block size, queue depth and thread count come from the 'Input parameters' block; MB/s is decimal (bytes / 1e6).",
  ];
  notes.push("percentiles: the Total column of the latency table (min to max, all printed rows). Read and Write columns are not kept: the row has one list.");
  return mkRun("diskspd", "unknown (text report has no version)", fileName, rows, notes, when);
}
