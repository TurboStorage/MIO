// fio JSON / JSON+ importer (pure: no DOM). `fio --output-format=json` and `json+` (the latter adds clat_ns.bins).
// One row per job and per direction that did I/O. Maps clat_ns.bins (ns -> count) onto MapIO's 8-per-octave grid.
import { bucketOf, percentileFromHist, type ImportedRow, type ImportedRun } from "../charts/contracts";

type Obj = Record<string, any>;

/** "4k" / "4096" / "128KiB" / "1m" / "4k/16k" (first value) -> bytes. 0 when it cannot be read. */
export function parseSize(v: unknown): number {
  const s = String(v ?? "").split(/[,/]/)[0].trim().toLowerCase();
  const m = /^([0-9]*\.?[0-9]+)\s*([kmgt]?)(i?b)?$/.exec(s);
  if (!m) return 0;
  const mult: Record<string, number> = { "": 1, k: 1024, m: 1024 ** 2, g: 1024 ** 3, t: 1024 ** 4 };
  return Math.round(parseFloat(m[1]) * mult[m[2]]);
}

function pct(p: Obj | undefined, want: number): number | undefined {
  if (!p) return undefined;
  for (const k of Object.keys(p)) if (Math.abs(parseFloat(k) - want) < 1e-6) return Number(p[k]);
  return undefined;
}

export function parseFio(text: string, fileName: string): ImportedRun {
  const at = text.indexOf("{");
  if (at < 0) throw new Error(`${fileName}: not fio JSON (no "{" found)`);
  let j: Obj;
  try {
    j = JSON.parse(text.slice(at));
  } catch (e) {
    throw new Error(`${fileName}: fio JSON does not parse (${(e as Error).message})`, { cause: e });
  }
  if (!j || !Array.isArray(j.jobs)) throw new Error(`${fileName}: fio JSON has no "jobs" array`);
  const version = String(j["fio version"] ?? "unknown");
  const notes: string[] = [];
  const rows: ImportedRow[] = [];
  const seen = new Map<string, { row: ImportedRow; gid: number }>();
  let merged = false;
  let binned = false;
  let usedLat = false;
  let noHist = false;
  let engine = "";
  const jobErrors: string[] = [];
  const glob: Obj = j["global options"] ?? {};

  for (const job of j.jobs as Obj[]) {
    const rawError = job.error;
    if (rawError != null && String(rawError).trim() !== "" && Number(rawError) !== 0) {
      const errorText = String(job.error_msg ?? rawError).trim();
      jobErrors.push(`${String(job.jobname ?? "job")}: ${errorText}`);
    }
    const opt: Obj = { ...glob, ...(job["job options"] ?? {}) };
    engine = engine || String(opt.ioengine ?? "");
    const rw = String(opt.rw ?? opt.readwrite ?? "read").toLowerCase();
    const seq = !rw.startsWith("rand") && !rw.startsWith("trim");
    const mixed = rw === "rw" || rw === "readwrite" || rw === "randrw";
    const mix = opt.rwmixread != null ? Number(opt.rwmixread) : opt.rwmixwrite != null ? 100 - Number(opt.rwmixwrite) : 50;
    const jobReadPct = mixed ? mix : rw.endsWith("write") ? 0 : 100;
    const bs = parseSize(opt.bs ?? opt.blocksize) || 4096;
    const qd = Math.max(1, Number(opt.iodepth ?? 1) || 1);
    const threads = Math.max(1, Number(opt.numjobs ?? 1) || 1);
    const dirs = (["read", "write"] as const).filter((d) => job[d] && (Number(job[d].total_ios) > 0 || Number(job[d].iops) > 0));
    for (const d of dirs) {
      const x: Obj = job[d];
      let lat: Obj | undefined = x.clat_ns && Number(x.clat_ns.N) > 0 ? x.clat_ns : undefined;
      if (!lat && x.lat_ns && Number(x.lat_ns.N) > 0) {
        lat = x.lat_ns;
        usedLat = true;
      }
      const bins: Obj | undefined = x.clat_ns?.bins;
      const hist: number[] = [];
      if (bins && Object.keys(bins).length) {
        binned = true;
        for (let i = 0; i < 192; i++) hist.push(0);
        for (const k of Object.keys(bins)) hist[bucketOf(Number(k) / 1000)] += Number(bins[k]);
      } else noHist = true;
      const bwBytes = x.bw_bytes != null ? Number(x.bw_bytes) : Number(x.bw ?? 0) * 1024;
      const row: ImportedRow = {
        name: dirs.length > 1 ? `${job.jobname ?? "job"} ${d}` : String(job.jobname ?? "job"),
        bs,
        qd,
        threads,
        read_pct: jobReadPct,
        seq,
        iops: Number(x.iops ?? 0),
        mbps: bwBytes,
        hist,
        ios: Number(x.total_ios ?? lat?.N ?? 0),
      };
      if (lat) {
        row.lat_avg_us = Number(lat.mean) / 1000;
        const p = (w: number) => {
          const v = pct(lat!.percentile, w);
          return v == null ? undefined : v / 1000;
        };
        const p50 = p(50), p99 = p(99), p999 = p(99.9);
        if (p50 != null) row.p50_us = p50;
        if (p99 != null) row.p99_us = p99;
        if (p999 != null) row.p999_us = p999;
        if (lat.percentile) {
          row.percentiles = Object.keys(lat.percentile)
            .map((k) => ({ p: parseFloat(k), us: Number(lat!.percentile[k]) / 1000 }))
            .filter((x) => Number.isFinite(x.p) && Number.isFinite(x.us))
            .sort((a, b) => a.p - b.p);
        }
      }
      // Mixed job: each direction is its own row; its list is also kept under percentiles_r / percentiles_w.
      if (dirs.length > 1 && row.percentiles) {
        if (d === "read") row.percentiles_r = row.percentiles;
        else row.percentiles_w = row.percentiles;
      }
      const key = `${job.jobname ?? "job"}|${d}`;
      const prev = seen.get(key);
      if (prev && Number(job.groupid ?? 0) === prev.gid) {
        merged = true;
        const a = prev.row;
        const n0 = a.ios, n1 = row.ios;
        a.lat_avg_us = a.lat_avg_us != null && row.lat_avg_us != null && n0 + n1 > 0 ? (a.lat_avg_us * n0 + row.lat_avg_us * n1) / (n0 + n1) : a.lat_avg_us;
        a.iops += row.iops; a.mbps += row.mbps; a.ios += row.ios;
        if (a.hist.length && row.hist.length) a.hist = a.hist.map((c, i) => c + row.hist[i]);
        delete a.p50_us; delete a.p99_us; delete a.p999_us;
        if (a.hist.length) { a.p50_us = percentileFromHist(a.hist, 50) ?? undefined; a.p99_us = percentileFromHist(a.hist, 99) ?? undefined; a.p999_us = percentileFromHist(a.hist, 99.9) ?? undefined; }
        // The full list follows the same rule: re-read from the merged histogram at each printed p, or left out.
        for (const key of ["percentiles", "percentiles_r", "percentiles_w"] as const) {
          delete a[key];
          const list = row[key];
          if (a.hist.length && list) a[key] = list.map((x) => ({ p: x.p, us: percentileFromHist(a.hist, x.p) ?? NaN })).filter((x) => Number.isFinite(x.us));
        }
      } else {
        seen.set(key, { row, gid: Number(job.groupid ?? 0) });
        rows.push(row);
      }
    }
  }
  if (!rows.length && !jobErrors.length) throw new Error(`${fileName}: fio JSON has no job with I/O`);
  if (jobErrors.length) notes.push(`fio reported a nonzero job error; retained measurements are partial or degraded and must not be ranked: ${jobErrors.join("; ")}`);
  notes.push("Latency is fio's completion latency (clat_ns), the same quantity as MapIO's clat; submission latency (slat) is not included.");
  if (merged) notes.push("fio wrote one entry per clone (numjobs without group_reporting): the clones of a job were summed into one row (IOPS, MB/s, I/O counts, bins). Percentiles of a merged row come from the merged histogram (bucket upper edge) or are left out when there are no bins.");
  if (usedLat) notes.push("Some rows had no clat_ns data; their latency fields come from lat_ns (submission + completion) and are slightly higher than clat.");
  if (binned) notes.push("fio JSON+ clat_ns.bins (64 bins per octave) were merged into MapIO's 8-per-octave grid by the bin's lower edge; total I/O count is preserved.");
  if (noHist) notes.push("No clat_ns.bins in some rows (plain JSON, not JSON+): the histogram is empty and only fio's own percentiles are kept.");
  if (/^xnvme/i.test(engine)) notes.push("fio ioengine=xnvme (xnvme_fio): this is fio output, read as fio; the xNVMe backend is not visible in the numbers.");
  if (/io_uring_cmd/.test(engine)) notes.push("fio ioengine=io_uring_cmd (NVMe passthrough).");
  notes.push("Bandwidth: fio bw_bytes (or bw in KiB/s x 1024) divided by 1e6 = MB/s.");
  const ts = Number(j.timestamp_ms ?? (j.timestamp ? j.timestamp * 1000 : NaN));
  return {
    tool: "fio",
    speed_unit: "bytes_per_second",
    version,
    source_file: fileName,
    label: `fio ${version} - ${fileName}`,
    ...(Number.isFinite(ts) ? { when_ms: ts } : {}),
    rows,
    notes,
    ...(jobErrors.length ? { evidence: { schema_version: 1, validity: ["fio_job_error"] } } : {}),
  };
}
