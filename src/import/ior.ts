// IOR (text results table and -O summaryFormat=JSON) and mdtest (text SUMMARY rate) importers (pure).
import type { ImportedRow, ImportedRun } from "../charts/contracts";
import { BYTES_PER_MIB, mkRow, mkRun, num } from "./common";

function mkIor(file: string, version: string, rows: ImportedRow[]): ImportedRun {
  return mkRun("ior", version, file, rows, [
    "IOR prints bandwidth, IOPS and a mean latency per repetition; no distribution or percentiles, so the histogram is empty. One row per write/read per repetition.",
    "bw(MiB/s) is converted to MB/s (x 1.048576). Threads = MPI tasks. IOR's 'Latency(s)' is the mean per transfer. Queue depth is 1 (synchronous transfers).",
  ]);
}

export function parseIor(text: string, fileName: string): ImportedRun {
  const t = text.trim();
  if (t.startsWith("{")) return parseIorJson(t, fileName);
  const version = /(IOR-\d+(?:\.\d+)*)/.exec(text)?.[1] ?? "unknown";
  const tasks = num(/^tasks\s*:\s*(\d+)/m.exec(text)?.[1]) || 1;
  const fpp = /file-per-process/i.test(/^access\s*:\s*(.*)$/m.exec(text)?.[1] ?? "");
  void fpp;
  const rand = /random/i.test(/^ordering in a file\s*:\s*(.*)$/m.exec(text)?.[1] ?? "");
  const am = /^aggregate filesize\s*:\s*([\d.]+)\s*(KiB|MiB|GiB|TiB|bytes)/m.exec(text);
  const agg = am ? num(am[1]) * ({ bytes: 1, KiB: 1024, MiB: 1048576, GiB: 1073741824, TiB: 1099511627776 } as Record<string, number>)[am[2]] : 0;
  const rows: ImportedRow[] = [];
  const it: Record<string, number> = {};
  const lines = text.split(/\r?\n/);
  const start = lines.findIndex((l) => /^access\s+bw\(MiB\/s\)/.test(l));
  if (start < 0) throw new Error(`${fileName}: no IOR results table (access bw(MiB/s) ...)`);
  const head = lines[start].trim().split(/\s+/);
  const col = (n: string) => head.findIndex((h) => h.startsWith(n));
  for (let i = start + 2; i < lines.length; i++) {
    const c = lines[i].trim().split(/\s+/);
    if (c[0] !== "write" && c[0] !== "read") { if (rows.length && !lines[i].trim()) break; continue; }
    it[c[0]] = (it[c[0]] ?? -1) + 1;
    const bw = num(c[col("bw")]);
    const iops = num(c[col("IOPS")]);
    const xfer = num(c[col("xfer")]) * 1024;
    rows.push(mkRow({
      name: `${c[0]} #${it[c[0]]}`,
      bs: xfer,
      threads: tasks,
      read_pct: c[0] === "read" ? 100 : 0,
      seq: !rand,
      iops,
      mbps: bw * BYTES_PER_MIB,
      lat_avg_us: num(c[col("Latency")]) * 1e6,
      // exact count from the printed aggregate file size / transfer size; iops x time is off by the rounding of the table
      ios: agg > 0 && xfer > 0 ? Math.round(agg / xfer) : Math.round(iops * num(c[col("total")])),
    }));
  }
  return mkIor(fileName, version, rows);
}

function parseIorJson(t: string, fileName: string): ImportedRun {
  let j: any;
  try { j = JSON.parse(t); } catch (e) { throw new Error(`${fileName}: IOR JSON does not parse (${(e as Error).message})`, { cause: e }); }
  const version = String(j.Version ?? j.version ?? "unknown");
  const rows: ImportedRow[] = [];
  const walk = (o: any, params: any) => {
    if (Array.isArray(o)) { o.forEach((x) => walk(x, params)); return; }
    if (!o || typeof o !== "object") return;
    if (typeof o.access === "string" && (o.bwMiB != null || o.bw != null)) {
      const iops = num(o.iops);
      rows.push(mkRow({
        name: `${o.access} #${rows.filter((r) => r.name.startsWith(o.access)).length}`,
        bs: num(o.xferSize) || num(o.xferKiB) * 1024 || num(params?.transferSize),
        threads: num(params?.numTasks ?? params?.tasks) || 1,
        read_pct: o.access === "read" ? 100 : 0,
        seq: !/random/i.test(String(params?.randomOffset ?? "")),
        iops,
        mbps: num(o.bwMiB ?? o.bw) * BYTES_PER_MIB,
        lat_avg_us: num(o.latency) * 1e6,
        ios: Math.round(iops * num(o.totalTime)),
      }));
      return;
    }
    const p = o.Parameters ?? params;
    for (const k of Object.keys(o)) if (k !== "Parameters") walk(o[k], p);
  };
  walk(j.tests ?? j, undefined);
  return mkIor(fileName, version, rows);
}

/** mdtest metadata rates ("SUMMARY rate: (of N iterations)" table). Operations per second, not bytes. */
export function parseMdtest(text: string, fileName: string): ImportedRun {
  const version = /(mdtest-\d+(?:\.\d+)*)/.exec(text)?.[1] ?? "unknown";
  const tasks = num(/(\d+) (?:total )?tasks?\b/.exec(text)?.[1]) || 1;
  const i = text.search(/SUMMARY rate/);
  if (i < 0) throw new Error(`${fileName}: no mdtest "SUMMARY rate" table`);
  const rows: ImportedRow[] = [];
  for (const l of text.slice(i).split(/\r?\n/).slice(1)) {
    // mdtest 3.x prints "Name : max min mean sd"; 4.x pads the name with spaces and has no colon.
    const m = /^\s*([A-Za-z][A-Za-z ]*?)\s*(?::\s+|\s{2,})([\d.]+)\s+([\d.]+)\s+([\d.]+)\s+([\d.]+)\s*$/.exec(l);
    if (m) rows.push(mkRow({ name: m[1].trim(), threads: tasks, iops: num(m[4]), read_pct: /read|stat/i.test(m[1]) ? 100 : 0 }));
  }
  return mkRun("mdtest", version, fileName, rows, [
    "mdtest measures metadata operations (create, stat, read, remove): 'iops' is the Mean ops/s over iterations; there is no byte count, block size, latency or distribution (bs 0, mbps 0, histogram empty).",
  ]);
}
