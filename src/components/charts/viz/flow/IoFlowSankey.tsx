// IoFlowSankey: live process -> top folder -> drive. Link width = bytes/s. Read and write are separate strands
// (--read above --write) in each link. Widths tween between frames so the flow glides rather than jumps.
import { useEffect, useMemo, useRef, useState } from "react";
import "./flow.css";
import type { FNode } from "../../../../types";
import { csvCell } from "../../../../export/chartRows";
import { buildSankey, layoutSankey, stepTween, type FlowModel } from "./sankeyData";
import { categoricalPalette, fmtRate, isUnresolvedGroup, isUnresolvedProgramLabel, OTHER, UNRESOLVED_REASON } from "./shared";
import { ChartExport } from "../../../ChartExport";

const W = 1000;
const H = 520;

export function IoFlowSankey({ root, folders = 6, programs = 6 }: { root: FNode | null; folders?: number; programs?: number }) {
  const model: FlowModel = useMemo(() => buildSankey(root, { folders, programs }), [root, folders, programs]);
  const targets = useMemo(() => new Map(model.links.map((l) => [l.id, l.bps])), [model]);

  const [shown, setShown] = useState<Map<string, number>>(() => new Map());
  const shownRef = useRef(shown);
  useEffect(() => {
    let raf = 0;
    const tick = () => {
      const { next, moving } = stepTween(shownRef.current, targets, 0.25);
      shownRef.current = next;
      setShown(next);
      if (moving) raf = requestAnimationFrame(tick);
    };
    raf = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(raf);
  }, [targets]);

  const drawn: FlowModel = useMemo(
    () => ({ ...model, links: model.links.map((l) => ({ ...l, bps: shown.get(l.id) ?? l.bps })) }),
    [model, shown],
  );
  // The drawing height follows the node count (layoutSankey grows it past H when many nodes need the room).
  // The viewBox is the box's real width (560 to 1000), so a label's font size is its screen size: no scale-down at 700 px.
  const boxRef = useRef<HTMLDivElement>(null);
  const [drawW, setDrawW] = useState(W);
  useEffect(() => {
    const el = boxRef.current;
    if (!el) return;
    const apply = () => setDrawW(Math.round(Math.min(W, Math.max(560, el.clientWidth))));
    apply();
    const ro = new ResizeObserver(apply);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);
  const geo = useMemo(() => layoutSankey(drawn, drawW, H), [drawn, drawW]);
  // The svg scales its drawing down when its height is capped; labels are sized in drawing units to keep their screen size.
  const svgRef = useRef<SVGSVGElement>(null);
  const [labelScale, setLabelScale] = useState(1);
  useEffect(() => {
    const el = svgRef.current;
    if (!el) return;
    const apply = () => {
      const r = el.getBoundingClientRect();
      if (r.width > 0 && r.height > 0) setLabelScale(Math.min(r.width / drawW, r.height / geo.height));
    };
    apply();
    const ro = new ResizeObserver(apply);
    ro.observe(el);
    return () => ro.disconnect();
  }, [drawW, geo.height]);
  const [hover, setHover] = useState<string | null>(null);
  const label = new Map(model.nodes.map((n) => [n.id, n.label]));
  const theme = typeof document !== "undefined" ? document.documentElement.getAttribute("data-theme") : null;
  const palette = categoricalPalette(theme);
  const progIndex = new Map<string, number>();
  model.nodes.filter((n) => n.col === 0).forEach((n, i) => progIndex.set(n.id, i));
  const hovered = hover ? geo.links.find((l) => l.id === hover) : null;
  const maxLinkBps = geo.links.reduce((m, l) => Math.max(m, l.bps), 0);
  const colXs = [0, 1, 2].map((col) => {
    const first = geo.nodes.find((n) => n.col === col);
    return first ? first.x : null;
  });

  return (
    <figure className="viz-flow-fig" aria-label="Process to folder to drive flow">
      <div className="cb-head">
        <figcaption className="viz-flow-cap">
          <strong>Where the I/O goes</strong> <span className="viz-flow-unit">link width = bytes/s (max {fmtRate(maxLinkBps)})</span>
          <p className="viz-flow-take">{model.takeaway}</p>
        </figcaption>
        <ChartExport
          title="I/O flow sankey"
          rows={() => ({
            headers: ["Source", "Target", "Direction", "Throughput (B/s)"],
            rows: model.links.map((l) => [
              label.get(l.from) ?? l.from,
              label.get(l.to) ?? l.to,
              l.dir === "r" ? "read" : "write",
              csvCell(l.bps),
            ]),
          })}
        />
      </div>
      <ul className="viz-flow-legend" aria-label="Flow legend">
        <li><i style={{ background: "var(--read)" }} />Read strand</li>
        <li><i style={{ background: "var(--write)" }} />Write strand</li>
        <li><i style={{ background: "var(--muted)" }} />Other / unattributed</li>
        <li className="viz-flow-unit">Scale: thickest link = {fmtRate(maxLinkBps)}</li>
      </ul>
      <div ref={boxRef} className="viz-flow-box" style={{ position: "relative" }}>
        <svg ref={svgRef} className="viz-flow-sankey" viewBox={`0 0 ${drawW} ${geo.height + 24}`} width="100%" role="img" aria-label="Storage I/O flow from sources to drives; the table below gives the same values" aria-describedby="viz-flow-sankey-text">
          {colXs[0] != null && <text x={colXs[0]} y={14} textAnchor="end" className="viz-flow-axis" fontWeight={600}>Programs</text>}
          {colXs[1] != null && <text x={colXs[1] + 6} y={14} textAnchor="middle" className="viz-flow-axis" fontWeight={600}>Folders</text>}
          {colXs[2] != null && <text x={colXs[2] + 18} y={14} textAnchor="start" className="viz-flow-axis" fontWeight={600}>Drives</text>}
          <g transform="translate(0, 20)">
          {geo.links.map((l) => (
            <path
              key={l.id}
              d={l.d}
              fill="none"
              strokeWidth={Math.max(1, l.w)}
              style={{ stroke: l.dir === "r" ? "var(--read)" : "var(--write)", opacity: hover && hover !== l.id ? 0.25 : 0.55 }}
              onMouseEnter={() => setHover(l.id)}
              onMouseLeave={() => setHover(null)}
            >
              <title>{`${label.get(l.from)} to ${label.get(l.to)}, ${l.dir === "r" ? "read" : "write"} ${fmtRate(l.bps)}`}</title>
            </path>
          ))}
          {geo.nodes.map((n) => (
            <g key={n.id}>
              {isUnresolvedGroup(n.label) && <title>{UNRESOLVED_REASON}</title>}
              <rect
                x={n.x}
                y={n.y}
                width={12}
                height={Math.max(n.h, n.bps > 0 ? 2 : 0)}
                rx={2}
                style={{ fill: n.col === 0 && n.label !== OTHER && !isUnresolvedProgramLabel(n.label) ? palette[progIndex.get(n.id) ?? 0] ?? "var(--muted)" : "var(--muted)" }}
              />
              <text
                x={n.col === 2 ? n.x + 18 : n.col === 0 ? n.x - 6 : n.x + 18}
                y={n.y + Math.max(n.h, 10) / 2 + 4}
                textAnchor={n.col === 0 ? "end" : "start"}
                className="viz-flow-label"
                style={{ fontSize: Math.max(13, 11 / labelScale) }}
                stroke="var(--popup)"
                strokeWidth={3}
                paintOrder="stroke"
              >
                {n.label}
              </text>
            </g>
          ))}
          </g>
        </svg>
        {hovered && (
          <div className="viz-flow-tip" role="status">
            {label.get(hovered.from)} to {label.get(hovered.to)}: {hovered.dir === "r" ? "read" : "write"} {fmtRate(hovered.bps)}
          </div>
        )}
      </div>
      <p className="viz-flow-note">
        {model.folderCount} folders shown (top by rate, rest in Other per drive). n = {model.links.length} links.
        {model.unknownOps > 0 ? ` ${model.unknownOps} unknown-byte ops are counted but not drawn as width.` : ""}
      </p>
      <details>
        <summary>Table of this flow</summary>
        <table className="viz-flow-table" id="viz-flow-sankey-text">
          <thead>
            <tr><th>From</th><th>To</th><th>Direction</th><th>Rate</th></tr>
          </thead>
          <tbody>
            {model.links.map((l) => (
              <tr key={l.id}>
                <td>{label.get(l.from)}</td>
                <td>{label.get(l.to)}</td>
                <td>{l.dir === "r" ? "read" : "write"}</td>
                <td>{fmtRate(l.bps)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </details>
    </figure>
  );
}
