// Worker fairness strip (one cell per worker, diverging by its share of the mean ops) and the pass-to-pass drift
// band (measured passes as a min..max band with points, warm-up passes hollow and grey).
import type { PassDetail, WorkerInfo } from "../../../../types";
import { csvCell } from "../../../../export/chartRows";
import { passDrift, workerFairness, type PassDrift } from "./fairnessData";
import { VizFrame, cellStyle, divColor, headStyle, isDarkTheme, tableStyle } from "./vizCommon";
import { fmtNum, nLabel } from "./vizMath";

export function WorkerFairness({ workers, title = "Worker fairness", dark }: { workers: WorkerInfo[] | null | undefined; title?: string; dark?: boolean }) {
  const isDark = dark ?? isDarkTheme();
  const f = workerFairness(workers);
  const summary = `${title}: ${f.takeaway}`;
  const table = (
    <table style={tableStyle}>
      <thead>
        <tr>
          <th style={headStyle}>worker</th>
          <th style={cellStyle}>ops</th>
          <th style={cellStyle}>share</th>
          <th style={cellStyle}>MB/s</th>
          <th style={cellStyle}>CPU %</th>
          <th style={cellStyle}>QD device</th>
          <th style={cellStyle}>pinned</th>
        </tr>
      </thead>
      <tbody>
        {f.cells.map((c) => (
          <tr key={c.index}>
            <td style={headStyle}>{c.index}</td>
            <td style={cellStyle}>{fmtNum(c.ops, 0)}</td>
            <td style={cellStyle}>{c.share == null ? "no data" : c.share.toFixed(3)}</td>
            <td style={cellStyle}>{c.mbps == null ? "no data" : fmtNum(c.mbps / 1e6, 1)}</td>
            <td style={cellStyle}>{fmtNum(c.cpuPct, 1)}</td>
            <td style={cellStyle}>{fmtNum(c.qdDevice, 1)}</td>
            <td style={{ ...cellStyle, textAlign: "left" }}>{c.pinned ?? "not pinned"}</td>
          </tr>
        ))}
      </tbody>
    </table>
  );
  return (
    <VizFrame
      title={title}
      takeaway={f.takeaway}
      n={nLabel(f.n, "worker")}
      caveat="share = worker ops / mean ops; colour clamps at +-50%"
      summary={summary}
      table={table}
      rows={() => ({
        headers: ["Worker", "Ops", "Share", "Throughput (MB/s)", "CPU (%)", "Device QD", "Pinned"],
        rows: f.cells.map((c) => [
          c.index,
          csvCell(c.ops),
          csvCell(c.share),
          c.mbps == null ? "" : csvCell(c.mbps / 1e6),
          csvCell(c.cpuPct),
          csvCell(c.qdDevice),
          c.pinned ?? "not pinned",
        ]),
      })}
    >
      {f.cells.length === 0 ? null : (
        <div style={{ display: "flex", flexWrap: "wrap", gap: "var(--sp-1)" }} role="img" aria-label={summary}>
          {f.cells.map((c) => (
            <div
              key={c.index}
              title={`worker ${c.index}: ${c.ops == null ? "no ops count" : fmtNum(c.ops, 0) + " ops"}${c.share == null ? "" : `, share ${c.share.toFixed(3)}`}`}
              style={{
                width: 40,
                height: 34,
                borderRadius: 4,
                display: "grid",
                placeItems: "center",
                fontSize: "var(--fs-xs)",
                fontFamily: "var(--font-mono)",
                background: c.position == null ? "transparent" : divColor(c.position, isDark),
                border: c.position == null ? "1px dashed var(--line-strong)" : "none",
                color: "var(--text)",
              }}
            >
              {c.index}
            </div>
          ))}
        </div>
      )}
    </VizFrame>
  );
}

const W = 640;
const H = 240;
const L = 64;
const R = 14;
const T = 14;
const B = 30;

function DriftBand({ d }: { d: PassDrift }) {
  const measured = d.passes.filter((p) => !p.warmup && p.value != null);
  const all = d.passes.map((p) => p.value).filter((v): v is number => v != null);
  if (all.length === 0) return null;
  const lo = Math.min(...all) * 0.98;
  const hi = Math.max(...all) * 1.02 || 1;
  const n = Math.max(d.passes.length, 2);
  const x = (i: number) => L + (i / (n - 1)) * (W - L - R);
  const y = (v: number) => T + (1 - (v - lo) / (hi - lo || 1)) * (H - T - B);
  const minV = d.min ?? 0;
  const maxV = d.max ?? 0;
  const mid = d.mean ?? 0;
  const sx = measured.length ? x(d.passes.indexOf(measured[0])) : 0;
  const ex = measured.length ? x(d.passes.indexOf(measured[measured.length - 1])) : 0;
  const trend = d.slopePerPass != null && measured.length > 1
    ? { x0: sx, x1: ex, y0: y(mid + d.slopePerPass * (-(measured.length - 1) / 2)), y1: y(mid + d.slopePerPass * ((measured.length - 1) / 2)) }
    : null;
  const ticks = [lo, (lo + hi) / 2, hi];
  return (
    <svg viewBox={`0 0 ${W} ${H}`} width="100%" role="img" style={{ display: "block", maxWidth: W, height: "auto" }} aria-label={`Passes of ${d.metric}`}>
      {ticks.map((v) => (
        <g key={v}>
          <line x1={L} x2={W - R} y1={y(v)} y2={y(v)} style={{ stroke: "var(--line)" }} />
          <text x={L - 6} y={y(v) + 4} textAnchor="end" style={{ fill: "var(--muted)", fontSize: "var(--fs-xs)", fontFamily: "var(--font-mono)" }}>
            {fmtNum(v, 1)}
          </text>
        </g>
      ))}
      {measured.length > 0 ? (
        <rect x={sx} width={Math.max(0, ex - sx)} y={y(maxV)} height={Math.max(0, y(minV) - y(maxV))} style={{ fill: "var(--read)", fillOpacity: 0.14 }}>
          <title>{`measured band ${fmtNum(minV, 1)} to ${fmtNum(maxV, 1)}`}</title>
        </rect>
      ) : null}
      {measured.length > 0 ? <line x1={sx} x2={ex} y1={y(mid)} y2={y(mid)} style={{ stroke: "var(--read)", strokeWidth: 1, strokeDasharray: "3 3" }} /> : null}
      {trend ? <line x1={trend.x0} x2={trend.x1} y1={trend.y0} y2={trend.y1} style={{ stroke: "var(--write)", strokeWidth: 2 }} /> : null}
      {d.passes.map((p) =>
        p.value == null ? null : (
          <circle key={p.index} cx={x(p.index)} cy={y(p.value)} r={p.warmup ? 4 : 5} style={p.warmup ? { fill: "none", stroke: "var(--muted)", strokeWidth: 1.5 } : { fill: "var(--read)" }}>
            <title>{`pass ${p.index + 1}${p.warmup ? " (warm-up)" : ""}: ${fmtNum(p.value, 1)} ${d.metric}`}</title>
          </circle>
        ),
      )}
      {d.passes.map((p) => (
        <text key={`l${p.index}`} x={x(p.index)} y={H - 10} textAnchor="middle" style={{ fill: "var(--muted)", fontSize: "var(--fs-xs)" }}>
          {p.index + 1}
        </text>
      ))}
    </svg>
  );
}

export function PassDrift({ passes, metric = "mbps", title = "Pass drift" }: { passes: PassDetail[] | null | undefined; metric?: "mbps" | "iops" | "p99_us"; title?: string }) {
  const d = passDrift(passes, metric);
  const summary = `${title} (${metric}): ${d.takeaway}`;
  const table = (
    <table style={tableStyle}>
      <thead>
        <tr>
          <th style={headStyle}>pass</th>
          <th style={cellStyle}>warm-up</th>
          <th style={cellStyle}>{metric}</th>
        </tr>
      </thead>
      <tbody>
        {d.passes.map((p) => (
          <tr key={p.index}>
            <td style={headStyle}>{p.index + 1}</td>
            <td style={cellStyle}>{p.warmup ? "yes" : "no"}</td>
            <td style={cellStyle}>{fmtNum(p.value, 2)}</td>
          </tr>
        ))}
      </tbody>
    </table>
  );
  const measuredN = d.passes.filter((p) => !p.warmup && p.value != null).length;
  return (
    <VizFrame
      title={title}
      takeaway={d.takeaway}
      n={nLabel(measuredN, "measured pass")}
      caveat="band = min to max of measured passes; dashed = mean; orange = trend"
      summary={summary}
      table={table}
      rows={() => ({
        headers: ["Pass", "Warm-up", `Value (${metric})`],
        rows: d.passes.map((p) => [p.index + 1, p.warmup ? "yes" : "no", csvCell(p.value)]),
      })}
    >
      <DriftBand d={d} />
    </VizFrame>
  );
}
