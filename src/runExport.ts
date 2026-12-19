import type { BenchRun } from "./types";

/** The whole saved run as JSON, exactly as stored (every field, histogram and series): nothing is dropped or rounded. */
export function runToJson(run: BenchRun): string {
  return JSON.stringify(run, null, 2);
}

export const PASS_CSV_HEADERS = ["test", "pass", "warmup", "start_ms", "end_ms", "secs", "throughput_MBps", "iops", "bytes_read", "bytes_written", "traffic_read", "traffic_written", "ops_read", "ops_written", "lat_avg_us", "p50_us", "p99_us", "p9999_us", "p99999_us", "max_us", "slowest_second_pct", "flags", "series_ms", "series_points"];

/** One row per pass of every test (the discarded warm-up included, marked), with the pass's whole series point count. */
export function passRows(run: BenchRun): unknown[][] {
  const out: unknown[][] = [];
  for (const r of run.results) {
    (r.pass_detail ?? []).forEach((p, i) => {
      out.push([r.name, i, p.warmup ? "yes" : "no", p.start_ms, p.end_ms, p.secs.toFixed(3), (p.mbps / 1e6).toFixed(3), p.iops.toFixed(1), p.bytes_r, p.bytes_w, p.traffic_r, p.traffic_w, p.ops_r, p.ops_w, p.lat_avg_us.toFixed(1), p.p50_us.toFixed(1), p.p99_us.toFixed(1), p.p9999_us.toFixed(1), p.p99999_us.toFixed(1), p.max_us.toFixed(1), p.slowest_pct ?? "", (p.flags ?? []).join(" | "), p.series_ms, p.series.length]);
    });
  }
  return out;
}

/** A run that was refused, or that moved no data and measured nothing: kept on disk, hidden from the list by default. */
export function isEmptyRun(run: Pick<BenchRun, "status" | "total_bytes_r" | "total_bytes_w" | "results">): boolean {
  if ((run.status ?? "").startsWith("refused")) return true;
  return (run.total_bytes_r ?? 0) + (run.total_bytes_w ?? 0) === 0 && (run.results?.length ?? 0) === 0;
}
