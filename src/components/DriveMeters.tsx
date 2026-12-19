import { fmtRate } from "../format";
import { type DriveKind, type MeterInput, type Reading, type Signal, meterLayout, readingText, unavailable } from "../readings";
import "../driveMeters.css";

/**
 * Meter area for one drive: Health group first (temperature, wear, spare), Activity group second.
 * Every meter renders from a Reading, so a missing value says "unavailable" and never draws as zero.
 * Layout is a container-sized CSS grid (see driveMeters.css): no viewport breakpoints, no horizontal scroll.
 */

const LABEL: Record<Signal, string> = { temp: "Temperature", wear: "Life used", spare: "Spare left", busy: "Busy time", throughput: "Throughput", iops: "IOPS", latency: "Latency", queue: "Queue depth", errors: "Errors" };
const PERCENT: Signal[] = ["temp", "wear", "spare", "busy"];

const fmtNum = (n: number) => (n >= 10000 ? `${(n / 1000).toFixed(1)}k` : n >= 100 ? Math.round(n).toString() : n.toFixed(n >= 10 ? 0 : 1));
const fmtUs = (us: number) => (us < 1000 ? `${us < 10 ? us.toFixed(1) : Math.round(us)} µs` : us < 1e6 ? `${(us / 1000).toFixed(us < 1e4 ? 2 : 1)} ms` : `${(us / 1e6).toFixed(2)} s`);

function fmtValue(signal: Signal, v: number): string {
  switch (signal) {
    case "temp":
      return `${Math.round(v)}°C`;
    case "wear":
    case "spare":
    case "busy":
      return `${Math.round(v)}%`;
    case "throughput":
      return fmtRate(v);
    case "iops":
      return `${fmtNum(v)}/s`;
    case "latency":
      return fmtUs(v);
    case "queue":
      return v < 10 ? v.toFixed(2) : v.toFixed(1);
    default:
      return String(v);
  }
}

export { physicalInput, aggregateInput, volumeInput, linuxInput } from "../readings";

function Meter({ signal, reading, scale, split, label: labelOverride }: { signal: Signal; reading: Reading; scale?: number; split?: [number, number]; label?: string }) {
  const label = labelOverride ?? LABEL[signal];
  const shown = reading.state === "ok" || reading.state === "stale";
  const v = shown && reading.value != null ? reading.value : null;
  const full = scale ?? (PERCENT.includes(signal) ? 100 : undefined);
  const frac = v == null || full == null ? 0 : Math.min(1, Math.max(0, v / full));
  const total = split ? split[0] + split[1] : 0;
  const rFrac = split && total > 0 && v != null ? (split[0] / total) * frac : 0;
  const wFrac = split && total > 0 && v != null ? (split[1] / total) * frac : 0;
  // A stale value is never drawn as an alarm: it is not a current reading.
  const hot = reading.state === "ok" && ((signal === "temp" && v != null && v >= 70) || (signal === "busy" && v != null && v >= 90));
  const note = reading.reason;
  return (
    <div className={`dm-meter dm-${reading.state}${hot ? " dm-hot" : ""}`} role="group" aria-label={readingText(reading, label)} title={reading.reason}>
      <span className="dm-k">{label}</span>
      <b className="dm-v">{v != null ? fmtValue(signal, v) : reading.state}</b>
      {full != null && (
        <div className="dm-bar" aria-hidden="true">
          {split ? (
            <>
              <i className="dm-seg dm-r" style={{ width: `${rFrac * 100}%` }} />
              <i className="dm-seg dm-w" style={{ width: `${wFrac * 100}%` }} />
            </>
          ) : (
            <i className="dm-seg dm-n" style={{ width: `${frac * 100}%` }} />
          )}
        </div>
      )}
      {split && v != null && (
        <span className="dm-s">
          <span className="dm-rk">R</span> {fmtValue(signal, split[0])} · <span className="dm-wk">W</span> {fmtValue(signal, split[1])}
        </span>
      )}
      {note && <span className="dm-s">{note}</span>}
    </div>
  );
}

export function DriveMeters({ kind, input }: { kind: DriveKind; input: MeterInput }) {
  const layout = meterLayout(kind);
  const group = (title: string, signals: Signal[]) =>
    signals.length === 0 ? null : (
      <section className="dm-group" aria-label={title}>
        <div className="dk-sub">{title}</div>
        <div className="dm-grid">
          {signals.map((sg) => (
            <Meter
              key={sg}
              signal={sg}
              label={kind === "aggregate" && sg === "latency" ? "Worst drive latency" : kind === "aggregate" && sg === "queue" ? "Combined queue depth" : undefined}
              reading={input.readings[sg] ?? unavailable(sg)}
              scale={input.scale?.[sg]}
              split={input.split?.[sg as "throughput" | "iops"]}
            />
          ))}
        </div>
      </section>
    );
  return (
    <div className="dm-area">
      {group("Health", layout.health)}
      {group("Activity", layout.activity)}
    </div>
  );
}
