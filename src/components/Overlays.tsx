import { APP_BUILD, APP_VERSION } from "../buildInfo";
import { CloseIcon } from "./Icons";
import { useCallback, useEffect, useId, useRef, useState } from "react";
import { api } from "../api";
import type { BenchRun, DriveInfo, HistoryState, PresetInfo, Settings, ViewFilters, Status } from "../types";
import { DEFAULT_FILTERS } from "../types";
import { compactRecordText, fmtBytes, humanizeBytes } from "../health";
import { capLoss, parseBounded, retentionLoss } from "../settingsDraft";
import { isAbsolutePath } from "../format";
import { LANES } from "../navigation";
import { searchPaletteItems } from "../paletteSearch";

// ---------------- Context menu ----------------

export interface MenuItem {
  label: string;
  hint?: string;
  disabled?: boolean;
  sep?: boolean;
  run?: () => void;
}

export function ContextMenu({ x, y, title, items, onClose }: { x: number; y: number; title: string; items: MenuItem[]; onClose: () => void }) {
  const ref = useRef<HTMLDivElement>(null);
  const [idx, setIdx] = useState(0);
  const actionable = items.filter((i) => !i.sep && !i.disabled);
  useEffect(() => {
    ref.current?.focus();
    const down = (e: MouseEvent) => {
      if (!ref.current?.contains(e.target as Node)) onClose();
    };
    window.addEventListener("mousedown", down);
    return () => window.removeEventListener("mousedown", down);
  }, [onClose]);
  const W = Math.min(260, window.innerWidth - 16);
  const H = items.length * 32 + 40;
  const left = Math.max(8, Math.min(x, window.innerWidth - W - 8));
  const top = Math.max(8, Math.min(y, window.innerHeight - H - 8));
  return (
    <div
      ref={ref}
      className="ctx glass strong"
      style={{ left, top, width: W }}
      role="menu"
      tabIndex={-1}
      onKeyDown={(e) => {
        if (e.key === "Escape") {
          e.preventDefault();
          onClose();
        } else if (e.key === "ArrowDown" && actionable.length) {
          e.preventDefault();
          setIdx((i) => (i + 1) % actionable.length);
        } else if (e.key === "ArrowUp" && actionable.length) {
          e.preventDefault();
          setIdx((i) => (i - 1 + actionable.length) % actionable.length);
        } else if (e.key === "Enter" && actionable.length) {
          e.preventDefault();
          actionable[idx]?.run?.();
          onClose();
        }
      }}
    >
      <div className="ctx-title mono" title={title}>
        {title}
      </div>
      {items.map((it, i) =>
        it.sep ? (
          <div key={i} className="ctx-sep" role="separator" />
        ) : (
          <button
            key={i}
            role="menuitem"
            disabled={it.disabled}
            className={actionable[idx] === it ? "active" : ""}
            onMouseEnter={() => setIdx(actionable.indexOf(it))}
            onClick={() => {
              it.run?.();
              onClose();
            }}
          >
            <span>{it.label}</span>
            {it.hint && <kbd>{it.hint}</kbd>}
          </button>
        ),
      )}
    </div>
  );
}

// ---------------- Command palette ----------------

export function Palette({ onClose, onPath, onProc, onRoute, drives = [], runs = [] }: {
  onClose: () => void;
  onPath: (p: string) => void;
  onProc: (n: string) => void;
  onRoute: (target: { lane?: string; view?: string; context?: { deviceId?: string; runId?: string } }) => void;
  drives?: DriveInfo[];
  runs?: BenchRun[];
}) {
  const [q, setQ] = useState("");
  const [res, setRes] = useState<{ paths: string[]; procs: string[] }>({ paths: [], procs: [] });
  const [idx, setIdx] = useState(0);
  const listId = useId();
  const optId = (i: number) => `${listId}-opt-${i}`;
  useEffect(() => {
    let active = true;
    const id = setTimeout(() => {
      api.search(q).then((r) => {
        if (!active) return;
        setRes(r);
        setIdx(0);
      }).catch(() => {});
    }, 90);
    return () => { active = false; clearTimeout(id); };
  }, [q]);
  const items = searchPaletteItems(q, { lanes: LANES, drives, runs, paths: res.paths, procs: res.procs });
  const go = (it?: (typeof items)[number]) => {
    if (!it) {
      const path = q.trim();
      if (isAbsolutePath(path)) onPath(path.startsWith("/") ? path.replace(/\/+$/, "") || "/" : path.replace(/\\+$/, ""));
      onClose();
      return;
    }
    if (it.kind === "path") onPath(it.v);
    else if (it.kind === "proc") onProc(it.v);
    else if (it.kind === "drive") onRoute({ lane: "drives", context: { deviceId: it.v } });
    else if (it.kind === "run") onRoute({ lane: "results", context: { runId: it.v } });
    else if (it.kind === "lane") onRoute({ lane: it.v });
    else onRoute({ view: it.v });
    onClose();
  };
  return (
    <div className="scrim" onMouseDown={onClose}>
      <div className="palette glass strong" role="dialog" aria-modal="true" aria-label="Search lanes, views, drives, saved runs, paths and processes" onMouseDown={(e) => e.stopPropagation()}>
        <input
          autoFocus
          value={q}
          placeholder="Find a lane, view, drive, saved run, path or process…"
          onChange={(e) => setQ(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Escape") onClose();
            if (e.key === "ArrowDown") { e.preventDefault(); if (items.length) setIdx((i) => Math.min(items.length - 1, i + 1)); }
            if (e.key === "ArrowUp") { e.preventDefault(); if (items.length) setIdx((i) => Math.max(0, i - 1)); }
            if (e.key === "Enter") go(items[idx]);
          }}
          aria-label="Search MapIO"
          role="combobox"
          aria-expanded="true"
          aria-autocomplete="list"
          aria-controls={listId}
          aria-activedescendant={items.length ? optId(idx) : undefined}
        />
        <ul id={listId} role="listbox" aria-label="Matches">
          {items.length === 0 && <li className="empty" role="none">No matches. Press Enter to open a typed path.</li>}
          {items.map((it, i) => (
            <li key={it.kind + it.v} role="none">
              <button id={optId(i)} tabIndex={-1} role="option" aria-selected={i === idx} className={i === idx ? "active" : ""} onMouseEnter={() => setIdx(i)} onClick={() => go(it)}>
                <span className={"kind " + it.kind}>{it.kind === "proc" ? "process" : it.kind === "path" ? "path" : it.kind === "run" ? "run" : it.kind}</span>
                <span>{it.label || it.v}</span>
                {it.kind === "run" && <span className="dim small mono" style={{ marginLeft: "auto" }}>{it.meta}</span>}
              </button>
            </li>
          ))}
        </ul>
        <footer><kbd>↑</kbd><kbd>↓</kbd> move <kbd>Enter</kbd> open <kbd>Esc</kbd> close</footer>
      </div>
    </div>
  );
}
// ---------------- Filters ----------------

export function FilterPanel({ value, onApply, onClose }: { value: ViewFilters; onApply: (f: ViewFilters) => void; onClose: () => void }) {
  const [f, setF] = useState<ViewFilters>(value);
  const [procs, setProcs] = useState(value.procs.join(", "));
  const [exts, setExts] = useState(value.exts.join(", "));
  const [minKb, setMinKb] = useState(value.min_io ? String(Math.round(value.min_io / 1024)) : "");
  useEffect(() => {
    setF(value);
    setProcs(value.procs.join(", "));
    setExts(value.exts.join(", "));
    setMinKb(value.min_io ? String(Math.round(value.min_io / 1024)) : "");
  }, [value]);
  const apply = () => {
    onApply({
      ...f,
      procs: procs.split(",").map((s) => s.trim()).filter(Boolean),
      exts: exts.split(",").map((s) => s.trim()).filter(Boolean),
      min_io: Math.max(0, Math.round(parseFloat(minKb || "0") * 1024)) || 0,
    });
    onClose();
  };
  return (
    <div className="scrim clear" onMouseDown={onClose}>
      <div
        className="filters glass strong"
        role="dialog"
        aria-modal="true"
        aria-label="Filters"
        onMouseDown={(e) => e.stopPropagation()}
        onKeyDown={(e) => {
          if (e.key === "Escape") onClose();
          else if (e.key === "Enter" && (e.target as HTMLElement).tagName === "INPUT") {
            e.preventDefault();
            apply();
          }
        }}
      >
        <h2 className="dlg-title">Filters</h2>
        <p className="muted">Applying a filter restarts the map so only matching activity is counted.</p>
        <fieldset>
          <legend>Operations</legend>
          {(["read", "write", "delete", "rename"] as const).map((k) => (
            <label key={k} className="check">
              <input type="checkbox" checked={f.ops[k]} onChange={(e) => setF({ ...f, ops: { ...f.ops, [k]: e.target.checked } })} />
              <span className={"op " + k}>{k}</span>
            </label>
          ))}
        </fieldset>
        <label className="field">
          <span>Processes (comma separated, partial names work)</span>
          <input value={procs} onChange={(e) => setProcs(e.target.value)} placeholder="chrome.exe, cargo" />
        </label>
        <label className="field">
          <span>File extensions</span>
          <input value={exts} onChange={(e) => setExts(e.target.value)} placeholder=".mp4, .dll" />
        </label>
        <label className="field">
          <span>Path pattern (text, or wildcards * and ?)</span>
          <input value={f.pattern} onChange={(e) => setF({ ...f, pattern: e.target.value })} placeholder="C:\Users\*\Documents" />
        </label>
        <label className="field">
          <span>Smallest read or write to count (KB)</span>
          <input value={minKb} onChange={(e) => setMinKb(e.target.value.replace(/[^\d.]/g, ""))} placeholder="0" inputMode="decimal" />
        </label>
        <div className="row-end">
          <button
            className="btn ghost"
            onClick={() => {
              onApply(DEFAULT_FILTERS);
              onClose();
            }}
          >
            Clear all
          </button>
          <button className="btn primary" onClick={apply}>
            Apply
          </button>
        </div>
      </div>
    </div>
  );
}

// ---------------- Settings ----------------

const MASS: [number, string][] = [
  [120, "2 minutes"],
  [600, "10 minutes"],
  [1800, "30 minutes"],
  [3600, "1 hour"],
];

const gb = (b: number) => fmtBytes(b);

/** History database state (history_state) and the manual "Compact history" action (history_compact). */
function HistoryStateBox({ h, reload }: { h: HistoryState | null; reload: () => void }) {
  const [asking, setAsking] = useState(false);
  const [msg, setMsg] = useState<{ ok: boolean; text: string } | null>(null);
  const [inFlight, setInFlight] = useState(false);
  const askBtn = useRef<HTMLButtonElement>(null);
  const dlg = useRef<HTMLDivElement>(null);
  // Focus moves into the confirmation when it opens and back to its button when it closes.
  const wasAsking = useRef(false);
  useEffect(() => {
    if (asking) dlg.current?.querySelector<HTMLButtonElement>("button")?.focus();
    else if (wasAsking.current) askBtn.current?.focus();
    wasAsking.current = asking;
  }, [asking]);
  if (!h) return null;
  // The running state comes from history_state, so it survives closing and reopening Settings.
  const running = !!h.compacting || inFlight;
  const compact = async () => {
    setAsking(false);
    setMsg(null);
    setInFlight(true);
    const p = api.historyCompact();
    reload();
    try {
      setMsg({ ok: true, text: humanizeBytes(await p) });
    } catch (e) {
      setMsg({ ok: false, text: `Not compacted: ${humanizeBytes(String(e))}` });
    }
    setInFlight(false);
    reload();
  };
  const last = compactRecordText(h.compact);
  return (
    <div className={"hist-state hs-" + (h.status === "off" ? "bad" : h.status === "recovered" ? "warn" : "ok")}>
      <p className="small">
        History database: <b>{h.status}</b> · {typeof h.data_bytes === "number" ? `${Math.round(h.data_bytes / 1048576).toLocaleString()} MiB in use of ${Math.round(h.cap_bytes / 1048576).toLocaleString()} MiB` : `limit ${Math.round(h.cap_bytes / 1048576).toLocaleString()} MiB`} · file {gb(h.size_bytes)}
        {h.oldest_sec != null && <> · goes back to {new Date(h.oldest_sec * 1000).toLocaleString()}</>}
        {(h.dropped_msgs ?? 0) > 0 && <> · {h.dropped_msgs} sends dropped</>}
        {(h.spilled_msgs ?? 0) > 0 && <> · {h.spilled_msgs} seconds spilled to disk ({h.replayed_msgs ?? 0} written back)</>}
        {h.failed_writes > 0 && <> · {h.failed_writes} failed writes</>}
        {h.maintenance_pending && <> · clean-up still running</>}
      </p>
      {h.error && <p className="small">{humanizeBytes(h.error)}</p>}
      {h.status === "recovered" && h.bad_file && (
        <p className="small">
          The damaged file was kept as <span className="mono">{h.bad_file}</span>.
        </p>
      )}
      {last && <p className="small muted">Last compaction: {last}</p>}
      {running && (
        <p className="small" role="status">
          Compacting… History recorded while it runs may be lost.
        </p>
      )}
      {h.convertible && !running && !asking && (
        <button ref={askBtn} className="btn" onClick={() => setAsking(true)} title="Rewrite the history file so it can shrink when old history is removed">
          Compact history…
        </button>
      )}
      {asking && (
        <div
          ref={dlg}
          className="hist-confirm"
          role="alertdialog"
          aria-modal="true"
          aria-labelledby="hc-title"
          aria-describedby="hc-desc"
          onKeyDown={(e) => {
            if (e.key === "Escape") {
              e.stopPropagation();
              setAsking(false);
            }
          }}
        >
          <p className="small" id="hc-title">
            <b>Compact the history database?</b>
          </p>
          <p className="small" id="hc-desc">
            Compacting writes a new copy of the history ({gb(h.size_bytes)}) and needs about {gb(h.size_bytes * 2.2)} free on the same drive. History recorded while it runs may be lost. The old file is kept as{" "}
            <span className="mono">history.db.pre-compact</span> until the next start.
          </p>
          <div className="row-end">
            <button className="btn ghost" onClick={() => setAsking(false)}>
              Cancel
            </button>
            <button className="btn primary" onClick={compact}>
              Compact now
            </button>
          </div>
        </div>
      )}
      {msg && <p className={"small " + (msg.ok ? "muted" : "hs-bad-text")}>{msg.text}</p>}
    </div>
  );
}

/**
 * A whole-number settings field with a local draft: typing never clamps or saves; the value is checked and applied
 * on blur or Enter (Escape puts the saved value back). An empty or invalid field is never applied.
 */
function DraftNumber({ value, min, max, step, label, onCommit }: { value: number; min: number; max?: number; step?: number; label: string; onCommit: (v: number) => void }) {
  const [draft, setDraft] = useState(String(value));
  const [err, setErr] = useState<string | null>(null);
  useEffect(() => {
    setDraft(String(value));
    setErr(null);
  }, [value]);
  const commit = () => {
    const v = parseBounded(draft, min, max);
    if (v == null) {
      setErr(max == null ? `Enter a whole number, ${min} or more; nothing was changed.` : `Enter a whole number from ${min} to ${max.toLocaleString()}; nothing was changed.`);
      return;
    }
    setErr(null);
    if (v !== value) onCommit(v);
  };
  return (
    <>
      <input
        type="text"
        inputMode="numeric"
        aria-label={label}
        aria-invalid={!!err}
        value={draft}
        onChange={(e) => setDraft(e.target.value)}
        onBlur={commit}
        onKeyDown={(e) => {
          if (e.key === "Enter") commit();
          else if (e.key === "Escape" && draft !== String(value)) {
            e.stopPropagation();
            setDraft(String(value));
            setErr(null);
          }
        }}
        title={step ? `${min} to ${max}, in steps of ${step} suggested` : `${min} to ${max}`}
      />
      {err && <span className="field-err">{err}</span>}
    </>
  );
}

const KEEP = [1, 6, 24, 72, 168];
const keepLabel = (h: number) => (h < 24 || h % 24 ? `${h} hour${h > 1 ? "s" : ""}` : `${h / 24} day${h > 24 ? "s" : ""}`);

/** Start at sign-in, in view-only display mode. Linux writes a desktop entry; Windows writes a per-user Task Scheduler task. */
function AutostartToggle({ warning }: { warning?: string | null }) {
  const [on, setOn] = useState<boolean | null>(null);
  const [err, setErr] = useState<string | null>(null);
  useEffect(() => {
    let alive = true;
    api.displayAutostartGet().then((v) => { if (alive) setOn(v); }).catch((e) => { if (alive) setErr(String(e)); });
    return () => { alive = false; };
  }, []);
  const change = async (next: boolean) => {
    setErr(null);
    try { setOn(await api.displayAutostartSet(next)); } catch (e) { setErr(String(e)); }
  };
  return (
    <>
      <label className="toggle">
        <input type="checkbox" checked={on === true} disabled={on === null} onChange={(e) => void change(e.target.checked)} />
        <span>
          Start MapIO when I sign in
          <small>Opens in view-only display mode with no benchmark. Turning it off removes the sign-in entry MapIO created.</small>
        </span>
      </label>
      {err && <p className="small hs-bad-text" role="alert">Start at login: {err}</p>}
      {warning && <p className="small hs-bad-text" role="alert">{warning}</p>}
    </>
  );
}

export function SettingsPanel({
  settings,
  presets,
  reduceMotion,
  onReduceMotion,
  colorMode,
  onColorMode,
  onSave,
  onClose,
  status,
  locked,
}: {
  settings: Settings;
  presets: PresetInfo[];
  reduceMotion: "system" | "on" | "off";
  onReduceMotion: (v: "system" | "on" | "off") => void;
  colorMode: "speed" | "rw";
  onColorMode: (m: "speed" | "rw") => void;
  onSave: (s: Settings) => void;
  onClose: () => void;
  status: Status | null;
  /** Saving is refused (the settings file is unreadable or could not be set aside): every control is disabled. */
  locked?: boolean;
}) {
  const [s, setS] = useState(settings);
  const [hist, setHist] = useState<HistoryState | null>(null);
  const loadHist = useCallback(() => {
    api
      .historyState()
      .then(setHist)
      .catch(() => {});
  }, []);
  useEffect(() => {
    loadHist();
    const id = setInterval(loadHist, 3000);
    return () => clearInterval(id);
  }, [loadHist]);
  // A change that would delete history waits for a confirmation naming what goes.
  const [pending, setPending] = useState<{ patch: Partial<Settings>; text: string } | null>(null);
  // Bumped when a confirmation is cancelled, so the number fields drop the value that was not applied.
  const [draftKey, setDraftKey] = useState(0);
  // `reduces`: the change shortens retention or lowers the limit. With the history state unknown (not loaded or
  // unreadable) such a change still asks, in general words.
  const guarded = (patch: Partial<Settings>, loss: string | null, reduces: boolean) => {
    const text = loss ?? (reduces && !hist ? "The history state is not known right now, so MapIO cannot say how much; this change may remove saved history." : null);
    if (text) setPending({ patch, text });
    else set(patch);
  };
  useEffect(() => {
    setS(settings);
  }, [settings]);
  const [newWatch, setNewWatch] = useState("");
  const set = (patch: Partial<Settings>) => {
    const next = { ...s, ...patch };
    setS(next);
    onSave(next);
  };
  return (
    <div className="scrim clear" onMouseDown={onClose}>
      <div className="settings glass strong" role="dialog" aria-modal="true" aria-label="Settings" onMouseDown={(e) => e.stopPropagation()} onKeyDown={(e) => e.key === "Escape" && onClose()}>
        <div className="settings-head">
          <h2 className="dlg-title">Settings</h2>
          <button className="icon-btn" onClick={onClose} aria-label="Close settings">
            <CloseIcon />
          </button>
        </div>
        {locked && (
          <p className="small hs-bad-text locked-note" role="note">
            Settings cannot be saved right now (see the notice under the header), so they are shown but not editable.
          </p>
        )}
        <fieldset className="settings-body" disabled={!!locked}>

        <section>
          <h3 className="dlg-sec">Heat</h3>
          <label className="field">
            <span>
              Glow fades by half every <b className="mono">{s.heat_half_life_s} s</b>
            </span>
            <input type="range" min={1} max={60} step={1} value={s.heat_half_life_s} onChange={(e) => set({ heat_half_life_s: +e.target.value })} />
          </label>
          <label className="field">
            <span>Tiles stay on the map for about</span>
            <select value={s.mass_half_life_s} onChange={(e) => set({ mass_half_life_s: +e.target.value })}>
              {MASS.map(([v, l]) => (
                <option key={v} value={v}>
                  {l}
                </option>
              ))}
            </select>
          </label>
          <div className="field">
            <span>Tile size from</span>
            <div className="seg">
              <button className={s.area_mode === "speed" ? "on" : ""} onClick={() => set({ area_mode: "speed" })}>
                Speed now
              </button>
              <button className={s.area_mode === "bytes" ? "on" : ""} onClick={() => set({ area_mode: "bytes" })}>
                Data moved
              </button>
              <button className={s.area_mode === "ops" ? "on" : ""} onClick={() => set({ area_mode: "ops" })}>
                Operations
              </button>
            </div>
          </div>
        </section>

        <section>
          <h3 className="dlg-sec">Hide background noise</h3>
          {presets.map((p) => (
            <label key={p.id} className="toggle">
              <input type="checkbox" checked={!!s.noise[p.id]} onChange={(e) => set({ noise: { ...s.noise, [p.id]: e.target.checked } })} />
              <span>
                {p.label}
                <small>{p.desc}</small>
              </span>
            </label>
          ))}
          {s.hidden_paths.length > 0 && (
            <>
              <h4 className="dlg-sub">Hidden paths</h4>
              <ul className="chips">
                {s.hidden_paths.map((h) => (
                  <li key={h} className="chip">
                    <span className="mono">{h}</span>
                    <button aria-label={`Show ${h} again`} onClick={() => set({ hidden_paths: s.hidden_paths.filter((x) => x !== h) })}>
                      <CloseIcon />
                    </button>
                  </li>
                ))}
              </ul>
            </>
          )}
        </section>

        <section>
          <h3 className="dlg-sec">Write alerts</h3>
          <p className="muted">Get a notification when many different files in a folder are written, created, renamed or deleted in a short time (for example, the mass changes ransomware makes).</p>
          <label className="toggle">
            <input type="checkbox" checked={s.alerts} onChange={(e) => set({ alerts: e.target.checked })} />
            <span>{status?.platform === "linux" ? "Show desktop notifications" : "Show Windows notifications"}</span>
          </label>
          {s.watch.map((w, i) => (
            <div key={i} className="watch-row">
              <span className="mono grow">{w.path}</span>
              <input
                className="num"
                type="number"
                min={1}
                value={w.threshold}
                aria-label="Files"
                onChange={(e) => set({ watch: s.watch.map((x, j) => (j === i ? { ...x, threshold: Math.max(1, +e.target.value) } : x)) })}
              />
              <span className="muted">files in</span>
              <input
                className="num"
                type="number"
                min={1}
                value={w.window_s}
                aria-label="Seconds"
                onChange={(e) => set({ watch: s.watch.map((x, j) => (j === i ? { ...x, window_s: Math.max(1, +e.target.value) } : x)) })}
              />
              <span className="muted">s</span>
              <button className="icon-btn" aria-label={`Stop watching ${w.path}`} onClick={() => set({ watch: s.watch.filter((_, j) => j !== i) })}>
                <CloseIcon />
              </button>
            </div>
          ))}
          <div className="watch-row">
            <input className="grow" placeholder={status?.platform === "linux" ? "/home/you/Documents" : "C:\\Users\\you\\Documents"} value={newWatch} onChange={(e) => setNewWatch(e.target.value)} aria-label="Folder to watch" />
            <button
              className="btn"
              disabled={!newWatch.trim()}
              onClick={() => {
                set({ watch: [...s.watch, { path: newWatch.trim().replace(/\\+$/, ""), threshold: 50, window_s: 10 }] });
                setNewWatch("");
              }}
            >
              Watch
            </button>
          </div>
        </section>

        <section>
          <h3 className="dlg-sec">History</h3>
          <label className="field">
            <span>Keep history for</span>
            <select
              value={s.retention_hours}
              onChange={(e) => {
                const v = +e.target.value;
                guarded({ retention_hours: v }, retentionLoss(v, hist, Date.now() / 1000), v < s.retention_hours);
              }}
            >
              {!KEEP.includes(s.retention_hours) && <option value={s.retention_hours}>Custom ({keepLabel(s.retention_hours)})</option>}
              {KEEP.map((h) => (
                <option key={h} value={h}>
                  {keepLabel(h)}
                </option>
              ))}
            </select>
          </label>
          <div className="field">
            <span>
              Or a number of hours <b className="mono">(1 to 720)</b>
            </span>
            <DraftNumber key={`r${draftKey}`} value={s.retention_hours} min={1} label="Keep history for, hours" onCommit={(v) => guarded({ retention_hours: v }, retentionLoss(v, hist, Date.now() / 1000), v < s.retention_hours)} />
          </div>
          <div className="field">
            <span>
              Keep history data under <b className="mono">{s.history_cap_mb ?? 2048} MiB</b> (oldest is removed first; 64 to 65536)
            </span>
            <DraftNumber key={`c${draftKey}`} value={s.history_cap_mb ?? 2048} min={64} step={64} label="History data limit, MiB" onCommit={(v) => guarded({ history_cap_mb: v }, capLoss(v, hist), v < (s.history_cap_mb ?? 2048))} />
          </div>
          {pending && (
            <div className="hist-confirm" role="alertdialog" aria-label="Confirm deleting history">
              <p className="small">{pending.text}</p>
              <div className="row-end">
                <button
                  className="btn ghost"
                  onClick={() => {
                    setPending(null);
                    setDraftKey((k) => k + 1);
                  }}
                  autoFocus
                >
                  Keep my history
                </button>
                <button
                  className="btn danger"
                  onClick={() => {
                    set(pending.patch);
                    setPending(null);
                  }}
                >
                  Apply and delete
                </button>
              </div>
            </div>
          )}
          {status?.db && <p className="muted mono small">{status.db}</p>}
          <HistoryStateBox h={hist} reload={loadHist} />
        </section>

        <section>
          <h3 className="dlg-sec">Appearance and window</h3>
          <div className="field">
            <span>Theme</span>
            <div className="seg" style={{ flexWrap: "wrap" }}>
              {(
                [
                  ["system", "System"],
                  ["dark", "Crystal Obsidian"],
                  ["glacier", "Glacier Prism"],
                  ["quartz", "Slate Quartz"],
                  ["light", "Crystal Frost"],
                ] as const
              ).map(([id, label]) => (
                <button
                  key={id}
                  className={s.theme === id || (id === "light" && s.theme === "multiverse") ? "on" : ""}
                  onClick={() => set({ theme: id })}
                >
                  {label}
                </button>
              ))}
            </div>
          </div>
          <div className="field">
            <span>Tile colour</span>
            <div className="seg">
              <button className={colorMode === "speed" ? "on" : ""} onClick={() => onColorMode("speed")}>
                Speed (blue to red)
              </button>
              <button className={colorMode === "rw" ? "on" : ""} onClick={() => onColorMode("rw")}>
                Reads vs writes
              </button>
            </div>
          </div>
          <div className="field">
            <span>Motion</span>
            <div className="seg">
              {(["system", "on", "off"] as const).map((t) => (
                <button key={t} className={reduceMotion === t ? "on" : ""} onClick={() => onReduceMotion(t)}>
                  {t === "system" ? (status?.platform === "linux" ? "Follow system" : "Follow Windows") : t === "on" ? "Reduced" : "Full"}
                </button>
              ))}
            </div>
          </div>
          <label className="toggle">
            <input type="checkbox" checked={s.close_to_tray} onChange={(e) => set({ close_to_tray: e.target.checked })} />
            <span>
              Closing the window keeps MapIO running in the tray
              <small>The tray icon shows a live read/write meter. Quit from its menu.</small>
            </span>
          </label>
          <AutostartToggle warning={status?.autostart_warning} />
        </section>
        </fieldset>

        <section>
          <h3 className="dlg-sec">About</h3>
          <div className="field">
            <span>Version</span>
            <b className="mono">MapIO {APP_VERSION}</b>
          </div>
          <div className="field">
            <span>Build</span>
            <b className="mono">{APP_BUILD || "not recorded"}</b>
          </div>
          <p className="muted small">Two builds can have the same version. Give both lines in a problem report.</p>
        </section>
      </div>
    </div>
  );
}

// ---------------- Admin / error screen ----------------

export function AdminScreen({ status, onContinue }: { status: Status; onContinue?: () => void }) {
  const [failed, setFailed] = useState(false);
  const needsAdmin = status.error === "needs_admin";
  const missingLinuxCollector = status.error === "linux_collector_unavailable";
  return (
    <div className="admin-wrap">
      <div className="admin glass strong" role="alertdialog" aria-labelledby="adm-h">
        <div className="admin-glyph" aria-hidden />
        <h2 id="adm-h">{needsAdmin ? "Live capture needs administrator rights" : missingLinuxCollector ? "Linux capture is unavailable" : "Capture could not start"}</h2>
        {needsAdmin ? (
          <p>
            Continue without live capture to run file benchmarks and review saved results.
            Restart as administrator to monitor system-wide activity with Windows event tracing.
          </p>
        ) : missingLinuxCollector ? (
          <p>The Linux activity collector is not connected. Live file activity cannot be shown. The logged-in user must have access to the <code>mapio</code> group. If group access was added or refreshed recently, sign out of the entire Linux desktop session and back in so the app receives the new group credentials.</p>
        ) : (
          <p className="mono">{status.error}</p>
        )}
        {!missingLinuxCollector && <button
          className="btn primary big"
          onClick={async () => {
            const ok = await api.relaunchAdmin();
            if (!ok) setFailed(true);
          }}
        >
          Restart as administrator
        </button>}
        {(needsAdmin || missingLinuxCollector) && onContinue && <button className="btn primary big" onClick={onContinue}>Continue without capture</button>}
        {failed && <p className="muted">Windows did not start MapIO as administrator. If the prompt was declined, try again.</p>}
      </div>
    </div>
  );
}
