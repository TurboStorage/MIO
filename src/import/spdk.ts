// SPDK nvme perf importer (pure): the device table and, with -L / -LL, the latency summary and histogram.
import type { ImportedRun } from "../charts/contracts";
import { BYTES_PER_MIB, histFromRanges, mkRow, mkRun, num } from "./common";

const norm = (s: string) => s.replace(/\s+/g, " ").replace(/:$/, "").trim();

export function parseSpdkPerf(text: string, fileName: string): ImportedRun {
  const version = /SPDK v([\w.+-]+)/.exec(text)?.[1] ?? "unknown";
  const lines = text.split(/\r?\n/);
  const rows = new Map<string, ReturnType<typeof mkRow>>();
  for (const l of lines) {
    const m = /^(.*?\bfrom core\s+\d+):\s+([\d.]+)\s+([\d.]+)\s+([\d.]+)\s+([\d.]+)\s+([\d.]+)\s*$/.exec(l);
    if (!m) continue;
    rows.set(norm(m[1]), mkRow({ name: norm(m[1]), iops: num(m[2]), mbps: num(m[3]) * BYTES_PER_MIB, lat_avg_us: num(m[4]) }));
  }
  const tot = /^Total\s*:\s+([\d.]+)\s+([\d.]+)\s+([\d.]+)/m.exec(text);
  if (rows.size > 1 && tot) rows.set("Total", mkRow({ name: "Total (all devices)", iops: num(tot[1]), mbps: num(tot[2]) * BYTES_PER_MIB, lat_avg_us: num(tot[3]) }));
  if (!rows.size) throw new Error(`${fileName}: no "<device> from core N: IOPS MiB/s ..." lines`);
  // -L: "Summary latency data for <device> from core N:" then "  99.00000% : 12.345us"; -LL: "Latency histogram for ..." then ranges.
  let hist = false, summ = false;
  for (let i = 0; i < lines.length; i++) {
    const h = /^(Summary latency data|Latency histogram) for (.*?\bfrom core\s+\d+):/.exec(lines[i]);
    if (!h) continue;
    const key = norm(h[2]);
    const row = rows.get(key);
    if (!row) continue;
    const ranges: [number, number, number][] = [];
    let seen = false;
    for (let j = i + 1; j < lines.length; j++) {
      if (/^(Summary latency data|Latency histogram) for /.test(lines[j])) break;
      if (/^=+\s*$/.test(lines[j])) continue;
      if (!lines[j].trim()) { if (seen) break; continue; }
      seen = true;
      const pm = /^\s*([\d.]+)%\s*:\s*([\d.]+)\s*us/.exec(lines[j]);
      if (pm && h[1] === "Summary latency data") {
        const p = num(pm[1]);
        // Every printed percentile (1, 50, 99, 99.9 ...), not only the three MapIO keeps as fields.
        (row.percentiles ??= []).push({ p, us: num(pm[2]) });
        if (p === 50) row.p50_us = num(pm[2]);
        if (p === 99) row.p99_us = num(pm[2]);
        if (p === 99.9) row.p999_us = num(pm[2]);
        summ = true;
        continue;
      }
      const rm = /^\s*([\d.]+)\s*-\s*([\d.]+):\s*[\d.]+%\s*\(\s*(\d+)\)/.exec(lines[j]);
      if (rm) ranges.push([num(rm[1]), num(rm[2]), num(rm[3])]);
    }
    if (ranges.length) {
      row.hist = histFromRanges(ranges);
      row.buckets = ranges.map(([lo, hi, count]) => ({ lo_us: lo, hi_us: hi, count }));
      row.ios = row.hist.reduce((s, c) => s + c, 0);
      hist = true;
    }
  }
  return mkRun("spdk-perf", version, fileName, [...rows.values()], [
    "One row per namespace/core line; the printed table has no block size, queue depth or read mix (those are command-line options), so bs, qd and read% are unknown here (0/1/100).",
    hist ? "Histogram from the -LL ranges: each range's I/O count goes to the bucket of the range midpoint (SPDK's ranges are narrower than 1/8 octave at low latencies and wider at the top)." : "No -LL histogram in the file: the histogram is empty.",
    summ ? "Percentiles: every line of the -L summary (SPDK prints them in us); p50/p99/p99.9 are also the fields." : "No -L summary: no percentiles (SPDK prints them only with -L).",
    ...(hist ? ["The -LL ranges are kept as buckets (lo/hi in us, I/O count)."] : []),
    "MiB/s converted to MB/s (x 1.048576).",
  ]);
}
