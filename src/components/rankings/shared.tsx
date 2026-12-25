import { memo, useEffect, useId, useRef, useState } from "react";
import { useTabList } from "../../useTabList";
import { api, type PhysicalDiskInfo } from "../../api";
import { fmtUs } from "../disks/units";
import { diskKey } from "../../diskTarget";
import type { DriveInfo, DriveTick, RankKind, RankRow, Rankings, Scope, DiskFrame } from "../../types";
import { DARK, LIGHT, baseName, fmtBinBytes, fmtBytes, fmtCount, fmtRate, parentPath, rgbCss, speedColor, speedLevel } from "../../format";
import { rankBytesText } from "../../unknownBytes";
import { ProcIcon } from "../Panels";
import { normDrive } from "../../drivePick";
import { fmtCapacity } from "../../driveCapacity";
import { driverShort } from "../../driveWays";
import { isUnresolvedPath, unresolvedGroupLabel, unresolvedProgramOf, VOLUME_NOT_READ } from "../charts/viz/flow/shared";

/** The name a ranking row shows: an unresolved key reads as its process → volume, the bare root as volume not read. */
function rankName(k: string, kind: RankKind, isProc: boolean): string {
  if (isUnresolvedPath(k)) {
    const prog = unresolvedProgramOf(k);
    return prog ? unresolvedGroupLabel(prog) : VOLUME_NOT_READ;
  }
  return isProc || kind === "drives" ? k : baseName(k) || k;
}

export const KINDS: [RankKind, string][] = [
  ["folders", "Folders"],
  ["files", "Files"],
  ["procs", "Programs"],
  ["drives", "Drives"],
];

export const SCOPE_LABEL: Record<Scope, string> = {
  live: "last minute",
  "5m": "last 5 min",
  "1h": "last hour",
  session: "this session",
  "24h": "last 24 hours",
};

export const refreshMs = (s: Scope) => (s === "1h" ? 10000 : s === "24h" ? 60000 : 3000);
export const rankCache = new Map<string, Rankings>();
export const setRankCache = (k: string, v: Rankings) => {
  rankCache.delete(k);
  rankCache.set(k, v);
  if (rankCache.size > 12) {
    const first = rankCache.keys().next().value;
    if (first !== undefined) rankCache.delete(first);
  }
};
export const cacheKey = (scope: Scope, kind: RankKind, focus: string, n: number) => `${scope}|${kind}|${focus}|${n}`;

/** Fetches a ranking and keeps it fresh for the chosen time window (with stale-while-revalidate cache). */
export function useRanking(scope: Scope, kind: RankKind, focus: string, n: number, active = true) {
  const k = cacheKey(scope, kind, focus, n);
  const [data, setData] = useState<Rankings | null>(() => rankCache.get(k) ?? null);
  const [err, setErr] = useState<string | null>(null);
  useEffect(() => {
    const cached = rankCache.get(k);
    if (cached) setData(cached);
    if (!active) return;
    let live = true;
    let t: number | undefined;
    const load = () => {
      api
        .rankings(scope, kind, focus, n)
        .then((r) => {
          if (!live) return;
          setRankCache(k, r);
          setData(r);
          setErr(null);
        })
        .catch((e) => live && setErr(String(e)))
        .finally(() => {
          if (live) t = window.setTimeout(load, refreshMs(scope));
        });
    };
    load();
    return () => {
      live = false;
      clearTimeout(t);
    };
  }, [k, scope, kind, focus, n, active]);
  return { data, err };
}

export function useAllRankings(scope: Scope, focus: string, n: number) {
  const [data, setData] = useState<Record<RankKind, Rankings | null>>(() => ({
    folders: rankCache.get(cacheKey(scope, "folders", focus, n)) ?? null,
    files: rankCache.get(cacheKey(scope, "files", focus, n)) ?? null,
    procs: rankCache.get(cacheKey(scope, "procs", focus, n)) ?? null,
    drives: rankCache.get(cacheKey(scope, "drives", focus, n)) ?? null,
  }));
  const [err, setErr] = useState<string | null>(null);
  useEffect(() => {
    setData({
      folders: rankCache.get(cacheKey(scope, "folders", focus, n)) ?? null,
      files: rankCache.get(cacheKey(scope, "files", focus, n)) ?? null,
      procs: rankCache.get(cacheKey(scope, "procs", focus, n)) ?? null,
      drives: rankCache.get(cacheKey(scope, "drives", focus, n)) ?? null,
    });
    let live = true;
    let t: number | undefined;
    const load = () => {
      api
        .rankingsAll(scope, focus, n)
        .then((all) => {
          if (!live) return;
          for (const kind of ["folders", "files", "procs", "drives"] as RankKind[]) {
            setRankCache(cacheKey(scope, kind, focus, n), all[kind]);
          }
          setData(all);
          setErr(null);
        })
        .catch((e) => live && setErr(String(e)))
        .finally(() => {
          if (live) t = window.setTimeout(load, refreshMs(scope));
        });
    };
    load();
    return () => {
      live = false;
      clearTimeout(t);
    };
  }, [scope, focus, n]);
  return { data, err };
}

export function Spark({ v, w = 64, h = 18 }: { v: number[]; w?: number; h?: number }) {
  if (!v.length) return <svg width={w} height={h} />;
  const mx = Math.max(1, ...v);
  const pts = v.map((x, i) => `${((i / Math.max(1, v.length - 1)) * w).toFixed(1)},${(h - 1 - (Math.sqrt(x / mx) * (h - 2))).toFixed(1)}`).join(" ");
  return (
    <svg className="spark" width={w} height={h} viewBox={`0 0 ${w} ${h}`} aria-hidden>
      <polyline points={`0,${h - 1} ${pts} ${w},${h - 1}`} className="spark-fill" />
      <polyline points={pts} className="spark-line" />
    </svg>
  );
}

export function Move({ row, hasPrev }: { row: RankRow; hasPrev: boolean }) {
  if (!hasPrev) return <span className="mv" />;
  if (row.prev == null) return <span className="mv new">new</span>;
  const d = row.prev - row.rank;
  if (d === 0) return <span className="mv same">•</span>;
  return <span className={"mv " + (d > 0 ? "up" : "down")}>{d > 0 ? `▲${d}` : `▼${-d}`}</span>;
}

export function RWBar({ rb, wb }: { rb: number; wb: number }) {
  const t = rb + wb || 1;
  return (
    <span className="rwbar" aria-hidden>
      <i className="r" style={{ width: `${(rb / t) * 100}%` }} />
      <i className="w" style={{ width: `${(wb / t) * 100}%` }} />
    </span>
  );
}

export interface RowsProps {
  listId?: string;
  data: Rankings | null;
  err?: string | null;
  kind: RankKind;
  compact: boolean;
  onPath: (p: string, isFile: boolean) => void;
  onProc: (name: string) => void;
  onContext: (p: string, isFile: boolean, x: number, y: number) => void;
}

export function RankRows({ data, err, kind, compact, listId, onPath, onProc, onContext }: RowsProps) {
  const rows = data?.rows ?? [];
  const max = rows.reduce((m, r) => Math.max(m, r.rb + r.wb), 1);
  if (err && !data) return <div className="empty br-err">Could not load rankings: {err}</div>;
  if (!data) return <div className="empty">Loading…</div>;
  if (!rows.length) return <div className="empty">Nothing recorded in this window.</div>;
  return (
    <ol id={listId} className={"rank-list" + (compact ? " compact" : "") + (kind === "procs" && !compact ? " fill" : "")}>
      {rows.map((r) => {
        const isProc = kind === "procs";
        const isFile = kind === "files";
        const now = r.hr + r.hw;
        return (
          <li key={r.k}>
            <button
              className="rrow"
              title={r.k}
              onClick={() => (isProc ? onProc(r.k) : onPath(r.k, isFile))}
              onContextMenu={(e) => {
                if (isProc) return;
                e.preventDefault();
                onContext(r.k, isFile, e.clientX, e.clientY);
              }}
            >
              <span className="rk mono">{r.rank}</span>
              <Move row={r} hasPrev={data.has_prev} />
              {!compact && (isProc ? <ProcIcon name={r.k} /> : <span />)}
              <span className="rname">
                {compact && isProc && <ProcIcon name={r.k} />}
                {rankName(r.k, kind, isProc)}
                {!compact && !isProc && kind !== "drives" && <small className="mono" title={parentPath(r.k)}>{parentPath(r.k)}</small>}
              </span>
              {compact ? (
                <>
                  <Spark v={r.trend} w={40} />
                  <span className="rtot2">
                    <span className="mono">{rankBytesText(r)}</span>
                    <span className={"mono rnow" + (now > 1024 ? " hot" : "")}>{now > 1024 ? fmtRate(now) : "idle"}</span>
                    <span className="rtrack"><span className="rbar" style={{ width: `${Math.max(3, Math.sqrt((r.rb + r.wb) / max) * 100)}%` }} /></span>
                  </span>
                </>
              ) : (
                <>
                  <span className="rtot">
                    <span className="rbar" style={{ width: `${Math.max(3, Math.sqrt((r.rb + r.wb) / max) * 100)}%` }} />
                    <span className="mono">{rankBytesText(r)}</span>
                  </span>
                  <RWBar rb={r.rb} wb={r.wb} />
                  <span className="mono dim rops">{fmtCount(r.ops)} ops</span>
                  <Spark v={r.trend} w={64} />
                  <span className={"mono rnow" + (now > 1024 ? " hot" : "")}>{now > 1024 ? fmtRate(now) : "idle"}</span>
                </>
              )}
            </button>
          </li>
        );
      })}
    </ol>
  );
}

export interface PanelProps {
  scope: Scope;
  focus: string;
  tab: RankKind;
  onTab: (k: RankKind) => void;
  onPath: (p: string, isFile: boolean) => void;
  onProc: (name: string) => void;
  onContext: (p: string, isFile: boolean, x: number, y: number) => void;
  onOpenFull: () => void;
}

/** Side panel: the hottest folders, files, programs or drives for the chosen window. */
export const RankPanel = memo(function RankPanel(p: PanelProps) {
  const listId = useId();
  const rankTabs = useTabList({ count: KINDS.length, selected: KINDS.findIndex(([k]) => k === p.tab), onSelect: (i) => p.onTab(KINDS[i][0]) });
  const { data, err } = useRanking(p.scope, p.tab, p.focus, 15);
  return (
    <section className="tops glass" aria-label="Rankings">
      <header className="panel-head">
        <button className="panel-title link" onClick={p.onOpenFull} title="Open the full Rankings view">
          Ranking ↗
        </button>
        <div className="seg small" role="tablist">
          {KINDS.map(([k, l], i) => (
            <button key={k} role="tab" aria-controls={listId} {...rankTabs.tab(i)} aria-selected={p.tab === k} className={p.tab === k ? "on" : ""} onClick={() => p.onTab(k)}>
              {l}
            </button>
          ))}
        </div>
      </header>
      <div className="rank-sub dim">
        By data moved, {SCOPE_LABEL[p.scope]}
        {p.focus ? ` in ${baseName(p.focus)}` : ""}
        {err ? ` · ${err.slice(0, 60)}` : ""}
      </div>
      <div className="rank-scroll">
        <RankRows data={data} err={err} kind={p.tab} listId={listId} compact onPath={p.onPath} onProc={p.onProc} onContext={p.onContext} />
      </div>
    </section>
  );
});

// ---------------- Drive strip ----------------

export interface DriveProps {
  theme: "dark" | "light";
  disks: DiskFrame[];
  subscribeTicks: (cb: (t: [number, DriveTick[]][]) => void) => () => void;
  onDrive: (d: string) => void;
  /** The drive the Disks / Benchmark view is showing. */
  selected?: string | null;
  /** Show an "All Drives" aggregated card at the start (used in Disks view). */
  showAll?: boolean;
  /** Title of the "All" card (the Capture pop-up says "All physical drives"). */
  allLabel?: string;
  onContext: (d: string, x: number, y: number) => void;
}

/** The drive strip is one row that scrolls sideways: a plain mouse wheel moves it instead of the page.
 *  Native listener because React's wheel handler is passive and cannot stop the page scrolling. */
export function wheelSideways(el: HTMLDivElement | null) {
  if (!el || el.dataset.wheel) return;
  el.dataset.wheel = "1";
  el.addEventListener(
    "wheel",
    (e) => {
      if (el.scrollWidth <= el.clientWidth || Math.abs(e.deltaY) <= Math.abs(e.deltaX)) return;
      e.preventDefault();
      el.scrollLeft += e.deltaY;
    },
    { passive: false },
  );
}

/** One chip per drive: used/free, speed now, glow graded by activity. */
export const DriveStrip = memo(function DriveStrip({ theme, disks, subscribeTicks, onDrive, onContext, selected, showAll, allLabel, benchRunning }: DriveProps & { benchRunning?: boolean }) {
  const [drives, setDrives] = useState<DriveInfo[]>([]);
  const [rates, setRates] = useState<Record<string, { r: number; w: number }>>({});
  const smooth = useRef<Record<string, { r: number; w: number }>>({});
  // Without live drive data the drivers come from the list of physical disks, read once.
  const [physical, setPhysical] = useState<PhysicalDiskInfo[]>([]);
  const live = disks.length > 0;
  // The list starts a helper process, so it is not read while a benchmark runs.
  useEffect(() => {
    if (live || benchRunning) return;
    let wanted = true;
    api.physicalDisks().then((list) => wanted && setPhysical(list)).catch(() => {});
    return () => {
      wanted = false;
    };
  }, [live, benchRunning]);
  const driverTip = (letter: string) => {
    const has = (disk: { letters: string[] }) => disk.letters.some((l) => normDrive(l) === normDrive(letter));
    const driver = (disks.find(has) ?? physical.find(has))?.driver;
    return driver ? `\nDriver: ${driverShort(driver)}` : "";
  };
  const drivesRef = useRef<DriveInfo[]>(drives);
  drivesRef.current = drives;
  useEffect(() => {
    let live = true;
    const load = () => api.drives().then((d) => live && setDrives(d)).catch(() => {});
    load();
    const id = setInterval(load, 5000);
    return () => {
      live = false;
      clearInterval(id);
    };
  }, []);
  useEffect(
    () =>
      subscribeTicks((ticks) => {
        if (!ticks.length) return;
        const last = ticks[ticks.length - 1][1];
        const next: Record<string, { r: number; w: number }> = {};
        const seen = new Set<string>();
        const allLetters = drivesRef.current.map((x) => x.d).concat(last.map((t) => t.d));
        for (const d of allLetters) {
          const key = normDrive(d);
          if (seen.has(key)) continue;
          seen.add(key);
          const t = last.find((x) => normDrive(x.d) === key);
          const prev = smooth.current[d] ?? smooth.current[key] ?? { r: 0, w: 0 };
          next[d] = { r: prev.r * 0.4 + (t?.r ?? 0) * 0.6, w: prev.w * 0.4 + (t?.w ?? 0) * 0.6 };
        }
        smooth.current = next;
        setRates(next);
      }),
    [subscribeTicks],
  );
  const pal = theme === "light" ? LIGHT : DARK;
  if (!drives.length) return null;
  const allTot = disks.reduce((a, d) => a + d.now.r_bps + d.now.w_bps, 0);
  const allLv = speedLevel(allTot);
  const allCol = speedColor(pal, allLv);
  const allActive = allTot > 4096;
  const backingUnknown = drives.some((x) => x.virtual_mount === null);
  const allUsed = drives.filter((x) => x.virtual_mount !== null && !x.virtual_mount).reduce((a, x) => a + Math.max(0, x.total - x.free), 0);
  const allRaw = disks.reduce((a, d) => a + d.size, 0) || drives.filter((x) => x.virtual_mount !== null && !x.virtual_mount).reduce((a, x) => a + x.total, 0);
  const allPct = allRaw > 0 ? Math.min(1, allUsed / allRaw) : 0;
  const allQd = disks.reduce((a, d) => a + d.now.qd_avg, 0);
  const allOps = disks.reduce((a, d) => a + d.now.r_iops + d.now.w_iops, 0);
  const allLat = allOps > 0 ? disks.reduce((a, d) => a + d.now.r_avg * d.now.r_iops + d.now.w_avg * d.now.w_iops, 0) / allOps : 0;
  const allPicked = showAll && (!selected || selected === "ALL");
  return (
    <div
      className="drive-strip"
      role="group"
      aria-label="Drives"
      ref={wheelSideways}
    >
      {showAll && (
        <button
          key="ALL"
          className={"drive" + (allActive ? " on" : "") + (allPicked ? " picked" : "")}
          style={{
            borderColor: allActive ? rgbCss(allCol, 0.55 + allLv * 0.4) : undefined,
            boxShadow: allActive ? `0 0 ${6 + allLv * 16}px ${rgbCss(allCol, 0.25 + allLv * 0.45)}` : undefined,
          }}
          title="Aggregated I/O across all physical drives"
          onClick={() => onDrive("ALL")}
        >
          <span className="dv-head">
            <b>{allLabel ?? "All Drives"}</b>
            <span className="dv-label">{backingUnknown && disks.length === 0 ? "drive count unknown" : disks.length ? `${disks.length} drives` : "no live data"}</span>
            <span className="dv-rate mono">
              {allActive ? fmtRate(allTot) : "idle"}
            </span>
          </span>
          <span className="dv-bar" aria-hidden>
            <i style={{ width: `${allPct * 100}%`, background: allPct > 0.9 ? "var(--write)" : undefined }} />
            {allActive && <em style={{ width: `${Math.max(4, allLv * 100)}%`, background: rgbCss(allCol, 0.9) }} />}
          </span>
          <span className="dv-meta mono">
            <span>{backingUnknown ? "mount backing unknown" : `${fmtCapacity(allUsed)} / ${fmtCapacity(allRaw)} raw`}</span>
            <span className="dv-link">Combined</span>
          </span>
          {disks.length > 0 && <span className="dv-perf mono">
            <span>QD {allQd.toFixed(allQd < 10 ? 1 : 0)}</span>
            <span>· {fmtUs(allLat)}</span>
            {allOps > 0 && <span>· {fmtCount(allOps)} IOPS</span>}
          </span>}
        </button>
      )}
      {drives.map((d) => {
        const r = rates[d.d] ?? { r: 0, w: 0 };
        const tot = r.r + r.w;
        const lv = speedLevel(tot);
        const col = speedColor(pal, lv);
        const used = d.total - d.free;
        const k = disks.find((x) => x.letters.some((l) => normDrive(l) === normDrive(d.d)));
        const raw = k && k.size > 0 ? k.size : d.total;
        const pct = d.virtual_mount ? 0 : d.total ? used / d.total : 0;
        const active = tot > 4096;
        return (
          <button
            key={d.d}
            className={"drive" + (active ? " on" : "") + (selected && normDrive(selected) === normDrive(d.d) ? " picked" : "")}
            style={{
              borderColor: active ? rgbCss(col, 0.55 + lv * 0.4) : undefined,
              boxShadow: active ? `0 0 ${6 + lv * 16}px ${rgbCss(col, 0.25 + lv * 0.45)}` : undefined,
            }}
            title={
              d.virtual_mount === null
                ? `${d.d}\nMount capacity: ${fmtBytes(d.total)} · Free: ${fmtBytes(d.free)}\nPhysical backing unknown`
                : d.virtual_mount
                ? `${d.d} ${d.label}\n${d.iface || "Virtual/cloud mount"} (backed by host drive — not additional storage)\nRead ${fmtRate(r.r)} · write ${fmtRate(r.w)}`
                : `${d.d} ${d.label}${driverTip(d.d)}${k ? `\n${k.model} · ${k.protocol || k.bus}${k.link ? ` · ${k.link}` : ""}` : d.iface ? `\n${d.iface}${d.link ? ` · ${d.link}` : ""}` : ""}\nUsed: ${fmtBytes(used)} (${fmtBinBytes(used)}) · Free: ${fmtBytes(d.free)}\nVolume: ${fmtBytes(d.total)} (${fmtBinBytes(d.total)}) · Raw drive: ${fmtBytes(raw)} (${fmtBinBytes(raw)})\nRead ${fmtRate(r.r)} · write ${fmtRate(r.w)}`
            }
            onClick={() => onDrive(d.d)}
            onContextMenu={(e) => {
              e.preventDefault();
              onContext(d.d, e.clientX, e.clientY);
            }}
          >
            <span className="dv-head">
              <b>{d.d}</b>
              <span className="dv-label">{d.label}</span>
              <span className="dv-rate mono">
                {active ? fmtRate(tot) : "idle"}
              </span>
            </span>
            <span className="dv-bar" aria-hidden>
              {!d.virtual_mount && <i style={{ width: `${pct * 100}%`, background: pct > 0.9 ? "var(--write)" : undefined }} />}
              {active && <em style={{ width: `${Math.max(4, lv * 100)}%`, background: rgbCss(col, 0.9) }} />}
            </span>
            <span className="dv-meta mono">
              <span>{d.virtual_mount === null ? `${fmtCapacity(used)} / ${fmtCapacity(d.total)} mount` : d.virtual_mount ? `${d.iface || "virtual mount"} · on host drive` : `${fmtCapacity(used)} / ${fmtCapacity(raw)} raw`}</span>
              {!d.virtual_mount && (k?.link || k?.bus || d.link || d.iface) && (
                <span className="dv-link">{k ? k.link || d.link || k.bus || d.iface : [d.link, d.iface].filter(Boolean).join(" · ")}</span>
              )}
            </span>
            {k && (
              <span className="dv-perf mono" title={`${k.protocol || k.bus}${k.link ? ` · ${k.link}` : ""} · Queue depth (average over the last second) and average drive latency`}>
                <span>QD {k.now.qd_avg.toFixed(k.now.qd_avg < 10 ? 1 : 0)}</span>
                {(() => {
                  const ops = k.now.r_iops + k.now.w_iops;
                  const lat = ops > 0 ? (k.now.r_avg * k.now.r_iops + k.now.w_avg * k.now.w_iops) / ops : 0;
                  return (
                    <>
                      <span>· {fmtUs(lat)}</span>
                      {ops > 0 && <span>· {fmtCount(ops)} IOPS</span>}
                      {k.health && k.health.temp_c > 0 && <span>· {Math.round(k.health.temp_c)}°C</span>}
                    </>
                  );
                })()}
              </span>
            )}
          </button>
        );
      })}
      {disks.filter((disk) => disk.letters.length === 0).map((disk) => {
        const key = diskKey(disk.n);
        const total = disk.now.r_bps + disk.now.w_bps;
        const level = speedLevel(total);
        const color = speedColor(pal, level);
        const active = total > 4096;
        const ops = disk.now.r_iops + disk.now.w_iops;
        const latency = ops > 0 ? (disk.now.r_avg * disk.now.r_iops + disk.now.w_avg * disk.now.w_iops) / ops : 0;
        return (
          <button
            key={key}
            className={`drive${active ? " on" : ""}${selected === key ? " picked" : ""}`}
            style={{
              borderColor: active ? rgbCss(color, 0.55 + level * 0.4) : undefined,
              boxShadow: active ? `0 0 ${6 + level * 16}px ${rgbCss(color, 0.25 + level * 0.45)}` : undefined,
            }}
            title={`Disk ${disk.n} · ${disk.model}\nNo volume · ${fmtBytes(disk.size)} raw\n${disk.protocol || disk.bus}${disk.link ? ` · ${disk.link}` : ""}${disk.driver ? `\nDriver: ${driverShort(disk.driver)}` : ""}`}
            onClick={() => onDrive(key)}
          >
            <span className="dv-head">
              <b>Disk {disk.n}</b>
              <span className="dv-label">{disk.model}</span>
              <span className="dv-rate mono">{active ? fmtRate(total) : "idle"}</span>
            </span>
            <span className="dv-bar" aria-hidden>{active && <em style={{ width: `${Math.max(4, level * 100)}%`, background: rgbCss(color, 0.9) }} />}</span>
            <span className="dv-meta mono">
              <span>No volume · {fmtBytes(disk.size)} raw</span>
              {(disk.link || disk.bus) && <span className="dv-link">{disk.link || disk.bus}</span>}
            </span>
            <span className="dv-perf mono">
              <span>QD {disk.now.qd_avg.toFixed(disk.now.qd_avg < 10 ? 1 : 0)}</span>
              <span>· {fmtUs(latency)}</span>
              {ops > 0 && <span>· {fmtCount(ops)} IOPS</span>}
              {disk.health && disk.health.temp_c > 0 && <span>· {Math.round(disk.health.temp_c)}°C</span>}
            </span>
          </button>
        );
      })}
    </div>
  );
});
