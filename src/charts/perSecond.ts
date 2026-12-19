// Pure builders for the per-second views (PLAN-result-charts.md, "Charts with per-second data"). Input is always a
// SeriesResponse (contracts.ts) from the backend `bench_series` command; nothing here reads files or touches the DOM.
// Missing readings stay null all the way through: a gap on the chart, never a zero.
// Tested on real files in scripts/checks/charts-per-second.test.mjs.

import type { SeriesField, SeriesResponse } from "./contracts";
import type { Changepoint } from "../types";
import type { DpTier } from "../driveProfile";

export type Num = number | null;

/** NVMe data units are 1000 sectors of 512 bytes. */
export const DATA_UNIT_BYTES = 512_000;
/** .bins.jsonl lines are 100 ms apart. */
export const BIN_S = 0.1;

const toNum = (v: unknown): Num => {
  if (v === null || v === undefined || v === "") return null;
  const n = typeof v === "number" ? v : Number(v);
  return Number.isFinite(n) ? n : null;
};

export function getField(resp: SeriesResponse, name: string): SeriesField | undefined {
  return resp.fields.find((f) => f.name === name);
}
const nulls = (n: number): Num[] => new Array(n).fill(null);
const meanOf = (resp: SeriesResponse, name: string): Num[] => getField(resp, name)?.mean.slice() ?? nulls(resp.t_s.length);

// ---------------------------------------------------------------------------------------------------------------
// Bucketing: the same split the backend contract describes (window samples split evenly into <= maxPoints buckets,
// min/max/mean per numeric field, text fields as notes). Used by the node checks to turn real files into responses,
// and usable for any series already in memory.

export interface RawRow {
  t_s: number;
  [k: string]: unknown;
}

export function bucketRows(
  rows: RawRow[],
  kind: SeriesResponse["kind"],
  file: string,
  opts: { fromS?: number; toS?: number; maxPoints?: number } = {},
): SeriesResponse {
  const maxPoints = Math.max(1, Math.floor(opts.maxPoints ?? 2000));
  const win = rows.filter((r) => (opts.fromS === undefined || r.t_s >= opts.fromS) && (opts.toS === undefined || r.t_s <= opts.toS));
  const names: string[] = [];
  const textNames = new Set<string>();
  for (const r of rows)
    for (const [k, v] of Object.entries(r)) {
      if (k === "t_s") continue;
      if (typeof v === "string" && toNum(v) === null) textNames.add(k);
      else if (!names.includes(k)) names.push(k);
    }
  const numNames = names.filter((n) => !textNames.has(n));
  const nb = Math.min(maxPoints, win.length);
  const t_s: number[] = [];
  const per_bucket: number[] = [];
  const fields: SeriesField[] = numNames.map((name) => ({ name, min: [], max: [], mean: [] }));
  const notes: SeriesResponse["notes"] = [];
  const seenText = new Set<string>();
  for (let b = 0; b < nb; b++) {
    const lo = Math.floor((b * win.length) / nb);
    const hi = Math.floor(((b + 1) * win.length) / nb);
    const part = win.slice(lo, hi);
    t_s.push((part[0].t_s + part[part.length - 1].t_s) / 2);
    per_bucket.push(part.length);
    fields.forEach((f) => {
      let mn: Num = null, mx: Num = null, sum = 0, c = 0;
      for (const r of part) {
        const v = toNum(r[f.name]);
        if (v === null) continue;
        mn = mn === null ? v : Math.min(mn, v);
        mx = mx === null ? v : Math.max(mx, v);
        sum += v;
        c++;
      }
      f.min.push(mn);
      f.max.push(mx);
      f.mean.push(c ? sum / c : null);
    });
    for (const r of part)
      for (const k of textNames) {
        const v = r[k];
        if (typeof v !== "string" || v === "") continue;
        const key = `${k}\u0000${v}`;
        if (seenText.has(key)) continue;
        seenText.add(key);
        notes.push({ i: b, field: k, text: v });
      }
  }
  return { file, kind, t_s, per_bucket, total_samples: rows.length, window_samples: win.length, fields, notes };
}

// ---------------------------------------------------------------------------------------------------------------
// View 1: throughput with zones and temperature

export interface ThroughputSeries {
  t_s: number[];
  mbps: { min: Num[]; max: Num[]; mean: Num[] };
  temp_c: Num[];
  /** GB written (or moved, for read runs) at each bucket. */
  gb: Num[];
  /** "written" or "moved" (the GB axis label). */
  gbLabel: string;
  peakTemp: { t_s: number; c: number } | null;
}

/** Per-second MB/s, °C and cumulative GB from any of the three series kinds. */
export function throughputSeries(resp: SeriesResponse): ThroughputSeries {
  const n = resp.t_s.length;
  let mbps = { min: nulls(n), max: nulls(n), mean: nulls(n) };
  let temp = meanOf(resp, "temp_c");
  let gb: Num[] = nulls(n);
  let gbLabel = "written";
  if (resp.kind === "csv") {
    const f = getField(resp, "mbps");
    if (f) mbps = { min: f.min.slice(), max: f.max.slice(), mean: f.mean.slice() };
    gb = (getField(resp, "bytes_cum")?.max ?? nulls(n)).map((b) => (b === null ? null : b / 1e9));
  } else if (resp.kind === "bins") {
    const f = getField(resp, "bytes");
    const scale = (v: Num) => (v === null ? null : v / BIN_S / 1e6);
    if (f) mbps = { min: f.min.map(scale), max: f.max.map(scale), mean: f.mean.map(scale) };
    let acc = 0;
    gb = (f?.mean ?? nulls(n)).map((m, i) => {
      if (m === null) return null;
      acc += m * resp.per_bucket[i];
      return acc / 1e9;
    });
    gbLabel = "moved";
    temp = nulls(n);
  } else {
    // telemetry: host bytes from the data-unit counters (read + written) between consecutive buckets.
    const rd = meanOf(resp, "data_units_read");
    const wr = meanOf(resp, "data_units_written");
    const first = { r: rd.find((v) => v !== null) ?? null, w: wr.find((v) => v !== null) ?? null };
    const readMoves = rd.some((v, i) => v !== null && first.r !== null && v !== first.r && i > 0);
    const writeMoves = wr.some((v) => v !== null && first.w !== null && v !== first.w);
    gbLabel = writeMoves ? "written" : "read";
    for (let i = 0; i < n; i++) {
      const parts = [writeMoves ? wr : null, readMoves || !writeMoves ? rd : null].filter(Boolean) as Num[][];
      let tot: Num = 0;
      for (const p of parts) {
        if (p[i] === null || p[0] === null) { tot = null; break; }
        tot += ((p[i] as number) - (p[0] as number)) * DATA_UNIT_BYTES;
      }
      gb[i] = tot === null ? null : tot / 1e9;
    }
    for (let i = 1; i < n; i++) {
      const a = gb[i - 1], b = gb[i];
      const dt = resp.t_s[i] - resp.t_s[i - 1];
      const v = a === null || b === null || !(dt > 0) ? null : ((b - a) * 1e3) / dt;
      mbps.mean[i] = v;
      mbps.min[i] = v;
      mbps.max[i] = v;
    }
  }
  let peakTemp: ThroughputSeries["peakTemp"] = null;
  const tmax = getField(resp, "temp_c")?.max ?? temp;
  tmax.forEach((c, i) => {
    if (c !== null && (peakTemp === null || c > peakTemp.c)) peakTemp = { t_s: resp.t_s[i], c };
  });
  return { t_s: resp.t_s.slice(), mbps, temp_c: temp, gb, gbLabel, peakTemp };
}

/** Value of a series at time t (nearest bucket with a reading), or null. */
export function valueAt(t_s: number[], v: Num[], t: number): Num {
  let best: Num = null, bd = Infinity;
  for (let i = 0; i < t_s.length; i++) {
    if (v[i] === null) continue;
    const d = Math.abs(t_s[i] - t);
    if (d < bd) { bd = d; best = v[i]; }
  }
  return best;
}

export interface Zone {
  start_s: number;
  end_s: number;
  mbps: number;
  label: string;
}
export interface LevelChange {
  t_s: number;
  from_mbps: number;
  to_mbps: number;
  temp_c: Num;
  gb: Num;
  label: string;
}

const tierNames: Record<DpTier["kind"], string> = { initial: "burst", cliff: "after cliff", step: "step", rise: "recovery" };
const r0 = (v: number) => Math.round(v).toLocaleString("en-US");

export function levelLabel(from: number, to: number, temp: Num): string {
  return `${r0(from)}→${r0(to)} MB/s${temp === null ? "" : ` at ${Math.round(temp)} °C`}`;
}

/**
 * Zones and level-change markers. A drive profile's tiers come from the backend level detector (profile.rs
 * detect_tiers, carried in DpFill.tiers); a benchmark row's from its changepoints / cache_drop (changepoint.rs).
 * Nothing is re-detected here.
 */
export function zonesAndChanges(
  s: ThroughputSeries,
  src: { tiers?: DpTier[] | null; changepoints?: Changepoint[] | null; cacheDrop?: Changepoint | null },
): { zones: Zone[]; changes: LevelChange[] } {
  const zones: Zone[] = [];
  const changes: LevelChange[] = [];
  if (src.tiers && src.tiers.length) {
    src.tiers.forEach((t, i) => {
      zones.push({ start_s: t.start_s, end_s: t.end_s, mbps: t.median_mbps, label: `${tierNames[t.kind] ?? t.kind} ${r0(t.median_mbps)} MB/s` });
      if (i > 0) {
        const prev = src.tiers![i - 1];
        const temp = t.temp_start_c ?? valueAt(s.t_s, s.temp_c, t.start_s);
        changes.push({ t_s: t.start_s, from_mbps: prev.median_mbps, to_mbps: t.median_mbps, temp_c: temp, gb: t.start_gb, label: levelLabel(prev.median_mbps, t.median_mbps, temp) });
      }
    });
    return { zones, changes };
  }
  const cps = [...(src.changepoints ?? [])];
  if (src.cacheDrop && !cps.some((c) => Math.abs(c.at_s - src.cacheDrop!.at_s) < 1e-6)) cps.push(src.cacheDrop);
  cps.sort((a, b) => a.at_s - b.at_s);
  const end = s.t_s.length ? s.t_s[s.t_s.length - 1] : 0;
  let start = s.t_s.length ? s.t_s[0] : 0;
  cps.forEach((c, i) => {
    const from = c.before_bps / 1e6, to = c.after_bps / 1e6;
    zones.push({ start_s: start, end_s: c.at_s, mbps: from, label: `${i === 0 ? "start" : "level"} ${r0(from)} MB/s` });
    const temp = valueAt(s.t_s, s.temp_c, c.at_s);
    changes.push({ t_s: c.at_s, from_mbps: from, to_mbps: to, temp_c: temp, gb: c.bytes_before / 1e9, label: levelLabel(from, to, temp) });
    start = c.at_s;
  });
  if (cps.length) {
    const last = cps[cps.length - 1].after_bps / 1e6;
    zones.push({ start_s: start, end_s: end, mbps: last, label: `level ${r0(last)} MB/s` });
  }
  return { zones, changes };
}

// ---------------------------------------------------------------------------------------------------------------
// View 2: 3D path GB × °C × MB/s

export interface PathPoint { x: number; y: number; z: number; label?: string }

/** One point per bucket with all three readings; buckets missing any of them are left out (split into segments). */
export function pathSegments(s: ThroughputSeries): PathPoint[][] {
  const segs: PathPoint[][] = [];
  let cur: PathPoint[] = [];
  for (let i = 0; i < s.t_s.length; i++) {
    const g = s.gb[i], c = s.temp_c[i], m = s.mbps.mean[i];
    if (g === null || c === null || m === null) {
      if (cur.length) segs.push(cur);
      cur = [];
      continue;
    }
    cur.push({ x: g, y: c, z: m, label: `${s.t_s[i].toFixed(1)} s` });
  }
  if (cur.length) segs.push(cur);
  return segs;
}

/** Split one path into temperature bands so each band can be shaded (cool → hot). */
export function pathByTemperature(segs: PathPoint[][], bands = 5): { lo: number; hi: number; segs: PathPoint[][] }[] {
  const all = segs.flat();
  if (!all.length) return [];
  const lo = Math.min(...all.map((p) => p.y)), hi = Math.max(...all.map((p) => p.y));
  const nb = hi > lo ? bands : 1;
  const w = (hi - lo) / nb || 1;
  const band = (y: number) => Math.min(nb - 1, Math.floor((y - lo) / w));
  const out = Array.from({ length: nb }, (_, b) => ({ lo: lo + b * w, hi: lo + (b + 1) * w, segs: [] as PathPoint[][] }));
  for (const seg of segs) {
    let cur: PathPoint[] = [];
    let cb = -1;
    for (const p of seg) {
      const b = band(p.y);
      if (b !== cb && cur.length) {
        cur.push(p); // join the band edge so the line stays continuous
        out[cb].segs.push(cur);
        cur = [];
      }
      cb = b;
      cur.push(p);
    }
    if (cur.length > 1 || (cur.length === 1 && seg.length === 1)) out[cb].segs.push(cur);
  }
  return out;
}

// ---------------------------------------------------------------------------------------------------------------
// View 3: throughput density (spectrogram)

export interface Density {
  /** Column edges in seconds (cols + 1). */
  tEdges: number[];
  /** Row edges in MB/s (rows + 1). */
  yEdges: number[];
  /** share[col][row]: share of the column's samples in that MB/s bin (0..1); a column with no samples is all null. */
  share: Num[][];
}

/**
 * Time × MB/s density. With per_bucket 1 each sample lands in its own bin; with more, the bucket's samples are
 * spread evenly between its min and max (the response keeps only min/max/mean, so this is the honest spread).
 */
export function densityGrid(s: ThroughputSeries, perBucket: number[], opts: { cols?: number; rows?: number } = {}): Density {
  const n = s.t_s.length;
  const cols = Math.max(1, Math.min(opts.cols ?? 120, n || 1));
  const rows = Math.max(2, opts.rows ?? 40);
  const vals = [...s.mbps.min, ...s.mbps.max].filter((v): v is number => v !== null);
  const yMax = vals.length ? Math.max(...vals) * 1.02 || 1 : 1;
  const yEdges = Array.from({ length: rows + 1 }, (_, i) => (yMax * i) / rows);
  const t0 = n ? s.t_s[0] : 0, t1 = n ? s.t_s[n - 1] : 1;
  const span = t1 - t0 || 1;
  const tEdges = Array.from({ length: cols + 1 }, (_, i) => t0 + (span * i) / cols);
  const acc = Array.from({ length: cols }, () => new Array(rows).fill(0) as number[]);
  const tot = new Array(cols).fill(0) as number[];
  const rowOf = (v: number) => Math.max(0, Math.min(rows - 1, Math.floor((v / yMax) * rows)));
  for (let i = 0; i < n; i++) {
    const mean = s.mbps.mean[i];
    if (mean === null) continue;
    const c = Math.max(0, Math.min(cols - 1, Math.floor(((s.t_s[i] - t0) / span) * cols)));
    const w = perBucket[i] ?? 1;
    const lo = s.mbps.min[i] ?? mean, hi = s.mbps.max[i] ?? mean;
    if (w <= 1 || hi <= lo) {
      acc[c][rowOf(mean)] += w;
    } else {
      const a = rowOf(lo), b = rowOf(hi);
      for (let r = a; r <= b; r++) acc[c][r] += w / (b - a + 1);
    }
    tot[c] += w;
  }
  return { tEdges, yEdges, share: acc.map((col, c) => (tot[c] > 0 ? col.map((v) => v / tot[c]) : col.map(() => null))) };
}

// ---------------------------------------------------------------------------------------------------------------
// View 4: latency vs in-flight vs MB/s

export interface LatPoint { lat_us: number; in_flight: number; mbps: number; temp_c: Num; t_s: number }

/**
 * From a drive profile persec.csv response. The Rust writer (profile.rs per_second_csv) writes
 * t_s,fill,mbps,bytes_cum,temp_c,iops,avg_lat_us,crit_warn,media_errors_new and no in_flight column, so in_flight is
 * optional: a file that has it is used as is; otherwise it is Little's law, iops × avg_lat_us / 1e6. Rows without
 * latency (or without iops when in_flight is absent) are left out, never drawn as zero.
 */
export function latPointsFromCsv(resp: SeriesResponse): LatPoint[] {
  const lat = meanOf(resp, "avg_lat_us"), mb = meanOf(resp, "mbps"), tc = meanOf(resp, "temp_c");
  const inf = getField(resp, "in_flight") ? meanOf(resp, "in_flight") : nulls(resp.t_s.length);
  const iops = meanOf(resp, "iops");
  const out: LatPoint[] = [];
  resp.t_s.forEach((t, i) => {
    if (lat[i] === null || mb[i] === null) return;
    const f = inf[i] ?? (iops[i] !== null ? ((iops[i] as number) * (lat[i] as number)) / 1e6 : null);
    if (f === null) return;
    out.push({ lat_us: lat[i] as number, in_flight: f, mbps: mb[i] as number, temp_c: tc[i], t_s: t });
  });
  return out;
}

/**
 * From a benchmark row: lat_per_s gives ops and mean latency per second; in-flight is Little's law (ops/s × mean
 * latency), MB/s is ops × block size. Temperature from the row's telemetry series when given.
 */
export function latPointsFromRun(
  latPerS: { s: number; span_s?: number; ops: number; mean_us: number }[],
  bs: number,
  temp?: { t_s: number[]; temp_c: Num[] },
): LatPoint[] {
  return latPerS
    .filter((l) => l.ops > 0 && l.mean_us > 0)
    .map((l) => {
      const span = l.span_s ?? 1;
      const iops = l.ops / span;
      return {
        lat_us: l.mean_us,
        in_flight: (iops * l.mean_us) / 1e6,
        mbps: (iops * bs) / 1e6,
        temp_c: temp ? valueAt(temp.t_s, temp.temp_c, l.s + span / 2) : null,
        t_s: l.s,
      };
    });
}

/**
 * From the one-second latency lines a .bins.jsonl file carries ({"sec","ops","ns","buckets"}): `ns` is the summed
 * latency of the second's I/Os, so ns / 1e9 is the mean number in flight over that second (Little's law without an
 * estimate). A trailing partial second (ops under half the median, length not recorded) is left out, not drawn low.
 */
export function latPointsFromSecLines(
  sec: { sec: number; ops: number; ns: number }[],
  bs: number,
  temp?: { t_s: number[]; temp_c: Num[] },
): LatPoint[] {
  const ops = sec.map((l) => l.ops).filter((o) => o > 0).sort((a, b) => a - b);
  const med = ops.length ? ops[Math.floor(ops.length / 2)] : 0;
  return sec
    .filter((l, i) => l.ops > 0 && l.ns > 0 && !(i === sec.length - 1 && l.ops < med / 2))
    .map((l) => ({
      lat_us: l.ns / l.ops / 1000,
      in_flight: l.ns / 1e9,
      mbps: (l.ops * bs) / 1e6,
      temp_c: temp ? valueAt(temp.t_s, temp.temp_c, l.sec + 0.5) : null,
      t_s: l.sec,
    }));
}

/**
 * From a `lines:"sec"` response (kind "sec": ops, lat_mean_us, inflight per second; the partial last second has
 * inflight null and is left out) paired with the same file's 100 ms bins: MB/s is the bins' bytes averaged over that
 * second (ops × bs when no bin falls in it). Temperature from the row's telemetry when given.
 */
export function latPointsFromSecSeries(
  sec: SeriesResponse,
  bins: SeriesResponse | null,
  bs: number,
  temp?: { t_s: number[]; temp_c: Num[] },
): LatPoint[] {
  const lat = meanOf(sec, "lat_mean_us"), inf = meanOf(sec, "inflight"), ops = meanOf(sec, "ops");
  const bt = bins?.t_s ?? [];
  const bb = bins ? meanOf(bins, "bytes") : [];
  const bn = bins?.per_bucket ?? [];
  const out: LatPoint[] = [];
  sec.t_s.forEach((t, i) => {
    if (lat[i] === null || inf[i] === null || !(lat[i]! > 0)) return;
    // The one-second line sits at t = sec + 0.5; its bins are the bins with t in [sec, sec + 1) (ten of them).
    const s0 = Math.floor(t + 1e-9);
    let bytes = 0, n = 0;
    for (let k = 0; k < bt.length; k++) {
      if (bt[k] < s0 - 1e-9 || bt[k] >= s0 + 1 - 1e-9 || bb[k] === null) continue;
      bytes += (bb[k] as number) * (bn[k] ?? 1);
      n += bn[k] ?? 1;
    }
    const mbps = n > 0 ? bytes / (n * BIN_S) / 1e6 : ops[i] !== null ? ((ops[i] as number) * bs) / 1e6 : null;
    if (mbps === null) return;
    const tm = s0 + 0.5;
    out.push({ lat_us: lat[i] as number, in_flight: inf[i] as number, mbps, temp_c: temp ? valueAt(temp.t_s, temp.temp_c, tm) : null, t_s: tm });
  });
  return out;
}

// ---------------------------------------------------------------------------------------------------------------
// View 5: write amplification

export interface WaSeries {
  t_s: number[];
  /** null = no value for that bucket (gap). */
  wa: Num[];
  /** Set when the drive gives no WA at all: the chart shows this as a labelled gap, never as zero. */
  gapLabel: string | null;
  source: "wa_interval" | "counters" | "none";
}

/**
 * Write amplification per bucket: the backend's wa_interval when present, else physical_written delta over host
 * bytes written (data_units_written × 512 000). Buckets without both readings, or with no host writes, are gaps.
 * `ocp` is Telemetry.ocp; anything but "advertised" with no physical counter in the file means a labelled gap.
 */
export function waSeries(resp: SeriesResponse, ocp?: string | null): WaSeries {
  const n = resp.t_s.length;
  const wi = getField(resp, "wa_interval")?.mean;
  const pw = getField(resp, "physical_written")?.mean;
  const hw = getField(resp, "data_units_written")?.mean;
  const has = (a?: Num[]) => !!a && a.some((v) => v !== null);
  if (has(wi)) return { t_s: resp.t_s.slice(), wa: wi!.map((v) => (v !== null && v > 0 ? v : null)), gapLabel: null, source: "wa_interval" };
  if (has(pw) && has(hw)) {
    const wa = nulls(n);
    for (let i = 1; i < n; i++) {
      const dp = pw![i] !== null && pw![i - 1] !== null ? (pw![i] as number) - (pw![i - 1] as number) : null;
      const dh = hw![i] !== null && hw![i - 1] !== null ? ((hw![i] as number) - (hw![i - 1] as number)) * DATA_UNIT_BYTES : null;
      wa[i] = dp !== null && dh !== null && dh > 0 && dp >= 0 ? dp / dh : null;
    }
    return { t_s: resp.t_s.slice(), wa, gapLabel: wa.some((v) => v !== null) ? null : "No host writes in this window: no WA to show", source: "counters" };
  }
  const why = ocp && ocp !== "advertised" ? `OCP C0h ${ocp}` : "no physical-media counter in this file";
  return { t_s: resp.t_s.slice(), wa: nulls(n), gapLabel: `WA not available (${why})`, source: "none" };
}

// ---------------------------------------------------------------------------------------------------------------
// View 6: IOPS over time

export interface IopsSeries {
  t_s: number[];
  iops: { min: Num[]; max: Num[]; mean: Num[] };
  source: "bins_ops" | "csv_iops" | "none";
}

/**
 * Requests per second over time. A .bins.jsonl response: the 100 ms `ops` column ÷ 0.1 s (min/max/mean of the
 * bucket's bins). A drive-profile persec.csv: its own `iops` column. Anything else, or no such column: all gaps.
 */
export function iopsSeries(resp: SeriesResponse): IopsSeries {
  const n = resp.t_s.length;
  const empty: IopsSeries = { t_s: resp.t_s.slice(), iops: { min: nulls(n), max: nulls(n), mean: nulls(n) }, source: "none" };
  const col = resp.kind === "bins" ? "ops" : resp.kind === "csv" ? "iops" : null;
  const f = col ? getField(resp, col) : undefined;
  if (!f || !f.mean.some((v) => v !== null)) return empty;
  const sc = (v: Num) => (v === null ? null : resp.kind === "bins" ? v / BIN_S : v);
  return { t_s: resp.t_s.slice(), iops: { min: f.min.map(sc), max: f.max.map(sc), mean: f.mean.map(sc) }, source: resp.kind === "bins" ? "bins_ops" : "csv_iops" };
}

// ---------------------------------------------------------------------------------------------------------------
// View 7: per-second latency bucket heat map

/** One one-second latency line of a .bins.jsonl file: buckets are [index, count] on the 8-per-octave µs grid. */
export interface SecLine {
  sec: number;
  ops: number;
  ns?: number;
  buckets: [number, number][];
}

export interface LatHeat {
  /** Second of each column. */
  secs: number[];
  /** Bucket index of each row, low to high (only the span the file uses). */
  rows: number[];
  /** share[col][row] = share of that second's I/Os in the bucket (0..1); a second with no I/Os is all null. */
  share: Num[][];
  /** I/Os per column (the sum of its bucket counts). */
  ops: number[];
  /** Per-second p50 and p99 from the bucket counts (upper bucket edge, µs); null when the second has no I/Os. */
  p50_us: Num[];
  p99_us: Num[];
}

const hiUs = (i: number) => Math.pow(2, (i + 1) / 8);

/** Time × latency-bucket shares from the one-second lines (bucket i spans 2^(i/8)..2^((i+1)/8) µs). */
export function latHeat(lines: SecLine[]): LatHeat {
  const sorted = [...lines].sort((a, b) => a.sec - b.sec);
  let lo = Infinity, hi = -Infinity;
  for (const l of sorted) for (const [i, c] of l.buckets) if (c > 0) { lo = Math.min(lo, i); hi = Math.max(hi, i); }
  const rows: number[] = [];
  if (Number.isFinite(lo)) for (let i = lo; i <= hi; i++) rows.push(i);
  const share: Num[][] = [], ops: number[] = [], p50: Num[] = [], p99: Num[] = [];
  for (const l of sorted) {
    const col = new Array(rows.length).fill(0) as number[];
    let tot = 0;
    for (const [i, c] of l.buckets) if (c > 0) { col[i - lo] += c; tot += c; }
    ops.push(tot);
    if (!tot) { share.push(col.map(() => null)); p50.push(null); p99.push(null); continue; }
    share.push(col.map((c) => c / tot));
    const pct = (p: number) => {
      let acc = 0;
      for (let r = 0; r < col.length; r++) { acc += col[r]; if (acc >= (p / 100) * tot) return hiUs(rows[r]); }
      return hiUs(rows[rows.length - 1]);
    };
    p50.push(pct(50));
    p99.push(pct(99));
  }
  return { secs: sorted.map((l) => l.sec), rows, share, ops, p50_us: p50, p99_us: p99 };
}

/** The one-second lines of a .bins.jsonl text (100 ms bin lines and unreadable lines are skipped). */
export function secLinesFromText(text: string): SecLine[] {
  const out: SecLine[] = [];
  for (const line of text.split("\n")) {
    if (!line.trim()) continue;
    let o: unknown;
    try { o = JSON.parse(line); } catch { continue; }
    if (!o || typeof o !== "object" || "bin" in o || !("sec" in o)) continue;
    const r = o as { sec: unknown; ops?: unknown; ns?: unknown; buckets?: unknown };
    const sec = toNum(r.sec);
    if (sec === null) continue;
    const buckets = Array.isArray(r.buckets)
      ? (r.buckets as unknown[]).filter((b): b is [number, number] => Array.isArray(b) && b.length === 2 && Number.isFinite(b[0]) && Number.isFinite(b[1]))
      : [];
    out.push({ sec, ops: toNum(r.ops) ?? 0, ns: toNum(r.ns) ?? undefined, buckets });
  }
  return out;
}

/**
 * The same lines from a `lines:"sec"` response, when the backend carries the bucket counts as numeric fields named
 * `bucket_<i>` (that second's count; a bucket of several seconds holds mean × per_bucket). Null when the response has
 * no such fields: the backend at this HEAD returns ops, lat_mean_us and inflight only.
 */
export function secLinesFromSeries(resp: SeriesResponse): SecLine[] | null {
  const bf = resp.fields.map((f) => ({ f, m: /^bucket_(\d+)$/.exec(f.name) })).filter((x) => x.m);
  if (!bf.length) return null;
  const ops = meanOf(resp, "ops");
  return resp.t_s.map((t, k) => {
    const w = resp.per_bucket[k] ?? 1;
    const buckets = bf
      .filter((x) => x.f.mean[k] !== null && (x.f.mean[k] as number) > 0)
      .map((x) => [Number(x.m![1]), (x.f.mean[k] as number) * w] as [number, number]);
    return { sec: Math.floor(t), ops: ops[k] !== null ? (ops[k] as number) * w : 0, buckets };
  });
}

// ---------------------------------------------------------------------------------------------------------------
// Shared helpers for drawing

/** Indices of the drawable runs of non-null values (a null splits the line). */
export function runsOf(v: Num[]): [number, number][] {
  const out: [number, number][] = [];
  let s = -1;
  for (let i = 0; i <= v.length; i++) {
    const ok = i < v.length && v[i] !== null;
    if (ok && s < 0) s = i;
    if (!ok && s >= 0) { out.push([s, i - 1]); s = -1; }
  }
  return out;
}

/** Zoom a [from, to] window by `factor` (<1 zooms in) around `at`, clamped to [lo, hi]. */
export function zoomWindow(w: [number, number], at: number, factor: number, lo: number, hi: number, minSpan = 0.5): [number, number] {
  const span = Math.min(hi - lo, Math.max(minSpan, (w[1] - w[0]) * factor));
  const f = (at - w[0]) / (w[1] - w[0] || 1);
  let a = at - span * f;
  a = Math.max(lo, Math.min(hi - span, a));
  return [a, a + span];
}

export function panWindow(w: [number, number], dt: number, lo: number, hi: number): [number, number] {
  const span = w[1] - w[0];
  const a = Math.max(lo, Math.min(hi - span, w[0] + dt));
  return [a, a + span];
}

/**
 * Axis ends taken from the data, for a Plot3D axis passed as explicit min/max. Linear: rounded out to a tenth of the
 * data's order of magnitude (25.85..36.85 °C gives 25..37; 2 054..3 104 MB/s with zero gives 0..3 200). `zero` starts the
 * axis at 0 (non-negative quantities); a log axis rounds out to whole decades and ignores values <= 0.
 */
export function axisExtent(values: Num[], opts: { log?: boolean; zero?: boolean; pad?: number } = {}): { min: number; max: number } {
  const v = values.filter((x): x is number => x !== null && Number.isFinite(x) && (!opts.log || x > 0));
  if (!v.length) return opts.log ? { min: 1, max: 10 } : { min: 0, max: 1 };
  const lo = Math.min(...v), hi = Math.max(...v);
  if (opts.pad !== undefined) {
    // Hug the data: its min..max plus `pad` of the span on each side (log axes pad in decades).
    if (opts.log) {
      const a = Math.log10(lo), b = Math.log10(hi), s = b - a || 1;
      return { min: Math.pow(10, a - opts.pad * s), max: Math.pow(10, b + opts.pad * s) };
    }
    const s = hi - lo || Math.abs(hi) || 1;
    return { min: lo - opts.pad * s, max: hi + opts.pad * s };
  }
  if (opts.log) {
    const min = Math.pow(10, Math.floor(Math.log10(lo)));
    const max = Math.pow(10, Math.ceil(Math.log10(hi)));
    return { min, max: max > min ? max : min * 10 };
  }
  const span = hi - lo || Math.abs(hi) || 1;
  const step = Math.pow(10, Math.floor(Math.log10(span)) - 1);
  const min = opts.zero && lo >= 0 ? 0 : Math.floor(lo / step) * step;
  let max = Math.ceil(hi / step) * step;
  if (max <= min) max = min + step;
  return { min, max };
}

/** Latency axis ticks for the heat map: the µs values inside the bucket-edge span [lo, hi] (bucket edge e is 2^(e/8) µs). */
export const LAT_TICKS_US = [10, 20, 50, 100, 200, 500, 1000, 2000, 5000, 10000, 20000, 50000, 100000, 200000, 500000, 1000000, 2000000, 5000000];
export function latTicksUs(lo: number, hi: number): number[] {
  return LAT_TICKS_US.filter((us) => {
    const e = Math.log2(us) * 8;
    return e >= lo - 1e-9 && e <= hi + 1e-9;
  });
}
export const latTickLabel = (us: number): string => (us >= 1000 ? `${us / 1000} ms` : `${us} µs`);

/** "Nice" tick values for a linear axis. */
export function niceTicks(lo: number, hi: number, count = 5): number[] {
  if (!(hi > lo)) return [lo];
  const raw = (hi - lo) / count;
  const mag = Math.pow(10, Math.floor(Math.log10(raw)));
  const step = [1, 2, 5, 10].map((m) => m * mag).find((s) => s >= raw) ?? 10 * mag;
  const out: number[] = [];
  for (let v = Math.ceil(lo / step) * step; v <= hi + step * 1e-9; v += step) out.push(+v.toPrecision(12));
  return out;
}
