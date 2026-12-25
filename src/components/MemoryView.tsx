import { activateRowOnKey } from "../a11y";
import { CloseIcon } from "./Icons";
import { useEffect, useMemo, useRef, useState } from "react";
import { KeyedRing, framesAfter } from "../ringStore";
import { api } from "../api";
import type { SysFrame, SysHistPoint, SysProcHistPoint } from "../types";
import { fmtBytes, fmtCount } from "../format";
import { downloadCsv } from "../exportCsv";
import { LineChart, cssVar } from "./AxisChart";
import Treemap, { growthColor, type TreeItem } from "./Treemap";
import { Tile } from "./disks/shared";
import EndDialog, { type Victim } from "./EndProcess";
import { SysTopBar, usePinned } from "./SysControls";
import { SYS_RANGES, type SysRange } from "../sysPrefs";
import { ChartExport } from "./ChartExport";
import { csvCell, lineSeriesRows, treemapMemoryRows } from "../export/chartRows";

/**
 * Memory: how full RAM is and what fills it. A composition bar (programs, kernel, cache, free), a treemap of
 * programs sized by memory and coloured by how fast they are growing, charts with axes, and a table you can
 * filter and sort. Growth is measured against the same program a minute ago.
 */

interface Prog {
  name: string;
  exe: string;
  count: number;
  ws: number;
  priv: number;
  was: number; // working set about a minute ago
  hist: number[];
  pids: { pid: number; ws: number; priv: number }[];
}

type Sort = "ws" | "private" | "growth" | "count" | "name";
const SORTS: [Sort, string][] = [
  ["ws", "In memory now"],
  ["private", "Private bytes"],
  ["growth", "Growing fastest"],
  ["count", "Instances"],
  ["name", "Name"],
];

const GB = (b: number) => fmtBytes(b);

function useIsDark(): boolean {
  const [dark, setDark] = useState(() => document.documentElement.dataset.theme !== "light");
  useEffect(() => {
    const el = document.documentElement;
    const update = () => setDark(el.dataset.theme !== "light");
    update();
    const obs = new MutationObserver(update);
    obs.observe(el, { attributes: true, attributeFilter: ["data-theme"] });
    return () => obs.disconnect();
  }, []);
  return dark;
}

export default function MemoryView({ sys }: { sys: SysFrame[] }) {
  const dark = useIsDark();
  const [q, setQ] = useState("");
  const [sort, setSort] = useState<Sort>("ws");
  const [group, setGroup] = useState(true);
  const [onlyPinned, setOnlyPinned] = useState(false);
  const [sel, setSel] = useState<string | null>(null);
  const [ending, setEnding] = useState<Victim[] | null>(null);
  const [range, setRange] = useState<SysRange>("10m");
  const [dbHist, setDbHist] = useState<SysHistPoint[] | null>(null);
  const [procDbHist, setProcDbHist] = useState<SysProcHistPoint[] | null>(null);
  const [pawnioState, setPawnioState] = useState<{ busy: boolean; msg: string | null }>({ busy: false, msg: null });
  const { pinned, toggle: togglePin } = usePinned();
  const pinnedSet = useMemo(() => new Set(pinned), [pinned]);
  const last = sys[sys.length - 1];
  const isDbRange = range === "1h" || range === "6h" || range === "24h";
  const rangeSecs = SYS_RANGES.find(([k]) => k === range)?.[2] ?? 600;

  useEffect(() => {
    if (!isDbRange) {
      setDbHist(null);
      return;
    }
    let alive = true;
    const load = () => {
      const to = Math.floor(Date.now() / 1000);
      api.sysHistory(to - rangeSecs, to).then((rows) => alive && setDbHist(rows)).catch(() => {});
    };
    load();
    const id = setInterval(load, 15_000);
    return () => {
      alive = false;
      clearInterval(id);
    };
  }, [isDbRange, rangeSecs]);

  const liveSlice = useMemo(() => (range === "10m" ? sys.slice(-600) : sys), [sys, range]);

  // Rolling per-process working-set history: one column per new sys frame (O(processes) per second), instead of
  // rebuilding a map for every one of up to 600 frames on every update.
  const ring = useRef<{ store: KeyedRing; group: boolean; last: SysFrame | null } | null>(null);
  const memKey = (p: { name: string; pid: number }) => (group ? p.name : `${p.name} (${p.pid})`);
  const sumBy = (f: SysFrame) => {
    const m = new Map<string, number>();
    for (const p of f.procs) m.set(memKey(p), (m.get(memKey(p)) ?? 0) + p.working_set);
    return m;
  };
  const histStore = useMemo(() => {
    let r = ring.current;
    // New frames are found by position in the sliding window (not by time stamp: the clock can step back).
    const next = r && r.group === group ? framesAfter(sys, r.last) : { from: 0, reset: true };
    if (!r || next.reset) {
      r = { store: new KeyedRing(600), group, last: null };
      ring.current = r;
    }
    for (let i = next.from; i < sys.length; i++) r.store.push(sys[i].t, sumBy(sys[i]));
    if (sys.length) r.last = sys[sys.length - 1];
    return r.store;
    // sumBy/memKey depend only on `group`.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [sys, group]);

  const progs = useMemo(() => {
    if (!last) return [] as Prog[];
    const back = Math.min(60, sys.length - 1);
    const old = sys[sys.length - 1 - back];
    const key = memKey;
    const oldMap = sumBy(old);
    const m = new Map<string, Prog>();
    for (const p of last.procs) {
      const k = key(p);
      // `hist` is filled only for the selected process (the one chart that shows it), from the ring.
      const e = m.get(k) ?? { name: k, exe: p.name, count: 0, ws: 0, priv: 0, was: oldMap.get(k) ?? 0, hist: [] as number[], pids: [] };
      e.count++;
      e.ws += p.working_set;
      e.priv += p.private;
      e.pids.push({ pid: p.pid, ws: p.working_set, priv: p.private });
      m.set(k, e);
    }
    return [...m.values()];
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [sys, last, group]);

  const selectedBase = progs.find((p) => p.name === sel);
  const selected = useMemo(() => (selectedBase ? { ...selectedBase, hist: histStore.series(selectedBase.name, liveSlice.length) } : undefined), [selectedBase, histStore, liveSlice.length]);

  useEffect(() => {
    if (!isDbRange || !selected) {
      setProcDbHist(null);
      return;
    }
    let alive = true;
    const load = () => {
      const to = Math.floor(Date.now() / 1000);
      api.sysProcHistory(selected.exe, to - rangeSecs, to).then((rows) => alive && setProcDbHist(rows)).catch(() => {});
    };
    load();
    const id = setInterval(load, 15_000);
    return () => {
      alive = false;
      clearInterval(id);
    };
  }, [isDbRange, rangeSecs, selected?.exe]);

  if (!last) return <div className="dk-empty"><p>Reading memory…</p></div>;
  const r = last.ram;
  const growth = (p: Prog) => (p.was > 0 ? p.ws - p.was : 0);
  const ql = q.trim().toLowerCase();
  const rows = progs
    .filter((p) => (!onlyPinned || pinnedSet.has(p.exe)) && (!ql || p.name.toLowerCase().includes(ql)))
    .sort((a, b) => (sort === "name" ? a.name.localeCompare(b.name) : sort === "private" ? b.priv - a.priv : sort === "growth" ? growth(b) - growth(a) : sort === "count" ? b.count - a.count : b.ws - a.ws));
  const pinnedProgs = progs.filter((p) => pinnedSet.has(p.exe));

  // composition of physical memory
  const sumWs = progs.reduce((a, p) => a + p.ws, 0);
  const programs = Math.min(sumWs, r.in_use);
  const kernel = Math.min(r.kernel_nonpaged + r.kernel_paged, Math.max(0, r.in_use - programs));
  const other = Math.max(0, r.in_use - programs - kernel);
  const free = Math.max(0, r.total - r.in_use - r.modified - r.standby);
  const segs: { k: string; v: number; c: string; tip: string }[] = [
    { k: "Programs", v: programs, c: "#e3b45a", tip: "Memory held by running programs (working sets of the biggest 80 processes)" },
    { k: "Kernel and drivers", v: kernel, c: "#c1566a", tip: "Paged and non-paged pools" },
    { k: "Other in use", v: other, c: "#7c8aa0", tip: "Shared, driver-locked and everything not named above" },
    { k: "Modified", v: r.modified, c: "#d98c3f", tip: "Changed pages waiting to be written to drive" },
    { k: "Standby (cache)", v: r.standby, c: "#4fa3a5", tip: "Cached data Windows can reuse at once" },
    { k: "Free", v: free, c: "#566074", tip: "Unused" },
  ];
  const col = (f: (s: SysFrame) => number) => liveSlice.map(f);
  const useDb = isDbRange && dbHist && dbHist.length > 1;
  const stepS = useDb ? Math.max(1, (dbHist[dbHist.length - 1].sec - dbHist[0].sec) / Math.max(1, dbHist.length - 1)) : 1;
  const accent = cssVar("--accent", "#e3b45a");
  const read = cssVar("--read", "#22d3ee");
  const write = cssVar("--write", "#fbb024");
  const del = cssVar("--del", "#ff895b");

  const items: TreeItem[] = rows.slice(0, 60).map((p) => {
    const g = p.was > 0 ? (p.ws - p.was) / Math.max(p.ws, 1) : 0;
    const d = growth(p);
    return { key: p.name, label: p.name.replace(/\.exe/i, ""), value: p.ws, color: growthColor(g, dark), sub: `${GB(p.ws)}${p.count > 1 ? ` · ${p.count}×` : ""}`, title: `${p.name}\n${GB(p.ws)} in memory, ${GB(p.priv)} private\n${p.count} instance(s)\n${d >= 0 ? "+" : "−"}${GB(Math.abs(d))} in the last minute` };
  });

  const maxWs = Math.max(1, ...rows.map((p) => p.ws));
  const commitPct = r.commit_limit ? (r.commit / r.commit_limit) * 100 : 0;
  const usedPct = r.total ? (r.in_use / r.total) * 100 : 0;
  const unusedPct = (n: number) => `${((n / Math.max(1, r.total)) * 100).toFixed(1)}%`;

  return (
    <div className="mem-view" role="region" aria-label="Memory">
      <div className="dk-main">
        <SysTopBar sys={sys} range={range} onRange={setRange} mode="memory" />
        <div className="dk-top mem-top">
          <div className="dk-tiles">
            <Tile k="In use" a={`${GB(r.in_use)}`} sub={`${usedPct.toFixed(0)}% of ${GB(r.total)}`} />
            <Tile k="Available" a={GB(r.available)} sub={`standby ${GB(r.standby)} · free ${GB(free)}`} />
            <Tile k="Committed" a={GB(r.commit)} sub={`${commitPct.toFixed(0)}% of ${GB(r.commit_limit)} limit`} />
            <Tile k="Cache + kernel" a={GB(r.system_cache)} sub={`pools ${GB(r.kernel_nonpaged + r.kernel_paged)}`} />
            <Tile k="Paging" a={`${fmtCount(r.pages_per_s)}/s`} sub={`${fmtCount(r.faults_per_s)} faults/s`} />
            <Tile k="Compressed" a={GB(r.compressed)} sub="memory compression store" />
            <Tile k="Processes" a={fmtCount(r.processes)} sub={`${fmtCount(r.threads)} threads`} />
            <Tile k="Handles" a={fmtCount(r.handles)} />
            {r.dimm_temps && r.dimm_temps.length > 0 ? (
              r.dimm_temps.map(([lbl, t], idx) => (
                <Tile
                  key={`${lbl}-${idx}`}
                  k={lbl.replace(/Temperature|Temp/gi, "").trim() || `DIMM #${idx + 1}`}
                  a={`${t.toFixed(1)}°C`}
                  sub={t >= 60 ? "warm · check airflow" : "DIMM thermal sensor"}
                />
              ))
            ) : (
              <div className="dk-tile">
                <span className="k">RAM temperature</span>
                <div className="v">
                  <b>{r.temp_c != null ? `${r.temp_c.toFixed(1)}°C` : "–"}</b>
                </div>
                <span className="s">
                  {pawnioState.msg ? (
                    pawnioState.msg
                  ) : (
                    <button
                      type="button"
                      className="btn"
                      style={{ padding: "var(--sp-1) var(--sp-2)", fontSize: "var(--fs-xs)" }}
                      disabled={pawnioState.busy}
                      onClick={() => {
                        setPawnioState({ busy: true, msg: "Installing PawnIO…" });
                        api
                          .installPawnio()
                          .then((m) => setPawnioState({ busy: false, msg: m }))
                          .catch((e) => setPawnioState({ busy: false, msg: String(e) }));
                      }}
                    >
                      {pawnioState.busy ? "Installing…" : "Enable DIMM temps"}
                    </button>
                  )}
                </span>
              </div>
            )}
          </div>
        </div>

        <section className="dk-box">
          <div className="dk-sub">
            Where all {GB(r.total)} of RAM is · {usedPct.toFixed(0)}% in use
          </div>
          <div className="mem-bar" role="img" aria-label="Memory composition">
            {segs.map((s) => (
              <i key={s.k} style={{ width: unusedPct(s.v), background: s.c }} title={`${s.k}: ${GB(s.v)}\n${s.tip}`} />
            ))}
          </div>
          <div className="mem-key">
            {segs.map((s) => (
              <span key={s.k} title={s.tip}>
                <i style={{ background: s.c }} /> {s.k} <b className="mono">{GB(s.v)}</b>
              </span>
            ))}
          </div>
        </section>

        {pinnedProgs.length > 0 && (
          <section className="dk-box pin-strip" aria-label="Pinned programs">
            <div className="dk-sub">Pinned programs · click to inspect history</div>
            <div className="pin-cards">
              {pinnedProgs.map((p) => {
                const d = growth(p);
                return (
                  <div
                    key={p.name}
                    role="button"
                    tabIndex={0}
                    className={"pin-card" + (sel === p.name ? " on" : "")}
                    onClick={() => setSel(sel === p.name ? null : p.name)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter" || e.key === " ") {
                        e.preventDefault();
                        setSel(sel === p.name ? null : p.name);
                      }
                    }}
                  >
                    <div className="pin-head">
                      <b>{p.exe}</b>
                      <button className="pin-x" title="Unpin" onClick={(e) => (e.stopPropagation(), togglePin(p.exe))}>
                        <CloseIcon />
                      </button>
                    </div>
                    <div className="mono">{GB(p.ws)}</div>
                    <div className="dim mono" style={{ color: Math.abs(d) < 1e6 ? undefined : d > 0 ? del : "#4fa3a5" }}>
                      {Math.abs(d) < 1e6 ? "steady" : `${d > 0 ? "+" : "−"}${GB(Math.abs(d))}/m`}
                    </div>
                  </div>
                );
              })}
            </div>
          </section>
        )}

        <div className="mem-tools">
          <input className="ft-q" placeholder="Filter programs…" value={q} onChange={(e) => setQ(e.target.value)} aria-label="Filter programs" />
          <label className="ft-sort">
            Sort
            <select value={sort} onChange={(e) => setSort(e.target.value as Sort)}>
              {SORTS.map(([k, l]) => (
                <option key={k} value={k}>
                  {l}
                </option>
              ))}
            </select>
          </label>
          <label className="ft-chk">
            <input type="checkbox" checked={group} onChange={(e) => setGroup(e.target.checked)} /> Group by program
          </label>
          <label className="ft-chk">
            <input type="checkbox" checked={onlyPinned} onChange={(e) => setOnlyPinned(e.target.checked)} /> Pinned only{pinned.length ? ` (${pinned.length})` : ""}
          </label>
          <span className="dim mem-legend">
            tile size = memory · color: <b style={{ color: "var(--read)" }}>shrinking</b> / gray steady / <b style={{ color: "var(--write)" }}>growing</b> vs a minute ago
          </span>
          <button
            className="btn"
            title="Export to CSV"
            disabled={rows.length === 0}
            onClick={() =>
              downloadCsv(
                "mapio-memory-processes",
                ["name", "pid_or_count", "working_set_bytes", "private_bytes", "growth_60s_bytes"],
                rows.map((p) => [p.name, group ? p.count : (p.pids[0]?.pid ?? p.count), p.ws, p.priv, growth(p)]),
              )
            }
          >
            Export CSV
          </button>
        </div>

        <section className="dk-box">
          <div className="cb-head">
            <div className="dk-sub">Memory by program</div>
            <ChartExport
              title="Memory by program"
              rows={() =>
                treemapMemoryRows(
                  items.map((it) => ({ key: it.key, label: it.label, bytes: it.value, sub: it.sub })),
                  `sort=${sort}${ql ? ` · filter=${ql}` : ""}`,
                )
              }
            />
          </div>

          <Treemap items={items} selected={sel} onSelect={(k) => setSel(sel === k ? null : k)} height={250} />
        </section>

        {selected && (
          <section className="dk-box mem-sel">
            <div className="cb-head">
              <div className="dk-sub">
                <b>{selected.name}</b> · {GB(selected.ws)} in memory · {GB(selected.priv)} private · {selected.count} instance(s) · {growth(selected) >= 0 ? "+" : "−"}
                {GB(Math.abs(growth(selected)))} in the last minute
              </div>
              <ChartExport
                title={`${selected.name} memory`}
                rows={() => {
                  const dbProc = isDbRange && procDbHist && procDbHist.length > 1;
                  const procStepS = dbProc ? Math.max(1, (procDbHist[procDbHist.length - 1].sec - procDbHist[0].sec) / Math.max(1, procDbHist.length - 1)) : 1;
                  return {
                    headers: dbProc
                      ? ["Sample index", "Elapsed (s)", "Program", "Working set (B)", "Private bytes (B)"]
                      : ["Sample index", "Elapsed (s)", "Program", "Working set (B)"],
                    rows: dbProc
                      ? procDbHist.map((p, i) => [i, Number((i * procStepS).toFixed(3)), `${selected.name} (${range})`, csvCell(p.ws), csvCell(p.priv_b)])
                      : selected.hist.map((v, i) => [i, i, `${selected.name} (${range})`, csvCell(v)]),
                  };
                }}
              />
            </div>
            <div className="end-row">
              <button className="btn" onClick={() => togglePin(selected.exe)}>
                {pinnedSet.has(selected.exe) ? "★ Pinned" : "☆ Pin program"}
              </button>
              <button className="btn end-btn" onClick={() => setEnding(selected.pids.map((p) => ({ pid: p.pid, name: selected.exe, mem: p.ws })))}>
                End {selected.count > 1 ? `all ${selected.count} instances` : "this process"}…
              </button>
              <span className="dim">Frees its memory by ending it. Unsaved work in it is lost.</span>
            </div>
            <div className="dk-grid">
              <LineChart
                title={selected.name}
                sub={range}
                height={120}
                stepS={isDbRange && procDbHist && procDbHist.length > 1 ? Math.max(1, (procDbHist[procDbHist.length - 1].sec - procDbHist[0].sec) / Math.max(1, procDbHist.length - 1)) : 1}
                yfmt={GB}
                series={
                  isDbRange && procDbHist && procDbHist.length > 1
                    ? [
                        { values: procDbHist.map((p) => p.ws), color: accent, label: `in memory (${range})` },
                        { values: procDbHist.map((p) => p.priv_b), color: read, label: "private", noFill: true },
                      ]
                    : [{ values: selected.hist, color: accent, label: `in memory (${range})` }]
                }
              />
              <table className="bn-table">
                <thead>
                  <tr>
                    <th className="l">process</th>
                    <th>in memory</th>
                    <th>private</th>
                  </tr>
                </thead>
                <tbody>
                  {[...selected.pids]
                    .sort((a, b) => b.ws - a.ws)
                    .slice(0, 8)
                    .map((p) => (
                      <tr key={p.pid}>
                        <td className="l mono">pid {p.pid}</td>
                        <td className="mono">{GB(p.ws)}</td>
                        <td className="mono">{GB(p.priv)}</td>
                      </tr>
                    ))}
                </tbody>
              </table>
            </div>
          </section>
        )}

        {ending && <EndDialog victims={ending} what="memory" onClose={() => (setEnding(null), setSel(null))} />}
        <div className="dk-grid">
          <section className="dk-box">
            <div className="cb-head">
              <div className="dk-sub">Memory over time · {range}</div>
              <ChartExport
                title={`Memory over time (${range})`}
                rows={() =>
                  lineSeriesRows({
                    stepS,
                    unitLabel: "B",
                    filterLabel: range,
                    series: useDb
                      ? [
                          { label: "In use", values: dbHist.map((s) => s.ram_used) },
                          { label: "Standby", values: dbHist.map((s) => s.ram_standby) },
                        ]
                      : [
                          { label: "In use", values: col((s) => s.ram.in_use) },
                          { label: "Standby", values: col((s) => s.ram.standby) },
                          { label: "Modified", values: col((s) => s.ram.modified) },
                        ],
                  })
                }
              />
            </div>
            <LineChart
              title="Memory over time"
              sub={range}
              height={130}
              stepS={stepS}
              yfmt={GB}
              series={
                useDb
                  ? [
                      { values: dbHist.map((s) => s.ram_used), color: accent, label: "in use" },
                      { values: dbHist.map((s) => s.ram_standby), color: read, label: "standby", noFill: true },
                    ]
                  : [
                      { values: col((s) => s.ram.in_use), color: accent, label: "in use" },
                      { values: col((s) => s.ram.standby), color: read, label: "standby", noFill: true },
                      { values: col((s) => s.ram.modified), color: write, label: "modified", noFill: true },
                    ]
              }
            />
          </section>
          <section className="dk-box">
            <div className="cb-head">
              <div className="dk-sub">Commit charge{useDb ? ` · ${range}` : " · dashed is the limit"}</div>
              <ChartExport
                title={`Commit charge (${range})`}
                rows={() =>
                  lineSeriesRows({
                    stepS,
                    unitLabel: "B",
                    filterLabel: range,
                    series: useDb
                      ? [{ label: "Committed", values: dbHist.map((s) => s.ram_commit) }]
                      : [
                          { label: "Committed", values: col((s) => s.ram.commit) },
                          { label: "Limit", values: col((s) => s.ram.commit_limit) },
                        ],
                  })
                }
              />
            </div>
            <LineChart
              title="Commit charge"
              sub={useDb ? range : "dashed is the limit"}
              height={130}
              stepS={stepS}
              yfmt={GB}
              series={
                useDb
                  ? [{ values: dbHist.map((s) => s.ram_commit), color: accent, label: "committed" }]
                  : [
                      { values: col((s) => s.ram.commit), color: accent, label: "committed" },
                      { values: col((s) => s.ram.commit_limit), color: del, dashed: true, label: "limit" },
                    ]
              }
            />
          </section>
          <section className="dk-box">
            <div className="cb-head">
              <div className="dk-sub">Paging · pages moved to or from drive, and page faults</div>
              <ChartExport
                title={`Paging (${range})`}
                rows={() =>
                  lineSeriesRows({
                    stepS,
                    unitLabel: "/s",
                    filterLabel: range,
                    series: useDb
                      ? [
                          { label: "Pages", values: dbHist.map((s) => s.pages_s) },
                          { label: "Faults", values: dbHist.map((s) => s.faults_s) },
                        ]
                      : [
                          { label: "Pages", values: col((s) => s.ram.pages_per_s) },
                          { label: "Faults", values: col((s) => s.ram.faults_per_s) },
                        ],
                  })
                }
              />
            </div>
            <LineChart
              title="Paging"
              sub={`pages/s and faults/s · ${range}`}
              height={130}
              stepS={stepS}
              yfmt={(v) => `${fmtCount(v)}/s`}
              series={
                useDb
                  ? [
                      { values: dbHist.map((s) => s.pages_s), color: del, label: "pages/s" },
                      { values: dbHist.map((s) => s.faults_s), color: read, label: "faults/s", noFill: true },
                    ]
                  : [
                      { values: col((s) => s.ram.pages_per_s), color: del, label: "pages/s" },
                      { values: col((s) => s.ram.faults_per_s), color: read, label: "faults/s", noFill: true },
                    ]
              }
            />
          </section>
          <section className="dk-box">
            <div className="cb-head">
              <div className="dk-sub">Kernel memory · {range === "10m" ? "live 10m" : "live"}</div>
              <ChartExport
                title="Kernel memory"
                rows={() =>
                  lineSeriesRows({
                    stepS: 1,
                    unitLabel: "B",
                    filterLabel: range === "10m" ? "live 10m" : "live",
                    series: [
                      { label: "Non-paged pool", values: col((s) => s.ram.kernel_nonpaged) },
                      { label: "Paged pool", values: col((s) => s.ram.kernel_paged) },
                      { label: "System cache", values: col((s) => s.ram.system_cache) },
                    ],
                  })
                }
              />
            </div>
            <LineChart
              title="Kernel memory"
              sub={range === "10m" ? "live 10m" : "live"}
              height={130}
              stepS={1}
              yfmt={GB}
              series={[
                { values: col((s) => s.ram.kernel_nonpaged), color: accent, label: "non-paged pool" },
                { values: col((s) => s.ram.kernel_paged), color: read, label: "paged pool", noFill: true },
                { values: col((s) => s.ram.system_cache), color: write, label: "system cache", noFill: true },
              ]}
            />
          </section>
        </div>

        <section className="dk-box bn-tablebox">
          <div className="dk-sub">
            {rows.length} {group ? "programs" : "processes"} · click a row to chart it
          </div>
          <table className="bn-table mem-table">
            <thead>
              <tr>
                <th><span className="sr-only">Pin</span></th>
                <th className="l">program</th>
                <th>×</th>
                <th>in memory</th>
                <th className="l">share</th>
                <th>private</th>
                <th>last minute</th>
              </tr>
            </thead>
            <tbody>
              {rows.slice(0, 80).map((p) => {
                const d = growth(p);
                const isPin = pinnedSet.has(p.exe);
                return (
                  <tr tabIndex={0} onKeyDown={activateRowOnKey} key={p.name} className={"br-tr" + (sel === p.name ? " sel" : "")} onClick={() => setSel(sel === p.name ? null : p.name)}>
                    <td>
                      <button className={"pin-btn" + (isPin ? " on" : "")} title={isPin ? "Unpin program" : "Pin program"} aria-label={isPin ? "Unpin program" : "Pin program"} onClick={(e) => (e.stopPropagation(), togglePin(p.exe))}>
                        {isPin ? "★" : "☆"}
                      </button>
                    </td>
                    <td className="l">
                      <b>{p.name}</b>
                    </td>
                    <td className="mono">{p.count}</td>
                    <td className="mono">{GB(p.ws)}</td>
                    <td className="l">
                      <span className="mem-share">
                        <i style={{ width: `${(p.ws / maxWs) * 100}%` }} />
                      </span>
                    </td>
                    <td className="mono">{GB(p.priv)}</td>
                    <td className="mono" style={{ color: Math.abs(d) < 1e6 ? undefined : d > 0 ? del : "#4fa3a5" }}>
                      {Math.abs(d) < 1e6 ? "steady" : `${d > 0 ? "+" : "−"}${GB(Math.abs(d))}`}
                    </td>
                  </tr>
                );
              })}
              {!rows.length && (
                <tr>
                  <td colSpan={7} className="dim" style={{ textAlign: "center", padding: "var(--sp-3) var(--sp-2)" }}>
                    No matching processes
                  </td>
                </tr>
              )}
            </tbody>
          </table>
        </section>
      </div>
    </div>
  );
}
