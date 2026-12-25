import type { BenchRunSummary, HealthCounters, HistoryState, OfflineNotice, SettingsLoad } from "./types";

/** The notice for how settings.json was found at startup; null when there is nothing to tell (ok or first run). */
export function settingsNoticeText(st: SettingsLoad | undefined | null): string | null {
  if (!st || st.status === "ok" || st.status === "missing") return null;
  const why = st.error ? ` (${st.error})` : "";
  if (st.status === "unreadable") return `Settings file could not be read${why}. Defaults are in use and changes are not saved, so the file is not overwritten.`;
  return st.bad_file
    ? `Settings file was not valid${why}. It was kept as ${st.bad_file}; defaults are in use.`
    : `Settings file was not valid and could not be set aside${why}. Defaults are in use and changes are not saved.`;
}

/** True when settings changes cannot be saved (the file is unreadable, or invalid and could not be set aside). */
export function settingsBlocked(st: SettingsLoad | undefined | null): boolean {
  return !!st && (st.status === "unreadable" || (st.status === "recovered" && !st.bad_file));
}

/** ok = fine, warn = degraded or worth a look, bad = not working, na = no data source. */
export type Level = "ok" | "warn" | "bad" | "na";

export interface HealthItem {
  id: string;
  label: string;
  value: string;
  level: Level;
  /** Tooltip: what the value means and what to do. */
  title: string;
}

export const fmtBytes = (b: number) => (b >= 1e9 ? `${(b / 1e9).toFixed(2)} GB` : `${Math.round(b / 1e6)} MB`);
const MIB = 1048576;
const mib = (b: number) => Math.round(b / MIB).toLocaleString();

/** Increase of a monotone counter between two polls (0 when it went backwards, e.g. after a restart). */
export function delta(prev: number | null | undefined, cur: number | null | undefined): number {
  if (prev == null || cur == null) return 0;
  return cur >= prev ? cur - prev : 0;
}

/** Fixture mode deliberately disables capture; it is not a startup failure. */
export function shouldShowCaptureStartupAlert(status: { capturing: boolean; error?: string | null } | null | undefined, limitedLinux: boolean): boolean {
  return !!status && !status.capturing && !!status.error && status.error !== "fixture_mode" && !limitedLinux;
}

/** Capture: events per second between two polls; bad when capture is off, warn when events were dropped. */
export function captureItem(prev: HealthCounters | null, cur: HealthCounters | null, dtMs: number, statusError?: string | null, paused?: boolean): HealthItem {
  if (!cur) return { id: "capture", label: "Capture", value: "no data", level: "na", title: "The capture counters could not be read." };
  if (paused) return { id: "capture", label: "Capture", value: "paused", level: "na", title: "Capture is off while a benchmark runs so it cannot disturb the measurement; it resumes when the benchmark ends." };
  if (!cur.capturing) {
    if (statusError === "fixture_mode") return { id: "capture", label: "Capture", value: "fixture mode", level: "na", title: "Capture is disabled while running isolated benchmark fixtures." };
    // status.error says why; "needs_admin" (or nothing) is the usual reason.
    const other = statusError && statusError !== "needs_admin";
    return other
      ? { id: "capture", label: "Capture", value: "off (error)", level: "bad", title: `File and disk capture is not running: ${statusError}` }
      : { id: "capture", label: "Capture", value: "off", level: "bad", title: "File and disk capture is not running (MapIO needs administrator rights for ETW)." };
  }
  const eps = prev && dtMs > 0 ? (delta(prev.events, cur.events) * 1000) / dtMs : null;
  const dropped = delta(prev?.dropped, cur.dropped);
  const value = eps == null ? "starting" : `${Math.round(eps).toLocaleString()} ev/s`;
  if (dropped > 0) return { id: "capture", label: "Capture", value: `${value}, ${dropped.toLocaleString()} dropped`, level: "warn", title: "Events arrived faster than MapIO could queue them; some were dropped (the map is sampled)." };
  return { id: "capture", label: "Capture", value, level: "ok", title: "File I/O events received per second." };
}

/** ETW buffers lost by the kernel session (no backend source yet: shown as not available). */
export function etwLostItem(cur: HealthCounters | null): HealthItem {
  if (!cur || cur.etw_lost == null) return { id: "etw", label: "ETW lost", value: "n/a", level: "na", title: "Not available: MapIO does not read the ETW session's lost-buffer count yet." };
  return cur.etw_lost > 0
    ? { id: "etw", label: "ETW lost", value: cur.etw_lost.toLocaleString(), level: "warn", title: "The kernel dropped ETW buffers: some I/O was never seen." }
    : { id: "etw", label: "ETW lost", value: "0", level: "ok", title: "No ETW buffers lost." };
}

/** Linux collector: events the kernel's ring buffer overwrote before the collector read them (the machine did more I/O than the collector keeps up with). */
export function collectorLostItem(prev: HealthCounters | null, cur: HealthCounters | null): HealthItem {
  if (!cur || cur.collector_lost == null) return { id: "collector", label: "Collector lost", value: "n/a", level: "na", title: "Not available: the Linux collector has not reported its counters." };
  const d = delta(prev?.collector_lost, cur.collector_lost);
  if (d > 0) return { id: "collector", label: "Collector lost", value: `${d.toLocaleString()} new (${cur.collector_lost.toLocaleString()} total)`, level: "warn", title: "The kernel's event ring buffer filled before the collector could read it: some file I/O was never seen. The map and per-process numbers under-report while this grows." };
  return { id: "collector", label: "Collector lost", value: cur.collector_lost.toLocaleString(), level: "ok", title: "Events the kernel ring buffer dropped before the collector read them (since this connection started)." };
}

/** Linux collector: events this desktop was too slow to take, kept apart from ring overflow. Null until that has happened. */
export function collectorDroppedItem(prev: HealthCounters | null, cur: HealthCounters | null): HealthItem | null {
  if (!cur || !cur.collector_dropped) return null;
  const d = delta(prev?.collector_dropped, cur.collector_dropped);
  if (d > 0) return { id: "collector-slow", label: "Collector queue", value: `${d.toLocaleString()} new (${cur.collector_dropped.toLocaleString()} total)`, level: "warn", title: "The collector saw these events but this window did not read them fast enough, so it dropped them for this window only." };
  return { id: "collector-slow", label: "Collector queue", value: `${cur.collector_dropped.toLocaleString()} total`, level: "ok", title: "Events the collector dropped for this window because it read too slowly (none new)." };
}

/**
 * The loss item(s) after Capture: the ETW count when the backend reports one, else the Linux collector's counters, else (Windows
 * only) the ETW item as "not available". Linux without collector counters shows none.
 */
export function lossItems(platform: "linux" | "windows" | undefined, prev: HealthCounters | null, cur: HealthCounters | null): HealthItem[] {
  if (cur && cur.etw_lost != null) return [etwLostItem(cur)];
  if (cur && cur.collector_lost != null) {
    const slow = collectorDroppedItem(prev, cur);
    return slow ? [collectorLostItem(prev, cur), slow] : [collectorLostItem(prev, cur)];
  }
  return platform === "linux" ? [] : [etwLostItem(cur)];
}

/** Disk completions that arrived after their second was closed (not counted in IOPS). */
export function lateDropsItem(prev: HealthCounters | null, cur: HealthCounters | null): HealthItem {
  if (!cur || cur.late_drops == null) return { id: "late", label: "Late drops", value: "n/a", level: "na", title: "Not available: the disk session is not running." };
  const d = delta(prev?.late_drops, cur.late_drops);
  if (d > 0) return { id: "late", label: "Late drops", value: `${d.toLocaleString()} new (${cur.late_drops.toLocaleString()} total)`, level: "warn", title: "Disk completions (flush completions included) arrived too late for their second; IOPS are under-reported while this grows." };
  return { id: "late", label: "Late drops", value: cur.late_drops.toLocaleString(), level: "ok", title: "Disk completions, flush completions included, that arrived after their second was closed (since capture started)." };
}

/** History database: state, size against the data limit, dropped sends, and whether a manual compaction is possible. */
export function historyItem(h: HistoryState | null): HealthItem {
  if (!h) return { id: "history", label: "History", value: "no data", level: "na", title: "History state could not be read." };
  // The limit counts pages in use (data_bytes), not the file plus WAL (size_bytes): compare like with like, in MiB.
  const used = typeof h.data_bytes === "number" ? h.data_bytes : null;
  const size = used != null ? `${mib(used)} / ${mib(h.cap_bytes)} MiB` : `${mib(h.cap_bytes)} MiB limit`;
  const extra = [h.compacting ? "compacting" : h.convertible ? "can be compacted (Settings)" : "", (h.dropped_msgs ?? 0) > 0 ? `${h.dropped_msgs} sends dropped` : "", (h.spilled_msgs ?? 0) > 0 ? `${h.spilled_msgs} seconds spilled to disk (${h.replayed_msgs ?? 0} written back)` : "", h.failed_writes > 0 ? `${h.failed_writes} failed writes` : ""].filter(Boolean);
  const tail = extra.length ? ` · ${extra.join(" · ")}` : "";
  switch (h.status) {
    case "off":
      return { id: "history", label: "History", value: "off", level: "bad", title: `History is not being saved: ${h.error ?? "unknown reason"}` };
    case "recovered":
      return { id: "history", label: "History", value: `recovered · ${size}${tail}`, level: "warn", title: `The history database was damaged and was replaced; the old file is kept as ${h.bad_file ?? "a .bad file"}.` };
    case "starting":
      return { id: "history", label: "History", value: "starting", level: "na", title: "The history database is being opened." };
  }
  const nearCap = used != null && h.cap_bytes > 0 && used / MIB > (h.cap_bytes / MIB) * 0.95;
  const warn = (h.dropped_msgs ?? 0) > 0 || h.failed_writes > 0 || !!h.error || nearCap;
  const label = h.status === "pruned" ? "pruned" : "ok";
  return { id: "history", label: "History", value: `${label} · ${size}${tail}`, level: warn ? "warn" : "ok", title: `${h.status === "pruned" ? "Old history was removed to keep the data under the size limit." : `History data is kept under ${mib(h.cap_bytes)} MiB.`} The file with its log is ${fmtBytes(h.size_bytes)}.${h.error ? ` Last error: ${h.error}` : ""}` };
}

/**
 * Disks MapIO may have left offline: shown as a warning while any notice is open (a disk still offline after a run, or
 * a marker found at start on a disk that is offline), and as a quiet "cannot check" when the look at start could not read
 * the markers (not Administrator). Null when there is nothing to say.
 */
export function offlineItem(notices: OfflineNotice[] | null): HealthItem | null {
  const list = notices ?? [];
  const open = list.filter((n) => n.level === "warn" && !n.resolved);
  if (open.length) return { id: "offline", label: "Disks", value: "may be offline", level: "warn", title: open.map((n) => n.text).join(" ") };
  const na = list.filter((n) => n.level === "na" && !n.resolved);
  if (na.length) return { id: "offline", label: "Disks", value: "cannot check (not Administrator)", level: "na", title: na.map((n) => n.text).join(" ") };
  return null;
}

/** True when a notice for this run's disk (by serial hash) was resolved AFTER the run was saved: only then did it put the disk right. */
export function diskRecovered(run: BenchRunSummary, notices: OfflineNotice[] | null): boolean {
  const h = run.drive_serial_hash;
  return !!h && (notices ?? []).some((n) => n.resolved && n.serial_hash === h && run.when < n.at_ms);
}

/** Benchmark: the newest saved run; bad when it failed or crashed, warn when stopped or refused. */
export function benchItem(runs: BenchRunSummary[] | null, notices: OfflineNotice[] | null = null): HealthItem {
  if (!runs || runs.length === 0) return { id: "bench", label: "Bench", value: "no runs", level: "na", title: "No benchmark run saved yet." };
  const last = runs.reduce((a, b) => (b.when > a.when ? b : a));
  if (last.disk_left_offline && !diskRecovered(last, notices)) return { id: "bench", label: "Bench", value: "disk left offline", level: "warn", title: (last.disk_hold_format || last.disk_hold_sanitize) ? `${last.error ? last.error + " " : ""}The disk was left after a ${last.disk_hold_sanitize ? "Sanitize that may have run" : "secure erase that may have changed it"} and it was not verified. Do not set it online or restart Windows: use Verify and bring online in the Drives view (or mapio-bench format-check) (MapIO's check is required).` : (last.error ?? "The last benchmark run could not bring its raw target disk back online: set it online in Disk Management, or restart Windows.") };
  if (last.status === "failed" || last.status === "crashed") return { id: "bench", label: "Bench", value: last.status === "crashed" ? "last run crashed" : "last run failed", level: "bad", title: last.error ?? (last.status === "crashed" ? "MapIO stopped while the last benchmark run was active." : "The last benchmark run failed.") };
  if (typeof last.status === "string" && last.status.startsWith("refused")) return { id: "bench", label: "Bench", value: "last run refused", level: "warn", title: last.error ?? `The last benchmark run was refused before any I/O (${last.status}).` };
  if (last.status === "stopped") return { id: "bench", label: "Bench", value: "last run stopped", level: "warn", title: "The last benchmark run was stopped before it finished." };
  if (last.status === "running") return { id: "bench", label: "Bench", value: "running", level: "ok", title: `Running: ${last.label}` };
  if (last.status !== "completed") return { id: "bench", label: "Bench", value: "last run: unknown", level: "na", title: `The last run (${last.label}) has no recorded outcome (an older run, or a status this version does not know).` };
  return { id: "bench", label: "Bench", value: "ok", level: "ok", title: `Last run: ${last.label}` };
}

/** Byte counts in a backend message ("1029853184 bytes", "the 1029853184-byte history") made readable. */
export function humanizeBytes(text: string): string {
  return text.replace(/\b(\d{4,})(-byte| bytes)\b/g, (_m, n: string) => fmtBytes(+n));
}

/** history.db.compact ("<ms> ok: ..." or "<ms> failed: ...") as "<date>: compacted, ..." with readable sizes. */
export function compactRecordText(rec: string | undefined | null): string | null {
  if (!rec) return null;
  const m = rec.trim().match(/^(\d{10,})\s+(ok|failed):\s*([\s\S]*)$/);
  if (!m) return humanizeBytes(rec.trim());
  const when = new Date(+m[1]).toLocaleString();
  const body = humanizeBytes(m[3]);
  return `${when}: ${m[2] === "ok" ? "compacted" : "failed"}${body ? `, ${body}` : ""}`;
}
