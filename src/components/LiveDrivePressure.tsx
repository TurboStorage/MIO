import { fmtRate } from "../format";
import { useEffect, useRef, useState } from "react";

export type PressurePoint = { read: number; write: number; pressure?: number };

/** A rolling view of throughput against observed queue depth or in-flight I/O. */
export default function LiveDrivePressure({ points, pressureLabel = "Queue depth" }: { points: PressurePoint[]; pressureLabel?: string }) {
  const container = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(400);
  useEffect(() => {
    if (!container.current) return;
    const observer = new ResizeObserver(([entry]) => {
      const next = Math.round(entry.contentRect.width);
      if (next > 0) setWidth((current) => current === next ? current : next);
    });
    observer.observe(container.current);
    return () => observer.disconnect();
  }, []);
  const recent = points.slice(-60).filter((p) => Number.isFinite(p.read) && Number.isFinite(p.write) && Number.isFinite(p.pressure ?? 0));
  const withPressure = recent.some((p) => p.pressure != null);
  const maxRate = Math.max(1, ...recent.map((p) => Math.max(0, p.read + p.write)));
  const maxPressure = Math.max(1, ...recent.map((p) => Math.max(0, p.pressure ?? 0)));
  const height = Math.min(320, Math.max(180, Math.round(width * 0.28)));
  const left = 48, right = Math.max(left + 1, width - 15), top = 12, bottom = height - 37;
  const x = (rate: number) => left + Math.max(0, rate) / maxRate * (right - left);
  const y = (pressure: number) => bottom - Math.max(0, pressure) / maxPressure * (bottom - top);
  return <div className="drive-pressure" ref={container} role="img" aria-label={`Live drive activity scatter: throughput versus ${withPressure ? pressureLabel : "read share"}, last ${recent.length} samples`}>
    {recent.length > 0 && recent.length < 60 && <span className="dim small" style={{ display: "block", marginBottom: "var(--sp-1)" }}>{recent.length} of 60 samples so far; the plot fills as they arrive</span>}
    <svg viewBox={`0 0 ${width} ${height}`}>
      {[0, 0.5, 1].map((fraction) => <g key={fraction}>
        <line x1={left} x2={right} y1={bottom - fraction * (bottom - top)} y2={bottom - fraction * (bottom - top)} stroke="var(--line, #465069)" strokeOpacity="0.45" />
        <text x={left - 6} y={bottom - fraction * (bottom - top) + 4} textAnchor="end" fill="var(--muted, #9aa1b5)" style={{ fontSize: "var(--fs-xs)" }}>{withPressure ? (maxPressure * fraction).toFixed(maxPressure < 10 ? 1 : 0) : `${Math.round(fraction * 100)}%`}</text>
      </g>)}
      <line x1={left} x2={left} y1={top} y2={bottom} stroke="var(--muted, #9aa1b5)" />
      <line x1={left} x2={right} y1={bottom} y2={bottom} stroke="var(--muted, #9aa1b5)" />
      {recent.map((point, index) => {
        const rate = Math.max(0, point.read + point.write);
        const vertical = withPressure ? point.pressure ?? 0 : rate > 0 ? point.read / rate : 0;
        return <circle key={index} cx={x(rate)} cy={y(withPressure ? vertical : vertical * maxPressure)} r={index === recent.length - 1 ? 5 : 3} fill={point.write > point.read ? "var(--write, #fbb024)" : "var(--read, #22d3ee)"} opacity={0.2 + 0.8 * (index + 1) / recent.length}>
          <title>{fmtRate(point.read)} read · {fmtRate(point.write)} write{withPressure ? ` · ${pressureLabel} ${vertical.toFixed(2)}` : ` · ${Math.round(vertical * 100)}% read`}</title>
        </circle>;
      })}
      <text x={(left + right) / 2} y={height - 8} textAnchor="middle" fill="var(--muted, #9aa1b5)" style={{ fontSize: "var(--fs-xs)" }}>Throughput · 0 to {fmtRate(maxRate)}</text>
    </svg>
    {!recent.length && <span className="dim small">Waiting for drive samples…</span>}
  </div>;
}
