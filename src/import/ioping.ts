// ioping importer (pure): the human text output and `-J` JSON. ioping is queue depth 1 (one request at a time).
// Per-request times are real samples, so they give a real distribution (mapped onto the 8-per-octave grid).
import type { ImportedRun } from "../charts/contracts";
import { histFromValues, MIB, mkRow, mkRun, num, parseSi, percentile } from "./common";
import { parseSize } from "./fio";

const UNIT_US: Record<string, number> = { ns: 1e-3, us: 1, µs: 1, ms: 1e3, s: 1e6, min: 6e7 };
const toUs = (v: string, u: string) => num(v) * (UNIT_US[u] ?? 1);

function finish(file: string, version: string, times: number[], bs: number, write: boolean, st: { iops?: number; mbps?: number; avg?: number; count?: number; mdevSeen?: boolean }) {
  const sorted = [...times].sort((a, b) => a - b);
  const row = mkRow({
    name: `ioping ${bs ? bs + " B " : ""}${write ? "write" : "read"} QD1`,
    bs,
    read_pct: write ? 0 : 100,
    iops: st.iops ?? (times.length ? 1e6 / (times.reduce((s, x) => s + x, 0) / times.length) : 0),
    mbps: st.mbps ?? 0,
    hist: histFromValues(times),
    ios: times.length || (st.count ?? 0),
  });
  if (!row.mbps && bs) row.mbps = row.iops * bs;
  if (sorted.length) {
    row.p50_us = percentile(sorted, 50);
    row.p99_us = percentile(sorted, 99);
    row.lat_avg_us = st.avg ?? sorted.reduce((s, x) => s + x, 0) / sorted.length;
    if (sorted.length >= 1000) row.p999_us = percentile(sorted, 99.9);
  } else if (st.avg != null) row.lat_avg_us = st.avg;
  return mkRun("ioping", version, file, [row], [
    "ioping runs one request at a time (queue depth 1, one thread). Its 'iops' in the summary is 1 / mean latency, not a throughput; request pacing (-i) is not part of the figure.",
    sorted.length
      ? `Latency distribution built from the ${sorted.length} per-request times in the file (real samples, mapped to 8 per octave). Percentiles are exact on those samples; p99.9 is only given with at least 1000 requests.`
      : "The file has only the summary (min/avg/max/mdev): no per-request times, so the histogram is empty and there are no percentiles.",
    "Random access by default (ioping -L / -S sequential is not recorded in the output): shown as random.",
  ], undefined);
}

export function parseIoping(text: string, fileName: string): ImportedRun {
  const t = text.trim();
  if (t.startsWith("{") || t.startsWith("[")) return parseIopingJson(t, fileName);
  const times: number[] = [];
  let bs = 0, write = false;
  for (const l of t.split(/\r?\n/)) {
    const m = /^(\d+(?:\.\d+)?\s*[KMG]?i?B)\s+(<<<|>>>)\s.*?time=([\d.]+)\s*(ns|us|µs|ms|s|min)\b/i.exec(l);
    if (!m) continue;
    bs = bs || parseSize(m[1].replace(/\s+/g, ""));
    write = m[2] === ">>>";
    if (!/\((?:ignored|warmup)\)/i.test(l)) times.push(toUs(m[3], m[4]));
  }
  const st: { iops?: number; mbps?: number; avg?: number; count?: number } = {};
  // "2.00 k requests completed in 97.9 ms, 7.81 MiB read, 20.4 k iops, 79.7 MiB/s" (real ioping 1.3 uses SI suffixes on the count too)
  const U: Record<string, number> = { KIB: 1024, MIB: 1048576, GIB: 1073741824, KB: 1e3, MB: 1e6, GB: 1e9 };
  const sum = /([\d.]+\s*[kMG]?) requests completed in [\d.]+ \w+,\s*([\d.]+)\s*([KMG]i?B)\s+(?:read|written),\s*([\d.]+\s*[kMG]?) iops,\s*([\d.]+)\s*([KMG]i?B)\/s/i.exec(t);
  if (sum) {
    st.count = Math.round(parseSi(sum[1]));
    st.iops = parseSi(sum[4]);
    st.mbps = num(sum[5]) * U[sum[6].toUpperCase()];
    // the summary does not print the request size: total bytes / request count, rounded to 512 B
    if (!bs && st.count) bs = Math.round((num(sum[2]) * U[sum[3].toUpperCase()]) / st.count / 512) * 512;
    if (/written/i.test(sum[0])) write = true;
  }
  const mm = /min\/avg\/max\/mdev\s*=\s*[\d.]+\s*\S+\s*\/\s*([\d.]+)\s*(ns|us|µs|ms|s)/i.exec(t);
  if (mm) st.avg = toUs(mm[1], mm[2]);
  if (!times.length && !sum && !mm) throw new Error(`${fileName}: no ioping requests or statistics found`);
  const ver = /ioping\s+(\d+\.\d+(?:\.\d+)?)/i.exec(t)?.[1] ?? "unknown (output has no version)";
  return finish(fileName, ver, times, bs, write, st);
}

function parseIopingJson(t: string, fileName: string): ImportedRun {
  // ioping -J prints request objects and a final {"stat":...} object (one JSON value per line, or an array).
  const objs: any[] = [];
  try {
    const j = JSON.parse(t);
    objs.push(...(Array.isArray(j) ? j : [j]));
  } catch {
    for (const l of t.split(/\r?\n/)) {
      const s = l.trim().replace(/,$/, "");
      if (!s.startsWith("{")) continue;
      try { objs.push(JSON.parse(s)); } catch { /* skip */ }
    }
  }
  const times: number[] = [];
  let bs = 0, write = false;
  let stat: any;
  for (const o of objs) {
    if (o?.stat) stat = o.stat;
    else if ((o?.io ?? o)?.time != null && ((o?.io ?? o).request != null || (o?.io ?? o).size != null)) {
      // ioping 1.3 -J: {"timestamp":..,"target":{..},"io":{"request":1,"operation":"read","size":4096,"time":80020,"ignored":true}}
      const io = o.io ?? o;
      if (!io.ignored) times.push(num(io.time) / 1000); // ns -> us
      bs = bs || num(io.size);
      write = write || /write|>>>/i.test(String(io.type ?? io.operation ?? ""));
    } else if (o?.iops != null && o?.avg != null) stat = o;
  }
  if (!times.length && !stat) throw new Error(`${fileName}: no ioping requests or statistics found in the JSON`);
  const st = stat
    ? { iops: num(stat.iops) || undefined, mbps: stat.bps != null ? num(stat.bps) : stat.speed != null ? num(stat.speed) : undefined, avg: stat.avg != null ? num(stat.avg) / 1000 : undefined, count: num(stat.count ?? stat.valid) || undefined }
    : {};
  return finish(fileName, "unknown (JSON has no version)", times, bs, write, st);
}
void MIB;
