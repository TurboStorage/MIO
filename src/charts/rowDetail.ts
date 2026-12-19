// Pure builders (no DOM) for the row detail views (DATA-CAPTURE-AUDIT.md, every "[N] not displayed and not planned"
// field of TestResult, WorkerInfo, PassDetail, phases / thermal and the verify, sweep, trim, trim_mix, size_mix, replay,
// failed_requests and error_log records). Rule: a field the result does not carry is shown as NR ("not recorded"),
// never as 0. The histogram grid comes from ./contracts.
import type { BenchResult, BenchRun, Changepoint, LatDetail, PassDetail, ThermalSnapshot, WorkerInfo } from "../types";
import { bucketHighUs, histTotal } from "./contracts";
import { tailValid } from "../benchValidity";

export const NR = "not recorded";

const finite = (v: unknown): v is number => typeof v === "number" && Number.isFinite(v);
const has = (v: unknown) => v !== undefined && v !== null && v !== "";
const n0 = (v: number) => Math.round(v).toLocaleString("en-US");
export const fmtUs = (v: number) => (v >= 1e6 ? `${+(v / 1e6).toPrecision(3)} s` : v >= 1e3 ? `${+(v / 1e3).toPrecision(3)} ms` : `${+v.toPrecision(3)} µs`);
const fmtMBps = (bps: number) => `${(bps / 1e6).toFixed(1)} MB/s`;
export const fmtBytes = (b: number) => (b >= 1e12 ? `${+(b / 1e12).toPrecision(4)} TB` : b >= 1e9 ? `${+(b / 1e9).toPrecision(4)} GB` : b >= 1e6 ? `${+(b / 1e6).toPrecision(4)} MB` : b >= 1e3 ? `${+(b / 1e3).toPrecision(4)} kB` : `${b} B`);
const fmtWhen = (ms: number) => new Date(ms).toISOString().replace("T", " ").replace(/\.\d+Z$/, "Z");
const bsLabel = (b: number) => (b >= 1048576 && b % 1048576 === 0 ? `${b / 1048576} MiB` : b >= 1024 && b % 1024 === 0 ? `${b / 1024} KiB` : `${b} B`);
const yesNo = (b: boolean) => (b ? "yes" : "no");

/** One labelled value; `missing` = the result does not carry it (the value is then NR). */
export interface Field {
  label: string;
  value: string;
  missing: boolean;
  /** Read with care (a warning colour). */
  warn?: boolean;
}
/** A field from a value that may be absent: absent / null / non-finite numbers give NR. */
export function field<T>(label: string, v: T | null | undefined, fmt: (x: T) => string = (x) => String(x), note?: string): Field {
  if (!has(v) || (typeof v === "number" && !Number.isFinite(v))) return { label, value: note ? `${NR} (${note})` : NR, missing: true };
  return { label, value: fmt(v as T), missing: false };
}
function percentileField(label: string, value: number | null | undefined, ops: number | null | undefined, q: number, note: string): Field {
  if (!finite(value)) return field(label, value, fmtUs, note);
  if (!finite(ops)) return { label, value: "n/a (I/O count unavailable)", missing: false, warn: true };
  if (!tailValid(ops, q)) return { label, value: "n/a (too few I/Os)", missing: false, warn: true };
  return field(label, value, fmtUs, note);
}
const rowName = (r: BenchResult, i: number) => r.name || `test ${i + 1}`;
const F1 = "format 1 result";
/** A setting the result leaves out is at its default: shown as that default, not as missing. */
export function dflt<T>(label: string, v: T | null | undefined, fmt: (x: T) => string, off: string): Field {
  const f = field(label, v, fmt);
  return f.missing ? { label, value: off, missing: false } : f;
}

/* Ladders: a latency ladder comes from a LatDetail (format 2) or from the flat percentile fields every format carries. */
export type Pure = "read" | "write" | null;
/** A pure read or write row: all its I/Os are on one side, so its combined latency is that side's latency. */
export const pureOf = (r: BenchResult): Pure => (r.read_pct === 100 ? "read" : r.read_pct === 0 ? "write" : null);
/** Flat percentile fields in µs (a result row or a pass_detail entry); ops = completions. */
export interface FlatLat {
  ops?: number | null;
  avg_us?: number | null;
  p50_us?: number | null;
  p95_us?: number | null;
  p99_us?: number | null;
  p999_us?: number | null;
  p9999_us?: number | null;
  p99999_us?: number | null;
  p999999_us?: number | null;
  max_us?: number | null;
}
const opsOf = (r?: number | null, w?: number | null) => (finite(r) && finite(w) ? r + w : null);
const anyRung = (f: FlatLat) => [f.avg_us, f.p50_us, f.p95_us, f.p99_us, f.p999_us, f.p9999_us, f.p99999_us, f.p999999_us, f.max_us].some(finite);
/** Ladder from flat fields: a rung they lack reads "not recorded"; stddev and the bucket counts are never in them. */
export function flatLadder(f: FlatLat): Field[] {
  return [
    field("I/Os", f.ops, n0),
    field("avg", f.avg_us, fmtUs),
    field("stddev", null, fmtUs),
    percentileField("p50", f.p50_us, f.ops, 0.5, ""),
    percentileField("p95", f.p95_us, f.ops, 0.95, ""),
    percentileField("p99", f.p99_us, f.ops, 0.99, ""),
    percentileField("p99.9", f.p999_us, f.ops, 0.999, ""),
    percentileField("p99.99", f.p9999_us, f.ops, 0.9999, ""),
    percentileField("p99.999", f.p99999_us, f.ops, 0.99999, ""),
    percentileField("p99.9999", f.p999999_us, f.ops, 0.999999, ""),
    field("max", f.max_us, fmtUs),
    field("8/octave buckets", null, String),
    field("64/octave buckets", null, String),
  ];
}
/** The LatDetail ladder when the result has one, else the flat fields, else every rung not recorded with `note`. */
export function ladderOf(l: LatDetail | null | undefined, flat: FlatLat | null | undefined, note: string): Field[] {
  if (l) return latLadder(l, note);
  if (flat && anyRung(flat)) return flatLadder(flat);
  return latLadder(null, note);
}
/** A read or write ladder: its own split when saved; on a pure row of that side, the combined latency; on the other side, 0 I/Os. */
export function sideLadder(side: "read" | "write", own: LatDetail | null | undefined, pure: Pure, comb: { lat?: LatDetail | null; flat?: FlatLat | null }, note: string): Field[] {
  if (own) return latLadder(own, note);
  if (pure === side) return ladderOf(comb.lat, comb.flat, note);
  if (pure) return LADDER.map((rung, k) => ({ label: rung, value: k === 0 ? `0 (pure ${pure} row)` : "n/a", missing: false }));
  return latLadder(null, note);
}

/* ------------------------------------------------------------------ 1. per worker */

export interface WorkerRow {
  index: number;
  fields: Field[];
  lastIoCompletionS: number | null;
  /** Numbers for the bars; null = not recorded. */
  userMs: number | null;
  kernelMs: number | null;
  cpuPct: number | null;
  qd: number | null;
  qdDevice: number | null;
  qdHostHeld: number | null;
  migrations: number | null;
  ops: number | null;
  /** Format 2: MB/s, bytes and latency of this worker; null = not recorded. */
  mbps: number | null;
  bytesR: number | null;
  bytesW: number | null;
  latAvg: number | null;
  latP99: number | null;
  latMax: number | null;
  latTail: TailCurve | null;
}
export interface WorkerTable {
  name: string;
  /** "row" (the headline pass), or the pass label it came from. */
  source: string;
  workers: WorkerRow[];
  /** worker_brief (saved without a warm-up, or beside workers). */
  brief: Field[][];
}
export const WORKER_COLUMNS = ["last I/O completion (s)", "pinned", "NUMA node", "perf class", "CPUs seen", "migrations", "last CPU", "user ms", "kernel ms", "CPU %", "QD asked", "in flight (MapIO view)", "host-held", "I/Os", "seed", "cycles", "flushes", "bytes read", "bytes written", "MB/s", "latency I/Os", "lat avg", "lat p50", "lat p99", "lat p99.99", "lat max"];

/** The worker columns in three groups for the split tables; together they are WORKER_COLUMNS. */
export const WORKER_GROUPS: { title: string; labels: string[] }[] = [
  { title: "Completion and placement", labels: ["last I/O completion (s)", "pinned", "NUMA node", "perf class", "CPUs seen", "migrations", "last CPU"] },
  { title: "CPU, queue and totals", labels: ["user ms", "kernel ms", "CPU %", "QD asked", "in flight (MapIO view)", "host-held", "I/Os", "seed", "cycles", "flushes"] },
  { title: "I/O and latency", labels: ["bytes read", "bytes written", "MB/s", "latency I/Os", "lat avg", "lat p50", "lat p99", "lat p99.99", "lat max"] },
];

export function workerRow(w: WorkerInfo, index: number): WorkerRow {
  const f: Field[] = [
    field("last I/O completion (s)", w.last_io_completion_s, (v) => v.toFixed(3), F1),
    dflt("pinned", w.pinned, String, "not pinned"),
    field("NUMA node", w.numa_node),
    field("perf class", w.perf_class),
    field("CPUs seen", w.cpus?.length ? w.cpus : null, (c) => `${c.length}: ${c.join(" ")}`),
    field("migrations", w.migrations, n0),
    field("last CPU", w.last_cpu),
    field("user ms", w.user_ms, (v) => v.toFixed(1)),
    field("kernel ms", w.kernel_ms, (v) => v.toFixed(1)),
    field("CPU %", w.cpu_pct, (v) => v.toFixed(1)),
    field("QD asked", w.qd),
    field("in flight (MapIO view)", w.qd_device, (v) => v.toFixed(2)),
    field("host-held", w.qd_host_held, (v) => v.toFixed(3)),
    field("I/Os", w.ops, n0),
    // A u64 seed can pass 2^53: JSON.parse rounds it, so the last digits may differ from the file.
    field("seed", w.seed, (v) => (v > Number.MAX_SAFE_INTEGER ? `${BigInt(Math.round(v)).toString()} (rounded by JSON)` : String(v))),
    dflt("cycles", w.cycles, n0, "off"),
    field("flushes", w.flushes, n0, "saved only when above 0"),
  ];
  // Format 2 saves bytes_r / bytes_w only when above 0, always beside mbps: with mbps present an absent byte count is 0.
  const f2 = finite(w.mbps);
  const bytesR = finite(w.bytes_r) ? w.bytes_r : f2 ? 0 : null;
  const bytesW = finite(w.bytes_w) ? w.bytes_w : f2 ? 0 : null;
  const l = w.lat ?? null;
  f.push(
    field("bytes read", bytesR, fmtBytes, F1),
    field("bytes written", bytesW, fmtBytes, F1),
    field("MB/s", w.mbps, (v) => (v / 1e6).toFixed(1), F1),
    field("latency I/Os", l?.ops, n0, F1),
    field("lat avg", l?.avg_us, fmtUs, F1),
    field("lat p50", l?.p50_us, fmtUs, F1),
    percentileField("lat p99", l?.p99_us, l?.ops, 0.99, F1),
    percentileField("lat p99.99", l?.p9999_us, l?.ops, 0.9999, F1),
    field("lat max", l?.max_us, fmtUs, F1),
  );
  const num = (v: number | undefined | null) => (finite(v) ? v : null);
  return {
    index,
    fields: f,
    lastIoCompletionS: num(w.last_io_completion_s),
    userMs: num(w.user_ms),
    kernelMs: num(w.kernel_ms),
    cpuPct: num(w.cpu_pct),
    qd: num(w.qd),
    qdDevice: num(w.qd_device),
    qdHostHeld: num(w.qd_host_held),
    migrations: num(w.migrations),
    ops: num(w.ops),
    mbps: f2 ? (w.mbps as number) / 1e6 : null,
    bytesR,
    bytesW,
    latAvg: num(l?.avg_us),
    latP99: l && finite(l.p99_us) && tailValid(l.ops ?? 0, 0.99) ? l.p99_us : null,
    latMax: num(l?.max_us),
    latTail: latTail(`w${index + 1}`, l),
  };
}

export function buildWorkers(results: BenchResult[]): WorkerTable[] {
  return results.map((r, i) => ({
    name: rowName(r, i),
    source: "row",
    workers: (r.workers ?? []).map(workerRow),
    brief: (r.worker_brief ?? []).map((b) => [dflt("pinned", b.pinned, String, "not pinned"), field("CPU %", b.cpu_pct, (v) => v.toFixed(1)), field("in flight", b.qd_device, (v) => v.toFixed(1))]),
  }));
}

/* ------------------------------------------------------------------ 2. per pass */

export interface PassRow {
  label: string;
  warmup: boolean;
  fields: Field[];
  mbps: number | null;
  p99: number | null;
  flags: string[];
  changepoints: Changepoint[];
  cacheDrop: Changepoint | null;
  workers: WorkerRow[];
  seriesPoints: number;
  /** Format 2: the pass's whole latency ladder (LADDER labels), its read / write and slat / clat ladders. */
  ladder: Field[];
  read: Field[];
  write: Field[];
  slat: Field[];
  clat: Field[];
  /** Tail (share of I/Os slower than x) of the whole pass; null = not recorded. */
  tail: TailCurve | null;
  /** The pass's own read / write / slat / clat / submit tails. */
  curves: TailCurve[];
  submit: Field;
  /** IOPS per series point from series_ops (x = seconds into the pass). */
  iops: { x: number; y: number }[];
  seriesFile: Field;
}
export interface PassTable {
  name: string;
  passes: PassRow[];
  /** Row-level pass_mbps when pass_detail was not saved (older results). */
  passMbpsOnly: number[];
}
export const PASS_COLUMNS = ["start", "end", "secs", "MB/s", "IOPS", "measured read", "measured written", "traffic read", "traffic written", "reads", "writes", "avg", "p50", "p99", "p99.99", "p99.999", "max", "slowest second", "series points", "point width", "series tail", "last bin", "in flight", "system CPU % (mean)", "IOPS points", "series file"];

const cpDesc = (c: Changepoint) => `${c.at_s.toFixed(1)} s: ${fmtMBps(c.before_bps)} → ${fmtMBps(c.after_bps)} (${fmtBytes(c.bytes_before)} before)${c.early_baseline ? ", early baseline" : ""}`;
export const changepointText = cpDesc;

export function passRow(p: PassDetail, measuredIndex: number | null, pure: Pure = null): PassRow {
  const cpu = (p.sys_cpu_pct ?? []).filter(finite);
  const fields: Field[] = [
    field("start", p.start_ms || null, fmtWhen),
    field("end", p.end_ms || null, fmtWhen),
    field("secs", p.secs, (v) => v.toFixed(2)),
    field("MB/s", p.mbps, (v) => (v / 1e6).toFixed(1)),
    field("IOPS", p.iops, n0),
    field("measured read", p.bytes_r, fmtBytes),
    field("measured written", p.bytes_w, fmtBytes),
    field("traffic read", p.traffic_r, fmtBytes),
    field("traffic written", p.traffic_w, fmtBytes),
    field("reads", p.ops_r, n0),
    field("writes", p.ops_w, n0),
    field("avg", p.lat_avg_us, fmtUs),
    percentileField("p50", p.p50_us, opsOf(p.ops_r, p.ops_w), 0.5, ""),
    percentileField("p99", p.p99_us, opsOf(p.ops_r, p.ops_w), 0.99, ""),
    percentileField("p99.99", p.p9999_us, opsOf(p.ops_r, p.ops_w), 0.9999, ""),
    percentileField("p99.999", p.p99999_us, opsOf(p.ops_r, p.ops_w), 0.99999, ""),
    field("max", p.max_us, fmtUs),
    field("slowest second", p.slowest_pct, (v) => `${v.toFixed(1)}% of mean`),
    field("series points", p.series?.length ? p.series.length : null, String),
    field("point width", p.series_ms || null, (v) => `${v} ms`),
    field("series tail", p.series_tail_bytes, fmtBytes, "none"),
    field("last bin", p.series_last_ms, (v) => `${v} ms`, "none"),
    field("in flight", p.qd_device, (v) => v.toFixed(2)),
    field("system CPU % (mean)", cpu.length ? cpu.reduce((s, x) => s + x, 0) / cpu.length : null, (v) => `${v.toFixed(1)} (${cpu.length} bins)`),
    field("IOPS points", p.series_ops?.length ? p.series_ops.length : null, String, F1),
    field("series file", p.series_file, String, F1),
  ];
  const label = p.warmup ? "warm-up" : `pass ${measuredIndex}`;
  const flat: FlatLat = { ops: opsOf(p.ops_r, p.ops_w), avg_us: p.lat_avg_us, p50_us: p.p50_us, p99_us: p.p99_us, p9999_us: p.p9999_us, p99999_us: p.p99999_us, max_us: p.max_us };
  const rwNote = p.lat ? "not saved" : F1;
  return {
    label,
    ladder: ladderOf(p.lat, flat, F1),
    read: sideLadder("read", p.lat_r, pure, { lat: p.lat, flat }, rwNote),
    write: sideLadder("write", p.lat_w, pure, { lat: p.lat, flat }, rwNote),
    slat: latLadder(p.slat, p.lat ? "sync row" : F1),
    clat: latLadder(p.clat, p.lat ? "sync row" : F1),
    tail: latTail(label, p.lat),
    curves: [
      histTail("read (hist_r)", p.hist_r) ?? latTail("read", p.lat_r),
      histTail("write (hist_w)", p.hist_w) ?? latTail("write", p.lat_w),
      latTail("slat", p.slat),
      latTail("clat", p.clat),
      histTail("submit (submit_hist)", p.submit_hist),
    ].filter((c): c is TailCurve => c != null),
    submit: field("submit histogram", p.submit_hist?.length ? histTotal(p.submit_hist) : null, (v) => `${n0(v)} I/Os`, p.lat ? "not paced" : F1),
    iops: opsToIops(p.series_ops, p.series_ms),
    seriesFile: field("series file", p.series_file, String, F1),
    warmup: p.warmup,
    fields,
    mbps: finite(p.mbps) ? p.mbps / 1e6 : null,
    p99: finite(p.p99_us) && p.p99_us > 0 && tailValid(opsOf(p.ops_r, p.ops_w) ?? 0, 0.99) ? p.p99_us : null,
    flags: p.flags ?? [],
    changepoints: p.changepoints ?? [],
    cacheDrop: p.cache_drop ?? null,
    workers: (p.workers ?? []).map(workerRow),
    seriesPoints: p.series?.length ?? 0,
  };
}

export function buildPasses(results: BenchResult[]): PassTable[] {
  return results.map((r, i) => {
    let k = 0;
    return { name: rowName(r, i), passes: (r.pass_detail ?? []).map((p) => passRow(p, p.warmup ? null : ++k, pureOf(r))), passMbpsOnly: r.pass_detail?.length ? [] : (r.pass_mbps ?? []).map((v) => v / 1e6) };
  });
}

/* ------------------------------------------------------------------ 3. submit latency */

export interface HistCurve {
  label: string;
  /** x = bucket upper edge µs, y = share of that histogram's I/Os in the bucket (empty buckets dropped). */
  points: { x: number; y: number }[];
  total: number;
}
export interface SubmitRow {
  name: string;
  fields: Field[];
  curves: HistCurve[];
  /** True when the row carries a submit-time view at all (paced or think-time rows). */
  recorded: boolean;
}
function histCurve(label: string, hist: readonly number[], edge: (i: number) => number): HistCurve | null {
  const total = histTotal(hist);
  if (!(total > 0)) return null;
  const points = hist.map((c, i) => ({ x: edge(i), y: c / total })).filter((p) => p.y > 0);
  return { label, points, total };
}
/** hist64 is sparse [bucket, count] at 64 buckets per octave. */
export function hist64Curve(h: readonly [number, number][]): HistCurve | null {
  const total = h.reduce((s, [, c]) => s + c, 0);
  if (!(total > 0)) return null;
  const points = [...h].sort((a, b) => a[0] - b[0]).filter(([, c]) => c > 0).map(([i, c]) => ({ x: Math.pow(2, (i + 1) / 64), y: c / total }));
  return { label: "completion (64 per octave, hist64)", points, total };
}

export function buildSubmit(results: BenchResult[]): SubmitRow[] {
  return results.map((r, i) => {
    const fields = [
      field("submit avg", r.submit_lat_avg_us, fmtUs),
      field("submit p50", r.submit_p50_us, fmtUs),
      field("submit p95", r.submit_p95_us, fmtUs),
      field("submit p99", r.submit_p99_us, fmtUs),
      field("submit p99.9", r.submit_p999_us, fmtUs),
      field("submit max", r.submit_max_us, fmtUs),
      field("submit histogram", r.submit_hist?.length ? histTotal(r.submit_hist) : null, (v) => `${n0(v)} I/Os`),
      field("completion avg", r.lat_avg_us, fmtUs),
      field("completion p50", r.p50_us, fmtUs),
      field("completion p95", r.p95_us, fmtUs),
      field("completion p99", r.p99_us, fmtUs),
      field("pooled p95 (all passes)", r.pooled_lat?.p95_us, fmtUs, "one pass"),
      field("hist64 buckets", r.hist64?.length ? r.hist64.length : null, (v) => `${v} non-empty`),
    ];
    const curves = [histCurve("completion (8 per octave, hist)", r.hist ?? [], bucketHighUs), r.submit_hist?.length ? histCurve("submit (8 per octave, submit_hist)", r.submit_hist, bucketHighUs) : null, r.hist64?.length ? hist64Curve(r.hist64) : null].filter((c): c is HistCurve => c != null);
    const recorded = r.submit_lat_avg_us != null || r.submit_p50_us != null || (r.submit_hist?.length ?? 0) > 0;
    return { name: rowName(r, i), fields, curves, recorded };
  });
}

/* ------------------------------------------------------------------ 3b. format 2 latency: ladders and tails */

export const LADDER = ["I/Os", "avg", "stddev", "p50", "p95", "p99", "p99.9", "p99.99", "p99.999", "p99.9999", "max", "8/octave buckets", "64/octave buckets"];
/** Every rung of a LatDetail; absent detail = every rung NR with `note`. */
export function latLadder(l: LatDetail | null | undefined, note: string): Field[] {
  const d = l ?? null;
  return [
    field("I/Os", d?.ops, n0, note),
    field("avg", d?.avg_us, fmtUs, note),
    field("stddev", d?.stddev_us, fmtUs, d ? "fewer than two completions or coarse only" : note),
    percentileField("p50", d?.p50_us, d?.ops, 0.5, note),
    percentileField("p95", d?.p95_us, d?.ops, 0.95, note),
    percentileField("p99", d?.p99_us, d?.ops, 0.99, note),
    percentileField("p99.9", d?.p999_us, d?.ops, 0.999, note),
    percentileField("p99.99", d?.p9999_us, d?.ops, 0.9999, note),
    percentileField("p99.999", d?.p99999_us, d?.ops, 0.99999, note),
    percentileField("p99.9999", d?.p999999_us, d?.ops, 0.999999, note),
    field("max", d?.max_us, fmtUs, note),
    field("8/octave buckets", d?.hist?.length ? d.hist.filter((c) => c > 0).length : null, (v) => `${v} non-empty`, d ? "kept sparse only" : note),
    field("64/octave buckets", d?.hist64?.length ? d.hist64.length : null, (v) => `${v} non-empty`, d ? "8 per octave only" : note),
  ];
}

/** A tail curve: x = bucket upper edge µs, y = share of the I/Os slower than x (the last bucket is dropped: 0). */
export interface TailCurve {
  label: string;
  points: { x: number; y: number }[];
  total: number;
}
function tailOf(label: string, pairs: [number, number][], total: number): TailCurve | null {
  if (!(total > 0)) return null;
  let above = total;
  const points: { x: number; y: number }[] = [];
  for (const [x, c] of pairs) {
    above -= c;
    if (c > 0 && above > 0) points.push({ x, y: above / total });
  }
  return points.length ? { label, points, total } : null;
}
/** Tail from an 8-per-octave histogram (hist, hist_r, hist_w, submit_hist, trim_mix.hist). */
export function histTail(label: string, hist: readonly number[] | null | undefined): TailCurve | null {
  if (!hist?.length) return null;
  return tailOf(label, hist.map((c, i) => [bucketHighUs(i), c] as [number, number]), histTotal(hist));
}
/** Tail from a LatDetail: hist64 (exact) first, else its 8-per-octave hist. */
export function latTail(label: string, l: LatDetail | null | undefined): TailCurve | null {
  if (!l) return null;
  if (l.hist64?.length) {
    const h = [...l.hist64].sort((a, b) => a[0] - b[0]);
    return tailOf(label, h.map(([i, c]) => [Math.pow(2, (i + 1) / 64), c] as [number, number]), h.reduce((s, [, c]) => s + c, 0));
  }
  return histTail(label, l.hist);
}
/** series_ops (completions per point) as IOPS; x = seconds at the point's end. */
export function opsToIops(ops: readonly number[] | null | undefined, ms: number | null | undefined): { x: number; y: number }[] {
  if (!(finite(ms) && ms > 0)) return []; // no recorded point width: no invented IOPS
  const w = ms;
  return (ops ?? []).map((o, k) => ({ x: ((k + 1) * w) / 1000, y: o / (w / 1000) }));
}

export interface SplitRow {
  name: string;
  read: Field[];
  write: Field[];
  rwCurves: TailCurve[];
  slat: Field[];
  clat: Field[];
  scCurves: TailCurve[];
  trim: Field[];
  trimCurve: TailCurve | null;
  /** True when the row carries any format 2 latency field. */
  format2: boolean;
  /** Set on a pure read or write row (read_pct 100 or 0). */
  pure: Pure;
}
export function buildSplit(results: BenchResult[]): SplitRow[] {
  return results.map((r, i) => {
    const format2 = !!(r.lat_r || r.lat_w || r.hist_r?.length || r.slat || r.clat || r.trim_mix?.hist?.length || r.series_ops?.length);
    const rwNote = format2 ? "not saved" : F1;
    const scNote = r.slat_avg_us == null ? (format2 ? "sync row" : "sync row or format 1") : format2 ? "not saved" : F1;
    const pure = pureOf(r);
    const ops = opsOf(r.ops_r, r.ops_w);
    const flat: FlatLat = { ops, avg_us: r.lat_avg_us, p50_us: r.p50_us, p95_us: r.p95_us, p99_us: r.p99_us, p999_us: r.p999_us, p9999_us: r.p9999_us, p99999_us: r.p99999_us, p999999_us: r.p999999_us, max_us: r.max_us };
    const tm = r.trim_mix;
    return {
      name: rowName(r, i),
      read: sideLadder("read", r.lat_r, pure, { flat }, rwNote),
      write: sideLadder("write", r.lat_w, pure, { flat }, rwNote),
      pure,
      rwCurves: [histTail("whole row (hist)", r.hist), histTail("read (hist_r)", r.hist_r) ?? latTail("read (lat_r)", r.lat_r), histTail("write (hist_w)", r.hist_w) ?? latTail("write (lat_w)", r.lat_w)].filter((c): c is TailCurve => c != null),
      slat: ladderOf(r.slat, { ops, avg_us: r.slat_avg_us, max_us: r.slat_max_us }, scNote),
      clat: ladderOf(r.clat, { ops, avg_us: r.clat_avg_us, max_us: r.clat_max_us }, scNote),
      scCurves: [latTail("slat (start to kernel accept)", r.slat), latTail("clat (accept to completion)", r.clat)].filter((c): c is TailCurve => c != null),
      trim: tm
        ? [field("TRIMs", tm.ops, n0), field("avg", tm.avg_us, fmtUs), field("max", tm.max_us, fmtUs), field("histogram", tm.hist?.length ? histTotal(tm.hist) : null, (v) => `${n0(v)} TRIMs`, F1)]
        : [field("TRIM in the mix", null, String, "no trim in the mix")],
      trimCurve: histTail("TRIM (trim_mix.hist)", tm?.hist),
      format2,
    };
  });
}

/* ------------------------------------------------------------------ 3c. series and files */

export interface SeriesRow {
  name: string;
  fields: Field[];
  /** IOPS per point of the headline series (series_ops) and of each pass. */
  iops: { label: string; points: { x: number; y: number }[] }[];
}
export interface SeriesView {
  run: Field[];
  files: string[];
  rows: SeriesRow[];
}
/** Milliseconds per series point: the row's own, else the one a pass recorded in pass_detail; null when neither has it. */
const pointWidth = (r: BenchResult): number | null => {
  if (finite(r.series_ms) && r.series_ms > 0) return r.series_ms;
  const p = (r.pass_detail ?? []).find((q) => finite(q.series_ms) && q.series_ms > 0);
  return p ? p.series_ms : null;
};
export function buildSeries(results: BenchResult[], run?: Pick<BenchRun, "format_version" | "series_files"> | null): SeriesView {
  const rows = results.map((r, i) => {
    let k = 0;
    const passes = (r.pass_detail ?? []).map((p) => ({ label: p.warmup ? "warm-up" : `pass ${++k}`, points: opsToIops(p.series_ops, p.series_ms) })).filter((x) => x.points.length);
    return {
      name: rowName(r, i),
      fields: [
        field("series file", r.series_file, String, r.series_not_saved ?? "none written"),
        field("100 ms bins in the file", r.series_file_bins, n0, F1),
        field("one-second lines in the file", r.series_file_secs, n0, F1),
        field("IOPS points (series_ops)", r.series_ops?.length ? r.series_ops.length : null, String, F1),
        field("points in the series", r.series?.length ? r.series.length : null, n0),
        field("point width", pointWidth(r), (v) => `${v} ms`),
        field("completions after the last point", r.series_tail_ops, n0, F1),
        field("pass series files", r.pass_detail?.some((p) => p.series_file) ? r.pass_detail.map((p) => p.series_file ?? NR).join(", ") : null, String, F1),
      ],
      iops: [{ label: "headline (series_ops)", points: opsToIops(r.series_ops, r.series_ms) }, ...passes].filter((x) => x.points.length),
    };
  });
  const files = run?.series_files ?? [];
  const runFields: Field[] = run
    ? [
        field("result format", run.format_version ?? 1, (v) => (run.format_version == null ? "1 (no format_version saved)" : String(v))),
        field("series files listed", files.length ? files.length : null, String, run.format_version == null ? F1 : "none written"),
      ]
    : [field("run record", null, String, "no run given")];
  return { run: runFields, files, rows };
}

/* ------------------------------------------------------------------ 4. load shaping and test spec */

export interface SpecRow {
  name: string;
  shaping: Field[];
  trimMix: Field[];
  sizeMix: { bs: string; pct: string; ops: string; share: number | null }[];
  sweep: Field[];
  replay: Field[];
  affinity: Field[];
  /** Every key of the saved test_spec; null = not recorded at all. */
  spec: Field[] | null;
}
export function buildSpec(results: BenchResult[]): SpecRow[] {
  return results.map((r, i) => {
    const tm = r.trim_mix;
    const sizeOps = (r.size_mix ?? []).reduce((s, x) => s + (x.ops || 0), 0);
    const spec = r.test_spec ? Object.entries(r.test_spec).map(([k, v]) => field(k, v as unknown, (x) => (typeof x === "object" ? JSON.stringify(x) : String(x)), "not set")) : null;
    // A knob the saved test_spec exists for is at its default when the row leaves it out: shown as that default.
    const specSaved = !!r.test_spec;
    const knob = <T>(label: string, v: T | null | undefined, fmt: (x: T) => string, off: string): Field => (specSaved ? dflt(label, v, fmt, off) : field(label, v, fmt));
    const pinned = !!r.affinity && r.affinity !== "none";
    return {
      name: rowName(r, i),
      shaping: [
        knob("burst", r.burst, (v) => `${v} requests`, "off"),
        knob("delay after burst", r.burst_delay_us, (v) => `${n0(v)} µs`, "off"),
        knob("rate cap", r.rate_iops, (v) => `${n0(v)} IOPS`, "not paced"),
        knob("rate cap (MB/s)", r.rate_mbps, (v) => `${v} MB/s`, "not paced"),
        knob("arrival", r.arrival, String, "not paced"),
        knob("refill", r.refill_pct, (v) => `${v}% fresh per write`, "buffer filled once"),
        field("warm source", r.warm_source, yesNo),
        knob("think time", r.think_us, (v) => `${n0(v)} µs`, "none"),
        knob("flush per write", r.flush, yesNo, "no"),
        knob("delay before", r.delay_s, (v) => `${v} s`, "none"),
      ],
      trimMix: tm
        ? [
            field("share", tm.share_pct, (v) => `${v}%`),
            field("trims", tm.ops, n0),
            field("avg", tm.avg_us, fmtUs),
            field("max", tm.max_us, fmtUs),
            field("method", tm.method),
            field("reads of trimmed blocks", tm.reads_of_trimmed, n0),
            field("map unit", tm.map_unit, fmtBytes, "write-only row"),
            field("earlier rows trimmed", tm.earlier_rows_trimmed ?? false, yesNo),
            field("latency histogram", tm.hist?.length ? histTotal(tm.hist) : null, (v) => `${n0(v)} TRIMs`, F1),
          ]
        : [dflt("TRIM in the mix", null, String, "none")],
      sizeMix: (r.size_mix ?? []).map((s) => ({ bs: bsLabel(s.bs), pct: `${s.pct}%`, ops: n0(s.ops), share: sizeOps > 0 ? s.ops / sizeOps : null })),
      sweep: r.sweep
        ? [field("sweep", r.sweep.id), field("step", r.sweep.index), field("role", r.sweep.role), field("axis", r.sweep.axis), field("value", r.sweep.value, (v) => (r.sweep?.role === "max" && v === 0 ? "uncapped" : n0(v))), field("outcome", r.sweep.outcome, String, "not the final row")]
        : [dflt("sweep", null, String, "not part of a sweep")],
      replay: r.replay
        ? [
            field("format", r.replay.format),
            field("timed", r.replay.timed, yesNo),
            field("traced requests", r.replay.traced_ops, n0),
            { ...field("issued requests", r.replay.issued_ops, n0), warn: r.replay.issued_ops < r.replay.traced_ops },
          ]
        : [dflt("replay", null, String, "not a replay row")],
      affinity: [
        dflt("pinning", r.affinity, String, "not pinned"),
        dflt("start CPU", r.affinity_start, String, pinned ? "0 (default)" : "not pinned"),
        dflt("pinning note", r.affinity_note, String, "none"),
        dflt("buffer placement", r.buffer_placement, String, "default"),
        dflt("pattern", r.pattern, String, "random (default)"),
        field("engine", r.engine),
      ],
      spec,
    };
  });
}

/* ------------------------------------------------------------------ 5. integrity */

export interface IntegrityRow {
  name: string;
  verify: Field[];
  trim: Field[];
  errors: Field[];
  failed: { op: string; offset: string; os_error: string }[];
}
export interface IntegrityView {
  rows: IntegrityRow[];
  run: Field[];
}
export function buildIntegrity(results: BenchResult[], run?: Pick<BenchRun, "error_log" | "preconditioned"> | null): IntegrityView {
  const rows = results.map((r, i) => {
    const v = r.verify;
    return {
      name: rowName(r, i),
      verify: v
        ? [
            field("mode", v.mode),
            field("digest", v.algo || null, String, "crc32c"),
            field("blocks checked", v.blocks_checked, n0),
            { ...field("mismatches", v.mismatches, n0), warn: v.mismatches > 0 },
            field("first mismatch", v.first_mismatch, String, "none"),
            field("write-then-verify sweep", v.sweep_ms || null, (x) => `${n0(x)} ms`, "no sweep"),
            { ...field("checked on the submit thread", v.inline_checks, n0), warn: (v.inline_checks ?? 0) > 0 },
          ]
        : [field("verify", null, String, "verify off")],
      trim: r.trim
        ? [field("TRIM before the pass", r.trim.pct, (x) => `${x}%`), field("bytes asked", r.trim.bytes_requested, fmtBytes), field("method", r.trim.method), field("ranges processed", r.trim.ranges_processed, n0, "the OS reports none")]
        : [field("TRIM before the pass", null, String, "none")],
      errors: [
        field("error budget", r.error_budget, n0, "stop on the first failure"),
        { ...field("errors tolerated", r.errors_tolerated, n0, "saved only when above 0"), warn: (r.errors_tolerated ?? 0) > 0 },
        field("error log file", r.error_log_file, String, "no request failed"),
      ],
      failed: (r.failed_requests ?? []).map((f) => ({ op: f.op, offset: `${n0(f.offset)} (${fmtBytes(f.offset)})`, os_error: f.os_error })),
    };
  });
  const el = run?.error_log;
  const runFields: Field[] = run
    ? [
        field("run error log", el?.file, String, "no request failed"),
        field("records in it", el?.records, n0, "no log"),
        { ...field("log write error", el?.write_error, String, "none"), warn: !!el?.write_error },
        field("SPRandom preconditioned", run.preconditioned ?? false, yesNo),
      ]
    : [field("run record", null, String, "no run given")];
  return { rows, run: runFields };
}

/* ------------------------------------------------------------------ 6. phases and thermal */

const kToC = (k: number) => `${(k - 273.15).toFixed(1)} °C (${k} K)`;
export const THERMAL_KEYS: { key: keyof ThermalSnapshot; label: string; fmt: (v: never) => string }[] = [
  { key: "temp_k", label: "temperature", fmt: kToC as (v: never) => string },
  { key: "warn_temp_k", label: "warning threshold", fmt: kToC as (v: never) => string },
  { key: "crit_temp_k", label: "critical threshold", fmt: kToC as (v: never) => string },
  { key: "critical_warning", label: "critical warning bits", fmt: ((v: number) => `0x${v.toString(16).padStart(2, "0")}`) as (v: never) => string },
  { key: "wctt_min", label: "minutes ≥ warning", fmt: String as (v: never) => string },
  { key: "cctt_min", label: "minutes ≥ critical", fmt: String as (v: never) => string },
  { key: "tmt1_count", label: "TMT1 transitions", fmt: String as (v: never) => string },
  { key: "tmt2_count", label: "TMT2 transitions", fmt: String as (v: never) => string },
  { key: "tmt1_s", label: "TMT1 seconds", fmt: String as (v: never) => string },
  { key: "tmt2_s", label: "TMT2 seconds", fmt: String as (v: never) => string },
  { key: "link", label: "PCIe link", fmt: String as (v: never) => string },
  { key: "link_below_capable", label: "link below capable", fmt: ((v: boolean) => yesNo(v)) as (v: never) => string },
];
export interface ThermalLine {
  label: string;
  start: string;
  end: string;
  /** end - start for numbers both ends have; null otherwise. */
  delta: string | null;
  missing: boolean;
  warn: boolean;
}
export interface PhasesRow {
  name: string;
  phases: Field[];
  thermal: ThermalLine[];
  /** Phase bands for a chart: seconds and MB/s. */
  bands: { from: number; to: number; mbps: number; kind: string }[];
}
export function buildPhasesThermal(results: BenchResult[]): PhasesRow[] {
  return results.map((r, i) => {
    const ph = r.phases;
    const a = r.thermal_start ?? null;
    const b = r.thermal_end ?? null;
    const thermal = THERMAL_KEYS.map(({ key, label, fmt }) => {
      const s = a?.[key];
      const e = b?.[key];
      const delta = finite(s) && finite(e) && key !== "critical_warning" ? `${e - s > 0 ? "+" : ""}${+(e - s).toFixed(2)}` : null;
      const warn = (key === "critical_warning" && ((finite(s) && s !== 0) || (finite(e) && e !== 0))) || (key === "link_below_capable" && (s === true || e === true)) || (delta != null && ["wctt_min", "cctt_min", "tmt1_count", "tmt2_count"].includes(key) && e !== s);
      return { label, start: has(s) ? fmt(s as never) : NR, end: has(e) ? fmt(e as never) : NR, delta, missing: !has(s) && !has(e), warn };
    });
    return {
      name: rowName(r, i),
      phases: ph
        ? [
            field("shape", ph.shape),
            field("fast-phase bytes", ph.fast_bytes, fmtBytes, "no fast-then-drop"),
            field("drop at", ph.drop_at_s, (v) => `${v.toFixed(1)} s`, "no fast-then-drop"),
            field("speed after", ph.after_mbps, (v) => `${v.toFixed(1)} MB/s`, "no fast-then-drop"),
            field("unstable time", ph.unstable_pct, (v) => `${v.toFixed(1)}%`),
            field("phases", ph.phases.length),
            field("notes", ph.notes.length ? ph.notes.join(" ") : null, String, "none"),
          ]
        : [field("phases", null, String, "not judged")],
      thermal,
      bands: (ph?.phases ?? []).map((p) => ({ from: p.start_s, to: p.end_s, mbps: p.mbps, kind: p.kind })),
    };
  });
}

/* ------------------------------------------------------------------ 7. row timing */

export interface TimingRow {
  name: string;
  fields: Field[];
  judged: { round: number; value: number }[];
  judgedMetric: string | null;
}
export function buildTiming(results: BenchResult[]): TimingRow[] {
  return results.map((r, i) => {
    const span = finite(r.start_ms) && finite(r.end_ms) ? (r.end_ms - r.start_ms) / 1000 : null;
    const busyShare = finite(r.busy_s) && r.secs > 0 ? (r.busy_s / r.secs) * 100 : null;
    return {
      name: rowName(r, i),
      fields: [
        field("start", r.start_ms, fmtWhen),
        field("end", r.end_ms, fmtWhen),
        field("wall span", span, (v) => `${v.toFixed(2)} s`),
        field("measured secs", r.secs, (v) => v.toFixed(2)),
        field("latency stamp", r.lat_stamp, String, "older result: per entry"),
        field("busy time", r.busy_s, (v) => `${v.toFixed(3)} s${busyShare != null ? ` (${busyShare.toFixed(1)}% of measured)` : ""}`),
        field("busy-time bandwidth", r.busy_bps, fmtMBps),
        field("average access time", r.avg_access_us, fmtUs),
        field("series tail", r.series_tail_bytes, fmtBytes, "none"),
        field("last partial bin", r.series_last_ms, (v) => `${v} ms`, "none"),
        field("steady metric", r.steady_metric, String, "steady state not asked"),
        field("convergence rule", r.steady_rule, String, "steady state not asked"),
        field("judged rounds", r.steady_judged_rounds?.length ? r.steady_judged_rounds.length : null, String, "steady state not asked"),
      ],
      judged: (r.steady_judged_rounds ?? []).map((v, k) => ({ round: k + 1, value: v })),
      judgedMetric: r.steady_metric ?? null,
    };
  });
}

/** Every Field in a view has either a real value or NR text; used by the tests. */
export const allFields = (fs: Field[]) => fs.every((f) => (f.missing ? f.value.startsWith(NR) : f.value !== NR && f.value !== ""));
