// Application-level benchmarks (pure): SSD-iq's iob run summary, DLIO's summary.json, Vdbench's summary/flatfile,
// PCMark 10 / 3DMark storage Result.xml. These report rates and averages; none saves a latency distribution.
import type { ImportedRow, ImportedRun } from "../charts/contracts";
import { BYTES_PER_MB, BYTES_PER_MIB, mkRow, mkRun, num, parseXml, type XNode, xall } from "./common";

/** iob (SSD-iq) run summary: total/read/write MIOPS, GiB/s and read/write latency avg, p50, p99, p99.9. */
export function parseSsdIq(text: string, fileName: string): ImportedRun {
  const ver = /\biob\s+v?(\d+(?:\.\d+)*)/i.exec(text)?.[1] ?? /\bgit\s+([0-9a-f]{7,})/i.exec(text)?.[1] ?? "unknown (iob prints no version)";
  const bs = num(/\b(?:bs|block ?size)\s*[=:]\s*(\d+)/i.exec(text)?.[1]);
  const qd = num(/\b(?:qd|queue ?depth|iodepth)\s*[=:]\s*(\d+)/i.exec(text)?.[1]) || 1;
  const threads = num(/\bthreads?\s*[=:]\s*(\d+)/i.exec(text)?.[1]) || 1;
  // Example iob output: "summary total: 0.6769 MIOPS (reads: 0.6769 write: 0) total: 2.582 GiB/s (...)"
  // and "latency [us]: read avg: 57.73 50p: 55 99p: 87 99.9p: 113 write avg: 0 50p: 0 99p: 0 99.9p: 0".
  const real = /summary total:\s*([\d.]+)\s*MIOPS\s*\(reads:\s*([\d.]+)\s*write:\s*([\d.]+)\)\s*total:\s*([\d.]+)\s*GiB\/s/i.exec(text);
  const realLat = /latency \[us\]:\s*read avg:\s*([\d.]+)\s*50p:\s*([\d.]+)\s*99p:\s*([\d.]+)\s*99\.9p:\s*([\d.]+)\s*write avg:\s*([\d.]+)\s*50p:\s*([\d.]+)\s*99p:\s*([\d.]+)\s*99\.9p:\s*([\d.]+)/i.exec(text);
  const miops = real?.[1] ?? /\bMIOPS\s*[=:]?\s*([\d.]+)/i.exec(text)?.[1];
  const rM = real?.[2] ?? /\bread\s+MIOPS\s*[=:]?\s*([\d.]+)/i.exec(text)?.[1];
  const wM = real?.[3] ?? /\bwrite\s+MIOPS\s*[=:]?\s*([\d.]+)/i.exec(text)?.[1];
  const gib = real?.[4] ?? /([\d.]+)\s*GiB\/s/i.exec(text)?.[1];
  if (!miops && !rM && !wM) throw new Error(`${fileName}: no iob summary (MIOPS line) found`);
  const total = num(miops) || num(rM) + num(wM);
  const rows: ImportedRow[] = [];
  const lat = (dir: "read" | "write") => {
    if (realLat) {
      const o = dir === "read" ? 1 : 5;
      return { avg: num(realLat[o]), p50: num(realLat[o + 1]), p99: num(realLat[o + 2]), p999: num(realLat[o + 3]) };
    }
    const m = new RegExp(`${dir}\\b[^\\n]*?avg\\s*[=:]?\\s*([\\d.]+)[^\\n]*?p50\\s*[=:]?\\s*([\\d.]+)[^\\n]*?p99\\s*[=:]?\\s*([\\d.]+)[^\\n]*?p99\\.9\\s*[=:]?\\s*([\\d.]+)`, "i").exec(text);
    return m ? { avg: num(m[1]), p50: num(m[2]), p99: num(m[3]), p999: num(m[4]) } : undefined;
  };
  const r = lat("read"), w = lat("write");
  const base = { bs, qd, threads };
  const share = total > 0 ? (num(rM) || total) / total : 1;
  rows.push(mkRow({ name: "iob total", ...base, read_pct: num(rM) + num(wM) > 0 ? Math.round((1e6 * 100 * num(rM)) / (num(rM) + num(wM))) / 1e6 : 100, iops: total * 1e6, mbps: gib ? num(gib) * 1073741824 : 0 }));
  // iob prints exactly 50p, 99p and 99.9p: all three are the percentile list (and the fields).
  const pcts = (x: { p50: number; p99: number; p999: number }) => [{ p: 50, us: x.p50 }, { p: 99, us: x.p99 }, { p: 99.9, us: x.p999 }];
  if (num(rM) > 0 && r) rows.push(mkRow({ name: "iob read", ...base, read_pct: 100, iops: num(rM) * 1e6, mbps: bs ? num(rM) * 1e6 * bs : 0, lat_avg_us: r.avg, p50_us: r.p50, p99_us: r.p99, p999_us: r.p999, percentiles: pcts(r) }));
  if (num(wM) > 0 && w) rows.push(mkRow({ name: "iob write", ...base, read_pct: 0, iops: num(wM) * 1e6, mbps: bs ? num(wM) * 1e6 * bs : 0, lat_avg_us: w.avg, p50_us: w.p50, p99_us: w.p99, p999_us: w.p999, percentiles: pcts(w) }));
  void share;
  return mkRun("ssd-iq", ver, fileName, rows, [
    "SSD-iq iob summary: MIOPS x 1e6 = IOPS; GiB/s x 1.073741824 = GB/s. Latency avg/p50/p99/p99.9 are averaged across threads by iob (not merged), in us, clipped at 19999 us; the histograms are not in the summary, so the histogram is empty.",
    "Block size, queue depth and threads come from the run header when printed (0/1/1 otherwise). Per-second WA and SMART columns in iob-log/iob-smart are not imported.",
  ]);
}

/** DLIO summary.json (rank 0). */
export function parseDlio(text: string, fileName: string): ImportedRun {
  let j: any;
  try { j = JSON.parse(text); } catch (e) { throw new Error(`${fileName}: DLIO summary.json does not parse (${(e as Error).message})`, { cause: e }); }
  const m = j?.metric;
  if (!m || m.train_throughput_mean_samples_per_second == null) throw new Error(`${fileName}: no metric.train_throughput_mean_samples_per_second (not a DLIO summary.json)`);
  const row = mkRow({
    name: `DLIO training (${num(j.num_accelerators) || 1} accelerators)`,
    threads: num(j.num_accelerators) || 1,
    iops: num(m.train_throughput_mean_samples_per_second),
    mbps: num(m.train_io_mean_MB_per_second) * BYTES_PER_MIB,
    seq: false,
  });
  const au = m.train_au_mean_percentage != null ? ` Accelerator utilisation ${num(m.train_au_mean_percentage).toFixed(1)}% (${m.train_au_meet_expectation ?? "n/a"}).` : "";
  return mkRun("dlio", "unknown (summary.json has no version)", fileName, [row], [
    "DLIO is an AI-training I/O emulator: 'iops' is samples per second (not I/Os), mbps is train_io_mean_MB_per_second (MiB/s, x 1.048576), block size is the sample size (unknown here: 0). No latency or distribution: histogram empty." + au,
  ]);
}

/** Vdbench summary.html / flatfile.html: the 'avg_' interval line (or last interval) of each run. */
export function parseVdbench(text: string, fileName: string): ImportedRun {
  const clean = text.replace(/<[^>]+>/g, "").replace(/&nbsp;/g, " ").replace(/&lt;/g, "<").replace(/&gt;/g, ">");
  const ver = /Vdbench distribution:\s*(vdbench\w+)/i.exec(clean)?.[1] ?? /vdbench\s*(\d+\.\d+(?:\.\d+)*)/i.exec(clean)?.[1] ?? "unknown";
  const lines = clean.split(/\r?\n/);
  let rd = "run";
  const best = new Map<string, { c: number[]; avg: boolean }>();
  // Summary layout: interval i/o-rate MB/sec bytes/io read% resp read-resp write-resp resp-max resp-stddev queue cpu cpu
  for (const l of lines) {
    const rm = /\bRD=([\w.-]+)/.exec(l);
    if (rm) rd = rm[1];
    const m = /^\s*(?:[\d:.]+\s+)?(avg_[\d-]+|\d+)\s+((?:[\d.]+\s+){9,}[\d.]+)/.exec(l);
    if (!m) continue;
    const isAvg = m[1].startsWith("avg");
    const cur = best.get(rd);
    if (cur && cur.avg && !isAvg) continue;
    best.set(rd, { c: m[2].trim().split(/\s+/).map(Number), avg: isAvg });
  }
  const rows: ImportedRow[] = [];
  for (const [name, { c }] of best) {
    rows.push(mkRow({
      name, iops: c[0], mbps: c[1] * BYTES_PER_MIB, bs: Math.round(c[2]), read_pct: c[3],
      lat_avg_us: c[4] * 1000, p999_us: undefined, qd: Math.max(1, Math.round(c[9] ?? 1)),
    }));
  }
  for (const r of rows) delete r.p999_us;
  if (!rows.length) throw new Error(`${fileName}: no Vdbench interval lines found`);
  return mkRun("vdbench", ver, fileName, rows, [
    "One row per run definition: its 'avg_' line when printed, otherwise the last interval. Vdbench MB/sec is 1048576 bytes: converted to MB/s (x 1.048576). Response time ms -> us.",
    "Vdbench has no percentile column; histogram.html holds response-time histograms in its own bins and is not imported: the histogram is empty. Queue depth is the 'queue depth' column; threads and access pattern are not in the summary (1, random).",
  ]);
}

/** PCMark 10 / 3DMark storage Result.xml (from inside the .pcmark10-result / .3dmark-result zip). */
export function parsePcmark(text: string, fileName: string): ImportedRun {
  let root: XNode;
  try { root = parseXml(text); } catch { throw new Error(`${fileName}: Result.xml does not parse`); }
  const find = (re: RegExp) => {
    const hits: { n: XNode; v: number }[] = [];
    const visit = (n: XNode) => {
      const v = n.text.trim();
      if (re.test(n.name) && v && Number.isFinite(parseFloat(v))) hits.push({ n, v: parseFloat(v) });
      for (const [a, av] of Object.entries(n.attrs)) if (re.test(a) && Number.isFinite(parseFloat(av))) hits.push({ n, v: parseFloat(av) });
      n.children.forEach(visit);
    };
    visit(root);
    return hits;
  };
  const score = find(/^(storagescore|score|overallscore)$/i)[0]?.v;
  // Real 3DMark Storage Result.xml (captured on G:) has StorageBandwidthOverall and StorageAverageAccessTimeOverall plus one
  // StorageXxBandwidth / StorageXxAverageAccessTime pair per trace test: the overall values must win over the first per-test element.
  const bw = find(/^storagebandwidthoverall$/i)[0]?.v ?? find(/bandwidth/i)[0]?.v;
  const aat = find(/^storageaverageaccesstimeoverall$/i)[0]?.v ?? find(/(access_?time|aat)/i)[0]?.v;
  if (score == null && bw == null && aat == null) throw new Error(`${fileName}: no score, bandwidth or access-time elements in Result.xml`);
  const ver = xall(root, "version")[0]?.text.trim() || root.attrs.version || xall(root, "Version")[0]?.text.trim() || "unknown";
  const is3d = /3dmark/i.test(text.slice(0, 4000));
  const row = mkRow({
    name: `${is3d ? "3DMark" : "PCMark 10"} storage${score != null ? ` (score ${score})` : ""}`,
    mbps: (bw ?? 0) * BYTES_PER_MB,
    lat_avg_us: aat,
    seq: false,
  });
  const rows = [row];
  const res = xall(root, "result")[0]; // the first <result> is the whole run (passIndex -1); later ones repeat it per pass
  for (const n of res?.children ?? []) {
    const m = /^Storage([A-Za-z]+)Bandwidth$/.exec(n.name);
    if (!m || /^Overall$/i.test(m[1])) continue;
    const t = xall(res, `Storage${m[1]}AverageAccessTime`)[0];
    rows.push(mkRow({ name: `${is3d ? "3DMark" : "PCMark 10"} storage test ${m[1]}`, mbps: num(n.text) * BYTES_PER_MB, lat_avg_us: t ? num(t.text) : undefined, seq: false }));
  }
  return mkRun(is3d ? "3dmark" : "pcmark10", ver, fileName, rows, [
    "Trace-playback storage benchmark: the overall bandwidth is bytes / busy time (not wall clock) and the access time is an average over all I/Os in the traces. IOPS, block size and queue depth are not single values (0 / 1), no distribution: histogram empty.",
    "Read from Result.xml: unpack the .pcmark10-result or .3dmark-result zip first (a zip is not read here). Bandwidth is taken as MB/s and access time as us as the guide defines them.",
  ]);
}
