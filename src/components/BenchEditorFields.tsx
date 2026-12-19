import { useState } from "react";
import { bsName, parseSize } from "../benchProfile";
import { DEFAULT_BURST_SETTINGS, DEFAULT_QUIET_GATE, type BenchSweep, type BurstSettings, type PtsPlan, type QuietGateSettings } from "../types";
import { PTS_MAX_ROUNDS, PTS_MIN_ROUNDS, ptsEstimate, type PtsRates } from "../ptsEstimate";
import { fmtBytes } from "../format";
import { BENCH_HELP } from "../benchHelp/benchHelp";
import { InfoTip } from "./InfoTip";

/**
 * Field and summary pieces of the bench editor: the PTS estimate text, the sweep settings, and the number and size
 * cells. Presentational only; the state stays in BenchEditor and is passed in as props.
 */

const fmtHours = (h: number) => `${h.toFixed(1)} h`;

/** The PTS estimate: bytes written and hours from the drive's capacity and its measured rates, or what is missing. */
export function ptsEstimateView(plan: PtsPlan, capacityBytes: number | null, rates: PtsRates) {
  const est = ptsEstimate(plan, capacityBytes, rates);
  if (!est.ok) return `Estimate ${est.reason}.`;
  return (
    <>
      <div>Writes {fmtBytes(est.bytes.min)} to {fmtBytes(est.bytes.max)} · {fmtHours(est.hours.min)} to {fmtHours(est.hours.max)} · {PTS_MIN_ROUNDS} to {PTS_MAX_ROUNDS} rounds</div>
      <div>{est.basis.join("; ")}.</div>
    </>
  );
}

/** The sweep over the first row: none, a queue-depth range, a latency-target search, or a rate curve (engine `sweep.rs`). */
/** The quiet gate's limits and refuse switch (Rust `QuietGateCfg`). Shown fields are the values sent; the defaults only seed them. */
export function QuietGateFields({ quiet, onChange, disabled }: { quiet: QuietGateSettings | undefined; onChange: (q: QuietGateSettings) => void; disabled: boolean }) {
  const q: QuietGateSettings = { ...DEFAULT_QUIET_GATE, ...(quiet ?? {}) };
  return (
    <div className="be-group" data-bench-section="quiet" role="group" aria-label="Quiet gate">
      <div className="be-group-head">
        <span>Quiet gate</span>
        <label className="be-chk" title="Off (default): a failed quiet gate is recorded on the run and its rows are flagged quiet_gate_failed; the run goes on. On: the run is refused before any test starts.">
          <input type="checkbox" checked={q.refuse} onChange={(e) => onChange({ ...q, refuse: e.target.checked })} disabled={disabled} /> Refuse when not quiet
        </label>
      </div>
      <label title="Quiet gate CPU limit: the other programs' median busy CPU over the sample windows must stay under this. Default 10%.">
        Other CPU under
        <span className="be-ctl"><NumCell v={q.cpu_max_pct} onChange={(n) => onChange({ ...q, cpu_max_pct: n ?? DEFAULT_QUIET_GATE.cpu_max_pct })} w={56} disabled={disabled} /><span className="be-unit">%</span></span>
      </label>
      <label title="Quiet gate disk limit: background disk throughput during the check. Default 10 MB/s.">
        Disk under
        <span className="be-ctl"><NumCell v={q.disk_max_mbps} onChange={(n) => onChange({ ...q, disk_max_mbps: n ?? DEFAULT_QUIET_GATE.disk_max_mbps })} w={56} disabled={disabled} /><span className="be-unit">MB/s</span></span>
      </label>
      <label title="Quiet gate disk limit: background disk IOPS during the check. Default 200 IOPS.">
        Disk under
        <span className="be-ctl"><NumCell v={q.disk_max_iops} onChange={(n) => onChange({ ...q, disk_max_iops: n ?? DEFAULT_QUIET_GATE.disk_max_iops })} w={56} disabled={disabled} /><span className="be-unit">IOPS</span></span>
      </label>
    </div>
  );
}

/** One burst number: the field shows it in `unit` (a share as %, milliseconds as s); the engine value is the shown value times
 * `scale`. `int` marks a whole-number engine field (Rust u64/usize). */
type BurstField = { key: keyof BurstSettings; label: string; unit: string; scale: number; int: boolean; help: string };
const BURST_FIELDS: BurstField[] = [
  { key: "min_ramp_secs", label: "Ramp at least", unit: "s", scale: 1, int: true, help: "Shortest ramp before the measured window. A row naming a shorter ramp is refused." },
  { key: "max_ramp_secs", label: "Ramp at most", unit: "s", scale: 1, int: true, help: "Settle cap: a ramp that has not settled by then ends and the window starts (the row records ramp_end cap)." },
  { key: "settle_bins", label: "Settle window", unit: "bins", scale: 1, int: true, help: "100 ms bins in one settle window. The ramp has settled when two windows in a row meet both settle tolerances." },
  { key: "settle_trend_tol", label: "Settle trend", unit: "%", scale: 0.01, int: false, help: "How far the last settle window's mean may sit from the window before it." },
  { key: "settle_bin_tol", label: "Settle spread", unit: "%", scale: 0.01, int: false, help: "How far any bin of the last settle window may sit from that window's mean." },
  { key: "min_window_secs", label: "Window at least", unit: "s", scale: 1, int: true, help: "Shortest measured window, and the window a row gets when neither it nor the run names one." },
  { key: "cliff_share", label: "Cliff under", unit: "%", scale: 0.01, int: false, help: "A write row's rate falling under this share of its best 1 s rate (or of its settled rate once the ramp settled) is a cache cliff, once it holds for the confirm time. The row stops there and is flagged cache_cliff_reached." },
  { key: "cliff_confirm_ms", label: "Cliff held for", unit: "s", scale: 1000, int: true, help: 'How long the rate must stay under the cliff share before the row stops, in 100 ms steps. Shorter dips (drive housekeeping) are not a cliff.' },
  { key: "cliff_smooth_bins", label: "Cliff smoothing", unit: "bins", scale: 1, int: true, help: "100 ms bins the rate is averaged over before the cliff comparison." },
  { key: "not_recovered_share", label: "Recovered at", unit: "%", scale: 0.01, int: false, help: "A write row after a recovery idle whose settled ramp is under this share of the earlier settled rate is flagged not_recovered." },
  { key: "cliff_recovery_gap_ms", label: "Idle after a cliff", unit: "s", scale: 1000, int: true, help: "Idle before the next write row after a row stopped at a cache cliff, so the drive can empty its cache." },
  { key: "recovery_after_write_secs", label: "Drive map idle every", unit: "s written", scale: 1, int: true, help: "Drive map: planned write seconds after which a recovery idle is inserted." },
  { key: "recovery_idle_s", label: "Drive map idle", unit: "s", scale: 1, int: true, help: "Drive map: length of each recovery idle." },
  { key: "backstop_factor", label: "Runaway backstop", unit: "x", scale: 1, int: false, help: "Off at 0 (the default); otherwise at least 1. A time-only write row ends after writing this multiple of its settled write rate times its window." },
  { key: "host_stall_cpu_pct", label: "Host stall over", unit: "% CPU", scale: 1, int: false, help: "A 100 ms bin with system CPU above this is skipped by the cliff detector: a stalled host is not read as a drive drop." },
];

/** The burst protocol switch and its numbers (Rust `BurstSettings`). Empty fields send nothing: the engine uses the
 * default shown as the placeholder. */
export function BurstFields({ on, settings, onChange, disabled }: { on: boolean; settings: Partial<BurstSettings> | undefined; onChange: (on: boolean, s: Partial<BurstSettings> | undefined) => void; disabled: boolean }) {
  const s = settings ?? {};
  const shown = (f: BurstField) => { const v = s[f.key]; return typeof v === "number" ? +(v / f.scale).toFixed(3) : undefined; };
  const put = (f: BurstField, n: number | undefined) => {
    const next: Partial<BurstSettings> = { ...s };
    if (n === undefined || Number.isNaN(n)) delete next[f.key];
    else next[f.key] = f.int ? Math.round(n * f.scale) : +(n * f.scale).toFixed(6);
    onChange(on, Object.keys(next).length ? next : undefined);
  };
  return (
    <div className="be-group" data-bench-section="burst" role="group" aria-label="Burst protocol">
      <div className="be-group-head">
      <label className="be-chk" title="Every row is a time-based burst: a ramp until the rate settles, then a fixed window; a write row stops at a cache cliff. Burst numbers below; empty = the engine default.">
        <input type="checkbox" checked={on} onChange={(e) => onChange(e.target.checked, settings)} disabled={disabled} /> Burst protocol
      </label>
      </div>
      {on && BURST_FIELDS.map((f) => (
        <label key={f.key} title={f.help}>
          {f.label}
          <span className="be-ctl"><NumCell v={shown(f)} onChange={(n) => put(f, n)} min={0} w={56} ph={String(+(DEFAULT_BURST_SETTINGS[f.key] / f.scale).toFixed(3))} disabled={disabled} /><span className="be-unit">{f.unit}</span></span>
        </label>
      ))}
    </div>
  );
}

/** Drive map settings: how many whole-matrix repeats, and whether the order rotates between them. Shown for the drive map only. */
export function DriveMapFields({ repeats, rotate, trimOptIn, onChange, onTrimOptIn, disabled }: { repeats: number | undefined; rotate: boolean | undefined; trimOptIn: boolean | undefined; onChange: (repeats: number | undefined, rotate: boolean | undefined) => void; onTrimOptIn: (on: boolean | undefined) => void; disabled: boolean }) {
  const n = repeats ?? 1;
  return (
    <div className="be-group" data-bench-section="drive-map" role="group" aria-label="Drive map repeats" style={{ gridTemplateColumns: "repeat(3, max-content)", justifyContent: "start", columnGap: 24 }}>
      <div className="be-group-head">Drive map</div>
      <label title={BENCH_HELP.driveMapRepeats.text} style={{ display: "inline-flex", flexDirection: "row", justifyContent: "flex-start", alignItems: "center", gap: "var(--sp-2)", whiteSpace: "nowrap" }}>
        <span>Repeats</span>
        <span className="be-ctl"><NumCell v={n} onChange={(v) => onChange(v === undefined ? undefined : Math.min(10, Math.max(1, Math.round(v))), rotate)} min={1} w={56} disabled={disabled} /><span className="be-unit">x</span></span>
        <InfoTip {...BENCH_HELP.driveMapRepeats} />
      </label>
      <label className="be-chk" title={BENCH_HELP.driveMapRotate.text} style={{ display: "inline-flex", alignItems: "center", gap: "var(--sp-2)", whiteSpace: "nowrap" }}>
        <input type="checkbox" checked={!!rotate} onChange={(e) => onChange(repeats, e.target.checked || undefined)} disabled={disabled} /> Rotate order between repeats
        <InfoTip {...BENCH_HELP.driveMapRotate} />
      </label>
      <label className="be-chk" title={BENCH_HELP.driveMapTrim.text} style={{ display: "inline-flex", alignItems: "center", gap: "var(--sp-2)", whiteSpace: "nowrap" }}>
        <input type="checkbox" checked={!!trimOptIn} onChange={(e) => onTrimOptIn(e.target.checked || undefined)} disabled={disabled} /> Allow the recovery TRIM
        <InfoTip {...BENCH_HELP.driveMapTrim} />
      </label>
    </div>
  );
}

export function SweepSettings({ sweep, onChange, disabled }: { sweep: BenchSweep | undefined; onChange: (s: BenchSweep | undefined) => void; disabled: boolean }) {
  const pick = (m: string) => {
    if (m === "range") onChange({ kind: "range", axis: "qd", from: 1, to: 256, doubling: true });
    else if (m === "latency_search") onChange({ kind: "latency_search", target_us: 500, percentile: 99, max_qd: 256 });
    else if (m === "rate_curve") onChange({ kind: "rate_curve", percent: [10, 50, 70, 80, 90, 100] });
    else onChange(undefined);
  };
  return (
    <>
      <label title="Run the first test many times while one value steps: queue depth (doubling), a latency-target search over queue depth (fio latency_target), or a rate curve (Vdbench iorate=curve). Every step is a normal, validated row.">
        Kind <InfoTip {...BENCH_HELP.sweep} />
        <select value={sweep?.kind ?? "none"} onChange={(e) => pick(e.target.value)} disabled={disabled}>
          <option value="none">None</option>
          <option value="range">Queue depth 1 to 256 (doubling)</option>
          <option value="latency_search">Latency search (queue depth)</option>
          <option value="rate_curve">Rate curve (10 to 100%)</option>
          {sweep?.kind === "fullness" && <option value="fullness">Fullness levels (preset)</option>}
        </select>
      </label>
      {sweep?.kind === "fullness" && (
        <label title="Most ballast the sweep may write, in GiB. Empty = no byte budget: only the free-space margin limits the fill.">
          Ballast budget (GiB) <NumCell v={sweep.max_fill_gib} onChange={(n) => onChange({ ...sweep, max_fill_gib: n })} min={1} w={64} ph="no cap" disabled={disabled} />
        </label>
      )}
      {sweep?.kind === "latency_search" && (
        <>
          <label title="The latency the chosen percentile must stay at or under, in microseconds">
            Target µs <InfoTip {...BENCH_HELP.latencyTarget} /> <NumCell v={sweep.target_us} onChange={(n) => onChange({ ...sweep, target_us: n ?? 0 })} w={64} ph="µs" disabled={disabled} />
          </label>
          <label title="Percentile that must meet the target: 50, 95, 99, 99.9, 99.99, 99.999, 99.9999 or 100">
            Percentile <InfoTip {...BENCH_HELP.latencyPercentile} /> <NumCell v={sweep.percentile} onChange={(n) => onChange({ ...sweep, percentile: n ?? 99 })} w={56} disabled={disabled} />
          </label>
          <label title="Highest queue depth the search may try">
            Max QD <InfoTip {...BENCH_HELP.queueSearchMax} /> <NumCell v={sweep.max_qd} onChange={(n) => onChange({ ...sweep, max_qd: n ?? 256 })} w={56} disabled={disabled} />
          </label>
        </>
      )}
      {sweep?.kind === "range" && (
        <>
          <label title="First queue depth of the doubling range">
            From <InfoTip {...BENCH_HELP.queueRangeFirst} /> <NumCell v={sweep.from} onChange={(n) => onChange({ ...sweep, from: n ?? 1 })} min={1} w={52} disabled={disabled} />
          </label>
          <label title="Last queue depth of the doubling range">
            To <InfoTip {...BENCH_HELP.queueRangeLast} /> <NumCell v={sweep.to} onChange={(n) => onChange({ ...sweep, to: n ?? 1 })} min={1} w={56} disabled={disabled} />
          </label>
        </>
      )}
    </>
  );
}

export function NumCell({
  v,
  onChange,
  min = 0,
  w = 54,
  ph = "",
  disabled = false,
}: {
  v: number | undefined;
  onChange: (n: number | undefined) => void;
  min?: number;
  w?: number;
  ph?: string;
  disabled?: boolean;
}) {
  const [draft, setDraft] = useState<string | null>(null);
  const commit = (raw: string) => {
    const t = raw.trim();
    if (!t) {
      onChange(undefined);
    } else {
      const n = Number(t);
      if (Number.isFinite(n)) onChange(Math.max(min, n));
    }
    setDraft(null);
  };
  return (
    <input
      className="be-in"
      style={{ width: w }}
      inputMode="numeric"
      disabled={disabled}
      value={draft ?? (v == null ? "" : String(v))}
      placeholder={ph}
      onChange={(e) => {
        const raw = e.target.value;
        setDraft(raw);
        const t = raw.trim();
        if (!t) {
          if (min === 0) onChange(undefined);
          return;
        }
        const n = Number(t);
        if (Number.isFinite(n) && n >= min) onChange(n);
      }}
      onBlur={() => {
        if (draft != null) commit(draft);
      }}
      onKeyDown={(e) => {
        if (e.key === "Enter") (e.target as HTMLInputElement).blur();
        else if (e.key === "Escape") {
          setDraft(null);
          (e.target as HTMLInputElement).blur();
        }
      }}
    />
  );
}

export function SizeCell({ v, onChange, disabled = false }: { v: number; onChange: (n: number) => void; disabled?: boolean }) {
  const [t, setT] = useState<string | null>(null);
  return (
    <input
      className="be-in"
      style={{ width: 62 }}
      disabled={disabled}
      value={t ?? bsName(v)}
      onChange={(e) => setT(e.target.value)}
      onBlur={() => {
        const n = t == null ? null : parseSize(t);
        if (n && n % 512 === 0) onChange(n);
        setT(null);
      }}
      onKeyDown={(e) => e.key === "Enter" && (e.target as HTMLInputElement).blur()}
      title="Block size: 512, 4K, 64K, 1M ... (multiples of 512 bytes; the target must support the chosen alignment)"
    />
  );
}
