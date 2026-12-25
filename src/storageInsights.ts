import { BENCHMARKS } from "./benchmarks/index";
import type { Row } from "./benchProfile";
import type { BenchResult, BenchRun, BenchTest } from "./types";
import { verdict } from "./benchValidity";
import { median } from "./median";
import { engineUsed } from "./engineUsed";

export interface InsightFinding {
  id: string;
  level: "info" | "warn" | "error";
  title: string;
  evidence: string[];
  counterEvidence: string[];
  nextProbe: string;
}

export interface FingerprintDimension {
  id: string;
  label: string;
  covered: boolean;
  evidence: string;
}

export interface DriftAssessment {
  status: "unavailable" | "insufficient" | "within_baseline" | "changed";
  message: string;
  sampleCount: number;
  baselineMedian: number | null;
  deltaPct: number | null;
}

const finite = (value: unknown): value is number => typeof value === "number" && Number.isFinite(value);
const readPct = (result: BenchResult) => result.read_pct ?? result.test_spec?.read_pct ?? 0;
const flagsOf = (result: BenchResult) => (result.flags ?? []).map((flag) => String(flag).toLowerCase());

export function diagnoseRun(run: BenchRun): InsightFinding[] {
  if (run.fixture_only) return [{ id: "fixture", level: "info", title: "Synthetic fixture run", evidence: ["This run is explicitly marked fixture-only."], counterEvidence: [], nextProbe: "Select a real MapIO run before interpreting storage behavior." }];
  const findings: InsightFinding[] = [];
  const outcome = `${run.outcome ?? ""} ${run.status ?? ""} ${run.error ?? ""}`.toLowerCase();
  if (outcome.includes("partial") || outcome.includes("interrupt") || outcome.includes("stop") || outcome.includes("fail")) {
    findings.push({ id: "incomplete", level: "warn", title: "Run is incomplete", evidence: [run.outcome_reason || run.error || run.outcome || run.status || "The run did not record a complete outcome."], counterEvidence: [], nextProbe: "Repeat only after reviewing the stop reason and confirming the same target and workload state." });
  }

  const allFlags = new Set(run.results.flatMap(flagsOf));
  const throttled = allFlags.has("throttled") || run.results.some((r) =>
    (["tmt1_count", "tmt2_count", "tmt1_s", "tmt2_s"] as const).some((key) => {
      const start = r.thermal_start?.[key], end = r.thermal_end?.[key];
      return finite(start) && finite(end) && end > start;
    })
  );
  if (throttled) findings.push({ id: "thermal", level: "warn", title: "Thermal throttling was recorded", evidence: ["A row flag or thermal snapshot reports a throttle event."], counterEvidence: ["A temperature rise by itself is not used as proof of throttling."], nextProbe: "Compare a repeated run after a documented idle settle interval and inspect the drive throttle counters." });
  else if (allFlags.has("throttle_unchecked")) findings.push({ id: "thermal-unknown", level: "info", title: "Thermal throttling could not be checked", evidence: ["The device did not provide a usable throttle state for this run."], counterEvidence: [], nextProbe: "Keep this run in an unchecked-thermal cohort; use an independently supported device telemetry source." });

  const drops = run.results.filter((r) => r.cache_drop || (r.changepoints?.length ?? 0) > 0);
  if (drops.length) findings.push({ id: "transition", level: "info", title: "A time-series transition was detected", evidence: drops.map((r) => `${r.name}: ${r.cache_drop ? `sustained drop at ${r.cache_drop.at_s.toFixed(1)} s` : `${r.changepoints?.length} level change(s)`}`), counterEvidence: ["A throughput change does not identify SLC exhaustion, garbage collection, or another physical cause."], nextProbe: "Repeat the same row with a different seed and randomized order; compare temperature and device-write telemetry." });

  const queueLimited = run.results.filter((r) => {
    const requested = r.total_oio ?? (r.qd * Math.max(1, r.threads));
    return requested >= 4 && finite(r.qd_device) && r.qd_device < requested * 0.65;
  });
  if (queueLimited.length) findings.push({ id: "queue-underfill", level: "warn", title: "Requested queue depth was not sustained", evidence: queueLimited.map((r) => `${r.name}: requested ${r.total_oio ?? r.qd * Math.max(1, r.threads)}, achieved ${(r.qd_device ?? 0).toFixed(1)} by Little's law`), counterEvidence: queueLimited.some((r) => (r.qd_host_held ?? 0) > 0) ? ["Some requests were host-held; device underfill may be in the host issue path."] : [], nextProbe: "Check per-worker QD, CPU use, engine flags, and host-held queue depth before attributing the ceiling to the drive." });

  const hostBusy = run.results.filter((r) => {
    const workerPeak = Math.max(0, ...(r.workers ?? []).map((w) => w.cpu_pct ?? 0));
    const sys = (r.sys_cpu_pct ?? []).filter(finite);
    const sysAvg = sys.length ? sys.reduce((a, b) => a + b, 0) / sys.length : 0;
    return workerPeak >= 90 || sysAvg >= 90;
  });
  if (hostBusy.length) findings.push({ id: "host-pressure", level: "warn", title: "Host CPU may limit these rows", evidence: hostBusy.map((r) => `${r.name}: worker peak ${Math.max(0, ...(r.workers ?? []).map((w) => w.cpu_pct ?? 0)).toFixed(0)}%`), counterEvidence: ["CPU use is an attribution clue, not proof that the drive had spare capacity."], nextProbe: "Repeat with an engine calibration and a lower worker count; inspect queue fill and system activity over the full interval." });

  const badVerify = run.results.filter((r) => r.verify && r.verify.mismatches > 0);
  if (badVerify.length) findings.push({ id: "integrity", level: "error", title: "Data verification reported mismatches", evidence: badVerify.map((r) => `${r.name}: ${r.verify?.mismatches ?? 0} mismatch(es); first: ${r.verify?.first_mismatch ?? "not recorded"}`), counterEvidence: [], nextProbe: "Stop performance comparisons for this target until the first mismatch, error log, and target state are investigated." });
  const failures = run.results.filter((r) => (r.errors_tolerated ?? 0) > 0 || (r.failed_requests?.length ?? 0) > 0);
  if (failures.length) findings.push({ id: "io-errors", level: "error", title: "I/O failures were recorded", evidence: failures.map((r) => `${r.name}: ${r.errors_tolerated ?? 0} tolerated failure(s), ${r.failed_requests?.length ?? 0} recent failure detail(s)`), counterEvidence: [], nextProbe: "Exclude affected rows from rankings and resolve the OS error before rerunning." });

  const serialized = run.results.filter((r) => flagsOf(r).includes("passthrough_not_overlapped") || (r.passthrough_issue?.pending ?? 0) > 0);
  if (serialized.length) findings.push({ id: "serialized-path", level: "warn", title: "Pass-through requests did not overlap as intended", evidence: serialized.map((r) => `${r.name}: ${r.passthrough_issue?.pending ?? "flagged"} issue(s) remained pending at measurement.`), counterEvidence: ["This identifies a pass-through path limitation; it does not describe the native IOCP/io_uring path."], nextProbe: "Do not headline the row as device-ceiling scaling; compare against the native asynchronous engine separately." });

  const unknownThermal = run.results.some((r) => r.thermal_start == null || r.thermal_end == null);
  if (unknownThermal && !throttled && !allFlags.has("throttle_unchecked")) findings.push({ id: "coverage", level: "info", title: "Some diagnostic channels are missing", evidence: ["At least one row lacks start/end thermal snapshots."], counterEvidence: [], nextProbe: "Treat absent telemetry as unknown and keep it visible in the reproduction capsule." });
  if (!findings.length) findings.push({ id: "no-signal", level: "info", title: "No diagnostic signal found in saved evidence", evidence: ["The available flags and counters did not trigger a specific explanation."], counterEvidence: ["This is not proof that the drive or host was unconstrained."], nextProbe: "Use the behavior fingerprint and compare repeated, workload-matched runs before drawing a conclusion." });
  return findings;
}

export function driveFingerprint(run: BenchRun, history: BenchRun[]): FingerprintDimension[] {
  const identity = /^[0-9a-f]{12}$/i.test(run.drive_serial_hash ?? "") ? run.drive_serial_hash : undefined;
  const cohort = identity ? history.filter((candidate) => candidate.drive_serial_hash === identity && candidate.drive_model === run.drive_model && candidate.drive_bus === run.drive_bus && candidate.fixture_only !== true) : [run];
  const results = cohort.flatMap((candidate) => candidate.results.map((result) => ({ candidate, result })));
  const measured = (predicate: (result: BenchResult) => boolean) => results.filter(({ result }) => predicate(result));
  const peak = (rows: { result: BenchResult }[]) => rows.length ? Math.max(...rows.map(({ result }) => result.mbps)) : null;
  const writeRows = measured((result) => readPct(result) < 50);
  const reads = measured((result) => readPct(result) >= 50);
  const locality = measured((result) => finite(result.test_spec?.range_mb));
  const qos = measured((result) => finite(result.rate_iops) || finite(result.rate_mbps));
  const recovery = results.filter(({ candidate }) => /recovery|idle/i.test(candidate.label));
  const telemetry = results.filter(({ result }) => result.telemetry != null || result.thermal_start != null || result.thermal_end != null);
  const sustained = writeRows.filter(({ result }) => result.steady_state != null || result.steady != null);
  const writePeak = peak(writeRows);
  const readPeak = peak(reads);
  const identityNote = identity ? `${cohort.length} saved run(s) share the same hashed device identity.` : "Stable serial hash is unavailable; this is only the selected run, not a verified device history.";
  return [
    { id: "burst", label: "Burst response", covered: reads.length > 0 || writeRows.length > 0, evidence: `Read peak ${readPeak == null ? "—" : `${(readPeak / 1e6).toFixed(1)} MB/s`}; write peak ${writePeak == null ? "—" : `${(writePeak / 1e6).toFixed(1)} MB/s`} across ${reads.length + writeRows.length} row(s). This is observed coverage, not a single comparable score.` },
    { id: "sustained", label: "Sustained writes", covered: sustained.length > 0, evidence: sustained.length ? `${sustained.length} write row(s) include steady-state evidence.` : "No write row in this device history records a steady-state verdict." },
    { id: "tail-qos", label: "Tail / offered-load QoS", covered: qos.length > 0, evidence: qos.length ? `${qos.length} paced row(s) can contribute an offered-load latency point.` : "No rate-capped row is recorded for this device." },
    { id: "locality", label: "Read locality", covered: locality.length > 0, evidence: locality.length ? `${locality.length} row(s) record an explicit active range.` : "No active-range sweep is recorded. The locality fingerprint measures 64 MiB–4 GiB windows." },
    { id: "recovery", label: "Post-load recovery", covered: recovery.length > 0, evidence: recovery.length ? `${recovery.length} run(s) have recovery/idle in the workflow label.` : "No recovery or idle-recovery workflow is recorded." },
    { id: "device-state", label: "Thermal / device telemetry", covered: telemetry.length > 0, evidence: `${telemetry.length} row(s) include thermal or device telemetry; missing values remain unknown. ${identityNote}` },
  ];
}

type WorkloadShape = Pick<BenchTest, "bs" | "seq" | "read_pct" | "qd" | "threads" | "rate_iops" | "rate_mbps" | "arrival" | "dist" | "range_mb" | "flush" | "fsync_every">;

function resultShape(result: BenchResult): Partial<WorkloadShape> {
  const spec = result.test_spec ?? {};
  return {
    bs: result.bs, seq: result.seq, read_pct: result.read_pct, qd: result.qd, threads: result.threads,
    rate_iops: result.rate_iops ?? spec.rate_iops ?? undefined,
    rate_mbps: result.rate_mbps ?? spec.rate_mbps ?? undefined,
    arrival: result.arrival ?? spec.arrival ?? undefined,
    dist: spec.dist ?? undefined,
    range_mb: spec.range_mb ?? undefined,
    flush: result.flush ?? spec.flush ?? undefined,
    fsync_every: spec.fsync_every ?? undefined,
  };
}

function profileShape(row: Row): Partial<WorkloadShape> {
  return {
    bs: row.bs, seq: row.seq, read_pct: row.read, qd: row.qd, threads: row.threads,
    rate_iops: row.rate_iops, rate_mbps: row.rate_mbps, arrival: row.arrival, dist: row.dist,
    range_mb: row.range_mb, flush: row.flush, fsync_every: row.fsync_every,
  };
}

const dimensions: (keyof WorkloadShape)[] = ["bs", "seq", "read_pct", "qd", "threads", "rate_iops", "rate_mbps", "arrival", "dist", "range_mb", "flush", "fsync_every"];
const dimensionLabel: Record<keyof WorkloadShape, string> = { bs: "block size", seq: "access pattern", read_pct: "read/write mix", qd: "queue depth", threads: "worker count", rate_iops: "offered IOPS", rate_mbps: "offered bandwidth", arrival: "arrival process", dist: "address distribution", range_mb: "active range", flush: "per-write sync", fsync_every: "sync cadence" };

export interface ProfileMatch {
  id: string;
  name: string;
  lane: string;
  score: number;
  matched: string[];
  different: string[];
  unknown: string[];
  summary: string;
}

export function profileFidelity(result: BenchResult): ProfileMatch[] {
  const actual = resultShape(result);
  return BENCHMARKS.filter((profile) => profile.lane !== "custom").map((profile) => {
    const candidates = profile.rows.map((row) => ({ row, shape: profileShape(row) }));
    const ranked = candidates.map(({ row, shape }) => {
      const matched: string[] = [];
      const different: string[] = [];
      const unknown: string[] = [];
      for (const key of dimensions) {
        const a = actual[key];
        const b = shape[key];
        if (a == null && b == null) continue;
        if (a == null || b == null) { unknown.push(dimensionLabel[key]); continue; }
        (a === b ? matched : different).push(dimensionLabel[key]);
      }
      const considered = matched.length + different.length;
      return { row, matched, different, unknown, score: considered ? matched.length / considered : 0 };
    }).sort((a, b) => b.score - a.score || b.matched.length - a.matched.length)[0];
    return { id: profile.id, name: profile.name, lane: profile.lane, score: ranked?.score ?? 0, matched: ranked?.matched ?? [], different: ranked?.different ?? [], unknown: ranked?.unknown ?? [], summary: profile.summary };
  }).sort((a, b) => b.score - a.score || b.matched.length - a.matched.length).slice(0, 5);
}

function manifestStateValue(run: BenchRun, key: string): string | number | null {
  const value = run.manifest?.[key];
  return value && typeof value === "object" && "value" in value ? value.value as string | number | null : null;
}

function driftShape(run: BenchRun, result: BenchResult) {
  const shape = resultShape(result);
  return JSON.stringify({
    ...shape,
    engine: result.engine ?? manifestStateValue(run, "engine") ?? run.io_engine ?? result.test_spec?.engine ?? null,
    unbuffered: run.unbuffered ?? null,
    write_through: run.write_through ?? null,
    tracking_active: run.tracking_active ?? null,
    os_build: run.os_build ?? null,
    size_mb: run.size_mb, secs: run.secs, repeat: run.repeat ?? 1,
    pattern: run.pattern ?? null, headline: run.headline_policy ?? null,
    target_mode: manifestValue(run, "target_mode"), spec: result.test_spec ?? null,
    speed_basis: result.median_mbps != null ? "median" : "headline",
  });
}

function driftEligible(result: BenchResult): boolean {
  const state = verdict(result.flags, result.steady);
  const excluded = new Set(["errors_tolerated", "stopped_partial", "partial_stopped", "stopped_early", "replay_truncated", "existing_file_fill_unverified", "existing_file_sparse_or_compressed", "existing_file_valid_data_short", "existing_file_valid_data_unknown", "existing_file_changed_during_run", "reads_of_trimmed_blocks", "earlier_trims_untracked", "collector_unchecked"]);
  return (state === "valid" || state === "valid-with-notes") && !(result.flags ?? []).some((flag) => excluded.has(flag)) && !(result.errors_tolerated ?? 0) && !(result.failed_requests?.length ?? 0) && !(result.verify?.mismatches ?? 0);
}

export function driftAssessment(selectedRun: BenchRun, selectedResult: BenchResult, history: BenchRun[]): DriftAssessment {
  if (!/^[0-9a-f]{12}$/i.test(selectedRun.drive_serial_hash ?? "")) return { status: "unavailable", message: "No stable device hash: longitudinal comparison is withheld.", sampleCount: 0, baselineMedian: null, deltaPct: null };
  if (!selectedResult.test_spec || !driftEligible(selectedResult) || !finite(selectedRun.when) || selectedRun.when <= 0) return { status: "unavailable", message: "Row validity, workload settings or run timestamp is insufficient for comparison.", sampleCount: 0, baselineMedian: null, deltaPct: null };
  if (selectedRun.fixture_only || selectedRun.outcome === "partial" || selectedRun.outcome === "interrupted" || selectedRun.outcome === "failed") return { status: "unavailable", message: "The selected run is not a complete real-device observation.", sampleCount: 0, baselineMedian: null, deltaPct: null };
  const currentSpeed = selectedResult.median_mbps ?? selectedResult.mbps;
  if (!finite(currentSpeed)) return { status: "unavailable", message: "The selected row has no finite throughput value for drift analysis.", sampleCount: 0, baselineMedian: null, deltaPct: null };
  const currentShape = driftShape(selectedRun, selectedResult);
  const currentFs = manifestStateValue(selectedRun, "fs_type");
  if (currentFs == null) return { status: "unavailable", message: "Filesystem state is unknown: longitudinal comparison is withheld.", sampleCount: 0, baselineMedian: null, deltaPct: null };
  const previous = history.flatMap((run) => {
    if (run.id === selectedRun.id || !finite(run.when) || run.when <= 0 || run.when >= selectedRun.when || run.fixture_only || run.outcome === "partial" || run.outcome === "interrupted" || run.outcome === "failed" || run.drive_serial_hash !== selectedRun.drive_serial_hash || run.drive_model !== selectedRun.drive_model || run.drive_bus !== selectedRun.drive_bus) return [];
    const fsType = manifestStateValue(run, "fs_type");
    if (fsType !== currentFs) return [];
    const speeds = run.results.filter((result) => result.test_spec && driftEligible(result) && driftShape(run, result) === currentShape && finite(result.median_mbps ?? result.mbps)).map((result) => result.median_mbps ?? result.mbps);
    return speeds.length ? [{ run, speed: median(speeds) }] : [];
  });
  if (previous.length < 3) return { status: "insufficient", message: `${previous.length} matching prior run(s); need at least 3 before signaling drift.`, sampleCount: previous.length, baselineMedian: previous.length ? median(previous.map((x) => x.speed)) : null, deltaPct: null };
  const values = previous.map((x) => x.speed);
  const base = median(values);
  if (base <= 0) return { status: "unavailable", message: "The historical median is not positive, so percentage drift is undefined.", sampleCount: previous.length, baselineMedian: base, deltaPct: null };
  const mad = median(values.map((v) => Math.abs(v - base)));
  const current = currentSpeed;
  const deltaPct = base === 0 ? null : (current - base) / base * 100;
  const threshold = Math.max(base * 0.05, mad * 3);
  const changed = Math.abs(current - base) > threshold;
  return { status: changed ? "changed" : "within_baseline", message: changed ? `Current speed differs from the prior median by ${deltaPct?.toFixed(1)}%, beyond max(5%, 3×MAD).` : `Current speed is within the historical envelope (threshold ${(threshold / base * 100).toFixed(1)}%).`, sampleCount: previous.length, baselineMedian: base, deltaPct };
}

function manifestValue(run: BenchRun, key: string): unknown {
  if (key in (run.manifest?.state ?? {})) return run.manifest?.state?.[key]?.value ?? null;
  const value = run.manifest?.[key];
  if (value && typeof value === "object" && "value" in value) return (value as { value?: unknown }).value ?? null;
  return value ?? null;
}

/** The engine that did the run's I/O; the one the run asked for only when nothing recorded what ran. */
function ranEngine(run: BenchRun): unknown {
  const used = engineUsed(run);
  return used === "not recorded" ? (run.io_engine ?? null) : used;
}

/** Export a reproducibility capsule without local file paths or raw device serials. */
export function reproductionCapsule(run: BenchRun) {
  const rows = run.results.map((result) => {
    const spec = { ...(result.test_spec ?? {}) } as Record<string, unknown>;
    for (const key of ["record_trace", "replay_trace", "ds_archive_path"]) delete spec[key];
    return {
      name: result.name,
      spec,
      metrics: {
        mbps: result.mbps, median_mbps: result.median_mbps, iops: result.iops, lat_avg_us: result.lat_avg_us,
        p50_us: result.p50_us, p99_us: result.p99_us, p999_us: result.p999_us, p9999_us: result.p9999_us,
        ops_r: result.ops_r, ops_w: result.ops_w, bytes_r: result.bytes_r, bytes_w: result.bytes_w,
        passes: result.passes, pass_mbps: result.pass_mbps, pass_cv: result.pass_cv,
        qd_requested: result.total_oio, qd_achieved: result.qd_device, steady: result.steady_state ?? result.steady,
        flags: result.flags ?? [], errors_tolerated: result.errors_tolerated ?? 0,
      },
      hist: result.hist,
      series: result.series,
      telemetry: result.telemetry ? { interval_ms: result.telemetry.interval_ms, samples: result.telemetry.samples, read_errors: result.telemetry.read_errors, temp_min_c: result.telemetry.temp_min_c, temp_max_c: result.telemetry.temp_max_c, wa_row: result.telemetry.wa_row, preview: result.telemetry.preview?.map(({ read_error: _error, ...sample }) => sample) } : null,
      thermal: { start: result.thermal_start ?? null, end: result.thermal_end ?? null },
      verification: result.verify ? { mode: result.verify.mode, blocks_checked: result.verify.blocks_checked, mismatches: result.verify.mismatches } : null,
      omitted_local_artifacts: ["series file paths", "error-log filenames", "trace filenames", "archive paths", "raw device serial"],
    };
  });
  return {
    schema: "mapio-reproduction-capsule/v1",
    exported_at: new Date().toISOString(),
    privacy: "Known artifact path fields and raw device serials are omitted. Labels, device details and other recorded text can contain identifying information; review this file before sharing. A device serial hash is included.",
    run: {
      label: run.label, when: run.when, outcome: run.outcome ?? run.status ?? "unknown", outcome_reason: run.outcome_reason ?? null,
      app_version: run.app_version ?? null, os_build: run.os_build ?? null,
      target: { model: run.drive_model ?? null, revision: run.drive_revision ?? null, bus: run.drive_bus ?? null, serial_hash: run.drive_serial_hash ?? null, kind: manifestValue(run, "target_kind"), mode: manifestValue(run, "target_mode"), filesystem: manifestValue(run, "fs_type"), logical_sector: manifestValue(run, "logical_sector"), physical_sector: manifestValue(run, "physical_sector"), link: manifestValue(run, "link_negotiated") },
      settings: { size_mb: run.size_mb, secs: run.secs, repeat: run.repeat ?? 1, headline_policy: run.headline_policy ?? "peak", unbuffered: run.unbuffered ?? null, write_through: run.write_through ?? null, warmup: run.warmup ?? false, engine: ranEngine(run), affinity: run.affinity ?? "none", numa: run.numa ?? null, seed: run.seed ?? manifestValue(run, "seed"), tracking_active: run.tracking_active ?? false, drive_telemetry: run.drive_telemetry ?? false },
      manifest: { driver: manifestValue(run, "driver"), power_plan: manifestValue(run, "power_plan"), firmware: manifestValue(run, "firmware"), quiet_gate: manifestValue(run, "quiet_gate"), contents_known_valid: manifestValue(run, "contents_known_valid"), fill_logical_pct: manifestValue(run, "fill_logical_pct") },
      rows,
      rerun_note: "Review target identity, safety gates, unredacted external inputs, and applied settings before starting a new run. Importing this capsule never starts I/O.",
    },
  };
}
