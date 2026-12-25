import type { ChartRows } from "../components/ChartExport";
import type { DpResult } from "../driveProfile";
import type { BenchResult, BenchRun, PtsReport } from "../types";

export type { ChartRows };

/** Normalizes cell values so missing or non-finite numbers export as blank, never "0" or "NaN". */
export function csvCell(v: unknown): string | number {
  if (v === null || v === undefined) return "";
  if (typeof v === "number") return Number.isFinite(v) ? v : "";
  if (typeof v === "boolean") return v ? "true" : "false";
  return String(v);
}

export interface NamedLineSeries {
  label: string;
  values: readonly (number | null | undefined)[];
}

export function lineSeriesRows(opts: {
  stepS?: number;
  unitLabel?: string;
  filterLabel?: string;
  series: readonly NamedLineSeries[];
}): ChartRows {
  const stepS = opts.stepS && opts.stepS > 0 ? opts.stepS : 1;
  const maxLen = Math.max(0, ...opts.series.map((s) => s.values.length));
  const headers: string[] = ["Sample index", "Elapsed (s)"];
  if (opts.filterLabel) headers.push("Filter / Scope");
  for (const s of opts.series) {
    headers.push(opts.unitLabel ? `${s.label} (${opts.unitLabel})` : s.label);
  }
  const rows: unknown[][] = [];
  for (let i = 0; i < maxLen; i++) {
    const row: unknown[] = [i, Number((i * stepS).toFixed(3))];
    if (opts.filterLabel) row.push(opts.filterLabel);
    for (const s of opts.series) {
      row.push(csvCell(s.values[i]));
    }
    rows.push(row);
  }
  return { headers, rows };
}

export interface DiskHistLike {
  r_bps: number;
  w_bps: number;
  r_iops: number;
  w_iops: number;
  r_p50: number;
  w_p50: number;
  r_p99: number;
  w_p99: number;
  r_avg: number;
  w_avg: number;
  qd_avg: number;
  qd_peak: number;
  busy: number;
  seq_pct: number;
}

export function diskHistoryRows(
  hist: readonly DiskHistLike[],
  scopeLabel: string,
  kind: "throughput" | "iops" | "latency" | "qd" | "busy" | "qd_vs_latency",
): ChartRows {
  const n = hist.length;
  switch (kind) {
    case "throughput":
      return {
        headers: ["Relative time (s)", "Scope", "Read (B/s)", "Write (B/s)"],
        rows: hist.map((x, i) => [-(n - 1 - i), scopeLabel, csvCell(x.r_bps), csvCell(x.w_bps)]),
      };
    case "iops":
      return {
        headers: ["Relative time (s)", "Scope", "Read (IOPS)", "Write (IOPS)"],
        rows: hist.map((x, i) => [-(n - 1 - i), scopeLabel, csvCell(x.r_iops), csvCell(x.w_iops)]),
      };
    case "latency":
      return {
        headers: [
          "Relative time (s)",
          "Scope",
          "Read p50 (µs)",
          "Write p50 (µs)",
          "Read p99 (µs)",
          "Write p99 (µs)",
        ],
        rows: hist.map((x, i) => [
          -(n - 1 - i),
          scopeLabel,
          csvCell(x.r_p50),
          csvCell(x.w_p50),
          csvCell(x.r_p99),
          csvCell(x.w_p99),
        ]),
      };
    case "qd":
      return {
        headers: ["Relative time (s)", "Scope", "Avg queue depth", "Peak queue depth"],
        rows: hist.map((x, i) => [-(n - 1 - i), scopeLabel, csvCell(x.qd_avg), csvCell(x.qd_peak)]),
      };
    case "busy":
      return {
        headers: ["Relative time (s)", "Scope", "Busy (%)", "Sequential (%)"],
        rows: hist.map((x, i) => [-(n - 1 - i), scopeLabel, csvCell(x.busy), csvCell(x.seq_pct)]),
      };
    case "qd_vs_latency":
      return {
        headers: ["Relative time (s)", "Scope", "Direction", "Queue depth", "Avg latency (µs)"],
        rows: hist.flatMap((x, i) => {
          const out: unknown[][] = [];
          const age = -(n - 1 - i);
          if (x.r_iops > 0 && x.r_avg > 0) out.push([age, scopeLabel, "read", csvCell(x.qd_avg), csvCell(x.r_avg)]);
          if (x.w_iops > 0 && x.w_avg > 0) out.push([age, scopeLabel, "write", csvCell(x.qd_avg), csvCell(x.w_avg)]);
          return out;
        }),
      };
  }
}

export function livePressureRows(
  points: readonly { read: number; write: number; pressure?: number | null }[],
  scopeLabel: string,
  pressureHeader = "Queue depth",
): ChartRows {
  return {
    headers: ["Sample index", "Scope", "Read (B/s)", "Write (B/s)", pressureHeader],
    rows: points.map((p, i) => [i, scopeLabel, csvCell(p.read), csvCell(p.write), csvCell(p.pressure)]),
  };
}

export function scatterDotRows(
  xHeader: string,
  yHeader: string,
  dots: readonly { x: number; y: number; label?: string }[],
  context?: string,
): ChartRows {
  return {
    headers: context ? ["Context", "Series / Label", xHeader, yHeader] : ["Series / Label", xHeader, yHeader],
    rows: dots.map((d) =>
      context
        ? [context, d.label ?? "", csvCell(d.x), csvCell(d.y)]
        : [d.label ?? "", csvCell(d.x), csvCell(d.y)],
    ),
  };
}

export function barBinRows(
  bars: readonly { label: string; a: number; b?: number }[],
  aHeader: string,
  bHeader?: string,
): ChartRows {
  const headers = bHeader ? ["Latency bucket", aHeader, bHeader] : ["Latency bucket", aHeader];
  return {
    headers,
    rows: bars.map((bar) => (bHeader ? [bar.label, csvCell(bar.a), csvCell(bar.b)] : [bar.label, csvCell(bar.a)])),
  };
}

export function treemapMemoryRows(
  items: readonly { key?: string; label: string; bytes: number; sub?: string }[],
  contextLabel: string,
): ChartRows {
  return {
    headers: ["View", "Process / Group", "Memory (B)", "Details"],
    rows: items.map((it) => [contextLabel, it.label || it.key || "", csvCell(it.bytes), it.sub ?? ""]),
  };
}

export function benchResultsSummaryRows(
  results: readonly BenchResult[],
  meta: { runLabel: string; when?: number; drive?: string; filter?: string; view?: string },
): ChartRows {
  return {
    headers: [
      "Run label",
      "Timestamp (UTC ms)",
      "Timestamp (UTC ISO)",
      "Drive",
      "View",
      "Filter",
      "Test",
      "Engine",
      "Engine version",
      "Workload",
      "Block size (B)",
      "QD",
      "Threads",
      "Passes",
      "Headline policy",
      "Throughput (B/s)",
      "Median (B/s)",
      "Min (B/s)",
      "Max (B/s)",
      "Pass throughput (B/s)",
      "Pass CV",
      "IOPS",
      "Avg latency (µs)",
      "p50 (µs)",
      "p99 (µs)",
      "p99.9 (µs)",
      "Max latency (µs)",
      "Latency source",
      "Flags",
    ],
    rows: results.map((r) => [
      meta.runLabel,
      csvCell(meta.when),
      meta.when != null && Number.isFinite(meta.when) && meta.when > 0 ? new Date(meta.when).toISOString() : "",
      meta.drive ?? "",
      meta.view ?? "",
      meta.filter ?? "",
      r.name,
      r.engine ?? "native",
      [...new Set((r.external_passes ?? []).map((p) => p.version).filter((v): v is string => !!v))].join(" | "),
      `${r.seq ? "seq" : "rnd"} ${r.read_pct}%R/${100 - r.read_pct}%W`,
      csvCell(r.bs),
      csvCell(r.qd),
      csvCell(r.threads),
      csvCell(r.passes),
      r.headline_policy ?? "peak",
      csvCell(r.mbps),
      csvCell(r.median_mbps),
      csvCell(r.min_mbps),
      csvCell(r.max_mbps),
      (r.pass_mbps ?? []).map(csvCell).join(" | "),
      csvCell(r.pass_cv),
      csvCell(r.iops),
      csvCell(r.lat_avg_us),
      csvCell(r.p50_us > 0 ? r.p50_us : null),
      csvCell(r.p99_us > 0 ? r.p99_us : null),
      csvCell(r.p999_us > 0 ? r.p999_us : null),
      csvCell(r.max_us > 0 ? r.max_us : null),
      r.latency_source ?? "",
      (r.flags ?? []).join(" | "),
    ]),
  };
}

export function ptsReportRows(rep: PtsReport): ChartRows {
  const rows: unknown[][] = [];
  for (const t of rep.tracked) {
    t.rounds.forEach((value, idx) => {
      rows.push([
        "tracked",
        rep.test,
        rep.metric,
        t.name,
        idx + 1,
        csvCell(value),
        t.window?.steady ? "steady" : "not_steady",
      ]);
    });
  }
  rep.wsat_minutes.forEach((iops, idx) => {
    rows.push(["wsat", rep.test, "iops", "WSAT", idx + 1, csvCell(iops), rep.wsat_stop ?? ""]);
  });
  return {
    headers: ["Section", "PTS Test", "Metric", "Series", "Round / Minute", "Value", "Note"],
    rows,
  };
}

export function dpExtrasRows(r: DpResult): ChartRows {
  return {
    headers: ["Sample time (s)", "Fill", "Bytes written (B)", "Throughput (MB/s)", "IOPS", "Avg latency (µs)", "Temp (°C)", "Power (W)", "Error"],
    rows: r.samples.map((s) => [
      csvCell(s.t_s),
      csvCell(s.fill),
      csvCell(s.bytes_cum),
      csvCell(s.mbps),
      csvCell(s.iops),
      csvCell(s.avg_lat_us),
      csvCell(s.temp_c),
      csvCell(s.watts),
      s.io_error ?? "",
    ]),
  };
}

export function liveRunMetricRows(
  bps: readonly number[],
  iops: readonly number[],
  stepS = 0.1,
  context?: string,
): ChartRows {
  const n = Math.max(bps.length, iops.length);
  return {
    headers: ["Tick", "Elapsed (s)", "Phase / Context", "Throughput (B/s)", "IOPS"],
    rows: Array.from({ length: n }, (_, i) => [
      i,
      Number((i * stepS).toFixed(2)),
      context ?? "",
      csvCell(bps[i]),
      csvCell(iops[i]),
    ]),
  };
}

export function runProvenanceSuffix(run: Pick<BenchRun, "id" | "label" | "when" | "drive"> | null | undefined): string {
  if (!run) return "";
  return `${run.label} (#${run.id}, ${run.drive})`;
}
