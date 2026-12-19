import { memo, useEffect, useId, useState } from "react";
import { useTabList } from "../useTabList";
import { procIcon } from "../api";
import type { FeedEv, FNode, ProcTop, TopItem, Tops } from "../types";
import { baseName, fmtAgo, fmtBytes, fmtCount, fmtRate, fmtTime, parentPath } from "../format";
import { downloadCsv } from "../exportCsv";
import { BYTES_UNKNOWN_LABEL, feedBytesText, topValueText, unknownOpsText } from "../unknownBytes";
import { isUnresolvedPath, VOLUME_NOT_READ } from "./charts/viz/flow/shared";

/** Where a feed row happened: its folder, or "volume not read" when the capture could not read a path. */
const feedPlace = (p: string) => (isUnresolvedPath(p) ? VOLUME_NOT_READ : parentPath(p));

// ---------------- Process icon ----------------

export function ProcIcon({ name, exe }: { name: string; exe?: string | null }) {
  const [src, setSrc] = useState<string | null>(null);
  useEffect(() => {
    let live = true;
    procIcon(name, exe).then((s) => live && setSrc(s));
    return () => {
      live = false;
    };
  }, [name, exe]);
  if (src) return <img className="picon" src={src} alt="" />;
  return <span className="picon fallback" aria-hidden="true">{name.slice(0, 1).toUpperCase()}</span>;
}

// ---------------- Heat bar ----------------

function HeatBar({ hr, hw, max }: { hr: number; hw: number; max: number }) {
  const s = (v: number) => (max > 0 ? Math.max(0, Math.min(100, (Math.sqrt(v) / Math.sqrt(max)) * 100)) : 0);
  return (
    <span className="heatbar" aria-hidden>
      <i className="r" style={{ width: s(hr) + "%" }} />
      <i className="w" style={{ width: s(hw) + "%" }} />
    </span>
  );
}

// ---------------- Top lists ----------------

interface TopsProps {
  tops: Tops | null;
  onPath: (p: string, isFile: boolean) => void;
  onProc: (name: string) => void;
  onContext: (p: string, x: number, y: number) => void;
}

export const TopLists = memo(function TopLists({ tops, onPath, onProc, onContext }: TopsProps) {
  const [tab, setTab] = useState<"files" | "folders" | "procs">("files");
  const listId = useId();
  const topKinds = ["files", "folders", "procs"] as const;
  const topTabs = useTabList({ count: topKinds.length, selected: topKinds.indexOf(tab), onSelect: (i) => setTab(topKinds[i]) });
  const items: (TopItem | ProcTop)[] = tops ? tops[tab] : [];
  const max = items.reduce((m, x) => Math.max(m, x.hr, x.hw), 1);
  return (
    <section className="tops glass" aria-label="Hottest items">
      <header className="panel-head">
        <span className="panel-title">Hottest</span>
        <div className="seg small" role="tablist">
          {(
            [
              ["files", "Files"],
              ["folders", "Folders"],
              ["procs", "Processes"],
            ] as const
          ).map(([k, l], i) => (
            <button key={k} role="tab" aria-controls={listId} {...topTabs.tab(i)} aria-selected={tab === k} className={tab === k ? "on" : ""} onClick={() => setTab(k)}>
              {l}
            </button>
          ))}
        </div>
      </header>
      <ol id={listId} className="top-list">
        {items.length === 0 && <li className="empty">Nothing hot right now.</li>}
        {tab === "procs"
          ? (items as ProcTop[]).map((p) => (
              <li key={p.name}>
                <button className="row" onClick={() => onProc(p.name)} title={`Filter the map to ${p.name}`}>
                  <ProcIcon name={p.name} exe={p.exe} />
                  <span className="name">{p.name}</span>
                  <HeatBar hr={p.hr} hw={p.hw} max={max} />
                  <span className="val mono" title={(p.uo ?? 0) > 0 ? unknownOpsText(p.uo) : undefined}>
                    {p.hr + p.hw <= 1 && (p.uo ?? 0) > 0 && p.rb + p.wb === 0 ? BYTES_UNKNOWN_LABEL : fmtRate(p.hr + p.hw)}
                  </span>
                </button>
              </li>
            ))
          : (items as TopItem[]).map((it) => (
              <li key={it.p}>
                <button
                  className="row"
                  onClick={() => onPath(it.p, tab === "files")}
                  onContextMenu={(e) => {
                    e.preventDefault();
                    onContext(it.p, e.clientX, e.clientY);
                  }}
                  title={it.p}
                >
                  <span className="name">
                    {baseName(it.p)}
                    <small className="mono">{parentPath(it.p)}</small>
                  </span>
                  <HeatBar hr={it.hr} hw={it.hw} max={max} />
                  <span className="val mono" title={(it.uo ?? 0) > 0 ? unknownOpsText(it.uo) : undefined}>{topValueText(it)}</span>
                </button>
              </li>
            ))}
      </ol>
    </section>
  );
});

// ---------------- Live feed ----------------

interface FeedProps {
  items: FeedEv[];
  paused: boolean;
  onPause: () => void;
  onPath: (p: string) => void;
  onContext: (p: string, x: number, y: number) => void;
  sampling: boolean;
  fullView?: boolean;
}

function compactPath(p: string, max = 34): string {
  if (!p || p.length <= max) return p;
  const parts = p.split("\\").filter(Boolean);
  if (parts.length <= 2) return p.slice(0, max - 1) + "…";
  const tail = parts.slice(-2).join("\\");
  const root = parts[0];
  if (root.length + tail.length + 3 <= max) return `${root}\\…\\${tail}`;
  return "…\\" + tail.slice(-(max - 2));
}

export const Feed = memo(function Feed({ items, paused, onPause, onPath, onContext, sampling, fullView }: FeedProps) {
  const [q, setQ] = useState("");
  const ql = q.trim().toLowerCase();
  const shown = ql ? items.filter((e) => e.p.toLowerCase().includes(ql) || e.pr.toLowerCase().includes(ql) || e.op.includes(ql)) : items;
  return (
    <section className={fullView ? "feed full-feed" : "feed glass"} aria-label="Live event feed">
      <header className="panel-head">
        <span className="panel-title">Live feed</span>
        <span className="dim small mono">{shown.length} events</span>
        {sampling && <span className="badge warn" title="Events are arriving faster than MapIO can take them in; some are being skipped.">sampling</span>}
        <input className="feed-q" placeholder="Filter by path, process, or op…" value={q} onChange={(e) => setQ(e.target.value)} aria-label="Filter feed" />
        {fullView && (
          <button
            className="btn"
            title="Export to CSV"
            disabled={shown.length === 0}
            onClick={() =>
              downloadCsv(
                "mapio-feed",
                ["timestamp", "op", "process", "path", "bytes"],
                shown.map((e) => [new Date(e.t).toISOString(), e.op, e.pr, e.p, e.bytes_unknown ? BYTES_UNKNOWN_LABEL : e.b]),
              )
            }
          >
            Export CSV
          </button>
        )}
        <button className={"icon-btn" + (paused ? " on" : "")} onClick={onPause} aria-pressed={paused} title={paused ? "Resume feed" : "Pause feed"}>
          {paused ? "▶" : "❚❚"}
        </button>
      </header>
      {fullView && (
        <div className="frow fhead" aria-hidden>
          <span>Time</span>
          <span>Op</span>
          <span>Process</span>
          <span>File &amp; path</span>
          <span style={{ textAlign: "right" }}>Size</span>
        </div>
      )}
      <ul className="feed-list" aria-live="off">
        {shown.length === 0 && <li className="empty">{items.length ? "No events match." : "Waiting for file activity…"}</li>}
        {shown.map((e, i) => (
          <li key={e.k ?? e.t + e.p + i}>
            <button
              className="frow"
              onClick={() => onPath(e.p)}
              onContextMenu={(ev) => {
                ev.preventDefault();
                onContext(e.p, ev.clientX, ev.clientY);
              }}
              title={`${e.pr} · ${isUnresolvedPath(e.p) ? VOLUME_NOT_READ : e.p}`}
            >
              <span className="ft mono">{fmtTime(e.t)}</span>
              <span className={"op " + e.op}>{e.op}</span>
              {fullView ? (
                <>
                  <span className="fproc mono">{e.pr}</span>
                  <span className="fp">
                    <b>{baseName(e.p)}</b>
                    <small className="mono">{feedPlace(e.p)}</small>
                  </span>
                </>
              ) : (
                <span className="fp">
                  <b>{baseName(e.p)}</b>
                  <small className="mono">
                    {e.pr} · {compactPath(feedPlace(e.p))}
                  </small>
                </span>
              )}
              <span className={"fb mono" + (e.bytes_unknown ? " unknown" : "")}>{feedBytesText(e)}</span>
            </button>
          </li>
        ))}
      </ul>
    </section>
  );
});

// ---------------- Tooltip ----------------

export function Tooltip({ node, x, y }: { node: FNode; x: number; y: number }) {
  const W = Math.min(320, window.innerWidth - 16);
  const left = Math.max(8, Math.min(x + 16, window.innerWidth - W - 8));
  const top = Math.max(8, Math.min(y + 16, window.innerHeight - 240));
  return (
    <div className="tooltip glass strong" style={{ left, top, width: W }} role="tooltip">
      <div className="tt-path mono">{node.p || "This PC"}</div>
      <div className="tt-grid">
        <span className="k">Read now</span>
        <span className="v read mono">{fmtRate(node.hr)}</span>
        <span className="k">Write now</span>
        <span className="v write mono">{fmtRate(node.hw)}</span>
        <span className="k">Read in window</span>
        <span className="v mono">
          {fmtBytes(node.rb)} · {fmtCount(node.ro)} ops
        </span>
        <span className="k">Written in window</span>
        <span className="v mono">
          {fmtBytes(node.wb)} · {fmtCount(node.wo)} ops
        </span>
        {node.dl + node.rn > 0 && (
          <>
            <span className="k">Deletes / renames</span>
            <span className="v mono">
              {fmtCount(node.dl)} / {fmtCount(node.rn)}
            </span>
          </>
        )}
        {(node.uo ?? 0) > 0 && (
          <>
            <span className="k">Bytes unknown</span>
            <span className="v mono">{unknownOpsText(node.uo)}</span>
          </>
        )}
        <span className="k">Last access</span>
        <span className="v mono">
          {fmtTime(node.lt)} ({fmtAgo(node.lt)})
        </span>
      </div>
      {node.pr.length > 0 && (
        <div className="tt-procs">
          {node.pr.map(([n, r, w]) => (
            <span key={n} className="chip">
              <ProcIcon name={n} />
              {n}
              {r > 0 && <em className="mono read">↓{fmtBytes(r)}</em>}
              {w > 0 && <em className="mono write">↑{fmtBytes(w)}</em>}
            </span>
          ))}
        </div>
      )}
      <div className="tt-hint">{node.f ? "Double-click to open · right-click for more" : "Double-click to go in · right-click for more · Backspace to go up"}</div>
    </div>
  );
}
