// elbencho result files (pure): --csvfile and --jsonfile. Both carry one record per phase (WRITE/READ/...); the columns
// are looked up by name (case and punctuation insensitive), so extra or reordered columns do not matter.
import type { ImportedRow, ImportedRun } from "../charts/contracts";
import { BYTES_PER_MIB, histFromRanges, mkRow, mkRun, num } from "./common";
import { parseSize } from "./fio";

type Rec = Record<string, unknown>;
const key = (s: string) => s.toLowerCase().replace(/[^a-z0-9%]+/g, "");

function splitCsv(line: string): string[] {
  const out: string[] = [];
  let cur = "", q = false;
  for (let i = 0; i < line.length; i++) {
    const c = line[i];
    if (q) { if (c === '"' && line[i + 1] === '"') { cur += '"'; i++; } else if (c === '"') q = false; else cur += c; }
    else if (c === '"') q = true;
    else if (c === ",") { out.push(cur); cur = ""; }
    else cur += c;
  }
  out.push(cur);
  return out;
}

function flatten(o: unknown, prefix = "", out: Rec = {}): Rec {
  if (o && typeof o === "object" && !Array.isArray(o)) for (const [k, v] of Object.entries(o as Rec)) flatten(v, prefix ? `${prefix} ${k}` : k, out);
  else out[prefix] = o;
  return out;
}

const US: Record<string, number> = { ns: 1e-3, us: 1, ms: 1e3, s: 1e6 };
const usOf = (v: string, u: string | undefined) => num(v) * (US[(u ?? "us").toLowerCase()] ?? 1);

/** elbencho --jsonfile 3.x: {"phase_type":"READ","config":{...},"first_done":{...},"last_done":{"iops":..,"bytes/s":..,"latency":{"IO":{min_us,avg_us,max_us,percentiles_us,histogram:{buckets:[{range:"20-21us",count}]}}}}}. */
function rowFromPhaseJson(r: any): { row: ImportedRow; ver: string } | undefined {
  const ld = r?.last_done;
  if (!r?.phase_type || !ld) return undefined;
  const c = r.config ?? {};
  const op = String(r.phase_type);
  const bs = parseSize(c.block_size) || num(c.block_size);
  const bytes = num(ld.bytes);
  const row = mkRow({
    name: `${op}`,
    bs,
    qd: num(c.io_depth) || 1,
    threads: num(c.threads) || 1,
    read_pct: /read/i.test(op) ? 100 : /write/i.test(op) ? 0 : 50,
    seq: !/^(1|true|yes)$/i.test(String(c.random_offsets ?? "")),
    iops: num(ld.iops),
    mbps: num(ld["bytes/s"]),
    ios: bs > 0 && bytes > 0 ? Math.round(bytes / bs) : 0,
  });
  const lat = ld.latency?.IO;
  if (lat) {
    row.lat_avg_us = num(lat.avg_us);
    const pc = lat.percentiles_us ?? {};
    if (pc["50"] != null) row.p50_us = num(pc["50"]);
    if (pc["99"] != null) row.p99_us = num(pc["99"]);
    if (pc["99.9"] != null) row.p999_us = num(pc["99.9"]);
    const pcts = Object.keys(pc).map((k) => ({ p: num(k), us: num(pc[k]) })).sort((a, b) => a.p - b.p);
    if (pcts.length) row.percentiles = pcts;
    const ranges: [number, number, number][] = [];
    for (const b of lat.histogram?.buckets ?? []) {
      const m = /^([\d.]+)\s*(ns|us|ms|s)?\s*-\s*([\d.]+)\s*(ns|us|ms|s)$/i.exec(String(b.range));
      if (m) ranges.push([usOf(m[1], m[2] ?? m[4]), usOf(m[3], m[4]), num(b.count)]);
    }
    if (ranges.length) {
      row.hist = histFromRanges(ranges);
      row.buckets = ranges.map(([lo, hi, count]) => ({ lo_us: lo, hi_us: hi, count }));
    }
  }
  return { row, ver: String(c.version ?? "unknown") };
}

/** elbencho's console / --resfile text: one block per phase ("READ  Elapsed time : ..." with IOPS, Throughput, IO latency, IO lat %, IO lat hist). */
function parseElbenchoText(t: string, fileName: string): ImportedRun {
  const rows: ImportedRow[] = [];
  const blocks = t.split(/^-{3,}\s*$/m);
  for (const b of blocks) {
    const op = /^(\w+)\s+Elapsed time\s*:/m.exec(b)?.[1];
    if (!op) continue;
    const cmd = /COMMAND LINE:\s*(.*)$/m.exec(b)?.[1] ?? "";
    const arg = (re: RegExp) => re.exec(cmd.replace(/"/g, ""))?.[1];
    const last = (label: string) => {
      const m = new RegExp(`^\\s*${label}\\s*:\\s*([\\d.]+)\\s+([\\d.]+)`, "m").exec(b);
      return m ? num(m[2]) : 0;
    };
    const bs = parseSize(arg(/(?:^|\s)(?:-b|--block)\s+(\S+)/) ?? "") || 0;
    const row = mkRow({
      name: op,
      bs,
      qd: num(arg(/--iodepth\s+(\d+)/)) || 1,
      threads: num(arg(/(?:^|\s)(?:-t|--threads)\s+(\d+)/)) || 1,
      read_pct: /read/i.test(op) ? 100 : /write/i.test(op) ? 0 : 50,
      seq: !/--rand\b/.test(cmd),
      iops: last("IOPS"),
      mbps: last("Throughput MiB/s") * BYTES_PER_MIB,
      ios: bs ? Math.round((last("Total MiB") * 1048576) / bs) : 0,
    });
    const al = /IO latency\s*:\s*\[\s*min=([\d.]+)(\w+)\s+avg=([\d.]+)(\w+)\s+max=([\d.]+)(\w+)/.exec(b);
    if (al) row.lat_avg_us = usOf(al[3], al[4]);
    const pc = /IO lat % us\s*:\s*\[([^\]]*)\]/.exec(b)?.[1];
    if (pc) {
      const pcts: { p: number; us: number }[] = [];
      for (const m of pc.matchAll(/([\d.]+)%<=([\d.]+)/g)) {
        pcts.push({ p: num(m[1]), us: num(m[2]) });
        if (m[1] === "50") row.p50_us = num(m[2]);
        else if (m[1] === "99") row.p99_us = num(m[2]);
        else if (m[1] === "99.9") row.p999_us = num(m[2]);
      }
      if (pcts.length) row.percentiles = pcts;
    }
    const hs = /IO lat hist\s*:\s*\[([^\]]*)\]/.exec(b)?.[1];
    if (hs) {
      // "21: 1, 22: 1, ..." : bucket label (us, upper edge) and count; the width of a bucket is not printed, so use the label as the value.
      const vals: [number, number, number][] = [...hs.matchAll(/([\d.]+):\s*(\d+)/g)].map((m) => [num(m[1]) - 0.5, num(m[1]) + 0.5, num(m[2])]);
      if (vals.length) {
        row.hist = histFromRanges(vals);
        row.ios = vals.reduce((s, v) => s + v[2], 0); // the histogram counts every I/O: exact, unlike the rounded Total MiB
      }
    }
    rows.push(row);
  }
  return mkRun("elbencho", "unknown (console text has no version)", fileName, rows, [
    "Taken from the [LAST DONE] column (all workers finished). elbencho Throughput MiB/s is binary: converted to MB/s (x 1.048576); it is printed as a whole number, so MB/s is approximate. Read share is derived from the phase name; block size, queue depth and threads from the COMMAND LINE line.",
    "Latency histogram from --lathisto: the printed label is the bucket value in us (bucket width is not printed), so each count goes to the bucket of that value. Percentiles are every printed --latpercent value. The text form prints no bucket ranges, so the buckets field stays empty (the JSON form has them). I/O count = sum of the histogram counts (Total MiB / block size when there is no histogram).",
  ]);
}

export function parseElbencho(text: string, fileName: string): ImportedRun {
  const t = text.replace(/^\ufeff/, "").trim();
  if (/^OPERATION\s+RESULT TYPE/m.test(t) || /^ISO DATE:/m.test(t)) return parseElbenchoText(t, fileName);
  let recs: Rec[] = [];
  if (t.startsWith("{") || t.startsWith("[")) {
    let j: unknown;
    try { j = JSON.parse(t); } catch {
      j = t.split(/\r?\n/).filter((l) => l.trim().startsWith("{")).map((l) => JSON.parse(l.trim().replace(/,$/, "")));
    }
    const list = Array.isArray(j) ? j : [j];
    const phase = list.map(rowFromPhaseJson).filter((x): x is { row: ImportedRow; ver: string } => !!x);
    if (phase.length) {
      return mkRun("elbencho", phase[0].ver, fileName, phase.map((p) => p.row), [
        "Taken from last_done (all workers finished): IOPS and bytes/s as printed (exact, not the rounded MiB/s). I/O count = bytes / block size. Read share is derived from the phase name.",
        "Latency: avg and every --latpercent value (percentiles field); the --lathisto buckets (range in us) give the histogram and the buckets field, each count going to the bucket of its range midpoint in the histogram.",
      ]);
    }
    recs = list.map((r) => flatten(r));
  } else {
    const lines = t.split(/\r?\n/).filter((l) => l.trim());
    const head = splitCsv(lines[0]);
    for (const l of lines.slice(1)) {
      const c = splitCsv(l);
      recs.push(Object.fromEntries(head.map((h, i) => [h, c[i] ?? ""])));
    }
  }
  const rows: ImportedRow[] = [];
  let ver = "unknown";
  let lat = false;
  for (const r of recs) {
    const m = new Map(Object.entries(r).map(([k, v]) => [key(k), v]));
    const get = (...names: string[]) => { for (const n of names) if (m.has(key(n))) return m.get(key(n)); return undefined; };
    const op = String(get("operation", "phase", "phase name") ?? "");
    const iops = num(get("IOPS [last]", "IOPS last", "IOPS"));
    const mib = num(get("MiB/s [last]", "MiB/s last", "MiB/s", "MiBps"));
    if (!op || (!iops && !mib)) continue;
    ver = String(get("version", "elbencho version") ?? ver);
    const bsRaw = get("block size", "blocksize", "bs");
    const row = mkRow({
      name: `${get("label") ? get("label") + " " : ""}${op}`,
      bs: typeof bsRaw === "number" ? bsRaw : parseSize(bsRaw) || 0,
      qd: num(get("IO depth", "iodepth")) || 1,
      threads: num(get("threads")) || 1,
      read_pct: /read/i.test(op) ? 100 : /write/i.test(op) ? 0 : 50,
      seq: !/^(1|true|yes)$/i.test(String(get("random") ?? "")),
      iops,
      mbps: mib * BYTES_PER_MIB,
      ios: num(get("entries [last]", "IOs")) || 0,
    });
    // block-device runs have no entries column: derive the I/O count from the MiB total
    if (!row.ios && row.bs > 0) row.ios = Math.round((num(get("MiB [last]", "MiB last")) * 1048576) / row.bs);
    const avg = get("IO lat us [avg]", "IO lat us avg", "IO latency us avg", "IO lat avg us");
    if (avg != null) { row.lat_avg_us = num(avg); lat = true; }
    const p = (n: string) => { const v = get(`IO lat us [${n}%]`, `IO lat us [${n}]`, `IO lat ${n}% us`, `IO latency us ${n}%`); return v == null || v === "" ? undefined : num(v); };
    row.p50_us = p("50");
    row.p99_us = p("99");
    row.p999_us = p("99.9");
    for (const k of ["p50_us", "p99_us", "p999_us"] as const) if (row[k] === undefined) delete row[k];
    // Every --latpercent column ("IO lat us [N%]") the file has, not only 50/99/99.9.
    const pcts: { p: number; us: number }[] = [];
    for (const [k, v] of Object.entries(r)) {
      const m = /IO lat us \[([\d.]+)%\]$/i.exec(k);
      if (m && v !== "" && Number.isFinite(num(v))) pcts.push({ p: num(m[1]), us: num(v) });
    }
    if (pcts.length) row.percentiles = pcts.sort((a, b) => a.p - b.p);
    rows.push(row);
  }
  return mkRun("elbencho", ver, fileName, rows, [
    "Taken from the [last] columns (all workers finished). elbencho MiB/s is binary: converted to MB/s (x 1.048576). Read share is derived from the phase name.",
    lat ? "Latency columns are min/avg/max and any --latpercent columns; the result files hold no distribution, so the histogram is empty." : "No latency columns in this file (run without --lat): no latency fields, histogram empty.",
    "elbencho --lathisto histograms are not part of the CSV; the JSON histogram layout is not mapped.",
    "Every --latpercent column of the CSV is kept as percentiles.",
  ]);
}
