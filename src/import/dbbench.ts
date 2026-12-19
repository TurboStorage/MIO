// RocksDB db_bench text importer (pure). One row per benchmark line; with --histogram the "Microseconds per <op>" block
// that follows it gives a real distribution ("[ lo, hi ] count pct cum").
import type { ImportedRow, ImportedRun } from "../charts/contracts";
import { BYTES_PER_MIB, histFromRanges, mkRow, mkRun, num } from "./common";

export function parseDbBench(text: string, fileName: string): ImportedRun {
  const lines = text.split(/\r?\n/);
  const version = /RocksDB:\s+version\s+([\d.]+)/.exec(text)?.[1] ?? "unknown";
  const valueB = num(/Values:\s*(\d+)\s*bytes each/.exec(text)?.[1]) || 0;
  const rows: ImportedRow[] = [];
  let last: ImportedRow | undefined;
  let hist = false;
  for (let i = 0; i < lines.length; i++) {
    const m = /^(\w+)\s*:\s*([\d.]+)\s*micros\/op\s+(\d+)\s*ops\/sec(?:\s+([\d.]+)\s*seconds)?\s+(\d+)\s*operations;(?:\s*([\d.]+)\s*MB\/s)?/.exec(lines[i]);
    if (m) {
      const name = m[1];
      const readonly = /read|seek|iter/.test(name) && !/write/.test(name);
      last = mkRow({
        name,
        bs: valueB,
        read_pct: readonly ? 100 : /readwhilewriting|readrandomwriterandom|mixgraph/.test(name) ? 50 : 0,
        seq: /seq|fill(?!random)/.test(name) && !/random/.test(name),
        iops: num(m[3]),
        mbps: m[6] ? num(m[6]) * BYTES_PER_MIB : 0,
        lat_avg_us: num(m[2]),
        ios: num(m[5]),
      });
      rows.push(last);
      continue;
    }
    if (last && /^Microseconds per \w+:/.test(lines[i])) {
      const ranges: [number, number, number][] = [];
      for (let j = i + 1; j < lines.length; j++) {
        const r = /^[[(]\s*([\d.]+),\s*([\d.]+)\s*\]\s+(\d+)\s+[\d.]+%/.exec(lines[j]);
        if (r) ranges.push([num(r[1]), num(r[2]), num(r[3])]);
        if (/Percentiles:/.test(lines[j])) {
          // Every printed "P<n>: value" pair (P50, P75, P99, P99.9, P99.99 ...), not only the three MapIO keeps as fields.
          const pcts = [...lines[j].matchAll(/P(\d+(?:\.\d+)?):\s*([\d.]+)/g)].map((m) => ({ p: num(m[1]), us: num(m[2]) }));
          if (pcts.length) last.percentiles = pcts;
          const at = (q: number) => pcts.find((x) => x.p === q)?.us;
          if (at(50) != null) last.p50_us = at(50);
          if (at(99) != null) last.p99_us = at(99);
          if (at(99.9) != null) last.p999_us = at(99.9);
        }
        if (j > i + 1 && /^\w+\s*:\s*[\d.]+\s*micros\/op/.test(lines[j])) break;
      }
      if (ranges.length) {
        last.hist = histFromRanges(ranges);
        last.buckets = ranges.map(([lo, hi, count]) => ({ lo_us: lo, hi_us: hi, count }));
        last.ios = last.hist.reduce((s, c) => s + c, 0) || last.ios;
        hist = true;
      }
    }
  }
  return mkRun("db_bench", version, fileName, rows, [
    "db_bench measures key-value operations, not block I/O: 'bs' is the value size in bytes (0 if the header is missing), qd 1, and threads 1 (not printed). Read share is guessed from the benchmark name (readwhilewriting / mixed: 50).",
    "MB/s in db_bench is MiB (bytes / 1048576); converted to MB/s (x 1.048576). Latency avg = micros/op, which is wall time per op over all threads, not per-op latency.",
    hist ? "Histogram from --histogram: each [lo,hi] range's count goes to the bucket of the range midpoint; p50/p99/p99.9 from its Percentiles line." : "Run without --histogram: no distribution, no percentiles; the histogram is empty.",
  ]);
}
