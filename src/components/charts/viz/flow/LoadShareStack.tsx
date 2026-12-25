// LoadShareStack: who is loading one drive over time. Each bucket is a 100% stack of measured bytes by program
// (categorical slots, fixed order by busiest program; the rest is Other). Empty buckets are gaps (hatched, no bar).
// A bucket with only unknown-byte ops has no shares and is drawn as an outline, with its count stated.
import { useMemo, useRef } from "react";
import "./flow.css";
import type { ShareSample } from "./loadShareData";
import { csvCell } from "../../../../export/chartRows";
import { loadShare } from "./loadShareData";
import { categoricalPalette, fmtBytes, isUnresolvedProgram, OTHER, programLabel } from "./shared";
import { ChartExport } from "../../../ChartExport";

const W = 1000;
const H = 260;
const PAD_L = 40;
const PAD_B = 26;

export function LoadShareStack({ samples, drive, fromT, toT, bucketMs = 5000, topN = 6 }: {
  samples: ShareSample[];
  drive: string;
  fromT: number;
  toT: number;
  bucketMs?: number;
  topN?: number;
}) {
  const data = useMemo(() => loadShare(samples, drive, fromT, toT, bucketMs, topN), [samples, drive, fromT, toT, bucketMs, topN]);
  // Colors follow the program, not its rank in one frame: a program keeps its slot once it has one.
  const slots = useRef(new Map<string, number>());
  for (const p of data.programs) if (p !== OTHER && !slots.current.has(p)) slots.current.set(p, slots.current.size);
  const theme = typeof document !== "undefined" ? document.documentElement.getAttribute("data-theme") : null;
  const palette = categoricalPalette(theme);
  const colorOf = (p: string) => (p === OTHER || isUnresolvedProgram(p) ? "var(--muted)" : palette[slots.current.get(p) ?? 0] ?? "var(--muted)");
  const n = data.buckets.length;
  const colW = n > 0 ? (W - PAD_L) / n : 0;
  const plotH = H - PAD_B - 10;
  const totalBytes = new Map<string, number>();
  for (const b of data.buckets) for (const part of b?.parts ?? []) totalBytes.set(part.prog, (totalBytes.get(part.prog) ?? 0) + part.bytes);
  const gaps = data.buckets.filter((b) => b == null).length;
  const unknownOnly = data.buckets.filter((b) => b && b.known === 0 && b.unknownOps > 0).length;

  return (
    <figure className="viz-flow-fig" aria-label={`Load share on ${drive}`}>
      <div className="cb-head">
        <figcaption className="viz-flow-cap">
          <strong>Who is loading {drive}</strong> <span className="viz-flow-unit">100% = measured bytes in each {bucketMs / 1000} s bucket, stacked by program</span>
          <p className="viz-flow-take">{data.takeaway}</p>
        </figcaption>
        <ChartExport
          title={`Load share · ${drive}`}
          rows={() => ({
            headers: ["Timestamp (ISO)", "Drive", "Bucket (s)", "Program", "Bytes (B)", "Share (%)", "Unknown ops"],
            rows: data.buckets.flatMap((b) =>
              b == null
                ? []
                : b.parts.length
                  ? b.parts.map((part) => [
                      new Date(b.t).toISOString(),
                      drive,
                      bucketMs / 1000,
                      part.prog,
                      csvCell(part.bytes),
                      csvCell(part.share * 100),
                      b.unknownOps,
                    ])
                  : [[new Date(b.t).toISOString(), drive, bucketMs / 1000, "(unknown-byte ops)", "", "", b.unknownOps]],
            ),
          })}
        />
      </div>
      <div className="viz-flow-box">
        <svg viewBox={`0 0 ${W} ${H}`} width="100%" role="img" aria-label="Load share by drive over time; the table below gives the same values" aria-describedby="viz-flow-load-table">
          <defs>
            <pattern id="viz-flow-load-gap" width="6" height="6" patternUnits="userSpaceOnUse" patternTransform="rotate(45)">
              <line x1="0" y1="0" x2="0" y2="6" style={{ stroke: "var(--muted)" }} strokeWidth="1.5" />
            </pattern>
          </defs>
          {[0, 0.5, 1].map((f) => (
            <g key={f}>
              <line x1={PAD_L} x2={W} y1={10 + plotH * (1 - f)} y2={10 + plotH * (1 - f)} style={{ stroke: "var(--muted)" }} strokeOpacity={0.25} />
              <text x={PAD_L - 6} y={10 + plotH * (1 - f) + 4} textAnchor="end" className="viz-flow-axis">{Math.round(f * 100)}%</text>
            </g>
          ))}
          {data.buckets.map((b, i) => {
            const x = PAD_L + i * colW;
            if (b == null) {
              return <rect key={i} x={x} y={10} width={Math.max(0, colW - 1)} height={plotH} fill="url(#viz-flow-load-gap)" opacity={0.2} />;
            }
            if (b.known === 0) {
              return <rect key={i} x={x + 0.5} y={10 + 0.5} width={Math.max(0, colW - 2)} height={plotH - 1} fill="none" style={{ stroke: "var(--muted)" }} strokeDasharray="3 2" />;
            }
            let yTop = 10 + plotH;
            return (
              <g key={i}>
                {b.parts.map((part) => {
                  const h = part.share * plotH;
                  yTop -= h;
                  return (
                    <rect key={part.prog} x={x} y={yTop} width={Math.max(0, colW - 1)} height={Math.max(0, h)} style={{ fill: colorOf(part.prog) }}>
                      <title>{`${new Date(b.t).toTimeString().slice(0, 8)} ${programLabel(part.prog)}:${fmtBytes(part.bytes)} (${Math.round(part.share * 100)}%)`}</title>
                    </rect>
                  );
                })}
              </g>
            );
          })}
          {n > 0 && [...new Set([0, Math.floor(n / 2), n - 1])].map((i) => (
            <text
              key={i}
              x={i === n - 1 && i > 0 ? PAD_L + (i + 1) * colW : PAD_L + i * colW}
              y={H - 6}
              textAnchor={i === 0 ? "start" : i === n - 1 ? "end" : "middle"}
              className="viz-flow-axis"
            >
              {data.buckets[i] ? new Date(data.buckets[i]!.t).toTimeString().slice(0, 8) : new Date(fromT + i * bucketMs).toTimeString().slice(0, 8)}
            </text>
          ))}
        </svg>
      </div>
      <ul className="viz-flow-legend">
        {data.programs.map((p) => (
          <li key={p}>
            <i style={{ background: colorOf(p) }} /> {programLabel(p)} <span className="viz-flow-unit">{fmtBytes(totalBytes.get(p) ?? 0)}</span>
          </li>
        ))}
      </ul>
      <p className="viz-flow-note">
        n = {data.buckets.length} buckets; {gaps} empty (gap), {unknownOnly} with only unknown-byte ops (no shares). Shares exclude unknown bytes.
      </p>
      <table id="viz-flow-load-table" className="viz-flow-table viz-flow-sr">
        <caption>Load share on {drive}, per bucket</caption>
        <thead><tr><th>Time</th><th>Program</th><th>Share</th><th>Bytes</th></tr></thead>
        <tbody>
          {data.buckets.flatMap((b) =>
            (b?.parts ?? []).map((part) => (
              <tr key={`${b!.t}-${part.prog}`}>
                <td>{new Date(b!.t).toTimeString().slice(0, 8)}</td>
                <td>{programLabel(part.prog)}</td>
                <td>{Math.round(part.share * 100)}%</td>
                <td>{fmtBytes(part.bytes)}</td>
              </tr>
            )),
          )}
        </tbody>
      </table>
    </figure>
  );
}
