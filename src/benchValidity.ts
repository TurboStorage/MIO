/**
 * Results-display helpers for the audit's UI fixes (F-3, F-10, F-11). Pure, no React, no imports, so the screens
 * can adopt them one at a time and `benchValidity.check.ts` can test them with plain node.
 * `verdict` is the only verdict implementation (the Rust copy, validity.rs, had no caller and was removed for RC-2).
 */

export type Verdict = "valid" | "valid-with-notes" | "noise-bound" | "too-few-ios" | "not-steady" | "host-limited" | "engine-fallback" | "partial" | "degraded" | "throttled" | "contaminated" | "no-result" | "buffered" | "quiet-unchecked";

const CONTAMINATED = ["cached_open_suspected", "quiet_gate_failed", "drive_not_quiet", "reads_may_be_synthetic", "collector_interference", "above_link_ceiling", "passthrough_not_overlapped"];
const THROTTLED = ["throttled", "link_downtrained"];
const HOST = ["host_limited", "worker_host_limited", "worker_cpu_over_90"];
const PARTIAL = ["stopped_partial", "partial_stopped", "stopped_early", "partial_fill", "replay_truncated", "floor_not_reached", "cache_cliff_reached", "not_recovered"];

/** `insideNoise`: the delta is inside the measured pass CV (the verdict id "noise-bound" is kept for saved data). */
export function verdict(flags: string[] | undefined, steady?: boolean | null, insideNoise = false): Verdict {
  const f = flags ?? [];
  const any = (set: string[]) => f.some((x) => set.includes(x));
  if (!hasResult(flags)) return "no-result";
  if (any(CONTAMINATED)) return "contaminated";
  if (any(THROTTLED)) return "throttled";
  if (f.includes("errors_tolerated") || f.includes("fio_job_error")) return "degraded";
  if (any(PARTIAL)) return "partial";
  if (f.includes("buffered_io")) return "buffered";
  if (f.includes("engine_fallback") || f.includes("ds_cpu_fallback")) return "engine-fallback";
  if (any(HOST)) return "host-limited";
  if (f.includes("quiet_gate_unchecked")) return "quiet-unchecked";
  if (steady === false) return "not-steady";
  if (f.includes("too_few_ios")) return "too-few-ios";
  if (insideNoise) return "noise-bound";
  return f.length ? "valid-with-notes" : "valid";
}

/** False when not one request completed: the row's speed and latency are not measurements and are shown as "no result". */
export const hasResult = (flags: string[] | undefined): boolean => !(flags ?? []).includes("no_io_completed");

/** A percentile for the results table: a dash when none was saved, "~" in front when too few requests lie beyond it. */
export function percentileText(us: number | null | undefined, ops: number, q: number, fmt: (us: number) => string): string {
  if (us == null || !(us > 0)) return "–";
  return tailValid(ops, q) ? fmt(us) : `~${fmt(us)}`;
}

/** Read or written GB of a row, or a dash when the count is missing or not one request completed. */
export function trafficGb(bytes: number | null | undefined, r: { flags?: string[]; ops_r: number; ops_w: number; mbps: number }): string {
  const none = !hasResult(r.flags) || (r.ops_r + r.ops_w === 0 && !(r.mbps > 0));
  return bytes == null || none ? "–" : (bytes / 1e9).toFixed(3);
}

/** A row without a result, or a contaminated or throttled one, is never ranked or used as "best". */
export const rankable = (v: Verdict): boolean => v !== "no-result" && v !== "contaminated" && v !== "throttled" && v !== "partial" && v !== "degraded";

/** Badge level for the UI: ok = no badge, info = notes, warn = read with care, err = do not quote. */
export function badgeLevel(v: Verdict): "ok" | "info" | "warn" | "err" {
  switch (v) {
    case "valid":
      return "ok";
    case "valid-with-notes":
      return "info";
    case "no-result":
    case "contaminated":
    case "throttled":
      return "err";
    case "partial":
    case "degraded":
      return "warn";
    default:
      return "warn";
  }
}

const FLAG_TEXT: Record<string, string> = {
  host_limited: "Fewer I/Os in flight than requested (MapIO's own view): the host side held requests back.",
  worker_host_limited: "At least one worker kept under 90% of its requested queue depth.",
  worker_cpu_over_90: "A worker used over 90% of a CPU: the test may be CPU-bound, not drive-bound.",
  cpu_not_measured: "Worker CPU time could not be read.",
  passes_over_5pct_apart: "Measured passes differ by more than 5%; compare the individual pass speeds.",
  too_few_ios: "Some percentiles have fewer I/Os than they need to be meaningful.",
  series_not_saved: "This pass ran longer than about 2 hours, so its in-memory speed series keeps coarser points, and its full 100 ms series file could not be written (the reason is in series_not_saved). Totals, latency and the headline are unaffected.",
  series_late: "Some bytes reached the timeline after their part was saved. They are counted in the series tail, never lost; report this as a bug.",
  timeline_clamped: "Older result: this replay ran past its in-memory timeline, so its last series point held the rest. Totals, latency and the replay counts were unaffected. Runs since 2026-12-01 have no timeline limit.",
  stopped_partial: "Stopped by you during this test: it holds what was measured up to the stop (a shorter window or fewer passes than set). Kept, never thrown away; read it as partial.",
  floor_not_reached: "Invalid under the burst protocol: this test ended (a Stop, a cache cliff or the runaway backstop) before it reached the I/O count or bytes you set, so its window holds fewer than you asked for. The row is kept and never ranked, the run went on with its later rows, and the run is marked partial.",
  cache_cliff_reached: "This write test ended at a cache cliff: its write rate fell under the cliff share of its own best rate for the confirm span (the drive's fast cache gave out). The row holds what was measured up to and just after the cliff; the run record has the bytes written at the cliff and the rate after it. Kept, never ranked as a clean window, and the run is marked partial. The next write test waits for a recovery idle first.",
  cliff_host_stall_skipped: "Some 100 ms bins were skipped by the cache-cliff detector because the host was stalled (system CPU over the stall line, host_stall_cpu_pct). Those bins neither confirmed nor reset a cliff; the drive's rate in them is still in the series. The run record counts them (host_stall_bins).",
  not_recovered: "After a recovery idle this write test ramped to a rate far under the earlier settled rate of the same shape (the cache had not come back), so it ran its minimum window only. Kept, never ranked as a clean window, and the run is marked partial.",
  write_byte_cap_reached: "This write test reached the runaway backstop you set (a multiple of the rate its own ramp settled at, over its own window; off unless set) and ended there: the drive wrote far faster than its ramp.",
  l3_oversubscribed: "More workers than CPUs in the chosen cache domain: workers shared CPUs.",
  exclusive_is_lock_state: "Raw disk: no volumes were on the disk when the run started and nothing was held open, so other programs could still have used it during the run.",
  raw_target_held_offline: "Raw disk: the disk was offline when the run started and when it ended (it was not watched in between), so Windows most likely did not mount a volume on it. Other programs could still have opened it raw.",
  raw_target_hold_moved: "Raw disk: at the end of the run the disk with this serial was at a different disk number than where MapIO held it offline, so MapIO did not touch it. It may still be offline: set it online in Disk Management or restart Windows.",
  disk_left_offline_format: "Raw disk: MapIO left the disk offline after a secure erase that may have changed its sector size, and it was not verified. Do not set it online or restart Windows: run the Verify and bring online button in the Drives view, or mapio-bench format-check (MapIO's check is required).",
  disk_left_offline_sanitize: "Raw disk: MapIO left the disk offline after a Sanitize that may have run, and the drive's state was not verified. Do not set it online or restart Windows: run the Verify and bring online button in the Drives view, or mapio-bench format-check (MapIO's check, including the Sanitize Status log, is required).",
  raw_target_hold_moved_format: "Raw disk: at the end of the run the disk with this serial was at a different disk number, and a secure erase may have changed its sector size. MapIO did not touch it; do not set it online: run the Verify and bring online button in the Drives view, or mapio-bench format-check.",
  raw_target_hold_moved_sanitize: "Raw disk: at the end of the run the disk with this serial was at a different disk number, and a Sanitize may have run. MapIO did not touch it; do not set it online: run the Verify and bring online button in the Drives view, or mapio-bench format-check (MapIO's check, including the Sanitize Status log).",
  disk_left_offline: "Raw disk: MapIO set the disk offline for the run and could not bring it back online afterwards. It stays offline until you set it online in Disk Management (or Set-Disk -IsOffline $false) or restart Windows (the offline is not persistent).",
  raw_target_hold_lost_format: "Raw disk: a secure erase was sent during this run and the disk was online (or gone) when the run ended. Whether it was held offline says nothing about its state: MapIO's check (rescan, serial, sector size) decides it; if MapIO reports the check failed, run the Verify and bring online button in the Drives view, or mapio-bench format-check. Do not set it online yourself.",
  raw_target_hold_lost_sanitize: "Raw disk: a Sanitize was sent during this run and the disk was online (or gone) when the run ended. MapIO's check (including the Sanitize Status log) decides its state; run the Verify and bring online button in the Drives view, or mapio-bench format-check if MapIO reports it failed. Do not set it online yourself.",
  raw_target_hold_lost: "Raw disk: the disk was not offline when the run ended (it was online again, or no longer there), so it may not have been held offline for the whole run.",
  raw_target_hold_kept: "Raw disk (Linux): a benchmark worker's I/O could not be confirmed finished, so MapIO kept its exclusive hold on the device instead of releasing it. Restart MapIO to release the device.",
  raw_read_volumes_unchecked: "Raw disk, read-only: MapIO did not check for volumes on the disk, so Windows or other programs may have been using it during the test.",
  passthrough_not_overlapped: "Pass-through I/O is not overlapped on Windows: more than one outstanding I/O runs one at a time",
  passthrough_windows_serialized: "Windows passthrough at depth above 1: the Windows SCSI pass-through path serializes these commands (about 30k IOPS on a test NVMe drive at any thread/queue split, against 280k native), so the number is a limit of the Windows path, not of the drive or MapIO.",
  cached_open_suspected: "Another program had the test file open with caching: results can be far too low.",
  reads_may_be_synthetic: "Raw reads were not verified as filled; unwritten or trimmed blocks may return synthetic data.",
  qd_not_evaluated: "Outstanding I/Os were not judged for this test type.",
  buffers_leaked: "A worker's I/O buffers were kept (not freed) because the kernel could not confirm its requests finished. Results are unaffected; restart MapIO to free the memory.",
  existing_file_fill_unverified: "Existing file: MapIO did not fill it and cannot tell whether every byte was ever written. Unwritten or sparse parts read zeros without touching the flash, so reads can be too fast.",
  existing_file_sparse_or_compressed: "Existing file: it is sparse, compressed, or not fully allocated, so part of it is not on the drive.",
  existing_file_valid_data_short: "Existing file: its valid data length is shorter than its size, so the tail reads zeros without touching the drive.",
  existing_file_valid_data_unknown: "Existing file: MapIO could not read which parts were ever written (valid data length or unwritten extents), so a never-written tail cannot be ruled out whatever was declared.",
  existing_file_changed_during_run: "Existing file: its size or write time changed during the run: another program wrote to it or replaced it.",
  reads_of_trimmed_blocks: "TRIM in the mix: some reads hit blocks trimmed since their last write (count in the row's trim record). They read what the OS returns for a deallocated range (zeros on Linux; on Windows the old data, zeros, ones or a mix, per Microsoft), not written data, so they can be faster than reads of written blocks.",
  earlier_trims_untracked: "An earlier row of this run trimmed part of the test file; those blocks are not tracked by this row, so its count of reads of trimmed blocks may be low.",
  file_preconditioned: "An SPRandom preconditioning pass rewrote the test file before this read: it read what that pass wrote, not what was there.",
  engine_fallback: "The row ran on a different I/O engine than the one requested.",
  throttled: "The drive's thermal counters moved during the test (time at or above its warning temperature, or thermal-management transitions), or its temperature reached its warning threshold: the drive may have slowed itself to cool down.",
  link_downtrained: "The PCIe link was at the drive's full speed and width when the measured passes started and below it when they ended: it dropped during the test. (On Windows, whether the OS updates these link values after start-up is not yet verified, so a drop may go unseen.)",
  above_link_ceiling: "The measured rate is above what the drive's link can carry (its PCIe or USB line rate after encoding, from the link the row recorded), so these bytes were most likely served from a cache or from RAM, not from the drive. Read it as invalid for the drive: it is never ranked.",
  link_below_capable: "The PCIe link ran below the speed or width the drive is capable of for the whole test, usually the slot's or the board's limit. Results are valid for this slot, not for the drive at its best.",
  throttle_unchecked: "MapIO could not judge thermal throttling for this test: it needs the drive's warning and critical temperature thresholds and its warning-temperature time counter (NVMe log 02h) at both ends. On Linux the log is not read yet; on Windows the drive or its driver did not answer or reports no thresholds. Even when checked, a throttle shorter than a minute or below the warning temperature is not seen.",
  drive_not_quiet: "After an erase or TRIM the drive did not go quiet before the time limit, or nothing could be read that shows its background work. This result may include that work.",
  quiet_gate_failed: "The machine was not idle when the test started.",
  quiet_gate_unchecked: "MapIO could not read the counters that show whether the machine and the drive were idle, so other programs may have been using the drive during this test.",
  no_io_completed: "No result: not one request completed in the measured time. The zeros in this row are not measurements.",
  latency_not_measured: "This run counted requests and bytes only (lean accounting), so no latency was measured.",
  buffered_io: "Buffered run: the operating system's file cache was in the path, so reads can come from RAM and writes can end in RAM. The numbers describe the system with its cache, not the drive. Turn on unbuffered (direct) I/O to measure the drive.",
  ds_cpu_fallback: "DirectStorage fell back to CPU decompression instead of GPU decompression.",
  ds_bypassio_off: "Windows BypassIO is disabled or partially supported on this volume (check filter drivers).",
  ds_ram_disk: "RAM-disk target: proves correctness only, not real storage speed or BypassIO.",
  partial_stopped: "Stopped early: partial results were kept.",
  collector_interference: "The Linux collector was told to stop tracing, but another desktop asked it to trace during the run (it may have traced), or the link to it was lost: the run may have paid for file tracing.",
  errors_tolerated: "Some requests failed and the row kept going because it ran under an error budget. The failed requests are in the row's failed-request list and the run's error log; read this row as degraded, never as a headline.",
  fio_job_error: "fio reported a nonzero job error. Its retained I/O totals are partial or degraded and are excluded from comparison ranks.",
  replay_truncated: "This replay ended before its trace did (stopped, failed, or at a cap you set): fewer requests were issued than the trace holds. The counts are in the row's replay record.",
  replay_untimed: "The replayed trace has no request times (fio iolog v2), so its requests ran back to back and latency is submit-to-completion, not from an intended time.",
  single_pass_exploratory: "Drive profile with one fill pass: there is no second fill to compare against, so read it as exploratory, not as the drive's settled behaviour.",
  thermal_unavailable: "Drive profile: no temperature reading was taken during the profile, so throttling cannot be ruled in or out.",
  stopped_early: "Drive profile stopped before its plan finished (by you or by a stop rule): the curves hold what was measured up to the stop.",
  write_bytes_mismatch: "Drive profile: the drive's own written-bytes counter moved more than 2% away from what MapIO issued, so some writes may not have reached the drive (or the drive wrote extra).",
  qd_not_applied: "Drive profile: by Little's law (IOPS x average latency) the median requests in flight stayed under 90% of the queue depth asked for, so the drive did not see that depth.",
  state_unknown: "Drive profile: the drive's start state (fresh, filled, trimmed) was not measured, so the fill curves may depend on what was on the drive before.",
  state_declared: "Drive profile: the start state shown was declared by you, not measured by MapIO.",
  partial_fill: "Drive profile: the plan wrote less than the whole drive (a byte budget or a free-space limit), so a cache or slowdown past that point is not seen.",
  drain_timeout: "Drive profile: the outstanding writes did not finish draining within the time allowed at the end of a fill, so the last seconds may undercount.",
  trim_failed: "Drive profile: the TRIM between fills was attempted and failed, so the second fill started on a drive that was not freed.",
  trim_unsynced: "Drive profile: the TRIM ran, but the sync before it did not finish, so the freed space may not have been committed before the next fill.",
  collector_unchecked: "The Linux collector was not told to stop tracing for this run (tracking_active was set, live tracking kept on, or the caller did not ask): file tracing may have been running.",
};

/**
 * The note for a run whose I/O buffers were kept: a stopped run has no error text to carry it, so the UI reads the run's
 * `buffers_leaked` field. Empty when the run did not leak, or when its own error text already says it (a failed run).
 */
export function leakNote(run: { buffers_leaked?: boolean; error?: string | null } | null | undefined): string {
  if (!run?.buffers_leaked) return "";
  if (run.error && /restart MapIO/i.test(run.error)) return "";
  return FLAG_TEXT.buffers_leaked;
}

/** One line per flag, for hover text. Unknown flags are shown by name, never dropped. */
export const flagLines = (flags: string[] | undefined): string[] => (flags ?? []).map((f) => FLAG_TEXT[f] ?? `Flag: ${f}`);

/** Extra CSV columns that carry the validity information the table hides (append to the existing header row). */
export const CSV_VALIDITY_HEADERS = ["verdict", "flags", "passes", "median_MBps", "min_MBps", "max_MBps", "too_few_ios"];

interface RowLike {
  flags?: string[];
  steady?: boolean | null;
  passes?: number;
  median_mbps?: number;
  min_mbps?: number;
  max_mbps?: number;
  too_few_ios?: string[];
}
const mb = (v: number | undefined) => (typeof v === "number" ? (v / 1e6).toFixed(2) : "");

export function csvValidityCells(r: RowLike): (string | number)[] {
  return [verdict(r.flags, r.steady), (r.flags ?? []).join(";"), r.passes ?? "", mb(r.median_mbps), mb(r.min_mbps), mb(r.max_mbps), (r.too_few_ios ?? []).join(";")];
}

/**
 * The 7, 8 and 9 nines (DiskSpd's depth), next to p99.9999 in the results table and CSV. `field` is the BenchResult key;
 * a record saved before they existed carries 0 there, which the table shows as "-".
 */
export const DEEP_TAILS = [
  { name: "p99.99999", q: 0.9999999, field: "p9999999_us" },
  { name: "p99.999999", q: 0.99999999, field: "p99999999_us" },
  { name: "p99.9999999", q: 0.999999999, field: "p999999999_us" },
] as const;

/**
 * I/Os a percentile needs: 10 / (1 - q), the integer thresholds of stats.rs PCT_NEEDS. Rounded from the decimal 1 - q
 * (to 6 significant digits): at 8 and 9 nines the float 1 - q carries enough error to move 10 / (1 - q) by several units.
 */
export const tailNeed = (q: number): number => Math.round(10 / Number((1 - q).toPrecision(6)));

/** Tail percentiles are shown only with at least 10 requests beyond them (n >= 10 / (1 - q)). */
export const tailValid = (ops: number, q: number): boolean => ops >= tailNeed(q);

/** What defines a row beyond its shape: a paced or think-time row, a flushed one, a steady-state one, a turnaround clock. */
type PairExtras = { refill_pct?: number | null; trim_mix?: unknown | null; size_mix?: unknown | null; burst?: number | null; arrival?: string | null; rate_iops?: number | null; rate_mbps?: number | null; think_us?: number | null; flush?: boolean; steady?: boolean | null; submit_lat_avg_us?: number | null; lat_stamp?: string; test_spec?: { dist?: string | null; range_mb?: number | null; offset_mb?: number | null; fsync_every?: number | null; align?: number | null } | null };
type PairShape = { seq: boolean; bs: number; qd: number; threads: number; read_pct: number } & PairExtras;

/**
 * Key two results can be paired on across runs: the test's definition, never its name or its position. Rows that differ
 * in pacing/think time (they carry a submit-time view), flush, steady-state measurement or the turnaround clock are
 * different tests and do not pair with a plain row of the same shape.
 */
export function pairKey(r: PairShape): string {
  let k = `${r.seq ? "seq" : "rnd"}|${r.bs}|${r.qd}|${Math.max(1, r.threads)}|${r.read_pct}`;
  if (r.flush) k += "|flush";
  if (r.steady != null) k += "|steady";
  if (r.rate_iops) k += `|rate${r.rate_iops}iops`;
  if (r.rate_mbps) k += `|rate${r.rate_mbps}mbps`;
  if (r.think_us) k += `|think${r.think_us}`;
  if (r.arrival === "poisson") k += "|poisson";
  if (r.refill_pct) k += `|refill${r.refill_pct}`;
  if (r.trim_mix) k += "|trimmix";
  if (r.size_mix) k += "|sizemix";
  if (r.burst) k += `|burst${r.burst}`;
  if (r.submit_lat_avg_us != null && !r.rate_iops && !r.rate_mbps && !r.think_us) k += "|paced";
  if (r.lat_stamp === "turnaround") k += "|turnaround";
  if (r.test_spec) {
    const s = r.test_spec;
    k += `|spec:${s.dist ?? "default"}:${s.range_mb ?? "default"}:${s.offset_mb ?? "default"}:${s.fsync_every ?? "default"}:${s.align ?? "default"}`;
  }
  return k;
}

/** Pairs each result of A with the result of B that has the same definition (first match); no match = no pair. */
export function pairResults<T extends PairShape>(a: T[], b: T[]): { a: T; b: T }[] {
  const out: { a: T; b: T }[] = [];
  const count = (rows: T[]) => {
    const counts = new Map<string, number>();
    for (const row of rows) counts.set(pairKey(row), (counts.get(pairKey(row)) ?? 0) + 1);
    return counts;
  };
  const aCounts = count(a);
  const bCounts = count(b);
  for (const ra of a) {
    const k = pairKey(ra);
    if (aCounts.get(k) !== 1 || bCounts.get(k) !== 1) continue;
    const rb = b.find((candidate) => pairKey(candidate) === k);
    if (rb) out.push({ a: ra, b: rb });
  }
  return out;
}

/** Load axis for "latency vs load": each run is scaled by its OWN peak IOPS, never by another run's. */
export function loadPct(iops: number, ownPeakIops: number): number {
  return ownPeakIops > 0 ? (iops / ownPeakIops) * 100 : 0;
}

/** Percent change B vs A on medians when both are known, else on the headline; null when A is not positive. */
export function deltaPct(a: { mbps: number; median_mbps?: number }, b: { mbps: number; median_mbps?: number }): { pct: number; basis: "median" | "headline" } | null {
  const both = a.median_mbps != null && b.median_mbps != null;
  const x = both ? (a.median_mbps as number) : a.mbps;
  const y = both ? (b.median_mbps as number) : b.mbps;
  return x > 0 ? { pct: ((y - x) / x) * 100, basis: both ? "median" : "headline" } : null;
}

/**
 * Run-to-run spread ("pass CV") of a compared pair, in percent: the larger pass-to-pass CV of the two results, from the runs that
 * measured one (two or more passes). null when neither did: the spread is then unknown, not zero and not a fixed 2%.
 */
export function deltaNoisePct(a: { pass_cv?: number | null; passes?: number }, b: { pass_cv?: number | null; passes?: number }): number | null {
  const cvs = [a, b].filter((r) => (r.passes ?? 1) >= 2 && r.pass_cv != null).map((r) => r.pass_cv as number);
  return cvs.length ? Math.round(Math.max(...cvs) * 1e8) / 1e6 : null;
}

/** Whether a delta (percent) is inside the measured pass CV; never true when none was measured. */
export const deltaWithinNoise = (pct: number, noise: number | null): boolean => noise != null && Math.abs(pct) <= noise;

/** A burst run is partial when any of its rows ended below a floor it named (`partial_rows`, saved by the engine). */
export function runPartialNote(run: { partial_rows?: string[] } | null | undefined): string {
  const rows = run?.partial_rows ?? [];
  if (rows.length === 0) return "";
  const shown = rows.slice(0, 3).join(", ") + (rows.length > 3 ? `, and ${rows.length - 3} more` : "");
  return `Partial run: ${rows.length} test${rows.length === 1 ? "" : "s"} (${shown}) ended below the burst protocol's I/O, byte or window floor. They are kept, marked invalid and never ranked; the run continued with the later tests.`;
}
