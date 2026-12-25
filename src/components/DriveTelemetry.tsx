import type { Counter, Telemetry, TelemetrySample } from "../types";
import { ChartExport } from "./ChartExport";

/** A drive counter as a number (a string above 2^53 is close enough for drawing and display). */
function num(c: Counter | undefined): number | undefined {
  if (c == null) return undefined;
  return typeof c === "string" ? Number(c) : c;
}

/** Lowest and highest of the values, by a loop (a long series must not go through Math.min(...spread)). */
function range(vals: number[]): [number, number] | null {
  let lo = Infinity;
  let hi = -Infinity;
  for (const v of vals) {
    if (v < lo) lo = v;
    if (v > hi) hi = v;
  }
  return vals.length ? [lo, hi] : null;
}

function delta(a: Counter | undefined, b: Counter | undefined): number | undefined {
  const x = num(a);
  const y = num(b);
  return x != null && y != null ? y - x : undefined;
}

/** the drive telemetry of one row: status, OCP state, write amplification, the counters' change over the row
 * and a chart of the preview (temperature line, host writes per second as bars). A field the drive did not answer is a
 * gap, never a zero. The full series is the row's JSON Lines file. */
export default function DriveTelemetry({ t }: { t: Telemetry }) {
  if (t.status !== "sampled") {
    return (
      <small className="telemetry" style={{ display: "block" }}>
        Drive telemetry: {t.status}
      </small>
    );
  }
  const wa = t.wa_row != null ? `${t.wa_row.toFixed(2)}x` : "unknown";
  const hostGB = (() => {
    const d = delta(t.first?.data_units_written, t.last?.data_units_written);
    return d != null && d >= 0 ? (d * 512_000) / 1e9 : null;
  })();
  const errs = delta(t.first?.media_errors, t.last?.media_errors);
  const tmt1 = delta(t.first?.tmt1_count, t.last?.tmt1_count);
  const tmt2 = delta(t.first?.tmt2_count, t.last?.tmt2_count);
  const tmtS = (delta(t.first?.tmt1_s, t.last?.tmt1_s) ?? 0) + (delta(t.first?.tmt2_s, t.last?.tmt2_s) ?? 0);
  const temps = t.temp_min_c != null && t.temp_max_c != null ? `${t.temp_min_c.toFixed(0)}-${t.temp_max_c.toFixed(0)} °C` : "no temperature";
  return (
    <div className="telemetry" style={{ marginTop: "var(--sp-2)" }}>
      <small>
        Drive telemetry: {t.samples} samples, every {(t.interval_ms / 1000).toFixed(0)} s · {temps} · OCP {t.ocp} · write amplification {wa}
        {hostGB != null ? ` · host wrote ${hostGB.toFixed(2)} GB` : ""}
        {errs != null && errs > 0 ? ` · media errors +${errs}` : ""}
        {(tmt1 ?? 0) + (tmt2 ?? 0) > 0 ? ` · thermal throttle +${(tmt1 ?? 0) + (tmt2 ?? 0)} times, +${tmtS} s` : ""}
        {t.read_errors > 0 ? ` · ${t.read_errors} log read(s) failed` : ""}
        {t.drive_changed ? " · the drive reported another serial during the row" : ""}
      </small>
      {t.wa_note && <small style={{ display: "block", opacity: 0.8 }}>{t.wa_note} (over the whole row: warm-up, passes and the pauses between them)</small>}
      {t.file_error && <small style={{ display: "block" }}>Series file: {t.file_error}</small>}
      <Trace samples={t.preview} />
      {t.file && (
        <small style={{ display: "block", opacity: 0.8 }}>
          Full series: {t.file}
          {t.preview_stride > 1 ? ` (the chart shows every ${t.preview_stride}th sample)` : ""}
        </small>
      )}
    </div>
  );
}

/** The running row's latest samples (the live view keeps the last few hundred only). */
export function LiveTelemetry({ samples }: { samples: TelemetrySample[] }) {
  const last = samples[samples.length - 1];
  return (
    <div className="telemetry">
      <small>
        Drive now: {last.temp_c != null ? `${last.temp_c.toFixed(0)} °C` : "no temperature"}
        {last.wa_interval != null ? ` · write amplification ${last.wa_interval.toFixed(2)}x` : ""}
        {last.read_error ? ` · ${last.read_error}` : ""}
      </small>
      <Trace samples={samples} />
    </div>
  );
}

function Trace({ samples }: { samples: TelemetrySample[] }) {
  const w = 320;
  const h = 56;
  if (samples.length < 2) return null;
  const t0 = samples[0].t_s;
  const tSpan = Math.max(1e-6, samples[samples.length - 1].t_s - t0);
  const x = (s: TelemetrySample) => ((s.t_s - t0) / tSpan) * (w - 4) + 2;
  const temps: number[] = [];
  for (const s of samples) if (s.temp_c != null) temps.push(s.temp_c);
  const tr = range(temps);
  const [tLo, tHi] = tr ? [tr[0] - 1, tr[1] + 1] : [0, 1];
  const yTemp = (c: number) => h - 2 - ((c - tLo) / Math.max(1e-6, tHi - tLo)) * (h - 4);
  // The temperature line breaks where a sample has no reading.
  const lines: string[] = [];
  let cur: string[] = [];
  for (const s of samples) {
    if (s.temp_c == null) {
      if (cur.length > 1) lines.push(cur.join(" "));
      cur = [];
    } else cur.push(`${x(s).toFixed(1)},${yTemp(s.temp_c).toFixed(1)}`);
  }
  if (cur.length > 1) lines.push(cur.join(" "));
  // Host bytes written per second between consecutive points; a missing or backward counter is a gap.
  const steps: { x: number; v: number }[] = [];
  for (let i = 1; i < samples.length; i++) {
    const d = delta(samples[i - 1].data_units_written, samples[i].data_units_written);
    const dt = samples[i].t_s - samples[i - 1].t_s;
    if (d != null && d >= 0 && dt > 0) steps.push({ x: x(samples[i]), v: (d * 512_000) / dt });
  }
  const vr = range(steps.map((s) => s.v));
  const vMax = Math.max(1, vr ? vr[1] : 1);
  return (
    <figure style={{ margin: "var(--sp-1) 0 0" }}>
      <svg viewBox={`0 0 ${w} ${h}`} width="100%" style={{ maxWidth: w, display: "block" }} role="img" aria-label="drive temperature (line) and host bytes written per second (bars)">
        {steps.map((s, i) => (
          <rect key={i} x={s.x - 1.5} y={h - 2 - (s.v / vMax) * (h - 8)} width={3} height={(s.v / vMax) * (h - 8)} fill="currentColor" opacity={0.35} />
        ))}
        {lines.map((p, i) => (
          <polyline key={i} points={p} fill="none" stroke="currentColor" strokeWidth={1.5} />
        ))}
      </svg>
      <div className="cb-head">
        <figcaption>
          <small style={{ opacity: 0.8 }}>
            Line: temperature {tr ? `${tr[0].toFixed(0)}-${tr[1].toFixed(0)} °C` : "not read"} · bars: host writes, up to {(vMax / 1e6).toFixed(0)} MB/s · {tSpan.toFixed(0)} s
          </small>
        </figcaption>
        <ChartExport rows={() => ({headers:["Time (s)","Temperature (°C)","Host writes (B/s)"],rows:samples.map((s,i)=>{
          const prev=samples[i-1];
          const units=prev ? delta(prev.data_units_written,s.data_units_written) : null;
          return [s.t_s,s.temp_c,prev && units!=null && units>=0 && s.t_s>prev.t_s ? units*512000/(s.t_s-prev.t_s):null];
        })})} />
      </div>
    </figure>
  );
}
